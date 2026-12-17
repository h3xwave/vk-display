//! Exercise the full workspace input, history and draft queue, not a second canvas.
use super::*;
use egui::{Align, Align2, Context, Event, FullOutput, Key, Modifiers, Pos2, Rect, Vec2, vec2};

const ORIGINAL: CardPlacement = CardPlacement {
    x: 124,
    y: 95,
    width: 164,
    height: 103,
};

struct Canvas {
    ctx: Context,
    app: App,
    jobs: mpsc::Receiver<Job>,
    backend: mpsc::SyncSender<Output>,
    window: Vec2,
    screen: Rect,
    clip: Rect,
}

impl Canvas {
    fn new(zoom: Zoom, flip: bool, snap: bool, neighbor: bool, window: Vec2) -> Self {
        let (tx, jobs) = mpsc::sync_channel(4);
        let (backend, read) = mpsc::sync_channel(1);
        let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
        let mut state = tests::state("placement", 3);
        state.config.display.grid_snap = snap;
        state.config.display.flip = flip;
        state.config.cards.clear();
        if neighbor {
            state.config.cards.push(Card::metric(Metric::Memory));
        }
        state.config.cards.push(Card {
            placement: Some(ORIGINAL),
            ..Card::metric(Metric::Cpu)
        });
        app.apply_status(state);
        app.zoom = zoom;
        let ctx = Context::default();
        let tex = ctx.load_texture(
            "placement",
            ColorImage::filled([WIDTH, HEIGHT], Color32::GRAY),
            TextureOptions::NEAREST,
        );
        app.texture = Some(tex);
        let mut c = Self {
            ctx,
            app,
            jobs,
            backend,
            window,
            screen: Rect::NOTHING,
            clip: Rect::NOTHING,
        };
        c.frame(vec![]);
        let out = c.frame(vec![]);
        (c.screen, c.clip) = screen_of(&c, &out);
        c
    }
    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.window)),
                events,
                ..Default::default()
            },
            |ctx| self.app.draw_workspace(ctx),
        )
    }
    fn scale(&self) -> f32 {
        self.screen.width() / WIDTH as f32
    }
    fn point(&self, x: f32, y: f32) -> Pos2 {
        let d = vec2(x, y) * self.scale();
        if self.app.draft.display.flip {
            self.screen.max - d
        } else {
            self.screen.min + d
        }
    }
    fn start(&mut self, corner: Align2) -> Pos2 {
        let q = Rect::from_two_pos(self.point(124., 95.), self.point(288., 198.));
        let p = corner.pos_in_rect(&q.shrink(2.));
        assert!(self.clip.contains(p), "{p:?} outside {:?}", self.clip);
        let hover = self.frame(vec![Event::PointerMoved(p)]);
        let cursor = if corner == Align2::CENTER_CENTER {
            egui::CursorIcon::Grab
        } else if corner.x() == corner.y() {
            egui::CursorIcon::ResizeNwSe
        } else {
            egui::CursorIcon::ResizeNeSw
        };
        assert_eq!(hover.platform_output.cursor_icon, cursor);
        self.frame(vec![button(p, true)]);
        p
    }
    fn assert_unedited(&self) {
        assert_eq!(
            self.app.draft.cards.last().unwrap().placement,
            Some(ORIGINAL)
        );
        assert!(!self.app.history.available(false));
        assert!(self.app.pending_since.is_none());
        assert!(self.jobs.try_recv().is_err());
    }
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}
fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

#[test]
fn four_grips_keep_the_opposite_corner_across_flips_and_zoom_and_undo_in_one_step() {
    for (zoom, size) in [
        (Zoom::Fit, vec2(467., 360.)),
        (Zoom::Half, vec2(1220., 780.)),
        (Zoom::ThreeQuarters, vec2(1430., 880.)),
        (Zoom::Native, vec2(1700., 980.)),
    ] {
        for flip in [false, true] {
            for corner in [
                Align2::LEFT_TOP,
                Align2::RIGHT_TOP,
                Align2::LEFT_BOTTOM,
                Align2::RIGHT_BOTTOM,
            ] {
                let mut c = Canvas::new(zoom, flip, false, false, size);
                let start = c.start(corner);
                let delta = vec2(65., 33.) * c.scale() * corner.to_sign();
                c.frame(vec![Event::PointerMoved(start + delta / 2.)]);
                let ghost = c.frame(vec![Event::PointerMoved(start + delta)]);
                c.assert_unedited();
                assert!(ghost.shapes.iter().any(
                    |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "229 × 136")
                ));
                c.frame(vec![button(start + delta, false)]);
                let expected = CardPlacement {
                    x: if (corner.x() == Align::Min) ^ flip {
                        59
                    } else {
                        124
                    },
                    y: if (corner.y() == Align::Min) ^ flip {
                        62
                    } else {
                        95
                    },
                    width: 229,
                    height: 136,
                };
                assert_eq!(c.app.draft.cards[0].placement, Some(expected));
                assert!(c.app.pending_since.is_some());
                assert!(c.jobs.try_recv().is_err());
                c.frame(vec![key(Key::Z, Modifiers::COMMAND)]);
                assert_eq!(c.app.draft.cards[0].placement, Some(ORIGINAL));
                assert!(!c.app.history.available(false), "a drag is one undo step");
                c.frame(vec![key(Key::Y, Modifiers::COMMAND)]);
                assert_eq!(c.app.draft.cards[0].placement, Some(expected));
            }
        }
    }
}

#[test]
fn locked_layer_ignores_drag_resize_and_keyboard_nudges() {
    let mut c = Canvas::new(Zoom::Native, false, false, false, vec2(1700., 980.));
    let mut state = tests::state("placement", 4);
    state.config = c.app.draft.clone();
    state.config.cards[0].locked = true;
    c.app.apply_status(state);
    c.frame(vec![]);
    for (x, y) in [(200., 145.), (126., 97.)] {
        let p = c.point(x, y);
        let q = p + vec2(58., 24.);
        c.frame(vec![Event::PointerMoved(p)]);
        c.frame(vec![button(p, true)]);
        c.frame(vec![Event::PointerMoved(q)]);
        c.frame(vec![button(q, false)]);
        c.frame(vec![Event::PointerMoved(p)]);
        c.frame(vec![button(p, true)]);
        c.frame(vec![button(p, false)]);
        c.frame(vec![key(Key::ArrowRight, Modifiers::NONE)]);
        c.assert_unedited();
    }
}

#[test]
fn layer_rail_actions_use_shared_undoable_draft() {
    let mut c = Canvas::new(Zoom::Fit, false, false, false, vec2(1700., 980.));
    let mut click = |label| {
        fn find(shape: &egui::Shape, label: &str) -> Option<Pos2> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.pos + t.galley.size() / 2.)
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, label)),
                _ => None,
            }
        }
        let frame = c.frame(vec![]);
        let p = frame
            .shapes
            .iter()
            .find_map(|s| find(&s.shape, label).filter(|p| s.clip_rect.contains(*p)))
            .unwrap_or_else(|| panic!("missing {label}"));
        c.frame(vec![Event::PointerMoved(p), button(p, true)]);
        c.frame(vec![button(p, false)]);
    };
    click("图层选项");
    click("隐藏图层");
    click("图层选项");
    click("锁定图层");
    assert!(!c.app.draft.cards[0].visible);
    assert!(c.app.draft.cards[0].locked);
    assert!(c.app.pending_since.is_some());
    c.frame(vec![key(Key::Z, Modifiers::COMMAND)]);
    assert!(!c.app.draft.cards[0].locked);
    assert!(!c.app.draft.cards[0].visible);
    c.frame(vec![key(Key::Z, Modifiers::COMMAND)]);
    assert!(c.app.draft.cards[0].visible);
    c.frame(vec![key(Key::Y, Modifiers::COMMAND)]);
    assert!(!c.app.draft.cards[0].visible);
}

