use std::time::{Duration, Instant};
use sysinfo::{Networks, System};
use vk_core::{
    config::{SensorSource, Sensors},
    monitor::{
        Music, Reading, SensorProvider, SensorRow, ThermalChannel, ThermalOrigin, ThermalProvider,
    },
};

pub struct Basic {
    sys: System,
    net: Networks,
    last: Instant,
    sample_no: u64,
    demo: bool,
    cpu_name: String,
    cpu_cores: Option<u16>,
    next_cpu_clock: Instant,
    #[cfg(windows)]
    disk_io: Option<crate::disk_io::DiskIoSampler>,
    #[cfg(windows)]
    disks: Vec<vk_core::disk_capacity::DiskVolume>,
    #[cfg(windows)]
    next_disk_capacity: Instant,
    #[cfg(windows)]
    nvml: Option<crate::nvml::Nvml>,
    #[cfg(windows)]
    retry_nvml: Instant,
    #[cfg(windows)]
    nvml_error: String,
    #[cfg(windows)]
    nvml_catalog: (Vec<vk_core::monitor::NvmlAdapter>, bool),
    #[cfg(windows)]
    refresh_nvml: Instant,
    #[cfg(windows)]
    adlx: Option<crate::adlx::Adlx>,
    #[cfg(windows)]
    retry_adlx: Instant,
    #[cfg(windows)]
    adlx_error: String,
}
#[cfg(any(windows, test))]
fn lhm_gpu_pinned(sensor: &Sensors) -> bool {
    sensor.source == SensorSource::Auto && sensor.lhm_port != 0 && !sensor.lhm_gpu_id.is_empty()
}

fn average_cpu_mhz(frequencies: impl Iterator<Item = u64>) -> Option<u32> {
    let (sum, count) = frequencies
        .filter(|value| (1..=20_000).contains(value))
        .fold((0, 0), |(sum, count), value| (sum + value, count + 1));
    sum.checked_div(count).map(|value| value as u32)
}

pub(crate) fn set_demo_media(reading: &mut Reading, enabled: bool) {
    reading.music = enabled.then(|| Music {
        title: "霓虹轨道 · 演示".into(),
        artist: "VK Display".into(),
        playing: true,
        cover: vec![],
    });
    reading.music_progress = None;
    reading.media = if enabled { "模拟曲目" } else { "已停用" }.into();
}

impl Basic {
    pub fn new(demo: bool) -> Self {
        let mut sys = System::new();
        sys.refresh_cpu_list(sysinfo::CpuRefreshKind::everything());
        let cpu_name = sys
            .cpus()
            .first()
            .map(|p| p.brand().to_owned())
            .unwrap_or_default();
        Self {
            sys,
            net: if demo {
                Networks::new()
            } else {
                Networks::new_with_refreshed_list()
            },
            last: Instant::now(),
            sample_no: 0,
            demo,
            cpu_name,
            cpu_cores: (!demo)
                .then(System::physical_core_count)
                .flatten()
                .and_then(|cores| u16::try_from(cores).ok())
                .filter(|&cores| cores != 0),
            next_cpu_clock: Instant::now(),
            #[cfg(windows)]
            disk_io: (!demo)
                .then(|| crate::disk_io::DiskIoSampler::new(Sensors::default().stale_after())),
            #[cfg(windows)]
            disks: Vec::new(),
            #[cfg(windows)]
            next_disk_capacity: Instant::now(),
            #[cfg(windows)]
            nvml: None,
            #[cfg(windows)]
            retry_nvml: Instant::now(),
            #[cfg(windows)]
            nvml_error: String::new(),
            #[cfg(windows)]
            nvml_catalog: Default::default(),
            #[cfg(windows)]
            refresh_nvml: Instant::now(),
            #[cfg(windows)]
            adlx: None,
            #[cfg(windows)]
            retry_adlx: Instant::now(),
            #[cfg(windows)]
            adlx_error: String::new(),
        }
    }
    /// Produce an uncalibrated acquisition; the service applies current display coefficients.
    pub fn sample_for(&mut self, sensor: &Sensors, music: bool, now: Instant) -> Reading {
        let source = &sensor.source;
        if self.demo {
            let n = self.sample_no;
            self.sample_no += 1;
            let mut r = Reading {
                cpu_name: "演示 CPU".into(),
                cpu_origin: Some(
                    ThermalOrigin::new(ThermalProvider::Demo, "cpu")
                        .with_channels(Some(ThermalChannel::Fixed), Some(ThermalChannel::Fixed)),
                ),
                gpu_origin: Some(
                    ThermalOrigin::new(ThermalProvider::Demo, "gpu")
                        .with_channels(Some(ThermalChannel::Fixed), Some(ThermalChannel::Fixed)),
                ),
                cpu_pct: Some(22 + (n % 12) as u8),
                cpu_temp: Some(54),
                cpu_mhz: Some(4100),
                cpu_cores: Some(16),
                cpu_watts: Some(47),
                gpu_name: "演示 GPU".into(),
                gpu_pct: Some(55 + (n % 18) as u8),
                gpu_temp: Some(58),
                gpu_mhz: Some(1750),
                fans: vec![vk_core::monitor::FanReading {
                    id: "demo:fan-1".into(),
                    label: "演示风扇 01".into(),
                    rpm: Some(2150 + ((n % 8) * 30) as u32),
                    duty_pct: Some(65),
                    temperature_c: Some(41),
                }],
                system_watts: Some(280),
                memory_clock_mhz: Some(4800),
                memory_kind: Some("DDR5".into()),
                gpu_watts: Some(137),
                vram_used: Some(4 << 30),
                vram_total: Some(12 << 30),
                ram_used: Some(7 << 30),
                ram_total: Some(32 << 30),
                up: Some(73_216),
                down: Some(2_400_000),
                disk_read_bps: Some(6_291_456.),
                disk_write_bps: Some(1_572_864.),
                disk_volumes: vec![vk_core::disk_capacity::DiskVolume {
                    letter: 'C',
                    space: vk_core::disk_capacity::DiskSpace::new(512 << 30, 306 << 30),
                }],
                hwinfo: "模拟数据，不代表硬件".into(),
                ..Reading::default()
            };
            set_demo_media(&mut r, music);
            finish_rows(&mut r, "演示", "演示", "演示");
            return r;
        }
        #[cfg(windows)]
        let disk = self.disk_io.as_mut().map(|sampler| {
            sampler.set_max_gap(sensor.stale_after());
            sampler.sample_at(now)
        });
        self.sys.refresh_cpu_usage();
        // OS-reported current clocks can be comparatively expensive to refresh.
        if now >= self.next_cpu_clock {
            self.sys.refresh_cpu_frequency();
            self.next_cpu_clock = now + Duration::from_secs(2);
        }
        #[cfg(windows)]
        if now >= self.next_disk_capacity {
            self.disks = crate::disk_capacity::read();
            self.next_disk_capacity = now + Duration::from_secs(2);
        }
        self.sys.refresh_memory();
        self.net.refresh(true);
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        let rate = |n: u64| (n as f64 / elapsed.max(0.1)).round() as u64;
        let (tx, rx) = self
            .net
            .iter()
            .filter(|(name, _)| name.as_str() != "lo" && !name.to_lowercase().contains("loopback"))
            .fold((0u64, 0u64), |(tx, rx), (_, n)| {
                (
                    tx.saturating_add(n.transmitted()),
                    rx.saturating_add(n.received()),
                )
            });
        let boot = self.sample_no == 0;
        self.sample_no += 1;
        let mut r = Reading {
            cpu_name: self.cpu_name.clone(),
            cpu_cores: self.cpu_cores,
            cpu_mhz: average_cpu_mhz(self.sys.cpus().iter().map(sysinfo::Cpu::frequency)),
            cpu_pct: (!boot).then(|| self.sys.global_cpu_usage().round().clamp(0., 100.) as u8),
            ram_used: Some(self.sys.used_memory()),
            ram_total: Some(self.sys.total_memory()),
            up: (!boot).then(|| rate(tx)),
            down: (!boot).then(|| rate(rx)),
            #[cfg(windows)]
            disk_read_bps: disk.and_then(|rates| rates.read_bytes_per_second),
            #[cfg(windows)]
            disk_write_bps: disk.and_then(|rates| rates.write_bytes_per_second),
            #[cfg(windows)]
            disk_volumes: self.disks.clone(),
            hwinfo: match source {
                SensorSource::Basic => "仅基础采集",
                _ => "HWiNFO 不可用",
            }
            .into(),
            media: if music {
                "等待媒体采集".into()
            } else {
                "已停用".into()
            },
            ..Reading::default()
        };
        #[allow(unused_mut)]
        let mut cpu_source = "未读取";
        #[allow(unused_mut)]
        let mut gpu_source = "未读取";
        #[cfg(windows)]
        let pinned_lhm = lhm_gpu_pinned(sensor);
        #[cfg(windows)]
        let mut auto_gpu_fallback = !pinned_lhm;
        #[cfg(windows)]
        let mut auto_power_fallback = true;
        if *source != SensorSource::Basic {
            #[cfg(windows)]
            match hwinfo::read() {
                Ok(snapshot) => {
                    let values = &snapshot.readings;
                    let gpu =
                        !pinned_lhm && matches!(source, SensorSource::Auto | SensorSource::Hwinfo);
                    let (cpu_ambiguous, gpu_ambiguous) = snapshot.apply(&mut r, gpu);
                    auto_power_fallback = !snapshot.multiple_psus;
                    auto_gpu_fallback &= !gpu_ambiguous;
                    if r.cpu_temp.is_some() || r.cpu_watts.is_some() {
                        cpu_source = "HWiNFO";
                    }
                    if !r.gpu_name.is_empty() {
                        gpu_source = "HWiNFO";
                    }
                    r.sensor_rows = values
                        .iter()
                        .filter(|v| v.value.is_finite())
                        .map(|v| SensorRow {
                            source: "HWiNFO 原始".into(),
                            group: format!("{} [#{}]", clean_column(&v.group, 50), v.group_id),
                            name: clean_column(&v.label, 58),
                            unit: clean_column(&v.unit, 16),
                            value: v.value.to_string(),
                        })
                        .collect();

                    r.hwinfo = format!(
                        "HWiNFO：{} 个可解析读数{}",
                        values.len(),
                        if gpu {
                            ""
                        } else {
                            "（保留指定显卡，不使用 HWiNFO 显卡读数）"
                        }
                    );
                    if snapshot.multiple_psus {
                        r.hwinfo.push_str(MULTI_PSU_NOTE);
                    }
                    if cpu_ambiguous {
                        r.hwinfo.push_str("；检测到多个 CPU 封装，未合并读数");
                    }
                    if gpu_ambiguous {
                        r.hwinfo
                            .push_str("；检测到多张有可用读数的显卡，请选择显卡来源");
                    }
                }
                Err(e) => {
                    r.hwinfo_issue = hwinfo::known_issue(&e);
                    r.hwinfo = e.to_string();
                }
            }
            #[cfg(not(windows))]
            {
                r.hwinfo = "HWiNFO 仅在 Windows 可用".into();
            }
        }
        #[cfg(windows)]
        {
            let direct = *source == SensorSource::Nvml;
            if direct
                || (*source == SensorSource::Auto && auto_gpu_fallback && r.gpu_name.is_empty())
            {
                if self.nvml.is_none() && now >= self.retry_nvml {
                    self.retry_nvml = now + std::time::Duration::from_secs(60);
                    match crate::nvml::Nvml::init() {
                        Ok(nvml) => self.nvml = Some(nvml),
                        Err(e) => self.nvml_error = format!("NVIDIA NVML 不可用：{e}"),
                    }
                }
                if let Some(nvml) = &self.nvml {
                    if now >= self.refresh_nvml {
                        self.refresh_nvml = now + std::time::Duration::from_secs(5);
                        self.nvml_catalog = nvml.enumerate();
                    }
                    let (cards, complete) = &self.nvml_catalog;
                    let wanted = if direct { &sensor.nvml_gpu_uuid } else { "" };
                    r.nvml = nvml.read_selected(cards, *complete, wanted, &mut r);
                    if direct {
                        r.nvml_adapters.clone_from(cards);
                    } else if cards.len() > 1 || !complete {
                        auto_gpu_fallback = false;
                    }
                    if !r.gpu_name.is_empty() {
                        gpu_source = "NVIDIA NVML";
                    }
                } else if direct {
                    r.nvml.clone_from(&self.nvml_error);
                }
            } else {
                self.nvml = None;
                self.retry_nvml = now;
            }
            if self.nvml.is_none() {
                self.nvml_catalog = Default::default();
                self.refresh_nvml = now;
            }
        }
        #[cfg(not(windows))]
        if *source == SensorSource::Nvml {
            r.nvml = "NVIDIA NVML 仅在 Windows 可用".into();
        }
        #[cfg(windows)]
        if *source == SensorSource::Auto && sensor.lhm_port != 0 {
            r.lhm = crate::lhm::fetch_into(
                sensor.lhm_port,
                &sensor.lhm_gpu_id,
                auto_gpu_fallback || pinned_lhm,
                auto_power_fallback,
                &mut r,
            );
            if cpu_source == "未读取" && (r.cpu_temp.is_some() || r.cpu_watts.is_some()) {
                cpu_source = "LibreHardwareMonitor";
            }
            if gpu_source == "未读取" && !r.gpu_name.is_empty() {
                gpu_source = "LibreHardwareMonitor";
            }
        }
        #[cfg(windows)]
        if *source == SensorSource::Adlx {
            if self.adlx.is_none() && now >= self.retry_adlx {
                self.retry_adlx = now + std::time::Duration::from_secs(60);
                match crate::adlx::Adlx::open() {
                    Ok(adlx) => self.adlx = Some(adlx),
                    Err(e) => self.adlx_error = e,
                }
            }
            r.adlx = if let Some(adlx) = &mut self.adlx {
                adlx.read_into(sensor.adlx_gpu_id, &mut r)
            } else {
                self.adlx_error.clone()
            };
            if !r.gpu_name.is_empty() {
                gpu_source = "AMD ADLX";
            }
        } else {
            self.adlx = None;
            self.retry_adlx = now;
        }
        #[cfg(not(windows))]
        if *source == SensorSource::Adlx {
            r.adlx = "AMD ADLX 仅在 Windows 可用".into();
        }
        finish_rows(&mut r, "系统 API", cpu_source, gpu_source);
        r
    }
}
#[cfg(windows)]
fn clean_column(s: &str, n: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(n).collect()
}
const CALIBRATED_LABEL: &str = " · 校准";
const SMOOTHED_LABEL: &str = " · 平滑";

