use hidapi::{HidApi, HidDevice};
use rusb::{Context, Device, DeviceHandle, Direction, TransferType, UsbContext};
use std::{
    io::{self, ErrorKind},
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use vk_core::{
    BULK_EP, BULK_IFACE, FRAME_BYTES, HID_IFACE, PID, RGBA_BYTES, Rotation, VID, encode,
    panel::{Panel, Transport},
    preview::test_chart,
    recovery::{COOLDOWN, KEEPALIVE, is_official_process},
};
use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::{
        DIGCF_ALLCLASSES, DIGCF_PRESENT, SP_DEVINFO_DATA, SPDRP_SERVICE,
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
        SetupDiGetDeviceInstanceIdW, SetupDiGetDeviceRegistryPropertyW,
    },
    Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, ERROR_NO_MORE_FILES, ERROR_NO_MORE_ITEMS, GetLastError,
        HANDLE, INVALID_HANDLE_VALUE,
    },
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        Threading::CreateMutexW,
    },
};

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
struct Pnp(windows_sys::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO);
impl Drop for Pnp {
    fn drop(&mut self) {
        unsafe {
            SetupDiDestroyDeviceInfoList(self.0);
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
struct Inventory {
    parents: usize,
    hid: usize,
    bulk: usize,
    libusb0: usize,
}

#[derive(Debug)]
struct OfficialProcessObserved;

impl std::fmt::Display for OfficialProcessObserved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MythCool is running; stopped before further device writes")
    }
}

impl std::error::Error for OfficialProcessObserved {}

fn official_process_observed(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|source| source.is::<OfficialProcessObserved>())
}
fn utf16(s: &[u16]) -> String {
    let n = s.iter().position(|x| *x == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..n])
}
fn ioerr(source: impl std::fmt::Display) -> io::Error {
    io::Error::other(source.to_string())
}
fn guard() -> io::Result<()> {
    // Snapshot only, never kill/suspend competing applications.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let h = Handle(raw);
    let mut p: PROCESSENTRY32W = unsafe { zeroed() };
    p.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    if unsafe { Process32FirstW(h.0, &mut p) } == 0 {
        return Err(io::Error::last_os_error());
    }
    loop {
        if is_official_process(&utf16(&p.szExeFile)) {
            return Err(io::Error::other(OfficialProcessObserved));
        }
        if unsafe { Process32NextW(h.0, &mut p) } == 0 {
            if unsafe { GetLastError() } == ERROR_NO_MORE_FILES {
                return Ok(());
            }
            return Err(io::Error::last_os_error());
        }
    }
}

fn inventory() -> io::Result<Inventory> {
    inventory_with_generic().map(|(inventory, _)| inventory)
}

