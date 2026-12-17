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
        let mut show_modes = false;
        u.menu_button(label, |u| {
            u.label(format!("Studio {local} · 后台 {remote}"));
            if mismatch {
                u.colored_label(paint.warning, "连接的是不同版本／构建的后台。");
            }
            if state.is_some() && version.is_none() {
                u.label("旧后台可能不提供版本；请从旧托盘菜单退出后再启动新版。");
            }
            let report = DiagnosticReport::from_state(state, self.error.is_some());
            u.label(format!("状态：{}", report.status));
            for fact in &report.facts {
                u.small(fact);
            }
            for step in &report.next_steps {
                u.small(format!("下一步：{step}"));
            }
            u.separator();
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
                    dpi,
                    self.ui_scale,
                    &report,
                ));
            }
            if u.button(super::diagnostic_export::OPEN).clicked() {
                match super::diagnostic_export::Preview::capture(self.online, state) {
                    Some(preview) => self.diagnostic_preview = Some(preview),
                    None => self.error = Some("无法生成脱敏诊断预览。".into()),
                }
                u.close();
            }
            if let Some((instance, demo)) = &repairable {
                if u.button("重启模拟后台…").clicked() {
                    self.confirm_restart = Some((instance.clone(), *demo));
                    u.close();
                }
            } else if state.is_some_and(|s| !s.mock) {
                u.small("实体 USB 后台不会从这里重启。");
            }
            if u.button("选择软件预览或样例演练…").clicked() {
                show_modes = true;
                u.close();
            }
        })
        .response
        .on_hover_text(format!("Studio {local} · 后台 {remote}"));
        if show_modes {
            self.open_software_mode();
        }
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

// Diagnose only fixed categories and numeric timing fields; never include raw errors,
// sensor values, paths or machine identifiers in the visible findings or copy.
struct DiagnosticReport {
    status: &'static str,
    facts: Vec<String>,
    next_steps: Vec<&'static str>,
}

impl DiagnosticReport {
    const DEMO_DEVICE_STEP: &'static str =
        "这是样例演练。可在设备页切换到正常场景，无需操作实体设备。";

    fn from_state(state: Option<&State>, has_error: bool) -> Self {
        let mut report = Self {
            status: "未连接",
            facts: Vec::new(),
            next_steps: Vec::new(),
        };
        let Some(state) = state else {
            report
                .next_steps
                .push("先连接后台。只想预览时，可启动软件预览或样例演练。");
            return report;
        };
        let mut issue = has_error || state.diagnostic.is_some();
        if let Some(code) = state.device_fault.as_deref() {
            let (category, next) = match code {
                "busy" => ("设备占用", "退出其他设备控制软件，再尝试安全重连。"),
                "unavailable" => ("设备不可用", "检查 USB 连接和驱动，再重新检测。"),
                "cooldown" => ("设备冷却", "等待后台报告冷却结束，不要重复触发重连。"),
                "blocked" => ("设备检查阻塞", "打开设备页，先处理标为阻塞的检查项。"),
                "worker_stopped" => ("设备线程停止", "退出并重新启动后台；不要重复尝试安全重连。"),
                _ => (
                    "设备故障类别未知",
                    "打开设备页重新检测；如仍异常，核对 Studio 与后台版本。",
                ),
            };
            report.facts.push(format!("设备故障类别：{category}"));
            let next = if state.demo {
                Self::DEMO_DEVICE_STEP
            } else if state.mock && matches!(code, "busy" | "unavailable") {
                "当前为软件预览，不使用 USB。可在设备页重新检测软件输出。"
            } else {
                next
            };
            report.next_steps.push(next);
            issue = true;
            if code == "cooldown" {
                let timing = match state.cooldown_ms {
                    None | Some(0) => "剩余时间待后台确认".to_owned(),
                    Some(ms) if ms < 1000 => "最近报告剩余不到 1 秒".to_owned(),
                    Some(ms) => {
                        let tenths = ms.div_ceil(100);
                        format!("最近报告剩余 {}.{} 秒", tenths / 10, tenths % 10)
                    }
                };
                report.facts.push(format!("设备冷却：{timing}"));
            }
        } else if [
            state.doctor.levels.usb,
            state.doctor.levels.bulk,
            state.doctor.levels.official,
            state.doctor.levels.descriptor,
        ]
        .contains(&CheckLevel::Blocked)
        {
            if state.mock && !state.demo {
                report
                    .facts
                    .push("实体 USB 检查有阻塞项，不影响软件预览。".into());
                report
                    .next_steps
                    .push("仅在准备连接实体 USB 屏时，到设备页处理阻塞项。");
            } else {
                issue = true;
                report.facts.push("设备检查有阻塞项。".into());
                report.next_steps.push(if state.demo {
                    Self::DEMO_DEVICE_STEP
                } else {
                    "打开设备页，先处理标为阻塞的检查项。"
                });
            }
        }
        if let Some(ms) = state.sample_age_ms {
            let age = match ms {
                0 => "刚刚".to_owned(),
                1..=999 => "不到 1 秒前".to_owned(),
                1_000..=59_999 => format!("{:.1} 秒前", ms as f64 / 1000.),
                60_000..=3_599_999 => format!("{} 分钟前", ms / 60_000),
                3_600_000..=86_399_999 => format!("{} 小时前", ms / 3_600_000),
                _ => "至少 1 天前".to_owned(),
            };
            let stale = if state.sample_stale {
                "（已过期）"
            } else {
                ""
            };
            report.facts.push(format!("最近有效采样：{age}{stale}"));
        } else if state.sample_stale {
            report.facts.push("采样已过期；后台未报告采样时间。".into());
        } else {
            report.facts.push("后台未报告最近采样时间。".into());
        }
        if state.sample_stale {
            issue = true;
            report.next_steps.push(if state.demo {
                "样例读数长时间未恢复时，可重启样例后台；无需操作本机传感器。"
            } else {
                "打开设备页查看所选传感器来源；读数恢复前不要把旧值当作当前值。"
            });
        }
        if issue && report.next_steps.is_empty() {
            report
                .next_steps
                .push("查看 Studio 当前的状态提示，再对照刚执行的操作。");
        }
        report.status = if issue {
            "需检查"
        } else {
            "无已知异常"
        };
        report
    }
}