fn unmarked_source(source: &str) -> &str {
    let source = source.strip_suffix(SMOOTHED_LABEL).unwrap_or(source);
    source.strip_suffix(CALIBRATED_LABEL).unwrap_or(source)
}

#[derive(Debug, Default)]
struct SmoothingPair {
    history: crate::thermal_history::ThermalHistory,
    temperature: Option<f64>,
    power: Option<f64>,
}

impl SmoothingPair {
    fn step(history: &mut Option<f64>, value: Option<f64>, new_sample: bool) -> Option<f64> {
        *history = value.map(|value| match *history {
            Some(previous) if new_sample => previous + (value - previous) / 3.,
            Some(previous) => previous,
            None => value,
        });
        *history
    }

    fn apply(
        &mut self,
        origin: Option<&ThermalOrigin>,
        temperature: Option<i16>,
        power: Option<u16>,
        new_sample: bool,
    ) -> (Option<i16>, Option<u16>) {
        let Some(origin) = origin else {
            *self = Self::default();
            return (temperature, power);
        };
        let [temperature_changed, power_changed] = self.history.update(origin);
        if temperature_changed || origin.temperature.is_none() {
            self.temperature = None;
        }
        if power_changed || origin.power.is_none() {
            self.power = None;
        }
        let temperature = if origin.temperature.is_some() {
            Self::step(
                &mut self.temperature,
                temperature.map(f64::from),
                new_sample,
            )
            .map(|n| n.round() as i16)
        } else {
            temperature
        };
        let power = if origin.power.is_some() {
            Self::step(&mut self.power, power.map(f64::from), new_sample).map(|n| n.round() as u16)
        } else {
            power
        };
        (temperature, power)
    }
}

/// Four independent EMAs, keyed by the same selected hardware channels as the extrema.
#[derive(Debug, Default)]
pub(crate) struct DisplaySmoothing {
    cpu: SmoothingPair,
    gpu: SmoothingPair,
}

impl DisplaySmoothing {
    pub(crate) fn apply(&mut self, r: &mut Reading, sensor: &Sensors) {
        self.transform(r, sensor, true);
    }

    pub(crate) fn refresh(&mut self, r: &mut Reading, previous: &Sensors, next: &Sensors) {
        use vk_core::calibration::Channel;
        if previous.smooth_display != next.smooth_display {
            *self = Self::default();
        } else if next.smooth_display {
            let coefficient =
                |s: &Sensors, channel| s.calibration.get(&channel).copied().unwrap_or_default();
            for (channel, history) in [
                (Channel::CpuTemp, &mut self.cpu.temperature),
                (Channel::CpuWatts, &mut self.cpu.power),
                (Channel::GpuTemp, &mut self.gpu.temperature),
                (Channel::GpuWatts, &mut self.gpu.power),
            ] {
                if coefficient(previous, channel) != coefficient(next, channel) {
                    *history = None;
                }
            }
        }
        // Editing a setting redraws the current valid value; it is not another hardware sample.
        self.transform(r, next, false);
    }

    /// Calibrate before smoothing, then update only the leading normalized rows.
    fn transform(&mut self, r: &mut Reading, sensor: &Sensors, new_sample: bool) {
        use vk_core::calibration::{self, Channel, Linear};
        if !sensor.smooth_display && sensor.calibration.is_empty() && r.calibration_input.is_none()
        {
            return;
        }
        calibration::apply(&sensor.calibration, r);
        if sensor.smooth_display {
            calibration::preserve_source(r);
            (r.cpu_temp, r.cpu_watts) =
                self.cpu
                    .apply(r.cpu_origin.as_ref(), r.cpu_temp, r.cpu_watts, new_sample);
            (r.gpu_temp, r.gpu_watts) =
                self.gpu
                    .apply(r.gpu_origin.as_ref(), r.gpu_temp, r.gpu_watts, new_sample);
        }
        let identified = |origin: Option<&ThermalOrigin>, temperature| {
            sensor.smooth_display
                && origin.is_some_and(|o| {
                    if temperature {
                        o.temperature.is_some()
                    } else {
                        o.power.is_some()
                    }
                })
        };
        for (channel, group, name, value, smoothed) in [
            (
                Channel::CpuTemp,
                "CPU",
                "温度",
                r.cpu_temp.map(i32::from),
                identified(r.cpu_origin.as_ref(), true),
            ),
            (
                Channel::CpuWatts,
                "CPU",
                "功耗",
                r.cpu_watts.map(i32::from),
                identified(r.cpu_origin.as_ref(), false),
            ),
            (
                Channel::GpuTemp,
                "GPU",
                "温度",
                r.gpu_temp.map(i32::from),
                identified(r.gpu_origin.as_ref(), true),
            ),
            (
                Channel::GpuWatts,
                "GPU",
                "功耗",
                r.gpu_watts.map(i32::from),
                identified(r.gpu_origin.as_ref(), false),
            ),
        ] {
            if let Some(row) = r
                .sensor_rows
                .iter_mut()
                .find(|row| row.group == group && row.name == name)
            {
                row.source.truncate(unmarked_source(&row.source).len());
                if sensor
                    .calibration
                    .get(&channel)
                    .is_some_and(|&value| value != Linear::default())
                {
                    row.source.push_str(CALIBRATED_LABEL);
                }
                if smoothed {
                    row.source.push_str(SMOOTHED_LABEL);
                }
                row.value = value.map_or_else(|| "--".into(), |n| n.to_string());
            }
        }
    }
}

