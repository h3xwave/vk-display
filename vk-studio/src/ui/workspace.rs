use eframe::egui::{self, Color32, CornerRadius, FontId, RichText, Stroke, Vec2};
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use vk_core::config::{Background, Card, Config, Preset};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(super) enum View {
    #[default]
    Canvas,
    Themes,
    Device,
}
impl View {
    pub(super) const ALL: [Self; 3] = [Self::Canvas, Self::Themes, Self::Device];
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Canvas => "画布",
            Self::Themes => "主题库",
            Self::Device => "设备与自检",
        }
    }
    pub(super) fn subtitle(self) -> &'static str {
        match self {
            Self::Canvas => "配置副屏布局与视觉样式",
            Self::Themes => "保存、筛选与应用副屏视觉预设",
            Self::Device => "查看真实状态、传感器来源与设备保护",
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) enum Zoom {
    #[default]
    Fit,
    Half,
    ThreeQuarters,
    Native,
}
impl Zoom {
    pub(super) const ALL: [Self; 4] = [Self::Fit, Self::Half, Self::ThreeQuarters, Self::Native];
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Fit => "适应窗口",
            Self::Half => "50%",
            Self::ThreeQuarters => "75%",
            Self::Native => "100% / 1:1",
        }
    }
    pub(super) fn scale(self, available: f32, pixels_per_point: f32) -> f32 {
        match self {
            Self::Fit => (available / 960.).min(1. / pixels_per_point),
            Self::Half => 0.5 / pixels_per_point,
            Self::ThreeQuarters => 0.75 / pixels_per_point,
            Self::Native => 1. / pixels_per_point,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Appearance {
    System,
    Light,
    #[default]
    Dark,
}
#[derive(Clone, Copy)]
pub(super) struct Paint {
    pub(super) canvas: Color32,
    pub(super) sidebar: Color32,
    pub(super) inspector: Color32,
    pub(super) card: Color32,
    pub(super) ink: Color32,
    pub(super) control: Color32,
    pub(super) hover: Color32,
    pub(super) muted: Color32,
    pub(super) strong: Color32,
    pub(super) line: Color32,
    pub(super) secondary: Color32,
    pub(super) success: Color32,
    pub(super) warning: Color32,
    pub(super) error: Color32,
    pub(super) blue: Color32,
}
pub(super) const ACCENTS: [(&str, [u8; 3]); 6] = [
    ("蓝", [55, 154, 235]),
    ("紫", [172, 82, 222]),
    ("粉", [238, 40, 99]),
    ("橙", [201, 104, 10]),
    ("绿", [28, 145, 72]),
    ("石墨", [109, 109, 121]),
];
impl Paint {
    pub(super) fn from(dark: bool, accent: usize) -> Self {
        let c = Color32::from_rgb;
        let accent = c_from_accent(dark, accent);
        if dark {
            Self {
                canvas: c(18, 24, 29),
                sidebar: c(35, 39, 44),
                inspector: c(27, 33, 38),
                card: c(34, 44, 52),
                ink: c(244, 248, 250),
                control: c(46, 55, 61),
                hover: c(56, 67, 74),
                muted: c(177, 185, 190),
                strong: c(93, 108, 117),
                line: c(63, 74, 81),
                secondary: c(201, 210, 215),
                success: c(104, 221, 169),
                warning: c(247, 199, 108),
                error: c(255, 132, 144),
                blue: accent,
            }
        } else {
            Self {
                canvas: c(238, 243, 247),
                sidebar: c(229, 236, 243),
                inspector: c(245, 248, 251),
                card: Color32::WHITE,
                ink: c(35, 35, 41),
                control: c(232, 236, 241),
                hover: c(222, 229, 236),
                muted: c(79, 87, 95),
                strong: c(173, 173, 186),
                line: c(219, 219, 227),
                secondary: c(73, 73, 86),
                success: c(21, 111, 75),
                warning: c(133, 83, 9),
                error: c(177, 42, 58),
                blue: accent,
            }
        }
    }
    pub(super) fn tint(self, base: Color32) -> Color32 {
        mix(base, self.blue, 16)
    }
    pub(super) fn panel(self, fill: Color32, padding: i8) -> egui::Frame {
        egui::Frame::new()
            .fill(fill)
            .inner_margin(egui::Margin::same(padding))
    }
    pub(super) fn group(self, padding: i8) -> egui::Frame {
        self.panel(self.card, padding)
            .corner_radius(12)
            .stroke(Stroke::new(1.0_f32, self.line))
    }
    pub(super) fn apply(self, ctx: &egui::Context, dark: bool) {
        ctx.set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let mut style = if dark {
            egui::Style::default()
        } else {
            egui::Style {
                visuals: egui::Visuals::light(),
                ..Default::default()
            }
        };
        use egui::TextStyle::{Body, Button, Heading, Monospace, Small};
        for (key, font) in [
            (Body, FontId::proportional(14.)),
            (Button, FontId::proportional(14.)),
            (Heading, FontId::proportional(17.)),
            (Small, FontId::proportional(13.)),
            (Monospace, FontId::monospace(13.)),
        ] {
            style.text_styles.insert(key, font);
        }
        style.spacing.item_spacing = Vec2::new(8., 8.);
        style.spacing.button_padding = Vec2::new(10., 4.);
        style.spacing.interact_size.y = 28.;
        style.spacing.slider_width = 102.;
        style.visuals.widgets.noninteractive.fg_stroke.color = self.ink;
        style.visuals.panel_fill = self.canvas;
        style.visuals.window_fill = self.inspector;
        style.visuals.extreme_bg_color = self.canvas;
        style.visuals.faint_bg_color = self.inspector;
        style.visuals.selection.bg_fill = self.tint(self.control);
        // Selection foreground is used by text and sliders; use readable ink over the tint.
        style.visuals.selection.stroke = Stroke::new(1.0_f32, self.ink);
        style.visuals.hyperlink_color = self.blue;
        style.visuals.warn_fg_color = self.warning;
        style.visuals.error_fg_color = self.error;
        style.visuals.window_corner_radius = CornerRadius::same(12);
        style.visuals.menu_corner_radius = CornerRadius::same(10);
        style.visuals.window_stroke = Stroke::new(1.0_f32, self.line);
        style.visuals.popup_shadow = egui::epaint::Shadow {
            offset: [0, 5],
            blur: 14,
            spread: 0,
            color: Color32::from_black_alpha(if dark { 112 } else { 38 }),
        };
        let widgets = &mut style.visuals.widgets;
        for (w, fill, border) in [
            (&mut widgets.inactive, self.control, self.line),
            (&mut widgets.hovered, self.hover, self.strong),
            (&mut widgets.active, self.tint(self.hover), self.blue),
            (&mut widgets.open, self.card, self.strong),
        ] {
            w.corner_radius = CornerRadius::same(7);
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0_f32, border);
            w.fg_stroke.color = self.ink;
            w.expansion = 0.;
        }
        ctx.set_style(style);
    }
}
// Keep the accent picker’s identity while giving focus indicators enough contrast on each theme.
fn c_from_accent(dark: bool, index: usize) -> Color32 {
    let [r, g, b] = ACCENTS[index.min(ACCENTS.len() - 1)].1;
    let accent = Color32::from_rgb(r, g, b);
    if dark {
        mix(accent, Color32::WHITE, 28)
    } else {
        mix(accent, Color32::BLACK, 27)
    }
}

fn mix(base: Color32, color: Color32, percent: u16) -> Color32 {
    let a = base.to_array();
    let b = color.to_array();
    let channel =
        |i: usize| ((u16::from(a[i]) * (100 - percent) + u16::from(b[i]) * percent) / 100) as u8;
    Color32::from_rgb(channel(0), channel(1), channel(2))
}

// A short solid mark conveys selection independently of both the fill and the full focus ring.
pub(super) fn selection_mark(painter: &egui::Painter, rect: egui::Rect, paint: Paint) {
    let mark = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 6., rect.center().y),
        egui::vec2(3., 13.),
    );
    painter.rect_filled(mark, 1, paint.blue);
}

