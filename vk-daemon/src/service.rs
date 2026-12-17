#[cfg(windows)]
use crate::desktop::is_fullscreen;
use crate::{
    event_log,
    live_banner::{LiveBanner, authorized_text},
    local_number,
    page_rotation::Rotation,
    rolling_context::RunContext,
    sensor_extrema::RunExtrema,
    sensors::{Basic, DisplaySmoothing, HealthSampler, set_demo_media},
    session_blank::SessionBlank,
    sink::Sink,
    system_volume,
};
use interprocess::local_socket::prelude::*;
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use vk_core::{
    RGBA_BYTES,
    config::{CardStyle, Config, Effect, Metric, NightDimming, Sensors, default_path, random_id},
    ipc::{
        Endpoint, FrameStageTime, FrameTiming, FrameWriter, Request, Response, SessionLockState,
        State,
    },
    monitor::{
        ClockDate, Reading, Renderer, append_trends, has_animated_instruments,
        has_breathing_card_warnings, visible_reading_changed,
    },
    usb_onboarding::{Blocker, Target, valid_instance},
};

#[derive(Default)]
struct AutomaticBlank(bool);

impl AutomaticBlank {
    fn update(&mut self, lock_blanked: bool, sleep_blanked: bool) -> bool {
        let next = lock_blanked || sleep_blanked;
        std::mem::replace(&mut self.0, next) != next
    }

    fn active(&self) -> bool {
        self.0
    }
}

#[derive(Default)]
struct SystemSleep {
    asleep: bool,
    entered: bool,
    blank_entered: bool,
}

impl SystemSleep {
    fn observe(&mut self, suspended: bool, blank_enabled: bool) {
        let entered = suspended && !self.asleep;
        self.asleep = suspended;
        self.entered |= entered;
        self.blank_entered |= entered && blank_enabled;
    }

    fn stop_audio_on_entry(
        &mut self,
        source: &mut system_volume::Source,
        banner: &mut LiveBanner,
        renderer: &mut Renderer,
    ) -> bool {
        if !std::mem::take(&mut self.entered) {
            return false;
        }
        source.stop();
        banner.dismiss_system_audio(renderer)
    }
}

fn audio_notices(cfg: &Config) -> system_volume::Notices {
    system_volume::Notices {
        volume: cfg.display.volume_banner,
        route: cfg.display.output_route_banner,
    }
}

fn show_audio_notices(
    banner: &mut LiveBanner,
    renderer: &mut Renderer,
    wanted: system_volume::Notices,
    audio: system_volume::Update,
    now: Instant,
) -> bool {
    let mut changed = false;
    if !wanted.volume || audio.new_endpoint {
        changed |= banner.dismiss_volume(renderer);
    }
    if !wanted.route {
        changed |= banner.dismiss_route(renderer);
    }
    if wanted.route && audio.route_changed {
        changed |= banner.show_route(renderer, now);
    } else if wanted.volume
        && let Some(level) = audio.level
    {
        changed |= banner.show_volume(renderer, level.text(), now);
    }
    changed
}

pub struct GuidedUsb {
    pub target: Target,
    pub instance: String,
    pub issued_ms: u64,
}

pub struct Options {
    pub config: Option<PathBuf>,
    pub usb: bool,
    pub demo: bool,
    pub tray: bool,
    pub boot_profile: bool,
    pub guided_usb: Option<GuidedUsb>,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            config: None,
            usb: false,
            demo: false,
            tray: true,
            boot_profile: false,
            guided_usb: None,
        }
    }
}

impl Options {
    fn guided_deadline(&self) -> io::Result<Option<Instant>> {
        let Some(approval) = &self.guided_usb else {
            return Ok(None);
        };
        // A receipt binds only this guided foreground launch, never a mock,
        // unattended boot profile, default-selected config or scheduled job.
        if !self.usb
            || self.demo
            || self.boot_profile
            || self.config.is_none()
            || !valid_instance(&approval.instance)
        {
            return Err(io::Error::other(Blocker::RecheckRequired));
        }
        use vk_core::usb_onboarding::{launch_remaining, now_ms};
        let now = now_ms().map_err(io::Error::other)?;
        let remaining = launch_remaining(approval.issued_ms, now).map_err(io::Error::other)?;
        if !cfg!(windows) {
            return Err(io::Error::other(Blocker::Unsupported));
        }
        Ok(Some(Instant::now() + remaining))
    }
}

#[derive(Debug)]
struct PendingSave {
    due: Instant,
    retry_after: Duration,
    error: Option<String>,
}

#[derive(Debug)]
struct Version {
    number: u64,
    // An accepted revision stays dirty (and scheduled) until it reaches disk.
    pending: Option<PendingSave>,
}
impl Version {
    fn new(number: u64) -> Self {
        Self {
            number,
            pending: None,
        }
    }

    fn accept(&mut self, base: u64) -> io::Result<()> {
        if base != self.number {
            return Err(io::Error::other("配置已被其他编辑器修改，请刷新后重试"));
        }
        self.number += 1;
        // Debounce normal edits. Once a write fails, keep its retry deadline:
        // more edits must neither postpone recovery nor defeat the backoff.
        if self
            .pending
            .as_ref()
            .is_none_or(|save| save.error.is_none())
        {
            self.pending = Some(PendingSave {
                due: Instant::now() + Duration::from_millis(300),
                retry_after: Duration::from_secs(1),
                error: None,
            });
        }
        Ok(())
    }

    fn save(&mut self, cfg: &Config, path: &Path) -> io::Result<()> {
        if let Err(e) = cfg.save(path) {
            if let Some(pending) = &mut self.pending {
                pending.error = Some(format!("保存失败：{e}"));
                pending.due = Instant::now() + pending.retry_after;
                pending.retry_after = (pending.retry_after * 2).min(Duration::from_secs(30));
            }
            return Err(e);
        }
        self.pending = None;
        Ok(())
    }

    fn autosave(&mut self, cfg: &Config, path: &Path, now: Instant) {
        if self.pending.as_ref().is_some_and(|p| now >= p.due) {
            // save records the diagnostic and reschedules a failed write.
            let _ = self.save(cfg, path);
        }
    }

    fn request_quit(&mut self, cfg: &Config, path: &Path, quit: &AtomicBool) -> io::Result<()> {
        if self.pending.is_some() {
            self.save(cfg, path)?;
        }
        quit.store(true, Ordering::Relaxed);
        Ok(())
    }
}

/// A manual preset can return to the workbench, but only as part of an
/// accepted update; no separate command can race its config revision.
fn accept_config_update(
    current: &mut Config,
    next: Config,
    version: &mut Version,
    base: u64,
    rotation: &mut Rotation,
    manual_preset: bool,
) -> io::Result<()> {
    next.to_toml()?;
    version.accept(base)?;
    rotation.configure_after_edit(current, &next, manual_preset);
    *current = next;
    Ok(())
}

#[derive(Debug)]
struct SamplingPlan {
    sensors: Sensors,
    music: bool,
    epoch: u64,
    waiting_since: Instant,
    last_sample: Option<Instant>,
    stale: bool,
    run_extrema: RunExtrema,
    display_smoothing: DisplaySmoothing,
}
impl SamplingPlan {
    fn new(cfg: &Config) -> Self {
        Self {
            sensors: cfg.sensor.clone(),
            music: Self::music_card(cfg),
            epoch: 0,
            waiting_since: Instant::now(),
            last_sample: None,
            stale: false,
            run_extrema: RunExtrema::default(),
            display_smoothing: DisplaySmoothing::default(),
        }
    }
    fn music_card(cfg: &Config) -> bool {
        cfg.cards
            .iter()
            .any(|c| c.visible && c.metric == Metric::Music)
    }
    fn sync(&mut self, cfg: &Config, current: &mut Reading) -> bool {
        let music = Self::music_card(cfg);
        let acquisition_changed = !self.sensors.same_acquisition(&cfg.sensor);
        let schedule_changed = acquisition_changed || self.music != music;
        let display_changed = self.sensors.calibration != cfg.sensor.calibration
            || self.sensors.smooth_display != cfg.sensor.smooth_display;
        if acquisition_changed {
            self.display_smoothing = DisplaySmoothing::default();
        }
        if display_changed && !acquisition_changed && self.last_sample.is_some() && !self.stale {
            self.display_smoothing
                .refresh(current, &self.sensors, &cfg.sensor);
        }
        if self.sensors != cfg.sensor {
            self.run_extrema.config_changed(&self.sensors, &cfg.sensor);
            self.sensors.clone_from(&cfg.sensor);
        }
        if !schedule_changed {
            return false;
        }
        self.epoch = self.epoch.wrapping_add(1);
        if acquisition_changed {
            self.waiting_since = Instant::now();
            self.last_sample = None;
            self.stale = false;
            // Immediately remove readings from the previous source/adapter.
            *current = Reading {
                music: current.music.take().filter(|_| music),
                music_progress: current.music_progress.filter(|_| music),
                media: current.media.clone(),
                hwinfo: "等待新采样".into(),
                clock: current.clock,
                clock_date: current.clock_date,
                local_json: std::mem::take(&mut current.local_json),
                local_number: current.local_number,
                local_number_pair: current.local_number_pair,
                ..Reading::default()
            };
        }
        self.music = music;
        if !music {
            current.music = None;
            current.music_progress = None;
            current.media = "已停用".into();
        }
        true
    }
    /// Updates only rearm the worker when its collection inputs changed. Display edits
    /// (including calibration) can redraw immediately without disturbing PDH cadence.
    fn sync_and_reschedule(
        &mut self,
        cfg: &Config,
        current: &mut Reading,
        sensor_due: &mut Instant,
        now: Instant,
    ) -> bool {
        let changed = self.sync(cfg, current);
        if changed {
            *sensor_due = now;
        }
        changed
    }

    fn timeout(&self) -> Duration {
        self.sensors.stale_after()
    }

    fn status_reading(&self, reading: &Reading) -> Reading {
        Reading {
            run_sensor_extrema: Some(self.run_extrema.snapshot()),
            ..reading.for_status()
        }
    }

    fn expire(&mut self, now: Instant, current: &mut Reading) -> bool {
        if self.stale
            || now.saturating_duration_since(self.last_sample.unwrap_or(self.waiting_since))
                < self.timeout()
        {
            return false;
        }
        self.stale = true;
        self.display_smoothing = DisplaySmoothing::default();
        self.epoch = self.epoch.wrapping_add(1);
        // Keep the independent media and clock sources alive. Raw pages and
        // trend histories belong to the expired sample and must disappear.
        *current = Reading {
            clock: current.clock,
            music: current.music.take(),
            music_progress: current.music_progress,
            media: std::mem::take(&mut current.media),
            hwinfo: "采样超时，等待恢复".into(),
            clock_date: current.clock_date,
            local_json: std::mem::take(&mut current.local_json),
            local_number: current.local_number,
            local_number_pair: current.local_number_pair,
            ..Reading::default()
        };
        true
    }

    fn apply(
        &mut self,
        epoch: u64,
        mut next: Reading,
        current: &mut Reading,
        cfg: &Config,
        started: Instant,
        now: Instant,
    ) -> bool {
        if epoch != self.epoch || now.saturating_duration_since(started) >= self.timeout() {
            return false;
        }
        self.last_sample = Some(started);
        self.stale = false;
        self.run_extrema.observe(&next, &cfg.sensor);
        self.display_smoothing.apply(&mut next, &cfg.sensor);
        next.clock = current.clock;
        next.clock_date = current.clock_date;
        next.local_json.clone_from(&current.local_json);
        next.local_number = current.local_number;
        next.local_number_pair = current.local_number_pair;
        // Instrument shapes can change without changing the underlying network stream.
        if cfg.cards.iter().any(|c| {
            c.style == CardStyle::Trend || c.metric == Metric::Network && c.instrument.is_some()
        }) {
            append_trends(&mut next, current);
        }
        let redraw = visible_reading_changed(cfg, current, &next);
        *current = next;
        redraw
    }
}

#[cfg(not(windows))]
fn is_fullscreen() -> bool {
    false
}

#[cfg(windows)]
use crate::foreground::executable as foreground_executable;

#[cfg(not(windows))]
fn foreground_executable() -> Option<String> {
    None
}

/// Uses the existing health observation; an effective output mask forbids
/// even looking up the foreground executable for app-driven scenes.
fn foreground_on_health_tick(
    rotation: &mut Rotation,
    cfg: &Config,
    tick: bool,
    paused: bool,
    output_black: bool,
    read_name: impl FnOnce() -> Option<String>,
) -> bool {
    tick && rotation.observe_foreground(cfg, paused || output_black, read_name)
}

fn timed_page_tick(
    rotation: &mut Rotation,
    cfg: &Config,
    now: Instant,
    manual_stopped: bool,
    sleep_blanked: bool,
    sleep_started: bool,
) -> bool {
    if sleep_started {
        // Both notifications may be drained together after resumption. In
        // that case the first unmasked frame still gets a full dwell.
        rotation.restart_wait();
    }
    rotation.advance(cfg, now, manual_stopped || sleep_blanked)
}

#[derive(Default)]
struct FrameMotion {
    background: bool,
    instrument: bool,
    card_warning: bool,
    image: bool,
}
impl FrameMotion {
    fn current(
        cfg: &Config,
        reading: &Reading,
        animated_image: bool,
        paused: bool,
        black: bool,
        fullscreen: impl FnOnce() -> bool,
    ) -> Self {
        if paused || black {
            return Self::default();
        }
        let motion = Self {
            background: cfg.background.effect != Effect::Off
                || vk_core::video_wallpaper::is_clip(&cfg.background.path),
            instrument: has_animated_instruments(cfg, reading),
            card_warning: has_breathing_card_warnings(cfg, reading),
            image: animated_image,
        };
        if motion.active() && cfg.background.pause_fullscreen && fullscreen() {
            return Self::default();
        }
        motion
    }

    fn picture_clock(&self, cfg: &Config) -> bool {
        self.image || (self.background && vk_core::video_wallpaper::is_clip(&cfg.background.path))
    }

    fn active(&self) -> bool {
        self.background || self.instrument || self.card_warning || self.image
    }

    fn fps(&self, cfg: &Config) -> u8 {
        if self.background {
            cfg.background.effect_fps
        } else if self.card_warning && !self.instrument {
            // A lone pulse needs enough samples to look smooth, without changing
            // the existing rates or phase steps of other animations.
            cfg.display.fps.max(4)
        } else {
            cfg.display.fps
        }
    }
}

/// Playback uses display time, excluding paused, black and suppressed intervals.
#[derive(Default)]
struct ImageTime {
    elapsed: Duration,
    running_since: Option<Instant>,
}

impl ImageTime {
    fn at(&mut self, now: Instant, running: bool) -> Duration {
        if running {
            self.elapsed + now.saturating_duration_since(*self.running_since.get_or_insert(now))
        } else {
            self.stop(now);
            self.elapsed
        }
    }

    // Called at the control boundary, even when no render tick is due.
    fn stop(&mut self, now: Instant) {
        if let Some(start) = self.running_since.take() {
            self.elapsed += now.saturating_duration_since(start);
        }
    }
}

struct FrameCadence {
    due: Instant,
    fps: u8,
}
impl FrameCadence {
    fn new(now: Instant, fps: u8) -> Self {
        Self { due: now, fps }
    }

    fn period(&self) -> Duration {
        Duration::from_millis(1000 / u64::from(self.fps))
    }

    fn is_due(&self, now: Instant) -> bool {
        now >= self.due
    }

    /// Returns whether to draw a scheduled tick or just an immediate control frame.
    fn frame(
        &mut self,
        now: Instant,
        fps: u8,
        needs_frame: bool,
        controls_changed: bool,
    ) -> Option<bool> {
        let due = self.is_due(now);
        let draw = controls_changed || due && needs_frame;
        // Rebase on a rate change, not a control redraw between ticks. Leave an
        // idle deadline elapsed so the first changed reading can draw immediately.
        if due && draw || fps != self.fps {
            self.fps = fps;
            self.due = now + self.period();
        }
        draw.then_some(due)
    }
}

