//! Studio-only transient banner rehearsal. Paints above the editor's canvas;
//! it never alters the frame texture, status, draft, or device output.
use super::{App, CardDrag, Paint, PlacementDrag, View, workspace};
use eframe::egui::{self, Color32, Rect, RichText, Sense, Stroke, StrokeKind, pos2, vec2};
use std::time::{Duration, Instant};
use vk_core::{ipc::Request, live_banner::DISPLAY_TIME};

const SHOW: &str = "模拟提示条";
const NOTICE: &str = "模拟：构建完成";
const DISMISS: &str = "关闭";
const LIVE_TEST: &str = "测试：构建完成";
const OUTPUT_ROUTE_BANNER: &str = "默认播放输出切换时提示";
const VOLUME_BANNER: &str = "主输出音量变化时显示横幅";

#[derive(Default)]
pub(super) struct Banner {
    until: Option<Instant>,
    preview_visible: bool,
    painted_frame: Option<u64>,
    release_tracking_frame: Option<u64>,
    interrupted_drag_frame: Option<u64>,
}

impl Banner {
    fn show(&mut self, now: Instant) {
        self.until = Some(now + DISPLAY_TIME);
    }

    pub(super) fn dismiss(&mut self) {
        self.until = None;
    }

    pub(super) fn hide(&mut self) {
        self.preview_visible = false;
        self.dismiss();
    }

    pub(super) fn tracks_release(&self, ctx: &egui::Context) -> bool {
        self.release_tracking_frame == Some(ctx.cumulative_frame_nr())
    }

    pub(super) fn blocks_card_drag(&self, ctx: &egui::Context) -> bool {
        self.interrupted_drag_frame == Some(ctx.cumulative_frame_nr())
    }

    fn remaining(&mut self, now: Instant) -> Option<Duration> {
        let left = self.until?.saturating_duration_since(now);
        if left.is_zero() {
            self.dismiss();
            return None;
        }
        Some(left)
    }
}

pub(super) struct BannerFrame {
    rect: Rect,
    clip: Rect,
    left: Duration,
}

impl BannerFrame {
    pub(super) fn covers(&self, point: egui::Pos2) -> bool {
        self.rect.contains(point) && self.clip.contains(point)
    }
}

fn window_interrupted(ctx: &egui::Context) -> bool {
    ctx.input(|i| {
        let viewport = i.viewport();
        !i.focused
            || viewport.focused == Some(false)
            || viewport.minimized == Some(true)
            || viewport.close_requested()
            || i.events
                .iter()
                .any(|event| matches!(event, egui::Event::WindowFocused(false)))
    })
}

