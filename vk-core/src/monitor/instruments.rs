mod tabular;

use super::{FanReading, Reading, Renderer, Tile, optional, ratio, stats, value};
use crate::config::{Card, DialArc, FanField, FanRole, Instrument, InstrumentShape, Metric};
use std::{
    borrow::Cow,
    collections::VecDeque,
    f32::consts::{FRAC_PI_2, TAU},
};
use tabular::Readout;
use tiny_skia::{FillRule, LineCap, Paint, Path, PathBuilder, Pixmap, Rect, Stroke, Transform};

type Ink = [u8; 4];
type Series = VecDeque<Option<f32>>;

#[derive(PartialEq, Debug)]
struct ViewData {
    number: String,
    detail: String,
    detail_extra: Option<String>,
    unit: Option<&'static str>,
    scale: String,
    progress: Option<f32>,
}

fn fraction(value: Option<u32>, full: u32) -> Option<f32> {
    value.map(|n| (n as f32 / full as f32).clamp(0., 1.))
}

fn data(metric: Metric, meter: &Instrument, r: &Reading) -> ViewData {
    if metric == Metric::Fan {
        let fan = r.selected_fan(meter.fan_id.as_deref());
        let (number, progress, scale) = match meter.fan_field {
            FanField::Rpm => {
                let rpm = fan.and_then(|f| f.rpm);
                let full = rpm.unwrap_or(0).clamp(3000, 100_000).div_ceil(1000) * 1000;
                (
                    optional(rpm, ""),
                    fraction(rpm, full),
                    format!("{full} RPM"),
                )
            }
            FanField::Duty => {
                let duty = fan.and_then(FanReading::duty_percent);
                (
                    optional(duty, ""),
                    fraction(duty.map(u32::from), 100),
                    "100%".into(),
                )
            }
            FanField::Temperature => {
                let temp = fan.and_then(|f| f.temperature_c);
                (
                    optional(temp, ""),
                    fraction(temp.map(|n| u32::try_from(n).unwrap_or_default()), 120),
                    "120 °C".into(),
                )
            }
        };
        let detail = fan.map_or_else(
            || {
                if r.fans.len() > 1 && meter.fan_id.is_none() {
                    "请选择风扇".into()
                } else {
                    "未报告风扇".into()
                }
            },
            |f| match meter.fan_field {
                FanField::Rpm => format!("{} PWM · {}", optional(f.duty_percent(), "%"), f.label),
                FanField::Duty | FanField::Temperature => {
                    format!("{} · {}", optional(f.rpm, " RPM"), f.label)
                }
            },
        );
        return ViewData {
            number,
            detail,
            detail_extra: None,
            unit: Some(match meter.fan_field {
                FanField::Rpm => "RPM",
                FanField::Duty => "%",
                FanField::Temperature => "°C",
            }),
            scale,
            progress,
        };
    }
    if metric == Metric::SystemPower {
        let full = u32::from(r.system_watts.unwrap_or(0))
            .clamp(500, 10_000)
            .div_ceil(100)
            * 100;
        return ViewData {
            number: optional(r.system_watts, ""),
            detail: if r.system_watts.is_some() {
                "电源输入功率"
            } else {
                "未报告电源实测功率"
            }
            .into(),
            detail_extra: None,
            unit: Some("W"),
            scale: format!("{full} W"),
            progress: fraction(r.system_watts.map(u32::from), full),
        };
    }
    let (mut number, mut detail, activity) = value(metric, r);
    let detail_extra = match metric {
        Metric::Cpu => {
            detail = format!(
                "{}  ·  {}",
                optional(r.cpu_cores, " 核"),
                optional(r.cpu_mhz, " MHz")
            );
            Some(stats(r.cpu_temp, r.cpu_watts))
        }
        Metric::Gpu => {
            detail = format!(
                "{}  ·  {}",
                optional(r.gpu_mhz, " MHz"),
                stats(r.gpu_temp, r.gpu_watts)
            );
            None
        }
        Metric::Memory => {
            let used = optional(ratio(r.ram_used, r.ram_total), "%");
            detail = if matches!(meter.shape, InstrumentShape::Dial | InstrumentShape::Ring) {
                number = r
                    .ram_used
                    .map_or_else(|| "--".into(), |n| format!("{:.1}", super::bytes_to_gb(n)));
                format!(
                    "{} · {used}",
                    r.ram_total.map_or_else(
                        || "-- GiB".into(),
                        |n| format!("/ {:.1} GiB", super::bytes_to_gb(n))
                    )
                )
            } else {
                used
            };
            match (&r.memory_kind, r.memory_clock_mhz) {
                (None, None) => None,
                (kind, mhz) => Some(format!(
                    "{}  {}",
                    kind.as_deref().unwrap_or("内存"),
                    optional(mhz, " MHz")
                )),
            }
        }
        _ => None,
    };
    ViewData {
        number,
        detail,
        detail_extra,
        unit: None,
        scale: "100%".into(),
        progress: fraction(activity.map(u32::from), 100),
    }
}

pub(super) fn requests_motion(card: &Card, meter: &Instrument, reading: &Reading) -> bool {
    meter.animate
        && meter.can_animate_center(card.metric)
        && card.progress.unwrap_or(card.accent)[3] != 0
        && reading
            .selected_fan(meter.fan_id.as_deref())
            .and_then(|f| f.rpm)
            .is_some_and(|rpm| rpm > 0)
}

pub(super) fn animates(card: &Card, meter: &Instrument, reading: &Reading, tile: Tile) -> bool {
    requests_motion(card, meter, reading)
        && dial_layout(
            tile,
            detail_rows(card),
            meter.ticks,
            card.fan_role().is_some(),
        )
        .icon_visible(meter)
}

pub(super) fn visible_changed(
    metric: Metric,
    meter: &Instrument,
    a: &Reading,
    b: &Reading,
) -> bool {
    data(metric, meter, a) != data(metric, meter, b)
        || metric == Metric::Gpu && (a.vram_used, a.vram_total) != (b.vram_used, b.vram_total)
}

fn paint(rgba: Ink) -> Paint<'static> {
    let mut p = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    p.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
    p
}
fn fill(frame: &mut Pixmap, path: &Path, rgba: Ink) {
    frame.fill_path(
        path,
        &paint(rgba),
        FillRule::Winding,
        Transform::identity(),
        None,
    );
}
fn stroke(frame: &mut Pixmap, path: &Path, rgba: Ink, width: f32) {
    frame.stroke_path(
        path,
        &paint(rgba),
        &Stroke {
            width,
            line_cap: LineCap::Round,
            ..Stroke::default()
        },
        Transform::identity(),
        None,
    );
}
fn point((x, y): (f32, f32), radius: f32, angle: f32) -> (f32, f32) {
    (x + angle.cos() * radius, y + angle.sin() * radius)
}
fn circle(frame: &mut Pixmap, center: (f32, f32), radius: f32, ink: Ink) {
    if let Some(path) = PathBuilder::from_circle(center.0, center.1, radius) {
        fill(frame, &path, ink);
    }
}
fn line(frame: &mut Pixmap, a: (f32, f32), b: (f32, f32), ink: Ink, width: f32) {
    let mut path = PathBuilder::new();
    path.move_to(a.0, a.1);
    path.line_to(b.0, b.1);
    if let Some(path) = path.finish() {
        stroke(frame, &path, ink, width);
    }
}
fn arc_path(center: (f32, f32), radius: f32, start: f32, sweep: f32) -> Option<Path> {
    if sweep <= 0.001 || radius <= 0. {
        return None;
    }
    let length = ((sweep.abs() / TAU * 64.).ceil() as usize).clamp(3, 64);
    let mut path = PathBuilder::new();
    for i in 0..=length {
        let (x, y) = point(center, radius, start + sweep * i as f32 / length as f32);
        if i == 0 {
            path.move_to(x, y);
        } else {
            path.line_to(x, y);
        }
    }
    path.finish()
}
fn stroke_arc(
    frame: &mut Pixmap,
    center: (f32, f32),
    radius: f32,
    angles: (f32, f32),
    ink: Ink,
    width: f32,
) {
    if let Some(path) = arc_path(center, radius, angles.0, angles.1) {
        stroke(frame, &path, ink, width);
    }
}

