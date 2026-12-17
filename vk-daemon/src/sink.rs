#[cfg(any(windows, test))]
pub(crate) mod usb_gate;
pub(crate) mod usb_submissions;
use std::{
    io,
    sync::{Arc, Mutex, mpsc},
    thread::JoinHandle,
    time::Instant,
};
use vk_core::usb_onboarding::Target;
use vk_core::{
    RGBA_BYTES,
    ipc::{ConnectionEvidence, Doctor, FrameStageTime},
};
#[cfg(any(windows, test))]
use {std::time::Duration, vk_core::recovery::KEEPALIVE};
#[derive(Clone, Debug)]
pub struct Health {
    pub desc: String,
    pub doctor: Doctor,
    pub count: u64,
    pub(crate) usb_submissions: usb_submissions::UsbSubmissions,
    pub last_encode: Option<FrameStageTime>,
    pub fault: Option<&'static str>,
    pub cooldown_until: Option<Instant>,
    official_process_observed: bool,
}
impl Default for Health {
    fn default() -> Self {
        Self {
            desc: "模拟屏（不会发送 USB）".into(),
            doctor: Doctor {
                usb: "模拟模式，未读真实设备".into(),
                bulk: "模拟模式".into(),
                official: "模拟模式".into(),
                descriptor: "未检查".into(),
                ..Doctor::default()
            },
            count: 0,
            usb_submissions: Default::default(),
            last_encode: None,
            fault: None,
            cooldown_until: None,
            official_process_observed: false,
        }
    }
}

impl Health {
    pub(crate) fn simulated(count: u64) -> Self {
        Self {
            count,
            ..Self::default()
        }
    }

    pub(crate) fn status_snapshot(&self) -> Self {
        let mut h = self.clone();
        if h.fault == Some("blocked") {
            if h.official_process_observed {
                h.doctor.connection_evidence = Some(ConnectionEvidence::OfficialProcessObserved);
            } else if h.doctor.connection_evidence
                == Some(ConnectionEvidence::OfficialProcessObserved)
            {
                // A more recent guard could not check; don't promote an old
                // positive result into a claim about the current blocker.
                h.doctor.connection_evidence = None;
            }
        }
        h
    }
}

#[cfg(any(windows, test))]
impl Health {
    pub(crate) fn guard_blocked(&mut self, desc: String, process_observed: bool) {
        self.fault = Some("blocked");
        self.desc = desc;
        self.official_process_observed = process_observed;
    }

    pub fn set_cooldown(&mut self, deadline: Instant, desc: String) {
        self.desc = desc;
        self.fault = Some("cooldown");
        self.cooldown_until = Some(deadline);
    }

    // Only called when the worker owns the lock, no panel is open, and the
    // external guard permits a connection. The gate remains the source of truth.
    pub fn waiting(&mut self, paused: bool, now: Instant, gate: &vk_core::recovery::ReconnectGate) {
        let remaining = gate.remaining(now);
        if paused {
            self.fault = None;
            self.cooldown_until = None;
            if self.desc != "已暂停，恢复后将安全重连" {
                self.desc = "已暂停，恢复后将安全重连".into();
            }
        } else if remaining.is_zero() {
            self.cooldown_until = None;
            self.fault = None;
            self.desc = "正在连接设备".into();
        } else if self.fault != Some("cooldown") {
            self.set_cooldown(now + remaining, "正在等待安全重连".into());
        }
    }

