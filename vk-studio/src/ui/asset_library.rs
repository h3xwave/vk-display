//! Explicit, profile-local media references. A pending read can only serve
//! its original modal; dismissing it discards even an already queued result.
use super::{
    App, ColorImage, DraftBase, Inspector, Metric, Paint, TextureHandle, TextureOptions, View, egui,
};
use std::{io, path::Path, sync::mpsc, thread};
use vk_core::{
    asset_library::{Catalog, Kind, LIMIT, NAME_LIMIT, Target},
    image_card::{ImageCard, ImageSlot},
};

const ADD: &str = "检查并加入";
const CANCEL: &str = "关闭素材库";
const RENAME: &str = "保存名称";
const REMOVE: &str = "从库移除";
const PREVIEW: &str = "检查预览";

fn action(target: Target) -> &'static str {
    match target {
        Target::Card(ImageSlot::Main) => "用作主图",
        Target::Card(ImageSlot::Alternate) => "用作备用图",
        Target::Wallpaper => "设为壁纸",
        Target::Font => "填入字体路径",
    }
}

fn path_prompt(target: Target) -> &'static str {
    match target {
        Target::Card(ImageSlot::Main) if cfg!(windows) => {
            "本地 PNG、GIF、静态 SVG 或本配置已导入的短片缓存"
        }
        Target::Card(ImageSlot::Main) => "本地 PNG 或 GIF",
        Target::Card(ImageSlot::Alternate) if cfg!(windows) => "本地 PNG 或静态 SVG",
        Target::Card(ImageSlot::Alternate) => "本地静态 PNG",
        Target::Wallpaper => "PNG、JPG、BMP、WebP 或已导入的视频壁纸",
        Target::Font => "固定磁盘上的普通 TTF",
    }
}

fn local_path(root: &Path, input: &str) -> Option<String> {
    let name = input.trim();
    if name.is_empty()
        || name.contains("://")
        || name.split(['/', '\\']).any(|component| component == "..")
        || (!Path::new(name).is_absolute() && name.contains(':'))
        || name.starts_with(['/', '\\']) && !Path::new(name).is_absolute()
    {
        return None;
    }
    if Kind::of(name) == Some(Kind::Clip) {
        return Some(name.to_owned());
    }
    let p = root.join(name);
    let path = std::path::absolute(p).ok()?.to_str()?.to_string();
    Kind::of(&path).map(|_| path)
}

#[derive(Clone, Copy)]
enum Action {
    Add,
    Preview,
    Apply,
}

type Loaded = io::Result<Option<ColorImage>>;

struct Pending {
    path: String,
    action: Action,
    read: mpsc::Receiver<Loaded>,
}

#[derive(Default)]
pub(super) struct Library {
    dialog: Option<Dialog>,
    // Keep at most one outstanding read even across a close/reopen cycle.
    discarded: Option<mpsc::Receiver<Loaded>>,
}

impl Library {
    pub(super) fn is_open(&self) -> bool {
        self.dialog.is_some()
    }
}

struct Dialog {
    catalog: Catalog,
    target: Target,
    base: DraftBase,
    card: usize,
    input: String,
    filter: String,
    selected: Option<usize>,
    name: String,
    preview: Option<TextureHandle>,
    notice: String,
    pending: Option<Pending>,
}

impl Dialog {
    fn select(&mut self, index: Option<usize>) {
        self.selected = index;
        self.preview = None;
        self.notice.clear();
        self.name = index.map_or_else(String::new, |i| self.catalog.entries()[i].name.clone());
    }

    fn check(&mut self, ctx: &egui::Context, root: &Path, action: Action, path: String) {
        let target = self.target;
        if !Kind::of(&path).is_some_and(|k| target.permits(k)) {
            self.notice = format!("当前用途仅支持{}。", path_prompt(target));
            return;
        }
        let (done, read) = mpsc::sync_channel(1);
        let root = root.to_owned();
        let ctx = ctx.clone();
        let source = path.clone();
        let spawned = thread::Builder::new()
            .name("vk-library-check".into())
            .spawn(move || {
                let result = target.check(&source, &root).map(|image| {
                    image.map(|rgba| {
                        ColorImage::from_rgba_unmultiplied(
                            [rgba.width() as usize, rgba.height() as usize],
                            rgba.as_raw(),
                        )
                    })
                });
                let _ = done.send(result);
                ctx.request_repaint();
            });
        self.preview = None;
        if spawned.is_err() {
            self.notice = "无法启动检查，未更改素材。".into();
        } else {
            self.notice = "正在检查素材…".into();
            self.pending = Some(Pending { path, action, read });
        }
    }

