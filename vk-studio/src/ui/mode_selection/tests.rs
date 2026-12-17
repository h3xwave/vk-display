use super::super::{Output, tests::state};
use super::*;
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, mpsc},
};

#[derive(Debug, PartialEq, Eq)]
enum Call {
    Read,
    Retire(u64),
    Launch(Mode),
}

#[derive(Default)]
struct Script {
    status: VecDeque<Result<Option<Box<State>>, Fault>>,
    calls: Vec<Call>,
    retire_fault: Option<Fault>,
    launch_fault: Option<Fault>,
    managed: Option<String>,
    active_profile: u8,
    managed_profile: u8,
    retire_sent: bool,
    exits_when_listener_disappears: bool,
    exited: bool,
}

impl Script {
    fn owned(instance: &str) -> Self {
        Self {
            managed: Some(instance.into()),
            exits_when_listener_disappears: true,
            ..Self::default()
        }
    }
}

impl Handoff for Script {
    fn state(&mut self) -> Result<Option<Box<State>>, Fault> {
        self.calls.push(Call::Read);
        let state = self.status.pop_front().expect("an expected status");
        if matches!(state, Ok(None)) && self.retire_sent && self.exits_when_listener_disappears {
            self.exited = true;
        }
        state
    }
    fn ownership(&mut self, instance: &str) -> ChildState {
        if self.managed.as_deref() != Some(instance) || self.active_profile != self.managed_profile
        {
            ChildState::Unknown
        } else if self.exited {
            ChildState::Exited
        } else {
            ChildState::Running
        }
    }
    fn retire(&mut self, expected: &SavedMock) -> Result<(), Fault> {
        self.calls.push(Call::Retire(expected.revision));
        if let Some(fault) = self.retire_fault {
            return Err(fault);
        }
        self.retire_sent = true;
        Ok(())
    }
    fn launch(&mut self, mode: Mode) -> Result<String, Fault> {
        self.calls.push(Call::Launch(mode));
        if let Some(fault) = self.launch_fault {
            return Err(fault);
        }
        self.managed = Some("new".into());
        self.exited = false;
        self.retire_sent = false;
        self.managed_profile = self.active_profile;
        Ok("new".into())
    }
    fn wait(&mut self) {}
}

fn known(instance: &str, demo: bool) -> State {
    let mut s = state(instance, 7);
    s.demo = demo;
    s
}
fn observed(value: State) -> Result<Option<Box<State>>, Fault> {
    Ok(Some(Box::new(value)))
}
fn current(s: &State) -> Origin {
    Origin::Mock(SavedMock {
        instance: s.instance.clone(),
        revision: s.revision,
        mode: Mode::reported(s).unwrap(),
        config: Box::new(s.config.clone()),
    })
}
fn plan(source: Origin, mode: Mode) -> Plan {
    Plan {
        source,
        mode,
        watch: None,
    }
}

#[test]
fn no_listener_can_start_demo_but_running_real_or_unverifiable_does_nothing() {
    let mut io = Script {
        status: [Ok(None), Ok(None), observed(known("new", true))].into(),
        ..Script::default()
    };
    assert!(
        run(plan(Origin::Offline, Mode::Demo), &mut io)
            .unwrap()
            .demo
    );
    assert_eq!(
        io.calls,
        [Call::Read, Call::Launch(Mode::Demo), Call::Read, Call::Read]
    );

    let mut real = known("real", false);
    real.mock = false;
    for status in [observed(real), Err(Fault::EndpointUnknown)] {
        let mut io = Script {
            status: [status].into(),
            ..Script::default()
        };
        assert!(run(plan(Origin::Offline, Mode::Demo), &mut io).is_err());
        assert_eq!(io.calls, [Call::Read]);
    }
    for source in [Origin::Usb, Origin::Unknown] {
        let mut io = Script::default();
        assert!(run(plan(source, Mode::Demo), &mut io).is_err());
        assert!(io.calls.is_empty());
    }
}

