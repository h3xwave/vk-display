mod alerts;
mod app_pages;
mod asset_library;
mod background;
mod calibration;
mod canvas_pages;
mod canvas_stage;
mod card_temperature;
mod close;
mod connection_guide;
mod diagnostic_export;
mod dual_fan;
mod image_card;
mod image_reuse;
mod inspector;
mod local_json;
mod local_number;
mod mode_selection;
mod output_spectrum;
mod page_rotation;
mod panels;
#[cfg(test)]
mod placement_input_tests;
mod placement_keys;
#[cfg(any(windows, test))]
mod power_plan;
mod preview_mailbox;
mod resize;
mod runtime;
mod safe_canvas;
mod sensor_extrema;
mod sensor_guidance;
mod text_font;
mod theme_io;
mod theme_preview;
mod touch_preview;
mod transient_banner;
mod video_import;
mod wallpaper;
#[cfg(windows)]
pub mod win;
mod workspace;
use eframe::egui::{
    self, Color32, ColorImage, FontData, FontDefinitions, FontFamily, RichText, TextureHandle,
    TextureOptions,
};
use preview_mailbox::{PreviewMailbox, PreviewTarget};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
#[cfg(windows)]
use vk_core::ipc::AutostartTarget;
use vk_core::{
    HEIGHT, RGBA_BYTES, WIDTH,
    config::{Card, CardPlacement, Config, Effect, Metric, Preset, SensorSource, layout},
    ipc::{
        CheckLevel, Endpoint, FrameReader, FrameTiming, MediaControlError, Request,
        SessionLockState, State,
    },
    monitor::{Tile, column_guides, fonts, tiles, wallpaper_thumbnail},
};
use vk_studio::daemon_supervision::StopReason;
use workspace::{Appearance, History, Paint, View, Visual, Zoom, active, dot, eyebrow};
enum Job {
    ConnectScreen(connection_guide::Task),
    DiagnosticContext(diagnostic_export::ContextRequest),
    Request(Request),
    DraftUpdate(Request),
    Media { ticket: u64, request: Request },
    WakePreview,
    SwitchSoftwareMode(mode_selection::Plan),
}
enum Output {
    ConnectionResult(connection_guide::Reply),
    DiagnosticContext(diagnostic_export::ContextReply),
    Status {
        requested: Instant,
        state: Box<State>,
        stream: u64,
        frame_timing: Option<FrameTiming>,
    },
    Sensors(vk_core::ipc::SensorPage),
    Ack(Box<State>),
    DraftResult(Result<Box<State>, String>),
    SoftwareModeResult(Result<Box<State>, mode_selection::Fault>),
    DemoExitObserved(mode_selection::lifecycle::Report),
    MediaResult {
        ticket: u64,
        result: Result<Box<State>, MediaControlError>,
    },
    Bad(String),
    Offline,
}
struct MediaFlight {
    ticket: u64,
    instance: String,
    session: String,
}

/// The backend state from which the local draft was actually derived.
#[derive(Debug, Clone, PartialEq, Eq)]
enum DraftBase {
    Unloaded,
    Known { instance: String, revision: u64 },
}
impl DraftBase {
    fn from_state(state: Option<&State>) -> Self {
        match state {
            Some(s) => Self::Known {
                instance: s.instance.clone(),
                revision: s.revision,
            },
            None => Self::Unloaded,
        }
    }

    fn matches(&self, state: &State) -> bool {
        matches!(self, Self::Known { instance, revision } if instance == &state.instance && *revision == state.revision)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Inspector {
    Card,
    Background,
}
struct CardDrag {
    from: usize,
    cards: Vec<Card>,
}
#[derive(Clone, Copy)]
struct PlacementView {
    host: egui::Id,
    texture: egui::TextureId,
    screen: egui::Rect,
    visible: egui::Rect,
    scale: f32,
    pixels_per_point: f32,
    flipped: bool,
}

impl PlacementView {
    fn same_surface(self, current: Self) -> bool {
        // Ignore numerical/rounding noise, but not a visible translation,
        // scale change or newly clipped room. Compare against the press, not
        // the previous pass, so a series of small changes cannot drift.
        let near = |a: egui::Rect, b: egui::Rect| {
            (a.min - b.min).abs().max_elem() <= 0.125 && (a.max - b.max).abs().max_elem() <= 0.125
        };
        self.host == current.host
            && self.texture == current.texture
            && self.pixels_per_point == current.pixels_per_point
            && self.flipped == current.flipped
            && near(self.screen, current.screen)
            && near(self.visible, current.visible)
    }
}

struct PlacementDrag {
    view: PlacementView,
    index: usize,
    cards: Vec<Card>,
    initial: CardPlacement,
    grip: egui::Align2,
    start: egui::Vec2,
    flipped: bool,
    snapped: bool,
}

fn card_tile_rect(area: egui::Rect, tile: Tile, scale: f32, flipped: bool) -> egui::Rect {
    let tile = if flipped { tile.flipped() } else { tile };
    egui::Rect::from_min_size(
        area.min + egui::vec2(tile.x as f32, tile.y as f32) * scale,
        egui::vec2(tile.w as f32, tile.h as f32) * scale,
    )
}

fn restore_automatic_card(cards: &[Card], index: usize) -> Option<Vec<Card>> {
    let mut next = cards.to_vec();
    next.get_mut(index)?.placement = None;
    (layout(&next).1 <= 4).then_some(next)
}

fn placement_for_tile(tile: Tile) -> CardPlacement {
    CardPlacement {
        x: tile.x as u16,
        y: tile.y as u16,
        width: tile.w as u16,
        height: tile.h as u16,
    }
}
pub const TITLE: &str = "VK Display Studio";

pub const MONITOR_TITLE: &str = "VK Display · 输出监视窗";

pub fn launch(cfg: PathBuf, smoke: Option<PathBuf>, monitor: bool) -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(if monitor { [670., 450.] } else { [1220., 780.] })
            .with_min_inner_size(if monitor { [440., 320.] } else { [700., 540.] }),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        if monitor { MONITOR_TITLE } else { TITLE },
        options,
        Box::new(move |ctx| {
            let mut defs = FontDefinitions::default();
            if let Some(bytes) = fonts().into_iter().find_map(|p| std::fs::read(p).ok()) {
                defs.font_data
                    .insert("system-cjk".into(), FontData::from_owned(bytes).into());
                for family in [FontFamily::Proportional, FontFamily::Monospace] {
                    defs.families
                        .entry(family)
                        .or_default()
                        .push("system-cjk".into());
                }
            }
            ctx.egui_ctx.set_fonts(defs);
            let (tx, rx) = mpsc::sync_channel(12);
            let (out, read) = mpsc::sync_channel(4);
            // A slow preview may skip frames, but must not block IPC results.
            let preview = Arc::new(PreviewMailbox::default());
            let frames = Arc::clone(&preview);
            let notify = ctx.egui_ctx.clone();
            let p = cfg.clone();
            let mut app = App::new(tx, read, preview, cfg, smoke);
            app.monitor = monitor;
            #[cfg(windows)]
            if !monitor && app.smoke.is_none() {
                app.power_plan = power_plan::Panel::new(ctx);
            }
            app.clean = monitor;
            app.output_mode.store(monitor, Ordering::Relaxed);
            let mode = app.output_mode.clone();
            let demand = app.preview_demand.clone();
            ctx.egui_ctx.set_zoom_factor(f32::from(app.ui_scale) / 100.);
            let dark = app.prefers_dark(&ctx.egui_ctx);
            Paint::from(dark, app.accent).apply(&ctx.egui_ctx, dark);
            thread::Builder::new()
                .name("vk-studio-ipc".into())
                .spawn(move || worker(p, rx, out, frames, notify, mode, demand))?;
            Ok(Box::new(app))
        }),
    )
}
#[cfg(windows)]
#[derive(Clone)]
struct AutostartConfirmation {
    target: AutostartTarget,
    enable: bool,
}

