//! File I/O for the theme menu. The draft is only changed on the UI thread.
use super::{App, Config, Preset, egui};
use std::{
    io,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};
use vk_core::{image_card::TemperatureSwap, theme_package};

#[derive(Default)]
pub(super) struct ArtworkChoices {
    pub(super) primary: Vec<usize>,
    pub(super) backups: Vec<usize>,
    pub(super) font: Option<theme_package::FontSource>,
}

pub(super) enum Action {
    Import(PathBuf),
    Export(PathBuf, Box<Preset>, ArtworkChoices),
}

enum Finished {
    Package(Box<Preset>, Option<theme_package::Asset>),
    Asset(Box<Preset>, theme_package::SavedAsset),
    Exported,
}

#[derive(Default)]
pub(super) struct ThemeIo {
    pending: Option<mpsc::Receiver<io::Result<Finished>>>,
    import_root: Option<PathBuf>,
    cancelled: bool,
    pub(super) layout_only: bool,
    pub(super) font_path: String,
    font_approval: Option<(String, theme_package::FontSource)>,
    pub(super) selected_images: Vec<(usize, String)>,
    pub(super) selected_backups: Vec<(usize, String, TemperatureSwap)>,
}

impl ThemeIo {
    pub(super) fn clear_font_choice(&mut self) {
        self.font_path.clear();
        self.font_approval = None;
    }

    pub(super) fn font_picker(
        &mut self,
        ui: &mut egui::Ui,
        destination: &str,
        current: Option<theme_package::ThemeFont>,
    ) {
        use theme_package::FontSource;
        ui.separator();
        ui.small("可选：文字卡 TTF（完整文件和字体内的元数据，最多 16 MiB）");
        ui.add(
            egui::TextEdit::singleline(&mut self.font_path)
                .hint_text(if current.is_some() {
                    "留空可沿用当前主题附带的字体"
                } else {
                    "本机 .ttf 文件的完整路径"
                })
                .char_limit(255)
                .desired_width(282.),
        );
        let path = self.font_path.trim();
        let source = if path.is_empty() {
            current.map(FontSource::Current)
        } else {
            Some(FontSource::Local(path.into()))
        };
        let choice = source.map(|source| (destination.to_owned(), source));
        // Consent is for this recipient file and this face, never the menu,
        // application session, or the next theme the user chooses.
        if choice != self.font_approval {
            self.font_approval = None;
        }
        let mut approved = self.font_approval.is_some();
        if ui
            .add_enabled(
                choice.is_some(),
                egui::Checkbox::new(&mut approved, "我有权分发此字体，本次导出附带它"),
            )
            .changed()
        {
            self.font_approval = if approved { choice } else { None };
        }
    }

    pub(super) fn take_font(&mut self) -> Option<theme_package::FontSource> {
        let approved = self.font_approval.take();
        self.clear_font_choice();
        approved.map(|(_, source)| source)
    }

    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn can_cancel_import(&self) -> bool {
        self.busy() && self.import_root.is_some() && !self.cancelled
    }

    pub(super) fn cancel_import(&mut self) {
        if self.can_cancel_import() {
            self.cancelled = true;
        }
    }

