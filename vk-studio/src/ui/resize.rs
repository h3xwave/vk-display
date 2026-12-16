//! Canvas-only grips. Geometry, limits and snapping use native display pixels.
use super::{CardPlacement, PlacementDrag, Tile, card_tile_rect};
use eframe::egui::{
    Align, Align2, Color32, CursorIcon, FontId, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2, vec2,
};
use vk_core::{HEIGHT, WIDTH};

const CORNERS: [Align2; 4] = [
    Align2::LEFT_TOP,
    Align2::RIGHT_TOP,
    Align2::LEFT_BOTTOM,
    Align2::RIGHT_BOTTOM,
];

/// Keep the existing tile as the one interaction target (including z-order,
/// context menu and keyboard focus). The middle is always available for moving.
pub(super) fn grip(rect: Rect, pos: Pos2) -> Align2 {
    let hit = (rect.size() * 0.35).min(Vec2::splat(11.));
    let pos = rect.clamp(pos);
    CORNERS
        .into_iter()
        .find(|corner| corner.align_size_within_rect(hit, rect).contains(pos))
        .unwrap_or(Align2::CENTER_CENTER)
}

pub(super) fn cursor(grip: Align2) -> CursorIcon {
    match grip {
        Align2::CENTER_CENTER => CursorIcon::Grab,
        Align2::LEFT_TOP | Align2::RIGHT_BOTTOM => CursorIcon::ResizeNwSe,
        _ => CursorIcon::ResizeNeSw,
    }
}

pub(super) fn handles(p: &Painter, rect: Rect, blue: Color32, covered: impl Fn(Pos2) -> bool) {
    let side = (rect.size().min_elem() * 0.32).min(8.);
    for corner in CORNERS {
        let handle = corner.align_size_within_rect(Vec2::splat(side), rect);
        if !covered(handle.center()) {
            p.rect(
                handle,
                2,
                Color32::WHITE,
                Stroke::new((side * 0.23).min(1.5), blue),
                StrokeKind::Inside,
            );
        }
    }
}

#[derive(Debug)]
pub(super) struct Target {
    pub(super) placement: CardPlacement,
    vertical: Option<u16>,
    horizontal: Option<u16>,
}

impl PlacementDrag {
    pub(super) fn target(&self, offset: Vec2, scale: f32, tiles: &[Tile]) -> Target {
        let delta = offset / scale - self.start;
        let (grip, delta) = if self.flipped {
            (self.grip.flip(), -delta)
        } else {
            (self.grip, delta)
        };
        // Four UI points, capped at one grid cell on a very small preview.
        let snap = self.snapped.then_some((4. / scale).min(8.).round() as u16);
        let others = tiles
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != self.index && self.cards[*i].visible);
        let (x, width, vertical) = axis(
            (self.initial.x, self.initial.width),
            (
                CardPlacement::LEFT,
                CardPlacement::RIGHT,
                CardPlacement::MIN_WIDTH,
            ),
            grip.x(),
            delta.x,
            snap,
            others
                .clone()
                .flat_map(|(_, t)| [t.x as u16, (t.x + t.w) as u16]),
        );
        let (y, height, horizontal) = axis(
            (self.initial.y, self.initial.height),
            (
                CardPlacement::TOP,
                CardPlacement::BOTTOM,
                CardPlacement::MIN_HEIGHT,
            ),
            grip.y(),
            delta.y,
            snap,
            others.flat_map(|(_, t)| [t.y as u16, (t.y + t.h) as u16]),
        );
        Target {
            placement: CardPlacement {
                x,
                y,
                width,
                height,
            },
            vertical,
            horizontal,
        }
    }
}

fn axis(
    (start, length): (u16, u16),
    (low, high, minimum): (u16, u16, u16),
    grip: Align,
    delta: f32,
    snap: Option<u16>,
    neighbors: impl Iterator<Item = u16>,
) -> (u16, u16, Option<u16>) {
    let end = start + length;
    let (origin, min, max) = match grip {
        Align::Min => (start, low, end - minimum),
        Align::Max => (end, start + minimum, high),
        Align::Center => (start, low, high - length),
    };
    let raw = f32::from(origin) + delta;
    let wanted = (raw.round() as u16).clamp(min, max);
    let mut position = wanted;
    let mut guide = None;
    if let Some(radius) = snap {
        // Don't pull a stationary axis off its original pixel or an extreme
        // away from the legal limit. Still indicate an exact alignment there.
        let movable = wanted != origin && wanted > min && wanted < max;
        if movable {
            position = (((raw / 8.).round() * 8.) as u16).clamp(min, max);
        }
        let mut best = if movable { radius + 1 } else { 1 };
        for edge in neighbors {
            // Moving can align either edge. Resizing can align only the grip.
            let trailing = edge.checked_sub(length).filter(|_| grip == Align::Center);
            for candidate in [Some(edge), trailing].into_iter().flatten() {
                let distance = wanted.abs_diff(candidate);
                if distance < best && (min..=max).contains(&candidate) {
                    position = candidate;
                    guide = Some(edge);
                    best = distance;
                }
            }
        }
    }
    match grip {
        Align::Min => (position, end - position, guide),
        Align::Max => (start, position - start, guide),
        Align::Center => (position, length, guide),
    }
}

