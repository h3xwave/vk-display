//! Isolated bridge rehearsal: no process, IPC, timers or live launch call site.
use super::*;
use std::time::Duration;
use vk_studio::daemon_supervision::{LaunchGate, LaunchOutcome};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Binding {
    instance: &'static str,
    profile: u8, // opaque synthetic configuration slot
}

enum Start {
    /// Both the new retained fake child and its observed binding agree.
    Confirmed(Binding),
    NotStarted,
    Uncertain,
}

struct Rehearsal {
    observation: Observation,
    previous: Binding,
}

impl Rehearsal {
    fn new(opt_in: bool, owned: Option<Binding>) -> Option<Self> {
        if !opt_in {
            return None;
        }
        Some(Self {
            previous: owned?,
            observation: Observation::new(Lease::default())?,
        })
    }

    /// Called with evidence from the retained fake handle, never a status or
    /// IPC disconnect. A rejected/stale event produces no new notification.
    fn exited(
        &mut self,
        now: Instant,
        owner: Binding,
        observed_exit: Option<(Option<i32>, Option<[u8; RECEIPT_SIZE]>)>,
    ) -> Option<Conclusion> {
        if self.observation.policy.status() != Status::Watching || owner != self.previous {
            return None;
        }
        let (code, receipt) = observed_exit?;
        let verdict = classify_exit(code == Some(0), code, owner.instance, || receipt);
        self.observation.record_exit(verdict, now);
        Some(verdict)
    }

    fn stop(&mut self, reason: StopReason) {
        self.observation.lease.stop(reason);
        self.observation.policy.stop(reason);
    }

    /// The fake launch, its result and the ticket all belong to this call.
    /// No ticket survives cancellation or escapes for another caller to use.
    fn tick(
        &mut self,
        now: Instant,
        still_authorized_for: Option<Binding>,
        launch: impl FnOnce(Binding) -> Start,
    ) {
        let gate = match self.observation.lease.stopped() {
            Some(reason) => LaunchGate::DoNotStart(reason),
            None if still_authorized_for == Some(self.previous) => LaunchGate::ConfirmedClear,
            None => LaunchGate::Unknown,
        };
        let Some(ticket) = self.observation.policy.take_due_restart(now, gate) else {
            return;
        };
        let (outcome, next) = match launch(self.previous) {
            Start::Confirmed(next)
                if next.profile == self.previous.profile
                    && next.instance != self.previous.instance =>
            {
                (LaunchOutcome::StartedOwned, Some(next))
            }
            Start::NotStarted => (LaunchOutcome::ConfirmedNotStarted, None),
            _ => (LaunchOutcome::Uncertain, None),
        };
        if let Some(generation) = self.observation.policy.launched(ticket, outcome, now) {
            self.observation.generation = generation;
            self.previous = next.expect("owned result includes its confirmed binding");
        }
    }
}

const FIRST: Binding = Binding {
    instance: "000102030405060708090a0b0c0d0e0f",
    profile: 1,
};
const SECOND: Binding = Binding {
    instance: "0f0e0d0c0b0a09080706050403020100",
    profile: 1,
};

fn panic_from(owner: Binding) -> Option<(Option<i32>, Option<[u8; RECEIPT_SIZE]>)> {
    Some((Some(PANIC_CODE.into()), panic_receipt(owner.instance)))
}

#[test]
fn trusted_exit_to_single_confirmed_start_to_breaker() {
    let t = Instant::now();
    let after = |seconds| t + Duration::from_secs(seconds);
    let mut run = Rehearsal::new(true, Some(FIRST)).unwrap();
    let mut submitted = Vec::new();
    assert_eq!(
        run.exited(t, FIRST, panic_from(FIRST)),
        Some(Conclusion::ReportedPanic)
    );
    assert_eq!(run.exited(t, FIRST, panic_from(FIRST)), None);
    run.tick(t, Some(FIRST), |_| panic!("too early"));
    run.tick(after(1), Some(FIRST), |old| {
        submitted.push(old);
        Start::Confirmed(SECOND)
    });
    run.tick(after(1), Some(SECOND), |_| panic!("already confirmed"));
    assert_eq!(run.exited(after(1), FIRST, panic_from(FIRST)), None);
    assert_eq!(
        run.exited(after(1), SECOND, panic_from(SECOND)),
        Some(Conclusion::ReportedPanic)
    );
    run.tick(after(2), Some(SECOND), |_| panic!("second backoff"));
    run.tick(after(3), Some(SECOND), |old| {
        submitted.push(old);
        Start::NotStarted
    });
    run.tick(after(6), Some(SECOND), |_| panic!("third backoff"));
    run.tick(after(7), Some(SECOND), |old| {
        submitted.push(old);
        Start::NotStarted
    });
    assert_eq!(run.observation.policy.status(), Status::CircuitOpen);
    run.tick(after(301), Some(SECOND), |_| panic!("breaker remains open"));
    assert_eq!(run.exited(after(301), SECOND, panic_from(SECOND)), None);
    assert_eq!(submitted, [FIRST, SECOND, SECOND]);
}

