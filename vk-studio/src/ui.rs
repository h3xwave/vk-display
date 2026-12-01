mod inspector;
mod panels;
mod runtime;
#[cfg(windows)]
pub mod win;
mod workspace;
use eframe::egui::{
    self, Color32, ColorImage, FontData, FontDefinitions, FontFamily, RichText, TextureHandle,
    TextureOptions,
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use vk_core::{
    HEIGHT, RGBA_BYTES, WIDTH,
    config::{Card, Config, Effect, Metric, Preset, SensorSource, layout},
    ipc::{CheckLevel, Endpoint, FrameReader, Request, State},
    monitor::{column_guides, fonts, tiles, wallpaper_thumbnail},
};
use workspace::{Appearance, History, Paint, View, Visual, Zoom, active, dot, eyebrow};
enum Job {
    Request(Request),
    WakePreview,
    RestartMock { instance: String, demo: bool },
}
enum Output {
    Status(Box<State>),
    Sensors(vk_core::ipc::SensorPage),
    Ack(Box<State>),
    Frame(Box<[u8]>),
    Bad(String),
    Offline,
    Retry,
}
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Inspector {
    Card,
    Background,
}
struct CardDrag {
    from: usize,
    cards: Vec<Card>,
}
pub const TITLE: &str = "VK Display Studio";

pub const MONITOR_TITLE: &str = "VK Display · 输出监视窗";

pub fn launch(cfg: PathBuf, smoke: Option<PathBuf>, monitor: bool) -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(if monitor { [670., 450.] } else { [1220., 780.] })
            .with_min_inner_size(if monitor { [440., 320.] } else { [700., 540.] }),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        if monitor { MONITOR_TITLE } else { TITLE },
        options,
        Box::new(move |ctx| {
            let mut defs = FontDefinitions::default();
            if let Some(bytes) = fonts().into_iter().find_map(|p| std::fs::read(p).ok()) {
                defs.font_data
                    .insert("system-cjk".into(), FontData::from_owned(bytes).into());
                for family in [FontFamily::Proportional, FontFamily::Monospace] {
                    defs.families
                        .entry(family)
                        .or_default()
                        .push("system-cjk".into());
                }
            }
            ctx.egui_ctx.set_fonts(defs);
            let (tx, rx) = mpsc::sync_channel(12);
            let (out, read) = mpsc::sync_channel(4);
            let notify = ctx.egui_ctx.clone();
            let p = cfg.clone();
            let mut app = App::new(tx, read, cfg, smoke);
            app.monitor = monitor;
            app.clean = monitor;
            app.output_mode.store(monitor, Ordering::Relaxed);
            let mode = app.output_mode.clone();
            let demand = app.preview_demand.clone();
            ctx.egui_ctx.set_zoom_factor(f32::from(app.ui_scale) / 100.);
            let dark = app.prefers_dark(&ctx.egui_ctx);
            Paint::from(dark, app.accent).apply(&ctx.egui_ctx, dark);
            thread::Builder::new()
                .name("vk-studio-ipc".into())
                .spawn(move || worker(p, rx, out, notify, mode, demand))?;
            Ok(Box::new(app))
        }),
    )
}
struct App {
    tx: mpsc::SyncSender<Job>,
    read: mpsc::Receiver<Output>,
    path: PathBuf,
    state: Option<State>,
    draft: Config,
    texture: Option<TextureHandle>,
    view: View,
    inspector: Inspector,
    zoom: Zoom,
    clean: bool,
    monitor: bool,
    output_mode: Arc<AtomicBool>,
    preview_demand: Arc<AtomicU8>,
    ui_scale: u16,
    confirm_restart: Option<(String, bool)>,
    appearance: Appearance,
    accent: usize,
    search: String,
    selected_theme: Option<String>,
    sensor_page: Option<vk_core::ipc::SensorPage>,
    sensor_offset: usize,
    sensor_refresh: Option<Instant>,
    theme_filter: u8,
    theme_path: String,
    theme_notice: Option<String>,
    preferences: vk_core::theme_file::Preferences,
    thumbs: Vec<(Preset, TextureHandle)>,
    history: History,
    history_step: bool,
    active: usize,
    name: String,
    error: Option<String>,
    pending_since: Option<Instant>,
    inflight: bool,
    online: bool,
    save_next: bool,
    smoke: Option<PathBuf>,
    screenshot_sent: bool,
    smoke_page: usize,
    smoke_revision: Option<(u64, u64)>,
    confirm_start: bool,
    descriptor_help: bool,
    wallpaper: Option<(String, TextureHandle)>,
    crop_start: Option<egui::Pos2>,
    #[cfg(windows)]
    lhm_gpu_entry: Option<String>,
}
impl App {
    fn new(
        tx: mpsc::SyncSender<Job>,
        read: mpsc::Receiver<Output>,
        cfg: PathBuf,
        smoke: Option<PathBuf>,
    ) -> Self {
        let preferences = vk_core::theme_file::Preferences::load(&cfg);
        Self {
            tx,
            read,
            path: cfg,
            state: None,
            draft: Config::default(),
            texture: None,
            view: View::Canvas,
            inspector: Inspector::Card,
            zoom: Zoom::Fit,
            clean: false,
            monitor: false,
            output_mode: Arc::new(AtomicBool::new(false)),
            preview_demand: Arc::new(AtomicU8::new(PREVIEW_CANVAS)),
            ui_scale: runtime::ui_scale(preferences.ui_scale),
            confirm_restart: None,
            appearance: match preferences.appearance.as_deref() {
                Some("light") => Appearance::Light,
                Some("system") => Appearance::System,
                _ => Appearance::Dark,
            },
            accent: preferences
                .accent
                .unwrap_or(0)
                .min(workspace::ACCENTS.len() - 1),
            search: String::new(),
            selected_theme: None,
            sensor_page: None,
            sensor_offset: 0,
            sensor_refresh: None,
            theme_filter: 0,
            theme_path: String::new(),
            theme_notice: None,
            preferences,
            thumbs: Vec::new(),
            history: History::default(),
            history_step: false,
            active: 0,
            name: String::new(),
            error: None,
            pending_since: None,
            inflight: false,
            online: false,
            save_next: false,
            smoke,
            screenshot_sent: false,
            smoke_page: 0,
            smoke_revision: None,
            confirm_start: false,
            descriptor_help: false,
            wallpaper: None,
            crop_start: None,
            #[cfg(windows)]
            lhm_gpu_entry: None,
        }
    }
    fn send(&mut self, r: Request) -> bool {
        if self.tx.try_send(Job::Request(r)).is_ok() {
            true
        } else {
            self.error = Some("后台命令繁忙".into());
            false
        }
    }
    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(r) = self.read.try_recv() {
            match r {
                Output::Sensors(v) => {
                    if v.offset == self.sensor_offset || v.total <= self.sensor_offset {
                        self.sensor_offset = v.offset;
                        self.sensor_page = Some(v);
                    }
                }
                Output::Status(s) => {
                    if !self.inflight && self.pending_since.is_none() {
                        if self
                            .state
                            .as_ref()
                            .is_none_or(|old| old.instance != s.instance)
                            || Visual::of(&self.draft) != Visual::of(&s.config)
                        {
                            self.history = History::default();
                            self.selected_theme = None;
                        }
                        self.draft = s.config.clone();
                    }
                    self.state = Some(*s);
                    self.online = true;
                }
                Output::Ack(s) => {
                    self.inflight = false;
                    self.online = true;
                    if self.pending_since.is_none() {
                        self.draft = s.config.clone();
                    }
                    self.state = Some(*s);
                    self.error = None;
                }
                Output::Bad(e) => {
                    self.inflight = false;
                    self.error = Some(e);
                }
                Output::Offline => {
                    self.online = false;
                    self.sensor_page = None;
                    self.sensor_refresh = None;
                    self.inflight = false;
                    self.texture = None;
                }
                Output::Retry => {
                    self.inflight = false;
                    self.pending_since = Some(Instant::now());
                }
                Output::Frame(p) => {
                    let image = ColorImage::from_rgba_unmultiplied([WIDTH, HEIGHT], &p);
                    const FILTER: TextureOptions = TextureOptions {
                        minification: egui::TextureFilter::Linear,
                        ..TextureOptions::NEAREST
                    };
                    if let Some(t) = &mut self.texture {
                        t.set(image, FILTER);
                    } else {
                        self.texture = Some(ctx.load_texture("daemon_rgba", image, FILTER));
                    }
                }
            }
        }
        if self.online
            && !self.inflight
            && self
                .pending_since
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(55))
        {
            if let Some(s) = &self.state {
                let r = Request::Update {
                    instance: s.instance.clone(),
                    base: s.revision,
                    config: Box::new(self.draft.clone()),
                };
                match self.draft.validate() {
                    Ok(()) => {
                        if self.send(r) {
                            self.inflight = true;
                            self.pending_since = None;
                        }
                    }
                    Err(e) => {
                        self.error = Some(e.to_string());
                        self.pending_since = None;
                        self.save_next = false;
                    }
                }
            }
        }
        if self.online
            && self.save_next
            && !self.inflight
            && self.pending_since.is_none()
            && self.send(Request::Save)
        {
            self.save_next = false;
        }
    }
    fn launch_mock(&mut self, demo: bool) {
        let r = runtime::launch_mock_at(&self.path, demo);
        if let Err(e) = r {
            self.error = Some(format!("无法启动模拟后台：{e}"));
        }
    }
    fn preview(&mut self, ui: &mut egui::Ui, paint: Paint, available_height: f32) {
        const MARGIN: f32 = 22.;
        let height = available_height.clamp(254., 1400.);
        let pp = ui.ctx().pixels_per_point().max(0.5);
        let width = ui.available_width();
        let size = self.zoom.scale((width - MARGIN * 2. - 28.).max(1.), pp);
        let size = if self.zoom == Zoom::Fit {
            size.min((height - 80.) / 388.)
        } else {
            size
        };
        let canvas_sz = egui::vec2(size * WIDTH as f32, size * HEIGHT as f32);
        let total_w = width.max(canvas_sz.x + 28. * size + 2. * MARGIN);
        let total_h = height.max(canvas_sz.y + 28. * size + 2. * MARGIN + 25.);
        let (region, resp) =
            ui.allocate_exact_size(egui::vec2(total_w, total_h), egui::Sense::hover());
        let r = egui::Rect::from_center_size(region.center() + egui::vec2(0., 11.), canvas_sz);
        let painter = ui.painter_at(region);
        workspace::workbench(&painter, region, paint);
        workspace::bezel(&painter, r, size);
        let meta = r.expand(14. * size);
        let y = meta.top() - 15.;
        let font = egui::FontId::proportional(11.);
        painter.text(
            egui::pos2(meta.left(), y),
            egui::Align2::LEFT_CENTER,
            "VK03M · 6.2 英寸副屏",
            font,
            paint.secondary,
        );
        painter.text(
            egui::pos2(meta.right(), y),
            egui::Align2::RIGHT_CENTER,
            format!("960 × 360 · {:.0}%", size * pp * 100.),
            egui::FontId::monospace(10.),
            paint.secondary,
        );
        if let Some(t) = &self.texture {
            painter.image(
                t.id(),
                r,
                egui::Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.)),
                Color32::WHITE,
            );
            if !self.clean && self.online {
                if ui.rect_contains_pointer(r)
                    || egui::DragAndDrop::has_payload_of_type::<CardDrag>(ui.ctx())
                {
                    for x in column_guides() {
                        let x = if self.draft.display.flip {
                            WIDTH as u32 - x
                        } else {
                            x
                        };
                        let x = r.min.x + x as f32 * size;
                        painter.vline(
                            x,
                            r.y_range(),
                            egui::Stroke::new(1.0_f32, Color32::from_white_alpha(115)),
                        );
                    }
                }
                let mut dropped = None;
                for (i, b) in tiles(&self.draft).into_iter().enumerate() {
                    let b = if self.draft.display.flip {
                        b.flipped()
                    } else {
                        b
                    };
                    let q = egui::Rect::from_min_size(
                        r.min + egui::vec2(b.x as f32, b.y as f32) * size,
                        egui::vec2(b.w as f32, b.h as f32) * size,
                    );
                    let tile = ui
                        .interact(
                            q,
                            resp.id.with(("preview-card", i)),
                            egui::Sense::click_and_drag(),
                        )
                        .on_hover_cursor(egui::CursorIcon::Grab);
                    let tile = if self.smoke.is_none() {
                        tile.on_hover_text("点选卡片；拖到另一张卡片上可调整顺序")
                    } else {
                        tile
                    };
                    if tile.drag_started_by(egui::PointerButton::Primary) {
                        egui::DragAndDrop::set_payload(
                            ui.ctx(),
                            CardDrag {
                                from: i,
                                cards: self.draft.cards.clone(),
                            },
                        );
                        self.active = i;
                    }
                    let hovered_card = tile
                        .dnd_hover_payload::<CardDrag>()
                        .filter(|item| item.from != i && item.cards == self.draft.cards);
                    if hovered_card.is_some() || i == self.active || tile.hovered() {
                        let stroke = match hovered_card {
                            Some(item) if reordered(&self.draft.cards, item.from, i).is_some() => {
                                egui::Stroke::new(3.0_f32, Color32::LIGHT_GREEN)
                            }
                            Some(_) => egui::Stroke::new(3.0_f32, Color32::LIGHT_RED),
                            None => egui::Stroke::new(1.5_f32, Color32::from_rgb(133, 179, 241)),
                        };
                        painter.rect_stroke(q, 3., stroke, egui::StrokeKind::Inside);
                    }
                    if tile.clicked() {
                        self.active = i;
                        self.inspector = Inspector::Card;
                    }
                    let released = ui
                        .input(|input| input.pointer.button_released(egui::PointerButton::Primary));
                    let item = if released {
                        tile.dnd_release_payload::<CardDrag>()
                    } else {
                        None
                    };
                    if let Some(item) = item {
                        dropped = Some((item, i));
                    }
                }
                if let Some(to) = dropped.and_then(|(item, to)| {
                    move_card(&mut self.draft.cards, &item, to).then_some(to)
                }) {
                    self.active = to;
                }
            }
        } else {
            painter.rect_filled(r, 6., Color32::from_rgb(15, 23, 36));
            painter.text(
                r.center(),
                egui::Align2::CENTER_CENTER,
                "等待后台共享帧",
                egui::FontId::proportional(19.),
                Color32::from_rgb(153, 172, 204),
            );
        }
        if self.clean && self.state.as_ref().is_some_and(|s| s.black) {
            let overlay = egui::Rect::from_center_size(r.center(), egui::vec2(112., 31.));
            if ui.put(overlay, egui::Button::new("恢复推流")).clicked() {
                self.send(Request::Resume);
            }
        }
    }
    fn visual(&mut self, ui: &mut egui::Ui, paint: Paint) {
        let b = &mut self.draft.background;
        let mut load_crop = false;

        inspector::title(ui, "背景动效", paint);
        inspector::section(ui, paint, |u| {
            u.horizontal(|u| {
                u.label("效果");
                u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                    egui::ComboBox::from_id_salt("effect")
                        .width(104.)
                        .selected_text(effect(b.effect))
                        .show_ui(u, |u| {
                            for e in [
                                Effect::Off,
                                Effect::Aurora,
                                Effect::Wave,
                                Effect::Grid,
                                Effect::Stars,
                            ] {
                                u.selectable_value(&mut b.effect, e, effect(e));
                            }
                        });
                });
            });
            if b.effect != Effect::Off {
                u.separator();
                u.add(egui::Slider::new(&mut b.effect_speed, 1..=10).text("速度"));
                u.add(egui::Slider::new(&mut b.effect_opacity, 0..=100).text("透明度 %"));
                u.add(egui::Slider::new(&mut b.effect_fps, 1..=15).text("动效 FPS"));
                u.checkbox(&mut b.pause_fullscreen, "全屏时暂停动效");
            }
        });
        ui.add_space(2.);
        inspector::title(ui, "副屏底色", paint);
        inspector::section(ui, paint, |u| {
            let mut enabled = b.solid.is_some();
            if u.checkbox(&mut enabled, "自定义纯色底板").changed() {
                b.solid = enabled.then_some([14, 23, 38]);
            }
            if let Some(solid) = b.solid.as_mut() {
                u.horizontal(|u| {
                    u.color_edit_button_srgb(solid);
                    for &rgb in &[
                        [245, 245, 247],
                        [232, 238, 245],
                        [20, 20, 22],
                        [14, 23, 38],
                        [28, 20, 33],
                        [16, 29, 24],
                    ] {
                        let (r, resp) =
                            u.allocate_exact_size(egui::vec2(16., 17.), egui::Sense::click());
                        u.painter()
                            .rect_filled(r, 3., Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
                        if resp.clicked() {
                            *solid = rgb;
                        }
                    }
                });
                u.small("配置壁纸时优先显示壁纸。");
            }
            u.checkbox(&mut b.light_lcd, "浅色副屏样式");
        });
        ui.add_space(2.);
        inspector::title(ui, "画面融合", paint);
        inspector::section(ui, paint, |u| {
            u.add_enabled(
                !b.path.is_empty(),
                egui::Slider::new(&mut b.blur, 0..=20).text("壁纸模糊"),
            )
            .on_disabled_hover_text("选择本地壁纸后生效");
            u.add(egui::Slider::new(&mut b.dim, 0..=90).text("压暗 %"));
        });
        ui.add_space(2.);
        inspector::title(ui, "本地壁纸", paint);
        inspector::section(ui, paint, |ui| {
            ui.label(eyebrow("使用本地图片作为底图。", paint));
            ui.add(
                egui::TextEdit::singleline(&mut b.path)
                    .desired_width((ui.available_width() - 2.).max(30.))
                    .hint_text("本地图片路径"),
            );
            ui.horizontal_wrapped(|u| {
                #[cfg(windows)]
                if u.button("浏览…").clicked() {
                    if let Some(p) = win::choose_image() {
                        b.path = p;
                    }
                }
                if u.button("清除").clicked() {
                    b.path.clear();
                }
                if u.add_enabled(!b.path.is_empty(), egui::Button::new("载入裁切图"))
                    .clicked()
                {
                    load_crop = true;
                }
            });
            if load_crop {
                let root = self.path.parent().unwrap_or(std::path::Path::new("."));
                match wallpaper_thumbnail(&b.path, root) {
                    Ok((w, h, p)) => {
                        self.wallpaper = Some((
                            b.path.clone(),
                            ui.ctx().load_texture(
                                "crop_source",
                                ColorImage::from_rgba_unmultiplied([w, h], &p),
                                TextureOptions::LINEAR,
                            ),
                        ));
                        self.error = None;
                    }
                    Err(e) => self.error = Some(format!("裁切图：{e}")),
                }
            }
            if let Some((_, tex)) = self.wallpaper.as_ref().filter(|(path, _)| path == &b.path) {
                let size = tex.size_vec2();
                let scale = (ui.available_width() / size.x).min(1.);
                let (area, resp) = ui.allocate_exact_size(size * scale, egui::Sense::drag());
                let painter = ui.painter_at(area);
                let canvas = egui::Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.));
                painter.image(tex.id(), area, canvas, Color32::WHITE);
                if resp.drag_started() {
                    self.crop_start = resp.interact_pointer_pos();
                }
                if let Some((a, p)) = self.crop_start.zip(resp.interact_pointer_pos()) {
                    if resp.dragged() || resp.drag_stopped() {
                        if let Some(c) = crop_from_drag(area, a, p) {
                            b.crop = c;
                        }
                    }
                }
                if resp.drag_stopped() {
                    self.crop_start = None;
                }
                let [x, y, w, h] = b.crop.map(|v| f32::from(v) / 10000.);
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
                ui.small("在缩略图上拖出裁切区；后台保持屏幕比例填满。");
            }
            egui::CollapsingHeader::new("精确裁切").show(ui, |ui| {
                ui.horizontal_wrapped(|u| {
                    u.label("裁切（万分比）");
                    u.add(
                        egui::DragValue::new(&mut b.crop[0])
                            .prefix("X ")
                            .range(0..=9999)
                            .speed(25),
                    );
                    u.add(
                        egui::DragValue::new(&mut b.crop[1])
                            .prefix("Y ")
                            .range(0..=9999)
                            .speed(25),
                    );
                    let max_w = 10000 - b.crop[0];
                    let max_h = 10000 - b.crop[1];
                    b.crop[2] = b.crop[2].min(max_w);
                    b.crop[3] = b.crop[3].min(max_h);
                    u.add(
                        egui::DragValue::new(&mut b.crop[2])
                            .prefix("W ")
                            .range(1..=max_w)
                            .speed(25),
                    );
                    u.add(
                        egui::DragValue::new(&mut b.crop[3])
                            .prefix("H ")
                            .range(1..=max_h)
                            .speed(25),
                    );
                    if u.button("重置裁切").clicked() {
                        b.crop = [0, 0, 10000, 10000];
                    }
                });
            });
        });
        ui.add_space(5.);
    }
    fn device(&mut self, ui: &mut egui::Ui, paint: Paint) {
        ui.horizontal(|u| {
            u.label(RichText::new("一键环境自检").strong());
            u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                if u.button("重新检测").clicked() {
                    self.send(Request::Probe);
                }
            });
        });
        paint.group(14).corner_radius(9).show(ui, |u| {
            if let Some(s) = &self.state {
                let details = [
                    ("USB 接口识别", s.doctor.usb.clone(), s.doctor.levels.usb),
                    ("数据接口驱动", s.doctor.bulk.clone(), s.doctor.levels.bulk),
                    (
                        "MythCool 冲突检测",
                        s.doctor.official.clone(),
                        s.doctor.levels.official,
                    ),
                    (
                        "设备描述符",
                        s.doctor.descriptor.clone(),
                        s.doctor.levels.descriptor,
                    ),
                ];
                for (name, detail, level) in details {
                    u.horizontal(|u| {
                        u.vertical(|u| {
                            u.label(RichText::new(name).strong());
                            u.add(egui::Label::new(eyebrow(&detail, paint)).truncate())
                                .on_hover_text(detail);
                        });
                        u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                            let (label, color) = match level {
                                CheckLevel::Pending => ("未检查", paint.secondary),
                                CheckLevel::Ready => ("通过", paint.success),
                                CheckLevel::Attention => ("需核对", paint.warning),
                                CheckLevel::Blocked => ("阻塞", paint.error),
                            };
                            u.colored_label(color, label);
                            dot(u, color);
                        });
                    });
                    u.separator();
                }
            }
            u.horizontal(|u| {
                u.vertical(|u| {
                    u.label(RichText::new("通道安全恢复").strong());
                    u.label(eyebrow("释放句柄并等待冷却；不会调用 USB Reset。", paint));
                });
                u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                    if u.button("安全重连").clicked() {
                        self.send(Request::Reconnect);
                    }
                });
            });
        });
        ui.add_space(13.);
        if self
            .state
            .as_ref()
            .is_some_and(|s| s.doctor.descriptor_anomaly)
        {
            ui.horizontal_wrapped(|u| {
                u.colored_label(paint.warning, "检测到通用 USB 描述符异常，设备身份未确认");
                if u.button("查看安全指引").clicked() {
                    self.descriptor_help = true;
                }
            });
        }
        if self.descriptor_help {
            egui::Window::new("USB 描述符异常")
                .open(&mut self.descriptor_help)
                .collapsible(false)
                .show(ui.ctx(), |u| {
                    u.label("VID_0000&PID_0005 不能证明 VK03M 已锁死。不要用软件复位。");
                    u.label("仅在确认这条异常对应副屏后，断开副屏全部供电 30 秒，再连接复查。");
                });
        }
        if self.state.as_ref().is_some_and(|s| s.demo) {
            ui.horizontal_wrapped(|u| {
                u.label("工况演练（不操作 USB）");
                use vk_core::ipc::DemoDoctor;
                for (mode, name) in [
                    (DemoDoctor::Normal, "正常"),
                    (DemoDoctor::Conflict, "冲突"),
                    (DemoDoctor::Descriptor, "描述符异常"),
                    (DemoDoctor::Cooldown, "冷却中"),
                ] {
                    if u.button(name).clicked() {
                        self.send(Request::SimulateDoctor { mode });
                    }
                }
            });
        }
        ui.label(RichText::new("推流与传感器配置").strong());
        paint.group(14).corner_radius(9).show(ui, |ui| {
            ui.horizontal_wrapped(|u| {
                u.add(egui::Slider::new(&mut self.draft.display.fps, 1..=5).text("静态 FPS"));
                u.checkbox(&mut self.draft.display.dirty_check, "跳过相同帧");
                u.checkbox(&mut self.draft.display.clear_on_exit, "退出清黑");
                u.add(
                    egui::Slider::new(&mut self.draft.sensor.interval_ms, 1000..=5000)
                        .step_by(250.)
                        .text("采集 ms"),
                );
            });
            ui.horizontal_wrapped(|u| {
                egui::ComboBox::from_id_salt("source")
                    .selected_text(source(self.draft.sensor.source))
                    .show_ui(u, |u| {
                        for s in [
                            SensorSource::Auto,
                            SensorSource::Basic,
                            SensorSource::Hwinfo,
                            #[cfg(windows)]
                            SensorSource::Adlx,
                            #[cfg(windows)]
                            SensorSource::Nvml,
                        ] {
                            u.selectable_value(&mut self.draft.sensor.source, s, source(s));
                        }
                    });
                #[cfg(windows)]
                {
                    let current = self.state.as_ref().and_then(|s| s.autostart);
                    let label = match current {
                        Some(true) => "关闭登录自启…",
                        Some(false) => "开启登录自启…",
                        None => "配置登录自启…",
                    };
                    if u.button(label).clicked() {
                        self.confirm_start = true;
                    }
                }
                if u.button("退出后台").clicked() {
                    self.send(Request::Quit);
                }
            });
            #[cfg(windows)]
            if self.draft.sensor.source == SensorSource::Auto {
                ui.horizontal_wrapped(|u| {
                    u.label("LibreHardwareMonitor 本机备援");
                    u.add(egui::DragValue::new(&mut self.draft.sensor.lhm_port).range(0..=65535))
                        .on_hover_text("填 LHM 已配置的本机端口；0 为关闭，不会自动启动 LHM。");
                    u.label("端口（0 = 关闭）");
                    if self.draft.sensor.lhm_port != 0 {
                        let mut id = self
                            .lhm_gpu_entry
                            .clone()
                            .unwrap_or_else(|| self.draft.sensor.lhm_gpu_id.clone());
                        if u.add(
                            egui::TextEdit::singleline(&mut id)
                                .char_limit(64)
                                .hint_text("例如 /gpu-amd/0")
                                .desired_width(145.),
                        )
                        .changed()
                        {
                            self.lhm_gpu_entry = Some(id.clone());
                        }
                        let value = id.trim();
                        let valid = value.is_empty() || vk_core::config::lhm_id_valid(value);
                        if u.add_enabled(
                            valid && self.lhm_gpu_entry.is_some(),
                            egui::Button::new("应用显卡 ID"),
                        )
                        .clicked()
                        {
                            self.draft.sensor.lhm_gpu_id = value.to_owned();
                            self.lhm_gpu_entry = None;
                        }
                    }
                });
            }
            #[cfg(windows)]
            if self.draft.sensor.source == SensorSource::Adlx {
                ui.horizontal_wrapped(|u| {
                    let mut manual = self.draft.sensor.adlx_gpu_id.is_some();
                    if u.checkbox(&mut manual, "按 ADLX 显卡 ID 选择").changed() {
                        self.draft.sensor.adlx_gpu_id = manual.then_some(0);
                    }
                    if let Some(id) = self.draft.sensor.adlx_gpu_id.as_mut() {
                        u.add(egui::DragValue::new(id));
                    }
                    u.label("只有一张 AMD 卡时可自动选择；多张卡请按检测结果填写。");
                });
            }
            #[cfg(windows)]
            if self.draft.sensor.source == SensorSource::Nvml {
                ui.horizontal_wrapped(|u| {
                    let current = &mut self.draft.sensor.nvml_gpu_uuid;
                    let devices = self
                        .state
                        .as_ref()
                        .map(|s| s.reading.nvml_adapters.as_slice())
                        .unwrap_or(&[]);
                    let named = |card: &vk_core::monitor::NvmlAdapter| {
                        format!(
                            "{} · {}",
                            if card.name.is_empty() {
                                "NVIDIA GPU"
                            } else {
                                &card.name
                            },
                            card.uuid
                        )
                    };
                    let selected = if current.is_empty() {
                        "自动（仅一张 NVIDIA 显卡）".to_owned()
                    } else {
                        devices
                            .iter()
                            .find(|x| x.uuid.eq_ignore_ascii_case(current))
                            .map_or_else(|| format!("已指定：{current}"), named)
                    };
                    egui::ComboBox::from_id_salt("nvml_gpu")
                        .selected_text(selected)
                        .show_ui(u, |u| {
                            if u.selectable_label(current.is_empty(), "自动（仅一张 NVIDIA 显卡）")
                                .clicked()
                            {
                                current.clear();
                            }
                            for card in devices {
                                if u.selectable_label(
                                    card.uuid.eq_ignore_ascii_case(current),
                                    named(card),
                                )
                                .clicked()
                                {
                                    current.clone_from(&card.uuid);
                                }
                            }
                        });
                });
            }
            ui.separator();
            if let Some(s) = &self.state {
                ui.label(format!("HWiNFO：{}", s.reading.hwinfo));
                if !s.reading.lhm.is_empty() {
                    ui.label(&s.reading.lhm);
                }
                if !s.reading.nvml.is_empty() {
                    ui.label(&s.reading.nvml);
                }
                if !s.reading.adlx.is_empty() {
                    ui.label(&s.reading.adlx);
                }
                ui.label(format!("媒体：{}", s.reading.media));
            }
        });
        ui.add_space(12.);
        ui.label(RichText::new("实时传感器读数").strong());
        ui.small("上方配置决定卡片使用的数据源；各来源的原始项另列。");
        if self
            .sensor_refresh
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(1200))
            && self.send(Request::SensorPage {
                offset: self.sensor_offset,
            })
        {
            self.sensor_refresh = Some(Instant::now());
        }
        let Some(page) = &self.sensor_page else {
            ui.label("等待传感器快照…");
            return;
        };
        let mut jump = None;
        ui.horizontal(|u| {
            let size = vk_core::ipc::SensorPage::SIZE;
            if u.add_enabled(page.offset > 0, egui::Button::new("上一页"))
                .clicked()
            {
                jump = Some(page.offset.saturating_sub(size));
            }
            u.label(format!(
                "{}–{} / {}",
                if page.total == 0 { 0 } else { page.offset + 1 },
                page.offset + page.rows.len(),
                page.total
            ));
            if u.add_enabled(
                page.offset + page.rows.len() < page.total,
                egui::Button::new("下一页"),
            )
            .clicked()
            {
                jump = Some(page.offset + size);
            }
        });
        egui::Grid::new("raw_sensor_table")
            .striped(true)
            .num_columns(4)
            .show(ui, |u| {
                for h in ["来源", "分组", "指标", "读数"] {
                    u.strong(h);
                }
                u.end_row();
                for row in &page.rows {
                    u.label(&row.source);
                    u.add(egui::Label::new(&row.group).wrap());
                    u.add(egui::Label::new(&row.name).wrap());
                    u.monospace(format!("{} {}", row.value, row.unit));
                    u.end_row();
                }
            });
        if let Some(offset) = jump {
            self.sensor_offset = offset;
            self.sensor_refresh = None;
        }
    }
}
impl App {
    fn prefers_dark(&self, ctx: &egui::Context) -> bool {
        match self.appearance {
            Appearance::Dark => true,
            Appearance::Light => false,
            Appearance::System => ctx.system_theme() != Some(egui::Theme::Light),
        }
    }
    fn draw_workspace(&mut self, ctx: &egui::Context) {
        self.poll(ctx);
        if self.view != View::Themes {
            self.thumbs.clear();
        }
        let before = self.draft.clone();
        let dark = match self.appearance {
            Appearance::Dark => true,
            Appearance::Light => false,
            Appearance::System => ctx.system_theme() != Some(egui::Theme::Light),
        };
        let paint = Paint::from(dark, self.accent);
        if self.monitor {
            egui::TopBottomPanel::top("monitor-header")
                .frame(paint.panel(paint.sidebar, 9))
                .show(ctx, |u| {
                    u.horizontal(|u| {
                        u.heading("输出监视窗");
                        u.label(eyebrow("软件输出 · 不代表实体屏回读", paint));
                    });
                });
            egui::TopBottomPanel::bottom("monitor-controls")
                .frame(paint.panel(paint.sidebar, 9))
                .show(ctx, |u| {
                    u.horizontal_wrapped(|u| {
                        let paused = self.state.as_ref().is_some_and(|s| s.paused || s.black);
                        if u.add_enabled(
                            self.online,
                            egui::Button::new(if paused {
                                "恢复推流"
                            } else {
                                "暂停推流"
                            }),
                        )
                        .clicked()
                        {
                            self.send(if paused {
                                Request::Resume
                            } else {
                                Request::Pause
                            });
                        }
                        if u.add_enabled(self.online, egui::Button::new("安全重连"))
                            .clicked()
                        {
                            self.send(Request::Reconnect);
                        }
                        if let Some(state) = self.state.as_ref().filter(|_| self.online) {
                            let mut selected = None;
                            u.menu_button("切换主题", |u| {
                                for p in state
                                    .config
                                    .presets
                                    .iter()
                                    .chain(Preset::reference_themes().iter())
                                {
                                    if u.button(&p.name).clicked() {
                                        selected = Some(p.clone());
                                        u.close();
                                    }
                                }
                            });
                            if let Some(p) = selected {
                                let mut cfg = state.config.clone();
                                p.apply(&mut cfg);
                                self.send(Request::Update {
                                    instance: state.instance.clone(),
                                    base: state.revision,
                                    config: Box::new(cfg),
                                });
                            }
                        }
                        if u.button("打开编辑器").clicked() {
                            if let Ok(exe) = std::env::current_exe() {
                                let _ = std::process::Command::new(exe)
                                    .arg("--config")
                                    .arg(&self.path)
                                    .spawn();
                            }
                        }
                    });
                });
            egui::CentralPanel::default()
                .frame(paint.panel(paint.canvas, 0))
                .show(ctx, |u| {
                    let h = u.available_height();
                    self.preview(u, paint, h);
                });
            self.schedule_workspace(ctx);
            return;
        }

        let before_style = (
            self.appearance,
            self.accent,
            ctx.style().visuals.dark_mode,
            self.ui_scale,
        );
        if before_style.2 != dark {
            paint.apply(ctx, dark);
        }
        self.history_step = false;
        if self.online && !ctx.wants_keyboard_input() {
            let undo = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Z);
            let redo = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Y);
            let redo_alt = egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::Z,
            );
            if ctx.input_mut(|i| i.consume_shortcut(&redo) || i.consume_shortcut(&redo_alt)) {
                self.step_history(true);
            } else if ctx.input_mut(|i| i.consume_shortcut(&undo)) {
                self.step_history(false);
            }
        }
        egui::TopBottomPanel::top("studio-title")
            .exact_height(42.)
            .frame(paint.panel(paint.sidebar, 9))
            .show(ctx, |ui| {
                ui.horizontal(|u| {
                    let (r, _) = u.allocate_exact_size(egui::vec2(24., 24.), egui::Sense::hover());
                    u.painter().rect_filled(r, 6., paint.blue);
                    let glyph = egui::Rect::from_center_size(
                        r.center() - egui::vec2(0., 1.),
                        egui::vec2(13., 8.),
                    );
                    let ink = egui::Stroke::new(1.35_f32, Color32::WHITE);
                    u.painter()
                        .rect_stroke(glyph, 1., ink, egui::StrokeKind::Inside);
                    u.painter().hline(
                        (r.center().x - 3.)..=(r.center().x + 3.),
                        r.center().y + 5.,
                        ink,
                    );
                    u.label(RichText::new("VK Display Studio").strong());
                    if u.available_width() > 680. {
                        u.label(eyebrow("STUDIO 2.0", paint));
                    }
                    u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                        if !self.online {
                            if u.button("启动模拟后台").clicked() {
                                self.launch_mock(false);
                            }
                            if u.button("故障演练").clicked() {
                                self.launch_mock(true);
                            }
                        }
                        u.menu_button("应用外观", |u| {
                            u.label("界面缩放（不改变副屏输出）");
                            u.horizontal_wrapped(|u| {
                                for scale in runtime::UI_SCALES {
                                    u.selectable_value(
                                        &mut self.ui_scale,
                                        scale,
                                        format!("{scale}%"),
                                    );
                                }
                            });
                            u.separator();
                            for (option, text) in [
                                (Appearance::System, "跟随系统"),
                                (Appearance::Light, "浅色"),
                                (Appearance::Dark, "深色"),
                            ] {
                                if u.selectable_value(&mut self.appearance, option, text)
                                    .clicked()
                                {
                                    u.close();
                                }
                            }
                            u.separator();
                            u.label("应用强调色");
                            u.horizontal_wrapped(|u| {
                                for (i, (name, [r, g, b])) in
                                    workspace::ACCENTS.into_iter().enumerate()
                                {
                                    let color = Color32::from_rgb(r, g, b);
                                    if u.add(
                                        egui::Button::new(
                                            RichText::new(name).color(Color32::WHITE),
                                        )
                                        .fill(color)
                                        .selected(self.accent == i),
                                    )
                                    .clicked()
                                    {
                                        self.accent = i;
                                        u.close();
                                    }
                                }
                            });
                        });
                    });
                });
            });
        if (self.appearance, self.accent, self.ui_scale)
            != (before_style.0, before_style.1, before_style.3)
        {
            let dark = self.appearance == Appearance::Dark
                || self.appearance == Appearance::System
                    && ctx.system_theme() != Some(egui::Theme::Light);
            Paint::from(dark, self.accent).apply(ctx, dark);
            let mut prefs = self.preferences.clone();
            prefs.appearance = Some(
                match self.appearance {
                    Appearance::Dark => "dark",
                    Appearance::Light => "light",
                    Appearance::System => "system",
                }
                .into(),
            );
            prefs.accent = Some(self.accent);
            prefs.ui_scale = Some(self.ui_scale);
            if self.ui_scale != before_style.3 {
                ctx.set_zoom_factor(f32::from(self.ui_scale) / 100.);
            }
            match prefs.save(&self.path) {
                Ok(()) => self.preferences = prefs,
                Err(e) => self.error = Some(format!("外观保存失败：{e}")),
            }
        }
        let width = ctx.screen_rect().width();
        let compact = width <= 950.;
        let sidebar = if width <= 1180. { 185. } else { 222. };
        let inspector = if width <= 1180. { 256. } else { 282. };
        egui::TopBottomPanel::bottom("studio-status")
            .exact_height(28.)
            .frame(paint.panel(paint.sidebar, 6))
            .show(ctx, |u| self.global_status(u, paint));
        if compact {
            egui::TopBottomPanel::top("studio-nav-compact")
                .exact_height(49.)
                .frame(paint.panel(paint.sidebar, 5))
                .show(ctx, |u| {
                    let w = (u.available_width() - 2. * u.spacing().item_spacing.x) / 3.;
                    u.horizontal(|u| {
                        for v in View::ALL {
                            if workspace::nav(u, v, self.view == v, w, paint).clicked() {
                                self.view = v;
                            }
                        }
                    });
                });
        } else {
            egui::SidePanel::left("studio-sidebar")
                .resizable(false)
                .exact_width(sidebar)
                .frame(paint.panel(paint.sidebar, 12))
                .show(ctx, |u| self.sidebar(u, paint));
        }
        egui::TopBottomPanel::top("workspace-toolbar")
            .exact_height(62.)
            .frame(paint.panel(paint.inspector, 11))
            .show(ctx, |u| self.workspace_header(u, paint));
        if self.view == View::Canvas && !compact && !self.clean {
            egui::SidePanel::right("studio-inspector")
                .resizable(false)
                .exact_width(inspector)
                .frame(paint.panel(paint.inspector, 15))
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt(("inspector_scroll", self.inspector))
                        .show(ui, |ui| self.inspector_ui(ui, paint));
                });
        }
        if self.view == View::Canvas {
            egui::TopBottomPanel::top("canvas-header")
                .exact_height(54.)
                .frame(paint.panel(paint.inspector, 11))
                .show(ctx, |ui| self.canvas_top(ui, paint));
            if !compact {
                egui::TopBottomPanel::bottom("canvas-output")
                    .exact_height(42.)
                    .frame(paint.panel(paint.sidebar, 7))
                    .show(ctx, |u| self.output_bar(u, paint));
                if !self.clean {
                    egui::TopBottomPanel::bottom("canvas-dock")
                        .frame(paint.panel(paint.inspector, 12))
                        .show(ctx, |u| self.canvas_dock(u, paint));
                }
            }
        }
        egui::CentralPanel::default()
            .frame(paint.panel(paint.canvas, 0))
            .show(ctx, |u| match self.view {
                View::Canvas if !compact => {
                    let height = u.available_height();
                    egui::ScrollArea::both()
                        .id_salt("canvas_stage")
                        .auto_shrink([false, false])
                        .scroll_source(egui::scroll_area::ScrollSource {
                            drag: false,
                            ..Default::default()
                        })
                        .show(u, |u| self.preview(u, paint, height));
                }
                View::Canvas => {
                    egui::ScrollArea::vertical()
                        .id_salt("compact_canvas")
                        .show(u, |u| {
                            egui::ScrollArea::horizontal()
                                .id_salt("compact_canvas_preview")
                                .scroll_source(egui::scroll_area::ScrollSource {
                                    drag: false,
                                    ..Default::default()
                                })
                                .show(u, |u| self.preview(u, paint, 315.));
                            if !self.clean {
                                paint
                                    .panel(paint.inspector, 12)
                                    .show(u, |u| self.canvas_dock(u, paint));
                            }
                            paint
                                .panel(paint.sidebar, 9)
                                .show(u, |u| self.output_bar(u, paint));
                            if !self.clean {
                                paint
                                    .panel(paint.inspector, 15)
                                    .show(u, |u| self.inspector_ui(u, paint));
                            }
                        });
                }
                view => {
                    egui::ScrollArea::vertical()
                        .id_salt(("workspace_scroll", view))
                        .show(u, |u| {
                            egui::Frame::new()
                                .inner_margin(24)
                                .show(u, |ui| match view {
                                    View::Themes => self.themes(ui, paint),
                                    View::Device => {
                                        self.device_overview(ui, paint);
                                        if self.online {
                                            self.device(ui, paint);
                                        }
                                    }
                                    _ => unreachable!(),
                                });
                        });
                }
            });
        if self.confirm_start {
            #[cfg(windows)]
            egui::Window::new("确认登录自启")
                .collapsible(false)
                .show(ctx, |u| {
                    let enabled = self.state.as_ref().and_then(|s| s.autostart) == Some(true);
                    u.label(if enabled {
                        "将删除本配置对应的 VK Display 登录任务。"
                    } else {
                        "将为当前用户注册登录任务，使用当前后台模式和配置，不申请管理员权限。"
                    });
                    if self.state.as_ref().is_some_and(|s| !s.mock) && !enabled {
                        u.colored_label(
                            Color32::YELLOW,
                            "此后台为 USB 模式，下一次登录会连接实体屏。",
                        );
                    }
                    u.horizontal(|u| {
                        if u.button("确认").clicked() {
                            self.send(Request::Autostart { enable: !enabled });
                            self.confirm_start = false;
                        }
                        if u.button("取消").clicked() {
                            self.confirm_start = false;
                        }
                    });
                });
        }
        self.restart_dialog(ctx);
        const SMOKE_ACCENT: [u8; 4] = [90, 200, 250, 255];
        // The GUI regression drives the same edit queue as a color-picker action,
        // then waits for both the saved revision and the newly rendered frame.
        if self.smoke.is_some() && self.texture.is_some() && self.smoke_revision.is_none() {
            if let Some(st) = self.state.as_ref().filter(|_| self.online) {
                if let Some(card) = self.draft.cards.first_mut() {
                    self.smoke_revision = Some((st.revision, st.frame_no));
                    card.accent = SMOKE_ACCENT;
                }
            }
        }
        if before != self.draft {
            let now = Instant::now();
            if !self.history_step && self.draft.validate().is_ok() {
                self.history.record(
                    Visual::of(&before),
                    &self.draft,
                    ctx.input(|i| i.pointer.primary_down()),
                    now,
                );
            }
            self.pending_since = Some(now);
        }
        if !ctx.input(|i| i.pointer.primary_down()) {
            self.history.end_gesture();
        }
        if let Some(p) = &self.smoke {
            let done =
                self.smoke_revision
                    .zip(self.state.as_ref())
                    .is_some_and(|((rev, frame), st)| {
                        st.revision > rev
                            && st.frame_no > frame
                            && st.persisted
                            && st
                                .config
                                .cards
                                .first()
                                .is_some_and(|c| c.accent == SMOKE_ACCENT)
                    });
            if done && !self.screenshot_sent {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
                self.screenshot_sent = true;
            }
            for e in ctx.input(|i| i.events.clone()) {
                if let egui::Event::Screenshot { image, .. } = e {
                    let bytes = image
                        .pixels
                        .iter()
                        .flat_map(|x| x.to_array())
                        .collect::<Vec<_>>();
                    let shot = if self.smoke_page == 0 {
                        p.clone()
                    } else {
                        let page = ["", "background", "themes", "device"][self.smoke_page];
                        let stem = p.file_stem().unwrap_or_default().to_string_lossy();
                        p.with_file_name(format!("{stem}-{page}.png"))
                    };
                    if let Err(e) = image::save_buffer(
                        shot,
                        &bytes,
                        image.width() as u32,
                        image.height() as u32,
                        image::ColorType::Rgba8,
                    ) {
                        eprintln!("{e}");
                    }
                    self.smoke_page += 1;
                    if self.smoke_page == 4 {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    } else {
                        let (view, inspector) = [
                            (View::Canvas, Inspector::Card),
                            (View::Canvas, Inspector::Background),
                            (View::Themes, Inspector::Card),
                            (View::Device, Inspector::Card),
                        ][self.smoke_page];
                        self.view = view;
                        self.inspector = inspector;
                        self.screenshot_sent = false;
                        ctx.request_repaint();
                    }
                    break;
                }
            }
        }
        self.schedule_workspace(ctx);
    }

    fn schedule_workspace(&mut self, ctx: &egui::Context) {
        let mode_changed = self.output_mode.swap(self.clean, Ordering::Relaxed) != self.clean;
        let next = if ctx.input(|i| i.viewport().minimized == Some(true)) {
            PREVIEW_OFF
        } else if self.monitor || self.view == View::Canvas {
            PREVIEW_CANVAS
        } else {
            PREVIEW_OFF
        };
        if self.preview_demand.swap(next, Ordering::Relaxed) != next || mode_changed {
            let _ = self.tx.try_send(Job::WakePreview);
        }
        if let Some(start) = self.pending_since.filter(|_| self.online && !self.inflight) {
            ctx.request_repaint_after(
                Duration::from_millis(55)
                    .saturating_sub(start.elapsed())
                    .max(Duration::from_millis(12)),
            );
        }
    }
}
impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.draw_workspace(ctx);
    }
}

