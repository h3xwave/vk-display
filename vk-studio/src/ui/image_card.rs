//! Local PNG selection and thumbnail for a draft picture card.
use super::{
    App, Card, ColorImage, DraftBase, Metric, Paint, TextureHandle, TextureOptions, egui, inspector,
};
use std::{io, path::Path, sync::mpsc, thread};
use vk_core::ipc::Request;

struct Reply {
    base: DraftBase,
    slot: usize,
    original: Card,
    path: String,
    receiver: mpsc::Receiver<io::Result<ColorImage>>,
}

#[derive(Default)]
pub(super) struct Import {
    path: String,
    pending: Option<Reply>,
    preview: Option<(String, TextureHandle)>,
    notice: Option<String>,
}

impl App {
    pub(super) fn poll_image_import(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.image_import.pending.take() else {
            return;
        };
        let image = match pending.receiver.try_recv() {
            Ok(Ok(image)) => image,
            Ok(Err(e)) => {
                self.image_import.notice = Some(format!("PNG 未导入：{e}"));
                return;
            }
            Err(mpsc::TryRecvError::Empty) => {
                self.image_import.pending = Some(pending);
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.image_import.notice = Some("PNG 载入中断，请重试。".into());
                return;
            }
        };
        let Some(state) = self
            .state
            .as_ref()
            .filter(|state| self.online && pending.base.matches(state) && !self.draft_conflicted())
        else {
            self.image_import.notice = Some("后台或配置已变更，未替换图片；请重试。".into());
            return;
        };
        if self.draft.cards.get(pending.slot) != Some(&pending.original) {
            self.image_import.notice = Some("图片组件已变更，未替换图片；请重试。".into());
            return;
        }
        // A new path is sent by the normal draft update. For a shared path,
        // invalidate only that configured file, never a path supplied via IPC.
        let root = self.path.parent().unwrap_or(Path::new("."));
        let source = root.join(&pending.path);
        if let Some(card) = state.config.cards.iter().position(|card| {
            card.image
                .as_ref()
                .is_some_and(|picture| root.join(&picture.path) == source)
        }) && !self.send(Request::ReloadImage {
            instance: state.instance.clone(),
            base: state.revision,
            card,
        }) {
            return;
        }
        self.draft.cards[pending.slot]
            .image
            .get_or_insert_with(Default::default)
            .path = pending.path.clone();
        if self.image_import.path.trim() == pending.path {
            self.image_import.path.clear();
        }
        let tex = ctx.load_texture("png-card-preview", image, TextureOptions::LINEAR);
        self.image_import.preview = Some((pending.path, tex));
        self.image_import.notice = None;
    }

