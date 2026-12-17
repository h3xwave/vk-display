use super::super::{App, Job, Output, View, tests::state};
use super::*;
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    time::Instant,
};
use vk_core::{
    ipc::{Request, SensorPage},
    monitor::NvmlAdapter,
};

const SHARED_FAILED: &str = "HWiNFO 未开启共享内存或不可读取";

fn fresh() -> State {
    let mut s = state("sensors", 1);
    s.sample_age_ms = Some(500);
    s
}

fn windows_hint(state: &State) -> Option<Hint> {
    evaluate(state, &state.config.sensor, true)
}

#[test]
fn typed_hwinfo_conditions_do_not_depend_on_legacy_copy_or_conflate_future_and_expired() {
    let mut s = fresh();
    for old_copy in [SHARED_FAILED, "HWiNFO 读数已过期"] {
        s.reading.hwinfo = old_copy.into();
        assert_eq!(windows_hint(&s), Some(Hint::UnknownCause));
    }
    s.hwinfo_issue = Some(HwinfoIssue::Unknown);
    assert_eq!(windows_hint(&s), Some(Hint::UnknownCause));
    s.reading.hwinfo = "reworded UI summary".into();
    s.hwinfo_issue = Some(HwinfoIssue::MappingUnavailable);
    assert_eq!(windows_hint(&s), Some(Hint::HwinfoSharedMemory));
    assert_eq!(
        evaluate(&s, &s.config.sensor, false),
        Some(Hint::OtherPlatform)
    );
    s.hwinfo_issue = Some(HwinfoIssue::SampleExpired);
    assert_eq!(windows_hint(&s), Some(Hint::HwinfoStale));
    s.hwinfo_issue = Some(HwinfoIssue::TimestampAhead);
    assert_eq!(windows_hint(&s), Some(Hint::HwinfoTimestampAhead));
    assert!(!Hint::HwinfoTimestampAhead.text().contains("过期"));
    s.config.sensor.source = SensorSource::Basic;
    assert_eq!(windows_hint(&s), Some(Hint::BasicSource));
}

#[test]
fn the_actual_guidance_widget_renders_fixed_codes_for_synthetic_windows_readings() {
    let ctx = egui::Context::default();
    let paint = Paint::from(true, 0);
    let mut s = fresh();
    for (issue, lhm, expected) in [
        (
            Some(HwinfoIssue::MappingUnavailable),
            None,
            Hint::HwinfoSharedMemory,
        ),
        (Some(HwinfoIssue::SampleExpired), None, Hint::HwinfoStale),
        (
            Some(HwinfoIssue::TimestampAhead),
            None,
            Hint::HwinfoTimestampAhead,
        ),
        (None, Some(LhmIssue::ConnectFailed), Hint::LhmConnection),
        (None, Some(LhmIssue::ResponseUnusable), Hint::LhmResponse),
        (
            None,
            Some(LhmIssue::NoUsableTemperature),
            Hint::LhmTemperatureMissing,
        ),
        (None, None, Hint::UnknownCause),
    ] {
        s.reading.hwinfo = "irrelevant legacy provider copy".into();
        s.reading.lhm = "unrelated private provider description".into();
        s.config.sensor.lhm_port = if lhm.is_some() { 8085 } else { 0 };
        s.hwinfo_issue = issue;
        s.lhm_issue = lhm;
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_for_platform(ui, paint, &s, &s.config.sensor, true);
            });
        });
        let has = |label: &str| {
            out.shapes.iter().any(|shape|
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label))
        };
        assert!(has(expected.text()));
        assert!(!has("irrelevant legacy provider copy"));
        assert!(!has("unrelated private provider description"));
        if issue != Some(HwinfoIssue::SampleExpired) {
            assert!(!has(Hint::HwinfoStale.text()));
        }
    }
}

