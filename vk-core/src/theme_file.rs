use crate::config::{Config, Preset, atomic_write};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};
fn invalid(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}
pub(crate) fn verify_portable(p: &Preset) -> io::Result<()> {
    if p.name.chars().any(char::is_control) {
        return Err(invalid("主题名含控制字符"));
    }
    if p.visual.as_ref().is_some_and(|v| v.theme_font.is_some()) {
        return Err(invalid("共享主题不可引用本机字体"));
    }
    if p.visual
        .as_ref()
        .is_some_and(|v| !v.background.path.is_empty())
    {
        return Err(invalid("共享主题不可引用文件路径"));
    }
    use crate::image_card::ImageSlot;
    if p.cards.iter().any(|card| {
        card.image.as_ref().is_some_and(|image| {
            image.source(ImageSlot::Main).is_some() || image.source(ImageSlot::Alternate).is_some()
        })
    }) {
        return Err(invalid("共享主题不可引用组件图片路径"));
    }
    Config {
        presets: vec![p.clone()],
        ..Config::default()
    }
    .validate()
}
pub(crate) fn strip_local_bindings(theme: &mut Preset) {
    for card in &mut theme.cards {
        crate::monitor::template::strip_local_bindings(&mut card.text_template);
        card.disk_letter = None;
        card.load_warning = None;
        if let Some(instrument) = &mut card.instrument {
            instrument.fan_id = None;
            instrument.fan_role = None;
        }
    }
}
/// Only the static wallpaper encoder gets to use its original path.
/// Dynamic wallpaper caches are local to the sending profile.
pub(crate) fn strip_local_paths(theme: &mut Preset) -> String {
    strip_local_bindings(theme);
    for image in theme
        .cards
        .iter_mut()
        .filter_map(|card| card.image.as_mut())
    {
        image.clear_local_assets();
    }
    theme.visual.as_mut().map_or_else(String::new, |visual| {
        visual.theme_font = None;
        let path = std::mem::take(&mut visual.background.path);
        if crate::video_wallpaper::is_clip(&path) {
            String::new()
        } else {
            path
        }
    })
}

/// Studio-only thresholds. Never sent to the daemon or included in a theme.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AlertRule {
    pub enabled: bool,
    pub threshold: u16,
    pub seconds: u16,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AlertSettings {
    pub cpu: AlertRule,
    pub gpu: AlertRule,
    pub fan: AlertRule,
    pub fan_id: Option<String>,
}

impl Default for AlertSettings {
    fn default() -> Self {
        let off = |threshold| AlertRule {
            enabled: false,
            threshold,
            seconds: 10,
        };
        Self {
            cpu: off(85),
            gpu: off(85),
            fan: off(600),
            fan_id: None,
        }
    }
}

impl AlertSettings {
    pub const TEMPERATURE: std::ops::RangeInclusive<u16> = 20..=120;
    pub const RPM: std::ops::RangeInclusive<u16> = 1..=u16::MAX;
    pub const SECONDS: std::ops::RangeInclusive<u16> = 1..=600;

    fn valid(&self) -> bool {
        Self::TEMPERATURE.contains(&self.cpu.threshold)
            && Self::TEMPERATURE.contains(&self.gpu.threshold)
            && Self::RPM.contains(&self.fan.threshold)
            && [self.cpu, self.gpu, self.fan]
                .iter()
                .all(|r| Self::SECONDS.contains(&r.seconds))
            && self.fan_id.as_ref().map_or(!self.fan.enabled, |id| {
                !id.trim().is_empty()
                    && id.len() <= 96
                    && !id.chars().any(char::is_control)
                    && !id.starts_with("demo:")
            })
    }

    fn is_default(&self) -> bool {
        self == &Self::default()
    }