fn alignment_lines(output: &FullOutput) -> Vec<[Pos2; 2]> {
    output
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::LineSegment { points, stroke }
                if stroke.color == Color32::from_rgb(64, 244, 202) =>
            {
                Some(*points)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn automatic_neighbor_guides_match_the_committed_edges_and_never_enter_the_job_queue() {
    for flip in [false, true] {
        for snap in [false, true] {
            let mut c = Canvas::new(Zoom::Half, flip, snap, true, vec2(1220., 780.));
            let corner = if flip {
                Align2::LEFT_TOP
            } else {
                Align2::RIGHT_BOTTOM
            };
            let start = c.start(corner);
            // The automatic neighbor ends at (316,347), off the eight-pixel grid.
            let to = start + vec2(26., 147.) * c.scale() * corner.to_sign();
            let output = c.frame(vec![Event::PointerMoved(to)]);
            c.assert_unedited();
            let guides = alignment_lines(&output);
            assert_eq!(guides.len(), if snap { 2 } else { 0 });
            if snap {
                let p = c.point(316., 347.);
                assert!(
                    guides
                        .iter()
                        .any(|line| line.iter().all(|v| (v.x - p.x).abs() < 0.01))
                );
                assert!(
                    guides
                        .iter()
                        .any(|line| line.iter().all(|v| (v.y - p.y).abs() < 0.01))
                );
            }
            c.frame(vec![button(to, false)]);
            assert_eq!(c.app.draft.cards[0].placement, None);
            assert_eq!(
                c.app.draft.cards[1].placement,
                Some(CardPlacement {
                    width: if snap { 192 } else { 190 },
                    height: if snap { 252 } else { 250 },
                    ..ORIGINAL
                })
            );
            c.app.pending_since = Some(Instant::now() - Duration::from_millis(100));
            c.app.poll(&c.ctx);
            c.app.poll(&c.ctx);
            assert!(
                matches!(c.jobs.try_recv(), Ok(Job::DraftUpdate(Request::Update {config, base: 3, ..})) if *config == c.app.draft)
            );
            assert!(c.jobs.try_recv().is_err());
        }
    }
}

fn canvas_alignment_editor(flip: bool, snap: bool) -> Canvas {
    let mut c = Canvas::new(Zoom::Half, flip, snap, false, vec2(1220., 780.));
    let mut state = tests::state("placement", 4);
    state.config = c.app.draft.clone();
    state.config.cards[0].placement = Some(CardPlacement {
        width: 160,
        height: 104,
        ..ORIGINAL
    });
    c.app.apply_status(state);
    c.frame(vec![]);
    c
}

fn move_toward(c: &mut Canvas, x: u16, y: u16) -> (Pos2, FullOutput) {
    let initial = c.app.draft.cards[0].placement.unwrap();
    let start = c.start(Align2::CENTER_CENTER);
    let delta = vec2(
        f32::from(x) - f32::from(initial.x),
        f32::from(y) - f32::from(initial.y),
    );
    let sign = if c.app.draft.display.flip { -1. } else { 1. };
    let end = start + delta * c.scale() * sign;
    (end, c.frame(vec![Event::PointerMoved(end)]))
}

#[test]
fn free_body_move_draws_canvas_center_and_limits_without_changing_the_grid_result() {
    let center = (WIDTH as u16 / 2, HEIGHT as u16 / 2);
    let low = (CardPlacement::LEFT, CardPlacement::TOP);
    let high = (CardPlacement::RIGHT, CardPlacement::BOTTOM);
    for flip in [false, true] {
        for ((x, y), line) in [
            ((center.0 - 80, center.1 - 52), center),
            (low, low),
            ((high.0 - 160, high.1 - 104), high),
        ] {
            let mut c = canvas_alignment_editor(flip, true);
            let before = c.app.draft.cards[0].placement.unwrap();
            let (end, out) = move_toward(&mut c, x, y);
            assert_eq!(c.app.draft.cards[0].placement, Some(before));
            assert!(!c.app.history.available(false));
            assert!(
                c.jobs.try_recv().is_err(),
                "an overlay is not a draft update"
            );
            let guides = alignment_lines(&out);
            assert_eq!(guides.len(), 2, "flip={flip} {line:?}");
            let expected = c.point(f32::from(line.0), f32::from(line.1));
            assert!(
                guides
                    .iter()
                    .any(|l| l.iter().all(|v| (v.x - expected.x).abs() < 0.01))
            );
            assert!(
                guides
                    .iter()
                    .any(|l| l.iter().all(|v| (v.y - expected.y).abs() < 0.01))
            );
            assert!(alignment_lines(&c.frame(vec![button(end, false)])).is_empty());
            assert_eq!(
                c.app.draft.cards[0].placement,
                Some(CardPlacement { x, y, ..before })
            );
            c.frame(vec![key(Key::Z, Modifiers::COMMAND)]);
            assert_eq!(c.app.draft.cards[0].placement, Some(before));
            assert!(!c.app.history.available(false), "one move is one Undo");
        }
    }
}

#[test]
fn canvas_alignment_disappears_on_cancel_or_pure_preview_and_never_appears_outside_free_moves() {
    for blocker in [
        "escape",
        "clean",
        "snap_off",
        "ordinary_grid",
        "locked",
        "automatic",
    ] {
        let mut c = canvas_alignment_editor(false, blocker != "snap_off");
        if matches!(blocker, "locked" | "automatic") {
            let mut state = tests::state("placement", 5);
            state.config = c.app.draft.clone();
            if blocker == "locked" {
                state.config.cards[0].locked = true;
            } else {
                state.config.cards[0].placement = None;
            }
            c.app.apply_status(state);
            c.frame(vec![]);
        }
        let before = c.app.draft.cards.clone();
        let (end, out) = if matches!(blocker, "locked" | "automatic") {
            let start = canvas_card_body(&c, 0);
            let end = start + vec2(34., 24.);
            c.frame(vec![Event::PointerMoved(start)]);
            c.frame(vec![button(start, true)]);
            (end, c.frame(vec![Event::PointerMoved(end)]))
        } else if blocker == "ordinary_grid" {
            move_toward(&mut c, 408, 136)
        } else {
            move_toward(&mut c, 400, 128)
        };
        assert_eq!(
            egui::DragAndDrop::has_payload_of_type::<CardDrag>(&c.ctx),
            blocker == "automatic",
        );
        let shown = matches!(blocker, "escape" | "clean");
        assert_eq!(
            alignment_lines(&out).len(),
            if shown { 2 } else { 0 },
            "{blocker}"
        );
        let stopped = if blocker == "clean" {
            c.app.clean = true;
            c.frame(vec![])
        } else {
            c.frame(vec![key(Key::Escape, Modifiers::NONE)])
        };
        assert!(alignment_lines(&stopped).is_empty(), "{blocker}");
        assert!(!egui::DragAndDrop::has_any_payload(&c.ctx), "{blocker}");
        assert!(alignment_lines(&c.frame(vec![button(end, false)])).is_empty());
        assert_eq!(c.app.draft.cards, before);
        assert!(!c.app.history.available(false));
    }
}

#[test]
fn escape_and_release_in_clipped_canvas_or_margin_cancel_the_resize() {
    for cancel in ["escape", "clip", "margin"] {
        let mut c = Canvas::new(Zoom::Native, false, true, false, vec2(467., 360.));
        let start = c.start(Align2::RIGHT_TOP);
        let mut end = start + vec2(27., -24.);
        c.frame(vec![Event::PointerMoved(end)]);
        assert!(egui::DragAndDrop::has_payload_of_type::<PlacementDrag>(
            &c.ctx
        ));
        match cancel {
            "escape" => {
                c.frame(vec![key(Key::Escape, Modifiers::NONE)]);
            }
            "clip" => {
                end.x = c.clip.right() + 10.;
                assert!(c.screen.contains(end));
            }
            _ => end.x = c.screen.left() - 2.,
        }
        c.frame(vec![Event::PointerMoved(end), button(end, false)]);
        c.assert_unedited();
        assert!(!egui::DragAndDrop::has_any_payload(&c.ctx));
    }
}

#[test]
fn body_move_can_snap_trailing_edges_without_resizing_or_reordering() {
    let mut c = Canvas::new(Zoom::Half, true, true, true, vec2(1220., 780.));
    let start = c.start(Align2::CENTER_CENTER);
    let end = start - vec2(27., 147.) * c.scale();
    c.frame(vec![Event::PointerMoved(end)]);
    c.assert_unedited();
    c.frame(vec![button(end, false)]);
    assert_eq!(c.app.draft.cards[0].metric, Metric::Memory);
    assert_eq!(c.app.draft.cards[0].placement, None);
    assert_eq!(
        c.app.draft.cards[1].placement,
        Some(CardPlacement {
            x: 152,
            y: 244,
            ..ORIGINAL
        })
    );
}

#[test]
fn minimum_size_badge_stays_visible_without_covering_the_small_card() {
    let mut c = Canvas::new(Zoom::Fit, false, true, false, vec2(467., 360.));
    let start = c.start(Align2::RIGHT_BOTTOM);
    let end = start - vec2(100., 65.) * c.scale();
    let out = c.frame(vec![Event::PointerMoved(end)]);
    let card = Rect::from_two_pos(c.point(124., 95.), c.point(220., 159.));
    let label = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "96 × 64" => {
                Some(Rect::from_min_size(t.pos, t.galley.size()))
            }
            _ => None,
        })
        .expect("live native size label");
    assert!(c.clip.intersect(c.screen).contains_rect(label));
    assert!(
        !card.intersects(label),
        "badge {label:?} must not obscure {card:?}"
    );
    c.frame(vec![button(end, false)]);
    assert_eq!(
        c.app.draft.cards[0].placement,
        Some(CardPlacement {
            width: 96,
            height: 64,
            ..ORIGINAL
        })
    );
}