fn body(b: Tile, shape: InstrumentShape) -> Option<Path> {
    let (l, t, r, d) = (
        b.x as f32 + 1.,
        b.y as f32 + 1.,
        (b.x + b.w) as f32 - 1.,
        (b.y + b.h) as f32 - 1.,
    );
    let radius: f32 = if shape == InstrumentShape::Capsule {
        40.
    } else {
        13.
    };
    let k = radius.min((r - l) / 2.).min((d - t) / 2.);
    let (notch, shoulder) = if shape == InstrumentShape::Asymmetric {
        (((d - t) * 0.20).min(45.), l + (r - l) * 0.64)
    } else {
        (0., r - k)
    };
    let mut p = PathBuilder::new();
    p.move_to(l + k, t);
    p.line_to(shoulder, t);
    if notch > 0. {
        let width = (r - k - shoulder).min(44.);
        p.cubic_to(
            shoulder + width * 0.45,
            t,
            shoulder + width * 0.55,
            t + notch,
            shoulder + width,
            t + notch,
        );
        p.line_to(r - k, t + notch);
    }
    p.quad_to(r, t + notch, r, t + notch + k);
    p.line_to(r, d - k);
    p.quad_to(r, d, r - k, d);
    p.line_to(l + k, d);
    p.quad_to(l, d, l, d - k);
    p.line_to(l, t + k);
    p.quad_to(l, t, l + k, t);
    p.close();
    p.finish()
}

fn spin_icon(
    frame: &mut Pixmap,
    center: (f32, f32),
    angle: f32,
    radius: f32,
    ink: Ink,
    metric: Metric,
) {
    if metric == Metric::Fan {
        for i in 0..4 {
            let blade = angle + i as f32 * FRAC_PI_2;
            let far = point(center, radius * 0.66, blade);
            line(
                frame,
                point(center, radius * 0.25, blade - 0.7),
                far,
                ink,
                radius * 0.30,
            );
            circle(frame, far, radius * 0.27, ink);
        }
        circle(frame, center, radius * 0.24, ink);
    } else if let Some(path) = arc_path(center, radius * 0.65, -FRAC_PI_2, TAU) {
        stroke(frame, &path, ink, 1.3);
        line(
            frame,
            (center.0 - radius * 0.34, center.1),
            (center.0 + radius * 0.34, center.1),
            ink,
            1.3,
        );
        if metric == Metric::SystemPower {
            line(
                frame,
                (center.0, center.1 - radius * 0.35),
                (center.0, center.1 + radius * 0.35),
                ink,
                1.3,
            );
        }
    }
}

// Reserve real non-overlapping text rows before laying out the circle.
struct DialLayout {
    center: (f32, f32),
    radius: f32,
    title: Option<u32>,
    scale: Option<u32>,
    detail: Option<u32>,
    detail_extra: Option<u32>,
}
impl DialLayout {
    fn icon_visible(&self, meter: &Instrument) -> bool {
        meter.center_icon && self.radius >= 37.
    }
}

fn detail_rows(card: &Card) -> u8 {
    if !card.show_details {
        0
    } else if matches!(card.metric, Metric::Cpu | Metric::Memory) {
        2
    } else {
        1
    }
}

fn dial_layout(b: Tile, detail_rows: u8, show_ticks: bool, role_title: bool) -> DialLayout {
    // Even a minimum-sized paired fan keeps its role distinct from its peer.
    let title = (b.h >= 84 || role_title).then_some(b.y + 4);
    let detail_extra = (detail_rows >= 2 && b.h >= 158).then_some(b.y + b.h - 18);
    let detail = (detail_rows >= 1 && b.h >= 127)
        .then_some(b.y + b.h - if detail_extra.is_some() { 38 } else { 18 });
    let scale_min = if detail_extra.is_some() {
        196
    } else if detail.is_some() {
        176
    } else {
        145
    };
    let scale = (show_ticks && b.h >= scale_min).then_some(
        b.y + b.h
            - if detail_extra.is_some() {
                58
            } else if detail.is_some() {
                38
            } else {
                18
            },
    );
    let top = title.map_or(b.y + 3, |row| row + 20);
    let bottom = scale.or(detail).map_or(b.y + b.h - 3, |row| row - 3);
    DialLayout {
        center: ((b.x + b.w / 2) as f32, (top + bottom) as f32 / 2.),
        radius: (b.w as f32 / 2. - 7.)
            .min((bottom - top) as f32 / 2. - 5.)
            .max(1.),
        title,
        scale,
        detail,
        detail_extra,
    }
}

fn radial_unit(
    metric: Metric,
    unit: Option<&'static str>,
    shows_capacity: bool,
    width: u32,
) -> Option<&'static str> {
    if metric == Metric::Memory && (!shows_capacity || width < 140) {
        Some("GiB")
    } else {
        unit
    }
}

fn rectangular_readout(metric: Metric, info: &ViewData, r: &Reading, width: u32) -> String {
    if metric == Metric::Memory && width < 140 {
        optional(
            r.ram_used
                .map(|bytes| format!("{:.1}", super::bytes_to_gb(bytes))),
            " GiB",
        )
    } else {
        info.unit.map_or_else(
            || info.number.clone(),
            |unit| format!("{} {unit}", info.number),
        )
    }
}

fn beneath_shoulder(b: Tile) -> u32 {
    28.max((((b.h - 2) as f32 * 0.20).min(45.)).ceil() as u32 + 5)
}

fn asymmetric_network_readout(
    renderer: &mut Renderer,
    b: Tile,
    bytes: Option<u64>,
    legacy: &str,
    shoulder: (u32, u32),
) -> ((u32, u32, u32), Readout) {
    let (inset, cap) = shoulder;
    // Respect the shoulder when the full legacy reading fits. If that
    // column is too narrow, put the compact reading in the body instead.
    // Width, not a different card-size cutoff, decides whether units fit.
    let size = if b.h >= 104 { 2 } else { 1 };
    let line =
        Readout::new(renderer, Metric::Network, size, legacy.to_owned()).fit(renderer, cap, false);
    if line.width <= cap as f32 {
        return ((inset, 28, cap), line);
    }
    let pad = 5;
    let full = b.w - 2 * pad;
    let line = Readout::compact_network(renderer, bytes, full);
    ((pad, beneath_shoulder(b), full), line)
}

fn non_radial_number_area(
    b: Tile,
    shape: InstrumentShape,
    metric: Metric,
    cap: u32,
    inset: u32,
) -> (u32, u32, u32) {
    // Main values in narrow cards can use the body below the shoulder. In
    // particular a 96 px capsule needs more than the title's inset for RPM.
    if b.w < 140 && !matches!(metric, Metric::Music | Metric::Clock) {
        let top = if shape == InstrumentShape::Asymmetric {
            beneath_shoulder(b)
        } else {
            28
        };
        let pad = match metric {
            Metric::Network | Metric::Fan => 5,
            _ => 12,
        };
        (pad, top, b.w - 2 * pad)
    } else {
        (inset, 28, cap)
    }
}

