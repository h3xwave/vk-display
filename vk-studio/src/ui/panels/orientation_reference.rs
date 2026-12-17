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

pub(super) fn show(ui: &mut egui::Ui) {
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
    fn device_overview_opens_the_fixed_chart_and_flips_both_axes_without_commands() {
        let ctx = egui::Context::default();
        let paint = Paint::from(true, 0);
        paint.apply(&ctx, true);
        let (tx, jobs) = mpsc::sync_channel(4);
        let (_backend, rx) = mpsc::sync_channel(4);
        let mut app = App::new(tx, rx, Default::default(), PathBuf::new(), None);
        let draft = app.draft.clone();
        let mut draw = |time, events| {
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
                    egui::CentralPanel::default().show(ctx, |ui| app.device_overview(ui, paint));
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
            .expect("the entry is visible in the real device overview");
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
        assert!(jobs.try_recv().is_err());
        assert_eq!(app.draft, draft);
    }

    #[test]
    fn workspace_navigation_releases_the_chart_and_reopens_closed() {
        use crate::ui::Job;

        let ctx = egui::Context::default();
        let (tx, jobs) = mpsc::sync_channel(16);
        let (_backend, rx) = mpsc::sync_channel(4);
        let mut app = App::new(tx, rx, Default::default(), PathBuf::new(), None);
        let draft = app.draft.clone();
        let mut time = 0.;
        let mut draw = |events| {
            time += 0.05;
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
                |ctx| app.draw_workspace(ctx),
            )
        };
        let pos = |frame: &egui::FullOutput, label| {
            frame
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        Some(t.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing workspace label: {label}"))
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let initial = draw(vec![]);
        let mut click = |pos| {
            draw(vec![egui::Event::PointerMoved(pos), button(pos, true)]);
            draw(vec![button(pos, false)])
        };
        let device = click(pos(&initial, "设备与自检"));
        let opened = click(pos(&device, TITLE));
        let chart = opened
            .textures_delta
            .set
            .iter()
            .find(|(_, delta)| delta.image.size() == [WIDTH, HEIGHT])
            .map(|(id, _)| *id)
            .expect("the real Device workspace allocates the chart only after opening");
        let themes = click(pos(&opened, "主题库"));
        assert!(themes.textures_delta.free.contains(&chart));
        assert!(ctx.data(|d| d.get_temp::<Chart>(chart_key()).is_none()));
        let returned = click(pos(&themes, "设备与自检"));
        assert!(
            !returned
                .textures_delta
                .set
                .iter()
                .any(|(_, d)| d.image.size() == [WIDTH, HEIGHT])
        );
        assert!(ctx.data(|d| d.get_temp::<Chart>(chart_key()).is_none()));
        let reopened = click(pos(&returned, TITLE));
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