#[test]
fn lhm_connection_response_and_no_reading_do_not_prompt_the_same_action() {
    let mut s = fresh();
    s.reading.lhm = "LHM 本机读取失败：测试错误，不应复制到提示中".into();
    s.hwinfo_issue = None;
    s.lhm_issue = Some(LhmIssue::ConnectFailed);
    assert_eq!(windows_hint(&s), Some(Hint::UnknownCause));
    s.config.sensor.lhm_port = 8085;
    s.lhm_issue = None; // The legacy free-text error is not a definite diagnosis.
    assert_eq!(windows_hint(&s), Some(Hint::UnknownCause));
    for (code, hint) in [
        (LhmIssue::ConnectFailed, Hint::LhmConnection),
        (LhmIssue::ResponseUnusable, Hint::LhmResponse),
        (LhmIssue::NoUsableTemperature, Hint::LhmTemperatureMissing),
        (LhmIssue::Unknown, Hint::UnknownCause),
    ] {
        s.lhm_issue = Some(code);
        assert_eq!(windows_hint(&s), Some(hint));
        assert!(!hint.text().contains("测试错误"));
        assert!(!hint.text().contains("8085"));
    }
    let mut draft = s.config.sensor.clone();
    draft.lhm_port += 1;
    assert_eq!(evaluate(&s, &draft, true), Some(Hint::SettingsUnconfirmed));
    s.config.sensor.source = SensorSource::Hwinfo;
    s.lhm_issue = Some(LhmIssue::ConnectFailed);
    assert_eq!(windows_hint(&s), Some(Hint::UnknownCause));
    s.config.sensor.source = SensorSource::Auto;
    s.reading.cpu_temp = Some(0);
    s.reading.gpu_temp = Some(0);
    assert_eq!(windows_hint(&s), None);
}

const NVML_FIRST: &str = "GPU-00112233-4455-6677-8899-AABBCCDDEEFF";
const NVML_SECOND: &str = "GPU-10112233-4455-6677-8899-aabbccddeeff";

fn nvml_card(uuid: &str) -> NvmlAdapter {
    NvmlAdapter {
        uuid: uuid.into(),
        name: "同名合成显卡".into(),
    }
}

#[test]
fn nvml_only_prompts_for_two_distinct_usable_choices_not_legacy_vendor_copy() {
    let mut s = fresh();
    s.config.sensor.source = SensorSource::Nvml;
    s.reading.nvml = LEGACY_NVML_AMBIGUITY.into();
    for cards in [
        vec![],
        vec![nvml_card(NVML_FIRST)],
        vec![nvml_card(NVML_FIRST), nvml_card("not-a-valid-id")],
        vec![
            nvml_card(NVML_FIRST),
            nvml_card("GPU-00112233-4455-6677-8899-aabbccddeeff"),
        ],
        vec![
            nvml_card(NVML_FIRST),
            nvml_card(NVML_SECOND),
            nvml_card(NVML_SECOND),
        ],
    ] {
        s.reading.nvml_adapters = cards;
        assert_eq!(windows_hint(&s), Some(Hint::NvmlInventoryUnconfirmed));
        assert_eq!(nvml_summary(&s), "NVML 暂不能确认可用的 NVIDIA 显卡列表");
    }
    // Insufficient GPU evidence should not hide an independent, positive CPU hint.
    s.hwinfo_issue = Some(HwinfoIssue::SampleExpired);
    assert_eq!(windows_hint(&s), Some(Hint::HwinfoStale));
    s.hwinfo_issue = None;
    s.reading.nvml = "reworded and unrelated display copy".into();
    s.reading.nvml_adapters = vec![nvml_card(NVML_FIRST), nvml_card(NVML_SECOND)];
    assert_eq!(windows_hint(&s), Some(Hint::NvmlSelect));
    assert_eq!(nvml_summary(&s), "reworded and unrelated display copy");
    s.reading.nvml = LEGACY_NVML_AMBIGUITY.into();
    assert_eq!(nvml_summary(&s), "NVML 列表已报告多张可区分的 NVIDIA 显卡");

    s.config.sensor.nvml_gpu_uuid = NVML_FIRST.into();
    assert_eq!(windows_hint(&s), Some(Hint::UnknownCause));
    s.config.sensor.nvml_gpu_uuid.clear();
    s.reading.cpu_temp = Some(50);
    s.reading.gpu_temp = Some(0);
    assert_eq!(windows_hint(&s), None);
    s.reading.gpu_temp = Some(54);
    assert_eq!(windows_hint(&s), None);
    s.reading.gpu_temp = None;
    s.sample_age_ms = None;
    assert_eq!(windows_hint(&s), Some(Hint::UnknownAge));
    s.sample_age_ms = Some(500);
    s.demo = true;
    assert_eq!(windows_hint(&s), Some(Hint::Demo));
}

