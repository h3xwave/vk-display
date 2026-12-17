//! Explicit local text-card font selection, separate from the working draft.
use super::{App, egui};
use vk_core::{ipc::Request, text_font::Choice};

const TITLE: &str = "文字卡本地字体（本次运行）";
const EXAMPLE: &str = r"例如 C:\Dashboard\Display.ttf";
const APPLY: &str = "导入文字卡字体";
const CLEAR: &str = "清除本次运行的临时字体";

impl App {
    pub(super) fn text_font_settings(&mut self, ui: &mut egui::Ui) {
        let Some((state, instance, base)) = self
            .state
            .as_ref()
            .filter(|_| self.online)
            .and_then(|state| Some((state.text_font?, state.instance.clone(), state.revision)))
        else {
            return;
        };
        ui.collapsing(TITLE, |ui| {
            ui.small("本次选择优先于主题字体，不随主题分享。清除或重启后使用主题字体，未附带时用默认字体。不改 Studio 或系统字体。");
            if state.theme_failed {
                ui.small("当前输出的主题字体缺失或已改变，请重新导入并切换主题。");
            }
            if self.draft.theme_font.is_some() && ui.button("移除画布主题字体").clicked() {
                self.draft.theme_font = None;
            }
            let label = if state.loading {
                "正在导入或结束上一次导入，画面保持当前字体。"
            } else if state.failed && state.custom {
                "导入失败，继续使用上一次有效字体。"
            } else if state.failed {
                "导入失败，继续使用主题或默认字体。"
            } else if state.custom {
                "正在使用本地字体；缺字时整行使用默认字体。"
            } else {
                "未指定临时字体。仅接受本机固定磁盘的普通单字体 TTF（最多 16 MiB）。"
            };
            ui.small(label);
            ui.add(egui::TextEdit::singleline(&mut self.text_font_path)
                .hint_text(EXAMPLE).char_limit(255).desired_width(f32::INFINITY));
            #[cfg(windows)]
            if ui.button("字体素材库").clicked() {
                self.open_asset_library(vk_core::asset_library::Target::Font);
            }
            let choice = (!state.loading).then(|| Choice::new(self.text_font_path.trim().to_owned())).flatten();
            let change = ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(choice.is_some(), egui::Button::new(APPLY)).clicked() {
                    Some(choice)
                } else if ui.button(CLEAR).clicked() {
                    Some(None)
                } else {
                    None
                }
            }).inner;
            if let Some(choice) = change
                && self.send(Request::SetTextFont { instance, base, generation: state.generation, choice })
            {
                self.text_font_path.clear();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Job, Paint, View, tests::state};
    use std::sync::{Arc, mpsc};
    use vk_core::text_font::Status;

    fn label(out: &egui::FullOutput, text: &str) -> Option<egui::Pos2> {
        fn find(shape: &egui::Shape, text: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(value) if value.galley.text() == text => {
                    Some(value.pos + value.galley.size() / 2.)
                }
                egui::Shape::Vec(parts) => parts.iter().find_map(|s| find(s, text)),
                _ => None,
            }
        }
        out.shapes
            .iter()
            .find_map(|item| find(&item.shape, text).filter(|p| item.clip_rect.contains(*p)))
    }

    #[test]
    fn device_controls_send_only_explicit_runtime_choices_without_revealing_the_path() {
        let (tx, jobs) = mpsc::sync_channel(8);
        let (_, read) = mpsc::sync_channel(1);
        let mut app = App::new(tx, read, Arc::default(), Default::default(), None);
        app.view = View::Device;
        let mut backend = state("font-ui-example", 7);
        app.apply_status(backend.clone());
        let original = app.draft.clone();
        let ctx = egui::Context::default();
        Paint::from(true, 0).apply(&ctx, true);
        let mut time = 1.;
        let mut draw = |app: &mut App, events| {
            time += 0.1;
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900., 1800.),
                    )),
                    time: Some(time),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let click = |pos| {
            let pointer = |pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            vec![
                egui::Event::PointerMoved(pos),
                pointer(true),
                pointer(false),
            ]
        };
        let out = draw(&mut app, vec![]);
        assert!(label(&out, TITLE).is_none());
        backend.text_font = Some(Status::default());
        app.apply_status(backend.clone());
        let out = draw(&mut app, vec![]);
        draw(&mut app, click(label(&out, TITLE).unwrap()));
        let out = draw(&mut app, vec![]);
        // Even the already-default UI can explicitly fence another window's
        // older pending selection before prompting this user to pick again.
        draw(&mut app, click(label(&out, CLEAR).unwrap()));
        assert!(
            jobs.try_iter()
                .any(|job| matches!(job, Job::Request(Request::SetTextFont {
            instance, base: 7, generation: 0, choice: None
        }) if instance == "font-ui-example"))
        );
        backend.text_font = Some(Status {
            generation: 1,
            ..Default::default()
        });
        app.apply_status(backend.clone());
        let out = draw(&mut app, vec![]);
        draw(&mut app, click(label(&out, EXAMPLE).unwrap()));
        const CHOSEN: &str = r"D:\Public\Sample.ttf";
        let out = draw(&mut app, vec![egui::Event::Text(CHOSEN.into())]);
        draw(&mut app, click(label(&out, APPLY).unwrap()));
        let request = jobs
            .try_iter()
            .find_map(|job| match job {
                Job::Request(r @ Request::SetTextFont { .. }) => Some(r),
                _ => None,
            })
            .expect("the actual Device control should enqueue its explicit request");
        assert!(!format!("{request:?}").contains("Sample.ttf"));
        assert!(matches!(request, Request::SetTextFont {
            instance, base: 7, generation: 1, choice: Some(choice)
        } if instance=="font-ui-example" && choice==Choice::new(CHOSEN.into()).unwrap()));
        assert!(app.text_font_path.is_empty());

        backend.text_font = Some(Status {
            generation: 2,
            loading: true,
            ..Default::default()
        });
        app.apply_status(backend.clone());
        let out = draw(&mut app, vec![]);
        draw(&mut app, click(label(&out, CLEAR).unwrap()));
        assert!(
            jobs.try_iter()
                .any(|job| matches!(job, Job::Request(Request::SetTextFont {
            instance, base: 7, generation: 2, choice: None
        }) if instance == "font-ui-example"))
        );
        assert_eq!(app.draft, original);
        assert!(!app.history.available(false));
        assert!(!format!("{backend:?}").contains("Sample.ttf"));
    }
}