fn inventory_with_generic() -> io::Result<(Inventory, usize)> {
    // PnP enumeration is read-only. The separate physical-device count fails
    // closed even when a driver prevents libusb from seeing another panel.
    let raw = unsafe {
        SetupDiGetClassDevsW(null(), null(), null_mut(), DIGCF_ALLCLASSES | DIGCF_PRESENT)
    };
    if raw == INVALID_HANDLE_VALUE as isize {
        return Err(io::Error::last_os_error());
    }
    let list = Pnp(raw);
    let mut t = Inventory {
        parents: 0,
        hid: 0,
        bulk: 0,
        libusb0: 0,
    };
    let mut generic = 0;
    for i in 0.. {
        let mut entry: SP_DEVINFO_DATA = unsafe { zeroed() };
        entry.cbSize = size_of::<SP_DEVINFO_DATA>() as u32;
        if unsafe { SetupDiEnumDeviceInfo(list.0, i, &mut entry) } == 0 {
            if unsafe { GetLastError() } == ERROR_NO_MORE_ITEMS {
                break;
            }
            return Err(io::Error::last_os_error());
        }
        let mut id = [0u16; 512];
        if unsafe {
            SetupDiGetDeviceInstanceIdW(
                list.0,
                &entry,
                id.as_mut_ptr(),
                id.len() as u32,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let full = utf16(&id).to_ascii_uppercase();
        let mut fields = full.split('\\');
        if fields.next() != Some("USB") {
            continue;
        }
        let Some(id) = fields.next() else {
            continue;
        };
        if id == "VID_0000&PID_0005" {
            generic += 1;
        }
        if id == "VID_345F&PID_9132" {
            t.parents += 1;
        } else if id == "VID_345F&PID_9132&MI_00" {
            t.hid += 1;
        } else if id == "VID_345F&PID_9132&MI_03" {
            t.bulk += 1;
            let mut service = [0u16; 128];
            if unsafe {
                SetupDiGetDeviceRegistryPropertyW(
                    list.0,
                    &entry,
                    SPDRP_SERVICE,
                    null_mut(),
                    service.as_mut_ptr().cast(),
                    (service.len() * 2) as u32,
                    null_mut(),
                )
            } != 0
                && utf16(&service).eq_ignore_ascii_case("libusb0")
            {
                t.libusb0 += 1;
            }
        }
    }
    Ok((t, generic))
}

fn mutex() -> io::Result<Handle> {
    let name = "Global\\vk-display-ms9132"
        .encode_utf16()
        .chain([0])
        .collect::<Vec<_>>();
    let h = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
    let status = unsafe { GetLastError() };
    if h.is_null() {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let h = Handle(h);
    if status == ERROR_ALREADY_EXISTS {
        return Err(io::Error::new(
            ErrorKind::AlreadyExists,
            "another vk-display USB test is active",
        ));
    }
    Ok(h)
}

fn matching_devices(ctx: &Context) -> io::Result<Vec<Device<Context>>> {
    let list = ctx.devices().map_err(ioerr)?;
    let mut found = Vec::new();
    for dev in list.iter() {
        // Don't assume unreadable devices are safe / unique; the native census
        // above remains a separate precondition.
        if let Ok(d) = dev.device_descriptor()
            && (d.vendor_id(), d.product_id()) == (VID, PID)
        {
            found.push(dev);
        }
    }
    Ok(found)
}
fn endpoint_matches(d: &Device<Context>) -> io::Result<bool> {
    let cfg = d.active_config_descriptor().map_err(ioerr)?;
    Ok(cfg
        .interfaces()
        .filter(|i| i.number() == BULK_IFACE)
        .flat_map(|i| i.descriptors())
        .filter(|a| a.setting_number() == 0)
        .flat_map(|a| a.endpoint_descriptors())
        .any(|e| {
            e.address() == BULK_EP
                && e.direction() == Direction::Out
                && e.transfer_type() == TransferType::Bulk
        }))
}

struct Usb {
    hid: HidDevice,
    bulk: DeviceHandle<Context>,
}
impl Usb {
    fn open() -> io::Result<Self> {
        guard()?;
        if inventory()?
            != (Inventory {
                parents: 1,
                hid: 1,
                bulk: 1,
                libusb0: 1,
            })
        {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                "require exactly one VID_345F/PID_9132 parent, MI_00 HID and MI_03 bound to libusb0; see probe",
            ));
        }
        let api = HidApi::new().map_err(ioerr)?;
        let mut h = api.device_list().filter(|p| {
            (p.vendor_id(), p.product_id(), p.interface_number()) == (VID, PID, HID_IFACE as i32)
        });
        let hid = h
            .next()
            .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "MI_00 HID collection missing"))?;
        if h.next().is_some() {
            return Err(io::Error::other("ambiguous MI_00 HID collection; stopped"));
        }
        let ctx = Context::new().map_err(ioerr)?;
        let d = matching_devices(&ctx)?;
        if d.len() != 1 || !endpoint_matches(&d[0])? {
            return Err(io::Error::other("ambiguous or missing MI_03 endpoint 0x04"));
        }
        guard()?;
        let hid = hid.open_device(&api).map_err(ioerr)?;
        let bulk = d[0].open().map_err(ioerr)?;
        bulk.claim_interface(BULK_IFACE).map_err(ioerr)?;
        if inventory()?
            != (Inventory {
                parents: 1,
                hid: 1,
                bulk: 1,
                libusb0: 1,
            })
        {
            return Err(io::Error::other(
                "PnP inventory changed while opening; stopped",
            ));
        }
        Ok(Self { hid, bulk })
    }
}
impl Transport for Usb {
    fn hid_set(&mut self, payload: [u8; 8]) -> io::Result<()> {
        guard()?;
        let mut r = [0u8; 9];
        r[1..].copy_from_slice(&payload);
        self.hid.send_feature_report(&r).map_err(ioerr)
    }
    fn hid_get(&mut self) -> io::Result<[u8; 8]> {
        let mut r = [0u8; 9];
        let n = self.hid.get_feature_report(&mut r).map_err(ioerr)?;
        if n != 9 || r[0] != 0 {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "HID feature response must have report-ID byte and 8-byte payload",
            ));
        }
        Ok(r[1..].try_into().expect("8 bytes"))
    }
    fn bulk_out(&mut self, ep: u8, p: &[u8]) -> io::Result<usize> {
        // Finite timeout. No reset, abort/replay, driver install or rebind.
        self.bulk
            .write_bulk(ep, p, Duration::from_millis(200))
            .map_err(ioerr)
    }
}
pub fn probe() -> io::Result<()> {
    let t = inventory()?;
    println!(
        "Present matching parents: {}; MI_00: {}; MI_03: {}; MI_03 service libusb0: {}",
        t.parents, t.hid, t.bulk, t.libusb0
    );
    println!(
        "MythCool/process check: {}",
        match guard() {
            Ok(()) => "clear".to_string(),
            Err(e) => e.to_string(),
        }
    );
    if t.parents == 0 {
        println!(
            "If Windows shows a descriptor failure, VID_0000&PID_0005 alone does not identify this panel. Do not reset it in software."
        );
    }
    Ok(())
}
pub fn light_test(secs: u64) -> io::Result<()> {
    let _lock = mutex()?;
    let mut rgba = vec![0; RGBA_BYTES];
    test_chart(&mut rgba).map_err(ioerr)?;
    let mut chart = vec![0; FRAME_BYTES];
    encode(&rgba, &mut chart, Rotation::Cw90).map_err(ioerr)?;
    rgba.fill(0);
    let mut black = vec![0; FRAME_BYTES];
    encode(&rgba, &mut black, Rotation::Cw90).map_err(ioerr)?;
    let result = (|| {
        let mut panel = Panel::connect(Usb::open()?)?;
        guard()?;
        panel.frame(&chart)?;
        let start = Instant::now();
        let deadline = start + Duration::from_secs(secs);
        let mut frame_due = start + Duration::from_secs(1);
        let mut keep_due = start + KEEPALIVE;
        while Instant::now() < deadline {
            thread::sleep(
                keep_due
                    .min(frame_due)
                    .min(deadline)
                    .saturating_duration_since(Instant::now()),
            );
            guard()?;
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            if now >= keep_due {
                panel.keepalive()?;
                keep_due = Instant::now() + KEEPALIVE;
            }
            if now >= frame_due {
                panel.frame(&chart)?;
                frame_due = Instant::now() + Duration::from_secs(1);
            }
        }
        guard()?;
        panel.frame(&black)?;
        println!(
            "Test chart sent for {secs}s and black frame sent. Verify visibility/orientation on the panel."
        );
        Ok(())
    })();
    // Transport is dropped before cooling down; this MVP never auto-reconnects.
    // Keep the named mutex held during cooldown so another instance cannot start early.
    if result.is_err() {
        thread::sleep(COOLDOWN);
    }
    result
}

