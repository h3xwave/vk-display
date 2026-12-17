//! Native named-pipe and daemon framebuffer smoke; no device or FFmpeg is invoked.
#![cfg(windows)]

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use vk_core::{
    RGBA_BYTES, WIDTH,
    config::{Card, CardPlacement, Config, Effect, Metric, Preset, random_id},
    ipc::{Endpoint, FrameReader, Request},
};

const DAEMON: &str = env!("CARGO_BIN_EXE_vk-daemon");
const CLIP: &str = "vk-clip-1a23456789abcdef0123456789abcdef.vkwall";

struct Mock {
    root: PathBuf,
    child: Option<Child>,
}
impl Drop for Mock {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn wait<T>(mut get: impl FnMut() -> Option<T>) -> T {
    let limit = Instant::now() + Duration::from_secs(12);
    loop {
        if let Some(result) = get() {
            return result;
        }
        assert!(
            Instant::now() < limit,
            "expected software video frame or state"
        );
        thread::sleep(Duration::from_millis(35));
    }
}

fn sample(endpoint: &Endpoint) -> Option<Vec<u8>> {
    let id = endpoint.send(Request::OutputFrame).ok()?.frame_id?;
    let reader = FrameReader::open(endpoint.root(), &id).ok()?;
    let mut pixels = vec![0; RGBA_BYTES];
    reader.read(0, &mut pixels).ok()??;
    Some(pixels)
}

fn write_clip(path: &Path) {
    let mut file = fs::File::create_new(path).unwrap();
    file.write_all(b"--ffmpeg\r\n").unwrap();
    for color in [[222, 0, 0], [0, 0, 222]] {
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode_image(&image::RgbImage::from_pixel(48, 30, image::Rgb(color)))
            .unwrap();
        for _ in 0..24 {
            write!(
                file,
                "Content-type: image/jpeg\r\nContent-length: {}\r\n\r\n",
                jpeg.len()
            )
            .unwrap();
            file.write_all(&jpeg).unwrap();
            file.write_all(b"\r\n--ffmpeg\r\n").unwrap();
        }
    }
}

#[test]
fn cached_video_card_changes_real_mock_pixels_freezes_and_keeps_its_reference_private() {
    let root = std::env::temp_dir().join(format!("vk-short-video-{}", random_id().unwrap()));
    fs::create_dir(&root).unwrap();
    let mut mock = Mock { root, child: None };
    write_clip(&mock.root.join(CLIP));
    let config_path = mock.root.join("test.toml");
    let mut card = Card::metric(Metric::Image);
    card.image.as_mut().unwrap().path = CLIP.into();
    card.placement = Some(CardPlacement {
        x: 50,
        y: 60,
        width: 160,
        height: 100,
    });
    let mut config = Config {
        cards: vec![card],
        ..Default::default()
    };
    config.background.effect = Effect::Off;
    config.background.dim = 0;
    config.background.solid = Some([8, 11, 13]);
    config.display.fps = 4;
    config.presets = vec![Preset::capture("Local clip".into(), &config)];
    config.save(&config_path).unwrap();

    let instance = random_id().unwrap();
    mock.child = Some(
        Command::new(DAEMON)
            .args(["serve", "--demo", "--no-tray", "--config"])
            .arg(&config_path)
            .env(vk_core::ipc::MANAGED_MOCK_INSTANCE_ENV, &instance)
            .env_remove(vk_core::managed_exit::OPT_IN_ENV)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let (endpoint, state) = wait(|| {
        let ep = Endpoint::client(&config_path).ok()?;
        let state = ep.send(Request::State).ok()?.state?;
        Some((ep, state))
    });
    assert!(state.mock && state.demo && state.persisted);
    assert_eq!(state.instance, instance);
    let active = state.config.cards[0].image.as_ref().unwrap();
    let saved = state.config.presets[0].cards[0].image.as_ref().unwrap();
    assert_eq!(active.path, CLIP);
    assert_eq!(saved.path, CLIP);

    let ctl = Command::new(DAEMON)
        .args(["ctl", "--config"])
        .arg(&config_path)
        .arg("status")
        .output()
        .unwrap();
    assert!(ctl.status.success());
    assert!(!String::from_utf8(ctl.stdout).unwrap().contains(CLIP));
    assert!(fs::read_to_string(&config_path).unwrap().contains(CLIP));

    let center = |p: &[u8]| {
        let i = (110 * WIDTH + 130) * 4;
        [p[i], p[i + 1], p[i + 2], p[i + 3]]
    };
    wait(|| sample(&endpoint).filter(|p| center(p)[0] > 190 && center(p)[2] < 25));
    wait(|| sample(&endpoint).filter(|p| center(p)[2] > 190 && center(p)[0] < 25));

    assert!(endpoint.send(Request::Pause).unwrap().ok);
    let frozen = wait(|| sample(&endpoint));
    thread::sleep(Duration::from_millis(640));
    assert_eq!(wait(|| sample(&endpoint)), frozen);
    assert!(endpoint.send(Request::Resume).unwrap().ok);
    wait(|| sample(&endpoint).filter(|p| center(p) != center(&frozen)));

    assert!(endpoint.send(Request::Black).unwrap().ok);
    let is_black = |p: &[u8]| p.as_chunks::<4>().0.iter().all(|px| *px == [0, 0, 0, 255]);
    wait(|| sample(&endpoint).filter(|p| is_black(p)));
    thread::sleep(Duration::from_millis(640));
    assert!(is_black(&wait(|| sample(&endpoint))));
    assert!(endpoint.send(Request::Resume).unwrap().ok);
    wait(|| sample(&endpoint).filter(|p| center(p)[0] > 190 || center(p)[2] > 190));
    assert!(
        endpoint
            .send(Request::QuitMockAt {
                instance,
                revision: state.revision
            })
            .unwrap()
            .ok
    );
    assert!(wait(|| mock.child.as_mut().unwrap().try_wait().unwrap()).success());
}
