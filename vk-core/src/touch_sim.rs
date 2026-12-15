//! Pure single-contact playback for the 960×360 canvas.
//! Only local window coordinates from synthetic fixtures or mouse playback are
//! accepted. This module neither verifies a device nor reads HID, changes focus,
//! or executes any gesture as a system action.

use crate::{HEIGHT, WIDTH};

const STILL_RADIUS: i32 = 12;
const TAP_MAX_MS: u64 = 250;
const LONG_MIN_MS: u64 = 550;
const SWIPE_MIN_PX: i32 = 48;
const SWIPE_MAX_MS: u64 = 700;
const CONTACT_MAX_MS: u64 = 5_000;
const MAX_CONTACTS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CanvasPixel {
    pub x: u16,
    pub y: u16,
}

/// The visible content rectangle, without any letterbox or window chrome.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TouchViewport {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
    flipped: bool,
}

impl TouchViewport {
    /// Window origin and size in the same coordinate system as the events.
    /// Use flipped for a viewport showing a 180° rotated canvas.
    pub fn new(left: f64, top: f64, width: f64, height: f64, flipped: bool) -> Option<Self> {
        let right = left + width;
        let bottom = top + height;
        let valid_axis = |start, end| {
            let length: f64 = end - start;
            length.is_finite() && length > 0.
        };
        (valid_axis(left, right) && valid_axis(top, bottom)).then_some(Self {
            left,
            top,
            right,
            bottom,
            flipped,
        })
    }

