//! Off-device pixel baselines for the real built-in selections, not test themes.
use super::{ClockDate, FanReading, FontSystem, Music, MusicProgress, Reading, Renderer, tiles};
use crate::{
    FOOTER, FRAME_BYTES, HEADER, HEIGHT, PIXEL_BYTES, RGBA_BYTES, Rotation, WIDTH,
    config::{Config, Preset},
    disk_capacity::{DiskSpace, DiskVolume},
    encode,
};
use image::{RgbaImage, imageops};
use std::{collections::HashSet, fmt::Write as _, fs, path::Path};

const BASELINE: &str = include_str!("../../../evidence/reference_theme_baseline.tsv");
const OUTPUT_ENV: &str = "VK_THEME_BASELINE_OUTPUT";
const FRAME: u64 = 12;

fn fixed_reading() -> Reading {
    let album = RgbaImage::from_fn(48, 48, |x, y| {
        let stripe = ((x + y) / 8) % 2 == 0;
        image::Rgba(if stripe {
            [176, 93, 48, 255]
        } else {
            [29, 53, 99, 255]
        })
    });
    Reading {
        clock: Some((21, 48, 36)),
        clock_date: ClockDate::new(2026, 12, 17, 4),
        cpu_name: "Demo Desktop CPU".into(),
        cpu_pct: Some(37),
        cpu_temp: Some(48),
        cpu_watts: Some(61),
        gpu_name: "Demo Graphics".into(),
        gpu_pct: Some(63),
        gpu_temp: Some(59),
        gpu_watts: Some(106),
        system_watts: Some(167),
        cpu_cores: Some(8),
        cpu_mhz: Some(4_200),
        gpu_mhz: Some(1_950),
        memory_clock_mhz: Some(3_200),
        memory_kind: Some("DDR4".into()),
        fans: vec![FanReading {
            id: "fixture-fan".into(),
            label: "Demo Case Fan".into(),
            rpm: Some(1_300),
            duty_pct: Some(42),
            temperature_c: Some(38),
        }],
        vram_used: Some(5 << 30),
        vram_total: Some(12 << 30),
        ram_used: Some(9 << 30),
        ram_total: Some(16 << 30),
        up: Some(440_000),
        down: Some(2_100_000),
        disk_read_bps: Some(123_000.0),
        disk_write_bps: Some(71_000.0),
        disk_volumes: vec![DiskVolume {
            letter: 'C',
            space: DiskSpace::new(480 << 30, 190 << 30),
        }],
        music: Some(Music {
            title: "Clockwork at Dusk".into(),
            artist: "Reference Ensemble".into(),
            playing: true,
            cover: album.into_raw(),
        }),
        music_progress: Some(MusicProgress {
            position_ms: 81_000,
            duration_ms: 217_000,
        }),
        trends: [
            [Some(0.2), Some(0.5), Some(0.4), Some(0.7)].into(),
            [Some(0.6), Some(0.4), Some(0.7), Some(0.5)].into(),
            [Some(0.5), Some(0.5), Some(0.6), Some(0.6)].into(),
            [Some(0.15), Some(0.65), Some(0.24), Some(0.52), Some(0.94)].into(),
        ],
        network_up_trend: [Some(0.31), Some(0.05), Some(0.49), Some(0.72), Some(0.44)].into(),
        ..Reading::default()
    }
}

fn reference_renderer() -> Renderer {
    // This is the already locked dev font, not a new shipped asset. A
    // single fixed face keeps host font availability away from the CRCs.
    let mut db = cosmic_text::fontdb::Database::new();
    db.load_font_data(epaint_default_fonts::UBUNTU_LIGHT.to_vec());
    let family = db.faces().next().expect("fixture face").families[0]
        .0
        .clone();
    db.set_sans_serif_family(family);
    Renderer::with_fonts(FontSystem::new_with_locale_and_db("en-US".into(), db))
}

fn wire_crc(pixels: &[u8], rotation: Rotation, wire: &mut [u8]) -> u32 {
    encode(pixels, wire, rotation).unwrap();
    assert_eq!(&wire[..HEADER.len()], &HEADER);
    assert_eq!(&wire[HEADER.len() + PIXEL_BYTES..], &FOOTER);
    crc32fast::hash(wire)
}

