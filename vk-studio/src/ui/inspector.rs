mod text;

use super::{
    dual_fan::{fan_channel_option, fan_id_label, fan_name},
    *,
};
use vk_core::{
    config::{CardPlacement, DialArc, FanField, InstrumentShape},
    icons::Icon,
    ipc::{MediaAction, MediaControlError},
    monitor::Reading,
};

impl App {
    pub(super) fn inspector_ui(&mut self, ui: &mut egui::Ui, paint: Paint) {
        ui.spacing_mut().item_spacing.y = 8.;
        ui.horizontal(|u| {
            u.label(RichText::new("属性检查器").size(15.).strong());
            u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                chip(u, paint, "960 × 360");
            });
        });
        paint
            .panel(paint.control, 3)
            .corner_radius(10)
            .stroke(egui::Stroke::new(1.0_f32, paint.line))
            .show(ui, |u| {
                let width = (u.available_width() - 5.) / 2.;
                u.horizontal(|u| {
                    u.spacing_mut().item_spacing.x = 5.;
                    for (item, label) in
                        [(Inspector::Card, "组件"), (Inspector::Background, "背景")]
                    {
                        if segment(
                            u,
                            label,
                            item == self.inspector,
                            width,
                            paint,
                            SegmentTone::Accent,
                        )
                        .clicked()
                        {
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
        let (kind, _) = metric_info(metric);
        let label = card.fan_role().map_or(metric.label(), |role| role.label());
        let card_title = card.instrument.as_ref().map_or_else(
            || label.to_owned(),
            |i| format!("{label} · {}", shape_label(i.shape)),
        );
        section(ui, paint, |u| {
            u.horizontal(|u| {
                let (area, _) = u.allocate_exact_size(egui::vec2(36., 36.), egui::Sense::hover());
                u.painter().rect_filled(
                    area,
                    9.,
                    Color32::from_rgb(
                        mix(paint.canvas.r(), r),
                        mix(paint.canvas.g(), g),
                        mix(paint.canvas.b(), b),
                    ),
                );
                u.painter().rect_stroke(
                    area,
                    9.,
                    egui::Stroke::new(1_f32, paint.strong),
                    egui::StrokeKind::Inside,
                );
                metric_icon(u.painter(), area.center(), metric, tint);
                u.vertical(|u| {
                    u.spacing_mut().item_spacing.y = 3.;
                    u.label(RichText::new(&card_title).size(16.).strong());
                    u.label(eyebrow(
                        &format!("第 {:02} 个组件 · {kind}", self.active + 1),
                        paint,
                    ));
                });
            });
        });
        ui.add_space(2.);
        if self.draft.cards[self.active].locked {
            ui.label(eyebrow("图层已锁定；在图层选项中解锁后可编辑。", paint));
            return;
        }
        let picture = self.draft.cards[self.active].metric == Metric::Image;
        if picture {
            self.image_card_controls(ui, paint);
        } else {
            self.instrument_panel(ui, paint);
        }
        if self.draft.cards[self.active].metric == Metric::Music {
            self.music_transport(ui, paint);
        }
        title(ui, "位置与尺寸", paint);
        section(ui, paint, |u| {
            if let Some(placement) = &mut self.draft.cards[self.active].placement {
                placement_fields(u, placement);
                return;
            }
            u.label(RichText::new("组件宽度").size(12.).color(paint.secondary));
            paint
                .panel(paint.control, 2)
                .corner_radius(7)
                .stroke(egui::Stroke::new(1_f32, paint.line))
                .show(u, |u| {
                    u.horizontal(|u| {
                        u.spacing_mut().item_spacing.x = 4.;
                        let w = (u.available_width() - 8.) / 3.;
                        for span in 1..=3 {
                            let next = with_span(&self.draft.cards, self.active, span);
                            let selected = self.draft.cards[self.active].span == span;
                            if u.add_enabled_ui(next.is_some(), |u| {
                                segment(
                                    u,
                                    &format!("{span} 栏"),
                                    selected,
                                    w,
                                    paint,
                                    SegmentTone::Neutral,
                                )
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
        });
        ui.add_space(2.);
        if !picture {
            ui.horizontal(|u| {
                title(u, "配色与视觉", paint);
                u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                    let c = &mut self.draft.cards[self.active];
                    let custom = c.border.is_some()
                        || c.progress.is_some()
                        || c.highlight.is_some()
                        || c.instrument
                            .as_ref()
                            .is_some_and(|i| i.tick_color.is_some());
                    if u.add_enabled(custom, egui::Button::new("恢复默认"))
                        .clicked()
                    {
                        c.border = None;
                        c.progress = None;
                        c.highlight = None;
                        if let Some(instrument) = &mut c.instrument {
                            instrument.tick_color = None;
                        }
                    }
                });
            });
            section(ui, paint, |u| {
                let c = &mut self.draft.cards[self.active];
                if let Some(i) = &mut c.instrument {
                    if radial(i.shape) {
                        color_row(u, paint, "表盘刻度", &mut i.tick_color, c.accent);
                        settings_rule(u, paint);
                    }
                    let progress_label = if radial(i.shape) {
                        "进度弧线"
                    } else {
                        "进度颜色"
                    };
                    color_row(u, paint, progress_label, &mut c.progress, c.accent);
                    settings_rule(u, paint);
                    color_row(u, paint, "中心数值", &mut c.highlight, [242, 246, 253, 255]);
                    settings_rule(u, paint);
                }
                color_row(u, paint, "边框", &mut c.border, c.accent);
                if c.instrument.is_none() {
                    if c.metric != Metric::Text {
                        settings_rule(u, paint);
                        color_row(u, paint, "进度条", &mut c.progress, c.accent);
                    }
                    settings_rule(u, paint);
                    color_row(u, paint, "数值高亮", &mut c.highlight, [242, 246, 253, 255]);
                }
            });
            ui.add_space(2.);
        }
        if self.draft.cards[self.active]
            .metric
            .supports_temperature_warning()
        {
            ui.add_space(2.);
            super::card_temperature::show(ui, paint, &mut self.draft.cards[self.active]);
        }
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
                    egui::Button::new(RichText::new("移除").color(paint.error))
                        .fill(paint.control.lerp_to_gamma(paint.error, 0.10))
                        .stroke(egui::Stroke::new(1_f32, paint.line)),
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
        let legacy = self.draft.cards[self.active].instrument.is_none();
        if legacy && !picture {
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
                    if c.metric != Metric::Text {
                        settings_rule(u, paint);
                        setting_switch(u, "进度条", &mut c.show_bar, paint);
                        if c.metric != Metric::Clock {
                            settings_rule(u, paint);
                            setting_switch(u, "温度、功耗和显存", &mut c.show_details, paint);
                        }
                        settings_rule(u, paint);
                        setting_switch(u, "标题分割线", &mut c.show_divider, paint);
                    }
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
        }
        // Keep the existing actions and styles within their original scroll positions.
        if self.draft.cards[self.active]
            .metric
            .supports_temperature_warning()
        {
            ui.add_space(2.);
            super::card_temperature::show_load(ui, paint, &mut self.draft.cards[self.active]);
        }
        ui.add_space(5.);
    }

    fn music_transport(&mut self, ui: &mut egui::Ui, paint: Paint) {
        let state = self.state.as_ref().filter(|_| self.online);
        let local_pending = self.media_flight.is_some();
        title(ui, "音乐控制", paint);
        let command = section(ui, paint, |u| {
            let Some(state) = state else {
                u.small("连接后台后才能控制本机播放器。");
                return None;
            };
            if state.demo {
                u.small("样例演练只显示模拟曲目，不控制本机播放器。");
                return None;
            }
            let Some(controls) = state
                .media_controls
                .as_ref()
                .filter(|c| !c.session.is_empty())
            else {
                u.small("当前没有可控制的本机媒体会话，或后台不支持媒体控制。");
                return None;
            };
            u.small("控制本机当前播放器。");
            let pending = local_pending || controls.pending;
            if pending {
                u.small("等待播放器确认…");
            } else if let Some(error) = self.media_error.or(controls.error) {
                u.colored_label(paint.warning, media_error_text(error));
            }
            let mut command = None;
            // A press started for an older daemon/session cannot become a
            // click on controls already refreshed to a new authorization.
            u.push_id((&state.instance, &controls.session), |u| {
                u.horizontal_wrapped(|u| {
                    for (label, action) in [
                        ("上一曲", MediaAction::Previous),
                        ("播放 / 暂停", MediaAction::TogglePlayPause),
                        ("下一曲", MediaAction::Next),
                    ] {
                        let request = if pending {
                            None
                        } else {
                            media_request(state, action)
                        };
                        if u.add_enabled(request.is_some(), egui::Button::new(label))
                            .on_disabled_hover_text(if pending {
                                "等待上一次操作确认"
                            } else {
                                "当前播放器不支持此操作"
                            })
                            .clicked()
                        {
                            command = request;
                        }
                    }
                });
            });
            command
        });
        if let Some(command) = command {
            self.send_media(command);
        }
    }

    fn instrument_panel(&mut self, ui: &mut egui::Ui, paint: Paint) {
        let sample_stale = self.state.as_ref().is_some_and(|s| s.sample_stale);
        let instance = self.state.as_ref().map_or("", |s| s.instance.as_str());
        let reading = self
            .state
            .as_ref()
            .filter(|s| !s.sample_stale)
            .map(|s| &s.reading);
        let fans = reading.map_or(&[][..], |r| r.fans.as_slice());
        let role_fans = reading.map_or_else(Default::default, |r| {
            vk_core::monitor::template::RoleFans::from_page(&self.draft.cards, r)
        });
        let card = &mut self.draft.cards[self.active];
        title(ui, "组件形状与样式", paint);
        section(ui, paint, |u| {
            if !matches!(card.metric, Metric::Disk | Metric::Text | Metric::Spectrum) {
                u.label(eyebrow("组件形状", paint));
                let shape = card
                    .instrument
                    .as_ref()
                    .map_or(InstrumentShape::Rectangle, |i| i.shape);
                if let Some(choice) = shape_options(u, paint, shape) {
                    set_shape(card, choice);
                }
                if card.instrument.is_some()
                    && !matches!(card.metric, Metric::Fan | Metric::SystemPower)
                    && u.button("恢复经典矩形")
                        .on_hover_text("保留配色、位置和经典显示选项；清除仪表专用选项。可撤销。")
                        .clicked()
                {
                    restore_classic(card);
                }
                if let Some(i) = &mut card.instrument
                    && radial(i.shape)
                {
                    u.label(eyebrow("表盘弧度", paint));
                    u.horizontal(|u| {
                        u.spacing_mut().item_spacing.x = 3.;
                        let width = (u.available_width() - 6.) / 3.;
                        for (arc, label) in [
                            (DialArc::Deg270, "270°"),
                            (DialArc::Deg360, "360°"),
                            (DialArc::Deg180, "180°"),
                        ] {
                            if segment(u, label, i.arc == arc, width, paint, SegmentTone::Neutral)
                                .clicked()
                            {
                                i.arc = arc;
                            }
                        }
                    });
                }
            }
            settings_rule(u, paint);
            let before = card.metric;
            u.horizontal_wrapped(|u| {
                u.label(RichText::new("数据源").strong());
                egui::ComboBox::from_id_salt("metric")
                    .width(112.)
                    .selected_text(card.metric.label())
                    .show_ui(u, |u| {
                        for m in Metric::ALL.into_iter().filter(|m| *m != Metric::Image) {
                            u.selectable_value(&mut card.metric, m, m.label());
                        }
                    });
            });
            if card.metric != before {
                card.disk_letter = None;
                if !card.metric.supports_temperature_warning() {
                    card.temperature_warning = None;
                    card.load_warning = None;
                }
                if card.metric == Metric::Text {
                    card.text_template = vk_core::config::DEFAULT_TEXT_TEMPLATE.into();
                    if !card.style.supports(card.metric) {
                        card.style = vk_core::config::CardStyle::Classic;
                    }
                } else {
                    card.text_template.clear();
                    card.text_sum = None;
                    card.text_tabular_digits = false;
                    card.text_tabular_units = false;
                }
                if matches!(card.metric, Metric::Disk | Metric::Text | Metric::Spectrum) {
                    card.instrument = None;
                } else if card.metric == Metric::Fan && card.instrument.is_none() {
                    set_shape(card, InstrumentShape::Dial);
                } else if card.metric != Metric::Fan
                    && let Some(i) = &mut card.instrument
                {
                    i.fan_role = None;
                }
            }
            if card.metric == Metric::Fan
                && let Some(i) = &mut card.instrument
            {
                let selected = i.fan_id.as_deref().map_or("自动选择", |id| {
                    reading
                        .and_then(|r| r.selected_fan(Some(id)))
                        .map_or("已选风扇不可用", fan_name)
                });
                egui::ComboBox::from_id_salt("instrument_fan")
                    .width(u.available_width())
                    .truncate()
                    .selected_text(selected)
                    .show_ui(u, |u| {
                        if u.selectable_label(i.fan_id.is_none(), "自动选择").clicked() {
                            i.fan_id = None;
                            i.fan_role = None;
                        }
                        if let Some(reading) = reading {
                            for fan in fans.iter().filter(|f| {
                                reading
                                    .selected_fan(Some(&f.id))
                                    .is_some_and(|chosen| std::ptr::eq(chosen, *f))
                            }) {
                                if fan_channel_option(
                                    u,
                                    instance,
                                    fan,
                                    i.fan_id.as_deref() == Some(&fan.id),
                                    true,
                                ) {
                                    i.fan_id = Some(fan.id.clone());
                                }
                            }
                        }
                    });
                if let Some(id) = i.fan_id.as_deref() {
                    fan_id_label(u, id);
                }
                egui::ComboBox::from_id_salt("instrument_fan_field")
                    .width(u.available_width())
                    .selected_text(fan_field_label(i.fan_field))
                    .show_ui(u, |u| {
                        for field in [FanField::Rpm, FanField::Duty, FanField::Temperature] {
                            u.selectable_value(&mut i.fan_field, field, fan_field_label(field));
                        }
                    });
                u.small(fan_reading_note(
                    reading,
                    sample_stale,
                    i.fan_id.as_deref(),
                    i.fan_field,
                ));
            } else if card.metric == Metric::Text {
                u.push_id(("text_template", self.active), |u| {
                    text::edit(u, card, reading, role_fans);
                });
            } else if card.metric == Metric::Disk {
                let selected = card
                    .disk_letter
                    .map_or_else(|| "自动：首个本地卷".into(), |d| format!("{d}:"));
                egui::ComboBox::from_id_salt("disk_volume")
                    .width(u.available_width())
                    .selected_text(selected)
                    .show_ui(u, |u| {
                        u.selectable_value(&mut card.disk_letter, None, "自动：首个本地卷");
                        for volume in reading.into_iter().flat_map(|r| &r.disk_volumes) {
                            u.selectable_value(
                                &mut card.disk_letter,
                                Some(volume.letter),
                                format!("{}:", volume.letter),
                            );
                        }
                    });
                let font = |b: u64| format!("{:.1} GiB", b as f64 / 1_073_741_824.);
                if let Some(volume) = reading.and_then(|r| r.disk_volume(card.disk_letter)) {
                    if let Some(space) = volume.space {
                        u.small(format!(
                            "{}: 可用 {} / 总量 {}",
                            volume.letter,
                            font(space.available_bytes),
                            font(space.total_bytes)
                        ));
                    } else {
                        u.small(format!("{}: 当前无容量读数", volume.letter));
                    }
                } else {
                    u.small("当前没有该本地卷的容量读数。");
                }
                u.small(reading.map_or_else(
                    || vk_core::disk_capacity::machine_io_label(None, None),
                    |r| r.machine_disk_io_label(),
                ));
            } else {
                u.add(egui::Label::new(eyebrow(metric_info(card.metric).1, paint)).wrap());
            }
        });

        let clock = card.metric == Metric::Clock;
        let instrument = card.instrument.as_mut();
        if clock
            || instrument
                .as_deref()
                .is_some_and(|i| radial(i.shape) || i.center_glyph.is_some())
        {
            title(ui, "显示选项", paint);
            section(ui, paint, |u| {
                if let Some(i) = instrument {
                    let is_radial = radial(i.shape);
                    if is_radial {
                        u.horizontal_wrapped(|u| {
                            u.checkbox(&mut i.center_icon, "显示中心图标");
                            u.checkbox(&mut i.ticks, "显示刻度");
                            if i.can_animate_center(card.metric) {
                                u.checkbox(&mut i.animate, "动态旋转动画")
                                    .on_hover_text("有有效转速时才旋转，不控制硬件风扇。");
                            }
                        });
                    }
                    if is_radial && i.center_icon {
                        center_icon_picker(u, &mut i.center_glyph, paint);
                    } else if i.center_glyph.is_some()
                        && u.button("恢复默认图标")
                            .on_hover_text("清除自选图标，保留组件形状及图标显隐。")
                            .clicked()
                    {
                        i.center_glyph = None;
                    }
                }
                if clock {
                    setting_switch(u, "日期和星期", &mut card.show_details, paint);
                }
            });
        }
    }
}

fn center_icon_picker(ui: &mut egui::Ui, selected: &mut Option<Icon>, paint: Paint) {
    ui.label(eyebrow("中心图标", paint))
        .on_hover_text("只改变表盘画面，不触发媒体或设备操作。");
    egui::ComboBox::from_id_salt("instrument_center_glyph")
        .width(ui.available_width())
        .selected_text(selected.map_or("默认图标", Icon::label))
        .show_ui(ui, |u| {
            u.selectable_value(selected, None, "默认图标");
            for icon in Icon::ALL {
                let marker = center_icon_texture(u.ctx(), icon);
                let image = egui::Image::from_texture((marker.id(), egui::vec2(18., 18.)))
                    .tint(u.visuals().text_color());
                if u.add(
                    egui::Button::image_and_text(image, icon.label())
                        .selected(*selected == Some(icon)),
                )
                .clicked()
                {
                    *selected = Some(icon);
                }
            }
        });
}

fn center_icon_texture(ctx: &egui::Context, icon: Icon) -> TextureHandle {
    let id = egui::Id::new(("instrument_center_glyph", icon));
    if let Some(texture) = ctx.data(|data| data.get_temp::<TextureHandle>(id)) {
        return texture;
    }
    const SIDE: usize = 36;
    let art = icon
        .raster(SIDE as u32, [255; 4])
        .expect("fixed icon preview size");
    let texture = ctx.load_texture(
        icon.key(),
        ColorImage::from_rgba_premultiplied([SIDE, SIDE], art.data()),
        TextureOptions::LINEAR,
    );
    ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
    texture
}

fn media_request(state: &State, action: MediaAction) -> Option<Request> {
    let controls = state.media_controls.as_ref()?;
    (!state.demo && !controls.pending && !controls.session.is_empty() && controls.supports(action))
        .then(|| Request::MediaControl {
            instance: state.instance.clone(),
            session: controls.session.clone(),
            action,
        })
}

fn media_error_text(error: MediaControlError) -> &'static str {
    match error {
        MediaControlError::SessionChanged => "当前播放器已切换，请核对后再操作。",
        MediaControlError::Unsupported => "当前播放器不支持此操作。",
        MediaControlError::TimedOut => "等待确认超时，请先查看播放器目前的状态。",
        MediaControlError::NotConfirmed => "播放器未确认操作，请先查看播放器目前的状态。",
    }
}

const SHAPE_OPTIONS: [(InstrumentShape, &str); 5] = [
    (InstrumentShape::Dial, "表盘"),
    (InstrumentShape::Ring, "环形"),
    (InstrumentShape::Capsule, "胶囊"),
    (InstrumentShape::Rectangle, "矩形"),
    (InstrumentShape::Asymmetric, "异形"),
];

fn shape_options(
    ui: &mut egui::Ui,
    paint: Paint,
    selected: InstrumentShape,
) -> Option<InstrumentShape> {
    // Size for the actual glyphs and the left selection/focus-safe inset, then
    // wrap whole controls on narrow inspectors instead of clipping their names.
    let spacing = 4.;
    let preferred = (ui.available_width() - 4. * spacing) / 5.;
    // Measure each option: installed fonts can have different character widths.
    let min_width = SHAPE_OPTIONS
        .iter()
        .map(|(_, label)| {
            ui.painter()
                .layout_no_wrap((*label).into(), egui::FontId::proportional(13.), paint.ink)
                .size()
                .x
        })
        .fold(0_f32, f32::max)
        + 20.;
    let width = preferred.max(min_width).min(ui.available_width());
    ui.horizontal_wrapped(|u| {
        u.spacing_mut().item_spacing.x = spacing;
        let mut choice = None;
        for (shape, label) in SHAPE_OPTIONS {
            if segment(
                u,
                label,
                selected == shape,
                width,
                paint,
                SegmentTone::Accent,
            )
            .on_hover_text(shape_label(shape))
            .clicked()
            {
                choice = Some(shape);
            }
        }
        choice
    })
    .inner
}

fn set_shape(card: &mut Card, shape: InstrumentShape) {
    if let Some(i) = &mut card.instrument {
        i.shape = shape;
    } else if shape != InstrumentShape::Rectangle
        || matches!(card.metric, Metric::Fan | Metric::SystemPower)
    {
        card.instrument = Card::instrument(card.metric, shape).instrument;
    }
}
fn restore_classic(card: &mut Card) {
    if !matches!(card.metric, Metric::Fan | Metric::SystemPower) {
        card.instrument = None;
    }
}

fn shape_label(shape: InstrumentShape) -> &'static str {
    match shape {
        InstrumentShape::Rectangle => "矩形",
        InstrumentShape::Dial => "圆形表盘",
        InstrumentShape::Ring => "环形仪表",
        InstrumentShape::Capsule => "胶囊形",
        InstrumentShape::Asymmetric => "自定义异形",
    }
}
fn radial(shape: InstrumentShape) -> bool {
    matches!(shape, InstrumentShape::Dial | InstrumentShape::Ring)
}
fn fan_field_label(field: FanField) -> &'static str {
    match field {
        FanField::Rpm => "转速 (RPM)",
        FanField::Duty => "占空比 (PWM)",
        FanField::Temperature => "温度 (°C)",
    }
}
fn fan_reading_note(
    reading: Option<&Reading>,
    stale: bool,
    id: Option<&str>,
    field: FanField,
) -> String {
    if stale {
        return "风扇采样已过期，等待新的只读数据。".into();
    }
    let Some(reading) = reading else {
        return "等待可用的风扇采样。".into();
    };
    let Some(fan) = reading.selected_fan(id) else {
        return if id.is_some() {
            "已选风扇不可用；已保留选择。"
        } else if reading.fans.is_empty() {
            "当前未发现可用风扇渠道。"
        } else {
            "检测到多个风扇，请明确选择一个渠道。"
        }
        .into();
    };
    let value = match field {
        FanField::Rpm => fan.rpm.map(|v| format!("{v} RPM")),
        FanField::Duty => fan
            .duty_pct
            .filter(|&v| v <= 100)
            .map(|v| format!("{v}% PWM")),
        FanField::Temperature => fan.temperature_c.map(|v| format!("{v} °C")),
    };
    value.map_or_else(
        || "此渠道未提供所选读数。".into(),
        |v| format!("当前读数：{v}（只读）"),
    )
}

fn placement_fields(u: &mut egui::Ui, p: &mut CardPlacement) {
    let max_x = CardPlacement::RIGHT.saturating_sub(p.width);
    let max_y = CardPlacement::BOTTOM.saturating_sub(p.height);
    let max_width = CardPlacement::RIGHT.saturating_sub(p.x);
    let max_height = CardPlacement::BOTTOM.saturating_sub(p.y);
    u.small("自由位置 · 原生副屏像素");
    for (label, value, min, max) in [
        ("X", &mut p.x, CardPlacement::LEFT, max_x),
        ("Y", &mut p.y, CardPlacement::TOP, max_y),
        ("宽", &mut p.width, CardPlacement::MIN_WIDTH, max_width),
        ("高", &mut p.height, CardPlacement::MIN_HEIGHT, max_height),
    ] {
        u.horizontal(|u| {
            u.label(label);
            u.add(
                egui::DragValue::new(value)
                    .range(min..=max.max(min))
                    .clamp_existing_to_range(false),
            );
        });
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
fn chip(ui: &mut egui::Ui, paint: Paint, label: &str) {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(7, 2))
        .corner_radius(9)
        .stroke(egui::Stroke::new(1_f32, paint.line))
        .show(ui, |u| u.label(eyebrow(label, paint)));
}

#[derive(Clone, Copy)]
enum SegmentTone {
    Accent,
    Neutral,
}

fn segment_fill(paint: Paint, dark: bool, tone: SegmentTone) -> Color32 {
    match tone {
        SegmentTone::Accent => paint
            .control
            .lerp_to_gamma(paint.blue, if dark { 0.46 } else { 0.21 }),
        SegmentTone::Neutral => paint.hover.lerp_to_gamma(paint.secondary, 0.18),
    }
}

fn segment(
    ui: &mut egui::Ui,
    label: &str,
    selected: bool,
    width: f32,
    paint: Paint,
    tone: SegmentTone,
) -> egui::Response {
    let height = if matches!(tone, SegmentTone::Accent) {
        26.
    } else {
        25.
    };
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width.max(1.), height), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            label,
        )
    });
    let painter = ui.painter_at(rect);
    let enabled = ui.is_enabled();
    if selected {
        painter.rect_filled(rect, 6, segment_fill(paint, ui.visuals().dark_mode, tone));
        painter.rect_stroke(
            rect,
            6,
            egui::Stroke::new(1_f32, paint.strong),
            egui::StrokeKind::Inside,
        );
        // A short shape makes selection legible even when the fills are close.
        // Keep it inside and clear of the full keyboard-focus outline.
        let mark = egui::Rect::from_center_size(
            egui::pos2(rect.left() + 6., rect.center().y),
            egui::vec2(2., 10.),
        );
        painter.rect_filled(mark, 1, paint.ink);
    } else if response.hovered() {
        painter.rect_filled(rect, 6, paint.hover);
    }
    painter
        .with_clip_rect(rect.shrink2(egui::vec2(9.0_f32.min(rect.width() / 2.), 0.)))
        .text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(13.),
            if !enabled {
                paint.secondary.lerp_to_gamma(paint.control, 0.52)
            } else if selected {
                paint.ink
            } else {
                paint.secondary
            },
        );
    if response.has_focus() && enabled {
        painter.rect_stroke(
            rect,
            6,
            egui::Stroke::new(2_f32, paint.ink),
            egui::StrokeKind::Inside,
        );
    }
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
        Metric::Text => ("文本", "组合多个实时指标。"),
        Metric::Spectrum => ("音频", "显示主输出的聚合频段；先在设备与自检允许本次运行。"),
        Metric::Disk => ("硬件监控", "显示所选本地卷的容量。"),
        Metric::Music => ("媒体播放", "显示曲目、艺人和可用的封面。"),
        Metric::Clock => ("时间", "显示本机时间，可在显示选项里隐藏日期和星期。"),
        Metric::Fan => ("硬件监控", "读取当前可用风扇遥测，不控制硬件。"),
        Metric::SystemPower => ("硬件监控", "显示可用的系统功耗读数。"),
        Metric::Image => (
            "自定义素材",
            if cfg!(windows) {
                "显示本地 PNG、GIF 或静态 SVG，可调缩放与不透明度。"
            } else {
                "显示本地 PNG 或 GIF，可调缩放与不透明度。"
            },
        ),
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
        u.label(RichText::new(label).strong());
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
        Metric::Disk | Metric::Image | Metric::Text | Metric::Spectrum => {
            super::canvas_stage::component_icon(p, c, m, color);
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
        Metric::Fan => {
            p.circle_stroke(c, 8., stroke);
            p.circle_filled(c, 2., color);
            for (x, y) in [(0., -5.), (4., 3.), (-4., 3.)] {
                p.circle_filled(pt(x, y), 2., color);
            }
        }
        Metric::SystemPower => {
            line(2., -9., -5., 1.);
            line(-5., 1., 3., 1.);
            line(3., 1., -2., 9.);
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
    use std::path::Path;
    use vk_core::monitor::FanReading;

    fn visible_icon_control(out: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
        fn find(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.pos + t.galley.size() / 2.)
                }
                egui::Shape::Vec(parts) => parts.iter().find_map(|s| find(s, label)),
                _ => None,
            }
        }
        out.shapes
            .iter()
            .find_map(|s| find(&s.shape, label).filter(|point| s.clip_rect.contains(*point)))
    }
    #[test]
    fn clock_date_switch_is_visible_and_reuses_the_draft_setting_for_each_style() {
        fn label_position(shape: &egui::Shape, expected: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == expected => {
                    Some(t.pos + t.galley.size() / 2.)
                }
                egui::Shape::Vec(parts) => {
                    parts.iter().find_map(|part| label_position(part, expected))
                }
                _ => None,
            }
        }
        for style in [
            None,
            Some(InstrumentShape::Ring),
            Some(InstrumentShape::Capsule),
        ] {
            let ctx = egui::Context::default();
            let paint = Paint::from(true, 0);
            paint.apply(&ctx, true);
            let (tx, jobs) = mpsc::sync_channel(2);
            let (_, read) = mpsc::sync_channel(1);
            let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
            let mut state = super::super::tests::state("clock-panel", 3);
            state.config.cards = vec![style.map_or_else(
                || Card::metric(Metric::Clock),
                |shape| Card::instrument(Metric::Clock, shape),
            )];
            app.apply_status(state);
            let frame = |app: &mut App, events| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(240., 800.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |u| app.inspector_ui(u, paint));
                    },
                )
            };
            frame(&mut app, vec![]);
            let out = frame(&mut app, vec![]);
            let pos = out
                .shapes
                .iter()
                .find_map(|s| {
                    label_position(&s.shape, "日期和星期").filter(|p| s.clip_rect.contains(*p))
                })
                .unwrap_or_else(|| panic!("date switch not visible for {style:?}"));
            let btn = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            assert!(app.draft.cards[0].show_details);
            frame(&mut app, vec![egui::Event::PointerMoved(pos), btn(true)]);
            frame(&mut app, vec![btn(false)]);
            assert!(!app.draft.cards[0].show_details);
            assert!(
                jobs.try_recv().is_err(),
                "the inspector only edits the draft"
            );
        }
    }

    #[test]
    fn canvas_inspector_selects_builtin_icon_and_sends_it_through_the_normal_draft_update() {
        let locate = |out: &egui::FullOutput, label: &str| {
            visible_icon_control(out, label)
                .unwrap_or_else(|| panic!("no visible {label} in canvas inspector"))
        };
        let ctx = egui::Context::default();
        Paint::from(true, 0).apply(&ctx, true);
        let (tx, jobs) = mpsc::sync_channel(8);
        let (_, output) = mpsc::sync_channel(1);
        let mut app = App::new(tx, output, Arc::default(), PathBuf::new(), None);
        let mut state = super::super::tests::state("instrument-icons", 3);
        state.app_pages_ready = Some(true);
        state.config.cards = vec![Card::instrument(Metric::Fan, InstrumentShape::Dial)];
        app.apply_status(state);
        let render = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1300., 1000.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let click = |app: &mut App, pos| {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            render(app, vec![egui::Event::PointerMoved(pos), button(true)]);
            render(app, vec![button(false)])
        };
        render(&mut app, vec![]);
        let start = render(&mut app, vec![]);
        assert_eq!(
            app.draft.cards[0].instrument.as_ref().unwrap().center_glyph,
            None
        );
        let mut panel = click(&mut app, locate(&start, "默认图标"));
        // The popup computes its final area after the click.
        panel.append(render(&mut app, vec![]));
        let canvas = render(&mut app, vec![]);
        let pump = locate(&canvas, Icon::Pump.label());
        assert!(
            !panel.textures_delta.set.is_empty(),
            "menu should display rasterized built-ins"
        );
        click(&mut app, pump);
        assert_eq!(
            app.draft.cards[0].instrument.as_ref().unwrap().center_glyph,
            Some(Icon::Pump)
        );

        app.pending_since = Some(Instant::now() - Duration::from_millis(100));
        render(&mut app, vec![]);
        let (instance, base, config, manual_preset) = std::iter::from_fn(|| jobs.try_recv().ok())
            .find_map(|job| match job {
                Job::DraftUpdate(Request::Update {
                    instance,
                    base,
                    config,
                    manual_preset,
                }) => Some((instance, base, config, manual_preset)),
                _ => None,
            })
            .expect("normal editor draft update");
        assert_eq!((instance.as_str(), base), ("instrument-icons", 3));
        assert!(!manual_preset, "changing an icon is an ordinary draft edit");
        assert_eq!(
            config.cards[0].instrument.as_ref().unwrap().center_glyph,
            Some(Icon::Pump)
        );
        let mut lcd = vk_core::monitor::Renderer::new();
        let reading = Reading::default();
        let legacy = lcd
            .render(
                &app.state.as_ref().unwrap().config,
                &reading,
                Path::new("."),
                0,
            )
            .to_vec();
        assert_ne!(
            lcd.render(&config, &reading, Path::new("."), 0),
            legacy.as_slice()
        );
    }

    #[test]
    fn hidden_center_icon_can_reset_once_and_undo_without_changing_display_options() {
        for (label, shape, shown) in [
            ("显示中心图标", InstrumentShape::Dial, false),
            ("胶囊", InstrumentShape::Capsule, true),
        ] {
            let ctx = egui::Context::default();
            Paint::from(true, 0).apply(&ctx, true);
            let (tx, _jobs) = mpsc::sync_channel(12);
            let (_, output) = mpsc::sync_channel(1);
            let mut app = App::new(tx, output, Arc::default(), PathBuf::new(), None);
            let mut state = super::super::tests::state("hidden-instrument-icon", 3);
            let mut card = Card::instrument(Metric::Fan, InstrumentShape::Dial);
            card.instrument.as_mut().unwrap().center_glyph = Some(Icon::Pump);
            state.config.cards = vec![card.clone()];
            app.apply_status(state);
            let frame = |app: &mut App, events| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1300., 1000.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| app.draw_workspace(ctx),
                )
            };
            let click = |app: &mut App, pos| {
                let mouse = |pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                frame(app, vec![egui::Event::PointerMoved(pos), mouse(true)]);
                frame(app, vec![mouse(false)]);
            };
            let undo = |app: &mut App| {
                frame(
                    app,
                    vec![egui::Event::Key {
                        key: egui::Key::Z,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::COMMAND,
                    }],
                );
            };
            frame(&mut app, vec![]);
            let initial = frame(&mut app, vec![]);
            assert_eq!(app.draft.cards, vec![card.clone()]);
            assert!(!app.history.available(false));
            assert!(visible_icon_control(&initial, Icon::Pump.label()).is_some());
            assert!(visible_icon_control(&initial, "恢复默认图标").is_none());
            click(&mut app, visible_icon_control(&initial, label).unwrap());

            let mut hidden = card.clone();
            let i = hidden.instrument.as_mut().unwrap();
            i.shape = shape;
            i.center_icon = shown;
            assert_eq!(app.draft.cards, vec![hidden.clone()]);
            let switched = frame(&mut app, vec![]);
            assert!(visible_icon_control(&switched, Icon::Pump.label()).is_none());
            let pos = visible_icon_control(&switched, "恢复默认图标")
                .unwrap_or_else(|| panic!("missing reset for {shape:?}, shown={shown}"));
            click(&mut app, pos);
            let mut expected = hidden.clone();
            expected.instrument.as_mut().unwrap().center_glyph = None;
            assert_eq!(app.draft.cards, vec![expected]);
            assert!(app.history.available(false));
            let after = frame(&mut app, vec![]);
            assert!(visible_icon_control(&after, "恢复默认图标").is_none());
            undo(&mut app);
            assert_eq!(app.draft.cards, vec![hidden]);
            undo(&mut app);
            assert_eq!(app.draft.cards, vec![card]);
            assert!(!app.history.available(false));
        }
    }

    #[test]
    fn disk_inspector_selects_a_real_volume_and_shows_full_not_missing() {
        use vk_core::disk_capacity::{DiskSpace, DiskVolume};
        fn find(shape: &egui::Shape, expected: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == expected => {
                    Some(t.pos + t.galley.size() / 2.)
                }
                egui::Shape::Vec(parts) => parts.iter().find_map(|s| find(s, expected)),
                _ => None,
            }
        }
        let ctx = egui::Context::default();
        let paint = Paint::from(true, 0);
        paint.apply(&ctx, true);
        let (tx, _) = mpsc::sync_channel(2);
        let (_, read) = mpsc::sync_channel(1);
        let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
        let mut state = super::super::tests::state("disk-picker", 3);
        state.config.cards = vec![Card::metric(Metric::Disk)];
        state.reading.disk_volumes = vec![
            DiskVolume {
                letter: 'C',
                space: DiskSpace::new(256 << 30, 128 << 30),
            },
            DiskVolume {
                letter: 'G',
                space: DiskSpace::new(512 << 30, 0),
            },
        ];
        state.reading.disk_read_bps = Some(0.);
        state.reading.disk_write_bps = Some(1_048_576.);
        app.apply_status(state);
        let frame = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(300., 920.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| app.inspector_ui(ui, paint));
                },
            )
        };
        let click = |app: &mut App, label| {
            let result = frame(app, vec![]);
            let pos = result
                .shapes
                .iter()
                .find_map(|s| find(&s.shape, label).filter(|p| s.clip_rect.contains(*p)))
                .unwrap_or_else(|| panic!("missing disk selector label {label}"));
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(app, vec![egui::Event::PointerMoved(pos), button(true)]);
            frame(app, vec![button(false)]);
        };
        frame(&mut app, vec![]);
        click(&mut app, "自动：首个本地卷");
        click(&mut app, "G:");
        assert_eq!(app.draft.cards[0].disk_letter, Some('G'));
        assert!(
            frame(&mut app, vec![])
                .shapes
                .iter()
                .any(|s| { find(&s.shape, "全机读 0 B/s · 写 1.0 MiB/s").is_some() })
        );
        assert!(
            frame(&mut app, vec![])
                .shapes
                .iter()
                .any(|s| { find(&s.shape, "G: 可用 0.0 GiB / 总量 512.0 GiB").is_some() })
        );
    }

    #[test]
    fn narrow_shape_options_fit_chinese_labels_and_respond_to_mouse_and_keyboard() {
        let ctx = egui::Context::default();
        let mut defs = FontDefinitions::default();
        if let Some(bytes) = fonts()
            .into_iter()
            .find_map(|path| std::fs::read(path).ok())
        {
            defs.font_data
                .insert("inspector-cjk".into(), FontData::from_owned(bytes).into());
            defs.families
                .entry(FontFamily::Proportional)
                .or_default()
                .push("inspector-cjk".into());
        }
        ctx.set_fonts(defs);
        let paint = Paint::from(true, 0);
        paint.apply(&ctx, true);
        let current = std::cell::Cell::new(InstrumentShape::Rectangle);
        let draw = |events: Vec<egui::Event>| {
            let modifiers = events
                .iter()
                .find_map(|event| match event {
                    egui::Event::Key { modifiers, .. } => Some(*modifiers),
                    _ => None,
                })
                .unwrap_or_default();
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(160., 200.),
                    )),
                    modifiers,
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |u| {
                        if let Some(next) = shape_options(u, paint, current.get()) {
                            current.set(next);
                        }
                    });
                },
            )
        };
        let first = draw(Vec::new());
        let mut row_a = f32::INFINITY;
        let mut row_b = f32::NEG_INFINITY;
        let mut asymmetric = None;
        for (_, label) in SHAPE_OPTIONS {
            let (text, clip) = first
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some((text, shape.clip_rect))
                    }
                    _ => None,
                })
                .unwrap();
            let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
            assert!(
                clip.expand(0.5).contains_rect(rect),
                "{label} must fit fully inside its clip"
            );
            row_a = row_a.min(rect.top());
            row_b = row_b.max(rect.top());
            if label == "异形" {
                asymmetric = Some(rect.center());
            }
        }
        assert!(
            row_b > row_a + 10.,
            "shape options should wrap at the test width"
        );

        let pos = asymmetric.unwrap();
        let pointer = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        draw(vec![egui::Event::PointerMoved(pos), pointer(true)]);
        draw(vec![pointer(false)]);
        assert_eq!(
            current.get(),
            InstrumentShape::Asymmetric,
            "the pointer must select the final wrapped button"
        );
        let key = |key, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        if let Some(id) = ctx.memory(|memory| memory.focused()) {
            ctx.memory_mut(|memory| memory.surrender_focus(id));
        }
        draw(vec![key(egui::Key::Tab, egui::Modifiers::NONE)]);
        draw(vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert_eq!(
            current.get(),
            InstrumentShape::Dial,
            "Tab and Enter must select the first shape without a mouse click"
        );
    }

    #[test]
    fn media_double_click_queues_one_action_until_matching_receipt() {
        use vk_core::ipc::MediaControls;
        let (tx, jobs) = mpsc::sync_channel(4);
        let (out, read) = mpsc::sync_channel(4);
        let mut app = App::new(
            tx,
            read,
            Arc::new(PreviewMailbox::default()),
            PathBuf::new(),
            None,
        );
        let mut state = super::super::tests::state("instance-test", 1);
        state.media_controls = Some(MediaControls {
            session: "session-test".into(),
            previous: false,
            toggle: true,
            next: true,
            pending: false,
            error: None,
        });
        app.apply_status(state.clone());
        let command = || media_request(&state, MediaAction::TogglePlayPause).unwrap();
        assert!(app.send_media(command()));
        assert!(!app.send_media(command()));
        let Some(Job::Media { ticket, .. }) = jobs.try_recv().ok() else {
            panic!("must emit one specialized media request");
        };
        assert!(jobs.try_recv().is_err());

        out.send(Output::Ack(Box::new(state.clone()))).ok().unwrap();
        out.send(Output::MediaResult {
            ticket: ticket.wrapping_add(1),
            result: Err(MediaControlError::TimedOut),
        })
        .ok()
        .unwrap();
        app.poll(&egui::Context::default());
        assert!(!app.send_media(command()));

        out.send(Output::MediaResult {
            ticket,
            result: Err(MediaControlError::TimedOut),
        })
        .ok()
        .unwrap();
        app.poll(&egui::Context::default());
        assert!(app.media_flight.is_none());
        assert_eq!(app.media_error, Some(MediaControlError::TimedOut));
        assert!(app.send_media(command()));

        let mut replacement = state.clone();
        replacement.media_controls.as_mut().unwrap().session = "replacement".into();
        app.apply_status(replacement);
        assert!(app.media_flight.is_none());
        out.send(Output::Offline).ok().unwrap();
        app.poll(&egui::Context::default());
        assert!(!app.send_media(command()));
    }

    #[test]
    fn media_inspector_requires_a_new_click_after_capabilities_return() {
        use vk_core::ipc::MediaControls;

        let ctx = egui::Context::default();
        let paint = Paint::from(true, 0);
        paint.apply(&ctx, true);
        let (tx, jobs) = mpsc::sync_channel(4);
        let (_daemon, read) = mpsc::sync_channel(4);
        let mut app = App::new(tx, read, Arc::default(), PathBuf::new(), None);
        let mut awake = super::super::tests::state("media-fixture", 1);
        awake.config.cards = vec![Card::metric(Metric::Music)];
        awake.media_controls = Some(MediaControls {
            session: "1:synthetic-player".into(),
            previous: false,
            toggle: true,
            next: false,
            pending: false,
            error: None,
        });
        app.apply_status(awake.clone());
        let draft = app.draft.clone();
        let draw = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(420., 900.),
                    )),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| app.inspector_ui(ui, paint));
                },
            )
        };
        let toggle = |out: &egui::FullOutput| visible_icon_control(out, "播放 / 暂停");
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        draw(&mut app, vec![]);
        let pos = toggle(&draw(&mut app, vec![])).expect("the real Music inspector toggle");
        draw(
            &mut app,
            vec![egui::Event::PointerMoved(pos), button(pos, true)],
        );

        let mut locked = awake.clone();
        locked.media_controls = None;
        app.apply_status(locked);
        assert!(toggle(&draw(&mut app, vec![button(pos, false)])).is_none());
        assert!(jobs.try_recv().is_err());

        awake.media_controls.as_mut().unwrap().session = "3:synthetic-player".into();
        app.apply_status(awake.clone());
        let pos = toggle(&draw(&mut app, vec![])).expect("the toggle is available again");
        assert!(
            jobs.try_recv().is_err(),
            "unlock cannot replay the old press"
        );
        draw(
            &mut app,
            vec![egui::Event::PointerMoved(pos), button(pos, true)],
        );
        // Lock and unlock can both land between two status updates; a press
        // started on the old capability must not use the new one on release.
        awake.media_controls.as_mut().unwrap().session = "5:synthetic-player".into();
        app.apply_status(awake);
        draw(&mut app, vec![button(pos, false)]);
        assert!(
            jobs.try_recv().is_err(),
            "a new token cannot adopt an old press"
        );
        let pos = toggle(&draw(&mut app, vec![])).expect("fresh capabilities");
        draw(
            &mut app,
            vec![egui::Event::PointerMoved(pos), button(pos, true)],
        );
        draw(&mut app, vec![button(pos, false)]);
        assert!(matches!(
            jobs.try_recv().unwrap(),
            Job::Media { request: Request::MediaControl {
                instance, session, action: MediaAction::TogglePlayPause,
            }, .. } if instance == "media-fixture" && session == "5:synthetic-player"
        ));
        assert!(jobs.try_recv().is_err());
        assert_eq!(app.draft, draft);
    }

    #[test]
    fn media_request_targets_only_current_supported_real_session() {
        use vk_core::ipc::MediaControls;
        let mut state = super::super::tests::state("instance-test", 1);
        assert!(media_request(&state, MediaAction::Next).is_none());

        state.media_controls = Some(MediaControls {
            session: "session-test".into(),
            previous: false,
            toggle: true,
            next: true,
            pending: false,
            error: None,
        });
        let r = media_request(&state, MediaAction::TogglePlayPause);
        assert!(
            matches!(r, Some(Request::MediaControl { instance, session, action: MediaAction::TogglePlayPause })
            if instance == "instance-test" && session == "session-test")
        );
        assert!(media_request(&state, MediaAction::Previous).is_none());

        state.media_controls.as_mut().unwrap().pending = true;
        assert!(media_request(&state, MediaAction::Next).is_none());
        state.media_controls.as_mut().unwrap().pending = false;
        state.demo = true;
        assert!(media_request(&state, MediaAction::Next).is_none());
        state.demo = false;
        state.media_controls.as_mut().unwrap().session.clear();
        assert!(media_request(&state, MediaAction::Next).is_none());
    }

    #[test]
    fn switching_shape_preserves_instrument_source_color_and_placement() {
        let mut classic = Card::metric(Metric::Cpu);
        set_shape(&mut classic, InstrumentShape::Rectangle);
        assert!(classic.instrument.is_none());
        let mut card = Card::instrument(Metric::Fan, InstrumentShape::Dial);
        let i = card.instrument.as_mut().unwrap();
        i.fan_id = Some("fan-2".into());
        i.fan_field = FanField::Temperature;
        i.arc = DialArc::Deg180;
        i.tick_color = Some([20, 40, 65, 255]);
        card.highlight = Some([70, 90, 110, 120]);
        card.placement = Some(CardPlacement {
            x: 50,
            y: 70,
            width: 200,
            height: 100,
        });
        let previous = card.clone();
        for shape in InstrumentShape::ALL {
            set_shape(&mut card, shape);
            let mut expected = previous.clone();
            expected.instrument.as_mut().unwrap().shape = shape;
            assert_eq!(card, expected);
        }
    }

    #[test]
    fn classic_restore_retains_legacy_colors_and_display_options_but_keeps_sensor_instruments() {
        let mut classic = Card::metric(Metric::Gpu);
        classic.border = Some([1, 2, 3, 4]);
        classic.show_details = false;
        classic.show_bar = false;
        let previous = classic.clone();
        set_shape(&mut classic, InstrumentShape::Dial);
        set_shape(&mut classic, InstrumentShape::Rectangle);
        restore_classic(&mut classic);
        assert_eq!(classic, previous);

        let mut fan = Card::instrument(Metric::Fan, InstrumentShape::Dial);
        let previous = fan.clone();
        restore_classic(&mut fan);
        assert_eq!(fan, previous);
    }

    #[test]
    fn fan_preview_never_guesses_channels_or_reuses_stale_readings() {
        let mut reading = Reading::default();
        fn note(r: &Reading, id: Option<&str>, field: FanField) -> String {
            fan_reading_note(Some(r), false, id, field)
        }
        assert!(note(&reading, None, FanField::Rpm).contains("未发现"));
        reading.fans.push(FanReading {
            id: "test-a".into(),
            label: "A".into(),
            rpm: Some(0),
            duty_pct: None,
            temperature_c: Some(33),
        });
        assert!(note(&reading, None, FanField::Rpm).contains("0 RPM"));
        assert!(note(&reading, None, FanField::Duty).contains("未提供"));
        reading.fans.push(FanReading {
            id: "test-b".into(),
            label: "B".into(),
            rpm: Some(505),
            duty_pct: Some(75),
            temperature_c: None,
        });
        assert!(note(&reading, None, FanField::Rpm).contains("明确选择"));
        assert!(note(&reading, Some("gone"), FanField::Rpm).contains("已保留选择"));
        assert!(note(&reading, Some("test-b"), FanField::Duty).contains("75% PWM"));
        reading.fans[1].duty_pct = Some(101);
        assert!(note(&reading, Some("test-b"), FanField::Duty).contains("未提供"));
        reading.fans[1].id = "test-a".into();
        assert!(note(&reading, Some("test-a"), FanField::Rpm).contains("已保留选择"));
        assert!(
            fan_reading_note(Some(&reading), true, Some("test-b"), FanField::Rpm).contains("过期")
        );
    }

    #[test]
    fn segment_selection_and_focus_are_distinct_in_both_themes() {
        fn contrast(first: Color32, second: Color32) -> f32 {
            fn luminance(color: Color32) -> f32 {
                fn channel(value: u8) -> f32 {
                    let value = f32::from(value) / 255.;
                    if value <= 0.04045 {
                        value / 12.92
                    } else {
                        ((value + 0.055) / 1.055).powf(2.4)
                    }
                }
                0.2126 * channel(color.r())
                    + 0.7152 * channel(color.g())
                    + 0.0722 * channel(color.b())
            }
            let a = luminance(first);
            let b = luminance(second);
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        }
        for dark in [false, true] {
            for accent in 0..workspace::ACCENTS.len() {
                for tone in [SegmentTone::Accent, SegmentTone::Neutral] {
                    let ctx = egui::Context::default();
                    let paint = Paint::from(dark, accent);
                    paint.apply(&ctx, dark);
                    let fill = segment_fill(paint, dark, tone);
                    assert!(contrast(paint.ink, fill) >= 4.5);
                    assert!(contrast(paint.ink, paint.control) >= 3.);
                    let mut selected = None;
                    for focus in [false, true] {
                        if let Some((id, _)) = selected {
                            ctx.memory_mut(|m| m.request_focus(id));
                        }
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
                                        let on = segment(u, "Selected", true, 65., paint, tone);
                                        let off = segment(u, "Other", false, 65., paint, tone);
                                        assert_eq!(on.has_focus(), focus);
                                        assert!(!off.has_focus());
                                        selected = Some((on.id, on.rect));
                                    });
                                });
                            },
                        );
                        let (_, on) = selected.unwrap();
                        let rectangles: Vec<_> = output
                            .shapes
                            .iter()
                            .filter_map(|s| match &s.shape {
                                egui::Shape::Rect(r) => Some(r),
                                _ => None,
                            })
                            .collect();
                        assert!(rectangles.iter().any(|r| r.fill == fill && r.rect == on));
                        assert!(
                            rectangles.iter().any(|r| r.fill == paint.ink
                                && r.rect.width() == 2.
                                && on.contains_rect(r.rect)),
                            "selection mark must persist without focus"
                        );
                        assert_eq!(
                            rectangles.iter().any(|r| r.rect == on
                                && r.stroke.color == paint.ink
                                && r.stroke.width == 2.),
                            focus,
                            "focus alone adds a full ink outline",
                        );
                    }
                }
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
                            let tab = segment(
                                u,
                                "Background",
                                current == 1,
                                w,
                                paint,
                                SegmentTone::Accent,
                            );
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
