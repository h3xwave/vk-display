//! Read-only Radeon telemetry. No settings, tuning or installed-driver changes.
use vk_core::monitor::{Reading, ThermalChannel};

mod native;
#[cfg(windows)]
pub use native::Adlx;

#[derive(Clone, Debug, Default)]
struct Sample {
    load: Option<f64>,
    temperature: Option<f64>,
    board_power: Option<f64>,
    gpu_power: Option<f64>,
    used_mib: Option<i32>,
    total_mib: Option<u32>,
}

impl Sample {
    fn selected_power(&self) -> Option<(u16, ThermalChannel)> {
        let measured = |v: Option<f64>, channel| {
            v.filter(|x| (0. ..=3000.).contains(x))
                .map(|n| (n.round() as u16, channel))
        };
        measured(self.board_power, ThermalChannel::AdlxBoardPower)
            .or_else(|| measured(self.gpu_power, ThermalChannel::AdlxChipPower))
    }

    fn apply(&self, name: &str, reading: &mut Reading) -> bool {
        let safe = |v: Option<f64>, min: f64, max: f64| {
            v.filter(|x| (min..=max).contains(x)).map(f64::round)
        };
        let load = safe(self.load, 0., 100.).map(|n| n as u8);
        let temperature = safe(self.temperature, -80., 160.).map(|n| n as i16);
        let power = self.selected_power().map(|(value, _)| value);
        let total = self.total_mib.filter(|n| (1..=(1 << 20)).contains(n));
        let used = self
            .used_mib
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n <= total.unwrap_or(1 << 20));
        if load.is_none()
            && temperature.is_none()
            && power.is_none()
            && used.is_none()
            && total.is_none()
        {
            return false;
        }
        for (label, value, unit) in [
            ("使用率", self.load, "%"),
            ("温度", self.temperature, "°C"),
            ("板载功耗", self.board_power, "W"),
            ("芯片功耗", self.gpu_power, "W"),
            ("已用显存", self.used_mib.map(f64::from), "MiB"),
            ("总显存", self.total_mib.map(f64::from), "MiB"),
        ] {
            if let Some(value) = value.filter(|x| x.is_finite()) {
                reading.raw("ADLX 原始", name, label, value, unit);
            }
        }
        reading.gpu_name = name.to_owned();
        reading.gpu_pct = load;
        reading.gpu_temp = temperature;
        reading.gpu_watts = power;
        reading.vram_total = total.map(|n| u64::from(n) << 20);
        reading.vram_used = used.map(|n| u64::from(n) << 20);
        true
    }
}

fn select(ids: &[i32], target: Option<i32>) -> Result<usize, String> {
    if ids.is_empty() {
        return Err("ADLX 未报告 AMD 显卡".into());
    }
    if ids
        .iter()
        .enumerate()
        .any(|(index, id)| ids[..index].contains(id))
    {
        return Err("ADLX 返回重复显卡 ID，未采集".into());
    }
    match target {
        Some(target) => ids
            .iter()
            .position(|id| *id == target)
            .ok_or_else(|| format!("ADLX 未找到显卡 ID {target}；可用 ID：{ids:?}")),
        None if ids.len() == 1 => Ok(0),
        None => Err(format!("ADLX 检测到多张 AMD 显卡；请选择 ID：{ids:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_adapter_selection_is_not_a_list_index() {
        assert_eq!(select(&[7], None), Ok(0));
        assert_eq!(select(&[19, -2], Some(-2)), Ok(1));
        assert!(select(&[19, -2], None).is_err());
        assert!(select(&[19, -2], Some(1)).is_err());
        assert!(select(&[7, 7], Some(7)).is_err());
    }
    #[test]
    fn selected_power_kind_follows_valid_board_and_chip_fallback() {
        let mut sample = Sample {
            board_power: Some(190.),
            gpu_power: Some(85.),
            ..Sample::default()
        };
        assert_eq!(
            sample.selected_power(),
            Some((190, ThermalChannel::AdlxBoardPower))
        );
        sample.board_power = Some(f64::NAN);
        assert_eq!(
            sample.selected_power(),
            Some((85, ThermalChannel::AdlxChipPower))
        );
        sample.gpu_power = None;
        assert!(sample.selected_power().is_none());
    }

    #[test]
    fn validates_readings_and_never_reuses_other_gpu_samples() {
        let mut r = Reading::default();
        assert!(
            Sample {
                load: Some(55.7),
                temperature: Some(71.),
                board_power: Some(201.2),
                gpu_power: Some(170.),
                used_mib: Some(1024),
                total_mib: Some(8192)
            }
            .apply("first", &mut r)
        );
        assert_eq!(
            (r.gpu_pct, r.gpu_watts, r.vram_used),
            (Some(56), Some(201), Some(1 << 30))
        );
        assert!(
            Sample {
                load: Some(f64::NAN),
                temperature: Some(500.),
                board_power: Some(-1.),
                gpu_power: Some(81.),
                used_mib: Some(9000),
                total_mib: Some(8192)
            }
            .apply("second", &mut r)
        );
        assert_eq!(
            (r.gpu_pct, r.gpu_temp, r.gpu_watts, r.vram_used),
            (None, None, Some(81), None)
        );
        assert!(!Sample::default().apply("empty", &mut Reading::default()));
    }
}
