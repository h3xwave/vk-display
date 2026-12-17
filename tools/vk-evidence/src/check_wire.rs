//! Independently decode the CLI's BMP and check its raw wire output.
//!
//! This deliberately does not call vk-core's renderer, rotation, or wire encoder.
use std::{
    fs::{self, File},
    io::{self, ErrorKind, Read, Seek, SeekFrom},
    path::Path,
};

const WIDTH: usize = 960;
const HEIGHT: usize = 360;
const BMP_PAYLOAD: usize = WIDTH * HEIGHT * 3;
const WIRE_PAYLOAD: usize = WIDTH * HEIGHT * 2;
const PREFIX: [u8; 8] = [0xff, 0, 0, 0, 0, 0x16, 0x83, 0xc0];
const SUFFIX: [u8; 8] = [0xff, 0xc0, 0, 0, 0, 0, 0, 0];
const WIRE_LEN: usize = PREFIX.len() + WIRE_PAYLOAD + SUFFIX.len();

fn invalid(detail: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, detail.into())
}

fn open_regular(path: &Path) -> io::Result<File> {
    if !fs::metadata(path)?.is_file() {
        return Err(invalid(format!("not a regular sample: {}", path.display())));
    }
    File::open(path)
}

fn bmp(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = open_regular(path)?;
    let mut header = [0u8; 30];
    file.read_exact(&mut header)?;
    let u16_at = |i| u16::from_le_bytes([header[i], header[i + 1]]);
    let u32_at = |i| u32::from_le_bytes([header[i], header[i + 1], header[i + 2], header[i + 3]]);
    let offset = u64::from(u32_at(10));
    if &header[..2] != b"BM"
        || u32_at(18) != WIDTH as u32
        || u32_at(22) != HEIGHT as u32
        || u16_at(26) != 1
        || u16_at(28) != 24
        || offset < header.len() as u64
        || file.metadata()?.len() != offset + BMP_PAYLOAD as u64
    {
        return Err(invalid(format!("invalid preview BMP: {}", path.display())));
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut payload = vec![0; BMP_PAYLOAD];
    file.read_exact(&mut payload)?;
    Ok(payload)
}

#[derive(Clone, Copy)]
enum Rotation {
    R90,
    R270,
}

impl Rotation {
    fn degrees(self) -> u16 {
        match self {
            Self::R90 => 90,
            Self::R270 => 270,
        }
    }

    fn source(self, x: usize, y: usize) -> (usize, usize) {
        match self {
            Self::R90 => (y, HEIGHT - 1 - x),
            Self::R270 => (WIDTH - 1 - y, x),
        }
    }
}

fn pixel(bmp: &[u8], rotation: Rotation, x: usize, y: usize) -> [i32; 3] {
    let (column, row) = rotation.source(x, y);
    let i = ((HEIGHT - 1 - row) * WIDTH + column) * 3;
    // BMP files store blue, green, red for each pixel, bottom row first.
    [bmp[i + 2].into(), bmp[i + 1].into(), bmp[i].into()]
}

fn yuv_pair(a: [i32; 3], b: [i32; 3]) -> [u8; 4] {
    let luma = |[r, g, blue]: [i32; 3]| (16 + (66 * r + 129 * g + 25 * blue + 128) / 256) as u8;
    let [r, g, blue] = [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
    let cb = 128 + (-38 * r - 74 * g + 112 * blue + 256).div_euclid(512);
    let cr = 128 + (112 * r - 94 * g - 18 * blue + 256).div_euclid(512);
    [cb as u8, luma(a), cr as u8, luma(b)]
}

fn verify_wire(bmp: &[u8], rotation: Rotation, wire: &[u8]) -> io::Result<()> {
    if wire.len() != WIRE_LEN || !wire.starts_with(&PREFIX) || !wire.ends_with(&SUFFIX) {
        return Err(invalid(format!(
            "{} degrees: incorrect wire size or framing",
            rotation.degrees()
        )));
    }
    let data = &wire[PREFIX.len()..WIRE_LEN - SUFFIX.len()];
    for (i, actual) in data.as_chunks::<4>().0.iter().copied().enumerate() {
        let (x, y) = (i % (HEIGHT / 2) * 2, i / (HEIGHT / 2));
        let expected = yuv_pair(pixel(bmp, rotation, x, y), pixel(bmp, rotation, x + 1, y));
        if actual != expected {
            return Err(invalid(format!(
                "{} degrees: wire payload differs at pixel pair ({x}, {y})",
                rotation.degrees()
            )));
        }
    }
    Ok(())
}

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let dir = match args {
        [] => Path::new("evidence"),
        [arg] if arg == "--help" || arg == "-h" => {
            println!("Usage: vk-evidence check-wire [DIRECTORY]");
            return Ok(());
        }
        [directory] => Path::new(directory),
        [separator, directory] if separator == "--" => Path::new(directory),
        _ => return Err("expected at most one sample directory".into()),
    };
    verify_samples(dir).map_err(|err| format!("{}: {err}", dir.display()))
}

fn verify_samples(root: &Path) -> io::Result<()> {
    let preview = bmp(&root.join("preview-90.bmp"))?;
    for name in ["preview-270.bmp", "studio.bmp"] {
        if preview != bmp(&root.join(name))? {
            return Err(invalid(format!("preview pixel data differs in {name}")));
        }
    }
    println!("Both daemon previews and studio preview are byte-identical");
    let mut prior = None;
    for rotation in [Rotation::R90, Rotation::R270] {
        let file = open_regular(&root.join(format!("wire-{}.bin", rotation.degrees())))?;
        let mut stream = Vec::with_capacity(WIRE_LEN);
        file.take((WIRE_LEN + 1) as u64).read_to_end(&mut stream)?;
        verify_wire(&preview, rotation, &stream)?;
        println!(
            "{} degrees: 345600 pixels, all 691200 payload bytes and exact framing verified",
            rotation.degrees()
        );
        if prior.as_ref() == Some(&stream) {
            return Err(invalid("90 and 270 degree wire frames are identical"));
        }
        prior = Some(stream);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_pairs_include_negative_chroma_rounding() {
        assert_eq!(yuv_pair([0, 0, 0], [255, 255, 255]), [128, 16, 128, 235]);
        assert_eq!(yuv_pair([255, 0, 0], [255, 0, 0]), [90, 82, 240, 82]);
        assert_eq!(yuv_pair([0, 255, 0], [0, 0, 255]), [147, 144, 72, 41]);
    }

    #[test]
    fn both_rotations_use_the_expected_bmp_corners() {
        let mut rgb = vec![0; BMP_PAYLOAD];
        rgb[..3].copy_from_slice(&[32, 64, 128]);
        rgb[BMP_PAYLOAD - 3..].copy_from_slice(&[31, 63, 127]);
        assert_eq!(pixel(&rgb, Rotation::R90, 0, 0), [128, 64, 32]);
        assert_eq!(pixel(&rgb, Rotation::R270, 0, 0), [127, 63, 31]);
    }

    #[test]
    fn checks_each_payload_byte_as_well_as_framing() {
        let rgb = vec![0; BMP_PAYLOAD];
        let mut wire = Vec::from(PREFIX);
        wire.extend([128, 16, 128, 16].repeat(WIRE_PAYLOAD / 4));
        wire.extend(SUFFIX);
        verify_wire(&rgb, Rotation::R90, &wire).unwrap();
        verify_wire(&rgb, Rotation::R270, &wire).unwrap();
        wire[WIRE_LEN - 9] ^= 1;
        assert!(verify_wire(&rgb, Rotation::R90, &wire).is_err());
        wire[WIRE_LEN - 9] ^= 1;
        wire[WIRE_LEN - 1] ^= 1;
        assert!(verify_wire(&rgb, Rotation::R270, &wire).is_err());
        assert!(verify_wire(&rgb, Rotation::R270, &wire[..WIRE_LEN - 1]).is_err());
    }
}
