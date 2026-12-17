//! Local single-pointer calibration board; it never sends device or OS actions.
mod details;
mod pages;
mod quick_controls;
mod standby;
mod wipe_lock;

use super::{HEIGHT, Paint, WIDTH, egui, workspace};
use vk_core::touch_sim::{
    ContactEvent, Direction, Gesture, GestureKind, ReplayEvent, ReplaySource, TouchSimulator,
    TouchViewport, WindowPoint,
};
use vk_core::{config::Config, monitor::Reading};

const OPEN: &str = "离线触控测试";
const WIPE_ENABLE: &str = "开启擦屏锁";
const WIPE_HINT: &str = "擦屏锁已开启：按住测试板右上角约 2 秒解锁";
const STANDBY_ENTER: &str = "模拟纯黑";
const STANDBY_EXIT: &str = "结束纯黑演练";
const STANDBY_HINT: &str = "仅演练板纯黑：在板内同一位置快速点按两次恢复";
pub(super) type FreshReading<'a> = (&'a str, &'a Reading);

#[derive(Default)]
pub(super) struct Preview {
    open: bool,
    flipped: bool,
    pointer: Option<egui::Pos2>,
    active: Option<TouchSimulator>,
    viewport: Option<TouchViewport>,
    last: Option<Gesture>,
    pages: pages::Pages,
    wipe: wipe_lock::WipeLock,
    standby: standby::Standby,
    controls: Option<quick_controls::Panel>,
    brightness: quick_controls::Brightness,
}

impl Preview {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn observe_source(&mut self, fresh_instance: Option<&str>) {
        self.pages.details_mut().observe_source(fresh_instance);
    }

    pub(super) fn entry(&mut self, ui: &mut egui::Ui, paint: Paint, config: &Config) {
        let button = ui.button(OPEN);
        workspace::focus_ring(ui, &button, paint, 7);
        if button.clicked() {
            self.open(config);
        }
    }

    pub(super) fn open(&mut self, config: &Config) {
        *self = Self {
            open: true,
            flipped: config.display.flip,
            pages: pages::Pages::from_config(config),
            ..Self::default()
        };
    }

    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        paint: Paint,
        on_device_page: bool,
        sample: Option<FreshReading<'_>>,
    ) {
        if !self.open {
            return;
        }
        if !on_device_page || ctx.input(|i| i.viewport().minimized == Some(true)) {
            *self = Self::default();
            return;
        }
        let modal = egui::Modal::new(egui::Id::new("offline-touch-preview"))
            .frame(paint.group(13))
            .show(ctx, |ui| {
                let screen = ctx.screen_rect();
                let width = (screen.width() - 48.).clamp(1., 704.);
                ui.set_width(width);
                ui.heading(OPEN);
                ui.label("用鼠标左键点按、长按或拖动。屏面左滑下一页、右滑上一页。不连接 HID，不控制实体屏或系统。");
                ui.small("从测试板屏面顶部向下滑可打开离线快捷控制。");
                let controls_were_open = self.controls.is_some();
                let mut control_changed = false;
                ui.horizontal(|ui| {
                    let locked = self.wipe.locked();
                    let black = self.standby.is_black();
                    ui.add_enabled(
                        !locked && !black && !controls_were_open,
                        egui::Checkbox::new(&mut self.flipped, "模拟画面旋转 180°"),
                    );
                    if ui.add_enabled(!locked, egui::Button::new(WIPE_ENABLE)).clicked() {
                        self.cancel();
                        self.standby = standby::Standby::default();
                        self.wipe.enable();
                        self.controls = None;
                        control_changed = true;
                    }
                    let standby_label = if self.standby.is_black() { STANDBY_EXIT } else { STANDBY_ENTER };
                    if ui.add_enabled(!self.wipe.locked(), egui::Button::new(standby_label)).clicked() {
                        self.cancel();
                        self.standby.toggle();
                        self.controls = None;
                        control_changed = true;
                    }
                });

                let native = egui::vec2(WIDTH as f32, HEIGHT as f32);
                let height = (screen.height() - 258.).max(1.);
                let scale = (width / native.x).min(height / native.y);
                let (slot, _) = ui
                    .allocate_exact_size(egui::vec2(width, native.y * scale), egui::Sense::hover());
                let rect = egui::Rect::from_center_size(slot.center(), native * scale);
                let repaint_after = if let (Some(raw), Some(mapped)) =
                    (viewport(rect, false), viewport(rect, self.flipped))
                {
                    self.update_viewport(mapped);
                    let visible = rect.intersect(ui.clip_rect());
                    let corner = wipe_lock::corner(rect, visible);
                    let repaint_after = ctx.input(|input| {
                        // Buttons resolve before replaying the raw batch. Do not reinterpret
                        // its earlier board events under the mode just chosen by the button.
                        if control_changed {
                            return None;
                        }
                        if !input.focused {
                            self.cancel();
                            self.controls = None;
                            return None;
                        }
                        if controls_were_open {
                            if quick_controls::cancelled(&input.events) {
                                self.controls = None;
                            }
                            return None;
                        }
                        let at_ms = (input.time * 1000.) as u64;
                        let locked = self.wipe.locked();
                        for event in &input.events {
                            if locked {
                                self.wipe.event(corner, at_ms, event);
                            }
                            let black = self.standby.is_black();
                            let position = match *event {
                                egui::Event::PointerButton {
                                    pos,
                                    button: egui::PointerButton::Primary,
                                    ..
                                } => Some(pos),
                                egui::Event::PointerMoved(pos) if black => Some(pos),
                                _ => None,
                            };
                            if position.is_some_and(|p| {
                                !visible.contains(p) || black && mapped.to_canvas(point(p)).is_none()
                            }) {
                                self.cancel();
                            } else {
                                self.event(mapped, at_ms, event, sample);
                            }
                            if black && !self.standby.is_black() {
                                self.cancel();
                                break; // Nothing else in the wake batch touched a visible board.
                            }
                            if self.controls.is_some() {
                                self.cancel();
                                if quick_controls::cancelled(&input.events) {
                                    self.controls = None;
                                }
                                break;
                            }
                        }
                        let remaining = self.wipe.tick(
                            at_ms,
                            input.pointer.primary_down()
                                && input.pointer.latest_pos().is_some_and(|p| corner.contains(p)),
                        );
                        if locked && !self.wipe.locked() {
                            self.cancel(); // A release from the unlock hold is not a new gesture.
                        }
                        remaining
                    });
                    let painter = ui.painter().with_clip_rect(visible);
                    let paint_black = || {
                        painter.rect_filled(rect, 0., egui::Color32::BLACK);
                    };
                    let black = self.standby.is_black();
                    let pointer = self.pointer.filter(|p| {
                        !black && !self.wipe.locked() && raw.to_canvas(point(*p)).is_some()
                    });
                    if black {
                        paint_black();
                    } else {
                        paint_board(
                            ui,
                            paint,
                            rect,
                            pointer,
                            self.active.is_some(),
                            self.pages.details(),
                            self.flipped,
                        );
                    }
                    // Leave a layer between the board and its controls. A level
                    // selected this frame shades only board pixels, never the drawer.
                    let shade = (!black && (self.controls.is_some() || self.brightness.shade().is_some()))
                        .then(|| painter.add(egui::Shape::Noop));
                    if self.wipe.locked() && corner.is_positive() {
                        let painter = ui.painter().with_clip_rect(corner);
                        painter.rect_filled(corner, 5., paint.control);
                        painter.text(
                            corner.center(),
                            egui::Align2::CENTER_CENTER,
                            "2 秒",
                            egui::FontId::proportional(14.),
                            paint.ink,
                        );
                    }
                    if let Some(panel) = self.controls
                        && let Some(action) = quick_controls::show(
                            ui, paint, visible, controls_were_open, self.brightness, panel, &self.pages,
                        )
                    {
                        match action {
                            quick_controls::Action::Brightness(level) => self.brightness = level,
                            quick_controls::Action::Panel(panel) => {
                                self.controls = Some(panel);
                                ctx.request_repaint();
                            }
                            quick_controls::Action::SelectPage(index) => {
                                self.pages.select(index);
                                self.controls = None;
                                self.cancel();
                                ctx.request_repaint();
                            }
                            quick_controls::Action::Return | quick_controls::Action::Black => {
                                self.controls = None;
                                self.cancel();
                                if let quick_controls::Action::Black = action {
                                    self.standby.toggle();
                                    paint_black();
                                }
                            }
                        }
                    }
                    if !self.standby.is_black()
                        && let (Some(index), Some(color)) = (shade, self.brightness.shade())
                    {
                        painter.set(index, egui::Shape::rect_filled(rect, 0., color));
                    }
                    if self.standby.is_black() {
                        ui.add(egui::Label::new(STANDBY_HINT).truncate())
                            .on_hover_text(STANDBY_HINT);
                    } else if let Some((r, m)) = pointer
                        .and_then(|p| Some((raw.to_canvas(point(p))?, mapped.to_canvas(point(p))?)))
                    {
                        ui.label(format!(
                            "原始模拟坐标 ({}, {}) · 画布坐标 ({}, {})",
                            r.x, r.y, m.x, m.y
                        ));
                    } else if self.wipe.locked() {
                        ui.add(egui::Label::new(WIPE_HINT).truncate()).on_hover_text(WIPE_HINT);
                    } else {
                        ui.label("原始模拟坐标 (—, —) · 画布坐标 (—, —)");
                    }
                    repaint_after
                } else {
                    self.cancel();
                    self.controls = None;
                    None
                };
                let label = self.last.map_or_else(
                    || "最近手势：—".to_owned(),
                    |g| {
                        format!(
                            "最近手势：{} ({}, {}) → ({}, {})",
                            gesture_name(g.kind),
                            g.start.x,
                            g.start.y,
                            g.end.x,
                            g.end.y
                        )
                    },
                );
                ui.label(label);
                ui.add(egui::Label::new(self.pages.label()).truncate())
                    .on_hover_text("屏面向左滑下一页、向右滑上一页，或从离线快捷控制切换；只预演页面轮廓。");
                ui.add(egui::Label::new(self.pages.details().label()).truncate());
                if ui.button("关闭触控测试").clicked() {
                    ui.close();
                }
                repaint_after
            });
        if modal.should_close() {
            *self = Self::default();
        } else if let Some(remaining) = modal.inner {
            ctx.request_repaint_after(remaining);
        }
    }

    fn update_viewport(&mut self, viewport: TouchViewport) {
        if self.viewport != Some(viewport) {
            self.active = None;
            self.wipe.cancel_hold();
            self.standby.interrupt();
            self.controls = None;
            self.last = None;
            self.pages.details_mut().clear();
            self.viewport = Some(viewport);
        }
    }

    fn cancel(&mut self) {
        self.active = None;
        self.pointer = None;
        self.wipe.cancel_hold();
        self.standby.interrupt();
    }

    fn event(
        &mut self,
        viewport: TouchViewport,
        at_ms: u64,
        event: &egui::Event,
        sample: Option<FreshReading<'_>>,
    ) {
        let feed = |sim: &mut TouchSimulator, kind| {
            sim.feed(ReplayEvent {
                source: ReplaySource::MouseReplay,
                contact: 0,
                at_ms,
                kind,
            })
        };
        match *event {
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                ..
            } => {
                self.pointer = Some(pos);
                if pressed {
                    if self.active.is_some() {
                        self.standby.interrupt();
                    }
                    self.active = viewport.to_canvas(point(pos)).map(|_| {
                        let mut sim = TouchSimulator::new(viewport);
                        sim.set_locked(self.wipe.locked());
                        feed(&mut sim, ContactEvent::Press(point(pos)));
                        sim
                    });
                } else {
                    let gesture = self
                        .active
                        .take()
                        .and_then(|mut sim| feed(&mut sim, ContactEvent::Release(point(pos))));
                    if self.standby.is_black() {
                        self.standby.release(at_ms, gesture);
                    } else if let Some(gesture) = gesture {
                        self.last = Some(gesture);
                        if quick_controls::from_top(gesture, self.flipped) {
                            self.controls = Some(quick_controls::Panel::Main);
                            return;
                        }
                        if let GestureKind::Swipe(direction) = gesture.kind {
                            self.pages.swipe(direction, self.flipped);
                        }
                        self.pages.details_mut().inspect(gesture, sample);
                    }
                }
            }
            egui::Event::PointerMoved(pos) => {
                self.pointer = Some(pos);
                if let Some(sim) = &mut self.active {
                    feed(sim, ContactEvent::Move(point(pos)));
                }
            }
            egui::Event::PointerGone | egui::Event::WindowFocused(false) => self.cancel(),
            _ => {}
        }
    }
}

