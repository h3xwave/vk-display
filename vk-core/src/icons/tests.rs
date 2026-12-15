use super::*;
use std::collections::HashSet;

#[test]
fn stable_keys_lookup_all_requested_assets_and_do_not_resolve_paths() {
    let keys: HashSet<_> = Icon::ALL.into_iter().map(Icon::key).collect();
    assert_eq!(keys.len(), Icon::ALL.len());
    for key in [
        "fan", "pump", "chip", "disk", "network", "play", "pause", "previous", "next",
    ] {
        assert!(keys.contains(key));
    }
    for icon in Icon::ALL {
        assert_eq!(Icon::lookup(icon.key()), Some(icon));
        assert!(!icon.label().is_empty());
        assert!(icon.key().bytes().all(|c| c.is_ascii_lowercase()));
        assert!(std::ptr::eq(icon.path(), icon.path()));
    }
    for key in [
        "",
        " FAN ",
        "fAn",
        "fan.svg",
        "../../fan",
        "https://example.test/fan.svg",
        "fan\0",
    ] {
        assert_eq!(Icon::lookup(key), None);
    }
    for metric in Metric::ALL {
        assert!(keys.contains(Icon::for_metric(metric).key()));
    }
    assert_eq!(
        Icon::for_media_action(MediaAction::TogglePlayPause, false),
        Icon::Play
    );
    assert_eq!(
        Icon::for_media_action(MediaAction::TogglePlayPause, true),
        Icon::Pause
    );
    assert_eq!(
        Icon::for_media_action(MediaAction::Previous, true),
        Icon::Previous
    );
    assert_eq!(Icon::for_media_action(MediaAction::Next, false), Icon::Next);
}

#[test]
fn all_icons_have_a_centered_gutter_and_distinct_readable_small_masks() {
    let mut distinct = HashSet::new();
    for icon in Icon::ALL {
        let tight = icon.path().compute_tight_bounds().unwrap();
        assert!(
            tight.left() >= 2. && tight.right() <= 22.,
            "{icon:?}: {tight:?}"
        );
        assert!(
            tight.top() >= 2. && tight.bottom() <= 22.,
            "{icon:?}: {tight:?}"
        );
        assert!(
            ((tight.left() + tight.right()) / 2. - 12.).abs() < 2.7,
            "{icon:?}"
        );
        assert!(
            ((tight.top() + tight.bottom()) / 2. - 12.).abs() < 2.7,
            "{icon:?}"
        );
        for side in [16, 24, 48] {
            let raster = icon.raster(side, [255, 255, 255, 255]).unwrap();
            let alpha: Vec<_> = raster
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| p[3])
                .collect();
            let n = side as usize;
            let legible = alpha.iter().filter(|&&a| a >= 192).count();
            assert!(
                legible >= n && legible <= n * n / 2,
                "{icon:?} @{side}px: {legible}"
            );
            assert!(
                alpha[..n]
                    .iter()
                    .chain(&alpha[n * (n - 1)..])
                    .all(|&a| a == 0)
            );
            assert!(alpha.chunks(n).all(|row| row[0] == 0 && row[n - 1] == 0));
            assert!(
                distinct.insert((side, alpha)),
                "same shape as a previous icon: {icon:?}"
            );
        }
    }
}

#[test]
fn theme_tint_and_opacity_are_uniform_in_the_same_mask() {
    for icon in Icon::ALL {
        let light = icon.raster(32, [255, 0, 0, 180]).unwrap();
        let dark = icon.raster(32, [0, 0, 255, 180]).unwrap();
        let mut filled = false;
        for (&r, &b) in light
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dark.data().as_chunks::<4>().0)
        {
            let a = r[3];
            assert_eq!(r, [a, 0, 0, a]);
            assert_eq!(b, [0, 0, a, a]);
            assert!(a <= 180, "accumulated tint in {icon:?}");
            filled |= a == 180;
        }
        assert!(filled);
        assert!(
            icon.raster(16, [255, 255, 255, 0])
                .unwrap()
                .data()
                .iter()
                .all(|&x| x == 0)
        );
    }
}

#[test]
fn frame_paint_center_fits_nonsquare_tiles_and_raster_allocations_are_bounded() {
    let mark = Icon::Pump;
    for size in [0, MAX_RASTER_SIDE + 1, u32::MAX] {
        assert!(mark.raster(size, [255; 4]).is_none());
    }
    assert_eq!(
        mark.raster(MAX_RASTER_SIDE, [255; 4]).unwrap().data().len(),
        256 * 256 * 4
    );

    let mut destination = Pixmap::new(80, 60).unwrap();
    let tile = Rect::from_xywh(12., 14., 48., 24.).unwrap();
    let tint = [87, 205, 188, 255];
    mark.paint(&mut destination, tile, tint);
    let source = mark.raster(24, tint).unwrap();
    for (y, row) in destination.data().chunks(80 * 4).enumerate() {
        for (x, p) in row.as_chunks::<4>().0.iter().enumerate() {
            if (24..48).contains(&x) && (14..38).contains(&y) {
                let index = ((y - 14) * 24 + (x - 24)) * 4;
                assert_eq!(*p, source.data()[index..index + 4]);
            } else {
                assert_eq!(*p, [0; 4]);
            }
        }
    }
}

#[test]
fn svg_export_shares_the_outline_and_contains_no_external_content() {
    for icon in Icon::ALL {
        let out = icon.svg();
        assert!(out.contains(r#"viewBox="0 0 24 24""#));
        assert!(out.contains(r#"<path fill="currentColor" d="M"#));
        assert!(out.ends_with(r#"Z"/></svg>"#));
        assert_eq!(out.matches("<path ").count(), 1);
        assert!(!out.contains("href=") && !out.contains("script") && !out.contains("<image"));
        assert!(out.len() < 16 * 1024);
        let commands = out
            .split(" d=\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        assert_eq!(
            commands.bytes().filter(|x| b"MLQCZ".contains(x)).count(),
            icon.path().len(),
        );
    }
}