fn fit_rectangular_readout(
    renderer: &mut Renderer,
    card: &Card,
    info: &ViewData,
    reading: &Reading,
    b: Tile,
    cap: u32,
) -> (Readout, bool) {
    if card.metric == Metric::Network && b.w < 140 {
        return (Readout::compact_network(renderer, reading.down, cap), false);
    }
    let size = if b.w < 140 {
        0
    } else if b.h >= 104 {
        2
    } else {
        1
    };
    let mut line = Readout::new(
        renderer,
        card.metric,
        size,
        rectangular_readout(card.metric, info, reading, b.w),
    );
    if card.metric == Metric::Memory && b.w >= 140 && line.width > cap as f32 {
        line = Readout::new(
            renderer,
            card.metric,
            size,
            rectangular_readout(card.metric, info, reading, 0),
        );
    }
    let used_only = card.metric == Metric::Memory && line.text != info.number;
    (line, used_only)
}

fn non_radial_detail_rows(height: u32, show_details: bool) -> (Option<u32>, Option<u32>) {
    if !show_details || height < 86 {
        (None, None)
    } else {
        (
            Some(if height >= 104 { 67 } else { 55 }),
            (height >= 124).then_some(88),
        )
    }
}

fn title(metric: Metric, field: FanField) -> &'static str {
    match (metric, field) {
        (Metric::Fan, FanField::Duty) => "风扇 PWM 占空比",
        (Metric::Fan, FanField::Temperature) => "风扇温度",
        _ => metric.label(),
    }
}

fn fitted_title(
    renderer: &mut Renderer,
    ordinary: &'static str,
    role: Option<FanRole>,
    width: u32,
) -> Cow<'static, str> {
    let Some(role) = role else {
        return Cow::Borrowed(ordinary);
    };
    let complete = format!("{} · {ordinary}", role.label());
    if renderer.measure_readout(0, &complete) <= width as f32 {
        Cow::Owned(complete)
    } else if renderer.measure_readout(0, role.label()) <= width as f32 {
        Cow::Borrowed(role.label())
    } else {
        Cow::Borrowed(role.short_label())
    }
}