#[test]
fn three_confirmed_replacements_that_each_crash_do_not_start_a_fourth() {
    let t = Instant::now();
    let mut run = Rehearsal::new(true, Some(FIRST)).unwrap();
    let mut bound = FIRST;
    let mut notices = 0;
    let mut last_start = t;
    for (seconds, instance) in [
        (1, SECOND.instance),
        (3, "22222222222222222222222222222222"),
        (7, "33333333333333333333333333333333"),
    ] {
        notices += usize::from(
            run.exited(last_start, bound, panic_from(bound)) == Some(Conclusion::ReportedPanic),
        );
        let next = Binding { instance, ..bound };
        last_start = t + Duration::from_secs(seconds);
        run.tick(last_start, Some(bound), |old| {
            assert_eq!(old, bound);
            Start::Confirmed(next)
        });
        assert_eq!(run.previous, next);
        bound = next;
    }
    let now = t + Duration::from_secs(7);
    assert_eq!(
        run.exited(now, bound, panic_from(bound)),
        Some(Conclusion::ReportedPanic)
    );
    assert_eq!(run.exited(now, bound, panic_from(bound)), None);
    run.tick(now + Duration::from_secs(8), Some(bound), |_| {
        panic!("fourth startup")
    });
    assert_eq!(notices, 3);
    assert_eq!(run.observation.policy.status(), Status::CircuitOpen);
}

#[test]
fn requires_owned_evidence_and_current_exact_authorization() {
    assert!(Rehearsal::new(false, Some(FIRST)).is_none());
    assert!(Rehearsal::new(true, None).is_none());
    let t = Instant::now();
    let due = t + Duration::from_secs(1);
    for (signal, verdict) in [
        (None, None), // only IPC disconnected; fake child did not exit
        (Some((Some(0), None)), Some(Conclusion::NormalExit)),
        (Some((None, None)), Some(Conclusion::UnknownExit)),
        (panic_from(SECOND), Some(Conclusion::UnknownExit)),
    ] {
        let mut run = Rehearsal::new(true, Some(FIRST)).unwrap();
        assert_eq!(run.exited(t, FIRST, signal), verdict);
        run.tick(due, Some(FIRST), |_| panic!("exit not proven unexpected"));
    }
    for auth in [
        None,
        Some(SECOND),
        Some(Binding {
            profile: 2,
            ..FIRST
        }),
    ] {
        let mut run = Rehearsal::new(true, Some(FIRST)).unwrap();
        run.exited(t, FIRST, panic_from(FIRST));
        run.tick(due, auth, |_| panic!("authorization lost or mismatched"));
        run.tick(due, Some(FIRST), |_| {
            panic!("gate must not silently re-arm")
        });
    }
}

#[test]
fn closure_switch_maintenance_or_unconfirmed_start_cannot_retry() {
    let t = Instant::now();
    let due = t + Duration::from_secs(1);
    for reason in [
        StopReason::StudioExit,
        StopReason::UnownedOrUnknownBackend,
        StopReason::Maintenance,
        StopReason::OptedOut,
    ] {
        let mut run = Rehearsal::new(true, Some(FIRST)).unwrap();
        run.exited(t, FIRST, panic_from(FIRST));
        run.stop(reason);
        run.tick(due, Some(FIRST), |_| panic!("queued work was cancelled"));
        assert_eq!(run.observation.policy.status(), Status::Stopped(reason));
    }
    for result in [
        Start::Uncertain,
        Start::Confirmed(FIRST),
        Start::Confirmed(Binding {
            profile: 2,
            ..SECOND
        }),
    ] {
        let mut run = Rehearsal::new(true, Some(FIRST)).unwrap();
        run.exited(t, FIRST, panic_from(FIRST));
        run.tick(due, Some(FIRST), |_| result);
        run.tick(due + Duration::from_secs(4), Some(FIRST), |_| {
            panic!("launch was not safely confirmed")
        });
        assert_eq!(
            run.observation.policy.status(),
            Status::Stopped(StopReason::UnownedOrUnknownBackend)
        );
    }
}
