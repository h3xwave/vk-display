use super::*;
use crate::{
    WIDTH,
    config::{Card, CardPlacement, Config, Effect, Metric, random_id},
    image_card::{ImageCard, TemperatureSwap},
    monitor::{Reading, Renderer},
};
use std::path::PathBuf;

const MAIN: [u8; 4] = [240, 20, 60, 255];
const BACKUP: [u8; 4] = [0, 211, 22, 255];
const SECOND: [u8; 4] = [22, 74, 235, 255];

fn profile_pair() -> (PathBuf, PathBuf, PathBuf) {
    let parent = std::env::temp_dir().join(format!("vk-theme-graphics-{}", random_id().unwrap()));
    let source = parent.join("sender-directory");
    let clean = parent.join("clean-config");
    fs::create_dir_all(&source).unwrap();
    fs::create_dir_all(&clean).unwrap();
    (parent, source, clean)
}

fn picture(path: &str, x: u16) -> Card {
    Card {
        image: Some(ImageCard {
            path: path.into(),
            ..Default::default()
        }),
        placement: Some(CardPlacement {
            x,
            y: 60,
            width: 160,
            height: 100,
        }),
        ..Card::metric(Metric::Image)
    }
}

fn png(path: &Path, color: [u8; 4]) {
    image::RgbaImage::from_pixel(4, 2, image::Rgba(color))
        .save(path)
        .unwrap();
}

fn template(cards: Vec<Card>) -> Config {
    let mut cfg = Config {
        cards,
        ..Default::default()
    };
    cfg.background.effect = Effect::Off;
    cfg.background.dim = 0;
    cfg.background.solid = Some([8, 11, 13]);
    cfg
}

fn pixels(cfg: &Config, root: &Path, r: &Reading) -> ([u8; 4], [u8; 4]) {
    let mut renderer = Renderer::new();
    let out = renderer.render(cfg, r, root, 0).as_chunks::<4>().0;
    (out[110 * WIDTH + 130], out[110 * WIDTH + 410])
}

fn expected_private(bytes: &[u8], words: &[&str]) {
    for word in words {
        assert!(
            !bytes
                .windows(word.len())
                .any(|chunk| chunk == word.as_bytes()),
            "{word}"
        );
    }
}

#[test]
fn short_video_reference_stays_in_local_layout_not_theme() {
    const CLIP: &str = "vk-clip-1a23456789abcdef0123456789abcdef.vkwall";
    let (parent, source, clean) = profile_pair();
    let mut config = template(vec![picture(CLIP, 50)]);
    config.cards[0].image.as_mut().unwrap().tint = Some([40, 50, 60]);
    assert_eq!(config.validate().is_ok(), cfg!(windows));
    assert!(
        !config.cards[0]
            .image
            .as_ref()
            .unwrap()
            .can_pack_main_image()
    );
    let local = Preset::capture("Video component".into(), &config);
    let dest = parent.join("layout.vktheme");
    export(&dest, &source, local.clone(), &[], &[]).unwrap();
    expected_private(&fs::read(&dest).unwrap(), &[CLIP, ".vkwall"]);
    let (restored, assets) = import(&dest).unwrap().prepare(&clean).unwrap();
    assert!(assets.is_none());
    let image = restored.cards[0].image.as_ref().unwrap();
    assert!(image.path.is_empty());
    assert_eq!(image.tint, Some([40, 50, 60]));
    let forbidden = parent.join("attachment.vktheme");
    assert!(export(&forbidden, &source, local, &[0], &[]).is_err());
    assert!(!forbidden.exists());
    fs::remove_dir_all(parent).unwrap();
}

