//! A Studio-only, sample-data preview. Only an explicit Apply enters the usual
//! workspace history + revision-checked draft pipeline.
use super::*;
use vk_core::monitor::{FanReading, Music, Reading, Renderer};

// Never read a user's wallpaper or bind a sample to a physical fan.
pub(super) fn prepare_sample(config: &mut Config) {
    config.background.path.clear();
    config.presets.clear();
    config.sensor = Default::default();
    for card in &mut config.cards {
        if let Some(image) = &mut card.image {
            image.clear_local_assets();
        }
        if let Some(instrument) = &mut card.instrument
            && instrument.fan_role.is_none()
        {
            // A manually named role keeps its channel binding; never replace
            // both role channels with the same generic sample fan.
            instrument.fan_id = None;
        }
    }
}

pub(super) fn sample_reading() -> Reading {
    Reading {
        cpu_name: "示例处理器".into(),
        cpu_pct: Some(42),
        cpu_temp: Some(53),
        cpu_watts: Some(47),
        gpu_name: "示例显卡".into(),
        gpu_pct: Some(64),
        gpu_temp: Some(61),
        gpu_watts: Some(137),
        ram_used: Some(18 << 30),
        ram_total: Some(32 << 30),
        vram_used: Some(4 << 30),
        vram_total: Some(12 << 30),
        up: Some(219_000),
        down: Some(8_598_000),
        clock: Some((12, 34, 56)),
        trends: [
            [22., 28., 34., 26., 45., 61., 49., 42.],
            [45., 36., 48., 66., 52., 51., 71., 64.],
            [50., 48., 53., 55., 53., 54., 58., 56.],
            [3., 1.4, 6.8, 4.4, 4.8, 7.7, 4.3, 8.598].map(|v| v * 1_000_000.),
        ]
        .map(|points| points.into_iter().map(Some).collect()),
        network_up_trend: [212., 1750., 650., 120., 2100., 920., 1350., 219.]
            .into_iter()
            .map(|v| Some(v * 1_000.))
            .collect(),
        fans: vec![FanReading {
            id: "sample".into(),
            label: "示例风扇".into(),
            rpm: Some(1560),
            duty_pct: Some(52),
            temperature_c: Some(43),
        }],
        system_watts: Some(225),
        cpu_cores: Some(12),
        cpu_mhz: Some(4520),
        gpu_mhz: Some(2160),
        memory_kind: Some("DDR5".into()),
        memory_clock_mhz: Some(3000),
        music: Some(Music {
            title: "霓虹轨道".into(),
            artist: "示例曲目".into(),
            playing: true,
            cover: Vec::new(),
        }),
        ..Default::default()
    }
}

enum Frame {
    Queued(Box<Config>),
    Rendering,
    Ready(TextureHandle),
    Failed,
}

struct Trial {
    preset: Preset,
    before: Config,
    base: DraftBase,
    same_as_draft: bool,
    blocked: Option<&'static str>,
    font_missing: bool,
    frame: Frame,
}

// Loading fonts and drawing an entire panel can take longer than a UI frame.
// Only one job can be in flight, with the latest choice queued on the UI side.
struct Worker {
    jobs: mpsc::SyncSender<(Box<Config>, PathBuf)>,
    images: mpsc::Receiver<(ColorImage, bool)>,
    busy: bool,
}

impl Worker {
    fn start(ctx: egui::Context) -> std::io::Result<Self> {
        let (jobs, requests) = mpsc::sync_channel::<(Box<Config>, PathBuf)>(1);
        let (results, images) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("vk-theme-preview".into())
            .spawn(move || {
                let mut renderer = Renderer::new();
                let reading = sample_reading();
                while let Ok((sample, root)) = requests.recv() {
                    // A manual preview may resolve only the managed TTF named by
                    // the selected theme, never an arbitrary package path.
                    let face = sample.theme_font.and_then(|id| {
                        id.load(&root, renderer.text_font_locale().to_owned())
                            .ok()
                            .map(|font| (id, font))
                    });
                    let missing = sample.theme_font.is_some() && face.is_none();
                    renderer.set_theme_font(face);
                    let pixels = renderer.render(&sample, &reading, std::path::Path::new("."), 60);
                    let image = ColorImage::from_rgba_unmultiplied([WIDTH, HEIGHT], pixels);
                    if results.send((image, missing)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            })?;
        Ok(Self {
            jobs,
            images,
            busy: false,
        })
    }
}

#[derive(Default)]
pub(super) struct Preview {
    trial: Option<Trial>,
    worker: Option<Worker>,
}

impl Preview {
    pub(super) fn is_open(&self) -> bool {
        self.trial.is_some()
    }

    pub(super) fn close(&mut self) {
        self.trial = None;
        // Keep at most one busy renderer across quick close/reopen clicks.
        if let Some(worker) = &self.worker
            && (!worker.busy || !matches!(worker.images.try_recv(), Err(mpsc::TryRecvError::Empty)))
        {
            self.worker = None;
        }
    }

    fn poll(&mut self, ctx: &egui::Context, root: &std::path::Path) {
        let Some(trial) = &mut self.trial else {
            self.close();
            return;
        };
        if let Some(worker) = &mut self.worker
            && worker.busy
        {
            let (image, missing) = match worker.images.try_recv() {
                Ok(image) => image,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.worker = None;
                    trial.frame = Frame::Failed;
                    return;
                }
            };
            worker.busy = false;
            // Switching installs a fresh Queued frame. A late reply can never
            // paint another theme, even if two presets have the same name.
            if matches!(trial.frame, Frame::Rendering) {
                trial.font_missing = missing;
                trial.frame =
                    Frame::Ready(ctx.load_texture("theme-trial", image, TextureOptions::LINEAR));
            }
        }
        if let Frame::Queued(sample) = &trial.frame {
            if self.worker.is_none() {
                self.worker = Worker::start(ctx.clone()).ok();
            }
            if let Some(worker) = &mut self.worker
                && worker
                    .jobs
                    .try_send((sample.clone(), root.to_owned()))
                    .is_ok()
            {
                worker.busy = true;
                trial.frame = Frame::Rendering;
            } else {
                self.worker = None;
                trial.frame = Frame::Failed;
            }
        }
    }
}

impl App {
    pub(super) fn open_theme_preview(&mut self, preset: &Preset) {
        let mut sample = self.draft.clone();
        preset.apply(&mut sample);
        let same_as_draft = sample == self.draft;
        let blocked = if !same_as_draft && sample.to_toml().is_err() {
            Some("应用后配置无效或过大，请先检查草稿或删减预设。")
        } else {
            None
        };
        // Only sample visuals enter the worker. A layout-only preset inherits
        // the current background and orientation, not the factory defaults.
        prepare_sample(&mut sample);
        self.theme_preview.trial = Some(Trial {
            preset: preset.clone(),
            before: self.draft.clone(),
            base: DraftBase::from_state(self.state.as_ref()),
            same_as_draft,
            blocked,
            font_missing: false,
            frame: Frame::Queued(Box::new(sample)),
        });
    }