fn hot_status(app: &mut App, epoch: u64, time: Instant) {
    use vk_core::monitor::HwinfoAlertSample;
    let mut state = app.state.clone().unwrap();
    state.sample_age_ms = Some(0);
    state.reading.cpu_temp = Some(88);
    state.reading.hwinfo_alert = Some(HwinfoAlertSample {
        epoch_secs: epoch,
        age_secs: 0,
        cpu_temp_id: Some((11, 1)),
        gpu_temp_id: None,
    });
    app.apply_status_at(state, Some((time, time)));
}

fn expire_hot_status(app: &mut App) {
    let mut state = app.state.clone().unwrap();
    // The next synthetic poll reports that HWiNFO's snapshot is now expired.
    state.reading.hwinfo_alert.as_mut().unwrap().age_secs = u8::MAX;
    let now = Instant::now();
    app.apply_status_at(state, Some((now, now)));
}

fn screen_of(c: &Canvas, output: &FullOutput) -> (Rect, Rect) {
    let texture = c.app.texture.as_ref().unwrap().id();
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Mesh(m) if m.texture_id == texture => {
                Some((m.calc_bounds(), shape.clip_rect))
            }
            _ => None,
        })
        .expect("live canvas")
}

fn alert_visible(output: &FullOutput) -> bool {
    output.shapes.iter().any(
        |s| matches!(&s.shape, egui::Shape::Text(text) if text.galley.text() == "CPU 高温 88 °C"),
    )
}

#[test]
fn changing_alert_layout_cancels_corner_or_body_even_before_drag_threshold() {
    use vk_core::theme_file::AlertRule;

    for appearing in [true, false] {
        for corner in [Align2::RIGHT_BOTTOM, Align2::CENTER_CENTER] {
            for started in [true, false] {
                let mut c = Canvas::new(Zoom::Fit, false, false, false, vec2(1220., 780.));
                c.app.preferences.alerts.cpu = AlertRule {
                    enabled: true,
                    threshold: 85,
                    seconds: 1,
                };
                let now = Instant::now();
                hot_status(&mut c.app, 100, now - Duration::from_millis(2120));
                hot_status(&mut c.app, 101, now - Duration::from_millis(1060));
                if !appearing {
                    hot_status(&mut c.app, 102, now);
                }
                let out = c.frame(vec![]);
                assert_eq!(alert_visible(&out), !appearing);
                (c.screen, c.clip) = screen_of(&c, &out);

                let start = c.start(corner);
                let stationary = if started {
                    let p = start + vec2(30., 20.) * c.scale();
                    c.frame(vec![Event::PointerMoved(p)]);
                    assert!(egui::DragAndDrop::has_payload_of_type::<PlacementDrag>(
                        &c.ctx
                    ));
                    p
                } else {
                    start
                };
                if appearing {
                    hot_status(&mut c.app, 102, now);
                } else {
                    expire_hot_status(&mut c.app);
                }

                let changed = c.frame(vec![]);
                assert_eq!(alert_visible(&changed), appearing);
                assert!(!egui::DragAndDrop::has_payload_of_type::<PlacementDrag>(
                    &c.ctx
                ));
                c.assert_unedited();
                let (new_screen, new_clip) = screen_of(&c, &changed);
                assert!(
                    (new_screen.min - c.screen.min).length() > 3.
                        || (new_screen.size() - c.screen.size()).length() > 3.
                );
                let end = if started {
                    stationary
                } else {
                    let p = start + vec2(30., 20.) * c.scale();
                    c.frame(vec![Event::PointerMoved(p)]);
                    p
                };
                assert!(
                    new_screen.intersect(new_clip).contains(end),
                    "release must be inside the new frame so the transform guard is necessary"
                );
                c.frame(vec![button(end, false)]);
                c.assert_unedited();
            }
        }
    }
}

#[test]
fn clip_only_reflow_cancels_immediately_and_does_not_resume_when_it_returns() {
    let mut c = Canvas::new(Zoom::Native, false, false, false, vec2(467., 360.));
    let start = c.start(Align2::RIGHT_TOP);
    let end = start + vec2(22., -14.);
    c.frame(vec![Event::PointerMoved(end)]);
    assert!(egui::DragAndDrop::has_payload_of_type::<PlacementDrag>(
        &c.ctx
    ));

    // A clipped native zoom can gain more visible room without moving the
    // screen origin or changing its scale.
    c.window.x += 40.;
    let resized = c.frame(vec![]);
    let (screen, clip) = screen_of(&c, &resized);
    assert_eq!(screen, c.screen);
    assert!(clip.intersect(screen).width() > c.clip.intersect(c.screen).width() + 30.);
    assert!(!egui::DragAndDrop::has_payload_of_type::<PlacementDrag>(
        &c.ctx
    ));

    c.window.x -= 40.;
    let restored = c.frame(vec![]);
    assert_eq!(screen_of(&c, &restored), (c.screen, c.clip));
    c.frame(vec![button(end, false)]);
    c.assert_unedited();

    let start = c.start(Align2::RIGHT_TOP);
    let end = start + vec2(22., -14.);
    c.frame(vec![Event::PointerMoved(end)]);
    c.frame(vec![button(end, false)]);
    assert_eq!(
        c.app.draft.cards[0].placement,
        Some(CardPlacement {
            y: 81,
            width: 186,
            height: 117,
            ..ORIGINAL
        })
    );
    assert!(c.app.history.available(false));
}

