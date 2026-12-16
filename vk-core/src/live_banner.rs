//! Bounded text for the live, non-persisted display overlay.
use crate::config::is_template_char;
use std::time::Duration;

pub const DISPLAY_TIME: Duration = Duration::from_secs(3);
pub const MAX_CHARS: usize = 64;

#[derive(PartialEq, Eq)]
pub struct BannerText(String);

impl BannerText {
    /// Reject unsupported line delimiters before shaping, including pasted text.
    pub fn new(text: String) -> Option<Self> {
        if text.len() > MAX_CHARS * 4
            || !text.chars().all(is_template_char)
            || !(1..=MAX_CHARS).contains(&text.trim().chars().count())
        {
            return None;
        }
        if text.trim().len() == text.len() {
            Some(Self(text))
        } else {
            Some(Self(text.trim().to_owned()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_single_line_keeps_unicode_but_rejects_controls_and_blank_text() {
        for text in [
            "",
            "　 ",
            "一行\n二行",
            "\r普通文字",
            "a\u{2028}b",
            "a\u{2029}b",
            "a\0b",
        ] {
            assert!(BannerText::new(text.into()).is_none());
        }
        let valid = BannerText::new("  构建完成 · 테스트 · Cafe\u{301}  ".into()).unwrap();
        assert_eq!(valid.as_str(), "构建完成 · 테스트 · Cafe\u{301}");
        assert!(BannerText::new("屏".repeat(MAX_CHARS)).is_some());
        assert!(BannerText::new("屏".repeat(MAX_CHARS + 1)).is_none());
    }
}
