use super::super::{App, Job, Output, View, Visual, tests::state};
use super::*;
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    time::Instant,
};
use vk_core::ipc::{DeviceCensus, Request};

fn reported(parents: usize, hid: usize, bulk: usize, libusb0: usize, generic: usize) -> State {
    let mut s = state("guide", 3);
    s.mock = false;
    s.doctor.census(DeviceCensus {
        parents,
        hid,
        bulk,
        libusb0,
        generic,
    });
    s
}

#[test]
fn no_device_driver_unconfirmed_and_possible_generic_descriptor_are_distinct() {
    let missing = reported(0, 0, 0, 0, 0);
    assert_eq!(next_step(Some(&missing)), NextStep::NoDevice);
    assert!(NextStep::NoDevice.instruction().contains("USB 数据线"));

    let driver = reported(1, 1, 1, 0, 0);
    assert_eq!(next_step(Some(&driver)), NextStep::DriverUnconfirmed);
    assert!(
        NextStep::DriverUnconfirmed
            .instruction()
            .contains("唯一 MI_03")
    );

    let generic = reported(0, 0, 0, 0, 1);
    assert_eq!(next_step(Some(&generic)), NextStep::DescriptorUnknown);
    let ambiguous = reported(2, 1, 1, 0, 0);
    assert_eq!(next_step(Some(&ambiguous)), NextStep::Unknown);
}

#[test]
fn process_evidence_is_independent_of_report_copy_and_cannot_turn_a_scan_error_into_a_match() {
    let mut s = reported(1, 1, 1, 1, 0);
    s.doctor.levels.official = CheckLevel::Blocked;
    s.doctor.official = "官方进程冲突或无法核对：MythCool is running; stopped before further device writes。旧版文案。".into();
    assert_eq!(next_step(Some(&s)), NextStep::OfficialUnconfirmed);
    s.doctor.connection_evidence = Some(ConnectionEvidence::OfficialProcessObserved);
    s.doctor.official = "Synthetic localized display copy without a process name".into();
    assert_eq!(next_step(Some(&s)), NextStep::OfficialObserved);
    assert!(
        NextStep::OfficialObserved
            .instruction()
            .contains("是否仍在运行")
    );

    s.doctor.levels.official = CheckLevel::Pending;
    assert_eq!(next_step(Some(&s)), NextStep::Unknown);
    s.device_fault = Some("blocked".into());
    s.device = "Synthetic live guard summary without a process name".into();
    assert_eq!(next_step(Some(&s)), NextStep::OfficialObserved);
    s.doctor.connection_evidence = None;
    s.device = "已暂停：MythCool is running; stopped before further device writes".into();
    assert_eq!(next_step(Some(&s)), NextStep::OfficialUnconfirmed);

    s.device_fault = Some("busy".into());
    assert_eq!(next_step(Some(&s)), NextStep::AnotherInstance);
    assert!(
        NextStep::AnotherInstance
            .instruction()
            .contains("从其托盘正常退出")
    );
}

#[test]
fn an_old_complete_empty_summary_cannot_be_promoted_to_no_device() {
    let mut old = reported(0, 0, 0, 0, 0);
    old.doctor.connection_evidence = None;
    assert_eq!(next_step(Some(&old)), NextStep::Unknown);
    old.doctor.connection_evidence = Some(ConnectionEvidence::Unknown);
    assert_eq!(next_step(Some(&old)), NextStep::Unknown);
    old.doctor.connection_evidence = Some(ConnectionEvidence::NoMatchingDevice);
    old.doctor.usb = "Localized text made independent of the parsed status".into();
    assert_eq!(next_step(Some(&old)), NextStep::NoDevice);
}

#[test]
fn old_partial_or_demo_data_and_cached_success_are_not_a_ready_device() {
    assert_eq!(next_step(None), NextStep::Offline);
    let old = state("legacy", 1);
    assert_eq!(next_step(Some(&old)), NextStep::Unknown);

    let mut s = reported(0, 0, 0, 0, 0);
    s.doctor.census_unavailable("not enumerated");
    assert_eq!(next_step(Some(&s)), NextStep::Unknown);
    let mut s = reported(1, 1, 1, 1, 0);
    s.doctor.levels.official = CheckLevel::Ready;
    assert_eq!(next_step(Some(&s)), NextStep::ChecksReady);
    assert!(
        NextStep::ChecksReady
            .instruction()
            .contains("不表示面板已点亮")
    );
    s.device_fault = Some("cooldown".into());
    assert_eq!(next_step(Some(&s)), NextStep::Unknown);
    s.demo = true;
    assert_eq!(next_step(Some(&s)), NextStep::Demo);
}

