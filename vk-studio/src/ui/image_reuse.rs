//! Offer only already-saved main-image references from this working canvas.
use super::{App, Card, DraftBase, Inspector, Metric, Paint, State, View, egui};
mod lexical;
use lexical::Reference;
use std::path::Path;
use vk_core::image_card::{ImageCard, ImageSlot};

const MAX_CHOICES: usize = 12;
const OPEN: &str = "复用已保存的主图";
const CANCEL: &str = "取消";
const APPLY: &str = "使用所选主图";

#[derive(Clone, PartialEq, Eq)]
struct Choice {
    source: usize,
    path: String,
    label: String,
}

pub(super) struct Picker {
    base: DraftBase,
    target: usize,
    original: Card,
    choices: Vec<Choice>,
    selected: Option<usize>,
}

fn picture_kind(image: &ImageCard) -> Option<&'static str> {
    if image.supports_gif_speed() {
        return Some("GIF");
    }
    if !image.can_pack_main_image() {
        return None;
    }
    image.path.rsplit_once('.').map(|(_, ext)| {
        if ext.eq_ignore_ascii_case("svg") {
            "SVG"
        } else {
            "PNG"
        }
    })
}

fn reference(root: &Path, path: &str) -> Option<Reference> {
    if path.chars().any(char::is_control) || path.split(['/', '\\']).any(|part| part == "..") {
        return None;
    }
    Reference::new(root.join(path))
}

fn saved_choices(cards: &[Card], target: usize, root: &Path, temp: &Path) -> Vec<Choice> {
    if Reference::new(root.to_owned()).is_none() {
        return Vec::new();
    }
    // An incomparable temp path (for example a DOS short alias in %TEMP%)
    // must not hide every saved picture; it only costs the temp exclusion.
    let temp = Reference::new(temp.to_owned());
    let target_image = cards[target].image.as_ref();
    let mut seen = Vec::with_capacity(MAX_CHOICES + 1);
    if let Some(current) = target_image
        .and_then(|image| image.source(ImageSlot::Main))
        .and_then(|path| reference(root, path))
    {
        seen.push(current);
    }
    let alternate =
        if let Some(path) = target_image.and_then(|image| image.source(ImageSlot::Alternate)) {
            // A replacement must leave the existing switch able to select a
            // different picture, even when the two spellings are different.
            let Some(alternate) = reference(root, path) else {
                return Vec::new();
            };
            Some(alternate)
        } else {
            None
        };
    let following_gifs: Vec<_> = cards
        .iter()
        .filter(|card| card.visible && card.metric == Metric::Image)
        .filter_map(|card| card.image.as_ref())
        .filter(|image| image.gif_speed_role.is_some())
        .map(|image| reference(root, &image.path))
        .collect();

    cards
        .iter()
        .enumerate()
        .filter(|(i, card)| *i != target && card.visible && card.metric == Metric::Image)
        .filter_map(|(source, card)| {
            let image = card.image.as_ref()?;
            // Conditional sources and invisible/transparent donors may never
            // have shown their main image. Do not offer their asset slots.
            if image.opacity == 0 || image.temperature_swap.is_some() {
                return None;
            }
            let asset_type = picture_kind(image)?;
            let path = image.source(ImageSlot::Main)?;
            let lexical = reference(root, path)?;
            let under_temp = match &temp {
                Some(temp) => lexical.is_under(temp) != Some(false),
                None => false,
            };
            if under_temp
                || alternate
                    .as_ref()
                    .is_some_and(|path| lexical.equals(path) != Some(false))
                || (asset_type == "GIF"
                    && following_gifs.iter().any(|path| {
                        path.as_ref().and_then(|path| lexical.equals(path)) != Some(false)
                    }))
            {
                return None;
            }
            // Keep the target's own picture properties. Rather than discard a
            // setting or change a donor's shared GIF clock, skip incompatible choices.
            if target_image.is_some_and(|target| {
                (target.temperature_swap.is_some() && asset_type == "GIF")
                    || target.gif_speed_role.is_some()
            }) {
                return None;
            }
            let leaf = path.rsplit(['/', '\\']).next()?.trim();
            if leaf.is_empty() || seen.iter().any(|path| lexical.equals(path) != Some(false)) {
                return None;
            }
            seen.push(lexical);
            let mut filename: String = leaf.chars().take(48).collect();
            if leaf.chars().count() > 48 {
                filename.push('…');
            }
            Some(Choice {
                source,
                path: path.to_owned(),
                label: format!("{filename} · {asset_type} · 第 {} 层", source + 1),
            })
        })
        .take(MAX_CHOICES)
        .collect()
}

