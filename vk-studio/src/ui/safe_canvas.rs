//! Studio-only recovery reference. No App, draft, IPC, or user-files input.
use super::{HEIGHT, Paint, WIDTH, egui, workspace};
use std::{sync::mpsc, thread};

const OPEN: &str = "预览安全画布";
const CLOSE: &str = "关闭并返回";
const SAMPLE: &str = "960 × 360 · 固定示例时间";
const SCOPE: &str =
    "仅在此窗口显示。不读取实时传感器或个人素材，不改当前草稿、已保存主题或副屏输出。";

#[derive(Default)]
enum Frame {
    #[default]
    Empty,
    Loading(mpsc::Receiver<egui::ColorImage>),
    Ready(egui::TextureHandle),
    Failed,
}

#[derive(Default)]
pub(super) struct Preview {
    open: bool,
    frame: Frame,
}

impl Preview {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn entry(&mut self, ui: &mut egui::Ui, paint: Paint) {
        ui.horizontal_wrapped(|ui| {
            let button = ui.button(OPEN);
            workspace::focus_ring(ui, &button, paint, 7);
            if button.clicked() {
                self.open(ui.ctx());
            }
            ui.small("无需连接后台，不会改动副屏。");
        });
        ui.add_space(10.);
    }

    pub(super) fn open(&mut self, ctx: &egui::Context) {
        self.open = true;
        if !matches!(self.frame, Frame::Empty) {
            return;
        }
        let (reply, frame) = mpsc::sync_channel(1);
        let wake = ctx.clone();
        self.frame = if thread::Builder::new()
            .name("vk-safe-canvas".into())
            .spawn(move || {
                let pixels = vk_core::preview::render_safe_canvas();
                let image = egui::ColorImage::from_rgba_unmultiplied([WIDTH, HEIGHT], &pixels);
                let _ = reply.send(image);
                wake.request_repaint();
            })
            .is_ok()
        {
            Frame::Loading(frame)
        } else {
            Frame::Failed
        };
    }

    fn close(&mut self) {
        self.open = false;
        // Drop the image immediately; if reopened while rendering, reuse the
        // same in-flight fixed frame instead of queuing another worker.
        if !matches!(self.frame, Frame::Loading(_)) {
            self.frame = Frame::Empty;
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Frame::Loading(result) = &self.frame else {
            return;
        };
        self.frame = match result.try_recv() {
            Ok(image) if self.open => Frame::Ready(ctx.load_texture(
                "safe-canvas-local",
                image,
                egui::TextureOptions::LINEAR,
            )),
            Ok(_) => Frame::Empty,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) if self.open => Frame::Failed,
            Err(mpsc::TryRecvError::Disconnected) => Frame::Empty,
        };
    }