#[test]
fn only_marked_primary_png_roundtrips_on_clean_profile_not_spare_or_rule() {
    let (parent, source, clean) = profile_pair();
    let source_main = source.join("source-primary-name.png");
    png(&source_main, MAIN);
    // An ordinary PNG Author text chunk: valid on input but not in the package.
    let mut data = fs::read(&source_main).unwrap();
    let chunk = b"\x00\x00\x00!tEXtAuthor\x00fixture-author-never-share\x1f\xd1\xb4Z";
    data.splice(33..33, chunk.iter().copied());
    fs::write(&source_main, data).unwrap();
    png(&source.join("source-backup-name.png"), BACKUP);
    png(&source.join("source-second-name.png"), SECOND);
    png(&source.join("source-wall-name.png"), [8, 11, 13, 255]);
    let mut cfg = template(vec![
        picture("source-primary-name.png", 50),
        picture("source-second-name.png", 330),
        Card {
            text_template: "T #{ext.secret} · #{cpu_temp}".into(),
            placement: Some(CardPlacement {
                x: 640,
                y: 60,
                width: 230,
                height: 100,
            }),
            ..Card::metric(Metric::Text)
        },
        Card {
            disk_letter: Some('R'),
            placement: Some(CardPlacement {
                x: 640,
                y: 200,
                width: 230,
                height: 100,
            }),
            ..Card::metric(Metric::Disk)
        },
    ]);
    cfg.background.path = "source-wall-name.png".into();
    cfg.cards[0].image.as_mut().unwrap().temperature_swap = Some(TemperatureSwap {
        threshold_c: 80,
        alternate_path: "source-backup-name.png".into(),
        ..Default::default()
    });
    let hot = Reading {
        cpu_temp: Some(95),
        ..Default::default()
    };
    assert_eq!(pixels(&cfg, &source, &hot), (BACKUP, SECOND));

    let preset = Preset::capture("Local artwork".into(), &cfg);
    let plain = parent.join("default.vktheme");
    export(&plain, &source, preset.clone(), &[], &[]).unwrap();
    let bytes = fs::read(&plain).unwrap();
    assert!(bytes.starts_with(&MAGIC));
    expected_private(
        &bytes,
        &["disk_letter", "ext.secret", "source-primary-name.png"],
    );
    let (layout, wall) = import(&plain).unwrap().prepare(&clean).unwrap();
    assert!(wall.is_some());
    drop(wall);
    assert!(layout.cards[0].image.as_ref().unwrap().path.is_empty());
    assert!(layout.cards[3].disk_letter.is_none());

    let package = parent.join("selected.vktheme");
    export(&package, &source, preset, &[0], &[]).unwrap();
    let encoded = fs::read(&package).unwrap();
    assert_eq!(&encoded[..8], &MAGIC);
    expected_private(
        &encoded,
        &[
            "sender-directory",
            "source-primary-name.png",
            "source-backup-name.png",
            "source-second-name.png",
            "source-wall-name.png",
            "fixture-author-never-share",
            "ext.secret",
            "temperature_swap",
            "disk_letter",
        ],
    );
    fs::remove_dir_all(&source).unwrap();

    let (theme, pending) = import(&package).unwrap().prepare(&clean).unwrap();
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 0);
    for (index, card) in theme.cards.iter().take(2).enumerate() {
        let image = card.image.as_ref().unwrap();
        assert_eq!(image.path.starts_with("vk-theme-art-"), index == 0);
        assert!(image.temperature_swap.is_none());
    }
    let saved = pending.unwrap().save().unwrap();
    saved.keep();
    let mut receiver = Config::default();
    theme.apply(&mut receiver);
    let expected = pixels(&receiver, &clean, &hot);
    assert_eq!(expected.0, MAIN);
    assert_ne!(expected.1, SECOND);
    assert!(!receiver.cards[2].text_template.contains("ext.secret"));
    assert_eq!(receiver.cards[3].disk_letter, None);
    #[cfg(windows)]
    {
        let before = fs::read(clean.join(&receiver.cards[0].image.as_ref().unwrap().path)).unwrap();
        let (again, held) = import(&package).unwrap().prepare(&clean).unwrap();
        assert_eq!(again, theme);
        // Cancelling after the save phase must only release the reuse leases.
        drop(held.unwrap().save().unwrap());
        let (again, held) = import(&package).unwrap().prepare(&clean).unwrap();
        assert_eq!(again, theme);
        held.unwrap().save().unwrap().keep();
        assert_eq!(
            fs::read(clean.join(&receiver.cards[0].image.as_ref().unwrap().path)).unwrap(),
            before,
        );
    }
    #[cfg(not(windows))]
    {
        assert!(matches!(
            import(&package).unwrap().prepare(&clean),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists
        ));
        assert_eq!(pixels(&receiver, &clean, &hot), expected);
    }
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 2);
    assert!(clean.join(&receiver.background.path).is_file());
    fs::remove_dir_all(parent).unwrap();
}

#[test]
fn temperature_pair_shares_only_explicit_static_assets_and_replays_both_states() {
    use crate::image_card::TemperatureSensor;

    let (parent, source, clean) = profile_pair();
    let main = "private-static-primary.png";
    let backup = "private-static-alternate.png";
    png(&source.join(main), MAIN);
    png(&source.join(backup), BACKUP);
    let mut cfg = template(vec![
        picture(main, 50),
        picture("unselected-ordinary-image.png", 330),
    ]);
    cfg.cards[0].image.as_mut().unwrap().temperature_swap = Some(TemperatureSwap {
        sensor: TemperatureSensor::Gpu,
        threshold_c: 80,
        alternate_path: backup.into(),
        ..Default::default()
    });
    let profile = source.join("studio.toml");
    cfg.save(&profile).unwrap();
    let original = fs::read(&profile).unwrap();
    let preset = Preset::capture("Share a pair".into(), &cfg);
    let plain = parent.join("default.vktheme");
    let primary_only = parent.join("primary-only.vktheme");
    let explicit = parent.join("explicit-pair.vktheme");
    export(&plain, &source, preset.clone(), &[], &[]).unwrap();
    assert_eq!(&fs::read(plain).unwrap()[..8], &MAGIC);
    export(&primary_only, &source, preset.clone(), &[0], &[]).unwrap();
    assert!(
        import(&primary_only)
            .unwrap()
            .prepare(&clean)
            .unwrap()
            .0
            .cards[0]
            .image
            .as_ref()
            .unwrap()
            .temperature_swap
            .is_none()
    );
    export(&explicit, &source, preset, &[0], &[0]).unwrap();
    let raw = fs::read(&explicit).unwrap();
    expected_private(
        &raw,
        &[
            main,
            backup,
            "unselected-ordinary-image.png",
            "sender-directory",
            "ram_threshold_percent",
            "alternate_path",
            "temperature_swap",
        ],
    );
    assert_eq!(fs::read(&profile).unwrap(), original);
    fs::remove_dir_all(source).unwrap();

    let (layout, files) = import(&explicit).unwrap().prepare(&clean).unwrap();
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 0);
    let restored = layout.cards[0].image.as_ref().unwrap();
    let rule = restored.temperature_swap.as_ref().unwrap();
    assert_eq!(rule.sensor, TemperatureSensor::Gpu);
    assert_eq!(rule.threshold_c, 80);
    assert!(rule.ram_threshold_percent.is_none());
    assert!(restored.path.starts_with("vk-theme-art-"));
    assert!(rule.alternate_path.starts_with("vk-theme-art-alt-"));
    assert_ne!(restored.path, rule.alternate_path);
    assert!(layout.cards[1].image.as_ref().unwrap().path.is_empty());
    files.unwrap().save().unwrap().keep();
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 2);
    let mut receiver = Config::default();
    layout.apply(&mut receiver);
    for (gpu, expected) in [
        (None, MAIN),
        (Some(79), MAIN),
        (Some(80), BACKUP),
        (Some(81), BACKUP),
    ] {
        assert_eq!(
            pixels(
                &receiver,
                &clean,
                &Reading {
                    cpu_temp: Some(95),
                    gpu_temp: gpu,
                    ..Default::default()
                }
            )
            .0,
            expected
        );
    }
    fs::remove_file(clean.join(&rule.alternate_path)).unwrap();
    assert_eq!(
        pixels(
            &receiver,
            &clean,
            &Reading {
                gpu_temp: Some(81),
                ..Default::default()
            }
        )
        .0,
        MAIN
    );
    fs::remove_dir_all(parent).unwrap();
}

