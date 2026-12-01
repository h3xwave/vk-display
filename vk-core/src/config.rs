use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

pub const MAX_CONFIG: usize = 32 * 1024;
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Metric {
    Cpu,
    Gpu,
    Memory,
    Network,
    Music,
}
impl Metric {
    pub const ALL: [Self; 5] = [
        Self::Cpu,
        Self::Gpu,
        Self::Memory,
        Self::Network,
        Self::Music,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU 处理器",
            Self::Gpu => "GPU 显卡",
            Self::Memory => "内存",
            Self::Network => "网络流量",
            Self::Music => "正在播放",
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Card {
    pub metric: Metric,
    pub span: u8,
    pub accent: [u8; 4],
}
impl Default for Card {
    fn default() -> Self {
        Self {
            metric: Metric::Cpu,
            span: 1,
            accent: [110, 183, 254, 255],
        }
    }
}
impl Card {
    pub fn metric(metric: Metric) -> Self {
        let accent = match metric {
            Metric::Cpu => [110, 183, 254, 255],
            Metric::Gpu => [199, 161, 255, 255],
            Metric::Memory => [104, 223, 196, 255],
            Metric::Network => [252, 181, 104, 255],
            Metric::Music => [246, 153, 204, 255],
        };
        Self {
            metric,
            span: 1,
            accent,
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
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SensorSource {
    #[default]
    Auto,
    Basic,
    Hwinfo,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Sensors {
    pub source: SensorSource,
    pub interval_ms: u16,
}
impl Default for Sensors {
    fn default() -> Self {
        Self {
            source: SensorSource::Auto,
            interval_ms: 1000,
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
}
impl Default for Display {
    fn default() -> Self {
        Self {
            fps: 1,
            flip: false,
            dirty_check: true,
            clear_on_exit: true,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Background {
    pub path: String,
    pub crop: [u16; 4],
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
            crop: [0, 0, 10000, 10000],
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
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub display: Display,
    pub background: Background,
    pub sensor: Sensors,
    pub cards: Vec<Card>,
    pub presets: Vec<Preset>,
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
            background: Background::default(),
            sensor: Sensors::default(),
            cards: full.clone(),
            presets: vec![
                Preset {
                    name: "全能监控".into(),
                    cards: full,
                },
                Preset {
                    name: "监控 + 音乐".into(),
                    cards: music,
                },
                Preset {
                    name: "双大卡".into(),
                    cards: wide,
                },
            ],
        }
    }
}
fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}
impl Config {
    pub fn validate(&self) -> io::Result<()> {
        let b = &self.background;
        let [x, y, w, h] = b.crop;
        if !(1..=5).contains(&self.display.fps)
            || b.blur > 20
            || b.dim > 90
            || !(1..=15).contains(&b.effect_fps)
            || !(1..=10).contains(&b.effect_speed)
            || b.effect_opacity > 100
            || w == 0
            || h == 0
            || x as u32 + w as u32 > 10000
            || y as u32 + h as u32 > 10000
            || !(1000..=5000).contains(&self.sensor.interval_ms)
        {
            return Err(invalid("配置数值超出范围"));
        }
        if b.path.len() > 2048
            || b.path.contains("://")
            || b.path.starts_with("//")
            || b.path.starts_with("\\\\")
            || b.path.contains('\0')
        {
            return Err(invalid("背景仅接受本地路径"));
        }
        let valid_cards = |c: &[Card]| {
            !c.is_empty()
                && c.len() <= 9
                && c.iter().all(|x| (1..=3).contains(&x.span))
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
        self.validate()?;
        let text = toml::to_string_pretty(self).map_err(|e| invalid(e.to_string()))?;
        if text.len() > MAX_CONFIG {
            return Err(invalid("配置过大"));
        }
        atomic_write(p, text.as_bytes())
    }
}
pub fn layout(cards: &[Card]) -> (Vec<(u8, u8, u8)>, u8) {
    let (mut row, mut col) = (0, 0);
    let mut out = Vec::with_capacity(cards.len());
    for c in cards {
        let span = c.span.clamp(1, 3);
        if col + span > 3 {
            row += 1;
            col = 0;
        }
        out.push((row, col, span));
        col += span;
    }
    (out, if cards.is_empty() { 0 } else { row + 1 })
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
