use super::*;

impl App {
    pub(super) fn inspector_ui(&mut self, ui: &mut egui::Ui, paint: Paint) {
        ui.spacing_mut().item_spacing.y = 8.;
        ui.horizontal(|u| {
            u.label(RichText::new("属性检查器").size(14.).strong());
            u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                u.label(eyebrow("960 × 360", paint));
            });
        });
        paint
            .panel(paint.control, 4)
            .corner_radius(10)
            .stroke(egui::Stroke::new(1.0_f32, paint.line))
            .show(ui, |u| {
                let width = (u.available_width() - 5.) / 2.;
                u.horizontal(|u| {
                    u.spacing_mut().item_spacing.x = 5.;
                    for (item, label) in
                        [(Inspector::Card, "组件"), (Inspector::Background, "背景")]
                    {
                        if segment(u, label, item == self.inspector, width, paint).clicked() {
                            self.inspector = item;
                        }
                    }
                });
            });
        ui.add_space(2.);
        if !self.online {
            section(ui, paint, |u| {
                u.label(RichText::new("等待后台连接").strong());
                u.label(eyebrow("连接后即可修改副屏布局和背景。", paint));
            });
            return;
        }
        match self.inspector {
            Inspector::Card => self.card_panel(ui, paint),
            Inspector::Background => self.visual(ui, paint),
        }
    }

    fn card_panel(&mut self, ui: &mut egui::Ui, paint: Paint) {
        self.active = self.active.min(self.draft.cards.len().saturating_sub(1));
        let Some(card) = self.draft.cards.get(self.active) else {
            return;
        };
        let metric = card.metric;
        let [r, g, b, _] = card.border.unwrap_or(card.accent);
        let tint = Color32::from_rgb(r, g, b);
        let (kind, detail) = metric_info(metric);
        section(ui, paint, |u| {
            u.horizontal(|u| {
                let (area, _) = u.allocate_exact_size(egui::vec2(38., 38.), egui::Sense::hover());
                u.painter().rect_filled(
                    area,
                    9.,
                    Color32::from_rgb(
                        mix(paint.canvas.r(), r),
                        mix(paint.canvas.g(), g),
                        mix(paint.canvas.b(), b),
                    ),
                );
                metric_icon(u.painter(), area.center(), metric, tint);
                u.vertical(|u| {
                    u.spacing_mut().item_spacing.y = 3.;
                    u.label(RichText::new(metric.label()).size(16.).strong());
                    u.label(eyebrow(
                        &format!("第 {:02} 个组件 · {kind}", self.active + 1),
                        paint,
                    ));
                });
            });
        });
        ui.add_space(2.);
        title(ui, "布局与数据", paint);
        section(ui, paint, |u| {
            u.label(RichText::new("组件宽度").size(12.).strong());
            paint.panel(paint.control, 4).corner_radius(9).show(u, |u| {
                u.horizontal(|u| {
                    u.spacing_mut().item_spacing.x = 4.;
                    let w = (u.available_width() - 8.) / 3.;
                    for span in 1..=3 {
                        let next = with_span(&self.draft.cards, self.active, span);
                        let selected = self.draft.cards[self.active].span == span;
                        if u.add_enabled_ui(next.is_some(), |u| {
                            segment(u, &format!("{span} 栏"), selected, w, paint)
                        })
                        .inner
                        .on_disabled_hover_text("此宽度会让布局超过四行")
                        .clicked()
                            && let Some(next) = next
                        {
                            self.draft.cards = next;
                        }
                    }
                });
            });
            settings_rule(u, paint);
            let c = &mut self.draft.cards[self.active];
            u.horizontal(|u| {
                u.label("显示数据");
                u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                    egui::ComboBox::from_id_salt("metric")
                        .width(112.)
                        .selected_text(c.metric.label())
                        .show_ui(u, |u| {
                            for m in Metric::ALL {
                                u.selectable_value(&mut c.metric, m, m.label());
                            }
                        });
                });
            });
            u.add(egui::Label::new(eyebrow(detail, paint)).wrap());
        });
        ui.add_space(2.);
        ui.horizontal(|u| {
            title(u, "配色", paint);
            u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                let c = &mut self.draft.cards[self.active];
                let custom = c.border.is_some() || c.progress.is_some() || c.highlight.is_some();
                if u.add_enabled(custom, egui::Button::new("恢复默认").frame(false))
                    .clicked()
                {
                    c.border = None;
                    c.progress = None;
                    c.highlight = None;
                }
            });
        });
        section(ui, paint, |u| {
            let c = &mut self.draft.cards[self.active];
            color_row(u, paint, "边框", &mut c.border, c.accent);
            settings_rule(u, paint);
            color_row(u, paint, "进度条", &mut c.progress, c.accent);
            settings_rule(u, paint);
            color_row(u, paint, "数值高亮", &mut c.highlight, [242, 246, 253, 255]);
        });
        ui.add_space(2.);
        title(ui, "组件操作", paint);
        section(ui, paint, |u| {
            let n = self.draft.cards.len();
            let prev = self
                .active
                .checked_sub(1)
                .and_then(|i| reordered(&self.draft.cards, self.active, i).map(|v| (i, v)));
            let next = reordered(&self.draft.cards, self.active, self.active + 1)
                .map(|v| (self.active + 1, v));
            let copies = duplicate(&self.draft.cards, self.active);
            u.horizontal(|u| {
                let w = (u.available_width() - 3. * u.spacing().item_spacing.x) / 4.;
                for (label, target) in [("提前", prev), ("后移", next)] {
                    if action(u, w, target.is_some(), egui::Button::new(label))
                        .on_disabled_hover_text("已到边界，或移动后会超过四行")
                        .clicked()
                        && let Some((idx, cards)) = target
                    {
                        self.active = idx;
                        self.draft.cards = cards;
                    }
                }
                if action(u, w, copies.is_some(), egui::Button::new("复制"))
                    .on_disabled_hover_text("复制后会超过四行或九个组件")
                    .clicked()
                    && let Some(copies) = copies
                {
                    self.active += 1;
                    self.draft.cards = copies;
                }
                if action(
                    u,
                    w,
                    n > 1,
                    egui::Button::new(RichText::new("移除").color(paint.error)).frame(false),
                )
                .on_disabled_hover_text("至少保留一个组件")
                .on_hover_text("移除所选组件，可撤销")
                .clicked()
                {
                    self.draft.cards.remove(self.active);
                    self.active = self.active.min(n - 2);
                }
            });
        });
        egui::CollapsingHeader::new("更多样式与显示选项").show(ui, |ui| {
            section(ui, paint, |u| {
                use vk_core::config::CardStyle;
                let c = &mut self.draft.cards[self.active];
                egui::ComboBox::from_id_salt("card_style")
                    .selected_text(c.style.label())
                    .show_ui(u, |u| {
                        for style in CardStyle::ALL
                            .into_iter()
                            .filter(|style| style.supports(c.metric))
                        {
                            u.selectable_value(&mut c.style, style, style.label());
                        }
                    });
                settings_rule(u, paint);
                setting_switch(u, "进度条", &mut c.show_bar, paint);
                settings_rule(u, paint);
                setting_switch(u, "温度、功耗和显存", &mut c.show_details, paint);
                settings_rule(u, paint);
                setting_switch(u, "标题分割线", &mut c.show_divider, paint);
                u.horizontal(|u| {
                    for [r, g, b] in [
                        [0, 122, 255],
                        [52, 199, 89],
                        [175, 82, 222],
                        [255, 45, 85],
                        [255, 149, 0],
                        [90, 200, 250],
                        [29, 29, 31],
                        [245, 245, 247],
                    ] {
                        let (rect, resp) =
                            u.allocate_exact_size(egui::vec2(15., 17.), egui::Sense::click());
                        let rgba = [r, g, b, 255];
                        u.painter()
                            .rect_filled(rect, 3., Color32::from_rgb(r, g, b));
                        if resp.on_hover_text(rgba_hex(rgba)).clicked() {
                            c.accent = rgba;
                            c.border = None;
                            c.progress = None;
                        }
                    }
                });
            });
            ui.add_space(2.);
        });
        ui.add_space(5.);
    }
}