#[test]
fn unselected_unsupported_or_missing_backup_does_not_silently_change_the_package() {
    let (parent, source, clean) = profile_pair();
    png(&source.join("ordinary.png"), MAIN);
    let preset = |alternate: &str, ram_threshold_percent, load_threshold_percent| {
        let mut cfg = template(vec![picture("ordinary.png", 50)]);
        cfg.cards[0].image.as_mut().unwrap().temperature_swap = Some(TemperatureSwap {
            alternate_path: alternate.into(),
            ram_threshold_percent,
            load_threshold_percent,
            ..Default::default()
        });
        Preset::capture("Choice boundaries".into(), &cfg)
    };
    let output = parent.join("choice.vktheme");
    let not_here = preset("missing.png", None, None);
    assert!(export(&output, &source, not_here.clone(), &[], &[0]).is_err());
    assert!(export(&output, &source, not_here.clone(), &[0], &[0]).is_err());
    assert!(!output.exists());
    export(&output, &source, not_here, &[0], &[]).unwrap();
    assert!(
        import(&output).unwrap().prepare(&clean).unwrap().0.cards[0]
            .image
            .as_ref()
            .unwrap()
            .temperature_swap
            .is_none()
    );
    let incumbent = fs::read(&output).unwrap();
    png(&source.join("present.png"), BACKUP);
    let missing_output = parent.join("must-not-publish.vktheme");
    for (blocked, eligible) in [
        (preset("present.png", Some(60), None), false),
        (preset("present.png", None, Some(60)), false),
        (preset("unavailable.gif", None, None), false),
        (preset("missing.png", None, None), true),
    ] {
        assert_eq!(
            blocked.cards[0]
                .image
                .as_ref()
                .unwrap()
                .shareable_temperature_backup()
                .is_some(),
            eligible
        );
        assert!(export(&missing_output, &source, blocked.clone(), &[0], &[0]).is_err());
        assert!(!missing_output.exists());
        assert!(export(&output, &source, blocked, &[0], &[0]).is_err());
        assert_eq!(fs::read(&output).unwrap(), incumbent);
    }

    let load_primary = parent.join("load-primary-only.vktheme");
    export(
        &load_primary,
        &source,
        preset("present.png", None, Some(60)),
        &[0],
        &[],
    )
    .unwrap();
    expected_private(
        &fs::read(&load_primary).unwrap(),
        &[
            "ordinary.png",
            "present.png",
            "temperature_swap",
            "load_threshold_percent",
        ],
    );
    let layout = import(&load_primary).unwrap().prepare(&clean).unwrap().0;
    assert!(
        layout.cards[0]
            .image
            .as_ref()
            .unwrap()
            .temperature_swap
            .is_none()
    );
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 0);
    fs::remove_dir_all(parent).unwrap();
}

