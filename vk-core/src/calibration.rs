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

/// The four temperature and power values used by local display processing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Input {
    pub cpu_temp: Option<i16>,
    pub gpu_temp: Option<i16>,
    pub cpu_watts: Option<u16>,
    pub gpu_watts: Option<u16>,
}

impl Input {
    fn capture(reading: &Reading) -> Self {
        Self {
            cpu_temp: reading.cpu_temp,
            gpu_temp: reading.gpu_temp,
            cpu_watts: reading.cpu_watts,
            gpu_watts: reading.gpu_watts,
        }
    }
}

impl Input {
    fn corrected(self, settings: &Calibrations) -> Self {
        let temp = |value: Option<i16>, channel| match active(settings, channel) {
            Some(setting) => {
                value.and_then(|x| i16::try_from(to_units(setting.millivalue(i32::from(x)))).ok())
            }
            None => value,
        };
        let watts = |value: Option<u16>, channel| match active(settings, channel) {
            Some(setting) => value.and_then(|x| {
                let milli = setting.millivalue(i32::from(x));
                if milli < 0 {
                    None
                } else {
                    u16::try_from(to_units(milli)).ok()
                }
            }),
            None => value,
        };
        Self {
            cpu_temp: temp(self.cpu_temp, Channel::CpuTemp),
            gpu_temp: temp(self.gpu_temp, Channel::GpuTemp),
            cpu_watts: watts(self.cpu_watts, Channel::CpuWatts),
            gpu_watts: watts(self.gpu_watts, Channel::GpuWatts),
        }
    }
}

fn active(settings: &Calibrations, channel: Channel) -> Option<Linear> {
    settings
        .get(&channel)
        .copied()
        .filter(|setting| *setting != Linear::default())
}

/// Convert the accepted raw acquisition to the display units, without any smoothing.
pub fn calibrated_values(settings: &Calibrations, reading: &Reading) -> Input {
    reading
        .calibration_input
        .unwrap_or_else(|| Input::capture(reading))
        .corrected(settings)
}

/// Keep raw sensor values for the same sample and the safety alert behind a later display transform.
pub fn preserve_source(reading: &mut Reading) {
    let raw = reading
        .calibration_input
        .unwrap_or_else(|| Input::capture(reading));
    reading.calibration_input = Some(raw);
    reading.alert_raw_temperatures = reading.hwinfo_alert.is_some().then_some(AlertTemperatures {
        cpu: raw.cpu_temp,
        gpu: raw.gpu_temp,
    });
}

/// Recompute from the original reading even after coefficients change mid-sample.
pub fn apply(settings: &Calibrations, reading: &mut Reading) {
    let calibrated = settings
        .values()
        .any(|&setting| setting != Linear::default());
    if !calibrated && reading.calibration_input.is_none() {
        return;
    }
    let raw = reading
        .calibration_input
        .unwrap_or_else(|| Input::capture(reading));
    reading.alert_raw_temperatures = (reading.hwinfo_alert.is_some()
        && (active(settings, Channel::CpuTemp).is_some()
            || active(settings, Channel::GpuTemp).is_some()))
    .then_some(AlertTemperatures {
        cpu: raw.cpu_temp,
        gpu: raw.gpu_temp,
    });
    reading.calibration_input = calibrated.then_some(raw);
    let values = raw.corrected(settings);
    reading.cpu_temp = values.cpu_temp;
    reading.gpu_temp = values.gpu_temp;
    reading.cpu_watts = values.cpu_watts;
    reading.gpu_watts = values.gpu_watts;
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
        assert!(!old.contains("smooth_display"));
        let legacy: Config = toml::from_str(&old).unwrap();
        assert!(!legacy.sensor.smooth_display);
        config.sensor.smooth_display = true;
        assert!(config.sensor.same_acquisition(&legacy.sensor));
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
