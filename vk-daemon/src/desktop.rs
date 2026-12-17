use crate::preset_menu::PresetMenu;
use std::{
    cell::{Cell, RefCell},
    env, io,
    mem::{size_of, zeroed},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr::{addr_of, null, null_mut},
    sync::{Arc, mpsc},
    thread,
};
use vk_core::{config::Preset, ipc::SessionLockState};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
    System::{
        LibraryLoader::{GetModuleHandleW, GetProcAddress},
        RemoteDesktop::{
            NOTIFY_FOR_THIS_SESSION, ProcessIdToSessionId, WTS_CONNECTSTATE_CLASS,
            WTS_CURRENT_SERVER_HANDLE, WTS_SESSIONSTATE_LOCK, WTS_SESSIONSTATE_UNLOCK, WTSActive,
            WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW, WTSRegisterSessionNotification,
            WTSSessionInfoEx, WTSUnRegisterSessionNotification,
        },
        Threading::{CREATE_NO_WINDOW, GetCurrentProcessId},
    },
    UI::{
        HiDpi::{
            DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE,
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        },
        Shell::{
            NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
            NOTIFYICONDATAW, Shell_NotifyIconW,
        },
        WindowsAndMessaging::*,
    },
};
const TRAY: u32 = WM_APP + 17;
const CLOSE_REQUEST: u32 = WM_APP + 19;
// Documented WM_WTSSESSION_CHANGE code, not exported by windows-sys.
const WTS_SESSION_DESKTOP_READY: u32 = 0x0f;
const ID_OPEN: usize = 10;
const ID_PAUSE: usize = 11;
const ID_RECONNECT: usize = 12;
const ID_LOG: usize = 13;
const ID_EXIT: usize = 14;
const ID_MONITOR: usize = 15;
const ID_PRESET: usize = 40;
pub enum Event {
    Wake,
    Pause,
    Reconnect,
    Preset { shown: Arc<[Preset]>, index: usize },
    Quit,
    SessionLock(SessionLockState),
    MediaSessionReady(bool),
    SystemSleep(bool),
    SessionEnd(mpsc::SyncSender<()>),
}
pub struct Desktop {
    pub events: mpsc::Receiver<Event>,
    pub presets: Arc<PresetMenu>,
    hwnd: usize,
}
impl Desktop {
    pub fn has_window(&self) -> bool {
        self.hwnd != 0
    }

    pub fn stale_menu(&self) {
        self.notify("预设已更新，未切换布局。请重新打开托盘菜单。");
    }

    pub fn quit_save_failed(&self) {
        self.notify("配置保存失败，后台仍在运行。请检查配置目录后重试退出。");
    }

    fn notify(&self, message: &str) {
        let mut n: NOTIFYICONDATAW = unsafe { zeroed() };
        n.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        n.hWnd = self.hwnd as HWND;
        n.uID = 1;
        n.uFlags = NIF_INFO;
        let hint = w(message);
        let len = hint.len().min(n.szInfo.len() - 1);
        n.szInfo[..len].copy_from_slice(&hint[..len]);
        let title = w("VK Display");
        n.szInfoTitle[..title.len()].copy_from_slice(&title);
        unsafe {
            Shell_NotifyIconW(NIM_MODIFY, &n);
        }
    }
}
impl Drop for Desktop {
    fn drop(&mut self) {
        if self.hwnd != 0 {
            unsafe {
                PostMessageW(self.hwnd as HWND, CLOSE_REQUEST, 0, 0);
            }
        }
    }
}
struct Local {
    out: mpsc::Sender<Event>,
    cfg: PathBuf,
    presets: Arc<PresetMenu>,
    tray: bool,
}
struct Window {
    local: RefCell<Local>,
    lock: Option<SessionWatch>,
    power: Option<mpsc::Sender<Event>>,
}

struct SessionSnapshot {
    lock: SessionLockState,
    active: bool,
}

impl SessionSnapshot {
    fn from_fields(state: WTS_CONNECTSTATE_CLASS, flags: i32) -> Self {
        Self {
            active: state == WTSActive,
            lock: match flags as u32 {
                WTS_SESSIONSTATE_LOCK => SessionLockState::Locked,
                WTS_SESSIONSTATE_UNLOCK => SessionLockState::Unlocked,
                _ => SessionLockState::Unknown,
            },
        }
    }