#[test]
fn only_selected_gif_main_roundtrips_without_source_and_plays_at_original_speed() {
    use crate::{config::FanRole, image_card::GifSpeedBands};
    use std::{borrow::Cow, time::Duration};

    let (parent, source, clean) = profile_pair();
    let filename = "sender-private-animation.GiF";
    let mut encoder = gif::Encoder::new(
        Vec::new(),
        2,
        1,
        &[MAIN[0], MAIN[1], MAIN[2], SECOND[0], SECOND[1], SECOND[2]],
    )
    .unwrap();
    encoder.set_repeat(gif::Repeat::Finite(1)).unwrap();
    encoder
        .write_raw_extension(
            gif::AnyExtension(gif::Extension::Comment as u8),
            &[b"fixture-graphic-creator"],
        )
        .unwrap();
    for (delay, colors) in [(7, [0, 0]), (11, [1, 1])] {
        encoder
            .write_frame(&gif::Frame {
                width: 2,
                height: 1,
                delay,
                buffer: Cow::Borrowed(&colors),
                ..Default::default()
            })
            .unwrap();
    }
    fs::write(source.join(filename), encoder.into_inner().unwrap()).unwrap();
    let mut cfg = template(vec![
        picture(filename, 50),
        picture("unselected-original.gif", 330),
    ]);
    let image = cfg.cards[0].image.as_mut().unwrap();
    image.gif_speed_role = Some(FanRole::Cpu);
    image.gif_speed_bands = Some(GifSpeedBands {
        low_percent: 40,
        high_percent: 350,
    });
    let profile = source.join("studio.toml");
    cfg.save(&profile).unwrap();
    let unchanged = fs::read(&profile).unwrap();
    let preset = Preset::capture("Portable GIF".into(), &cfg);

    let plain = parent.join("unselected.vktheme");
    export(&plain, &source, preset.clone(), &[], &[]).unwrap();
    let (layout, pending) = import(&plain).unwrap().prepare(&clean).unwrap();
    assert!(pending.is_none());
    assert!(layout.cards[0].image.as_ref().unwrap().path.is_empty());

    let package = parent.join("selected.vktheme");
    export(&package, &source, preset.clone(), &[0], &[]).unwrap();
    let encoded = fs::read(&package).unwrap();
    assert_eq!(&encoded[..8], &MAGIC);
    expected_private(
        &encoded,
        &[
            filename,
            "unselected-original.gif",
            "fixture-graphic-creator",
            "sender-directory",
            "gif_speed_role",
            "gif_speed_bands",
        ],
    );
    assert_eq!(fs::read(&profile).unwrap(), unchanged);
    fs::remove_dir_all(source).unwrap();

    let (layout, pending) = import(&package).unwrap().prepare(&clean).unwrap();
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 0);
    let restored = layout.cards[0].image.as_ref().unwrap();
    assert!(restored.path.starts_with("vk-theme-art-") && restored.path.ends_with(".gif"));
    assert!(restored.gif_speed_role.is_none() && restored.gif_speed_bands.is_none());
    assert!(layout.cards[1].image.as_ref().unwrap().path.is_empty());
    pending.unwrap().save().unwrap().keep();
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 1);

    let mut receiver = Config::default();
    layout.apply(&mut receiver);
    let mut renderer = Renderer::new();
    let reading = Reading::default();
    for (ms, expected, next) in [
        (0, MAIN, Some(70)),
        (69, MAIN, Some(70)),
        (70, SECOND, Some(180)),
        (180, MAIN, Some(250)),
        (250, SECOND, None),
    ] {
        renderer.set_image_time(Duration::from_millis(ms), true);
        let pixels = renderer
            .render_live(&receiver, &reading, &clean, 0, 0, None)
            .as_chunks::<4>()
            .0;
        assert_eq!(pixels[110 * WIDTH + 130], expected, "at {ms} ms");
        assert_eq!(renderer.next_image_frame(), next.map(Duration::from_millis));
    }
    fs::remove_dir_all(parent).unwrap();
}

#[test]
fn picture_tint_and_clip_roundtrip_with_and_without_shared_artwork() {
    let (parent, source, clean) = profile_pair();
    let filename = "local-original-tint-test.png";
    png(&source.join(filename), MAIN);
    let mut config = template(vec![picture(filename, 50)]);
    let color = [41, 84, 235];
    let image = config.cards[0].image.as_mut().unwrap();
    image.tint = Some(color);
    image.rounded_clip = true;
    image.scale = 200;
    let roundtrip: Config = toml::from_str(&config.to_toml().unwrap()).unwrap();
    assert_eq!(roundtrip.cards, config.cards);
    let legacy_json = r#"{"path":"ordinary.png","scale":100,"opacity":100}"#;
    let mut legacy: ImageCard = serde_json::from_str(legacy_json).unwrap();
    assert!(legacy.tint.is_none() && !legacy.rounded_clip);
    assert_eq!(serde_json::to_string(&legacy).unwrap(), legacy_json);
    legacy.rounded_clip = true;
    assert!(
        serde_json::to_string(&legacy)
            .unwrap()
            .contains("rounded_clip")
    );
    legacy.rounded_clip = false;
    assert_eq!(serde_json::to_string(&legacy).unwrap(), legacy_json);

    let preset = Preset::capture("Portable colors".into(), &config);
    let plain = parent.join("visual.vktheme");
    let with_art = parent.join("visual-art.vktheme");
    export(&plain, &source, preset.clone(), &[], &[]).unwrap();
    export(&with_art, &source, preset, &[0], &[]).unwrap();
    for file in [&plain, &with_art] {
        expected_private(&fs::read(file).unwrap(), &[filename, "sender-directory"]);
    }
    let (layout, assets) = import(&plain).unwrap().prepare(&clean).unwrap();
    assert!(assets.is_none());
    let image = layout.cards[0].image.as_ref().unwrap();
    assert!(image.path.is_empty());
    assert_eq!(image.tint, Some(color));
    assert!(image.rounded_clip);
    fs::remove_dir_all(source).unwrap();
    let (restored, write) = import(&with_art).unwrap().prepare(&clean).unwrap();
    let image = restored.cards[0].image.as_ref().unwrap();
    assert!(image.path.starts_with("vk-theme-art-"));
    assert_eq!(image.tint, Some(color));
    assert!(image.rounded_clip);
    write.unwrap().save().unwrap().keep();
    assert_eq!(
        image::open(clean.join(&image.path))
            .unwrap()
            .into_rgba8()
            .get_pixel(0, 0)
            .0,
        MAIN
    );
    let mut config = Config::default();
    restored.apply(&mut config);
    let mut renderer = Renderer::new();
    let samples = |renderer: &mut Renderer, config: &Config| {
        let out = renderer
            .render(config, &Reading::default(), &clean, 0)
            .as_chunks::<4>()
            .0;
        [out[110 * WIDTH + 130], out[60 * WIDTH + 50]]
    };
    let tinted = [41, 84, 235, 255];
    assert_eq!(samples(&mut renderer, &config), [tinted, [8, 11, 13, 255]]);
    config.cards[0].image.as_mut().unwrap().rounded_clip = false;
    assert_eq!(samples(&mut renderer, &config), [tinted; 2]);
    fs::remove_dir_all(parent).unwrap();
}