#[test]
fn placement_surface_ignores_subpoint_rounding_but_not_zoom_or_host_changes() {
    let c = Canvas::new(Zoom::Fit, false, false, false, vec2(1220., 780.));
    let view = c.app.placement_view.unwrap();
    let jitter = vec2(0.0625, -0.0625);
    assert!(view.same_surface(PlacementView {
        screen: view.screen.translate(jitter),
        visible: view.visible.translate(jitter),
        ..view
    }));
    for altered in [
        PlacementView {
            host: view.host.with("other"),
            ..view
        },
        PlacementView {
            pixels_per_point: view.pixels_per_point * 1.1,
            ..view
        },
        PlacementView {
            flipped: !view.flipped,
            ..view
        },
        PlacementView {
            screen: Rect::from_min_size(view.screen.min, view.screen.size() * 0.9),
            ..view
        },
    ] {
        assert!(!view.same_surface(altered));
    }
}

fn focus_free_card(c: &mut Canvas) -> Pos2 {
    focus_free_card_at(c, c.app.draft.cards.len() - 1)
}

fn focus_free_card_at(c: &mut Canvas, index: usize) -> Pos2 {
    let q = card_tile_rect(
        c.screen,
        tiles(&c.app.draft)[index],
        c.scale(),
        c.app.draft.display.flip,
    );
    let p = q.intersect(c.clip).center();
    c.frame(vec![Event::PointerMoved(p), button(p, true)]);
    let out = c.frame(vec![button(p, false)]);
    assert!(
        c.app.placement_has_focus(&c.ctx),
        "a live pointer click must explicitly focus the card at {p:?}; popup={}, egui focus={:?}",
        egui::Popup::is_any_open(&c.ctx),
        c.ctx.memory(|m| m.focused()),
    );
    assert!(
        out.shapes.iter().any(|s| {
            matches!(&s.shape, egui::Shape::Rect(r) if (r.rect.min - q.min).length() < 0.125
                && (r.rect.max - q.max).length() < 0.125 && r.stroke.width == 2.)
        }),
        "focused card needs a visible outline"
    );
    assert_eq!(c.app.active, index);
    p
}

#[test]
fn arrow_keys_nudge_one_native_pixel_in_view_direction_and_undo_while_focused() {
    for (zoom, size) in [
        (Zoom::Fit, vec2(467., 360.)),
        (Zoom::Native, vec2(1700., 980.)),
    ] {
        for flipped in [false, true] {
            let mut c = Canvas::new(zoom, flipped, true, false, size);
            c.frame(vec![key(Key::ArrowRight, Modifiers::NONE)]);
            c.assert_unedited();
            focus_free_card(&mut c);
            let sign = if flipped { -1 } else { 1 };
            for (arrow, dx, dy) in [
                (Key::ArrowLeft, -1, 0),
                (Key::ArrowUp, 0, -1),
                (Key::ArrowRight, 1, 0),
                (Key::ArrowDown, 0, 1),
            ] {
                let expected = CardPlacement {
                    x: ORIGINAL.x.checked_add_signed(dx * sign).unwrap(),
                    y: ORIGINAL.y.checked_add_signed(dy * sign).unwrap(),
                    ..ORIGINAL
                };
                c.frame(vec![key(arrow, Modifiers::NONE)]);
                assert_eq!(
                    c.app.draft.cards[0].placement,
                    Some(expected),
                    "{flipped}, {arrow:?}"
                );
                assert!(
                    c.app.draft.display.grid_snap,
                    "turning on snap cannot change the 1px key step"
                );
                assert!(c.app.placement_has_focus(&c.ctx));
                c.frame(vec![key(Key::Z, Modifiers::COMMAND)]);
                assert_eq!(c.app.draft.cards[0].placement, Some(ORIGINAL));
                assert!(
                    !c.app.history.available(false),
                    "one nudge means one undo step"
                );
            }
            c.frame(vec![key(Key::Y, Modifiers::COMMAND)]);
            assert_eq!(
                c.app.draft.cards[0].placement.unwrap().y,
                ORIGINAL.y.checked_add_signed(sign).unwrap()
            );
            assert!(c.app.placement_has_focus(&c.ctx));
            c.frame(vec![Event::Key {
                key: Key::ArrowRight,
                physical_key: None,
                pressed: true,
                repeat: true,
                modifiers: Modifiers::NONE,
            }]);
            assert_eq!(
                c.app.draft.cards[0].placement.unwrap().x,
                ORIGINAL.x.checked_add_signed(sign).unwrap()
            );
        }
    }
}

#[test]
fn arrow_nudge_respects_native_limits_and_lets_tab_and_escape_exit_focus() {
    let mut c = Canvas::new(Zoom::Half, false, true, false, vec2(1220., 780.));
    let at_border = CardPlacement {
        x: CardPlacement::LEFT,
        y: CardPlacement::TOP,
        ..ORIGINAL
    };
    c.app.draft.cards[0].placement = Some(at_border);
    c.frame(vec![]);
    focus_free_card(&mut c);
    c.frame(vec![
        key(Key::ArrowUp, Modifiers::NONE),
        key(Key::ArrowLeft, Modifiers::NONE),
    ]);
    c.frame(vec![
        key(Key::ArrowRight, Modifiers::SHIFT),
        key(Key::ArrowDown, Modifiers::ALT),
    ]);
    assert_eq!(c.app.draft.cards[0].placement, Some(at_border));
    assert!(!c.app.history.available(false));
    assert!(c.app.pending_since.is_none());
    assert!(c.jobs.try_recv().is_err());

    for leave in [Key::Tab, Key::Escape] {
        c.frame(vec![key(leave, Modifiers::NONE)]);
        assert!(
            !c.app.placement_has_focus(&c.ctx),
            "{leave:?} must leave the canvas focus"
        );
        c.frame(vec![key(Key::ArrowRight, Modifiers::NONE)]);
        assert_eq!(c.app.draft.cards[0].placement, Some(at_border));
        focus_free_card(&mut c);
    }
    c.frame(vec![key(Key::Escape, Modifiers::NONE)]);
    let at_other_border = CardPlacement {
        x: CardPlacement::RIGHT - ORIGINAL.width,
        y: CardPlacement::BOTTOM - ORIGINAL.height,
        ..ORIGINAL
    };
    c.app.draft.cards[0].placement = Some(at_other_border);
    c.frame(vec![]);
    focus_free_card(&mut c);
    c.frame(vec![
        key(Key::ArrowRight, Modifiers::NONE),
        key(Key::ArrowDown, Modifiers::NONE),
    ]);
    assert_eq!(c.app.draft.cards[0].placement, Some(at_other_border));
    assert!(!c.app.history.available(false));
    assert!(c.app.pending_since.is_none());
}

