use crate::sensors::{MULTI_PSU_NOTE, fan_label, unique};
use serde_json::Value;
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddrV4, TcpStream},
    time::{Duration, Instant},
};
use vk_core::{
    config::lhm_id_valid,
    monitor::{FanReading, LhmIssue, Reading, ThermalChannel, ThermalOrigin, ThermalProvider},
};

const HEADER_LIMIT: usize = 12 * 1024;
const BODY_LIMIT: usize = 512 * 1024;
const TIME_LIMIT: Duration = Duration::from_millis(350);

#[derive(Debug)]
enum FetchIssue {
    Connect(io::Error),
    Response(&'static str),
}

impl std::fmt::Display for FetchIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connect(error) => std::fmt::Display::fmt(error, f),
            Self::Response(message) => f.write_str(message),
        }
    }
}
impl std::error::Error for FetchIssue {}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, FetchIssue::Response(message))
}

fn unavailable(error: io::Error) -> io::Error {
    io::Error::new(error.kind(), FetchIssue::Connect(error))
}

fn guidance_for_fetch(error: &io::Error) -> Option<LhmIssue> {
    match error.get_ref()?.downcast_ref::<FetchIssue>()? {
        FetchIssue::Connect(_) => Some(LhmIssue::ConnectFailed),
        FetchIssue::Response(_) => Some(LhmIssue::ResponseUnusable),
    }
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(io::Error::new(io::ErrorKind::TimedOut, "LHM 读取超时"));
    }
    Ok(left)
}

fn content_length(header: &[u8]) -> io::Result<usize> {
    let text = std::str::from_utf8(header).map_err(|_| invalid("LHM 响应头无效"))?;
    let mut lines = text.split("\r\n");
    let mut status = lines.next().unwrap_or_default().split_ascii_whitespace();
    if !matches!(status.next(), Some("HTTP/1.0" | "HTTP/1.1")) || status.next() != Some("200") {
        return Err(invalid("LHM 未返回 HTTP 200（不跟随重定向）"));
    }
    let mut size = None;
    for line in lines {
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| invalid("LHM 响应头无效"))?;
        if name.eq_ignore_ascii_case("transfer-encoding")
            || (name.eq_ignore_ascii_case("content-encoding")
                && !value.trim().eq_ignore_ascii_case("identity"))
        {
            return Err(invalid("LHM 响应必须是未压缩、已知长度的 JSON"));
        }
        if name.eq_ignore_ascii_case("content-length") {
            let len = value.trim();
            if size.is_some() || len.is_empty() || !len.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid("LHM 内容长度不明确"));
            }
            size = len.parse::<usize>().ok();
            if !size.is_some_and(|n| (1..=BODY_LIMIT).contains(&n)) {
                return Err(invalid("LHM 内容长度超限"));
            }
        }
    }
    size.ok_or_else(|| invalid("LHM 未提供内容长度"))
}

fn fetch(port: u16) -> io::Result<Vec<u8>> {
    if port == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "LHM 未启用"));
    }
    let deadline = Instant::now() + TIME_LIMIT;
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    let mut stream =
        TcpStream::connect_timeout(&addr.into(), remaining(deadline)?).map_err(unavailable)?;
    stream.set_write_timeout(Some(remaining(deadline)?))?;
    let request = format!(
        "GET /data.json HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nAccept: application/json\r\nAccept-Encoding: identity\r\n\r\n"
    );
    stream.write_all(request.as_bytes())?;
    let mut bytes = Vec::with_capacity(4096);
    let mut buffer = [0u8; 4096];
    let mut end = None;
    loop {
        let want = end.map_or(buffer.len(), |n: usize| (n - bytes.len()).min(buffer.len()));
        if want == 0 {
            return Ok(bytes);
        }
        stream.set_read_timeout(Some(remaining(deadline)?))?;
        let n = stream.read(&mut buffer[..want])?;
        if n == 0 {
            return Err(invalid("LHM 响应提前结束"));
        }
        let old_len = bytes.len();
        bytes.extend_from_slice(&buffer[..n]);
        if end.is_none() {
            if let Some(i) = bytes[old_len.saturating_sub(3)..]
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
            {
                let i = i + old_len.saturating_sub(3);
                if i > HEADER_LIMIT {
                    return Err(invalid("LHM 响应头超限"));
                }
                let len = content_length(&bytes[..i])?;
                bytes.drain(..i + 4);
                if bytes.len() > len {
                    return Err(invalid("LHM 响应长度不符"));
                }
                end = Some(len);
            } else if bytes.len() > HEADER_LIMIT + 3 {
                return Err(invalid("LHM 响应头超限"));
            }
        }
    }
}

struct Selected<T> {
    value: T,
    channel: ThermalChannel,
}

fn selected<T>(node: &Value, kind: &'static str, value: T) -> Option<Selected<T>> {
    Some(Selected {
        value,
        channel: ThermalChannel::Lhm {
            sensor_id: node["SensorId"].as_str()?.into(),
            kind,
        },
    })
}