pub(super) fn draw(
    renderer: &mut Renderer,
    card: &Card,
    meter: &Instrument,
    b: Tile,
    r: &Reading,
    (ink, subtitle, warning): (Ink, Ink, Option<super::temperature_warning::Tint>),
    frame_no: u64,
) {
    let info = data(card.metric, meter, r);
    let role = card.fan_role();
    let accent = card.progress.unwrap_or(card.accent);
    let title = if b.w < 125 && card.metric == Metric::Fan {
        match meter.fan_field {
            FanField::Duty => "风扇 PWM",
            FanField::Temperature => "风扇温度",
            FanField::Rpm => "风扇转速",
        }
    } else {
        title(card.metric, meter.fan_field)
    };
    let subdued = if ink[0] > 128 {
        [27, 42, 59, 228]
    } else {
        [236, 244, 252, 242]
    };
    let ring = if ink[0] > 128 {
        [89, 118, 148, 132]
    } else {
        [113, 138, 166, 150]
    };
    let normal_edge = card.border.unwrap_or([106, 138, 166, 180]);
    let edge = warning.map_or(normal_edge, |tint| tint.instrument_edge(normal_edge));
    let main = card.highlight.unwrap_or(ink);
    match meter.shape {
        InstrumentShape::Dial | InstrumentShape::Ring => {
            let clock = card.metric == Metric::Clock;
            let mut layout = dial_layout(b, detail_rows(card), meter.ticks, role.is_some());
            if clock && card.show_details && layout.detail.is_none() {
                // The calendar is useful even when the dial is too short for
                // optional telemetry. Reserve its row by shrinking the dial.
                layout = dial_layout(Tile { h: b.h - 19, ..b }, 0, meter.ticks, false);
                layout.detail = Some(b.y + b.h - 19);
            }
            let center = layout.center;
            let radius = layout.radius;
            if let Some(y) = layout.title {
                let title = fitted_title(renderer, title, role, b.w - 16);
                renderer.draw_text((b.x + 8, y), 0, &title, b.w - 16, subtitle, true);
            }
            circle(&mut renderer.frame, center, radius + 4., subdued);
            stroke_arc(
                &mut renderer.frame,
                center,
                radius + 3.,
                (0., TAU),
                edge,
                1.4,
            );
            let arc = meter.arc.degrees() as f32 / 360. * TAU;
            let start = if meter.arc == DialArc::Deg360 {
                -FRAC_PI_2
            } else {
                FRAC_PI_2 + (TAU - arc) / 2.
            };
            let track = radius
                - if meter.shape == InstrumentShape::Dial {
                    12.
                } else {
                    6.
                };
            let gauge_width = (radius * 0.085).clamp(2.6, 9.);
            stroke_arc(
                &mut renderer.frame,
                center,
                track,
                (start, arc),
                ring,
                gauge_width,
            );
            if let Some(progress) = info.progress {
                stroke_arc(
                    &mut renderer.frame,
                    center,
                    track,
                    (start, arc * progress),
                    accent,
                    gauge_width,
                );
            }
            if meter.ticks && radius >= 32. {
                let count = if meter.arc == DialArc::Deg360 { 24 } else { 18 };
                for i in 0..=count {
                    let angle = start + arc * i as f32 / count as f32;
                    let outer = track - gauge_width * 0.8 - 2.;
                    let inner = outer - if i % 3 == 0 { 6. } else { 3. };
                    line(
                        &mut renderer.frame,
                        point(center, inner, angle),
                        point(center, outer, angle),
                        meter.tick_color.unwrap_or(subtitle),
                        if i % 3 == 0 { 1.55 } else { 1.0 },
                    );
                }
                if let Some(y) = layout.scale
                    && info.progress.is_some()
                {
                    renderer.draw_text(
                        (b.x + 4, y),
                        0,
                        &format!("0  –  {}", info.scale),
                        b.w - 8,
                        subtitle,
                        true,
                    );
                }
            }
            if meter.shape == InstrumentShape::Dial
                && card.metric == Metric::Fan
                && radius >= 38.
                && let Some(progress) = info.progress
            {
                let theta = start + arc * progress;
                line(
                    &mut renderer.frame,
                    point(center, radius * 0.51, theta),
                    point(center, track - 7., theta),
                    accent,
                    2.2,
                );
            }
            let has_icon = layout.icon_visible(meter);
            if has_icon {
                let phase = if requests_motion(card, meter, r) {
                    (frame_no % 20) as f32 * TAU / 20.
                } else {
                    0.0
                };
                let (x, y) = (center.0, center.1 - radius * 0.28 - 4.);
                let size = (radius * 0.22).max(8.);
                if let Some(icon) = meter.center_glyph {
                    if let Some(bounds) = Rect::from_xywh(x - size, y - size, size * 2., size * 2.)
                    {
                        icon.paint_rotated(&mut renderer.frame, bounds, accent, phase);
                    }
                } else {
                    spin_icon(
                        &mut renderer.frame,
                        (x, y),
                        phase,
                        size,
                        accent,
                        card.metric,
                    );
                }
            }
            let wide = radius >= 55. && b.w >= 150;
            let unit = radial_unit(card.metric, info.unit, layout.detail.is_some(), b.w);
            if let Some(unit) = unit
                && b.w < 140
            {
                Readout::new(renderer, card.metric, 0, info.number).draw(
                    renderer,
                    (b.x + 6, (center.1 - 12.) as u32),
                    b.w - 12,
                    main,
                    true,
                );
                renderer.draw_text(
                    (b.x + 6, (center.1 + 4.) as u32),
                    0,
                    unit,
                    b.w - 12,
                    subtitle,
                    true,
                );
            } else {
                let number = unit.map_or_else(
                    || info.number.clone(),
                    |unit| {
                        if unit == "%" {
                            format!("{}{unit}", info.number)
                        } else {
                            format!("{} {unit}", info.number)
                        }
                    },
                );
                let number_position = center.1 + if has_icon { 2. } else { -9. };
                if clock {
                    let width = b.w - 16;
                    let size = if wide { 2 } else { 1 };
                    let size = renderer.clock_text_size(&number, width, size);
                    renderer.draw_text(
                        (b.x + 8, number_position as u32),
                        size,
                        &number,
                        width,
                        main,
                        true,
                    );
                } else {
                    let (inset, line) = if card.metric == Metric::Network && b.w < 140 {
                        (5, Readout::compact_network(renderer, r.down, b.w - 10))
                    } else {
                        (
                            8,
                            Readout::new(renderer, card.metric, if wide { 2 } else { 1 }, number),
                        )
                    };
                    line.draw(
                        renderer,
                        (b.x + inset, number_position as u32),
                        b.w - 2 * inset,
                        main,
                        true,
                    );
                }
            }
            if let Some(y) = layout.detail {
                let width = b.w - 16;
                let date = clock.then(|| renderer.clock_detail(r, width));
                let detail = date.as_deref().unwrap_or(&info.detail);
                renderer.draw_text((b.x + 8, y), 0, detail, width, subtitle, true);
            }
            if let Some(y) = layout.detail_extra
                && let Some(extra) = &info.detail_extra
            {
                renderer.draw_text((b.x + 8, y), 0, extra, b.w - 16, subtitle, true);
            }
        }
        shape => {
            if let Some(path) = body(b, shape) {
                fill(&mut renderer.frame, &path, subdued);
                stroke(&mut renderer.frame, &path, edge, 1.4);
            }
            let area = if shape == InstrumentShape::Asymmetric {
                b.w * 55 / 100
            } else {
                b.w
            };
            let has_aux = card.metric == Metric::Gpu && b.w >= 210 && b.h >= 108;
            let cap = area.saturating_sub(if has_aux { 86 } else { 23 });
            let inset: u32 = if shape == InstrumentShape::Capsule {
                24
            } else {
                12
            };
            let cap = cap.saturating_sub(inset.saturating_sub(12));
            let title = fitted_title(renderer, title, role, cap);
            renderer.txt(b.x + inset, b.y + 10, 0, &title, cap, subtitle);
            if card.metric == Metric::Clock {
                // Center under the asymmetric shoulder and inside the capsule
                // rather than clipping a clock to the shorter title column.
                let top = if shape == InstrumentShape::Asymmetric {
                    24.max((b.h / 5).min(45) + 5)
                } else {
                    23
                };
                let width = b.w - 16;
                let size = if b.h < 86 {
                    0
                } else if b.h < 104 {
                    1
                } else {
                    2
                };
                let size = renderer.clock_text_size(&info.number, width, size);
                renderer.draw_text((b.x + 8, b.y + top), size, &info.number, width, main, true);
                if card.show_details {
                    let detail = renderer.clock_detail(r, width);
                    let y = b.y + top + [17, 23, 39][usize::from(size)];
                    renderer.draw_text((b.x + 8, y), 0, &detail, width, subtitle, true);
                }
                return;
            }
            let ((number_x, number_y, number_width), (number, used_only)) =
                if shape == InstrumentShape::Asymmetric && card.metric == Metric::Network {
                    let (area, line) =
                        asymmetric_network_readout(renderer, b, r.down, &info.number, (inset, cap));
                    (area, (line, false))
                } else {
                    let area = non_radial_number_area(b, shape, card.metric, cap, inset);
                    let line = fit_rectangular_readout(renderer, card, &info, r, b, area.2);
                    (area, line)
                };
            number.draw(
                renderer,
                (b.x + number_x, b.y + number_y),
                number_width,
                main,
                false,
            );
            let (first, second) = non_radial_detail_rows(b.h, card.show_details);
            let detail_width =
                if shape == InstrumentShape::Asymmetric && card.metric == Metric::Memory {
                    b.w.saturating_sub(inset + 12)
                } else {
                    cap
                };
            if let Some(y) = first {
                let summary = if used_only {
                    format!(
                        "{} · {}",
                        r.ram_total.map_or_else(
                            || "-- GiB".into(),
                            |n| format!("/ {:.1} GiB", super::bytes_to_gb(n))
                        ),
                        info.detail
                    )
                } else {
                    info.detail
                };
                renderer.txt(b.x + inset, b.y + y, 0, &summary, detail_width, subtitle);
            }
            if let (Some(y), Some(text)) = (second, &info.detail_extra) {
                renderer.txt(b.x + inset, b.y + y, 0, text, detail_width, subtitle);
            }
            if has_aux {
                let center = ((b.x + b.w - 48) as f32, (b.y + b.h / 2) as f32);
                stroke_arc(
                    &mut renderer.frame,
                    center,
                    26.,
                    (-FRAC_PI_2, TAU),
                    ring,
                    5.,
                );
                if let Some(pct) = ratio(r.vram_used, r.vram_total) {
                    stroke_arc(
                        &mut renderer.frame,
                        center,
                        26.,
                        (-FRAC_PI_2, TAU * f32::from(pct) / 100.),
                        accent,
                        5.,
                    );
                }
                renderer.draw_text(
                    (b.x + b.w - 74, center.1 as u32 - 10),
                    0,
                    &r.vram_used.map_or_else(
                        || "--".into(),
                        |n| format!("{:.1}", n as f64 / 1_073_741_824.),
                    ),
                    52,
                    main,
                    true,
                );
                renderer.draw_text(
                    (b.x + b.w - 74, center.1 as u32 + 6),
                    0,
                    &r.vram_total.map_or_else(
                        || "GiB".into(),
                        |n| {
                            if n % (1 << 30) == 0 {
                                format!("{}GiB", n >> 30)
                            } else {
                                format!("{:.1}GiB", super::bytes_to_gb(n))
                            }
                        },
                    ),
                    52,
                    subtitle,
                    true,
                );
            }
            if matches!(
                super::chart_history(card, b),
                Some(super::ChartHistory::NetworkBoth)
            ) {
                let start = if b.h >= 104 { 90 } else { 70 };
                // Only the asymmetric card has a dedicated right-hand space
                // beside the numeric readouts. Preserve the short/narrow
                // layout, including a full-width compact download readout.
                if shape == InstrumentShape::Asymmetric
                    && b.h >= 104
                    && b.w >= 244
                    && number_x + number_width <= b.w - NETWORK_LEGEND_INSET
                {
                    network_legend(renderer, b, accent, subtitle);
                }
                render_network(
                    &mut renderer.frame,
                    Tile {
                        x: b.x + 9,
                        y: b.y + start,
                        w: b.w - 18,
                        h: b.h - start - 8,
                    },
                    r,
                    accent,
                );
            } else if card.show_bar
                && !has_aux
                && let Some(progress) = info.progress
            {
                let y = (b.y + b.h - 12) as f32;
                let from = ((b.x + inset) as f32, y);
                let width = cap as f32;
                if width >= 10. {
                    line(&mut renderer.frame, from, (from.0 + width, y), ring, 4.);
                    if progress > 0. {
                        line(
                            &mut renderer.frame,
                            from,
                            (from.0 + width * progress, y),
                            accent,
                            4.,
                        );
                    }
                }
            }
        }
    }
}