#[test]
fn arrow_nudge_does_not_take_input_from_text_or_a_real_card_menu() {
    let mut c = Canvas::new(Zoom::Half, false, true, false, vec2(1220., 780.));
    let p = focus_free_card(&mut c);
    let secondary = |pressed| Event::PointerButton {
        pos: p,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    c.frame(vec![Event::PointerMoved(p), secondary(true)]);
    c.frame(vec![secondary(false)]);
    assert!(egui::Popup::is_any_open(&c.ctx));
    c.frame(vec![key(Key::ArrowUp, Modifiers::NONE)]);
    c.assert_unedited();
    c.frame(vec![key(Key::Escape, Modifiers::NONE)]);
    assert!(!egui::Popup::is_any_open(&c.ctx));
    c.frame(vec![]); // draw without the closed popup before the next click

    focus_free_card(&mut c);
    let mut text = String::from("abc");
    let mut input_pos = Pos2::ZERO;
    let mut frame = |c: &mut Canvas, events| {
        let _ = c.ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, c.window)),
                events,
                ..Default::default()
            },
            |ctx| {
                c.app.draw_workspace(ctx);
                egui::Window::new("本地文本")
                    .fixed_pos(egui::pos2(940., 600.))
                    .show(ctx, |u| {
                        input_pos = u.text_edit_singleline(&mut text).rect.center()
                    });
            },
        );
        input_pos
    };
    frame(&mut c, vec![]);
    let p = frame(&mut c, vec![]);
    frame(&mut c, vec![Event::PointerMoved(p), button(p, true)]);
    frame(&mut c, vec![button(p, false)]);
    frame(&mut c, vec![key(Key::End, Modifiers::NONE)]);
    frame(
        &mut c,
        vec![
            key(Key::ArrowLeft, Modifiers::NONE),
            Event::Text("!".into()),
        ],
    );
    assert_eq!(
        text, "ab!c",
        "the cursor in the focused text editor got its arrow"
    );
    c.assert_unedited();
}

#[test]
fn arrow_nudge_stays_off_in_other_modes_and_while_a_drag_or_dialog_owns_input() {
    for guard in [
        "clean",
        "monitor",
        "conflict",
        "error",
        "dialog",
        "offline",
        "drag",
        "automatic",
    ] {
        let mut c = Canvas::new(
            Zoom::Half,
            false,
            false,
            guard == "automatic",
            vec2(1220., 780.),
        );
        let p = focus_free_card(&mut c);
        match guard {
            "clean" => c.app.clean = true,
            "monitor" => c.app.monitor = true,
            "conflict" => {
                c.app.draft_base = Some(DraftBase::Known {
                    instance: "old".into(),
                    revision: 1,
                })
            }
            "error" => c.app.draft_error = Some("cannot commit".into()),
            "dialog" => c.app.open_software_mode(),
            "offline" => c.app.online = false,
            "drag" => {
                c.frame(vec![button(p, true)]);
                c.frame(vec![Event::PointerMoved(p + vec2(22., 12.))]);
                assert!(egui::DragAndDrop::has_payload_of_type::<PlacementDrag>(
                    &c.ctx
                ));
            }
            "automatic" => {
                let q = c.point(30., 80.);
                c.frame(vec![Event::PointerMoved(q), button(q, true)]);
                c.frame(vec![button(q, false)]);
                assert_eq!(c.app.active, 0);
            }
            _ => unreachable!(),
        }
        let before = c.app.draft.clone();
        c.frame(vec![key(Key::ArrowRight, Modifiers::NONE)]);
        assert_eq!(c.app.draft, before, "{guard}");
        assert!(!c.app.history.available(false), "{guard}");
        assert!(c.app.pending_since.is_none(), "{guard}");
        assert!(
            c.jobs.try_iter().all(|job| matches!(job, Job::WakePreview)),
            "{guard}"
        );
    }
}

#[test]
fn keyboard_nudge_reflows_with_alert_without_using_the_changed_pixel_scale() {
    use vk_core::theme_file::AlertRule;
    let mut c = Canvas::new(Zoom::Fit, false, true, false, vec2(1220., 780.));
    c.app.preferences.alerts.cpu = AlertRule {
        enabled: true,
        threshold: 85,
        seconds: 1,
    };
    let now = Instant::now();
    hot_status(&mut c.app, 100, now - Duration::from_millis(2120));
    hot_status(&mut c.app, 101, now - Duration::from_millis(1060));
    focus_free_card(&mut c);
    hot_status(&mut c.app, 102, now);
    let output = c.frame(vec![key(Key::ArrowRight, Modifiers::NONE)]);
    assert!(alert_visible(&output));
    assert_ne!(screen_of(&c, &output).0, c.screen);
    assert_eq!(
        c.app.draft.cards[0].placement,
        Some(CardPlacement {
            x: ORIGINAL.x + 1,
            ..ORIGINAL
        })
    );
    c.app.pending_since = Some(Instant::now() - Duration::from_millis(100));
    c.app.poll(&c.ctx);
    assert!(
        matches!(c.jobs.try_recv(), Ok(Job::DraftUpdate(Request::Update {config, base: 3, ..})) if *config == c.app.draft)
    );
    assert!(c.jobs.try_recv().is_err());
}

#[test]
fn changed_backend_layout_releases_the_old_canvas_focus_instead_of_nudging_replaced_cards() {
    let mut c = Canvas::new(Zoom::Half, false, false, false, vec2(1220., 780.));
    focus_free_card(&mut c);
    let old_focus = c.app.placement_focus.unwrap();
    let mut state = c.app.state.clone().unwrap();
    state.revision += 1;
    state.config.cards[0].placement = Some(CardPlacement { x: 320, ..ORIGINAL });
    state.config.cards[0].metric = Metric::Gpu;
    c.backend
        .send(Output::Status {
            requested: Instant::now(),
            state: Box::new(state.clone()),
            stream: c.app.preview_stream,
            frame_timing: None,
        })
        .ok()
        .unwrap();
    c.frame(vec![key(Key::ArrowRight, Modifiers::NONE)]);
    assert_eq!(c.app.draft, state.config);
    assert!(!c.ctx.memory(|m| m.has_focus(old_focus)));
    assert!(!c.app.history.available(false));
    assert!(c.app.pending_since.is_none());
    assert!(c.jobs.try_recv().is_err());
}

#[test]
fn undoing_a_real_reorder_releases_the_old_card_focus() {
    for second in [Metric::Gpu, Metric::Cpu] {
        let mut c = Canvas::new(Zoom::Half, false, false, false, vec2(1400., 990.));
        let other = CardPlacement { x: 435, ..ORIGINAL };
        c.app.draft.cards.push(Card {
            placement: Some(other),
            ..Card::metric(second)
        });
        let before = c.app.draft.clone();
        c.app.state.as_mut().unwrap().config.clone_from(&before);
        let out = c.frame(vec![]);
        let order_button = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "后移" => {
                    let center = t.pos + t.galley.size() / 2.;
                    s.clip_rect.contains(center).then_some(center)
                }
                _ => None,
            })
            .expect("visible inspector reordering button");
        c.frame(vec![
            Event::PointerMoved(order_button),
            button(order_button, true),
        ]);
        let out = c.frame(vec![button(order_button, false)]);
        (c.screen, c.clip) = screen_of(&c, &out);
        assert_eq!(c.app.draft.cards[0].placement, Some(other));
        let swapped = c.app.draft.clone();
        for (undo, expected) in [(Key::Z, &before), (Key::Y, &swapped)] {
            focus_free_card_at(&mut c, 0);
            c.frame(vec![key(undo, Modifiers::COMMAND)]);
            assert_eq!(&c.app.draft, expected);
            let released = !c.app.placement_has_focus(&c.ctx);
            c.frame(vec![key(Key::ArrowRight, Modifiers::NONE)]);
            assert_eq!(&c.app.draft, expected, "don't move the replacement card");
            assert!(released, "{undo:?} changed which card owns slot zero");
        }
    }
}

