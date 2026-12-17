//! Picture import and a first-frame thumbnail for the draft inspector.
use super::{
    App, Card, ColorImage, DraftBase, Metric, Paint, TextureHandle, TextureOptions, egui, inspector,
};
use std::{io, path::Path, sync::mpsc, thread};
use vk_core::{
    config::{FanRole, TemperatureWarning},
    image_card::{GifSpeedBands, ImageSlot, TemperatureSensor, TemperatureSwap},
    ipc::Request,
};

struct Reply {
    base: DraftBase,
    card: usize,
    original: Card,
    slot: ImageSlot,
    path: String,
    receiver: mpsc::Receiver<io::Result<ColorImage>>,
}

#[derive(Default)]
struct SlotInput {
    path: String,
    preview: Option<(String, TextureHandle)>,
}

#[derive(Default)]
pub(super) struct Import {
    main: SlotInput,
    alternate: SlotInput,
    pending: Option<Reply>,
    notice: Option<String>,
}

impl Import {
    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn reset_main_slot_input(&mut self) {
        self.reset_slot(ImageSlot::Main);
    }

    pub(super) fn reset_slot(&mut self, slot: ImageSlot) {
        *self.input(slot) = SlotInput::default();
        self.notice = None;
    }

    fn input(&mut self, slot: ImageSlot) -> &mut SlotInput {
        match slot {
            ImageSlot::Main => &mut self.main,
            ImageSlot::Alternate => &mut self.alternate,
        }
    }
}

fn import_label(slot: ImageSlot, repeat: bool) -> &'static str {
    match (slot, repeat) {
        (ImageSlot::Main, false) => "导入图片",
        (ImageSlot::Main, true) => "重新导入图片",
        (ImageSlot::Alternate, false) => "导入备用图",
        (ImageSlot::Alternate, true) => "重新导入备用图",
    }
}

