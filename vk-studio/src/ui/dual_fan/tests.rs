use super::*;
use crate::ui::{Job, Request, tests::state};
use std::{
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};
use vk_core::{
    WIDTH,
    config::{Config, Effect},
    monitor::Renderer,
};

fn fans() -> Reading {
    Reading {
        fans: vec![
            FanReading {
                id: "probe-a".into(),
                label: "HWiNFO · CPU A".into(),
                rpm: Some(1260),
                duty_pct: Some(38),
                ..Default::default()
            },
            FanReading {
                id: "probe-b".into(),
                label: "HWiNFO · GPU B".into(),
                rpm: Some(0),
                duty_pct: None,
                ..Default::default()
            },
        ],
        ..Reading::default()
    }
}

#[test]
fn pairing_requires_two_fresh_distinct_identified_channels() {
    let mut snapshot = state("pair", 1);
    snapshot.reading = fans();
    assert!(live_status(true, Some(&snapshot)).is_ok());
    assert!(live_status(false, Some(&snapshot)).is_err());
    snapshot.demo = true;
    assert!(
        live_status(true, Some(&snapshot))
            .unwrap_err()
            .contains("样例")
    );
    snapshot.demo = false;
    snapshot.sample_stale = true;
    assert!(
        live_status(true, Some(&snapshot))
            .unwrap_err()
            .contains("过期")
    );
    snapshot.sample_stale = false;

    let mut picks = Selection([Some("probe-a".into()), Some("probe-a".into())]);
    assert!(
        picks
            .resolve(&choices(&snapshot.reading))
            .unwrap_err()
            .contains("同一路")
    );
    picks.0[1] = Some("missing".into());
    assert!(
        picks
            .resolve(&choices(&snapshot.reading))
            .unwrap_err()
            .contains("不可用")
    );
    picks.0[1] = Some("probe-b".into());
    let [cpu, gpu] = picks.resolve(&choices(&snapshot.reading)).unwrap();
    assert_eq!((cpu.rpm, cpu.duty_percent()), (Some(1260), Some(38)));
    assert_eq!((gpu.rpm, gpu.duty_percent()), (Some(0), None));
    let mut duplicate = snapshot.reading.fans[0].clone();
    duplicate.label = "不同名称，同一 ID".into();
    snapshot.reading.fans.push(duplicate);
    assert_eq!(choices(&snapshot.reading).len(), 1);
    assert!(
        picks
            .resolve(&choices(&snapshot.reading))
            .unwrap_err()
            .contains("不足两路")
    );
}

#[test]
fn rendered_channels_and_reported_pwm_cannot_leak_between_cards() {
    let mut r = fans();
    let selected = Selection([Some("probe-a".into()), Some("probe-b".into())]);
    let mut cfg = Config::default();
    cfg.display.flip = true;
    cfg.background.effect = Effect::Off;
    let layout = preset(selected.resolve(&choices(&r)).unwrap());
    layout.apply(&mut cfg);
    assert!(cfg.display.flip);
    assert!(cfg.validate().is_ok());
    let path = std::env::temp_dir().join(format!(
        "vk-dual-fan-{}.toml",
        vk_core::config::random_id().unwrap()
    ));
    cfg.save(&path).unwrap();
    assert_eq!(Config::load(&path).unwrap(), cfg);
    std::fs::remove_file(path).unwrap();
    cfg.display.flip = false;
    let mut renderer = Renderer::new();
    let mut render = |r: &Reading| {
        renderer
            .render(&cfg, r, std::path::Path::new("."), 0)
            .to_vec()
    };
    let baseline = render(&r);
    let crop = |whole: &[u8], i: usize| {
        let Some(p): Option<CardPlacement> = cfg.cards.get(i).and_then(|c: &Card| c.placement)
        else {
            panic!("paired cards are placed")
        };
        (usize::from(p.y)..usize::from(p.y + p.height))
            .flat_map(|y| {
                let start = (y * WIDTH + usize::from(p.x)) * 4;
                whole[start..start + usize::from(p.width) * 4]
                    .iter()
                    .copied()
            })
            .collect::<Vec<_>>()
    };
    r.fans[0].duty_pct = Some(78);
    let changed_cpu_pwm = render(&r);
    assert_ne!(crop(&baseline, 0), crop(&changed_cpu_pwm, 0));
    assert_eq!(crop(&baseline, 1), crop(&changed_cpu_pwm, 1));

    r.fans[1].rpm = Some(2150);
    let changed_gpu_rpm = render(&r);
    assert_eq!(crop(&changed_cpu_pwm, 0), crop(&changed_gpu_rpm, 0));
    assert_ne!(crop(&changed_cpu_pwm, 1), crop(&changed_gpu_rpm, 1));

    r.fans[1].duty_pct = Some(0);
    let reported_gpu_pwm = render(&r);
    assert_ne!(crop(&changed_gpu_rpm, 1), crop(&reported_gpu_pwm, 1));
    assert_eq!(crop(&changed_gpu_rpm, 0), crop(&reported_gpu_pwm, 0));

    r.fans.remove(1);
    let missing_gpu = render(&r);
    assert_eq!(crop(&reported_gpu_pwm, 0), crop(&missing_gpu, 0));
    r.fans.clear();
    let both_missing = render(&r);
    assert_eq!(crop(&missing_gpu, 1), crop(&both_missing, 1));
    assert_ne!(crop(&missing_gpu, 0), crop(&both_missing, 0));
}

