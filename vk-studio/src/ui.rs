#[cfg(windows)]
pub mod win;
use eframe::egui::{
    self, Color32, ColorImage, FontData, FontDefinitions, FontFamily, RichText, TextureHandle,
    TextureOptions, Vec2,
};
use std::{
    path::PathBuf,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use vk_core::{
    HEIGHT, RGBA_BYTES, WIDTH,
    config::{Card, Config, Effect, Metric, Preset, SensorSource, layout},
    ipc::{CheckLevel, Endpoint, FrameReader, Request, State},
    monitor::{column_guides, fonts, tiles, wallpaper_thumbnail},
};
enum Job {
    Request(Request),
}
enum Output {
    Status(Box<State>),
    Ack(Box<State>),
    Frame(Box<[u8]>),
    Bad(String),
    Offline,
    Retry,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Layout,
    Visual,
    Device,
}
struct CardDrag {
    from: usize,
    cards: Vec<Card>,
}
pub const TITLE: &str = "VK Display Studio";

pub fn launch(cfg: PathBuf, smoke: Option<PathBuf>) -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1040., 780.])
            .with_min_inner_size([620., 530.]),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        TITLE,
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
            ctx.egui_ctx.set_visuals(egui::Visuals::dark());
            let (tx, rx) = mpsc::sync_channel(12);
            let (out, read) = mpsc::sync_channel(4);
            let notify = ctx.egui_ctx.clone();
            let p = cfg.clone();
            thread::Builder::new()
                .name("vk-studio-ipc".into())
                .spawn(move || worker(p, rx, out, notify))?;
            Ok(Box::new(App {
                tx,
                read,
                path: cfg,
                state: None,
                draft: Config::default(),
                texture: None,
                tab: Tab::Layout,
                active: 0,
                name: String::new(),
                error: None,
                pending_since: None,
                inflight: false,
                online: false,
                save_next: false,
                smoke,
                screenshot_sent: false,
                smoke_revision: None,
                confirm_start: false,
                native_pixels: true,
                wallpaper: None,
                crop_start: None,
                #[cfg(windows)]
                lhm_gpu_entry: None,
            }))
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
    tab: Tab,
    active: usize,
    name: String,
    error: Option<String>,
    pending_since: Option<Instant>,
    inflight: bool,
    online: bool,
    save_next: bool,
    smoke: Option<PathBuf>,
    screenshot_sent: bool,
    smoke_revision: Option<(u64, u64)>,
    confirm_start: bool,
    native_pixels: bool,
    wallpaper: Option<(String, TextureHandle)>,
    crop_start: Option<egui::Pos2>,
    #[cfg(windows)]
    lhm_gpu_entry: Option<String>,
}
impl App {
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
                Output::Status(s) => {
                    if !self.inflight && self.pending_since.is_none() {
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
                    self.inflight = false;
                    self.texture = None;
                }
                Output::Retry => {
                    self.inflight = false;
                    self.pending_since = Some(Instant::now());
                }
                Output::Frame(p) => {
                    let image = ColorImage::from_rgba_unmultiplied([WIDTH, HEIGHT], &p);
                    if let Some(t) = &mut self.texture {
                        t.set(image, TextureOptions::NEAREST);
                    } else {
                        self.texture =
                            Some(ctx.load_texture("daemon_rgba", image, TextureOptions::NEAREST));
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
    fn launch_mock(&mut self) {
        let r = (|| {
            let studio = std::env::current_exe()?;
            let daemon = studio.with_file_name(if cfg!(windows) {
                "vk-daemon.exe"
            } else {
                "vk-daemon"
            });
            let mut cmd = std::process::Command::new(daemon);
            cmd.arg("serve").arg("--config").arg(&self.path);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x08000000);
            }
            cmd.spawn()
        })();
        if let Err(e) = r {
            self.error = Some(format!("无法启动模拟后台：{e}"));
        }
    }
    fn preview(&mut self, ui: &mut egui::Ui) {
        let available = ui.available_width().max(1.);
        let fit = available / WIDTH as f32;
        let size = if self.native_pixels {
            fit.min(1.0 / ui.ctx().pixels_per_point())
        } else {
            fit
        };

        let (region, resp) = ui.allocate_exact_size(
            Vec2::new(available, size * HEIGHT as f32),
            egui::Sense::hover(),
        );
        let r = egui::Rect::from_center_size(
            region.center(),
            Vec2::new(size * WIDTH as f32, size * HEIGHT as f32),
        );
        let painter = ui.painter_at(r);
        if let Some(t) = &self.texture {
            painter.image(
                t.id(),
                r,
                egui::Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.)),
                Color32::WHITE,
            );
            if self.tab == Tab::Layout && self.online {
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
                        .on_hover_cursor(egui::CursorIcon::Grab)
                        .on_hover_text("点选卡片；拖到另一张卡片上可调整顺序");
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
    }
    fn layout(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|u| {
            for p in self.draft.presets.clone() {
                let scope = if p.visual.is_some() {
                    "恢复卡片、背景、动效和画面方向"
                } else {
                    "仅恢复卡片布局，保留当前背景和画面方向"
                };
                if u.button(&p.name).on_hover_text(scope).clicked() {
                    p.apply(&mut self.draft);
                    self.active = 0;
                }
            }
            u.separator();
            u.add(
                egui::TextEdit::singleline(&mut self.name)
                    .hint_text("新预设名")
                    .desired_width(105.),
            );
            if u.button("存为视觉预设").clicked() {
                let name = self.name.trim();
                if !name.is_empty() {
                    let v = Preset::capture(name.into(), &self.draft);
                    if let Some(p) = self.draft.presets.iter_mut().find(|p| p.name == name) {
                        *p = v;
                    } else if self.draft.presets.len() < 12 {
                        self.draft.presets.push(v);
                    }
                    self.name.clear();
                }
            }
            egui::ComboBox::from_id_salt("remove-preset")
                .selected_text("删除预设…")
                .show_ui(u, |u| {
                    for (i, p) in self.draft.presets.clone().into_iter().enumerate() {
                        if u.selectable_label(false, p.name).clicked() {
                            self.draft.presets.remove(i);
                            u.close();
                        }
                    }
                });
        });
        ui.separator();
        ui.horizontal_wrapped(|u| {
            let n = self.draft.cards.len();
            for (i, c) in self.draft.cards.iter().enumerate() {
                if u.selectable_label(i == self.active, c.metric.label())
                    .clicked()
                {
                    self.active = i;
                }
            }
            if n < 9 {
                let mut next = self.draft.cards.clone();
                next.push(Card::metric(Metric::Cpu));
                if u.add_enabled(layout(&next).1 <= 4, egui::Button::new("+"))
                    .on_disabled_hover_text("当前布局已满四行")
                    .clicked()
                {
                    self.draft.cards = next;
                    self.active = n;
                }
            }
        });
        self.active = self.active.min(self.draft.cards.len().saturating_sub(1));
        ui.horizontal(|u| {
            let n = self.draft.cards.len();
            for (to, label) in [
                (self.active.checked_sub(1), "↑ 提前"),
                ((self.active + 1 < n).then_some(self.active + 1), "↓ 后移"),
            ] {
                if let Some(to) = to {
                    let next = reordered(&self.draft.cards, self.active, to);
                    let clicked = u
                        .add_enabled(next.is_some(), egui::Button::new(label))
                        .on_disabled_hover_text("移动后会超出四行布局")
                        .clicked();
                    if let Some(next) = next.filter(|_| clicked) {
                        self.draft.cards = next;
                        self.active = to;
                    }
                }
            }
            if n > 1 && u.button("删除卡片").clicked() {
                self.draft.cards.remove(self.active);
                self.active = self.active.min(n - 2);
            }
        });
        ui.horizontal_wrapped(|u| {
            u.label("所选卡片宽度");
            for span in 1..=3 {
                let Some(card) = self.draft.cards.get(self.active) else {
                    break;
                };
                let next = with_span(&self.draft.cards, self.active, span);
                if u.add_enabled(
                    next.is_some(),
                    egui::Button::selectable(card.span == span, format!("{span} 栏")),
                )
                .on_disabled_hover_text("此宽度会超出四行布局")
                .clicked()
                    && let Some(next) = next
                {
                    self.draft.cards = next;
                }
            }
        });
        if let Some(c) = self.draft.cards.get_mut(self.active) {
            ui.horizontal(|u| {
                egui::ComboBox::from_id_salt("metric")
                    .selected_text(c.metric.label())
                    .show_ui(u, |u| {
                        for m in Metric::ALL {
                            u.selectable_value(&mut c.metric, m, m.label());
                        }
                    });
            });
            ui.horizontal_wrapped(|u| {
                color_override(u, "边框色", &mut c.border, c.accent);
                color_override(u, "进度条色", &mut c.progress, c.accent);
                color_override(u, "数值高亮色", &mut c.highlight, [242, 246, 253, 255]);
                if u.button("恢复默认配色").clicked() {
                    c.border = None;
                    c.progress = None;
                    c.highlight = None;
                }
            });
        }
    }
    fn visual(&mut self, ui: &mut egui::Ui) {
        let b = &mut self.draft.background;
        let mut load_crop = false;

        ui.horizontal(|u| {
            u.label("本地背景图");
            u.add(egui::TextEdit::singleline(&mut b.path).desired_width(390.));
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
            let (area, resp) = ui.allocate_exact_size(tex.size_vec2(), egui::Sense::drag());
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
        ui.horizontal_wrapped(|u| {
            u.add(egui::Slider::new(&mut b.blur, 0..=20).text("模糊"));
            u.add(egui::Slider::new(&mut b.dim, 0..=90).text("压暗 %"));
        });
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
        ui.horizontal_wrapped(|u| {
            egui::ComboBox::from_id_salt("effect")
                .selected_text(effect(b.effect))
                .show_ui(u, |u| {
                    for e in [Effect::Off, Effect::Grid, Effect::Stars, Effect::Wave] {
                        u.selectable_value(&mut b.effect, e, effect(e));
                    }
                });
            u.add(egui::Slider::new(&mut b.effect_speed, 1..=10).text("速度"));
            u.add(egui::Slider::new(&mut b.effect_opacity, 0..=100).text("强度 %"));
            u.add(egui::Slider::new(&mut b.effect_fps, 1..=15).text("动效 FPS"));
            u.checkbox(&mut b.pause_fullscreen, "全屏时暂停动效");
        });
    }
    fn device(&mut self, ui: &mut egui::Ui) {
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
            if u.button("重新检测").clicked() {
                self.send(Request::Probe);
            }
            if u.button("安全重连").clicked() {
                self.send(Request::Reconnect);
            }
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
        if let Some(s) = &self.state {
            let detail_width = (ui.available_width() - 190.).max(180.);
            egui::Grid::new("doctor-grid")
                .num_columns(3)
                .striped(true)
                .max_col_width(detail_width)
                .show(ui, |u| {
                    for (a, b, level) in [
                        ("USB", &s.doctor.usb, s.doctor.levels.usb),
                        ("数据驱动", &s.doctor.bulk, s.doctor.levels.bulk),
                        ("官方进程", &s.doctor.official, s.doctor.levels.official),
                        (
                            "设备描述符",
                            &s.doctor.descriptor,
                            s.doctor.levels.descriptor,
                        ),
                    ] {
                        u.label(a);
                        let (label, color) = match level {
                            CheckLevel::Pending => ("未检查", Color32::GRAY),
                            CheckLevel::Ready => ("通过", Color32::LIGHT_GREEN),
                            CheckLevel::Attention => ("需核对", Color32::YELLOW),
                            CheckLevel::Blocked => ("阻塞", Color32::LIGHT_RED),
                        };
                        u.colored_label(color, format!("● {label}"));
                        u.add(egui::Label::new(b).wrap());
                        u.end_row();
                    }
                });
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
            ui.collapsing("当前采集值", |u| {
                use std::fmt::Debug;
                fn row<T: Debug>(a: &str, v: Option<T>) -> String {
                    format!(
                        "{}: {}",
                        a,
                        v.map_or_else(|| "--".into(), |x| format!("{x:?}"))
                    )
                }
                u.monospace(format!(
                    "CPU {}   {}   {}    {}\nGPU {}   {}   {}    {}\n{}   {}   {}   {}",
                    s.reading.cpu_name,
                    row("CPU %", s.reading.cpu_pct),
                    row("°C", s.reading.cpu_temp),
                    row("W", s.reading.cpu_watts),
                    s.reading.gpu_name,
                    row("GPU %", s.reading.gpu_pct),
                    row("°C", s.reading.gpu_temp),
                    row("W", s.reading.gpu_watts),
                    row("RAM bytes", s.reading.ram_used),
                    row("VRAM bytes", s.reading.vram_used),
                    row("Up B/s", s.reading.up),
                    row("Down B/s", s.reading.down)
                ));
            });
        }
    }
}
impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.poll(ctx);
        let before = self.draft.clone();
        egui::TopBottomPanel::top("header").show(ctx, |ui| {
            ui.add_space(5.);
            ui.horizontal_wrapped(|u| {
                u.label(RichText::new("VK DISPLAY").heading().strong());
                u.label(
                    RichText::new(if self.online {
                        "控制台已连接"
                    } else {
                        "后台未连接"
                    })
                    .color(if self.online {
                        Color32::LIGHT_GREEN
                    } else {
                        Color32::YELLOW
                    }),
                );
                if self.online {
                    u.checkbox(&mut self.native_pixels, "1:1 像素");
                    let paused = self.state.as_ref().is_some_and(|s| s.paused);
                    if u.button(if paused { "恢复" } else { "暂停" }).clicked() {
                        self.send(if paused {
                            Request::Resume
                        } else {
                            Request::Pause
                        });
                    }
                    u.checkbox(&mut self.draft.display.flip, "180° 翻转");
                    if u.button("立即清黑").clicked() {
                        self.send(Request::Black);
                    }
                    if u.button("保存").clicked() {
                        self.save_next = true;
                    }
                } else if u.button("启动模拟后台").clicked() {
                    self.launch_mock();
                }
            });
            ui.add_space(5.);
        });
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            if let Some(s) = self.state.as_ref().filter(|_| self.online) {
                ui.horizontal_wrapped(|u| {
                    u.label(&s.device);
                    u.label(format!("推帧 {:.1} FPS", s.effective_fps));
                    u.label(s.working_set.map_or_else(
                        || "工作集 --".into(),
                        |n| format!("工作集 {:.1} MiB", n as f64 / 1_048_576.),
                    ));
                    u.label(
                        s.cpu
                            .map_or_else(|| "CPU --".into(), |n| format!("CPU {n:.2}%")),
                    );
                    u.label(if s.persisted {
                        "配置已保存"
                    } else {
                        "配置待保存"
                    });
                });
                if let Some(d) = &s.diagnostic {
                    ui.colored_label(Color32::YELLOW, d);
                }
            }
            if let Some(e) = &self.error {
                ui.colored_label(Color32::from_rgb(252, 147, 120), e);
            }
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                self.preview(ui);
                ui.add_space(8.);
                ui.horizontal(|u| {
                    u.selectable_value(&mut self.tab, Tab::Layout, "卡片与布局");
                    u.selectable_value(&mut self.tab, Tab::Visual, "背景与视觉");
                    u.selectable_value(&mut self.tab, Tab::Device, "设备与自检");
                });
                ui.separator();
                if self.online {
                    match self.tab {
                        Tab::Layout => self.layout(ui),
                        Tab::Visual => self.visual(ui),
                        Tab::Device => self.device(ui),
                    }
                } else {
                    ui.label("预览来自后台的共享内存。可以先启动模拟后台，不会向 USB 写入。");
                }
            });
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
        const SMOKE_ACCENT: [u8; 4] = [104, 181, 250, 255];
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
            self.pending_since = Some(Instant::now());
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
                    if let Err(e) = image::save_buffer(
                        p,
                        &bytes,
                        image.width() as u32,
                        image.height() as u32,
                        image::ColorType::Rgba8,
                    ) {
                        eprintln!("{e}");
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        ctx.request_repaint_after(Duration::from_millis(50));
    }
}
fn effect(x: Effect) -> &'static str {
    match x {
        Effect::Off => "关闭",
        Effect::Grid => "网格",
        Effect::Stars => "星点",
        Effect::Wave => "波形",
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
fn worker(
    path: PathBuf,
    rx: mpsc::Receiver<Job>,
    tx: mpsc::SyncSender<Output>,
    ctx: egui::Context,
) {
    let mut map: Option<(String, FrameReader)> = None;
    let mut seq = 0;
    let mut buf = vec![0; RGBA_BYTES];
    let mut status_at = Instant::now();
    let mut frame_at = Instant::now();
    let mut connected = false;
    let notify = |o| {
        if tx.try_send(o).is_ok() {
            ctx.request_repaint();
        }
    };
    loop {
        let job = match rx.recv_timeout(Duration::from_millis(35)) {
            Ok(x) => Some(x),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        if job.is_none() && Instant::now() < frame_at {
            continue;
        }
        let ep = match Endpoint::client(&path) {
            Ok(e) => e,
            Err(_) => {
                if connected || job.is_some() {
                    notify(Output::Offline);
                }
                connected = false;
                frame_at = Instant::now() + Duration::from_millis(300);
                continue;
            }
        };
        if let Some(Job::Request(r)) = job {
            let save = matches!(r, Request::Save);
            match ep.send(r) {
                Ok(v) if v.ok => {
                    if let Some(s) = v.state {
                        if tx.send(Output::Ack(Box::new(s))).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    } else if save {
                        notify(Output::Retry);
                    }
                }
                Ok(v) => {
                    notify(Output::Bad(
                        v.error.unwrap_or_else(|| "后台拒绝请求".into()),
                    ));
                }
                Err(e) => {
                    notify(Output::Bad(format!("后台通信失败：{e}")));
                    notify(Output::Offline);
                }
            }
        }
        if Instant::now() >= status_at {
            match ep.send(Request::State) {
                Ok(v) if v.ok => {
                    if let Some(s) = v.state {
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
            status_at = Instant::now() + Duration::from_millis(260);
        }
        if connected {
            match ep.send(Request::Frame) {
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
        }
        frame_at = Instant::now() + Duration::from_millis(if connected { 55 } else { 300 });
    }
}

fn color_override(ui: &mut egui::Ui, label: &str, color: &mut Option<[u8; 4]>, fallback: [u8; 4]) {
    ui.label(label);
    let mut value = color.unwrap_or(fallback);
    if ui
        .color_edit_button_srgba_unmultiplied(&mut value)
        .changed()
    {
        *color = Some(value);
    }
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
