use crate::config::{Background, Card, CardPlacement, Config, InstrumentShape, Metric};
use crate::monitor::{Reading, Renderer};
use std::path::Path;

fn template() -> Config {
    Config {
        display: Default::default(),
        theme_font: None,
        background: Background {
            solid: Some([16, 24, 39]),
            dim: 0,
            ..Background::default()
        },
        sensor: Default::default(),
        cards: vec![Card {
            placement: Some(CardPlacement {
                x: 216,
                y: 113,
                width: 528,
                height: 134,
            }),
            show_bar: false,
            show_details: false,
            highlight: Some([183, 232, 255, 255]),
            ..Card::instrument(Metric::Clock, InstrumentShape::Rectangle)
        }],
        presets: Vec::new(),
        page_rotation: Default::default(),
        app_pages: Default::default(),
    }
}

/// One local RGBA preview at the native 960×360 size. This fixed clock sample
/// never consumes the current layout, a user path, or a live device reading.
/// The caller must label the time as an example; this is not an output command
/// or a replacement configuration.
pub fn render_safe_canvas() -> Vec<u8> {
    let sample = Reading {
        clock: Some((9, 41, 0)),
        ..Reading::default()
    };
    Renderer::new()
        .render(&template(), &sample, Path::new(""), 0)
        .to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HEIGHT, RGBA_BYTES, WIDTH, config::Effect, monitor::tiles};

    #[test]
    fn canvas_is_one_static_clock_and_does_not_inherit_any_layout_or_assets() {
        let config = template();
        assert!(config.validate().is_ok());
        assert!(config.presets.is_empty() && config.background.path.is_empty());
        assert_eq!(config.background.effect, Effect::Off);
        assert!(!config.display.flip);
        assert_eq!(config.cards.len(), 1);
        let card = &config.cards[0];
        assert_eq!(card.metric, Metric::Clock);
        assert!(!card.show_details && !card.show_bar);
        let tile = tiles(&config)[0];
        assert_eq!(
            (tile.x * 2 + tile.w, tile.y * 2 + tile.h),
            (WIDTH as u32, HEIGHT as u32)
        );

        let frame = render_safe_canvas();
        assert_eq!(frame.len(), RGBA_BYTES);
        assert_eq!(&frame[..4], &[16, 24, 39, 255]);
        assert!(frame.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        let center = ((tile.y + 2) as usize * WIDTH + (tile.x + 30) as usize) * 4;
        assert_ne!(&frame[center..center + 4], &frame[..4]);
        assert_eq!(frame, render_safe_canvas());
    }
}