struct App {
    tx: mpsc::SyncSender<Job>,
    read: mpsc::Receiver<Output>,
    preview: Arc<PreviewMailbox>,
    preview_stream: u64,
    preview_page: Option<String>,
    placement_view: Option<PlacementView>,
    placement_press: Option<PlacementView>,
    placement_focus: Option<egui::Id>,
    path: PathBuf,
    state: Option<State>,
    frame_timing: Option<FrameTiming>,
    draft: Config,
    texture: Option<TextureHandle>,
    view: View,
    inspector: Inspector,
    zoom: Zoom,
    clean: bool,
    monitor: bool,
    output_mode: Arc<AtomicBool>,
    preview_demand: Arc<AtomicU8>,
    ui_scale: u16,
    software_mode_dialog: Option<mode_selection::Dialog>,
    software_owned_instance: Option<String>,
    demo_observation: Option<mode_selection::lifecycle::Panel>,
    appearance: Appearance,
    accent: usize,
    search: String,
    selected_theme: Option<String>,
    dual_fan_selection: dual_fan::Selection,
    alerts: alerts::Alerts,
    local_banner: transient_banner::Banner,
    sensor_page: Option<vk_core::ipc::SensorPage>,
    sensor_offset: usize,
    sensor_refresh: Option<Instant>,
    theme_filter: u8,
    theme_path: String,
    theme_notice: Option<String>,
    preferences: vk_core::theme_file::Preferences,
    thumbs: Vec<(Preset, TextureHandle)>,
    theme_preview: theme_preview::Preview,
    touch_preview: touch_preview::Preview,
    theme_io: theme_io::ThemeIo,
    diagnostic_preview: Option<diagnostic_export::Preview>,
    safe_canvas: safe_canvas::Preview,
    connection_guide: connection_guide::Guide,
    image_import: image_card::Import,
    image_reuse: Option<image_reuse::Picker>,
    library: asset_library::Library,
    history: History,
    history_step: bool,
    active: usize,
    name: String,
    app_page_rule: app_pages::RuleDraft,
    error: Option<String>,
    pending_since: Option<Instant>,
    pending_manual_preset: bool,
    draft_base: Option<DraftBase>,
    awaiting_persistence: Option<DraftBase>,
    close: close::Close,
    draft_error: Option<String>,
    media_ticket: u64,
    media_flight: Option<MediaFlight>,
    media_error: Option<MediaControlError>,
    inflight: bool,
    online: bool,
    save_next: bool,
    smoke: Option<PathBuf>,
    screenshot_sent: bool,
    smoke_page: usize,
    smoke_revision: Option<(u64, u64)>,
    #[cfg(windows)]
    confirm_start: Option<AutostartConfirmation>,
    descriptor_help: bool,
    wallpaper: wallpaper::CropPreview,
    video_import: video_import::VideoImport,
    local_json_form: local_json::Form,
    text_font_path: String,
    #[cfg(windows)]
    lhm_gpu_entry: Option<String>,
    #[cfg(any(windows, test))]
    power_plan: Option<power_plan::Panel>,
}
impl App {
    fn new(
        tx: mpsc::SyncSender<Job>,
        read: mpsc::Receiver<Output>,
        preview: Arc<PreviewMailbox>,
        cfg: PathBuf,
        smoke: Option<PathBuf>,
    ) -> Self {
        let preferences = vk_core::theme_file::Preferences::load(&cfg);
        Self {
            tx,
            read,
            preview,
            preview_stream: 0,
            preview_page: None,
            placement_view: None,
            placement_press: None,
            placement_focus: None,
            path: cfg,
            state: None,
            frame_timing: None,
            draft: Config::default(),
            texture: None,
            view: View::Canvas,
            inspector: Inspector::Card,
            zoom: Zoom::Fit,
            clean: false,
            monitor: false,
            output_mode: Arc::new(AtomicBool::new(false)),
            preview_demand: Arc::new(AtomicU8::new(PREVIEW_CANVAS)),
            ui_scale: runtime::ui_scale(preferences.ui_scale),
            software_mode_dialog: None,
            software_owned_instance: None,
            demo_observation: None,
            appearance: match preferences.appearance.as_deref() {
                Some("light") => Appearance::Light,
                Some("system") => Appearance::System,
                _ => Appearance::Dark,
            },
            accent: preferences
                .accent
                .unwrap_or(0)
                .min(workspace::ACCENTS.len() - 1),
            search: String::new(),
            selected_theme: None,
            dual_fan_selection: dual_fan::Selection::default(),
            alerts: alerts::Alerts::new(&preferences.alerts),
            local_banner: transient_banner::Banner::default(),
            sensor_page: None,
            sensor_offset: 0,
            sensor_refresh: None,
            theme_filter: 0,
            theme_path: String::new(),
            theme_notice: None,
            preferences,
            thumbs: Vec::new(),
            theme_preview: theme_preview::Preview::default(),
            touch_preview: touch_preview::Preview::default(),
            theme_io: theme_io::ThemeIo::default(),
            diagnostic_preview: None,
            safe_canvas: safe_canvas::Preview::default(),
            connection_guide: connection_guide::Guide::default(),
            image_import: image_card::Import::default(),
            image_reuse: None,
            library: asset_library::Library::default(),
            history: History::default(),
            history_step: false,
            active: 0,
            name: String::new(),
            app_page_rule: app_pages::RuleDraft::default(),
            error: None,
            pending_since: None,
            pending_manual_preset: false,
            draft_base: None,
            awaiting_persistence: None,
            close: close::Close::Open,
            draft_error: None,
            media_ticket: 0,
            media_flight: None,
            media_error: None,
            inflight: false,
            online: false,
            save_next: false,
            smoke,
            screenshot_sent: false,
            smoke_page: 0,
            smoke_revision: None,
            #[cfg(windows)]
            confirm_start: None,
            descriptor_help: false,
            wallpaper: wallpaper::CropPreview::default(),
            video_import: video_import::VideoImport::default(),
            local_json_form: local_json::Form::default(),
            text_font_path: String::new(),
            #[cfg(windows)]
            lhm_gpu_entry: None,
            #[cfg(any(windows, test))]
            power_plan: None,
        }
    }
    fn stop_demo_observation(&mut self, reason: StopReason) {
        if let Some(observation) = self.demo_observation.take() {
            observation.stop(reason);
        }
    }
    fn send(&mut self, r: Request) -> bool {
        if matches!(r, Request::Quit | Request::QuitMockAt { .. }) {
            self.stop_demo_observation(StopReason::UserQuit);
        }
        if self.tx.try_send(Job::Request(r)).is_ok() {
            true
        } else {
            self.error = Some("后台命令繁忙".into());
            false
        }
    }
    fn send_media(&mut self, request: Request) -> bool {
        let Request::MediaControl {
            instance, session, ..
        } = &request
        else {
            return false;
        };
        if self.media_flight.is_some() || !self.online {
            return false;
        }
        let ticket = self.media_ticket.wrapping_add(1);
        let flight = MediaFlight {
            ticket,
            instance: instance.clone(),
            session: session.clone(),
        };
        if self.tx.try_send(Job::Media { ticket, request }).is_err() {
            self.error = Some("后台命令繁忙".into());
            return false;
        }
        self.media_ticket = ticket;
        self.media_flight = Some(flight);
        self.media_error = None;
        true
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let canvas_focus = self.placement_focus;
        while let Ok(r) = self.read.try_recv() {
            match r {
                Output::ConnectionResult(reply) => self.finish_connection(reply),
                Output::Sensors(v) => {
                    if v.offset == self.sensor_offset || v.total <= self.sensor_offset {
                        self.sensor_offset = v.offset;
                        self.sensor_page = Some(v);
                    }
                }
                Output::Status {
                    requested,
                    state,
                    stream,
                    frame_timing,
                } => {
                    if stream != self.preview_stream {
                        self.texture = None;
                        self.preview_page = None;
                        self.preview_stream = stream;
                    }
                    self.apply_status_at(*state, Some((requested, Instant::now())));
                    self.frame_timing = frame_timing;
                }

                Output::Ack(s) => {
                    self.apply_status(*s);
                    self.error = None;
                }
                Output::DraftResult(result) => self.apply_draft_result(result),
                Output::SoftwareModeResult(result) => self.finish_software_mode(result),
                Output::DemoExitObserved(report) => {
                    if let Some(observation) = self.demo_observation.as_mut() {
                        observation.complete(report);
                    }
                }
                Output::MediaResult { ticket, result } => {
                    if self
                        .media_flight
                        .as_ref()
                        .is_some_and(|f| f.ticket == ticket)
                    {
                        self.media_flight = None;
                        match result {
                            Ok(state) => self.apply_status(*state),
                            Err(error) => self.media_error = Some(error),
                        }
                    }
                }
                Output::Bad(e) => self.error = Some(e),
                Output::DiagnosticContext(reply) => {
                    if let Some(preview) = &mut self.diagnostic_preview {
                        preview.apply_context(reply);
                    }
                }
                Output::Offline => {
                    #[cfg(any(windows, test))]
                    self.hide_power_plan();
                    if let Some(preview) = &mut self.diagnostic_preview {
                        preview.context_offline();
                    }
                    self.online = false;
                    self.touch_preview.observe_source(None);
                    self.frame_timing = None;
                    self.alerts.reset();
                    self.sensor_page = None;
                    self.sensor_refresh = None;
                    self.texture = None;
                    self.preview_page = None;
                    self.media_flight = None;
                    self.media_error = None;
                }
            }
        }
        if let Some(id) = canvas_focus
            && self.placement_focus.is_none()
        {
            ctx.memory_mut(|m| m.surrender_focus(id));
        }
        self.alerts.expire(ctx);
        // An already-published frame for a not-yet-drained status stays pending.
        if self.online
            && let Some(frame) = self.preview.take_frame(PreviewTarget {
                stream: self.preview_stream,
                output: self.clean,
            })
        {
            const FILTER: TextureOptions = TextureOptions {
                minification: egui::TextureFilter::Linear,
                ..TextureOptions::NEAREST
            };
            self.preview_page = frame.page;
            if let Some(t) = &mut self.texture {
                t.set(frame.image, FILTER);
            } else {
                self.texture = Some(ctx.load_texture("daemon_rgba", frame.image, FILTER));
            }
        }
        self.submit_draft(false);
    }
    fn submit_draft(&mut self, flush: bool) {
        if self.online
            && !self.inflight
            && !self.draft_conflicted()
            && self
                .pending_since
                .is_some_and(|t| flush || t.elapsed() >= Duration::from_millis(55))
            && let Some(DraftBase::Known { instance, revision }) = &self.draft_base
        {
            let request = Request::Update {
                instance: instance.clone(),
                base: *revision,
                config: Box::new(self.draft.clone()),
                manual_preset: self.pending_manual_preset
                    && self
                        .state
                        .as_ref()
                        .is_some_and(|s| s.app_pages_ready == Some(true)),
            };
            match self.draft.validate() {
                Ok(()) => {
                    if self.tx.try_send(Job::DraftUpdate(request)).is_ok() {
                        self.inflight = true;
                        self.pending_since = None;
                        self.pending_manual_preset = false;
                    }
                }
                Err(e) => self.reject_draft(e.to_string()),
            }
        }
        if self.online && self.save_next && self.draft_base.is_none() && self.send(Request::Save) {
            self.save_next = false;
        }
    }
    fn draft_conflicted(&self) -> bool {
        self.draft_base.as_ref().is_some_and(|base| {
            self.state
                .as_ref()
                .is_some_and(|state| !base.matches(state))
        })
    }
    fn apply_status(&mut self, s: State) {
        self.apply_status_at(s, None);
    }
    fn apply_status_at(&mut self, s: State, poll: Option<(Instant, Instant)>) {
        self.connection_guide.backend_seen();
        self.touch_preview
            .observe_source((!s.sample_stale).then_some(s.instance.as_str()));
        if self
            .state
            .as_ref()
            .is_none_or(|old| old.instance != s.instance)
        {
            self.frame_timing = None;
            self.text_font_path.clear();
            self.theme_io.clear_font_choice();
            // Discard a pending/unaccepted import from a previous backend.
            self.video_import = video_import::VideoImport::default();
        }
        self.alerts
            .observe(self.state.as_ref(), &s, &self.preferences.alerts, poll);
        let session = s.media_controls.as_ref().map(|c| c.session.as_str());
        if self
            .media_flight
            .as_ref()
            .is_some_and(|f| f.instance != s.instance || Some(f.session.as_str()) != session)
        {
            self.media_flight = None;
        }
        if self.state.as_ref().is_some_and(|old| {
            old.instance != s.instance
                || old.media_controls.as_ref().map(|c| c.session.as_str()) != session
        }) {
            self.media_error = None;
        }
        if s.sample_stale
            || self.state.as_ref().is_some_and(|old| {
                old.sample_stale
                    || old.instance != s.instance
                    || !old.config.sensor.same_acquisition(&s.config.sensor)
            })
        {
            self.sensor_page = None;
            self.sensor_refresh = None;
        }
        // A later revision of the same daemon can confirm the exact settings
        // we submitted. Another instance may have loaded defaults or another
        // profile, so equality alone across an instance change is not proof.
        if let Some(accepted) = &self.awaiting_persistence {
            let same_daemon = matches!(
                accepted, DraftBase::Known { instance, .. } if instance == &s.instance
            );
            if same_daemon && s.config == self.draft {
                self.draft_base = None;
                if s.persisted {
                    self.awaiting_persistence = None;
                    self.save_next = false;
                }
            } else {
                self.draft_base = Some(accepted.clone());
                self.save_next = false;
            }
        }
        if self.draft_base.is_none() {
            if self
                .state
                .as_ref()
                .is_none_or(|old| old.instance != s.instance)
                || Visual::of(&self.draft) != Visual::of(&s.config)
            {
                self.history = History::default();
                self.selected_theme = None;
                self.placement_focus = None;
            }
            self.draft = s.config.clone();
        }
        self.state = Some(s);
        self.online = true;
    }
    fn reject_draft(&mut self, error: String) {
        self.inflight = false;
        self.pending_since = None;
        self.pending_manual_preset = false;
        self.save_next = false;
        self.draft_error = Some(error);
    }
    fn apply_draft_result(&mut self, result: Result<Box<State>, String>) {
        self.inflight = false;
        match result {
            Ok(s) => {
                self.draft_error = None;
                if self.pending_since.is_some() {
                    // Only the corresponding successful Update may advance a draft
                    // that was edited again while that same request was in flight.
                    self.draft_base = Some(DraftBase::from_state(Some(&s)));
                } else {
                    self.draft_base = None;
                    self.awaiting_persistence =
                        (!s.persisted).then(|| DraftBase::from_state(Some(&s)));
                    self.draft = s.config.clone();
                }
                self.apply_status(*s);
            }
            Err(e) => self.reject_draft(e),
        }
    }
    fn mark_draft_edited(&mut self, now: Instant) {
        self.draft_base
            .get_or_insert_with(|| DraftBase::from_state(self.state.as_ref()));
        self.awaiting_persistence = None;
        self.pending_since = Some(now);
        self.draft_error = None;
    }
    fn reload_draft(&mut self) {
        if let Some(s) = &self.state {
            self.draft = s.config.clone();
            self.history = History::default();
            self.selected_theme = None;
            self.placement_focus = None;
            self.active = self.active.min(self.draft.cards.len().saturating_sub(1));
            self.draft_base = None;
            self.awaiting_persistence = None;
            self.draft_error = None;
            self.pending_since = None;
            self.pending_manual_preset = false;
            self.save_next = false;
        }
    }
    fn reset_placement_gesture(&mut self, ctx: &egui::Context) {
        self.placement_view = None;
        self.placement_press = None;
        self.release_placement_focus(ctx);
        if egui::DragAndDrop::has_payload_of_type::<PlacementDrag>(ctx) {
            egui::DragAndDrop::take_payload::<PlacementDrag>(ctx);
        }
    }

