//! Revocable Windows-interaction permission, separate from read-only media polling.
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Default)]
pub(crate) struct Permission(AtomicU64);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Grant(u64);

impl Permission {
    // The service thread is the sole writer. Each edge invalidates a known
    // grant, even across lock/unlock or suspend/resume in a single event drain.
    pub(crate) fn observe(&self, allowed: bool) {
        let current = self.0.load(Ordering::Relaxed);
        if (current & 1 != 0) != allowed {
            self.0.store(current.wrapping_add(1), Ordering::Release);
        }
    }

    pub(crate) fn grant(&self) -> Option<Grant> {
        let current = self.0.load(Ordering::Acquire);
        (current & 1 != 0).then_some(Grant(current))
    }

    pub(crate) fn current(&self, grant: Grant) -> bool {
        self.grant() == Some(grant)
    }
}

impl Grant {
    // Keep using the existing opaque wire token. A click captured before a
    // lock or sleep must not acquire the newer grant if its IPC arrives late.
    pub(crate) fn bind(self, session: &str) -> String {
        format!("{}:{session}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_blank::SessionBlank;
    use vk_core::ipc::SessionLockState::{Locked, Unknown, Unlocked};

    #[test]
    fn startup_sleep_lock_and_lost_listener_cancel_queued_actions_without_replay() {
        let gate = Permission::default();
        let mut lock = SessionBlank::new(false);
        gate.observe(lock.status().confirmed_unlocked());
        assert!(gate.grant().is_none());
        lock.observed(Unknown);
        gate.observe(lock.status().confirmed_unlocked());
        assert!(gate.grant().is_none());
        lock.observed(Unlocked);
        gate.observe(false);
        assert!(gate.grant().is_none());
        gate.observe(lock.status().confirmed_unlocked());
        let first = gate.grant().unwrap();
        gate.observe(lock.status().confirmed_unlocked());
        assert!(gate.current(first));

        // A lock and unlock drained together cannot replay the old intent.
        lock.observed(Locked);
        gate.observe(lock.status().confirmed_unlocked());
        assert!(!gate.current(first));
        lock.observed(Unlocked);
        gate.observe(lock.status().confirmed_unlocked());
        let after_lock = gate.grant().unwrap();
        assert!(!gate.current(first));
        assert_ne!(first.bind("same-player"), after_lock.bind("same-player"));

        gate.observe(false);
        assert!(!gate.current(after_lock));
        gate.observe(lock.status().confirmed_unlocked());
        let after_sleep = gate.grant().unwrap();
        assert!(!gate.current(after_lock));
        lock.observed(Unknown);
        gate.observe(lock.status().confirmed_unlocked());
        assert!(!gate.current(after_sleep));
        lock.observed(Unlocked);
        gate.observe(lock.status().confirmed_unlocked());
        let before_disconnect = gate.grant().unwrap();
        lock.disconnected();
        gate.observe(lock.status().confirmed_unlocked());
        assert!(!gate.current(before_disconnect));
        assert!(gate.grant().is_none());
    }

    #[test]
    fn inactive_connected_session_invalidates_old_click_without_changing_display_lock() {
        let gate = Permission::default();
        let mut lock = SessionBlank::new(false);
        lock.observed(Unlocked);
        // Same WTS listener, same lock flags, but no active-session proof.
        gate.observe(false);
        assert!(lock.status().confirmed_unlocked());
        assert!(gate.grant().is_none());
        gate.observe(lock.status().confirmed_unlocked());
        let old = gate.grant().unwrap();
        gate.observe(false);
        assert!(!gate.current(old));
        assert!(lock.status().confirmed_unlocked());
        gate.observe(lock.status().confirmed_unlocked());
        let fresh = gate.grant().unwrap();
        assert!(gate.current(fresh));
        assert!(!gate.current(old));
        assert_ne!(old.bind("same-player"), fresh.bind("same-player"));
    }
}
