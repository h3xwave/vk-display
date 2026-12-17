//! A Studio-only guide based on the daemon's existing observations. It has no
//! command channel, does not trigger a scan and never renders raw backend text.
use super::{Paint, egui, workspace};
use vk_core::ipc::{CheckLevel, State};

const OPEN: &str = "打开连接向导";
const SKIP: &str = "暂时跳过";
const SCOPE: &str = "只读提示，依据后台最近报告的状态；不会扫描、改驱动或连接实体屏。";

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
            Self::OfficialObserved => "检查发现官方控制软件",
            Self::OfficialUnconfirmed => "未能确认官方程序的状态",
            Self::ChecksReady => "已有软件检查通过",
            Self::Unknown => "现有状态不足以判断",
        }
    }

    fn instruction(self) -> &'static str {
        match self {
            Self::Offline => {
                "先启动当前配置的本机软件预览或连接已有后台，再回来查看；不必启用真实输出。"
            }
            Self::Demo => "要查看实机连接线索，请退出样例演练，连接使用本机数据的后台后再核对。",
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
    // The legacy official Blocked state conflates a positive match with a
    // failed scan. Recognize only the fixed positive reason; never echo raw text.
    let recent_official = s.device_fault.as_deref() == Some("blocked")
        && s.device == "已暂停：MythCool is running; stopped before further device writes"
        && !s.mock;
    let official_observed = checks.official == CheckLevel::Blocked
        && doctor.official.starts_with(
            "官方进程冲突或无法核对：MythCool is running; stopped before further device writes。",
        );
    if recent_official || official_observed {
        return NextStep::OfficialObserved;
    }
    if doctor.descriptor_anomaly {
        return NextStep::DescriptorUnknown;
    }
    if checks.usb == CheckLevel::Attention
        && checks.bulk == CheckLevel::Attention
        && doctor.usb == "匹配父设备 0 / MI_00 0 / MI_03 0；请检查副屏供电与 USB 连接。"
    {
        return NextStep::NoDevice;
    }
    if checks.usb == CheckLevel::Ready && checks.bulk == CheckLevel::Blocked {
        // Enumeration can't distinguish missing binding from an unreadable
        // driver property. Tell the user what to verify, not to replace it.
        return NextStep::DriverUnconfirmed;
    }
    if checks.official == CheckLevel::Blocked {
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

#[derive(Default)]
pub(super) struct Guide {
    open: bool,
}

impl Guide {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn entry(&mut self, ui: &mut egui::Ui, paint: Paint) {
        let button = ui.button(OPEN);
        workspace::focus_ring(ui, &button, paint, 7);
        if button.clicked() {
            self.open = true;
        }
    }

    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        paint: Paint,
        on_device_page: bool,
        state: Option<&State>,
    ) {
        if !on_device_page || ctx.input(|i| i.viewport().minimized == Some(true)) {
            self.open = false;
        }
        if !self.open {
            return;
        }
        let step = next_step(state);
        let modal = egui::Modal::new(egui::Id::new("local-connection-guide"))
            .frame(paint.group(13))
            .show(ctx, |ui| {
                ui.set_max_width((ctx.screen_rect().width() - 44.).clamp(1., 430.));
                ui.heading("副屏连接向导");
                ui.small(SCOPE);
                ui.separator();
                ui.label(egui::RichText::new(step.title()).strong());
                ui.label(step.instruction());
                let skip = ui.button(SKIP);
                workspace::focus_ring(ui, &skip, paint, 7);
                if skip.on_hover_text("Esc").clicked() {
                    ui.close();
                }
            });
        if modal.should_close() {
            self.open = false;
        }
    }
}

#[cfg(test)]
mod tests;