#[test]
fn changed_instance_revision_configuration_or_pending_save_refuse_before_retire() {
    let s = known("first", false);
    for reason in 0..4 {
        let mut different = s.clone();
        match reason {
            0 => different.instance = "replaced".into(),
            1 => different.revision += 1,
            2 => different.config.display.flip ^= true,
            _ => different.persisted = false,
        }
        let mut io = Script {
            status: [observed(different)].into(),
            ..Script::owned(&s.instance)
        };
        assert_eq!(
            run(plan(current(&s), Mode::Demo), &mut io).unwrap_err(),
            Fault::Changed
        );
        assert_eq!(io.calls, [Call::Read]);
    }
}

#[test]
fn switching_software_modes_retires_exact_revision_and_confirms_new_instance() {
    for start_demo in [false, true] {
        let from = known("old", start_demo);
        let next = known("new", !start_demo);
        let wanted = Mode::reported(&next).unwrap();
        let mut io = Script {
            status: [
                observed(from.clone()),
                observed(from.clone()),
                Ok(None),
                observed(next),
            ]
            .into(),
            ..Script::owned(&from.instance)
        };
        let reached = run(plan(current(&from), wanted), &mut io).unwrap();
        assert_eq!(
            (reached.instance.as_str(), reached.demo),
            ("new", !start_demo)
        );
        assert_eq!(
            io.calls,
            [
                Call::Read,
                Call::Retire(from.revision),
                Call::Read,
                Call::Read,
                Call::Launch(wanted),
                Call::Read,
            ]
        );
    }
}

#[test]
fn refused_quit_another_backend_or_failed_start_never_causes_a_second_launch() {
    let from = known("old", false);
    let mut io = Script {
        status: [observed(from.clone())].into(),
        retire_fault: Some(Fault::RetireUnconfirmed),
        ..Script::owned(&from.instance)
    };
    assert_eq!(
        run(plan(current(&from), Mode::Demo), &mut io).unwrap_err(),
        Fault::RetireUnconfirmed
    );
    assert_eq!(io.calls, [Call::Read, Call::Retire(from.revision)]);

    let mut io = Script {
        status: [observed(from.clone()), observed(known("different", true))].into(),
        ..Script::owned(&from.instance)
    };
    assert_eq!(
        run(plan(current(&from), Mode::Demo), &mut io).unwrap_err(),
        Fault::DuplicatePrevented
    );
    assert_eq!(
        io.calls,
        [Call::Read, Call::Retire(from.revision), Call::Read]
    );

    let mut io = Script {
        status: [Ok(None)].into(),
        launch_fault: Some(Fault::SpawnFailed),
        ..Script::default()
    };
    assert_eq!(
        run(plan(Origin::Offline, Mode::Demo), &mut io).unwrap_err(),
        Fault::SpawnFailed
    );
    assert_eq!(io.calls, [Call::Read, Call::Launch(Mode::Demo)]);

    let mut wrong_config = known("new", true);
    wrong_config.config.display.flip = true;
    let mut io = Script {
        status: [observed(from.clone()), Ok(None), observed(wrong_config)].into(),
        ..Script::owned(&from.instance)
    };
    assert_eq!(
        run(plan(current(&from), Mode::Demo), &mut io).unwrap_err(),
        Fault::StartUnconfirmed
    );
    assert_eq!(
        io.calls,
        [
            Call::Read,
            Call::Retire(from.revision),
            Call::Read,
            Call::Launch(Mode::Demo),
            Call::Read
        ]
    );
}

#[test]
fn quitting_timeout_and_unverified_launch_are_bounded_without_a_retry_spawn() {
    let from = known("old", false);
    let mut io = Script {
        status: (0..=WAIT_TRIES).map(|_| observed(from.clone())).collect(),
        ..Script::owned(&from.instance)
    };
    assert_eq!(
        run(plan(current(&from), Mode::Demo), &mut io).unwrap_err(),
        Fault::QuitTimeout
    );
    assert!(!io.calls.iter().any(|c| matches!(c, Call::Launch(_))));

    let mut io = Script {
        status: (0..=WAIT_TRIES).map(|_| Ok(None)).collect(),
        ..Script::default()
    };
    assert_eq!(
        run(plan(Origin::Offline, Mode::Demo), &mut io).unwrap_err(),
        Fault::StartUnconfirmed
    );
    assert_eq!(
        io.calls
            .iter()
            .filter(|c| matches!(c, Call::Launch(_)))
            .count(),
        1
    );
}

