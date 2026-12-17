use super::{
    Paint, egui,
    inspector::{section, title},
};
use vk_core::config::{Card, LoadWarning, TemperatureWarning};

const ENABLE: &str = "启用副屏高温变色";
const BREATHE: &str = "高温时缓慢呼吸";

pub(super) fn show(ui: &mut egui::Ui, paint: Paint, card: &mut Card) {
    title(ui, "副屏高温边框", paint);
    section(ui, paint, |ui| {
        let mut enabled = card.temperature_warning.is_some();
        if ui.checkbox(&mut enabled, ENABLE).changed() {
            card.temperature_warning = enabled.then(TemperatureWarning::default);
        }
        if let Some(rule) = &mut card.temperature_warning {
            ui.horizontal(|u| {
                u.label("达到温度");
                u.add(
                    egui::DragValue::new(&mut rule.threshold_c)
                        .range(TemperatureWarning::RANGE_C)
                        .suffix(" °C"),
                );
            });
            ui.horizontal(|u| {
                u.label("高温边框颜色");
                u.color_edit_button_srgb(&mut rule.high_color);
            });
            ui.checkbox(&mut rule.breathe, BREATHE);
            ui.small("读取卡片的显示温度。低于阈值或缺测恢复常色，不触发系统告警。");
        }
    });
}

const ENABLE_LOAD: &str = "启用副屏负载变色";
const BREATHE_LOAD: &str = "高负载时缓慢呼吸";

