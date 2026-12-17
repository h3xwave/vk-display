//! Fix numeric cell widths for supported number/unit tokens after whole-line shaping.
use cosmic_text::{
    FontSystem, LayoutGlyph, LayoutRun, PhysicalGlyph,
    ttf_parser::{self, GlyphId},
};
use std::ops::{Range, RangeInclusive};

const ASCII_DIGITS: RangeInclusive<char> = '0'..='9';
const FULLWIDTH_DIGITS: RangeInclusive<char> = '０'..='９';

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
    if text.contains(fullwidth_digit) {
        // A fullwidth reading has exactly one compact integer. Do not apply
        // the ASCII path to only part of a line that mixes the two widths.
        return tight_east_asian_token(text, text.find(fullwidth_digit)?, true)
            .map(|span| vec![span]);
    }
    // A newly supported compact signed/decimal value must be the only reading.
    // Do not let the delimited path select only another reading on that line.
    if let Some(start) = text.char_indices().find_map(|(start, ch)| match ch {
        '+' | '-' | '0'..='9' if text[..start].ends_with(han_or_kana) => {
            let rest = &text[start..];
            let len = number_len(rest)?;
            (matches!(ch, '+' | '-') || rest[..len].contains('.')).then_some(start)
        }
        _ => None,
    }) {
        return tight_east_asian_token(text, start, false).map(|span| vec![span]);
    }
    delimited_tokens(text).or_else(|| {
        tight_east_asian_token(text, text.find(|ch: char| ch.is_ascii_digit())?, false)
            .map(|span| vec![span])
    })
}

fn unit_tail(text: &str) -> Option<&str> {
    let text = text.trim_start_matches(char::is_whitespace);
    UNITS.iter().find_map(|&unit| {
        text.strip_prefix(unit)
            .filter(|tail| tail.chars().next().is_none_or(trailing_boundary))
    })
}

fn delimited_tokens(text: &str) -> Option<Vec<Range<usize>>> {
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
        // Do not partially alter a line with an ambiguous numeric token.
        unit_tail(&text[end..])?;
        spans.push(start..end);
    }
    (!spans.is_empty()).then_some(spans)
}

// These common Han and kana letters can end compact CJK labels such as
// 温度48°C or パワー31 W. Other unseparated text keeps its old layout.
fn han_or_kana(ch: char) -> bool {
    matches!(ch, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'
        | 'ぁ'..='ゖ' | 'ァ'..='ヺ' | 'ー')
}

fn fullwidth_digit(ch: char) -> bool {
    FULLWIDTH_DIGITS.contains(&ch)
}

