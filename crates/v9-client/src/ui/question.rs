//! Pending agent questions share the composer area but keep separate drafts.
use super::*;

fn choice_row(ui: &mut egui::Ui, number: usize, option: &str, selected: bool, p: &theme::Palette) -> bool {
    let (label, detail) = option.split_once('\n').or_else(|| option.split_once(" — ")).unwrap_or((option, ""));
    let mut row = egui::Frame::new()
        .fill(p.bubble)
        .inner_margin(Margin::symmetric(13, 11))
        .corner_radius(11)
        .begin(ui);
    let body = &mut row.content_ui;
    body.set_width(body.available_width());
    body.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 11.0;
        let (rect, _) = ui.allocate_exact_size(egui::vec2(24., 24.), egui::Sense::hover());
        ui.painter().rect(
            rect,
            8,
            if selected { p.accent } else { p.card },
            egui::Stroke::new(1., p.line),
            egui::StrokeKind::Inside,
        );
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            number,
            egui::FontId::monospace(14.),
            if selected { Color32::WHITE } else { p.text },
        );
        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.;
            ui.add(
                egui::Label::new(RichText::new(label.trim()).strong().size(14.).color(p.text).line_height(Some(22.)))
                    .wrap()
                    .selectable(false),
            );
            if !detail.trim().is_empty() {
                ui.add(
                    egui::Label::new(RichText::new(detail.trim()).size(13.).color(p.weak).line_height(Some(19.)))
                        .wrap()
                        .selectable(false),
                );
            }
        });
    });
    let response = row
        .allocate_space(ui)
        .interact(egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if selected {
        ui.painter()
            .rect_stroke(response.rect, 11, egui::Stroke::new(1.5, p.accent), egui::StrokeKind::Inside);
    } else if response.hovered() {
        row.frame.fill = p.line;
    }
    row.paint(ui);
    response.clicked()
}