pub(super) fn show_load(ui: &mut egui::Ui, paint: Paint, card: &mut Card) {
    title(ui, "副屏负载边框", paint);
    section(ui, paint, |ui| {
        let mut enabled = card.load_warning.is_some();
        if ui.checkbox(&mut enabled, ENABLE_LOAD).changed() {
            card.load_warning = enabled.then(LoadWarning::default);
        }
        if let Some(rule) = &mut card.load_warning {
            ui.horizontal(|u| {
                u.label("负载达到");
                u.add(
                    egui::DragValue::new(&mut rule.threshold_percent)
                        .range(LoadWarning::RANGE_PERCENT)
                        .suffix(" %"),
                );
            });
            ui.horizontal(|u| {
                u.label("负载边框颜色");
                u.color_edit_button_srgb(&mut rule.high_color);
            });
            ui.checkbox(&mut rule.breathe, BREATHE_LOAD);
            ui.small("使用本卡显示的 CPU／GPU 负载。高温边框优先；缺测恢复常色。不触发系统告警。");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{App, tests::state};
    use std::sync::{Arc, mpsc};
    use vk_core::config::Metric;

    fn match_shape(shape: &egui::Shape, text: &str) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(t) if t.galley.text() == text => Some(t.pos + t.galley.size() / 2.),
            egui::Shape::Vec(parts) => parts.iter().find_map(|p| match_shape(p, text)),
            _ => None,
        }
    }

    fn swatch_center(shape: &egui::Shape, color: egui::Color32) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Rect(r) if r.fill == color => Some(r.rect.center()),
            egui::Shape::Vec(parts) => parts.iter().find_map(|p| swatch_center(p, color)),
            _ => None,
        }
    }

    #[test]
    fn real_inspector_sets_load_warning_on_only_the_selected_card() {
        use std::cell::Cell;
        let ctx = egui::Context::default();
        let paint = Paint::from(true, 0);
        paint.apply(&ctx, true);
        let (tx, _jobs) = mpsc::sync_channel(2);
        let (_status_tx, rx) = mpsc::sync_channel(1);
        let mut app = App::new(tx, rx, Arc::default(), Default::default(), None);
        let mut status = state("load-warning", 4);
        status.config.cards = vec![Card::metric(Metric::Cpu), Card::metric(Metric::Gpu)];
        app.apply_status(status);
        app.active = 1;
        let time = Cell::new(0.);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(990., 480.));
        let cursor = egui::pos2(855., 230.);
        let draw = |app: &mut App, events| {
            time.set(time.get() + 0.1);
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time.get()),
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let locate = |app: &mut App, label| {
            draw(app, vec![]).shapes.iter().find_map(|shape| {
                match_shape(&shape.shape, label)
                    .filter(|pos| shape.clip_rect.shrink(13.).contains(*pos))
            })
        };
        let reveal = |app: &mut App, label| {
            if let Some(pos) = locate(app, label) {
                return pos;
            }
            for delta in [-100., 100.] {
                for _ in 0..15 {
                    draw(
                        app,
                        vec![
                            egui::Event::PointerMoved(cursor),
                            egui::Event::MouseWheel {
                                unit: egui::MouseWheelUnit::Point,
                                delta: egui::vec2(0., delta),
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                    );
                    // Settle scrolling so the following click targets the drawn control.
                    for _ in 0..3 {
                        draw(app, vec![]);
                    }
                    if let Some(pos) = locate(app, label) {
                        return pos;
                    }
                }
            }
            panic!("real compact inspector cannot reach {label} by scrolling");
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        let click = |app: &mut App, pos| {
            draw(app, vec![egui::Event::PointerMoved(pos), button(pos, true)]);
            draw(app, vec![button(pos, false)]);
        };
        assert_eq!(app.draft.cards[1].load_warning, None);
        assert!(
            locate(&mut app, ENABLE_LOAD).is_none(),
            "the compact inspector must be scrolled first"
        );
        let enable = reveal(&mut app, ENABLE_LOAD);
        click(&mut app, enable);
        assert_eq!(
            app.draft.cards[1].load_warning,
            Some(LoadWarning::default())
        );
        assert_eq!(app.draft.cards[1].temperature_warning, None);
        assert_eq!(app.draft.cards[0].load_warning, None);
        let threshold = reveal(&mut app, "90 %");
        draw(
            &mut app,
            vec![
                egui::Event::PointerMoved(threshold),
                button(threshold, true),
            ],
        );
        let limit = threshold + egui::vec2(75., 0.);
        draw(
            &mut app,
            vec![egui::Event::PointerMoved(threshold + egui::vec2(30., 0.))],
        );
        draw(&mut app, vec![egui::Event::PointerMoved(limit)]);
        draw(&mut app, vec![button(limit, false)]);
        assert_eq!(
            app.draft.cards[1].load_warning.unwrap().threshold_percent,
            100
        );
        let breathe = reveal(&mut app, BREATHE_LOAD);
        click(&mut app, breathe);
        assert!(app.draft.cards[1].load_warning.unwrap().breathe);
        let enable = reveal(&mut app, ENABLE_LOAD);
        click(&mut app, enable);
        assert_eq!(app.draft.cards[1].load_warning, None);

        app.active = 0;
        let enable = reveal(&mut app, ENABLE_LOAD);
        click(&mut app, enable);
        assert_eq!(
            app.draft.cards[0].load_warning,
            Some(LoadWarning::default())
        );
        assert_eq!(app.draft.cards[1].load_warning, None);
    }

    #[test]
    fn real_inspector_edits_only_unlocked_cpu_gpu_card_drafts() {
        let ctx = egui::Context::default();
        let paint = Paint::from(true, 0);
        paint.apply(&ctx, true);
        let (tx, jobs) = mpsc::sync_channel(2);
        let (_, read) = mpsc::sync_channel(1);
        let mut app = App::new(tx, read, Arc::default(), Default::default(), None);
        let mut check = state("warning", 3);
        check.config.cards = vec![Card::metric(Metric::Cpu), Card::metric(Metric::Gpu)];
        app.apply_status(check);
        let draw = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(310., 1200.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| app.inspector_ui(ui, paint));
                },
            )
        };
        let location = |app: &mut App, text| {
            draw(app, vec![]).shapes.iter().find_map(|item| {
                match_shape(&item.shape, text).filter(|p| item.clip_rect.contains(*p))
            })
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        draw(&mut app, vec![]);
        let enable =
            location(&mut app, ENABLE).expect("actual CPU inspector exposes warning switch");
        assert_eq!(app.draft.cards[0].temperature_warning, None);
        assert!(location(&mut app, "高温边框颜色").is_none());
        draw(
            &mut app,
            vec![egui::Event::PointerMoved(enable), button(enable, true)],
        );
        draw(&mut app, vec![button(enable, false)]);
        assert_eq!(
            app.draft.cards[0].temperature_warning,
            Some(TemperatureWarning::default())
        );
        assert!(location(&mut app, "高温边框颜色").is_some());
        let breathe = location(&mut app, BREATHE)
            .expect("real inspector exposes breathing only inside the warning");
        assert!(!app.draft.cards[0].temperature_warning.unwrap().breathe);
        draw(
            &mut app,
            vec![egui::Event::PointerMoved(breathe), button(breathe, true)],
        );
        draw(&mut app, vec![button(breathe, false)]);
        assert!(app.draft.cards[0].temperature_warning.unwrap().breathe);
        let level = location(&mut app, "85 °C").expect("threshold control shows the default");
        draw(
            &mut app,
            vec![egui::Event::PointerMoved(level), button(level, true)],
        );
        let drag = level + egui::vec2(25., 0.);
        draw(&mut app, vec![egui::Event::PointerMoved(drag)]);
        let end = level + egui::vec2(45., 0.);
        draw(&mut app, vec![egui::Event::PointerMoved(end)]);
        draw(&mut app, vec![button(end, false)]);
        assert!(app.draft.cards[0].temperature_warning.unwrap().threshold_c > 85);
        assert_eq!(app.draft.cards[1].temperature_warning, None);

        let original = TemperatureWarning::default().high_color;
        let [r, g, b] = original;
        let swatch = draw(&mut app, vec![])
            .shapes
            .iter()
            .find_map(|item| {
                swatch_center(&item.shape, egui::Color32::from_rgb(r, g, b))
                    .filter(|p| item.clip_rect.contains(*p))
            })
            .expect("the saved high-temperature color is a real clickable swatch");
        draw(
            &mut app,
            vec![egui::Event::PointerMoved(swatch), button(swatch, true)],
        );
        draw(&mut app, vec![button(swatch, false)]);
        let red = location(&mut app, "R 249").expect("the color picker exposes red");
        draw(
            &mut app,
            vec![egui::Event::PointerMoved(red), button(red, true)],
        );
        let dragged = red - egui::vec2(35., 0.);
        draw(&mut app, vec![egui::Event::PointerMoved(dragged)]);
        let end = red - egui::vec2(65., 0.);
        draw(&mut app, vec![egui::Event::PointerMoved(end)]);
        draw(&mut app, vec![button(end, false)]);
        assert!(app.draft.cards[0].temperature_warning.unwrap().high_color[0] < original[0]);
        draw(
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );

        app.active = 1;
        draw(&mut app, vec![]);
        assert!(location(&mut app, ENABLE).is_some());
        app.draft.cards[1].locked = true;
        assert!(location(&mut app, ENABLE).is_none());
        app.draft.cards[1] = Card::metric(Metric::Memory);
        assert!(location(&mut app, ENABLE).is_none());
        app.draft.cards[1] = Card::metric(Metric::Image);
        assert!(location(&mut app, ENABLE).is_none());
        assert!(
            location(&mut app, "数据源").is_none(),
            "PNG keeps its dedicated inspector"
        );

        app.active = 0;
        let enable = location(&mut app, ENABLE).unwrap();
        draw(
            &mut app,
            vec![egui::Event::PointerMoved(enable), button(enable, true)],
        );
        draw(&mut app, vec![button(enable, false)]);
        assert_eq!(app.draft.cards[0].temperature_warning, None);
        assert!(
            jobs.try_recv().is_err(),
            "inspector edits only the editor draft"
        );
    }

    #[test]
    fn source_dropdown_keeps_valid_temperature_rules_in_the_real_draft_and_undo() {
        use crate::ui::Job;
        use std::time::{Duration, Instant};
        use vk_core::ipc::Request;

        fn place(out: &egui::FullOutput, text: &str) -> impl Iterator<Item = egui::Pos2> {
            out.shapes.iter().filter_map(move |item| {
                match_shape(&item.shape, text).filter(|p| item.clip_rect.contains(*p))
            })
        }
        let rule = TemperatureWarning {
            threshold_c: 92,
            high_color: [180, 60, 40],
            breathe: false,
        };
        for (from, to) in [
            (Metric::Cpu, Metric::Memory),
            (Metric::Cpu, Metric::Disk),
            (Metric::Cpu, Metric::Text),
            (Metric::Gpu, Metric::Fan),
            (Metric::Cpu, Metric::Gpu),
            (Metric::Gpu, Metric::Cpu),
        ] {
            let ctx = egui::Context::default();
            let (tx, jobs) = mpsc::sync_channel(4);
            let (_, read) = mpsc::sync_channel(1);
            let mut app = App::new(tx, read, Arc::default(), Default::default(), None);
            let mut base = state("warning", 3);
            base.config.cards = vec![Card {
                temperature_warning: Some(rule),
                ..Card::metric(from)
            }];
            app.apply_status(base);
            let draw = |app: &mut App, events| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1550., 1150.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| app.draw_workspace(ctx),
                )
            };
            let click = |app: &mut App, pos| {
                let button = |pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                draw(app, vec![egui::Event::PointerMoved(pos), button(true)]);
                draw(app, vec![button(false)])
            };
            draw(&mut app, vec![]);
            let frame = draw(&mut app, vec![]);
            let label = place(&frame, "数据源").next().expect("source label");
            let combo = place(&frame, from.label())
                .find(|p| p.x > label.x && (p.y - label.y).abs() < 12.)
                .expect("actual selected source combo");
            click(&mut app, combo);
            assert!(egui::Popup::is_any_open(&ctx));
            let popup = draw(&mut app, vec![]);
            let item = place(&popup, to.label())
                .find(|p| p.x > label.x)
                .expect("source option in the real popup");
            let switched = click(&mut app, item);
            let expected = to.supports_temperature_warning().then_some(rule);
            assert_eq!(app.draft.cards[0].metric, to);
            assert_eq!(app.draft.cards[0].temperature_warning, expected);
            assert_eq!(
                place(&switched, ENABLE).next().is_some(),
                expected.is_some(),
                "the very frame that changes the source must use the new metric"
            );
            assert!(app.draft.validate().is_ok());
            assert!(app.history.available(false));
            if !app.inflight {
                app.pending_since = Some(Instant::now() - Duration::from_millis(100));
                app.poll(&ctx);
            }
            let config = jobs
                .try_iter()
                .find_map(|job| match job {
                    Job::DraftUpdate(Request::Update {
                        base: 3, config, ..
                    }) => Some(config),
                    _ => None,
                })
                .expect("valid source change should enter the normal DraftUpdate queue");
            assert_eq!(*config, app.draft);
            let mut accepted = app.state.clone().unwrap();
            accepted.revision = 4;
            accepted.config = *config;
            app.apply_draft_result(Ok(Box::new(accepted)));

            let frame = draw(&mut app, vec![]);
            let undo = place(&frame, "撤销")
                .next()
                .expect("workspace undo control");
            click(&mut app, undo);
            assert_eq!(app.draft.cards[0].metric, from);
            assert_eq!(app.draft.cards[0].temperature_warning, Some(rule));
            assert!(!app.history.available(false), "one edit, one undo step");
        }
    }
}
