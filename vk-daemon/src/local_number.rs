//! Runtime-only consent and display values within the existing authenticated IPC.
use std::time::{Duration, Instant};
use vk_core::{
    config::{Config, Metric},
    ipc::{ConfigIdentity, NumberInputStatus, Request},
    local_number::{Pair, Value},
    monitor::{Reading, template},
};

const LIVE_FOR: Duration = Duration::from_secs(15);

pub(super) struct SingleNumberContext<'a> {
    pub profile: Option<ConfigIdentity>,
    pub instance: &'a str,
    pub revision: u64,
    pub stopped: bool,
}

#[derive(Default)]
pub(super) struct Source {
    status: NumberInputStatus,
    pair_enabled: bool,
    expires: Option<Instant>,
}

impl Source {
    pub(super) fn status(&self) -> NumberInputStatus {
        self.status
    }

    pub(super) fn pair_permission(&self) -> Option<bool> {
        self.status.enabled.then_some(self.pair_enabled)
    }

    pub(super) fn set_enabled(
        &mut self,
        generation: u64,
        enabled: bool,
        reading: &mut Reading,
    ) -> Result<bool, &'static str> {
        self.check_generation(generation)?;
        if self.status.enabled == enabled {
            return Ok(false);
        }
        self.status.enabled = enabled;
        self.pair_enabled = false;
        self.status.generation = self.status.generation.wrapping_add(1);
        self.expires = None;
        Ok(clear_reading(reading))
    }

    pub(super) fn set_pair_enabled(
        &mut self,
        generation: u64,
        enabled: bool,
        reading: &mut Reading,
    ) -> Result<bool, &'static str> {
        self.authorize(generation)?;
        if self.pair_enabled == enabled {
            return Ok(false);
        }
        self.pair_enabled = enabled;
        self.status.generation = self.status.generation.wrapping_add(1);
        let cleared = !enabled && reading.local_number_pair.take().is_some();
        if cleared {
            self.expires = None;
        }
        Ok(cleared)
    }

    /// The service loop calls this for both single-value wire operations.
    /// Check the frozen target before touching the one existing value source.
    pub(super) fn submit_single(
        &mut self,
        request: Request,
        active: SingleNumberContext<'_>,
        now: Instant,
        reading: &mut Reading,
    ) -> Result<bool, &'static str> {
        let (generation, value) = match request {
            Request::PushNumber {
                instance,
                base,
                generation,
                value,
            } => {
                if instance != active.instance || base != active.revision {
                    return Err("后台或配置已变更，请刷新后重试");
                }
                (generation, value)
            }
            Request::PushBoundNumber { target, value } => {
                if !target.matches_current(active.profile, active.instance, active.revision) {
                    return Err("后台或工作配置已变更，未接受绑定数值");
                }
                (target.generation(), value)
            }
            _ => unreachable!("only single-value requests use this handler"),
        };
        if active.stopped {
            return Err("输出已暂停或清黑，未接受本机数值");
        }
        self.push(generation, value, now, reading)
    }

    pub(super) fn push(
        &mut self,
        generation: u64,
        value: Value,
        now: Instant,
        reading: &mut Reading,
    ) -> Result<bool, &'static str> {
        self.authorize(generation)?;
        self.expires = Some(now + LIVE_FOR);
        let cleared = reading.local_number_pair.take().is_some();
        Ok((reading.local_number.replace(value) != Some(value)) || cleared)
    }

    pub(super) fn push_pair(
        &mut self,
        generation: u64,
        values: Pair,
        now: Instant,
        reading: &mut Reading,
    ) -> Result<bool, &'static str> {
        self.authorize(generation)?;
        if !self.pair_enabled {
            return Err("未启用本机成对数值推送");
        }
        self.expires = Some(now + LIVE_FOR);
        let cleared = reading.local_number.take().is_some();
        Ok((reading.local_number_pair.replace(values) != Some(values)) || cleared)
    }

    pub(super) fn expire(&mut self, now: Instant, reading: &mut Reading) -> bool {
        if self.expires.is_none_or(|end| now < end) {
            return false;
        }
        self.expires = None;
        clear_reading(reading)
    }

    fn authorize(&self, generation: u64) -> Result<(), &'static str> {
        if !self.status.enabled {
            return Err("未启用本机数值推送");
        }
        self.check_generation(generation)
    }

    fn check_generation(&self, generation: u64) -> Result<(), &'static str> {
        if self.status.generation != generation {
            return Err("本机数值授权已变更，请刷新后重试");
        }
        Ok(())
    }
}

fn clear_reading(reading: &mut Reading) -> bool {
    let single = reading.local_number.take().is_some();
    let pair = reading.local_number_pair.take().is_some();
    single || pair
}

