use super::*;

pub(super) mod orientation_reference;
use vk_core::config::{CardStyle, FanField, InstrumentShape};

impl App {
    pub(super) fn step_history(&mut self, redo: bool) {
        self.history_step = self.history.step(&mut self.draft, redo);
        if self.history_step {
            self.selected_theme = None;
            self.active = self.active.min(self.draft.cards.len().saturating_sub(1));
        }
    }
    pub(super) fn connection(&self, paint: Paint) -> (&'static str, Color32) {
        match self.state.as_ref().filter(|_| self.online) {
            None => ("后台未连接", paint.warning),
            Some(s)
                if [
                    s.doctor.levels.usb,
                    s.doctor.levels.bulk,
                    s.doctor.levels.official,
                    s.doctor.levels.descriptor,
                ]
                .contains(&CheckLevel::Blocked) =>
            {
                ("设备需要处理", paint.error)
            }
            Some(s)
                if s.session_lock
                    .is_some_and(|l| l.blanked && l.state == SessionLockState::Unknown) =>
            {
                ("待确认解锁，已清黑", paint.warning)
            }
            Some(s) if s.session_lock.is_some_and(|l| l.blanked) => ("会话锁屏清黑", paint.warning),
            Some(s) if s.sleep_blanked == Some(true) => ("睡眠软件清黑", paint.warning),
            Some(s) if s.paused => ("推流已暂停", paint.warning),
            Some(s) if s.mock => ("模拟模式", paint.success),
            Some(_) => ("USB 模式", paint.success),
        }
    }
    pub(super) fn sidebar(&mut self, ui: &mut egui::Ui, paint: Paint) {
        workspace::rail_surface(ui, paint);
        let footer_height = if self.online { 101. } else { 78. };
        let width = ui.available_width();
        let height = (ui.available_height() - footer_height - ui.spacing().item_spacing.y).max(0.);
        ui.allocate_ui(egui::vec2(width, height), |u| {
            egui::ScrollArea::vertical()
                .id_salt("prototype-rail")
                .auto_shrink([false, false])
                .max_height(height)
                .min_scrolled_height(0.)
                .scroll_source(egui::scroll_area::ScrollSource {
                    drag: false,
                    ..Default::default()
                })
                .show(u, |u| self.sidebar_content(u, paint));
        });
        self.sidebar_device_card(ui, paint);
    }

