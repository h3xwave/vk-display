use crate::{
    HEIGHT, WIDTH,
    config::{
        Background, BackgroundGradient, Card, CardStyle, Config, Effect, Metric, WallpaperFit,
        layout,
    },
};
use cosmic_text::{
    Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Weight, Wrap,
};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};
mod clock;
mod instruments;
mod live_banner;
mod music;
#[cfg(test)]
mod reference_baseline;
mod temperature_warning;
pub mod template;
mod text_font;
mod text_numbers;
pub use clock::ClockDate;
pub use music::MusicProgress;
pub use text_font::TextFont;
use tiny_skia::{Paint, Pixmap, Rect, Transform};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Music {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    #[serde(skip)]
    pub cover: Vec<u8>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NvmlAdapter {
    pub uuid: String,
    pub name: String,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SensorRow {
    pub source: String,
    pub group: String,
    pub name: String,
    pub value: String,
    pub unit: String,
}
/// Read-only telemetry for a single identified fan. Missing channels are None.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FanReading {
    pub id: String,
    pub label: String,
    pub rpm: Option<u32>,
    pub duty_pct: Option<u8>,
    pub temperature_c: Option<i16>,
}
impl FanReading {
    pub const MAX_CHANNELS: usize = 16;

    pub fn duty_percent(&self) -> Option<u8> {
        self.duty_pct.filter(|percent| *percent <= 100)
    }

    fn valid_id(&self) -> bool {
        !self.id.is_empty() && self.id.len() <= 96 && !self.id.chars().any(char::is_control)
    }

    fn for_status(&self) -> Self {
        Self {
            label: self
                .label
                .chars()
                .filter(|c| !c.is_control())
                .take(60)
                .collect(),
            duty_pct: self.duty_percent(),
            ..self.clone()
        }
    }
}

/// Provenance of timestamped HWiNFO channels in this reading only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HwinfoAlertSample {
    /// Provider timestamp, not the daemon poll time. Used to detect repeated snapshots.
    pub epoch_secs: u64,
    /// Age at the HWiNFO read, before IPC transport.
    pub age_secs: u8,
    /// Exact (sensor ID, reading ID) of the normalized temperature, when from HWiNFO.
    pub cpu_temp_id: Option<(u64, u32)>,
    pub gpu_temp_id: Option<(u64, u32)>,
}

/// Bounds observed in the daemon's current run, not the OS boot session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SensorBound {
    pub min: i32,
    pub max: i32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SensorExtrema {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_temp: Option<SensorBound>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_watts: Option<SensorBound>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_temp: Option<SensorBound>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_watts: Option<SensorBound>,
}

