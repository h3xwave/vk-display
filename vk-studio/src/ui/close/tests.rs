use super::super::tests::state;
use super::*;
use egui::{Event, FullOutput, Pos2, ViewportCommand, ViewportId};

struct Editor {
    app: App,
    ctx: egui::Context,
    jobs: mpsc::Receiver<Job>,
    backend: mpsc::SyncSender<Output>,
}

impl Editor {
    fn new() -> Self {
        let (tx, jobs) = mpsc::sync_channel(8);
        let (backend, read) = mpsc::sync_channel(4);
        let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
        let mut initial = state("studio", 7);
        initial.sleep_blanked = Some(false);
        app.apply_status(initial);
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

    fn draw(&mut self, close: bool, events: Vec<Event>) -> FullOutput {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(1100., 1900.),
            )),
            events,
            ..Default::default()
        };
        if close {
            input
                .viewports
                .get_mut(&ViewportId::ROOT)
                .unwrap()
                .events
                .push(egui::ViewportEvent::Close);
        }
        self.ctx.run(input, |ctx| self.app.draw_workspace(ctx))
    }

    fn click(&mut self, label: &str, close: bool) -> FullOutput {
        self.draw(false, vec![]);
        let pos = self
            .draw(false, vec![])
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    let pos = t.pos + t.galley.size() / 2.;
                    shape.clip_rect.contains(pos).then_some(pos)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label}"));
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.draw(false, vec![Event::PointerMoved(pos), button(true)]);
        self.draw(close, vec![button(false)])
    }

    fn job(&self) -> Option<Job> {
        self.jobs.try_iter().find(|j| {
            !matches!(
                j,
                Job::WakePreview | Job::Request(Request::SensorPage { .. })
            )
        })
    }

    fn update(&self, expected_revision: u64) -> State {
        let Some(Job::DraftUpdate(Request::Update {
            instance,
            base,
            config,
            ..
        })) = self.job()
        else {
            panic!("expected one revision-checked update");
        };
        assert_eq!((instance.as_str(), base), ("studio", expected_revision));
        assert_eq!(*config, self.app.draft);
        assert!(self.job().is_none());
        let mut next = state(&instance, base + 1);
        next.config = *config;
        next.persisted = false;
        next
    }

    fn reply(&mut self, output: Output) -> FullOutput {
        self.backend.try_send(output).ok().unwrap();
        self.draw(false, vec![])
    }

    fn status(&mut self, state: State) -> FullOutput {
        self.reply(Output::Status {
            requested: Instant::now(),
            state: Box::new(state),
            stream: 1,
            frame_timing: None,
        })
    }

    fn edit(&mut self) {
        self.app.draft.display.flip = true;
        self.app.mark_draft_edited(Instant::now());
    }
}

fn sent(out: &FullOutput, command: ViewportCommand) -> bool {
    out.viewport_output[&ViewportId::ROOT]
        .commands
        .contains(&command)
}

#[test]
fn a_click_and_close_in_the_same_frame_wait_for_the_saved_revision() {
    let mut e = Editor::new();
    let out = e.click("Windows 睡眠时清黑并暂停副屏推流", true);
    assert!(sent(&out, ViewportCommand::CancelClose));
    assert!(matches!(e.app.close, Close::Waiting(_)));
    let mut ack = e.update(7);
    assert!(ack.config.display.blank_on_sleep);
    assert!(sent(&e.draw(true, vec![]), ViewportCommand::CancelClose));
    assert!(e.job().is_none(), "no duplicate update or premature Save");
    let out = e.reply(Output::DraftResult(Ok(Box::new(ack.clone()))));
    assert!(!sent(&out, ViewportCommand::Close));
    assert!(matches!(e.job(), Some(Job::Request(Request::Save))));
    assert!(!sent(
        &e.reply(Output::Bad("写入失败".into())),
        ViewportCommand::Close
    ));
    assert!(e.job().is_none());
    ack.persisted = true;
    assert!(sent(&e.status(ack), ViewportCommand::Close));
    assert!(!sent(&e.draw(true, vec![]), ViewportCommand::CancelClose));
}

