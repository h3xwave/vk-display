//! An isolated shaping/raster cache, used only for text-card content.
use super::{Tile, fit_display_text, text_pixels};
use crate::text_font::Choice;
use cosmic_text::{
    Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Wrap, fontdb,
    ttf_parser,
};
use std::{io, sync::Arc};
use tiny_skia::Pixmap;

pub struct TextFont {
    font: FontSystem,
    swash: SwashCache,
    sizes: [Buffer; 3],
}

impl TextFont {
    /// Decode one verified file off the render loop; the result holds no path.
    pub fn load(choice: &Choice, locale: String) -> io::Result<Self> {
        Self::from_bytes(choice.read()?, locale)
    }

    pub(crate) fn from_bytes(bytes: Vec<u8>, locale: String) -> io::Result<Self> {
        let error = || io::Error::from(io::ErrorKind::InvalidData);
        // One TrueType outline face, not a collection or an OpenType/CFF file.
        if !bytes.starts_with(b"\x00\x01\x00\x00") {
            return Err(error());
        }
        let face = ttf_parser::Face::parse(&bytes, 0).map_err(|_| error())?;
        if face.tables().glyf.is_none() {
            return Err(error());
        }
        let mut db = fontdb::Database::new();
        let faces = db.load_font_source(fontdb::Source::Binary(Arc::new(bytes)));
        let [id] = &faces[..] else {
            return Err(error());
        };
        let family = db
            .face(*id)
            .and_then(|face| face.families.first())
            .map(|(name, _)| name.clone())
            .ok_or_else(error)?;
        db.set_sans_serif_family(family);
        let mut font = FontSystem::new_with_locale_and_db(locale, db);
        font.get_font(*id).ok_or_else(error)?;
        let sizes = [(14., 19.), (19., 24.), (32., 40.)]
            .map(|(size, height)| Buffer::new(&mut font, Metrics::new(size, height)));
        Ok(Self {
            font,
            sizes,
            swash: SwashCache::new(),
        })
    }

