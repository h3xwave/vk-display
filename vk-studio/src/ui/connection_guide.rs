//! An existing daemon report is advisory only. An explicit, fresh read-only
//! check and a separate confirmation are required before requesting USB output.
use super::{App, Job, Paint, View, close, egui, runtime, workspace};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};
use vk_core::ipc::{CheckLevel, ConnectionEvidence, State};
use vk_core::usb_onboarding::{Blocker, Check, LAUNCH_WINDOW, Target};

const OPEN: &str = "打开连接向导";
const SKIP: &str = "暂时跳过";
const CHECK: &str = "检查设备、驱动和占用";
const START: &str = "确认启动真实 USB 输出";
const DEMO: &str = "进入样例演练";
const LOCAL: &str = "进入离线演练";
const VALID_FOR: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NextStep {
    Offline,
    Demo,
    NoDevice,
    DescriptorUnknown,
    DriverUnconfirmed,
    AnotherInstance,
    OfficialObserved,
    OfficialUnconfirmed,
    ChecksReady,
    Unknown,
}

impl NextStep {
    fn title(self) -> &'static str {
        match self {
            Self::Offline => "后台未连接",
            Self::Demo => "当前是演练，未检查实体设备",
            Self::NoDevice => "最近未枚举到匹配的副屏",
            Self::DescriptorUnknown => "通用描述符不能确认副屏身份",
            Self::DriverUnconfirmed => "尚未确认 MI_03 驱动",
            Self::AnotherInstance => "后台报告另一个 VK Display 实例占用",
            Self::OfficialObserved => "发现与官方软件匹配的进程",
            Self::OfficialUnconfirmed => "未能确认官方程序的状态",
            Self::ChecksReady => "已有软件检查通过",
            Self::Unknown => "现有状态不足以判断",
        }
    }

    fn instruction(self) -> &'static str {
        match self {
            Self::Offline => "连接副屏后点检查。没有设备也可以直接使用演练。",
            Self::Demo => "如需连接实体屏，请从托盘正常退出演练后台，再回到向导检查。",
            Self::NoDevice => {
                "先确认副屏已供电、USB 数据线两端均接牢，再在 Windows 设备管理器核对。"
            }
            Self::DescriptorUnknown => {
                "先核对实体副屏的供电、线缆和设备标识。不要把通用 USB 条目当成 VK03M，也不要做软件复位。"
            }
            Self::DriverUnconfirmed => {
                "在 Windows 设备管理器核对唯一 MI_03 的驱动服务是否为 libusb0。不要修改 MI_00 或复合设备父节点。"
            }
            Self::AnotherInstance => {
                "先确认哪个窗口或后台属于自己启动的另一实例，只从其托盘正常退出；不要强制结束不认识的进程。"
            }
            Self::OfficialObserved => {
                "请在 Windows 核对 MythCool 是否仍在运行。确认是你的官方控制软件后，可自行正常退出，勿结束其他进程。"
            }
            Self::OfficialUnconfirmed => {
                "请在 Windows 任务管理器「详细信息」核对官方控制软件是否在运行。检查失败不代表它正在占用设备。"
            }
            Self::ChecksReady => {
                "已确认匹配接口、驱动名称和已报告的进程扫描。接下来可核对实体型号和方向；这不表示面板已点亮或可安全推流。"
            }
            Self::Unknown => {
                "请在 Windows 设备管理器核对目标副屏和对应的 MI_00／MI_03，再检查本页状态。不要根据不完整结果认定驱动或设备故障。"
            }
        }
    }
}

fn next_step(state: Option<&State>) -> NextStep {
    let Some(s) = state else {
        return NextStep::Offline;
    };
    if s.demo {
        return NextStep::Demo;
    }
    if !s.mock && s.device_fault.as_deref() == Some("busy") {
        // Only the daemon's explicit instance-lock result means another VK Display.
        return NextStep::AnotherInstance;
    }

    let doctor = &s.doctor;
    let checks = &doctor.levels;
    // "Blocked" also covers a failed scan. Only a positive structured
    // result can say that a matching process was observed.
    let stopped_by_guard = !s.mock && s.device_fault.as_deref() == Some("blocked");
    if doctor.connection_evidence == Some(ConnectionEvidence::OfficialProcessObserved)
        && (checks.official == CheckLevel::Blocked || stopped_by_guard)
    {
        return NextStep::OfficialObserved;
    }
    if doctor.descriptor_anomaly {
        return NextStep::DescriptorUnknown;
    }
    if checks.usb == CheckLevel::Attention
        && checks.bulk == CheckLevel::Attention
        && doctor.connection_evidence == Some(ConnectionEvidence::NoMatchingDevice)
    {
        return NextStep::NoDevice;
    }
    if checks.usb == CheckLevel::Ready && checks.bulk == CheckLevel::Blocked {
        // Enumeration can't distinguish missing binding from an unreadable
        // driver property. Tell the user what to verify, not to replace it.
        return NextStep::DriverUnconfirmed;
    }
    if checks.official == CheckLevel::Blocked || stopped_by_guard {
        return NextStep::OfficialUnconfirmed;
    }
    if checks.usb == CheckLevel::Ready
        && checks.bulk == CheckLevel::Ready
        && checks.official == CheckLevel::Ready
        && s.device_fault.is_none()
    {
        return NextStep::ChecksReady;
    }
    NextStep::Unknown
}

