use super::*;
use vk_core::ipc::PageRotationStatus;

struct Editor {
    app: App,
    ctx: egui::Context,
    jobs: mpsc::Receiver<Job>,
    viewport: egui::Vec2,
}

impl Editor {
    fn new() -> Self {
        let (tx, jobs) = mpsc::sync_channel(12);
        let (_, read) = mpsc::sync_channel(1);
        let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
        let mut state = super::super::tests::state("rotation-unit", 9);
        state.page_rotation = Some(PageRotationStatus {
            held: false,
            ready: false,
            foreground_presented: false,
        });
        app.apply_status(state);
        let ctx = egui::Context::default();
        if let Some(bytes) = fonts().into_iter().find_map(|p| std::fs::read(p).ok()) {
            let mut defs = FontDefinitions::default();
            defs.font_data
                .insert("rotation-cjk".into(), FontData::from_owned(bytes).into());
            defs.families
                .entry(FontFamily::Proportional)
                .or_default()
                .push("rotation-cjk".into());
            ctx.set_fonts(defs);
        }
        Paint::from(true, 0).apply(&ctx, true);
        Self {
            app,
            ctx,
            jobs,
            viewport: egui::vec2(1160., 810.),
        }
    }

    fn draw(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.viewport)),
                events,
                ..Default::default()
            },
            |ctx| self.app.draw_workspace(ctx),
        )
    }

    fn locate(&mut self, label: &str) -> Option<egui::Pos2> {
        self.draw(vec![])
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    let pos = t.pos + t.galley.size() / 2.;
                    shape.clip_rect.contains(pos).then_some(pos)
                }
                _ => None,
            })
    }

    fn click(&mut self, label: &str) {
        self.draw(vec![]);
        let pos = self
            .locate(label)
            .unwrap_or_else(|| panic!("{label} missing"));
        self.click_pos(pos);
    }

    fn click_pos(&mut self, pos: egui::Pos2) {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        self.draw(vec![egui::Event::PointerMoved(pos)]);
        self.draw(vec![button(true)]);
        self.draw(vec![button(false)]);
    }

    fn paint_frame(&mut self, page: Option<&str>) {
        let target = PreviewTarget {
            stream: self.app.preview_stream,
            output: false,
        };
        let mut pixels = vec![255; RGBA_BYTES];
        assert!(
            self.app
                .preview
                .offer_frame(target, page.map(str::to_owned), &mut pixels)
        );
        self.draw(vec![]);
    }

    fn read_hold(&mut self, expected: bool) {
        let job = self
            .jobs
            .try_iter()
            .find(|j| !matches!(j, Job::WakePreview));
        let Some(Job::Request(Request::HoldPageRotation {
            instance,
            base,
            hold,
        })) = job
        else {
            panic!("missing explicit revision-checked rotation command");
        };
        assert_eq!(instance, "rotation-unit");
        assert_eq!(base, 9);
        assert_eq!(hold, expected);
        assert!(self.jobs.try_iter().all(|j| matches!(j, Job::WakePreview)));
    }
}