    fn sidebar_content(&mut self, ui: &mut egui::Ui, paint: Paint) {
        ui.spacing_mut().item_spacing.y = 4.;
        ui.add_space(3.);
        ui.label(
            RichText::new("工作区")
                .color(paint.secondary)
                .size(13.)
                .strong(),
        );
        ui.add_space(3.);
        let width = ui.available_width();
        for view in View::ALL {
            if workspace::nav(ui, view, self.view == view, width, paint).clicked() {
                self.view = view;
            }
        }
        if self.view == View::Canvas && self.online {
            ui.add_space(10.);
            ui.separator();
            ui.add_space(9.);
            ui.horizontal(|u| {
                u.label(
                    RichText::new("组件图层")
                        .color(paint.secondary)
                        .size(13.)
                        .strong(),
                );
                u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                    paint
                        .panel(paint.inspector, 0)
                        .inner_margin(egui::Margin::symmetric(6, 0))
                        .corner_radius(8)
                        .stroke(egui::Stroke::new(1.0_f32, paint.line))
                        .show(u, |u| {
                            u.label(eyebrow(&format!("{} / 9", self.draft.cards.len()), paint));
                        });
                });
            });
            ui.add_space(3.);
            let block_drag = self.local_banner.blocks_card_drag(ui.ctx());
            // A later pointer move in the same input batch cannot change
            // where the user already released the card.
            let (release_pos, batched_release) = ui.input(|input| {
                let release = primary_release_pos(input);
                (
                    release,
                    release.filter(|&p| Some(p) != input.pointer.interact_pos()),
                )
            });
            let mut moved = None;
            let mut layer_action = None;
            for (i, card) in self.draft.cards.iter().enumerate() {
                let title = layer_title(card);
                let measure = card
                    .placement
                    .as_ref()
                    .map_or_else(|| format!("{} 栏", card.span), |_| "自由".to_owned());
                let status = match (card.visible, card.locked) {
                    (true, false) => "",
                    (false, false) => " · 隐藏",
                    (true, true) => " · 锁定",
                    (false, true) => " · 隐藏 · 锁定",
                };
                let label = format!("{title} · {measure}{status}");
                let indicator = match (card.visible, card.locked) {
                    (true, false) => measure.as_str(),
                    (false, false) => "隐",
                    (true, true) => "锁",
                    (false, true) => "隐/锁",
                };
                let (area, row) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 36.),
                    if card.locked {
                        egui::Sense::click()
                    } else {
                        egui::Sense::click_and_drag()
                    },
                );
                row.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::SelectableLabel,
                        true,
                        self.active == i,
                        &label,
                    )
                });
                let painter = ui.painter_at(area);
                if self.active == i || row.hovered() {
                    let selected = self.active == i;
                    let alpha = if selected { 30 } else { 17 };
                    let fill = if ui.visuals().dark_mode {
                        Color32::from_white_alpha(alpha)
                    } else {
                        Color32::from_black_alpha(alpha)
                    };
                    painter.rect_filled(area, 8, fill);
                    if selected {
                        workspace::selection_mark(&painter, area, paint);
                    }
                }
                workspace::focus_ring(ui, &row, paint, 8);
                for y in [-4., 0., 4.] {
                    painter.hline(
                        (area.left() + 12.)..=(area.left() + 20.),
                        area.center().y + y,
                        egui::Stroke::new(
                            1.0_f32,
                            if card.locked { paint.line } else { paint.muted },
                        ),
                    );
                }
                let [r, g, b, _] = card.border.unwrap_or(card.accent);
                painter.circle_filled(
                    egui::pos2(area.left() + 32., area.center().y),
                    3.6,
                    Color32::from_rgb(r, g, b),
                );
                let shape_pos = egui::pos2(area.left() + 48., area.center().y);
                if let Some(instrument) = &card.instrument {
                    shape_glyph(&painter, shape_pos, instrument.shape, paint.blue);
                } else {
                    metric_glyph(&painter, shape_pos, card.metric, paint.secondary);
                }
                let left = area.left() + 60.;
                let right = area.right() - 39.;
                if right > left {
                    let title = egui::WidgetText::from(title.as_str()).into_galley(
                        ui,
                        Some(egui::TextWrapMode::Truncate),
                        right - left,
                        egui::FontId::proportional(13.),
                    );
                    painter.galley(
                        egui::pos2(left, area.center().y - title.size().y / 2.),
                        title,
                        if card.visible { paint.ink } else { paint.muted },
                    );
                }
                painter.text(
                    egui::pos2(area.right() - 8., area.center().y),
                    egui::Align2::RIGHT_CENTER,
                    indicator,
                    egui::FontId::proportional(12.),
                    paint.muted,
                );
                let row = row.on_hover_text(label);
                row.context_menu(|u| {
                    layer_action = layer_menu(u, &self.draft.cards, i).map(|action| (i, action));
                });
                if !card.locked && !block_drag && row.drag_started_by(egui::PointerButton::Primary)
                {
                    egui::DragAndDrop::set_payload(
                        ui.ctx(),
                        CardDrag {
                            from: i,
                            cards: self.draft.cards.clone(),
                        },
                    );
                    self.active = i;
                    self.inspector = Inspector::Card;
                }
                if row.clicked() {
                    self.active = i;
                    self.inspector = Inspector::Card;
                }
                if let Some(payload) = row
                    .dnd_hover_payload::<CardDrag>()
                    .filter(|p| p.from != i && p.cards == self.draft.cards)
                {
                    let color = if reordered(&self.draft.cards, payload.from, i).is_some() {
                        paint.success
                    } else {
                        paint.error
                    };
                    ui.painter().rect_stroke(
                        row.rect,
                        7.,
                        egui::Stroke::new(1.5_f32, color),
                        egui::StrokeKind::Inside,
                    );
                }
                if !block_drag
                    && release_pos.is_some()
                    && egui::DragAndDrop::has_payload_of_type::<CardDrag>(ui.ctx())
                {
                    // The rail runs before the canvas. Only take our sort
                    // payload after the primary release at this row.
                    let payload = if let Some(p) = batched_release {
                        if row.interact_rect.contains(p)
                            && ui.ctx().layer_id_at(p) == Some(row.layer_id)
                        {
                            egui::DragAndDrop::take_payload::<CardDrag>(ui.ctx())
                        } else {
                            None
                        }
                    } else {
                        row.dnd_release_payload::<CardDrag>()
                    };
                    if let Some(payload) = payload {
                        moved = Some((payload, i));
                    }
                }
            }
            if let Some((payload, to)) = moved
                && move_card(&mut self.draft.cards, &payload, to)
            {
                self.active = to;
                self.inspector = Inspector::Card;
            }
            if !self.draft.cards.is_empty() {
                let selected = self.active.min(self.draft.cards.len() - 1);
                if let Some(action) = ui
                    .menu_button("图层选项", |u| {
                        layer_menu(u, &self.draft.cards, selected)
                    })
                    .inner
                    .flatten()
                {
                    layer_action = Some((selected, action));
                }
            }
            if let Some((index, action)) = layer_action {
                self.active = index;
                self.inspector = Inspector::Card;
                match action {
                    LayerAction::Visibility => self.draft.cards[index].visible ^= true,
                    LayerAction::Lock => self.draft.cards[index].locked ^= true,
                    LayerAction::Reorder { to, cards } => {
                        self.active = to;
                        self.draft.cards = cards;
                    }
                }
            }
            ui.label(eyebrow("点选图层 · 拖动调整顺序", paint));
        }
    }

    fn sidebar_device_card(&mut self, ui: &mut egui::Ui, paint: Paint) {
        let w = ui.available_width();
        paint.group(9).show(ui, |u| {
            u.set_width((w - 20.).max(1.));
            u.spacing_mut().item_spacing.y = 4.;
            let (label, color) = self.connection(paint);
            u.horizontal(|u| {
                let button = u.add(
                    egui::Button::new(RichText::new("VK03M / MS9132").size(14.).strong())
                        .frame_when_inactive(false),
                );
                workspace::focus_ring(u, &button, paint, 7);
                if button.on_hover_text("打开设备与自检").clicked() {
                    self.view = View::Device;
                }
                u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                    dot(u, color)
                });
            });
            u.horizontal(|u| {
                dot(u, color);
                u.label(RichText::new(label).size(13.).strong());
            });
            if let Some(s) = self.state.as_ref().filter(|_| self.online) {
                u.horizontal_wrapped(|u| {
                    u.label(eyebrow(&daemon_cpu_label(s.cpu), paint));
                    u.label(eyebrow(
                        &s.working_set.map_or("工作集 --".into(), |n| {
                            format!("工作集 {:.1} MiB", n as f64 / 1_048_576.0)
                        }),
                        paint,
                    ));
                });
            }
        });
    }
    pub(super) fn workspace_header(&mut self, ui: &mut egui::Ui, paint: Paint) {
        let view = self.view;
        let blocked = view != View::Device && self.connection(paint).1 == paint.error;
        // Fixed-height toolbar: fit real buttons first, never put a critical action in a
        // second row outside the panel's clip. Only the description is allowed to truncate.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
            if view == View::Canvas {
                let save = u.add_enabled(
                    self.online && !self.draft_conflicted() && self.draft_error.is_none(),
                    egui::Button::new(RichText::new("保存").strong())
                        .fill(paint.tint(paint.control))
                        .stroke(egui::Stroke::new(1.0_f32, paint.blue)),
                );
                workspace::focus_ring(u, &save, paint, 7);
                if save.clicked() {
                    self.save_next = true;
                }
                for (redo, label) in [(true, "重做"), (false, "撤销")] {
                    if u.add_enabled(
                        self.online && self.history.available(redo),
                        egui::Button::new(label),
                    )
                    .on_hover_text(if redo { "Ctrl+Y" } else { "Ctrl+Z" })
                    .clicked()
                    {
                        self.step_history(redo);
                    }
                }
            }
            if blocked {
                let inspect = u
                    .button(RichText::new("查看自检").strong().color(paint.error))
                    .on_hover_text("自检发现阻塞项");
                workspace::focus_ring(u, &inspect, paint, 7);
                if inspect.clicked() {
                    self.view = View::Device;
                }
            }
            let width = u.available_width();
            let height = u.available_height();
            u.allocate_ui_with_layout(
                egui::vec2(width, height),
                egui::Layout::top_down(egui::Align::Min),
                |u| {
                    u.set_width(width);
                    u.spacing_mut().item_spacing.y = 3.;
                    u.add(
                        egui::Label::new(RichText::new(view.title()).size(22.).strong()).truncate(),
                    );
                    let subtitle = if blocked {
                        eyebrow("自检发现阻塞项。", paint).color(paint.error)
                    } else {
                        eyebrow(view.subtitle(), paint)
                    };
                    u.add(egui::Label::new(subtitle).truncate());
                },
            );
        });
    }
    pub(super) fn canvas_top(&mut self, ui: &mut egui::Ui, paint: Paint) {
        let reference = Preset::reference_themes();
        ui.horizontal(|u| {
            // Lay out commands first, so an unusually long theme name cannot
            // hide zoom or the way out of the clean view.
            u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                let clean = u.toggle_value(&mut self.clean, "纯净预览");
                workspace::focus_ring(u, &clean, paint, 7);
                clean.on_hover_text("隐藏辅助线与编辑面板，不改变输出");
                egui::ComboBox::from_id_salt("canvas_zoom")
                    .selected_text(self.zoom.label())
                    .width(94.)
                    .show_ui(u, |u| {
                        for zoom in Zoom::ALL {
                            u.selectable_value(&mut self.zoom, zoom, zoom.label());
                        }
                    });
                if !self.clean {
                    self.canvas_pages(u, &reference);
                }
                self.local_banner_button(u, paint);
                let name =
                    canvas_pages::current(&self.draft, &reference, self.selected_theme.as_deref())
                        .map_or("当前工作布局", |p| p.name.as_str());
                let width = u.available_width();
                u.allocate_ui_with_layout(
                    egui::vec2(width, 28.),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |u| {
                        if width > 154. {
                            u.label(eyebrow("当前布局", paint));
                        }
                        u.add(egui::Label::new(RichText::new(name).strong()).truncate())
                            .on_hover_text(name);
                    },
                );
            });
        });
        self.page_rotation_banner(ui, paint);
    }

    pub(super) fn canvas_dock(&mut self, ui: &mut egui::Ui, paint: Paint) {
        ui.horizontal(|u| {
            u.label(RichText::new("添加组件").strong());
            u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                u.label(eyebrow(
                    &format!("{} / 9 个组件", self.draft.cards.len()),
                    paint,
                ));
            });
        });
        let available = ui.available_width();
        let columns = canvas_dock_columns(available);
        let gap = ui.spacing().item_spacing.x;
        let width = (available - gap * (columns - 1) as f32) / columns as f32;
        for row in DOCK_ENTRIES.chunks(columns) {
            ui.horizontal(|u| {
                for entry in row {
                    let choice = entry.offer(&self.draft.cards);
                    let enabled = self.online && choice.is_some();
                    let existing = matches!(choice, Some(DockChoice::Select(_)));
                    let resp = u
                        .add_enabled_ui(enabled, |u| dock_button(u, *entry, width, existing, paint))
                        .inner;
                    let hint = match (existing, entry.shape) {
                        (true, _) => "定位已有组件；可在属性检查器中复制".into(),
                        (false, Some(shape)) => format!(
                            "添加{}的{}；可在属性检查器中调整",
                            entry.metric.label(),
                            shape.label(),
                        ),
                        (false, None) => "添加组件到画布".into(),
                    };
                    let resp = resp
                        .on_hover_text(hint)
                        .on_disabled_hover_text(if self.online {
                            "组件或行数已达上限"
                        } else {
                            "需要连接后台"
                        });
                    if resp.clicked()
                        && let Some(choice) = choice
                    {
                        self.inspector = Inspector::Card;
                        match choice {
                            DockChoice::Select(index) => self.active = index,
                            DockChoice::Add(card) => {
                                self.active = self.draft.cards.len();
                                self.draft.cards.push(card);
                            }
                        }
                    }
                }
            });
        }
        if let Some(state) = self.state.as_ref().filter(|_| self.online)
            && let Some((text, ready)) = fan_monitoring_status(&self.draft.cards, state)
        {
            ui.horizontal(|u| {
                dot(u, if ready { paint.success } else { paint.warning });
                u.label(eyebrow(&text, paint));
            });
        }
    }

    fn theme_actions(&mut self, ui: &mut egui::Ui, paint: Paint) {
        ui.horizontal_wrapped(|u| {
            u.label(eyebrow("点击缩略图预览示例画面，确认后再应用。", paint));
            u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                egui::Popup::menu(&u.button("将当前画布存为新预设"))
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|u| {
                        if self.save_canvas_snapshot(
                            u,
                            &Preset::reference_themes(),
                            "输入主题名称",
                            "保存主题",
                        ) {
                            u.close();
                        }
                    });
            });
        });
        let mut menu_open = false;
        egui::Popup::menu(&ui.button("主题文件…"))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|u| {
                menu_open = true;
                u.label("导入／导出 .vktheme");
                u.add(
                    egui::TextEdit::singleline(&mut self.theme_path)
                        .hint_text("本地 .vktheme 路径")
                        .desired_width(282.),
                );
                let package = vk_core::theme_package::is_package(std::path::Path::new(
                    self.theme_path.trim(),
                ));
                // Keep import/export reachable with both image choices and
                // font consent visible in a compact Studio window.
                egui::ScrollArea::vertical()
                    .id_salt("theme-share-options")
                    .max_height((u.ctx().screen_rect().height() - 154.).max(96.))
                    .show(u, |u| self.theme_share_options(u, package));
                if self.theme_io.can_cancel_import() && u.button("取消导入").clicked() {
                    self.theme_io.cancel_import();
                    u.close();
                }
                let ready = !self.theme_io.busy() && package;
                u.horizontal(|u| {
                    if u.add_enabled(ready, egui::Button::new("导入")).clicked() {
                        let path = std::path::PathBuf::from(self.theme_path.trim());
                        self.start_theme_file(super::theme_io::Action::Import(path), u.ctx());
                        u.close();
                    }
                    if u.add_enabled(ready, egui::Button::new("导出当前主题"))
                        .clicked()
                    {
                        let name = self
                            .selected_theme
                            .clone()
                            .unwrap_or_else(|| "分享主题".to_owned());
                        let mut preset = Preset::capture(name, &self.draft);
                        if self.theme_io.layout_only
                            && let Some(visual) = &mut preset.visual
                        {
                            visual.background.path.clear();
                        }
                        let path = std::path::PathBuf::from(self.theme_path.trim());
                        let mut primary: Vec<_> =
                            std::mem::take(&mut self.theme_io.selected_images)
                                .into_iter()
                                .map(|(index, _)| index)
                                .collect();
                        let mut backups: Vec<_> =
                            std::mem::take(&mut self.theme_io.selected_backups)
                                .into_iter()
                                .map(|(index, _, _)| index)
                                .collect();
                        primary.sort_unstable();
                        backups.sort_unstable();
                        let font = self.theme_io.take_font();
                        self.start_theme_file(
                            super::theme_io::Action::Export(
                                path,
                                Box::new(preset),
                                super::theme_io::ArtworkChoices {
                                    primary,
                                    backups,
                                    font,
                                },
                            ),
                            u.ctx(),
                        );
                        u.close();
                    }
                });
            });
        if !menu_open {
            self.theme_io.selected_images.clear();
            self.theme_io.selected_backups.clear();
            self.theme_io.clear_font_choice();
        }
    }

    fn theme_share_options(&mut self, u: &mut egui::Ui, package: bool) {
        if package {
            u.checkbox(&mut self.theme_io.layout_only, "只分享布局和样式");
            u.small(if self.theme_io.layout_only {
                "不读取或附带壁纸、图片和字体。导出不覆盖已有文件。"
            } else if vk_core::video_wallpaper::is_clip(&self.draft.background.path) {
                "当前动态壁纸仅在本机使用，不随主题导出。组件素材需单独勾选。导出不覆盖已有文件。"
            } else {
                "包含当前静态壁纸，组件素材需单独勾选。导出不覆盖已有文件。"
            });
        } else if !self.theme_path.trim().is_empty() {
            u.small("请输入以 .vktheme 结尾的本地路径。");
        }
        let chosen = &mut self.theme_io.selected_images;
        let backups = &mut self.theme_io.selected_backups;
        if package && !self.theme_io.layout_only {
            let candidates: Vec<_> = self
                .draft
                .cards
                .iter()
                .enumerate()
                .filter(|(_, card)| card.metric == Metric::Image)
                .filter_map(|(index, card)| {
                    card.image
                        .as_ref()
                        .filter(|image| image.can_pack_main_image())
                        .map(|image| (index, image.path.clone()))
                })
                .collect();
            chosen.retain(|item| candidates.contains(item));
            if !candidates.is_empty() {
                u.small("可勾选 PNG、静态 SVG 或 GIF 主图。GIF 保留动画，不带本机风扇设置。");
                egui::ScrollArea::vertical().max_height(125.).show(u, |u| {
                    for item in candidates {
                        let filename = std::path::Path::new(&item.1)
                            .file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("图片");
                        let mut enabled = chosen.contains(&item);
                        if u.checkbox(
                            &mut enabled,
                            format!("打包组件 {:02} · {filename}", item.0 + 1),
                        )
                        .changed()
                        {
                            if enabled {
                                chosen.push(item);
                            } else {
                                chosen.retain(|choice| choice != &item);
                            }
                        }
                    }
                });
            }
            let available: Vec<_> = self
                .draft
                .cards
                .iter()
                .enumerate()
                .filter(|(_, card)| card.metric == Metric::Image)
                .filter_map(|(index, card)| {
                    let image = card.image.as_ref()?;
                    let rule = image.shareable_temperature_backup()?;
                    let main = image.path.clone();
                    chosen
                        .contains(&(index, main.clone()))
                        .then(|| (index, main, rule.clone()))
                })
                .collect();
            // A new binding, path, source, threshold, or deselected
            // primary invalidates the previous backup consent.
            backups.retain(|choice| available.contains(choice));
            if !available.is_empty() {
                u.small("若还想分享温度切图，请另外勾选对应备用图；只选主图不会保留切图规则。");
                egui::ScrollArea::vertical()
                    .id_salt("theme-temperature-backups")
                    .max_height(105.)
                    .show(u, |u| {
                        for item in available {
                            let rule = &item.2;
                            let filename = std::path::Path::new(&rule.alternate_path)
                                .file_name()
                                .and_then(|name| name.to_str())
                                .unwrap_or("备用图片");
                            let sensor = match rule.sensor {
                                vk_core::image_card::TemperatureSensor::Cpu => "CPU",
                                vk_core::image_card::TemperatureSensor::Gpu => "GPU",
                            };
                            let label = format!(
                                "另带备用 {:02} · {filename} · {sensor} ≥ {}°C",
                                item.0 + 1,
                                rule.threshold_c,
                            );
                            let mut enabled = backups.contains(&item);
                            if u.checkbox(&mut enabled, label).changed() {
                                if enabled {
                                    backups.push(item);
                                } else {
                                    backups.retain(|choice| choice != &item);
                                }
                            }
                        }
                    });
            }
        } else {
            chosen.clear();
            backups.clear();
        }
        if package
            && !self.theme_io.layout_only
            && self
                .draft
                .cards
                .iter()
                .any(|card| card.metric == Metric::Text)
        {
            self.theme_io
                .font_picker(u, self.theme_path.trim(), self.draft.theme_font);
        } else {
            self.theme_io.clear_font_choice();
        }
    }

    pub(super) fn themes(&mut self, ui: &mut egui::Ui, paint: Paint) {
        self.dual_fan_theme(ui, paint);
        if !self.online {
            ui.label(eyebrow(
                "离线浏览 · 可预览示例画面，连接后台后再应用。",
                paint,
            ));
        } else {
            self.theme_actions(ui, paint);
        }
        if let Some(text) = &self.theme_notice {
            ui.label(eyebrow(text, paint));
        }
        ui.add_space(8.);
        ui.horizontal_wrapped(|u| {
            for (i, text) in [
                "全部",
                "极简",
                "监控",
                "动态",
                "音乐与时钟",
                "我的主题",
                "收藏",
            ]
            .into_iter()
            .enumerate()
            {
                let filter = u.add(active(text, self.theme_filter == i as u8, paint));
                workspace::focus_ring(u, &filter, paint, 7);
                if filter.clicked() {
                    self.theme_filter = i as u8;
                }
            }
            u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                u.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text("搜索主题…")
                        .desired_width(152.),
                );
            });
        });
        ui.add_space(8.);
        let mut all: Vec<_> = self
            .draft
            .presets
            .iter()
            .enumerate()
            .map(|(i, p)| (Some(i), p.clone()))
            .collect();
        let mut builtins = Preset::reference_themes()
            .into_iter()
            .filter(|reference| !all.iter().any(|(_, p)| p.name == reference.name))
            .map(|p| (None, p))
            .collect::<Vec<_>>();
        builtins.append(&mut all);
        let all = builtins;
        if !self
            .thumbs
            .iter()
            .map(|(p, _)| p)
            .eq(all.iter().map(|(_, p)| p))
        {
            self.refresh_theme_previews(ui.ctx(), &all);
        }
        let query = self.search.trim().to_lowercase();
        let results: Vec<_> = all
            .iter()
            .enumerate()
            .filter(|(_, (custom, p))| {
                let music = p.cards.iter().any(|c| c.metric == Metric::Music);
                let motion = p
                    .visual
                    .as_ref()
                    .is_some_and(|v| v.background.effect != Effect::Off);
                let matches = match self.theme_filter {
                    1 => !music && !motion && p.cards.len() <= 3,
                    2 => !music,
                    3 => motion,
                    4 => music || p.cards.iter().any(|c| c.metric == Metric::Clock),
                    5 => custom.is_some() && p.visual.is_some(),
                    6 => self.preferences.favorites.contains(&p.name),
                    _ => true,
                };
                matches && p.name.to_lowercase().contains(&query)
            })
            .collect();
        if results.is_empty() {
            self.theme_preview_dialog(ui.ctx(), paint, &[]);
            ui.label(eyebrow("没有匹配的主题。", paint));
            return;
        }
        ui.spacing_mut().item_spacing = egui::vec2(16., 16.);
        let cols = if ui.available_width() < 390. { 1 } else { 2 };
        let outer = ((ui.available_width() - 16. * (cols - 1) as f32) / cols as f32).floor();
        let w = (outer - 26.).max(1.);
        let mut remove = None;
        for row in results.chunks(cols) {
            ui.horizontal_top(|u| {
                for (slot, (idx, p)) in row {
                    u.allocate_ui_with_layout(
                        egui::vec2(outer, 0.),
                        egui::Layout::top_down(egui::Align::Min),
                        |u| {
                            let current = self.state.is_some()
                                && p.cards == self.draft.cards
                                && p.visual.as_ref().is_none_or(|v| {
                                    v.background == self.draft.background
                                        && v.theme_font == self.draft.theme_font
                                        && v.flip == self.draft.display.flip
                                });
                            paint
                                .group(12)
                                .corner_radius(10)
                                .stroke(egui::Stroke::new(
                                    1.0_f32,
                                    if current { paint.blue } else { paint.line },
                                ))
                                .show(u, |u| {
                                    u.set_width(w);
                                    u.spacing_mut().item_spacing.y = 8.;
                                    let (r, image) = u.allocate_exact_size(
                                        egui::vec2(w, w * HEIGHT as f32 / WIDTH as f32),
                                        egui::Sense::click(),
                                    );
                                    image.widget_info(|| {
                                        egui::WidgetInfo::labeled(
                                            egui::WidgetType::Button,
                                            true,
                                            format!("预览 {}", p.name),
                                        )
                                    });
                                    u.painter()
                                        .rect_filled(r, 6., Color32::from_rgb(18, 24, 37));
                                    if let Some((_, texture)) = self.thumbs.get(*slot) {
                                        u.painter().image(
                                            texture.id(),
                                            r,
                                            egui::Rect::from_min_max(
                                                egui::Pos2::ZERO,
                                                egui::pos2(1., 1.),
                                            ),
                                            Color32::WHITE,
                                        );
                                    }
                                    workspace::focus_ring(u, &image, paint, 6);
                                    u.add(
                                        egui::Label::new(RichText::new(&p.name).size(14.).strong())
                                            .truncate(),
                                    )
                                    .on_hover_text(&p.name);
                                    u.label(eyebrow(
                                        if idx.is_none() {
                                            "内置主题 · 仅更改画面"
                                        } else if p.visual.is_some() {
                                            "视觉预设 · 保留设备和传感器"
                                        } else {
                                            "布局预设 · 保留当前背景"
                                        },
                                        paint,
                                    ));
                                    u.horizontal_wrapped(|u| {
                                        let preview = u.button("预览主题");
                                        workspace::focus_ring(u, &preview, paint, 7);
                                        if preview.clicked()
                                            || image.on_hover_text("预览主题").clicked()
                                        {
                                            self.open_theme_preview(p);
                                        }
                                        if current {
                                            u.label(eyebrow("当前草稿", paint));
                                        }
                                        if !self.online {
                                            return;
                                        }
                                        let starred = self.preferences.favorites.contains(&p.name);
                                        if u.button(if starred {
                                            "★ 已收藏"
                                        } else {
                                            "☆ 收藏"
                                        })
                                        .clicked()
                                        {
                                            let mut next = self.preferences.clone();
                                            next.toggle(&p.name);
                                            match next.save(&self.path) {
                                                Ok(()) => self.preferences = next,
                                                Err(e) => {
                                                    self.theme_notice =
                                                        Some(format!("收藏保存失败：{e}"))
                                                }
                                            }
                                        }
                                        if let Some(idx) = idx {
                                            u.menu_button("更多", |u| {
                                                if u.button("删除此预设").clicked() {
                                                    remove = Some(*idx);
                                                    u.close();
                                                }
                                            });
                                        }
                                    });
                                });
                        },
                    );
                }
            });
        }
        if let Some(i) = remove {
            let p = self.draft.presets.remove(i);
            if self.selected_theme.as_ref() == Some(&p.name) {
                self.selected_theme = None;
            }
        }
        let choices: Vec<_> = results.iter().map(|(_, (_, p))| p).collect();
        self.theme_preview_dialog(ui.ctx(), paint, &choices);
    }
    fn refresh_theme_previews(&mut self, ctx: &egui::Context, presets: &[(Option<usize>, Preset)]) {
        let mut renderer = vk_core::monitor::Renderer::new();
        let reading = theme_preview::sample_reading();
        self.thumbs = presets
            .iter()
            .map(|(_, p)| {
                let mut cfg = Config::default();
                p.apply(&mut cfg);
                theme_preview::prepare_sample(&mut cfg);
                let pixels = renderer.render(&cfg, &reading, std::path::Path::new("."), 60);
                let image =
                    image::RgbaImage::from_raw(WIDTH as u32, HEIGHT as u32, pixels.to_vec())
                        .expect("validated framebuffer");
                let thumb = image::imageops::resize(
                    &image,
                    480,
                    180,
                    image::imageops::FilterType::Triangle,
                );
                (
                    p.clone(),
                    ctx.load_texture(
                        "theme-preview",
                        ColorImage::from_rgba_unmultiplied([480, 180], thumb.as_raw()),
                        TextureOptions::LINEAR,
                    ),
                )
            })
            .collect();
    }
    pub(super) fn device_overview(&mut self, ui: &mut egui::Ui, paint: Paint) {
        let state = self.state.as_ref().filter(|_| self.online);
        paint.group(16).show(ui, |u| {
            u.horizontal(|u| {
                u.vertical(|u| {
                    u.label(eyebrow("DEVICE / 01", paint));
                    u.label(RichText::new("VK03M").size(20.).strong());
                    u.label(eyebrow("MS9132 · 960 × 360 · USB HID / Bulk", paint));
                    if let Some(state) = state {
                        u.label(eyebrow(&frame_rates(state), paint))
                            .on_hover_text(if state.mock {
                                "模拟输出只计软件流程，不发送 USB。"
                            } else {
                                "旧 USB 发送口径包含缓存重发和清黑；新普通画面见下方主机成功提交。"
                            });
                    }
                });
                u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                    let (label, color) = self.connection(paint);
                    u.label(label);
                    dot(u, color);
                });
            });
            if let Some(state) = state {
                u.separator();
                if let Some(timing) = self.frame_timing {
                    u.label(eyebrow("最近单帧耗时（不含传输或窗口显示）", paint));
                    u.horizontal_wrapped(|u| {
                        u.label(frame_stage_label("后台渲染", timing.render, "尚无样本"));
                        let missing_encode = if state.mock {
                            "模拟模式不编码"
                        } else {
                            "尚未编码"
                        };
                        u.label(frame_stage_label("USB 编码", timing.encode, missing_encode));
                    });
                } else {
                    u.label(eyebrow("后台未提供单帧耗时", paint));
                }
            }
        });
        ui.add_space(8.);
        self.connection_guide.entry(ui, paint);
        ui.add_space(14.);
    }
    pub(super) fn usb_host_diagnostics(&self, ui: &mut egui::Ui, paint: Paint) {
        let Some(state) = self.state.as_ref().filter(|_| self.online) else {
            return;
        };
        paint.group(12).show(ui, |u| {
            u.label(eyebrow("USB 主机提交诊断", paint));
                u.horizontal_wrapped(|u| {
                    u.label(format!("配置帧率 {} FPS", state.config.display.fps));
                    u.label(usb_host_submit_label(state)).on_hover_text(
                        "同一 USB 连接的最近完整窗口，只计主机成功提交的新普通画面；不含黑帧、缓存重发或保活，不代表实屏反馈。",
                    );
                });
        });
    }

    pub(super) fn global_status(&mut self, ui: &mut egui::Ui, paint: Paint) {
        ui.horizontal(|u| {
            let persisted =
                self.state.as_ref().is_some_and(|s| s.persisted) && self.draft_base.is_none();
            dot(
                u,
                if self.online && persisted {
                    paint.success
                } else {
                    paint.warning
                },
            );
            u.label(eyebrow(
                if !self.online {
                    "后台未连接"
                } else if persisted {
                    "已保存"
                } else {
                    "待保存"
                },
                paint,
            ));
            if let Some(error) = self.error.as_deref().or_else(|| {
                self.state
                    .as_ref()
                    .filter(|_| self.online)
                    .and_then(|s| s.diagnostic.as_deref())
            }) {
                u.label(egui::RichText::new(error).size(11.).color(paint.error));
            }
            if let Some(s) = self.state.as_ref().filter(|_| self.online) {
                u.add(egui::Label::new(eyebrow(&s.device, paint)).truncate())
                    .on_hover_text(&s.device);
            }
            u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                if let Some(s) = self.state.as_ref().filter(|_| self.online) {
                    u.label(eyebrow(&daemon_cpu_label(s.cpu), paint));
                }
                self.build_status(u, paint);
            });
        });
    }
    pub(super) fn output_bar(&mut self, ui: &mut egui::Ui, paint: Paint) {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
            let paused = self.state.as_ref().is_some_and(|s| s.paused || s.black);
            let mock = self.state.as_ref().is_some_and(|s| s.mock);
            // Keep real output and edit controls visible before allocating the status label.
            u.add_enabled_ui(self.online, |u| {
                let snap = u.toggle_value(&mut self.draft.display.grid_snap, "网格吸附");
                workspace::focus_ring(u, &snap, paint, 7);
                snap.on_hover_text("自由卡片移动或缩放时，优先对齐其他卡片边缘并显示参考线，否则吸附到 8 像素网格。关闭可逐像素调整。");
                if u.button(RichText::new("清黑屏").color(paint.error))
                    .clicked()
                {
                    self.send(Request::Black);
                }
                u.toggle_value(&mut self.draft.display.flip, "180° 翻转");
                if u.button(if paused { "恢复" } else { "暂停" }).clicked() {
                    self.send(if paused {
                        Request::Resume
                    } else {
                        Request::Pause
                    });
                }
            });
            let (label, color) = self.connection(paint);
            let label = if self.online && mock && !paused && color != paint.error {
                "模拟推流"
            } else {
                label
            };
            let width = u.available_width();
            u.allocate_ui_with_layout(
                egui::vec2(width, 28.),
                egui::Layout::left_to_right(egui::Align::Center),
                |u| {
                    dot(u, color);
                    u.add(egui::Label::new(RichText::new(label).size(11.).strong()).truncate());
                    if u.available_width() > 125.
                        && let Some(state) = self.state.as_ref().filter(|_| self.online)
                    {
                        u.add(egui::Label::new(eyebrow(&frame_rates(state), paint)).truncate());
                    }
                },
            );
        });
    }
}