// A job borrows permission from this particular open guide, not from a previous
// report. Closing, reopening, changing profile or observing a backend drops it.
struct Attempt {
    profile: PathBuf,
    requested: Instant,
}

impl Attempt {
    fn current(&self, profile: &Path) -> bool {
        self.profile == profile && self.requested.elapsed() < VALID_FOR
    }
}

pub(super) struct Task {
    attempt: Weak<Attempt>,
    // Only the confirmation button can enqueue Some. There is no implicit
    // probe -> launch continuation, even on success.
    confirmed: Option<Target>,
}

pub(super) struct Reply {
    attempt: Weak<Attempt>,
    result: Outcome,
}

enum Outcome {
    Checked(Check),
    Started(Result<Box<State>, Blocker>),
}

impl Task {
    pub(super) fn run(self, path: &Path) -> Reply {
        let consent = self.attempt.clone();
        self.execute(path, runtime::check_usb_at, |profile, target| {
            runtime::start_usb_at(profile, target, || {
                consent.upgrade().is_some_and(|a| a.current(profile))
            })
        })
    }

    fn execute(
        self,
        path: &Path,
        check: impl FnOnce(&Path) -> Check,
        start: impl FnOnce(&Path, Target) -> Result<Box<State>, Blocker>,
    ) -> Reply {
        let current = self.attempt.upgrade().is_some_and(|a| a.current(path));
        let result = match self.confirmed {
            Some(target) => Outcome::Started(if current {
                start(path, target)
            } else {
                Err(Blocker::RecheckRequired)
            }),
            None => Outcome::Checked(if current {
                check(path)
            } else {
                Check::Blocked {
                    reason: Blocker::RecheckRequired,
                }
            }),
        };
        Reply {
            attempt: self.attempt,
            result,
        }
    }
}

enum Page {
    Overview,
    Checking(Arc<Attempt>),
    Ready(Arc<Attempt>, Target),
    Starting(Arc<Attempt>),
    Started(String),
    Blocked(Blocker),
    QueueBusy,
}

#[derive(Default)]
pub(super) struct Guide(Option<Page>);

impl Guide {
    pub(super) fn is_open(&self) -> bool {
        self.0.is_some()
    }

    pub(super) fn open(&mut self) {
        self.0 = Some(Page::Overview);
    }

    pub(super) fn entry(&mut self, ui: &mut egui::Ui, paint: Paint) {
        let button = ui.button(OPEN);
        workspace::focus_ring(ui, &button, paint, 7);
        if button.clicked() {
            self.open();
        }
    }

    pub(super) fn backend_seen(&mut self) {
        if matches!(
            self.0,
            Some(Page::Checking(_) | Page::Ready(..) | Page::Starting(_))
        ) {
            self.0 = Some(Page::Blocked(Blocker::ProfileBusy));
        }
    }

    fn enqueue(
        &mut self,
        tx: &std::sync::mpsc::SyncSender<Job>,
        attempt: Arc<Attempt>,
        confirmed: Option<Target>,
    ) {
        let task = Task {
            attempt: Arc::downgrade(&attempt),
            confirmed,
        };
        self.0 = Some(if tx.try_send(Job::ConnectScreen(task)).is_err() {
            Page::QueueBusy
        } else if confirmed.is_some() {
            Page::Starting(attempt)
        } else {
            Page::Checking(attempt)
        });
    }
}

