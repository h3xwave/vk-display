use super::*;

pub(super) const UI_SCALES: [u16; 5] = [90, 100, 110, 125, 150];
pub(super) fn ui_scale(value: Option<u16>) -> u16 {
    value.filter(|v| UI_SCALES.contains(v)).unwrap_or(100)
}

fn clean_version(value: Option<&str>) -> Option<&str> {
    value.filter(|v| {
        let fields: Vec<_> = v.split('.').collect();
        v.len() <= 24
            && fields.len() == 3
            && fields
                .iter()
                .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn display_version(version: Option<&str>, build: Option<&str>) -> String {
    let Some(version) = clean_version(version) else {
        return "未知".into();
    };
    match build.filter(|v| vk_core::valid_build_commit(v)) {
        Some(build) => format!("{version} ({})", &build[..7]),
        None => version.to_owned(),
    }
}

fn mismatch(version: Option<&str>, build: Option<&str>) -> bool {
    let Some(version) = clean_version(version) else {
        return false;
    };
    version != vk_core::VERSION
        || vk_core::build_commit()
            .zip(build.filter(|v| vk_core::valid_build_commit(v)))
            .is_some_and(|(left, right)| !left.eq_ignore_ascii_case(right))
}

impl App {
    pub(super) fn build_status(&mut self, u: &mut egui::Ui, paint: Paint) {
        let state = self.state.as_ref().filter(|_| self.online);
        let version = state.and_then(|s| s.daemon_version.as_deref());
        let build = state.and_then(|s| s.daemon_build.as_deref());
        let mismatch = mismatch(version, build);
        let repairable = state
            .filter(|s| s.mock && clean_version(s.daemon_version.as_deref()).is_some())
            .map(|s| (s.instance.clone(), s.demo));
        let label = if mismatch {
            RichText::new("版本不同").color(paint.warning)
        } else if state.is_some() && clean_version(version).is_none() {
            RichText::new("后台版本未知").color(paint.warning)
        } else if u.available_width() > 450. {
            RichText::new(format!(
                "Studio {} · 后台 {}",
                vk_core::VERSION,
                clean_version(version).unwrap_or("—")
            ))
        } else {
            RichText::new("版本 / 诊断")
        };
        let local = display_version(Some(vk_core::VERSION), vk_core::build_commit());
        let remote = display_version(version, build);
        let mode = state.map_or("未连接", |s| {
            if s.demo {
                "故障演练"
            } else if s.mock {
                "模拟"
            } else {
                "实体 USB"
            }
        });
        u.menu_button(label, |u| {
            u.label(format!("Studio {local} · 后台 {remote}"));
            if mismatch {
                u.colored_label(paint.warning, "连接的是不同版本／构建的后台。");
            }
            if state.is_some() && version.is_none() {
                u.label("旧后台可能不提供版本；请从旧托盘菜单退出后再启动新版。");
            }
            u.label("配置目录（仅本机显示）");
            u.label(
                self.path
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new("."))
                    .display()
                    .to_string(),
            );
            if u.button("复制诊断摘要").clicked() {
                let dpi = u.ctx().input(|i| i.viewport().native_pixels_per_point);
                u.ctx().copy_text(diagnostic_text(
                    &local,
                    &remote,
                    mode,
                    self.error.is_some(),
                    dpi,
                    self.ui_scale,
                    state,
                ));
            }
            if let Some((instance, demo)) = &repairable {
                if u.button("重启模拟后台…").clicked() {
                    self.confirm_restart = Some((instance.clone(), *demo));
                    u.close();
                }
            } else if state.is_some_and(|s| !s.mock) {
                u.small("实体 USB 后台不会从这里重启。");
            }
        })
        .response
        .on_hover_text(format!("Studio {local} · 后台 {remote}"));
    }

    pub(super) fn restart_dialog(&mut self, ctx: &egui::Context) {
        let Some((instance, demo)) = self.confirm_restart.clone() else {
            return;
        };
        egui::Window::new("重启模拟后台")
            .collapsible(false)
            .resizable(false)
            .show(ctx, |u| {
                u.label("保存当前配置，退出所连接的模拟后台，再用新版程序启动。不会接 USB。");
                let ready = self.online
                    && self.pending_since.is_none()
                    && !self.inflight
                    && self
                        .state
                        .as_ref()
                        .is_some_and(|s| s.mock && s.instance == instance);
                if !ready {
                    u.small("正在保存，或后台已改变。请等待保存完成或关闭此窗口。");
                }
                u.horizontal(|u| {
                    if u.add_enabled(ready, egui::Button::new("确认重启"))
                        .clicked()
                    {
                        if self
                            .tx
                            .try_send(Job::RestartMock { instance, demo })
                            .is_err()
                        {
                            self.error = Some("后台命令繁忙".into());
                        }
                        self.confirm_restart = None;
                    }
                    if u.button("取消").clicked() {
                        self.confirm_restart = None;
                    }
                });
            });
    }
}

// Only approved, bounded identity and state values are passed here, never paths,
// service error messages, sensor values or full configuration.
fn diagnostic_text(
    local: &str,
    remote: &str,
    mode: &str,
    has_error: bool,
    dpi: Option<f32>,
    scale: u16,
    state: Option<&State>,
) -> String {
    let native = dpi
        .filter(|v| v.is_finite() && (0.5..=8.).contains(v))
        .map_or_else(|| "unknown".to_owned(), |v| format!("{:.0}%", v * 100.));
    use std::fmt::Write as _;
    let category = match state.and_then(|s| s.device_fault.as_deref()) {
        Some("busy") => Some("占用"),
        Some("unavailable") => Some("不可用"),
        Some("cooldown") => Some("冷却"),
        Some("blocked") => Some("检查阻塞"),
        Some("worker_stopped") => Some("设备线程停止"),
        _ => None,
    };
    let fault = if has_error
        || category.is_some()
        || state.is_some_and(|s| {
            s.sample_stale
                || s.diagnostic.is_some()
                || [
                    s.doctor.levels.usb,
                    s.doctor.levels.bulk,
                    s.doctor.levels.official,
                    s.doctor.levels.descriptor,
                ]
                .contains(&CheckLevel::Blocked)
        }) {
        "需检查"
    } else if state.is_some() {
        "无已知异常"
    } else {
        "未连接"
    };
    let mut text = format!(
        "VK Display Studio {local}\n后台 {remote}\n系统 DPI {native} · 界面 {scale}%\n模式 {mode}\n状态 {fault}"
    );
    if let Some(s) = state {
        if let Some(category) = category {
            let _ = write!(text, "\n设备故障类别 {category}");
        }
        if s.device_fault.as_deref() == Some("cooldown")
            && let Some(ms) = s.cooldown_ms
        {
            let _ = write!(text, "\n最近报告的冷却剩余 {:.1} 秒", ms as f64 / 1000.);
        }
        if let Some(ms) = s.sample_age_ms {
            let _ = write!(
                text,
                "\n最近有效采样 {:.1} 秒前{}",
                ms as f64 / 1000.,
                if s.sample_stale {
                    "（已过期）"
                } else {
                    ""
                }
            );
        } else if s.sample_stale {
            text.push_str("\n采样已过期");
        }
    }
    text
}

pub(super) fn launch_mock_at(path: &std::path::Path, demo: bool) -> std::io::Result<()> {
    let studio = std::env::current_exe()?;
    let daemon = studio.with_file_name(if cfg!(windows) {
        "vk-daemon.exe"
    } else {
        "vk-daemon"
    });
    let mut cmd = std::process::Command::new(daemon);
    cmd.arg("serve").arg("--config").arg(path);
    if demo {
        cmd.arg("--demo");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd.spawn().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn diagnostic_summary_only_copies_whitelisted_operation_fields() {
        let mut state = super::super::tests::state("private-instance", 1);
        state.device = "private-device".into();
        state.diagnostic = Some("raw-private-error".into());
        state.device_fault = Some("cooldown".into());
        state.cooldown_ms = Some(1500);
        state.sample_age_ms = Some(6120);
        state.sample_stale = true;
        let summary =
            |s: Option<&State>| diagnostic_text("0.1.1", "未知", "模拟", false, None, 100, s);
        let known = summary(Some(&state));
        assert!(
            known.contains("状态 需检查")
                && known.contains("类别 冷却")
                && known.contains("1.5 秒")
        );
        assert!(known.contains("6.1 秒前（已过期）"));
        assert!(!known.contains("private-"));

        state.device_fault = Some("private-raw-category".into());
        state.diagnostic = None;
        let unknown = summary(Some(&state));
        assert!(
            unknown.contains("状态 需检查"),
            "stale data alone must be surfaced"
        );
        assert!(!unknown.contains("private-"));
        assert!(!unknown.contains("冷却剩余"));
        state.sample_stale = false;
        assert!(summary(Some(&state)).contains("状态 无已知异常"));
        assert!(!summary(None).contains("采样"));
    }

    #[test]
    fn ignores_invalid_preferences_and_never_copies_invalid_identity() {
        assert_eq!(ui_scale(Some(125)), 125);
        assert_eq!(ui_scale(Some(999)), 100);
        let remote = display_version(Some("C:\\Users\\MyName"), Some("example.log"));
        let summary = diagnostic_text("0.1.1", &remote, "模拟", true, Some(1.5), 110, None);
        assert!(summary.contains("未知") && summary.contains("150%"));
        assert!(!summary.contains("MyName"));
        assert!(mismatch(Some("0.1.0"), None));
        assert!(!mismatch(None, None));
    }
}