    fn media_ready(&self) -> bool {
        self.active && self.lock == SessionLockState::Unlocked
    }
}

struct SessionWatch {
    session: u32,
    registered: Cell<bool>,
    out: mpsc::Sender<Event>,
}
impl SessionWatch {
    fn for_process(out: mpsc::Sender<Event>) -> Option<Self> {
        let mut session = 0;
        (unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) } != 0).then(|| Self {
            session,
            registered: Cell::new(false),
            out,
        })
    }

    fn refresh(&self, hwnd: HWND) {
        if !self.registered.get() {
            let ok = unsafe { WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) } != 0;
            if !ok {
                return;
            }
            self.registered.set(true);
        }
        // Preserve the display's existing lock observation. Media also
        // requires activity evidence from this same startup/resume snapshot.
        let snapshot = self.query();
        let _ = self.out.send(Event::SessionLock(snapshot.lock));
        let _ = self
            .out
            .send(Event::MediaSessionReady(snapshot.media_ready()));
    }

    fn notification(
        &self,
        state: WPARAM,
        session: LPARAM,
        query: impl FnOnce() -> SessionSnapshot,
    ) {
        if !self.registered.get() || session != self.session as LPARAM {
            return;
        }
        match state as u32 {
            WTS_SESSION_LOCK => {
                let _ = self.out.send(Event::MediaSessionReady(false));
                let _ = self.out.send(Event::SessionLock(SessionLockState::Locked));
            }
            WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT | WTS_SESSION_LOGOFF => {
                let _ = self.out.send(Event::MediaSessionReady(false));
            }
            WTS_SESSION_UNLOCK
            | WTS_CONSOLE_CONNECT
            | WTS_REMOTE_CONNECT
            | WTS_SESSION_LOGON
            | WTS_SESSION_DESKTOP_READY => {
                if state as u32 == WTS_SESSION_UNLOCK {
                    let _ = self
                        .out
                        .send(Event::SessionLock(SessionLockState::Unlocked));
                }
                // Connection events are hints, not proof. Revoke before a
                // fresh snapshot confirms this session is active and unlocked.
                let _ = self.out.send(Event::MediaSessionReady(false));
                let _ = self
                    .out
                    .send(Event::MediaSessionReady(query().media_ready()));
            }
            _ => {}
        }
    }

    fn stop(&self, hwnd: HWND) {
        if self.registered.replace(false) {
            unsafe {
                WTSUnRegisterSessionNotification(hwnd);
            }
        }
    }

    fn query(&self) -> SessionSnapshot {
        let mut buf = null_mut();
        let mut bytes = 0;
        let ok = unsafe {
            WTSQuerySessionInformationW(
                WTS_CURRENT_SERVER_HANDLE,
                self.session,
                WTSSessionInfoEx,
                &mut buf,
                &mut bytes,
            )
        };
        let mut snapshot = SessionSnapshot {
            lock: SessionLockState::Unknown,
            active: false,
        };
        if ok == 0 || buf.is_null() {
            return snapshot;
        }
        let info = buf.cast::<WTSINFOEXW>();
        // Read only level, identity, activity and flags; no name/domain data.
        if bytes as usize >= size_of::<WTSINFOEXW>()
            && unsafe { addr_of!((*info).Level).read_unaligned() } == 1
            && unsafe { addr_of!((*info).Data.WTSInfoExLevel1.SessionId).read_unaligned() }
                == self.session
        {
            let flags =
                unsafe { addr_of!((*info).Data.WTSInfoExLevel1.SessionFlags).read_unaligned() };
            let state =
                unsafe { addr_of!((*info).Data.WTSInfoExLevel1.SessionState).read_unaligned() };
            snapshot = SessionSnapshot::from_fields(state, flags);
        }
        unsafe { WTSFreeMemory(buf.cast()) };
        snapshot
    }
}

