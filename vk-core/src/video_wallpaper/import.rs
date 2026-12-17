//! Import is an explicit, cancellable Studio operation. Never invoked while
//! applying a theme, opening a profile or rendering on the daemon.
use super::{MAX_BYTES, MAX_FRAMES, SECONDS, decode, index, invalid, open_local};
use serde::Deserialize;
use std::{
    fs::File,
    io::{self, Cursor, Read, Seek, Write},
    path::Path,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
struct Probe {
    streams: Vec<Stream>,
    format: Format,
}

#[derive(Deserialize)]
struct Format {
    duration: String,
    size: String,
}

#[derive(Deserialize)]
struct Stream {
    codec_name: String,
    width: u32,
    height: u32,
    avg_frame_rate: String,
}

fn validate_probe(raw: &[u8], mp4: bool, len: u64) -> io::Result<()> {
    let parse = || io::Error::other("视频没有有效的画面、时长或帧率");
    let probe: Probe = serde_json::from_slice(raw).map_err(|_| parse())?;
    let [stream] = probe.streams.as_slice() else {
        return Err(parse());
    };
    let (n, d) = stream.avg_frame_rate.split_once('/').ok_or_else(parse)?;
    let n = n.parse::<u32>().map_err(|_| parse())?;
    let d = d.parse::<u32>().map_err(|_| parse())?;
    let duration = probe.format.duration.parse::<f64>().map_err(|_| parse())?;
    if (mp4 && stream.codec_name != "h264")
        || (!mp4 && !matches!(stream.codec_name.as_str(), "vp8" | "vp9"))
    {
        return Err(io::Error::other("只支持 H.264 MP4 或 VP8/VP9 WebM"));
    }
    if probe.format.size.parse::<u64>().ok() != Some(len)
        || !(1..=1920).contains(&stream.width)
        || !(1..=1080).contains(&stream.height)
        || n == 0
        || d == 0
        || u64::from(n) > u64::from(d) * 60
        || !(0.1..=SECONDS as f64).contains(&duration)
        || len as f64 * 8.0 / duration > 50_000_000.0
    {
        return Err(io::Error::other(
            "请选择 0.1–30 秒、1920×1080 以内、≤60 FPS 和平均 ≤50 Mbps 的视频",
        ));
    }
    Ok(())
}

fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "已取消视频导入")
}

fn read_limited(
    command: &mut Command,
    file: &mut File,
    limit: u64,
    seconds: u64,
    cancel: &AtomicBool,
) -> io::Result<Vec<u8>> {
    if cancel.load(Ordering::Relaxed) {
        return Err(cancelled());
    }
    // try_clone shares the offset. fd: must see byte zero each time, and a
    // seekable regular file (not a pipe) for ordinary moov-at-end MP4s.
    file.rewind()?;
    let mut child = command
        .stdin(Stdio::from(file.try_clone()?))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| io::Error::other("无法启动本地 FFmpeg 工具，请核对版本和目录"))?;
    let mut output = child.stdout.take().expect("piped stdout").take(limit + 1);
    let start = Instant::now();
    let reader = thread::Builder::new()
        .name("vk-video-pipe".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            output.read_to_end(&mut bytes)?;
            io::Result::Ok(bytes)
        });
    let terminate = |child: &mut std::process::Child| {
        let _ = child.kill();
        let _ = child.wait();
    };
    let reader = reader.inspect_err(|_| terminate(&mut child))?;
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            break Err(cancelled());
        }
        if start.elapsed() > Duration::from_secs(seconds) {
            break Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "视频导入超时，请使用更短的视频",
            ));
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(error) => break Err(error),
        }
    };
    if status.is_err() {
        terminate(&mut child);
    }
    let bytes = reader.join().map_err(|_| invalid())??;
    if bytes.len() as u64 > limit {
        return Err(io::Error::other("视频输出超过上限，请使用更短的视频"));
    }
    if !status?.success() {
        return Err(io::Error::other(
            "无法解码，请检查视频、编码和 FFmpeg 7.1+ 工具是否完整",
        ));
    }
    Ok(bytes)
}

