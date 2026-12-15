//! The primary instrument value only. Titles, detail labels and arbitrary text
//! keep the renderer’s usual shaping, fallback fonts and grapheme clipping.
use super::{Ink, Metric, Renderer};
use crate::monitor::text_pixels;
use cosmic_text::{
    Attrs, Color, Family, FeatureTag, LayoutRun, PhysicalGlyph, Shaping, Weight, Wrap,
};

pub(super) struct Readout {
    pub(super) text: String,
    pub(super) width: f32,
    metric: Metric,
    size: u8,
    glyphs: Vec<PhysicalGlyph>,
}

impl Readout {
    pub(super) fn new(renderer: &mut Renderer, metric: Metric, size: u8, text: String) -> Self {
        let mut line = Self {
            text,
            width: 0.,
            metric,
            size,
            glyphs: Vec::new(),
        };
        if matches!(metric, Metric::Clock | Metric::Music)
            || !line.text.bytes().any(|b| b.is_ascii_digit())
        {
            return line;
        }
        let (buffer, cached_step) = match size {
            1 => (&mut renderer.medium, &mut renderer.readout_digit_step[1]),
            2 => (&mut renderer.big, &mut renderer.readout_digit_step[2]),
            _ => (&mut renderer.small, &mut renderer.readout_digit_step[0]),
        };
        let mut attrs = Attrs::new().family(Family::SansSerif).weight(if size == 2 {
            Weight::BOLD
        } else {
            Weight::NORMAL
        });
        // Prefer the typeface's own tabular figures. Disable pair kerning so
        // punctuation and the unit cannot move with their neighbouring digit.
        attrs
            .font_features
            .enable(FeatureTag::new(b"tnum"))
            .disable(FeatureTag::KERNING);
        let font = &mut renderer.font;
        buffer.set_wrap(font, Wrap::None);
        buffer.set_size(font, None, None);
        // The existing FontSystem and the three readout styles are fixed
        // for a Renderer. Probe the face once per size; tnum is optional.
        let step = *cached_step.get_or_insert_with(|| {
            buffer.set_text(font, "0123456789", &attrs, Shaping::Advanced);
            buffer.layout_runs().next().map_or(0., |digits| {
                digits.glyphs.iter().map(|g| g.w).fold(0., f32::max)
            })
        });
        buffer.set_text(font, &line.text, &attrs, Shaping::Advanced);
        if let Some(value) = buffer.layout_runs().next() {
            (line.width, line.glyphs) = place(value, step);
        }
        line
    }

    pub(super) fn compact_network(renderer: &mut Renderer, bytes: Option<u64>, max: u32) -> Self {
        let Some(bytes) = bytes else {
            return Self::new(renderer, Metric::Network, 0, "↓ --".into());
        };
        const UNITS: [&str; 6] = ["KiB/s", "MiB/s", "GiB/s", "TiB/s", "PiB/s", "EiB/s"];
        let order = (bytes.max(1).ilog2() / 10).clamp(1, 6) as usize;
        let unit = UNITS[order - 1];
        let value = bytes as f64 / (1_u64 << (10 * order)) as f64;
        let precision = usize::from(order > 1);
        let mut line = Self::new(
            renderer,
            Metric::Network,
            0,
            format!("↓ {value:.precision$} {unit}"),
        );
        if line.width > max as f32 {
            line = Self::new(
                renderer,
                Metric::Network,
                0,
                format!("↓{value:.precision$}{unit}"),
            );
        }
        if line.width > max as f32 && precision > 0 {
            line = Self::new(renderer, Metric::Network, 0, format!("↓{value:.0}{unit}"));
        }
        line
    }

    pub(super) fn fit(mut self, renderer: &mut Renderer, max: u32, center: bool) -> Self {
        // Keep ordinary centred text on its original path. Rectangular
        // instrument labels already had a size-to-fit pass.
        while self.size > 0 {
            let width = if self.glyphs.is_empty() {
                if center {
                    break;
                }
                renderer.measure_readout(self.size, &self.text)
            } else {
                self.width
            };
            if width <= max as f32 {
                break;
            }
            self = Self::new(renderer, self.metric, self.size - 1, self.text);
        }
        if self.width > max as f32
            && matches!(self.metric, Metric::Network | Metric::Fan)
            && self.text.contains(' ')
        {
            self = Self::new(renderer, self.metric, self.size, self.text.replace(' ', ""));
        }
        self
    }

    pub(super) fn draw(
        self,
        renderer: &mut Renderer,
        (x, y): (u32, u32),
        max: u32,
        ink: Ink,
        center: bool,
    ) {
        if ink[3] == 0 {
            return;
        }
        let line = self.fit(renderer, max, center);
        if line.glyphs.is_empty() || line.width > max as f32 {
            renderer.draw_text((x, y), line.size, &line.text, max, ink, center);
            return;
        }
        let offset = if center {
            ((max as f32 - line.width) / 2.) as u32
        } else {
            0
        };
        let mut paint = text_pixels(&mut renderer.frame, (x + offset, y), max - offset, ink);
        let color = Color::rgb(ink[0], ink[1], ink[2]);
        for glyph in line.glyphs {
            renderer
                .swash
                .with_pixels(&mut renderer.font, glyph.cache_key, color, |dx, dy, c| {
                    paint(glyph.x + dx, glyph.y + dy, 1, 1, c);
                });
        }
    }
}

