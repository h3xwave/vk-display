//! Explicit local software-mode switching. This module never launches USB mode.
use super::{App, Job, Paint, View, egui, runtime};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Child,
    thread,
    time::{Duration, Instant},
};
use vk_core::{
    config::Config,
    ipc::{CheckLevel, Endpoint, Request, State},
};
use vk_studio::daemon_supervision::StopReason;

pub(super) mod lifecycle;

const LOCAL: &str = "确认用本机数据预览";
const DEMO: &str = "确认用样例数据演练";
const FALLBACK: &str = "打开离线安全画布";
const CANCEL: &str = "取消";
const RESTART: &str = "确认重启";
pub(super) const RESTART_ENTRY: &str = "重启模拟后台…";
pub(super) const UNOWNED_RESTART: &str =
    "只可重启本 Studio 启动并验证的后台。其他后台请用原入口正常退出，或选择离线安全画布。";
const WAIT_TRIES: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Local,
    Demo,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Local => "本机数据预览",
            Self::Demo => "样例数据演练",
        }
    }

    fn demo(self) -> bool {
        self == Self::Demo
    }

    fn reported(s: &State) -> Option<Self> {
        s.mock
            .then_some(if s.demo { Self::Demo } else { Self::Local })
    }
}

struct SavedMock {
    instance: String,
    revision: u64,
    mode: Mode,
    config: Box<Config>,
}

impl SavedMock {
    fn matches(&self, state: &State) -> bool {
        Mode::reported(state) == Some(self.mode)
            && state.instance == self.instance
            && state.revision == self.revision
            && state.persisted
            && &state.config == self.config.as_ref()
    }
}

enum Origin {
    Offline,
    Mock(SavedMock),
    ExternalMock(Mode),
    Usb,
    Unknown,
}

