use super::*;
use crate::ui::tests::state;
use vk_core::theme_file::Preferences;

const FAN_ID: &str = "hwinfo:000000000000000d:00000001";
const EPOCH: u64 = 1_700_000_000;

fn reading() -> State {
    let mut s = state("fixture", 1);
    s.sample_age_ms = Some(0);
    s.reading.hwinfo_alert = Some(HwinfoAlertSample {
        epoch_secs: EPOCH,
        age_secs: 0,
        cpu_temp_id: Some((11, 1)),
        gpu_temp_id: Some((12, 1)),
    });
    s.reading.cpu_temp = Some(85);
    s.reading.gpu_temp = Some(92);
    s.reading.fans.push(FanReading {
        id: FAN_ID.into(),
        label: "CPU Fan".into(),
        rpm: Some(0),
        ..Default::default()
    });
    s
}

fn rules(seconds: u16) -> AlertSettings {
    let on = |threshold| AlertRule {
        enabled: true,
        threshold,
        seconds,
    };
    AlertSettings {
        cpu: on(85),
        gpu: on(90),
        fan: on(600),
        fan_id: Some(FAN_ID.into()),
    }
}

#[test]
fn active_temperature_alert_survives_calibration_edits_and_smoothing() {
    use vk_core::{
        calibration::{self, Channel as CalibrationChannel, Linear},
        config::SensorSource,
    };
    let cfg = rules(2);
    let t = Instant::now() - Duration::from_secs(4);
    let mut s = reading();
    s.reading.cpu_watts = Some(47);
    let mut alerts = Alerts::new(&cfg);
    for (epoch, ms) in [(0, 0), (1, 1010), (2, 2020), (3, 3030)] {
        update_epoch(&mut s, epoch, 0);
        alerts.observe(Some(&s), &s, &cfg, at(t, ms));
    }
    assert!(alerts.active(Cpu, &cfg));
    let elapsed = alerts.elapsed(Cpu);
    assert!(elapsed.is_some());
    let mut power = s.clone();
    power.config.sensor.calibration.insert(
        CalibrationChannel::CpuWatts,
        Linear::from_coefficients(2., 0.).unwrap(),
    );
    calibration::apply(&power.config.sensor.calibration, &mut power.reading);
    assert_eq!(power.reading.cpu_watts, Some(94));
    power.reading = power.reading.for_status();
    alerts.observe(Some(&s), &power, &cfg, None);
    assert_eq!(alerts.elapsed(Cpu), elapsed);
    assert!(alerts.active(Cpu, &cfg));

    let mut temp = power.clone();
    temp.reading = s.reading.clone();
    temp.config.sensor.calibration.insert(
        CalibrationChannel::CpuTemp,
        Linear::from_coefficients(1., -20.).unwrap(),
    );
    calibration::apply(&temp.config.sensor.calibration, &mut temp.reading);
    assert_eq!(temp.reading.cpu_temp, Some(65));
    assert_eq!(temp.reading.hwinfo_alert, s.reading.hwinfo_alert);
    temp.reading = temp.reading.for_status();
    alerts.observe(Some(&power), &temp, &cfg, None);
    assert_eq!(alerts.elapsed(Cpu), elapsed);
    assert!(alerts.active(Cpu, &cfg));
    assert!(alerts.active(Gpu, &cfg));

    let mut smoothed = temp.clone();
    smoothed.config.sensor.smooth_display = true;
    smoothed.reading.cpu_temp = Some(51);
    smoothed.reading.gpu_temp = Some(55);
    alerts.observe(Some(&temp), &smoothed, &cfg, None);
    assert_eq!(alerts.elapsed(Cpu), elapsed);
    assert!(alerts.active(Cpu, &cfg));
    assert!(alerts.active(Gpu, &cfg));

    let mut source = smoothed.clone();
    source.config.sensor.source = SensorSource::Basic;
    alerts.observe(Some(&smoothed), &source, &cfg, None);
    assert!(!alerts.active(Cpu, &cfg));
    assert_eq!(alerts.elapsed(Cpu), None);
}