fn network_scale(down: &Series, up: &Series) -> f32 {
    down.iter()
        .chain(up)
        .flatten()
        .copied()
        .filter(|n| n.is_finite() && *n >= 0.)
        .fold(1.0_f32, f32::max)
}

fn wave_path(b: Tile, values: &Series, max: f32) -> Option<Path> {
    let mut p = PathBuilder::new();
    let mut started = false;
    let mut segments = 0;
    for (i, n) in values.iter().enumerate() {
        if let Some(n) = n.filter(|n| n.is_finite() && *n >= 0.) {
            let x =
                b.x as f32 + b.w as f32 * i as f32 / values.len().saturating_sub(1).max(1) as f32;
            let y = b.y as f32 + b.h as f32 * (1.0 - (n / max).clamp(0., 1.));
            if started {
                p.line_to(x, y);
                segments += 1;
            } else {
                p.move_to(x, y);
                started = true;
            }
        } else {
            started = false;
        }
    }
    if segments == 0 { None } else { p.finish() }
}

const NETWORK_LEGEND_INSET: u32 = 120;
const NETWORK_UPLOAD_INK: Ink = [87, 221, 190, 236];

fn network_legend(renderer: &mut Renderer, b: Tile, accent: Ink, text: Ink) {
    let y = b.y + 67;
    let x = b.x + b.w - NETWORK_LEGEND_INSET;
    for (x, label, color) in [(x, "Down", accent), (x + 54, "Up", NETWORK_UPLOAD_INK)] {
        super::rect(&mut renderer.frame, x, y + 8, 9, 2, color);
        renderer.txt(x + 12, y, 0, label, 42, text);
    }
}