#[test]
fn device_controls_choose_an_explicit_order_and_edit_only_the_rotation_plan() {
    let mut editor = Editor::new();
    let before = editor.app.draft.clone();
    editor.click("设备与自检");
    assert_eq!(editor.app.view, View::Device);
    editor.click("画布页轮播");
    editor.click("双大卡");
    editor.click("全能监控");
    assert!(editor.locate("每页停留（秒）").is_some());
    editor.click("30");
    let key = |key, modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    editor.draw(vec![
        key(egui::Key::A, egui::Modifiers::COMMAND),
        egui::Event::Text("45".into()),
    ]);
    editor.draw(vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    editor.click("启用定时轮播");
    let plan = &editor.app.draft.page_rotation;
    assert!(plan.enabled);
    assert_eq!(plan.pages, ["双大卡", "全能监控"]);
    assert_eq!(plan.interval_secs, 45);
    let mut without_rotation = editor.app.draft.clone();
    without_rotation.page_rotation = before.page_rotation.clone();
    assert_eq!(before, without_rotation);
    assert!(editor.jobs.try_iter().all(|j| matches!(
        j,
        Job::WakePreview
            | Job::DraftUpdate(Request::Update { .. })
            | Job::Request(Request::SensorPage { .. })
    )));
}

#[test]
fn previous_daemon_status_leaves_rotation_settings_unavailable() {
    let mut editor = Editor::new();
    let mut status = editor.app.state.as_ref().unwrap().clone();
    status.page_rotation = None;
    editor.app.apply_status(status);
    editor.click("设备与自检");
    editor.click("画布页轮播");
    assert!(editor.locate("需连接支持轮播的新版后台。").is_some());
    assert!(editor.locate("启用定时轮播").is_none());
    assert!(!editor.app.draft.page_rotation.enabled);
}

#[test]
fn canvas_uses_the_frame_tag_not_lagging_status_to_gate_mouse_and_hold() {
    for viewport in [egui::vec2(1160., 810.), egui::vec2(470., 410.)] {
        verify_frame_tag(viewport);
    }
}

fn verify_frame_tag(viewport: egui::Vec2) {
    let mut editor = Editor::new();
    editor.viewport = viewport;
    let mut status = editor.app.state.as_ref().unwrap().clone();
    status.config.page_rotation.enabled = true;
    status.config.page_rotation.pages = vec!["双大卡".into(), "全能监控".into()];
    status.page_rotation = Some(PageRotationStatus {
        held: false,
        ready: true,
        foreground_presented: false,
    });
    editor.app.apply_status(status.clone());

    editor.paint_frame(None);
    let work = editor
        .app
        .placement_view
        .expect("working frame has a hit-test surface");
    let tile = tiles(&editor.app.draft)[1];
    let click = work.screen.min + egui::vec2(tile.x as f32 + 20., tile.y as f32 + 20.) * work.scale;
    assert!(work.visible.contains(click));
    editor.paint_frame(Some("双大卡"));
    assert!(editor.locate("轮播画面：双大卡（只读）").is_some());
    assert!(editor.app.placement_view.is_none());
    editor.click_pos(click);
    assert_eq!(editor.app.active, 0);
    assert!(editor.app.draft_base.is_none());

    editor.click("返回工作画布");
    editor.read_hold(true);
    status.page_rotation.as_mut().unwrap().held = true;
    editor.app.apply_status(status);
    // Even a received hold acknowledgement cannot unlock an old projected texture.
    editor.paint_frame(Some("双大卡"));
    assert!(editor.app.placement_view.is_none());
    editor.paint_frame(None);
    assert!(editor.locate("已返回工作画布，轮播暂缓").is_some());
    let work = editor
        .app
        .placement_view
        .expect("workbench hit tests returned");
    let click = work.screen.min + egui::vec2(tile.x as f32 + 20., tile.y as f32 + 20.) * work.scale;
    assert!(work.visible.contains(click));
    editor.click_pos(click);
    assert_eq!(editor.app.active, 1);
    editor.click("继续轮播");
    editor.read_hold(false);
}

#[test]
fn device_foreground_rules_use_real_text_page_picker_and_opt_in_without_other_edits() {
    let mut editor = Editor::new();
    let before = editor.app.draft.clone();
    let mut status = editor.app.state.as_ref().unwrap().clone();
    status.app_pages_ready = Some(false);
    editor.app.apply_status(status);
    editor.click("设备与自检");
    editor.click("按前台应用切页");
    editor.click("例如 Code.exe");
    editor.draw(vec![egui::Event::Text("Code.exe".into())]);
    editor.click("选择已保存页");
    editor.click("双大卡");
    assert!(
        editor.app.draft.app_pages.rules.is_empty(),
        "typing is not a saved rule"
    );
    editor.click("添加应用规则");
    assert_eq!(editor.app.draft.app_pages.rules[0].executable, "Code.exe");
    assert_eq!(editor.app.draft.app_pages.rules[0].page, "双大卡");
    assert!(!editor.app.draft.app_pages.enabled);
    editor.click("启用按应用切页");
    assert!(editor.app.draft.app_pages.enabled);
    let mut normalized = editor.app.draft.clone();
    normalized.app_pages = before.app_pages.clone();
    assert_eq!(normalized, before);
    editor.click("移除规则");
    assert!(editor.app.draft.app_pages.rules.is_empty());
}

#[test]
fn application_only_preview_uses_the_existing_read_only_frame_and_manual_hold_control() {
    let mut editor = Editor::new();
    let mut status = editor.app.state.as_ref().unwrap().clone();
    status.app_pages_ready = Some(true);
    status.config.app_pages.enabled = true;
    editor.app.apply_status(status.clone());
    assert!(!editor.app.draft.page_rotation.enabled);
    editor.paint_frame(None);
    assert!(editor.app.placement_view.is_some());
    editor.paint_frame(Some("双大卡"));
    assert!(editor.locate("自动场景画面：双大卡（只读）").is_some());
    assert!(editor.app.placement_view.is_none());
    editor.click("返回工作画布");
    editor.read_hold(true);
    status.page_rotation.as_mut().unwrap().held = true;
    editor.app.apply_status(status);
    editor.paint_frame(Some("双大卡"));
    assert!(
        editor.app.placement_view.is_none(),
        "old projected pixels remain read-only"
    );
    editor.paint_frame(None);
    assert!(editor.app.placement_view.is_some());
    editor.click("继续自动切页");
    editor.read_hold(false);
}

#[test]
fn daemon_without_the_foreground_capability_does_not_offer_an_application_rule_editor() {
    let mut editor = Editor::new();
    editor.click("设备与自检");
    editor.click("按前台应用切页");
    assert!(
        editor
            .locate("仅支持正常运行的新版 Windows 后台；演示模式不读取前台。")
            .is_some()
    );
    assert!(editor.locate("添加应用规则").is_none());
}
