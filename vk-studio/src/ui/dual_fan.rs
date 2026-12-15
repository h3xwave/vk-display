//! A read-only two-source binding form for the dual-fan layout.
use super::{App, Inspector, Paint, State, View, workspace};
use eframe::egui;
use std::hash::Hash;
use vk_core::{
    config::{Card, CardPlacement, FanRole, Instrument, InstrumentShape, Metric, Preset},
    monitor::{FanReading, Reading},
};

#[cfg(test)]
mod tests;

const TITLE: &str = "CPU＋GPU 双风扇预设";
const ROLES: [FanRole; 2] = [FanRole::Cpu, FanRole::Gpu];

#[derive(Default)]
pub(super) struct Selection([Option<String>; 2]);

fn live_status(online: bool, state: Option<&State>) -> Result<&State, &'static str> {
    let Some(state) = state.filter(|_| online) else {
        return Err("等待后台连接和风扇采样。");
    };
    if state.demo {
        return Err("样例模式没有本机风扇。请切换到本机数据。");
    }
    if state.sample_stale {
        return Err("风扇采样已过期，等待新数据。");
    }
    Ok(state)
}

fn choices(reading: &Reading) -> Vec<&FanReading> {
    let mut channels: Vec<_> = reading
        .fans
        .iter()
        .filter(|fan| {
            fan.rpm.is_some()
                && reading
                    .selected_fan(Some(&fan.id))
                    .is_some_and(|selected| std::ptr::eq(selected, *fan))
        })
        .collect();
    channels.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    channels
}

impl Selection {
    fn resolve<'a>(&self, choices: &[&'a FanReading]) -> Result<[&'a FanReading; 2], &'static str> {
        if choices.len() < 2 {
            return Err("需要两路不同且有 RPM 的风扇通道；本机当前不足两路。");
        }
        let [Some(cpu), Some(gpu)] = self.0.each_ref() else {
            return Err("请分别选择 CPU 和 GPU 的风扇通道。");
        };
        if cpu == gpu {
            return Err("CPU 和 GPU 不能使用同一路风扇通道。");
        }
        let find = |id: &str| choices.iter().copied().find(|fan| fan.id == id);
        match (find(cpu), find(gpu)) {
            (Some(cpu), Some(gpu)) => Ok([cpu, gpu]),
            _ => Err("已选通道不可用，请重新选择。"),
        }
    }
}

fn preset([cpu, gpu]: [&FanReading; 2]) -> Preset {
    let dial = |source: &FanReading, role, x, accent| Card {
        instrument: Some(Instrument {
            shape: InstrumentShape::Dial,
            fan_id: Some(source.id.clone()),
            fan_role: Some(role),
            ..Instrument::default()
        }),
        accent,
        placement: Some(CardPlacement {
            x,
            y: 33,
            width: 450,
            height: 296,
        }),
        ..Card::metric(Metric::Fan)
    };
    Preset {
        name: TITLE.into(),
        cards: vec![
            dial(cpu, FanRole::Cpu, 24, [110, 183, 254, 255]),
            dial(gpu, FanRole::Gpu, 486, [0, 212, 178, 255]),
        ],
        visual: None,
    }
}

pub(super) fn fan_name(fan: &FanReading) -> &str {
    let name = fan.label.trim();
    if name.is_empty() { &fan.id } else { name }
}

fn option_text(fan: &FanReading) -> String {
    let name = fan_name(fan);
    if name == fan.id {
        name.to_owned()
    } else {
        format!("{name}\n{}", fan.id)
    }
}

pub(super) fn fan_id_label(ui: &mut egui::Ui, id: &str) {
    ui.add(
        egui::Label::new(egui::RichText::new(id).monospace().small())
            .wrap()
            .selectable(true),
    )
    .on_hover_text("通道 ID，可选中复制。");
}

fn stable_button(
    ui: &mut egui::Ui,
    key: impl Hash,
    text: &str,
    enabled: bool,
    row_selected: Option<bool>,
) -> egui::Response {
    ui.add_enabled_ui(enabled, |u| {
        let mut button = egui::AtomLayout::new(text)
            .id(u.make_persistent_id(key))
            .sense(egui::Sense::click())
            .wrap_mode(egui::TextWrapMode::Wrap)
            .min_size(egui::vec2(
                if row_selected.is_some() {
                    u.available_width()
                } else {
                    0.
                },
                u.spacing().interact_size.y,
            ))
            .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(7, 4)))
            .allocate(u);
        let visuals = u
            .style()
            .interact_selectable(&button.response, row_selected.unwrap_or(false));
        button.fallback_text_color = visuals.text_color();
        button.frame = button
            .frame
            .fill(visuals.weak_bg_fill)
            .stroke(visuals.bg_stroke)
            .corner_radius(visuals.corner_radius);
        let response = button.paint(u).response;
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, text));
        response
    })
    .inner
}

// egui attributes release to the widget under the pointer in the previous frame.
// A disappearing row may move its neighbor between frames. Test the current rect too.
fn activated(response: &egui::Response) -> bool {
    response.clicked()
        && (!response.clicked_by(egui::PointerButton::Primary)
            || response
                .interact_pointer_pos()
                .is_some_and(|pos| response.interact_rect.contains(pos)))
}