#[derive(Default)]
struct Gpu {
    name: String,
    load: Option<u8>,
    temperature: Option<Selected<i16>>,
    clock_mhz: Option<u32>,
    power: Option<(u8, Selected<u16>)>,
    used: Option<u64>,
    total: Option<u64>,
}

impl Gpu {
    fn add(&mut self, node: &Value) {
        let Some(v) = node["RawValue"].as_f64().filter(|n| n.is_finite()) else {
            return;
        };
        let kind = node["Type"].as_str().unwrap_or_default();
        let name = node["Text"].as_str().unwrap_or_default();
        match (kind, name) {
            ("Load", "GPU Core") if (0.0..=100.0).contains(&v) => {
                self.load.get_or_insert(v.round() as u8);
            }
            ("Temperature", "GPU Core") if (-80.0..=160.0).contains(&v) => {
                if self.temperature.is_none() {
                    self.temperature = selected(node, "gpu-core", v.round() as i16);
                }
            }
            ("Clock", "GPU Core") if (1. ..=20_000.).contains(&v) => {
                self.clock_mhz.get_or_insert(v.round() as u32);
            }
            ("Power", _) if (0.0..=3000.0).contains(&v) => {
                let channel = match name {
                    "GPU Board Power" | "GPU Total Board Power" => Some((3, "board")),
                    "GPU Total" => Some((2, "total")),
                    "GPU Package" => Some((1, "package")),
                    "GPU Power" => Some((1, "gpu-power")),
                    _ => None,
                };
                if let Some((priority, kind)) = channel
                    && self.power.as_ref().is_none_or(|(p, _)| priority > *p)
                    && let Some(value) = selected(node, kind, v.round() as u16)
                {
                    self.power = Some((priority, value));
                }
            }
            ("Data", "GPU Memory Used") if (0.0..=(1u64 << 40) as f64).contains(&v) => {
                self.used.get_or_insert(v.round() as u64);
            }
            ("Data", "GPU Memory Total")
                if ((1u64 << 20) as f64..=(1u64 << 40) as f64).contains(&v) =>
            {
                self.total.get_or_insert(v.round() as u64);
            }
            _ => {}
        }
    }

    fn apply(self, id: &str, reading: &mut Reading) -> bool {
        let used = self
            .used
            .filter(|used| self.total.is_some_and(|total| *used <= total));
        if self.load.is_none()
            && self.temperature.is_none()
            && self.power.is_none()
            && used.is_none()
            && self.total.is_none()
        {
            return false;
        }
        let origin = ThermalOrigin::new(ThermalProvider::Lhm, format!("{id}:{}", self.name));
        let power = self.power.map(|(_, value)| value);
        reading.gpu_name = self.name;
        reading.gpu_pct = self.load;
        reading.gpu_temp = self.temperature.as_ref().map(|sample| sample.value);
        reading.gpu_mhz = self.clock_mhz;
        reading.gpu_watts = power.as_ref().map(|sample| sample.value);
        reading.gpu_origin = Some(origin.with_channels(
            self.temperature.map(|sample| sample.channel),
            power.map(|sample| sample.channel),
        ));
        reading.vram_used = used;
        reading.vram_total = self.total;
        true
    }
}

fn children(node: &Value) -> impl Iterator<Item = &Value> {
    node["Children"].as_array().into_iter().flatten()
}

fn belongs_to(sensor: &Value, id: &str) -> bool {
    sensor["SensorId"]
        .as_str()
        .is_some_and(|s| s.strip_prefix(id).is_some_and(|tail| tail.starts_with('/')))
}

fn for_sensors<'a>(node: &'a Value, id: &str, mut visit: impl FnMut(&'a Value)) {
    let mut stack: Vec<_> = children(node).collect();
    while let Some(sensor) = stack.pop() {
        if sensor.get("HardwareId").is_some() {
            continue;
        }
        stack.extend(children(sensor));
        if belongs_to(sensor, id) {
            visit(sensor);
        }
    }
}

fn needs_cpu(r: &Reading) -> bool {
    // Don't combine two packages or two providers when an upstream package is
    // already represented, even if one of its readings is unavailable.
    r.cpu_temp.is_none() && r.cpu_watts.is_none()
}

fn needs_gpu(r: &Reading) -> bool {
    r.gpu_name.is_empty()
        && r.gpu_pct.is_none()
        && r.gpu_temp.is_none()
        && r.gpu_watts.is_none()
        && r.vram_used.is_none()
        && r.vram_total.is_none()
}

fn cpu_kind(id: &str) -> Option<&str> {
    let (kind, num) = id.strip_prefix('/')?.split_once('/')?;
    if matches!(kind, "amdcpu" | "intelcpu" | "genericcpu")
        && (1..=4).contains(&num.len())
        && num.bytes().all(|b| b.is_ascii_digit())
    {
        Some(kind)
    } else {
        None
    }
}

