use super::*;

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
            Some(s) if s.paused => ("推流已暂停", paint.warning),
            Some(s) if s.mock => ("模拟模式", paint.success),
            Some(_) => ("USB 模式", paint.success),
        }
    }
    pub(super) fn sidebar(&mut self, ui: &mut egui::Ui, paint: Paint) {
        ui.add_space(4.);
        ui.label(eyebrow("工作区", paint));
        let width = ui.available_width();
        ui.spacing_mut().item_spacing.y = 4.;
        for view in View::ALL {
            if workspace::nav(ui, view, self.view == view, width, paint).clicked() {
                self.view = view;
            }
        }
        ui.add_space(10.);
        ui.separator();
        if self.view == View::Canvas && self.online {
            ui.horizontal(|u| {
                u.label(eyebrow("组件图层", paint));
                u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                    u.small(format!("{}/9", self.draft.cards.len()));
                });
            });
            let mut moved = None;
            egui::ScrollArea::vertical()
                .id_salt("layers_scroll")
                .max_height((ui.available_height() - 135.).max(50.))
                .show(ui, |ui| {
                    for (i, card) in self.draft.cards.iter().enumerate() {
                        let label = format!("{} · {} 栏", card.metric.label(), card.span);
                        let (area, row) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), 36.),
                            egui::Sense::click_and_drag(),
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
                            painter.rect_filled(
                                area,
                                8,
                                if self.active == i {
                                    paint.tint(paint.card)
                                } else {
                                    paint.control
                                },
                            );
                        }
                        if self.active == i {
                            painter.rect_stroke(
                                area,
                                8,
                                egui::Stroke::new(1.0_f32, paint.line),
                                egui::StrokeKind::Inside,
                            );
                            workspace::selection_mark(&painter, area, paint);
                        }
                        workspace::focus_ring(ui, &row, paint, 8);
                        let [r, g, b, _] = card.border.unwrap_or(card.accent);
                        painter.rect_filled(
                            egui::Rect::from_center_size(
                                egui::pos2(area.left() + 17., area.center().y),
                                egui::vec2(8., 8.),
                            ),
                            2.,
                            Color32::from_rgb(r, g, b),
                        );
                        painter.text(
                            egui::pos2(area.left() + 29., area.center().y),
                            egui::Align2::LEFT_CENTER,
                            card.metric.label(),
                            egui::FontId::proportional(14.),
                            paint.ink,
                        );
                        painter.text(
                            egui::pos2(area.right() - 9., area.center().y),
                            egui::Align2::RIGHT_CENTER,
                            format!("{} 栏", card.span),
                            egui::FontId::monospace(12.),
                            paint.muted,
                        );
                        if row.drag_started_by(egui::PointerButton::Primary) {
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
                        if let Some(payload) = row.dnd_release_payload::<CardDrag>() {
                            moved = Some((payload, i));
                        }
                    }
                });
            if let Some((payload, to)) = moved
                && move_card(&mut self.draft.cards, &payload, to)
            {
                self.active = to;
                self.inspector = Inspector::Card;
            }
            ui.label(eyebrow("点选图层 · 拖动调整顺序", paint));
        }
        let w = ui.available_width();
        let footer_height = if self.online { 116. } else { 88. };
        ui.add_space((ui.available_height() - footer_height).max(0.));
        paint.group(10).show(ui, |ui| {
            ui.set_width((w - 22.).max(1.));
            if ui.button("VK03M  /  MS9132").clicked() {
                self.view = View::Device;
            }
            let (label, color) = self.connection(paint);
            ui.horizontal(|u| {
                dot(u, color);
                u.label(RichText::new(label).size(12.));
            });
            if let Some(s) = self.state.as_ref().filter(|_| self.online) {
                ui.label(eyebrow(&daemon_cpu_label(s.cpu), paint));
                ui.label(s.working_set.map_or("工作集 --".into(), |n| {
                    format!("工作集  {:.1} MiB", n as f64 / 1_048_576.0)
                }));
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
                        .fill(paint.tint(paint.card))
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
        ui.horizontal(|u| {
            u.label(eyebrow("当前布局", paint));
            let current = self.draft.presets.iter().find(|p| {
                p.cards == self.draft.cards
                    && p.visual.as_ref().is_none_or(|v| {
                        v.background == self.draft.background && v.flip == self.draft.display.flip
                    })
            });
            let ref_preset = Preset::midnight_aurora();
            let reference = ref_preset.cards == self.draft.cards
                && ref_preset.visual.as_ref().is_some_and(|v| {
                    v.background == self.draft.background && v.flip == self.draft.display.flip
                });
            let name = if reference {
                ref_preset.name.as_str()
            } else {
                current.map_or("当前工作布局", |p| p.name.as_str())
            };
            u.add(egui::Label::new(RichText::new(name).strong()).truncate());
            u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                u.toggle_value(&mut self.clean, "纯净预览")
                    .on_hover_text("隐藏辅助线与编辑面板，不改变输出");
                egui::ComboBox::from_id_salt("canvas_zoom")
                    .selected_text(self.zoom.label())
                    .width(94.)
                    .show_ui(u, |u| {
                        for zoom in Zoom::ALL {
                            u.selectable_value(&mut self.zoom, zoom, zoom.label());
                        }
                    });
            });
        });
    }
    pub(super) fn canvas_dock(&mut self, ui: &mut egui::Ui, paint: Paint) {
        ui.horizontal(|u| {
            u.label(RichText::new("添加组件").strong());
            u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                u.label(eyebrow(
                    &format!(
                        "{} / 4 行 · {} / 9 个组件",
                        layout(&self.draft.cards).1,
                        self.draft.cards.len()
                    ),
                    paint,
                ));
            });
        });
        let cols = if ui.available_width() < 430. { 3 } else { 4 };
        let w =
            (ui.available_width() - ui.spacing().item_spacing.x * (cols - 1) as f32) / cols as f32;
        for row in Metric::ALL.chunks(cols) {
            ui.horizontal(|u| {
                for &metric in row {
                    let existing = self.draft.cards.iter().position(|c| c.metric == metric);
                    let mut next = self.draft.cards.clone();
                    next.push(Card::metric(metric));
                    let can_add = self.online
                        && (existing.is_some() || (next.len() <= 9 && layout(&next).1 <= 4));
                    let name = match metric {
                        Metric::Cpu => "CPU",
                        Metric::Gpu => "GPU",
                        Metric::Memory => "内存",
                        Metric::Network => "网络",
                        Metric::Music => "音乐",
                        Metric::Clock => "时钟",
                    };
                    let response = u
                        .add_enabled_ui(can_add, |u| {
                            u.add_sized(
                                [w.max(1.), 42.],
                                egui::Button::new(name)
                                    .fill(if existing.is_some() {
                                        paint.tint(paint.card)
                                    } else {
                                        paint.card
                                    })
                                    .stroke(egui::Stroke::new(
                                        1.0_f32,
                                        if existing.is_some() {
                                            paint.blue
                                        } else {
                                            paint.line
                                        },
                                    )),
                            )
                        })
                        .inner;
                    if response
                        .on_hover_text(if existing.is_some() {
                            "选择画布中的组件；仍可从属性区添加同类卡片"
                        } else {
                            "添加组件到画布"
                        })
                        .clicked()
                    {
                        self.inspector = Inspector::Card;
                        if let Some(idx) = existing {
                            self.active = idx;
                        } else {
                            self.active = self.draft.cards.len();
                            self.draft.cards = next;
                        }
                    }
                }
            });
        }
        if self.online && !self.draft.cards.iter().any(|c| c.metric == Metric::Music) {
            ui.horizontal(|u| {
                dot(u, paint.success);
                u.label(eyebrow("未使用音乐组件 · GSMTC 休眠", paint));
            });
        }
    }
    pub(super) fn themes(&mut self, ui: &mut egui::Ui, paint: Paint) {
        if !self.online {
            ui.label("连接后台后即可查看或保存此配置的视觉预设。");
            return;
        }
        ui.horizontal_wrapped(|u| {
            u.label(eyebrow(
                "从预设开始，或保存你的专属布局。缩略图为示例数据。",
                paint,
            ));
            u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                u.menu_button("将当前画布存为新预设", |u| {
                    u.add(
                        egui::TextEdit::singleline(&mut self.name)
                            .hint_text("输入主题名称")
                            .desired_width(168.),
                    );
                    let name = self.name.trim();
                    let valid = !name.is_empty()
                        && name.len() <= 80
                        && !name.chars().any(char::is_control)
                        && !Preset::reference_themes().iter().any(|p| p.name == name)
                        && !self.draft.presets.iter().any(|p| p.name == name)
                        && self.draft.presets.len() < 12;
                    if u.add_enabled(valid, egui::Button::new("保存主题"))
                        .clicked()
                    {
                        self.draft
                            .presets
                            .push(Preset::capture(name.to_owned(), &self.draft));
                        self.selected_theme = Some(name.to_owned());
                        self.name.clear();
                        self.search.clear();
                        self.theme_filter = 0;
                        u.close();
                    }
                });
            });
        });
        ui.menu_button("主题文件…", |u| {
            u.label("导入／导出 VK Display JSON");
            u.add(
                egui::TextEdit::singleline(&mut self.theme_path)
                    .hint_text("本地 .json 路径")
                    .desired_width(258.),
            );
            u.small("只分享布局和视觉；不打包壁纸，不覆盖已有文件。");
            u.horizontal(|u| {
                if u.button("导入").clicked() {
                    let result =
                        vk_core::theme_file::import(std::path::Path::new(self.theme_path.trim()))
                            .and_then(|preset| {
                                if self.draft.presets.len() >= 12
                                    || self
                                        .draft
                                        .presets
                                        .iter()
                                        .chain(Preset::reference_themes().iter())
                                        .any(|p| p.name == preset.name)
                                {
                                    return Err(std::io::Error::other("名称已存在或预设已满"));
                                }
                                let mut next = self.draft.clone();
                                next.presets.push(preset);
                                next.to_toml()?;
                                self.draft = next;
                                self.theme_filter = 0;
                                self.search.clear();
                                Ok("已导入主题；在主题库选择应用。")
                            });
                    self.theme_notice = Some(
                        result
                            .map(str::to_owned)
                            .unwrap_or_else(|e| format!("导入失败：{e}")),
                    );
                    u.close();
                }
                if u.button("导出当前主题").clicked() {
                    let name = self
                        .selected_theme
                        .clone()
                        .unwrap_or_else(|| "分享主题".to_owned());
                    let p = Preset::capture(name, &self.draft);
                    self.theme_notice = Some(
                        vk_core::theme_file::export(
                            std::path::Path::new(self.theme_path.trim()),
                            p,
                        )
                        .map(|_| "主题已导出。".into())
                        .unwrap_or_else(|e| format!("导出失败：{e}")),
                    );
                    u.close();
                }
            });
        });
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
                            let current = p.cards == self.draft.cards
                                && p.visual.as_ref().is_none_or(|v| {
                                    v.background == self.draft.background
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
                                    let (r, _) = u.allocate_exact_size(
                                        egui::vec2(w, w * 360. / 960.),
                                        egui::Sense::hover(),
                                    );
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
                                        if u.add_enabled(
                                            !current,
                                            egui::Button::new(if current {
                                                "当前正在使用"
                                            } else {
                                                "应用主题"
                                            }),
                                        )
                                        .clicked()
                                        {
                                            p.apply(&mut self.draft);
                                            self.active = 0;
                                            self.selected_theme = Some(p.name.clone());
                                            self.view = View::Canvas;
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
    }
    fn refresh_theme_previews(&mut self, ctx: &egui::Context, presets: &[(Option<usize>, Preset)]) {
        let mut renderer = vk_core::monitor::Renderer::new();
        let reading = vk_core::monitor::Reading {
            cpu_name: "示例处理器".into(),
            cpu_pct: Some(42),
            cpu_temp: Some(53),
            cpu_watts: Some(47),
            gpu_name: "示例显卡".into(),
            gpu_pct: Some(64),
            gpu_temp: Some(61),
            gpu_watts: Some(137),
            ram_used: Some(18 << 30),
            ram_total: Some(32 << 30),
            vram_used: Some(4 << 30),
            vram_total: Some(12 << 30),
            up: Some(219_000),
            down: Some(8_598_000),
            clock: Some((12, 34, 56)),
            music: Some(vk_core::monitor::Music {
                title: "霓虹轨道".into(),
                artist: "示例曲目".into(),
                playing: true,
                cover: Vec::new(),
            }),
            ..Default::default()
        };
        self.thumbs = presets
            .iter()
            .map(|(_, p)| {
                let mut cfg = Config::default();
                p.apply(&mut cfg);
                // A thumbnail is a synthetic sample, never opens a user's local wallpaper.
                cfg.background.path.clear();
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
    pub(super) fn device_overview(&self, ui: &mut egui::Ui, paint: Paint) {
        paint.group(16).show(ui, |u| {
            u.horizontal(|u| {
                u.vertical(|u| {
                    u.label(eyebrow("DEVICE / 01", paint));
                    u.label(RichText::new("VK03M").size(20.).strong());
                    u.label(eyebrow("MS9132 · 960 × 360 · USB HID / Bulk", paint));
                    if let Some(state) = self.state.as_ref().filter(|_| self.online) {
                        u.label(eyebrow(&frame_rates(state), paint));
                    }
                });
                u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                    let (label, color) = self.connection(paint);
                    u.label(label);
                    dot(u, color);
                });
            });
        });
        ui.add_space(14.);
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
        ui.horizontal(|u| {
            let (label, color) = self.connection(paint);
            dot(u, color);
            let paused = self.state.as_ref().is_some_and(|s| s.paused || s.black);
            let mock = self.state.as_ref().is_some_and(|s| s.mock);
            u.label(
                RichText::new(if self.online && mock && !paused && color != paint.error {
                    "模拟推流"
                } else {
                    label
                })
                .size(11.)
                .strong(),
            );
            if u.available_width() > 440.
                && let Some(state) = self.state.as_ref().filter(|_| self.online)
            {
                u.label(eyebrow(&frame_rates(state), paint));
            }
            u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                u.add_enabled_ui(self.online, |u| {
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
            });
        });
    }
}

fn daemon_cpu_label(cpu: Option<f32>) -> String {
    cpu.filter(|n| n.is_finite() && *n >= 0.)
        .map_or_else(|| "后台 CPU --".into(), |n| format!("后台 CPU {n:.2}%"))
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