pub(super) fn fan_channel_option(
    ui: &mut egui::Ui,
    instance: &str,
    fan: &FanReading,
    selected: bool,
    enabled: bool,
) -> bool {
    let text = option_text(fan);
    let response = stable_button(
        ui,
        ("identified-fan-channel", instance, &fan.id),
        &text,
        enabled,
        Some(selected),
    )
    .on_hover_text(&text)
    .on_disabled_hover_text("另一角色已选这一路。");
    activated(&response)
}

impl App {
    pub(super) fn dual_fan_theme(&mut self, ui: &mut egui::Ui, paint: Paint) {
        let apply = egui::CollapsingHeader::new(TITLE)
            .id_salt("dual-fan-theme")
            .show(ui, |u| self.dual_fan_controls(u, paint))
            .body_returned
            .flatten();
        if let Some(pair) = apply {
            let mut next = self.draft.clone();
            pair.apply(&mut next);
            if let Err(error) = next.to_toml() {
                self.theme_notice = Some(format!("不能应用双风扇布局：{error}"));
                return;
            }
            self.draft = next;
            self.selected_theme = Some(pair.name);
            self.active = 0;
            self.inspector = Inspector::Card;
            self.view = View::Canvas;
        }
    }

    fn dual_fan_controls(&mut self, ui: &mut egui::Ui, paint: Paint) -> Option<Preset> {
        ui.small("CPU / GPU 是你指定的角色，软件不会猜测归属。每张卡显示本机 RPM，未报告 PWM 时显示「--」。");
        let live = live_status(self.online, self.state.as_ref());
        let choices = live.map_or_else(|_| Vec::new(), |s| choices(&s.reading));
        let cached = self.state.as_ref().filter(|s| !s.demo).map(|s| &s.reading);
        let blocked = if self.theme_preview.is_open() {
            Some("先关闭当前主题预览。")
        } else if self.draft_conflicted() || self.draft_error.is_some() {
            Some("先处理当前画布的草稿问题。")
        } else if self.inflight || self.pending_since.is_some() || self.save_next {
            Some("等待上一笔草稿更新完成。")
        } else {
            None
        };
        let instance = live.map_or("", |s| s.instance.as_str());
        let selection = &mut self.dual_fan_selection;
        for (index, role) in ROLES.into_iter().enumerate() {
            let [left, right] = &mut selection.0;
            let (active, other) = if index == 0 {
                (left, &*right)
            } else {
                (right, &*left)
            };
            ui.label(role.label());
            let label = active.as_deref().map_or("选择风扇通道", |id| {
                cached
                    .and_then(|r| r.selected_fan(Some(id)))
                    .map_or("已保留通道", fan_name)
            });
            let combo = ui
                .add_enabled_ui(!choices.is_empty(), |u| {
                    egui::ComboBox::from_id_salt(("dual-fan-channel", index))
                        .width(u.available_width().min(460.))
                        .truncate()
                        .selected_text(label)
                        .show_ui(u, |u| {
                            for fan in &choices {
                                if fan_channel_option(
                                    u,
                                    instance,
                                    fan,
                                    active.as_deref() == Some(&fan.id),
                                    other.as_deref() != Some(&fan.id),
                                ) {
                                    *active = Some(fan.id.clone());
                                }
                            }
                        })
                })
                .inner;
            combo.response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::ComboBox,
                    combo.response.enabled(),
                    role.label(),
                )
            });
            workspace::focus_ring(ui, &combo.response, paint, 7);
            if let Some(id) = active.as_deref() {
                fan_id_label(ui, id);
                if let Some(fan) = choices.iter().copied().find(|fan| fan.id == id) {
                    let duty = fan
                        .duty_percent()
                        .map_or_else(|| "PWM 未报告".into(), |p| format!("{p}% PWM"));
                    if let Some(rpm) = fan.rpm {
                        ui.small(format!("{rpm} RPM · {duty}（只读）"));
                    }
                }
            }
        }
        let can_swap = selection.resolve(&choices).is_ok();
        let swap = stable_button(
            ui,
            ("dual-fan-swap", instance, &selection.0),
            "交换 CPU / GPU",
            can_swap,
            None,
        );
        workspace::focus_ring(ui, &swap, paint, 7);
        if activated(&swap) {
            selection.0.swap(0, 1);
        }

        let resolved = live.and_then(|_| blocked.map_or_else(|| selection.resolve(&choices), Err));
        let apply = stable_button(
            ui,
            (
                "dual-fan-apply",
                instance,
                live.ok().map(|s| s.revision),
                &selection.0,
            ),
            "应用双风扇布局",
            resolved.is_ok(),
            None,
        );
        workspace::focus_ring(ui, &apply, paint, 7);
        if let Err(reason) = resolved {
            ui.small(reason);
        } else {
            ui.small("应用会替换当前卡片，保留背景、方向及设备设置。可以撤销。");
        }
        if activated(&apply) {
            resolved.ok().map(preset)
        } else {
            None
        }
    }
}
