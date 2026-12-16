use super::{Paint, Zoom};
use eframe::egui::{self, Align2, Color32, FontId, Painter, Rect, Stroke, Vec2, pos2, vec2};
use vk_core::{HEIGHT, WIDTH, config::Metric};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Editor,
    Clean,
    Monitor,
}

pub(super) struct Geometry {
    pub(super) area: Vec2,
    pub(super) scale: f32,
    pub(super) reduced: bool,
    vertical_offset: f32,
}

impl Geometry {
    pub(super) fn new(
        width: f32,
        height: f32,
        zoom: Zoom,
        pixels_per_point: f32,
        mode: Mode,
    ) -> Self {
        let reduced = mode != Mode::Monitor && height < 230.;
        let minimum = if reduced {
            93.
        } else if mode == Mode::Monitor {
            254.
        } else {
            245.
        };
        let height = height.clamp(minimum, 1400.);
        let margin = if mode == Mode::Editor { 23. } else { 22. };
        let chrome = if reduced {
            35.
        } else if mode == Mode::Monitor {
            80.
        } else {
            44.
        };
        let scale = zoom.scale((width - margin * 2. - 28.).max(1.), pixels_per_point);
        let scale = if zoom == Zoom::Fit {
            scale.min((height - chrome) / 388.)
        } else {
            scale
        };
        let bezel = vec2(WIDTH as f32 + 28., HEIGHT as f32 + 28.) * scale;
        let extra_height = if mode == Mode::Monitor {
            2. * margin + 25.
        } else {
            chrome
        };
        Self {
            area: vec2(
                width.max(bezel.x + 2. * margin),
                height.max(bezel.y + extra_height),
            ),
            scale,
            reduced,
            vertical_offset: if reduced {
                3.
            } else if mode == Mode::Monitor {
                11.
            } else {
                7.
            },
        }
    }

    pub(super) fn screen(&self, area: Rect) -> Rect {
        Rect::from_center_size(
            area.center() + vec2(0., self.vertical_offset),
            vec2(WIDTH as f32, HEIGHT as f32) * self.scale,
        )
    }
}

pub(super) fn workbench(p: &Painter, bounds: Rect, paint: Paint, dark: bool) {
    let background = if dark {
        Color32::from_rgb(17, 23, 28)
    } else {
        paint.canvas
    };
    p.rect_filled(bounds, 0., background);
    let clip = bounds.intersect(p.clip_rect());
    if !clip.is_positive() {
        return;
    }
    // Pixel-sized square grid, kept aligned to the scrollable canvas origin.
    let step = 14.;
    let minor = background.lerp_to_gamma(paint.line, 0.24);
    let major = background.lerp_to_gamma(paint.line, 0.42);
    for vertical in [false, true] {
        let (start, end, origin) = if vertical {
            (clip.left(), clip.right(), bounds.left())
        } else {
            (clip.top(), clip.bottom(), bounds.top())
        };
        let mut index = ((start - origin) / step).ceil() as i32;
        let mut at = origin + index as f32 * step;
        while at <= end {
            let stroke = Stroke::new(1.0_f32, if index % 4 == 0 { major } else { minor });
            if vertical {
                p.vline(at, clip.y_range(), stroke);
            } else {
                p.hline(clip.x_range(), at, stroke);
            }
            index += 1;
            at += step;
        }
    }
}

pub(super) fn prototype_bezel(p: &Painter, screen: Rect, scale: f32) {
    let edge = screen.expand(13. * scale);
    let radius = (23. * scale).clamp(2., 22.);
    let near = Color32::from_rgb(31, 43, 52);
    p.rect_filled(
        edge.translate(vec2(0., 4. * scale)),
        radius,
        Color32::from_black_alpha(132),
    );
    p.rect_filled(edge, radius, near);
    p.rect_stroke(
        edge,
        radius,
        Stroke::new(1.4_f32, Color32::from_rgb(87, 104, 117)),
        egui::StrokeKind::Inside,
    );
    p.rect_stroke(
        edge.shrink(3. * scale),
        (radius - 2.).max(1.),
        Stroke::new(1.0_f32, Color32::from_rgb(47, 61, 72)),
        egui::StrokeKind::Inside,
    );
    p.rect_filled(
        screen.expand(2.5 * scale),
        (10. * scale).max(1.),
        Color32::from_rgb(7, 12, 18),
    );
}