#[test]
fn real_guidance_drawing_neither_exposes_ids_nor_changes_selection() {
    let ctx = egui::Context::default();
    let paint = Paint::from(true, 0);
    let mut s = fresh();
    s.config.sensor.source = SensorSource::Nvml;
    s.reading.nvml = LEGACY_NVML_AMBIGUITY.into();
    let original = s.config.clone();
    for (cards, expected, other) in [
        (
            vec![nvml_card(NVML_FIRST)],
            Hint::NvmlInventoryUnconfirmed,
            Hint::NvmlSelect,
        ),
        (
            vec![nvml_card(NVML_FIRST), nvml_card(NVML_SECOND)],
            Hint::NvmlSelect,
            Hint::NvmlInventoryUnconfirmed,
        ),
    ] {
        s.reading.nvml_adapters = cards;
        let out = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(egui::pos2(30., 24.))],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show_for_platform(ui, paint, &s, &s.config.sensor, true);
                });
            },
        );
        let shows = |target: &str| {
            out.shapes.iter().any(|shape|
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains(target)))
        };
        assert!(shows(expected.text()));
        assert!(!shows(other.text()));
        assert!(!shows(NVML_FIRST));
        assert!(!shows(NVML_SECOND));
        assert!(!shows(LEGACY_NVML_AMBIGUITY));
        assert_eq!(s.config, original);
    }
}

#[test]
fn device_panel_does_not_repeat_the_legacy_unproven_choose_prompt() {
    let (tx, jobs) = mpsc::sync_channel(8);
    let (_backend, rx) = mpsc::sync_channel(4);
    let mut app = App::new(tx, rx, Arc::default(), PathBuf::new(), None);
    app.view = View::Device;
    let mut s = fresh();
    s.config.sensor.source = SensorSource::Nvml;
    s.reading.nvml = LEGACY_NVML_AMBIGUITY.into();
    s.reading.nvml_adapters = vec![nvml_card(NVML_FIRST)];
    app.apply_status(s);
    let draft = app.draft.clone();
    let ctx = egui::Context::default();
    Paint::from(true, 0).apply(&ctx, true);
    let draw = |app: &mut App| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1100., 2200.),
                )),
                focused: true,
                events: vec![egui::Event::PointerMoved(egui::pos2(30., 24.))],
                ..Default::default()
            },
            |ctx| app.draw_workspace(ctx),
        )
    };
    draw(&mut app);
    let out = draw(&mut app);
    let shows = |target: &str| {
        out.shapes
            .iter()
            .any(|shape| matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text() == target))
    };
    assert!(shows("NVML 暂不能确认可用的 NVIDIA 显卡列表"));
    assert!(!shows(LEGACY_NVML_AMBIGUITY));
    assert!(!shows(Hint::NvmlSelect.text()));
    assert_eq!(app.draft, draft);
    assert!(jobs.try_iter().all(|job| matches!(
        job,
        Job::WakePreview | Job::Request(Request::SensorPage { .. })
    )));
}