struct Studio {
    app: App,
    ctx: egui::Context,
    jobs: mpsc::Receiver<Job>,
    backend: mpsc::SyncSender<Output>,
}

impl Studio {
    fn new() -> Self {
        let (tx, jobs) = mpsc::sync_channel(12);
        let (backend, read) = mpsc::sync_channel(8);
        let app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
        let ctx = egui::Context::default();
        Paint::from(true, 0).apply(&ctx, true);
        Self {
            app,
            ctx,
            jobs,
            backend,
        }
    }
    fn draw(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900., 700.),
                )),
                focused: true,
                events,
                ..Default::default()
            },
            |ctx| self.app.draw_workspace(ctx),
        )
    }
    fn find(out: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
        Self::find_text(out, |s| s == label)
    }
    fn find_text(out: &egui::FullOutput, matches: impl Fn(&str) -> bool) -> Option<egui::Pos2> {
        out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if matches(t.galley.text()) => {
                let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                shape.clip_rect.intersects(rect).then_some(rect.center())
            }
            _ => None,
        })
    }
    fn click(&mut self, label: &str) {
        self.click_match(|s| s == label);
    }
    fn click_match(&mut self, matches: impl Fn(&str) -> bool) {
        self.draw(vec![]);
        let pos = Self::find_text(&self.draw(vec![]), matches).expect("control is visible");
        let button = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        self.draw(vec![egui::Event::PointerMoved(pos), button(true)]);
        self.draw(vec![button(false)]);
    }
    fn next_job(&self) -> Option<Job> {
        self.jobs.try_iter().find(|j| {
            !matches!(
                j,
                Job::WakePreview | Job::Request(Request::SensorPage { .. })
            )
        })
    }
}

#[test]
fn real_offline_entry_cancel_explicit_demo_and_offline_fallback() {
    let mut ui = Studio::new();
    let draft = ui.app.draft.clone();
    for step in [CANCEL, DEMO] {
        ui.click("选择软件预览或样例演练…");
        assert!(ui.next_job().is_none());
        ui.click(step);
        if step == CANCEL {
            assert!(ui.app.software_mode_dialog.is_none());
            assert!(ui.next_job().is_none());
        }
    }
    let Some(Job::SwitchSoftwareMode(plan)) = ui.next_job() else {
        panic!("explicit choice must queue software demo");
    };
    assert!(matches!(plan.source, Origin::Offline));
    assert_eq!(plan.mode, Mode::Demo);
    assert!(ui.next_job().is_none());
    ui.backend
        .try_send(Output::SoftwareModeResult(Err(Fault::SpawnFailed)))
        .ok()
        .unwrap();
    let out = ui.draw(vec![]);
    assert!(Studio::find(&out, Fault::SpawnFailed.message()).is_some());
    ui.click(FALLBACK);
    assert!(ui.app.safe_canvas.is_open());
    assert!(ui.app.software_mode_dialog.is_none());
    assert_eq!(ui.app.draft, draft);
    assert!(ui.next_job().is_none());
}

#[test]
fn only_an_explicit_demo_choice_enables_observation_and_maintenance_stops_it() {
    for (select, opt_in) in [(DEMO, false), (LOCAL, true), (DEMO, true)] {
        let mut ui = Studio::new();
        ui.click("选择软件预览或样例演练…");
        assert_eq!(
            Studio::find(&ui.draw(vec![]), lifecycle::OPT_IN).is_some(),
            lifecycle::SUPPORTED
        );
        if opt_in && lifecycle::SUPPORTED {
            ui.click(lifecycle::OPT_IN);
            assert!(ui.next_job().is_none());
        }
        ui.click(select);
        let Some(Job::SwitchSoftwareMode(plan)) = ui.next_job() else {
            panic!("must use the existing managed transition");
        };
        let Some(lease) = plan.watch else {
            assert!(select != DEMO || !opt_in || !lifecycle::SUPPORTED);
            assert!(ui.app.demo_observation.is_none());
            continue;
        };
        assert_eq!(plan.mode, Mode::Demo);
        // Stand in for admission at the worker's actual owned-child boundary.
        let _observer = lifecycle::Observation::new(lease.clone()).unwrap();
        let mut s = known("new", true);
        s.daemon_version = Some(vk_core::VERSION.into());
        ui.backend
            .try_send(Output::SoftwareModeResult(Ok(Box::new(s))))
            .ok()
            .unwrap();
        ui.draw(vec![]);
        ui.click("关闭");
        ui.click_match(|s| s == "版本 / 诊断" || s.starts_with("Studio "));
        assert!(
            Studio::find(
                &ui.draw(vec![]),
                "正在监测本 Studio 本次启动的样例后台；不会自动重启。"
            )
            .is_some()
        );
        ui.click("停止监测（维护前也可使用）");
        assert!(!lease.active());
        assert!(ui.app.demo_observation.is_none());
        assert!(ui.next_job().is_none());
    }
}

