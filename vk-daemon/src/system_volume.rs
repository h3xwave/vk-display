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
    pub(crate) route_changed: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Notices {
    pub(crate) volume: bool,
    pub(crate) route: bool,
}

#[cfg(any(windows, test))]
#[derive(Default)]
struct RouteIdentity(Option<Vec<u16>>);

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

    pub(crate) fn configure(&mut self, wanted: Notices) {
        #[cfg(windows)]
        self.endpoint.configure(wanted);
        #[cfg(not(windows))]
        let _ = wanted;
    }

    pub(crate) fn update(&mut self, wanted: Notices) -> Update {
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
    use super::{Level, RouteIdentity, Update};
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };

    // One coherent word: endpoint era | route flags | level pending | last level.
    // Consuming clears only pending, so repeats stay deduplicated; a
    // concurrent writer cannot be dropped or reorder dedup and publication.
    const VALUE: u64 = 0xff;
    const PENDING: u64 = 1 << 8;
    const ROUTE_PENDING: u64 = 1 << 9;
    const ROUTE_RESET: u64 = 1 << 10;
    const ERA_STEP: u64 = 1 << 11;
    const ERA: u64 = !(ERA_STEP - 1);

    #[derive(Default)]
    pub(super) struct Feed {
        slot: AtomicU64,
    }

    impl Feed {
        fn update_slot(&self, next: impl Fn(u64) -> Option<u64>) -> Option<u64> {
            self.update_from(self.slot.load(Ordering::Acquire), next)
        }

        fn update_from(&self, mut word: u64, next: impl Fn(u64) -> Option<u64>) -> Option<u64> {
            while let Some(value) = next(word) {
                match self.slot.compare_exchange_weak(
                    word,
                    value,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(previous) => return Some(previous),
                    Err(current) => word = current,
                }
            }
            None
        }

        pub(super) fn replace_endpoint(&self, no_route: bool) {
            let _ = self.update_slot(|word| {
                let route = if no_route {
                    ROUTE_RESET
                } else {
                    word & (ROUTE_RESET | ROUTE_PENDING)
                };
                Some((word & ERA).wrapping_add(ERA_STEP) | route)
            });
        }

        pub(super) fn observe_route(
            &self,
            era: u64,
            route: &mut RouteIdentity,
            id: Option<Vec<u16>>,
        ) {
            self.commit_route(self.slot.load(Ordering::Acquire), era, route, id);
        }

        fn commit_route(
            &self,
            snapshot: u64,
            era: u64,
            route: &mut RouteIdentity,
            id: Option<Vec<u16>>,
        ) {
            // Consuming loss and publishing the edge are one transaction. If a
            // newer callback wins, retain the worker's last committed identity.
            let committed = self.update_from(snapshot, |word| {
                if word & ERA != era {
                    return None;
                }
                let next = word & !ROUTE_RESET;
                Some(match (route.0.as_deref(), id.as_deref()) {
                    (_, None) => next & !ROUTE_PENDING,
                    (Some(old), Some(now)) if word & ROUTE_RESET == 0 && old != now => {
                        next | ROUTE_PENDING
                    }
                    _ => next, // Same identity or a new silent baseline.
                })
            });
            if committed.is_some() {
                route.0 = id;
            }
        }

        pub(super) fn era(&self) -> u64 {
            self.slot.load(Ordering::Acquire) & ERA
        }

        pub(super) fn bind(self: &Arc<Self>, era: u64, baseline: Level) -> Option<Input> {
            self.update_slot(|word| {
                (word & (ERA | VALUE) == era).then_some(word | baseline.encoded())
            })?;
            Some(Input {
                owner: Arc::clone(self),
                era,
            })
        }

        pub(super) fn take(&self, seen: &mut u64) -> Update {
            let word = self.slot.load(Ordering::Acquire);
            let pending = PENDING | ROUTE_PENDING;
            let word = if word & pending != 0 {
                self.slot.fetch_and(!pending, Ordering::AcqRel)
            } else {
                word
            };
            let era = word & ERA;
            Update {
                new_endpoint: std::mem::replace(seen, era) != era,
                level: (word & PENDING != 0).then(|| Level::decode(word & VALUE)),
                route_changed: word & ROUTE_PENDING != 0,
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
            let _ = self.owner.update_slot(|word| {
                (word & ERA == self.era && word & VALUE != value)
                    .then_some((word & !VALUE) | PENDING | value)
            });
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn duplicate_between_snapshot_and_commit_does_not_lose_the_route_edge() {
            let feed = Feed::default();
            let mut route = RouteIdentity::default();
            let mut seen = 0;
            feed.observe_route(feed.era(), &mut route, Some(vec![1]));
            assert!(!feed.take(&mut seen).route_changed);

            feed.replace_endpoint(false);
            let first_b = feed.slot.load(Ordering::Acquire);
            // The first B sample has already loaded the word it would publish.
            // Windows repeats the same callback before that write is attempted.
            feed.replace_endpoint(false);
            feed.commit_route(first_b, first_b & ERA, &mut route, Some(vec![2]));
            assert_eq!(
                route.0.as_deref(),
                Some(&[1][..]),
                "stale era cannot change the baseline"
            );
            assert!(!feed.take(&mut seen).route_changed);

            feed.observe_route(feed.era(), &mut route, Some(vec![2]));
            assert!(feed.take(&mut seen).route_changed);
            feed.replace_endpoint(false);
            feed.observe_route(feed.era(), &mut route, Some(vec![2]));
            assert!(
                !feed.take(&mut seen).route_changed,
                "the duplicate never produces a second notice"
            );

            feed.replace_endpoint(true);
            let lost = feed.slot.load(Ordering::Acquire);
            feed.replace_endpoint(false);
            feed.commit_route(lost, lost & ERA, &mut route, None);
            assert_ne!(feed.slot.load(Ordering::Acquire) & ROUTE_RESET, 0);
            feed.observe_route(feed.era(), &mut route, Some(vec![3]));
            assert!(
                !feed.take(&mut seen).route_changed,
                "loss plus return is still a silent baseline"
            );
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
    fn route_is_an_edge_between_known_ids_and_never_replays_an_unknown_transition() {
        let feed = Arc::new(Feed::default());
        let mut route = RouteIdentity::default();
        let id = |n| Some(vec![n]);
        let mut seen = 0;
        feed.observe_route(feed.era(), &mut route, id(1));
        assert!(
            !feed.take(&mut seen).route_changed,
            "first device is a baseline"
        );
        feed.replace_endpoint(false);
        feed.observe_route(feed.era(), &mut route, id(1));
        assert!(!feed.take(&mut seen).route_changed, "duplicate device");

        feed.replace_endpoint(false);
        feed.observe_route(feed.era(), &mut route, id(2));
        feed.replace_endpoint(false);
        feed.observe_route(feed.era(), &mut route, id(2));
        let level_input = feed.bind(feed.era(), level(44, false)).unwrap();
        level_input.notify(level(45, false));
        let next = feed.take(&mut seen);
        assert!(next.route_changed);
        assert_eq!(next.level, Some(level(45, false)));
        assert!(!feed.take(&mut seen).route_changed, "one visible edge");

        let stale = feed.era();
        feed.replace_endpoint(true);
        feed.replace_endpoint(false);
        feed.observe_route(stale, &mut route, id(3));
        feed.observe_route(feed.era(), &mut route, id(3));
        assert!(
            !feed.take(&mut seen).route_changed,
            "the loss was coalesced before the new baseline"
        );

        feed.replace_endpoint(false);
        feed.observe_route(feed.era(), &mut route, id(4));
        feed.replace_endpoint(true);
        assert!(
            !feed.take(&mut seen).route_changed,
            "loss discards an unpainted notice"
        );
        feed.observe_route(feed.era(), &mut route, None);
        feed.replace_endpoint(false);
        feed.observe_route(feed.era(), &mut route, id(4));
        assert!(
            !feed.take(&mut seen).route_changed,
            "recovery quietly sets a baseline"
        );

        let ready = Arc::new(Feed::default());
        let mut after_unlock = RouteIdentity::default();
        ready.observe_route(ready.era(), &mut after_unlock, id(5));
        assert!(
            !ready.take(&mut 0).route_changed,
            "a fresh worker never replays the previous session"
        );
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
        feed.replace_endpoint(false);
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
