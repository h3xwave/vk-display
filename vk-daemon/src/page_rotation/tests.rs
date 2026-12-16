use super::*;
use std::path::Path;
use vk_core::{
    HEIGHT, WIDTH,
    config::{Card, Metric, Preset},
    monitor::{Reading, Renderer},
};

fn two_pages() -> Config {
    let mut cfg = Config::default();
    let mut alternate = cfg.clone();
    alternate.cards = vec![Card::metric(Metric::Gpu)];
    alternate.display.flip = true;
    alternate.background.solid = Some([233, 30, 35]);
    alternate.background.dim = 0;
    cfg.presets = vec![
        Preset::capture("Red".into(), &alternate),
        Preset {
            name: "Legacy".into(),
            cards: vec![Card::metric(Metric::Disk)],
            visual: None,
        },
    ];
    cfg.page_rotation.enabled = true;
    cfg.page_rotation.interval_secs = 5;
    cfg.page_rotation.pages = vec!["Missing".into(), "Red".into(), "Legacy".into()];
    cfg.background.solid = Some([14, 82, 199]);
    cfg.background.dim = 0;
    cfg.sensor.source = vk_core::config::SensorSource::Basic;
    cfg.sensor.interval_ms = 2500;
    cfg.display.fps = 4;
    cfg.display.clear_on_exit = false;
    assert!(cfg.validate().is_ok());
    cfg
}

#[test]
fn selected_order_rotates_real_pixels_with_working_orientation_and_legacy_background() {
    let cfg = two_pages();
    let mut rotation = Rotation::default();
    rotation.configure(&cfg);
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    assert!(!rotation.advance(&cfg, at(0), false));
    assert!(std::ptr::eq(rotation.output(&cfg), &cfg));
    assert!(!rotation.advance(&cfg, at(4), false));
    assert!(rotation.advance(&cfg, at(5), false));
    assert_eq!(rotation.page(), Some("Red"));
    let a = rotation.output(&cfg);
    assert_eq!(a.display, cfg.display);
    assert_eq!(a.sensor, cfg.sensor);
    assert_eq!(a.presets, cfg.presets);

    let sample = Reading::default();
    let mut renderer = Renderer::new();
    let red = renderer.render(a, &sample, Path::new(""), 0).to_vec();
    assert_eq!(red.len(), WIDTH * HEIGHT * 4);
    assert_eq!(red[..4], [233, 30, 35, 255]);
    assert!(rotation.advance(&cfg, at(10), false));
    assert_eq!(rotation.page(), Some("Legacy"));
    let b = rotation.output(&cfg);
    assert_eq!(b.background, cfg.background);
    assert_eq!(b.cards[0].metric, Metric::Disk);
    let blue = renderer.render(b, &sample, Path::new(""), 0);
    assert_eq!(blue[..4], [14, 82, 199, 255]);
    assert_ne!(blue, red);
    assert!(rotation.advance(&cfg, at(15), false));
    assert_eq!(rotation.page(), Some("Red"));
}

#[test]
fn manual_preset_intent_does_not_hold_a_timed_only_page() {
    let mut cfg = two_pages();
    let mut rotation = Rotation::with_app_source(true);
    rotation.configure(&cfg);
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    assert!(!rotation.advance(&cfg, at(0), false));
    assert!(rotation.advance(&cfg, at(5), false));
    let mut selected = cfg.clone();
    selected.display.flip = !cfg.display.flip;
    rotation.configure_after_edit(&cfg, &selected, true);
    cfg = selected;
    assert!(rotation.page().is_none());
    assert!(!rotation.status().held);
    assert!(!rotation.advance(&cfg, at(6), false));
    assert!(rotation.advance(&cfg, at(11), false));
    assert_eq!(rotation.page(), Some("Red"));
}

#[test]
fn blocked_time_and_explicit_hold_do_not_catch_up_or_write_the_working_configuration() {
    let cfg = two_pages();
    let before = cfg.to_toml().unwrap();
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let mut rotation = Rotation::default();
    rotation.configure(&cfg);
    assert!(!rotation.advance(&cfg, at(0), false));
    assert!(rotation.advance(&cfg, at(5), false));
    assert!(!rotation.advance(&cfg, at(7), true));
    assert!(!rotation.advance(&cfg, at(120), true));
    assert_eq!(rotation.page(), Some("Red"));
    assert!(!rotation.advance(&cfg, at(120), false));
    assert!(!rotation.advance(&cfg, at(124), false));
    assert!(rotation.advance(&cfg, at(125), false));
    assert_eq!(rotation.page(), Some("Legacy"));

    assert!(rotation.set_hold(true));
    assert!(!rotation.set_hold(true));
    assert!(rotation.status().held);
    assert!(!rotation.advance(&cfg, at(500), false));
    assert!(std::ptr::eq(rotation.output(&cfg), &cfg));
    // Holding survives ordinary edits; returning to rotation uses a fresh dwell.
    rotation.configure(&cfg);
    assert!(!rotation.advance(&cfg, at(501), false));
    assert!(!rotation.set_hold(false));
    assert!(!rotation.advance(&cfg, at(502), false));
    assert!(rotation.advance(&cfg, at(507), false));
    assert_eq!(rotation.page(), Some("Red"));
    assert_eq!(cfg.to_toml().unwrap(), before);
}

