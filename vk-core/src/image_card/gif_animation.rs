//! A bounded local GIF decode and playback. Only pixel data and GIF timing are used.
use super::GifSpeedBands;
use gif::{ColorOutput, DecodeOptions, DisposalMethod, MemoryLimit, Repeat};
use image::RgbaImage;
use std::{io, num::NonZeroU64, time::Duration};

pub(super) const FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_EDGE: u32 = 1024;
const MAX_FRAMES: usize = 128;
const MAX_DECODED_BYTES: usize = 8 * 1024 * 1024;

struct Frame {
    pixels: RgbaImage,
    delay: Duration,
}

pub(super) struct Animation {
    frames: Vec<Frame>,
    repeat: Repeat,
    current: usize,
    next: Option<Duration>,
    rate: Rate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Rate(u32);

impl Default for Rate {
    fn default() -> Self {
        Self::ORIGINAL
    }
}

impl Rate {
    pub(super) const ORIGINAL: Self = Self(100);

    pub(super) fn for_rpm(rpm: Option<u32>, bands: GifSpeedBands) -> Self {
        if !bands.valid() {
            return Self::ORIGINAL;
        }
        match rpm {
            Some(..1000) => Self(u32::from(bands.low_percent)),
            Some(2000..) => Self(u32::from(bands.high_percent)),
            _ => Self::ORIGINAL,
        }
    }

    fn units(self) -> u32 {
        self.0
    }
}

pub(super) fn decode(reader: impl io::Read) -> io::Result<Animation> {
    let mut options = DecodeOptions::new();
    options.set_color_output(ColorOutput::RGBA);
    options.check_frame_consistency(true);
    options.set_memory_limit(MemoryLimit::Bytes(
        NonZeroU64::new(u64::from(MAX_EDGE) * u64::from(MAX_EDGE) * 4).unwrap(),
    ));
    let mut decoder = options.read_info(reader).map_err(io::Error::other)?;
    let (w, h) = (u32::from(decoder.width()), u32::from(decoder.height()));
    if !(1..=MAX_EDGE).contains(&w) || !(1..=MAX_EDGE).contains(&h) {
        return Err(io::Error::other("GIF 长宽必须为 1–1024 像素"));
    }
    let max_frames = MAX_FRAMES.min(MAX_DECODED_BYTES / (w * h * 4) as usize);
    let stride = w as usize * 4;
    let mut canvas = RgbaImage::new(w, h);
    let mut frames = Vec::new();
    let mut any_visible = false;
    while let Some(frame) = decoder.read_next_frame().map_err(io::Error::other)? {
        if frames.len() == max_frames {
            return Err(io::Error::other("GIF 超过 128 帧或 8 MiB 的解码上限"));
        }
        let width = usize::from(frame.width) * 4;
        let height = usize::from(frame.height);
        let offset = usize::from(frame.top) * stride + usize::from(frame.left) * 4;
        if width == 0 || height == 0 || frame.buffer.len() != width * height {
            return Err(io::Error::other("GIF 含空白帧或不完整的像素数据"));
        }
        let mut pixels = canvas.clone();
        for (y, row) in frame.buffer.chunks_exact(width).enumerate() {
            let at = offset + y * stride;
            for (dst, src) in pixels.as_mut()[at..at + width]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(row.as_chunks::<4>().0)
            {
                if src[3] != 0 {
                    any_visible = true;
                    *dst = *src;
                }
            }
        }
        // Composite partial frames onto the previous canvas. Background disposal
        // clears to transparency, as in ordinary GIF viewers and PNG widgets.
        if frame.dispose != DisposalMethod::Previous {
            canvas.as_mut().copy_from_slice(pixels.as_raw());
            if frame.dispose == DisposalMethod::Background {
                for y in 0..height {
                    let at = offset + y * stride;
                    canvas.as_mut()[at..at + width].fill(0);
                }
            }
        }
        frames.push(Frame {
            pixels,
            delay: Duration::from_millis((u64::from(frame.delay) * 10).max(20)),
        });
    }
    if frames.is_empty() {
        return Err(io::Error::other("GIF 没有图片帧"));
    }
    // Keep static transparent art as a single frame so it never drives output.
    if !any_visible {
        frames.truncate(1);
    }
    Ok(Animation {
        frames,
        repeat: decoder.repeat(),
        current: 0,
        next: None,
        rate: Rate::ORIGINAL,
    })
}

impl Animation {
    pub(super) fn first(self) -> RgbaImage {
        self.frames
            .into_iter()
            .next()
            .expect("decoded frames")
            .pixels
    }

