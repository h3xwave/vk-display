//! Portable layouts with optional graphics and a text face, never archive paths.
mod assets;
mod font;
pub use font::{FontSource, ThemeFont};
mod portable;
#[cfg(test)]
mod portable_tests;
use crate::{
    config::Preset,
    image_card::TemperatureSwap,
    monitor::{load_wallpaper, wallpaper_limits},
    theme_file::{strip_local_bindings, strip_local_paths, verify_portable},
};
pub use assets::{Asset, SavedAsset};
use image::{ImageEncoder, ImageFormat, ImageReader, codecs::png::PngEncoder};
use std::{
    fs::{self, File},
    io::{self, Cursor, Read, Write},
    path::Path,
};

const MAGIC: [u8; 8] = *b"VKTHEME2";
const MAX_LAYOUT: usize = 64 * 1024;
const MAX_IMAGE: usize = 32 * 1024 * 1024;

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub fn is_package(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("vktheme"))
}

fn local_theme_path(path: &Path) -> io::Result<()> {
    let name = path
        .to_str()
        .ok_or_else(|| invalid("无法识别主题文件路径"))?;
    if name.starts_with('\\') || name.starts_with("//") || name.contains("://") || !is_package(path)
    {
        return Err(invalid("仅接受本地 .vktheme 文件"));
    }
    Ok(())
}

/// The same container holds a bare layout, a wallpaper, or selected artwork.
/// A static temperature backup always needs its own selected primary.
pub fn export(
    path: &Path,
    root: &Path,
    theme: Preset,
    primary: &[usize],
    backups: &[usize],
) -> io::Result<()> {
    export_with_font(path, root, theme, primary, backups, None)
}

/// Attach the font only after the sender explicitly approves this export.
pub fn export_with_font(
    path: &Path,
    root: &Path,
    mut theme: Preset,
    primary: &[usize],
    backups: &[usize],
    font: Option<FontSource>,
) -> io::Result<()> {
    local_theme_path(path)?;
    let font = font
        .map(|source| {
            portable::require_text(&theme)?;
            source.collect(root, theme.visual.as_ref().and_then(|v| v.theme_font))
        })
        .transpose()?;
    let sources = theme.clone();
    let wallpaper = strip_local_paths(&mut theme);
    verify_portable(&theme)?;
    let json = serde_json::to_vec(&theme).map_err(io::Error::other)?;
    if json.len() > MAX_LAYOUT {
        return Err(invalid("主题配置超过 64 KiB"));
    }
    let artwork = portable::collect(root, &sources, primary, backups)?;
    let png = if wallpaper.is_empty() {
        Vec::new()
    } else {
        encode_png(&load_wallpaper(&wallpaper, root)?, MAX_IMAGE)?
    };
    portable::commit_export(path, |file| {
        file.write_all(&MAGIC)?;
        file.write_all(&(json.len() as u32).to_le_bytes())?;
        file.write_all(&json)?;
        portable::write(file, &png, &artwork, font.as_deref())
    })
}

// Preserve channel count and bit depth. Expanding a valid grayscale or RGB
// wallpaper to RGBA can exceed the very same decode limit on import.
fn encode_png(image: &image::DynamicImage, limit: usize) -> io::Result<Vec<u8>> {
    let mut out = BoundedImage {
        bytes: Vec::new(),
        limit,
        overflowed: false,
    };
    // Encode pixels only, never the original metadata or source path.
    let result = PngEncoder::new(&mut out).write_image(
        image.as_bytes(),
        image.width(),
        image.height(),
        image.color().into(),
    );
    // The encoder may write the final PNG chunk on drop and discard its error.
    if out.overflowed {
        return Err(invalid("主题背景打包后超过 32 MiB，请缩小原图"));
    }
    result.map_err(io::Error::other)?;
    Ok(out.bytes)
}

struct BoundedImage {
    bytes: Vec<u8>,
    limit: usize,
    overflowed: bool,
}