#[test]
fn picture_ellipse_roundtrips_without_packaging_local_source_by_default() {
    let (parent, source, clean) = profile_pair();
    let filename = "original-ellipse.png";
    png(&source.join(filename), MAIN);
    let mut cfg = template(vec![picture(filename, 50)]);
    let image = cfg.cards[0].image.as_mut().unwrap();
    let old = serde_json::to_string(image).unwrap();
    assert!(!old.contains("ellipse_clip"));
    image.rounded_clip = true;
    let round = serde_json::to_string(image).unwrap();
    assert!(round.contains("rounded_clip") && !round.contains("ellipse_clip"));
    image.ellipse_clip = true;
    assert!(cfg.validate().is_err());
    cfg.cards[0].image.as_mut().unwrap().rounded_clip = false;
    assert!(cfg.validate().is_ok());
    let preset = Preset::capture("Ellipse".into(), &cfg);
    for (name, selection) in [("plain.vktheme", &[][..]), ("picture.vktheme", &[0][..])] {
        let path = parent.join(name);
        export(&path, &source, preset.clone(), selection, &[]).unwrap();
        expected_private(&fs::read(&path).unwrap(), &[filename, "sender-directory"]);
        let (loaded, assets) = import(&path).unwrap().prepare(&clean).unwrap();
        let image = loaded.cards[0].image.as_ref().unwrap();
        assert!(image.ellipse_clip && !image.rounded_clip);
        assert_eq!(image.path.is_empty(), selection.is_empty());
        assert_eq!(assets.is_none(), selection.is_empty());
    }
    fs::remove_dir_all(parent).unwrap();
}

#[test]
fn ordinary_late_collision_or_cancellation_leaves_no_partial_theme_assets() {
    let (parent, source, clean) = profile_pair();
    png(&source.join("one.png"), MAIN);
    png(&source.join("two.png"), SECOND);
    let cfg = template(vec![picture("one.png", 50), picture("two.png", 330)]);
    let preset = Preset::capture("Two pictures".into(), &cfg);
    let package = parent.join("two.vktheme");
    export(&package, &source, preset, &[0, 1], &[]).unwrap();
    let (layout, assets) = import(&package).unwrap().prepare(&clean).unwrap();
    let dest = |n: usize| clean.join(&layout.cards[n].image.as_ref().unwrap().path);
    fs::write(dest(1), b"an ordinary file from another save").unwrap();
    assert!(assets.unwrap().save().is_err());
    assert!(!dest(0).exists());
    assert_eq!(
        fs::read(dest(1)).unwrap(),
        b"an ordinary file from another save"
    );

    fs::remove_file(dest(1)).unwrap();
    let (_, assets) = import(&package).unwrap().prepare(&clean).unwrap();
    let staged = assets.unwrap().save().unwrap();
    assert!(dest(0).is_file() && dest(1).is_file());
    drop(staged);
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 0);
    fs::remove_dir_all(parent).unwrap();
}