fn canvas_alignment(start: u16, length: u16, low: u16, high: u16, center: u16) -> Option<u16> {
    let end = start + length;
    if start == low {
        Some(low)
    } else if end == high {
        Some(high)
    } else if start + end == 2 * center {
        Some(center)
    } else {
        None
    }
}

impl Target {
    pub(super) fn paint(
        &self,
        painter: &Painter,
        screen: Rect,
        scale: f32,
        blue: Color32,
        drag: &PlacementDrag,
        during_drag: bool,
    ) {
        let p = painter.with_clip_rect(screen);
        let to = self.placement;
        let ghost = card_tile_rect(
            screen,
            Tile {
                x: to.x.into(),
                y: to.y.into(),
                w: to.width.into(),
                h: to.height.into(),
            },
            scale,
            drag.flipped,
        );
        p.rect(
            ghost,
            6,
            blue.gamma_multiply(0.14),
            Stroke::new(2_f32, blue),
            StrokeKind::Inside,
        );
        // Report exact alignment of the existing move result; these are not
        // new snap targets. Neighbor guides keep their existing priority.
        let (vertical, horizontal) =
            if during_drag && drag.snapped && drag.grip == Align2::CENTER_CENTER {
                (
                    self.vertical.or_else(|| {
                        canvas_alignment(
                            to.x,
                            to.width,
                            CardPlacement::LEFT,
                            CardPlacement::RIGHT,
                            WIDTH as u16 / 2,
                        )
                    }),
                    self.horizontal.or_else(|| {
                        canvas_alignment(
                            to.y,
                            to.height,
                            CardPlacement::TOP,
                            CardPlacement::BOTTOM,
                            HEIGHT as u16 / 2,
                        )
                    }),
                )
            } else {
                (self.vertical, self.horizontal)
            };
        for stroke in [
            Stroke::new(3_f32, Color32::from_black_alpha(100)),
            Stroke::new(1.5_f32, Color32::from_rgb(64, 244, 202)),
        ] {
            if let Some(x) = vertical {
                let x = if drag.flipped { WIDTH as u16 - x } else { x };
                p.vline(
                    screen.left() + f32::from(x) * scale,
                    screen.y_range(),
                    stroke,
                );
            }
            if let Some(y) = horizontal {
                let y = if drag.flipped { HEIGHT as u16 - y } else { y };
                p.hline(
                    screen.x_range(),
                    screen.top() + f32::from(y) * scale,
                    stroke,
                );
            }
        }
        if drag.grip != Align2::CENTER_CENTER {
            p.ctx().set_cursor_icon(cursor(drag.grip));
            handles(&p, ghost, blue, |_| false);
            let label = p.layout_no_wrap(
                format!("{} × {}", to.width, to.height),
                FontId::monospace(11.),
                Color32::WHITE,
            );
            let size = label.size() + vec2(10., 6.);
            let clip = p.clip_rect();
            if size.x <= clip.width() && size.y <= clip.height() {
                let visible = ghost.intersect(clip);
                let mut center = visible.center();
                // Don't cover all four grips with the dimensions on a small preview.
                if visible.width() < size.x + 12. || visible.height() < size.y + 12. {
                    let offset = (visible.height() + size.y) / 2. + 4.;
                    center.y += if center.y < clip.center().y {
                        offset
                    } else {
                        -offset
                    };
                }
                let badge = Rect::from_center_size(clip.shrink2(size / 2.).clamp(center), size);
                p.rect_filled(badge, 4, Color32::from_rgba_unmultiplied(12, 26, 39, 230));
                p.galley(badge.min + vec2(5., 3.), label, Color32::WHITE);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crossing_an_anchor_or_the_screen_stops_at_the_native_limit() {
        for snap in [None, Some(8)] {
            let drag = |grip, delta| {
                axis(
                    (137, 217),
                    (8, 952, 96),
                    grip,
                    delta,
                    snap,
                    [10, 233, 950].into_iter(),
                )
            };
            assert_eq!(drag(Align::Min, 1000.), (258, 96, None));
            assert_eq!(drag(Align::Min, -1000.), (8, 346, None));
            assert_eq!(drag(Align::Max, -1000.), (137, 96, snap.map(|_| 233)));
            assert_eq!(drag(Align::Max, 1000.), (137, 815, None));
            assert_eq!(drag(Align::Center, -1000.), (8, 217, None));
            assert_eq!(drag(Align::Center, 1000.), (735, 217, None));
        }
    }

    #[test]
    fn nearest_reachable_edge_beats_grid_but_a_stationary_axis_does_not_jump() {
        let drag = |grip, delta| {
            axis(
                (137, 217),
                (8, 952, 96),
                grip,
                delta,
                Some(4),
                [139, 232, 388, 383].into_iter(),
            )
        };
        assert_eq!(drag(Align::Max, 30.), (137, 246, Some(383)));
        assert_eq!(drag(Align::Center, 30.), (166, 217, Some(383)));
        assert_eq!(drag(Align::Center, 0.), (137, 217, None));
        assert_eq!(drag(Align::Min, 1.), (139, 215, Some(139)));
        assert_eq!(drag(Align::Max, -120.), (137, 96, None));
        assert_eq!(drag(Align::Min, 20.), (160, 194, None));
    }
}
