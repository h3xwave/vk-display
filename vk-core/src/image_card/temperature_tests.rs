use super::*;
use crate::{
    config::{Card, CardPlacement, Config, Effect, Metric, Preset, random_id},
    monitor::{Renderer, visible_reading_changed},
    theme_file, theme_package,
};

const MAIN: [u8; 4] = [245, 20, 7, 255];
const HOT: [u8; 4] = [4, 58, 239, 255];
const NEW: [u8; 4] = [132, 240, 88, 255];

fn workspace() -> PathBuf {
    let root = std::env::temp_dir().join(format!("vk-png-condition-{}", random_id().unwrap()));
    std::fs::create_dir(&root).unwrap();
    root
}

fn save(root: &Path, name: &str, color: [u8; 4]) {
    RgbaImage::from_pixel(4, 2, image::Rgba(color))
        .save(root.join(name))
        .unwrap();
}

fn settings() -> Config {
    let mut cfg = Config {
        cards: vec![Card {
            image: Some(ImageCard {
                path: "main.png".into(),
                temperature_swap: Some(TemperatureSwap {
                    sensor: TemperatureSensor::Cpu,
                    threshold_c: 80,
                    alternate_path: "alternate.png".into(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            placement: Some(CardPlacement {
                x: 50,
                y: 60,
                width: 160,
                height: 100,
            }),
            ..Card::metric(Metric::Image)
        }],
        ..Default::default()
    };
    cfg.background.effect = Effect::Off;
    cfg
}

fn picture(cfg: &Config) -> &ImageCard {
    cfg.cards[0].image.as_ref().unwrap()
}

fn picture_mut(cfg: &mut Config) -> &mut ImageCard {
    cfg.cards[0].image.as_mut().unwrap()
}

fn reading(cpu: Option<i16>, gpu: Option<i16>) -> Reading {
    Reading {
        cpu_temp: cpu,
        gpu_temp: gpu,
        ..Default::default()
    }
}

fn center(renderer: &mut Renderer, cfg: &Config, root: &Path, r: &Reading) -> [u8; 4] {
    renderer.render(cfg, r, root, 0).as_chunks::<4>().0[110 * WIDTH + 130]
}

#[test]
fn ellipse_clips_an_ordinary_rectangular_picture_and_its_backup_after_zoom() {
    let root = workspace();
    save(&root, "main.png", MAIN);
    save(&root, "alternate.png", HOT);
    let mut cfg = settings();
    cfg.background.solid = Some([3, 7, 11]);
    cfg.background.dim = 0;
    let image = picture_mut(&mut cfg);
    image.scale = 200;
    image.opacity = 50;
    let mut renderer = Renderer::new();
    let cold = reading(Some(79), None);
    let hot = reading(Some(80), None);
    let frame = |renderer: &mut Renderer, cfg: &Config, read: &Reading| {
        renderer.render(cfg, read, &root, 0).to_vec()
    };
    let pixel = |frame: &[u8], x, y| frame.as_chunks::<4>().0[y * WIDTH + x];
    let base = [3, 7, 11, 255];
    let uncut = frame(&mut renderer, &cfg, &cold);
    picture_mut(&mut cfg).rounded_clip = true;
    let rounded = frame(&mut renderer, &cfg, &cold);
    assert_eq!(pixel(&rounded, 68, 60), pixel(&uncut, 68, 60));
    picture_mut(&mut cfg).rounded_clip = false;
    picture_mut(&mut cfg).ellipse_clip = true;
    let clipped = frame(&mut renderer, &cfg, &cold);
    let alternate = frame(&mut renderer, &cfg, &hot);
    for (x, y) in [(50, 60), (68, 60), (209, 159), (191, 159)] {
        assert_eq!(pixel(&clipped, x, y), base);
        assert_eq!(pixel(&alternate, x, y), base);
    }
    assert_ne!(pixel(&clipped, 130, 110), base);
    assert_eq!(pixel(&clipped, 130, 110), pixel(&uncut, 130, 110));
    assert_ne!(pixel(&alternate, 130, 110), pixel(&clipped, 130, 110));
    let tinted = picture_mut(&mut cfg);
    tinted.tint = Some([20, 172, 87]);
    let cold_tint = frame(&mut renderer, &cfg, &cold);
    assert_eq!(frame(&mut renderer, &cfg, &hot), cold_tint);
    assert_eq!(pixel(&cold_tint, 50, 60), base);
    assert!(pixel(&cold_tint, 130, 110)[1] > base[1]);
    assert_eq!(renderer.next_image_frame(), None);
    picture_mut(&mut cfg).tint = None;
    picture_mut(&mut cfg).ellipse_clip = false;
    assert_eq!(frame(&mut renderer, &cfg, &cold), uncut);
    picture_mut(&mut cfg).rounded_clip = true;
    assert_eq!(frame(&mut renderer, &cfg, &cold), rounded);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn actual_static_pixels_follow_only_selected_temperature_including_boundary_and_missing() {
    let root = workspace();
    save(&root, "main.png", MAIN);
    save(&root, "alternate.png", HOT);
    let mut cfg = settings();
    let parsed: Config = toml::from_str(&cfg.to_toml().unwrap()).unwrap();
    assert_eq!(parsed.cards, cfg.cards);

    let cold = reading(Some(79), Some(95));
    let at = reading(Some(80), Some(61));
    let above = reading(Some(91), Some(62));
    let missing = reading(None, Some(99));
    let mut renderer = Renderer::new();
    for (r, expected) in [(&cold, MAIN), (&at, HOT), (&above, HOT), (&missing, MAIN)] {
        assert_eq!(center(&mut renderer, &cfg, &root, r), expected);
        assert_eq!(
            renderer.next_image_frame(),
            None,
            "static PNG never adds a tick"
        );
    }
    assert!(!visible_reading_changed(&cfg, &cold, &missing));
    assert!(!visible_reading_changed(&cfg, &at, &above));
    assert!(visible_reading_changed(&cfg, &cold, &at));
    assert!(visible_reading_changed(&cfg, &above, &missing));
    assert_eq!(
        renderer.render(&cfg, &at, &root, 0).to_vec(),
        renderer.render(&cfg, &above, &root, 0),
        "a new reading on the same side must not dirty the actual frame",
    );

    picture_mut(&mut cfg).tint = Some([20, 172, 87]);
    let tinted = renderer.render(&cfg, &cold, &root, 0).to_vec();
    assert_eq!(center(&mut renderer, &cfg, &root, &at), [20, 172, 87, 255]);
    assert_eq!(renderer.render(&cfg, &at, &root, 0), tinted);
    assert!(!visible_reading_changed(&cfg, &at, &above));
    assert_eq!(renderer.next_image_frame(), None);
    picture_mut(&mut cfg).tint = None;

    picture_mut(&mut cfg).scale = 200;
    let corner = |renderer: &mut Renderer, cfg: &Config, read: &Reading| {
        renderer.render(cfg, read, &root, 0).as_chunks::<4>().0[60 * WIDTH + 50]
    };
    assert_eq!(corner(&mut renderer, &cfg, &cold), MAIN);
    assert_eq!(corner(&mut renderer, &cfg, &at), HOT);
    cfg.background.solid = Some([3, 7, 11]);
    cfg.background.dim = 0;
    picture_mut(&mut cfg).rounded_clip = true;
    for (r, expected) in [(&cold, MAIN), (&at, HOT)] {
        assert_eq!(corner(&mut renderer, &cfg, r), [3, 7, 11, 255]);
        assert_eq!(center(&mut renderer, &cfg, &root, r), expected);
    }

    picture_mut(&mut cfg)
        .temperature_swap
        .as_mut()
        .unwrap()
        .sensor = TemperatureSensor::Gpu;
    assert_eq!(center(&mut renderer, &cfg, &root, &cold), HOT);
    assert_eq!(center(&mut renderer, &cfg, &root, &above), MAIN);
    assert_eq!(
        center(&mut renderer, &cfg, &root, &reading(Some(93), None)),
        MAIN,
    );

    cfg.cards[0].visible = false;
    assert!(!visible_reading_changed(&cfg, &cold, &above));
    assert_ne!(center(&mut renderer, &cfg, &root, &cold), HOT);
    for slot in [ImageSlot::Main, ImageSlot::Alternate] {
        assert!(
            !renderer.reload_image(&root, picture(&cfg), slot).unwrap(),
            "invisible cards must not keep either file cached",
        );
    }
    cfg.cards[0].visible = true;
    picture_mut(&mut cfg).opacity = 0;
    assert!(!visible_reading_changed(&cfg, &cold, &above));
    assert_ne!(center(&mut renderer, &cfg, &root, &cold), HOT);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_unavailable_alternate_falls_back_and_failed_explicit_reload_keeps_each_good_asset() {
    let root = workspace();
    save(&root, "main.png", MAIN);
    let cfg = settings();
    let mut renderer = Renderer::new();
    let below = reading(Some(79), None);
    let hot = reading(Some(80), None);
    // An absent alternate is a normal local failure and doesn't disturb the main image.
    assert_eq!(center(&mut renderer, &cfg, &root, &hot), MAIN);
    let before = renderer.render(&cfg, &hot, &root, 0).to_vec();
    assert_eq!(renderer.render(&cfg, &below, &root, 0), before);
    assert_eq!(renderer.next_image_frame(), None);

    save(&root, "alternate.png", HOT);
    assert_eq!(center(&mut renderer, &cfg, &root, &hot), MAIN, "no polling");
    assert!(
        renderer
            .reload_image(&root, picture(&cfg), ImageSlot::Alternate)
            .unwrap()
    );
    assert_eq!(center(&mut renderer, &cfg, &root, &hot), HOT);

    // Both configured files still have their last good pixels even after an
    // attempted re-import fails. A subsequent valid re-import replaces one slot.
    for (name, slot) in [
        ("main.png", ImageSlot::Main),
        ("alternate.png", ImageSlot::Alternate),
    ] {
        std::fs::write(root.join(name), b"damaged ordinary PNG").unwrap();
        assert!(renderer.reload_image(&root, picture(&cfg), slot).is_err());
    }
    assert_eq!(center(&mut renderer, &cfg, &root, &below), MAIN);
    assert_eq!(center(&mut renderer, &cfg, &root, &hot), HOT);
    save(&root, "alternate.png", NEW);
    assert_eq!(center(&mut renderer, &cfg, &root, &hot), HOT);
    assert!(
        renderer
            .reload_image(&root, picture(&cfg), ImageSlot::Alternate)
            .unwrap()
    );
    assert_eq!(center(&mut renderer, &cfg, &root, &hot), NEW);
    assert_eq!(center(&mut renderer, &cfg, &root, &below), MAIN);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn ram_switches_static_pixels_at_the_exact_percent_and_falls_back_for_invalid_readings() {
    let root = workspace();
    save(&root, "main.png", MAIN);
    save(&root, "alternate.png", HOT);
    let mut cfg = settings();
    assert!(!cfg.to_toml().unwrap().contains("ram_threshold_percent"));
    let rule = picture_mut(&mut cfg).temperature_swap.as_mut().unwrap();
    rule.ram_threshold_percent = Some(80);
    let cfg_text = cfg.to_toml().unwrap();
    assert!(cfg_text.contains("ram_threshold_percent = 80"));
    assert_eq!(toml::from_str::<Config>(&cfg_text).unwrap(), cfg);
    let ram = |ram_used, ram_total| Reading {
        ram_used,
        ram_total,
        // A hot CPU can never turn a RAM rule on when the RAM value is missing.
        cpu_temp: Some(100),
        ..Reading::default()
    };
    let at_limit = ram(Some(800), Some(1000));
    let low = ram(Some(799), Some(1000));
    let above = ram(Some(u64::MAX), Some(u64::MAX));
    let unavailable = ram(None, Some(1000));
    let mut renderer = Renderer::new();
    for (r, expected) in [
        (&low, MAIN),
        (&at_limit, HOT),
        (&above, HOT),
        (&unavailable, MAIN),
        (&ram(Some(200), None), MAIN),
        (&ram(Some(101), Some(100)), MAIN),
        (&ram(Some(0), Some(0)), MAIN),
        (&ram(Some(0), Some(100)), MAIN),
    ] {
        assert_eq!(center(&mut renderer, &cfg, &root, r), expected);
        assert_eq!(renderer.next_image_frame(), None);
    }
    assert!(visible_reading_changed(&cfg, &low, &at_limit));
    assert!(!visible_reading_changed(&cfg, &at_limit, &above));
    assert!(visible_reading_changed(&cfg, &above, &unavailable));

    let rule = picture_mut(&mut cfg).temperature_swap.as_mut().unwrap();
    rule.ram_threshold_percent = Some(101);
    assert!(cfg.validate().is_err());
    for (threshold, sample) in [(0, ram(Some(0), Some(10))), (100, above)] {
        picture_mut(&mut cfg)
            .temperature_swap
            .as_mut()
            .unwrap()
            .ram_threshold_percent = Some(threshold);
        assert!(cfg.validate().is_ok());
        assert_eq!(center(&mut renderer, &cfg, &root, &sample), HOT);
    }
    let rule = picture_mut(&mut cfg).temperature_swap.as_mut().unwrap();
    rule.ram_threshold_percent = Some(80);
    rule.alternate_path = "unavailable.png".into();
    assert_eq!(center(&mut renderer, &cfg, &root, &at_limit), MAIN);
    std::fs::write(root.join("broken.png"), b"not a valid photo").unwrap();
    picture_mut(&mut cfg)
        .temperature_swap
        .as_mut()
        .unwrap()
        .alternate_path = "broken.png".into();
    assert_eq!(center(&mut renderer, &cfg, &root, &at_limit), MAIN);

    let rule = picture_mut(&mut cfg).temperature_swap.as_mut().unwrap();
    rule.ram_threshold_percent = None;
    rule.alternate_path = "alternate.png".into();
    assert_eq!(rule.threshold_c, 80);
    assert_eq!(center(&mut renderer, &cfg, &root, &unavailable), HOT);
    assert!(!cfg.to_toml().unwrap().contains("ram_threshold_percent"));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cpu_gpu_load_switches_real_static_pixels_without_reusing_other_readings() {
    let root = workspace();
    save(&root, "main.png", MAIN);
    save(&root, "alternate.png", HOT);
    let mut cfg = settings();
    let legacy = cfg.to_toml().unwrap();
    assert!(!legacy.contains("load_threshold_percent"));
    let loads = |cpu_pct, gpu_pct| Reading {
        cpu_pct,
        gpu_pct,
        cpu_temp: Some(120),
        gpu_temp: Some(120),
        ram_used: Some(100),
        ram_total: Some(100),
        ..Reading::default()
    };
    let mut renderer = Renderer::new();
    for sensor in [TemperatureSensor::Cpu, TemperatureSensor::Gpu] {
        let rule = picture_mut(&mut cfg).temperature_swap.as_mut().unwrap();
        rule.sensor = sensor;
        rule.load_threshold_percent = Some(80);
        let snapshot = cfg.to_toml().unwrap();
        assert!(snapshot.contains("load_threshold_percent = 80"));
        assert_eq!(toml::from_str::<Config>(&snapshot).unwrap(), cfg);
        // Heat, full RAM, and the other processor's load cannot trigger this rule.
        let actual = |value| match sensor {
            TemperatureSensor::Cpu => loads(value, Some(100)),
            TemperatureSensor::Gpu => loads(Some(100), value),
        };
        for (value, expected) in [
            (None, MAIN),
            (Some(0), MAIN),
            (Some(79), MAIN),
            (Some(80), HOT),
            (Some(100), HOT),
            (Some(101), MAIN),
        ] {
            assert_eq!(center(&mut renderer, &cfg, &root, &actual(value)), expected);
            assert_eq!(renderer.next_image_frame(), None);
        }
        assert!(!visible_reading_changed(
            &cfg,
            &actual(None),
            &actual(Some(79))
        ));
        assert!(visible_reading_changed(
            &cfg,
            &actual(Some(79)),
            &actual(Some(80))
        ));
        assert!(!visible_reading_changed(
            &cfg,
            &actual(Some(80)),
            &actual(Some(100))
        ));
        assert!(visible_reading_changed(
            &cfg,
            &actual(Some(80)),
            &actual(None)
        ));
        for edge in [0, 100] {
            picture_mut(&mut cfg)
                .temperature_swap
                .as_mut()
                .unwrap()
                .load_threshold_percent = Some(edge);
            cfg.validate().unwrap();
            assert_eq!(center(&mut renderer, &cfg, &root, &actual(Some(edge))), HOT);
            assert_eq!(center(&mut renderer, &cfg, &root, &actual(None)), MAIN);
        }
    }

    let rule = picture_mut(&mut cfg).temperature_swap.as_mut().unwrap();
    rule.load_threshold_percent = Some(101);
    assert!(cfg.validate().is_err());
    let rule = picture_mut(&mut cfg).temperature_swap.as_mut().unwrap();
    rule.load_threshold_percent = Some(80);
    rule.ram_threshold_percent = Some(80);
    assert!(
        cfg.validate().is_err(),
        "two percentage sources cannot be active"
    );
    let rule = picture_mut(&mut cfg).temperature_swap.as_mut().unwrap();
    rule.ram_threshold_percent = None;
    rule.alternate_path = "unavailable.png".into();
    assert_eq!(
        center(&mut renderer, &cfg, &root, &loads(None, Some(100))),
        MAIN,
    );
    let rule = picture_mut(&mut cfg).temperature_swap.as_mut().unwrap();
    rule.load_threshold_percent = None;
    rule.sensor = TemperatureSensor::Cpu;
    rule.alternate_path = "alternate.png".into();
    assert_eq!(cfg.to_toml().unwrap(), legacy);
    assert_eq!(center(&mut renderer, &cfg, &root, &loads(None, None)), HOT);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn old_png_cards_and_portable_themes_do_not_enable_a_local_switch() {
    let root = workspace();
    let old: ImageCard =
        serde_json::from_str(r#"{"path":"main.png","scale":128,"opacity":81}"#).unwrap();
    assert_eq!(old.temperature_swap, None);
    assert!(
        !serde_json::to_string(&old)
            .unwrap()
            .contains("temperature_swap")
    );

    let mut cfg = settings();
    save(&root, "main-private.png", MAIN);
    picture_mut(&mut cfg).path = root.join("main-private.png").to_str().unwrap().into();
    let rule = picture_mut(&mut cfg).temperature_swap.as_mut().unwrap();
    // No selection can turn a local RAM rule into a shared temperature switch.
    rule.ram_threshold_percent = Some(82);
    rule.alternate_path = root.join("alternate-private.svg").to_str().unwrap().into();
    let preset = Preset::capture("Local switch".into(), &cfg);
    let package = root.join("shared.vktheme");
    let with_main = root.join("with-main.vktheme");
    theme_package::export(&package, &root, preset.clone(), &[], &[]).unwrap();
    theme_package::export(&with_main, &root, preset.clone(), &[0], &[]).unwrap();
    let (packaged, asset) = theme_package::import(&package)
        .unwrap()
        .prepare(&root)
        .unwrap();
    assert!(asset.is_none());
    let mut expected = preset.clone();
    expected.cards[0]
        .image
        .as_mut()
        .unwrap()
        .clear_local_assets();
    assert_eq!(packaged, expected);
    let receiver = root.join("fresh-profile");
    std::fs::create_dir(&receiver).unwrap();
    let (with_art, primary) = theme_package::import(&with_main)
        .unwrap()
        .prepare(&receiver)
        .unwrap();
    primary.unwrap().save().unwrap().keep();
    let primary_image = with_art.cards[0].image.as_ref().unwrap();
    assert!(primary_image.temperature_swap.is_none());
    assert!(primary_image.source(ImageSlot::Alternate).is_none());
    let restored_main = load(
        primary_image.source(ImageSlot::Main).unwrap(),
        &receiver,
        ImageSlot::Main,
    )
    .unwrap();
    assert_eq!(restored_main.get_pixel(0, 0).0, MAIN);
    for output in [package, with_main] {
        let bytes = std::fs::read(output).unwrap();
        for private in [
            "main-private.png",
            "alternate-private.svg",
            "temperature_swap",
            "ram_threshold_percent",
        ] {
            assert!(
                !bytes
                    .windows(private.len())
                    .any(|w| w == private.as_bytes())
            );
        }
    }
    let mut local_only = preset;
    local_only.cards[0].image.as_mut().unwrap().path.clear();
    assert!(
        theme_file::verify_portable(&local_only)
            .unwrap_err()
            .to_string()
            .contains("不可引用组件图片路径")
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn png_and_static_svg_can_mix_but_gif_and_empty_primaries_cannot() {
    for main in ["main.png", "main.SVG"] {
        for alternate in ["alternate.PNG", "alternate.svg"] {
            let mut cfg = settings();
            let picture = picture_mut(&mut cfg);
            picture.path = main.into();
            picture.temperature_swap.as_mut().unwrap().alternate_path = alternate.into();
            cfg.validate().unwrap();
            let parsed: Config = toml::from_str(&cfg.to_toml().unwrap()).unwrap();
            assert_eq!(parsed.cards, cfg.cards);
        }
    }
    for unsupported in ["picture.gif", ""] {
        let mut cfg = settings();
        picture_mut(&mut cfg).path = unsupported.into();
        assert!(cfg.validate().is_err());
    }
    let mut cfg = settings();
    let rule = picture_mut(&mut cfg).temperature_swap.as_mut().unwrap();
    rule.alternate_path = "picture.gif".into();
    assert!(cfg.validate().is_err());
    let rule = picture_mut(&mut cfg).temperature_swap.as_mut().unwrap();
    rule.alternate_path.clear();
    assert!(
        cfg.validate().is_ok(),
        "the user can enable the rule before choosing a file"
    );
    assert!(!visible_reading_changed(
        &cfg,
        &reading(Some(99), None),
        &Reading::default(),
    ));
}

#[cfg(windows)]
#[test]
fn windows_mixed_static_slots_render_and_reload_through_the_existing_loader() {
    fn save_svg(root: &Path, name: &str, [r, g, b, _]: [u8; 4]) {
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="2"><rect width="4" height="2" fill="#{r:02x}{g:02x}{b:02x}"/></svg>"##,
        );
        std::fs::write(root.join(name), svg).unwrap();
    }

    let root = workspace();
    save(&root, "main.png", MAIN);
    let mut cfg = settings();
    picture_mut(&mut cfg)
        .temperature_swap
        .as_mut()
        .unwrap()
        .alternate_path = "alternate.svg".into();
    cfg.validate().unwrap();
    let cold = reading(Some(79), Some(95));
    let hot = reading(Some(80), None);
    let missing = reading(None, Some(100));
    let mut renderer = Renderer::new();

    assert_eq!(center(&mut renderer, &cfg, &root, &hot), MAIN);
    save_svg(&root, "alternate.svg", HOT);
    assert_eq!(center(&mut renderer, &cfg, &root, &hot), MAIN, "no polling");
    assert!(
        renderer
            .reload_image(&root, picture(&cfg), ImageSlot::Alternate)
            .unwrap()
    );
    assert_eq!(center(&mut renderer, &cfg, &root, &hot), HOT);
    assert_eq!(center(&mut renderer, &cfg, &root, &cold), MAIN);
    assert_eq!(center(&mut renderer, &cfg, &root, &missing), MAIN);
    assert!(visible_reading_changed(&cfg, &cold, &hot));
    assert!(!visible_reading_changed(&cfg, &cold, &missing));
    assert_eq!(renderer.next_image_frame(), None);

    // Changing the condition never changes the resolved PNG/SVG slot or cache.
    let rule = picture_mut(&mut cfg).temperature_swap.as_mut().unwrap();
    rule.load_threshold_percent = Some(80);
    let loaded = Reading {
        cpu_pct: Some(80),
        ..Reading::default()
    };
    assert_eq!(center(&mut renderer, &cfg, &root, &loaded), HOT);
    assert_eq!(center(&mut renderer, &cfg, &root, &hot), MAIN);
    picture_mut(&mut cfg)
        .temperature_swap
        .as_mut()
        .unwrap()
        .load_threshold_percent = None;

    save_svg(&root, "alternate.svg", NEW);
    assert_eq!(center(&mut renderer, &cfg, &root, &hot), HOT);
    assert!(
        renderer
            .reload_image(&root, picture(&cfg), ImageSlot::Alternate)
            .unwrap()
    );
    assert_eq!(center(&mut renderer, &cfg, &root, &hot), NEW);
    std::fs::remove_file(root.join("alternate.svg")).unwrap();
    assert!(
        renderer
            .reload_image(&root, picture(&cfg), ImageSlot::Alternate)
            .is_err()
    );
    assert_eq!(
        center(&mut renderer, &cfg, &root, &hot),
        NEW,
        "keep the last good SVG"
    );
    assert_eq!(center(&mut Renderer::new(), &cfg, &root, &hot), MAIN);

    save_svg(&root, "main.svg", MAIN);
    save(&root, "alternate.png", HOT);
    let image = picture_mut(&mut cfg);
    image.path = "main.svg".into();
    image.temperature_swap.as_mut().unwrap().alternate_path = "alternate.png".into();
    cfg.validate().unwrap();
    assert_eq!(center(&mut renderer, &cfg, &root, &hot), HOT);
    assert_eq!(center(&mut renderer, &cfg, &root, &cold), MAIN);
    assert_eq!(center(&mut renderer, &cfg, &root, &missing), MAIN);
    assert_eq!(renderer.next_image_frame(), None);
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(not(windows))]
#[test]
fn a_configured_svg_alternate_does_not_extend_non_windows_file_loading() {
    let root = workspace();
    save(&root, "main.png", MAIN);
    std::fs::write(
        root.join("alternate.svg"),
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="2"><rect width="4" height="2"/></svg>"#,
    ).unwrap();
    let mut cfg = settings();
    picture_mut(&mut cfg)
        .temperature_swap
        .as_mut()
        .unwrap()
        .alternate_path = "alternate.svg".into();
    cfg.validate().unwrap();
    assert!(load("alternate.svg", &root, ImageSlot::Alternate).is_err());
    assert_eq!(
        center(&mut Renderer::new(), &cfg, &root, &reading(Some(80), None)),
        MAIN,
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn vram_switch_uses_only_consistent_current_gpu_byte_pairs_and_exact_bounds() {
    let root = workspace();
    save(&root, "main.png", MAIN);
    save(&root, "alternate.png", HOT);
    let mut cfg = settings();
    let reading = |used, total| Reading {
        vram_used: used,
        vram_total: total,
        cpu_pct: Some(100),
        gpu_pct: Some(100),
        cpu_temp: Some(100),
        ram_used: Some(100),
        ram_total: Some(100),
        ..Default::default()
    };
    let set = |cfg: &mut Config, threshold| {
        picture_mut(cfg)
            .temperature_swap
            .as_mut()
            .unwrap()
            .vram_threshold_percent = Some(threshold);
    };
    let mut renderer = Renderer::new();
    for (threshold, used, total, expected) in [
        (0, Some(0), Some(100), HOT),
        (1, Some(0), Some(100), MAIN),
        (80, Some(799), Some(1000), MAIN),
        (80, Some(800), Some(1000), HOT),
        (100, Some(u64::MAX), Some(u64::MAX), HOT),
        (100, Some(u64::MAX - 1), Some(u64::MAX), MAIN),
        (0, None, Some(100), MAIN),
        (0, Some(0), None, MAIN),
        (0, Some(0), Some(0), MAIN),
        (0, Some(101), Some(100), MAIN),
    ] {
        set(&mut cfg, threshold);
        assert_eq!(
            center(&mut renderer, &cfg, &root, &reading(used, total)),
            expected
        );
        assert_eq!(renderer.next_image_frame(), None);
    }
    assert!(picture(&cfg).shareable_temperature_backup().is_none());
    assert_eq!(
        toml::from_str::<Config>(&cfg.to_toml().unwrap()).unwrap(),
        cfg
    );
    let mut invalid = cfg.clone();
    set(&mut invalid, 101);
    assert!(invalid.validate().is_err());
    for ram in [true, false] {
        let mut invalid = cfg.clone();
        let condition = picture_mut(&mut invalid).temperature_swap.as_mut().unwrap();
        if ram {
            condition.ram_threshold_percent = Some(80);
        } else {
            condition.load_threshold_percent = Some(80);
        }
        assert!(invalid.validate().is_err());
    }
    let theme = Preset::capture("Local VRAM".into(), &cfg);
    let package = root.join("vram.vktheme");
    assert!(theme_package::export(&package, &root, theme.clone(), &[0], &[0]).is_err());
    assert!(!package.exists());
    theme_package::export(&package, &root, theme, &[0], &[]).unwrap();
    let shared = theme_package::import(&package)
        .unwrap()
        .prepare(&root)
        .unwrap()
        .0;
    assert!(
        shared.cards[0]
            .image
            .as_ref()
            .unwrap()
            .temperature_swap
            .is_none()
    );
    std::fs::remove_file(root.join("alternate.png")).unwrap();
    assert_eq!(
        center(
            &mut Renderer::new(),
            &cfg,
            &root,
            &reading(Some(100), Some(100))
        ),
        MAIN
    );
    std::fs::remove_dir_all(root).unwrap();
}