fn rail_test_rows(out: &FullOutput, canvas_left: f32, label: &str) -> Vec<Pos2> {
    fn all(shape: &egui::Shape, clip: Rect, canvas_left: f32, label: &str, hits: &mut Vec<Pos2>) {
        match shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                let center = t.pos + t.galley.size() / 2.;
                if center.x < canvas_left && clip.contains(center) {
                    hits.push(center);
                }
            }
            egui::Shape::Vec(group) => {
                for item in group {
                    all(item, clip, canvas_left, label, hits);
                }
            }
            _ => {}
        }
    }
    let mut hits = Vec::new();
    for item in &out.shapes {
        all(&item.shape, item.clip_rect, canvas_left, label, &mut hits);
    }
    hits.sort_by(|a, b| a.y.total_cmp(&b.y));
    hits
}

fn rail_reorder_editor(locked: bool) -> Canvas {
    let mut c = Canvas::new(Zoom::Fit, false, false, false, vec2(1700., 980.));
    let mut status = tests::state("placement", 4);
    status.config = c.app.draft.clone();
    status.config.cards = vec![
        Card {
            placement: Some(ORIGINAL),
            locked,
            accent: [12, 34, 56, 255],
            ..Card::metric(Metric::Cpu)
        },
        Card {
            accent: [45, 67, 89, 255],
            ..Card::metric(Metric::Cpu)
        },
        Card::metric(Metric::Gpu),
    ];
    c.app.apply_status(status);
    c.frame(vec![]);
    c
}

fn drag_between_rail_rows(after_release: bool) {
    let mut c = rail_reorder_editor(false);
    let before = c.app.draft.clone();
    let ready = c.frame(vec![]);
    let cpus = rail_test_rows(&ready, c.screen.left(), Metric::Cpu.label());
    let gpus = rail_test_rows(&ready, c.screen.left(), Metric::Gpu.label());
    assert_eq!(cpus.len(), 2);
    assert_eq!(gpus.len(), 1);
    let source = cpus[0];
    let target = if after_release { cpus[1] } else { gpus[0] };
    c.frame(vec![Event::PointerMoved(source)]);
    c.frame(vec![button(source, true)]);
    c.frame(vec![Event::PointerMoved(target)]);
    let over = c.frame(vec![Event::PointerMoved(target)]);
    assert_eq!(c.app.draft, before);
    assert!(!c.app.history.available(false));
    assert!(egui::DragAndDrop::has_payload_of_type::<CardDrag>(&c.ctx));
    let success = Paint::from(true, c.app.accent).success;
    let normal = Paint::from(false, c.app.accent).success;
    assert!(over.shapes.iter().any(|entry| matches!(&entry.shape,
        egui::Shape::Rect(r) if r.rect.contains(target) && (r.stroke.color == success || r.stroke.color == normal))),
        "a valid destination row gets an explicit green frame");
    let mut events = vec![button(target, false)];
    if after_release {
        events.push(Event::PointerMoved(gpus[0]));
    }
    c.frame(events);
    let mut expected = before.clone();
    let new_index = if after_release { 1 } else { 2 };
    let dragged = expected.cards.remove(0);
    expected.cards.insert(new_index, dragged);
    assert_eq!(c.app.draft, expected);
    assert_eq!(c.app.active, new_index);
    assert_eq!(c.app.draft.cards[new_index], before.cards[0]);
    assert!(!egui::DragAndDrop::has_any_payload(&c.ctx));
    assert!(c.app.history.available(false));
    c.frame(vec![key(Key::Z, Modifiers::COMMAND)]);
    assert_eq!(c.app.draft, before);
    assert!(
        !c.app.history.available(false),
        "one release yields one undo entry"
    );
    c.frame(vec![key(Key::Y, Modifiers::COMMAND)]);
    assert_eq!(c.app.draft, expected);
}

#[test]
fn layer_rail_direct_drop_highlights_preserves_identity_and_undoes_once() {
    drag_between_rail_rows(false);
}

#[test]
fn layer_rail_batched_move_after_release_does_not_redirect_drop() {
    drag_between_rail_rows(true);
}

#[test]
fn layer_rail_locked_row_cannot_start_drag() {
    let mut c = rail_reorder_editor(true);
    let before = c.app.draft.clone();
    let ready = c.frame(vec![]);
    let source = rail_test_rows(&ready, c.screen.left(), Metric::Cpu.label())[0];
    let target = rail_test_rows(&ready, c.screen.left(), Metric::Gpu.label())[0];
    c.frame(vec![Event::PointerMoved(source)]);
    c.frame(vec![button(source, true)]);
    c.frame(vec![Event::PointerMoved(target)]);
    assert!(!egui::DragAndDrop::has_any_payload(&c.ctx));
    c.frame(vec![button(target, false)]);
    assert_eq!(c.app.draft, before);
    assert!(!c.app.history.available(false));
}

#[test]
fn layer_rail_release_back_on_the_source_does_not_create_history() {
    let mut c = rail_reorder_editor(false);
    let before = c.app.draft.clone();
    let ready = c.frame(vec![]);
    let source = rail_test_rows(&ready, c.screen.left(), Metric::Cpu.label())[0];
    let other = rail_test_rows(&ready, c.screen.left(), Metric::Gpu.label())[0];
    c.frame(vec![Event::PointerMoved(source)]);
    c.frame(vec![button(source, true)]);
    c.frame(vec![Event::PointerMoved(other)]);
    assert!(egui::DragAndDrop::has_payload_of_type::<CardDrag>(&c.ctx));
    c.frame(vec![Event::PointerMoved(source)]);
    c.frame(vec![button(source, false), Event::PointerMoved(other)]);
    assert_eq!(c.app.draft, before);
    assert!(!c.app.history.available(false));
    assert!(c.app.pending_since.is_none());
    assert!(!egui::DragAndDrop::has_any_payload(&c.ctx));
}

fn canvas_card_body(c: &Canvas, index: usize) -> Pos2 {
    let tile = tiles(&c.app.draft)[index];
    c.point((tile.x + 42) as f32, (tile.y + 62) as f32)
}

#[test]
fn layer_rail_primary_drop_targets_both_surfaces_even_with_a_later_move() {
    for from_rail in [true, false] {
        for displaced in [false, true] {
            let mut c = rail_reorder_editor(false);
            let before = c.app.draft.clone();
            let ready = c.frame(vec![]);
            let cpus = rail_test_rows(&ready, c.screen.left(), Metric::Cpu.label());
            let gpu = canvas_card_body(&c, 2);
            let (source, target, later, from, to) = if from_rail {
                (cpus[0], gpu, cpus[1], 0, 2)
            } else {
                (gpu, cpus[0], canvas_card_body(&c, 1), 2, 0)
            };
            c.frame(vec![Event::PointerMoved(source)]);
            c.frame(vec![button(source, true)]);
            c.frame(vec![Event::PointerMoved(target)]);
            assert!(egui::DragAndDrop::has_payload_of_type::<CardDrag>(&c.ctx));
            assert_eq!(c.app.draft, before);
            let mut release = vec![button(target, false)];
            if displaced {
                release.push(Event::PointerMoved(later));
            }
            c.frame(release);
            let mut expected = before.clone();
            let card = expected.cards.remove(from);
            expected.cards.insert(to, card);
            assert_eq!(c.app.draft, expected);
            assert_eq!(c.app.active, to);
            assert!(c.app.history.available(false));
            c.frame(vec![key(Key::Z, Modifiers::COMMAND)]);
            assert_eq!(c.app.draft, before);
            assert!(!c.app.history.available(false));
        }
    }
}

