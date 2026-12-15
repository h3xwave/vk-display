//! A one-shot countdown driven entirely by a caller's monotonic clock.
//!
//! Supply elapsed time from one fixed origin, for example `Instant::elapsed()`,
//! to each command or refresh. This module never reads a clock or runs a job.

use std::{fmt, time::Duration};

pub const MAX_DURATION: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Ready,
    Running,
    Paused,
    Finished,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Start,
    Pause,
    Resume,
    Reset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Finished,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    pub phase: Phase,
    pub remaining: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Update {
    pub state: State,
    /// Returned only on the first observation that takes this run to zero.
    pub event: Option<Event>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    DurationOutOfRange,
    TimeWentBackwards,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::DurationOutOfRange => "countdown duration must be positive and at most 24 hours",
            Self::TimeWentBackwards => "monotonic countdown time went backwards",
        })
    }
}

impl std::error::Error for Error {}

#[derive(Debug)]
pub struct Countdown {
    duration: Duration,
    state: State,
    observed_at: Option<Duration>,
}

impl Countdown {
    /// A fresh timer is ready, not running. Accepts any positive duration
    /// up to and including 24 hours.
    pub fn new(duration: Duration) -> Result<Self, Error> {
        if duration.is_zero() || duration > MAX_DURATION {
            return Err(Error::DurationOutOfRange);
        }
        Ok(Self {
            duration,
            state: State {
                phase: Phase::Ready,
                remaining: duration,
            },
            observed_at: None,
        })
    }

    /// Return the last observed state without advancing time.
    pub fn state(&self) -> State {
        self.state
    }

    /// Account for actual elapsed time, not the number of refreshes.
    /// Repeated timestamps are allowed; a backwards timestamp changes nothing.
    pub fn update(&mut self, now: Duration) -> Result<Update, Error> {
        let elapsed = self.record_time(now)?;
        let mut event = None;
        if self.state.phase == Phase::Running {
            self.state.remaining = self.state.remaining.saturating_sub(elapsed);
            if self.state.remaining.is_zero() {
                self.state.phase = Phase::Finished;
                event = Some(Event::Finished);
            }
        }
        Ok(Update {
            state: self.state,
            event,
        })
    }

    /// Advance the timer, then perform an action if valid for the resulting
    /// phase. For example, a pause at the deadline reports completion, not a
    /// paused zero. Reset instead discards the old run and its pending finish,
    /// restores the original duration, and waits for an explicit start.
    pub fn command(&mut self, action: Action, now: Duration) -> Result<Update, Error> {
        let event = if action == Action::Reset {
            self.record_time(now)?;
            self.state = State {
                phase: Phase::Ready,
                remaining: self.duration,
            };
            None
        } else {
            let update = self.update(now)?;
            self.state.phase = match (action, update.state.phase) {
                (Action::Start, Phase::Ready) | (Action::Resume, Phase::Paused) => Phase::Running,
                (Action::Pause, Phase::Running) => Phase::Paused,
                _ => update.state.phase,
            };
            update.event
        };
        Ok(Update {
            state: self.state,
            event,
        })
    }