// Only the Win32 UI thread changes awareness. The daemon's sensor, USB and
// fullscreen-detection threads are unaffected. Look up the API dynamically so
// older Windows 10 builds can still load the daemon.
fn enable_ui_thread_dpi() {
    type SetContext = unsafe extern "system" fn(DPI_AWARENESS_CONTEXT) -> DPI_AWARENESS_CONTEXT;
    unsafe {
        let user32 = GetModuleHandleW(w("user32.dll").as_ptr());
        if user32.is_null() {
            return;
        }
        let Some(address) = GetProcAddress(user32, c"SetThreadDpiAwarenessContext".as_ptr().cast())
        else {
            return;
        };
        let set_context =
            std::mem::transmute::<unsafe extern "system" fn() -> isize, SetContext>(address);
        if set_context(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_null() {
            // Per-monitor V1 fallback on Windows 10 1607, before V2 was available.
            set_context(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE);
        }
    }
}

pub fn start(
    tray: bool,
    cfg: PathBuf,
    initial: &[Preset],
    watch_lock: bool,
    blank_on_lock: bool,
) -> Desktop {
    let (out, events) = mpsc::channel();
    let presets = Arc::new(PresetMenu::default());
    presets.publish(initial);
    let first = presets.clone();
    let (ready, await_ready) = mpsc::sync_channel(1);
    let _ = thread::Builder::new()
        .name("vk-tray".into())
        .spawn(move || {
            enable_ui_thread_dpi();
            let data = Window {
                lock: watch_lock
                    .then(|| SessionWatch::for_process(out.clone()))
                    .flatten(),
                // Only the interactive daemon receives real sleep policy events.
                power: watch_lock.then(|| out.clone()),
                local: RefCell::new(Local {
                    out,
                    cfg,
                    presets: first,
                    tray,
                }),
            };
            let class = w("VKDisplayDaemonMsgV2");
            let instance = unsafe { GetModuleHandleW(null()) };
            let mut wc: WNDCLASSW = unsafe { zeroed() };
            wc.hInstance = instance;
            wc.lpfnWndProc = Some(wnd);
            wc.lpszClassName = class.as_ptr();
            unsafe {
                RegisterClassW(&wc);
            }
            let hwnd = unsafe {
                CreateWindowExW(
                    0,
                    class.as_ptr(),
                    class.as_ptr(),
                    WS_OVERLAPPED,
                    0,
                    0,
                    1,
                    1,
                    null_mut(),
                    null_mut(),
                    instance,
                    null(),
                )
            };
            if hwnd.is_null() {
                let _ = ready.send(0);
                return;
            }
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&data as *const Window) as isize);
            }
            // With an existing opt-in, observe an already-locked session
            // before the normal startup render. The same old ready timeout
            // bounds the fallback if the Windows notification service stalls.
            if blank_on_lock && let Some(lock) = &data.lock {
                lock.refresh(hwnd);
            }
            if ready.send(hwnd as usize).is_err() {
                if let Some(lock) = &data.lock {
                    lock.stop(hwnd);
                }
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    DestroyWindow(hwnd);
                }
                return;
            }
            if !blank_on_lock && let Some(lock) = &data.lock {
                lock.refresh(hwnd);
            }
            if tray {
                icon(hwnd, NIM_ADD);
            }
            let mut msg: MSG = unsafe { zeroed() };
            while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            if let Some(lock) = &data.lock {
                lock.stop(hwnd);
            }
        });
    let hwnd = await_ready
        .recv_timeout(std::time::Duration::from_millis(800))
        .unwrap_or_default();
    Desktop {
        events,
        presets,
        hwnd,
    }
}
fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn icon(h: HWND, mode: u32) {
    let mut n: NOTIFYICONDATAW = unsafe { zeroed() };
    n.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = h;
    n.uID = 1;
    n.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE;
    n.uCallbackMessage = TRAY;
    n.hIcon = unsafe { LoadIconW(null_mut(), IDI_APPLICATION) };
    let label = w("VK Display");
    n.szTip[..label.len()].copy_from_slice(&label);
    unsafe {
        Shell_NotifyIconW(mode, &n);
    }
}
fn suspend_notification(event: WPARAM) -> Option<bool> {
    match event as u32 {
        PBT_APMSUSPEND => Some(true),
        PBT_APMRESUMEAUTOMATIC => Some(false),
        _ => None,
    }
}

