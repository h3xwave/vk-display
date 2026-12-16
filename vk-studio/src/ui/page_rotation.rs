//! Keeps runtime preview identity separate from the editable/saved draft.
use super::*;
use vk_core::page_rotation::PageRotation;

impl App {
    pub(super) fn page_rotation_settings(&mut self, ui: &mut egui::Ui, paint: Paint) {
        egui::CollapsingHeader::new("画布页轮播").show(ui, |u| {
            if !self.online || self.state.as_ref().and_then(|s| s.page_rotation).is_none() {
                u.label(eyebrow("需连接支持轮播的新版后台。", paint));
                return;
            }
            u.small("只轮播已保存的页。关闭 Studio 后，后台仍按设置运行。");
            u.small("按勾选先后播放。暂停推流或清黑期间不计时。");
            let presets = &self.draft.presets;
            let plan = &mut self.draft.page_rotation;
            for page in presets {
                let index = plan.pages.iter().position(|name| name == &page.name);
                let mut chosen = index.is_some();
                let label = index.map_or_else(
                    || page.name.clone(),
                    |i| format!("{}. {}", i + 1, page.name),
                );
                if u.add_enabled(
                    chosen || plan.pages.len() < PageRotation::MAX_PAGES,
                    egui::Checkbox::new(&mut chosen, label),
                )
                .changed()
                {
                    if let Some(index) = index {
                        plan.pages.remove(index);
                    } else {
                        plan.pages.push(page.name.clone());
                    }
                }
            }
            let found = plan.indices(presets).count();
            if found != plan.pages.len() {
                u.horizontal_wrapped(|u| {
                    u.small("已删除的页会跳过。");
                    if u.button("移除失效页").clicked() {
                        plan.pages
                            .retain(|name| presets.iter().any(|p| p.name == *name));
                    }
                });
            }
            u.horizontal_wrapped(|u| {
                u.label("每页停留（秒）");
                u.add(
                    egui::DragValue::new(&mut plan.interval_secs)
                        .range(PageRotation::MIN_INTERVAL_SECS..=PageRotation::MAX_INTERVAL_SECS),
                );
            });
            u.add_enabled(
                plan.enabled || found >= 2,
                egui::Checkbox::new(&mut plan.enabled, "启用定时轮播"),
            )
            .on_disabled_hover_text("至少选择两个仍存在的已保存页。");
            if plan.enabled && found < 2 {
                u.small("不足两个有效页，暂不轮播。");
            }
        });
    }

    pub(super) fn page_rotation_banner(&mut self, ui: &mut egui::Ui, paint: Paint) {
        let live = self.state.as_ref().filter(|_| self.online);
        let app_ready = live.and_then(|s| s.app_pages_ready);
        let app_enabled = app_ready.is_some() && live.is_some_and(|s| s.config.app_pages.enabled);
        let enabled = app_enabled || live.is_some_and(|s| s.config.page_rotation.enabled);
        if !enabled && self.preview_page.is_none() {
            return;
        }
        let status = self.state.as_ref().and_then(|s| s.page_rotation);
        let held = status.is_some_and(|s| s.held);
        let label = if let Some(page) = &self.preview_page {
            if app_ready.is_some() {
                format!("自动场景画面：{page}（只读）")
            } else {
                format!("轮播画面：{page}（只读）")
            }
        } else if app_enabled {
            if held {
                "已返回工作画布，自动切页暂缓".into()
            } else if app_ready == Some(false) {
                "没有可用应用规则 · 工作画布".into()
            } else {
                "等待匹配应用 · 工作画布".into()
            }
        } else if held {
            "已返回工作画布，轮播暂缓".into()
        } else if !status.is_some_and(|s| s.ready) {
            "轮播等待至少两个有效页".into()
        } else {
            "轮播等待中 · 工作画布".into()
        };
        ui.horizontal_wrapped(|u| {
            u.label(eyebrow(&label, paint));
            if !self.clean && enabled {
                let ready = self.draft_base.is_none() && !self.inflight;
                if u.add_enabled(
                    ready,
                    egui::Button::new(if held {
                        if app_enabled {
                            "继续自动切页"
                        } else {
                            "继续轮播"
                        }
                    } else {
                        "返回工作画布"
                    }),
                )
                .on_hover_text("返回工作画布会暂缓自动切页，直到点继续。不会修改已保存设置。")
                .clicked()
                {
                    self.set_page_rotation_hold(!held);
                }
            }
        });
    }

    pub(super) fn set_page_rotation_hold(&mut self, hold: bool) -> bool {
        if self.online
            && self.draft_base.is_none()
            && !self.inflight
            && let Some(state) = self.state.as_ref().filter(|s| {
                s.page_rotation.is_some()
                    && (s.config.page_rotation.enabled
                        || s.config.app_pages.enabled && s.app_pages_ready.is_some())
            })
        {
            self.send(Request::HoldPageRotation {
                instance: state.instance.clone(),
                base: state.revision,
                hold,
            })
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests;
