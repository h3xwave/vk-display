//! Rules are local settings; input is not applied until a valid add.
use super::*;
use vk_core::app_pages::{AppPageRule, AppPages};

#[derive(Default)]
pub(super) struct RuleDraft {
    executable: String,
    page: String,
    problem: Option<String>,
}

fn page_choice(ui: &mut egui::Ui, id: impl std::hash::Hash, pages: &[Preset], chosen: &mut String) {
    let selected = if chosen.is_empty() {
        "选择已保存页"
    } else if pages.iter().any(|page| page.name == *chosen) {
        chosen.as_str()
    } else {
        "原页已删除，请重选"
    };
    egui::ComboBox::from_id_salt(id)
        .selected_text(selected)
        .show_ui(ui, |u| {
            for page in pages {
                u.selectable_value(chosen, page.name.clone(), &page.name);
            }
        });
}

impl App {
    pub(super) fn app_page_settings(&mut self, ui: &mut egui::Ui, paint: Paint) {
        egui::CollapsingHeader::new("按前台应用切页").show(ui, |u| {
            if !self.online
                || self
                    .state
                    .as_ref()
                    .and_then(|s| s.app_pages_ready)
                    .is_none()
            {
                u.label(eyebrow(
                    "仅支持正常运行的新版 Windows 后台；演示模式不读取前台。",
                    paint,
                ));
                return;
            }
            u.small("只匹配明确填写的 .exe 文件名，区分完整名称，不记录窗口标题或路径。");
            u.small("匹配时优先显示相应已保存页；退出匹配后返回工作画布，再等待轮播。");

            let presets = &self.draft.presets;
            let plan = &mut self.draft.app_pages;
            let mut remove = None;
            for (index, rule) in plan.rules.iter_mut().enumerate() {
                u.horizontal_wrapped(|u| {
                    u.label(&rule.executable);
                    page_choice(u, ("foreground-rule", index), presets, &mut rule.page);
                    if u.push_id(index, |u| u.button("移除规则")).inner.clicked() {
                        remove = Some(index);
                    }
                });
            }
            if let Some(index) = remove {
                plan.rules.remove(index);
            }
            let has_page = plan.resolved(presets).next().is_some();
            u.add_enabled(
                plan.enabled || has_page,
                egui::Checkbox::new(&mut plan.enabled, "启用按应用切页"),
            )
            .on_disabled_hover_text("至少需要一条能找到已保存页的规则。");
            if plan.enabled && !has_page {
                u.small("没有可用规则，沿用工作画布或定时轮播。");
            }
            let patch = &mut self.app_page_rule;
            let mut add = false;
            u.horizontal_wrapped(|u| {
                if u.add(
                    egui::TextEdit::singleline(&mut patch.executable)
                        .hint_text("例如 Code.exe")
                        .desired_width(145.),
                )
                .changed()
                {
                    patch.problem = None;
                }
                page_choice(u, "new-app-page", presets, &mut patch.page);
                let name = patch.executable.trim();
                let missing = if plan.rules.len() >= AppPages::MAX_RULES {
                    Some("最多 16 条应用规则。")
                } else if !AppPages::valid_executable(name) {
                    Some("只填写完整的 .exe 文件名，不要填写路径。")
                } else if plan.contains_executable(name) {
                    Some("该应用已有规则；可在上方更换其画布页。")
                } else if !presets.iter().any(|p| p.name == patch.page) {
                    Some("请选择已保存的画布页。")
                } else {
                    None
                };
                add = u
                    .add_enabled(missing.is_none(), egui::Button::new("添加应用规则"))
                    .on_disabled_hover_text(missing.unwrap_or_default())
                    .clicked();
            });
            if add {
                let mut next = self.draft.clone();
                next.app_pages.rules.push(AppPageRule {
                    executable: patch.executable.trim().to_owned(),
                    page: patch.page.clone(),
                });
                match next.to_toml() {
                    Ok(_) => {
                        self.draft = next;
                        *patch = RuleDraft::default();
                    }
                    Err(error) => patch.problem = Some(format!("无法保存应用规则：{error}")),
                }
            }
            if let Some(problem) = &patch.problem {
                u.colored_label(u.visuals().error_fg_color, problem);
            }
        });
    }
}
