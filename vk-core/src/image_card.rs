//! Local PNG, GIF and static SVG widgets share layout and output composition.
mod gif_animation;
#[cfg(test)]
mod gif_rate_tests;
#[cfg(any(windows, test))]
mod svg;
#[cfg(test)]
mod temperature_tests;
use crate::{
    HEIGHT, WIDTH,
    config::{Card, FanRole, TemperatureWarning},
    monitor::{Reading, Tile},
};
use gif_animation::Rate;
use image::{ImageDecoder, ImageFormat, ImageReader, RgbaImage};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::File,
    io::{self, BufReader, Read},
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};
use tiny_skia::{FillRule, Mask, PathBuilder, Pixmap, Transform};

const PNG_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_DIMENSION: u32 = 4096;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ImageCard {
    pub path: String,
    pub scale: u16,
    pub opacity: u8,
    /// Flat RGB for this card; the image's alpha still shapes the result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tint: Option<[u8; 3]>,
    /// Clip the four corners of the component, without changing its source.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub rounded_clip: bool,
    /// Clip ordinary pictures to the ellipse inscribed in the card.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ellipse_clip: bool,
    /// Use an explicitly assigned local fan role for GIF playback only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gif_speed_role: Option<FanRole>,
    /// Optional local override for the low and high RPM playback bands.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gif_speed_bands: Option<GifSpeedBands>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature_swap: Option<TemperatureSwap>,
}

impl Default for ImageCard {
    fn default() -> Self {
        Self {
            path: String::new(),
            scale: 100,
            opacity: 100,
            tint: None,
            rounded_clip: false,
            ellipse_clip: false,
            gif_speed_role: None,
            gif_speed_bands: None,
            temperature_swap: None,
        }
    }
}

impl ImageCard {
    pub(crate) fn valid(&self) -> bool {
        (10..=200).contains(&self.scale)
            && self.opacity <= 100
            && !(self.rounded_clip && self.ellipse_clip)
            && (self.path.is_empty()
                || local_format(&self.path).is_some()
                || cfg!(windows) && self.video_clip())
            && (self.gif_speed_role.is_none() || self.supports_gif_speed())
            && self
                .gif_speed_bands
                .is_none_or(|bands| self.gif_speed_role.is_some() && bands.valid())
            && self.temperature_swap.as_ref().is_none_or(|rule| {
                self.supports_temperature_swap()
                    && TemperatureWarning::RANGE_C.contains(&rule.threshold_c)
                    && rule.ram_threshold_percent.is_none_or(|threshold| {
                        TemperatureSwap::RAM_THRESHOLD_RANGE.contains(&threshold)
                    })
                    && rule.load_threshold_percent.is_none_or(|threshold| {
                        rule.ram_threshold_percent.is_none()
                            && TemperatureSwap::LOAD_THRESHOLD_RANGE.contains(&threshold)
                    })
                    && rule.vram_threshold_percent.is_none_or(|threshold| {
                        rule.is_temperature_or_vram()
                            && TemperatureSwap::LOAD_THRESHOLD_RANGE.contains(&threshold)
                    })
                    && (rule.alternate_path.is_empty()
                        || local_format(&rule.alternate_path)
                            .is_some_and(Format::is_static_picture))
            })
    }

    pub fn supports_temperature_swap(&self) -> bool {
        local_format(&self.path).is_some_and(Format::is_static_picture)
    }

    pub fn source(&self, slot: ImageSlot) -> Option<&str> {
        let path = match slot {
            ImageSlot::Main => &self.path,
            ImageSlot::Alternate => &self.temperature_swap.as_ref()?.alternate_path,
        };
        (!path.is_empty()).then_some(path)
    }

    pub(crate) fn selected_alternate(&self, reading: &Reading) -> Option<&str> {
        let rule = self.temperature_swap.as_ref()?;
        let alternate = self.source(ImageSlot::Alternate)?;
        (self.opacity != 0
            && rule.threshold_met(reading)
            && alternate != self.path
            && self.supports_temperature_swap())
        .then_some(alternate)
    }

    pub fn clear_local_assets(&mut self) {
        self.path.clear();
        self.temperature_swap = None;
        self.gif_speed_role = None;
        self.gif_speed_bands = None;
    }

    pub fn can_pack_main_image(&self) -> bool {
        let format = local_format(&self.path);
        format == Some(Format::Gif) || packable_static(format)
    }

    /// Eligibility only: sharing a backup also requires a separate user
    /// selection and successful canonicalization of both chosen files.
    pub fn shareable_temperature_backup(&self) -> Option<&TemperatureSwap> {
        let rule = self.temperature_swap.as_ref()?;
        (rule.is_temperature()
            && TemperatureWarning::RANGE_C.contains(&rule.threshold_c)
            && self.path != rule.alternate_path
            && packable_static(local_format(&self.path))
            && packable_static(local_format(&rule.alternate_path)))
        .then_some(rule)
    }

    /// A video card references only the profile-local name minted by the
    /// existing importer, never the original MP4 path or an arbitrary cache.
    pub fn video_clip(&self) -> bool {
        crate::video_wallpaper::is_cache_ref(&self.path)
    }

    pub fn supports_gif_speed(&self) -> bool {
        local_format(&self.path) == Some(Format::Gif)
    }