fn effect(x: Effect) -> &'static str {
    match x {
        Effect::Off => "关闭",
        Effect::Grid => "网格",
        Effect::Stars => "星点",
        Effect::Wave => "柔光波浪",
        Effect::Aurora => "流体极光",
    }
}
fn source(x: SensorSource) -> &'static str {
    match x {
        SensorSource::Auto => "自动",
        SensorSource::Basic => "系统基础",
        SensorSource::Hwinfo => "优先 HWiNFO",
        SensorSource::Adlx => "AMD ADLX（直连）",
        SensorSource::Nvml => "NVIDIA NVML（直连）",
    }
}
const PREVIEW_OFF: u8 = 0;
const PREVIEW_CANVAS: u8 = 1;
const STATUS_PERIOD: Duration = Duration::from_millis(500);
const ACTIVE_FRAME: Duration = Duration::from_millis(45);
const IDLE_FRAME: Duration = Duration::from_millis(125);
const OFFLINE_PERIOD: Duration = Duration::from_millis(500);

fn frame_period(connected: bool, shown: bool, active: bool) -> Option<Duration> {
    (connected && shown).then_some(if active { ACTIVE_FRAME } else { IDLE_FRAME })
}

fn worker(
    path: PathBuf,
    rx: mpsc::Receiver<Job>,
    tx: mpsc::SyncSender<Output>,
    ctx: egui::Context,
    output_mode: Arc<AtomicBool>,
    demand: Arc<AtomicU8>,
) {
    let mut map: Option<(String, FrameReader)> = None;
    let mut seq = 0;
    let mut buf = vec![0; RGBA_BYTES];
    let mut status_at = Instant::now();
    let mut frame_at = status_at;
    let mut fast_until = status_at;
    let mut animated = false;
    let mut connected = false;
    let notify = |o| {
        if tx.try_send(o).is_ok() {
            ctx.request_repaint();
        }
    };
    loop {
        let shown = demand.load(Ordering::Relaxed) == PREVIEW_CANVAS;
        let deadline = if connected && shown {
            status_at.min(frame_at)
        } else {
            status_at
        };
        let job = match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(x) => Some(x),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        let ep = match Endpoint::client(&path) {
            Ok(e) => e,
            Err(_) => {
                if connected || matches!(job, Some(Job::Request(_) | Job::RestartMock { .. })) {
                    notify(Output::Offline);
                }
                connected = false;
                map = None;
                seq = 0;
                status_at = Instant::now() + OFFLINE_PERIOD;
                continue;
            }
        };
        match job {
            Some(Job::Request(r)) => {
                let save = matches!(r, Request::Save);
                if matches!(
                    r,
                    Request::Update { .. } | Request::Pause | Request::Resume | Request::Black
                ) {
                    frame_at = Instant::now();
                    fast_until = frame_at + Duration::from_millis(300);
                }
                match ep.send(r) {
                    Ok(v) if v.ok => {
                        if let Some(sensors) = v.sensors {
                            notify(Output::Sensors(sensors));
                        }
                        if let Some(s) = v.state {
                            if tx.send(Output::Ack(Box::new(s))).is_err() {
                                return;
                            }
                            ctx.request_repaint();
                        } else if save {
                            notify(Output::Retry);
                        }
                    }
                    Ok(v) => notify(Output::Bad(
                        v.error.unwrap_or_else(|| "后台拒绝请求".into()),
                    )),
                    Err(e) => {
                        notify(Output::Bad(format!("后台通信失败：{e}")));
                        notify(Output::Offline);
                        connected = false;
                        map = None;
                        seq = 0;
                    }
                }
            }
            Some(Job::WakePreview) => {
                frame_at = Instant::now();
            }
            Some(Job::RestartMock { instance, demo }) => {
                match restart_mock(&ep, &path, instance, demo) {
                    Ok(()) => {
                        notify(Output::Offline);
                        connected = false;
                        map = None;
                        seq = 0;
                    }
                    Err(e) => notify(Output::Bad(e)),
                }
                status_at = Instant::now();
            }
            None => {}
        }
        if Instant::now() >= status_at {
            match ep.send(Request::State) {
                Ok(v) if v.ok => {
                    if let Some(s) = v.state {
                        animated =
                            !s.paused && !s.black && s.config.background.effect != Effect::Off;
                        notify(Output::Status(Box::new(s)));
                        connected = true;
                    }
                }
                _ => {
                    if connected {
                        notify(Output::Offline);
                    }
                    connected = false;
                    map = None;
                    seq = 0;
                }
            }
            status_at = Instant::now() + STATUS_PERIOD;
        }
        let shown = demand.load(Ordering::Relaxed) == PREVIEW_CANVAS;
        if let Some(period) =
            frame_period(connected, shown, animated || Instant::now() < fast_until)
            && Instant::now() >= frame_at
        {
            let query = if output_mode.load(Ordering::Relaxed) {
                Request::OutputFrame
            } else {
                Request::Frame
            };
            match ep.send(query) {
                Ok(v) if v.ok => {
                    if let Some(id) = v.frame_id {
                        if map.as_ref().is_none_or(|(a, _)| a != &id) {
                            map = FrameReader::open(ep.root(), &id).ok().map(|r| (id, r));
                            seq = 0;
                        }
                        if let Some((_, reader)) = &map {
                            if let Ok(Some(n)) = reader.read(seq, &mut buf) {
                                if tx
                                    .try_send(Output::Frame(buf.clone().into_boxed_slice()))
                                    .is_ok()
                                {
                                    seq = n;
                                    ctx.request_repaint();
                                }
                            }
                        }
                    }
                }
                Ok(v) => {
                    if let Some(e) = v.error {
                        notify(Output::Bad(e));
                    }
                }
                Err(_) => {}
            }
            frame_at = Instant::now() + period;
        } else if !shown {
            map = None;
            seq = 0;
        }
    }
}