    fn preview(&mut self, ui: &mut egui::Ui, paint: Paint, available_height: f32) {
        let mode = if self.monitor {
            canvas_stage::Mode::Monitor
        } else if self.clean {
            canvas_stage::Mode::Clean
        } else {
            canvas_stage::Mode::Editor
        };
        let pp = ui.ctx().pixels_per_point().max(0.5);
        let geometry = canvas_stage::Geometry::new(
            ui.available_width(),
            available_height,
            self.zoom,
            pp,
            mode,
        );
        let size = geometry.scale;
        let (region, resp) = ui.allocate_exact_size(geometry.area, egui::Sense::hover());
        let r = geometry.screen(region);
        let painter = ui.painter_at(region);
        let banner = self.local_banner_frame(ui, r, Instant::now());
        if mode == canvas_stage::Mode::Editor {
            canvas_stage::workbench(&painter, region, paint, ui.visuals().dark_mode);
            canvas_stage::prototype_bezel(&painter, r, size);
        } else if mode == canvas_stage::Mode::Monitor {
            workspace::workbench(&painter, region, paint);
            workspace::bezel(&painter, r, size);
        } else {
            painter.rect_filled(region, 0., paint.canvas);
            workspace::bezel(&painter, r, size);
        }
        if !geometry.reduced {
            canvas_stage::monitor_labels(&painter, r, paint, size, pp);
        }
        let editable =
            mode == canvas_stage::Mode::Editor && self.online && self.preview_page.is_none();
        if !editable || self.texture.is_none() {
            self.reset_placement_gesture(ui.ctx());
        }
        if let Some(t) = &self.texture {
            painter.image(
                t.id(),
                r,
                egui::Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.)),
                Color32::WHITE,
            );
            if editable {
                let block_drag = self.local_banner.blocks_card_drag(ui.ctx());
                let dragging =
                    ui.ctx().dragged_id().is_some() || egui::DragAndDrop::has_any_payload(ui.ctx());
                if (!dragging && ui.rect_contains_pointer(r))
                    || egui::DragAndDrop::has_payload_of_type::<CardDrag>(ui.ctx())
                {
                    for x in column_guides() {
                        let x = if self.draft.display.flip {
                            WIDTH as u32 - x
                        } else {
                            x
                        };
                        let x = r.min.x + x as f32 * size;
                        painter.vline(
                            x,
                            r.y_range(),
                            egui::Stroke::new(1.0_f32, Color32::from_white_alpha(115)),
                        );
                    }
                }
                let flipped = self.draft.display.flip;
                let snapped = self.draft.display.grid_snap;
                let tracks_release = self.local_banner.tracks_release(ui.ctx());
                let (press_pos, pointer, release_pos, pressed, released) = ui.input(|input| {
                    let primary = egui::PointerButton::Primary;
                    let released = input.pointer.button_released(primary);
                    (
                        input.pointer.press_origin(),
                        input.pointer.interact_pos(),
                        released.then(|| primary_release_pos(input)).flatten(),
                        input.pointer.button_pressed(primary),
                        released,
                    )
                });
                let batched_release = release_pos.filter(|pos| Some(*pos) != pointer);
                let sort_pointer = release_pos.or(pointer);
                // Free placement keeps its existing release semantics: only
                // the rehearsal banner requires its separate release tracking.
                let placement_pointer = if tracks_release {
                    sort_pointer
                } else {
                    pointer
                };
                let banner_covers = |pos: Option<egui::Pos2>| {
                    pos.is_some_and(|p| banner.as_ref().is_some_and(|frame| frame.covers(p)))
                };
                let over_banner = banner_covers(sort_pointer);
                let visible = painter.clip_rect().intersect(r);
                let view = PlacementView {
                    host: resp.id,
                    texture: t.id(),
                    screen: r,
                    visible,
                    scale: size,
                    pixels_per_point: pp,
                    flipped,
                };
                let displayed = self.placement_view.replace(view);
                if pressed && !block_drag {
                    // egui hit-tests the widgets from the last displayed pass.
                    // Don't reinterpret that press in a reflowed preview.
                    self.placement_press = displayed;
                }
                self.placement_press = self.placement_press.filter(|old| old.same_surface(view));
                let mut dropped = None;
                let mut keep_focus = false;
                let mut nudged = None;
                let bounds = tiles(&self.draft);
                // A subsequent move can make egui's hovered widget differ
                // from the release target. For that batch only, hit-test the
                // actual release in the visible canvas and its frontmost card.
                let batched_target = batched_release
                    .filter(|&p| {
                        !block_drag
                            && !over_banner
                            && visible.contains(p)
                            && ui.ctx().layer_id_at(p) == Some(ui.layer_id())
                    })
                    .and_then(|p| {
                        bounds
                            .iter()
                            .zip(&self.draft.cards)
                            .rposition(|(&tile, card)| {
                                card.visible && card_tile_rect(r, tile, size, flipped).contains(p)
                            })
                    });
                for (i, b) in bounds.iter().copied().enumerate() {
                    let q = card_tile_rect(r, b, size, flipped);
                    let card = &self.draft.cards[i];
                    if !card.visible {
                        continue;
                    }
                    let locked = card.locked;
                    let placement = card.placement.filter(|p| p.valid());
                    let tile = ui.interact(
                        q,
                        resp.id.with(("preview-card", i)),
                        if locked {
                            egui::Sense::click()
                        } else {
                            egui::Sense::click_and_drag()
                        },
                    );
                    let tile = if locked {
                        tile.on_hover_cursor(egui::CursorIcon::Default)
                    } else if placement.is_some()
                        && let Some(pos) = tile.hover_pos()
                    {
                        tile.on_hover_cursor(resize::cursor(resize::grip(q, pos)))
                    } else {
                        tile.on_hover_cursor(egui::CursorIcon::Grab)
                    };
                    let tile = if self.smoke.is_none() {
                        tile.on_hover_text(if locked {
                            "图层已锁定；可在检查器解锁。"
                        } else if placement.is_some() {
                            "点选后用方向键微调 1 副屏像素。拖四角缩放、拖中间移动；Esc 取消，右键恢复自动布局。"
                        } else {
                            "拖到另一张卡片调整顺序；右键可自由放置"
                        })
                    } else {
                        tile
                    };
                    tile.context_menu(|u| {
                        if locked {
                            u.label("图层已锁定");
                            return;
                        }
                        let (label, next) = if placement.is_some() {
                            ("恢复自动布局", restore_automatic_card(&self.draft.cards, i))
                        } else {
                            let initial = placement_for_tile(b);
                            (
                                "自由放置",
                                initial.valid().then(|| {
                                    let mut next = self.draft.cards.clone();
                                    next[i].placement = Some(initial);
                                    next
                                }),
                            )
                        };
                        if u.add_enabled(next.is_some(), egui::Button::new(label))
                            .on_disabled_hover_text("自动布局空间不足或尺寸不适合自由放置")
                            .clicked()
                            && let Some(next) = next
                        {
                            self.draft.cards = next;
                            self.active = i;
                            self.inspector = Inspector::Card;
                            u.close();
                        }
                    });
                    if !locked && !block_drag && tile.drag_started_by(egui::PointerButton::Primary)
                    {
                        if let Some(initial) = placement {
                            if let (Some(view), Some(start)) =
                                (self.placement_press.take(), press_pos)
                                && view.visible.contains(start)
                            {
                                let original = card_tile_rect(view.screen, b, view.scale, flipped);
                                egui::DragAndDrop::set_payload(
                                    ui.ctx(),
                                    PlacementDrag {
                                        view,
                                        index: i,
                                        cards: self.draft.cards.clone(),
                                        initial,
                                        grip: resize::grip(original, start),
                                        start: (start - view.screen.min) / view.scale,
                                        flipped,
                                        snapped,
                                    },
                                );
                            }
                        } else {
                            egui::DragAndDrop::set_payload(
                                ui.ctx(),
                                CardDrag {
                                    from: i,
                                    cards: self.draft.cards.clone(),
                                },
                            );
                        }
                        self.active = i;
                        self.inspector = Inspector::Card;
                    }
                    let hovered_card = if over_banner {
                        None
                    } else {
                        tile.dnd_hover_payload::<CardDrag>()
                            .filter(|item| item.from != i && item.cards == self.draft.cards)
                    };
                    if hovered_card.is_some() || i == self.active || tile.hovered() {
                        let stroke = match hovered_card {
                            Some(item) if reordered(&self.draft.cards, item.from, i).is_some() => {
                                egui::Stroke::new(3.0_f32, Color32::LIGHT_GREEN)
                            }
                            Some(_) => egui::Stroke::new(3.0_f32, Color32::LIGHT_RED),
                            None => egui::Stroke::new(1.5_f32, Color32::from_rgb(133, 179, 241)),
                        };
                        painter.rect_stroke(q, 3., stroke, egui::StrokeKind::Inside);
                        if !locked && placement.is_some() && !dragging {
                            resize::handles(&painter, q, paint.blue, |pos| {
                                bounds[i + 1..].iter().zip(&self.draft.cards[i + 1..]).any(
                                    |(&later, card)| {
                                        card.visible
                                            && card_tile_rect(r, later, size, flipped).contains(pos)
                                    },
                                )
                            });
                        }
                    }
                    if tile.clicked() {
                        self.active = i;
                        self.inspector = Inspector::Card;
                    }
                    if !locked
                        && let Some(placement) = placement
                        && i == self.active
                        && q.intersect(visible).is_positive()
                        && self.placement_keys_available(ui.ctx())
                    {
                        if tile.clicked_by(egui::PointerButton::Primary)
                            && tile
                                .interact_pointer_pos()
                                .is_some_and(|p| q.intersect(visible).contains(p))
                            && (self.placement_focus != Some(tile.id) || !tile.has_focus())
                        {
                            tile.request_focus();
                            self.placement_focus = Some(tile.id);
                            // egui installs the arrow filter only after this
                            // widget had focus in the preceding pass.
                            ui.ctx().request_discard("Activate canvas arrow focus");
                        }
                        if self.placement_focus == Some(tile.id) && tile.has_focus() {
                            keep_focus = true;
                            ui.memory_mut(|memory| {
                                memory.set_focus_lock_filter(
                                    tile.id,
                                    egui::EventFilter {
                                        horizontal_arrows: true,
                                        vertical_arrows: true,
                                        ..Default::default()
                                    },
                                )
                            });
                            workspace::focus_ring(ui, &tile, paint, 3);
                            if !dragging && !self.history_step {
                                nudged = placement_keys::nudge(ui.ctx(), placement, flipped)
                                    .map(|next| (i, next));
                            }
                        }
                    }
                    let item = if release_pos.is_some_and(|pos| q.contains(pos))
                        && !block_drag
                        && !over_banner
                        && egui::DragAndDrop::has_payload_of_type::<CardDrag>(ui.ctx())
                    {
                        if batched_release.is_none() {
                            tile.dnd_release_payload::<CardDrag>()
                        } else if batched_target == Some(i) {
                            egui::DragAndDrop::take_payload::<CardDrag>(ui.ctx())
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if let Some(item) = item {
                        dropped = Some((item, i));
                    }
                }
                if !keep_focus {
                    self.release_placement_focus(ui.ctx());
                }
                if let Some((i, to)) = nudged {
                    self.draft.cards[i].placement = Some(to);
                }
                if let Some(to) = dropped.and_then(|(item, to)| {
                    move_card(&mut self.draft.cards, &item, to).then_some(to)
                }) {
                    self.active = to;
                }
                if let Some(drag) = egui::DragAndDrop::payload::<PlacementDrag>(ui.ctx()) {
                    let unchanged = drag.view.same_surface(view)
                        && drag.cards == self.draft.cards
                        && drag.snapped == snapped;
                    if unchanged
                        && !block_drag
                        && !banner_covers(placement_pointer)
                        && let Some(pointer) = placement_pointer.filter(|p| visible.contains(*p))
                    {
                        let target =
                            drag.target(pointer - drag.view.screen.min, drag.view.scale, &bounds);
                        target.paint(&painter, r, size, paint.blue, &drag, !released);
                        if released && target.placement != drag.initial {
                            self.draft.cards[drag.index].placement = Some(target.placement);
                        }
                    } else if !released {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
                    }
                    if released || !unchanged {
                        egui::DragAndDrop::take_payload::<PlacementDrag>(ui.ctx());
                    }
                }
                if over_banner
                    && !released
                    && egui::DragAndDrop::has_payload_of_type::<CardDrag>(ui.ctx())
                {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
                }
                if released {
                    self.placement_press = None;
                }
            }
        } else {
            painter.rect_filled(r, 6., Color32::from_rgb(15, 23, 36));
            painter.text(
                r.center(),
                egui::Align2::CENTER_CENTER,
                "等待后台共享帧",
                egui::FontId::proportional(19.),
                Color32::from_rgb(153, 172, 204),
            );
        }
        if let Some(frame) = banner {
            self.draw_local_banner(ui, frame, paint);
        }
        if self.clean && self.state.as_ref().is_some_and(State::output_is_black) {
            let overlay = egui::Rect::from_center_size(r.center(), egui::vec2(112., 31.));
            if ui.put(overlay, egui::Button::new("恢复推流")).clicked() {
                self.send(Request::Resume);
            }
        }
    }
    fn visual(&mut self, ui: &mut egui::Ui, paint: Paint) {
        let backend_wallpaper = self
            .state
            .as_ref()
            .filter(|_| self.online)
            .map(|state| state.config.background.path.as_str());
        let b = &mut self.draft.background;
        let mut reload_wallpaper = false;
        let mut library_wallpaper = false;

        inspector::title(ui, "背景动效", paint);
        inspector::section(ui, paint, |u| {
            u.horizontal(|u| {
                u.label("效果");
                u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                    egui::ComboBox::from_id_salt("effect")
                        .width(104.)
                        .selected_text(effect(b.effect))
                        .show_ui(u, |u| {
                            for e in [
                                Effect::Off,
                                Effect::Aurora,
                                Effect::Wave,
                                Effect::Grid,
                                Effect::Stars,
                            ] {
                                u.selectable_value(&mut b.effect, e, effect(e));
                            }
                        });
                });
            });
            if b.effect != Effect::Off {
                u.separator();
                u.add(egui::Slider::new(&mut b.effect_speed, 1..=10).text("速度"));
                u.add(egui::Slider::new(&mut b.effect_opacity, 0..=100).text("透明度 %"));
            }
            if b.effect != Effect::Off || vk_core::video_wallpaper::is_clip(&b.path) {
                u.add(egui::Slider::new(&mut b.effect_fps, 1..=15).text("动效 FPS"));
                u.checkbox(&mut b.pause_fullscreen, "全屏时暂停动效");
            }
        });
        ui.add_space(2.);
        inspector::title(ui, "副屏底色", paint);
        inspector::section(ui, paint, |u| {
            background::fill_controls(u, b);
            u.checkbox(&mut b.light_lcd, "浅色副屏样式");
        });
        ui.add_space(2.);
        inspector::title(ui, "画面融合", paint);
        inspector::section(ui, paint, |u| {
            u.add_enabled(
                !b.path.is_empty(),
                egui::Slider::new(&mut b.blur, 0..=20).text("壁纸模糊"),
            )
            .on_disabled_hover_text("选择本地壁纸后生效");
            u.add(egui::Slider::new(&mut b.dim, 0..=90).text("压暗 %"));
        });
        ui.add_space(2.);
        inspector::title(ui, "本地壁纸", paint);
        inspector::section(ui, paint, |ui| {
            self.video_import.show(ui, b, &self.path);
            ui.label(eyebrow("静态图片或已导入的本地缓存", paint));
            ui.add(
                egui::TextEdit::singleline(&mut b.path)
                    .desired_width((ui.available_width() - 2.).max(30.))
                    .hint_text("本地图片路径；视频请在上方导入"),
            );
            ui.horizontal_wrapped(|u| {
                #[cfg(windows)]
                if u.button("浏览…").clicked()
                    && let Some(p) = win::choose_image()
                {
                    b.path = p;
                }
                if u.button("清除").clicked() {
                    b.path.clear();
                }
                library_wallpaper = u.button("壁纸素材库").clicked();
                self.wallpaper.load_button(u, &b.path, &self.path);
                if u.add_enabled(
                    !b.path.is_empty() && backend_wallpaper == Some(b.path.as_str()),
                    egui::Button::new("重新加载后台壁纸"),
                )
                .on_hover_text("让后台重新读取当前壁纸文件，同时更新设备检查。")
                .on_disabled_hover_text("后台未连接，或尚未应用此壁纸路径。")
                .clicked()
                {
                    reload_wallpaper = true;
                }
            });
            wallpaper::fit_controls(ui, b);
            self.wallpaper.show(ui, &mut b.crop);
            egui::CollapsingHeader::new("精确裁切").show(ui, |ui| {
                ui.horizontal_wrapped(|u| {
                    u.label("裁切（万分比）");
                    u.add(
                        egui::DragValue::new(&mut b.crop[0])
                            .prefix("X ")
                            .range(0..=9999)
                            .speed(25),
                    );
                    u.add(
                        egui::DragValue::new(&mut b.crop[1])
                            .prefix("Y ")
                            .range(0..=9999)
                            .speed(25),
                    );
                    let max_w = 10000 - b.crop[0];
                    let max_h = 10000 - b.crop[1];
                    b.crop[2] = b.crop[2].min(max_w);
                    b.crop[3] = b.crop[3].min(max_h);
                    u.add(
                        egui::DragValue::new(&mut b.crop[2])
                            .prefix("W ")
                            .range(1..=max_w)
                            .speed(25),
                    );
                    u.add(
                        egui::DragValue::new(&mut b.crop[3])
                            .prefix("H ")
                            .range(1..=max_h)
                            .speed(25),
                    );
                    if u.button("重置裁切").clicked() {
                        b.crop = [0, 0, 10000, 10000];
                    }
                });
            });
        });
        if library_wallpaper {
            self.open_asset_library(vk_core::asset_library::Target::Wallpaper);
        }
        if reload_wallpaper {
            self.send(Request::Probe);
        }
        ui.add_space(5.);
    }
    #[cfg(windows)]
    fn autostart_setting(&self) -> Option<bool> {
        self.state
            .as_ref()
            .filter(|s| {
                self.online
                    && s.autostart_guarded
                    && !s.demo
                    && !s.autostart_pending
                    && s.autostart_error.is_none()
            })
            .and_then(|s| s.autostart)
    }

    #[cfg(windows)]
    fn autostart_target_is_current(&self, confirmation: &AutostartConfirmation) -> bool {
        self.autostart_setting() == Some(!confirmation.enable)
            && self.state.as_ref().is_some_and(|state| {
                state.instance == confirmation.target.instance
                    && state.mock == confirmation.target.mock
            })
    }

    fn device_worker_stopped(&self) -> bool {
        self.online
            && self
                .state
                .as_ref()
                .is_some_and(|s| s.device_fault.as_deref() == Some("worker_stopped"))
    }

    fn device(&mut self, ui: &mut egui::Ui, paint: Paint) {
        if self.software_mode_dialog.is_some() {
            return;
        }
        self.page_rotation_settings(ui, paint);
        self.app_page_settings(ui, paint);
        self.live_banner_test_button(ui, paint);
        self.volume_banner_setting(ui, paint);
        ui.horizontal(|u| {
            u.label(RichText::new("一键环境自检").strong());
            u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                if u.button("重新检测").clicked() {
                    self.send(Request::Probe);
                }
            });
        });
        paint.group(14).corner_radius(9).show(ui, |u| {
            if let Some(s) = &self.state {
                let details = [
                    ("USB 接口识别", s.doctor.usb.clone(), s.doctor.levels.usb),
                    ("数据接口驱动", s.doctor.bulk.clone(), s.doctor.levels.bulk),
                    (
                        "MythCool 冲突检测",
                        s.doctor.official.clone(),
                        s.doctor.levels.official,
                    ),
                    (
                        "设备描述符",
                        s.doctor.descriptor.clone(),
                        s.doctor.levels.descriptor,
                    ),
                ];
                for (name, detail, level) in details {
                    u.horizontal(|u| {
                        u.vertical(|u| {
                            u.label(RichText::new(name).strong());
                            u.add(egui::Label::new(eyebrow(&detail, paint)).truncate())
                                .on_hover_text(detail);
                        });
                        u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                            let (label, color) = match level {
                                CheckLevel::Pending => ("未检查", paint.secondary),
                                CheckLevel::Ready => ("通过", paint.success),
                                CheckLevel::Attention => ("需核对", paint.warning),
                                CheckLevel::Blocked => ("阻塞", paint.error),
                            };
                            u.colored_label(color, label);
                            dot(u, color);
                        });
                    });
                    u.separator();
                }
            }
            u.horizontal(|u| {
                u.vertical(|u| {
                    u.label(RichText::new("通道安全恢复").strong());
                    u.label(eyebrow("释放句柄并等待冷却；不会调用 USB Reset。", paint));
                });
                u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                    if u.add_enabled(!self.device_worker_stopped(), egui::Button::new("安全重连"))
                        .on_disabled_hover_text("设备线程已停止，请重启后台。")
                        .clicked()
                    {
                        self.send(Request::Reconnect);
                    }
                });
            });
        });
        if let Some(s) = &self.state {
            let advice = match s.device_fault.as_deref() {
                Some("busy") => Some("设备被占用。退出其他控制软件后再尝试安全重连。"),
                Some("unavailable") => Some("设备不可用。检查连接和驱动，再重新检测。"),
                Some("cooldown") => Some("设备正在冷却。请等待，不要重复触发重连。"),
                Some("blocked") => Some("设备检查有阻塞项。先查看上方检查结果。"),
                Some("worker_stopped") => Some("设备线程已停止。请退出并重新启动后台。"),
                _ => None,
            };
            if let Some(advice) = advice {
                ui.colored_label(paint.warning, advice);
                if s.device_fault.as_deref() == Some("cooldown")
                    && let Some(ms) = s.cooldown_ms
                {
                    ui.small(format!("最近报告的剩余时间：{:.1} 秒", ms as f64 / 1000.));
                }
            }
        }
        ui.add_space(13.);
        if self
            .state
            .as_ref()
            .is_some_and(|s| s.doctor.descriptor_anomaly)
        {
            ui.horizontal_wrapped(|u| {
                u.colored_label(paint.warning, "检测到通用 USB 描述符异常，设备身份未确认");
                if u.button("查看安全指引").clicked() {
                    self.descriptor_help = true;
                }
            });
        }
        if self.descriptor_help {
            egui::Window::new("USB 描述符异常")
                .open(&mut self.descriptor_help)
                .collapsible(false)
                .show(ui.ctx(), |u| {
                    u.label("VID_0000&PID_0005 不能证明 VK03M 已锁死。不要用软件复位。");
                    u.label("仅在确认这条异常对应副屏后，断开副屏全部供电 30 秒，再连接复查。");
                });
        }
        if self.state.as_ref().is_some_and(|s| s.demo) {
            ui.horizontal_wrapped(|u| {
                u.label("工况演练（不操作 USB）");
                use vk_core::ipc::DemoDoctor;
                for (mode, name) in [
                    (DemoDoctor::Normal, "正常"),
                    (DemoDoctor::Conflict, "冲突"),
                    (DemoDoctor::Descriptor, "描述符异常"),
                    (DemoDoctor::Cooldown, "冷却中"),
                ] {
                    if u.button(name).clicked() {
                        self.send(Request::SimulateDoctor { mode });
                    }
                }
                if self.state.as_ref().and_then(|s| s.session_lock).is_some() {
                    if u.button("模拟锁屏").clicked() {
                        self.send(Request::SimulateSessionLock { locked: true });
                    }
                    if u.button("模拟解锁").clicked() {
                        self.send(Request::SimulateSessionLock { locked: false });
                    }
                }
                if self.state.as_ref().and_then(|s| s.sleep_blanked).is_some() {
                    if u.button("模拟系统睡眠").clicked() {
                        self.send(Request::SimulateSystemSleep { suspended: true });
                    }
                    if u.button("模拟系统恢复").clicked() {
                        self.send(Request::SimulateSystemSleep { suspended: false });
                    }
                }
            });
        }
        ui.label(RichText::new("推流与传感器配置").strong());
        paint.group(14).corner_radius(9).show(ui, |ui| {
            ui.collapsing("输出色彩校准", |u| {
                let color = &mut self.draft.display.color;
                u.horizontal_wrapped(|u| {
                    use vk_core::config::DisplayColor;
                    u.add(
                        egui::Slider::new(&mut color.contrast_pct, DisplayColor::CONTRAST)
                            .text("对比度")
                            .suffix("%"),
                    );
                    u.add(
                        egui::Slider::new(&mut color.gamma_pct, DisplayColor::GAMMA)
                            .text("Gamma")
                            .suffix("%"),
                    );
                    if u.add_enabled(!color.is_identity(), egui::Button::new("重置色彩"))
                        .clicked()
                    {
                        *color = DisplayColor::default();
                    }
                });
                u.small("100% 为中性色彩校准；Gamma 高于 100% 提亮暗部。只影响副屏输出和实时／模拟预览，不改主题、清黑或 Windows 色彩。");
            });
            ui.collapsing("夜间软件调暗", |u| {
                use vk_core::config::NightDimming;
                let night = &mut self.draft.display.night_dimming;
                u.checkbox(&mut night.enabled, "按本地时间调暗");
                u.add_enabled_ui(night.enabled, |u| {
                    let show_time = |u: &mut egui::Ui, label, hour: &mut u8, minute: &mut u8| {
                        let two_digits = |value: f64, _| format!("{:02}", value as u8);
                        u.horizontal(|u| {
                            u.label(label);
                            u.add(egui::DragValue::new(hour).range(0..=23).custom_formatter(two_digits));
                            u.label(":");
                            u.add(egui::DragValue::new(minute).range(0..=59).custom_formatter(two_digits));
                        });
                    };
                    show_time(u, "开始", &mut night.start_hour, &mut night.start_minute);
                    show_time(u, "结束", &mut night.end_hour, &mut night.end_minute);
                    u.add(
                        egui::Slider::new(&mut night.brightness_pct, NightDimming::BRIGHTNESS)
                            .text("夜间亮度")
                            .suffix("%"),
                    );
                });
                u.small("按本机时间，可跨午夜；到结束时间恢复原亮度。起止相同不调暗。");
                u.small("只调暗副屏和实时／模拟预览的像素，不控制硬件背光。");
            });
            if cfg!(windows) || self.state.as_ref().and_then(|s| s.session_lock).is_some() {
                ui.checkbox(&mut self.draft.display.blank_on_lock, "Windows 锁屏时清黑并暂停副屏推流");
                if let Some(lock) = self.state.as_ref().filter(|_| self.online).and_then(|s| s.session_lock) {
                    if lock.blanked && lock.state == SessionLockState::Unknown {
                        ui.small("未确认 Windows 已解锁，副屏保持清黑。可关闭本设置恢复手动控制。");
                    } else if lock.blanked && !lock.listening {
                        ui.small("上次确认会话已锁定，通知现已断开。副屏保持清黑，可关闭本设置。");
                    } else if lock.blanked {
                        ui.small("会话已锁定。解锁不会解除手动暂停或清黑；手动暂停需主动恢复推流。");
                    } else if lock.state == SessionLockState::Unknown && self.draft.display.blank_on_lock {
                        ui.small("未确认 Windows 已解锁，启用后副屏将保持清黑。");
                    }
                }
            }
            if let Some(blanked) = self.state.as_ref().and_then(|s| s.sleep_blanked) {
                ui.checkbox(&mut self.draft.display.blank_on_sleep, "Windows 睡眠时清黑并暂停副屏推流")
                    .on_hover_text("收到系统睡眠通知后尝试软件清黑；恢复不解除锁屏、手动暂停或清黑。不控制 Windows 电源。");
                if self.online && blanked {
                    ui.small("正在清黑，等待系统恢复通知。");
                }
            }
            ui.horizontal_wrapped(|u| {
                u.add(egui::Slider::new(&mut self.draft.display.fps, 1..=5).text("静态 FPS"));
                u.checkbox(&mut self.draft.display.dirty_check, "跳过相同帧");
                u.checkbox(&mut self.draft.display.clear_on_exit, "退出清黑");
                u.add(
                    egui::Slider::new(&mut self.draft.sensor.interval_ms, 1000..=5000)
                        .step_by(250.)
                        .text("采集 ms"),
                );
            });
            ui.horizontal_wrapped(|u| {
                egui::ComboBox::from_id_salt("source")
                    .selected_text(source(self.draft.sensor.source))
                    .show_ui(u, |u| {
                        for s in [
                            SensorSource::Auto,
                            SensorSource::Basic,
                            SensorSource::Hwinfo,
                            #[cfg(windows)]
                            SensorSource::Adlx,
                            #[cfg(windows)]
                            SensorSource::Nvml,
                        ] {
                            u.selectable_value(&mut self.draft.sensor.source, s, source(s));
                        }
                    });
                #[cfg(windows)]
                {
                    if self.state.as_ref().is_some_and(|s| s.demo) {
                        u.small("样例数据演练不支持登录自启。");
                    } else if self.state.as_ref().is_none_or(|s| !s.autostart_guarded) {
                        u.small("此后台版本不支持安全修改登录自启，请先更新后台。");
                    } else if let Some(current) = self.autostart_setting() {
                        let label = if current {
                            "关闭登录自启…"
                        } else {
                            "开启登录自启…"
                        };
                        if u.button(label).clicked()
                            && let Some(state) = &self.state
                        {
                            self.confirm_start = Some(AutostartConfirmation {
                                target: AutostartTarget {
                                    instance: state.instance.clone(),
                                    mock: state.mock,
                                },
                                enable: !current,
                            });
                        }
                    } else if let Some(state) = &self.state {
                        let (status, query_allowed) = autostart_status(
                            state.autostart_pending,
                            state.autostart_error.as_deref(),
                        );
                        u.small(status);
                        if u.add_enabled(query_allowed, egui::Button::new("查询登录自启状态"))
                            .clicked()
                        {
                            self.send(Request::Probe);
                        }
                    }
                }
                if u.button("退出后台").clicked() {
                    self.send(Request::Quit);
                }
            });
            #[cfg(windows)]
            if self.draft.sensor.source == SensorSource::Auto {
                ui.horizontal_wrapped(|u| {
                    u.label("LibreHardwareMonitor 本机备援");
                    u.add(egui::DragValue::new(&mut self.draft.sensor.lhm_port).range(0..=65535))
                        .on_hover_text("填 LHM 已配置的本机端口；0 为关闭，不会自动启动 LHM。");
                    u.label("端口（0 = 关闭）");
                    if self.draft.sensor.lhm_port != 0 {
                        let mut id = self
                            .lhm_gpu_entry
                            .clone()
                            .unwrap_or_else(|| self.draft.sensor.lhm_gpu_id.clone());
                        if u.add(
                            egui::TextEdit::singleline(&mut id)
                                .char_limit(64)
                                .hint_text("例如 /gpu-amd/0")
                                .desired_width(145.),
                        )
                        .changed()
                        {
                            self.lhm_gpu_entry = Some(id.clone());
                        }
                        let value = id.trim();
                        let valid = value.is_empty() || vk_core::config::lhm_id_valid(value);
                        if u.add_enabled(
                            valid && self.lhm_gpu_entry.is_some(),
                            egui::Button::new("应用显卡 ID"),
                        )
                        .clicked()
                        {
                            self.draft.sensor.lhm_gpu_id = value.to_owned();
                            self.lhm_gpu_entry = None;
                        }
                    }
                });
            }
            #[cfg(windows)]
            if self.draft.sensor.source == SensorSource::Adlx {
                ui.horizontal_wrapped(|u| {
                    let mut manual = self.draft.sensor.adlx_gpu_id.is_some();
                    if u.checkbox(&mut manual, "按 ADLX 显卡 ID 选择").changed() {
                        self.draft.sensor.adlx_gpu_id = manual.then_some(0);
                    }
                    if let Some(id) = self.draft.sensor.adlx_gpu_id.as_mut() {
                        u.add(egui::DragValue::new(id));
                    }
                    u.label("只有一张 AMD 卡时可自动选择；多张卡请按检测结果填写。");
                });
            }
            #[cfg(windows)]
            if self.draft.sensor.source == SensorSource::Nvml {
                ui.horizontal_wrapped(|u| {
                    let current = &mut self.draft.sensor.nvml_gpu_uuid;
                    let devices = self
                        .state
                        .as_ref()
                        .map(|s| s.reading.nvml_adapters.as_slice())
                        .unwrap_or(&[]);
                    let named = |card: &vk_core::monitor::NvmlAdapter| {
                        format!(
                            "{} · {}",
                            if card.name.is_empty() {
                                "NVIDIA GPU"
                            } else {
                                &card.name
                            },
                            card.uuid
                        )
                    };
                    let selected = if current.is_empty() {
                        "自动（仅一张 NVIDIA 显卡）".to_owned()
                    } else {
                        devices
                            .iter()
                            .find(|x| x.uuid.eq_ignore_ascii_case(current))
                            .map_or_else(|| format!("已指定：{current}"), named)
                    };
                    egui::ComboBox::from_id_salt("nvml_gpu")
                        .selected_text(selected)
                        .show_ui(u, |u| {
                            if u.selectable_label(current.is_empty(), "自动（仅一张 NVIDIA 显卡）")
                                .clicked()
                            {
                                current.clear();
                            }
                            for card in devices {
                                if u.selectable_label(
                                    card.uuid.eq_ignore_ascii_case(current),
                                    named(card),
                                )
                                .clicked()
                                {
                                    current.clone_from(&card.uuid);
                                }
                            }
                        });
                });
            }
            ui.separator();
            if let Some(s) = &self.state {
                ui.label(format!("HWiNFO：{}", s.reading.hwinfo));
                if !s.reading.lhm.is_empty() {
                    ui.label(&s.reading.lhm);
                }
                if !s.reading.nvml.is_empty() {
                    ui.label(sensor_guidance::nvml_summary(s));
                }
                if !s.reading.adlx.is_empty() {
                    ui.label(&s.reading.adlx);
                }
                ui.label(format!("媒体：{}", s.reading.media));
            }
        });
        ui.add_space(12.);
        calibration::settings(ui, &mut self.draft.sensor);
        self.local_json_settings(ui);
        self.text_font_settings(ui);
        self.local_number_settings(ui);
        self.output_spectrum_settings(ui);
        ui.add_space(8.);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("实时传感器读数").strong());
            if ui
                .button("刷新传感器状态")
                .on_hover_text("只读取后台最近的状态，不触发额外采样、设备检测或设置更改。")
                .clicked()
            {
                self.send(Request::State);
            }
        });
        ui.small("上方配置决定卡片使用的数据源；各来源的原始项另列。");
        if let Some(state) = &self.state {
            sensor_guidance::show(ui, paint, state, &self.draft.sensor);
            self.show_temperature_sources(ui, state);
            sensor_extrema::show(ui, state.reading.run_sensor_extrema);
            if state.sample_stale {
                return;
            }
        }
        if self
            .sensor_refresh
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(1200))
            && self.send(Request::SensorPage {
                offset: self.sensor_offset,
            })
        {
            self.sensor_refresh = Some(Instant::now());
        }
        let Some(page) = &self.sensor_page else {
            ui.label("等待传感器快照…");
            return;
        };
        let mut jump = None;
        ui.horizontal(|u| {
            let size = vk_core::ipc::SensorPage::SIZE;
            if u.add_enabled(page.offset > 0, egui::Button::new("上一页"))
                .clicked()
            {
                jump = Some(page.offset.saturating_sub(size));
            }
            u.label(format!(
                "{}–{} / {}",
                if page.total == 0 { 0 } else { page.offset + 1 },
                page.offset + page.rows.len(),
                page.total
            ));
            if u.add_enabled(
                page.offset + page.rows.len() < page.total,
                egui::Button::new("下一页"),
            )
            .clicked()
            {
                jump = Some(page.offset + size);
            }
        });
        egui::Grid::new("raw_sensor_table")
            .striped(true)
            .num_columns(4)
            .show(ui, |u| {
                for h in ["来源", "分组", "指标", "读数"] {
                    u.strong(h);
                }
                u.end_row();
                for row in &page.rows {
                    u.label(&row.source);
                    u.add(egui::Label::new(&row.group).wrap());
                    u.add(egui::Label::new(&row.name).wrap());
                    u.monospace(format!("{} {}", row.value, row.unit));
                    u.end_row();
                }
            });
        if let Some(offset) = jump {
            self.sensor_offset = offset;
            self.sensor_refresh = None;
        }
    }
}
impl App {
    fn prefers_dark(&self, ctx: &egui::Context) -> bool {
        match self.appearance {
            Appearance::Dark => true,
            Appearance::Light => false,
            Appearance::System => ctx.system_theme() != Some(egui::Theme::Light),
        }
    }
    fn draw_desktop_inspector(&mut self, ctx: &egui::Context, paint: Paint, width: f32) {
        egui::SidePanel::right("studio-inspector")
            .resizable(false)
            .exact_width(width)
            .frame(paint.panel(paint.inspector, 15))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(("inspector_scroll", self.inspector))
                    .show(ui, |ui| self.inspector_ui(ui, paint));
            });
    }

    fn draw_workspace(&mut self, ctx: &egui::Context) {
        if ctx.input(|input| input.viewport().close_requested()) {
            self.stop_demo_observation(StopReason::StudioExit);
        }
        if matches!(self.close, close::Close::Discard) {
            #[cfg(any(windows, test))]
            self.hide_power_plan();
            return;
        }
        self.poll(ctx);
        self.prune_image_reuse();
        self.begin_local_banner_input(ctx);
        if self.view != View::Themes {
            self.thumbs.clear();
            self.theme_preview.close();
        }
        let mut before = self.draft.clone();
        self.poll_theme_file(ctx);
        self.poll_image_import(ctx);
        let dark = match self.appearance {
            Appearance::Dark => true,
            Appearance::Light => false,
            Appearance::System => ctx.system_theme() != Some(egui::Theme::Light),
        };
        let paint = Paint::from(dark, self.accent);
        if self.monitor {
            egui::TopBottomPanel::top("monitor-header")
                .frame(paint.panel(paint.sidebar, 9))
                .show(ctx, |u| {
                    u.horizontal(|u| {
                        u.heading("输出监视窗");
                        u.label(eyebrow("软件输出 · 不代表实体屏回读", paint));
                    });
                });
            egui::TopBottomPanel::bottom("monitor-controls")
                .frame(paint.panel(paint.sidebar, 9))
                .show(ctx, |u| {
                    u.horizontal_wrapped(|u| {
                        let paused = self.state.as_ref().is_some_and(|s| s.paused || s.black);
                        if u.add_enabled(
                            self.online,
                            egui::Button::new(if paused {
                                "恢复推流"
                            } else {
                                "暂停推流"
                            }),
                        )
                        .clicked()
                        {
                            self.send(if paused {
                                Request::Resume
                            } else {
                                Request::Pause
                            });
                        }
                        if u.add_enabled(
                            self.online && !self.device_worker_stopped(),
                            egui::Button::new("安全重连"),
                        )
                        .on_disabled_hover_text("后台未连接，或设备线程已停止，请检查后台。")
                        .clicked()
                        {
                            self.send(Request::Reconnect);
                        }
                        let retry = !self.inflight
                            && (self.draft_conflicted() || self.draft_error.is_some());
                        if retry {
                            u.label("尚未确认切换，请重新选择主题。");
                        }
                        if let Some(state) = self.state.as_ref().filter(|_| self.online) {
                            let mut selected = None;
                            u.menu_button("切换主题", |u| {
                                for p in state
                                    .config
                                    .presets
                                    .iter()
                                    .chain(Preset::reference_themes().iter())
                                {
                                    if u.button(&p.name).clicked() {
                                        selected = Some(p.clone());
                                        u.close();
                                    }
                                }
                            });
                            if let Some(p) = selected {
                                if retry {
                                    self.reload_draft();
                                }
                                // Even an identical preset may switch away from an app page.
                                p.apply(&mut self.draft);
                                self.pending_manual_preset = true;
                                self.mark_draft_edited(Instant::now());
                                self.submit_draft(true);
                            }
                        }
                        if u.button("打开编辑器").clicked()
                            && let Ok(exe) = std::env::current_exe()
                        {
                            let _ = std::process::Command::new(exe)
                                .arg("--config")
                                .arg(&self.path)
                                .spawn();
                        }
                    });
                });
            egui::CentralPanel::default()
                .frame(paint.panel(paint.canvas, 0))
                .show(ctx, |u| {
                    let h = u.available_height();
                    self.preview(u, paint, h);
                });
            self.close_editor(ctx);
            self.schedule_workspace(ctx);
            return;
        }

        let before_style = (
            self.appearance,
            self.accent,
            ctx.style().visuals.dark_mode,
            self.ui_scale,
        );
        if before_style.2 != dark {
            paint.apply(ctx, dark);
        }
        self.history_step = false;
        if self.online
            && matches!(self.close, close::Close::Open)
            && self.software_mode_dialog.is_none()
            && (!ctx.wants_keyboard_input()
                || self.placement_has_focus(ctx) && self.placement_keys_available(ctx))
            && !self.theme_preview.is_open()
            && !self.library.is_open()
            && self.diagnostic_preview.is_none()
            && !self.touch_preview.is_open()
            && !self.safe_canvas.is_open()
            && !self.connection_guide.is_open()
        {
            let undo = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Z);
            let redo = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Y);
            let redo_alt = egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::Z,
            );
            if ctx.input_mut(|i| i.consume_shortcut(&redo) || i.consume_shortcut(&redo_alt)) {
                self.step_history(true);
            } else if ctx.input_mut(|i| i.consume_shortcut(&undo)) {
                self.step_history(false);
            }
        }
        let title_fill = if dark {
            Color32::from_rgb(46, 49, 55)
        } else {
            paint.sidebar
        };
        egui::TopBottomPanel::top("studio-title")
            .exact_height(43.)
            .frame(paint.panel(title_fill, 9))
            .show(ctx, |ui| {
                ui.horizontal(|u| {
                    let (r, _) = u.allocate_exact_size(egui::vec2(24., 24.), egui::Sense::hover());
                    u.painter().rect_filled(r, 6., paint.blue);
                    let glyph = egui::Rect::from_center_size(
                        r.center() - egui::vec2(0., 1.),
                        egui::vec2(13., 8.),
                    );
                    let ink = egui::Stroke::new(1.35_f32, Color32::WHITE);
                    u.painter()
                        .rect_stroke(glyph, 1., ink, egui::StrokeKind::Inside);
                    u.painter().hline(
                        (r.center().x - 3.)..=(r.center().x + 3.),
                        r.center().y + 5.,
                        ink,
                    );
                    u.label(RichText::new("VK Display Studio").strong());
                    if u.available_width() > 680. {
                        egui::Frame::new()
                            .corner_radius(3)
                            .inner_margin(egui::Margin::symmetric(5, 1))
                            .stroke(egui::Stroke::new(1.0_f32, paint.blue))
                            .show(u, |u| {
                                u.label(RichText::new("STUDIO 2.0").size(10.).color(paint.ink));
                            });
                    }
                    u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                        u.menu_button("应用外观", |u| {
                            u.label("界面缩放（不改变副屏输出）");
                            u.horizontal_wrapped(|u| {
                                for scale in runtime::UI_SCALES {
                                    u.selectable_value(
                                        &mut self.ui_scale,
                                        scale,
                                        format!("{scale}%"),
                                    );
                                }
                            });
                            u.separator();
                            for (option, text) in [
                                (Appearance::System, "跟随系统"),
                                (Appearance::Light, "浅色"),
                                (Appearance::Dark, "深色"),
                            ] {
                                if u.selectable_value(&mut self.appearance, option, text)
                                    .clicked()
                                {
                                    u.close();
                                }
                            }
                            u.separator();
                            u.label("应用强调色");
                            u.horizontal_wrapped(|u| {
                                for (i, (name, [r, g, b])) in
                                    workspace::ACCENTS.into_iter().enumerate()
                                {
                                    let color = Color32::from_rgb(r, g, b);
                                    if u.add(
                                        egui::Button::new(
                                            RichText::new(name).color(Color32::WHITE),
                                        )
                                        .fill(color)
                                        .selected(self.accent == i),
                                    )
                                    .clicked()
                                    {
                                        self.accent = i;
                                        u.close();
                                    }
                                }
                            });
                        });
                    });
                });
            });
        if (self.appearance, self.accent, self.ui_scale)
            != (before_style.0, before_style.1, before_style.3)
        {
            let dark = self.appearance == Appearance::Dark
                || self.appearance == Appearance::System
                    && ctx.system_theme() != Some(egui::Theme::Light);
            Paint::from(dark, self.accent).apply(ctx, dark);
            let mut prefs = self.preferences.clone();
            prefs.appearance = Some(
                match self.appearance {
                    Appearance::Dark => "dark",
                    Appearance::Light => "light",
                    Appearance::System => "system",
                }
                .into(),
            );
            prefs.accent = Some(self.accent);
            prefs.ui_scale = Some(self.ui_scale);
            if self.ui_scale != before_style.3 {
                ctx.set_zoom_factor(f32::from(self.ui_scale) / 100.);
            }
            match prefs.save(&self.path) {
                Ok(()) => self.preferences = prefs,
                Err(e) => self.error = Some(format!("外观保存失败：{e}")),
            }
        }
        self.alert_bar(ctx, paint);
        let width = ctx.screen_rect().width();
        let compact = width <= 950.;
        let sidebar = (width * 0.208).clamp(190., 300.);
        let inspector = (width * 0.223).clamp(246., 330.);
        egui::TopBottomPanel::bottom("studio-status")
            .exact_height(28.)
            .frame(paint.panel(paint.sidebar, 6))
            .show(ctx, |u| self.global_status(u, paint));
        if compact {
            egui::TopBottomPanel::top("studio-nav-compact")
                .exact_height(49.)
                .frame(paint.panel(paint.sidebar, 5))
                .show(ctx, |u| {
                    let w = (u.available_width() - 2. * u.spacing().item_spacing.x) / 3.;
                    u.horizontal(|u| {
                        for v in View::ALL {
                            if workspace::nav(u, v, self.view == v, w, paint).clicked() {
                                self.view = v;
                            }
                        }
                    });
                });
        } else {
            egui::SidePanel::left("studio-sidebar")
                .resizable(false)
                .exact_width(sidebar)
                .frame(paint.panel(paint.sidebar, 12))
                .show(ctx, |u| self.sidebar(u, paint));
        }
        if !self.online {
            egui::TopBottomPanel::top("preview-start")
                .frame(paint.panel(paint.inspector, 11))
                .show(ctx, |u| {
                    u.label("软件预览和演练不写入 USB。连接实体屏需先检查，再确认启动。");
                    u.horizontal_wrapped(|u| {
                        if u.button("选择软件预览或样例演练…").clicked() {
                            self.open_software_mode();
                        }
                        if self.view != View::Device && u.button("连接实体副屏…").clicked()
                        {
                            self.view = View::Device;
                            self.connection_guide.open();
                        }
                    });
                });
        }
        if !self.inflight && (self.draft_conflicted() || self.draft_error.is_some()) {
            egui::TopBottomPanel::top("draft-reconciliation")
                .frame(paint.panel(paint.inspector, 11))
                .show(ctx, |u| {
                    if self.draft_conflicted() {
                        u.label("后台配置或实例已变化。保留本地草稿，未覆盖后台配置。");
                    } else if let Some(error) = &self.draft_error {
                        u.label(format!("未确认应用草稿：{error}"));
                    }
                    if let Some(state) = &self.state {
                        u.collapsing("查看本地草稿与后台配置", |u| {
                            // Use the same field names as the user's configuration file.
                            u.columns(2, |cols| {
                                for (col, (label, config)) in cols
                                    .iter_mut()
                                    .zip([("本地草稿", &self.draft), ("后台配置", &state.config)])
                                {
                                    col.strong(label);
                                    egui::ScrollArea::both()
                                        .id_salt(label)
                                        .max_height(165.)
                                        .show(col, |u| {
                                            u.monospace(
                                                config.to_toml().unwrap_or_else(|e| e.to_string()),
                                            );
                                        });
                                }
                            });
                        });
                    }
                    u.horizontal_wrapped(|u| {
                        if u.add_enabled(
                            self.online && self.state.is_some(),
                            egui::Button::new("放弃草稿并重新加载"),
                        )
                        .clicked()
                        {
                            self.reload_draft();
                            before.clone_from(&self.draft);
                        }
                        if u.add_enabled(
                            self.online && !self.draft_conflicted(),
                            egui::Button::new("重试应用"),
                        )
                        .clicked()
                        {
                            self.mark_draft_edited(Instant::now());
                        }
                    });
                });
        }
        egui::TopBottomPanel::top("workspace-toolbar")
            .exact_height(62.)
            .frame(paint.panel(paint.inspector, 11))
            .show(ctx, |u| self.workspace_header(u, paint));
        if self.history_step
            && self.placement_focus.is_some()
            && !placement_keys::same_history_owner(&before.cards, &self.draft.cards, self.active)
        {
            self.release_placement_focus(ctx);
        }
        if self.view == View::Canvas && !compact && !self.clean {
            self.draw_desktop_inspector(ctx, paint, inspector);
        }
        // A wide window can still be too short for a fixed dock. Use the
        // actual central width and dock column count, reserving the controls,
        // status, and at least as much canvas as the shared scroll variant.
        let center = ctx.available_rect();
        let rows = 12usize.div_ceil(panels::canvas_dock_columns(center.width() - 16.)) as f32;
        let dock_budget = if self.clean {
            0.
        } else {
            68. + rows * (34. + ctx.style().spacing.item_spacing.y)
        };
        let short_canvas = center.height() < 55. + 42. + 229. + dock_budget;
        let embedded_tools = short_canvas || compact;
        if self.view == View::Canvas {
            egui::TopBottomPanel::top("canvas-tools")
                .frame(paint.panel(paint.inspector, if short_canvas { 4 } else { 11 }))
                .show(ctx, |ui| self.canvas_top(ui, paint));
            if !embedded_tools {
                egui::TopBottomPanel::bottom("canvas-output")
                    .exact_height(42.)
                    .frame(paint.panel(paint.sidebar, 7))
                    .show(ctx, |u| self.output_bar(u, paint));
                if !self.clean {
                    egui::TopBottomPanel::bottom("canvas-components")
                        .frame(paint.panel(paint.inspector, 8))
                        .show(ctx, |u| self.canvas_dock(u, paint));
                }
            }
        }
        egui::CentralPanel::default()
            .frame(paint.panel(paint.canvas, 0))
            .show(ctx, |u| match self.view {
                View::Canvas if !embedded_tools => {
                    let height = u.available_height();
                    egui::ScrollArea::both()
                        .id_salt("canvas_stage")
                        .auto_shrink([false, false])
                        .scroll_source(egui::scroll_area::ScrollSource {
                            drag: false,
                            ..Default::default()
                        })
                        .show(u, |u| self.preview(u, paint, height));
                }
                View::Canvas => {
                    let visible_height = u.available_height();
                    egui::ScrollArea::vertical()
                        .id_salt("compact_canvas")
                        .show(u, |u| {
                            egui::ScrollArea::horizontal()
                                .id_salt("compact_canvas_preview")
                                .scroll_source(egui::scroll_area::ScrollSource {
                                    drag: false,
                                    ..Default::default()
                                })
                                .show(u, |u| {
                                    let height = if short_canvas {
                                        visible_height.clamp(93., 229.)
                                    } else {
                                        (u.available_width() * 0.38 + 58.).clamp(245., 335.)
                                    };
                                    self.preview(u, paint, height);
                                });
                            paint
                                .panel(paint.sidebar, 9)
                                .show(u, |u| self.output_bar(u, paint));
                            if !self.clean {
                                paint
                                    .panel(paint.inspector, 12)
                                    .show(u, |u| self.canvas_dock(u, paint));
                            }
                            if !self.clean && compact {
                                paint
                                    .panel(paint.inspector, 15)
                                    .show(u, |u| self.inspector_ui(u, paint));
                            }
                        });
                }
                view => {
                    egui::ScrollArea::vertical()
                        .id_salt(("workspace_scroll", view))
                        .show(u, |u| {
                            egui::Frame::new()
                                .inner_margin(24)
                                .show(u, |ui| match view {
                                    View::Themes => self.themes(ui, paint),
                                    View::Device => {
                                        self.device_overview(ui, paint);
                                        self.safe_canvas.entry(ui, paint);
                                        self.touch_preview.entry(ui, paint, &self.draft);
                                        self.alert_controls(ui, paint);
                                        // Do not issue live sensor-page requests behind these local dialogs.
                                        let device_controls_visible = self.online
                                            && !self.safe_canvas.is_open()
                                            && !self.touch_preview.is_open()
                                            && !self.connection_guide.is_open();
                                        if device_controls_visible {
                                            self.device(ui, paint);
                                        }
                                        // Keep the optional reference below the existing operating controls.
                                        panels::orientation_reference::show(ui);
                                        self.output_route_banner_setting(ui, paint);
                                        // Keep this optional system action below all existing controls.
                                        #[cfg(any(windows, test))]
                                        if let Some(panel) = &mut self.power_plan {
                                            if device_controls_visible {
                                                panel.draw(ui);
                                            } else {
                                                panel.hide();
                                            }
                                        }
                                        // Observability must not push an existing action out of view.
                                        self.usb_host_diagnostics(ui, paint);
                                    }
                                    _ => unreachable!(),
                                });
                        });
                }
            });
        #[cfg(windows)]
        if let Some(confirmation) = self.confirm_start.clone() {
            let enable = confirmation.enable;
            egui::Window::new("确认登录自启")
                .collapsible(false)
                .show(ctx, |u| {
                    let still_current = self.autostart_target_is_current(&confirmation);
                    if !still_current {
                        u.label("登录自启状态已变化或未确认，请关闭后重新检查。");
                    } else if !enable {
                        u.label("将删除本配置对应的 VK Display 登录任务。");
                    } else if !confirmation.target.mock {
                        u.colored_label(
                            Color32::YELLOW,
                            "将在登录时启动当前配置并连接 USB 实体屏，不申请管理员权限。",
                        );
                    } else {
                        u.label("将在登录时使用本机数据启动软件预览，不连接 USB。");
                    }
                    u.horizontal(|u| {
                        if u.add_enabled(still_current, egui::Button::new("确认"))
                            .clicked()
                            && self.send(Request::Autostart {
                                enable,
                                expected: Some(confirmation.target.clone()),
                            })
                        {
                            self.confirm_start = None;
                        }
                        if u.button("取消").clicked() {
                            self.confirm_start = None;
                        }
                    });
                });
        }
        self.show_diagnostic_preview(ctx, paint);
        self.show_connection_guide(ctx, paint);
        self.safe_canvas.show(ctx, paint, self.view == View::Device);
        let touch_reading = self
            .state
            .as_ref()
            .filter(|s| self.online && !s.sample_stale)
            .map(|s| (s.instance.as_str(), &s.reading));
        self.touch_preview
            .show(ctx, paint, self.view == View::Device, touch_reading);
        self.show_software_mode(ctx, paint);
        self.show_image_reuse(ctx, paint);
        self.show_asset_library(ctx, paint);
        if self.view != View::Canvas {
            self.reset_placement_gesture(ctx);
        }
        if !self.online
            || self.view != View::Canvas
            || self.clean
            || self.inspector != Inspector::Background
        {
            self.wallpaper.hide(ctx, &self.draft.background.path);
        }
        const SMOKE_ACCENT: [u8; 4] = [90, 200, 250, 255];
        // The GUI regression drives the same edit queue as a color-picker action,
        // then waits for both the saved revision and the newly rendered frame.
        if self.smoke.is_some()
            && self.texture.is_some()
            && self.smoke_revision.is_none()
            && let Some(st) = self.state.as_ref().filter(|_| self.online)
            && let Some(card) = self.draft.cards.first_mut()
        {
            self.smoke_revision = Some((st.revision, st.frame_no));
            card.accent = SMOKE_ACCENT;
        }
        if before != self.draft {
            let now = Instant::now();
            if !self.history_step && self.draft.validate().is_ok() {
                self.history.record(
                    Visual::of(&before),
                    &self.draft,
                    ctx.input(|i| i.pointer.primary_down()),
                    now,
                );
            }
            self.mark_draft_edited(now);
        }
        if !ctx.input(|i| i.pointer.primary_down()) {
            self.history.end_gesture();
        }
        // An edit and the native close request can arrive in the same frame.
        self.close_editor(ctx);
        if let Some(p) = &self.smoke {
            let done =
                self.smoke_revision
                    .zip(self.state.as_ref())
                    .is_some_and(|((rev, frame), st)| {
                        st.revision > rev
                            && st.frame_no > frame
                            && st.persisted
                            && st
                                .config
                                .cards
                                .first()
                                .is_some_and(|c| c.accent == SMOKE_ACCENT)
                    });
            if done && !self.screenshot_sent {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
                self.screenshot_sent = true;
            }
            for e in ctx.input(|i| i.events.clone()) {
                if let egui::Event::Screenshot { image, .. } = e {
                    let bytes = image
                        .pixels
                        .iter()
                        .flat_map(|x| x.to_array())
                        .collect::<Vec<_>>();
                    let shot = if self.smoke_page == 0 {
                        p.clone()
                    } else {
                        let page = ["", "background", "themes", "device"][self.smoke_page];
                        let stem = p.file_stem().unwrap_or_default().to_string_lossy();
                        p.with_file_name(format!("{stem}-{page}.png"))
                    };
                    if let Err(e) = image::save_buffer(
                        shot,
                        &bytes,
                        image.width() as u32,
                        image.height() as u32,
                        image::ColorType::Rgba8,
                    ) {
                        eprintln!("{e}");
                    }
                    self.smoke_page += 1;
                    if self.smoke_page == 4 {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    } else {
                        let (view, inspector) = [
                            (View::Canvas, Inspector::Card),
                            (View::Canvas, Inspector::Background),
                            (View::Themes, Inspector::Card),
                            (View::Device, Inspector::Card),
                        ][self.smoke_page];
                        self.view = view;
                        self.inspector = inspector;
                        self.screenshot_sent = false;
                        ctx.request_repaint();
                    }
                    break;
                }
            }
        }
        self.schedule_workspace(ctx);
    }

    #[cfg(any(windows, test))]
    fn hide_power_plan(&mut self) {
        if let Some(panel) = &mut self.power_plan {
            panel.hide();
        }
    }

    fn schedule_workspace(&mut self, ctx: &egui::Context) {
        if self.view != View::Device || self.monitor {
            panels::orientation_reference::leave(ctx);
            #[cfg(any(windows, test))]
            self.hide_power_plan();
        }
        if self.local_banner_blocked(ctx).is_some() {
            self.local_banner.hide();
        }
        let mode_changed = self.output_mode.swap(self.clean, Ordering::Relaxed) != self.clean;
        let next = if ctx.input(|i| i.viewport().minimized == Some(true)) {
            PREVIEW_OFF
        } else if self.monitor || self.view == View::Canvas {
            PREVIEW_CANVAS
        } else {
            PREVIEW_OFF
        };
        if self.preview_demand.swap(next, Ordering::Relaxed) != next || mode_changed {
            let _ = self.tx.try_send(Job::WakePreview);
        }
        if let Some(start) = self
            .pending_since
            .filter(|_| self.online && !self.inflight && !self.draft_conflicted())
        {
            ctx.request_repaint_after(
                Duration::from_millis(55)
                    .saturating_sub(start.elapsed())
                    .max(Duration::from_millis(12)),
            );
        }
    }
}
impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.draw_workspace(ctx);
    }
}