pub(super) struct Plan {
    source: Origin,
    mode: Mode,
    watch: Option<lifecycle::Lease>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fault {
    Changed,
    EndpointUnknown,
    Unowned,
    RetireUnconfirmed,
    DuplicatePrevented,
    QuitTimeout,
    SpawnFailed,
    StartUnconfirmed,
    QueueBusy,
}

impl Fault {
    fn message(self) -> &'static str {
        match self {
            Self::Changed => "后台或已保存配置已改变，未继续切换。请核对后重新选择。",
            Self::EndpointUnknown => "无法确认该配置的后台状态，未启动或退出任何后台。",
            Self::Unowned => {
                "无法确认当前后台由本 Studio 启动，未退出或启动后台。请从它自己的托盘正常退出，或使用离线安全画布。"
            }
            Self::RetireUnconfirmed => {
                "未确认原模拟后台已退出，未启动新后台。旧版后台可能不支持安全切换。"
            }
            Self::DuplicatePrevented => "检测到另一个后台，未启动重复进程。",
            Self::QuitTimeout => "没有确认旧后台已离开，未启动新后台。",
            Self::SpawnFailed => {
                "无法启动软件后台。请检查 Studio 同目录是否有配套后台，也可使用离线安全画布。"
            }
            Self::StartUnconfirmed => {
                "已请求启动，但没有确认选定模式。先核对已报告状态，不要立即重复启动。"
            }
            Self::QueueBusy => "后台命令繁忙，未切换模式。",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChildState {
    Running,
    Exited,
    Unknown,
}

struct Owned {
    profile: PathBuf,
    instance: String,
    child: Child,
    observation: Option<lifecycle::Observation>,
}

#[derive(Default)]
pub(super) struct ManagedChild(Option<Owned>);

impl ManagedChild {
    fn finish_observation(
        &mut self,
        profile: &Path,
        launch_instance: &str,
        watch: lifecycle::Lease,
        status: Option<&State>,
    ) {
        let Some(owned) = self.0.as_mut().filter(|p| p.instance == launch_instance) else {
            watch.stop(StopReason::UnownedOrUnknownBackend);
            return;
        };
        // Only the pipe from this specific launch is ours to enrol or drop.
        // run() first proves the newly spawned child and managed instance.
        if owned.profile == profile
            && owned.child.stdout.is_some()
            && status.is_some_and(|s| s.mock && s.demo && s.instance == launch_instance)
        {
            owned.observation = lifecycle::Observation::new(watch.clone());
        }
        if owned.observation.is_none() {
            watch.stop(StopReason::UnownedOrUnknownBackend);
            // Drop only our own read end, retaining the ordinary child
            // handle and never signalling or waiting for the process here.
            drop(owned.child.stdout.take());
        }
    }

    pub(super) fn poll_observation(&mut self, profile: &Path) -> Option<lifecycle::Report> {
        let owned = self.0.as_mut()?;
        let (report, done) = owned.observation.as_mut()?.poll(
            &mut owned.child,
            &owned.instance,
            owned.profile == profile,
        );
        if done {
            owned.observation = None;
            drop(owned.child.stdout.take());
        }
        report
    }

    fn ownership(&mut self, profile: &Path, instance: &str) -> ChildState {
        let Some(process) = &mut self.0 else {
            return ChildState::Unknown;
        };
        if process.profile != profile || process.instance != instance {
            return ChildState::Unknown;
        }
        match process.child.try_wait() {
            Ok(None) => ChildState::Running,
            Ok(Some(_)) => ChildState::Exited,
            Err(_) => ChildState::Unknown,
        }
    }
}

trait Handoff {
    fn state(&mut self) -> Result<Option<Box<State>>, Fault>;
    fn ownership(&mut self, instance: &str) -> ChildState;
    fn retire(&mut self, expected: &SavedMock) -> Result<(), Fault>;
    fn launch(&mut self, mode: Mode) -> Result<String, Fault>;
    fn wait(&mut self);
}

struct LocalHandoff<'a> {
    profile: &'a Path,
    child: &'a mut ManagedChild,
    watch: Option<&'a lifecycle::Lease>,
    watched_spawn: Option<String>,
}
impl Handoff for LocalHandoff<'_> {
    fn state(&mut self) -> Result<Option<Box<State>>, Fault> {
        let ep = match Endpoint::client(self.profile) {
            Ok(ep) => ep,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(Fault::EndpointUnknown),
        };
        // A busy Windows pipe is not proof a backend has stopped, and must
        // not leave the guide's software fallback waiting without a deadline.
        #[cfg(windows)]
        let status = ep.try_state();
        #[cfg(not(windows))]
        let status = ep.send(Request::State);
        match status {
            Ok(response) if response.ok => response
                .state
                .map(Box::new)
                .map(Some)
                .ok_or(Fault::EndpointUnknown),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
                Ok(None)
            }
            _ => Err(Fault::EndpointUnknown),
        }
    }
    fn ownership(&mut self, instance: &str) -> ChildState {
        self.child.ownership(self.profile, instance)
    }
    fn retire(&mut self, expected: &SavedMock) -> Result<(), Fault> {
        if self.ownership(&expected.instance) != ChildState::Running {
            return Err(Fault::Unowned);
        }
        let ep = Endpoint::client(self.profile).map_err(|_| Fault::RetireUnconfirmed)?;
        let reply = ep
            .send(Request::QuitMockAt {
                instance: expected.instance.clone(),
                revision: expected.revision,
            })
            .map_err(|_| Fault::RetireUnconfirmed)?;
        if reply.ok && reply.state.as_ref().is_some_and(|s| expected.matches(s)) {
            Ok(())
        } else {
            Err(Fault::RetireUnconfirmed)
        }
    }
    fn launch(&mut self, mode: Mode) -> Result<String, Fault> {
        if let Some(previous) = &mut self.child.0
            && !previous.child.try_wait().is_ok_and(|state| state.is_some())
        {
            return Err(Fault::DuplicatePrevented);
        }
        // Bind ownership from our own spawn, never from the first IPC reply.
        let instance = vk_core::config::random_id().map_err(|_| Fault::SpawnFailed)?;
        let monitor =
            lifecycle::SUPPORTED && mode.demo() && self.watch.is_some_and(lifecycle::Lease::active);
        let child = runtime::launch_managed_mock_at(self.profile, mode.demo(), &instance, monitor)
            .map_err(|_| Fault::SpawnFailed)?;
        self.child.0 = Some(Owned {
            profile: self.profile.to_owned(),
            instance: instance.clone(),
            child,
            observation: None,
        });
        self.watched_spawn = monitor.then(|| instance.clone());
        Ok(instance)
    }
    fn wait(&mut self) {
        thread::sleep(Duration::from_millis(50));
    }
}