fn restart_mock(
    ep: &Endpoint,
    path: &std::path::Path,
    instance: String,
    demo: bool,
) -> Result<(), String> {
    let response = ep
        .send(Request::QuitMock {
            instance: instance.clone(),
        })
        .map_err(|_| "未确认模拟后台已退出，未启动新后台。".to_owned())?;
    if !response.ok {
        return Err(response
            .error
            .unwrap_or_else(|| "后台没有接受模拟重启。".to_owned()));
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match ep.send(Request::State) {
            Err(_) => {
                return runtime::launch_mock_at(path, demo)
                    .map_err(|e| format!("模拟后台退出后无法启动：{e}"));
            }
            Ok(response)
                if response
                    .state
                    .as_ref()
                    .is_some_and(|s| s.instance != instance) =>
            {
                return Err("已有另一个后台启动，未启动重复进程。".into());
            }
            _ => thread::sleep(Duration::from_millis(50)),
        }
    }
    Err("旧模拟后台未及时退出，未启动重复进程。".into())
}

#[cfg(test)]
#[test]
fn preview_cadence_backs_off_and_retains_interactive_rate() {
    assert_eq!(frame_period(false, true, true), None);
    assert_eq!(frame_period(true, false, true), None);
    assert_eq!(frame_period(true, true, false), Some(IDLE_FRAME));
    assert_eq!(frame_period(true, true, true), Some(ACTIVE_FRAME));
}

