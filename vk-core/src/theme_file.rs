use crate::config::{Config, Preset, atomic_write};
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
const MAX: usize = 64 * 1024;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ThemeFile {
    version: u8,
    theme: Preset,
}

fn invalid(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}
fn local_json(p: &Path) -> io::Result<()> {
    let s = p.to_str().ok_or_else(|| invalid("无法识别主题文件路径"))?;
    if s.starts_with("\\")
        || s.starts_with("//")
        || s.contains("://")
        || !p
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("json"))
    {
        return Err(invalid("仅接受本地 .json 文件"));
    }
    Ok(())
}
fn verify(p: &Preset) -> io::Result<()> {
    if p.name.chars().any(char::is_control) {
        return Err(invalid("主题名含控制字符"));
    }
    if p.visual
        .as_ref()
        .is_some_and(|v| !v.background.path.is_empty())
    {
        return Err(invalid("共享主题不可引用文件路径"));
    }
    Config {
        presets: vec![p.clone()],
        ..Config::default()
    }
    .validate()
}
pub fn import(path: &Path) -> io::Result<Preset> {
    local_json(path)?;
    if !std::fs::symlink_metadata(path)?.is_file() {
        return Err(invalid("主题必须是普通本地文件"));
    }
    let mut raw = Vec::new();
    File::open(path)?
        .take((MAX + 1) as u64)
        .read_to_end(&mut raw)?;
    if raw.len() > MAX {
        return Err(invalid("主题文件超过 64 KiB"));
    }
    let doc: ThemeFile = serde_json::from_slice(&raw).map_err(io::Error::other)?;
    if doc.version != 1 {
        return Err(invalid("不支持这个主题文件版本"));
    }
    verify(&doc.theme)?;
    Ok(doc.theme)
}
pub fn export(path: &Path, mut theme: Preset) -> io::Result<()> {
    local_json(path)?;
    if let Some(v) = &mut theme.visual {
        v.background.path.clear();
    }
    verify(&theme)?;
    let raw =
        serde_json::to_vec_pretty(&ThemeFile { version: 1, theme }).map_err(io::Error::other)?;
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(&raw)?;
    file.sync_all()
}
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Preferences {
    pub favorites: Vec<String>,
    pub appearance: Option<String>,
    pub accent: Option<usize>,
    pub ui_scale: Option<u16>,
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
    fn round_trip_does_not_export_absolute_wallpaper_or_overwrite() {
        let id = crate::config::random_id().unwrap();
        let path = std::env::temp_dir().join(format!("vk-theme-test-{id}.json"));
        let mut theme = Preset::midnight_aurora();
        theme.visual.as_mut().unwrap().background.path = "/private/wallpaper.png".into();
        export(&path, theme.clone()).unwrap();
        let restored = import(&path).unwrap();
        assert!(restored.visual.unwrap().background.path.is_empty());
        assert!(export(&path, theme).is_err());
        std::fs::remove_file(path).unwrap();
    }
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
    fn rejects_theme_requesting_local_file_access() {
        let mut theme = Preset::midnight_aurora();
        theme.visual.as_mut().unwrap().background.path = "image.png".into();
        assert!(verify(&theme).is_err());
        assert!(local_json(Path::new("//remote/share/theme.json")).is_err());
    }
}
