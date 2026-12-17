//! An in-window view of the existing offline diagnostic chart, not a device action.
use eframe::egui;
use vk_core::{HEIGHT, RGBA_BYTES, WIDTH, monitor::Tile, preview::test_chart};

const TITLE: &str = "离线方向与色条参照";
const NOTICE: &str = "软件参照，不发送设备。仅对照画布方向，不验证 USB 方向或实体屏颜色。";

type Chart = (egui::Id, egui::TextureHandle);

fn chart_key() -> egui::Id {
    egui::Id::new("offline-reference-texture")
}

pub(in crate::ui) fn leave(ctx: &egui::Context) {
    let header = ctx.data_mut(|d| {
        let header = d.get_temp::<Chart>(chart_key()).map(|(header, _)| header);
        d.remove::<Chart>(chart_key());
        header
    });
    if let Some(header) = header {
        if let Some(state) = egui::collapsing_header::CollapsingState::load(ctx, header) {
            state.remove(ctx);
        }
        // End any ongoing animation so returning cannot briefly reopen the body.
        ctx.animate_bool_with_time(header, false, 0.);
    }
}

pub(in crate::ui) fn show(ui: &mut egui::Ui) {
    let key = chart_key();
    let section = egui::CollapsingHeader::new(TITLE)
        .id_salt("offline-orientation-reference")
        .show(ui, |ui| {
            ui.small(NOTICE);
            let cached = ui
                .ctx()
                .data(|d| d.get_temp::<Chart>(key))
                .map(|(_, texture)| texture);
            let new_texture = cached.is_none();
            let texture = cached.or_else(|| {
                let mut rgba = vec![0; RGBA_BYTES];
                test_chart(&mut rgba).ok()?;
                Some(ui.ctx().load_texture(
                    "offline-orientation-reference",
                    egui::ColorImage::from_rgba_unmultiplied([WIDTH, HEIGHT], &rgba),
                    egui::TextureOptions::NEAREST,
                ))
            });
            let Some(texture) = texture else {
                ui.small("软件参照不可用。");
                return None;
            };
            let width = ui.available_width().min(600.);
            let size = egui::vec2(width, width * HEIGHT as f32 / WIDTH as f32);
            for (label, flipped) in [("正常 · 0°", false), ("画布翻转 · 180°", true)] {
                ui.small(label);
                let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                ui.painter()
                    .image(texture.id(), rect, chart_uv(flipped), egui::Color32::WHITE);
            }
            new_texture.then_some(texture)
        });
    match section.body_returned {
        None => ui.ctx().data_mut(|d| d.remove::<Chart>(key)),
        Some(Some(texture)) => ui
            .ctx()
            .data_mut(|d| d.insert_temp(key, (section.header_response.id, texture))),
        Some(None) => {}
    }
}