    pub(super) fn draw(
        &mut self,
        frame: &mut Pixmap,
        tile: Tile,
        line: &str,
        ink: [u8; 4],
    ) -> bool {
        if ink[3] == 0 || line.is_empty() {
            return true;
        }
        let width = tile.w - 20;
        let end = line
            .char_indices()
            .nth(180)
            .map_or(line.len(), |(at, _)| at);
        let line = &line[..end];
        let attrs = Attrs::new().family(Family::SansSerif);
        let font = &mut self.font;
        for (index, buffer) in self.sizes.iter_mut().enumerate().rev() {
            let height = buffer.metrics().line_height as u32;
            if height > tile.h {
                continue;
            }
            buffer.set_wrap(font, Wrap::None);
            buffer.set_size(font, None, None);
            buffer.set_text(font, line, &attrs, Shaping::Advanced);
            let Some(run) = buffer.layout_runs().next() else {
                return false;
            };
            if run.glyphs.iter().any(|glyph| glyph.glyph_id == 0) {
                // Do not show tofu or combine two incompatible fallback fonts.
                // Keep the existing system shaping and fallback for the entire line.
                return false;
            }
            if run.line_w > width as f32 {
                if index != 0 {
                    continue;
                }
                fit_display_text(buffer, font, &attrs, line, width);
            }
            let Some(run) = buffer.layout_runs().next() else {
                return false;
            };
            if run.glyphs.iter().any(|glyph| glyph.glyph_id == 0) {
                return false;
            }
            let center = ((width as f32 - run.line_w).max(0.) / 2.) as u32;
            let y = (tile.h - height) / 2;
            let mut draw = text_pixels(
                frame,
                (tile.x + 10 + center, tile.y + y),
                width - center,
                ink,
            );
            buffer.draw(
                font,
                &mut self.swash,
                Color::rgb(ink[0], ink[1], ink[2]),
                |px, py, w, h, color| {
                    let height = (tile.h - y).saturating_sub(py.max(0) as u32);
                    draw(px, py, w, h.min(height), color);
                },
            );
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        WIDTH,
        config::{Card, CardPlacement, Config, Metric},
        monitor::{Reading, Renderer},
    };
    use std::path::Path;

    #[test]
    fn ordinary_local_face_changes_only_text_pixels_and_missing_glyphs_keep_default() {
        let mut renderer = Renderer::new();
        let mut cfg = Config {
            cards: vec![
                Card {
                    text_template: "Wavy 0123 / #{cpu_pct}%".into(),
                    placement: Some(CardPlacement {
                        x: 35,
                        y: 40,
                        width: 356,
                        height: 103,
                    }),
                    ..Card::metric(Metric::Text)
                },
                Card {
                    placement: Some(CardPlacement {
                        x: 455,
                        y: 40,
                        width: 260,
                        height: 103,
                    }),
                    ..Card::metric(Metric::Cpu)
                },
            ],
            ..Config::default()
        };
        let reading = Reading {
            cpu_pct: Some(0),
            ..Default::default()
        };
        cfg.validate().unwrap();
        let settings = cfg.to_toml().unwrap();
        let root = Path::new(".");
        let original = renderer.render(&cfg, &reading, root, 0).to_vec();
        let mut missing = cfg.clone();
        missing.cards[0].text_template = "缺字仍可显示".into();
        let fallback = renderer.render(&missing, &reading, root, 0).to_vec();
        let font = TextFont::from_bytes(
            epaint_default_fonts::HACK_REGULAR.to_vec(),
            renderer.text_font_locale().to_owned(),
        )
        .unwrap();
        assert!(renderer.set_text_font(Some(font)));
        let custom = renderer.render_live(&cfg, &reading, root, 0, 0, None);
        assert_ne!(
            original, custom,
            "ordinary supported glyphs should actually change"
        );
        for (i, (before, after)) in original
            .as_chunks::<4>()
            .0
            .iter()
            .zip(custom.as_chunks::<4>().0)
            .enumerate()
        {
            let (x, y) = (i % WIDTH, i / WIDTH);
            if !(35..391).contains(&x) || !(40..143).contains(&y) {
                assert_eq!(before, after, "another layer or the background changed");
            }
        }
        assert_eq!(renderer.render(&missing, &reading, root, 0), fallback);
        assert_eq!(cfg.to_toml().unwrap(), settings);
        assert!(renderer.set_text_font(None));
        assert!(!renderer.set_text_font(None));
        assert_eq!(renderer.render(&cfg, &reading, root, 0), original);
        cfg.cards[0].text_template = "Safe 0".into();
        assert!(cfg.validate().is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn native_fixed_volume_normal_ttf_is_cached_after_its_source_disappears() {
        let dir =
            std::env::temp_dir().join(format!("vk-font-{}", crate::config::random_id().unwrap()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("public-Hack.ttf");
        std::fs::write(&path, epaint_default_fonts::HACK_REGULAR).unwrap();
        let choice = Choice::new(path.to_str().unwrap().to_owned()).unwrap();
        let mut renderer = Renderer::new();
        let locale = renderer.text_font_locale().to_owned();
        let mut card = Card::metric(Metric::Text);
        card.text_template = "Public W0M".into();
        let cfg = Config {
            cards: vec![card],
            ..Default::default()
        };
        let reading = Reading::default();
        let baseline = renderer.render(&cfg, &reading, &dir, 0).to_vec();
        let font = TextFont::load(&choice, locale.clone()).unwrap();
        renderer.set_text_font(Some(font));
        let custom = renderer.render(&cfg, &reading, &dir, 0).to_vec();
        assert_ne!(baseline, custom);
        std::fs::remove_file(path).unwrap();
        assert!(TextFont::load(&choice, locale).is_err());
        assert_eq!(renderer.render(&cfg, &reading, &dir, 0), custom);
        std::fs::remove_dir(dir).unwrap();
    }
}