fn diagnostic_text(
    local: &str,
    remote: &str,
    mode: &str,
    dpi: Option<f32>,
    scale: u16,
    report: &DiagnosticReport,
) -> String {
    let native = dpi
        .filter(|v| v.is_finite() && (0.5..=8.).contains(v))
        .map_or_else(|| "unknown".to_owned(), |v| format!("{:.0}%", v * 100.));
    use std::fmt::Write as _;
    let mut text = format!(
        "VK Display Studio {local}\n后台 {remote}\n系统 DPI {native} · 界面 {scale}%\n模式 {mode}\n状态 {}",
        report.status,
    );
    for fact in &report.facts {
        let _ = write!(text, "\n{fact}");
    }
    for step in &report.next_steps {
        let _ = write!(text, "\n下一步：{step}");
    }
    text
}

fn neighboring_daemon() -> std::io::Result<PathBuf> {
    let studio = std::env::current_exe()?;
    Ok(studio.with_file_name(if cfg!(windows) {
        "vk-daemon.exe"
    } else {
        "vk-daemon"
    }))
}

pub(super) fn launch_mock_at(path: &std::path::Path, demo: bool) -> std::io::Result<()> {
    mock_command(&neighboring_daemon()?, path, demo)
        .spawn()
        .map(|_| ())
}

pub(super) fn launch_managed_mock_at(
    path: &std::path::Path,
    demo: bool,
    instance: &str,
) -> std::io::Result<std::process::Child> {
    mock_command(&neighboring_daemon()?, path, demo)
        .env(vk_core::ipc::MANAGED_MOCK_INSTANCE_ENV, instance)
        .spawn()
}

