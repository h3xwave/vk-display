//! Observe only a newly confirmed, explicitly selected demo child. Never
//! request a restart here; there is not yet an installer maintenance signal.

use eframe::egui;
use std::{
    io::Read,
    process::{Child, ChildStdout, ExitStatus},
    sync::{Arc, Mutex},
    time::Instant,
};
use vk_core::managed_exit::{PANIC_CODE, RECEIPT_SIZE, panic_receipt};
use vk_studio::daemon_supervision::{
    ChildGeneration, Exit, Ownership, Status, StopReason, Supervisor,
};

pub(in crate::ui) const SUPPORTED: bool = cfg!(any(target_os = "linux", windows));
pub(in crate::ui) const OPT_IN: &str = "监测本次样例演练后台退出（不自动重启）";
const STOP: &str = "停止监测（维护前也可使用）";

#[derive(Clone, Copy, Default)]
enum Tracking {
    #[default]
    Pending,
    Enrolled,
    Stopped(StopReason),
}

#[derive(Clone, Default)]
pub(in crate::ui) struct Lease(Arc<Mutex<Tracking>>);

impl Lease {
    fn stopped(&self) -> Option<StopReason> {
        match self.0.lock().as_deref() {
            Ok(Tracking::Stopped(reason)) => Some(*reason),
            Ok(_) => None,
            Err(_) => Some(StopReason::UnknownExit),
        }
    }

    pub(in crate::ui) fn active(&self) -> bool {
        self.stopped().is_none()
    }

    fn enrolled(&self) -> bool {
        matches!(self.0.lock().as_deref(), Ok(Tracking::Enrolled))
    }

    fn enroll(&self) -> bool {
        if let Ok(mut state) = self.0.lock()
            && matches!(*state, Tracking::Pending)
        {
            *state = Tracking::Enrolled;
            true
        } else {
            false
        }
    }

