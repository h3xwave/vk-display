use super::*;
use crate::ui::{Job, Output, tests::state};
use egui::{Event, FullOutput, Pos2, Rect, Vec2, vec2};
use std::{fs, sync::mpsc};

struct Fixture {
    app: App,
    ctx: egui::Context,
    jobs: mpsc::Receiver<Job>,
    results: mpsc::SyncSender<Output>,
    window: Vec2,
    directory: PathBuf,
}

impl Fixture {
    fn new(window: Vec2, online: bool) -> Self {
        let directory = std::env::temp_dir().join(format!(
            "vk-diagnostics-ui-test-{}",
            vk_core::config::random_id().unwrap()
        ));
        fs::create_dir(&directory).unwrap();
        let (tx, jobs) = mpsc::sync_channel(8);
        let (results, read) = mpsc::sync_channel(1);
        let mut app = App::new(
            tx,
            read,
            Default::default(),
            directory.join("synthetic.toml"),
            None,
        );
        let mut backend = state("private-test-instance", 7);
        backend.device = "private-test-hardware".into();
        backend.daemon_version = Some(vk_core::VERSION.into());
        backend.effective_fps = 19.04;
        backend.new_frame_fps = Some(3.0);
        app.apply_status(backend);
        app.online = online;
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        if let Some(font) = vk_core::monitor::fonts()
            .into_iter()
            .find_map(|path| fs::read(path).ok())
        {
            fonts.font_data.insert(
                "diagnostics-test".into(),
                egui::FontData::from_owned(font).into(),
            );
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .push("diagnostics-test".into());
        }
        ctx.set_fonts(fonts);
        let mut fixture = Self {
            app,
            ctx,
            jobs,
            results,
            window,
            directory,
        };
        fixture.frame(vec![]);
        fixture
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.window)),
                events,
                ..Default::default()
            },
            |ctx| self.app.draw_workspace(ctx),
        )
    }

    fn click(&mut self, predicate: impl Fn(&str) -> bool) {
        let output = self.frame(vec![]);
        let pos = visible_text(&output, predicate).expect("the target button is visible");
        let pointer = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(vec![Event::PointerMoved(pos), pointer(true)]);
        self.frame(vec![pointer(false)]);
    }

    fn open_preview(&mut self) {
        self.click(|s| s == "版本 / 诊断" || s.starts_with("Studio "));
        let menu = self.frame(vec![]);
        assert!(visible_text(&menu, |s| s == "复制诊断摘要").is_some());
        self.click(|s| s == OPEN);
        let output = self.frame(vec![]);
        assert!(visible_text(&output, |s| s == TITLE).is_some());
        assert!(visible_text(&output, |s| s.contains("不是实体屏回读")).is_some());
    }

    fn context_request(&self) -> ContextRequest {
        self.jobs
            .try_iter()
            .find_map(|job| match job {
                Job::DiagnosticContext(context) => Some(context),
                _ => None,
            })
            .expect("explicit opt-in queued the dedicated context request")
    }

    fn choose_path(&mut self, path: &Path) {
        self.click(|s| s == PATH_HINT);
        self.frame(vec![Event::Text(path.to_str().unwrap().to_owned())]);
        assert_eq!(
            self.app.diagnostic_preview.as_ref().unwrap().destination,
            path.to_str().unwrap()
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

fn visible_text(output: &FullOutput, predicate: impl Fn(&str) -> bool) -> Option<Pos2> {
    fn search(s: &egui::Shape, clip: Rect, predicate: &impl Fn(&str) -> bool) -> Option<Pos2> {
        match s {
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| search(s, clip, predicate)),
            egui::Shape::Text(text) if predicate(&text.galley.job.text) => {
                let visible = text.visual_bounding_rect().intersect(clip);
                visible.is_positive().then(|| visible.center())
            }
            _ => None,
        }
    }

    output
        .shapes
        .iter()
        .find_map(|s| search(&s.shape, s.clip_rect, &predicate))
}

#[test]
fn actual_compact_menu_previews_frozen_bytes_and_saves_only_after_click() {
    // 700×540 at 150% UI scale is effectively a 467×360 logical viewport.
    let mut f = Fixture::new(vec2(467., 360.), true);
    let before = f.app.draft.clone();
    let existing = f.directory.join("already.json");
    fs::write(&existing, b"do not overwrite").unwrap();
    let destination = f.directory.join("saved.json");
    f.open_preview();
    let before_bytes = f.app.diagnostic_preview.as_ref().unwrap().json.clone();
    let preview_frame = f.frame(vec![]);
    assert!(visible_text(&preview_frame, |s| s == before_bytes).is_some());
    assert!(before_bytes.contains("\"submitted_fps\": 19.0"));
    assert!(!before_bytes.contains("private-test"));

    f.app.state.as_mut().unwrap().effective_fps = 61.;
    f.choose_path(&destination);
    assert!(
        !destination.exists(),
        "typing the destination must not save"
    );
    f.click(|s| s == SAVE);
    assert_eq!(fs::read(&destination).unwrap(), before_bytes.as_bytes());
    let saved = f.frame(vec![]);
    assert!(visible_text(&saved, |s| s == "已保存当前快照。").is_some());

    let preview = f.app.diagnostic_preview.as_mut().unwrap();
    preview.destination = existing.to_str().unwrap().into();
    f.click(|s| s == SAVE);
    assert_eq!(fs::read(&existing).unwrap(), b"do not overwrite");
    let rejected = f.frame(vec![]);
    assert!(visible_text(&rejected, |s| s == SaveError::Exists.label()).is_some());
    assert_eq!(f.app.draft, before);
    assert!(f.jobs.try_iter().all(|job| matches!(job, Job::WakePreview)));
}

#[test]
fn offline_preview_closes_without_writing_even_with_a_path_entered() {
    let mut f = Fixture::new(vec2(700., 540.), false);
    let destination = f.directory.join("cancelled.zip");
    f.open_preview();
    let frozen = &f.app.diagnostic_preview.as_ref().unwrap().json;
    assert!(frozen.contains("\"daemon_connected\": false"));
    assert!(!frozen.contains("\"backend\""));
    f.choose_path(&destination);
    f.click(|s| s == CLOSE);
    assert!(f.app.diagnostic_preview.is_none());
    assert!(!destination.exists());
    assert!(fs::read_dir(&f.directory).unwrap().next().is_none());
    assert!(f.jobs.try_iter().all(|job| matches!(job, Job::WakePreview)));
}

#[test]
fn direct_urls_unc_paths_and_other_non_json_targets_are_rejected_without_opening() {
    for invalid in [
        "relative.json",
        "https://example.test/report.json",
        "//server/share/report.json",
        "\\\\server\\share\\report.json",
        "\\\\?\\GLOBALROOT\\Device\\NamedPipe\\report.json",
        "/tmp/report.toml",
        "/tmp/output:stream.json",
        "/tmp/\nreport.json",
    ] {
        assert_eq!(
            local_destination(invalid),
            Err(SaveError::LocalJson),
            "{invalid}"
        );
    }
}

#[test]
fn escape_with_location_entered_does_not_save() {
    let mut fixture = Fixture::new(vec2(467., 360.), true);
    let destination = fixture.directory.join("escape-only.json");
    fixture.open_preview();
    fixture.choose_path(&destination);
    fixture.frame(vec![Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    assert!(fixture.app.diagnostic_preview.is_none());
    assert!(!destination.exists());
    assert!(
        fixture
            .jobs
            .try_iter()
            .all(|job| matches!(job, Job::WakePreview))
    );
}

#[cfg(unix)]
#[test]
fn exclusive_creation_refuses_an_existing_final_symlink() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new(vec2(700., 540.), false);
    for existing in [false, true] {
        let target = fixture.directory.join(format!("target-{existing}.json"));
        let link = fixture.directory.join(format!("link-{existing}.json"));
        if existing {
            fs::write(&target, b"synthetic original bytes").unwrap();
        }
        symlink(&target, &link).unwrap();
        let mut preview = Preview::capture(false, None).unwrap();
        preview.destination = link.to_str().unwrap().to_owned();
        assert_eq!(preview.save(), Err(SaveError::Exists));
        if existing {
            assert_eq!(fs::read(&target).unwrap(), b"synthetic original bytes");
        } else {
            assert!(!target.exists());
        }
        assert_eq!(fs::read_link(&link).unwrap(), target);
    }
}

#[test]
fn parent_guard_stops_before_any_descendant_lookup() {
    let link = if cfg!(windows) {
        Path::new(r"C:\one\linked")
    } else {
        Path::new("/one/linked")
    };
    let mut visited = Vec::new();
    assert_eq!(
        check_parent_chain(&link.join("must-not-visit"), |p| {
            visited.push(p.to_path_buf());
            if p == link {
                Err(SaveError::LinkedLocation)
            } else {
                Ok(())
            }
        }),
        Err(SaveError::LinkedLocation)
    );
    assert_eq!(visited.len(), 3);
    assert_eq!(visited.last().unwrap(), link);

    visited.clear();
    assert_eq!(
        check_parent_chain(&link.join("..").join("new"), |p| {
            visited.push(p.to_path_buf());
            Ok(())
        }),
        Err(SaveError::LocalJson)
    );
    assert!(
        visited.is_empty(),
        "reject traversal before examining any parent"
    );
}

#[cfg(unix)]
#[test]
fn parent_guard_does_not_follow_a_real_local_directory_link() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new(vec2(700., 540.), false);
    let target = fixture.directory.join("real");
    fs::create_dir_all(target.join("child")).unwrap();
    let link = fixture.directory.join("link");
    symlink(&target, &link).unwrap();
    assert_eq!(
        check_parent_chain(&link.join("child"), plain_directory),
        Err(SaveError::LinkedLocation)
    );
    assert_eq!(
        check_parent_chain(&target.join("child"), plain_directory),
        Ok(())
    );
    assert_eq!(fs::read_link(link).unwrap(), target);
}

#[test]
fn actual_zip_button_saves_only_the_frozen_preview_and_refuses_replacement() {
    let mut f = Fixture::new(vec2(467., 360.), true);
    let destination = f.directory.join("synthetic.zip");
    f.open_preview();
    let frozen = f.app.diagnostic_preview.as_ref().unwrap().json.clone();
    f.app.state.as_mut().unwrap().effective_fps = 61.;

    f.choose_path(&destination);
    assert!(!destination.exists());
    f.click(|s| s == SAVE_ZIP);
    let bytes = fs::read(&destination).unwrap();
    assert_eq!(&bytes[..4], b"PK\x03\x04");
    let length = u32::from_le_bytes(bytes[18..22].try_into().unwrap()) as usize;
    let name_length = u16::from_le_bytes(bytes[26..28].try_into().unwrap()) as usize;
    assert_eq!(&bytes[30..30 + name_length], b"diagnostic.json");
    assert_eq!(
        &bytes[30 + name_length..30 + name_length + length],
        frozen.as_bytes()
    );
    assert!(!String::from_utf8_lossy(&bytes).contains("private-test"));

    f.click(|s| s == SAVE_ZIP);
    assert_eq!(fs::read(&destination).unwrap(), bytes);
    let rejected = f.frame(vec![]);
    assert!(visible_text(&rejected, |s| s == SaveError::Exists.label()).is_some());
    assert_eq!(f.directory.read_dir().unwrap().count(), 1);
    assert!(f.jobs.try_iter().all(|job| matches!(job, Job::WakePreview)));
}

fn stored_entries(mut bytes: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut entries = Vec::new();
    while bytes.starts_with(b"PK\x03\x04") {
        let length = u32::from_le_bytes(bytes[18..22].try_into().unwrap()) as usize;
        let name_length = u16::from_le_bytes(bytes[26..28].try_into().unwrap()) as usize;
        let start = 30 + name_length;
        entries.push((&bytes[30..start], &bytes[start..start + length]));
        bytes = &bytes[start + length..];
    }
    assert!(bytes.starts_with(b"PK\x01\x02"));
    entries
}

#[test]
fn zip_context_is_explicit_previewed_and_bound_to_the_same_daemon() {
    let mut f = Fixture::new(vec2(467., 360.), true);
    f.open_preview();
    assert!(f.jobs.try_iter().all(|job| matches!(job, Job::WakePreview)));
    f.click(|s| s == INCLUDE_CONTEXT);
    let request = f.context_request();
    assert_eq!(request.instance, "private-test-instance");
    assert_eq!(
        f.app.diagnostic_preview.as_ref().unwrap().save_zip(),
        Err(SaveError::ContextPending)
    );
    let counts = RecentEventCounts {
        daemon_started: 1,
        device_fault_observed: 2,
        ..RecentEventCounts::default()
    };
    f.results
        .send(Output::DiagnosticContext(
            request.finish(Some(counts)).unwrap(),
        ))
        .unwrap();
    let frame = f.frame(vec![]);
    assert!(visible_text(&frame, |s| s.contains("设备故障 2")).is_some());
    let preview = f.app.diagnostic_preview.as_ref().unwrap().json.clone();

    let zip = f.directory.join("with-counts.zip");
    f.choose_path(&zip);
    f.click(|s| s == SAVE_ZIP);
    let bytes = fs::read(zip).unwrap();
    let entries = stored_entries(&bytes);
    assert_eq!(entries.len(), 3);
    assert_eq!(
        entries[0],
        (b"diagnostic.json".as_slice(), preview.as_bytes())
    );
    assert_eq!(
        entries[2],
        (
            b"event_counts.json".as_slice(),
            counts.to_pretty_json().unwrap().as_bytes()
        )
    );
    assert!(!String::from_utf8_lossy(&bytes).contains("private-test"));

    let json = f.directory.join("still-original.json");
    f.app.diagnostic_preview.as_mut().unwrap().destination = json.to_str().unwrap().into();
    f.click(|s| s == SAVE);
    assert_eq!(fs::read(json).unwrap(), preview.as_bytes());
}

#[test]
fn unchecking_discards_late_results_and_recovers_the_exact_default_zip() {
    let mut f = Fixture::new(vec2(570., 420.), true);
    f.open_preview();
    let default = f.directory.join("default.zip");
    f.choose_path(&default);
    f.click(|s| s == SAVE_ZIP);
    let expected = fs::read(default).unwrap();

    f.click(|s| s == INCLUDE_CONTEXT);
    let request = f.context_request();
    let live = Arc::clone(&request.live);
    let late = request
        .finish(Some(RecentEventCounts {
            device_fault_observed: 3,
            ..RecentEventCounts::default()
        }))
        .unwrap();
    f.click(|s| s == INCLUDE_CONTEXT);
    assert!(!live.load(Ordering::Acquire));
    f.results.send(Output::DiagnosticContext(late)).unwrap();
    f.frame(vec![]);
    let after = f.directory.join("cancelled-context.zip");
    f.app.diagnostic_preview.as_mut().unwrap().destination = after.to_str().unwrap().into();
    f.click(|s| s == SAVE_ZIP);
    assert_eq!(fs::read(after).unwrap(), expected);
}

#[test]
fn older_or_unavailable_daemon_does_not_make_the_zip_unusable() {
    let mut f = Fixture::new(vec2(467., 360.), true);
    f.open_preview();
    f.click(|s| s == INCLUDE_CONTEXT);
    let request = f.context_request();
    f.results
        .send(Output::DiagnosticContext(request.finish(None).unwrap()))
        .unwrap();
    let output = f.frame(vec![]);
    assert!(visible_text(&output, |s| s == CONTEXT_UNAVAILABLE).is_some());
    assert!(f.app.online);
    let destination = f.directory.join("old-daemon.zip");
    f.choose_path(&destination);
    f.click(|s| s == SAVE_ZIP);
    let bytes = fs::read(destination).unwrap();
    assert_eq!(stored_entries(&bytes).len(), 2);
}

#[test]
fn switching_daemon_before_opt_in_sends_no_context_request() {
    let mut f = Fixture::new(vec2(570., 420.), true);
    f.open_preview();
    f.app.state.as_mut().unwrap().instance = "another-synthetic-run".into();
    f.click(|s| s == INCLUDE_CONTEXT);
    assert!(f.jobs.try_iter().all(|job| matches!(job, Job::WakePreview)));
    assert!(matches!(
        f.app.diagnostic_preview.as_ref().unwrap().context,
        ContextSelection::Unavailable
    ));
}
