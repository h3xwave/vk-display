//! Pure policy for a future opt-in Studio-owned daemon supervisor.
//!
//! This never launches or stops a process. The caller must retain the actual
//! child handle, distinguish intentional/unknown exits from positively known
//! crashes, and serialize the final spawn with its user/maintenance stop gate.
//! An IPC disconnect or a PID alone supplies none of those proofs. Keep
//! notifications with their originating policy instance; tokens are scoped
//! to that instance and are not for reuse across Studio windows or sessions.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const FIRST_DELAY: Duration = Duration::from_secs(1);
const WINDOW: Duration = Duration::from_secs(5 * 60);
const ATTEMPT_LIMIT: usize = 3;

/// Uniquely matches the child retained by this Studio supervision session,
/// not an operating-system PID (which may be recycled).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ChildGeneration(u64);

/// A one-shot authorization from the policy, not a process handle or PID.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RestartTicket(u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Ownership {
    RetainedStudioChild,
    ExternalOrUnknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StopReason {
    OptedOut,
    UserQuit,
    StudioExit,
    Maintenance,
    NormalExit,
    UnownedOrUnknownBackend,
    UnknownExit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Exit {
    /// The caller has affirmative evidence tied to this owned child.
    ConfirmedUnexpected,
    Expected(StopReason),
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LaunchGate {
    /// The user still opts in, the Studio is open, maintenance is absent,
    /// and no other backend can be reached or be found starting.
    ConfirmedClear,
    DoNotStart(StopReason),
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LaunchOutcome {
    /// Start succeeded and the caller retained the new child handle.
    StartedOwned,
    /// It is known that no child was started; a retry may be safe.
    ConfirmedNotStarted,
    /// If a child could have been started, never create a duplicate.
    Uncertain,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Disabled,
    Watching,
    Backoff { until: Instant },
    Starting,
    Stopped(StopReason),
    CircuitOpen,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Phase {
    #[default]
    Disabled,
    Watching(ChildGeneration),
    Backoff {
        until: Instant,
    },
    Starting(RestartTicket),
    Stopped(StopReason),
    CircuitOpen,
}

/// A session-scoped policy driven by the caller's monotonic time samples.
///
/// Three recovery starts in any five-minute window are permitted, with
/// backoff of one, two, then four seconds. Not acknowledging a start never
/// authorizes another. The breaker stays open until a fresh explicit enrollment.
#[derive(Debug, Default)]
pub struct Supervisor {
    phase: Phase,
    sequence: u64,
    attempts: VecDeque<Instant>,
}

impl Supervisor {
    pub fn status(&self) -> Status {
        match self.phase {
            Phase::Disabled => Status::Disabled,
            Phase::Watching(_) => Status::Watching,
            Phase::Backoff { until } => Status::Backoff { until },
            Phase::Starting(_) => Status::Starting,
            Phase::Stopped(reason) => Status::Stopped(reason),
            Phase::CircuitOpen => Status::CircuitOpen,
        }
    }

    /// Enroll only after an explicit opt-in and a *manual* launch whose
    /// child handle Studio retained. A status notification cannot enroll.
    /// A deliberate new enrollment after a stop/breaker resets its budget.
    pub fn enroll_manual(
        &mut self,
        enabled: bool,
        ownership: Ownership,
    ) -> Option<ChildGeneration> {
        if !enabled {
            self.stop(StopReason::OptedOut);
            return None;
        }
        if ownership != Ownership::RetainedStudioChild {
            self.stop(StopReason::UnownedOrUnknownBackend);
            return None;
        }
        if !matches!(
            self.phase,
            Phase::Disabled | Phase::Stopped(_) | Phase::CircuitOpen
        ) {
            return None;
        }
        let child = ChildGeneration(self.next_sequence()?);
        self.attempts.clear();
        self.phase = Phase::Watching(child);
        Some(child)
    }

    /// Cancel before dispatching manual Quit, closing Studio, or entering
    /// maintenance. Neither an old exit nor a late start result can re-arm it.
    pub fn stop(&mut self, reason: StopReason) {
        self.phase = Phase::Stopped(reason);
    }

    pub fn child_exited(&mut self, child: ChildGeneration, exit: Exit, now: Instant) {
        if self.phase != Phase::Watching(child) {
            return;
        }
        match exit {
            Exit::ConfirmedUnexpected => self.schedule(now),
            Exit::Expected(reason) => self.stop(reason),
            Exit::Unknown => self.stop(StopReason::UnknownExit),
        }
    }

    /// Consume at most one due start. Unknown or blocked observations stop the
    /// attempt rather than treating "can't tell" as permission.
    pub fn take_due_restart(&mut self, now: Instant, gate: LaunchGate) -> Option<RestartTicket> {
        let Phase::Backoff { until } = self.phase else {
            return None;
        };
        match gate {
            LaunchGate::ConfirmedClear => {}
            LaunchGate::DoNotStart(reason) => {
                self.stop(reason);
                return None;
            }
            LaunchGate::Unknown => {
                self.stop(StopReason::UnownedOrUnknownBackend);
                return None;
            }
        }
        if now < until {
            return None;
        }
        self.prune(now);
        if self.attempts.len() >= ATTEMPT_LIMIT {
            self.phase = Phase::CircuitOpen;
            return None;
        }
        let ticket = RestartTicket(self.next_sequence()?);
        self.attempts.push_back(now);
        self.phase = Phase::Starting(ticket);
        Some(ticket)
    }

    /// Acknowledges exactly the matching issued ticket, handing the caller
    /// a fresh generation for the retained child on success.
    pub fn launched(
        &mut self,
        ticket: RestartTicket,
        outcome: LaunchOutcome,
        now: Instant,
    ) -> Option<ChildGeneration> {
        if self.phase != Phase::Starting(ticket) {
            return None;
        }
        match outcome {
            LaunchOutcome::StartedOwned => {
                let child = ChildGeneration(ticket.0);
                self.phase = Phase::Watching(child);
                Some(child)
            }
            LaunchOutcome::ConfirmedNotStarted => {
                self.schedule(now);
                None
            }
            LaunchOutcome::Uncertain => {
                self.stop(StopReason::UnownedOrUnknownBackend);
                None
            }
        }
    }

    fn prune(&mut self, now: Instant) {
        self.attempts
            .retain(|&started| now.saturating_duration_since(started) < WINDOW);
    }

    fn schedule(&mut self, now: Instant) {
        self.prune(now);
        if self.attempts.len() >= ATTEMPT_LIMIT {
            self.phase = Phase::CircuitOpen;
            return;
        }
        let delay = FIRST_DELAY * (1 << self.attempts.len());
        self.phase = now
            .checked_add(delay)
            .map_or(Phase::CircuitOpen, |until| Phase::Backoff { until });
    }

    fn next_sequence(&mut self) -> Option<u64> {
        let Some(next) = self.sequence.checked_add(1) else {
            self.phase = Phase::CircuitOpen;
            return None;
        };
        self.sequence = next;
        Some(next)
    }
}

#[cfg(test)]
mod tests;
