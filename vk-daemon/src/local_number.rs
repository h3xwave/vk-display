//! Runtime-only consent and display values within the existing authenticated IPC.
use std::time::{Duration, Instant};
use vk_core::{
    config::{Config, Metric},
    ipc::NumberInputStatus,
    local_number::{Pair, Value},
    monitor::{Reading, template},
};

const LIVE_FOR: Duration = Duration::from_secs(15);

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
