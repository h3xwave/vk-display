//! Pure static canvas background rasterization. Configuration and wallpaper
//! precedence belong to the caller; the live renderer caches this base layer.

use tiny_skia::{
    BlendMode, Color, GradientStop, LinearGradient, Paint, PixmapMut, Point, RadialGradient, Rect,
    SpreadMode, Transform,
};

const FULL: u16 = 1_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Geometry {
    Linear { start: [u16; 2], end: [u16; 2] },
    Radial { center: [u16; 2], radius: u16 },
}

/// An opaque, two-color gradient. Color inputs are 8-bit sRGB components.
/// Coordinates are thousandths of the full canvas bounds, with the origin at
/// the top left. No repeat, alpha compositing, or color-space conversion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CanvasGradient {
    geometry: Geometry,
    colors: [[u8; 3]; 2],
}

impl CanvasGradient {
    /// Blend from `colors[0]` at `start` to `colors[1]` at `end`, along their
    /// connecting line. Each coordinate is 0–1000; the endpoints must differ.
    /// Beyond either endpoint, extend that endpoint's color.
    pub fn linear(start: [u16; 2], end: [u16; 2], colors: [[u8; 3]; 2]) -> Option<Self> {
        (in_bounds(start) && in_bounds(end) && start != end).then_some(Self {
            geometry: Geometry::Linear { start, end },
            colors,
        })
    }

    /// Blend from `colors[0]` at the center to `colors[1]` at and beyond the
    /// radius. The radius is 1–1000 thousandths of the shorter canvas side,
    /// so contours remain circular on a 960×360 display.
    pub fn radial(center: [u16; 2], radius: u16, colors: [[u8; 3]; 2]) -> Option<Self> {
        (in_bounds(center) && (1..=FULL).contains(&radius)).then_some(Self {
            geometry: Geometry::Radial { center, radius },
            colors,
        })
    }

    /// Replace the declared canvas with opaque RGBA pixels, leaving any bytes
    /// beyond its extent untouched. The caller can reuse/cache the canvas.
    pub fn fill(self, mut destination: PixmapMut<'_>) {
        let (width, height) = (destination.width(), destination.height());
        // PixmapMut accepts a buffer larger than its pixel extent. Give the
        // rasterizer only the pixel prefix so its pixel cast never sees a tail.
        let bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .expect("PixmapMut already validated its pixel extent");
        let mut destination =
            PixmapMut::from_bytes(&mut destination.data_mut()[..bytes], width, height)
                .expect("the validated pixel prefix");
        let (width, height) = (width as f32, height as f32);
        let full = f32::from(FULL);
        let point = |[x, y]: [u16; 2]| {
            Point::from_xy(width * f32::from(x) / full, height * f32::from(y) / full)
        };
        let [first, last] = self.colors.map(|[r, g, b]| Color::from_rgba8(r, g, b, 255));
        let stops = vec![GradientStop::new(0., first), GradientStop::new(1., last)];
        let identity = Transform::identity();
        let shader = match self.geometry {
            Geometry::Linear { start, end } => {
                LinearGradient::new(point(start), point(end), stops, SpreadMode::Pad, identity)
            }
            Geometry::Radial { center, radius } => {
                let center = point(center);
                let radius = width.min(height) * f32::from(radius) / full;
                RadialGradient::new(center, center, radius, stops, SpreadMode::Pad, identity)
            }
        };
        let Some(shader) = shader else {
            destination.fill(last);
            return;
        };
        // A PixmapMut always represents a nonempty destination.
        let bounds = Rect::from_xywh(0., 0., width, height).unwrap();
        let paint = Paint {
            shader,
            blend_mode: BlendMode::Source,
            anti_alias: false,
            ..Default::default()
        };
        destination.fill_rect(bounds, &paint, identity, None);
    }
}