fn run(plan: Plan, io: &mut impl Handoff) -> Result<Box<State>, Fault> {
    let previous = match &plan.source {
        Origin::Offline => {
            if io.state()?.is_some() {
                return Err(Fault::Changed);
            }
            None
        }
        Origin::Mock(expected) => {
            if io.ownership(&expected.instance) != ChildState::Running {
                return Err(Fault::Unowned);
            }
            if !io.state()?.as_deref().is_some_and(|s| expected.matches(s)) {
                return Err(Fault::Changed);
            }
            io.retire(expected)?;
            let mut absent = false;
            let deadline = Instant::now() + Duration::from_secs(2);
            for _ in 0..WAIT_TRIES {
                if Instant::now() >= deadline {
                    break;
                }
                match io.state().map_err(|_| Fault::QuitTimeout)? {
                    None if io.ownership(&expected.instance) == ChildState::Exited => {
                        absent = true;
                        break;
                    }
                    Some(s) if s.instance != expected.instance => {
                        return Err(Fault::DuplicatePrevented);
                    }
                    _ => io.wait(),
                }
            }
            if !absent {
                return Err(Fault::QuitTimeout);
            }
            Some(expected)
        }
        Origin::ExternalMock(_) => return Err(Fault::Unowned),
        Origin::Usb | Origin::Unknown => return Err(Fault::EndpointUnknown),
    };
    let launched = io.launch(plan.mode)?;
    let deadline = Instant::now() + Duration::from_secs(2);
    for _ in 0..WAIT_TRIES {
        if Instant::now() >= deadline {
            break;
        }
        let status = io.state().map_err(|_| Fault::StartUnconfirmed)?;
        if let Some(s) = status {
            if s.instance == launched
                && io.ownership(&launched) == ChildState::Running
                && Mode::reported(&s) == Some(plan.mode)
                && s.persisted
                && previous.is_none_or(|p| s.instance != p.instance && s.config == *p.config)
            {
                return Ok(s);
            }
            // Do not touch the unexpected instance, or start another one.
            return Err(Fault::StartUnconfirmed);
        }
        io.wait();
    }
    Err(Fault::StartUnconfirmed)
}

pub(super) fn transition(
    path: &Path,
    plan: Plan,
    child: &mut ManagedChild,
) -> Result<Box<State>, Fault> {
    let watch = plan
        .watch
        .as_ref()
        .filter(|_| lifecycle::SUPPORTED && plan.mode == Mode::Demo)
        .cloned();
    let (result, launched) = {
        let mut io = LocalHandoff {
            profile: path,
            child,
            watch: watch.as_ref(),
            watched_spawn: None,
        };
        let result = run(plan, &mut io);
        (result, io.watched_spawn)
    };
    if let Some(watch) = watch {
        if let Some(instance) = launched {
            child.finish_observation(path, &instance, watch, result.as_deref().ok());
        } else {
            watch.stop(StopReason::UnownedOrUnknownBackend);
        }
    }
    result
}

pub(super) struct Dialog(Page, Intent, bool);
#[derive(Clone, Copy, PartialEq, Eq)]
enum Intent {
    Select,
    Restart,
}
enum Page {
    Choose(Origin),
    Waiting(Mode),
    Done(Mode),
    Failed(Fault),
}

enum Action {
    None,
    Choose(Mode),
    Close,
    Reopen,
    OfflineCanvas,
}

impl App {
    fn software_origin(&self) -> Origin {
        if !self.online {
            return Origin::Offline;
        }
        let Some(s) = self.state.as_ref() else {
            return Origin::Unknown;
        };
        if let Some(mode) = Mode::reported(s) {
            if self.software_owned_instance.as_deref() != Some(s.instance.as_str()) {
                return Origin::ExternalMock(mode);
            }
            return Origin::Mock(SavedMock {
                instance: s.instance.clone(),
                revision: s.revision,
                mode,
                config: Box::new(s.config.clone()),
            });
        }
        if s.demo { Origin::Unknown } else { Origin::Usb }
    }

    fn mode_ready(&self, source: &Origin) -> bool {
        match source {
            Origin::Offline => !self.online,
            Origin::Mock(expected) => {
                self.online
                    && self.software_owned_instance.as_deref() == Some(expected.instance.as_str())
                    && self.state.as_ref().is_some_and(|s| expected.matches(s))
                    && self.draft_base.is_none()
                    && self.awaiting_persistence.is_none()
                    && !self.inflight
            }
            Origin::ExternalMock(_) | Origin::Usb | Origin::Unknown => false,
        }
    }