struct DevicePage {
    app: App,
    ctx: egui::Context,
    jobs: mpsc::Receiver<Job>,
    backend: mpsc::SyncSender<Output>,
    size: egui::Vec2,
}

impl DevicePage {
    fn new() -> Self {
        let (tx, jobs) = mpsc::sync_channel(8);
        let (backend, read) = mpsc::sync_channel(4);
        let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
        app.view = View::Device;
        let ctx = egui::Context::default();
        Paint::from(true, 0).apply(&ctx, true);
        Self {
            app,
            ctx,
            jobs,
            backend,
            size: egui::vec2(700., 540.),
        }
    }

    fn draw(&mut self, events: Vec<egui::Event>, modifiers: egui::Modifiers) -> egui::FullOutput {
        self.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)),
                focused: true,
                events,
                modifiers,
                ..Default::default()
            },
            |ctx| self.app.draw_workspace(ctx),
        )
    }

    fn tick(&mut self) -> egui::FullOutput {
        self.draw(vec![], egui::Modifiers::NONE)
    }

    fn position(out: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
        out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                let r = egui::Rect::from_min_size(t.pos, t.galley.size());
                let visible = shape.clip_rect.expand(0.5).contains_rect(r);
                visible.then_some(r.center())
            }
            _ => None,
        })
    }

    fn click(&mut self, label: &str) {
        self.tick();
        let pos = Self::position(&self.tick(), label).unwrap_or_else(|| panic!("missing {label}"));
        let pointer = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        self.draw(
            vec![
                egui::Event::PointerMoved(pos),
                pointer(true),
                pointer(false),
            ],
            egui::Modifiers::NONE,
        );
    }

    fn key(&mut self, key: egui::Key, modifiers: egui::Modifiers) {
        let event = |pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        };
        self.draw(vec![event(true), event(false)], modifiers);
    }

    fn assert_only_existing_reads(&self) {
        assert!(self.jobs.try_iter().all(|job| matches!(
            job,
            Job::WakePreview | Job::Request(Request::SensorPage { .. })
        )));
    }

    fn expect(&mut self, step: NextStep) {
        let out = self.tick();
        assert!(self.app.connection_guide.is_open());
        assert!(
            Self::position(&out, step.title()).is_some(),
            "missing {:?}",
            step
        );
        assert!(Self::position(&out, SKIP).is_some());
    }
}

#[test]
fn device_page_can_open_skip_reopen_and_escape_without_sending_commands() {
    let mut ui = DevicePage::new();
    // The first Device frame may gate the pre-existing preview worker. The
    // guide itself must add no jobs while the backend is offline.
    ui.tick();
    ui.assert_only_existing_reads();
    ui.app.draft.display.flip = true;
    let draft = ui.app.draft.clone();

    ui.click(OPEN);
    ui.expect(NextStep::Offline);
    ui.click(SKIP);
    assert!(!ui.app.connection_guide.is_open());
    ui.click(OPEN);
    ui.expect(NextStep::Offline);
    ui.key(egui::Key::Escape, egui::Modifiers::NONE);
    assert!(!ui.app.connection_guide.is_open());
    assert_eq!(ui.app.view, View::Device);
    assert_eq!(ui.app.draft, draft);
    assert!(ui.app.draft_base.is_none() && ui.app.pending_since.is_none());
    assert!(ui.jobs.try_recv().is_err());
}