    pub(super) fn theme_preview_dialog(
        &mut self,
        ctx: &egui::Context,
        paint: Paint,
        choices: &[&Preset],
    ) {
        self.theme_preview
            .poll(ctx, self.path.parent().unwrap_or(std::path::Path::new(".")));
        let Some(trial) = &self.theme_preview.trial else {
            return;
        };
        let index = choices.iter().position(|p| **p == trial.preset);
        let outdated = index.is_none()
            || self.draft != trial.before
            || trial.base != DraftBase::from_state(self.state.as_ref());
        let foreground_presented = self
            .state
            .as_ref()
            .and_then(|s| s.page_rotation)
            .is_some_and(|status| status.foreground_presented);
        let blocked = if outdated {
            Some("草稿或后台配置已变化，请关闭后重新预览。")
        } else if !self.online || self.state.is_none() {
            Some("离线预览 · 连接后台后才能应用。")
        } else if self.draft_conflicted() || self.draft_error.is_some() {
            Some("请先关闭预览，处理草稿冲突或应用错误。")
        } else if self.inflight
            || self.draft_base.is_some()
            || self.pending_since.is_some()
            || self.save_next
        {
            Some("等待上一笔草稿更新完成。")
        } else if trial.same_as_draft && !foreground_presented {
            Some("当前草稿已使用此主题。")
        } else {
            trial.blocked
        };
        let ready = matches!(trial.frame, Frame::Ready(_));
        let mut switch = None;
        let mut apply = false;
        let response = egui::Modal::new(egui::Id::new("theme-trial"))
            .frame(paint.group(12))
            .show(ctx, |u| {
                let screen = ctx.screen_rect();
                let width = (screen.width() - 56.).clamp(1., WIDTH as f32);
                u.set_width(width);
                u.horizontal(|u| {
                    u.label(eyebrow("主题预览", paint));
                    if let Some(i) = index {
                        u.label(eyebrow(&format!("{} / {}", i + 1, choices.len()), paint));
                    }
                    u.add(
                        egui::Label::new(RichText::new(&trial.preset.name).size(17.).strong())
                            .truncate(),
                    )
                    .on_hover_text(&trial.preset.name);
                });
                let native = egui::vec2(WIDTH as f32, HEIGHT as f32);
                let scale = (width / native.x).min((screen.height() - 180.).max(64.) / native.y);
                let (area, _) = u
                    .allocate_exact_size(egui::vec2(width, native.y * scale), egui::Sense::hover());
                let rect = egui::Rect::from_center_size(area.center(), native * scale);
                u.painter().rect_filled(rect, 4., paint.canvas);
                match &trial.frame {
                    Frame::Ready(tex) => {
                        u.painter().image(
                            tex.id(),
                            rect,
                            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                            Color32::WHITE,
                        );
                    }
                    Frame::Failed => {
                        u.painter().text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "预览失败，请关闭后重试。",
                            egui::FontId::proportional(14.),
                            paint.error,
                        );
                    }
                    Frame::Queued(_) | Frame::Rendering => {
                        egui::Spinner::new().paint_at(
                            u,
                            egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(24.)),
                        );
                    }
                }
                let caption = if trial.font_missing {
                    "主题字体已缺失或改变，示例使用默认字体。请重新导入主题。"
                } else if trial
                    .preset
                    .visual
                    .as_ref()
                    .is_some_and(|v| v.theme_font.is_some())
                {
                    if self
                        .state
                        .as_ref()
                        .and_then(|s| s.text_font)
                        .is_some_and(|s| s.custom)
                    {
                        "含主题字体。当前后台的临时字体优先，清除后生效。"
                    } else {
                        "含主题字体 · 只用于文字卡，不安装到系统。"
                    }
                } else {
                    "960 × 360 · 静态示例，不读取本地壁纸。预览不改草稿、不推送。"
                };
                u.label(eyebrow(caption, paint));
                if let Some(reason) = blocked {
                    u.colored_label(paint.warning, reason);
                } else if trial.same_as_draft {
                    u.label("返回此工作画布并暂缓自动切页，不修改或保存草稿。");
                } else {
                    let scope = if trial.preset.visual.is_some() {
                        "替换卡片、背景、主题字体和方向"
                    } else {
                        "只替换卡片"
                    };
                    let output = if self.state.as_ref().is_some_and(|s| s.mock) {
                        "模拟输出"
                    } else {
                        "实体屏输出"
                    };
                    u.label(format!("应用将{scope}，同步{output}并自动保存，可撤销。"));
                }
                u.horizontal_wrapped(|u| {
                    let can_switch = choices.len() > 1 && !outdated;
                    if let Some(i) = index {
                        for (label, target) in [
                            ("上一个", (i + choices.len() - 1) % choices.len()),
                            ("下一个", (i + 1) % choices.len()),
                        ] {
                            let button = u.add_enabled(can_switch, egui::Button::new(label));
                            workspace::focus_ring(u, &button, paint, 7);
                            if button.clicked() {
                                switch = Some(choices[target]);
                            }
                        }
                    }
                    let close = u.button("关闭预览");
                    workspace::focus_ring(u, &close, paint, 7);
                    if close.on_hover_text("Esc").clicked() {
                        u.close();
                    }
                    let button = u.add_enabled(
                        ready && blocked.is_none(),
                        egui::Button::new(RichText::new("应用到草稿").strong())
                            .fill(paint.tint(paint.control))
                            .stroke(egui::Stroke::new(1.0_f32, paint.blue)),
                    );
                    workspace::focus_ring(u, &button, paint, 7);
                    apply = button.clicked();
                });
            });
        if response.should_close() {
            self.theme_preview.close();
        } else if let Some(preset) = switch {
            self.open_theme_preview(preset);
            ctx.request_repaint();
        } else if apply {
            let name = trial.preset.name.clone();
            if trial.same_as_draft {
                // This is a runtime action on the current version, not a
                // draft change. It must not leave an intent on the next edit.
                if !self.set_page_rotation_hold(true) {
                    return;
                }
            } else {
                trial.preset.apply(&mut self.draft);
                self.pending_manual_preset = true;
            }
            self.active = 0;
            self.selected_theme = Some(name);
            self.view = View::Canvas;
            self.theme_preview.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::state;
    use super::*;
    use crate::ui::tests::click as pointer;

    // Shared runners can keep these workers off the CPU for a while;
    // only a genuine hang should fail a test.
    const WAIT_LIMIT: Duration = Duration::from_secs(120);
    const DESKTOP: [f32; 2] = [1220., 780.];
    const COMPACT: [f32; 2] = [467., 360.];

    fn studio() -> (App, egui::Context, mpsc::Receiver<Job>) {
        let (app, ctx, jobs, _) = studio_with_mock();
        (app, ctx, jobs)
    }

    fn studio_with_mock() -> (
        App,
        egui::Context,
        mpsc::Receiver<Job>,
        mpsc::SyncSender<Output>,
    ) {
        let (tx, jobs) = mpsc::sync_channel(3);
        let (reply, read) = mpsc::sync_channel(2);
        let path = std::env::temp_dir()
            .join(vk_core::config::random_id().unwrap())
            .join("studio.toml");
        let mut app = App::new(tx, read, Arc::default(), path, None);
        app.view = View::Themes;
        app.preview_demand.store(PREVIEW_OFF, Ordering::Relaxed);
        let ctx = egui::Context::default();
        if let Some(bytes) = fonts().into_iter().find_map(|p| std::fs::read(p).ok()) {
            let mut defs = FontDefinitions::default();
            defs.font_data
                .insert("theme-cjk".into(), FontData::from_owned(bytes).into());
            defs.families
                .entry(FontFamily::Proportional)
                .or_default()
                .push("theme-cjk".into());
            ctx.set_fonts(defs);
        }
        Paint::from(true, 0).apply(&ctx, true);
        (app, ctx, jobs, reply)
    }

    fn draw(
        app: &mut App,
        ctx: &egui::Context,
        size: [f32; 2],
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size.into())),
                events,
                ..Default::default()
            },
            |ctx| app.draw_workspace(ctx),
        )
    }

    fn click(app: &mut App, ctx: &egui::Context, size: [f32; 2], label: &str) {
        draw(app, ctx, size, vec![]);
        let pos = draw(app, ctx, size, vec![])
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                    assert!(
                        s.clip_rect.expand(0.5).contains_rect(rect),
                        "{label} clipped: {rect:?} / {:?}",
                        s.clip_rect
                    );
                    Some(rect.center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{label} not visible"));
        draw(app, ctx, size, pointer(pos));
    }

    fn wait_ready(app: &mut App, ctx: &egui::Context, size: [f32; 2]) {
        let start = Instant::now();
        loop {
            let output = draw(app, ctx, size, vec![]);
            let trial = app
                .theme_preview
                .trial
                .as_ref()
                .expect("dialog should stay open");
            if let Frame::Ready(tex) = &trial.frame {
                assert_eq!(tex.size(), [WIDTH, HEIGHT]);
                let rect = output
                    .shapes
                    .iter()
                    .find(|s| s.shape.texture_id() == tex.id())
                    .unwrap()
                    .shape
                    .visual_bounding_rect();
                assert!((rect.aspect_ratio() - WIDTH as f32 / HEIGHT as f32).abs() < 0.001);
                assert!(ctx.screen_rect().contains_rect(rect));
                return;
            }
            assert!(!matches!(trial.frame, Frame::Failed));
            // A shared runner can keep the preview worker off the CPU for
            // seconds; only a real hang should fail here.
            assert!(start.elapsed() < WAIT_LIMIT);
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn layout_only_export_keeps_visual_settings_without_reading_assets_or_editing_draft() {
        use vk_core::{config::WallpaperFit, image_card::ImageCard};
        let (mut app, ctx, jobs) = studio();
        let root = app.path.parent().unwrap().to_owned();
        std::fs::create_dir(&root).unwrap();
        let mut initial = state("layout-only", 12);
        initial.config.background.path = "wallpaper-does-not-exist.png".into();
        initial.config.background.wallpaper_fit = WallpaperFit::Contain;
        initial.config.cards = vec![Card {
            image: Some(ImageCard {
                path: "component-does-not-exist.png".into(),
                tint: Some([71, 90, 109]),
                rounded_clip: true,
                ..Default::default()
            }),
            ..Card::metric(Metric::Image)
        }];
        app.apply_status(initial);
        let before = app.draft.clone();
        let out = root.join("layout.vktheme");
        app.theme_path = out.to_str().unwrap().into();
        click(&mut app, &ctx, DESKTOP, "主题文件…");
        click(
            &mut app,
            &ctx,
            DESKTOP,
            "打包组件 01 · component-does-not-exist.png",
        );
        assert_eq!(app.theme_io.selected_images.len(), 1);
        click(&mut app, &ctx, DESKTOP, "只分享布局和样式");
        assert!(app.theme_io.selected_images.is_empty());
        assert!(!out.exists());
        click(&mut app, &ctx, DESKTOP, "导出当前主题");
        let start = Instant::now();
        while app.theme_io.busy() {
            draw(&mut app, &ctx, DESKTOP, vec![]);
            assert!(start.elapsed() < WAIT_LIMIT);
            thread::sleep(Duration::from_millis(3));
        }
        assert_eq!(app.theme_notice.as_deref(), Some("主题已导出。"));
        assert_eq!(app.draft, before);
        assert!(!jobs.try_iter().any(|j| matches!(j, Job::DraftUpdate(_))));
        let bytes = std::fs::read(&out).unwrap();
        assert_eq!(&bytes[..8], b"VKTHEME2");
        let (theme, asset) = vk_core::theme_package::import(&out)
            .unwrap()
            .prepare(&root)
            .unwrap();
        assert!(asset.is_none());
        assert_eq!(
            theme.visual.unwrap().background.wallpaper_fit,
            WallpaperFit::Contain
        );
        let image = theme.cards[0].image.as_ref().unwrap();
        assert!(image.path.is_empty() && image.tint == Some([71, 90, 109]) && image.rounded_clip);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn theme_file_menu_reconfirms_a_temperature_backup_after_the_rule_changes() {
        use vk_core::image_card::{ImageCard, TemperatureSwap};
        let (mut app, ctx, _) = studio();
        let root = app.path.parent().unwrap().to_owned();
        std::fs::create_dir(&root).unwrap();
        for (name, rgb) in [("main.png", [200, 31, 42]), ("warm.png", [35, 95, 211])] {
            image::RgbImage::from_pixel(2, 1, image::Rgb(rgb))
                .save(root.join(name))
                .unwrap();
        }
        let mut initial = state("choose-backup", 12);
        initial.config.cards = vec![Card {
            image: Some(ImageCard {
                path: "main.png".into(),
                temperature_swap: Some(TemperatureSwap {
                    threshold_c: 80,
                    alternate_path: "warm.png".into(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Card::metric(Metric::Image)
        }];
        app.apply_status(initial);
        let receiver = root.join("second-config");
        std::fs::create_dir(&receiver).unwrap();
        let save_to = root.join("rule-change.vktheme");
        app.theme_path = save_to.to_str().unwrap().into();
        click(&mut app, &ctx, DESKTOP, "主题文件…");
        assert!(app.theme_io.selected_backups.is_empty());
        click(&mut app, &ctx, DESKTOP, "打包组件 01 · main.png");
        assert!(app.theme_io.selected_backups.is_empty());
        click(
            &mut app,
            &ctx,
            DESKTOP,
            "另带备用 01 · warm.png · CPU ≥ 80°C",
        );
        assert_eq!(app.theme_io.selected_backups.len(), 1);

        app.draft.cards[0]
            .image
            .as_mut()
            .unwrap()
            .temperature_swap
            .as_mut()
            .unwrap()
            .threshold_c = 85;
        draw(&mut app, &ctx, DESKTOP, vec![]);
        assert!(app.theme_io.selected_backups.is_empty());
        assert_eq!(app.theme_io.selected_images.len(), 1);
        click(
            &mut app,
            &ctx,
            DESKTOP,
            "另带备用 01 · warm.png · CPU ≥ 85°C",
        );
        assert_eq!(app.theme_io.selected_backups.len(), 1);
        let before = app.draft.clone();
        click(&mut app, &ctx, DESKTOP, "导出当前主题");
        let time = Instant::now();
        while app.theme_io.busy() {
            draw(&mut app, &ctx, DESKTOP, vec![]);
            assert!(time.elapsed() < WAIT_LIMIT);
            thread::sleep(Duration::from_millis(3));
        }
        assert_eq!(app.theme_notice.as_deref(), Some("主题已导出。"));
        assert!(app.theme_io.selected_backups.is_empty());
        assert_eq!(app.draft, before);
        let (preset, plan) = vk_core::theme_package::import(&save_to)
            .unwrap()
            .prepare(&receiver)
            .unwrap();
        let rule = preset.cards[0]
            .image
            .as_ref()
            .unwrap()
            .temperature_swap
            .as_ref()
            .unwrap();
        assert_eq!(rule.threshold_c, 85);
        assert!(rule.alternate_path.starts_with("vk-theme-art-alt-"));
        plan.unwrap().save().unwrap().keep();
        assert_eq!(std::fs::read_dir(&receiver).unwrap().count(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn theme_file_menu_requires_an_explicit_gif_asset_selection() {
        use vk_core::image_card::ImageCard;
        let (mut app, ctx, _) = studio();
        let root = app.path.parent().unwrap().to_owned();
        std::fs::create_dir(&root).unwrap();
        // Ordinary one-pixel GIF; the core end-to-end test covers animation.
        std::fs::write(
            root.join("star.gif"),
            [
                71, 73, 70, 56, 57, 97, 1, 0, 1, 0, 128, 0, 0, 255, 255, 255, 0, 0, 0, 44, 0, 0, 0,
                0, 1, 0, 1, 0, 0, 2, 2, 68, 1, 0, 59,
            ],
        )
        .unwrap();
        let mut initial = state("choose-gif", 12);
        initial.config.cards = vec![Card {
            image: Some(ImageCard {
                path: "star.gif".into(),
                ..Default::default()
            }),
            ..Card::metric(Metric::Image)
        }];
        app.apply_status(initial);
        let before = app.draft.clone();
        let wait_saved = |app: &mut App| {
            let start = Instant::now();
            while app.theme_io.busy() {
                draw(app, &ctx, DESKTOP, vec![]);
                assert!(start.elapsed() < WAIT_LIMIT);
                thread::sleep(Duration::from_millis(3));
            }
            assert_eq!(app.theme_notice.as_deref(), Some("主题已导出。"));
        };
        let ordinary = root.join("unchecked.vktheme");
        app.theme_path = ordinary.to_str().unwrap().into();
        click(&mut app, &ctx, DESKTOP, "主题文件…");
        assert!(app.theme_io.selected_images.is_empty());
        click(&mut app, &ctx, DESKTOP, "导出当前主题");
        wait_saved(&mut app);
        let (plain, pending) = vk_core::theme_package::import(&ordinary)
            .unwrap()
            .prepare(&root)
            .unwrap();
        assert!(plain.cards[0].image.as_ref().unwrap().path.is_empty());
        assert!(pending.is_none());

        let with_gif = root.join("checked.vktheme");
        app.theme_path = with_gif.to_str().unwrap().into();
        click(&mut app, &ctx, DESKTOP, "主题文件…");
        click(&mut app, &ctx, DESKTOP, "打包组件 01 · star.gif");
        assert_eq!(
            app.theme_io.selected_images,
            vec![(0, "star.gif".to_owned())]
        );
        click(&mut app, &ctx, DESKTOP, "导出当前主题");
        wait_saved(&mut app);
        let (shared, pending) = vk_core::theme_package::import(&with_gif)
            .unwrap()
            .prepare(&root)
            .unwrap();
        assert!(
            shared.cards[0]
                .image
                .as_ref()
                .unwrap()
                .path
                .ends_with(".gif")
        );
        assert!(pending.is_some());
        drop(pending);
        assert!(app.theme_io.selected_images.is_empty());
        assert_eq!(app.draft, before);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn theme_font_consent_is_one_shot_and_only_apply_changes_the_canvas() {
        let (mut app, ctx, _jobs) = studio();
        let root = app.path.parent().unwrap().to_owned();
        std::fs::create_dir(&root).unwrap();
        let original = root.join("source.ttf");
        std::fs::write(
            &original,
            FontDefinitions::default().font_data["Hack"].font.as_ref(),
        )
        .unwrap();
        let mut st = state("font", 12);
        st.config.cards = vec![Card {
            text_template: "CPU 12345".into(),
            ..Card::metric(Metric::Text)
        }];
        app.apply_status(st.clone());
        let settle = |app: &mut App| {
            let start = Instant::now();
            while app.theme_io.busy() {
                draw(app, &ctx, DESKTOP, vec![]);
                assert!(start.elapsed() < WAIT_LIMIT);
                thread::sleep(Duration::from_millis(3));
            }
        };
        let select = |app: &mut App| {
            click(app, &ctx, DESKTOP, "本机 .ttf 文件的完整路径");
            draw(
                app,
                &ctx,
                DESKTOP,
                vec![egui::Event::Text(original.to_str().unwrap().into())],
            );
            assert_eq!(app.theme_io.font_path, original.to_str().unwrap());
            click(app, &ctx, DESKTOP, "我有权分发此字体，本次导出附带它");
        };
        let shared = root.join("share.vktheme");
        app.theme_path = shared.to_str().unwrap().into();
        click(&mut app, &ctx, DESKTOP, "主题文件…");
        select(&mut app);
        click(&mut app, &ctx, DESKTOP, "只分享布局和样式");
        assert!(app.theme_io.font_path.is_empty() && app.theme_io.take_font().is_none());
        click(&mut app, &ctx, DESKTOP, "只分享布局和样式");
        select(&mut app);
        // Changing the destination requires a fresh confirmation.
        app.theme_path = root.join("other.vktheme").to_str().unwrap().into();
        draw(&mut app, &ctx, DESKTOP, vec![]);
        assert!(app.theme_io.take_font().is_none());
        app.theme_path = shared.to_str().unwrap().into();
        select(&mut app);
        click(&mut app, &ctx, DESKTOP, "导出当前主题");
        settle(&mut app);
        assert_eq!(app.theme_notice.as_deref(), Some("主题已导出。"));
        assert!(app.theme_io.font_path.is_empty() && app.theme_io.take_font().is_none());
        assert_eq!(app.draft, st.config);
        std::fs::remove_file(&original).unwrap();

        click(&mut app, &ctx, DESKTOP, "主题文件…");
        click(&mut app, &ctx, DESKTOP, "导入");
        settle(&mut app);
        assert!(
            app.theme_notice
                .as_deref()
                .unwrap()
                .contains("含文字卡字体")
        );
        assert!(app.draft.theme_font.is_none());
        let preset = app.draft.presets.last().unwrap().clone();
        let key = preset.visual.as_ref().unwrap().theme_font.unwrap();
        // Reopen the accepted preset list in a clean Studio session.
        std::fs::write(&app.path, app.draft.to_toml().unwrap()).unwrap();
        st.config = Config::load(&app.path).unwrap();
        let (mut viewer, ui, _jobs) = studio();
        viewer.path = app.path.clone();
        viewer.apply_status(st.clone());
        viewer.search = preset.name;
        click(&mut viewer, &ui, DESKTOP, "预览主题");
        wait_ready(&mut viewer, &ui, DESKTOP);
        assert!(!viewer.theme_preview.trial.as_ref().unwrap().font_missing);
        assert_eq!(viewer.draft, st.config);
        click(&mut viewer, &ui, DESKTOP, "应用到草稿");
        assert_eq!(viewer.view, View::Canvas);
        assert_eq!(viewer.draft.theme_font, Some(key));
        assert!(viewer.history.available(false));
        assert!(viewer.pending_manual_preset);

        // Re-sharing a restored theme is opt-in even when no new local
        // path is needed. The actions remain reachable in a compact window.
        viewer.view = View::Themes;
        for consent in [false, true] {
            let again = root.join(format!("reshare-{consent}.vktheme"));
            viewer.theme_path = again.to_str().unwrap().into();
            click(&mut viewer, &ui, COMPACT, "主题文件…");
            if consent {
                click(
                    &mut viewer,
                    &ui,
                    COMPACT,
                    "我有权分发此字体，本次导出附带它",
                );
            }
            click(&mut viewer, &ui, COMPACT, "导出当前主题");
            let start = Instant::now();
            while viewer.theme_io.busy() {
                draw(&mut viewer, &ui, COMPACT, vec![]);
                assert!(start.elapsed() < WAIT_LIMIT);
                thread::sleep(Duration::from_millis(3));
            }
            assert_eq!(viewer.theme_notice.as_deref(), Some("主题已导出。"));
            let (sent, _) = vk_core::theme_package::import(&again)
                .unwrap()
                .prepare(&root)
                .unwrap();
            assert_eq!(sent.visual.unwrap().theme_font, consent.then_some(key));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn theme_file_menu_packs_background_and_imports_it_next_to_receiver_config() {
        let (mut app, ctx, _) = studio();
        let root = app.path.parent().unwrap().to_owned();
        let source = root.join("sender");
        let receiver = root.join("receiver");
        std::fs::create_dir_all(&source).unwrap();
        app.path = source.join("studio.toml");
        let wallpaper = source.join("original.png");
        let pixels = image::GrayAlphaImage::from_pixel(12, 7, image::LumaA([65, 173]));
        pixels.save(&wallpaper).unwrap();
        let mut st = state("package", 12);
        st.config.background.path = "original.png".into();
        st.config.cards[0].accent = [1, 3, 5, 255];
        app.apply_status(st.clone());

        let package = root.join("shared.vktheme");
        app.theme_path = package.to_str().unwrap().to_owned();
        click(&mut app, &ctx, DESKTOP, "主题文件…");
        click(&mut app, &ctx, DESKTOP, "导出当前主题");
        let settle = |app: &mut App| {
            let start = Instant::now();
            while app.theme_io.busy() {
                draw(app, &ctx, DESKTOP, vec![]);
                assert!(start.elapsed() < WAIT_LIMIT);
                thread::sleep(Duration::from_millis(3));
            }
        };
        settle(&mut app);
        assert_eq!(app.theme_notice.as_deref(), Some("主题已导出。"));
        assert!(package.is_file());
        std::fs::remove_file(&wallpaper).unwrap();

        app.path = receiver.join("studio.toml");
        app.draft.background.path.clear();
        app.draft.cards[0].accent = [3, 4, 6, 255];
        let before = app.draft.clone();
        click(&mut app, &ctx, DESKTOP, "主题文件…");
        click(&mut app, &ctx, DESKTOP, "导入");
        settle(&mut app);
        assert!(app.theme_notice.as_deref().unwrap().contains("失败"));
        assert_eq!(app.draft, before, "a failed write must not add a preset");
        assert!(!receiver.exists());

        std::fs::create_dir_all(&receiver).unwrap();
        let existing = Preset::capture("分享主题".into(), &app.draft);
        app.draft.presets.push(existing.clone());
        click(&mut app, &ctx, DESKTOP, "主题文件…");
        click(&mut app, &ctx, DESKTOP, "导入");
        let started = Instant::now();
        while app.theme_notice.as_deref() != Some("正在保存主题壁纸…") {
            assert!(app.theme_io.busy() && started.elapsed() < WAIT_LIMIT);
            draw(&mut app, &ctx, DESKTOP, vec![]);
            thread::sleep(Duration::from_millis(3));
        }
        // The worker's completed write must not replace edits made after
        // validation, before the result is observed by Studio.
        app.draft.cards[0].accent = [71, 90, 13, 255];
        app.draft.background.dim = 82;
        settle(&mut app);
        let restored = app.draft.presets.last().unwrap().clone();
        assert_eq!(restored.name, "分享主题 (2)");
        assert!(app.draft.presets.contains(&existing));
        assert_eq!(restored.cards[0].accent, [1, 3, 5, 255]);
        let path = &restored.visual.as_ref().unwrap().background.path;
        assert!(path.starts_with("vk-theme-") && path.ends_with(".png"));
        let imported = image::open(receiver.join(path)).unwrap();
        assert_eq!(imported.color(), image::ColorType::La8);
        assert_eq!(imported.as_bytes(), pixels.as_raw());
        assert_eq!(app.draft.cards[0].accent, [71, 90, 13, 255]);
        assert_eq!(app.draft.background.dim, 82);

        click(&mut app, &ctx, DESKTOP, "主题文件…");
        click(&mut app, &ctx, DESKTOP, "导入");
        settle(&mut app);
        assert_eq!(
            app.theme_notice.as_deref(),
            Some("此主题已导入，未重复添加。")
        );
        assert_eq!(app.draft.presets.last(), Some(&restored));
        assert_eq!(std::fs::read_dir(&receiver).unwrap().count(), 1);

        // Different same-name layouts can use the same file without a new
        // extraction or replacement.
        let alternate = root.join("alternate.vktheme");
        pixels.save(&wallpaper).unwrap();
        app.path = source.join("studio.toml");
        app.draft.background.path = "original.png".into();
        app.draft.cards[0].accent = [190, 5, 77, 255];
        app.theme_path = alternate.to_str().unwrap().to_owned();
        click(&mut app, &ctx, DESKTOP, "主题文件…");
        click(&mut app, &ctx, DESKTOP, "导出当前主题");
        settle(&mut app);
        assert_eq!(app.theme_notice.as_deref(), Some("主题已导出。"));
        app.path = receiver.join("studio.toml");
        app.draft.background.path.clear();
        click(&mut app, &ctx, DESKTOP, "主题文件…");
        click(&mut app, &ctx, DESKTOP, "导入");
        settle(&mut app);
        let newest = app.draft.presets.last().unwrap();
        assert_eq!(newest.name, "分享主题 (3)");
        assert_eq!(newest.cards[0].accent, [190, 5, 77, 255]);
        assert_eq!(newest.visual.as_ref().unwrap().background.path, *path);
        assert_eq!(std::fs::read_dir(&receiver).unwrap().count(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn theme_menu_shares_only_checked_static_picture_and_can_cancel_packaged_import() {
        use vk_core::image_card::ImageCard;

        let (mut app, ctx, _) = studio();
        let root = app.path.parent().unwrap().to_owned();
        let source = root.join("source");
        let receiver = root.join("receiver");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&receiver).unwrap();
        let pixels = image::RgbaImage::from_pixel(10, 4, image::Rgba([190, 27, 84, 143]));
        pixels.save(source.join("selected.png")).unwrap();
        pixels.save(source.join("unselected.png")).unwrap();
        app.path = source.join("studio.toml");
        let mut st = state("component-package", 12);
        st.config.cards = ["selected.png", "unselected.png"]
            .map(|path| Card {
                image: Some(ImageCard {
                    path: path.into(),
                    ..Default::default()
                }),
                ..Card::metric(Metric::Image)
            })
            .to_vec();
        app.apply_status(st);

        let settle = |app: &mut App| {
            let start = Instant::now();
            while app.theme_io.busy() {
                draw(app, &ctx, DESKTOP, vec![]);
                assert!(start.elapsed() < WAIT_LIMIT);
                thread::sleep(Duration::from_millis(3));
            }
        };
        let package = root.join("artwork.vktheme");
        app.theme_path = package.to_str().unwrap().to_owned();
        click(&mut app, &ctx, DESKTOP, "主题文件…");
        assert!(
            app.theme_io.selected_images.is_empty(),
            "no component is shared by default"
        );
        click(&mut app, &ctx, DESKTOP, "打包组件 01 · selected.png");
        assert_eq!(
            app.theme_io.selected_images,
            vec![(0, "selected.png".into())]
        );
        click(&mut app, &ctx, DESKTOP, "导出当前主题");
        settle(&mut app);
        assert_eq!(app.theme_notice.as_deref(), Some("主题已导出。"));
        assert!(app.theme_io.selected_images.is_empty());
        std::fs::remove_dir_all(source).unwrap();

        app.path = receiver.join("studio.toml");
        app.draft.presets.clear();
        let previous = app.draft.clone();
        click(&mut app, &ctx, DESKTOP, "主题文件…");
        click(&mut app, &ctx, DESKTOP, "导入");
        app.theme_io.cancel_import();
        settle(&mut app);
        assert_eq!(app.theme_notice.as_deref(), Some("已取消主题导入。"));
        assert_eq!(app.draft, previous);
        assert_eq!(std::fs::read_dir(&receiver).unwrap().count(), 0);

        click(&mut app, &ctx, DESKTOP, "主题文件…");
        click(&mut app, &ctx, DESKTOP, "导入");
        settle(&mut app);
        let restored = app.draft.presets.last().unwrap();
        let path = &restored.cards[0].image.as_ref().unwrap().path;
        assert!(path.starts_with("vk-theme-art-"));
        assert_eq!(
            image::open(receiver.join(path)).unwrap().into_rgba8(),
            pixels
        );
        assert!(restored.cards[1].image.as_ref().unwrap().path.is_empty());
        assert_eq!(std::fs::read_dir(&receiver).unwrap().count(), 1);
        assert_eq!(
            app.draft.cards, previous.cards,
            "import adds a preset, not an automatic apply"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn theme_menu_reimport_finds_high_suffix_after_earlier_copies_are_deleted() {
        let (mut app, ctx, _) = studio();
        let root = app.path.parent().unwrap().to_owned();
        std::fs::create_dir_all(&root).unwrap();
        app.apply_status(state("reimport", 1));
        app.draft.presets.clear();
        app.draft.cards.truncate(1);
        let package = root.join("theme.vktheme");
        let incoming = Preset::capture("Night".into(), &app.draft);
        vk_core::theme_package::export(&package, &root, incoming.clone(), &[], &[]).unwrap();
        for i in 1..=9 {
            let mut existing = incoming.clone();
            if i != 1 {
                existing.name = format!("Night ({i})");
            }
            existing.cards[0].accent = [i, 12, 34, 255];
            app.draft.presets.push(existing);
        }
        let import = |app: &mut App, path: &std::path::Path| {
            app.theme_path = path.to_str().unwrap().to_owned();
            click(app, &ctx, DESKTOP, "主题文件…");
            click(app, &ctx, DESKTOP, "导入");
            let start = Instant::now();
            while app.theme_io.busy() {
                draw(app, &ctx, DESKTOP, vec![]);
                assert!(start.elapsed() < WAIT_LIMIT);
                thread::sleep(Duration::from_millis(3));
            }
        };
        import(&mut app, &package);
        assert_eq!(app.draft.presets.last().unwrap().name, "Night (10)");
        app.draft.presets.retain(|p| p.name == "Night (10)");
        import(&mut app, &package);
        assert_eq!(app.draft.presets.len(), 1);
        assert_eq!(app.draft.presets[0].name, "Night (10)");
        assert_eq!(
            app.theme_notice.as_deref(),
            Some("此主题已导入，未重复添加。")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gallery_switch_cancel_and_apply_enter_history_and_ipc_only_once() {
        let (mut app, ctx, jobs) = studio();
        let mut st = state("preview", 8);
        st.config.sensor.interval_ms = 2500;
        st.config.display.grid_snap = true;
        st.config.display.flip = true;
        st.config.background.path = "private-sample.png".into();
        let original = st.config.clone();
        app.apply_status(st.clone());
        app.active = 2;
        app.selected_theme = Some("旧主题".into());
        let prefs = app.preferences.clone();
        let gallery = draw(&mut app, &ctx, DESKTOP, vec![]);
        let thumb = app.thumbs[0].1.id();
        let center = gallery
            .shapes
            .iter()
            .find(|s| s.shape.texture_id() == thumb)
            .unwrap()
            .shape
            .visual_bounding_rect()
            .center();
        draw(&mut app, &ctx, DESKTOP, pointer(center));
        wait_ready(&mut app, &ctx, DESKTOP);
        click(&mut app, &ctx, DESKTOP, "下一个");
        wait_ready(&mut app, &ctx, DESKTOP);
        let expected = Preset::instrument_dashboard();
        assert_eq!(app.theme_preview.trial.as_ref().unwrap().preset, expected);
        draw(
            &mut app,
            &ctx,
            DESKTOP,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!app.theme_preview.is_open());
        assert_eq!(app.active, 2);
        assert_eq!(app.selected_theme.as_deref(), Some("旧主题"));
        assert_eq!(app.preferences, prefs);
        assert!(!app.path.parent().unwrap().exists());
        assert!(!app.history.available(false));
        assert!(app.pending_since.is_none() && app.draft_base.is_none());
        assert_eq!(app.draft, original);
        assert!(jobs.try_recv().is_err());

        app.search = expected.name.clone();
        click(&mut app, &ctx, DESKTOP, "预览主题");
        wait_ready(&mut app, &ctx, DESKTOP);
        assert!(jobs.try_recv().is_err());
        click(&mut app, &ctx, DESKTOP, "应用到草稿");
        assert_eq!(app.view, View::Canvas);
        assert!(!app.theme_preview.is_open());
        expected.apply(&mut st.config);
        assert_eq!(app.draft, st.config);
        assert!(app.history.available(false));
        assert!(app.pending_since.is_some() && !app.save_next);
        // Returning to the canvas re-enables its existing live preview, not an Update.
        assert!(matches!(jobs.try_recv(), Ok(Job::WakePreview)));
        assert!(jobs.try_recv().is_err());
        app.pending_since = Some(Instant::now() - Duration::from_millis(70));
        app.poll(&ctx);
        let Job::DraftUpdate(Request::Update {
            instance,
            base,
            config,
            manual_preset: false,
        }) = jobs.try_recv().unwrap()
        else {
            panic!("expected a normal revision-checked draft update");
        };
        assert_eq!(
            (instance, base, *config),
            ("preview".into(), 8, st.config.clone())
        );
        assert!(jobs.try_recv().is_err());
        st.revision += 1;
        app.apply_draft_result(Ok(Box::new(st)));
        app.step_history(false);
        assert_eq!(app.draft, original);
        assert!(!app.history.available(false) && app.history.available(true));
    }

    #[test]
    fn same_theme_uses_versioned_runtime_hold_and_never_marks_the_next_edit() {
        use vk_core::{app_pages::AppPageRule, ipc::PageRotationStatus};
        for accepted in [true, false] {
            let (mut app, ctx, jobs, replies) = studio_with_mock();
            let mut st = state("theme-same", 8);
            let saved = Preset::capture("Same Workbench".into(), &st.config);
            let mut matched = st.config.clone();
            matched.background.solid = Some([17, 31, 48]);
            st.config.presets = vec![saved.clone(), Preset::capture("App View".into(), &matched)];
            st.config.app_pages.enabled = true;
            st.config.app_pages.rules = vec![AppPageRule {
                executable: "Player.exe".into(),
                page: "App View".into(),
            }];
            st.app_pages_ready = Some(true);
            st.page_rotation = Some(PageRotationStatus {
                held: false,
                ready: false,
                foreground_presented: false,
            });
            app.apply_status(st.clone());
            app.search = saved.name;
            click(&mut app, &ctx, DESKTOP, "预览主题");
            wait_ready(&mut app, &ctx, DESKTOP);

            // A previous Canvas texture/label does not prove current output.
            app.preview_page = Some("Previous Canvas Frame".into());
            click(&mut app, &ctx, DESKTOP, "应用到草稿");
            assert!(app.theme_preview.is_open());
            assert!(jobs.try_recv().is_err());
            app.preview_page = None;

            let status = |st| Output::Status {
                requested: Instant::now(),
                state: Box::new(st),
                stream: 0,
                frame_timing: None,
            };
            st.page_rotation.as_mut().unwrap().foreground_presented = true;
            // An external update invalidates the existing modal even when
            // its snapshot compares equal to the presently stored config.
            st.revision += 1;
            replies.send(status(st.clone())).ok().unwrap();
            click(&mut app, &ctx, DESKTOP, "应用到草稿");
            assert!(app.theme_preview.is_open());
            assert!(jobs.try_recv().is_err());
            click(&mut app, &ctx, DESKTOP, "关闭预览");
            click(&mut app, &ctx, DESKTOP, "预览主题");
            wait_ready(&mut app, &ctx, DESKTOP);
            click(&mut app, &ctx, DESKTOP, "应用到草稿");
            assert_eq!(app.view, View::Canvas);
            let commands: Vec<_> = jobs
                .try_iter()
                .filter(|j| !matches!(j, Job::WakePreview))
                .collect();
            assert!(
                matches!(commands.as_slice(), [Job::Request(Request::HoldPageRotation {
                instance, base: 9, hold: true,
            })] if instance == "theme-same")
            );
            assert!(!app.history.available(false));
            assert!(!app.history.available(true));
            assert_eq!(app.draft, st.config);
            assert!(app.draft_base.is_none() && app.pending_since.is_none());
            assert!(!app.pending_manual_preset && !app.inflight && !app.save_next);
            assert!(!app.path.parent().unwrap().exists());

            if accepted {
                let status = st.page_rotation.as_mut().unwrap();
                status.held = true;
                status.foreground_presented = false;
                replies
                    .send(Output::Ack(Box::new(st.clone())))
                    .ok()
                    .unwrap();
            } else {
                st.revision += 1;
                replies
                    .send(Output::Bad("后台或配置已变更，请重新确认轮播".into()))
                    .ok()
                    .unwrap();
                replies.send(status(st.clone())).ok().unwrap();
            }
            draw(&mut app, &ctx, DESKTOP, vec![]);
            assert_eq!(app.state.as_ref().unwrap().revision, st.revision);
            assert_eq!(app.error.is_none(), accepted);
            assert!(jobs.try_recv().is_err());

            // Click the real ordinary device setting next; Hold is not an
            // Update and must not leak an intent after either reply.
            click(&mut app, &ctx, DESKTOP, "网格吸附");
            app.pending_since = Some(Instant::now() - Duration::from_millis(70));
            app.poll(&ctx);
            let Ok(Job::DraftUpdate(Request::Update {
                base,
                config,
                manual_preset: false,
                ..
            })) = jobs.try_recv()
            else {
                panic!("the subsequent setting must be an ordinary Update");
            };
            assert_eq!(base, st.revision);
            st.config.display.grid_snap = !st.config.display.grid_snap;
            assert_eq!(*config, st.config);
            assert!(jobs.try_recv().is_err());
        }
    }

    #[test]
    fn confirm_direction_only_theme_marks_only_its_draft_update_as_manual() {
        let (mut app, ctx, jobs) = studio();
        let mut st = state("theme-direction", 8);
        st.app_pages_ready = Some(true);
        let mut mirrored = st.config.clone();
        mirrored.display.flip = !st.config.display.flip;
        let preset = Preset::capture("Theme Direction Sample".into(), &mirrored);
        st.config.presets.push(preset.clone());
        app.apply_status(st.clone());
        app.open_theme_preview(&preset);
        wait_ready(&mut app, &ctx, DESKTOP);
        assert!(jobs.try_recv().is_err());
        click(&mut app, &ctx, DESKTOP, "应用到草稿");
        app.pending_since = Some(Instant::now() - Duration::from_millis(70));
        app.poll(&ctx);
        let first = jobs.try_iter().find(|job| !matches!(job, Job::WakePreview));
        let Some(Job::DraftUpdate(Request::Update {
            base: 8,
            config,
            manual_preset: true,
            ..
        })) = first
        else {
            panic!("explicit direction-only application must override the app page");
        };
        assert_eq!(config.cards, st.config.cards);
        assert_eq!(config.background, st.config.background);
        assert_eq!(config.display.flip, mirrored.display.flip);
        st.config = *config;
        st.revision = 9;
        app.apply_draft_result(Ok(Box::new(st)));
        app.draft.display.color.gamma_pct = 120;
        app.mark_draft_edited(Instant::now() - Duration::from_millis(70));
        app.poll(&ctx);
        assert!(matches!(
            jobs.try_recv(),
            Ok(Job::DraftUpdate(Request::Update {
                base: 9,
                manual_preset: false,
                ..
            }))
        ));
    }

    #[test]
    fn offline_gallery_and_changed_base_cannot_apply_even_in_a_compact_window() {
        let (mut app, ctx, jobs) = studio();
        click(&mut app, &ctx, DESKTOP, "预览主题");
        wait_ready(&mut app, &ctx, COMPACT);
        click(&mut app, &ctx, COMPACT, "应用到草稿");
        assert!(app.theme_preview.is_open());
        app.apply_status(state("online", 3));
        click(&mut app, &ctx, COMPACT, "应用到草稿");
        assert!(app.theme_preview.is_open());
        click(&mut app, &ctx, COMPACT, "关闭预览");
        assert!(!app.theme_preview.is_open());

        click(&mut app, &ctx, DESKTOP, "预览主题");
        wait_ready(&mut app, &ctx, DESKTOP);
        app.apply_status(state("online", 4));
        click(&mut app, &ctx, DESKTOP, "应用到草稿");
        assert!(app.theme_preview.is_open());
        assert_eq!(app.draft, Config::default());
        assert!(!app.history.available(false));
        assert!(jobs.try_recv().is_err());
    }

    #[test]
    fn modal_blocks_global_undo_and_never_bypasses_a_conflicting_draft() {
        let (mut app, ctx, jobs) = studio();
        app.apply_status(state("original", 3));
        let mut previous = app.draft.clone();
        previous.display.flip = true;
        app.history
            .record(Visual::of(&previous), &app.draft, false, Instant::now());
        app.search = "双大卡".into();
        click(&mut app, &ctx, DESKTOP, "预览主题");
        wait_ready(&mut app, &ctx, DESKTOP);
        draw(
            &mut app,
            &ctx,
            DESKTOP,
            vec![egui::Event::Key {
                key: egui::Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
        );
        assert!(!app.draft.display.flip && app.history.available(false));
        app.draft_base = Some(DraftBase::Known {
            instance: "previous".into(),
            revision: 3,
        });
        click(&mut app, &ctx, DESKTOP, "应用到草稿");
        assert!(app.theme_preview.is_open() && app.draft_conflicted());
        app.draft_base = None;
        app.apply_status(state("restarted", 3));
        click(&mut app, &ctx, DESKTOP, "应用到草稿");
        assert!(app.theme_preview.is_open());
        assert_eq!(app.draft, Config::default());
        assert!(app.pending_since.is_none() && jobs.try_recv().is_err());
    }

    #[test]
    fn late_frames_cannot_paint_a_switched_or_closed_theme() {
        let (mut app, ctx, ipc) = studio();
        let (jobs, requests) = mpsc::sync_channel(1);
        let (results, images) = mpsc::sync_channel(1);
        app.theme_preview.worker = Some(Worker {
            jobs,
            images,
            busy: false,
        });
        app.draft.background.path = "never-open.png".into();
        app.draft.display.flip = true;
        app.draft.background.effect = Effect::Wave;
        let old = app.draft.clone();
        app.open_theme_preview(&old.presets[1]);
        app.theme_preview.poll(&ctx, app.path.parent().unwrap());
        let (sample, root) = requests.try_recv().unwrap();
        assert_eq!(root, app.path.parent().unwrap());
        assert_eq!(sample.cards, old.presets[1].cards);
        assert!(sample.background.path.is_empty() && sample.presets.is_empty());
        assert!(sample.display.flip);
        assert_eq!(sample.background.effect, Effect::Wave);
        let final_choice = Preset::instrument_dashboard();
        for p in [Preset::midnight_aurora(), final_choice.clone()] {
            app.open_theme_preview(&p);
            app.theme_preview.poll(&ctx, app.path.parent().unwrap());
        }
        assert!(requests.try_recv().is_err());
        let frame = || ColorImage::filled([2, 2], Color32::RED);
        let before = ctx.tex_manager().read().num_allocated();
        results.send((frame(), false)).unwrap();
        app.theme_preview.poll(&ctx, app.path.parent().unwrap());
        assert_eq!(requests.try_recv().unwrap().0.cards, final_choice.cards);
        assert!(matches!(
            app.theme_preview.trial.as_ref().unwrap().frame,
            Frame::Rendering
        ));
        app.theme_preview.close();
        results.send((frame(), false)).unwrap();
        app.theme_preview.poll(&ctx, app.path.parent().unwrap());
        assert!(!app.theme_preview.is_open());
        assert!(app.theme_preview.worker.is_none());
        assert_eq!(before, ctx.tex_manager().read().num_allocated());
        assert_eq!(old, app.draft);
        assert!(ipc.try_recv().is_err());
    }
}
