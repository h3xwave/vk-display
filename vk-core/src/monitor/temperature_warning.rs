use super::Reading;
use crate::config::{Card, Metric};

/// This is a reversible card tint based on the displayed reading, not an alert event.
pub(super) fn border(card: &Card, reading: &Reading) -> Option<[u8; 4]> {
    let rule = card.temperature_warning?;
    let temperature = match card.metric {
        Metric::Cpu => reading.cpu_temp,
        Metric::Gpu => reading.gpu_temp,
        _ => None,
    }?;
    let [r, g, b] = rule.high_color;
    (temperature >= rule.threshold_c).then_some([r, g, b, 255])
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
        assert_eq!(border(&config.cards[0], &readings), None);
        let mut renderer = Renderer::new();
        let old_pixels = renderer
            .render(&config, &readings, Path::new("."), 0)
            .to_vec();
        config.cards[0].temperature_warning = Some(TemperatureWarning {
            threshold_c: 120,
            high_color: [222, 50, 160],
        });
        assert_eq!(
            renderer.render(&config, &readings, Path::new("."), 0),
            old_pixels
        );
        let new = Preset::capture("new card".into(), &config);
        config.presets = vec![legacy, new.clone()];
        let serialized = config.to_toml().unwrap();
        let loaded: Config = toml::from_str(&serialized).unwrap();
        assert_eq!(loaded, config);
        let exported: Preset = serde_json::from_str(&serde_json::to_string(&new).unwrap()).unwrap();
        exported.apply(&mut config);
        assert_eq!(
            config.cards[0].temperature_warning,
            new.cards[0].temperature_warning
        );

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
        });
        let mut gpu = Card::metric(Metric::Gpu);
        gpu.style = CardStyle::Minimal;
        gpu.border = Some([70, 86, 102, 255]);
        gpu.temperature_warning = Some(TemperatureWarning {
            threshold_c: 91,
            high_color: [245, 55, 12],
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
}