unsafe extern "system" fn wnd(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const Window;
    let data = unsafe { p.as_ref() };
    let lock = data.and_then(|state| state.lock.as_ref());
    // A modal tray menu can reenter the window procedure while Local is
    // borrowed. Lock/unlock notifications do not depend on that borrow.
    if msg == WM_WTSSESSION_CHANGE {
        if let Some(lock) = lock {
            lock.notification(wp, lp, || lock.query());
        }
        return 0;
    }
    if msg == WM_POWERBROADCAST
        && let Some(suspended) = suspend_notification(wp)
    {
        if !suspended && let Some(lock) = lock {
            // Keep the existing WTS snapshot ahead of the resume edge.
            lock.refresh(hwnd);
        }
        if let Some(out) = data.and_then(|state| state.power.as_ref()) {
            let _ = out.send(Event::SystemSleep(suspended));
        }
        if suspended {
            return 1;
        }
    }
    if let Some(mut data) = data.and_then(|x| x.local.try_borrow_mut().ok()) {
        let d = &mut *data;
        match msg {
            TRAY => {
                match lp as u32 {
                    WM_LBUTTONDBLCLK => open(d, ID_OPEN),
                    WM_RBUTTONUP => show_menu(hwnd, d),
                    _ => {}
                }
                return 0;
            }
            WM_POWERBROADCAST => {
                if matches!(wp, 7 | 18) {
                    let _ = d.out.send(Event::Wake);
                }
                return 1;
            }
            WM_QUERYENDSESSION => return 1,
            WM_ENDSESSION => {
                if wp != 0 {
                    let (tx, rx) = mpsc::sync_channel(1);
                    if d.out.send(Event::SessionEnd(tx)).is_ok() {
                        // Acknowledge only the committed end-session, never hold up Windows indefinitely.
                        let _ = rx.recv_timeout(std::time::Duration::from_millis(1000));
                    }
                }
                return 0;
            }
            CLOSE_REQUEST | WM_CLOSE => {
                if let Some(lock) = lock {
                    lock.stop(hwnd);
                }
                if d.tray {
                    icon(hwnd, NIM_DELETE);
                }
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    DestroyWindow(hwnd);
                    PostQuitMessage(0);
                }
                return 0;
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}
fn ordinary_child(cmd: &mut Command) -> &mut Command {
    cmd.env_remove(vk_core::ipc::MANAGED_MOCK_INSTANCE_ENV)
        .env_remove(vk_core::managed_exit::OPT_IN_ENV);
    if env::var_os(vk_core::managed_exit::OPT_IN_ENV).is_some_and(|value| value == "1") {
        // Keep the private lifecycle writer out of programs opened from the tray.
        cmd.stdout(Stdio::null());
    }
    cmd
}

fn open(d: &mut Local, id: usize) {
    match id {
        ID_OPEN | ID_MONITOR => {
            if let Ok(exe) = env::current_exe() {
                let mut cmd = Command::new(exe.with_file_name("vk-studio.exe"));
                ordinary_child(&mut cmd)
                    .arg("--config")
                    .arg(&d.cfg)
                    .creation_flags(CREATE_NO_WINDOW);
                if id == ID_MONITOR {
                    cmd.arg("--monitor");
                }
                let _ = cmd.spawn();
            }
        }
        ID_LOG => {
            if let Ok(root) = win_root()
                && let Some(dir) = d.cfg.parent()
            {
                let _ = ordinary_child(&mut Command::new(root.join("explorer.exe")))
                    .arg(dir)
                    .spawn();
            }
        }
        ID_PAUSE => {
            let _ = d.out.send(Event::Pause);
        }
        ID_RECONNECT => {
            let _ = d.out.send(Event::Reconnect);
        }
        ID_EXIT => {
            let _ = d.out.send(Event::Quit);
        }
        _ => {}
    }
}
fn show_menu(h: HWND, data: &mut Local) {
    let shown = data.presets.snapshot();
    let mut pos = POINT::default();
    if unsafe { GetCursorPos(&mut pos) } == 0 {
        return;
    }
    // Keep the invisible popup owner on the monitor where the tray menu opens.
    // This also covers a secondary taskbar on a different DPI display.
    unsafe {
        SetWindowPos(
            h,
            null_mut(),
            pos.x,
            pos.y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }
    let item = |m: HMENU, id, s: &str| unsafe {
        AppendMenuW(m, MF_STRING, id, w(&s.replace('&', "&&")).as_ptr());
    };
    item(menu, ID_OPEN, "打开设置");
    item(menu, ID_MONITOR, "输出监视窗");
    let submenu = if !shown.is_empty() {
        unsafe { CreatePopupMenu() }
    } else {
        null_mut()
    };
    if !submenu.is_null() {
        for (i, preset) in shown.iter().enumerate() {
            item(submenu, ID_PRESET + i, &preset.name);
        }
        if unsafe {
            AppendMenuW(menu, MF_POPUP, submenu as usize, w("切换布局预设").as_ptr())
        } == 0
        {
            unsafe {
                DestroyMenu(submenu);
            }
        }
    }
    item(menu, ID_PAUSE, "暂停 / 恢复");
    item(menu, ID_RECONNECT, "安全重连");
    item(menu, ID_LOG, "打开配置与日志文件夹");
    item(menu, ID_EXIT, "退出（按设置清屏）");
    unsafe {
        SetForegroundWindow(h);
    }
    let selected = unsafe {
        TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY,
            pos.x,
            pos.y,
            0,
            h,
            null(),
        )
    };
    unsafe {
        DestroyMenu(menu);
        PostMessageW(h, WM_NULL, 0, 0);
    }
    if selected >= ID_PRESET as i32 {
        let _ = data.out.send(Event::Preset {
            shown,
            index: selected as usize - ID_PRESET,
        });
    } else if selected > 0 {
        open(data, selected as usize);
    }
}
pub fn is_fullscreen() -> bool {
    unsafe {
        let h = GetForegroundWindow();
        if h.is_null()
            || h == GetDesktopWindow()
            || h == GetShellWindow()
            || IsIconic(h) != 0
            || IsWindowVisible(h) == 0
        {
            return false;
        }
        let mut p = RECT::default();
        let mut m: MONITORINFO = zeroed();
        m.cbSize = size_of::<MONITORINFO>() as u32;
        let screen = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
        if screen.is_null() || GetWindowRect(h, &mut p) == 0 || GetMonitorInfoW(screen, &mut m) == 0
        {
            return false;
        }
        let b = m.rcMonitor;
        p.left <= b.left && p.top <= b.top && p.right >= b.right && p.bottom >= b.bottom
    }
}
fn win_root() -> io::Result<PathBuf> {
    env::var_os("WINDIR")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("找不到 Windows 目录"))
}
fn task_name(config: &Path) -> io::Result<String> {
    let p = std::path::absolute(config)?;
    let v = p
        .to_string_lossy()
        .to_lowercase()
        .bytes()
        .fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
        });
    Ok(format!("VKDisplay-{v:016x}"))
}
// Ask the local scheduler for this exact task. An inaccessible folder,
// denied query or unavailable service is never equivalent to "off".
fn query_task(name: &str, exe: &str, args: &str) -> Result<bool, &'static str> {
    use windows::{
        Win32::{
            Foundation::ERROR_FILE_NOT_FOUND,
            System::{
                Com::{
                    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                    CoUninitialize,
                },
                TaskScheduler::{IExecAction, ITaskService, TaskScheduler},
                Variant::VARIANT,
            },
        },
        core::{BSTR, HRESULT, Interface},
    };
    // This disposable worker initializes its own COM apartment. Drop all
    // interfaces before balancing successful initialization (including S_FALSE).
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .map_err(|_| "unavailable")?;
    let result = (|| -> windows::core::Result<Result<bool, &'static str>> {
        unsafe {
            let service: ITaskService =
                CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            let empty = VARIANT::default();
            service.Connect(&empty, &empty, &empty, &empty)?;
            let root = service.GetFolder(&BSTR::from("\\"))?;
            match root.GetTask(&BSTR::from(name)) {
                Ok(task) => {
                    // Never remove a same-name task that belongs to a different
                    // binary, configuration, or screen mode. The OS does not
                    // supply an atomic compare-and-delete: recheck before use.
                    let actions = task.Definition()?.Actions()?;
                    let mut count = 0;
                    actions.Count(&mut count)?;
                    if count != 1 {
                        return Ok(Err("foreign"));
                    }
                    let Ok(action) = actions.get_Item(1)?.cast::<IExecAction>() else {
                        return Ok(Err("foreign"));
                    };
                    let mut path = BSTR::new();
                    let mut arguments = BSTR::new();
                    action.Path(&mut path)?;
                    action.Arguments(&mut arguments)?;
                    if !crate::startup::owns_action(
                        exe,
                        args,
                        &path.to_string(),
                        &arguments.to_string(),
                    ) {
                        return Ok(Err("foreign"));
                    }
                    if !task.Enabled()?.as_bool() {
                        return Ok(Err("disabled"));
                    }
                    Ok(Ok(true))
                }
                Err(e) if e.code() == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0) => Ok(Ok(false)),
                Err(e) => Err(e),
            }
        }
    })();
    unsafe { CoUninitialize() };
    result.map_err(|_| "access")?
}

