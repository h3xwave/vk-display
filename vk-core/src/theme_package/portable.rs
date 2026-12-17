//! Bounded V2 data beyond the ordinary portable layout. Asset records identify
//! a card by its ordinal and kind; no filename is accepted from the package.
use super::{MAX_IMAGE, encode_png, invalid};
use crate::{
    config::{Metric, Preset},
    image_card::{PORTABLE_GIF_FILE_BYTES, portable_gif, portable_png},
};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

pub(super) const MAGIC: [u8; 8] = *b"VKTHEME2";
const MAX_CARDS: usize = 9;
const MAX_PNG: usize = 4 * 1024 * 1024;
const MAX_SVG: usize = 512 * 1024;
const MAX_COMPONENT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy)]
enum Kind {
    Png = 1,
    Svg = 2,
    Gif = 3,
}

impl Kind {
    fn from_name(name: &str) -> Option<Self> {
        let ext = Path::new(name).extension()?.to_str()?;
        if ext.eq_ignore_ascii_case("png") {
            Some(Self::Png)
        } else if ext.eq_ignore_ascii_case("svg") {
            Some(Self::Svg)
        } else if ext.eq_ignore_ascii_case("gif") {
            Some(Self::Gif)
        } else {
            None
        }
    }

    fn max(self) -> usize {
        match self {
            Self::Png => MAX_PNG,
            Self::Svg => MAX_SVG,
            Self::Gif => PORTABLE_GIF_FILE_BYTES,
        }
    }

    fn canonical(self, bytes: &[u8]) -> io::Result<Vec<u8>> {
        match self {
            Self::Png => {
                let pixels = portable_png(bytes)?;
                encode_png(&pixels, MAX_PNG)
                    .map_err(|_| invalid("无法打包此 PNG，或编码后超过 4 MiB"))
            }
            #[cfg(windows)]
            Self::Svg => crate::image_card::portable_svg(bytes),
            #[cfg(not(windows))]
            Self::Svg => Err(invalid("带静态 SVG 素材的主题包需要 Windows")),
            Self::Gif => portable_gif(bytes),
        }
    }
}

pub(super) struct Artwork {
    pub card: usize,
    kind: Kind,
    pub bytes: Vec<u8>,
}

impl Artwork {
    pub fn extension(&self) -> &'static str {
        match self.kind {
            Kind::Png => "png",
            Kind::Svg => "svg",
            Kind::Gif => "gif",
        }
    }
}

/// Only selected current primary assets enter the payload; the portable
/// layout also omits host-specific hardware selectors beyond the V1 policy.
pub(super) fn strip_hardware(theme: &mut Preset) {
    for card in &mut theme.cards {
        card.disk_letter = None;
        if let Some(instrument) = &mut card.instrument {
            instrument.fan_id = None;
            instrument.fan_role = None;
        }
    }
}

pub(super) fn collect(root: &Path, theme: &Preset, selected: &[usize]) -> io::Result<Vec<Artwork>> {
    if !(1..=MAX_CARDS).contains(&selected.len()) {
        return Err(invalid("请选择 1 至 9 个图片组件"));
    }
    let mut files = Vec::with_capacity(selected.len());
    let mut seen = [false; MAX_CARDS];
    let mut total = 0;
    for &index in selected {
        if index >= MAX_CARDS || std::mem::replace(&mut seen[index], true) {
            return Err(invalid("所选图片组件重复或已变更"));
        }
        let source = theme
            .cards
            .get(index)
            .filter(|card| card.metric == Metric::Image)
            .and_then(|card| card.image.as_ref())
            .filter(|image| image.can_pack_main_image())
            .ok_or_else(|| invalid("所选组件不是可打包的本地 PNG、静态 SVG 或 GIF 主图"))?;
        let kind = Kind::from_name(&source.path).expect("source checked above");
        let file = ordinary_file(&root.join(&source.path))?;
        let mut raw = Vec::new();
        file.take((kind.max() + 1) as u64).read_to_end(&mut raw)?;
        if raw.len() > kind.max() {
            return Err(invalid(
                "所选素材超过单文件上限：PNG 4 MiB、SVG 512 KiB、GIF 8 MiB",
            ));
        }
        let bytes = kind.canonical(&raw)?;
        total += bytes.len();
        if total > MAX_COMPONENT_BYTES {
            return Err(invalid("主题组件素材合计不能超过 16 MiB"));
        }
        files.push(Artwork {
            card: index,
            kind,
            bytes,
        });
    }
    Ok(files)
}

#[cfg(windows)]
fn ordinary_file(path: &Path) -> io::Result<File> {
    crate::local_file::AnchoredFile::attach(&std::path::absolute(path)?)?.read()
}

#[cfg(not(windows))]
fn ordinary_file(path: &Path) -> io::Result<File> {
    if !std::fs::symlink_metadata(path)?.is_file() {
        return Err(invalid("素材必须是普通本地文件"));
    }
    let file = File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid("素材必须是普通本地文件"));
    }
    Ok(file)
}

