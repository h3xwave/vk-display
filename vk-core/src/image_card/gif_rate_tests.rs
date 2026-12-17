use super::*;
use crate::{
    config::{CardPlacement, Config, Instrument, Metric, Preset, random_id},
    monitor::{FanReading, Renderer, visible_reading_changed},
    theme_file, theme_package,
};

const RED: [u8; 4] = [245, 20, 7, 255];
const BLUE: [u8; 4] = [4, 58, 239, 255];

fn root() -> PathBuf {
    let path = std::env::temp_dir().join(format!("vk-gif-rates-{}", random_id().unwrap()));
    std::fs::create_dir(&path).unwrap();
    path
}

fn gif(path: &Path, still: bool) {
    let mut file =
        gif::Encoder::new(File::create(path).unwrap(), 1, 1, &[245, 20, 7, 4, 58, 239]).unwrap();
    for index in 0..if still { 1 } else { 2 } {
        file.write_frame(&gif::Frame {
            width: 1,
            height: 1,
            delay: 30,
            buffer: vec![index].into(),
            ..Default::default()
        })
        .unwrap();
    }
}

fn image(path: &str, x: u16, role: Option<FanRole>) -> Card {
    Card {
        placement: Some(CardPlacement {
            x,
            y: 60,
            width: 160,
            height: 100,
        }),
        image: Some(ImageCard {
            path: path.into(),
            gif_speed_role: role,
            ..Default::default()
        }),
        ..Card::metric(Metric::Image)
    }
}

fn fan(id: &str, role: FanRole) -> Card {
    Card {
        visible: false,
        instrument: Some(Instrument {
            fan_id: Some(id.into()),
            fan_role: Some(role),
            ..Default::default()
        }),
        ..Card::metric(Metric::Fan)
    }
}

fn sample(cpu: Option<u32>, gpu: Option<u32>) -> Reading {
    Reading {
        fans: [("known-a", cpu), ("known-b", gpu)]
            .map(|(id, rpm)| FanReading {
                id: id.into(),
                rpm,
                ..Default::default()
            })
            .to_vec(),
        ..Default::default()
    }
}

#[test]
fn gif_rate_rejects_ambiguous_roles_without_treating_zero_as_missing() {
    use FanRole::{Cpu, Gpu};
    let same_role = [
        fan("known-a", Cpu),
        fan("known-a", Cpu),
        fan("known-b", Gpu),
    ];
    let valid = sample(Some(0), Some(2300));
    assert_eq!(role_rpm(Cpu, &same_role, &valid), Some(0));
    assert_eq!(role_rpm(Gpu, &same_role, &valid), Some(2300));
    let conflicting = [fan("known-a", Cpu), fan("known-b", Cpu)];
    assert_eq!(role_rpm(Cpu, &conflicting, &valid), None);
    assert_eq!(role_rpm(Gpu, &conflicting, &valid), None);
    assert_eq!(role_rpm(Cpu, &same_role, &sample(None, Some(2300))), None);
    let mut ambiguous_reading = valid;
    ambiguous_reading
        .fans
        .push(ambiguous_reading.fans[0].clone());
    assert_eq!(role_rpm(Cpu, &same_role, &ambiguous_reading), None);
}

