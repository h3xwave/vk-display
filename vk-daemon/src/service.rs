use crate::{
    sensors::{Basic, HealthSampler},
    sink::Sink,
};
use interprocess::local_socket::prelude::*;
use std::{
    io,
    path::PathBuf,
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
    config::{Config, Effect, Metric, Sensors, default_path, random_id},
    ipc::{Endpoint, FrameWriter, Request, Response, State},
    monitor::{Reading, Renderer, visible_reading_changed},
};

pub struct Options {
    pub config: Option<PathBuf>,
    pub usb: bool,
    pub demo: bool,
    pub tray: bool,
    pub boot_profile: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            config: None,
            usb: false,
            demo: false,
            tray: true,
            boot_profile: false,
        }
    }
}

#[derive(Debug)]
struct Version {
    number: u64,
    dirty: bool,
}
impl Version {
    fn accept(&mut self, base: u64) -> io::Result<()> {
        if base != self.number {
            return Err(io::Error::other("配置已被其他编辑器修改，请刷新后重试"));
        }
        self.number += 1;
        self.dirty = true;
        Ok(())
    }
}

#[derive(Debug)]
struct SamplingPlan {
    sensors: Sensors,
    music: bool,
    epoch: u64,
}
impl SamplingPlan {
    fn new(cfg: &Config) -> Self {
        Self {
            sensors: cfg.sensor.clone(),
            music: Self::music_card(cfg),
            epoch: 0,
        }
    }
    fn music_card(cfg: &Config) -> bool {
        cfg.cards.iter().any(|c| c.metric == Metric::Music)
    }
    fn sync(&mut self, cfg: &Config, current: &mut Reading) -> bool {
        let music = Self::music_card(cfg);
        if self.sensors == cfg.sensor && self.music == music {
            return false;
        }
        self.epoch = self.epoch.wrapping_add(1);
        if self.sensors != cfg.sensor {
            self.sensors = cfg.sensor.clone();
            // Immediately remove readings from the previous source/adapter.
            *current = Reading {
                music: current.music.take().filter(|_| music),
                media: current.media.clone(),
                hwinfo: "等待新采样".into(),
                ..Reading::default()
            };
        }
        self.music = music;
        if !music {
            current.music = None;
            current.media = "已停用".into();
        }
        true
    }
    fn apply(&self, epoch: u64, next: Reading, current: &mut Reading, cfg: &Config) -> bool {
        if epoch != self.epoch {
            return false;
        }
        let redraw = visible_reading_changed(cfg, current, &next);
        *current = next;
        redraw
    }
}