#[test]
fn open_guide_tracks_existing_reports_and_blocks_undo_and_extra_reads() {
    let mut ui = DevicePage::new();
    let s = reported(0, 0, 0, 0, 0);
    let saved = s.config.clone();
    ui.app.apply_status(s);
    ui.app.sensor_refresh = Some(Instant::now());
    ui.app.draft.display.flip = true;
    let draft = ui.app.draft.clone();
    ui.app
        .history
        .record(Visual::of(&saved), &draft, false, Instant::now());

    ui.click(OPEN);
    ui.expect(NextStep::NoDevice);
    ui.app.sensor_refresh = None;
    ui.key(egui::Key::Z, egui::Modifiers::COMMAND);
    assert_eq!(ui.app.draft, draft);
    assert!(ui.app.history.available(false));
    assert!(ui.app.pending_since.is_none());
    assert!(
        ui.app.sensor_refresh.is_none(),
        "no extra sensor page while open"
    );

    ui.backend
        .try_send(Output::Ack(Box::new(reported(1, 1, 1, 0, 0))))
        .ok()
        .unwrap();
    ui.expect(NextStep::DriverUnconfirmed);
    let mut check = reported(1, 1, 1, 1, 0);
    check.doctor.levels.official = CheckLevel::Blocked;
    check.doctor.official = "readable summary; not a wire discriminator".into();
    ui.backend
        .try_send(Output::Ack(Box::new(check.clone())))
        .ok()
        .unwrap();
    ui.expect(NextStep::OfficialUnconfirmed);
    check.doctor.connection_evidence = Some(ConnectionEvidence::OfficialProcessObserved);
    ui.backend
        .try_send(Output::Ack(Box::new(check)))
        .ok()
        .unwrap();
    ui.expect(NextStep::OfficialObserved);
    let mut conflict = reported(1, 1, 1, 1, 0);
    conflict.device_fault = Some("busy".into());
    ui.backend
        .try_send(Output::Ack(Box::new(conflict)))
        .ok()
        .unwrap();
    ui.expect(NextStep::AnotherInstance);
    ui.backend.try_send(Output::Offline).ok().unwrap();
    ui.expect(NextStep::Offline);
    ui.assert_only_existing_reads();
}

const TARGET: Target = Target::from_hash(0x1248);

impl DevicePage {
    fn next_job(&self) -> Option<Job> {
        self.jobs.try_iter().find(|job| {
            !matches!(
                job,
                Job::WakePreview | Job::Request(Request::SensorPage { .. })
            )
        })
    }

    fn task(&self) -> Task {
        let Some(Job::ConnectScreen(task)) = self.next_job() else {
            panic!("expected a connection guide request");
        };
        assert!(self.next_job().is_none(), "only one action per click");
        task
    }

    fn complete(&mut self, reply: Reply) {
        self.backend
            .try_send(Output::ConnectionResult(reply))
            .ok()
            .unwrap();
        self.tick();
    }

    fn checked(&mut self, result: Check) {
        self.click(CHECK);
        let task = self.task();
        assert!(task.confirmed.is_none());
        assert!(Self::position(&self.tick(), START).is_none());
        let reply = task.execute(
            &self.app.path,
            |_| result,
            |_, _| panic!("check must not launch"),
        );
        self.complete(reply);
        self.tick();
        assert!(self.next_job().is_none());
    }

    fn ready() -> Self {
        let mut s = Self::new();
        s.click(OPEN);
        s.checked(Check::Ready { target: TARGET });
        assert!(Self::position(&s.tick(), START).is_some());
        s
    }
}

#[test]
fn offline_entry_then_check_and_explicit_confirmation_bind_one_target_once() {
    let mut ui = DevicePage::new();
    ui.app.view = View::Canvas;
    ui.click("连接实体副屏…");
    ui.expect(NextStep::Offline);
    assert!(ui.next_job().is_none());
    ui.checked(Check::Ready { target: TARGET });
    assert!(ui.next_job().is_none());
    ui.click(START);
    let task = ui.task();
    assert_eq!(task.confirmed, Some(TARGET));
    ui.key(egui::Key::Escape, egui::Modifiers::NONE);
    assert!(matches!(ui.app.connection_guide.0, Some(Page::Starting(_))));
    assert!(DevicePage::position(&ui.tick(), START).is_none());
    let reply = task.execute(
        &ui.app.path,
        |_| panic!("must use guarded launch"),
        |profile, target| {
            assert_eq!(target, TARGET);
            assert_eq!(profile, ui.app.path);
            Ok(Box::new(reported(1, 1, 1, 1, 0)))
        },
    );
    ui.complete(reply);
    assert!(ui.app.online);
    assert!(matches!(ui.app.connection_guide.0, Some(Page::Started(_))));
    assert!(ui.app.software_owned_instance.is_none());
    assert!(ui.next_job().is_none());
}

#[test]
fn missing_confirmation_reply_offers_rehearsal_without_retrying() {
    let mut ui = DevicePage::ready();
    ui.click(START);
    drop(ui.task());
    let Some(Page::Starting(attempt)) = &mut ui.app.connection_guide.0 else {
        unreachable!()
    };
    Arc::get_mut(attempt).unwrap().requested -= Duration::from_secs(60);
    ui.tick();
    assert!(matches!(
        ui.app.connection_guide.0,
        Some(Page::Blocked(Blocker::RecheckRequired))
    ));
    ui.click(LOCAL);
    assert!(ui.app.touch_preview.is_open());
    assert!(ui.next_job().is_none());
}