fn at(t: Instant, ms: u64) -> Option<(Instant, Instant)> {
    let point = t + Duration::from_millis(ms);
    Some((point, point))
}

fn update_epoch(s: &mut State, delta: u64, age_secs: u8) {
    let stamp = s.reading.hwinfo_alert.as_mut().unwrap();
    stamp.epoch_secs = EPOCH + delta;
    stamp.age_secs = age_secs;
}

#[test]
fn only_new_samples_count_not_status_polls_redraws_or_acks() {
    let mut s = reading();
    let cfg = rules(2);
    let t = Instant::now();
    let mut a = Alerts::new(&cfg);
    a.observe(None, &s, &cfg, at(t, 0));
    // Same sampling instant, including a response delayed by 200 ms.
    s.sample_age_ms = Some(500);
    a.observe(
        Some(&s),
        &s,
        &cfg,
        Some((t + STATUS_PERIOD, t + Duration::from_millis(700))),
    );
    a.observe(Some(&s), &s, &cfg, None);
    assert_eq!(a.elapsed(Cpu), Some(0));
    s.sample_age_ms = Some(0);
    // A visual edit can induce a legitimate daemon sample sooner than its usual rhythm.
    // Hardware data is constant but provider timestamps advance, so it still counts.
    for (ms, stamp) in [(1010, 1), (1510, 2), (2520, 3)] {
        update_epoch(&mut s, stamp, 0);
        s.revision += 1;
        s.config.display.flip = !s.config.display.flip;
        a.observe(Some(&s), &s, &cfg, at(t, ms));
        assert!(!a.active(Cpu, &cfg));
    }
    update_epoch(&mut s, 4, 0);
    a.observe(Some(&s), &s, &cfg, None);
    assert!(
        Channel::ALL.into_iter().all(|c| {
            !a.active(c, &cfg) && a.source_state(c, &s, &cfg, t) == SourceState::Waiting
        })
    );
    a.observe(Some(&s), &s, &cfg, at(t, 3530));
    assert!(Channel::ALL.into_iter().all(|c| a.active(c, &cfg)));
    // A new receipt below threshold clears even before the next timed poll.
    s.reading.cpu_temp = Some(84);
    s.reading.fans[0].rpm = Some(600);
    a.observe(Some(&s), &s, &cfg, None);
    assert!(!a.active(Cpu, &cfg) && !a.active(Fan, &cfg));
    assert!(a.active(Gpu, &cfg));
}

#[test]
fn one_coherent_snapshot_repolled_for_fifteen_seconds_never_triggers() {
    let mut s = reading();
    let cfg = rules(10);
    let t = Instant::now();
    let mut a = Alerts::new(&cfg);
    for i in 0..=15 {
        update_epoch(&mut s, 0, i as u8);
        assert_eq!(s.sample_age_ms, Some(0));
        a.observe(Some(&s), &s, &cfg, at(t, i * 1010));
        assert!(Channel::ALL.into_iter().all(|c| !a.active(c, &cfg)));
    }
    update_epoch(&mut s, 16, 0);
    a.observe(Some(&s), &s, &cfg, at(t, 16160));
    assert_eq!(a.elapsed(Cpu), Some(0));
    assert_eq!(a.elapsed(Fan), Some(0));

    // Merely not changing temperature or RPM is normal; a new provider epoch
    // with the same numbers supplies real evidence. The producer can run at 2 s
    // while Studio reads every second.
    for i in 17..=28 {
        update_epoch(&mut s, i - i % 2, (i % 2) as u8);
        a.observe(Some(&s), &s, &cfg, at(t, i * 1010));
    }
    assert!(Channel::ALL.into_iter().all(|c| a.active(c, &cfg)));
}

