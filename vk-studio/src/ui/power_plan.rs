//! In-memory, explicit Studio-only action. No daemon request or preset data.
use super::egui;

#[cfg(windows)]
mod native;

type PlanId = u128;
type Result<T> = std::result::Result<T, u32>;

struct Plan {
    id: PlanId,
    name: String,
}

trait Adapter {
    fn start(&mut self) -> bool;
    /// Fast local observation, not sufficient authority for a read or write.
    fn epoch(&self) -> Option<u64>;
    /// Fresh foreground, session and wake checks at an explicit user action.
    fn eligible(&self) -> Option<u64>;
    fn current(&self) -> Result<PlanId>;
    fn plans(&self) -> Result<Vec<Plan>>;
    fn activate(&self, id: PlanId) -> Result<()>;
}

/// App-owned panel. Production attaches to the Studio window; tests can use the
/// same workspace route without making any Windows calls.
pub(super) struct Panel {
    model: Model,
    adapter: Box<dyn Adapter>,
}

impl Panel {
    #[cfg(windows)]
    pub(super) fn new(ctx: &eframe::CreationContext<'_>) -> Option<Self> {
        Some(Self {
            model: Model::default(),
            adapter: Box::new(native::Native::new(ctx)?),
        })
    }

    pub(super) fn draw(&mut self, ui: &mut egui::Ui) {
        self.model.draw(ui, self.adapter.as_mut());
    }

    pub(super) fn hide(&mut self) {
        self.model.discard();
    }
}

#[cfg(test)]
pub(in crate::ui) fn test_panel() -> Panel {
    tests::panel().0
}

struct Snapshot {
    epoch: u64,
    current: PlanId,
    plans: Vec<Plan>,
}

#[derive(Clone, Copy)]
struct Confirmation {
    epoch: u64,
    from: PlanId,
    to: PlanId,
}

#[derive(Debug, PartialEq, Eq)]
enum Notice {
    Ineligible,
    ReadError(u32),
    ListChanged,
    WriteError(u32),
    Unverified,
    Applied,
}

impl Notice {
    fn text(&self) -> String {
        match self {
            Self::Ineligible => "未切换：需要当前 Studio 窗口在前台，且 Windows 会话已解锁、未休眠。若无法订阅状态，本功能不可用。".into(),
            Self::ReadError(code) => format!("无法读取 Windows 电源计划（错误 {code}）。未切换。"),
            Self::ListChanged => "当前计划或可用计划已变化，未切换。请重新读取后再选择。".into(),
            Self::WriteError(code) => format!("Windows 未确认切换（错误 {code}）。请重新读取当前计划；不会尝试提权或重试。"),
            Self::Unverified => "Windows 已接受请求，但读回未能确认目标计划。请重新读取，未自动还原。".into(),
            Self::Applied => "已读回并确认切换。要还原，请重新读取并手动选择原计划。".into(),
        }
    }
}

#[derive(Default)]
struct Model {
    snapshot: Option<Snapshot>,
    target: Option<PlanId>,
    confirmation: Option<Confirmation>,
    notice: Option<Notice>,
}

impl Model {
    fn discard(&mut self) {
        self.snapshot = None;
        self.target = None;
        self.confirmation = None;
    }

    fn synchronize(&mut self, adapter: &dyn Adapter) {
        if self
            .snapshot
            .as_ref()
            .is_some_and(|s| adapter.epoch() != Some(s.epoch))
        {
            self.discard();
            self.notice = Some(Notice::Ineligible);
        }
    }

    fn reload(&mut self, adapter: &mut dyn Adapter) {
        self.discard();
        self.notice = None;
        let Some(epoch) = adapter.start().then(|| adapter.eligible()).flatten() else {
            self.notice = Some(Notice::Ineligible);
            return;
        };
        match adapter
            .current()
            .and_then(|current| adapter.plans().map(|plans| (current, plans)))
        {
            Ok(_) if adapter.eligible() != Some(epoch) => self.notice = Some(Notice::Ineligible),
            Ok((current, plans)) if plans.iter().any(|p| p.id == current) => {
                self.snapshot = Some(Snapshot {
                    epoch,
                    current,
                    plans,
                });
            }
            Ok(_) => self.notice = Some(Notice::ListChanged),
            Err(code) => self.notice = Some(Notice::ReadError(code)),
        }
    }

