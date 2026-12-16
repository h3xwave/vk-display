//! Double-tap rehearsal state. It only gates the local calibration board.
use vk_core::touch_sim::{CanvasPixel, Gesture, GestureKind};

const PAIR_MS: u64 = 400;
const PAIR_RADIUS_PX: i32 = 32;

#[derive(Default)]
pub(super) enum Standby {
    #[default]
    Awake,
    Black {
        first: Option<(u64, CanvasPixel)>,
    },
}

impl Standby {
    pub(super) fn is_black(&self) -> bool {
        matches!(self, Self::Black { .. })
    }

    pub(super) fn toggle(&mut self) {
        *self = if self.is_black() {
            Self::Awake
        } else {
            Self::Black { first: None }
        };
    }

    pub(super) fn interrupt(&mut self) {
        if let Self::Black { first } = self {
            *first = None;
        }
    }

    pub(super) fn release(&mut self, now: u64, gesture: Option<Gesture>) {
        let Self::Black { first } = self else { return };
        let Some(end) = gesture
            .filter(|g| g.kind == GestureKind::Tap)
            .map(|g| g.end)
        else {
            *first = None;
            return;
        };
        // Both taps must already be complete. Two releases observed at the same
        // input timestamp do not establish a distinct timed pair.
        let paired = first.is_some_and(|(at, start)| {
            let dx = i32::from(end.x) - i32::from(start.x);
            let dy = i32::from(end.y) - i32::from(start.y);
            now.checked_sub(at)
                .is_some_and(|elapsed| (1..=PAIR_MS).contains(&elapsed))
                && dx * dx + dy * dy <= PAIR_RADIUS_PX * PAIR_RADIUS_PX
        });
        if paired {
            *self = Self::Awake;
        } else {
            *first = Some((now, end));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vk_core::touch_sim::ReplaySource;

    fn tap(x: u16, y: u16) -> Option<Gesture> {
        let end = CanvasPixel { x, y };
        Some(Gesture {
            source: ReplaySource::MouseReplay,
            kind: GestureKind::Tap,
            start: end,
            end,
        })
    }

    #[test]
    fn pair_requires_distinct_releases_within_time_and_euclidean_radius() {
        for (gap, x, y, wakes) in [
            (400, 132, 100, true),
            (1, 99, 99, true),
            (0, 100, 100, false),
            (401, 100, 100, false),
            (1, 133, 100, false),
            (1, 124, 124, false),
        ] {
            let mut standby = Standby::Black { first: None };
            standby.release(7, tap(100, 100));
            assert!(standby.is_black());
            standby.release(7 + gap, tap(x, y));
            assert_eq!(!standby.is_black(), wakes, "gap {gap}, ({x}, {y})");
        }
    }
}