pub(super) fn section<R>(ui: &mut egui::Ui, paint: Paint, f: impl FnOnce(&mut egui::Ui) -> R) -> R {
    paint
        .group(10)
        .show(ui, |u| {
            let width = u.available_width();
            u.set_min_width(width);
            f(u)
        })
        .inner
}
pub(super) fn title(ui: &mut egui::Ui, label: &str, paint: Paint) {
    ui.label(
        RichText::new(label)
            .size(12.)
            .strong()
            .color(paint.secondary),
    );
}
fn segment(
    ui: &mut egui::Ui,
    label: &str,
    selected: bool,
    width: f32,
    paint: Paint,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width.max(1.), 28.), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            label,
        )
    });
    let painter = ui.painter_at(rect);
    if selected || response.hovered() {
        painter.rect_filled(rect, 7, if selected { paint.card } else { paint.hover });
    }
    if selected {
        painter.rect_stroke(
            rect,
            7,
            egui::Stroke::new(1.0_f32, paint.strong),
            egui::StrokeKind::Inside,
        );
        workspace::selection_mark(&painter, rect, paint);
    }
    // Preserve space for the selected mark, including at narrow inspector widths.
    painter
        .with_clip_rect(rect.shrink2(egui::vec2(10.0_f32.min(rect.width() / 2.), 0.)))
        .text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(13.),
            if selected { paint.ink } else { paint.secondary },
        );
    workspace::focus_ring(ui, &response, paint, 7);
    response
}
fn settings_rule(ui: &mut egui::Ui, paint: Paint) {
    let width = ui.available_width();
    let (rule, _) = ui.allocate_exact_size(egui::vec2(width, 1.), egui::Sense::hover());
    let inset = 6.0_f32.min(width / 2.);
    ui.painter().hline(
        (rule.left() + inset)..=(rule.right() - inset),
        rule.center().y,
        egui::Stroke::new(1.0_f32, paint.line),
    );
}
fn setting_switch(
    ui: &mut egui::Ui,
    label: &str,
    checked: &mut bool,
    paint: Paint,
) -> egui::Response {
    const TRACK: f32 = 34.;
    let width = ui.available_width();
    let galley = egui::WidgetText::from(label).into_galley(
        ui,
        Some(egui::TextWrapMode::Wrap),
        (width - TRACK - 16.).max(1.),
        egui::TextStyle::Body,
    );
    let height = (galley.size().y + 8.).max(28.);
    let (rect, mut response) =
        ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    if response.clicked() {
        *checked = !*checked;
        response.mark_changed();
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *checked, label)
    });
    if ui.is_rect_visible(rect) {
        let p = ui.painter_at(rect);
        if response.hovered() {
            p.rect_filled(rect, 7, paint.tint(paint.card));
        }
        p.galley(
            egui::pos2(rect.left() + 3., rect.center().y - galley.size().y / 2.),
            galley,
            paint.ink,
        );
        let track = egui::Rect::from_center_size(
            egui::pos2(rect.right() - 3. - TRACK / 2., rect.center().y),
            egui::vec2(TRACK, 18.),
        );
        let (fill, border, center) = if *checked {
            (paint.blue, paint.blue, track.right() - 9.)
        } else {
            (paint.control, paint.muted, track.left() + 9.)
        };
        p.rect_filled(track, 9, fill);
        p.rect_stroke(
            track,
            9,
            egui::Stroke::new(1.0_f32, border),
            egui::StrokeKind::Inside,
        );
        let thumb = match (ui.visuals().dark_mode, *checked) {
            (true, true) => paint.canvas,
            (false, false) => paint.muted,
            _ => egui::Color32::WHITE,
        };
        p.circle_filled(egui::pos2(center, track.center().y), 6., thumb);
        workspace::focus_ring(ui, &response, paint, 7);
    }
    response
}
fn action(
    ui: &mut egui::Ui,
    width: f32,
    enabled: bool,
    button: egui::Button<'_>,
) -> egui::Response {
    ui.add_enabled_ui(enabled, |u| u.add_sized([width.max(1.), 29.], button))
        .inner
}
fn mix(base: u8, accent: u8) -> u8 {
    ((u16::from(base) * 74 + u16::from(accent) * 26) / 100) as u8
}
fn metric_info(metric: Metric) -> (&'static str, &'static str) {
    match metric {
        Metric::Cpu => ("硬件监控", "显示处理器负载、温度和功耗。"),
        Metric::Gpu => ("硬件监控", "显示显卡负载、显存和功耗。"),
        Metric::Memory => ("硬件监控", "显示内存用量与占用比例。"),
        Metric::Network => ("网络监控", "显示当前上传和下载速率。"),
        Metric::Music => ("媒体播放", "显示曲目、艺人和可用的封面。"),
        Metric::Clock => ("时间", "按本机时区显示时、分、秒。"),
    }
}
fn rgba_hex(rgba: [u8; 4]) -> String {
    let [r, g, b, a] = rgba;
    if a == 255 {
        format!("#{r:02X}{g:02X}{b:02X}")
    } else {
        format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
    }
}
fn color_row(
    ui: &mut egui::Ui,
    paint: Paint,
    label: &str,
    color: &mut Option<[u8; 4]>,
    fallback: [u8; 4],
) {
    let mut rgba = color.unwrap_or(fallback);
    ui.horizontal(|u| {
        u.label(label);
        u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
            let id = u.id().with(label);
            u.push_id(id, |u| {
                let resp = u
                    .color_edit_button_srgba_unmultiplied(&mut rgba)
                    .on_hover_text("点击编辑颜色与透明度");
                if resp.changed() {
                    *color = Some(rgba);
                }
            });
            u.label(
                RichText::new(rgba_hex(rgba))
                    .monospace()
                    .size(10.5)
                    .color(paint.secondary),
            );
        });
    });
}