#[test]
fn layer_rail_right_release_never_commits_a_primary_drag() {
    for over_canvas in [false, true] {
        let mut c = rail_reorder_editor(false);
        let before = c.app.draft.clone();
        let ready = c.frame(vec![]);
        let start = rail_test_rows(&ready, c.screen.left(), Metric::Cpu.label())[0];
        let target = if over_canvas {
            canvas_card_body(&c, 2)
        } else {
            rail_test_rows(&ready, c.screen.left(), Metric::Gpu.label())[0]
        };
        c.frame(vec![Event::PointerMoved(start)]);
        c.frame(vec![button(start, true)]);
        c.frame(vec![Event::PointerMoved(target)]);
        let secondary = |pressed| Event::PointerButton {
            pos: target,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        c.frame(vec![secondary(true)]);
        assert!(egui::DragAndDrop::has_payload_of_type::<CardDrag>(&c.ctx));
        c.frame(vec![secondary(false)]);
        assert_eq!(c.app.draft, before);
        assert!(!c.app.history.available(false));
        assert!(c.app.pending_since.is_none());
        // egui's ordinary end-of-pass cancellation isn't a second drop.
        c.frame(vec![button(target, false)]);
        assert_eq!(c.app.draft, before);
        assert!(!c.app.history.available(false));
    }
}

#[test]
fn layer_rail_leaves_other_payload_types_to_egui() {
    struct OtherDrag;
    let mut c = rail_reorder_editor(false);
    let before = c.app.draft.clone();
    let ready = c.frame(vec![]);
    let target = rail_test_rows(&ready, c.screen.left(), Metric::Gpu.label())[0];
    c.frame(vec![Event::PointerMoved(target)]);
    c.frame(vec![button(target, true)]);
    egui::DragAndDrop::set_payload(&c.ctx, OtherDrag);
    let _ = c.ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, c.window)),
            events: vec![button(target, false)],
            ..Default::default()
        },
        |ctx| {
            c.app.draw_workspace(ctx);
            assert!(
                egui::DragAndDrop::has_payload_of_type::<OtherDrag>(ctx),
                "the rail must not consume an unrelated payload before egui returns"
            );
        },
    );
    assert_eq!(c.app.draft, before);
    assert!(!c.app.history.available(false));
    assert!(!egui::DragAndDrop::has_any_payload(&c.ctx));
}

fn click_layer_position(c: &mut Canvas, pos: Pos2, pointer: egui::PointerButton) {
    let click = |pressed| Event::PointerButton {
        pos,
        button: pointer,
        pressed,
        modifiers: Modifiers::NONE,
    };
    c.frame(vec![Event::PointerMoved(pos), click(true)]);
    c.frame(vec![click(false)]);
}

fn click_layer_menu(c: &mut Canvas, label: &str) {
    let pos =
        locate_layer_menu(&c.frame(vec![]), label).unwrap_or_else(|| panic!("missing {label}"));
    click_layer_position(c, pos, egui::PointerButton::Primary);
}

fn locate_layer_menu(output: &egui::FullOutput, label: &str) -> Option<Pos2> {
    fn locate(shape: &egui::Shape, clip: Rect, label: &str) -> Option<Pos2> {
        match shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                let pos = t.pos + t.galley.size() / 2.;
                clip.contains(pos).then_some(pos)
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| locate(shape, clip, label)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|shape| locate(&shape.shape, shape.clip_rect, label))
}

fn fixture_layers(c: &mut Canvas, cards: Vec<Card>) -> Config {
    let mut s = tests::state("placement", 4);
    s.config.cards = cards;
    s.config.validate().unwrap();
    let cfg = s.config.clone();
    c.app.apply_status(s);
    c.frame(vec![]);
    cfg
}

fn layer_position(c: &mut Canvas, metric: Metric) -> Pos2 {
    let frame = c.frame(vec![]);
    let rows = rail_test_rows(&frame, c.screen.left(), metric.label());
    assert_eq!(rows.len(), 1, "test layer must be unique");
    rows[0]
}

fn adjacent_layer_editor() -> (Canvas, Config) {
    let mut c = rail_reorder_editor(false);
    let cards = [Metric::Cpu, Metric::Memory, Metric::Gpu, Metric::Disk]
        .into_iter()
        .map(|metric| Card {
            placement: Some(ORIGINAL),
            locked: metric == Metric::Gpu,
            ..Card::metric(metric)
        })
        .collect();
    let cfg = fixture_layers(&mut c, cards);
    (c, cfg)
}

#[test]
fn layer_menu_adjacent_commands_move_one_slot_and_undo_once() {
    for (context_menu, from, to, label) in [(false, 1, 2, "上移一层"), (true, 3, 2, "下移一层")]
    {
        let (mut c, original) = adjacent_layer_editor();
        let row = layer_position(&mut c, original.cards[from].metric);
        if context_menu {
            assert_ne!(c.app.active, from);
            click_layer_position(&mut c, row, egui::PointerButton::Secondary);
        } else {
            click_layer_position(&mut c, row, egui::PointerButton::Primary);
            assert_eq!(c.app.active, from);
            click_layer_menu(&mut c, "图层选项");
        }
        click_layer_menu(&mut c, label);

        let mut expected = original.clone();
        expected.cards.swap(from, to);
        assert_eq!(c.app.draft, expected);
        assert_eq!(c.app.active, to);
        assert_eq!(c.app.draft.cards[to], original.cards[from]);
        assert!(c.app.history.available(false));
        c.frame(vec![key(Key::Z, Modifiers::COMMAND)]);
        assert_eq!(c.app.draft, original);
        assert!(
            !c.app.history.available(false),
            "one click is one undo step"
        );
        c.frame(vec![key(Key::Y, Modifiers::COMMAND)]);
        assert_eq!(c.app.draft, expected);
    }
}

#[test]
fn layer_menu_adjacent_commands_respect_edges_and_locked_source() {
    for (metric, label) in [
        (Metric::Cpu, "下移一层"),
        (Metric::Disk, "上移一层"),
        (Metric::Gpu, "上移一层"),
        (Metric::Gpu, "下移一层"),
    ] {
        let (mut c, original) = adjacent_layer_editor();
        let row = layer_position(&mut c, metric);
        click_layer_position(&mut c, row, egui::PointerButton::Primary);
        assert_eq!(c.app.draft.cards[c.app.active].metric, metric);
        click_layer_menu(&mut c, "图层选项");
        click_layer_menu(&mut c, label);
        assert_eq!(c.app.draft, original);
        assert!(!c.app.history.available(false));
        assert!(c.app.pending_since.is_none());
    }
}