#[test]
fn close_with_an_earlier_update_in_flight_flushes_only_the_last_edit() {
    let mut e = Editor::new();
    e.edit();
    e.app.submit_draft(true);
    let first = e.update(7);
    e.app.draft.display.fps = 2;
    e.app.mark_draft_edited(Instant::now());
    assert!(sent(&e.draw(true, vec![]), ViewportCommand::CancelClose));
    assert!(e.job().is_none());
    e.reply(Output::DraftResult(Ok(Box::new(first))));
    let mut last = e.update(8);
    assert_eq!(last.config.display.fps, 2);
    last.persisted = true;
    assert!(sent(
        &e.reply(Output::DraftResult(Ok(Box::new(last)))),
        ViewportCommand::Close
    ));
    assert!(e.job().is_none(), "a saved receipt needs no further write");
}

#[test]
fn a_dirty_status_alone_is_not_this_editors_draft() {
    let mut e = Editor::new();
    let mut external = state("studio", 8);
    external.persisted = false;
    e.app.apply_status(external);
    assert!(!sent(&e.draw(true, vec![]), ViewportCommand::CancelClose));
    assert!(e.job().is_none());
}

#[test]
fn a_restart_or_external_revision_cannot_confirm_the_saved_edit() {
    for replacement in [state("restart", 8), state("studio", 9)] {
        let mut e = Editor::new();
        e.edit();
        e.app.submit_draft(true);
        let ack = e.update(7);
        e.reply(Output::DraftResult(Ok(Box::new(ack))));
        assert!(e.job().is_none());
        assert!(sent(&e.draw(true, vec![]), ViewportCommand::CancelClose));
        assert!(matches!(e.job(), Some(Job::Request(Request::Save))));
        assert!(!sent(
            &e.reply(Output::Ack(Box::new(replacement))),
            ViewportCommand::Close
        ));
        assert!(e.app.draft_conflicted() && e.app.draft.display.flip);
        e.click("返回编辑器", false);
        assert!(matches!(e.app.close, Close::Open));
        assert!(e.app.draft.display.flip && e.job().is_none());
    }
}

#[test]
fn offline_close_needs_explicit_discard_and_a_rejected_edit_is_retained() {
    let mut e = Editor::new();
    e.edit();
    e.draw(true, vec![]);
    e.update(7);
    assert!(!sent(
        &e.reply(Output::DraftResult(Err("拒绝".into()))),
        ViewportCommand::Close
    ));
    assert!(e.app.draft_error.is_some() && e.app.draft.display.flip);
    e.reply(Output::Offline);
    assert!(sent(&e.draw(true, vec![]), ViewportCommand::CancelClose));
    assert!(sent(
        &e.click("放弃等待并关闭", false),
        ViewportCommand::Close
    ));
    assert!(!sent(&e.draw(true, vec![]), ViewportCommand::CancelClose));
    assert!(e.job().is_none());
}

#[test]
fn a_full_queue_defers_close_and_retries_the_update() {
    let mut e = Editor::new();
    while e.app.tx.try_send(Job::WakePreview).is_ok() {}
    e.edit();
    assert!(sent(&e.draw(true, vec![]), ViewportCommand::CancelClose));
    assert!(e.app.pending_since.is_some() && e.job().is_none());
    e.draw(false, vec![]);
    e.update(7);
}

#[test]
fn a_draft_waits_through_disconnect_and_a_saved_status_avoids_a_duplicate_write() {
    let mut e = Editor::new();
    e.edit();
    e.reply(Output::Offline);
    assert!(sent(&e.draw(true, vec![]), ViewportCommand::CancelClose));
    assert!(e.job().is_none());
    e.status(state("studio", 7));
    let mut ack = e.update(7);
    assert!(ack.config.display.flip);
    e.backend
        .try_send(Output::DraftResult(Ok(Box::new(ack.clone()))))
        .ok()
        .unwrap();
    ack.persisted = true;
    assert!(sent(&e.status(ack), ViewportCommand::Close));
    assert!(e.job().is_none());
}