impl App {
    pub(super) fn poll_image_import(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.image_import.pending.take() else {
            return;
        };
        let pixels = match pending.receiver.try_recv() {
            Ok(Ok(pixels)) => pixels,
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
        if self.draft.cards.get(pending.card) != Some(&pending.original) {
            self.image_import.notice = Some("图片组件已变更，未替换图片；请重试。".into());
            return;
        }
        // A new path is sent by the normal draft update. For a shared path,
        // invalidate only the configured file in the corresponding slot.
        let root = self.path.parent().unwrap_or(Path::new("."));
        let source = root.join(&pending.path);
        if let Some(card) = state.config.cards.iter().position(|card| {
            card.image
                .as_ref()
                .and_then(|picture| picture.source(pending.slot))
                .is_some_and(|path| root.join(path) == source)
        }) && !self.send(Request::ReloadImage {
            instance: state.instance.clone(),
            base: state.revision,
            card,
            slot: pending.slot,
        }) {
            return;
        }
        let picture = self.draft.cards[pending.card]
            .image
            .get_or_insert_with(Default::default);
        match pending.slot {
            ImageSlot::Main => {
                picture.path.clone_from(&pending.path);
                if !picture.supports_gif_speed() {
                    picture.gif_speed_role = None;
                    picture.gif_speed_bands = None;
                }
                if !picture.supports_temperature_swap() {
                    picture.temperature_swap = None;
                    self.image_import.alternate = SlotInput::default();
                }
            }
            ImageSlot::Alternate => {
                let Some(rule) = &mut picture.temperature_swap else {
                    return;
                };
                rule.alternate_path.clone_from(&pending.path);
            }
        }
        let input = self.image_import.input(pending.slot);
        if input.path.trim() == pending.path {
            input.path.clear();
        }
        let tex = ctx.load_texture("asset-card-preview", pixels, TextureOptions::LINEAR);
        input.preview = Some((pending.path, tex));
        self.image_import.notice = None;
    }

    pub(super) fn image_card_controls(&mut self, ui: &mut egui::Ui, paint: Paint) {
        inspector::title(ui, "图片素材设置", paint);
        inspector::section(ui, paint, |ui| {
            self.image_slot_controls(ui, ImageSlot::Main);
            self.image_reuse_entry(ui);
            let card = &mut self.draft.cards[self.active];
            let [r, g, b, _] = card.accent;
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
            ui.horizontal(|ui| {
                let mut enabled = image.tint.is_some();
                if ui
                    .checkbox(&mut enabled, "单色着色")
                    .on_hover_text("将图片换成一种颜色，保留原有透明度；只改变实时画面。")
                    .changed()
                {
                    image.tint = enabled.then_some([r, g, b]);
                }
                if let Some(color) = &mut image.tint {
                    ui.color_edit_button_srgb(color)
                        .on_hover_text("图片着色颜色");
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui
                    .checkbox(&mut image.rounded_clip, "圆角裁切")
                    .on_hover_text("沿组件外框裁出圆角，露出下层画面。只影响实时显示，不改原素材。")
                    .changed()
                    && image.rounded_clip
                {
                    image.ellipse_clip = false;
                }
                // A dormant ellipse preference remains clearable after replacing
                // the image with a video, but cannot be enabled on a video.
                if (!image.video_clip() || image.ellipse_clip)
                    && ui
                        .checkbox(&mut image.ellipse_clip, "椭圆裁切")
                        .on_hover_text("裁成外框内的椭圆；方形外框裁成圆。只改变画面，不改原素材。")
                        .changed()
                    && image.ellipse_clip
                {
                    image.rounded_clip = false;
                }
            });
            if image.supports_gif_speed() {
                ui.horizontal_wrapped(|ui| {
                    ui.label("GIF 随风扇转速");
                    ui.selectable_value(&mut image.gif_speed_role, None, "不跟随");
                    for role in [FanRole::Cpu, FanRole::Gpu] {
                        ui.selectable_value(&mut image.gif_speed_role, Some(role), role.label());
                    }
                });
                if image.gif_speed_role.is_some() {
                    let defaults = GifSpeedBands::default();
                    let before = image.gif_speed_bands.unwrap_or_default();
                    let mut bands = before;
                    let reset = ui
                        .horizontal_wrapped(|ui| {
                            ui.label("低于 1000 RPM");
                            ui.add(
                                egui::DragValue::new(&mut bands.low_percent)
                                    .range(GifSpeedBands::LOW_RANGE)
                                    .suffix("%"),
                            );
                            ui.label("2000 RPM 起");
                            ui.add(
                                egui::DragValue::new(&mut bands.high_percent)
                                    .range(GifSpeedBands::HIGH_RANGE)
                                    .suffix("%"),
                            );
                            ui.small_button("恢复默认倍速").clicked()
                        })
                        .inner;
                    if reset {
                        image.gif_speed_bands = None;
                    } else if bands != before {
                        image.gif_speed_bands = (bands != defaults).then_some(bands);
                    }
                    ui.small("1000–1999 RPM 保持原速；缺测、角色冲突或同一 GIF 设置不同也用原速。");
                } else {
                    image.gif_speed_bands = None;
                }
            }
            if image.supports_temperature_swap() {
                let mut enabled = image.temperature_swap.is_some();
                if ui.checkbox(&mut enabled, "按读数切换图片").changed() {
                    image.temperature_swap = enabled.then(TemperatureSwap::default);
                    if !enabled {
                        self.image_import.alternate = SlotInput::default();
                    }
                }
                if let Some(rule) = &mut image.temperature_swap {
                    ui.horizontal_wrapped(|ui| {
                        let temperature = rule.is_temperature();
                        for (sensor, label) in [
                            (TemperatureSensor::Cpu, "CPU 温度"),
                            (TemperatureSensor::Gpu, "GPU 温度"),
                        ] {
                            if ui
                                .selectable_label(temperature && rule.sensor == sensor, label)
                                .clicked()
                            {
                                rule.sensor = sensor;
                                rule.ram_threshold_percent = None;
                                rule.load_threshold_percent = None;
                                rule.vram_threshold_percent = None;
                            }
                        }
                        for (sensor, label) in [
                            (TemperatureSensor::Cpu, "CPU 负载"),
                            (TemperatureSensor::Gpu, "GPU 负载"),
                        ] {
                            if ui
                                .selectable_label(
                                    rule.load_threshold_percent.is_some() && rule.sensor == sensor,
                                    label,
                                )
                                .clicked()
                            {
                                rule.sensor = sensor;
                                rule.ram_threshold_percent = None;
                                rule.vram_threshold_percent = None;
                                rule.load_threshold_percent
                                    .get_or_insert(TemperatureSwap::DEFAULT_LOAD_THRESHOLD_PERCENT);
                            }
                        }
                        if ui
                            .selectable_label(rule.ram_threshold_percent.is_some(), "内存占用率")
                            .clicked()
                        {
                            rule.ram_threshold_percent
                                .get_or_insert(TemperatureSwap::DEFAULT_RAM_THRESHOLD_PERCENT);
                            rule.load_threshold_percent = None;
                            rule.vram_threshold_percent = None;
                        }
                        if ui
                            .selectable_label(
                                rule.vram_threshold_percent.is_some(),
                                "GPU 显存使用率",
                            )
                            .clicked()
                        {
                            rule.ram_threshold_percent = None;
                            rule.load_threshold_percent = None;
                            rule.vram_threshold_percent
                                .get_or_insert(TemperatureSwap::DEFAULT_LOAD_THRESHOLD_PERCENT);
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label("达到或高于");
                        if let Some(percent) = &mut rule.ram_threshold_percent {
                            ui.add(
                                egui::DragValue::new(percent)
                                    .range(TemperatureSwap::RAM_THRESHOLD_RANGE)
                                    .suffix(" %"),
                            );
                        } else if let Some(percent) = rule
                            .load_threshold_percent
                            .as_mut()
                            .or(rule.vram_threshold_percent.as_mut())
                        {
                            ui.add(
                                egui::DragValue::new(percent)
                                    .range(TemperatureSwap::LOAD_THRESHOLD_RANGE)
                                    .suffix(" %"),
                            );
                        } else {
                            ui.add(
                                egui::DragValue::new(&mut rule.threshold_c)
                                    .range(TemperatureWarning::RANGE_C)
                                    .suffix(" °C"),
                            );
                        }
                        ui.label("时显示备用图");
                    });
                    ui.small("低于阈值、读数缺测或备用图不可用时显示主图。");
                    if rule.ram_threshold_percent.is_some() {
                        ui.small(
                            "按未四舍五入的内存占用率判断。内存切图只在本机使用，不随主题分享。",
                        );
                    } else if rule.load_threshold_percent.is_some() {
                        ui.small("使用已有的当前负载读数。负载切图只在本机使用，不随主题分享。");
                    } else if rule.vram_threshold_percent.is_some() {
                        ui.small("按当前已选 GPU 的成对已用和总显存比较，不四舍五入。只在本机使用，不随主题分享。");
                    }
                    self.image_slot_controls(ui, ImageSlot::Alternate);
                }
            }
            if self.image_import.pending.is_some() {
                ui.small("正在检查图片…");
            }
            if let Some(notice) = &self.image_import.notice {
                ui.colored_label(paint.warning, notice);
            }
        });
    }

    fn image_slot_controls(&mut self, ui: &mut egui::Ui, slot: ImageSlot) {
        let hint = match slot {
            ImageSlot::Main if cfg!(windows) => "本地 PNG、GIF 或 SVG 路径",
            ImageSlot::Main => "本地 PNG 或 GIF 路径",
            ImageSlot::Alternate if cfg!(windows) => "本地备用 PNG 或 SVG 路径",
            ImageSlot::Alternate => "本地备用 PNG 路径",
        };
        ui.add(egui::TextEdit::singleline(&mut self.image_import.input(slot).path).hint_text(hint));
        ui.horizontal_wrapped(|ui| {
            #[cfg(windows)]
            if ui
                .button(match slot {
                    ImageSlot::Main => "选择图片…",
                    ImageSlot::Alternate => "选择备用图…",
                })
                .clicked()
                && let Some(path) = super::win::choose_card_image(slot)
            {
                self.image_import.input(slot).path = path;
            }
            let library = if slot.is_main() {
                "主图素材库"
            } else {
                "备用图素材库"
            };
            let button = ui.button(library);
            let button = if cfg!(windows) && slot == ImageSlot::Main {
                button.on_hover_text("短视频请先在背景导入，再从本配置的素材库选择。")
            } else {
                button
            };
            if button.clicked() {
                self.open_asset_library(vk_core::asset_library::Target::Card(slot));
            }
            let current = self.draft.cards[self.active]
                .image
                .as_ref()
                .and_then(|image| image.source(slot))
                .unwrap_or("");
            let can_import = self.image_import.pending.is_none();
            let entered = self.image_import.input(slot).path.trim();
            let source = if entered.is_empty() { current } else { entered };
            let can_import = can_import && !vk_core::video_wallpaper::is_cache_ref(source);
            let label = import_label(slot, !current.is_empty() && current == source);
            if ui
                .add_enabled(can_import && !source.is_empty(), egui::Button::new(label))
                .clicked()
            {
                let source = source.to_owned();
                self.start_image_import(ui.ctx(), slot, source);
            }
        });
        let current = self.draft.cards[self.active]
            .image
            .as_ref()
            .and_then(|image| image.source(slot));
        if cfg!(windows)
            && slot == ImageSlot::Main
            && !current.is_some_and(vk_core::video_wallpaper::is_cache_ref)
        {
            ui.small("短视频：先在背景导入，再用主图素材库选择。");
        }
        if let Some(path) = current {
            if vk_core::video_wallpaper::is_cache_ref(path) {
                ui.label("已选本机短视频");
                ui.small("静音循环；不随主题分享。重新选择请用主图素材库。");
                if vk_core::video_wallpaper::is_clip(&self.draft.background.path) {
                    ui.small("已选视频壁纸；移除视频壁纸后才播放此组件。");
                } else {
                    ui.small("本页仅播放最上层的可见短片。");
                }
                return;
            }
            let filename = Path::new(path)
                .file_name()
                .and_then(|p| p.to_str())
                .unwrap_or("已选图片");
            ui.label(filename);
            if let Some((thumbnail_path, t)) = &self.image_import.input(slot).preview
                && thumbnail_path == path
            {
                let size = t.size_vec2();
                let scale = (ui.available_width() / size.x).min(116. / size.y).min(1.);
                ui.add(egui::Image::new(t).fit_to_exact_size(size * scale));
            }
        }
    }

    fn start_image_import(&mut self, ctx: &egui::Context, slot: ImageSlot, path: String) {
        let card = self.active;
        let original = self.draft.cards[card].clone();
        debug_assert_eq!(original.metric, Metric::Image);
        let root = self.path.parent().unwrap_or(Path::new(".")).to_owned();
        let source = path.clone();
        let (result, receiver) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        match thread::Builder::new()
            .name("vk-image-card".into())
            .spawn(move || {
                let decoded = vk_core::image_card::load(&source, &root, slot).map(|rgba| {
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
                    card,
                    original,
                    slot,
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
    fn real_canvas_picture_controls_keep_tint_clip_and_gif_role_in_undo_history() {
        fn location(
            shape: &egui::Shape,
            test: &impl Fn(&egui::Shape) -> Option<egui::Pos2>,
        ) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| location(shape, test)),
                shape => test(shape),
            }
        }

        let ctx = egui::Context::default();
        let (tx, jobs) = mpsc::sync_channel(8);
        let (_, read) = mpsc::sync_channel(1);
        let mut app = App::new(tx, read, Default::default(), Default::default(), None);
        let mut initial = state("picture-tint", 8);
        let seed = [49, 137, 203];
        let mut card = Card::metric(Metric::Image);
        card.accent = [49, 137, 203, 255];
        card.image.as_mut().unwrap().path = "ordinary-art.png".into();
        initial.config.cards = vec![card.clone()];
        app.apply_status(initial);
        app.view = View::Canvas;
        let draw = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1650., 1080.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let find_text = |app: &mut App, label: &str| {
            draw(app, vec![]).shapes.iter().find_map(|item| {
                location(&item.shape, &|shape| match shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .filter(|pos| item.clip_rect.contains(*pos))
            })
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        let click_at = |app: &mut App, pos| {
            draw(app, vec![egui::Event::PointerMoved(pos), button(pos, true)]);
            draw(app, vec![button(pos, false)]);
        };
        let click = |app: &mut App, label| {
            let pos = find_text(app, label).unwrap_or_else(|| panic!("missing {label}"));
            click_at(app, pos);
        };
        let tint = |app: &App| app.draft.cards[0].image.as_ref().unwrap().tint;

        assert_eq!(tint(&app), None);
        click(&mut app, "单色着色");
        assert_eq!(tint(&app), Some(seed));
        let row = find_text(&mut app, "单色着色").unwrap().y;
        let rgb = egui::Color32::from_rgb(seed[0], seed[1], seed[2]);
        let swatch = draw(&mut app, vec![])
            .shapes
            .iter()
            .find_map(|item| {
                location(&item.shape, &|shape| match shape {
                    egui::Shape::Rect(rect) if rect.fill == rgb => Some(rect.rect.center()),
                    _ => None,
                })
                .filter(|pos| item.clip_rect.contains(*pos) && (pos.y - row).abs() < 11.)
            })
            .expect("visible picture color picker");
        click_at(&mut app, swatch);
        let red = find_text(&mut app, "R 49").expect("RGB selector exposes the red channel");
        draw(
            &mut app,
            vec![egui::Event::PointerMoved(red), button(red, true)],
        );
        let drag = red + egui::vec2(25., 0.);
        draw(&mut app, vec![egui::Event::PointerMoved(drag)]);
        let end = red + egui::vec2(65., 0.);
        draw(&mut app, vec![egui::Event::PointerMoved(end)]);
        draw(&mut app, vec![button(end, false)]);
        let changed = tint(&app).unwrap();
        assert!(changed[0] > seed[0]);
        assert_eq!(changed[1..], seed[1..]);
        draw(
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );

        click(&mut app, "单色着色");
        assert_eq!(tint(&app), None);
        click(&mut app, "撤销");
        assert_eq!(tint(&app), Some(changed));
        click(&mut app, "重做");
        assert_eq!(app.draft.cards[0], card);
        let rounded = |app: &App| app.draft.cards[0].image.as_ref().unwrap().rounded_clip;
        assert!(!rounded(&app));
        click(&mut app, "圆角裁切");
        assert!(rounded(&app));
        click(&mut app, "撤销");
        assert_eq!(app.draft.cards[0], card);
        click(&mut app, "重做");
        assert!(rounded(&app));
        let ellipse = |app: &App| app.draft.cards[0].image.as_ref().unwrap().ellipse_clip;
        click(&mut app, "椭圆裁切");
        assert!(ellipse(&app) && !rounded(&app));
        click(&mut app, "撤销");
        assert!(!ellipse(&app) && rounded(&app));
        click(&mut app, "重做");
        assert!(ellipse(&app) && !rounded(&app));
        click(&mut app, "圆角裁切");
        assert!(!ellipse(&app) && rounded(&app));
        click(&mut app, "圆角裁切");
        assert_eq!(app.draft.cards[0], card);
        click(&mut app, "椭圆裁切");
        click(&mut app, "椭圆裁切");
        assert_eq!(app.draft.cards[0], card);
        assert!(find_text(&mut app, "GIF 随风扇转速").is_none());
        app.draft.cards[0].image.as_mut().unwrap().path = "ordinary.gif".into();
        let role = |app: &App| app.draft.cards[0].image.as_ref().unwrap().gif_speed_role;
        assert!(find_text(&mut app, "GIF 随风扇转速").is_some());
        assert_eq!(role(&app), None);
        click(&mut app, "CPU 角色");
        assert_eq!(role(&app), Some(FanRole::Cpu));
        click(&mut app, "GPU 角色");
        assert_eq!(role(&app), Some(FanRole::Gpu));
        click(&mut app, "撤销");
        assert_eq!(role(&app), Some(FanRole::Cpu));
        click(&mut app, "重做");
        assert_eq!(role(&app), Some(FanRole::Gpu));
        let bands = |app: &App| app.draft.cards[0].image.as_ref().unwrap().gif_speed_bands;
        let slow = find_text(&mut app, "50%").expect("default low band");
        let fast = find_text(&mut app, "200%").expect("default high band");
        let drag_band = |app: &mut App, from, delta| {
            draw(
                app,
                vec![egui::Event::PointerMoved(from), button(from, true)],
            );
            let to = from + egui::vec2(delta, 0.);
            draw(app, vec![egui::Event::PointerMoved(to)]);
            draw(app, vec![button(to, false)]);
        };
        assert_eq!(bands(&app), None);
        drag_band(&mut app, slow, -300.);
        assert_eq!(bands(&app).unwrap().low_percent, 25);
        drag_band(&mut app, fast, 1200.);
        let custom = bands(&app).unwrap();
        assert_eq!(
            custom,
            GifSpeedBands {
                low_percent: 25,
                high_percent: 400
            }
        );
        click(&mut app, "恢复默认倍速");
        assert_eq!(bands(&app), None);
        click(&mut app, "撤销");
        assert_eq!(bands(&app), Some(custom));
        click(&mut app, "不跟随");
        assert_eq!(role(&app), None);
        assert_eq!(bands(&app), None);
        assert!(find_text(&mut app, "恢复默认倍速").is_none());
        app.draft.cards[0].locked = true;
        assert!(find_text(&mut app, "单色着色").is_none());
        assert!(find_text(&mut app, "圆角裁切").is_none());
        assert!(find_text(&mut app, "GIF 随风扇转速").is_none());
        assert!(
            jobs.try_iter()
                .all(|job| !matches!(job, crate::ui::Job::Request(Request::ReloadImage { .. }))),
            "a visual edit never asks the daemon to reload the asset",
        );
    }

    #[test]
    fn studio_inspector_imports_local_images_and_preserves_good_assets_on_failure() {
        let root = std::env::temp_dir().join(vk_core::config::random_id().unwrap());
        std::fs::create_dir(&root).unwrap();
        image::RgbaImage::from_pixel(14, 8, image::Rgba([10, 90, 147, 255]))
            .save(root.join("good.png"))
            .unwrap();
        image::RgbaImage::from_pixel(7, 9, image::Rgba([244, 100, 12, 255]))
            .save(root.join("alternate.png"))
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
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(350., 540.));
        let inspector_width = 246.;
        let mouse_in_inspector =
            egui::pos2(screen.right() - inspector_width / 2., screen.center().y);
        let time = std::cell::Cell::new(0.);
        let frame = |app: &mut App, events| {
            time.set(time.get() + 0.1);
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time.get()),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    app.poll_image_import(ctx);
                    app.draw_desktop_inspector(ctx, paint, inspector_width);
                },
            )
        };
        fn visible_label(shape: &egui::Shape, clip: egui::Rect, label: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    let pos = t.visual_bounding_rect().center();
                    clip.contains(pos).then_some(pos)
                }
                egui::Shape::Vec(children) => {
                    children.iter().find_map(|s| visible_label(s, clip, label))
                }
                _ => None,
            }
        }
        let locate = |out: &egui::FullOutput, label: &str| {
            out.shapes
                .iter()
                .find_map(|s| visible_label(&s.shape, s.clip_rect, label))
        };
        let turn_wheel = |app: &mut App, delta| {
            frame(
                app,
                vec![
                    egui::Event::PointerMoved(mouse_in_inspector),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0., delta),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            // Finish wheel smoothing before choosing a position to click.
            frame(app, vec![]);
            frame(app, vec![]);
            frame(app, vec![])
        };
        let click = |app: &mut App, label: &str| {
            let mut pos = locate(&frame(app, vec![]), label);
            for delta in [-112., 112.] {
                for _ in 0..12 {
                    if pos.is_some() {
                        break;
                    }
                    pos = locate(&turn_wheel(app, delta), label);
                }
            }
            let pos = pos.unwrap_or_else(|| panic!("real scrolling inspector can reach {label}"));
            frame(app, crate::ui::tests::click(pos));
        };
        let begin_slot_import = |app: &mut App, slot: ImageSlot, path: &str| {
            app.image_import.input(slot).path = path.into();
            click(app, import_label(slot, path.is_empty()));
            assert!(app.image_import.pending.is_some());
        };
        let begin_import = |app: &mut App, path: &str| {
            begin_slot_import(app, ImageSlot::Main, path);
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
        let tex = &app.image_import.main.preview.as_ref().unwrap().1;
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
        assert_eq!(
            app.image_import.main.preview.as_ref().unwrap().1.size(),
            [9, 10]
        );
        assert!(matches!(
            jobs.try_recv(),
            Ok(crate::ui::Job::Request(Request::ReloadImage { instance, base: 0, card: 0, slot: ImageSlot::Main })) if instance == "png"
        ));

        assert!(
            app.draft.cards[0]
                .image
                .as_ref()
                .unwrap()
                .temperature_swap
                .is_none()
        );
        click(&mut app, "按读数切换图片");
        click(&mut app, "GPU 温度");
        begin_slot_import(&mut app, ImageSlot::Alternate, "alternate.png");
        settle(&mut app);
        let imported = app.draft.cards[0].image.as_ref().unwrap();
        assert_eq!(imported.path, "good.png");
        assert_eq!(imported.source(ImageSlot::Alternate), Some("alternate.png"));
        assert_eq!(
            imported.temperature_swap.as_ref().unwrap().sensor,
            TemperatureSensor::Gpu
        );
        assert!(
            jobs.try_recv().is_err(),
            "new alternate uses the draft pipeline"
        );
        let main_preview = app.image_import.main.preview.as_ref().unwrap().1.id();
        assert_eq!(
            app.image_import
                .alternate
                .preview
                .as_ref()
                .unwrap()
                .1
                .size(),
            [7, 9]
        );

        app.state.as_mut().unwrap().config = app.draft.clone();
        let with_alternate = app.draft.clone();
        let alt_preview = app.image_import.alternate.preview.as_ref().unwrap().1.id();
        begin_slot_import(&mut app, ImageSlot::Alternate, "bad.png");
        settle(&mut app);
        assert_eq!(app.draft, with_alternate);
        assert_eq!(
            app.image_import.alternate.preview.as_ref().unwrap().1.id(),
            alt_preview
        );
        assert_eq!(
            app.image_import.main.preview.as_ref().unwrap().1.id(),
            main_preview
        );
        assert!(jobs.try_recv().is_err());

        click(&mut app, "内存占用率");
        let changed = app.draft.cards[0].image.as_ref().unwrap();
        let ram_rule = changed.temperature_swap.as_ref().unwrap();
        assert_eq!(ram_rule.ram_threshold_percent, Some(80));
        assert_eq!(ram_rule.alternate_path, "alternate.png");
        assert_eq!(ram_rule.sensor, TemperatureSensor::Gpu);
        assert!(app.draft.validate().is_ok());
        assert!(
            jobs.try_recv().is_err(),
            "source change uses the normal draft pipeline"
        );
        let labels: Vec<_> = frame(&mut app, vec![])
            .shapes
            .into_iter()
            .filter_map(|shape| match shape.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(labels.iter().any(|label| label == "80 %"), "{labels:?}");
        assert!(
            !labels.iter().any(|label| label.ends_with(" °C")),
            "{labels:?}"
        );
        click(&mut app, "80 %");
        let key = |key, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        frame(
            &mut app,
            vec![
                key(egui::Key::A, egui::Modifiers::COMMAND),
                egui::Event::Text("73".into()),
            ],
        );
        frame(&mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert_eq!(
            app.draft.cards[0]
                .image
                .as_ref()
                .unwrap()
                .temperature_swap
                .as_ref()
                .unwrap()
                .ram_threshold_percent,
            Some(73)
        );
        click(&mut app, "CPU 负载");
        let current_rule = |app: &App| {
            app.draft.cards[0]
                .image
                .as_ref()
                .unwrap()
                .temperature_swap
                .clone()
                .unwrap()
        };
        let cpu = current_rule(&app);
        assert_eq!(cpu.sensor, TemperatureSensor::Cpu);
        assert_eq!(cpu.load_threshold_percent, Some(80));
        assert_eq!(cpu.ram_threshold_percent, None);
        assert_eq!(cpu.alternate_path, "alternate.png");
        click(&mut app, "80 %");
        frame(
            &mut app,
            vec![
                key(egui::Key::A, egui::Modifiers::COMMAND),
                egui::Event::Text("0".into()),
            ],
        );
        frame(&mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        click(&mut app, "GPU 负载");
        let gpu = current_rule(&app);
        assert_eq!(gpu.sensor, TemperatureSensor::Gpu);
        assert_eq!(gpu.load_threshold_percent, Some(0));
        assert_eq!(gpu.threshold_c, cpu.threshold_c);
        assert!(app.draft.validate().is_ok());

        click(&mut app, "GPU 显存使用率");
        let vram = current_rule(&app);
        assert_eq!(vram.vram_threshold_percent, Some(80));
        assert_eq!(vram.load_threshold_percent, None);
        assert_eq!(vram.alternate_path, "alternate.png");
        click(&mut app, "80 %");
        frame(
            &mut app,
            vec![
                key(egui::Key::A, egui::Modifiers::COMMAND),
                egui::Event::Text("100".into()),
            ],
        );
        frame(&mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert_eq!(current_rule(&app).vram_threshold_percent, Some(100));
        assert!(app.draft.validate().is_ok());

        click(&mut app, "内存占用率");
        let ram = current_rule(&app);
        assert_eq!(ram.ram_threshold_percent, Some(80));
        assert_eq!(ram.load_threshold_percent, None);
        assert_eq!(ram.vram_threshold_percent, None);
        click(&mut app, "GPU 温度");
        assert_eq!(
            app.draft, with_alternate,
            "temperature threshold and prior asset are preserved"
        );
        assert!(
            jobs.try_recv().is_err(),
            "changing condition does not reload either slot"
        );

        image::RgbaImage::from_pixel(6, 11, image::Rgba([4, 80, 118, 255]))
            .save(root.join("alternate.png"))
            .unwrap();
        begin_slot_import(&mut app, ImageSlot::Alternate, "");
        settle(&mut app);
        assert_eq!(app.draft, with_alternate);
        assert_eq!(
            app.image_import
                .alternate
                .preview
                .as_ref()
                .unwrap()
                .1
                .size(),
            [6, 11]
        );
        assert!(matches!(
            jobs.try_recv(),
            Ok(crate::ui::Job::Request(Request::ReloadImage {
                instance, base: 0, card: 0, slot: ImageSlot::Alternate,
            })) if instance == "png"
        ));

        // The next theme can have the same picture in the same slot. A stale
        // callback must not refresh that theme or publish its own thumbnail.
        let preview = app.image_import.main.preview.as_ref().unwrap().1.id();
        for (instance, revision) in [("png", 1), ("restarted", 1)] {
            begin_import(&mut app, "");
            let mut next = state(instance, revision);
            next.config = app.draft.clone();
            next.config.background.dim += 1;
            app.apply_status(next.clone());
            settle(&mut app);
            assert_eq!(app.draft, next.config);
            assert!(jobs.try_recv().is_err());
            assert_eq!(
                app.image_import.main.preview.as_ref().unwrap().1.id(),
                preview
            );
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
        assert!(
            app.draft.cards[0]
                .image
                .as_ref()
                .unwrap()
                .temperature_swap
                .is_none()
        );
        assert!(app.image_import.alternate.preview.is_none());
        let preview = &app.image_import.main.preview.as_ref().unwrap().1;
        assert_eq!(preview.size(), [1, 1]);
        let gif_texture = preview.id();
        click(&mut app, "CPU 角色");
        assert_eq!(
            app.draft.cards[0].image.as_ref().unwrap().gif_speed_role,
            Some(FanRole::Cpu)
        );
        assert!(
            jobs.try_recv().is_err(),
            "new GIF path uses the draft pipeline"
        );
        let custom = GifSpeedBands {
            low_percent: 40,
            high_percent: 300,
        };
        app.draft.cards[0].image.as_mut().unwrap().gif_speed_bands = Some(custom);
        app.state.as_mut().unwrap().config = app.draft.clone();
        // A valid first frame does not mean the whole file may replace a good import.
        std::fs::write(root.join("moving.gif"), &gif[..gif.len() - 1]).unwrap();
        run_import(&mut app, "");
        assert!(jobs.try_recv().is_err());
        assert_eq!(
            app.image_import.main.preview.as_ref().unwrap().1.id(),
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
        assert_eq!(
            app.draft.cards[0].image.as_ref().unwrap().gif_speed_bands,
            Some(custom)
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
            assert_eq!(
                app.draft.cards[0].image.as_ref().unwrap().gif_speed_role,
                None
            );
            assert_eq!(
                app.draft.cards[0].image.as_ref().unwrap().gif_speed_bands,
                None
            );
            let svg_preview = &app.image_import.main.preview.as_ref().unwrap().1;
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
                app.image_import.main.preview.as_ref().unwrap().1.id(),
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

            click(&mut app, "按读数切换图片");
            begin_slot_import(&mut app, ImageSlot::Alternate, "alternate.png");
            settle(&mut app);
            let mixed_rule = app.draft.cards[0]
                .image
                .as_ref()
                .unwrap()
                .temperature_swap
                .clone();
            assert_eq!(mixed_rule.as_ref().unwrap().alternate_path, "alternate.png");
            run_import(&mut app, "good.png");
            assert_eq!(
                app.draft.cards[0].image.as_ref().unwrap().temperature_swap,
                mixed_rule,
                "changing a static SVG main to PNG preserves the running rule",
            );
            begin_slot_import(&mut app, ImageSlot::Alternate, "outline.svg");
            settle(&mut app);
            assert_eq!(
                app.draft.cards[0]
                    .image
                    .as_ref()
                    .unwrap()
                    .source(ImageSlot::Alternate),
                Some("outline.svg"),
            );
            app.draft.validate().unwrap();
            assert!(
                jobs.try_recv().is_err(),
                "new paths use normal draft updates"
            );

            app.state.as_mut().unwrap().config = app.draft.clone();
            let before = app.draft.clone();
            begin_slot_import(&mut app, ImageSlot::Alternate, "");
            settle(&mut app);
            assert_eq!(app.draft, before);
            assert!(matches!(
                jobs.try_recv(),
                Ok(crate::ui::Job::Request(Request::ReloadImage { instance, base: 1, card: 0, slot: ImageSlot::Alternate })) if instance == "restarted"
            ));
        }
        #[cfg(not(windows))]
        {
            let previous = app.image_import.main.preview.as_ref().unwrap().1.id();
            std::fs::write(
                root.join("outline.svg"),
                br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="8">
                    <rect width="8" height="8"/>
                </svg>"#,
            )
            .unwrap();
            run_import(&mut app, "outline.svg");
            assert!(jobs.try_recv().is_err());
            assert_eq!(
                app.image_import.main.preview.as_ref().unwrap().1.id(),
                previous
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
                    .contains("仅支持 Windows")
            );
        }
        app.draft.cards[0].locked = true;
        let locked = turn_wheel(&mut app, 850.);
        assert!(locate(&locked, "图层已锁定；在图层选项中解锁后可编辑。").is_some());
        assert!(locate(&locked, "导入图片").is_none());
        assert!(locate(&locked, "重新导入图片").is_none());
        app.draft.cards[0].locked = false;
        app.state.as_mut().unwrap().config = app.draft.clone();
        // The active path may be the valid SVG (Windows) or the retained
        // GIF (Linux). Neither may leave a GIF binding on a new static PNG.
        image::RgbaImage::from_pixel(360, 180, image::Rgba([10, 30, 55, 255]))
            .save(root.join("replacement.png"))
            .unwrap();
        run_import(&mut app, "replacement.png");
        let replacement = app.draft.cards[0].image.as_ref().unwrap();
        assert_eq!(replacement.path, "replacement.png");
        assert_eq!(replacement.gif_speed_role, None);
        assert_eq!(replacement.gif_speed_bands, None);

        // On both platforms a normal tall thumbnail can leave the backup
        // import below the initial viewport, as the SVG thumbnail does.
        assert_eq!(
            app.image_import.main.preview.as_ref().unwrap().1.size(),
            [360, 180],
        );
        if replacement.temperature_swap.is_some() {
            click(&mut app, "按读数切换图片");
        }
        click(&mut app, "按读数切换图片");
        let top = turn_wheel(&mut app, 850.);
        assert!(locate(&top, "图片素材设置").is_some());
        assert!(
            locate(&top, "导入备用图").is_none(),
            "fixture must require scrolling"
        );
        begin_slot_import(&mut app, ImageSlot::Alternate, "alternate.png");
        settle(&mut app);
        assert_eq!(
            app.draft.cards[0]
                .image
                .as_ref()
                .unwrap()
                .source(ImageSlot::Alternate),
            Some("alternate.png"),
        );
        assert!(jobs.try_recv().is_err(), "new path uses the draft pipeline");
        std::fs::remove_dir_all(root).unwrap();
    }
}