    pub fn claim<T>(&mut self, result: io::Result<T>) -> Option<T> {
        match result {
            Ok(handle) => {
                self.fault = None;
                self.desc = "已取得设备使用权，正在检查设备".into();
                Some(handle)
            }
            Err(e) => {
                let busy = e.kind() == io::ErrorKind::AlreadyExists;
                self.fault = Some(if busy { "busy" } else { "unavailable" });
                self.desc = if busy {
                    "设备被另一实例占用，退出该实例后请点“安全重连”".into()
                } else {
                    format!("无法取得设备使用权，请检查后安全重连：{e}")
                };
                None
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownStatus {
    ClearDisabled,
    Simulated,
    #[cfg(windows)]
    Written,
    #[cfg(windows)]
    SkippedUnsafe,
    #[cfg(windows)]
    NoDevice,
    #[cfg(windows)]
    WriteError,
    #[cfg(windows)]
    Unconfirmed,
}
#[derive(Default)]
pub struct Reqs {
    pub pause: bool,
    pub reconnect: bool,
    #[cfg(windows)]
    pub wake: bool,
    pub probe: bool,
    #[cfg(windows)]
    pub quit: bool,
    pub black: bool,
    pub automatic_blank: bool,
    #[cfg(windows)]
    pub clear_on_exit: bool,
    #[cfg(windows)]
    pub shutdown_reply: Option<mpsc::SyncSender<ShutdownStatus>>,
}
#[cfg(any(windows, test))]
impl Reqs {
    pub fn take_pending(&mut self) -> Self {
        // Reconnect, probe and shutdown are edges; output masks are levels.
        let retained = Self {
            pause: self.pause,
            black: self.black,
            automatic_blank: self.automatic_blank,
            ..Self::default()
        };
        std::mem::replace(self, retained)
    }

    pub fn blackout(&self) -> bool {
        self.black || self.automatic_blank
    }

    /// A clean resend reuses the complete last wire frame. Blackout has its
    /// own pre-encoded frame and must never overwrite the regular image.
    pub fn wire_frame<'a>(
        &self,
        refresh: bool,
        rgba: &[u8],
        wire: &'a mut [u8],
        black: &'a [u8],
    ) -> Result<(&'a [u8], Option<u64>), &'static str> {
        if self.blackout() {
            return Ok((black, None));
        }
        let elapsed_us = if refresh {
            let started = Instant::now();
            vk_core::encode(rgba, wire, vk_core::Rotation::Cw90)?;
            Some(started.elapsed().as_micros() as u64)
        } else {
            None
        };
        Ok((wire, elapsed_us))
    }

    pub(crate) fn ordinary_usb_generation(
        &self,
        frame_generation: Option<u64>,
        transfer_completed: bool,
    ) -> Option<u64> {
        if !transfer_completed || self.pause || self.blackout() {
            None
        } else {
            frame_generation
        }
    }

    pub fn should_send(&self, has_frame: bool, dirty: bool, resend_due: bool) -> bool {
        if self.automatic_blank {
            dirty
        } else if self.black {
            dirty || (!self.pause && resend_due)
        } else {
            has_frame && !self.pause && (dirty || resend_due)
        }
    }
}
/// HID keepalives start only after the first complete frame on a connection.
/// Bulk writes do not count as keepalives, even under continuous animation.
#[cfg(any(windows, test))]
#[derive(Default)]
pub struct Keepalive {
    due: Option<Instant>,
}

#[cfg(any(windows, test))]
impl Keepalive {
    pub fn frame_sent(&mut self, now: Instant) {
        self.due.get_or_insert(now + KEEPALIVE);
    }

    pub fn poll(
        &mut self,
        clock: impl Fn() -> Instant,
        send: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        if self.due.is_some_and(|due| clock() >= due) {
            send()?;
            // Rebase after the completed transfer, never catch up in bursts.
            self.due = Some(clock() + KEEPALIVE);
        }
        Ok(())
    }

    pub fn limit_wait(&self, now: Instant, maximum: Duration) -> Duration {
        self.due.map_or(maximum, |due| {
            maximum.min(due.saturating_duration_since(now))
        })
    }
}

pub struct Mail {
    pub requests: Reqs,
    /// Last opened USB generation, stamped when a fresh frame enters the mailbox.
    pub usb_generation: Option<u64>,
    /// Frame number, pixels, and optionally the originating normal USB generation.
    pub next: Option<(u64, Vec<u8>, Option<u64>)>,
    pub spare: Vec<u8>,
}
pub struct Sink {
    pub health: Arc<Mutex<Health>>,
    pub mail: Arc<Mutex<Mail>>,
    signal: Option<mpsc::SyncSender<()>>,
    worker: Option<JoinHandle<()>>,
    pub hard: bool,
}
impl Sink {
    pub fn new(hard: bool) -> io::Result<Self> {
        Self::start(hard, None)
    }

    pub fn new_usb_confirmed(target: Target, valid_until: Instant) -> io::Result<Self> {
        Self::start(true, Some((target, valid_until)))
    }

    fn start(hard: bool, confirmed: Option<(Target, Instant)>) -> io::Result<Self> {
        #[cfg(not(windows))]
        if confirmed.is_some() {
            return Err(io::Error::other(
                vk_core::usb_onboarding::Blocker::Unsupported,
            ));
        }

        #[cfg(not(windows))]
        if hard {
            return Err(io::Error::other(
                "USB 推送仅支持 Windows；Linux 可运行模拟屏",
            ));
        }
        let health = Arc::new(Mutex::new(Health::default()));
        let mail = Arc::new(Mutex::new(Mail {
            requests: Reqs::default(),
            next: None,
            usb_generation: None,
            spare: vec![0; RGBA_BYTES],
        }));
        #[cfg(windows)]
        if hard {
            health.lock().unwrap().desc = "等待初始化设备".into();
            let (tx, rx) = mpsc::sync_channel(1);
            let h = health.clone();
            let m = mail.clone();
            let (started, ready) = mpsc::sync_channel(1);
            let worker = std::thread::Builder::new()
                .name("vk-device".into())
                .spawn(move || crate::windows_usb::production(m, h, rx, started, confirmed))?;
            ready
                .recv()
                .map_err(|_| io::Error::other("设备线程启动失败"))??;
            return Ok(Self {
                health,
                mail,
                signal: Some(tx),
                worker: Some(worker),
                hard,
            });
        }
        Ok(Self {
            health,
            mail,
            signal: None,
            worker: None,
            hard,
        })
    }
    fn notify(&self) -> io::Result<()> {
        // A full queue already has a wakeup for this shared mailbox.
        if let Some(s) = &self.signal
            && let Err(mpsc::TrySendError::Disconnected(())) = s.try_send(())
        {
            let mut h = self.health.lock().unwrap();
            h.usb_submissions.disconnect();
            h.fault = Some("worker_stopped");
            h.cooldown_until = None;
            h.desc = "设备线程已停止，请重启后台".into();
            return Err(io::Error::other(h.desc.clone()));
        }
        Ok(())
    }
    /// Apply restrictions immediately. Keep the last mask in place until
    /// the renderer supplies visible pixels, even across a reconnect/resend.
    pub fn set_masks(&self, pause: bool, black: bool, automatic_blank: bool) -> io::Result<()> {
        self.control(|q| {
            if pause || black || automatic_blank {
                q.pause = pause;
                q.black = black;
                q.automatic_blank = automatic_blank;
            }
        })
    }

    pub fn latest(&self, number: u64, rgba: &[u8], blackout: bool, freshly_rendered: bool) {
        // The worker has pre-encoded black. Preview black must never
        // replace the normal image cache or lift an output mask.
        if !blackout {
            let _ = self.resume_with_frame(number, rgba, freshly_rendered); // Failure is shown in device health.
        } else if !self.hard {
            self.health.lock().unwrap().count += 1;
        }
    }

    pub fn resume_with_frame(
        &self,
        number: u64,
        rgba: &[u8],
        freshly_rendered: bool,
    ) -> io::Result<()> {
        let mut q = self.mail.lock().unwrap();
        // A visible frame and the release of the last mask form one mailbox
        // transaction. The worker can never observe unmasked, stale RGB.
        q.requests.pause = false;
        q.requests.black = false;
        q.requests.automatic_blank = false;
        if !self.hard {
            drop(q);
            self.health.lock().unwrap().count += 1;
            return Ok(());
        }
        let mut v = q
            .next
            .take()
            .map(|(_, pixels, _)| pixels)
            .unwrap_or_else(|| std::mem::take(&mut q.spare));
        if v.len() != RGBA_BYTES {
            v.resize(RGBA_BYTES, 0);
        }
        v.copy_from_slice(rgba);
        let generation = if freshly_rendered {
            q.usb_generation
        } else {
            None
        };
        q.next = Some((number, v, generation));
        drop(q);
        self.notify()
    }
    pub fn control(&self, f: impl FnOnce(&mut Reqs)) -> io::Result<()> {
        f(&mut self.mail.lock().unwrap().requests);
        self.notify()
    }
    pub fn shutdown(&mut self, clear: bool) -> ShutdownStatus {
        #[cfg(windows)]
        if let Some(worker) = self.worker.take() {
            let (answer, reply) = mpsc::sync_channel(1);
            if self
                .control(|q| {
                    q.quit = true;
                    q.clear_on_exit = clear;
                    q.shutdown_reply = Some(answer);
                })
                .is_err()
            {
                return ShutdownStatus::Unconfirmed;
            }
            let status = reply
                .recv_timeout(std::time::Duration::from_millis(800))
                .unwrap_or(ShutdownStatus::Unconfirmed);
            if worker.is_finished() {
                let _ = worker.join();
            }
            return status;
        }
        #[cfg(not(windows))]
        let _ = self.worker.take();
        if clear {
            ShutdownStatus::Simulated
        } else {
            ShutdownStatus::ClearDisabled
        }
    }
}
#[cfg(test)]
mod shutdown_tests {
    use super::*;
    #[test]
    fn output_worker_coalesces_only_live_notifications() {
        let mut s = Sink::new(false).unwrap();
        let (tx, rx) = mpsc::sync_channel(1);
        s.signal = Some(tx);
        s.control(|q| q.pause = true).unwrap();
        s.control(|q| q.reconnect = true).unwrap();
        assert!(s.mail.lock().unwrap().requests.reconnect);
        drop(rx);
        assert!(s.control(|q| q.reconnect = true).is_err());
        assert_eq!(s.health.lock().unwrap().fault, Some("worker_stopped"));
    }

    #[test]
    fn pauses_and_guard_recovery_never_leave_a_phantom_countdown() {
        let mut h = Health::default();
        let mut gate = vk_core::recovery::ReconnectGate::default();
        let now = Instant::now();
        let end = gate.lost(now);
        h.set_cooldown(end, "冷却".into());
        h.waiting(true, now, &gate);
        assert!(h.desc.contains("恢复"));
        assert_eq!((h.fault, h.cooldown_until), (None, None));
        h.waiting(false, now, &gate);
        assert_eq!((h.fault, h.cooldown_until), (Some("cooldown"), Some(end)));
        h.fault = Some("blocked");
        h.waiting(true, end, &gate);
        assert_eq!((h.fault, h.cooldown_until), (None, None));
        h.waiting(false, end, &gate);
        assert_eq!(h.desc, "正在连接设备");
    }

    #[test]
    fn ownership_reports_busy_until_a_successful_retry() {
        let mut health = Health::default();
        assert_eq!(
            health.claim::<u8>(Err(io::ErrorKind::AlreadyExists.into())),
            None
        );
        assert_eq!(health.fault, Some("busy"));
        assert!(health.desc.contains("安全重连"));
        assert_eq!(health.claim(Ok(42)), Some(42));
        assert_eq!(health.fault, None);
        let deadline = Instant::now() + vk_core::recovery::COOLDOWN;
        health.set_cooldown(deadline, "安全重连".into());
        assert_eq!(health.cooldown_until, Some(deadline));
    }

    #[test]
    fn reconnect_consumes_the_request_but_never_clears_black_or_pause() {
        for pause in [false, true] {
            for black in [false, true] {
                let mut mail = Reqs {
                    pause,
                    black,
                    reconnect: true,
                    ..Default::default()
                };
                assert!(mail.take_pending().reconnect);
                let first = mail.take_pending();
                assert_eq!(
                    (first.pause, first.black, first.reconnect),
                    (pause, black, false)
                );
                assert_eq!(first.should_send(true, true, false), black || !pause);
                assert_eq!(first.should_send(false, true, false), black);
                assert!(!first.should_send(true, false, false));
                assert_eq!(first.should_send(true, false, true), !pause);
            }
        }
    }

    #[test]
    fn session_lock_sends_one_black_frame_and_preserves_the_manual_policy_on_unlock() {
        let normal = vec![255; RGBA_BYTES];
        let mut wire = vec![0; vk_core::FRAME_BYTES];
        let mut black_wire = wire.clone();
        vk_core::encode(
            &vec![0; RGBA_BYTES],
            &mut black_wire,
            vk_core::Rotation::Cw90,
        )
        .unwrap();
        for (pause, black) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut req = Reqs {
                pause,
                black,
                automatic_blank: true,
                ..Reqs::default()
            };
            let locked = req.take_pending();
            assert!(locked.blackout());
            assert!(locked.should_send(true, true, false));
            assert!(
                !locked.should_send(true, false, true),
                "no black payload resends"
            );
            let (packet, timing) = locked
                .wire_frame(true, &normal, &mut wire, &black_wire)
                .unwrap();
            assert_eq!(packet, black_wire);
            assert_eq!(timing, None);
            assert_eq!(
                (req.pause, req.black, req.automatic_blank),
                (pause, black, true)
            );

            req.automatic_blank = false;
            let manual = req.take_pending();
            assert_eq!(manual.blackout(), black);
            assert_eq!(manual.should_send(true, true, true), black || !pause);
            if !pause && !black {
                let (packet, timing) = manual
                    .wire_frame(true, &normal, &mut wire, &black_wire)
                    .unwrap();
                assert_ne!(packet, black_wire);
                assert!(timing.is_some());
            }
        }
    }

    #[test]
    fn static_resends_skip_encoding_until_a_new_frame_or_reconnect() {
        use vk_core::{FRAME_BYTES, Rotation, encode};
        let mut q = Reqs::default();
        let mut rgba = vec![255; RGBA_BYTES];
        let mut wire = vec![0; FRAME_BYTES];
        let mut expected = wire.clone();
        let mut black = wire.clone();
        encode(&vec![0; RGBA_BYTES], &mut black, Rotation::Cw90).unwrap();
        encode(&rgba, &mut expected, Rotation::Cw90).unwrap();
        let (packet, elapsed) = q.wire_frame(true, &rgba, &mut wire, &black).unwrap();
        assert_eq!(packet, expected);
        assert!(elapsed.is_some());
        // An empty source would fail encoding, so this proves no conversion runs.
        let (packet, elapsed) = q.wire_frame(false, &[], &mut wire, &black).unwrap();
        assert_eq!(packet, expected);
        assert_eq!(elapsed, None);
        q.black = true;
        let (packet, elapsed) = q.wire_frame(true, &[], &mut wire, &black).unwrap();
        assert_eq!(packet, black);
        assert_eq!(elapsed, None);
        assert_eq!(wire, expected);
        q.black = false;
        assert!(q.wire_frame(true, &[], &mut wire, &black).is_err());
        rgba[0] = 0;
        let (packet, elapsed) = q.wire_frame(true, &rgba, &mut wire, &black).unwrap();
        assert_ne!(packet, expected);
        assert!(elapsed.is_some());
        encode(&rgba, &mut expected, Rotation::Cw90).unwrap();
        assert_eq!(wire, expected);
    }

    #[test]
    fn mailbox_coalesces_pixels_and_frame_number_together_without_opening_usb() {
        let mut sink = Sink::new(false).unwrap();
        sink.hard = true; // Exercise only the producer's mailbox, without a device worker.
        sink.latest(1, &vec![1; RGBA_BYTES], false, true);
        sink.latest(4, &vec![4; RGBA_BYTES], false, true);
        let (number, pixels, _) = sink.mail.lock().unwrap().next.take().unwrap();
        assert_eq!(number, 4);
        assert_eq!(pixels.len(), RGBA_BYTES);
        assert!(pixels.iter().all(|&byte| byte == 4));
    }

    #[test]
    fn releasing_the_last_mask_requires_a_replacement_in_the_same_mailbox_transaction() {
        use vk_core::{FRAME_BYTES, Rotation, encode};

        let mut sink = Sink::new(false).unwrap();
        sink.hard = true; // Exercise the mailbox and encoder without starting USB.
        let previous = vec![128; RGBA_BYTES];
        let replacement = vec![255; RGBA_BYTES];
        let black_pixels = vec![0; RGBA_BYTES];
        let mut wire = vec![0; FRAME_BYTES];
        let mut black = vec![0; FRAME_BYTES];
        encode(&black_pixels, &mut black, Rotation::Cw90).unwrap();
        let mut expected = vec![0; FRAME_BYTES];
        encode(&replacement, &mut expected, Rotation::Cw90).unwrap();
        for (manual, automatic) in [(true, false), (false, true), (true, true)] {
            sink.latest(3, &previous, false, true);
            let (_, old, _) = sink.mail.lock().unwrap().next.take().unwrap();
            sink.set_masks(false, manual, automatic).unwrap();
            sink.latest(4, &black_pixels, true, true);
            sink.set_masks(false, false, false).unwrap();
            // The worker may wake or reconnect before the renderer catches up.
            let mut mail = sink.mail.lock().unwrap();
            assert!(mail.next.is_none());
            let waiting = mail.requests.take_pending();
            assert!(waiting.blackout());
            let (packet, timing) = waiting.wire_frame(true, &old, &mut wire, &black).unwrap();
            assert_eq!(packet, black);
            assert_eq!(timing, None);
            drop(mail);

            sink.latest(5, &replacement, false, true);
            let mut mail = sink.mail.lock().unwrap();
            let resume = mail.requests.take_pending();
            let (number, pixels, _) = mail.next.take().unwrap();
            assert!(!resume.blackout() && !resume.pause);
            assert!(resume.should_send(true, true, false));
            let (packet, timing) = resume.wire_frame(true, &pixels, &mut wire, &black).unwrap();
            assert_eq!(number, 5);
            assert_eq!(packet, expected);
            assert!(timing.is_some());
        }
    }

    #[test]
    fn manual_pause_supersedes_a_pending_release_and_preserves_control_edges() {
        let mut sink = Sink::new(false).unwrap();
        sink.hard = true;
        sink.set_masks(false, true, false).unwrap();
        sink.set_masks(false, false, false).unwrap();
        sink.set_masks(true, false, false).unwrap();
        let paused = sink.mail.lock().unwrap().requests.take_pending();
        assert!(paused.pause && !paused.should_send(true, true, true));
        sink.control(|q| q.reconnect = true).unwrap();
        sink.set_masks(false, false, false).unwrap();
        assert!(sink.mail.lock().unwrap().requests.pause);
        // Even a fully black layout is a real replacement when rendered unmasked.
        sink.latest(8, &vec![0; RGBA_BYTES], false, true);
        let mut mail = sink.mail.lock().unwrap();
        let resumed = mail.requests.take_pending();
        assert!(resumed.reconnect && !resumed.pause && !resumed.blackout());
        assert_eq!(mail.next.take().unwrap().0, 8);
    }

    #[test]
    fn bulk_frames_never_postpone_due_keepalives() {
        let start = Instant::now();
        // 10 FPS is the regression: every keepalive coincides with a new frame.
        for frame_ms in [20, 100, 1000] {
            let mut timer = Keepalive::default();
            timer
                .poll(|| start, || panic!("no frame sent yet"))
                .unwrap();
            timer.frame_sent(start);
            let mut transfers = Vec::new();
            for ms in (20..=5000).step_by(20) {
                let now = start + Duration::from_millis(ms);
                timer
                    .poll(
                        || now,
                        || {
                            transfers.push(ms);
                            Ok(())
                        },
                    )
                    .unwrap();
                if ms % frame_ms == 0 {
                    timer.frame_sent(now);
                }
            }
            assert_eq!(transfers, (200..=5000).step_by(200).collect::<Vec<_>>());
        }
    }

    #[test]
    fn keepalives_wait_for_completion_propagate_errors_and_reset_on_reconnect() {
        use std::cell::Cell;
        let start = Instant::now();
        let mut timer = Keepalive::default();
        let cap = Duration::from_millis(40);
        timer.frame_sent(start);
        let due = start + KEEPALIVE;
        assert_eq!(timer.limit_wait(start, cap), cap);
        assert_eq!(timer.limit_wait(due - cap / 2, cap), cap / 2);
        assert_eq!(timer.limit_wait(due, cap), Duration::ZERO);

        let clock = Cell::new(due);
        timer
            .poll(
                || clock.get(),
                || {
                    clock.set(due + KEEPALIVE * 2);
                    Ok(())
                },
            )
            .unwrap();
        let now = clock.get();
        timer.poll(|| now, || panic!("no catch-up bursts")).unwrap();
        let error = timer.poll(|| now + KEEPALIVE, || Err(io::ErrorKind::BrokenPipe.into()));
        assert_eq!(error.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        // Each new connection starts cold until the first successful payload.
        timer = Keepalive::default();
        timer
            .poll(|| now + KEEPALIVE, || panic!("cold panel"))
            .unwrap();
    }

    #[test]
    fn simulated_shutdown_never_claims_a_hardware_write() {
        let mut s = Sink::new(false).unwrap();
        assert_eq!(s.shutdown(true), ShutdownStatus::Simulated);
        assert_eq!(s.shutdown(false), ShutdownStatus::ClearDisabled);
    }
}

#[cfg(test)]
mod connection_evidence_tests {
    use super::*;

    #[test]
    fn only_a_positive_live_guard_supplies_process_evidence_without_changing_the_cached_probe() {
        let mut h = Health::default();
        h.doctor.connection_evidence = Some(ConnectionEvidence::NoMatchingDevice);
        h.guard_blocked("new display copy; no user details".into(), true);
        assert_eq!(
            h.status_snapshot().doctor.connection_evidence,
            Some(ConnectionEvidence::OfficialProcessObserved)
        );
        assert_eq!(
            h.doctor.connection_evidence,
            Some(ConnectionEvidence::NoMatchingDevice)
        );
        h.guard_blocked("failed scan".into(), false);
        assert_eq!(
            h.status_snapshot().doctor.connection_evidence,
            Some(ConnectionEvidence::NoMatchingDevice)
        );

        h.doctor.connection_evidence = Some(ConnectionEvidence::OfficialProcessObserved);
        assert_eq!(h.status_snapshot().doctor.connection_evidence, None);
        h.guard_blocked("confirmed locally".into(), true);
        h.doctor.connection_evidence = None;
        h.set_cooldown(Instant::now() + KEEPALIVE, "cooldown".into());
        assert_eq!(h.status_snapshot().doctor.connection_evidence, None);
    }
}
