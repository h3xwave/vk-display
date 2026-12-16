//! Read only the executable name of the current Windows foreground window.
use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    },
    UI::WindowsAndMessaging::{
        GetDesktopWindow, GetForegroundWindow, GetShellWindow, GetWindowThreadProcessId,
    },
};

pub(crate) fn executable() -> Option<String> {
    let window = unsafe { GetForegroundWindow() };
    if window.is_null()
        || window == unsafe { GetDesktopWindow() }
        || window == unsafe { GetShellWindow() }
    {
        return None;
    }
    let mut pid = 0;
    if unsafe { GetWindowThreadProcessId(window, &mut pid) } == 0 || pid == 0 {
        return None;
    }
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return None;
    }
    // The OS returns a path. Keep only its basename and discard the buffer
    // inside this call; don't query a title, store paths, or open the file.
    let mut buffer = [0u16; 32768];
    let mut length = buffer.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut length) };
    unsafe { CloseHandle(process) };
    if ok == 0 || unsafe { GetForegroundWindow() } != window {
        return None;
    }
    let basename = buffer
        .get(..length as usize)?
        .rsplit(|c| *c == b'\\' as u16 || *c == b'/' as u16)
        .next()?;
    String::from_utf16(basename).ok()
}