fn write_raw(reading: &mut Reading, id: &str, node: &Value) {
    if let Some(value) = node["RawValue"].as_f64().filter(|v| v.is_finite()) {
        let kind = node["Type"].as_str().unwrap_or_default();
        let unit = match kind {
            "Temperature" => "°C",
            "Power" => "W",
            "Load" => "%",
            "Fan" => "RPM",
            "Control" => "%",
            "Clock" => "MHz",
            _ => kind,
        };
        reading.raw(
            "LHM 原始",
            id,
            node["Text"].as_str().unwrap_or_default(),
            value,
            unit,
        );
    }
}
fn apply_cpu(tree: &Value, reading: &mut Reading) -> String {
    let mut stack = vec![tree];
    let mut cpu = None;
    while let Some(node) = stack.pop() {
        stack.extend(children(node));
        if let Some((id, kind)) = node["HardwareId"]
            .as_str()
            .and_then(|id| cpu_kind(id).map(|kind| (id, kind)))
            && cpu.replace((node, id, kind)).is_some()
        {
            return "LHM 检测到多个 CPU 封装，未自动选择".into();
        }
    }
    let Some((node, id, kind)) = cpu else {
        return "LHM 未报告可识别的 CPU 封装".into();
    };
    let mut temp: Option<(u8, Selected<i16>)> = None;
    let mut watts = None;
    for_sensors(node, id, |sensor| {
        write_raw(reading, id, sensor);
        let Some(n) = sensor["RawValue"].as_f64().filter(|n| n.is_finite()) else {
            return;
        };
        let metric = (sensor["Type"].as_str(), sensor["Text"].as_str());
        let temperature_channel = match (kind, metric) {
            ("intelcpu", (Some("Temperature"), Some("CPU Package"))) => Some((1, "package")),
            ("amdcpu", (Some("Temperature"), Some("Core (Tdie)"))) => Some((2, "tdie")),
            ("amdcpu", (Some("Temperature"), Some("Core (Tctl/Tdie)"))) => Some((1, "tctl-tdie")),
            _ => None,
        };
        if let Some((priority, variant)) = temperature_channel
            && (-30.0..=150.0).contains(&n)
            && temp.as_ref().is_none_or(|(old, _)| priority > *old)
            && let Some(value) = selected(sensor, variant, n.round() as i16)
        {
            temp = Some((priority, value));
        }
        let package_power = matches!(
            (kind, metric),
            ("intelcpu", (Some("Power"), Some("CPU Package")))
                | ("amdcpu", (Some("Power"), Some("Package")))
        );
        if watts.is_none() && package_power && (0.0..=2000.0).contains(&n) {
            watts = selected(sensor, "package", n.round() as u16);
        }
    });
    if temp.is_none() && watts.is_none() {
        return "LHM CPU 封装没有可用读数".into();
    }
    let temp = temp.map(|(_, sample)| sample);
    reading.cpu_temp = temp.as_ref().map(|sample| sample.value);
    reading.cpu_watts = watts.as_ref().map(|sample| sample.value);
    reading.cpu_origin = Some(
        ThermalOrigin::new(ThermalProvider::Lhm, format!("{id}:{}", reading.cpu_name))
            .with_channels(
                temp.map(|sample| sample.channel),
                watts.map(|sample| sample.channel),
            ),
    );
    format!("LHM CPU：{id}")
}

fn apply_gpu(tree: &Value, wanted: &str, reading: &mut Reading) -> String {
    let mut stack = vec![tree];
    let mut choices = std::collections::BTreeMap::new();
    while let Some(node) = stack.pop() {
        stack.extend(children(node));
        if let Some(id) = node["HardwareId"].as_str().filter(|s| lhm_id_valid(s))
            && choices.insert(id, node).is_some()
        {
            return "LHM 返回重复显卡 ID".into();
        }
    }
    let id = if !wanted.is_empty() {
        wanted
    } else if choices.len() == 1 {
        *choices.keys().next().expect("one adapter")
    } else if choices.is_empty() {
        return "LHM 未报告可识别的显卡".into();
    } else {
        let ids = choices
            .keys()
            .take(8)
            .copied()
            .collect::<Vec<_>>()
            .join("、");
        return format!("LHM 检测到多张显卡，请填写一个显卡 ID：{ids}");
    };
    let Some(node) = choices.get(id) else {
        return "LHM 未找到指定显卡".into();
    };
    let mut gpu = Gpu {
        name: node["Text"]
            .as_str()
            .unwrap_or(id)
            .chars()
            .filter(|c| !c.is_control())
            .take(100)
            .collect(),
        ..Gpu::default()
    };
    if gpu.name.trim().is_empty() {
        gpu.name = id.to_owned();
    }
    for_sensors(node, id, |sensor| {
        write_raw(reading, id, sensor);
        gpu.add(sensor);
    });
    if gpu.apply(id, reading) {
        format!("LHM GPU：{id}")
    } else {
        "LHM 指定显卡没有可用的读数".into()
    }
}