    pub(super) fn show(&mut self, ctx: &egui::Context, paint: Paint, on_device_page: bool) {
        if !on_device_page || ctx.input(|input| input.viewport().minimized == Some(true)) {
            self.close();
        }
        self.poll(ctx);
        if !self.open {
            return;
        }
        let modal = egui::Modal::new(egui::Id::new("safe-canvas-preview"))
            .frame(paint.group(13))
            .show(ctx, |ui| {
                let screen = ctx.screen_rect();
                let width = (screen.width() - 44.).clamp(1., 780.);
                ui.set_width(width);
                ui.heading("安全画布预览");
                ui.label(SAMPLE);
                let native = egui::vec2(WIDTH as f32, HEIGHT as f32);
                let scale = (width / native.x).min(((screen.height() - 156.) / native.y).max(0.01));
                let (space, _) = ui
                    .allocate_exact_size(egui::vec2(width, native.y * scale), egui::Sense::hover());
                let rect = egui::Rect::from_center_size(space.center(), native * scale);
                ui.painter().rect_filled(rect, 4., paint.canvas);
                match &self.frame {
                    Frame::Ready(image) => {
                        ui.painter().image(
                            image.id(),
                            rect,
                            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                            egui::Color32::WHITE,
                        );
                    }
                    Frame::Empty | Frame::Loading(_) => {
                        egui::Spinner::new().paint_at(
                            ui,
                            egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(22.)),
                        );
                    }
                    Frame::Failed => {
                        ui.painter().text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "无法生成预览，关闭后可重试。",
                            egui::FontId::proportional(14.),
                            paint.error,
                        );
                    }
                }
                ui.label(SCOPE);
                let close = ui.button(CLOSE);
                workspace::focus_ring(ui, &close, paint, 7);
                if close.on_hover_text("Esc").clicked() {
                    ui.close();
                }
            });
        if modal.should_close() {
            self.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{App, DraftBase, Job, PREVIEW_OFF, View, Visual, fonts, tests::state};
    use super::*;
    use std::{
        sync::{Arc, atomic::Ordering},
        time::{Duration, Instant},
    };

    type TestApp = (App, egui::Context, mpsc::Receiver<Job>);

    fn studio() -> TestApp {
        let (tx, jobs) = mpsc::sync_channel(12);
        let (_, read) = mpsc::sync_channel(1);
        let path = std::env::temp_dir()
            .join(vk_core::config::random_id().unwrap())
            .join("studio.toml");
        let mut app = App::new(tx, read, Arc::default(), path, None);
        app.view = View::Device;
        app.preview_demand.store(PREVIEW_OFF, Ordering::Relaxed);
        let ctx = egui::Context::default();
        if let Some(bytes) = fonts()
            .into_iter()
            .find_map(|path| std::fs::read(path).ok())
        {
            let mut defs = egui::FontDefinitions::default();
            defs.font_data.insert(
                "safe-preview-cjk".into(),
                egui::FontData::from_owned(bytes).into(),
            );
            defs.families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .push("safe-preview-cjk".into());
            ctx.set_fonts(defs);
        }
        Paint::from(true, 0).apply(&ctx, true);
        (app, ctx, jobs)
    }

    fn draw(
        app: &mut App,
        ctx: &egui::Context,
        size: [f32; 2],
        events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size.into())),
                events,
                modifiers,
                ..Default::default()
            },
            |ctx| app.draw_workspace(ctx),
        )
    }

    fn tick(app: &mut App, ctx: &egui::Context, size: [f32; 2]) -> egui::FullOutput {
        draw(app, ctx, size, vec![], egui::Modifiers::NONE)
    }

    fn click(app: &mut App, ctx: &egui::Context, size: [f32; 2], label: &str) {
        tick(app, ctx, size);
        let out = tick(app, ctx, size);
        let pos = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    let r = egui::Rect::from_min_size(t.pos, t.galley.size());
                    assert!(s.clip_rect.expand(0.5).contains_rect(r), "{label} clipped");
                    Some(r.center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{label} not visible"));
        let pointer = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        draw(
            app,
            ctx,
            size,
            vec![
                egui::Event::PointerMoved(pos),
                pointer(true),
                pointer(false),
            ],
            egui::Modifiers::NONE,
        );
    }

    fn key(
        app: &mut App,
        ctx: &egui::Context,
        size: [f32; 2],
        key: egui::Key,
        modifiers: egui::Modifiers,
    ) {
        let event = |pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        };
        draw(app, ctx, size, vec![event(true), event(false)], modifiers);
    }

    fn verify_preview(app: &mut App, ctx: &egui::Context, size: [f32; 2]) {
        let start = Instant::now();
        loop {
            let out = tick(app, ctx, size);
            assert!(app.safe_canvas.is_open());
            match &app.safe_canvas.frame {
                Frame::Ready(tex) => {
                    assert_eq!(tex.size(), [WIDTH, HEIGHT]);
                    let rect = out
                        .shapes
                        .iter()
                        .find(|shape| shape.shape.texture_id() == tex.id())
                        .expect("local frame must be visible")
                        .shape
                        .visual_bounding_rect();
                    assert!((rect.aspect_ratio() - WIDTH as f32 / HEIGHT as f32).abs() < 0.01);
                    assert!(ctx.screen_rect().contains_rect(rect));
                    assert!(out.shapes.iter().any(|s| matches!(
                        &s.shape,
                        egui::Shape::Text(t) if t.galley.text() == SAMPLE
                    )));
                    assert!(out.shapes.iter().any(|s| matches!(
                        &s.shape,
                        egui::Shape::Text(t) if t.galley.text() == SCOPE
                    )));
                    return;
                }
                Frame::Failed => panic!("could not render the safe canvas"),
                Frame::Empty | Frame::Loading(_) => (),
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(4));
        }
    }

    #[test]
    fn offline_device_button_previews_then_button_and_escape_return_to_the_same_draft() {
        let (mut app, ctx, jobs) = studio();
        let size = [700., 540.];
        app.draft.background.path = "fixture-user-wallpaper.png".into();
        app.draft.display.flip = true;
        app.selected_theme = Some("保留原主题".into());
        let draft = app.draft.clone();

        click(&mut app, &ctx, size, OPEN);
        verify_preview(&mut app, &ctx, size);
        click(&mut app, &ctx, size, CLOSE);
        assert!(!app.safe_canvas.is_open() && matches!(app.safe_canvas.frame, Frame::Empty));
        assert!(app.view == View::Device);

        click(&mut app, &ctx, size, OPEN);
        verify_preview(&mut app, &ctx, size);
        key(
            &mut app,
            &ctx,
            size,
            egui::Key::Escape,
            egui::Modifiers::NONE,
        );
        assert!(!app.safe_canvas.is_open() && matches!(app.safe_canvas.frame, Frame::Empty));
        assert_eq!(app.draft, draft);
        assert_eq!(app.selected_theme.as_deref(), Some("保留原主题"));
        assert!(app.draft_base.is_none() && app.pending_since.is_none());
        assert!(jobs.try_recv().is_err());
        assert!(app.path.parent().is_some_and(|p| !p.exists()));
    }

    #[test]
    fn connected_preview_keeps_black_output_and_local_history_without_sending_ipc() {
        let (mut app, ctx, jobs) = studio();
        let size = [1220., 780.];
        let mut connected = state("fixture", 24);
        connected.mock = false;
        connected.black = true;
        connected.paused = true;
        connected.reading.cpu_name = "fixture private cpu".into();
        let saved = connected.config.clone();
        app.apply_status(connected);
        // Prevent the normal Device page's pre-opening poll.
        app.sensor_refresh = Some(Instant::now());
        app.draft.cards[0].accent = [7, 91, 180, 255];
        let draft = app.draft.clone();
        app.history
            .record(Visual::of(&saved), &draft, false, Instant::now());

        click(&mut app, &ctx, size, OPEN);
        app.sensor_refresh = None;
        verify_preview(&mut app, &ctx, size);
        assert!(app.sensor_refresh.is_none());
        key(&mut app, &ctx, size, egui::Key::Z, egui::Modifiers::COMMAND);
        assert!(app.history.available(false) && !app.history.available(true));
        assert_eq!(app.draft, draft);
        assert!(app.draft_base.is_none() && app.pending_since.is_none());

        click(&mut app, &ctx, size, CLOSE);
        assert!(!app.safe_canvas.is_open());
        let state = app.state.as_ref().unwrap();
        assert_eq!(state.config, saved);
        assert!(state.black && state.paused);
        assert!(matches!(
            DraftBase::from_state(Some(state)),
            DraftBase::Known { revision: 24, .. }
        ));
        assert!(jobs.try_recv().is_err());
        assert!(app.path.parent().is_some_and(|p| !p.exists()));
    }
}
