//! Authorization and projection for output-only audio visualization.
use std::time::{Duration, Instant};
use vk_core::{
    config::{Config, Metric},
    ipc::{RuntimePermission, SessionLockStatus},
    spectrum::Bands,
};

#[cfg(windows)]
mod wasapi;

pub(super) struct Session {
    supported: bool,
    permission: RuntimePermission,
    #[cfg(windows)]
    worker: wasapi::Source,
}

impl Session {
    pub(super) fn new(supported: bool) -> Self {
        Self {
            supported,
            permission: RuntimePermission::default(),
            #[cfg(windows)]
            worker: wasapi::Source::default(),
        }
    }

    pub(super) fn permission(&self) -> Option<RuntimePermission> {
        self.supported.then_some(self.permission)
    }

    pub(super) fn apply_studio_permission(
        &mut self,
        expected: (&str, u64),
        current: (&str, u64),
        generation: u64,
        allowed: bool,
    ) -> Result<(), &'static str> {
        // A normal edit can advance revision while a revoke is queued.
        // Every request still has to identify the current daemon run.
        if expected.0 != current.0 || allowed && expected.1 != current.1 {
            return Err("后台或配置已变更，请刷新后重试");
        }
        self.set_allowed(generation, allowed)
    }

    fn set_allowed(&mut self, generation: u64, allowed: bool) -> Result<(), &'static str> {
        if !self.supported {
            return Err("这个后台不支持输出频谱");
        }
        // A stale window may revoke conservatively, but can never reopen capture.
        if allowed && generation != self.permission.generation {
            return Err("频谱授权已变更，请刷新后重新确认");
        }
        // A received revoke is an authorization boundary even if already
        // off: another Studio can have an earlier enable queued.
        if !allowed || !self.permission.enabled {
            self.permission.enabled = allowed;
            self.permission.generation = self.permission.generation.wrapping_add(1);
            if !allowed {
                self.suspend();
            }
        }
        Ok(())
    }

    pub(super) fn suspend(&mut self) {
        #[cfg(windows)]
        self.worker.stop();
    }

    fn wanted(&self, output: &Config, stopped: bool, session: SessionLockStatus) -> bool {
        self.supported
            && self.permission.enabled
            && !stopped
            && session.confirmed_unlocked()
            && output
                .cards
                .iter()
                .any(|card| card.visible && card.metric == Metric::Spectrum)
    }

    pub(super) fn update(
        &mut self,
        now: Instant,
        output: &Config,
        stopped: bool,
        session: SessionLockStatus,
    ) -> Option<Bands> {
        let wanted = self.wanted(output, stopped, session);
        #[cfg(windows)]
        return self.worker.update(now, wanted);
        #[cfg(not(windows))]
        {
            let _ = (now, wanted);
            None
        }
    }
}