#[test]
fn same_frame_native_close_cannot_launch_an_observed_demo() {
    let mut ui = Studio::new();
    ui.click("选择软件预览或样例演练…");
    if lifecycle::SUPPORTED {
        ui.click(lifecycle::OPT_IN);
    }
    let button = Studio::find(&ui.draw(vec![]), DEMO).unwrap();
    let pointer = |pressed| egui::Event::PointerButton {
        pos: button,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    };
    ui.draw(vec![egui::Event::PointerMoved(button), pointer(true)]);
    let mut input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(900., 700.),
        )),
        focused: true,
        events: vec![pointer(false)],
        ..Default::default()
    };
    input
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .events
        .push(egui::ViewportEvent::Close);
    let _ = ui.ctx.run(input, |ctx| ui.app.draw_workspace(ctx));
    assert!(ui.app.demo_observation.is_none());
    assert!(ui.next_job().is_none());
}

#[test]
fn a_native_close_request_or_manual_quit_revokes_the_watch_without_a_new_launch() {
    for window_close in [false, true] {
        let mut ui = Studio::new();
        let lease = lifecycle::Lease::default();
        ui.app.demo_observation = Some(lifecycle::Panel::new(lease.clone()));
        if window_close {
            let mut input = egui::RawInput::default();
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .events
                .push(egui::ViewportEvent::Close);
            let _ = ui.ctx.run(input, |ctx| ui.app.draw_workspace(ctx));
            assert!(ui.next_job().is_none());
        } else {
            assert!(ui.app.send(Request::Quit));
            assert!(matches!(ui.next_job(), Some(Job::Request(Request::Quit))));
        }
        assert!(!lease.active());
        assert!(ui.app.demo_observation.is_none());
        assert!(ui.next_job().is_none());
    }
}

#[test]
fn modal_does_not_retarget_after_configuration_changes_or_offer_a_real_switch() {
    let mut ui = Studio::new();
    let mut s = known("pending", false);
    ui.app.software_owned_instance = Some(s.instance.clone());
    ui.app.apply_status(s.clone());
    ui.app.open_software_mode();
    s.revision += 1;
    ui.app.apply_status(s.clone());
    ui.click(DEMO); // The confirmation has gone stale and remains disabled.
    assert!(ui.next_job().is_none());
    assert!(matches!(
        ui.app.software_mode_dialog,
        Some(Dialog(Page::Choose(_), Intent::Select, _))
    ));
    ui.click(CANCEL);
    s.mock = false;
    ui.app.apply_status(s);
    ui.app.open_software_mode();
    let out = ui.draw(vec![]);
    assert!(Studio::find(&out, DEMO).is_none());
    assert!(Studio::find(&out, LOCAL).is_none());
    ui.click(FALLBACK);
    assert!(ui.app.safe_canvas.is_open());
    assert!(ui.next_job().is_none());
}