#[test]
fn invalid_selected_file_and_incomplete_package_do_not_create_a_partial_output() {
    let (parent, source, clean) = profile_pair();
    png(&source.join("fine.png"), MAIN);
    fs::write(source.join("damaged.png"), b"ordinary damaged PNG").unwrap();
    let make = |second| {
        Preset::capture(
            "Pictures".into(),
            &template(vec![picture("fine.png", 50), picture(second, 330)]),
        )
    };
    let path = parent.join("invalid.vktheme");
    assert!(export(&path, &source, make("damaged.png"), &[0, 1], &[]).is_err());
    fs::write(source.join("incomplete.gif"), b"GIF89a").unwrap();
    assert!(export(&path, &source, make("incomplete.gif"), &[1], &[]).is_err());
    assert!(!path.exists());
    let animation = b"\x89PNG\x0d\x0a\x1a\x0a\x00\x00\x00\x0dIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90wS\xde\x00\x00\x00\x08acTL\x00\x00\x00\x02\x00\x00\x00\x00\xf3\x8d\x93p\x00\x00\x00\x1afcTL\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x01\x00\x05\x00\x00Q#w\xed\x00\x00\x00\x0cIDATx\x9cc\xf8\xcf\xc0\x00\x00\x03\x01\x01\x00\xc9\xfe\x92\xef\x00\x00\x00\x1afcTL\x00\x00\x00\x01\x00\x00\x00\x01\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x01\x00\x05\x00\x00\xcaP\x9d9\x00\x00\x00\x10fdAT\x00\x00\x00\x02x\x9cc`\xf8\xcf\x00\x00\x02\x02\x01\x00\x1b?\xae`\x00\x00\x00\x00IEND\xaeB`\x82";
    fs::write(source.join("animated.png"), animation).unwrap();
    let error = export(&path, &source, make("animated.png"), &[1], &[]).unwrap_err();
    assert!(error.to_string().contains("APNG"), "{error}");
    assert!(!path.exists());
    export(&path, &source, make("damaged.png"), &[0], &[]).unwrap();
    let mut bytes = fs::read(&path).unwrap();
    bytes.pop();
    fs::write(&path, bytes).unwrap();
    assert!(import(&path).is_err());
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 0);
    fs::remove_dir_all(parent).unwrap();
}

#[test]
fn export_write_failure_rolls_back_and_existing_destination_is_not_replaced() {
    let (parent, _, clean) = profile_pair();
    let output = clean.join("ordinary.vktheme");
    let error = portable::commit_export(&output, |file| {
        file.write_all(b"start of an ordinary package")?;
        Err(io::Error::other("fixture: writer could not finish"))
    })
    .unwrap_err();
    assert!(error.to_string().contains("writer could not finish"));
    assert!(!output.exists());
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 0);

    portable::commit_export(&output, |file| file.write_all(b"complete theme file")).unwrap();
    assert_eq!(fs::read(&output).unwrap(), b"complete theme file");
    assert!(portable::commit_export(&output, |file| file.write_all(b"another theme")).is_err());
    assert_eq!(fs::read(&output).unwrap(), b"complete theme file");
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 1);
    fs::remove_dir_all(parent).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_clean_profile_restores_the_selected_vector_as_a_real_svg() {
    let (parent, source, clean) = profile_pair();
    fs::write(
        source.join("sender-outline.svg"),
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="8">
          <title>fixture-author-vector</title>
          <path id="fixture-vector-layer" fill="red" d="M0 0H8V8H0Z"/>
        </svg>"#,
    )
    .unwrap();
    let cfg = template(vec![picture("sender-outline.svg", 50)]);
    let expected = pixels(&cfg, &source, &Reading::default());
    let pkg = parent.join("vectors.vktheme");
    export(
        &pkg,
        &source,
        Preset::capture("Outlines".into(), &cfg),
        &[0],
        &[],
    )
    .unwrap();
    expected_private(
        &fs::read(&pkg).unwrap(),
        &[
            "sender-outline.svg",
            "fixture-author-vector",
            "fixture-vector-layer",
        ],
    );
    fs::remove_dir_all(source).unwrap();
    let (restored, asset) = import(&pkg).unwrap().prepare(&clean).unwrap();
    let name = &restored.cards[0].image.as_ref().unwrap().path;
    assert!(name.starts_with("vk-theme-art-") && name.ends_with(".svg"));
    asset.unwrap().save().unwrap().keep();
    assert!(
        fs::read_to_string(clean.join(name))
            .unwrap()
            .contains("<path")
    );
    let mut cfg = Config::default();
    restored.apply(&mut cfg);
    assert_eq!(pixels(&cfg, &clean, &Reading::default()), expected);
    fs::remove_dir_all(parent).unwrap();
}

