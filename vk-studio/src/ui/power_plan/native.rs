use super::{Adapter, Plan, PlanId, Result};
use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
use std::{
    cell::Cell,
    mem::size_of,
    ptr::{null, null_mut},
};
use vk_core::windows_session;
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_INVALID_DATA, ERROR_NO_MORE_ITEMS, HWND, LPARAM, LRESULT, LocalFree, WPARAM,
        },
        System::{
            Power::{
                ACCESS_SCHEME, HPOWERNOTIFY, PowerEnumerate, PowerGetActiveScheme,
                PowerReadFriendlyName, PowerSetActiveScheme, RegisterSuspendResumeNotification,
                UnregisterSuspendResumeNotification,
            },
            RemoteDesktop::{
                NOTIFY_FOR_THIS_SESSION, WTS_SESSIONSTATE_UNLOCK, WTSActive,
                WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
            },
            Threading::GetCurrentThreadId,
        },
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{
                DEVICE_NOTIFY_WINDOW_HANDLE, GetForegroundWindow, GetWindowThreadProcessId,
                PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND, WA_INACTIVE, WM_ACTIVATE, WM_NCDESTROY,
                WM_POWERBROADCAST, WM_WTSSESSION_CHANGE, WTS_CONSOLE_CONNECT,
                WTS_CONSOLE_DISCONNECT, WTS_REMOTE_CONNECT, WTS_REMOTE_DISCONNECT,
                WTS_SESSION_LOCK, WTS_SESSION_LOGOFF, WTS_SESSION_LOGON, WTS_SESSION_UNLOCK,
            },
        },
    },
    core::GUID,
};

pub(super) struct Native {
    window: HWND,
    registered_once: bool,
}

impl Native {
    pub(super) fn new(ctx: &eframe::CreationContext<'_>) -> Option<Self> {
        let RawWindowHandle::Win32(window) = ctx.window_handle().ok()?.as_raw() else {
            return None;
        };
        Some(Self {
            window: window.hwnd.get() as HWND,
            registered_once: false,
        })
    }
}

#[derive(Clone, Copy)]
struct Watch {
    window: HWND,
    session: u32,
    power: HPOWERNOTIFY,
    epoch: u64,
    awake: bool,
    session_available: bool,
}

impl Watch {
    fn observe(&mut self, message: u32, wp: WPARAM, lp: LPARAM) {
        const SESSION_DESKTOP_READY: u32 = 0x0f;
        match message {
            WM_WTSSESSION_CHANGE if lp == self.session as LPARAM => match wp as u32 {
                WTS_SESSION_LOCK
                | WTS_CONSOLE_DISCONNECT
                | WTS_REMOTE_DISCONNECT
                | WTS_SESSION_LOGOFF => {
                    self.session_available = false;
                }
                WTS_SESSION_UNLOCK
                | WTS_CONSOLE_CONNECT
                | WTS_REMOTE_CONNECT
                | WTS_SESSION_LOGON
                | SESSION_DESKTOP_READY => {
                    // A hint only. The action still needs a fresh active/unlocked query.
                    self.session_available = true;
                }
                _ => return,
            },
            WM_ACTIVATE if wp as u16 == WA_INACTIVE as u16 => {}
            WM_POWERBROADCAST if wp as u32 == PBT_APMSUSPEND => self.awake = false,
            WM_POWERBROADCAST if wp as u32 == PBT_APMRESUMEAUTOMATIC => self.awake = true,
            _ => return,
        }
        self.epoch = self.epoch.wrapping_add(1);
    }
}

thread_local! {
    static WATCH: Cell<Option<Watch>> = const { Cell::new(None) };
}

const SUBCLASS: usize = 1;

impl Native {
    fn observed(&self) -> Option<Watch> {
        let w = WATCH.get()?;
        (w.window == self.window
            && w.awake
            && w.session_available
            && unsafe { GetForegroundWindow() } == self.window)
            .then_some(w)
    }
}

