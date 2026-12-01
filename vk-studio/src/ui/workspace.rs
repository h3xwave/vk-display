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
    ("蓝", [50, 117, 220]),
    ("紫", [172, 82, 222]),
    ("粉", [238, 40, 99]),
    ("橙", [201, 104, 10]),
    ("绿", [28, 145, 72]),
    ("石墨", [109, 109, 121]),
];
impl Paint {
    pub(super) fn from(dark: bool, accent: usize) -> Self {
        let c = Color32::from_rgb;
        let [r, g, b] = ACCENTS[accent.min(5)].1;
        if dark {
            Self {
                canvas: c(17, 22, 29),
                sidebar: c(28, 34, 43),
                inspector: c(24, 29, 36),
                card: c(34, 41, 51),
                ink: c(232, 237, 244),
                control: c(41, 49, 61),
                hover: c(51, 62, 77),
                muted: c(132, 146, 165),
                strong: c(67, 80, 100),
                line: c(48, 57, 70),
                secondary: c(174, 185, 201),
                success: c(66, 201, 154),
                warning: c(240, 178, 78),
                error: c(255, 104, 120),
                blue: c(r, g, b),
            }
        } else {
            Self {
                canvas: c(233, 237, 242),
                sidebar: c(240, 243, 247),
                inspector: c(249, 250, 252),
                card: Color32::WHITE,
                ink: c(32, 38, 46),
                control: c(233, 237, 242),
                hover: c(224, 229, 237),
                muted: c(104, 116, 131),
                strong: c(203, 211, 223),
                line: c(223, 228, 235),
                secondary: c(85, 95, 110),
                success: c(39, 141, 104),
                warning: c(190, 121, 12),
                error: c(214, 61, 72),
                blue: c(r, g, b),
            }
        }
    }
    pub(super) fn tint(self, base: Color32) -> Color32 {
        let a = base.to_array();
        let b = self.blue.to_array();
        let channel = |i: usize| ((u16::from(a[i]) * 88 + u16::from(b[i]) * 12) / 100) as u8;
        Color32::from_rgb(channel(0), channel(1), channel(2))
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
            (Body, FontId::proportional(12.)),
            (Button, FontId::proportional(12.)),
            (Heading, FontId::proportional(17.)),
            (Small, FontId::proportional(11.5)),
            (Monospace, FontId::monospace(12.)),
        ] {
            style.text_styles.insert(key, font);
        }
        style.spacing.item_spacing = Vec2::new(7., 7.);
        style.spacing.button_padding = Vec2::new(9., 4.);
        style.spacing.interact_size.y = 28.;
        style.spacing.slider_width = 102.;
        style.visuals.widgets.noninteractive.fg_stroke.color = self.ink;
        style.visuals.panel_fill = self.canvas;
        style.visuals.window_fill = self.inspector;
        style.visuals.extreme_bg_color = self.canvas;
        style.visuals.faint_bg_color = self.tint(self.inspector);
        style.visuals.selection.bg_fill = self.tint(self.control);
        style.visuals.selection.stroke = Stroke::new(1.0_f32, self.blue);
        let widgets = &mut style.visuals.widgets;
        for (w, fill, border) in [
            (&mut widgets.inactive, self.control, self.line),
            (&mut widgets.hovered, self.hover, self.strong),
            (&mut widgets.active, self.tint(self.hover), self.blue),
            (&mut widgets.open, self.card, self.strong),
        ] {
            w.corner_radius = CornerRadius::same(6);
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0_f32, border);
            w.fg_stroke.color = self.ink;
            w.expansion = 0.;
        }
        ctx.set_style(style);
    }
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
    if selected {
        egui::Button::new(text.color(paint.ink))
            .fill(paint.tint(paint.card))
            .stroke(Stroke::new(1.0_f32, paint.strong))
            .corner_radius(6)
    } else {
        egui::Button::new(text).frame(false)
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
    flip: bool,
    presets: Vec<Preset>,
}
impl Visual {
    pub(super) fn of(c: &Config) -> Self {
        Self {
            cards: c.cards.clone(),
            background: c.background.clone(),
            flip: c.display.flip,
            presets: c.presets.clone(),
        }
    }
    fn restore(self, c: &mut Config) {
        c.cards = self.cards;
        c.background = self.background;
        c.display.flip = self.flip;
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
            p.circle_stroke(c, 6.5, stroke);
            p.line_segment([c + egui::vec2(-2., 1.), c + egui::vec2(0., 3.)], stroke);
            p.line_segment([c + egui::vec2(0., 3.), c + egui::vec2(3., -2.)], stroke);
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
            true,
            selected,
            view.title(),
        )
    });
    let p = ui.painter_at(r);
    if selected || resp.hovered() {
        p.rect_filled(
            r,
            6.,
            if selected {
                paint.tint(paint.sidebar)
            } else {
                paint.control
            },
        );
    }
    if selected {
        p.rect_filled(
            egui::Rect::from_center_size(
                egui::pos2(r.left() + 1.5, r.center().y),
                egui::vec2(3., 18.),
            ),
            2.,
            paint.blue,
        );
    }
    if resp.has_focus() {
        p.rect_stroke(
            r,
            6.,
            Stroke::new(1.0_f32, paint.blue),
            egui::StrokeKind::Inside,
        );
    }
    icon(
        &p,
        egui::pos2(r.left() + 19., r.center().y),
        view,
        if selected {
            paint.blue
        } else {
            paint.secondary
        },
    );
    p.text(
        egui::pos2(r.left() + 34., r.center().y),
        egui::Align2::LEFT_CENTER,
        view.title(),
        FontId::proportional(13.),
        paint.ink,
    );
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
            p.circle_filled(egui::pos2(x, y), 0.65, paint.strong);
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
