//! Local single-pointer calibration board; it never sends device or OS actions.
mod details;
mod pages;

use super::{HEIGHT, Paint, WIDTH, egui, workspace};
use vk_core::touch_sim::{
    ContactEvent, Direction, Gesture, GestureKind, ReplayEvent, ReplaySource, TouchSimulator,
    TouchViewport, WindowPoint,
};
use vk_core::{config::Config, monitor::Reading};

const OPEN: &str = "离线触控测试";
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
            *self = Self {
                open: true,
                flipped: config.display.flip,
                pages: pages::Pages::from_config(config),
                ..Self::default()
            };
        }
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
                ui.checkbox(&mut self.flipped, "模拟画面旋转 180°");

                let native = egui::vec2(WIDTH as f32, HEIGHT as f32);
                let height = (screen.height() - 258.).max(1.);
                let scale = (width / native.x).min(height / native.y);
                let (slot, _) = ui
                    .allocate_exact_size(egui::vec2(width, native.y * scale), egui::Sense::hover());
                let rect = egui::Rect::from_center_size(slot.center(), native * scale);
                if let (Some(raw), Some(mapped)) =
                    (viewport(rect, false), viewport(rect, self.flipped))
                {
                    self.update_viewport(mapped);
                    let visible = rect.intersect(ui.clip_rect());
                    ctx.input(|input| {
                        if input.focused {
                            let at_ms = (input.time * 1000.) as u64;
                            for event in &input.events {
                                if let egui::Event::PointerButton {
                                    pos,
                                    button: egui::PointerButton::Primary,
                                    ..
                                } = *event
                                    && !visible.contains(pos)
                                {
                                    self.cancel();
                                } else {
                                    self.event(mapped, at_ms, event, sample);
                                }
                            }
                        } else {
                            self.cancel();
                        }
                    });

                    let pointer = self.pointer.filter(|p| raw.to_canvas(point(*p)).is_some());
                    paint_board(
                        ui,
                        paint,
                        rect,
                        pointer,
                        self.active.is_some(),
                        self.pages.details(),
                        self.flipped,
                    );
                    if let Some((r, m)) = pointer
                        .and_then(|p| Some((raw.to_canvas(point(p))?, mapped.to_canvas(point(p))?)))
                    {
                        ui.label(format!(
                            "原始模拟坐标 ({}, {}) · 画布坐标 ({}, {})",
                            r.x, r.y, m.x, m.y
                        ));
                    } else {
                        ui.label("原始模拟坐标 (—, —) · 画布坐标 (—, —)");
                    }
                }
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
                    .on_hover_text("屏面向左滑下一页，向右滑上一页；只预演保存页的轮廓。");
                ui.add(egui::Label::new(self.pages.details().label()).truncate());
                if ui.button("关闭触控测试").clicked() {
                    ui.close();
                }
            });
        if modal.should_close() {
            *self = Self::default();
        }
    }

    fn update_viewport(&mut self, viewport: TouchViewport) {
        if self.viewport != Some(viewport) {
            self.active = None;
            self.last = None;
            self.pages.details_mut().clear();
            self.viewport = Some(viewport);
        }
    }

    fn cancel(&mut self) {
        self.active = None;
        self.pointer = None;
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
                    self.active = viewport.to_canvas(point(pos)).map(|_| {
                        let mut sim = TouchSimulator::new(viewport);
                        feed(&mut sim, ContactEvent::Press(point(pos)));
                        sim
                    });
                } else if let Some(mut sim) = self.active.take()
                    && let Some(gesture) = feed(&mut sim, ContactEvent::Release(point(pos)))
                {
                    self.last = Some(gesture);
                    if let GestureKind::Swipe(direction) = gesture.kind {
                        self.pages.swipe(direction, self.flipped);
                    }
                    self.pages.details_mut().inspect(gesture, sample);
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
    use crate::ui::{App, PREVIEW_OFF, View};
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

    fn click(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            button(pos, true),
            button(pos, false),
        ]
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
