//! Versioned portable layouts with optional static graphics, never archive paths.
mod assets;
mod portable;
#[cfg(test)]
mod portable_tests;
use crate::{
    config::Preset,
    monitor::{load_wallpaper, wallpaper_limits},
    theme_file::{local_theme_path, strip_local_bindings, strip_local_paths, verify_portable},
};
pub use assets::{Asset, SavedAsset};
use image::{ImageEncoder, ImageFormat, ImageReader, codecs::png::PngEncoder};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Cursor, Read, Write},
    path::Path,
};

const MAGIC: [u8; 8] = *b"VKTHEME1";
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

pub fn export(path: &Path, root: &Path, mut theme: Preset) -> io::Result<()> {
    local_theme_path(path, "vktheme")?;
    let wallpaper = strip_local_paths(&mut theme);
    verify_portable(&theme)?;
    let json = serde_json::to_vec(&theme).map_err(io::Error::other)?;
    if json.len() > MAX_LAYOUT {
        return Err(invalid("主题配置超过 64 KiB"));
    }
    let png = if wallpaper.is_empty() {
        Vec::new()
    } else {
        encode_png(&load_wallpaper(&wallpaper, root)?, MAX_IMAGE)?
    };
    write_new(path, |file| {
        file.write_all(&MAGIC)?;
        file.write_all(&(json.len() as u32).to_le_bytes())?;
        file.write_all(&json)?;
        file.write_all(&png)
    })
}

/// V2 is opt-in for a snapshot's selected static primary picture cards.
/// An empty selection deliberately produces the exact V1 format.
pub fn export_with_components(
    path: &Path,
    root: &Path,
    mut theme: Preset,
    selected: &[usize],
) -> io::Result<()> {
    if selected.is_empty() {
        return export(path, root, theme);
    }
    local_theme_path(path, "vktheme")?;
    let sources = theme.clone();
    let wallpaper = strip_local_paths(&mut theme);
    portable::strip_hardware(&mut theme);
    verify_portable(&theme)?;
    let json = serde_json::to_vec(&theme).map_err(io::Error::other)?;
    if json.len() > MAX_LAYOUT {
        return Err(invalid("主题配置超过 64 KiB"));
    }
    let artwork = portable::collect(root, &sources, selected)?;
    let png = if wallpaper.is_empty() {
        Vec::new()
    } else {
        encode_png(&load_wallpaper(&wallpaper, root)?, MAX_IMAGE)?
    };
    portable::commit_export(path, |file| {
        file.write_all(&portable::MAGIC)?;
        file.write_all(&(json.len() as u32).to_le_bytes())?;
        file.write_all(&json)?;
        portable::write(file, &png, &artwork)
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
}

pub fn import(path: &Path) -> io::Result<Package> {
    local_theme_path(path, "vktheme")?;
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(invalid("主题必须是普通本地文件"));
    }
    let mut file = File::open(path)?;
    let mut magic = [0; 8];
    file.read_exact(&mut magic)?;
    let v2 = magic == portable::MAGIC;
    if magic != MAGIC && !v2 {
        return Err(invalid("不支持这个主题包格式或版本"));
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
    let (mut png, artwork) = if v2 {
        portable::strip_hardware(&mut theme);
        portable::read(file, &theme)?
    } else {
        let mut png = Vec::new();
        file.take((MAX_IMAGE + 1) as u64).read_to_end(&mut png)?;
        if png.len() > MAX_IMAGE {
            return Err(invalid("主题背景超过 32 MiB"));
        }
        (png, Vec::new())
    };
    if !png.is_empty() {
        if theme.visual.is_none() {
            return Err(invalid("主题包带有背景，但缺少视觉配置"));
        }
        let mut reader = ImageReader::with_format(Cursor::new(&png), ImageFormat::Png);
        reader.limits(wallpaper_limits());
        let pixels = reader.decode().map_err(io::Error::other)?;
        if v2 {
            png = encode_png(&pixels, MAX_IMAGE)?;
        }
    }
    Ok(Package {
        theme,
        png,
        artwork,
    })
}

/// Prepare every local filename and validate collisions before the caller
/// commits any writes. The V1 wallpaper keeps its original filename scheme.
impl Package {
    pub fn prepare(self, root: &Path) -> io::Result<(Preset, Option<Asset>)> {
        let Self {
            theme: mut preset,
            png,
            artwork,
        } = self;
        let workspace = !artwork.is_empty();
        let mut assets = Asset::default();
        if !png.is_empty() {
            preset
                .visual
                .as_mut()
                .expect("visual validated during import")
                .background
                .path = assets.plan_file(root, "", "png", png, workspace)?;
        }
        for asset in artwork {
            let path = assets.plan_file(root, "art-", asset.extension(), asset.bytes, true)?;
            preset.cards[asset.card]
                .image
                .as_mut()
                .expect("card validated during import")
                .path = path;
        }
        Ok((preset, assets.pending()))
    }
}

fn write_new(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    let result = write(&mut file).and_then(|()| file.sync_all());
    drop(file);
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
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
        let portable_json = root.join("layout.json");
        crate::theme_file::export(&portable_json, preset.clone()).unwrap();
        let shared = crate::theme_file::import(&portable_json)
            .unwrap()
            .visual
            .unwrap();
        assert!(shared.background.path.is_empty());
        assert_eq!(shared.background.wallpaper_fit, WallpaperFit::Contain);
        export(&path, &root, preset.clone()).unwrap();
        let raw = fs::read(&path).unwrap();
        assert!(!raw.windows(19).any(|v| v == b"private-source-name"));
        assert!(export(&path, &root, preset.clone()).is_err());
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
    fn shared_json_and_vktheme_never_activate_existing_local_json_keys() {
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

        let json = root.join("theme.json");
        let package = root.join("theme.vktheme");
        crate::theme_file::export(&json, original.clone()).unwrap();
        export(&package, &root, original.clone()).unwrap();
        for path in [&json, &package] {
            let raw = fs::read(path).unwrap();
            assert!(
                !raw.windows(b"ext.temperature".len())
                    .any(|slice| slice == b"ext.temperature")
            );
            assert!(!raw.windows(b"89321".len()).any(|slice| slice == b"89321"));
        }
        // A handcrafted shared file may contain the old token, even though our
        // exports strip it. Both importers remove it without losing other text.
        fs::write(
            &json,
            serde_json::to_vec(&serde_json::json!({"version":1,"theme":original})).unwrap(),
        )
        .unwrap();
        let layout = serde_json::to_vec(&original).unwrap();
        let mut bytes = Vec::from(MAGIC);
        bytes.extend_from_slice(&(layout.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&layout);
        fs::write(&package, bytes).unwrap();
        for from_shared in [
            crate::theme_file::import(&json).unwrap(),
            import(&package).unwrap().prepare(&root).unwrap().0,
        ] {
            assert_eq!(
                template::expand(&from_shared.cards[0].text_template, &read),
                "私有 -- CPU 6%"
            );
            assert!(
                template::local_json_keys(&from_shared.cards[0].text_template)
                    .next()
                    .is_none()
            );
        }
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
                suffix,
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