pub fn run(
    mut opts: Options,
    exit_report: Option<crate::managed_exit::StopWitness>,
) -> io::Result<()> {
    let guided_deadline = opts.guided_deadline()?;
    if opts.usb && opts.demo {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--demo 和 --usb 不能同时用",
        ));
    }
    if opts.boot_profile && (opts.config.is_none() || opts.demo || opts.tray) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--boot-profile requires --config and --no-tray; incompatible with --demo",
        ));
    }
    let p = match opts.config.take() {
        Some(p) => p,
        None => default_path()?,
    };
    let mut cfg = if opts.boot_profile {
        // No settings from the interactive profile, no vendor DLL or HTTP sensor bridge.
        let mut c = Config::default();
        c.sensor.source = vk_core::config::SensorSource::Basic;
        c
    } else {
        Config::load(&p)?
    };
    let trace = opts.demo && std::env::var_os("VK_DISPLAY_MOCK_TRACE").is_some();
    let mut version = Version::new(1);
    let profile_root = p
        .parent()
        .ok_or_else(|| io::Error::other("profile must have a directory"))?;
    let control = if opts.boot_profile {
        None
    } else {
        Some(Endpoint::server(&p).map_err(|error| {
            if guided_deadline.is_none() {
                return error;
            }
            let reason = if matches!(
                error.kind(),
                io::ErrorKind::AddrInUse | io::ErrorKind::AlreadyExists
            ) {
                Blocker::ProfileBusy
            } else {
                Blocker::ProfileUnknown
            };
            io::Error::other(reason)
        })?)
    };
    if opts.boot_profile {
        event_log::record(profile_root, "protected boot profile started; IPC disabled");
    }
    let launch_instance = managed_mock_instance(
        opts.usb,
        opts.boot_profile,
        std::env::var(vk_core::ipc::MANAGED_MOCK_INSTANCE_ENV).ok(),
    );
    let studio_managed = launch_instance.is_some();
    let instance = if let Some(approval) = &opts.guided_usb {
        approval.instance.clone()
    } else {
        launch_instance.map_or_else(random_id, Ok)?
    };
    // Freeze the binding to the actual startup profile, rather than relying
    // on a client having learned this instance through the shared endpoint.
    let diagnostic_profile = control
        .as_ref()
        .and_then(|(ep, _)| ep.diagnostic_profile(&instance));
    let config_identity = control
        .as_ref()
        .and_then(|(ep, _)| ep.config_identity(&instance));
    let mut sink = match (&opts.guided_usb, guided_deadline) {
        (Some(approval), Some(deadline)) => Sink::new_usb_confirmed(approval.target, deadline)?,
        _ => Sink::new(opts.usb)?,
    };
    let quit = Arc::new(AtomicBool::new(false));
    let flag = quit.clone();
    let exit_signal = exit_report.clone();
    ctrlc::set_handler(move || {
        crate::managed_exit::disarm(exit_signal.as_ref());
        flag.store(true, Ordering::Relaxed);
    })
    .map_err(io::Error::other)?;
    #[cfg(windows)]
    let desktop = crate::desktop::start(
        opts.tray,
        p.clone(),
        &cfg.presets,
        !opts.boot_profile && !opts.demo,
        cfg.display.blank_on_lock,
    );
    #[cfg(windows)]
    let mut media = crate::media::Media::default();
    let (tx, rx) = mpsc::sync_channel(1);
    let (read_tx, read_rx) = mpsc::sync_channel(1);
    let _sensor = thread::Builder::new()
        .name("vk-sensors".into())
        .spawn(move || {
            let mut s = Basic::new(opts.demo);
            while let Ok((epoch, mode)) = rx.recv() {
                let started = Instant::now();
                if read_tx
                    .send((epoch, started, s.sample_for(&mode, false, started)))
                    .is_err()
                {
                    break;
                }
            }
        })?;
    let mut reading = Reading::default();
    let mut local_json = crate::local_json::Source::load(&p, !opts.boot_profile && !opts.demo);
    let mut number_input = local_number::Source::default();
    // Bind only after the first desktop-event drain has established the mask.
    let mut json_output_dirty = true;
    let mut sampling = SamplingPlan::new(&cfg);
    let app_pages_supported = cfg!(windows) && !opts.demo && !opts.boot_profile;
    let mut rotation = Rotation::with_app_source(app_pages_supported);
    rotation.configure(&cfg);
    let mut sensor_busy = false;
    let mut previous_media_demand = None;
    #[cfg(windows)]
    let mut media_due = Instant::now();
    let mut renderer = Renderer::new();
    let mut text_font = crate::text_font::Import::default();
    let text_font_supported = cfg!(windows) && !opts.demo && !opts.boot_profile;
    let mut spectrum =
        crate::output_spectrum::Session::new(cfg!(windows) && !opts.demo && !opts.boot_profile);
    let mut banner = LiveBanner::default();
    let volume_banner_supported = cfg!(windows) && !opts.demo && !opts.boot_profile;
    let mut volume_notice = system_volume::Source::default();
    let mut output_color = crate::output_color::OutputColor::default();
    let mut frame = vec![0; RGBA_BYTES];
    let mut previous = vec![0; RGBA_BYTES];
    let mut frame_no = 0;
    let mut last_render = None;
    let mut presented_page: Option<String> = None;
    let mut frozen_page: Option<String> = None;
    let mut updated = true;
    let mut black = false;
    let mut session_blank = SessionBlank::new(opts.demo);
    let session_lock_supported = (cfg!(windows) && !opts.boot_profile) || opts.demo;
    let lock_enabled = |config: &Config| session_lock_supported && config.display.blank_on_lock;
    let sleep_supported = opts.demo && !opts.usb;
    #[cfg(windows)]
    let sleep_supported =
        sleep_supported || (!opts.demo && !opts.boot_profile && desktop.has_window());
    let sleep_enabled = |config: &Config| sleep_supported && config.display.blank_on_sleep;
    let mut sleep = SystemSleep::default();
    #[cfg(windows)]
    let mut media_session_ready = false;
    let mut automatic_blank = AutomaticBlank::default();
    let output_stopped = |config: &Config, lock: &SessionBlank, sleeping, paused, black| {
        paused
            || black
            || lock.masks_output(lock_enabled(config))
            || (sleep_enabled(config) && sleeping)
    };
    let mut frozen = None::<Vec<u8>>;
    let mut frozen_map = None::<(String, FrameWriter)>;
    let mut frozen_seen = None::<Instant>;
    let mut paused = false;
    let mut black_resume = BlackResume::default();
    let mut diagnostics = None;
    let mut map: Option<(String, FrameWriter)> = None;
    let mut last_preview: Option<Instant> = None;
    let mut last_preview_delivery = None;
    let mut published = 0;
    let mut sensor_due = Instant::now();
    let mut clock_due = None;
    let mut night_schedule = NightSchedule::default();
    let mut cadence = FrameCadence::new(Instant::now(), cfg.display.fps);
    let mut controls_changed = true;
    let mut motion = FrameMotion::default();
    let mut fullscreen_retry = Instant::now();
    let mut was_fullscreen = false;
    let mut background_phase = 0u64;
    let mut instrument_phase = 0u64;
    let mut image_clock = ImageTime::default();
    let mut image_time = Duration::ZERO;
    let mut gif_rates_dirty = true;
    let mut rate_start = Instant::now();
    let mut health_due = rate_start + Duration::from_secs(1);
    let mut recent_context = RunContext::new(rate_start);
    let mut health_last = 0u64;
    let mut last_usb_submit = None;
    let mut new_frames = 0u64;
    let mut new_frame_fps = None;
    let mut effective_fps = 0.;
    let mut usb_submission_rate = crate::sink::usb_submissions::UsbSubmissionRate::default();
    let (mut ws, mut cpu) = (None, None);
    let mut health_sampler = HealthSampler::default();
    let mut last_device = String::new();
    #[cfg(windows)]
    let mut startup = crate::startup::Startup::default();
    #[cfg(not(windows))]
    let startup = crate::startup::Startup::default();
    #[cfg(windows)]
    let mut session_ack = None;
    while !quit.load(Ordering::Relaxed) {
        let now = Instant::now();
        #[cfg(windows)]
        loop {
            use crate::desktop::Event;
            let event = match desktop.events.try_recv() {
                Ok(event) => event,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    if !opts.demo {
                        session_blank.disconnected();
                        media_session_ready = false;
                        media.allow_control(false);
                        spectrum.suspend();
                        volume_notice.stop();
                        controls_changed |= banner.dismiss_system_audio(&mut renderer);
                    }
                    break;
                }
            };
            match event {
                Event::SessionLock(locked) => {
                    session_blank.observed(locked);
                    if !session_blank.status().confirmed_unlocked() {
                        media_session_ready = false;
                        media.allow_control(false);
                        spectrum.suspend();
                        volume_notice.stop();
                        controls_changed |= banner.dismiss_system_audio(&mut renderer);
                    }
                    if session_blank.masks_output(lock_enabled(&cfg)) {
                        // Revoke now, even if another queued message (including
                        // an unlock) is processed in this same drain.
                        updated |=
                            local_json.bind_output(rotation.output(&cfg), true, &mut reading);
                        json_output_dirty = true;
                        // A lock followed by unlock in the same drain still
                        // cancels any live text; it is never replayed.
                        controls_changed |= banner.dismiss(&mut renderer);
                    }
                }
                Event::MediaSessionReady(ready) => {
                    media_session_ready = ready;
                    media.allow_control(ready && sleep_supported && !sleep.asleep);
                }
                Event::SystemSleep(suspended) => {
                    sleep.observe(suspended, sleep_enabled(&cfg));
                    if suspended {
                        media_session_ready = false;
                    }
                    media.allow_control(media_session_ready && sleep_supported && !sleep.asleep);
                }
                Event::Quit => {
                    crate::managed_exit::disarm(exit_report.as_ref());
                    match version.request_quit(&cfg, &p, &quit) {
                        Ok(()) => break,
                        Err(_) => desktop.quit_save_failed(),
                    }
                }
                Event::SessionEnd(ack) => {
                    media.allow_control(false);
                    crate::managed_exit::disarm(exit_report.as_ref());
                    session_ack = Some(ack);
                    quit.store(true, Ordering::Relaxed);
                    break;
                }

                Event::Wake => {
                    if let Err(e) = sink.control(|q| q.wake = true) {
                        diagnostics = Some(e.to_string());
                    }
                    updated = true;
                    controls_changed = true;
                }
                Event::Pause => {
                    if black_resume.cancel() {
                        if let Err(e) = sink.set_masks(paused, black, automatic_blank.active()) {
                            diagnostics = Some(e.to_string());
                        }
                        continue;
                    }
                    if black_resume.stage(paused, frozen.as_deref()) {
                        black = false;
                        continue;
                    }
                    paused = !paused && !black;
                    if paused {
                        spectrum.suspend();
                        volume_notice.stop();
                        image_clock.stop(Instant::now());
                        banner.dismiss(&mut renderer);
                    }
                    frozen = (paused && frame_no != 0).then(|| frame.clone());
                    frozen_page = frozen.as_ref().and(presented_page.clone());
                    rotation.restart_wait();
                    frozen_map = None;
                    if !paused {
                        black = false;
                    }
                    updated |= local_json.bind_output(
                        rotation.output(&cfg),
                        output_stopped(&cfg, &session_blank, sleep.asleep, paused, black),
                        &mut reading,
                    );
                    if let Err(e) = sink.set_masks(paused, black, automatic_blank.active()) {
                        diagnostics = Some(e.to_string());
                    }
                    controls_changed = true;
                }
                Event::Reconnect => {
                    if let Err(e) = sink.control(|q| q.reconnect = true) {
                        diagnostics = Some(e.to_string());
                    }
                    updated = true;
                    controls_changed = true;
                }
                Event::Preset { shown, index } => {
                    if let Some(x) = desktop.presets.resolve(&shown, index) {
                        let mut next = cfg.clone();
                        x.apply(&mut next);
                        let base = version.number;
                        match accept_config_update(
                            &mut cfg,
                            next,
                            &mut version,
                            base,
                            &mut rotation,
                            true,
                        ) {
                            Ok(()) => {
                                local_json.bind_output(
                                    rotation.output(&cfg),
                                    output_stopped(
                                        &cfg,
                                        &session_blank,
                                        sleep.asleep,
                                        paused,
                                        black,
                                    ),
                                    &mut reading,
                                );
                                updated = true;
                                controls_changed = true;
                                sensor_due = now;
                            }
                            Err(e) => diagnostics = Some(e.to_string()),
                        }
                    } else {
                        desktop.stale_menu();
                    }
                }
            }
        }
        if quit.load(Ordering::Relaxed) {
            break;
        }
        // Reset the volume subscription even with display sleep blanking off,
        // including a suspend and resume received in the same drain.
        controls_changed |=
            sleep.stop_audio_on_entry(&mut volume_notice, &mut banner, &mut renderer);
        let sleep_started = std::mem::take(&mut sleep.blank_entered);
        if sleep_started {
            // Even a queued suspend/resume pair must not replay a banner or
            // keep a previously authorized capture active through sleep.
            updated |= local_json.bind_output(rotation.output(&cfg), true, &mut reading);
            json_output_dirty = true;
            controls_changed |= banner.dismiss(&mut renderer);
            spectrum.suspend();
        }
        session_blank.refresh(lock_enabled(&cfg));
        let session_status = session_blank.status();
        let sleep_blanked = sleep_enabled(&cfg) && sleep.asleep;
        let automatic_changed = automatic_blank.update(session_status.blanked, sleep_blanked);
        let auto_blank = automatic_blank.active();
        let output_black = black || auto_blank;
        if automatic_changed {
            if auto_blank {
                // Covers listener-loss/unknown transitions even without a
                // lock event; revoke before any normal work this iteration.
                updated |= local_json.bind_output(rotation.output(&cfg), true, &mut reading);
                image_clock.stop(now);
            }
            if let Err(e) = sink.set_masks(paused, black, auto_blank) {
                diagnostics = Some(e.to_string());
            }
            controls_changed = true;
        }
        controls_changed |= banner.maintain(&mut renderer, now, paused || output_black);
        let wanted = if system_volume::allowed(
            volume_banner_supported,
            paused || output_black,
            sleep.asleep,
            session_status,
        ) {
            audio_notices(&cfg)
        } else {
            system_volume::Notices::default()
        };
        let audio = volume_notice.update(wanted);
        controls_changed |= show_audio_notices(&mut banner, &mut renderer, wanted, audio, now);
        // Only visible output can read a foreground app or admit JSON values.
        // Timed rotation below treats sleep like a manual display pause
        // without changing the existing lock-screen dwell behavior.
        let mut page_changed = foreground_on_health_tick(
            &mut rotation,
            &cfg,
            app_pages_supported && now >= health_due,
            paused,
            output_black,
            foreground_executable,
        );
        page_changed |= timed_page_tick(
            &mut rotation,
            &cfg,
            now,
            paused || black,
            sleep_blanked,
            sleep_started,
        );
        controls_changed |= page_changed;
        let output_cfg = rotation.output(&cfg);
        if !opts.boot_profile {
            updated |= text_font.sync_theme(&mut renderer, profile_root, output_cfg)
                && !paused
                && !output_black;
        }
        updated |= text_font.poll(&mut renderer)
            && !paused
            && !output_black
            && crate::text_font::visible_on(output_cfg);
        let spectrum_has_target =
            crate::output_spectrum::has_target(now, last_preview_delivery, last_usb_submit);
        updated |= renderer.set_spectrum(spectrum.update(
            now,
            output_cfg,
            paused || output_black || !spectrum_has_target,
            session_status,
        ));
        updated |= number_input.expire(now, &mut reading) && local_number::visible_on(output_cfg);
        if json_output_dirty || page_changed || automatic_changed {
            updated |= local_json.bind_output(output_cfg, paused || output_black, &mut reading);
            json_output_dirty = false;
        }
        if sampling.sync_and_reschedule(&cfg, &mut reading, &mut sensor_due, now) {
            #[cfg(windows)]
            {
                media_due = now;
                if !sampling.music {
                    media.request(false);
                }
            }
        }
        // Playback/preview needs track the projected page, but are not a
        // hardware sample input. In particular, a page tick never invalidates
        // an in-flight hardware sample or advances its deadline.
        let media_needed = output_needs_media(&cfg, &rotation, paused || black);
        if previous_media_demand.replace(media_needed) != Some(media_needed) {
            update_local_media(&mut reading, opts.demo, media_needed);
            updated = true;
            #[cfg(windows)]
            if !opts.demo {
                if !media_needed {
                    media.request(false);
                }
                media_due = now;
            }
        }
        // Expiry also handles a disconnected sampling thread. Do not spawn
        // replacement SDK calls while the original worker may still be busy.
        controls_changed |= sampling.expire(now, &mut reading);
        if let Ok((epoch, started, mut v)) = read_rx.try_recv() {
            sensor_busy = false;
            if epoch == sampling.epoch {
                // A worker can start after its request was queued. Keep normal
                // collections at least one configured interval apart from the
                // worker's actual start, not from the earlier send time.
                sensor_due = sensor_due.max(started + sampling.sensors.sample_interval());
            }
            #[cfg(windows)]
            if !opts.demo {
                media.apply(&mut v);
            }
            update_local_media(&mut v, opts.demo, media_needed);
            updated |= sampling.apply(epoch, v, &mut reading, output_cfg, started, now);
            gif_rates_dirty = true;
        }
        let clock_visible = output_cfg
            .cards
            .iter()
            .any(|c| c.visible && c.metric == Metric::Clock);
        let refresh_clock = clock_visible && clock_due.is_none_or(|due| now >= due);
        // Clock cards follow the projected page; the night schedule belongs to
        // the working profile and is never reset by a page change.
        let dimming = cfg.display.night_dimming;
        let refresh_night =
            night_schedule.wants_sample(dimming, now, refresh_clock || now >= health_due);
        let local = (refresh_clock || refresh_night).then(local_clock).flatten();
        if refresh_clock {
            updated |= update_clock(&mut reading, local.map(|sample| sample.clock));
            clock_due = Some(now + Duration::from_millis(200));
        } else if !clock_visible && clock_due.take().is_some() {
            update_clock(&mut reading, None);
        }
        let night_level_changed = (refresh_night || dimming != night_schedule.settings)
            && night_schedule.refresh(dimming, local, now);
        if !sensor_busy && now >= sensor_due {
            sensor_busy = tx
                .try_send((sampling.epoch, sampling.sensors.clone()))
                .is_ok();
            sensor_due = now + sampling.sensors.sample_interval();
        }
        #[cfg(windows)]
        if !opts.demo {
            if media_needed && now >= media_due {
                media.request(true);
                media_due = now + sampling.sensors.sample_interval();
            }
            // The media pump returns true only for changes that can reach the canvas.
            updated |= media.pump(&mut reading, output_cfg);
        }
        if now >= health_due {
            updated |= local_json.poll(now, &mut reading);
            local_json.request();
            (ws, cpu) = health_sampler.read(now);
            let (device, usb_observation) = {
                let health = sink.health.lock().unwrap();
                let usb_observation = health
                    .usb_submissions
                    .endpoint()
                    .map(|point| (point, Instant::now()));
                (health.clone(), usb_observation)
            };
            recent_context.observe_health(
                now,
                opts.usb && device.fault.is_some(),
                version.pending.as_ref().is_some_and(|p| p.error.is_some()),
            );
            if device.desc != last_device {
                event_log::record(profile_root, &device.desc);
                last_device = device.desc;
            }
            let sent = device.count.saturating_sub(health_last);
            if !opts.usb || device.fault.is_some() {
                last_usb_submit = None;
            } else if sent != 0 {
                last_usb_submit = Some(now);
            }
            let elapsed = now.duration_since(rate_start);
            usb_submission_rate.observe(usb_observation);
            let (render_rate, send_rate) = frame_rates(new_frames, sent, elapsed);
            new_frame_fps = Some(render_rate);
            effective_fps = send_rate;
            new_frames = 0;
            health_last = device.count;
            rate_start = now;
            health_due = now + Duration::from_secs(1);
        }
        version.autosave(&cfg, &p, now);
        let resume_ready = paused && black_resume.ready(output_black);
        let redraw_now = resume_ready || controls_changed || (night_level_changed && !output_black);
        gif_rates_dirty |= controls_changed || resume_ready;
        let next_frame = if auto_blank && !automatic_changed {
            None
        } else if redraw_now || cadence.is_due(now) {
            let image_page_changed = presented_page.as_deref() != rotation.page();
            let (mut next_image, animated_image) = gif_schedule(
                &renderer,
                output_cfg,
                image_page_changed,
                controls_changed || resume_ready,
            );
            let video_card = renderer.video_card_active(output_cfg, profile_root);
            let mut next_motion = FrameMotion::current(
                output_cfg,
                &reading,
                animated_image || video_card,
                paused && !resume_ready,
                output_black,
                || {
                    // Long GIF frames can leave the render deadline elapsed. Cache
                    // both results with GIFs; preserve the old check otherwise.
                    if now >= fullscreen_retry || !animated_image && !was_fullscreen {
                        was_fullscreen = is_fullscreen();
                        fullscreen_retry = now + Duration::from_millis(100);
                    }
                    was_fullscreen
                },
            );
            if renderer.video_failed() && output_cfg.background.effect == Effect::Off {
                next_motion.background = false;
            }
            if motion.card_warning && !next_motion.card_warning {
                renderer.hold_card_warning_breathing();
            }
            motion = next_motion;
            image_time = image_clock.at(Instant::now(), motion.picture_clock(output_cfg));
            if motion.image && animated_image && std::mem::take(&mut gif_rates_dirty) {
                renderer.update_gif_rates(output_cfg, &reading, profile_root, image_time);
                if !image_page_changed {
                    next_image = renderer.next_image_frame();
                }
            }
            let image_due = motion.image && next_image.is_some_and(|due| image_time >= due);
            cadence.frame(
                now,
                motion.fps(output_cfg),
                motion.background
                    || motion.instrument
                    || motion.card_warning
                    || image_due
                    || (motion.image && video_card)
                    || (renderer.loading_video() && !paused && !output_black)
                    || updated
                    || !cfg.display.dirty_check,
                redraw_now,
            )
        } else {
            None
        };
        if let Some(tick) = next_frame {
            if tick && motion.background {
                background_phase = background_phase.wrapping_add(1);
            }
            if tick && motion.instrument {
                instrument_phase = instrument_phase.wrapping_add(1);
            }
            let render_elapsed = if output_black {
                frame.fill(0);
                for p in frame.as_chunks_mut::<4>().0 {
                    p[3] = 255;
                }
                if auto_blank && paused {
                    if frozen.is_none() {
                        frozen_page.clone_from(&presented_page);
                    }
                    if let Err(e) = freeze_black_output(&frame, &mut frozen, &mut frozen_map) {
                        frozen_map = None;
                        diagnostics = Some(format!("清黑预览失败：{e}"));
                    }
                }
                None
            } else {
                // Do not write a different layout into an existing preview map.
                // A reader may still be holding its ID and its matching page tag.
                set_preview_page(
                    &mut presented_page,
                    &mut map,
                    &mut published,
                    rotation.page(),
                );
                renderer.set_image_time(image_time, tick && motion.picture_clock(output_cfg));
                let started = Instant::now();
                let pixels = renderer.render_live(
                    output_cfg,
                    &reading,
                    profile_root,
                    background_phase,
                    instrument_phase,
                    motion.card_warning.then_some(now),
                );
                let elapsed_us = started.elapsed().as_micros() as u64;
                // One output buffer for the real USB path and shared (including mock) previews.
                output_color.copy_frame(
                    cfg.display.color,
                    night_schedule.brightness_pct,
                    pixels,
                    &mut frame,
                );
                Some(elapsed_us)
            };
            let changed_in_editor = frame_no == 0 || frame != previous;
            let changes_frozen_black = resume_ready
                && frozen
                    .as_deref()
                    .is_some_and(|pixels| pixels != frame.as_slice());
            let resume_committed = if resume_ready {
                // Commit the actual replacement and unpause together, after
                // processing the entire preceding control drain.
                let next_no = frame_no
                    + u64::from(
                        changed_in_editor || changes_frozen_black || !cfg.display.dirty_check,
                    );
                match sink.resume_with_frame(next_no, &frame, next_no != frame_no) {
                    Ok(()) => {
                        paused = false;
                        local_json.bind_output(output_cfg, false, &mut reading);
                        rotation.restart_wait();
                        frozen = None;
                        frozen_page = None;
                        frozen_map = None;
                        frozen_seen = None;
                        true
                    }
                    Err(e) => {
                        // The worker is gone, so no ordinary pixels were sent.
                        let _ = sink.set_masks(true, black, auto_blank);
                        diagnostics = Some(e.to_string());
                        false
                    }
                }
            } else {
                false
            };
            if resume_ready {
                black_resume.cancel();
            }
            let changed = changed_in_editor || (resume_committed && changes_frozen_black);
            if changed {
                new_frames += 1;
            }
            if changed || !cfg.display.dirty_check {
                frame_no += 1;
                if let Some(elapsed_us) = render_elapsed {
                    last_render = Some(FrameStageTime {
                        frame_no,
                        elapsed_us,
                    });
                }
                previous.copy_from_slice(&frame);
                if !resume_committed && (!paused || output_black) {
                    sink.latest(frame_no, &frame, output_black, true);
                }
            } else if !resume_committed && controls_changed && !paused && !output_black {
                // A mask release still needs a complete replacement even if
                // the editor's pixels (e.g. a pure black canvas) did not change.
                sink.latest(frame_no, &frame, false, false);
            }
            updated = false;
            controls_changed = false;
        }
        if last_preview.is_some_and(|t| now.saturating_duration_since(t) > Duration::from_secs(3)) {
            map = None;
            published = 0;
        }
        if let Some((_, m)) = &mut map
            && frame_no != 0
            && published != frame_no
        {
            match m.publish(&frame) {
                Ok(_) => published = frame_no,
                Err(e) => diagnostics = Some(format!("预览失败：{e}")),
            }
        }
        if frozen_seen.is_some_and(|t| now.saturating_duration_since(t) > Duration::from_secs(3)) {
            frozen_map = None;
            frozen_seen = None;
        }
        for _ in 0..8 {
            let Some((ep, listener)) = &control else {
                break;
            };
            let mut stream = match listener.accept() {
                Ok(s) => s,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            };
            let rq = match ep.request(&mut stream) {
                Ok(r) => r,
                Err(e) => {
                    if trace {
                        eprintln!("mock request failed: {e}");
                    }
                    continue;
                }
            };
            let mut response = Response::ok();
            let mut state = true;
            let mut live_preview_reply = false;
            match rq {
                Request::State => {}
                Request::CheckConfigIdentity { expected } => {
                    let quitting = quit.load(Ordering::Relaxed);
                    let actual = if quitting { None } else { config_identity };
                    let _ = ep.reply_config_identity(&mut stream, actual, expected);
                    if quitting {
                        break;
                    }
                    continue;
                }
                Request::DiagnosticContext {
                    instance: requested,
                    profile: requested_profile,
                    include_recent_events,
                } => {
                    let counts = recent_context.consented_counts(
                        Instant::now(),
                        include_recent_events
                            && diagnostic_profile == Some(requested_profile)
                            && !opts.boot_profile
                            && !quit.load(Ordering::Relaxed),
                        &requested,
                        &instance,
                    );
                    // Never fall through to an ordinary status/State response.
                    let _ = ep.reply_diagnostic_context(&mut stream, counts);
                    if quit.load(Ordering::Relaxed) {
                        break;
                    }
                    continue;
                }
                Request::ShowBanner {
                    instance: req,
                    base,
                    text,
                } => {
                    state = false;
                    match authorized_text(
                        (&req, base),
                        (&instance, version.number),
                        output_black
                            || output_stopped(&cfg, &session_blank, sleep.asleep, paused, black)
                            || quit.load(Ordering::Relaxed),
                        text,
                    ) {
                        Ok(text) => {
                            controls_changed |= banner.show(&mut renderer, text, Instant::now())
                        }
                        Err(error) => response = Response::err(error),
                    }
                }
                Request::SetOutputSpectrum {
                    instance: req,
                    base,
                    generation,
                    allowed,
                } => {
                    match spectrum.apply_studio_permission(
                        (&req, base),
                        (&instance, version.number),
                        generation,
                        allowed,
                    ) {
                        Ok(()) if !allowed => updated |= renderer.set_spectrum(None),
                        Ok(()) => {}
                        Err(error) => response = Response::err(error),
                    }
                }
                Request::SetNumberInput {
                    instance: req,
                    base,
                    generation,
                    enabled,
                } => {
                    if req != instance || base != version.number {
                        response = Response::err("后台或配置已变更，请刷新后重试");
                    } else {
                        match number_input.set_enabled(generation, enabled, &mut reading) {
                            Ok(changed) => {
                                updated |=
                                    changed && local_number::visible_on(rotation.output(&cfg));
                            }
                            Err(error) => response = Response::err(error),
                        }
                    }
                }
                request @ (Request::PushNumber { .. } | Request::PushBoundNumber { .. }) => {
                    state = false;
                    let active = local_number::SingleNumberContext {
                        profile: config_identity,
                        instance: &instance,
                        revision: version.number,
                        stopped: output_black
                            || output_stopped(&cfg, &session_blank, sleep.asleep, paused, black),
                    };
                    match number_input.submit_single(request, active, Instant::now(), &mut reading)
                    {
                        Ok(changed) => {
                            updated |= changed && local_number::visible_on(rotation.output(&cfg));
                        }
                        Err(error) => response = Response::err(error),
                    }
                }
                Request::SetNumberPairInput {
                    instance: req,
                    base,
                    generation,
                    enabled,
                } => {
                    if req != instance || base != version.number {
                        response = Response::err("后台或配置已变更，请刷新后重试");
                    } else {
                        match number_input.set_pair_enabled(generation, enabled, &mut reading) {
                            Ok(changed) => {
                                updated |=
                                    changed && local_number::visible_on(rotation.output(&cfg));
                            }
                            Err(error) => response = Response::err(error),
                        }
                    }
                }
                Request::PushNumberPair {
                    instance: req,
                    base,
                    generation,
                    values,
                } => {
                    state = false;
                    if req != instance || base != version.number {
                        response = Response::err("后台或配置已变更，请刷新后重试");
                    } else if output_black
                        || output_stopped(&cfg, &session_blank, sleep.asleep, paused, black)
                    {
                        response = Response::err("输出已暂停或清黑，未接受本机数值");
                    } else {
                        match number_input.push_pair(
                            generation,
                            values,
                            Instant::now(),
                            &mut reading,
                        ) {
                            Ok(changed) => {
                                updated |=
                                    changed && local_number::visible_on(rotation.output(&cfg));
                            }
                            Err(error) => response = Response::err(error),
                        }
                    }
                }
                Request::SetTextFont {
                    instance: expected,
                    base,
                    generation,
                    choice,
                } => {
                    if !text_font_supported {
                        response = Response::err("文字卡字体仅在 Windows 普通后台中可用");
                    } else {
                        match text_font.apply(
                            &mut renderer,
                            (&instance, version.number),
                            (&expected, base),
                            generation,
                            choice,
                        ) {
                            Ok(changed) => {
                                updated |= changed
                                    && !output_stopped(
                                        &cfg,
                                        &session_blank,
                                        sleep.asleep,
                                        paused,
                                        black,
                                    )
                                    && crate::text_font::visible_on(rotation.output(&cfg));
                            }
                            Err(error) => response = Response::err(error),
                        }
                    }
                }
                Request::SetLocalJson {
                    instance: expected,
                    settings,
                } => {
                    if expected != instance {
                        response = Response::err("后台已重启，请先刷新");
                    } else {
                        controls_changed = true;
                        let cards = crate::local_json::output_cards(
                            rotation.output(&cfg),
                            output_stopped(&cfg, &session_blank, sleep.asleep, paused, black),
                        );
                        if let Err(error) = local_json.configure(settings, cards, &mut reading) {
                            response = Response::err(error);
                        }
                    }
                }
                Request::SensorPage { offset } => {
                    state = false;
                    response.sensors = Some(vk_core::ipc::SensorPage::from_rows(
                        &reading.sensor_rows,
                        offset,
                    ));
                }

                Request::OutputFrame if paused && !black && !auto_blank && frozen.is_some() => {
                    state = false;
                    frozen_seen = Some(Instant::now());
                    if frozen_map.is_none()
                        && let Some(bytes) = frozen.as_deref()
                    {
                        match random_id().and_then(|id| {
                            let mut map = FrameWriter::create(ep.root(), &id)?;
                            map.publish(bytes)?;
                            Ok((id, map))
                        }) {
                            Ok(map) => frozen_map = Some(map),
                            Err(e) => response = Response::err(e),
                        }
                    }
                    if let Some((id, _)) = &frozen_map {
                        response.frame_id = Some(id.clone());
                        response.frame_page.clone_from(&frozen_page);
                    }
                }
                Request::Frame | Request::OutputFrame => {
                    state = false;
                    live_preview_reply = true;
                    last_preview = Some(Instant::now());
                    if map.is_none() {
                        match random_id()
                            .and_then(|id| FrameWriter::create(ep.root(), &id).map(|m| (id, m)))
                        {
                            Ok(m) => {
                                map = Some(m);
                                published = 0;
                            }
                            Err(e) => response = Response::err(e),
                        }
                    }
                    if let Some((id, m)) = &mut map {
                        if frame_no != 0 && published != frame_no {
                            match m.publish(&frame) {
                                Ok(_) => published = frame_no,
                                Err(e) => response = Response::err(e),
                            }
                        }
                        if response.ok {
                            response.frame_id = Some(id.clone());
                            response.frame_page.clone_from(&presented_page);
                        }
                    }
                }
                Request::SimulateDoctor { mode } => {
                    if !opts.demo || opts.usb {
                        response = Response::err("工况演练只在确定性演示模式启用");
                        state = false;
                    } else {
                        let mut h = sink.health.lock().unwrap();
                        let next = demo_doctor(mode, h.count);
                        *h = next;
                    }
                }
                Request::SimulateSessionLock { locked } => {
                    if opts.demo && !opts.usb {
                        session_blank.observed(if locked {
                            SessionLockState::Locked
                        } else {
                            SessionLockState::Unlocked
                        });
                        if session_blank.masks_output(lock_enabled(&cfg)) {
                            updated |=
                                local_json.bind_output(rotation.output(&cfg), true, &mut reading);
                            json_output_dirty = true;
                            controls_changed |= banner.dismiss(&mut renderer);
                        }
                    } else {
                        response = Response::err("会话锁屏演练只允许在模拟模式中使用");
                        state = false;
                    }
                }
                Request::SimulateSystemSleep { suspended } => {
                    if opts.demo && !opts.usb {
                        sleep.observe(suspended, sleep_enabled(&cfg));
                    } else {
                        response = Response::err("系统睡眠演练只允许在模拟模式中使用");
                        state = false;
                    }
                }
                Request::ReloadImage {
                    instance: req,
                    base,
                    card,
                    slot,
                } => {
                    // A tray preset switch may have reused this slot while Studio decoded.
                    if req != instance || base != version.number {
                        response = Response::err("后台或配置已变更，请重新导入图片");
                    } else if let Some(image) = cfg.cards.get(card).and_then(|c| c.image.as_ref()) {
                        match renderer.reload_image(profile_root, image, slot) {
                            Ok(reloaded) => controls_changed |= reloaded,
                            Err(e) => response = Response::err(format!("图片未重新导入：{e}")),
                        }
                    } else {
                        response = Response::err("图片组件已变更，请重新选择");
                    }
                }
                Request::Probe => {
                    // Explicit retry only; a static display may otherwise skip the next draw.
                    controls_changed |= refresh_wallpaper(&cfg, &mut renderer);
                    if !opts.usb {
                        #[cfg(windows)]
                        {
                            sink.health.lock().unwrap().doctor = crate::windows_usb::doctor();
                        }
                    } else {
                        if let Err(e) = sink.control(|q| q.probe = true) {
                            response = Response::err(e);
                        }
                    }
                    #[cfg(windows)]
                    if !opts.demo
                        && !startup.busy()
                        && let Err(e) =
                            startup.begin(crate::desktop::LoginTask::new(&p, opts.usb), None)
                    {
                        response = Response::err(e);
                    }
                }
                Request::Update {
                    instance: req,
                    base,
                    config,
                    manual_preset,
                } => {
                    if req != instance {
                        response = Response::err("后台已重启，请先刷新");
                    } else if let Err(e) = accept_config_update(
                        &mut cfg,
                        *config,
                        &mut version,
                        base,
                        &mut rotation,
                        manual_preset,
                    ) {
                        response = Response::err(e);
                    } else {
                        let stopped =
                            output_stopped(&cfg, &session_blank, sleep.asleep, paused, black);
                        if stopped {
                            banner.dismiss(&mut renderer);
                            volume_notice.stop();
                        } else {
                            volume_notice.configure(audio_notices(&cfg));
                        }
                        if !cfg.display.volume_banner {
                            banner.dismiss_volume(&mut renderer);
                        }
                        if !cfg.display.output_route_banner {
                            banner.dismiss_route(&mut renderer);
                        }
                        local_json.bind_output(rotation.output(&cfg), stopped, &mut reading);
                        #[cfg(windows)]
                        desktop.presets.publish(&cfg.presets);
                        if sampling.sync_and_reschedule(&cfg, &mut reading, &mut sensor_due, now) {
                            #[cfg(windows)]
                            {
                                media_due = Instant::now();
                                if !sampling.music {
                                    media.request(false);
                                }
                            }
                        }
                        updated = true;
                        controls_changed = true;
                    }
                }
                Request::HoldPageRotation {
                    instance: req,
                    base,
                    hold,
                } => {
                    if req != instance || base != version.number {
                        response = Response::err("后台或配置已变更，请重新确认轮播");
                    } else if !(cfg.page_rotation.enabled
                        || app_pages_supported && cfg.app_pages.enabled)
                    {
                        response = Response::err("未启用自动画布页");
                    } else if rotation.set_hold(hold) {
                        controls_changed = true;
                        local_json.bind_output(
                            rotation.output(&cfg),
                            output_stopped(&cfg, &session_blank, sleep.asleep, paused, black),
                            &mut reading,
                        );
                    }
                }
                Request::Save => {
                    if let Err(e) = version.save(&cfg, &p) {
                        response = Response::err(e);
                    }
                }
                Request::Pause => {
                    black_resume.cancel();
                    if !paused {
                        frozen = (frame_no != 0).then(|| frame.clone());
                        frozen_page = frozen.as_ref().and(presented_page.clone());
                        frozen_map = None;
                    }
                    paused = true;
                    spectrum.suspend();
                    volume_notice.stop();
                    updated |= local_json.bind_output(rotation.output(&cfg), true, &mut reading);
                    // Preserve the frozen frame; Pause does not force an
                    // extra redraw solely to remove an already painted notice.
                    banner.dismiss(&mut renderer);
                    image_clock.stop(Instant::now());
                    rotation.restart_wait();
                    if let Err(e) = sink.set_masks(paused, black, auto_blank) {
                        response = Response::err(e);
                    }
                }
                Request::Resume => {
                    if black_resume.stage(paused, frozen.as_deref()) {
                        black = false;
                    } else {
                        paused = false;
                        rotation.restart_wait();
                        frozen = None;
                        frozen_page = None;
                        frozen_map = None;
                        frozen_seen = None;
                        black = false;
                        local_json.bind_output(
                            rotation.output(&cfg),
                            output_stopped(&cfg, &session_blank, sleep.asleep, paused, black),
                            &mut reading,
                        );
                        if let Err(e) = sink.set_masks(paused, black, auto_blank) {
                            response = Response::err(e);
                        }
                        controls_changed = true;
                    }
                }
                Request::Black => {
                    black_resume.cancel();
                    black = true;
                    spectrum.suspend();
                    volume_notice.stop();
                    local_json.bind_output(rotation.output(&cfg), true, &mut reading);
                    banner.dismiss(&mut renderer);
                    image_clock.stop(Instant::now());
                    rotation.restart_wait();
                    if let Err(e) = sink.set_masks(paused, black, auto_blank) {
                        response = Response::err(e);
                    }
                    controls_changed = true;
                }
                Request::Reconnect => match sink.control(|q| q.reconnect = true) {
                    Ok(()) => {
                        controls_changed = true;
                    }
                    Err(e) => response = Response::err(e),
                },
                Request::QuitMockAt {
                    instance: ref expected,
                    revision,
                } if !mock_mode_switch_allowed(
                    studio_managed,
                    opts.usb,
                    &instance,
                    expected,
                    &version,
                    revision,
                ) =>
                {
                    response = Response::err("已保存的模拟后台或配置已变化，未切换模式");
                }
                Request::Quit | Request::QuitMockAt { .. } => {
                    crate::managed_exit::disarm(exit_report.as_ref());
                    if let Err(e) = version.request_quit(&cfg, &p, &quit) {
                        response = Response::err(format!("退出前保存失败，后台仍在运行：{e}"));
                    }
                }

                Request::MediaControl {
                    instance: expected,
                    session,
                    action,
                } => {
                    if let Err(e) = media_request(
                        &instance,
                        &expected,
                        &opts,
                        sampling.music
                            && output_needs_media(&cfg, &rotation, paused || black)
                            && !quit.load(Ordering::Relaxed),
                        action,
                        |action| {
                            #[cfg(windows)]
                            {
                                media.control(session, action)
                            }
                            #[cfg(not(windows))]
                            {
                                let _ = (session, action);
                                Err("媒体控制仅在 Windows 可用")
                            }
                        },
                    ) {
                        response = Response::err(e);
                    }
                }
                Request::Autostart { enable, expected } => {
                    if !autostart_confirmed(
                        expected.as_ref(),
                        &instance,
                        &opts,
                        startup.state,
                        enable,
                    ) {
                        response = Response::err("自启目标或状态已改变，请重新检测并确认");
                    } else {
                        #[cfg(windows)]
                        {
                            if let Err(e) = startup
                                .begin(crate::desktop::LoginTask::new(&p, opts.usb), Some(enable))
                            {
                                response = Response::err(e);
                            }
                        }
                        #[cfg(not(windows))]
                        {
                            response = Response::err("计划任务自启仅在 Windows 可用");
                        }
                    }
                }
            }
            if state {
                let health = sink.health.lock().unwrap().status_snapshot();
                if last_render.is_some() || health.last_encode.is_some() {
                    response.frame_timing = Some(FrameTiming {
                        render: last_render,
                        encode: health.last_encode,
                    });
                }
                let visible_page = if output_black
                    || output_stopped(&cfg, &session_blank, sleep.asleep, paused, black)
                {
                    None
                } else {
                    presented_page.as_deref()
                };
                response.state = Some(State {
                    daemon_version: Some(vk_core::VERSION.to_owned()),
                    daemon_build: vk_core::build_commit().map(str::to_owned),
                    instance: instance.clone(),
                    revision: version.number,
                    persisted: version.pending.is_none(),
                    config: cfg.clone(),
                    reading: sampling.status_reading(&reading),
                    device: health.desc,
                    frame_no,
                    page_rotation: Some(rotation.presented_status(visible_page)),
                    app_pages_ready: app_pages_supported.then(|| rotation.has_app_rules()),
                    banner_supported: !opts.boot_profile,
                    volume_banner_supported,
                    output_route_banner_supported: volume_banner_supported,
                    paused,
                    black,
                    session_lock: session_lock_supported.then(|| session_blank.status()),
                    sleep_blanked: sleep_supported.then_some(sleep_blanked),
                    demo: opts.demo,
                    mock: !opts.usb,
                    diagnostic: version
                        .pending
                        .as_ref()
                        .and_then(|p| p.error.clone())
                        .or_else(|| diagnostics.clone())
                        .or_else(|| renderer.wallpaper_warning.clone()),
                    doctor: health.doctor,
                    working_set: ws,
                    cpu,
                    effective_fps,
                    new_frame_fps,
                    usb_host_submit_fps: usb_submission_rate
                        .for_endpoint(health.usb_submissions.endpoint()),
                    sample_age_ms: sampling.last_sample.map(|t| t.elapsed().as_millis() as u64),
                    sample_stale: sampling.stale,
                    hwinfo_issue: if sampling.stale || opts.demo || opts.boot_profile {
                        None
                    } else {
                        reading.hwinfo_issue
                    },
                    lhm_issue: if sampling.stale || opts.demo || opts.boot_profile {
                        None
                    } else {
                        reading.lhm_issue
                    },
                    device_fault: health.fault.map(str::to_owned),
                    cooldown_ms: health
                        .cooldown_until
                        .and_then(|end| end.checked_duration_since(Instant::now()))
                        .map(|d| d.as_millis() as u64),
                    autostart: startup.state,
                    autostart_guarded: cfg!(windows),
                    #[cfg(windows)]
                    autostart_pending: startup.busy(),
                    #[cfg(not(windows))]
                    autostart_pending: false,
                    autostart_error: startup.error.map(str::to_owned),
                    local_json_configured: local_json.configured(),
                    number_input: (!opts.boot_profile).then(|| number_input.status()),
                    number_pair_input: if opts.boot_profile {
                        None
                    } else {
                        number_input.pair_permission()
                    },
                    output_spectrum_permission: spectrum.permission(),
                    text_font: text_font_supported.then(|| text_font.status(&renderer)),
                    #[cfg(windows)]
                    media_controls: if opts.demo
                        || !sampling.music
                        || !output_needs_media(&cfg, &rotation, paused || black)
                    {
                        None
                    } else {
                        media.controls()
                    },
                    #[cfg(not(windows))]
                    media_controls: None,
                });
            }
            let reply = ep.reply(&mut stream, &response);
            if live_preview_reply {
                note_preview_delivery(
                    &mut last_preview_delivery,
                    Instant::now(),
                    frame_no,
                    published,
                    &response,
                    reply.is_ok(),
                );
            }
            if let Err(e) = reply
                && trace
            {
                eprintln!("mock response failed: {e}");
            }
            // No later request in this batch may dirty the revision we just saved.
            if quit.load(Ordering::Relaxed) {
                break;
            }
        }
        if quit.load(Ordering::Relaxed) {
            break;
        }
        #[cfg(windows)]
        startup.poll(Instant::now());
        let fast_poll = map.is_some() || motion.background;
        thread::sleep(Duration::from_millis(if fast_poll { 10 } else { 25 }));
    }
    spectrum.suspend();
    volume_notice.stop();
    #[cfg(windows)]
    startup.cancel();
    #[cfg(windows)]
    media.request(false);
    drop(recent_context);
    let result = sink.shutdown(cfg.display.clear_on_exit);
    #[cfg(windows)]
    if let Some(ack) = session_ack {
        let _ = ack.try_send(());
    }
    // Session end and external termination still get a final best-effort write.
    let save = if version.pending.is_some() {
        cfg.save(&p)
    } else {
        Ok(())
    };
    event_log::record(profile_root, &format!("daemon stopped: {result:?}"));
    save
}