    pub fn shows_gif(&self) -> bool {
        self.opacity != 0 && self.supports_gif_speed()
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GifSpeedBands {
    pub low_percent: u16,
    pub high_percent: u16,
}
impl GifSpeedBands {
    pub const LOW_RANGE: std::ops::RangeInclusive<u16> = 25..=100;
    pub const HIGH_RANGE: std::ops::RangeInclusive<u16> = 100..=400;

    fn valid(self) -> bool {
        Self::LOW_RANGE.contains(&self.low_percent) && Self::HIGH_RANGE.contains(&self.high_percent)
    }
}
impl Default for GifSpeedBands {
    fn default() -> Self {
        Self {
            low_percent: 50,
            high_percent: 200,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ImageSlot {
    #[default]
    Main,
    Alternate,
}
impl ImageSlot {
    pub fn is_main(&self) -> bool {
        *self == Self::Main
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TemperatureSensor {
    Cpu,
    Gpu,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TemperatureSwap {
    pub sensor: TemperatureSensor,
    pub threshold_c: i16,
    /// If selected, use this RAM percentage instead of the retained CPU/GPU
    /// setting; omit it entirely for the original local temperature rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ram_threshold_percent: Option<u8>,
    /// If selected, compare the current load of the same CPU/GPU source.
    /// The original temperature threshold remains available when switching back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_threshold_percent: Option<u8>,
    /// Ratio of paired byte readings for the currently selected GPU.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_threshold_percent: Option<u8>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub alternate_path: String,
}
impl TemperatureSwap {
    pub const RAM_THRESHOLD_RANGE: std::ops::RangeInclusive<u8> = 0..=100;
    pub const DEFAULT_RAM_THRESHOLD_PERCENT: u8 = 80;
    pub const LOAD_THRESHOLD_RANGE: std::ops::RangeInclusive<u8> = 0..=100;
    pub const DEFAULT_LOAD_THRESHOLD_PERCENT: u8 = 80;

    pub fn is_temperature(&self) -> bool {
        self.is_temperature_or_vram() && self.vram_threshold_percent.is_none()
    }

    fn is_temperature_or_vram(&self) -> bool {
        self.ram_threshold_percent.is_none() && self.load_threshold_percent.is_none()
    }

    fn threshold_met(&self, reading: &Reading) -> bool {
        // Compare the exact ratio, not rounded display text. Do not infer
        // usage from incomplete or inconsistent readings.
        let at_least = |used: Option<u64>, total: Option<u64>, threshold| {
            used.zip(total).is_some_and(|(used, total)| {
                total > 0
                    && used <= total
                    && u128::from(used) * 100 >= u128::from(total) * u128::from(threshold)
            })
        };
        if let Some(threshold) = self.vram_threshold_percent {
            return at_least(reading.vram_used, reading.vram_total, threshold);
        }
        if let Some(threshold) = self.ram_threshold_percent {
            return at_least(reading.ram_used, reading.ram_total, threshold);
        }
        if let Some(threshold) = self.load_threshold_percent {
            return match self.sensor {
                TemperatureSensor::Cpu => reading.cpu_pct,
                TemperatureSensor::Gpu => reading.gpu_pct,
            }
            .is_some_and(|load| Self::LOAD_THRESHOLD_RANGE.contains(&load) && load >= threshold);
        }
        match self.sensor {
            TemperatureSensor::Cpu => reading.cpu_temp,
            TemperatureSensor::Gpu => reading.gpu_temp,
        }
        .is_some_and(|temperature| temperature >= self.threshold_c)
    }
}

impl Default for TemperatureSwap {
    fn default() -> Self {
        Self {
            sensor: TemperatureSensor::Cpu,
            threshold_c: TemperatureWarning::default().threshold_c,
            ram_threshold_percent: None,
            load_threshold_percent: None,
            vram_threshold_percent: None,
            alternate_path: String::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Png,
    Gif,
    Svg,
}

impl Format {
    fn is_static_picture(self) -> bool {
        matches!(self, Self::Png | Self::Svg)
    }
}

fn packable_static(format: Option<Format>) -> bool {
    format == Some(Format::Png) || cfg!(windows) && format == Some(Format::Svg)
}

fn local_format(name: &str) -> Option<Format> {
    if name.len() > 2048
        || name.contains("://")
        || name.starts_with("//")
        || name.starts_with("\\\\")
        || name.contains('\0')
    {
        return None;
    }
    let ext = Path::new(name).extension()?.to_str()?;
    if ext.eq_ignore_ascii_case("png") {
        Some(Format::Png)
    } else if ext.eq_ignore_ascii_case("gif") {
        Some(Format::Gif)
    } else if ext.eq_ignore_ascii_case("svg") {
        Some(Format::Svg)
    } else {
        None
    }
}

enum Asset {
    Still(RgbaImage),
    Gif(gif_animation::Animation),
}

impl Asset {
    fn for_canvas(self) -> Self {
        match self {
            Self::Still(source)
                if source.width() > WIDTH as u32 || source.height() > HEIGHT as u32 =>
            {
                Self::Still(
                    image::DynamicImage::ImageRgba8(source)
                        .thumbnail(WIDTH as u32, HEIGHT as u32)
                        .into_rgba8(),
                )
            }
            asset => asset,
        }
    }
}

fn decode(name: &str, root: &Path, slot: ImageSlot) -> io::Result<Asset> {
    let format = match (slot, local_format(name)) {
        (ImageSlot::Alternate, Some(format)) if format.is_static_picture() => format,
        (ImageSlot::Alternate, _) => {
            return Err(io::Error::other("备用图片仅支持本地静态 PNG 或 SVG"));
        }
        (ImageSlot::Main, Some(format)) => format,
        (ImageSlot::Main, None) => {
            return Err(io::Error::other("仅支持本地 PNG、GIF 或静态 SVG"));
        }
    };
    let path = root.join(name);
    if format == Format::Svg {
        return read_local_svg(&path);
    }
    #[cfg(windows)]
    if let Some(std::path::Component::Prefix(p)) = path.components().next()
        && !matches!(p.kind(), std::path::Prefix::Disk(_))
    {
        return Err(io::Error::other("仅支持本地磁盘路径"));
    }
    let max = if format == Format::Gif {
        gif_animation::FILE_BYTES
    } else {
        PNG_FILE_BYTES
    };
    #[cfg(windows)]
    let anchored = if slot == ImageSlot::Alternate {
        // This new binding is restricted to a fixed local disk; validate
        // the ordinary file and decode through the same handle.
        let absolute = std::path::absolute(&path)?;
        Some(crate::local_file::AnchoredFile::attach(&absolute)?.read()?)
    } else {
        None
    };
    #[cfg(not(windows))]
    let anchored: Option<File> = None;
    let meta = match &anchored {
        Some(file) => file.metadata()?,
        None => std::fs::metadata(&path)?,
    };
    if !meta.is_file() || meta.len() > max {
        return Err(io::Error::other(format!(
            "图片必须是普通文件，大小不得超过 {} MiB",
            max / (1024 * 1024)
        )));
    }
    let file = match anchored {
        Some(file) => file,
        None => File::open(path)?,
    };
    if format == Format::Gif {
        return gif_animation::decode(file.take(max)).map(Asset::Gif);
    }
    decode_card_png(BufReader::new(file)).map(|image| Asset::Still(image.into_rgba8()))
}

fn decode_card_png(source: impl io::BufRead + io::Seek) -> io::Result<image::DynamicImage> {
    let mut reader = ImageReader::with_format(source, ImageFormat::Png);
    reader.limits(card_png_limits());
    reader.decode().map_err(io::Error::other)
}

pub(crate) const PORTABLE_GIF_FILE_BYTES: usize = gif_animation::FILE_BYTES as usize;

pub(crate) fn portable_gif(bytes: &[u8]) -> io::Result<Vec<u8>> {
    gif_animation::portable(bytes)
}

pub(crate) fn portable_png(bytes: &[u8]) -> io::Result<image::DynamicImage> {
    let mut limits = card_png_limits();
    let mut decoder =
        image::codecs::png::PngDecoder::with_limits(io::Cursor::new(bytes), limits.clone())
            .map_err(io::Error::other)?;
    if decoder.is_apng().map_err(io::Error::other)? {
        return Err(io::Error::other(
            "主题素材只支持静态 PNG，不能打包 APNG 动画",
        ));
    }
    // Match ImageReader::decode's two allocation checks; loading an explicit
    // PNG decoder here must not relax the ordinary card's pixel budget.
    limits
        .reserve(decoder.total_bytes())
        .map_err(io::Error::other)?;
    decoder.set_limits(limits).map_err(io::Error::other)?;
    image::DynamicImage::from_decoder(decoder).map_err(io::Error::other)
}

fn card_png_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(96 * 1024 * 1024);
    limits
}

#[cfg(windows)]
fn read_local_svg(path: &Path) -> io::Result<Asset> {
    let path = std::path::absolute(path)?;
    // Validate and read through the same final handle; do not check a pathname
    // and later reopen it by name.
    let file = crate::local_file::AnchoredFile::attach(&path)?.read()?;
    svg::decode(file).map(Asset::Still)
}

#[cfg(not(windows))]
fn read_local_svg(_path: &Path) -> io::Result<Asset> {
    Err(io::Error::other(
        "静态 SVG 文件导入目前仅支持 Windows 本地固定磁盘",
    ))
}

#[cfg(windows)]
pub(crate) fn portable_svg(raw: &[u8]) -> io::Result<Vec<u8>> {
    svg::portable(raw)
}

/// Fully validate the same asset used for output; the inspector displays its first frame.
pub fn load(name: &str, root: &Path, slot: ImageSlot) -> io::Result<RgbaImage> {
    Ok(match decode(name, root, slot)? {
        Asset::Still(pixels) => pixels,
        Asset::Gif(animation) => animation.first(),
    })
}

const CORNER_RADIUS: u32 = 12;

fn rounded_corner(tile: Tile) -> Option<&'static Mask> {
    static CORNERS: [OnceLock<Mask>; CORNER_RADIUS as usize] =
        [const { OnceLock::new() }; CORNER_RADIUS as usize];
    let radius = CORNER_RADIUS.min(tile.w / 2).min(tile.h / 2);
    let slot = CORNERS.get(radius.checked_sub(1)? as usize)?;
    Some(slot.get_or_init(|| {
        // The upper-left quarter of an antialiased circle, mirrored at the
        // other three corners. Never allocate a mask the size of the card.
        let mut mask = Mask::new(radius, radius).expect("small positive radius");
        let r = radius as f32;
        let circle = PathBuilder::from_circle(r, r, r).expect("small positive radius");
        mask.fill_path(&circle, FillRule::Winding, true, Transform::identity());
        mask
    }))
}

fn ellipse_corner(w: u32, h: u32) -> Option<Mask> {
    // Store only the upper-left quadrant; coverage mirrors across both axes.
    let mut mask = Mask::new(w.div_ceil(2), h.div_ceil(2))?;
    let oval = PathBuilder::from_oval(tiny_skia::Rect::from_xywh(0., 0., w as f32, h as f32)?)?;
    mask.fill_path(&oval, FillRule::Winding, true, Transform::identity());
    Some(mask)
}

// The paint loop visits only pixels in the original card rectangle, even
// when drawn against an edge of the frame.
fn distance_to_edge(coord: u32, origin: u32, size: u32) -> usize {
    let offset = coord - origin;
    offset.min(size - 1 - offset) as usize
}

// A role can have repeated cards for the same channel, but we never guess
// between different assignments, duplicate readings, or an absent RPM.
fn role_rpm(role: FanRole, cards: &[Card], reading: &Reading) -> Option<u32> {
    let mut ids = cards
        .iter()
        .filter(|card| card.fan_role() == Some(role))
        .filter_map(|card| card.instrument.as_ref()?.fan_id.as_deref());
    let id = ids.next()?;
    if ids.any(|other| other != id) {
        return None;
    }
    reading.selected_fan(Some(id))?.rpm
}

#[derive(Default)]
pub(crate) struct Cache {
    // The alternate cache must not reuse a main-slot decode that did not
    // pass the alternate's fixed-volume check on Windows.
    items: HashMap<(PathBuf, ImageSlot), Option<Asset>>,
    gif_rates: HashMap<PathBuf, Rate>,
    ellipses: HashMap<(u32, u32), (Option<Mask>, bool)>,
    elapsed: Duration,
}

impl Cache {
    pub fn retain<'a>(&mut self, root: &Path, names: impl Iterator<Item = (ImageSlot, &'a str)>) {
        // Keep only dimensions used in the preceding render. Moving a card
        // does not invalidate coverage; resizing never builds an unbounded cache.
        self.ellipses.retain(|_, (_, used)| std::mem::take(used));
        if !self.items.is_empty() || !self.gif_rates.is_empty() {
            let active: Vec<_> = names.map(|(slot, name)| (root.join(name), slot)).collect();
            self.items.retain(|key, _| active.contains(key));
            self.gif_rates
                .retain(|path, _| active.iter().any(|(p, slot)| p == path && slot.is_main()));
        }
    }

    pub fn refresh(&mut self, root: &Path, card: &ImageCard, slot: ImageSlot) -> io::Result<bool> {
        let Some(name) = card.source(slot) else {
            return Ok(false);
        };
        if let Some(cached) = self.items.get_mut(&(root.join(name), slot)) {
            // Keep the last good pixels if the file was changed or removed after UI validation.
            *cached = Some(decode(name, root, slot)?.for_canvas());
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn update_gif_rates(
        &mut self,
        cards: &[Card],
        root: &Path,
        reading: &Reading,
        now: Duration,
    ) {
        let images = cards
            .iter()
            .filter(|card| card.visible)
            .filter_map(|card| card.image.as_ref())
            .filter(|image| image.shows_gif());
        if self.gif_rates.is_empty() && !images.clone().any(|image| image.gif_speed_role.is_some())
        {
            return;
        }
        self.gif_rates.clear();
        let mut bindings = HashMap::new();
        for image in images {
            // A GIF has one existing timeline per pathname. Conflicting
            // settings (including a disabled copy) all keep the original rate.
            let binding = image
                .gif_speed_role
                .map(|role| (role, image.gif_speed_bands.unwrap_or_default()));
            bindings
                .entry(root.join(&image.path))
                .and_modify(|active| {
                    if *active != binding {
                        *active = None;
                    }
                })
                .or_insert(binding);
        }
        let cpu = role_rpm(FanRole::Cpu, cards, reading);
        let gpu = role_rpm(FanRole::Gpu, cards, reading);
        for (path, binding) in bindings {
            let rate = match binding {
                Some((FanRole::Cpu, bands)) => Rate::for_rpm(cpu, bands),
                Some((FanRole::Gpu, bands)) => Rate::for_rpm(gpu, bands),
                None => Rate::ORIGINAL,
            };
            if let Some(Some(Asset::Gif(animation))) =
                self.items.get_mut(&(path.clone(), ImageSlot::Main))
            {
                animation.set_rate(now, rate);
            }
            if rate != Rate::ORIGINAL {
                self.gif_rates.insert(path, rate);
            }
        }
    }

    pub fn next_frame(&self) -> Option<Duration> {
        self.items
            .values()
            .filter_map(|item| match item {
                Some(Asset::Gif(animation)) => animation.next_frame(),
                _ => None,
            })
            .min()
    }

    pub fn set_time(&mut self, now: Duration, advance: bool) {
        self.elapsed = now;
        if !advance {
            return;
        }
        for item in self.items.values_mut() {
            if let Some(Asset::Gif(animation)) = item {
                animation.advance(now);
            }
        }
    }

    pub fn paint(
        &mut self,
        frame: &mut Pixmap,
        tile: Tile,
        card: &ImageCard,
        root: &Path,
        reading: &Reading,
    ) -> bool {
        if card.opacity == 0 {
            return true;
        }
        if let Some(path) = card.selected_alternate(reading)
            && self.paint_slot(frame, tile, card, root, (path, ImageSlot::Alternate))
        {
            return true;
        }
        card.source(ImageSlot::Main)
            .is_some_and(|path| self.paint_slot(frame, tile, card, root, (path, ImageSlot::Main)))
    }

    fn paint_slot(
        &mut self,
        frame: &mut Pixmap,
        tile: Tile,
        card: &ImageCard,
        root: &Path,
        (path, slot): (&str, ImageSlot),
    ) -> bool {
        let key = (root.join(path), slot);
        let rate = self.gif_rates.get(&key.0).copied().unwrap_or_default();
        let asset = self
            .items
            .entry(key)
            .or_insert_with(|| decode(path, root, slot).ok().map(Asset::for_canvas));
        let source = match asset {
            Some(Asset::Still(pixels)) => pixels,
            Some(Asset::Gif(animation)) => {
                animation.set_rate(self.elapsed, rate);
                animation.pixels(self.elapsed)
            }
            None => return false,
        };
        let mask = if card.ellipse_clip {
            let (mask, used) = self
                .ellipses
                .entry((tile.w, tile.h))
                .or_insert_with(|| (ellipse_corner(tile.w, tile.h), false));
            *used = true;
            mask.as_ref()
        } else {
            picture_rounded_corner(tile, card)
        };
        paint_with_mask(frame, tile, card, source, mask);
        true
    }
}

fn picture_rounded_corner(tile: Tile, card: &ImageCard) -> Option<&'static Mask> {
    if card.rounded_clip {
        rounded_corner(tile)
    } else {
        None
    }
}

// Short video stays on its existing path and does not opt into ellipse clipping.
pub(crate) fn paint_picture(frame: &mut Pixmap, tile: Tile, card: &ImageCard, source: &RgbaImage) {
    paint_with_mask(
        frame,
        tile,
        card,
        source,
        picture_rounded_corner(tile, card),
    );
}

fn paint_with_mask(
    frame: &mut Pixmap,
    tile: Tile,
    card: &ImageCard,
    source: &RgbaImage,
    corner: Option<&Mask>,
) {
    // Preserve aspect ratio; over 100% zoom crops symmetrically to the card.
    let (iw, ih) = (f64::from(source.width()), f64::from(source.height()));
    let fit = (f64::from(tile.w) / iw).min(f64::from(tile.h) / ih);
    let scale = fit * f64::from(card.scale) / 100.;
    let (cx, cy) = (
        f64::from(tile.x) + f64::from(tile.w) / 2.,
        f64::from(tile.y) + f64::from(tile.h) / 2.,
    );
    let right = (tile.x + tile.w).min(WIDTH as u32);
    let bottom = (tile.y + tile.h).min(HEIGHT as u32);
    let dst = frame.data_mut().as_chunks_mut::<4>().0;
    let tint = card.tint;
    for y in tile.y..bottom {
        let sy = (f64::from(y) + 0.5 - cy) / scale + ih / 2.;
        if !(0. ..ih).contains(&sy) {
            continue;
        }
        let corner_row = corner.and_then(|mask| {
            mask.data()
                .chunks_exact(mask.width() as usize)
                .nth(distance_to_edge(y, tile.y, tile.h))
        });
        for x in tile.x..right {
            let sx = (f64::from(x) + 0.5 - cx) / scale + iw / 2.;
            if !(0. ..iw).contains(&sx) {
                continue;
            }
            let src = source.get_pixel(sx as u32, sy as u32).0;
            let mut alpha = u16::from(src[3]) * u16::from(card.opacity) / 100;
            if let Some(row) = corner_row
                && let Some(&coverage) = row.get(distance_to_edge(x, tile.x, tile.w))
            {
                if coverage == 0 {
                    continue;
                }
                alpha = (alpha * u16::from(coverage) + 127) / 255;
            }
            let out = &mut dst[y as usize * WIDTH + x as usize];
            let rgb = tint.unwrap_or([src[0], src[1], src[2]]);
            for (channel, color) in rgb.into_iter().enumerate() {
                out[channel] =
                    ((u16::from(color) * alpha + u16::from(out[channel]) * (255 - alpha) + 127)
                        / 255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::{Card, CardPlacement, Config, Metric, Preset, random_id},
        monitor::{Reading, Renderer},
        theme_package,
    };

    #[test]
    fn ellipse_does_not_apply_to_the_existing_video_pixel_entry() {
        let pixels = RgbaImage::from_pixel(16, 10, image::Rgba([150, 20, 40, 255]));
        let mut frame = Pixmap::new(WIDTH as u32, HEIGHT as u32).unwrap();
        let tile = Tile {
            x: 50,
            y: 60,
            w: 160,
            h: 100,
        };
        let card = ImageCard {
            ellipse_clip: true,
            ..Default::default()
        };
        paint_picture(&mut frame, tile, &card, &pixels);
        assert_eq!(frame.data().as_chunks::<4>().0[60 * WIDTH + 50][0], 150);
    }

    #[test]
    fn rounded_clip_softens_corners_at_existing_alpha_only() {
        let root = std::env::temp_dir().join(format!("vk-round-picture-{}", random_id().unwrap()));
        std::fs::create_dir(&root).unwrap();
        let source = root.join("sample.png");
        RgbaImage::from_fn(16, 10, |x, y| {
            image::Rgba([255, 0, 0, if (x, y) == (8, 5) { 0 } else { 128 }])
        })
        .save(&source)
        .unwrap();
        let mut card = Card::metric(Metric::Image);
        card.placement = Some(CardPlacement {
            x: 50,
            y: 60,
            width: 160,
            height: 100,
        });
        let image = card.image.as_mut().unwrap();
        image.path = "sample.png".into();
        image.opacity = 50;
        let mut config = Config {
            cards: vec![card],
            ..Default::default()
        };
        config.background.dim = 0;
        config.background.solid = Some([0, 0, 200]);

        let mut renderer = Renderer::new();
        let frame = |renderer: &mut Renderer, cfg: &Config| {
            renderer.render(cfg, &Reading::default(), &root, 0).to_vec()
        };
        let pixel = |frame: &[u8], x: usize, y: usize| frame.as_chunks::<4>().0[y * WIDTH + x];
        let below = [0, 0, 200, 255];
        let ordinary = [64, 0, 150, 255];
        let uncut = frame(&mut renderer, &config);
        std::fs::remove_file(source).unwrap();
        config.cards[0].image.as_mut().unwrap().rounded_clip = true;
        let cut = frame(&mut renderer, &config);
        for (x, y) in [(50, 60), (209, 60), (50, 159), (209, 159)] {
            assert_eq!(pixel(&uncut, x, y), ordinary);
            assert_eq!(pixel(&cut, x, y), below);
        }
        let edge = pixel(&cut, 53, 63);
        assert!(edge[0] > 0 && edge[0] < ordinary[0], "{edge:?}");
        assert!(edge[2] > ordinary[2] && edge[2] < below[2], "{edge:?}");
        for (x, y) in [(206, 63), (53, 156), (206, 156)] {
            assert_eq!(pixel(&cut, x, y), edge);
        }
        for (x, y) in [(62, 60), (50, 72), (90, 90)] {
            assert_eq!(pixel(&cut, x, y), ordinary);
        }
        assert_eq!(pixel(&cut, 130, 110), below, "original transparent pixel");
        assert_eq!(renderer.next_image_frame(), None);
        config.cards[0].image.as_mut().unwrap().rounded_clip = false;
        assert_eq!(frame(&mut renderer, &config), uncut);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rounded_clip_radius_fits_even_short_or_narrow_tiles() {
        let tile = |w, h| Tile { x: 0, y: 0, w, h };
        for (width, height, radius) in [(3, 15, 1), (99, 6, 3), (100, 64, CORNER_RADIUS)] {
            let cut = rounded_corner(tile(width, height)).unwrap();
            assert_eq!((cut.width(), cut.height()), (radius, radius));
            assert!(radius * 2 <= width.min(height));
            assert!(std::ptr::eq(
                cut,
                rounded_corner(tile(width, height)).unwrap()
            ));
        }
        assert!(rounded_corner(tile(1, 10)).is_none());
    }

    #[test]
    fn normal_render_respects_picture_scale_opacity_transparency_and_tile_clip() {
        let root = std::env::temp_dir().join(format!("vk-image-{}", random_id().unwrap()));
        std::fs::create_dir(&root).unwrap();
        let original = RgbaImage::from_fn(2, 2, |x, _| {
            image::Rgba([250, 0, 0, if x == 0 { 255 } else { 0 }])
        });
        original.save(root.join("card.png")).unwrap();
        let card = Card {
            image: Some(ImageCard {
                path: "card.png".into(),
                scale: 100,
                opacity: 50,
                ..Default::default()
            }),
            placement: Some(CardPlacement {
                x: 50,
                y: 60,
                width: 160,
                height: 100,
            }),
            ..Card::metric(Metric::Image)
        };
        let mut config = Config {
            cards: vec![card],
            ..Default::default()
        };
        config.background.dim = 0;
        config.background.solid = Some([0, 0, 200]);
        let toml = config.to_toml().unwrap();
        let parsed: Config = toml::from_str(&toml).unwrap();
        assert_eq!(parsed.cards, config.cards);
        let mut renderer = Renderer::new();
        let render = |renderer: &mut Renderer, cfg: &Config| {
            renderer.render(cfg, &Reading::default(), &root, 0).to_vec()
        };
        let sample = |frame: &[u8], x: usize, y: usize| -> [u8; 4] {
            frame.as_chunks::<4>().0[y * WIDTH + x]
        };
        let regular = render(&mut renderer, &config);
        assert_eq!(sample(&regular, 81, 115), [125, 0, 100, 255]);
        for p in [(55, 115), (155, 115), (65, 150), (80, 170)] {
            assert_eq!(sample(&regular, p.0, p.1), [0, 0, 200, 255]);
        }
        // Editing tint uses the already-cached PNG, even after its ordinary
        // source is moved. Transparent pixels and the opacity blend stay put.
        std::fs::remove_file(root.join("card.png")).unwrap();
        config.cards[0].image.as_mut().unwrap().tint = Some([20, 200, 40]);
        let tinted = render(&mut renderer, &config);
        assert_eq!(sample(&tinted, 81, 115), [10, 100, 120, 255]);
        assert_eq!(sample(&tinted, 155, 115), [0, 0, 200, 255]);
        assert_eq!(sample(&tinted, 65, 150), [0, 0, 200, 255]);
        config.cards[0].image.as_mut().unwrap().tint = None;
        assert_eq!(render(&mut renderer, &config), regular);

        config.cards[0].image.as_mut().unwrap().scale = 200;
        let zoomed = render(&mut renderer, &config);
        assert_eq!(sample(&zoomed, 55, 115), [125, 0, 100, 255]);
        assert_eq!(sample(&zoomed, 49, 115), [0, 0, 200, 255]);
        config.cards[0].image.as_mut().unwrap().opacity = 0;
        assert_eq!(
            sample(&render(&mut renderer, &config), 81, 115),
            [0, 0, 200, 255]
        );

        let path = root.join("shared.vktheme");
        theme_package::export(
            &path,
            &root,
            Preset::capture("Picture test".into(), &config),
            &[],
            &[],
        )
        .unwrap();
        let (exported, assets) = theme_package::import(&path)
            .unwrap()
            .prepare(&root)
            .unwrap();
        assert!(assets.is_none());
        assert!(exported.cards[0].image.as_ref().unwrap().path.is_empty());
        assert!(exported.cards[0].metric == Metric::Image);
        assert!(
            !Config::default()
                .to_toml()
                .unwrap()
                .contains("[cards.image]")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn explicit_reload_uses_new_pixels_without_polling_or_disturbing_hidden_layers() {
        let root = std::env::temp_dir().join(format!("vk-image-{}", random_id().unwrap()));
        std::fs::create_dir(&root).unwrap();
        let save = |rgba| {
            RgbaImage::from_pixel(2, 2, image::Rgba(rgba))
                .save(root.join("picture.png"))
                .unwrap();
        };
        let picture = Card {
            placement: Some(CardPlacement {
                x: 50,
                y: 60,
                width: 160,
                height: 100,
            }),
            image: Some(ImageCard {
                path: "picture.png".into(),
                ..Default::default()
            }),
            locked: true,
            ..Card::metric(Metric::Image)
        };
        let mut cfg = Config {
            cards: vec![picture],
            ..Default::default()
        };
        let mut renderer = Renderer::new();
        let center = |renderer: &mut Renderer, cfg: &Config| {
            renderer
                .render(cfg, &Reading::default(), &root, 0)
                .as_chunks::<4>()
                .0[110 * WIDTH + 130]
        };
        let (red, blue) = ([245, 20, 7, 255], [4, 58, 239, 255]);
        save(red);
        assert_eq!(center(&mut renderer, &cfg), red);
        save(blue);
        assert_eq!(center(&mut renderer, &cfg), red);
        assert!(
            renderer
                .reload_image(&root, cfg.cards[0].image.as_ref().unwrap(), ImageSlot::Main)
                .unwrap()
        );
        assert_eq!(center(&mut renderer, &cfg), blue);
        cfg.cards[0].visible = false;
        assert_ne!(center(&mut renderer, &cfg), blue);
        assert!(
            !renderer
                .reload_image(&root, cfg.cards[0].image.as_ref().unwrap(), ImageSlot::Main)
                .unwrap()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shared_layouts_strip_picture_paths_and_keep_only_the_wallpaper_asset() {
        let root = std::env::temp_dir().join(format!("vk-image-{}", random_id().unwrap()));
        std::fs::create_dir(&root).unwrap();
        let cfg = Config {
            cards: vec![
                Card {
                    image: Some(ImageCard {
                        path: "private-picture.png".into(),
                        scale: 155,
                        opacity: 32,
                        ..Default::default()
                    }),
                    visible: false,
                    locked: true,
                    ..Card::metric(Metric::Image)
                },
                Card {
                    image: Some(ImageCard {
                        path: "private-outline.svg".into(),
                        scale: 90,
                        opacity: 73,
                        ..Default::default()
                    }),
                    ..Card::metric(Metric::Image)
                },
                Card {
                    disk_letter: Some('D'),
                    ..Card::metric(Metric::Disk)
                },
                Card {
                    text_template: "CPU #{cpu_pct}% · 温度 #{cpu_temp}°C".into(),
                    ..Card::metric(Metric::Text)
                },
            ],
            ..Default::default()
        };
        let mut preset = Preset::capture("Three layers".into(), &cfg);
        let package = root.join("shared.vktheme");
        theme_package::export(&package, &root, preset.clone(), &[], &[]).unwrap();
        let (shared, asset) = theme_package::import(&package)
            .unwrap()
            .prepare(&root)
            .unwrap();
        assert!(asset.is_none());
        let mut expected = preset.clone();
        for image in expected.cards.iter_mut().filter_map(|c| c.image.as_mut()) {
            image.path.clear();
        }
        expected.cards[2].disk_letter = None;
        assert_eq!(shared, expected);
        let content = std::fs::read(&package).unwrap();
        for path in ["private-picture.png", "private-outline.svg"] {
            assert!(!content.windows(path.len()).any(|w| w == path.as_bytes()));
        }

        // A hand-written layout may not refer to local files or contain
        // multiple lines, even with a valid empty asset section.
        let mut invalid_text = expected.clone();
        invalid_text.cards[3].text_template.push('\u{2028}');
        for invalid in [&preset, &invalid_text] {
            let layout = serde_json::to_vec(invalid).unwrap();
            std::fs::write(
                &package,
                [
                    b"VKTHEME2".as_slice(),
                    &(layout.len() as u32).to_le_bytes(),
                    &layout,
                    &[0; 5],
                ]
                .concat(),
            )
            .unwrap();
            assert!(theme_package::import(&package).is_err());
        }

        let wallpaper = RgbaImage::from_pixel(2, 2, image::Rgba([12, 34, 56, 255]));
        wallpaper.save(root.join("wall.png")).unwrap();
        preset.visual.as_mut().unwrap().background.path = "wall.png".into();
        let with_wall = root.join("bg.vktheme");
        theme_package::export(&with_wall, &root, preset, &[], &[]).unwrap();
        let (imported, asset) = theme_package::import(&with_wall)
            .unwrap()
            .prepare(&root)
            .unwrap();
        assert_eq!(imported.cards, expected.cards);
        asset.unwrap().save().unwrap().keep();
        let background = imported.visual.unwrap().background.path;
        assert_eq!(
            image::open(root.join(background)).unwrap().into_rgba8(),
            wallpaper
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gif_uses_live_image_cache_and_keeps_last_good_pixels_on_failed_refresh() {
        use std::{borrow::Cow, time::Duration};

        let root = std::env::temp_dir().join(format!("vk-gif-{}", random_id().unwrap()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("animated.GiF");
        let (red, blue, backdrop) = ([126, 4, 8, 255], [2, 4, 122, 255], [1, 6, 10, 255]);
        {
            let file = File::create(&path).unwrap();
            let mut encoder =
                gif::Encoder::new(file, 2, 1, &[0, 0, 0, 251, 2, 6, 4, 2, 235, 0, 0, 0]).unwrap();
            for index in [1, 2] {
                encoder
                    .write_frame(&gif::Frame {
                        width: 2,
                        height: 1,
                        delay: 30,
                        dispose: gif::DisposalMethod::Background,
                        transparent: Some(0),
                        buffer: Cow::Owned(vec![index, 0]),
                        ..Default::default()
                    })
                    .unwrap();
            }
        }
        let mut cfg = Config {
            cards: vec![Card {
                placement: Some(CardPlacement {
                    x: 50,
                    y: 60,
                    width: 160,
                    height: 100,
                }),
                image: Some(ImageCard {
                    path: "animated.GiF".into(),
                    opacity: 50,
                    ..Default::default()
                }),
                ..Card::metric(Metric::Image)
            }],
            ..Default::default()
        };
        cfg.background.solid = Some([1, 6, 10]);
        cfg.background.dim = 0;
        cfg.validate().unwrap();
        let mut renderer = Renderer::new();
        let check = |renderer: &mut Renderer, cfg: &Config, now: Duration| -> [[u8; 4]; 2] {
            renderer.set_image_time(now, false);
            let pixels = renderer
                .render_live(cfg, &Reading::default(), &root, 0, 0, None)
                .as_chunks::<4>()
                .0;
            [pixels[110 * WIDTH + 100], pixels[110 * WIDTH + 160]]
        };
        let time = Duration::from_millis;
        assert_eq!(check(&mut renderer, &cfg, time(0)), [red, backdrop]);
        assert_eq!(renderer.next_image_frame(), Some(time(300)));
        assert_eq!(
            check(&mut renderer, &cfg, time(1000)),
            [red, backdrop],
            "control renders alone do not advance playback"
        );
        renderer.set_image_time(time(1000), true);
        assert_eq!(check(&mut renderer, &cfg, time(1000)), [blue, backdrop]);
        assert_eq!(
            renderer.next_image_frame(),
            None,
            "finite animation stops on last frame"
        );
        std::fs::write(&path, b"GIF89a").unwrap();
        let image = cfg.cards[0].image.as_ref().unwrap();
        assert!(
            renderer
                .reload_image(&root, image, ImageSlot::Main)
                .is_err()
        );
        assert_eq!(check(&mut renderer, &cfg, time(1000)), [blue, backdrop]);
        cfg.cards[0].image.as_mut().unwrap().tint = Some([0, 100, 200]);
        assert_eq!(
            check(&mut renderer, &cfg, time(1000)),
            [[1, 53, 105, 255], backdrop],
        );
        assert_eq!(
            renderer.next_image_frame(),
            None,
            "tint does not restart the GIF"
        );
        cfg.cards[0].image.as_mut().unwrap().scale = 200;
        let edge = |renderer: &mut Renderer, cfg: &Config| {
            renderer
                .render_live(cfg, &Reading::default(), &root, 0, 0, None)
                .as_chunks::<4>()
                .0[60 * WIDTH + 50]
        };
        assert_eq!(edge(&mut renderer, &cfg), [1, 53, 105, 255]);
        cfg.cards[0].image.as_mut().unwrap().rounded_clip = true;
        assert_eq!(edge(&mut renderer, &cfg), backdrop);
        assert_eq!(
            check(&mut renderer, &cfg, time(1000)),
            [[1, 53, 105, 255], backdrop]
        );
        assert_eq!(
            renderer.next_image_frame(),
            None,
            "clip does not restart GIF"
        );
        let image = cfg.cards[0].image.as_mut().unwrap();
        image.rounded_clip = false;
        image.ellipse_clip = true;
        assert_eq!(edge(&mut renderer, &cfg), backdrop);
        assert_eq!(
            check(&mut renderer, &cfg, time(1000)),
            [[1, 53, 105, 255], backdrop]
        );
        assert_eq!(
            renderer.next_image_frame(),
            None,
            "ellipse does not restart GIF"
        );
        cfg.cards[0].visible = false;
        assert_eq!(check(&mut renderer, &cfg, time(1000)), [backdrop; 2]);
        assert_eq!(renderer.next_image_frame(), None);
        assert!(
            !renderer
                .reload_image(&root, cfg.cards[0].image.as_ref().unwrap(), ImageSlot::Main)
                .unwrap()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_fixed_volume_svg_renders_and_reloads_only_valid_ordinary_art() {
        let root = std::env::temp_dir().join(format!("vk-svg-{}", random_id().unwrap()));
        std::fs::create_dir(&root).unwrap();
        let filename = "线稿.svg";
        let path = root.join(filename);
        let draw = |paint| {
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="16"><path d="M0 0H16V16H0Z" fill="{paint}"/></svg>"#
            )
        };
        let red = [245, 20, 7, 255];
        let blue = [4, 58, 239, 255];
        let background = [12, 18, 24, 255];
        std::fs::write(&path, draw("#f51407")).unwrap();
        let image = ImageCard {
            path: filename.into(),
            ..Default::default()
        };
        let mut cfg = Config {
            cards: vec![Card {
                image: Some(image.clone()),
                placement: Some(CardPlacement {
                    x: 50,
                    y: 60,
                    width: 160,
                    height: 100,
                }),
                ..Card::metric(Metric::Image)
            }],
            ..Default::default()
        };
        cfg.background.solid = Some([12, 18, 24]);
        cfg.background.dim = 0;
        let mut renderer = Renderer::new();
        let pixels = |renderer: &mut Renderer, cfg: &Config| {
            let frame = renderer
                .render(cfg, &Reading::default(), &root, 0)
                .as_chunks::<4>()
                .0;
            [frame[110 * WIDTH + 100], frame[110 * WIDTH + 160]]
        };
        assert_eq!(pixels(&mut renderer, &cfg), [red, background]);
        cfg.cards[0].image.as_mut().unwrap().tint = Some([19, 172, 102]);
        assert_eq!(
            pixels(&mut renderer, &cfg),
            [[19, 172, 102, 255], background],
        );
        let picture = cfg.cards[0].image.as_mut().unwrap();
        picture.tint = None;
        picture.scale = 200;
        let corner = |renderer: &mut Renderer, cfg: &Config| {
            renderer
                .render(cfg, &Reading::default(), &root, 0)
                .as_chunks::<4>()
                .0[60 * WIDTH + 50]
        };
        assert_eq!(corner(&mut renderer, &cfg), red);
        cfg.cards[0].image.as_mut().unwrap().rounded_clip = true;
        assert_eq!(corner(&mut renderer, &cfg), background);
        assert_eq!(pixels(&mut renderer, &cfg), [red, background]);
        let picture = cfg.cards[0].image.as_mut().unwrap();
        picture.rounded_clip = false;
        picture.ellipse_clip = true;
        assert_eq!(corner(&mut renderer, &cfg), background);
        assert_eq!(pixels(&mut renderer, &cfg), [red, background]);
        cfg.cards[0].image = Some(image.clone());

        std::fs::write(
            &path,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="16"><text>请转路径</text></svg>"#,
        )
        .unwrap();
        let err = renderer
            .reload_image(&root, &image, ImageSlot::Main)
            .unwrap_err();
        assert!(err.to_string().contains("将文字转成路径"));
        assert_eq!(pixels(&mut renderer, &cfg), [red, background]);

        std::fs::write(&path, draw("#043aef")).unwrap();
        assert_eq!(
            pixels(&mut renderer, &cfg),
            [red, background],
            "no path polling"
        );
        assert!(
            renderer
                .reload_image(&root, &image, ImageSlot::Main)
                .unwrap()
        );
        assert_eq!(pixels(&mut renderer, &cfg), [blue, background]);
        assert_eq!(renderer.next_image_frame(), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn truncated_file_is_rejected_and_renders_without_a_crash() {
        let root = std::env::temp_dir().join(format!("vk-image-{}", random_id().unwrap()));
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("bad.png"), b"not a PNG").unwrap();
        assert!(load("bad.png", &root, ImageSlot::Main).is_err());
        assert!(load("https://example.invalid/test.png", &root, ImageSlot::Main).is_err());
        assert!(load("test.svg", &root, ImageSlot::Main).is_err());
        let mut cfg = Config {
            cards: vec![Card::metric(Metric::Image)],
            ..Default::default()
        };
        cfg.cards[0].image.as_mut().unwrap().path = "bad.png".into();
        assert_eq!(
            Renderer::new()
                .render(&cfg, &Reading::default(), &root, 0)
                .len(),
            crate::RGBA_BYTES
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
