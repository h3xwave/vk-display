use super::*;

fn at(base: Instant, seconds: u64) -> Instant {
    base + Duration::from_secs(seconds)
}

fn enroll() -> (Supervisor, ChildGeneration) {
    let mut policy = Supervisor::default();
    let child = policy
        .enroll_manual(true, Ownership::RetainedStudioChild)
        .unwrap();
    (policy, child)
}

fn crash(policy: &mut Supervisor, child: ChildGeneration, now: Instant) {
    policy.child_exited(child, Exit::ConfirmedUnexpected, now);
}

fn due(policy: &mut Supervisor, now: Instant) -> Option<RestartTicket> {
    policy.take_due_restart(now, LaunchGate::ConfirmedClear)
}

#[test]
fn disabled_and_unowned_paths_never_get_a_ticket() {
    let now = Instant::now();
    let mut policy = Supervisor::default();
    assert_eq!(policy.status(), Status::Disabled);
    crash(&mut policy, ChildGeneration(1), now);
    assert_eq!(due(&mut policy, at(now, 600)), None);
    assert_eq!(
        policy.enroll_manual(false, Ownership::RetainedStudioChild),
        None
    );
    assert_eq!(policy.status(), Status::Stopped(StopReason::OptedOut));
    assert_eq!(
        policy.enroll_manual(true, Ownership::ExternalOrUnknown),
        None
    );
    assert_eq!(
        policy.status(),
        Status::Stopped(StopReason::UnownedOrUnknownBackend)
    );
    assert_eq!(due(&mut policy, at(now, 600)), None);
}

#[test]
fn confirmed_owned_crash_yields_one_ticket_and_fresh_child() {
    let (mut policy, child) = enroll();
    let now = Instant::now();
    crash(&mut policy, ChildGeneration(child.0 + 10), now);
    assert_eq!(policy.status(), Status::Watching);
    crash(&mut policy, child, now);
    assert_eq!(policy.status(), Status::Backoff { until: at(now, 1) });
    crash(&mut policy, child, now);
    assert_eq!(due(&mut policy, at(now, 0)), None);
    let ticket = due(&mut policy, at(now, 1)).unwrap();
    assert_eq!(policy.status(), Status::Starting);
    assert_eq!(due(&mut policy, at(now, 2)), None);
    assert_eq!(
        policy.launched(
            RestartTicket(ticket.0 + 1),
            LaunchOutcome::StartedOwned,
            at(now, 1),
        ),
        None
    );
    let replacement = policy
        .launched(ticket, LaunchOutcome::StartedOwned, at(now, 1))
        .unwrap();
    assert_ne!(replacement, child);
    assert_eq!(
        policy.launched(ticket, LaunchOutcome::StartedOwned, at(now, 1)),
        None
    );
    crash(&mut policy, child, at(now, 2));
    assert_eq!(policy.status(), Status::Watching);
    assert_eq!(due(&mut policy, at(now, 10)), None);
}

#[test]
fn repeated_start_failure_uses_exact_backoff_and_latches_breaker() {
    let (mut policy, child) = enroll();
    let now = Instant::now();
    crash(&mut policy, child, now);
    for seconds in [1, 3, 7] {
        assert_eq!(
            policy.status(),
            Status::Backoff {
                until: at(now, seconds)
            }
        );
        assert_eq!(due(&mut policy, at(now, seconds - 1)), None);
        let ticket = due(&mut policy, at(now, seconds)).unwrap();
        assert_eq!(
            policy.launched(ticket, LaunchOutcome::ConfirmedNotStarted, at(now, seconds),),
            None
        );
    }
    assert_eq!(policy.status(), Status::CircuitOpen);
    for seconds in [8, 300, 601, 900] {
        assert_eq!(due(&mut policy, at(now, seconds)), None);
        assert_eq!(policy.status(), Status::CircuitOpen);
    }
    assert!(
        policy
            .enroll_manual(true, Ownership::RetainedStudioChild)
            .is_some()
    );
    assert_eq!(policy.status(), Status::Watching);
}

#[test]
fn a_child_that_crashes_immediately_does_not_reset_the_retry_budget() {
    let (mut policy, mut child) = enroll();
    let now = Instant::now();
    crash(&mut policy, child, now);
    for seconds in [1, 3, 7] {
        let ticket = due(&mut policy, at(now, seconds)).unwrap();
        child = policy
            .launched(ticket, LaunchOutcome::StartedOwned, at(now, seconds))
            .unwrap();
        crash(&mut policy, child, at(now, seconds));
    }
    assert_eq!(policy.status(), Status::CircuitOpen);
    assert_eq!(due(&mut policy, at(now, 311)), None);
}