    pub(super) fn pixels(&mut self, now: Duration) -> &RgbaImage {
        if self.current == 0 && self.next.is_none() && self.frames.len() > 1 {
            self.set_deadline(now);
        }
        &self.frames[self.current].pixels
    }

    pub(super) fn next_frame(&self) -> Option<Duration> {
        self.next
    }

    pub(super) fn set_rate(&mut self, now: Duration, rate: Rate) {
        if self.rate != rate {
            // Preserve progress in the current frame. A frame already due
            // stays due, but we never advance it from a sample or control edit.
            self.next = self.next.map(|next| {
                let remaining = next.saturating_sub(now);
                now.saturating_add(remaining.saturating_mul(self.rate.units()) / rate.units())
            });
            self.rate = rate;
        }
    }

    pub(super) fn advance(&mut self, now: Duration) {
        if self.next.is_none_or(|deadline| now < deadline) {
            return;
        }
        if self.current + 1 < self.frames.len() {
            self.current += 1;
        } else {
            if let Repeat::Finite(left) = &mut self.repeat {
                *left -= 1;
            }
            self.current = 0;
        }
        // Advance at most one frame per display tick. A GIF faster than the
        // display is slowed instead of dropping frames or raising the FPS cap.
        self.set_deadline(now);
    }

    fn set_deadline(&mut self, now: Duration) {
        self.next = (self.current + 1 < self.frames.len() || self.repeat != Repeat::Finite(0))
            .then(|| {
                let delay = self.frames[self.current]
                    .delay
                    .saturating_mul(Rate::ORIGINAL.units())
                    / self.rate.units();
                now.saturating_add(delay)
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gif::{Encoder, Frame as GifFrame};

    #[test]
    fn gif_rate_rpm_boundaries_keep_legacy_defaults_and_missing_is_always_original() {
        for (rpm, percent) in [
            (None, 100),
            (Some(0), 50),
            (Some(999), 50),
            (Some(1000), 100),
            (Some(1999), 100),
            (Some(2000), 200),
            (Some(u32::MAX), 200),
        ] {
            assert_eq!(Rate::for_rpm(rpm, GifSpeedBands::default()), Rate(percent));
        }
        let custom = GifSpeedBands {
            low_percent: 25,
            high_percent: 400,
        };
        assert_eq!(Rate::for_rpm(Some(0), custom), Rate(25));
        assert_eq!(Rate::for_rpm(Some(2000), custom), Rate(400));
        assert_eq!(Rate::for_rpm(None, custom), Rate::ORIGINAL);
        assert_eq!(Rate::for_rpm(Some(1000), custom), Rate::ORIGINAL);
        let invalid = GifSpeedBands {
            low_percent: 0,
            ..custom
        };
        assert_eq!(Rate::for_rpm(Some(0), invalid), Rate::ORIGINAL);
    }
    use std::borrow::Cow;

    const PALETTE: &[u8] = &[0, 0, 0, 251, 2, 3, 3, 2, 251, 2, 251, 3];
    const CLEAR: [u8; 4] = [0; 4];
    const RED: [u8; 4] = [251, 2, 3, 255];
    const BLUE: [u8; 4] = [3, 2, 251, 255];
    const GREEN: [u8; 4] = [2, 251, 3, 255];

    fn gif_bytes(w: u16, h: u16, repeat: Option<Repeat>, frames: Vec<GifFrame<'_>>) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = Encoder::new(&mut bytes, w, h, PALETTE).unwrap();
            if let Some(repeat) = repeat {
                encoder.set_repeat(repeat).unwrap();
            }
            for frame in frames {
                encoder.write_frame(&frame).unwrap();
            }
        }
        bytes
    }

    fn patch(
        left: u16,
        pixels: &'static [u8],
        delay: u16,
        dispose: DisposalMethod,
    ) -> GifFrame<'static> {
        GifFrame {
            left,
            width: pixels.len() as u16,
            height: 1,
            delay,
            dispose,
            transparent: Some(0),
            buffer: Cow::Borrowed(pixels),
            ..Default::default()
        }
    }

    #[test]
    fn composes_transparent_and_offset_frames_with_each_disposal_mode() {
        use DisposalMethod::{Background, Keep, Previous};
        let bytes = gif_bytes(
            3,
            1,
            Some(Repeat::Finite(1)),
            vec![
                patch(0, &[1, 1, 0], 30, Keep),
                patch(1, &[2, 0], 55, Previous),
                patch(0, &[3], 0, Background),
                patch(2, &[2], 24, Keep),
            ],
        );
        let animation = decode(&*bytes).unwrap();
        let pixels: Vec<_> = animation
            .frames
            .iter()
            .map(|f| f.pixels.pixels().map(|p| p.0).collect::<Vec<_>>())
            .collect();
        assert_eq!(
            pixels,
            [
                [RED, RED, CLEAR],
                [RED, BLUE, CLEAR],
                [GREEN, RED, CLEAR],
                [CLEAR, RED, BLUE]
            ]
        );
        assert_eq!(animation.repeat, Repeat::Finite(1));
        let delays: Vec<_> = animation
            .frames
            .iter()
            .map(|f| f.delay.as_millis())
            .collect();
        assert_eq!(delays, [300, 550, 20, 240]);
    }

    #[test]
    fn gif_rate_changes_preserve_frame_progress_and_do_not_advance_without_a_tick() {
        let bytes = gif_bytes(
            1,
            1,
            None,
            vec![
                patch(0, &[1], 30, DisposalMethod::Keep),
                patch(0, &[2], 50, DisposalMethod::Keep),
            ],
        );
        let mut animation = decode(&*bytes).unwrap();
        let ms = Duration::from_millis;
        assert_eq!(animation.pixels(ms(0)).get_pixel(0, 0).0, RED);
        assert_eq!(animation.next_frame(), Some(ms(300)));
        animation.set_rate(ms(100), Rate(200));
        assert_eq!(animation.next_frame(), Some(ms(200)));
        animation.set_rate(ms(150), Rate(50));
        assert_eq!(animation.next_frame(), Some(ms(350)));
        animation.set_rate(ms(250), Rate::ORIGINAL);
        assert_eq!(animation.next_frame(), Some(ms(300)));
        animation.advance(ms(299));
        assert_eq!(animation.pixels(ms(299)).get_pixel(0, 0).0, RED);
        animation.set_rate(ms(310), Rate(200));
        assert!(animation.next_frame().unwrap() <= ms(310));
        assert_eq!(animation.pixels(ms(310)).get_pixel(0, 0).0, RED);
        animation.advance(ms(310));
        assert_eq!(animation.pixels(ms(310)).get_pixel(0, 0).0, BLUE);
        assert_eq!(animation.next_frame(), None);
        animation.set_rate(ms(500), Rate(50));
        assert_eq!(animation.next_frame(), None);
    }

    #[test]
    fn services_one_ready_frame_per_display_tick_and_holds_finite_last_frame() {
        for (repeat, visited) in [
            (None, 2),
            (Some(Repeat::Finite(1)), 4),
            (Some(Repeat::Infinite), 8),
        ] {
            let bytes = gif_bytes(
                1,
                1,
                repeat,
                vec![
                    patch(0, &[1], 25, DisposalMethod::Keep),
                    patch(0, &[2], 50, DisposalMethod::Keep),
                ],
            );
            let mut animation = decode(&*bytes).unwrap();
            let ms = Duration::from_millis;
            let mut time = ms(31);
            assert_eq!(animation.next_frame(), None, "not yet presented");
            assert_eq!(animation.pixels(time).get_pixel(0, 0).0, RED);
            for i in 0..visited - 1 {
                let delay = if i % 2 == 0 { 250 } else { 500 };
                assert_eq!(animation.next_frame(), Some(time + ms(delay)));
                animation.advance(time + ms(delay - 1));
                assert_eq!(animation.current, i % 2);
                time += ms(delay + 430);
                animation.advance(time);
                assert_eq!(animation.current, (i + 1) % 2, "no fast-forward");
            }
            if repeat != Some(Repeat::Infinite) {
                assert_eq!(animation.next_frame(), None);
                animation.advance(time + ms(60_000));
                assert_eq!(animation.pixels(time).get_pixel(0, 0).0, BLUE);
            }
        }
        let one = gif_bytes(
            1,
            1,
            Some(Repeat::Infinite),
            vec![patch(0, &[1], 30, DisposalMethod::Keep)],
        );
        let mut still = decode(&*one).unwrap();
        assert_eq!(still.pixels(Duration::ZERO).get_pixel(0, 0).0, RED);
        assert_eq!(still.next_frame(), None);
    }

    #[test]
    fn all_transparent_gif_is_static_but_later_visible_pixels_still_animate() {
        let test_gif = |second| {
            gif_bytes(
                2,
                1,
                Some(Repeat::Infinite),
                vec![
                    patch(0, &[0, 0], 20, DisposalMethod::Keep),
                    patch(1, second, 30, DisposalMethod::Keep),
                ],
            )
        };

        let mut blank = decode(&*test_gif(&[0])).unwrap();
        assert_eq!(blank.pixels(Duration::ZERO).get_pixel(1, 0).0, CLEAR);
        assert_eq!(
            blank.next_frame(),
            None,
            "fully transparent art cannot drive a deadline"
        );
        blank.advance(Duration::from_secs(1));
        assert_eq!(blank.next_frame(), None);

        let mut later = decode(&*test_gif(&[1])).unwrap();
        assert_eq!(later.pixels(Duration::ZERO).get_pixel(1, 0).0, CLEAR);
        let deadline = later.next_frame().expect("a later frame is visible");
        later.advance(deadline);
        assert_eq!(later.pixels(deadline).get_pixel(0, 0).0, CLEAR);
        assert_eq!(later.pixels(deadline).get_pixel(1, 0).0, RED);
        assert_eq!(
            later.next_frame(),
            Some(deadline + Duration::from_millis(300))
        );
    }

    #[test]
    fn rejects_truncation_and_enforces_frame_count_canvas_and_total_decode_limits() {
        let fixture = |w, h, n| {
            gif_bytes(
                w,
                h,
                None,
                (0..n)
                    .map(|_| GifFrame {
                        width: w,
                        height: h,
                        buffer: Cow::Owned(vec![1; usize::from(w) * usize::from(h)]),
                        ..Default::default()
                    })
                    .collect(),
            )
        };
        for (w, h, n, ok) in [
            (1, 1, 128, true),
            (1, 1, 129, false),
            (1024, 1024, 2, true),
            (1024, 1024, 3, false),
            (1, 1025, 1, false),
        ] {
            assert_eq!(
                decode(&*fixture(w, h, n)).is_ok(),
                ok,
                "{w}x{h} with {n} frames"
            );
        }
        let mut bytes = fixture(2, 2, 2);
        assert_eq!(bytes.pop(), Some(0x3b));
        assert!(
            decode(&*bytes).is_err(),
            "a complete first frame must not hide a truncated GIF"
        );
    }
}