impl App {
    pub(super) fn local_banner_blocked(&self, ctx: &egui::Context) -> Option<&'static str> {
        if self.monitor || self.clean || self.view != View::Canvas {
            return Some("只在画布编辑模式中演练。");
        }
        if self.online
            && self
                .state
                .as_ref()
                .is_some_and(vk_core::ipc::State::output_is_black)
        {
            return Some("清黑屏时不显示演练提示。");
        }
        window_interrupted(ctx).then_some("工作室窗口未激活。")
    }

    pub(super) fn begin_local_banner_input(&mut self, ctx: &egui::Context) {
        let frame = ctx.cumulative_frame_nr();
        // Both drop surfaces use the same input policy for the whole frame.
        // Preview may expire the timer partway through laying out this UI.
        if self.local_banner.until.is_some() {
            self.local_banner.release_tracking_frame = Some(frame);
        }
        let painted = self.local_banner.painted_frame.take();
        if painted.is_some_and(|drawn| Some(drawn) == frame.checked_sub(1))
            && window_interrupted(ctx)
        {
            // Pointer releases and focus loss can arrive together. The banner
            // will not paint this frame, so finish neither kind of card drag.
            self.local_banner.interrupted_drag_frame = Some(frame);
        }
        if self.local_banner.blocks_card_drag(ctx) {
            let sorting = egui::DragAndDrop::has_payload_of_type::<CardDrag>(ctx);
            if sorting || egui::DragAndDrop::has_payload_of_type::<PlacementDrag>(ctx) {
                // Only discard egui's drag state for our own card payloads.
                ctx.stop_dragging();
            }
            if sorting {
                egui::DragAndDrop::take_payload::<CardDrag>(ctx);
            }
            self.reset_placement_gesture(ctx);
        }
    }

    pub(super) fn local_banner_button(&mut self, ui: &mut egui::Ui, paint: Paint) {
        let blocked = self.local_banner_blocked(ui.ctx()).or_else(|| {
            (!self.local_banner.preview_visible).then_some("先滚回副屏画布，再模拟提示条。")
        });
        let response = ui.add_enabled(blocked.is_none(), egui::Button::new(SHOW));
        let response = match blocked {
            Some(reason) => response.on_disabled_hover_text(reason),
            None => response.on_hover_text("3 秒后收起。仅当前编辑窗口可见，不发送到副屏。"),
        };
        workspace::focus_ring(ui, &response, paint, 7);
        if response.clicked() {
            self.local_banner.show(Instant::now());
        }
    }

    pub(super) fn live_banner_test_button(&mut self, ui: &mut egui::Ui, paint: Paint) {
        let blocked = if !self.online {
            Some("连接后台后才能发送测试提示。")
        } else {
            match self.state.as_ref() {
                Some(s) if s.banner_supported && (s.paused || s.output_is_black()) => {
                    Some("暂停、清黑或启用的锁屏遮罩下不会显示提示。")
                }
                Some(s) if s.banner_supported => None,
                _ => Some("需要支持副屏提示的新版后台。"),
            }
        };
        let button = ui.add_enabled(blocked.is_none(), egui::Button::new("测试副屏提示条"));
        let button = if let Some(reason) = blocked {
            button.on_disabled_hover_text(reason)
        } else {
            button.on_hover_text("主动发送固定测试文字到当前实时输出，约 3 秒后收起。")
        };
        workspace::focus_ring(ui, &button, paint, 7);
        if button.clicked()
            && let Some(state) = &self.state
        {
            self.send(Request::ShowBanner {
                instance: state.instance.clone(),
                base: state.revision,
                text: LIVE_TEST.into(),
            });
        }
    }

    pub(super) fn volume_banner_setting(&mut self, ui: &mut egui::Ui, paint: Paint) {
        if !self.online
            || !self
                .state
                .as_ref()
                .is_some_and(|s| s.volume_banner_supported)
        {
            return;
        }
        let setting = ui
            .checkbox(&mut self.draft.display.volume_banner, VOLUME_BANNER)
            .on_hover_text("只读默认播放输出的主音量与静音变化；不录音，也不修改 Windows 音量。");
        workspace::focus_ring(ui, &setting, paint, 7);
    }

    pub(super) fn output_route_banner_setting(&mut self, ui: &mut egui::Ui, paint: Paint) {
        if !self.online
            || !self
                .state
                .as_ref()
                .is_some_and(|s| s.output_route_banner_supported)
        {
            return;
        }
        let setting = ui
            .checkbox(
                &mut self.draft.display.output_route_banner,
                OUTPUT_ROUTE_BANNER,
            )
            .on_hover_text("只提示 Windows 默认播放输出切换，不显示设备名，不监听所有蓝牙设备。");
        workspace::focus_ring(ui, &setting, paint, 7);
    }

    pub(super) fn local_banner_frame(
        &mut self,
        ui: &egui::Ui,
        screen: Rect,
        now: Instant,
    ) -> Option<BannerFrame> {
        if self.local_banner_blocked(ui.ctx()).is_some() {
            self.local_banner.hide();
            return None;
        }
        // Anchor within the visible preview. The fixed toolbar reflects this
        // geometry on its next pass; scrolling away discards rather than queues.
        let clip = ui.clip_rect().intersect(screen);
        let width = (clip.width() - 16.).min(254.);
        let fits = width >= 204. && clip.height() >= 51.;
        if fits != self.local_banner.preview_visible {
            self.local_banner.preview_visible = fits;
            ui.ctx().request_repaint();
        }
        if !fits {
            self.local_banner.dismiss();
            return None;
        }
        let left = self.local_banner.remaining(now)?;
        let rect =
            Rect::from_center_size(pos2(clip.center().x, clip.top() + 27.), vec2(width, 38.));
        Some(BannerFrame { rect, clip, left })
    }

    pub(super) fn draw_local_banner(
        &mut self,
        ui: &mut egui::Ui,
        frame: BannerFrame,
        paint: Paint,
    ) {
        let BannerFrame { rect, clip, left } = frame;
        self.local_banner.painted_frame = Some(ui.ctx().cumulative_frame_nr());
        let p = ui.painter().with_clip_rect(clip);
        p.rect_filled(
            rect.translate(vec2(0., 2.)),
            19,
            Color32::from_black_alpha(86),
        );
        p.rect_filled(rect, 19, paint.card);
        p.rect_stroke(
            rect,
            19,
            Stroke::new(1.0_f32, paint.blue),
            StrokeKind::Inside,
        );
        p.circle_filled(pos2(rect.left() + 15., rect.center().y), 3., paint.blue);
        // A card hidden underneath the banner must not respond to a click/drag
        // in its covered area. The close button is painted and hit-tested above it.
        ui.interact(
            rect,
            ui.id().with("local-banner"),
            Sense::CLICK | Sense::DRAG,
        );
        let label = Rect::from_min_max(
            pos2(rect.left() + 25., rect.top()),
            pos2(rect.right() - 76., rect.bottom()),
        );
        ui.place(
            label,
            egui::Label::new(RichText::new(NOTICE).strong().color(paint.ink)).truncate(),
        );
        let close_rect =
            Rect::from_center_size(pos2(rect.right() - 38., rect.center().y), vec2(58., 28.));
        let close = ui.place(
            close_rect,
            egui::Button::new(DISMISS).wrap_mode(egui::TextWrapMode::Extend),
        );
        workspace::focus_ring(ui, &close, paint, 7);
        if close.clicked() {
            self.local_banner.dismiss();
            ui.ctx().request_repaint();
        } else {
            ui.ctx().request_repaint_after(left);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::click;
    use crate::ui::{Job, Output, tests::state};
    use std::{path::PathBuf, sync::mpsc};

    #[test]
    fn expires_at_three_seconds_and_the_latest_click_replaces_the_deadline() {
        let mut banner = Banner::default();
        let start = Instant::now();
        let t = |ms| start + Duration::from_millis(ms);
        assert_eq!(banner.remaining(start), None);
        banner.show(start);
        assert_eq!(banner.remaining(t(2999)), Some(Duration::from_millis(1)));
        assert_eq!(banner.remaining(t(3000)), None);
        banner.show(t(4000));
        banner.show(t(5000));
        assert!(banner.remaining(t(7000)).is_some());
        banner.dismiss();
        assert_eq!(banner.remaining(t(7001)), None);
    }

    fn app() -> (App, mpsc::Receiver<Job>) {
        let (tx, jobs) = mpsc::sync_channel(4);
        let (_, read) = mpsc::sync_channel(1);
        (
            App::new(tx, read, Default::default(), PathBuf::new(), None),
            jobs,
        )
    }

    fn frame(
        app: &mut App,
        ctx: &egui::Context,
        width: f32,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 420.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |u| {
                    let paint = Paint::from(true, 0);
                    app.canvas_top(u, paint);
                    app.preview(u, paint, 280.);
                });
            },
        )
    }

    fn text_layout(out: &egui::FullOutput, key: &str) -> Option<(Rect, usize)> {
        fn search(shape: &egui::Shape, clip: Rect, key: &str) -> Option<(Rect, usize)> {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| search(s, clip, key)),
                egui::Shape::Text(t) if t.galley.job.text == key => {
                    let rect = t.visual_bounding_rect().intersect(clip);
                    rect.is_positive().then_some((rect, t.galley.rows.len()))
                }
                _ => None,
            }
        }
        out.shapes
            .iter()
            .find_map(|c| search(&c.shape, c.clip_rect, key))
    }

    fn label(out: &egui::FullOutput, key: &str) -> Option<egui::Pos2> {
        text_layout(out, key).map(|(rect, _)| rect.center())
    }

    #[test]
    fn device_test_is_explicit_revision_checked_and_does_not_modify_the_draft() {
        let (mut app, jobs) = app();
        let ctx = egui::Context::default();
        Paint::from(true, 0).apply(&ctx, true);
        let mut status = state("banner-instance", 8);
        status.banner_supported = true;
        app.apply_status(status.clone());
        let before = app.draft.clone();
        let draw = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(960., 740.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| app.device(ui, Paint::from(true, 0)));
                },
            )
        };
        let banner_jobs = || {
            jobs.try_iter()
                .filter(|job| {
                    !matches!(
                        job,
                        Job::WakePreview | Job::Request(Request::SensorPage { .. })
                    )
                })
                .collect::<Vec<_>>()
        };
        let _ = draw(&mut app, vec![]);
        let out = draw(&mut app, vec![]);
        let pos = label(&out, "测试副屏提示条").expect("live button is in Device");
        assert!(banner_jobs().is_empty());
        let _ = draw(&mut app, click(pos));
        assert!(matches!(
            banner_jobs().as_slice(),
            [Job::Request(Request::ShowBanner { instance, base: 8, text })]
                if instance == "banner-instance" && text == LIVE_TEST
        ));
        assert_eq!(app.draft, before);
        assert!(app.local_banner.until.is_none());
        use vk_core::ipc::{SessionLockState, SessionLockStatus};
        let mut paused = status.clone();
        paused.paused = true;
        let mut black = status.clone();
        black.black = true;
        let mut unsupported = status.clone();
        unsupported.banner_supported = false;
        let mask = |state| {
            let mut masked = status.clone();
            masked.session_lock = Some(SessionLockStatus {
                listening: true,
                blanked: true,
                state,
            });
            masked
        };
        for stopped in [
            paused,
            black,
            unsupported,
            mask(SessionLockState::Unknown),
            mask(SessionLockState::Locked),
        ] {
            app.apply_status(stopped);
            let _ = draw(&mut app, vec![]);
            let _ = draw(&mut app, click(pos));
            assert!(banner_jobs().is_empty());
            assert_eq!(app.draft, before);
        }
    }

    #[test]
    fn device_volume_banner_setting_requires_backend_support_and_does_not_send_a_volume_action() {
        let (mut app, jobs) = app();
        let ctx = egui::Context::default();
        Paint::from(true, 0).apply(&ctx, true);
        let mut status = state("volume-instance", 8);
        app.apply_status(status.clone());
        let draw = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(960., 740.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| app.device(ui, Paint::from(true, 0)));
                },
            )
        };
        assert!(label(&draw(&mut app, vec![]), VOLUME_BANNER).is_none());
        assert!(!app.draft.display.volume_banner);
        status.volume_banner_supported = true;
        app.apply_status(status);
        let _ = draw(&mut app, vec![]);
        let pos = label(&draw(&mut app, vec![]), VOLUME_BANNER)
            .expect("volume setting is in the supported Device page");
        let old = app.draft.clone();
        let _ = draw(&mut app, click(pos));
        let mut expected = old;
        expected.display.volume_banner = true;
        assert_eq!(
            app.draft, expected,
            "the setting edits only the ordinary draft"
        );
        assert!(jobs.try_iter().all(|job| matches!(
            job,
            Job::WakePreview | Job::Request(Request::SensorPage { .. })
        )));
    }

    #[test]
    fn output_route_banner_appears_in_the_real_device_scroll_only_when_supported() {
        use std::cell::Cell;
        let (mut app, jobs) = app();
        app.power_plan = Some(crate::ui::power_plan::test_panel());
        let ctx = egui::Context::default();
        Paint::from(true, 0).apply(&ctx, true);
        let mut status = state("route-instance", 8);
        status.volume_banner_supported = true;
        app.apply_status(status.clone());
        app.view = super::super::View::Device;
        let time = Cell::new(0.);
        let draw = |app: &mut App, events| {
            time.set(time.get() + 0.1);
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(960., 600.))),
                    time: Some(time.get()),
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let seek = |app: &mut App| {
            for _ in 0..16 {
                let view = draw(app, vec![]);
                if let Some(pos) = label(&view, OUTPUT_ROUTE_BANNER) {
                    return Some(pos);
                }
                draw(
                    app,
                    vec![
                        egui::Event::PointerMoved(pos2(570., 380.)),
                        egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: vec2(0., -185.),
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
                for _ in 0..3 {
                    draw(app, vec![]);
                }
            }
            None
        };
        assert!(
            seek(&mut app).is_none(),
            "old daemon volume support does not enable this option"
        );
        let before = app.draft.clone();
        status.output_route_banner_supported = true;
        app.apply_status(status);
        let pos = seek(&mut app).expect("the Device page scroll reaches the output route toggle");
        draw(&mut app, click(pos));
        let mut expected = before;
        expected.display.output_route_banner = true;
        assert_eq!(app.draft, expected);
        assert!(!app.draft.display.volume_banner);
        assert!(
            jobs.try_iter().all(|job| matches!(
                job,
                Job::WakePreview
                    | Job::Request(Request::SensorPage { .. } | Request::Update { .. })
            )),
            "no action request is sent by a local preference"
        );
    }

    #[test]
    fn editor_can_open_and_close_a_demo_offline_without_a_draft_or_job() {
        for width in [420., 960.] {
            let (mut app, jobs) = app();
            let draft = app.draft.clone();
            let ctx = egui::Context::default();
            Paint::from(true, 0).apply(&ctx, true);
            frame(&mut app, &ctx, width, vec![]);
            let out = frame(&mut app, &ctx, width, vec![]);
            assert!(label(&out, NOTICE).is_none());
            let start = label(&out, SHOW).expect("the demo is reachable from the canvas");
            let out = frame(&mut app, &ctx, width, click(start));
            assert!(label(&out, NOTICE).is_some());
            let (close, rows) = text_layout(&out, DISMISS).expect("a visible close button");
            assert_eq!(rows, 1);
            let close = close.center();
            frame(&mut app, &ctx, width, click(close));
            let out = frame(&mut app, &ctx, width, vec![]);
            assert!(label(&out, NOTICE).is_none());
            assert_eq!(app.draft, draft);
            assert!(jobs.try_recv().is_err(), "no IPC or preview pump work");
            assert!(app.texture.is_none(), "no new output frame");
        }
    }

    #[test]
    fn banner_close_and_body_do_not_activate_the_hidden_card() {
        use vk_core::config::CardPlacement;

        let (mut app, jobs) = app();
        let ctx = egui::Context::default();
        app.online = true;
        app.texture = Some(ctx.load_texture(
            "synthetic-preview",
            egui::ColorImage::filled([2, 2], Color32::BLACK),
            egui::TextureOptions::NEAREST,
        ));
        app.draft.cards.truncate(2);
        app.draft.cards[1].placement = Some(CardPlacement {
            x: 380,
            y: 30,
            width: 220,
            height: 112,
        });
        let frame_at = |app: &mut App, events| frame(app, &ctx, 960., events);
        frame_at(&mut app, Vec::new());
        let out = frame_at(&mut app, Vec::new());
        let start = label(&out, SHOW).unwrap();
        let out = frame_at(&mut app, click(start));
        let body = label(&out, NOTICE).unwrap();
        let close = label(&out, DISMISS).unwrap();
        frame_at(&mut app, click(body));
        assert_eq!(app.active, 0, "banner body must cover the card");
        frame_at(&mut app, click(close));
        assert_eq!(app.active, 0, "closing the banner must not click through");
        // Prove that the body point would select this card without the banner.
        frame_at(&mut app, Vec::new());
        frame_at(&mut app, click(body));
        assert_eq!(app.active, 1);
        assert!(jobs.try_recv().is_err());
    }

    #[derive(Clone, Copy, Debug)]
    enum Gesture {
        Sort,
        Move,
        Resize,
    }

    #[derive(Clone, Copy, Debug)]
    enum DropAt {
        Body,
        Close,
        BodyThenMove,
        BackOnCanvas,
        OutsideThenMove,
        BodyThenRail,
        OutsideThenRail,
        RailThenCanvas,
        Expired,
        ExpiredThenMove,
        ExpiredThenThird,
        ExpiredOutsideThenBody,
        ExpiredOffCanvasThenBody,
        Minimize,
        CloseWindow,
        FocusLoss { before_release: bool, regains: bool },
    }

    fn check_workspace_drag(gesture: Gesture, landing: DropAt) {
        use crate::ui::{CardDrag, PlacementDrag, card_tile_rect};
        use vk_core::{
            config::{Card, CardPlacement, Metric},
            ipc::Request,
            monitor::tiles,
        };

        let (mut app, jobs) = app();
        let ctx = egui::Context::default();
        let mut backend = state("isolated-banner", 7);
        backend.config.cards = vec![
            Card::metric(Metric::Cpu),
            Card {
                placement: Some(CardPlacement {
                    x: 380,
                    y: 30,
                    width: 220,
                    height: 112,
                }),
                ..Card::metric(Metric::Gpu)
            },
        ];
        if !matches!(gesture, Gesture::Sort) {
            backend.config.cards[0].placement = Some(CardPlacement {
                x: 90,
                y: 170,
                width: 170,
                height: 100,
            });
        }
        if matches!(landing, DropAt::ExpiredThenThird) {
            backend.config.cards.push(Card {
                placement: Some(CardPlacement {
                    x: 655,
                    y: 163,
                    width: 210,
                    height: 105,
                }),
                ..Card::metric(Metric::Memory)
            });
        }
        app.apply_status(backend);
        app.texture = Some(ctx.load_texture(
            "isolated-preview",
            egui::ColorImage::filled([2, 2], Color32::BLACK),
            egui::TextureOptions::NEAREST,
        ));
        let raw = |events| egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1220., 780.))),
            events,
            ..Default::default()
        };
        let draw = |app: &mut App, events| ctx.run(raw(events), |ctx| app.draw_workspace(ctx));
        draw(&mut app, Vec::new());
        let ready = draw(&mut app, Vec::new());
        let shown = draw(&mut app, click(label(&ready, SHOW).unwrap()));
        let body = label(&shown, NOTICE).unwrap();
        let close = label(&shown, DISMISS).unwrap();
        let id = app.texture.as_ref().unwrap().id();
        let screen = shown
            .shapes
            .iter()
            .find_map(|item| match &item.shape {
                egui::Shape::Mesh(m) if m.texture_id == id => Some(m.calc_bounds()),
                _ => None,
            })
            .unwrap();
        let scale = screen.width() / vk_core::WIDTH as f32;
        let bounds = tiles(&app.draft);
        let first = card_tile_rect(screen, bounds[0], scale, false);
        let second = card_tile_rect(screen, bounds[1], scale, false);
        assert!(
            second.contains(body),
            "the overlay must really cover the drop target"
        );
        let source = if matches!(gesture, Gesture::Resize) {
            first.right_top() + vec2(-2., 2.)
        } else {
            first.center()
        };
        let outside = pos2(body.x, second.bottom() - 6.);
        let rail_target = || {
            let p = label(&shown, Metric::Gpu.label()).expect("visible GPU layer row");
            assert!(p.x < screen.left());
            p
        };
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let before = app.draft.clone();
        draw(
            &mut app,
            vec![egui::Event::PointerMoved(source), press(source, true)],
        );
        let covered = draw(&mut app, vec![egui::Event::PointerMoved(body)]);
        assert_eq!(
            covered.platform_output.cursor_icon,
            egui::CursorIcon::NotAllowed
        );
        if matches!(gesture, Gesture::Sort) {
            assert!(egui::DragAndDrop::has_payload_of_type::<CardDrag>(&ctx));
        } else {
            let drag = egui::DragAndDrop::payload::<PlacementDrag>(&ctx).unwrap();
            assert_eq!(
                drag.grip == egui::Align2::CENTER_CENTER,
                matches!(gesture, Gesture::Move)
            );
        }

        let expired = matches!(
            landing,
            DropAt::Expired
                | DropAt::ExpiredThenMove
                | DropAt::ExpiredThenThird
                | DropAt::ExpiredOutsideThenBody
                | DropAt::ExpiredOffCanvasThenBody
        );
        if expired {
            // It was painted on the preceding pass but its time is now up.
            app.local_banner.show(Instant::now() - DISPLAY_TIME);
        }
        let mut release = match landing {
            DropAt::Body
            | DropAt::BodyThenMove
            | DropAt::Expired
            | DropAt::Minimize
            | DropAt::CloseWindow => vec![press(body, false)],
            DropAt::Close => {
                draw(&mut app, vec![egui::Event::PointerMoved(close)]);
                vec![press(close, false)]
            }
            DropAt::BackOnCanvas => {
                draw(&mut app, vec![egui::Event::PointerMoved(outside)]);
                vec![press(outside, false)]
            }
            DropAt::OutsideThenMove => {
                vec![press(outside, false), egui::Event::PointerMoved(source)]
            }
            DropAt::ExpiredThenMove => vec![press(body, false), egui::Event::PointerMoved(source)],
            DropAt::ExpiredThenThird => vec![
                press(body, false),
                egui::Event::PointerMoved(card_tile_rect(screen, bounds[2], scale, false).center()),
            ],
            DropAt::ExpiredOutsideThenBody => {
                vec![press(outside, false), egui::Event::PointerMoved(body)]
            }
            DropAt::ExpiredOffCanvasThenBody => vec![
                press(pos2(screen.left() - 8., body.y), false),
                egui::Event::PointerMoved(body),
            ],
            DropAt::BodyThenRail => {
                vec![press(body, false), egui::Event::PointerMoved(rail_target())]
            }
            DropAt::OutsideThenRail => vec![
                press(outside, false),
                egui::Event::PointerMoved(rail_target()),
            ],
            DropAt::RailThenCanvas => vec![
                press(rail_target(), false),
                egui::Event::PointerMoved(source),
            ],
            DropAt::FocusLoss {
                before_release,
                regains,
            } => {
                let mut input = vec![press(body, false)];
                input.insert(
                    usize::from(!before_release),
                    egui::Event::WindowFocused(false),
                );
                if regains {
                    input.push(egui::Event::WindowFocused(true));
                }
                input
            }
        };
        if matches!(landing, DropAt::BodyThenMove) {
            release.push(egui::Event::PointerMoved(outside));
        }
        let mut input = raw(release);
        let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
        if matches!(landing, DropAt::Minimize) {
            viewport.minimized = Some(true);
        }
        if matches!(landing, DropAt::CloseWindow) {
            viewport.events.push(egui::ViewportEvent::Close);
        }
        let ended = ctx.run(input, |ctx| app.draw_workspace(ctx));
        assert_eq!(
            label(&ended, NOTICE).is_some(),
            !expired
                && !matches!(
                    landing,
                    DropAt::FocusLoss { .. } | DropAt::Minimize | DropAt::CloseWindow
                ),
            "dragging is not a click to close",
        );
        assert!(!egui::DragAndDrop::has_any_payload(&ctx));
        let commits = (expired && !matches!(landing, DropAt::ExpiredOffCanvasThenBody))
            || matches!(
                landing,
                DropAt::BackOnCanvas
                    | DropAt::OutsideThenMove
                    | DropAt::OutsideThenRail
                    | DropAt::RailThenCanvas
            );
        assert_eq!(app.draft != before, commits, "{gesture:?} / {landing:?}");
        if matches!(landing, DropAt::ExpiredThenThird) {
            assert_eq!(
                app.draft
                    .cards
                    .iter()
                    .map(|card| card.metric)
                    .collect::<Vec<_>>(),
                [Metric::Gpu, Metric::Cpu, Metric::Memory],
                "the later move must not direct the release to the third card",
            );
        }
        assert_eq!(app.history.available(false), commits);
        assert_eq!(app.pending_since.is_some(), commits);
        // Give a legitimate edit the normal debounce interval without a sleep.
        app.pending_since = app
            .pending_since
            .map(|_| Instant::now() - Duration::from_millis(100));
        app.poll(&ctx);
        if commits {
            assert!(matches!(
                jobs.try_recv(),
                Ok(Job::DraftUpdate(Request::Update { base: 7, config, .. })) if *config == app.draft
            ));
        }
        // The existing preview pump wakes to stop polling on minimize;
        // a cancelled drag must never enqueue a device/draft request.
        assert!(
            jobs.try_iter()
                .all(|job| matches!(landing, DropAt::Minimize) && matches!(job, Job::WakePreview)),
            "a covered release cannot enqueue a device update",
        );
        if matches!(landing, DropAt::FocusLoss { .. }) {
            let focused = draw(&mut app, vec![egui::Event::WindowFocused(true)]);
            assert!(
                label(&focused, NOTICE).is_none(),
                "focus recovery must not reopen a banner"
            );
            draw(
                &mut app,
                vec![egui::Event::PointerMoved(source), press(source, true)],
            );
            draw(&mut app, vec![egui::Event::PointerMoved(outside)]);
            draw(&mut app, vec![press(outside, false)]);
            assert_ne!(
                app.draft, before,
                "a fresh gesture after focus recovery must work"
            );
            assert!(app.history.available(false));
        }
    }

    #[test]
    fn covered_canvas_drop_does_not_reorder_cards_or_enqueue_an_update() {
        check_workspace_drag(Gesture::Sort, DropAt::Body);
        check_workspace_drag(Gesture::Sort, DropAt::BodyThenMove);
        check_workspace_drag(Gesture::Sort, DropAt::BackOnCanvas);
    }

    #[test]
    fn covered_canvas_drop_does_not_move_or_resize_free_cards() {
        check_workspace_drag(Gesture::Move, DropAt::Body);
        check_workspace_drag(Gesture::Move, DropAt::BodyThenMove);
        check_workspace_drag(Gesture::Move, DropAt::BackOnCanvas);
        check_workspace_drag(Gesture::Resize, DropAt::Close);
        check_workspace_drag(Gesture::Resize, DropAt::BackOnCanvas);
    }

    #[test]
    fn focus_loss_before_or_after_a_release_cancels_the_drawn_banners_card_drags() {
        check_workspace_drag(
            Gesture::Sort,
            DropAt::FocusLoss {
                before_release: false,
                regains: false,
            },
        );
        check_workspace_drag(
            Gesture::Move,
            DropAt::FocusLoss {
                before_release: false,
                regains: true,
            },
        );
        check_workspace_drag(
            Gesture::Resize,
            DropAt::FocusLoss {
                before_release: true,
                regains: false,
            },
        );
        check_workspace_drag(Gesture::Move, DropAt::Minimize);
        check_workspace_drag(Gesture::Sort, DropAt::CloseWindow);
    }

    #[test]
    fn batched_move_preserves_real_drop_and_natural_expiry_does_not_cancel_it() {
        check_workspace_drag(Gesture::Sort, DropAt::OutsideThenMove);
        check_workspace_drag(Gesture::Sort, DropAt::Expired);
        check_workspace_drag(Gesture::Move, DropAt::Expired);
    }

    #[test]
    fn expiry_and_a_later_move_keep_the_actual_canvas_release_target() {
        for landing in [
            DropAt::ExpiredThenMove,
            DropAt::ExpiredThenThird,
            DropAt::ExpiredOutsideThenBody,
        ] {
            check_workspace_drag(Gesture::Sort, landing);
        }
        check_workspace_drag(Gesture::Move, DropAt::ExpiredOffCanvasThenBody);
        check_workspace_drag(Gesture::Resize, DropAt::ExpiredOffCanvasThenBody);
    }

    #[test]
    fn batched_pointer_cannot_route_an_actual_release_into_the_wrong_panel() {
        check_workspace_drag(Gesture::Sort, DropAt::BodyThenRail);
        check_workspace_drag(Gesture::Sort, DropAt::OutsideThenRail);
        check_workspace_drag(Gesture::Sort, DropAt::RailThenCanvas);
    }

    #[test]
    fn the_visible_clip_is_the_drop_mask_only_until_the_banner_expires() {
        let (mut app, _) = app();
        let ctx = egui::Context::default();
        let now = Instant::now();
        app.local_banner.show(now);
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(420., 300.))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |u| {
                    u.set_clip_rect(Rect::from_min_max(pos2(7., 38.), pos2(300., 260.)));
                    let screen = Rect::from_min_max(pos2(-15., 10.), pos2(380., 220.));
                    let frame = app
                        .local_banner_frame(u, screen, now + Duration::from_millis(2_999))
                        .unwrap();
                    assert_eq!(frame.rect.top(), 46.);
                    assert!(frame.covers(frame.rect.center()));
                    assert!(!frame.covers(pos2(frame.rect.center().x, 30.)));
                    assert!(
                        app.local_banner_frame(u, screen, now + DISPLAY_TIME)
                            .is_none()
                    );
                });
            },
        );
    }

    #[test]
    fn disconnect_after_black_does_not_block_offline_rehearsal() {
        let (tx, jobs) = mpsc::sync_channel(4);
        let (out, read) = mpsc::sync_channel(2);
        let mut app = App::new(tx, read, Default::default(), PathBuf::new(), None);
        let ctx = egui::Context::default();
        let mut active = state("last-seen", 1);
        active.black = true;
        app.apply_status(active);
        frame(&mut app, &ctx, 600., Vec::new());
        let out_before = frame(&mut app, &ctx, 600., Vec::new());
        let button = label(&out_before, SHOW).unwrap();
        let refused = frame(&mut app, &ctx, 600., click(button));
        assert!(label(&refused, NOTICE).is_none());
        out.send(Output::Offline).ok().unwrap();
        app.poll(&ctx);
        assert!(!app.online && app.state.as_ref().unwrap().black);
        frame(&mut app, &ctx, 600., Vec::new());
        let out_after = frame(&mut app, &ctx, 600., Vec::new());
        let button = label(&out_after, SHOW).unwrap();
        let shown = frame(&mut app, &ctx, 600., click(button));
        assert!(label(&shown, NOTICE).is_some());
        assert!(jobs.try_recv().is_err());
    }

    #[test]
    fn compact_workspace_hides_the_action_offscreen_and_never_shows_a_late_banner() {
        let (mut app, jobs) = app();
        let ctx = egui::Context::default();
        let draw = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(700., 540.))),
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let scroll = |app: &mut App, delta| {
            for _ in 0..12 {
                draw(
                    app,
                    vec![
                        egui::Event::PointerMoved(pos2(350., 500.)),
                        egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: vec2(0., delta),
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
        };
        draw(&mut app, Vec::new());
        draw(&mut app, Vec::new());
        assert!(app.local_banner.preview_visible);
        scroll(&mut app, -160.);
        let scrolled = draw(&mut app, Vec::new());
        assert!(!app.local_banner.preview_visible);
        let button = label(&scrolled, SHOW).expect("the fixed toolbar is still present");
        let pressed = draw(&mut app, click(button));
        assert!(label(&pressed, NOTICE).is_none());
        assert!(app.local_banner.remaining(Instant::now()).is_none());
        scroll(&mut app, 160.);
        let returned = draw(&mut app, Vec::new());
        assert!(app.local_banner.preview_visible);
        assert!(label(&returned, NOTICE).is_none());
        let button = label(&returned, SHOW).unwrap();
        let active = draw(&mut app, click(button));
        assert!(label(&active, NOTICE).is_some());
        assert!(jobs.try_iter().all(|j| matches!(j, Job::WakePreview)));
    }

    #[test]
    fn leaving_canvas_clean_black_minimized_close_and_focus_loss_discard_the_banner() {
        let (mut app, _) = app();
        let ctx = egui::Context::default();
        for mode in 0..8 {
            app.online = true;
            app.view = if mode == 0 {
                View::Themes
            } else {
                View::Canvas
            };
            app.clean = mode == 1;
            app.monitor = mode == 2;
            let mut s = state("expected", 1);
            s.black = mode == 3;
            app.state = Some(s);
            let mut input = egui::RawInput::default();
            let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
            if mode == 4 {
                viewport.minimized = Some(true);
            }
            if mode == 5 {
                viewport.events.push(egui::ViewportEvent::Close);
            }
            if mode == 6 {
                input.focused = false;
                viewport.focused = Some(false);
            }
            if mode == 7 {
                // Loss and regain can arrive in the same frame.
                input.events.extend([
                    egui::Event::WindowFocused(false),
                    egui::Event::WindowFocused(true),
                ]);
            }
            app.local_banner.show(Instant::now());
            let out = ctx.run(input, |ctx| {
                assert!(app.local_banner_blocked(ctx).is_some());
                // Even on non-canvas pages with nothing to draw, the existing
                // workspace tick leaves no banner queued for a later return.
                app.schedule_workspace(ctx);
            });
            assert!(label(&out, NOTICE).is_none());
            assert!(app.local_banner.remaining(Instant::now()).is_none());
        }
    }
}
