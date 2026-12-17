use super::*;
use vk_core::{
    config::{Display, DisplayColor, NightDimming},
    monitor::Renderer,
};

struct Editor {
    app: App,
    ctx: egui::Context,
    jobs: mpsc::Receiver<Job>,
    size: [f32; 2],
}

impl Editor {
    fn new(root: PathBuf, config: Config, size: [f32; 2]) -> Self {
        let (tx, jobs) = mpsc::sync_channel(8);
        let (_, read) = mpsc::sync_channel(1);
        let mut app = App::new(tx, read, Arc::default(), root, None);
        let mut state = super::super::tests::state("canvas-pages", 3);
        state.config = config;
        app.apply_status(state);
        let ctx = egui::Context::default();
        if let Some(bytes) = fonts().into_iter().find_map(|p| std::fs::read(p).ok()) {
            let mut defs = FontDefinitions::default();
            defs.font_data
                .insert("pages-cjk".into(), FontData::from_owned(bytes).into());
            defs.families
                .entry(FontFamily::Proportional)
                .or_default()
                .push("pages-cjk".into());
            ctx.set_fonts(defs);
        }
        Paint::from(true, 0).apply(&ctx, true);
        Self {
            app,
            ctx,
            jobs,
            size,
        }
    }

    fn draw(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    self.size.into(),
                )),
                events,
                ..Default::default()
            },
            |ctx| self.app.draw_workspace(ctx),
        )
    }

    fn position(&mut self, text: &str) -> Option<egui::Pos2> {
        self.draw(vec![])
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == text => {
                    let pos = t.pos + t.galley.size() / 2.;
                    shape.clip_rect.contains(pos).then_some(pos)
                }
                _ => None,
            })
    }

    fn click(&mut self, label: &str) {
        self.draw(vec![]);
        let pos = self
            .position(label)
            .unwrap_or_else(|| panic!("{label} missing"));
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.draw(vec![egui::Event::PointerMoved(pos), button(true)]);
        self.draw(vec![button(false)]);
    }

    fn save_as(&mut self, name: &str) {
        self.click("画布页");
        self.click("输入新页名称");
        self.draw(vec![egui::Event::Text(name.into())]);
        self.click("另存当前画布为页");
    }

    fn choose_page(&mut self, name: &str) {
        self.click("画布页");
        self.click(name);
        assert!(
            self.position(name).is_some(),
            "{name} is not the current title"
        );
    }

    fn assert_no_edit(&mut self, cfg: &Config) {
        assert_eq!(&self.app.draft, cfg);
        assert!(self.app.draft_base.is_none());
        assert!(self.app.pending_since.is_none());
        assert!(
            self.jobs
                .try_iter()
                .all(|job| matches!(job, Job::WakePreview))
        );
    }

    fn persist_one_edit(&mut self) -> Config {
        assert!(self.app.draft_base.is_some());
        if let Some(pending) = &mut self.app.pending_since {
            *pending -= Duration::from_millis(100);
        }
        self.draw(vec![]);
        let job = self
            .jobs
            .try_iter()
            .find(|job| !matches!(job, Job::WakePreview));
        let Some(Job::DraftUpdate(Request::Update {
            instance,
            base,
            config,
            manual_preset: false,
        })) = job
        else {
            panic!("no ordinary revision-checked canvas update");
        };
        let current = self.app.state.as_ref().unwrap();
        assert_eq!(
            (instance.as_str(), base),
            (current.instance.as_str(), current.revision)
        );
        assert_eq!(*config, self.app.draft);
        assert!(
            self.jobs
                .try_iter()
                .all(|job| matches!(job, Job::WakePreview))
        );
        config.save(&self.app.path).unwrap();
        let mut acknowledged = current.clone();
        acknowledged.config = Config::load(&self.app.path).unwrap();
        acknowledged.revision += 1;
        self.app.apply_draft_result(Ok(Box::new(acknowledged)));
        *config
    }
}