#[cfg(any(windows, test))]
fn autostart_status(pending: bool, error: Option<&str>) -> (&'static str, bool) {
    if pending {
        let status = if error == Some("timeout") {
            "Windows 响应超时，仍在等待。若长时间未恢复，请重启后台。"
        } else {
            "正在检查或更新登录自启…"
        };
        return (status, false);
    }
    let status = match error {
        Some("disabled") => "登录任务已被禁用。请先在 Windows 任务计划程序中检查该任务。",
        Some("access") => "无法读取登录任务。请检查账户权限和 Windows 任务计划服务后重试。",
        Some("timeout") => "Windows 响应超时。请重新查询。",
        Some("write_failed") => "登录任务未能修改。请先重新查询实际状态。",
        Some("changed") => "登录任务已变化。请重新查询，再确认操作。",
        Some("verify_failed") => "未能验证登录任务的最终状态。请重新查询。",
        Some("foreign") => "现有任务不属于当前配置。请先在 Windows 任务计划程序中核对。",
        Some("unavailable") => "暂时无法访问 Windows 任务计划程序。请检查该服务后重试。",
        _ => "尚未确认登录自启状态。请查询后再修改。",
    };
    (status, true)
}

fn effect(x: Effect) -> &'static str {
    match x {
        Effect::Off => "关闭",
        Effect::Grid => "网格",
        Effect::Stars => "星点",
        Effect::Wave => "柔光波浪",
        Effect::Aurora => "流体极光",
    }
}
fn source(x: SensorSource) -> &'static str {
    match x {
        SensorSource::Auto => "自动",
        SensorSource::Basic => "系统基础",
        SensorSource::Hwinfo => "优先 HWiNFO",
        SensorSource::Adlx => "AMD ADLX（直连）",
        SensorSource::Nvml => "NVIDIA NVML（直连）",
    }
}
const PREVIEW_OFF: u8 = 0;
const PREVIEW_CANVAS: u8 = 1;
const STATUS_PERIOD: Duration = Duration::from_millis(500);
const ACTIVE_FRAME: Duration = Duration::from_millis(45);
const IDLE_FRAME: Duration = Duration::from_millis(125);
const OFFLINE_PERIOD: Duration = Duration::from_millis(500);

