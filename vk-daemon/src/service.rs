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
    config::{Config, Effect, Metric, default_path, random_id},
    ipc::{Endpoint, FrameWriter, Request, Response, State},
    monitor::Renderer,
};

pub struct Options {
    pub config: Option<PathBuf>,
    pub usb: bool,
    pub demo: bool,
    pub tray: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            config: None,
            usb: false,
            demo: false,
            tray: true,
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

pub fn run(opts: Options) -> io::Result<()> {
    if opts.usb && opts.demo {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--demo 和 --usb 不能同时用",
        ));
    }
    let p = match opts.config {
        Some(p) => p,
        None => default_path()?,
    };
    let mut cfg = Config::load(&p)?;
    let trace = opts.demo && std::env::var_os("VK_DISPLAY_MOCK_TRACE").is_some();
    let mut version = Version {
        number: 1,
        dirty: false,
    };
    let (ep, listener) = Endpoint::server(&p)?;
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
            while let Ok((mode, music)) = rx.recv() {
                let _ = read_tx.try_send(s.sample_for(&mode, music, Instant::now()));
            }
        })?;
    let mut reading = vk_core::monitor::Reading::default();
    let mut renderer = Renderer::new();
    let mut frame = vec![0; RGBA_BYTES];
    let mut previous = vec![0; RGBA_BYTES];
    let mut frame_no = 0;
    let mut updated = true;
    let mut black = false;
    let mut paused = false;
    let mut save_due: Option<Instant> = None;
    let mut diagnostics = None;
    let mut map: Option<(String, FrameWriter)> = None;
    let mut last_preview: Option<Instant> = None;
    let mut published = 0;
    let mut sensor_due = Instant::now();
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
    while !quit.load(Ordering::Relaxed) {
        let now = Instant::now();
        #[cfg(windows)]
        while let Ok(event) = desktop.events.try_recv() {
            use crate::desktop::Event;
            match event {
                Event::Quit => quit.store(true, Ordering::Relaxed),
                Event::Wake => {
                    sink.control(|q| q.reconnect = true);
                    updated = true;
                    controls_changed = true;
                }
                Event::Pause => {
                    paused = !paused;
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
        if now >= sensor_due {
            let music = cfg.cards.iter().any(|c| c.metric == Metric::Music);
            let _ = tx.try_send((cfg.sensor.clone(), music));
            sensor_due = now + Duration::from_millis(u64::from(cfg.sensor.interval_ms));
            #[cfg(windows)]
            media.request(music && !opts.demo);
        }
        if let Ok(mut v) = read_rx.try_recv() {
            #[cfg(windows)]
            if !opts.demo {
                media.apply(&mut v);
            }
            #[cfg(not(windows))]
            if cfg.cards.iter().any(|c| c.metric == Metric::Music) && !opts.demo {
                v.media = "GSMTC 仅在 Windows 可用".into();
            }
            if reading != v {
                reading = v;
                updated = true;
            }
        }
        #[cfg(windows)]
        if !opts.demo && media.pump(&mut reading) {
            updated = true;
        }
        if now >= health_due {
            (ws, cpu) = health_sampler.read(now);
            let device = sink.health.lock().unwrap().clone();
            if device.desc != last_device {
                log_event(ep.root(), &device.desc);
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
                frame.copy_from_slice(renderer.render(&cfg, &reading, ep.root(), animation_no));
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
        for _ in 0..8 {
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
                Request::Frame => {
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
                    paused = true;
                    sink.control(|q| q.pause = true);
                }
                Request::Resume => {
                    paused = false;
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
                    instance: instance.clone(),
                    revision: version.number,
                    persisted: !version.dirty,
                    config: cfg.clone(),
                    reading: reading.clone(),
                    device: health.desc,
                    frame_no,
                    paused,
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
    let save = if version.dirty { cfg.save(&p) } else { Ok(()) };
    sink.shutdown(cfg.display.clear_on_exit);
    log_event(ep.root(), "daemon stopped");
    save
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
