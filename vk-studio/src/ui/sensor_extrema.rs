use eframe::egui;
use vk_core::monitor::{SensorBound, SensorExtrema};

pub(super) fn show(ui: &mut egui::Ui, ranges: Option<SensorExtrema>) {
    let Some(ranges) = ranges else {
        return;
    };
    egui::CollapsingHeader::new("本次运行极值")
        .default_open(false)
        .show(ui, |ui| {
            ui.small("使用校准后、平滑前的有效样本；只统计当前后台运行，后台重启后清空。");
            egui::Grid::new("run_sensor_extrema")
                .striped(true)
                .num_columns(3)
                .show(ui, |ui| {
                    for header in ["指标", "最低", "最高"] {
                        ui.strong(header);
                    }
                    ui.end_row();
                    for (name, unit, bounds) in [
                        ("CPU 温度", "°C", ranges.cpu_temp),
                        ("CPU 功耗", "W", ranges.cpu_watts),
                        ("GPU 温度", "°C", ranges.gpu_temp),
                        ("GPU 功耗", "W", ranges.gpu_watts),
                    ] {
                        ui.label(name);
                        let label = |f: fn(SensorBound) -> i32| {
                            bounds.map_or_else(
                                || "--".into(),
                                |reading| format!("{} {unit}", f(reading)),
                            )
                        };
                        ui.monospace(label(|x| x.min));
                        ui.monospace(label(|x| x.max));
                        ui.end_row();
                    }
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{App, Paint, tests::state};
    use std::sync::{Arc, mpsc};

    #[test]
    fn device_page_expands_run_extrema_and_distinguishes_zero_from_missing() {
        let (tx, _jobs) = mpsc::sync_channel(8);
        let (_, reads) = mpsc::sync_channel(1);
        let mut app = App::new(tx, reads, Arc::default(), Default::default(), None);
        let ctx = egui::Context::default();
        let paint = Paint::from(true, 0);
        let draw = |app: &mut App, t, events| {
            ctx.run(
                egui::RawInput {
                    time: Some(t),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000., 1500.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| app.device(ui, paint));
                },
            )
        };
        let has = |out: &egui::FullOutput, label| {
            out.shapes.iter().any(
                |shape| matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text() == label),
            )
        };
        app.state = Some(state("old", 1));
        assert!(!has(&draw(&mut app, 1., vec![]), "本次运行极值"));

        let mut s = state("updated", 2);
        s.sample_stale = true;
        s.reading.run_sensor_extrema = Some(SensorExtrema {
            cpu_temp: Some(SensorBound { min: 32, max: 83 }),
            cpu_watts: Some(SensorBound { min: 0, max: 40 }),
            ..SensorExtrema::default()
        });
        app.state = Some(s);
        let shown = draw(&mut app, 1.1, vec![]);
        let title = shown
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == "本次运行极值" => {
                    Some(t.pos + t.galley.size() / 2.)
                }
                _ => None,
            })
            .expect("the actual Device page exposes run extrema");
        let click = |pressed| egui::Event::PointerButton {
            pos: title,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        draw(
            &mut app,
            1.2,
            vec![egui::Event::PointerMoved(title), click(true), click(false)],
        );
        draw(&mut app, 1.4, vec![]);
        let expanded = draw(&mut app, 1.6, vec![]);
        assert!(has(&expanded, "0 W"));
        assert!(has(&expanded, "83 °C"));
        assert!(has(&expanded, "--"));
        assert!(!has(&expanded, "本次开机"));
    }
}