pub fn run(opts: Options) -> io::Result<()> {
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
    let p = match opts.config {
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
    let mut version = Version {
        number: 1,
        dirty: false,
    };
    let profile_root = p
        .parent()
        .ok_or_else(|| io::Error::other("profile must have a directory"))?;
    let control = if opts.boot_profile {
        None
    } else {
        Some(Endpoint::server(&p)?)
    };
    if opts.boot_profile {
        log_event(profile_root, "protected boot profile started; IPC disabled");
    }
    let instance = random_id()?;
    let mut sink = Sink::new(opts.usb)?;
    let quit = Arc::new(AtomicBool::new(false));
    let flag = quit.clone();
    ctrlc::set_handler(move || flag.store(true, Ordering::Relaxed)).map_err(io::Error::other)?;
    #[cfg(windows)]
    let desktop = crate::desktop::start(opts.tray, p.clone(), opts.usb);
    #[cfg(windows)]
    let mut media = crate::media::Media::default();
    let (tx, rx) = mpsc::sync_channel(1);
    let (read_tx, read_rx) = mpsc::sync_channel(1);
    let _sensor = thread::Builder::new()
        .name("vk-sensors".into())
        .spawn(move || {
            let mut s = Basic::new(opts.demo);
            while let Ok((epoch, mode, music)) = rx.recv() {
                if read_tx
                    .send((epoch, s.sample_for(&mode, music, Instant::now())))
                    .is_err()
                {
                    break;
                }
            }
        })?;
    let mut reading = Reading::default();
    let mut sampling = SamplingPlan::new(&cfg);
    let mut sensor_busy = false;
    #[cfg(windows)]
    let mut media_due = Instant::now();
    let mut renderer = Renderer::new();
    let mut frame = vec![0; RGBA_BYTES];
    let mut previous = vec![0; RGBA_BYTES];
    let mut frame_no = 0;
    let mut updated = true;
    let mut black = false;
    let mut frozen = None::<Vec<u8>>;
    let mut frozen_map = None::<(String, FrameWriter)>;
    let mut frozen_seen = None::<Instant>;
    let mut paused = false;
    let mut save_due: Option<Instant> = None;
    let mut diagnostics = None;
    let mut map: Option<(String, FrameWriter)> = None;
    let mut last_preview: Option<Instant> = None;
    let mut published = 0;
    let mut sensor_due = Instant::now();
    let mut clock_due = Instant::now();
    let mut render_due = Instant::now();
    let mut controls_changed = true;
    let mut animation_no = 0u64;
    let mut health_due = Instant::now();
    let mut health_last = 0u64;
    let mut effective_fps = 0.;
    let (mut ws, mut cpu) = (None, None);
    let mut health_sampler = HealthSampler::default();
    let mut last_device = String::new();
    #[cfg(windows)]
    let mut task_state: Option<bool> = None;
    #[cfg(not(windows))]
    let task_state: Option<bool> = None;
    #[cfg(windows)]
    desktop.presets(cfg.presets.iter().map(|p| p.name.clone()).collect());
    #[cfg(windows)]
    let mut session_ack = None;
    while !quit.load(Ordering::Relaxed) {
        let now = Instant::now();
        #[cfg(windows)]
        while let Ok(event) = desktop.events.try_recv() {
            use crate::desktop::Event;
            match event {
                Event::Quit => quit.store(true, Ordering::Relaxed),
                Event::SessionEnd(ack) => {
                    session_ack = Some(ack);
                    quit.store(true, Ordering::Relaxed);
                    break;
                }

                Event::Wake => {
                    sink.control(|q| q.reconnect = true);
                    updated = true;
                    controls_changed = true;
                }
                Event::Pause => {
                    paused = !paused;
                    frozen = (paused && frame_no != 0).then(|| frame.clone());
                    frozen_map = None;
                    if !paused {
                        black = false;
                    }
                    sink.control(|q| q.pause = paused);
                    controls_changed = true;
                }
                Event::Reconnect => {
                    sink.control(|q| q.reconnect = true);
                    updated = true;
                    controls_changed = true;
                }
                Event::Preset(n) => {
                    if let Some(x) = cfg.presets.get(n) {
                        let mut next = cfg.clone();
                        x.apply(&mut next);
                        match next.to_toml() {
                            Ok(_) => {
                                cfg = next;
                                version.number += 1;
                                version.dirty = true;
                                save_due = Some(now + Duration::from_millis(300));
                                updated = true;
                                controls_changed = true;
                                sensor_due = now;
                            }
                            Err(e) => diagnostics = Some(e.to_string()),
                        }
                    }
                }
            }
        }
        if quit.load(Ordering::Relaxed) {
            break;
        }
        if sampling.sync(&cfg, &mut reading) {
            sensor_due = now;
            #[cfg(windows)]
            {
                media_due = now;
                if !sampling.music {
                    media.request(false);
                }
            }
        }
        if let Ok((epoch, mut v)) = read_rx.try_recv() {
            sensor_busy = false;
            #[cfg(windows)]
            if !opts.demo {
                media.apply(&mut v);
            }
            #[cfg(not(windows))]
            if sampling.music && !opts.demo {
                v.media = "GSMTC 仅在 Windows 可用".into();
            }
            if epoch == sampling.epoch {
                v.clock = reading.clock;
                if cfg
                    .cards
                    .iter()
                    .any(|c| c.style == vk_core::config::CardStyle::Trend)
                {
                    vk_core::monitor::append_trends(&mut v, &mut reading);
                    updated = true;
                }
            }
            updated |= sampling.apply(epoch, v, &mut reading, &cfg);
        }
        if cfg.cards.iter().any(|c| c.metric == Metric::Clock) && now >= clock_due {
            let current = local_clock();
            updated |= reading.clock != current;
            reading.clock = current;
            clock_due = now + Duration::from_millis(200);
        }
        if !sensor_busy && now >= sensor_due {
            sensor_busy = tx
                .try_send((sampling.epoch, sampling.sensors.clone(), sampling.music))
                .is_ok();
            sensor_due = now + Duration::from_millis(u64::from(sampling.sensors.interval_ms));
        }
        #[cfg(windows)]
        if !opts.demo {
            if now >= media_due {
                media.request(sampling.music);
                media_due = now + Duration::from_millis(u64::from(sampling.sensors.interval_ms));
            }
            // The media pump returns true only for changes that can reach the canvas.
            updated |= media.pump(&mut reading);
        }
        if now >= health_due {
            (ws, cpu) = health_sampler.read(now);
            let device = sink.health.lock().unwrap().clone();
            if device.desc != last_device {
                log_event(profile_root, &device.desc);
                last_device = device.desc;
            }
            let count = device.count;
            effective_fps = count.saturating_sub(health_last) as f32;
            health_last = count;
            health_due = now + Duration::from_secs(1);
        }
        if save_due.is_some_and(|when| now >= when) {
            match cfg.save(&p) {
                Ok(()) => {
                    version.dirty = false;
                    diagnostics = None;
                }
                Err(e) => diagnostics = Some(format!("保存失败：{e}")),
            }
            save_due = None;
        }
        let mut animated = cfg.background.effect != Effect::Off;
        if animated && cfg.background.pause_fullscreen {
            #[cfg(windows)]
            {
                animated = !crate::desktop::is_fullscreen();
            }
            #[cfg(not(windows))]
            {
                animated = true;
            }
        }
        let f = if animated {
            cfg.background.effect_fps
        } else {
            cfg.display.fps
        };
        let due = now >= render_due;
        if controls_changed || due && (animated || updated || !cfg.display.dirty_check) {
            if animated {
                animation_no = animation_no.wrapping_add(1);
            }
            let out = if black {
                frame.fill(0);
                for p in frame.chunks_exact_mut(4) {
                    p[3] = 255;
                }
                &frame[..]
            } else {
                frame.copy_from_slice(renderer.render(&cfg, &reading, profile_root, animation_no));
                &frame[..]
            };
            if frame_no == 0 || !cfg.display.dirty_check || out != previous {
                frame_no += 1;
                previous.copy_from_slice(out);
                if !paused || black {
                    sink.latest(out);
                }
            } else if controls_changed && !paused && !black {
                sink.latest(out);
            }
            render_due = now + Duration::from_millis(1000 / u64::from(f));
            updated = false;
            controls_changed = false;
        }
        if last_preview.is_some_and(|t| now.saturating_duration_since(t) > Duration::from_secs(3)) {
            map = None;
            published = 0;
        }
        if let Some((_, m)) = &mut map {
            if frame_no != 0 && published != frame_no {
                match m.publish(&frame) {
                    Ok(_) => published = frame_no,
                    Err(e) => diagnostics = Some(format!("预览失败：{e}")),
                }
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
            match rq {
                Request::State => {}
                Request::SensorPage { offset } => {
                    state = false;
                    response.sensors = Some(vk_core::ipc::SensorPage::from_rows(
                        &reading.sensor_rows,
                        offset,
                    ));
                }

                Request::OutputFrame if paused && !black && frozen.is_some() => {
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
                    }
                }
                Request::Frame | Request::OutputFrame => {
                    state = false;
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
                Request::Probe => {
                    if !opts.usb {
                        #[cfg(windows)]
                        {
                            sink.health.lock().unwrap().doctor = crate::windows_usb::doctor();
                        }
                    } else {
                        sink.control(|q| q.probe = true);
                    }
                    #[cfg(windows)]
                    {
                        task_state = crate::desktop::autostart_status(&p).ok();
                    }
                }
                Request::Update {
                    instance: req,
                    base,
                    config,
                } => {
                    if req != instance {
                        response = Response::err("后台已重启，请先刷新");
                    } else if let Err(e) = config.to_toml().and_then(|_| version.accept(base)) {
                        response = Response::err(e);
                    } else {
                        cfg = *config;
                        if sampling.sync(&cfg, &mut reading) {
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
                        sensor_due = Instant::now();
                        save_due = Some(now + Duration::from_millis(300));
                    }
                    #[cfg(windows)]
                    desktop.presets(cfg.presets.iter().map(|p| p.name.clone()).collect());
                }
                Request::Save => match cfg.save(&p) {
                    Ok(()) => {
                        version.dirty = false;
                        save_due = None;
                        diagnostics = None;
                    }
                    Err(e) => response = Response::err(e),
                },
                Request::Pause => {
                    if !paused {
                        frozen = (frame_no != 0).then(|| frame.clone());
                        frozen_map = None;
                    }
                    paused = true;
                    sink.control(|q| q.pause = true);
                }
                Request::Resume => {
                    paused = false;
                    frozen = None;
                    frozen_map = None;
                    frozen_seen = None;
                    black = false;
                    sink.control(|q| q.pause = false);
                    controls_changed = true;
                }
                Request::Black => {
                    black = true;
                    sink.control(|q| q.black = true);
                    controls_changed = true;
                }
                Request::Reconnect => {
                    sink.control(|q| q.reconnect = true);
                    black = false;
                    controls_changed = true;
                }
                Request::Quit => quit.store(true, Ordering::Relaxed),
                Request::QuitMock { instance: expected } => {
                    if !mock_restart_allowed(opts.usb, &instance, &expected) {
                        response = Response::err("只允许重启当前已确认的模拟后台");
                    } else {
                        let saved = if version.dirty { cfg.save(&p) } else { Ok(()) };
                        match saved {
                            Ok(()) => {
                                version.dirty = false;
                                save_due = None;
                                quit.store(true, Ordering::Relaxed);
                            }
                            Err(e) => response = Response::err(format!("重启前保存失败：{e}")),
                        }
                    }
                }

                Request::Autostart { enable: _enable } => {
                    #[cfg(windows)]
                    match crate::desktop::set_autostart(&p, opts.usb, _enable) {
                        Ok(()) => task_state = Some(_enable),
                        Err(e) => response = Response::err(e),
                    }
                    #[cfg(not(windows))]
                    {
                        response = Response::err("计划任务自启仅在 Windows 可用");
                    }
                }
            }
            if state {
                let health = sink.health.lock().unwrap().clone();
                response.state = Some(State {
                    daemon_version: Some(vk_core::VERSION.to_owned()),
                    daemon_build: vk_core::build_commit().map(str::to_owned),
                    instance: instance.clone(),
                    revision: version.number,
                    persisted: !version.dirty,
                    config: cfg.clone(),
                    reading: reading.clone(),
                    device: health.desc,
                    frame_no,
                    paused,
                    black,
                    demo: opts.demo,
                    mock: !opts.usb,
                    diagnostic: diagnostics
                        .clone()
                        .or_else(|| renderer.wallpaper_warning.clone()),
                    doctor: health.doctor,
                    working_set: ws,
                    cpu,
                    effective_fps,
                    autostart: task_state,
                });
            }
            if let Err(e) = ep.reply(&mut stream, &response) {
                if trace {
                    eprintln!("mock response failed: {e}");
                }
            }
        }
        thread::sleep(Duration::from_millis(if map.is_some() || animated {
            10
        } else {
            25
        }));
    }
    let result = sink.shutdown(cfg.display.clear_on_exit);
    #[cfg(windows)]
    if let Some(ack) = session_ack {
        let _ = ack.try_send(());
    }
    let save = if version.dirty { cfg.save(&p) } else { Ok(()) };
    log_event(profile_root, &format!("daemon stopped: {result:?}"));
    save
}

fn mock_restart_allowed(usb: bool, current: &str, expected: &str) -> bool {
    !usb && current == expected
}

#[cfg(test)]
#[test]
fn restart_cannot_stop_usb_or_a_replaced_instance() {
    assert!(mock_restart_allowed(false, "same", "same"));
    assert!(!mock_restart_allowed(true, "same", "same"));
    assert!(!mock_restart_allowed(false, "new", "old"));
}

fn demo_doctor(mode: vk_core::ipc::DemoDoctor, count: u64) -> crate::sink::Health {
    use vk_core::ipc::{CheckLevel, DemoDoctor};
    let mut h = crate::sink::Health {
        count,
        ..Default::default()
    };
    match mode {
        DemoDoctor::Normal => {}
        DemoDoctor::Conflict => {
            h.desc = "演练：MythCool 冲突".into();
            h.doctor.official = "演练：检测到官方程序（没有实际检测）".into();
            h.doctor.levels.official = CheckLevel::Blocked;
        }
        DemoDoctor::Descriptor => {
            h.desc = "演练：USB 描述符异常".into();
            h.doctor.descriptor = "演练：通用描述符异常，设备身份未确认。".into();
            h.doctor.descriptor_anomaly = true;
            h.doctor.levels.descriptor = CheckLevel::Attention;
        }
        DemoDoctor::Cooldown => {
            h.desc = "演练：处于重连冷却（不执行重连）".into();
            h.doctor.usb = h.desc.clone();
            h.doctor.levels.usb = CheckLevel::Attention;
        }
    }
    h
}

fn local_clock() -> Option<(u8, u8, u8)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};
        let mut t = SYSTEMTIME::default();
        unsafe {
            GetLocalTime(&mut t);
        }
        Some((t.wHour as u8, t.wMinute as u8, t.wSecond as u8))
    }
    #[cfg(target_os = "linux")]
    {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs() as libc::time_t;
        let mut out = std::mem::MaybeUninit::<libc::tm>::uninit();
        let result = unsafe { libc::localtime_r(&secs, out.as_mut_ptr()) };
        if result.is_null() {
            None
        } else {
            let t = unsafe { out.assume_init() };
            Some((t.tm_hour as u8, t.tm_min as u8, t.tm_sec as u8))
        }
    }
}

