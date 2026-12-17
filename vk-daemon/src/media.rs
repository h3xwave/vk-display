use crate::media_permission::{Grant, Permission};
use std::{
    io::Cursor,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use vk_core::{
    config::{Config, random_id},
    ipc::{MediaAction, MediaControlError as Failure, MediaControls},
    monitor::{Music, MusicProgress, Reading},
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::{
    Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Playback,
    },
    Storage::Streams::DataReader,
};
use windows_future::{AsyncStatus, IAsyncOperation};

mod timeline;
use timeline::{Report, Timeline};

const POLL_TIMEOUT: Duration = Duration::from_millis(1200);
const COMMAND_TIMEOUT: Duration = Duration::from_millis(1600);

enum Job {
    Poll(u64),
    Control {
        epoch: u64,
        grant: Grant,
        session: String,
        action: MediaAction,
        deadline: Instant,
    },
}
struct Track {
    music: Music,
    progress: Option<MusicProgress>,
}
struct Snapshot {
    music: Option<Track>,
    controls: Option<MediaControls>,
}
enum Event {
    Sample(u64, Result<Option<Snapshot>, String>),
    Control(u64, Grant, String, Result<(), Failure>),
}
type MediaLink = (mpsc::SyncSender<Job>, mpsc::Receiver<Event>);

#[derive(Default)]
pub struct Media {
    link: Option<MediaLink>,
    value: Option<Track>,
    controls: Option<MediaControls>,
    status: String,
    enabled: bool,
    epoch: Arc<AtomicU64>,
    permission: Arc<Permission>,
    poll_pending: bool,
    control_pending: bool,
}
impl Media {
    pub fn request(&mut self, on: bool) {
        if self.enabled != on {
            self.epoch.fetch_add(1, Ordering::AcqRel);
            self.enabled = on;
        }
        if !on {
            self.value = None;
            self.controls = None;
            self.status = "已停用".into();
            // Keep one worker until the outstanding command confirms/cancels,
            // so re-enabling cannot issue a second, overlapping media action.
            return;
        }
        if self.link.is_none() {
            let (tx, rx) = mpsc::sync_channel(1);
            let (out, read) = mpsc::sync_channel(1);
            let epoch = self.epoch.clone();
            let permission = self.permission.clone();
            if thread::Builder::new()
                .name("vk-media".into())
                .spawn(move || worker(rx, out, epoch, permission))
                .is_err()
            {
                self.status = "媒体线程无法启动".into();
                return;
            }
            self.link = Some((tx, read));
        }
        if !self.poll_pending
            && !self.control_pending
            && let Some((t, _)) = &self.link
        {
            self.poll_pending = t
                .try_send(Job::Poll(self.epoch.load(Ordering::Acquire)))
                .is_ok();
        }
    }

    pub fn allow_control(&self, allowed: bool) {
        self.permission.observe(allowed);
    }

    pub fn controls(&self) -> Option<MediaControls> {
        let grant = self.permission.grant()?;
        let mut controls = self.controls.clone()?;
        controls.session = grant.bind(&controls.session);
        controls.pending = self.control_pending;
        Some(controls)
    }

    pub fn control(&mut self, session: String, action: MediaAction) -> Result<(), &'static str> {
        let grant = self
            .permission
            .grant()
            .ok_or("当前 Windows 会话未确认解锁")?;
        let caps = self
            .controls
            .as_mut()
            .filter(|_| self.enabled)
            .ok_or("当前无可控制的媒体会话")?;
        if grant.bind(&caps.session) != session {
            return Err("媒体会话已改变，请重新确认");
        }
        if !caps.supports(action) {
            return Err("当前媒体会话不支持此操作");
        }
        if self.control_pending {
            return Err("请等待上一项媒体操作完成");
        }
        let (tx, _) = self.link.as_ref().ok_or("媒体线程不可用")?;
        tx.try_send(Job::Control {
            epoch: self.epoch.load(Ordering::Acquire),
            grant,
            session: caps.session.clone(),
            action,
            deadline: Instant::now() + COMMAND_TIMEOUT,
        })
        .map_err(|_| "媒体线程当前不可用，请稍后重试")?;
        caps.error = None;
        self.control_pending = true;
        Ok(())
    }

    pub fn pump(&mut self, r: &mut Reading, cfg: &Config) -> bool {
        if let Some((_, x)) = &self.link {
            let epoch = self.epoch.load(Ordering::Acquire);
            match x.try_recv() {
                Ok(Event::Sample(generation, result)) => {
                    self.poll_pending = false;
                    if generation == epoch && self.enabled {
                        match result {
                            Ok(Some(s)) => {
                                self.status = "GSMTC 就绪".into();
                                self.value = s.music;
                                let old = self.controls.take();
                                self.controls = s.controls.map(|mut caps| {
                                    caps.error = old
                                        .filter(|prev| prev.session == caps.session)
                                        .and_then(|prev| prev.error)
                                        .or(caps.error);
                                    caps
                                });
                            }
                            Ok(None) => {
                                self.status = "无媒体会话".into();
                                self.value = None;
                                self.controls = None;
                            }
                            Err(e) => {
                                self.status = e;
                                self.value = None;
                                self.controls = None;
                            }
                        }
                    }
                }
                Ok(Event::Control(generation, grant, session, result)) => {
                    self.control_pending = false;
                    if generation == epoch
                        && self.permission.current(grant)
                        && let Some(caps) = &mut self.controls
                        && caps.session == session
                    {
                        caps.error = result.err();
                        if matches!(
                            caps.error,
                            Some(Failure::SessionChanged | Failure::TimedOut)
                        ) {
                            // Disable stale/uncertain control capabilities until
                            // the worker has polled the current session.
                            if let Some(track) = &mut self.value {
                                track.progress = None;
                            }
                            caps.previous = false;
                            caps.toggle = false;
                            caps.next = false;
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.link = None;
                    self.poll_pending = false;
                    self.control_pending = false;
                    if self.enabled {
                        self.status = "媒体线程不可用".into();
                        self.value = None;
                        self.controls = None;
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let changed = r.music.as_ref() != self.value.as_ref().map(|t| &t.music);
        let progress_changed =
            r.update_music_progress(cfg, self.value.as_ref().and_then(|t| t.progress));
        if changed || r.media != self.status {
            self.apply(r);
        }
        changed || progress_changed
    }
    pub fn apply(&self, r: &mut Reading) {
        if self.enabled {
            r.music = self.value.as_ref().map(|t| t.music.clone());
            r.music_progress = self.value.as_ref().and_then(|t| t.progress);
            r.media = self.status.clone();
        } else {
            r.music = None;
            r.music_progress = None;
            r.media = "已停用".into();
        }
    }
}
impl Drop for Media {
    fn drop(&mut self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }
}

fn bounded<T: windows::core::RuntimeType + 'static>(
    operation: &IAsyncOperation<T>,
    deadline: Instant,
) -> Result<T, Failure> {
    loop {
        match operation.Status().map_err(|_| Failure::NotConfirmed)? {
            AsyncStatus::Completed => {
                return operation.GetResults().map_err(|_| Failure::NotConfirmed);
            }
            AsyncStatus::Started if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(10))
            }
            AsyncStatus::Started => {
                let _ = operation.Cancel();
                return Err(Failure::TimedOut);
            }
            _ => return Err(Failure::NotConfirmed),
        }
    }
}

fn capabilities(s: &Session, token: String) -> Option<MediaControls> {
    let ops = s.GetPlaybackInfo().ok()?.Controls().ok()?;
    Some(MediaControls {
        session: token,
        previous: ops.IsPreviousEnabled().unwrap_or(false),
        toggle: ops.IsPlayPauseToggleEnabled().unwrap_or(false),
        next: ops.IsNextEnabled().unwrap_or(false),
        pending: false,
        error: None,
    })
}
fn begin_action(
    current: Option<(&str, &Session)>,
    manager: Option<&Manager>,
    session: &str,
    action: MediaAction,
    active: impl Fn() -> bool,
    deadline: Instant,
) -> Result<IAsyncOperation<bool>, Failure> {
    let (token, prior) = current
        .filter(|(token, _)| *token == session)
        .ok_or(Failure::SessionChanged)?;
    let m = manager.ok_or(Failure::SessionChanged)?;
    let now = m.GetCurrentSession().map_err(|_| Failure::SessionChanged)?;
    if &now != prior || !active() {
        return Err(Failure::SessionChanged);
    }
    let caps = capabilities(&now, token.to_owned()).ok_or(Failure::Unsupported)?;
    if !caps.supports(action) {
        return Err(Failure::Unsupported);
    }
    // A click may sit behind artwork/metadata. Do not issue a late action.
    if Instant::now() >= deadline {
        return Err(Failure::TimedOut);
    }
    if !active() || m.GetCurrentSession().ok().as_ref() != Some(&now) {
        return Err(Failure::SessionChanged);
    }
    if Instant::now() >= deadline {
        return Err(Failure::TimedOut);
    }
    if !active() {
        return Err(Failure::SessionChanged);
    }
    match action {
        MediaAction::Previous => now.TrySkipPreviousAsync(),
        MediaAction::TogglePlayPause => now.TryTogglePlayPauseAsync(),
        MediaAction::Next => now.TrySkipNextAsync(),
    }
    .map_err(|_| Failure::NotConfirmed)
}

fn await_action(
    operation: &IAsyncOperation<bool>,
    deadline: Instant,
    active: impl Fn() -> bool,
) -> Result<(), Failure> {
    loop {
        match operation.Status() {
            Ok(AsyncStatus::Completed) => {
                return if operation.GetResults().unwrap_or(false) {
                    Ok(())
                } else {
                    Err(Failure::NotConfirmed)
                };
            }
            Ok(AsyncStatus::Started) if active() && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(10))
            }
            Ok(AsyncStatus::Started) => {
                let _ = operation.Cancel();
                return Err(if active() {
                    Failure::TimedOut
                } else {
                    Failure::SessionChanged
                });
            }
            Ok(_) | Err(_) => return Err(Failure::NotConfirmed),
        }
    }
}

fn terminal(operation: &IAsyncOperation<bool>) -> bool {
    matches!(
        operation.Status(),
        Ok(AsyncStatus::Completed | AsyncStatus::Canceled | AsyncStatus::Error)
    )
}

fn read_timeline(session: &Session) -> Option<Report> {
    let t = session.GetTimelineProperties().ok()?;
    Some(Report {
        start: t.StartTime().ok()?.Duration,
        end: t.EndTime().ok()?.Duration,
        position: t.Position().ok()?.Duration,
        min_seek: t.MinSeekTime().ok()?.Duration,
        max_seek: t.MaxSeekTime().ok()?.Duration,
        updated: t.LastUpdatedTime().ok()?.UniversalTime,
    })
}

fn worker(
    rx: mpsc::Receiver<Job>,
    out: mpsc::SyncSender<Event>,
    epoch: Arc<AtomicU64>,
    permission: Arc<Permission>,
) {
    if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
        let _ = out.try_send(Event::Sample(
            epoch.load(Ordering::Acquire),
            Err("WinRT 无法初始化".into()),
        ));
        return;
    }
    struct Uninit;
    impl Drop for Uninit {
        fn drop(&mut self) {
            unsafe { RoUninitialize() }
        }
    }
    let _guard = Uninit;
    let mut manager: Option<Manager> = None;
    let mut current: Option<(String, Session)> = None;
    let mut track_key = None;
    let mut timeline = Timeline::default();
    let mut timeline_session = None;
    let mut artwork = Vec::new();
    let mut last_epoch = None;
    let mut unresolved = None;
    while let Ok(job) = rx.recv() {
        let generation = match &job {
            Job::Poll(g) | Job::Control { epoch: g, .. } => *g,
        };
        let active = || generation == epoch.load(Ordering::Acquire);
        if last_epoch != Some(generation) {
            current = None;
            timeline = Timeline::default();
            timeline_session = None;
            track_key = None;
            artwork.clear();
            last_epoch = Some(generation);
        }
        // Cancel is best effort. An operation already accepted by the OS can
        // finish later: never overlap it with a retry while still unresolved.
        if unresolved.as_ref().is_some_and(terminal) {
            unresolved = None;
        }
        let event = match job {
            Job::Control {
                grant,
                session,
                action,
                deadline,
                ..
            } => {
                let active = || active() && permission.current(grant);
                let result = if unresolved.is_some() {
                    Err(Failure::TimedOut)
                } else {
                    begin_action(
                        current.as_ref().map(|(t, s)| (t.as_str(), s)),
                        manager.as_ref(),
                        &session,
                        action,
                        active,
                        deadline,
                    )
                    .and_then(|operation| {
                        let result = await_action(&operation, deadline, active);
                        if !terminal(&operation) {
                            let _ = operation.Cancel();
                            unresolved = Some(operation);
                        }
                        result
                    })
                };
                if permission.current(grant)
                    && matches!(result, Err(Failure::SessionChanged | Failure::TimedOut))
                    && current.as_ref().is_some_and(|(token, _)| token == &session)
                {
                    timeline.invalidate();
                    if result == Err(Failure::SessionChanged) {
                        current = None;
                    }
                }
                Event::Control(generation, grant, session, result)
            }
            Job::Poll(_) => {
                let answer = (|| {
                    if !active() {
                        return Ok(None);
                    }
                    let deadline = Instant::now() + POLL_TIMEOUT;
                    if manager.is_none() {
                        let op = Manager::RequestAsync().map_err(|_| Failure::NotConfirmed)?;
                        manager = Some(bounded(&op, deadline)?);
                    }
                    let m = manager.as_ref().unwrap();
                    let Ok(s) = m.GetCurrentSession() else {
                        timeline.invalidate();
                        current = None;
                        track_key = None;
                        artwork.clear();
                        return Ok(None);
                    };
                    // Keep the timestamp watermark through temporary query
                    // failures; a genuinely new session gets its own timeline.
                    if timeline_session.as_ref() != Some(&s) {
                        timeline = Timeline::default();
                        timeline_session = Some(s.clone());
                    }
                    if current.as_ref().is_none_or(|(_, prev)| prev != &s) {
                        current = random_id().ok().map(|token| (token, s.clone()));
                        track_key = None;
                        artwork.clear();
                    }
                    let mut controls = current
                        .as_ref()
                        .and_then(|(t, _)| capabilities(&s, t.clone()));
                    if unresolved.is_some()
                        && let Some(caps) = &mut controls
                    {
                        caps.previous = false;
                        caps.toggle = false;
                        caps.next = false;
                        caps.error = Some(Failure::TimedOut);
                    }
                    let item = s
                        .TryGetMediaPropertiesAsync()
                        .ok()
                        .and_then(|op| bounded(&op, deadline).ok());
                    let music = item.and_then(|item| -> Option<Track> {
                        let title = item
                            .Title()
                            .ok()?
                            .to_string()
                            .chars()
                            .take(160)
                            .collect::<String>();
                        let artist = item
                            .Artist()
                            .ok()?
                            .to_string()
                            .chars()
                            .take(120)
                            .collect::<String>();
                        let key = (title.clone(), artist.clone(), item.TrackNumber().ok());
                        let track_changed = track_key.as_ref() != Some(&key);
                        if track_changed {
                            artwork = cover(&item, deadline).unwrap_or_default();
                            track_key = Some(key);
                        }
                        let status = s.GetPlaybackInfo().and_then(|x| x.PlaybackStatus()).ok();
                        let report = if matches!(status, Some(Playback::Playing | Playback::Paused))
                            && !title.trim().is_empty()
                            && Instant::now() < deadline
                        {
                            read_timeline(&s)
                        } else {
                            None
                        };
                        let mut progress = timeline.observe(track_changed, report);
                        if Instant::now() >= deadline {
                            timeline.invalidate();
                            progress = None;
                        }
                        Some(Track {
                            music: Music {
                                title,
                                artist,
                                playing: status == Some(Playback::Playing),
                                cover: artwork.clone(),
                            },
                            progress,
                        })
                    });
                    if music.is_none() {
                        // Metadata can fail or time out before reaching the
                        // timeline query; don't reuse its previous confirmation.
                        timeline.invalidate();
                    }
                    // A session may change while metadata or artwork is in flight.
                    if !active() || m.GetCurrentSession().ok().as_ref() != Some(&s) {
                        timeline.invalidate();
                        current = None;
                        return Ok(None);
                    }
                    Ok(Some(Snapshot { music, controls }))
                })()
                .map_err(|e| match e {
                    Failure::TimedOut => "GSMTC 查询超时".to_owned(),
                    _ => "GSMTC 查询失败".to_owned(),
                });
                if answer.is_err() {
                    timeline.invalidate();
                    manager = None;
                    current = None;
                }
                Event::Sample(generation, answer)
            }
        };
        if out.send(event).is_err() {
            break;
        }
    }
}
fn cover(
    m: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties,
    deadline: Instant,
) -> Option<Vec<u8>> {
    let s = bounded(&m.Thumbnail().ok()?.OpenReadAsync().ok()?, deadline).ok()?;
    let n = s.Size().ok()?;
    if n == 0 || n > 2 * 1024 * 1024 {
        return None;
    }
    let r = DataReader::CreateDataReader(&s.GetInputStreamAt(0).ok()?).ok()?;
    let n = bounded(&r.LoadAsync(n as u32).ok()?, deadline).ok()?;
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

#[cfg(test)]
mod tests {
    use super::*;

    struct Harness {
        media: Media,
        work: mpsc::Receiver<Job>,
        events: mpsc::SyncSender<Event>,
    }

    fn simulated_worker() -> Harness {
        let (write, work) = mpsc::sync_channel(1);
        let (events, read) = mpsc::sync_channel(1);
        let media = Media {
            enabled: true,
            link: Some((write, read)),
            controls: Some(MediaControls {
                session: "fixture-token".into(),
                previous: true,
                toggle: true,
                next: false,
                pending: false,
                error: None,
            }),
            value: None,
            status: String::new(),
            epoch: Arc::default(),
            permission: Arc::default(),
            poll_pending: false,
            control_pending: false,
        };
        media.allow_control(true);
        Harness {
            media,
            work,
            events,
        }
    }

    #[test]
    fn media_poll_updates_progress_without_controls_or_stale_session_data() {
        use vk_core::config::{Card, Metric};
        let Harness {
            mut media,
            work,
            events,
        } = simulated_worker();
        let mut reading = Reading::default();
        let cfg = Config {
            cards: vec![Card::metric(Metric::Music)],
            ..Config::default()
        };
        let song = |generation, position| {
            Event::Sample(
                generation,
                Ok(Some(Snapshot {
                    music: Some(Track {
                        music: Music {
                            title: "Fixture".into(),
                            ..Music::default()
                        },
                        progress: Some(MusicProgress {
                            position_ms: position,
                            duration_ms: 180_000,
                        }),
                    }),
                    controls: None,
                })),
            )
        };
        events.send(song(0, 60_000)).unwrap();
        assert!(media.pump(&mut reading, &cfg));
        assert_eq!(reading.music_progress.unwrap().position_ms, 60_000);
        events.send(song(0, 60_001)).unwrap();
        assert!(!media.pump(&mut reading, &cfg));
        assert_eq!(reading.music_progress.unwrap().position_ms, 60_001);
        events.send(song(0, 5_000)).unwrap();
        assert!(media.pump(&mut reading, &cfg));
        assert_eq!(reading.music_progress.unwrap().position_ms, 5_000);
        events.send(Event::Sample(0, Ok(None))).unwrap();
        assert!(media.pump(&mut reading, &cfg));
        assert!(reading.music.is_none() && reading.music_progress.is_none());
        media.request(false);
        events.send(song(0, 90_000)).unwrap();
        media.pump(&mut reading, &cfg);
        assert!(reading.music.is_none() && reading.music_progress.is_none());
        assert!(work.try_recv().is_err());
    }

    #[test]
    fn only_current_supported_actions_enter_the_bounded_media_queue() {
        let Harness {
            mut media,
            work,
            events,
        } = simulated_worker();
        let mut reading = Reading::default();
        let shown = media.controls().unwrap().session;
        assert!(
            media
                .control("wrong-token".into(), MediaAction::Previous)
                .is_err()
        );
        assert!(media.control(shown.clone(), MediaAction::Next).is_err());
        assert!(work.try_recv().is_err());

        for expected in [MediaAction::Previous, MediaAction::TogglePlayPause] {
            media.control(shown.clone(), expected).unwrap();
            assert!(media.controls().unwrap().pending);
            assert!(media.control(shown.clone(), expected).is_err());
            let grant = match work.try_recv().unwrap() {
                Job::Control {
                    epoch: 0,
                    grant,
                    session,
                    action,
                    deadline,
                } => {
                    assert!(media.permission.current(grant));
                    assert_eq!(session, "fixture-token");
                    assert_eq!(action, expected);
                    assert!(deadline > Instant::now());
                    grant
                }
                _ => panic!("not the current simulated request"),
            };
            assert!(work.try_recv().is_err());
            events
                .send(Event::Control(
                    0,
                    grant,
                    "fixture-token".into(),
                    Err(Failure::NotConfirmed),
                ))
                .unwrap();
            media.pump(&mut reading, &Config::default());
            let caps = media.controls().unwrap();
            assert!(!caps.pending);
            assert_eq!(caps.error, Some(Failure::NotConfirmed));
        }
    }

    #[test]
    fn previous_sessions_completion_does_not_clear_new_capabilities() {
        let Harness {
            mut media,
            work,
            events,
        } = simulated_worker();
        let shown = media.controls().unwrap().session;
        // Daemon still shows token A while the worker already read token B.
        events
            .send(Event::Sample(
                0,
                Ok(Some(Snapshot {
                    music: None,
                    controls: Some(MediaControls {
                        session: "replacement-token".into(),
                        previous: true,
                        next: true,
                        toggle: true,
                        pending: false,
                        error: None,
                    }),
                })),
            ))
            .unwrap();
        media.control(shown, MediaAction::TogglePlayPause).unwrap();
        let Job::Control {
            epoch,
            grant,
            session,
            ..
        } = work.try_recv().unwrap()
        else {
            panic!("no queued action");
        };
        let mut reading = Reading::default();
        media.pump(&mut reading, &Config::default()); // New observation B arrives before the queued A reply.
        assert!(media.controls().unwrap().pending);
        events
            .send(Event::Control(
                epoch,
                grant,
                session,
                Err(Failure::SessionChanged),
            ))
            .unwrap();
        media.pump(&mut reading, &Config::default());
        let caps = media.controls().unwrap();
        assert!(!caps.pending);
        assert_eq!(
            caps.session,
            media.permission.grant().unwrap().bind("replacement-token")
        );
        assert_eq!(caps.error, None);
        assert!(caps.previous && caps.next && caps.toggle);
        assert!(media.control(caps.session, MediaAction::Next).is_ok());
    }

    #[test]
    fn disabling_invalidates_queued_actions_and_ignores_late_completion() {
        let Harness {
            mut media,
            work,
            events,
        } = simulated_worker();
        let shown = media.controls().unwrap().session;
        media.control(shown.clone(), MediaAction::Previous).unwrap();
        let Job::Control { epoch, grant, .. } = work.try_recv().unwrap() else {
            panic!("no action")
        };
        media.request(false);
        assert_ne!(epoch, media.epoch.load(Ordering::Acquire));
        assert!(media.controls().is_none());
        assert!(media.control(shown.clone(), MediaAction::Next).is_err());
        events
            .send(Event::Control(epoch, grant, "fixture-token".into(), Ok(())))
            .unwrap();
        media.pump(&mut Reading::default(), &Config::default());
        assert!(media.controls().is_none());
        assert!(work.try_recv().is_err());
    }

    #[test]
    fn lock_and_sleep_revoke_queued_and_late_actions_without_stopping_track_polling() {
        let Harness {
            mut media,
            work,
            events,
        } = simulated_worker();
        let shown = media.controls().unwrap().session;
        media
            .control(shown.clone(), MediaAction::TogglePlayPause)
            .unwrap();
        let Job::Control {
            epoch,
            grant,
            session,
            ..
        } = work.try_recv().unwrap()
        else {
            panic!("missing current action");
        };

        let track = Track {
            music: Music {
                title: "Fixture".to_owned(),
                ..Music::default()
            },
            progress: Some(MusicProgress {
                position_ms: 5_000,
                duration_ms: 12_000,
            }),
        };
        media.value = Some(track);
        media.allow_control(false);
        assert!(media.controls().is_none());
        assert!(!media.permission.current(grant));
        assert!(
            media
                .control(shown.clone(), MediaAction::TogglePlayPause)
                .is_err()
        );
        // The read-only media worker and its generation are untouched by sleep.
        media.request(true);
        assert!(media.enabled && media.control_pending);
        assert_eq!(media.epoch.load(Ordering::Acquire), epoch);
        events
            .send(Event::Control(
                epoch,
                grant,
                session,
                Err(Failure::SessionChanged),
            ))
            .unwrap();
        media.pump(&mut Reading::default(), &Config::default());
        assert!(media.controls().is_none());
        assert_eq!(
            media.value.as_ref().unwrap().progress.unwrap().position_ms,
            5_000
        );

        media.allow_control(true);
        assert!(!media.permission.current(grant));
        assert!(media.control(shown, MediaAction::TogglePlayPause).is_err());
        let fresh = media.controls().unwrap().session;
        media.control(fresh, MediaAction::TogglePlayPause).unwrap();
        let Job::Control { grant, .. } = work.try_recv().unwrap() else {
            panic!("missing newly clicked action");
        };
        media.allow_control(false);
        media.allow_control(true);
        assert!(!media.permission.current(grant));
    }
}