use egui::{Context, Event, FullOutput, Pos2, Rect, vec2};

fn label(out: &FullOutput, text: &str) -> Vec<Pos2> {
    fn visit(shape: &egui::Shape, clip: Rect, text: &str, points: &mut Vec<Pos2>) {
        match shape {
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, clip, text, points);
                }
            }
            egui::Shape::Text(shape) if shape.galley.job.text == text => {
                let bounds = shape.visual_bounding_rect().intersect(clip);
                if bounds.is_positive() {
                    points.push(bounds.center());
                }
            }
            _ => {}
        }
    }
    let mut points = Vec::new();
    for shape in &out.shapes {
        visit(&shape.shape, shape.clip_rect, text, &mut points);
    }
    points.sort_by(|a, b| a.y.total_cmp(&b.y));
    points
}

fn frame(ctx: &Context, a: &mut App, width: f32, events: Vec<Event>) -> FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 650.))),
            events,
            ..Default::default()
        },
        |ctx| a.draw_workspace(ctx),
    )
}

fn click(ctx: &Context, a: &mut App, w: f32, point: Pos2) -> FullOutput {
    let b = |pressed| Event::PointerButton {
        pos: point,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    // The previous-frame hit snapshot sees a hover before the button press.
    frame(ctx, a, w, vec![Event::PointerMoved(point)]);
    frame(ctx, a, w, vec![b(true)]);
    frame(ctx, a, w, vec![b(false)])
}

#[test]
fn theme_controls_select_both_through_real_egui_and_apply_as_one_undoable_edit() {
    for width in [470., 1320.] {
        let (tx, jobs) = mpsc::sync_channel(12);
        let (_backend, read) = mpsc::sync_channel(4);
        let mut a = App::new(tx, read, Default::default(), PathBuf::new(), None);
        let mut s = state("pair", 11);
        s.reading = fans();
        s.config.display.flip = true;
        s.config.background.effect = Effect::Stars;
        s.config.sensor.interval_ms = 2300;
        a.apply_status(s);
        a.view = View::Themes;
        let original = a.draft.clone();
        let ctx = Context::default();
        ctx.style_mut(|style| style.animation_time = 0.);
        frame(&ctx, &mut a, width, vec![]);
        let out = frame(&ctx, &mut a, width, vec![]);
        let header = label(&out, TITLE)[0];
        click(&ctx, &mut a, width, header);
        let mut out = frame(&ctx, &mut a, width, vec![]);
        assert_eq!(label(&out, "选择风扇通道").len(), 2, "{width}");
        let inactive = label(&out, "应用双风扇布局")[0];
        out = click(&ctx, &mut a, width, inactive);
        assert_eq!(a.draft, original);
        for role in ["HWiNFO · CPU A", "HWiNFO · GPU B"] {
            let choose = label(&out, "选择风扇通道")[0];
            click(&ctx, &mut a, width, choose);
            out = frame(&ctx, &mut a, width, vec![]);
            let id = if role.ends_with('A') {
                "probe-a"
            } else {
                "probe-b"
            };
            let item = label(&out, &format!("{role}\n{id}"));
            assert!(!item.is_empty(), "missing channel {role} at width={width}");
            click(&ctx, &mut a, width, item[0]);
            out = frame(&ctx, &mut a, width, vec![]);
            assert_eq!(a.draft, original);
            assert!(!a.history.available(false));
        }
        assert!(!label(&out, "0 RPM · PWM 未报告（只读）").is_empty());
        let enabled = label(&out, "应用双风扇布局")[0];
        click(&ctx, &mut a, width, enabled);
        assert_eq!(a.view, View::Canvas);
        assert_eq!(a.draft.cards.len(), 2);
        let ids: Vec<_> = a
            .draft
            .cards
            .iter()
            .map(|c| c.instrument.as_ref().unwrap().fan_id.as_deref())
            .collect();
        assert_eq!(ids, [Some("probe-a"), Some("probe-b")]);
        assert_eq!(a.draft.display, original.display);
        assert_eq!(a.draft.sensor, original.sensor);
        assert_eq!(a.draft.background, original.background);
        assert_eq!(a.draft.presets, original.presets);
        assert!(a.history.available(false));
        a.pending_since = Some(Instant::now() - Duration::from_millis(100));
        let _ = frame(&ctx, &mut a, width, vec![]);
        let sent: Vec<_> = jobs
            .try_iter()
            .filter(|job| !matches!(job, Job::WakePreview))
            .collect();
        assert_eq!(sent.len(), 1);
        assert!(
            matches!(&sent[0], Job::DraftUpdate(Request::Update { config, base: 11, .. }) if **config == a.draft)
        );
        let out = frame(&ctx, &mut a, width, vec![]);
        let undo = label(&out, "撤销")[0];
        click(&ctx, &mut a, width, undo);
        assert_eq!(a.draft, original);
        assert!(!a.history.available(false));
    }
}

fn settled_workspace(
    width: f32,
    live: bool,
) -> (
    Context,
    App,
    mpsc::SyncSender<crate::ui::Output>,
    mpsc::Receiver<Job>,
    crate::ui::State,
    FullOutput,
) {
    let (tx, jobs) = mpsc::sync_channel(12);
    let (backend, read) = mpsc::sync_channel(5);
    let mut app = App::new(tx, read, Default::default(), PathBuf::new(), None);
    let mut status = state("dual-fan-fixture", 41);
    status.reading = fans();
    for fan in &mut status.reading.fans {
        fan.label = "Chassis Fan".into();
    }
    if live {
        app.apply_status(status.clone());
    }
    let ctx = Context::default();
    ctx.style_mut(|style| style.animation_time = 0.);
    frame(&ctx, &mut app, width, vec![]);
    let out = frame(&ctx, &mut app, width, vec![]);
    click(&ctx, &mut app, width, label(&out, "主题库")[0]);
    let out = frame(&ctx, &mut app, width, vec![]);
    assert_eq!(app.view, View::Themes);
    click(&ctx, &mut app, width, label(&out, TITLE)[0]);
    let out = frame(&ctx, &mut app, width, vec![]);
    (ctx, app, backend, jobs, status, out)
}

fn click_text(ctx: &Context, app: &mut App, w: f32, out: &FullOutput, text: &str) {
    let found = label(out, text);
    assert!(!found.is_empty(), "visible text {text:?} at {w}pt");
    click(ctx, app, w, found[0]);
}

fn choose(ctx: &Context, app: &mut App, w: f32, out: &FullOutput, id: &str) -> FullOutput {
    click_text(ctx, app, w, out, "选择风扇通道");
    let out = frame(ctx, app, w, vec![]);
    click_text(ctx, app, w, &out, &format!("Chassis Fan\n{id}"));
    frame(ctx, app, w, vec![])
}

#[test]
fn offline_entry_existing_choices_and_reason_survive_a_real_disconnect() {
    use crate::ui::Output;
    for width in [470., 1320.] {
        let (ctx, mut app, backend, jobs, status, out) = settled_workspace(width, false);
        assert!(!label(&out, TITLE).is_empty());
        assert!(!label(&out, "等待后台连接和风扇采样。").is_empty());
        click_text(&ctx, &mut app, width, &out, "应用双风扇布局");
        assert!(app.dual_fan_selection.0.iter().all(Option::is_none));
        backend.send(Output::Ack(Box::new(status.clone()))).unwrap();
        let out = frame(&ctx, &mut app, width, vec![]);
        let out = choose(&ctx, &mut app, width, &out, "probe-b");
        assert!(!label(&out, "probe-b").is_empty());
        assert!(!label(&out, "0 RPM · PWM 未报告（只读）").is_empty());
        let unchanged = app.draft.clone();
        backend.send(Output::Offline).unwrap();
        let out = frame(&ctx, &mut app, width, vec![]);
        assert!(!app.online);
        assert!(!label(&out, TITLE).is_empty());
        assert!(!label(&out, "等待后台连接和风扇采样。").is_empty());
        assert!(!label(&out, "probe-b").is_empty());
        assert!(label(&out, "0 RPM · PWM 未报告（只读）").is_empty());
        click_text(&ctx, &mut app, width, &out, "应用双风扇布局");
        assert_eq!(app.draft, unchanged);
        assert!(!app.history.available(false));

        backend.send(Output::Ack(Box::new(status))).unwrap();
        let out = frame(&ctx, &mut app, width, vec![]);
        let out = choose(&ctx, &mut app, width, &out, "probe-a");
        assert_eq!(
            app.dual_fan_selection.0,
            [Some("probe-b".into()), Some("probe-a".into())]
        );
        assert!(
            !label(
                &out,
                "应用会替换当前卡片，保留背景、方向及设备设置。可以撤销。"
            )
            .is_empty()
        );
        assert_eq!(non_wakeup_jobs(&jobs), 0);
    }
}

fn non_wakeup_jobs(jobs: &mpsc::Receiver<Job>) -> usize {
    jobs.try_iter()
        .filter(|job| !matches!(job, Job::WakePreview))
        .count()
}

#[test]
fn exactly_two_channels_can_swap_locally_and_apply_roles_once() {
    for width in [470., 1320.] {
        let (ctx, mut app, _backend, jobs, _status, out) = settled_workspace(width, true);
        let original = app.draft.clone();
        let out = choose(&ctx, &mut app, width, &out, "probe-b");
        let out = choose(&ctx, &mut app, width, &out, "probe-a");
        assert_eq!(
            app.dual_fan_selection.0,
            [Some("probe-b".into()), Some("probe-a".into())]
        );
        click_text(&ctx, &mut app, width, &out, "交换 CPU / GPU");
        let out = frame(&ctx, &mut app, width, vec![]);
        assert_eq!(
            app.dual_fan_selection.0,
            [Some("probe-a".into()), Some("probe-b".into())]
        );
        assert_eq!(app.draft, original);
        assert!(!app.history.available(false));
        assert_eq!(non_wakeup_jobs(&jobs), 0);
        click_text(&ctx, &mut app, width, &out, "应用双风扇布局");
        assert_eq!(app.view, View::Canvas);
        let paired = app
            .draft
            .cards
            .iter()
            .map(|card| {
                (
                    card.fan_role(),
                    card.instrument.as_ref().unwrap().fan_id.as_deref(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            paired,
            [
                (Some(FanRole::Cpu), Some("probe-a")),
                (Some(FanRole::Gpu), Some("probe-b"))
            ]
        );
        assert!(app.history.available(false));
        let out = frame(&ctx, &mut app, width, vec![]);
        click_text(&ctx, &mut app, width, &out, "撤销");
        assert_eq!(app.draft, original);
        assert!(!app.history.available(false));
    }
}

#[derive(Clone, Copy, Debug)]
enum StatusChange {
    Reorder,
    EarlierRowDisappears,
    TargetDisappears,
    SameIdsNewInstance,
}

#[test]
fn held_option_never_selects_the_row_that_replaces_it() {
    use crate::ui::Output;
    for change in [
        StatusChange::Reorder,
        StatusChange::EarlierRowDisappears,
        StatusChange::TargetDisappears,
        StatusChange::SameIdsNewInstance,
    ] {
        for release_with_status in [true, false] {
            let w = 1320.;
            let (ctx, mut app, backend, jobs, mut status, out) = settled_workspace(w, true);
            let original = app.draft.clone();
            click_text(&ctx, &mut app, w, &out, "选择风扇通道");
            let out = frame(&ctx, &mut app, w, vec![]);
            let target = if matches!(change, StatusChange::EarlierRowDisappears) {
                "probe-b"
            } else {
                "probe-a"
            };
            let overlap = label(&out, &format!("Chassis Fan\n{target}"))[0];
            let button = |pressed| Event::PointerButton {
                pos: overlap,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(&ctx, &mut app, w, vec![Event::PointerMoved(overlap)]);
            frame(&ctx, &mut app, w, vec![button(true)]);
            match change {
                StatusChange::Reorder => status.reading.fans.reverse(),
                StatusChange::EarlierRowDisappears | StatusChange::TargetDisappears => {
                    status.reading.fans.remove(0);
                }
                StatusChange::SameIdsNewInstance => status.instance.push_str("-restarted"),
            }
            backend.send(Output::Ack(Box::new(status))).unwrap();
            if !release_with_status {
                frame(&ctx, &mut app, w, vec![]);
            }
            let out = frame(&ctx, &mut app, w, vec![button(false)]);
            assert_eq!(app.draft, original);
            assert_eq!(non_wakeup_jobs(&jobs), 0);
            assert!(!app.history.available(false));
            assert_eq!(
                app.dual_fan_selection.0[0].as_deref(),
                if matches!(change, StatusChange::Reorder) {
                    Some("probe-a")
                } else {
                    None
                },
                "{change:?} release_with_status={release_with_status}"
            );
            if !matches!(change, StatusChange::Reorder) {
                let out = frame(&ctx, &mut app, w, vec![]);
                // Egui may already dismiss the popup when the intended row vanished.
                let popup = if label(&out, "Chassis Fan\nprobe-b").is_empty() {
                    click_text(&ctx, &mut app, w, &out, "选择风扇通道");
                    frame(&ctx, &mut app, w, vec![])
                } else {
                    out
                };
                click_text(&ctx, &mut app, w, &popup, "Chassis Fan\nprobe-b");
                assert_eq!(app.dual_fan_selection.0[0].as_deref(), Some("probe-b"));
                assert_eq!(app.draft, original);
            } else {
                assert!(!label(&out, "probe-a").is_empty());
            }
        }
    }
}

#[test]
fn stable_source_text_matches_between_picker_and_real_card_inspector() {
    let w = 1320.;
    let (ctx, mut app, backend, _jobs, mut status, out) = settled_workspace(w, true);
    for fan in &mut status.reading.fans {
        fan.rpm = Some(900);
        fan.duty_pct = None;
    }
    let original_choices = choices(&status.reading)
        .iter()
        .map(|fan| option_text(fan))
        .collect::<Vec<_>>();
    status.reading.fans.reverse();
    assert_eq!(
        original_choices,
        choices(&status.reading)
            .iter()
            .map(|fan| option_text(fan))
            .collect::<Vec<_>>()
    );
    assert_ne!(original_choices[0], original_choices[1]);
    backend
        .send(crate::ui::Output::Ack(Box::new(status)))
        .unwrap();
    assert!(!label(&out, TITLE).is_empty());
    let out = frame(&ctx, &mut app, w, vec![]);
    let out = choose(&ctx, &mut app, w, &out, "probe-a");
    let out = choose(&ctx, &mut app, w, &out, "probe-b");
    click_text(&ctx, &mut app, w, &out, "应用双风扇布局");
    for (i, role, id) in [
        (0, "CPU 角色 · 圆形表盘", "probe-a"),
        (1, "GPU 角色 · 圆形表盘", "probe-b"),
    ] {
        app.active = i;
        let out = frame(&ctx, &mut app, w, vec![]);
        assert!(!label(&out, role).is_empty());
        assert!(!label(&out, id).is_empty(), "inspector identity for {role}");
    }
}

#[test]
fn role_preview_preserves_distinction_without_reusing_a_single_fake_source() {
    use crate::ui::theme_preview::{prepare_sample, sample_reading};
    let mut config = Config::default();
    let reading = fans();
    preset(
        Selection([Some("probe-a".into()), Some("probe-b".into())])
            .resolve(&choices(&reading))
            .unwrap(),
    )
    .apply(&mut config);
    let original = config.cards.clone();
    prepare_sample(&mut config);
    assert_eq!(config.cards, original);
    assert!(config.validate().is_ok());
    let sample = sample_reading();
    for card in &config.cards {
        let fan = card.instrument.as_ref().unwrap();
        assert!(fan.fan_role.is_some());
        assert!(sample.selected_fan(fan.fan_id.as_deref()).is_none());
    }
}

#[test]
fn applying_requires_a_new_click_if_the_draft_base_changes_while_held() {
    use crate::ui::Output;
    let w = 1320.;
    let (ctx, mut app, backend, jobs, mut status, out) = settled_workspace(w, true);
    let out = choose(&ctx, &mut app, w, &out, "probe-a");
    let out = choose(&ctx, &mut app, w, &out, "probe-b");
    let point = label(&out, "应用双风扇布局")[0];
    let button = |pressed| Event::PointerButton {
        pos: point,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(&ctx, &mut app, w, vec![Event::PointerMoved(point)]);
    frame(&ctx, &mut app, w, vec![button(true)]);
    status.revision += 1;
    status.config.display.flip = true;
    let new_base = status.config.clone();
    backend.send(Output::Ack(Box::new(status))).unwrap();
    frame(&ctx, &mut app, w, vec![button(false)]);
    assert_eq!(app.view, View::Themes);
    assert_eq!(app.draft, new_base);
    assert!(!app.history.available(false));
    assert_eq!(non_wakeup_jobs(&jobs), 0);

    let out = frame(&ctx, &mut app, w, vec![]);
    click_text(&ctx, &mut app, w, &out, "应用双风扇布局");
    assert_eq!(app.view, View::Canvas);
    assert!(app.draft.display.flip);
    assert!(app.history.available(false));
}