    fn run(
        &mut self,
        ctx: egui::Context,
        work: impl FnOnce() -> io::Result<Finished> + Send + 'static,
    ) -> io::Result<()> {
        let (send, receive) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("vk-theme-file".into())
            .spawn(move || {
                let _ = send.send(work());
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
        self.theme_io.import_root = matches!(&action, Action::Import(_)).then(|| root.clone());
        self.theme_io.cancelled = false;
        self.theme_notice = Some(
            self.theme_io
                .run(ctx.clone(), move || match action {
                    Action::Import(path) => theme_package::import(&path)
                        .and_then(|p| p.prepare(&root))
                        .map(|(preset, asset)| Finished::Package(Box::new(preset), asset)),
                    Action::Export(path, theme, selected) => theme_package::export_with_font(
                        &path,
                        &root,
                        *theme,
                        &selected.primary,
                        &selected.backups,
                        selected.font,
                    )
                    .map(|()| Finished::Exported),
                })
                .map(|()| "正在处理主题文件…".into())
                .unwrap_or_else(|e| format!("无法处理主题文件：{e}")),
        );
    }

    pub(super) fn poll_theme_file(&mut self, ctx: &egui::Context) {
        if let Some(result) = self.theme_io.poll() {
            let output = if self.theme_io.cancelled {
                Ok("已取消主题导入。")
            } else if self
                .theme_io
                .import_root
                .as_deref()
                .is_some_and(|root| root != self.theme_asset_root())
            {
                Err(io::Error::other("配置目录已变更，未导入主题"))
            } else {
                result.and_then(|done| self.finish_theme_file(done, ctx))
            };
            self.theme_notice = Some(
                output
                    .map(str::to_owned)
                    .unwrap_or_else(|e| format!("主题文件操作失败：{e}")),
            );
            if !self.theme_io.busy() {
                self.theme_io.import_root = None;
                self.theme_io.cancelled = false;
            }
        }
    }

    fn finish_theme_file(
        &mut self,
        done: Finished,
        ctx: &egui::Context,
    ) -> io::Result<&'static str> {
        match done {
            Finished::Exported => Ok("主题已导出。"),
            Finished::Package(preset, Some(asset)) => {
                // Restore a missing asset even when its preset is already present.
                self.draft_with_theme(&preset)?;
                let components = has_components(&preset) || has_font(&preset);
                self.theme_io.run(ctx.clone(), move || {
                    asset.save().map(|saved| Finished::Asset(preset, saved))
                })?;
                Ok(if components {
                    "正在保存主题素材…"
                } else {
                    "正在保存主题壁纸…"
                })
            }
            Finished::Package(preset, None) => {
                let has_asset = preset
                    .visual
                    .as_ref()
                    .is_some_and(|v| !v.background.path.is_empty());
                self.accept_theme(&preset, has_asset)
            }
            Finished::Asset(preset, saved) => {
                // The draft and theme names may have changed while writing.
                let notice = self.accept_theme(&preset, true)?;
                saved.keep();
                Ok(notice)
            }
        }
    }

    fn draft_with_theme(&self, preset: &Preset) -> io::Result<Option<Config>> {
        let references = Preset::reference_themes();
        let available = self.draft.presets.iter().chain(&references);
        let mut first_free = None;
        // A high suffix can survive deletion of the earlier copies.
        // Search the whole creatable range, not just the current list length.
        const MAX_PRESETS: usize = 12;
        let mut candidate = preset.clone();
        for n in 1..=MAX_PRESETS + references.len() {
            if n != 1 {
                candidate.name = suffixed_name(&preset.name, n);
            }
            if let Some(existing) = available.clone().find(|p| p.name == candidate.name) {
                if existing == &candidate {
                    return Ok(None);
                }
            } else if first_free.is_none() {
                first_free = Some(candidate.clone());
            }
        }
        if self.draft.presets.len() >= MAX_PRESETS {
            return Err(io::Error::other("预设已满，最多可保存 12 个主题"));
        }
        let mut next = self.draft.clone();
        next.presets.push(first_free.expect("one available name"));
        next.to_toml()?;
        Ok(Some(next))
    }

    fn accept_theme(&mut self, preset: &Preset, has_asset: bool) -> io::Result<&'static str> {
        let Some(next) = self.draft_with_theme(preset)? else {
            return Ok("此主题已导入，未重复添加。");
        };
        self.draft = next;
        self.theme_filter = 0;
        self.search.clear();
        Ok(if has_font(preset) {
            "已导入含文字卡字体的主题；预览并应用后生效，不安装到系统。"
        } else if has_components(preset) {
            "已导入主题与组件素材；请应用到工作画布查看实图。"
        } else if has_asset {
            "已导入主题与壁纸；示例预览不显示壁纸，应用后可在工作画布查看。"
        } else {
            "已导入主题；请先预览，再应用到草稿。"
        })
    }
}

fn has_font(preset: &Preset) -> bool {
    preset
        .visual
        .as_ref()
        .is_some_and(|v| v.theme_font.is_some())
}

fn has_components(preset: &Preset) -> bool {
    preset.cards.iter().any(|card| {
        card.image
            .as_ref()
            .is_some_and(|image| !image.path.is_empty())
    })
}

fn suffixed_name(name: &str, n: usize) -> String {
    let suffix = format!(" ({n})");
    let mut end = name.len().min(80 - suffix.len());
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{}", name[..end].trim_end(), suffix)
}
