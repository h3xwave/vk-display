use super::*;

pub(super) enum Close {
    Open,
    Waiting(Instant),
    // ViewportCommand::Close comes back as another native close request.
    Discard,
}

impl App {
    pub(super) fn close_editor(&mut self, ctx: &egui::Context) {
        let requested = ctx.input(|i| i.viewport().close_requested());
        if self.draft_base.is_none() && self.unpersisted.is_none() {
            if matches!(self.close, Close::Waiting(_)) {
                self.close = Close::Open;
                if !requested {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            return;
        }

        if requested {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if matches!(self.close, Close::Open) {
                self.close = Close::Waiting(Instant::now());
                self.save_next |= self.unpersisted.is_some();
            }
        }
        let Close::Waiting(start) = self.close else {
            return;
        };

        // The normal queue serializes updates and saves. Only skip the debounce.
        self.submit_draft(true);
        let issue = if !self.online {
            Some("后台未连接。请返回编辑器重新连接，或等待后台恢复。")
        } else if self.draft_conflicted() && !self.inflight {
            Some("后台配置已更改。请返回编辑器核对本地草稿与后台配置。")
        } else if self.draft_error.is_some() {
            Some("后台未确认应用草稿。请返回编辑器检查并重试。")
        } else if self.unpersisted.is_some() && self.error.is_some() {
            Some("后台未确认写入配置。请返回编辑器检查并重试保存。")
        } else if start.elapsed() >= Duration::from_secs(3) {
            Some("后台未及时确认保存。可以继续等待，或返回编辑器检查。")
        } else {
            ctx.request_repaint_after(Duration::from_millis(100));
            None
        };

        let modal = egui::Modal::new(egui::Id::new("close-editor")).show(ctx, |ui| {
            ui.set_max_width(400.);
            ui.heading(if issue.is_some() {
                "尚未确认保存"
            } else {
                "正在保存修改"
            });
            ui.label(issue.unwrap_or("后台确认保存后，Studio 将自动关闭。"));
            if issue.is_some() {
                ui.small("直接关闭可能丢失尚未保存的修改。");
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("返回编辑器").clicked() {
                    ui.close();
                }
                if issue.is_some() && ui.button("放弃等待并关闭").clicked() {
                    self.close = Close::Discard;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
        });
        if modal.should_close() && !matches!(self.close, Close::Discard) {
            self.close = Close::Open;
        }
    }
}

#[cfg(test)]
mod tests;