pub struct LoginTask {
    path: PathBuf,
    usb: bool,
}

impl LoginTask {
    pub fn new(config: &Path, usb: bool) -> Self {
        Self {
            path: config.to_owned(),
            usb,
        }
    }

    fn action(&self) -> Result<(String, String), &'static str> {
        let exe = env::current_exe().map_err(|_| "unavailable")?;
        let cfg = std::path::absolute(&self.path).map_err(|_| "unavailable")?;
        let exe = exe.to_str().ok_or("unavailable")?;
        let cfg = cfg.to_str().ok_or("unavailable")?;
        if [exe, cfg]
            .iter()
            .any(|p| p.contains(['"', '\n', '\r']) || p.starts_with("\\\\"))
        {
            return Err("unavailable");
        }
        Ok((
            exe.to_owned(),
            format!(
                "serve --config \"{cfg}\"{}",
                if self.usb { " --usb" } else { "" }
            ),
        ))
    }
}

impl crate::startup::Scheduler for LoginTask {
    fn read(&self) -> Result<bool, &'static str> {
        let name = task_name(&self.path).map_err(|_| "unavailable")?;
        let (exe, args) = self.action()?;
        query_task(&name, &exe, &args)
    }

    fn command(&self, enable: bool) -> Result<Command, &'static str> {
        let name = task_name(&self.path).map_err(|_| "unavailable")?;
        let mut cmd = Command::new(
            win_root()
                .map_err(|_| "unavailable")?
                .join("System32")
                .join("schtasks.exe"),
        );
        ordinary_child(&mut cmd)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if enable {
            let (exe, args) = self.action()?;
            let act = format!("\"{exe}\" {args}");
            let user = env::var("USERNAME").map_err(|_| "unavailable")?;
            let domain = env::var("USERDOMAIN").unwrap_or_default();
            let user = if domain.is_empty() {
                user
            } else {
                format!("{domain}\\{user}")
            };
            // No /f on create: never silently overwrite a task that appeared after the query.
            cmd.args([
                "/create", "/sc", "onlogon", "/tn", &name, "/tr", &act, "/ru", &user, "/it", "/rl",
                "LIMITED",
            ]);
        } else {
            cmd.args(["/delete", "/tn", &name, "/f"]);
        }
        Ok(cmd)
    }
}