impl App {
    fn reuse_scope(&self) -> Option<&State> {
        if !self.online
            || self.monitor
            || self.clean
            || self.view != View::Canvas
            || self.inspector != Inspector::Card
            || self.inflight
            || self.pending_since.is_some()
            || self.awaiting_persistence.is_some()
            || self.draft_conflicted()
            || self.image_import.busy()
        {
            return None;
        }
        let target = self.draft.cards.get(self.active)?;
        if target.locked || target.metric != Metric::Image {
            return None;
        }
        self.state.as_ref().filter(|state| {
            // Nothing from a theme audition, a pending import, or a draft-only
            // path can be carried into a saved working layout.
            state.persisted && state.config == self.draft
        })
    }

    fn image_choices(&self) -> Vec<Choice> {
        let Some(state) = self.reuse_scope() else {
            return Vec::new();
        };
        let root = self
            .path
            .parent()
            .filter(|root| !root.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let (Ok(root), Ok(temp)) = (
            std::path::absolute(root),
            std::path::absolute(std::env::temp_dir()),
        ) else {
            return Vec::new();
        };
        saved_choices(&state.config.cards, self.active, &root, &temp)
    }

    pub(super) fn image_reuse_entry(&mut self, ui: &mut egui::Ui) {
        let choices = self.image_choices();
        if ui
            .add_enabled(!choices.is_empty(), egui::Button::new(OPEN))
            .on_disabled_hover_text("需要已保存的当前画布，以及另一个可复用的可见主图。")
            .clicked()
            && let Some(state) = self.reuse_scope()
        {
            self.image_reuse = Some(Picker {
                base: DraftBase::from_state(Some(state)),
                target: self.active,
                original: self.draft.cards[self.active].clone(),
                choices,
                selected: None,
            });
        }
    }

    fn picker_matches(&self, picker: &Picker) -> bool {
        self.active == picker.target
            && self.draft.cards.get(picker.target) == Some(&picker.original)
            && self
                .reuse_scope()
                .is_some_and(|state| picker.base.matches(state))
    }

    pub(super) fn prune_image_reuse(&mut self) {
        if self
            .image_reuse
            .as_ref()
            .is_some_and(|picker| !self.picker_matches(picker))
        {
            self.image_reuse = None;
        }
    }

    pub(super) fn show_image_reuse(&mut self, ctx: &egui::Context, paint: Paint) {
        self.prune_image_reuse();
        let Some(mut picker) = self.image_reuse.take() else {
            return;
        };
        if ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        let response = egui::Modal::new(egui::Id::new("reuse-saved-main-image"))
            .frame(paint.group(12))
            .show(ctx, |u| {
                let screen = ctx.screen_rect();
                u.set_width((screen.width() - 42.).clamp(180., 410.));
                u.heading(OPEN);
                u.small(
                    "只引用当前画布另一图层的已保存主图。这个选择器不扫描、导入、复制或重导素材。",
                );
                egui::ScrollArea::vertical()
                    .max_height((screen.height() - 160.).clamp(65., 235.))
                    .show(u, |u| {
                        for (i, choice) in picker.choices.iter().enumerate() {
                            u.selectable_value(&mut picker.selected, Some(i), &choice.label);
                        }
                    });
                u.horizontal(|u| {
                    if u.button(CANCEL).clicked() {
                        u.close();
                    }
                    u.add_enabled(picker.selected.is_some(), egui::Button::new(APPLY))
                        .clicked()
                })
                .inner
            });
        if response.should_close() {
            return;
        }
        if response.inner {
            if self.picker_matches(&picker)
                && let Some(choice) = picker.selected.and_then(|i| picker.choices.get(i))
                && self.image_choices().contains(choice)
            {
                let mut next = self.draft.clone();
                let picture = next.cards[picker.target]
                    .image
                    .get_or_insert_with(Default::default);
                picture.path.clone_from(&choice.path);
                if next.validate().is_ok() {
                    self.draft = next;
                    // Do not enqueue a reload or touch the filesystem. The
                    // normal draft/revision pipeline applies this one reference.
                    self.image_import.reset_main_slot_input();
                }
            }
        } else {
            self.image_reuse = Some(picker);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Job, tests::state};
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };
    use vk_core::image_card::TemperatureSwap;
    use vk_core::ipc::Request;

    fn synthetic_root() -> &'static Path {
        Path::new(if cfg!(windows) {
            r"C:\vk-synthetic-workspace"
        } else {
            "/vk-synthetic-workspace"
        })
    }

    fn picture(path: &str) -> Card {
        Card {
            image: Some(ImageCard {
                path: path.into(),
                ..ImageCard::default()
            }),
            ..Card::metric(Metric::Image)
        }
    }

    #[test]
    fn image_reuse_keeps_choices_when_the_temp_path_cannot_be_compared() {
        let cards = vec![picture("existing.png"), picture("approved/main.png")];
        let items = saved_choices(&cards, 0, synthetic_root(), Path::new("RUNNER~1"));
        assert_eq!(
            items.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(),
            ["approved/main.png"]
        );
    }