#[test]
fn fixed_deadline_expires_even_if_poll_repeats_the_same_epoch_and_age() {
    let mut s = reading();
    s.reading.cpu_temp = Some(45);
    let cfg = rules(1);
    let t = Instant::now();
    let mut a = Alerts::new(&cfg);
    // Every daemon read returns the same source snapshot. Even the recorded
    // source age is frozen at zero. That must not refresh the actual deadline.
    for i in 0..=9 {
        let now = t + Duration::from_millis(i * 500);
        a.observe(Some(&s), &s, &cfg, Some((now, now)));
        let expected = if i < 6 {
            SourceState::Current
        } else {
            SourceState::Expired
        };
        for c in Channel::ALL {
            assert!(
                a.source_state(c, &s, &cfg, now) == expected,
                "{} at {i}",
                c.label()
            );
            assert!(!a.active(c, &cfg));
        }
        assert!(a.evidence[Cpu as usize].as_ref().unwrap().expires <= t + Duration::from_secs(3));
    }
    update_epoch(&mut s, 5, 0);
    a.observe(Some(&s), &s, &cfg, at(t, 5000));
    assert!(a.source_state(Cpu, &s, &cfg, t + Duration::from_secs(5)) == SourceState::Current);
    assert!(!a.active(Fan, &cfg));
}

#[test]
fn no_trigger_from_delayed_replies_or_skipped_samples() {
    let mut s = reading();
    s.config.sensor.interval_ms = 5000;
    let cfg = rules(1);
    let t = Instant::now();
    let mut a = Alerts::new(&cfg);
    for ms in (0..=5000).step_by(500) {
        s.sample_age_ms = Some(ms);
        update_epoch(&mut s, 0, (ms / 1000) as u8);
        a.observe(Some(&s), &s, &cfg, at(t, ms));
        assert_eq!(a.elapsed(Fan), Some(0));
    }
    s.sample_age_ms = Some(0);
    update_epoch(&mut s, 10, 0);
    a.observe(Some(&s), &s, &cfg, at(t, 10010));
    assert_eq!(a.elapsed(Fan), Some(0));
    update_epoch(&mut s, 15, 0);
    a.observe(Some(&s), &s, &cfg, at(t, 15020));
    assert!(a.active(Fan, &cfg));
    update_epoch(&mut s, 3600, 0);
    a.observe(Some(&s), &s, &cfg, at(t, 3600000));
    assert_eq!(a.elapsed(Fan), Some(0));
    a.observe(Some(&s), &s, &cfg, Some((t, t + Duration::from_secs(2))));
    assert!(a.sample.is_none());
    a.observe(Some(&s), &s, &cfg, at(t, 500));
    a.observe(Some(&s), &s, &cfg, at(t, 50)); // reversed receipt
    assert!(a.sample.is_none());
    // Old statuses left in the queue must not keep a banner alive.
    let past = t - Duration::from_secs(20);
    update_epoch(&mut s, 0, 0);
    a.observe(None, &s, &cfg, at(past, 0));
    update_epoch(&mut s, 5, 0);
    a.observe(Some(&s), &s, &cfg, at(past, 5010));
    a.expire(&egui::Context::default());
    assert!(a.sample.is_none());
}