#[test]
fn silence_when_disabled_or_when_fewer_than_two_saved_names_resolve() {
    let mut cfg = two_pages();
    let mut rotation = Rotation::default();
    let now = Instant::now();
    for enabled in [false, true] {
        cfg.page_rotation.enabled = enabled;
        cfg.presets.truncate(1);
        rotation.configure(&cfg);
        assert!(!rotation.status().ready);
        assert!(!rotation.advance(&cfg, now, false));
        assert!(!rotation.advance(&cfg, now + Duration::from_secs(1000), false));
        assert!(rotation.due.is_none());
        assert!(rotation.page().is_none());
    }
}

fn app_pages() -> Config {
    let mut cfg = two_pages();
    cfg.app_pages.enabled = true;
    cfg.app_pages.rules = [
        ("Code.exe", "Red"),
        ("Game.exe", "Legacy"),
        ("Gone.exe", "Deleted page"),
    ]
    .into_iter()
    .map(|(executable, page)| vk_core::app_pages::AppPageRule {
        executable: executable.into(),
        page: page.into(),
    })
    .collect();
    cfg
}

#[test]
fn foreground_rules_render_only_the_explicit_page_and_restore_the_existing_timer() {
    let cfg = app_pages();
    let stored = cfg.to_toml().unwrap();
    let mut scene = Rotation::with_app_source(true);
    scene.configure(&cfg);
    assert!(scene.has_app_rules());
    let now = Instant::now();
    let at = |seconds| now + Duration::from_secs(seconds);
    assert!(!scene.advance(&cfg, at(0), false));
    for process in ["CodeHelper.exe", "Gone.exe"] {
        assert!(!scene.observe_foreground(&cfg, false, || Some(process.into())));
    }
    assert!(scene.advance(&cfg, at(5), false));
    assert_eq!(
        scene.page(),
        Some("Red"),
        "unmatched apps keep the original timer"
    );
    assert!(!scene.presented_status(Some("Red")).foreground_presented);
    assert!(!scene.observe_foreground(&cfg, false, || Some("CODE.EXE".into())));
    assert!(
        !scene.advance(&cfg, at(50), false),
        "same rendered page takes ownership"
    );
    assert!(scene.presented_status(Some("Red")).foreground_presented);
    assert!(scene.observe_foreground(&cfg, false, || Some("Game.exe".into())));
    assert_eq!(scene.page(), Some("Legacy"));
    assert!(!scene.presented_status(Some("Red")).foreground_presented);
    assert!(!scene.presented_status(None).foreground_presented);
    assert!(scene.presented_status(Some("Legacy")).foreground_presented);
    let selected = scene.output(&cfg);
    assert_eq!(selected.display, cfg.display);
    assert_eq!(selected.sensor, cfg.sensor);
    assert_eq!(selected.cards[0].metric, Metric::Disk);
    let mut renderer = Renderer::new();
    assert_eq!(
        renderer.render(selected, &Reading::default(), Path::new(""), 0)[..4],
        [14, 82, 199, 255],
    );
    assert!(!scene.observe_foreground(&cfg, false, || Some("GAME.exe".into())));
    assert!(
        scene.observe_foreground(&cfg, false, || None),
        "inaccessible equals no match"
    );
    assert!(std::ptr::eq(scene.output(&cfg), &cfg));
    assert!(!scene.advance(&cfg, at(51), false));
    assert!(!scene.advance(&cfg, at(55), false));
    assert!(scene.advance(&cfg, at(56), false));
    assert_eq!(scene.page(), Some("Legacy"), "resume rather than catch up");
    assert_eq!(cfg.to_toml().unwrap(), stored);
}

#[test]
fn no_foreground_read_when_not_authorized_held_or_blank_and_manual_layout_wins() {
    let mut cfg = app_pages();
    let mut scene = Rotation::with_app_source(true);
    let no_read = || panic!("no need to inspect the foreground");
    cfg.app_pages.enabled = false;
    scene.configure(&cfg);
    assert!(!scene.observe_foreground(&cfg, false, no_read));
    cfg.app_pages.enabled = true;
    scene.configure(&cfg);
    let mut unavailable = Rotation::default();
    unavailable.configure(&cfg);
    assert!(!unavailable.observe_foreground(&cfg, false, no_read));
    assert!(scene.observe_foreground(&cfg, false, || Some("Code.exe".into())));
    let mut changed_display = cfg.clone();
    changed_display.display.flip = true;
    changed_display.display.color.gamma_pct = 150;
    scene.configure_after_edit(&cfg, &changed_display, false);
    assert_eq!(scene.page(), Some("Red"));
    assert_eq!(
        scene.output(&changed_display).display,
        changed_display.display
    );
    assert!(!scene.status().held);
    cfg = changed_display;
    for (paused, black) in [(true, false), (false, true)] {
        assert!(!scene.observe_foreground(&cfg, paused || black, no_read));
        assert_eq!(
            scene.page(),
            Some("Red"),
            "pause and blackout keep layout identity"
        );
    }
    let mut next = cfg.clone();
    next.cards = vec![Card::metric(Metric::Clock)];
    scene.configure_after_edit(&cfg, &next, false);
    assert!(scene.status().held);
    assert!(scene.page().is_none());
    assert!(!scene.presented_status(Some("Red")).foreground_presented);
    assert!(!scene.observe_foreground(&next, false, no_read));
    assert_eq!(scene.output(&next).cards[0].metric, Metric::Clock);
    scene.set_hold(false);
    assert!(scene.observe_foreground(&next, false, || Some("Code.exe".into())));
    assert!(scene.set_hold(true));
    assert!(scene.page().is_none());
    assert!(!scene.observe_foreground(&next, false, no_read));
}