fn lhm_number(sensor: &Value, metric: &str, min: f64, max: f64) -> Option<f64> {
    (sensor["Type"].as_str()? == metric)
        .then(|| sensor["RawValue"].as_f64())
        .flatten()
        .filter(|v| (min..=max).contains(v))
}

fn psu_input(sensor: &Value) -> Option<f64> {
    // "Total watts"/rail sums can be DC output, not metered PSU input.
    (sensor["Text"].as_str()? == "Total Input Power")
        .then(|| lhm_number(sensor, "Power", 0., 6000.))
        .flatten()
}

fn read_aux(tree: &Value, allow_power: bool, reading: &mut Reading) -> bool {
    let mut hardware = vec![tree];
    let mut groups = Vec::new();
    while let Some(node) = hardware.pop() {
        hardware.extend(children(node));
        if let Some(id) = node["HardwareId"].as_str() {
            groups.push((id, node));
        }
    }
    let psus = groups
        .iter()
        .copied()
        .filter(|(id, _)| id.starts_with("/psu/"));
    let mut ids = psus.clone().map(|(id, _)| id);
    let multiple_psus = ids.next().is_some_and(|first| ids.any(|id| id != first));
    if multiple_psus {
        reading.system_watts = None;
    }
    if multiple_psus || !allow_power {
        // A single input meter isn't a system total. Its raw reading remains useful.
        for (id, node) in psus {
            for_sensors(node, id, |sensor| {
                if psu_input(sensor).is_some() {
                    write_raw(reading, id, sensor);
                }
            });
        }
    } else if reading.system_watts.is_none()
        && let Some((id, node)) = unique(psus)
    {
        let mut meters = Vec::new();
        for_sensors(node, id, |v| meters.extend(psu_input(v)));
        if let Some(w) = unique(meters.into_iter()) {
            reading.system_watts = Some(w.round() as u16);
            reading.raw("LHM 电源实测", id, "电源输入功耗", w, "W");
        }
    }
    if !reading.fans.is_empty() {
        return multiple_psus;
    }

    let mut candidates = std::collections::BTreeMap::new();
    for (id, node) in &groups {
        for_sensors(node, id, |v| {
            if let Some(sensor) = v["SensorId"].as_str().filter(|s| {
                // Full selected ID, including 'lhm:', must fit the core 96-byte limit.
                s.len() + "lhm:".len() <= 96
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"/_-".contains(&c))
            }) && let Some(rpm) = lhm_number(v, "Fan", 0., 65_535.)
                && let Some(label) = v["Text"].as_str().filter(|s| !s.trim().is_empty())
            {
                candidates
                    .entry(sensor)
                    .and_modify(|item| *item = None)
                    .or_insert(Some((*id, *node, label, rpm)));
            }
        });
    }
    for (sensor, entry) in candidates
        .into_iter()
        .filter_map(|(id, v)| v.map(|v| (id, v)))
        .take(16)
    {
        let (id, node, label, rpm) = entry;
        let mut matching_fans = 0;
        let mut pwm = Vec::new();
        let mut temp = Vec::new();
        let explicit_temp = format!("{label} Temperature");
        for_sensors(node, id, |v| {
            let name = v["Text"].as_str();
            if name == Some(label) {
                matching_fans += usize::from(lhm_number(v, "Fan", 0., 65_535.).is_some());
                pwm.extend(lhm_number(v, "Control", 0., 100.));
            }
            if name == Some(explicit_temp.as_str()) {
                temp.extend(lhm_number(v, "Temperature", -30., 150.));
            }
        });
        let sensor_id = format!("lhm:{sensor}");
        let device = node["Text"]
            .as_str()
            .filter(|label| !label.trim().is_empty())
            .unwrap_or(id);
        reading.fans.push(FanReading {
            label: fan_label("LHM", device, label, &sensor_id),
            id: sensor_id,
            rpm: Some(rpm.round() as u32),
            duty_pct: (matching_fans == 1)
                .then(|| unique(pwm.into_iter()))
                .flatten()
                .map(|n| n.round() as u8),
            temperature_c: (matching_fans == 1)
                .then(|| unique(temp.into_iter()))
                .flatten()
                .map(|n| n.round() as i16),
        });
    }
    multiple_psus
}

fn temperature_fallback_needed(reading: &Reading, allow_gpu: bool) -> (bool, bool) {
    (needs_cpu(reading), allow_gpu && needs_gpu(reading))
}