    /// Map a local point to an unrotated canvas pixel. Left/top are inclusive,
    /// right/bottom exclusive; off-canvas or non-finite points have no pixel.
    pub fn to_canvas(self, point: WindowPoint) -> Option<CanvasPixel> {
        if !(self.left..self.right).contains(&point.x)
            || !(self.top..self.bottom).contains(&point.y)
        {
            return None;
        }
        let pixel = |value, start, end, count: usize| {
            let length: f64 = end - start;
            let offset: f64 = value - start;
            let numerator = offset * count as f64;
            // Multiply first to avoid quantizing a rounded pixel pitch.
            // Only extreme finite domains need the overflow-safe ordering.
            let position = if numerator.is_finite() {
                numerator / length
            } else {
                offset / length * count as f64
            };
            let index = (position as usize).min(count - 1);
            (if self.flipped {
                count - 1 - index
            } else {
                index
            }) as u16
        };
        Some(CanvasPixel {
            x: pixel(point.x, self.left, self.right, WIDTH),
            y: pixel(point.y, self.top, self.bottom, HEIGHT),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaySource {
    Synthetic,
    MouseReplay,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ContactEvent {
    Press(WindowPoint),
    Move(WindowPoint),
    Release(WindowPoint),
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReplayEvent {
    pub source: ReplaySource,
    pub contact: u32,
    /// Relative milliseconds on one replay timeline. Ties use input order
    /// within a press, but a new press must follow any observed terminal time.
    pub at_ms: u64,
    pub kind: ContactEvent,
}

/// A swipe direction on the unrotated canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GestureKind {
    Tap,
    LongPress,
    Swipe(Direction),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gesture {
    pub source: ReplaySource,
    pub kind: GestureKind,
    pub start: CanvasPixel,
    pub end: CanvasPixel,
}

type ContactKey = (ReplaySource, u32);

#[derive(Clone, Copy)]
struct Contact {
    key: ContactKey,
    started: u64,
}

#[derive(Clone, Copy)]
struct Trace {
    contact: Contact,
    start: CanvasPixel,
    furthest_sq: i32,
    max_x: i32,
    max_y: i32,
}

#[derive(Clone, Copy)]
enum State {
    Idle,
    Pressed(Trace),
    WaitingForRelease([Option<Contact>; MAX_CONTACTS]),
    NeedsCancel,
}

/// No buffering or OS state. A gesture appears at most once, on the matching
/// in-bounds release. Tap is at most 250 ms, long press at least 550 ms; both
/// require staying within 12 native pixels of the press. A cardinal swipe is
/// at most 700 ms, at least 48 px along its main axis, and at least twice its
/// maximum cross-axis excursion from the starting pixel. Contacts over five
/// seconds and uncertain or interrupted gestures produce no output.
pub struct TouchSimulator {
    viewport: TouchViewport,
    locked: bool,
    last_ms: u64,
    terminal_through: Option<u64>,
    orphan_ends: [Option<(ContactKey, u64)>; MAX_CONTACTS],
    state: State,
}

impl TouchSimulator {
    pub fn new(viewport: TouchViewport) -> Self {
        Self {
            viewport,
            locked: false,
            last_ms: 0,
            terminal_through: None,
            orphan_ends: [None; MAX_CONTACTS],
            state: State::Idle,
        }
    }

    /// A changed viewport invalidates the gesture rather than reinterpreting it.
    pub fn set_viewport(&mut self, viewport: TouchViewport) {
        if viewport != self.viewport {
            self.viewport = viewport;
            self.cancel();
        }
    }

    /// Lock ignores all input; unlocking requires a fresh press.
    pub fn set_locked(&mut self, locked: bool) {
        if locked != self.locked {
            self.locked = locked;
            self.cancel();
        }
    }

    /// Drop pending contacts and fence their old presses, without rewinding
    /// the timeline. No input is fenced while already idle. Use a new
    /// simulator to start another timeline.
    pub fn cancel(&mut self) {
        if !matches!(self.state, State::Idle) {
            self.fence_through(self.last_ms);
        }
        self.state = State::Idle;
    }

    fn fence_through(&mut self, at_ms: u64) {
        self.terminal_through = Some(self.terminal_through.map_or(at_ms, |time| time.max(at_ms)));
    }

    /// Arbitrary reordering cannot be reconstructed. A press at or before a
    /// seen terminal is discarded, not revived. A late overlapping press or
    /// unknown terminal can invalidate an unsettled gesture, never one already
    /// returned. Wait for known contacts to end; unknown terminals don't add
    /// contacts. A later re-press replaces the unresolved ID's start time.
    /// The last ten far orphan terminals can suppress a paired delayed press,
    /// but do not set a shared watermark. More than ten simultaneous contacts
    /// require an explicit cancel.
    pub fn feed(&mut self, input: ReplayEvent) -> Option<Gesture> {
        if self.locked {
            return None;
        }
        let key = (input.source, input.contact);
        match input.kind {
            ContactEvent::Press(_) => {
                if self
                    .terminal_through
                    .is_some_and(|time| input.at_ms <= time)
                {
                    return None;
                }
                // A late press can be paired with a cached orphan terminal
                // without letting that terminal advance unrelated contacts.
                let already_ended = self
                    .orphan_ends
                    .iter()
                    .flatten()
                    .filter_map(|&(id, end)| {
                        (id == key && end >= input.at_ms && end - input.at_ms <= CONTACT_MAX_MS)
                            .then_some(end)
                    })
                    .max();
                if let Some(end) = already_ended {
                    if let State::Pressed(trace) = self.state
                        && end >= trace.contact.started
                    {
                        self.wait_for_release(trace.contact, None);
                    }
                    return None;
                }
            }
            ContactEvent::Release(_) | ContactEvent::Cancel => {
                let known = match self.state {
                    State::Pressed(trace) => trace.contact.key == key,
                    State::WaitingForRelease(contacts) => {
                        contacts.iter().flatten().any(|contact| contact.key == key)
                    }
                    _ => false,
                };
                // A far orphan may be genuine after a pause. Retain only a
                // bounded amount of per-contact evidence, not a global fence.
                if !known && input.at_ms.saturating_sub(self.last_ms) > CONTACT_MAX_MS {
                    let end = Some((key, input.at_ms));
                    if !self.orphan_ends.contains(&end) {
                        self.orphan_ends.rotate_left(1);
                        self.orphan_ends[MAX_CONTACTS - 1] = end;
                    }
                    return None;
                }
                self.fence_through(input.at_ms);
            }
            _ => {}
        }
        match self.state {
            State::Idle => {
                if let ContactEvent::Press(window) = input.kind
                    && input.at_ms >= self.last_ms
                {
                    let start = self.viewport.to_canvas(window)?;
                    self.last_ms = input.at_ms;
                    self.state = State::Pressed(Trace {
                        contact: Contact {
                            key,
                            started: input.at_ms,
                        },
                        start,
                        furthest_sq: 0,
                        max_x: 0,
                        max_y: 0,
                    });
                }
                None
            }
            State::Pressed(trace) => self.feed_pressed(trace, key, input),
            State::WaitingForRelease(contacts) => {
                self.drain_contacts(contacts, key, input);
                None
            }
            State::NeedsCancel => None,
        }
    }

    fn wait_for_release(&mut self, first: Contact, second: Option<Contact>) {
        let mut contacts = [None; MAX_CONTACTS];
        contacts[0] = Some(first);
        contacts[1] = second;
        self.state = State::WaitingForRelease(contacts);
    }

    fn feed_pressed(
        &mut self,
        mut trace: Trace,
        key: ContactKey,
        input: ReplayEvent,
    ) -> Option<Gesture> {
        let at_ms = input.at_ms;
        let (window, release) = match input.kind {
            ContactEvent::Press(_) => {
                let press = Contact {
                    key,
                    started: at_ms,
                };
                if trace.contact.key != key {
                    self.last_ms = self.last_ms.max(at_ms);
                    self.wait_for_release(trace.contact, Some(press));
                } else if at_ms > trace.contact.started {
                    self.last_ms = self.last_ms.max(at_ms);
                    self.wait_for_release(press, None);
                }
                return None;
            }
            ContactEvent::Release(_) | ContactEvent::Cancel if trace.contact.key != key => {
                if at_ms >= trace.contact.started {
                    self.wait_for_release(trace.contact, None);
                }
                return None;
            }
            _ if trace.contact.key != key => return None,
            // An older terminal cannot belong to this generation of the ID.
            ContactEvent::Release(_) | ContactEvent::Cancel if at_ms < trace.contact.started => {
                return None;
            }
            ContactEvent::Cancel => {
                self.last_ms = self.last_ms.max(at_ms);
                self.state = State::Idle;
                return None;
            }
            ContactEvent::Move(point) => (point, false),
            ContactEvent::Release(point) => (point, true),
        };

        if at_ms < self.last_ms {
            // A terminal for this press still releases it, but reordered
            // events cannot produce a gesture or move the clock backwards.
            if release {
                self.state = State::Idle;
            } else {
                self.wait_for_release(trace.contact, None);
            }
            return None;
        }

        self.last_ms = at_ms;
        let duration = at_ms - trace.contact.started;
        if release {
            self.state = State::Idle;
        }
        let Some(end) = self
            .viewport
            .to_canvas(window)
            .filter(|_| duration <= CONTACT_MAX_MS)
        else {
            if !release {
                self.wait_for_release(trace.contact, None);
            }
            return None;
        };

        let dx = i32::from(end.x) - i32::from(trace.start.x);
        let dy = i32::from(end.y) - i32::from(trace.start.y);
        trace.furthest_sq = trace.furthest_sq.max(dx * dx + dy * dy);
        trace.max_x = trace.max_x.max(dx.abs());
        trace.max_y = trace.max_y.max(dy.abs());
        if !release {
            self.state = State::Pressed(trace);
            return None;
        }
        classify(dx, dy, trace, duration).map(|kind| Gesture {
            source: input.source,
            kind,
            start: trace.start,
            end,
        })
    }

    fn drain_contacts(
        &mut self,
        mut contacts: [Option<Contact>; MAX_CONTACTS],
        key: ContactKey,
        input: ReplayEvent,
    ) {
        let matched = contacts
            .iter()
            .enumerate()
            .find_map(|(i, contact)| contact.filter(|c| c.key == key).map(|c| (i, c.started)));
        match (input.kind, matched) {
            (ContactEvent::Press(_), known) => {
                let slot = match known {
                    Some((index, started)) if input.at_ms > started => Some(index),
                    Some(_) => return,
                    None => contacts.iter().position(Option::is_none),
                };
                self.last_ms = self.last_ms.max(input.at_ms);
                if let Some(index) = slot {
                    contacts[index] = Some(Contact {
                        key,
                        started: input.at_ms,
                    });
                    self.state = State::WaitingForRelease(contacts);
                } else {
                    self.state = State::NeedsCancel;
                }
            }
            (ContactEvent::Release(_) | ContactEvent::Cancel, Some((index, started)))
                if input.at_ms >= started =>
            {
                self.last_ms = self.last_ms.max(input.at_ms);
                contacts[index] = None;
                self.state = if contacts.iter().all(Option::is_none) {
                    State::Idle
                } else {
                    State::WaitingForRelease(contacts)
                };
            }
            _ => {}
        }
    }
}

fn classify(dx: i32, dy: i32, trace: Trace, duration: u64) -> Option<GestureKind> {
    if trace.furthest_sq <= STILL_RADIUS * STILL_RADIUS {
        return match duration {
            0..=TAP_MAX_MS => Some(GestureKind::Tap),
            LONG_MIN_MS.. => Some(GestureKind::LongPress),
            _ => None,
        };
    }
    if duration > SWIPE_MAX_MS {
        return None;
    }
    let (x, y) = (dx.abs(), dy.abs());
    let direction = if x >= SWIPE_MIN_PX && x >= 2 * trace.max_y {
        if dx < 0 {
            Direction::Left
        } else {
            Direction::Right
        }
    } else if y >= SWIPE_MIN_PX && y >= 2 * trace.max_x {
        if dy < 0 {
            Direction::Up
        } else {
            Direction::Down
        }
    } else {
        return None;
    };
    Some(GestureKind::Swipe(direction))
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn point(x: f64, y: f64) -> WindowPoint {
        WindowPoint { x, y }
    }

    fn viewport(flipped: bool) -> TouchViewport {
        TouchViewport::new(0., 0., WIDTH as f64, HEIGHT as f64, flipped).unwrap()
    }

    const fn event(at_ms: u64, kind: ContactEvent) -> ReplayEvent {
        ReplayEvent {
            source: ReplaySource::Synthetic,
            contact: 1,
            at_ms,
            kind,
        }
    }

    fn replay(events: &[ReplayEvent], flipped: bool) -> Vec<Gesture> {
        let mut simulator = TouchSimulator::new(viewport(flipped));
        events
            .iter()
            .filter_map(|input| simulator.feed(*input))
            .collect()
    }

    fn paired(end_x: f64, end_y: f64, ms: u64, flipped: bool) -> Option<GestureKind> {
        use ContactEvent::*;
        replay(
            &[
                event(0, Press(point(100., 100.))),
                event(ms, Release(point(end_x, end_y))),
            ],
            flipped,
        )
        .first()
        .map(|gesture| gesture.kind)
    }

    #[test]
    fn offset_scaled_viewport_has_half_open_edges_and_inverse_rotation() {
        let regular = TouchViewport::new(20., 30., 480., 180., false).unwrap();
        let rotated = TouchViewport::new(20., 30., 480., 180., true).unwrap();
        for (p, native) in [
            (point(20., 30.), CanvasPixel { x: 0, y: 0 }),
            (point(20.5, 30.5), CanvasPixel { x: 1, y: 1 }),
            (point(260., 120.), CanvasPixel { x: 480, y: 180 }),
            (point(499.999, 209.999), CanvasPixel { x: 959, y: 359 }),
        ] {
            assert_eq!(regular.to_canvas(p), Some(native));
            let CanvasPixel { x, y } = rotated.to_canvas(p).unwrap();
            assert_eq!((x + native.x, y + native.y), (959, 359));
        }
        for p in [
            point(19.999, 31.),
            point(21., 29.999),
            point(500., 31.),
            point(21., 210.),
            point(f64::NAN, 31.),
            point(21., f64::INFINITY),
        ] {
            assert_eq!(regular.to_canvas(p), None);
            assert_eq!(rotated.to_canvas(p), None);
        }
        assert!(TouchViewport::new(0., 0., 0., 90., false).is_none());
        assert!(TouchViewport::new(0., 0., 120., -1., false).is_none());
        assert!(TouchViewport::new(0., f64::NAN, 120., 90., false).is_none());
        assert!(TouchViewport::new(f64::MAX, 0., f64::MAX, 90., false).is_none());
    }

    #[test]
    fn aligned_pixels_map_exactly_at_native_and_half_scale() {
        let native = viewport(false);
        let half = TouchViewport::new(20., 30., 480., 180., false).unwrap();
        for x in 0..WIDTH as u16 {
            let native_pixel = native.to_canvas(point(f64::from(x), 0.)).unwrap();
            let scaled_pixel = half.to_canvas(point(20. + f64::from(x) / 2., 30.)).unwrap();
            assert_eq!(native_pixel, CanvasPixel { x, y: 0 });
            assert_eq!(scaled_pixel, native_pixel);
        }
        for y in 0..HEIGHT as u16 {
            let native_pixel = native.to_canvas(point(0., f64::from(y))).unwrap();
            let scaled_pixel = half.to_canvas(point(20., 30. + f64::from(y) / 2.)).unwrap();
            assert_eq!(native_pixel, CanvasPixel { x: 0, y });
            assert_eq!(scaled_pixel, native_pixel);
        }
    }

    #[test]
    fn gesture_thresholds_and_ambiguous_gaps_are_exact() {
        use Direction::*;
        use GestureKind::*;
        for (x, y, ms, expected) in [
            (112., 100., 250, Some(Tap)),
            (112., 101., 250, None),
            (100., 100., 251, None),
            (100., 100., 549, None),
            (112., 100., 550, Some(LongPress)),
            (100., 100., 5_000, Some(LongPress)),
            (100., 100., 5_001, None),
            (148., 124., 700, Some(Swipe(Right))),
            (148., 125., 700, None),
            (147., 100., 700, None),
            (148., 100., 701, None),
            (52., 100., 700, Some(Swipe(Left))),
            (100., 52., 700, Some(Swipe(Up))),
            (100., 148., 700, Some(Swipe(Down))),
        ] {
            assert_eq!(paired(x, y, ms, false), expected, "{x},{y} at {ms}");
        }
        assert_eq!(paired(148., 100., 700, true), Some(Swipe(Left)));
        assert_eq!(paired(100., 148., 700, true), Some(Swipe(Up)));
    }

    #[test]
    fn mouse_replay_preserves_source_and_same_trace_produces_one_identical_gesture() {
        use ContactEvent::*;
        let trace = [
            event(10, Press(point(100., 100.))),
            event(10, Move(point(106., 102.))),
            event(120, Release(point(109., 100.))),
            event(121, Release(point(109., 100.))),
        ]
        .map(|input| ReplayEvent {
            source: ReplaySource::MouseReplay,
            ..input
        });
        assert_eq!(replay(&trace, false), replay(&trace, false));
        assert_eq!(
            replay(&trace, false),
            [Gesture {
                source: ReplaySource::MouseReplay,
                kind: GestureKind::Tap,
                start: CanvasPixel { x: 100, y: 100 },
                end: CanvasPixel { x: 109, y: 100 },
            }]
        );
        assert!(replay(&trace[..2], false).is_empty()); // never act on press, hold or move
    }

    #[test]
    fn moving_away_outside_or_backward_cannot_turn_into_a_tap_on_return() {
        use ContactEvent::*;
        for (at_ms, bad_move) in [
            (130, point(180., 100.)),
            (130, point(-1., 100.)),
            (130, point(f64::NAN, 100.)),
            (90, point(100., 100.)),
            (5_101, point(100., 100.)),
        ] {
            let close = at_ms.max(150);
            let trace = [
                event(100, Press(point(100., 100.))),
                event(at_ms, Move(bad_move)),
                event(close, Release(point(100., 100.))),
                event(close + 1, Press(point(100., 100.))),
                event(close + 2, Release(point(100., 100.))),
            ];
            assert!(
                replay(&trace[..3], false).is_empty(),
                "{at_ms} {bad_move:?}"
            );
            assert_eq!(replay(&trace, false).len(), 1);
        }
        assert_eq!(paired(960., 100., 70, false), None);
    }

    #[test]
    fn unknown_updates_never_claim_a_contact_and_overlaps_drain_without_gestures() {
        use ContactEvent::*;
        let p = point(100., 100.);
        let foreign = |id, at_ms, kind| ReplayEvent {
            source: ReplaySource::MouseReplay,
            contact: id,
            at_ms,
            kind,
        };
        let known = [
            event(1, Press(p)),
            foreign(1, u64::MAX, Move(p)),
            foreign(1, u64::MAX, Release(p)),
            foreign(1, u64::MAX, Cancel),
            event(12, Release(p)),
        ];
        assert_eq!(replay(&known, false).len(), 1);

        let mut simulator = TouchSimulator::new(viewport(false));
        for input in [
            event(1, Press(p)),
            foreign(2, 2, Press(p)),
            foreign(8, 3, Release(p)), // not one of the contacts that must lift
            event(4, Release(p)),
            foreign(2, 5, Release(p)),
            foreign(2, 6, Release(p)),
        ] {
            assert!(simulator.feed(input).is_none());
        }
        assert!(simulator.feed(event(7, Press(p))).is_none());
        assert_eq!(
            simulator.feed(event(8, Release(p))).unwrap().kind,
            GestureKind::Tap
        );
    }

    #[test]
    fn fractional_viewport_and_extreme_finite_sizes_do_not_drop_edge_pixels() {
        use ContactEvent::*;
        let view = TouchViewport::new(0., 0., 500., 187.5, false).unwrap();
        assert_eq!(view.to_canvas(point(100., 100.)).unwrap().x, 192);
        assert_eq!(view.to_canvas(point(125., 100.)).unwrap().x, 240);
        let mut sim = TouchSimulator::new(view);
        assert!(sim.feed(event(0, Press(point(100., 100.)))).is_none());
        assert_eq!(
            sim.feed(event(100, Release(point(125., 100.))))
                .unwrap()
                .kind,
            GestureKind::Swipe(Direction::Right)
        );

        let very_wide = TouchViewport::new(0., 0., f64::MAX, f64::MAX, false).unwrap();
        let quarter = f64::MAX / 4.;
        assert_eq!(
            very_wide.to_canvas(point(quarter, quarter)),
            Some(CanvasPixel { x: 240, y: 90 })
        );
        assert_eq!(very_wide.to_canvas(point(f64::MAX, quarter)), None);
        let tiny = f64::from_bits(1);
        let very_small = TouchViewport::new(0., 0., 4. * tiny, 4. * tiny, false).unwrap();
        assert_eq!(
            very_small.to_canvas(point(tiny, tiny)),
            Some(CanvasPixel { x: 240, y: 90 })
        );
    }

    #[test]
    fn whole_path_rejects_cardinal_swipes_that_first_travel_off_axis() {
        use ContactEvent::*;
        for (mid, return_near, end) in [
            (point(100., 205.), point(100., 105.), point(150., 105.)),
            (point(200., 100.), point(105., 100.), point(105., 150.)),
        ] {
            assert!(
                replay(
                    &[
                        event(0, Press(point(100., 100.))),
                        event(120, Move(mid)),
                        event(220, Move(return_near)),
                        event(360, Release(end)),
                    ],
                    false,
                )
                .is_empty()
            );
        }
        assert_eq!(
            replay(
                &[
                    event(0, Press(point(100., 100.))),
                    event(100, Move(point(125., 124.))),
                    event(200, Release(point(148., 100.))),
                ],
                false
            )
            .first()
            .map(|g| g.kind),
            Some(GestureKind::Swipe(Direction::Right))
        );
    }

    #[test]
    fn out_of_order_terminal_consumes_current_press_but_not_an_older_generation() {
        use ContactEvent::*;
        let p = point(100., 100.);
        let e = |contact, at_ms, kind| ReplayEvent {
            contact,
            ..event(at_ms, kind)
        };
        for terminal in [Release(p), Cancel] {
            let result = replay(
                &[
                    e(1, 100, Press(p)),
                    e(1, 150, Move(p)),
                    e(1, 140, terminal),
                    // Not a valid new press: a delayed terminal must not rewind last_ms.
                    e(3, 145, Press(p)),
                    e(3, 146, Release(p)),
                    e(2, 200, Press(p)),
                    e(2, 210, Release(p)),
                ],
                false,
            );
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].kind, GestureKind::Tap);
        }
        let same_id = replay(
            &[
                e(1, 10, Press(p)),
                e(1, 20, Release(p)),
                e(1, 100, Press(p)),
                e(1, 20, Release(p)),
                e(1, 19, Cancel),
                e(1, 110, Release(p)),
            ],
            false,
        );
        assert_eq!(same_id.len(), 2);
        assert!(same_id.iter().all(|g| g.kind == GestureKind::Tap));

        let overlap = replay(
            &[
                e(1, 100, Press(p)),
                e(2, 110, Press(p)),
                e(1, 140, Release(p)),
                e(2, 109, Cancel), // unrelated older generation of the second contact
                e(2, 130, Release(p)),
                e(3, 200, Press(p)),
                e(3, 210, Release(p)),
            ],
            false,
        );
        assert_eq!(overlap.len(), 1);
        assert_eq!(overlap[0].kind, GestureKind::Tap);
    }

    #[test]
    fn fixed_capacity_handles_normal_multitouch_and_explicitly_resets_on_overflow() {
        use ContactEvent::*;
        let p = point(100., 100.);
        for total in [3, MAX_CONTACTS, MAX_CONTACTS + 1] {
            let mut sim = TouchSimulator::new(viewport(false));
            let e = |contact, at_ms, kind| ReplayEvent {
                contact,
                ..event(at_ms, kind)
            };
            for contact in 1..=total as u32 {
                assert!(sim.feed(e(contact, u64::from(contact), Press(p))).is_none());
            }
            for contact in (1..=total as u32).rev() {
                let terminal = if contact % 2 == 0 { Cancel } else { Release(p) };
                assert!(
                    sim.feed(e(contact, 20 + u64::from(contact), terminal))
                        .is_none()
                );
            }
            assert!(sim.feed(e(1, 40, Press(p))).is_none());
            let released = sim.feed(e(1, 41, Release(p)));
            if total <= MAX_CONTACTS {
                assert_eq!(released.unwrap().kind, GestureKind::Tap);
            } else {
                assert!(released.is_none());
                sim.cancel();
                assert!(sim.feed(e(1, 42, Press(p))).is_none());
                assert_eq!(
                    sim.feed(e(1, 43, Release(p))).unwrap().kind,
                    GestureKind::Tap
                );
            }
        }
    }

    #[test]
    fn cancelling_does_not_rewind_the_replay_clock() {
        use ContactEvent::*;
        let p = point(100., 100.);
        let mut sim = TouchSimulator::new(viewport(false));
        assert!(sim.feed(event(50, Press(p))).is_none());
        sim.cancel();
        assert!(sim.feed(event(1, Press(p))).is_none());
        assert!(sim.feed(event(2, Release(p))).is_none());
        assert!(sim.feed(event(51, Press(p))).is_none());
        assert_eq!(
            sim.feed(event(52, Release(p))).unwrap().kind,
            GestureKind::Tap
        );
        assert_eq!(
            replay(&[event(1, Press(p)), event(2, Release(p))], false).len(),
            1
        );
    }

    #[test]
    fn delayed_presses_invalidate_unfinished_contacts_and_are_drained() {
        use ContactEvent::*;
        let p = point(100., 100.);
        let q = point(200., 200.);
        let e = |contact, at_ms, kind| ReplayEvent {
            contact,
            ..event(at_ms, kind)
        };

        for inputs in [
            vec![
                e(1, 100, Press(p)),
                e(1, 160, Move(p)),
                e(2, 140, Press(p)),
                e(1, 170, Release(p)),
                e(2, 180, Release(p)),
            ],
            vec![
                e(1, 100, Press(p)),
                e(2, 180, Press(p)),
                e(3, 140, Press(p)),
                e(1, 190, Release(p)),
                e(2, 195, Release(p)),
                e(4, 200, Press(p)),
                e(4, 210, Release(p)), // contact 3 is still held
                e(3, 185, Release(p)),
            ],
        ] {
            assert!(replay(&inputs, false).is_empty());
            let mut resumed = inputs;
            resumed.extend([e(2, 220, Press(q)), e(2, 230, Release(q))]);
            let out = replay(&resumed, false);
            assert_eq!(out.len(), 1);
            assert_eq!(out[0].start, CanvasPixel { x: 200, y: 200 });
        }

        let settled = replay(
            &[
                e(1, 100, Press(p)),
                e(1, 160, Release(p)),
                e(2, 140, Press(p)),
                e(2, 170, Release(p)), // arriving after 1 already settled
                e(2, 180, Press(q)),
                e(2, 190, Release(q)),
            ],
            false,
        );
        assert_eq!(
            settled
                .iter()
                .map(|output| output.start.x)
                .collect::<Vec<_>>(),
            [100, 200]
        );
    }

    #[test]
    fn unresolved_repress_keeps_latest_generation_until_its_own_terminal() {
        use ContactEvent::*;
        let p = point(100., 100.);
        let q = point(200., 200.);
        let e = |contact, at_ms, kind| ReplayEvent {
            contact,
            ..event(at_ms, kind)
        };
        for begin in [
            e(1, 160, Move(p)),  // re-press from a live single contact
            e(2, 110, Press(p)), // re-press while draining multiple contacts
        ] {
            let out = replay(
                &[
                    e(1, 100, Press(p)),
                    begin,
                    e(1, 200, Press(p)),
                    e(1, 150, Release(p)),
                    e(2, 210, Release(p)),
                    e(3, 215, Press(p)),
                    e(3, 220, Release(p)),
                    e(1, 230, Release(p)),
                    e(1, 240, Press(q)),
                    e(1, 250, Release(q)),
                ],
                false,
            );
            assert_eq!(out.len(), 1);
            assert_eq!(out[0].kind, GestureKind::Tap);
            assert_eq!(out[0].start, CanvasPixel { x: 200, y: 200 });
        }
    }

    #[test]
    fn replaying_a_finished_press_never_revives_that_contact() {
        use ContactEvent::*;
        let p = point(100., 100.);
        let q = point(200., 200.);
        let r = point(300., 300.);
        let e = |contact, at_ms, kind| ReplayEvent {
            contact,
            ..event(at_ms, kind)
        };

        let repeated_after_settlement = replay(
            &[
                e(2, 10, Press(p)),
                e(2, 20, Release(p)),
                e(1, 100, Press(q)),
                e(2, 10, Press(p)),
                e(1, 110, Release(q)),
                e(3, 120, Press(r)),
                e(3, 130, Release(r)),
            ],
            false,
        );
        assert_eq!(
            repeated_after_settlement
                .iter()
                .map(|g| g.start.x)
                .collect::<Vec<_>>(),
            [100, 200, 300]
        );

        let repeated_during_overlap = replay(
            &[
                e(1, 100, Press(q)),
                e(2, 110, Press(p)),
                e(2, 150, Release(p)),
                e(2, 110, Press(p)),
                e(1, 160, Release(q)),
                e(3, 170, Press(r)),
                e(3, 180, Release(r)),
            ],
            false,
        );
        assert_eq!(repeated_during_overlap.len(), 1);
        assert_eq!(repeated_during_overlap[0].start.x, 300);
    }

    #[test]
    fn orphan_terminal_cancels_a_possible_overlap_without_creating_a_ghost() {
        use ContactEvent::*;
        let p = point(100., 100.);
        let q = point(200., 200.);
        let r = point(300., 300.);
        let e = |contact, at_ms, kind| ReplayEvent {
            contact,
            ..event(at_ms, kind)
        };

        for terminal in [Release(q), Cancel] {
            for terminal_ms in [150, 165] {
                let out = replay(
                    &[
                        e(1, 100, Press(p)),
                        e(1, 160, Move(p)),
                        e(2, terminal_ms, terminal),
                        e(2, 140, Press(q)),
                        e(1, 170, Release(p)),
                        e(3, 180, Press(r)),
                        e(3, 190, Release(r)),
                    ],
                    false,
                );
                assert_eq!(out.len(), 1, "{terminal:?} at {terminal_ms}");
                assert_eq!(out[0].start.x, 300);
            }
        }

        let earlier = replay(
            &[
                e(1, 100, Press(p)),
                e(2, 90, Release(q)),
                e(2, 80, Press(q)), // ended before contact 1
                e(1, 110, Release(p)),
            ],
            false,
        );
        assert_eq!(earlier.len(), 1);
        assert_eq!(earlier[0].start.x, 100);
    }

    #[test]
    fn timestamps_that_tie_a_terminal_cannot_start_a_new_contact() {
        use ContactEvent::*;
        let p = point(100., 100.);
        let q = point(200., 200.);
        let r = point(300., 300.);
        let e = |contact, at_ms, kind| ReplayEvent {
            contact,
            ..event(at_ms, kind)
        };

        let out = replay(
            &[
                e(1, 100, Press(p)),
                e(1, 100, Release(p)), // same contact, not a new press
                e(2, 100, Press(q)),
                e(2, 101, Release(q)),
                e(3, 101, Press(q)),
                e(3, 102, Release(q)), // orphan terminal was observed
                e(3, 103, Press(r)),
                e(3, 104, Release(r)),
            ],
            false,
        );
        assert_eq!(
            out.iter().map(|g| g.start.x).collect::<Vec<_>>(),
            [100, 300]
        );
    }

    #[test]
    fn local_cancel_lock_and_flip_fence_the_old_press_not_an_idle_first_press() {
        use ContactEvent::*;
        let p = point(100., 100.);
        for mode in 0..=2 {
            let mut sim = TouchSimulator::new(viewport(false));
            let old = event(100, Press(p));
            assert!(sim.feed(old).is_none());
            match mode {
                0 => sim.cancel(),
                1 => {
                    sim.set_locked(true);
                    sim.set_locked(false);
                }
                _ => sim.set_viewport(viewport(true)),
            }
            assert!(sim.feed(old).is_none());
            assert!(
                sim.feed(event(110, Release(p))).is_none(),
                "cancel mode {mode}"
            );
            assert!(sim.feed(event(120, Press(p))).is_none());
            assert_eq!(
                sim.feed(event(130, Release(p))).unwrap().kind,
                GestureKind::Tap
            );
        }

        let mut idle = TouchSimulator::new(viewport(false));
        idle.cancel();
        idle.set_locked(true);
        idle.set_locked(false);
        assert!(idle.feed(event(0, Press(p))).is_none());
        assert_eq!(
            idle.feed(event(1, Release(p))).unwrap().kind,
            GestureKind::Tap
        );
    }

    #[test]
    fn far_orphan_is_matched_after_normal_idle_without_moving_the_global_clock() {
        use ContactEvent::*;
        let p = point(100., 100.);
        let q = point(200., 200.);
        let r = point(300., 300.);
        let e = |contact, at_ms, kind| ReplayEvent {
            contact,
            ..event(at_ms, kind)
        };
        for terminal in [Release(q), Cancel] {
            let no_ghost = replay(
                &[
                    e(2, 6_010, terminal),
                    e(2, 6_010, terminal),
                    e(2, 6_000, Press(q)),
                    e(2, 6_000, Press(q)),
                    e(3, 6_020, Press(r)),
                    e(3, 6_050, Release(r)),
                ],
                false,
            );
            assert_eq!(no_ghost.len(), 1);
            assert_eq!(no_ghost[0].start.x, 300);

            let no_poison = replay(
                &[
                    e(2, u64::MAX, terminal),
                    e(2, 6_000, Press(q)),
                    e(2, 6_010, Release(q)),
                ],
                false,
            );
            assert_eq!(no_poison.len(), 1);
            assert_eq!(no_poison[0].start.x, 200);
        }

        let overlaps = replay(
            &[
                e(2, 6_010, Release(q)),
                e(1, 5_900, Press(p)),
                e(1, 6_050, Move(p)),
                e(2, 6_000, Press(q)),
                e(1, 6_100, Release(p)),
                e(3, 6_200, Press(r)),
                e(3, 6_230, Release(r)),
            ],
            false,
        );
        assert_eq!(overlaps.len(), 1);
        assert_eq!(overlaps[0].start.x, 300);
    }

    #[test]
    fn lock_cancel_and_viewport_change_need_a_fresh_press() {
        use ContactEvent::*;
        let p = point(100., 100.);
        let mut simulator = TouchSimulator::new(viewport(false));
        assert!(simulator.feed(event(1, Press(p))).is_none());
        simulator.set_locked(true);
        assert!(simulator.feed(event(2, Release(p))).is_none());
        assert!(simulator.feed(event(3, Press(p))).is_none());
        simulator.set_locked(false);
        assert!(simulator.feed(event(4, Release(p))).is_none());

        assert!(simulator.feed(event(5, Press(p))).is_none());
        assert!(simulator.feed(event(6, Cancel)).is_none());
        assert!(simulator.feed(event(7, Release(p))).is_none());

        assert!(simulator.feed(event(8, Press(p))).is_none());
        simulator.set_viewport(viewport(true));
        assert!(simulator.feed(event(9, Release(p))).is_none());
        assert!(simulator.feed(event(10, Press(p))).is_none());
        simulator.set_viewport(viewport(true)); // identical geometry is not a cancellation
        let recognized = simulator.feed(event(11, Release(p))).unwrap();
        assert_eq!(recognized.kind, GestureKind::Tap);
        assert_eq!(recognized.start, CanvasPixel { x: 859, y: 259 });
    }
}
