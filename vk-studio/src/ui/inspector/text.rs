use eframe::egui;
use vk_core::{
    config::{
        Card, TEXT_TEMPLATE_LIMIT, TemperatureInput, TemperaturePair, TemperaturePairOperation,
        TextSum, is_template_char,
    },
    monitor::{Reading, template},
};

pub(super) fn edit(
    ui: &mut egui::Ui,
    card: &mut Card,
    reading: Option<&Reading>,
    role_fans: template::RoleFans<'_>,
) {
    let text = &mut card.text_template;
    if ui
        .add(
            egui::TextEdit::singleline(text)
                .desired_width(ui.available_width())
                .char_limit(TEXT_TEMPLATE_LIMIT)
                .hint_text("CPU #{cpu_pct}%"),
        )
        .changed()
    {
        text.retain(is_template_char);
    }
    append_picker(ui, text, "text_fields", "追加指标", template::fields());
    append_picker(
        ui,
        text,
        "role_fan_fields",
        "追加风扇指标",
        template::role_fan_fields(),
    );
    ui.small(format!(
        "单行最多 {TEXT_TEMPLATE_LIMIT} 字，单位自行输入。未知或缺测显示 --。"
    ));
    ui.small("已在设备页授权的本地 JSON 键可写为 #{ext.load}；值只在后台实时画面中显示。");
    ui.small("本机单值用 #{cli.value}；成对推送用 #{cli.a} 和 #{cli.b}，需在设备页单独允许。数值仅在后台实时画面中显示。");
    ui.checkbox(&mut card.text_tabular_digits, "纯数值等宽")
        .on_hover_text(
            "只对整行 ASCII 0–9（可带 +、- 和小数点）固定同位数的间距；带单位或其他文字保留原排版。",
        );
    ui.checkbox(&mut card.text_tabular_units, "带单位数值等宽")
        .on_hover_text("对明确分隔的 ASCII 数值与常见单位（如 48°C、31 W、12.5 KiB/s）固定数字格宽。中日文短标签可紧贴一个半角数值（可带正负号和小数，如 温度-3.5°C），或一个无符号全角整数（如 パワー３１ W）。保留整行字形；混用两种数字、缺字或混合方向时沿用普通排版。");
    ui.label("组合指标");
    egui::ComboBox::from_id_salt("text_sum")
        .selected_text(card.text_sum.map_or("不使用组合指标", TextSum::label))
        .width(ui.available_width())
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut card.text_sum, None, "不使用组合指标");
            for choice in TextSum::ALL {
                ui.selectable_value(&mut card.text_sum, Some(choice), choice.label());
            }
            let temperature = TextSum::Temperature(TemperaturePair::default());
            let selected = matches!(card.text_sum, Some(TextSum::Temperature(_)));
            if ui.selectable_label(selected, temperature.label()).clicked() && !selected {
                card.text_sum = Some(temperature);
            }
        });
    if let Some(TextSum::Temperature(pair)) = &mut card.text_sum {
        temperature_pair(ui, pair);
    }
    if let Some(choice) = card.text_sum {
        let token = format!("#{{{}}}", template::SUM_KEY);
        let result = if matches!(choice, TextSum::Temperature(_)) {
            "结果"
        } else {
            "合计"
        };
        ui.small(format!(
            "用 {token} 显示{result}，单位为 {}。两路缺一显示 --。",
            choice.unit()
        ));
        if ui
            .add_enabled(
                text.chars().count() + token.len() <= TEXT_TEMPLATE_LIMIT,
                egui::Button::new("追加组合占位"),
            )
            .on_disabled_hover_text("剩余字符不足")
            .clicked()
        {
            text.push_str(&token);
        }
    }
    if let Some(r) = reading {
        ui.add(
            egui::Label::new(format!(
                "预览：{}",
                template::expand_card_with_fans(card, r, role_fans)
            ))
            .wrap(),
        );
    } else if template::uses_role_fans(&card.text_template) {
        ui.add(
            egui::Label::new(format!(
                "预览：{}",
                template::expand_card(card, &Reading::default())
            ))
            .wrap(),
        );
    }
}