#[test]
fn send_to_bottom_preserves_the_selected_layer_through_revisioned_commit_and_undo() {
    let mut c = rail_reorder_editor(false);
    let borders = [[248, 71, 60, 255], [70, 205, 95, 255], [12, 122, 241, 255]];
    let cards = [Metric::Cpu, Metric::Memory, Metric::Gpu]
        .into_iter()
        .zip(borders)
        .enumerate()
        .map(|(i, (metric, border))| Card {
            placement: Some(ORIGINAL),
            border: Some(border),
            locked: i == 0,
            visible: i != 1,
            ..Card::metric(metric)
        })
        .collect();
    let original = fixture_layers(&mut c, cards);
    let gpu = layer_position(&mut c, Metric::Gpu);
    click_layer_position(&mut c, gpu, egui::PointerButton::Primary);
    assert_eq!(c.app.active, 2);
    click_layer_menu(&mut c, "图层选项");
    click_layer_menu(&mut c, "置底");

    let mut expected = original.clone();
    expected.cards.rotate_right(1);
    assert_eq!(c.app.active, 0);
    assert_eq!(c.app.draft.cards[0], original.cards[2]);
    assert_eq!(c.app.draft, expected);
    c.app.draft.validate().unwrap();
    assert!(c.app.history.available(false));

    // The actual compositor draws the stack in this order. The hidden
    // green layer stays hidden; the locked red layer is not edited.
    let mut renderer = vk_core::monitor::Renderer::new();
    for (cfg, color) in [(&original, borders[2]), (&expected, borders[0])] {
        let frame = renderer.render(cfg, &Default::default(), std::path::Path::new("."), 0);
        let offset = ((ORIGINAL.y as usize + 1) * WIDTH + ORIGINAL.x as usize + 10) * 4;
        assert_eq!(&frame[offset..offset + 4], &color);
    }

    c.app.pending_since = Some(Instant::now() - Duration::from_millis(80));
    c.frame(vec![]);
    let Some(Job::DraftUpdate(Request::Update {
        instance,
        base,
        config,
        manual_preset,
    })) = c.jobs.try_recv().ok()
    else {
        panic!("the real menu action must use the normal draft-update queue");
    };
    assert_eq!((instance.as_str(), base), ("placement", 4));
    assert_eq!(*config, expected);
    assert!(!manual_preset);
    assert!(c.jobs.try_recv().is_err());
    let mut acknowledged = tests::state(&instance, base + 1);
    acknowledged.config = *config;
    c.backend
        .try_send(Output::DraftResult(Ok(Box::new(acknowledged))))
        .ok()
        .unwrap();
    c.frame(vec![]);
    assert_eq!(c.app.draft, expected);

    c.frame(vec![key(Key::Z, Modifiers::COMMAND)]);
    assert_eq!(c.app.draft, original);
    assert!(
        !c.app.history.available(false),
        "one click is one undo step"
    );
    c.frame(vec![key(Key::Y, Modifiers::COMMAND)]);
    assert_eq!(c.app.draft, expected);
}

#[test]
fn send_to_bottom_from_the_row_menu_targets_that_row_even_when_hidden() {
    let mut c = rail_reorder_editor(false);
    let original = fixture_layers(
        &mut c,
        vec![
            Card::metric(Metric::Cpu),
            Card {
                locked: true,
                ..Card::metric(Metric::Memory)
            },
            Card {
                placement: Some(ORIGINAL),
                visible: false,
                ..Card::metric(Metric::Gpu)
            },
        ],
    );
    assert_eq!(c.app.active, 0);
    let gpu = layer_position(&mut c, Metric::Gpu);
    click_layer_position(&mut c, gpu, egui::PointerButton::Secondary);
    click_layer_menu(&mut c, "置底");
    let mut expected = original.clone();
    expected.cards.rotate_right(1);
    assert_eq!((c.app.active, &c.app.draft), (0, &expected));
    assert!(!c.app.draft.cards[0].visible);
    let mut expected_tiles = tiles(&original);
    expected_tiles.rotate_right(1);
    assert_eq!(tiles(&c.app.draft), expected_tiles);

    // The existing bring-to-front action still targets the last draw slot.
    click_layer_menu(&mut c, "图层选项");
    click_layer_menu(&mut c, "置顶");
    assert_eq!((c.app.active, &c.app.draft), (2, &original));
}

#[test]
fn send_to_bottom_is_disabled_at_boundary_on_lock_and_before_a_fifth_row() {
    for scenario in [0, 1, 2] {
        let mut c = rail_reorder_editor(false);
        let (cards, selected) = match scenario {
            0 => (
                vec![Card::metric(Metric::Cpu), Card::metric(Metric::Gpu)],
                Metric::Cpu,
            ),
            1 => (
                vec![
                    Card::metric(Metric::Cpu),
                    Card {
                        locked: true,
                        ..Card::metric(Metric::Gpu)
                    },
                ],
                Metric::Gpu,
            ),
            _ => {
                let cards = [
                    Metric::Cpu,
                    Metric::Memory,
                    Metric::Gpu,
                    Metric::Network,
                    Metric::Disk,
                ]
                .into_iter()
                .zip([3, 1, 3, 1, 1])
                .map(|(metric, span)| Card {
                    span,
                    ..Card::metric(metric)
                })
                .collect();
                (cards, Metric::Network)
            }
        };
        let before = fixture_layers(&mut c, cards);
        if scenario == 2 {
            let mut illegal = before.cards.clone();
            let selected = illegal.remove(3);
            illegal.insert(0, selected);
            assert_eq!(layout(&before.cards).1, 4);
            assert_eq!(layout(&illegal).1, 5);
        }
        let row = layer_position(&mut c, selected);
        click_layer_position(&mut c, row, egui::PointerButton::Primary);
        click_layer_menu(&mut c, "图层选项");
        click_layer_menu(&mut c, "置底");
        assert_eq!(c.app.draft, before, "disabled case {scenario}");
        assert!(!c.app.history.available(false));
        assert!(c.app.pending_since.is_none());
        assert!(c.jobs.try_recv().is_err());
    }
}

#[test]
fn send_to_bottom_can_move_an_automatic_layer_past_only_fixed_cards() {
    let mut c = rail_reorder_editor(false);
    let original = fixture_layers(
        &mut c,
        vec![
            Card {
                placement: Some(ORIGINAL),
                locked: true,
                ..Card::metric(Metric::Cpu)
            },
            Card::metric(Metric::Gpu),
        ],
    );
    let gpu = layer_position(&mut c, Metric::Gpu);
    click_layer_position(&mut c, gpu, egui::PointerButton::Primary);
    click_layer_menu(&mut c, "图层选项");
    click_layer_menu(&mut c, "置底");
    let mut expected = original.clone();
    expected.cards.swap(0, 1);
    assert_eq!(c.app.draft, expected);
    let mut expected_tiles = tiles(&original);
    expected_tiles.swap(0, 1);
    assert_eq!(tiles(&c.app.draft), expected_tiles);
    assert_eq!(c.app.active, 0);
    assert!(c.app.history.available(false));
}

#[test]
fn send_to_bottom_rejects_automatic_reflow_even_if_the_moved_layer_is_hidden() {
    for visible in [false, true] {
        let mut c = rail_reorder_editor(false);
        let original = fixture_layers(
            &mut c,
            vec![
                Card {
                    locked: true,
                    ..Card::metric(Metric::Cpu)
                },
                Card {
                    placement: Some(ORIGINAL),
                    ..Card::metric(Metric::Memory)
                },
                Card {
                    visible,
                    ..Card::metric(Metric::Gpu)
                },
            ],
        );
        let mut moved = original.clone();
        moved.cards.rotate_right(1);
        let expected_lock = tiles(&original)[0];
        assert_ne!(
            tiles(&moved)[1],
            expected_lock,
            "the renderer would move the locked neighbor"
        );
        let gpu = layer_position(&mut c, Metric::Gpu);
        click_layer_position(&mut c, gpu, egui::PointerButton::Primary);
        click_layer_menu(&mut c, "图层选项");
        assert!(
            locate_layer_menu(
                &c.frame(vec![]),
                "置底会改变卡片摆放；可先在画布右键选择「自由放置」。"
            )
            .is_some()
        );
        click_layer_menu(&mut c, "置底");
        assert_eq!(c.app.draft, original);
        assert_eq!(tiles(&c.app.draft)[0], expected_lock);
        let mut renderer = vk_core::monitor::Renderer::new();
        let root = std::path::Path::new(".");
        let original_frame = renderer
            .render(&original, &Default::default(), root, 0)
            .to_vec();
        let after_frame = renderer.render(&c.app.draft, &Default::default(), root, 0);
        assert_eq!(original_frame.as_slice(), after_frame);
        assert_eq!(c.app.active, 2);
        assert!(!c.app.history.available(false));
        assert!(c.app.pending_since.is_none());
        assert!(c.jobs.try_recv().is_err());
    }
}
