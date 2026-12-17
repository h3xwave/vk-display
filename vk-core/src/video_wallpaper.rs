//! Local-only muted clips. Only Studio's explicit import runs external tools.
//! Profiles and the daemon refer only to the bounded, seekable MJPEG cache.
//! A renderer owns one playback worker for either a wallpaper or one card.
mod import;
use crate::config::Background;
use image::{DynamicImage, ImageFormat, ImageReader};
pub use import::{Prepared, prepare};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Cursor, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

const FPS: usize = 15;
const SECONDS: usize = 30;
const MAX_FRAMES: usize = SECONDS * FPS;
const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_JPEG: usize = 512 * 1024;
const BOUNDARY: &[u8] = b"--ffmpeg\r\n";
const HEADER: &[u8] = b"Content-type: image/jpeg\r\nContent-length: ";

pub fn is_clip(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("vkwall"))
}

/// Imported clips are always simple profile-local references, never
/// original video paths, URLs or helper commands.
pub fn is_cache_ref(name: &str) -> bool {
    name.strip_prefix("vk-clip-")
        .and_then(|s| s.strip_suffix(".vkwall"))
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "动态壁纸缓存不完整或超限，请重新导入",
    )
}

// Each frame is independently seekable; neither the full file nor a playback
// queue is kept resident. Parse only the multipart format our importer writes.
fn index(file: &mut (impl BufRead + Seek), size: u64) -> io::Result<Vec<(u64, usize)>> {
    if size > MAX_BYTES {
        return Err(invalid());
    }
    fn expect(file: &mut impl Read, bytes: &[u8]) -> io::Result<()> {
        let mut buf = [0; 64];
        file.read_exact(&mut buf[..bytes.len()])?;
        if &buf[..bytes.len()] != bytes {
            return Err(invalid());
        }
        Ok(())
    }
    let mut frames = Vec::new();
    expect(file, BOUNDARY)?;
    while file.stream_position()? < size {
        if frames.len() == MAX_FRAMES {
            return Err(invalid());
        }
        expect(file, HEADER)?;
        let mut len = 0_usize;
        for digit in 0..=6 {
            let mut byte = [0];
            file.read_exact(&mut byte)?;
            if byte[0] == b'\r' {
                break;
            }
            if digit == 6 || !byte[0].is_ascii_digit() {
                return Err(invalid());
            }
            len = len * 10 + usize::from(byte[0] - b'0');
        }
        if !(4..=MAX_JPEG).contains(&len) {
            return Err(invalid());
        }
        expect(file, b"\n\r\n")?;
        let offset = file.stream_position()?;
        if offset + len as u64 > size {
            return Err(invalid());
        }
        expect(file, &[0xff, 0xd8])?;
        file.seek(SeekFrom::Start(offset + len as u64 - 2))?;
        expect(file, &[0xff, 0xd9, b'\r', b'\n'])?;
        expect(file, BOUNDARY)?;
        frames.push((offset, len));
    }
    if frames.len() < 2 || file.stream_position()? != size {
        return Err(invalid());
    }
    Ok(frames)
}

fn decode(bytes: &[u8]) -> io::Result<DynamicImage> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(960);
    limits.max_image_height = Some(540);
    limits.max_alloc = Some(16 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().map_err(|_| invalid())
}

fn open_local(path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        crate::local_file::AnchoredFile::attach(&std::path::absolute(path)?)?.read_stable()
    }
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{Mode, OFlags, open};
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let file = File::from(open(path, flags, Mode::empty())?);
        if !file.metadata()?.is_file() {
            return Err(invalid());
        }
        Ok(file)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        if !std::fs::symlink_metadata(path)?.is_file() {
            return Err(invalid());
        }
        File::open(path)
    }
}

struct Clip {
    file: BufReader<File>,
    frames: Vec<(u64, usize)>,
}

impl Clip {
    fn open(name: &str, root: &Path) -> io::Result<Self> {
        if !is_cache_ref(name) {
            return Err(invalid());
        }
        let mut file = BufReader::new(open_local(&root.join(name))?);
        let size = file.get_ref().metadata()?.len();
        let frames = index(&mut file, size)?;
        Ok(Self { file, frames })
    }

    fn frame(&mut self, i: usize) -> io::Result<DynamicImage> {
        let (offset, len) = self.frames[i];
        self.file.seek(SeekFrom::Start(offset))?;
        let mut bytes = vec![0; len];
        self.file.read_exact(&mut bytes)?;
        decode(&bytes)
    }
}

pub(crate) fn first(name: &str, root: &Path) -> io::Result<DynamicImage> {
    Clip::open(name, root)?.frame(0)
}

enum Work {
    Open(PathBuf, Surface),
    Frame(usize),
    Release,
}

enum Surface {
    Wallpaper(Background),
    Card(String),
}

impl Surface {
    fn path(&self) -> &str {
        match self {
            Self::Wallpaper(background) => &background.path,
            Self::Card(name) => name,
        }
    }

    fn present(&self, frame: DynamicImage) -> Pixels {
        match self {
            Self::Wallpaper(background) => {
                Pixels::Wallpaper(crate::monitor::fit_wallpaper(background, frame))
            }
            Self::Card(_) => Pixels::Card(frame.into_rgba8()),
        }
    }
}

enum Pixels {
    Wallpaper(Vec<u8>),
    Card(image::RgbaImage),
}

