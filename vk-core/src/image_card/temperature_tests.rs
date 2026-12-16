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
    picture_mut(&mut cfg).path = root.join("main-private.png").to_str().unwrap().into();
    let rule = picture_mut(&mut cfg).temperature_swap.as_mut().unwrap();
    rule.alternate_path = root.join("alternate-private.png").to_str().unwrap().into();
    let preset = Preset::capture("Local switch".into(), &cfg);
    let json = root.join("shared.json");
    let package = root.join("shared.vktheme");
    theme_file::export(&json, preset.clone()).unwrap();
    theme_package::export(&package, &root, preset.clone()).unwrap();
    let restored = theme_file::import(&json).unwrap();
    let (packaged, asset) = theme_package::import(&package)
        .unwrap()
        .prepare(&root)
        .unwrap();
    assert_eq!(packaged, restored);
    assert!(asset.is_none());
    let mut expected = preset.clone();
    expected.cards[0]
        .image
        .as_mut()
        .unwrap()
        .clear_local_assets();
    assert_eq!(restored, expected);
    for output in [json, package] {
        let bytes = std::fs::read(output).unwrap();
        for private in [
            "main-private.png",
            "alternate-private.png",
            "temperature_swap",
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
fn only_a_png_primary_and_a_png_alternate_can_enable_the_rule() {
    for non_png in ["picture.gif", "picture.svg", ""] {
        let mut cfg = settings();
        picture_mut(&mut cfg).path = non_png.into();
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
