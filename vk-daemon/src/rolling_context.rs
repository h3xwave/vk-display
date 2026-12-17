//! Private, per-run diagnostic context. Not part of the on-disk event log.
//!
//! Only the service thread records transitions on its existing health tick.
//! The buffer holds no payloads, paths, identifiers, or wall-clock time. It
//! isn't serialized or shared, and is released on exit. A dedicated,
//! explicitly approved diagnostic request can receive only bounded counts.

use std::{collections::VecDeque, time::Instant};
use vk_core::diagnostics::context::{
    RETAINED_EVENTS as MAX_EVENTS, RecentEventCounts, WINDOW as RETENTION,
};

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

    /// Called only after the existing local endpoint authenticates the
    /// request. Require its own opt-in and the same daemon run as the preview.
    pub(super) fn consented_counts(
        &self,
        now: Instant,
        consent: bool,
        requested_instance: &str,
        actual_instance: &str,
    ) -> Option<RecentEventCounts> {
        if !consent || requested_instance != actual_instance {
            return None;
        }
        let mut counts = RecentEventCounts::default();
        for (at, event) in &self.entries {
            // The query need not land exactly on a pruning health tick.
            if now.saturating_duration_since(*at) >= RETENTION {
                continue;
            }
            match event {
                Event::Started => counts.daemon_started += 1,
                Event::DeviceFaultObserved => counts.device_fault_observed += 1,
                Event::DeviceFaultCleared => counts.device_fault_cleared += 1,
                Event::PendingSaveFailureObserved => counts.pending_save_failure_observed += 1,
                Event::PendingSaveFailureCleared => counts.pending_save_failure_cleared += 1,
            }
        }
        Some(counts)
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
    use std::time::Duration;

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
    fn diagnostics_counts_require_consent_and_same_run_and_exclude_expired_edges() {
        let start = Instant::now();
        let time = |secs| start + Duration::from_secs(secs);
        let mut context = RunContext::new(start);
        context.observe_health(time(1), true, false);
        context.observe_health(time(2), false, true);
        context.observe_health(time(3), false, false);

        assert_eq!(
            context.consented_counts(time(4), false, "current", "current"),
            None
        );
        assert_eq!(
            context.consented_counts(time(4), true, "other", "current"),
            None
        );
        assert_eq!(
            context
                .consented_counts(time(4), true, "current", "current")
                .unwrap(),
            RecentEventCounts {
                daemon_started: 1,
                device_fault_observed: 1,
                device_fault_cleared: 1,
                pending_save_failure_observed: 1,
                pending_save_failure_cleared: 1,
            }
        );
        // A request can arrive before the next ordinary pruning tick.
        assert_eq!(
            context
                .consented_counts(time(2) + RETENTION, true, "current", "current")
                .unwrap(),
            RecentEventCounts {
                pending_save_failure_cleared: 1,
                ..RecentEventCounts::default()
            }
        );
    }

    #[test]
    fn diagnostics_counts_cannot_exceed_the_retained_capacity() {
        let start = Instant::now();
        let mut context = RunContext::new(start);
        for i in 1..=300 {
            context.observe_health(start + Duration::from_millis(i), i % 2 != 0, false);
        }
        let counts = context
            .consented_counts(start + Duration::from_secs(1), true, "current", "current")
            .unwrap();
        assert!(counts.valid());
        assert_eq!(counts.daemon_started, 0);
        assert_eq!(
            usize::from(counts.device_fault_observed + counts.device_fault_cleared),
            MAX_EVENTS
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
