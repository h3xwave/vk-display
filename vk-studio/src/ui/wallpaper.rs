//! The crop inspector reads local files only on an explicit load. One worker
//! serves this window; only the UI owns the texture and the next wanted path.
use super::{
    Color32, ColorImage, TextureHandle, TextureOptions, crop_from_drag, egui, wallpaper_thumbnail,
};
use std::{io, path::Path, sync::mpsc, thread};
use vk_core::config::{Background, WallpaperFit};

pub(super) fn fit_controls(ui: &mut egui::Ui, background: &mut Background) {
    // Keep a retained non-default choice resettable even after clearing the image.
    let can_choose = !background.path.is_empty() || background.wallpaper_fit != WallpaperFit::Cover;
    ui.add_enabled_ui(can_choose, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label("构图");
            ui.selectable_value(
                &mut background.wallpaper_fit,
                WallpaperFit::Cover,
                "铺满裁剪",
            )
            .on_hover_text("保持比例填满副屏，可能裁掉所选区域的边缘。");
            ui.selectable_value(
                &mut background.wallpaper_fit,
                WallpaperFit::Contain,
                "完整显示",
            )
            .on_hover_text("将所选裁切区完整居中显示，不足处留黑。");
        });
    });
}

struct Decoder {
    requests: mpsc::SyncSender<String>,
    replies: mpsc::Receiver<io::Result<ColorImage>>,
    busy: bool,
}

impl Decoder {
    fn start(ctx: egui::Context, config: &Path) -> io::Result<Self> {
        let root = config.parent().unwrap_or(Path::new(".")).to_owned();
        let (requests, jobs) = mpsc::sync_channel::<String>(1);
        let (results, replies) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("vk-crop-thumbnail".into())
            .spawn(move || {
                while let Ok(name) = jobs.recv() {
                    let image = wallpaper_thumbnail(&name, &root)
                        .map(|(w, h, rgba)| ColorImage::from_rgba_unmultiplied([w, h], &rgba));
                    if results.send(image).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            })?;
        Ok(Self {
            requests,
            replies,
            busy: false,
        })
    }
}

fn load_error(error: io::Error) -> String {
    let image_error = error
        .get_ref()
        .and_then(|e| e.downcast_ref::<image::ImageError>());
    match (error.kind(), image_error) {
        (io::ErrorKind::NotFound, _) => "找不到图片，请检查文件路径。".into(),
        (io::ErrorKind::PermissionDenied, _) => "没有读取权限，请选择可访问的图片。".into(),
        (_, Some(image::ImageError::Limits(_))) => {
            "图片尺寸或解码内存超限，请缩小图片后重试。".into()
        }
        (_, Some(_)) => "无法解码，请检查图片是否完整或更换格式。".into(),
        _ => error.to_string(),
    }
}

#[derive(Default)]
enum Status {
    #[default]
    Idle,
    Queued,
    Loading,
    Ready(TextureHandle),
    Failed(String),
}

#[derive(Default)]
pub(super) struct CropPreview {
    decoder: Option<Decoder>,
    source: String,
    status: Status,
    drag_start: Option<egui::Pos2>,
}

impl CropPreview {
    fn pending(&self) -> bool {
        matches!(self.status, Status::Queued | Status::Loading)
    }

    fn clear(&mut self) {
        self.source.clear();
        self.status = Status::Idle;
        self.drag_start = None;
    }

    pub(super) fn hide(&mut self, ctx: &egui::Context, path: &str) {
        if self.pending() || self.source != path {
            self.clear();
        } else {
            self.drag_start = None;
        }
        // Drain a late reply without retaining pixels or starting a queued load.
        self.poll(ctx);
    }

