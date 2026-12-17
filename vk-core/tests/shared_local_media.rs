//! Check the overlap between the three local-media features, not a decoder
//! implementation detail. No external program, device, or system font is used.
use std::{fs, io::Write, path::Path};
use vk_core::{
    asset_library::{Catalog, Target},
    config::{Card, Config, Metric, Preset},
    image_card::{ImageCard, ImageSlot},
    theme_package::{self, FontSource},
};

mod local_media_support;
use local_media_support::Scratch;

fn two_frame_cache(path: &Path) {
    let mut bytes = b"--ffmpeg\r\n".to_vec();
    for rgb in [[240, 10, 15], [10, 15, 240]] {
        let mut jpeg = Vec::new();
        let image = image::RgbImage::from_pixel(16, 10, image::Rgb(rgb));
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode_image(&image)
            .unwrap();
        write!(
            bytes,
            "Content-type: image/jpeg\r\nContent-length: {}\r\n\r\n",
            jpeg.len()
        )
        .unwrap();
        bytes.extend_from_slice(&jpeg);
        bytes.extend_from_slice(b"\r\n--ffmpeg\r\n");
    }
    fs::write(path, bytes).unwrap();
}

#[test]
fn share_a_font_and_bookmarked_picture_but_never_the_local_video_or_library() {
    let root = Scratch::new();
    let sender = root.0.join("sender");
    let clean = root.0.join("recipient");
    fs::create_dir(&sender).unwrap();
    fs::create_dir(&clean).unwrap();
    let profile = sender.join("display.toml");
    fs::write(&profile, "").unwrap();
    let picture = sender.join("sender-bookmark-source.png");
    image::RgbaImage::from_pixel(18, 10, image::Rgba([24, 75, 180, 255]))
        .save(&picture)
        .unwrap();
    let font = sender.join("sender-font-source.ttf");
    fs::write(&font, epaint_default_fonts::HACK_REGULAR).unwrap();
    let clip = "vk-clip-0123456789abcdef0123456789abcdef.vkwall";
    let clip_path = sender.join(clip);
    two_frame_cache(&clip_path);

    let mut catalog = Catalog::open(&profile).unwrap();
    catalog.insert(picture.to_str().unwrap().into()).unwrap();
    catalog.rename(0, "只在本机的素材名称").unwrap();
    catalog.insert(clip.into()).unwrap();
    let picture_bookmark = &catalog.entries()[0].path;
    let video_bookmark = &catalog.entries()[1].path;
    assert!(
        Target::Card(ImageSlot::Main)
            .check(picture_bookmark, &sender)
            .unwrap()
            .is_some()
    );
    assert!(
        Target::Wallpaper
            .check(video_bookmark, &sender)
            .unwrap()
            .is_some()
    );
    // A single imported cache can serve both local roles on Windows.
    // Elsewhere only the existing wallpaper role is supported.
    let video_main = Target::Card(ImageSlot::Main).check(video_bookmark, &sender);
    #[cfg(windows)]
    {
        let thumbnail: image::RgbaImage = video_main
            .expect("the existing cache is usable as the Windows main picture")
            .expect("the main picture offers a thumbnail");
        assert_eq!(thumbnail.dimensions(), (211, 132));
        let [r, g, b, a] = thumbnail.get_pixel(105, 66).0;
        assert!(
            r > 210 && g < 40 && b < 40 && a == 255,
            "first frame must be red: {r},{g},{b},{a}"
        );
    }
    #[cfg(not(windows))]
    assert_eq!(
        video_main.unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    assert!(
        Target::Card(ImageSlot::Alternate)
            .check(video_bookmark, &sender)
            .is_err()
    );
    assert!(
        Target::Card(ImageSlot::Main)
            .check(video_bookmark, &clean)
            .is_err(),
        "the same basename must not resolve outside the configured cache root"
    );

    let mut label = Card::metric(Metric::Text);
    label.text_template = "ABC 56 W".into();
    let artwork = Card {
        image: Some(ImageCard {
            path: picture_bookmark.clone(),
            ..Default::default()
        }),
        ..Card::metric(Metric::Image)
    };
    let video_card = Card {
        image: Some(ImageCard {
            path: video_bookmark.clone(),
            opacity: 70,
            ..Default::default()
        }),
        ..Card::metric(Metric::Image)
    };
    let mut config = Config {
        cards: vec![label, artwork, video_card],
        ..Config::default()
    };
    config.background.path = video_bookmark.clone();
    config.background.dim = 25;
    let theme = Preset::capture("Media".into(), &config);

    // Both video references must be stripped without opening the cache
    // for export, even when the picture and font are explicitly selected.
    fs::remove_file(&clip_path).unwrap();
    let package = root.0.join("shared.vktheme");
    theme_package::export_with_font(
        &package,
        &sender,
        theme,
        &[1],
        &[],
        Some(FontSource::Local(font.clone())),
    )
    .unwrap();
    let bytes = fs::read(&package).unwrap();
    for private in [
        clip.as_bytes(),
        b"sender-bookmark-source.png",
        b"sender-font-source.ttf",
        "只在本机的素材名称".as_bytes(),
    ] {
        assert!(!bytes.windows(private.len()).any(|window| window == private));
    }
    catalog.remove(0).unwrap();
    assert!(picture.is_file());
    drop(catalog);
    fs::remove_file(picture).unwrap();
    fs::remove_file(font).unwrap();

    let (restored, prepared) = theme_package::import(&package)
        .unwrap()
        .prepare(&clean)
        .unwrap();
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 0);
    let mut receiver = Config::default();
    restored.apply(&mut receiver);
    assert!(receiver.background.path.is_empty());
    assert_eq!(receiver.background.dim, 25);
    let restored_video = receiver.cards[2].image.as_ref().unwrap();
    assert!(restored_video.path.is_empty());
    assert_eq!(restored_video.opacity, 70);
    let current_photo = &receiver.cards[1].image.as_ref().unwrap().path;
    assert!(!current_photo.is_empty());
    assert!(receiver.theme_font.is_some());
    prepared.unwrap().save().unwrap().keep();
    assert!(clean.join(current_photo).is_file());
    assert!(
        receiver
            .theme_font
            .unwrap()
            .load(&clean, "en".into())
            .is_ok()
    );
    assert_eq!(
        fs::read_dir(&clean)
            .unwrap()
            .map(|entry| entry.unwrap().path().extension().unwrap().to_owned())
            .collect::<std::collections::BTreeSet<_>>(),
        ["png".into(), "ttf".into()].into_iter().collect()
    );
}