fn finish_rows(r: &mut Reading, system: &str, cpu: &str, gpu: &str) {
    let mut rows = Vec::with_capacity(18 + r.sensor_rows.len());
    let mut add = |source: &str, group: &str, name: &str, value: Option<String>, unit: &str| {
        rows.push(SensorRow {
            source: source.into(),
            group: group.into(),
            name: name.into(),
            value: value.unwrap_or_else(|| "--".into()),
            unit: unit.into(),
        })
    };
    macro_rules! row {
        ($source:expr,$group:expr,$name:expr,$field:ident,$unit:expr) => {
            add(
                $source,
                $group,
                $name,
                r.$field.map(|n| n.to_string()),
                $unit,
            )
        };
    }
    row!(system, "CPU", "使用率", cpu_pct, "%");
    row!(system, "CPU", "物理核心", cpu_cores, "");
    row!(system, "CPU", "报告频率平均值", cpu_mhz, "MHz");
    row!(cpu, "CPU", "温度", cpu_temp, "°C");
    row!(cpu, "CPU", "功耗", cpu_watts, "W");
    row!(gpu, "GPU", "使用率", gpu_pct, "%");
    row!(gpu, "GPU", "温度", gpu_temp, "°C");
    row!(gpu, "GPU", "图形核心频率", gpu_mhz, "MHz");
    row!(gpu, "GPU", "功耗", gpu_watts, "W");
    row!(gpu, "GPU", "已用显存", vram_used, "B");
    row!(gpu, "GPU", "总显存", vram_total, "B");
    row!(system, "内存", "已用", ram_used, "B");
    row!(system, "内存", "总计", ram_total, "B");
    row!(system, "网络", "上传", up, "B/s");
    row!(system, "网络", "下载", down, "B/s");
    let disk_source = if system == "演示" {
        system
    } else if cfg!(windows) {
        "Windows PDH"
    } else {
        "仅 Windows"
    };
    row!(
        disk_source,
        "物理磁盘合计",
        "读取速率",
        disk_read_bps,
        "B/s"
    );
    row!(
        disk_source,
        "物理磁盘合计",
        "写入速率",
        disk_write_bps,
        "B/s"
    );
    // These values retain their provider labels in the raw or demo rows.
    if system == "演示" {
        row!(system, "整机", "电源读数", system_watts, "W");
    }
    rows.append(&mut r.sensor_rows);
    r.sensor_rows = rows;
}
#[cfg(test)]
#[test]
fn calibrated_demo_sample_and_normalized_rows_share_the_same_values() {
    use vk_core::calibration::{Channel, Linear};
    let sensor = Sensors {
        calibration: [
            (
                Channel::CpuTemp,
                Linear::from_coefficients(0.5, -2.).unwrap(),
            ),
            (
                Channel::GpuWatts,
                Linear::from_coefficients(1., -137.).unwrap(),
            ),
        ]
        .into(),
        ..Sensors::default()
    };
    let mut reading = Basic::new(true).sample_for(&sensor, false, Instant::now());
    DisplaySmoothing::default().apply(&mut reading, &sensor);
    assert_eq!(reading.for_status().cpu_temp, Some(25));
    assert_eq!(reading.for_status().gpu_watts, Some(0));
    let cpu = reading
        .sensor_rows
        .iter()
        .find(|row| row.group == "CPU" && row.name == "温度")
        .unwrap();
    assert_eq!(cpu.value, "25");
    assert_eq!(cpu.source, "演示 · 校准");
    let gpu = reading
        .sensor_rows
        .iter()
        .find(|row| row.group == "GPU" && row.name == "功耗")
        .unwrap();
    assert_eq!(gpu.value, "0");
}

#[cfg(test)]
#[test]
fn display_smoothing_tracks_each_channel_and_keeps_raw_rows() {
    use vk_core::{
        calibration::{Channel, Linear},
        monitor::{AlertTemperatures, HwinfoAlertSample, SensorRow},
    };
    let mut sensor = Sensors {
        smooth_display: true,
        ..Sensors::default()
    };
    sensor.calibration.insert(
        Channel::CpuTemp,
        Linear::from_coefficients(1., -3.).unwrap(),
    );
    let reading = |cpu_temp, cpu_watts, gpu_temp, gpu_watts| {
        let mut sample = Reading {
            cpu_temp,
            cpu_watts: Some(cpu_watts),
            gpu_temp: Some(gpu_temp),
            gpu_watts: Some(gpu_watts),
            cpu_origin: Some(
                ThermalOrigin::new(ThermalProvider::Hwinfo, "cpu")
                    .with_channels(Some(ThermalChannel::Fixed), Some(ThermalChannel::Fixed)),
            ),
            gpu_origin: Some(
                ThermalOrigin::new(ThermalProvider::Hwinfo, "gpu")
                    .with_channels(Some(ThermalChannel::Fixed), Some(ThermalChannel::Fixed)),
            ),
            hwinfo_alert: Some(HwinfoAlertSample {
                epoch_secs: 10,
                age_secs: 0,
                cpu_temp_id: Some((1, 2)),
                gpu_temp_id: Some((3, 4)),
            }),
            ..Reading::default()
        };
        sample.sensor_rows.push(SensorRow {
            source: "原始读数".into(),
            group: "CPU".into(),
            name: "温度".into(),
            value: sample
                .cpu_temp
                .map_or_else(|| "--".into(), |v| v.to_string()),
            unit: "°C".into(),
        });
        finish_rows(&mut sample, "测试", "HWiNFO", "HWiNFO");
        sample
    };
    let mut smoother = DisplaySmoothing::default();
    let mut first = reading(Some(45), 60, 60, 90);
    smoother.apply(&mut first, &sensor);
    assert_eq!(first.cpu_temp, Some(42));
    let mut jump = reading(Some(75), 120, 90, 150);
    smoother.apply(&mut jump, &sensor);
    assert_eq!(
        (jump.cpu_temp, jump.cpu_watts, jump.gpu_temp, jump.gpu_watts),
        (Some(52), Some(80), Some(70), Some(110))
    );
    let displayed = jump.for_status();
    assert_eq!(displayed.cpu_temp, Some(52));
    assert_eq!(
        displayed.alert_raw_temperatures,
        Some(AlertTemperatures {
            cpu: Some(75),
            gpu: Some(90)
        })
    );
    let normalized = jump
        .sensor_rows
        .iter()
        .find(|r| r.group == "CPU" && r.name == "温度")
        .unwrap();
    assert_eq!(
        (normalized.value.as_str(), normalized.source.as_str()),
        ("52", "HWiNFO · 校准 · 平滑")
    );
    let original = jump.sensor_rows.last().unwrap();
    assert_eq!(
        (original.value.as_str(), original.source.as_str()),
        ("75", "原始读数")
    );
    let mut missing = reading(None, 150, 90, 0);
    smoother.apply(&mut missing, &sensor);
    assert_eq!(missing.cpu_temp, None);
    assert_eq!(missing.cpu_watts, Some(103));
    assert_eq!(missing.alert_raw_temperatures.unwrap().cpu, None);
    let mut restored = reading(Some(105), 150, 90, 0);
    smoother.apply(&mut restored, &sensor);
    assert_eq!(restored.cpu_temp, Some(102));
    assert_eq!(restored.cpu_watts, Some(119));
    assert!(restored.gpu_watts.unwrap() > 0);

    let mut fallback = reading(Some(75), 30, 30, 0);
    for row in &mut fallback.sensor_rows {
        if row.group == "CPU" && row.source == "HWiNFO" {
            row.source = "LibreHardwareMonitor".into();
        }
    }
    fallback.hwinfo_alert.as_mut().unwrap().cpu_temp_id = None;
    fallback.cpu_origin = Some(
        ThermalOrigin::new(ThermalProvider::Lhm, "cpu")
            .with_channels(Some(ThermalChannel::Fixed), Some(ThermalChannel::Fixed)),
    );
    smoother.apply(&mut fallback, &sensor);
    assert_eq!(
        (fallback.cpu_temp, fallback.cpu_watts),
        (Some(72), Some(30))
    );
    assert_eq!(
        fallback.gpu_temp,
        Some(64),
        "the other provider did not change"
    );

    let mut changed_sensor = reading(Some(75), 30, 90, 0);
    changed_sensor.hwinfo_alert.as_mut().unwrap().gpu_temp_id = Some((7, 8));
    changed_sensor.gpu_origin.as_mut().unwrap().temperature = Some(ThermalChannel::Hwinfo {
        sensor: 7,
        reading: 8,
        kind: "gpu-temperature",
    });
    smoother.apply(&mut changed_sensor, &sensor);
    assert_eq!(changed_sensor.gpu_temp, Some(90));
}

