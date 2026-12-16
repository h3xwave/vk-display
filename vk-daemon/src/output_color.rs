//! Copy the existing RGBA renderer output into the transport buffer.
use vk_core::config::DisplayColor;

pub(crate) struct OutputColor {
    settings: (DisplayColor, u8),
    lut: Option<[u8; 256]>,
}
impl Default for OutputColor {
    fn default() -> Self {
        Self {
            settings: (DisplayColor::default(), 100),
            lut: None,
        }
    }
}

impl OutputColor {
    pub(crate) fn copy_frame(
        &mut self,
        color: DisplayColor,
        brightness_pct: u8,
        src: &[u8],
        dst: &mut [u8],
    ) {
        let settings = (color, brightness_pct);
        if self.settings != settings {
            self.settings = settings;
            self.lut = if color.is_identity() && brightness_pct == 100 {
                None
            } else {
                let contrast = f32::from(color.contrast_pct) / 100.;
                let exponent = 100. / f32::from(color.gamma_pct);
                Some(std::array::from_fn(|n| {
                    let corrected = if color.is_identity() {
                        n as u8
                    } else {
                        let x = ((n as f32 / 255. - 0.5) * contrast + 0.5).clamp(0., 1.);
                        (255. * x.powf(exponent)).round() as u8
                    };
                    ((u16::from(corrected) * u16::from(brightness_pct) + 50) / 100) as u8
                }))
            };
        }
        let Some(lut) = &self.lut else {
            dst.copy_from_slice(src);
            return;
        };
        debug_assert_eq!(src.len(), dst.len());
        debug_assert!(src.len().is_multiple_of(4));
        for ([r, g, b, a], out) in src
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst.as_chunks_mut::<4>().0)
        {
            *out = [lut[*r as usize], lut[*g as usize], lut[*b as usize], *a];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_rendered_frame_is_calibrated_before_existing_wire_rotation() {
        use vk_core::{
            FRAME_BYTES, HEADER, RGBA_BYTES, Rotation, WIDTH,
            config::{BackgroundGradient, Config, Effect},
            encode,
            monitor::{Reading, Renderer},
        };
        let mut config = Config::default();
        config.background.path.clear();
        config.background.dim = 0;
        config.background.effect = Effect::Off;
        config.background.gradient = Some(BackgroundGradient::Linear {
            colors: [[23, 61, 137], [192, 119, 47]],
            start: [250, 500],
            end: [750, 500],
        });
        config.display.flip = true;
        config.display.color = DisplayColor {
            contrast_pct: 75,
            gamma_pct: 150,
        };
        let mut renderer = Renderer::new();
        let raw = renderer.render(&config, &Reading::default(), std::path::Path::new("."), 0);
        let at_right = (WIDTH - 1) * 4;
        assert_eq!(&raw[..4], &[192, 119, 47, 255]);
        assert_eq!(&raw[at_right..at_right + 4], &[23, 61, 137, 255]);

        let mut output = vec![0; RGBA_BYTES];
        OutputColor::default().copy_frame(config.display.color, 100, raw, &mut output);
        assert_eq!(&output[..4], &[199, 155, 105, 255]);
        assert_eq!(&output[at_right..at_right + 4], &[85, 115, 167, 255]);
        let mut wire = vec![0; FRAME_BYTES];
        for (rotation, first_y, last_y) in [(Rotation::Cw90, 156, 112), (Rotation::Ccw90, 112, 156)]
        {
            encode(&output, &mut wire, rotation).unwrap();
            assert_eq!(&wire[..HEADER.len()], &HEADER);
            assert_eq!(wire[9], first_y);
            assert_eq!(wire[FRAME_BYTES - 9], last_y);
        }
    }

    #[test]
    fn png_and_live_text_use_the_same_calibrated_preview_and_wire_without_tinting_blackout() {
        use crate::sink::Reqs;
        use vk_core::{
            FRAME_BYTES, HEADER, HEIGHT, PIXEL_BYTES, RGBA_BYTES, Rotation, WIDTH,
            config::{Card, CardPlacement, Config, Effect, Metric, random_id},
            encode,
            ipc::{FrameReader, FrameWriter},
            monitor::{Reading, Renderer},
        };
        let id = random_id().unwrap();
        let root = std::env::temp_dir().join(&id);
        std::fs::create_dir(&root).unwrap();
        image::RgbImage::from_pixel(2, 2, image::Rgb([64, 128, 192]))
            .save(root.join("fixture.png"))
            .unwrap();

        let mut picture = Card::metric(Metric::Image);
        picture.image.as_mut().unwrap().path = "fixture.png".into();
        picture.placement = Some(CardPlacement {
            x: 50,
            y: 60,
            width: 160,
            height: 100,
        });
        let mut text = Card::metric(Metric::Text);
        text.text_template = "CPU #{cpu_temp}".into();
        let text_area = CardPlacement {
            x: 290,
            y: 62,
            width: 238,
            height: 106,
        };
        text.placement = Some(text_area);
        let mut cfg = Config {
            cards: vec![picture, text],
            ..Config::default()
        };
        cfg.background.path.clear();
        cfg.background.effect = Effect::Off;
        cfg.background.dim = 0;
        cfg.background.solid = Some([25, 36, 47]);
        cfg.display.color = DisplayColor {
            contrast_pct: 75,
            gamma_pct: 150,
        };
        assert!(cfg.validate().is_ok());
        let mut renderer = Renderer::new();
        let mut correction = OutputColor::default();
        let mut output = vec![0; RGBA_BYTES];
        let mut viewport = vec![0; RGBA_BYTES];
        let mut wire = vec![0; FRAME_BYTES];
        let mut expected_wire = vec![0; FRAME_BYTES];
        let mut opaque_black = vec![0; RGBA_BYTES];
        for p in opaque_black.as_chunks_mut::<4>().0 {
            p[3] = 255;
        }
        let mut black_wire = vec![0; FRAME_BYTES];
        encode(&opaque_black, &mut black_wire, Rotation::Cw90).unwrap();
        let mut writer = FrameWriter::create(&root, &id).unwrap();
        let reader = FrameReader::open(&root, &id).unwrap();
        let mut previous_sequence = 0;

        for flipped in [false, true] {
            cfg.display.flip = flipped;
            let pixel = |x, y| {
                let (x, y) = if flipped {
                    (WIDTH - 1 - x, HEIGHT - 1 - y)
                } else {
                    (x, y)
                };
                (y * WIDTH + x) * 4
            };
            let png = pixel(130, 110);
            let reading = Reading {
                cpu_temp: Some(26),
                ..Reading::default()
            };
            let raw = renderer.render(&cfg, &reading, &root, 0);
            assert_eq!(&raw[png..png + 4], &[64, 128, 192, 255]);
            correction.copy_frame(cfg.display.color, 100, raw, &mut output);
            assert_eq!(&output[png..png + 4], &[118, 161, 199, 255]);

            let sequence = writer.publish(&output).unwrap();
            assert_eq!(
                reader.read(previous_sequence, &mut viewport).unwrap(),
                Some(sequence)
            );
            previous_sequence = sequence;
            assert_eq!(viewport, output);
            encode(&viewport, &mut expected_wire, Rotation::Cw90).unwrap();
            let (packet, _) = Reqs::default()
                .wire_frame(true, &output, &mut wire, &black_wire)
                .unwrap();
            assert_eq!(packet, expected_wire.as_slice());
            let clear = Reqs {
                black: true,
                ..Reqs::default()
            };
            let (packet, timing) = clear
                .wire_frame(true, &output, &mut wire, &black_wire)
                .unwrap();
            assert!(timing.is_none());
            assert!(
                packet[HEADER.len()..HEADER.len() + PIXEL_BYTES]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|pixel| *pixel == [128, 16, 128, 16])
            );
            assert_eq!(
                wire, expected_wire,
                "clear does not replace the regular wire buffer"
            );

            let next = Reading {
                cpu_temp: Some(87),
                ..reading
            };
            let raw = renderer.render(&cfg, &next, &root, 0);
            correction.copy_frame(cfg.display.color, 100, raw, &mut output);
            let text_changed = (text_area.y..text_area.y + text_area.height).any(|y| {
                (text_area.x..text_area.x + text_area.width).any(|x| {
                    let at = pixel(x as usize, y as usize);
                    viewport[at..at + 4] != output[at..at + 4]
                })
            });
            assert!(
                text_changed,
                "the calibrated text region still follows the live value"
            );
            assert_eq!(&output[png..png + 4], &viewport[png..png + 4]);

            correction.copy_frame(cfg.display.color, 50, raw, &mut output);
            assert_eq!(&output[png..png + 4], &[59, 81, 100, 255]);
            let sequence = writer.publish(&output).unwrap();
            assert_eq!(
                reader.read(previous_sequence, &mut viewport).unwrap(),
                Some(sequence)
            );
            previous_sequence = sequence;
            assert_eq!(viewport, output);
            encode(&viewport, &mut expected_wire, Rotation::Cw90).unwrap();
            let (packet, _) = Reqs::default()
                .wire_frame(true, &output, &mut wire, &black_wire)
                .unwrap();
            assert_eq!(packet, expected_wire.as_slice());
            let explicit_black = Reqs {
                black: true,
                ..Reqs::default()
            };
            let (packet, _) = explicit_black
                .wire_frame(true, &output, &mut wire, &black_wire)
                .unwrap();
            assert_eq!(packet, black_wire.as_slice());
        }
        drop(reader);
        drop(writer);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn output_color_preserves_temperature_breathing_and_raw_alarm_evidence() {
        use std::{
            path::Path,
            time::{Duration, Instant},
        };
        use vk_core::{
            RGBA_BYTES, WIDTH,
            config::{Card, Config, Effect, Metric, TemperatureWarning},
            monitor::{
                AlertTemperatures, Reading, Renderer, has_breathing_temperature_warnings, tiles,
            },
        };
        let mut cpu = Card::metric(Metric::Cpu);
        cpu.border = Some([30, 50, 80, 255]);
        cpu.temperature_warning = Some(TemperatureWarning {
            threshold_c: 85,
            high_color: [252, 24, 193],
            breathe: true,
        });
        let mut cfg = Config {
            cards: vec![cpu],
            ..Config::default()
        };
        cfg.background.effect = Effect::Off;
        cfg.display.color = DisplayColor {
            contrast_pct: 75,
            gamma_pct: 150,
        };
        let tile = tiles(&cfg)[0];
        let edge = (tile.y as usize * WIDTH + tile.x as usize + 30) * 4;
        let hot = Reading {
            cpu_temp: Some(95),
            alert_raw_temperatures: Some(AlertTemperatures {
                cpu: Some(57),
                gpu: None,
            }),
            ..Reading::default()
        };
        let cold = Reading {
            cpu_temp: Some(70),
            alert_raw_temperatures: Some(AlertTemperatures {
                cpu: Some(108),
                gpu: None,
            }),
            ..Reading::default()
        };
        assert!(has_breathing_temperature_warnings(&cfg, &hot));
        assert!(!has_breathing_temperature_warnings(&cfg, &cold));
        let mut renderer = Renderer::new();
        let mut correction = OutputColor::default();
        let mut frame = vec![0; RGBA_BYTES];
        let now = Instant::now();
        let mut pixel = |reading: &Reading, elapsed| -> [u8; 4] {
            let src = renderer.render_live(
                &cfg,
                reading,
                Path::new("."),
                0,
                0,
                Some(now + Duration::from_millis(elapsed)),
            );
            correction.copy_frame(cfg.display.color, 100, src, &mut frame);
            frame[edge..edge + 4].try_into().unwrap()
        };
        let normal = pixel(&hot, 0);
        let rising = pixel(&hot, 1000);
        let peak = pixel(&hot, 2000);
        assert_ne!(normal, rising);
        assert_ne!(rising, peak);
        assert_eq!(pixel(&hot, 3000), rising);
        assert_eq!(pixel(&hot, 4000), normal);
        assert_eq!(pixel(&cold, 5000), normal);
        assert_eq!(
            hot.for_status().alert_raw_temperatures.unwrap().cpu,
            Some(57)
        );
        assert_eq!(
            cold.for_status().alert_raw_temperatures.unwrap().cpu,
            Some(108)
        );
    }

    #[test]
    fn output_curve_copies_identity_preserves_alpha_and_restores_defaults() {
        let mut transform = OutputColor::default();
        let src = [64, 128, 192, 137, 0, 255, 128, 254];
        let mut dst = [0; 8];
        transform.copy_frame(DisplayColor::default(), 100, &src, &mut dst);
        assert_eq!(dst, src);
        assert!(transform.lut.is_none());
        transform.copy_frame(DisplayColor::default(), 50, &src, &mut dst);
        assert_eq!(dst, [32, 64, 96, 137, 0, 128, 64, 254]);
        let contrast = DisplayColor {
            contrast_pct: 120,
            gamma_pct: 100,
        };
        transform.copy_frame(contrast, 100, &src, &mut dst);
        assert_eq!(dst, [51, 128, 205, 137, 0, 255, 128, 254]);
        let bright = DisplayColor {
            gamma_pct: 200,
            ..contrast
        };
        transform.copy_frame(bright, 100, &src, &mut dst);
        assert_eq!(dst, [114, 181, 229, 137, 0, 255, 181, 254]);
        transform.copy_frame(bright, 100, &src, &mut dst);
        assert_eq!(dst, [114, 181, 229, 137, 0, 255, 181, 254]);
        let dim = DisplayColor {
            contrast_pct: 100,
            gamma_pct: 50,
        };
        transform.copy_frame(dim, 100, &src, &mut dst);
        assert_eq!(dst, [16, 64, 145, 137, 0, 255, 64, 254]);
        transform.copy_frame(DisplayColor::default(), 100, &src, &mut dst);
        assert_eq!(dst, src);
        assert!(transform.lut.is_none());
    }
}
