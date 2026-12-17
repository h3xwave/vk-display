//! An isolated shaping/raster cache, used only for text-card content.
use super::{Tile, fit_display_text, text_numbers::NumberLayout, text_pixels};
use crate::text_font::Choice;
use cosmic_text::{
    Attrs, AttrsOwned, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Wrap,
    fontdb, ttf_parser,
};
use std::{io, sync::Arc};
use tiny_skia::Pixmap;

pub struct TextFont {
    font: FontSystem,
    attrs: AttrsOwned,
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
        let face = db.face(*id).ok_or_else(error)?;
        let (family, _) = face.families.first().ok_or_else(error)?;
        // Shape with this single face's declared attributes, not the default
        // regular sans-serif request. The same match also applies to elision.
        let attrs = Attrs::new()
            .family(Family::Name(family))
            .style(face.style)
            .stretch(face.stretch)
            .weight(face.weight);
        if db.query(&fontdb::Query {
            families: &[attrs.family],
            style: attrs.style,
            stretch: attrs.stretch,
            weight: attrs.weight,
        }) != Some(*id)
        {
            return Err(error());
        }
        let attrs = AttrsOwned::new(&attrs);
        let mut font = FontSystem::new_with_locale_and_db(locale, db);
        font.get_font(*id).ok_or_else(error)?;
        let sizes = [(14., 19.), (19., 24.), (32., 40.)]
            .map(|(size, height)| Buffer::new(&mut font, Metrics::new(size, height)));
        Ok(Self {
            font,
            attrs,
            sizes,
            swash: SwashCache::new(),
        })
    }

    pub(super) fn draw_number(
        &mut self,
        frame: &mut Pixmap,
        tile: Tile,
        line: &str,
        ink: [u8; 4],
        layout: &NumberLayout,
    ) -> bool {
        let attrs = self.attrs.as_attrs();
        super::text_numbers::draw(
            self.sizes
                .iter_mut()
                .rev()
                .map(|buffer| (buffer, attrs.clone())),
            (&mut self.font, &mut self.swash),
            (frame, tile, ink),
            line,
            layout,
        )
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
        let attrs = self.attrs.as_attrs();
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
        let mut fullwidth = missing.clone();
        fullwidth.cards[0].text_template = "温度４８°C，正常".into();
        let ordinary_fullwidth = renderer.render(&fullwidth, &reading, root, 0).to_vec();
        fullwidth.cards[0].text_tabular_units = true;
        let mut signed = missing.clone();
        signed.cards[0].text_template = "温度-11.1°C，正常".into();
        let ordinary_signed = renderer.render(&signed, &reading, root, 0).to_vec();
        signed.cards[0].text_tabular_units = true;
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
        assert!(renderer.render(&fullwidth, &reading, root, 0) == ordinary_fullwidth);
        assert_eq!(renderer.render(&signed, &reading, root, 0), ordinary_signed);
        assert_eq!(cfg.to_toml().unwrap(), settings);
        assert!(renderer.set_text_font(None));
        assert!(!renderer.set_text_font(None));
        assert_eq!(renderer.render(&cfg, &reading, root, 0), original);
        cfg.cards[0].text_template = "Safe 0".into();
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn public_light_face_is_used_for_both_text_and_elision() {
        let mut font =
            TextFont::from_bytes(epaint_default_fonts::UBUNTU_LIGHT.to_vec(), "en".into()).unwrap();
        let face = font.font.db().faces().next().unwrap();
        let id = face.id;
        let attrs = font.attrs.as_attrs();
        assert_eq!(attrs.family, Family::Name(&face.families[0].0));
        assert_eq!(
            (attrs.style, attrs.stretch, attrs.weight),
            (face.style, face.stretch, face.weight)
        );
        assert_eq!(attrs.weight, cosmic_text::Weight::LIGHT);
        let mut frame = Pixmap::new(WIDTH as u32, crate::HEIGHT as u32).unwrap();
        let tile = Tile {
            x: 5,
            y: 8,
            w: 76,
            h: 60,
        };
        assert!(font.draw(
            &mut frame,
            tile,
            "Normal text in a narrow card, 123",
            [255; 4]
        ));
        assert!(
            frame.data().iter().any(|&b| b != 0),
            "no visible text pixels"
        );
        let run = font.sizes[0].layout_runs().next().unwrap();
        assert!(run.text.ends_with('…'));
        assert!(run.line_w <= (tile.w - 20) as f32);
        assert!(!run.glyphs.is_empty());
        assert!(
            run.glyphs
                .iter()
                .all(|glyph| glyph.font_id == id && glyph.glyph_id != 0)
        );
    }

    #[test]
    fn proportional_figures_keep_existing_sign_and_point_glyphs_at_fixed_positions() {
        let mut font =
            TextFont::from_bytes(epaint_default_fonts::UBUNTU_LIGHT.to_vec(), "en".into()).unwrap();
        // The public stock font has standard proportional figure alternates.
        // Exercise them in-memory without shipping another font or changing the selector.
        let mut attrs = font.attrs.as_attrs();
        attrs
            .font_features
            .enable(cosmic_text::FeatureTag::new(b"pnum"));
        let buffer = &mut font.sizes[2];
        let mut sample = |text| {
            buffer.set_wrap(&mut font.font, Wrap::None);
            buffer.set_size(&mut font.font, None, None);
            buffer.set_text(&mut font.font, text, &attrs, Shaping::Advanced);
            let run = buffer.layout_runs().next().unwrap();
            let original_width = run.line_w;
            let original_symbols = [run.glyphs[0].glyph_id, run.glyphs[4].glyph_id];
            let (fixed_width, glyphs) =
                super::super::text_numbers::place(&mut font.font, run).unwrap();
            let fixed_symbols = [&glyphs[0], &glyphs[4]].map(|g| (g.x, g.y, g.cache_key.glyph_id));
            assert_eq!(original_symbols, fixed_symbols.map(|g| g.2));
            (original_width, fixed_width, fixed_symbols)
        };
        let a = sample("-111.1");
        let b = sample("-888.8");
        assert_ne!(
            a.0, b.0,
            "fixture should have ordinary proportional figures"
        );
        assert_eq!((a.1, a.2), (b.1, b.2));

        font.attrs
            .font_features
            .enable(cosmic_text::FeatureTag::new(b"pnum"));
        let mut renderer = Renderer::new();
        renderer.set_text_font(Some(font));
        let mut cfg = Config {
            cards: vec![Card {
                text_template: "-111.1".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        let root = Path::new(".");
        let readings = Reading::default();
        let original = renderer
            .render_live(&cfg, &readings, root, 0, 0, None)
            .to_vec();
        cfg.cards[0].text_tabular_digits = true;
        let fixed = renderer
            .render_live(&cfg, &readings, root, 0, 0, None)
            .to_vec();
        assert_ne!(original, fixed, "not taking the new renderer path");
        cfg.cards[0].text_template = "-888.8".into();
        assert_ne!(
            renderer.render_live(&cfg, &readings, root, 0, 0, None),
            fixed
        );
    }

    #[test]
    fn unit_numbers_keep_the_full_shaper_glyphs_and_stabilize_the_unit_position() {
        let mut font =
            TextFont::from_bytes(epaint_default_fonts::UBUNTU_LIGHT.to_vec(), "en".into()).unwrap();
        font.attrs
            .font_features
            .enable(cosmic_text::FeatureTag::new(b"pnum"));
        let attrs = font.attrs.as_attrs();
        let mut sample = |line: &str| {
            let buffer = &mut font.sizes[2];
            buffer.set_wrap(&mut font.font, Wrap::None);
            buffer.set_size(&mut font.font, None, None);
            buffer.set_text(&mut font.font, line, &attrs, Shaping::Advanced);
            let run = buffer.layout_runs().next().unwrap();
            let original_width = run.line_w;
            let original = run
                .glyphs
                .iter()
                .map(|g| (g.start, g.physical((0.0, 0.0), 1.0)))
                .collect::<Vec<_>>();
            let layout = NumberLayout::for_line(line, false, true).unwrap();
            let (width, adjusted) = layout
                .place(&mut font.font, run)
                .expect("Ubuntu Light mixed LTR fixture");
            assert_eq!(adjusted.len(), original.len());
            let mut degree_x = None;
            for ((at, old), new) in original.iter().zip(adjusted) {
                assert_eq!(
                    (
                        old.cache_key.font_id,
                        old.cache_key.glyph_id,
                        old.cache_key.font_size_bits
                    ),
                    (
                        new.cache_key.font_id,
                        new.cache_key.glyph_id,
                        new.cache_key.font_size_bits
                    ),
                );
                assert_eq!(old.cache_key.y_bin, new.cache_key.y_bin);
                if *at < line.find('-').unwrap() {
                    assert_eq!((old.x, old.cache_key.x_bin), (new.x, new.cache_key.x_bin));
                }
                if line[*at..].starts_with('°') {
                    degree_x = Some((new.x, new.cache_key.x_bin));
                }
            }
            (original_width, width, degree_x.unwrap())
        };
        let narrow = sample("Δ AV (-111.1°C): 5 W");
        let wide = sample("Δ AV (-888.8°C): 5 W");
        assert_ne!(
            narrow.0, wide.0,
            "fixture must have ordinary proportional figures"
        );
        assert!((narrow.1 - wide.1).abs() < 0.01, "{narrow:?} vs {wide:?}");
        assert_eq!(narrow.2, wide.2);
    }

    #[test]
    fn unit_opt_in_draws_live_and_leaves_unsupported_or_elided_lines_unchanged() {
        let mut renderer = Renderer::new();
        let mut font = TextFont::from_bytes(
            epaint_default_fonts::UBUNTU_LIGHT.to_vec(),
            renderer.text_font_locale().to_owned(),
        )
        .unwrap();
        font.attrs
            .font_features
            .enable(cosmic_text::FeatureTag::new(b"pnum"));
        renderer.set_text_font(Some(font));
        let reading = Reading {
            gpu_temp: Some(11),
            ..Default::default()
        };
        let root = Path::new(".");
        let mut cfg = Config {
            cards: vec![Card {
                text_template: "Δ GPU #{gpu_temp}°C".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Default::default()
        };
        let normal = renderer
            .render_live(&cfg, &reading, root, 0, 0, None)
            .to_vec();
        cfg.cards[0].text_tabular_units = true;
        assert_ne!(
            renderer.render_live(&cfg, &reading, root, 0, 0, None),
            normal
        );
        for line in [
            "GPU #{gpu_temp} XYZ",
            "العربية #{gpu_temp} W",
            "GPU #{gpu_temp}°C ／ １ W",
            "GPU #{gpu_temp}°C / .5 W",
            "温度４8°C",
            "GPU #{gpu_temp}°C，温度４８°C",
            "温度-11.5 XYZ",
            "温度-11.5°C，GPU 17 W",
            "العربية 温度-11.5°C",
        ] {
            cfg.cards[0].text_template = line.into();
            cfg.cards[0].text_tabular_units = false;
            let before = renderer
                .render_live(&cfg, &reading, root, 0, 0, None)
                .to_vec();
            cfg.cards[0].text_tabular_units = true;
            assert_eq!(
                renderer.render_live(&cfg, &reading, root, 0, 0, None),
                before,
                "{line}"
            );
        }
        cfg.cards[0].placement = Some(CardPlacement {
            x: 8,
            y: 30,
            width: CardPlacement::MIN_WIDTH,
            height: CardPlacement::MIN_HEIGHT,
        });
        for line in [
            "GPU 11111111111111111111111111111111 W",
            "温度-11111111111111111111111111111.1°C",
        ] {
            cfg.cards[0].text_template = line.into();
            cfg.cards[0].text_tabular_units = false;
            let elided = renderer
                .render_live(&cfg, &reading, root, 0, 0, None)
                .to_vec();
            cfg.cards[0].text_tabular_units = true;
            assert_eq!(
                renderer.render_live(&cfg, &reading, root, 0, 0, None),
                elided
            );
        }
    }

    #[test]
    fn compact_east_asian_labels_keep_unit_and_punctuation_pixels_still() {
        let root = Path::new(".");
        let ink = [250, 249, 248, 255];
        let mut renderer = Renderer::new();
        let mut cfg = Config {
            cards: vec![Card {
                placement: Some(CardPlacement {
                    x: 20,
                    y: 30,
                    width: 430,
                    height: 92,
                }),
                highlight: Some(ink),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        let tile = super::super::tiles(&cfg)[0];
        for (template, values) in [
            ("温度#{gpu_temp}°C，正常", ["11", "88"]),
            ("パワー#{gpu_temp} W。", ["11", "88"]),
            ("温度#{gpu_temp}°C，正常", ["１１", "８８"]),
            ("パワー#{gpu_temp} W。", ["１１", "８８"]),
            ("温度#{gpu_temp}°C，正常", ["-11.1", "-88.8"]),
            ("パワー#{gpu_temp} W。", ["+11", "+88"]),
            ("功耗#{gpu_temp} W", ["11.1", "88.8"]),
        ] {
            let fullwidth = !values[0].is_ascii();
            let signed_or_decimal = values[0].contains(['+', '-', '.']);
            let samples = values.map(|value| {
                // Test typed decimals and signs without changing the existing
                // sensor formatting. Simple ASCII integers still use live values.
                cfg.cards[0].text_template = if fullwidth || signed_or_decimal {
                    template.replace("#{gpu_temp}", value)
                } else {
                    template.into()
                };
                let reading = Reading {
                    gpu_temp: value.parse().ok(),
                    ..Default::default()
                };
                cfg.cards[0].text_tabular_units = false;
                let ordinary = renderer
                    .render_live(&cfg, &reading, root, 0, 0, None)
                    .to_vec();
                cfg.cards[0].text_tabular_units = true;
                let fixed = renderer
                    .render_live(&cfg, &reading, root, 0, 0, None)
                    .to_vec();
                let line = crate::monitor::template::expand_card(&cfg.cards[0], &reading);
                let start = line.find(value).unwrap();
                let span = start..start + value.len();

                // Measure the original fully shaped line. Some CI hosts do
                // not have a face for the label. On those hosts the product
                // must paint exactly the ordinary fallback, not partial text.
                let font = &mut renderer.font;
                let buffer = &mut renderer.big;
                buffer.set_wrap(font, Wrap::None);
                buffer.set_size(font, None, None);
                let attrs = Attrs::new()
                    .family(Family::SansSerif)
                    .weight(cosmic_text::Weight::BOLD);
                buffer.set_text(font, &line, &attrs, Shaping::Advanced);
                let run = buffer.layout_runs().next().unwrap();
                let natural_glyphs = run.glyphs;
                let layout = NumberLayout::for_line(&line, false, true).expect("compact layout");
                let Some((used, glyphs)) = layout.place(font, run) else {
                    assert!(
                        fixed == ordinary,
                        "unsupported whole-line shaping must preserve ordinary pixels: {line}"
                    );
                    return None;
                };
                let width = (tile.w - 20) as f32;
                assert!(used <= width);
                let origin = (tile.x + 10) as i32 + ((width - used) / 2.) as i32;
                let mut columns = (i32::MAX, i32::MIN);
                let mut anchors = Vec::new();
                let mut digit_positions = Vec::new();
                let mut distinct_fullwidth = fullwidth;
                assert_eq!(natural_glyphs.len(), glyphs.len());
                for (natural, fixed) in natural_glyphs.iter().zip(glyphs) {
                    assert_eq!(
                        (fixed.cache_key.font_id, fixed.cache_key.glyph_id),
                        (natural.font_id, natural.glyph_id)
                    );
                    let ch = line[natural.start..natural.end].chars().next().unwrap();
                    if span.contains(&natural.start) && (fullwidth || ch.is_ascii_digit()) {
                        if fullwidth {
                            let counterpart =
                                char::from_digit(u32::from(ch) - u32::from('０'), 10).unwrap();
                            let face = font.get_font(natural.font_id).unwrap();
                            let nominal = face.rustybuzz().glyph_index(ch);
                            distinct_fullwidth &= nominal
                                == Some(ttf_parser::GlyphId(natural.glyph_id))
                                && nominal != face.rustybuzz().glyph_index(counterpart);
                        }
                        digit_positions.push(fixed.x);
                        renderer.swash.with_pixels(
                            font,
                            fixed.cache_key,
                            Color::rgb(ink[0], ink[1], ink[2]),
                            |dx, _, color| {
                                if color.a() != 0 {
                                    let x = origin + fixed.x + dx;
                                    columns.0 = columns.0.min(x);
                                    columns.1 = columns.1.max(x);
                                }
                            },
                        );
                    } else {
                        anchors.push((origin + fixed.x, fixed.y, fixed.cache_key));
                    }
                }
                assert_eq!(
                    digit_positions.len(),
                    value
                        .chars()
                        .filter(|ch| fullwidth || ch.is_ascii_digit())
                        .count()
                );
                assert!(digit_positions.windows(2).all(|pair| pair[0] < pair[1]));
                assert!(columns.0 < columns.1);
                assert!(!anchors.is_empty());
                Some((fixed, used, columns, anchors, distinct_fullwidth))
            });
            match samples {
                [
                    Some((narrow, narrow_width, a, narrow_anchors, first_fullwidth)),
                    Some((wide, wide_width, b, wide_anchors, second_fullwidth)),
                ] => {
                    assert!((narrow_width - wide_width).abs() < 0.01, "{template}");
                    assert_eq!(narrow_anchors, wide_anchors, "{template}");
                    let number_columns = a.0.min(b.0)..=a.1.max(b.1);
                    let mut changed = 0;
                    for (offset, (before, after)) in narrow
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(wide.as_chunks::<4>().0)
                        .enumerate()
                    {
                        if before != after {
                            changed += 1;
                            assert!(
                                number_columns.contains(&((offset % WIDTH) as i32)),
                                "nondigit pixel changed: {template}"
                            );
                        }
                    }
                    assert!(changed > 0, "digits must actually update: {template}");
                    if fullwidth {
                        println!(
                            "software fullwidth pixel geometry verified: {template}; original fullwidth glyph IDs distinct from ASCII: {}",
                            first_fullwidth && second_fullwidth
                        );
                    } else {
                        println!(
                            "software digits, sign/point, and unit pixels verified: {template}, {values:?}"
                        );
                    }
                }
                [None, None] => {
                    if signed_or_decimal && cfg!(target_os = "linux") {
                        // When the public system CJK package is installed,
                        // a swallowed layout error is not a pass.
                        assert!(
                            !Path::new("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc")
                                .is_file(),
                            "expected native CJK shaping, not fallback: {template}, {values:?}",
                        );
                    }
                    println!("software ordinary fallback verified: {template}, {values:?}");
                }
                _ => panic!("label coverage changed with the digit: {template}"),
            }
        }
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
