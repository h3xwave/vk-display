use std::{io::Cursor, sync::mpsc, thread};
use vk_core::monitor::{Music, Reading};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::{
    Media::Control::{
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Playback,
    },
    Storage::Streams::DataReader,
};

type MediaResult = Result<Option<Music>, String>;
type MediaLink = (mpsc::SyncSender<()>, mpsc::Receiver<MediaResult>);

#[derive(Default)]
pub struct Media {
    link: Option<MediaLink>,
    value: Option<Music>,
    status: String,
    enabled: bool,
}
impl Media {
    pub fn request(&mut self, on: bool) {
        self.enabled = on;
        if !on {
            self.value = None;
            self.status = "已停用".into();
            self.link = None;
            return;
        }
        if self.link.is_none() {
            let (tx, rx) = mpsc::sync_channel(1);
            let (out, read) = mpsc::sync_channel(1);
            if thread::Builder::new()
                .name("vk-media".into())
                .spawn(move || worker(rx, out))
                .is_err()
            {
                self.status = "媒体线程无法启动".into();
                return;
            }
            self.link = Some((tx, read));
        }
        if let Some((t, _)) = &self.link {
            let _ = t.try_send(());
        }
    }
    pub fn pump(&mut self, r: &mut Reading) -> bool {
        if let Some((_, x)) = &self.link {
            match x.try_recv() {
                Ok(Ok(v)) => {
                    self.status = if v.is_some() {
                        "GSMTC 就绪"
                    } else {
                        "无媒体会话"
                    }
                    .into();
                    self.value = v;
                }
                Ok(Err(e)) => {
                    self.status = e;
                    self.value = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.link = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let changed = r.music != self.value;
        if changed || r.media != self.status {
            self.apply(r);
        }
        changed
    }
    pub fn apply(&self, r: &mut Reading) {
        if self.enabled {
            r.music = self.value.clone();
            r.media = self.status.clone();
        } else {
            r.music = None;
            r.media = "已停用".into();
        }
    }
}
fn worker(rx: mpsc::Receiver<()>, out: mpsc::SyncSender<MediaResult>) {
    let init = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    if let Err(e) = init {
        let _ = out.try_send(Err(format!("WinRT 初始化失败：{e}")));
        return;
    }
    struct Uninit;
    impl Drop for Uninit {
        fn drop(&mut self) {
            unsafe {
                RoUninitialize();
            }
        }
    }
    let _guard = Uninit;
    let mut manager = None;
    let mut old = String::new();
    let mut artwork = Vec::new();
    while rx.recv().is_ok() {
        let answer = (|| {
            if manager.is_none() {
                manager = Some(Manager::RequestAsync()?.get()?);
            }
            let m = manager.as_ref().unwrap();
            let Ok(s) = m.GetCurrentSession() else {
                old.clear();
                artwork.clear();
                return Ok(None);
            };
            let item = s.TryGetMediaPropertiesAsync()?.get()?;
            let title = item
                .Title()?
                .to_string()
                .chars()
                .take(160)
                .collect::<String>();
            let artist = item
                .Artist()?
                .to_string()
                .chars()
                .take(120)
                .collect::<String>();
            let key = format!(
                "{}|{title}|{artist}",
                s.SourceAppUserModelId().unwrap_or_default()
            );
            if key != old {
                artwork = cover(&item).unwrap_or_default();
                old = key;
            }
            let playing = s
                .GetPlaybackInfo()
                .and_then(|x| x.PlaybackStatus())
                .is_ok_and(|x| x == Playback::Playing);
            Ok(Some(Music {
                title,
                artist,
                playing,
                cover: artwork.clone(),
            }))
        })()
        .map_err(|e: windows::core::Error| format!("GSMTC：{e}"));
        if answer.is_err() {
            manager = None;
        }
        if let Err(mpsc::TrySendError::Disconnected(_)) = out.try_send(answer) {
            break;
        }
    }
}
fn cover(
    m: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties,
) -> Option<Vec<u8>> {
    let s = m.Thumbnail().ok()?.OpenReadAsync().ok()?.get().ok()?;
    let n = s.Size().ok()?;
    if n == 0 || n > 2 * 1024 * 1024 {
        return None;
    }
    let r = DataReader::CreateDataReader(&s.GetInputStreamAt(0).ok()?).ok()?;
    let n = r.LoadAsync(n as u32).ok()?.get().ok()?;
    let mut buf = vec![0; n as usize];
    r.ReadBytes(&mut buf).ok()?;
    let mut reader = image::ImageReader::new(Cursor::new(buf))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(16 * 1024 * 1024);
    reader.limits(limits);
    let mut rgba = reader
        .decode()
        .ok()?
        .thumbnail_exact(48, 48)
        .to_rgba8()
        .into_raw();
    for p in rgba.as_chunks_mut::<4>().0 {
        let a = u16::from(p[3]);
        for b in &mut p[..3] {
            *b = (u16::from(*b) * a / 255) as u8;
        }
        p[3] = 255;
    }
    Some(rgba)
}
