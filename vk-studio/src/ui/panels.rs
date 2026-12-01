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
        ui.label(eyebrow("工作区", paint));
        for view in View::ALL {
            if ui
                .add_sized(
                    [ui.available_width(), 34.],
                    active(view.title(), self.view == view, paint),
                )
                .clicked()
            {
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
                        let label =
                            format!("{:02}  {} · {}栏", i + 1, card.metric.label(), card.span);
                        let row = ui.add_sized(
                            [ui.available_width(), 28.],
                            active(label, self.active == i, paint)
                                .sense(egui::Sense::click_and_drag()),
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
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(w, 0.),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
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
                            ui.label(s.working_set.map_or("工作集 --".into(), |n| {
                                format!("工作集  {:.1} MiB", n as f64 / 1_048_576.0)
                            }));
                        }
                    })
                },
            );
        });
    }
    pub(super) fn workspace_header(&mut self, ui: &mut egui::Ui, paint: Paint) {
        ui.horizontal(|u| {
            u.vertical(|u| {
                u.heading(self.view.title());
                u.label(eyebrow(self.view.subtitle(), paint));
            });
            if self.view == View::Canvas {
                u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                    if u.add_enabled(self.online, egui::Button::new("保存"))
                        .clicked()
                    {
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
                });
            }
        });
        ui.add_space(5.);
        if self.connection(paint).1 == paint.error && self.view != View::Device {
            paint.group(8).show(ui, |u| {
                u.horizontal_wrapped(|u| {
                    dot(u, paint.error);
                    u.label("自检发现阻塞项。");
                    if u.button("查看自检").clicked() {
                        self.view = View::Device;
                    }
                })
            });
        }
    }
    pub(super) fn canvas(&mut self, ui: &mut egui::Ui, paint: Paint) {
        paint.group(13).show(ui, |ui| {
            ui.horizontal_wrapped(|u| {
                u.vertical(|u| {
                    u.label(eyebrow("当前布局", paint));
                    u.label(
                        RichText::new(self.selected_theme.as_deref().unwrap_or("当前工作布局"))
                            .strong(),
                    );
                });
                u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                    u.toggle_value(&mut self.clean, "纯净预览")
                        .on_hover_text("隐藏辅助线与编辑面板，不改变输出");
                    egui::ComboBox::from_id_salt("canvas_zoom")
                        .selected_text(self.zoom.label())
                        .width(98.)
                        .show_ui(u, |u| {
                            for zoom in Zoom::ALL {
                                u.selectable_value(&mut self.zoom, zoom, zoom.label());
                            }
                        });
                });
            });
            ui.label(eyebrow("VK03M · 6.2 英寸副屏 · 960 × 360", paint));
            egui::ScrollArea::horizontal()
                .id_salt("canvas_pan")
                .auto_shrink([false, true])
                .scroll_source(egui::scroll_area::ScrollSource {
                    drag: false,
                    ..Default::default()
                })
                .show(ui, |ui| self.preview(ui));
            if !self.online {
                ui.label(eyebrow(
                    "连接后台后显示共享内存画面；可从窗口右上角启动模拟模式。",
                    paint,
                ));
            }
        });
        if self.online && !self.clean {
            ui.add_space(10.);
            paint.group(11).show(ui, |ui| {
                ui.horizontal(|u| {
                    u.label(eyebrow("添加组件", paint));
                    u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                        u.label(eyebrow(
                            &format!("{} / 4 行", layout(&self.draft.cards).1),
                            paint,
                        ));
                    });
                });
                ui.horizontal_wrapped(|u| {
                    for metric in Metric::ALL {
                        let mut next = self.draft.cards.clone();
                        next.push(Card::metric(metric));
                        let can_add = next.len() <= 9 && layout(&next).1 <= 4;
                        if u.add_enabled(
                            can_add,
                            egui::Button::new(format!("+ {}", metric.label())),
                        )
                        .on_disabled_hover_text("布局最多九张组件、四行")
                        .clicked()
                        {
                            self.active = self.draft.cards.len();
                            self.draft.cards = next;
                            self.inspector = Inspector::Card;
                        }
                    }
                });
                if !self.draft.cards.iter().any(|c| c.metric == Metric::Music) {
                    ui.horizontal(|u| {
                        dot(u, paint.success);
                        u.label(eyebrow("未使用音乐组件 · 媒体采集关闭", paint));
                    });
                }
            });
        }
    }
    pub(super) fn inspector_ui(&mut self, ui: &mut egui::Ui, paint: Paint) {
        ui.horizontal_wrapped(|u| {
            u.label(eyebrow("属性检查器", paint));
            u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                u.label(eyebrow("960×360", paint));
            });
        });
        ui.horizontal(|u| {
            for (item, label) in [(Inspector::Card, "组件"), (Inspector::Background, "背景")] {
                if u.add(active(label, item == self.inspector, paint))
                    .clicked()
                {
                    self.inspector = item;
                }
            }
        });
        ui.separator();
        if !self.online {
            ui.label("等待后台连接");
            return;
        }
        paint.group(10).show(ui, |ui| match self.inspector {
            Inspector::Card => self.card_settings(ui),
            Inspector::Background => self.visual(ui),
        });
    }
    pub(super) fn themes(&mut self, ui: &mut egui::Ui, paint: Paint) {
        if !self.online {
            ui.label("连接后台后即可查看或保存此配置的视觉预设。");
            return;
        }
        paint.group(13).show(ui, |u| {
            u.label(eyebrow("从预设开始", paint));
            u.horizontal_wrapped(|u| {
                u.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text("搜索主题…")
                        .desired_width(155.),
                );
                u.separator();
                u.add(
                    egui::TextEdit::singleline(&mut self.name)
                        .hint_text("新主题名称")
                        .desired_width(150.),
                );
                let name = self.name.trim();
                let valid = !name.is_empty()
                    && name.len() <= 80
                    && !name.chars().any(char::is_control)
                    && !self.draft.presets.iter().any(|p| p.name == name)
                    && self.draft.presets.len() < 12;
                if u.add_enabled(valid, egui::Button::new("将当前画布存为主题"))
                    .on_disabled_hover_text("名称不可重复，最多 12 个主题")
                    .clicked()
                {
                    self.draft
                        .presets
                        .push(Preset::capture(name.to_owned(), &self.draft));
                    self.selected_theme = Some(name.to_owned());
                    self.name.clear();
                    self.search.clear();
                }
            });
        });
        ui.add_space(10.);
        let query = self.search.trim().to_lowercase();
        let results: Vec<_> = self
            .draft
            .presets
            .iter()
            .enumerate()
            .filter(|(_, p)| p.name.to_lowercase().contains(&query))
            .map(|(i, p)| (i, p.clone()))
            .collect();
        if results.is_empty() {
            ui.label(eyebrow("没有匹配的主题。", paint));
        }
        let wall_width = ui.available_width();
        let cols = if wall_width >= 700. {
            3
        } else if wall_width >= 470. {
            2
        } else {
            1
        };
        let spacing = ui.spacing().item_spacing.x;
        let outer = ((wall_width - spacing * (cols as f32 - 1.)) / cols as f32).floor();
        let width = (outer - 22.).max(1.);
        let mut remove = None;
        for row in results.chunks(cols) {
            ui.horizontal_top(|u| {
                for (idx, p) in row {
                    u.allocate_ui_with_layout(
                        egui::vec2(outer, 0.),
                        egui::Layout::top_down(egui::Align::Min),
                        |u| {
                            paint.group(10).show(u, |u| {
                                u.set_width(width);
                                let (r, _) = u.allocate_exact_size(
                                    egui::vec2(width, 65.),
                                    egui::Sense::hover(),
                                );
                                u.painter()
                                    .rect_filled(r, 8., Color32::from_rgb(18, 24, 37));
                                let c = Config {
                                    cards: p.cards.clone(),
                                    ..Config::default()
                                };
                                let sz = r.size() / egui::vec2(WIDTH as f32, HEIGHT as f32);
                                for (tile, card) in tiles(&c).into_iter().zip(&c.cards) {
                                    let tile = if p.visual.as_ref().is_some_and(|v| v.flip) {
                                        tile.flipped()
                                    } else {
                                        tile
                                    };
                                    let q = egui::Rect::from_min_size(
                                        r.min + egui::vec2(tile.x as f32, tile.y as f32) * sz,
                                        egui::vec2(tile.w as f32, tile.h as f32) * sz,
                                    );
                                    let [r, g, b, a] = card.border.unwrap_or(card.accent);
                                    u.painter().rect_filled(
                                        q,
                                        4.,
                                        Color32::from_rgba_unmultiplied(r, g, b, a / 3),
                                    );
                                    u.painter().rect_stroke(
                                        q,
                                        4.,
                                        egui::Stroke::new(1.0_f32, Color32::from_rgb(r, g, b)),
                                        egui::StrokeKind::Inside,
                                    );
                                }
                                u.add(egui::Label::new(RichText::new(&p.name).strong()).truncate())
                                    .on_hover_text(&p.name);
                                u.label(eyebrow(
                                    if p.visual.is_some() {
                                        "视觉预设 · 布局示意"
                                    } else {
                                        "仅布局 · 保留背景"
                                    },
                                    paint,
                                ));
                                u.horizontal_wrapped(|u| {
                                    if u.button("应用").clicked() {
                                        p.apply(&mut self.draft);
                                        self.active = 0;
                                        self.selected_theme = Some(p.name.clone());
                                        self.view = View::Canvas;
                                    }
                                    u.menu_button("更多", |u| {
                                        if u.button("删除此预设").clicked() {
                                            remove = Some(*idx);
                                            u.close();
                                        }
                                    });
                                });
                            })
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
    pub(super) fn device_overview(&self, ui: &mut egui::Ui, paint: Paint) {
        paint.group(14).show(ui, |u| {
            u.label(eyebrow("设备  /  01", paint));
            u.heading("VK03M");
            u.label("MS9132 · 960 × 360 · USB HID / Bulk");
            let (label, color) = self.connection(paint);
            u.horizontal(|u| {
                dot(u, color);
                u.label(label);
            });
            u.label(eyebrow("自检只读；安全重连不会调用 USB Reset。", paint));
        });
        ui.add_space(10.);
    }
    pub(super) fn output_bar(&mut self, ui: &mut egui::Ui, paint: Paint) {
        if let Some(e) = self.error.as_deref().or_else(|| {
            self.state
                .as_ref()
                .filter(|_| self.online)
                .and_then(|s| s.diagnostic.as_deref())
        }) {
            ui.colored_label(paint.error, e);
        }
        ui.horizontal_wrapped(|u| {
            let (label, color) = self.connection(paint);
            dot(u, color);
            u.label(RichText::new(label).strong());
            if let Some(s) = self.state.as_ref().filter(|_| self.online) {
                let paused = s.paused;
                let text = format!("共享内存 · {:.1} FPS", s.effective_fps);
                u.label(eyebrow(&s.device, paint));
                let saved = s.persisted && self.pending_since.is_none() && !self.inflight;
                u.label(eyebrow(&text, paint));
                u.label(eyebrow(if saved { "已保存" } else { "待保存" }, paint));
                u.with_layout(egui::Layout::right_to_left(egui::Align::Center), |u| {
                    if u.button("清黑屏").clicked() {
                        self.send(Request::Black);
                    }
                    u.toggle_value(&mut self.draft.display.flip, "180° 翻转");
                    if u.button(if paused {
                        "恢复推流"
                    } else {
                        "暂停推流"
                    })
                    .clicked()
                    {
                        self.send(if paused {
                            Request::Resume
                        } else {
                            Request::Pause
                        });
                    }
                });
            } else {
                u.label(eyebrow("不会向 USB 写入", paint));
            }
        });
    }
}
