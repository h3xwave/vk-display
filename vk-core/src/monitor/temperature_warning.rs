use super::Reading;
use crate::config::{Card, LoadWarning, Metric, TemperatureWarning};
use std::time::{Duration, Instant};

type Color = [u8; 4];
const PERIOD_MS: u64 = 4_000;

/// A reversible card tint based on the displayed reading, not an alert event.
pub(super) fn hot_rule(card: &Card, reading: &Reading) -> Option<TemperatureWarning> {
    let rule = card.temperature_warning?;
    let temperature = match card.metric {
        Metric::Cpu => reading.cpu_temp,
        Metric::Gpu => reading.gpu_temp,
        _ => None,
    }?;
    (temperature >= rule.threshold_c).then_some(rule)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BorderRule {
    Temperature(TemperatureWarning),
    Load(LoadWarning),
}

impl BorderRule {
    pub(super) fn breathes(self) -> bool {
        match self {
            Self::Temperature(rule) => rule.breathe,
            Self::Load(rule) => rule.breathe,
        }
    }

    fn color(self) -> [u8; 3] {
        match self {
            Self::Temperature(rule) => rule.high_color,
            Self::Load(rule) => rule.high_color,
        }
    }
}

/// Temperature retains its existing priority and semantics. Load never reads an alert
/// provider or schedules a pulse identical to an explicitly opaque normal border.
pub(super) fn active_border(card: &Card, reading: &Reading) -> Option<BorderRule> {
    if let Some(rule) = hot_rule(card, reading) {
        return Some(BorderRule::Temperature(rule));
    }
    let rule = card.load_warning?;
    let load = match card.metric {
        Metric::Cpu => reading.cpu_pct,
        Metric::Gpu => reading.gpu_pct,
        _ => None,
    }?;
    let [r, g, b] = rule.high_color;
    (load <= 100 && load >= rule.threshold_percent && card.border != Some([r, g, b, 255]))
        .then_some(BorderRule::Load(rule))
}

#[derive(Clone, Copy)]
pub(super) enum Moment {
    Still,
    Live(Option<Instant>),
}

#[derive(Clone, Copy)]
pub(super) enum Tint {
    Steady(Color),
    Pulse(Color),
}

impl Tint {
    pub(super) fn instrument_edge(self, normal: Color) -> Color {
        match self {
            Self::Steady(color) => color,
            Self::Pulse([r, g, b, alpha]) => {
                let gain = u16::from(alpha);
                let high = [r, g, b, 255];
                std::array::from_fn(|i| {
                    ((u16::from(normal[i]) * (255 - gain) + u16::from(high[i]) * gain + 127) / 255)
                        as u8
                })
            }
        }
    }
}

struct Pulse {
    key: (Metric, BorderRule),
    elapsed: Duration,
    last_frame: Option<Instant>,
}

#[derive(Default)]
pub(super) struct Breathing(Vec<Option<Pulse>>);

impl Breathing {
    pub(super) fn truncate(&mut self, len: usize) {
        self.0.truncate(len);
    }

    pub(super) fn clear_card(&mut self, index: usize) {
        if let Some(slot) = self.0.get_mut(index) {
            *slot = None;
        }
    }

    pub(super) fn hold(&mut self) {
        for pulse in self.0.iter_mut().flatten() {
            pulse.last_frame = None;
        }
    }

    pub(super) fn tint(
        &mut self,
        index: usize,
        card: &Card,
        reading: &Reading,
        moment: Moment,
    ) -> Option<Tint> {
        let Some(rule) = active_border(card, reading) else {
            self.clear_card(index);
            return None;
        };
        let [r, g, b] = rule.color();
        let Moment::Live(time) = moment else {
            return Some(Tint::Steady([r, g, b, 255]));
        };
        if !rule.breathes() {
            self.clear_card(index);
            return Some(Tint::Steady([r, g, b, 255]));
        }
        if self.0.len() <= index {
            self.0.resize_with(index + 1, || None);
        }
        let slot = &mut self.0[index];
        let key = (card.metric, rule);
        if slot.as_ref().is_none_or(|p| p.key != key) {
            *slot = Some(Pulse {
                key,
                // While motion is suppressed, a new warning stays visibly hot.
                elapsed: if time.is_some() {
                    Duration::ZERO
                } else {
                    Duration::from_millis(PERIOD_MS / 2)
                },
                last_frame: None,
            });
        }
        let pulse = slot.as_mut().unwrap();
        if let (Some(now), Some(last)) = (time, pulse.last_frame) {
            pulse.elapsed += now.saturating_duration_since(last);
        }
        pulse.last_frame = time;
        let period = u128::from(PERIOD_MS);
        let phase = pulse.elapsed.as_millis() % period;
        let angle = phase.min(period - phase) as f32 * std::f32::consts::TAU / PERIOD_MS as f32;
        // A raised cosine starts and wraps with zero slope, without hard on/off flashes.
        let alpha = ((1. - angle.cos()) * 127.5).round() as u8;
        Some(Tint::Pulse([r, g, b, alpha]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        WIDTH,
        config::{CardStyle, Config, InstrumentShape, Preset, TemperatureWarning},
        monitor::{AlertTemperatures, HwinfoAlertSample, Renderer, tiles, visible_reading_changed},
    };
    use std::path::Path;

    #[test]
    fn load_warning_uses_the_visible_card_channel_and_preserves_temperature_priority() {
        use super::super::has_breathing_card_warnings;
        use std::path::Path;
        let mut config = Config {
            cards: vec![Card::metric(Metric::Cpu), Card::metric(Metric::Gpu)],
            ..Config::default()
        };
        config.background.effect = crate::config::Effect::Off;
        let normal = [41, 90, 120, 255];
        let rgba = |[r, g, b]: [u8; 3]| [r, g, b, 255];
        let rule = LoadWarning {
            threshold_percent: 0,
            breathe: true,
            ..LoadWarning::default()
        };
        config.cards[0].border = Some(normal);
        config.cards[1].border = Some(normal);
        let bounds = tiles(&config);
        let edge = |frame: &[u8], i: usize| {
            let b = bounds[i];
            let idx = (b.y as usize * WIDTH + b.x as usize + 30) * 4;
            <[u8; 4]>::try_from(&frame[idx..idx + 4]).unwrap()
        };
        let mut render = Renderer::new();
        let root = Path::new(".");
        let mut reading = Reading {
            cpu_pct: Some(0),
            gpu_pct: Some(99),
            ..Default::default()
        };
        let no_rule = render.render(&config, &reading, root, 0).to_vec();
        config.cards[0].load_warning = Some(rule);
        config.cards[1].load_warning = Some(LoadWarning {
            threshold_percent: 100,
            ..rule
        });
        let configured = render.render(&config, &reading, root, 0);
        assert_eq!(edge(configured, 0), rgba(rule.high_color));
        assert_eq!(edge(configured, 1), edge(&no_rule, 1));
        assert!(has_breathing_card_warnings(&config, &reading));
        reading.cpu_pct = None;
        assert!(!has_breathing_card_warnings(&config, &reading));
        assert_eq!(edge(render.render(&config, &reading, root, 0), 0), normal);
        reading.gpu_pct = Some(100);
        assert_eq!(
            edge(render.render(&config, &reading, root, 0), 1),
            rgba(rule.high_color)
        );
        reading.gpu_pct = Some(101);
        assert!(!has_breathing_card_warnings(&config, &reading));
        assert_eq!(edge(render.render(&config, &reading, root, 0), 1), normal);

        reading.gpu_pct = Some(100);
        let t = Instant::now();
        let at = |ms| Some(t + Duration::from_millis(ms));
        let start = render
            .render_live(&config, &reading, root, 0, 0, at(0))
            .to_vec();
        assert_eq!(edge(&start, 1), normal);
        let peak = render
            .render_live(&config, &reading, root, 0, 0, at(2000))
            .to_vec();
        assert_eq!(edge(&peak, 1), rgba(rule.high_color));
        render.hold_card_warning_breathing();
        assert_eq!(
            render.render_live(&config, &reading, root, 0, 0, None),
            peak
        );
        assert_eq!(
            render.render_live(&config, &reading, root, 0, 0, at(9000)),
            peak
        );
        assert_eq!(
            render.render_live(&config, &reading, root, 0, 0, at(11000)),
            start
        );
        config.cards[1].visible = false;
        assert!(!has_breathing_card_warnings(&config, &reading));
        config.cards[1].visible = true;
        config.cards[1].border = Some(rgba(rule.high_color));
        assert!(!has_breathing_card_warnings(&config, &reading));
        let unchanged = render
            .render_live(&config, &reading, root, 0, 0, at(12000))
            .to_vec();
        assert_eq!(
            render.render_live(&config, &reading, root, 0, 0, at(14000)),
            unchanged
        );
        config.cards[1].border = Some(normal);
        reading.gpu_temp = Some(95);
        let temp = TemperatureWarning::default();
        config.cards[1].temperature_warning = Some(temp);
        assert!(!has_breathing_card_warnings(&config, &reading));
        assert_eq!(
            edge(render.render(&config, &reading, root, 0), 1),
            rgba(temp.high_color)
        );
        let mut cool = reading.clone();
        cool.gpu_temp = None;
        assert!(visible_reading_changed(&config, &reading, &cool));
        assert!(has_breathing_card_warnings(&config, &cool));
    }

    #[test]
    fn load_warning_round_trips_in_config_and_is_removed_from_shared_layouts() {
        let mut config = Config::default();
        assert!(!toml::to_string(&config).unwrap().contains("load_warning"));
        config.cards = vec![Card::metric(Metric::Gpu)];
        config.cards[0].load_warning = Some(LoadWarning {
            threshold_percent: 100,
            ..Default::default()
        });
        config.cards[0].temperature_warning = Some(TemperatureWarning::default());
        config.validate().unwrap();
        let saved: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
        assert_eq!(saved.cards, config.cards);
        let mut preset = Preset::capture("组合告警".into(), &config);
        assert_eq!(preset.cards[0].load_warning, config.cards[0].load_warning);
        crate::theme_file::strip_local_paths(&mut preset);
        assert_eq!(preset.cards[0].load_warning, None);
        assert_eq!(
            preset.cards[0].temperature_warning,
            config.cards[0].temperature_warning
        );
        config.cards[0]
            .load_warning
            .as_mut()
            .unwrap()
            .threshold_percent = 101;
        assert!(config.validate().is_err());
        config.cards[0].load_warning = None;
        config.cards[0].temperature_warning = None;
        preset.cards[0].metric = Metric::Memory;
        preset.cards[0].temperature_warning = None;
        preset.cards[0].load_warning = Some(LoadWarning::default());
        config.presets.push(preset);
        assert!(config.validate().is_err());
    }

    #[test]
    fn old_config_and_presets_keep_the_default_render_and_new_rule_roundtrips() {
        let mut config = Config::default();
        let old = config.to_toml().unwrap();
        assert!(!old.contains("temperature_warning"));
        let old: Config = toml::from_str(&old).unwrap();
        assert_eq!(config, old);
        let legacy: Preset = serde_json::from_str(
            r#"{"name":"old card","cards":[{"metric":"gpu","accent":[10,30,50,255]}]}"#,
        )
        .unwrap();
        assert_eq!(legacy.cards[0].temperature_warning, None);
        legacy.apply(&mut config);
        let readings = Reading {
            gpu_temp: Some(105),
            ..Reading::default()
        };
        assert_eq!(hot_rule(&config.cards[0], &readings), None);
        let mut renderer = Renderer::new();
        let old_pixels = renderer
            .render(&config, &readings, Path::new("."), 0)
            .to_vec();
        config.cards[0].temperature_warning = Some(TemperatureWarning {
            threshold_c: 120,
            high_color: [222, 50, 160],
            breathe: false,
        });
        assert_eq!(
            renderer.render(&config, &readings, Path::new("."), 0),
            old_pixels
        );
        let new = Preset::capture("new card".into(), &config);
        config.presets = vec![legacy, new.clone()];
        let serialized = config.to_toml().unwrap();
        assert!(
            !serialized.contains("breathe"),
            "older static rules are unchanged"
        );
        let loaded: Config = toml::from_str(&serialized).unwrap();
        assert_eq!(loaded, config);
        let exported: Preset = serde_json::from_str(&serde_json::to_string(&new).unwrap()).unwrap();
        exported.apply(&mut config);
        assert_eq!(
            config.cards[0].temperature_warning,
            new.cards[0].temperature_warning
        );

        config.cards[0]
            .temperature_warning
            .as_mut()
            .unwrap()
            .breathe = true;
        let enabled = config.to_toml().unwrap();
        assert!(enabled.contains("breathe = true"));
        assert_eq!(toml::from_str::<Config>(&enabled).unwrap(), config);

        for metric in [Metric::Memory, Metric::Text, Metric::Image] {
            let card = Card::metric(metric);
            config.cards[0] = card.clone();
            assert!(config.validate().is_ok());
            config.cards[0].temperature_warning = new.cards[0].temperature_warning;
            assert!(config.validate().is_err());
            config.cards[0] = card;
        }
        config.presets[1].cards[0]
            .temperature_warning
            .as_mut()
            .unwrap()
            .threshold_c = 151;
        assert!(config.validate().is_err());
    }

    #[test]
    fn legacy_real_frame_tints_at_threshold_recovers_and_ignores_alarm_evidence() {
        let mut cpu = Card::metric(Metric::Cpu);
        cpu.border = Some([30, 50, 80, 255]);
        cpu.progress = Some([60, 230, 70, 255]);
        cpu.temperature_warning = Some(TemperatureWarning {
            threshold_c: 85,
            high_color: [252, 24, 193],
            breathe: false,
        });
        let mut gpu = Card::metric(Metric::Gpu);
        gpu.style = CardStyle::Minimal;
        gpu.border = Some([70, 86, 102, 255]);
        gpu.temperature_warning = Some(TemperatureWarning {
            threshold_c: 91,
            high_color: [245, 55, 12],
            breathe: false,
        });
        let mut config = Config {
            cards: vec![cpu, gpu],
            ..Config::default()
        };
        let bounds = tiles(&config);
        let pixel = |frame: &[u8], i: usize, dx: u32, dy: u32| -> [u8; 4] {
            let b = bounds[i];
            let start = ((b.y + dy) * WIDTH as u32 + b.x + dx) as usize * 4;
            frame[start..start + 4].try_into().unwrap()
        };
        let mut reading = Reading {
            cpu_pct: Some(60),
            cpu_temp: Some(84),
            gpu_temp: Some(91),
            alert_raw_temperatures: Some(AlertTemperatures {
                cpu: Some(104),
                gpu: Some(71),
            }),
            hwinfo_alert: Some(HwinfoAlertSample {
                epoch_secs: 123,
                age_secs: 0,
                cpu_temp_id: Some((42, 3)),
                gpu_temp_id: None,
            }),
            ..Reading::default()
        };
        let mut renderer = Renderer::new();
        let frame = renderer.render(&config, &reading, Path::new("."), 0);
        assert_eq!(pixel(frame, 0, 30, 0), [30, 50, 80, 255]);
        assert_eq!(pixel(frame, 1, 30, 0), [245, 55, 12, 255]);
        let mut raw_only = reading.clone();
        raw_only.hwinfo_alert = None;
        assert!(!visible_reading_changed(&config, &reading, &raw_only));

        let previous = reading.clone();
        reading.cpu_temp = Some(85);
        reading.gpu_temp = None;
        assert!(visible_reading_changed(&config, &previous, &reading));
        let frame = renderer.render(&config, &reading, Path::new("."), 0);
        assert_eq!(pixel(frame, 0, 30, 0), [252, 24, 193, 255]);
        assert_eq!(pixel(frame, 1, 30, 0), [70, 86, 102, 255]);
        assert_eq!(pixel(frame, 0, 22, bounds[0].h - 8), [60, 230, 70, 255]);

        reading.cpu_temp = Some(84);
        let frame = renderer.render(&config, &reading, Path::new("."), 0);
        assert_eq!(pixel(frame, 0, 30, 0), [30, 50, 80, 255]);
        config.cards[0].visible = false;
        let previous = reading.clone();
        reading.cpu_temp = Some(95);
        assert!(!visible_reading_changed(&config, &previous, &reading));
    }

    #[test]
    fn all_instrument_shapes_show_the_hot_edge_and_restore_existing_border() {
        let mut renderer = Renderer::new();
        for shape in InstrumentShape::ALL {
            let mut card = Card::instrument(Metric::Gpu, shape);
            card.border = Some([16, 150, 75, 255]);
            let mut config = Config {
                cards: vec![card],
                ..Config::default()
            };
            let reading = Reading {
                gpu_temp: Some(96),
                ..Reading::default()
            };
            let old = renderer
                .render(&config, &reading, Path::new("."), 0)
                .to_vec();
            config.cards[0].temperature_warning = Some(TemperatureWarning {
                threshold_c: 95,
                high_color: [255, 0, 245],
                breathe: false,
            });
            let count = |frame: &[u8]| {
                frame
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|p| p[0] > 160 && p[1] < 60 && p[2] > 145)
                    .count()
            };
            let hot = renderer.render(&config, &reading, Path::new("."), 0);
            assert!(
                count(hot) > count(&old) + 12,
                "{shape:?} failed to show a hot edge"
            );
            let cold = Reading {
                gpu_temp: Some(94),
                ..Reading::default()
            };
            let cooled = renderer.render(&config, &cold, Path::new("."), 0).to_vec();
            config.cards[0].temperature_warning = None;
            assert_eq!(renderer.render(&config, &cold, Path::new("."), 0), cooled);
        }
    }

    #[test]
    fn live_breath_eases_from_the_normal_frame_wraps_and_resets() {
        use crate::config::Effect;
        let time = Instant::now();
        let at = |ms| Some(time + Duration::from_millis(ms));
        let hot = Reading {
            cpu_temp: Some(95),
            ..Reading::default()
        };
        let warm = Reading {
            cpu_temp: Some(84),
            ..hot.clone()
        };
        let missing = Reading {
            cpu_temp: None,
            ..hot.clone()
        };
        for shape in [
            None,
            Some(InstrumentShape::Dial),
            Some(InstrumentShape::Capsule),
        ] {
            let card = shape.map_or_else(
                || Card::metric(Metric::Cpu),
                |shape| Card::instrument(Metric::Cpu, shape),
            );
            let mut config = Config {
                cards: vec![card],
                ..Config::default()
            };
            config.background.effect = Effect::Off;
            let mut renderer = Renderer::new();
            let root = Path::new(".");
            let plain = renderer.render(&config, &hot, root, 0).to_vec();
            let plain_warm = renderer.render(&config, &warm, root, 0).to_vec();
            let plain_missing = renderer.render(&config, &missing, root, 0).to_vec();
            config.cards[0].temperature_warning = Some(TemperatureWarning {
                high_color: [245, 20, 125],
                breathe: true,
                ..TemperatureWarning::default()
            });
            assert_eq!(
                renderer.render_live(&config, &hot, root, 0, 0, at(0)),
                plain
            );
            assert_eq!(
                renderer.render_live(&config, &hot, root, 0, 0, at(10)),
                plain
            );
            let mid = renderer
                .render_live(&config, &hot, root, 0, 0, at(1000))
                .to_vec();
            assert_ne!(mid, plain);
            assert_ne!(
                renderer.render_live(&config, &hot, root, 0, 0, at(2000)),
                mid
            );
            assert_eq!(
                renderer.render_live(&config, &hot, root, 0, 0, at(3000)),
                mid
            );
            assert_eq!(
                renderer.render_live(&config, &hot, root, 0, 0, at(4000)),
                plain
            );
            assert_eq!(
                renderer.render_live(&config, &warm, root, 0, 0, at(5000)),
                plain_warm
            );
            assert_eq!(
                renderer.render_live(&config, &missing, root, 0, 0, at(6000)),
                plain_missing
            );
            assert_eq!(
                renderer.render_live(&config, &hot, root, 0, 0, at(7000)),
                plain
            );
        }
    }

    #[test]
    fn separately_hot_cards_start_at_normal_and_resume_without_phase_jumps() {
        use crate::config::Effect;
        let now = Instant::now();
        let at = |ms| Some(now + Duration::from_millis(ms));
        let mut config = Config {
            cards: vec![Card::metric(Metric::Cpu), Card::metric(Metric::Gpu)],
            ..Config::default()
        };
        config.background.effect = Effect::Off;
        let mut reading = Reading {
            cpu_temp: Some(96),
            gpu_temp: Some(97),
            ..Reading::default()
        };
        let bounds = tiles(&config);
        let edge = |pixels: &[u8], i: usize| {
            let b = bounds[i];
            let x = ((b.y * WIDTH as u32 + b.x + 30) * 4) as usize;
            <[u8; 4]>::try_from(&pixels[x..x + 4]).unwrap()
        };
        let mut renderer = Renderer::new();
        let root = Path::new(".");
        let no_rule = renderer.render(&config, &reading, root, 0).to_vec();
        for c in &mut config.cards {
            c.temperature_warning = Some(TemperatureWarning {
                breathe: true,
                ..Default::default()
            });
        }
        reading.gpu_temp = Some(70);
        let _ = renderer.render_live(&config, &reading, root, 0, 0, at(0));
        reading.gpu_temp = Some(97);
        let moving = renderer
            .render_live(&config, &reading, root, 0, 0, at(1000))
            .to_vec();
        assert_ne!(edge(&moving, 0), edge(&no_rule, 0));
        assert_eq!(edge(&moving, 1), edge(&no_rule, 1));
        renderer.hold_card_warning_breathing();
        assert_eq!(
            renderer.render_live(&config, &reading, root, 0, 0, None),
            moving
        );
        assert_eq!(
            renderer.render_live(&config, &reading, root, 0, 0, at(9000)),
            moving
        );
        let resumed = renderer.render_live(&config, &reading, root, 0, 0, at(9500));
        assert_ne!(edge(resumed, 1), edge(&no_rule, 1));

        config.cards[1].visible = false;
        let _ = renderer.render_live(&config, &reading, root, 0, 0, at(9800));
        config.cards[1].visible = true;
        assert_eq!(
            edge(
                renderer.render_live(&config, &reading, root, 0, 0, at(9900)),
                1
            ),
            edge(&no_rule, 1)
        );
    }
}