#[test]
fn online_status_menu_confirms_demo_only_after_the_worker_reports_it() {
    let mut ui = Studio::new();
    let mut s = known("old", false);
    s.daemon_version = Some(vk_core::VERSION.into());
    ui.app.software_owned_instance = Some(s.instance.clone());
    ui.app.apply_status(s);
    ui.click_match(|s| s == "版本 / 诊断" || s.starts_with("Studio "));
    ui.click("选择软件预览或样例演练…");
    ui.click(DEMO);
    let Some(Job::SwitchSoftwareMode(plan)) = ui.next_job() else {
        panic!("the version menu should offer the guarded software switch");
    };
    let Origin::Mock(from) = plan.source else {
        panic!("lost the confirmed source");
    };
    assert_eq!(
        (from.instance.as_str(), from.revision, plan.mode),
        ("old", 7, Mode::Demo)
    );
    assert!(Studio::find(&ui.draw(vec![]), "已确认后台处于「样例数据演练」。").is_none());
    ui.backend
        .try_send(Output::SoftwareModeResult(Ok(Box::new(known("new", true)))))
        .ok()
        .unwrap();
    assert!(Studio::find(&ui.draw(vec![]), "已确认后台处于「样例数据演练」。").is_some());
    assert!(ui.app.state.as_ref().unwrap().demo);
    assert!(ui.next_job().is_none());
}

#[test]
fn version_menu_restart_can_cancel_then_restarts_the_same_mode_and_keeps_the_new_owner() {
    let mut ui = Studio::new();
    let menu = |s: &str| s == "版本 / 诊断" || s.starts_with("Studio ");
    let mut before = known("old", true);
    before.daemon_version = Some(vk_core::VERSION.into());
    ui.app.software_owned_instance = Some(before.instance.clone());
    ui.app.apply_status(before);
    for action in [CANCEL, RESTART] {
        ui.click_match(menu);
        ui.click(RESTART_ENTRY);
        assert!(ui.next_job().is_none());
        ui.click(action);
        if action == CANCEL {
            assert!(ui.app.software_mode_dialog.is_none());
            assert!(ui.next_job().is_none());
        }
    }
    let Some(Job::SwitchSoftwareMode(plan)) = ui.next_job() else {
        panic!("confirmed restart must use the existing managed transition");
    };
    let Origin::Mock(from) = plan.source else {
        panic!("restart lost its confirmed software origin");
    };
    assert_eq!(
        (from.instance.as_str(), from.revision, from.mode, plan.mode),
        ("old", 7, Mode::Demo, Mode::Demo)
    );
    assert!(ui.next_job().is_none());
    let success = "已重启并确认后台处于「样例数据演练」。";
    assert!(Studio::find(&ui.draw(vec![]), success).is_none());
    let mut fresh = known("new", true);
    fresh.daemon_version = Some(vk_core::VERSION.into());
    ui.backend
        .try_send(Output::SoftwareModeResult(Ok(Box::new(fresh))))
        .ok()
        .unwrap();
    assert!(Studio::find(&ui.draw(vec![]), success).is_some());
    assert_eq!(ui.app.software_owned_instance.as_deref(), Some("new"));
    ui.click("关闭");
    ui.click_match(menu);
    ui.click(RESTART_ENTRY);
    assert!(matches!(
        &ui.app.software_mode_dialog,
        Some(Dialog(Page::Choose(Origin::Mock(from)), Intent::Restart, _))
            if from.instance == "new"
    ));
    assert!(ui.next_job().is_none());
}

#[test]
fn version_menu_restart_does_nothing_to_an_external_mock_and_offers_offline_canvas() {
    let mut ui = Studio::new();
    let mut outside = known("opened-outside-studio", false);
    outside.daemon_version = Some(vk_core::VERSION.into());
    ui.app.apply_status(outside);
    let menu = |s: &str| s == "版本 / 诊断" || s.starts_with("Studio ");
    ui.click_match(menu);
    assert!(Studio::find(&ui.draw(vec![]), UNOWNED_RESTART).is_some());
    ui.click(RESTART_ENTRY);
    assert!(ui.app.software_mode_dialog.is_none());
    assert!(ui.next_job().is_none());
    let choose = "选择软件预览或样例演练…";
    if Studio::find(&ui.draw(vec![]), choose).is_none() {
        ui.click_match(menu);
    }
    ui.click(choose);
    ui.click(FALLBACK);
    assert!(ui.app.safe_canvas.is_open());
    assert!(ui.next_job().is_none());
}

