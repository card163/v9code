//! The tab strip and the unsaved-changes prompt.

use super::*;

impl CodeView {
    /// The strip above the center: the conversation first, then one tab per open file.
    pub fn tab_strip(&mut self, ui: &mut egui::Ui, p: &Palette, chat_title: &str) {
        let mut switch = None;
        let mut close = None;
        let mut chat = false;
        let font = egui::TextStyle::Body.resolve(ui.style());
        // one-line label, cut with an ellipsis past `max` points
        let label = |ui: &egui::Ui, text: String, color: Color32, max: f32| {
            let mut job = egui::text::LayoutJob::simple_singleline(text, font.clone(), color);
            job.wrap = egui::text::TextWrapping { max_width: max, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
            ui.painter().layout_job(job)
        };
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            // the conversation is the first tab and stays
            {
                let on = !self.file_front;
                let galley = label(ui, chat_title.to_string(), if on { p.text } else { p.weak }, 210.0);
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 44.0, crate::theme::TOP_TAB_HEIGHT), egui::Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(chat_title);
                if on {
                    ui.painter().rect(rect, 8.0, p.card, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, 8.0, p.bubble);
                }
                icons::paint(ui.painter(), Icon::Chat, egui::Rect::from_center_size(egui::pos2(rect.left() + 17.0, rect.center().y), egui::vec2(14.0, 14.0)), if on { p.accent } else { p.weak });
                ui.painter().galley(egui::pos2(rect.left() + 32.0, rect.center().y - galley.size().y / 2.0), galley, p.text);
                chat = resp.clicked();
            }
            egui::ScrollArea::horizontal().id_salt("code_tabs").auto_shrink([true, true]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (i, t) in self.tabs.iter().enumerate() {
                        let on = self.file_front && i == self.active;
                        let title = if t.dirty() { format!("● {}", t.name()) } else { t.name() };
                        let galley = label(ui, title, if on { p.text } else { p.weak }, 170.0);
                        let (rect, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 66.0, crate::theme::TOP_TAB_HEIGHT), egui::Sense::click());
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(t.path.display().to_string());
                        crate::ui::file_menu::attach(&resp, &t.path);
                        if on {
                            ui.painter().rect(rect, 8.0, p.card, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
                        } else if resp.hovered() {
                            ui.painter().rect_filled(rect, 8.0, p.bubble);
                        }
                        paint_file_icon(ui.painter(), &t.name(), egui::pos2(rect.left() + 17.0, rect.center().y), p);
                        // Center the visible filename glyphs, excluding the font's extra line spacing.
                        let text_center = if galley.mesh_bounds.is_positive() {
                            galley.mesh_bounds.center().y
                        } else {
                            galley.rect.center().y
                        };
                        ui.painter().galley(egui::pos2(rect.left() + 32.0, rect.center().y - text_center), galley, p.text);
                        let x = egui::Rect::from_center_size(egui::pos2(rect.right() - 16.0, rect.center().y), egui::vec2(18.0, 18.0));
                        let xr = ui.interact(x, resp.id.with("x"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                        if xr.hovered() {
                            ui.painter().rect_filled(x, 5.0, p.line);
                        }
                        if on || resp.hovered() || xr.hovered() {
                            icons::paint(ui.painter(), Icon::Close, egui::Rect::from_center_size(x.center(), egui::vec2(11.0, 11.0)), p.weak);
                        }
                        if xr.clicked() {
                            close = Some(i);
                        } else if resp.clicked() {
                            switch = Some(i);
                        }
                    }
                });
            });
        });
        if chat {
            self.file_front = false;
        }
        if let Some(i) = switch {
            self.active = i;
            self.file_front = true;
        }
        if let Some(i) = close {
            if self.tabs[i].dirty() {
                self.closing = Some(i);
            } else {
                self.close(i);
            }
        }
    }

    pub fn has_prompt(&self) -> bool {
        self.closing.is_some_and(|i| i < self.tabs.len()) || self.notice.is_some()
    }

    /// The unsaved-changes question of a tab being closed, and the last error.
    pub fn close_prompt(&mut self, ui: &mut egui::Ui, p: &Palette) {
        // unsaved changes of a tab being closed
        if let Some(i) = self.closing.filter(|i| *i < self.tabs.len()) {
            let name = self.tabs[i].name();
            let mut action = None;
            egui::Frame::new().fill(p.warn_fill).stroke(egui::Stroke::new(1.0, p.warn_line)).corner_radius(10).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(trf("Save changes to {} before closing?", &[&name]));
                    if ui.button(tr("Save")).clicked() {
                        action = Some(0);
                    }
                    if ui.button(tr("Discard")).clicked() {
                        action = Some(1);
                    }
                    if ui.button(tr("Cancel")).clicked() {
                        action = Some(2);
                    }
                });
            });
            match action {
                Some(0) => {
                    self.active = i;
                    self.save_active();
                    if !self.tabs[i].dirty() {
                        self.close(i);
                    }
                }
                Some(1) => self.close(i),
                Some(2) => self.closing = None,
                _ => {}
            }
        }
        if let Some(n) = &self.notice {
            ui.label(RichText::new(n).color(p.bad));
        }
    }
}