fn viewport(rect: egui::Rect, flipped: bool) -> Option<TouchViewport> {
    TouchViewport::new(
        rect.left().into(),
        rect.top().into(),
        rect.width().into(),
        rect.height().into(),
        flipped,
    )
}

fn point(pos: egui::Pos2) -> WindowPoint {
    WindowPoint {
        x: pos.x.into(),
        y: pos.y.into(),
    }
}

fn gesture_name(kind: GestureKind) -> &'static str {
    match kind {
        GestureKind::Tap => "点按",
        GestureKind::LongPress => "长按",
        GestureKind::Swipe(Direction::Left) => "向左滑动",
        GestureKind::Swipe(Direction::Right) => "向右滑动",
        GestureKind::Swipe(Direction::Up) => "向上滑动",
        GestureKind::Swipe(Direction::Down) => "向下滑动",
    }
}

fn paint_board(
    ui: &egui::Ui,
    paint: Paint,
    rect: egui::Rect,
    pointer: Option<egui::Pos2>,
    active: bool,
    details: &details::Details,
    flipped: bool,
) {
    use egui::{Color32, Pos2, Stroke};
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect_filled(rect, 0., paint.canvas);
    let guide = Stroke::new(1_f32, Color32::GRAY);
    for ratio in [0.25, 0.5, 0.75] {
        painter.vline(rect.left() + rect.width() * ratio, rect.y_range(), guide);
        painter.hline(rect.x_range(), rect.top() + rect.height() * ratio, guide);
    }
    details.paint(ui, paint, rect, flipped);
    let Some(p) = pointer else { return };
    let cross = Stroke::new(
        2_f32,
        if active {
            Color32::LIGHT_GREEN
        } else {
            Color32::YELLOW
        },
    );
    painter.line_segment([Pos2::new(p.x - 9., p.y), Pos2::new(p.x + 9., p.y)], cross);
    painter.line_segment([Pos2::new(p.x, p.y - 9.), Pos2::new(p.x, p.y + 9.)], cross);
    painter.circle_stroke(p, 4., cross);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::click;
    use crate::ui::{App, Job, PREVIEW_OFF, View};
    use std::sync::{Arc, atomic::Ordering, mpsc};

    fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn label_pos(out: &egui::FullOutput, label: &str) -> egui::Pos2 {
        out.shapes
            .iter()
            .find_map(|item| match &item.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()).center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{label} missing from real Device UI"))
    }

    fn board_pos(out: &egui::FullOutput, x: f32, y: f32) -> egui::Pos2 {
        let (left, top, scale) = out
            .shapes
            .iter()
            .find_map(|item| match &item.shape {
                egui::Shape::LineSegment {
                    points: [a, b],
                    stroke,
                } if stroke.color == egui::Color32::GRAY
                    && (a.y - b.y).abs() < 0.01
                    && (a.x - b.x).abs() > 650. =>
                {
                    let scale = (b.x - a.x).abs() / WIDTH as f32;
                    Some((a.x.min(b.x), a.y - HEIGHT as f32 * scale * 0.25, scale))
                }
                _ => None,
            })
            .expect("real board geometry");
        egui::pos2(left + (x + 0.5) * scale, top + (y + 0.5) * scale)
    }

    #[test]
    fn device_page_opens_real_offline_board_and_replays_mouse_without_ipc() {
        let (tx, jobs) = mpsc::sync_channel(8);
        let (_, reads) = mpsc::sync_channel(1);
        let mut app = App::new(tx, reads, Arc::default(), Default::default(), None);
        app.view = View::Device;
        app.draft.display.flip = true;
        app.preview_demand.store(PREVIEW_OFF, Ordering::Relaxed);
        let original = app.draft.clone();
        let ctx = egui::Context::default();
        Paint::from(true, 0).apply(&ctx, true);

        let draw = |app: &mut App, time, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(720., 590.),
                    )),
                    time: Some(time),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let out = draw(&mut app, 1.0, vec![]);
        let pos = out
            .shapes
            .iter()
            .find_map(|item| match &item.shape {
                egui::Shape::Text(text) if text.galley.text() == OPEN => {
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()).center())
                }
                _ => None,
            })
            .expect("device page exposes a named touch-test button");
        draw(
            &mut app,
            1.1,
            vec![
                egui::Event::PointerMoved(pos),
                button(pos, true),
                button(pos, false),
            ],
        );
        assert!(app.touch_preview.is_open());
        draw(&mut app, 1.2, vec![]);
        let out = draw(&mut app, 1.25, vec![]);
        let center = out
            .shapes
            .iter()
            .find_map(|item| match &item.shape {
                egui::Shape::LineSegment {
                    points: [a, b],
                    stroke,
                } if stroke.color == egui::Color32::GRAY
                    && (a.y - b.y).abs() < 0.01
                    && (a.x - b.x).abs() > 650. =>
                {
                    Some(a.lerp(*b, 0.5))
                }
                _ => None,
            })
            .expect("rendered calibration board must have a horizontal guide");
        draw(
            &mut app,
            1.3,
            vec![
                egui::Event::PointerMoved(center),
                button(center, true),
                button(center, false),
            ],
        );
        let tap = app.touch_preview.last.unwrap_or_else(|| {
            panic!(
                "no tap at {center:?}, mapped {:?}, pointer {:?}, open {}",
                app.touch_preview
                    .viewport
                    .and_then(|v| v.to_canvas(point(center))),
                app.touch_preview.pointer,
                app.touch_preview.open
            )
        });
        assert_eq!(tap.kind, GestureKind::Tap);
        assert_eq!(tap.start.x, 479);
        let right = center + egui::vec2(100., 0.);
        draw(&mut app, 2.0, vec![button(center, true)]);
        draw(&mut app, 2.1, vec![egui::Event::PointerMoved(right)]);
        draw(&mut app, 2.2, vec![button(right, false)]);
        assert_eq!(
            app.touch_preview.last.unwrap().kind,
            GestureKind::Swipe(Direction::Left)
        );
        draw(
            &mut app,
            2.3,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!app.touch_preview.is_open());
        assert_eq!(app.draft, original);
        assert!(jobs.try_recv().is_err());
    }

    #[test]
    fn actual_device_board_selects_cpu_and_gpu_without_editing_or_new_ipc() {
        use crate::ui::tests::state;
        use vk_core::config::{Card, CardPlacement, Metric};
        let (tx, jobs) = mpsc::sync_channel(8);
        let (updates, reads) = mpsc::sync_channel(1);
        let mut app = App::new(tx, reads, Arc::default(), Default::default(), None);
        app.view = View::Device;
        app.preview_demand.store(PREVIEW_OFF, Ordering::Relaxed);
        let card = |metric, x, locked| Card {
            placement: Some(CardPlacement {
                x,
                y: 65,
                width: 220,
                height: 140,
            }),
            locked,
            ..Card::metric(metric)
        };
        app.draft.cards = vec![card(Metric::Cpu, 50, true), card(Metric::Gpu, 460, false)];
        app.active = 1;
        let original = app.draft.clone();
        let ctx = egui::Context::default();
        Paint::from(true, 0).apply(&ctx, true);
        let mut time = 5.;
        let mut draw = |app: &mut App, events| {
            time += 0.09;
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(720., 590.),
                    )),
                    time: Some(time),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let entry = label_pos(&draw(&mut app, vec![]), OPEN);
        draw(&mut app, click(entry));
        assert!(app.touch_preview.is_open());
        let out = draw(&mut app, vec![]);
        let out = draw(&mut app, click(board_pos(&out, 115., 120.)));
        assert!(
            app.touch_preview
                .pages
                .details()
                .label()
                .contains("负载 -- · 温度 -- · 功耗 --")
        );
        label_pos(&out, app.touch_preview.pages.details().label().as_str());

        // Only the already-received status is read, after the real modal is open.
        let mut st = state("touch-detail-demo", 4);
        st.config = original.clone();
        st.reading.cpu_pct = Some(0);
        st.reading.cpu_temp = Some(-3);
        st.reading.cpu_watts = Some(47);
        st.reading.gpu_pct = Some(61);
        st.reading.gpu_watts = Some(0);
        app.apply_status(st.clone());
        let out = draw(&mut app, vec![]);
        let out = draw(&mut app, click(board_pos(&out, 115., 120.)));
        assert_eq!(app.touch_preview.last.unwrap().kind, GestureKind::Tap);
        assert!(
            app.touch_preview
                .pages
                .details()
                .label()
                .contains("负载 0% · 温度 -3 °C · 功耗 47 W")
        );
        label_pos(&out, app.touch_preview.pages.details().label().as_str());
        assert_eq!(app.active, 1);

        let rotate = label_pos(&out, "模拟画面旋转 180°");
        draw(&mut app, click(rotate));
        assert!(app.touch_preview.flipped);
        assert!(
            !app.touch_preview
                .pages
                .details()
                .label()
                .contains("读数快照 ·")
        );
        let out = draw(&mut app, vec![]);
        let out = draw(&mut app, click(board_pos(&out, 959. - 500., 359. - 120.)));
        assert_eq!(app.touch_preview.last.unwrap().end.x, 500);
        assert!(
            app.touch_preview
                .pages
                .details()
                .label()
                .contains("负载 61% · 温度 -- · 功耗 0 W")
        );
        label_pos(&out, app.touch_preview.pages.details().label().as_str());

        let gpu_at = |out: &egui::FullOutput| board_pos(out, 959. - 500., 359. - 120.);
        let missing = |app: &App, out: &egui::FullOutput| {
            let text = app.touch_preview.pages.details().label();
            assert!(text.starts_with(Metric::Gpu.label()));
            assert!(text.contains("负载 -- · 温度 -- · 功耗 --"), "{text}");
            label_pos(out, text.as_str());
        };
        // A fresh status does not update a snapshot in place.
        st.reading.gpu_pct = Some(73);
        app.apply_status(st.clone());
        draw(&mut app, vec![]);
        assert!(
            app.touch_preview
                .pages
                .details()
                .label()
                .contains("负载 61%")
        );

        // The old card remains selected, but its value expires without another tap.
        st.sample_stale = true;
        app.apply_status(st.clone());
        let out = draw(&mut app, vec![]);
        missing(&app, &out);
        st.sample_stale = false;
        app.apply_status(st.clone());
        let out = draw(&mut app, vec![]);
        missing(&app, &out);
        draw(&mut app, click(gpu_at(&out)));
        assert!(
            app.touch_preview
                .pages
                .details()
                .label()
                .contains("负载 73% · 温度 -- · 功耗 0 W")
        );

        // A fresh replacement daemon is not the source of the old snapshot.
        st.instance = "touch-detail-new-daemon".into();
        st.reading.gpu_pct = Some(88);
        app.apply_status(st.clone());
        let out = draw(&mut app, vec![]);
        missing(&app, &out);
        draw(&mut app, click(gpu_at(&out)));
        assert!(
            app.touch_preview
                .pages
                .details()
                .label()
                .contains("负载 88%")
        );

        // Exercise the real offline event and recovery without an extra request.
        updates.send(crate::ui::Output::Offline).ok().unwrap();
        let out = draw(&mut app, vec![]);
        assert!(!app.online);
        missing(&app, &out);
        app.apply_status(st);
        let out = draw(&mut app, vec![]);
        missing(&app, &out);
        let blank = board_pos(&out, 30., 30.);
        let out = draw(&mut app, click(blank));
        assert!(
            !app.touch_preview
                .pages
                .details()
                .label()
                .contains("读数快照 ·")
        );

        draw(&mut app, click(board_pos(&out, 959. - 500., 359. - 120.)));
        assert!(
            app.touch_preview
                .pages
                .details()
                .label()
                .contains("读数快照 ·")
        );
        let close = label_pos(&draw(&mut app, vec![]), "关闭触控测试");
        draw(&mut app, click(close));
        assert!(!app.touch_preview.is_open());
        assert!(
            !app.touch_preview
                .pages
                .details()
                .label()
                .contains("读数快照 ·")
        );
        assert_eq!(app.active, 1);
        assert_eq!(app.draft, original);
        assert!(!app.history.available(false));
        assert!(jobs.try_recv().is_err());
    }

    #[test]
    fn real_board_swipes_use_saved_order_and_physical_direction_even_when_flipped() {
        use crate::ui::tests::state;
        use vk_core::config::{Card, CardPlacement, Metric, Preset};

        let (tx, jobs) = mpsc::sync_channel(8);
        let (_, reads) = mpsc::sync_channel(1);
        let mut app = App::new(tx, reads, Arc::default(), Default::default(), None);
        app.view = View::Device;
        app.preview_demand.store(PREVIEW_OFF, Ordering::Relaxed);
        let card = |metric, x| Card {
            placement: Some(CardPlacement {
                x,
                y: 65,
                width: 210,
                height: 125,
            }),
            ..Card::metric(metric)
        };
        app.draft.cards = vec![card(Metric::Cpu, 40)];
        app.draft.presets = vec![
            Preset {
                name: "GPU saved".into(),
                cards: vec![card(Metric::Gpu, 490)],
                visual: None,
            },
            Preset {
                name: "Clock saved".into(),
                cards: vec![card(Metric::Clock, 360)],
                visual: None,
            },
        ];
        let original = app.draft.clone();
        let ctx = egui::Context::default();
        Paint::from(true, 0).apply(&ctx, true);
        let mut time = 10.;
        let mut draw = |app: &mut App, elapsed, events| {
            time += elapsed;
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(720., 590.),
                    )),
                    time: Some(time),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        fn swipe(
            draw: &mut impl FnMut(&mut App, f64, Vec<egui::Event>) -> egui::FullOutput,
            app: &mut App,
            a: egui::Pos2,
            b: egui::Pos2,
        ) -> egui::FullOutput {
            draw(
                app,
                0.12,
                vec![egui::Event::PointerMoved(a), button(a, true)],
            );
            draw(app, 0.12, vec![egui::Event::PointerMoved(b)]);
            draw(app, 0.12, vec![button(b, false)])
        }
        let working = "离线预演页 1/3 · 工作画布";
        let gpu = "离线预演页 2/3 · GPU saved";
        let clock = "离线预演页 3/3 · Clock saved";
        let entry = label_pos(&draw(&mut app, 0.1, vec![]), OPEN);
        draw(&mut app, 0.1, click(entry));
        let out = draw(&mut app, 0.1, vec![]);
        label_pos(&out, working);
        let (left, right) = (board_pos(&out, 570., 200.), board_pos(&out, 825., 200.));
        let out = swipe(&mut draw, &mut app, left, right);
        label_pos(&out, working); // the first page does not wrap
        let out = draw(&mut app, 0.1, click(board_pos(&out, 105., 115.)));
        assert!(
            app.touch_preview
                .pages
                .details()
                .label()
                .starts_with(Metric::Cpu.label())
        );
        label_pos(&out, app.touch_preview.pages.details().label().as_str());
        let out = swipe(&mut draw, &mut app, right, left);
        label_pos(&out, gpu);
        assert_eq!(
            app.touch_preview.last.unwrap().kind,
            GestureKind::Swipe(Direction::Left)
        );
        assert!(
            !app.touch_preview
                .pages
                .details()
                .label()
                .contains("读数快照 ·")
        );

        let mut simulated = state("offline-page-replay", 6);
        simulated.config = original.clone();
        simulated.reading.gpu_pct = Some(0);
        simulated.reading.gpu_watts = Some(90);
        app.apply_status(simulated);
        let out = draw(&mut app, 0.1, vec![]);
        let out = draw(&mut app, 0.1, click(board_pos(&out, 545., 120.)));
        let detail = app.touch_preview.pages.details().label();
        assert!(detail.starts_with(Metric::Gpu.label()));
        assert!(detail.contains("负载 0% · 温度 -- · 功耗 90 W"));
        label_pos(&out, detail.as_str());

        let flip = label_pos(&out, "模拟画面旋转 180°");
        draw(&mut app, 0.1, click(flip));
        assert!(app.touch_preview.flipped);
        let out = draw(&mut app, 0.1, vec![]);
        label_pos(&out, gpu);
        let (left, right) = (board_pos(&out, 570., 200.), board_pos(&out, 825., 200.));
        let out = swipe(&mut draw, &mut app, right, left);
        label_pos(&out, clock);
        assert_eq!(
            app.touch_preview.last.unwrap().kind,
            GestureKind::Swipe(Direction::Right)
        );
        assert!(
            !app.touch_preview
                .pages
                .details()
                .label()
                .contains("读数快照 ·")
        );
        let out = swipe(&mut draw, &mut app, right, left);
        label_pos(&out, clock); // the last page does not wrap

        let (top, bottom) = (board_pos(&out, 450., 82.), board_pos(&out, 450., 252.));
        let out = swipe(&mut draw, &mut app, bottom, top);
        label_pos(&out, clock);
        assert_eq!(
            app.touch_preview.last.unwrap().kind,
            GestureKind::Swipe(Direction::Down)
        );
        draw(&mut app, 0.1, vec![button(left, true)]);
        let out = draw(&mut app, 0.62, vec![button(left, false)]);
        label_pos(&out, clock);
        assert_eq!(app.touch_preview.last.unwrap().kind, GestureKind::LongPress);

        draw(&mut app, 0.1, vec![button(left, true)]);
        draw(&mut app, 0.1, vec![egui::Event::PointerMoved(right)]);
        draw(&mut app, 0.1, vec![egui::Event::PointerGone]);
        let out = draw(&mut app, 0.1, vec![button(right, false)]);
        label_pos(&out, clock);
        for unlock_before_release in [false, true] {
            draw(&mut app, 0.1, vec![button(left, true)]);
            let sim = app
                .touch_preview
                .active
                .as_mut()
                .expect("real captured press");
            sim.set_locked(true);
            if unlock_before_release {
                sim.set_locked(false);
            }
            draw(&mut app, 0.1, vec![egui::Event::PointerMoved(right)]);
            let out = draw(&mut app, 0.1, vec![button(right, false)]);
            label_pos(&out, clock);
        }

        let out = swipe(&mut draw, &mut app, left, right);
        label_pos(&out, gpu);
        assert_eq!(
            app.touch_preview.last.unwrap().kind,
            GestureKind::Swipe(Direction::Left)
        );
        assert!(
            !app.touch_preview
                .pages
                .details()
                .label()
                .contains("读数快照 ·")
        );
        let close = label_pos(&out, "关闭触控测试");
        draw(&mut app, 0.1, click(close));
        assert!(!app.touch_preview.is_open());
        assert!(jobs.try_recv().is_err());

        // Reopening takes the working canvas and its configured orientation anew.
        app.online = false;
        let entry = label_pos(&draw(&mut app, 0.1, vec![]), OPEN);
        draw(&mut app, 0.1, click(entry));
        label_pos(&draw(&mut app, 0.1, vec![]), working);
        assert!(!app.touch_preview.flipped);
        assert_eq!(app.draft, original);
        assert_eq!(app.active, 0);
        assert!(!app.history.available(false));
        assert!(jobs.try_recv().is_err());
    }

    struct BoardFixture {
        app: App,
        ctx: egui::Context,
        jobs: mpsc::Receiver<Job>,
        time: f64,
    }

    impl BoardFixture {
        fn new() -> Self {
            use vk_core::config::{Card, CardPlacement, Metric, Preset};

            let (tx, jobs) = mpsc::sync_channel(8);
            let (_, reads) = mpsc::sync_channel(1);
            let mut app = App::new(tx, reads, Arc::default(), Default::default(), None);
            app.view = View::Device;
            app.preview_demand.store(PREVIEW_OFF, Ordering::Relaxed);
            app.draft.display.flip = true;
            app.draft.cards = vec![Card {
                placement: Some(CardPlacement {
                    x: 400,
                    y: 115,
                    width: 150,
                    height: 135,
                }),
                ..Card::metric(Metric::Cpu)
            }];
            app.draft.presets = vec![Preset {
                name: "保存页".into(),
                cards: vec![Card::metric(Metric::Gpu)],
                visual: None,
            }];
            let ctx = egui::Context::default();
            Paint::from(true, 0).apply(&ctx, true);
            Self {
                app,
                ctx,
                jobs,
                time: 1.,
            }
        }

        fn draw(&mut self, elapsed: f64, events: Vec<egui::Event>) -> egui::FullOutput {
            self.draw_with_focus(elapsed, events, true)
        }

        fn draw_with_focus(
            &mut self,
            elapsed: f64,
            events: Vec<egui::Event>,
            focused: bool,
        ) -> egui::FullOutput {
            self.time += elapsed;
            self.ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(720., 590.),
                    )),
                    time: Some(self.time),
                    focused,
                    events,
                    ..Default::default()
                },
                |ctx| self.app.draw_workspace(ctx),
            )
        }

        fn open(&mut self) -> egui::FullOutput {
            let pos = label_pos(&self.draw(0.1, vec![]), OPEN);
            self.draw(0.1, click(pos));
            self.draw(0.1, vec![])
        }

        fn lock(&mut self, out: &egui::FullOutput) -> egui::FullOutput {
            self.draw(0.1, click(label_pos(out, WIPE_ENABLE)));
            let out = self.draw(0.1, vec![]);
            label_pos(&out, WIPE_HINT);
            assert!(self.app.touch_preview.wipe.locked());
            out
        }

        fn repaint_from_board(&self) -> bool {
            self.ctx
                .repaint_causes()
                .iter()
                .any(|cause| cause.file.ends_with("touch_preview.rs"))
        }
    }

    #[test]
    fn actual_device_memory_detail_is_a_read_only_snapshot() {
        use crate::ui::tests::state;
        use vk_core::config::Metric;

        let mut board = BoardFixture::new();
        board.app.draft.cards[0].metric = Metric::Memory;
        board.app.draft.cards[0].locked = true;
        let original = board.app.draft.clone();
        let out = board.open();
        let center = |out: &egui::FullOutput| board_pos(out, 470., 170.);
        let check = |board: &BoardFixture, out: &egui::FullOutput, fields: &str| {
            let expected = format!("内存 读数快照 · {fields}");
            assert_eq!(board.app.touch_preview.pages.details().label(), expected);
            label_pos(out, &expected);
        };
        let missing = "已用 -- · 总量 -- · 使用率 --";
        let zero = "已用 0.0 GiB · 总量 16.0 GiB · 使用率 0%";
        let newer = "已用 9.0 GiB · 总量 16.0 GiB · 使用率 56%";

        let out = board.draw(0.1, click(center(&out)));
        check(&board, &out, missing);

        let mut status = state("touch-ram", 1);
        status.config = original.clone();
        status.reading.ram_used = Some(0);
        status.reading.ram_total = Some(16 << 30);
        board.app.apply_status(status.clone());
        let out = board.draw(0.1, click(center(&out)));
        check(&board, &out, zero);

        status.reading.ram_used = Some(9 << 30);
        board.app.apply_status(status.clone());
        let out = board.draw(0.1, vec![]);
        check(&board, &out, zero);
        let out = board.draw(0.1, click(center(&out)));
        check(&board, &out, newer);

        status.sample_stale = true;
        board.app.apply_status(status.clone());
        let out = board.draw(0.1, vec![]);
        check(&board, &out, missing);
        status.sample_stale = false;
        board.app.apply_status(status.clone());
        let out = board.draw(0.1, vec![]);
        check(&board, &out, missing);
        let out = board.draw(0.1, click(center(&out)));
        check(&board, &out, newer);

        status.reading.ram_used = Some(10 << 30);
        board.app.apply_status(status);
        let out = board.lock(&out);
        let out = board.draw(0.1, click(center(&out)));
        check(&board, &out, newer);
        board.draw(0.1, click(label_pos(&out, "关闭触控测试")));
        assert!(!board.app.touch_preview.is_open());
        assert_eq!(board.app.draft, original);
        assert_eq!(board.app.active, 0);
        assert!(!board.app.history.available(false));
        assert!(board.jobs.try_recv().is_err());
    }

    #[test]
    fn actual_device_disk_detail_reads_only_the_tapped_volume() {
        use crate::ui::tests::state;
        use vk_core::{
            config::{Card, CardPlacement, Metric},
            disk_capacity::{DiskSpace, DiskVolume},
        };

        let mut board = BoardFixture::new();
        board.app.draft.display.flip = false;
        board.app.draft.cards[0].metric = Metric::Disk;
        board.app.draft.cards[0].disk_letter = Some('D');
        board.app.draft.cards[0].locked = true;
        board.app.draft.cards.push(Card {
            placement: Some(CardPlacement {
                x: 100,
                y: 115,
                width: 150,
                height: 135,
            }),
            ..Card::metric(Metric::Disk)
        });
        let original = board.app.draft.clone();
        let out = board.open();
        let explicit = |out: &egui::FullOutput| board_pos(out, 470., 170.);
        let automatic = |out: &egui::FullOutput| board_pos(out, 170., 170.);
        let check = |board: &BoardFixture, out: &egui::FullOutput, fields: &str| {
            let expected = format!("磁盘容量 读数快照 · {fields}");
            assert_eq!(board.app.touch_preview.pages.details().label(), expected);
            label_pos(out, &expected);
        };
        let absent = "盘符 D: · 总量 -- · 可用 --";
        let zero = "盘符 D: · 总量 32.0 GiB · 可用 0.0 GiB";
        let newer = "盘符 D: · 总量 32.0 GiB · 可用 7.0 GiB";
        let auto = "盘符 C: · 总量 64.0 GiB · 可用 4.0 GiB";

        let out = board.draw(0.1, click(explicit(&out)));
        check(&board, &out, absent);

        let mut status = state("touch-disk", 1);
        status.config = original.clone();
        status.reading.disk_volumes = vec![
            DiskVolume {
                letter: 'C',
                space: DiskSpace::new(64 << 30, 4 << 30),
            },
            DiskVolume {
                letter: 'D',
                space: DiskSpace::new(32 << 30, 0),
            },
        ];
        status.reading.disk_read_bps = Some(0.);
        status.reading.disk_write_bps = Some(1024.);
        board.app.apply_status(status.clone());
        let out = board.draw(0.1, click(explicit(&out)));
        check(&board, &out, zero);
        status.reading.disk_volumes[1].space = DiskSpace::new(32 << 30, 7 << 30);
        board.app.apply_status(status.clone());
        let out = board.draw(0.1, vec![]);
        check(&board, &out, zero);
        let out = board.draw(0.1, click(automatic(&out)));
        check(&board, &out, auto);
        let volume = status.reading.disk_volumes.pop().unwrap();
        board.app.apply_status(status.clone());
        let out = board.draw(0.1, click(explicit(&out)));
        check(&board, &out, absent);

        status.reading.disk_volumes.push(volume);
        board.app.apply_status(status.clone());
        let out = board.draw(0.1, vec![]);
        check(&board, &out, absent);
        let out = board.draw(0.1, click(explicit(&out)));
        check(&board, &out, newer);
        status.sample_stale = true;
        board.app.apply_status(status.clone());
        let out = board.draw(0.1, vec![]);
        check(&board, &out, absent);
        status.sample_stale = false;
        board.app.apply_status(status);
        let out = board.draw(0.1, vec![]);
        check(&board, &out, absent);
        let out = board.draw(0.1, click(explicit(&out)));
        check(&board, &out, newer);

        let out = board.lock(&out);
        let out = board.draw(0.1, click(automatic(&out)));
        check(&board, &out, newer);
        board.draw(0.1, click(label_pos(&out, "关闭触控测试")));
        assert!(!board.app.touch_preview.is_open());
        assert_eq!(board.app.draft, original);
        assert_eq!(board.app.active, 0);
        assert!(!board.app.history.available(false));
        assert!(board.jobs.try_recv().is_err());
    }

    #[test]
    fn actual_device_network_detail_reuses_aggregate_rates_without_a_new_read() {
        use crate::ui::tests::state;
        use vk_core::config::Metric;

        let mut board = BoardFixture::new();
        board.app.draft.cards[0].metric = Metric::Network;
        let original = board.app.draft.clone();
        let out = board.open();
        let center = |out: &egui::FullOutput| board_pos(out, 470., 170.);
        let check = |board: &BoardFixture, out: &egui::FullOutput, fields: &str| {
            let expected = format!("网络流量 读数快照 · {fields}");
            assert_eq!(board.app.touch_preview.pages.details().label(), expected);
            label_pos(out, &expected);
        };
        let missing = "上传 -- · 下载 --";
        let zero = "上传 0 KiB/s · 下载 1.5 MiB/s";
        let partial = "上传 2 KiB/s · 下载 --";
        let out = board.draw(0.1, click(center(&out)));
        check(&board, &out, missing);

        let mut status = state("touch-network", 1);
        status.config = original.clone();
        status.reading.up = Some(0);
        status.reading.down = Some(1_572_864);
        board.app.apply_status(status.clone());
        let out = board.draw(0.1, click(center(&out)));
        check(&board, &out, zero);

        status.reading.up = Some(2048);
        status.reading.down = None;
        board.app.apply_status(status.clone());
        let out = board.draw(0.1, vec![]);
        check(&board, &out, zero);
        let tap = center(&out);
        standby_board(&mut board, &out, tap);
        let out = board.draw(0.1, click(tap));
        assert!(board.app.touch_preview.standby.is_black());
        check(&board, &out, zero);
        let out = board.draw(0.1, click(label_pos(&out, STANDBY_EXIT)));
        let out = board.draw(0.1, click(center(&out)));
        check(&board, &out, partial);

        status.sample_stale = true;
        board.app.apply_status(status.clone());
        let out = board.draw(0.1, vec![]);
        check(&board, &out, missing);
        status.sample_stale = false;
        board.app.apply_status(status.clone());
        let out = board.draw(0.1, vec![]);
        check(&board, &out, missing);
        let out = board.draw(0.1, click(center(&out)));
        check(&board, &out, partial);

        status.reading.down = Some(4096);
        board.app.apply_status(status);
        let out = board.lock(&out);
        let out = board.draw(0.1, click(center(&out)));
        check(&board, &out, partial);
        board.draw(0.1, click(label_pos(&out, "关闭触控测试")));
        assert!(!board.app.touch_preview.is_open());
        assert_eq!(board.app.draft, original);
        assert_eq!(board.app.active, 0);
        assert_eq!(
            board.app.preview_demand.load(Ordering::Relaxed),
            PREVIEW_OFF
        );
        assert!(!board.app.history.available(false));
        assert!(board.jobs.try_recv().is_err());
    }

    #[test]
    fn real_offline_wipe_lock_blocks_gestures_then_holds_at_physical_corner() {
        let mut f = BoardFixture::new();
        let original = f.app.draft.clone();
        let out = f.open();
        let mut status = crate::ui::tests::state("offline-wipe-mock", 1);
        status.config = original.clone();
        status.reading.cpu_pct = Some(0);
        f.app.apply_status(status);
        let center = board_pos(&out, 470., 170.);
        let out = f.draw(0.1, click(center));
        let last = f.app.touch_preview.last;
        let detail = f.app.touch_preview.pages.details().label();
        assert!(detail.starts_with(vk_core::config::Metric::Cpu.label()));
        assert!(detail.contains("负载 0%"));
        let out = f.lock(&out);
        let working = "离线预演页 1/2 · 工作画布";
        let corner = label_pos(&out, "2 秒");
        let (left, right) = (board_pos(&out, 180., 190.), board_pos(&out, 770., 190.));
        assert!(corner.x > right.x && corner.y < right.y);
        let out = f.draw(0.1, click(label_pos(&out, "模拟画面旋转 180°")));
        assert!(f.app.touch_preview.flipped);

        f.draw(0.1, click(board_pos(&out, 105., 115.)));
        f.draw(0.1, vec![button(left, true)]);
        f.draw(0.7, vec![button(left, false)]);
        f.draw(0.1, vec![button(right, true)]);
        f.draw(0.12, vec![egui::Event::PointerMoved(left)]);
        let out = f.draw(0.12, vec![button(left, false)]);
        label_pos(&out, working);
        label_pos(&out, detail.as_str());
        assert_eq!(f.app.touch_preview.last, last);
        assert!(!f.repaint_from_board());

        let corner = label_pos(&out, "2 秒");
        f.draw(0.1, vec![button(corner, true)]);
        f.draw(
            0.7,
            vec![egui::Event::PointerMoved(corner + egui::vec2(3., 4.))],
        );
        let out = f.draw(1.29, vec![]);
        label_pos(&out, WIPE_HINT);
        assert!(
            f.repaint_from_board(),
            "only the pending hold asks for one deadline"
        );
        assert!(f.app.touch_preview.wipe.locked());
        let out = f.draw(0.02, vec![]);
        assert!(!f.app.touch_preview.wipe.locked());
        assert!(f.app.touch_preview.active.is_none());
        label_pos(&out, working);
        f.draw(0.1, vec![button(corner, false)]);
        assert_eq!(f.app.touch_preview.last, last);
        assert!(!f.repaint_from_board());

        f.draw(0.1, vec![button(right, true)]);
        f.draw(0.12, vec![egui::Event::PointerMoved(left)]);
        let out = f.draw(0.12, vec![button(left, false)]);
        label_pos(&out, "离线预演页 2/2 · 保存页");
        assert_eq!(
            f.app.touch_preview.last.unwrap().kind,
            GestureKind::Swipe(Direction::Right),
        );
        assert_eq!(f.app.draft, original);
        assert_eq!(f.app.preview_demand.load(Ordering::Relaxed), PREVIEW_OFF);
        assert!(!f.app.history.available(false));
        assert!(f.jobs.try_recv().is_err());
    }

    #[test]
    fn real_offline_wipe_lock_cancels_interrupted_holds_and_resets_on_close() {
        let mut f = BoardFixture::new();
        let original = f.app.draft.clone();
        let out = f.open();
        let out = f.lock(&out);
        let corner = label_pos(&out, "2 秒");
        let outside = board_pos(&out, 760., 100.);

        // Starting outside then entering is not an unlock, nor is reentering
        // after a departure in the same raw input frame.
        f.draw(0.1, vec![button(outside, true)]);
        f.draw(0.25, vec![egui::Event::PointerMoved(corner)]);
        f.draw(2.1, vec![]);
        assert!(f.app.touch_preview.wipe.locked());
        f.draw(0.1, vec![button(corner, false)]);

        f.draw(0.1, vec![button(corner, true)]);
        f.draw(0.3, vec![button(corner, false)]);
        f.draw(2.1, vec![]);
        assert!(f.app.touch_preview.wipe.locked());

        let interruptions = [
            vec![
                egui::Event::PointerMoved(outside),
                egui::Event::PointerMoved(corner),
            ],
            vec![egui::Event::PointerGone, egui::Event::PointerMoved(corner)],
            vec![egui::Event::WindowFocused(false)],
            vec![button(corner, false)],
            vec![button(outside, false)],
        ];
        for events in interruptions {
            f.draw(0.1, vec![button(corner, true)]);
            // The interruption must win if first observed at the deadline.
            f.draw(2.01, events);
            f.draw(2.1, vec![]);
            assert!(f.app.touch_preview.wipe.locked());
            assert!(!f.repaint_from_board());
            f.draw(0.1, vec![button(corner, false)]);
        }
        f.draw(0.1, vec![button(corner, true)]);
        f.draw_with_focus(0.35, vec![], false);
        f.draw(2.1, vec![]);
        assert!(f.app.touch_preview.wipe.locked());
        assert!(!f.repaint_from_board());
        f.draw(0.1, vec![button(corner, false)]);

        // Closing intentionally still works, and a pending old hold cannot
        // escape into the newly opened rehearsal.
        f.draw(0.1, vec![button(corner, true)]);
        f.draw(
            0.4,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!f.app.touch_preview.is_open());
        f.draw(2.1, vec![button(corner, false)]);
        let out = f.open();
        label_pos(&out, "离线预演页 1/2 · 工作画布");
        assert!(!f.app.touch_preview.wipe.locked());
        assert!(f.app.touch_preview.last.is_none());
        assert_eq!(f.app.draft, original);
        assert!(f.jobs.try_recv().is_err());
    }

    fn standby_board(
        f: &mut BoardFixture,
        out: &egui::FullOutput,
        center: egui::Pos2,
    ) -> egui::FullOutput {
        f.draw(0.1, click(label_pos(out, STANDBY_ENTER)));
        let out = f.draw(0.1, vec![]);
        label_pos(&out, STANDBY_EXIT);
        label_pos(&out, STANDBY_HINT);
        assert!(out.shapes.iter().any(|s| matches!(
            &s.shape, egui::Shape::Rect(rect)
                if rect.fill == egui::Color32::BLACK
                    && rect.rect.width() > 650.
                    && rect.rect.height() > 220.
                    && rect.rect.contains(center)
        )));
        assert!(f.app.touch_preview.standby.is_black());
        out
    }

    #[test]
    fn real_standby_paints_only_black_until_two_complete_in_bounds_taps() {
        let mut f = BoardFixture::new();
        let original = f.app.draft.clone();
        let out = f.open();
        let (near, near2) = (board_pos(&out, 470., 170.), board_pos(&out, 478., 174.));
        let out = f.draw(0.1, click(near));
        let last = f.app.touch_preview.last;
        let detail = f.app.touch_preview.pages.details().label();
        assert_eq!(last.unwrap().kind, GestureKind::Tap);
        standby_board(&mut f, &out, near);

        // The pre-standby tap and a leftover release are not the first tap.
        f.draw(0.08, vec![button(near, false)]);
        let out = f.draw(0.08, click(near));
        label_pos(&out, STANDBY_HINT);
        assert!(f.app.touch_preview.standby.is_black());
        assert!(!f.repaint_from_board());

        let out = f.draw(0.09, vec![button(near2, true)]);
        label_pos(&out, STANDBY_HINT);
        assert!(f.app.touch_preview.standby.is_black());
        let out = f.draw(0.07, vec![button(near2, false)]);
        assert!(!f.app.touch_preview.standby.is_black());
        board_pos(&out, 470., 170.); // the normal calibration guides returned
        label_pos(&out, "离线预演页 1/2 · 工作画布");
        label_pos(&out, detail.as_str());
        assert_eq!(f.app.touch_preview.last, last);
        assert_eq!(f.app.draft, original);
        assert_eq!(f.app.preview_demand.load(Ordering::Relaxed), PREVIEW_OFF);
        assert!(!f.app.history.available(false));
        assert!(f.jobs.try_recv().is_err());
    }

    #[test]
    fn real_standby_rejects_expired_far_interrupted_and_non_tap_pairs() {
        let mut f = BoardFixture::new();
        let mut out = f.open();
        let (near, far) = (board_pos(&out, 460., 160.), board_pos(&out, 710., 170.));
        let outside = board_pos(&out, 464., -14.);
        let cases = [
            vec![(0.45, click(near))],
            vec![(0.10, click(far))],
            vec![(0.08, vec![button(near, false)]), (0.08, click(near))],
            vec![(0.08, vec![egui::Event::PointerGone]), (0.08, click(near))],
            vec![
                (0.08, vec![egui::Event::WindowFocused(false)]),
                (0.08, click(near)),
            ],
            vec![
                (
                    0.08,
                    vec![
                        egui::Event::PointerMoved(outside),
                        egui::Event::PointerMoved(near),
                    ],
                ),
                (0.08, click(near)),
            ],
            vec![
                (0.08, vec![button(near, true)]),
                (0.65, vec![button(near, false)]),
                (0.08, click(near)),
            ],
            vec![
                (0.06, vec![button(near, true)]),
                (0.06, vec![egui::Event::PointerMoved(far)]),
                (0.06, vec![button(far, false)]),
                (0.06, click(near)),
            ],
            vec![
                (0.06, vec![button(near, true)]),
                (0.06, vec![egui::Event::PointerMoved(outside)]),
                (0.06, vec![button(near, false)]),
                (0.06, click(near)),
            ],
        ];
        for (case, events) in cases.into_iter().enumerate() {
            standby_board(&mut f, &out, near);
            f.draw(0.08, click(near));
            for (elapsed, input) in events {
                out = f.draw(elapsed, input);
            }
            assert!(f.app.touch_preview.standby.is_black(), "case {case}");
            label_pos(&out, "离线预演页 1/2 · 工作画布");
            assert!(f.app.touch_preview.last.is_none());
            f.draw(0.08, click(label_pos(&out, STANDBY_EXIT)));
            out = f.draw(0.08, vec![]);
            assert!(!f.app.touch_preview.standby.is_black());
        }

        standby_board(&mut f, &out, near);
        f.draw(0.08, click(near));
        f.draw_with_focus(0.07, vec![], false);
        let out = f.draw(0.08, click(near));
        assert!(f.app.touch_preview.standby.is_black());
        f.draw(0.08, click(label_pos(&out, "关闭触控测试")));
        assert!(!f.app.touch_preview.is_open());
        let out = f.open();
        label_pos(&out, STANDBY_ENTER);
        assert!(!f.app.touch_preview.standby.is_black());
        assert!(f.app.touch_preview.last.is_none());
        assert!(f.jobs.try_recv().is_err());
    }

    #[test]
    fn real_wipe_lock_keeps_standby_entry_disabled_and_cannot_be_double_tapped_away() {
        let mut f = BoardFixture::new();
        let out = f.open();
        let center = board_pos(&out, 465., 155.);
        standby_board(&mut f, &out, center);
        let out = f.draw(0.08, click(center));
        let out = f.lock(&out);
        assert!(!f.app.touch_preview.standby.is_black());
        let mark = label_pos(&out, "2 秒");
        let out = f.draw(0.08, click(label_pos(&out, STANDBY_ENTER)));
        label_pos(&out, WIPE_HINT);
        f.draw(0.08, click(mark));
        let out = f.draw(0.11, click(mark));
        label_pos(&out, WIPE_HINT);
        assert!(f.app.touch_preview.wipe.locked());
        assert!(!f.app.touch_preview.standby.is_black());
        assert!(f.app.touch_preview.last.is_none());
        assert!(!f.repaint_from_board());
        assert!(f.jobs.try_recv().is_err());
    }

    #[test]
    fn real_standby_transitions_do_not_replay_other_taps_from_the_same_frame() {
        let mut f = BoardFixture::new();
        let out = f.open();
        let center = board_pos(&out, 465., 155.);
        let mut enters = click(center);
        enters.extend(click(label_pos(&out, STANDBY_ENTER)));
        f.draw(0.1, enters);
        let out = f.draw(0.1, click(center));
        label_pos(&out, STANDBY_HINT);
        assert!(f.app.touch_preview.standby.is_black());
        assert!(f.app.touch_preview.last.is_none());

        let mut exits = click(center);
        exits.extend(click(label_pos(&out, STANDBY_EXIT)));
        let out = f.draw(0.1, exits);
        board_pos(&out, 465., 155.);
        assert!(!f.app.touch_preview.standby.is_black());
        assert!(f.app.touch_preview.last.is_none());
        assert!(
            !f.app
                .touch_preview
                .pages
                .details()
                .label()
                .contains("读数快照")
        );

        let out = f.draw(0.1, vec![]);
        standby_board(&mut f, &out, center);
        f.draw(0.08, click(center));
        let mut wakes = click(center);
        wakes.extend(click(center));
        let out = f.draw(0.12, wakes);
        assert!(!f.app.touch_preview.standby.is_black());
        assert!(f.app.touch_preview.last.is_none());
        assert!(
            !f.app
                .touch_preview
                .pages
                .details()
                .label()
                .contains("读数快照")
        );

        f.draw(0.12, click(board_pos(&out, 465., 155.)));
        assert_eq!(f.app.touch_preview.last.unwrap().kind, GestureKind::Tap);
        assert!(
            f.app
                .touch_preview
                .pages
                .details()
                .label()
                .contains("读数快照")
        );
        assert!(f.jobs.try_recv().is_err());
    }

    fn drag_board(f: &mut BoardFixture, from: egui::Pos2, to: egui::Pos2) -> egui::FullOutput {
        f.draw(
            0.08,
            vec![egui::Event::PointerMoved(from), button(from, true)],
        );
        f.draw(0.08, vec![egui::Event::PointerMoved(to)]);
        f.draw(0.08, vec![button(to, false)])
    }

    #[test]
    fn real_quick_controls_use_the_physical_top_and_return_without_reflow() {
        let mut f = BoardFixture::new();
        let original = f.app.draft.clone();
        let out = f.open();
        let top = board_pos(&out, 465., 55.);
        let just_outside = board_pos(&out, 465., 56.);
        let inner = board_pos(&out, 465., 170.);
        let viewport = f.app.touch_preview.viewport;
        assert!(f.app.touch_preview.flipped);
        f.draw(0.08, click(top));
        assert!(f.app.touch_preview.controls.is_none());
        f.draw(0.08, vec![button(top, true)]);
        f.draw(0.62, vec![button(top, false)]);
        assert!(f.app.touch_preview.controls.is_none());
        drag_board(&mut f, top, board_pos(&out, 465., 4.));
        assert!(f.app.touch_preview.controls.is_none());
        drag_board(&mut f, just_outside, inner);
        assert!(f.app.touch_preview.controls.is_none());

        let out = drag_board(&mut f, top, inner);
        assert!(f.app.touch_preview.controls.is_some());
        assert_eq!(f.app.touch_preview.viewport, viewport);
        let title = label_pos(&out, quick_controls::TITLE);
        assert!(title.y > board_pos(&out, 465., 0.).y);
        assert!(title.y < board_pos(&out, 465., 90.).y);
        assert_eq!(
            f.app.touch_preview.last.unwrap().kind,
            GestureKind::Swipe(Direction::Up),
        );

        let last = f.app.touch_preview.last;
        let out = f.draw(0.08, click(inner));
        assert!(f.app.touch_preview.controls.is_some());
        assert_eq!(f.app.touch_preview.last, last);
        assert!(!f.repaint_from_board());
        let mut coalesced = click(inner);
        coalesced.extend(click(label_pos(&out, quick_controls::RETURN)));
        f.draw(0.12, coalesced);
        assert!(f.app.touch_preview.controls.is_none());
        assert_eq!(f.app.touch_preview.last, last);
        assert!(
            !f.app
                .touch_preview
                .pages
                .details()
                .label()
                .contains("读数快照")
        );
        let out = f.draw(0.12, click(inner));
        assert!(
            f.app
                .touch_preview
                .pages
                .details()
                .label()
                .contains("读数快照")
        );

        f.draw(0.1, click(label_pos(&out, "模拟画面旋转 180°")));
        assert!(!f.app.touch_preview.flipped);
        let out = f.draw(0.1, vec![]);
        let (top, inner) = (board_pos(&out, 465., 22.), board_pos(&out, 465., 170.));
        let out = drag_board(&mut f, top, inner);
        label_pos(&out, quick_controls::TITLE);
        assert_eq!(
            f.app.touch_preview.last.unwrap().kind,
            GestureKind::Swipe(Direction::Down),
        );
        label_pos(&out, "离线预演页 1/2 · 工作画布");
        assert_eq!(f.app.draft, original);
        assert_eq!(f.app.preview_demand.load(Ordering::Relaxed), PREVIEW_OFF);
        assert!(!f.app.history.available(false));
        assert!(f.jobs.try_recv().is_err());
    }

    fn visible_picker_label(out: &egui::FullOutput, name: &str) -> Option<egui::Pos2> {
        out.shapes.iter().find_map(|item| match &item.shape {
            egui::Shape::Text(text) if text.galley.text() == name => {
                let center = egui::Rect::from_min_size(text.pos, text.galley.size()).center();
                item.clip_rect.contains(center).then_some(center)
            }
            _ => None,
        })
    }

    #[test]
    fn real_quick_page_picker_scrolls_selects_and_never_changes_config() {
        let mut f = BoardFixture::new();
        let template = f.app.draft.presets[0].clone();
        f.app.draft.presets = (1..=12)
            .map(|i| vk_core::config::Preset {
                name: format!("保存页 {i}"),
                ..template.clone()
            })
            .collect();
        let original = f.app.draft.clone();
        let out = f.open();
        let top = board_pos(&out, 460., 25.);
        let inner = board_pos(&out, 460., 176.);
        let working = "离线预演页 1/13 · 工作画布";
        drag_board(&mut f, top, inner);
        let out = f.draw(0.08, vec![]);
        let out = f.draw(0.08, click(label_pos(&out, "50%")));
        assert!(f.app.touch_preview.brightness == quick_controls::Brightness::Half);
        f.draw(0.08, click(label_pos(&out, quick_controls::CHOOSE_PAGE)));
        let out = f.draw(0.08, vec![]);
        label_pos(&out, working);
        let cursor = visible_picker_label(&out, "1. 工作画布").unwrap();
        assert!(visible_picker_label(&out, "13. 保存页 12").is_none());

        f.draw(0.08, click(label_pos(&out, quick_controls::BACK)));
        let out = f.draw(0.08, vec![]);
        label_pos(&out, quick_controls::TITLE);
        label_pos(&out, working);
        assert!(visible_picker_label(&out, quick_controls::BACK).is_none());
        f.draw(0.08, click(label_pos(&out, quick_controls::CHOOSE_PAGE)));
        let out = f.draw(0.08, vec![]);
        let page = visible_picker_label(&out, "2. 保存页 1").unwrap();
        let out = f.draw_with_focus(0.08, click(page), false);
        label_pos(&out, working);
        assert!(f.app.touch_preview.controls.is_none());
        drag_board(&mut f, top, inner);
        let out = f.draw(0.08, vec![]);
        f.draw(0.08, click(label_pos(&out, quick_controls::CHOOSE_PAGE)));

        let mut out = f.draw(0.08, vec![]);
        for _ in 0..8 {
            if visible_picker_label(&out, "13. 保存页 12").is_some() {
                break;
            }
            out = f.draw(
                0.08,
                vec![
                    egui::Event::PointerMoved(cursor),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0., -158.),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert!(visible_picker_label(&out, "1. 工作画布").is_none());
        assert!(visible_picker_label(&out, "当前：离线预演页 1/13 · 工作画布").is_some());
        let selected =
            visible_picker_label(&out, "13. 保存页 12").expect("real wheel scrolled list");
        let last = f.app.touch_preview.last;
        let mut batch = click(inner);
        batch.extend(click(selected));
        let out = f.draw(0.12, batch);
        label_pos(&out, "离线预演页 13/13 · 保存页 12");
        assert!(f.app.touch_preview.controls.is_none());
        assert_eq!(f.app.touch_preview.last, last);
        assert!(f.app.touch_preview.brightness == quick_controls::Brightness::Half);
        assert!(
            !f.app
                .touch_preview
                .pages
                .details()
                .label()
                .contains("读数快照")
        );

        let out = standby_board(&mut f, &out, inner);
        assert!(visible_picker_label(&out, quick_controls::CHOOSE_PAGE).is_none());
        let out = f.draw(0.08, click(label_pos(&out, STANDBY_EXIT)));
        let out = f.lock(&out);
        drag_board(&mut f, top, inner);
        assert!(f.app.touch_preview.controls.is_none());
        label_pos(&out, "离线预演页 13/13 · 保存页 12");
        f.draw(0.08, click(label_pos(&out, "关闭触控测试")));
        assert!(!f.app.touch_preview.is_open());
        let reopened = f.open();
        label_pos(&reopened, working);
        assert!(f.app.touch_preview.brightness == quick_controls::Brightness::Full);
        assert_eq!(f.app.draft, original);
        assert_eq!(f.app.preview_demand.load(Ordering::Relaxed), PREVIEW_OFF);
        assert!(!f.app.history.available(false));
        assert!(f.jobs.try_recv().is_err());
    }

    #[test]
    fn real_quick_page_picker_pins_current_page_after_swiping_beyond_the_list() {
        let mut f = BoardFixture::new();
        let template = f.app.draft.presets[0].clone();
        f.app.draft.presets = (0..12)
            .map(|_| vk_core::config::Preset {
                name: "同名页".into(),
                ..template.clone()
            })
            .collect();
        let original = f.app.draft.clone();
        let out = f.open();
        let left = board_pos(&out, 240., 165.);
        let right = board_pos(&out, 725., 165.);
        let top = board_pos(&out, 460., 25.);
        let inner = board_pos(&out, 460., 176.);
        for index in 2..=13 {
            let out = drag_board(&mut f, right, left);
            label_pos(&out, &format!("离线预演页 {index}/13 · 同名页"));
        }

        drag_board(&mut f, top, inner);
        let out = f.draw(0.08, vec![]);
        f.draw(0.08, click(label_pos(&out, quick_controls::CHOOSE_PAGE)));
        let out = f.draw(0.08, vec![]);
        // egui exposes the repaint causes of the preceding pass.
        assert!(
            f.repaint_from_board(),
            "entering must redraw without more input"
        );
        assert!(visible_picker_label(&out, "13. 同名页").is_none());
        assert!(visible_picker_label(&out, "当前：离线预演页 13/13 · 同名页").is_some());

        f.draw(0.08, click(label_pos(&out, quick_controls::BACK)));
        let out = f.draw(0.08, vec![]);
        // egui exposes the repaint causes of the preceding pass.
        assert!(
            f.repaint_from_board(),
            "returning must redraw without more input"
        );
        label_pos(&out, quick_controls::TITLE);
        label_pos(&out, "离线预演页 13/13 · 同名页");
        f.draw(0.08, click(label_pos(&out, quick_controls::CHOOSE_PAGE)));
        let out = f.draw(0.08, vec![]);
        let work = visible_picker_label(&out, "1. 工作画布").unwrap();
        let out = f.draw(0.08, click(work));
        label_pos(&out, "离线预演页 1/13 · 工作画布");
        assert!(f.app.touch_preview.controls.is_none());
        assert_eq!(f.app.draft, original);
        assert!(f.jobs.try_recv().is_err());
    }

    #[test]
    fn real_quick_controls_do_not_offer_empty_saved_pages() {
        let mut f = BoardFixture::new();
        f.app.draft.presets.clear();
        let out = f.open();
        let top = board_pos(&out, 460., 25.);
        let inner = board_pos(&out, 460., 176.);
        let out = drag_board(&mut f, top, inner);
        label_pos(&out, quick_controls::TITLE);
        assert!(visible_picker_label(&out, quick_controls::CHOOSE_PAGE).is_none());
        label_pos(&out, "离线预演页 1/1 · 工作画布");
        assert!(f.jobs.try_recv().is_err());
    }

    #[test]
    fn real_quick_brightness_only_dims_board_pixels_and_resets_on_exit() {
        let mut f = BoardFixture::new();
        let original = f.app.draft.clone();
        let out = f.open();
        let top = board_pos(&out, 460., 25.);
        let inner = board_pos(&out, 460., 176.);
        let probe = board_pos(&out, 105., 271.);
        // Software-composite a flat board pixel from the actual clipped draw
        // rectangles in order. The probe avoids guides, cards, and controls.
        let pixel = |out: &egui::FullOutput| {
            use egui::Color32;
            let mut rgba = Color32::TRANSPARENT;
            let mut board_seen = false;
            for clipped in &out.shapes {
                if let egui::Shape::Rect(r) = &clipped.shape
                    && r.rect.width() > 650.
                    && r.rect.height() > 220.
                    && r.rect.contains(probe)
                    && clipped.clip_rect.contains(probe)
                {
                    let [r, g, b, a] = r.fill.to_array();
                    let over = |src: u8, dst: u8| {
                        src.saturating_add(
                            ((u16::from(dst) * u16::from(255 - a) + 127) / 255) as u8,
                        )
                    };
                    let [dr, dg, db, da] = rgba.to_array();
                    rgba = Color32::from_rgba_premultiplied(
                        over(r, dr),
                        over(g, dg),
                        over(b, db),
                        over(a, da),
                    );
                    board_seen = true;
                }
            }
            assert!(board_seen);
            rgba
        };
        let original_pixel = pixel(&out);
        assert_ne!(original_pixel, egui::Color32::BLACK);
        drag_board(&mut f, top, inner);
        let out = f.draw(0.1, vec![]);
        let out = f.draw(0.1, click(label_pos(&out, "50%")));
        let half = pixel(&out);
        let out = f.draw(0.1, click(label_pos(&out, "25%")));
        let quarter = pixel(&out);
        assert!(
            0 < quarter.r() && quarter.r() < half.r() && half.r() < original_pixel.r(),
            "25% {quarter:?}, 50% {half:?}, 100% {original_pixel:?}"
        );
        let out = f.draw(0.1, click(label_pos(&out, "100%")));
        assert_eq!(pixel(&out), original_pixel);
        let out = f.draw(0.1, click(label_pos(&out, "25%")));
        let out = f.draw(0.1, click(label_pos(&out, quick_controls::BLACK)));
        assert_eq!(pixel(&out), egui::Color32::BLACK);
        let out = f.draw(0.1, vec![]);
        assert_eq!(pixel(&out), egui::Color32::BLACK);
        let out = f.draw(0.1, click(label_pos(&out, STANDBY_EXIT)));
        assert_eq!(pixel(&out), quarter);
        f.lock(&out);
        let out = drag_board(&mut f, top, inner);
        assert!(f.app.touch_preview.controls.is_none());
        assert_eq!(pixel(&out), quarter);
        f.draw(0.1, click(label_pos(&out, "关闭触控测试")));
        assert!(!f.app.touch_preview.is_open());
        let out = f.open();
        assert_eq!(pixel(&out), original_pixel);
        assert_eq!(f.app.draft, original);
        assert_eq!(f.app.preview_demand.load(Ordering::Relaxed), PREVIEW_OFF);
        assert!(!f.app.history.available(false));
        assert!(f.jobs.try_recv().is_err());
    }

    #[test]
    fn real_quick_controls_drop_cancellation_and_open_only_the_local_black_rehearsal() {
        let mut f = BoardFixture::new();
        let original = f.app.draft.clone();
        let out = f.open();
        let top = board_pos(&out, 478., 25.);
        let inner = board_pos(&out, 478., 190.);
        f.draw(0.08, vec![button(top, true)]);
        f.draw(
            0.08,
            vec![egui::Event::PointerMoved(inner), egui::Event::PointerGone],
        );
        f.draw(0.08, vec![button(inner, false)]);
        assert!(f.app.touch_preview.controls.is_none());

        f.draw(0.08, vec![button(top, true)]);
        f.draw(0.08, vec![egui::Event::PointerMoved(inner)]);
        f.draw(
            0.08,
            vec![button(inner, false), egui::Event::WindowFocused(false)],
        );
        assert!(f.app.touch_preview.controls.is_none());

        let out = drag_board(&mut f, top, inner);
        label_pos(&out, quick_controls::TITLE);
        f.draw_with_focus(0.08, vec![], false);
        assert!(f.app.touch_preview.controls.is_none());

        let out = drag_board(&mut f, top, inner);
        label_pos(&out, quick_controls::TITLE);
        f.draw(0.08, click(label_pos(&out, "关闭触控测试")));
        assert!(!f.app.touch_preview.is_open());
        assert!(f.app.touch_preview.controls.is_none());
        let out = f.open();
        let top = board_pos(&out, 478., 25.);
        let inner = board_pos(&out, 478., 190.);
        drag_board(&mut f, top, inner);
        let out = f.draw(0.08, vec![]);
        let out = f.draw(0.08, click(label_pos(&out, quick_controls::BLACK)));
        label_pos(&out, STANDBY_HINT);
        assert!(f.app.touch_preview.standby.is_black());
        assert!(f.app.touch_preview.controls.is_none());
        assert!(out.shapes.iter().rev().any(|item| matches!(
            &item.shape, egui::Shape::Rect(rect)
                if rect.fill == egui::Color32::BLACK
                    && rect.rect.width() > 650.
                    && rect.rect.contains(inner)
        )));
        drag_board(&mut f, top, inner);
        assert!(f.app.touch_preview.standby.is_black());
        assert!(f.app.touch_preview.controls.is_none());
        f.draw(0.08, click(inner));
        let out = f.draw(0.15, click(inner));
        assert!(!f.app.touch_preview.standby.is_black());
        assert!(f.app.touch_preview.controls.is_none());

        f.lock(&out);
        let out = drag_board(&mut f, top, inner);
        label_pos(&out, WIPE_HINT);
        assert!(f.app.touch_preview.controls.is_none());
        f.draw(0.08, click(label_pos(&out, "关闭触控测试")));
        assert!(!f.app.touch_preview.is_open());
        let out = f.open();
        label_pos(&out, "离线预演页 1/2 · 工作画布");
        assert!(f.app.touch_preview.controls.is_none());
        assert!(!f.app.touch_preview.wipe.locked());
        assert_eq!(f.app.draft, original);
        assert!(f.jobs.try_recv().is_err());
    }

    #[test]
    fn outside_press_or_cancel_cannot_become_a_new_in_bounds_gesture() {
        let mut state = Preview::default();
        let view = TouchViewport::new(0., 0., 960., 360., false).unwrap();
        let inside = egui::pos2(60., 60.);
        state.update_viewport(view);
        state.event(view, 1, &button(egui::pos2(-1., 60.), true), None);
        state.event(view, 2, &button(inside, false), None);
        assert!(state.last.is_none());
        state.event(view, 3, &button(inside, true), None);
        state.event(view, 4, &egui::Event::PointerGone, None);
        state.event(view, 5, &button(inside, false), None);
        assert!(state.last.is_none());
        state.event(view, 6, &button(inside, true), None);
        state.event(view, 556, &button(inside, false), None);
        assert_eq!(state.last.unwrap().kind, GestureKind::LongPress);
    }
}