/// Publish a synced V2 package without overwriting the destination.
#[cfg(any(windows, target_os = "linux"))]
pub(super) fn commit_export(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let leaf = path
        .as_os_str()
        .as_encoded_bytes()
        .rsplit(|&byte| byte == b'/' || (cfg!(windows) && byte == b'\\'))
        .next()
        .unwrap_or_default();
    if leaf.is_empty() || matches!(leaf, b"." | b"..") {
        return Err(invalid("主题包需要普通本机文件名"));
    }
    #[cfg(target_os = "linux")]
    let resolved = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .and_then(|parent| std::fs::canonicalize(parent).ok())
        .zip(path.file_name())
        .map(|(parent, filename)| parent.join(filename));
    // Preserve ordinary alternate spellings of a chosen Linux directory.
    // If resolving the full path is unavailable (e.g. a very deep cwd),
    // the publisher can still walk its ordinary components by handle.
    #[cfg(target_os = "linux")]
    let path = resolved.as_deref().unwrap_or(path);
    crate::private_output::publish_new(path, write)
}

/// Preserve the existing portable fallback on other Unix targets.
#[cfg(not(any(windows, target_os = "linux")))]
pub(super) fn commit_export(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    use std::{
        fs::{self, DirBuilder, OpenOptions},
        os::unix::fs::{DirBuilderExt, OpenOptionsExt},
        path::PathBuf,
    };

    struct Stage(PathBuf);
    impl Drop for Stage {
        fn drop(&mut self) {
            let _ = fs::remove_file(self.0.join("package"));
            let _ = fs::remove_dir(&self.0);
        }
    }

    let parent = path.parent().ok_or_else(|| invalid("没有主题文件目录"))?;
    let directory = parent.join(format!(".vk-theme-export-{}", crate::config::random_id()?));
    DirBuilder::new().mode(0o700).create(&directory)?;
    let staged = Stage(directory);
    let temporary = staged.0.join("package");
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    write(&mut file)?;
    file.sync_all()?;
    drop(file);
    fs::hard_link(&temporary, path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("无法提交主题包；需支持同盘硬链接且不能覆盖已有文件：{error}"),
        )
    })
}

pub(super) fn write(file: &mut File, png: &[u8], artwork: &[Artwork]) -> io::Result<()> {
    file.write_all(&(png.len() as u32).to_le_bytes())?;
    file.write_all(png)?;
    file.write_all(&[artwork.len() as u8])?;
    for asset in artwork {
        file.write_all(&[asset.card as u8, asset.kind as u8])?;
        file.write_all(&(asset.bytes.len() as u32).to_le_bytes())?;
        file.write_all(&asset.bytes)?;
    }
    Ok(())
}

pub(super) fn read(mut file: File, theme: &Preset) -> io::Result<(Vec<u8>, Vec<Artwork>)> {
    let wallpaper = read_part(&mut file, MAX_IMAGE)?;
    let mut count = [0];
    file.read_exact(&mut count)?;
    if !(1..=MAX_CARDS).contains(&usize::from(count[0])) {
        return Err(invalid("主题素材数量无效"));
    }
    let mut artwork = Vec::with_capacity(usize::from(count[0]));
    let mut seen = [false; MAX_CARDS];
    let mut remaining = MAX_COMPONENT_BYTES;
    let mut normalized_total = 0;
    for _ in 0..count[0] {
        let mut head = [0; 2];
        file.read_exact(&mut head)?;
        let card = usize::from(head[0]);
        if card >= MAX_CARDS
            || std::mem::replace(&mut seen[card], true)
            || !theme
                .cards
                .get(card)
                .is_some_and(|card| card.metric == Metric::Image && card.image.is_some())
        {
            return Err(invalid("主题素材没有对应的图片组件，或绑定重复"));
        }
        let kind = match head[1] {
            1 => Kind::Png,
            2 => Kind::Svg,
            3 => Kind::Gif,
            _ => return Err(invalid("该主题包只支持 PNG、静态 SVG 和 GIF 素材")),
        };
        let raw = read_part(&mut file, kind.max().min(remaining))?;
        remaining -= raw.len();
        let bytes = kind.canonical(&raw)?;
        normalized_total += bytes.len();
        if normalized_total > MAX_COMPONENT_BYTES {
            return Err(invalid("主题组件素材合计不能超过 16 MiB"));
        }
        artwork.push(Artwork { card, kind, bytes });
    }
    if file.read(&mut [0])? != 0 {
        return Err(invalid("主题包末尾有多余数据"));
    }
    Ok((wallpaper, artwork))
}

fn read_part(file: &mut File, max: usize) -> io::Result<Vec<u8>> {
    let mut size = [0; 4];
    file.read_exact(&mut size)?;
    let size = u32::from_le_bytes(size) as usize;
    if size > max {
        return Err(invalid("主题包素材超过尺寸上限"));
    }
    let mut part = vec![0; size];
    file.read_exact(&mut part)?;
    Ok(part)
}
