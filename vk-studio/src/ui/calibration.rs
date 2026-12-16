use eframe::egui;
use vk_core::calibration::{Calibrations, Channel, Linear};

pub(super) fn settings(ui: &mut egui::Ui, values: &mut Calibrations) {
    egui::CollapsingHeader::new("传感器校准").show(ui, |ui| controls(ui, values));
}

fn controls(ui: &mut egui::Ui, values: &mut Calibrations) {
    ui.small("显示值 = k × 原始值 + b。默认 k=1、b=0。保留三位小数，显示结果按原单位取整。");
    ui.small("用于副屏和归一化读数；不改原始项或安全温度告警。缺失或无法表示的结果显示 --。");
    for channel in Channel::ALL {
        let current = values.get(&channel).copied().unwrap_or_default();
        let (mut k, mut b) = current.coefficients();
        let (name, unit) = match channel {
            Channel::CpuTemp => ("CPU 温度", " °C"),
            Channel::CpuWatts => ("CPU 功耗", " W"),
            Channel::GpuTemp => ("GPU 温度", " °C"),
            Channel::GpuWatts => ("GPU 功耗", " W"),
        };
        ui.push_id(channel, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(name);
                let k_edit = ui.add(control(&mut k).prefix("k="));
                let b_edit = ui.add(control(&mut b).prefix("b=").suffix(unit));
                let reset = ui.add_enabled(current != Linear::default(), egui::Button::new("重置"));
                if reset.clicked() {
                    values.remove(&channel);
                } else if (k_edit.changed() || b_edit.changed())
                    && let Some(value) = Linear::from_coefficients(k, b)
                {
                    if value == Linear::default() {
                        values.remove(&channel);
                    } else {
                        values.insert(channel, value);
                    }
                }
            });
        });
    }
}

fn control(value: &mut f64) -> egui::DragValue<'_> {
    egui::DragValue::new(value)
        .speed(0.01)
        .fixed_decimals(3)
        .range(f64::from(i32::MIN) / 1000. ..=f64::from(i32::MAX) / 1000.)
        .custom_parser(|text| text.trim().parse::<f64>().ok().filter(|x| x.is_finite()))
        .update_while_editing(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widget_edits_and_resets_only_the_selected_channel() {
        let mut values = Calibrations::from([
            (
                Channel::CpuTemp,
                Linear::from_coefficients(1.5, -1.5).unwrap(),
            ),
            (
                Channel::GpuTemp,
                Linear::from_coefficients(1., -5.).unwrap(),
            ),
        ]);
        let ctx = egui::Context::default();
        let frame = |values: &mut Calibrations, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(600., 340.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| controls(ui, values));
                },
            )
        };
        let location = |values: &mut Calibrations, expected| {
            frame(values, vec![])
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == expected => {
                        let p = t.pos + t.galley.size() / 2.;
                        s.clip_rect.contains(p).then_some(p)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {expected}"))
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut values, vec![]);
        let gain = location(&mut values, "k=1.500");
        frame(&mut values, vec![egui::Event::PointerMoved(gain)]);
        frame(&mut values, vec![button(gain, true)]);
        let moved = gain + egui::vec2(24., 0.);
        frame(&mut values, vec![egui::Event::PointerMoved(moved)]);
        let end = gain + egui::vec2(60., 0.);
        frame(&mut values, vec![egui::Event::PointerMoved(end)]);
        frame(&mut values, vec![button(end, false)]);
        assert!(values[&Channel::CpuTemp].k_milli > 1500);
        assert_eq!(values[&Channel::CpuTemp].b_milli, -1500);
        let reset = location(&mut values, "重置");
        frame(
            &mut values,
            vec![egui::Event::PointerMoved(reset), button(reset, true)],
        );
        frame(&mut values, vec![button(reset, false)]);
        assert!(!values.contains_key(&Channel::CpuTemp));
        assert_eq!(values[&Channel::GpuTemp].coefficients(), (1., -5.));
    }
}
