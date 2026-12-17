//! First steps for missing CPU/GPU temperatures. Read only the information
//! the local daemon already publishes, not the sensors or their configuration.
use super::{Paint, egui};
use vk_core::{
    config::{SensorSource, Sensors},
    ipc::State,
    monitor::HwinfoIssue,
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
    HwinfoSharedMemory,
    HwinfoStale,
    HwinfoTimestampAhead,
    NvmlSelect,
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
                "后台未能读取已配置的 LHM 本机备援。请在 LibreHardwareMonitor 检查 Web 服务已开启、端口与上方一致，并仅绑定本机。"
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
            Self::AdlxSelect => {
                "ADLX 需要确认目标显卡。请按上方状态列出的 ID，填入想监控的 AMD 显卡。"
            }
            Self::UnknownCause => {
                "至少一路温度暂无读数。请核对上方来源和下方原始项；当前状态不能确定缺值原因。"
            }
        }
    }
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

    // Other providers still use their narrow legacy conditions. HWiNFO
    // carries an explicit proven issue; display text cannot establish it.
    match sensor.source {
        SensorSource::Basic => return Some(Hint::BasicSource),
        SensorSource::Auto
            if sensor.lhm_port != 0 && reading.lhm.starts_with("LHM 本机读取失败：") =>
        {
            return Some(Hint::LhmConnection);
        }
        SensorSource::Nvml
            if gpu_missing
                && sensor.nvml_gpu_uuid.is_empty()
                && !reading.nvml_adapters.is_empty()
                && reading.nvml == "检测到多张显卡或设备列表不完整；请选择 NVIDIA 显卡" =>
        {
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
    Some(Hint::UnknownCause)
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
