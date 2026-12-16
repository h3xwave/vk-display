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
