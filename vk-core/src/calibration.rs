use crate::monitor::{AlertTemperatures, Reading};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    CpuTemp,
    CpuWatts,
    GpuTemp,
    GpuWatts,
}

impl Channel {
    pub const ALL: [Self; 4] = [Self::CpuTemp, Self::CpuWatts, Self::GpuTemp, Self::GpuWatts];
}

/// Thousandths keep coefficients exact, comparable in config revisions, and finite on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Linear {
    pub k_milli: i32,
    pub b_milli: i32,
}

impl Default for Linear {
    fn default() -> Self {
        Self {
            k_milli: 1000,
            b_milli: 0,
        }
    }
}

impl Linear {
    pub fn from_coefficients(k: f64, b: f64) -> Option<Self> {
        fn encode(value: f64) -> Option<i32> {
            let scaled = (value * 1000.).round();
            (f64::from(i32::MIN)..=f64::from(i32::MAX))
                .contains(&scaled)
                .then_some(scaled as i32)
        }
        Some(Self {
            k_milli: encode(k)?,
            b_milli: encode(b)?,
        })
    }

    pub fn coefficients(self) -> (f64, f64) {
        (
            f64::from(self.k_milli) / 1000.,
            f64::from(self.b_milli) / 1000.,
        )
    }

    fn millivalue(self, x: i32) -> i64 {
        i64::from(self.k_milli) * i64::from(x) + i64::from(self.b_milli)
    }
}

fn to_units(milli: i64) -> i64 {
    // All supported inputs are i16/u16, so the adjustment is far from i64 limits.
    (milli + 500 * milli.signum()) / 1000
}

pub type Calibrations = BTreeMap<Channel, Linear>;

/// The four uncorrected normalized readings, kept only inside the display pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Input {
    cpu_temp: Option<i16>,
    gpu_temp: Option<i16>,
    cpu_watts: Option<u16>,
    gpu_watts: Option<u16>,
}

/// Recompute from the original reading even after coefficients change mid-sample.
pub fn apply(settings: &Calibrations, reading: &mut Reading) {
    let enabled = |channel| {
        settings
            .get(&channel)
            .copied()
            .filter(|setting| *setting != Linear::default())
    };
    let active = settings
        .values()
        .any(|&setting| setting != Linear::default());
    if !active && reading.calibration_input.is_none() {
        return;
    }
    let raw = reading.calibration_input.unwrap_or(Input {
        cpu_temp: reading.cpu_temp,
        gpu_temp: reading.gpu_temp,
        cpu_watts: reading.cpu_watts,
        gpu_watts: reading.gpu_watts,
    });
    reading.alert_raw_temperatures = (reading.hwinfo_alert.is_some()
        && (enabled(Channel::CpuTemp).is_some() || enabled(Channel::GpuTemp).is_some()))
    .then_some(AlertTemperatures {
        cpu: raw.cpu_temp,
        gpu: raw.gpu_temp,
    });
    reading.calibration_input = active.then_some(raw);
    let temperature = |value: Option<i16>, channel| {
        if let Some(setting) = enabled(channel) {
            value.and_then(|x| i16::try_from(to_units(setting.millivalue(i32::from(x)))).ok())
        } else {
            value
        }
    };
    let watts = |value: Option<u16>, channel| {
        if let Some(setting) = enabled(channel) {
            value.and_then(|x| {
                let milli = setting.millivalue(i32::from(x));
                (milli >= 0)
                    .then(|| u16::try_from(to_units(milli)).ok())
                    .flatten()
            })
        } else {
            value
        }
    };
    reading.cpu_temp = temperature(raw.cpu_temp, Channel::CpuTemp);
    reading.gpu_temp = temperature(raw.gpu_temp, Channel::GpuTemp);
    reading.cpu_watts = watts(raw.cpu_watts, Channel::CpuWatts);
    reading.gpu_watts = watts(raw.gpu_watts, Channel::GpuWatts);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::{Card, Config, Metric},
        monitor::{HwinfoAlertSample, Renderer},
    };
    use std::path::Path;

    #[test]
    fn legacy_config_and_integer_rounding_remain_exact() {
        let mut config = Config::default();
        let old = config.to_toml().unwrap();
        assert!(!old.contains("calibration"));
        assert!(
            toml::from_str::<Config>(&old)
                .unwrap()
                .sensor
                .calibration
                .is_empty()
        );
        let precision = Linear::from_coefficients(1.234, -2.5).unwrap();
        assert_eq!(precision.coefficients(), (1.234, -2.5));
        assert_eq!(to_units(1500), 2);
        assert_eq!(to_units(-1500), -2);
        for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::MAX] {
            assert!(Linear::from_coefficients(invalid, 0.).is_none());
            assert!(Linear::from_coefficients(1., invalid).is_none());
        }
        config
            .sensor
            .calibration
            .insert(Channel::CpuTemp, precision);
        let encoded = config.to_toml().unwrap();
        assert_eq!(toml::from_str::<Config>(&encoded).unwrap(), config);
        assert!(
            toml::from_str::<Config>(&encoded.replace("k_milli = 1234", "k_milli = nan")).is_err()
        );
    }

    #[test]
    fn calibrated_renderer_preserves_missing_zero_and_hwinfo_alert_temperature() {
        let mut reading = Reading {
            cpu_temp: Some(54),
            cpu_watts: Some(0),
            gpu_watts: Some(1),
            hwinfo_alert: Some(HwinfoAlertSample {
                epoch_secs: 10,
                age_secs: 0,
                cpu_temp_id: Some((1, 2)),
                gpu_temp_id: None,
            }),
            ..Reading::default()
        };
        let config = Config {
            cards: vec![Card::metric(Metric::Cpu)],
            ..Config::default()
        };
        let mut renderer = Renderer::new();
        let original = renderer
            .render(&config, &reading, Path::new("."), 0)
            .to_vec();
        apply(&Calibrations::new(), &mut reading);
        assert_eq!(
            renderer.render(&config, &reading, Path::new("."), 0),
            original
        );
        assert!(reading.alert_raw_temperatures.is_none());

        let settings = Calibrations::from([
            (
                Channel::CpuTemp,
                Linear::from_coefficients(1.5, -4.).unwrap(),
            ),
            (
                Channel::GpuTemp,
                Linear::from_coefficients(0., 50.).unwrap(),
            ),
            (
                Channel::CpuWatts,
                Linear::from_coefficients(2., 0.).unwrap(),
            ),
            (
                Channel::GpuWatts,
                Linear::from_coefficients(1., -1.4).unwrap(),
            ),
        ]);
        apply(&settings, &mut reading);
        assert_eq!(reading.cpu_temp, Some(77));
        assert_eq!(reading.gpu_temp, None);
        assert_eq!(reading.cpu_watts, Some(0));
        assert_eq!(reading.gpu_watts, None);
        assert_eq!(
            reading.alert_raw_temperatures,
            Some(AlertTemperatures {
                cpu: Some(54),
                gpu: None
            })
        );
        assert_eq!(
            reading.for_status().alert_raw_temperatures,
            reading.alert_raw_temperatures
        );
        assert_ne!(
            renderer.render(&config, &reading, Path::new("."), 0),
            original
        );
    }
}