pub(super) fn visible_on(cfg: &Config) -> bool {
    cfg.cards.iter().any(|card| {
        card.visible
            && card.metric == Metric::Text
            && template::uses_cli_number(&card.text_template)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bound_single_number_checks_the_live_slot_instance_revision_and_existing_permission() {
        use vk_core::ipc::BoundNumberTarget;

        fn profile(byte: u8) -> ConfigIdentity {
            serde_json::from_value(serde_json::to_value([byte; 16]).unwrap()).unwrap()
        }

        let a = profile(17);
        let b = profile(18);
        let run = "a".repeat(32);
        let old_run = "b".repeat(32);
        let context = |profile, instance, revision, stopped| SingleNumberContext {
            profile,
            instance,
            revision,
            stopped,
        };
        let current = || context(Some(a), &run, 8, false);
        let mut source = Source::default();
        let mut reading = Reading::default();
        let now = Instant::now();
        let zero = Value::try_from(0.).unwrap();
        let seven = Value::try_from(7.).unwrap();

        let bind = |generation| -> BoundNumberTarget {
            serde_json::from_value(serde_json::json!({
                "profile": a, "instance": run, "base": 8, "generation": generation,
            }))
            .unwrap()
        };
        let disabled = bind(0);
        assert!(
            source
                .submit_single(disabled.request(zero), current(), now, &mut reading)
                .is_err()
        );
        assert_eq!(source.status(), NumberInputStatus::default());
        assert!(reading.local_number.is_none());

        source.set_enabled(0, true, &mut reading).unwrap();
        let first = source.status();
        let pinned = bind(first.generation);
        assert!(
            source
                .submit_single(pinned.request(zero), current(), now, &mut reading)
                .unwrap()
        );
        assert_eq!(reading.local_number, Some(zero));
        assert_eq!(source.status(), first);

        let later = now + Duration::from_secs(1);
        for invalid in [
            context(Some(b), &run, 8, false),
            context(None, &run, 8, false),
            context(Some(a), &old_run, 8, false),
            context(Some(a), &run, 9, false),
            context(Some(a), &run, 8, true),
        ] {
            assert!(
                source
                    .submit_single(pinned.request(seven), invalid, later, &mut reading)
                    .is_err()
            );
            assert_eq!(reading.local_number, Some(zero));
            assert_eq!(source.status(), first);
        }
        // A denied request cannot refresh the original value. This is the
        // display lifetime, not an authorization lease.
        assert!(!source.expire(now + LIVE_FOR - Duration::from_millis(1), &mut reading));
        assert!(source.expire(now + LIVE_FOR, &mut reading));
        assert!(reading.local_number.is_none());
        assert_eq!(source.status(), first);

        let later = now + LIVE_FOR + Duration::from_secs(2);
        assert!(
            source
                .submit_single(pinned.request(zero), current(), later, &mut reading)
                .unwrap()
        );
        assert!(
            source
                .set_enabled(first.generation, false, &mut reading)
                .unwrap()
        );
        assert!(reading.local_number.is_none());
        assert!(
            source
                .submit_single(pinned.request(seven), current(), later, &mut reading)
                .is_err()
        );

        source
            .set_enabled(source.status().generation, true, &mut reading)
            .unwrap();
        let renewed = source.status();
        // The unchanged legacy CLI may use its freshly-observed generation.
        assert!(
            source
                .submit_single(
                    Request::PushNumber {
                        instance: run.clone(),
                        base: 8,
                        generation: renewed.generation,
                        value: seven,
                    },
                    current(),
                    later,
                    &mut reading,
                )
                .unwrap()
        );
        // Even for the same profile and run, an old trusted pin is not refreshed.
        assert!(
            source
                .submit_single(pinned.request(zero), current(), later, &mut reading)
                .is_err()
        );
        assert_eq!(reading.local_number, Some(seven));
        assert_eq!(source.status(), renewed);
    }

    #[test]
    fn local_number_pair_requires_separate_permission_and_replaces_only_whole_payloads() {
        fn value(n: f64) -> Value {
            n.try_into().unwrap()
        }
        let pair = Pair {
            a: value(0.),
            b: value(-3.5),
        };
        let mut source = Source::default();
        let mut reading = Reading::default();
        let now = Instant::now();

        assert_eq!(source.pair_permission(), None);
        assert!(source.set_pair_enabled(0, true, &mut reading).is_err());
        assert!(source.push_pair(0, pair, now, &mut reading).is_err());
        source.set_enabled(0, true, &mut reading).unwrap();
        let single_generation = source.status().generation;
        assert_eq!(source.pair_permission(), Some(false));
        source
            .push(single_generation, value(42.), now, &mut reading)
            .unwrap();
        assert!(
            source
                .push_pair(single_generation, pair, now, &mut reading)
                .is_err()
        );
        assert_eq!(reading.local_number, Some(value(42.)));
        assert_eq!(reading.local_number_pair, None);

        assert!(
            !source
                .set_pair_enabled(single_generation, true, &mut reading)
                .unwrap()
        );
        let accepted = source.status().generation;
        assert!(
            source
                .push_pair(single_generation, pair, now, &mut reading)
                .is_err()
        );
        assert!(source.push_pair(accepted, pair, now, &mut reading).unwrap());
        assert_eq!(reading.local_number_pair, Some(pair));
        assert_eq!(reading.local_number, None);

        let refresh = now + Duration::from_secs(1);
        assert!(
            source
                .push(single_generation, value(1.), refresh, &mut reading)
                .is_err()
        );
        assert!(
            source
                .push_pair(single_generation, pair, refresh, &mut reading)
                .is_err()
        );
        let invalid = format!(
            r#"{{"op":"push_number_pair","instance":"fixture","base":0,"generation":{accepted},"values":{{"a":17,"b":"not numeric"}}}}"#
        );
        assert!(serde_json::from_str::<vk_core::ipc::Request>(&invalid).is_err());
        assert_eq!(reading.local_number_pair, Some(pair));
        // Rejection must not alter either number or extend the 15-second lease.
        assert!(!source.expire(refresh, &mut reading));
        assert!(source.expire(now + LIVE_FOR, &mut reading));
        assert_eq!(reading.local_number_pair, None);
        assert!(!source.expire(now + LIVE_FOR, &mut reading));

        source
            .push_pair(accepted, pair, refresh + LIVE_FOR, &mut reading)
            .unwrap();
        assert!(
            source
                .set_pair_enabled(accepted, false, &mut reading)
                .unwrap()
        );
        assert_eq!(reading.local_number_pair, None);
        assert!(source.push_pair(accepted, pair, now, &mut reading).is_err());
        let only_single = source.status().generation;
        assert!(
            source
                .push_pair(only_single, pair, now, &mut reading)
                .is_err()
        );
        source
            .push(only_single, value(0.), now, &mut reading)
            .unwrap();
        assert_eq!(reading.local_number, Some(value(0.)));
        source
            .set_pair_enabled(only_single, true, &mut reading)
            .unwrap();
        let both = source.status().generation;
        source.push_pair(both, pair, now, &mut reading).unwrap();
        source.push(both, value(8.), now, &mut reading).unwrap();
        assert_eq!(reading.local_number, Some(value(8.)));
        assert_eq!(reading.local_number_pair, None);
        source.push_pair(both, pair, now, &mut reading).unwrap();
        source.set_enabled(both, false, &mut reading).unwrap();
        assert_eq!(
            (reading.local_number, reading.local_number_pair),
            (None, None)
        );
        assert_eq!(source.pair_permission(), None);
        let after_revocation = source.status().generation;
        source
            .set_enabled(after_revocation, true, &mut reading)
            .unwrap();
        assert_eq!(source.pair_permission(), Some(false));
        assert!(
            source
                .push_pair(source.status().generation, pair, now, &mut reading)
                .is_err()
        );
    }

    #[test]
    fn local_number_requires_opt_in_expires_once_and_revocation_clears() {
        let mut input = Source::default();
        let mut r = Reading::default();
        let zero = Value::try_from(0.).unwrap();
        let now = Instant::now();
        assert!(input.push(0, zero, now, &mut r).is_err());
        assert!(!input.set_enabled(0, true, &mut r).unwrap());
        let first = input.status().generation;
        assert!(input.push(first, zero, now, &mut r).unwrap());
        assert_eq!(r.local_number, Some(zero));
        let refresh = now + Duration::from_secs(1);
        assert!(!input.push(first, zero, refresh, &mut r).unwrap());
        assert!(!input.expire(now + LIVE_FOR, &mut r));
        assert!(input.expire(refresh + LIVE_FOR, &mut r));
        assert!(r.local_number.is_none());
        assert!(!input.expire(refresh + LIVE_FOR, &mut r));

        assert!(input.push(first, zero, refresh + LIVE_FOR, &mut r).unwrap());
        assert!(input.set_enabled(first, false, &mut r).unwrap());
        assert!(r.local_number.is_none());
        assert!(input.push(first, zero, refresh + LIVE_FOR, &mut r).is_err());
        assert!(
            !input
                .set_enabled(input.status().generation, true, &mut r)
                .unwrap()
        );
        // A request from before the ordinary disable/re-enable must not repopulate it.
        assert!(input.push(first, zero, refresh + LIVE_FOR, &mut r).is_err());
        assert!(r.local_number.is_none());
        let restarted = Source::default();
        assert!(!restarted.status().enabled);
    }
}
