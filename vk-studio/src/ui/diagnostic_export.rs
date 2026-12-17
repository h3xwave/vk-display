use super::{App, Paint, workspace};
use eframe::egui;
use std::{
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
};
use vk_core::{diagnostics::DiagnosticSnapshot, ipc::State};

pub(super) const OPEN: &str = "预览脱敏诊断";
const TITLE: &str = "脱敏诊断预览";
const SAVE: &str = "保存 JSON";
const SAVE_ZIP: &str = "保存诊断 ZIP";
const CLOSE: &str = "关闭预览";
const PATH_HINT: &str = "输入本机 .json 或 .zip 文件的完整路径";

enum Format {
    Json,
    Zip,
}

pub(super) struct Preview {
    snapshot: DiagnosticSnapshot,
    json: String,
    destination: String,
    feedback: Option<Result<(), SaveError>>,
}

impl Preview {
    pub(super) fn capture(online: bool, state: Option<&State>) -> Option<Self> {
        let snapshot = DiagnosticSnapshot::capture(online, state);
        let json = snapshot.to_pretty_json().ok()?;
        Some(Self {
            snapshot,
            json,
            destination: String::new(),
            feedback: None,
        })
    }

    fn save(&self) -> Result<(), SaveError> {
        let path = local_destination(self.destination.trim())?;
        // Opening exclusively is also the final check: no races between a
        // separate existence check and truncating a file someone just made.
        let mut file = File::create_new(path).map_err(SaveError::open)?;
        file.write_all(self.json.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|_| SaveError::Incomplete)
    }
    fn save_zip(&self) -> Result<(), SaveError> {
        self.snapshot
            .save_zip(Path::new(self.destination.trim()))
            .map_err(|error| match error.kind() {
                io::ErrorKind::InvalidInput | io::ErrorKind::NotADirectory => SaveError::LocalZip,
                io::ErrorKind::AlreadyExists
                | io::ErrorKind::NotFound
                | io::ErrorKind::PermissionDenied => SaveError::open(error),
                _ => SaveError::ZipUnavailable,
            })
    }
}

#[derive(Debug, Eq, PartialEq)]
enum SaveError {
    LocalJson,
    LocalZip,
    ZipUnavailable,
    #[cfg(any(windows, test))]
    LinkedLocation,
    Exists,
    Location,
    Permission,
    Unavailable,
    Incomplete,
}

impl SaveError {
    fn open(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::AlreadyExists => Self::Exists,
            io::ErrorKind::NotFound => Self::Location,
            io::ErrorKind::PermissionDenied => Self::Permission,
            _ => Self::Unavailable,
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::LocalJson => "请输入本机 .json 文件的完整路径，不能使用网络位置。",
            Self::LocalZip => "请输入普通本机目录内 .zip 文件的完整路径，不能使用目录链接。",
            Self::ZipUnavailable => "未能保存诊断 ZIP。请换到可写的本机目录或另选文件名。",
            #[cfg(any(windows, test))]
            Self::LinkedLocation => "保存位置经过目录链接，未保存。请选择实际的本机目录。",
            Self::Exists => "文件已存在，未覆盖。请换一个文件名。",
            Self::Location => "保存位置不存在。请选择一个已有的文件夹。",
            Self::Permission => "无法写入该位置。请选择有写入权限的文件夹。",
            Self::Unavailable => "无法新建文件。请检查路径，或换一个位置。",
            Self::Incomplete => "未能完整写入。文件可能不完整，请换一个文件名重试。",
        }
    }
}

fn local_destination(text: &str) -> Result<PathBuf, SaveError> {
    let path = Path::new(text);
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(SaveError::LocalJson)?;
    if !path.is_absolute()
        || text.starts_with('\\')
        || text.starts_with("//")
        || text.contains("://")
        || name.contains(':')
        || text.chars().any(char::is_control)
        || !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        return Err(SaveError::LocalJson);
    }

    #[cfg(windows)]
    {
        if !local_windows_drive(path) {
            return Err(SaveError::LocalJson);
        }
        let parent = path.parent().ok_or(SaveError::LocalJson)?;
        check_parent_chain(parent, plain_directory)?;
        Ok(path.to_path_buf())
    }

    #[cfg(not(windows))]
    Ok(path.to_path_buf())
}

