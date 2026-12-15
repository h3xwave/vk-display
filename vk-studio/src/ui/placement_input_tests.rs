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
    window: Vec2,
    screen: Rect,
    clip: Rect,
}

impl Canvas {
    fn new(zoom: Zoom, flip: bool, snap: bool, neighbor: bool, window: Vec2) -> Self {
        let (tx, jobs) = mpsc::sync_channel(4);
        let (_, read) = mpsc::sync_channel(1);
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
            let guides: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::LineSegment { points, stroke }
                        if stroke.color == Color32::from_rgb(64, 244, 202) =>
                    {
                        Some(points)
                    }
                    _ => None,
                })
                .collect();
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
