//! Picture import and a first-frame thumbnail for the draft inspector.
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
                self.image_import.notice = Some(format!("图片未导入：{e}"));
                return;
            }
            Err(mpsc::TryRecvError::Empty) => {
                self.image_import.pending = Some(pending);
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.image_import.notice = Some("图片载入中断，请重试。".into());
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
        let tex = ctx.load_texture("asset-card-preview", image, TextureOptions::LINEAR);
        self.image_import.preview = Some((pending.path, tex));
        self.image_import.notice = None;
    }

    pub(super) fn image_card_controls(&mut self, ui: &mut egui::Ui, paint: Paint) {
        inspector::title(ui, "图片素材设置", paint);
        inspector::section(ui, paint, |ui| {
            let hint = if cfg!(windows) {
                "本地 PNG、GIF 或 SVG 路径"
            } else {
                "本地 PNG 或 GIF 路径"
            };
            ui.add(egui::TextEdit::singleline(&mut self.image_import.path).hint_text(hint));
            ui.horizontal_wrapped(|ui| {
                #[cfg(windows)]
                if ui.button("选择图片…").clicked()
                    && let Some(path) = super::win::choose_card_image()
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
                    "重新导入图片"
                } else {
                    "导入图片"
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
            ui.small("保留宽高比；放大部分裁在组件内。GIF 的动画见实时预览。");
            if self.image_import.pending.is_some() {
                ui.small("正在检查图片…");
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
            .name("vk-image-card".into())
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
    fn studio_inspector_imports_local_images_and_preserves_good_assets_on_failure() {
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
                "重新导入图片"
            } else {
                "导入图片"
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
                .expect("real inspector displays image import");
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
                .starts_with("图片未导入")
        );
        assert_eq!(app.draft.cards[0].image.as_ref().unwrap().path, "good.png");
        // A complete GIF uses the same inspector, draft, and layer lock.
        let gif = [b"GIF89a\x01\x00\x01\x00\x80\x00\x00\xf5\x14\x07\x04\x3a\xef".as_slice(),
            b"\x21\xf9\x04\x04\x1e\x00\x00\x00\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x44\x01\x00".as_slice(),
            b"\x21\xf9\x04\x04\x1e\x00\x00\x00\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x4c\x01\x00".as_slice(),
            b"\x3b".as_slice()].concat();
        std::fs::write(root.join("moving.gif"), &gif).unwrap();
        run_import(&mut app, "moving.gif");
        assert_eq!(
            app.draft.cards[0].image.as_ref().unwrap().path,
            "moving.gif"
        );
        let preview = &app.image_import.preview.as_ref().unwrap().1;
        assert_eq!(preview.size(), [1, 1]);
        let gif_texture = preview.id();
        assert!(
            jobs.try_recv().is_err(),
            "new GIF path uses the draft pipeline"
        );
        app.state.as_mut().unwrap().config = app.draft.clone();
        // A valid first frame does not mean the whole file may replace a good import.
        std::fs::write(root.join("moving.gif"), &gif[..gif.len() - 1]).unwrap();
        run_import(&mut app, "");
        assert!(jobs.try_recv().is_err());
        assert_eq!(
            app.image_import.preview.as_ref().unwrap().1.id(),
            gif_texture
        );
        assert_eq!(
            app.draft.cards[0].image.as_ref().unwrap().path,
            "moving.gif"
        );
        assert!(
            app.image_import
                .notice
                .as_deref()
                .unwrap()
                .starts_with("图片未导入")
        );
        #[cfg(windows)]
        {
            let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="8">
                <path d="M0 0H8V8H0Z" fill="#d02510"/>
            </svg>"##;
            std::fs::write(root.join("outline.svg"), svg).unwrap();
            run_import(&mut app, "outline.svg");
            assert_eq!(
                app.draft.cards[0].image.as_ref().unwrap().path,
                "outline.svg"
            );
            let svg_preview = &app.image_import.preview.as_ref().unwrap().1;
            assert_eq!(svg_preview.size(), [360, 180]);
            let svg_texture = svg_preview.id();
            assert!(
                jobs.try_recv().is_err(),
                "new SVG path uses the normal draft pipeline"
            );
            assert!(
                frame(&mut app, vec![])
                    .shapes
                    .iter()
                    .any(|s| s.shape.texture_id() == svg_texture)
            );
            let text_svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="8"><text>中文</text></svg>"#;
            std::fs::write(root.join("chinese-text.svg"), text_svg.as_bytes()).unwrap();
            run_import(&mut app, "chinese-text.svg");
            assert!(jobs.try_recv().is_err());
            assert_eq!(
                app.image_import.preview.as_ref().unwrap().1.id(),
                svg_texture
            );
            assert_eq!(
                app.draft.cards[0].image.as_ref().unwrap().path,
                "outline.svg"
            );
            assert!(
                app.image_import
                    .notice
                    .as_deref()
                    .unwrap()
                    .contains("将文字转成路径")
            );
        }
        #[cfg(not(windows))]
        {
            let previous = app.image_import.preview.as_ref().unwrap().1.id();
            std::fs::write(
                root.join("outline.svg"),
                br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="8">
                    <rect width="8" height="8"/>
                </svg>"#,
            )
            .unwrap();
            run_import(&mut app, "outline.svg");
            assert!(jobs.try_recv().is_err());
            assert_eq!(app.image_import.preview.as_ref().unwrap().1.id(), previous);
            assert_eq!(
                app.draft.cards[0].image.as_ref().unwrap().path,
                "moving.gif"
            );
            assert!(
                app.image_import
                    .notice
                    .as_deref()
                    .unwrap()
                    .contains("仅支持 Windows")
            );
        }
        app.draft.cards[0].locked = true;
        let locked = frame(&mut app, vec![]);
        assert!(
            !locked
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if matches!(t.galley.text(), "导入图片" | "重新导入图片")))
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