    fn record_time(&mut self, now: Duration) -> Result<Duration, Error> {
        let elapsed = now
            .checked_sub(self.observed_at.unwrap_or(now))
            .ok_or(Error::TimeWentBackwards)?;
        self.observed_at = Some(now);
        Ok(elapsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;
    use Phase::{Paused, Ready, Running};

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    fn expected(phase: Phase, remaining: Duration, event: Option<Event>) -> Update {
        Update {
            state: State { phase, remaining },
            event,
        }
    }

    #[test]
    fn duration_validation_includes_both_positive_endpoints_and_rejects_overflow() {
        assert_eq!(
            Countdown::new(Duration::ZERO).unwrap_err(),
            Error::DurationOutOfRange
        );
        assert_eq!(
            Countdown::new(Duration::MAX).unwrap_err(),
            Error::DurationOutOfRange
        );
        assert_eq!(
            Countdown::new(MAX_DURATION + Duration::from_nanos(1)).unwrap_err(),
            Error::DurationOutOfRange
        );
        for duration in [Duration::from_nanos(1), MAX_DURATION] {
            assert_eq!(
                Countdown::new(duration).unwrap().state(),
                State {
                    phase: Ready,
                    remaining: duration
                }
            );
        }
    }

    #[test]
    fn sparse_and_frequent_refreshes_reach_the_same_exact_deadline_once() {
        for offsets in [&[0, 1, 500, 900, 999][..], &[][..]] {
            let mut timer = Countdown::new(ms(1000)).unwrap();
            assert_eq!(
                timer.command(Start, ms(12_345)).unwrap(),
                expected(Running, ms(1000), None)
            );
            for offset in offsets {
                assert_eq!(
                    timer.update(ms(12_345 + offset)).unwrap(),
                    expected(Running, ms(1000 - offset), None)
                );
            }
            assert_eq!(
                timer.update(ms(13_345)).unwrap(),
                expected(Phase::Finished, Duration::ZERO, Some(Event::Finished))
            );
            assert_eq!(
                timer.update(ms(13_345)).unwrap(),
                expected(Phase::Finished, Duration::ZERO, None)
            );
            assert_eq!(
                timer.update(Duration::MAX).unwrap(),
                expected(Phase::Finished, Duration::ZERO, None)
            );
        }
    }

    #[test]
    fn late_refresh_saturates_without_adding_deadlines_or_wrapping() {
        let mut timer = Countdown::new(MAX_DURATION).unwrap();
        timer.command(Start, Duration::MAX - ms(1)).unwrap();
        assert_eq!(
            timer.update(Duration::MAX).unwrap(),
            expected(Running, MAX_DURATION - ms(1), None)
        );

        let mut timer = Countdown::new(ms(1)).unwrap();
        timer.command(Start, Duration::ZERO).unwrap();
        assert_eq!(
            timer.update(Duration::MAX).unwrap(),
            expected(Phase::Finished, Duration::ZERO, Some(Event::Finished))
        );
    }

    #[test]
    fn a_pause_does_not_consume_time_even_past_the_original_deadline() {
        let mut timer = Countdown::new(ms(900)).unwrap();
        timer.command(Start, ms(100)).unwrap();
        assert_eq!(
            timer.command(Pause, ms(300)).unwrap(),
            expected(Paused, ms(700), None)
        );
        assert_eq!(
            timer.command(Pause, ms(9_000)).unwrap(),
            expected(Paused, ms(700), None)
        );
        assert_eq!(
            timer.command(Start, ms(10_000)).unwrap(),
            expected(Paused, ms(700), None)
        );
        assert_eq!(
            timer.command(Resume, ms(10_100)).unwrap(),
            expected(Running, ms(700), None)
        );
        assert_eq!(
            timer.command(Resume, ms(10_200)).unwrap(),
            expected(Running, ms(600), None)
        );
        assert_eq!(
            timer.update(ms(10_800)).unwrap(),
            expected(Phase::Finished, Duration::ZERO, Some(Event::Finished))
        );
    }

    #[test]
    fn pausing_at_or_after_zero_reports_completion_and_never_automatically_restarts() {
        for at in [ms(900), ms(1500)] {
            let mut timer = Countdown::new(ms(900)).unwrap();
            timer.command(Start, Duration::ZERO).unwrap();
            timer.command(Start, ms(50)).unwrap();
            assert_eq!(
                timer.command(Pause, at).unwrap(),
                expected(Phase::Finished, Duration::ZERO, Some(Event::Finished))
            );
            for action in [Start, Resume, Pause] {
                assert_eq!(
                    timer.command(action, at).unwrap(),
                    expected(Phase::Finished, Duration::ZERO, None)
                );
            }
            assert_eq!(
                timer.command(Reset, at).unwrap(),
                expected(Ready, ms(900), None)
            );
            assert_eq!(
                timer.command(Resume, at).unwrap(),
                expected(Ready, ms(900), None)
            );
            assert_eq!(
                timer.command(Start, at).unwrap(),
                expected(Running, ms(900), None)
            );
            assert_eq!(
                timer.update(at + ms(900)).unwrap(),
                expected(Phase::Finished, Duration::ZERO, Some(Event::Finished))
            );
        }
    }

    #[test]
    fn reset_cancels_even_an_unobserved_expiry_and_waits_for_explicit_start() {
        let mut timer = Countdown::new(ms(50)).unwrap();
        timer.command(Start, ms(20)).unwrap();
        assert_eq!(
            timer.command(Reset, ms(500)).unwrap(),
            expected(Ready, ms(50), None)
        );
        assert_eq!(
            timer.update(ms(1000)).unwrap(),
            expected(Ready, ms(50), None)
        );
        timer.command(Start, ms(1000)).unwrap();
        timer.command(Pause, ms(1010)).unwrap();
        assert_eq!(
            timer.command(Reset, ms(1010)).unwrap(),
            expected(Ready, ms(50), None)
        );
    }

    #[test]
    fn backwards_refresh_or_command_changes_neither_time_nor_phase() {
        let mut timer = Countdown::new(ms(1000)).unwrap();
        timer.command(Start, ms(100)).unwrap();
        timer.update(ms(400)).unwrap();
        let before = timer.state();
        assert_eq!(timer.update(ms(399)), Err(Error::TimeWentBackwards));
        for action in [Reset, Pause, Resume, Start] {
            assert_eq!(
                timer.command(action, Duration::ZERO),
                Err(Error::TimeWentBackwards)
            );
        }
        assert_eq!(timer.state(), before);
        assert_eq!(
            timer.update(ms(500)).unwrap(),
            expected(Running, ms(600), None)
        );
        timer.command(Reset, ms(550)).unwrap();
        assert_eq!(timer.command(Start, ms(0)), Err(Error::TimeWentBackwards));
        assert_eq!(timer.state().phase, Ready);
    }

    #[test]
    fn independently_created_timers_have_no_shared_events_or_clock() {
        let mut first = Countdown::new(ms(100)).unwrap();
        let mut second = Countdown::new(ms(150)).unwrap();
        first.command(Start, ms(50)).unwrap();
        second.command(Start, ms(9)).unwrap();
        assert_eq!(first.update(ms(150)).unwrap().event, Some(Event::Finished));
        assert_eq!(
            second.update(ms(140)).unwrap(),
            expected(Running, ms(19), None)
        );
        first.command(Reset, ms(150)).unwrap();
        assert_eq!(second.update(ms(160)).unwrap().event, Some(Event::Finished));
        assert_eq!(
            first.update(ms(1000)).unwrap(),
            expected(Ready, ms(100), None)
        );
    }
}
