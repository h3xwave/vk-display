use super::{App, Job, Paint, workspace};
use eframe::egui;
use std::{
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};
use vk_core::{
    diagnostics::{DiagnosticSnapshot, context::RecentEventCounts},
    ipc::{Endpoint, State},
};

pub(super) const OPEN: &str = "预览脱敏诊断";
const TITLE: &str = "脱敏诊断预览";
const SAVE: &str = "保存 JSON";
const SAVE_ZIP: &str = "保存诊断 ZIP";
const CLOSE: &str = "关闭预览";
const PATH_HINT: &str = "输入本机 .json 或 .zip 文件的完整路径";
const INCLUDE_CONTEXT: &str = "在 ZIP 中加入最近运行事件概况";
const CONTEXT_UNAVAILABLE: &str =
    "无法确认后台与所选配置一致，或后台不支持事件概况。ZIP 仍可保存原快照。";

pub(super) struct ContextRequest {
    instance: String,
    live: Arc<AtomicBool>,
}

pub(super) struct ContextReply {
    live: Arc<AtomicBool>,
    counts: Option<RecentEventCounts>,
}

impl ContextRequest {
    pub(super) fn fetch(self, endpoint: &Endpoint) -> Option<ContextReply> {
        if !self.live.load(Ordering::Acquire) {
            return None;
        }
        let counts = endpoint
            .diagnostic_context(self.instance.clone(), true)
            .ok()
            .flatten();
        self.finish(counts)
    }

    pub(super) fn finish(self, counts: Option<RecentEventCounts>) -> Option<ContextReply> {
        self.live.load(Ordering::Acquire).then_some(ContextReply {
            live: self.live,
            counts,
        })
    }
}

enum ContextSelection {
    Off,
    Waiting(Arc<AtomicBool>),
    Ready(RecentEventCounts),
    Unavailable,
}

impl ContextSelection {
    fn cancel(&self) {
        if let Self::Waiting(live) = self {
            live.store(false, Ordering::Release);
        }
    }
}

enum Format {
    Json,
    Zip,
}

pub(super) struct Preview {
    snapshot: DiagnosticSnapshot,
    source_instance: Option<String>,
    context: ContextSelection,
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
            source_instance: state.filter(|_| online).map(|s| s.instance.clone()),
            context: ContextSelection::Off,
            json,
            destination: String::new(),
            feedback: None,
        })
    }

    fn select_context(
        &mut self,
        enabled: bool,
        current_instance: Option<&str>,
        tx: &mpsc::SyncSender<Job>,
    ) {
        self.context.cancel();
        self.feedback = None;
        if !enabled {
            self.context = ContextSelection::Off;
            return;
        }
        let Some(instance) = self
            .source_instance
            .as_ref()
            .filter(|instance| Some(instance.as_str()) == current_instance)
        else {
            self.context = ContextSelection::Unavailable;
            return;
        };
        let live = Arc::new(AtomicBool::new(true));
        let request = ContextRequest {
            instance: instance.clone(),
            live: Arc::clone(&live),
        };
        self.context = if tx.try_send(Job::DiagnosticContext(request)).is_ok() {
            ContextSelection::Waiting(live)
        } else {
            ContextSelection::Unavailable
        };
    }

    pub(super) fn apply_context(&mut self, reply: ContextReply) {
        if let ContextSelection::Waiting(current) = &self.context
            && Arc::ptr_eq(current, &reply.live)
            && current.load(Ordering::Acquire)
        {
            self.context = reply
                .counts
                .filter(|counts| counts.valid())
                .map_or(ContextSelection::Unavailable, ContextSelection::Ready);
        }
    }

    pub(super) fn context_offline(&mut self) {
        if matches!(self.context, ContextSelection::Waiting(_)) {
            self.context.cancel();
            self.context = ContextSelection::Unavailable;
        }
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
        let path = Path::new(self.destination.trim());
        let result = match self.context {
            ContextSelection::Waiting(_) => return Err(SaveError::ContextPending),
            ContextSelection::Ready(counts) => self.snapshot.save_zip_with_context(path, counts),
            _ => self.snapshot.save_zip(path),
        };
        result.map_err(|error| match error.kind() {
            io::ErrorKind::InvalidInput | io::ErrorKind::NotADirectory => SaveError::LocalZip,
            io::ErrorKind::AlreadyExists
            | io::ErrorKind::NotFound
            | io::ErrorKind::PermissionDenied => SaveError::open(error),
            _ => SaveError::ZipUnavailable,
        })
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.context.cancel();
    }
}

#[derive(Debug, Eq, PartialEq)]
enum SaveError {
    LocalJson,
    LocalZip,
    ZipUnavailable,
    ContextPending,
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
            Self::ContextPending => "正在获取事件概况；可以取消勾选后保存原快照。",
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
        let current_instance = self
            .state
            .as_ref()
            .filter(|_| self.online)
            .map(|s| s.instance.as_str());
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
                let extra = if matches!(preview.context, ContextSelection::Off) { 22. } else { 52. };
                egui::ScrollArea::both()
                    .max_height((screen.height() - 220. - extra).clamp(60., 350.))
                    .auto_shrink([false, false])
                    .show(u, |u| {
                        u.add(
                            egui::Label::new(egui::RichText::new(&preview.json).monospace())
                                .selectable(true)
                                .wrap_mode(egui::TextWrapMode::Extend),
                        );
                    });
                let mut include = !matches!(preview.context, ContextSelection::Off);
                if u.checkbox(&mut include, INCLUDE_CONTEXT).changed() {
                    preview.select_context(include, current_instance, &self.tx);
                }
                match preview.context {
                    ContextSelection::Off => {}
                    ContextSelection::Waiting(_) => {
                        u.small("正在获取事件概况；可取消勾选。");
                    }
                    ContextSelection::Unavailable => {
                        u.small(CONTEXT_UNAVAILABLE);
                    }
                    ContextSelection::Ready(counts) => {
                        u.small(format!(
                            "最近 5 分钟内保留的事件：启动 {}；设备故障 {} / 解除 {}；保存失败 {} / 解除 {}。",
                            counts.daemon_started,
                            counts.device_fault_observed,
                            counts.device_fault_cleared,
                            counts.pending_save_failure_observed,
                            counts.pending_save_failure_cleared,
                        ));
                    }
                }
                u.label("保存位置");
                let destination = u.add(
                    egui::TextEdit::singleline(&mut preview.destination)
                        .hint_text(PATH_HINT)
                        .desired_width(width),
                );
                if destination.changed() {
                    preview.feedback = None;
                }
                u.small("ZIP 不含原始日志或转储；单独保存的 JSON 不加入概况。Windows ZIP 请选择固定盘。");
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
                            !preview.destination.trim().is_empty()
                                && !(matches!(format, Format::Zip)
                                    && matches!(preview.context, ContextSelection::Waiting(_))),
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