pub(crate) fn apply_body_with_sources(
    body: &[u8],
    wanted: &str,
    allow_gpu: bool,
    allow_power: bool,
    reading: &mut Reading,
) -> String {
    reading.lhm_issue = None;
    let (cpu_needed, gpu_needed) = temperature_fallback_needed(reading, allow_gpu);
    if body.len() > BODY_LIMIT {
        reading.lhm_issue = (cpu_needed || gpu_needed).then_some(LhmIssue::ResponseUnusable);
        return "LHM 响应过大".into();
    }
    let Ok(tree) = serde_json::from_slice::<Value>(body) else {
        reading.lhm_issue = (cpu_needed || gpu_needed).then_some(LhmIssue::ResponseUnusable);
        return "LHM JSON 无效".into();
    };
    let power = if read_aux(&tree, allow_power, reading) {
        MULTI_PSU_NOTE
    } else {
        ""
    };
    let cpu = if needs_cpu(reading) {
        apply_cpu(&tree, reading)
    } else {
        "CPU 保留高优先级来源".into()
    };
    let gpu = if !allow_gpu {
        "GPU 归属不明确，未切换到 LHM".into()
    } else if needs_gpu(reading) {
        apply_gpu(&tree, wanted, reading)
    } else {
        "GPU 保留高优先级来源".into()
    };
    if (cpu_needed && reading.cpu_temp.is_none()) || (gpu_needed && reading.gpu_temp.is_none()) {
        reading.lhm_issue = Some(if tree["Children"].is_array() {
            LhmIssue::NoUsableTemperature
        } else {
            LhmIssue::ResponseUnusable
        });
    }
    format!("{cpu}；{gpu}{power}")
}

#[cfg(test)]
fn apply_body(body: &[u8], wanted: &str, reading: &mut Reading) -> String {
    apply_body_with_sources(body, wanted, true, true, reading)
}

