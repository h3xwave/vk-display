use crate::{
    app_pages::AppPages, background_gradient::CanvasGradient, icons::Icon,
    page_rotation::PageRotation,
};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

pub const MAX_CONFIG: usize = 32 * 1024;
pub const TEXT_TEMPLATE_LIMIT: usize = 180;
pub const DEFAULT_TEXT_TEMPLATE: &str = "CPU #{cpu_pct}%  ·  GPU #{gpu_pct}%";

/// Unicode line and paragraph separators are not classified as control characters.
pub fn is_template_char(ch: char) -> bool {
    !ch.is_control() && !matches!(ch, '\u{2028}' | '\u{2029}')
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Metric {
    Fan,
    Text,
    SystemPower,
    Cpu,
    Gpu,
    Memory,
    Network,
    Disk,
    Music,
    Clock,
    Image,
    Spectrum,
}
impl Metric {
    pub const fn supports_temperature_warning(self) -> bool {
        matches!(self, Self::Cpu | Self::Gpu)
    }

    pub const ALL: [Self; 12] = [
        Self::Fan,
        Self::Cpu,
        Self::Gpu,
        Self::Memory,
        Self::Network,
        Self::Disk,
        Self::SystemPower,
        Self::Text,
        Self::Clock,
        Self::Music,
        Self::Image,
        Self::Spectrum,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Fan => "风扇转速",
            Self::Text => "自定义文本",
            Self::SystemPower => "系统功耗",
            Self::Cpu => "CPU 处理器",
            Self::Gpu => "GPU 显卡",
            Self::Memory => "内存",
            Self::Network => "网络流量",
            Self::Disk => "磁盘容量",
            Self::Music => "正在播放",
            Self::Clock => "数字时钟",
            Self::Image => "图片素材",
            Self::Spectrum => "输出频谱",
        }
    }
}
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CardStyle {
    #[default]
    Classic,
    Glass,
    Minimal,
    Gauge,
    Trend,
}
impl CardStyle {
    pub const ALL: [Self; 5] = [
        Self::Classic,
        Self::Glass,
        Self::Minimal,
        Self::Gauge,
        Self::Trend,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Classic => "经典",
            Self::Glass => "玻璃",
            Self::Minimal => "极简",
            Self::Gauge => "仪表",
            Self::Trend => "趋势",
        }
    }
    pub fn supports(self, m: Metric) -> bool {
        match self {
            Self::Gauge => matches!(m, Metric::Cpu | Metric::Gpu | Metric::Memory),
            Self::Trend => matches!(
                m,
                Metric::Cpu | Metric::Gpu | Metric::Memory | Metric::Network
            ),
            _ => true,
        }
    }
}
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InstrumentShape {
    #[default]
    Rectangle,
    Dial,
    Ring,
    Capsule,
    Asymmetric,
}
impl InstrumentShape {
    pub const ALL: [Self; 5] = [
        Self::Rectangle,
        Self::Dial,
        Self::Ring,
        Self::Capsule,
        Self::Asymmetric,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Rectangle => "矩形",
            Self::Dial => "圆形表盘",
            Self::Ring => "环形仪表",
            Self::Capsule => "胶囊形",
            Self::Asymmetric => "自定义异形",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DialArc {
    #[default]
    Deg270,
    Deg360,
    Deg180,
}
impl DialArc {
    pub const ALL: [Self; 3] = [Self::Deg270, Self::Deg360, Self::Deg180];
    pub fn degrees(self) -> u16 {
        match self {
            Self::Deg270 => 270,
            Self::Deg360 => 360,
            Self::Deg180 => 180,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Deg270 => "270° 弧形",
            Self::Deg360 => "360° 全圆",
            Self::Deg180 => "180° 半圆",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FanField {
    #[default]
    Rpm,
    Duty,
    Temperature,
}
impl FanField {
    pub const ALL: [Self; 3] = [Self::Rpm, Self::Duty, Self::Temperature];
    pub fn label(self) -> &'static str {
        match self {
            Self::Rpm => "转速 (RPM)",
            Self::Duty => "PWM 占空比",
            Self::Temperature => "温度",
        }
    }
}

/// A user-assigned display role, not a claim about the channel's physical device.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FanRole {
    Cpu,
    Gpu,
}
impl FanRole {
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Gpu => "GPU",
        }
    }
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU 角色",
            Self::Gpu => "GPU 角色",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Instrument {
    pub shape: InstrumentShape,
    pub arc: DialArc,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fan_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fan_role: Option<FanRole>,
    pub fan_field: FanField,
    pub center_icon: bool,
    /// None preserves the original center mark. Explicit names select built-in artwork only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub center_glyph: Option<Icon>,
    pub ticks: bool,
    #[serde(skip_serializing_if = "disabled")]
    pub animate: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tick_color: Option<[u8; 4]>,
}
impl Default for Instrument {
    fn default() -> Self {
        Self {
            shape: InstrumentShape::Rectangle,
            arc: DialArc::Deg270,
            fan_id: None,
            fan_role: None,
            fan_field: FanField::Rpm,
            center_icon: true,
            center_glyph: None,
            ticks: true,
            animate: false,
            tick_color: None,
        }
    }
}

impl Instrument {
    pub fn can_animate_center(&self, metric: Metric) -> bool {
        metric == Metric::Fan
            && self.shape == InstrumentShape::Dial
            && self.center_icon
            && self.center_glyph.is_none_or(|icon| icon == Icon::Fan)
    }
}

/// A card may use the classic column layout or absolute native display coordinates.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CardPlacement {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}
impl CardPlacement {
    pub const LEFT: u16 = 8;
    pub const TOP: u16 = 30;
    pub const RIGHT: u16 = crate::WIDTH as u16 - 8;
    pub const BOTTOM: u16 = crate::HEIGHT as u16 - 10;
    pub const MIN_WIDTH: u16 = 96;
    pub const MIN_HEIGHT: u16 = 64;

    pub fn valid(self) -> bool {
        self.x >= Self::LEFT
            && self.y >= Self::TOP
            && self.width >= Self::MIN_WIDTH
            && self.height >= Self::MIN_HEIGHT
            && u32::from(self.x) + u32::from(self.width) <= u32::from(Self::RIGHT)
            && u32::from(self.y) + u32::from(self.height) <= u32::from(Self::BOTTOM)
    }
}

/// Optional on-screen tint; unrelated to Studio's safe-temperature notifications.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TemperatureWarning {
    pub threshold_c: i16,
    pub high_color: [u8; 3],
    #[serde(default, skip_serializing_if = "disabled")]
    pub breathe: bool,
}
impl TemperatureWarning {
    pub const RANGE_C: std::ops::RangeInclusive<i16> = 20..=150;
}
impl Default for TemperatureWarning {
    fn default() -> Self {
        Self {
            threshold_c: 85,
            high_color: [249, 92, 73],
            breathe: false,
        }
    }
}

/// Card-local overload tint. It never raises a system or Studio notification.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LoadWarning {
    pub threshold_percent: u8,
    pub high_color: [u8; 3],
    #[serde(default, skip_serializing_if = "disabled")]
    pub breathe: bool,
}
impl LoadWarning {
    pub const RANGE_PERCENT: std::ops::RangeInclusive<u8> = 0..=100;
}
impl Default for LoadWarning {
    fn default() -> Self {
        Self {
            threshold_percent: 90,
            high_color: [244, 169, 63],
            breathe: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TemperatureInput {
    #[default]
    Cpu,
    Gpu,
}

impl TemperatureInput {
    pub const ALL: [Self; 2] = [Self::Cpu, Self::Gpu];

    pub fn other(self) -> Self {
        match self {
            Self::Cpu => Self::Gpu,
            Self::Gpu => Self::Cpu,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU 温度",
            Self::Gpu => "GPU 温度",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TemperaturePairOperation {
    #[default]
    Difference,
    Lower,
}

impl TemperaturePairOperation {
    pub const ALL: [Self; 2] = [Self::Difference, Self::Lower];

    pub fn label(self) -> &'static str {
        match self {
            Self::Difference => "第一路减第二路",
            Self::Lower => "取较低值",
        }
    }
}

/// The second input is always the other displayed temperature. Neither
/// duplicate inputs, dissimilar units, nor external bindings are representable.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TemperaturePair {
    pub first: TemperatureInput,
    pub operation: TemperaturePairOperation,
}

/// An opt-in combination of two related, same-unit values in a text card.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TextSum {
    CpuGpuPower,
    NetworkTraffic,
    DiskThroughput,
    Temperature(TemperaturePair),
}

impl TextSum {
    /// Fixed sum presets; the configurable temperature mode is added separately.
    pub const ALL: [Self; 3] = [
        Self::CpuGpuPower,
        Self::NetworkTraffic,
        Self::DiskThroughput,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::CpuGpuPower => "CPU + GPU 功耗估算 (W)",
            Self::NetworkTraffic => "网络上传 + 下载 (KiB/s)",
            Self::DiskThroughput => "全机磁盘读 + 写 (KiB/s)",
            Self::Temperature(_) => "自选 CPU / GPU 温度 (°C)",
        }
    }

    pub fn unit(self) -> &'static str {
        match self {
            Self::CpuGpuPower => "W",
            Self::NetworkTraffic | Self::DiskThroughput => "KiB/s",
            Self::Temperature(_) => "°C",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Card {
    pub metric: Metric,
    pub span: u8,
    /// Hidden layers retain their grid slot so toggling does not reflow other layers.
    #[serde(skip_serializing_if = "enabled")]
    pub visible: bool,
    /// Studio protects this layer from accidental edits; output is unchanged.
    #[serde(skip_serializing_if = "disabled")]
    pub locked: bool,
    pub accent: [u8; 4],
    #[serde(skip_serializing_if = "classic_style")]
    pub style: CardStyle,
    #[serde(skip_serializing_if = "enabled")]
    pub show_bar: bool,
    #[serde(skip_serializing_if = "enabled")]
    pub show_details: bool,
    #[serde(skip_serializing_if = "disabled")]
    pub show_divider: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border: Option<[u8; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<[u8; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlight: Option<[u8; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature_warning: Option<TemperatureWarning>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_warning: Option<LoadWarning>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instrument: Option<Instrument>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement: Option<CardPlacement>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text_template: String,
    #[serde(skip_serializing_if = "disabled")]
    pub text_tabular_digits: bool,
    /// Opt in to equal-width ASCII figures in supported number-and-unit tokens.
    #[serde(skip_serializing_if = "disabled")]
    pub text_tabular_units: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_sum: Option<TextSum>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_letter: Option<char>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<crate::image_card::ImageCard>,
}
fn classic_style(s: &CardStyle) -> bool {
    *s == CardStyle::Classic
}
fn enabled(v: &bool) -> bool {
    *v
}
fn disabled(v: &bool) -> bool {
    !*v
}
impl Default for Card {
    fn default() -> Self {
        Self {
            metric: Metric::Cpu,
            span: 1,
            visible: true,
            locked: false,
            accent: [110, 183, 254, 255],
            style: CardStyle::Classic,
            show_bar: true,
            show_details: true,
            show_divider: false,
            border: None,
            progress: None,
            highlight: None,
            temperature_warning: None,
            load_warning: None,
            instrument: None,
            placement: None,
            text_template: String::new(),
            text_tabular_digits: false,
            text_tabular_units: false,
            text_sum: None,
            disk_letter: None,
            image: None,
        }
    }
}
impl Card {
    fn valid_template(&self) -> bool {
        if self.metric != Metric::Text {
            return self.text_template.is_empty()
                && self.text_sum.is_none()
                && !self.text_tabular_digits
                && !self.text_tabular_units;
        }
        self.instrument.is_none()
            && self.text_template.chars().count() <= TEXT_TEMPLATE_LIMIT
            && self.text_template.chars().all(is_template_char)
    }

    pub fn fan_role(&self) -> Option<FanRole> {
        self.instrument
            .as_ref()
            .filter(|_| self.metric == Metric::Fan)
            .and_then(|item| item.fan_role)
    }

    pub fn metric(metric: Metric) -> Self {
        let accent = match metric {
            Metric::Fan => [0, 212, 178, 255],
            Metric::Text => [168, 194, 232, 255],
            Metric::SystemPower => [247, 191, 97, 255],
            Metric::Cpu => [110, 183, 254, 255],
            Metric::Gpu => [199, 161, 255, 255],
            Metric::Memory => [104, 223, 196, 255],
            Metric::Network => [252, 181, 104, 255],
            Metric::Disk => [135, 215, 190, 255],
            Metric::Music => [246, 153, 204, 255],
            Metric::Clock => [123, 186, 250, 255],
            Metric::Image => [105, 188, 193, 255],
            Metric::Spectrum => [106, 213, 202, 255],
        };
        Self {
            metric,
            image: (metric == Metric::Image).then(crate::image_card::ImageCard::default),
            span: 1,
            accent,
            text_template: if metric == Metric::Text {
                DEFAULT_TEXT_TEMPLATE.into()
            } else {
                String::new()
            },
            instrument: match metric {
                Metric::Fan => Some(Instrument {
                    shape: InstrumentShape::Dial,
                    ..Instrument::default()
                }),
                Metric::SystemPower => Some(Instrument::default()),
                _ => None,
            },
            ..Self::default()
        }
    }

    pub fn instrument(metric: Metric, shape: InstrumentShape) -> Self {
        Self {
            instrument: Some(Instrument {
                shape,
                ..Instrument::default()
            }),
            ..Self::metric(metric)
        }
    }
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    #[default]
    Off,
    Grid,
    Wave,
    Stars,
    Aurora,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SensorSource {
    #[default]
    Auto,
    Basic,
    Hwinfo,
    Adlx,
    Nvml,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Sensors {
    pub source: SensorSource,
    pub interval_ms: u16,
    #[serde(skip_serializing_if = "port_disabled")]
    pub lhm_port: u16,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub lhm_gpu_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adlx_gpu_id: Option<i32>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub nvml_gpu_uuid: String,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub calibration: crate::calibration::Calibrations,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub smooth_display: bool,
}
impl Sensors {
    /// Provider and device settings, independent of polling and display transforms.
    pub fn same_provider_selection(&self, other: &Self) -> bool {
        self.source == other.source
            && self.lhm_port == other.lhm_port
            && self.lhm_gpu_id == other.lhm_gpu_id
            && self.adlx_gpu_id == other.adlx_gpu_id
            && self.nvml_gpu_uuid == other.nvml_gpu_uuid
    }

    pub fn same_acquisition(&self, other: &Self) -> bool {
        self.interval_ms == other.interval_ms && self.same_provider_selection(other)
    }

    pub fn sample_interval(&self) -> Duration {
        Duration::from_millis(u64::from(self.interval_ms))
    }

    pub fn stale_after(&self) -> Duration {
        (self.sample_interval() * 3).max(Duration::from_secs(5))
    }
}
fn port_disabled(port: &u16) -> bool {
    *port == 0
}
impl Default for Sensors {
    fn default() -> Self {
        Self {
            source: SensorSource::Auto,
            interval_ms: 1000,
            lhm_port: 0,
            lhm_gpu_id: String::new(),
            adlx_gpu_id: None,
            nvml_gpu_uuid: String::new(),
            calibration: Default::default(),
            smooth_display: false,
        }
    }
}
/// Per-display output correction; not part of a portable theme.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct DisplayColor {
    pub contrast_pct: u8,
    pub gamma_pct: u8,
}
impl DisplayColor {
    pub const CONTRAST: std::ops::RangeInclusive<u8> = 50..=150;
    pub const GAMMA: std::ops::RangeInclusive<u8> = 50..=200;

    pub const fn is_identity(&self) -> bool {
        self.contrast_pct == 100 && self.gamma_pct == 100
    }

    fn valid(&self) -> bool {
        Self::CONTRAST.contains(&self.contrast_pct) && Self::GAMMA.contains(&self.gamma_pct)
    }
}
impl Default for DisplayColor {
    fn default() -> Self {
        Self {
            contrast_pct: 100,
            gamma_pct: 100,
        }
    }
}

/// Local-time software output levels; not part of a portable theme.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct NightDimming {
    pub enabled: bool,
    pub start_hour: u8,
    pub start_minute: u8,
    pub end_hour: u8,
    pub end_minute: u8,
    pub brightness_pct: u8,
}
impl NightDimming {
    pub const BRIGHTNESS: std::ops::RangeInclusive<u8> = 5..=100;

    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    fn valid(&self) -> bool {
        self.start_hour < 24
            && self.end_hour < 24
            && self.start_minute < 60
            && self.end_minute < 60
            && Self::BRIGHTNESS.contains(&self.brightness_pct)
    }

    pub fn scheduled(&self) -> bool {
        self.enabled
            && self.brightness_pct < 100
            && (self.start_hour, self.start_minute) != (self.end_hour, self.end_minute)
    }

    /// Half-open local wall-clock interval, wrapping at midnight when needed.
    pub fn brightness_at(&self, hour: u8, minute: u8) -> u8 {
        let now = (hour, minute);
        let start = (self.start_hour, self.start_minute);
        let end = (self.end_hour, self.end_minute);
        let in_window = if start < end {
            start <= now && now < end
        } else {
            start <= now || now < end
        };
        if self.scheduled() && in_window {
            self.brightness_pct
        } else {
            100
        }
    }
}
impl Default for NightDimming {
    fn default() -> Self {
        Self {
            enabled: false,
            start_hour: 22,
            start_minute: 0,
            end_hour: 7,
            end_minute: 0,
            brightness_pct: 50,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Display {
    pub fps: u8,
    pub flip: bool,
    pub dirty_check: bool,
    pub clear_on_exit: bool,
    #[serde(skip_serializing_if = "disabled")]
    pub blank_on_lock: bool,
    #[serde(skip_serializing_if = "disabled")]
    pub blank_on_sleep: bool,
    #[serde(skip_serializing_if = "disabled")]
    pub grid_snap: bool,
    #[serde(skip_serializing_if = "DisplayColor::is_identity")]
    pub color: DisplayColor,
    #[serde(skip_serializing_if = "NightDimming::is_default")]
    pub night_dimming: NightDimming,
    #[serde(skip_serializing_if = "disabled")]
    pub volume_banner: bool,
    #[serde(skip_serializing_if = "disabled")]
    pub output_route_banner: bool,
}
impl Default for Display {
    fn default() -> Self {
        Self {
            fps: 1,
            flip: false,
            dirty_check: true,
            clear_on_exit: true,
            blank_on_lock: false,
            blank_on_sleep: false,
            grid_snap: false,
            color: DisplayColor::default(),
            night_dimming: NightDimming::default(),
            volume_banner: false,
            output_route_banner: false,
        }
    }
}
/// Opt-in opaque background, with coordinates relative to the output canvas
/// in thousandths. Radial radius is relative to the shorter side.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BackgroundGradient {
    Linear {
        colors: [[u8; 3]; 2],
        start: [u16; 2],
        end: [u16; 2],
    },
    Radial {
        colors: [[u8; 3]; 2],
        center: [u16; 2],
        radius: u16,
    },
}
impl BackgroundGradient {
    pub fn raster(self) -> Option<CanvasGradient> {
        match self {
            Self::Linear { colors, start, end } => CanvasGradient::linear(start, end, colors),
            Self::Radial {
                colors,
                center,
                radius,
            } => CanvasGradient::radial(center, radius, colors),
        }
    }
}
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperFit {
    #[default]
    Cover,
    Contain,
}
impl WallpaperFit {
    fn is_cover(&self) -> bool {
        *self == Self::Cover
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Background {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub solid: Option<[u8; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gradient: Option<BackgroundGradient>,
    #[serde(skip_serializing_if = "disabled")]
    pub light_lcd: bool,
    pub crop: [u16; 4],
    #[serde(skip_serializing_if = "WallpaperFit::is_cover")]
    pub wallpaper_fit: WallpaperFit,
    pub blur: u8,
    pub dim: u8,
    pub effect: Effect,
    pub effect_fps: u8,
    pub effect_speed: u8,
    pub effect_opacity: u8,
    pub pause_fullscreen: bool,
}
impl Default for Background {
    fn default() -> Self {
        Self {
            path: String::new(),
            solid: None,
            gradient: None,
            light_lcd: false,
            crop: [0, 0, 10000, 10000],
            wallpaper_fit: WallpaperFit::Cover,
            blur: 0,
            dim: 28,
            effect: Effect::Off,
            effect_fps: 10,
            effect_speed: 3,
            effect_opacity: 40,
            pause_fullscreen: true,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    pub name: String,
    pub cards: Vec<Card>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual: Option<PresetVisual>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PresetVisual {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_font: Option<crate::theme_package::ThemeFont>,
    pub background: Background,
    pub flip: bool,
}
impl Preset {
    /// Optional native counterpart to the reference canvas. Never replaces a user's layout.
    pub fn midnight_aurora() -> Self {
        let cards = [
            (Metric::Cpu, [90, 200, 250, 255]),
            (Metric::Gpu, [52, 199, 89, 255]),
            (Metric::Network, [175, 82, 222, 255]),
        ]
        .into_iter()
        .map(|(metric, accent)| Card {
            accent,
            ..Card::metric(metric)
        })
        .collect();
        Self {
            name: "午夜极光 Pro".into(),
            cards,
            visual: Some(PresetVisual {
                theme_font: None,
                background: Background {
                    effect: Effect::Aurora,
                    effect_opacity: 90,
                    dim: 15,
                    ..Background::default()
                },
                flip: false,
            }),
        }
    }
    /// Opt-in arrangement matching the new workbench reference. It does not
    /// override the saved configuration or synthesize any hardware readings.
    pub fn instrument_dashboard() -> Self {
        use InstrumentShape::{Asymmetric, Capsule, Dial, Ring};
        let place = |metric, shape, x, y, width, height| {
            let mut card = Card::instrument(metric, shape);
            card.placement = Some(CardPlacement {
                x,
                y,
                width,
                height,
            });
            card
        };
        let mut fan = place(Metric::Fan, Dial, 18, 33, 235, 296);
        fan.progress = Some([110, 183, 254, 255]);
        fan.instrument
            .as_mut()
            .expect("instrumented fan")
            .tick_color = Some([0, 212, 178, 255]);
        let mut cpu = place(Metric::Cpu, Dial, 260, 34, 223, 296);
        let dial = cpu.instrument.as_mut().expect("instrumented CPU");
        dial.arc = DialArc::Deg270;
        dial.center_icon = false;
        dial.ticks = false;
        let gpu = place(Metric::Gpu, Capsule, 493, 33, 280, 144);
        let mut memory = place(Metric::Memory, Ring, 782, 33, 164, 170);
        let ring = memory.instrument.as_mut().expect("instrumented memory");
        ring.arc = DialArc::Deg360;
        ring.center_icon = false;
        ring.ticks = false;
        let mut network = place(Metric::Network, Asymmetric, 501, 194, 444, 146);
        network.progress = Some([110, 183, 254, 255]);
        Self {
            name: "异形全能监控".into(),
            cards: vec![fan, cpu, gpu, memory, network],
            visual: Some(PresetVisual {
                theme_font: None,
                background: Background {
                    solid: Some([11, 24, 39]),
                    dim: 0,
                    effect: Effect::Grid,
                    effect_opacity: 32,
                    ..Background::default()
                },
                flip: false,
            }),
        }
    }

    fn amber_clock() -> Self {
        let clock = Card {
            style: CardStyle::Glass,
            placement: Some(CardPlacement {
                x: 368,
                y: 125,
                width: 224,
                height: 110,
            }),
            show_bar: false,
            border: Some([119, 87, 53, 255]),
            highlight: Some([255, 221, 170, 255]),
            ..Card::metric(Metric::Clock)
        };
        Self {
            name: "暖金桌钟".into(),
            cards: vec![clock],
            visual: Some(PresetVisual {
                theme_font: None,
                background: Background {
                    gradient: Some(BackgroundGradient::Radial {
                        colors: [[62, 40, 25], [16, 15, 16]],
                        center: [500, 500],
                        radius: 850,
                    }),
                    dim: 0,
                    ..Background::default()
                },
                flip: false,
            }),
        }
    }

    fn jade_stack() -> Self {
        let mut cpu = Card::instrument(Metric::Cpu, InstrumentShape::Ring);
        cpu.placement = Some(CardPlacement {
            x: 20,
            y: 39,
            width: 312,
            height: 302,
        });
        cpu.progress = Some([109, 231, 196, 255]);
        let accent = [
            (Metric::Gpu, [151, 218, 255, 255]),
            (Metric::Memory, [125, 232, 189, 255]),
            (Metric::Network, [211, 234, 155, 255]),
        ];
        let mut cards = vec![cpu];
        cards.extend(
            accent
                .into_iter()
                .zip([39, 143, 247])
                .map(|((metric, accent), y)| Card {
                    style: CardStyle::Glass,
                    placement: Some(CardPlacement {
                        x: 344,
                        y,
                        width: 596,
                        height: 94,
                    }),
                    accent,
                    highlight: Some(accent),
                    ..Card::metric(metric)
                }),
        );
        Self {
            name: "青岚纵列".into(),
            cards,
            visual: Some(PresetVisual {
                theme_font: None,
                background: Background {
                    gradient: Some(BackgroundGradient::Linear {
                        colors: [[11, 26, 42], [18, 57, 51]],
                        start: [0, 0],
                        end: [1000, 1000],
                    }),
                    dim: 0,
                    ..Background::default()
                },
                flip: false,
            }),
        }
    }

    fn reference_tile(
        metric: Metric,
        style: CardStyle,
        [x, y, width, height]: [u16; 4],
        accent: [u8; 4],
    ) -> Card {
        Card {
            placement: Some(CardPlacement {
                x,
                y,
                width,
                height,
            }),
            style,
            accent,
            highlight: Some(accent),
            ..Card::metric(metric)
        }
    }

    fn paper_daybook() -> Self {
        let mut clock = Self::reference_tile(
            Metric::Clock,
            CardStyle::Minimal,
            [32, 32, 896, 80],
            [81, 57, 43, 255],
        );
        clock.show_bar = false;
        let storage = Self::reference_tile(
            Metric::Disk,
            CardStyle::Glass,
            [32, 126, 440, 210],
            [147, 75, 42, 255],
        );
        let memory = Self::reference_tile(
            Metric::Memory,
            CardStyle::Glass,
            [488, 126, 440, 210],
            [62, 105, 85, 255],
        );
        Self {
            name: "纸墨一页".into(),
            cards: vec![clock, storage, memory],
            visual: Some(PresetVisual {
                theme_font: None,
                background: Background {
                    gradient: Some(BackgroundGradient::Linear {
                        colors: [[249, 242, 221], [216, 200, 170]],
                        start: [0, 0],
                        end: [1000, 1000],
                    }),
                    light_lcd: true,
                    dim: 0,
                    ..Background::default()
                },
                flip: false,
            }),
        }
    }

    fn copper_power_desk() -> Self {
        let dial = |metric, x, color| {
            let mut card = Card::instrument(metric, InstrumentShape::Dial);
            card.placement = Some(CardPlacement {
                x,
                y: 36,
                width: 278,
                height: 288,
            });
            card.highlight = Some(color);
            card.progress = Some(color);
            card
        };
        let mut watts = Self::reference_tile(
            Metric::SystemPower,
            CardStyle::Glass,
            [327, 84, 306, 192],
            [255, 220, 151, 255],
        );
        watts.border = Some([158, 81, 59, 255]);
        Self {
            name: "赤铜功耗台".into(),
            cards: vec![
                dial(Metric::Cpu, 31, [254, 161, 99, 255]),
                watts,
                dial(Metric::Gpu, 651, [251, 118, 128, 255]),
            ],
            visual: Some(PresetVisual {
                theme_font: None,
                background: Background {
                    gradient: Some(BackgroundGradient::Radial {
                        colors: [[91, 44, 40], [19, 15, 22]],
                        center: [510, 440],
                        radius: 780,
                    }),
                    dim: 0,
                    ..Background::default()
                },
                flip: false,
            }),
        }
    }

    fn indigo_traffic() -> Self {
        let mut cards: Vec<_> = [
            (Metric::Cpu, [170, 172, 255, 255]),
            (Metric::Gpu, [245, 166, 239, 255]),
            (Metric::Memory, [135, 229, 223, 255]),
        ]
        .into_iter()
        .zip([24, 333, 642])
        .map(|((metric, accent), x)| {
            Self::reference_tile(metric, CardStyle::Glass, [x, 32, 294, 103], accent)
        })
        .collect();
        let mut network = Self::reference_tile(
            Metric::Network,
            CardStyle::Trend,
            [24, 151, 912, 189],
            [185, 169, 255, 255],
        );
        network.show_bar = false;
        network.border = Some([89, 70, 150, 255]);
        cards.push(network);
        Self {
            name: "靛紫网潮".into(),
            cards,
            visual: Some(PresetVisual {
                theme_font: None,
                background: Background {
                    gradient: Some(BackgroundGradient::Linear {
                        colors: [[21, 24, 55], [64, 32, 82]],
                        start: [0, 0],
                        end: [1000, 1000],
                    }),
                    dim: 0,
                    ..Background::default()
                },
                flip: false,
            }),
        }
    }

    pub fn reference_themes() -> Vec<Self> {
        use {CardStyle::*, Effect::*, Metric::*};
        let make = |name: &str,
                    base: [u8; 3],
                    effect: Effect,
                    light: bool,
                    cards: &[(Metric, u8, CardStyle, [u8; 3])]| {
            let cards = cards
                .iter()
                .map(|&(m, span, style, [r, g, b])| Card {
                    span,
                    style,
                    accent: [r, g, b, 255],
                    show_bar: style != Gauge,
                    show_divider: style != Minimal,
                    ..Card::metric(m)
                })
                .collect();
            Self {
                name: name.into(),
                cards,
                visual: Some(PresetVisual {
                    theme_font: None,
                    background: Background {
                        solid: Some(base),
                        effect,
                        light_lcd: light,
                        dim: if light { 0 } else { 15 },
                        ..Background::default()
                    },
                    flip: false,
                }),
            }
        };
        vec![
            Self::midnight_aurora(),
            Self::instrument_dashboard(),
            make(
                "Apple 极简银白",
                [238, 242, 247],
                Off,
                true,
                &[
                    (Cpu, 1, Glass, [0, 122, 255]),
                    (Gpu, 1, Glass, [52, 199, 89]),
                    (Memory, 1, Glass, [175, 82, 222]),
                ],
            ),
            make(
                "深空黑监控台",
                [17, 17, 19],
                Grid,
                false,
                &[
                    (Cpu, 1, Gauge, [0, 122, 255]),
                    (Gpu, 1, Gauge, [255, 149, 0]),
                    (Memory, 1, Minimal, [245, 245, 247]),
                ],
            ),
            make(
                "桌面黑胶唱片机",
                [22, 17, 24],
                Wave,
                false,
                &[
                    (Music, 2, Glass, [255, 45, 85]),
                    (Gpu, 1, Gauge, [255, 149, 0]),
                ],
            ),
            make(
                "星尘微光",
                [12, 16, 24],
                Stars,
                false,
                &[
                    (Cpu, 1, Gauge, [175, 82, 222]),
                    (Gpu, 1, Gauge, [90, 200, 250]),
                    (Clock, 1, Minimal, [245, 245, 247]),
                ],
            ),
            make(
                "纯净数字时钟",
                [18, 19, 22],
                Off,
                false,
                &[
                    (Clock, 2, Minimal, [245, 245, 247]),
                    (Cpu, 1, Glass, [0, 122, 255]),
                ],
            ),
            Self::amber_clock(),
            Self::jade_stack(),
            Self::paper_daybook(),
            Self::copper_power_desk(),
            Self::indigo_traffic(),
        ]
    }
    pub fn capture(name: String, config: &Config) -> Self {
        Self {
            name,
            cards: config.cards.clone(),
            visual: Some(PresetVisual {
                theme_font: config.theme_font,
                background: config.background.clone(),
                flip: config.display.flip,
            }),
        }
    }
    pub fn apply(&self, config: &mut Config) {
        config.cards.clone_from(&self.cards);
        if let Some(visual) = &self.visual {
            config.background.clone_from(&visual.background);
            config.theme_font = visual.theme_font;
            config.display.flip = visual.flip;
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme_font: Option<crate::theme_package::ThemeFont>,
    pub display: Display,
    pub background: Background,
    pub sensor: Sensors,
    pub cards: Vec<Card>,
    pub presets: Vec<Preset>,
    #[serde(skip_serializing_if = "PageRotation::is_default")]
    pub page_rotation: PageRotation,
    #[serde(skip_serializing_if = "AppPages::is_default")]
    pub app_pages: AppPages,
}
impl Default for Config {
    fn default() -> Self {
        let full = [Metric::Cpu, Metric::Gpu, Metric::Memory, Metric::Network]
            .into_iter()
            .map(Card::metric)
            .collect::<Vec<_>>();
        let mut music = full.clone();
        music.push(Card {
            span: 2,
            ..Card::metric(Metric::Music)
        });
        let wide = vec![
            Card {
                span: 3,
                ..Card::metric(Metric::Cpu)
            },
            Card {
                span: 3,
                ..Card::metric(Metric::Memory)
            },
        ];
        Self {
            display: Display::default(),
            theme_font: None,
            background: Background::default(),
            sensor: Sensors::default(),
            page_rotation: PageRotation::default(),
            app_pages: AppPages::default(),
            cards: full.clone(),
            presets: vec![
                Preset {
                    name: "全能监控".into(),
                    cards: full,
                    visual: None,
                },
                Preset {
                    name: "监控 + 音乐".into(),
                    cards: music,
                    visual: None,
                },
                Preset {
                    name: "双大卡".into(),
                    cards: wide,
                    visual: None,
                },
            ],
        }
    }
}
fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}
impl Background {
    fn validate(&self) -> io::Result<()> {
        let b = self;
        let [x, y, w, h] = b.crop;
        if b.blur > 20
            || b.dim > 90
            || !(1..=15).contains(&b.effect_fps)
            || !(1..=10).contains(&b.effect_speed)
            || b.effect_opacity > 100
            || w == 0
            || h == 0
            || x as u32 + w as u32 > 10000
            || y as u32 + h as u32 > 10000
        {
            return Err(invalid("配置数值超出范围"));
        }
        if b.gradient
            .is_some_and(|gradient| gradient.raster().is_none())
        {
            return Err(invalid("背景渐变坐标或半径无效"));
        }
        if b.path.len() > 2048
            || b.path.contains("://")
            || b.path.starts_with("//")
            || b.path.starts_with("\\\\")
            || b.path.contains('\0')
        {
            return Err(invalid("背景仅接受本地路径"));
        }
        Ok(())
    }
}
impl Config {
    pub fn validate(&self) -> io::Result<()> {
        self.background.validate()?;
        if !self.app_pages.valid() {
            return Err(invalid("前台应用规则需要唯一的 .exe 文件名和有效页名称"));
        }
        if !self.display.color.valid() {
            return Err(invalid("输出对比度或 Gamma 超出范围"));
        }
        if !self.display.night_dimming.valid() {
            return Err(invalid("夜间调暗时间或亮度超出范围"));
        }
        if !self.page_rotation.valid() {
            return Err(invalid("画布页轮播间隔或页名称无效"));
        }
        if !(1..=5).contains(&self.display.fps) || !(1000..=5000).contains(&self.sensor.interval_ms)
        {
            return Err(invalid("配置数值超出范围"));
        }
        if !self.sensor.lhm_gpu_id.is_empty() && !lhm_id_valid(&self.sensor.lhm_gpu_id) {
            return Err(invalid("LibreHardwareMonitor 显卡 ID 无效"));
        }
        if !self.sensor.nvml_gpu_uuid.is_empty() && !nvml_uuid_valid(&self.sensor.nvml_gpu_uuid) {
            return Err(invalid("NVIDIA NVML 显卡 UUID 无效"));
        }
        if self
            .cards
            .iter()
            .chain(self.presets.iter().flat_map(|p| &p.cards))
            .any(|card| {
                card.temperature_warning.is_some_and(|rule| {
                    !card.metric.supports_temperature_warning()
                        || !TemperatureWarning::RANGE_C.contains(&rule.threshold_c)
                })
            })
        {
            return Err(invalid("副屏高温变色仅用于 CPU/GPU 卡片，阈值为 20–150 °C"));
        }
        let valid_cards = |c: &[Card]| {
            !c.is_empty()
                && c.len() <= 9
                && c.iter().all(|x| {
                    (1..=3).contains(&x.span)
                        && x.placement.is_none_or(CardPlacement::valid)
                        && x.valid_template()
                        && x.load_warning.is_none_or(|rule| {
                            x.metric.supports_temperature_warning()
                                && LoadWarning::RANGE_PERCENT.contains(&rule.threshold_percent)
                        })
                        && x.disk_letter
                            .is_none_or(|d| x.metric == Metric::Disk && d.is_ascii_uppercase())
                        && x.image
                            .as_ref()
                            .is_none_or(|image| x.metric == Metric::Image && image.valid())
                        && x.instrument.as_ref().is_none_or(|item| {
                            (item.fan_role.is_none()
                                || (x.metric == Metric::Fan && item.fan_id.is_some()))
                                && item.fan_id.as_deref().is_none_or(|id| {
                                    !id.is_empty()
                                        && id.len() <= 96
                                        && !id.chars().any(char::is_control)
                                })
                        })
                })
                && layout(c).1 <= 4
        };
        if !valid_cards(&self.cards) || self.presets.len() > 12 {
            return Err(invalid("布局至少一张卡片，最多四行、九张卡片、12 个预设"));
        }
        for (i, p) in self.presets.iter().enumerate() {
            if p.name.trim().is_empty()
                || p.name.len() > 80
                || !valid_cards(&p.cards)
                || self.presets[..i].iter().any(|a| a.name == p.name)
            {
                return Err(invalid("无效或重复的预设"));
            }
            if let Some(visual) = &p.visual {
                visual.background.validate()?;
            }
        }
        Ok(())
    }
    pub fn load(p: &Path) -> io::Result<Self> {
        let f = match File::open(p) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let mut buf = String::new();
        f.take((MAX_CONFIG + 1) as u64).read_to_string(&mut buf)?;
        if buf.len() > MAX_CONFIG {
            return Err(invalid("配置过大"));
        }
        let c: Self = toml::from_str(&buf).map_err(|e| invalid(e.to_string()))?;
        c.validate()?;
        Ok(c)
    }
    pub fn save(&self, p: &Path) -> io::Result<()> {
        atomic_write(p, self.to_toml()?.as_bytes())
    }
    pub fn to_toml(&self) -> io::Result<String> {
        self.validate()?;
        let text = toml::to_string_pretty(self).map_err(|e| invalid(e.to_string()))?;
        if text.len() > MAX_CONFIG {
            return Err(invalid("配置过大"));
        }
        Ok(text)
    }
}
pub fn nvml_uuid_valid(id: &str) -> bool {
    let Some(uuid) = id.strip_prefix("GPU-") else {
        return false;
    };
    uuid.len() == 36
        && uuid.bytes().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}
pub fn lhm_id_valid(id: &str) -> bool {
    let mut parts = id.split('/');
    parts.next() == Some("")
        && matches!(
            parts.next(),
            Some("gpu-amd" | "gpu-nvidia" | "gpu-intel" | "gpu-intel-integrated")
        )
        && parts.next().is_some_and(|s| {
            (1..=32).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        && parts.next().is_none()
}
pub fn layout(cards: &[Card]) -> (Vec<(u8, u8, u8)>, u8) {
    let (mut row, mut col) = (0, 0);
    let mut out = Vec::with_capacity(cards.len());
    let mut automatic = false;
    for c in cards {
        let span = c.span.clamp(1, 3);
        if c.placement.is_some_and(CardPlacement::valid) {
            // The renderer uses the absolute rectangle for this entry; it does
            // not occupy a cell in the automatic layout.
            out.push((0, 0, span));
            continue;
        }
        automatic = true;
        if col + span > 3 {
            row += 1;
            col = 0;
        }
        out.push((row, col, span));
        col += span;
    }
    (out, if automatic { row + 1 } else { 0 })
}
pub fn default_path() -> io::Result<PathBuf> {
    let exe = env::current_exe()?;
    if let Some(d) = exe.parent().filter(|d| d.join("portable.flag").is_file()) {
        return Ok(d.join("config.toml"));
    }
    if cfg!(windows) {
        return env::var_os("APPDATA")
            .map(PathBuf::from)
            .map(|p| p.join("vk-display/config.toml"))
            .ok_or_else(|| invalid("APPDATA 不可用"));
    }
    let root = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
        .ok_or_else(|| invalid("没有用户配置目录"))?;
    Ok(root.join("vk-display/config.toml"))
}
pub fn random_id() -> io::Result<String> {
    let mut a = [0u8; 16];
    getrandom::fill(&mut a).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(a.iter().map(|b| format!("{b:02x}")).collect())
}
pub fn atomic_write(p: &Path, data: &[u8]) -> io::Result<()> {
    let dir = p.parent().ok_or_else(|| invalid("没有配置目录"))?;
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    if !dir.as_os_str().is_empty() {
        b.create(dir)?;
    }
    let t = dir.join(format!(".vk-{}.tmp", random_id()?));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let res = (|| {
        let mut f = opts.open(&t)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&t, p)
    })();
    if res.is_err() {
        let _ = fs::remove_file(t);
    }
    res
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nvml_uuid_is_optional_and_round_trips_without_changing_auto() {
        let mut c = Config::default();
        assert_eq!(c.sensor.source, SensorSource::Auto);
        assert!(!c.to_toml().unwrap().contains("nvml_gpu_uuid"));
        c.sensor.source = SensorSource::Nvml;
        c.sensor.nvml_gpu_uuid = "GPU-00112233-4455-6677-8899-aabbccddeeff".into();
        assert_eq!(toml::from_str::<Config>(&c.to_toml().unwrap()).unwrap(), c);
        for invalid in [
            "0",
            "MIG-00112233-4455-6677-8899-aabbccddeeff",
            "GPU-00112233-4455-6677-8899-aabbccddeefZ",
        ] {
            c.sensor.nvml_gpu_uuid = invalid.into();
            assert!(c.validate().is_err());
        }
    }
    #[test]
    fn amd_adlx_source_is_opt_in_and_keeps_exact_id() {
        let mut c = Config::default();
        assert_eq!(c.sensor.source, SensorSource::Auto);
        assert_eq!(c.sensor.adlx_gpu_id, None);
        c.sensor.source = SensorSource::Adlx;
        c.sensor.adlx_gpu_id = Some(-15);
        let restored: Config = toml::from_str(&c.to_toml().unwrap()).unwrap();
        assert_eq!(restored.sensor, c.sensor);
    }
    #[test]
    fn lhm_defaults_off_and_never_accepts_an_endpoint_as_an_adapter() {
        let mut config = Config::default();
        assert_eq!(config.sensor.lhm_port, 0);
        assert!(!config.to_toml().unwrap().contains("lhm_port"));
        config.sensor.lhm_port = 8085;
        config.sensor.lhm_gpu_id = "/gpu-intel-integrated/22".into();
        let roundtrip: Config = toml::from_str(&config.to_toml().unwrap()).unwrap();
        assert_eq!(roundtrip, config);
        for invalid_id in [
            "http://127.0.0.1/",
            "/gpu-amd/0/../1",
            "/gpu-amd/",
            "/gpu-amd/含",
        ] {
            config.sensor.lhm_gpu_id = invalid_id.into();
            assert!(config.validate().is_err());
        }
    }
    #[test]
    fn gradient_is_optional_and_validated_for_live_config_and_presets() {
        let mut config = Config::default();
        let legacy = config.to_toml().unwrap();
        assert!(!legacy.contains("gradient"));
        assert_eq!(
            toml::from_str::<Config>(&legacy)
                .unwrap()
                .background
                .gradient,
            None
        );
        let colors = [[3, 17, 91], [210, 12, 24]];
        for gradient in [
            BackgroundGradient::Linear {
                colors,
                start: [0, 500],
                end: [1000, 500],
            },
            BackgroundGradient::Radial {
                colors,
                center: [500, 400],
                radius: 600,
            },
        ] {
            config.background.gradient = Some(gradient);
            let wire = config.to_toml().unwrap();
            assert_eq!(
                toml::from_str::<Config>(&wire).unwrap().background.gradient,
                Some(gradient)
            );
        }
        let mut preset = Preset::capture("渐变".into(), &config);
        preset.visual.as_mut().unwrap().background.gradient = Some(BackgroundGradient::Radial {
            colors,
            center: [500, 1001],
            radius: 100,
        });
        config.presets.push(preset);
        assert!(config.validate().is_err());
        config.presets.pop();
        config.background.gradient = Some(BackgroundGradient::Linear {
            colors,
            start: [500, 500],
            end: [500, 500],
        });
        assert!(config.validate().is_err());
    }

    #[test]
    fn wallpaper_fit_defaults_to_legacy_cover_and_contain_saves_and_reloads() {
        let old: Config = toml::from_str(
            "[background]\npath = 'wallpaper.png'\ncrop = [20, 30, 9000, 8000]\nblur = 4\ndim = 32\n",
        ).unwrap();
        assert_eq!(old.background.wallpaper_fit, WallpaperFit::Cover);
        assert!(!old.to_toml().unwrap().contains("wallpaper_fit"));
        let dir = std::env::temp_dir().join(random_id().unwrap());
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("working.toml");
        let mut draft = old;
        draft.background.wallpaper_fit = WallpaperFit::Contain;
        draft
            .presets
            .push(Preset::capture("完整壁纸".into(), &draft));
        draft.save(&path).unwrap();
        let restored = Config::load(&path).unwrap();
        assert_eq!(restored, draft);
        let mut target = Config::default();
        restored.presets.last().unwrap().apply(&mut target);
        assert_eq!(target.background, draft.background);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn visual_preset_persists_and_applies_only_visual_fields() {
        let mut c = Config::default();
        c.background.crop = [20, 30, 9000, 8000];
        c.background.effect = Effect::Stars;
        c.background.gradient = Some(BackgroundGradient::Radial {
            colors: [[0, 40, 70], [25, 1, 32]],
            center: [300, 250],
            radius: 200,
        });
        c.background.path = "wallpaper.png".into();
        c.cards[0].accent = [10, 20, 30, 255];
        c.display.flip = true;
        c.presets.push(Preset::capture("夜间".into(), &c));
        let decoded: Config = toml::from_str(&c.to_toml().unwrap()).unwrap();
        assert_eq!(decoded, c);
        let mut target = Config::default();
        target.sensor.interval_ms = 4000;
        target.display.fps = 4;
        target.display.clear_on_exit = false;
        let sensors = target.sensor.clone();
        decoded.presets.last().unwrap().apply(&mut target);
        assert_eq!(target.background, c.background);
        assert_eq!(target.cards, c.cards);
        assert!(target.display.flip && !target.display.clear_on_exit);
        assert_eq!(target.display.fps, 4);
        assert_eq!(target.sensor, sensors);
    }
    #[test]
    fn old_preset_changes_cards_without_resetting_visuals() {
        let p: Preset = toml::from_str("name = 'old'\n[[cards]]\nmetric = 'gpu'\n").unwrap();
        assert!(p.visual.is_none());
        let mut c = Config::default();
        c.display.flip = true;
        c.background.dim = 67;
        p.apply(&mut c);
        assert_eq!(c.cards[0].metric, Metric::Gpu);
        assert!(c.display.flip);
        assert_eq!(c.background.dim, 67);
    }
    #[test]
    fn invalid_or_oversized_visual_preset_cannot_be_persisted() {
        let mut c = Config::default();
        c.presets = vec![Preset::capture("bad".into(), &c)];
        c.presets[0].visual.as_mut().unwrap().background.path = "//remote/file".into();
        assert!(c.to_toml().is_err());
        c.presets[0].visual.as_mut().unwrap().background.path = "a".repeat(2048);
        c.presets[0].visual.as_mut().unwrap().background.crop = [9999, 0, 2, 4];
        assert!(c.to_toml().is_err());
        let mut c = Config::default();
        c.background.path = "\\".repeat(2048);
        c.background.path.replace_range(..2, "C:");
        c.presets = (0..12)
            .map(|i| Preset::capture(i.to_string(), &c))
            .collect();
        assert!(c.validate().is_ok());
        assert!(c.to_toml().is_err());
    }
    #[test]
    fn display_color_is_optional_validated_and_not_inherited_from_themes() {
        let mut config: Config = toml::from_str("[display]\nfps = 4\nflip = true\n").unwrap();
        assert!(config.display.color.is_identity());
        assert!(!config.to_toml().unwrap().contains("[display.color]"));
        config.display.color = DisplayColor {
            contrast_pct: 125,
            gamma_pct: 145,
        };
        let saved = config.to_toml().unwrap();
        assert!(saved.contains("[display.color]"));
        assert_eq!(toml::from_str::<Config>(&saved).unwrap(), config);
        let json = serde_json::to_string(&config).unwrap();
        assert_eq!(serde_json::from_str::<Config>(&json).unwrap(), config);
        let mut target = Config::default();
        Preset::capture("Shared".into(), &config).apply(&mut target);
        assert!(target.display.color.is_identity());
        assert!(target.display.flip);
        target.display.color = config.display.color;
        Preset::capture("Neutral".into(), &Config::default()).apply(&mut target);
        assert_eq!(target.display.color, config.display.color);
        assert!(!target.display.flip);

        for (contrast_pct, gamma_pct) in [(49, 100), (151, 100), (100, 49), (100, 201)] {
            config.display.color = DisplayColor {
                contrast_pct,
                gamma_pct,
            };
            assert!(config.to_toml().is_err());
        }
    }

    #[test]
    fn blank_on_lock_defaults_off_and_portable_themes_cannot_change_it() {
        let mut cfg: Config = toml::from_str("[display]\nfps = 3\n").unwrap();
        assert!(!cfg.display.blank_on_lock);
        assert!(!cfg.to_toml().unwrap().contains("blank_on_lock"));
        cfg.display.blank_on_lock = true;
        assert_eq!(
            toml::from_str::<Config>(&cfg.to_toml().unwrap()).unwrap(),
            cfg
        );
        let mut another = Config::default();
        Preset::capture("Personal".into(), &cfg).apply(&mut another);
        assert!(!another.display.blank_on_lock);
        Preset::capture("Default".into(), &another).apply(&mut cfg);
        assert!(cfg.display.blank_on_lock);
    }

    #[test]
    fn sleep_software_blank_defaults_off_and_is_not_a_theme_setting() {
        let mut config: Config = toml::from_str("[display]\nfps = 3\n").unwrap();
        assert!(!config.display.blank_on_sleep);
        assert!(!config.to_toml().unwrap().contains("blank_on_sleep"));
        config.display.blank_on_sleep = true;
        assert_eq!(
            toml::from_str::<Config>(&config.to_toml().unwrap()).unwrap(),
            config
        );
        let mut elsewhere = Config::default();
        Preset::capture("With sleep policy".into(), &config).apply(&mut elsewhere);
        assert!(!elsewhere.display.blank_on_sleep);
        Preset::capture("Default".into(), &elsewhere).apply(&mut config);
        assert!(config.display.blank_on_sleep);
    }

    #[test]
    fn volume_banner_defaults_off_and_is_not_a_theme_setting() {
        let mut config: Config = toml::from_str("[display]\nfps = 3\n").unwrap();
        assert!(!config.display.volume_banner);
        assert!(!config.to_toml().unwrap().contains("volume_banner"));
        config.display.volume_banner = true;
        assert_eq!(
            toml::from_str::<Config>(&config.to_toml().unwrap()).unwrap(),
            config
        );
        let mut elsewhere = Config::default();
        Preset::capture("With volume notice".into(), &config).apply(&mut elsewhere);
        assert!(!elsewhere.display.volume_banner);
        Preset::capture("Default".into(), &elsewhere).apply(&mut config);
        assert!(config.display.volume_banner);
        config.display.volume_banner = false;
        assert!(!config.to_toml().unwrap().contains("volume_banner"));
    }

    #[test]
    fn output_route_banner_is_independent_optional_and_local() {
        let mut config: Config = toml::from_str("[display]\nvolume_banner = true\n").unwrap();
        assert!(config.display.volume_banner);
        assert!(!config.display.output_route_banner);
        assert!(!config.to_toml().unwrap().contains("output_route_banner"));
        config.display.volume_banner = false;
        config.display.output_route_banner = true;
        assert_eq!(
            toml::from_str::<Config>(&config.to_toml().unwrap()).unwrap(),
            config
        );
        let mut other = Config::default();
        Preset::capture("A shared layout".into(), &config).apply(&mut other);
        assert!(!other.display.output_route_banner);
        assert!(!other.display.volume_banner);
    }

    #[test]
    fn night_dimming_is_optional_local_and_obeys_half_open_windows() {
        let mut config: Config = toml::from_str("[display]\nfps = 3\n").unwrap();
        let mut night = config.display.night_dimming;
        assert_eq!(night, NightDimming::default());
        assert_eq!(night.brightness_at(23, 0), 100);
        assert!(
            !config
                .to_toml()
                .unwrap()
                .contains("[display.night_dimming]")
        );

        night.enabled = true;
        night.start_minute = 15;
        night.end_minute = 30;
        night.brightness_pct = 37;
        for (hour, minute, brightness) in [
            (22, 14, 100),
            (22, 15, 37),
            (23, 59, 37),
            (0, 0, 37),
            (7, 29, 37),
            (7, 30, 100),
        ] {
            assert_eq!(night.brightness_at(hour, minute), brightness);
        }
        config.display.night_dimming = night;
        let saved = config.to_toml().unwrap();
        assert!(saved.contains("[display.night_dimming]"));
        assert_eq!(toml::from_str::<Config>(&saved).unwrap(), config);
        let json = serde_json::to_string(&config).unwrap();
        assert_eq!(serde_json::from_str::<Config>(&json).unwrap(), config);

        let mut target = Config::default();
        Preset::capture("Shared".into(), &config).apply(&mut target);
        assert_eq!(target.display.night_dimming, NightDimming::default());
        target.display.night_dimming = night;
        Preset::capture("Other".into(), &Config::default()).apply(&mut target);
        assert_eq!(target.display.night_dimming, night);

        for invalid in [
            NightDimming {
                start_hour: 24,
                ..night
            },
            NightDimming {
                start_minute: 60,
                ..night
            },
            NightDimming {
                end_hour: 24,
                ..night
            },
            NightDimming {
                end_minute: 60,
                ..night
            },
            NightDimming {
                brightness_pct: 4,
                ..night
            },
            NightDimming {
                brightness_pct: 101,
                ..night
            },
        ] {
            config.display.night_dimming = invalid;
            assert!(config.to_toml().is_err());
        }

        night.start_hour = 5;
        assert_eq!(night.brightness_at(5, 14), 100);
        assert_eq!(night.brightness_at(5, 15), 37);
        assert_eq!(night.brightness_at(7, 29), 37);
        assert_eq!(night.brightness_at(7, 30), 100);
        night.start_hour = 7;
        night.start_minute = 30;
        assert_eq!(night.brightness_at(7, 30), 100);
        assert!(!night.scheduled());
        night.enabled = false;
        config.display.night_dimming = night;
        let saved = config.to_toml().unwrap();
        assert_eq!(toml::from_str::<Config>(&saved).unwrap(), config);
    }

    #[test]
    fn layer_flags_preserve_legacy_defaults_and_preset_roundtrip() {
        let old: Preset = toml::from_str("name = 'old'\n[[cards]]\nmetric = 'gpu'\n").unwrap();
        assert!(old.cards[0].visible);
        assert!(!old.cards[0].locked);
        let mut c = Config::default();
        let defaults = c.to_toml().unwrap();
        assert!(!defaults.contains("visible ="));
        assert!(!defaults.contains("locked ="));
        c.cards[0].visible = false;
        c.cards[0].locked = true;
        let preset = Preset::capture("layers".into(), &c);
        c.presets.push(preset);
        let decoded: Config = toml::from_str(&c.to_toml().unwrap()).unwrap();
        assert_eq!(decoded, c);
        let mut restored = Config::default();
        decoded.presets.last().unwrap().apply(&mut restored);
        assert_eq!(restored.cards, c.cards);
    }
    #[test]
    fn distribution_and_validation() {
        let c = Config::default();
        c.validate().unwrap();
        assert_eq!(layout(&c.cards).1, 2);
        let mut bad = c.clone();
        bad.background.crop = [9999, 0, 2, 4];
        assert!(bad.validate().is_err());
        bad = c.clone();
        bad.cards = vec![
            Card {
                span: 3,
                ..Card::default()
            };
            5
        ];
        assert!(bad.validate().is_err());
        bad = c;
        bad.background.path = r"\\server\image.jpg".into();
        assert!(bad.validate().is_err());
    }
    #[test]
    fn atomic_config_and_replace() {
        let p = std::env::temp_dir()
            .join(random_id().unwrap())
            .join("a.toml");
        let mut c = Config::default();
        c.save(&p).unwrap();
        assert_eq!(Config::load(&p).unwrap(), c);
        c.display.fps = 5;
        c.save(&p).unwrap();
        assert_eq!(Config::load(&p).unwrap(), c);
        let mut invalid = c.clone();
        invalid.display.fps = 9;
        assert!(invalid.save(&p).is_err());
        assert_eq!(Config::load(&p).unwrap(), c);
        std::fs::remove_dir_all(p.parent().unwrap()).unwrap();
    }
}

#[cfg(test)]
mod instrument_config_tests {
    use super::*;

    #[test]
    fn fan_roles_require_an_explicit_fan_binding_and_omit_the_key_in_legacy_data() {
        // The v0.1.1 instrument payload before a role was introduced.
        const OLD: &str = r#"{"shape":"dial","arc":"deg270","fan_id":"probe-a","fan_field":"rpm","center_icon":true,"ticks":true}"#;
        let instrument: Instrument = serde_json::from_str(OLD).unwrap();
        assert_eq!(instrument.fan_role, None);
        assert_eq!(serde_json::to_string(&instrument).unwrap(), OLD);

        let mut config = Config {
            cards: vec![Card {
                instrument: Some(instrument),
                ..Card::metric(Metric::Fan)
            }],
            ..Config::default()
        };
        let old_toml = config.to_toml().unwrap();
        assert!(!old_toml.contains("fan_role"));
        assert_eq!(
            toml::from_str::<Config>(&old_toml)
                .unwrap()
                .to_toml()
                .unwrap(),
            old_toml
        );

        config.cards[0].instrument.as_mut().unwrap().fan_role = Some(FanRole::Cpu);
        let paired_toml = config.to_toml().unwrap();
        assert!(paired_toml.contains("fan_role = \"cpu\""));
        assert_eq!(toml::from_str::<Config>(&paired_toml).unwrap(), config);
        assert_eq!(config.cards[0].fan_role(), Some(FanRole::Cpu));

        let mut invalid = config.clone();
        invalid.cards[0].metric = Metric::Gpu;
        assert!(invalid.validate().is_err());
        invalid = config.clone();
        invalid.cards[0].instrument.as_mut().unwrap().fan_id = None;
        assert!(invalid.validate().is_err());
        let mut preset = Preset::capture("bad role".into(), &invalid);
        assert!(preset.cards[0].fan_role().is_some());
        assert!(config.validate().is_ok());
        config.presets.push(preset.clone());
        assert!(config.validate().is_err());
        preset.cards[0].instrument.as_mut().unwrap().fan_id = Some("probe-a".into());
        *config.presets.last_mut().unwrap() = preset;
        assert!(config.validate().is_ok());
    }

    #[test]
    fn built_in_center_glyphs_round_trip_by_stable_key_without_external_inputs() {
        let default = Instrument::default();
        let prior = serde_json::to_value(&default).unwrap();
        assert!(prior.get("center_glyph").is_none());
        assert_eq!(
            serde_json::from_value::<Instrument>(prior).unwrap(),
            default
        );
        for icon in Icon::ALL {
            let mut config = Config {
                cards: vec![Card::instrument(Metric::Cpu, InstrumentShape::Dial)],
                ..Config::default()
            };
            config.cards[0].instrument.as_mut().unwrap().center_glyph = Some(icon);
            config
                .presets
                .push(Preset::capture("Icons".into(), &config));
            assert!(config.validate().is_ok());
            let toml = config.to_toml().unwrap();
            assert!(toml.contains(&format!("center_glyph = \"{}\"", icon.key())));
            assert_eq!(toml::from_str::<Config>(&toml).unwrap(), config);
            let wire = serde_json::to_value(&config).unwrap();
            assert_eq!(wire["cards"][0]["instrument"]["center_glyph"], icon.key());
            assert_eq!(serde_json::from_value::<Config>(wire).unwrap(), config);
        }
        for external in [
            "fan.svg",
            "../fan.svg",
            "https://example.test/fan.svg",
            "<svg/>",
        ] {
            assert!(
                serde_json::from_value::<Instrument>(serde_json::json!({
                    "center_glyph": external
                }))
                .is_err()
            );
        }
    }

    #[test]
    fn legacy_config_omits_new_fields_and_instruments_roundtrip() {
        let mut c = Config::default();
        let before = c.to_toml().unwrap();
        assert!(!before.contains("grid_snap"));
        assert!(!before.contains("instrument"));
        assert!(!before.contains("placement"));
        assert_eq!(toml::from_str::<Config>(&before).unwrap(), c);
        c.display.grid_snap = true;
        c.cards[0] = Card::instrument(Metric::Fan, InstrumentShape::Dial);
        let meter = c.cards[0].instrument.as_mut().unwrap();
        meter.arc = DialArc::Deg180;
        meter.fan_id = Some("provider:board:fan1".into());
        meter.fan_field = FanField::Duty;
        meter.tick_color = Some([0, 212, 178, 255]);
        c.cards[0].placement = Some(CardPlacement {
            x: 25,
            y: 30,
            width: 215,
            height: 290,
        });
        let after = c.to_toml().unwrap();
        assert_eq!(toml::from_str::<Config>(&after).unwrap(), c);
        assert_eq!(layout(&c.cards).1, 1);
        c.cards[0].placement.as_mut().unwrap().width = u16::MAX;
        assert!(c.validate().is_err());
    }
}