#[cfg(any(windows, test))]
fn check_parent_chain(
    parent: &Path,
    mut check: impl FnMut(&Path) -> Result<(), SaveError>,
) -> Result<(), SaveError> {
    use std::path::Component;

    if parent.components().any(|part| part == Component::ParentDir) {
        return Err(SaveError::LocalJson);
    }
    let mut current = PathBuf::new();
    for part in parent.components() {
        current.push(part.as_os_str());
        if matches!(part, Component::RootDir | Component::Normal(_)) {
            // Inspect each component as the final part of its own lookup,
            // before the next lookup could follow it. This is a preflight,
            // not protection against concurrent changes to the directory.
            check(&current)?;
        }
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn plain_directory(path: &Path) -> Result<(), SaveError> {
    let metadata = std::fs::symlink_metadata(path).map_err(SaveError::open)?;
    if metadata.is_symlink() {
        return Err(SaveError::LinkedLocation);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(SaveError::LinkedLocation);
        }
    }
    if !metadata.is_dir() {
        return Err(SaveError::Location);
    }
    Ok(())
}

#[cfg(windows)]
fn local_windows_drive(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    use windows_sys::Win32::{
        Storage::FileSystem::GetDriveTypeW,
        System::WindowsProgramming::{DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE},
    };

    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let letter = match prefix.kind() {
        Prefix::Disk(letter) => letter,
        _ => return false,
    };
    let root = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
    // The root is a terminated drive name kept alive for the call.
    matches!(
        unsafe { GetDriveTypeW(root.as_ptr()) },
        DRIVE_FIXED | DRIVE_RAMDISK | DRIVE_REMOVABLE
    )
}

impl App {
    pub(super) fn show_diagnostic_preview(&mut self, ctx: &egui::Context, paint: Paint) {
        let Some(preview) = self.diagnostic_preview.as_mut() else {
            return;
        };
        let response = egui::Modal::new(egui::Id::new("diagnostic-json-preview"))
            .frame(paint.group(12))
            .show(ctx, |u| {
                let screen = ctx.screen_rect();
                let width = (screen.width() - 40.).clamp(200., 570.);
                u.set_width(width);
                u.heading(TITLE);
                u.small("不含日志、完整配置、IP 地址或设备序列号。");
                u.small("输出策略是请求状态，不是实体屏回读。保存的是下面这份快照。");
                egui::ScrollArea::both()
                    .max_height((screen.height() - 220.).clamp(72., 350.))
                    .auto_shrink([false, false])
                    .show(u, |u| {
                        u.add(
                            egui::Label::new(egui::RichText::new(&preview.json).monospace())
                                .selectable(true)
                                .wrap_mode(egui::TextWrapMode::Extend),
                        );
                    });
                u.label("保存位置");
                let destination = u.add(
                    egui::TextEdit::singleline(&mut preview.destination)
                        .hint_text(PATH_HINT)
                        .desired_width(width),
                );
                if destination.changed() {
                    preview.feedback = None;
                }
                u.small("ZIP 只有上述 JSON 和内容清单，不含日志或转储。Windows 请选择本机固定盘。");
                u.small("应用不上传；已有文件不会被覆盖。");
                if let Some(result) = &preview.feedback {
                    match result {
                        Ok(()) => {
                            u.colored_label(paint.success, "已保存当前快照。");
                        }
                        Err(error) => {
                            u.colored_label(paint.error, error.label());
                        }
                    }
                }
                let mut save = None;
                u.horizontal_wrapped(|u| {
                    let close = u.button(CLOSE);
                    workspace::focus_ring(u, &close, paint, 7);
                    if close.clicked() {
                        u.close();
                    }
                    for (label, format) in [(SAVE, Format::Json), (SAVE_ZIP, Format::Zip)] {
                        let button = u.add_enabled(
                            !preview.destination.trim().is_empty(),
                            egui::Button::new(label),
                        );
                        workspace::focus_ring(u, &button, paint, 7);
                        if button.clicked() {
                            save = Some(format);
                        }
                    }
                });
                save
            });
        if response.should_close() {
            self.diagnostic_preview = None;
        } else if let Some(format) = response.inner {
            preview.feedback = Some(match format {
                Format::Json => preview.save(),
                Format::Zip => preview.save_zip(),
            });
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests;