    fn controls(&mut self, ui: &mut egui::Ui, root: &Path) {
        ui.horizontal_wrapped(|u| {
            u.add(
                egui::TextEdit::singleline(&mut self.input)
                    .hint_text(path_prompt(self.target))
                    .char_limit(2048)
                    .desired_width((u.available_width() - 155.).max(128.)),
            );
            #[cfg(windows)]
            if u.button("选文件…").clicked() {
                let selected = match self.target {
                    Target::Card(slot) => super::win::choose_card_image(slot),
                    Target::Wallpaper => super::win::choose_image(),
                    Target::Font => super::win::choose_library_font(),
                };
                if let Some(source) = selected {
                    self.input = source;
                }
            }
            if u.add_enabled(!self.input.trim().is_empty(), egui::Button::new(ADD))
                .clicked()
            {
                if let Some(path) = local_path(root, &self.input) {
                    self.check(u.ctx(), root, Action::Add, path);
                } else {
                    self.notice = format!("请填写有效路径：{}。", path_prompt(self.target));
                }
            }
        });
        ui.separator();
        let search_changed = ui
            .add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("搜索素材名称")
                    .char_limit(NAME_LIMIT)
                    .desired_width(f32::INFINITY),
            )
            .changed();
        let clear = !self.filter.is_empty()
            && ui
                .small_button("清除")
                .on_hover_text("只清除搜索词")
                .clicked();
        if clear {
            self.filter.clear();
        }
        if search_changed || clear {
            self.select(None);
        }
        let filter = self.filter.trim().to_lowercase();
        let mut selected = self.selected;
        let available = (ui.ctx().screen_rect().height() - 350.).clamp(62., 205.);
        egui::ScrollArea::vertical()
            .id_salt("local-library-list")
            .max_height(available)
            .auto_shrink([false, true])
            .show(ui, |u| {
                let mut any = false;
                for (i, bookmark) in self.catalog.entries().iter().enumerate() {
                    if !bookmark.name.to_lowercase().contains(&filter) {
                        continue;
                    }
                    any = true;
                    let compatible =
                        Kind::of(&bookmark.path).is_some_and(|k| self.target.permits(k));
                    let kind = if Kind::of(&bookmark.path) == Some(Kind::Clip) {
                        "短视频"
                    } else {
                        Path::new(&bookmark.path)
                            .extension()
                            .and_then(|s| s.to_str())
                            .unwrap_or_default()
                    };
                    let suffix = if compatible { "" } else { " · 仅管理" };
                    u.push_id(i, |u| {
                        u.selectable_value(
                            &mut selected,
                            Some(i),
                            format!("{} · {}{suffix}", bookmark.name, kind.to_uppercase()),
                        )
                        .on_hover_text(&bookmark.path);
                    });
                }
                if !any {
                    u.small(if filter.is_empty() {
                        "还没有素材，先添加本地文件。"
                    } else {
                        "未找到同名素材。"
                    });
                }
            });
        if self.selected != selected {
            self.select(selected);
        }
        let Some(index) = self.selected else { return };
        let path = self.catalog.entries()[index].path.clone();
        ui.horizontal_wrapped(|u| {
            u.add(
                egui::TextEdit::singleline(&mut self.name)
                    .char_limit(NAME_LIMIT)
                    .desired_width((u.available_width() - 175.).max(100.)),
            );
            if u.button(RENAME).clicked() {
                self.notice = match self.catalog.rename(index, &self.name) {
                    Ok(()) => {
                        self.filter.clear();
                        self.name = self.catalog.entries()[index].name.clone();
                        "名称已保存。".into()
                    }
                    Err(_) => "名称无效或素材库已变化，未保存。".into(),
                };
            }
            if u.button(REMOVE)
                .on_hover_text("只移除本地收藏；不删除源文件，也不改变已用素材。")
                .clicked()
            {
                if self.catalog.remove(index).is_ok() {
                    self.select(None);
                    self.notice = "已移除收藏，原文件和画布均未改变。".into();
                } else {
                    self.notice = "素材库已变化或不可写，未移除。".into();
                }
            }
        });
        if self.selected.is_none() {
            return;
        }
        if let Some(texture) = &self.preview {
            let size = texture.size_vec2();
            let scale = (ui.available_width() / size.x).min(100. / size.y).min(1.);
            ui.add(egui::Image::new(texture).fit_to_exact_size(size * scale));
        }
        let compatible = Kind::of(&path).is_some_and(|k| self.target.permits(k));
        ui.add_enabled_ui(compatible, |u| {
            u.horizontal_wrapped(|u| {
                if u.button(PREVIEW).clicked() {
                    self.check(u.ctx(), root, Action::Preview, path.clone());
                }
                let label = if self.target == Target::Card(ImageSlot::Main)
                    && Kind::of(&path) == Some(Kind::Clip)
                {
                    "用作短视频"
                } else {
                    action(self.target)
                };
                if u.button(label).clicked() {
                    self.check(u.ctx(), root, Action::Apply, path);
                }
            });
        });
    }

    fn poll(&mut self, ctx: &egui::Context) -> Option<String> {
        let pending = self.pending.take()?;
        let image = match pending.read.try_recv() {
            Ok(Ok(image)) => image,
            Err(mpsc::TryRecvError::Empty) => {
                self.pending = Some(pending);
                return None;
            }
            _ => {
                self.notice = "文件已移动、不可读或不符合要求；已保留原选择。".into();
                return None;
            }
        };
        match pending.action {
            Action::Add => match self.catalog.insert(pending.path) {
                Ok(index) => {
                    self.input.clear();
                    self.filter.clear();
                    self.select(Some(index));
                    self.notice = "已在素材库中选中；尚未应用。".into();
                }
                Err(_) => {
                    self.notice = "素材库已满、不可写或已变化，未加入。".into();
                    return None;
                }
            },
            Action::Apply => return Some(pending.path),
            Action::Preview => self.notice = "检查通过。".into(),
        }
        self.preview =
            image.map(|pixels| ctx.load_texture("library-thumb", pixels, TextureOptions::LINEAR));
        None
    }
}