fn temperature_pair(ui: &mut egui::Ui, pair: &mut TemperaturePair) {
    for (label, first) in [("第一路", true), ("第二路", false)] {
        let current = if first {
            pair.first
        } else {
            pair.first.other()
        };
        egui::ComboBox::from_id_salt(label)
            .selected_text(format!("{label}：{}", current.label()))
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                for input in TemperatureInput::ALL {
                    if ui
                        .selectable_label(current == input, input.label())
                        .clicked()
                    {
                        pair.first = if first { input } else { input.other() };
                    }
                }
            });
    }
    egui::ComboBox::from_id_salt("temperature_operation")
        .selected_text(pair.operation.label())
        .width(ui.available_width())
        .show_ui(ui, |ui| {
            for operation in TemperaturePairOperation::ALL {
                ui.selectable_value(&mut pair.operation, operation, operation.label());
            }
        });
    ui.small("两路各选一项，修改一侧会对调顺序。按当前显示温度计算。");
}

fn append_picker(
    ui: &mut egui::Ui,
    text: &mut String,
    id: &str,
    title: &str,
    fields: impl Iterator<Item = (&'static str, &'static str)>,
) {
    let used = text.chars().count();
    egui::ComboBox::from_id_salt(id)
        .selected_text(title)
        .width(ui.available_width())
        .show_ui(ui, |ui| {
            for (key, label) in fields {
                let token = format!("#{{{key}}}");
                let button = ui.add_enabled(
                    used + token.chars().count() <= TEXT_TEMPLATE_LIMIT,
                    egui::Button::selectable(false, label),
                );
                let button = if key == template::CPU_GPU_WATTS_KEY {
                    button.on_hover_text(format!(
                        "{token}\n只加总 CPU 和 GPU 的当前显示功耗，不含其他部件，不是插座实测。"
                    ))
                } else if key == template::CPU_GPU_MAX_TEMP_KEY {
                    button.on_hover_text(format!(
                        "{token}\n取 CPU 和 GPU 当前显示温度中较高的一项，单位 °C；两路缺一显示 --，不用于温度警告。"
                    ))
                } else if key == template::CPU_GPU_MAX_LOAD_KEY {
                    button.on_hover_text(format!(
                        "{token}\n取 CPU 和 GPU 当前负载中较高的一项，单位 %；两路缺一显示 --，不是历史峰值。"
                    ))
                } else if key == template::VRAM_FREE_KEY {
                    button.on_hover_text(format!(
                        "{token}\n同一 GPU 当前采样的总显存减已用显存；不是可分配预算。"
                    ))
                } else if template::is_role_fan_field(key) {
                    button.on_hover_text(format!(
                        "{token}\n读取当前画布明确分配的风扇角色。没有绑定、读数缺失或绑定冲突时显示 --。"
                    ))
                } else {
                    button.on_hover_text(&token)
                };
                if button.on_disabled_hover_text("剩余字符不足").clicked() {
                    text.push_str(&token);
                    ui.close();
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::super::{App, Arc, Metric, Paint, PathBuf, mpsc};
    use super::*;

    fn find(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos + t.galley.size() / 2.),
            egui::Shape::Vec(parts) => parts.iter().find_map(|s| find(s, label)),
            _ => None,
        }
    }

    #[test]
    fn text_inspector_edits_and_appends_a_real_field_to_the_draft_only() {
        let ctx = egui::Context::default();
        let paint = Paint::from(true, 0);
        paint.apply(&ctx, true);
        let (tx, jobs) = mpsc::sync_channel(2);
        let (_, read) = mpsc::sync_channel(1);
        let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
        let mut state = super::super::super::tests::state("text-panel", 1);
        state.config.cards = vec![Card {
            text_template: "initial".into(),
            ..Card::metric(Metric::Text)
        }];
        state.reading.cpu_pct = Some(12);
        state.reading.gpu_pct = Some(76);
        state.reading.cpu_temp = Some(51);
        state.reading.gpu_temp = Some(69);
        state.reading.cpu_watts = Some(47);
        state.reading.gpu_watts = Some(137);
        state.reading.system_watts = Some(298);
        app.apply_status(state);
        let frame = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(280., 920.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| app.inspector_ui(ui, paint));
                },
            )
        };
        let locate = |app: &mut App, label: &str| {
            frame(app, vec![])
                .shapes
                .iter()
                .find_map(|s| find(&s.shape, label).filter(|pos| s.clip_rect.contains(*pos)))
        };
        let click = |app: &mut App, label: &str| {
            let pos = locate(app, label).unwrap_or_else(|| panic!("missing {label}"));
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(app, vec![egui::Event::PointerMoved(pos), button(true)]);
            frame(app, vec![button(false)]);
        };
        frame(&mut app, vec![]);
        click(&mut app, "initial");
        let select_all = || egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        frame(
            &mut app,
            vec![
                select_all(),
                egui::Event::Paste("中\u{2028}かな\u{2029}한\tA\u{85} e\u{301}".into()),
            ],
        );
        assert_eq!(app.draft.cards[0].text_template, "中かな한A e\u{301}");
        assert!(app.draft.validate().is_ok());
        frame(
            &mut app,
            vec![select_all(), egui::Event::Text("CPU #{cpu_pct}% / ".into())],
        );
        click(&mut app, "追加指标");
        click(&mut app, "CPU 温度 (°C)");
        assert_eq!(
            app.draft.cards[0].text_template,
            "CPU #{cpu_pct}% / #{cpu_temp}"
        );
        assert!(locate(&mut app, "预览：CPU 12% / 51").is_some());
        click(&mut app, "CPU #{cpu_pct}% / #{cpu_temp}");
        frame(
            &mut app,
            vec![select_all(), egui::Event::Text("估算 ".into())],
        );
        click(&mut app, "追加指标");
        click(&mut app, "CPU + GPU 功耗估算 (W)");
        assert_eq!(app.draft.cards[0].text_template, "估算 #{cpu_gpu_watts}");
        assert!(locate(&mut app, "预览：估算 184").is_some());

        click(&mut app, "估算 #{cpu_gpu_watts}");
        frame(
            &mut app,
            vec![select_all(), egui::Event::Text("较高 ".into())],
        );
        click(&mut app, "追加指标");
        click(&mut app, "CPU / GPU 最高温 (°C)");
        assert_eq!(app.draft.cards[0].text_template, "较高 #{cpu_gpu_max_temp}");
        assert!(locate(&mut app, "预览：较高 69").is_some());
        app.state.as_mut().unwrap().reading.gpu_temp = None;
        assert!(locate(&mut app, "预览：较高 --").is_some());
        let state = app.state.as_mut().unwrap();
        state.reading.gpu_temp = Some(69);
        state.sample_stale = true;
        assert!(locate(&mut app, "预览：较高 69").is_none());
        app.state.as_mut().unwrap().sample_stale = false;
        click(&mut app, "较高 #{cpu_gpu_max_temp}");
        frame(
            &mut app,
            vec![select_all(), egui::Event::Text("负载 ".into())],
        );
        click(&mut app, "追加指标");
        click(&mut app, "CPU / GPU 较高负载 (%)");
        assert_eq!(app.draft.cards[0].text_template, "负载 #{cpu_gpu_max_load}");
        assert!(locate(&mut app, "预览：负载 76").is_some());
        let reading = &mut app.state.as_mut().unwrap().reading;
        reading.cpu_pct = Some(0);
        reading.gpu_pct = Some(0);
        assert!(locate(&mut app, "预览：负载 0").is_some());
        app.state.as_mut().unwrap().reading.gpu_pct = None;
        assert!(locate(&mut app, "预览：负载 --").is_some());
        click(&mut app, "负载 #{cpu_gpu_max_load}");
        let template = "温度#{gpu_temp}°C，正常";
        frame(
            &mut app,
            vec![select_all(), egui::Event::Paste(template.into())],
        );
        assert!(locate(&mut app, "预览：温度69°C，正常").is_some());
        assert!(!app.draft.cards[0].text_tabular_units);
        click(&mut app, "带单位数值等宽");
        let card = &app.draft.cards[0];
        assert_eq!(card.text_template, template);
        assert!(card.text_tabular_units);
        assert!(!card.text_tabular_digits);
        assert!(locate(&mut app, "预览：温度69°C，正常").is_some());
        click(&mut app, template);
        frame(
            &mut app,
            vec![select_all(), egui::Event::Paste("パワー３１ W。".into())],
        );
        assert_eq!(app.draft.cards[0].text_template, "パワー３１ W。");
        assert!(app.draft.cards[0].text_tabular_units);
        assert!(locate(&mut app, "预览：パワー３１ W。").is_some());
        click(&mut app, "パワー３１ W。");
        frame(
            &mut app,
            vec![select_all(), egui::Event::Paste("温度-3.5°C".into())],
        );
        assert!(app.draft.cards[0].text_tabular_units);
        assert!(locate(&mut app, "预览：温度-3.5°C").is_some());
        use vk_core::{
            config::{FanRole, Instrument},
            monitor::FanReading,
        };
        for (role, id, rpm, duty_pct) in [
            (FanRole::Cpu, "selected-cpu", Some(0), Some(0)),
            (FanRole::Gpu, "selected-gpu", Some(1234), None),
        ] {
            app.draft.cards.push(Card {
                instrument: Some(Instrument {
                    fan_role: Some(role),
                    fan_id: Some(id.into()),
                    ..Default::default()
                }),
                ..Card::metric(Metric::Fan)
            });
            app.state.as_mut().unwrap().reading.fans.push(FanReading {
                id: id.into(),
                rpm,
                duty_pct,
                ..Default::default()
            });
        }
        click(&mut app, "温度-3.5°C");
        frame(
            &mut app,
            vec![select_all(), egui::Event::Paste("RPM ".into())],
        );
        let append_fan = |app: &mut App, label: &str| {
            click(app, "追加风扇指标");
            click(app, label);
        };
        append_fan(&mut app, "CPU 风扇 (RPM)");
        append_fan(&mut app, "GPU 风扇 (RPM)");
        assert_eq!(
            app.draft.cards[0].text_template,
            "RPM #{cpu_fan_rpm}#{gpu_fan_rpm}"
        );
        assert!(locate(&mut app, "预览：RPM 01234").is_some());
        append_fan(&mut app, "CPU 风扇 PWM (%)");
        append_fan(&mut app, "GPU 风扇 PWM (%)");
        assert!(locate(&mut app, "预览：RPM 012340--").is_some());
        app.state.as_mut().unwrap().sample_stale = true;
        assert!(locate(&mut app, "预览：RPM --------").is_some());
        assert!(app.draft.validate().is_ok());
        assert!(jobs.try_recv().is_err());
        app.draft.cards[0].locked = true;
        assert!(locate(&mut app, "追加指标").is_none());
    }

    #[test]
    fn vram_free_picker_scrolls_in_compact_workspace_and_undoes_insertion() {
        let ctx = egui::Context::default();
        Paint::from(true, 0).apply(&ctx, true);
        let (tx, _jobs) = mpsc::sync_channel(8);
        let (_backend, read) = mpsc::sync_channel(1);
        let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
        let mut state = super::super::super::tests::state("vram-free", 1);
        state.config.cards = vec![Card {
            text_template: "显存 ".into(),
            ..Card::metric(Metric::Text)
        }];
        state.reading.vram_total = Some(12 << 30);
        state.reading.vram_used = Some(4 << 30);
        app.apply_status(state);
        let time = std::cell::Cell::new(0.);
        let draw = |app: &mut App, events| {
            time.set(time.get() + 0.1);
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(820., 480.),
                    )),
                    time: Some(time.get()),
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let locate = |output: &egui::FullOutput, label: &str| {
            output.shapes.iter().find_map(|shape| {
                find(&shape.shape, label).filter(|pos| shape.clip_rect.contains(*pos))
            })
        };
        let click = |app: &mut App, pos| {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            draw(app, vec![egui::Event::PointerMoved(pos), button(true)]);
            draw(app, vec![button(false)]);
            draw(app, vec![])
        };
        let scroll = |app: &mut App, pos, delta| {
            draw(
                app,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0., delta),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            for _ in 0..3 {
                draw(app, vec![]);
            }
            draw(app, vec![])
        };
        let reveal = |app: &mut App, label| {
            let mut output = draw(app, vec![]);
            for delta in [-65., 65.] {
                for _ in 0..16 {
                    if let Some(pos) = locate(&output, label) {
                        return pos;
                    }
                    output = scroll(app, egui::pos2(525., 310.), delta);
                }
            }
            panic!("compact inspector could not scroll to {label}");
        };
        let menu = reveal(&mut app, "追加指标");
        let mut opened = click(&mut app, menu);
        let wheel_at = locate(&opened, "CPU 负载 (%)").expect("existing top item stays reachable");
        let new_label = "GPU 未用显存 (GiB)";
        assert!(locate(&opened, new_label).is_none());
        for _ in 0..14 {
            if locate(&opened, new_label).is_some() {
                break;
            }
            opened = scroll(&mut app, wheel_at, -72.);
        }
        let option = locate(&opened, new_label).expect("new metric is reachable by wheel");
        click(&mut app, option);
        assert_eq!(app.draft.cards[0].text_template, "显存 #{vram_free_gib}");
        reveal(&mut app, "预览：显存 8.0");
        draw(
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
        );
        assert_eq!(app.draft.cards[0].text_template, "显存 ");
        assert!(app.draft.validate().is_ok());
    }

    #[test]
    fn temperature_pair_workspace_selects_both_inputs_and_undoes_the_last_change() {
        exercise_temperature_workspace(false);
    }

    #[test]
    fn temperature_pair_compact_workspace_reaches_both_inputs_and_operation_by_scrolling() {
        exercise_temperature_workspace(true);
    }

    fn exercise_temperature_workspace(compact: bool) {
        use std::cell::Cell;

        let ctx = egui::Context::default();
        Paint::from(true, 0).apply(&ctx, true);
        let (tx, _jobs) = mpsc::sync_channel(8);
        let (_backend, read) = mpsc::sync_channel(1);
        let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
        let mut state = super::super::super::tests::state("temperature-pair", 4);
        state.config.cards = vec![Card {
            text_template: "结果 ".into(),
            ..Card::metric(Metric::Text)
        }];
        state.reading.cpu_temp = Some(40);
        state.reading.gpu_temp = Some(61);
        app.apply_status(state);
        let size = if compact {
            egui::vec2(820., 480.)
        } else {
            egui::vec2(1340., 1120.)
        };
        let time = Cell::new(0.);
        let wheels = Cell::new(0);
        let frame = |app: &mut App, events| {
            time.set(time.get() + 0.1);
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    time: Some(time.get()),
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let locate = |app: &mut App, label: &str| {
            frame(app, vec![])
                .shapes
                .iter()
                .filter_map(|s| find(&s.shape, label).filter(|pos| s.clip_rect.contains(*pos)))
                .filter(|pos| compact || pos.x > 990.)
                .max_by(|a, b| a.y.total_cmp(&b.y))
        };
        let reveal = |app: &mut App, label: &str| {
            if let Some(pos) = locate(app, label) {
                return pos;
            }
            assert!(compact, "missing {label} in the desktop inspector");
            for delta in [-90., 90.] {
                for _ in 0..16 {
                    wheels.set(wheels.get() + 1);
                    frame(
                        app,
                        vec![
                            egui::Event::PointerMoved(egui::pos2(525., 310.)),
                            egui::Event::MouseWheel {
                                unit: egui::MouseWheelUnit::Point,
                                delta: egui::vec2(0., delta),
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                    );
                    for _ in 0..3 {
                        frame(app, vec![]);
                    }
                    if let Some(pos) = locate(app, label) {
                        return pos;
                    }
                }
            }
            panic!("compact workspace could not scroll to {label}");
        };
        let click = |app: &mut App, label: &str| {
            let pos = reveal(app, label);
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(app, vec![egui::Event::PointerMoved(pos), button(true)]);
            frame(app, vec![button(false)]);
        };
        click(&mut app, "不使用组合指标");
        click(&mut app, "自选 CPU / GPU 温度 (°C)");
        let initial_wheels = wheels.get();
        click(&mut app, "追加组合占位");
        assert_eq!(app.draft.cards[0].text_template, "结果 #{sum}");
        reveal(&mut app, "预览：结果 -21");
        click(&mut app, "第一路：CPU 温度");
        click(&mut app, "GPU 温度");
        reveal(&mut app, "第二路：CPU 温度");
        reveal(&mut app, "预览：结果 21");
        click(&mut app, "第二路：CPU 温度");
        click(&mut app, "GPU 温度");
        let before_operation = app.draft.cards[0].clone();
        reveal(&mut app, "第一路：CPU 温度");
        reveal(&mut app, "预览：结果 -21");
        click(&mut app, "第一路减第二路");
        click(&mut app, "取较低值");
        reveal(&mut app, "预览：结果 40");
        frame(
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
        );
        assert_eq!(app.draft.cards[0], before_operation);
        reveal(&mut app, "预览：结果 -21");
        assert!(app.draft.validate().is_ok());
        if compact {
            assert!(
                wheels.get() > initial_wheels,
                "the temperature controls must be exercised after real scrolling"
            );
        }
    }

    #[test]
    fn configured_sum_is_discoverable_in_workspace_and_keeps_real_draft_updates_valid() {
        use super::super::super::{Job, Output, Request};
        use std::time::{Duration, Instant};

        let ctx = egui::Context::default();
        Paint::from(true, 0).apply(&ctx, true);
        let (tx, jobs) = mpsc::sync_channel(8);
        let (backend, read) = mpsc::sync_channel(1);
        let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
        let mut state = super::super::super::tests::state("text-sum", 4);
        state.config.cards = vec![Card {
            text_template: "合计 ".into(),
            ..Card::metric(Metric::Text)
        }];
        state.reading.up = Some(1536);
        state.reading.down = Some(512);
        state.reading.disk_read_bps = Some(0.);
        app.apply_status(state);
        let frame = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1340., 1120.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let locate = |app: &mut App, label: &str| {
            frame(app, vec![])
                .shapes
                .iter()
                .filter_map(|s| find(&s.shape, label).filter(|pos| s.clip_rect.contains(*pos)))
                .filter(|pos| pos.x > 990.)
                .max_by(|a, b| a.y.total_cmp(&b.y))
        };
        let click = |app: &mut App, label: &str| {
            let pos = locate(app, label).unwrap_or_else(|| panic!("missing {label}"));
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(app, vec![egui::Event::PointerMoved(pos), button(true)]);
            frame(app, vec![button(false)]);
        };
        let flush = |app: &mut App| {
            if let Some(since) = &mut app.pending_since {
                *since = Instant::now() - Duration::from_millis(100);
            }
            frame(app, vec![]);
        };
        let next_update = || {
            jobs.try_iter().find_map(|job| match job {
                Job::DraftUpdate(Request::Update {
                    instance,
                    base,
                    config,
                    ..
                }) => Some((instance, base, config)),
                _ => None,
            })
        };
        frame(&mut app, vec![]);
        assert!(locate(&mut app, "追加组合占位").is_none());
        click(&mut app, "不使用组合指标");
        click(&mut app, TextSum::NetworkTraffic.label());
        click(&mut app, "追加组合占位");
        assert_eq!(app.draft.cards[0].text_template, "合计 #{sum}");
        assert!(locate(&mut app, "预览：合计 2.0").is_some());
        // A slow frame can already submit a draft here. Exercise that order on
        // every host, and hold its real draft receipt until the later edits.
        flush(&mut app);
        let (instance, base, earlier) = next_update().expect("earlier editor draft update");
        assert_eq!((instance.as_str(), base), ("text-sum", 4));
        assert!(!earlier.cards[0].text_tabular_digits);
        assert!(earlier.validate().is_ok());
        click(&mut app, TextSum::NetworkTraffic.label());
        click(&mut app, TextSum::DiskThroughput.label());
        assert!(
            locate(&mut app, "预览：合计 --").is_some(),
            "disk write is missing"
        );
        click(&mut app, TextSum::DiskThroughput.label());
        click(&mut app, "不使用组合指标");
        assert!(locate(&mut app, "预览：合计 --").is_some());
        assert!(!app.draft.to_toml().unwrap().contains("text_sum"));

        assert!(!app.draft.cards[0].text_tabular_digits);
        click(&mut app, "纯数值等宽");
        assert!(app.draft.cards[0].text_tabular_digits);
        frame(
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
        );
        assert!(!app.draft.cards[0].text_tabular_digits);
        click(&mut app, "纯数值等宽");
        assert!(app.draft.cards[0].text_tabular_digits);
        assert!(!app.draft.cards[0].text_tabular_units);
        click(&mut app, "带单位数值等宽");
        assert!(app.draft.cards[0].text_tabular_units);
        assert!(app.draft.cards[0].text_tabular_digits);
        click(&mut app, "不使用组合指标");
        click(&mut app, TextSum::NetworkTraffic.label());
        let text_card = app.draft.cards[0].clone();
        click(&mut app, Metric::Text.label());
        click(&mut app, Metric::Cpu.label());
        assert_eq!(app.draft.cards[0].metric, Metric::Cpu);
        assert!(app.draft.cards[0].text_sum.is_none());
        assert!(!app.draft.cards[0].text_tabular_digits);
        assert!(!app.draft.cards[0].text_tabular_units);
        assert!(app.draft.validate().is_ok());
        frame(
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
        );
        assert_eq!(app.draft.cards[0], text_card);
        let expected_draft = app.draft.clone();
        assert!(app.inflight && app.pending_since.is_some());
        assert!(
            next_update().is_none(),
            "only one editor update may be in flight"
        );
        let mut receipt = app.state.as_ref().unwrap().clone();
        receipt.revision = 5;
        receipt.config = *earlier;
        backend
            .try_send(Output::DraftResult(Ok(Box::new(receipt))))
            .ok()
            .unwrap();
        flush(&mut app);
        let (instance, base, saved) = next_update().expect("updated draft after the receipt");
        assert_eq!((instance.as_str(), base), ("text-sum", 5));
        assert_eq!(saved.cards[0], text_card);
        assert_eq!(*saved, expected_draft);
        assert!(saved.validate().is_ok());
    }
}
