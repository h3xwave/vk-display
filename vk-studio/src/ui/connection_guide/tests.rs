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
        }
    }

    fn draw(&mut self, events: Vec<egui::Event>, modifiers: egui::Modifiers) -> egui::FullOutput {
        self.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(700., 540.),
                )),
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