// A valid preview offer or an existing successful USB submission must be
// recent. A saved layout or a failed frame request proves no visibility.
pub(super) fn has_target(now: Instant, preview: Option<Instant>, usb: Option<Instant>) -> bool {
    preview
        .into_iter()
        .chain(usb)
        .any(|last| now.saturating_duration_since(last) <= Duration::from_secs(3))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vk_core::{config::Card, ipc::SessionLockState};

    #[test]
    fn spectrum_two_studio_windows_cannot_reopen_after_revocation_without_refreshing() {
        let mut source = Session::new(true);
        let first_window = source.permission().unwrap();
        let second_window = source.permission().unwrap();
        assert!(source.set_allowed(first_window.generation, true).is_ok());
        let enabled = source.permission().unwrap();
        assert_eq!(
            enabled,
            RuntimePermission {
                enabled: true,
                generation: 1
            }
        );
        assert!(source.set_allowed(enabled.generation, false).is_ok());
        let revoked = source.permission().unwrap();
        assert_eq!(
            revoked,
            RuntimePermission {
                enabled: false,
                generation: 2
            }
        );
        assert!(source.set_allowed(second_window.generation, true).is_err());
        assert_eq!(source.permission(), Some(revoked));
        assert!(source.set_allowed(revoked.generation, true).is_ok());
        let refreshed = source.permission().unwrap();
        assert_eq!(
            refreshed,
            RuntimePermission {
                enabled: true,
                generation: 3
            }
        );
        assert!(source.set_allowed(refreshed.generation, true).is_ok());
        assert_eq!(source.permission(), Some(refreshed)); // an idempotent click
        // A second window with an older on-state may still turn capture off.
        assert!(source.set_allowed(enabled.generation, false).is_ok());
        assert_eq!(
            source.permission(),
            Some(RuntimePermission {
                enabled: false,
                generation: 4
            })
        );
        assert!(source.set_allowed(refreshed.generation, true).is_err());
    }

    #[test]
    fn spectrum_close_when_already_off_invalidates_a_queued_enable() {
        let mut source = Session::new(true);
        let queued_enable = source.permission().unwrap();
        let close_window = source.permission().unwrap();
        assert!(!queued_enable.enabled && !close_window.enabled);
        assert!(source.set_allowed(close_window.generation, false).is_ok());
        let revoked = source.permission().unwrap();
        assert_eq!(
            revoked,
            RuntimePermission {
                enabled: false,
                generation: 1
            }
        );
        assert!(source.set_allowed(queued_enable.generation, true).is_err());
        assert_eq!(source.permission(), Some(revoked));
        assert!(source.set_allowed(revoked.generation, true).is_ok());
        assert_eq!(
            source.permission(),
            Some(RuntimePermission {
                enabled: true,
                generation: 2
            })
        );
    }

    #[test]
    fn spectrum_target_requires_a_recent_preview_or_existing_usb_submission() {
        let now = Instant::now();
        let recent = now - Duration::from_secs(2);
        let old = now - Duration::from_secs(4);
        assert!(!has_target(now, None, None));
        assert!(!has_target(now, Some(old), Some(old)));
        assert!(has_target(now, Some(recent), None));
        assert!(has_target(now, None, Some(recent)));
    }

    #[test]
    fn spectrum_requires_confirmed_unlock_even_when_display_blackout_is_disabled() {
        let mut watch = crate::session_blank::SessionBlank::new(true);
        let mut source = Session::new(true);
        assert!(source.set_allowed(0, true).is_ok());
        let cfg = Config {
            cards: vec![Card::metric(Metric::Spectrum)],
            ..Config::default()
        };
        assert!(!cfg.display.blank_on_lock);
        assert!(!source.wanted(&cfg, false, watch.status()));
        watch.observed(SessionLockState::Unlocked);
        assert!(source.wanted(&cfg, false, watch.status()));
        watch.observed(SessionLockState::Locked);
        assert!(!watch.refresh(false));
        assert!(!watch.status().blanked && !source.wanted(&cfg, false, watch.status()));
        watch.observed(SessionLockState::Unlocked);
        assert!(source.wanted(&cfg, false, watch.status()));
        watch.observed(SessionLockState::Unknown);
        assert!(!source.wanted(&cfg, false, watch.status()));
        watch.observed(SessionLockState::Unlocked);
        watch.disconnected();
        assert!(!source.wanted(&cfg, false, watch.status()));
        watch.observed(SessionLockState::Unlocked);
        assert!(source.wanted(&cfg, false, watch.status()));
    }

    #[test]
    fn spectrum_wants_only_an_authorized_visible_current_output() {
        // This tests the predicate only; it never constructs an audio client.
        let mut source = Session::new(true);
        let mut output = Config {
            cards: vec![Card::metric(Metric::Spectrum)],
            ..Config::default()
        };
        let unlocked = SessionLockStatus {
            listening: true,
            blanked: false,
            state: SessionLockState::Unlocked,
        };
        assert_eq!(source.permission(), Some(RuntimePermission::default()));
        assert!(!source.wanted(&output, false, unlocked));
        assert!(source.set_allowed(0, true).is_ok());
        assert!(source.wanted(&output, false, unlocked));
        assert!(!source.wanted(&output, true, unlocked));
        output.cards[0].visible = false;
        assert!(!source.wanted(&output, false, unlocked));
        assert!(!source.wanted(&Config::default(), false, unlocked));
        output.cards[0].visible = true;
        assert!(source.set_allowed(1, false).is_ok());
        assert!(!source.wanted(&output, false, unlocked));
        let mut unsupported = Session::new(false);
        assert!(unsupported.set_allowed(0, true).is_err());
        assert_eq!(unsupported.permission(), None);
        assert!(!unsupported.wanted(&output, false, unlocked));
    }
}