pub fn doctor() -> vk_core::ipc::Doctor {
    use vk_core::ipc::{CheckLevel, ConnectionEvidence, DeviceCensus};
    let mut q = vk_core::ipc::Doctor::default();
    match inventory_with_generic() {
        Ok((t, generic)) => q.census(DeviceCensus {
            parents: t.parents,
            hid: t.hid,
            bulk: t.bulk,
            libusb0: t.libusb0,
            generic,
        }),
        Err(e) => q.census_unavailable(e),
    }
    (q.levels.official, q.official) = match guard() {
        Ok(()) => (CheckLevel::Ready, "未检测到官方进程".into()),
        Err(e) => {
            if official_process_observed(&e) {
                q.connection_evidence = Some(ConnectionEvidence::OfficialProcessObserved);
            }
            (
                CheckLevel::Blocked,
                format!(
                    "官方进程冲突或无法核对：{e}。关闭官方软件后重新检测；不要强制停止其他进程。"
                ),
            )
        }
    };
    q
}

pub fn production(
    mail: std::sync::Arc<std::sync::Mutex<crate::sink::Mail>>,
    health: std::sync::Arc<std::sync::Mutex<crate::sink::Health>>,
    rx: std::sync::mpsc::Receiver<()>,
    started: std::sync::mpsc::SyncSender<()>,
) {
    use crate::sink::Keepalive;
    use vk_core::{ipc::FrameStageTime, recovery::ReconnectGate};
    let mut gate = ReconnectGate::default();
    // Locals drop in reverse order: always release the panel before its owner.
    // A failed initial claim leaves this one worker idle until explicit retry.
    let mut owner = health.lock().unwrap().claim(mutex());
    if started.send(()).is_err() {
        return;
    }
    let mut panel = None;
    let mut wire = vec![0; FRAME_BYTES];
    let mut black = vec![0; FRAME_BYTES];
    let mut rgb = vec![0; RGBA_BYTES];
    let _ = encode(&rgb, &mut black, Rotation::Cw90);
    let mut dirty = false;
    let mut rgb_frame_no = None;
    let mut was_black = false;
    let mut keepalive = Keepalive::default();
    let mut check_due = Instant::now();
    let mut resend_due = Instant::now();
    let mut last_check_ok = false;
    loop {
        let (q, buf) = {
            let mut m = mail.lock().unwrap();
            (m.requests.take_pending(), m.next.take())
        };
        dirty |= was_black != q.blackout();
        was_black = q.blackout();
        if let Some((number, pixels)) = buf {
            rgb.copy_from_slice(&pixels);
            mail.lock().unwrap().spare = pixels;
            rgb_frame_no = Some(number);
            dirty = true;
        }
        if q.quit {
            use crate::sink::ShutdownStatus;
            let status = if !q.clear_on_exit {
                ShutdownStatus::ClearDisabled
            } else if guard().is_err() {
                ShutdownStatus::SkippedUnsafe
            } else if let Some(p) = panel.as_mut() {
                match Panel::<Usb>::frame(p, &black) {
                    Ok(()) => ShutdownStatus::Written,
                    Err(_) => ShutdownStatus::WriteError,
                }
            } else {
                ShutdownStatus::NoDevice
            };
            if let Some(reply) = q.shutdown_reply {
                let _ = reply.try_send(status);
            }
            return;
        }
        if q.probe {
            let report = doctor();
            health.lock().unwrap().doctor = report;
        }
        if owner.is_none() {
            if q.reconnect {
                owner = health.lock().unwrap().claim(mutex());
            }
            if owner.is_none() {
                if rx.recv().is_err() {
                    return;
                }
                continue;
            }
        }
        if q.reconnect || q.wake {
            let deadline = gate.release(&mut panel);
            health
                .lock()
                .unwrap()
                .set_cooldown(deadline, "正在安全重连（2.5 秒冷却）".into());
        }
        let now = Instant::now();
        if now >= check_due {
            match guard() {
                Ok(()) => last_check_ok = true,
                Err(e) => {
                    last_check_ok = false;
                    if panel.is_some() {
                        let deadline = gate.release(&mut panel);
                        health.lock().unwrap().cooldown_until = Some(deadline);
                    }
                    health
                        .lock()
                        .unwrap()
                        .guard_blocked(format!("已暂停：{e}"), official_process_observed(&e));
                }
            }
            check_due = now + Duration::from_millis(200);
        }
        if panel.is_none() && last_check_ok {
            health.lock().unwrap().waiting(q.pause, now, &gate);
        }
        if panel.is_none() && gate.allow(now, !last_check_ok) && !q.pause {
            match Usb::open().and_then(Panel::connect) {
                Ok(p) => {
                    panel = Some(p);
                    dirty = true;
                    keepalive = Keepalive::default();
                    let mut h = health.lock().unwrap();
                    h.fault = None;
                    h.cooldown_until = None;
                    h.desc = "设备已初始化，等待图像".into();
                }
                Err(e) => {
                    let deadline = gate.release(&mut panel);
                    health
                        .lock()
                        .unwrap()
                        .set_cooldown(deadline, format!("等待设备／冷却：{e}"));
                }
            }
        }
        let mut wait = Duration::from_millis(40);
        if let Some(p) = panel.as_mut() {
            let send = q.should_send(rgb_frame_no.is_some(), dirty, now >= resend_due);
            let mut encoded = None;
            let result: io::Result<()> = (|| {
                // Service a due HID report even when a new bulk frame is ready.
                // Failure stops both transfers and enters the normal cooldown.
                keepalive.poll(Instant::now, || p.keepalive())?;
                if send {
                    guard()?;
                    let (packet, elapsed_us) = q
                        .wire_frame(dirty, &rgb, &mut wire, &black)
                        .map_err(ioerr)?;
                    encoded =
                        rgb_frame_no
                            .zip(elapsed_us)
                            .map(|(frame_no, elapsed_us)| FrameStageTime {
                                frame_no,
                                elapsed_us,
                            });
                    p.frame(packet)?;
                }
                Ok(())
            })();
            match result {
                Ok(()) => {
                    if send {
                        let finished = Instant::now();
                        keepalive.frame_sent(finished);
                        dirty = false;
                        resend_due = finished + Duration::from_secs(1);
                        let mut h = health.lock().unwrap();
                        h.count += 1;
                        h.last_encode = encoded.or(h.last_encode);
                        h.desc = "已发送到 MS9132".into();
                    }
                    wait = keepalive.limit_wait(Instant::now(), wait);
                }
                Err(e) => {
                    let deadline = gate.release(&mut panel);
                    let mut h = health.lock().unwrap();
                    h.last_encode = encoded.or(h.last_encode);
                    h.set_cooldown(deadline, format!("传输停止／冷却：{e}"));
                }
            }
        }
        if matches!(
            rx.recv_timeout(wait),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        ) {
            return;
        }
    }
}

#[cfg(test)]
mod connection_evidence_tests {
    use super::*;

    #[test]
    fn identically_worded_errors_do_not_count_as_an_observed_process() {
        let observation = io::Error::other(OfficialProcessObserved);
        let plain_text = io::Error::other(observation.to_string());
        assert!(official_process_observed(&observation));
        assert!(!official_process_observed(&plain_text));
        assert!(!official_process_observed(&io::Error::from(
            ErrorKind::PermissionDenied
        )));
        assert_eq!(observation.kind(), plain_text.kind());
    }
}
