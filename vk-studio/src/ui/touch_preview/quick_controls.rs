//! Rehearsal-only controls that float over the calibration board.
use super::{Direction, Gesture, GestureKind, HEIGHT, Paint, egui, pages::Pages};

pub(super) const TITLE: &str = "离线快捷控制";
pub(super) const RETURN: &str = "返回演练板";
pub(super) const BLACK: &str = "进入纯黑演练";
pub(super) const CHOOSE_PAGE: &str = "切换演练页面";
pub(super) const BACK: &str = "返回快捷控制";

const TOP_PX: usize = 56;

#[derive(Clone, Copy)]
pub(super) enum Panel {
    Main,
    Pages,
}

#[derive(Clone, Copy)]
pub(super) enum Action {
    Return,
    Black,
    Brightness(Brightness),
    Panel(Panel),
    SelectPage(usize),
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
    panel: Panel,
    pages: &Pages,
) -> Option<Action> {
    let row_height = ui.spacing().interact_size.y;
    let row_gap = ui.spacing().item_spacing.y;
    let bar_height = row_height + 16.;
    let picker_button =
        pages.has_saved() && visible.height() >= 3. * row_height + 2. * row_gap + 16.;
    if let Panel::Pages = panel {
        return show_pages(ui, paint, visible, interactive, pages);
    }
    let height = (bar_height
        + if picker_button {
            row_height + row_gap
        } else {
            0.
        })
    .min(visible.height());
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
            .max_rect(egui::Rect::from_min_size(
                inner.min,
                egui::vec2(inner.width(), row_height.min(inner.height())),
            ))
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
    if picker_button {
        let y = inner.top() + row_height + row_gap;
        let second = egui::Rect::from_min_size(
            egui::pos2(inner.left(), y),
            egui::vec2(inner.width(), row_height),
        );
        let mut row = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("offline-quick-controls-page")
                .max_rect(second),
        );
        row.set_clip_rect(rect);
        if row
            .add_enabled(interactive, egui::Button::new(CHOOSE_PAGE))
            .clicked()
        {
            return Some(Action::Panel(Panel::Pages));
        }
    }
    action
}

fn show_pages(
    ui: &mut egui::Ui,
    paint: Paint,
    visible: egui::Rect,
    interactive: bool,
    pages: &Pages,
) -> Option<Action> {
    let mut rect = visible;
    rect.max.y = rect.min.y + visible.height().min(180.);
    let inner = rect.shrink(8.);
    ui.painter()
        .with_clip_rect(visible)
        .rect_filled(rect, 5., paint.inspector);
    let mut picker = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("offline-quick-controls-picker")
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    picker.set_clip_rect(rect);
    let back = picker
        .horizontal(|ui| {
            ui.strong(CHOOSE_PAGE);
            ui.add_enabled(interactive, egui::Button::new(BACK))
                .clicked()
        })
        .inner;
    if back {
        return Some(Action::Panel(Panel::Main));
    }
    let current = format!("当前：{}", pages.label());
    picker
        .add(egui::Label::new(&current).truncate())
        .on_hover_text(current);
    let list_height = picker.available_height();
    egui::ScrollArea::vertical()
        .max_height(list_height)
        .auto_shrink([false, true])
        .show(&mut picker, |ui| {
            let mut choice = None;
            for (index, name, current) in pages.choices() {
                let name = format!("{}. {name}", index + 1);
                let button = egui::Button::selectable(current, &name)
                    .wrap_mode(egui::TextWrapMode::Truncate);
                if ui
                    .add_enabled(interactive, button)
                    .on_hover_text(name)
                    .clicked()
                {
                    choice = Some(Action::SelectPage(index));
                }
            }
            choice
        })
        .inner
}