    /// The first-connection fallback never retires a running daemon. Use the
    /// ordinary guarded software-mode queue and verify its own spawned instance.
    pub(super) fn start_guide_demo(&mut self) -> bool {
        if self.online {
            return self.state.as_ref().is_some_and(|s| s.mock && s.demo);
        }
        if self.software_mode_dialog.is_some() || !matches!(self.close, super::close::Close::Open) {
            return false;
        }
        let mode = Mode::Demo;
        let plan = Plan {
            source: Origin::Offline,
            mode,
            watch: None,
        };
        if self.tx.try_send(Job::SwitchSoftwareMode(plan)).is_err() {
            return false;
        }
        self.software_mode_dialog = Some(Dialog(Page::Waiting(mode), Intent::Select, false));
        true
    }

    pub(super) fn open_software_mode(&mut self) {
        if self.software_mode_dialog.is_none() {
            self.software_mode_dialog = Some(Dialog(
                Page::Choose(self.software_origin()),
                Intent::Select,
                false,
            ));
        }
    }

    pub(super) fn open_software_restart(&mut self) {
        if self.software_mode_dialog.is_none()
            && let source @ Origin::Mock(_) = self.software_origin()
        {
            self.software_mode_dialog = Some(Dialog(Page::Choose(source), Intent::Restart, false));
        }
    }

    pub(super) fn finish_software_mode(&mut self, result: Result<Box<State>, Fault>) {
        if let Some(Dialog(Page::Waiting(mode), intent, _)) = self.software_mode_dialog.as_ref() {
            let (selected, intent) = (*mode, *intent);
            if let Some(watch) = self.demo_observation.as_mut() {
                watch.started(result.is_ok());
            }
            let page = match result {
                Ok(state) => {
                    self.software_owned_instance = Some(state.instance.clone());
                    self.apply_status(*state);
                    Page::Done(selected)
                }
                Err(fault) => Page::Failed(fault),
            };
            self.software_mode_dialog = Some(Dialog(page, intent, false));
        }
    }