impl App {
    fn can_use_library(&self, target: Target) -> bool {
        if self.monitor
            || self.clean
            || !self.online
            || self.image_import.busy()
            || self.inflight
            || self.pending_since.is_some()
            || self.draft_conflicted()
            || self.awaiting_persistence.is_some()
            || self.image_reuse.is_some()
            || !self
                .state
                .as_ref()
                .is_some_and(|s| s.persisted && self.draft == s.config)
        {
            return false;
        }
        match target {
            Target::Card(slot) => {
                self.view == View::Canvas
                    && self.inspector == Inspector::Card
                    && self.draft.cards.get(self.active).is_some_and(|c| {
                        !c.locked
                            && c.metric == Metric::Image
                            && (slot == ImageSlot::Main
                                || c.image
                                    .as_ref()
                                    .is_some_and(|i| i.temperature_swap.is_some()))
                    })
            }
            Target::Wallpaper => {
                self.view == View::Canvas && self.inspector == Inspector::Background
            }
            Target::Font => {
                cfg!(windows)
                    && self.view == View::Device
                    && self
                        .state
                        .as_ref()
                        .and_then(|s| s.text_font)
                        .is_some_and(|s| !s.loading)
            }
        }
    }

    pub(super) fn open_asset_library(&mut self, target: Target) {
        if !self.can_use_library(target) || self.library.discarded.is_some() {
            self.error = Some("请等当前设置保存或素材检查结束后重试。".into());
            return;
        }
        let Ok(catalog) = Catalog::open(&self.path) else {
            self.error = Some("素材库不可用：请检查本地配置和索引文件；未覆盖原文件。".into());
            return;
        };
        let current = match target {
            Target::Card(slot) => self.draft.cards[self.active]
                .image
                .as_ref()
                .and_then(|i| i.source(slot))
                .or_else(|| {
                    (cfg!(windows)
                        && slot == ImageSlot::Main
                        && Kind::of(&self.draft.background.path) == Some(Kind::Clip))
                    .then_some(self.draft.background.path.as_str())
                })
                .unwrap_or_default(),
            Target::Wallpaper => &self.draft.background.path,
            Target::Font => &self.text_font_path,
        };
        self.library.dialog = Some(Dialog {
            target,
            catalog,
            base: DraftBase::from_state(self.state.as_ref()),
            card: self.active,
            input: current.to_owned(),
            filter: String::new(),
            selected: None,
            name: String::new(),
            preview: None,
            notice: String::new(),
            pending: None,
        });
    }

