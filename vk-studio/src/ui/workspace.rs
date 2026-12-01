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
    pub(super) line: Color32,
    pub(super) secondary: Color32,
    pub(super) success: Color32,
    pub(super) warning: Color32,
    pub(super) error: Color32,
    pub(super) blue: Color32,
}
pub(super) const ACCENTS: [(&str, [u8; 3]); 6] = [
    ("蓝", [0, 122, 255]),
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
                canvas: c(20, 20, 23),
                sidebar: c(33, 33, 37),
                inspector: c(27, 27, 31),
                card: c(41, 41, 47),
                line: c(58, 58, 65),
                secondary: c(173, 173, 186),
                success: c(90, 224, 139),
                warning: c(255, 183, 82),
                error: c(255, 128, 121),
                blue: c(r, g, b),
            }
        } else {
            Self {
                canvas: c(244, 244, 248),
                sidebar: c(234, 235, 241),
                inspector: c(250, 250, 252),
                card: Color32::WHITE,
                line: c(210, 211, 221),
                secondary: c(78, 79, 92),
                success: c(17, 121, 61),
                warning: c(151, 85, 12),
                error: c(173, 36, 36),
                blue: c(r, g, b),
            }
        }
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
            (Button, FontId::proportional(13.)),
            (Heading, FontId::proportional(22.)),
            (Small, FontId::proportional(11.5)),
            (Monospace, FontId::monospace(12.)),
        ] {
            style.text_styles.insert(key, font);
        }
        style.spacing.item_spacing = Vec2::new(8., 9.);
        style.spacing.button_padding = Vec2::new(9., 5.);
        style.spacing.interact_size.y = 26.;
        style.spacing.slider_width = 102.;
        let ink = if dark {
            Color32::from_rgb(237, 238, 245)
        } else {
            Color32::from_rgb(31, 32, 40)
        };
        style.visuals.widgets.noninteractive.fg_stroke.color = ink;
        style.visuals.widgets.inactive.fg_stroke.color = ink;
        style.visuals.widgets.hovered.fg_stroke.color = ink;
        style.visuals.panel_fill = self.canvas;
        style.visuals.window_fill = self.inspector;
        style.visuals.selection.bg_fill = self.blue;
        style.visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
        for w in [
            &mut style.visuals.widgets.inactive,
            &mut style.visuals.widgets.hovered,
            &mut style.visuals.widgets.active,
            &mut style.visuals.widgets.open,
        ] {
            w.corner_radius = CornerRadius::same(8);
        }
        ctx.set_style(style);
    }
}
pub(super) fn eyebrow(text: &str, paint: Paint) -> RichText {
    RichText::new(text)
        .size(11.5)
        .strong()
        .color(paint.secondary)
}
pub(super) fn active(
    text: impl Into<String>,
    selected: bool,
    paint: Paint,
) -> egui::Button<'static> {
    let text = RichText::new(text.into()).strong();
    if selected {
        egui::Button::new(text.color(Color32::WHITE))
            .fill(paint.blue)
            .corner_radius(8)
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