/// Separate an actual live preview offer from the old preview-map lease.
/// An empty mapping, failed publication, or failed reply must not renew it.
fn note_preview_delivery(
    last: &mut Option<Instant>,
    now: Instant,
    frame_no: u64,
    published: u64,
    response: &Response,
    replied: bool,
) {
    if frame_no != 0
        && published == frame_no
        && response.ok
        && response.frame_id.is_some()
        && replied
    {
        *last = Some(now);
    }
}

// Called only at the end of a window lasting at least a second.
fn frame_rates(changed: u64, sent: u64, elapsed: Duration) -> (f32, f32) {
    let seconds = elapsed.as_secs_f32();
    (changed as f32 / seconds, sent as f32 / seconds)
}

/// Keep an already-paused output consistent with the black frame actually
/// submitted to USB. Removing the automatic mask does not restore the old
/// frozen color; the existing manual Resume path alone clears this freeze.
fn freeze_black_output(
    frame: &[u8],
    frozen: &mut Option<Vec<u8>>,
    map: &mut Option<(String, FrameWriter)>,
) -> io::Result<()> {
    if let Some(pixels) = frozen {
        pixels.copy_from_slice(frame);
    } else {
        *frozen = Some(frame.to_vec());
    }
    if let Some((_, writer)) = map {
        writer.publish(frame)?;
    }
    Ok(())
}

/// A black freeze stays authoritative until a real visible replacement is
/// ready. A manual Pause in the same control drain cancels before publication.
#[derive(Default)]
struct BlackResume {
    pending: bool,
}
impl BlackResume {
    fn stage(&mut self, paused: bool, frozen: Option<&[u8]>) -> bool {
        self.pending = paused
            && frozen.is_some_and(|pixels| {
                pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|pixel| *pixel == [0, 0, 0, 255])
            });
        self.pending
    }

    fn ready(&self, masked: bool) -> bool {
        self.pending && !masked
    }

    fn cancel(&mut self) -> bool {
        std::mem::take(&mut self.pending)
    }
}

fn set_preview_page(
    presented: &mut Option<String>,
    map: &mut Option<(String, FrameWriter)>,
    published: &mut u64,
    next: Option<&str>,
) {
    if presented.as_deref() != next {
        *presented = next.map(str::to_owned);
        *map = None;
        *published = 0;
    }
}

fn gif_schedule(
    renderer: &Renderer,
    output: &Config,
    page_changed: bool,
    controls_changed: bool,
) -> (Option<Duration>, bool) {
    // A cached deadline belongs to the last rendered page, not the next one.
    let next = if page_changed {
        None
    } else {
        renderer.next_image_frame()
    };
    let active = next.is_some()
        || controls_changed
            && output.cards.iter().any(|card| {
                card.visible && card.image.as_ref().is_some_and(|image| image.shows_gif())
            });
    (next, active)
}

fn refresh_wallpaper(cfg: &Config, renderer: &mut Renderer) -> bool {
    if cfg.background.path.is_empty() {
        return false;
    }
    renderer.reload_wallpaper();
    true
}

fn output_needs_media(working: &Config, rotation: &Rotation, stopped: bool) -> bool {
    // Single working canvases keep their existing behavior while paused.
    // A frozen/black rotating page does not require a background media query.
    !(stopped && rotation.page().is_some()) && SamplingPlan::music_card(rotation.output(working))
}

fn update_local_media(reading: &mut Reading, demo: bool, enabled: bool) {
    if demo {
        set_demo_media(reading, enabled);
    }
    #[cfg(not(windows))]
    if !demo {
        reading.media = if enabled {
            "GSMTC 仅在 Windows 可用"
        } else {
            "已停用"
        }
        .into();
    }
}

fn media_request(
    instance: &str,
    expected: &str,
    opts: &Options,
    selected: bool,
    action: vk_core::ipc::MediaAction,
    submit: impl FnOnce(vk_core::ipc::MediaAction) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    if opts.demo || opts.boot_profile || !selected {
        return Err("当前模式没有可控制的真实媒体会话");
    }
    if instance != expected {
        return Err("后台已改变，请重新确认媒体会话");
    }
    submit(action)
}

fn autostart_confirmed(
    expected: Option<&vk_core::ipc::AutostartTarget>,
    instance: &str,
    opts: &Options,
    state: Option<bool>,
    enable: bool,
) -> bool {
    !opts.demo
        && state == Some(!enable)
        && expected.is_some_and(|t| t.instance == instance && t.mock != opts.usb)
}

#[test]
fn a_guided_receipt_never_selects_mock_boot_or_implicit_profiles() {
    let reason = |opts: &Options| {
        opts.guided_deadline()
            .unwrap_err()
            .into_inner()
            .unwrap()
            .downcast::<Blocker>()
            .map(|reason| *reason)
            .unwrap()
    };
    let mut options = Options::default();
    assert_eq!(options.guided_deadline().unwrap(), None);
    options.guided_usb = Some(GuidedUsb {
        target: Target::from_hash(42),
        instance: "ab".repeat(16),
        issued_ms: vk_core::usb_onboarding::now_ms().unwrap(),
    });
    assert_eq!(reason(&options), Blocker::RecheckRequired);
    options.usb = true;
    assert_eq!(reason(&options), Blocker::RecheckRequired);
    options.config = Some("fixture.toml".into());
    options.demo = true;
    assert_eq!(reason(&options), Blocker::RecheckRequired);
    options.demo = false;
    options.boot_profile = true;
    assert_eq!(reason(&options), Blocker::RecheckRequired);
    options.boot_profile = false;
    #[cfg(windows)]
    assert!(options.guided_deadline().unwrap().is_some());
    #[cfg(not(windows))]
    assert_eq!(reason(&options), Blocker::Unsupported);
    options.guided_usb.as_mut().unwrap().issued_ms = 0;
    assert_eq!(reason(&options), Blocker::RecheckRequired);
}

#[test]
fn rejects_unconfirmed_changed_and_demo_autostart_targets() {
    use vk_core::ipc::AutostartTarget;
    let mut opts = Options::default();
    let target = AutostartTarget {
        instance: "A".into(),
        mock: true,
    };
    let t = Some(&target);
    assert!(autostart_confirmed(t, "A", &opts, Some(false), true));
    assert!(!autostart_confirmed(t, "A", &opts, None, true));
    assert!(!autostart_confirmed(t, "B", &opts, Some(false), true));
    assert!(!autostart_confirmed(t, "A", &opts, Some(true), true));
    assert!(!autostart_confirmed(None, "A", &opts, Some(false), true));
    opts.usb = true;
    assert!(!autostart_confirmed(t, "A", &opts, Some(false), true));
    opts.usb = false;
    opts.demo = true;
    assert!(!autostart_confirmed(t, "A", &opts, Some(false), true));
}