#[cfg(test)]
mod dpi_tests {
    use super::*;
    use windows_sys::Win32::UI::HiDpi::{
        AreDpiAwarenessContextsEqual, GetWindowDpiAwarenessContext,
    };

    // Modern Windows CI should exercise the actual window creation. No tray
    // registration, USB access or system setting is needed.
    #[test]
    fn hidden_tray_owner_is_per_monitor_v2() {
        let desktop = start(false, PathBuf::new(), &[], false, false);
        assert_ne!(desktop.hwnd, 0, "could not create the hidden tray owner");
        unsafe {
            let context = GetWindowDpiAwarenessContext(desktop.hwnd as HWND);
            assert_ne!(
                AreDpiAwarenessContextsEqual(context, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2),
                0,
                "the popup owner is not Per-Monitor V2"
            );
        }
    }
}

#[cfg(test)]
mod session_tests {
    use super::*;

    #[test]
    fn only_suspend_and_automatic_resume_change_the_sleep_mask() {
        assert_eq!(suspend_notification(PBT_APMSUSPEND as WPARAM), Some(true));
        assert_eq!(
            suspend_notification(PBT_APMRESUMEAUTOMATIC as WPARAM),
            Some(false)
        );
        assert_eq!(suspend_notification(PBT_APMRESUMESUSPEND as WPARAM), None);
        assert_eq!(
            suspend_notification(PBT_APMPOWERSTATUSCHANGE as WPARAM),
            None
        );
        assert_eq!(suspend_notification(PBT_POWERSETTINGCHANGE as WPARAM), None);
    }