pub(super) fn focus_ring(ui: &egui::Ui, response: &egui::Response, paint: Paint, radius: u8) {
    if response.has_focus() && response.enabled() {
        ui.painter().rect_stroke(
            response.rect,
            radius,
            Stroke::new(2.0_f32, paint.ink),
            egui::StrokeKind::Inside,
        );
    }
}

/// A clipped, opaque gradient reproduces the prototype's warm center and cool edges.
/// It does not request a transparent or blurred OS window.
pub(super) fn rail_surface(ui: &egui::Ui, paint: Paint) {
    if !ui.visuals().dark_mode {
        return;
    }
    let rail = ui.max_rect().expand(12.).intersect(ui.clip_rect());
    if !rail.is_positive() {
        return;
    }
    let mut mesh = egui::Mesh::default();
    for (offset, color) in [
        (0., paint.sidebar),
        (0.51, Color32::from_rgb(53, 47, 44)),
        (1., Color32::from_rgb(33, 45, 53)),
    ] {
        let y = rail.top() + offset * rail.height();
        mesh.colored_vertex(egui::pos2(rail.left(), y), color);
        mesh.colored_vertex(egui::pos2(rail.right(), y), color);
    }
    for top in [0, 2] {
        mesh.add_triangle(top, top + 1, top + 3);
        mesh.add_triangle(top, top + 3, top + 2);
    }
    ui.painter().add(egui::Shape::mesh(mesh));
}

