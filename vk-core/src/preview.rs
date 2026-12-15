use crate::{HEIGHT, RGBA_BYTES, WIDTH};
use std::io::{self, Write};

mod safe_canvas;
pub use safe_canvas::render_safe_canvas;

/// Asymmetric landmarks reveal reversed rotation. Diagnostic pattern, not a UI mock.
pub fn test_chart(out: &mut [u8]) -> Result<(), &'static str> {
    if out.len() != RGBA_BYTES {
        return Err("wrong preview buffer size");
    }
    let bars = [
        [235, 235, 235],
        [245, 205, 35],
        [54, 205, 217],
        [43, 188, 110],
        [189, 77, 193],
        [229, 63, 67],
        [48, 87, 230],
        [12, 16, 25],
    ];
    for (i, p) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i % WIDTH, i / WIDTH);
        let rgb = if y < 225 {
            bars[x * 8 / WIDTH]
        } else if y < 290 {
            let b = (x * 255 / (WIDTH - 1)) as u8;
            [b, b, b]
        } else {
            [15, 25, 44]
        };
        let rgb = if (20..65).contains(&x) && (12..55).contains(&y) {
            if x < 30 || y > 44 { [10, 10, 14] } else { rgb }
        } else if (825..945).contains(&x) && (312..347).contains(&y) {
            if y > 334 || (x / 10) % 2 == 0 {
                [244, 96, 82]
            } else {
                rgb
            }
        } else {
            rgb
        };
        p[..3].copy_from_slice(&rgb);
        p[3] = 255;
    }
    Ok(())
}

/// An uncompressed BMP for offline inspection without image dependencies.
pub fn write_bmp(mut w: impl Write, rgba: &[u8]) -> io::Result<()> {
    if rgba.len() != RGBA_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "wrong RGBA size",
        ));
    }
    const STRIDE: usize = (WIDTH * 3).next_multiple_of(4);
    const BYTES: usize = STRIDE * HEIGHT;
    let mut h = [0u8; 54];
    h[..2].copy_from_slice(b"BM");
    let mut set = |off: usize, v: u32| h[off..off + 4].copy_from_slice(&v.to_le_bytes());
    for (off, v) in [
        (2, (BYTES + 54) as u32),
        (10, 54),
        (14, 40),
        (18, WIDTH as u32),
        (22, HEIGHT as u32),
        (26, 0x0018_0001),
        (34, BYTES as u32),
    ] {
        set(off, v);
    }
    w.write_all(&h)?;
    let mut row = [0u8; STRIDE];
    for y in (0..HEIGHT).rev() {
        for (dst, px) in row[..WIDTH * 3].as_chunks_mut::<3>().0.iter_mut().zip(
            rgba[y * WIDTH * 4..(y + 1) * WIDTH * 4]
                .as_chunks::<4>()
                .0
                .iter(),
        ) {
            dst.copy_from_slice(&[px[2], px[1], px[0]]);
        }
        w.write_all(&row)?;
    }
    Ok(())
}