impl Write for BoundedImage {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit - self.bytes.len() {
            self.overflowed = true;
            return Err(io::ErrorKind::WriteZero.into());
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub struct Package {
    theme: Preset,
    png: Vec<u8>,
    artwork: Vec<portable::Artwork>,
    font: Option<Vec<u8>>,
}

pub fn import(path: &Path) -> io::Result<Package> {
    local_theme_path(path)?;
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(invalid("主题必须是普通本地文件"));
    }
    let mut file = File::open(path)?;
    let mut magic = [0; 8];
    file.read_exact(&mut magic)?;
    if magic != MAGIC {
        return Err(invalid("不支持这个主题包格式"));
    }
    let mut layout_size = [0; 4];
    file.read_exact(&mut layout_size)?;
    let layout_size = u32::from_le_bytes(layout_size) as usize;
    if layout_size > MAX_LAYOUT {
        return Err(invalid("主题配置超过 64 KiB"));
    }
    let mut raw = vec![0; layout_size];
    file.read_exact(&mut raw)?;
    let mut theme: Preset = serde_json::from_slice(&raw).map_err(io::Error::other)?;
    verify_portable(&theme)?;
    strip_local_bindings(&mut theme);
    let portable::Payload {
        mut png,
        artwork,
        font,
    } = portable::read(file, &theme)?;
    if !png.is_empty() {
        if theme.visual.is_none() {
            return Err(invalid("主题包带有背景，但缺少视觉配置"));
        }
        let mut reader = ImageReader::with_format(Cursor::new(&png), ImageFormat::Png);
        reader.limits(wallpaper_limits());
        let pixels = reader.decode().map_err(io::Error::other)?;
        png = encode_png(&pixels, MAX_IMAGE)?;
    }
    Ok(Package {
        theme,
        png,
        artwork,
        font,
    })
}

/// Prepare every local filename and validate collisions before the caller
/// commits any writes.
impl Package {
    pub fn prepare(self, root: &Path) -> io::Result<(Preset, Option<Asset>)> {
        let Self {
            theme: mut preset,
            png,
            artwork,
            font,
        } = self;
        let block_reuse = !artwork.is_empty() || (font.is_some() && !png.is_empty());
        let mut assets = Asset::default();
        if !png.is_empty() {
            preset
                .visual
                .as_mut()
                .expect("visual validated during import")
                .background
                .path = assets.plan_file(root, "", "png", png, block_reuse)?;
        }
        for asset in artwork {
            let image = preset.cards[asset.card]
                .image
                .as_mut()
                .expect("card validated during import");
            let prefix = if asset.backup.is_some() {
                "art-alt-"
            } else {
                "art-"
            };
            let path = assets.plan_file(root, prefix, asset.extension(), asset.bytes, true)?;
            if let Some(rule) = asset.backup {
                image.temperature_swap = Some(TemperatureSwap {
                    sensor: rule.sensor,
                    threshold_c: rule.threshold_c,
                    alternate_path: path,
                    ..Default::default()
                });
            } else {
                image.path = path;
            }
        }
        if let Some(bytes) = font {
            let id = ThemeFont::of(&bytes);
            assets.plan_file(root, "font-", "ttf", bytes, block_reuse)?;
            preset
                .visual
                .as_mut()
                .expect("checked text theme")
                .theme_font = Some(id);
        }
        Ok((preset, assets.pending()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, WallpaperFit, random_id};

    #[test]
    fn package_round_trips_pixels_without_paths_and_never_overwrites() {
        let root = std::env::temp_dir().join(format!("vk-package-{}", random_id().unwrap()));
        fs::create_dir(&root).unwrap();
        let source = root.join("private-source-name.png");
        let img = image::RgbaImage::from_pixel(13, 7, image::Rgba([111, 67, 42, 255]));
        img.save(&source).unwrap();
        let path = root.join("theme.vktheme");
        let mut original = Config::default();
        original.background.path = source.to_str().unwrap().into();
        original.background.crop = [500, 500, 9000, 9000];
        original.background.wallpaper_fit = WallpaperFit::Contain;
        original.background.dim = 0;
        let preset = Preset::capture("Wall".into(), &original);
        export(&path, &root, preset.clone(), &[], &[]).unwrap();
        let raw = fs::read(&path).unwrap();
        assert!(!raw.windows(19).any(|v| v == b"private-source-name"));
        assert!(export(&path, &root, preset, &[], &[]).is_err());
        assert_eq!(fs::read(&path).unwrap(), raw);

        fs::remove_file(source).unwrap();
        let (restored, asset) = import(&path).unwrap().prepare(&root).unwrap();
        let visual = restored.visual.as_ref().unwrap();
        let background = root.join(&visual.background.path);
        assert!(!background.exists());
        assert_eq!(visual.background.crop, original.background.crop);
        assert_eq!(visual.background.wallpaper_fit, WallpaperFit::Contain);
        asset.unwrap().save().unwrap().keep();
        assert_eq!(
            load_wallpaper(&visual.background.path, &root)
                .unwrap()
                .into_rgba8(),
            img
        );
        // Reusing an identical standalone wallpaper must never make it
        // part of cancellation cleanup. Windows keeps the existing handle
        // stable through save/accept, like any other shared asset.
        let (same, reuse) = import(&path).unwrap().prepare(&root).unwrap();
        assert_eq!(same, restored);
        #[cfg(windows)]
        {
            let held = reuse.unwrap().save().unwrap();
            assert!(
                fs::OpenOptions::new()
                    .write(true)
                    .open(&background)
                    .is_err()
            );
            drop(held);
        }
        #[cfg(not(windows))]
        assert!(reuse.is_none());
        assert!(background.is_file());
        let mut restored_cfg = Config::default();
        restored.apply(&mut restored_cfg);
        assert_eq!(restored_cfg.cards, original.cards);
        let mut renderer = crate::monitor::Renderer::new();
        let reading = crate::monitor::Reading::default();
        let actual = renderer.render(&restored_cfg, &reading, &root, 0);
        assert!(actual.as_chunks::<4>().0.contains(&[111, 67, 42, 255]));
        assert!(renderer.wallpaper_warning.is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn portable_layout_roundtrips_the_default_and_selected_builtin_key() {
        use crate::{
            config::{Card, InstrumentShape, Metric},
            icons::Icon,
        };
        let root = std::env::temp_dir().join(format!("vk-icon-theme-{}", random_id().unwrap()));
        fs::create_dir(&root).unwrap();
        let mut config = Config {
            cards: vec![Card::instrument(Metric::Cpu, InstrumentShape::Dial)],
            ..Config::default()
        };
        config.background.path.clear();
        let has_glyph = |bytes: &[u8]| {
            bytes
                .windows(b"center_glyph".len())
                .any(|w| w == b"center_glyph")
        };
        for (name, glyph) in [
            ("default", None),
            ("builtin", Some(Icon::Pump)),
            ("reset", None),
        ] {
            config.cards[0].instrument.as_mut().unwrap().center_glyph = glyph;
            let preset = Preset::capture(name.into(), &config);
            config.presets = vec![preset.clone()];
            let toml = config.to_toml().unwrap();
            assert_eq!(has_glyph(toml.as_bytes()), glyph.is_some());
            assert_eq!(toml::from_str::<Config>(&toml).unwrap(), config);
            let package = root.join(format!("{name}.vktheme"));
            export(&package, &root, preset.clone(), &[], &[]).unwrap();
            let bytes = fs::read(&package).unwrap();
            assert_eq!(&bytes[..MAGIC.len()], MAGIC.as_slice());
            assert_eq!(has_glyph(&bytes), glyph.is_some());
            let (restored, attachment) = import(&package).unwrap().prepare(&root).unwrap();
            assert!(attachment.is_none());
            assert_eq!(restored, preset);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn selected_picture_and_builtin_gauge_icon_restore_together() {
        use crate::{
            WIDTH,
            config::{Card, CardPlacement, Effect, InstrumentShape, Metric},
            icons::Icon,
            image_card::ImageCard,
            monitor::{Reading, Renderer},
        };
        let root = std::env::temp_dir().join(format!("vk-icon-art-{}", random_id().unwrap()));
        let sender = root.join("sender");
        let receiver = root.join("clean");
        fs::create_dir_all(&sender).unwrap();
        fs::create_dir(&receiver).unwrap();
        let picture = [241, 46, 81, 255];
        image::RgbaImage::from_pixel(4, 2, image::Rgba(picture))
            .save(sender.join("ordinary.png"))
            .unwrap();
        let mut config = Config {
            cards: vec![
                Card {
                    placement: Some(CardPlacement {
                        x: 32,
                        y: 44,
                        width: 260,
                        height: 260,
                    }),
                    ..Card::instrument(Metric::Cpu, InstrumentShape::Dial)
                },
                Card {
                    placement: Some(CardPlacement {
                        x: 330,
                        y: 60,
                        width: 160,
                        height: 100,
                    }),
                    image: Some(ImageCard {
                        path: "ordinary.png".into(),
                        ..ImageCard::default()
                    }),
                    ..Card::metric(Metric::Image)
                },
            ],
            ..Config::default()
        };
        config.background.effect = Effect::Off;
        for (name, glyph) in [("chosen", Some(Icon::Pump)), ("defaults", None)] {
            config.cards[0].instrument.as_mut().unwrap().center_glyph = glyph;
            let package = root.join(format!("{name}.vktheme"));
            let theme = Preset::capture(name.into(), &config);
            export(&package, &sender, theme, &[1], &[]).unwrap();
            let bytes = fs::read(package).unwrap();
            assert!(bytes.starts_with(&MAGIC));
            assert_eq!(
                bytes
                    .windows(b"center_glyph".len())
                    .any(|w| w == b"center_glyph"),
                glyph.is_some(),
            );
        }
        fs::remove_dir_all(sender).unwrap();
        let (theme, asset) = import(&root.join("chosen.vktheme"))
            .unwrap()
            .prepare(&receiver)
            .unwrap();
        assert_eq!(fs::read_dir(&receiver).unwrap().count(), 0);
        asset.unwrap().save().unwrap().keep();
        assert_eq!(fs::read_dir(&receiver).unwrap().count(), 1);
        let mut applied = Config::default();
        theme.apply(&mut applied);
        assert_eq!(
            applied.cards[0].instrument.as_ref().unwrap().center_glyph,
            Some(Icon::Pump),
        );
        let mut render = Renderer::new();
        let reading = Reading::default();
        let selected = render.render(&applied, &reading, &receiver, 0).to_vec();
        assert_eq!(selected.as_chunks::<4>().0[110 * WIDTH + 410], picture);
        applied.cards[0].instrument.as_mut().unwrap().center_glyph = None;
        let default_icon = render.render(&applied, &reading, &receiver, 0);
        assert_ne!(default_icon, selected.as_slice());
        assert_eq!(default_icon.as_chunks::<4>().0[110 * WIDTH + 410], picture);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shared_themes_never_activate_existing_local_json_keys() {
        use crate::{
            config::{Card, Config, Metric},
            monitor::{Reading, template},
        };
        let root = std::env::temp_dir().join(crate::config::random_id().unwrap());
        fs::create_dir(&root).unwrap();
        let local = Config {
            cards: vec![Card {
                text_template: "私有 #{ext.temperature} CPU #{cpu_pct}%".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        let original = Preset::capture("本地版面".into(), &local);
        let read = Reading {
            local_json: [("temperature".into(), "89321".into())].into(),
            cpu_pct: Some(6),
            ..Reading::default()
        };
        let mut local_draft = Config::default();
        original.apply(&mut local_draft);
        assert_eq!(
            template::expand(&local_draft.cards[0].text_template, &read),
            "私有 89321 CPU 6%"
        );

        let package = root.join("theme.vktheme");
        export(&package, &root, original.clone(), &[], &[]).unwrap();
        let raw = fs::read(&package).unwrap();
        assert!(
            !raw.windows(b"ext.temperature".len())
                .any(|slice| slice == b"ext.temperature")
        );
        assert!(!raw.windows(5).any(|slice| slice == b"89321"));
        // A handcrafted layout can contain a token even though export strips it.
        let layout = serde_json::to_vec(&original).unwrap();
        let mut bytes = Vec::from(MAGIC);
        bytes.extend_from_slice(&(layout.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&layout);
        bytes.extend_from_slice(&[0; 5]); // empty wallpaper and no artwork
        fs::write(&package, bytes).unwrap();
        let from_shared = import(&package).unwrap().prepare(&root).unwrap().0;
        assert_eq!(
            template::expand(&from_shared.cards[0].text_template, &read),
            "私有 -- CPU 6%"
        );
        assert!(
            template::local_json_keys(&from_shared.cards[0].text_template)
                .next()
                .is_none()
        );
        assert_eq!(
            original.cards[0].text_template,
            local.cards[0].text_template
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn png_keeps_the_source_decode_budget_and_all_integer_channels() {
        use image::ColorType::*;
        for color in [L8, La8, Rgb8, Rgba8, L16, La16, Rgb16, Rgba16] {
            let image = image::DynamicImage::new(9, 5, color);
            let png = encode_png(&image, MAX_IMAGE).unwrap();
            let mut reader = ImageReader::with_format(Cursor::new(&png), ImageFormat::Png);
            reader.limits(wallpaper_limits());
            let decoded = reader.decode().unwrap();
            assert_eq!(decoded.color(), color);
            assert_eq!(decoded.as_bytes(), image.as_bytes());
        }
        let unsupported = image::DynamicImage::new_rgb32f(2, 2);
        assert!(encode_png(&unsupported, MAX_IMAGE).is_err());
    }

    #[test]
    fn png_size_limit_includes_the_last_chunk() {
        let image = image::DynamicImage::new_rgb8(3, 2);
        let png = encode_png(&image, MAX_IMAGE).unwrap();
        assert_eq!(encode_png(&image, png.len()).unwrap(), png);
        assert!(encode_png(&image, png.len() - 1).is_err());
        assert!(encode_png(&image, 1).is_err());
    }

    #[test]
    fn bare_layout_uses_the_full_envelope_and_rejects_retired_or_damaged_files() {
        let root = std::env::temp_dir().join(random_id().unwrap());
        fs::create_dir(&root).unwrap();
        let path = root.join("layout.VKTHEME");
        let json = root.join("theme.json");
        let mut theme = Preset::midnight_aurora();
        let gradient = Some(crate::config::BackgroundGradient::Linear {
            colors: [[1, 20, 48], [42, 67, 81]],
            start: [0, 500],
            end: [1000, 500],
        });
        theme.visual.as_mut().unwrap().background.gradient = gradient;
        assert!(export(&json, &root, theme.clone(), &[], &[]).is_err());
        assert!(!json.exists());
        assert!(local_theme_path(Path::new("//remote/share/theme.vktheme")).is_err());
        export(&path, &root, theme.clone(), &[], &[]).unwrap();
        let (restored, assets) = import(&path).unwrap().prepare(&root).unwrap();
        assert_eq!(restored, theme);
        assert!(assets.is_none());
        let bytes = fs::read(&path).unwrap();
        assert_eq!(&bytes[..8], &MAGIC);
        let end = 12 + u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
        assert_eq!(&bytes[end..], &[0; 5]);
        let retired = [b"VKTHEME1".as_slice(), &bytes[8..end]].concat();
        let old_json = serde_json::to_vec(&serde_json::json!({"version":1,"theme":theme})).unwrap();
        fs::write(&json, &old_json).unwrap();
        assert!(import(&json).is_err());
        for bad in [
            retired,
            old_json,
            bytes[..end + 4].to_vec(),
            [bytes.as_slice(), &[1]].concat(),
        ] {
            fs::write(&path, bad).unwrap();
            assert!(import(&path).is_err());
        }
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_packages_do_not_extract_any_file() {
        let root = std::env::temp_dir().join(format!("vk-package-{}", random_id().unwrap()));
        fs::create_dir(&root).unwrap();
        let path = root.join("bad.vktheme");
        let mut preset = Preset::midnight_aurora();
        let encode = |p: &Preset, suffix: &[u8]| {
            let json = serde_json::to_vec(p).unwrap();
            [
                MAGIC.as_slice(),
                &(json.len() as u32).to_le_bytes(),
                &json,
                &(suffix.len() as u32).to_le_bytes(),
                suffix,
                &[0],
            ]
            .concat()
        };
        fs::write(&path, encode(&preset, b"not a PNG")).unwrap();
        assert!(import(&path).is_err());
        preset.visual.as_mut().unwrap().background.path = "../../foreign.png".into();
        fs::write(&path, encode(&preset, b"")).unwrap();
        assert!(import(&path).is_err());
        fs::write(&path, [MAGIC.as_slice(), &u32::MAX.to_le_bytes()].concat()).unwrap();
        assert!(import(&path).is_err());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }
}