#[cfg(test)]
#[test]
fn display_smoothing_does_not_blend_hardware_or_sensor_variants() {
    use vk_core::calibration::{Channel, Linear};
    let mut sensor = Sensors {
        smooth_display: true,
        ..Sensors::default()
    };
    let mut smoother = DisplaySmoothing::default();
    let sample = |provider, uuid: &str, temperature, power, t, w| Reading {
        gpu_name: "same GPU model".into(),
        gpu_origin: Some(
            ThermalOrigin::new(provider, uuid).with_channels(Some(temperature), Some(power)),
        ),
        gpu_temp: Some(t),
        gpu_watts: Some(w),
        ..Reading::default()
    };
    let lhm = |id: &str, kind| ThermalChannel::Lhm {
        sensor_id: id.into(),
        kind,
    };
    let t = lhm("/temperature/0", "core");
    let board = lhm("/power/0", "board");
    let package = lhm("/power/0", "package");
    let lhm_sample = |temperature, power, measured_t, measured_w| {
        sample(
            ThermalProvider::Lhm,
            "lhm-gpu",
            temperature,
            power,
            measured_t,
            measured_w,
        )
    };
    let mut a = lhm_sample(t.clone(), board.clone(), 40, 150);
    smoother.apply(&mut a, &sensor);
    let mut b = lhm_sample(t.clone(), board, 70, 180);
    smoother.apply(&mut b, &sensor);
    assert_eq!((b.gpu_temp, b.gpu_watts), (Some(50), Some(160)));
    let mut c = lhm_sample(t, package.clone(), 80, 60);
    smoother.apply(&mut c, &sensor);
    assert_eq!((c.gpu_temp, c.gpu_watts), (Some(60), Some(60)));

    let mut d = lhm_sample(lhm("/temperature/1", "core-hotspot"), package, 77, 90);
    smoother.apply(&mut d, &sensor);
    assert_eq!((d.gpu_temp, d.gpu_watts), (Some(77), Some(70)));

    let old = sensor.clone();
    sensor
        .calibration
        .insert(Channel::GpuTemp, Linear::from_coefficients(1., 5.).unwrap());
    smoother.refresh(&mut d, &old, &sensor);
    assert_eq!(
        (d.gpu_temp, d.gpu_watts),
        (Some(82), Some(70)),
        "recalibration is not another power sample"
    );

    let nvml = |uuid, t, w| {
        sample(
            ThermalProvider::Nvml,
            uuid,
            ThermalChannel::Fixed,
            ThermalChannel::Fixed,
            t,
            w,
        )
    };
    let mut previous = nvml("UUID-A", 60, 110);
    smoother.apply(&mut previous, &sensor);
    let mut continued = nvml("UUID-A", 90, 170);
    smoother.apply(&mut continued, &sensor);
    assert_eq!(
        (continued.gpu_temp, continued.gpu_watts),
        (Some(75), Some(130))
    );
    let mut switched = nvml("UUID-B", 90, 190);
    assert_eq!(switched.gpu_name, previous.gpu_name);
    smoother.apply(&mut switched, &sensor);
    assert_eq!(
        (switched.gpu_temp, switched.gpu_watts),
        (Some(95), Some(190))
    );
}

#[cfg(test)]
#[test]
fn disk_rows_and_status_preserve_zero_and_independently_missing_rates() {
    let mut reading = Reading {
        disk_read_bps: Some(0.),
        disk_write_bps: None,
        ..Reading::default()
    };
    finish_rows(&mut reading, "系统 API", "未读取", "未读取");
    let disk: Vec<_> = reading
        .sensor_rows
        .iter()
        .filter(|row| row.group == "物理磁盘合计")
        .map(|row| (row.name.as_str(), row.value.as_str(), row.unit.as_str()))
        .collect();
    assert_eq!(disk, [("读取速率", "0", "B/s"), ("写入速率", "--", "B/s")]);
    let status = serde_json::to_value(reading.for_status()).unwrap();
    assert_eq!(status["disk_read_bps"].as_f64(), Some(0.));
    assert!(status.get("disk_write_bps").is_none());

    let old: Reading =
        serde_json::from_value(serde_json::to_value(Reading::default()).unwrap()).unwrap();
    assert_eq!((old.disk_read_bps, old.disk_write_bps), (None, None));
}
impl SensorProvider for Basic {
    fn sample(&mut self) -> Reading {
        self.sample_for(&Sensors::default(), false, Instant::now())
    }
}

pub fn process_health() -> (Option<u64>, Option<f64>) {
    #[cfg(windows)]
    {
        use std::mem::{size_of, zeroed};
        use windows_sys::Win32::{
            Foundation::FILETIME,
            System::{
                ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
                Threading::{GetCurrentProcess, GetProcessTimes},
            },
        };
        let mut m: PROCESS_MEMORY_COUNTERS = unsafe { zeroed() };
        m.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, m.cb) };
        let (mut create, mut exit, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        let time = unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut create,
                &mut exit,
                &mut kernel,
                &mut user,
            )
        };
        let sec = |f: FILETIME| {
            (u64::from(f.dwHighDateTime) << 32 | u64::from(f.dwLowDateTime)) as f64 / 10_000_000.
        };
        (
            (ok != 0).then_some(m.WorkingSetSize as u64),
            (time != 0).then(|| sec(kernel) + sec(user)),
        )
    }
    #[cfg(target_os = "linux")]
    {
        let value = std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("VmRSS:"))
                    .and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok())
            })
            .map(|k| k * 1024);
        let sec = std::fs::read_to_string("/proc/self/stat")
            .ok()
            .and_then(|s| {
                let (_, fields) = s.rsplit_once(')')?;
                let f: Vec<_> = fields.split_whitespace().collect();
                let ticks = f
                    .get(11)?
                    .parse::<u64>()
                    .ok()?
                    .checked_add(f.get(12)?.parse::<u64>().ok()?)?;
                let units = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
                (units > 0).then_some(ticks as f64 / units as f64)
            });
        (value, sec)
    }
}

#[cfg(any(windows, test))]
#[derive(Debug)]
struct HwReading {
    group_id: u32,
    sensor_id: [u8; 8],
    reading_id: u32,
    group: String,
    label: String,
    unit: String,
    value: f64,
}

#[cfg(any(windows, test))]
impl HwReading {
    fn identity(&self) -> (u64, u32) {
        (u64::from_le_bytes(self.sensor_id), self.reading_id)
    }
}

#[cfg(any(windows, test))]
fn apply_hw(r: &mut Reading, h: &[HwReading], allow_gpu: bool) -> (bool, bool) {
    #[derive(Clone, Copy)]
    struct Selected<T> {
        value: T,
        id: (u64, u32),
        kind: &'static str,
    }
    impl<T> Selected<T> {
        fn channel(self) -> ThermalChannel {
            ThermalChannel::Hwinfo {
                sensor: self.id.0,
                reading: self.id.1,
                kind: self.kind,
            }
        }
    }
    #[derive(Default)]
    struct Cpu {
        cpu_temp: Option<Selected<i16>>,
        cpu_watts: Option<Selected<u16>>,
    }
    #[derive(Default)]
    struct Gpu {
        gpu_pct: Option<u8>,
        gpu_temp: Option<Selected<i16>>,
        gpu_watts: Option<Selected<u16>>,
        gpu_mhz: Option<u32>,
        vram_used: Option<u64>,
        vram_total: Option<u64>,
    }

    // The snapshot's group index, not its display name, identifies one device.
    let mut cpus = std::collections::BTreeMap::new();
    let mut gpus = std::collections::BTreeMap::new();
    for x in h {
        let label = x.label.to_ascii_lowercase();
        let group = x.group.to_ascii_lowercase();
        let temp = x.unit.contains("°C") || x.unit.eq_ignore_ascii_case("c");
        let watts = x.unit.eq_ignore_ascii_case("w");
        let pct = x.unit == "%";
        let memory_factor = match x.unit.to_ascii_lowercase().as_str() {
            "mb" | "mib" => Some(1_048_576.),
            "gb" | "gib" => Some(1_073_741_824.),
            _ => None,
        };
        let v = x.value;
        let temperature = |kind| Selected {
            value: v.round() as i16,
            id: x.identity(),
            kind,
        };
        let power = |kind| Selected {
            value: v.round() as u16,
            id: x.identity(),
            kind,
        };
        if !v.is_finite() {
            continue;
        }
        if group.starts_with("cpu ") {
            let (_, r): &mut (u64, Cpu) = cpus
                .entry(x.group_id)
                .or_insert_with(|| (u64::from_le_bytes(x.sensor_id), Cpu::default()));
            let temperature_kind = match label.as_str() {
                "cpu package" => Some("package"),
                "cpu (tctl/tdie)" => Some("tctl-tdie"),
                "cpu die (average)" => Some("die-average"),
                _ => None,
            };
            if temp
                && (-30. ..=150.).contains(&v)
                && let Some(kind) = temperature_kind
            {
                r.cpu_temp.get_or_insert_with(|| temperature(kind));
            }
            let power_kind = match label.as_str() {
                "cpu package power" => Some("package"),
                "cpu package power (smu)" => Some("package-smu"),
                _ => None,
            };
            if watts
                && (0. ..=2000.).contains(&v)
                && let Some(kind) = power_kind
            {
                r.cpu_watts.get_or_insert_with(|| power(kind));
            }
        }
        if allow_gpu && group.starts_with("gpu ") {
            let (_, _, r): &mut (u64, &str, Gpu) = gpus.entry(x.group_id).or_insert_with(|| {
                (
                    u64::from_le_bytes(x.sensor_id),
                    x.group.as_str(),
                    Gpu::default(),
                )
            });
            if (1. ..=20_000.).contains(&v)
                && x.unit.eq_ignore_ascii_case("MHz")
                && matches!(label.as_str(), "gpu clock" | "gpu core clock")
            {
                r.gpu_mhz.get_or_insert(v.round() as u32);
            }
            if temp && (-30. ..=150.).contains(&v) && label == "gpu temperature" {
                r.gpu_temp
                    .get_or_insert_with(|| temperature("gpu-temperature"));
            }
            let power_kind = match label.as_str() {
                "gpu power" => Some("gpu-power"),
                "total board power" | "gpu total board power" => Some("board-total"),
                _ => None,
            };
            if watts
                && (0. ..=2000.).contains(&v)
                && let Some(kind) = power_kind
            {
                r.gpu_watts.get_or_insert_with(|| power(kind));
            }
            if pct
                && (0. ..=100.).contains(&v)
                && matches!(label.as_str(), "gpu core load" | "gpu utilization")
            {
                r.gpu_pct.get_or_insert(v.round() as u8);
            }
            if let Some(f) = memory_factor.filter(|_| (0. ..=1_000_000.).contains(&v)) {
                if matches!(
                    label.as_str(),
                    "gpu memory allocated" | "gpu memory usage" | "gpu memory used"
                ) {
                    r.vram_used.get_or_insert((v * f) as u64);
                }
                if matches!(label.as_str(), "gpu memory total" | "gpu memory size") {
                    r.vram_total.get_or_insert((v * f) as u64);
                }
            }
        }
    }
    let unique_identity = |temp: Selected<i16>| {
        h.iter()
            .filter(|x| x.identity() == temp.id)
            .nth(1)
            .is_none()
            .then_some(temp.id)
    };
    let origin = |sensor, group| {
        let device = if sensor == 0 {
            format!("group:{group}")
        } else {
            format!("{sensor:016x}")
        };
        ThermalOrigin::new(ThermalProvider::Hwinfo, device)
    };
    let mut cpus = cpus
        .into_iter()
        .filter(|(_, (_, c))| c.cpu_temp.is_some() || c.cpu_watts.is_some());
    let cpu = cpus.next();
    let cpu_ambiguous = cpus.next().is_some();
    if !cpu_ambiguous && let Some((group, (id, cpu))) = cpu {
        r.cpu_origin = Some(origin(id, group).with_channels(
            cpu.cpu_temp.map(Selected::channel),
            cpu.cpu_watts.map(Selected::channel),
        ));
        r.cpu_temp = cpu.cpu_temp.map(|t| t.value);
        if let Some(stamp) = &mut r.hwinfo_alert {
            stamp.cpu_temp_id = cpu.cpu_temp.and_then(unique_identity);
        }
        r.cpu_watts = cpu.cpu_watts.map(|sample| sample.value);
    }

    let mut gpus = gpus.into_iter().filter_map(|(group, (id, name, mut g))| {
        g.vram_used = g
            .vram_used
            .filter(|used| g.vram_total.is_none_or(|total| *used <= total));
        if g.gpu_pct.is_none()
            && g.gpu_temp.is_none()
            && g.gpu_watts.is_none()
            && g.vram_used.is_none()
            && g.vram_total.is_none()
        {
            None
        } else {
            Some((group, id, name, g))
        }
    });
    let gpu = gpus.next();
    let gpu_ambiguous = gpus.next().is_some();
    if !gpu_ambiguous && let Some((group, id, name, gpu)) = gpu {
        r.gpu_origin = Some(origin(id, group).with_channels(
            gpu.gpu_temp.map(Selected::channel),
            gpu.gpu_watts.map(Selected::channel),
        ));
        r.gpu_name = name.into();
        r.gpu_pct = gpu.gpu_pct;
        r.gpu_temp = gpu.gpu_temp.map(|t| t.value);
        if let Some(stamp) = &mut r.hwinfo_alert {
            stamp.gpu_temp_id = gpu.gpu_temp.and_then(unique_identity);
        }
        r.gpu_watts = gpu.gpu_watts.map(|sample| sample.value);
        r.gpu_mhz = gpu.gpu_mhz;
        r.vram_used = gpu.vram_used;
        r.vram_total = gpu.vram_total;
    }
    (cpu_ambiguous, gpu_ambiguous)
}
#[cfg(test)]
#[test]
fn cpu_gpu_max_temp_never_turns_nonfinite_adapter_temperatures_into_zero() {
    use vk_core::monitor::template::expand;
    let row = |group_id: u32, group: &str, label: &str, value| HwReading {
        group_id,
        sensor_id: u64::from(group_id).to_le_bytes(),
        reading_id: 1,
        group: group.into(),
        label: label.into(),
        unit: "°C".into(),
        value,
    };
    for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for (cpu, gpu) in [(invalid, 0.), (0., invalid)] {
            let mut reading = Reading::default();
            apply_hw(
                &mut reading,
                &[
                    row(1, "CPU fixture", "CPU Package", cpu),
                    row(2, "GPU fixture", "GPU Temperature", gpu),
                ],
                true,
            );
            assert_eq!(reading.cpu_temp, cpu.is_finite().then_some(0));
            assert_eq!(reading.gpu_temp, gpu.is_finite().then_some(0));
            assert_eq!(expand("#{cpu_gpu_max_temp}", &reading), "--");
        }
    }
}

