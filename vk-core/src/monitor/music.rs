use super::{Config, Metric, Reading, Tile, tiles};
use crate::config::Card;
use serde::{Deserialize, Serialize};

/// A source-reported position relative to the start of the current track.
/// Only present for a known, finite duration. Never advance it from a local clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MusicProgress {
    pub position_ms: u32,
    pub duration_ms: u32,
}

impl Reading {
    pub(super) fn track_progress(&self) -> Option<MusicProgress> {
        self.music.as_ref()?;
        self.music_progress
            .filter(|p| p.duration_ms > 0 && p.position_ms <= p.duration_ms)
    }

    pub(super) fn music_bar(&self, card: &Card, tile: Tile) -> Option<MusicBar> {
        MusicBar::layout(card, tile, self.track_progress())
    }

    /// Keep status precise even when a poll doesn't change a pixel. This is also
    /// used by the independent media pump between hardware sensor samples.
    pub fn update_music_progress(&mut self, cfg: &Config, next: Option<MusicProgress>) -> bool {
        let old = self.track_progress();
        self.music_progress = next;
        let new = self.track_progress();
        old != new
            && cfg.cards.iter().zip(tiles(cfg)).any(|(card, tile)| {
                card.visible
                    && MusicBar::layout(card, tile, old) != MusicBar::layout(card, tile, new)
            })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct MusicBar {
    pub fill: u32,
    seconds: Option<(u32, u32)>,
}

impl MusicBar {
    fn layout(card: &Card, tile: Tile, progress: Option<MusicProgress>) -> Option<Self> {
        // Leave room for the artist and centred 48 px cover. On a short card
        // keep the text intact; add the time readout only below both.
        if card.metric != Metric::Music
            || card.instrument.is_some()
            || !card.show_bar
            || tile.h < 72
        {
            return None;
        }
        let p = progress?;
        let fill = if card.progress.unwrap_or(card.accent)[3] == 0 {
            0
        } else {
            (u64::from(tile.w - 26) * u64::from(p.position_ms) / u64::from(p.duration_ms)) as u32
        };
        Some(Self {
            fill,
            seconds: (tile.h >= 128 && tile.w >= 220 && p.duration_ms >= 1000)
                .then_some((p.position_ms / 1000, p.duration_ms / 1000)),
        })
    }

    pub fn label(&self) -> Option<String> {
        fn time(s: u32) -> String {
            if s >= 3600 {
                format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
            } else {
                format!("{}:{:02}", s / 60, s % 60)
            }
        }
        self.seconds
            .map(|(pos, end)| format!("{} / {}", time(pos), time(end)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        WIDTH,
        config::CardPlacement,
        monitor::{Music, Renderer, visible_reading_changed},
    };
    use std::path::Path;

    fn track() -> Reading {
        Reading {
            music: Some(Music {
                title: "Fixture".into(),
                artist: "Artist".into(),
                playing: true,
                cover: [22, 55, 66, 255].repeat(48 * 48),
            }),
            ..Reading::default()
        }
    }

    fn board(width: u16, height: u16) -> Config {
        let mut card = Card::metric(Metric::Music);
        card.placement = Some(CardPlacement {
            x: 14,
            y: 32,
            width,
            height,
        });
        card.progress = Some([201, 55, 108, 255]);
        Config {
            cards: vec![card],
            ..Config::default()
        }
    }

    fn pos(position_ms: u32) -> MusicProgress {
        MusicProgress {
            position_ms,
            duration_ms: 3_723_000,
        }
    }

    #[test]
    fn status_is_optional_and_does_not_publish_invalid_or_orphaned_progress() {
        let mut r = track();
        let old = serde_json::to_value(r.for_status()).unwrap();
        assert!(old.get("music_progress").is_none());
        assert_eq!(
            serde_json::from_value::<Reading>(old)
                .unwrap()
                .music_progress,
            None
        );
        r.music_progress = Some(pos(0));
        let wire = serde_json::to_value(r.for_status()).unwrap();
        assert_eq!(wire["music_progress"]["position_ms"], 0);
        assert_eq!(wire["music_progress"]["duration_ms"], 3_723_000);
        assert!(wire["music"].get("cover").is_none());
        assert_eq!(
            serde_json::from_value::<Reading>(wire)
                .unwrap()
                .music_progress,
            Some(pos(0))
        );
        for invalid in [
            MusicProgress {
                position_ms: 0,
                duration_ms: 0,
            },
            pos(3_723_001),
        ] {
            r.music_progress = Some(invalid);
            assert_eq!(r.for_status().music_progress, None);
        }
        r.music_progress = Some(pos(100));
        r.music = None;
        assert_eq!(r.for_status().music_progress, None);
    }

    #[test]
    fn dirty_checks_follow_visible_seconds_and_pixels_not_poll_frequency() {
        let mut r = track();
        let full = board(304, 150);
        let small = board(220, 96);
        let mut hidden = full.clone();
        hidden.cards[0].show_bar = false;
        assert!(r.update_music_progress(&full, Some(pos(0))));
        assert!(!r.update_music_progress(&full, Some(pos(999))));
        assert_eq!(r.for_status().music_progress, Some(pos(999)));
        let prior = r.clone();
        assert!(r.update_music_progress(&full, Some(pos(1000))));
        assert!(visible_reading_changed(&full, &prior, &r));
        assert!(!visible_reading_changed(&small, &prior, &r));
        let bar = r.music_bar(&full.cards[0], tiles(&full)[0]).unwrap();
        assert_eq!(bar.label().as_deref(), Some("0:01 / 1:02:03"));
        assert!(r.update_music_progress(&small, Some(pos(65_000))));
        let mut transparent = small.clone();
        transparent.cards[0].progress = Some([0; 4]);
        assert!(!r.update_music_progress(&transparent, Some(pos(75_000))));
        for cfg in [hidden, board(304, 64), Config::default()] {
            let before = r.clone();
            assert!(!r.update_music_progress(&cfg, None));
            assert!(!visible_reading_changed(&cfg, &before, &r));
            r = before;
        }
        assert!(r.update_music_progress(&full, None));
    }

    #[test]
    fn actual_music_card_preserves_text_and_art_and_draws_zero_half_end() {
        let mut renderer = Renderer::new();
        for (w, h) in [(96, 64), (220, 72), (304, 96), (220, 128), (616, 149)] {
            let mut c = board(w, h);
            c.validate().unwrap();
            let mut r = track();
            let blank = renderer.render(&c, &r, Path::new("."), 0).to_vec();
            let b = tiles(&c)[0];
            let width = b.w - 26;
            let row = b.y + b.h - 8;
            let label = h >= 128;
            let offset = |x: u32, y: u32| (x as usize + y as usize * WIDTH) * 4;
            for (position, fill) in [(0, 0), (1_861_500, width / 2), (3_723_000, width)] {
                r.music_progress = Some(pos(position));
                let frame = renderer.render(&c, &r, Path::new("."), 0);
                if h < 72 {
                    assert!(frame == blank);
                    continue;
                }
                let start = offset(b.x + 13, row);
                let end = start + width as usize * 4;
                let first = if label { offset(0, row - 24) } else { start };
                assert!(frame[..first] == blank[..first]); // title, artist, cover
                assert_ne!(&frame[start..start + 4], &blank[start..start + 4]);
                for (i, px) in frame[start..end].as_chunks::<4>().0.iter().enumerate() {
                    assert_eq!(*px == c.cards[0].progress.unwrap(), i < fill as usize);
                }
                assert!(frame[offset(0, row + 3)..] == blank[offset(0, row + 3)..]);
            }
            c.cards[0].show_bar = false;
            assert!(renderer.render(&c, &r, Path::new("."), 0) == blank);
        }
    }
}
