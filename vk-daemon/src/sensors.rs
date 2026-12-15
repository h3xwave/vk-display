use std::time::Instant;
use sysinfo::{Networks, System};
use vk_core::{
    config::{SensorSource, Sensors},
    monitor::{Music, Reading, SensorProvider, SensorRow},
};

pub struct Basic {
    sys: System,
    net: Networks,
    last: Instant,
    sample_no: u64,
    demo: bool,
    cpu_name: String,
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
    pub fn sample_for(&mut self, sensor: &Sensors, music: bool, now: Instant) -> Reading {
        let source = &sensor.source;
        if self.demo {
            let n = self.sample_no;
            self.sample_no += 1;
            let mut r = Reading {
                cpu_name: "演示 CPU".into(),
                cpu_pct: Some(22 + (n % 12) as u8),
                cpu_temp: Some(54),
                cpu_watts: Some(47),
                gpu_name: "演示 GPU".into(),
                gpu_pct: Some(55 + (n % 18) as u8),
                gpu_temp: Some(58),
                gpu_watts: Some(137),
                vram_used: Some(4 << 30),
                vram_total: Some(12 << 30),
                ram_used: Some(7 << 30),
                ram_total: Some(32 << 30),
                up: Some(73_216),
                down: Some(2_400_000),
                music: music.then(|| Music {
                    title: "霓虹轨道 · 演示".into(),
                    artist: "VK Display".into(),
                    playing: true,
                    cover: vec![],
                }),
                hwinfo: "模拟数据，不代表硬件".into(),

                media: if music {
                    "模拟曲目".into()
                } else {
                    "已停用".into()
                },
                ..Reading::default()
            };
            finish_rows(&mut r, "演示", "演示", "演示");
            return r;
        }
        self.sys.refresh_cpu_usage();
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
            cpu_pct: (!boot).then(|| self.sys.global_cpu_usage().round().clamp(0., 100.) as u8),
            ram_used: Some(self.sys.used_memory()),
            ram_total: Some(self.sys.total_memory()),
            up: (!boot).then(|| rate(tx)),
            down: (!boot).then(|| rate(rx)),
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
        if *source != SensorSource::Basic {
            #[cfg(windows)]
            match hwinfo::read() {
                Ok(values) => {
                    let gpu =
                        !pinned_lhm && matches!(source, SensorSource::Auto | SensorSource::Hwinfo);
                    let (cpu_ambiguous, gpu_ambiguous) = apply_hw(&mut r, &values, gpu);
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
                            "（仅采集 CPU，不覆盖指定显卡）"
                        }
                    );
                    if cpu_ambiguous {
                        r.hwinfo.push_str("；检测到多个 CPU 封装，未合并读数");
                    }
                    if gpu_ambiguous {
                        r.hwinfo
                            .push_str("；检测到多张有可用读数的显卡，请选择显卡来源");
                    }
                }
                Err(e) => r.hwinfo = e.to_string(),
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
fn finish_rows(r: &mut Reading, system: &str, cpu: &str, gpu: &str) {
    let mut rows = Vec::with_capacity(12 + r.sensor_rows.len());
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
    row!(cpu, "CPU", "温度", cpu_temp, "°C");
    row!(cpu, "CPU", "功耗", cpu_watts, "W");
    row!(gpu, "GPU", "使用率", gpu_pct, "%");
    row!(gpu, "GPU", "温度", gpu_temp, "°C");
    row!(gpu, "GPU", "功耗", gpu_watts, "W");
    row!(gpu, "GPU", "已用显存", vram_used, "B");
    row!(gpu, "GPU", "总显存", vram_total, "B");
    row!(system, "内存", "已用", ram_used, "B");
    row!(system, "内存", "总计", ram_total, "B");
    row!(system, "网络", "上传", up, "B/s");
    row!(system, "网络", "下载", down, "B/s");
    rows.append(&mut r.sensor_rows);
    r.sensor_rows = rows;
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
    group: String,
    label: String,
    unit: String,
    value: f64,
}

#[cfg(any(windows, test))]
fn apply_hw(r: &mut Reading, h: &[HwReading], allow_gpu: bool) -> (bool, bool) {
    #[derive(Default)]
    struct Cpu {
        cpu_temp: Option<i16>,
        cpu_watts: Option<u16>,
    }
    #[derive(Default)]
    struct Gpu {
        gpu_pct: Option<u8>,
        gpu_temp: Option<i16>,
        gpu_watts: Option<u16>,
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
        if !v.is_finite() {
            continue;
        }
        if group.starts_with("cpu ") {
            let r: &mut Cpu = cpus.entry(x.group_id).or_default();
            if temp
                && (-30. ..=150.).contains(&v)
                && matches!(
                    label.as_str(),
                    "cpu package" | "cpu (tctl/tdie)" | "cpu die (average)"
                )
            {
                r.cpu_temp.get_or_insert(v.round() as i16);
            }
            if watts
                && (0. ..=2000.).contains(&v)
                && matches!(
                    label.as_str(),
                    "cpu package power" | "cpu package power (smu)"
                )
            {
                r.cpu_watts.get_or_insert(v.round() as u16);
            }
        }
        if allow_gpu && group.starts_with("gpu ") {
            let (_, r): &mut (&str, Gpu) = gpus
                .entry(x.group_id)
                .or_insert_with(|| (x.group.as_str(), Gpu::default()));
            if temp && (-30. ..=150.).contains(&v) && label == "gpu temperature" {
                r.gpu_temp.get_or_insert(v.round() as i16);
            }
            if watts
                && (0. ..=2000.).contains(&v)
                && matches!(
                    label.as_str(),
                    "gpu power" | "total board power" | "gpu total board power"
                )
            {
                r.gpu_watts.get_or_insert(v.round() as u16);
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
    let mut cpus = cpus
        .into_values()
        .filter(|c| c.cpu_temp.is_some() || c.cpu_watts.is_some());
    let cpu = cpus.next();
    let cpu_ambiguous = cpus.next().is_some();
    if !cpu_ambiguous && let Some(cpu) = cpu {
        r.cpu_temp = cpu.cpu_temp;
        r.cpu_watts = cpu.cpu_watts;
    }

    let mut gpus = gpus.into_values().filter_map(|(name, mut g)| {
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
            Some((name, g))
        }
    });
    let gpu = gpus.next();
    let gpu_ambiguous = gpus.next().is_some();
    if !gpu_ambiguous && let Some((name, gpu)) = gpu {
        r.gpu_name = name.into();
        r.gpu_pct = gpu.gpu_pct;
        r.gpu_temp = gpu.gpu_temp;
        r.gpu_watts = gpu.gpu_watts;
        r.vram_used = gpu.vram_used;
        r.vram_total = gpu.vram_total;
    }
    (cpu_ambiguous, gpu_ambiguous)
}
#[cfg(any(windows, test))]
mod hwinfo {
    use super::HwReading;
    use std::io;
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
    ) -> io::Result<(Vec<HwReading>, u64)> {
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
        for i in 0..c {
            read(a + i * b + 264, &mut field)?;
            hash.write(&field);
            if capture {
                groups.push(string(&field).to_owned());
            }
        }
        let mut out = if capture {
            Vec::with_capacity(z)
        } else {
            Vec::new()
        };
        let mut group_id = [0u8; 4];
        let mut reading = [0u8; 8];
        let mut names = [0u8; 144];
        for i in 0..z {
            let base = x + i * y;
            read(base + 4, &mut group_id)?;
            read(base + 284, &mut reading)?;
            read(base + 316, &mut names)?;
            hash.write(&group_id);
            hash.write(&reading);
            hash.write(&names);
            if capture {
                let group_id = u32::from_le_bytes(group_id);
                let group = groups
                    .get(group_id as usize)
                    .map(String::as_str)
                    .unwrap_or_default();
                let label = string(&names[..128]);
                let unit = string(&names[128..]);
                let value = f64::from_le_bytes(reading);
                if !group.is_empty() && !label.is_empty() && value.is_finite() {
                    out.push(HwReading {
                        group_id,
                        group: group.into(),
                        label: label.into(),
                        unit: unit.into(),
                        value,
                    });
                }
            }
        }
        Ok((out, hash.finish()))
    }
    fn coherent(
        header: [u8; 44],
        len: usize,
        now: u64,
        mut read: impl FnMut(usize, &mut [u8]) -> io::Result<()>,
    ) -> io::Result<Vec<HwReading>> {
        if boundary(&header)? > len {
            return Err(bad());
        }
        let t = epoch(&header)?;
        if t > now.saturating_add(5) || now.saturating_sub(t) > 15 {
            return Err(io::Error::other("HWiNFO 读数已过期"));
        }
        let changed = || io::Error::other("HWiNFO 正更新，跳过本次采样");
        let mut current = [0u8; 44];
        read(0, &mut current)?;
        if current != header {
            return Err(changed());
        }
        let (result, first) = pass(&header, &mut read, true)?;
        read(0, &mut current)?;
        if current != header {
            return Err(changed());
        }
        let (_, second) = pass(&header, &mut read, false)?;
        read(0, &mut current)?;
        if current != header || first != second {
            return Err(changed());
        }
        Ok(result)
    }
    #[cfg(test)]
    fn decode(d: &[u8], now: u64) -> io::Result<Vec<HwReading>> {
        let header = d.get(..44).ok_or_else(bad)?.try_into().unwrap();
        coherent(header, d.len(), now, |offset, dst| {
            dst.copy_from_slice(d.get(offset..offset + dst.len()).ok_or_else(bad)?);
            Ok(())
        })
    }

    #[cfg(windows)]
    pub fn read() -> io::Result<Vec<HwReading>> {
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
            return Err(io::Error::other("HWiNFO 未开启共享内存或不可读取"));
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
                    group: "CPU fixture".into(),
                    label: "CPU Package".into(),
                    unit: "°C".into(),
                    value: 57.0,
                },
                HwReading {
                    group_id: 1,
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
            d[308..315].copy_from_slice(b"GPU AMD");
            let o = 436;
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
            assert_eq!(coherent(header, d.len(), 1003, copy).unwrap().len(), 1);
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
            let list = decode(&d, 1003).unwrap();
            assert_eq!(list.len(), 1);
            let mut r = vk_core::monitor::Reading::default();
            crate::sensors::apply_hw(&mut r, &list, true);
            assert_eq!(r.gpu_pct, Some(43));
            assert!(decode(&d, 1020).is_err());
            assert!(decode(&d[..50], 1000).is_err());
            d[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(decode(&d, 1000).is_err());
        }
    }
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