fn frame_period(connected: bool, shown: bool, active: bool) -> Option<Duration> {
    (connected && shown).then_some(if active { ACTIVE_FRAME } else { IDLE_FRAME })
}

fn worker(
    path: PathBuf,
    rx: mpsc::Receiver<Job>,
    tx: mpsc::SyncSender<Output>,
    frames: Arc<PreviewMailbox>,
    ctx: egui::Context,
    output_mode: Arc<AtomicBool>,
    demand: Arc<AtomicU8>,
) {
    let mut map: Option<(String, FrameReader)> = None;
    let mut seq = 0;
    let mut buf = Vec::new();
    let mut last_output = output_mode.load(Ordering::Relaxed);
    let mut status_at = Instant::now();
    let mut frame_at = status_at;
    let mut fast_until = status_at;
    let mut animated = false;
    let mut connected = false;
    let mut stream = 0u64;
    let mut instance: Option<String> = None;
    let mut software_child = mode_selection::ManagedChild::default();
    let notify = |o| {
        if tx.send(o).is_ok() {
            ctx.request_repaint();
        }
    };
    loop {
        if let Some(report) = software_child.poll_observation(&path) {
            notify(Output::DemoExitObserved(report));
        }
        let shown = demand.load(Ordering::Relaxed) == PREVIEW_CANVAS;
        let deadline = if connected && shown {
            status_at.min(frame_at)
        } else {
            status_at
        };
        let job = match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(x) => Some(x),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        if let Some(Job::ConnectScreen(task)) = job {
            // This path also serves an offline Studio; no IPC endpoint is needed for
            // the probe. Re-poll the profile after any outcome, including timeouts.
            notify(Output::ConnectionResult(task.run(&path)));
            status_at = Instant::now();
            continue;
        }
        if let Some(Job::SwitchSoftwareMode(plan)) = job {
            let result = mode_selection::transition(&path, plan, &mut software_child);
            if result.is_ok() {
                connected = false;
                map = None;
                seq = 0;
            }
            notify(Output::SoftwareModeResult(result));
            status_at = Instant::now();
            continue;
        }
        let draft_update = matches!(job, Some(Job::DraftUpdate(_)));
        let ep = match Endpoint::client(&path) {
            Ok(e) => e,
            Err(_) => {
                if let Some(Job::DiagnosticContext(request)) = job {
                    if let Some(reply) = request.finish(None) {
                        notify(Output::DiagnosticContext(reply));
                    }
                    continue;
                }
                if draft_update {
                    notify(Output::DraftResult(Err("后台未连接，草稿未发送".into())));
                }
                if let Some(Job::Media { ticket, .. }) = job {
                    notify(Output::MediaResult {
                        ticket,
                        result: Err(MediaControlError::NotConfirmed),
                    });
                }
                if connected
                    || draft_update
                    || matches!(job, Some(Job::Request(_) | Job::Media { .. }))
                {
                    notify(Output::Offline);
                }
                connected = false;
                map = None;
                seq = 0;
                status_at = Instant::now() + OFFLINE_PERIOD;
                continue;
            }
        };
        match job {
            Some(Job::DiagnosticContext(request)) => {
                if let Some(reply) = request.fetch(&ep) {
                    notify(Output::DiagnosticContext(reply));
                }
            }
            Some(Job::Request(r) | Job::DraftUpdate(r)) => {
                let save = matches!(r, Request::Save);
                if matches!(
                    r,
                    Request::Update { .. }
                        | Request::ReloadImage { .. }
                        | Request::Pause
                        | Request::Resume
                        | Request::Black
                ) {
                    frame_at = Instant::now();
                    fast_until = frame_at + Duration::from_millis(300);
                }
                match ep.send(r) {
                    Ok(v) if draft_update => {
                        let result = if v.ok {
                            v.state
                                .map(Box::new)
                                .ok_or_else(|| "后台未返回草稿回执".to_owned())
                        } else {
                            Err(v.error.unwrap_or_else(|| "后台拒绝应用草稿".into()))
                        };
                        notify(Output::DraftResult(result));
                    }
                    Ok(v) if v.ok => {
                        if let Some(sensors) = v.sensors {
                            notify(Output::Sensors(sensors));
                        }
                        if let Some(s) = v.state {
                            notify(Output::Ack(Box::new(s)));
                        } else if save {
                            notify(Output::Bad("后台未返回保存回执".into()));
                        }
                    }
                    Ok(v) => notify(Output::Bad(
                        v.error.unwrap_or_else(|| "后台拒绝请求".into()),
                    )),
                    Err(e) => {
                        let error = format!("后台通信失败：{e}");
                        if draft_update {
                            notify(Output::DraftResult(Err(error)));
                        } else {
                            notify(Output::Bad(error));
                        }
                        notify(Output::Offline);
                        connected = false;
                        map = None;
                        seq = 0;
                    }
                }
            }
            Some(Job::Media { ticket, request }) => {
                let result = match ep.send(request) {
                    Ok(response) if response.ok => response
                        .state
                        .map(Box::new)
                        .ok_or(MediaControlError::NotConfirmed),
                    Ok(_) => Err(MediaControlError::NotConfirmed),
                    Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                        Err(MediaControlError::TimedOut)
                    }
                    Err(_) => Err(MediaControlError::NotConfirmed),
                };
                notify(Output::MediaResult { ticket, result });
            }
            Some(Job::WakePreview) => {
                frame_at = Instant::now();
            }
            Some(Job::SwitchSoftwareMode(_) | Job::ConnectScreen(_)) => {
                unreachable!("handled before opening an endpoint")
            }
            None => {}
        }
        if Instant::now() >= status_at {
            let requested = Instant::now();
            match ep.send(Request::State) {
                Ok(v) if v.ok => {
                    if let Some(s) = v.state {
                        animated = !s.paused
                            && !s.output_is_black()
                            && (s.config.background.effect != Effect::Off
                                || vk_core::monitor::has_animated_instruments(
                                    &s.config, &s.reading,
                                ));
                        if !connected || instance.as_deref() != Some(&s.instance) {
                            stream = stream.wrapping_add(1);
                            instance = Some(s.instance.clone());
                            seq = 0;
                            map = None;
                        }
                        notify(Output::Status {
                            requested,
                            state: Box::new(s),
                            stream,
                            frame_timing: v.frame_timing,
                        });
                        connected = true;
                    }
                }
                _ => {
                    if connected {
                        notify(Output::Offline);
                    }
                    connected = false;
                    map = None;
                    seq = 0;
                }
            }
            status_at = Instant::now() + STATUS_PERIOD;
        }
        let shown = demand.load(Ordering::Relaxed) == PREVIEW_CANVAS;
        if let Some(period) =
            frame_period(connected, shown, animated || Instant::now() < fast_until)
            && Instant::now() >= frame_at
        {
            let output = output_mode.load(Ordering::Relaxed);
            if output != last_output {
                seq = 0;
                last_output = output;
            }
            let query = if output {
                Request::OutputFrame
            } else {
                Request::Frame
            };
            match ep.send(query) {
                Ok(v) if v.ok => {
                    if let Some(id) = v.frame_id {
                        if map.as_ref().is_none_or(|(a, _)| a != &id) {
                            map = FrameReader::open(ep.root(), &id).ok().map(|r| (id, r));
                            seq = 0;
                        }
                        if let Some((_, reader)) = &map {
                            buf.resize(RGBA_BYTES, 0);
                            if let Ok(Some(n)) = reader.read(seq, &mut buf)
                                && frames.offer_frame(
                                    PreviewTarget { stream, output },
                                    v.frame_page,
                                    &mut buf,
                                )
                            {
                                seq = n;
                                ctx.request_repaint();
                            }
                        }
                    }
                }
                // Preview polling is opportunistic. A frame failure must never
                // be mistaken for the outcome of a user command.
                _ => {}
            }
            frame_at = Instant::now() + period;
        } else if !shown {
            map = None;
            seq = 0;
            frames.discard();
        }
    }
}

