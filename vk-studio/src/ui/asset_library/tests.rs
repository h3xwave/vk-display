use super::*;
use crate::ui::{
    Card, Job,
    tests::{click, state},
};
use std::{
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};
use vk_core::{config::Config, image_card::TemperatureSwap, ipc::Request};

struct Session {
    ctx: egui::Context,
    app: App,
    jobs: mpsc::Receiver<Job>,
    _sender: mpsc::SyncSender<crate::ui::Output>,
}

impl Session {
    fn start(root: &Path, input: &str) -> Self {
        let (tx, jobs) = mpsc::sync_channel(128);
        let (sender, rx) = mpsc::sync_channel(1);
        let cfg = root.join("studio.toml");
        let mut initial = state("library", 11);
        let mut card = Card::metric(Metric::Image);
        let image = card.image.as_mut().unwrap();
        image.path = input.into();
        image.opacity = 70;
        image.temperature_swap = Some(TemperatureSwap {
            alternate_path: "alt.png".into(),
            ..Default::default()
        });
        initial.config.cards = vec![card];
        initial.config.save(&cfg).unwrap();
        let mut app = App::new(tx, rx, Default::default(), cfg, None);
        app.apply_status(initial);
        Self {
            ctx: egui::Context::default(),
            app,
            jobs,
            _sender: sender,
        }
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1500., 1200.),
                )),
                events,
                ..Default::default()
            },
            |ctx| self.app.draw_workspace(ctx),
        )
    }

    fn position(&mut self, name: &str) -> Option<egui::Pos2> {
        fn find(shape: &egui::Shape, name: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == name => {
                    Some(t.visual_bounding_rect().center())
                }
                egui::Shape::Vec(items) => items.iter().find_map(|item| find(item, name)),
                _ => None,
            }
        }
        self.frame(Vec::new());
        let output = self.frame(Vec::new());
        output
            .shapes
            .iter()
            .find_map(|item| find(&item.shape, name).filter(|p| item.clip_rect.contains(*p)))
    }

    fn press(&mut self, name: &str) {
        let location = self
            .position(name)
            .unwrap_or_else(|| panic!("missing control {name} ({:?})", self.app.error));
        self.frame(click(location));
    }

    fn wait(&mut self) {
        let start = Instant::now();
        while self
            .app
            .library
            .dialog
            .as_ref()
            .is_some_and(|d| d.pending.is_some())
        {
            assert!(start.elapsed() < Duration::from_secs(120));
            thread::sleep(Duration::from_millis(3));
            self.frame(Vec::new());
        }
    }
    fn dialog(&mut self) -> &mut Dialog {
        self.app.library.dialog.as_mut().expect("open library")
    }
    fn assert_unchanged(&self, original: &Config) {
        assert_eq!(self.app.draft, *original);
        assert!(self.jobs.try_iter().all(|j| matches!(j, Job::WakePreview)));
    }
}

fn directory() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "vk-asset-picker-{}",
        vk_core::config::random_id().unwrap()
    ));
    fs::create_dir(&path).unwrap();
    image::RgbaImage::from_pixel(48, 24, image::Rgba([210, 100, 30, 255]))
        .save(path.join("sample.png"))
        .unwrap();
    path
}

