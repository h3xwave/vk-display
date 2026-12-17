//! Widen only ASCII numeric tokens with known units after shaping the whole line.
use cosmic_text::{
    FontSystem, LayoutGlyph, LayoutRun, PhysicalGlyph,
    ttf_parser::{self, GlyphId},
};
use std::ops::Range;

const UNITS: &[&str] = &[
    "°C", "°F", "℃", "℉", "%", "W", "kW", "mW", "RPM", "Hz", "MHz", "GHz", "GiB", "MiB", "B/s",
    "KiB/s", "MiB/s", "GiB/s", "KB/s", "MB/s", "GB/s",
];

fn leading_boundary(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '(' | '[' | '（' | '【' | ':' | '：' | '=')
}

fn trailing_boundary(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            ')' | ']'
                | '）'
                | '】'
                | ','
                | '，'
                | '.'
                | '。'
                | '、'
                | ';'
                | '；'
                | ':'
                | '：'
                | '!'
                | '！'
                | '?'
                | '？'
                | '·'
        )
}

fn number_len(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let sign = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let whole = bytes[sign..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if whole == 0 {
        return None;
    }
    let end = sign + whole;
    if bytes.get(end) != Some(&b'.') {
        return Some(end);
    }
    let fraction = bytes[end + 1..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    (fraction != 0).then_some(end + 1 + fraction)
}

pub(super) fn tokens(text: &str) -> Option<Vec<Range<usize>>> {
    if text.chars().count() > crate::config::TEXT_TEMPLATE_LIMIT
        || text.chars().any(|ch| {
            matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return None;
    }
    let mut spans = Vec::new();
    for (start, ch) in text.char_indices() {
        if !ch.is_numeric() && !matches!(ch, '+' | '-' | '.' | '−') {
            continue;
        }
        if text[..start]
            .chars()
            .next_back()
            .is_some_and(|ch| !leading_boundary(ch))
        {
            continue;
        }
        let rest = &text[start..];
        let bytes = rest.as_bytes();
        let digit_at = |i| bytes.get(i).is_some_and(u8::is_ascii_digit);
        let signed = matches!(ch, '+' | '-');
        if (ch.is_numeric() && !ch.is_ascii_digit())
            || (matches!(ch, '.' | '−') && digit_at(ch.len_utf8()))
            || (signed && bytes.get(1) == Some(&b'.') && digit_at(2))
        {
            return None;
        }
        if !digit_at(usize::from(signed)) {
            continue; // Ordinary label punctuation, such as "CPU + GPU".
        }
        let end = start + number_len(rest)?;
        let suffix = text[end..].trim_start_matches(char::is_whitespace);
        if !UNITS.iter().any(|&unit| {
            suffix
                .strip_prefix(unit)
                .is_some_and(|tail| tail.chars().next().is_none_or(trailing_boundary))
        }) {
            return None; // Do not partially alter a line with an ambiguous numeric token.
        }
        spans.push(start..end);
    }
    (!spans.is_empty()).then_some(spans)
}

pub(super) fn place(
    font: &mut FontSystem,
    run: LayoutRun<'_>,
    spans: &[Range<usize>],
) -> Option<(f32, Vec<PhysicalGlyph>)> {
    if run.rtl
        || run
            .glyphs
            .iter()
            .any(|g| g.level.number() != 0 || g.glyph_id == 0)
        || run
            .glyphs
            .windows(2)
            .any(|pair| pair[1].start < pair[0].start)
    {
        return None;
    }
    let physical = |glyph: &LayoutGlyph, shift| {
        let mut p = glyph.physical((shift, 0.), 1.);
        p.y += run.line_y as i32;
        p
    };
    let mut placed = Vec::with_capacity(run.glyphs.len());
    let mut glyphs = run.glyphs.iter().peekable();
    let mut shift = 0.0;
    for span in spans {
        // Translate the original neighboring glyphs as a group. The units,
        // punctuation, cluster shape and fallback face all remain untouched.
        while glyphs
            .peek()
            .is_some_and(|g| g.start < span.start && g.end <= span.start)
        {
            placed.push(physical(glyphs.next()?, shift));
        }
        let first = *glyphs.peek()?;
        let selected = font.get_font(first.font_id)?;
        let face: &ttf_parser::Face<'_> = selected.rustybuzz();
        let scale = first.font_size / f32::from(face.units_per_em());
        let step = ('0'..='9').try_fold(0.0_f32, |width, ch| {
            let advance = f32::from(face.glyph_hor_advance(face.glyph_index(ch)?)?) * scale;
            Some(width.max(advance))
        })?;
        if !step.is_finite() || step <= 0.0 {
            return None;
        }
        for (at, ch) in span.clone().zip(run.text.get(span.clone())?.bytes()) {
            let glyph = glyphs.next()?;
            if glyph.start != at
                || glyph.end != at + 1
                || glyph.font_id != first.font_id
                || glyph.font_size != first.font_size
            {
                return None; // No splitting combined glyphs or changing the face in a token.
            }
            let advance = f32::from(face.glyph_hor_advance(GlyphId(glyph.glyph_id))?) * scale;
            let (cell, center) = if ch.is_ascii_digit() {
                if advance > step {
                    return None;
                }
                (step, (step - advance) / 2.)
            } else {
                // Keep the sign/point's original glyph and offsets; don't keep a
                // digit-dependent advance before the next fixed digit cell.
                (advance, 0.)
            };
            placed.push(physical(glyph, shift + center));
            shift += cell - glyph.w;
        }
        if glyphs.peek().is_some_and(|g| g.start < span.end) {
            return None; // A token cluster expanded into more than one glyph.
        }
    }
    placed.extend(glyphs.map(|glyph| physical(glyph, shift)));
    let width = run.line_w + shift;
    (width.is_finite() && width > 0.0).then_some((width, placed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_bounded_tokens_without_splitting_other_text() {
        for (line, numbers) in [
            ("CPU (-111.1°C) · GPU +48 W", &["-111.1", "+48"][..]),
            ("温度：47°C，网络 120.5 KiB/s", &["47", "120.5"][..]),
            ("GPU1（98 %）", &["98"][..]),
            ("CPU + GPU 88 W", &["88"][..]),
        ] {
            let ranges = tokens(line).unwrap_or_else(|| panic!("{line}"));
            let values = ranges
                .into_iter()
                .map(|range| &line[range])
                .collect::<Vec<_>>();
            assert_eq!(values, numbers);
        }
        for line in [
            "--°C",
            "111",
            "Temp 1.°C",
            "Temp .1°C",
            "Temp 1.2.3°C",
            "Temp 1,000 W",
            "Temp 1\u{202f}000 W",
            "2026-12-17°C",
            "z111 W",
            "111 Widgets",
            "111 W/s",
            "Temp 111°C and 11 meters",
            "111°Celsius",
            "111°C\u{202e}",
            "1\u{20e3}°C",
            "１°C",
        ] {
            assert!(tokens(line).is_none(), "{line}");
        }
    }
}
