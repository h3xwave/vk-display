//! First steps for missing CPU/GPU temperatures. Read only the information
//! the local daemon already publishes, not the sensors or their configuration.
use super::{Paint, egui};
use std::collections::HashSet;
use vk_core::{
    config::{SensorSource, Sensors, nvml_uuid_valid},
    ipc::State,
    monitor::{HwinfoIssue, LhmIssue, NvmlAdapter},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hint {
    Demo,
    SettingsUnconfirmed,
    StaleSample,
    UnknownAge,
    OtherPlatform,
    BasicSource,
    LhmConnection,
    LhmResponse,
    LhmTemperatureMissing,
    HwinfoSharedMemory,
    HwinfoStale,
    HwinfoTimestampAhead,
    NvmlSelect,
    NvmlInventoryUnconfirmed,
    AdlxSelect,
    UnknownCause,
}

impl Hint {
    fn text(self) -> &'static str {
        match self {
            Self::Demo => "当前是样例数据演练，不用于诊断本机传感器。",
            Self::SettingsUnconfirmed => "后台尚未确认当前采集设置，暂不按新设置解释读数。",
            Self::StaleSample => "采样超时，当前读数不可用。等待下一次采样后可刷新状态。",
            Self::UnknownAge => "后台未报告最近采样时间，暂不能判断温度缺值原因。",
            Self::OtherPlatform => "此系统的基础采集不提供这些温度。可在 Windows 上使用增强来源。",
            Self::BasicSource => "基础采集不读取 CPU／GPU 温度。需要温度时，请在上方选择「自动」。",
            Self::LhmConnection => {
                "未能连接已配置的本机 LHM 备援。若要使用，请先在 LibreHardwareMonitor 核对 Web 服务是否正在本机运行。"
            }
            Self::LhmResponse => {
                "已连接本机接口，但没有收到可用的 LHM 数据。请先核对该服务是否确实是 LibreHardwareMonitor，再刷新状态。"
            }
            Self::LhmTemperatureMissing => {
                "本机 LHM 接口有响应，但未提供当前缺值项的可用温度。请在 LibreHardwareMonitor 核对目标硬件的温度项。"
            }
            Self::HwinfoSharedMemory => {
                "后台未能打开 HWiNFO 共享内存。若正在使用 HWiNFO，请在 Sensors 设置中核对 Shared Memory Support；暂不能确认未开启。"
            }
            Self::HwinfoStale => {
                "HWiNFO 读数已过期。请回到 HWiNFO 的 Sensors 窗口，确认读数仍在更新。"
            }
            Self::HwinfoTimestampAhead => {
                "HWiNFO 上报的采样时间晚于当前时间。请稍候刷新；暂不能判断温度缺值的原因。"
            }
            Self::NvmlSelect => "NVML 需要确认目标显卡。请从上方 NVIDIA 下拉列表选择要监控的显卡。",
            Self::NvmlInventoryUnconfirmed => {
                "暂不能确认是否需要选择 NVIDIA 显卡。请先刷新传感器状态，不必改动当前选择。"
            }
            Self::AdlxSelect => {
                "ADLX 需要确认目标显卡。请按上方状态列出的 ID，填入想监控的 AMD 显卡。"
            }
            Self::UnknownCause => {
                "至少一路温度暂无读数。请核对上方来源和下方原始项；当前状态不能确定缺值原因。"
            }
        }
    }
}

// Old daemons use the same display string for multiple and incomplete lists.
// It may be rewritten in the UI, but never counts as adapter evidence.
pub(super) const LEGACY_NVML_AMBIGUITY: &str = "检测到多张显卡或设备列表不完整；请选择 NVIDIA 显卡";

pub(super) fn nvml_summary(state: &State) -> &str {
    if state.reading.nvml != LEGACY_NVML_AMBIGUITY {
        &state.reading.nvml
    } else if !state.demo
        && !state.sample_stale
        && nvml_choices_verified(&state.reading.nvml_adapters)
    {
        "NVML 列表已报告多张可区分的 NVIDIA 显卡"
    } else {
        "NVML 暂不能确认可用的 NVIDIA 显卡列表"
    }
}