#[test]
fn only_attempts_within_the_current_five_minute_window_count() {
    let (mut policy, child) = enroll();
    let now = Instant::now();
    crash(&mut policy, child, now);
    let first = due(&mut policy, at(now, 1)).unwrap();
    let second_child = policy
        .launched(first, LaunchOutcome::StartedOwned, at(now, 1))
        .unwrap();
    crash(&mut policy, second_child, at(now, 2));
    let second = due(&mut policy, at(now, 4)).unwrap();
    let stable = policy
        .launched(second, LaunchOutcome::StartedOwned, at(now, 4))
        .unwrap();

    // The first attempt is now exactly five minutes old; the second is not.
    crash(&mut policy, stable, at(now, 301));
    assert_eq!(
        policy.status(),
        Status::Backoff {
            until: at(now, 303)
        }
    );
    let third = due(&mut policy, at(now, 303)).unwrap();
    let stable = policy
        .launched(third, LaunchOutcome::StartedOwned, at(now, 303))
        .unwrap();
    // All previous attempts have aged out before the next failure.
    crash(&mut policy, stable, at(now, 603));
    assert_eq!(
        policy.status(),
        Status::Backoff {
            until: at(now, 604)
        }
    );
    assert!(due(&mut policy, at(now, 604)).is_some());
}

#[test]
fn expected_exit_and_unknown_exit_are_never_restarted() {
    let now = Instant::now();
    for (reason, expected) in [
        (
            Exit::Expected(StopReason::NormalExit),
            StopReason::NormalExit,
        ),
        (Exit::Expected(StopReason::UserQuit), StopReason::UserQuit),
        (
            Exit::Expected(StopReason::StudioExit),
            StopReason::StudioExit,
        ),
        (
            Exit::Expected(StopReason::Maintenance),
            StopReason::Maintenance,
        ),
        (Exit::Unknown, StopReason::UnknownExit),
    ] {
        let (mut policy, child) = enroll();
        policy.child_exited(child, reason, now);
        assert_eq!(policy.status(), Status::Stopped(expected));
        crash(&mut policy, child, at(now, 1));
        assert_eq!(due(&mut policy, at(now, 600)), None);
    }
}

#[test]
fn stop_signal_cancels_both_pending_and_issued_attempts() {
    let now = Instant::now();
    for reason in [
        StopReason::UserQuit,
        StopReason::StudioExit,
        StopReason::Maintenance,
        StopReason::OptedOut,
    ] {
        let (mut pending, child) = enroll();
        crash(&mut pending, child, now);
        pending.stop(reason);
        assert_eq!(due(&mut pending, at(now, 1)), None);
        assert_eq!(pending.status(), Status::Stopped(reason));

        let (mut in_flight, child) = enroll();
        crash(&mut in_flight, child, now);
        let ticket = due(&mut in_flight, at(now, 1)).unwrap();
        in_flight.stop(reason);
        assert_eq!(
            in_flight.launched(ticket, LaunchOutcome::StartedOwned, at(now, 1)),
            None
        );
        assert_eq!(in_flight.status(), Status::Stopped(reason));
        assert_eq!(due(&mut in_flight, at(now, 10)), None);
    }
}

#[test]
fn retry_requires_fresh_confirmation_that_start_is_safe() {
    let now = Instant::now();
    for (gate, reason) in [
        (LaunchGate::Unknown, StopReason::UnownedOrUnknownBackend),
        (
            LaunchGate::DoNotStart(StopReason::UnownedOrUnknownBackend),
            StopReason::UnownedOrUnknownBackend,
        ),
        (
            LaunchGate::DoNotStart(StopReason::Maintenance),
            StopReason::Maintenance,
        ),
    ] {
        let (mut policy, child) = enroll();
        crash(&mut policy, child, now);
        assert_eq!(policy.take_due_restart(at(now, 1), gate), None);
        assert_eq!(policy.status(), Status::Stopped(reason));
        assert_eq!(due(&mut policy, at(now, 10)), None);
    }
}

#[test]
fn no_replacement_is_launched_after_an_unconfirmed_launch_result() {
    let now = Instant::now();
    let (mut policy, child) = enroll();
    crash(&mut policy, child, now);
    let ticket = due(&mut policy, at(now, 1)).unwrap();
    assert_eq!(due(&mut policy, at(now, 601)), None);
    assert_eq!(policy.status(), Status::Starting);
    assert_eq!(
        policy.launched(ticket, LaunchOutcome::Uncertain, at(now, 601)),
        None
    );
    assert_eq!(
        policy.status(),
        Status::Stopped(StopReason::UnownedOrUnknownBackend)
    );
    assert_eq!(due(&mut policy, at(now, 602)), None);
}

#[test]
fn manual_reenrollment_cannot_reuse_an_old_generation_or_ticket() {
    let now = Instant::now();
    let (mut policy, old) = enroll();
    assert_eq!(
        policy.enroll_manual(true, Ownership::RetainedStudioChild),
        None
    );
    crash(&mut policy, old, now);
    let ticket = due(&mut policy, at(now, 1)).unwrap();
    policy.stop(StopReason::UserQuit);
    let reopened = policy
        .enroll_manual(true, Ownership::RetainedStudioChild)
        .unwrap();
    assert_ne!(reopened, old);
    crash(&mut policy, old, at(now, 1));
    assert_eq!(
        policy.launched(ticket, LaunchOutcome::StartedOwned, at(now, 1)),
        None
    );
    assert_eq!(policy.status(), Status::Watching);
}