#[derive(Clone, Copy)]
struct DockEntry {
    metric: Metric,
    shape: Option<InstrumentShape>,
    title: &'static str,
}

enum DockChoice {
    Select(usize),
    Add(Card),
}

const DOCK_ENTRIES: [DockEntry; 15] = [
    DockEntry::metric(Metric::Fan, "风扇转速"),
    DockEntry::metric(Metric::Cpu, "CPU 处理器"),
    DockEntry::metric(Metric::Gpu, "GPU 显卡"),
    DockEntry::metric(Metric::Memory, "内存占用"),
    DockEntry::metric(Metric::Network, "网络流量"),
    DockEntry::metric(Metric::SystemPower, "系统功耗"),
    DockEntry::metric(Metric::Clock, "时钟"),
    DockEntry::metric(Metric::Music, "音乐控制"),
    DockEntry::instrument(Metric::Fan, InstrumentShape::Dial, "圆形表盘"),
    DockEntry::instrument(Metric::Gpu, InstrumentShape::Capsule, "胶囊卡片"),
    DockEntry::instrument(Metric::Memory, InstrumentShape::Ring, "环形进度"),
    DockEntry::instrument(Metric::Network, InstrumentShape::Asymmetric, "自定义异形"),
    DockEntry::metric(Metric::Text, "自定义文本"),
    DockEntry::metric(Metric::Disk, "磁盘容量"),
    DockEntry::metric(Metric::Image, "图片素材"),
];

