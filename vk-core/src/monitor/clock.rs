//! The calendar portion of one local clock sample, as supplied by the OS.
use super::{Reading, Renderer};
pub(super) const TIME_DETAIL: &str = "本机时间";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockDate {
    year: i32,
    month: i32,
    day: i32,
    weekday: usize,
}

impl ClockDate {
    /// Weekday follows both Windows SYSTEMTIME and POSIX tm: Sunday is zero.
    pub fn new(year: i32, month: i32, day: i32, weekday: i32) -> Option<Self> {
        if !(1..=9999).contains(&year) || !(0..=6).contains(&weekday) {
            return None;
        }
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let days = match month {
            2 => {
                if leap {
                    29
                } else {
                    28
                }
            }
            4 | 6 | 9 | 11 => 30,
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            _ => return None,
        };
        (1..=days).contains(&day).then_some(Self {
            year,
            month,
            day,
            weekday: weekday as usize,
        })
    }

    pub(super) fn label(self, fits: impl FnOnce(&str) -> bool) -> String {
        let Self {
            year,
            month,
            day,
            weekday,
        } = self;
        let week = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"][weekday];
        let full = format!("{year:04}-{month:02}-{day:02}  {week}");
        if fits(&full) {
            full
        } else {
            // Keep the local month/day and weekday on the smallest legal tile.
            format!("{month:02}/{day:02} {week}")
        }
    }
}

impl Renderer {
    pub(super) fn clock_detail(&mut self, sample: &Reading, width: u32) -> String {
        if let (Some(_), Some(date)) = (sample.clock, sample.clock_date) {
            date.label(|full| self.measure_readout(0, full) <= width as f32)
        } else {
            TIME_DETAIL.into()
        }
    }

