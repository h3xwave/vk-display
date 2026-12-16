//! Rehearsal-only controls that float over the calibration board.
use super::{Direction, Gesture, GestureKind, HEIGHT, Paint, egui};

pub(super) const TITLE: &str = "离线快捷控制";
pub(super) const RETURN: &str = "返回演练板";
pub(super) const BLACK: &str = "进入纯黑演练";

const TOP_PX: usize = 56;

#[derive(Clone, Copy)]
pub(super) enum Action {
    Return,
    Black,
}

pub(super) fn from_top(gesture: Gesture, flipped: bool) -> bool {
    // Gestures come from the unrotated canvas, but the drawer belongs to the
    // top edge of the physical board in either orientation.
    let y = usize::from(gesture.start.y);
    match (gesture.kind, flipped) {
        (GestureKind::Swipe(Direction::Down), false) => y < TOP_PX,
        (GestureKind::Swipe(Direction::Up), true) => y >= HEIGHT - TOP_PX,
        _ => false,
    }
}

pub(super) fn cancelled(events: &[egui::Event]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            egui::Event::PointerGone
                | egui::Event::WindowFocused(false)
                | egui::Event::Key {
                    key: egui::Key::Escape,
                    pressed: true,
                    ..
                }
        )
    })
}

pub(super) fn show(
    ui: &mut egui::Ui,
    paint: Paint,
    visible: egui::Rect,
    interactive: bool,
) -> Option<Action> {
    let height = (ui.spacing().interact_size.y + 16.).min(visible.height());
    let rect = egui::Rect::from_min_size(visible.min, egui::vec2(visible.width(), height));
    let inner = rect.shrink(8.);
    if !inner.is_positive() {
        return None;
    }
    ui.painter()
        .with_clip_rect(visible)
        .rect_filled(rect, 5., paint.inspector);
    // Use an overlaid child so showing the bar does not reflow the board.
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("offline-quick-controls")
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    row.set_clip_rect(rect);
    row.strong(TITLE);
    if row
        .add_enabled(interactive, egui::Button::new(RETURN))
        .clicked()
    {
        Some(Action::Return)
    } else if row
        .add_enabled(interactive, egui::Button::new(BLACK))
        .clicked()
    {
        Some(Action::Black)
    } else {
        None
    }
}