#[test]
fn source_identity_unknown_freshness_missing_data_and_demo_break_continuity() {
    let s = reading();
    let cfg = rules(1);
    let t = Instant::now();
    let check = |change: fn(&mut State), expected| {
        let mut middle = s.clone();
        let mut next = s.clone();
        update_epoch(&mut middle, 1, 0);
        update_epoch(&mut next, 2, 0);
        change(&mut next);
        let mut a = Alerts::new(&cfg);
        a.observe(None, &s, &cfg, at(t, 0));
        a.observe(Some(&s), &middle, &cfg, at(t, 1010));
        a.observe(Some(&middle), &next, &cfg, at(t, 2020));
        assert_eq!(Channel::ALL.map(|c| a.active(c, &cfg)), expected);
    };
    check(|s| s.instance = "restart".into(), [false; 3]);
    check(
        |s| s.config.sensor.source = SensorSource::Hwinfo,
        [false; 3],
    );
    check(|s| s.sample_age_ms = None, [false; 3]);
    check(|s| s.sample_age_ms = Some(u64::MAX), [false; 3]);
    check(|s| s.sample_stale = true, [false; 3]);
    check(|s| s.demo = true, [false; 3]);
    check(|s| s.reading.hwinfo_alert = None, [false; 3]); // old daemon
    check(
        |s| s.reading.hwinfo_alert.as_mut().unwrap().cpu_temp_id = None,
        [false, true, true],
    );
    check(
        |s| s.reading.hwinfo_alert.as_mut().unwrap().gpu_temp_id = Some((17, 1)),
        [true, false, true],
    );
    check(|s| update_epoch(s, 10, 0), [false; 3]); // producer clock jumped, not Studio's clock
    check(|s| update_epoch(s, 0, 0), [false; 3]);
    check(|s| s.reading.cpu_temp = None, [false, true, true]);
    check(
        |s| {
            s.revision += 1;
            s.config.display.flip = true;
            s.reading.hwinfo = "New diagnostic is not a new source".into();
            s.reading.music = Some(Default::default());
            s.reading.media = "playing".into();
            s.frame_no = 2000;
        },
        [true; 3],
    );
}

#[test]
fn fan_selection_never_follows_an_index_a_duplicate_or_a_missing_rpm() {
    let mut s = reading();
    let cfg = rules(1);
    let mut other = s.reading.fans[0].clone();
    other.id = "hwinfo:000000000000000d:00000002".into();
    other.rpm = Some(1200);
    s.reading.fans.insert(0, other);
    assert_eq!(Fan.value(&s.reading, &cfg), Some(0));
    assert!(!Fan.breached(&s.reading, &AlertSettings::default()));
    let t = Instant::now();
    let mut a = Alerts::new(&cfg);
    a.observe(None, &s, &cfg, at(t, 0));
    s.reading.fans.reverse();
    update_epoch(&mut s, 1, 0);
    a.observe(Some(&s), &s, &cfg, at(t, 1010));
    update_epoch(&mut s, 2, 0);
    a.observe(Some(&s), &s, &cfg, at(t, 2020));
    assert!(a.active(Fan, &cfg));
    s.reading.fans[0].rpm = None;
    update_epoch(&mut s, 3, 0);
    a.observe(Some(&s), &s, &cfg, at(t, 3030));
    assert_eq!(a.elapsed(Fan), None);
    s.reading.fans[0].rpm = Some(0);
    update_epoch(&mut s, 4, 0);
    a.observe(Some(&s), &s, &cfg, at(t, 4040));
    assert_eq!(a.elapsed(Fan), Some(0));
    s.reading.fans[1].id = FAN_ID.into();
    update_epoch(&mut s, 5, 0);
    a.observe(Some(&s), &s, &cfg, at(t, 5050));
    assert_eq!(a.elapsed(Fan), None);
    s.reading.fans.truncate(1);
    s.reading.fans[0].id = "lhm:/board/fan/0".into();
    assert_eq!(Fan.value(&s.reading, &cfg), None);
    let mut lhm = cfg.clone();
    lhm.fan_id = Some(s.reading.fans[0].id.clone());
    assert_eq!(Fan.value(&s.reading, &lhm), Some(0));
    assert!(Fan.probe(&s.reading, &lhm).is_none());
    s.reading.fans[0].id = FAN_ID.into();
    s.reading.fans[0].rpm = Some(100_000);
    assert_eq!(Fan.value(&s.reading, &cfg), None);
}

fn path() -> PathBuf {
    let id = vk_core::config::random_id().unwrap();
    std::env::temp_dir().join(format!("vk-alert-ui-{id}.toml"))
}