impl App {
    /// An expanded question replaces the normal editor without modifying its draft.
    pub(super) fn question_card(&mut self, ui: &mut egui::Ui, id: &str, p: &theme::Palette, height: f32) -> bool {
        let Some(thread) = self.state.thread(id) else {
            return false;
        };
        let count = self.live_questions.get(id).map_or(0, |qs| qs.len());
        let page = ui_key(("question-page", id));
        let current = ui
            .ctx()
            .data(|d| d.get_temp::<usize>(page))
            .unwrap_or(0)
            .min(count.saturating_sub(1));
        let mut next = current;
        let (title, options, draft, selected) = if let Some(q) = self.live_questions.get_mut(id).and_then(|qs| qs.get_mut(current)) {
            (
                q.title.as_str(),
                q.options.iter().map(String::as_str).collect::<Vec<_>>(),
                &mut q.draft,
                &mut q.selected,
            )
        } else {
            let Some(StreamedQuestion {
                text,
                updated,
                draft,
                selected,
                ..
            }) = self.questions.get_mut(id)
            else {
                return false;
            };
            if thread.busy && updated.elapsed() < CHOICE_DELAY {
                ui.ctx().request_repaint_after(CHOICE_DELAY.saturating_sub(updated.elapsed()));
                return false;
            }
            let Some(prompt) = choice_prompt(text) else {
                return false;
            };
            (prompt.0, prompt.1, draft, selected)
        };
        let fold = ui_key(("question-fold", id, title));
        let mut folded = ui.ctx().data(|d| d.get_temp::<bool>(fold)).unwrap_or(false);
        let mut answer = None;
        let mut dismiss = false;
        let mut skip = false;
        let border = p.weak.linear_multiply(0.42);
        egui::Frame::new()
            .fill(p.card)
            .stroke(egui::Stroke::new(1., border))
            .corner_radius(15)
            .shadow(egui::Shadow {
                offset: [0, 1],
                blur: 4,
                spread: 0,
                color: Color32::from_black_alpha(28),
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 0.;
                let radius = if folded {
                    egui::CornerRadius::same(14)
                } else {
                    egui::CornerRadius {
                        nw: 14,
                        ne: 14,
                        sw: 0,
                        se: 0,
                    }
                };
                egui::Frame::new()
                    .fill(p.line.gamma_multiply(0.8))
                    .corner_radius(radius)
                    .inner_margin(Margin::symmetric(9, 7))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.;
                            let (r, _) = ui.allocate_exact_size(egui::vec2(25., 30.), egui::Sense::hover());
                            ui.painter().circle_stroke(r.center(), 7., egui::Stroke::new(1.2, p.text));
                            ui.painter().text(
                                r.center(),
                                egui::Align2::CENTER_CENTER,
                                "?",
                                egui::FontId::proportional(12.),
                                p.text,
                            );
                            let wide = ui.available_width() > 440.;
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                dismiss = icons::button(ui, Icon::Close, tr("Cancel"), false, p).clicked();
                                let (icon, tip) = if folded {
                                    (Icon::ChevronRight, "Expand question")
                                } else {
                                    (Icon::ChevronDown, "Collapse question")
                                };
                                if icons::button(ui, icon, tr(tip), false, p).clicked() {
                                    folded = !folded;
                                }
                                if count > 1 {
                                    if ui
                                        .add_enabled_ui(current + 1 < count, |ui| {
                                            icons::button(ui, Icon::ChevronRight, tr("Next question"), false, p)
                                        })
                                        .inner
                                        .clicked()
                                    {
                                        next += 1;
                                    }
                                    if ui
                                        .add_enabled_ui(current > 0, |ui| {
                                            icons::button(ui, Icon::ChevronLeft, tr("Previous question"), false, p)
                                        })
                                        .inner
                                        .clicked()
                                    {
                                        next -= 1;
                                    }
                                    if wide {
                                        ui.label(
                                            RichText::new(trf("Question {} of {}", &[&(current + 1).to_string(), &count.to_string()]))
                                                .size(13.)
                                                .color(p.weak),
                                        );
                                        ui.add_space(8.);
                                    } else if ui.available_width() > 105. {
                                        ui.label(RichText::new(format!("{}/{}", current + 1, count)).size(12.).color(p.weak));
                                    }
                                }
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    ui.add(egui::Label::new(RichText::new(title).strong().size(14.).color(p.text)).truncate())
                                        .on_hover_text(title);
                                });
                            });
                        });
                    });
                if folded {
                    return;
                }
                egui::Frame::new()
                    .inner_margin(Margin {
                        left: 15,
                        right: 15,
                        top: 10,
                        bottom: 14,
                    })
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 7.;
                        let input_id = ui_key(("question-answer", id, title));
                        let focused = ui.memory(|m| m.has_focus(input_id));
                        if focused {
                            multiline_shortcuts(ui);
                        }
                        let enter = focused && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
                        let input_height = (height * 0.1).clamp(24., 90.);
                        egui::ScrollArea::vertical()
                            .id_salt(("question", id, title))
                            .min_scrolled_height(44.)
                            .max_height((height - input_height - 205.).clamp(44., 440.))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                for (i, option) in options.iter().enumerate() {
                                    if choice_row(ui, i + 1, option, *selected == Some(i), p) {
                                        *selected = Some(i);
                                        ui.ctx().request_repaint();
                                    }
                                }
                            });
                        egui::Frame::new()
                            .fill(p.bubble)
                            .corner_radius(10)
                            .inner_margin(Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    let (r, _) = ui.allocate_exact_size(egui::vec2(24., 30.), egui::Sense::hover());
                                    icons::paint(ui.painter(), Icon::Edit, r, p.weak);
                                    let width = (ui.available_width() - 40.).max(24.);
                                    ui.allocate_ui(egui::vec2(width, 30.), |ui| {
                                        egui::ScrollArea::vertical()
                                            .id_salt(input_id)
                                            .max_height(input_height)
                                            .min_scrolled_height(22.)
                                            .show(ui, |ui| {
                                                if ui
                                                    .add(
                                                        egui::TextEdit::multiline(draft)
                                                            .id(input_id)
                                                            .desired_rows(1)
                                                            .frame(egui::Frame::NONE)
                                                            .desired_width(width)
                                                            .margin(Margin::symmetric(0, 5))
                                                            .hint_text(tr("Enter your answer")),
                                                    )
                                                    .changed()
                                                {
                                                    *selected = None;
                                                }
                                            });
                                    });
                                    if icons::button(ui, Icon::Attach, tr("Insert file path"), false, p).clicked() {
                                        if let Some(path) = rfd::FileDialog::new().pick_file() {
                                            if !draft.is_empty() {
                                                draft.push(' ');
                                            }
                                            draft.push_str(&path.to_string_lossy());
                                            *selected = None;
                                            ui.memory_mut(|m| m.request_focus(input_id));
                                        }
                                    }
                                });
                            });
                        ui.add_space(5.);
                        ui.horizontal(|ui| {
                            if current > 0 && dialog_button(ui, tr("Go back"), true).clicked() {
                                next = current - 1;
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let choice = selected.and_then(|i| options.get(i).copied());
                                let ready = choice.is_some() || !draft.trim().is_empty();
                                let label = if ready {
                                    "Submit answer"
                                } else if count > 0 {
                                    "Skip and submit"
                                } else {
                                    "Cancel"
                                };
                                let send = dialog_button(ui, tr(label), true).clicked();
                                if ready && (send || (enter && choice.is_none())) {
                                    answer = Some(choice.unwrap_or(draft.as_str()).to_owned());
                                }
                                skip = send && !ready;
                                if thread.busy && count == 0 {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(tr("Your choice will be sent after this turn."))
                                                .size(12.)
                                                .color(p.weak),
                                        )
                                        .wrap(),
                                    );
                                }
                            });
                        });
                    });
            });
        ui.add_space(4.);
        dismiss |= !folded && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        let done = dismiss || skip || answer.is_some();
        ui.ctx().data_mut(|d| {
            d.insert_temp(page, if done { 0 } else { next });
            d.insert_temp(fold, folded && !done);
        });
        if done {
            ui.ctx().request_repaint();
            if let Some(q) = self.live_questions.get_mut(id).and_then(|qs| qs.remove(current)) {
                if let Some(text) = answer.or_else(|| skip.then(String::new)) {
                    let _ = q.reply.send(text);
                }
            } else {
                self.questions.remove(id);
                if let Some(text) = answer {
                    self.queue.entry(id.to_owned()).or_default().insert(0, (text, Vec::new()));
                }
            }
        }
        !folded
    }
}
