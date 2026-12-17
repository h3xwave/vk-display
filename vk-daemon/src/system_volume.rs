//! Runtime-only, read-only master-output volume notification projection.
use vk_core::{ipc::SessionLockStatus, live_banner::BannerText};

#[cfg(windows)]
mod endpoint;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Level {
    percent: u8,
    muted: bool,
}

impl Level {
    #[cfg(any(windows, test))]
    fn from_scalar(scalar: f32, muted: bool) -> Option<Self> {
        (0.0..=1.0).contains(&scalar).then(|| Self {
            percent: (scalar * 100.).round() as u8,
            muted,
        })
    }

    #[cfg(any(windows, test))]
    fn encoded(self) -> u64 {
        // Zero denotes an unbound endpoint, not a real 0% reading.
        u64::from(self.percent) * 2 + u64::from(self.muted) + 1
    }

    #[cfg(any(windows, test))]
    fn decode(encoded: u64) -> Self {
        let key = encoded - 1;
        Self {
            percent: (key / 2) as u8,
            muted: key & 1 != 0,
        }
    }

    pub(crate) fn text(self) -> BannerText {
        let state = if self.muted { "静音" } else { "音量" };
        BannerText::new(format!("系统{state} {}%", self.percent))
            .expect("fixed local label and an integer percentage")
    }
}

#[derive(Default)]
pub(crate) struct Update {
    pub(crate) new_endpoint: bool,
    pub(crate) level: Option<Level>,
}

pub(crate) fn allowed(
    enabled: bool,
    stopped: bool,
    sleeping: bool,
    session: SessionLockStatus,
) -> bool {
    enabled && !stopped && !sleeping && session.confirmed_unlocked()
}

#[derive(Default)]
pub(crate) struct Source {
    #[cfg(windows)]
    endpoint: endpoint::Source,
}

impl Source {
    pub(crate) fn stop(&mut self) {
        #[cfg(windows)]
        self.endpoint.stop();
    }

    pub(crate) fn update(&mut self, wanted: bool) -> Update {
        #[cfg(windows)]
        return self.endpoint.update(wanted);
        #[cfg(not(windows))]
        {
            let _ = wanted;
            Update::default()
        }
    }
}