    pub(super) fn stop(&self, reason: StopReason) {
        if let Ok(mut state) = self.0.lock()
            && !matches!(*state, Tracking::Stopped(_))
        {
            *state = Tracking::Stopped(reason);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Conclusion {
    ReportedPanic,
    NormalExit,
    UnknownExit,
}

pub(in crate::ui) struct Report {
    lease: Lease,
    conclusion: Conclusion,
}

enum Stage {
    Starting,
    Watching,
    StartUnconfirmed,
    Exited(Conclusion),
}

pub(in crate::ui) struct Panel {
    lease: Lease,
    stage: Stage,
}

impl Panel {
    pub(in crate::ui) fn new(lease: Lease) -> Self {
        Self {
            lease,
            stage: Stage::Starting,
        }
    }

    pub(in crate::ui) fn started(&mut self, confirmed: bool) {
        if matches!(self.stage, Stage::Starting) {
            self.stage = if confirmed && self.lease.enrolled() {
                Stage::Watching
            } else {
                Stage::StartUnconfirmed
            };
        }
    }

    pub(in crate::ui) fn complete(&mut self, report: Report) {
        if self.lease.enrolled() && Arc::ptr_eq(&self.lease.0, &report.lease.0) {
            self.stage = Stage::Exited(report.conclusion);
        }
    }

    pub(in crate::ui) fn stop(&self, reason: StopReason) {
        self.lease.stop(reason);
    }

    pub(in crate::ui) fn show(&self, ui: &mut egui::Ui) -> bool {
        let label = match self.stage {
            Stage::Starting => "正等待确认本次样例后台。",
            Stage::Watching => "正在监测本 Studio 本次启动的样例后台；不会自动重启。",
            Stage::StartUnconfirmed => "未能确认并开启本次样例后台退出监测。",
            Stage::Exited(Conclusion::ReportedPanic) => "本次样例后台报告异常退出；未自动重启。",
            Stage::Exited(Conclusion::NormalExit) => "本次样例后台正常退出；未自动重启。",
            Stage::Exited(Conclusion::UnknownExit) => {
                "无法确认本次样例后台的退出状态或原因；未自动重启。"
            }
        };
        ui.small(label);
        let label = match self.stage {
            Stage::Starting | Stage::Watching => STOP,
            _ => "清除演练退出提示",
        };
        ui.button(label).clicked()
    }
}

pub(super) struct Observation {
    lease: Lease,
    policy: Supervisor,
    generation: ChildGeneration,
}

impl Observation {
    pub(super) fn new(lease: Lease) -> Option<Self> {
        let mut policy = Supervisor::default();
        let generation =
            policy.enroll_manual(SUPPORTED && lease.active(), Ownership::RetainedStudioChild)?;
        if !lease.enroll() {
            return None;
        }
        Some(Self {
            lease,
            policy,
            generation,
        })
    }

    /// None means no event, true means the inactive observation can be
    /// discarded. Never attempt a recovery ticket in this evidence stage.
    pub(super) fn poll(
        &mut self,
        child: &mut Child,
        instance: &str,
        profile_matches: bool,
    ) -> (Option<Report>, bool) {
        if let Some(reason) = self.lease.stopped() {
            self.policy.stop(reason);
            return (None, true);
        }
        if !profile_matches {
            self.policy.stop(StopReason::UnownedOrUnknownBackend);
            return (None, true);
        }
        let code = match child.try_wait() {
            Ok(None) => return (None, false),
            Ok(Some(status)) => Some(status),
            Err(_) => None,
        };
        let conclusion = code.map_or(Conclusion::UnknownExit, |status| {
            conclude(status, instance, child.stdout.as_mut())
        });
        if let Some(reason) = self.lease.stopped() {
            self.policy.stop(reason);
            return (None, true);
        }
        self.record_exit(conclusion, Instant::now());
        // Keep the policy's conservative verdict, but never use its Backoff
        // as a scheduling trigger. Installer-wide maintenance isn't wired.
        let conclusion = match self.policy.status() {
            Status::Backoff { .. } => Conclusion::ReportedPanic,
            Status::Stopped(StopReason::NormalExit) => Conclusion::NormalExit,
            _ => Conclusion::UnknownExit,
        };
        (
            Some(Report {
                lease: self.lease.clone(),
                conclusion,
            }),
            true,
        )
    }

    fn record_exit(&mut self, conclusion: Conclusion, now: Instant) {
        let event = match conclusion {
            Conclusion::ReportedPanic => Exit::ConfirmedUnexpected,
            Conclusion::NormalExit => Exit::Expected(StopReason::NormalExit),
            Conclusion::UnknownExit => Exit::Unknown,
        };
        self.policy.child_exited(self.generation, event, now);
    }
}

fn conclude(status: ExitStatus, instance: &str, pipe: Option<&mut ChildStdout>) -> Conclusion {
    classify_exit(status.success(), status.code(), instance, || {
        let pipe = pipe?;
        // A descendant could still hold a copy of the write handle.
        // Never block or parse a stream of logs to find a receipt.
        let mut received = [0; RECEIPT_SIZE];
        (available_bytes(pipe) == Some(RECEIPT_SIZE) && pipe.read_exact(&mut received).is_ok())
            .then_some(received)
    })
}

fn classify_exit(
    success: bool,
    code: Option<i32>,
    instance: &str,
    read_receipt: impl FnOnce() -> Option<[u8; RECEIPT_SIZE]>,
) -> Conclusion {
    if success {
        return Conclusion::NormalExit;
    }
    let proved = code == Some(i32::from(PANIC_CODE))
        && panic_receipt(instance).is_some_and(|expected| read_receipt() == Some(expected));
    if proved {
        Conclusion::ReportedPanic
    } else {
        Conclusion::UnknownExit
    }
}

#[cfg(target_os = "linux")]
fn available_bytes(pipe: &ChildStdout) -> Option<usize> {
    use std::os::fd::AsRawFd;

    let mut count: libc::c_int = 0;
    // SAFETY: ChildStdout owns the live descriptor, and FIONREAD writes
    // exactly one int to the valid, writable stack pointer.
    let rc = unsafe { libc::ioctl(pipe.as_raw_fd(), libc::FIONREAD, &mut count) };
    (rc == 0).then(|| usize::try_from(count).ok()).flatten()
}

#[cfg(windows)]
fn available_bytes(pipe: &ChildStdout) -> Option<usize> {
    use std::{os::windows::io::AsRawHandle, ptr::null_mut};
    use windows_sys::Win32::System::Pipes::PeekNamedPipe;

    let mut count = 0;
    // SAFETY: this is the retained read handle opened in overlapped mode by
    // Rust's Windows Stdio::piped. No buffer is read or closed, this worker
    // is its only reader, and count is a valid writable DWORD.
    let ok = unsafe {
        PeekNamedPipe(
            pipe.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            &mut count,
            null_mut(),
        )
    };
    (ok != 0).then_some(count as usize)
}

#[cfg(not(any(target_os = "linux", windows)))]
fn available_bytes(_pipe: &ChildStdout) -> Option<usize> {
    // Studio's ordinary modes also build on other Unix targets. Never try
    // to read a possibly blocking pipe or claim a positive receipt there.
    None
}

#[cfg(test)]
mod tests;

// Exercise the recovery bridge without adding any live launch call site.
#[cfg(all(test, any(target_os = "linux", windows)))]
mod synthetic_recovery;