fn advice(reason: Blocker) -> &'static str {
    match reason {
        Blocker::Unsupported => "当前系统可用演练。请在 Windows 10 / 11 上连接实体屏。",
        Blocker::NoDevice => NextStep::NoDevice.instruction(),
        Blocker::Ambiguous => "请只保留一块目标副屏，并在设备管理器核对接口是否齐全。",
        Blocker::DescriptorUnknown => NextStep::DescriptorUnknown.instruction(),
        Blocker::DriverUnconfirmed => {
            "请在设备管理器核对 MI_00 的 HID 与 MI_03 的 libusb0。请勿改绑复合父节点或 MI_00。"
        }
        Blocker::OfficialRunning => NextStep::OfficialObserved.instruction(),
        Blocker::OfficialUnknown => NextStep::OfficialUnconfirmed.instruction(),
        Blocker::OtherOwner => NextStep::AnotherInstance.instruction(),
        Blocker::InventoryUnknown => "请先核对 Windows 设备管理器和配套后台程序，再重新检查。",
        Blocker::InterfaceUnavailable => "请核对设备接口及其他控制软件，解除占用后重新检查。",
        Blocker::ProfileBusy => "请从原后台的托盘正常退出后再检查。本向导不会关闭运行中的后台。",
        Blocker::ProfileUnknown => {
            "请核对当前配置及 Studio 同目录的后台程序，确认无其他后台后重试。"
        }
        Blocker::RecheckRequired => "请先查看当前后台和设备状态，再重新检查；不会自动重试启动。",
    }
}

impl App {
    fn guide_can_launch(&self) -> bool {
        !self.online
            && self.software_mode_dialog.is_none()
            && self.draft_base.is_none()
            && self.awaiting_persistence.is_none()
            && !self.inflight
            && self.pending_since.is_none()
            && !self.save_next
    }

    pub(super) fn finish_connection(&mut self, reply: Reply) {
        let Some(attempt) = reply.attempt.upgrade() else {
            return;
        };
        if attempt.profile != self.path || !self.guide_can_launch() {
            self.connection_guide.0 = Some(Page::Blocked(Blocker::RecheckRequired));
            return;
        }
        let page = match (self.connection_guide.0.as_ref(), reply.result) {
            (Some(Page::Checking(pending)), Outcome::Checked(response))
                if Arc::ptr_eq(&attempt, pending) =>
            {
                match response {
                    Check::Ready { target } if attempt.current(&self.path) => {
                        Page::Ready(attempt, target)
                    }
                    Check::Ready { .. } => Page::Blocked(Blocker::RecheckRequired),
                    Check::Blocked { reason } => Page::Blocked(reason),
                }
            }
            (Some(Page::Starting(pending)), Outcome::Started(result))
                if Arc::ptr_eq(&attempt, pending) =>
            {
                match result {
                    Ok(state) if !state.mock && !state.demo => {
                        // The launcher has already verified the child and its instance.
                        let instance = state.instance.clone();
                        self.apply_status(*state);
                        Page::Started(instance)
                    }
                    Ok(_) => Page::Blocked(Blocker::RecheckRequired),
                    Err(reason) => Page::Blocked(reason),
                }
            }
            _ => return,
        };
        self.connection_guide.0 = Some(page);
    }

