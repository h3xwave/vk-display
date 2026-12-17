use super::*;
use std::path::Path;
use vk_core::{
    HEIGHT, WIDTH,
    config::{Card, CardPlacement, Config, Effect, Metric, random_id},
    monitor::Reading,
};

fn render(renderer: &mut Renderer, cfg: &Config, root: &Path) -> Vec<u8> {
    renderer
        .render_live(cfg, &Reading::default(), root, 0, 0, None)
        .to_vec()
}

#[test]
fn single_slot_replaces_without_a_queue_and_expires_once() {
    let cfg = Config::default();
    let root = Path::new("");
    let mut renderer = Renderer::new();
    let before = render(&mut renderer, &cfg, root);
    let mut banner = LiveBanner::default();
    let now = Instant::now();
    let at = |ms| now + std::time::Duration::from_millis(ms);
    let first = || BannerText::new("Build complete".into()).unwrap();
    assert!(!banner.maintain(&mut renderer, now, false));
    assert!(banner.show(&mut renderer, first(), now));
    let painted = render(&mut renderer, &cfg, root);
    assert_ne!(painted, before);
    assert!(!banner.show(&mut renderer, first(), at(1000)));
    assert!(!banner.maintain(&mut renderer, at(3999), false));
    assert_eq!(render(&mut renderer, &cfg, root), painted);
    assert!(banner.show(
        &mut renderer,
        BannerText::new("Download complete".into()).unwrap(),
        at(3999),
    ));
    assert_ne!(render(&mut renderer, &cfg, root), painted);
    assert!(!banner.maintain(&mut renderer, at(6998), false));
    assert!(banner.maintain(&mut renderer, at(6999), false));
    assert_eq!(render(&mut renderer, &cfg, root), before);
    assert!(!banner.maintain(&mut renderer, at(8000), false));
}

#[test]
fn automatic_volume_uses_the_live_pixels_but_never_replaces_a_manual_banner() {
    let cfg = Config::default();
    let root = Path::new("");
    let mut renderer = Renderer::new();
    let mut banner = LiveBanner::default();
    let now = Instant::now();
    let at = |ms| now + std::time::Duration::from_millis(ms);
    let volume = |text: &str| BannerText::new(text.into()).unwrap();
    let plain = render(&mut renderer, &cfg, root);
    assert!(banner.show_volume(&mut renderer, volume("系统音量 42%"), now));
    assert_ne!(render(&mut renderer, &cfg, root), plain);
    assert!(banner.dismiss_volume(&mut renderer));
    assert_eq!(render(&mut renderer, &cfg, root), plain);
    assert!(banner.show(&mut renderer, volume("Manual notice"), now));
    let manual = render(&mut renderer, &cfg, root);
    assert!(!banner.show_volume(&mut renderer, volume("系统静音 42%"), at(1000)));
    assert!(
        !banner.dismiss_volume(&mut renderer),
        "endpoint reset leaves the user's notice alone"
    );
    assert_eq!(render(&mut renderer, &cfg, root), manual);
    assert!(banner.maintain(&mut renderer, at(3000), false));
    assert_eq!(
        render(&mut renderer, &cfg, root),
        plain,
        "suppressed auto event was not queued"
    );
    assert!(banner.show_volume(&mut renderer, volume("系统音量 44%"), at(3300)));
    assert!(banner.maintain(&mut renderer, at(3350), true));
    assert_eq!(render(&mut renderer, &cfg, root), plain);
}

#[test]
fn stale_or_stopped_cannot_queue_text_and_blocking_clears_existing_live_state() {
    let now = Instant::now();
    let current = ("daemon-new", 7);
    let text = || String::from("plain text");
    for request in [("daemon-old", 7), ("daemon-new", 6)] {
        assert!(authorized_text(request, current, false, text()).is_err());
    }
    for paused_black in [(true, false), (false, true)] {
        assert!(
            authorized_text(current, current, paused_black.0 || paused_black.1, text()).is_err()
        );
    }
    assert!(authorized_text(current, current, false, "line one\nline two".into()).is_err());

    let approved = authorized_text(current, current, false, text()).unwrap();
    let mut renderer = Renderer::new();
    let mut banner = LiveBanner::default();
    let cfg = Config::default();
    let root = Path::new("");
    let before = render(&mut renderer, &cfg, root);
    assert!(banner.show(&mut renderer, approved, now));
    assert!(banner.maintain(&mut renderer, now, true));
    assert_eq!(render(&mut renderer, &cfg, root), before);
    assert!(!banner.maintain(&mut renderer, now, false));
    assert!(!banner.dismiss(&mut renderer));
}