    fn request(&mut self, ctx: &egui::Context, path: &str, config: &Path) {
        if path.is_empty() || (self.source == path && self.pending()) {
            return;
        }
        self.drag_start = None;
        self.source = path.to_owned();
        if self.decoder.is_none() {
            match Decoder::start(ctx.clone(), config) {
                Ok(worker) => self.decoder = Some(worker),
                Err(error) => {
                    self.status = Status::Failed(format!("无法启动载入任务：{error}"));
                    return;
                }
            }
        }
        self.status = Status::Queued;
        self.poll(ctx);
    }

    // There is at most one outstanding reply. Only Loading can accept it.
    // Queued means a newer click superseded it, even for an A → B → A change.
    fn poll(&mut self, ctx: &egui::Context) {
        let Some(worker) = &mut self.decoder else {
            return;
        };
        if worker.busy {
            let result = match worker.replies.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.decoder = None;
                    if self.pending() {
                        self.status = Status::Failed("载入任务已停止，请重试。".into());
                    }
                    return;
                }
            };
            worker.busy = false;
            if matches!(self.status, Status::Loading) {
                self.status = match result {
                    Ok(image) => Status::Ready(ctx.load_texture(
                        "crop_source",
                        image,
                        TextureOptions::LINEAR,
                    )),
                    Err(e) => Status::Failed(load_error(e)),
                };
            }
        }
        if matches!(self.status, Status::Queued) {
            if worker.requests.try_send(self.source.clone()).is_ok() {
                worker.busy = true;
                self.status = Status::Loading;
            } else {
                self.decoder = None;
                self.status = Status::Failed("无法载入图片，请重试。".into());
            }
        }
    }

    pub(super) fn load_button(&mut self, ui: &mut egui::Ui, path: &str, config: &Path) {
        if self.source != path {
            self.clear();
        }
        self.poll(ui.ctx());
        let label = match self.status {
            Status::Failed(_) => "重试载入裁切图",
            Status::Ready(_) => "重新载入裁切图",
            _ => "载入裁切图",
        };
        if ui
            .add_enabled(
                !path.is_empty() && !self.pending(),
                egui::Button::new(label),
            )
            .on_hover_text("仅更新裁切预览，不修改原图。")
            .clicked()
        {
            self.request(ui.ctx(), path, config);
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, crop: &mut [u16; 4]) {
        let tex = match &self.status {
            Status::Idle => return,
            Status::Queued => {
                ui.small("等待载入最新选择的图片…");
                return;
            }
            Status::Loading => {
                ui.small("正在载入裁切图…");
                return;
            }
            Status::Failed(error) => {
                ui.colored_label(ui.visuals().error_fg_color, format!("裁切图：{error}"));
                return;
            }
            Status::Ready(tex) => tex,
        };
        let size = tex.size_vec2();
        let scale = (ui.available_width() / size.x).min(1.);
        let (area, resp) = ui.allocate_exact_size(size * scale, egui::Sense::drag());
        let painter = ui.painter_at(area);
        let canvas = egui::Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.));
        painter.image(tex.id(), area, canvas, Color32::WHITE);
        if resp.drag_started() {
            self.drag_start = resp.interact_pointer_pos();
        }
        if let Some((a, p)) = self.drag_start.zip(resp.interact_pointer_pos())
            && (resp.dragged() || resp.drag_stopped())
            && let Some(c) = crop_from_drag(area, a, p)
        {
            *crop = c;
        }
        if resp.drag_stopped() {
            self.drag_start = None;
        }
        let [x, y, w, h] = crop.map(|v| f32::from(v) / 10000.);
        let clip = egui::Rect::from_min_size(
            area.min + area.size() * egui::vec2(x, y),
            area.size() * egui::vec2(w, h),
        );
        painter.rect_stroke(
            clip,
            0.,
            egui::Stroke::new(2.0_f32, Color32::LIGHT_BLUE),
            egui::StrokeKind::Inside,
        );
        ui.small("在缩略图上拖出裁切区；实际构图以画布预览为准。");
    }
}

