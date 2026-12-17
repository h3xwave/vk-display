use super::*;
use std::{cell::Cell, rc::Rc};

struct Mock {
    start_ok: bool,
    epoch: Cell<Option<u64>>,
    current: Cell<PlanId>,
    list_error: Cell<Option<u32>>,
    has_target: Cell<bool>,
    lose_on_list: Cell<bool>,
    write_error: Cell<Option<u32>>,
    update_current: bool,
    reads: Cell<u32>,
    writes: Rc<Cell<u32>>,
    last: Cell<Option<PlanId>>,
}

impl Default for Mock {
    fn default() -> Self {
        Self {
            start_ok: true,
            epoch: Cell::new(Some(1)),
            current: Cell::new(1),
            list_error: Cell::new(None),
            has_target: Cell::new(true),
            lose_on_list: Cell::new(false),
            write_error: Cell::new(None),
            update_current: true,
            reads: Cell::new(0),
            writes: Rc::default(),
            last: Cell::new(None),
        }
    }
}

impl Adapter for Mock {
    fn start(&mut self) -> bool {
        self.start_ok
    }
    fn epoch(&self) -> Option<u64> {
        self.epoch.get()
    }
    fn eligible(&self) -> Option<u64> {
        self.epoch()
    }
    fn current(&self) -> Result<PlanId> {
        self.reads.set(self.reads.get() + 1);
        Ok(self.current.get())
    }
    fn plans(&self) -> Result<Vec<Plan>> {
        if self.lose_on_list.get() {
            self.epoch.set(None);
        }
        if let Some(code) = self.list_error.get() {
            return Err(code);
        }
        let mut plans = vec![Plan {
            id: 1,
            name: "测试计划".into(),
        }];
        if self.has_target.get() {
            plans.push(Plan {
                id: 2,
                name: "测试计划".into(),
            });
        }
        Ok(plans)
    }
    fn activate(&self, id: PlanId) -> Result<()> {
        self.last.set(Some(id));
        self.writes.set(self.writes.get() + 1);
        if let Some(code) = self.write_error.get() {
            return Err(code);
        }
        if self.update_current {
            self.current.set(id);
        }
        Ok(())
    }
}

pub(super) fn panel() -> (Panel, Rc<Cell<u32>>) {
    let fake = Mock::default();
    let writes = Rc::clone(&fake.writes);
    (
        Panel {
            model: Model::default(),
            adapter: Box::new(fake),
        },
        writes,
    )
}

fn prepared(m: &mut Model, fake: &mut Mock) {
    m.reload(fake);
    m.target = Some(2);
    m.prepare();
    assert!(m.confirmation.is_some());
}

#[test]
fn power_plan_only_one_explicit_current_confirmation_can_write_the_chosen_id() {
    let mut m = Model::default();
    let mut fake = Mock::default();
    m.commit(&fake);
    assert_eq!(fake.reads.get(), 0);
    prepared(&mut m, &mut fake);
    assert_eq!(fake.writes.get(), 0);
    m.commit(&fake);
    m.commit(&fake);
    assert_eq!(fake.writes.get(), 1);
    assert_eq!(fake.last.get(), Some(2));
    assert_eq!(m.notice, Some(Notice::Applied));
    assert!(m.snapshot.is_none() && m.target.is_none());
}

#[test]
fn power_plan_guard_blocks_unknown_reconnect_changed_current_and_vanished_target() {
    let mut m = Model::default();
    let mut fake = Mock {
        start_ok: false,
        ..Mock::default()
    };
    m.reload(&mut fake);
    assert_eq!(m.notice, Some(Notice::Ineligible));
    assert_eq!(fake.reads.get(), 0);
    fake.start_ok = true;
    fake.epoch.set(None);
    m.reload(&mut fake);
    assert_eq!(fake.reads.get(), 0);

    fake.epoch.set(Some(1));
    prepared(&mut m, &mut fake);
    fake.epoch.set(Some(2));
    m.synchronize(&fake);
    m.commit(&fake);
    assert_eq!(m.notice, Some(Notice::Ineligible));
    assert_eq!(fake.writes.get(), 0);

    prepared(&mut m, &mut fake);
    fake.current.set(17);
    m.commit(&fake);
    assert_eq!(m.notice, Some(Notice::ListChanged));
    assert_eq!(fake.writes.get(), 0);

    fake.current.set(1);
    prepared(&mut m, &mut fake);
    fake.has_target.set(false);
    m.commit(&fake);
    assert_eq!(m.notice, Some(Notice::ListChanged));
    assert_eq!(fake.writes.get(), 0);

    fake.has_target.set(true);
    prepared(&mut m, &mut fake);
    fake.lose_on_list.set(true);
    m.commit(&fake);
    assert_eq!(m.notice, Some(Notice::Ineligible));
    assert_eq!(fake.writes.get(), 0);
}