#[test]
fn output_monitor_preset_sends_one_revision_checked_manual_update_only_to_capable_daemon() {
    for (supported, flip) in [
        (None, false),
        (Some(false), false),
        (Some(true), false),
        (Some(true), true),
    ] {
        let mut config = Config::default();
        let mut stored = config.clone();
        stored.display.flip = flip;
        config.presets = vec![Preset::capture("Studio Monitor Preset".into(), &stored)];
        let mut ui = Editor::new(PathBuf::new(), config.clone(), [1180., 710.]);
        ui.app.monitor = true;
        let mut status = ui.app.state.as_ref().unwrap().clone();
        status.app_pages_ready = supported;
        ui.app.apply_status(status);
        ui.click("切换主题");
        ui.click("Studio Monitor Preset");
        let requests: Vec<_> = ui
            .jobs
            .try_iter()
            .filter(|job| !matches!(job, Job::WakePreview))
            .collect();
        let [
            Job::DraftUpdate(Request::Update {
                instance,
                base,
                config: next,
                manual_preset,
            }),
        ] = requests.as_slice()
        else {
            panic!("monitor preset must use one atomic Update, not a follow-up Hold");
        };
        assert_eq!((instance.as_str(), *base), ("canvas-pages", 3));
        assert_eq!(*manual_preset, supported == Some(true));
        assert_eq!(next.cards, config.cards);
        assert_eq!(next.background, config.background);
        assert_eq!(next.display.flip, flip);
        assert_eq!(next.sensor, config.sensor);
    }
}

