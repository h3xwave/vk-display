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
    Brightness(Brightness),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Brightness {
    Quarter,
    Half,
    #[default]
    Full,
}

impl Brightness {
    pub(super) fn shade(self) -> Option<egui::Color32> {
        let alpha = match self {
            Self::Quarter => 191,
            Self::Half => 128,
            Self::Full => return None,
        };
        Some(egui::Color32::from_black_alpha(alpha))
    }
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
    brightness: Brightness,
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
        return Some(Action::Return);
    }
    if row
        .add_enabled(interactive, egui::Button::new(BLACK))
        .clicked()
    {
        return Some(Action::Black);
    }
    row.label("软件亮度");
    let mut action = None;
    for (label, level) in [
        ("25%", Brightness::Quarter),
        ("50%", Brightness::Half),
        ("100%", Brightness::Full),
    ] {
        if row
            .add_enabled(
                interactive,
                egui::Button::selectable(brightness == level, label),
            )
            .clicked()
        {
            action = Some(Action::Brightness(level));
        }
    }
    action
}
