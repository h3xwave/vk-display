//! File I/O for the theme menu. The draft is only changed on the UI thread.
use super::{App, Preset, egui};
use std::{
    io,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};
use vk_core::{theme_file, theme_package};

pub(super) enum Action {
    Import(PathBuf),
    Export(PathBuf, Box<Preset>),
}

enum Finished {
    Json(Box<Preset>),
    Package(theme_package::Package),
    Exported,
}

#[derive(Default)]
pub(super) struct ThemeIo {
    pending: Option<mpsc::Receiver<io::Result<Finished>>>,
}

impl ThemeIo {
    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    fn start(&mut self, action: Action, root: PathBuf, ctx: egui::Context) -> io::Result<()> {
        let (send, receive) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("vk-theme-file".into())
            .spawn(move || {
                let result = match action {
                    Action::Import(path) if theme_package::is_package(&path) => {
                        theme_package::import(&path).map(Finished::Package)
                    }
                    Action::Import(path) => {
                        theme_file::import(&path).map(Box::new).map(Finished::Json)
                    }
                    Action::Export(path, theme) if theme_package::is_package(&path) => {
                        theme_package::export(&path, &root, *theme).map(|()| Finished::Exported)
                    }
                    Action::Export(path, theme) => {
                        theme_file::export(&path, *theme).map(|()| Finished::Exported)
                    }
                };
                let _ = send.send(result);
                ctx.request_repaint();
            })?;
        self.pending = Some(receive);
        Ok(())
    }

    fn poll(&mut self) -> Option<io::Result<Finished>> {
        match self.pending.as_ref()?.try_recv() {
            Err(mpsc::TryRecvError::Empty) => None,
            result => {
                self.pending = None;
                Some(result.unwrap_or_else(|_| Err(io::Error::other("主题文件操作已中断"))))
            }
        }
    }
}

impl App {
    fn theme_asset_root(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }

    pub(super) fn start_theme_file(&mut self, action: Action, ctx: &egui::Context) {
        let root = self.theme_asset_root().to_owned();
        self.theme_notice = Some(
            self.theme_io
                .start(action, root, ctx.clone())
                .map(|()| "正在处理主题文件…".into())
                .unwrap_or_else(|e| format!("无法处理主题文件：{e}")),
        );
    }

    pub(super) fn poll_theme_file(&mut self) {
        if let Some(result) = self.theme_io.poll() {
            self.theme_notice = Some(
                result
                    .and_then(|done| self.finish_theme_file(done))
                    .map(str::to_owned)
                    .unwrap_or_else(|e| format!("主题文件操作失败：{e}")),
            );
        }
    }

    fn finish_theme_file(&mut self, done: Finished) -> io::Result<&'static str> {
        let (preset, asset) = match done {
            Finished::Json(p) => (*p, None),
            Finished::Package(p) => p.prepare(self.theme_asset_root())?,
            Finished::Exported => return Ok("主题已导出。"),
        };
        if self.draft.presets.len() >= 12
            || self
                .draft
                .presets
                .iter()
                .chain(Preset::reference_themes().iter())
                .any(|p| p.name == preset.name)
        {
            return Err(io::Error::other("名称已存在或预设已满"));
        }
        let mut next = self.draft.clone();
        next.presets.push(preset);
        next.to_toml()?;
        let has_asset = asset.is_some();
        if let Some(asset) = asset {
            asset.save()?;
        }
        self.draft = next;
        self.theme_filter = 0;
        self.search.clear();
        Ok(if has_asset {
            "已导入主题与壁纸；示例预览不显示壁纸，应用后可在工作画布查看。"
        } else {
            "已导入主题；请先预览，再应用到草稿。"
        })
    }
}