fn mock_command(
    daemon: &std::path::Path,
    path: &std::path::Path,
    demo: bool,
) -> std::process::Command {
    let mut cmd = std::process::Command::new(daemon);
    cmd.arg("serve").arg("--config").arg(path);
    // A window launched by an already managed daemon must not reuse its marker.
    cmd.env_remove(vk_core::ipc::MANAGED_MOCK_INSTANCE_ENV);
    if demo {
        cmd.arg("--demo");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn software_choices_use_the_existing_mock_command_without_usb_or_boot_flags() {
        let daemon = std::path::Path::new("vk-daemon");
        let profile = std::path::Path::new("path with space.toml");
        for demo in [false, true] {
            let cmd = mock_command(daemon, profile, demo);
            let mut expected = vec!["serve", "--config", "path with space.toml"];
            if demo {
                expected.push("--demo");
            }
            assert_eq!(cmd.get_program(), daemon);
            assert_eq!(cmd.get_args().collect::<Vec<_>>(), expected);
            assert!(cmd.get_envs().any(|(key, val)| {
                key == vk_core::ipc::MANAGED_MOCK_INSTANCE_ENV && val.is_none()
            }));
        }
    }
    #[test]
    fn diagnostic_summary_only_copies_whitelisted_operation_fields() {
        let mut state = super::super::tests::state("private-instance", 1);
        state.device = "private-device".into();
        state.diagnostic = Some("raw-private-error".into());
        state.device_fault = Some("cooldown".into());
        state.cooldown_ms = Some(1500);
        state.sample_age_ms = Some(6120);
        state.sample_stale = true;
        let summary = |s: Option<&State>| {
            diagnostic_text(
                "0.1.1",
                "未知",
                "模拟",
                None,
                100,
                &DiagnosticReport::from_state(s, false),
            )
        };
        let known = summary(Some(&state));
        assert!(
            known.contains("状态 需检查")
                && known.contains("类别：设备冷却")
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
        assert!(!unknown.contains("最近报告剩余"));
        state.sample_stale = false;
        assert!(summary(Some(&state)).contains("设备故障类别未知"));
        assert!(summary(Some(&state)).contains("状态 需检查"));
        state.device_fault = None;
        assert!(summary(Some(&state)).contains("状态 无已知异常"));
        assert!(!summary(None).contains("采样"));
    }

    #[test]
    fn diagnostic_guidance_matches_device_mode_and_cooldown_boundaries() {
        let mut state = super::super::tests::state("private-instance", 1);
        state.mock = false;
        state.device_fault = Some("worker_stopped".into());
        let report = DiagnosticReport::from_state(Some(&state), false);
        assert!(report.next_steps[0].contains("重新启动后台"));
        state.device_fault = Some("cooldown".into());
        for (remaining, expected) in [
            (None, "待后台确认"),
            (Some(0), "待后台确认"),
            (Some(1), "不到 1 秒"),
            (Some(1001), "1.1 秒"),
        ] {
            state.cooldown_ms = remaining;
            let report = DiagnosticReport::from_state(Some(&state), false);
            assert!(report.facts.iter().any(|line| line.contains(expected)));
            assert!(report.next_steps[0].contains("等待后台报告冷却结束"));
        }

        state.demo = true;
        state.device_fault = Some("unavailable".into());
        let report = DiagnosticReport::from_state(Some(&state), false);
        assert!(report.next_steps[0].contains("样例演练"));
        assert!(!report.next_steps[0].contains("驱动"));

        // Older demo daemons provided blocked checks but no device fault category.
        state.device_fault = None;
        state.doctor.levels.official = CheckLevel::Blocked;
        let report = DiagnosticReport::from_state(Some(&state), false);
        assert_eq!(report.status, "需检查");
        assert!(report.next_steps[0].contains("切换到正常场景"));
        assert!(report.next_steps[0].contains("无需操作实体设备"));

        state.demo = false;
        state.mock = true;
        let report = DiagnosticReport::from_state(Some(&state), false);
        assert_eq!(report.status, "无已知异常");
        assert!(report.facts[0].contains("不影响软件预览"));
        assert!(report.next_steps[0].contains("仅在准备连接实体 USB"));

        state.mock = false;
        let report = DiagnosticReport::from_state(Some(&state), false);
        assert_eq!(report.status, "需检查");
        assert!(report.next_steps[0].contains("先处理标为阻塞"));

        state.device_fault = Some("unavailable".into());
        state.demo = false;
        state.mock = true;
        let report = DiagnosticReport::from_state(Some(&state), false);
        assert!(report.next_steps[0].contains("不使用 USB"));
    }

    #[test]
    fn diagnostic_sampling_separates_unknown_fresh_and_expired_ages() {
        let mut state = super::super::tests::state("first", 1);
        for (age, expected) in [
            (None, "未报告最近采样时间"),
            (Some(0), "刚刚"),
            (Some(1), "不到 1 秒前"),
            (Some(123_000), "2 分钟前"),
            (Some(u64::MAX), "至少 1 天前"),
        ] {
            state.sample_age_ms = age;
            let report = DiagnosticReport::from_state(Some(&state), false);
            assert_eq!(report.status, "无已知异常");
            assert!(report.facts.iter().any(|line| line.contains(expected)));
        }
        state.sample_age_ms = None;
        state.sample_stale = true;
        let report = DiagnosticReport::from_state(Some(&state), false);
        assert_eq!(report.status, "需检查");
        assert!(report.facts[0].contains("采样已过期"));
        assert!(report.next_steps[0].contains("传感器来源"));

        state.demo = true;
        let report = DiagnosticReport::from_state(Some(&state), false);
        assert!(report.next_steps[0].contains("重启样例后台"));
        assert!(!report.next_steps[0].contains("传感器来源"));
    }

    #[test]
    fn ignores_invalid_preferences_and_never_copies_invalid_identity() {
        assert_eq!(ui_scale(Some(125)), 125);
        assert_eq!(ui_scale(Some(999)), 100);
        let remote = display_version(Some("C:\\Users\\MyName"), Some("example.log"));
        let report = DiagnosticReport::from_state(None, true);
        let summary = diagnostic_text("0.1.1", &remote, "模拟", Some(1.5), 110, &report);
        assert!(summary.contains("未知") && summary.contains("150%"));
        assert!(!summary.contains("MyName"));
        assert!(mismatch(Some("0.1.0"), None));
        assert!(!mismatch(None, None));
    }
}
