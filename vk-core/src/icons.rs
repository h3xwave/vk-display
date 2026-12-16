//! Original, built-in monochrome vector marks shared by Studio and the LCD renderer.
//! They require no fonts, files, SVG parser or remote assets. For example:
//!
//! ```
//! use vk_core::icons::Icon;
//! let fan = Icon::lookup("fan").unwrap();
//! let tinted = fan.raster(24, [87, 205, 188, 255]).unwrap();
//! // For egui: ColorImage::from_rgba_premultiplied([24, 24], tinted.data()).
//! assert_eq!(tinted.width(), 24);
//! ```

use crate::{config::Metric, ipc::MediaAction};
use serde::{Deserialize, Serialize};
use std::{fmt::Write, sync::OnceLock};
use tiny_skia::{FillRule, Paint, Path, PathSegment, Pixmap, Rect, Transform};

mod glyphs;
#[cfg(test)]
mod tests;

/// Every mark fits a 24 × 24 view box, centered at (12, 12), with no text baseline dependency.
pub const VIEW_BOX: f32 = 24.;
pub const MAX_RASTER_SIDE: u32 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Icon {
    Fan,
    Pump,
    Chip,
    Text,
    Disk,
    Network,
    Play,
    Pause,
    Previous,
    Next,
    Memory,
    Power,
    Clock,
    Music,
    Image,
}

impl Icon {
    /// Display order: hardware and data, then playback commands.
    pub const ALL: [Self; 15] = [
        Self::Fan,
        Self::Pump,
        Self::Chip,
        Self::Text,
        Self::Disk,
        Self::Network,
        Self::Memory,
        Self::Power,
        Self::Clock,
        Self::Music,
        Self::Image,
        Self::Play,
        Self::Pause,
        Self::Previous,
        Self::Next,
    ];

    /// Stable, language-independent key. Numeric discriminants are not a file format.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Fan => "fan",
            Self::Pump => "pump",
            Self::Chip => "chip",
            Self::Text => "text",
            Self::Disk => "disk",
            Self::Network => "network",
            Self::Play => "play",
            Self::Pause => "pause",
            Self::Previous => "previous",
            Self::Next => "next",
            Self::Memory => "memory",
            Self::Power => "power",
            Self::Clock => "clock",
            Self::Music => "music",
            Self::Image => "image",
        }
    }

    /// Short, readable label for an icon picker. A media button still needs an
    /// accessible action name in the consuming UI.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Fan => "风扇",
            Self::Pump => "水泵",
            Self::Chip => "芯片",
            Self::Text => "文本",
            Self::Disk => "硬盘",
            Self::Network => "网络",
            Self::Play => "播放",
            Self::Pause => "暂停",
            Self::Previous => "上一曲",
            Self::Next => "下一曲",
            Self::Memory => "内存",
            Self::Power => "电源",
            Self::Clock => "时钟",
            Self::Music => "音乐",
            Self::Image => "图片",
        }
    }

    pub fn lookup(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|icon| icon.key() == key)
    }

    pub const fn for_metric(metric: Metric) -> Self {
        match metric {
            Metric::Fan => Self::Fan,
            Metric::SystemPower => Self::Power,
            Metric::Cpu | Metric::Gpu => Self::Chip,
            Metric::Text => Self::Text,
            Metric::Memory => Self::Memory,
            Metric::Network => Self::Network,
            Metric::Disk => Self::Disk,
            Metric::Music | Metric::Spectrum => Self::Music,
            Metric::Clock => Self::Clock,
            Metric::Image => Self::Image,
        }
    }

    /// Select a glyph that describes a potential click, without issuing a command.
    pub const fn for_media_action(action: MediaAction, playing: bool) -> Self {
        match action {
            MediaAction::Previous => Self::Previous,
            MediaAction::Next => Self::Next,
            MediaAction::TogglePlayPause if playing => Self::Pause,
            MediaAction::TogglePlayPause => Self::Play,
        }
    }

    /// Cached filled outline using the nonzero winding rule and the 24 × 24 grid.
    /// Consumers can apply their own transform (for example, fan rotation).
    pub fn path(self) -> &'static Path {
        static PATHS: [OnceLock<Path>; Icon::ALL.len()] =
            [const { OnceLock::new() }; Icon::ALL.len()];
        PATHS[self as usize].get_or_init(|| glyphs::build(self))
    }

    /// Paint in the center of the supplied rectangle, preserving aspect ratio.
    /// The same tint, including alpha, applies to the whole icon.
    pub fn paint(self, frame: &mut Pixmap, bounds: Rect, tint: [u8; 4]) {
        self.paint_rotated(frame, bounds, tint, 0.);
    }

    /// Paint the same outline rotated about the rectangle's center.
    pub(crate) fn paint_rotated(self, frame: &mut Pixmap, bounds: Rect, tint: [u8; 4], angle: f32) {
        let side = bounds.width().min(bounds.height());
        if side <= 0. || tint[3] == 0 {
            return;
        }
        let (sin, cos) = angle.sin_cos();
        let scale = side / VIEW_BOX;
        let (sx, sy) = (cos * scale, sin * scale);
        let x = bounds.left() + (bounds.width() - side * (cos - sin)) / 2.;
        let y = bounds.top() + (bounds.height() - side * (sin + cos)) / 2.;
        let transform = Transform::from_row(sx, sy, -sy, sx, x, y);
        let mut paint = Paint::default();
        paint.set_color_rgba8(tint[0], tint[1], tint[2], tint[3]);
        frame.fill_path(self.path(), &paint, FillRule::Winding, transform, None);
    }

    /// Rasterize to transparent, premultiplied RGBA. Sizes outside 1–256
    /// return `None`, so no unbounded icon texture can be allocated.
    pub fn raster(self, side: u32, tint: [u8; 4]) -> Option<Pixmap> {
        if !(1..=MAX_RASTER_SIDE).contains(&side) {
            return None;
        }
        let mut pixels = Pixmap::new(side, side)?;
        let bounds = Rect::from_xywh(0., 0., side as f32, side as f32)?;
        self.paint(&mut pixels, bounds, tint);
        Some(pixels)
    }

    /// Produce a standalone SVG using the exact renderer outline. When
    /// embedded inline, the caller's CSS `color` supplies the icon tint.
    pub fn svg(self) -> String {
        let mut svg = String::with_capacity(256);
        write!(
            svg,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{VIEW_BOX}" height="{VIEW_BOX}" viewBox="0 0 {VIEW_BOX} {VIEW_BOX}"><path fill="currentColor" d=""#,
        )
        .unwrap();
        for segment in self.path().segments() {
            match segment {
                PathSegment::MoveTo(p) => write!(svg, "M{} {}", p.x, p.y),
                PathSegment::LineTo(p) => write!(svg, "L{} {}", p.x, p.y),
                PathSegment::QuadTo(p, q) => write!(svg, "Q{} {} {} {}", p.x, p.y, q.x, q.y),
                PathSegment::CubicTo(p, q, r) => {
                    write!(svg, "C{} {} {} {} {} {}", p.x, p.y, q.x, q.y, r.x, r.y)
                }
                PathSegment::Close => svg.write_char('Z'),
            }
            .unwrap();
        }
        svg.push_str("\"/></svg>");
        svg
    }
}