#[test]
fn gif_rate_real_pixels_share_one_timeline_without_reading_the_source_again() {
    let root = root();
    let name = "ordinary-motion.gif";
    let path = root.join(name);
    gif(&path, false);
    let mut config = Config {
        cards: vec![
            image(name, 50, Some(FanRole::Cpu)),
            image(name, 330, Some(FanRole::Cpu)),
            fan("known-a", FanRole::Cpu),
            fan("known-b", FanRole::Gpu),
        ],
        ..Default::default()
    };
    let mut renderer = Renderer::new();
    let ms = Duration::from_millis;
    let pixels = |renderer: &mut Renderer, config: &Config, reading: &Reading| {
        let frame = renderer
            .render(config, reading, &root, 0)
            .as_chunks::<4>()
            .0;
        [frame[110 * WIDTH + 130], frame[110 * WIDTH + 410]]
    };
    let fast = sample(Some(2000), Some(2300));
    renderer.update_gif_rates(&config, &fast, &root, ms(0));
    assert_eq!(pixels(&mut renderer, &config, &fast), [RED; 2]);
    assert_eq!(renderer.next_image_frame(), Some(ms(150)));
    config.cards[1].image.as_mut().unwrap().gif_speed_bands = Some(GifSpeedBands::default());
    renderer.update_gif_rates(&config, &fast, &root, ms(10));
    assert_eq!(renderer.next_image_frame(), Some(ms(150)));
    config.cards[1].image.as_mut().unwrap().gif_speed_bands = None;
    std::fs::remove_file(path).unwrap();

    // Same underlying asset but different settings must not depend on draw order.
    config.cards[1].image.as_mut().unwrap().gif_speed_role = Some(FanRole::Gpu);
    renderer.update_gif_rates(&config, &fast, &root, ms(50));
    assert_eq!(renderer.next_image_frame(), Some(ms(250)));
    config.cards[1].image.as_mut().unwrap().gif_speed_role = None;
    renderer.update_gif_rates(&config, &fast, &root, ms(75));
    assert_eq!(renderer.next_image_frame(), Some(ms(250)));
    renderer.set_image_time(ms(75), false);
    assert_eq!(pixels(&mut renderer, &config, &fast), [RED; 2]);

    // A hidden/transparent copy cannot veto a visible one.
    config.cards[1].visible = false;
    let zero = sample(Some(0), Some(2300));
    renderer.update_gif_rates(&config, &zero, &root, ms(100));
    assert_eq!(renderer.next_image_frame(), Some(ms(400)));
    config.cards[1].visible = true;
    config.cards[1].image.as_mut().unwrap().opacity = 0;
    let missing = sample(None, Some(2300));
    assert!(!visible_reading_changed(&config, &zero, &missing));
    renderer.update_gif_rates(&config, &missing, &root, ms(200));
    assert_eq!(renderer.next_image_frame(), Some(ms(300)));
    renderer.set_image_time(ms(299), true);
    assert_eq!(pixels(&mut renderer, &config, &missing)[0], RED);
    renderer.set_image_time(ms(300), false);
    assert_eq!(pixels(&mut renderer, &config, &missing)[0], RED);
    renderer.set_image_time(ms(300), true);
    assert_eq!(pixels(&mut renderer, &config, &missing)[0], BLUE);
    assert_eq!(
        renderer.next_image_frame(),
        None,
        "finite GIF stays finished"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn gif_rate_bound_still_does_not_schedule_frames_and_share_removes_local_binding() {
    let root = root();
    let name = "private-local-gif.gif";
    gif(&root.join(name), true);
    RgbaImage::from_pixel(1, 1, image::Rgba(RED))
        .save(root.join("normal.png"))
        .unwrap();
    let mut config = Config {
        cards: vec![
            image(name, 50, Some(FanRole::Cpu)),
            image("normal.png", 330, None),
            fan("known-a", FanRole::Cpu),
        ],
        ..Default::default()
    };
    config.cards[0].image.as_mut().unwrap().gif_speed_bands = Some(GifSpeedBands {
        low_percent: 25,
        high_percent: 400,
    });
    let legacy = ImageCard::default();
    assert!(legacy.gif_speed_role.is_none() && legacy.gif_speed_bands.is_none());
    assert!(
        !serde_json::to_string(&legacy)
            .unwrap()
            .contains("gif_speed_role")
    );
    let preset = Preset::capture("Local GIF speed".into(), &config);
    config.presets = vec![preset.clone()];
    let saved = config.to_toml().unwrap();
    assert!(saved.contains("gif_speed_role = \"cpu\""));
    let reloaded = toml::from_str::<Config>(&saved).unwrap();
    assert_eq!(reloaded.cards, config.cards);
    assert_eq!(reloaded.presets[0].cards, preset.cards);
    assert!(reloaded.validate().is_ok());
    let fast = sample(Some(2100), None);
    let mut renderer = Renderer::new();
    renderer.update_gif_rates(&config, &fast, &root, Duration::ZERO);
    let frame = renderer.render(&config, &fast, &root, 0).to_vec();
    renderer.update_gif_rates(
        &config,
        &sample(Some(0), None),
        &root,
        Duration::from_secs(2),
    );
    renderer.set_image_time(Duration::from_secs(2), true);
    assert_eq!(renderer.render(&config, &fast, &root, 0), frame);
    assert_eq!(renderer.next_image_frame(), None);

    let json = root.join("ordinary.json");
    let v1 = root.join("plain.vktheme");
    let v2 = root.join("with-static.vktheme");
    theme_file::export(&json, preset.clone()).unwrap();
    theme_package::export(&v1, &root, preset.clone()).unwrap();
    theme_package::export_with_components(&v2, &root, preset, &[1]).unwrap();
    for file in [&json, &v1, &v2] {
        let bytes = std::fs::read(file).unwrap();
        assert!(!bytes.windows(name.len()).any(|p| p == name.as_bytes()));
        for field in [b"gif_speed_role".as_slice(), b"gif_speed_bands"] {
            assert!(!bytes.windows(field.len()).any(|p| p == field));
        }
    }
    for imported in [
        theme_file::import(&json).unwrap(),
        theme_package::import(&v1)
            .unwrap()
            .prepare(&root)
            .unwrap()
            .0,
        theme_package::import(&v2)
            .unwrap()
            .prepare(&root)
            .unwrap()
            .0,
    ] {
        let image = imported.cards[0].image.as_ref().unwrap();
        assert!(
            image.path.is_empty()
                && image.gif_speed_role.is_none()
                && image.gif_speed_bands.is_none()
        );
    }
    config.cards[0].image.as_mut().unwrap().path = "normal.png".into();
    assert!(
        config.validate().is_err(),
        "static art cannot carry a GIF binding"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn gif_rate_custom_bands_are_bounded_and_old_configs_do_not_need_a_field() {
    let mut cfg = Config {
        cards: vec![image("moving.gif", 50, Some(FanRole::Cpu))],
        ..Default::default()
    };
    let raw = cfg.to_toml().unwrap();
    assert!(!raw.contains("gif_speed_bands"));
    let legacy = toml::from_str::<Config>(&raw).unwrap();
    assert!(legacy.validate().is_ok());
    assert_eq!(legacy, cfg);
    for (low_percent, high_percent, valid) in [
        (25, 100, true),
        (100, 400, true),
        (24, 100, false),
        (101, 200, false),
        (50, 99, false),
        (50, 401, false),
        (0, 0, false),
    ] {
        cfg.cards[0].image.as_mut().unwrap().gif_speed_bands = Some(GifSpeedBands {
            low_percent,
            high_percent,
        });
        assert_eq!(cfg.validate().is_ok(), valid);
    }
    let root = root();
    let config_path = root.join("profile.toml");
    std::fs::write(&config_path, toml::to_string(&cfg).unwrap()).unwrap();
    assert!(Config::load(&config_path).is_err());
    std::fs::remove_dir_all(root).unwrap();

    let gif = cfg.cards[0].image.as_mut().unwrap();
    gif.gif_speed_role = None;
    gif.gif_speed_bands = Some(GifSpeedBands::default());
    assert!(
        cfg.validate().is_err(),
        "an override needs an explicit fan role"
    );
}

#[test]
fn gif_rate_custom_bands_preserve_progress_and_conflicts_fall_back_to_original() {
    let root = root();
    let name = "custom-bands.gif";
    gif(&root.join(name), false);
    let mut cfg = Config {
        cards: vec![
            image(name, 50, Some(FanRole::Cpu)),
            image(name, 330, Some(FanRole::Cpu)),
            fan("known-a", FanRole::Cpu),
        ],
        ..Default::default()
    };
    let bands = GifSpeedBands {
        low_percent: 75,
        high_percent: 250,
    };
    for card in &mut cfg.cards[..2] {
        card.image.as_mut().unwrap().gif_speed_bands = Some(bands);
    }
    assert!(cfg.validate().is_ok());
    let ms = Duration::from_millis;
    let high = sample(Some(2000), None);
    let low = sample(Some(0), None);
    let missing = sample(None, None);
    let mut renderer = Renderer::new();
    let render = |renderer: &mut Renderer, cfg: &Config, reading: &Reading| {
        let frame = renderer.render(cfg, reading, &root, 0).as_chunks::<4>().0;
        [frame[110 * WIDTH + 130], frame[110 * WIDTH + 410]]
    };
    renderer.update_gif_rates(&cfg, &high, &root, ms(0));
    assert_eq!(render(&mut renderer, &cfg, &high), [RED; 2]);
    assert_eq!(renderer.next_image_frame(), Some(ms(120)));

    cfg.cards[1].image.as_mut().unwrap().gif_speed_bands = None;
    renderer.update_gif_rates(&cfg, &high, &root, ms(40));
    assert_eq!(renderer.next_image_frame(), Some(ms(240)));
    assert_eq!(render(&mut renderer, &cfg, &high), [RED; 2]);

    cfg.cards[1].image.as_mut().unwrap().gif_speed_bands = Some(bands);
    renderer.update_gif_rates(&cfg, &low, &root, ms(90));
    assert_eq!(renderer.next_image_frame(), Some(ms(290)));
    renderer.update_gif_rates(&cfg, &missing, &root, ms(110));
    assert_eq!(renderer.next_image_frame(), Some(ms(245)));
    renderer.set_image_time(ms(245), false);
    assert_eq!(render(&mut renderer, &cfg, &missing), [RED; 2]);
    renderer.set_image_time(ms(245), true);
    assert_eq!(render(&mut renderer, &cfg, &missing), [BLUE; 2]);
    assert_eq!(renderer.next_image_frame(), None);
    std::fs::remove_dir_all(root).unwrap();
}