#[test]
fn blocked_probe_reports_action_and_allows_demo_without_usb_or_retirement() {
    for reason in [
        Blocker::NoDevice,
        Blocker::DriverUnconfirmed,
        Blocker::OfficialRunning,
        Blocker::OfficialUnknown,
        Blocker::OtherOwner,
        Blocker::DescriptorUnknown,
        Blocker::InventoryUnknown,
        Blocker::Ambiguous,
        Blocker::Unsupported,
        Blocker::InterfaceUnavailable,
        Blocker::RecheckRequired,
    ] {
        let mut ui = DevicePage::new();
        ui.click(OPEN);
        ui.checked(Check::Blocked { reason });
        let frame = ui.tick();
        assert!(
            DevicePage::position(&frame, &reason.to_string()).is_some(),
            "{reason:?}"
        );
        assert!(
            DevicePage::position(&frame, advice(reason)).is_some(),
            "{reason:?}"
        );
        assert!(DevicePage::position(&frame, START).is_none());
        ui.click(DEMO);
        assert!(matches!(ui.next_job(), Some(Job::SwitchSoftwareMode(_))));
        assert!(!ui.app.connection_guide.is_open());
        assert!(ui.next_job().is_none());
    }
}

#[test]
fn occupied_or_unverifiable_profile_can_rehearse_immediately_without_a_child() {
    for reason in [Blocker::ProfileBusy, Blocker::ProfileUnknown] {
        let mut ui = DevicePage::new();
        ui.click(OPEN);
        ui.checked(Check::Blocked { reason });
        let frame = ui.tick();
        assert!(DevicePage::position(&frame, &reason.to_string()).is_some());
        assert!(DevicePage::position(&frame, START).is_none());
        assert!(DevicePage::position(&frame, DEMO).is_none());
        ui.click(LOCAL);
        assert!(ui.app.touch_preview.is_open());
        assert!(ui.next_job().is_none());
    }
}

#[test]
fn compact_window_keeps_consent_separate_from_check_and_demo_accessible() {
    let mut ui = DevicePage::new();
    ui.click(OPEN);
    // Studio's minimum window, at 150% zoom.
    ui.size /= 1.5;
    ui.tick();
    let check = DevicePage::position(&ui.tick(), CHECK).unwrap();
    ui.checked(Check::Ready { target: TARGET });
    let frame = ui.tick();
    let start = DevicePage::position(&frame, START).unwrap();
    assert!(start.x - check.x > 120.);
    assert!(DevicePage::position(&frame, SKIP).is_some());
    assert!(DevicePage::position(&frame, LOCAL).is_some());
    ui.click(DEMO);
    assert!(matches!(ui.next_job(), Some(Job::SwitchSoftwareMode(_))));
    assert!(ui.next_job().is_none());
}

#[test]
fn existing_demo_returns_to_canvas_and_a_full_queue_never_retries() {
    let mut ui = DevicePage::new();
    let mut demo = state("running-demo", 5);
    demo.demo = true;
    ui.app.apply_status(demo);
    ui.click(OPEN);
    ui.click(DEMO);
    assert_eq!(ui.app.view, View::Canvas);
    assert!(ui.app.software_owned_instance.is_none());
    assert!(ui.next_job().is_none());

    let mut ui = DevicePage::ready();
    (ui.app.tx, ui.jobs) = mpsc::sync_channel(0);
    ui.click(START);
    assert!(matches!(ui.app.connection_guide.0, Some(Page::QueueBusy)));
    assert!(DevicePage::position(&ui.tick(), START).is_none());
    ui.click(LOCAL);
    assert!(ui.app.touch_preview.is_open());
    assert!(ui.next_job().is_none());
}

#[test]
fn late_result_cannot_arm_reopened_guide_or_cross_profile() {
    let mut ui = DevicePage::new();
    ui.click(OPEN);
    ui.click(CHECK);
    let late = ui.task().execute(
        &ui.app.path,
        |_| Check::Ready { target: TARGET },
        |_, _| unreachable!(),
    );
    ui.click(SKIP);
    ui.click(OPEN);
    ui.complete(late);
    assert!(DevicePage::position(&ui.tick(), START).is_none());
    ui.checked(Check::Ready { target: TARGET });
    ui.app.path = PathBuf::from("other-profile");
    ui.tick();
    assert!(matches!(
        ui.app.connection_guide.0,
        Some(Page::Blocked(Blocker::RecheckRequired))
    ));
    assert!(ui.next_job().is_none());
}