    pub(super) fn clock_text_size(&mut self, time: &str, width: u32, mut size: u8) -> u8 {
        while size > 0 && self.measure_readout(size, time) > width as f32 {
            size -= 1;
        }
        size
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gregorian_month_lengths_century_rules_and_missing_parts() {
        for (y, m, d, w) in [
            (1900, 2, 29, 4),
            (2100, 2, 29, 1),
            (2025, 2, 29, 6),
            (2026, 4, 31, 4),
            (2026, 11, 31, 1),
            (2026, 12, 32, 1),
            (0, 1, 1, 0),
            (10000, 1, 1, 0),
            (2026, 0, 1, 0),
            (2026, 13, 1, 0),
            (2026, 1, 0, 1),
            (2026, 12, 1, 7),
            (2026, 12, 1, -1),
        ] {
            assert_eq!(ClockDate::new(y, m, d, w), None, "{y}, {m}, {d}, {w}");
        }
        for (y, m, d, w) in [
            (2000, 2, 29, 2),
            (2024, 2, 29, 4),
            (2026, 4, 30, 4),
            (2026, 12, 31, 4),
        ] {
            assert!(ClockDate::new(y, m, d, w).is_some());
        }
    }

    #[test]
    fn sunday_to_monday_and_leap_day_keep_the_local_calendar_label() {
        for (y, m, d, w, full, compact) in [
            (2026, 11, 29, 0, "2026-11-29  周日", "11/29 周日"),
            (2026, 11, 30, 1, "2026-11-30  周一", "11/30 周一"),
            (2024, 2, 29, 4, "2024-02-29  周四", "02/29 周四"),
            (2024, 3, 1, 5, "2024-03-01  周五", "03/01 周五"),
        ] {
            let date = ClockDate::new(y, m, d, w).unwrap();
            assert_eq!(date.label(|_| true), full);
            assert_eq!(date.label(|_| false), compact);
        }
    }

    #[test]
    fn renderer_fits_complete_time_and_date_at_the_minimum_and_has_no_fake_date() {
        use crate::{
            WIDTH,
            config::{CardPlacement, Config},
            monitor::{Reading, Renderer, visible_reading_changed},
        };
        use std::path::Path;

        let mut cfg: Config = toml::from_str(
            "[[cards]]\nmetric = \"clock\"\n[cards.placement]\nx = 8\ny = 30\nwidth = 96\nheight = 64",
        ).unwrap();
        assert!(
            cfg.cards[0].show_details,
            "older presets have details on by default"
        );
        cfg.validate().unwrap();
        let date = ClockDate::new(2026, 12, 31, 4);
        let no_date = Reading {
            clock: Some((23, 59, 59)),
            ..Reading::default()
        };
        let valid = Reading {
            clock_date: date,
            ..no_date.clone()
        };
        let mut renderer = Renderer::new();
        let with_date = renderer.render(&cfg, &valid, Path::new("."), 0).to_vec();
        assert_eq!(
            renderer.small.layout_runs().next().unwrap().text,
            "12/31 周四"
        );
        let without_date = renderer.render(&cfg, &no_date, Path::new("."), 0).to_vec();
        assert_eq!(
            renderer.small.layout_runs().next().unwrap().text,
            "本机时间"
        );
        let caption = |x: usize, y: usize| (16..96).contains(&x) && (72..94).contains(&y);
        let mut changed = 0;
        for (i, (a, b)) in with_date
            .as_chunks::<4>()
            .0
            .iter()
            .zip(without_date.as_chunks::<4>().0)
            .enumerate()
        {
            if a != b {
                changed += 1;
                assert!(
                    caption(i % WIDTH, i / WIDTH),
                    "date pixels escaped the caption at {i}"
                );
            }
        }
        assert!(
            changed > 20,
            "date really paints inside the clock's visible bounds"
        );
        assert!(visible_reading_changed(&cfg, &no_date, &valid));

        cfg.cards[0].show_details = false;
        let disabled = renderer.render(&cfg, &valid, Path::new("."), 0).to_vec();
        assert!(
            [&renderer.small, &renderer.medium]
                .into_iter()
                .any(|buffer| {
                    buffer
                        .layout_runs()
                        .next()
                        .is_some_and(|line| line.text == "23:59:59")
                }),
            "even the smallest tile retains seconds without ellipsis"
        );
        assert_eq!(renderer.render(&cfg, &no_date, Path::new("."), 0), disabled);
        assert!(!visible_reading_changed(&cfg, &no_date, &valid));

        cfg.cards[0].show_details = true;
        let missing_time = Reading {
            clock_date: date,
            ..Reading::default()
        };
        renderer.render(&cfg, &missing_time, Path::new("."), 0);
        assert_eq!(
            renderer.small.layout_runs().next().unwrap().text,
            "本机时间"
        );
        cfg.cards[0].placement = Some(CardPlacement {
            width: 200,
            height: 100,
            ..cfg.cards[0].placement.unwrap()
        });
        renderer.render(&cfg, &valid, Path::new("."), 0);
        assert_eq!(
            renderer.small.layout_runs().next().unwrap().text,
            "2026-12-31  周四"
        );
    }

    #[test]
    fn choosing_any_clock_shape_keeps_a_complete_date_inside_the_legal_tile() {
        use crate::{
            WIDTH,
            config::{Card, CardPlacement, Config, InstrumentShape, Metric},
            monitor::visible_reading_changed,
        };
        use std::path::Path;

        let mut renderer = Renderer::new();
        let no_date = Reading {
            clock: Some((0, 0, 7)),
            ..Reading::default()
        };
        let valid = Reading {
            clock_date: ClockDate::new(2026, 12, 27, 0),
            ..no_date.clone()
        };
        for shape in InstrumentShape::ALL {
            for (width, height) in [(96, 64), (200, 130), (305, 310)] {
                let card = Card {
                    placement: Some(CardPlacement {
                        x: 8,
                        y: 30,
                        width,
                        height,
                    }),
                    ..Card::instrument(Metric::Clock, shape)
                };
                let mut cfg = Config {
                    cards: vec![card],
                    ..Config::default()
                };
                assert!(cfg.validate().is_ok());
                let with_date = renderer.render(&cfg, &valid, Path::new("."), 0).to_vec();
                let detail = renderer.small.layout_runs().next().unwrap().text;
                assert_eq!(
                    detail,
                    if width == 96 {
                        "12/27 周日"
                    } else {
                        "2026-12-27  周日"
                    },
                    "{shape:?}, {width}x{height}"
                );
                let without_date = renderer.render(&cfg, &no_date, Path::new("."), 0);
                assert_ne!(with_date, without_date);
                assert!(visible_reading_changed(&cfg, &no_date, &valid));
                for (i, (a, b)) in with_date
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(without_date.as_chunks::<4>().0)
                    .enumerate()
                {
                    if a != b {
                        assert!(
                            (8..8 + usize::from(width)).contains(&(i % WIDTH))
                                && (30..30 + usize::from(height)).contains(&(i / WIDTH)),
                            "{shape:?}: date pixels escaped the tile"
                        );
                    }
                }
                cfg.cards[0].show_details = false;
                let without_details = renderer.render(&cfg, &valid, Path::new("."), 0).to_vec();
                assert!(
                    [&renderer.small, &renderer.medium, &renderer.big]
                        .into_iter()
                        .any(|buffer| {
                            buffer
                                .layout_runs()
                                .next()
                                .is_some_and(|line| line.text == "00:00:07")
                        }),
                    "{shape:?}: time is not complete"
                );
                assert_eq!(
                    renderer.render(&cfg, &no_date, Path::new("."), 0),
                    without_details
                );
                assert!(!visible_reading_changed(&cfg, &no_date, &valid));
            }
        }
    }

    #[test]
    fn local_calendar_never_enters_status_or_configs() {
        let reading = super::super::Reading {
            clock: Some((0, 1, 2)),
            clock_date: ClockDate::new(2026, 12, 31, 4),
            ..Default::default()
        };
        assert!(reading.for_status().clock_date.is_none());
        let wire = serde_json::to_value(&reading).unwrap();
        assert!(wire.get("clock_date").is_none() && wire.get("clock").is_none());
        let decoded: super::super::Reading = serde_json::from_value(wire).unwrap();
        assert!(decoded.clock.is_none() && decoded.clock_date.is_none());
    }
}