    #[test]
    fn image_reuse_offers_only_bounded_distinct_authorized_main_references() {
        let mut cards = vec![
            picture("existing.png"),
            picture("approved/main.png"),
            picture("approved/./main.png"),
            picture("other/main.png"),
            picture("existing.png"),
            picture("approved/hidden.png"),
            picture("approved/transparent.png"),
            picture("conditional.png"),
            picture("temporary/from-import.png"),
            picture("../outside.png"),
            picture("https://example.invalid/unapproved.png"),
            picture("unsupported.webp"),
            picture("already-visible.gif"),
            picture("fan-tracked.gif"),
        ];
        cards[5].visible = false;
        cards[6].image.as_mut().unwrap().opacity = 0;
        cards[7].image.as_mut().unwrap().temperature_swap = Some(TemperatureSwap {
            alternate_path: "alternate-only.png".into(),
            ..TemperatureSwap::default()
        });
        cards[13].image.as_mut().unwrap().gif_speed_role = Some(vk_core::config::FanRole::Cpu);
        let root = synthetic_root();
        let temp = root.join("temporary");
        let items = saved_choices(&cards, 0, root, &temp);
        assert_eq!(
            items.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(),
            ["approved/main.png", "other/main.png", "already-visible.gif"]
        );
        assert_eq!(items[0].label, "main.png · PNG · 第 2 层");
        assert_eq!(items[1].label, "main.png · PNG · 第 4 层");
        assert!(
            !items
                .iter()
                .any(|v| v.label.contains("approved") || v.label.contains('/'))
        );
        for n in 0..MAX_CHOICES {
            cards.push(picture(&format!("bounded-{n}.png")));
        }
        assert_eq!(saved_choices(&cards, 0, root, &temp).len(), MAX_CHOICES);
    }

    #[test]
    fn image_reuse_distinguishes_primary_choices_from_the_targets_alternate() {
        let root = synthetic_root();
        let temp = root.join("temporary");
        let mut cards = vec![
            picture("existing.png"),
            picture("assets/backup.png"),
            picture("assets/Backup.png"),
            picture("assets/backup-final.png"),
        ];
        cards[0].image.as_mut().unwrap().temperature_swap = Some(TemperatureSwap {
            alternate_path: "assets/./backup.png".into(),
            ..TemperatureSwap::default()
        });
        let items = saved_choices(&cards, 0, root, &temp);
        let paths: Vec<_> = items.iter().map(|choice| choice.path.as_str()).collect();
        if cfg!(windows) {
            assert_eq!(paths, ["assets/backup-final.png"]);
        } else {
            assert_eq!(paths, ["assets/Backup.png", "assets/backup-final.png"]);
        }
    }

    #[cfg(windows)]
    #[test]
    fn image_reuse_matches_plain_windows_components_with_ordinal_case() {
        let root = synthetic_root();
        let temp = Path::new(r"c:\VK-SYNTHETIC-WORKSPACE\TémP");
        let cards = [
            picture("existing.png"),
            picture(r"TÉMP\sample.png"),
            picture("C:/vk-synthetic-workspace/témp/another.png"),
            picture(r"Témp Library\logo.png"),
            picture("c:/VK-SYNTHETIC-WORKSPACE/TÉMP LIBRARY/./LOGO.PNG"),
            picture("Album privé/ordinary picture.png"),
        ];
        let items = saved_choices(&cards, 0, root, temp);
        let paths: Vec<_> = items.iter().map(|choice| choice.path.as_str()).collect();
        assert_eq!(
            paths,
            [r"Témp Library\logo.png", "Album privé/ordinary picture.png"]
        );
    }

    fn app() -> (
        App,
        mpsc::Receiver<Job>,
        mpsc::SyncSender<crate::ui::Output>,
    ) {
        let (tx, requests) = mpsc::sync_channel(8);
        let (responses, rx) = mpsc::sync_channel(1);
        let mut app = App::new(
            tx,
            rx,
            Default::default(),
            synthetic_root().join("layout.toml"),
            None,
        );
        let mut backend = state("saved-workspace", 31);
        let mut target = picture("target.png");
        let style = target.image.as_mut().unwrap();
        style.opacity = 70;
        style.scale = 95;
        style.tint = Some([40, 50, 60]);
        style.temperature_swap = Some(TemperatureSwap {
            alternate_path: "existing-private-directory/./backup.png".into(),
            ..TemperatureSwap::default()
        });
        backend.config.cards = vec![
            target,
            picture("existing-private-directory/sample.png"),
            picture("existing-private-directory/backup.png"),
        ];
        backend.persisted = true;
        app.apply_status(backend);
        (app, requests, responses)
    }