#[test]
fn power_plan_reports_windows_failure_or_readback_mismatch_without_retry_or_rollback() {
    let mut m = Model::default();
    let mut fake = Mock {
        update_current: false,
        ..Mock::default()
    };
    fake.list_error.set(Some(13));
    m.reload(&mut fake);
    assert_eq!(m.notice, Some(Notice::ReadError(13)));
    fake.list_error.set(None);
    prepared(&mut m, &mut fake);
    fake.write_error.set(Some(5));
    m.commit(&fake);
    m.commit(&fake);
    assert_eq!(m.notice, Some(Notice::WriteError(5)));
    assert_eq!(fake.writes.get(), 1);

    fake.write_error.set(None);
    prepared(&mut m, &mut fake);
    m.commit(&fake);
    assert_eq!(m.notice, Some(Notice::Unverified));
    assert_eq!(fake.current.get(), 1);
    assert_eq!(fake.writes.get(), 2);
}

fn locate(s: &egui::Shape, label: &str) -> Option<egui::Pos2> {
    match s {
        egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos + t.galley.size() / 2.),
        egui::Shape::Vec(parts) => parts.iter().find_map(|s| locate(s, label)),
        _ => None,
    }
}

#[test]
fn power_plan_studio_panel_renders_current_target_cancel_and_only_commits_through_confirm() {
    let mut m = Model::default();
    let mut fake = Mock::default();
    let ctx = egui::Context::default();
    let time = Cell::new(0.);
    let frame = |m: &mut Model, fake: &mut Mock, events| {
        time.set(time.get() + 0.33);
        ctx.run(
            egui::RawInput {
                time: Some(time.get()),
                focused: true,
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| m.draw(ui, fake));
            },
        )
    };
    let seek = |m: &mut Model, fake: &mut Mock, label| {
        frame(m, fake, vec![])
            .shapes
            .iter()
            .find_map(|s| locate(&s.shape, label).filter(|p| s.clip_rect.contains(*p)))
    };
    let click = |m: &mut Model, fake: &mut Mock, label| {
        let pos = seek(m, fake, label).unwrap_or_else(|| panic!("missing visible action {label}"));
        let button = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        frame(m, fake, vec![egui::Event::PointerMoved(pos), button(true)]);
        frame(m, fake, vec![button(false)]);
    };
    frame(&mut m, &mut fake, vec![]);
    click(&mut m, &mut fake, "Windows 电源计划（本机手动）");
    assert_eq!(fake.reads.get(), 0);
    click(&mut m, &mut fake, "读取 Windows 电源计划");
    assert!(seek(&mut m, &mut fake, "当前：1 · 测试计划").is_some());
    click(&mut m, &mut fake, "请选择");
    click(&mut m, &mut fake, "2 · 测试计划");
    click(&mut m, &mut fake, "准备切换");
    assert!(seek(&mut m, &mut fake, "切换为：2 · 测试计划？").is_some());
    click(&mut m, &mut fake, "取消");
    assert_eq!(fake.writes.get(), 0);
    let prepare_at = seek(&mut m, &mut fake, "准备切换").unwrap();
    click(&mut m, &mut fake, "准备切换");
    let press = |pressed| egui::Event::PointerButton {
        pos: prepare_at,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    };
    // The first click must not place its confirmation on the same hot zone.
    frame(&mut m, &mut fake, vec![press(true)]);
    frame(&mut m, &mut fake, vec![press(false)]);
    assert_eq!(fake.writes.get(), 0);
    click(&mut m, &mut fake, "确认切换 Windows 电源计划");
    assert_eq!(fake.last.get(), Some(2));
    assert_eq!(fake.writes.get(), 1);
    assert!(
        seek(
            &mut m,
            &mut fake,
            "已读回并确认切换。要还原，请重新读取并手动选择原计划。"
        )
        .is_some()
    );
}