    pub(super) fn show_software_mode(&mut self, ctx: &egui::Context, paint: Paint) {
        let Some(mut dialog) = self.software_mode_dialog.take() else {
            return;
        };
        let mut action = Action::None;
        let modal = egui::Modal::new(egui::Id::new("software-mode-selection"))
            .frame(paint.group(13))
            .show(ctx, |ui| {
                ui.set_max_width((ctx.screen_rect().width() - 44.).clamp(1., 450.));
                ui.heading(match dialog.1 {
                    Intent::Select => "软件预览与样例演练",
                    Intent::Restart => "重启模拟后台",
                });
                ui.small("不会启动实体 USB，不更改驱动。离线安全画布也不会打断运行中的后台。");
                ui.separator();
                match (&dialog.0, dialog.1) {
                    (Page::Choose(source), Intent::Restart) => {
                        if let Origin::Mock(expected) = source {
                            let ready = self.mode_ready(source);
                            ui.label(format!(
                                "当前模式：{}。只退出本 Studio 已验证、配置已保存的后台，再以相同模式启动。",
                                expected.mode.name()
                            ));
                            if !ready {
                                ui.label("后台或已保存配置未确认。请等待保存，或取消后重新打开本选项。");
                            }
                            if ui.add_enabled(ready, egui::Button::new(RESTART)).clicked() {
                                action = Action::Choose(expected.mode);
                            }
                        } else {
                            ui.label(UNOWNED_RESTART);
                        }
                    }
                    (Page::Choose(source), Intent::Select) => {
                        let ready = self.mode_ready(source);
                        match source {
                            Origin::Offline => {
                                ui.label("当前未连接；确认后先检查该配置是否已有后台，再启动选定的软件模式。");
                            }
                            Origin::Mock(expected) => {
                                ui.label(format!("当前模式：{}。切换只会正常退出已确认并保存的当前软件后台。", expected.mode.name()));
                            }
                            Origin::ExternalMock(mode) => {
                                ui.label(format!("当前模式：{}。这不是本窗口启动并验证的后台，不会替你退出。请从它自己的托盘正常退出后再切换，或使用离线安全画布。", mode.name()));
                            }
                            Origin::Usb => {
                                ui.label("当前连接实体 USB，本入口不会退出或接管该后台。可先打开离线安全画布。");
                            }
                            Origin::Unknown => {
                                ui.label("后台模式未确认。暂不运行切换，可先打开离线安全画布。");
                            }
                        }
                        if let Some(s) = self.state.as_ref().filter(|_| self.online) {
                            let checks = &s.doctor.levels;
                            if !s.demo && !s.doctor.descriptor_anomaly
                                && [checks.usb, checks.bulk, checks.official].into_iter().all(|c| c == CheckLevel::Ready)
                            {
                                ui.small("最近软件检查项已通过；实体模式仍须在 Windows 上核验实际设备。");
                            } else {
                                ui.small("未确认实体就绪；请在「设备与自检」核对设备、驱动和占用。");
                            }
                        }
                        if matches!(source, Origin::Offline | Origin::Mock(_)) {
                            if !ready {
                                ui.label("后台或已保存配置未确认，暂不能切换。请等待保存或重新打开选项。");
                            }
                            if lifecycle::SUPPORTED
                                && !matches!(source, Origin::Mock(s) if s.mode == Mode::Demo)
                            {
                                ui.add_enabled(
                                    ready,
                                    egui::Checkbox::new(&mut dialog.2, lifecycle::OPT_IN),
                                );
                            }
                            ui.horizontal_wrapped(|ui| {
                                for (mode, text) in [(Mode::Local, LOCAL), (Mode::Demo, DEMO)] {
                                    let already = matches!(source, Origin::Mock(s) if s.mode == mode);
                                    if ui.add_enabled(ready && !already, egui::Button::new(text)).clicked() {
                                        action = Action::Choose(mode);
                                    }
                                }
                            });
                        }
                    }
                    (Page::Waiting(mode), _) => {
                        ui.label(format!("正在等待后台确认「{}」…", mode.name()));
                    }
                    (Page::Done(mode), intent) => {
                        let done = match intent {
                            Intent::Select => "已确认后台处于",
                            Intent::Restart => "已重启并确认后台处于",
                        };
                        ui.label(format!("{done}「{}」。", mode.name()));
                    }
                    (Page::Failed(fault), _) => {
                        ui.label(fault.message());
                        if ui.button("重新查看模式选项").clicked() {
                            action = Action::Reopen;
                        }
                    }
                }
                if !matches!(dialog.0, Page::Waiting(_)) {
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(FALLBACK).clicked() {
                            action = Action::OfflineCanvas;
                        }
                        let close = if matches!(dialog.0, Page::Choose(_)) { CANCEL } else { "关闭" };
                        if ui.button(close).clicked() {
                            action = Action::Close;
                        }
                    });
                }
            });
        match action {
            Action::Choose(mode) => {
                if ctx.input(|input| input.viewport().close_requested())
                    || !matches!(self.close, super::close::Close::Open)
                {
                    return;
                }
                if let Page::Choose(source) = dialog.0 {
                    if !self.mode_ready(&source) {
                        dialog.0 = Page::Failed(Fault::Changed);
                    } else {
                        self.stop_demo_observation(StopReason::UserQuit);
                        let watch = (lifecycle::SUPPORTED
                            && mode == Mode::Demo
                            && dialog.1 == Intent::Select
                            && dialog.2)
                            .then(lifecycle::Lease::default);
                        let plan = Plan {
                            source,
                            mode,
                            watch: watch.clone(),
                        };
                        if self.tx.try_send(Job::SwitchSoftwareMode(plan)).is_ok() {
                            self.demo_observation = watch.map(lifecycle::Panel::new);
                            dialog.0 = Page::Waiting(mode);
                        } else {
                            dialog.0 = Page::Failed(Fault::QueueBusy);
                        }
                    }
                }
            }
            Action::Close => return,
            Action::OfflineCanvas => {
                self.view = View::Device;
                self.safe_canvas.open(ctx);
                return;
            }
            Action::Reopen => {
                dialog = Dialog(Page::Choose(self.software_origin()), Intent::Select, false);
            }
            Action::None if !matches!(dialog.0, Page::Waiting(_)) && modal.should_close() => return,
            Action::None => {}
        }
        self.software_mode_dialog = Some(dialog);
    }
}

#[cfg(test)]
mod tests;
