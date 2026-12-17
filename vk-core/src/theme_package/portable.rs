//! Bounded wallpaper and component payloads. Asset records identify
//! a card by its ordinal and kind; no filename is accepted from the package.
use super::{MAX_IMAGE, encode_png, invalid};
use crate::{
    config::{Metric, Preset, TemperatureWarning},
    image_card::{
        ImageCard, PORTABLE_GIF_FILE_BYTES, TemperatureSensor, portable_gif, portable_png,
    },
};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

const MAX_CARDS: usize = 9;
const MAX_ARTWORK: usize = MAX_CARDS * 2;
// A single global record, not a file binding on an image card.
const TEXT_FONT: [u8; 2] = [u8::MAX, 4];
const TEMPERATURE_BACKUP: u8 = 0x80;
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

    fn is_static(self) -> bool {
        matches!(self, Self::Png | Self::Svg)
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

pub(super) struct Thermal {
    pub sensor: TemperatureSensor,
    pub threshold_c: i16,
}

pub(super) struct Artwork {
    pub card: usize,
    kind: Kind,
    pub bytes: Vec<u8>,
    pub backup: Option<Thermal>,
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

pub(super) fn collect(
    root: &Path,
    theme: &Preset,
    primary: &[usize],
    backups: &[usize],
) -> io::Result<Vec<Artwork>> {
    if primary.len() > MAX_CARDS || backups.len() > primary.len() {
        return Err(invalid("最多选择 9 个主图；打包备用图还需选中对应主图"));
    }
    let mut files = Vec::with_capacity(primary.len() + backups.len());
    let mut seen_main = [false; MAX_CARDS];
    let mut seen_backup = [false; MAX_CARDS];
    let mut total = 0;
    let input = |card: usize| {
        theme
            .cards
            .get(card)
            .filter(|card| card.metric == Metric::Image)
            .and_then(|card| card.image.as_ref())
    };
    for &card in primary {
        if card >= MAX_CARDS || std::mem::replace(&mut seen_main[card], true) {
            return Err(invalid("所选主图重复或已变更"));
        }
        let source = input(card)
            .filter(|image| image.can_pack_main_image())
            .ok_or_else(|| invalid("所选组件不是可打包的本地 PNG、静态 SVG 或 GIF 主图"))?;
        add_artwork(&mut files, &mut total, load(root, card, &source.path)?)?;
    }
    for &card in backups {
        if card >= MAX_CARDS || !seen_main[card] || std::mem::replace(&mut seen_backup[card], true)
        {
            return Err(invalid("备用图必须单独选中，并对应一个已选主图"));
        }
        let rule = input(card)
            .and_then(ImageCard::shareable_temperature_backup)
            .ok_or_else(|| invalid("只可分享 CPU／GPU 温度切图的本地静态主图与备用图"))?;
        let mut asset = load(root, card, &rule.alternate_path)?;
        asset.backup = Some(Thermal {
            sensor: rule.sensor,
            threshold_c: rule.threshold_c,
        });
        add_artwork(&mut files, &mut total, asset)?;
    }
    Ok(files)
}

fn load(root: &Path, card: usize, name: &str) -> io::Result<Artwork> {
    let kind = Kind::from_name(name).expect("local format checked before reading");
    let file = ordinary_file(&root.join(name))?;
    let mut raw = Vec::new();
    file.take((kind.max() + 1) as u64).read_to_end(&mut raw)?;
    if raw.len() > kind.max() {
        return Err(invalid(
            "所选素材超过单文件上限：PNG 4 MiB、SVG 512 KiB、GIF 8 MiB",
        ));
    }
    Ok(Artwork {
        card,
        kind,
        bytes: kind.canonical(&raw)?,
        backup: None,
    })
}

fn add_artwork(files: &mut Vec<Artwork>, total: &mut usize, asset: Artwork) -> io::Result<()> {
    *total += asset.bytes.len();
    if *total > MAX_COMPONENT_BYTES {
        return Err(invalid("主题组件素材合计不能超过 16 MiB"));
    }
    files.push(asset);
    Ok(())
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

/// Publish a synced package without overwriting the destination.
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

pub(super) fn write(
    file: &mut File,
    png: &[u8],
    artwork: &[Artwork],
    font: Option<&[u8]>,
) -> io::Result<()> {
    file.write_all(&(png.len() as u32).to_le_bytes())?;
    file.write_all(png)?;
    file.write_all(&[artwork.len() as u8 + u8::from(font.is_some())])?;
    for asset in artwork {
        let kind = asset.kind as u8;
        if let Some(rule) = asset.backup.as_ref() {
            file.write_all(&[asset.card as u8, kind | TEMPERATURE_BACKUP])?;
            let sensor = match rule.sensor {
                TemperatureSensor::Cpu => 0,
                TemperatureSensor::Gpu => 1,
            };
            file.write_all(&[sensor])?;
            file.write_all(&rule.threshold_c.to_le_bytes())?;
        } else {
            file.write_all(&[asset.card as u8, kind])?;
        }
        file.write_all(&(asset.bytes.len() as u32).to_le_bytes())?;
        file.write_all(&asset.bytes)?;
    }
    if let Some(bytes) = font {
        file.write_all(&TEXT_FONT)?;
        file.write_all(&(bytes.len() as u32).to_le_bytes())?;
        file.write_all(bytes)?;
    }
    Ok(())
}

pub(super) struct Payload {
    pub png: Vec<u8>,
    pub artwork: Vec<Artwork>,
    pub font: Option<Vec<u8>>,
}

pub(super) fn require_text(theme: &Preset) -> io::Result<()> {
    if theme.visual.is_none() || !theme.cards.iter().any(|c| c.metric == Metric::Text) {
        return Err(invalid("仅带文字卡的视觉主题可以附带字体"));
    }
    Ok(())
}

pub(super) fn read(mut file: File, theme: &Preset) -> io::Result<Payload> {
    let wallpaper = read_part(&mut file, MAX_IMAGE)?;
    let mut count = [0];
    file.read_exact(&mut count)?;
    if usize::from(count[0]) > MAX_ARTWORK + 1 {
        return Err(invalid("主题素材数量无效"));
    }
    let mut artwork = Vec::with_capacity(usize::from(count[0]));
    let mut font = None;
    let mut main = [None; MAX_CARDS];
    let mut seen_backup = [false; MAX_CARDS];
    let mut remaining = MAX_COMPONENT_BYTES;
    let mut normalized_total = 0;
    for _ in 0..count[0] {
        let mut head = [0; 2];
        file.read_exact(&mut head)?;
        if head == TEXT_FONT {
            require_text(theme)?;
            if font.is_some() {
                return Err(invalid("一个主题只能携带一个字体"));
            }
            let bytes = read_part(&mut file, crate::text_font::MAX_BYTES as usize)?;
            super::font::validate(&bytes)?;
            font = Some(bytes);
            continue;
        }
        let card = usize::from(head[0]);
        if card >= MAX_CARDS
            || !theme
                .cards
                .get(card)
                .is_some_and(|card| card.metric == Metric::Image && card.image.is_some())
        {
            return Err(invalid("主题素材没有对应的图片组件，或绑定重复"));
        }
        let kind = match head[1] & !TEMPERATURE_BACKUP {
            1 => Kind::Png,
            2 => Kind::Svg,
            3 => Kind::Gif,
            _ => return Err(invalid("该主题包只支持 PNG、静态 SVG 和 GIF 素材")),
        };
        let backup = if head[1] & TEMPERATURE_BACKUP != 0 {
            if !kind.is_static()
                || !main[card].is_some_and(Kind::is_static)
                || std::mem::replace(&mut seen_backup[card], true)
            {
                return Err(invalid("主题备用图需要先有同组件的静态主图，且不能重复"));
            }
            let mut rule = [0; 3];
            file.read_exact(&mut rule)?;
            let sensor = match rule[0] {
                0 => TemperatureSensor::Cpu,
                1 => TemperatureSensor::Gpu,
                _ => return Err(invalid("主题备用图只支持 CPU／GPU 显示温度")),
            };
            let threshold_c = i16::from_le_bytes([rule[1], rule[2]]);
            if !TemperatureWarning::RANGE_C.contains(&threshold_c) {
                return Err(invalid("主题备用图温度阈值超出范围"));
            }
            Some(Thermal {
                sensor,
                threshold_c,
            })
        } else {
            if main[card].replace(kind).is_some() {
                return Err(invalid("主题主图绑定重复"));
            }
            None
        };
        let raw = read_part(&mut file, kind.max().min(remaining))?;
        remaining -= raw.len();
        let bytes = kind.canonical(&raw)?;
        add_artwork(
            &mut artwork,
            &mut normalized_total,
            Artwork {
                card,
                kind,
                bytes,
                backup,
            },
        )?;
    }
    if file.read(&mut [0])? != 0 {
        return Err(invalid("主题包末尾有多余数据"));
    }
    Ok(Payload {
        png: wallpaper,
        artwork,
        font,
    })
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