impl DockEntry {
    const fn metric(metric: Metric, title: &'static str) -> Self {
        Self {
            metric,
            title,
            shape: None,
        }
    }
    const fn instrument(metric: Metric, shape: InstrumentShape, title: &'static str) -> Self {
        Self {
            metric,
            title,
            shape: Some(shape),
        }
    }
    fn offer(self, cards: &[Card]) -> Option<DockChoice> {
        if let Some(index) = cards.iter().position(|card| {
            card.metric == self.metric
                && self
                    .shape
                    .is_none_or(|shape| card.instrument.as_ref().is_some_and(|i| i.shape == shape))
        }) {
            return Some(DockChoice::Select(index));
        }
        if cards.len() >= 9 {
            return None;
        }
        let mut candidate = if let Some(shape) = self
            .shape
            .or((self.metric == Metric::Fan).then_some(InstrumentShape::Dial))
        {
            Card::instrument(self.metric, shape)
        } else {
            Card::metric(self.metric)
        };
        if self.shape == Some(InstrumentShape::Asymmetric) {
            // The shortcut starts in free placement; changing back to automatic
            // later leaves the shape in place without implicit conversion.
            candidate.placement = Some(vk_core::config::CardPlacement {
                x: 504,
                y: 194,
                width: 412,
                height: 140,
            });
        }
        let mut next = Vec::from(cards);
        next.push(candidate);
        if layout(&next).1 > 4 {
            return None;
        }
        next.pop().map(DockChoice::Add)
    }
}