impl Adapter for Native {
    fn start(&mut self) -> bool {
        if let Some(w) = WATCH.get() {
            return w.window == self.window;
        }
        if self.registered_once {
            // The owned HWND was destroyed. Never try to adopt a reused handle.
            return false;
        }
        let Some(session) = windows_session::process_session() else {
            return false;
        };
        let window = self.window;
        // Attach only on an explicit action, to our live eframe window on its
        // owning UI thread. The registered callback uses no raw Rust pointer.
        if unsafe { GetForegroundWindow() } != window
            || unsafe { GetWindowThreadProcessId(window, null_mut()) }
                != unsafe { GetCurrentThreadId() }
            || unsafe { WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION) } == 0
        {
            return false;
        }
        let power =
            unsafe { RegisterSuspendResumeNotification(window, DEVICE_NOTIFY_WINDOW_HANDLE) };
        if power == 0 || unsafe { SetWindowSubclass(window, Some(observe), SUBCLASS, 0) } == 0 {
            if power != 0 {
                unsafe { UnregisterSuspendResumeNotification(power) };
            }
            unsafe { WTSUnRegisterSessionNotification(window) };
            return false;
        }
        // No earlier confirmation exists. Fresh eligibility below still checks
        // the foreground and positive activity and unlock facts.
        WATCH.set(Some(Watch {
            window,
            session,
            power,
            epoch: 1,
            awake: true,
            session_available: true,
        }));
        self.registered_once = true;
        true
    }

    fn epoch(&self) -> Option<u64> {
        self.observed().map(|w| w.epoch)
    }

    fn eligible(&self) -> Option<u64> {
        let w = self.observed()?;
        let (state, flags) = windows_session::query(w.session)?;
        (state == WTSActive
            && flags as u32 == WTS_SESSIONSTATE_UNLOCK
            && self.epoch() == Some(w.epoch))
        .then_some(w.epoch)
    }

    fn current(&self) -> Result<PlanId> {
        let mut active = null_mut();
        checked(unsafe { PowerGetActiveScheme(null_mut(), &mut active) })?;
        if active.is_null() {
            return Err(ERROR_INVALID_DATA);
        }
        let id = uuid(unsafe { *active });
        unsafe { LocalFree(active.cast()) };
        Ok(id)
    }

    fn plans(&self) -> Result<Vec<Plan>> {
        let mut plans = Vec::new();
        for index in 0..=128 {
            let mut guid = GUID::default();
            let mut size = size_of::<GUID>() as u32;
            let code = unsafe {
                PowerEnumerate(
                    null_mut(),
                    null(),
                    null(),
                    ACCESS_SCHEME,
                    index,
                    (&mut guid as *mut GUID).cast(),
                    &mut size,
                )
            };
            if code == ERROR_NO_MORE_ITEMS {
                return Ok(plans);
            }
            checked(code)?;
            if index == 128 || size as usize != size_of::<GUID>() {
                return Err(ERROR_INVALID_DATA);
            }
            plans.push(Plan {
                id: uuid(guid),
                name: name(&guid)?,
            });
        }
        unreachable!()
    }

    fn activate(&self, id: PlanId) -> Result<()> {
        checked(unsafe { PowerSetActiveScheme(null_mut(), &GUID::from_u128(id)) })
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        stop(self.window);
    }
}

fn stop(window: HWND) {
    if let Some(w) = WATCH.get().filter(|w| w.window == window) {
        WATCH.set(None);
        unsafe {
            RemoveWindowSubclass(window, Some(observe), SUBCLASS);
            UnregisterSuspendResumeNotification(w.power);
            WTSUnRegisterSessionNotification(window);
        }
    }
}

unsafe extern "system" fn observe(
    window: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if message == WM_NCDESTROY {
        stop(window);
    } else if let Some(mut w) = WATCH.get().filter(|w| w.window == window) {
        w.observe(message, wp, lp);
        WATCH.set(Some(w));
    }
    unsafe { DefSubclassProc(window, message, wp, lp) }
}

fn checked(code: u32) -> Result<()> {
    if code == 0 { Ok(()) } else { Err(code) }
}

fn uuid(guid: GUID) -> PlanId {
    (u128::from(guid.data1) << 96)
        | (u128::from(guid.data2) << 80)
        | (u128::from(guid.data3) << 64)
        | u128::from(u64::from_be_bytes(guid.data4))
}

fn name(guid: &GUID) -> Result<String> {
    let mut buffer = [0u16; 256];
    let mut size = size_of::<[u16; 256]>() as u32;
    checked(unsafe {
        PowerReadFriendlyName(
            null_mut(),
            guid,
            null(),
            null(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    })?;
    if size as usize > size_of::<[u16; 256]>() || size < 2 || !size.is_multiple_of(2) {
        return Err(ERROR_INVALID_DATA);
    }
    let wide = &buffer[..(size as usize / 2)];
    let end = wide
        .iter()
        .position(|v| *v == 0)
        .ok_or(ERROR_INVALID_DATA)?;
    let label = String::from_utf16(&wide[..end]).map_err(|_| ERROR_INVALID_DATA)?;
    if label.trim().is_empty() {
        Err(ERROR_INVALID_DATA)
    } else {
        Ok(label)
    }
}

#[cfg(test)]
#[test]
fn synthetic_window_messages_revoke_a_power_plan_selection_without_calling_windows() {
    let mut w = Watch {
        window: null_mut(),
        session: 8,
        power: 0,
        epoch: 1,
        awake: true,
        session_available: true,
    };
    w.observe(WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK as usize, 9);
    assert_eq!(w.epoch, 1); // An unrelated session is not ours.
    w.observe(WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK as usize, 8);
    assert!(!w.session_available);
    assert_eq!(w.epoch, 2);
    w.observe(WM_POWERBROADCAST, PBT_APMSUSPEND as usize, 0);
    assert!(!w.awake);
    w.observe(WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC as usize, 0);
    assert!(w.awake && !w.session_available); // Resume alone does not unlock.
    w.observe(WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK as usize, 8);
    assert!(w.session_available);
    assert_eq!(w.epoch, 5); // No earlier confirmation survives the sequence.
    w.observe(WM_ACTIVATE, WA_INACTIVE as usize, 0);
    assert_eq!(w.epoch, 6);
}