    pub(super) fn show_connection_guide(&mut self, ctx: &egui::Context, paint: Paint) {
        if !self.connection_guide.is_open() {
            return;
        }
        if self.view != View::Device
            || !matches!(self.close, close::Close::Open)
            || ctx.input(|i| i.viewport().minimized == Some(true) || i.viewport().close_requested())
        {
            self.connection_guide.0 = None;
            return;
        }
        let ready_to_check = self.guide_can_launch();
        let active = self.state.as_ref().filter(|_| self.online);
        let in_demo = active.is_some_and(|s| s.mock && s.demo);
        match self.connection_guide.0.as_ref() {
            Some(Page::Ready(attempt, _) | Page::Checking(attempt)) => {
                let age = attempt.requested.elapsed();
                if !ready_to_check || !attempt.current(&self.path) {
                    self.connection_guide.0 = Some(Page::Blocked(Blocker::RecheckRequired));
                } else {
                    ctx.request_repaint_after(VALID_FOR.saturating_sub(age));
                }
            }
            Some(Page::Starting(attempt)) => {
                // A worker may have started just before the check expired.
                // Bound the wait even if its reply channel disappears.
                let wait = (VALID_FOR + LAUNCH_WINDOW + Duration::from_secs(3))
                    .saturating_sub(attempt.requested.elapsed());
                if !ready_to_check || attempt.profile != self.path || wait.is_zero() {
                    self.connection_guide.0 = Some(Page::Blocked(Blocker::RecheckRequired));
                } else {
                    ctx.request_repaint_after(wait);
                }
            }
            Some(Page::Started(id))
                if !active.is_some_and(|s| {
                    !s.mock && !s.demo && s.device_fault.is_none() && s.instance == *id
                }) =>
            {
                self.connection_guide.0 = Some(Page::Overview);
            }
            _ => {}
        }

        enum Action {
            None,
            Close,
            Check,
            Launch,
            Demo,
            Local,
        }
        let mut action = Action::None;
        let page = self.connection_guide.0.as_ref().unwrap();
        let can_demo = in_demo
            || (ready_to_check
                && !matches!(
                    page,
                    Page::Blocked(Blocker::ProfileBusy | Blocker::ProfileUnknown)
                ));
        let modal = egui::Modal::new(egui::Id::new("local-connection-guide"))
            .frame(paint.group(13))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 44.).clamp(1., 430.));
                ui.heading("副屏连接向导");
                ui.small("检查只读取状态，不写屏、不改驱动、不结束进程。");
                ui.separator();
                match page {
                    Page::Overview => {
                        let step = next_step(active);
                        ui.strong(step.title());
                        ui.label(step.instruction());
                    }
                    Page::Checking(_) => { ui.label("正在检查当前配置、设备、驱动和占用…"); }
                    Page::Ready(..) => {
                        ui.colored_label(paint.success, "设备、驱动和已知占用检查通过");
                        ui.label("请确认目标是你的 VK03M。确认后将复查设备和接口可用性，启动后持续向实体屏发送画面。检查结果 30 秒内有效。");
                        // Keep consent away from the previous check button: even a
                        // fast second click on that spot must not start output.
                        ui.horizontal(|ui| {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.push_id("consent", |u| u.button(START)).inner.clicked() {
                                    action = Action::Launch;
                                }
                            });
                        });
                    }
                    Page::Starting(_) => {
                        ui.label("已确认，正在复核设备并等待实体后台响应…");
                    }
                    Page::Started(_) => {
                        ui.colored_label(paint.success, "已连接真实 USB 后台");
                        ui.label("请核对实体屏上的画面。后台状态不代表已看到真实输出。");
                    }
                    Page::Blocked(reason) => {
                        ui.colored_label(paint.warning, reason.to_string());
                        ui.label(advice(*reason));
                    }
                    Page::QueueBusy => { ui.label("后台操作繁忙，未提交请求。请稍后重新检查。"); }
                }
                if matches!(page, Page::Starting(_)) {
                    return;
                }
                if !ready_to_check && !matches!(page, Page::Started(_)) {
                    if self.online {
                        ui.small("当前配置已有后台，本向导不会接管。若需连接新设备，请先从原入口正常退出。");
                    } else {
                        ui.small("请先处理待保存的修改或其他模式切换。");
                    }
                }
                ui.small(if can_demo {
                    "样例演练使用模拟数据；离线演练用鼠标模拟触控。"
                } else {
                    "离线演练用鼠标模拟触控，不影响已有后台。"
                });
                ui.horizontal_wrapped(|ui| {
                    if ready_to_check && !matches!(page, Page::Checking(_)) && ui.button(CHECK).clicked() {
                        action = Action::Check;
                    }
                    if can_demo && ui.button(DEMO).clicked() {
                        action = Action::Demo;
                    }
                    if ui.button(LOCAL).clicked() {
                        action = Action::Local;
                    }
                    let skip = ui.button(SKIP);
                    workspace::focus_ring(ui, &skip, paint, 7);
                    if skip.on_hover_text("Esc").clicked() {
                        action = Action::Close;
                    }
                });
            });
        if modal.should_close() || matches!(action, Action::Close) {
            // Once explicitly confirmed, dismissing a modal cannot retract an
            // in-progress launch. Keep showing its outcome instead.
            if !matches!(page, Page::Starting(_)) {
                self.connection_guide.0 = None;
            }
            return;
        }
        match action {
            Action::Check if ready_to_check => {
                let attempt = Arc::new(Attempt {
                    profile: self.path.clone(),
                    requested: Instant::now(),
                });
                self.connection_guide.enqueue(&self.tx, attempt, None);
            }
            Action::Launch if ready_to_check => {
                let Some(Page::Ready(attempt, target)) = self.connection_guide.0.take() else {
                    return;
                };
                if attempt.current(&self.path) {
                    self.connection_guide
                        .enqueue(&self.tx, attempt, Some(target));
                } else {
                    self.connection_guide.0 = Some(Page::Blocked(Blocker::RecheckRequired));
                }
            }
            Action::Demo => {
                if can_demo && self.start_guide_demo() {
                    self.connection_guide.0 = None;
                    if in_demo {
                        self.view = View::Canvas;
                    }
                } else {
                    self.connection_guide.0 = Some(Page::QueueBusy);
                }
            }
            Action::Local => {
                self.connection_guide.0 = None;
                self.touch_preview.open(&self.draft);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