pub(super) fn monitor_labels(
    painter: &Painter,
    screen: Rect,
    paint: Paint,
    scale: f32,
    pixels_per_point: f32,
) {
    let meta = screen.expand(14. * scale);
    let y = meta.top() - 15.;
    painter.text(
        pos2(meta.left(), y),
        Align2::LEFT_CENTER,
        "VK03M · 6.2 英寸副屏",
        FontId::proportional(11.),
        paint.secondary,
    );
    painter.text(
        pos2(meta.right(), y),
        Align2::RIGHT_CENTER,
        format!("960 × 360 · {:.0}%", scale * pixels_per_point * 100.),
        FontId::monospace(10.),
        paint.secondary,
    );
}

// Small line glyphs accompany normal, keyboard-accessible egui buttons.
pub(super) fn component_icon(painter: &Painter, c: egui::Pos2, metric: Metric, ink: Color32) {
    let s = Stroke::new(1.15_f32, ink);
    let point = |x, y| c + vec2(x, y);
    let line = |x, y, xx, yy| painter.line_segment([point(x, y), point(xx, yy)], s);
    let box_at = |left, top, right, bottom, radius| {
        painter.rect_stroke(
            Rect::from_min_max(point(left, top), point(right, bottom)),
            radius,
            s,
            egui::StrokeKind::Inside,
        )
    };
    match metric {
        Metric::Image => {
            box_at(-7., -5., 7., 5., 1.);
            painter.circle_filled(point(-3., -2.), 1.25, ink);
            line(-5., 3., 0., -1.);
            line(0., -1., 5., 3.);
        }
        Metric::Fan => {
            painter.circle_stroke(c, 6.3, s);
            for i in 0..4 {
                let angle = i as f32 * std::f32::consts::FRAC_PI_2;
                let outer = point(angle.cos() * 3.5, angle.sin() * 3.5);
                painter.circle_filled(outer, 1.4, ink);
                painter.line_segment([c, outer], s);
            }
        }
        Metric::SystemPower => {
            painter.add(egui::Shape::line(
                vec![
                    point(1., -6.),
                    point(-4., 1.),
                    point(0.5, 1.),
                    point(-0.5, 6.),
                    point(4., -1.),
                    point(0.5, -1.),
                ],
                s,
            ));
        }
        Metric::Cpu => {
            box_at(-5., -5., 5., 5., 2.);
            box_at(-2.7, -2.7, 2.7, 2.7, 1.);
            for offset in [-3., 0., 3.] {
                line(offset, -7., offset, -5.);
                line(offset, 5., offset, 7.);
                line(-7., offset, -5., offset);
                line(5., offset, 7., offset);
            }
        }
        Metric::Gpu => {
            box_at(-7., -4.5, 7., 4.5, 1.);
            painter.circle_stroke(point(-3., 0.), 2.2, s);
            painter.circle_stroke(point(3., 0.), 2.2, s);
            line(-6., 6., 3., 6.);
        }
        Metric::Memory => {
            box_at(-7., -4., 7., 4., 1.);
            for offset in [-5., -2.5, 0., 2.5, 5.] {
                line(offset, 4., offset, 6.);
            }
            line(-4., 1., 4., 1.);
        }
        Metric::Spectrum => {
            for (x, height) in [(-6., 3.), (-2., 9.), (2., 6.), (6., 4.)] {
                line(x, 5., x, 5. - height);
            }
        }
        Metric::Text => {
            line(-5., -5., 5., -5.);
            line(0., -5., 0., 5.);
            line(-3., 5., 3., 5.);
        }
        Metric::Disk => {
            box_at(-7., -4., 7., 4., 2.);
            line(-5., 0., 1., 0.);
            painter.circle_filled(point(4., 1.), 1., ink);
        }
        Metric::Network => {
            for scale in [0.58, 1.] {
                painter.add(egui::Shape::line(
                    (-4..=4)
                        .map(|i| {
                            let x = i as f32;
                            point(x * 1.6 * scale, (x * x / 6. - 7.) * scale + 2.)
                        })
                        .collect(),
                    s,
                ));
            }
            painter.circle_filled(point(0., 4.), 1.1, ink);
        }
        Metric::Music => {
            line(0.5, 3., 0.5, -6.);
            line(0.5, -6., 5., -4.);
            painter.circle_filled(point(-1.4, 3.6), 2.2, ink);
        }
        Metric::Clock => {
            painter.circle_stroke(c, 6.3, s);
            line(0., -3.8, 0., 0.);
            line(0., 0., 3., 1.6);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::App;
    use eframe::egui::Pos2;

    #[test]
    fn fit_keeps_the_preview_under_the_title_and_inside_the_rounded_surface() {
        for (width, height) in [(467., 255.), (590., 308.), (738., 492.)] {
            for ppp in [1., 1.3, 2.] {
                let geometry = Geometry::new(width, height, Zoom::Fit, ppp, Mode::Editor);
                let area = Rect::from_min_size(Pos2::ZERO, geometry.area);
                let screen = geometry.screen(area).expand(14. * geometry.scale);
                assert!(screen.top() >= 28., "{width} {height} {ppp}: {screen:?}");
                assert!(screen.bottom() <= area.bottom() - 12.);
                assert!(screen.width() <= width - 45.);
                assert!(geometry.area.x <= width);
            }
        }
    }

    #[test]
    fn toolbar_keeps_the_commands_and_can_add_or_focus_the_same_component() {
        use crate::ui::{Inspector, tests::state};
        use std::{path::PathBuf, sync::mpsc};
        use vk_core::config::Metric;

        fn find(shape: &egui::Shape, text: &str) -> Option<Rect> {
            match shape {
                egui::Shape::Text(s) if s.galley.text().trim() == text => {
                    Some(s.visual_bounding_rect())
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, text)),
                _ => None,
            }
        }

        let (tx, rx) = mpsc::sync_channel(4);
        let (_out, read) = mpsc::sync_channel(4);
        let mut app = App::new(tx, read, Default::default(), PathBuf::new(), None);
        app.apply_status(state("toolbar-fixture", 2));
        let ctx = egui::Context::default();
        let paint = Paint::from(true, 0);
        let frame = |app: &mut App, width, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 280.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        app.canvas_top(ui, paint);
                        app.canvas_dock(ui, paint);
                    });
                },
            )
        };
        let locate = |out: &egui::FullOutput, label: &str| {
            out.shapes
                .iter()
                .find_map(|shape| {
                    let rect = find(&shape.shape, label)?;
                    assert!(shape.clip_rect.contains_rect(rect), "{label} was clipped");
                    Some(rect.center())
                })
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        let down = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let input = frame(&mut app, 430., vec![]);
        let before = app.draft.cards.len();
        let stage = locate(&input, "纯净预览");
        let pos = locate(&input, "音乐控制");
        assert!(stage.y < pos.y);

        let _ = frame(
            &mut app,
            430.,
            vec![egui::Event::PointerMoved(pos), down(pos, true)],
        );
        let _ = frame(&mut app, 430., vec![down(pos, false)]);
        assert_eq!(app.draft.cards.len(), before + 1);
        assert_eq!(app.draft.cards[app.active].metric, Metric::Music);
        assert!(matches!(app.inspector, Inspector::Card));
        assert!(
            rx.try_recv().is_err(),
            "the layout toolbar does not send device commands"
        );

        let input = frame(&mut app, 430., vec![]);
        let pos = locate(&input, "音乐控制");
        let _ = frame(
            &mut app,
            430.,
            vec![egui::Event::PointerMoved(pos), down(pos, true)],
        );
        let _ = frame(&mut app, 430., vec![down(pos, false)]);
        assert_eq!(
            app.draft.cards.len(),
            before + 1,
            "choose rather than duplicate"
        );
    }

    #[test]
    fn title_badge_text_is_readable_in_both_palettes_and_all_accents() {
        use crate::ui::{Appearance, workspace::ACCENTS};
        use std::{path::PathBuf, sync::mpsc};

        fn find(shape: &egui::Shape) -> Option<Color32> {
            match shape {
                egui::Shape::Text(s) if s.galley.text() == "STUDIO 2.0" => {
                    Some(s.override_text_color.unwrap_or_else(|| {
                        let color = s.galley.job.sections[0].format.color;
                        if color == Color32::PLACEHOLDER {
                            s.fallback_color
                        } else {
                            color
                        }
                    }))
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(find),
                _ => None,
            }
        }

        fn luminance(color: Color32) -> f32 {
            let linear = |x| {
                let x = f32::from(x) / 255.;
                if x <= 0.04045 {
                    x / 12.92
                } else {
                    ((x + 0.055) / 1.055).powf(2.4)
                }
            };
            linear(color.r()) * 0.2126 + linear(color.g()) * 0.7152 + linear(color.b()) * 0.0722
        }

        for dark in [false, true] {
            for accent in 0..ACCENTS.len() {
                let (tx, _rx) = mpsc::sync_channel(4);
                let (_out, read) = mpsc::sync_channel(4);
                let mut app = App::new(tx, read, Default::default(), PathBuf::new(), None);
                app.appearance = if dark {
                    Appearance::Dark
                } else {
                    Appearance::Light
                };
                app.accent = accent;
                let paint = Paint::from(dark, accent);
                let background = if dark {
                    Color32::from_rgb(46, 49, 55)
                } else {
                    paint.sidebar
                };
                let ctx = egui::Context::default();
                let frame = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1220., 780.))),
                        ..Default::default()
                    },
                    |ctx| app.draw_workspace(ctx),
                );
                let ink = frame
                    .shapes
                    .iter()
                    .find_map(|s| find(&s.shape))
                    .expect("title badge exists");
                assert_eq!(ink, paint.ink);
                let (a, b) = (luminance(background), luminance(ink));
                assert!(
                    (a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5,
                    "dark={dark}, accent={accent}"
                );
            }
        }
    }

    #[test]
    fn minimum_high_scale_window_keeps_real_frame_and_actions_in_first_view() {
        use crate::ui::{Appearance, CheckLevel, tests::state};
        use std::{path::PathBuf, sync::mpsc};

        fn visible_frame(
            shape: &egui::Shape,
            clip: Rect,
            id: egui::TextureId,
        ) -> Option<(f32, f32)> {
            match shape {
                egui::Shape::Mesh(mesh) if mesh.texture_id == id => {
                    let bounds = mesh.calc_bounds();
                    Some((bounds.intersect(clip).height(), bounds.height()))
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| visible_frame(s, clip, id)),
                _ => None,
            }
        }

        fn contains_label(shape: &egui::Shape, clip: Rect, text: &str) -> bool {
            match shape {
                egui::Shape::Text(s) => {
                    s.galley.text() == text && clip.contains_rect(s.visual_bounding_rect())
                }
                egui::Shape::Vec(shapes) => shapes.iter().any(|s| contains_label(s, clip, text)),
                _ => false,
            }
        }

        let mut last_height = 0.;
        for (width, height, blocked, clean) in [
            (700. / 1.5, 360., false, false),
            (700. / 1.5, 360., true, false),
            (700. / 1.5, 360., false, true),
            (700. / 1.5, 360., true, true),
            (951., 360., false, false),
            (951., 430., false, false),
            (951., 460., false, false),
            (951., 480., false, false),
            (951., 360., true, false),
            (951., 360., false, true),
        ] {
            let (tx, _rx) = mpsc::sync_channel(4);
            let (_out, read) = mpsc::sync_channel(4);
            let mut app = App::new(tx, read, Default::default(), PathBuf::new(), None);
            let mut status = state("short-window", 2);
            if blocked {
                status.doctor.levels.usb = CheckLevel::Blocked;
            }
            app.apply_status(status);
            app.clean = clean;
            app.appearance = Appearance::Dark;
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(1.5);
            let texture = ctx.load_texture(
                "actual screen texture fixture",
                egui::ColorImage::filled([WIDTH, HEIGHT], Color32::RED),
                egui::TextureOptions::NEAREST,
            );
            let texture_id = texture.id();
            app.texture = Some(texture);
            let mut out = egui::FullOutput::default();
            for _ in 0..2 {
                out = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, height))),
                        ..Default::default()
                    },
                    |ctx| app.draw_workspace(ctx),
                );
            }
            let (visible, total) = out
                .shapes
                .iter()
                .find_map(|s| visible_frame(&s.shape, s.clip_rect, texture_id))
                .expect("the editor paints its real preview texture");
            assert!(
                visible >= total * 0.8 && visible >= 45.,
                "blocked={blocked}: {visible} of {total}; clean={clean}"
            );
            for text in ["保存", "纯净预览", "适应窗口"]
                .into_iter()
                .chain(blocked.then_some("查看自检"))
            {
                assert!(
                    out.shapes
                        .iter()
                        .any(|s| contains_label(&s.shape, s.clip_rect, text)),
                    "{text} missing or clipped at the minimum window; blocked={blocked}; clean={clean}"
                );
            }
            if width == 951. && !blocked && !clean {
                assert!(
                    visible >= last_height - 0.5,
                    "taller window lost preview at {height}: {visible} < {last_height}"
                );
                last_height = visible;
            }
            if width == 951. && height == 360. && !blocked && !clean {
                let labels = [
                    "风扇转速",
                    "CPU 处理器",
                    "GPU 显卡",
                    "内存占用",
                    "网络流量",
                    "系统功耗",
                    "时钟",
                    "音乐控制",
                    "圆形表盘",
                    "胶囊卡片",
                    "环形进度",
                    "自定义异形",
                ];
                let mut seen = [false; 12];
                let pointer = egui::pos2(455., 262.);
                for i in 0..28 {
                    let out = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, height))),
                            time: Some(1. + 0.06 * f64::from(i)),
                            events: vec![
                                egui::Event::PointerMoved(pointer),
                                egui::Event::MouseWheel {
                                    unit: egui::MouseWheelUnit::Point,
                                    delta: vec2(0., -40.),
                                    modifiers: egui::Modifiers::NONE,
                                },
                            ],
                            ..Default::default()
                        },
                        |ctx| app.draw_workspace(ctx),
                    );
                    for (i, label) in labels.into_iter().enumerate() {
                        seen[i] |= out
                            .shapes
                            .iter()
                            .any(|s| contains_label(&s.shape, s.clip_rect, label));
                    }
                }
                for (label, visible) in labels.into_iter().zip(seen) {
                    assert!(
                        visible,
                        "{label} not reachable by scrolling beyond the preview"
                    );
                }
            }
        }
    }

    #[test]
    fn native_zoom_still_has_native_pixels_and_scroll_space_in_narrow_view() {
        let geometry = Geometry::new(467., 255., Zoom::Native, 1.25, Mode::Editor);
        let screen = geometry.screen(Rect::from_min_size(Pos2::ZERO, geometry.area));
        assert_eq!(screen.size() * 1.25, vec2(960., 360.));
        assert!(geometry.area.x > 467.);
        assert!(geometry.area.y > 255.);
    }
}