#[cfg(target_os = "linux")]
mod local_output {
    use super::*;
    use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt, process::CommandExt};
    use std::process::Command;

    fn snapshot() -> Preset {
        Preset::capture(
            "Synthetic".into(),
            &template(vec![picture("primary.png", 50)]),
        )
    }

    #[test]
    fn export_keeps_umask_without_creating_a_staging_subdirectory() {
        const SOURCE: &str = "VK_TEST_SYNTHETIC_THEME_SOURCE";
        const TEST: &str = "theme_package::portable_tests::local_output::export_keeps_umask_without_creating_a_staging_subdirectory";
        if let Some(source) = std::env::var_os(SOURCE) {
            export(
                Path::new("copy.vktheme"),
                Path::new(&source),
                snapshot(),
                &[0],
                &[],
            )
            .unwrap();
            return;
        }
        let (parent, source, clean) = profile_pair();
        png(&source.join("primary.png"), MAIN);
        for (mask, mode) in [(0o177, 0o600), (0o277, 0o400), (0o777, 0)] {
            let directory = clean.join(format!("mode-{mask:o}"));
            fs::create_dir(&directory).unwrap();
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", TEST])
                .current_dir(&directory)
                .env(SOURCE, &source);
            // SAFETY: the pre-exec hook makes only the child umask syscall.
            unsafe {
                command.pre_exec(move || {
                    rustix::process::umask(rustix::fs::Mode::from_raw_mode(mask));
                    Ok(())
                });
            }
            let result = command.output().unwrap();
            assert!(result.status.success(), "{result:?}");
            assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
            let destination = directory.join("copy.vktheme");
            let metadata = fs::metadata(&destination).unwrap();
            assert_eq!(metadata.permissions().mode() & 0o777, mode);
            assert!(metadata.len() > 32);
            if mode != 0 {
                assert_eq!(&fs::read(destination).unwrap()[..8], &MAGIC);
            }
        }
        fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn export_uses_a_short_staging_name_in_a_deep_writable_directory() {
        let (parent, source, clean) = profile_pair();
        png(&source.join("primary.png"), MAIN);
        let mut directory = fs::canonicalize(&clean).unwrap();
        while directory.as_os_str().as_bytes().len() < 4070 {
            let count = (4069 - directory.as_os_str().as_bytes().len()).min(180);
            if count == 0 {
                break;
            }
            directory.push("p".repeat(count));
            fs::create_dir(&directory).unwrap();
        }
        let output = directory.join("copy.vktheme");
        // A regular write-and-search directory needs no listing permission.
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o300)).unwrap();
        let written = export(&output, &source, snapshot(), &[0], &[]);
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
        written.unwrap();
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
        assert_eq!(&fs::read(&output).unwrap()[..8], &MAGIC);
        assert!(import(&output).is_ok());
        fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn export_still_accepts_ordinary_alternate_destination_spellings() {
        use std::os::unix::fs::symlink;
        let (parent, source, clean) = profile_pair();
        png(&source.join("primary.png"), MAIN);
        let alias = parent.join("chosen-folder-link");
        symlink(&clean, &alias).unwrap();
        let linked = alias.join("linked.vktheme");
        export(&linked, &source, snapshot(), &[0], &[]).unwrap();
        let through_parent = source
            .join("..")
            .join("clean-config")
            .join("parent.vktheme");
        export(&through_parent, &source, snapshot(), &[0], &[]).unwrap();
        assert_eq!(fs::read_dir(&clean).unwrap().count(), 2);
        assert_eq!(fs::read(linked).unwrap(), fs::read(through_parent).unwrap());
        fs::remove_dir_all(parent).unwrap();
    }
}

fn with_text() -> Preset {
    let cfg = template(vec![Card {
        text_template: "CPU 12345".into(),
        ..Card::metric(Metric::Text)
    }]);
    Preset::capture("Display".into(), &cfg)
}

#[test]
fn font_opt_in_is_transactional_and_reopens_without_the_source() {
    let (parent, source, clean) = profile_pair();
    let path = parent.join("selected.vktheme");
    let original = source.join("sender-private-face-name.ttf");
    let data = epaint_default_fonts::HACK_REGULAR;
    fs::write(&original, data).unwrap();
    let preset = with_text();
    export_with_font(
        &path,
        &source,
        preset.clone(),
        &[],
        &[],
        Some(FontSource::Local(original.clone())),
    )
    .unwrap();
    let packed = fs::read(&path).unwrap();
    assert!(packed.starts_with(&MAGIC));
    assert!(packed.ends_with(data));
    expected_private(
        &packed,
        &[
            "sender-directory",
            "sender-private-face-name.ttf",
            "theme_font",
        ],
    );
    fs::remove_file(&original).unwrap();
    let (restored, pending) = import(&path).unwrap().prepare(&clean).unwrap();
    assert_ne!(restored, preset);
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 0);
    let mut applied = Config::default();
    restored.apply(&mut applied);
    let id = applied.theme_font.unwrap();
    let held = pending.unwrap().save().unwrap();
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 1);
    drop(held);
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 0);
    let (again, pending) = import(&path).unwrap().prepare(&clean).unwrap();
    assert_eq!(restored, again);
    pending.unwrap().save().unwrap().keep();

    let (same, reuse) = import(&path).unwrap().prepare(&clean).unwrap();
    assert_eq!(same, restored);
    if let Some(files) = reuse {
        files.save().unwrap().keep();
    }
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 1);
    assert!(verify_portable(&restored).is_err());
    assert!(
        export_with_font(
            &parent.join("stale.vktheme"),
            &clean,
            preset.clone(),
            &[],
            &[],
            Some(FontSource::Current(id))
        )
        .is_err()
    );
    applied.presets = vec![restored.clone()];
    let cfg_path = clean.join("settings.toml");
    fs::write(&cfg_path, applied.to_toml().unwrap()).unwrap();
    let reopened = Config::load(&cfg_path).unwrap();
    assert_eq!(reopened, applied);
    assert_eq!(Preset::capture("Display".into(), &reopened), restored);
    let mut renderer = Renderer::new();
    let reading = Reading::default();
    let default = renderer.render(&reopened, &reading, &clean, 0).to_vec();
    let font = reopened
        .theme_font
        .unwrap()
        .load(&clean, renderer.text_font_locale().into())
        .unwrap();
    renderer.set_theme_font(Some((id, font)));
    assert_ne!(renderer.render(&reopened, &reading, &clean, 0), default);
    let mut without = reopened.clone();
    without.theme_font = None;
    assert_eq!(renderer.render(&without, &reading, &clean, 0), default);
    let resend = parent.join("reshared.vktheme");
    export_with_font(
        &resend,
        &clean,
        restored.clone(),
        &[],
        &[],
        Some(FontSource::Current(id)),
    )
    .unwrap();
    assert_eq!(fs::read(&resend).unwrap(), packed);

    // A dangling managed reference must not make layout-only export read
    // any local file, nor let a replacement become the earlier font.
    let font = fs::read_dir(&clean)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().unwrap() == "ttf")
        .unwrap();
    fs::write(&font, epaint_default_fonts::UBUNTU_LIGHT).unwrap();
    assert!(id.load(&clean, "en".into()).is_err());
    assert!(import(&path).unwrap().prepare(&clean).is_err());
    assert_eq!(fs::read(&font).unwrap(), epaint_default_fonts::UBUNTU_LIGHT);
    let plain = parent.join("plain.vktheme");
    export(&plain, &clean, restored, &[], &[]).unwrap();
    let (layout, assets) = import(&plain).unwrap().prepare(&clean).unwrap();
    assert!(assets.is_none());
    assert_eq!(layout, preset);
    assert!(!fs::read(&plain).unwrap().ends_with(data));
    layout.apply(&mut applied);
    assert!(applied.theme_font.is_none());
    fs::remove_dir_all(parent).unwrap();
}

