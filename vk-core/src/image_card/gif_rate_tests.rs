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
fn gif_rate_bands_distinguish_true_zero_and_reject_ambiguous_roles() {
    use FanRole::{Cpu, Gpu};
    use Rate::{Double, Half, Original};
    for (rpm, rate) in [
        (None, Original),
        (Some(0), Half),
        (Some(999), Half),
        (Some(1000), Original),
        (Some(1999), Original),
        (Some(2000), Double),
        (Some(u32::MAX), Double),
    ] {
        assert_eq!(Rate::for_rpm(rpm), rate);
    }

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
    let legacy = ImageCard::default();
    assert!(legacy.gif_speed_role.is_none());
    assert!(
        !serde_json::to_string(&legacy)
            .unwrap()
            .contains("gif_speed_role")
    );
    let preset = Preset::capture("Local GIF speed".into(), &config);
    config.presets = vec![preset.clone()];
    let saved = config.to_toml().unwrap();
    assert!(saved.contains("gif_speed_role = \"cpu\""));
    assert_eq!(
        toml::from_str::<Config>(&saved).unwrap().presets[0].cards,
        preset.cards
    );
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
        assert!(!bytes.windows(14).any(|p| p == b"gif_speed_role"));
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
        assert!(image.path.is_empty() && image.gif_speed_role.is_none());
    }
    config.cards[0].image.as_mut().unwrap().path = "normal.png".into();
    assert!(
        config.validate().is_err(),
        "static art cannot carry a GIF binding"
    );
    std::fs::remove_dir_all(root).unwrap();
}
