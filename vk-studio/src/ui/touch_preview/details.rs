//! Read-only card targets for the local calibration board, never the live output.
use super::{FreshReading, Gesture, GestureKind, Paint, WIDTH, egui};
use vk_core::{
    config::{Config, Metric},
    monitor::{Tile, tiles},
    touch_sim::CanvasPixel,
};

struct Hit {
    tile: Tile,
    metric: Metric,
}

#[derive(Default)]
pub(super) struct Details {
    hits: Vec<Hit>,
    current: Option<Snapshot>,
}

struct Snapshot {
    metric: Metric,
    source_instance: Option<String>,
    label: String,
}

fn value(n: Option<impl std::fmt::Display>, unit: &str) -> String {
    n.map_or_else(|| "--".into(), |n| format!("{n}{unit}"))
}

fn processor(load: Option<u8>, temperature: Option<i16>, watts: Option<u16>) -> String {
    format!(
        "负载 {} · 温度 {} · 功耗 {}",
        value(load, "%"),
        value(temperature, " °C"),
        value(watts, " W")
    )
}

fn memory(used: Option<u64>, total: Option<u64>) -> String {
    let gib = |bytes: Option<u64>| {
        bytes.map_or_else(
            || "--".into(),
            |n| format!("{:.1} GiB", n as f64 / 1_073_741_824.),
        )
    };
    // Match the existing memory card's rounded, bounded percentage.
    let percent = used
        .zip(total)
        .filter(|(_, total)| *total != 0)
        .map(|(used, total)| ((used as f64 / total as f64 * 100.).round().clamp(0., 100.)) as u8);
    format!(
        "已用 {} · 总量 {} · 使用率 {}",
        gib(used),
        gib(total),
        value(percent, "%")
    )
}

impl Snapshot {
    fn new(metric: Metric, sample: Option<FreshReading<'_>>) -> Option<Self> {
        let fields = match (metric, sample.map(|(_, reading)| reading)) {
            (Metric::Cpu, Some(r)) => processor(r.cpu_pct, r.cpu_temp, r.cpu_watts),
            (Metric::Gpu, Some(r)) => processor(r.gpu_pct, r.gpu_temp, r.gpu_watts),
            (Metric::Cpu | Metric::Gpu, None) => processor(None, None, None),
            (Metric::Memory, r) => memory(r.and_then(|r| r.ram_used), r.and_then(|r| r.ram_total)),
            _ => return None,
        };
        Some(Self {
            metric,
            source_instance: sample.map(|(instance, _)| instance.to_owned()),
            label: format!("{} 读数快照 · {fields}", metric.label()),
        })
    }
}

impl Details {
    pub(super) fn from_config(config: &Config) -> Self {
        let hits = tiles(config)
            .into_iter()
            .zip(&config.cards)
            .filter(|(_, card)| card.visible)
            .map(|(tile, card)| Hit {
                tile,
                metric: card.metric,
            })
            .collect();
        Self {
            hits,
            current: None,
        }
    }

    fn hit(&self, point: CanvasPixel) -> Option<usize> {
        let (x, y) = (u32::from(point.x), u32::from(point.y));
        self.hits.iter().rposition(|hit| {
            let t = hit.tile;
            (t.x..t.x + t.w).contains(&x) && (t.y..t.y + t.h).contains(&y)
        })
    }

    pub(super) fn inspect(&mut self, gesture: Gesture, sample: Option<FreshReading<'_>>) {
        if gesture.kind == GestureKind::Tap {
            // Use the topmost visible card even if it cannot show details.
            // Lock only protects layout edits, which this board never performs.
            self.current = self
                .hit(gesture.start)
                .filter(|&i| self.hit(gesture.end) == Some(i))
                .and_then(|i| Snapshot::new(self.hits[i].metric, sample));
        }
    }

    pub(super) fn observe_source(&mut self, fresh_instance: Option<&str>) {
        if let Some(current) = &self.current
            && current
                .source_instance
                .as_deref()
                .is_some_and(|source| Some(source) != fresh_instance)
        {
            // Keep the selected card but never refill a stale snapshot on a later status.
            self.current = Snapshot::new(current.metric, None);
        }
    }

    pub(super) fn clear(&mut self) {
        self.current = None;
    }

    pub(super) fn label(&self) -> String {
        self.current.as_ref().map_or_else(
            || "点按 CPU／GPU 或内存卡片查看只读快照；无数据时显示 --。".into(),
            |current| current.label.clone(),
        )
    }