pub fn fetch_into(
    port: u16,
    wanted: &str,
    allow_gpu: bool,
    allow_power: bool,
    reading: &mut Reading,
) -> String {
    reading.lhm_issue = None;
    if !needs_cpu(reading)
        && (((!allow_power || reading.system_watts.is_some()) && !reading.fans.is_empty())
            || port == 0)
    {
        if !allow_gpu {
            return "CPU 保留高优先级来源；GPU 归属不明确，未切换到 LHM".into();
        }
        if !needs_gpu(reading) {
            return "已有更高优先级的 CPU 和 GPU 数据".into();
        }
    }
    match fetch(port) {
        Ok(body) => apply_body_with_sources(&body, wanted, allow_gpu, allow_power, reading),
        Err(e) => {
            let (cpu_needed, gpu_needed) = temperature_fallback_needed(reading, allow_gpu);
            if port != 0 && (cpu_needed || gpu_needed) {
                reading.lhm_issue = guidance_for_fetch(&e);
            }
            format!("LHM 本机读取失败：{e}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{io::BufRead, net::TcpListener, thread};

    #[test]
    fn lhm_issue_distinguishes_connect_response_and_unconfirmed_io_without_probing() {
        let refused = unavailable(io::Error::new(io::ErrorKind::ConnectionRefused, "fixture"));
        assert_eq!(guidance_for_fetch(&refused), Some(LhmIssue::ConnectFailed));
        assert_eq!(
            guidance_for_fetch(&invalid("fixture")),
            Some(LhmIssue::ResponseUnusable)
        );
        assert_eq!(
            guidance_for_fetch(&io::Error::other(refused.to_string())),
            None
        );
        assert_eq!(
            guidance_for_fetch(&io::Error::new(io::ErrorKind::TimedOut, "fixture")),
            None
        );
        let mut disabled = Reading {
            lhm_issue: Some(LhmIssue::ConnectFailed),
            ..Reading::default()
        };
        fetch_into(0, "", true, false, &mut disabled);
        assert_eq!(
            disabled.lhm_issue, None,
            "a disabled fallback is not a connection failure"
        );
    }

    #[test]
    fn lhm_issue_is_scoped_to_an_attempted_missing_temperature_and_never_contains_provider_data() {
        let mut reading = Reading::default();
        for bytes in [
            b"not json".as_slice(),
            br#"{"unrelated":"data"}"#.as_slice(),
        ] {
            apply_body_with_sources(bytes, "", true, true, &mut reading);
            assert_eq!(reading.lhm_issue, Some(LhmIssue::ResponseUnusable));
        }
        apply_body_with_sources(br#"{"Children":[]}"#, "", true, true, &mut reading);
        assert_eq!(reading.lhm_issue, Some(LhmIssue::NoUsableTemperature));
        assert!(
            serde_json::to_value(&reading)
                .unwrap()
                .get("lhm_issue")
                .is_none()
        );
        assert!(reading.for_status().lhm_issue.is_none());
        apply_body_with_sources(&fixture(), "/gpu-amd/0", true, true, &mut reading);
        assert_eq!((reading.cpu_temp, reading.gpu_temp), (Some(61), Some(63)));
        assert_eq!(reading.lhm_issue, None);

        let mut pinned = Reading {
            cpu_watts: Some(12),
            ..Reading::default()
        };
        // LHM must not supply anything for the explicitly excluded GPU,
        // nor mix CPU package temperature into a higher-priority CPU source.
        apply_body_with_sources(br#"{"Children":[]}"#, "", false, true, &mut pinned);
        assert_eq!(pinned.lhm_issue, None);
        assert_eq!((pinned.cpu_temp, pinned.gpu_temp), (None, None));
    }

    fn sensor(id: &str, kind: &str, label: &str, value: Value) -> Value {
        json!({"SensorId":id,"Type":kind,"Text":label,"RawValue":value})
    }

    fn fixture() -> Vec<u8> {
        serde_json::to_vec(&json!({"Children":[
            {"HardwareId":"/amdcpu/0","Children":[{"Children":[
                sensor("/amdcpu/01/temperature/0","Temperature","Core (Tdie)",json!(100.0)),
                sensor("/amdcpu/0/temperature/2","Temperature","Core (Tctl/Tdie)",json!(68.0)),
                sensor("/amdcpu/0/temperature/0","Temperature","Core (Tdie)",json!(61.0)),
                sensor("/amdcpu/0/power/0","Power","Package",json!(82.0)),
                sensor("/amdcpu/0/power/1","Power","CPU Core",json!(31.0))
            ]}]},
            {"HardwareId":"/gpu-amd/0","Text":"AMD fixture","Children":[{"Children":[
                sensor("/gpu-amd/0/load/0", "Load", "GPU Core", json!(52.0)),
                sensor("/gpu-amd/0/temperature/0", "Temperature", "GPU Core", json!(63.0)),
                sensor("/gpu-amd/0/clock/0", "Clock", "GPU Core", json!(1712.0)),
                sensor("/gpu-amd/0/power/0", "Power", "GPU Package", json!(110.0)),
                sensor("/gpu-amd/0/power/1", "Power", "GPU Board Power", json!(148.0)),
                sensor("/gpu-amd/0/data/0", "Data", "GPU Memory Used", json!(3u64 << 30)),
                sensor("/gpu-amd/0/data/2", "Data", "GPU Memory Total", json!(12u64 << 30)),
                sensor("/gpu-amd/01/load/0", "Load", "GPU Core", json!(100.0))
            ]}]},
            {"HardwareId":"/gpu-nvidia/0","Text":"NVIDIA fixture","Children":[
                sensor("/gpu-nvidia/0/load/0", "Load", "GPU Core", json!(16.0)),
                sensor("/gpu-nvidia/0/temperature/0", "Temperature", "GPU Core", Value::Null),
                sensor("/gpu-nvidia/0/data/0", "Data", "GPU Memory Used", json!(10u64 << 30)),
                sensor("/gpu-nvidia/0/data/2", "Data", "GPU Memory Total", json!(8u64 << 30))
            ]}
        ]}))
        .unwrap()
    }

    #[test]
    fn actual_lhm_fallbacks_carry_selected_identity_and_reset_only_that_extremum() {
        use crate::sensor_extrema::RunExtrema;
        use vk_core::{config::Sensors, monitor::SensorBound};
        let mut run = RunExtrema::default();
        let settings = Sensors::default();
        let fixture = |tdie, board, watts| {
            json!({"Children":[
                {"HardwareId":"/amdcpu/0","Children":[
                    sensor("/amdcpu/0/temperature/2","Temperature","Core (Tctl/Tdie)",json!(68.0)),
                    sensor("/amdcpu/0/temperature/0","Temperature","Core (Tdie)",tdie),
                    sensor("/amdcpu/0/power/0","Power","Package",watts)
                ]},
                {"HardwareId":"/gpu-amd/0","Text":"one unchanged adapter","Children":[
                    sensor("/gpu-amd/0/temperature/0","Temperature","GPU Core",json!(61)),
                    sensor("/gpu-amd/0/power/0","Power","GPU Package",json!(90)),
                    sensor("/gpu-amd/0/power/1","Power","GPU Board Power",board)
                ]}
            ]})
        };
        let mut sample = |tree: Value| {
            let mut r = Reading::default();
            let body = serde_json::to_vec(&tree).unwrap();
            apply_body(&body, "/gpu-amd/0", &mut r);
            run.observe(&r, &settings);
            (r, run.snapshot())
        };
        let (first, _) = sample(fixture(json!(56), json!(190), json!(52)));
        let (next, ranges) = sample(fixture(Value::Null, Value::Null, json!(70)));
        assert_eq!(
            first.cpu_origin.as_ref().unwrap().device,
            next.cpu_origin.as_ref().unwrap().device
        );
        assert_eq!(
            next.cpu_origin.as_ref().unwrap().temperature,
            Some(ThermalChannel::Lhm {
                sensor_id: "/amdcpu/0/temperature/2".into(),
                kind: "tctl-tdie",
            })
        );
        assert_eq!(
            next.gpu_origin.as_ref().unwrap().power,
            Some(ThermalChannel::Lhm {
                sensor_id: "/gpu-amd/0/power/0".into(),
                kind: "package",
            })
        );
        assert_eq!(ranges.cpu_temp, Some(SensorBound { min: 68, max: 68 }));
        assert_eq!(ranges.cpu_watts, Some(SensorBound { min: 52, max: 70 }));
        assert_eq!(ranges.gpu_watts, Some(SensorBound { min: 90, max: 90 }));
        assert_eq!(ranges.gpu_temp, Some(SensorBound { min: 61, max: 61 }));
    }

    #[test]
    fn selected_fan_is_read_only_and_only_direct_power_is_used() {
        let tree = json!({"Children": [
            {"HardwareId":"/cooler/a/0","Children":[
                sensor("/cooler/a/0/fan/0", "Fan", "Fan #1", json!(1234)),
                sensor("/cooler/a/0/control/0", "Control", "Fan #1", json!(52)),
                sensor("/cooler/a/0/temp/0", "Temperature", "Board temp", json!(88)),
                sensor("/cooler/a/0/temp/1", "Temperature", "Fan #1 Temperature", json!(42))
            ]},
            {"HardwareId":"/cooler/a/1","Children":[
                sensor("/cooler/a/1/control/0", "Control", "Fan #1", json!(99))
            ]},
            {"HardwareId":"/psu/corsair/0","Children":[
                sensor("/psu/corsair/0/power/0", "Power", "Total Output", json!(350)),
                sensor("/psu/corsair/0/power/1", "Power", "Total Input Power", json!(145.5))
            ]}
        ]});
        let mut reading = Reading::default();
        apply_body_with_sources(
            &serde_json::to_vec(&tree).unwrap(),
            "",
            true,
            true,
            &mut reading,
        );
        assert_eq!(reading.fans.len(), 1);
        let fan = &reading.fans[0];
        assert_eq!(fan.id, "lhm:/cooler/a/0/fan/0");
        assert_eq!(
            (fan.rpm, fan.duty_pct, fan.temperature_c),
            (Some(1234), Some(52), Some(42))
        );
        assert_eq!(reading.system_watts, Some(146));

        let without_direct = json!({"HardwareId":"/psu/corsair/0","Children":[
            sensor("/psu/corsair/0/power/0", "Power", "Total Output", json!(350)),
            sensor("/psu/corsair/0/power/1", "Power", "Total watts", json!(145.5))
        ]});
        let mut reading = Reading {
            cpu_watts: Some(80),
            gpu_watts: Some(145),
            ..Reading::default()
        };
        read_aux(&without_direct, true, &mut reading);
        assert!(reading.system_watts.is_none());
    }

    #[test]
    fn repeated_psu_id_is_not_evidence_of_a_second_unit() {
        let tree = json!({"Children":[
            {"HardwareId":"/psu/example/0"},
            {"HardwareId":"/psu/example/0"}
        ]});
        let mut reading = Reading {
            system_watts: Some(130),
            ..Reading::default()
        };
        let status = apply_body(&serde_json::to_vec(&tree).unwrap(), "", &mut reading);
        assert!(!status.contains(MULTI_PSU_NOTE));
        assert_eq!(reading.system_watts, Some(130));
    }

    #[test]
    fn fan_ids_fit_saved_configuration_and_same_names_stay_distinct() {
        let tail = "/fan/0";
        let at_limit = format!("/{}{}", "x".repeat(91 - tail.len()), tail);
        let above_limit = format!("/y{}", &at_limit[1..]);
        assert_eq!(at_limit.len(), 92);
        let device_a = at_limit.strip_suffix(tail).unwrap();
        let device_b = above_limit.strip_suffix(tail).unwrap();
        let tree = json!({"Children":[
            {"HardwareId":device_a,"Text":"Duplicate mainboard","Children":[
                sensor(&at_limit, "Fan", "Fan #1", json!(42))
            ]},
            {"HardwareId":device_b,"Text":"Duplicate mainboard","Children":[
                sensor(&above_limit, "Fan", "Fan #1", json!(55))
            ]},
            {"HardwareId":"/board/2","Text":"Duplicate mainboard","Children":[
                sensor("/board/2/fan/0", "Fan", "Fan #1", json!(61))
            ]}
        ]});
        let mut r = Reading::default();
        read_aux(&tree, true, &mut r);
        assert_eq!(r.fans.len(), 2);
        assert!(r.fans.iter().any(|fan| fan.id.len() == 96));
        assert!(r.fans.iter().all(|fan| fan.id.len() <= 96
            && fan.label.chars().count() <= 60
            && fan.label.contains("LHM")
            && fan.label.contains("Fan #1")));
        assert_ne!(r.fans[0].label, r.fans[1].label);
        let preferred = FanReading {
            id: "hwinfo:one".into(),
            ..Default::default()
        };
        r.fans = vec![preferred.clone()];
        read_aux(&tree, true, &mut r);
        assert_eq!(
            r.fans,
            vec![preferred],
            "do not silently replace the higher-priority list"
        );
    }

    #[test]
    fn ambiguous_gpu_cannot_be_replaced_by_lhm_while_cpu_can_be_sampled() {
        let mut r = Reading::default();
        let status = apply_body_with_sources(&fixture(), "/gpu-amd/0", false, true, &mut r);
        assert!(status.contains("GPU 归属不明确"));
        assert!(r.gpu_name.is_empty());
        assert_eq!(r.cpu_temp, Some(61));
    }

    #[test]
    fn selects_one_exact_adapter_without_filling_gaps_from_another() {
        let body = fixture();
        let mut r = Reading::default();
        assert!(apply_body(&body, "", &mut r).contains("多张显卡"));
        assert!(r.gpu_name.is_empty());
        assert!(apply_body(&body, "/gpu-amd/0", &mut r).contains("LHM GPU"));
        assert_eq!(
            (r.gpu_pct, r.gpu_temp, r.gpu_watts),
            (Some(52), Some(63), Some(148))
        );
        assert_eq!((r.vram_used, r.vram_total), (Some(3 << 30), Some(12 << 30)));
        assert_eq!(r.gpu_mhz, Some(1712));
        let mut r = Reading::default();
        assert!(apply_body(&body, "/gpu-nvidia/0", &mut r).contains("LHM GPU"));
        assert_eq!((r.gpu_pct, r.gpu_temp, r.gpu_watts), (Some(16), None, None));
        assert_eq!((r.vram_used, r.vram_total), (None, Some(8 << 30)));
    }

    #[test]
    fn cpu_and_gpu_fallbacks_are_independent_and_never_mix_cpu_packages() {
        let mut r = Reading {
            gpu_name: "NVIDIA native".into(),
            gpu_temp: Some(50),
            ..Default::default()
        };
        assert!(apply_body(&fixture(), "/gpu-amd/0", &mut r).contains("LHM CPU"));
        assert_eq!(
            (r.cpu_temp, r.cpu_watts, r.gpu_temp),
            (Some(61), Some(82), Some(50))
        );
        let intel = json!({"HardwareId":"/intelcpu/0", "Children":[
            sensor("/intelcpu/0/temperature/4","Temperature","CPU Package",json!(53.0)),
            sensor("/intelcpu/0/power/0","Power","CPU Package",json!(80.0)),
            sensor("/intelcpu/0/power/1","Power","CPU Cores",json!(140.0))
        ]});
        r = Reading {
            cpu_temp: Some(42),
            ..Default::default()
        };
        let bytes = serde_json::to_vec(&intel).unwrap();
        assert!(apply_body(&bytes, "", &mut r).contains("CPU 保留"));
        assert_eq!((r.cpu_temp, r.cpu_watts), (Some(42), None));
        r = Reading::default();
        assert!(apply_body(&bytes, "", &mut r).contains("LHM CPU：/intelcpu/0"));
        assert_eq!((r.cpu_temp, r.cpu_watts), (Some(53), Some(80)));
        r = Reading::default();
        let dual = json!({"Children":[intel, {"HardwareId":"/intelcpu/1"}]});
        assert!(apply_body(&serde_json::to_vec(&dual).unwrap(), "", &mut r).contains("多个 CPU"));
        assert_eq!((r.cpu_temp, r.cpu_watts), (None, None));
    }

    #[test]
    fn accepts_only_one_bounded_uncompressed_200_body() {
        assert_eq!(
            content_length(b"HTTP/1.1 200 OK\r\ncontent-length: 13").unwrap(),
            13
        );
        for invalid in [
            "HTTP/1.1 302 Found\r\nContent-Length: 2",
            "HTTP/1.1 200 OK\r\nContent-Length: 524289",
            "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nContent-Length: 3",
            "HTTP/1.1 200 OK\r\nContent-Length: 9\r\nContent-Encoding: gzip",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked",
            "HTTP/1.1 200 OK\r\nContent-Length: +3",
        ] {
            assert!(content_length(invalid.as_bytes()).is_err(), "{invalid}");
        }
    }

    #[test]
    fn fetches_from_ephemeral_loopback_and_keeps_higher_priority_source() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut stream, peer) = listener.accept().unwrap();
            assert!(peer.ip().is_loopback());
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = String::new();
            let mut reader = io::BufReader::new(&mut stream);
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                request.push_str(&line);
            }
            assert!(request.starts_with("GET /data.json HTTP/1.1\r\n"));
            assert!(request.contains("Accept-Encoding: identity\r\n"));
            let body = fixture();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(&body).unwrap();
        });
        let mut reading = Reading::default();
        assert!(fetch_into(port, "/gpu-amd/0", true, true, &mut reading).contains("LHM GPU"));
        assert_eq!(reading.gpu_temp, Some(63));
        assert_eq!((reading.cpu_temp, reading.cpu_watts), (Some(61), Some(82)));
        server.join().unwrap();
        assert!(fetch_into(0, "/gpu-nvidia/0", true, true, &mut reading).contains("更高优先级"));
        assert_eq!(reading.gpu_name, "AMD fixture");
        assert_eq!(reading.gpu_temp, Some(63));
    }

    #[test]
    fn slow_partial_body_fails_closed_with_a_deadline() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 40\r\n\r\n{")
                .unwrap();
            thread::sleep(Duration::from_millis(600));
        });
        let started = Instant::now();
        let result = fetch(port);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(result.is_err());
        server.join().unwrap();
    }
}
