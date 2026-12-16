//! A local static PNG widget. It never interprets the asset as a command.
use crate::{HEIGHT, WIDTH, monitor::Tile};
use image::{ImageFormat, ImageReader, RgbaImage};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::File,
    io::{self, BufReader},
    path::{Path, PathBuf},
};
use tiny_skia::Pixmap;

const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_DIMENSION: u32 = 4096;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ImageCard {
    pub path: String,
    pub scale: u16,
    pub opacity: u8,
}

impl Default for ImageCard {
    fn default() -> Self {
        Self {
            path: String::new(),
            scale: 100,
            opacity: 100,
        }
    }
}

impl ImageCard {
    pub(crate) fn valid(&self) -> bool {
        (10..=200).contains(&self.scale)
            && self.opacity <= 100
            && (self.path.is_empty() || local_png(&self.path))
    }
}

fn local_png(name: &str) -> bool {
    name.len() <= 2048
        && !name.contains("://")
        && !name.starts_with("//")
        && !name.starts_with("\\\\")
        && !name.contains('\0')
        && Path::new(name)
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("png"))
}

/// Validate a PNG before adding it to a card; the same decoder is used for output.
pub fn load(name: &str, root: &Path) -> io::Result<RgbaImage> {
    if !local_png(name) {
        return Err(io::Error::other("仅支持本地 .png 文件"));
    }
    let path = root.join(name);
    #[cfg(windows)]
    if let Some(std::path::Component::Prefix(p)) = path.components().next()
        && !matches!(p.kind(), std::path::Prefix::Disk(_))
    {
        return Err(io::Error::other("仅支持本地磁盘路径"));
    }
    let meta = std::fs::metadata(&path)?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return Err(io::Error::other("PNG 必须是 32 MiB 以下的普通文件"));
    }
    let mut reader = ImageReader::with_format(BufReader::new(File::open(path)?), ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader.decode().map_err(io::Error::other)?.into_rgba8())
}

#[derive(Default)]
pub(crate) struct Cache {
    items: HashMap<PathBuf, Option<RgbaImage>>,
}

impl Cache {
    pub fn retain<'a>(&mut self, root: &Path, names: impl Iterator<Item = &'a str>) {
        let active: Vec<_> = names.map(|name| root.join(name)).collect();
        self.items.retain(|path, _| active.contains(path));
    }

    pub fn invalidate(&mut self, root: &Path, name: &str) -> bool {
        self.items.remove(&root.join(name)).is_some()
    }

    pub fn paint(&mut self, frame: &mut Pixmap, tile: Tile, card: &ImageCard, root: &Path) -> bool {
        if card.opacity == 0 {
            return true;
        }
        if card.path.is_empty() {
            return false;
        }
        let item = self.items.entry(root.join(&card.path)).or_insert_with(|| {
            load(&card.path, root).ok().map(|source| {
                if source.width() > WIDTH as u32 || source.height() > HEIGHT as u32 {
                    image::DynamicImage::ImageRgba8(source)
                        .thumbnail(WIDTH as u32, HEIGHT as u32)
                        .into_rgba8()
                } else {
                    source
                }
            })
        });
        let Some(source) = item else {
            return false;
        };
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
        for y in tile.y..bottom {
            let sy = (f64::from(y) + 0.5 - cy) / scale + ih / 2.;
            if !(0. ..ih).contains(&sy) {
                continue;
            }
            for x in tile.x..right {
                let sx = (f64::from(x) + 0.5 - cx) / scale + iw / 2.;
                if !(0. ..iw).contains(&sx) {
                    continue;
                }
                let src = source.get_pixel(sx as u32, sy as u32).0;
                let out = &mut dst[y as usize * WIDTH + x as usize];
                let alpha = u16::from(src[3]) * u16::from(card.opacity) / 100;
                for channel in 0..3 {
                    out[channel] = ((u16::from(src[channel]) * alpha
                        + u16::from(out[channel]) * (255 - alpha)
                        + 127)
                        / 255) as u8;
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::{Card, CardPlacement, Config, Metric, Preset, random_id},
        monitor::{Reading, Renderer},
        theme_file, theme_package,
    };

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
        config.cards[0].image.as_mut().unwrap().scale = 200;
        let zoomed = render(&mut renderer, &config);
        assert_eq!(sample(&zoomed, 55, 115), [125, 0, 100, 255]);
        assert_eq!(sample(&zoomed, 49, 115), [0, 0, 200, 255]);
        config.cards[0].image.as_mut().unwrap().opacity = 0;
        assert_eq!(
            sample(&render(&mut renderer, &config), 81, 115),
            [0, 0, 200, 255]
        );

        let json = root.join("shared.json");
        theme_file::export(&json, Preset::capture("Picture test".into(), &config)).unwrap();
        let exported = theme_file::import(&json).unwrap();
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
        assert!(renderer.reload_image(&root, cfg.cards[0].image.as_ref().unwrap()));
        assert_eq!(center(&mut renderer, &cfg), blue);
        cfg.cards[0].visible = false;
        assert_ne!(center(&mut renderer, &cfg), blue);
        assert!(!renderer.reload_image(&root, cfg.cards[0].image.as_ref().unwrap()));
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
                    }),
                    visible: false,
                    locked: true,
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
        let json = root.join("shared.json");
        let package = root.join("shared.vktheme");
        theme_file::export(&json, preset.clone()).unwrap();
        theme_package::export(&package, &root, preset.clone()).unwrap();
        let (shared, asset) = theme_package::import(&package)
            .unwrap()
            .prepare(&root)
            .unwrap();
        assert!(asset.is_none());
        assert_eq!(shared, theme_file::import(&json).unwrap());
        let mut expected = preset.clone();
        expected.cards[0].image.as_mut().unwrap().path.clear();
        assert_eq!(shared, expected);
        for file in [&json, &package] {
            assert!(
                !std::fs::read(file)
                    .unwrap()
                    .windows(b"private-picture.png".len())
                    .any(|w| w == b"private-picture.png")
            );
        }

        // Neither format may load a picture from a supplied path, or
        // bypass the single-line rule when all assets have been removed.
        let mut invalid_text = expected.clone();
        invalid_text.cards[2].text_template.push('\u{2028}');
        for invalid in [&preset, &invalid_text] {
            std::fs::write(
                &json,
                serde_json::to_vec(&serde_json::json!({"version": 1, "theme": invalid})).unwrap(),
            )
            .unwrap();
            let layout = serde_json::to_vec(invalid).unwrap();
            std::fs::write(
                &package,
                [
                    b"VKTHEME1".as_slice(),
                    &(layout.len() as u32).to_le_bytes(),
                    &layout,
                ]
                .concat(),
            )
            .unwrap();
            assert!(theme_file::import(&json).is_err());
            assert!(theme_package::import(&package).is_err());
        }

        let wallpaper = RgbaImage::from_pixel(2, 2, image::Rgba([12, 34, 56, 255]));
        wallpaper.save(root.join("wall.png")).unwrap();
        preset.visual.as_mut().unwrap().background.path = "wall.png".into();
        let with_wall = root.join("bg.vktheme");
        theme_package::export(&with_wall, &root, preset).unwrap();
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
    fn truncated_file_is_rejected_and_renders_without_a_crash() {
        let root = std::env::temp_dir().join(format!("vk-image-{}", random_id().unwrap()));
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("bad.png"), b"not a PNG").unwrap();
        assert!(load("bad.png", &root).is_err());
        assert!(load("https://example.invalid/test.png", &root).is_err());
        assert!(load("test.svg", &root).is_err());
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