    fn use_bookmark(&mut self, target: Target, path: String) -> Result<(), &'static str> {
        let mut next = self.draft.clone();
        match target {
            Target::Card(slot) => {
                let picture = next.cards[self.active]
                    .image
                    .get_or_insert_with(Default::default);
                let other = if slot.is_main() {
                    ImageSlot::Alternate
                } else {
                    ImageSlot::Main
                };
                let root = self.path.parent().unwrap_or(Path::new("."));
                if picture.source(other).is_some_and(|source| {
                    local_path(root, source).is_some_and(|p| {
                        Path::new(&p) == Path::new(&path)
                            || cfg!(windows) && p.eq_ignore_ascii_case(&path)
                    })
                }) {
                    return Err("主图和备用图不能相同。");
                }
                if slot == ImageSlot::Main {
                    if Kind::of(&path) == Some(Kind::Clip)
                        && (picture.temperature_swap.is_some() || picture.gif_speed_role.is_some())
                    {
                        return Err("请先关闭读数切图或 GIF 随风扇转速，再绑定短视频。");
                    }
                    // Each displayed GIF path has one shared timeline. A new
                    // binding must not silently disable another layer's speed.
                    let rate = |p: &ImageCard| {
                        p.gif_speed_role
                            .map(|r| (r, p.gif_speed_bands.unwrap_or_default()))
                    };
                    if Kind::of(&path) == Some(Kind::Gif)
                        && self.draft.cards[self.active].visible
                        && picture.opacity > 0
                        && self
                            .draft
                            .cards
                            .iter()
                            .enumerate()
                            .filter(|(i, c)| *i != self.active && c.visible)
                            .filter_map(|(_, c)| c.image.as_ref())
                            .any(|p| {
                                p.shows_gif()
                                    && root.join(&p.path) == Path::new(&path)
                                    && rate(p) != rate(picture)
                            })
                    {
                        return Err("其他图层正使用此 GIF，请统一风扇绑定和倍速，或选择其他文件。");
                    }
                    picture.path = path;
                } else {
                    picture
                        .temperature_swap
                        .as_mut()
                        .ok_or("请先开启切图。")?
                        .alternate_path = path;
                }
            }
            Target::Wallpaper => next.background.path = path,
            Target::Font => {
                // Does not install, activate, authorize or re-export a font.
                self.text_font_path = path;
                return Ok(());
            }
        }
        next.validate()
            .map_err(|_| "素材与当前切图或动效设置不兼容；未更改设置。")?;
        self.draft = next;
        if let Target::Card(slot) = target {
            self.image_import.reset_slot(slot);
        }
        Ok(())
    }

    pub(super) fn show_asset_library(&mut self, ctx: &egui::Context, paint: Paint) {
        if self
            .library
            .discarded
            .as_ref()
            .is_some_and(|rx| !matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)))
        {
            self.library.discarded = None;
        }
        let Some(mut dialog) = self.library.dialog.take() else {
            return;
        };
        let current = self.can_use_library(dialog.target)
            && self.state.as_ref().is_some_and(|s| dialog.base.matches(s))
            && (!matches!(dialog.target, Target::Card(_)) || dialog.card == self.active)
            && !ctx.input(|i| i.viewport().close_requested());
        if current {
            let root = self.path.parent().unwrap_or(Path::new("."));
            let response = egui::Modal::new(egui::Id::new("local-asset-library"))
                .frame(paint.group(12))
                .show(ctx, |ui| {
                    ui.set_width((ctx.screen_rect().width() - 50.).clamp(230., 490.));
                    ui.set_height((ctx.screen_rect().height() - 65.).clamp(180., 490.));
                    ui.horizontal_wrapped(|u| {
                        u.heading(format!(
                            "素材库 · {} / {LIMIT}",
                            dialog.catalog.entries().len()
                        ));
                        if u.button(CANCEL).clicked() {
                            u.close();
                        }
                    });
                    ui.small("本机收藏只记文件位置，不复制或删除源文件。可跨画布和主题使用。");
                    egui::ScrollArea::vertical()
                        .id_salt("library-controls")
                        .max_height((ctx.screen_rect().height() - 128.).max(120.))
                        .show(ui, |u| {
                            u.add_enabled_ui(dialog.pending.is_none(), |u| {
                                dialog.controls(u, root)
                            });
                            if !dialog.notice.is_empty() {
                                u.small(&dialog.notice);
                            }
                        });
                });
            if !response.should_close() {
                if let Some(path) = dialog.poll(ctx) {
                    match self.use_bookmark(dialog.target, path) {
                        Ok(()) => return,
                        Err(problem) => dialog.notice = problem.into(),
                    }
                }
                self.library.dialog = Some(dialog);
                return;
            }
        }
        self.library.discarded = dialog.pending.map(|job| job.read);
    }
}

#[cfg(test)]
mod tests;
