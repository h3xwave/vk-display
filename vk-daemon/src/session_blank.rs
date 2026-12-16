//! Only an output mask: it never edits the saved profile or manual controls.
use vk_core::ipc::{SessionLockState, SessionLockStatus};

pub(crate) struct SessionBlank {
    listening: bool,
    state: SessionLockState,
    blanked: bool,
}
impl SessionBlank {
    pub(crate) fn new(demo: bool) -> Self {
        Self {
            listening: demo,
            state: SessionLockState::Unknown,
            blanked: false,
        }
    }

    pub(crate) fn observed(&mut self, state: SessionLockState) {
        self.listening = true;
        self.confirm(state);
    }

    #[cfg(any(windows, test))]
    pub(crate) fn disconnected(&mut self) {
        self.listening = false;
        self.confirm(SessionLockState::Unknown);
    }

    fn confirm(&mut self, state: SessionLockState) {
        // Missing evidence cannot release a lock we have already observed.
        if state != SessionLockState::Unknown || self.state != SessionLockState::Locked {
            self.state = state;
        }
    }

    pub(crate) fn masks_output(&self, enabled: bool) -> bool {
        enabled && self.state != SessionLockState::Unlocked
    }

    pub(crate) fn refresh(&mut self, enabled: bool) -> bool {
        let next = self.masks_output(enabled);
        let changed = next != self.blanked;
        self.blanked = next;
        changed
    }

    pub(crate) fn status(&self) -> SessionLockStatus {
        SessionLockStatus {
            listening: self.listening,
            blanked: self.blanked,
            state: self.state,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SessionLockState::{Locked, Unknown, Unlocked};

    #[test]
    fn opted_in_startup_timeout_or_unknown_snapshot_hold_black_until_reliable_unlock() {
        let mut state = SessionBlank::new(false);
        // No readiness/initial snapshot arrived before the first render.
        assert!(!state.status().listening);
        assert!(!state.refresh(false));
        assert!(state.refresh(true));
        assert_eq!(state.status().state, Unknown);
        assert!(state.status().blanked);
        state.observed(Unknown);
        assert!(state.status().listening);
        assert!(!state.refresh(true));
        assert!(state.status().blanked);
        state.observed(Unlocked);
        assert!(state.refresh(true));
        assert!(!state.status().blanked);
        state.disconnected();
        assert_eq!(state.status().state, Unknown);
        assert!(
            state.refresh(true),
            "an old unlocked observation cannot outlive the listener"
        );
        assert!(state.status().blanked);
    }

    #[test]
    fn lock_and_listener_loss_in_one_drain_still_go_black_and_disable_is_explicit() {
        let mut state = SessionBlank::new(false);
        state.observed(Unlocked);
        assert!(!state.refresh(true));
        // The service drains both messages before deciding whether to render.
        state.observed(Locked);
        state.disconnected();
        assert_eq!(state.status().state, Locked);
        assert!(!state.status().listening);
        assert!(state.refresh(true));
        assert!(state.status().blanked);
        state.observed(Unknown);
        assert_eq!(state.status().state, Locked);
        assert!(!state.refresh(true));
        assert!(state.refresh(false));
        assert!(!state.status().blanked);
        assert!(
            state.refresh(true),
            "re-enabling must not treat missing evidence as unlock"
        );
        assert!(state.status().blanked);
        state.observed(Unlocked);
        assert!(state.refresh(true));
        assert!(!state.status().blanked);
    }
}