    fn find(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                Some(text.visual_bounding_rect().center())
            }
            egui::Shape::Vec(items) => items.iter().find_map(|item| find(item, label)),
            _ => None,
        }
    }

    fn frame(ctx: &egui::Context, app: &mut App, events: Vec<egui::Event>) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1160., 920.),
                )),
                events,
                ..Default::default()
            },
            |ctx| app.draw_workspace(ctx),
        )
    }

    fn position(ctx: &egui::Context, app: &mut App, label: &str) -> Option<egui::Pos2> {
        frame(ctx, app, Vec::new())
            .shapes
            .iter()
            .find_map(|item| find(&item.shape, label).filter(|p| item.clip_rect.contains(*p)))
    }

    fn click(ctx: &egui::Context, app: &mut App, label: &str) {
        let pos = position(ctx, app, label).unwrap_or_else(|| panic!("missing {label}"));
        let press = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        frame(ctx, app, vec![egui::Event::PointerMoved(pos), press(true)]);
        frame(ctx, app, vec![press(false)]);
    }

    fn only_wakes(requests: &mpsc::Receiver<Job>) {
        assert!(
            requests
                .try_iter()
                .all(|job| matches!(job, Job::WakePreview)),
            "choosing an item must not reload or submit in the background"
        );
    }

    #[test]
    fn image_reuse_actual_egui_pick_then_confirm_flows_through_the_existing_draft_revision() {
        let (mut app, requests, _responses) = app();
        let ctx = egui::Context::default();
        let before = app.draft.clone();
        click(&ctx, &mut app, OPEN);
        assert!(position(&ctx, &mut app, "backup.png · PNG · 第 3 层").is_none());
        click(&ctx, &mut app, "sample.png · PNG · 第 2 层");
        assert_eq!(app.draft, before);
        only_wakes(&requests);
        click(&ctx, &mut app, CANCEL);
        assert_eq!(app.draft, before);
        assert!(app.image_reuse.is_none());
        only_wakes(&requests);

        click(&ctx, &mut app, OPEN);
        click(&ctx, &mut app, "sample.png · PNG · 第 2 层");
        click(&ctx, &mut app, APPLY);
        let mut expected = before;
        expected.cards[0].image.as_mut().unwrap().path =
            "existing-private-directory/sample.png".into();
        assert_eq!(app.draft, expected);
        assert!(app.image_reuse.is_none());
        let synthetic_config = std::env::temp_dir().join(format!(
            "vk-reuse-config-{}.toml",
            vk_core::config::random_id().unwrap()
        ));
        std::fs::write(&synthetic_config, app.draft.to_toml().unwrap()).unwrap();
        let same_format = super::super::Config::load(&synthetic_config).unwrap();
        std::fs::remove_file(synthetic_config).unwrap();
        assert_eq!(same_format, expected);
        assert!(app.pending_since.is_some());
        // Allow only the normal debounced configuration request to advance.
        app.pending_since = Some(Instant::now() - Duration::from_millis(100));
        frame(&ctx, &mut app, Vec::new());
        let mut changes = requests
            .try_iter()
            .filter(|job| !matches!(job, Job::WakePreview));
        assert!(matches!(
            changes.next(),
            Some(Job::DraftUpdate(Request::Update { instance, base: 31, config, .. }))
                if instance == "saved-workspace" && *config == expected
        ));
        assert!(changes.next().is_none());
    }

    #[test]
    fn image_reuse_closes_stale_or_locked_dialog_without_moving_any_reference() {
        for operation in [0, 1, 2, 3, 4, 5] {
            let (mut app, requests, _responses) = app();
            let ctx = egui::Context::default();
            click(&ctx, &mut app, OPEN);
            click(&ctx, &mut app, "sample.png · PNG · 第 2 层");
            match operation {
                0 => app.active = 1,
                1 => app.draft.cards[0].locked = true,
                2 => app.state.as_mut().unwrap().revision += 1,
                3 => app.state.as_mut().unwrap().persisted = false,
                4 => app.draft.cards[1].image.as_mut().unwrap().path = "not-saved.png".into(),
                _ => {
                    app.draft.cards[0]
                        .image
                        .as_mut()
                        .unwrap()
                        .temperature_swap
                        .as_mut()
                        .unwrap()
                        .alternate_path = "existing-private-directory/sample.png".into();
                    let state = app.state.as_mut().unwrap();
                    state.config = app.draft.clone();
                    state.revision += 1;
                }
            }
            let expected = app.draft.clone();
            assert!(position(&ctx, &mut app, APPLY).is_none());
            assert!(app.image_reuse.is_none());
            assert_eq!(app.draft, expected);
            only_wakes(&requests);
        }
    }
}