#[test]
fn power_plan_real_compact_device_view_discards_confirmation_on_navigation_and_offline() {
    use crate::ui::{App, Output, Paint, View, tests::state};
    use std::{path::PathBuf, sync::mpsc, time::Instant};

    const TITLE: &str = "Windows 电源计划（本机手动）";
    const READ: &str = "读取 Windows 电源计划";
    const CONFIRM: &str = "确认切换 Windows 电源计划";
    let (send, jobs) = mpsc::sync_channel(16);
    let (backend, receive) = mpsc::sync_channel(4);
    let mut app = App::new(send, receive, Default::default(), PathBuf::new(), None);
    let (panel, writes) = panel();
    app.power_plan = Some(panel);
    let mut status = state("power-plan-fixture", 8);
    // Same operational page but no simulated sensor-page request while this fixture scrolls.
    status.sample_stale = true;
    app.apply_status(status.clone());

    let ctx = egui::Context::default();
    Paint::from(true, 0).apply(&ctx, true);
    let time = Cell::new(0.);
    let draw = |app: &mut App, events| {
        time.set(time.get() + 0.13);
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(700., 540.),
                )),
                time: Some(time.get()),
                focused: true,
                events,
                ..Default::default()
            },
            |ctx| app.draw_workspace(ctx),
        )
    };
    let seek_now = |app: &mut App, label| {
        draw(app, vec![])
            .shapes
            .iter()
            .find_map(|s| locate(&s.shape, label).filter(|p| s.clip_rect.contains(*p)))
    };
    let click_at = |app: &mut App, pos| {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        draw(app, vec![egui::Event::PointerMoved(pos), button(true)]);
        draw(app, vec![button(false)]);
    };
    let click = |app: &mut App, label| {
        let pos = seek_now(app, label).unwrap_or_else(|| panic!("missing visible action: {label}"));
        click_at(app, pos);
    };
    let seek_down = |app: &mut App, label| {
        for _ in 0..20 {
            if let Some(pos) = seek_now(app, label) {
                return pos;
            }
            draw(
                app,
                vec![
                    egui::Event::PointerMoved(egui::pos2(450., 365.)),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0., -310.),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        panic!("Device scroll did not reach: {label}");
    };
    let read_and_prepare = |app: &mut App| {
        let read = seek_down(app, READ);
        click_at(app, read);
        let choose = seek_down(app, "请选择");
        click_at(app, choose);
        click(app, "2 · 测试计划");
        let prepare = seek_down(app, "准备切换");
        click_at(app, prepare);
        seek_down(app, CONFIRM);
    };

    draw(&mut app, vec![]);
    click(&mut app, "设备与自检");
    assert_eq!(app.view, View::Device);
    assert!(
        seek_now(&mut app, TITLE).is_none(),
        "new panel starts after old Device controls"
    );
    let title = seek_down(&mut app, TITLE);
    click_at(&mut app, title);
    read_and_prepare(&mut app);
    assert!(
        app.power_plan
            .as_ref()
            .unwrap()
            .model
            .confirmation
            .is_some()
    );

    // Real navigation changes the route, not the owner HWND or the fake epoch.
    click(&mut app, "主题库");
    assert_eq!(app.view, View::Themes);
    assert!(
        app.power_plan
            .as_ref()
            .unwrap()
            .model
            .confirmation
            .is_none()
    );
    click(&mut app, "设备与自检");
    seek_down(&mut app, READ);
    assert!(seek_now(&mut app, CONFIRM).is_none());
    assert_eq!(writes.get(), 0);
    read_and_prepare(&mut app);

    // The existing worker event suppresses live Device content without exiting Device.
    assert!(
        app.power_plan
            .as_ref()
            .unwrap()
            .model
            .confirmation
            .is_some()
    );
    backend.send(Output::Offline).unwrap();
    draw(&mut app, vec![]);
    assert_eq!(app.view, View::Device);
    assert!(!app.online);
    assert!(
        app.power_plan
            .as_ref()
            .unwrap()
            .model
            .confirmation
            .is_none()
    );
    assert!(seek_now(&mut app, TITLE).is_none());
    backend
        .send(Output::Status {
            requested: Instant::now(),
            state: Box::new(status),
            stream: 1,
            frame_timing: None,
        })
        .unwrap();
    draw(&mut app, vec![]);
    assert!(app.online && app.view == View::Device);
    seek_down(&mut app, READ);
    assert!(seek_now(&mut app, CONFIRM).is_none());
    assert_eq!(writes.get(), 0);

    read_and_prepare(&mut app);
    let confirm = seek_down(&mut app, CONFIRM);
    click_at(&mut app, confirm);
    assert_eq!(
        writes.get(),
        1,
        "only an entirely new explicit selection can commit"
    );
    assert!(
        jobs.try_iter()
            .all(|job| matches!(job, crate::ui::Job::WakePreview))
    );
}