#[test]
fn stale_probe_dirty_draft_or_new_listener_require_a_new_check() {
    for cause in 0..3 {
        let mut ui = DevicePage::ready();
        match cause {
            0 => {
                let Some(Page::Ready(attempt, _)) = &mut ui.app.connection_guide.0 else {
                    unreachable!()
                };
                Arc::get_mut(attempt).unwrap().requested -= VALID_FOR;
            }
            1 => ui.app.draft_base = Some(super::super::DraftBase::Unloaded),
            _ => {
                ui.app.apply_status(reported(1, 1, 1, 1, 0));
                // Even if the listener disappears again in this same frame.
                ui.app.online = false;
            }
        }
        assert!(DevicePage::position(&ui.tick(), START).is_none());
        assert!(ui.next_job().is_none());
    }
}

#[test]
fn cancel_esc_or_new_check_discards_consent_and_does_not_retry() {
    for cancel in 0..3 {
        let mut ui = DevicePage::ready();
        match cancel {
            0 => ui.key(egui::Key::Escape, egui::Modifiers::NONE),
            1 => ui.click(SKIP),
            _ => ui.checked(Check::Blocked {
                reason: Blocker::NoDevice,
            }),
        }
        assert!(DevicePage::position(&ui.tick(), START).is_none());
        assert!(ui.next_job().is_none());
    }
    let mut ui = DevicePage::ready();
    ui.click(START);
    let reply = ui.task().execute(
        &ui.app.path,
        |_| unreachable!(),
        |_, _| Err(Blocker::OfficialRunning),
    );
    ui.complete(reply);
    assert!(matches!(
        ui.app.connection_guide.0,
        Some(Page::Blocked(Blocker::OfficialRunning))
    ));
    assert!(!ui.app.online);
    assert!(DevicePage::position(&ui.tick(), START).is_none());
    assert!(ui.next_job().is_none());
}

#[test]
fn real_or_unverified_backend_or_draft_gets_local_rehearsal_without_quitting() {
    for cause in 0..3 {
        let mut ui = DevicePage::new();
        match cause {
            0 => ui.app.apply_status(reported(1, 1, 1, 1, 0)),
            1 => ui.app.apply_status(state("external", 1)),
            _ => ui.app.draft_base = Some(super::super::DraftBase::Unloaded),
        }
        let before = ui.app.draft.clone();
        ui.click(OPEN);
        let frame = ui.tick();
        assert!(DevicePage::position(&frame, CHECK).is_none());
        assert!(DevicePage::position(&frame, START).is_none());
        ui.click(LOCAL);
        assert!(ui.app.touch_preview.is_open());
        assert!(!ui.app.connection_guide.is_open());
        assert_eq!(ui.app.draft, before);
        assert!(ui.next_job().is_none());
    }
}

#[test]
fn queued_confirm_requires_same_open_visit_profile_and_fresh_time_at_dispatch() {
    for cause in 0..3 {
        let mut ui = DevicePage::ready();
        if cause == 0 {
            let Some(Page::Ready(attempt, _)) = &mut ui.app.connection_guide.0 else {
                unreachable!()
            };
            Arc::get_mut(attempt).unwrap().requested -= VALID_FOR;
            // Construct the exact lagged request without sleeping in CI.
            let task = Task {
                attempt: Arc::downgrade(attempt),
                confirmed: Some(TARGET),
            };
            let reply = task.execute(&ui.app.path, |_| unreachable!(), |_, _| panic!("expired"));
            assert!(matches!(
                reply.result,
                Outcome::Started(Err(Blocker::RecheckRequired))
            ));
            continue;
        }
        ui.click(START);
        let task = ui.task();
        if cause == 1 {
            ui.app.view = View::Canvas;
            ui.tick();
        } else {
            ui.app.path = PathBuf::from("other-profile");
            ui.tick();
        }
        // The worker may still hold the original profile.
        let reply = task.execute(
            Path::new(""),
            |_| unreachable!(),
            |_, _| panic!("cancelled"),
        );
        assert!(matches!(
            reply.result,
            Outcome::Started(Err(Blocker::RecheckRequired))
        ));
    }
}

#[test]
fn same_frame_native_close_never_confirms_real_output() {
    let mut ui = DevicePage::ready();
    let pos = DevicePage::position(&ui.tick(), START).unwrap();
    let pointer = |pressed| egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    };
    ui.draw(
        vec![egui::Event::PointerMoved(pos), pointer(true)],
        egui::Modifiers::NONE,
    );
    let mut input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(700., 540.),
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
    assert!(!ui.app.connection_guide.is_open());
    assert!(ui.next_job().is_none());
}