pub(super) fn eyebrow(text: &str, paint: Paint) -> RichText {
    RichText::new(text).size(11.).color(paint.muted)
}
pub(super) fn active(
    text: impl Into<String>,
    selected: bool,
    paint: Paint,
) -> egui::Button<'static> {
    let text = RichText::new(text.into()).strong();
    let button = egui::Button::new(text)
        .frame_when_inactive(selected)
        .corner_radius(7);
    if selected {
        button
            .fill(paint.tint(paint.card))
            .stroke(Stroke::new(1.0_f32, paint.blue))
    } else {
        button
    }
}
pub(super) fn dot(ui: &mut egui::Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(9., 10.), egui::Sense::hover());
    ui.painter().circle_filled(r.center(), 3.5, color);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Visual {
    cards: Vec<Card>,
    background: Background,
    theme_font: Option<vk_core::theme_package::ThemeFont>,
    flip: bool,
    grid_snap: bool,
    presets: Vec<Preset>,
}
impl Visual {
    pub(super) fn of(c: &Config) -> Self {
        Self {
            cards: c.cards.clone(),
            background: c.background.clone(),
            theme_font: c.theme_font,
            flip: c.display.flip,
            grid_snap: c.display.grid_snap,
            presets: c.presets.clone(),
        }
    }
    fn restore(self, c: &mut Config) {
        c.cards = self.cards;
        c.background = self.background;
        c.theme_font = self.theme_font;
        c.display.flip = self.flip;
        c.display.grid_snap = self.grid_snap;
        c.presets = self.presets;
    }
}
#[derive(Default)]
pub(super) struct History {
    undo: VecDeque<Visual>,
    redo: VecDeque<Visual>,
    continuous: Option<Instant>,
}
impl History {
    pub(super) fn available(&self, redo: bool) -> bool {
        !if redo { &self.redo } else { &self.undo }.is_empty()
    }
    pub(super) fn record(&mut self, before: Visual, after: &Config, drag: bool, now: Instant) {
        if before == Visual::of(after) {
            return;
        }
        if !drag
            || self
                .continuous
                .is_none_or(|t| now.duration_since(t) > Duration::from_millis(400))
        {
            Self::push(&mut self.undo, before);
        }
        self.continuous = drag.then_some(now);
        self.redo.clear();
    }
    pub(super) fn end_gesture(&mut self) {
        self.continuous = None;
    }
    fn push(stack: &mut VecDeque<Visual>, value: Visual) {
        if stack.len() == 24 {
            stack.pop_front();
        }
        stack.push_back(value);
    }
    pub(super) fn step(&mut self, config: &mut Config, redo: bool) -> bool {
        let (from, to) = if redo {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        let Some(next) = from.pop_back() else {
            return false;
        };
        Self::push(to, Visual::of(config));
        next.restore(config);
        self.continuous = None;
        true
    }
}

pub(super) fn icon(p: &egui::Painter, c: egui::Pos2, kind: View, color: Color32) {
    let stroke = Stroke::new(1.35_f32, color);
    let box_at = |x: f32, y: f32, w: f32, h: f32| {
        egui::Rect::from_min_size(c + egui::vec2(x, y), egui::vec2(w, h))
    };
    match kind {
        View::Canvas => {
            p.rect_stroke(
                box_at(-7., -5., 14., 9.),
                1.5,
                stroke,
                egui::StrokeKind::Inside,
            );
            p.line_segment([c + egui::vec2(-3., 7.), c + egui::vec2(3., 7.)], stroke);
        }
        View::Themes => {
            for (x, y) in [(-7., -7.), (1., -7.), (-7., 1.), (1., 1.)] {
                p.rect_stroke(box_at(x, y, 6., 6.), 1., stroke, egui::StrokeKind::Inside);
            }
        }
        View::Device => {
            let point = |x, y| c + egui::vec2(x, y);
            p.add(egui::Shape::closed_line(
                vec![
                    point(0., -7.),
                    point(6., -4.),
                    point(5., 3.),
                    point(0., 7.),
                    point(-5., 3.),
                    point(-6., -4.),
                ],
                stroke,
            ));
            p.add(egui::Shape::line(
                vec![point(-2.5, 0.), point(-0.5, 2.), point(3., -2.)],
                stroke,
            ));
        }
    }
}
pub(super) fn nav(
    ui: &mut egui::Ui,
    view: View,
    selected: bool,
    width: f32,
    paint: Paint,
) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(width.max(1.), 39.), egui::Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            view.title(),
        )
    });
    let p = ui.painter_at(r);
    if selected {
        // One translucent inset and a fine highlight, rather than a real window blur.
        p.rect_filled(r, 8, paint.tint(paint.control));
        p.rect_stroke(
            r,
            8,
            Stroke::new(1.0_f32, paint.blue),
            egui::StrokeKind::Inside,
        );
        selection_mark(&p, r, paint);
    } else if resp.hovered() {
        p.rect_filled(r, 8, paint.control);
    }
    icon(
        &p,
        egui::pos2(r.left() + 19., r.center().y),
        view,
        paint.blue,
    );
    p.text(
        egui::pos2(r.left() + 37., r.center().y),
        egui::Align2::LEFT_CENTER,
        view.title(),
        FontId::proportional(14.),
        paint.ink,
    );
    focus_ring(ui, &resp, paint, 8);
    resp
}
pub(super) fn workbench(p: &egui::Painter, r: egui::Rect, paint: Paint) {
    p.rect_filled(r, 0., paint.canvas);
    let clip = r.intersect(p.clip_rect());
    if !clip.is_positive() {
        return;
    }
    let step = 18.;
    let x0 = r.left() + ((clip.left() - r.left()) / step).floor() * step + step / 2.;
    let y0 = r.top() + ((clip.top() - r.top()) / step).floor() * step + step / 2.;
    let mut y = y0;
    while y < clip.bottom() {
        let mut x = x0;
        while x < clip.right() {
            p.circle_filled(egui::pos2(x, y), 0.6, paint.line);
            x += step;
        }
        y += step;
    }
}
pub(super) fn bezel(p: &egui::Painter, screen: egui::Rect, scale: f32) {
    let r = screen.expand(14. * scale);
    let corner = (22. * scale).clamp(3., 22.);
    p.rect_filled(
        r.translate(egui::vec2(0., 5. * scale)),
        corner,
        Color32::from_black_alpha(125),
    );
    p.rect_filled(r, corner, Color32::from_rgb(43, 49, 58));
    p.rect_filled(
        r.shrink(2.),
        (corner - 2.).max(1.),
        Color32::from_rgb(32, 37, 45),
    );
    p.rect_stroke(
        r,
        corner,
        Stroke::new(1.0_f32, Color32::from_rgb(81, 91, 105)),
        egui::StrokeKind::Inside,
    );
    p.rect_filled(
        screen.expand(2.),
        (10. * scale).max(1.),
        Color32::from_rgb(2, 5, 10),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use vk_core::config::SensorSource;

    fn contrast(a: Color32, b: Color32) -> f64 {
        fn luminance(c: Color32) -> f64 {
            let linear = |n: u8| {
                let s = f64::from(n) / 255.;
                if s <= 0.04045 {
                    s / 12.92
                } else {
                    ((s + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(c.r()) + 0.7152 * linear(c.g()) + 0.0722 * linear(c.b())
        }
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn graphite_themes_keep_text_and_focus_distinguishable_for_all_accents() {
        for dark in [false, true] {
            for accent in 0..ACCENTS.len() {
                let p = Paint::from(dark, accent);
                for bg in [
                    p.card,
                    p.control,
                    p.hover,
                    p.tint(p.card),
                    p.tint(p.control),
                ] {
                    for text in [p.ink, p.secondary, p.muted] {
                        assert!(
                            contrast(text, bg) >= 4.5,
                            "dark={dark} accent={accent} {text:?} {bg:?}"
                        );
                    }
                    assert!(
                        contrast(p.blue, bg) >= 3.,
                        "dark={dark} accent={accent} {bg:?}"
                    );
                }
                let thumb = if dark { p.canvas } else { Color32::WHITE };
                assert!(contrast(p.blue, thumb) >= 3., "dark={dark} accent={accent}");
            }
        }
    }

    #[test]
    fn prototype_nav_keeps_a_visible_focus_outline_and_keyboard_selection() {
        for (dark, width) in [(true, 238.), (false, 136.)] {
            let ctx = egui::Context::default();
            let paint = Paint::from(dark, 0);
            paint.apply(&ctx, dark);
            let mut id = None;
            let mut activated = false;
            let mut rect = egui::Rect::NOTHING;
            for focused in [false, true] {
                if let Some(id) = id
                    && focused
                {
                    ctx.memory_mut(|mem| mem.request_focus(id));
                }
                let events = if focused {
                    vec![egui::Event::Key {
                        key: egui::Key::Enter,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }]
                } else {
                    vec![]
                };
                let out = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width + 20., 80.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |u| {
                            let response = nav(u, View::Device, true, width, paint);
                            assert!(u.clip_rect().contains_rect(response.rect));
                            id = Some(response.id);
                            rect = response.rect;
                            activated |= response.clicked();
                        });
                    },
                );
                assert_eq!(
                    out.shapes.iter().any(|s| {
                        matches!(&s.shape, egui::Shape::Rect(r)
                            if r.rect == rect && r.stroke.width == 2. && r.stroke.color == paint.ink)
                    }),
                    focused,
                );
            }
            assert!(activated);
        }
    }

    #[test]
    fn zoom_preserves_canvas_pixels_across_scaling() {
        assert_eq!(Zoom::Native.scale(500., 2.), 0.5);
        assert_eq!(Zoom::Half.scale(500., 2.), 0.25);
        assert_eq!(Zoom::Fit.scale(480., 1.), 0.5);
        assert_eq!(Zoom::Fit.scale(2000., 1.25), 0.8);
    }
    #[test]
    fn history_restores_only_visual_state_and_coalesces_drag() {
        let mut c = Config::default();
        let mut h = History::default();
        let old = c.background.dim;
        let now = Instant::now();
        for n in (old + 1)..=(old + 4) {
            let before = Visual::of(&c);
            c.background.dim = n;
            h.record(before, &c, true, now);
        }
        c.sensor.source = SensorSource::Nvml;
        c.display.fps = 5;
        assert!(h.step(&mut c, false));
        assert_eq!(c.background.dim, old);
        assert_eq!(c.sensor.source, SensorSource::Nvml);
        assert_eq!(c.display.fps, 5);
        assert!(!h.step(&mut c, false));
        assert!(h.step(&mut c, true));
        assert_eq!(c.background.dim, old + 4);
        let before = Visual::of(&c);
        c.display.flip = true;
        h.record(before, &c, false, now);
        assert!(h.step(&mut c, false));
        let before = Visual::of(&c);
        c.display.flip = true;
        h.record(before, &c, false, now);
        assert!(!h.available(true));
    }
}