#[test]
fn failed_save_preserves_running_rules_and_offline_clears_the_banner() {
    let (tx, _) = mpsc::sync_channel(2);
    let (out, read) = mpsc::sync_channel(2);
    let file = path();
    std::fs::write(&file, b"not a directory").unwrap();
    let mut app = App::new(tx, read, Arc::default(), file.join("fail.toml"), None);
    let mut s = reading();
    let t = Instant::now();
    app.alerts.edit = rules(1);
    app.save_alerts();
    assert!(app.alerts.save_error.is_some());
    assert_eq!(app.preferences.alerts, AlertSettings::default());
    std::fs::remove_file(&file).unwrap();
    app.path = file;
    app.save_alerts();
    assert!(app.alerts.save_error.is_none());
    app.apply_status_at(s.clone(), at(t, 0));
    update_epoch(&mut s, 1, 0);
    app.apply_status_at(s.clone(), at(t, 1010));
    update_epoch(&mut s, 2, 0);
    app.apply_status_at(s, at(t, 2020));
    app.alerts.edit.fan.enabled = false;
    app.save_alerts();
    assert!(app.alerts.active(Cpu, &app.preferences.alerts));
    assert_eq!(app.alerts.elapsed(Fan), None);
    out.send(Output::Offline).ok().unwrap();
    app.poll(&egui::Context::default());
    assert!(!app.online);
    assert!(app.alerts.sample.is_none());
    assert!(app.alerts.reading(None).is_err());
    std::fs::remove_file(Preferences::path(&app.path)).unwrap();
}