#[test]
fn version_menu_restart_cannot_confirm_with_unsaved_or_different_current_state() {
    for reason in 0..4 {
        let mut ui = Studio::new();
        let mut current = known("old", false);
        current.daemon_version = Some(vk_core::VERSION.into());
        ui.app.software_owned_instance = Some(current.instance.clone());
        ui.app.apply_status(current.clone());
        ui.click_match(|s| s == "版本 / 诊断" || s.starts_with("Studio "));
        ui.click(RESTART_ENTRY);
        match reason {
            0 => current.persisted = false,
            1 => current.revision += 1,
            2 => current.config.display.flip ^= true,
            _ => current.instance = "different".into(),
        }
        ui.app.apply_status(current);
        ui.click(RESTART);
        assert!(matches!(
            ui.app.software_mode_dialog,
            Some(Dialog(Page::Choose(_), Intent::Restart, _))
        ));
        assert!(ui.next_job().is_none());
        ui.click(CANCEL);
        assert!(ui.app.software_mode_dialog.is_none());
    }
}

#[test]
fn managed_handoff_restarts_either_software_mode_once_and_verifies_new_child() {
    for demo in [false, true] {
        let from = known("old", demo);
        let wanted = Mode::reported(&from).unwrap();
        let mut io = Script {
            status: [
                observed(from.clone()),
                Ok(None),
                observed(known("new", demo)),
            ]
            .into(),
            ..Script::owned("old")
        };
        let reached = run(plan(current(&from), wanted), &mut io).unwrap();
        assert_eq!((reached.instance.as_str(), reached.demo), ("new", demo));
        assert!(io.ownership("old") == ChildState::Unknown);
        assert!(io.ownership("new") == ChildState::Running);
        assert_eq!(
            io.calls,
            [
                Call::Read,
                Call::Retire(from.revision),
                Call::Read,
                Call::Launch(wanted),
                Call::Read,
            ]
        );
    }
}

#[test]
fn unreadable_status_after_retiring_does_not_assume_the_old_process_is_gone() {
    let from = known("old", false);
    let mut io = Script {
        status: [observed(from.clone()), Err(Fault::EndpointUnknown)].into(),
        ..Script::owned(&from.instance)
    };
    assert_eq!(
        run(plan(current(&from), Mode::Demo), &mut io).unwrap_err(),
        Fault::QuitTimeout
    );
    assert_eq!(
        io.calls,
        [Call::Read, Call::Retire(from.revision), Call::Read]
    );
}

#[test]
fn matching_state_from_another_profile_or_an_unowned_backend_never_authorizes_quit() {
    let s = known("old", false);
    for mut io in [
        Script::default(),
        Script {
            active_profile: 1,
            ..Script::owned(&s.instance)
        },
        Script {
            exited: true,
            ..Script::owned(&s.instance)
        },
    ] {
        // Even a normal software status matching all configuration fields is
        // not an ownership receipt for this profile/child.
        io.status.push_back(observed(s.clone()));
        assert_eq!(
            run(plan(current(&s), Mode::Demo), &mut io).unwrap_err(),
            Fault::Unowned
        );
        assert!(io.calls.is_empty());
    }
}

#[test]
fn another_daemon_cannot_be_adopted_and_absent_listener_does_not_prove_child_exit() {
    let mut io = Script {
        status: [Ok(None), observed(known("externally-started", true))].into(),
        ..Script::default()
    };
    assert_eq!(
        run(plan(Origin::Offline, Mode::Demo), &mut io).unwrap_err(),
        Fault::StartUnconfirmed
    );
    assert_eq!(io.calls, [Call::Read, Call::Launch(Mode::Demo), Call::Read]);

    let from = known("old", false);
    let mut io = Script {
        status: std::iter::once(observed(from.clone()))
            .chain((0..WAIT_TRIES).map(|_| Ok(None)))
            .collect(),
        exits_when_listener_disappears: false,
        ..Script::owned(&from.instance)
    };
    assert_eq!(
        run(plan(current(&from), Mode::Demo), &mut io).unwrap_err(),
        Fault::QuitTimeout
    );
    assert!(!io.calls.iter().any(|call| matches!(call, Call::Launch(_))));
}

