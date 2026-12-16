//! Original geometry. The consistent round monoline outlines and solid
//! media silhouettes are converted once to a filled path for either renderer.
use super::Icon;
use tiny_skia::{LineCap, LineJoin, Path, PathBuilder, Stroke, Transform};

type Point = (f32, f32);

fn line(p: &mut PathBuilder, points: &[Point]) {
    let (&(x, y), rest) = points.split_first().expect("built-in contour");
    p.move_to(x, y);
    for &(x, y) in rest {
        p.line_to(x, y);
    }
}

fn polygon(p: &mut PathBuilder, points: &[Point]) {
    line(p, points);
    p.close();
}

fn rounded_rect(p: &mut PathBuilder, [l, t, r, b]: [f32; 4], k: f32) {
    p.move_to(l + k, t);
    p.line_to(r - k, t);
    p.quad_to(r, t, r, t + k);
    p.line_to(r, b - k);
    p.quad_to(r, b, r - k, b);
    p.line_to(l + k, b);
    p.quad_to(l, b, l, b - k);
    p.line_to(l, t + k);
    p.quad_to(l, t, l + k, t);
    p.close();
}

fn fan(p: &mut PathBuilder) {
    // Curve the three blades around a centered hub. Keep the gaps visible
    // even on the little LCD dial, without relying on an exterior ring.
    let mut blade = PathBuilder::new();
    blade.move_to(13.15, 10.);
    blade.cubic_to(11.85, 7.05, 13.1, 4.25, 15.85, 3.75);
    blade.cubic_to(18.6, 3.25, 19.85, 5.5, 18.55, 7.2);
    blade.cubic_to(17.4, 8.7, 15.6, 9.4, 13.15, 10.);
    blade.close();
    let blade = blade.finish().expect("built-in fan blade");
    for angle in [0., 120., 240.] {
        p.push_path(
            &blade
                .clone()
                .transform(Transform::from_rotate_at(angle, 12., 12.))
                .expect("finite rotation"),
        );
    }
    p.push_circle(12., 12., 1.8);
}

pub(super) fn build(icon: Icon) -> Path {
    let mut solid = PathBuilder::new();
    let mut outline = PathBuilder::new();
    let p = &mut outline;
    match icon {
        Icon::Fan => fan(&mut solid),
        Icon::Pump => {
            // A round housing cut by square inlet and outlet connections.
            p.move_to(8.6, 7.8);
            p.line_to(8.6, 3.5);
            p.line_to(13.8, 3.5);
            p.line_to(13.8, 7.8);
            p.quad_to(16.15, 8.55, 17.25, 10.65);
            p.line_to(20.5, 10.65);
            p.line_to(20.5, 15.85);
            p.line_to(17.25, 15.85);
            p.cubic_to(16.35, 18.5, 14.1, 20.2, 11.2, 20.2);
            p.cubic_to(7.35, 20.2, 4.5, 17.45, 4.5, 13.75);
            p.quad_to(4.5, 9.35, 8.6, 7.8);
            p.close();
            p.push_circle(11.15, 13.6, 2.6);
        }
        Icon::Chip => {
            rounded_rect(p, [6.25, 6.25, 17.75, 17.75], 2.);
            rounded_rect(p, [9.7, 9.7, 14.3, 14.3], 0.6);
            for x in [9., 15.] {
                line(p, &[(x, 3.35), (x, 6.25)]);
                line(p, &[(x, 17.75), (x, 20.65)]);
                line(p, &[(3.35, x), (6.25, x)]);
                line(p, &[(17.75, x), (20.65, x)]);
            }
        }
        Icon::Text => {
            line(p, &[(5., 7.), (5., 4.), (19., 4.), (19., 7.)]);
            line(p, &[(12., 4.), (12., 20.)]);
            line(p, &[(8., 20.), (16., 20.)]);
        }
        Icon::Disk => {
            // A hard-drive platter and short actuator, not a screen bezel.
            rounded_rect(p, [4.6, 3.4, 19.4, 20.6], 2.35);
            p.push_circle(10.8, 9.7, 3.65);
            solid.push_circle(10.8, 9.7, 1.);
            line(p, &[(15.95, 16.35), (14.8, 13.9), (12.3, 11.6)]);
            line(p, &[(7.8, 16.65), (10.2, 16.65)]);
        }
        Icon::Network => {
            line(p, &[(7.2, 19.25), (7.2, 4.75)]);
            line(p, &[(3.55, 8.45), (7.2, 4.75), (10.85, 8.45)]);
            line(p, &[(16.8, 4.75), (16.8, 19.25)]);
            line(p, &[(13.15, 15.55), (16.8, 19.25), (20.45, 15.55)]);
        }
        Icon::Play => polygon(&mut solid, &[(7.65, 4.9), (20.5, 12.), (7.65, 19.1)]),
        Icon::Pause => {
            rounded_rect(&mut solid, [6.6, 5.4, 9.85, 18.6], 0.85);
            rounded_rect(&mut solid, [14.15, 5.4, 17.4, 18.6], 0.85);
        }
        Icon::Previous | Icon::Next => {
            let flip = |x| if icon == Icon::Next { x } else { 24. - x };
            polygon(
                &mut solid,
                &[(flip(4.6), 5.65), (flip(16.), 12.), (flip(4.6), 18.35)],
            );
            let a: f32 = flip(17.25);
            let b: f32 = flip(19.45);
            rounded_rect(&mut solid, [a.min(b), 5.65, a.max(b), 18.35], 0.6);
        }
        Icon::Memory => {
            rounded_rect(p, [3.25, 7.1, 20.75, 16.2], 1.55);
            rounded_rect(&mut solid, [6.7, 9.9, 10.7, 13.35], 0.55);
            rounded_rect(&mut solid, [13.3, 9.9, 17.3, 13.35], 0.55);
            for x in [6.4, 9.7, 14.3, 17.6] {
                line(p, &[(x, 16.3), (x, 18.55)]);
            }
        }
        Icon::Power => {
            polygon(
                &mut solid,
                &[
                    (13.4, 2.65),
                    (5.15, 13.7),
                    (10.95, 13.7),
                    (9.95, 21.35),
                    (18.85, 10.05),
                    (12.9, 10.05),
                ],
            );
        }
        Icon::Image => {
            rounded_rect(p, [3.6, 5.1, 20.4, 18.9], 1.8);
            solid.push_circle(8.7, 9.4, 1.45);
            line(p, &[(6.3, 15.4), (12.6, 11.7), (17.6, 15.2)]);
        }
        Icon::Clock => {
            p.push_circle(12., 12., 8.5);
            line(p, &[(12., 6.85), (12., 12.), (15.7, 13.95)]);
        }
        Icon::Music => {
            line(
                p,
                &[(8.15, 16.25), (8.15, 6.8), (18.1, 4.45), (18.1, 14.25)],
            );
            solid.push_circle(6.1, 16.65, 2.65);
            solid.push_circle(16.05, 14.65, 2.65);
        }
    }
    if let Some(outline) = outline.finish() {
        let stroke = Stroke {
            width: 1.8,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        solid.push_path(&outline.stroke(&stroke, 4.).expect("built-in stroke"));
    }
    solid.finish().expect("registered icon has a shape")
}
