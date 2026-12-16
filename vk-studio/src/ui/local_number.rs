//! A runtime-only device setting. The actual value is rendered by the daemon.
use super::{App, egui};
use vk_core::ipc::Request;

const SECTION: &str = "本机数值推送（可选）";
const ENABLED: &str = "本次后台运行允许推送";

impl App {
    pub(super) fn local_number_settings(&mut self, ui: &mut egui::Ui) {
        ui.collapsing(SECTION, |ui| {
            let Some((input, instance, base)) = self
                .state
                .as_ref()
                .filter(|_| self.online)
                .and_then(|s| Some((s.number_input?, s.instance.clone(), s.revision)))
            else {
                ui.small("需要连接支持本机数值推送的后台。");
                return;
            };
            let mut enabled = input.enabled;
            if ui.checkbox(&mut enabled, ENABLED).changed() {
                self.send(Request::SetNumberInput {
                    instance,
                    base,
                    generation: input.generation,
                    enabled,
                });
            }
            ui.small("用 vk-daemon ctl push-number 42 发送一个数值，文本卡写 #{cli.value}。15 秒未更新显示 --。");
            ui.small("仅当前后台运行有效；关闭开关立即清值。状态和共享主题不会保存数值。");
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Job, tests::state};
    use std::sync::{Arc, mpsc};
    use vk_core::ipc::NumberInputStatus;

    #[test]
    fn local_number_control_is_explicit_and_edits_no_draft() {
        fn position(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.pos + t.galley.size() / 2.)
                }
                egui::Shape::Vec(parts) => parts.iter().find_map(|s| position(s, label)),
                _ => None,
            }
        }

        let (tx, jobs) = mpsc::sync_channel(4);
        let (_, rx) = mpsc::sync_channel(1);
        let mut app = App::new(tx, rx, Arc::default(), Default::default(), None);
        let mut backend = state("local-number", 7);
        app.apply_status(backend.clone());
        let before = app.draft.clone();
        let ctx = egui::Context::default();
        let next_time = std::cell::Cell::new(0.);
        let frame = |app: &mut App, events| {
            next_time.set(next_time.get() + 0.5);
            ctx.run(
                egui::RawInput {
                    events,
                    time: Some(next_time.get()),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |u| app.local_number_settings(u));
                },
            )
        };
        let locate = |app: &mut App, label| {
            frame(app, vec![])
                .shapes
                .iter()
                .find_map(|s| position(&s.shape, label).filter(|p| s.clip_rect.contains(*p)))
        };
        let click = |app: &mut App, label| {
            let pos = locate(app, label).unwrap();
            let mouse = |pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            frame(app, vec![egui::Event::PointerMoved(pos), mouse(true)]);
            frame(app, vec![mouse(false)]);
        };

        frame(&mut app, vec![]);
        click(&mut app, SECTION);
        assert!(locate(&mut app, ENABLED).is_none());
        assert!(jobs.try_recv().is_err());
        backend.number_input = Some(NumberInputStatus::default());
        app.apply_status(backend.clone());
        click(&mut app, ENABLED);
        assert!(
            matches!(jobs.try_recv().unwrap(), Job::Request(Request::SetNumberInput {
            instance, base: 7, generation: 0, enabled: true
        }) if instance == "local-number")
        );
        backend.number_input = Some(NumberInputStatus {
            enabled: true,
            generation: 1,
        });
        app.apply_status(backend);
        click(&mut app, ENABLED);
        assert!(matches!(
            jobs.try_recv().unwrap(),
            Job::Request(Request::SetNumberInput {
                base: 7,
                generation: 1,
                enabled: false,
                ..
            })
        ));
        assert_eq!(app.draft, before);
    }
}
