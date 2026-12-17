use super::*;

impl App {
    /// Local placement changes use the same valid backend/draft as normal edits.
    pub(super) fn placement_keys_available(&self, ctx: &egui::Context) -> bool {
        #[cfg(windows)]
        if self.confirm_start.is_some() {
            return false;
        }
        self.view == View::Canvas
            && !self.clean
            && !self.monitor
            && self.online
            && self.state.is_some()
            && !self.draft_conflicted()
            && self.draft_error.is_none()
            && self.software_mode_dialog.is_none()
            && !self.theme_preview.is_open()
            && self.diagnostic_preview.is_none()
            && !egui::Popup::is_any_open(ctx)
            && ctx.memory(|m| m.top_modal_layer().is_none())
    }

    pub(super) fn placement_has_focus(&self, ctx: &egui::Context) -> bool {
        self.placement_focus
            .is_some_and(|id| ctx.memory(|m| m.has_focus(id)))
    }

    pub(super) fn release_placement_focus(&mut self, ctx: &egui::Context) {
        if let Some(id) = self.placement_focus.take() {
            ctx.memory_mut(|m| m.surrender_focus(id));
        }
    }
}

/// Preview widgets are indexed. Without a persistent card identity, keep
/// focus across history only when the selected card still has the same
/// fields other than placement and there are no changes to its peers.
pub(super) fn same_history_owner(before: &[Card], after: &[Card], index: usize) -> bool {
    let (Some(old), Some(new)) = (before.get(index), after.get(index)) else {
        return false;
    };
    if old.placement.is_none()
        || new.placement.is_none()
        || before[..index] != after[..index]
        || before[index + 1..] != after[index + 1..]
    {
        return false;
    }
    let mut same_card = old.clone();
    same_card.placement = new.placement;
    same_card == *new
}

/// Keep changes in device coordinates; zoom and grid snap are mouse tools.
pub(super) fn nudge(
    ctx: &egui::Context,
    initial: CardPlacement,
    flipped: bool,
) -> Option<CardPlacement> {
    use egui::{Event, Key, Modifiers};
    let mut target = initial;
    ctx.input_mut(|input| {
        if input.pointer.any_down()
            || input.pointer.any_pressed()
            || input.pointer.any_released()
            || input.key_pressed(Key::Tab)
            || input.key_pressed(Key::Escape)
        {
            return;
        }
        input.events.retain(|event| {
            let Event::Key {
                key,
                modifiers: Modifiers::NONE,
                pressed: true,
                ..
            } = event
            else {
                return true;
            };
            let (dx, dy) = match key {
                Key::ArrowLeft => (-1, 0),
                Key::ArrowRight => (1, 0),
                Key::ArrowUp => (0, -1),
                Key::ArrowDown => (0, 1),
                _ => return true,
            };
            let sign = if flipped { -1 } else { 1 };
            let step = |value: u16, delta: i32, min: u16, max: u16| {
                (i32::from(value) + delta * sign).clamp(i32::from(min), i32::from(max)) as u16
            };
            target.x = step(
                target.x,
                dx,
                CardPlacement::LEFT,
                CardPlacement::RIGHT - target.width,
            );
            target.y = step(
                target.y,
                dy,
                CardPlacement::TOP,
                CardPlacement::BOTTOM - target.height,
            );
            false
        });
    });
    (target != initial).then_some(target)
}
