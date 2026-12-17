use std::{collections::HashSet, path::Path};
use vk_core::{
    FOOTER, FRAME_BYTES, HEADER, HEIGHT, PIXEL_BYTES, RGBA_BYTES, Rotation, WIDTH,
    config::{Config, Display, Metric, Preset, SensorSource, Sensors},
    encode,
    monitor::{ClockDate, Reading, Renderer, tiles},
};

#[test]
fn new_references_extend_the_existing_order_without_changing_saved_profiles() {
    let references = Preset::reference_themes();
    let default = Config::default();
    let names: Vec<_> = default
        .presets
        .iter()
        .chain(&references)
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "全能监控",
            "监控 + 音乐",
            "双大卡",
            "午夜极光 Pro",
            "异形全能监控",
            "Apple 极简银白",
            "深空黑监控台",
            "桌面黑胶唱片机",
            "星尘微光",
            "纯净数字时钟",
            "暖金桌钟",
            "青岚纵列",
            "纸墨一页",
            "赤铜功耗台",
            "靛紫网潮",
        ]
    );
    assert_eq!(
        names.iter().copied().collect::<HashSet<_>>().len(),
        names.len()
    );

    for preset in &references[7..] {
        let mut profile = Config {
            display: Display {
                fps: 4,
                flip: true,
                dirty_check: false,
                clear_on_exit: false,
                blank_on_lock: true,
                blank_on_sleep: true,
                grid_snap: true,
                ..Display::default()
            },
            sensor: Sensors {
                source: SensorSource::Basic,
                interval_ms: 2_000,
                ..Sensors::default()
            },
            presets: (0..12)
                .map(|i| Preset::capture(format!("本机预设 {i}"), &default))
                .collect(),
            ..default.clone()
        };
        let mut expected = profile.clone();
        let visual = preset.visual.as_ref().unwrap();
        expected.cards.clone_from(&preset.cards);
        expected.background.clone_from(&visual.background);
        expected.display.flip = visual.flip;

        preset.apply(&mut profile);
        profile
            .validate()
            .unwrap_or_else(|error| panic!("{}: {error}", preset.name));
        assert_eq!(profile, expected);
        assert!(profile.background.path.is_empty());
        assert_eq!(profile.presets.len(), 12);
        assert!(profile.cards.iter().all(|card| {
            card.image.is_none()
                && card.disk_letter.is_none()
                && card
                    .instrument
                    .as_ref()
                    .is_none_or(|instrument| instrument.fan_id.is_none())
        }));
    }
}

#[test]
fn curated_references_render_inside_tiles_and_encode_in_both_directions() {
    let reading = Reading {
        clock: Some((21, 48, 36)),
        clock_date: ClockDate::new(2026, 12, 17, 4),
        cpu_pct: Some(37),
        cpu_name: "Demo Desktop CPU".into(),
        cpu_temp: Some(48),
        cpu_watts: Some(61),
        gpu_pct: Some(63),
        gpu_name: "Demo Graphics".into(),
        gpu_temp: Some(59),
        gpu_watts: Some(106),
        system_watts: Some(167),
        ram_used: Some(9 << 30),
        ram_total: Some(16 << 30),
        up: Some(440_000),
        down: Some(2_100_000),
        disk_read_bps: Some(123_000.0),
        disk_write_bps: Some(71_000.0),
        trends: [
            Default::default(),
            Default::default(),
            Default::default(),
            [Some(0.15), Some(0.65), Some(0.24), Some(0.52), Some(0.94)].into(),
        ],
        network_up_trend: [Some(0.31), Some(0.05), Some(0.49), Some(0.72), Some(0.44)].into(),
        ..Reading::default()
    };
    let references = Preset::reference_themes();
    let mut renderer = Renderer::new();
    let mut frames = Vec::new();
    for (preset, expected) in [
        (&references[7], &[Metric::Clock][..]),
        (
            &references[8],
            &[Metric::Cpu, Metric::Gpu, Metric::Memory, Metric::Network][..],
        ),
        (
            &references[9],
            &[Metric::Clock, Metric::Disk, Metric::Memory][..],
        ),
        (
            &references[10],
            &[Metric::Cpu, Metric::SystemPower, Metric::Gpu][..],
        ),
        (
            &references[11],
            &[Metric::Cpu, Metric::Gpu, Metric::Memory, Metric::Network][..],
        ),
    ] {
        let mut config = Config::default();
        preset.apply(&mut config);
        assert_eq!(
            config.cards.iter().map(|c| c.metric).collect::<Vec<_>>(),
            expected,
        );
        let bounds = tiles(&config);
        for (index, tile) in bounds.iter().enumerate() {
            assert!(tile.x as usize + tile.w as usize <= WIDTH);
            assert!(tile.y as usize + tile.h as usize <= HEIGHT);
            for other in &bounds[index + 1..] {
                assert!(
                    tile.x + tile.w <= other.x
                        || other.x + other.w <= tile.x
                        || tile.y + tile.h <= other.y
                        || other.y + other.h <= tile.y,
                    "{} contains overlapping tiles ({}, {}) and ({}, {})",
                    preset.name,
                    tile.x,
                    tile.y,
                    other.x,
                    other.y
                );
            }
        }

        let frame = renderer
            .render(&config, &reading, Path::new("."), 0)
            .to_vec();
        assert_eq!(frame.len(), RGBA_BYTES);
        assert!(renderer.wallpaper_warning.is_none());
        let mut background_only = config.clone();
        for card in &mut background_only.cards {
            card.visible = false;
        }
        let backdrop = renderer.render(&background_only, &reading, Path::new("."), 0);
        let mut covered = vec![false; WIDTH * HEIGHT];
        for (i, tile) in bounds.iter().enumerate() {
            let left = tile.x as usize;
            let right = (tile.x + tile.w) as usize;
            let changed = (tile.y..(tile.y + tile.h))
                .filter(|&row| {
                    let from = row as usize * WIDTH + left;
                    let to = row as usize * WIDTH + right;
                    covered[from..to].fill(true);
                    frame[(from * 4)..(to * 4)] != backdrop[(from * 4)..(to * 4)]
                })
                .count();
            assert!(changed > 20, "{} tile {i} painted", preset.name);
        }
        assert!(
            covered
                .into_iter()
                .zip(
                    frame
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(backdrop.as_chunks::<4>().0)
                )
                .all(|(inside_tile, (painted, unpainted))| inside_tile || painted == unpainted),
            "{} has no artwork spilling outside its tiles",
            preset.name
        );
        for rotation in [Rotation::Cw90, Rotation::Ccw90] {
            let mut wire = vec![0; FRAME_BYTES];
            encode(&frame, &mut wire, rotation).unwrap();
            assert_eq!(&wire[..8], &HEADER);
            assert_eq!(&wire[8 + PIXEL_BYTES..], &FOOTER);
            frames.push(wire);
        }
    }
    for (i, first) in frames.iter().enumerate() {
        assert!(frames[i + 1..].iter().all(|later| first != later));
    }
}