    pub(super) fn image_card_controls(&mut self, ui: &mut egui::Ui, paint: Paint) {
        inspector::title(ui, "PNG 图片设置", paint);
        inspector::section(ui, paint, |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.image_import.path).hint_text("本地 PNG 路径"),
            );
            ui.horizontal_wrapped(|ui| {
                #[cfg(windows)]
                if ui.button("选择 PNG…").clicked()
                    && let Some(path) = super::win::choose_png()
                {
                    self.image_import.path = path;
                }
                let current = self.draft.cards[self.active]
                    .image
                    .as_ref()
                    .map_or("", |image| image.path.as_str());
                let entered = self.image_import.path.trim();
                let source = if entered.is_empty() { current } else { entered };
                let label = if !current.is_empty() && current == source {
                    "重新导入 PNG"
                } else {
                    "导入 PNG"
                };
                if ui
                    .add_enabled(
                        self.image_import.pending.is_none() && !source.is_empty(),
                        egui::Button::new(label),
                    )
                    .clicked()
                {
                    self.start_image_import(ui.ctx(), source.to_owned());
                }
            });
            let card = &mut self.draft.cards[self.active];
            let image = card.image.get_or_insert_with(Default::default);
            ui.add(
                egui::Slider::new(&mut image.scale, 10..=200)
                    .text("图片缩放")
                    .suffix("%"),
            );
            ui.add(
                egui::Slider::new(&mut image.opacity, 0..=100)
                    .text("不透明度")
                    .suffix("%"),
            );
            ui.small("保留宽高比；放大部分裁在组件内。");
            if self.image_import.pending.is_some() {
                ui.small("正在检查 PNG…");
            }
            if let Some(notice) = &self.image_import.notice {
                ui.colored_label(paint.warning, notice);
            }
            if !image.path.is_empty() {
                let filename = Path::new(&image.path)
                    .file_name()
                    .and_then(|p| p.to_str())
                    .unwrap_or("已选图片");
                ui.label(filename);
            }
            if let Some((path, t)) = &self.image_import.preview
                && *path == image.path
            {
                let size = t.size_vec2();
                let scale = (ui.available_width() / size.x).min(116. / size.y).min(1.);
                ui.add(egui::Image::new(t).fit_to_exact_size(size * scale));
            }
        });
    }

    fn start_image_import(&mut self, ctx: &egui::Context, path: String) {
        let slot = self.active;
        let original = self.draft.cards[slot].clone();
        debug_assert_eq!(original.metric, Metric::Image);
        let root = self.path.parent().unwrap_or(Path::new(".")).to_owned();
        let source = path.clone();
        let (result, receiver) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        match thread::Builder::new()
            .name("vk-png-card".into())
            .spawn(move || {
                let decoded = vk_core::image_card::load(&source, &root).map(|rgba| {
                    let thumbnail = if rgba.width() > 360 || rgba.height() > 180 {
                        image::DynamicImage::ImageRgba8(rgba)
                            .thumbnail(360, 180)
                            .into_rgba8()
                    } else {
                        rgba
                    };
                    ColorImage::from_rgba_unmultiplied(
                        [thumbnail.width() as usize, thumbnail.height() as usize],
                        thumbnail.as_raw(),
                    )
                });
                let _ = result.send(decoded);
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.image_import.pending = Some(Reply {
                    base: DraftBase::from_state(self.state.as_ref()),
                    slot,
                    original,
                    path,
                    receiver,
                });
                self.image_import.notice = None;
            }
            Err(e) => self.image_import.notice = Some(format!("无法开始导入：{e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{View, tests::state};
    use std::time::{Duration, Instant};

    #[test]
    fn studio_inspector_imports_png_and_preserves_picture_on_invalid_replacement() {
        let root = std::env::temp_dir().join(vk_core::config::random_id().unwrap());
        std::fs::create_dir(&root).unwrap();
        image::RgbaImage::from_pixel(14, 8, image::Rgba([10, 90, 147, 255]))
            .save(root.join("good.png"))
            .unwrap();
        std::fs::write(root.join("bad.png"), b"not a png").unwrap();
        let (tx, jobs) = mpsc::sync_channel(4);
        let (_, rd) = mpsc::sync_channel(1);
        let mut app = App::new(tx, rd, Default::default(), root.join("config.toml"), None);
        let mut fake = state("png", 0);
        fake.config.cards = vec![Card::metric(Metric::Image)];
        app.apply_status(fake);
        app.view = View::Canvas;
        let ctx = egui::Context::default();
        let paint = Paint::from(true, 0);
        paint.apply(&ctx, true);
        let frame = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(350., 850.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    app.poll_image_import(ctx);
                    egui::CentralPanel::default().show(ctx, |ui| app.inspector_ui(ui, paint));
                },
            )
        };
        let begin_import = |app: &mut App, path: &str| {
            app.image_import.path = path.into();
            let out = frame(app, vec![]);
            let label = if path.is_empty() {
                "重新导入 PNG"
            } else {
                "导入 PNG"
            };
            let pos = out
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        Some(t.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .expect("real image inspector displays PNG import");
            let button = |pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            frame(
                app,
                vec![egui::Event::PointerMoved(pos), button(true), button(false)],
            );
            assert!(app.image_import.pending.is_some());
        };
        let settle = |app: &mut App| {
            let started = Instant::now();
            while app.image_import.pending.is_some() {
                frame(app, vec![]);
                assert!(started.elapsed() < Duration::from_secs(10));
                thread::sleep(Duration::from_millis(3));
            }
        };
        let run_import = |app: &mut App, path: &str| {
            begin_import(app, path);
            settle(app);
        };
        run_import(&mut app, "good.png");
        assert_eq!(app.draft.cards[0].image.as_ref().unwrap().path, "good.png");
        let tex = &app.image_import.preview.as_ref().unwrap().1;
        assert_eq!(tex.size(), [14, 8]);
        let id = tex.id();
        assert!(
            frame(&mut app, vec![])
                .shapes
                .iter()
                .any(|s| s.shape.texture_id() == id)
        );

        assert!(
            jobs.try_recv().is_err(),
            "a new path uses the draft pipeline"
        );
        app.state.as_mut().unwrap().config = app.draft.clone();
        let before = app.draft.clone();
        image::RgbaImage::from_pixel(9, 10, image::Rgba([232, 120, 4, 255]))
            .save(root.join("good.png"))
            .unwrap();
        run_import(&mut app, "");
        assert_eq!(app.draft, before);
        assert_eq!(app.image_import.preview.as_ref().unwrap().1.size(), [9, 10]);
        assert!(matches!(
            jobs.try_recv(),
            Ok(crate::ui::Job::Request(Request::ReloadImage { instance, base: 0, card: 0 })) if instance == "png"
        ));

        // The next theme can have the same picture in the same slot. A stale
        // callback must not refresh that theme or publish its own thumbnail.
        let preview = app.image_import.preview.as_ref().unwrap().1.id();
        for (instance, revision) in [("png", 1), ("restarted", 1)] {
            begin_import(&mut app, "");
            let mut next = state(instance, revision);
            next.config = app.draft.clone();
            next.config.background.dim += 1;
            app.apply_status(next.clone());
            settle(&mut app);
            assert_eq!(app.draft, next.config);
            assert!(jobs.try_recv().is_err());
            assert_eq!(app.image_import.preview.as_ref().unwrap().1.id(), preview);
            assert!(
                app.image_import
                    .notice
                    .as_deref()
                    .unwrap()
                    .contains("已变更")
            );
        }
        run_import(&mut app, "bad.png");
        assert!(
            jobs.try_recv().is_err(),
            "a failed import must not evict the image"
        );
        assert!(
            app.image_import
                .notice
                .as_deref()
                .unwrap()
                .starts_with("PNG 未导入")
        );
        assert_eq!(app.draft.cards[0].image.as_ref().unwrap().path, "good.png");
        app.draft.cards[0].locked = true;
        let locked = frame(&mut app, vec![]);
        assert!(
            !locked
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "导入 PNG"))
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