#[test]
fn lock_masks_cancel_runtime_even_when_the_session_recovers_before_a_new_frame() {
    use vk_core::ipc::SessionLockState::{Locked, Unlocked};

    let mut renderer = Renderer::new();
    let mut banner = LiveBanner::default();
    let current = ("mock-daemon", 3);
    let text = || "Explicit notice".to_owned();
    let now = Instant::now();
    let cfg = Config::default();
    let root = Path::new("");
    let plain = render(&mut renderer, &cfg, root);

    for missing_evidence in [false, true] {
        let mut lock = crate::session_blank::SessionBlank::new(false);
        lock.observed(Unlocked);
        assert!(!lock.masks_output(true));
        let allowed = authorized_text(current, current, lock.masks_output(true), text()).unwrap();
        assert!(banner.show(&mut renderer, allowed, now));
        assert_ne!(render(&mut renderer, &cfg, root), plain);

        if missing_evidence {
            lock.disconnected();
        } else {
            lock.observed(Locked);
        }
        // Check before refresh as a lock and a ShowBanner can be drained
        // together; we never wait for an updated status to revoke.
        assert!(!lock.status().blanked);
        assert!(authorized_text(current, current, lock.masks_output(true), text()).is_err());
        assert!(banner.maintain(&mut renderer, now, lock.masks_output(true)));
        lock.observed(Unlocked);
        assert!(!banner.maintain(&mut renderer, now, lock.masks_output(true)));
        assert_eq!(render(&mut renderer, &cfg, root), plain);
    }
}

#[test]
fn draws_above_current_page_without_moving_png_gif_or_text_and_then_flips_whole_frame() {
    let root = std::env::temp_dir().join(random_id().unwrap());
    std::fs::create_dir(&root).unwrap();
    image::RgbImage::from_pixel(1, 1, image::Rgb([25, 130, 201]))
        .save(root.join("picture.png"))
        .unwrap();
    // Ordinary one-pixel, two-color animated GIF.
    std::fs::write(root.join("picture.gif"), b"GIF89a\x01\x00\x01\x00\x80\x00\x00\xf5\x14\x07\x04\x3a\xef\x21\xf9\x04\x04\
        \x1e\x00\x00\x00\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x44\x01\x00\x21\xf9\x04\x04\
        \x1e\x00\x00\x00\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x4c\x01\x00\x3b").unwrap();
    let picture = |name: &str, x| {
        let mut card = Card::metric(Metric::Image);
        card.image.as_mut().unwrap().path = name.into();
        card.placement = Some(CardPlacement {
            x,
            y: 120,
            width: 160,
            height: 100,
        });
        card
    };
    let mut text = Card::metric(Metric::Text);
    text.text_template = "CPU #{cpu_temp}".into();
    text.placement = Some(CardPlacement {
        x: 500,
        y: 120,
        width: 235,
        height: 100,
    });
    let mut cfg = Config {
        cards: vec![
            picture("picture.png", 40),
            picture("picture.gif", 240),
            text,
        ],
        ..Config::default()
    };
    cfg.background.effect = Effect::Off;
    cfg.background.solid = Some([190, 90, 40]);
    cfg.background.dim = 0;
    let mut renderer = Renderer::new();
    let clean = render(&mut renderer, &cfg, &root);
    let pixel = |x, y| (y * WIDTH + x) * 4;
    let p = pixel(120, 170);
    let g = pixel(320, 170);
    let b = pixel(600, 44);
    assert_eq!(&clean[p..p + 4], &[25, 130, 201, 255]);
    assert_eq!(&clean[g..g + 4], &[245, 20, 7, 255]);
    assert_eq!(&clean[b..b + 4], &[190, 90, 40, 255]);

    renderer.set_live_banner(BannerText::new("Done".into()));
    assert_eq!(renderer.render(&cfg, &Reading::default(), &root, 0), clean);
    let composed = render(&mut renderer, &cfg, &root);
    assert_eq!(&composed[b..b + 4], &[18, 28, 47, 255]);
    let outside = 52 * WIDTH * 4;
    assert_eq!(&composed[outside..], &clean[outside..]);

    cfg.display.flip = true;
    let flipped = render(&mut renderer, &cfg, &root);
    let target = pixel(WIDTH - 601, HEIGHT - 45);
    assert_eq!(&flipped[target..target + 4], &[18, 28, 47, 255]);
    assert_eq!(
        flipped
            .as_chunks::<4>()
            .0
            .iter()
            .rev()
            .copied()
            .collect::<Vec<_>>(),
        composed.as_chunks::<4>().0,
    );
    std::fs::remove_dir_all(root).unwrap();
}