#[test]
fn keyboard_filter_hides_previous_choice_and_clear_allows_reselection() {
    let root = directory();
    let amber = root.join("sample.png");
    let blue = root.join("blue.png");
    image::RgbaImage::from_pixel(48, 24, image::Rgba([20, 80, 230, 255]))
        .save(&blue)
        .unwrap();
    let mut s = Session::start(&root, "old.png");
    let before = s.app.draft.clone();
    let mut catalog = Catalog::open(&s.app.path).unwrap();
    for (index, path, name) in [(0, &amber, "Amber"), (1, &blue, "Blue")] {
        assert_eq!(
            catalog.insert(path.to_str().unwrap().into()).unwrap(),
            index
        );
        catalog.rename(index, name).unwrap();
    }
    drop(catalog);
    let index = root.join("studio.toml.assets.json");
    let saved_index = fs::read(&index).unwrap();
    s.press("主图素材库");
    assert!(s.position("清除").is_none());
    s.press("Amber · PNG");
    s.press(PREVIEW);
    s.wait();
    assert!(s.dialog().preview.is_some());

    s.press("搜索素材名称");
    s.frame(vec![egui::Event::Text("bLu".into())]);
    assert_eq!(s.dialog().filter, "bLu");
    assert!(s.dialog().selected.is_none());
    assert!(s.dialog().preview.is_none());
    assert!(s.position("Amber · PNG").is_none());
    assert!(s.position("用作主图").is_none());
    s.assert_unchanged(&before);

    s.press("Blue · PNG");
    s.press("清除");
    assert!(s.dialog().filter.is_empty());
    assert!(s.dialog().selected.is_none());
    assert!(s.position("清除").is_none());
    assert!(s.position("Amber · PNG").is_some());
    assert!(s.position("Blue · PNG").is_some());
    assert_eq!(fs::read(&index).unwrap(), saved_index);
    s.assert_unchanged(&before);

    s.press("Amber · PNG");
    s.press("用作主图");
    s.wait();
    let mut expected = before;
    expected.cards[0].image.as_mut().unwrap().path = amber.to_str().unwrap().into();
    assert_eq!(s.app.draft, expected);
    assert!(amber.is_file() && blue.is_file());
    drop(s);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn actual_gallery_across_workspace_reopen_main_alt_and_wallpaper_without_source_mutation() {
    let root = directory();
    let file = root.join("sample.png");
    let bytes = fs::read(&file).unwrap();
    let mut first = Session::start(&root, "sample.png");
    let initial = first.app.draft.clone();
    first.press("主图素材库");
    first.press(ADD);
    first.wait();
    assert_eq!(first.dialog().selected, Some(0));
    assert!(first.dialog().preview.is_some());
    first.dialog().name = "夕照".into();
    first.press(RENAME);
    first.press(CANCEL);
    assert!(!first.app.library.is_open());
    first.assert_unchanged(&initial);
    drop(first);

    for (button, target) in [
        ("主图素材库", Target::Card(ImageSlot::Main)),
        ("备用图素材库", Target::Card(ImageSlot::Alternate)),
        ("壁纸素材库", Target::Wallpaper),
    ] {
        let mut s = Session::start(&root, "another.png");
        if target == Target::Wallpaper {
            s.app.inspector = Inspector::Background;
        }
        let before = s.app.draft.clone();
        s.press(button);
        s.dialog().filter = "夕".into();
        s.press("夕照 · PNG");
        s.press(PREVIEW);
        s.wait();
        assert!(s.dialog().preview.is_some());
        s.assert_unchanged(&before);
        s.press(action(target));
        s.wait();
        assert!(!s.app.library.is_open());
        let mut expected = before;
        let card = expected.cards[0].image.as_mut().unwrap();
        let path = file.to_str().unwrap().to_owned();
        match target {
            Target::Card(ImageSlot::Main) => card.path = path,
            Target::Card(ImageSlot::Alternate) => {
                card.temperature_swap.as_mut().unwrap().alternate_path = path
            }
            Target::Wallpaper => expected.background.path = path,
            Target::Font => unreachable!(),
        }
        assert_eq!(s.app.draft, expected);
        s.app.pending_since = Some(Instant::now() - Duration::from_millis(100));
        s.frame(Vec::new());
        assert!(s.jobs.try_iter().any(|job| matches!(job,
            Job::DraftUpdate(Request::Update {base: 11, config, ..}) if *config == expected)));
    }

    let mut last = Session::start(&root, "another.png");
    let original = last.app.draft.clone();
    last.press("主图素材库");
    last.press("夕照 · PNG");
    last.press(REMOVE);
    last.press(CANCEL);
    assert!(Catalog::open(&last.app.path).unwrap().entries().is_empty());
    last.assert_unchanged(&original);
    assert_eq!(fs::read(file).unwrap(), bytes);
    drop(last);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn missing_changed_locked_or_cancelled_bookmark_does_not_apply() {
    let root = directory();
    let mut s = Session::start(&root, "sample.png");
    let before = s.app.draft.clone();
    s.press("主图素材库");
    s.press(ADD);
    s.wait();
    fs::remove_file(root.join("sample.png")).unwrap();
    s.press(action(Target::Card(ImageSlot::Main)));
    s.wait();
    assert!(s.dialog().notice.contains("保留原选择"));
    s.assert_unchanged(&before);
    // A late completion after dismissing the dialog cannot apply to the canvas.
    let (tx, read) = mpsc::sync_channel(1);
    s.dialog().pending = Some(Pending {
        path: "not-applied.png".into(),
        action: Action::Apply,
        read,
    });
    s.press(CANCEL);
    assert!(!s.app.library.is_open());
    tx.send(Ok(None)).unwrap();
    s.frame(Vec::new());
    assert!(s.app.library.discarded.is_none());
    s.assert_unchanged(&before);
    s.press("主图素材库");
    // Deliver the completed replacement only after the user switched revisions.
    let (send, read) = mpsc::sync_channel(1);
    s.dialog().pending = Some(Pending {
        path: "not-applied.png".into(),
        action: Action::Apply,
        read,
    });
    send.send(Ok(None)).unwrap();
    s.app.state.as_mut().unwrap().revision += 1;
    s.frame(Vec::new());
    assert!(!s.app.library.is_open());
    s.assert_unchanged(&before);
    s.app.draft.cards[0].locked = true;
    s.app.state.as_mut().unwrap().config = s.app.draft.clone();
    s.app.open_asset_library(Target::Card(ImageSlot::Main));
    assert!(!s.app.library.is_open());
    drop(s);
    fs::remove_dir_all(root).unwrap();
}

#[cfg(windows)]
#[test]
fn actual_gallery_applies_only_a_valid_cached_short_video_without_overwriting_a_rule() {
    const CLIP: &str = "vk-clip-1a23456789abcdef0123456789abcdef.vkwall";
    let root = directory();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
        .encode_image(&image::RgbImage::from_pixel(
            48,
            24,
            image::Rgb([212, 0, 0]),
        ))
        .unwrap();
    let mut cache = b"--ffmpeg\r\n".to_vec();
    for _ in 0..2 {
        cache.extend(
            format!(
                "Content-type: image/jpeg\r\nContent-length: {}\r\n\r\n",
                jpeg.len()
            )
            .bytes(),
        );
        cache.extend(&jpeg);
        cache.extend(b"\r\n--ffmpeg\r\n");
    }
    fs::write(root.join(CLIP), &cache).unwrap();
    let mut s = Session::start(&root, "sample.png");
    let before = s.app.draft.clone();
    s.press("主图素材库");
    assert!(s.dialog().input.ends_with("sample.png"));
    s.dialog().input = CLIP.into();
    s.press(ADD);
    s.wait();
    assert!(s.dialog().preview.is_some());
    s.press("用作短视频");
    s.wait();
    assert!(s.dialog().notice.contains("请先关闭读数切图"));
    s.assert_unchanged(&before);
    s.press(CANCEL);

    // Start with the same saved canvas after the user chose not to use
    // conditional pictures. Then use the real modal, not the apply helper.
    s.app.draft.cards[0]
        .image
        .as_mut()
        .unwrap()
        .temperature_swap = None;
    s.app.state.as_mut().unwrap().config = s.app.draft.clone();
    let before = s.app.draft.clone();
    s.press("主图素材库");
    let label = format!("{} · 短视频", s.dialog().catalog.entries()[0].name);
    s.press(&label);
    fs::write(root.join(CLIP), &cache[..cache.len() - 1]).unwrap();
    s.press("用作短视频");
    s.wait();
    assert!(s.dialog().notice.contains("保留原选择"));
    s.assert_unchanged(&before);

    fs::write(root.join(CLIP), &cache).unwrap();
    s.press("用作短视频");
    s.wait();
    assert!(!s.app.library.is_open());
    let mut expected = before;
    expected.cards[0].image.as_mut().unwrap().path = CLIP.into();
    assert_eq!(s.app.draft, expected);
    s.app.pending_since = Some(Instant::now() - Duration::from_millis(100));
    s.frame(Vec::new());
    assert!(s.jobs.try_iter().any(|job| matches!(job,
        Job::DraftUpdate(Request::Update {base: 11, config, ..}) if *config == expected)));

    assert_eq!(fs::read(root.join(CLIP)).unwrap(), cache);
    drop(s);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn incompatible_pictures_do_not_erase_existing_gif_or_swap_options() {
    let root = directory();
    let mut s = Session::start(&root, "sample.png");
    let before = s.app.draft.clone();
    assert!(
        s.app
            .use_bookmark(Target::Card(ImageSlot::Main), "new.gif".into())
            .is_err()
    );
    assert!(
        s.app
            .use_bookmark(
                Target::Card(ImageSlot::Alternate),
                root.join("sample.png").to_str().unwrap().to_owned()
            )
            .is_err()
    );
    s.assert_unchanged(&before);
    drop(s);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sharing_visible_gifs_preserves_the_existing_timeline_binding() {
    use vk_core::config::FanRole;
    let root = directory();
    let mut s = Session::start(&root, "sample.png");
    s.app.draft.cards[0]
        .image
        .as_mut()
        .unwrap()
        .temperature_swap = None;
    let mut donor = Card::metric(Metric::Image);
    let gif = donor.image.as_mut().unwrap();
    gif.path = "shared.gif".into();
    gif.gif_speed_role = Some(FanRole::Cpu);
    s.app.draft.cards.push(donor);
    let target = Target::Card(ImageSlot::Main);
    let file = root.join("shared.gif").to_str().unwrap().to_owned();
    let before = s.app.draft.clone();
    assert!(s.app.use_bookmark(target, file.clone()).is_err());
    s.assert_unchanged(&before);
    s.app.draft.cards[1].visible = false;
    s.app.use_bookmark(target, file.clone()).unwrap();
    s.app.draft = before.clone();
    let current = s.app.draft.cards[0].image.as_mut().unwrap();
    current.path = "current.gif".into();
    current.gif_speed_role = Some(FanRole::Cpu);
    s.app.use_bookmark(target, file).unwrap();
    assert_eq!(s.app.draft.cards[1], before.cards[1]);
    drop(s);
    fs::remove_dir_all(root).unwrap();
}
