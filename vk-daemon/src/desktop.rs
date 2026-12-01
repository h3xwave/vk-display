use std::{
    cell::RefCell,
    env, io,
    mem::{size_of, zeroed},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    ptr::{null, null_mut},
    sync::mpsc,
    thread,
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
    System::{LibraryLoader::GetModuleHandleW, Threading::CREATE_NO_WINDOW},
    UI::{
        Shell::{
            NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
        },
        WindowsAndMessaging::*,
    },
};
const TRAY: u32 = WM_APP + 17;
const CLOSE_REQUEST: u32 = WM_APP + 19;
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
    Preset(usize),
    Quit,
    SessionEnd(mpsc::SyncSender<()>),
}
pub struct Desktop {
    pub events: mpsc::Receiver<Event>,
    state: mpsc::SyncSender<Vec<String>>,
    hwnd: usize,
}
impl Desktop {
    pub fn presets(&self, list: Vec<String>) {
        let _ = self.state.try_send(list);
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
    rx: mpsc::Receiver<Vec<String>>,
    names: Vec<String>,
    tray: bool,
}
pub fn start(tray: bool, cfg: PathBuf, _usb: bool) -> Desktop {
    let (out, events) = mpsc::channel();
    let (state, rx) = mpsc::sync_channel(1);
    let (ready, await_ready) = mpsc::sync_channel(1);
    let _ = thread::Builder::new()
        .name("vk-tray".into())
        .spawn(move || {
            let data = RefCell::new(Local {
                out,
                cfg,
                rx,
                names: vec![],
                tray,
            });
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
                    0,
                    0,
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
                SetWindowLongPtrW(
                    hwnd,
                    GWLP_USERDATA,
                    (&data as *const RefCell<Local>) as isize,
                );
            }
            let _ = ready.send(hwnd as usize);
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
        });
    let hwnd = await_ready
        .recv_timeout(std::time::Duration::from_millis(800))
        .unwrap_or_default();
    Desktop {
        events,
        state,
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
unsafe extern "system" fn wnd(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<Local>;
    let data = unsafe { p.as_ref() };
    if let Some(mut data) = data.and_then(|x| x.try_borrow_mut().ok()) {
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
fn open(d: &mut Local, id: usize) {
    match id {
        ID_OPEN | ID_MONITOR => {
            if let Ok(exe) = env::current_exe() {
                let mut cmd = Command::new(exe.with_file_name("vk-studio.exe"));
                cmd.arg("--config")
                    .arg(&d.cfg)
                    .creation_flags(CREATE_NO_WINDOW);
                if id == ID_MONITOR {
                    cmd.arg("--monitor");
                }
                let _ = cmd.spawn();
            }
        }
        ID_LOG => {
            if let Ok(root) = win_root() {
                if let Some(dir) = d.cfg.parent() {
                    let _ = Command::new(root.join("explorer.exe")).arg(dir).spawn();
                }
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
        n if n >= ID_PRESET && n - ID_PRESET < d.names.len() => {
            let _ = d.out.send(Event::Preset(n - ID_PRESET));
        }
        _ => {}
    }
}
fn show_menu(h: HWND, data: &mut Local) {
    while let Ok(list) = data.rx.try_recv() {
        data.names = list;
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
    let submenu = if !data.names.is_empty() {
        unsafe { CreatePopupMenu() }
    } else {
        null_mut()
    };
    if !submenu.is_null() {
        for (i, s) in data.names.iter().enumerate() {
            item(submenu, ID_PRESET + i, s);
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
    let mut pos = POINT::default();
    unsafe {
        GetCursorPos(&mut pos);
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
    if selected > 0 {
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
fn scheduler(args: &[&str]) -> io::Result<Output> {
    Command::new(win_root()?.join("System32").join("schtasks.exe"))
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
}
pub fn autostart_status(config: &Path) -> io::Result<bool> {
    let name = task_name(config)?;
    Ok(scheduler(&["/query", "/tn", &name])?.status.success())
}
pub fn set_autostart(config: &Path, usb: bool, enable: bool) -> io::Result<()> {
    let name = task_name(config)?;
    let out = if enable {
        let exe = env::current_exe()?;
        let cfg = std::path::absolute(config)?;
        let exe = exe
            .to_str()
            .ok_or_else(|| io::Error::other("不支持的 exe 路径"))?;
        let cfg = cfg
            .to_str()
            .ok_or_else(|| io::Error::other("不支持的配置路径"))?;
        if [exe, cfg]
            .iter()
            .any(|p| p.contains(['"', '\n', '\r']) || p.starts_with("\\\\"))
        {
            return Err(io::Error::other("不支持的任务路径"));
        }
        let act = format!(
            "\"{exe}\" serve --config \"{cfg}\"{}",
            if usb { " --usb" } else { "" }
        );
        let user = env::var("USERNAME").map_err(io::Error::other)?;
        let domain = env::var("USERDOMAIN").unwrap_or_default();
        let user = if domain.is_empty() {
            user
        } else {
            format!("{domain}\\{user}")
        };
        // Interactive user only. Never elevates privilege or stores passwords.
        scheduler(&[
            "/create", "/sc", "onlogon", "/tn", &name, "/tr", &act, "/ru", &user, "/it", "/rl",
            "LIMITED", "/f",
        ])?
    } else {
        if !autostart_status(config)? {
            return Ok(());
        }
        scheduler(&["/delete", "/tn", &name, "/f"])?
    };
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "Windows 拒绝注册或注销任务（{}）",
            out.status
        )));
    }
    Ok(())
}