fn chart_uv(flipped: bool) -> egui::Rect {
    // Use the same canvas transform as card placement and touch rehearsal.
    let corner = |x, y| {
        let pixel = Tile { x, y, w: 1, h: 1 };
        let pixel = if flipped { pixel.flipped() } else { pixel };
        egui::pos2(
            pixel.x as f32 / (WIDTH - 1) as f32,
            pixel.y as f32 / (HEIGHT - 1) as f32,
        )
    };
    // Ordered UVs preserve the reversed corners; do not normalize this rect.
    egui::Rect::from_min_max(
        corner(0, 0),
        corner((WIDTH - 1) as u32, (HEIGHT - 1) as u32),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{App, Paint};
    use std::{path::PathBuf, sync::mpsc};

    #[test]
    fn reference_opens_the_fixed_chart_and_flips_both_axes() {
        let ctx = egui::Context::default();
        let paint = Paint::from(true, 0);
        paint.apply(&ctx, true);
        let draw = |time, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800., 900.),
                    )),
                    time: Some(time),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, show);
                },
            )
        };
        let closed = draw(0., vec![]);
        let pos = closed
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == TITLE => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("the reference header is visible");
        let hit = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        assert!(
            !closed
                .textures_delta
                .set
                .iter()
                .any(|(_, d)| d.image.size() == [WIDTH, HEIGHT])
        );
        draw(0.01, vec![egui::Event::PointerMoved(pos), hit(true)]);
        let opening = draw(0.02, vec![hit(false)]);
        let opened = draw(0.5, vec![]);
        let (id, delta) = opening
            .textures_delta
            .set
            .iter()
            .chain(&opened.textures_delta.set)
            .find(|(_, d)| d.image.size() == [WIDTH, HEIGHT])
            .expect("one lazy chart texture");
        let egui::ImageData::Color(image) = &delta.image;
        assert_eq!(
            image.pixels[12 * WIDTH + 20],
            egui::Color32::from_rgb(10, 10, 14)
        );
        assert_eq!(
            image.pixels[335 * WIDTH + 840],
            egui::Color32::from_rgb(244, 96, 82)
        );
        let meshes = ctx.tessellate(opened.shapes, opened.pixels_per_point);
        let mut vertices: Vec<_> = meshes
            .iter()
            .filter_map(|p| match &p.primitive {
                egui::epaint::Primitive::Mesh(mesh) if mesh.texture_id == *id => {
                    Some(&mesh.vertices)
                }
                _ => None,
            })
            .flatten()
            .collect();
        vertices.sort_by(|a, b| {
            a.pos
                .y
                .total_cmp(&b.pos.y)
                .then_with(|| a.pos.x.total_cmp(&b.pos.x))
        });
        assert_eq!(vertices.len(), 8);
        assert_eq!(vertices[0].uv, egui::Pos2::ZERO);
        assert_eq!(vertices[3].uv, egui::pos2(1., 1.));
        assert_eq!(vertices[4].uv, egui::pos2(1., 1.));
        assert_eq!(vertices[7].uv, egui::Pos2::ZERO);
        draw(0.51, vec![egui::Event::PointerMoved(pos), hit(true)]);
        let closing = draw(0.52, vec![hit(false)]);
        let closed = draw(1., vec![]);
        assert!(
            closing.textures_delta.free.contains(id) || closed.textures_delta.free.contains(id)
        );
    }

    #[test]
    fn compact_device_scroll_reaches_the_chart_and_navigation_reopens_closed() {
        use crate::ui::{Job, tests::state};

        let ctx = egui::Context::default();
        let (tx, jobs) = mpsc::sync_channel(16);
        let (_backend, rx) = mpsc::sync_channel(4);
        let mut app = App::new(tx, rx, Default::default(), PathBuf::new(), None);
        app.power_plan = Some(crate::ui::power_plan::test_panel());
        let mut state = state("orientation-device", 9);
        // A connected, stale snapshot shows the operational sections without polling for sensor rows.
        state.sample_stale = true;
        app.apply_status(state);
        let draft = app.draft.clone();
        let mut time = 0.;
        let mut draw = |events| {
            time += 0.10;
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(470., 410.),
                    )),
                    time: Some(time),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let locate = |frame: &egui::FullOutput, label| {
            frame.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    let pos = t.pos + t.galley.size() / 2.;
                    shape.clip_rect.contains(pos).then_some(pos)
                }
                _ => None,
            })
        };
        let click = |draw: &mut dyn FnMut(Vec<egui::Event>) -> egui::FullOutput, pos| {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            draw(vec![egui::Event::PointerMoved(pos), button(true)]);
            draw(vec![button(false)])
        };
        let initial = draw(vec![]);
        let device = click(&mut draw, locate(&initial, "设备与自检").unwrap());
        assert!(
            locate(&device, TITLE).is_none(),
            "reference starts below existing controls"
        );
        let scroll_to_chart = |draw: &mut dyn FnMut(Vec<egui::Event>) -> egui::FullOutput,
                               mut frame: egui::FullOutput| {
            for _ in 0..12 {
                if let Some(pos) = locate(&frame, TITLE) {
                    return pos;
                }
                frame = draw(vec![
                    egui::Event::PointerMoved(egui::pos2(220., 330.)),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0., -420.),
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
            }
            locate(&frame, TITLE).expect("the chart header is reachable by the real Device scroll")
        };
        let title = scroll_to_chart(&mut draw, device);
        let opened = click(&mut draw, title);
        let chart = opened
            .textures_delta
            .set
            .iter()
            .find(|(_, delta)| delta.image.size() == [WIDTH, HEIGHT])
            .map(|(id, _)| *id)
            .expect("the real Device workspace allocates the chart only after opening");
        let themes = click(&mut draw, locate(&opened, "主题库").unwrap());
        assert!(themes.textures_delta.free.contains(&chart));
        assert!(ctx.data(|d| d.get_temp::<Chart>(chart_key()).is_none()));
        let returned = click(&mut draw, locate(&themes, "设备与自检").unwrap());
        assert!(
            !returned
                .textures_delta
                .set
                .iter()
                .any(|(_, d)| d.image.size() == [WIDTH, HEIGHT])
        );
        assert!(ctx.data(|d| d.get_temp::<Chart>(chart_key()).is_none()));
        let title = scroll_to_chart(&mut draw, returned);
        let reopened = click(&mut draw, title);
        assert!(
            reopened
                .textures_delta
                .set
                .iter()
                .any(|(_, d)| d.image.size() == [WIDTH, HEIGHT])
        );
        assert!(jobs.try_iter().all(|job| matches!(job, Job::WakePreview)));
        assert_eq!(app.draft, draft);
    }
}
