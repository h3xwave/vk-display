//! Private, per-run diagnostic context. Not part of the on-disk event log.
//!
//! Only the service thread records transitions on its existing health tick.
//! The buffer holds no payloads, paths, identifiers, or wall-clock time. It
//! isn't serialized or shared, and is released on exit. Crash recovery and a
//! user-approved, redacted export need their own storage/authorization design.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const MAX_EVENTS: usize = 64;
const RETENTION: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Started,
    DeviceFaultObserved,
    DeviceFaultCleared,
    PendingSaveFailureObserved,
    PendingSaveFailureCleared,
}

pub(super) struct RunContext {
    // Oldest first. Allocate once, and never grow even during repeated failures.
    entries: VecDeque<(Instant, Event)>,
    device_fault: bool,
    pending_save_failure: bool,
}

impl RunContext {
    pub(super) fn new(now: Instant) -> Self {
        let mut context = Self {
            entries: VecDeque::with_capacity(MAX_EVENTS),
            device_fault: false,
            pending_save_failure: false,
        };
        context.record(now, Event::Started);
        context
    }

    pub(super) fn observe_health(
        &mut self,
        now: Instant,
        device_fault: bool,
        pending_save_failure: bool,
    ) {
        // Drop old entries even if the daemon is otherwise quiet. Observation
        // is sampled: a transient between health ticks need not be recorded.
        while self
            .entries
            .front()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) >= RETENTION)
        {
            self.entries.pop_front();
        }
        if std::mem::replace(&mut self.device_fault, device_fault) != device_fault {
            self.record(
                now,
                if device_fault {
                    Event::DeviceFaultObserved
                } else {
                    Event::DeviceFaultCleared
                },
            );
        }
        if std::mem::replace(&mut self.pending_save_failure, pending_save_failure)
            != pending_save_failure
        {
            self.record(
                now,
                if pending_save_failure {
                    Event::PendingSaveFailureObserved
                } else {
                    Event::PendingSaveFailureCleared
                },
            );
        }
    }

    fn record(&mut self, now: Instant, event: Event) {
        if self.entries.len() == MAX_EVENTS {
            self.entries.pop_front();
        }
        self.entries.push_back((now, event));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_only_independent_health_edges() {
        let start = Instant::now();
        let time = |secs| start + Duration::from_secs(secs);
        let mut context = RunContext::new(start);
        context.observe_health(time(1), false, false);
        context.observe_health(time(2), true, true);
        context.observe_health(time(3), true, true);
        context.observe_health(time(4), false, true);
        context.observe_health(time(5), false, false);
        assert_eq!(
            Vec::from(context.entries),
            [
                (start, Event::Started),
                (time(2), Event::DeviceFaultObserved),
                (time(2), Event::PendingSaveFailureObserved),
                (time(4), Event::DeviceFaultCleared),
                (time(5), Event::PendingSaveFailureCleared),
            ]
        );
    }

    #[test]
    fn caps_entries_and_keeps_only_the_newest_in_order() {
        let start = Instant::now();
        let time = |millis| start + Duration::from_millis(millis);
        let mut context = RunContext::new(start);
        let capacity = context.entries.capacity();
        let flood = 300;
        for i in 1..=flood {
            context.observe_health(time(i), i % 2 != 0, false);
        }
        assert_eq!(context.entries.len(), MAX_EVENTS);
        assert_eq!(context.entries.capacity(), capacity);
        let first = flood + 1 - MAX_EVENTS as u64;
        for (i, (at, event)) in (first..=flood).zip(context.entries) {
            assert_eq!(at, time(i));
            assert_eq!(
                event,
                if i % 2 == 0 {
                    Event::DeviceFaultCleared
                } else {
                    Event::DeviceFaultObserved
                }
            );
        }
    }

    #[test]
    fn quiet_ticks_purge_expired_events_without_repeating_a_persistent_fault() {
        let start = Instant::now();
        let fault_at = start + Duration::from_secs(1);
        let mut context = RunContext::new(start);
        context.observe_health(fault_at, true, false);
        context.observe_health(start + RETENTION, true, false);
        assert_eq!(context.entries.len(), 1);
        assert_eq!(context.entries[0], (fault_at, Event::DeviceFaultObserved));
        context.observe_health(fault_at + RETENTION, true, false);
        assert!(context.entries.is_empty());
        let recovered_at = fault_at + RETENTION + Duration::from_secs(1);
        context.observe_health(recovered_at, false, false);
        assert_eq!(
            Vec::from(context.entries),
            [(recovered_at, Event::DeviceFaultCleared)]
        );
    }

    #[test]
    fn a_new_run_has_no_previous_run_context() {
        let start = Instant::now();
        let mut old = RunContext::new(start);
        old.observe_health(start, true, true);
        drop(old);
        let fresh = RunContext::new(start);
        assert_eq!(Vec::from(fresh.entries), [(start, Event::Started)]);
    }
}