fn duplicate(cards: &[Card], index: usize) -> Option<Vec<Card>> {
    if cards.len() >= 9 {
        return None;
    }
    let selected = cards.get(index)?.clone();
    let mut next = cards.to_vec();
    next.insert(index + 1, selected);
    (layout(&next).1 <= 4).then_some(next)
}
fn metric_icon(p: &egui::Painter, c: egui::Pos2, m: Metric, color: Color32) {
    let stroke = egui::Stroke::new(1.45_f32, color);
    let pt = |x, y| c + egui::vec2(x, y);
    let line = |x, y, a, b| {
        p.line_segment([pt(x, y), pt(a, b)], stroke);
    };
    let outline = |w, h| {
        p.rect_stroke(
            egui::Rect::from_center_size(c, egui::vec2(w, h)),
            2.,
            stroke,
            egui::StrokeKind::Inside,
        );
    };
    match m {
        Metric::Cpu => {
            outline(15., 15.);
            outline(7., 7.);
            for k in [-4., 4.] {
                line(-11., k, -8., k);
                line(8., k, 11., k);
                line(k, -11., k, -8.);
                line(k, 8., k, 11.);
            }
        }
        Metric::Gpu => {
            outline(19., 13.);
            p.circle_stroke(pt(-2., 0.), 3.5, stroke);
            line(5., -2., 8., -2.);
            line(5., 2., 8., 2.);
        }
        Metric::Memory => {
            outline(19., 12.);
            for x in [-6., -2., 2., 6.] {
                line(x, 2., x, 6.);
            }
        }
        Metric::Network => {
            line(-5., 7., -5., -6.);
            line(-5., -6., -8., -3.);
            line(-5., -6., -2., -3.);
            line(5., -7., 5., 6.);
            line(5., 6., 8., 3.);
            line(5., 6., 2., 3.);
        }
        Metric::Clock => {
            p.circle_stroke(c, 9., stroke);
            line(0., 0., 0., -5.);
            line(0., 0., 5., 0.);
        }
        Metric::Music => {
            line(-3., 5., -3., -6.);
            line(5., 3., 5., -8.);
            line(-3., -6., 5., -8.);
            p.circle_filled(pt(-5., 5.), 2.7, color);
            p.circle_filled(pt(3., 3.), 2.7, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nonfocused_segments_paint_a_distinct_selection_mark() {
        for dark in [false, true] {
            for accent in 0..workspace::ACCENTS.len() {
                let ctx = egui::Context::default();
                let paint = Paint::from(dark, accent);
                paint.apply(&ctx, dark);
                let mut selected = None;
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(194., 100.),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |u| {
                            u.horizontal(|u| {
                                let on = segment(u, "Selected", true, 65., paint);
                                let off = segment(u, "Other", false, 65., paint);
                                assert!(!on.has_focus() && !off.has_focus());
                                selected = Some(on.rect);
                            });
                        });
                    },
                );
                let on = selected.unwrap();
                let marks: Vec<_> = output
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Rect(r) if r.fill == paint.blue => Some(r.rect),
                        _ => None,
                    })
                    .collect();
                assert_eq!(marks.len(), 1, "dark={dark}, accent={accent}");
                assert!(on.contains_rect(marks[0]));
                assert!(marks[0].width() <= 3. && marks[0].right() - on.left() < 10.);
            }
        }
    }

    #[test]
    fn grouped_controls_keep_geometry_and_keyboard_activation() {
        for (dark, width) in [(true, 210.), (false, 280.)] {
            let ctx = egui::Context::default();
            let paint = Paint::from(dark, 0);
            paint.apply(&ctx, dark);
            let mut checked = false;
            let mut current = 0;
            let mut ids = None;
            for key in [None, Some(egui::Key::Space), Some(egui::Key::Enter)] {
                if let (Some((switch, segment)), Some(key)) = (ids, key) {
                    ctx.memory_mut(|m| {
                        m.request_focus(if key == egui::Key::Space {
                            switch
                        } else {
                            segment
                        });
                    });
                }
                let events = key
                    .into_iter()
                    .map(|key| egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    })
                    .collect();
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 190.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |u| {
                            let right = u.max_rect().right();
                            let w = u.available_width() / 2. - 4.;
                            let tab = segment(u, "Background", current == 1, w, paint);
                            if tab.clicked() {
                                current = 1;
                            }
                            let sw = setting_switch(
                                u,
                                "Show temperature and power",
                                &mut checked,
                                paint,
                            );
                            assert!(tab.rect.right() <= right);
                            assert!(sw.rect.right() <= right);
                            assert!(!sw.rect.intersects(tab.rect));
                            ids = Some((sw.id, tab.id));
                        });
                    },
                );
            }
            assert!(checked, "Space must activate the focused checkbox");
            assert_eq!(current, 1, "Enter must activate the focused segment");
        }
    }
    #[test]
    fn duplicating_keeps_visual_settings_without_exceeding_the_layout() {
        let mut c = Card::metric(Metric::Gpu);
        c.border = Some([1, 2, 3, 16]);
        c.span = 3;
        let result = duplicate(&[c.clone(), Card::default()], 0).unwrap();
        assert_eq!(result[0], result[1]);
        assert_eq!(result[2].metric, Metric::Cpu);
        assert!(duplicate(&[c.clone(), c.clone(), c.clone(), c], 0).is_none());
        assert!(duplicate(&[], 0).is_none());
    }
    #[test]
    fn displayed_hex_distinguishes_translucent_from_opaque_colors() {
        assert_eq!(rgba_hex([10, 27, 240, 255]), "#0A1BF0");
        assert_eq!(rgba_hex([10, 27, 240, 128]), "#0A1BF080");
    }
}