fn in_bounds([x, y]: [u16; 2]) -> bool {
    x <= FULL && y <= FULL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HEIGHT, RGBA_BYTES, WIDTH};
    use tiny_skia::Pixmap;

    const COLORS: [[u8; 3]; 2] = [[12, 32, 80], [220, 160, 40]];

    fn display(gradient: CanvasGradient) -> Pixmap {
        let mut target = Pixmap::new(WIDTH as u32, HEIGHT as u32).unwrap();
        target.fill(Color::from_rgba8(231, 14, 173, 131));
        gradient.fill(target.as_mut());
        assert_eq!(target.data().len(), RGBA_BYTES);
        assert!(
            target
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[3] == 255)
        );
        target
    }

    fn pixel(display: &Pixmap, x: usize, y: usize) -> [u8; 4] {
        let at = (y * display.width() as usize + x) * 4;
        display.data()[at..at + 4].try_into().unwrap()
    }

    fn approx(actual: [u8; 4], expected: [u8; 4]) {
        assert!(
            actual
                .into_iter()
                .zip(expected)
                .all(|(a, b)| a.abs_diff(b) <= 1),
            "{actual:?} differs from {expected:?}",
        );
    }

    #[test]
    fn linear_uses_projected_distance_and_keeps_the_colors_beyond_the_handles() {
        let gradient = CanvasGradient::linear([250, 500], [750, 500], COLORS).unwrap();
        let frame = display(gradient);
        for y in [0, 100, HEIGHT - 1] {
            assert_eq!(pixel(&frame, 0, y), [12, 32, 80, 255]);
            approx(pixel(&frame, 360, y), [64, 64, 70, 255]);
            approx(pixel(&frame, 480, y), [116, 96, 60, 255]);
            approx(pixel(&frame, 600, y), [168, 128, 50, 255]);
            assert_eq!(pixel(&frame, WIDTH - 1, y), [220, 160, 40, 255]);
        }

        // The second coordinate grows downward. Check a corner-to-corner pass,
        // not just horizontal gradients on this particularly wide display.
        let diagonal = display(CanvasGradient::linear([0, 0], [1000, 1000], COLORS).unwrap());
        assert!(pixel(&diagonal, 0, HEIGHT - 1)[0] > pixel(&diagonal, 0, 0)[0]);
        assert!(pixel(&diagonal, WIDTH - 1, 0)[0] > pixel(&diagonal, 0, HEIGHT - 1)[0]);
        approx(pixel(&diagonal, WIDTH / 2, HEIGHT / 2), [116, 96, 60, 255]);
    }

    #[test]
    fn radial_is_circular_in_pixels_and_clamps_outside_the_radius() {
        let gradient = CanvasGradient::radial([500, 500], 400, COLORS).unwrap();
        let frame = display(gradient);
        approx(pixel(&frame, 480, 180), [12, 32, 80, 255]);
        // Radius=0.4×360=144px. Identical offsets on each axis must not
        // produce an ellipse that fills the display's aspect ratio.
        let horizontal = pixel(&frame, 551, 180);
        let vertical = pixel(&frame, 480, 251);
        assert_eq!(horizontal, vertical);
        approx(horizontal, [116, 96, 60, 255]);
        for (x, y) in [(624, 180), (480, 324), (0, 0), (959, 359)] {
            assert_eq!(pixel(&frame, x, y), [220, 160, 40, 255]);
        }

        let moved = display(CanvasGradient::radial([250, 750], 400, COLORS).unwrap());
        approx(pixel(&moved, 240, 270), [12, 32, 80, 255]);
        assert_eq!(pixel(&moved, 480, 180), [220, 160, 40, 255]);
    }

    #[test]
    fn rerender_replaces_the_destination_without_using_the_previous_fill() {
        let mut frame =
            display(CanvasGradient::radial([250, 750], 750, [[33, 177, 88]; 2]).unwrap());
        assert!(
            frame
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [33, 177, 88, 255])
        );
        let linear = CanvasGradient::linear([1000, 0], [0, 0], COLORS).unwrap();
        linear.fill(frame.as_mut());
        assert_eq!(frame.data(), display(linear).data());
        approx(pixel(&frame, 0, HEIGHT - 1), [220, 160, 40, 255]);
        approx(pixel(&frame, WIDTH - 1, 0), [12, 32, 80, 255]);
    }

    #[test]
    fn borrowed_canvas_preserves_storage_after_its_pixels() {
        let gradients = [
            CanvasGradient::linear([0, 0], [1000, 1000], COLORS).unwrap(),
            CanvasGradient::radial([250, 750], 600, COLORS).unwrap(),
        ];
        for (width, height) in [(1, 1), (7, 3)] {
            let bytes = (width * height * 4) as usize;
            for gradient in gradients {
                let mut exact = Pixmap::new(width, height).unwrap();
                gradient.fill(exact.as_mut());
                for tail in [1, 4, 7] {
                    let mut borrowed = vec![137; bytes + tail];
                    gradient.fill(PixmapMut::from_bytes(&mut borrowed, width, height).unwrap());
                    assert_eq!(&borrowed[..bytes], exact.data());
                    assert!(borrowed[bytes..].iter().all(|byte| *byte == 137));
                }
            }
        }
    }

    #[test]
    fn constructors_reject_invalid_geometry() {
        assert!(CanvasGradient::linear([501, 500], [501, 500], COLORS).is_none());
        assert!(CanvasGradient::linear([1001, 0], [1000, 0], COLORS).is_none());
        assert!(CanvasGradient::linear([0, 0], [0, 1001], COLORS).is_none());
        assert!(CanvasGradient::radial([1001, 0], 200, COLORS).is_none());
        assert!(CanvasGradient::radial([500, 500], 0, COLORS).is_none());
        assert!(CanvasGradient::radial([500, 500], 1001, COLORS).is_none());
        for radius in [1, 1000] {
            let gradient = CanvasGradient::radial([1000, 1000], radius, COLORS).unwrap();
            let _ = display(gradient);
        }
    }
}