fn label(output: &egui::FullOutput, text: &str) -> egui::Pos2 {
    output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == text => {
                let bounds = t.visual_bounding_rect();
                assert!(
                    s.clip_rect.expand(1.).contains_rect(bounds),
                    "{text} clipped: {bounds:?} in {:?}",
                    s.clip_rect
                );
                Some(bounds.center())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing {text}"))
}

#[test]
fn editor_clicks_enable_save_select_a_real_fan_and_open_the_local_banner() {
    for (width, dark) in [(467., true), (1220., false)] {
        let ctx = egui::Context::default();
        let mut defs = FontDefinitions::default();
        if let Some(bytes) = fonts().into_iter().find_map(|p| std::fs::read(p).ok()) {
            defs.font_data
                .insert("alerts-cjk".into(), FontData::from_owned(bytes).into());
            defs.families
                .entry(FontFamily::Proportional)
                .or_default()
                .push("alerts-cjk".into());
        }
        ctx.set_fonts(defs);
        Paint::from(dark, 0).apply(&ctx, dark);
        ctx.style_mut(|style| style.animation_time = 0.);
        let (tx, jobs) = mpsc::sync_channel(12);
        let (out, read) = mpsc::sync_channel(4);
        let mut app = App::new(tx, read, Arc::default(), path(), None);
        app.appearance = if dark {
            Appearance::Dark
        } else {
            Appearance::Light
        };
        app.view = View::Device;
        let mut s = reading();
        out.send(Output::Status {
            requested: Instant::now(),
            state: Box::new(s.clone()),
            stream: 1,
            frame_timing: None,
        })
        .ok()
        .unwrap();
        let draw = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 1200.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let click = |app: &mut App, text: &str| {
            let _ = draw(app, vec![]);
            let pos = label(&draw(app, vec![]), text);
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let _ = draw(
                app,
                vec![egui::Event::PointerMoved(pos), button(true), button(false)],
            );
        };
        click(&mut app, "温度与风扇提醒  ·  已关闭");
        click(&mut app, "CPU 高温");
        click(&mut app, "GPU 高温");
        assert!(app.alerts.edit.cpu.enabled && app.alerts.edit.gpu.enabled);
        assert!(!app.preferences.alerts.cpu.enabled);
        click(&mut app, "选择风扇（不自动切换）");
        click(&mut app, "CPU Fan · 0 RPM");
        click(&mut app, "风扇低转");
        assert!(app.alerts.edit.fan.enabled);
        click(&mut app, "保存提醒");
        assert_eq!(Preferences::load(&app.path).alerts, app.alerts.edit);
        assert_eq!(app.preferences.alerts.fan_id.as_deref(), Some(FAN_ID));
        assert!(!app.path.exists());
        assert_eq!(app.draft, s.config);
        assert!(app.draft_base.is_none());
        assert!(jobs.try_iter().all(|job| matches!(
            job,
            Job::Request(Request::SensorPage { .. }) | Job::WakePreview
        )));
        app.alerts.reset();
        let t = Instant::now() - Duration::from_millis(12120);
        for i in 0..=12 {
            update_epoch(&mut s, i, 0);
            app.apply_status_at(s.clone(), at(t, i * 1010));
        }
        app.view = View::Canvas;
        let scene = draw(&mut app, vec![]);
        for text in ["CPU 高温 85 °C", "GPU 高温 92 °C", "风扇低转 0 RPM"] {
            label(&scene, text);
        }
        click(&mut app, "查看提醒");
        assert_eq!(app.view, View::Device);
        let active_scene = draw(&mut app, vec![]);
        label(&active_scene, "当前 0 RPM  ·  已触发");
        label(&active_scene, "温度与风扇提醒  ·  已启用 3 / 可监测 3");

        // A non-periodic command receipt can bring back the very same probe,
        // above threshold, with the HWiNFO age now too old. No banner may stay.
        let mut expired_ack = s.clone();
        update_epoch(&mut expired_ack, 12, 3);
        out.send(Output::Ack(Box::new(expired_ack))).ok().unwrap();
        let after_ack = draw(&mut app, vec![]);
        label(&after_ack, "上次读数 85 °C  ·  已过期");
        label(&after_ack, "温度与风扇提醒  ·  已启用 3 / 可监测 0");
        assert!(
            !after_ack
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t)
            if t.galley.text() == "查看提醒"))
        );
        assert!(
            Channel::ALL
                .into_iter()
                .all(|c| !app.alerts.active(c, &app.preferences.alerts))
        );
        // A repeat of that exact epoch with an apparently fresh age cannot
        // resurrect its invalidated evidence.
        app.apply_status_at(s.clone(), at(Instant::now(), 0));
        let after_replay = draw(&mut app, vec![]);
        label(&after_replay, "温度与风扇提醒  ·  已启用 3 / 可监测 0");
        label(&after_replay, "上次读数 85 °C  ·  已过期");

        let mut expired = s.clone();
        expired.reading.cpu_temp = Some(45);
        update_epoch(&mut expired, 12, 3);
        app.apply_status_at(expired, at(Instant::now(), 0));
        let expired_scene = draw(&mut app, vec![]);
        label(&expired_scene, "上次读数 45 °C  ·  已过期");
        label(&expired_scene, "温度与风扇提醒  ·  已启用 3 / 可监测 0");
        assert!(!expired_scene.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t)
            if t.galley.text() == "当前 45 °C  ·  未达到提醒条件" || t.galley.text() == "查看提醒")));

        let mut old_backend = s.clone();
        old_backend.reading.hwinfo_alert = None;
        app.apply_status_at(old_backend, Some((Instant::now(), Instant::now())));
        let legacy = draw(&mut app, vec![]);
        label(&legacy, "读数 85 °C  ·  无法验证来源更新，不提醒");
        label(&legacy, "温度与风扇提醒  ·  已启用 3 / 可监测 0");
        click(&mut app, "温度与风扇提醒  ·  已启用 3 / 可监测 0");
        label(
            &draw(&mut app, vec![]),
            "温度与风扇提醒  ·  已启用 3 / 可监测 0",
        );
        click(&mut app, "温度与风扇提醒  ·  已启用 3 / 可监测 0");
        let mut demo = s.clone();
        demo.demo = true;
        app.apply_status(demo);
        let demo_scene = draw(&mut app, vec![]);
        label(&demo_scene, "样例演练不触发提醒，请切换到本机数据。");
        assert!(
            !demo_scene
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "查看提醒"))
        );
        std::fs::remove_file(Preferences::path(&app.path)).unwrap();
    }
}