#[test]
fn saved_canvas_picker_uses_real_ui_update_render_and_reload_without_touching_other_settings() {
    let root = std::env::temp_dir().join(vk_core::config::random_id().unwrap());
    let path = root.join("canvas.toml");
    let mut config = Config {
        display: Display {
            flip: true,
            fps: 4,
            dirty_check: false,
            clear_on_exit: false,
            blank_on_lock: true,
            blank_on_sleep: true,
            grid_snap: true,
            color: DisplayColor {
                contrast_pct: 82,
                gamma_pct: 148,
            },
            night_dimming: NightDimming {
                enabled: true,
                start_hour: 21,
                start_minute: 20,
                brightness_pct: 38,
                ..NightDimming::default()
            },
            volume_banner: true,
            output_route_banner: true,
        },
        ..Default::default()
    };
    config.sensor.source = SensorSource::Basic;
    config.sensor.interval_ms = 2000;
    config.background.solid = Some([31, 88, 130]);
    config.background.dim = 0;
    let initial = config.clone();
    config.cards = vec![Card::metric(Metric::Memory)];
    config.background.solid = Some([95, 40, 56]);
    config.display.flip = false;
    config.display.blank_on_lock = false;
    config.display.blank_on_sleep = false;
    config.display.color = DisplayColor::default();
    config.display.night_dimming = NightDimming::default();
    config.display.volume_banner = false;
    config.display.output_route_banner = false;
    config
        .presets
        .insert(0, Preset::capture("红色内存".into(), &config));
    config.cards.clone_from(&initial.cards);
    config.background.clone_from(&initial.background);
    config.display.clone_from(&initial.display);
    let mut editor = Editor::new(path.clone(), config.clone(), [1150., 750.]);

    editor.click("画布页");
    editor.click("输入新页名称");
    editor.draw(vec![egui::Event::Text("蓝色监控".into())]);
    editor.click("另存当前画布为页");
    let saved = editor.persist_one_edit();
    assert_ne!(saved.presets, config.presets);
    assert_eq!(
        saved.presets.last(),
        Some(&Preset::capture("蓝色监控".into(), &config))
    );
    assert_eq!(saved.cards, config.cards);
    assert_eq!(saved.background, config.background);

    editor.click("画布页");
    editor.click("红色内存");
    let switched = editor.persist_one_edit();
    assert_eq!(switched.cards, saved.presets[0].cards);
    assert_eq!(
        switched.background,
        saved.presets[0].visual.as_ref().unwrap().background
    );
    assert_eq!(switched.display, initial.display);
    assert_eq!(switched.sensor, initial.sensor);
    assert_eq!(switched.presets, saved.presets);
    let reading = theme_preview::sample_reading();
    let mut renderer = Renderer::new();
    let before = renderer.render(&saved, &reading, &root, 0).to_vec();
    let after = renderer.render(&switched, &reading, &root, 0).to_vec();
    assert_ne!(after, before);
    assert_eq!(&after[..4], &[95, 40, 56, 255]);

    drop(editor);
    let reopened = Config::load(&path).unwrap();
    assert_eq!(reopened, switched);
    assert_eq!(renderer.render(&reopened, &reading, &root, 0), after);
    let mut editor = Editor::new(path, reopened, [470., 390.]);
    assert_eq!(
        current(&editor.app.draft, &Preset::reference_themes(), None)
            .unwrap()
            .name,
        "红色内存",
    );
    editor.click("画布页");
    editor.click("监控 + 音乐");
    let legacy = editor.persist_one_edit();
    assert_ne!(legacy.cards, switched.cards);
    assert_eq!(legacy.background, switched.background);
    assert_eq!(legacy.sensor, initial.sensor);
    assert_eq!(legacy.display, initial.display);
    assert_eq!(legacy.presets, switched.presets);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn legacy_config_is_a_single_active_canvas_and_reference_switch_is_reversible_without_new_metadata()
{
    let cfg = Config::default();
    let old = cfg.to_toml().unwrap();
    assert!(!old.contains("canvas_page"));
    let references = Preset::reference_themes();
    let mut editor = Editor::new(PathBuf::new(), cfg.clone(), [1150., 740.]);
    assert!(editor.app.draft_base.is_none());
    editor.click("画布页");
    editor.click(&references[0].name);
    assert_eq!(editor.app.draft.cards, references[0].cards);
    assert_eq!(editor.app.draft.presets, cfg.presets);
    assert!(editor.app.history.available(false));
    editor.app.step_history(false);
    assert_eq!(editor.app.draft, cfg);
}

#[test]
fn equal_saved_pages_keep_the_explicit_name_until_the_visual_changes() {
    let root = std::env::temp_dir().join(vk_core::config::random_id().unwrap());
    let path = root.join("canvas.toml");
    let starting = Config::default();
    let mut editor = Editor::new(path.clone(), starting.clone(), [1150., 750.]);
    for name in ["监控 A", "监控 B"] {
        editor.save_as(name);
        let saved = editor.persist_one_edit();
        assert_eq!(saved.cards, starting.cards);
        assert_eq!(saved.background, starting.background);
        assert_eq!(saved.presets.last().unwrap().name, name);
        assert!(editor.position(name).is_some());
    }
    let saved = editor.app.draft.clone();
    for name in ["监控 A", "监控 B", "全能监控", "监控 A"] {
        editor.choose_page(name);
        editor.assert_no_edit(&saved);
    }

    // A real component edit no longer matches the explicitly selected snapshot.
    editor.click("时钟");
    let edited = editor.persist_one_edit();
    assert!(edited.cards.iter().any(|c| c.metric == Metric::Clock));
    assert!(editor.position("当前工作布局").is_some());
    editor.click("撤销");
    assert_eq!(editor.persist_one_edit(), saved);
    // Undo restored the canvas, not a persisted page identity.
    assert!(editor.position("监控 B").is_some());

    editor.choose_page("监控 A");
    editor.assert_no_edit(&saved);
    drop(editor);
    let reopened = Config::load(&path).unwrap();
    assert_eq!(reopened, saved);
    let mut editor = Editor::new(path, reopened, [1150., 750.]);
    assert!(editor.app.selected_theme.is_none());
    assert!(editor.position("监控 B").is_some());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn oversized_snapshot_is_reported_without_mutating_the_current_draft_or_sending_ipc() {
    use vk_core::config::InstrumentShape;

    let mut cfg = Config {
        cards: vec![Card::instrument(Metric::Cpu, InstrumentShape::Dial); 9],
        presets: Vec::new(),
        ..Default::default()
    };
    cfg.background.path = format!("{}wallpaper.png", "inner/".repeat(330));
    let mut next = cfg.clone();
    for n in 0..12 {
        next.presets
            .push(Preset::capture(format!("监控 {n}"), &cfg));
        if next.to_toml().is_err() {
            break;
        }
        cfg = next.clone();
    }
    assert!(cfg.to_toml().is_ok());
    assert!(
        cfg.presets.len() < 12,
        "fixture must hit bytes, not preset count"
    );
    assert!(
        next.validate().is_ok(),
        "fixture must exceed only the serialized size limit"
    );
    assert!(next.to_toml().is_err());
    let mut editor = Editor::new(PathBuf::new(), cfg.clone(), [1150., 750.]);
    editor.save_as("新监控页");
    assert!(editor.position("无法保存：配置过大").is_some());
    assert_eq!(editor.app.name, "新监控页");
    assert!(!editor.app.history.available(false));
    editor.assert_no_edit(&cfg);
}

#[test]
fn mixed_text_and_png_page_keeps_its_pixels_and_settings_after_reopening() {
    use vk_core::{image_card::ImageCard, theme_package};
    let root = std::env::temp_dir().join(vk_core::config::random_id().unwrap());
    std::fs::create_dir(&root).unwrap();
    let path = root.join("canvas.toml");
    let color = [15, 109, 173, 255];
    image::RgbaImage::from_pixel(2, 2, image::Rgba(color))
        .save(root.join("local-card.png"))
        .unwrap();
    let mut cfg = Config {
        cards: vec![
            Card {
                text_template: "CPU #{cpu_pct}% · #{missing}".into(),
                ..Card::metric(Metric::Text)
            },
            Card {
                image: Some(ImageCard {
                    path: "local-card.png".into(),
                    ..Default::default()
                }),
                ..Card::metric(Metric::Image)
            },
        ],
        ..Default::default()
    };
    cfg.display.flip = true;
    cfg.display.dirty_check = false;
    cfg.sensor.source = SensorSource::Basic;
    cfg.sensor.interval_ms = 1800;

    let mut editor = Editor::new(path.clone(), cfg, [1150., 750.]);
    editor.save_as("文字与图片");
    let saved = editor.persist_one_edit();
    let page = saved.presets.last().unwrap();
    assert_eq!(page.cards, saved.cards);
    assert_eq!(page.cards[0].metric, Metric::Text);
    assert_eq!(page.cards[1].metric, Metric::Image);
    let sample = theme_preview::sample_reading();
    let mut renderer = Renderer::new();
    let mixed = renderer.render(&saved, &sample, &root, 0).to_vec();
    let tile = tiles(&saved)[1].flipped();
    let index = (tile.y + tile.h / 2) as usize * WIDTH + (tile.x + tile.w / 2) as usize;
    assert_eq!(mixed.as_chunks::<4>().0[index], color);
    let more_cpu = vk_core::monitor::Reading {
        cpu_pct: Some(73),
        ..sample.clone()
    };
    let updated = renderer.render(&saved, &more_cpu, &root, 0);
    assert_ne!(mixed, updated);
    assert_eq!(updated.as_chunks::<4>().0[index], color);

    let package = root.join("mixed.vktheme");
    theme_package::export(&package, &root, page.clone(), &[], &[]).unwrap();
    let (shared, asset) = theme_package::import(&package)
        .unwrap()
        .prepare(&root)
        .unwrap();
    assert!(asset.is_none());
    assert!(shared.cards[1].image.as_ref().unwrap().path.is_empty());
    assert_eq!(shared.cards[0].text_template, page.cards[0].text_template);

    editor.choose_page("双大卡");
    let other = editor.persist_one_edit();
    assert_eq!(other.display, saved.display);
    assert_eq!(other.sensor, saved.sensor);
    assert_ne!(renderer.render(&other, &sample, &root, 0), mixed);
    drop(editor);

    let mut editor = Editor::new(path.clone(), Config::load(&path).unwrap(), [470., 390.]);
    editor.choose_page("文字与图片");
    let reopened = editor.persist_one_edit();
    assert_eq!(reopened, saved);
    assert_eq!(renderer.render(&reopened, &sample, &root, 0), mixed);
    editor.click("撤销");
    assert_eq!(editor.persist_one_edit(), other);
    std::fs::remove_dir_all(root).unwrap();
}
