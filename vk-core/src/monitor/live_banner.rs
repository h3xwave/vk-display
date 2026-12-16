use super::{Renderer, WIDTH};
use crate::live_banner::BannerText;
use tiny_skia::{FillRule, Paint, PathBuilder, Transform};

const WIDTH_PX: u32 = 456;
const LEFT: u32 = (WIDTH as u32 - WIDTH_PX) / 2;
const TOP: u32 = 10;

impl Renderer {
    /// Returns whether a new live frame needs to be drawn.
    pub fn set_live_banner(&mut self, text: Option<BannerText>) -> bool {
        if self.live_banner == text {
            return false;
        }
        self.live_banner = text;
        true
    }

    pub(super) fn draw_live_banner(&mut self) {
        // Move, rather than copy, the same bounded text through a live frame.
        let Some(text) = self.live_banner.take() else {
            return;
        };
        let (x, y, right) = (LEFT as f32, TOP as f32, (LEFT + WIDTH_PX) as f32);
        let (r, middle, bottom) = (21., y + 21., y + 42.);
        let mut path = PathBuilder::new();
        path.move_to(x + r, y);
        path.line_to(right - r, y);
        path.quad_to(right, y, right, middle);
        path.quad_to(right, bottom, right - r, bottom);
        path.line_to(x + r, bottom);
        path.quad_to(x, bottom, x, middle);
        path.quad_to(x, y, x + r, y);
        path.close();
        let mut paint = Paint::default();
        paint.set_color_rgba8(18, 28, 47, 255);
        if let Some(path) = path.finish() {
            self.frame.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        paint.set_color_rgba8(97, 161, 255, 255);
        if let Some(dot) = PathBuilder::from_circle(x + 18., middle, 4.) {
            self.frame
                .fill_path(&dot, &paint, FillRule::Winding, Transform::identity(), None);
        }
        self.txt(
            LEFT + 31,
            TOP + 8,
            1,
            text.as_str(),
            WIDTH_PX - 49,
            [246, 250, 255, 255],
        );
        self.live_banner = Some(text);
    }
}