#[cfg(test)]
#[test]
fn hwinfo_extrema_follows_channel_selection_not_group_index() {
    use crate::sensor_extrema::RunExtrema;
    use vk_core::monitor::SensorBound;
    let mut run = RunExtrema::default();
    let settings = Sensors::default();
    let mut take = |index: u32, temperature_id: u32, temperature, power_label: &str, power| {
        let mut r = Reading::default();
        let fixture = |id, label: &str, unit: &str, value| HwReading {
            group_id: index,
            sensor_id: 88u64.to_le_bytes(),
            reading_id: id,
            label: label.into(),
            group: "GPU identical model".into(),
            unit: unit.into(),
            value,
        };
        assert_eq!(
            apply_hw(
                &mut r,
                &[
                    fixture(temperature_id, "GPU Temperature", "°C", temperature),
                    fixture(23, power_label, "W", power),
                ],
                true
            ),
            (false, false)
        );
        run.observe(&r, &settings);
        run.snapshot()
    };
    take(7, 13, 50., "Total Board Power", 160.);
    let reordered = take(22, 13, 70., "Total Board Power", 190.);
    assert_eq!(reordered.gpu_temp, Some(SensorBound { min: 50, max: 70 }));
    assert_eq!(
        reordered.gpu_watts,
        Some(SensorBound { min: 160, max: 190 })
    );
    // Even a reused reading ID must not merge chip- and board-power extremes.
    let chip = take(22, 13, 60., "GPU Power", 55.);
    assert_eq!(chip.gpu_temp, reordered.gpu_temp);
    assert_eq!(chip.gpu_watts, Some(SensorBound { min: 55, max: 55 }));
    let other_temp = take(22, 14, 75., "GPU Power", 77.);
    assert_eq!(other_temp.gpu_temp, Some(SensorBound { min: 75, max: 75 }));
    assert_eq!(other_temp.gpu_watts, Some(SensorBound { min: 55, max: 77 }));
}

// Labels associate a secondary measurement with the speed channel, never with
// an unrelated temperature or a fan of the same name on another provider/device.
#[cfg(any(windows, test))]
pub(crate) fn unique<T>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let value = values.next()?;
    values.next().is_none().then_some(value)
}

#[cfg(any(windows, test))]
pub(crate) fn fan_label(source: &str, device: &str, name: &str, id: &str) -> String {
    // Display only a short, stable tag; the full identity remains the selection key.
    let suffix = id.bytes().fold(0x811c9dc5u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x01000193)
    });
    let clean = |s: &str, n| {
        s.trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(n)
            .collect::<String>()
    };
    format!(
        "{source} · {} / {} [{suffix:08x}]",
        clean(device, 13),
        clean(name, 24)
    )
}

#[cfg(any(windows, test))]
pub(crate) const MULTI_PSU_NOTE: &str =
    "；检测到多个电源，未显示整机输入功耗；单路读数见原始传感器";

#[cfg(any(windows, test))]
fn is_psu_group(group: &str) -> bool {
    let group = group.to_ascii_lowercase();
    matches!(group.as_str(), "psu" | "power supply")
        || group.starts_with("psu ")
        || group.starts_with("power supply ")
}

#[cfg(any(windows, test))]
fn apply_hw_aux(r: &mut Reading, values: &[HwReading], multiple_psus: bool) {
    use vk_core::monitor::FanReading;

    let rpm =
        |v: &HwReading| v.unit.eq_ignore_ascii_case("rpm") && (0. ..=65_535.).contains(&v.value);
    let mut candidates = std::collections::BTreeMap::new();
    for speed in values.iter().filter(|v| rpm(v)) {
        let sensor = u64::from_le_bytes(speed.sensor_id);
        let id = format!("hwinfo:{sensor:016x}:{:08x}", speed.reading_id);
        // Duplicate identities are ambiguous even if their labels happen to match.
        candidates
            .entry(id)
            .and_modify(|entry| *entry = None)
            .or_insert(Some(speed));
    }
    r.fans = candidates
        .into_iter()
        .filter_map(|(id, speed)| speed.map(|v| (id, v)))
        .take(16)
        .map(|(id, speed)| {
            let companions = || values.iter().filter(|v| v.group_id == speed.group_id);
            let distinct = unique(
                companions().filter(|v| rpm(v) && v.label.eq_ignore_ascii_case(&speed.label)),
            )
            .is_some();
            let pwm = format!("{} PWM", speed.label);
            let duty = format!("{} Duty Cycle", speed.label);
            let temp = format!("{} Temperature", speed.label);
            FanReading {
                label: fan_label("HWiNFO", &speed.group, &speed.label, &id),
                id,
                rpm: Some(speed.value.round() as u32),
                duty_pct: unique(companions().filter_map(|v| {
                    (distinct
                        && v.unit == "%"
                        && (0. ..=100.).contains(&v.value)
                        && (v.label.eq_ignore_ascii_case(&speed.label)
                            || v.label.eq_ignore_ascii_case(&pwm)
                            || v.label.eq_ignore_ascii_case(&duty)))
                    .then_some(v.value.round() as u8)
                })),
                temperature_c: unique(companions().filter_map(|v| {
                    (distinct
                        && (v.unit == "°C" || v.unit.eq_ignore_ascii_case("C"))
                        && (-30. ..=150.).contains(&v.value)
                        && v.label.eq_ignore_ascii_case(&temp))
                    .then_some(v.value.round() as i16)
                })),
            }
        })
        .collect();

    r.memory_clock_mhz = unique(values.iter().filter_map(|v| {
        (v.group.eq_ignore_ascii_case("Memory Timings")
            && v.label.eq_ignore_ascii_case("Memory Clock")
            && v.unit.eq_ignore_ascii_case("MHz")
            && (1. ..=20_000.).contains(&v.value))
        .then_some(v.value.round() as u32)
    }));

    r.system_watts = if multiple_psus {
        None
    } else {
        unique(values.iter().filter_map(|v| {
            (v.unit.eq_ignore_ascii_case("W")
                && v.label.eq_ignore_ascii_case("Total Input Power")
                && (0. ..=6000.).contains(&v.value)
                && is_psu_group(&v.group))
            .then_some(v.value.round() as u16)
        }))
    };
}
#[cfg(any(windows, test))]
mod hwinfo {
    use super::{HwReading, apply_hw, apply_hw_aux, is_psu_group};
    use std::io;
    use vk_core::monitor::{HwinfoAlertSample, HwinfoIssue, Reading};

    #[derive(Debug)]
    struct KnownIssue(HwinfoIssue);