#[test]
fn adlx_guidance_requires_the_selected_source_and_real_ambiguity() {
    let mut s = fresh();
    s.config.sensor.source = SensorSource::Adlx;
    s.reading.adlx = "ADLX 检测到多张 AMD 显卡；请选择 ID：[1, 2]".into();
    assert_eq!(windows_hint(&s), Some(Hint::AdlxSelect));
    s.config.sensor.adlx_gpu_id = Some(2);
    assert_eq!(windows_hint(&s), Some(Hint::UnknownCause));
}

#[test]
fn stale_absent_or_demo_samples_cannot_report_a_provider_problem() {
    let mut s = fresh();
    s.hwinfo_issue = Some(HwinfoIssue::MappingUnavailable);
    s.sample_age_ms = None;
    assert_eq!(windows_hint(&s), Some(Hint::UnknownAge));
    s.sample_stale = true;
    assert_eq!(windows_hint(&s), Some(Hint::StaleSample));
    s.demo = true;
    assert_eq!(windows_hint(&s), Some(Hint::Demo));
    s.sample_stale = false;
    s.sample_age_ms = Some(50);
    assert_eq!(windows_hint(&s), Some(Hint::Demo));
}

#[test]
fn zero_is_a_real_temperature_and_does_not_trigger_a_fix() {
    let mut s = fresh();
    s.reading.cpu_temp = Some(0);
    s.reading.gpu_temp = Some(0);
    s.hwinfo_issue = Some(HwinfoIssue::MappingUnavailable);
    assert_eq!(windows_hint(&s), None);
    assert_eq!(evaluate(&s, &s.config.sensor, false), None);
    // A legacy daemon can provide the actual temperatures without reporting
    // an age. Missing freshness alone must not make good readings look absent.
    s.sample_age_ms = None;
    assert_eq!(windows_hint(&s), None);
    s.sample_age_ms = Some(500);

    // Auto may use a different GPU provider; with CPU temperature present,
    // the HWiNFO status does not establish why the GPU temperature is absent.
    s.reading.gpu_temp = None;
    assert_eq!(windows_hint(&s), Some(Hint::UnknownCause));
}

#[test]
fn activating_new_collection_settings_invalidates_raw_sensor_pages() {
    let (tx, _jobs) = mpsc::sync_channel(8);
    let (_backend, rx) = mpsc::sync_channel(4);
    let mut app = App::new(tx, rx, Arc::default(), PathBuf::new(), None);
    let mut s = fresh();
    app.apply_status(s.clone());
    app.sensor_page = Some(SensorPage {
        rows: Vec::new(),
        offset: 0,
        total: 0,
    });
    app.sensor_refresh = Some(Instant::now());

    s.sample_age_ms = None;
    s.config.sensor.source = SensorSource::Basic;
    s.revision += 1;
    app.apply_status(s);
    assert!(app.sensor_page.is_none());
    assert!(app.sensor_refresh.is_none());
}

