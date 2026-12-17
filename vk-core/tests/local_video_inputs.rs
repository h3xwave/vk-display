//! Uses only explicitly supplied, trusted local FFmpeg and normal media fixtures.
mod local_media_support;
use local_media_support::Scratch;
use std::{fs, path::PathBuf};

#[test]
#[ignore = "requires explicit VK_TEST_FFMPEG and local VK_TEST_VIDEO_FIXTURES"]
fn real_ffmpeg_imports_both_containers_and_cached_frames_resume_and_loop() {
    use std::{
        sync::atomic::AtomicBool,
        thread,
        time::{Duration, Instant},
    };
    use vk_core::{
        HEIGHT, WIDTH,
        config::Config,
        monitor::{Reading, Renderer},
        video_wallpaper,
    };

    let ffmpeg = PathBuf::from(std::env::var_os("VK_TEST_FFMPEG").expect("trusted absolute path"));
    let fixtures =
        PathBuf::from(std::env::var_os("VK_TEST_VIDEO_FIXTURES").expect("local fixture directory"));
    let work = Scratch::new();
    for filename in ["双颜色 普通.mp4", "双颜色 VP8.webm", "双颜色 VP9.webm"] {
        let file = fixtures.join(filename);
        let before = fs::read(&file).unwrap();
        let ready =
            video_wallpaper::prepare(&ffmpeg, &file, &work.0, &AtomicBool::new(false)).unwrap();
        let frames = ready.frames();
        assert!((29..=31).contains(&frames), "{filename}: {frames} frames");
        let cache = ready.keep();
        assert!(video_wallpaper::is_cache_ref(&cache));
        assert_eq!(fs::read(&file).unwrap(), before);

        let mut config = Config::default();
        config.cards.clear();
        config.background.path = cache;
        config.background.dim = 0;
        let reading = Reading::default();
        let mut render = Renderer::new();
        let middle = 4 * ((HEIGHT / 2) * WIDTH + WIDTH / 2);
        let pixel = |r: &mut Renderer| {
            r.render(&config, &reading, &work.0, 1)[middle..middle + 3]
                .try_into()
                .unwrap()
        };
        let wait_color = |r: &mut Renderer, channel: usize| {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let rgb: [u8; 3] = pixel(r);
                if rgb[channel] > 175 && rgb[2 - channel] < 50 {
                    return rgb;
                }
                assert!(!r.video_failed(), "{filename}: cached playback failed");
                assert!(Instant::now() < deadline, "{filename}: expected color");
                thread::sleep(Duration::from_millis(3));
            }
        };

        render.set_image_time(Duration::ZERO, true);
        let first = wait_color(&mut render, 0);
        render.set_image_time(Duration::from_millis(1230), true);
        let second = wait_color(&mut render, 2);
        assert_ne!(first, second);

        let after_loop = Duration::from_millis((frames as u64 * 1000).div_ceil(15) + 30);
        render.set_image_time(after_loop, false);
        assert_eq!(pixel(&mut render), second, "{filename}: frozen");
        render.set_image_time(after_loop, true);
        assert_eq!(wait_color(&mut render, 0), first, "{filename}: looped");
    }
}