    fn prepare(&mut self) {
        self.confirmation = self.snapshot.as_ref().and_then(|s| {
            let to = self.target?;
            (to != s.current && s.plans.iter().any(|p| p.id == to)).then_some(Confirmation {
                epoch: s.epoch,
                from: s.current,
                to,
            })
        });
    }

    fn commit(&mut self, adapter: &dyn Adapter) {
        // Consume before checking or calling Windows. Failures are not retried.
        let Some(action) = self.confirmation.take() else {
            return;
        };
        self.discard();
        self.notice = Some(Self::apply(adapter, action));
    }

    fn apply(adapter: &dyn Adapter, action: Confirmation) -> Notice {
        if adapter.eligible() != Some(action.epoch) {
            return Notice::Ineligible;
        }
        match adapter.plans() {
            Ok(plans) if plans.iter().any(|p| p.id == action.to) => {}
            Ok(_) => return Notice::ListChanged,
            Err(code) => return Notice::ReadError(code),
        }
        match adapter.current() {
            Ok(id) if id == action.from => {}
            Ok(_) => return Notice::ListChanged,
            Err(code) => return Notice::ReadError(code),
        }
        if adapter.eligible() != Some(action.epoch) {
            return Notice::Ineligible;
        }
        if let Err(code) = adapter.activate(action.to) {
            return Notice::WriteError(code);
        }
        if adapter.eligible() == Some(action.epoch) && adapter.current() == Ok(action.to) {
            Notice::Applied
        } else {
            Notice::Unverified
        }
    }

    fn draw(&mut self, ui: &mut egui::Ui, adapter: &mut dyn Adapter) {
        self.synchronize(adapter);
        let row = ui.collapsing("Windows 电源计划（本机手动）", |ui| {
            ui.small("影响 Windows 当前用户正在使用的系统电源计划，不只影响副屏。不改计划内容。");
            if let Some(snapshot) = &self.snapshot {
                let label = |id| {
                    snapshot
                        .plans
                        .iter()
                        .enumerate()
                        .find(|(_, p)| p.id == id)
                        .map(|(i, p)| format!("{} · {}", i + 1, p.name))
                        .unwrap_or_default()
                };
                ui.label(format!("当前：{}", label(snapshot.current)));
                if let Some(action) = self.confirmation {
                    let target_label = label(action.to);
                    ui.push_id("power_plan_confirmation", |ui| {
                        ui.label(format!("切换为：{target_label}？"));
                        ui.small("未明确确认前，不会改变 Windows 电源计划。");
                        ui.horizontal(|ui| {
                            let confirm = ui.button("确认切换 Windows 电源计划");
                            if confirm.clicked() && !confirm.double_clicked() {
                                self.commit(adapter);
                            }
                            if ui.button("取消").clicked() {
                                self.confirmation = None;
                            }
                        });
                    });
                } else {
                    egui::ComboBox::from_label("目标计划")
                        .selected_text(self.target.map(label).unwrap_or_else(|| "请选择".into()))
                        .show_ui(ui, |ui| {
                            for p in &snapshot.plans {
                                if p.id != snapshot.current {
                                    ui.selectable_value(&mut self.target, Some(p.id), label(p.id));
                                }
                            }
                        });
                    if ui
                        .add_enabled(self.target.is_some(), egui::Button::new("准备切换"))
                        .clicked()
                    {
                        self.prepare();
                    }
                }
            }
            if self.confirmation.is_none() && ui.button("读取 Windows 电源计划").clicked() {
                self.reload(adapter);
            }
            if let Some(notice) = &self.notice {
                ui.label(notice.text());
            }
        });
        if row.body_response.is_none() {
            self.discard();
        }
    }
}

#[cfg(test)]
mod tests;
