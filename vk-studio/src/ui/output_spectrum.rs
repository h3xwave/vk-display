//! Runtime permission only. Spectrum values never arrive in Studio status.
use super::{App, egui};
use vk_core::ipc::{Request, SessionLockStatus};

const SECTION: &str = "输出频谱（可选）";
const ALLOW: &str = "本次后台运行允许分析播放混音";
const SESSION_BLOCKED: &str = "未确认 Windows 会话已解锁，暂不采集。";

impl App {
    pub(super) fn output_spectrum_settings(&mut self, ui: &mut egui::Ui) {
        ui.collapsing(SECTION, |ui| {
            let Some((permission, instance, base, unlocked)) = self
                .state
                .as_ref()
                .filter(|_| self.online)
                .and_then(|s| Some((
                    s.output_spectrum_permission?,
                    s.instance.clone(),
                    s.revision,
                    s.session_lock.is_some_and(SessionLockStatus::confirmed_unlocked),
                )))
            else {
                ui.small("需要连接支持输出频谱的普通 Windows 后台。");
                return;
            };
            let mut allowed = permission.enabled;
            if ui.checkbox(&mut allowed, ALLOW).changed() {
                self.send(Request::SetOutputSpectrum {
                    instance,
                    base,
                    generation: permission.generation,
                    allowed,
                });
            }
            ui.small("只在会话确认解锁、当前输出页有可见频谱卡且正在显示时分析默认播放端点。不会访问麦克风，不保存音频。");
            if !unlocked {
                ui.small(SESSION_BLOCKED);
            }
            ui.small("关闭开关或重启后台会撤销允许。");
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Job, tests::state};
    use std::sync::{Arc, mpsc};
    use vk_core::ipc::{RuntimePermission, SessionLockState};

    #[test]
    fn spectrum_studio_control_requires_support_and_an_explicit_click() {
        fn position(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.pos + t.galley.size() / 2.)
                }
                egui::Shape::Vec(parts) => parts.iter().find_map(|p| position(p, label)),
                _ => None,
            }
        }
        let (tx, jobs) = mpsc::sync_channel(4);
        let (_, rx) = mpsc::sync_channel(1);
        let mut app = App::new(tx, rx, Arc::default(), Default::default(), None);
        let mut backend = state("audio-preview", 5);
        app.apply_status(backend.clone());
        let before = app.draft.clone();
        let ctx = egui::Context::default();
        let time = std::cell::Cell::new(0.);
        let frame = |app: &mut App, events| {
            time.set(time.get() + 0.5);
            ctx.run(
                egui::RawInput {
                    events,
                    time: Some(time.get()),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| app.output_spectrum_settings(ui));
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
            let event = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(app, vec![egui::Event::PointerMoved(pos), event(true)]);
            frame(app, vec![event(false)]);
        };
        frame(&mut app, vec![]);
        click(&mut app, SECTION);
        assert!(locate(&mut app, ALLOW).is_none());
        assert!(jobs.try_recv().is_err());
        backend.output_spectrum_permission = Some(RuntimePermission {
            enabled: false,
            generation: 3,
        });
        app.apply_status(backend.clone());
        assert!(locate(&mut app, SESSION_BLOCKED).is_some());
        click(&mut app, ALLOW);
        assert!(
            matches!(jobs.try_recv().unwrap(), Job::Request(Request::SetOutputSpectrum {
            instance, base: 5, generation: 3, allowed: true,
        }) if instance == "audio-preview")
        );
        backend.output_spectrum_permission = Some(RuntimePermission {
            enabled: true,
            generation: 4,
        });
        backend.session_lock = Some(SessionLockStatus {
            listening: true,
            blanked: false,
            state: SessionLockState::Unlocked,
        });
        app.apply_status(backend);
        assert!(locate(&mut app, SESSION_BLOCKED).is_none());
        click(&mut app, ALLOW);
        assert!(matches!(
            jobs.try_recv().unwrap(),
            Job::Request(Request::SetOutputSpectrum {
                base: 5,
                generation: 4,
                allowed: false,
                ..
            })
        ));
        assert_eq!(app.draft, before);
    }
}