    impl std::fmt::Display for KnownIssue {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(match self.0 {
                HwinfoIssue::MappingUnavailable => "HWiNFO 未开启共享内存或不可读取",
                HwinfoIssue::SampleExpired => "HWiNFO 读数已过期",
                HwinfoIssue::TimestampAhead => "HWiNFO 上报的采样时间晚于当前时间",
                HwinfoIssue::Unknown => "HWiNFO 状态未确认",
            })
        }
    }

    impl std::error::Error for KnownIssue {}

    fn issue(reason: HwinfoIssue) -> io::Error {
        io::Error::other(KnownIssue(reason))
    }

    pub(super) fn known_issue(error: &io::Error) -> Option<HwinfoIssue> {
        error
            .get_ref()
            .and_then(|source| source.downcast_ref::<KnownIssue>())
            .map(|issue| issue.0)
    }

    pub(super) struct Snapshot {
        pub(super) readings: Vec<HwReading>,
        pub(super) multiple_psus: bool,
        stamp: Option<HwinfoAlertSample>,
    }
    impl Snapshot {
        pub(super) fn apply(&self, reading: &mut Reading, allow_gpu: bool) -> (bool, bool) {
            reading.hwinfo_alert = self.stamp;
            let ambiguity = apply_hw(reading, &self.readings, allow_gpu);
            apply_hw_aux(reading, &self.readings, self.multiple_psus);
            ambiguity
        }
    }
    const MAX: usize = 16 * 1024 * 1024;
    fn bad() -> io::Error {
        io::Error::other("不支持或损坏的 HWiNFO 共享内存")
    }
    fn u32_at(d: &[u8], i: usize) -> io::Result<usize> {
        Ok(u32::from_le_bytes(d.get(i..i + 4).ok_or_else(bad)?.try_into().unwrap()) as usize)
    }
    pub fn boundary(d: &[u8]) -> io::Result<usize> {
        if d.get(..4) != Some(b"HWiS") || u32_at(d, 4)? != 2 {
            return Err(bad());
        }
        let ((a, b, c), (x, y, z)) = (
            (u32_at(d, 20)?, u32_at(d, 24)?, u32_at(d, 28)?),
            (u32_at(d, 32)?, u32_at(d, 36)?, u32_at(d, 40)?),
        );
        if a < 44
            || x < 44
            || !(392..=1024).contains(&b)
            || !(460..=1024).contains(&y)
            || c > 4096
            || z > 8192
        {
            return Err(bad());
        }
        let end = a
            .checked_add(b.checked_mul(c).ok_or_else(bad)?)
            .ok_or_else(bad)?;
        let e = x
            .checked_add(y.checked_mul(z).ok_or_else(bad)?)
            .ok_or_else(bad)?;
        if end > x || e > MAX {
            return Err(bad());
        }
        Ok(e)
    }
    fn string(d: &[u8]) -> &str {
        let n = d.iter().position(|v| *v == 0).unwrap_or(d.len());
        std::str::from_utf8(&d[..n]).unwrap_or("").trim()
    }
    fn epoch(d: &[u8]) -> io::Result<u64> {
        Ok(u64::from_le_bytes(
            d.get(12..20).ok_or_else(bad)?.try_into().unwrap(),
        ))
    }
    fn pass(
        header: &[u8; 44],
        read: &mut impl FnMut(usize, &mut [u8]) -> io::Result<()>,
        capture: bool,
    ) -> io::Result<(Snapshot, u64)> {
        use std::hash::Hasher;
        let mut hash = std::hash::DefaultHasher::new();
        let (a, b, c) = (
            u32_at(header, 20)?,
            u32_at(header, 24)?,
            u32_at(header, 28)?,
        );
        let (x, y, z) = (
            u32_at(header, 32)?,
            u32_at(header, 36)?,
            u32_at(header, 40)?,
        );
        let mut groups = if capture {
            Vec::with_capacity(c)
        } else {
            Vec::new()
        };
        let mut field = [0u8; 128];
        let mut sensor_id = [0u8; 8];
        let mut first_psu = None;
        let mut multiple_psus = false;
        for i in 0..c {
            let base = a + i * b;
            read(base, &mut sensor_id)?;
            read(base + 264, &mut field)?;
            hash.write(&sensor_id);
            hash.write(&field);
            if capture {
                let group = string(&field);
                // The group's sensor ID and instance identify a PSU even with no usable leaves.
                if is_psu_group(group) {
                    multiple_psus |= *first_psu.get_or_insert(sensor_id) != sensor_id;
                }
                groups.push((sensor_id, group.to_owned()));
            }
        }
        let mut out = if capture {
            Vec::with_capacity(z)
        } else {
            Vec::new()
        };
        let mut reading_identity = [0u8; 8];
        let mut reading = [0u8; 8];
        let mut names = [0u8; 144];
        for i in 0..z {
            let base = x + i * y;
            read(base + 4, &mut reading_identity)?;
            read(base + 284, &mut reading)?;
            read(base + 316, &mut names)?;
            hash.write(&reading_identity);
            hash.write(&reading);
            hash.write(&names);
            if capture {
                let group_id = u32_at(&reading_identity, 0)? as u32;
                let reading_id = u32_at(&reading_identity, 4)? as u32;
                let Some((sensor_id, group)) = groups.get(group_id as usize) else {
                    continue;
                };
                let label = string(&names[..128]);
                let unit = string(&names[128..]);
                let value = f64::from_le_bytes(reading);
                if !group.is_empty() && !label.is_empty() && value.is_finite() {
                    out.push(HwReading {
                        group_id,
                        sensor_id: *sensor_id,
                        reading_id,
                        group: group.clone(),
                        label: label.into(),
                        unit: unit.into(),
                        value,
                    });
                }
            }
        }
        Ok((
            Snapshot {
                readings: out,
                multiple_psus,
                stamp: None,
            },
            hash.finish(),
        ))
    }
    fn coherent(
        header: [u8; 44],
        len: usize,
        now: u64,
        mut read: impl FnMut(usize, &mut [u8]) -> io::Result<()>,
    ) -> io::Result<Snapshot> {
        if boundary(&header)? > len {
            return Err(bad());
        }
        let t = epoch(&header)?;
        if t > now.saturating_add(5) {
            return Err(issue(HwinfoIssue::TimestampAhead));
        }
        if now.saturating_sub(t) > 15 {
            return Err(issue(HwinfoIssue::SampleExpired));
        }
        let changed = || io::Error::other("HWiNFO 正更新，跳过本次采样");
        let mut current = [0u8; 44];
        read(0, &mut current)?;
        if current != header {
            return Err(changed());
        }
        let (mut result, first) = pass(&header, &mut read, true)?;
        read(0, &mut current)?;
        if current != header {
            return Err(changed());
        }
        let (_, second) = pass(&header, &mut read, false)?;
        read(0, &mut current)?;
        if current != header || first != second {
            return Err(changed());
        }
        // Preserve the accepted provider timestamp, not the daemon poll time.
        // A timestamp ahead of the system clock can still be shown as telemetry
        // by the existing reader, but is not evidence of a freshly taken sample.
        result.stamp = now
            .checked_sub(t)
            .filter(|_| t != 0)
            .map(|age| HwinfoAlertSample {
                epoch_secs: t,
                age_secs: age as u8,
                cpu_temp_id: None,
                gpu_temp_id: None,
            });
        Ok(result)
    }
    #[cfg(test)]
    fn decode(d: &[u8], now: u64) -> io::Result<Snapshot> {
        let header = d.get(..44).ok_or_else(bad)?.try_into().unwrap();
        coherent(header, d.len(), now, |offset, dst| {
            dst.copy_from_slice(d.get(offset..offset + dst.len()).ok_or_else(bad)?);
            Ok(())
        })
    }

    #[cfg(windows)]
    pub fn read() -> io::Result<Snapshot> {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, HANDLE},
            System::Memory::{
                FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW,
                UnmapViewOfFile,
            },
        };
        struct H(HANDLE);
        impl Drop for H {
            fn drop(&mut self) {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
        struct View(MEMORY_MAPPED_VIEW_ADDRESS, usize);
        impl Drop for View {
            fn drop(&mut self) {
                unsafe {
                    UnmapViewOfFile(self.0);
                }
            }
        }
        fn map(h: HANDLE, len: usize) -> io::Result<View> {
            let p = unsafe { MapViewOfFile(h, FILE_MAP_READ, 0, 0, len) };
            if p.Value.is_null() {
                Err(bad())
            } else {
                Ok(View(p, len))
            }
        }
        impl View {
            fn copy(&self, offset: usize, dst: &mut [u8]) -> io::Result<()> {
                if offset.checked_add(dst.len()).is_none_or(|n| n > self.1) {
                    return Err(bad());
                }
                // Never make a Rust slice reference to foreign, concurrently mutable memory.
                for (i, d) in dst.iter_mut().enumerate() {
                    *d = unsafe {
                        std::ptr::read_volatile(self.0.Value.cast::<u8>().add(offset + i))
                    };
                }
                Ok(())
            }
        }
        let w = "Global\\HWiNFO_SENS_SM2"
            .encode_utf16()
            .chain([0])
            .collect::<Vec<_>>();
        let h = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, w.as_ptr()) };
        if h.is_null() {
            return Err(issue(HwinfoIssue::MappingUnavailable));
        }
        let h = H(h);
        let head = map(h.0, 44)?;
        let mut header = [0; 44];
        head.copy(0, &mut header)?;
        let size = boundary(&header)?;
        let full = map(h.0, size)?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        coherent(header, size, now, |offset, dst| full.copy(offset, dst))
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn dedicated_gpu_source_only_takes_cpu_values_from_hwinfo() {
            let values = [
                HwReading {
                    group_id: 0,
                    sensor_id: [0; 8],
                    reading_id: 0,
                    group: "CPU fixture".into(),
                    label: "CPU Package".into(),
                    unit: "°C".into(),
                    value: 57.0,
                },
                HwReading {
                    group_id: 1,
                    sensor_id: [0; 8],
                    reading_id: 0,
                    group: "GPU another card".into(),
                    label: "GPU Core Load".into(),
                    unit: "%".into(),
                    value: 72.0,
                },
            ];
            let mut reading = vk_core::monitor::Reading::default();
            crate::sensors::apply_hw(&mut reading, &values, false);
            assert_eq!(reading.cpu_temp, Some(57));
            assert_eq!(reading.gpu_pct, None);
            assert!(reading.gpu_name.is_empty());
        }
        #[test]
        fn lhm_pin_only_takes_priority_when_its_provider_is_enabled_in_auto_mode() {
            use crate::sensors::{SensorSource, Sensors, lhm_gpu_pinned};
            let mut sensor = Sensors {
                source: SensorSource::Auto,
                lhm_gpu_id: "/gpu-amd/0".into(),
                ..Sensors::default()
            };
            assert_eq!(sensor.lhm_port, 0);
            assert!(!lhm_gpu_pinned(&sensor));
            sensor.lhm_port = 8085;
            assert!(lhm_gpu_pinned(&sensor));
            sensor.source = SensorSource::Nvml;
            assert!(!lhm_gpu_pinned(&sensor));
            sensor.source = SensorSource::Auto;
            sensor.lhm_gpu_id.clear();
            assert!(!lhm_gpu_pinned(&sensor));
        }

        #[test]
        fn only_one_physical_device_supplies_each_normalized_metric_group() {
            let sample = |group_id, group: &str, label: &str, unit: &str, value| HwReading {
                group_id,
                sensor_id: u64::from(group_id).to_le_bytes(),
                reading_id: 0,
                group: group.into(),
                label: label.into(),
                unit: unit.into(),
                value,
            };
            let values = [
                sample(0, "GPU same-name", "Fan", "RPM", 700.0),
                sample(1, "GPU same-name", "GPU Core Load", "%", 40.0),
                sample(2, "CPU same-name", "CPU Package", "°C", 51.0),
                sample(3, "CPU same-name", "CPU Package Power", "W", 67.0),
                sample(0, "GPU same-name", "GPU Power", "W", 80.0),
            ];
            let mut r = vk_core::monitor::Reading::default();
            assert_eq!(
                crate::sensors::apply_hw(&mut r, &values[..4], true),
                (true, false)
            );
            assert_eq!((r.cpu_temp, r.cpu_watts), (None, None));
            assert_eq!((r.gpu_pct, r.gpu_watts), (Some(40), None));

            let mut r = vk_core::monitor::Reading::default();
            assert_eq!(
                crate::sensors::apply_hw(&mut r, &values, true),
                (true, true)
            );
            assert!(r.gpu_name.is_empty());
            assert_eq!((r.gpu_pct, r.gpu_watts), (None, None));
        }

        #[test]
        fn gpu_clocks_do_not_block_auto_fallback_or_create_ambiguity() {
            let sample = |group_id, group: &str, label: &str, unit: &str, value| HwReading {
                group_id,
                sensor_id: u64::from(group_id).to_le_bytes(),
                reading_id: 0,
                group: group.into(),
                label: label.into(),
                unit: unit.into(),
                value,
            };
            let clocks = [
                sample(0, "GPU first", "GPU Core Clock", "MHz", 1700.),
                sample(1, "GPU second", "GPU Core Clock", "MHz", 2100.),
            ];
            let mut r = vk_core::monitor::Reading::default();
            assert_eq!(
                crate::sensors::apply_hw(&mut r, &clocks, true),
                (false, false)
            );
            assert!(
                r.gpu_name.is_empty(),
                "Auto remains free to try another provider"
            );
            assert_eq!(r.gpu_mhz, None);
            let [first, second] = clocks;
            let active = [
                first,
                second,
                sample(0, "GPU first", "GPU Core Load", "%", 44.),
            ];
            assert_eq!(
                crate::sensors::apply_hw(&mut r, &active, true),
                (false, false)
            );
            assert_eq!(r.gpu_name, "GPU first");
            assert_eq!(r.gpu_mhz, Some(1700));
        }

        #[test]
        fn aux_fan_association_and_measured_power_are_conservative() {
            use crate::sensors::{apply_hw_aux, average_cpu_mhz};
            let row =
                |group_id, reading_id, group: &str, label: &str, unit: &str, value| HwReading {
                    group_id,
                    sensor_id: u64::from(group_id).to_le_bytes(),
                    reading_id,
                    group: group.into(),
                    label: label.into(),
                    unit: unit.into(),
                    value,
                };
            let mut input = vec![
                row(9, 1, "Board", "Case Fan", "RPM", 0.),
                row(9, 2, "Board", "Case Fan PWM", "%", 65.),
                row(9, 3, "Board", "Case Fan Temperature", "°C", 41.),
                row(8, 1, "Other", "Case Fan PWM", "%", 90.),
                row(1, 1, "CPU [#0]", "CPU Package Power", "W", 45.),
                row(2, 1, "GPU [#0]", "GPU Power", "W", 71.),
                row(7, 1, "Memory Timings", "Memory Clock", "MHz", 2400.),
            ];
            let mut reading = vk_core::monitor::Reading::default();
            apply_hw_aux(&mut reading, &input, false);
            let id = reading.fans[0].id.clone();
            assert_eq!(
                (
                    reading.fans[0].rpm,
                    reading.fans[0].duty_pct,
                    reading.fans[0].temperature_c
                ),
                (Some(0), Some(65), Some(41))
            );
            assert_eq!(reading.system_watts, None);
            assert!(reading.fans[0].label.contains("HWiNFO · Board / Case Fan"));
            assert_eq!(reading.memory_clock_mhz, Some(2400));

            input.push(row(3, 1, "PSU #0", "Total Input Power", "W", 122.));
            input.reverse();
            apply_hw_aux(&mut reading, &input, false);
            assert_eq!(reading.fans[0].id, id);
            assert_eq!(reading.system_watts, Some(122));

            input.push(row(9, 4, "Board", "Case Fan", "RPM", 1100.));
            input.push(row(4, 1, "PSU #1", "Fan", "RPM", 200.));
            apply_hw_aux(&mut reading, &input, true);
            assert!(
                reading
                    .fans
                    .iter()
                    .all(|fan| fan.duty_pct.is_none() && fan.temperature_c.is_none())
            );
            assert_eq!(reading.system_watts, None);
            assert_eq!(
                average_cpu_mhz([3800, 4000, 0, 90_000].into_iter()),
                Some(3900)
            );
            assert_eq!(average_cpu_mhz([0, 0].into_iter()), None);
        }

        #[test]
        fn multiple_psus_in_either_source_suppress_only_system_power() {
            let psu = |group_id, unit: &str, label: &str, value| HwReading {
                group_id,
                sensor_id: u64::from(group_id).to_le_bytes(),
                reading_id: 0,
                group: format!("PSU #{group_id}"),
                label: label.into(),
                unit: unit.into(),
                value,
            };
            let hw = [
                psu(0, "W", "Total Input Power", 130.),
                psu(1, "RPM", "Other PSU fan", 500.),
            ];
            // Only the first PSU is visible in LHM. CPU/GPU remain independently usable.
            let lhm = br#"{"Children":[
                {"HardwareId":"/psu/example/0","Children":[{"SensorId":"/psu/example/0/power/0","Type":"Power","Text":"Total Input Power","RawValue":145}]},
                {"HardwareId":"/intelcpu/0","Children":[{"SensorId":"/intelcpu/0/temp/0","Type":"Temperature","Text":"CPU Package","RawValue":45}]},
                {"HardwareId":"/gpu-amd/0","Children":[{"SensorId":"/gpu-amd/0/load/0","Type":"Load","Text":"GPU Core","RawValue":42}]}
            ]}"#;
            for (upstream, multi, expected) in [
                (&hw[..], true, None),
                (&hw[..1], false, Some(130)),
                (&[][..], false, Some(145)),
            ] {
                let mut r = vk_core::monitor::Reading::default();
                crate::sensors::apply_hw_aux(&mut r, upstream, multi);
                let status = crate::lhm::apply_body_with_sources(lhm, "", true, !multi, &mut r);
                assert!(!status.contains(crate::sensors::MULTI_PSU_NOTE));
                assert_eq!(r.system_watts, expected);
                assert_eq!((r.cpu_temp, r.gpu_pct), (Some(45), Some(42)));
                if multi {
                    assert!(r.sensor_rows.iter().any(|row| row.source == "LHM 原始"
                        && row.group == "/psu/example/0"
                        && row.name == "Total Input Power"
                        && row.value == "145"));
                }
            }
            // Conversely, only LHM sees a second PSU, even though it has no input meter.
            let mut r = vk_core::monitor::Reading::default();
            crate::sensors::apply_hw_aux(&mut r, &hw[..1], false);
            assert_eq!(r.system_watts, Some(130));
            r.raw("HWiNFO 原始", "PSU #0", "Total Input Power", 130, "W");
            let raw = r.sensor_rows[0].clone();
            let mut both: serde_json::Value = serde_json::from_slice(lhm).unwrap();
            both["Children"].as_array_mut().unwrap().push(serde_json::json!({
                "HardwareId":"/psu/example/1","Children":[
                    {"SensorId":"/psu/example/1/fan/0","Type":"Fan","Text":"Fan #1","RawValue":911}
                ]
            }));
            let status = crate::lhm::apply_body_with_sources(
                &serde_json::to_vec(&both).unwrap(),
                "",
                true,
                true,
                &mut r,
            );
            assert!(status.contains(crate::sensors::MULTI_PSU_NOTE));
            assert_eq!(r.system_watts, None);
            assert!(r.sensor_rows.contains(&raw));
            assert!(r.sensor_rows.iter().any(|row| row.source == "LHM 原始"
                && row.group == "/psu/example/0"
                && row.name == "Total Input Power"
                && row.value == "145"
                && row.unit == "W"));
            assert_eq!((r.cpu_temp, r.gpu_pct), (Some(45), Some(42)));
            assert_eq!(r.fans[0].rpm, Some(911));

            // The power suppression on its own must not disable LHM fan fallback either.
            let mut r = vk_core::monitor::Reading::default();
            let lhm_fan = br#"{"HardwareId":"/cooler/a","Children":[{"SensorId":"/cooler/a/fan/0","Type":"Fan","Text":"Fan #1","RawValue":911}]}"#;
            crate::lhm::apply_body_with_sources(lhm_fan, "", true, false, &mut r);
            assert_eq!(r.fans[0].rpm, Some(911));
        }

        #[test]
        fn psu_topology_survives_missing_or_invalid_readings() {
            let row_offset = 44 + 2 * 392;
            let mut d = vec![0; row_offset + 2 * 460];
            d[..4].copy_from_slice(b"HWiS");
            d[12..20].copy_from_slice(&1000u64.to_le_bytes());
            for (i, v) in [
                (4, 2u32),
                (20, 44),
                (24, 392),
                (28, 2),
                (32, row_offset as u32),
                (36, 460),
                (40, 2),
            ] {
                d[i..i + 4].copy_from_slice(&v.to_le_bytes());
            }
            let group_base = |index: usize| 44 + index * 392;
            let first = group_base(0);
            let second = group_base(1);
            for (instance, base) in [(0u32, first), (1u32, second)] {
                d[base..base + 4].copy_from_slice(&99u32.to_le_bytes());
                d[base + 4..base + 8].copy_from_slice(&instance.to_le_bytes());
                d[base + 264..base + 269].copy_from_slice(b"PSU A");
            }
            let write_reading = |d: &mut [u8], group: u32, label: &[u8], value: f64| {
                let o = row_offset + group as usize * 460;
                d[o + 4..o + 8].copy_from_slice(&group.to_le_bytes());
                d[o + 284..o + 292].copy_from_slice(&value.to_le_bytes());
                d[o + 316..o + 444].fill(0);
                d[o + 316..o + 316 + label.len()].copy_from_slice(label);
                d[o + 444] = b'W';
            };
            write_reading(&mut d, 0, b"Total Input Power", 130.);
            let verify = |d: &[u8], expected_readings, multiple_psus, expected| {
                let snapshot = decode(d, 1003).unwrap();
                assert_eq!(snapshot.readings.len(), expected_readings);
                assert_eq!(snapshot.multiple_psus, multiple_psus);
                let mut r = vk_core::monitor::Reading::default();
                crate::sensors::apply_hw_aux(&mut r, &snapshot.readings, snapshot.multiple_psus);
                assert_eq!(r.system_watts, expected);
            };
            d[40..44].copy_from_slice(&1u32.to_le_bytes());
            verify(&d, 1, true, None);
            d[40..44].copy_from_slice(&2u32.to_le_bytes());
            write_reading(&mut d, 1, b"Total Input Power", f64::NAN);
            verify(&d, 1, true, None);
            write_reading(&mut d, 1, b"", 160.);
            verify(&d, 1, true, None);

            d[second + 4..second + 8].copy_from_slice(&0u32.to_le_bytes());
            verify(&d, 1, false, Some(130));

            d[second + 4..second + 8].copy_from_slice(&1u32.to_le_bytes());
            d[second + 264..second + 269].copy_from_slice(b"GPU B");
            write_reading(&mut d, 1, b"Total Input Power", 160.);
            verify(&d, 2, false, Some(130));
        }

        #[test]
        fn hwinfo_issue_is_from_snapshot_conditions_not_copy_and_preserves_time_limits() {
            let mut header = [0; 44];
            header[..4].copy_from_slice(b"HWiS");
            header[12..20].copy_from_slice(&1000u64.to_le_bytes());
            for (offset, value) in [(4, 2u32), (20, 44), (24, 392), (32, 44), (36, 460)] {
                header[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            }
            assert!(decode(&header, 995).is_ok());
            assert!(decode(&header, 1015).is_ok());
            let ahead = decode(&header, 994).err().unwrap();
            let expired = decode(&header, 1016).err().unwrap();
            assert_eq!(known_issue(&ahead), Some(HwinfoIssue::TimestampAhead));
            assert_eq!(known_issue(&expired), Some(HwinfoIssue::SampleExpired));
            assert_ne!(ahead.to_string(), expired.to_string());
            let unavailable = issue(HwinfoIssue::MappingUnavailable);
            assert_eq!(
                known_issue(&unavailable),
                Some(HwinfoIssue::MappingUnavailable)
            );
            assert_eq!(
                known_issue(&io::Error::other(unavailable.to_string())),
                None
            );
            assert_eq!(known_issue(&bad()), None);
            let raw = Reading {
                hwinfo_issue: Some(HwinfoIssue::TimestampAhead),
                ..Reading::default()
            };
            assert!(
                serde_json::to_value(&raw)
                    .unwrap()
                    .get("hwinfo_issue")
                    .is_none()
            );
            assert!(raw.for_status().hwinfo_issue.is_none());
        }

        #[test]
        fn v2_snapshot_checked() {
            let mut d = vec![0; 44 + 392 + 460];
            d[..4].copy_from_slice(b"HWiS");
            d[12..20].copy_from_slice(&1000u64.to_le_bytes());
            for (i, v) in [
                (4, 2u32),
                (20, 44),
                (24, 392),
                (28, 1),
                (32, 436),
                (36, 460),
                (40, 1),
            ] {
                d[i..i + 4].copy_from_slice(&v.to_le_bytes());
            }
            d[44..52].copy_from_slice(&99u64.to_le_bytes());
            d[308..315].copy_from_slice(b"GPU AMD");
            let o = 436;
            d[o + 8..o + 12].copy_from_slice(&73u32.to_le_bytes());
            d[o + 316..o + 329].copy_from_slice(b"GPU Core Load");
            d[o + 444] = b'%';
            d[o + 284..o + 292].copy_from_slice(&43f64.to_le_bytes());
            let header = d[..44].try_into().unwrap();
            let mut value_reads = 0;
            let mut bytes_read = 0;
            let copy = |offset: usize, dst: &mut [u8]| {
                bytes_read += dst.len();
                dst.copy_from_slice(&d[offset..offset + dst.len()]);
                Ok(())
            };
            let snapshot = coherent(header, d.len(), 1003, copy).unwrap();
            assert_eq!(snapshot.readings.len(), 1);
            assert!(!snapshot.multiple_psus);
            assert!(bytes_read < d.len(), "never copies the entire mapping");
            let changes = coherent(header, d.len(), 1003, |offset, dst| {
                dst.copy_from_slice(&d[offset..offset + dst.len()]);
                if offset == o + 284 {
                    value_reads += 1;
                    if value_reads == 2 {
                        dst.copy_from_slice(&44f64.to_le_bytes());
                    }
                }
                Ok(())
            });
            assert!(
                changes.is_err(),
                "must reject a changed sample even if the header stays identical"
            );
            let list = decode(&d, 1003).unwrap().readings;
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].sensor_id, 99u64.to_le_bytes());
            assert_eq!(list[0].reading_id, 73);
            let mut r = vk_core::monitor::Reading::default();
            crate::sensors::apply_hw(&mut r, &list, true);
            assert_eq!(r.gpu_pct, Some(43));
            assert!(decode(&d, 1020).is_err());
            assert!(decode(&d[..50], 1000).is_err());
            d[o + 316..o + 332].copy_from_slice(b"GPU Temperature\0");
            d[o + 444] = b'C';
            let mut r = Reading::default();
            let fresh = decode(&d, 1000).unwrap();
            assert_eq!(fresh.apply(&mut r, true), (false, false));
            assert_eq!(r.gpu_temp, Some(43));
            assert_eq!(
                r.hwinfo_alert,
                Some(HwinfoAlertSample {
                    epoch_secs: 1000,
                    age_secs: 0,
                    cpu_temp_id: None,
                    gpu_temp_id: Some((99, 73)),
                })
            );
            let mut r = Reading::default();
            let cached = decode(&d, 1015).unwrap();
            cached.apply(&mut r, true);
            assert_eq!(r.hwinfo_alert.unwrap().epoch_secs, 1000);
            assert_eq!(r.hwinfo_alert.unwrap().age_secs, 15);

            let mut r = Reading::default();
            fresh.apply(&mut r, false);
            assert!(r.gpu_temp.is_none());
            assert!(r.hwinfo_alert.unwrap().gpu_temp_id.is_none());

            let mut r = Reading::default();
            decode(&d, 999).unwrap().apply(&mut r, true);
            assert_eq!(r.gpu_temp, Some(43));
            assert!(r.hwinfo_alert.is_none()); // future epoch is visible but cannot alert

            d.extend_from_within(o..o + 460);
            d[40..44].copy_from_slice(&2u32.to_le_bytes());
            let mut r = Reading::default();
            decode(&d, 1000).unwrap().apply(&mut r, true);
            assert_eq!(r.gpu_temp, Some(43)); // keep normal telemetry contract
            assert!(r.hwinfo_alert.unwrap().gpu_temp_id.is_none()); // duplicated probe

            d[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(decode(&d, 1000).is_err());
        }
    }
}

