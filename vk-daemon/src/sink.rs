use std::{
    io,
    sync::{Arc, Mutex, mpsc},
    thread::JoinHandle,
};
use vk_core::{RGBA_BYTES, ipc::Doctor};
#[derive(Clone, Debug)]
pub struct Health {
    pub desc: String,
    pub doctor: Doctor,
    pub count: u64,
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
    pub probe: bool,
    #[cfg(windows)]
    pub quit: bool,
    pub black: bool,
    #[cfg(windows)]
    pub clear_on_exit: bool,
    #[cfg(windows)]
    pub shutdown_reply: Option<mpsc::SyncSender<ShutdownStatus>>,
}
pub struct Mail {
    pub requests: Reqs,
    pub next: Option<Vec<u8>>,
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
            spare: vec![0; RGBA_BYTES],
        }));
        #[cfg(windows)]
        if hard {
            health.lock().unwrap().desc = "等待初始化设备".into();
            let (tx, rx) = mpsc::sync_channel(1);
            let h = health.clone();
            let m = mail.clone();
            let worker = std::thread::Builder::new()
                .name("vk-device".into())
                .spawn(move || crate::windows_usb::production(m, h, rx))?;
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
    pub fn notify(&self) {
        if let Some(s) = &self.signal {
            let _ = s.try_send(());
        }
    }
    pub fn latest(&self, rgba: &[u8]) {
        if !self.hard {
            self.health.lock().unwrap().count += 1;
            return;
        }
        let mut q = self.mail.lock().unwrap();
        let mut v = q
            .next
            .take()
            .unwrap_or_else(|| std::mem::take(&mut q.spare));
        if v.len() != RGBA_BYTES {
            v.resize(RGBA_BYTES, 0);
        }
        v.copy_from_slice(rgba);
        q.next = Some(v);
        drop(q);
        self.notify();
    }
    pub fn control(&self, f: impl FnOnce(&mut Reqs)) {
        f(&mut self.mail.lock().unwrap().requests);
        self.notify();
    }
    pub fn shutdown(&mut self, clear: bool) -> ShutdownStatus {
        #[cfg(windows)]
        if let Some(worker) = self.worker.take() {
            let (answer, reply) = mpsc::sync_channel(1);
            self.control(|q| {
                q.quit = true;
                q.clear_on_exit = clear;
                q.shutdown_reply = Some(answer);
            });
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
    fn simulated_shutdown_never_claims_a_hardware_write() {
        let mut s = Sink::new(false).unwrap();
        assert_eq!(s.shutdown(true), ShutdownStatus::Simulated);
        assert_eq!(s.shutdown(false), ShutdownStatus::ClearDisabled);
    }
}