    pub(super) fn paint(&self, ui: &egui::Ui, paint: Paint, rect: egui::Rect, flipped: bool) {
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        let scale = rect.width() / WIDTH as f32;
        for hit in &self.hits {
            let t = if flipped {
                hit.tile.flipped()
            } else {
                hit.tile
            };
            let screen = egui::Rect::from_min_size(
                rect.min + egui::vec2(t.x as f32, t.y as f32) * scale,
                egui::vec2(t.w as f32, t.h as f32) * scale,
            );
            let target = matches!(hit.metric, Metric::Cpu | Metric::Gpu | Metric::Memory);
            let color = if target { paint.blue } else { paint.control };
            painter.rect_stroke(
                screen,
                3.,
                egui::Stroke::new(1_f32, color),
                egui::StrokeKind::Inside,
            );
            if screen.width() >= 32. && screen.height() >= 20. {
                painter
                    .with_clip_rect(screen.intersect(painter.clip_rect()))
                    .text(
                        screen.min + egui::vec2(5., 3.),
                        egui::Align2::LEFT_TOP,
                        hit.metric.label(),
                        egui::FontId::proportional(12.),
                        if target { paint.blue } else { paint.muted },
                    );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vk_core::{
        config::{Card, CardPlacement},
        monitor::Reading,
        touch_sim::{Direction, ReplaySource},
    };

    fn card(metric: Metric, x: u16, y: u16, width: u16, height: u16) -> Card {
        Card {
            placement: Some(CardPlacement {
                x,
                y,
                width,
                height,
            }),
            ..Card::metric(metric)
        }
    }

    fn point(x: u16, y: u16) -> CanvasPixel {
        CanvasPixel { x, y }
    }

    fn gesture(kind: GestureKind, start: CanvasPixel, end: CanvasPixel) -> Gesture {
        Gesture {
            source: ReplaySource::MouseReplay,
            kind,
            start,
            end,
        }
    }

    #[test]
    fn frontmost_visible_hit_uses_half_open_bounds_and_never_falls_through() {
        let mut cpu = card(Metric::Cpu, 30, 50, 240, 140);
        cpu.locked = true;
        let mut hidden = card(Metric::Gpu, 30, 50, 150, 130);
        hidden.visible = false;
        let config = Config {
            cards: vec![
                cpu,
                hidden,
                card(Metric::Network, 160, 60, 140, 125),
                card(Metric::Gpu, 480, 70, 210, 140),
            ],
            ..Config::default()
        };
        let mut panel = Details::from_config(&config);
        let sample = Reading {
            cpu_pct: Some(0),
            cpu_temp: None,
            cpu_watts: Some(47),
            ..Default::default()
        };
        let tap = |panel: &mut Details, x, y| {
            let p = point(x, y);
            panel.inspect(
                gesture(GestureKind::Tap, p, p),
                Some(("test-daemon", &sample)),
            );
        };

        tap(&mut panel, 30, 50);
        let current = panel.current.as_ref().unwrap();
        assert_eq!(
            current.metric,
            Metric::Cpu,
            "hidden GPU never blocks a locked CPU's read-only detail"
        );
        assert!(current.label.ends_with("负载 0% · 温度 -- · 功耗 47 W"));

        tap(&mut panel, 160, 60);
        assert!(
            panel.current.is_none(),
            "a non-target card on top must consume the hit"
        );
        tap(&mut panel, 269, 189);
        assert!(panel.current.is_some());
        tap(&mut panel, 270, 190);
        assert!(panel.current.is_none());

        let a = point(158, 80);
        let b = point(161, 80);
        panel.inspect(
            gesture(GestureKind::Tap, a, b),
            Some(("test-daemon", &sample)),
        );
        assert!(
            panel.current.is_none(),
            "a tap crossing a card boundary does not open either card"
        );
        for kind in [GestureKind::LongPress, GestureKind::Swipe(Direction::Right)] {
            panel.inspect(gesture(kind, a, a), Some(("test-daemon", &sample)));
            assert!(panel.current.is_none());
        }
        tap(&mut panel, 500, 80);
        let gpu = panel.current.as_ref().unwrap();
        assert_eq!(gpu.metric, Metric::Gpu);
        assert!(gpu.label.ends_with("负载 -- · 温度 -- · 功耗 --"));
    }

    #[test]
    fn memory_snapshots_keep_partial_and_zero_values_distinct_from_missing() {
        let gib = 1 << 30;
        for (ram_used, ram_total, expected) in [
            (
                Some(0),
                Some(16 * gib),
                "已用 0.0 GiB · 总量 16.0 GiB · 使用率 0%",
            ),
            (Some(gib), None, "已用 1.0 GiB · 总量 -- · 使用率 --"),
            (None, Some(16 * gib), "已用 -- · 总量 16.0 GiB · 使用率 --"),
            (Some(0), Some(0), "已用 0.0 GiB · 总量 0.0 GiB · 使用率 --"),
        ] {
            let sample = Reading {
                ram_used,
                ram_total,
                ..Reading::default()
            };
            let snapshot = Snapshot::new(Metric::Memory, Some(("mock", &sample))).unwrap();
            assert!(snapshot.label.ends_with(expected), "{}", snapshot.label);
        }
    }
}