pub(super) fn canvas_dock_columns(available: f32) -> usize {
    if available >= 548. {
        4
    } else if available >= 365. {
        3
    } else {
        2
    }
}

enum LayerAction {
    Visibility,
    Lock,
    Reorder { to: usize, cards: Vec<Card> },
}

const BOTTOM_REFLOW: &str = "置底会改变卡片摆放；可先在画布右键选择「自由放置」。";

fn send_layer_to_bottom(cards: &[Card], from: usize) -> Result<Vec<Card>, &'static str> {
    let after = reordered(cards, from, 0).ok_or("图层已锁定、已在最底层，或移动后会超过四行")?;
    let before_tiles = vk_core::monitor::card_tiles(cards);
    let after_tiles = vk_core::monitor::card_tiles(&after);
    // Compare each card with its own old rectangle, not with the rectangle
    // at the old list index. Hidden cards still occupy automatic cells.
    let same_geometry = before_tiles.iter().enumerate().all(|(old, tile)| {
        let new = match old.cmp(&from) {
            std::cmp::Ordering::Less => old + 1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => old,
        };
        *tile == after_tiles[new]
    });
    if same_geometry {
        Ok(after)
    } else {
        Err(BOTTOM_REFLOW)
    }
}

fn layer_menu(ui: &mut egui::Ui, cards: &[Card], index: usize) -> Option<LayerAction> {
    let card = &cards[index];
    let label = if card.visible {
        "隐藏图层"
    } else {
        "显示图层"
    };
    let lock_label = if card.locked {
        "解锁图层"
    } else {
        "锁定图层"
    };
    let action = if ui.button(label).clicked() {
        Some(LayerAction::Visibility)
    } else if ui.button(lock_label).clicked() {
        Some(LayerAction::Lock)
    } else {
        let top = cards.len() - 1;
        // The compositor paints from the bottom layer to the top layer.
        let up = index + 1;
        let down = index.saturating_sub(1);
        let up_blocked = "图层已锁定、已在最上层，或移动后会超过四行";
        [
            (top, "置顶", reordered(cards, index, top).ok_or(up_blocked)),
            (
                up,
                "上移一层",
                reordered(cards, index, up).ok_or(up_blocked),
            ),
            (
                down,
                "下移一层",
                reordered(cards, index, down).ok_or("图层已锁定、已在最底层，或移动后会超过四行"),
            ),
            (0, "置底", send_layer_to_bottom(cards, index)),
        ]
        .into_iter()
        .find_map(|(to, label, moved)| {
            let response = ui.add_enabled(moved.is_ok(), egui::Button::new(label));
            match moved {
                Ok(cards) if response.clicked() => Some(LayerAction::Reorder { to, cards }),
                Err(reason) => {
                    response.on_disabled_hover_text(reason);
                    if reason == BOTTOM_REFLOW {
                        ui.small(reason);
                    }
                    None
                }
                Ok(_) => None,
            }
        })
    };
    if action.is_some() {
        ui.close();
    }
    action
}

fn layer_title(card: &Card) -> String {
    let metric = card
        .fan_role()
        .map_or(card.metric.label(), |role| role.label());
    if let Some(instrument) = &card.instrument {
        format!("{metric} · {}", instrument.shape.label())
    } else if card.style != CardStyle::Classic {
        format!("{metric} · {}", card.style.label())
    } else {
        metric.to_owned()
    }
}

fn fan_monitoring_status(cards: &[Card], state: &State) -> Option<(String, bool)> {
    let fans = cards.iter().filter(|card| card.metric == Metric::Fan);
    let mut total = 0;
    let mut reporting = 0;
    for card in fans {
        total += 1;
        let instrument = card.instrument.as_ref();
        let id = instrument.and_then(|i| i.fan_id.as_deref());
        let field = instrument.map_or(FanField::Rpm, |i| i.fan_field);
        let fresh = !state.sample_stale
            && state
                .reading
                .selected_fan(id)
                .is_some_and(|fan| match field {
                    FanField::Rpm => fan.rpm.is_some(),
                    FanField::Duty => fan.duty_pct.is_some(),
                    FanField::Temperature => fan.temperature_c.is_some(),
                });
        reporting += usize::from(fresh);
    }
    (total > 0).then(|| {
        if state.sample_stale {
            ("风扇采样已过期".into(), false)
        } else {
            let name = if state.demo {
                "样例风扇读数"
            } else {
                "风扇读数"
            };
            (
                format!("{name} · {reporting}/{total} 个组件可用"),
                reporting == total,
            )
        }
    })
}

fn dock_button(
    ui: &mut egui::Ui,
    entry: DockEntry,
    width: f32,
    existing: bool,
    paint: Paint,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width.max(1.), 34.), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), entry.title)
    });
    let painter = ui.painter_at(rect);
    let fill = if response.hovered() {
        paint.hover
    } else if existing {
        paint.tint(paint.control)
    } else {
        paint.card
    };
    let stroke = if existing && ui.is_enabled() {
        paint.blue
    } else {
        paint.strong
    };
    painter.rect_filled(rect, 8, fill);
    painter.rect_stroke(
        rect,
        8,
        egui::Stroke::new(1.0_f32, stroke),
        egui::StrokeKind::Inside,
    );
    let ink = if ui.is_enabled() {
        paint.ink
    } else {
        paint.muted
    };
    let label = egui::WidgetText::from(entry.title).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (width - 36.).max(1.),
        egui::FontId::proportional(14.),
    );
    let x = rect.center().x - (label.size().x + 22.) / 2.;
    let icon = egui::pos2(x + 7., rect.center().y);
    if let Some(shape) = entry.shape {
        shape_glyph(&painter, icon, shape, ink);
    } else {
        metric_glyph(&painter, icon, entry.metric, ink);
    }
    painter.galley(
        egui::pos2(x + 22., rect.center().y - label.size().y / 2.),
        label,
        ink,
    );
    workspace::focus_ring(ui, &response, paint, 8);
    response
}