#[cfg(test)]
#[test]
fn demo_exposes_instrument_samples_and_basic_does_not_fabricate_sensors() {
    let sensor = Sensors {
        source: SensorSource::Basic,
        ..Sensors::default()
    };
    let demo = Basic::new(true).sample_for(&sensor, false, Instant::now());
    assert!(demo.hwinfo.contains("模拟"));
    assert_eq!(demo.fans[0].id, "demo:fan-1");
    assert!(demo.system_watts.is_some() && demo.cpu_mhz.is_some() && demo.gpu_mhz.is_some());
    assert_ne!(demo.up, demo.down);
    let live = Basic::new(false).sample_for(&sensor, false, Instant::now());
    assert!(live.fans.is_empty());
    assert!(live.system_watts.is_none() && live.gpu_mhz.is_none() && live.memory_kind.is_none());
}

#[derive(Default)]
pub struct HealthSampler {
    previous: Option<(Instant, f64)>,
}
impl HealthSampler {
    pub fn read(&mut self, now: Instant) -> (Option<u64>, Option<f32>) {
        let (work, total_cpu) = process_health();
        let cpu = total_cpu.and_then(|t| {
            let old = self.previous.replace((now, t));
            let (at, last) = old?;
            let processors = std::thread::available_parallelism().map_or(1, usize::from);
            Some(
                ((t - last).max(0.) * 100.
                    / (now.saturating_duration_since(at).as_secs_f64().max(0.001)
                        * processors as f64)) as f32,
            )
        });
        (work, cpu)
    }
}
