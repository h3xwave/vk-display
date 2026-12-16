//! Local source controls. The active path and even its approved keys are never read back.
use super::{App, egui};
use vk_core::{
    ipc::Request,
    local_json::{MAX_BINDINGS, MAX_KEY, Settings},
};

const SECTION: &str = "本地 JSON 数据（可选）";
const PATH_HINT: &str = r"例如 C:\Dashboard\metrics.json";
const KEYS_HINT: &str = "例如 load,watts";
const APPLY: &str = "启用或替换本地 JSON";
const CLEAR: &str = "清除本地 JSON";

#[derive(Default)]
pub(super) struct Form {
    path: String,
    keys: String,
}

impl App {
    pub(super) fn local_json_settings(&mut self, ui: &mut egui::Ui) {
        let Some((configured, instance)) = self
            .state
            .as_ref()
            .filter(|_| self.online)
            .and_then(|s| Some((s.local_json_configured?, s.instance.clone())))
        else {
            return;
        };
        ui.collapsing(SECTION, |ui| {
            ui.small(if configured { "已设置本地来源；不会在状态或主题中显示路径。" } else { "未启用。只读明确指定的本机固定磁盘文件。" });
            ui.add(egui::TextEdit::singleline(&mut self.local_json_form.path)
                .hint_text(PATH_HINT).char_limit(255).desired_width(f32::INFINITY));
            ui.add(egui::TextEdit::singleline(&mut self.local_json_form.keys)
                .hint_text(KEYS_HINT).char_limit(MAX_BINDINGS * (MAX_KEY + 2)).desired_width(f32::INFINITY));
            ui.small("填写最多 8 个允许键，英文逗号分隔。在文字组件中输入 #{ext.load} 等绑定；缺测或文件过期显示 --。");
            let settings = Settings {
                path: self.local_json_form.path.trim().to_owned(),
                keys: self.local_json_form.keys.split(',').map(str::trim).map(str::to_owned).collect(),
            };
            let action = ui.horizontal_wrapped(|u| {
                if u.add_enabled(settings.valid(), egui::Button::new(APPLY)).clicked() {
                    Some(Some(settings))
                } else if u.add_enabled(configured, egui::Button::new(CLEAR)).clicked() {
                    Some(None)
                } else {
                    None
                }
            }).inner;
            if let Some(settings) = action
                && self.send(Request::SetLocalJson { instance, settings })
            {
                self.local_json_form = Form::default();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Job, tests::state};
    use std::{
        cell::Cell,
        path::Path,
        sync::{Arc, mpsc},
    };
    use vk_core::{
        config::{Card, Config, Metric},
        monitor::{Reading, Renderer},
    };

    #[test]
    fn actual_device_entry_authorizes_keys_and_clears_without_touching_the_config() {
        fn position(out: &egui::FullOutput, name: &str) -> Option<egui::Pos2> {
            fn find(shape: &egui::Shape, text: &str) -> Option<egui::Pos2> {
                match shape {
                    egui::Shape::Text(t) if t.galley.text() == text => {
                        Some(t.pos + t.galley.size() / 2.)
                    }
                    egui::Shape::Vec(parts) => parts.iter().find_map(|p| find(p, text)),
                    _ => None,
                }
            }
            out.shapes
                .iter()
                .find_map(|s| find(&s.shape, name).filter(|p| s.clip_rect.contains(*p)))
        }
        let (tx, jobs) = mpsc::sync_channel(4);
        let (_, read) = mpsc::sync_channel(1);
        let mut app = App::new(tx, read, Arc::default(), Default::default(), None);
        let mut backend = state("ext-json", 7);
        backend.config = Config {
            cards: vec![Card {
                text_template: "Load #{ext.load} / #{ext.unapproved}".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        app.apply_status(backend.clone());
        let before = app.draft.clone();
        let ctx = egui::Context::default();
        let t = Cell::new(0.);
        let frame = |app: &mut App, events| {
            t.set(t.get() + 0.6);
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(660., 390.),
                    )),
                    events,
                    time: Some(t.get()),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| app.local_json_settings(ui));
                },
            )
        };
        let press = |app: &mut App, p| {
            let event = |pressed| egui::Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(app, vec![egui::Event::PointerMoved(p), event(true)]);
            frame(app, vec![event(false)]);
        };
        assert!(
            position(&frame(&mut app, vec![]), SECTION).is_none(),
            "compatible with older daemons"
        );
        backend.local_json_configured = Some(false);
        app.apply_status(backend.clone());
        let heading = position(&frame(&mut app, vec![]), SECTION).unwrap();
        press(&mut app, heading);
        frame(&mut app, vec![]);
        let path_field = position(&frame(&mut app, vec![]), PATH_HINT).unwrap();
        press(&mut app, path_field);
        let chosen = r"C:\Dashboard\private-values.json";
        frame(&mut app, vec![egui::Event::Text(chosen.into())]);
        let key_field = position(&frame(&mut app, vec![]), KEYS_HINT).unwrap();
        press(&mut app, key_field);
        frame(&mut app, vec![egui::Event::Text("load".into())]);
        let save = position(&frame(&mut app, vec![]), APPLY).unwrap();
        press(&mut app, save);
        let Job::Request(Request::SetLocalJson {
            instance,
            settings: Some(settings),
        }) = jobs.try_recv().unwrap()
        else {
            panic!("expected explicit local JSON request, not a layout/sensor update");
        };
        assert_eq!(instance, "ext-json");
        assert_eq!(settings.path, chosen);
        assert_eq!(settings.keys, ["load"]);
        assert_eq!(app.draft, before);
        assert!(app.local_json_form.path.is_empty());

        // The actual renderer receives only the elected fields; Studio's local
        // status remains undecorated. This does not need an external or USB device.
        let reading = Reading {
            local_json: vk_core::local_json::selected_values(
                br#"{"load":0,"unapproved":867392}"#,
                &settings.keys,
            )
            .unwrap(),
            ..Default::default()
        };
        let mut renderer = Renderer::new();
        let frame_bytes = renderer
            .render(&before, &reading, Path::new("."), 0)
            .to_vec();
        let mut literal = before.clone();
        literal.cards[0].text_template = "Load 0 / --".into();
        assert_eq!(
            frame_bytes,
            renderer.render(&literal, &Reading::default(), Path::new("."), 0)
        );
        assert!(
            !backend
                .config
                .to_toml()
                .unwrap()
                .contains("private-values.json")
        );
        assert!(reading.for_status().local_json.is_empty());

        backend.local_json_configured = Some(true);
        app.apply_status(backend);
        let clear = position(&frame(&mut app, vec![]), CLEAR).unwrap();
        press(&mut app, clear);
        assert!(
            matches!(jobs.try_recv(), Ok(Job::Request(Request::SetLocalJson { instance, settings: None })) if instance == "ext-json")
        );
        assert_eq!(app.draft, before);
        assert!(jobs.try_recv().is_err());
    }
}