#[cfg(test)]
#[test]
fn preview_cadence_backs_off_and_retains_interactive_rate() {
    assert_eq!(frame_period(false, true, true), None);
    assert_eq!(frame_period(true, false, true), None);
    assert_eq!(frame_period(true, true, false), Some(IDLE_FRAME));
    assert_eq!(frame_period(true, true, true), Some(ACTIVE_FRAME));
}

fn primary_release_pos(input: &egui::InputState) -> Option<egui::Pos2> {
    input.events.iter().find_map(|event| match *event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            ..
        } => Some(pos),
        _ => None,
    })
}

fn move_card(cards: &mut Vec<Card>, item: &CardDrag, to: usize) -> bool {
    if item.cards != *cards {
        return false;
    }
    let Some(next) = reordered(cards, item.from, to) else {
        return false;
    };
    *cards = next;
    true
}
fn with_span(cards: &[Card], index: usize, span: u8) -> Option<Vec<Card>> {
    if !(1..=3).contains(&span) {
        return None;
    }
    let mut next = cards.to_vec();
    next.get_mut(index)?.span = span;
    (layout(&next).1 <= 4).then_some(next)
}

fn reordered(cards: &[Card], from: usize, to: usize) -> Option<Vec<Card>> {
    if from >= cards.len() || to >= cards.len() || from == to || cards[from].locked {
        return None;
    }
    let mut next = cards.to_vec();
    let card = next.remove(from);
    next.insert(to, card);
    (layout(&next).1 <= 4).then_some(next)
}

