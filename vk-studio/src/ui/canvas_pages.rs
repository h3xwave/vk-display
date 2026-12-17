//! Manual views over the existing visual presets. The daemon still saves
//! and renders a single active canvas, without a new page file or worker.
use super::*;

pub(super) fn current<'a>(
    config: &'a Config,
    reference: &'a [Preset],
    selected: Option<&str>,
) -> Option<&'a Preset> {
    let matches = |preset: &Preset| {
        preset.cards == config.cards
            && preset.visual.as_ref().is_none_or(|v| {
                v.background == config.background && v.theme_font == config.theme_font
            })
    };
    let pages = config.presets.iter().rev().chain(reference);
    // Selection is a Studio detail, not a second source of persisted canvas state.
    selected
        .and_then(|name| pages.clone().find(|p| p.name == name && matches(p)))
        .or_else(|| pages.clone().find(|p| p.visual.is_some() && matches(p)))
        .or_else(|| {
            config
                .presets
                .iter()
                .rev()
                .find(|p| p.visual.is_none() && matches(p))
        })
}

fn apply(page: &Preset, config: &mut Config) {
    config.cards.clone_from(&page.cards);
    if let Some(visual) = &page.visual {
        config.background.clone_from(&visual.background);
        config.theme_font = visual.theme_font;
    }
    // Unlike applying a whole theme, page changes never change orientation.
}

impl App {
    pub(super) fn canvas_pages(&mut self, ui: &mut egui::Ui, reference: &[Preset]) {
        let picker = ui.button("画布页").on_hover_text("切换或保存副屏画布页");
        egui::Popup::menu(&picker)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|menu| {
                if !self.online {
                    menu.label("连接后台后即可切换画布页。");
                    return;
                }
                if self.draft_conflicted() {
                    menu.label("画布已在别处修改；请先重新加载草稿。");
                    return;
                }
                menu.set_min_width(208.);
                menu.small("切换会替换画布布局与背景。可先另存，或切换后撤销。");
                if self.save_canvas_snapshot(menu, reference, "输入新页名称", "另存当前画布为页")
                {
                    menu.close();
                    return;
                }

                let selected = current(&self.draft, reference, self.selected_theme.as_deref());
                let mut next = None;
                let menu_height = (menu.ctx().screen_rect().height() - 180.).clamp(100., 300.);
                egui::ScrollArea::vertical()
                    // The popup can remember the smaller size of its save/close frame.
                    .min_scrolled_height(menu_height)
                    .max_height(menu_height)
                    .show(menu, |items| {
                        for (title, pages) in [
                            ("已保存的画布页", self.draft.presets.as_slice()),
                            ("内置示例", reference),
                        ] {
                            if pages.is_empty() {
                                continue;
                            }
                            items.separator();
                            items.strong(title);
                            for page in pages {
                                let item = items
                                    .add(
                                        egui::Button::selectable(
                                            selected.is_some_and(|p| std::ptr::eq(p, page)),
                                            &page.name,
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(if page.visual.is_some() {
                                        format!("{}：切换布局和背景，保留画面方向", page.name)
                                    } else {
                                        format!("{}：只切换布局，保留当前背景", page.name)
                                    });
                                if item.clicked() {
                                    next = Some(page.clone());
                                }
                            }
                        }
                    });
                if let Some(page) = next {
                    let same = page.cards == self.draft.cards
                        && page.visual.as_ref().is_none_or(|v| {
                            v.background == self.draft.background
                                && v.theme_font == self.draft.theme_font
                        });
                    apply(&page, &mut self.draft);
                    // A same-layout manual selection may not queue an Update.
                    // If that happens on a rotating frame, give the user back
                    // the selected working canvas via the explicit runtime hold.
                    if same && self.preview_page.is_some() {
                        self.set_page_rotation_hold(true);
                    }
                    self.selected_theme = Some(page.name);
                    self.active = 0;
                    self.reset_placement_gesture(menu.ctx());
                    menu.close();
                }
            });
    }

    // Both the Canvas picker and the existing Theme Library save the same
    // named snapshot. Keep validation, limits and history behavior identical.
    pub(super) fn save_canvas_snapshot(
        &mut self,
        ui: &mut egui::Ui,
        reference: &[Preset],
        hint: &str,
        label: &str,
    ) -> bool {
        let input = ui.add(
            egui::TextEdit::singleline(&mut self.name)
                .hint_text(hint)
                .desired_width(168.),
        );
        let save_error = input.id.with("snapshot-save-error");
        if input.changed() {
            ui.data_mut(|data| data.remove::<String>(save_error));
        }
        let name = self.name.trim();
        let reason = if self.draft.presets.len() >= 12 {
            Some("最多保存 12 个预设；可在主题库删除不再使用的预设。")
        } else if name.is_empty() {
            Some("请填写名称。")
        } else if name.len() > 80
            || name
                .chars()
                .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}'))
        {
            Some("名称至多 80 字节，且必须为单行。")
        } else if self
            .draft
            .presets
            .iter()
            .chain(reference)
            .any(|p| p.name == name)
        {
            Some("已经存在同名预设。")
        } else {
            None
        };
        if ui
            .add_enabled(reason.is_none(), egui::Button::new(label))
            .on_disabled_hover_text(reason.unwrap_or_default())
            .clicked()
        {
            let mut next = self.draft.clone();
            next.presets
                .push(Preset::capture(name.to_owned(), &self.draft));
            match next.to_toml() {
                Ok(_) => {
                    self.draft = next;
                    self.selected_theme = Some(name.to_owned());
                    self.name.clear();
                    self.search.clear();
                    self.theme_filter = 0;
                    ui.data_mut(|data| data.remove::<String>(save_error));
                    return true;
                }
                Err(error) => ui.data_mut(|data| {
                    data.insert_temp(save_error, format!("无法保存：{error}"));
                }),
            }
        }
        if let Some(error) = ui.data(|data| data.get_temp::<String>(save_error)) {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        false
    }
}

#[cfg(test)]
mod tests;