#[cfg(test)]
mod tests {
    use super::super::{App, Inspector};
    use super::*;
    use std::{
        fs,
        time::{Duration, Instant},
    };

    const TIMEOUT: Duration = Duration::from_secs(5);

    #[test]
    fn rapid_changes_coalesce_and_never_revive_stale_results() {
        // Hold the decoder's reply to exercise interleavings without timing assumptions.
        let (requests, jobs) = mpsc::sync_channel(1);
        let (done, replies) = mpsc::sync_channel(1);
        let mut preview = CropPreview {
            decoder: Some(Decoder {
                requests,
                replies,
                busy: false,
            }),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let cfg = Path::new("studio.toml");
        let pixels = || Ok(ColorImage::filled([2, 2], Color32::RED));
        let before = ctx.tex_manager().read().num_allocated();

        preview.request(&ctx, "a", cfg);
        preview.request(&ctx, "a", cfg);
        assert!(matches!(preview.status, Status::Loading));
        assert_eq!(jobs.try_recv().unwrap(), "a");
        for path in ["b", "c", "a"] {
            preview.request(&ctx, path, cfg);
        }
        assert!(jobs.try_recv().is_err());
        done.send(pixels()).unwrap();
        preview.poll(&ctx);
        assert_eq!(ctx.tex_manager().read().num_allocated(), before);
        assert_eq!(jobs.try_recv().unwrap(), "a");

        preview.request(&ctx, "b", cfg);
        preview.hide(&ctx, "b");
        done.send(Err(io::Error::other("old failure"))).unwrap();
        preview.hide(&ctx, "b");
        assert!(matches!(preview.status, Status::Idle));
        assert!(jobs.try_recv().is_err());

        preview.request(&ctx, "b", cfg);
        assert_eq!(jobs.try_recv().unwrap(), "b");
        preview.clear();
        preview.request(&ctx, "b", cfg);
        done.send(pixels()).unwrap();
        preview.poll(&ctx);
        assert_eq!(jobs.try_recv().unwrap(), "b");
        assert_eq!(ctx.tex_manager().read().num_allocated(), before);
        done.send(pixels()).unwrap();
        preview.poll(&ctx);
        assert!(matches!(preview.status, Status::Ready(_)));
        preview.clear();
        assert_eq!(ctx.tex_manager().read().num_allocated(), before);
    }

    #[test]
    fn worker_wakes_ui_and_enforces_existing_local_file_limits() {
        let dir = std::env::temp_dir().join(vk_core::config::random_id().unwrap());
        fs::create_dir(&dir).unwrap();
        fs::File::create_new(dir.join("large.png"))
            .unwrap()
            .set_len(32 * 1024 * 1024 + 1)
            .unwrap();
        image::RgbaImage::new(8193, 1)
            .save(dir.join("wide.png"))
            .unwrap();

        let ctx = egui::Context::default();
        let (wake, notified) = mpsc::channel();
        ctx.set_request_repaint_callback(move |_| {
            let _ = wake.send(thread::current().id());
        });
        let decoder = Decoder::start(ctx, &dir.join("config.toml")).unwrap();
        let fail = |path: &str| {
            decoder.requests.try_send(path.to_owned()).unwrap();
            load_error(decoder.replies.recv_timeout(TIMEOUT).unwrap().unwrap_err())
        };
        assert!(fail("https://example.invalid/x").contains("本地"));
        assert_ne!(
            notified.recv_timeout(TIMEOUT).unwrap(),
            thread::current().id()
        );
        assert!(fail("large.png").contains("32 MiB"));
        assert!(fail("wide.png").contains("超限"));
        fs::write(dir.join("broken.png"), b"broken").unwrap();
        assert!(fail("broken.png").contains("无法解码"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn wallpaper_path_can_reset_cover_after_the_clear_button() {
        clear_path_then_restore_cover(true);
    }

    #[test]
    fn wallpaper_path_can_reset_cover_after_clearing_the_text_field() {
        clear_path_then_restore_cover(false);
    }

    fn clear_path_then_restore_cover(use_clear_button: bool) {
        use super::super::{Job, theme_io::Action};
        use vk_core::{config::Preset, ipc::Request};

        let original = "not-loaded.png";
        let dir = std::env::temp_dir().join(vk_core::config::random_id().unwrap());
        let ctx = egui::Context::default();
        let (tx, jobs) = mpsc::sync_channel(8);
        let (_backend, read) = mpsc::sync_channel(1);
        let mut app = App::new(tx, read, Default::default(), dir.join("config.toml"), None);
        app.online = true;
        app.inspector = Inspector::Background;
        app.draft.background.path = original.into();
        let draw = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1220., 1650.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let click = |app: &mut App, label: &str| {
            let pos = draw(app, vec![])
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        let center = t.pos + t.galley.size() / 2.;
                        s.clip_rect.contains(center).then_some(center)
                    }
                    _ => None,
                })
                .expect(label);
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            draw(
                app,
                vec![egui::Event::PointerMoved(pos), button(true), button(false)],
            );
        };
        click(&mut app, "完整显示");
        assert_eq!(app.draft.background.wallpaper_fit, WallpaperFit::Contain);
        if use_clear_button {
            click(&mut app, "清除");
        } else {
            click(&mut app, original);
            let key = |key, modifiers| egui::Event::Key {
                key,
                modifiers,
                physical_key: None,
                pressed: true,
                repeat: false,
            };
            draw(
                &mut app,
                vec![
                    key(egui::Key::A, egui::Modifiers::COMMAND),
                    key(egui::Key::Backspace, egui::Modifiers::NONE),
                ],
            );
        }
        assert!(app.draft.background.path.is_empty());
        assert_eq!(
            app.draft.background.wallpaper_fit,
            WallpaperFit::Contain,
            "clearing the image does not silently reset the choice"
        );
        click(&mut app, "铺满裁剪");
        assert_eq!(
            app.draft.background.wallpaper_fit,
            WallpaperFit::Cover,
            "Cover must be reachable without choosing another image"
        );
        click(&mut app, "完整显示");
        assert_eq!(app.draft.background.wallpaper_fit, WallpaperFit::Cover);

        click(&mut app, "撤销");
        assert!(app.draft.background.path.is_empty());
        assert_eq!(app.draft.background.wallpaper_fit, WallpaperFit::Contain);
        click(&mut app, "撤销");
        assert_eq!(
            app.draft.background.path, original,
            "reset adds only one undo step"
        );
        click(&mut app, "重做");
        assert!(app.draft.background.path.is_empty());
        assert_eq!(app.draft.background.wallpaper_fit, WallpaperFit::Contain);
        click(&mut app, "重做");
        assert_eq!(app.draft.background.wallpaper_fit, WallpaperFit::Cover);
        assert!(app.wallpaper.decoder.is_none());
        assert!(!app.theme_io.busy() && !dir.exists());
        assert!(
            !jobs
                .try_iter()
                .any(|job| matches!(job, Job::Request(Request::Probe)))
        );
        assert!(!app.draft.to_toml().unwrap().contains("wallpaper_fit"));

        // Exercise the Studio file worker used by the actual export menu,
        // without opening the platform's destination picker.
        fs::create_dir(&dir).unwrap();
        for extension in ["json", "vktheme"] {
            let path = dir.join(format!("legacy-compatible.{extension}"));
            let preset = Preset::capture("兼容主题".into(), &app.draft);
            app.start_theme_file(
                Action::Export(path.clone(), Box::new(preset), Default::default()),
                &ctx,
            );
            let start = Instant::now();
            while app.theme_io.busy() {
                assert!(start.elapsed() < TIMEOUT);
                draw(&mut app, vec![]);
                thread::yield_now();
            }
            assert_eq!(app.theme_notice.as_deref(), Some("主题已导出。"));
            let bytes = fs::read(path).unwrap();
            let field = b"wallpaper_fit";
            assert!(!bytes.windows(field.len()).any(|w| w == field));
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn inspector_load_error_retry_and_drag_use_the_original_crop_coordinates() {
        let dir = std::env::temp_dir().join(vk_core::config::random_id().unwrap());
        fs::create_dir(&dir).unwrap();
        let ctx = egui::Context::default();
        let (tx, _) = mpsc::sync_channel(1);
        let (_, rx) = mpsc::sync_channel(1);
        let mut app = App::new(tx, rx, Default::default(), dir.join("config.toml"), None);
        app.online = true;
        app.inspector = Inspector::Background;
        app.draft.background.path = "fixture.png".into();
        app.draft.background.crop = [500, 500, 4000, 5000];
        app.error = Some("unrelated".into());

        let draw = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1220., 1650.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let click = |app: &mut App, label: &str| {
            let pos = draw(app, vec![])
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                        assert!(s.clip_rect.expand(0.5).contains_rect(rect));
                        Some(rect.center())
                    }
                    _ => None,
                })
                .expect(label);
            draw(
                app,
                vec![
                    egui::Event::PointerMoved(pos),
                    button(pos, true),
                    button(pos, false),
                ],
            );
            let start = Instant::now();
            while app.wallpaper.pending() {
                assert!(start.elapsed() < TIMEOUT);
                draw(app, vec![]);
            }
        };
        draw(&mut app, vec![]);
        assert!(app.wallpaper.decoder.is_none());
        assert_eq!(app.draft.background.wallpaper_fit, WallpaperFit::Cover);
        click(&mut app, "完整显示");
        assert_eq!(app.draft.background.wallpaper_fit, WallpaperFit::Contain);
        assert_eq!(app.draft.background.crop, [500, 500, 4000, 5000]);
        assert!(app.wallpaper.decoder.is_none());
        click(&mut app, "载入裁切图");
        assert!(matches!(app.wallpaper.status, Status::Failed(_)));
        let path = dir.join("fixture.png");
        image::RgbaImage::from_pixel(920, 360, image::Rgba([23, 91, 233, 174]))
            .save(&path)
            .unwrap();
        click(&mut app, "重试载入裁切图");
        let Status::Ready(texture) = &app.wallpaper.status else {
            panic!("did not load image")
        };
        assert_eq!(texture.size(), [460, 180]);
        let id = texture.id();
        assert_eq!(app.error.as_deref(), Some("unrelated"));
        assert_eq!(app.draft.background.crop, [500, 500, 4000, 5000]);

        fs::remove_file(path).unwrap();
        app.draft.background.dim = 17;
        let area = draw(&mut app, vec![])
            .shapes
            .iter()
            .find(|s| s.shape.texture_id() == id)
            .unwrap()
            .shape
            .visual_bounding_rect();
        let start = area.min + area.size() * 0.2;
        let end = area.min + area.size() * 0.8;
        draw(
            &mut app,
            vec![egui::Event::PointerMoved(start), button(start, true)],
        );
        draw(&mut app, vec![egui::Event::PointerMoved(end)]);
        draw(&mut app, vec![button(end, false)]);
        assert_eq!(app.draft.background.crop, [2000, 2000, 6000, 6000]);
        click(&mut app, "铺满裁剪");
        assert_eq!(app.draft.background.wallpaper_fit, WallpaperFit::Cover);
        assert_eq!(app.draft.background.crop, [2000, 2000, 6000, 6000]);
        click(&mut app, "重新载入裁切图");
        assert!(matches!(app.wallpaper.status, Status::Failed(_)));
        click(&mut app, "清除");
        assert!(matches!(app.wallpaper.status, Status::Idle));
        assert!(app.draft.background.path.is_empty());
        fs::remove_dir_all(dir).unwrap();
    }
}
