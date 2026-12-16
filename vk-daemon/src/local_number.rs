//! A runtime-only allow switch and value within the existing authenticated IPC.
use std::time::{Duration, Instant};
use vk_core::{
    config::{Config, Metric},
    ipc::NumberInputStatus,
    local_number::Value,
    monitor::{Reading, template},
};

const LIVE_FOR: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(super) struct Source {
    status: NumberInputStatus,
    expires: Option<Instant>,
}

impl Source {
    pub(super) fn status(&self) -> NumberInputStatus {
        self.status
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
        self.status.generation = self.status.generation.wrapping_add(1);
        self.expires = None;
        Ok(reading.local_number.take().is_some())
    }

    pub(super) fn push(
        &mut self,
        generation: u64,
        value: Value,
        now: Instant,
        reading: &mut Reading,
    ) -> Result<bool, &'static str> {
        if !self.status.enabled {
            return Err("未启用本机数值推送");
        }
        self.check_generation(generation)?;
        self.expires = Some(now + LIVE_FOR);
        Ok(reading.local_number.replace(value) != Some(value))
    }

    pub(super) fn expire(&mut self, now: Instant, reading: &mut Reading) -> bool {
        if self.expires.is_none_or(|end| now < end) {
            return false;
        }
        self.expires = None;
        reading.local_number.take().is_some()
    }

    fn check_generation(&self, generation: u64) -> Result<(), &'static str> {
        if self.status.generation != generation {
            return Err("本机数值授权已变更，请刷新后重试");
        }
        Ok(())
    }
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