struct Reply {
    count: usize,
    pixels: Pixels,
}

struct Worker {
    tx: mpsc::SyncSender<Work>,
    rx: mpsc::Receiver<io::Result<Reply>>,
}

impl Worker {
    fn start() -> io::Result<Self> {
        let (tx, jobs) = mpsc::sync_channel(2);
        let (results, rx) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("vk-video-playback".into())
            .spawn(move || {
                let mut source: Option<(Clip, Surface)> = None;
                while let Ok(job) = jobs.recv() {
                    let i = match job {
                        Work::Open(root, surface) => {
                            source = Clip::open(surface.path(), &root)
                                .ok()
                                .map(|clip| (clip, surface));
                            0
                        }
                        Work::Frame(i) => i,
                        Work::Release => {
                            source = None;
                            continue;
                        }
                    };
                    let result = source
                        .as_mut()
                        .ok_or_else(invalid)
                        .and_then(|(clip, surface)| {
                            let image = clip.frame(i)?;
                            Ok(Reply {
                                count: clip.frames.len(),
                                pixels: surface.present(image),
                            })
                        });
                    if results.send(result).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self { tx, rx })
    }
}

/// At most one request in flight. If playback falls behind, seek to the
/// frame for the latest display time instead of consuming stale frame jobs.
#[derive(Default)]
pub(crate) struct Player {
    worker: Option<Worker>,
    waiting: bool,
    reopen: bool,
    failed: bool,
    count: usize,
    requested: usize,
    now: Duration,
    started: Duration,
    first: Option<Vec<u8>>,
}

impl Player {
    pub fn set_time(&mut self, time: Duration) {
        self.now = time;
    }

    pub fn reset(&mut self) {
        self.first = None;
        self.count = 0;
        self.reopen = true;
        self.failed = false;
        // Invalidate an in-flight decode, even when A -> B -> A has changed
        // back since the last render. We retain at most one decoder thread.
        if let Some(worker) = &self.worker {
            let _ = worker.tx.try_send(Work::Release);
        }
    }

    pub fn failed(&self) -> bool {
        self.failed
    }

    pub fn update(&mut self, b: &Background, root: &Path) -> io::Result<Option<Vec<u8>>> {
        match self.receive(root, || Surface::Wallpaper(b.clone()), true)? {
            Some(Pixels::Wallpaper(pixels)) => Ok(Some(pixels)),
            Some(Pixels::Card(_)) => Err(invalid()),
            None => Ok(None),
        }
    }

    pub fn update_card(
        &mut self,
        name: &str,
        root: &Path,
        request_frame: bool,
    ) -> io::Result<Option<image::RgbaImage>> {
        match self.receive(root, || Surface::Card(name.to_owned()), request_frame)? {
            Some(Pixels::Card(pixels)) => Ok(Some(pixels)),
            Some(Pixels::Wallpaper(_)) => Err(invalid()),
            None => Ok(None),
        }
    }

    fn receive(
        &mut self,
        root: &Path,
        surface: impl FnOnce() -> Surface,
        request_frame: bool,
    ) -> io::Result<Option<Pixels>> {
        if self.failed {
            return Ok(None);
        }
        let result = self.poll(root, surface, request_frame);
        if result.is_err() {
            self.failed = true;
            self.worker = None;
            self.waiting = false;
        }
        result
    }

    pub fn fallback(&mut self) -> Option<Vec<u8>> {
        self.first.take()
    }

    fn poll(
        &mut self,
        root: &Path,
        surface: impl FnOnce() -> Surface,
        request_frame: bool,
    ) -> io::Result<Option<Pixels>> {
        if self.worker.is_none() {
            if !request_frame {
                return Ok(None);
            }
            self.worker = Some(Worker::start()?);
            self.reopen = true;
        }
        let worker = self.worker.as_ref().expect("new or retained worker");
        let mut pixels = None;
        if self.waiting {
            let reply = match worker.rx.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return Ok(None),
                Err(mpsc::TryRecvError::Disconnected) => return Err(invalid()),
            };
            self.waiting = false;
            if !self.reopen {
                let reply = reply?;
                if self.count == 0 {
                    self.started = self.now;
                    // The card already retains its latest good frame. Only
                    // wallpaper uses the separate first-frame fallback.
                    if let Pixels::Wallpaper(first) = &reply.pixels {
                        self.first = Some(first.clone());
                    }
                }
                self.count = reply.count;
                pixels = Some(reply.pixels);
            }
        }
        if !request_frame {
            return Ok(pixels);
        }
        let (job, i) = if self.reopen {
            (Work::Open(root.to_owned(), surface()), 0)
        } else {
            let elapsed = self.now.saturating_sub(self.started);
            let i =
                ((elapsed.as_nanos() * FPS as u128 / 1_000_000_000) % self.count as u128) as usize;
            if i == self.requested {
                return Ok(pixels);
            }
            (Work::Frame(i), i)
        };
        match worker.tx.try_send(job) {
            Ok(()) => {
                self.requested = i;
                self.reopen = false;
                self.waiting = true;
            }
            Err(mpsc::TrySendError::Full(_)) => {} // releasing a previous file
            Err(mpsc::TrySendError::Disconnected(_)) => return Err(invalid()),
        }
        Ok(pixels)
    }
}