/// The selected device's identity stays in the acquisition pipeline, never in status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThermalProvider {
    Demo,
    Hwinfo,
    Lhm,
    Nvml,
    Adlx,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThermalChannel {
    /// The provider has a single known endpoint for this metric on the selected device.
    Fixed,
    Hwinfo {
        sensor: u64,
        reading: u32,
        kind: &'static str,
    },
    Lhm {
        sensor_id: String,
        kind: &'static str,
    },
    AdlxBoardPower,
    AdlxChipPower,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThermalOrigin {
    pub provider: ThermalProvider,
    pub device: String,
    pub temperature: Option<ThermalChannel>,
    pub power: Option<ThermalChannel>,
}

impl ThermalOrigin {
    pub fn new(provider: ThermalProvider, device: impl Into<String>) -> Self {
        Self {
            provider,
            device: device.into(),
            temperature: None,
            power: None,
        }
    }

    pub fn with_channels(
        mut self,
        temperature: Option<ThermalChannel>,
        power: Option<ThermalChannel>,
    ) -> Self {
        self.temperature = temperature;
        self.power = power;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertTemperatures {
    pub cpu: Option<i16>,
    pub gpu: Option<i16>,
}

/// Proven HWiNFO input conditions, without error text or sample timestamps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HwinfoIssue {
    MappingUnavailable,
    SampleExpired,
    TimestampAhead,
    #[serde(other)]
    Unknown,
}

/// Proven outcomes of the existing, optional localhost LHM fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LhmIssue {
    ConnectFailed,
    ResponseUnusable,
    NoUsableTemperature,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    pub cpu_name: String,
    pub cpu_pct: Option<u8>,
    pub cpu_temp: Option<i16>,
    pub cpu_watts: Option<u16>,
    pub gpu_name: String,
    pub gpu_pct: Option<u8>,
    pub gpu_temp: Option<i16>,
    pub gpu_watts: Option<u16>,
    pub vram_used: Option<u64>,
    pub vram_total: Option<u64>,
    pub ram_used: Option<u64>,
    pub ram_total: Option<u64>,
    pub up: Option<u64>,
    pub down: Option<u64>,
    /// Aggregate physical-disk throughput, independently missing per direction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_read_bps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_write_bps: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disk_volumes: Vec<crate::disk_capacity::DiskVolume>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fans: Vec<FanReading>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hwinfo_alert: Option<HwinfoAlertSample>,
    /// Display calibration or smoothing must not change the basis of safety alerts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alert_raw_temperatures: Option<AlertTemperatures>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_sensor_extrema: Option<SensorExtrema>,
    #[serde(skip)]
    pub cpu_origin: Option<ThermalOrigin>,
    #[serde(skip)]
    pub gpu_origin: Option<ThermalOrigin>,
    /// Private baseline for reapplying display-only transforms to the current sample.
    #[serde(skip)]
    pub calibration_input: Option<crate::calibration::Input>,
    /// Only approved active text fields; never serialized or copied to Status.
    #[serde(skip)]
    pub local_json: crate::local_json::Values,
    /// Ephemeral values for bound output text cards, never sent in status.
    #[serde(skip)]
    pub local_number: Option<crate::local_number::Value>,
    #[serde(skip)]
    pub local_number_pair: Option<crate::local_number::Pair>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_watts: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_cores: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_mhz: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_mhz: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_clock_mhz: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_kind: Option<String>,
    pub music: Option<Music>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub music_progress: Option<MusicProgress>,
    pub hwinfo: String,
    /// Internal acquisition result; only the local Studio State can carry it.
    #[serde(skip)]
    pub hwinfo_issue: Option<HwinfoIssue>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lhm: String,
    /// Acquisition-only outcome; local Studio State carries a fixed category.
    #[serde(skip)]
    pub lhm_issue: Option<LhmIssue>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub adlx: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub nvml: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nvml_adapters: Vec<NvmlAdapter>,
    pub media: String,
    #[serde(skip)]
    pub clock: Option<(u8, u8, u8)>,
    #[serde(skip)]
    pub trends: [std::collections::VecDeque<Option<f32>>; 4],
    #[serde(skip)]
    pub network_up_trend: std::collections::VecDeque<Option<f32>>,
    #[serde(skip)]
    pub sensor_rows: Vec<SensorRow>,
    #[serde(skip)]
    pub clock_date: Option<ClockDate>,
}
impl Reading {
    pub fn disk_volume(&self, letter: Option<char>) -> Option<&crate::disk_capacity::DiskVolume> {
        letter.map_or_else(
            || self.disk_volumes.first(),
            |letter| {
                self.disk_volumes
                    .iter()
                    .find(|volume| volume.letter == letter)
            },
        )
    }

    pub fn machine_disk_io_label(&self) -> String {
        crate::disk_capacity::machine_io_label(self.disk_read_bps, self.disk_write_bps)
    }

    /// Copy only the fields sent in the IPC status. The renderer keeps the
    /// cover pixels, trends and raw sensor rows in the original sample.
    pub fn for_status(&self) -> Self {
        Self {
            cpu_name: self.cpu_name.clone(),
            cpu_pct: self.cpu_pct,
            cpu_temp: self.cpu_temp,
            cpu_watts: self.cpu_watts,
            gpu_name: self.gpu_name.clone(),
            gpu_pct: self.gpu_pct,
            gpu_temp: self.gpu_temp,
            gpu_watts: self.gpu_watts,
            vram_used: self.vram_used,
            vram_total: self.vram_total,
            ram_used: self.ram_used,
            ram_total: self.ram_total,
            up: self.up,
            down: self.down,
            disk_read_bps: self.disk_read_bps,
            disk_write_bps: self.disk_write_bps,
            disk_volumes: self.disk_volumes.clone(),
            fans: self.fan_channels().map(FanReading::for_status).collect(),
            hwinfo_alert: self.hwinfo_alert,
            alert_raw_temperatures: self.alert_raw_temperatures,
            run_sensor_extrema: self.run_sensor_extrema,
            cpu_origin: None,
            gpu_origin: None,
            calibration_input: None,
            local_json: Default::default(),
            local_number: None,
            local_number_pair: None,
            system_watts: self.system_watts,
            cpu_cores: self.cpu_cores,
            cpu_mhz: self.cpu_mhz,
            gpu_mhz: self.gpu_mhz,
            memory_clock_mhz: self.memory_clock_mhz,
            memory_kind: self.memory_kind.clone(),
            music: self.music.as_ref().map(|music| Music {
                title: music.title.clone(),
                artist: music.artist.clone(),
                playing: music.playing,
                cover: Vec::new(),
            }),
            music_progress: self.track_progress(),
            hwinfo: self.hwinfo.clone(),
            hwinfo_issue: None,
            lhm: self.lhm.clone(),
            lhm_issue: None,
            adlx: self.adlx.clone(),
            nvml: self.nvml.clone(),
            nvml_adapters: self.nvml_adapters.clone(),
            media: self.media.clone(),
            clock: None,
            trends: Default::default(),
            network_up_trend: Default::default(),
            sensor_rows: Vec::new(),
            clock_date: None,
        }
    }

    fn fan_channels(&self) -> impl Iterator<Item = &FanReading> {
        self.fans
            .iter()
            .filter(|f| f.valid_id())
            .take(FanReading::MAX_CHANNELS)
    }

    pub fn selected_fan(&self, id: Option<&str>) -> Option<&FanReading> {
        let mut matches = self
            .fan_channels()
            .filter(|f| id.is_none_or(|id| f.id == id));
        let fan = matches.next()?;
        matches.next().is_none().then_some(fan)
    }

    /// Resolve exactly the role assigned to an existing fan channel on this page.
    pub(crate) fn fan_for_role(
        &self,
        cards: &[crate::config::Card],
        role: crate::config::FanRole,
    ) -> Option<&FanReading> {
        let mut ids = cards
            .iter()
            .filter(|card| card.fan_role() == Some(role))
            .filter_map(|card| card.instrument.as_ref()?.fan_id.as_deref());
        let id = ids.next()?;
        if ids.any(|other| other != id) {
            return None;
        }
        self.selected_fan(Some(id))
    }

    fn sole_fan(&self) -> Option<&FanReading> {
        self.selected_fan(None)
    }

    pub fn raw(
        &mut self,
        source: &str,
        group: &str,
        name: &str,
        value: impl std::fmt::Display,
        unit: &str,
    ) {
        let clean = |s: &str, n| s.chars().filter(|c| !c.is_control()).take(n).collect();
        self.sensor_rows.push(SensorRow {
            source: clean(source, 32),
            group: clean(group, 58),
            name: clean(name, 58),
            value: clean(&value.to_string(), 48),
            unit: clean(unit, 16),
        });
    }
}
pub trait SensorProvider {
    fn sample(&mut self) -> Reading;
}
fn bytes_to_gb(b: u64) -> f64 {
    b as f64 / 1_073_741_824.0
}
fn bytes_label(u: Option<u64>, t: Option<u64>) -> String {
    match (u, t) {
        (Some(u), Some(t)) => format!("{:.1} / {:.1} GiB", bytes_to_gb(u), bytes_to_gb(t)),
        _ => "--".into(),
    }
}
fn optional<T: std::fmt::Display>(v: Option<T>, unit: &str) -> String {
    v.map_or_else(|| "--".into(), |x| format!("{x}{unit}"))
}
fn stats(t: Option<i16>, w: Option<u16>) -> String {
    format!("{}  ·  {}", optional(t, " °C"), optional(w, " W"))
}
fn ratio(a: Option<u64>, b: Option<u64>) -> Option<u8> {
    a.zip(b)
        .filter(|(_, b)| *b != 0)
        .map(|(a, b)| ((a as f64 / b as f64 * 100.).round().clamp(0., 100.)) as u8)
}
/// Formats a sampled bytes-per-second rate in the live network card's units.
pub fn network_rate_label(x: Option<u64>) -> String {
    x.map_or_else(
        || "--".into(),
        |n| {
            if n >= 1_048_576 {
                format!("{:.1} MiB/s", n as f64 / 1_048_576.)
            } else {
                format!("{:.0} KiB/s", n as f64 / 1024.)
            }
        },
    )
}
fn value(m: Metric, r: &Reading) -> (String, String, Option<u8>) {
    match m {
        Metric::Fan => {
            let fan = r.sole_fan();
            (
                optional(fan.and_then(|f| f.rpm), " RPM"),
                optional(fan.and_then(FanReading::duty_percent), "% PWM"),
                fan.and_then(FanReading::duty_percent),
            )
        }
        Metric::SystemPower => (optional(r.system_watts, " W"), "整机功耗".into(), None),
        Metric::Image | Metric::Spectrum => Default::default(),
        Metric::Cpu => (
            optional(r.cpu_pct, "%"),
            format!("{}  |  {}", r.cpu_name, stats(r.cpu_temp, r.cpu_watts)),
            r.cpu_pct,
        ),
        Metric::Gpu => (
            optional(r.gpu_pct, "%"),
            format!(
                "{}  |  {}  |  {}",
                if r.gpu_name.is_empty() {
                    "--"
                } else {
                    &r.gpu_name
                },
                stats(r.gpu_temp, r.gpu_watts),
                bytes_label(r.vram_used, r.vram_total)
            ),
            r.gpu_pct,
        ),
        Metric::Memory => (
            bytes_label(r.ram_used, r.ram_total),
            optional(ratio(r.ram_used, r.ram_total), "%"),
            ratio(r.ram_used, r.ram_total),
        ),
        Metric::Network => (
            format!("↓ {}", network_rate_label(r.down)),
            format!("↑ {}", network_rate_label(r.up)),
            None,
        ),
        Metric::Disk => disk_value(None, r),
        // A text card has no standalone sensor. Its template needs the full card.
        Metric::Text => Default::default(),
        Metric::Clock => (
            r.clock.map_or_else(
                || "--:--:--".into(),
                |(h, m, s)| format!("{h:02}:{m:02}:{s:02}"),
            ),
            clock::TIME_DETAIL.into(),
            None,
        ),
        Metric::Music => r.music.as_ref().map_or_else(
            || ("无正在播放的音乐".into(), "--".into(), None),
            |m| {
                (
                    m.title.clone(),
                    format!(
                        "{}  ·  {}",
                        m.artist,
                        if m.playing { "播放中" } else { "已暂停" }
                    ),
                    None,
                )
            },
        ),
    }
}

fn disk_value(letter: Option<char>, r: &Reading) -> (String, String, Option<u8>) {
    let space = r.disk_volume(letter).and_then(|volume| volume.space);
    let detail = r.machine_disk_io_label();
    let Some(space) = space else {
        return ("--".into(), detail, None);
    };
    (
        format!(
            "{:.1}/{:.1} GiB",
            bytes_to_gb(space.available_bytes),
            bytes_to_gb(space.total_bytes)
        ),
        detail,
        ratio(
            Some(space.total_bytes.saturating_sub(space.available_bytes)),
            Some(space.total_bytes),
        ),
    )
}

pub fn trend_slot(metric: Metric) -> Option<usize> {
    match metric {
        Metric::Cpu => Some(0),
        Metric::Gpu => Some(1),
        Metric::Memory => Some(2),
        Metric::Network => Some(3),
        _ => None,
    }
}
pub fn append_trends(next: &mut Reading, old: &Reading) {
    // Histories are bounded. Keep the previous series intact for dirty-frame comparison.
    next.trends.clone_from(&old.trends);
    next.network_up_trend.clone_from(&old.network_up_trend);
    if next.network_up_trend.len() >= 32 {
        next.network_up_trend.pop_front();
    }
    next.network_up_trend.push_back(next.up.map(|n| n as f32));
    let values = [
        next.cpu_pct.map(f32::from),
        next.gpu_pct.map(f32::from),
        ratio(next.ram_used, next.ram_total).map(f32::from),
        next.down.map(|x| x as f32),
    ];
    for (series, value) in next.trends.iter_mut().zip(values) {
        if series.len() == 32 {
            series.pop_front();
        }
        series.push_back(value);
    }
}
#[derive(Clone, Copy)]
enum ChartHistory {
    Single(usize),
    NetworkBoth,
}

fn chart_history(card: &crate::config::Card, tile: Tile) -> Option<ChartHistory> {
    use crate::config::InstrumentShape::{Dial, Ring};

    if let Some(meter) = &card.instrument {
        return (card.metric == Metric::Network
            && !matches!(meter.shape, Dial | Ring)
            && tile.h >= 94)
            .then_some(ChartHistory::NetworkBoth);
    }
    if card.style == CardStyle::Trend && tile.h >= 105 {
        trend_slot(card.metric).map(ChartHistory::Single)
    } else {
        None
    }
}

/// Compare formatted card data instead of provider diagnostics and hidden metrics.
pub fn visible_reading_changed(c: &Config, a: &Reading, b: &Reading) -> bool {
    c.cards.iter().zip(tiles(c)).any(|(card, tile)| {
        if !card.visible {
            return false;
        }
        if card.metric == Metric::Image {
            return card
                .image
                .as_ref()
                .is_some_and(|image| image.selected_alternate(a) != image.selected_alternate(b));
        }
        if temperature_warning::active_border(card, a)
            != temperature_warning::active_border(card, b)
        {
            return true;
        }
        let new_history = match chart_history(card, tile) {
            Some(ChartHistory::Single(slot)) => a.trends[slot] != b.trends[slot],
            Some(ChartHistory::NetworkBoth) => {
                a.trends[3] != b.trends[3] || a.network_up_trend != b.network_up_trend
            }
            None => false,
        };
        if new_history {
            return true;
        }
        let metric = card.metric;
        if metric == Metric::Text {
            return template::expand_page_card(card, &c.cards, a)
                != template::expand_page_card(card, &c.cards, b);
        }
        if metric == Metric::Disk {
            let (a_capacity, a_io, a_usage) = disk_value(card.disk_letter, a);
            let (b_capacity, b_io, b_usage) = disk_value(card.disk_letter, b);
            return a.disk_volume(card.disk_letter).map(|d| d.letter)
                != b.disk_volume(card.disk_letter).map(|d| d.letter)
                || a_capacity != b_capacity
                || card.show_bar && a_usage != b_usage
                || tile.h > 64 && a_io != b_io;
        }
        if metric == Metric::Clock {
            return a.clock != b.clock
                || card.show_details && a.clock.is_some() && a.clock_date != b.clock_date;
        }
        if let Some(instrument) = &card.instrument {
            return instruments::visible_changed(metric, instrument, a, b);
        }
        value(metric, a) != value(metric, b)
            || metric == Metric::Music
                && (a.music.as_ref().map(|m| m.cover.as_slice())
                    != b.music.as_ref().map(|m| m.cover.as_slice())
                    || a.music_bar(card, tile) != b.music_bar(card, tile))
    })
}

/// Whether a configured visible temperature border needs its existing breathing motion.
pub fn has_breathing_temperature_warnings(config: &Config, reading: &Reading) -> bool {
    config.cards.iter().any(|card| {
        card.visible && temperature_warning::hot_rule(card, reading).is_some_and(|r| r.breathe)
    })
}

/// Only a visible card whose active border is configured to breathe needs animation.
pub fn has_breathing_card_warnings(config: &Config, reading: &Reading) -> bool {
    config.cards.iter().any(|card| {
        card.visible
            && temperature_warning::active_border(card, reading).is_some_and(|r| r.breathes())
    })
}

/// The fan icon is animated only when explicitly enabled and measured spinning.
pub fn has_animated_instruments(config: &Config, reading: &Reading) -> bool {
    if !config.cards.iter().any(|card| {
        card.visible
            && card
                .instrument
                .as_ref()
                .is_some_and(|meter| instruments::requests_motion(card, meter, reading))
    }) {
        return false;
    }
    config.cards.iter().zip(tiles(config)).any(|(card, tile)| {
        card.visible
            && card
                .instrument
                .as_ref()
                .is_some_and(|meter| instruments::animates(card, meter, reading, tile))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tile {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}
const TILE_GUTTER: u32 = 12;
const TILE_COLUMN: u32 = (WIDTH as u32 - 4 * TILE_GUTTER) / 3;

pub fn column_guides() -> [u32; 2] {
    [1, 2].map(|i| i * (TILE_COLUMN + TILE_GUTTER) + TILE_GUTTER / 2)
}
pub fn tiles(c: &Config) -> Vec<Tile> {
    card_tiles(&c.cards)
}

/// The logical rectangles used for preview, hit tests and software output.
pub fn card_tiles(cards: &[Card]) -> Vec<Tile> {
    let (entries, rows) = layout(cards);
    let row =
        (HEIGHT as u32 - 52 - u32::from(rows.saturating_sub(1)) * 10) / u32::from(rows.max(1));
    entries
        .into_iter()
        .zip(cards)
        .map(|((y, x, s), card)| {
            if let Some(p) = card.placement.filter(|p| p.valid()) {
                Tile {
                    x: p.x.into(),
                    y: p.y.into(),
                    w: p.width.into(),
                    h: p.height.into(),
                }
            } else {
                Tile {
                    x: TILE_GUTTER + u32::from(x) * (TILE_COLUMN + TILE_GUTTER),
                    y: 39 + u32::from(y) * (row + 10),
                    w: u32::from(s) * TILE_COLUMN + u32::from(s - 1) * TILE_GUTTER,
                    h: row,
                }
            }
        })
        .collect()
}
impl Tile {
    pub fn flipped(self) -> Self {
        Self {
            x: WIDTH as u32 - self.x - self.w,
            y: HEIGHT as u32 - self.y - self.h,
            ..self
        }
    }
}
fn dim_channel(value: u8, dim: u8) -> u8 {
    (u16::from(value) * u16::from(100 - dim) / 100) as u8
}

struct VideoCardPlayback {
    root: PathBuf,
    name: String,
    pixels: Option<image::RgbaImage>,
    requested_at: Option<Duration>,
}

impl VideoCardPlayback {
    fn matches(&self, root: &Path, name: &str) -> bool {
        self.root == root && self.name == name
    }
}

pub struct Renderer {
    frame: Pixmap,
    image_cards: crate::image_card::Cache,
    wallpaper: Option<Pixmap>,
    video: crate::video_wallpaper::Player,
    video_card: Option<VideoCardPlayback>,
    video_card_tick: Option<Duration>,
    wallpaper_source: Option<Vec<u8>>,
    cached: Option<(PathBuf, Background)>,
    wallpaper_dim: Option<u8>,
    gradient: Option<((BackgroundGradient, u8), Pixmap)>,
    font: FontSystem,
    text_font: Option<TextFont>,
    theme_font: Option<(crate::theme_package::ThemeFont, TextFont)>,
    swash: SwashCache,
    small: Buffer,
    medium: Buffer,
    big: Buffer,
    readout_digit_step: [Option<f32>; 3],
    warning_breathing: temperature_warning::Breathing,
    live_banner: Option<crate::live_banner::BannerText>,
    spectrum: Option<crate::spectrum::Bands>,
    pub wallpaper_warning: Option<String>,
}
impl Renderer {
    pub fn new() -> Self {
        Self::with_fonts(FontSystem::new())
    }

    fn with_fonts(mut font: FontSystem) -> Self {
        Self {
            frame: Pixmap::new(WIDTH as u32, HEIGHT as u32).unwrap(),
            image_cards: Default::default(),
            wallpaper: None,
            video: Default::default(),
            video_card: None,
            video_card_tick: None,
            wallpaper_source: None,
            cached: None,
            wallpaper_dim: None,
            gradient: None,
            swash: SwashCache::new(),
            small: Buffer::new(&mut font, Metrics::new(14., 19.)),
            medium: Buffer::new(&mut font, Metrics::new(19., 24.)),
            big: Buffer::new(&mut font, Metrics::new(32., 40.)),
            readout_digit_step: [None; 3],
            font,
            text_font: None,
            theme_font: None,
            warning_breathing: Default::default(),
            live_banner: None,
            spectrum: None,
            wallpaper_warning: None,
        }
    }
    pub fn text_font_locale(&self) -> &str {
        self.font.locale()
    }

    pub fn has_text_font(&self) -> bool {
        self.text_font.is_some()
    }

    /// Swap only the text-card cache. The system renderer is never modified.
    pub fn set_text_font(&mut self, font: Option<TextFont>) -> bool {
        let changed = self.text_font.is_some() || font.is_some();
        self.text_font = font;
        changed
    }

    /// A resolved theme font stays separate from an explicit run-only override.
    pub fn set_theme_font(
        &mut self,
        font: Option<(crate::theme_package::ThemeFont, TextFont)>,
    ) -> bool {
        let changed = self.theme_font.is_some() || font.is_some();
        self.theme_font = font;
        changed
    }

    /// Display-only input, separate from sensor readings, IPC, and persisted layout.
    pub fn set_spectrum(&mut self, bands: Option<crate::spectrum::Bands>) -> bool {
        if self.spectrum == bands {
            return false;
        }
        self.spectrum = bands;
        true
    }

    fn draw_spectrum(&mut self, tile: Tile, accent: [u8; 4], ink: [u8; 4]) {
        self.txt(tile.x + 10, tile.y + 5, 0, "输出频谱", tile.w - 20, ink);
        let Some(bands) = self.spectrum else {
            self.txt(tile.x + 10, tile.y + 23, 1, "--", tile.w - 20, ink);
            return;
        };
        let bars = bands.levels();
        let width = (tile.w - 20) / bars.len() as u32;
        let height = tile.h - 35;
        let bottom = tile.y + tile.h - 8;
        for (i, level) in bars.into_iter().enumerate() {
            let x = tile.x + 10 + i as u32 * width;
            let bar = u32::from(level) * height / 100;
            rect(&mut self.frame, x, bottom, width - 3, 1, ink);
            if bar > 0 {
                rect(&mut self.frame, x, bottom - bar, width - 3, bar, accent);
            }
        }
    }

    /// Refresh the current wallpaper on the next render, even when its path is unchanged.
    pub fn reload_wallpaper(&mut self) {
        self.cached = None;
    }

    /// Refresh the selected file only after decoding its replacement successfully.
    pub fn reload_image(
        &mut self,
        root: &Path,
        image: &crate::image_card::ImageCard,
        slot: crate::image_card::ImageSlot,
    ) -> io::Result<bool> {
        self.image_cards.refresh(root, image, slot)
    }

    /// Re-time visible GIFs from the latest existing fan sample without drawing
    /// a frame or changing the paused-aware display clock.
    pub fn update_gif_rates(
        &mut self,
        output: &Config,
        reading: &Reading,
        root: &Path,
        elapsed: Duration,
    ) {
        self.image_cards
            .update_gif_rates(&output.cards, root, reading, elapsed);
    }

    pub fn next_image_frame(&self) -> Option<Duration> {
        self.image_cards.next_frame()
    }

    /// Update the picture playback time before drawing a live frame.
    /// Immediate control redraws do not advance an animation.
    pub fn set_image_time(&mut self, elapsed: Duration, advance: bool) {
        self.image_cards.set_time(elapsed, advance);
        self.video_card_tick = advance.then_some(elapsed);
        if advance {
            self.video.set_time(elapsed);
        }
    }

    fn selected_video_card(config: &Config) -> Option<(usize, &str)> {
        // A wallpaper wins without opening a second decoder. If a scene
        // contains copied cards, only the frontmost visible one plays.
        if !cfg!(any(windows, test)) || crate::video_wallpaper::is_clip(&config.background.path) {
            return None;
        }
        config.cards.iter().enumerate().rev().find_map(|(i, card)| {
            let image = card.image.as_ref()?;
            (card.visible
                && card.metric == Metric::Image
                && image.opacity > 0
                && image.video_clip())
            .then_some((i, image.path.as_str()))
        })
    }

    /// Used only on the existing display tick; a failed or invisible clip can
    /// neither request extra frames nor increase the display cadence.
    pub fn video_card_active(&self, config: &Config, root: &Path) -> bool {
        Self::selected_video_card(config).is_some_and(|(_, name)| {
            !self.video.failed()
                || !self
                    .video_card
                    .as_ref()
                    .is_some_and(|v| v.matches(root, name))
        })
    }

    fn set_video_card(&mut self, config: &Config, root: &Path) -> Option<usize> {
        let wanted = Self::selected_video_card(config);
        let current = self.video_card.as_ref();
        if !match (current, wanted) {
            (Some(v), Some((_, name))) => v.matches(root, name),
            (None, None) => true,
            _ => false,
        } {
            self.video.reset();
            self.video_card = wanted.map(|(_, name)| VideoCardPlayback {
                root: root.to_owned(),
                name: name.to_owned(),
                pixels: None,
                requested_at: None,
            });
        }
        wanted.map(|(index, _)| index)
    }

    fn step_video_card(&mut self, fps: u8) {
        let Some(time) = self.video_card_tick.take() else {
            return;
        };
        let Some(card) = &mut self.video_card else {
            return;
        };
        // An already faster background effect may redraw the card in
        // between samples; reuse its last pixels and don't queue a decode.
        let period = Duration::from_nanos(1_000_000_000u64.div_ceil(u64::from(fps.max(1))));
        let due = card
            .requested_at
            .is_none_or(|at| time.saturating_sub(at) >= period);
        if due {
            card.requested_at = Some(time);
        }
        if let Ok(Some(frame)) = self.video.update_card(&card.name, &card.root, due) {
            card.pixels = Some(frame);
        }
    }

    #[cfg(test)]
    pub(crate) fn video_player_for_test(&self) -> &crate::video_wallpaper::Player {
        &self.video
    }

    /// Avoid ticking a failed wallpaper until an explicit reload.
    pub fn video_failed(&self) -> bool {
        self.video_card.is_none() && self.video.failed()
    }

    pub fn loading_video(&self) -> bool {
        self.cached
            .as_ref()
            .is_some_and(|(_, b)| crate::video_wallpaper::is_clip(&b.path))
            && self.wallpaper_source.is_none()
            && !self.video.failed()
    }

    fn update_wallpaper(&mut self, background: &Background, root: &Path) {
        let video = crate::video_wallpaper::is_clip(&background.path);
        if self.cached.as_ref().is_none_or(|(cached_root, b)| {
            cached_root != root
                || b.path != background.path
                || b.crop != background.crop
                || b.wallpaper_fit != background.wallpaper_fit
                || b.blur != background.blur
        }) {
            let was_video = self
                .cached
                .as_ref()
                .is_some_and(|(_, b)| crate::video_wallpaper::is_clip(&b.path));
            self.cached = Some((root.to_path_buf(), background.clone()));
            self.wallpaper_dim = None;
            if video || was_video {
                self.video.reset();
            }
            self.wallpaper_source = match if video {
                Ok(None)
            } else {
                read_wallpaper(background, root)
            } {
                Ok(pixels) => {
                    self.wallpaper_warning = None;
                    pixels
                }
                Err(e) => {
                    self.wallpaper_warning = Some(e.to_string());
                    None
                }
            };
            if self.wallpaper_source.is_none() {
                self.wallpaper = None;
            }
        }
        if video {
            match self.video.update(background, root) {
                Ok(Some(pixels)) => {
                    self.wallpaper_source = Some(pixels);
                    self.wallpaper_dim = None;
                }
                Ok(None) => {}
                Err(_) => {
                    self.wallpaper_warning =
                        Some("动态壁纸暂不可用，请重新导入。已回退至首帧或底色。".into());
                    self.wallpaper_source = self.video.fallback();
                    self.wallpaper_dim = None;
                }
            }
        }
        if let Some(source) = &self.wallpaper_source
            && self.wallpaper_dim != Some(background.dim)
        {
            let pixmap = self
                .wallpaper
                .get_or_insert_with(|| Pixmap::new(WIDTH as u32, HEIGHT as u32).unwrap());
            let light = 100 - u32::from(background.dim);
            for (input, output) in source
                .as_chunks::<4>()
                .0
                .iter()
                .zip(pixmap.data_mut().as_chunks_mut::<4>().0.iter_mut())
            {
                let scale = u32::from(input[3]) * light;
                for i in 0..3 {
                    output[i] = (u32::from(input[i]) * scale / 25500) as u8;
                }
                output[3] = 255;
            }
            self.wallpaper_dim = Some(background.dim);
        }
    }

    fn paint_background(&mut self, background: &Background, root: &Path) {
        self.update_wallpaper(background, root);
        if let Some(wallpaper) = &self.wallpaper {
            self.gradient = None;
            self.frame.data_mut().copy_from_slice(wallpaper.data());
            return;
        }
        if let Some(gradient) = background.gradient
            && self.paint_gradient(gradient, background.dim)
        {
            return;
        }
        self.gradient = None;
        if let Some([r, g, b]) = background.solid {
            let shade = |v| dim_channel(v, background.dim);
            self.frame.fill(tiny_skia::Color::from_rgba8(
                shade(r),
                shade(g),
                shade(b),
                255,
            ));
        } else {
            for (y, row) in self
                .frame
                .data_mut()
                .as_chunks_mut::<{ WIDTH * 4 }>()
                .0
                .iter_mut()
                .enumerate()
            {
                for (x, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    p.copy_from_slice(&[
                        11 + (x * 13 / WIDTH) as u8,
                        17 + (y * 13 / HEIGHT) as u8,
                        27 + ((x + y) * 21 / (WIDTH + HEIGHT)) as u8,
                        255,
                    ]);
                }
            }
        }
    }

    fn paint_gradient(&mut self, gradient: BackgroundGradient, dim: u8) -> bool {
        let key = (gradient, dim);
        if self
            .gradient
            .as_ref()
            .is_none_or(|(cached, _)| *cached != key)
        {
            let Some(raster) = gradient.raster() else {
                return false;
            };
            let (cached, base) = self
                .gradient
                .get_or_insert_with(|| (key, Pixmap::new(WIDTH as u32, HEIGHT as u32).unwrap()));
            raster.fill(base.as_mut());
            if dim != 0 {
                for [r, g, b, _] in base.data_mut().as_chunks_mut::<4>().0 {
                    *r = dim_channel(*r, dim);
                    *g = dim_channel(*g, dim);
                    *b = dim_channel(*b, dim);
                }
            }
            *cached = key;
        }
        if let Some((_, base)) = &self.gradient {
            // Keep the cached base unchanged when overlays draw into the frame.
            self.frame.data_mut().copy_from_slice(base.data());
        }
        true
    }

    pub fn render(&mut self, c: &Config, r: &Reading, root: &Path, frame_no: u64) -> &[u8] {
        self.draw_frame(
            c,
            r,
            root,
            frame_no,
            frame_no,
            temperature_warning::Moment::Still,
        )
    }

    pub fn hold_temperature_breathing(&mut self) {
        self.hold_card_warning_breathing();
    }

    pub fn hold_card_warning_breathing(&mut self) {
        self.warning_breathing.hold();
    }

    pub fn render_live(
        &mut self,
        c: &Config,
        r: &Reading,
        root: &Path,
        frame_no: u64,
        instrument_phase: u64,
        warning_time: Option<std::time::Instant>,
    ) -> &[u8] {
        self.draw_frame(
            c,
            r,
            root,
            frame_no,
            instrument_phase,
            temperature_warning::Moment::Live(warning_time),
        )
    }

    fn draw_frame(
        &mut self,
        c: &Config,
        r: &Reading,
        root: &Path,
        frame_no: u64,
        instrument_phase: u64,
        warning_moment: temperature_warning::Moment,
    ) -> &[u8] {
        use crate::image_card::ImageSlot;
        use temperature_warning::Tint;
        self.warning_breathing.truncate(c.cards.len());
        let video_card = self.set_video_card(c, root);
        self.paint_background(&c.background, root);
        self.step_video_card(c.display.fps);
        effects(&mut self.frame, &c.background, frame_no);
        let bright = c.background.light_lcd;
        let main_ink = if bright {
            [24, 37, 53, 255]
        } else {
            [242, 246, 253, 255]
        };
        let sub_ink = if bright {
            [48, 66, 87, 255]
        } else {
            [165, 184, 211, 255]
        };
        self.txt(15, 9, 0, "VK / DISPLAY", 500, main_ink);
        self.txt(790, 9, 0, "SYSTEM MONITOR", 155, sub_ink);
        self.image_cards.retain(
            root,
            c.cards
                .iter()
                .filter(|card| card.visible)
                .filter_map(|card| card.image.as_ref())
                .filter(|image| image.opacity != 0 && !image.video_clip())
                .flat_map(|image| {
                    [ImageSlot::Main, ImageSlot::Alternate]
                        .into_iter()
                        .filter_map(|slot| image.source(slot).map(|path| (slot, path)))
                }),
        );
        for (index, (card, b)) in c.cards.iter().zip(tiles(c)).enumerate() {
            if !card.visible {
                self.warning_breathing.clear_card(index);
                continue;
            }
            let warning = self.warning_breathing.tint(index, card, r, warning_moment);
            if card.metric == Metric::Image {
                if let Some(image) = card.image.as_ref().filter(|image| image.video_clip()) {
                    if image.opacity != 0 {
                        let message = if video_card == Some(index) {
                            if let Some(pixels) =
                                self.video_card.as_ref().and_then(|v| v.pixels.as_ref())
                            {
                                crate::image_card::paint_picture(&mut self.frame, b, image, pixels);
                                continue;
                            }
                            if self.video.failed() {
                                "短视频不可用"
                            } else {
                                "等待短视频实时画面"
                            }
                        } else if crate::video_wallpaper::is_clip(&c.background.path) {
                            "已选视频壁纸，短片停用"
                        } else {
                            "本页仅播放一个短片"
                        };
                        self.txt(
                            b.x + 8,
                            b.y + 8,
                            0,
                            message,
                            b.w.saturating_sub(12),
                            sub_ink,
                        );
                    }
                    continue;
                }
                if !card
                    .image
                    .as_ref()
                    .is_some_and(|image| self.image_cards.paint(&mut self.frame, b, image, root, r))
                {
                    self.txt(
                        b.x + 8,
                        b.y + 8,
                        0,
                        "图片素材",
                        b.w.saturating_sub(12),
                        sub_ink,
                    );
                }
                continue;
            }
            if let Some(instrument) = &card.instrument
                && !matches!(card.metric, Metric::Disk | Metric::Text | Metric::Spectrum)
            {
                instruments::draw(
                    self,
                    card,
                    instrument,
                    b,
                    r,
                    (main_ink, sub_ink, warning),
                    instrument_phase,
                );
                continue;
            }
            let style = if card.style.supports(card.metric) {
                card.style
            } else {
                CardStyle::Classic
            };
            let soft = c.background.effect == Effect::Aurora || style == CardStyle::Glass;
            let border = match warning {
                Some(Tint::Steady(color)) => Some(color),
                _ => card.border,
            };
            if soft {
                if style != CardStyle::Minimal {
                    rect(
                        &mut self.frame,
                        b.x,
                        b.y,
                        b.w,
                        b.h,
                        if bright {
                            [250, 252, 255, 219]
                        } else {
                            [21, 28, 40, 170]
                        },
                    );
                }
                for (x, y, w, h) in [
                    (b.x, b.y, b.w, 1),
                    (b.x, b.y + b.h - 1, b.w, 1),
                    (b.x, b.y + 1, 1, b.h - 2),
                    (b.x + b.w - 1, b.y + 1, 1, b.h - 2),
                ] {
                    rect(
                        &mut self.frame,
                        x,
                        y,
                        w,
                        h,
                        border.unwrap_or([142, 161, 186, 120]),
                    );
                }
            } else if style != CardStyle::Minimal {
                rect(
                    &mut self.frame,
                    b.x,
                    b.y,
                    b.w,
                    b.h,
                    if bright {
                        [250, 252, 255, 227]
                    } else {
                        [9, 17, 30, 218]
                    },
                );
            }
            if let Some(color) = border {
                outline(&mut self.frame, b, color);
            } else if !soft && style != CardStyle::Minimal {
                rect(&mut self.frame, b.x, b.y, 3, b.h, card.accent);
            }
            if let Some(Tint::Pulse(color)) = warning
                && color[3] != 0
            {
                outline(&mut self.frame, b, color);
            }
            let t = card.metric;
            if t == Metric::Text {
                self.draw_template(
                    b,
                    card,
                    &c.cards,
                    r,
                    card.highlight.unwrap_or(main_ink),
                    c.theme_font,
                );
                continue;
            }
            if t == Metric::Spectrum {
                self.draw_spectrum(b, card.accent, card.highlight.unwrap_or(main_ink));
                continue;
            }
            let (main, mut detail, activity) = if t == Metric::Disk {
                disk_value(card.disk_letter, r)
            } else {
                value(t, r)
            };
            if !card.show_details && matches!(t, Metric::Cpu | Metric::Gpu) {
                detail = if t == Metric::Cpu {
                    r.cpu_name.clone()
                } else {
                    r.gpu_name.clone()
                };
            }
            let art = if t == Metric::Music {
                r.music
                    .as_ref()
                    .filter(|m| m.cover.len() == 48 * 48 * 4 && b.h >= 58)
            } else {
                None
            };
            if let Some(m) = art {
                let x = b.x + b.w - 62;
                let y = b.y + (b.h - 48) / 2;
                for (dy, src) in m.cover.as_chunks::<{ 48 * 4 }>().0.iter().enumerate() {
                    let start = ((y as usize + dy) * WIDTH + x as usize) * 4;
                    self.frame.data_mut()[start..start + 48 * 4].copy_from_slice(src);
                }
            }
            let gauge = style == CardStyle::Gauge && b.h >= 88 && b.w >= 188;
            let max =
                b.w.saturating_sub(if art.is_some() || gauge { 82 } else { 26 });
            let disk_label;
            let label = if t == Metric::Music {
                "音乐"
            } else if t == Metric::Disk {
                disk_label = card
                    .disk_letter
                    .or_else(|| r.disk_volume(None).map(|d| d.letter))
                    .map_or_else(|| "磁盘".into(), |letter| format!("{letter}: 可用/总量"));
                &disk_label
            } else {
                t.label()
            };
            self.txt(b.x + 13, b.y + 6, 0, label, max, sub_ink);
            if card.show_divider {
                rect(
                    &mut self.frame,
                    b.x + 13,
                    b.y + 21,
                    max,
                    1,
                    [132, 151, 174, 130],
                );
            }
            if gauge && let Some(n) = activity {
                gauge_ring(
                    &mut self.frame,
                    (b.x + b.w - 42) as f32,
                    (b.y + b.h / 2) as f32,
                    n,
                    card.progress.unwrap_or(card.accent),
                );
            }
            if let Some(ChartHistory::Single(slot)) = chart_history(card, b) {
                draw_trend(
                    &mut self.frame,
                    b,
                    &r.trends[slot],
                    if t == Metric::Network {
                        None
                    } else {
                        Some(100.)
                    },
                    card.progress.unwrap_or(card.accent),
                );
            }
            // A narrow free clock card still needs all eight time characters
            // and a complete compact date, not an ellipsis.
            let (readout_x, readout_width) = if t == Metric::Clock {
                (b.x + 8, b.w - 16)
            } else {
                (b.x + 13, max)
            };
            let mut readout_size = if b.h > 90 { 2 } else { 1 };
            if matches!(t, Metric::Clock | Metric::Disk) {
                readout_size = self.clock_text_size(&main, readout_width, readout_size);
            }
            self.txt(
                readout_x,
                b.y + if soft && b.h >= 180 {
                    b.h * 35 / 100
                } else {
                    23
                },
                readout_size,
                &main,
                readout_width,
                card.highlight.unwrap_or(main_ink),
            );
            let show_details = if t == Metric::Clock {
                card.show_details
            } else {
                b.h > 64
            };
            if show_details {
                if t == Metric::Clock {
                    detail = self.clock_detail(r, readout_width);
                }
                self.txt(
                    readout_x,
                    b.y + if soft && b.h >= 180 {
                        b.h * 35 / 100 + 43
                    } else if b.h > 90 {
                        63
                    } else {
                        42
                    },
                    0,
                    &detail,
                    readout_width,
                    sub_ink,
                );
            }
            let bar = if t == Metric::Music {
                r.music_bar(card, b).map(|bar| {
                    if let Some(label) = bar.label() {
                        self.txt(b.x + 13, b.y + b.h - 32, 0, &label, b.w - 26, sub_ink);
                    }
                    (b.w - 26, bar.fill)
                })
            } else {
                activity.map(|p| (max, max * u32::from(p) / 100))
            };
            if card.show_bar
                && let Some((width, fill)) = bar
            {
                rect(
                    &mut self.frame,
                    b.x + 13,
                    b.y + b.h - 8,
                    width,
                    3,
                    [73, 94, 120, 155],
                );
                rect(
                    &mut self.frame,
                    b.x + 13,
                    b.y + b.h - 8,
                    fill,
                    3,
                    card.progress.unwrap_or(card.accent),
                );
            }
        }
        if matches!(warning_moment, temperature_warning::Moment::Live(_)) {
            self.draw_live_banner();
        }
        if c.display.flip {
            let data = self.frame.data_mut();
            for i in 0..WIDTH * HEIGHT / 2 {
                for j in 0..4 {
                    data.swap(i * 4 + j, (WIDTH * HEIGHT - 1 - i) * 4 + j);
                }
            }
        }
        self.frame.data()
    }

    fn measure_readout(&mut self, style: u8, text: &str) -> f32 {
        let buffer = match style {
            1 => &mut self.medium,
            2 => &mut self.big,
            _ => &mut self.small,
        };
        let attr = Attrs::new()
            .family(Family::SansSerif)
            .weight(if style == 2 {
                Weight::BOLD
            } else {
                Weight::NORMAL
            });
        buffer.set_wrap(&mut self.font, Wrap::None);
        buffer.set_size(&mut self.font, None, None);
        buffer.set_text(&mut self.font, text, &attr, Shaping::Advanced);
        buffer.layout_runs().next().map_or(0., |r| r.line_w)
    }

    fn txt(&mut self, x: u32, y: u32, s: u8, text: &str, max: u32, rgba: [u8; 4]) {
        self.draw_text((x, y), s, text, max, rgba, false);
    }

    fn draw_text(
        &mut self,
        (x, y): (u32, u32),
        s: u8,
        text: &str,
        max: u32,
        rgba: [u8; 4],
        center: bool,
    ) {
        if rgba[3] == 0 {
            return;
        }
        let buffer = match s {
            1 => &mut self.medium,
            2 => &mut self.big,
            _ => &mut self.small,
        };
        let f = &mut self.font;
        let attr = Attrs::new().family(Family::SansSerif).weight(if s == 2 {
            Weight::BOLD
        } else {
            Weight::NORMAL
        });
        fit_display_text(buffer, f, &attr, text, max);
        let x = if center {
            x + buffer
                .layout_runs()
                .next()
                .map_or(0, |run| ((max as f32 - run.line_w).max(0.) / 2.) as u32)
        } else {
            x
        };
        buffer.draw(
            f,
            &mut self.swash,
            Color::rgb(rgba[0], rgba[1], rgba[2]),
            text_pixels(&mut self.frame, (x, y), max, rgba),
        );
    }
}

fn fit_display_text(buffer: &mut Buffer, f: &mut FontSystem, attr: &Attrs, text: &str, max: u32) {
    buffer.set_wrap(f, Wrap::None);
    buffer.set_size(f, None, None);
    let cleaned: String = text.chars().filter(|c| !c.is_control()).take(180).collect();
    let measured = |buffer: &mut Buffer, font: &mut FontSystem, s: &str| {
        buffer.set_text(font, s, attr, Shaping::Advanced);
        buffer.layout_runs().next().map_or(0., |r| r.line_w)
    };
    if measured(buffer, f, &cleaned) > max as f32 {
        let mut ends = cleaned
            .grapheme_indices(true)
            .map(|(a, _)| a)
            .collect::<Vec<_>>();
        ends.push(cleaned.len());
        let mut lo = 0;
        let mut hi = ends.len() - 1;
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let s = format!("{}…", &cleaned[..ends[mid]]);
            if measured(buffer, f, &s) <= max as f32 {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        measured(buffer, f, &format!("{}…", &cleaned[..ends[lo]]));
    }
}

fn text_pixels(
    frame: &mut Pixmap,
    (x, y): (u32, u32),
    max: u32,
    rgba: [u8; 4],
) -> impl FnMut(i32, i32, u32, u32, Color) + '_ {
    let data = frame.data_mut();
    move |px, py, w, h, color| {
        for dy in 0..h as i32 {
            for dx in 0..w as i32 {
                let (sx, sy) = (px + dx, py + dy);
                if sx < 0 || sy < 0 || sx >= max as i32 {
                    continue;
                }
                let (a, b) = (x + sx as u32, y + sy as u32);
                if a < WIDTH as u32 && b < HEIGHT as u32 {
                    let i = (b as usize * WIDTH + a as usize) * 4;
                    let aa = u16::from(color.a()) * u16::from(rgba[3]) / 255;
                    for (p, c) in data[i..i + 3]
                        .iter_mut()
                        .zip([color.r(), color.g(), color.b()])
                    {
                        *p = ((u16::from(c) * aa + u16::from(*p) * (255 - aa)) / 255) as u8;
                    }
                }
            }
        }
    }
}
impl Default for Renderer {
    fn default() -> Self {
        Self::new()
    }
}
pub fn fonts() -> Vec<PathBuf> {
    if let Some(w) = std::env::var_os("WINDIR") {
        let p = PathBuf::from(w).join("Fonts");
        return ["msyh.ttc", "msyhbd.ttc", "simhei.ttf", "seguiemj.ttf"]
            .map(|f| p.join(f))
            .to_vec();
    }
    [
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
    ]
    .map(PathBuf::from)
    .to_vec()
}
pub fn wallpaper_thumbnail(name: &str, root: &Path) -> io::Result<(usize, usize, Vec<u8>)> {
    let img = if crate::video_wallpaper::is_clip(name) {
        crate::video_wallpaper::first(name, root)?
    } else {
        load_wallpaper(name, root)?
    }
    .thumbnail(460, 180)
    .to_rgba8();
    Ok((img.width() as usize, img.height() as usize, img.into_raw()))
}

pub(crate) fn load_wallpaper(name: &str, root: &Path) -> io::Result<image::DynamicImage> {
    if name.is_empty()
        || name.len() > 2048
        || name.contains("://")
        || name.starts_with("//")
        || name.starts_with("\\\\")
        || name.contains('\0')
    {
        return Err(io::Error::other("背景只支持本地文件"));
    }
    let path = root.join(name);
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if let Some(std::path::Component::Prefix(p)) = path.components().next()
            && !matches!(p.kind(), Prefix::Disk(_))
        {
            return Err(io::Error::other("背景只支持本机磁盘路径"));
        }
    }
    let metadata = std::fs::metadata(&path)?;
    if !metadata.is_file() || metadata.len() > 32 * 1024 * 1024 {
        return Err(io::Error::other("背景必须是最大 32 MiB 的普通文件"));
    }
    let mut reader = image::ImageReader::open(path)?.with_guessed_format()?;
    reader.limits(wallpaper_limits());
    reader.decode().map_err(io::Error::other)
}

pub(crate) fn wallpaper_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 * 1024 * 1024);
    limits
}
fn read_wallpaper(b: &Background, root: &Path) -> io::Result<Option<Vec<u8>>> {
    if b.path.is_empty() {
        return Ok(None);
    }
    let im = load_wallpaper(&b.path, root)?;
    Ok(Some(fit_wallpaper(b, im)))
}

pub(crate) fn fit_wallpaper(b: &Background, im: image::DynamicImage) -> Vec<u8> {
    let (iw, ih) = (im.width(), im.height());
    let [x, y, w, h] = b.crop.map(u32::from);
    let (left, top) = (x * iw / 10000, y * ih / 10000);
    let (w, h) = (
        (w * iw / 10000).max(1).min(iw - left),
        (h * ih / 10000).max(1).min(ih - top),
    );
    let (width, height) = (WIDTH as u32, HEIGHT as u32);
    let video_cover =
        b.wallpaper_fit == WallpaperFit::Cover && crate::video_wallpaper::is_clip(&b.path);
    let crop = if video_cover {
        // resize_to_fill upscales before cropping. For every video frame,
        // limit that work to panel size even with a one-pixel selection.
        let cw = ((h * width + height / 2) / height).clamp(1, w);
        let ch = ((w * height + width / 2) / width).clamp(1, h);
        im.crop_imm(left + (w - cw) / 2, top + (h - ch) / 2, cw, ch)
    } else {
        im.crop_imm(left, top, w, h)
    };
    let triangle = image::imageops::FilterType::Triangle;
    let im = match b.wallpaper_fit {
        WallpaperFit::Cover if video_cover => crop.resize_exact(width, height, triangle),
        WallpaperFit::Cover => crop.resize_to_fill(width, height, triangle),
        WallpaperFit::Contain => crop.resize(width, height, triangle),
    };
    let im = if b.blur == 0 {
        im.to_rgba8()
    } else {
        im.blur(f32::from(b.blur)).to_rgba8()
    };
    if im.dimensions() == (width, height) {
        return im.into_raw();
    }
    // Contain can leave bars. Place the blurred image in the existing cached
    // wallpaper source; transparent padding is flattened to black as before.
    let mut base = image::RgbaImage::new(width, height);
    let left = i64::from((width - im.width()) / 2);
    let top = i64::from((height - im.height()) / 2);
    image::imageops::replace(&mut base, &im, left, top);
    base.into_raw()
}
fn outline(p: &mut Pixmap, b: Tile, color: [u8; 4]) {
    for (x, y, w, h) in [
        (b.x, b.y, b.w, 2),
        (b.x, b.y + b.h - 2, b.w, 2),
        (b.x, b.y + 2, 2, b.h - 4),
        (b.x + b.w - 2, b.y + 2, 2, b.h - 4),
    ] {
        rect(p, x, y, w, h, color);
    }
}

fn rect(p: &mut Pixmap, x: u32, y: u32, w: u32, h: u32, rgba: [u8; 4]) {
    let Some(rect) = Rect::from_xywh(x as f32, y as f32, w as f32, h as f32) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
    p.fill_rect(rect, &paint, Transform::identity(), None);
}
fn stroke_path(p: &mut Pixmap, path: tiny_skia::PathBuilder, color: [u8; 4], width: f32) {
    let Some(path) = path.finish() else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
    let stroke = tiny_skia::Stroke {
        width,
        line_cap: tiny_skia::LineCap::Round,
        ..Default::default()
    };
    p.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}
fn gauge_ring(p: &mut Pixmap, x: f32, y: f32, n: u8, ink: [u8; 4]) {
    for (count, color) in [
        (36, [115, 136, 158, 108]),
        (36 * usize::from(n.min(100)) / 100, ink),
    ] {
        if count == 0 {
            continue;
        }
        let mut path = tiny_skia::PathBuilder::new();
        for i in 0..=count {
            let t = i as f32 * std::f32::consts::TAU / 36. - std::f32::consts::FRAC_PI_2;
            let pt = (x + t.cos() * 24., y + t.sin() * 24.);
            if i == 0 {
                path.move_to(pt.0, pt.1);
            } else {
                path.line_to(pt.0, pt.1);
            }
        }
        stroke_path(p, path, color, 4.);
    }
}
fn draw_trend(
    p: &mut Pixmap,
    b: Tile,
    s: &std::collections::VecDeque<Option<f32>>,
    max: Option<f32>,
    ink: [u8; 4],
) {
    if s.len() < 2 {
        return;
    }
    let max = max.unwrap_or_else(|| s.iter().flatten().copied().fold(1.0_f32, f32::max));
    let h = if b.h >= 160 { 38. } else { 14. };
    let mut path = tiny_skia::PathBuilder::new();
    let mut prev = false;
    for (i, v) in s.iter().enumerate() {
        if let Some(v) = v {
            let x = b.x as f32 + 13. + (b.w - 26) as f32 * i as f32 / (s.len() - 1) as f32;
            let y = (b.y + b.h - 14) as f32 - h * (v / max).clamp(0., 1.);
            if prev {
                path.line_to(x, y);
            } else {
                path.move_to(x, y);
            }
            prev = true;
        } else {
            prev = false;
        }
    }
    stroke_path(p, path, ink, 2.);
}
fn effects(p: &mut Pixmap, b: &Background, n: u64) {
    let alpha = (u16::from(b.effect_opacity) * 120 / 100) as u8;
    let color = [100, 170, 242, alpha];
    let motion = n * u64::from(b.effect_speed);
    match b.effect {
        Effect::Off => {}
        Effect::Grid => {
            for x in ((motion % 40) as u32..WIDTH as u32).step_by(40) {
                rect(p, x, 0, 1, HEIGHT as u32, color);
            }
            for y in ((motion % 36) as u32..HEIGHT as u32).step_by(36) {
                rect(p, 0, y, WIDTH as u32, 1, color);
            }
        }
        Effect::Stars => {
            for i in 0..72 {
                let x = ((i * 97 + motion / 2) % WIDTH as u64) as u32;
                let y = ((i * 149 + 41) % HEIGHT as u64) as u32;
                rect(p, x, y, 2, 2, color);
            }
        }
        Effect::Aurora => {
            let phase = motion as f64 * 0.035;
            let intensity = u16::from(b.effect_opacity) * u16::from(100 - b.dim) / 100;
            let bands: [u16; WIDTH] =
                std::array::from_fn(|x| (154. + 90. * (x as f64 * 0.005 - phase).sin()) as u16);
            for (y, row) in p
                .data_mut()
                .as_chunks_mut::<{ WIDTH * 4 }>()
                .0
                .iter_mut()
                .enumerate()
            {
                for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let y = y as u16;
                    let band = bands[x];
                    let glow = (130u16.saturating_sub(y.abs_diff(band)) * intensity) / 100;
                    let echo =
                        (105u16.saturating_sub(y.abs_diff((band + 131) % 340)) * intensity) / 100;
                    let rise = (u32::from(glow) * x as u32 / WIDTH as u32) as u16;
                    pixel[0] = pixel[0].saturating_add((echo / 6) as u8);
                    pixel[1] = pixel[1].saturating_add((glow / 2 + echo / 8) as u8);
                    pixel[2] = pixel[2].saturating_add(((glow - rise) / 2 + echo / 3) as u8);
                }
            }
        }
        Effect::Wave => {
            for x in (0..WIDTH as u32).step_by(2) {
                let k = (f64::from(x) * 0.012 + motion as f64 * 0.08).sin();
                let y = (180. + 100. * k) as u32;
                rect(p, x, y, 2, 3, color);
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Card;
    #[test]
    fn clock_and_trend_render_real_samples_and_keep_the_history_bounded() {
        let mut c = Config::default();
        let mut a = Reading {
            clock: Some((9, 1, 2)),
            ..Default::default()
        };
        let b = Reading {
            clock: Some((9, 1, 3)),
            ..Default::default()
        };
        c.cards = vec![crate::config::Card::metric(Metric::Clock)];
        assert!(visible_reading_changed(&c, &a, &b));
        assert_eq!(value(Metric::Clock, &a).0, "09:01:02");
        for i in 0..36 {
            let mut next = Reading {
                cpu_pct: Some(i),
                ..Default::default()
            };
            append_trends(&mut next, &a);
            a = next;
        }
        assert_eq!(
            (a.trends[0].len(), a.trends[0][0], a.trends[0][31]),
            (32, Some(4.), Some(35.))
        );
        c.cards[0] = crate::config::Card::metric(Metric::Cpu);
        c.cards[0].style = CardStyle::Gauge;
        c.background.solid = Some([240, 243, 255]);
        c.background.light_lcd = true;
        let mut r = Renderer::new();
        let gauge = r.render(&c, &a, Path::new("."), 0).to_vec();
        c.cards[0].style = CardStyle::Trend;
        assert_ne!(gauge, r.render(&c, &a, Path::new("."), 0));
    }
    #[test]
    fn reference_theme_renders_aurora_and_does_not_override_the_saved_default() {
        let mut cfg = Config::default();
        assert_eq!(cfg.background.effect, Effect::Off);
        let preset = crate::config::Preset::midnight_aurora();
        preset.apply(&mut cfg);
        cfg.validate().unwrap();
        let reading = Reading::default();
        let mut r = Renderer::new();
        let first = r.render(&cfg, &reading, Path::new("."), 0).to_vec();
        assert_ne!(first, r.render(&cfg, &reading, Path::new("."), 31));
        assert_eq!(
            cfg.cards.iter().map(|c| c.metric).collect::<Vec<_>>(),
            [Metric::Cpu, Metric::Gpu, Metric::Network]
        );
    }
    #[test]
    fn independent_card_colors_render_and_roundtrip() {
        let mut c = Config::default();
        let read = Reading {
            cpu_pct: Some(50),
            ..Reading::default()
        };
        let b = tiles(&c)[0];
        let mut r = Renderer::new();
        let old = r.render(&c, &read, Path::new("."), 0).to_vec();
        c.cards[0].border = Some([240, 20, 30, 255]);
        c.cards[0].progress = Some([10, 220, 35, 255]);
        c.cards[0].highlight = Some([255, 255, 0, 0]);
        let saved: Config = toml::from_str(&c.to_toml().unwrap()).unwrap();
        assert_eq!(saved, c);
        let themed = r.render(&saved, &read, Path::new("."), 0);
        let offset = |x, y| (x + y * WIDTH as u32) as usize * 4;
        let edge = offset(b.x + b.w / 2, b.y);
        let bar = offset(b.x + 22, b.y + b.h - 8);
        assert_eq!(&themed[edge..edge + 4], &[240, 20, 30, 255]);
        assert_eq!(&themed[bar..bar + 4], &[10, 220, 35, 255]);
        assert_ne!(&old[bar..bar + 4], &themed[bar..bar + 4]);
    }
    #[test]
    fn quiet_samples_preserve_frame_until_formatted_card_changes() {
        let mut c = Config {
            cards: vec![Card::metric(Metric::Network)],
            ..Config::default()
        };
        let a = Reading {
            down: Some(2048),
            up: Some(3072),
            ..Reading::default()
        };
        let mut b = a.clone();
        b.down = Some(2049);
        b.gpu_pct = Some(77);
        b.hwinfo = "fresh provider status".into();
        assert!(!visible_reading_changed(&c, &a, &b));
        b.down = Some(3100);
        assert!(visible_reading_changed(&c, &a, &b));
        c.cards = vec![Card::metric(Metric::Music)];
        let mut a = a;
        a.music = Some(Music {
            title: "测试曲目".into(),
            cover: vec![0; 48 * 48 * 4],
            ..Music::default()
        });
        b.music = a.music.clone();
        b.music.as_mut().unwrap().cover[11] = 2;
        assert!(visible_reading_changed(&c, &a, &b));
    }
    #[test]
    fn status_wire_format_omits_pixels_and_private_sample_fields() {
        let mut source = Reading {
            cpu_name: "CPU fixture".into(),
            cpu_temp: Some(57),
            nvml_adapters: vec![NvmlAdapter {
                uuid: "fixture id".into(),
                name: "fixture adapter".into(),
            }],
            lhm: "fixture provider".into(),
            clock: Some((18, 45, 12)),
            music: Some(Music {
                title: "fixture track".into(),
                artist: "fixture artist".into(),
                playing: true,
                cover: vec![1, 2, 3, 255],
            }),
            ..Reading::default()
        };
        source.trends[0].push_back(Some(0.5));
        source.raw("fixture", "GPU", "usage", 82, "%");
        let copied = source.for_status();
        assert_eq!(
            serde_json::to_value(&source).unwrap(),
            serde_json::to_value(&copied).unwrap()
        );
        assert!(copied.sensor_rows.is_empty());
        assert!(copied.trends[0].is_empty());
        assert!(copied.clock.is_none());
        assert!(copied.music.unwrap().cover.is_empty());
        assert_eq!(source.music.unwrap().cover, [1, 2, 3, 255]);
    }

    #[test]
    fn hwinfo_alert_provenance_round_trips_without_changing_legacy_readings() {
        let mut r = Reading::default();
        let old_wire = serde_json::to_value(r.for_status()).unwrap();
        assert!(old_wire.get("hwinfo_alert").is_none());
        let old: Reading = serde_json::from_value(old_wire).unwrap();
        assert!(old.hwinfo_alert.is_none());

        r.hwinfo_alert = Some(HwinfoAlertSample {
            epoch_secs: 1_700_000_000,
            age_secs: 1,
            cpu_temp_id: Some((16, 2)),
            gpu_temp_id: None,
        });
        let wire = serde_json::to_value(r.for_status()).unwrap();
        let restored: Reading = serde_json::from_value(wire).unwrap();
        assert_eq!(restored.hwinfo_alert, r.hwinfo_alert);
    }

    #[test]
    fn layout_and_render() {
        let mut c = Config::default();
        let mut r = Renderer::new();
        let read = Reading {
            cpu_pct: Some(33),
            ..Reading::default()
        };
        let a = r.render(&c, &read, Path::new("."), 0).to_vec();
        assert_eq!(a.len(), crate::RGBA_BYTES);
        assert!(a.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        let b = r.render(&c, &read, Path::new("."), 5);
        assert_eq!(a, b);
        c.display.flip = true;
        let b = r.render(&c, &read, Path::new("."), 5);
        assert!(
            a.as_chunks::<4>()
                .0
                .iter()
                .rev()
                .eq(b.as_chunks::<4>().0.iter())
        );
        assert!(
            tiles(&c)
                .iter()
                .all(|b| b.x + b.w <= WIDTH as u32 && b.y + b.h <= HEIGHT as u32)
        );
    }
    #[test]
    fn wallpaper_fit_keeps_cover_pixels_and_contains_the_selected_crop_in_both_renderers() {
        let dir = std::env::temp_dir().join(crate::config::random_id().unwrap());
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("wallpaper.png");
        let green = [36, 160, 28, 255];
        let blue = [18, 56, 208, 255];
        let image = image::RgbaImage::from_fn(12, 12, |_, y| {
            image::Rgba(match y {
                0..=2 => [222, 40, 26, 255],
                3..=6 => green,
                _ => blue,
            })
        });
        image.save(&path).unwrap();
        let mut cfg = Config {
            background: Background {
                path: "wallpaper.png".into(),
                crop: [0, 2500, 10000, 7500],
                dim: 0,
                ..Background::default()
            },
            ..Config::default()
        };
        cfg.cards.iter_mut().for_each(|card| card.visible = false);
        let historic = image::DynamicImage::ImageRgba8(image)
            .crop_imm(0, 3, 12, 9)
            .resize_to_fill(
                WIDTH as u32,
                HEIGHT as u32,
                image::imageops::FilterType::Triangle,
            );
        cfg.background.blur = 3;
        assert_eq!(
            read_wallpaper(&cfg.background, &dir).unwrap().unwrap(),
            historic.blur(3.).to_rgba8().into_raw()
        );
        cfg.background.blur = 0;

        let mut renderer = Renderer::new();
        let reading = Reading::default();
        let cover = renderer.render(&cfg, &reading, &dir, 0).to_vec();
        let at = |x: usize, y: usize| (y * WIDTH + x) * 4;
        let a = at(239, 50);
        assert_ne!(&cover[a..a + 4], &[0, 0, 0, 255]);
        cfg.background.wallpaper_fit = WallpaperFit::Contain;
        let contain = renderer.render(&cfg, &reading, &dir, 0).to_vec();
        assert_eq!(
            renderer.render_live(&cfg, &reading, &dir, 0, 0, None),
            &contain
        );
        for (x, y, color) in [
            (239, 50, [0, 0, 0, 255]),
            (240, 50, green),
            (719, 50, green),
            (720, 50, [0, 0, 0, 255]),
            (480, HEIGHT - 30, blue),
        ] {
            let index = at(x, y);
            assert_eq!(&contain[index..index + 4], &color);
        }
        // Repeated frames and a dim-only update reuse the fitted image even
        // after the source has gone. No file access on the steady render path.
        std::fs::remove_file(path).unwrap();
        assert_eq!(
            renderer.render_live(&cfg, &reading, &dir, 0, 0, None),
            &contain
        );
        cfg.background.dim = 50;
        let dimmed = renderer.render_live(&cfg, &reading, &dir, 0, 0, None);
        let center = at(480, 50);
        assert_eq!(&dimmed[center..center + 4], &[18, 80, 14, 255]);
        assert_eq!(&dimmed[a..a + 4], &[0, 0, 0, 255]);
        assert!(renderer.wallpaper_warning.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn wallpaper_dim_reuses_decoded_source_and_explicit_reload_recovers() {
        let dir = std::env::temp_dir().join(crate::config::random_id().unwrap());
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("wallpaper.png");
        let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([223, 107, 53, 129]));
        image.save(&path).unwrap();
        let mut background = Background {
            path: "wallpaper.png".into(),
            ..Config::default().background
        };
        let mut renderer = Renderer::new();
        renderer.update_wallpaper(&background, &dir);

        // Any fresh read would fail, so multiple successful dim values demonstrate cache reuse.
        std::fs::remove_file(&path).unwrap();
        let source = renderer.wallpaper_source.as_ref().unwrap().clone();
        for dim in [0, 17, 53, 100] {
            background.dim = dim;
            renderer.update_wallpaper(&background, &dir);
            assert!(renderer.wallpaper_warning.is_none());
            let pixels = renderer.wallpaper.as_ref().unwrap().data();
            for (rgba, out) in source
                .as_chunks::<4>()
                .0
                .iter()
                .zip(pixels.as_chunks::<4>().0.iter())
            {
                assert_eq!(out[3], 255);
                for i in 0..3 {
                    let old =
                        u32::from(rgba[i]) * u32::from(rgba[3]) * (100 - u32::from(dim)) / 25500;
                    assert_eq!(u32::from(out[i]), old);
                }
            }
        }

        renderer.reload_wallpaper();
        renderer.update_wallpaper(&background, &dir);
        assert!(renderer.wallpaper_warning.is_some());
        assert!(renderer.wallpaper.is_none());
        image.save(&path).unwrap();
        renderer.reload_wallpaper();
        background.dim = 0;
        renderer.update_wallpaper(&background, &dir);
        assert!(renderer.wallpaper_warning.is_none());
        assert!(renderer.wallpaper.is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn live_gradient_reuses_base_refreshes_edits_and_respects_wallpaper_precedence() {
        let root = std::env::temp_dir().join(crate::config::random_id().unwrap());
        std::fs::create_dir(&root).unwrap();
        let mut renderer = Renderer::new();
        let mut config = Config::default();
        let background = &mut config.background;
        background.solid = Some([70, 55, 10]);
        let colors = [[20, 64, 110], [210, 122, 48]];
        background.gradient = Some(BackgroundGradient::Linear {
            colors,
            start: [250, 500],
            end: [750, 500],
        });
        background.dim = 0;
        let sample = Reading::default();
        let render = renderer.render(&config, &sample, &root, 0);
        assert_eq!(&render[..4], &[20, 64, 110, 255]);
        assert_eq!(&render[(WIDTH - 1) * 4..WIDTH * 4], &[210, 122, 48, 255]);
        let old_base = renderer.gradient.as_ref().unwrap().1.data().as_ptr();
        config.background.dim = 50;
        let render = renderer.render(&config, &sample, &root, 1);
        assert_eq!(&render[..4], &[10, 32, 55, 255]);
        assert_eq!(
            renderer.gradient.as_ref().unwrap().1.data().as_ptr(),
            old_base
        );

        let wallpaper_path = root.join("fixture.png");
        image::RgbaImage::from_pixel(24, 9, image::Rgba([16, 88, 120, 255]))
            .save(&wallpaper_path)
            .unwrap();
        config.background.path = "fixture.png".into();
        assert_eq!(
            &renderer.render(&config, &sample, &root, 2)[..4],
            &[8, 44, 60, 255]
        );
        assert!(renderer.gradient.is_none());
        config.background.path = "missing.png".into();
        assert_eq!(
            &renderer.render(&config, &sample, &root, 3)[..4],
            &[10, 32, 55, 255]
        );
        assert!(renderer.wallpaper_warning.is_some());
        config.background.gradient = None;
        assert_eq!(
            &renderer.render(&config, &sample, &root, 4)[..4],
            &[35, 27, 5, 255]
        );
        assert!(renderer.gradient.is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn disk_card_distinguishes_full_missing_and_other_volumes_in_real_frames() {
        use crate::{
            config::Card,
            disk_capacity::{DiskSpace, DiskVolume},
        };
        let c = Config {
            cards: vec![Card {
                disk_letter: Some('E'),
                ..Card::metric(Metric::Disk)
            }],
            ..Config::default()
        };
        let mut r = Reading {
            disk_volumes: vec![
                DiskVolume {
                    letter: 'C',
                    space: DiskSpace::new(256 << 30, 184 << 30),
                },
                DiskVolume {
                    letter: 'E',
                    space: DiskSpace::new(512 << 30, 0),
                },
            ],
            ..Reading::default()
        };
        let encoded = c.to_toml().unwrap();
        assert_eq!(toml::from_str::<Config>(&encoded).unwrap().cards, c.cards);
        assert_eq!(r.disk_volume(None).unwrap().letter, 'C');
        assert_eq!(r.for_status().disk_volumes, r.disk_volumes);
        assert_eq!(disk_value(Some('E'), &r).0, "0.0/512.0 GiB");
        let mut renderer = Renderer::new();
        let full = renderer.render(&c, &r, Path::new("."), 0).to_vec();
        let before = r.clone();
        r.disk_volumes[0].space = DiskSpace::new(256 << 30, 20 << 30);
        assert!(
            !visible_reading_changed(&c, &before, &r),
            "unselected capacity is not shown"
        );
        assert_eq!(renderer.render(&c, &r, Path::new("."), 0), full);
        r.disk_read_bps = Some(0.);
        r.disk_write_bps = Some(1_048_576.);
        assert_eq!(disk_value(Some('E'), &r).1, "全机读 0 B/s · 写 1.0 MiB/s");
        assert_eq!(disk_value(Some('C'), &r).1, disk_value(Some('E'), &r).1);
        assert!(visible_reading_changed(&c, &before, &r));
        assert_ne!(renderer.render(&c, &r, Path::new("."), 0), full);
        let mut hidden = c.clone();
        hidden.cards[0].visible = false;
        assert_eq!(tiles(&hidden), tiles(&c));
        assert!(!visible_reading_changed(&hidden, &before, &r));
        let background = renderer
            .render(&hidden, &before, Path::new("."), 0)
            .to_vec();
        assert_eq!(renderer.render(&hidden, &r, Path::new("."), 0), background);
        let before = r.clone();
        r.disk_volumes.pop();
        assert_eq!(disk_value(Some('E'), &r).0, "--");
        assert!(
            visible_reading_changed(&c, &before, &r),
            "selected volume loss redraws"
        );
        assert_ne!(renderer.render(&c, &r, Path::new("."), 0), full);
    }

    #[test]
    fn hidden_layer_keeps_its_slot_but_neither_draws_nor_triggers_redraw() {
        let mut c = Config {
            cards: vec![crate::config::Card::metric(Metric::Clock)],
            background: Background {
                dim: 0,
                gradient: Some(BackgroundGradient::Linear {
                    colors: [[20, 64, 110], [210, 122, 48]],
                    start: [250, 500],
                    end: [750, 500],
                }),
                ..Background::default()
            },
            ..Config::default()
        };
        let before = Reading::default();
        let after = Reading {
            clock: Some((12, 0, 0)),
            ..before.clone()
        };
        assert!(visible_reading_changed(&c, &before, &after));
        let bounds = tiles(&c);
        let mut renderer = Renderer::new();
        let visible = renderer.render(&c, &after, Path::new("."), 0).to_vec();
        c.cards[0].locked = true;
        assert_eq!(renderer.render(&c, &after, Path::new("."), 0), visible);
        c.cards[0].visible = false;
        assert_eq!(tiles(&c), bounds);
        assert!(!visible_reading_changed(&c, &before, &after));
        let hidden = renderer.render(&c, &after, Path::new("."), 0).to_vec();
        assert_ne!(visible, hidden);
        assert_eq!(&hidden[..4], &[20, 64, 110, 255]);
        c.cards.clear();
        assert_eq!(renderer.render(&c, &after, Path::new("."), 0), hidden);
    }

    #[test]
    fn background_failure_and_effect_are_explicit() {
        let mut c = Config::default();
        let mut renderer = Renderer::new();
        let r = Reading::default();
        c.background.path = "missing-wallpaper-xyz.png".into();
        c.background.effect = Effect::Grid;
        let a = renderer.render(&c, &r, Path::new("."), 0).to_vec();
        assert!(renderer.wallpaper_warning.is_some());
        assert_ne!(a, renderer.render(&c, &r, Path::new("."), 7));
    }
}

#[cfg(test)]
mod instrument_data_tests {
    use super::*;

    #[test]
    fn only_one_unambiguous_fan_matches_and_ipc_does_not_carry_history() {
        let first = FanReading {
            id: "board:fan1".into(),
            label: "Chassis".into(),
            rpm: Some(0),
            ..Default::default()
        };
        let second = FanReading {
            id: "board:fan2".into(),
            label: "CPU cooler".into(),
            duty_pct: Some(32),
            ..Default::default()
        };
        let mut sample = Reading {
            fans: vec![first.clone()],
            up: Some(4096),
            ..Default::default()
        };
        let old_json = serde_json::to_value(Reading::default()).unwrap();
        assert!(!old_json.as_object().unwrap().contains_key("fans"));
        assert!(
            serde_json::from_value::<Reading>(old_json)
                .unwrap()
                .fans
                .is_empty()
        );
        assert_eq!(sample.selected_fan(None), Some(&first));
        sample.fans.push(second.clone());
        assert!(sample.selected_fan(None).is_none());
        assert_eq!(sample.selected_fan(Some("board:fan2")), Some(&second));
        sample.fans.push(second);
        assert!(sample.selected_fan(Some("board:fan2")).is_none());
        append_trends(&mut sample, &Reading::default());
        assert_eq!(
            sample.network_up_trend.front().copied().flatten(),
            Some(4096.)
        );
        assert!(sample.for_status().network_up_trend.is_empty());
        assert_eq!(sample.for_status().fans, sample.fans);
    }

    #[test]
    fn fan_duty_and_status_reject_invalid_values_instead_of_inventing_full_speed() {
        for (value, expected) in [(0, Some(0)), (100, Some(100)), (101, None), (255, None)] {
            let fan = FanReading {
                id: "fan_1".into(),
                label: "Fan\n".repeat(40),
                duty_pct: Some(value),
                ..Default::default()
            };
            let mut r = Reading {
                fans: vec![fan.clone()],
                ..Default::default()
            };
            assert_eq!(
                r.selected_fan(None).and_then(FanReading::duty_percent),
                expected
            );
            assert_eq!(super::value(Metric::Fan, &r).2, expected);
            assert_eq!(r.for_status().fans[0].duty_pct, expected);
            assert!(r.for_status().fans[0].label.chars().count() <= 60);
            r.fans.insert(
                0,
                FanReading {
                    id: "invalid\n".into(),
                    ..Default::default()
                },
            );
            assert!(r.selected_fan(None).is_some());
            for i in 0..32 {
                let mut fan = fan.clone();
                fan.id = format!("fan_{i}_new");
                r.fans.push(fan);
            }
            assert_eq!(r.for_status().fans.len(), FanReading::MAX_CHANNELS);
            assert!(r.selected_fan(Some("fan_31_new")).is_none());
        }
    }

    #[test]
    fn absolute_cards_do_not_take_an_automatic_grid_cell() {
        let mut c = Config::default();
        let future_first = tiles(&c)[0];
        c.cards[0].placement = Some(crate::config::CardPlacement {
            x: 200,
            y: 33,
            width: 200,
            height: 200,
        });
        assert!(c.validate().is_ok());
        let after = tiles(&c);
        assert_eq!(
            after[0],
            Tile {
                x: 200,
                y: 33,
                w: 200,
                h: 200
            }
        );
        assert_eq!(after[1].x, future_first.x);
        assert_eq!(after[1].y, future_first.y);
    }
}
