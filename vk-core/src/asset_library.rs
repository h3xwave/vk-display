//! Explicit local bookmarks. These live beside one profile, never in a
//! visual preset, the IPC configuration, a shared theme or a support report.
use crate::image_card::ImageSlot;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{self, Read},
    path::{Component, Path},
};

pub const LIMIT: usize = 64;
pub const NAME_LIMIT: usize = 48;
const BYTE_LIMIT: u64 = 320 * 1024;
const SUFFIX: &str = ".assets.json";
const MARK: &str = "vk-display-assets";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Png,
    Svg,
    Gif,
    Wallpaper,
    Clip,
    Font,
}

impl Kind {
    /// A clip is an already-imported, profile-local cache, not the source
    /// movie. A bookmark never asks the backend to convert or fetch a file.
    pub fn of(path: &str) -> Option<Self> {
        if path.is_empty()
            || path.len() > 2048
            || path.chars().any(char::is_control)
            || path.contains("://")
            || path.starts_with("//")
            || path.starts_with(r"\\")
            || path.split(['/', '\\']).any(|s| s == "..")
        {
            return None;
        }
        let p = Path::new(path);
        if crate::video_wallpaper::is_cache_ref(path) {
            return Some(Self::Clip);
        }
        if !p.is_absolute() || p.components().any(|part| part == Component::ParentDir) {
            return None;
        }
        let ext = p.extension()?.to_str()?;
        #[cfg(windows)]
        if !crate::local_file::windows_path_with_extension(path, ext) {
            return None;
        }
        Some(match ext.to_ascii_lowercase().as_str() {
            "png" => Self::Png,
            "gif" => Self::Gif,
            "svg" => Self::Svg,
            "ttf" => Self::Font,
            "jpg" | "jpeg" | "bmp" | "webp" => Self::Wallpaper,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    Card(ImageSlot),
    Wallpaper,
    Font,
}

impl Target {
    pub fn permits(self, kind: Kind) -> bool {
        match self {
            Self::Card(slot) => {
                kind == Kind::Png
                    || (cfg!(windows) && kind == Kind::Svg)
                    || (slot == ImageSlot::Main
                        && (kind == Kind::Gif || cfg!(windows) && kind == Kind::Clip))
            }
            Self::Wallpaper => matches!(kind, Kind::Png | Kind::Wallpaper | Kind::Clip),
            Self::Font => cfg!(windows) && kind == Kind::Font,
        }
    }

    /// Run off the UI thread only after an explicit user action. Reuse each
    /// renderer’s real limits and decode failures, including when re-selecting
    /// a stale bookmark. A successful font check does not install the font.
    pub fn check(self, name: &str, root: &Path) -> io::Result<Option<image::RgbaImage>> {
        let kind = Kind::of(name)
            .filter(|kind| self.permits(*kind))
            .ok_or(io::ErrorKind::InvalidInput)?;
        if kind == Kind::Clip && self == Self::Card(ImageSlot::Main) {
            // First-frame validation uses the same bounded profile-local
            // reader as playback. Do not send this through the image loader.
            return crate::video_wallpaper::first(name, root)
                .map(|clip| Some(clip.thumbnail(288, 132).into_rgba8()));
        }
        let path = root.join(name);
        #[cfg(windows)]
        let _pinned =
            crate::local_file::AnchoredFile::attach(&std::path::absolute(&path)?)?.read_stable()?;
        #[cfg(not(windows))]
        if !std::fs::symlink_metadata(&path)?.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        match self {
            Self::Card(slot) => {
                let image = crate::image_card::load(name, root, slot)?;
                Ok(Some(
                    image::DynamicImage::ImageRgba8(image)
                        .thumbnail(288, 132)
                        .into_rgba8(),
                ))
            }
            Self::Wallpaper => {
                let (w, h, pixels) = crate::monitor::wallpaper_thumbnail(name, root)?;
                image::RgbaImage::from_raw(w as u32, h as u32, pixels)
                    .map(Some)
                    .ok_or_else(invalid)
            }
            Self::Font => {
                let choice = crate::text_font::Choice::new(name.to_owned()).ok_or_else(invalid)?;
                crate::monitor::TextFont::load(&choice, "en".into())?;
                Ok(None)
            }
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bookmark {
    pub name: String,
    pub path: String,
}

fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.trim() == s
        && s.chars().count() <= NAME_LIMIT
        && !s.chars().any(|c| c.is_control() || matches!(c, '/' | '\\'))
}

fn same_path(a: &str, b: &str) -> bool {
    #[cfg(windows)]
    return a
        .replace('/', r"\")
        .eq_ignore_ascii_case(&b.replace('/', r"\"));
    #[cfg(not(windows))]
    return Path::new(a) == Path::new(b);
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "素材库格式不正确，未覆盖原文件")
}

fn decode(file: &mut File, owner: &str) -> io::Result<Vec<Bookmark>> {
    let mut buf = Vec::new();
    file.take(BYTE_LIMIT + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > BYTE_LIMIT {
        return Err(invalid());
    }
    let (mark, saved_owner, entries): (String, String, Vec<Bookmark>) =
        serde_json::from_slice(&buf).map_err(|_| invalid())?;
    if mark != MARK
        || owner != saved_owner
        || entries.len() > LIMIT
        || entries.iter().enumerate().any(|(i, entry)| {
            !valid_name(&entry.name)
                || Kind::of(&entry.path).is_none()
                || entries[..i]
                    .iter()
                    .any(|other| same_path(&other.path, &entry.path))
        })
    {
        return Err(invalid());
    }
    Ok(entries)
}

#[cfg(windows)]
type Sidecar = crate::local_file::AnchoredFile;
#[cfg(not(windows))]
type Sidecar = std::path::PathBuf;

pub struct Catalog {
    file: Sidecar,
    owner: String,
    entries: Vec<Bookmark>,
}

impl Catalog {
    /// Loading the index never opens any of its bookmarked files.
    pub fn open(profile: &Path) -> io::Result<Self> {
        let absolute = std::path::absolute(profile)?;
        #[cfg(windows)]
        let (file, owner) = Sidecar::attach(&absolute)?.profile_companion(SUFFIX)?;
        #[cfg(not(windows))]
        let (file, owner) = {
            let owner = absolute
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(invalid)?;
            (
                absolute.with_file_name(format!("{owner}{SUFFIX}")),
                owner.to_string(),
            )
        };
        let mut catalog = Self {
            file,
            owner,
            entries: Vec::new(),
        };
        catalog.entries = catalog.read()?;
        Ok(catalog)
    }

    fn read(&self) -> io::Result<Vec<Bookmark>> {
        #[cfg(windows)]
        let opened = self.file.read();
        #[cfg(not(windows))]
        let opened = {
            match std::fs::symlink_metadata(&self.file) {
                Ok(meta) if !meta.is_file() => return Err(invalid()),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
                Err(e) => return Err(e),
            }
            #[cfg(target_os = "linux")]
            {
                use rustix::fs::{Mode, OFlags, open};
                open(
                    &self.file,
                    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map(File::from)
                .map_err(io::Error::from)
            }
            #[cfg(not(target_os = "linux"))]
            File::open(&self.file)
        };
        match opened {
            Ok(mut file) if file.metadata()?.is_file() => decode(&mut file, &self.owner),
            Ok(_) => Err(invalid()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    pub fn entries(&self) -> &[Bookmark] {
        &self.entries
    }

    /// Persist before publishing the change to the picker. Never overwrite
    /// an unknown companion or discard changes from another open window.
    fn save(&mut self, next: Vec<Bookmark>) -> io::Result<()> {
        let bytes = serde_json::to_vec(&(MARK, &self.owner, &next)).map_err(io::Error::other)?;
        if bytes.len() as u64 > BYTE_LIMIT || self.read()? != self.entries {
            return Err(io::Error::other("素材库已变化或容量超限，请关闭后重开"));
        }
        #[cfg(windows)]
        self.file.write_owned(&bytes, |f| {
            decode(f, &self.owner).is_ok_and(|v| v == self.entries)
        })?;
        #[cfg(not(windows))]
        crate::config::atomic_write(&self.file, &bytes)?;
        self.entries = next;
        Ok(())
    }

    pub fn insert(&mut self, path: String) -> io::Result<usize> {
        if Kind::of(&path).is_none() {
            return Err(io::Error::other("请选择支持的本地素材"));
        }
        if let Some(i) = self.entries.iter().position(|b| same_path(&b.path, &path)) {
            return Ok(i);
        }
        if self.entries.len() == LIMIT {
            return Err(io::Error::other("素材库已满，请先移除一项"));
        }
        let name: String = Path::new(&path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .trim()
            .chars()
            .take(NAME_LIMIT)
            .collect();
        let name = name.trim_end().to_owned();
        if !valid_name(&name) {
            return Err(io::Error::other("文件名不适合作为素材名称"));
        }
        let i = self.entries.len();
        let mut next = self.entries.clone();
        next.push(Bookmark { name, path });
        self.save(next)?;
        Ok(i)
    }

    pub fn rename(&mut self, index: usize, name: &str) -> io::Result<()> {
        let name = name.trim();
        if !valid_name(name) {
            return Err(io::Error::other(
                "名称须为 1–48 字且不能包含路径分隔符或控制字符",
            ));
        }
        let mut next = self.entries.clone();
        next.get_mut(index).ok_or_else(invalid)?.name = name.into();
        self.save(next)
    }

    pub fn remove(&mut self, index: usize) -> io::Result<()> {
        if index >= self.entries.len() {
            return Err(invalid());
        }
        let mut next = self.entries.clone();
        next.remove(index);
        self.save(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "vk-catalog-{}",
            crate::config::random_id().unwrap()
        ));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("profile.toml"), "config").unwrap();
        dir
    }

    #[test]
    fn explicit_bookmarks_survive_reopen_and_never_own_the_source() {
        let dir = fixture();
        let profile = dir.join("profile.toml");
        let path = dir.join("夜 空.png");
        std::fs::write(&path, "untouched").unwrap();
        let mut library = Catalog::open(&profile).unwrap();
        let mut stale = Catalog::open(&profile).unwrap();
        let path = path.to_str().unwrap();
        assert_eq!(library.insert(path.into()).unwrap(), 0);
        assert_eq!(library.insert(path.into()).unwrap(), 0);
        assert_eq!(library.entries().len(), 1);
        assert!(stale.insert(path.into()).is_err());
        assert!(stale.entries().is_empty());
        assert!(library.rename(0, " \t").is_err());
        assert!(library.rename(0, "a/b").is_err());
        library.rename(0, "日落").unwrap();
        let mut loaded = Catalog::open(&profile).unwrap();
        assert_eq!(loaded.entries()[0].name, "日落");
        loaded.remove(0).unwrap();
        assert!(Catalog::open(&profile).unwrap().entries().is_empty());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "untouched");
        assert_eq!(std::fs::read_to_string(profile).unwrap(), "config");
        drop((library, stale, loaded));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn revalidate_per_role_without_losing_missing_bookmarks() {
        let root = fixture();
        let mut library = Catalog::open(&root.join("profile.toml")).unwrap();
        let source = root.join("白.png");
        image::RgbaImage::from_pixel(10, 8, image::Rgba([10, 45, 70, 255]))
            .save(&source)
            .unwrap();
        let path = source.to_str().unwrap();
        let main = Target::Card(ImageSlot::Main);
        let alt = Target::Card(ImageSlot::Alternate);
        for target in [main, alt, Target::Wallpaper] {
            assert!(target.check(path, &root).unwrap().is_some());
        }
        assert!(main.permits(Kind::Gif) && !alt.permits(Kind::Gif));
        assert!(Target::Wallpaper.permits(Kind::Clip) && !alt.permits(Kind::Clip));
        assert_eq!(main.permits(Kind::Clip), cfg!(windows));
        assert!(!Target::Wallpaper.permits(Kind::Svg));
        assert!(!Target::Font.permits(Kind::Png));
        library.insert(path.into()).unwrap();
        std::fs::write(&source, b"bad").unwrap();
        assert!(main.check(path, &root).is_err());
        std::fs::remove_file(&source).unwrap();
        assert!(Target::Wallpaper.check(path, &root).is_err());
        assert_eq!(library.entries().len(), 1);
        drop(library);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn bounded_catalog_ignores_neither_bad_input_nor_an_unknown_neighbor() {
        let dir = fixture();
        let profile = dir.join("profile.toml");
        let sidecar = dir.join("profile.toml.assets.json");
        for value in [
            b"user file".to_vec(),
            vec![b' '; BYTE_LIMIT as usize + 1],
            br#"["vk-display-assets","other.toml",[]]"#.to_vec(),
        ] {
            std::fs::write(&sidecar, &value).unwrap();
            assert!(Catalog::open(&profile).is_err());
            assert_eq!(std::fs::read(&sidecar).unwrap(), value);
        }
        std::fs::remove_file(sidecar).unwrap();
        let mut catalog = Catalog::open(&profile).unwrap();
        for bad in [
            "foo.png",
            "https://invalid.local/remote.gif",
            "//host/a.png",
            "../sample.bmp",
            "other.vkwall",
            "vk-clip-x.vkwall",
        ] {
            assert!(catalog.insert(bad.into()).is_err());
        }
        assert_eq!(
            Kind::of("vk-clip-1234567890abcdef1234567890abcdef.vkwall"),
            Some(Kind::Clip)
        );
        for i in 0..LIMIT {
            let path = dir.join(format!("not-read-{i}.png"));
            assert_eq!(catalog.insert(path.to_str().unwrap().into()).unwrap(), i);
        }
        assert!(
            catalog
                .insert(dir.join("full.jpg").to_str().unwrap().into())
                .is_err()
        );
        drop(catalog);
        assert_eq!(Catalog::open(&profile).unwrap().entries().len(), LIMIT);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
