//! Only read-only Task Scheduler queries run in disposable threads. The
//! daemon owns each writer until it finishes or is cancelled at shutdown.
#[derive(Default)]
pub struct Startup {
    pub state: Option<bool>,
    pub error: Option<&'static str>,
    #[cfg(any(windows, test))]
    pending: Option<Job>,
}

#[cfg(any(windows, test))]
use std::{
    io,
    process::{Child, Command},
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

#[cfg(any(windows, test))]
pub trait Scheduler: Send + Sync + 'static {
    fn read(&self) -> Result<bool, &'static str>;
    fn command(&self, enable: bool) -> Result<Command, &'static str>;
}

#[cfg(any(windows, test))]
enum Phase {
    Read(mpsc::Receiver<Result<bool, &'static str>>),
    Write(Child),
    Verify(mpsc::Receiver<Result<bool, &'static str>>),
}

#[cfg(any(windows, test))]
struct Job {
    task: Arc<dyn Scheduler>,
    deadline: Instant,
    change: Option<bool>,
    phase: Phase,
}

#[cfg(any(windows, test))]
impl Drop for Job {
    fn drop(&mut self) {
        if let Phase::Write(child) = &mut self.phase {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(any(windows, test))]
fn query(task: Arc<dyn Scheduler>) -> io::Result<mpsc::Receiver<Result<bool, &'static str>>> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("vk-login-check".into())
        .spawn(move || {
            let _ = tx.send(task.read());
        })?;
    Ok(rx)
}

#[cfg(any(windows, test))]
impl Job {
    fn advance(&mut self, expired: bool) -> Result<Option<bool>, &'static str> {
        match &mut self.phase {
            Phase::Write(child) => {
                if expired {
                    return Err("timeout");
                }
                let Some(status) = child.try_wait().map_err(|_| "write_failed")? else {
                    return Ok(None);
                };
                if !status.success() {
                    return Err("write_failed");
                }
                self.phase = Phase::Verify(query(self.task.clone()).map_err(|_| "verify_failed")?);
            }
            Phase::Read(rx) | Phase::Verify(rx) => {
                let result = match rx.try_recv() {
                    Err(mpsc::TryRecvError::Empty) => return Ok(None),
                    Err(mpsc::TryRecvError::Disconnected) => return Err("unavailable"),
                    Ok(value) => value,
                };
                if expired {
                    return Err("timeout");
                }
                let current = result?;
                let Some(enable) = self.change else {
                    return Ok(Some(current));
                };
                if matches!(self.phase, Phase::Verify(_)) {
                    return if current == enable {
                        Ok(Some(current))
                    } else {
                        Err("verify_failed")
                    };
                }
                if current == enable {
                    return Err("changed");
                }
                let mut cmd = self.task.command(enable)?;
                if Instant::now() >= self.deadline {
                    return Err("timeout");
                }
                self.phase = Phase::Write(cmd.spawn().map_err(|_| "write_failed")?);
            }
        }
        Ok(None)
    }
}

#[cfg(any(windows, test))]
impl Startup {
    pub fn begin(&mut self, task: impl Scheduler, change: Option<bool>) -> io::Result<()> {
        if self.busy() {
            return Err(io::Error::other("登录自启操作尚未结束，请稍后再试"));
        }
        self.state = None;
        self.error = None;
        let task = Arc::new(task);
        let phase =
            Phase::Read(query(task.clone()).inspect_err(|_| self.error = Some("unavailable"))?);
        self.pending = Some(Job {
            task,
            change,
            phase,
            deadline: Instant::now() + Duration::from_secs(5),
        });
        Ok(())
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn cancel(&mut self) {
        // Discard any pending read result. Dropping a writer also kills/reaps it.
        self.pending = None;
    }

    pub fn poll(&mut self, now: Instant) {
        let Some(job) = &mut self.pending else { return };
        if now >= job.deadline {
            self.error = Some("timeout")
        }
        match job.advance(self.error.is_some()) {
            Ok(None) => return,
            Ok(Some(value)) => self.state = Some(value),
            Err(reason) => self.error = Some(reason),
        }
        self.cancel();
    }
}

// Use the exact action registered by this app. An equivalent but externally
// edited command is intentionally left for the Windows task manager.
#[cfg(any(windows, test))]
pub fn owns_action(exe: &str, args: &str, actual_exe: &str, actual_args: &str) -> bool {
    let actual_exe = actual_exe
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(actual_exe);
    actual_exe.eq_ignore_ascii_case(exe) && args == actual_args
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Fake {
        ready: Arc<AtomicBool>,
        read: Result<bool, &'static str>,
        wrote: Arc<AtomicBool>,
        slow: bool,
    }
    impl Scheduler for Fake {
        fn read(&self) -> Result<bool, &'static str> {
            while !self.ready.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(1));
            }
            if self.wrote.load(Ordering::SeqCst) {
                Ok(true)
            } else {
                self.read
            }
        }
        fn command(&self, enable: bool) -> Result<Command, &'static str> {
            assert!(enable);
            self.wrote.store(true, Ordering::SeqCst);
            let mut command = Command::new(if self.slow { "sleep" } else { "true" });
            if self.slow {
                command.arg("10");
            }
            Ok(command)
        }
    }
    fn fake(value: Result<bool, &'static str>) -> Fake {
        Fake {
            ready: Arc::new(AtomicBool::new(true)),
            read: value,
            wrote: Arc::new(AtomicBool::new(false)),
            slow: false,
        }
    }
    fn finish(job: &mut Startup) {
        let end = Instant::now() + Duration::from_secs(2);
        while job.busy() && Instant::now() < end {
            job.poll(Instant::now());
            thread::sleep(Duration::from_millis(1));
        }
        assert!(!job.busy());
    }

    #[test]
    fn replacing_a_task_or_its_mode_invalidates_the_confirmed_action() {
        let exe = r"C:\App\vk-daemon.exe";
        let args = r#"serve --config "C:\a.toml" --usb"#;
        assert!(owns_action(exe, args, exe, args));
        assert!(!owns_action(exe, args, r"C:\Other\vk-daemon.exe", args));
        assert!(!owns_action(
            exe,
            args,
            exe,
            r#"serve --config "C:\b.toml" --usb"#
        ));
        assert!(!owns_action(
            exe,
            args,
            exe,
            r#"serve --config "C:\a.toml""#
        ));
    }

    #[test]
    fn read_failure_conflict_and_replaced_task_never_authorize_a_write() {
        for result in [Err("access"), Err("disabled"), Err("foreign"), Ok(true)] {
            let mut job = Startup::default();
            let task = fake(result);
            let wrote = task.wrote.clone();
            job.begin(task, Some(true)).unwrap();
            finish(&mut job);
            assert!(job.state.is_none());
            assert_eq!(job.error, Some(result.err().unwrap_or("changed")));
            assert!(!wrote.load(Ordering::SeqCst));
        }
    }

    #[test]
    fn quit_or_timeout_during_lookup_discards_a_late_result() {
        for stop in [false, true] {
            let mut job = Startup::default();
            let task = fake(Ok(false));
            let ready = task.ready.clone();
            let wrote = task.wrote.clone();
            ready.store(false, Ordering::SeqCst);
            job.begin(task, Some(true)).unwrap();
            assert!(job.begin(fake(Ok(false)), None).is_err());
            if stop {
                job.cancel();
            } else {
                job.poll(Instant::now() + Duration::from_secs(6));
                assert_eq!(job.error, Some("timeout"));
            }
            ready.store(true, Ordering::SeqCst);
            finish(&mut job);
            assert!(job.state.is_none());
            assert!(!wrote.load(Ordering::SeqCst));
        }
    }

    #[cfg(unix)]
    #[test]
    fn mock_writer_is_rechecked_and_shutdown_reaps_an_active_child() {
        let mut job = Startup::default();
        job.begin(fake(Ok(false)), Some(true)).unwrap();
        finish(&mut job);
        assert_eq!(job.state, Some(true));
        let mut slow = fake(Ok(false));
        slow.slow = true;
        job.begin(slow, Some(true)).unwrap();
        let end = Instant::now() + Duration::from_secs(2);
        let pid = loop {
            job.poll(Instant::now());
            if let Some(Job {
                phase: Phase::Write(child),
                ..
            }) = &job.pending
            {
                break child.id();
            }
            assert!(Instant::now() < end);
            thread::sleep(Duration::from_millis(1));
        };
        job.cancel();
        assert!(!job.busy());
        #[cfg(target_os = "linux")]
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    }
}