#[test]
fn online_external_software_offers_only_the_nondisruptive_fallback() {
    let mut ui = Studio::new();
    ui.app.apply_status(known("externally-started", false));
    ui.app.open_software_mode();
    let out = ui.draw(vec![]);
    assert!(Studio::find(&out, DEMO).is_none());
    assert!(Studio::find(&out, LOCAL).is_none());
    ui.click(FALLBACK);
    assert!(ui.app.safe_canvas.is_open());
    assert!(ui.next_job().is_none());
}

#[test]
fn child_fixture_holds_its_lifetime_pipe() {
    if std::env::var_os("VK_MODE_TEST_HANDLE_CHILD").is_some() {
        use std::io::Read as _;
        let _ = std::io::stdin().read(&mut [0u8; 1]);
    }
}

#[test]
fn live_os_child_handle_is_not_a_witness_for_another_profile_or_instance() {
    use std::process::{Command, Stdio};

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "ui::mode_selection::tests::child_fixture_holds_its_lifetime_pipe",
        ])
        .env("VK_MODE_TEST_HANDLE_CHILD", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let lifetime = child.stdin.take().unwrap();
    let profile = PathBuf::from("owned.toml");
    let mut managed = ManagedChild(Some(Owned {
        profile: profile.clone(),
        instance: "launch-issued".into(),
        child,
        observation: None,
    }));
    assert!(managed.ownership(&profile, "launch-issued") == ChildState::Running);
    assert!(
        managed.ownership(Path::new("separately-selected.toml"), "launch-issued")
            == ChildState::Unknown
    );
    assert!(managed.ownership(&profile, "different") == ChildState::Unknown);
    // Only this synthetic child exits when we close its ordinary stdin pipe.
    drop(lifetime);
    assert!(managed.0.as_mut().unwrap().child.wait().unwrap().success());
    assert!(managed.ownership(&profile, "launch-issued") == ChildState::Exited);
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn owned_watch_rejection_releases_only_its_pipe_and_does_not_stop_the_child() {
    use std::process::{Command, Stdio};
    for failure in [
        "startup_failed",
        "cancelled",
        "profile",
        "wrong_status",
        "not_demo",
        "ok",
    ] {
        #[cfg(target_os = "linux")]
        let mut cmd = {
            let mut cmd = Command::new("/bin/sh");
            cmd.args(["-c", "read -r line || :; exit 0"]);
            cmd
        };
        #[cfg(windows)]
        let mut cmd = {
            let mut cmd = Command::new("cmd.exe");
            cmd.args(["/d", "/q", "/c", "set /p hold= >NUL & exit /b 0"]);
            cmd
        };
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let lifetime = child.stdin.take().unwrap();
        let mut managed = ManagedChild(Some(Owned {
            profile: PathBuf::from("selected.toml"),
            instance: "same-launch".into(),
            child,
            observation: None,
        }));
        let lease = lifecycle::Lease::default();
        if failure == "cancelled" {
            lease.stop(StopReason::OptedOut);
        }
        let profile = if failure == "profile" {
            "other.toml"
        } else {
            "selected.toml"
        };
        let status = known(
            if failure == "wrong_status" {
                "other-instance"
            } else {
                "same-launch"
            },
            failure != "not_demo",
        );
        managed.finish_observation(
            Path::new(profile),
            "same-launch",
            lease.clone(),
            (failure != "startup_failed").then_some(&status),
        );
        let admitted = failure == "ok";
        let owned = managed.0.as_mut().unwrap();
        assert_eq!(owned.observation.is_some(), admitted, "{failure}");
        assert_eq!(owned.child.stdout.is_some(), admitted, "{failure}");
        assert_eq!(lease.active(), admitted, "{failure}");
        assert!(
            owned.child.try_wait().unwrap().is_none(),
            "only drop the observation pipe"
        );
        if admitted {
            // A late failure for an unrelated launch must not close this
            // already admitted child's pipe or remove its observation.
            let other = lifecycle::Lease::default();
            managed.finish_observation(Path::new(profile), "another-launch", other.clone(), None);
            assert!(!other.active());
            assert!(managed.0.as_ref().unwrap().child.stdout.is_some());
        }
        drop(lifetime);
        assert!(managed.0.as_mut().unwrap().child.wait().unwrap().success());
    }
}
