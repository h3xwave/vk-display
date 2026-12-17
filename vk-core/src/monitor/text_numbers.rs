//! Independent opt-ins for whole ASCII numbers and recognized number/unit tokens.
mod units;

use super::{Tile, text_pixels};
use cosmic_text::{
    Attrs, Buffer, Color, FontSystem, LayoutRun, PhysicalGlyph, Shaping, SwashCache, Wrap,
    ttf_parser,
};
use std::ops::Range;
use tiny_skia::Pixmap;

pub(super) enum NumberLayout {
    Whole,
    Units(Vec<Range<usize>>),
}

impl NumberLayout {
    pub(super) fn for_line(line: &str, whole: bool, with_units: bool) -> Option<Self> {
        if whole && eligible(line) {
            Some(Self::Whole)
        } else if with_units {
            units::tokens(line).map(Self::Units)
        } else {
            None
        }
    }

    pub(super) fn place(
        &self,
        font: &mut FontSystem,
        run: LayoutRun<'_>,
    ) -> Option<(f32, Vec<PhysicalGlyph>)> {
        match self {
            Self::Whole => place(font, run),
            Self::Units(spans) => units::place(font, run, spans),
        }
    }
}

pub(super) fn eligible(text: &str) -> bool {
    let body = text.strip_prefix(['+', '-']).unwrap_or(text);
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    text.len() <= 180
        && body.split_once('.').map_or_else(
            || digits(body),
            |(whole, frac)| digits(whole) && digits(frac),
        )
}

pub(super) fn place(
    font: &mut FontSystem,
    run: LayoutRun<'_>,
) -> Option<(f32, Vec<PhysicalGlyph>)> {
    let first = run.glyphs.first()?;
    if run.rtl || run.glyphs.len() != run.text.len() {
        return None;
    }
    // The normal shaping pass selected this face and all of the glyphs. Read
    // its existing in-memory nominal advances; don't request alternates
    // or let digit-dependent kerning change the width of the sign or point.
    let selected = font.get_font(first.font_id)?;
    let face: &ttf_parser::Face<'_> = selected.rustybuzz();
    let advance = |gid| face.glyph_hor_advance(gid).map(f32::from);
    let nominal = |ch| advance(face.glyph_index(ch)?);
    let step = ('0'..='9').try_fold(0.0_f32, |width, ch| Some(width.max(nominal(ch)?)))?;
    let scale = first.font_size / f32::from(face.units_per_em());

    let mut x = 0.;
    let mut placed = Vec::with_capacity(run.glyphs.len());
    for (i, (glyph, ch)) in run.glyphs.iter().zip(run.text.bytes()).enumerate() {
        if glyph.start != i
            || glyph.end != i + 1
            || glyph.font_id != first.font_id
            || glyph.glyph_id == 0
        {
            return None;
        }
        let mut glyph = glyph.clone();
        if ch.is_ascii_digit() {
            let ink_width = advance(ttf_parser::GlyphId(glyph.glyph_id))?;
            if ink_width > step {
                return None;
            }
            glyph.x = x + (step - ink_width) * scale / 2.;
            x += step * scale;
        } else {
            glyph.x = x;
            x += nominal(char::from(ch))? * scale;
        }
        glyph.x_offset = 0.;
        let mut physical = glyph.physical((0., 0.), 1.);
        physical.y += run.line_y as i32;
        placed.push(physical);
    }
    Some((x, placed))
}

pub(super) fn draw<'a, 'b>(
    buffers: impl IntoIterator<Item = (&'a mut Buffer, Attrs<'b>)>,
    (font, swash): (&mut FontSystem, &mut SwashCache),
    (frame, tile, ink): (&mut Pixmap, Tile, [u8; 4]),
    line: &str,
    layout: &NumberLayout,
) -> bool {
    if ink[3] == 0 {
        return true;
    }
    let width = tile.w - 20;
    for (buffer, attrs) in buffers {
        let height = buffer.metrics().line_height as u32;
        if height > tile.h {
            continue;
        }
        buffer.set_wrap(font, Wrap::None);
        buffer.set_size(font, None, None);
        buffer.set_text(font, line, &attrs, Shaping::Advanced);
        let Some((used, placed)) = buffer.layout_runs().next().and_then(|run| {
            if run.text != line {
                return None;
            }
            layout.place(font, run)
        }) else {
            continue;
        };
        if used > width as f32 {
            continue;
        }
        let centered = ((width as f32 - used) / 2.) as u32;
        let y = (tile.h - height) / 2;
        let mut paint = text_pixels(
            frame,
            (tile.x + 10 + centered, tile.y + y),
            width - centered,
            ink,
        );
        let color = Color::rgb(ink[0], ink[1], ink[2]);
        for glyph in placed {
            swash.with_pixels(font, glyph.cache_key, color, |dx, dy, c| {
                let py = glyph.y + dy;
                if py < (tile.h - y) as i32 {
                    paint(glyph.x + dx, py, 1, 1, c);
                }
            });
        }
        return true;
    }
    // For a too-wide line or a face without the complete figure set,
    // let the existing path choose the font and normal elision.
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_whole_ascii_number_enters_this_layout() {
        for example in ["111", "0", "+123", "-0.0", "19.5"] {
            assert!(eligible(example), "{example:?}");
        }
        for example in [
            "",
            "--",
            ".",
            "1.",
            ".1",
            "1.2.3",
            "1,2",
            "18%",
            "温度 18",
            " 19",
            "１２",
            "1\u{20e3}",
            "10 ms",
        ] {
            assert!(!eligible(example), "{example:?}");
        }
    }
}