/// One latest value, scoped to the active registration. This uses only
/// nonblocking callback operations; COM ownership lives on the worker.
#[cfg(any(windows, test))]
mod feed {
    use super::{Level, Update};
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };

    // One coherent word: endpoint era | pending bit | last encoded value.
    // Consuming clears only pending, so repeats stay deduplicated; a
    // concurrent writer cannot be dropped or reorder dedup and publication.
    const VALUE: u64 = 0xff;
    const PENDING: u64 = 1 << 8;
    const ERA_STEP: u64 = 1 << 9;
    const ERA: u64 = !(ERA_STEP - 1);

    #[derive(Default)]
    pub(super) struct Feed {
        slot: AtomicU64,
    }

    impl Feed {
        fn update_slot(&self, next: impl Fn(u64) -> Option<u64>) {
            let mut word = self.slot.load(Ordering::Acquire);
            while let Some(value) = next(word) {
                match self.slot.compare_exchange_weak(
                    word,
                    value,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => return,
                    Err(current) => word = current,
                }
            }
        }

        pub(super) fn replace_endpoint(&self) {
            self.update_slot(|word| Some((word & ERA).wrapping_add(ERA_STEP)));
        }

        pub(super) fn era(&self) -> u64 {
            self.slot.load(Ordering::Acquire) & ERA
        }

        pub(super) fn bind(self: &Arc<Self>, era: u64, baseline: Level) -> Option<Input> {
            self.slot
                .compare_exchange(
                    era,
                    era | baseline.encoded(),
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .ok()?;
            Some(Input {
                owner: Arc::clone(self),
                era,
            })
        }

        pub(super) fn take(&self, seen: &mut u64) -> Update {
            let word = self.slot.load(Ordering::Acquire);
            let word = if word & PENDING != 0 {
                self.slot.fetch_and(!PENDING, Ordering::AcqRel)
            } else {
                word
            };
            let era = word & ERA;
            Update {
                new_endpoint: std::mem::replace(seen, era) != era,
                level: (word & PENDING != 0).then(|| Level::decode(word & VALUE)),
            }
        }
    }

    pub(super) struct Input {
        owner: Arc<Feed>,
        era: u64,
    }

    impl Input {
        pub(super) fn notify(&self, level: Level) {
            let value = level.encoded();
            self.owner.update_slot(|word| {
                (word & ERA == self.era && word & VALUE != value)
                    .then_some(self.era | PENDING | value)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use feed::Feed;
    use std::sync::{Arc, Barrier};
    use vk_core::ipc::SessionLockState::{Locked, Unknown, Unlocked};

    fn level(percent: u8, muted: bool) -> Level {
        Level { percent, muted }
    }

    #[test]
    fn first_endpoint_is_a_silent_baseline_and_only_master_changes_coalesce() {
        assert_eq!(Level::from_scalar(0.0, false), Some(level(0, false)));
        let feed = Arc::new(Feed::default());
        let mut seen = 0;
        let input = feed.bind(feed.era(), level(50, false)).unwrap();
        input.notify(level(50, false));
        assert!(feed.take(&mut seen).level.is_none());
        input.notify(level(47, false));
        input.notify(level(48, true));
        input.notify(level(48, true));
        assert_eq!(feed.take(&mut seen).level, Some(level(48, true)));
        input.notify(level(48, true));
        assert!(feed.take(&mut seen).level.is_none());
    }

    #[test]
    fn endpoint_replacement_drops_pending_and_late_prior_events() {
        let feed = Arc::new(Feed::default());
        let mut seen = 0;
        let old_era = feed.era();
        let old = feed.bind(old_era, level(38, false)).unwrap();
        old.notify(level(55, false));
        feed.replace_endpoint();
        assert!(feed.bind(old_era, level(99, false)).is_none());
        let new = feed.bind(feed.era(), level(21, false)).unwrap();
        new.notify(level(21, false));
        let first = feed.take(&mut seen);
        assert!(first.new_endpoint);
        assert!(first.level.is_none());
        new.notify(level(22, true));
        old.notify(level(99, false));
        assert_eq!(feed.take(&mut seen).level, Some(level(22, true)));
    }

    #[test]
    fn one_shot_final_notification_is_seen_once_even_during_a_read() {
        let feed = Arc::new(Feed::default());
        let input = feed.bind(feed.era(), level(0, false)).unwrap();
        let gate = Barrier::new(2);
        let verified = std::thread::scope(|scope| {
            scope.spawn(|| {
                for percent in 1..=64 {
                    gate.wait();
                    input.notify(level(percent, false));
                    gate.wait();
                }
            });
            let mut seen = 0;
            let mut verified = true;
            for percent in 1..=64 {
                gate.wait();
                let concurrent = feed.take(&mut seen).level;
                gate.wait();
                let next = feed.take(&mut seen).level;
                let expected = Some(level(percent, false));
                verified &= (concurrent, next) == (expected, None)
                    || (concurrent, next) == (None, expected);
            }
            verified
        });
        assert!(verified);
    }

    #[test]
    fn unlock_and_wake_start_a_fresh_silent_registration_without_replay() {
        let session = |state| SessionLockStatus {
            listening: true,
            state,
            blanked: false,
        };
        assert!(!allowed(false, false, false, session(Unlocked)));
        assert!(!allowed(true, true, false, session(Unlocked)));
        assert!(!allowed(true, false, true, session(Unlocked)));
        assert!(!allowed(true, false, false, session(Locked)));
        assert!(!allowed(true, false, false, session(Unknown)));
        assert!(allowed(true, false, false, session(Unlocked)));
        let old_feed = Arc::new(Feed::default());
        let stale = old_feed.bind(old_feed.era(), level(30, false)).unwrap();
        stale.notify(level(31, false));
        // Stop abandons the old logical feed; a worker created after a
        // confirmed unlock or wake learns only its own fresh baseline.
        let new_feed = Arc::new(Feed::default());
        let next = new_feed.bind(new_feed.era(), level(42, false)).unwrap();
        next.notify(level(42, false));
        stale.notify(level(15, true));
        let mut seen = 0;
        assert!(new_feed.take(&mut seen).level.is_none());
        next.notify(level(42, true));
        assert_eq!(new_feed.take(&mut seen).level, Some(level(42, true)));
    }
}