fn render_network(frame: &mut Pixmap, b: Tile, r: &Reading, accent: Ink) {
    let max = network_scale(&r.trends[3], &r.network_up_trend);
    for (samples, color) in [
        (&r.trends[3], accent),
        (&r.network_up_trend, NETWORK_UPLOAD_INK),
    ] {
        if let Some(path) = wave_path(b, samples, max) {
            stroke(frame, &path, color, 1.9);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assigned_fan_roles_survive_compaction_and_output_rotation() {
        use crate::{
            WIDTH,
            config::{CardPlacement, Config, Effect},
        };
        use std::path::Path;
        let reading = Reading {
            fans: ["a", "b"]
                .map(|id| FanReading {
                    id: id.into(),
                    label: "Chassis Fan".into(),
                    rpm: Some(900),
                    duty_pct: Some(31),
                    temperature_c: None,
                })
                .into(),
            ..Reading::default()
        };
        let mut renderer = Renderer::new();
        assert_eq!(
            fitted_title(&mut renderer, "风扇转速", Some(FanRole::Cpu), 224),
            "CPU 角色 · 风扇转速"
        );
        let role_width = renderer.measure_readout(0, FanRole::Gpu.label()).ceil() as u32;
        let short_width = renderer
            .measure_readout(0, FanRole::Gpu.short_label())
            .ceil() as u32;
        assert_eq!(
            fitted_title(&mut renderer, "风扇转速", Some(FanRole::Gpu), role_width),
            "GPU 角色"
        );
        assert_eq!(
            fitted_title(&mut renderer, "风扇转速", Some(FanRole::Gpu), short_width),
            "GPU"
        );

        let mut config = Config::default();
        config.background.effect = Effect::Off;
        config.background.solid = Some([23, 31, 46]);
        for (width, height) in [(450, 296), (240, 205), (96, 64)] {
            config.cards = [("a", FanRole::Cpu, 24), ("b", FanRole::Gpu, 486)]
                .into_iter()
                .map(|(id, role, x)| {
                    let mut card = Card::metric(Metric::Fan);
                    let instrument = card.instrument.as_mut().unwrap();
                    instrument.fan_id = Some(id.into());
                    instrument.fan_role = Some(role);
                    card.placement = Some(CardPlacement {
                        x,
                        y: 34,
                        width,
                        height,
                    });
                    card
                })
                .collect();
            config.display.flip = false;
            assert!(config.validate().is_ok());
            let normal = renderer
                .render(&config, &reading, Path::new("."), 0)
                .to_vec();

            // The individual channels, samples and card styles are identical.
            // The rendered title strip distinguishes the first card by role alone.
            let title_strip = |rgba: &[u8], x: u16| {
                (38..52)
                    .flat_map(|y| {
                        let start = (y * WIDTH + usize::from(x)) * 4;
                        rgba[start..start + usize::from(width) * 4].iter().copied()
                    })
                    .collect::<Vec<_>>()
            };
            assert_ne!(
                title_strip(&normal, 24),
                title_strip(&normal, 486),
                "{width}x{height}"
            );
            config.cards[0].instrument.as_mut().unwrap().fan_role = Some(FanRole::Gpu);
            let same_role = renderer
                .render(&config, &reading, Path::new("."), 0)
                .to_vec();
            assert_eq!(
                title_strip(&same_role, 24),
                title_strip(&same_role, 486),
                "{width}x{height}"
            );
            assert_eq!(title_strip(&normal, 486), title_strip(&same_role, 486));

            config.cards[0].instrument.as_mut().unwrap().fan_role = Some(FanRole::Cpu);
            config.display.flip = true;
            let turned = renderer.render(&config, &reading, Path::new("."), 0);
            assert!(
                turned
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .eq(normal.as_chunks::<4>().0.iter().rev()),
                "{width}x{height}"
            );
        }
    }

    #[test]
    fn explicitly_selected_fan_fields_and_new_upload_history_trigger_dirty_render() {
        use super::super::visible_reading_changed;
        let mut c = crate::config::Config::default();
        let mut fan = Card::instrument(Metric::Fan, InstrumentShape::Dial);
        let instrument = fan.instrument.as_mut().unwrap();
        instrument.fan_id = Some("b:fan-2".into());
        instrument.fan_field = FanField::Duty;
        c.cards = vec![fan];
        let original = Reading {
            fans: vec![
                FanReading {
                    id: "b:fan-1".into(),
                    rpm: Some(2_000),
                    duty_pct: Some(30),
                    ..Default::default()
                },
                FanReading {
                    id: "b:fan-2".into(),
                    rpm: Some(1_500),
                    duty_pct: Some(70),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let mut next = original.clone();
        next.fans[0].duty_pct = Some(32);
        assert!(!visible_reading_changed(&c, &original, &next));
        next.fans[1].duty_pct = Some(71);
        assert!(visible_reading_changed(&c, &original, &next));
        next.fans[1].duty_pct = Some(255);
        let info = data(Metric::Fan, c.cards[0].instrument.as_ref().unwrap(), &next);
        assert_eq!(info.number, "--");
        assert_eq!(info.progress, None);

        c.cards = vec![Card::instrument(
            Metric::Network,
            InstrumentShape::Asymmetric,
        )];
        next = original.clone();
        next.network_up_trend.push_back(Some(57.));
        assert!(visible_reading_changed(&c, &original, &next));
    }

    #[test]
    fn selected_center_icons_change_only_the_icon_pixels_on_real_dials_and_rings() {
        use crate::{
            config::{CardPlacement, Config, Effect},
            icons::Icon,
            monitor::tiles,
        };
        let reading = Reading {
            fans: vec![FanReading {
                id: "fixture-fan".into(),
                rpm: Some(1900),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut renderer = Renderer::new();
        let root = std::path::Path::new(".");
        for shape in [InstrumentShape::Dial, InstrumentShape::Ring] {
            let mut config = Config {
                cards: vec![Card::instrument(Metric::Fan, shape)],
                ..Config::default()
            };
            config.background.path.clear();
            config.background.effect = Effect::Off;
            config.cards[0].placement = Some(CardPlacement {
                x: 32,
                y: 44,
                width: 264,
                height: 260,
            });
            let card = &config.cards[0];
            let layout = dial_layout(tiles(&config)[0], detail_rows(card), true, false);
            let x = layout.center.0;
            let y = layout.center.1 - layout.radius * 0.28 - 4.;
            let size = (layout.radius * 0.22).max(8.) + 2.;
            let legacy = renderer.render(&config, &reading, root, 0).to_vec();
            config.cards[0].instrument.as_mut().unwrap().center_glyph = Some(Icon::Pump);
            let pump = renderer.render(&config, &reading, root, 0).to_vec();
            let mut differences = 0;
            for (i, (a, b)) in legacy
                .as_chunks::<4>()
                .0
                .iter()
                .zip(pump.as_chunks::<4>().0)
                .enumerate()
            {
                if a != b {
                    let px = (i % crate::WIDTH) as f32;
                    let py = (i / crate::WIDTH) as f32;
                    assert!(
                        (px - x).abs() <= size && (py - y).abs() <= size,
                        "{shape:?}: {px} {py}"
                    );
                    differences += 1;
                }
            }
            assert!(differences > 30, "{shape:?}");
            config.cards[0].instrument.as_mut().unwrap().animate = true;
            assert!(!crate::monitor::has_animated_instruments(&config, &reading));
            assert_eq!(renderer.render(&config, &reading, root, 8), pump.as_slice());
            config.cards[0].instrument.as_mut().unwrap().center_glyph = Some(Icon::Fan);
            let fan = renderer.render(&config, &reading, root, 0).to_vec();
            assert_ne!(fan, pump);
            let spinning = shape == InstrumentShape::Dial;
            assert_eq!(
                crate::monitor::has_animated_instruments(&config, &reading),
                spinning
            );
            assert_eq!(
                renderer.render(&config, &reading, root, 3) != fan.as_slice(),
                spinning
            );

            config.cards[0].instrument.as_mut().unwrap().center_icon = false;
            let hidden = renderer.render(&config, &reading, root, 0).to_vec();
            config.cards[0].instrument.as_mut().unwrap().center_glyph = None;
            assert_eq!(
                renderer.render(&config, &reading, root, 0),
                hidden.as_slice()
            );
            config.cards[0].placement.as_mut().unwrap().height = CardPlacement::MIN_HEIGHT;
            config.cards[0].instrument.as_mut().unwrap().center_icon = true;
            let small = renderer.render(&config, &reading, root, 0).to_vec();
            config.cards[0].instrument.as_mut().unwrap().center_glyph = Some(Icon::Pump);
            assert_eq!(
                renderer.render(&config, &reading, root, 0),
                small.as_slice()
            );
        }
    }

    #[test]
    fn every_shape_uses_its_real_tile_and_fan_rotation_requires_spinning_reading() {
        use crate::config::{CardPlacement, Config, Effect, Preset};
        let mut c = Config::default();
        Preset::instrument_dashboard().apply(&mut c);
        assert!(c.validate().is_ok());
        c.background.effect = Effect::Off;
        let mut renderer = Renderer::new();
        let root = std::path::Path::new(".");
        let mut r = Reading {
            fans: vec![FanReading {
                id: "fan-01".into(),
                label: "Fan 01".into(),
                rpm: Some(1900),
                duty_pct: Some(46),
                ..Default::default()
            }],
            gpu_pct: Some(40),
            vram_used: Some(1 << 30),
            vram_total: Some(4 << 30),
            ..Default::default()
        };
        let missing = renderer.render(&c, &Reading::default(), root, 0).to_vec();
        let populated = renderer.render(&c, &r, root, 0).to_vec();
        assert_ne!(missing, populated);
        assert_eq!(populated.len(), crate::RGBA_BYTES);
        assert!(!super::super::has_animated_instruments(&c, &r));
        c.cards[0].instrument.as_mut().unwrap().animate = true;
        assert!(super::super::has_animated_instruments(&c, &r));
        let spun = renderer.render(&c, &r, root, 1);
        assert_ne!(populated.as_slice(), spun);
        r.fans[0].rpm = Some(0);
        assert!(!super::super::has_animated_instruments(&c, &r));
        for shape in InstrumentShape::ALL {
            c.cards = vec![Card::instrument(Metric::Fan, shape)];
            c.cards[0].placement = Some(CardPlacement {
                x: CardPlacement::RIGHT - CardPlacement::MIN_WIDTH,
                y: CardPlacement::BOTTOM - CardPlacement::MIN_HEIGHT,
                width: CardPlacement::MIN_WIDTH,
                height: CardPlacement::MIN_HEIGHT,
            });
            for arc in DialArc::ALL {
                c.cards[0].instrument.as_mut().unwrap().arc = arc;
                assert!(c.validate().is_ok());
                assert!(
                    renderer
                        .render(&c, &r, root, 0)
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .all(|rgba| rgba[3] == 255)
                );
            }
        }
    }

    #[test]
    fn compact_instruments_do_not_paint_outside_their_tile_or_animate_unseen_icons() {
        use crate::config::{CardPlacement, Config, Effect};
        let mut cfg = Config::default();
        cfg.background.effect = Effect::Off;
        cfg.cards.clear();
        let mut renderer = Renderer::new();
        let root = std::path::Path::new(".");
        let reading = Reading {
            fans: vec![FanReading {
                id: "sensor-1".into(),
                label: "Very long motherboard label ".repeat(8),
                rpm: Some(2150),
                duty_pct: Some(65),
                temperature_c: Some(42),
            }],
            ram_used: Some(9 << 30),
            ram_total: Some(16 << 30),
            ..Default::default()
        };
        let background = renderer.render(&cfg, &reading, root, 0).to_vec();
        let mut fan = Card::instrument(Metric::Fan, InstrumentShape::Dial);
        let meter = fan.instrument.as_mut().unwrap();
        meter.animate = true;
        let info = data(Metric::Fan, meter, &reading);
        assert_eq!(info.number, "2150");
        assert_eq!(info.unit, Some("RPM"));
        assert!(info.detail.starts_with("65% PWM"));
        assert_eq!(title(Metric::Fan, FanField::Duty), "风扇 PWM 占空比");
        assert_eq!(title(Metric::Fan, FanField::Temperature), "风扇温度");

        for height in [64u16, 86] {
            let bound = CardPlacement {
                x: 850,
                y: CardPlacement::BOTTOM - height,
                width: 96,
                height,
            };
            fan.placement = Some(bound);
            cfg.cards = vec![fan.clone()];
            assert!(!super::super::has_animated_instruments(&cfg, &reading));
            let rendered = renderer.render(&cfg, &reading, root, 0).to_vec();
            assert_ne!(rendered, background, "instrument should draw");
            for (i, (new, old)) in rendered
                .as_chunks::<4>()
                .0
                .iter()
                .zip(background.as_chunks::<4>().0)
                .enumerate()
            {
                if new != old {
                    let x = (i % crate::WIDTH) as u16;
                    let y = (i / crate::WIDTH) as u16;
                    assert!(
                        x >= bound.x
                            && x < bound.x + bound.width
                            && y >= bound.y
                            && y < bound.y + bound.height,
                        "{x},{y}, height {height}"
                    );
                }
            }
            assert_eq!(
                renderer.render(&cfg, &reading, root, 7),
                rendered.as_slice()
            );
        }
        fan.placement = Some(CardPlacement {
            x: 18,
            y: 32,
            width: 235,
            height: 288,
        });
        cfg.cards = vec![fan.clone()];
        assert!(super::super::has_animated_instruments(&cfg, &reading));
        fan.progress = Some([0, 0, 0, 0]);
        cfg.cards[0] = fan;
        assert!(!super::super::has_animated_instruments(&cfg, &reading));

        let memory = Card::instrument(Metric::Memory, InstrumentShape::Ring);
        let info = data(
            Metric::Memory,
            memory.instrument.as_ref().unwrap(),
            &reading,
        );
        assert_eq!(info.number, "9.0");
        assert!(info.detail.starts_with("/ 16.0 GiB"));
        let tile = Tile {
            x: 785,
            y: 32,
            w: 155,
            h: 170,
        };
        let compact = dial_layout(tile, 2, true, false);
        assert!(compact.scale.is_none());
        assert!(compact.detail.is_some() && compact.detail_extra.is_some());
        let large = dial_layout(Tile { h: 210, ..tile }, 2, true, false);
        assert!(large.detail.unwrap() - large.scale.unwrap() >= 20);
    }

    #[test]
    fn short_or_simplified_memory_keeps_units_and_tall_panels_can_show_both_detail_rows() {
        let b = Tile {
            x: 850,
            y: 286,
            w: 96,
            h: 64,
        };
        assert_eq!(
            radial_unit(
                Metric::Memory,
                None,
                dial_layout(b, 2, false, false).detail.is_some(),
                96
            ),
            Some("GiB")
        );
        let tall = Tile { h: 170, ..b };
        assert_eq!(
            radial_unit(
                Metric::Memory,
                None,
                dial_layout(tall, 0, false, false).detail.is_some(),
                164
            ),
            Some("GiB")
        );
        assert_eq!(
            radial_unit(
                Metric::Memory,
                None,
                dial_layout(tall, 2, false, false).detail.is_some(),
                164
            ),
            None
        );
        assert_eq!(non_radial_detail_rows(86, true), (Some(55), None));
        assert_eq!(non_radial_detail_rows(144, true), (Some(67), Some(88)));
        assert_eq!(non_radial_detail_rows(144, false), (None, None));
        let sample = Reading {
            cpu_cores: Some(16),
            cpu_mhz: Some(4100),
            cpu_temp: Some(36),
            cpu_watts: Some(45),
            memory_kind: Some("DDR5".into()),
            memory_clock_mhz: Some(2400),
            ram_used: Some(9 << 30),
            ram_total: Some(16 << 30),
            ..Default::default()
        };
        let shape = Instrument {
            shape: InstrumentShape::Capsule,
            ..Default::default()
        };
        let cpu = data(Metric::Cpu, &shape, &sample);
        let mem = data(Metric::Memory, &shape, &sample);
        assert!(!cpu.detail.contains("45 W"));
        assert!(cpu.detail_extra.unwrap().contains("45 W"));
        assert_eq!(
            rectangular_readout(Metric::Memory, &mem, &sample, 96),
            "9.0 GiB"
        );
        assert!(rectangular_readout(Metric::Memory, &mem, &sample, 164).contains("/ 16.0 GiB"));
        assert_eq!(radial_unit(Metric::Memory, None, true, 96), Some("GiB"));
        assert!(mem.detail_extra.unwrap().contains("2400 MHz"));
    }

    #[test]
    fn sample_and_repaint_only_histories_that_the_selected_shape_can_show() {
        use super::super::{chart_history, tiles, visible_reading_changed};
        let shows_history =
            |c: &crate::config::Config| chart_history(&c.cards[0], tiles(c)[0]).is_some();
        let mut cfg = crate::config::Config {
            cards: vec![Card::instrument(Metric::Network, InstrumentShape::Ring)],
            ..Default::default()
        };
        let a = Reading::default();
        let mut b = a.clone();
        b.network_up_trend.push_back(Some(22.));
        assert!(!shows_history(&cfg));
        assert!(!visible_reading_changed(&cfg, &a, &b));
        cfg.cards[0].instrument.as_mut().unwrap().shape = InstrumentShape::Asymmetric;
        assert!(shows_history(&cfg));
        assert!(visible_reading_changed(&cfg, &a, &b));
        cfg.cards[0].placement = Some(crate::config::CardPlacement {
            x: 20,
            y: 30,
            width: 260,
            height: 70,
        });
        assert!(!shows_history(&cfg));
        assert!(!visible_reading_changed(&cfg, &a, &b));
        cfg.cards[0].placement = None;
        cfg.cards[0].instrument = None;
        cfg.cards[0].style = crate::config::CardStyle::Trend;
        assert!(shows_history(&cfg));
        assert!(
            !visible_reading_changed(&cfg, &a, &b),
            "legacy chart draws download only"
        );
        b.trends[3].push_back(Some(8.));
        assert!(visible_reading_changed(&cfg, &a, &b));
    }

    #[test]
    fn real_font_fits_memory_units_below_the_notch_and_in_medium_rectangles() {
        let sample = Reading {
            ram_used: Some(9 << 30),
            ram_total: Some(16 << 30),
            ..Default::default()
        };
        let mut renderer = Renderer::new();
        for (shape, width, height) in [
            (InstrumentShape::Asymmetric, 96, 64),
            (InstrumentShape::Asymmetric, 96, 127),
            (InstrumentShape::Asymmetric, 96, 170),
            (InstrumentShape::Rectangle, 164, 144),
            (InstrumentShape::Capsule, 164, 144),
        ] {
            let card = Card::instrument(Metric::Memory, shape);
            let tile = Tile {
                x: 8,
                y: 31,
                w: width,
                h: height,
            };
            let inset = if shape == InstrumentShape::Capsule {
                24
            } else {
                12
            };
            let earlier_cap = (if shape == InstrumentShape::Asymmetric {
                width * 55 / 100
            } else {
                width
            }) - 23
                - (inset - 12);
            let (_, y, cap) = non_radial_number_area(tile, shape, card.metric, earlier_cap, inset);
            let data = data(card.metric, card.instrument.as_ref().unwrap(), &sample);
            let (value, shortens) =
                fit_rectangular_readout(&mut renderer, &card, &data, &sample, tile, cap);
            let value = value.fit(&mut renderer, cap, false);
            assert_eq!(value.text, "9.0 GiB");
            assert!(shortens);
            assert!(
                value.width > 0. && value.width <= cap as f32,
                "{shape:?} {width}x{height} cap {cap} '{}'",
                value.text
            );
            if shape == InstrumentShape::Asymmetric {
                assert!(y as f32 > ((height - 2) as f32 * 0.20).min(45.));
            }
        }
    }

    #[test]
    fn widening_asymmetric_network_keeps_its_unit_and_the_original_style_when_it_fits() {
        use crate::config::{CardPlacement, Config, Effect};
        use std::path::Path;

        let root = Path::new(".");
        let ink = [221, 36, 84, 241];
        let mut renderer = Renderer::new();
        let mut c = Config::default();
        c.background.effect = Effect::Off;
        c.cards = vec![Card::instrument(
            Metric::Network,
            InstrumentShape::Asymmetric,
        )];
        for light in [false, true] {
            c.background.light_lcd = light;
            for (down, compact_suffix) in [
                (125_000_000, "MiB/s"),
                (1_250_000_000, "GiB/s"),
                (3_125_000_000, "GiB/s"),
            ] {
                let r = Reading {
                    down: Some(down),
                    up: Some(1_750_000),
                    ..Default::default()
                };
                let legacy = value(Metric::Network, &r).0;
                for height in [105, 260] {
                    for width in [139, 140, 170, 192, 239, 444] {
                        c.cards[0].placement = Some(CardPlacement {
                            x: 20,
                            y: 35,
                            width,
                            height,
                        });
                        let b = Tile {
                            x: 20,
                            y: 35,
                            w: width.into(),
                            h: height.into(),
                        };
                        let shoulder = b.w * 55 / 100 - 23;
                        let ((x, y, cap), line) = asymmetric_network_readout(
                            &mut renderer,
                            b,
                            r.down,
                            &legacy,
                            (12, shoulder),
                        );
                        assert!(
                            line.width > 0. && line.width <= cap as f32,
                            "{width}×{height} @ {down}: '{}' is {}px in {cap}px",
                            line.text,
                            line.width,
                        );
                        assert!(line.text.starts_with("↓"));
                        if x == 12 {
                            assert_eq!((y, cap), (28, shoulder));
                            assert_eq!(line.text.replace(' ', ""), legacy.replace(' ', ""));
                        } else {
                            assert_eq!((x, y, cap), (5, beneath_shoulder(b), b.w - 10));
                            assert!(line.text.ends_with(compact_suffix), "{}", line.text);
                            assert!(
                                width < 444,
                                "the known wide card must keep its normal formatting"
                            );
                        }
                        if height > 105 {
                            // Check the deeper notch without duplicating every
                            // foreground composite covered by the short cards.
                            continue;
                        }
                        c.cards[0].highlight = Some(ink);
                        let frame = renderer.render(&c, &r, root, 0).to_vec();
                        c.cards[0].highlight = Some([0; 4]);
                        renderer.render(&c, &r, root, 0);
                        assert!(renderer.frame.data() != frame);
                        // Compare the renderer's real clipped composite with
                        // the chosen line redrawn with full body space.
                        line.draw(&mut renderer, (b.x + x, b.y + y), b.w - x, ink, false);
                        assert!(
                            renderer.frame.data() == frame,
                            "{width}×{height} @ {down}: device-size frame clipped a unit",
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn constant_bounded_network_history_does_not_appear_to_change() {
        use super::super::{append_trends, visible_reading_changed};
        let cfg = crate::config::Config {
            cards: vec![Card::instrument(
                Metric::Network,
                InstrumentShape::Asymmetric,
            )],
            ..Default::default()
        };
        let old = Reading {
            up: Some(150),
            down: Some(300),
            network_up_trend: (0..32).map(|_| Some(150.)).collect(),
            trends: std::array::from_fn(|i| (0..32).map(|_| (i == 3).then_some(300.)).collect()),
            ..Default::default()
        };
        let mut new = Reading {
            up: old.up,
            down: old.down,
            ..Default::default()
        };
        append_trends(&mut new, &old);
        assert_eq!(old.network_up_trend.len(), 32);
        assert!(!visible_reading_changed(&cfg, &old, &new));
        new.up = Some(151);
        append_trends(&mut new, &old);
        assert!(visible_reading_changed(&cfg, &old, &new));
    }

    #[test]
    fn asymmetric_network_legend_matches_wave_colors_only_when_it_fits() {
        use crate::config::{CardPlacement, Config, Effect};
        use std::path::Path;

        let accent = [243, 5, 19, 255];
        let mut card = Card::instrument(Metric::Network, InstrumentShape::Asymmetric);
        card.accent = accent;
        let mut renderer = Renderer::new();
        let reading = Reading {
            down: Some(125 * 1024),
            up: Some(0),
            ..Reading::default()
        };
        for (width, height, shape, expected) in [
            (300, 118, InstrumentShape::Asymmetric, true),
            (220, 118, InstrumentShape::Asymmetric, false),
            (300, 103, InstrumentShape::Asymmetric, false),
            (300, 118, InstrumentShape::Capsule, false),
        ] {
            card.instrument.as_mut().unwrap().shape = shape;
            card.placement = Some(CardPlacement {
                x: 30,
                y: 45,
                width,
                height,
            });
            let mut cfg = Config {
                cards: vec![card.clone()],
                ..Config::default()
            };
            cfg.background.effect = Effect::Off;
            cfg.background.path.clear();
            cfg.background.solid = Some([16, 28, 30]);
            renderer.render(&cfg, &reading, Path::new("."), 0);
            let x = 30 + u32::from(width) - NETWORK_LEGEND_INSET;
            let down = renderer.frame.pixel(x + 3, 45 + 75).unwrap();
            let up = renderer.frame.pixel(x + 57, 45 + 75).unwrap();
            if expected {
                assert_eq!(
                    [down.red(), down.green(), down.blue(), down.alpha()],
                    accent
                );
                assert!(up.green() > 190 && up.blue() > 160 && up.red() < 110);
            } else {
                assert_ne!(
                    [down.red(), down.green(), down.blue(), down.alpha()],
                    accent
                );
                assert!(up.green() < 190 || up.blue() <= 160 || up.red() >= 110);
            }
        }
    }

    #[test]
    fn zero_trace_uses_the_bottom_and_a_missing_sample_leaves_a_pixel_gap() {
        let bounds = Tile {
            x: 10,
            y: 10,
            w: 80,
            h: 24,
        };
        let mut frame = Pixmap::new(112, 48).unwrap();
        let r = Reading {
            network_up_trend: [Some(0.), Some(0.), None, Some(0.), Some(0.)].into(),
            trends: std::array::from_fn(|slot| {
                if slot == 3 {
                    [Some(100.); 5].into()
                } else {
                    Series::default()
                }
            }),
            ..Reading::default()
        };
        render_network(&mut frame, bounds, &r, [243, 5, 19, 255]);
        assert!(frame.pixel(50, 10).unwrap().red() > 150);
        assert!(frame.pixel(18, 34).unwrap().green() > 100);
        assert_eq!(frame.pixel(50, 34).unwrap().alpha(), 0);
        assert!(frame.pixel(81, 34).unwrap().green() > 100);
    }

    #[test]
    fn network_traces_use_the_same_scale_and_missing_samples_break_connections() {
        let down = Series::from([Some(5.), Some(12.), None, Some(2.)]);
        let up = Series::from([Some(23.), None, Some(5.), Some(8.)]);
        let bounds = Tile {
            x: 12,
            y: 42,
            w: 132,
            h: 32,
        };
        assert_eq!(network_scale(&down, &up), 23.);
        assert!(wave_path(bounds, &down, 23.).is_some());
        assert!(wave_path(bounds, &up, 23.).is_some());
        assert!(wave_path(bounds, &Series::from([Some(1.), None, Some(9.)]), 10.).is_none());
    }
}