fn crop_from_drag(r: egui::Rect, a: egui::Pos2, b: egui::Pos2) -> Option<[u16; 4]> {
    let norm = |v: f32, min: f32, d: f32| ((v - min) * 10000. / d).round().clamp(0., 10000.) as u16;
    if r.width() <= 0. || r.height() <= 0. {
        return None;
    }
    let (ax, bx) = (norm(a.x, r.min.x, r.width()), norm(b.x, r.min.x, r.width()));
    let (ay, by) = (
        norm(a.y, r.min.y, r.height()),
        norm(b.y, r.min.y, r.height()),
    );
    let (w, h) = (ax.abs_diff(bx), ay.abs_diff(by));
    if w < 20 || h < 20 {
        return None;
    }
    Some([ax.min(bx), ay.min(by), w, h])
}
#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn click(pos: egui::Pos2) -> Vec<egui::Event> {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        vec![egui::Event::PointerMoved(pos), button(true), button(false)]
    }

    #[test]
    fn pending_preview_does_not_hide_control_failure() {
        let (tx, _) = mpsc::sync_channel(4);
        let (out, read) = mpsc::sync_channel(1);
        let preview = Arc::new(PreviewMailbox::default());
        let frames = Arc::clone(&preview);
        let mut app = App::new(tx, read, preview, PathBuf::new(), None);
        app.inflight = true;
        let target = PreviewTarget {
            stream: 0,
            output: false,
        };
        assert!(frames.offer(target, &mut vec![0; RGBA_BYTES]));
        assert!(frames.offer(target, &mut vec![1; RGBA_BYTES]));
        out.send(Output::DraftResult(Err("配置未保存".into())))
            .ok()
            .unwrap();

        app.poll(&egui::Context::default());

        assert!(!app.inflight);
        assert_eq!(app.draft_error.as_deref(), Some("配置未保存"));
    }

    #[test]
    fn reconnect_keeps_the_first_frame_of_the_new_stream() {
        let (tx, _) = mpsc::sync_channel(4);
        let (out, read) = mpsc::sync_channel(4);
        let preview = Arc::new(PreviewMailbox::default());
        let frames = Arc::clone(&preview);
        let mut app = App::new(tx, read, preview, PathBuf::new(), None);
        let ctx = egui::Context::default();
        app.apply_status(state("before", 1));
        app.preview_stream = 1;
        // Model a new first frame arriving just after the old poll checked for a
        // status. That poll must not discard it before the next status is read.
        assert!(frames.offer(
            PreviewTarget {
                stream: 2,
                output: false
            },
            &mut vec![0; RGBA_BYTES]
        ));
        app.poll(&ctx);
        assert!(app.texture.is_none());
        out.send(Output::Offline).ok().unwrap();
        out.send(Output::Status {
            requested: Instant::now(),
            state: Box::new(state("after", 1)),
            stream: 2,
            frame_timing: None,
        })
        .ok()
        .unwrap();
        app.poll(&ctx);

        assert!(app.online);
        assert_eq!(app.preview_stream, 2);
        assert!(app.texture.is_some());
    }

    #[test]
    fn device_sleep_policy_is_opt_in_and_mock_buttons_never_request_os_power() {
        const POLICY: &str = "Windows 睡眠时清黑并暂停副屏推流";
        const SIMULATE: &str = "模拟系统睡眠";
        fn label(shape: &egui::Shape, text: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == text => {
                    Some(t.pos + t.galley.size() / 2.)
                }
                egui::Shape::Vec(children) => children.iter().find_map(|child| label(child, text)),
                _ => None,
            }
        }
        let (tx, jobs) = mpsc::sync_channel(8);
        let (_, read) = mpsc::sync_channel(1);
        let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
        app.view = View::Device;
        let ctx = egui::Context::default();
        Paint::from(true, 0).apply(&ctx, true);
        let frame = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1100., 1900.),
                    )),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let find = |app: &mut App, text| {
            frame(app, vec![]).shapes.iter().find_map(|shape| {
                label(&shape.shape, text).filter(|pos| shape.clip_rect.contains(*pos))
            })
        };
        let click = |app: &mut App, text| {
            let pos = find(app, text).expect("visible Device control");
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(app, vec![egui::Event::PointerMoved(pos), button(true)]);
            frame(app, vec![button(false)]);
        };
        let mut source = state("sleep-ui", 7);
        app.apply_status(source.clone());
        assert!(find(&mut app, POLICY).is_none());
        source.sleep_blanked = Some(false);
        app.apply_status(source.clone());
        assert!(find(&mut app, SIMULATE).is_none());
        assert!(!app.draft.display.blank_on_sleep);
        click(&mut app, POLICY);
        assert!(app.draft.display.blank_on_sleep);
        assert!(!app.draft.display.blank_on_lock);
        app.pending_since = Some(Instant::now() - Duration::from_millis(200));
        frame(&mut app, vec![]);
        assert!(
            jobs.try_iter()
                .any(|job| matches!(job, Job::DraftUpdate(Request::Update {
            base: 7, config, ..
        }) if config.display.blank_on_sleep && !config.display.blank_on_lock))
        );
        source.demo = true;
        source.revision = 8;
        source.config.display.blank_on_sleep = true;
        app.apply_status(source);
        click(&mut app, SIMULATE);
        assert!(jobs.try_iter().any(|job| matches!(
            job,
            Job::Request(Request::SimulateSystemSleep { suspended: true })
        )));
    }

    pub(super) fn state(instance: &str, revision: u64) -> State {
        State {
            daemon_version: None,
            daemon_build: None,
            instance: instance.into(),
            revision,
            persisted: true,
            config: Config::default(),
            reading: Default::default(),
            device: String::new(),
            frame_no: 0,
            page_rotation: None,
            app_pages_ready: None,
            banner_supported: false,
            volume_banner_supported: false,
            output_route_banner_supported: false,
            paused: false,
            black: false,
            session_lock: None,
            sleep_blanked: None,
            demo: false,
            mock: true,
            diagnostic: None,
            doctor: Default::default(),
            working_set: None,
            cpu: None,
            effective_fps: 0.,
            new_frame_fps: None,
            usb_host_submit_fps: None,
            sample_age_ms: None,
            sample_stale: false,
            hwinfo_issue: None,
            lhm_issue: None,
            device_fault: None,
            cooldown_ms: None,
            autostart: None,
            autostart_error: None,
            media_controls: None,
            local_json_configured: None,
            number_input: None,
            number_pair_input: None,
            output_spectrum_permission: None,
            text_font: None,
            autostart_guarded: true,
            autostart_pending: false,
        }
    }

    #[test]
    fn refreshed_state_cannot_rebase_a_pending_draft() {
        let (tx, jobs) = mpsc::sync_channel(4);
        let (out, read) = mpsc::sync_channel(4);
        let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
        let ctx = egui::Context::default();
        app.apply_status(state("first", 7));
        app.draft.display.flip = true;
        app.mark_draft_edited(Instant::now() - Duration::from_millis(100));
        out.send(Output::Status {
            requested: Instant::now(),
            state: Box::new(state("first", 8)),
            stream: 1,
            frame_timing: None,
        })
        .ok()
        .unwrap();

        app.poll(&ctx);

        assert!(app.draft.display.flip);
        assert!(app.draft_conflicted());
        assert!(jobs.try_recv().is_err());
        app.reload_draft();
        assert!(!app.draft.display.flip);
        assert!(!app.draft_conflicted());
    }

    #[test]
    fn only_matching_update_receipt_advances_a_draft_with_new_edits() {
        let (tx, jobs) = mpsc::sync_channel(4);
        let (out, read) = mpsc::sync_channel(4);
        let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
        let ctx = egui::Context::default();
        let edit_time = Instant::now() - Duration::from_millis(100);
        app.apply_status(state("first", 7));
        app.draft.display.flip = true;
        app.mark_draft_edited(edit_time);
        app.poll(&ctx);
        assert!(matches!(
            jobs.try_recv().ok(),
            Some(Job::DraftUpdate(Request::Update { base: 7, .. }))
        ));
        app.draft.display.fps = 2;
        app.mark_draft_edited(edit_time);
        out.send(Output::Ack(Box::new(state("first", 7))))
            .ok()
            .unwrap();
        app.poll(&ctx);
        assert!(app.inflight);
        assert!(jobs.try_recv().is_err());

        let mut ack = state("first", 8);
        ack.config.display.flip = true;
        out.send(Output::DraftResult(Ok(Box::new(ack))))
            .ok()
            .unwrap();
        app.poll(&ctx);
        let Some(Job::DraftUpdate(Request::Update { base, config, .. })) = jobs.try_recv().ok()
        else {
            panic!("second edit must be submitted after the first edit was acknowledged");
        };
        assert_eq!(base, 8);
        assert!(config.display.flip);
        assert_eq!(config.display.fps, 2);
    }

    #[test]
    fn restart_with_same_revision_cannot_rebase_a_draft() {
        let (tx, jobs) = mpsc::sync_channel(4);
        let (_, read) = mpsc::sync_channel(1);
        let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
        app.apply_status(state("first", 7));
        app.draft.display.flip = true;
        app.mark_draft_edited(Instant::now() - Duration::from_millis(100));
        app.apply_status(state("second", 7));

        app.poll(&egui::Context::default());

        assert!(app.draft.display.flip);
        assert!(app.draft_conflicted());
        assert!(jobs.try_recv().is_err());
    }

    #[cfg(windows)]
    #[test]
    fn autostart_requires_a_confirmed_non_demo_backend() {
        let (tx, _) = mpsc::sync_channel(1);
        let (_, read) = mpsc::sync_channel(1);
        let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
        let mut state = state("first", 7);
        app.apply_status(state.clone());
        assert_eq!(app.autostart_setting(), None);

        state.autostart = Some(false);
        app.apply_status(state.clone());
        assert_eq!(app.autostart_setting(), Some(false));

        let confirmation = AutostartConfirmation {
            target: AutostartTarget {
                instance: "first".into(),
                mock: true,
            },
            enable: true,
        };
        assert!(app.autostart_target_is_current(&confirmation));

        state.instance = "second".into();
        app.apply_status(state.clone());
        assert!(!app.autostart_target_is_current(&confirmation));

        state.instance = "first".into();
        state.mock = false;
        app.apply_status(state.clone());
        assert!(!app.autostart_target_is_current(&confirmation));

        state.mock = true;
        state.autostart_guarded = false;
        app.apply_status(state.clone());
        assert_eq!(app.autostart_setting(), None);
        assert!(!app.autostart_target_is_current(&confirmation));

        state.autostart_guarded = true;
        state.autostart_error = Some("failed".into());
        app.apply_status(state.clone());
        assert_eq!(app.autostart_setting(), None);

        state.autostart_error = None;
        state.autostart_pending = true;
        app.apply_status(state.clone());
        assert_eq!(app.autostart_setting(), None);
        assert!(!app.autostart_target_is_current(&confirmation));

        state.autostart_pending = false;
        state.demo = true;
        app.apply_status(state);
        assert_eq!(app.autostart_setting(), None);
    }

    #[test]
    fn autostart_status_distinguishes_pending_timeout_and_known_failures() {
        assert_eq!(
            autostart_status(true, None),
            ("正在检查或更新登录自启…", false)
        );
        let (pending_timeout, query_allowed) = autostart_status(true, Some("timeout"));
        assert!(pending_timeout.contains("仍在等待"));
        assert!(!query_allowed);
        for (code, hint) in [
            ("disabled", "已被禁用"),
            ("access", "账户权限"),
            ("timeout", "响应超时"),
            ("write_failed", "未能修改"),
            ("changed", "已变化"),
            ("verify_failed", "未能验证"),
            ("foreign", "不属于当前配置"),
            ("unavailable", "暂时无法访问"),
            ("internal-private-text", "尚未确认"),
        ] {
            let (text, query_allowed) = autostart_status(false, Some(code));
            assert!(
                text.contains(hint),
                "{code} should show its actionable hint"
            );
            assert!(!text.contains("internal-private-text"));
            assert!(query_allowed);
        }
    }

    #[test]
    fn stale_recovery_and_daemon_restart_discard_sensor_pages() {
        let (tx, _) = mpsc::sync_channel(1);
        let (_, read) = mpsc::sync_channel(1);
        let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
        let mut initial = state("first", 7);
        app.apply_status(initial.clone());
        app.sensor_page = Some(vk_core::ipc::SensorPage::from_rows(&[], 0));
        app.sensor_refresh = Some(Instant::now());

        initial.sample_stale = true;
        app.apply_status(initial.clone());
        assert!(app.sensor_page.is_none());
        assert!(app.sensor_refresh.is_none());

        // A page from a request pending during the stale period must not survive recovery.
        app.sensor_page = Some(vk_core::ipc::SensorPage::from_rows(&[], 0));
        initial.sample_stale = false;
        app.apply_status(initial.clone());
        assert!(app.sensor_page.is_none());

        app.sensor_page = Some(vk_core::ipc::SensorPage::from_rows(&[], 0));
        initial.instance = "second".into();
        app.apply_status(initial);
        assert!(app.sensor_page.is_none());
    }

    #[test]
    fn gallery_thumbnails_stay_in_bounds_and_reflow_on_narrow_windows() {
        use egui::Shape;
        fn find(s: &Shape, r: &mut Vec<egui::Rect>) {
            match s {
                Shape::Rect(shape) if shape.fill == Color32::from_rgb(18, 24, 37) => {
                    r.push(shape.rect)
                }
                Shape::Vec(children) => children.iter().for_each(|child| find(child, r)),
                _ => {}
            }
        }
        for width in [700.0, 1220.0] {
            let (tx, _) = mpsc::sync_channel(4);
            let (_, rx) = mpsc::sync_channel(4);
            let mut app = App::new(tx, rx, Arc::default(), PathBuf::new(), None);
            app.online = true;
            app.view = View::Themes;
            let ctx = egui::Context::default();
            Paint::from(true, 0).apply(&ctx, true);
            let result = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 780.),
                    )),
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            );
            let mut thumbnails = Vec::new();
            for shape in result.shapes {
                find(&shape.shape, &mut thumbnails);
            }
            assert_eq!(thumbnails.len(), 3 + Preset::reference_themes().len());
            assert!(
                thumbnails
                    .iter()
                    .all(|r| r.left() > 20. && r.right() < width - 5.),
                "{thumbnails:?}"
            );
            assert_eq!(thumbnails[0].top(), thumbnails[1].top());
            assert!(thumbnails[2].top() > thumbnails[0].bottom());
            assert_eq!(thumbnails[2].top(), thumbnails[3].top());
        }
    }
    #[test]
    fn native_views_and_compact_inspector_fit_within_their_viewports() {
        let (tx, _) = mpsc::sync_channel(4);
        let (_, read) = mpsc::sync_channel(4);
        let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
        app.online = true;
        let ctx = egui::Context::default();
        app.texture = Some(ctx.load_texture(
            "mock off-device",
            ColorImage::filled([960, 360], Color32::RED),
            TextureOptions::NEAREST,
        ));
        for width in [467.0, 700.0, 1220.0] {
            for view in View::ALL {
                app.view = view;
                for inspector in [Inspector::Card, Inspector::Background] {
                    app.inspector = inspector;
                    let out = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, 740.),
                            )),
                            ..Default::default()
                        },
                        |ctx| app.draw_workspace(ctx),
                    );
                    assert!(out.shapes.len() > 20);
                    let footer_in_bounds = out.shapes.iter().any(|p| {
                        if let egui::Shape::Rect(rect) = &p.shape {
                            rect.fill == Paint::from(true, 0).card
                                && rect.rect.right() < width * 0.208 + 1.
                                && rect.rect.top() > 550.
                                && rect.rect.bottom() < 717.
                        } else {
                            false
                        }
                    });
                    if width > 950. {
                        assert!(
                            footer_in_bounds,
                            "sidebar footer must stay visible on {view:?} at {width}px"
                        );
                    }
                    let visible = out
                        .shapes
                        .iter()
                        .filter(|p| p.clip_rect.is_finite())
                        .count();
                    assert!(
                        visible > 18,
                        "{view:?} should have visible surface geometry"
                    );
                    assert!(app.draft.validate().is_ok());
                }
            }
        }
    }
    #[test]
    fn column_guides_match_the_preview_gutters_after_flip() {
        let c = Config {
            cards: vec![Card::metric(Metric::Cpu); 3],
            ..Default::default()
        };
        let bounds = tiles(&c);
        let expected = [
            (bounds[0].x + bounds[0].w + bounds[1].x) / 2,
            (bounds[1].x + bounds[1].w + bounds[2].x) / 2,
        ];
        assert_eq!(column_guides(), expected);
        let left = bounds[2].flipped();
        let middle = bounds[1].flipped();
        assert_eq!(WIDTH as u32 - expected[1], (left.x + left.w + middle.x) / 2);
    }
    #[test]
    fn width_buttons_reject_overflow_without_mutating_the_layout() {
        let mut cards = vec![Card::metric(Metric::Cpu); 5];
        for card in &mut cards[1..] {
            card.span = 2;
        }
        assert_eq!(layout(&cards).1, 4);
        assert!(with_span(&cards, 0, 2).is_none());
        assert!(with_span(&cards, 0, 3).is_none());
        assert!(with_span(&cards, 9, 1).is_none());
        assert_eq!(cards[0].span, 1);
        let next = with_span(&cards, 1, 1).unwrap();
        assert_eq!(next[1].span, 1);
    }
    #[test]
    fn reordering_cannot_create_a_fifth_row() {
        let cards: Vec<_> = [2, 1, 2, 1, 2, 1, 2, 1]
            .into_iter()
            .map(|span| Card {
                span,
                ..Card::default()
            })
            .collect();
        assert_eq!(layout(&cards).1, 4);
        assert!(reordered(&cards, 1, 7).is_none());
        assert!(reordered(&cards, 0, 1).is_some());
    }
    #[test]
    fn card_drag_moves_in_both_directions_and_preserves_fields() {
        let original = vec![
            Card::metric(Metric::Cpu),
            Card::metric(Metric::Memory),
            Card {
                span: 2,
                ..Card::metric(Metric::Gpu)
            },
        ];
        let mut cards = original.clone();
        assert!(move_card(
            &mut cards,
            &CardDrag {
                from: 2,
                cards: original.clone()
            },
            0
        ));
        assert_eq!(
            cards,
            vec![
                original[2].clone(),
                original[0].clone(),
                original[1].clone()
            ]
        );
        let drag = CardDrag {
            from: 0,
            cards: cards.clone(),
        };
        assert!(move_card(&mut cards, &drag, 2));
        assert_eq!(cards, original);
    }
    #[test]
    fn dragging_overlapping_cards_moves_the_top_card_with_native_snap() {
        let (tx, _rx) = mpsc::sync_channel(4);
        let (_out, read) = mpsc::sync_channel(4);
        let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
        let mut s = state("placed", 1);
        s.config.display.grid_snap = true;
        let first = CardPlacement {
            x: 100,
            y: 65,
            width: 200,
            height: 108,
        };
        let top = CardPlacement {
            x: 192,
            y: 104,
            width: 200,
            height: 110,
        };
        s.config.cards = vec![Card::metric(Metric::Cpu), Card::metric(Metric::Memory)];
        s.config.cards[0].placement = Some(first);
        s.config.cards[1].placement = Some(top);
        app.apply_status(s);
        let ctx = egui::Context::default();
        let tex = ctx.load_texture(
            "placement-fixture",
            ColorImage::filled([WIDTH, HEIGHT], Color32::GRAY),
            TextureOptions::NEAREST,
        );
        let id = tex.id();
        app.texture = Some(tex);
        let frame = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(780., 560.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| app.preview(ui, Paint::from(true, 0), 450.));
                },
            )
        };
        let initial = frame(&mut app, vec![]);
        let screen = initial
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Mesh(m) if m.texture_id == id => Some(m.calc_bounds()),
                _ => None,
            })
            .expect("canvas image is drawn");
        let scale = screen.width() / WIDTH as f32;
        let p = screen.min + egui::vec2(230., 132.) * scale;
        let q = p + egui::vec2(29., 17.) * scale;
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = frame(
            &mut app,
            vec![egui::Event::PointerMoved(p), button(p, true)],
        );
        let _ = frame(&mut app, vec![egui::Event::PointerMoved(q)]);
        assert_eq!(app.active, 1, "the topmost drawn card takes the drag");
        assert_eq!(
            app.draft.cards[1].placement,
            Some(top),
            "movement is only a ghost before release"
        );
        let _ = frame(&mut app, vec![button(q, false)]);
        assert_eq!(app.draft.cards[0].placement, Some(first));
        assert_eq!(
            app.draft.cards[1].placement,
            Some(CardPlacement {
                x: 224,
                y: 120,
                ..top
            })
        );

        let placement = app.draft.cards[1].placement.unwrap();
        let start = screen.min + egui::vec2(255., 145.) * scale;
        let margin = egui::pos2(screen.left() - 6., start.y);
        let _ = frame(
            &mut app,
            vec![egui::Event::PointerMoved(start), button(start, true)],
        );
        let _ = frame(&mut app, vec![egui::Event::PointerMoved(margin)]);
        let _ = frame(&mut app, vec![button(margin, false)]);
        assert_eq!(
            app.draft.cards[1].placement,
            Some(placement),
            "the margin is not a valid drop target"
        );

        let reverse = PlacementDrag {
            view: app.placement_view.unwrap(),
            index: 1,
            cards: app.draft.cards.clone(),
            initial: placement,
            grip: egui::Align2::CENTER_CENTER,
            start: egui::Vec2::ZERO,
            flipped: true,
            snapped: false,
        };
        assert_eq!(
            reverse.target(egui::vec2(20., 15.), 0.5, &[]).placement,
            CardPlacement {
                x: placement.x - 40,
                y: placement.y - 30,
                ..placement
            }
        );
        let border = reverse
            .target(egui::vec2(-5000., -5000.), 1., &[])
            .placement;
        assert_eq!(border.x + border.width, CardPlacement::RIGHT);
        assert_eq!(border.y + border.height, CardPlacement::BOTTOM);
        assert!(border.valid());
    }

    #[test]
    fn grid_setting_never_converts_automatic_or_restored_asymmetric_cards() {
        use vk_core::config::InstrumentShape;

        for restore in [false, true] {
            let (tx, _rx) = mpsc::sync_channel(4);
            let (_out, read) = mpsc::sync_channel(4);
            let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
            let mut state = state("ordinary-reorder", 2);
            state.config.display.grid_snap = true;
            let first = if restore {
                Metric::Network
            } else {
                Metric::Cpu
            };
            let mut card = Card::instrument(
                first,
                if restore {
                    InstrumentShape::Asymmetric
                } else {
                    InstrumentShape::Rectangle
                },
            );
            if restore {
                card.placement = Some(CardPlacement {
                    x: 20,
                    y: 50,
                    width: 200,
                    height: 200,
                });
            }
            state.config.cards = vec![card, Card::metric(Metric::Memory)];
            app.apply_status(state);
            if restore {
                app.draft.cards = restore_automatic_card(&app.draft.cards, 0).unwrap();
            }
            let ctx = egui::Context::default();
            let tex = ctx.load_texture(
                "ordinary-reorder",
                ColorImage::filled([WIDTH, HEIGHT], Color32::GRAY),
                TextureOptions::NEAREST,
            );
            let id = tex.id();
            app.texture = Some(tex);
            let frame = |app: &mut App, events| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(780., 560.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default()
                            .show(ctx, |ui| app.preview(ui, Paint::from(true, 0), 450.));
                    },
                )
            };
            let out = frame(&mut app, vec![]);
            let screen = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Mesh(m) if m.texture_id == id => Some(m.calc_bounds()),
                    _ => None,
                })
                .unwrap();
            let scale = screen.width() / WIDTH as f32;
            let actual = tiles(&app.draft);
            let a = card_tile_rect(screen, actual[0], scale, false).center();
            let b = card_tile_rect(screen, actual[1], scale, false).center();
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let _ = frame(
                &mut app,
                vec![egui::Event::PointerMoved(a), button(a, true)],
            );
            let _ = frame(&mut app, vec![egui::Event::PointerMoved(b)]);
            let _ = frame(&mut app, vec![button(b, false)]);
            assert_eq!(app.draft.cards[0].metric, Metric::Memory);
            assert_eq!(app.draft.cards[1].metric, first);
            assert!(app.draft.cards.iter().all(|c| c.placement.is_none()));
        }
    }

    #[test]
    fn front_layer_uses_last_draw_slot_and_locked_layers_cannot_be_moved_directly() {
        let mut cards = vec![
            Card::metric(Metric::Cpu),
            Card::metric(Metric::Gpu),
            Card::metric(Metric::Memory),
        ];
        assert_eq!(
            reordered(&cards, 0, cards.len() - 1).unwrap().last(),
            cards.first()
        );
        cards[0].locked = true;
        assert!(reordered(&cards, 0, cards.len() - 1).is_none());
        assert!(!move_card(
            &mut cards.clone(),
            &CardDrag {
                from: 0,
                cards: cards.clone()
            },
            2
        ));
    }

    #[test]
    fn card_drag_ignores_same_slot_invalid_index_and_stale_layout() {
        let mut cards = vec![Card::metric(Metric::Cpu), Card::metric(Metric::Memory)];
        let drag = CardDrag {
            from: 0,
            cards: cards.clone(),
        };
        assert!(!move_card(&mut cards, &drag, 0));
        assert!(!move_card(&mut cards, &drag, 9));
        cards[0].span = 2;
        let current = cards.clone();
        assert!(!move_card(&mut cards, &drag, 1));
        assert_eq!(cards, current);
    }
    #[test]
    fn drag_crop_clamps_and_can_reverse() {
        let r = egui::Rect::from_min_max(egui::pos2(20., 10.), egui::pos2(220., 110.));
        assert_eq!(
            crop_from_drag(r, egui::pos2(290., 98.), egui::pos2(70., 0.)),
            Some([2500, 0, 7500, 8800])
        );
        assert!(crop_from_drag(r, egui::pos2(40., 40.), egui::pos2(40., 40.)).is_none());
    }
}