fn managed_mock_instance(
    usb: bool,
    boot_profile: bool,
    launch_id: Option<String>,
) -> Option<String> {
    launch_id.filter(|id| {
        !usb && !boot_profile
            && id.len() == 32
            && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn mock_mode_switch_allowed(
    studio_managed: bool,
    usb: bool,
    current: &str,
    expected: &str,
    version: &Version,
    revision: u64,
) -> bool {
    studio_managed
        && !usb
        && current == expected
        && version.number == revision
        && version.pending.is_none()
}

#[cfg(test)]
#[test]
fn switching_modes_requires_the_same_saved_mock_revision() {
    let mut version = Version::new(1);
    assert!(mock_mode_switch_allowed(true, false, "A", "A", &version, 1));
    assert!(!mock_mode_switch_allowed(
        false, false, "A", "A", &version, 1
    ));
    assert!(!mock_mode_switch_allowed(true, true, "A", "A", &version, 1));
    assert!(!mock_mode_switch_allowed(
        true, false, "B", "A", &version, 1
    ));
    version.accept(1).unwrap();
    assert!(!mock_mode_switch_allowed(
        true, false, "A", "A", &version, 1
    ));
    assert!(!mock_mode_switch_allowed(
        true, false, "A", "A", &version, 2
    ));
    version.pending = None;
    assert!(!mock_mode_switch_allowed(
        true, false, "A", "A", &version, 1
    ));
    assert!(mock_mode_switch_allowed(true, false, "A", "A", &version, 2));
}

#[cfg(test)]
#[test]
fn only_a_software_daemon_can_use_a_well_formed_studio_launch_instance() {
    let id = "6d".repeat(16);
    assert_eq!(
        managed_mock_instance(false, false, Some(id.clone())),
        Some(id.clone())
    );
    assert!(managed_mock_instance(true, false, Some(id.clone())).is_none());
    assert!(managed_mock_instance(false, true, Some(id)).is_none());
    assert!(managed_mock_instance(false, false, None).is_none());
    assert!(managed_mock_instance(false, false, Some("invalid".into())).is_none());
}

fn demo_doctor(mode: vk_core::ipc::DemoDoctor, count: u64) -> crate::sink::Health {
    use vk_core::ipc::{CheckLevel, DemoDoctor};
    let mut h = crate::sink::Health::simulated(count);
    match mode {
        DemoDoctor::Normal => {}
        DemoDoctor::Conflict => {
            h.fault = Some("blocked");
            h.desc = "演练：MythCool 冲突".into();
            h.doctor.official = "演练：检测到官方程序（没有实际检测）".into();
            h.doctor.levels.official = CheckLevel::Blocked;
        }
        DemoDoctor::Descriptor => {
            h.fault = Some("blocked");
            h.desc = "演练：USB 描述符异常".into();
            h.doctor.descriptor = "演练：通用描述符异常，设备身份未确认。".into();
            h.doctor.descriptor_anomaly = true;
            h.doctor.levels.descriptor = CheckLevel::Attention;
        }
        DemoDoctor::Cooldown => {
            h.fault = Some("cooldown");
            h.desc = "演练：处于重连冷却（不执行重连）".into();
            h.doctor.usb = h.desc.clone();
            h.doctor.levels.usb = CheckLevel::Attention;
        }
    }
    h
}

type LocalClock = ((u8, u8, u8), Option<ClockDate>);

#[derive(Clone, Copy)]
struct LocalClockSample {
    clock: LocalClock,
    millis: u16,
}

struct NightSchedule {
    settings: NightDimming,
    brightness_pct: u8,
    minute_due: Option<Instant>,
}
impl Default for NightSchedule {
    fn default() -> Self {
        Self {
            settings: NightDimming::default(),
            brightness_pct: 100,
            minute_due: None,
        }
    }
}
impl NightSchedule {
    fn wants_sample(&self, settings: NightDimming, now: Instant, existing_tick: bool) -> bool {
        settings.scheduled()
            && (settings != self.settings
                || existing_tick
                || self.minute_due.is_some_and(|due| now >= due))
    }

    fn refresh(
        &mut self,
        settings: NightDimming,
        local: Option<LocalClockSample>,
        now: Instant,
    ) -> bool {
        self.settings = settings;
        self.minute_due = None;
        let brightness = match local {
            Some(LocalClockSample {
                clock: ((hour, minute, second), _),
                millis,
            }) if settings.scheduled() => {
                // Align to the next local minute in the already-running service loop.
                // Existing clock/health ticks follow elapsed wall time, including
                // DST transitions and clock jumps, rather than adding 24 hours.
                let ms = u64::from(60 - second.min(59)) * 1000 - u64::from(millis);
                self.minute_due = Some(now + Duration::from_millis(ms));
                settings.brightness_at(hour, minute)
            }
            _ => 100,
        };
        let changed = self.brightness_pct != brightness;
        self.brightness_pct = brightness;
        changed
    }
}

fn update_clock(reading: &mut Reading, local: Option<LocalClock>) -> bool {
    let (time, date) = local.map_or((None, None), |(time, date)| (Some(time), date));
    let changed = (reading.clock, reading.clock_date) != (time, date);
    (reading.clock, reading.clock_date) = (time, date);
    changed
}

fn local_clock() -> Option<LocalClockSample> {
    // Date and time must come from the same local-time conversion at midnight.
    #[cfg(windows)]
    {
        use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};
        let mut t = SYSTEMTIME::default();
        unsafe {
            GetLocalTime(&mut t);
        }
        checked_local_clock(
            t.wHour.into(),
            t.wMinute.into(),
            t.wSecond.into(),
            t.wMilliseconds,
            ClockDate::new(
                t.wYear.into(),
                t.wMonth.into(),
                t.wDay.into(),
                t.wDayOfWeek.into(),
            ),
        )
    }
    #[cfg(target_os = "linux")]
    {
        let elapsed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        local_clock_at(elapsed)
    }
}

#[cfg(target_os = "linux")]
fn local_clock_at(elapsed: Duration) -> Option<LocalClockSample> {
    let secs = libc::time_t::try_from(elapsed.as_secs()).ok()?;
    let mut out = std::mem::MaybeUninit::<libc::tm>::uninit();
    let result = unsafe { libc::localtime_r(&secs, out.as_mut_ptr()) };
    if result.is_null() {
        return None;
    }
    let t = unsafe { out.assume_init() };
    let date = t
        .tm_year
        .checked_add(1900)
        .and_then(|year| ClockDate::new(year, t.tm_mon + 1, t.tm_mday, t.tm_wday));
    checked_local_clock(
        t.tm_hour,
        t.tm_min,
        t.tm_sec,
        elapsed.subsec_millis() as u16,
        date,
    )
}

fn checked_local_clock(
    hour: i32,
    minute: i32,
    second: i32,
    millis: u16,
    date: Option<ClockDate>,
) -> Option<LocalClockSample> {
    ((0..24).contains(&hour)
        && (0..60).contains(&minute)
        && (0..=60).contains(&second)
        && millis < 1000)
        .then_some(LocalClockSample {
            clock: ((hour as u8, minute as u8, second as u8), date),
            millis,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_only_samples_for_the_current_plan_even_after_switching_back() {
        use vk_core::config::{Card, SensorSource};
        let mut cfg = Config::default();
        let mut live = Reading {
            gpu_name: "old GPU".into(),
            gpu_pct: Some(40),
            ..Reading::default()
        };
        let mut plan = SamplingPlan::new(&cfg);
        let old = plan.epoch;
        let now = Instant::now();
        cfg.sensor.source = SensorSource::Nvml;
        assert!(plan.sync(&cfg, &mut live));
        assert!(live.gpu_name.is_empty());
        cfg.sensor.source = SensorSource::Auto;
        assert!(plan.sync(&cfg, &mut live));
        let data = Reading {
            gpu_name: "old in-flight GPU".into(),
            gpu_pct: Some(55),
            ..Reading::default()
        };
        assert!(!plan.apply(old, data.clone(), &mut live, &cfg, now, now));
        assert!(live.gpu_name.is_empty());
        assert!(plan.apply(plan.epoch, data, &mut live, &cfg, now, now));
        assert_eq!(live.gpu_pct, Some(55));
        let status_only = Reading {
            hwinfo: "new diagnostic".into(),
            ..live.clone()
        };
        assert!(!plan.apply(plan.epoch, status_only, &mut live, &cfg, now, now));
        assert_eq!(live.hwinfo, "new diagnostic");

        cfg.cards = vec![Card::metric(Metric::Music)];
        assert!(plan.sync(&cfg, &mut live));
        live.music = Some(Default::default());
        let progress = Some(vk_core::monitor::MusicProgress {
            position_ms: 37_000,
            duration_ms: 240_000,
        });
        live.music_progress = progress;
        cfg.sensor.source = SensorSource::Basic;
        assert!(plan.sync(&cfg, &mut live));
        assert_eq!(live.music_progress, progress);
        assert!(plan.expire(plan.waiting_since + plan.timeout(), &mut live));
        assert_eq!(live.music_progress, progress);
        let media_epoch = plan.epoch;
        cfg.cards = vec![Card::metric(Metric::Gpu)];
        assert!(plan.sync(&cfg, &mut live));
        assert!(live.music.is_none());
        assert!(live.music_progress.is_none());
        assert!(!plan.apply(
            media_epoch,
            Reading {
                music: Some(Default::default()),
                music_progress: progress,
                ..Reading::default()
            },
            &mut live,
            &cfg,
            now,
            now
        ));
        assert!(live.music.is_none());
        assert!(live.music_progress.is_none());
    }
    #[test]
    fn calibration_edits_reuse_raw_sample_and_accept_inflight_with_current_coefficients() {
        use vk_core::{
            calibration::{Channel, Linear},
            config::SensorSource,
            monitor::HwinfoAlertSample,
        };
        let mut cfg = Config::default();
        let now = Instant::now();
        let mut plan = SamplingPlan::new(&cfg);
        let mut reading = Reading::default();
        let epoch = plan.epoch;
        let mut sample = crate::sensors::Basic::new(true).sample_for(&cfg.sensor, false, now);
        sample.hwinfo_alert = Some(HwinfoAlertSample {
            epoch_secs: 12,
            age_secs: 0,
            cpu_temp_id: Some((1, 2)),
            gpu_temp_id: None,
        });
        sample.sensor_rows.push(vk_core::monitor::SensorRow {
            source: "HWiNFO 原始".into(),
            group: "CPU".into(),
            name: "温度".into(),
            value: "54".into(),
            unit: "°C".into(),
        });
        let inflight = sample.clone();
        assert!(plan.apply(epoch, sample, &mut reading, &cfg, now, now));
        cfg.sensor.calibration.insert(
            Channel::CpuWatts,
            Linear::from_coefficients(2., 0.).unwrap(),
        );
        assert!(!plan.sync(&cfg, &mut reading));
        assert_eq!(reading.cpu_watts, Some(94));
        assert_eq!(reading.hwinfo_alert, inflight.hwinfo_alert);
        assert_eq!(plan.last_sample, Some(now));
        let first = Linear::from_coefficients(1., -10.).unwrap();
        cfg.sensor.calibration.insert(Channel::CpuTemp, first);
        assert!(!plan.sync(&cfg, &mut reading));
        assert_eq!(reading.cpu_temp, Some(44));
        assert_eq!(reading.alert_raw_temperatures.unwrap().cpu, Some(54));
        let second = Linear::from_coefficients(2., 0.).unwrap();
        cfg.sensor.calibration.insert(Channel::CpuTemp, second);
        assert!(!plan.sync(&cfg, &mut reading));
        assert_eq!(
            reading.cpu_temp,
            Some(108),
            "don't compound old coefficients"
        );
        assert_eq!(plan.epoch, epoch);
        assert_eq!(plan.last_sample, Some(now));
        assert_eq!(reading.sensor_rows.last().unwrap().value, "54");
        let arrived = now + Duration::from_millis(100);
        let _ = plan.apply(epoch, inflight.clone(), &mut reading, &cfg, now, arrived);
        assert_eq!(
            reading.cpu_temp,
            Some(108),
            "an in-flight raw sample uses current coefficients"
        );
        cfg.sensor.calibration.clear();
        assert!(!plan.sync(&cfg, &mut reading));
        assert_eq!(reading.cpu_temp, Some(54));
        assert_eq!(reading.cpu_watts, Some(47));
        assert!(reading.alert_raw_temperatures.is_none());
        assert!(reading.calibration_input.is_none());
        assert_eq!(reading.hwinfo_alert, inflight.hwinfo_alert);
        cfg.sensor.source = SensorSource::Basic;
        assert!(plan.sync(&cfg, &mut reading));
        assert!(reading.hwinfo_alert.is_none());
        assert!(reading.cpu_temp.is_none());
        assert!(!plan.apply(epoch, inflight, &mut reading, &cfg, now, arrived));
    }

    #[test]
    fn update_schedule_keeps_pdh_period_for_noop_and_consecutive_calibration_edits() {
        use vk_core::{
            calibration::{Channel, Linear},
            config::SensorSource,
        };
        let mut cfg = Config::default();
        let mut plan = SamplingPlan::new(&cfg);
        let t = Instant::now();
        let current_sample = Reading {
            cpu_temp: Some(54),
            disk_read_bps: Some(8192.),
            disk_write_bps: Some(4096.),
            ..Reading::default()
        };
        let mut live = Reading::default();
        let epoch = plan.epoch;
        plan.apply(epoch, current_sample, &mut live, &cfg, t, t);
        let regular_due = t + plan.sensors.sample_interval();
        let mut due = regular_due;
        for (ms, offset, expected) in [
            (75, None, 54),
            (100, Some(10.), 64),
            (200, Some(-5.), 49),
            (300, Some(-5.), 49),
        ] {
            if let Some(b) = offset {
                cfg.sensor
                    .calibration
                    .insert(Channel::CpuTemp, Linear::from_coefficients(1., b).unwrap());
            }
            // Same helper used by Request::Update after accepting its config revision.
            assert!(!plan.sync_and_reschedule(
                &cfg,
                &mut live,
                &mut due,
                t + Duration::from_millis(ms)
            ));
            assert_eq!(live.cpu_temp, Some(expected));
            assert_eq!(live.disk_read_bps, Some(8192.));
            assert_eq!(live.disk_write_bps, Some(4096.));
            assert_eq!(due, regular_due);
            assert_eq!(plan.last_sample, Some(t));
            assert_eq!(plan.epoch, epoch);
        }
        cfg.sensor.source = SensorSource::Basic;
        let changed_at = t + Duration::from_millis(400);
        assert!(plan.sync_and_reschedule(&cfg, &mut live, &mut due, changed_at));
        assert_eq!(due, changed_at);
        assert!(live.disk_read_bps.is_none());
        assert_ne!(plan.epoch, epoch);
    }

    #[test]
    fn extrema_only_counts_accepted_calibrated_run_samples_and_not_live_age() {
        use vk_core::{
            calibration::{Channel, Linear},
            config::SensorSource,
            monitor::{SensorBound, ThermalOrigin, ThermalProvider},
        };
        let mut cfg = Config::default();
        cfg.sensor.calibration.insert(
            Channel::CpuTemp,
            Linear::from_coefficients(2., -4.).unwrap(),
        );
        let now = Instant::now();
        let mut plan = SamplingPlan::new(&cfg);
        let mut live = Reading::default();
        let mut demo = crate::sensors::Basic::new(true);
        let first = demo.sample_for(&cfg.sensor, false, now);
        assert_eq!(
            plan.status_reading(&live).run_sensor_extrema,
            Some(Default::default())
        );
        let epoch = plan.epoch;
        plan.apply(epoch, first, &mut live, &cfg, now, now);
        let mut second = demo.sample_for(&cfg.sensor, false, now);
        second.cpu_temp = Some(38);
        second.gpu_temp = None;
        second.cpu_watts = Some(0);
        second.gpu_watts = Some(200);
        let fresh = now + Duration::from_millis(800);
        plan.apply(epoch, second.clone(), &mut live, &cfg, fresh, fresh);
        let status = plan.status_reading(&live);
        assert_eq!(status.cpu_temp, Some(72));
        assert!(status.cpu_origin.is_none() && status.gpu_origin.is_none());
        let extrema = status.run_sensor_extrema.unwrap();
        assert_eq!(extrema.cpu_temp, Some(SensorBound { min: 72, max: 104 }));
        assert_eq!(extrema.cpu_watts, Some(SensorBound { min: 0, max: 47 }));
        assert_eq!(extrema.gpu_temp, Some(SensorBound { min: 58, max: 58 }));
        assert_eq!(extrema.gpu_watts, Some(SensorBound { min: 137, max: 200 }));

        cfg.sensor
            .calibration
            .insert(Channel::CpuTemp, Linear::from_coefficients(1., 5.).unwrap());
        let mut sensor_due = now + Duration::from_secs(3);
        let previous_due = sensor_due;
        assert!(!plan.sync_and_reschedule(&cfg, &mut live, &mut sensor_due, fresh));
        assert_eq!(plan.epoch, epoch);
        assert_eq!(sensor_due, previous_due);
        let updated = plan.status_reading(&live).run_sensor_extrema.unwrap();
        assert_eq!(
            updated.cpu_temp, None,
            "old coefficients must not contribute"
        );
        assert_eq!(updated.cpu_watts, extrema.cpu_watts);
        assert_eq!(updated.gpu_watts, extrema.gpu_watts);

        let stale = fresh + plan.timeout();
        assert!(plan.expire(stale, &mut live));
        assert_eq!(plan.status_reading(&live).run_sensor_extrema, Some(updated));
        assert!(!plan.apply(epoch, second.clone(), &mut live, &cfg, fresh, stale));
        assert_eq!(plan.status_reading(&live).run_sensor_extrema, Some(updated));
        plan.apply(plan.epoch, second, &mut live, &cfg, stale, stale);
        let after = plan.status_reading(&live).run_sensor_extrema.unwrap();
        assert_eq!(after.cpu_temp, Some(SensorBound { min: 43, max: 43 }));

        cfg.sensor.interval_ms = 3000;
        assert!(
            plan.sync(&cfg, &mut live),
            "cadence still restarts normally"
        );
        assert_eq!(plan.status_reading(&live).run_sensor_extrema, Some(after));
        cfg.sensor.source = SensorSource::Basic;
        assert!(plan.sync(&cfg, &mut live));
        assert_eq!(
            plan.status_reading(&live).run_sensor_extrema,
            Some(Default::default())
        );

        let new = SamplingPlan::new(&cfg);
        let mut unknown = live.clone();
        unknown.cpu_origin = Some(ThermalOrigin::new(
            ThermalProvider::Demo,
            "outside the current run",
        ));
        assert_eq!(
            new.status_reading(&unknown).run_sensor_extrema,
            Some(Default::default())
        );
    }

    #[test]
    fn smoothing_uses_the_visible_pipeline_and_resets_without_rescheduling() {
        use std::path::Path;
        use vk_core::{
            calibration::{Channel, Linear},
            config::{Card, SensorSource},
            monitor::{
                HwinfoAlertSample, SensorBound, ThermalChannel, ThermalOrigin, ThermalProvider,
            },
        };
        let mut cfg = Config {
            cards: vec![Card::metric(Metric::Cpu)],
            ..Config::default()
        };
        let now = Instant::now();
        let mut plan = SamplingPlan::new(&cfg);
        let mut live = Reading::default();
        let sample = |cpu, gpu| Reading {
            cpu_temp: Some(cpu),
            gpu_temp: Some(gpu),
            cpu_origin: Some(
                ThermalOrigin::new(ThermalProvider::Hwinfo, "cpu-sample")
                    .with_channels(Some(ThermalChannel::Fixed), None),
            ),
            gpu_origin: Some(
                ThermalOrigin::new(ThermalProvider::Hwinfo, "gpu-sample")
                    .with_channels(Some(ThermalChannel::Fixed), None),
            ),
            disk_read_bps: Some(8192.),
            hwinfo_alert: Some(HwinfoAlertSample {
                epoch_secs: 12,
                age_secs: 0,
                cpu_temp_id: Some((1, 2)),
                gpu_temp_id: Some((1, 3)),
            }),
            ..Reading::default()
        };
        let epoch = plan.epoch;
        plan.apply(epoch, sample(42, 60), &mut live, &cfg, now, now);
        let expected_due = now + Duration::from_secs(1);
        let mut due = expected_due;
        cfg.sensor.smooth_display = true;
        assert!(!plan.sync_and_reschedule(&cfg, &mut live, &mut due, now));
        assert_eq!(plan.last_sample, Some(now));

        let next = now + Duration::from_secs(1);
        plan.apply(epoch, sample(90, 75), &mut live, &cfg, next, next);
        assert_eq!(live.for_status().cpu_temp, Some(58));
        assert_eq!(live.for_status().gpu_temp, Some(65));
        assert_eq!(
            plan.status_reading(&live)
                .run_sensor_extrema
                .unwrap()
                .cpu_temp,
            Some(SensorBound { min: 42, max: 90 }),
            "extrema observe the calibrated values before smoothing"
        );
        assert_eq!(
            live.for_status().alert_raw_temperatures.unwrap().cpu,
            Some(90)
        );
        let mut renderer = Renderer::new();
        let smoothed = renderer.render(&cfg, &live, Path::new("."), 0).to_vec();
        assert_eq!(
            smoothed,
            renderer.render(&cfg, &sample(58, 65), Path::new("."), 0)
        );
        assert_ne!(
            smoothed,
            renderer.render(&cfg, &sample(90, 75), Path::new("."), 0)
        );

        cfg.sensor
            .calibration
            .insert(Channel::CpuTemp, Linear::from_coefficients(2., 0.).unwrap());
        assert!(!plan.sync_and_reschedule(&cfg, &mut live, &mut due, next));
        assert_eq!(
            live.cpu_temp,
            Some(180),
            "recalibration reads the last raw sample"
        );
        assert_eq!(live.alert_raw_temperatures.unwrap().cpu, Some(90));
        cfg.sensor.calibration.clear();
        cfg.sensor.smooth_display = false;
        assert!(!plan.sync_and_reschedule(&cfg, &mut live, &mut due, next));
        assert_eq!(live.cpu_temp, Some(90));
        assert_eq!(live.gpu_temp, Some(75));
        assert_eq!(live.alert_raw_temperatures, None);
        assert_eq!(live.disk_read_bps, Some(8192.));
        assert_eq!(plan.epoch, epoch);
        assert_eq!(due, expected_due);

        cfg.sensor.smooth_display = true;
        assert!(!plan.sync_and_reschedule(&cfg, &mut live, &mut due, next));
        cfg.sensor.source = SensorSource::Basic;
        let switched = next + Duration::from_millis(150);
        assert!(plan.sync_and_reschedule(&cfg, &mut live, &mut due, switched));
        assert_eq!(live.cpu_temp, None);
        assert_eq!(due, switched);
        assert!(!plan.apply(epoch, sample(99, 99), &mut live, &cfg, next, switched));
        plan.apply(
            plan.epoch,
            sample(20, 40),
            &mut live,
            &cfg,
            switched,
            switched,
        );
        assert_eq!(live.cpu_temp, Some(20), "source changes clear history");
        let stale = switched + plan.timeout();
        assert!(plan.expire(stale, &mut live));
        assert_eq!(live.cpu_temp, None);
        plan.apply(plan.epoch, sample(35, 50), &mut live, &cfg, stale, stale);
        assert_eq!(
            live.cpu_temp,
            Some(35),
            "expired data must not affect restart"
        );
    }

    #[test]
    fn timed_rotation_keeps_its_page_during_sleep_and_waits_after_resume() {
        use vk_core::config::Preset;
        let mut cfg = Config::default();
        cfg.presets = ["First", "Second"]
            .map(|name| Preset::capture(name.into(), &cfg))
            .into_iter()
            .collect();
        cfg.page_rotation.enabled = true;
        cfg.page_rotation.interval_secs = 5;
        cfg.page_rotation.pages = vec!["First".into(), "Second".into()];

        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        for paused_after_resume in [false, true] {
            let mut rotation = Rotation::default();
            rotation.configure(&cfg);
            let mut tick = |s, manual, sleep, edge| {
                let changed = timed_page_tick(&mut rotation, &cfg, at(s), manual, sleep, edge);
                (changed, rotation.page().map(str::to_owned))
            };
            let first = (false, Some("First".to_owned()));
            assert_eq!(tick(0, false, false, false), (false, None));
            assert_eq!(tick(5, false, false, false), (true, first.1.clone()));
            assert_eq!(tick(7, false, true, true), first);
            assert_eq!(tick(30, false, true, false), first);
            assert_eq!(tick(31, paused_after_resume, false, false), first);
            let next = if paused_after_resume {
                // When manually paused, even long past the sleep dwell
                // nothing advances until the real manual resume.
                assert_eq!(tick(40, true, false, false), first);
                assert_eq!(tick(41, false, false, false), first);
                46
            } else {
                36
            };
            assert_eq!(tick(next - 1, false, false, false), first);
            assert_eq!(
                tick(next, false, false, false),
                (true, Some("Second".into()))
            );
            let second = (false, Some("Second".to_owned()));
            assert_eq!(tick(60, false, false, true), second);
            assert_eq!(tick(64, false, false, false), second);
            assert_eq!(tick(65, false, false, false), (true, Some("First".into())));
        }
    }

    #[test]
    fn system_sleep_clears_volume_with_or_without_blackout_and_even_in_one_drain() {
        use vk_core::live_banner::BannerText;

        let mut lock = SessionBlank::new(true);
        lock.observed(SessionLockState::Unlocked);
        let session = lock.status();
        assert!(session.confirmed_unlocked());
        let now = Instant::now();
        for blank_enabled in [false, true] {
            for coalesced in [false, true] {
                let mut cfg = Config::default();
                cfg.display.blank_on_sleep = blank_enabled;
                let mut sleep = SystemSleep::default();
                let mut source = system_volume::Source::default();
                let mut banner = LiveBanner::default();
                let mut renderer = Renderer::new();
                let render = |renderer: &mut Renderer| {
                    renderer
                        .render_live(&cfg, &Reading::default(), Path::new("."), 0, 0, None)
                        .to_vec()
                };
                let before = render(&mut renderer);
                assert!(banner.show_volume(
                    &mut renderer,
                    BannerText::new("系统音量 44%".into()).unwrap(),
                    now,
                ));
                assert_ne!(render(&mut renderer), before);

                sleep.observe(true, cfg.display.blank_on_sleep);
                assert!(!system_volume::allowed(
                    true,
                    blank_enabled,
                    sleep.asleep,
                    session
                ));
                if coalesced {
                    sleep.observe(false, cfg.display.blank_on_sleep);
                }
                assert!(sleep.stop_audio_on_entry(&mut source, &mut banner, &mut renderer));
                assert_eq!(std::mem::take(&mut sleep.blank_entered), blank_enabled);
                assert_eq!(render(&mut renderer), before);
                if !coalesced {
                    sleep.observe(false, cfg.display.blank_on_sleep);
                }
                assert!(system_volume::allowed(true, false, sleep.asleep, session));
                assert!(!sleep.stop_audio_on_entry(&mut source, &mut banner, &mut renderer));
                assert!(!sleep.blank_entered);
                assert_eq!(render(&mut renderer), before);

                if !blank_enabled {
                    assert!(banner.show(
                        &mut renderer,
                        BannerText::new("Manual notice".into()).unwrap(),
                        now,
                    ));
                    let manual = render(&mut renderer);
                    sleep.observe(true, cfg.display.blank_on_sleep);
                    assert!(!sleep.stop_audio_on_entry(&mut source, &mut banner, &mut renderer));
                    assert!(!sleep.blank_entered);
                    assert_eq!(render(&mut renderer), manual);
                }
            }
        }
    }

    #[test]
    fn output_route_banner_uses_fixed_pixels_and_never_replays_after_manual_or_sleep() {
        use vk_core::live_banner::BannerText;

        let cfg = Config::default();
        let now = Instant::now();
        let render = |renderer: &mut Renderer| {
            renderer
                .render_live(&cfg, &Reading::default(), Path::new("."), 0, 0, None)
                .to_vec()
        };
        let mut renderer = Renderer::new();
        let plain = render(&mut renderer);
        let mut expected = Renderer::new();
        let fixed = BannerText::new("默认播放输出已切换".into()).unwrap();
        expected.set_live_banner(Some(fixed));
        let wanted = system_volume::Notices {
            route: true,
            volume: false,
        };
        let edge = || system_volume::Update {
            new_endpoint: true,
            route_changed: true,
            level: None,
        };
        let mut banner = LiveBanner::default();
        assert!(show_audio_notices(
            &mut banner,
            &mut renderer,
            wanted,
            edge(),
            now
        ));
        assert_ne!(render(&mut renderer), plain);
        assert_eq!(render(&mut renderer), render(&mut expected));
        assert!(!show_audio_notices(
            &mut banner,
            &mut renderer,
            wanted,
            system_volume::Update {
                new_endpoint: true,
                ..Default::default()
            },
            now + Duration::from_secs(1)
        ));
        assert_eq!(render(&mut renderer), render(&mut expected));
        assert!(banner.maintain(&mut renderer, now + Duration::from_secs(3), false));

        assert!(banner.show(
            &mut renderer,
            BannerText::new("Manual".into()).unwrap(),
            now
        ));
        let manual = render(&mut renderer);
        assert!(!show_audio_notices(
            &mut banner,
            &mut renderer,
            wanted,
            edge(),
            now
        ));
        assert_eq!(render(&mut renderer), manual);
        assert!(banner.maintain(&mut renderer, now + Duration::from_secs(3), false));
        assert!(!show_audio_notices(
            &mut banner,
            &mut renderer,
            wanted,
            Default::default(),
            now
        ));
        assert_eq!(render(&mut renderer), plain);

        assert!(show_audio_notices(
            &mut banner,
            &mut renderer,
            wanted,
            edge(),
            now
        ));
        let mut sleep = SystemSleep::default();
        sleep.observe(true, false);
        sleep.observe(false, false);
        assert!(sleep.stop_audio_on_entry(
            &mut system_volume::Source::default(),
            &mut banner,
            &mut renderer
        ));
        assert_eq!(render(&mut renderer), plain);
        assert!(!show_audio_notices(
            &mut banner,
            &mut renderer,
            Default::default(),
            edge(),
            now
        ));
        assert_eq!(render(&mut renderer), plain);
    }

    #[test]
    fn sleep_and_lock_share_one_blackout_without_releasing_manual_pause_or_black() {
        let mut auto = AutomaticBlank::default();
        let mut sink = crate::sink::Reqs::default();
        let mut lock = SessionBlank::new(true);
        lock.observed(SessionLockState::Unlocked);
        lock.refresh(true);
        assert!(!auto.update(lock.status().blanked, false));
        let mut set = |sink: &mut crate::sink::Reqs, lock: &SessionBlank, sleeping, change| {
            assert_eq!(auto.update(lock.status().blanked, sleeping), change);
            sink.automatic_blank = auto.active();
        };
        set(&mut sink, &lock, true, true);
        assert!(sink.blackout() && !sink.pause && !sink.black);
        assert!(sink.should_send(true, true, true));
        assert!(!sink.should_send(true, false, true));
        lock.observed(SessionLockState::Locked);
        lock.refresh(true);
        set(&mut sink, &lock, true, false);
        set(&mut sink, &lock, false, false);
        assert!(sink.blackout(), "a power resume is not a Windows unlock");
        sink.pause = true;
        lock.observed(SessionLockState::Unlocked);
        lock.refresh(true);
        set(&mut sink, &lock, false, true);
        assert!(!sink.blackout() && sink.pause);
        assert!(!sink.should_send(true, true, true));
        sink.black = true;
        set(&mut sink, &lock, true, true);
        set(&mut sink, &lock, false, true);
        assert!(sink.blackout() && sink.pause && sink.black);
    }

    #[test]
    fn batched_resume_then_pause_keeps_black_without_advancing_until_the_real_resume() {
        let mut sink = Sink::new(false).unwrap();
        sink.hard = true; // Inspect the normal USB worker mailbox without opening a device.
        sink.set_masks(true, false, false).unwrap();
        let mut action = BlackResume::default();
        let mut black = vec![0; RGBA_BYTES];
        let mut color = vec![0; RGBA_BYTES];
        for p in black.as_chunks_mut::<4>().0 {
            *p = [0, 0, 0, 255];
        }
        for p in color.as_chunks_mut::<4>().0 {
            *p = [100, 78, 53, 255];
        }
        let editor_previous = color.clone(); // The static editor already painted on unlock.
        let mut frozen_pixels = Some(editor_previous.clone());
        freeze_black_output(&black, &mut frozen_pixels, &mut None).unwrap();
        let frozen = frozen_pixels.as_deref();
        let frame_no = 41;

        assert!(action.stage(true, frozen));
        {
            let mail = sink.mail.lock().unwrap();
            assert!(mail.requests.pause && mail.next.is_none());
        }
        // Both IPC controls have been processed before the next draw.
        assert!(action.cancel());
        assert!(!action.ready(false));
        assert_eq!(frozen, Some(black.as_slice()));
        assert_eq!(color, editor_previous); // No fresh render or counter advance for the pair.
        {
            let mail = sink.mail.lock().unwrap();
            assert!(mail.requests.pause && mail.next.is_none());
        }

        assert!(action.stage(true, frozen));
        assert!(
            !action.ready(true),
            "manual clear or an automatic mask cannot resume"
        );
        assert!(action.ready(false));
        let next_no =
            frame_no + u64::from(color != editor_previous || Some(color.as_slice()) != frozen);
        assert_eq!(next_no, frame_no + 1);
        sink.resume_with_frame(next_no, &color, true).unwrap();
        let mut mail = sink.mail.lock().unwrap();
        assert!(!mail.requests.pause);
        let (published, pixels, _) = mail.next.take().unwrap();
        assert_eq!((published, pixels), (next_no, color));
        assert!(
            !action.stage(true, Some(&editor_previous)),
            "ordinary paused color uses the old path"
        );
        assert!(!action.stage(false, frozen));
    }

    #[test]
    fn paused_output_preview_retains_the_same_black_frame_as_usb_until_manual_resume() {
        use crate::sink::Reqs;
        use vk_core::{FRAME_BYTES, Rotation as WireRotation, encode, ipc::FrameReader};

        let root = std::env::temp_dir().join(random_id().unwrap());
        std::fs::create_dir(&root).unwrap();
        let id = random_id().unwrap();
        let mut writer = FrameWriter::create(&root, &id).unwrap();
        let mut color = vec![0; RGBA_BYTES];
        for pixel in color.as_chunks_mut::<4>().0 {
            *pixel = [82, 142, 207, 255];
        }
        let mut black = vec![0; RGBA_BYTES];
        for pixel in black.as_chunks_mut::<4>().0 {
            *pixel = [0, 0, 0, 255];
        }
        let mut frozen = Some(color.clone());
        let old_seq = writer.publish(&color).unwrap();
        let reader = FrameReader::open(&root, &id).unwrap();
        let mut mapped = Some((id, writer));
        let mut copied = vec![0; RGBA_BYTES];
        assert!(reader.read(0, &mut copied).unwrap().is_some());
        assert_eq!(copied, color);
        let mut blank = SessionBlank::new(false);
        blank.observed(SessionLockState::Unlocked);
        assert!(!blank.refresh(true));

        let mut request = Reqs {
            pause: true,
            ..Reqs::default()
        };
        blank.observed(SessionLockState::Locked);
        assert!(blank.refresh(true));
        request.automatic_blank = blank.status().blanked;
        freeze_black_output(&black, &mut frozen, &mut mapped).unwrap();
        assert!(reader.read(old_seq, &mut copied).unwrap().is_some());
        assert_eq!(copied, black);
        let mut black_wire = vec![0; FRAME_BYTES];
        let mut wire = vec![0; FRAME_BYTES];
        encode(&black, &mut black_wire, WireRotation::Cw90).unwrap();
        assert!(request.should_send(true, true, false));
        assert_eq!(
            request
                .wire_frame(true, &color, &mut wire, &black_wire)
                .unwrap()
                .0,
            black_wire
        );

        blank.disconnected();
        assert!(!blank.refresh(true));
        assert!(blank.refresh(false));
        request.automatic_blank = blank.status().blanked;
        assert!(
            !request.should_send(true, true, true),
            "disabling the option is not Resume"
        );
        assert_eq!(frozen.as_deref(), Some(black.as_slice()));
        assert!(blank.refresh(true));
        blank.observed(SessionLockState::Unlocked);
        assert!(blank.refresh(true));
        request.automatic_blank = blank.status().blanked;
        // The OutputFrame handshake selects this frozen buffer when paused.
        assert!(request.pause && !request.blackout());
        assert!(!request.should_send(true, true, true));
        assert_eq!(frozen.take().unwrap(), black);
        // A manual Resume clears the freeze and may finally show fresh pixels.
        request.pause = false;
        assert!(request.should_send(true, true, true));
        assert_ne!(
            request
                .wire_frame(true, &color, &mut wire, &black_wire)
                .unwrap()
                .0,
            black_wire
        );
        drop(reader);
        drop(mapped);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn live_banner_only_requests_its_edges_without_a_new_frame_cadence() {
        use vk_core::live_banner::BannerText;
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut cadence = FrameCadence::new(start, 1);
        let mut renderer = Renderer::new();
        let mut banner = LiveBanner::default();
        assert_eq!(cadence.frame(start, 1, true, false), Some(true));
        let show = banner.show(
            &mut renderer,
            BannerText::new("Build complete".into()).unwrap(),
            at(100),
        );
        assert_eq!(cadence.frame(at(100), 1, false, show), Some(false));
        assert_eq!(cadence.due, at(1000));
        for time in [250, 500, 1000, 2000, 3099] {
            let redraw = banner.maintain(&mut renderer, at(time), false);
            assert_eq!(cadence.frame(at(time), 1, false, redraw), None);
        }
        let expire = banner.maintain(&mut renderer, at(3100), false);
        assert_eq!(cadence.frame(at(3100), 1, false, expire), Some(true));
        assert!(!banner.maintain(&mut renderer, at(4400), false));
    }

    #[test]
    fn live_banner_keeps_software_projection_binding_and_pdh_schedule_independent() {
        use std::path::Path;
        use vk_core::{
            WIDTH,
            app_pages::AppPageRule,
            config::{Card, Preset},
            live_banner::BannerText,
        };

        let text = |key| Card {
            text_template: format!("#{{ext.{key}}}"),
            ..Card::metric(Metric::Text)
        };
        let mut work = Config {
            cards: vec![text("work")],
            ..Config::default()
        };
        work.background.solid = Some([21, 50, 85]);
        work.background.dim = 0;
        let mut app = work.clone();
        app.background.solid = Some([155, 65, 75]);
        app.cards = vec![text("app")];
        let mut timed = work.clone();
        timed.background.solid = Some([130, 50, 33]);
        timed.cards = vec![text("timed")];
        work.presets = vec![
            Preset::capture("Program".into(), &app),
            Preset::capture("Timed".into(), &timed),
        ];
        work.app_pages.enabled = true;
        work.app_pages.rules = vec![AppPageRule {
            executable: "Review.exe".into(),
            page: "Program".into(),
        }];
        work.page_rotation.enabled = true;
        work.page_rotation.pages = vec!["Timed".into(), "Program".into()];
        let stored = work.to_toml().unwrap();
        let mut rotation = Rotation::with_app_source(true);
        rotation.configure(&work);
        let mut banner = LiveBanner::default();
        let mut renderer = Renderer::new();
        let mut sampling = SamplingPlan::new(&work);
        let mut json = crate::local_json::Source::test_settings(&["work", "app", "timed"]);
        let mut reading = Reading::default();
        let start = Instant::now();
        let stop = start + Duration::from_secs(1);
        let mut due = start;
        let status = |rotation: &Rotation,
                      renderer: &mut Renderer,
                      json: &mut crate::local_json::Source,
                      reading: &mut Reading| {
            let output = rotation.output(&work);
            json.bind_output(output, false, reading);
            let pixels = renderer.render_live(output, reading, Path::new(""), 0, 0, None);
            let center = (44 * WIDTH + 600) * 4;
            let underlay: [u8; 3] = pixels[..3].try_into().unwrap();
            let overlay: [u8; 3] = pixels[center..center + 3].try_into().unwrap();
            (underlay, overlay)
        };
        assert!(rotation.observe_foreground(&work, false, || Some("Review.exe".into())));
        assert!(banner.show(
            &mut renderer,
            BannerText::new("Ready".into()).unwrap(),
            start
        ));
        assert_eq!(
            status(&rotation, &mut renderer, &mut json, &mut reading),
            ([155, 65, 75], [18, 28, 47])
        );
        assert_eq!(json.test_keys(), ["app"]);

        assert!(rotation.observe_foreground(&work, false, || None));
        assert!(!rotation.advance(&work, stop, false));
        assert_eq!(
            status(&rotation, &mut renderer, &mut json, &mut reading),
            ([21, 50, 85], [18, 28, 47])
        );
        assert_eq!(json.test_keys(), ["work"]);

        let tick = stop + Duration::from_secs(u64::from(work.page_rotation.interval_secs));
        let before_tick = tick - Duration::from_millis(20);
        assert!(banner.maintain(&mut renderer, before_tick, false));
        assert!(banner.show(
            &mut renderer,
            BannerText::new("Complete".into()).unwrap(),
            before_tick
        ));
        assert!(rotation.advance(&work, tick, false));
        assert_eq!(
            status(&rotation, &mut renderer, &mut json, &mut reading),
            ([130, 50, 33], [18, 28, 47])
        );
        assert_eq!(json.test_keys(), ["timed"]);
        assert!(!sampling.sync_and_reschedule(&work, &mut reading, &mut due, tick));
        assert_eq!(sampling.epoch, 0);
        assert_eq!(due, start);
        assert_eq!(work.to_toml().unwrap(), stored);
    }

    #[test]
    fn page_rotation_keeps_preview_map_identity_with_its_pixels() {
        use vk_core::ipc::FrameReader;

        let root = std::env::temp_dir();
        let mut map = None;
        let mut presented = None;
        let mut published = 0;
        let mut pixels = vec![0; RGBA_BYTES];
        let mut observed = vec![0; RGBA_BYTES];
        let mut previous = Vec::new();
        for (tag, value) in [(None, 1), (Some("A"), 2), (Some("B"), 2), (None, 3)] {
            set_preview_page(&mut presented, &mut map, &mut published, tag);
            assert!(map.is_none());
            assert_eq!(published, 0);
            assert_eq!(presented.as_deref(), tag);
            let id = random_id().unwrap();
            let mut map_writer = FrameWriter::create(&root, &id).unwrap();
            let reader = FrameReader::open(&root, &id).unwrap();
            pixels[0] = value;
            map_writer.publish(&pixels).unwrap();
            map = Some((id.clone(), map_writer));
            published = 1;
            set_preview_page(&mut presented, &mut map, &mut published, tag);
            assert_eq!(map.as_ref().unwrap().0, id);
            assert_eq!(published, 1);
            previous.push((reader, value));
        }
        for (reader, value) in previous {
            assert!(reader.read(0, &mut observed).unwrap().is_some());
            assert_eq!(
                observed[0], value,
                "a previous ID never receives new-page pixels"
            );
        }
    }

    #[test]
    fn rotation_music_uses_the_output_page_without_rescheduling_hardware() {
        use vk_core::{
            config::{Card, Preset},
            monitor::HwinfoAlertSample,
        };
        let mut cfg = Config::default();
        let mut music = cfg.clone();
        music.cards = vec![Card::metric(Metric::Music)];
        cfg.presets = vec![
            Preset::capture("Music page".into(), &music),
            Preset::capture("Working page".into(), &cfg),
        ];
        cfg.page_rotation.enabled = true;
        cfg.page_rotation.interval_secs = 5;
        cfg.page_rotation.pages = cfg.presets.iter().map(|p| p.name.clone()).collect();
        cfg.sensor.interval_ms = 3000;
        let mut rotation = Rotation::default();
        rotation.configure(&cfg);
        let mut sampling = SamplingPlan::new(&cfg);
        let mut demo = Basic::new(true);
        let mut live = Reading::default();
        let now = sampling.waiting_since;
        let at = |seconds| now + Duration::from_secs(seconds);
        let raw_alert = HwinfoAlertSample {
            epoch_secs: 321,
            age_secs: 1,
            cpu_temp_id: Some((7, 3)),
            gpu_temp_id: None,
        };
        let mut sample = demo.sample_for(&cfg.sensor, false, now);
        sample.hwinfo_alert = Some(raw_alert);
        let epoch = sampling.epoch;
        sampling.apply(epoch, sample, &mut live, &cfg, now, now);
        let extrema = sampling.status_reading(&live).run_sensor_extrema;
        let mut due = at(6);
        assert!(!sampling.music);
        assert!(!output_needs_media(&cfg, &rotation, false));
        assert!(!rotation.advance(&cfg, now, false));
        assert!(rotation.advance(&cfg, at(5), false));
        assert!(output_needs_media(&cfg, &rotation, false));
        assert!(!output_needs_media(&cfg, &rotation, true));
        assert!(!sampling.sync_and_reschedule(&cfg, &mut live, &mut due, at(5)));

        // The already running renderer can draw media before the next normal hardware sample.
        let output = rotation.output(&cfg);
        let root = std::path::Path::new("");
        let mut renderer = Renderer::new();
        let missing = renderer.render(output, &live, root, 0).to_vec();
        update_local_media(&mut live, true, output_needs_media(&cfg, &rotation, false));
        assert_eq!(live.music.as_ref().unwrap().title, "霓虹轨道 · 演示");
        assert_ne!(missing, renderer.render(output, &live, root, 0));
        assert_eq!(live.hwinfo_alert, Some(raw_alert));
        assert_eq!(sampling.status_reading(&live).run_sensor_extrema, extrema);
        assert_eq!(sampling.last_sample, Some(now));
        assert_eq!(sampling.epoch, epoch);
        assert_eq!(due, at(6));
        assert!(
            !sampling.music,
            "a projected-only card does not authorize playback controls"
        );

        // A real hardware cadence iteration uses the current page demand even
        // when its worker returned only hardware counters.
        let mut next = demo.sample_for(&cfg.sensor, false, due);
        assert!(next.music.is_none());
        next.hwinfo_alert = Some(raw_alert);
        update_local_media(&mut next, true, output_needs_media(&cfg, &rotation, false));
        sampling.apply(epoch, next, &mut live, output, due, due);
        assert_eq!(sampling.last_sample, Some(due));
        assert!(live.music.is_some());

        assert!(rotation.advance(&cfg, at(10), false));
        assert!(!output_needs_media(&cfg, &rotation, false));
        assert!(rotation.advance(&cfg, at(15), false));
        assert!(output_needs_media(&cfg, &rotation, false));
        assert!(rotation.set_hold(true));
        assert!(!output_needs_media(&cfg, &rotation, false));
        update_local_media(&mut live, true, output_needs_media(&cfg, &rotation, false));
        assert!(live.music.is_none());
        assert_eq!(live.hwinfo_alert, Some(raw_alert));

        cfg.page_rotation.enabled = false;
        rotation.configure(&cfg);
        assert!(!output_needs_media(&cfg, &rotation, false));
        cfg.cards = vec![Card::metric(Metric::Music)];
        rotation.configure(&cfg);
        assert!(output_needs_media(&cfg, &rotation, false));
        assert!(
            output_needs_media(&cfg, &rotation, true),
            "legacy single-page behavior"
        );
    }

    #[test]
    fn foreground_tick_respects_the_effective_blackout_and_uses_current_json_visibility() {
        use std::cell::Cell;
        use vk_core::{
            app_pages::AppPageRule,
            config::{Card, Preset},
            ipc::SessionLockState::{Locked, Unlocked},
            monitor::template::local_json_keys,
        };

        let mut cfg = Config::default();
        cfg.display.blank_on_lock = true;
        let mut saved = cfg.clone();
        saved.cards = vec![Card {
            text_template: "Load #{ext.load}".into(),
            ..Card::metric(Metric::Text)
        }];
        cfg.presets = vec![Preset::capture("Review".into(), &saved)];
        cfg.app_pages.enabled = true;
        cfg.app_pages.rules = vec![AppPageRule {
            executable: "Review.exe".into(),
            page: "Review".into(),
        }];
        let profile = cfg.to_toml().unwrap();
        let mut rotation = Rotation::with_app_source(true);
        rotation.configure(&cfg);
        let mut lock = SessionBlank::new(true);
        let calls = Cell::new(0);
        let read_name = || {
            calls.set(calls.get() + 1);
            Some("REVIEW.EXE".into())
        };

        // Opted-in startup is unconfirmed and therefore effectively black.
        assert!(lock.refresh(cfg.display.blank_on_lock));
        assert!(!foreground_on_health_tick(
            &mut rotation,
            &cfg,
            true,
            false,
            lock.status().blanked,
            read_name,
        ));
        assert_eq!(calls.get(), 0);
        assert_eq!(rotation.page(), None);
        lock.observed(Unlocked);
        assert!(lock.refresh(cfg.display.blank_on_lock));
        assert!(!foreground_on_health_tick(
            &mut rotation,
            &cfg,
            false,
            false,
            false,
            read_name
        ));
        assert!(!foreground_on_health_tick(
            &mut rotation,
            &cfg,
            true,
            true,
            false,
            read_name
        ));
        assert!(!foreground_on_health_tick(
            &mut rotation,
            &cfg,
            true,
            false,
            true,
            read_name
        ));
        assert_eq!(calls.get(), 0);

        assert!(foreground_on_health_tick(
            &mut rotation,
            &cfg,
            true,
            false,
            lock.status().blanked,
            read_name,
        ));
        assert_eq!(calls.get(), 1);
        assert_eq!(rotation.page(), Some("Review"));
        let mut edited = cfg.clone();
        edited.display.color.gamma_pct = 150;
        rotation.configure_after_edit(&cfg, &edited, false);
        let projected = rotation.output(&edited);
        let available = crate::local_json::output_cards(projected, false);
        assert_eq!(
            local_json_keys(&available[0].text_template).collect::<Vec<_>>(),
            ["load"]
        );
        assert_eq!(projected.display, edited.display);
        assert_eq!(projected.sensor, edited.sensor);

        lock.observed(Locked);
        lock.disconnected();
        assert!(lock.refresh(edited.display.blank_on_lock));
        assert!(!foreground_on_health_tick(
            &mut rotation,
            &edited,
            true,
            false,
            lock.status().blanked,
            read_name,
        ));
        assert_eq!(
            calls.get(),
            1,
            "a locked session never calls the executable source"
        );
        assert_eq!(rotation.page(), Some("Review"));
        assert!(
            crate::local_json::output_cards(rotation.output(&edited), lock.status().blanked)
                .is_empty(),
            "the hidden projected page cannot request a JSON key"
        );
        lock.observed(Unlocked);
        assert!(lock.refresh(edited.display.blank_on_lock));
        assert!(foreground_on_health_tick(
            &mut rotation,
            &edited,
            true,
            false,
            lock.status().blanked,
            || None,
        ));
        assert!(std::ptr::eq(rotation.output(&edited), &edited));
        assert_eq!(cfg.to_toml().unwrap(), profile);
    }

    #[test]
    fn accepted_manual_preset_restores_pixels_and_json_without_a_second_revision_or_poll() {
        use vk_core::{
            app_pages::AppPageRule,
            config::{Card, Preset},
        };

        let card = |key| Card {
            text_template: format!("#{{ext.{key}}}"),
            ..Card::metric(Metric::Text)
        };
        let mut initial = Config {
            cards: vec![card("work")],
            ..Config::default()
        };
        initial.background.solid = Some([14, 82, 199]);
        initial.background.dim = 0;
        let mut separate_page = initial.clone();
        separate_page.cards = vec![card("app")];
        separate_page.background.solid = Some([233, 30, 35]);
        let mut for_orientation = initial.clone();
        for_orientation.display.flip = true;
        initial.presets = vec![
            Preset::capture("App view".into(), &separate_page),
            Preset::capture("Same layout".into(), &initial),
            Preset::capture("Other direction".into(), &for_orientation),
        ];
        initial.app_pages.enabled = true;
        initial.app_pages.rules = vec![AppPageRule {
            executable: "Review.exe".into(),
            page: "App view".into(),
        }];

        for (which, flipped) in [(1, false), (2, true)] {
            let mut working = initial.clone();
            let mut rotation = Rotation::with_app_source(true);
            rotation.configure(&working);
            assert!(rotation.observe_foreground(&working, false, || Some("Review.exe".into())));
            let mut reading = Reading::default();
            let mut source = crate::local_json::Source::test_settings(&["work", "app"]);
            let mut renderer = Renderer::new();
            let mut version = Version::new(7);
            let bind = |source: &mut crate::local_json::Source,
                        rotation: &Rotation,
                        working: &Config,
                        reading: &mut Reading| {
                source.bind_output(rotation.output(working), false, reading)
            };
            let mut chosen = working.clone();
            initial.presets[which].apply(&mut chosen);
            assert_eq!(chosen.cards, working.cards);
            assert_eq!(chosen.background, working.background);
            bind(&mut source, &rotation, &working, &mut reading);
            assert_eq!(source.test_keys(), ["app"]);
            reading.local_json.insert("app".into(), "42".into());

            // Neither a stale selection nor a normal invalid setting can set Hold.
            let mut invalid = chosen.clone();
            invalid.display.fps = 0;
            for (base, next) in [(6, chosen.clone()), (7, invalid)] {
                assert!(
                    accept_config_update(
                        &mut working,
                        next,
                        &mut version,
                        base,
                        &mut rotation,
                        true
                    )
                    .is_err()
                );
                assert_eq!(version.number, 7);
                assert!(version.pending.is_none());
                assert!(!rotation.status().held);
                assert_eq!(rotation.page(), Some("App view"));
                assert_eq!(source.test_keys(), ["app"]);
                assert_eq!(reading.local_json["app"], "42");
            }

            let mut normal = working.clone();
            normal.display.color.gamma_pct = 150;
            accept_config_update(&mut working, normal, &mut version, 7, &mut rotation, false)
                .unwrap();
            assert!(!bind(&mut source, &rotation, &working, &mut reading));
            assert_eq!(rotation.page(), Some("App view"));
            assert_eq!(source.test_keys(), ["app"]);
            assert_eq!(reading.local_json["app"], "42");
            assert_eq!(rotation.output(&working).display.color.gamma_pct, 150);
            assert_eq!(
                renderer.render(rotation.output(&working), &reading, "".as_ref(), 0)[..4],
                [233, 30, 35, 255]
            );

            let mut next = working.clone();
            initial.presets[which].apply(&mut next);
            accept_config_update(&mut working, next, &mut version, 8, &mut rotation, true).unwrap();
            assert_eq!(version.number, 9);
            assert!(version.pending.is_some() && rotation.status().held);
            assert_eq!(rotation.page(), None);
            assert_eq!(working.display.flip, flipped);
            assert_eq!(working.display.color.gamma_pct, 150);
            assert!(bind(&mut source, &rotation, &working, &mut reading));
            assert_eq!(source.test_keys(), ["work"]);
            assert!(reading.local_json.is_empty());
            assert_eq!(
                renderer.render(rotation.output(&working), &reading, "".as_ref(), 0)[..4],
                [14, 82, 199, 255]
            );
            assert!(
                !rotation
                    .observe_foreground(&working, false, || panic!("held foreground cannot query"))
            );
            assert!(!working.to_toml().unwrap().contains("manual_preset"));
        }
    }

    #[test]
    fn foreground_music_uses_the_projected_layout_without_restarting_sampling() {
        use vk_core::{
            app_pages::AppPageRule,
            config::{Card, Preset},
        };

        let mut cfg = Config::default();
        let mut app_layout = cfg.clone();
        app_layout.cards = vec![Card::metric(Metric::Music)];
        cfg.presets = vec![Preset::capture("Music scene".into(), &app_layout)];
        cfg.app_pages.enabled = true;
        cfg.app_pages.rules = vec![AppPageRule {
            executable: "Player.exe".into(),
            page: "Music scene".into(),
        }];
        let mut rotation = Rotation::with_app_source(true);
        rotation.configure(&cfg);
        let mut sampling = SamplingPlan::new(&cfg);
        let at = sampling.waiting_since;
        let mut demo = Basic::new(true);
        let mut reading = demo.sample_for(&cfg.sensor, false, at);
        let epoch = sampling.epoch;
        let due = at + cfg.sensor.sample_interval();
        let mut sensor_due = due;
        assert!(rotation.observe_foreground(&cfg, false, || Some("PLAYER.EXE".into())));
        let output_cfg = rotation.output(&cfg);
        let wanted = output_needs_media(&cfg, &rotation, false);
        assert!(wanted);
        update_local_media(&mut reading, true, wanted);
        assert!(reading.music.is_some());
        assert!(
            !sampling.music,
            "app page can display media but cannot enable controls"
        );
        assert!(!sampling.sync_and_reschedule(&cfg, &mut reading, &mut sensor_due, at));
        assert_eq!(sensor_due, due);
        assert_eq!(sampling.epoch, epoch);
        assert_eq!(output_cfg.sensor, cfg.sensor);
        assert!(!output_needs_media(&cfg, &rotation, true));
        assert!(rotation.observe_foreground(&cfg, false, || Some("Other.exe".into())));
        assert!(!output_needs_media(&cfg, &rotation, false));
    }

    #[test]
    fn demo_text_card_refreshes_on_sample_and_clears_expired_values() {
        use vk_core::config::Card;

        let cfg = Config {
            cards: vec![Card::metric(Metric::Text)],
            ..Config::default()
        };
        let mut plan = SamplingPlan::new(&cfg);
        let mut demo = Basic::new(true);
        let mut live = Reading::default();
        let mut renderer = Renderer::new();
        let mut frame = |r: &Reading| {
            renderer
                .render(&cfg, r, std::path::Path::new(""), 0)
                .to_vec()
        };
        let empty = frame(&live);
        let start = plan.waiting_since;
        let mut previous = empty.clone();
        for n in 0..2 {
            let now = start + cfg.sensor.sample_interval() * n;
            let sample = demo.sample_for(&cfg.sensor, plan.music, now);
            assert!(plan.apply(plan.epoch, sample, &mut live, &cfg, now, now));
            let pixels = frame(&live);
            assert_ne!(pixels, previous);
            assert_eq!(pixels, frame(&live.for_status()));
            previous = pixels;
        }
        assert!(plan.expire(
            start + cfg.sensor.sample_interval() + plan.timeout(),
            &mut live
        ));
        assert_eq!(frame(&live), empty);
    }

    #[test]
    fn configured_text_sum_reuses_sample_and_frame_deadlines() {
        use vk_core::config::{Card, TextSum};

        let mut cfg = Config {
            cards: vec![Card {
                text_template: "#{sum}".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        cfg.background.effect = Effect::Off;
        let mut plan = SamplingPlan::new(&cfg);
        let mut current = Reading::default();
        let start = plan.waiting_since;
        let epoch = plan.epoch;
        let tick = cfg.sensor.sample_interval();
        let mut due = start + tick;
        cfg.cards[0].text_sum = Some(TextSum::NetworkTraffic);
        assert!(!plan.sync_and_reschedule(&cfg, &mut current, &mut due, start));
        assert_eq!(plan.epoch, epoch);
        assert_eq!(due, start + tick);
        let mut cadence = FrameCadence::new(start, cfg.display.fps);
        for (step, up, down, expected) in [
            (0, Some(1024), Some(1024), true),
            (1, Some(2048), Some(0), false),
            (2, None, Some(0), true),
            (3, Some(0), Some(0), true),
            (4, Some(0), Some(0), false),
        ] {
            let at = start + tick * (step + 1);
            let next = Reading {
                up,
                down,
                ..Reading::default()
            };
            let changed = plan.apply(epoch, next, &mut current, &cfg, at, at);
            let motion = FrameMotion::current(&cfg, &current, false, false, false, || false);
            assert!(!motion.active());
            assert_eq!(changed, expected);
            assert_eq!(
                cadence.frame(at, motion.fps(&cfg), changed, false),
                expected.then_some(true)
            );
        }
    }

    #[test]
    fn combined_clock_date_and_music_progress_survive_sensor_reconfiguration() {
        use vk_core::{
            config::{Card, SensorSource},
            monitor::{ClockDate, MusicProgress},
        };

        let mut cfg = Config {
            cards: vec![Card::metric(Metric::Music), Card::metric(Metric::Clock)],
            ..Config::default()
        };
        let mut plan = SamplingPlan::new(&cfg);
        let clock = Some((23, 59, 59));
        let date = ClockDate::new(2026, 12, 27, 0);
        assert!(date.is_some());
        let progress = Some(MusicProgress {
            position_ms: 25_000,
            duration_ms: 200_000,
        });
        let mut reading = Reading {
            clock,
            clock_date: date,
            music: Some(Default::default()),
            music_progress: progress,
            ..Reading::default()
        };

        cfg.sensor.source = SensorSource::Basic;
        assert!(plan.sync(&cfg, &mut reading));
        assert_eq!((reading.clock, reading.clock_date), (clock, date));
        assert_eq!(reading.music_progress, progress);

        let overdue = plan.waiting_since + plan.timeout();
        assert!(plan.expire(overdue, &mut reading));
        assert_eq!((reading.clock, reading.clock_date), (clock, date));
        assert_eq!(reading.music_progress, progress);
        let status = reading.for_status();
        assert!(
            status.clock_date.is_none(),
            "the renderer owns the local date"
        );
        assert_eq!(status.music_progress, progress);

        cfg.cards.remove(0);
        assert!(plan.sync(&cfg, &mut reading));
        assert_eq!((reading.clock, reading.clock_date), (clock, date));
        assert!(reading.music.is_none() && reading.music_progress.is_none());
    }

    #[test]
    fn every_network_shape_tracks_both_streams_and_settles_when_constant() {
        use vk_core::config::{Card, InstrumentShape};
        let sample = |up, down| Reading {
            up: Some(up),
            down: Some(down),
            ..Reading::default()
        };
        for shape in InstrumentShape::ALL {
            let cfg = Config {
                cards: vec![Card::instrument(Metric::Network, shape)],
                ..Config::default()
            };
            assert_eq!(cfg.cards[0].style, CardStyle::Classic);
            let mut plan = SamplingPlan::new(&cfg);
            let mut live = Reading::default();
            let t = plan.waiting_since;
            for i in 0..32 {
                let now = t + Duration::from_secs(i);
                plan.apply(plan.epoch, sample(4096, 8192), &mut live, &cfg, now, now);
            }
            assert_eq!(live.network_up_trend, [Some(4096.); 32]);
            assert_eq!(live.trends[3], [Some(8192.); 32]);
            let now = t + Duration::from_secs(32);
            assert!(!plan.apply(plan.epoch, sample(4096, 8192), &mut live, &cfg, now, now));

            // A one-byte change doesn't alter the rounded label. Only the wave can dirty it.
            for (up, down) in [(4097, 8192), (4096, 8193)] {
                let mut changed = live.clone();
                let now = now + Duration::from_secs(1);
                let redraw = plan.apply(plan.epoch, sample(up, down), &mut changed, &cfg, now, now);
                if shape == InstrumentShape::Asymmetric {
                    assert!(redraw);
                }
                assert_eq!(changed.network_up_trend[31], Some(up as f32));
                assert_eq!(changed.trends[3][31], Some(down as f32));
            }
        }
    }

    #[test]
    fn network_gaps_survive_shape_changes_but_not_an_expired_source() {
        use vk_core::config::{Card, InstrumentShape};
        let mut cfg = Config {
            cards: vec![Card::instrument(Metric::Network, InstrumentShape::Dial)],
            ..Config::default()
        };
        let mut plan = SamplingPlan::new(&cfg);
        let mut live = Reading::default();
        let sample = Reading {
            up: Some(120),
            down: Some(0),
            ..Reading::default()
        };
        let t = plan.waiting_since;
        let old = plan.epoch;
        assert!(plan.apply(old, sample.clone(), &mut live, &cfg, t, t));
        cfg.cards[0] = Card::instrument(Metric::Network, InstrumentShape::Asymmetric);
        assert!(!plan.sync(&cfg, &mut live));
        let gap = t + Duration::from_secs(1);
        assert!(plan.apply(old, Reading::default(), &mut live, &cfg, gap, gap));
        let next = gap + Duration::from_secs(1);
        assert!(plan.apply(old, sample.clone(), &mut live, &cfg, next, next));
        assert_eq!(live.network_up_trend, [Some(120.), None, Some(120.)]);
        assert_eq!(live.trends[3], [Some(0.), None, Some(0.)]);

        let end = next + plan.timeout();
        assert!(plan.expire(end, &mut live));
        assert!(live.network_up_trend.is_empty() && live.trends[3].is_empty());
        assert!(!plan.apply(old, sample.clone(), &mut live, &cfg, end, end));
        assert!(plan.apply(plan.epoch, sample.clone(), &mut live, &cfg, end, end));
        assert_eq!(live.network_up_trend, [Some(120.)]);
        assert_eq!(live.trends[3], [Some(0.)]);

        // Legacy cards still collect history only when their trend style requests it.
        cfg.cards[0] = Card::metric(Metric::Network);
        assert!(!plan.apply(plan.epoch, sample.clone(), &mut live, &cfg, end, end));
        assert!(live.network_up_trend.is_empty() && live.trends[3].is_empty());
        cfg.cards[0].style = CardStyle::Trend;
        assert!(plan.apply(plan.epoch, sample, &mut live, &cfg, end, end));
        assert_eq!(live.trends[3], [Some(0.)]);
    }

    #[test]
    fn forced_control_frames_do_not_starve_animation_ticks() {
        let t = Instant::now();
        let mut cadence = FrameCadence::new(t, 3);
        let mut ticks = Vec::new();
        for ms in (0..=1500).step_by(25) {
            let now = t + Duration::from_millis(ms);
            let controls_changed = ms % 150 == 0;
            match cadence.frame(now, 3, true, controls_changed) {
                Some(true) => ticks.push(ms),
                frame => assert_eq!(frame, controls_changed.then_some(false)),
            }
        }
        assert_eq!(ticks, [0, 350, 700, 1050, 1400]);
    }

    #[test]
    fn selecting_a_new_frame_rate_rebases_the_tick_without_catching_up() {
        let t = Instant::now();
        let mut cadence = FrameCadence::new(t, 3);
        let at = |ms| t + Duration::from_millis(ms);
        assert_eq!(cadence.frame(t, 3, true, false), Some(true));
        // An edit picks background effects at 10 FPS before the 3 FPS tick is due.
        assert_eq!(cadence.frame(at(100), 10, true, true), Some(false));
        assert!(!cadence.is_due(at(199)));
        assert_eq!(cadence.frame(at(200), 10, true, false), Some(true));

        // Entering fullscreen/paused/black returns to the display rate.
        assert_eq!(cadence.frame(at(250), 3, false, false), None);
        assert!(!cadence.is_due(at(582)));
        assert!(cadence.is_due(at(583)));
        // An idle tick must not delay the next changed reading.
        assert_eq!(cadence.frame(at(583), 3, false, false), None);
        assert_eq!(cadence.frame(at(600), 3, true, false), Some(true));
        // The next check can be late, but no accumulated frames should be emitted.
        assert_eq!(cadence.frame(at(2000), 3, true, false), Some(true));
        assert_eq!(cadence.frame(at(2000), 3, true, false), None);
        assert!(!cadence.is_due(at(2332)));
        assert!(cadence.is_due(at(2333)));
    }

    #[test]
    fn spinning_fan_uses_display_cadence_without_bypassing_animation_guards() {
        use vk_core::{config::Preset, monitor::FanReading};
        let mut cfg = Config::default();
        Preset::instrument_dashboard().apply(&mut cfg);
        cfg.cards[0].instrument.as_mut().unwrap().animate = true;
        cfg.display.fps = 3;
        cfg.background.effect = Effect::Off;
        cfg.background.effect_fps = 12;
        let mut reading = Reading {
            fans: vec![FanReading {
                id: "board:fan1".into(),
                rpm: Some(1200),
                ..FanReading::default()
            }],
            ..Reading::default()
        };
        let motion = FrameMotion::current(&cfg, &reading, false, false, false, || false);
        assert!(motion.instrument && !motion.background);
        assert_eq!(motion.fps(&cfg), 3);
        for effect in [Effect::Off, Effect::Grid] {
            cfg.background.effect = effect;
            assert!(!FrameMotion::current(&cfg, &reading, false, true, false, || false).active());
            assert!(!FrameMotion::current(&cfg, &reading, false, false, true, || false).active());
            assert!(!FrameMotion::current(&cfg, &reading, false, false, false, || true).active());
        }
        cfg.background.pause_fullscreen = false;
        let resumed = FrameMotion::current(&cfg, &reading, false, false, false, || true);
        assert!(resumed.instrument && resumed.background);
        assert_eq!(resumed.fps(&cfg), 12);

        reading.fans[0].rpm = Some(0);
        let stopped = FrameMotion::current(&cfg, &reading, false, false, false, || false);
        assert!(!stopped.instrument && stopped.background);
        cfg.background.effect = Effect::Off;
        for rpm in [Some(0), None, Some(1200)] {
            reading.fans[0].rpm = rpm;
            let motion = FrameMotion::current(&cfg, &reading, false, false, false, || false);
            assert_eq!(motion.active(), rpm == Some(1200));
        }
    }

    #[test]
    fn spectrum_revoke_follows_a_normal_config_edit_but_previous_run_requests_do_not() {
        use vk_core::ipc::RuntimePermission;

        let mut cfg = Config::default();
        let mut version = Version::new(1);
        let mut rotation = Rotation::with_app_source(false);
        let mut spectrum = crate::output_spectrum::Session::new(true);
        let instance = "current-daemon-run";
        let open_from_rev = version.number;
        assert!(
            spectrum
                .apply_studio_permission(
                    (instance, open_from_rev),
                    (instance, version.number),
                    0,
                    true
                )
                .is_ok()
        );
        let before = spectrum.permission().unwrap();
        let mut next = cfg.clone();
        next.background.solid = Some([20, 24, 30]);
        accept_config_update(
            &mut cfg,
            next,
            &mut version,
            open_from_rev,
            &mut rotation,
            false,
        )
        .unwrap();
        assert_eq!(version.number, 2);
        assert!(
            spectrum
                .apply_studio_permission(
                    (instance, open_from_rev),
                    (instance, version.number),
                    before.generation,
                    true
                )
                .is_err()
        );
        assert!(
            spectrum
                .apply_studio_permission(
                    (instance, open_from_rev),
                    (instance, version.number),
                    before.generation,
                    false
                )
                .is_ok()
        );
        let revoked = RuntimePermission {
            enabled: false,
            generation: 2,
        };
        assert_eq!(spectrum.permission(), Some(revoked));
        assert!(
            spectrum
                .apply_studio_permission(
                    (instance, version.number),
                    (instance, version.number),
                    revoked.generation,
                    true
                )
                .is_ok()
        );
        let fresh = spectrum.permission().unwrap();
        let previous_run = "earlier-daemon-run";
        assert!(
            spectrum
                .apply_studio_permission(
                    (previous_run, open_from_rev),
                    (instance, version.number),
                    before.generation,
                    false
                )
                .is_err()
        );
        assert_eq!(spectrum.permission(), Some(fresh));
    }

    #[test]
    fn spectrum_without_usb_requires_delivery_of_a_published_live_preview() {
        use crate::output_spectrum::has_target;
        use vk_core::ipc::FrameReader;

        let now = Instant::now();
        let mut last = None;
        let mut preview = Response::ok();
        let unavailable = Response::err("mock preview mapping or publication unavailable");
        note_preview_delivery(&mut last, now, 1, 0, &unavailable, true);
        assert!(!has_target(now, last, None));

        let root = std::env::temp_dir();
        let id = random_id().unwrap();
        let mut writer = FrameWriter::create(&root, &id).unwrap();
        preview.frame_id = Some(id.clone());
        note_preview_delivery(&mut last, now, 0, 0, &preview, true);
        assert!(!has_target(now, last, None));

        let pixels = vec![19; RGBA_BYTES];
        writer.publish(&pixels).unwrap();
        let mut copied = vec![0; RGBA_BYTES];
        let reader = FrameReader::open(&root, &id).unwrap();
        assert!(reader.read(0, &mut copied).unwrap().is_some());
        assert_eq!(copied, pixels);
        note_preview_delivery(&mut last, now, 2, 1, &preview, true);
        note_preview_delivery(&mut last, now, 1, 1, &preview, false);
        assert!(!has_target(now, last, None));

        note_preview_delivery(&mut last, now, 1, 1, &preview, true);
        assert!(has_target(now, last, None));
        let later = now + Duration::from_secs(2);
        note_preview_delivery(&mut last, later, 1, 1, &unavailable, true);
        note_preview_delivery(&mut last, later, 1, 1, &preview, false);
        assert_eq!(last, Some(now));
        assert!(!has_target(now + Duration::from_secs(4), last, None));
    }

    #[test]
    fn spectrum_dirty_pixels_use_only_the_existing_frame_and_sensor_deadlines() {
        use vk_core::{
            config::Card,
            spectrum::{Bands, Spectrum, WINDOW},
        };
        let mut cfg = Config {
            cards: vec![Card::metric(Metric::Spectrum)],
            ..Config::default()
        };
        cfg.background.effect = Effect::Off;
        let mut reading = Reading::default();
        let mut sampling = SamplingPlan::new(&cfg);
        let start = sampling.waiting_since;
        let expected = start + cfg.sensor.sample_interval();
        let mut sensor_due = expected;
        let mut renderer = Renderer::new();
        let mut cadence = FrameCadence::new(start, cfg.display.fps);
        let motion = FrameMotion::current(&cfg, &reading, false, false, false, || false);
        assert!(!motion.active());
        assert!(renderer.set_spectrum(Some(Bands::default())));
        assert_eq!(
            cadence.frame(start, motion.fps(&cfg), true, false),
            Some(true)
        );
        let mut fft = Spectrum::new(48_000).unwrap();
        let bands = (0..WINDOW)
            .filter_map(|i| fft.push((std::f32::consts::TAU * 750. * i as f32 / 48_000.).sin()))
            .last()
            .unwrap();
        assert!(renderer.set_spectrum(Some(bands)));
        assert_eq!(
            cadence.frame(
                start + Duration::from_millis(100),
                motion.fps(&cfg),
                true,
                false
            ),
            None
        );
        assert_eq!(
            cadence.frame(expected, motion.fps(&cfg), true, false),
            Some(true)
        );
        assert!(!renderer.set_spectrum(Some(bands)));
        assert!(!sampling.sync_and_reschedule(&cfg, &mut reading, &mut sensor_due, expected));
        assert_eq!(sensor_due, expected);
    }

    #[test]
    fn local_number_stays_independent_of_hardware_epochs_and_fixed_frame_cadence() {
        use vk_core::{config::Card, local_number::Value};
        let mut cfg = Config {
            cards: vec![Card {
                text_template: "#{cli.value}".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        cfg.background.effect = Effect::Off;
        let mut plan = SamplingPlan::new(&cfg);
        let start = plan.waiting_since;
        let mut next_poll = start + cfg.sensor.sample_interval();
        let mut reader = Reading {
            local_json: [("load".into(), "7".into())].into(),
            ..Default::default()
        };
        let mut source = local_number::Source::default();
        assert!(!source.set_enabled(0, true, &mut reader).unwrap());
        assert!(
            source
                .push(1, Value::try_from(5.75).unwrap(), start, &mut reader)
                .unwrap()
        );
        assert!(!plan.sync_and_reschedule(&cfg, &mut reader, &mut next_poll, start));
        assert_eq!(next_poll, start + cfg.sensor.sample_interval());
        let mut cadence = FrameCadence::new(start, cfg.display.fps);
        let motion = FrameMotion::current(&cfg, &reader, false, false, false, || false);
        assert!(!motion.active());
        assert_eq!(
            cadence.frame(start, motion.fps(&cfg), true, false),
            Some(true)
        );
        let at = start + cfg.sensor.sample_interval();
        assert!(!plan.apply(
            plan.epoch,
            Reading {
                cpu_pct: Some(18),
                ..Default::default()
            },
            &mut reader,
            &cfg,
            at,
            at
        ));
        assert_eq!(reader.local_number.map(f64::from), Some(5.75));
        assert_eq!(reader.local_json["load"], "7");
        assert!(plan.expire(at + plan.timeout(), &mut reader));
        assert_eq!(reader.local_number.map(f64::from), Some(5.75));
        assert!(reader.cpu_pct.is_none());
        assert!(plan.status_reading(&reader).local_number.is_none());
        assert!(local_number::visible_on(&cfg));
        cfg.cards[0].visible = false;
        assert!(!local_number::visible_on(&cfg));
        assert_eq!(cadence.frame(at, motion.fps(&cfg), false, false), None);
    }

    #[test]
    fn local_number_pair_keeps_its_own_lifetime_across_sensor_expiry_and_switching() {
        use vk_core::{
            config::{Card, SensorSource},
            local_number::{Pair, Value},
        };
        let mut cfg = Config {
            cards: vec![Card {
                text_template: "#{cli.a} / #{cli.b}".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        let mut plan = SamplingPlan::new(&cfg);
        let start = plan.waiting_since;
        let mut reading = Reading::default();
        let mut input = local_number::Source::default();
        input.set_enabled(0, true, &mut reading).unwrap();
        input.set_pair_enabled(1, true, &mut reading).unwrap();
        let pair = Pair {
            a: Value::try_from(6.).unwrap(),
            b: Value::try_from(0.).unwrap(),
        };
        assert!(input.push_pair(2, pair, start, &mut reading).unwrap());
        assert!(!plan.apply(
            plan.epoch,
            Reading::default(),
            &mut reading,
            &cfg,
            start,
            start
        ));
        assert!(plan.expire(start + plan.timeout(), &mut reading));
        assert_eq!(reading.local_number_pair, Some(pair));
        cfg.sensor.source = SensorSource::Nvml;
        assert!(plan.sync(&cfg, &mut reading));
        assert_eq!(reading.local_number_pair, Some(pair));
        assert!(plan.status_reading(&reading).local_number_pair.is_none());
        assert!(local_number::visible_on(&cfg));
        assert!(input.expire(start + Duration::from_secs(15), &mut reading));
        assert_eq!(reading.local_number_pair, None);
    }

    #[test]
    fn local_json_survives_hardware_epochs_without_rearming_pdh() {
        use vk_core::config::{Card, SensorSource};
        let mut cfg = Config {
            cards: vec![Card {
                text_template: "#{ext.flow}".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        let now = Instant::now();
        let mut plan = SamplingPlan::new(&cfg);
        let mut reading = Reading {
            local_json: [("flow".into(), "0".into())].into(),
            ..Reading::default()
        };
        let mut sensor_due = now + cfg.sensor.sample_interval();
        let original_due = sensor_due;
        assert!(!plan.sync_and_reschedule(&cfg, &mut reading, &mut sensor_due, now));
        assert_eq!(sensor_due, original_due);
        plan.apply(
            plan.epoch,
            Reading {
                cpu_temp: Some(38),
                ..Reading::default()
            },
            &mut reading,
            &cfg,
            now,
            now,
        );
        assert_eq!(reading.local_json["flow"], "0");
        assert!(plan.expire(now + plan.timeout(), &mut reading));
        assert!(reading.cpu_temp.is_none());
        assert_eq!(reading.local_json["flow"], "0");
        cfg.sensor.source = SensorSource::Basic;
        assert!(plan.sync_and_reschedule(&cfg, &mut reading, &mut sensor_due, now));
        assert_eq!(reading.local_json["flow"], "0");
        assert!(plan.status_reading(&reading).local_json.is_empty());
    }

    #[test]
    fn load_warning_requests_only_real_visible_motion_and_respects_output_suppression() {
        use vk_core::config::{Card, LoadWarning};
        let mut cfg = Config {
            cards: vec![Card::metric(Metric::Gpu)],
            ..Config::default()
        };
        cfg.background.effect = Effect::Off;
        cfg.background.pause_fullscreen = true;
        cfg.display.fps = 1;
        let rule = LoadWarning {
            threshold_percent: 0,
            breathe: true,
            ..LoadWarning::default()
        };
        cfg.cards[0].load_warning = Some(rule);
        let idle_gpu = Reading {
            cpu_pct: Some(100),
            gpu_pct: Some(0),
            ..Default::default()
        };
        let motion = FrameMotion::current(&cfg, &idle_gpu, false, false, false, || false);
        assert!(motion.card_warning && !motion.instrument && !motion.background);
        assert_eq!(motion.fps(&cfg), 4);
        for (paused, black, fullscreen) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            assert!(
                !FrameMotion::current(&cfg, &idle_gpu, false, paused, black, || fullscreen)
                    .active()
            );
        }
        cfg.cards[0].visible = false;
        assert!(
            !FrameMotion::current(&cfg, &idle_gpu, false, false, false, || panic!("hidden"))
                .active()
        );
        cfg.cards[0].visible = true;
        let [r, g, b] = rule.high_color;
        cfg.cards[0].border = Some([r, g, b, 255]);
        assert!(
            !FrameMotion::current(&cfg, &idle_gpu, false, false, false, || panic!(
                "identical color"
            ))
            .active()
        );
        cfg.cards[0].border = None;
        let missing = Reading {
            gpu_pct: None,
            ..idle_gpu
        };
        assert!(
            !FrameMotion::current(&cfg, &missing, false, false, false, || panic!("missing"))
                .active()
        );
    }

    #[test]
    fn breathing_alone_requests_frames_only_while_a_visible_enabled_card_is_hot() {
        use vk_core::config::{Card, TemperatureWarning};
        let mut cfg = Config {
            cards: vec![Card::metric(Metric::Gpu)],
            ..Config::default()
        };
        cfg.background.effect = Effect::Off;
        cfg.background.pause_fullscreen = true;
        cfg.display.fps = 1;
        let rule = TemperatureWarning {
            breathe: true,
            ..TemperatureWarning::default()
        };
        let reading = |temp| Reading {
            gpu_temp: temp,
            ..Reading::default()
        };
        let initial = Instant::now();
        let at = |ms| initial + Duration::from_millis(ms);
        let mut cadence = FrameCadence::new(initial, cfg.display.fps);
        let off = |cfg: &Config, temperature, at, cadence: &mut FrameCadence| {
            let motion =
                FrameMotion::current(cfg, &reading(temperature), false, false, false, || {
                    panic!("no motion to suppress")
                });
            assert!(!motion.active());
            assert_eq!(
                cadence.frame(at, motion.fps(cfg), motion.active(), false),
                None
            );
        };
        off(&cfg, Some(96), at(0), &mut cadence);
        cfg.cards[0].temperature_warning = Some(rule);
        off(&cfg, None, at(1000), &mut cadence);
        off(&cfg, Some(84), at(2000), &mut cadence);
        cfg.cards[0].visible = false;
        off(&cfg, Some(96), at(3000), &mut cadence);
        cfg.cards[0].visible = true;
        cfg.cards[0].temperature_warning.as_mut().unwrap().breathe = false;
        off(&cfg, Some(96), at(4000), &mut cadence);
        cfg.cards[0].temperature_warning = Some(rule);
        let hot = reading(Some(96));
        let motion = FrameMotion::current(&cfg, &hot, false, false, false, || false);
        assert!(motion.card_warning && !motion.background && !motion.instrument);
        assert_eq!(motion.fps(&cfg), 4);
        assert_eq!(
            cadence.frame(at(5000), motion.fps(&cfg), motion.active(), false),
            Some(true)
        );
        assert_eq!(
            cadence.frame(at(5249), motion.fps(&cfg), motion.active(), false),
            None
        );
        assert_eq!(
            cadence.frame(at(5250), motion.fps(&cfg), motion.active(), false),
            Some(true)
        );
        let cool = reading(Some(84));
        let quiet = FrameMotion::current(&cfg, &cool, false, false, false, || false);
        let changed = visible_reading_changed(&cfg, &hot, &cool);
        assert!(!quiet.active() && changed);
        assert_eq!(
            cadence.frame(at(5500), quiet.fps(&cfg), changed, false),
            Some(true)
        );
        off(&cfg, cool.gpu_temp, at(6500), &mut cadence);
        assert!(!FrameMotion::current(&cfg, &hot, false, true, false, || false).active());
        assert!(!FrameMotion::current(&cfg, &hot, false, false, true, || false).active());
        assert!(!FrameMotion::current(&cfg, &hot, false, false, false, || true).active());
        cfg.background.effect = Effect::Grid;
        cfg.background.effect_fps = 2;
        let animated = FrameMotion::current(&cfg, &hot, false, false, false, || false);
        assert!(animated.card_warning && animated.background);
        assert_eq!(
            animated.fps(&cfg),
            2,
            "preserve existing background motion rate"
        );
    }

    #[test]
    fn video_uses_the_selected_motion_cadence_and_freezes_with_the_display_clock() {
        let mut cfg = Config::default();
        cfg.background.effect = Effect::Off;
        cfg.background.path = "vk-clip-00000000000000000000000000000000.vkwall".into();
        cfg.background.effect_fps = 11;
        cfg.background.pause_fullscreen = true;
        let motion = |paused, black, fullscreen| {
            FrameMotion::current(&cfg, &Reading::default(), false, paused, black, || {
                fullscreen
            })
        };
        let running = motion(false, false, false);
        assert!(running.background && running.picture_clock(&cfg));
        assert_eq!(running.fps(&cfg), 11);
        let mut clock = ImageTime::default();
        let start = Instant::now();
        assert_eq!(clock.at(start, running.picture_clock(&cfg)), Duration::ZERO);
        for (i, suppressed) in [
            motion(true, false, false),
            motion(false, true, false),
            motion(false, false, true),
        ]
        .into_iter()
        .enumerate()
        {
            assert!(!suppressed.active() && !suppressed.picture_clock(&cfg));
            assert_eq!(
                clock.at(start + Duration::from_secs(i as u64 + 1), false),
                Duration::from_secs(1)
            );
        }
        assert_eq!(
            clock.at(start + Duration::from_secs(7), running.picture_clock(&cfg)),
            Duration::from_secs(1)
        );
        cfg.background.path = "static.png".into();
        let still = FrameMotion::current(&cfg, &Reading::default(), false, false, false, || false);
        assert!(!still.background && !still.picture_clock(&cfg));
    }

    #[test]
    fn gif_uses_display_cadence_without_advancing_during_suppressed_intervals() {
        let mut cfg = Config::default();
        cfg.background.effect = Effect::Off;
        cfg.background.pause_fullscreen = true;
        cfg.display.fps = 4;
        let reading = Reading::default();
        let gif = FrameMotion::current(&cfg, &reading, true, false, false, || false);
        assert!(gif.image && !gif.background && !gif.instrument);
        assert_eq!(gif.fps(&cfg), 4);
        assert!(!FrameMotion::current(&cfg, &reading, true, true, false, || false).image);
        assert!(!FrameMotion::current(&cfg, &reading, true, false, true, || false).image);
        assert!(!FrameMotion::current(&cfg, &reading, true, false, false, || true).image);
        let mut timer = ImageTime::default();
        let start = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(timer.at(start, true), Duration::ZERO);
        assert_eq!(timer.at(start + ms(300), true), ms(300));
        // The next calls can all occur before the next render. A Pause followed
        // by Resume in the same IPC drain has no intermediate motion evaluation.
        timer.stop(start + ms(350));
        timer.stop(start + ms(400)); // repeated Pause or Black is idempotent
        assert_eq!(timer.at(start + ms(650), true), ms(350));
        assert_eq!(timer.at(start + ms(950), true), ms(650));
        timer.stop(start + ms(1000));
        assert_eq!(timer.at(start + ms(1400), false), ms(700));
        assert_eq!(timer.at(start + ms(3400), true), ms(700));
    }

    #[test]
    fn gif_rate_applies_to_remaining_active_delay_and_keeps_pause_black_and_fps() {
        use vk_core::{
            WIDTH,
            config::{Card, CardPlacement, FanRole, Instrument, Metric},
            image_card::ImageCard,
            monitor::FanReading,
        };
        let root = std::env::temp_dir().join(random_id().unwrap());
        std::fs::create_dir(&root).unwrap();
        write_two_color_fixture(&root);
        let mut cfg = Config {
            cards: vec![
                Card {
                    image: Some(ImageCard {
                        path: "two-colors.gif".into(),
                        gif_speed_role: Some(FanRole::Cpu),
                        ..Default::default()
                    }),
                    placement: Some(CardPlacement {
                        x: 50,
                        y: 60,
                        width: 160,
                        height: 100,
                    }),
                    ..Card::metric(Metric::Image)
                },
                Card {
                    visible: false,
                    instrument: Some(Instrument {
                        fan_role: Some(FanRole::Cpu),
                        fan_id: Some("synthetic-role-fan".into()),
                        ..Default::default()
                    }),
                    ..Card::metric(Metric::Fan)
                },
            ],
            ..Default::default()
        };
        cfg.display.fps = 2;
        let fast = Reading {
            fans: vec![FanReading {
                id: "synthetic-role-fan".into(),
                rpm: Some(2200),
                ..Default::default()
            }],
            ..Default::default()
        };
        let missing = Reading::default();
        let ms = Duration::from_millis;
        let start = Instant::now();
        let at = |n| start + ms(n);
        for (paused, black) in [(true, false), (false, true)] {
            let mut renderer = Renderer::new();
            let mut clock = ImageTime::default();
            let mut cadence = FrameCadence::new(start, cfg.display.fps);
            let (due, active) = gif_schedule(&renderer, &cfg, false, true);
            assert!(due.is_none() && active);
            let motion = FrameMotion::current(&cfg, &fast, active, false, false, || false);
            assert_eq!(motion.fps(&cfg), 2);
            let elapsed = clock.at(at(0), motion.image);
            renderer.update_gif_rates(&cfg, &fast, &root, elapsed);
            assert_eq!(
                cadence.frame(at(0), motion.fps(&cfg), false, true),
                Some(true)
            );
            renderer.set_image_time(elapsed, true);
            let first = renderer
                .render_live(&cfg, &fast, &root, 0, 0, None)
                .to_vec();
            assert_eq!(
                first.as_chunks::<4>().0[110 * WIDTH + 130],
                [245, 20, 7, 255]
            );
            assert_eq!(renderer.next_image_frame(), Some(ms(150)));

            // Pause/clear-black occur at the command boundary, not when the next tick arrives.
            clock.stop(at(100));
            let stopped = FrameMotion::current(&cfg, &missing, true, paused, black, || false);
            assert!(!stopped.image);
            assert_eq!(clock.at(at(700), stopped.image), ms(100));
            assert_eq!(renderer.next_image_frame(), Some(ms(150)));
            assert_eq!(
                cadence.frame(at(700), stopped.fps(&cfg), false, false),
                None
            );

            let resumed = FrameMotion::current(&cfg, &missing, true, false, false, || false);
            let elapsed = clock.at(at(850), resumed.image);
            renderer.update_gif_rates(&cfg, &missing, &root, elapsed);
            assert_eq!(elapsed, ms(100));
            assert_eq!(renderer.next_image_frame(), Some(ms(200)));
            assert_eq!(
                cadence.frame(at(850), resumed.fps(&cfg), false, true),
                Some(true)
            );
            renderer.set_image_time(elapsed, true);
            // A resume redraw can retain exactly the same framebuffer identity.
            assert_eq!(
                renderer.render_live(&cfg, &missing, &root, 0, 0, None),
                first
            );
            let elapsed = clock.at(at(950), resumed.image);
            assert_eq!(elapsed, ms(200));
            assert_eq!(cadence.frame(at(950), resumed.fps(&cfg), true, false), None);
            let elapsed = clock.at(at(1350), resumed.image);
            assert_eq!(
                cadence.frame(at(1350), resumed.fps(&cfg), true, false),
                Some(true)
            );
            renderer.set_image_time(elapsed, true);
            let frame = renderer.render_live(&cfg, &missing, &root, 0, 0, None);
            assert_eq!(
                frame.as_chunks::<4>().0[110 * WIDTH + 130],
                [4, 58, 239, 255]
            );
            assert_eq!(renderer.next_image_frame(), None);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    fn write_two_color_fixture(root: &std::path::Path) {
        // A normal GIF with two palette colors and a 300 ms delay per frame.
        std::fs::write(root.join("two-colors.gif"), b"GIF89a\x01\x00\x01\x00\x80\x00\x00\xf5\x14\x07\x04\x3a\xef\x21\xf9\x04\x04\
            \x1e\x00\x00\x00\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x44\x01\x00\x21\xf9\x04\x04\
            \x1e\x00\x00\x00\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x4c\x01\x00\x3b").unwrap();
    }

    #[test]
    fn gif_and_hot_card_share_the_calibrated_live_frame_with_independent_timing() {
        use vk_core::{
            WIDTH,
            config::{Card, CardPlacement, DisplayColor, TemperatureWarning},
            image_card::ImageCard,
            monitor::tiles,
        };
        let root = std::env::temp_dir().join(random_id().unwrap());
        std::fs::create_dir(&root).unwrap();
        write_two_color_fixture(&root);
        let warning = Card {
            border: Some([30, 50, 80, 255]),
            temperature_warning: Some(TemperatureWarning {
                threshold_c: 85,
                high_color: [252, 24, 193],
                breathe: true,
            }),
            ..Card::metric(Metric::Cpu)
        };
        let gif = Card {
            image: Some(ImageCard {
                path: "two-colors.gif".into(),
                ..Default::default()
            }),
            placement: Some(CardPlacement {
                x: 600,
                y: 60,
                width: 160,
                height: 100,
            }),
            ..Card::metric(Metric::Image)
        };
        let mut cfg = Config {
            cards: vec![warning, gif],
            ..Default::default()
        };
        cfg.background.effect = Effect::Off;
        cfg.display.color = DisplayColor {
            contrast_pct: 75,
            gamma_pct: 150,
        };
        cfg.display.fps = 1;
        let hot = Reading {
            cpu_temp: Some(95),
            ..Default::default()
        };
        let motion = FrameMotion::current(&cfg, &hot, true, false, false, || false);
        assert!(motion.card_warning && motion.image);
        assert_eq!(motion.fps(&cfg), 4);
        let cold = Reading {
            cpu_temp: Some(70),
            ..Default::default()
        };
        let motion = FrameMotion::current(&cfg, &cold, true, false, false, || false);
        assert!(motion.image && !motion.card_warning);
        assert_eq!(
            motion.fps(&cfg),
            1,
            "GIF alone does not request pulse cadence"
        );

        let mut frame = vec![0; RGBA_BYTES];
        let mut renderer = Renderer::new();
        let mut correction = crate::output_color::OutputColor::default();
        let start = Instant::now();
        let tile = tiles(&cfg)[0];
        let edge = tile.y as usize * WIDTH + tile.x as usize + 30;
        let color = 110 * WIDTH + 680;
        let mut get = |ms, renderer: &mut Renderer| {
            let now = Duration::from_millis(ms);
            renderer.set_image_time(now, ms != 0);
            let raw = renderer.render_live(&cfg, &hot, &root, 0, 0, Some(start + now));
            correction.copy_frame(cfg.display.color, 100, raw, &mut frame);
            let pixels = frame.as_chunks::<4>().0;
            (pixels[edge], pixels[color])
        };
        let (cold_edge, red) = get(0, &mut renderer);
        let (rising_edge, unchanged) = get(250, &mut renderer);
        let (warm_edge, blue) = get(500, &mut renderer);
        let (peak_edge, terminal) = get(2000, &mut renderer);
        assert_eq!(red, [228, 82, 71, 255]);
        assert_eq!(
            unchanged, red,
            "a pulse tick cannot advance a GIF before its deadline"
        );
        assert_eq!(blue, [68, 113, 225, 255]);
        assert_eq!(terminal, blue);
        assert_eq!(renderer.next_image_frame(), None);
        assert_ne!(cold_edge, rising_edge);
        assert_ne!(warm_edge, peak_edge, "pulse continues after GIF stops");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rotation_gif_deadline_and_hot_card_follow_the_calibrated_output_page() {
        use vk_core::{
            WIDTH,
            config::{Card, CardPlacement, DisplayColor, Preset, TemperatureWarning},
            image_card::ImageCard,
        };
        let root = std::env::temp_dir().join(random_id().unwrap());
        std::fs::create_dir(&root).unwrap();
        write_two_color_fixture(&root);
        let mut cfg = Config {
            cards: vec![Card::metric(Metric::Text)],
            ..Default::default()
        };
        cfg.background.effect = Effect::Off;
        cfg.display.fps = 1;
        cfg.display.color = DisplayColor {
            contrast_pct: 75,
            gamma_pct: 150,
        };
        cfg.display.night_dimming = NightDimming {
            enabled: true,
            ..NightDimming::default()
        };
        let mut animated = cfg.clone();
        animated.display.color = DisplayColor::default();
        animated.display.night_dimming = NightDimming::default();
        animated.display.flip = true;
        animated.cards = vec![
            Card {
                image: Some(ImageCard {
                    path: "two-colors.gif".into(),
                    ..Default::default()
                }),
                placement: Some(CardPlacement {
                    x: 600,
                    y: 60,
                    width: 160,
                    height: 100,
                }),
                ..Card::metric(Metric::Image)
            },
            Card {
                temperature_warning: Some(TemperatureWarning {
                    breathe: true,
                    ..TemperatureWarning::default()
                }),
                ..Card::metric(Metric::Cpu)
            },
        ];
        cfg.presets = vec![
            Preset::capture("Motion".into(), &animated),
            Preset::capture("Static".into(), &cfg),
        ];
        cfg.page_rotation.enabled = true;
        cfg.page_rotation.interval_secs = 5;
        cfg.page_rotation.pages = vec!["Motion".into(), "Static".into()];
        let mut rotation = Rotation::default();
        rotation.configure(&cfg);
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let dimming = cfg.display.night_dimming;
        let mut night = NightSchedule::default();
        let local = |s| checked_local_clock(22, 0, s, 0, None);
        assert!(night.refresh(dimming, local(0), at(0)));
        assert!(!rotation.advance(&cfg, at(0), false));
        assert!(rotation.advance(&cfg, at(5), false));
        let reading = Reading {
            cpu_temp: Some(95),
            ..Default::default()
        };
        let mut renderer = Renderer::new();
        let mut output_color = crate::output_color::OutputColor::default();
        let mut frame = vec![0; RGBA_BYTES];
        let output = rotation.output(&cfg);
        assert_eq!(output.display, cfg.display);
        let (deadline, gif) = gif_schedule(&renderer, output, true, true);
        assert_eq!(deadline, None);
        let motion = FrameMotion::current(output, &reading, gif, false, false, || false);
        assert!(motion.image && motion.card_warning);
        assert_eq!(motion.fps(output), 4);
        renderer.set_image_time(Duration::ZERO, false);
        let raw = renderer.render_live(output, &reading, &root, 0, 0, Some(at(5)));
        assert!(!night.refresh(dimming, local(5), at(5)));
        output_color.copy_frame(cfg.display.color, night.brightness_pct, raw, &mut frame);
        assert_eq!(
            frame.as_chunks::<4>().0[110 * WIDTH + 680],
            [114, 41, 36, 255]
        );
        let deadline = Duration::from_millis(300);
        assert_eq!(
            gif_schedule(&renderer, output, false, false),
            (Some(deadline), true)
        );

        assert!(rotation.advance(&cfg, at(10), false));
        let output = rotation.output(&cfg);
        assert_eq!(rotation.page(), Some("Static"));
        assert!(!night.refresh(dimming, local(10), at(10)));
        assert_eq!(night.brightness_pct, 50);
        assert_eq!(output.display.night_dimming, dimming);
        // When the static page takes ownership, the old GIF may still be
        // cached, but its deadline and the old pulse cannot request a frame.
        assert_eq!(renderer.next_image_frame(), Some(deadline));
        let (next, gif) = gif_schedule(&renderer, output, true, true);
        assert_eq!(next, None);
        let motion = FrameMotion::current(output, &reading, gif, false, false, || false);
        assert!(!motion.active());
        assert_eq!(motion.fps(output), 1);
        renderer.hold_card_warning_breathing();
        renderer.render_live(output, &reading, &root, 0, 0, None);
        assert_eq!(renderer.next_image_frame(), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn static_wallpaper_probe_recovers_a_replaced_file_and_its_frame() {
        let root = std::env::temp_dir().join(random_id().unwrap());
        std::fs::create_dir(&root).unwrap();
        let path = root.join("backdrop.png");
        let mut cfg = Config::default();
        let mut renderer = Renderer::new();
        let reading = Reading::default();
        assert!(!refresh_wallpaper(&cfg, &mut renderer));
        cfg.background.path = "backdrop.png".into();
        cfg.background.effect = Effect::Off;
        cfg.display.dirty_check = true;
        let save = |rgb| {
            image::RgbImage::from_pixel(2, 2, image::Rgb(rgb))
                .save(&path)
                .unwrap()
        };
        save([255, 0, 0]);
        let red = renderer.render(&cfg, &reading, &root, 0).to_vec();
        std::fs::write(&path, b"not a wallpaper").unwrap();
        assert!(refresh_wallpaper(&cfg, &mut renderer));
        assert_ne!(red, renderer.render(&cfg, &reading, &root, 0));
        assert!(renderer.wallpaper_warning.is_some());
        save([0, 255, 0]);
        assert!(refresh_wallpaper(&cfg, &mut renderer));
        let green = renderer.render(&cfg, &reading, &root, 0).to_vec();
        assert!(renderer.wallpaper_warning.is_none());
        assert_ne!(red, green);
        save([255, 0, 0]);
        assert!(refresh_wallpaper(&cfg, &mut renderer));
        assert_eq!(red, renderer.render(&cfg, &reading, &root, 0));
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn media_actions_require_current_real_daemon_and_music_card() {
        use vk_core::ipc::MediaAction::{Next, Previous, TogglePlayPause};
        let normal = Options::default();
        for action in [Previous, TogglePlayPause, Next] {
            assert_eq!(
                media_request("new", "new", &normal, true, action, |received| {
                    assert_eq!(action, received);
                    Ok(())
                }),
                Ok(())
            );
            assert!(
                media_request("new", "old", &normal, true, action, |_| unreachable!()).is_err()
            );
            assert!(
                media_request("new", "new", &normal, false, action, |_| unreachable!()).is_err()
            );
            let demo = Options {
                demo: true,
                ..Options::default()
            };
            let boot = Options {
                boot_profile: true,
                ..Options::default()
            };
            for mode in [&demo, &boot] {
                assert!(
                    media_request("new", "new", mode, true, action, |_| unreachable!()).is_err()
                );
            }
            assert_eq!(
                media_request("new", "new", &normal, true, action, |_| Err(
                    "媒体会话已改变"
                )),
                Err("媒体会话已改变")
            );
        }
    }

    #[test]
    fn static_refreshes_are_transfers_not_new_frames() {
        assert_eq!(frame_rates(0, 3, Duration::from_secs(3)), (0., 1.));
        assert_eq!(frame_rates(3, 6, Duration::from_millis(1500)), (2., 4.));
        assert_eq!(frame_rates(5, 0, Duration::from_secs(1)), (5., 0.));
    }

    #[test]
    fn cpu_gpu_max_temp_uses_calibrated_display_values_then_expires_with_the_sample() {
        use vk_core::{
            calibration::{Channel, Linear},
            config::{Card, Metric},
            monitor::template::expand_card,
        };
        let mut cfg = Config {
            cards: vec![Card {
                text_template: "最高温 #{cpu_gpu_max_temp} °C".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        cfg.sensor.calibration.insert(
            Channel::CpuTemp,
            Linear::from_coefficients(1., -20.).unwrap(),
        );
        cfg.sensor.calibration.insert(
            Channel::GpuTemp,
            Linear::from_coefficients(1., 12.).unwrap(),
        );
        let mut plan = SamplingPlan::new(&cfg);
        let begin = plan.waiting_since;
        let mut shown = Reading::default();
        let sample = Reading {
            cpu_temp: Some(76),
            gpu_temp: Some(60),
            ..Reading::default()
        };
        let txt = |r: &Reading| expand_card(&cfg.cards[0], r);
        assert!(plan.apply(plan.epoch, sample.clone(), &mut shown, &cfg, begin, begin));
        // Calibrated GPU becomes the higher display value, despite lower raw value.
        assert_eq!((shown.cpu_temp, shown.gpu_temp), (Some(56), Some(72)));
        assert_eq!(txt(&shown), "最高温 72 °C");
        assert_eq!(txt(&plan.status_reading(&shown)), "最高温 72 °C");
        let expired = begin + plan.timeout();
        assert!(plan.expire(expired, &mut shown));
        assert_eq!(txt(&shown), "最高温 -- °C");
        assert!(!plan.apply(plan.epoch, sample, &mut shown, &cfg, begin, expired));
        assert_eq!(txt(&shown), "最高温 -- °C");
        assert!(plan.stale);
        assert_eq!((shown.cpu_temp, shown.gpu_temp), (None, None));
        let recovered = Reading {
            cpu_temp: Some(80),
            ..Reading::default()
        };
        plan.apply(plan.epoch, recovered, &mut shown, &cfg, expired, expired);
        assert!(!plan.stale);
        assert_eq!(shown.cpu_temp, Some(60));
        assert_eq!(txt(&shown), "最高温 -- °C");
    }

    #[test]
    fn stale_values_are_cleared_once_then_fresh_data_recovers() {
        let mut cfg = Config::default();
        cfg.sensor.interval_ms = 1000;
        let mut plan = SamplingPlan::new(&cfg);
        let t = plan.waiting_since;
        let date = ClockDate::new(2026, 12, 31, 4);
        let mut current = Reading {
            clock: Some((8, 30, 0)),
            clock_date: date,
            ..Default::default()
        };
        let mut data = Reading {
            cpu_pct: Some(90),
            disk_read_bps: Some(800.5),
            disk_write_bps: Some(0.),
            ..Default::default()
        };
        data.raw("source", "group", "name", 90, "%");
        let old = plan.epoch;
        plan.apply(old, data.clone(), &mut current, &cfg, t, t);
        current.trends[0].push_back(Some(90.));
        assert!(!plan.expire(t + Duration::from_millis(4999), &mut current));
        let end = t + Duration::from_secs(5);
        assert!(plan.expire(end, &mut current));
        assert!(plan.stale && current.cpu_pct.is_none());
        assert_eq!(
            (current.disk_read_bps, current.disk_write_bps),
            (None, None)
        );
        assert!(current.sensor_rows.is_empty() && current.trends[0].is_empty());
        assert_eq!(
            (current.clock, current.clock_date),
            (Some((8, 30, 0)), date)
        );
        assert!(!plan.expire(end, &mut current));
        assert!(!plan.apply(old, data.clone(), &mut current, &cfg, end, end));
        assert!(!plan.apply(plan.epoch, data.clone(), &mut current, &cfg, t, end));
        assert!(plan.stale);
        plan.apply(plan.epoch, data, &mut current, &cfg, end, end);
        assert!(!plan.stale);
        assert_eq!(current.cpu_pct, Some(90));
        assert_eq!(
            (current.disk_read_bps, current.disk_write_bps),
            (Some(800.5), Some(0.))
        );
        assert_eq!(current.sensor_rows.len(), 1);
        assert_eq!(
            (current.clock, current.clock_date),
            (Some((8, 30, 0)), date)
        );
        cfg.sensor.interval_ms = 5000;
        plan.sync(&cfg, &mut current);
        assert_eq!(plan.last_sample, None);
        assert_eq!(
            (current.clock, current.clock_date),
            (Some((8, 30, 0)), date)
        );
        assert_eq!(plan.timeout(), Duration::from_secs(15));
        assert!(plan.expire(plan.waiting_since + plan.timeout(), &mut current));
    }

    #[test]
    fn ram_image_swap_falls_back_when_the_existing_sampling_plan_expires() {
        use vk_core::{
            config::{Card, Metric},
            image_card::{ImageCard, TemperatureSwap},
        };
        let cfg = Config {
            cards: vec![Card {
                image: Some(ImageCard {
                    path: "main.png".into(),
                    temperature_swap: Some(TemperatureSwap {
                        ram_threshold_percent: Some(75),
                        alternate_path: "alternate.png".into(),
                        ..TemperatureSwap::default()
                    }),
                    ..ImageCard::default()
                }),
                ..Card::metric(Metric::Image)
            }],
            ..Config::default()
        };
        let mut plan = SamplingPlan::new(&cfg);
        let mut live = Reading::default();
        let fresh = plan.waiting_since;
        let hi = Reading {
            ram_used: Some(768),
            ram_total: Some(1024),
            ..Reading::default()
        };
        assert!(plan.apply(plan.epoch, hi.clone(), &mut live, &cfg, fresh, fresh));
        let before = plan.status_reading(&live);
        let deadline = fresh + plan.timeout();
        assert!(!plan.expire(deadline - Duration::from_millis(1), &mut live));
        assert!(!visible_reading_changed(&cfg, &before, &live));
        assert!(plan.expire(deadline, &mut live));
        assert_eq!((live.ram_used, live.ram_total), (None, None));
        assert!(visible_reading_changed(&cfg, &before, &live));
        assert!(!plan.apply(plan.epoch, hi.clone(), &mut live, &cfg, fresh, deadline));
        assert!(plan.apply(plan.epoch, hi, &mut live, &cfg, deadline, deadline));
    }

    #[test]
    fn clock_refresh_rolls_time_and_date_together_even_without_another_sensor_sample() {
        let mut reading = Reading::default();
        for (before, after) in [
            (
                ClockDate::new(2026, 11, 29, 0),
                ClockDate::new(2026, 11, 30, 1),
            ),
            (
                ClockDate::new(2024, 2, 28, 3),
                ClockDate::new(2024, 2, 29, 4),
            ),
            (
                ClockDate::new(2024, 2, 29, 4),
                ClockDate::new(2024, 3, 1, 5),
            ),
            (
                ClockDate::new(2026, 12, 31, 4),
                ClockDate::new(2027, 1, 1, 5),
            ),
        ] {
            assert!(update_clock(&mut reading, Some(((23, 59, 59), before))));
            assert_eq!(
                (reading.clock, reading.clock_date),
                (Some((23, 59, 59)), before)
            );
            assert!(update_clock(&mut reading, Some(((0, 0, 0), after))));
            assert_eq!(
                (reading.clock, reading.clock_date),
                (Some((0, 0, 0)), after)
            );
            assert!(!update_clock(&mut reading, Some(((0, 0, 0), after))));
            assert!(update_clock(&mut reading, Some(((0, 0, 0), None))));
            assert_eq!((reading.clock, reading.clock_date), (Some((0, 0, 0)), None));
        }
        assert!(update_clock(&mut reading, None));
        assert_eq!((reading.clock, reading.clock_date), (None, None));
    }

    #[test]
    fn night_schedule_reuses_ticks_and_redraws_once_at_a_local_minute_boundary() {
        let config = NightDimming {
            enabled: true,
            ..NightDimming::default()
        };
        let t = Instant::now();
        let mut cadence = FrameCadence::new(t, 1);
        let mut night = NightSchedule::default();
        let sample = |h, m, s, ms| checked_local_clock(h, m, s, ms, None);
        let just_before = sample(21, 59, 59, 900);
        let start = t + Duration::from_millis(100);
        let day = t + Duration::from_secs(9 * 60 * 60);
        assert!(!night.wants_sample(NightDimming::default(), t, true));
        assert!(night.wants_sample(config, t, false));
        assert!(!night.refresh(config, just_before, t));
        assert_eq!(night.minute_due, Some(start));
        assert_eq!(cadence.frame(t, 1, true, false), Some(true));
        assert!(!night.wants_sample(config, start - Duration::from_millis(1), false));
        assert!(night.wants_sample(config, start, false));
        let changed = night.refresh(config, sample(22, 0, 0, 0), start);
        assert!(changed);
        assert_eq!(night.brightness_pct, 50);
        assert_eq!(cadence.frame(start, 1, false, changed), Some(false));
        assert_eq!(cadence.due, t + Duration::from_secs(1));

        let later = start + Duration::from_secs(1);
        assert!(!night.wants_sample(config, later, false));
        assert!(night.wants_sample(config, later, true));
        assert!(!night.refresh(config, sample(22, 0, 1, 0), later));
        assert_eq!(cadence.frame(later, 1, false, false), None);
        assert!(!night.refresh(config, sample(0, 0, 0, 0), later));
        assert!(night.refresh(config, sample(7, 0, 0, 0), day));
        assert_eq!(night.brightness_pct, 100);
        assert!(night.refresh(config, sample(22, 0, 0, 0), day));
        assert!(night.refresh(NightDimming::default(), None, day));
        assert_eq!(night.brightness_pct, 100);
        assert_eq!(night.minute_due, None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn night_schedule_uses_iana_spring_gaps_and_fall_repeated_minutes() {
        // TZ belongs to the child process: changing it here would race other tests.
        const CHILD: &str = "VK_TEST_NIGHT_DIMMING_DST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "service::tests::night_schedule_uses_iana_spring_gaps_and_fall_repeated_minutes"])
                .env("TZ", "America/New_York")
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                result.status.success()
                    && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
                "{}{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }

        let lookup = |timestamp| local_clock_at(Duration::from_secs(timestamp)).unwrap();
        let mut schedule = NightSchedule::default();
        let spring = NightDimming {
            enabled: true,
            start_hour: 2,
            start_minute: 15,
            end_hour: 3,
            end_minute: 30,
            ..NightDimming::default()
        };
        let now = Instant::now();
        let before = lookup(1_772_953_199); // 2026-03-08 06:59:59 UTC.
        let after = lookup(1_772_953_200);
        assert_eq!(before.clock.0, (1, 59, 59));
        assert_eq!(after.clock.0, (3, 0, 0));
        assert!(!schedule.refresh(spring, Some(before), now));
        assert!(schedule.refresh(spring, Some(after), now + Duration::from_secs(1)));
        assert_eq!(schedule.brightness_pct, 50);
        let skipped = NightDimming {
            end_hour: 2,
            end_minute: 45,
            ..spring
        };
        assert!(schedule.refresh(skipped, Some(after), now + Duration::from_secs(1)));
        assert_eq!(schedule.brightness_pct, 100);

        let fall = NightDimming {
            start_hour: 1,
            start_minute: 30,
            end_hour: 1,
            end_minute: 45,
            ..spring
        };
        for (utc, expected_time, level, changed) in [
            (1_793_511_000, (1, 30, 0), 50, true),
            (1_793_511_900, (1, 45, 0), 100, true),
            (1_793_512_800, (1, 0, 0), 100, false),
            (1_793_514_600, (1, 30, 0), 50, true),
            (1_793_515_500, (1, 45, 0), 100, true),
        ] {
            assert_eq!(lookup(utc).clock.0, expected_time);
            assert_eq!(
                schedule.refresh(
                    fall,
                    Some(lookup(utc)),
                    now + Duration::from_secs(utc - 1_793_511_000)
                ),
                changed
            );
            assert_eq!(schedule.brightness_pct, level);
        }
    }

    #[test]
    fn failed_save_keeps_changes_and_blocks_quit_until_persisted() {
        use std::fs;
        let dir = std::env::temp_dir().join(random_id().unwrap());
        fs::create_dir(&dir).unwrap();
        let path = dir.join("config.toml");
        // A directory cannot be atomically replaced by a file, even as root.
        fs::create_dir(&path).unwrap();
        let quit = AtomicBool::new(false);
        let mut cfg = Config::default();
        cfg.display.flip = true;
        let mut version = Version::new(1);
        version.accept(1).unwrap();
        let due = version.pending.as_ref().unwrap().due;
        version.autosave(&cfg, &path, due);
        let retry = version.pending.as_ref().unwrap();
        assert!(retry.error.as_deref().unwrap().contains("保存失败"));
        assert!(retry.due > due);
        assert_eq!(retry.retry_after, Duration::from_secs(2));
        let retry_due = retry.due;
        // More edits during an outage keep the scheduled retry and save the
        // latest revision, not a snapshot of the first failed write.
        version.accept(2).unwrap();
        cfg.display.dirty_check = !cfg.display.dirty_check;
        assert_eq!(version.pending.as_ref().unwrap().due, retry_due);
        assert!(version.request_quit(&cfg, &path, &quit).is_err());
        assert!(!quit.load(Ordering::Relaxed));

        fs::remove_dir(&path).unwrap();
        let due = version.pending.as_ref().unwrap().due;
        version.autosave(&cfg, &path, due - Duration::from_millis(1));
        assert!(!path.exists());
        version.autosave(&cfg, &path, due);
        assert!(version.pending.is_none());
        assert_eq!(Config::load(&path).unwrap(), cfg);

        // Quit must flush a new edit even if its timer has not fired.
        version.accept(3).unwrap();
        cfg.display.flip = false;
        version.request_quit(&cfg, &path, &quit).unwrap();
        assert!(quit.load(Ordering::Relaxed));
        assert!(version.pending.is_none());
        assert!(!Config::load(&path).unwrap().display.flip);
        fs::remove_file(path).unwrap();
        // Failed writes must not leave temporary files.
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn clean_quit_does_not_write_a_config() {
        let quit = AtomicBool::new(false);
        let path = std::env::temp_dir().join(random_id().unwrap());
        Version::new(1)
            .request_quit(&Config::default(), &path, &quit)
            .unwrap();
        assert!(quit.load(Ordering::Relaxed));
        assert!(!path.exists());
    }

    #[test]
    fn rejects_outdated_edit() {
        let mut v = Version::new(1);
        v.accept(1).unwrap();
        assert!(v.accept(1).is_err());
        assert_eq!(v.number, 2);
        assert!(v.pending.is_some());
    }
}
