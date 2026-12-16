//! Only ordinary synthetic samples; no platform audio source is opened.
use std::f32::consts::TAU;
use vk_core::spectrum::{Bands, Spectrum, WINDOW};

fn tone(s: &mut Spectrum, hz: f32, gain: f32) -> Bands {
    (0..WINDOW)
        .filter_map(|n| s.push(gain * (TAU * hz * n as f32 / 48_000.).sin()))
        .last()
        .unwrap()
}

#[test]
fn spectrum_known_synthetic_tones_have_the_expected_bands() {
    let mut s = Spectrum::new(48_000).unwrap();
    for (hz, expected) in [(187.5, 1), (750., 3), (6000., 6)] {
        let levels = tone(&mut s, hz, 0.5).levels();
        assert!(levels[expected] >= 88, "{hz}: {levels:?}");
        assert_eq!(
            levels
                .iter()
                .position(|v| *v == *levels.iter().max().unwrap()),
            Some(expected)
        );
    }
}

#[test]
fn spectrum_renderer_has_separate_missing_silence_and_live_synthetic_pixels() {
    use vk_core::{
        config::{Card, Config, Effect, Metric, Preset},
        monitor::{Reading, Renderer},
    };
    let mut config = Config {
        cards: vec![Card::metric(Metric::Spectrum)],
        ..Config::default()
    };
    config.background.effect = Effect::Off;
    let preset = Preset::capture("output spectrum".into(), &config);
    let json = serde_json::to_value(&preset).unwrap();
    assert_eq!(json["cards"][0]["metric"], "spectrum");
    let reading = Reading::default();
    let root = std::path::Path::new(".");
    let mut renderer = Renderer::new();
    let missing = renderer.render(&config, &reading, root, 0).to_vec();
    assert!(renderer.set_spectrum(Some(Bands::default())));
    let silence = renderer.render(&config, &reading, root, 0).to_vec();
    assert_ne!(silence, missing);
    let mut fft = Spectrum::new(48_000).unwrap();
    let bands = tone(&mut fft, 750., 0.5);
    assert!(renderer.set_spectrum(Some(bands)));
    assert!(!renderer.set_spectrum(Some(bands)));
    let live = renderer.render_live(&config, &reading, root, 0, 0, None);
    assert_ne!(live, silence);
    assert_ne!(live, missing);
    assert!(renderer.set_spectrum(None));
    assert_eq!(renderer.render(&config, &reading, root, 0), missing);
    assert_eq!(serde_json::to_value(&preset).unwrap(), json);
}

#[test]
fn spectrum_silence_overload_and_gaps_do_not_invent_samples() {
    let mut s = Spectrum::new(48_000).unwrap();
    for _ in 0..WINDOW - 1 {
        assert!(s.push(0.).is_none());
    }
    assert_eq!(s.push(0.), Some(Bands::default()));
    for _ in 0..WINDOW / 2 {
        assert!(s.push(0.5).is_none());
    }
    assert!(s.push(f32::NAN).is_none());
    for _ in 0..WINDOW - 1 {
        assert!(s.push(0.).is_none());
    }
    assert_eq!(s.push(0.), Some(Bands::default()));
    assert_eq!(tone(&mut s, 750., 4.).levels()[3], 100);
    assert!(Spectrum::new(8000).is_none());
}