fn place(run: LayoutRun<'_>, step: f32) -> (f32, Vec<PhysicalGlyph>) {
    let mut x = 0.;
    let mut glyphs = Vec::with_capacity(run.glyphs.len());
    for g in run.glyphs {
        let digit = run.text.as_bytes()[g.start].is_ascii_digit();
        let advance = if digit { step } else { g.w };
        let mut glyph = g.clone();
        glyph.x = x + (advance - g.w) / 2.;
        let mut physical = glyph.physical((0., 0.), 1.);
        physical.y += run.line_y as i32;
        glyphs.push(physical);
        x += advance;
    }
    (x, glyphs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Card, CardPlacement, Config, InstrumentShape};
    use crate::monitor::{FanReading, Reading, visible_reading_changed};
    use std::path::Path;

    #[test]
    fn signed_decimals_keep_their_point_sign_and_units_at_all_three_sizes() {
        let mut renderer = Renderer::new();
        for size in 0..=2 {
            let base = Readout::new(&mut renderer, Metric::Fan, size, "-111.1 °C".into());
            assert!(base.width > 0.);
            for digit in '0'..='9' {
                let text = base.text.replace('1', &digit.to_string());
                let line = Readout::new(&mut renderer, Metric::Fan, size, text);
                assert_eq!(base.width, line.width);
                assert_eq!(base.glyphs.len(), line.glyphs.len());
                for ((c, a), b) in base.text.chars().zip(&base.glyphs).zip(&line.glyphs) {
                    if !c.is_ascii_digit() {
                        assert_eq!((a.x, a.y, a.cache_key), (b.x, b.y, b.cache_key));
                    }
                }
            }
        }
    }

    #[test]
    fn proportional_digits_are_centered_without_changing_the_next_column() {
        let mut renderer = Renderer::new();
        renderer.measure_readout(0, "111 RPM");
        // Simulate a face without tnum, even on platforms with tabular
        // defaults. Keep the actual font's space and unit advances.
        let row = |width| {
            let run = renderer.small.layout_runs().next().unwrap();
            let mut glyphs = run.glyphs.to_vec();
            for glyph in &mut glyphs[..3] {
                glyph.w = width;
            }
            place(
                LayoutRun {
                    glyphs: &glyphs,
                    ..run
                },
                10.,
            )
        };
        let (a, narrow) = row(4.);
        let (b, wide) = row(10.);
        assert_eq!(a, b);
        for i in 0..3 {
            assert_eq!(narrow[i].x, wide[i].x + 3);
            assert_eq!(wide[i].x, 10 * i as i32);
        }
        assert_eq!(narrow[3].x, 30);
        assert_eq!(narrow[4].x, wide[4].x);
    }

    #[test]
    fn missing_values_and_mixed_script_labels_use_the_original_text_path() {
        let mut renderer = Renderer::new();
        for (metric, text) in [
            (Metric::Fan, "-- RPM"),
            (Metric::Memory, "--"),
            (Metric::Music, "曲目 108 · 手风琴"),
            (Metric::Clock, "18:08:10"),
        ] {
            let ink = [90, 170, 230, 149];
            renderer.frame.data_mut().fill(0);
            renderer.draw_text((9, 7), 1, text, 95, ink, true);
            let expected = renderer.frame.data().to_vec();
            assert!(expected.iter().any(|&v| v != 0));
            renderer.frame.data_mut().fill(0);
            let line = Readout::new(&mut renderer, metric, 1, text.into());
            assert!(line.glyphs.is_empty());
            line.draw(&mut renderer, (9, 7), 95, ink, true);
            assert!(renderer.frame.data() == expected);
        }
    }

    #[test]
    fn compact_network_keeps_units_for_fast_links_in_each_non_radial_shape() {
        use crate::config::Effect;

        let mut renderer = Renderer::new();
        let ink = [239, 22, 105, 255];
        let root = Path::new(".");
        for light in [false, true] {
            for shape in [
                InstrumentShape::Rectangle,
                InstrumentShape::Capsule,
                InstrumentShape::Asymmetric,
            ] {
                let mut card = Card::instrument(Metric::Network, shape);
                card.placement = Some(CardPlacement {
                    x: 850,
                    y: 286,
                    width: 96,
                    height: 64,
                });
                let mut cfg = Config {
                    cards: vec![card],
                    ..Default::default()
                };
                cfg.background.effect = Effect::Off;
                cfg.background.light_lcd = light;
                for (bytes, expected, unit) in [
                    (125_000_000, "↓119", "MiB/s"),
                    (1_250_000_000, "↓1.2", "GiB/s"),
                    (3_125_000_000, "↓2.9", "GiB/s"),
                ] {
                    let r = Reading {
                        down: Some(bytes),
                        ..Default::default()
                    };
                    cfg.cards[0].highlight = Some(ink);
                    let rendered = renderer.render(&cfg, &r, root, 0).to_vec();
                    cfg.cards[0].highlight = Some([0; 4]);
                    renderer.render(&cfg, &r, root, 0);
                    assert!(renderer.frame.data() != rendered);
                    let line = Readout::compact_network(&mut renderer, Some(bytes), 86);
                    let tight = line.text.replace(' ', "");
                    assert!(
                        tight.starts_with(expected) && tight.ends_with(unit),
                        "{tight}"
                    );
                    assert!(
                        !line.glyphs.is_empty() && line.width <= 86.,
                        "{tight}: {}",
                        line.width
                    );
                    line.draw(&mut renderer, (855, 314), 100, ink, false);
                    assert!(
                        renderer.frame.data() == rendered,
                        "{shape:?} {bytes} clipped {tight}"
                    );
                }
            }
        }
        for (bytes, label) in [
            (None, "↓ --"),
            (Some(0), "↓ 0 KiB/s"),
            (Some(u64::MAX), "EiB/s"),
        ] {
            let line = Readout::compact_network(&mut renderer, bytes, 86);
            assert!(line.text.ends_with(label), "{}", line.text);
            assert!(line.width <= 86.);
        }
    }

    #[test]
    fn six_digit_fan_keeps_rpm_at_native_compact_width() {
        let mut renderer = Renderer::new();
        let line = Readout::new(&mut renderer, Metric::Fan, 0, "100000 RPM".into()).fit(
            &mut renderer,
            86,
            false,
        );
        assert_eq!(line.text.replace(' ', ""), "100000RPM");
        assert!(!line.glyphs.is_empty() && line.width > 0. && line.width <= 86.);
    }

    #[test]
    fn text_blending_multiplies_coverage_and_ink_alpha_and_obeys_clip() {
        let mut frame = tiny_skia::Pixmap::new(3, 1).unwrap();
        frame.data_mut().fill(10);
        let mask = Color::rgba(210, 110, 10, 128);
        text_pixels(&mut frame, (1, 0), 1, [210, 110, 10, 128])(0, 0, 2, 1, mask);
        assert_eq!(
            frame.data(),
            &[10, 10, 10, 10, 60, 35, 10, 10, 10, 10, 10, 10]
        );
    }

    #[test]
    fn compact_primary_values_match_unclipped_glyphs_on_the_real_framebuffer() {
        let mut renderer = Renderer::new();
        let root = Path::new(".");
        let reading = Reading {
            fans: vec![FanReading {
                id: "fan-a".into(),
                rpm: Some(1888),
                ..Default::default()
            }],
            ram_used: Some(9 << 30),
            ram_total: Some(16 << 30),
            down: Some(18 << 20),
            ..Default::default()
        };
        let ink = [232, 17, 36, 203];
        for (metric, shape, pad, value) in [
            (Metric::Fan, InstrumentShape::Capsule, 5, "1888 RPM"),
            (Metric::Fan, InstrumentShape::Asymmetric, 5, "1888 RPM"),
            (Metric::Memory, InstrumentShape::Asymmetric, 12, "9.0 GiB"),
            (
                Metric::Network,
                InstrumentShape::Rectangle,
                5,
                "↓ 18.0 MiB/s",
            ),
        ] {
            let mut c = Card::instrument(metric, shape);
            c.placement = Some(CardPlacement {
                x: 850,
                y: 286,
                width: 96,
                height: 64,
            });
            c.highlight = Some(ink);
            let mut cfg = Config {
                cards: vec![c],
                ..Default::default()
            };
            assert!(!visible_reading_changed(&cfg, &reading, &reading));
            let actual = renderer.render(&cfg, &reading, root, 0).to_vec();
            cfg.cards[0].highlight = Some([0; 4]);
            renderer.render(&cfg, &reading, root, 0);
            assert!(renderer.frame.data() != actual);
            let line = Readout::new(&mut renderer, metric, 0, value.into()).fit(
                &mut renderer,
                96 - 2 * pad,
                false,
            );
            assert!(!line.glyphs.is_empty());
            assert_eq!(line.text.replace(' ', ""), value.replace(' ', ""));
            assert!(
                line.width <= (96 - 2 * pad) as f32,
                "{metric:?} {shape:?}: {}",
                line.width
            );
            line.draw(&mut renderer, (850 + pad, 286 + 28), 300, ink, false);
            assert!(
                renderer.frame.data() == actual,
                "{metric:?} {shape:?} clipped a value or unit"
            );
        }
    }
}