    #[test]
    fn only_the_registered_own_session_changes_desktop_or_media_observations() {
        let (out, events) = mpsc::channel();
        let watch = SessionWatch {
            session: 42,
            registered: Cell::new(false),
            out,
        };
        let no_query = || panic!("this event never queries a session");
        let unlocked = || SessionSnapshot::from_fields(WTSActive, WTS_SESSIONSTATE_UNLOCK as i32);
        watch.notification(WTS_SESSION_LOCK as WPARAM, 42, no_query);
        assert!(events.try_recv().is_err());
        watch.registered.set(true);
        watch.notification(WTS_SESSION_LOCK as WPARAM, 43, no_query);
        watch.notification(WTS_REMOTE_CONNECT as WPARAM, 43, no_query);
        assert!(events.try_recv().is_err());
        watch.notification(WTS_SESSION_LOCK as WPARAM, 42, no_query);
        assert!(matches!(
            events.try_recv(),
            Ok(Event::MediaSessionReady(false))
        ));
        assert!(matches!(
            events.try_recv(),
            Ok(Event::SessionLock(SessionLockState::Locked))
        ));
        watch.notification(WTS_SESSION_UNLOCK as WPARAM, 42, unlocked);
        assert!(matches!(
            events.try_recv(),
            Ok(Event::SessionLock(SessionLockState::Unlocked))
        ));
        assert!(matches!(
            events.try_recv(),
            Ok(Event::MediaSessionReady(false))
        ));
        assert!(matches!(
            events.try_recv(),
            Ok(Event::MediaSessionReady(true))
        ));
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn same_live_listener_revokes_media_on_disconnect_and_requires_active_unlocked_snapshot() {
        use windows_sys::Win32::System::RemoteDesktop::{
            WTS_SESSIONSTATE_UNKNOWN, WTSConnected, WTSDisconnected,
        };
        let (out, events) = mpsc::channel();
        let watch = SessionWatch {
            session: 42,
            registered: Cell::new(true),
            out,
        };
        let ready = || match events.try_recv().unwrap() {
            Event::MediaSessionReady(ready) => ready,
            _ => panic!("connection events must not alter lock or display state"),
        };
        for event in [
            WTS_CONSOLE_DISCONNECT,
            WTS_REMOTE_DISCONNECT,
            WTS_SESSION_LOGOFF,
        ] {
            watch.notification(event as WPARAM, 43, || unreachable!());
            assert!(events.try_recv().is_err());
            watch.notification(event as WPARAM, 42, || unreachable!());
            assert!(!ready());
        }
        for (state, flags) in [
            (WTSConnected, WTS_SESSIONSTATE_UNLOCK),
            (WTSDisconnected, WTS_SESSIONSTATE_UNLOCK),
            (WTSActive, WTS_SESSIONSTATE_UNKNOWN),
            (WTSActive, WTS_SESSIONSTATE_LOCK),
        ] {
            watch.notification(WTS_REMOTE_CONNECT as WPARAM, 42, || {
                SessionSnapshot::from_fields(state, flags as i32)
            });
            assert!(!ready());
            assert!(!ready());
        }
        // The listener stays registered and the existing display lock state
        // can remain unlocked; only the independent media grant is revoked.
        let permission = crate::media_permission::Permission::default();
        let mut lock = crate::session_blank::SessionBlank::new(false);
        lock.observed(SessionLockState::Unlocked);
        let recover = || SessionSnapshot::from_fields(WTSActive, WTS_SESSIONSTATE_UNLOCK as i32);
        watch.notification(WTS_SESSION_DESKTOP_READY as WPARAM, 42, recover);
        assert!(!ready());
        permission.observe(ready());
        let before = permission.grant().unwrap();

        watch.notification(WTS_REMOTE_DISCONNECT as WPARAM, 42, || unreachable!());
        permission.observe(ready());
        assert!(!permission.current(before));
        watch.notification(WTS_REMOTE_CONNECT as WPARAM, 42, || {
            // The first disallow is sent before fetching the snapshot.
            assert!(!ready());
            SessionSnapshot::from_fields(WTSConnected, WTS_SESSIONSTATE_UNLOCK as i32)
        });
        permission.observe(ready());
        assert!(permission.grant().is_none());
        watch.notification(WTS_SESSION_DESKTOP_READY as WPARAM, 42, recover);
        assert!(!ready());
        permission.observe(ready());
        let fresh = permission.grant().unwrap();
        assert!(!permission.current(before));
        assert_ne!(before.bind("same-player"), fresh.bind("same-player"));
        assert!(lock.status().confirmed_unlocked());
        assert!(watch.registered.get());
        assert!(events.try_recv().is_err());
    }
}
