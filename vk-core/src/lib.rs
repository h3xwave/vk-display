#![deny(unsafe_op_in_unsafe_fn)]
pub mod app_pages;
pub mod asset_library;
pub mod calibration;
pub mod config;
pub mod diagnostics;
pub mod disk_capacity;
pub mod icons;
pub mod image_card;
pub mod ipc;
pub mod live_banner;
pub mod local_file;
pub mod local_json;
pub mod local_number;
pub mod managed_exit;
pub mod monitor;
pub mod page_rotation;
pub mod panel;
pub mod preview;
mod private_output;
mod protocol;
pub mod recovery;
pub mod spectrum;
pub mod text_font;
pub mod theme_file;
pub mod theme_package;
pub mod usb_onboarding;
pub mod video_wallpaper;
#[cfg(windows)]
pub mod windows_session;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub fn build_commit() -> Option<&'static str> {
    option_env!("VK_BUILD_COMMIT").filter(|id| valid_build_commit(id))
}
pub fn valid_build_commit(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|v| v.is_ascii_hexdigit())
}

pub mod background_gradient;
pub mod countdown;
pub mod touch_sim;

pub const WIDTH: usize = 960;
pub const HEIGHT: usize = 360;
pub const RGBA_BYTES: usize = WIDTH * HEIGHT * 4;
pub const WIRE_WIDTH: usize = HEIGHT;
pub const WIRE_HEIGHT: usize = WIDTH;
pub const PIXEL_BYTES: usize = WIDTH * HEIGHT * 2;
pub const FRAME_BYTES: usize = PIXEL_BYTES + 16;
pub const CHUNK: usize = 65_536;
pub const VID: u16 = 0x345f;
pub const PID: u16 = 0x9132;
pub const HID_IFACE: u8 = 0;
pub const BULK_IFACE: u8 = 3;
pub const BULK_EP: u8 = 4;
pub const HEADER: [u8; 8] = [0xff, 0, 0, 0, 0, 0x16, 0x83, 0xc0];
pub const FOOTER: [u8; 8] = [0xff, 0xc0, 0, 0, 0, 0, 0, 0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rotation {
    Cw90,
    Ccw90,
}

/// Input is opaque display RGB in RGBA byte order. Caller allocates both buffers once.
pub fn encode(src: &[u8], dst: &mut [u8], rotation: Rotation) -> Result<(), &'static str> {
    if src.len() != RGBA_BYTES || dst.len() != FRAME_BYTES {
        return Err("wrong RGBA or output buffer size");
    }
    dst[..8].copy_from_slice(&HEADER);
    dst[8 + PIXEL_BYTES..].copy_from_slice(&FOOTER);
    let rgb = |x: usize, y: usize| {
        let (sx, sy) = match rotation {
            Rotation::Cw90 => (y, HEIGHT - 1 - x),
            Rotation::Ccw90 => (WIDTH - 1 - y, x),
        };
        let at = (sy * WIDTH + sx) * 4;
        [src[at] as i32, src[at + 1] as i32, src[at + 2] as i32]
    };
    for (i, pair) in dst[8..8 + PIXEL_BYTES]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        let x = (2 * i) % WIRE_WIDTH;
        let y = (2 * i) / WIRE_WIDTH;
        pair.copy_from_slice(&uyvy(rgb(x, y), rgb(x + 1, y)));
    }
    Ok(())
}

fn uyvy([r0, g0, b0]: [i32; 3], [r1, g1, b1]: [i32; 3]) -> [u8; 4] {
    let y = |r, g, b| (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
    let (r, g, b) = (r0 + r1, g0 + g1, b0 + b1);
    [
        (((-38 * r - 74 * g + 112 * b + 256) >> 9) + 128) as u8,
        y(r0, g0, b0),
        (((112 * r - 94 * g - 18 * b + 256) >> 9) + 128) as u8,
        y(r1, g1, b1),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn colors() {
        assert_eq!(uyvy([0, 0, 0], [0, 0, 0]), [128, 16, 128, 16]);
        assert_eq!(uyvy([255; 3], [255; 3]), [128, 235, 128, 235]);
        assert_eq!(uyvy([255, 0, 0], [255, 0, 0]), [90, 82, 240, 82]);
        assert_eq!(uyvy([0, 255, 0], [0, 255, 0]), [54, 144, 34, 144]);
        assert_eq!(uyvy([0, 0, 255], [0, 0, 255]), [240, 41, 110, 41]);
        assert_eq!(uyvy([255, 0, 0], [0, 0, 255]), [165, 82, 175, 41]);
    }
    #[test]
    fn geometry_and_rotation() {
        let mut src = vec![0; RGBA_BYTES];
        for (i, v) in [
            (0, 17),
            (WIDTH - 1, 53),
            ((HEIGHT - 1) * WIDTH, 149),
            (WIDTH * HEIGHT - 1, 240),
        ] {
            src[i * 4..i * 4 + 3].fill(v);
        }
        let mut dst = vec![0; FRAME_BYTES];
        for (r, expected) in [
            (Rotation::Cw90, [144, 31, 222, 62]),
            (Rotation::Ccw90, [62, 222, 31, 144]),
        ] {
            encode(&src, &mut dst, r).unwrap();
            assert_eq!(&dst[..8], &HEADER);
            assert_eq!(&dst[8 + PIXEL_BYTES..], &FOOTER);
            assert_eq!(
                [
                    dst[9],
                    dst[8 + WIRE_WIDTH * 2 - 1],
                    dst[8 + (WIRE_HEIGHT - 1) * WIRE_WIDTH * 2 + 1],
                    dst[8 + PIXEL_BYTES - 1]
                ],
                expected
            );
        }
    }
    #[test]
    fn rejects_bad_sizes() {
        assert!(encode(&[], &mut [], Rotation::Cw90).is_err());
        assert!(
            encode(
                &vec![0; RGBA_BYTES],
                &mut vec![0; FRAME_BYTES - 1],
                Rotation::Cw90
            )
            .is_err()
        );
    }
}
