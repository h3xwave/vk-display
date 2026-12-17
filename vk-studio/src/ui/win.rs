use std::{
    mem::{size_of, zeroed},
    ptr::null,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE},
    System::Threading::CreateMutexW,
    UI::{
        Controls::Dialogs::{
            GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
        },
        WindowsAndMessaging::{FindWindowW, IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow},
    },
};
pub struct Instance(HANDLE);
impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
pub fn single(monitor: bool) -> Option<Instance> {
    let name = wide(if monitor {
        "Local\\vk_display_monitor"
    } else {
        "Local\\vk_display_studio"
    });
    let raw = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
    let code = unsafe { GetLastError() };
    if raw.is_null() {
        return None;
    }
    let i = Instance(raw);
    if code == ERROR_ALREADY_EXISTS {
        let t = wide(if monitor {
            super::MONITOR_TITLE
        } else {
            super::TITLE
        });
        let h = unsafe { FindWindowW(null(), t.as_ptr()) };
        if !h.is_null() {
            unsafe {
                if IsIconic(h) != 0 {
                    ShowWindow(h, SW_RESTORE);
                }
                SetForegroundWindow(h);
            }
        }
        return None;
    }
    Some(i)
}
pub fn choose_image() -> Option<String> {
    choose_with_filter("图像\0*.png;*.jpg;*.jpeg;*.bmp;*.webp\0\0")
}

pub fn choose_ffmpeg() -> Option<String> {
    choose_with_filter("可信 FFmpeg 7.1+ 程序\0ffmpeg.exe\0\0")
}

pub fn choose_video() -> Option<String> {
    choose_with_filter("本地 MP4 / WebM 视频\0*.mp4;*.webm\0\0")
}

pub fn choose_card_image(slot: vk_core::image_card::ImageSlot) -> Option<String> {
    use vk_core::image_card::ImageSlot;
    choose_with_filter(match slot {
        ImageSlot::Main => "PNG / GIF / SVG 图片\0*.png;*.gif;*.svg\0\0",
        ImageSlot::Alternate => "PNG / SVG 静态图片\0*.png;*.svg\0\0",
    })
}

pub fn choose_library_font() -> Option<String> {
    choose_with_filter("TrueType 字体\0*.ttf\0\0")
}

fn choose_with_filter(filter: &str) -> Option<String> {
    let mut name = [0u16; 2048];
    let filters = wide(filter);
    let mut dlg: OPENFILENAMEW = unsafe { zeroed() };
    dlg.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    dlg.lpstrFilter = filters.as_ptr();
    dlg.lpstrFile = name.as_mut_ptr();
    dlg.nMaxFile = name.len() as u32;
    dlg.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    dlg.hwndOwner = unsafe { FindWindowW(null(), wide(super::TITLE).as_ptr()) };
    if unsafe { GetOpenFileNameW(&mut dlg) } == 0 {
        return None;
    }
    let pos = name.iter().position(|x| *x == 0)?;
    String::from_utf16(&name[..pos]).ok()
}