fn tight_east_asian_token(text: &str, start: usize, fullwidth: bool) -> Option<Range<usize>> {
    let label = &text[..start];
    if !label.ends_with(han_or_kana)
        || !label
            .chars()
            .all(|ch| han_or_kana(ch) || ch.is_ascii_alphabetic() || ch.is_whitespace())
    {
        return None;
    }
    let rest = &text[start..];
    let end = start
        + if fullwidth {
            // Keep the existing fullwidth path unsigned and integer-only.
            rest.find(|ch| !fullwidth_digit(ch)).unwrap_or(rest.len())
        } else {
            number_len(rest)?
        };
    let tail = unit_tail(&text[end..])?;
    (!tail.chars().any(char::is_numeric)).then_some(start..end)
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
        let number = run.text.get(span.clone())?;
        let digits = if number.starts_with(fullwidth_digit) {
            FULLWIDTH_DIGITS
        } else {
            ASCII_DIGITS
        };
        // Use nominal metrics for this set, but paint the original glyphs
        // from the whole line. In particular, never fold fullwidth to ASCII.
        let step = digits.clone().try_fold(0.0_f32, |width, ch| {
            let advance = f32::from(face.glyph_hor_advance(face.glyph_index(ch)?)?) * scale;
            Some(width.max(advance))
        })?;
        if !step.is_finite() || step <= 0.0 {
            return None;
        }
        for (offset, ch) in number.char_indices() {
            let at = span.start + offset;
            let glyph = glyphs.next()?;
            if glyph.start != at
                || glyph.end != at + ch.len_utf8()
                || glyph.font_id != first.font_id
                || glyph.font_size != first.font_size
            {
                return None; // No splitting combined glyphs or changing the face in a token.
            }
            let advance = f32::from(face.glyph_hor_advance(GlyphId(glyph.glyph_id))?) * scale;
            let (cell, center) = if digits.contains(&ch) {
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
    fn accepts_one_unsigned_integer_next_to_a_han_or_kana_label() {
        for (line, expected) in [
            ("温度11°C，正常", "11"),
            ("GPU温度48℃", "48"),
            ("パワー31 W。", "31"),
            ("ふぁん0 RPM", "0"),
        ] {
            assert!(delimited_tokens(line).is_none(), "{line}");
            let spans = tokens(line).unwrap_or_else(|| panic!("{line}"));
            assert_eq!(spans.len(), 1);
            assert_eq!(&line[spans[0].clone()], expected, "{line}");
        }
        let combined = "温度11°C，GPU 98 %";
        let spans = tokens(combined).unwrap();
        assert_eq!(spans.len(), 1);
        assert_eq!(&combined[spans[0].clone()], "98");
    }

    #[test]
    fn accepts_one_compact_ascii_signed_or_decimal_number_only_with_a_known_unit() {
        for (line, value) in [
            ("温度-3.5°C，正常", "-3.5"),
            ("パワー+11 W。", "+11"),
            ("功耗52.7 W", "52.7"),
            ("負荷+0.0%", "+0.0"),
        ] {
            let spans = tokens(line).unwrap_or_else(|| panic!("{line}"));
            assert_eq!(spans.len(), 1);
            assert_eq!(&line[spans[0].clone()], value, "{line}");
        }
        for line in [
            "温度-3.5°C，GPU 12 W",
            "GPU 12 W，温度-3.5°C",
            "温度-3.5°C，負荷8.2%",
            "温度-3.5°C，1台",
            "温度−3.5°C",
            "温度-.5°C",
            "温度11.°C",
            "温度11.5.3°C",
            "温度-11.5 XYZ",
            "温度-11.5°Celsius",
            "温度-11.5°C\u{202e}",
            "パワー＋11 W",
        ] {
            assert!(tokens(line).is_none(), "{line}");
        }
    }

    #[test]
    fn recognizes_only_one_unmixed_fullwidth_integer_against_a_compact_label() {
        for (line, expected) in [
            ("温度４８°C，正常", "４８"),
            ("GPU温度０℃", "０"),
            ("パワー３１ W。", "３１"),
            ("ふぁん１２３４ RPM", "１２３４"),
        ] {
            let spans = tokens(line).unwrap_or_else(|| panic!("{line}"));
            assert_eq!(spans.len(), 1, "{line}");
            assert_eq!(&line[spans[0].clone()], expected, "{line}");
        }
        for line in [
            "４８°C",
            "GPU４８°C",
            "温度 ４８°C",
            "温度：４８°C",
            "温度-４８°C",
            "温度＋４８°C",
            "温度４８．５°C",
            "温度４８.5°C",
            "温度٤٨°C",
            "温度４8°C",
            "温度4８°C",
            "温度４８°C，GPU 5 W",
            "GPU 5 W，温度４８°C",
            "温度４８°C，負荷１２%",
            "温度４８ X",
            "温度４８°C\u{202e}",
        ] {
            assert!(tokens(line).is_none(), "{line}");
        }
    }

    #[test]
    fn leaves_ambiguous_or_unsupported_compact_labels_on_the_ordinary_path() {
        for line in [
            "CPU11°C",
            "온도11°C",
            "温度11,000 W",
            "温度11°C，負荷88%",
            "温度11°C，11台",
            "温度11°C，１台",
            "温度11°Celsius",
            "温度11°C正常",
            "温度11 XYZ",
            "温度--°C",
            "温度11\u{20e3}°C",
            "温度11°C\u{202e}",
        ] {
            assert!(tokens(line).is_none(), "{line}");
        }
    }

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