fn log_event(root: &std::path::Path, msg: &str) {
    use std::io::Write;
    let sec = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let day = sec / 86400;
    let d = root.join("logs");
    if std::fs::create_dir_all(&d).is_err() {
        return;
    }
    if let Ok(entries) = std::fs::read_dir(&d) {
        for e in entries.flatten() {
            let name = e.file_name();
            let n = name
                .to_str()
                .and_then(|s| s.strip_prefix("vk-"))
                .and_then(|s| s.strip_suffix(".log"))
                .and_then(|s| s.parse::<u64>().ok());
            if n.is_some_and(|n| day.saturating_sub(n) > 7)
                && e.file_type().is_ok_and(|t| t.is_file())
            {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(d.join(format!("vk-{day}.log")))
    {
        if f.metadata().is_ok_and(|m| m.len() < 512 * 1024) {
            let msg = msg
                .chars()
                .filter(|c| !c.is_control())
                .take(350)
                .collect::<String>();
            let _ = writeln!(f, "{sec} {msg}");
        }
    }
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
        assert!(!plan.apply(old, data.clone(), &mut live, &cfg));
        assert!(live.gpu_name.is_empty());
        assert!(plan.apply(plan.epoch, data, &mut live, &cfg));
        assert_eq!(live.gpu_pct, Some(55));
        let status_only = Reading {
            hwinfo: "new diagnostic".into(),
            ..live.clone()
        };
        assert!(!plan.apply(plan.epoch, status_only, &mut live, &cfg));
        assert_eq!(live.hwinfo, "new diagnostic");

        cfg.cards = vec![Card::metric(Metric::Music)];
        assert!(plan.sync(&cfg, &mut live));
        live.music = Some(Default::default());
        let media_epoch = plan.epoch;
        cfg.cards = vec![Card::metric(Metric::Gpu)];
        assert!(plan.sync(&cfg, &mut live));
        assert!(live.music.is_none());
        assert!(!plan.apply(
            media_epoch,
            Reading {
                music: Some(Default::default()),
                ..Reading::default()
            },
            &mut live,
            &cfg
        ));
        assert!(live.music.is_none());
    }
    #[test]
    fn rejects_outdated_edit() {
        let mut v = Version {
            number: 1,
            dirty: false,
        };
        v.accept(1).unwrap();
        assert!(v.accept(1).is_err());
        assert_eq!(v.number, 2);
        assert!(v.dirty);
    }
}