    // One malformed alert must not discard favorites, scale or appearance.
    fn read<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = serde_json::Value::deserialize(d)?;
        Ok(serde_json::from_value::<Self>(raw)
            .ok()
            .filter(Self::valid)
            .unwrap_or_default())
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Preferences {
    pub favorites: Vec<String>,
    pub appearance: Option<String>,
    pub accent: Option<usize>,
    pub ui_scale: Option<u16>,
    #[serde(
        default,
        deserialize_with = "AlertSettings::read",
        skip_serializing_if = "AlertSettings::is_default"
    )]
    pub alerts: AlertSettings,
}
impl Preferences {
    pub fn path(config: &Path) -> PathBuf {
        config.with_extension("studio.json")
    }
    pub fn load(config: &Path) -> Self {
        let mut data = Vec::new();
        let Some(mut f) = File::open(Self::path(config)).ok().map(|f| f.take(8193)) else {
            return Self::default();
        };
        if f.read_to_end(&mut data).is_err() || data.len() > 8192 {
            return Self::default();
        }
        let mut result: Self = serde_json::from_slice(&data).unwrap_or_default();
        result
            .favorites
            .retain(|s| s.len() <= 80 && !s.is_empty() && !s.chars().any(char::is_control));
        result.favorites.truncate(24);
        result
    }
    pub fn save(&self, config: &Path) -> io::Result<()> {
        if !self.alerts.valid() {
            return Err(invalid("提醒阈值、持续时间或风扇标识无效"));
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        atomic_write(&Self::path(config), &bytes)
    }
    pub fn toggle(&mut self, name: &str) {
        if let Some(i) = self.favorites.iter().position(|p| p == name) {
            self.favorites.remove(i);
        } else if self.favorites.len() < 24 {
            self.favorites.push(name.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restores_appearance_and_starred_themes_after_reopen() {
        let id = crate::config::random_id().unwrap();
        let cfg = std::env::temp_dir().join(format!("vk-studio-prefs-{id}.toml"));
        let mut prefs = Preferences {
            appearance: Some("light".into()),
            accent: Some(2),
            ui_scale: Some(125),
            ..Default::default()
        };
        prefs.toggle("午夜极光 Pro");
        prefs.save(&cfg).unwrap();
        assert_eq!(prefs, Preferences::load(&cfg));
        std::fs::remove_file(Preferences::path(&cfg)).unwrap();
    }
    #[test]
    fn studio_alerts_are_opt_in_and_survive_reopen_without_a_daemon_config() {
        let id = crate::config::random_id().unwrap();
        let cfg = std::env::temp_dir().join(format!("vk-studio-alerts-{id}.toml"));
        let path = Preferences::path(&cfg);
        std::fs::write(
            &path,
            r#"{"appearance":"light","favorites":["A"],"ui_scale":125}"#,
        )
        .unwrap();
        let mut p = Preferences::load(&cfg);
        assert_eq!(p.alerts, AlertSettings::default());
        assert!(!p.alerts.cpu.enabled && !p.alerts.gpu.enabled && !p.alerts.fan.enabled);
        p.alerts.cpu.enabled = true;
        p.alerts.gpu.threshold = 100;
        p.alerts.fan.enabled = true;
        p.alerts.fan_id = Some("lhm:/board/fan/0".into());
        p.alerts.fan.seconds = 15;
        p.save(&cfg).unwrap();
        assert_eq!(p, Preferences::load(&cfg));
        p.alerts.fan.enabled = false;
        p.save(&cfg).unwrap();
        assert_eq!(p, Preferences::load(&cfg));
        assert!(!cfg.exists());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn invalid_alerts_fail_closed_without_discarding_other_preferences() {
        use serde_json::json;
        let mut settings = AlertSettings::default();
        settings.cpu.enabled = true;
        let alerts = serde_json::to_value(&settings).unwrap();
        for (rule, field, bad) in [
            ("cpu", "threshold", json!(121)),
            ("gpu", "threshold", json!(-1)),
            ("fan", "threshold", json!(0)),
            ("fan", "threshold", json!(65536)),
            ("fan", "enabled", json!(true)), // no channel
            ("cpu", "seconds", json!(0)),
            ("gpu", "seconds", json!(601)),
            ("fan", "seconds", json!(1.5)),
            ("cpu", "enabled", json!("true")),
            ("cpu", "seconds", json!(null)),
        ] {
            let mut a = alerts.clone();
            a[rule][field] = bad;
            let prefs: Preferences = serde_json::from_value(json!({
                "alerts": a, "appearance": "light", "favorites": ["A"], "ui_scale": 125
            }))
            .unwrap();
            assert_eq!(prefs.alerts, AlertSettings::default());
            assert_eq!(prefs.appearance.as_deref(), Some("light"));
            assert_eq!(prefs.favorites, ["A"]);
            assert_eq!(prefs.ui_scale, Some(125));
        }
        for id in ["", "  ", "demo:fan-1", "a\nb", &"x".repeat(97)] {
            settings.fan_id = Some(id.into());
            assert!(!settings.valid());
        }
    }

    #[test]
    fn rejects_theme_requesting_local_file_access() {
        let mut theme = Preset::midnight_aurora();
        theme.visual.as_mut().unwrap().background.path = "image.png".into();
        assert!(verify_portable(&theme).is_err());
    }
}