fn metric_glyph(p: &egui::Painter, c: egui::Pos2, metric: Metric, ink: Color32) {
    let stroke = egui::Stroke::new(1.2_f32, ink);
    match metric {
        Metric::Fan => {
            p.circle_stroke(c, 7., stroke);
            p.circle_filled(c, 1.25, ink);
            for direction in [
                egui::vec2(0., -1.),
                egui::vec2(-0.87, 0.5),
                egui::vec2(0.87, 0.5),
            ] {
                p.circle_stroke(c + direction * 3.6, 1.5, stroke);
            }
        }
        Metric::SystemPower => {
            let point = |x, y| c + egui::vec2(x, y);
            p.add(egui::Shape::line(
                vec![
                    point(2., -7.),
                    point(-4., 1.),
                    point(1., 1.),
                    point(-2., 7.),
                    point(4., -1.),
                ],
                stroke,
            ));
        }
        _ => super::canvas_stage::component_icon(p, c, metric, ink),
    }
}

fn shape_glyph(p: &egui::Painter, c: egui::Pos2, shape: InstrumentShape, ink: Color32) {
    let stroke = egui::Stroke::new(1.15_f32, ink);
    let point = |x, y| c + egui::vec2(x, y);
    match shape {
        InstrumentShape::Dial | InstrumentShape::Ring => {
            p.circle_stroke(c, 7., stroke);
            if shape == InstrumentShape::Dial {
                p.line_segment([c, point(3., -4.)], stroke);
                p.circle_filled(c, 1.3, ink);
            } else {
                p.circle_stroke(c, 4.7, stroke);
            }
        }
        InstrumentShape::Capsule | InstrumentShape::Rectangle => {
            p.rect_stroke(
                egui::Rect::from_center_size(c, egui::vec2(15., 9.)),
                if shape == InstrumentShape::Capsule {
                    5
                } else {
                    1
                },
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        InstrumentShape::Asymmetric => {
            p.add(egui::Shape::closed_line(
                vec![
                    point(-7., -5.),
                    point(1., -5.),
                    point(4., -1.),
                    point(7., -1.),
                    point(7., 5.),
                    point(-7., 5.),
                ],
                stroke,
            ));
        }
    }
}

fn daemon_cpu_label(cpu: Option<f32>) -> String {
    cpu.filter(|n| n.is_finite() && *n >= 0.)
        .map_or_else(|| "后台 CPU --".into(), |n| format!("后台 CPU {n:.2}%"))
}
fn frame_stage_label(
    name: &str,
    sample: Option<vk_core::ipc::FrameStageTime>,
    missing: &str,
) -> String {
    sample.map_or_else(
        || format!("{name}：{missing}"),
        |sample| format!("{name}：{} µs（帧 {}）", sample.elapsed_us, sample.frame_no),
    )
}

fn usb_host_submit_label(state: &State) -> String {
    if state.mock {
        return "USB 主机成功提交：--（模拟不发送）".into();
    }
    state
        .usb_host_submit_fps
        .filter(|fps| fps.is_finite() && *fps >= 0.)
        .map_or_else(
            || "USB 主机成功提交：--（尚无同连接窗口）".into(),
            |fps| format!("USB 主机成功提交：{fps:.1} FPS"),
        )
}

fn frame_rates(state: &State) -> String {
    if state.new_frame_fps.is_none() && state.effective_fps == 0. {
        return "等待帧率统计".into();
    }
    let fps = |value: Option<f32>| {
        value
            .filter(|v| v.is_finite() && *v >= 0.)
            .map_or_else(|| "--".into(), |v| format!("{v:.1}"))
    };
    let transport = if state.mock {
        "模拟输出"
    } else {
        "USB 发送"
    };
    format!(
        "新帧 {} FPS / {transport} {} FPS",
        fps(state.new_frame_fps),
        fps(Some(state.effective_fps)),
    )
}

#[cfg(test)]
mod status_tests {
    use super::*;
    use crate::ui::tests::click;
    fn painted_label_bounds(
        output: &egui::FullOutput,
        label: &str,
    ) -> Option<(egui::Rect, egui::Rect)> {
        fn in_shape(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect()),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| in_shape(shape, text)),
                _ => None,
            }
        }
        output.shapes.iter().find_map(|shape| {
            let label_rect = in_shape(&shape.shape, label)?;
            Some((label_rect, shape.clip_rect))
        })
    }

    fn find_painted_label(output: &egui::FullOutput, label: &str) -> egui::Rect {
        let (label_rect, clip) =
            painted_label_bounds(output, label).unwrap_or_else(|| panic!("{label} not drawn"));
        assert!(
            clip.expand(0.5).contains_rect(label_rect),
            "{label} clipped"
        );
        label_rect
    }

    #[test]
    fn compact_device_scroll_reaches_both_host_rate_labels() {
        assert_device_usb_diagnostics(egui::vec2(470., 410.));
    }

    #[test]
    fn desktop_device_scroll_distinguishes_unknown_zero_normal_and_mock_host_rate() {
        assert_device_usb_diagnostics(egui::vec2(1020., 740.));
    }

    fn assert_device_usb_diagnostics(viewport: egui::Vec2) {
        use std::cell::Cell;

        let (tx, _jobs) = mpsc::sync_channel(8);
        let (_backend, read) = mpsc::sync_channel(1);
        let mut app = App::new(tx, read, Default::default(), PathBuf::new(), None);
        app.view = View::Device;
        let mut state = super::super::tests::state("host-rate", 1);
        state.mock = false;
        state.config.display.fps = 17;
        app.apply_status(state.clone());
        let ctx = egui::Context::default();
        let time = Cell::new(0.);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, viewport);
        let draw = |app: &mut App, events| {
            time.set(time.get() + 0.1);
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time.get()),
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let visible = |output: &egui::FullOutput, label| {
            painted_label_bounds(output, label).is_some_and(|(bounds, clip)| {
                screen.contains_rect(bounds) && clip.contains_rect(bounds)
            })
        };
        const CONFIG: &str = "配置帧率 17 FPS";
        const UNKNOWN: &str = "USB 主机成功提交：--（尚无同连接窗口）";
        let mut output = draw(&mut app, vec![]);
        assert!(
            !visible(&output, CONFIG),
            "new diagnostics start below the operating controls"
        );
        for _ in 0..28 {
            if visible(&output, CONFIG) && visible(&output, UNKNOWN) {
                break;
            }
            draw(
                &mut app,
                vec![
                    egui::Event::PointerMoved(egui::pos2(viewport.x * 0.70, viewport.y * 0.70)),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0., -135.),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            for _ in 0..3 {
                draw(&mut app, vec![]);
            }
            output = draw(&mut app, vec![]);
        }
        assert!(
            visible(&output, CONFIG) && visible(&output, UNKNOWN),
            "full diagnostics must be reachable by scrolling at {viewport:?}"
        );
        for (mock, rate, label) in [
            (false, Some(0.), "USB 主机成功提交：0.0 FPS"),
            (false, Some(4.), "USB 主机成功提交：4.0 FPS"),
            (true, Some(98.), "USB 主机成功提交：--（模拟不发送）"),
        ] {
            state.mock = mock;
            state.usb_host_submit_fps = rate;
            app.apply_status(state.clone());
            let output = draw(&mut app, vec![]);
            assert!(
                visible(&output, CONFIG) && visible(&output, label),
                "whole labels must stay visible at {viewport:?}: {label}"
            );
        }
    }

    #[test]
    fn device_view_displays_independent_frame_timings_from_existing_status_updates() {
        use vk_core::ipc::FrameStageTime;

        let (tx, _jobs) = mpsc::sync_channel(8);
        let (out, read) = mpsc::sync_channel(4);
        let mut app = App::new(tx, read, Default::default(), PathBuf::new(), None);
        app.view = View::Device;
        let ctx = egui::Context::default();
        let draw = |app: &mut App| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1020., 740.),
                    )),
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let status = |instance, mock, stream, frame_timing| {
            let mut state = super::super::tests::state(instance, 1);
            state.frame_no = 21;
            state.mock = mock;
            state.new_frame_fps = Some(2.);
            state.effective_fps = 1.;
            out.send(Output::Status {
                requested: Instant::now(),
                state: Box::new(state),
                stream,
                frame_timing,
            })
            .ok()
            .unwrap();
        };
        let render = Some(FrameStageTime {
            frame_no: 21,
            elapsed_us: 733,
        });
        let encode = Some(FrameStageTime {
            frame_no: 18,
            elapsed_us: 419,
        });

        status("native", false, 1, None);
        find_painted_label(&draw(&mut app), "后台未提供单帧耗时");
        status(
            "native",
            false,
            1,
            Some(FrameTiming {
                render: None,
                encode: None,
            }),
        );
        let empty = draw(&mut app);
        find_painted_label(&empty, "后台渲染：尚无样本");
        find_painted_label(&empty, "USB 编码：尚未编码");
        status(
            "native",
            false,
            1,
            Some(FrameTiming {
                render,
                encode: None,
            }),
        );
        find_painted_label(&draw(&mut app), "USB 编码：尚未编码");
        status("native", false, 1, Some(FrameTiming { render, encode }));
        let device = draw(&mut app);
        find_painted_label(&device, "新帧 2.0 FPS / USB 发送 1.0 FPS");
        find_painted_label(&device, "后台渲染：733 µs（帧 21）");
        find_painted_label(&device, "USB 编码：419 µs（帧 18）");

        status(
            "mock",
            true,
            2,
            Some(FrameTiming {
                render: Some(FrameStageTime {
                    frame_no: 21,
                    elapsed_us: 0,
                }),
                encode: None,
            }),
        );
        let mock = draw(&mut app);
        find_painted_label(&mock, "新帧 2.0 FPS / 模拟输出 1.0 FPS");
        find_painted_label(&mock, "后台渲染：0 µs（帧 21）");
        find_painted_label(&mock, "USB 编码：模拟模式不编码");

        // First acknowledge a different daemon before it has sent timing.
        out.send(Output::Ack(Box::new(super::super::tests::state(
            "restart", 1,
        ))))
        .ok()
        .unwrap();
        find_painted_label(&draw(&mut app), "后台未提供单帧耗时");
        assert!(app.frame_timing.is_none());
        out.send(Output::Offline).ok().unwrap();
        draw(&mut app);
        assert!(!app.online && app.frame_timing.is_none());
    }

    #[test]
    fn device_output_color_controls_reach_the_regular_config_update_and_reset() {
        use vk_core::config::DisplayColor;
        let (jobs, requests) = mpsc::sync_channel(8);
        let (_, replies) = mpsc::sync_channel(4);
        let ctx = egui::Context::default();
        ctx.style_mut(|s| s.animation_time = 0.);
        let mut app = App::new(jobs, replies, Default::default(), PathBuf::new(), None);
        let mut state = super::super::tests::state("color-fixture", 4);
        state.mock = true;
        state.config.display.color = DisplayColor {
            contrast_pct: 110,
            gamma_pct: 125,
        };
        app.apply_status(state);
        app.view = View::Device;
        // Allow the two controls to be edited during an ordinary in-flight draft.
        app.inflight = true;
        let draw = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400., 1500.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let view = draw(&mut app, vec![]);
        draw(
            &mut app,
            click(find_painted_label(&view, "输出色彩校准").center()),
        );
        let open = draw(&mut app, vec![]);
        find_painted_label(&open, "对比度");
        find_painted_label(&open, "Gamma");
        let type_value = |app: &mut App, old: &str, value: &str| {
            let view = draw(app, vec![]);
            draw(app, click(find_painted_label(&view, old).center()));
            draw(app, vec![egui::Event::Text(value.to_owned())]);
            draw(
                app,
                vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        };
        type_value(&mut app, "110%", "120");
        type_value(&mut app, "125%", "145");
        let color = DisplayColor {
            contrast_pct: 120,
            gamma_pct: 145,
        };
        assert_eq!(app.draft.display.color, color);
        app.inflight = false;
        app.pending_since = Some(Instant::now() - Duration::from_millis(100));
        let view = draw(&mut app, vec![]);
        let (instance, base, config) = std::iter::from_fn(|| requests.try_recv().ok())
            .find_map(|job| match job {
                Job::DraftUpdate(Request::Update {
                    instance,
                    base,
                    config,
                    manual_preset: false,
                }) => Some((instance, base, config)),
                _ => None,
            })
            .expect("normal config request");
        assert_eq!((instance.as_str(), base), ("color-fixture", 4));
        assert_eq!(config.display.color, color);
        let mut expected = app.state.as_ref().unwrap().config.clone();
        expected.display.color = color;
        assert_eq!(*config, expected);
        draw(
            &mut app,
            click(find_painted_label(&view, "重置色彩").center()),
        );
        assert!(app.draft.display.color.is_identity());
    }

    #[test]
    fn device_lock_checkbox_and_rehearsal_use_separate_draft_and_mock_requests() {
        use vk_core::ipc::SessionLockStatus;
        let (jobs, requests) = mpsc::sync_channel(8);
        let (_, replies) = mpsc::sync_channel(4);
        let ctx = egui::Context::default();
        let mut app = App::new(jobs, replies, Default::default(), PathBuf::new(), None);
        let mut state = super::super::tests::state("lock-fixture", 3);
        state.mock = true;
        state.demo = true;
        state.config.display.blank_on_lock = true;
        state.session_lock = Some(SessionLockStatus {
            listening: false,
            blanked: true,
            state: SessionLockState::Unknown,
        });
        app.apply_status(state);
        app.view = View::Device;
        app.inflight = true;
        let draw = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1500., 1500.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let press = |app: &mut App, label| {
            let view = draw(app, vec![]);
            draw(app, click(find_painted_label(&view, label).center()));
        };
        let view = draw(&mut app, vec![]);
        find_painted_label(
            &view,
            "未确认 Windows 已解锁，副屏保持清黑。可关闭本设置恢复手动控制。",
        );
        press(&mut app, "Windows 锁屏时清黑并暂停副屏推流");
        assert!(!app.draft.display.blank_on_lock);
        app.inflight = false;
        app.pending_since = Some(Instant::now() - Duration::from_millis(100));
        draw(&mut app, vec![]);
        let (instance, base, cfg) = requests
            .try_iter()
            .find_map(|job| match job {
                Job::DraftUpdate(Request::Update {
                    instance,
                    base,
                    config,
                    manual_preset: false,
                }) => Some((instance, base, config)),
                _ => None,
            })
            .expect("normal display config draft");
        assert_eq!((instance.as_str(), base), ("lock-fixture", 3));
        let mut expected = app.state.as_ref().unwrap().config.clone();
        expected.display.blank_on_lock = false;
        assert_eq!(*cfg, expected);
        press(&mut app, "模拟锁屏");
        press(&mut app, "模拟解锁");
        let simulated: Vec<_> = requests
            .try_iter()
            .filter_map(|job| match job {
                Job::Request(Request::SimulateSessionLock { locked }) => Some(locked),
                _ => None,
            })
            .collect();
        assert_eq!(simulated, [true, false]);
    }

    #[test]
    fn device_night_schedule_controls_send_only_display_settings_over_the_regular_draft() {
        use vk_core::config::NightDimming;
        let (jobs, requests) = mpsc::sync_channel(8);
        let (_, replies) = mpsc::sync_channel(4);
        let ctx = egui::Context::default();
        ctx.style_mut(|s| s.animation_time = 0.);
        let mut app = App::new(jobs, replies, Default::default(), PathBuf::new(), None);
        let mut state = super::super::tests::state("night-fixture", 8);
        state.mock = true;
        app.apply_status(state);
        app.view = View::Device;
        app.inflight = true;
        let draw = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400., 1500.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| app.draw_workspace(ctx),
            )
        };
        let press_label = |app: &mut App, name| {
            let output = draw(app, vec![]);
            draw(app, click(find_painted_label(&output, name).center()));
        };
        let set_number = |app: &mut App, painted, typed: &str| {
            press_label(app, painted);
            draw(app, vec![egui::Event::Text(typed.into())]);
            draw(
                app,
                vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        };

        assert!(!app.draft.display.night_dimming.enabled);
        press_label(&mut app, "夜间软件调暗");
        press_label(&mut app, "按本地时间调暗");
        assert!(app.draft.display.night_dimming.enabled);
        set_number(&mut app, "22", "23");
        set_number(&mut app, "00", "25");
        set_number(&mut app, "07", "06");
        set_number(&mut app, "00", "45");
        set_number(&mut app, "50%", "36");
        let night = NightDimming {
            enabled: true,
            start_hour: 23,
            start_minute: 25,
            end_hour: 6,
            end_minute: 45,
            brightness_pct: 36,
        };
        assert_eq!(app.draft.display.night_dimming, night);

        app.inflight = false;
        app.pending_since = Some(Instant::now() - Duration::from_millis(100));
        draw(&mut app, vec![]);
        let (instance, base, config) = requests
            .try_iter()
            .find_map(|job| match job {
                Job::DraftUpdate(Request::Update {
                    instance,
                    base,
                    config,
                    manual_preset: false,
                }) => Some((instance, base, config)),
                _ => None,
            })
            .expect("normal config request");
        assert_eq!((instance.as_str(), base), ("night-fixture", 8));
        let mut expected = app.state.as_ref().unwrap().config.clone();
        expected.display.night_dimming = night;
        assert_eq!(*config, expected);
        press_label(&mut app, "按本地时间调暗");
        assert_eq!(
            app.draft.display.night_dimming,
            NightDimming {
                enabled: false,
                ..night
            }
        );
    }

    #[test]
    fn component_dock_exposes_all_actions_and_routes_each_click_to_the_draft_only() {
        use vk_core::config::Metric;
        for width in [430., 720.] {
            for (n, entry) in DOCK_ENTRIES.iter().enumerate() {
                let ctx = egui::Context::default();
                let paint = Paint::from(true, 0);
                paint.apply(&ctx, true);
                let mut fonts_with_cjk = FontDefinitions::default();
                if let Some(font) = fonts().into_iter().find_map(|p| std::fs::read(p).ok()) {
                    fonts_with_cjk
                        .font_data
                        .insert("dock-cjk".into(), FontData::from_owned(font).into());
                    fonts_with_cjk
                        .families
                        .entry(FontFamily::Proportional)
                        .or_default()
                        .push("dock-cjk".into());
                }
                ctx.set_fonts(fonts_with_cjk);
                let (tx, rx) = mpsc::sync_channel(2);
                let (_, read) = mpsc::sync_channel(1);
                let mut app = App::new(tx, read, Default::default(), PathBuf::new(), None);
                let mut state = super::super::tests::state("mock-dock", 1);
                state.mock = true;
                state.config.cards = vec![Card::metric(if entry.metric == Metric::Cpu {
                    Metric::Gpu
                } else {
                    Metric::Cpu
                })];
                app.apply_status(state);
                let frame = |app: &mut App, events| {
                    ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, 280.),
                            )),
                            events,
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |u| app.canvas_dock(u, paint));
                        },
                    )
                };
                let scene = frame(&mut app, vec![]);
                if n == 0 {
                    let labels: Vec<_> = DOCK_ENTRIES
                        .iter()
                        .map(|item| find_painted_label(&scene, item.title))
                        .collect();
                    let columns = if width >= 600. { 4 } else { 3 };
                    for (i, row) in labels.chunks(columns).enumerate() {
                        assert!(row.windows(2).all(|pair| pair[0].right() < pair[1].left()));
                        if i > 0 {
                            assert!(row[0].top() > labels[(i - 1) * columns].bottom());
                        }
                    }
                }
                let target = find_painted_label(&scene, entry.title).center();
                let _ = frame(&mut app, click(target));
                assert_eq!(
                    app.draft.cards.len(),
                    2,
                    "{} did not add a card",
                    entry.title
                );
                let card = &app.draft.cards[app.active];
                let expected_shape = entry.shape.or_else(|| {
                    Card::metric(entry.metric)
                        .instrument
                        .map(|meter| meter.shape)
                });
                assert_eq!(card.metric, entry.metric);
                assert_eq!(card.instrument.as_ref().map(|i| i.shape), expected_shape);
                assert!(matches!(app.inspector, Inspector::Card));
                assert!(app.draft.validate().is_ok());
                let scene = frame(&mut app, vec![]);
                let _ = frame(
                    &mut app,
                    click(find_painted_label(&scene, entry.title).center()),
                );
                assert_eq!(
                    app.draft.cards.len(),
                    2,
                    "repeat must focus the matching card"
                );
                assert!(
                    rx.try_recv().is_err(),
                    "component editing must not issue any device command"
                );
            }
        }
    }

    #[test]
    fn dock_preserves_existing_reachability_and_obeys_core_placement_limits() {
        let gauge = DOCK_ENTRIES[8];
        let mut cards = vec![Card::metric(Metric::Cpu); 9];
        assert!(gauge.offer(&cards).is_none());
        cards[4] = Card::instrument(Metric::Fan, InstrumentShape::Dial);
        assert!(matches!(gauge.offer(&cards), Some(DockChoice::Select(4))));
        cards = vec![
            Card {
                span: 3,
                ..Card::metric(Metric::Cpu)
            };
            4
        ];
        // A real free-position card does not consume an automatic grid row.
        assert!(gauge.offer(&cards).is_none());
        cards[3].placement = Some(vk_core::config::CardPlacement {
            x: 12,
            y: 48,
            width: 120,
            height: 90,
        });
        assert!(matches!(gauge.offer(&cards), Some(DockChoice::Add(_))));
    }

    #[test]
    fn fan_badge_distinguishes_absent_and_stale_live_or_demo_values() {
        let card = Card::instrument(Metric::Fan, InstrumentShape::Dial);
        let mut state = super::super::tests::state("sample", 1);
        let report = |state: &State| fan_monitoring_status(std::slice::from_ref(&card), state);
        assert_eq!(
            report(&state),
            Some(("风扇读数 · 0/1 个组件可用".into(), false))
        );
        state.demo = true;
        state.reading.fans.push(vk_core::monitor::FanReading {
            id: "mock-0".into(),
            rpm: Some(0),
            ..Default::default()
        });
        assert_eq!(
            report(&state),
            Some(("样例风扇读数 · 1/1 个组件可用".into(), true))
        );
        state.sample_stale = true;
        assert_eq!(report(&state), Some(("风扇采样已过期".into(), false)));
    }

    #[test]
    fn grid_snap_toggle_is_reversible_and_sends_no_device_command() {
        for width in [415., 700.] {
            let ctx = egui::Context::default();
            let paint = Paint::from(true, 0);
            paint.apply(&ctx, true);
            let (tx, rx) = mpsc::sync_channel(2);
            let (_, read) = mpsc::sync_channel(1);
            let mut app = App::new(tx, read, Default::default(), PathBuf::new(), None);
            let mut state = super::super::tests::state("mock-grid", 1);
            state.mock = true;
            app.apply_status(state);
            let frame = |app: &mut App, events| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 90.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |u| app.output_bar(u, paint));
                    },
                )
            };
            let before = Visual::of(&app.draft);
            let out = frame(&mut app, vec![]);
            let snap = find_painted_label(&out, "网格吸附").center();
            assert!(!app.draft.display.grid_snap);
            let _ = frame(&mut app, click(snap));
            assert!(app.draft.display.grid_snap);
            app.history
                .record(before, &app.draft, false, Instant::now());
            assert!(app.history.step(&mut app.draft, false));
            assert!(!app.draft.display.grid_snap);
            assert!(app.history.step(&mut app.draft, true));
            assert!(app.draft.display.grid_snap);
            let out = frame(&mut app, vec![]);
            let _ = frame(
                &mut app,
                click(find_painted_label(&out, "网格吸附").center()),
            );
            assert!(!app.draft.display.grid_snap);
            assert!(
                rx.try_recv().is_err(),
                "the local grid control must not submit device commands"
            );
        }
    }

    #[test]
    fn workspace_toolbar_keeps_title_and_blocked_action_in_the_clip() {
        fn text_rects(
            shape: &egui::Shape,
            clip: egui::Rect,
            out: &mut Vec<(String, egui::Rect, egui::Rect)>,
        ) {
            match shape {
                egui::Shape::Text(shape) => out.push((
                    shape.galley.text().to_owned(),
                    egui::Rect::from_min_size(shape.pos, shape.galley.size()),
                    clip,
                )),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        text_rects(shape, clip, out);
                    }
                }
                _ => {}
            }
        }
        for width in [467., 700., 1220.] {
            for blocked in [false, true] {
                let ctx = egui::Context::default();
                let mut defs = FontDefinitions::default();
                if let Some(font) = fonts().into_iter().find_map(|p| std::fs::read(p).ok()) {
                    defs.font_data
                        .insert("test-system-cjk".into(), FontData::from_owned(font).into());
                    defs.families
                        .entry(FontFamily::Proportional)
                        .or_default()
                        .push("test-system-cjk".into());
                }
                ctx.set_fonts(defs);
                let paint = Paint::from(false, 0);
                paint.apply(&ctx, false);
                let (tx, _) = mpsc::sync_channel(1);
                let (_, rx) = mpsc::sync_channel(1);
                let mut app = App::new(tx, rx, Arc::default(), PathBuf::new(), None);
                app.online = true;
                if blocked {
                    let mut state = super::super::tests::state("blocked", 1);
                    state.doctor.levels.usb = CheckLevel::Blocked;
                    app.state = Some(state);
                }
                let show = |app: &mut App, events| {
                    ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, 130.),
                            )),
                            events,
                            ..Default::default()
                        },
                        |ctx| {
                            // Offset exercised by the real workspace (main title and compact navigation).
                            egui::TopBottomPanel::top("test-outer-title")
                                .exact_height(49.)
                                .show(ctx, |_| {});
                            egui::TopBottomPanel::top("test-workspace-toolbar")
                                .exact_height(62.)
                                .frame(paint.panel(paint.inspector, 11))
                                .show(ctx, |u| app.workspace_header(u, paint));
                        },
                    )
                };
                let mut drawn = Vec::new();
                for shape in show(&mut app, vec![]).shapes {
                    text_rects(&shape.shape, shape.clip_rect, &mut drawn);
                }
                let rect = |label| {
                    let (_, rect, clip) =
                        drawn.iter().find(|(text, ..)| text == label).expect(label);
                    assert!(
                        clip.expand(0.5).contains_rect(*rect),
                        "{width}px: {label} clips; {drawn:?}"
                    );
                    *rect
                };
                let title = rect("画布");
                let subtitle = rect(if blocked {
                    "自检发现阻塞项。"
                } else {
                    View::Canvas.subtitle()
                });
                let mut last = title.union(subtitle);
                if blocked {
                    let action = rect("查看自检");
                    assert!(
                        last.right() < action.left(),
                        "{width}px: blocked overlaps; {drawn:?}"
                    );
                    last = action;
                    let pos = action.center();
                    let mut events = vec![egui::Event::PointerMoved(pos)];
                    for pressed in [true, false] {
                        events.push(egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        });
                    }
                    let _ = show(&mut app, events);
                    assert_eq!(app.view, View::Device);
                }
                for label in ["撤销", "重做", "保存"] {
                    let next = rect(label);
                    assert!(
                        last.right() < next.left(),
                        "{width}px: {label} overlaps; {drawn:?}"
                    );
                    last = next;
                }
            }
        }
    }

    #[test]
    fn frame_rates_distinguish_startup_from_measured_zero() {
        let mut state = super::super::tests::state("startup", 1);
        assert_eq!(frame_rates(&state), "等待帧率统计");

        state.effective_fps = 2.;
        assert_eq!(frame_rates(&state), "新帧 -- FPS / 模拟输出 2.0 FPS");

        state.mock = false;
        state.new_frame_fps = Some(0.);
        state.effective_fps = 0.;
        assert_eq!(frame_rates(&state), "新帧 0.0 FPS / USB 发送 0.0 FPS");
    }

    #[test]
    fn daemon_cpu_only_shows_valid_samples() {
        assert_eq!(daemon_cpu_label(Some(0.314)), "后台 CPU 0.31%");
        assert_eq!(daemon_cpu_label(None), "后台 CPU --");
        assert_eq!(daemon_cpu_label(Some(f32::NAN)), "后台 CPU --");
    }
}
