//! A font is never addressed by a path in a package. Import derives a local
//! handle from validated bytes; opening a theme never installs a system font.
use super::{assets::fingerprint, invalid};
use crate::monitor::TextFont;
use cosmic_text::ttf_parser::{Face, Tag};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
};

/// An explicit choice for this single export. Not part of Config or IPC.
#[derive(Clone, PartialEq, Eq)]
pub enum FontSource {
    Local(PathBuf),
    Current(ThemeFont),
}

/// Content key for the profile's own imported asset, not the sender's filename.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ThemeFont([u8; 8]);

impl ThemeFont {
    pub(super) fn of(bytes: &[u8]) -> Self {
        Self(fingerprint(bytes).to_be_bytes())
    }

    fn read(self, root: &Path) -> io::Result<Vec<u8>> {
        let file = root.join(format!(
            "vk-theme-font-{:016x}.ttf",
            u64::from_be_bytes(self.0)
        ));
        let file = std::path::absolute(file)?;
        #[cfg(windows)]
        let bytes = crate::text_font::read_anchored(&file)?;
        #[cfg(not(windows))]
        let bytes = read_file(&file)?;
        if Self::of(&bytes) != self {
            return Err(invalid("本机主题字体内容已变化，请重新导入主题"));
        }
        Ok(bytes)
    }

    /// Call only from a worker, not from the frame or UI loop.
    pub fn load(self, root: &Path, locale: String) -> io::Result<TextFont> {
        let bytes = self.read(root)?;
        allow_embedding(&bytes)?;
        TextFont::from_bytes(bytes, locale)
    }
}

fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    #[cfg(windows)]
    {
        let source = path
            .to_str()
            .and_then(|p| crate::text_font::Choice::new(p.to_owned()))
            .ok_or_else(|| invalid("请选择普通本机 TTF 文件"))?;
        source.read()
    }
    #[cfg(not(windows))]
    {
        use std::io::Read;
        let limit = crate::text_font::MAX_BYTES;
        if !path.is_absolute()
            || !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ttf"))
        {
            return Err(invalid("请选择普通本机 TTF 文件"));
        }
        let file = super::assets::open_ordinary(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() > limit {
            return Err(invalid("文字卡字体不是普通文件或超过 16 MiB"));
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        file.take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != meta.len() {
            return Err(invalid("读取字体时文件已变化"));
        }
        Ok(bytes)
    }
}

impl FontSource {
    pub(super) fn collect(self, root: &Path, current: Option<ThemeFont>) -> io::Result<Vec<u8>> {
        let bytes = match self {
            Self::Local(path) => read_file(&path)?,
            Self::Current(id) if current == Some(id) => id.read(root)?,
            Self::Current(_) => return Err(invalid("主题字体已更改，请重新勾选")),
        };
        validate(&bytes)?;
        Ok(bytes)
    }
}

fn allow_embedding(bytes: &[u8]) -> io::Result<()> {
    // OpenType OS/2.fsType: the recipient persists a complete face in the
    // profile, so temporary (editable or preview-only) embedding isn't enough.
    // No subsetting is done. Reject missing/malformed, bitmap-only or reserved
    // permissions. This gate does not replace the sender's license confirmation.
    let face = Face::parse(bytes, 0).map_err(|_| invalid("无效的主题字体"))?;
    let permission = face
        .raw_face()
        .table(Tag::from_bytes(b"OS/2"))
        .and_then(|table| table.get(8..10));
    if face.tables().os2.is_none() || !matches!(permission, Some([0 | 1, 0])) {
        return Err(invalid(
            "该字体不允许持久嵌入或权限不明，请改用可分发的 TTF",
        ));
    }
    Ok(())
}

pub(super) fn validate(bytes: &[u8]) -> io::Result<()> {
    allow_embedding(bytes)?;
    // Exercise the actual text renderer before staging any file. This also
    // verifies one usable outline face and rejects a collection or CFF face.
    TextFont::from_bytes(bytes.to_vec(), "en".into())
        .map(|_| ())
        .map_err(|_| invalid("仅接受可用于文字卡的单字体 TTF"))
}