#[test]
fn device_view_refresh_reads_status_without_probing_and_updates_the_visible_hint() {
    let (tx, jobs) = mpsc::sync_channel(8);
    let (backend, rx) = mpsc::sync_channel(4);
    let mut app = App::new(tx, rx, Arc::default(), PathBuf::new(), None);
    app.view = View::Device;
    let mut s = fresh();
    s.sample_stale = true;
    app.apply_status(s.clone());

    let ctx = egui::Context::default();
    Paint::from(true, 0).apply(&ctx, true);
    let draw = |app: &mut App, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1100., 2200.),
                )),
                focused: true,
                events,
                ..Default::default()
            },
            |ctx| app.draw_workspace(ctx),
        )
    };
    let label = |out: &egui::FullOutput, target: &str| {
        out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == target => {
                let pos = text.pos + text.galley.size() / 2.;
                shape.clip_rect.contains(pos).then_some(pos)
            }
            _ => None,
        })
    };

    draw(&mut app, vec![]);
    let first = draw(&mut app, vec![]);
    assert!(label(&first, Hint::StaleSample.text()).is_some());
    let pos = label(&first, "刷新传感器状态").expect("refresh is visible on the device page");
    jobs.try_iter().for_each(drop);
    let pointer = |pressed| egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    };
    draw(
        &mut app,
        vec![egui::Event::PointerMoved(pos), pointer(true)],
    );
    draw(&mut app, vec![pointer(false)]);
    assert!(matches!(
        jobs.try_recv().ok(),
        Some(Job::Request(Request::State))
    ));
    assert!(jobs.try_recv().is_err());

    s.sample_stale = false;
    #[cfg(windows)]
    {
        s.hwinfo_issue = Some(HwinfoIssue::TimestampAhead);
        backend
            .try_send(Output::Ack(Box::new(s.clone())))
            .ok()
            .unwrap();
        let updated = draw(&mut app, vec![]);
        assert!(label(&updated, Hint::HwinfoTimestampAhead.text()).is_some());
        assert!(label(&updated, Hint::HwinfoStale.text()).is_none());
    }
    s.reading.cpu_temp = Some(0);
    s.reading.gpu_temp = Some(0);
    let before = app.draft.clone();
    backend.try_send(Output::Ack(Box::new(s))).ok().unwrap();
    let recovered = draw(&mut app, vec![]);
    assert!(label(&recovered, Hint::StaleSample.text()).is_none());
    assert!(label(&recovered, "最近有效采样：0.5 秒前").is_some());
    assert!(label(&recovered, "CPU 温度：来源和新鲜度未确认").is_some());
    assert!(label(&recovered, "GPU 温度：来源和新鲜度未确认").is_some());

    // Exercise the real status acceptance path with the default disabled
    // alert settings. A confirmed zero is a reading, not missing.
    let mut stamped = app.state.as_ref().unwrap().clone();
    stamped.sample_age_ms = Some(0);
    stamped.reading.hwinfo_alert = Some(vk_core::monitor::HwinfoAlertSample {
        epoch_secs: 1_700_000_000,
        age_secs: 0,
        cpu_temp_id: Some((123, 456)),
        gpu_temp_id: Some((234, 567)),
    });
    stamped.reading.gpu_temp = Some(61);
    let now = Instant::now();
    app.apply_status_at(stamped.clone(), Some((now, now)));
    let confirmed = draw(&mut app, vec![]);
    assert!(label(&confirmed, "CPU 温度：HWiNFO · 已确认更新").is_some());
    assert!(label(&confirmed, "GPU 温度：HWiNFO · 已确认更新").is_some());

    stamped.reading.gpu_temp = None;
    let proof = stamped.reading.hwinfo_alert.as_mut().unwrap();
    proof.gpu_temp_id = None;
    proof.age_secs = 15;
    app.apply_status(stamped);
    let expired = draw(&mut app, vec![]);
    assert!(label(&expired, "CPU 温度：HWiNFO · 更新证据已过期").is_some());
    assert!(label(&expired, "CPU 温度：HWiNFO · 已确认更新").is_none());
    assert!(label(&expired, "GPU 温度：暂无读数").is_some());

    let mut legacy = fresh();
    legacy.sample_age_ms = None;
    legacy.reading.cpu_temp = Some(47);
    app.apply_status(legacy);
    let old = draw(&mut app, vec![]);
    assert!(label(&old, "CPU 温度：来源和新鲜度未确认").is_some());
    assert!(label(&old, "CPU 温度：HWiNFO · 已确认更新").is_none());
    assert_eq!(app.draft, before);
    assert!(app.draft_base.is_none());

    backend.try_send(Output::Offline).ok().unwrap();
    let offline = draw(&mut app, vec![]);
    assert!(label(&offline, "刷新传感器状态").is_none());
}