fn save_views(dir: &Path, number: usize, pixels: Vec<u8>) {
    let flat = RgbaImage::from_raw(WIDTH as u32, HEIGHT as u32, pixels).unwrap();
    flat.save(dir.join(format!("{number:02}-flat.png")))
        .unwrap();
    imageops::rotate90(&flat)
        .save(dir.join(format!("{number:02}-90.png")))
        .unwrap();
    imageops::rotate270(&flat)
        .save(dir.join(format!("{number:02}-270.png")))
        .unwrap();
}

#[test]
fn all_factory_presets_match_the_software_baseline() {
    assert_eq!((WIDTH, HEIGHT), (960, 360));
    let output = std::env::var_os(OUTPUT_ENV);
    let output = output.as_deref().map(Path::new);
    if let Some(dir) = output {
        fs::create_dir(dir).expect("choose a new screenshot output directory");
    }
    let default = Config::default();
    let references = Preset::reference_themes();
    assert_eq!(default.presets.len() + references.len(), 15);
    let reading = fixed_reading();
    let mut names = HashSet::new();
    let mut views = HashSet::new();
    let mut wire = vec![0; FRAME_BYTES];
    let mut results = String::from(
        "id\ttheme\tflip\tlayout_x_y_w_h_visible\tflat_rgba_crc32\twire90_crc32\twire270_crc32\n",
    );
    for (index, preset) in default.presets.iter().chain(&references).enumerate() {
        let mut config = default.clone();
        preset.apply(&mut config);
        config
            .validate()
            .unwrap_or_else(|error| panic!("{}: {error}", preset.name));
        assert!(
            names.insert(&preset.name),
            "duplicate name: {}",
            preset.name
        );
        assert!(
            config.background.path.is_empty(),
            "{} uses a local wallpaper",
            preset.name
        );
        assert!(
            config.cards.iter().all(|card| card.image.is_none()),
            "{} uses local art",
            preset.name
        );

        let rects = tiles(&config);
        assert_eq!(rects.len(), config.cards.len(), "{}", preset.name);
        assert!(!rects.is_empty(), "{}", preset.name);
        let mut layout = String::new();
        for (tile, card) in rects.iter().zip(&config.cards) {
            // This is the logical layout before the optional whole-screen flip.
            assert!(
                tile.w > 0
                    && tile.h > 0
                    && tile.x + tile.w <= WIDTH as u32
                    && tile.y + tile.h <= HEIGHT as u32,
                "{}: {tile:?}",
                preset.name
            );
            if !layout.is_empty() {
                layout.push(';');
            }
            write!(
                layout,
                "{},{},{},{},{}",
                tile.x,
                tile.y,
                tile.w,
                tile.h,
                u8::from(card.visible)
            )
            .unwrap();
        }
        let mut renderer = reference_renderer();
        let frame = renderer
            .render(&config, &reading, Path::new("."), FRAME)
            .to_vec();
        assert_eq!(frame.len(), RGBA_BYTES, "{}", preset.name);
        assert!(renderer.wallpaper_warning.is_none(), "{}", preset.name);
        assert!(
            frame.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 255),
            "{}: frame contract is opaque RGBA",
            preset.name
        );
        let flat = crc32fast::hash(&frame);
        assert!(
            views.insert(flat),
            "{} repeats another software screenshot",
            preset.name
        );
        let cw = wire_crc(&frame, Rotation::Cw90, &mut wire);
        let ccw = wire_crc(&frame, Rotation::Ccw90, &mut wire);
        assert_ne!(
            cw, ccw,
            "{} produced identical rotated payloads",
            preset.name
        );
        writeln!(
            results,
            "{:02}\t{}\t{}\t{layout}\t{flat:08x}\t{cw:08x}\t{ccw:08x}",
            index + 1,
            preset.name,
            u8::from(config.display.flip)
        )
        .unwrap();
        if let Some(dir) = output {
            save_views(dir, index + 1, frame);
        }
    }
    if let Some(dir) = output {
        fs::write(dir.join("reference_theme_baseline.tsv"), &results).unwrap();
    }
    // Regeneration never silently approves changed pixels. Review the new
    // images and manifest separately before intentionally updating the repo.
    assert_eq!(
        results,
        BASELINE.replace("\r\n", "\n"),
        "software baseline changed; see evidence/THEME_BASELINE.md"
    );
}
