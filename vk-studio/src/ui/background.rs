use eframe::egui::{self, Color32};
use vk_core::config::{Background, BackgroundGradient};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fill {
    Default,
    Solid,
    Linear,
    Radial,
}
impl Fill {
    fn current(background: &Background) -> Self {
        match background.gradient {
            Some(BackgroundGradient::Linear { .. }) => Self::Linear,
            Some(BackgroundGradient::Radial { .. }) => Self::Radial,
            None if background.solid.is_some() => Self::Solid,
            None => Self::Default,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Default => "默认底色",
            Self::Solid => "自定义纯色",
            Self::Linear => "线性双色渐变",
            Self::Radial => "径向双色渐变",
        }
    }

    fn apply(self, background: &mut Background) {
        let colors = match background.gradient {
            Some(
                BackgroundGradient::Linear { colors, .. }
                | BackgroundGradient::Radial { colors, .. },
            ) => colors,
            None => [background.solid.unwrap_or([14, 23, 38]), [56, 65, 118]],
        };
        background.solid = (self == Self::Solid).then_some(colors[0]);
        background.gradient = match self {
            Self::Linear => Some(BackgroundGradient::Linear {
                colors,
                start: [0, 500],
                end: [1000, 500],
            }),
            Self::Radial => Some(BackgroundGradient::Radial {
                colors,
                center: [500, 500],
                radius: 900,
            }),
            Self::Default | Self::Solid => None,
        };
    }
}

pub(super) fn fill_controls(ui: &mut egui::Ui, background: &mut Background) {
    let before = Fill::current(background);
    let mut choice = before;
    egui::ComboBox::from_id_salt("background_fill")
        .selected_text(choice.label())
        .show_ui(ui, |ui| {
            for fill in [Fill::Default, Fill::Solid, Fill::Linear, Fill::Radial] {
                ui.selectable_value(&mut choice, fill, fill.label());
            }
        });
    if choice != before {
        choice.apply(background);
    }
    match &mut background.gradient {
        Some(BackgroundGradient::Linear { colors, start, end }) => {
            color_pair(ui, colors, ["起点", "终点"]);
            let mut direction = (*start, *end);
            let directions = [
                (([0, 500], [1000, 500]), "左 → 右"),
                (([500, 0], [500, 1000]), "上 → 下"),
                (([0, 0], [1000, 1000]), "左上 → 右下"),
                (([0, 1000], [1000, 0]), "左下 → 右上"),
            ];
            let direction_label = directions
                .iter()
                .find_map(|(value, label)| (*value == direction).then_some(*label))
                .unwrap_or("自定义方向");
            egui::ComboBox::from_id_salt("gradient_direction")
                .selected_text(direction_label)
                .show_ui(ui, |ui| {
                    for (value, label) in directions {
                        ui.selectable_value(&mut direction, value, label);
                    }
                });
            (*start, *end) = direction;
        }
        Some(BackgroundGradient::Radial {
            colors,
            center,
            radius,
        }) => {
            color_pair(ui, colors, ["圆心", "外缘"]);
            egui::CollapsingHeader::new("位置与半径")
                .id_salt("radial_geometry")
                .show(ui, |ui| {
                    ui.add(
                        egui::Slider::new(&mut center[0], 0..=1000)
                            .text("水平位置")
                            .suffix("‰"),
                    );
                    ui.add(
                        egui::Slider::new(&mut center[1], 0..=1000)
                            .text("垂直位置")
                            .suffix("‰"),
                    );
                    ui.add(egui::Slider::new(radius, 1..=1000).text("半径").suffix("‰"));
                });
        }
        None => {
            if let Some(solid) = background.solid.as_mut() {
                ui.horizontal_wrapped(|ui| {
                    ui.color_edit_button_srgb(solid);
                    for rgb in [
                        [245, 245, 247],
                        [232, 238, 245],
                        [20, 20, 22],
                        [14, 23, 38],
                        [28, 20, 33],
                        [16, 29, 24],
                    ] {
                        let (rect, response) =
                            ui.allocate_exact_size(egui::vec2(16., 17.), egui::Sense::click());
                        ui.painter().rect_filled(
                            rect,
                            3.,
                            Color32::from_rgb(rgb[0], rgb[1], rgb[2]),
                        );
                        if response.clicked() {
                            *solid = rgb;
                        }
                    }
                });
            }
        }
    }
    if !background.path.is_empty() && choice != Fill::Default {
        ui.small("壁纸可用时优先显示壁纸；清除壁纸即可查看当前底色。");
    }
}

fn color_pair(ui: &mut egui::Ui, colors: &mut [[u8; 3]; 2], labels: [&str; 2]) {
    ui.horizontal_wrapped(|ui| {
        for (color, label) in colors.iter_mut().zip(labels) {
            ui.label(label);
            ui.color_edit_button_srgb(color);
        }
    });
}

#[cfg(test)]
#[test]
fn switching_background_modes_seeds_colors_without_resetting_wallpaper_and_effects() {
    use vk_core::config::Effect;

    let mut background = Background {
        path: "wallpaper.png".into(),
        solid: Some([12, 34, 56]),
        effect: Effect::Wave,
        ..Background::default()
    };
    assert_eq!(Fill::current(&background), Fill::Solid);
    Fill::Linear.apply(&mut background);
    assert_eq!(Fill::current(&background), Fill::Linear);
    let Some(BackgroundGradient::Linear { colors, .. }) = background.gradient else {
        panic!("linear mode must create a gradient");
    };
    assert_eq!(colors[0], [12, 34, 56]);
    Fill::Radial.apply(&mut background);
    assert!(
        matches!(background.gradient, Some(BackgroundGradient::Radial { colors: radial, .. }) if radial == colors)
    );
    Fill::Solid.apply(&mut background);
    assert_eq!(background.solid, Some([12, 34, 56]));
    Fill::Default.apply(&mut background);
    assert_eq!(Fill::current(&background), Fill::Default);
    assert_eq!(background.path, "wallpaper.png");
    assert_eq!(background.effect, Effect::Wave);
}