fn move_card(cards: &mut Vec<Card>, item: &CardDrag, to: usize) -> bool {
    if item.cards != *cards {
        return false;
    }
    let Some(next) = reordered(cards, item.from, to) else {
        return false;
    };
    *cards = next;
    true
}
fn with_span(cards: &[Card], index: usize, span: u8) -> Option<Vec<Card>> {
    if !(1..=3).contains(&span) {
        return None;
    }
    let mut next = cards.to_vec();
    next.get_mut(index)?.span = span;
    (layout(&next).1 <= 4).then_some(next)
}

fn reordered(cards: &[Card], from: usize, to: usize) -> Option<Vec<Card>> {
    if from >= cards.len() || to >= cards.len() || from == to {
        return None;
    }
    let mut next = cards.to_vec();
    let card = next.remove(from);
    next.insert(to, card);
    (layout(&next).1 <= 4).then_some(next)
}

fn crop_from_drag(r: egui::Rect, a: egui::Pos2, b: egui::Pos2) -> Option<[u16; 4]> {
    let norm = |v: f32, min: f32, d: f32| ((v - min) * 10000. / d).round().clamp(0., 10000.) as u16;
    if r.width() <= 0. || r.height() <= 0. {
        return None;
    }
    let (ax, bx) = (norm(a.x, r.min.x, r.width()), norm(b.x, r.min.x, r.width()));
    let (ay, by) = (
        norm(a.y, r.min.y, r.height()),
        norm(b.y, r.min.y, r.height()),
    );
    let (w, h) = (ax.abs_diff(bx), ay.abs_diff(by));
    if w < 20 || h < 20 {
        return None;
    }
    Some([ax.min(bx), ay.min(by), w, h])
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gallery_thumbnails_stay_in_bounds_and_reflow_on_narrow_windows() {
        use egui::Shape;
        fn find(s: &Shape, r: &mut Vec<egui::Rect>) {
            match s {
                Shape::Rect(shape) if shape.fill == Color32::from_rgb(18, 24, 37) => {
                    r.push(shape.rect)
                }
                Shape::Vec(children) => children.iter().for_each(|child| find(child, r)),
                _ => {}
            }
        }
        for width in [700.0, 1220.0] {
            let (tx, _) = mpsc::sync_channel(4);
            let (_, rx) = mpsc::sync_channel(4);
            let mut app = App::new(tx, rx, PathBuf::new(), None);
            app.online = true;
            app.view = View::Themes;
            let ctx = egui::Context::default();
            Paint::from(true, 0).apply(&ctx, true);
            let result = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 780.),
                    )),
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            );
            let mut thumbnails = Vec::new();
            for shape in result.shapes {
                find(&shape.shape, &mut thumbnails);
            }
            assert_eq!(thumbnails.len(), 9);
            assert!(
                thumbnails
                    .iter()
                    .all(|r| r.left() > 20. && r.right() < width - 5.),
                "{thumbnails:?}"
            );
            assert_eq!(thumbnails[0].top(), thumbnails[1].top());
            assert!(thumbnails[2].top() > thumbnails[0].bottom());
            assert_eq!(thumbnails[2].top(), thumbnails[3].top());
        }
    }
    #[test]
    fn native_views_and_compact_inspector_fit_within_their_viewports() {
        let (tx, _) = mpsc::sync_channel(4);
        let (_, read) = mpsc::sync_channel(4);
        let mut app = App::new(tx, read, PathBuf::new(), None);
        app.online = true;
        let ctx = egui::Context::default();
        app.texture = Some(ctx.load_texture(
            "mock off-device",
            ColorImage::filled([960, 360], Color32::RED),
            TextureOptions::NEAREST,
        ));
        for width in [467.0, 700.0, 1220.0] {
            for view in View::ALL {
                app.view = view;
                for inspector in [Inspector::Card, Inspector::Background] {
                    app.inspector = inspector;
                    let out = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, 740.),
                            )),
                            ..Default::default()
                        },
                        |ctx| app.draw_workspace(ctx),
                    );
                    assert!(out.shapes.len() > 20);
                    let footer_in_bounds = out.shapes.iter().any(|p| {
                        if let egui::Shape::Rect(rect) = &p.shape {
                            rect.fill == Paint::from(true, 0).card
                                && rect.rect.right() < 222.
                                && rect.rect.top() > 550.
                                && rect.rect.bottom() < 717.
                        } else {
                            false
                        }
                    });
                    if width > 950. {
                        assert!(
                            footer_in_bounds,
                            "sidebar footer must stay visible on {view:?} at {width}px"
                        );
                    }
                    let visible = out
                        .shapes
                        .iter()
                        .filter(|p| p.clip_rect.is_finite())
                        .count();
                    assert!(
                        visible > 18,
                        "{view:?} should have visible surface geometry"
                    );
                    assert!(app.draft.validate().is_ok());
                }
            }
        }
    }
    #[test]
    fn column_guides_match_the_preview_gutters_after_flip() {
        let c = Config {
            cards: vec![Card::metric(Metric::Cpu); 3],
            ..Default::default()
        };
        let bounds = tiles(&c);
        let expected = [
            (bounds[0].x + bounds[0].w + bounds[1].x) / 2,
            (bounds[1].x + bounds[1].w + bounds[2].x) / 2,
        ];
        assert_eq!(column_guides(), expected);
        let left = bounds[2].flipped();
        let middle = bounds[1].flipped();
        assert_eq!(WIDTH as u32 - expected[1], (left.x + left.w + middle.x) / 2);
    }
    #[test]
    fn width_buttons_reject_overflow_without_mutating_the_layout() {
        let mut cards = vec![Card::metric(Metric::Cpu); 5];
        for card in &mut cards[1..] {
            card.span = 2;
        }
        assert_eq!(layout(&cards).1, 4);
        assert!(with_span(&cards, 0, 2).is_none());
        assert!(with_span(&cards, 0, 3).is_none());
        assert!(with_span(&cards, 9, 1).is_none());
        assert_eq!(cards[0].span, 1);
        let next = with_span(&cards, 1, 1).unwrap();
        assert_eq!(next[1].span, 1);
    }
    #[test]
    fn reordering_cannot_create_a_fifth_row() {
        let cards: Vec<_> = [2, 1, 2, 1, 2, 1, 2, 1]
            .into_iter()
            .map(|span| Card {
                span,
                ..Card::default()
            })
            .collect();
        assert_eq!(layout(&cards).1, 4);
        assert!(reordered(&cards, 1, 7).is_none());
        assert!(reordered(&cards, 0, 1).is_some());
    }
    #[test]
    fn card_drag_moves_in_both_directions_and_preserves_fields() {
        let original = vec![
            Card::metric(Metric::Cpu),
            Card::metric(Metric::Memory),
            Card {
                span: 2,
                ..Card::metric(Metric::Gpu)
            },
        ];
        let mut cards = original.clone();
        assert!(move_card(
            &mut cards,
            &CardDrag {
                from: 2,
                cards: original.clone()
            },
            0
        ));
        assert_eq!(
            cards,
            vec![
                original[2].clone(),
                original[0].clone(),
                original[1].clone()
            ]
        );
        let drag = CardDrag {
            from: 0,
            cards: cards.clone(),
        };
        assert!(move_card(&mut cards, &drag, 2));
        assert_eq!(cards, original);
    }
    #[test]
    fn card_drag_ignores_same_slot_invalid_index_and_stale_layout() {
        let mut cards = vec![Card::metric(Metric::Cpu), Card::metric(Metric::Memory)];
        let drag = CardDrag {
            from: 0,
            cards: cards.clone(),
        };
        assert!(!move_card(&mut cards, &drag, 0));
        assert!(!move_card(&mut cards, &drag, 9));
        cards[0].span = 2;
        let current = cards.clone();
        assert!(!move_card(&mut cards, &drag, 1));
        assert_eq!(cards, current);
    }
    #[test]
    fn drag_crop_clamps_and_can_reverse() {
        let r = egui::Rect::from_min_max(egui::pos2(20., 10.), egui::pos2(220., 110.));
        assert_eq!(
            crop_from_drag(r, egui::pos2(290., 98.), egui::pos2(70., 0.)),
            Some([2500, 0, 7500, 8800])
        );
        assert!(crop_from_drag(r, egui::pos2(40., 40.), egui::pos2(40., 40.)).is_none());
    }
}