fn nvml_choices_verified(cards: &[NvmlAdapter]) -> bool {
    let mut ids = HashSet::new();
    cards.len() >= 2
        && cards
            .iter()
            .all(|card| nvml_uuid_valid(&card.uuid) && ids.insert(card.uuid.to_ascii_lowercase()))
}

fn evaluate(state: &State, draft: &Sensors, windows: bool) -> Option<Hint> {
    if state.demo {
        return Some(Hint::Demo);
    }
    let sensor = &state.config.sensor;
    if !sensor.same_acquisition(draft) {
        return Some(Hint::SettingsUnconfirmed);
    }
    if state.sample_stale {
        return Some(Hint::StaleSample);
    }
    let reading = &state.reading;
    let cpu_missing = reading.cpu_temp.is_none();
    let gpu_missing = reading.gpu_temp.is_none();
    if !(cpu_missing || gpu_missing) {
        return None;
    }
    if state.sample_age_ms.is_none() {
        return Some(Hint::UnknownAge);
    }
    if !windows {
        return Some(Hint::OtherPlatform);
    }

    let nvml_unselected =
        gpu_missing && sensor.source == SensorSource::Nvml && sensor.nvml_gpu_uuid.is_empty();
    // HWiNFO and LHM use explicit evidence. NVML uses its existing
    // adapter list, not the shared wording for multiple or incomplete lists.
    match sensor.source {
        SensorSource::Basic => return Some(Hint::BasicSource),
        SensorSource::Auto if sensor.lhm_port != 0 => match state.lhm_issue {
            Some(LhmIssue::ConnectFailed) => return Some(Hint::LhmConnection),
            Some(LhmIssue::ResponseUnusable) => return Some(Hint::LhmResponse),
            Some(LhmIssue::NoUsableTemperature) => return Some(Hint::LhmTemperatureMissing),
            _ => {}
        },
        SensorSource::Nvml if nvml_unselected && nvml_choices_verified(&reading.nvml_adapters) => {
            return Some(Hint::NvmlSelect);
        }
        SensorSource::Adlx
            if gpu_missing
                && sensor.adlx_gpu_id.is_none()
                && reading
                    .adlx
                    .starts_with("ADLX 检测到多张 AMD 显卡；请选择 ID：") =>
        {
            return Some(Hint::AdlxSelect);
        }
        _ => {}
    }

    if cpu_missing || (gpu_missing && sensor.source == SensorSource::Hwinfo) {
        match state.hwinfo_issue {
            Some(HwinfoIssue::MappingUnavailable) => return Some(Hint::HwinfoSharedMemory),
            Some(HwinfoIssue::SampleExpired) => return Some(Hint::HwinfoStale),
            Some(HwinfoIssue::TimestampAhead) => return Some(Hint::HwinfoTimestampAhead),
            _ => {}
        }
    }
    Some(if nvml_unselected {
        Hint::NvmlInventoryUnconfirmed
    } else {
        Hint::UnknownCause
    })
}

pub(super) fn show(ui: &mut egui::Ui, paint: Paint, state: &State, draft: &Sensors) {
    show_for_platform(ui, paint, state, draft, cfg!(windows));
}

fn show_for_platform(
    ui: &mut egui::Ui,
    paint: Paint,
    state: &State,
    draft: &Sensors,
    windows: bool,
) {
    if let Some(age) = state.sample_age_ms {
        ui.small(format!("最近有效采样：{:.1} 秒前", age as f64 / 1000.));
    }
    if let Some(hint) = evaluate(state, draft, windows) {
        if hint == Hint::StaleSample {
            ui.colored_label(paint.warning, hint.text());
        } else {
            ui.small(hint.text());
        }
    }
}

#[cfg(test)]
mod tests;