#[test]
fn theme_font_and_images_share_a_single_commit_or_rollback() {
    let (parent, source, clean) = profile_pair();
    let path = parent.join("mixed.vktheme");
    let font = source.join("face.ttf");
    fs::write(&font, epaint_default_fonts::HACK_REGULAR).unwrap();
    png(&source.join("wallpaper.png"), BACKUP);
    png(&source.join("badge.png"), MAIN);
    let mut cfg = template(vec![
        picture("badge.png", 50),
        Card {
            text_template: "CPU 12345".into(),
            ..Card::metric(Metric::Text)
        },
    ]);
    cfg.background.path = "wallpaper.png".into();
    export_with_font(
        &path,
        &source,
        Preset::capture("mixed".into(), &cfg),
        &[0],
        &[],
        Some(FontSource::Local(font)),
    )
    .unwrap();
    let (mixed, files) = import(&path).unwrap().prepare(&clean).unwrap();
    let saved = files.unwrap().save().unwrap();
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 3);
    drop(saved);
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 0);
    let (same, files) = import(&path).unwrap().prepare(&clean).unwrap();
    assert_eq!(mixed, same);
    files.unwrap().save().unwrap().keep();
    let mut applied = Config::default();
    mixed.apply(&mut applied);
    assert!(
        applied
            .theme_font
            .unwrap()
            .load(&clean, "en".into())
            .is_ok()
    );
    assert!(clean.join(applied.background.path).is_file());
    assert!(
        clean
            .join(&applied.cards[0].image.as_ref().unwrap().path)
            .is_file()
    );
    fs::remove_dir_all(parent).unwrap();
}

#[test]
fn shareable_font_requires_outline_installable_permission_and_a_text_card() {
    let (parent, source, clean) = profile_pair();
    let path = parent.join("font.vktheme");
    let original = source.join("font.ttf");
    let preset = with_text();
    let export_face = |p| {
        export_with_font(
            &path,
            &source,
            p,
            &[],
            &[],
            Some(FontSource::Local(original.clone())),
        )
    };
    let data = epaint_default_fonts::HACK_REGULAR;
    let os2 = cosmic_text::ttf_parser::Face::parse(data, 0)
        .unwrap()
        .raw_face()
        .table(cosmic_text::ttf_parser::Tag::from_bytes(b"OS/2"))
        .unwrap();
    let offset = os2.as_ptr() as usize - data.as_ptr() as usize + 8;
    let mut bytes = data.to_vec();
    for flags in [2u16, 4, 8, 0x0200, 0x0102, 0x1000] {
        bytes[offset..offset + 2].copy_from_slice(&flags.to_be_bytes());
        fs::write(&original, &bytes).unwrap();
        assert!(export_face(preset.clone()).is_err());
        assert!(!path.exists());
    }
    fs::write(&original, b"not a font").unwrap();
    assert!(export_face(preset.clone()).is_err());
    fs::write(&original, data).unwrap();
    assert!(export_face(Preset::midnight_aurora()).is_err());
    export_face(preset).unwrap();
    let pristine = fs::read(&path).unwrap();
    let mut raw = pristine.clone();
    let start = raw.len() - data.len();
    // Import validates the same gate before any local stage can be reserved.
    raw[start + offset + 1] = 4;
    fs::write(&path, &raw).unwrap();
    assert!(import(&path).is_err());
    let mut raw = pristine.clone();
    raw[start - 4..start].copy_from_slice(&u32::MAX.to_le_bytes());
    fs::write(&path, &raw).unwrap();
    assert!(import(&path).is_err());
    let mut raw = pristine.clone();
    raw[start - 7] = 2;
    raw.extend_from_slice(&pristine[start - 6..]);
    fs::write(&path, &raw).unwrap();
    assert!(import(&path).is_err());
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 0);
    fs::remove_dir_all(parent).unwrap();
}
