use std::time::Duration;

use super::egui::{Event, PointerButton, Rect, pos2, vec2};

const HOLD_MS: u64 = 2_000;

#[derive(Default)]
pub(super) enum WipeLock {
    #[default]
    Off,
    On {
        unlock_at: Option<u64>,
    },
}

impl WipeLock {
    pub(super) fn enable(&mut self) {
        *self = Self::On { unlock_at: None };
    }

    pub(super) fn locked(&self) -> bool {
        matches!(self, Self::On { .. })
    }

    pub(super) fn cancel_hold(&mut self) {
        if let Self::On { unlock_at } = self {
            *unlock_at = None;
        }
    }

    pub(super) fn event(&mut self, corner: Rect, now: u64, event: &Event) {
        let Self::On { unlock_at } = self else { return };
        match *event {
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                ..
            } => {
                *unlock_at =
                    (pressed && corner.contains(pos)).then_some(now.saturating_add(HOLD_MS));
            }
            Event::PointerMoved(pos) if !corner.contains(pos) => *unlock_at = None,
            _ => {}
        }
    }

    // Call after processing the entire input batch: a release, lost focus, or move
    // out of the corner must win even if this is the scheduled deadline frame.
    pub(super) fn tick(&mut self, now: u64, still_in_corner: bool) -> Option<Duration> {
        let Self::On {
            unlock_at: Some(deadline),
        } = *self
        else {
            return None;
        };
        if !still_in_corner {
            self.cancel_hold();
        } else if now >= deadline {
            *self = Self::Off;
        } else {
            return Some(Duration::from_millis(deadline - now));
        }
        None
    }
}

// This corner follows the physical board, not the optionally flipped canvas.
pub(super) fn corner(board: Rect, visible: Rect) -> Rect {
    let side = board.width().min(board.height()).min(64.);
    let target = Rect::from_min_size(pos2(board.right() - side, board.top()), vec2(side, side))
        .intersect(visible);
    if target.is_positive() {
        target
    } else {
        Rect::NOTHING
    }
}