/// The UI must call keep() before changing the draft. Cancellation, a stale
/// profile, a closed window or a failed validation discards the new file only.
pub struct Prepared {
    name: String,
    frames: usize,
    #[cfg(windows)]
    data: crate::local_file::StagedFile,
    #[cfg(not(windows))]
    data: Temporary,
}

#[cfg(not(windows))]
struct Temporary {
    path: std::path::PathBuf,
    file: File,
    keep: bool,
}

#[cfg(not(windows))]
impl Drop for Temporary {
    fn drop(&mut self) {
        use std::os::unix::fs::MetadataExt;
        if !self.keep
            && let (Ok(owned), Ok(current)) =
                (self.file.metadata(), std::fs::symlink_metadata(&self.path))
            && (owned.dev(), owned.ino()) == (current.dev(), current.ino())
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl Prepared {
    pub fn frames(&self) -> usize {
        self.frames
    }

    pub fn keep(self) -> String {
        #[cfg(windows)]
        self.data.keep();
        #[cfg(not(windows))]
        {
            let mut data = self.data;
            data.keep = true;
        }
        self.name
    }
}

fn stage(root: &Path, bytes: &[u8], cancel: &AtomicBool) -> io::Result<Prepared> {
    let frames = index(&mut Cursor::new(bytes), bytes.len() as u64)?;
    let (offset, len) = frames[0];
    decode(&bytes[offset as usize..][..len])?;
    if cancel.load(Ordering::Relaxed) {
        return Err(cancelled());
    }
    let name = format!("vk-clip-{}.vkwall", crate::config::random_id()?);
    let path = std::path::absolute(root.join(&name))?;
    #[cfg(windows)]
    let data = crate::local_file::AnchoredFile::attach(&path)?.stage_new(|file| {
        file.write_all(bytes)?;
        file.sync_all()
    })?;
    #[cfg(not(windows))]
    let data = {
        use std::os::unix::fs::OpenOptionsExt;
        let file = File::options()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)?;
        let mut tmp = Temporary {
            file,
            path,
            keep: false,
        };
        tmp.file.write_all(bytes)?;
        tmp.file.sync_all()?;
        tmp
    };
    Ok(Prepared {
        name,
        frames: frames.len(),
        data,
    })
}

/// Invoke only the two user-confirmed tools in the selected local directory.
/// No source path enters argv. No shell, URL, file or device subprotocols.
pub fn prepare(
    ffmpeg: &Path,
    source: &Path,
    root: &Path,
    cancel: &AtomicBool,
) -> io::Result<Prepared> {
    let exe = |name: &str| format!("{name}{}", std::env::consts::EXE_SUFFIX);
    if !ffmpeg.is_absolute()
        || ffmpeg
            .file_name()
            .is_none_or(|name| !name.eq_ignore_ascii_case(exe("ffmpeg")))
        || !source.is_absolute()
    {
        return Err(io::Error::other(
            "请选择可信的本地 FFmpeg 程序及视频绝对路径",
        ));
    }
    let probe = ffmpeg.with_file_name(exe("ffprobe"));
    let mp4 = match source.extension().and_then(|x| x.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("mp4") => true,
        Some(ext) if ext.eq_ignore_ascii_case("webm") => false,
        _ => return Err(io::Error::other("仅导入 MP4 或 WebM 文件")),
    };
    #[cfg(windows)]
    for (path, ext) in [
        (ffmpeg, "exe"),
        (&probe, "exe"),
        (source, if mp4 { "mp4" } else { "webm" }),
    ] {
        if !path
            .to_str()
            .is_some_and(|s| crate::local_file::windows_path_with_extension(s, ext))
        {
            return Err(io::Error::other("需要本机固定卷上的普通文件"));
        }
    }
    let mut file = open_local(source)?;
    let size = file.metadata()?.len();
    if size == 0 || size > 96 * 1024 * 1024 {
        return Err(io::Error::other("视频为空或超过 96 MiB"));
    }
    // Keep both executables stable across the probe and conversion on Windows.
    let _ffmpeg = open_local(ffmpeg).map_err(|_| io::Error::other("无法读取所选 FFmpeg 程序"))?;
    let _ffprobe =
        open_local(&probe).map_err(|_| io::Error::other("同目录需要可信的 ffprobe 程序"))?;
    let tool = |path: &Path| {
        let mut cmd = Command::new(path);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        cmd.current_dir(ffmpeg.parent().expect("absolute executable"))
            .env_remove("FFREPORT")
            .args([
                "-v",
                "error",
                "-max_alloc",
                "67108864",
                "-max_pixels",
                "2073600",
                "-max_streams",
                "16",
                "-threads",
                "2",
                "-protocol_whitelist",
                "fd",
            ]);
        if mp4 {
            cmd.args(["-f", "mov", "-enable_drefs", "0", "-use_absolute_path", "0"]);
        } else {
            cmd.args(["-f", "matroska"]);
        }
        cmd
    };
    let metadata = read_limited(
        tool(&probe).args([
            "-select_streams",
            "V:0",
            "-show_entries",
            "stream=codec_name,width,height,avg_frame_rate:format=duration,size",
            "-of",
            "json",
            "-i",
            "fd:",
        ]),
        &mut file,
        16 * 1024,
        10,
        cancel,
    )?;
    validate_probe(&metadata, mp4, size)?;
    let filter = format!(
        "fps={},scale=960:540:force_original_aspect_ratio=decrease:force_divisible_by=2:flags=fast_bilinear,setsar=1",
        super::FPS
    );
    let frame_limit = (MAX_FRAMES + 1).to_string();
    let bytes = read_limited(
        tool(ffmpeg).args([
            "-nostdin",
            "-xerror",
            "-i",
            "fd:",
            "-an",
            "-sn",
            "-dn",
            "-map",
            "0:V:0",
            "-map_metadata",
            "-1",
            "-filter_threads",
            "1",
            "-vf",
            &filter,
            "-frames:v",
            &frame_limit,
            "-c:v",
            "mjpeg",
            "-q:v",
            "4",
            "-threads",
            "1",
            "-f",
            "mpjpeg",
            "pipe:1",
        ]),
        &mut file,
        MAX_BYTES,
        120,
        cancel,
    )?;
    stage(root, &bytes, cancel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video_wallpaper::{BOUNDARY, HEADER, Player, first};
    use std::{fs, path::PathBuf};

    fn synthetic() -> Vec<u8> {
        let mut bytes = BOUNDARY.to_vec();
        for rgb in [[220, 0, 0], [0, 0, 220]] {
            let mut jpeg = Vec::new();
            let pixels = image::RgbImage::from_pixel(16, 6, image::Rgb(rgb));
            image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
                .encode_image(&pixels)
                .unwrap();
            bytes.extend_from_slice(HEADER);
            write!(bytes, "{}\r\n\r\n", jpeg.len()).unwrap();
            bytes.extend_from_slice(&jpeg);
            bytes.extend_from_slice(b"\r\n");
            bytes.extend_from_slice(BOUNDARY);
        }
        bytes
    }

    fn directory() -> PathBuf {
        let path = std::env::temp_dir().join(crate::config::random_id().unwrap());
        fs::create_dir(&path).unwrap();
        path
    }

    #[test]
    fn probe_requires_bounded_successful_video_metadata() {
        let clip = |codec: &str, fps: &str, duration: &str, width: u32| {
            serde_json::to_vec(&serde_json::json!({
                "format":{"duration":duration,"size":"12345"},
                "streams":[{"codec_name":codec,"avg_frame_rate":fps,"width":width,"height":1080}]
            }))
            .unwrap()
        };
        for (codec, mov) in [("h264", true), ("vp8", false), ("vp9", false)] {
            let valid = clip(codec, "30000/1001", "30.000", 1920);
            validate_probe(&valid, mov, 12345).unwrap();
            assert!(validate_probe(&valid, !mov, 12345).is_err());
        }
        for rejected in [
            clip("hevc", "30/1", "5", 1920),
            clip("h264", "0/0", "2", 640),
            clip("h264", "61/1", "1", 320),
            clip("h264", "30/1", "30.1", 640),
            clip("h264", "30/1", "NaN", 640),
            clip("h264", "30/1", "1", 1921),
        ] {
            assert!(validate_probe(&rejected, true, 12345).is_err());
        }
        assert!(
            prepare(
                Path::new("ffmpeg"),
                Path::new("video.mp4"),
                Path::new("."),
                &AtomicBool::new(false)
            )
            .is_err()
        );
    }

    #[test]
    fn only_complete_staged_clips_are_kept() {
        let dir = directory();
        let data = synthetic();
        let run = AtomicBool::new(false);
        assert!(stage(&dir, &data[..data.len() - 1], &run).is_err());
        assert!(stage(&dir, &data, &AtomicBool::new(true)).is_err());
        let ready = stage(&dir, &data, &run).unwrap();
        assert_eq!(ready.frames(), 2);
        drop(ready);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let name = stage(&dir, &data, &run).unwrap().keep();
        assert_eq!(fs::read(dir.join(&name)).unwrap(), data);
        assert!(first(&format!("../{name}"), &dir).is_err());
        assert_eq!(first(&name, &dir).unwrap().width(), 16);
        assert!(index(&mut Cursor::new(data), MAX_BYTES + 1).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn precise_video_cover_crops_before_scaling_to_panel_size() {
        let dir = directory();
        let name = stage(&dir, &synthetic(), &AtomicBool::new(false))
            .unwrap()
            .keep();
        for crop in [[2500, 0, 1, 10000], [0, 8000, 10000, 1]] {
            let b = crate::config::Background {
                path: name.clone(),
                crop,
                ..Default::default()
            };
            let pixels = crate::monitor::fit_wallpaper(&b, first(&name, &dir).unwrap());
            assert_eq!(pixels.len(), crate::RGBA_BYTES);
            assert!(
                pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| p[0] > 180 && p[2] < 20)
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn short_video_card_uses_live_pixels_without_advancing_when_frozen() {
        use crate::{
            WIDTH,
            config::{Card, CardPlacement, Config, Effect, Metric},
            monitor::{Reading, Renderer},
        };

        let dir = directory();
        let name = stage(&dir, &synthetic(), &AtomicBool::new(false))
            .unwrap()
            .keep();
        let mut config = Config {
            cards: vec![Card::metric(Metric::Image)],
            ..Default::default()
        };
        config.background.effect = Effect::Off;
        config.background.dim = 0;
        config.background.solid = Some([4, 8, 12]);
        config.display.fps = 1;
        config.cards[0].placement = Some(CardPlacement {
            x: 50,
            y: 60,
            width: 160,
            height: 100,
        });
        config.cards[0].image.as_mut().unwrap().path = name.clone();

        let draw = |renderer: &mut Renderer, cfg: &Config, ms, advance| {
            renderer.set_image_time(Duration::from_millis(ms), advance);
            let pixels = renderer
                .render_live(cfg, &Reading::default(), &dir, 0, 0, None)
                .as_chunks::<4>()
                .0;
            [pixels[110 * WIDTH + 130], pixels[350 * WIDTH + 850]]
        };
        let red = |p: [u8; 4]| p[0] > 190 && p[2] < 25;
        let blue = |p: [u8; 4]| p[2] > 190 && p[0] < 25;
        let wait = |renderer: &mut Renderer, cfg: &Config, ms, color: fn([u8; 4]) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let pixels = draw(renderer, cfg, ms, true);
                if color(pixels[0]) {
                    return pixels;
                }
                assert!(Instant::now() < deadline, "video card frame did not arrive");
                thread::sleep(Duration::from_millis(4));
            }
        };

        let mut renderer = Renderer::new();
        assert!(renderer.video_card_active(&config, &dir));
        assert!(!red(draw(&mut renderer, &config, 0, false)[0]));
        let first = wait(&mut renderer, &config, 0, red);
        assert_eq!(first[1], [4, 8, 12, 255]);
        for _ in 0..4 {
            // A faster drawing source and a paused control redraw both
            // reuse the same pixels rather than consuming a video frame.
            assert_eq!(draw(&mut renderer, &config, 100, true), first);
            assert_eq!(draw(&mut renderer, &config, 1000, false), first);
        }
        assert!(blue(wait(&mut renderer, &config, 1000, blue)[0]));
        assert_eq!(wait(&mut renderer, &config, 2000, red), first);

        let mut copied = config.cards[0].clone();
        copied.image.as_mut().unwrap().path =
            "vk-clip-00000000000000000000000000000000.vkwall".into();
        config.cards.push(copied);
        let until = Instant::now() + Duration::from_secs(10);
        while renderer.video_card_active(&config, &dir) {
            draw(&mut renderer, &config, 3000, true);
            assert!(Instant::now() < until, "missing clip did not stop requests");
            thread::sleep(Duration::from_millis(4));
        }
        let unavailable = draw(&mut renderer, &config, 5000, true);
        assert!(!red(unavailable[0]) && !blue(unavailable[0]));
        config.cards.pop();
        assert!(red(wait(&mut renderer, &config, 5000, red)[0]));

        // A video wallpaper gets the same decoder. The card's green tint
        // must never appear over it, even when it refers to the same clip.
        config.cards[0].image.as_mut().unwrap().tint = Some([0, 210, 0]);
        config.cards.push(Card {
            placement: Some(CardPlacement {
                x: 350,
                y: 60,
                width: 160,
                height: 100,
            }),
            ..Card::metric(Metric::Cpu)
        });
        config.background.path = name;
        assert!(!renderer.video_card_active(&config, &dir));
        let wallpaper = wait(&mut renderer, &config, 6000, red);
        assert!(red(wallpaper[1]));
        let playing = wait(&mut renderer, &config, 7000, blue);
        assert!(blue(playing[1]));
        let opened_at = renderer.video_player_for_test().started;
        assert_eq!(opened_at, Duration::from_millis(6000));

        config.cards.remove(0);
        assert!(config.validate().is_ok());
        assert!(!renderer.video_card_active(&config, &dir));
        assert_eq!(draw(&mut renderer, &config, 7000, true), playing);
        let player = renderer.video_player_for_test();
        assert!(player.worker.is_some() && !player.reopen);
        assert_eq!((player.started, player.count), (opened_at, 2));
        assert_eq!(wait(&mut renderer, &config, 8000, red), wallpaper);
        assert_eq!(wait(&mut renderer, &config, 9000, blue), playing);

        config.background.path.clear();
        config.cards[0].visible = false;
        assert!(!renderer.video_card_active(&config, &dir));
        assert_eq!(
            draw(&mut renderer, &config, 10000, true)[1],
            [4, 8, 12, 255]
        );
        drop(renderer);
        // The worker releases a fixed-volume handle when dropped. Let its
        // own thread finish before removing our temporary fixture on Windows.
        let until = Instant::now() + Duration::from_secs(10);
        while dir.exists() && fs::remove_dir_all(&dir).is_err() {
            assert!(Instant::now() < until, "video fixture handle not released");
            thread::sleep(Duration::from_millis(4));
        }
    }

    #[test]
    fn latest_frame_seeks_skips_and_loops_without_advancing_while_paused() {
        let dir = directory();
        let run = AtomicBool::new(false);
        let data = synthetic();
        let name = stage(&dir, &data, &run).unwrap().keep();
        let b = crate::config::Background {
            path: name,
            ..Default::default()
        };
        let mut player = Player::default();
        let wait = |player: &mut Player, millis| {
            let deadline = Instant::now() + Duration::from_secs(120);
            player.set_time(Duration::from_millis(millis));
            loop {
                if let Some(pixels) = player.update(&b, &dir).unwrap() {
                    return pixels;
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(3));
            }
        };
        let red = wait(&mut player, 0);
        assert!(red[0] > 180 && red[2] < 20);
        let blue = wait(&mut player, 1000); // skip straight to frame 15 % 2
        assert!(blue[2] > 180 && blue[0] < 20);
        assert!(player.update(&b, &dir).unwrap().is_none());
        let looped = wait(&mut player, 2000);
        assert_eq!(looped, red);
        // Exercise the real replacement boundary without racing the Windows file lock.
        player.reset();
        let missing = crate::config::Background {
            path: "missing.vkwall".to_owned(),
            ..b
        };
        let deadline = Instant::now() + Duration::from_secs(120);
        while !player.failed() {
            let _ = player.update(&missing, &dir);
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(3));
        }
        assert!(player.fallback().is_none());
        fs::remove_dir_all(&dir).unwrap();
    }
}
