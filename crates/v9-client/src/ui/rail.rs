//! The outline of a long conversation: a column of dots at the left of the messages, one for each message the user
//! sent, the one being read in blue. Hovering it lists those messages; a click goes to the message.

use super::*;

/// How many frames a jump keeps correcting itself: far messages are guessed at until they are laid out.
const JUMP_FRAMES: u8 = 8;

/// What a message of the user is called in the list: its first line of words (the pictures' marks and the files'
/// lines do not count), else what it carries.
pub(super) fn rail_label(text: &str) -> String {
    let plain = crate::runtime::attachments::display(text);
    let words = plain.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("[Image #"));
    match words {
        Some(w) => w.to_string(),
        None => tr("Attachment").to_string(),
    }
}

impl App {
    /// Where to scroll the conversation this frame to bring the asked-for message to the top, if one was asked for.
    /// The message's place is the one the last frame laid it at, so a jump takes some frames to settle.
    pub(super) fn jump_offset(&mut self, ctx: &egui::Context, id: &str) -> Option<f32> {
        let (thread, idx, left) = self.jump_to.clone()?;
        if thread != id {
            self.jump_to = None;
            return None;
        }
        ctx.request_repaint();
        let y = (self.chat_marks.0 == id).then(|| self.chat_marks.1.iter().find(|(i, _)| *i == idx).map(|(_, y)| *y)).flatten();
        let Some(y) = y else {
            self.jump_to = (left > 1).then_some((thread, idx, left - 1));
            return None;
        };
        let want = (y - 12.0).max(0.0);
        let settled = self.chat_view.as_ref().is_some_and(|v| v.thread == id && (v.offset - want).abs() < 1.0);
        self.jump_to = (left > 1 && !settled).then_some((thread, idx, left - 1));
        Some(want)
    }

    /// The dots and, under the pointer, the list of messages. `view` is the conversation's visible area and `col` the
    /// width of its column; with no room left of the column nothing is drawn.
    pub(super) fn message_rail(&mut self, ui: &mut egui::Ui, id: &str, view: egui::Rect, col: f32, p: &theme::Palette) {
        let Some(t) = self.state.thread(id) else { return };
        let users: Vec<(usize, String)> = t.items.iter().enumerate().filter_map(|(i, it)| if let Item::User(s) = it { Some((i, rail_label(s))) } else { None }).collect();
        if users.len() < 2 || (view.width() - col) / 2.0 < 30.0 {
            return;
        }
        let marks: &[(usize, f32)] = if self.chat_marks.0 == id { &self.chat_marks.1 } else { &[] };
        if marks.is_empty() {
            ui.ctx().request_repaint();
            return;
        }
        // the one being read: the last message that started above a third of the way down the view
        let offset = self.chat_view.as_ref().filter(|v| v.thread == id).map_or(0.0, |v| v.offset);
        let line = offset + view.height() * 0.33;
        let active = users.iter().rposition(|(i, _)| marks.iter().find(|(m, _)| m == i).is_some_and(|(_, y)| *y <= line)).unwrap_or(0);
        // the dots: as many as fit, around the active one when there are more
        let room = view.height() * 0.55;
        let step = (room / users.len() as f32).clamp(6.0, 14.0);
        let fit = ((room / 6.0) as usize).max(3);
        let first = if users.len() > fit { active.saturating_sub(fit / 2).min(users.len() - fit) } else { 0 };
        let shown = &users[first..users.len().min(first + fit)];
        let height = step * shown.len() as f32 + 8.0;
        let rail = egui::Rect::from_center_size(egui::pos2(view.left() + 18.0, view.center().y), egui::vec2(24.0, height));
        let resp = ui.interact(rail, ui.make_persistent_id(("message-rail", id)), egui::Sense::click());
        let popup_id = ui.make_persistent_id(("message-rail-list", id));
        let popup_rect: Option<egui::Rect> = ui.ctx().data_mut(|d| d.get_temp(popup_id));
        let pointer = ui.input(|i| i.pointer.hover_pos());
        let near = resp.hovered() || (pointer.is_some_and(|q| popup_rect.is_some_and(|r| r.expand(6.0).contains(q))));
        if near {
            ui.painter().rect_filled(rail, 12.0, p.card);
        }
        let mut hovered_dot = None;
        for (k, (i, _)) in shown.iter().enumerate() {
            let c = egui::pos2(rail.center().x, rail.top() + 4.0 + step * (k as f32 + 0.5));
            let on = first + k == active;
            let over = resp.hovered() && pointer.is_some_and(|q| (q.y - c.y).abs() <= step / 2.0);
            if over {
                hovered_dot = Some(*i);
            }
            let (r, color) = if on { (4.0, p.accent) } else if over { (3.5, p.text) } else { (2.3, p.weak.gamma_multiply(0.75)) };
            ui.painter().circle_filled(c, r, color);
        }
        let mut go: Option<usize> = None;
        if resp.clicked() {
            go = hovered_dot;
        }
        if near {
            let width = 340.0f32.min(view.width() - 60.0).max(160.0);
            let (row_h, gap) = (28.0, 5.0);
            let max_h = (view.height() * 0.7).max(120.0);
            let full_h = users.len() as f32 * (row_h + gap) + 12.0;
            let list_h = full_h.min(max_h);
            let (opening, scrolls) = (popup_rect.is_none(), full_h > max_h);
            let top = (rail.center().y - list_h / 2.0).clamp(view.top() + 6.0, (view.bottom() - list_h - 6.0).max(view.top() + 6.0));
            let area = egui::Area::new(egui::Id::NULL.with(("message-rail-area", id)))
                .order(egui::Order::Foreground)
                .fixed_pos(egui::pos2(rail.right() + 8.0, top))
                .show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing.y = gap;
                        egui::ScrollArea::vertical().max_height(max_h - 12.0).auto_shrink([false, true]).show(ui, |ui| {
                            for (k, (i, label)) in users.iter().enumerate() {
                                let (row, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row_h), egui::Sense::click());
                                let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
                                if r.hovered() {
                                    ui.painter().rect_filled(row, 8.0, p.bubble);
                                } else if k == active || hovered_dot == Some(*i) {
                                    ui.painter().rect_filled(row, 8.0, p.bubble.gamma_multiply(0.6));
                                }
                                // bring the one being read into view once, as the list opens, and only when the
                                // list scrolls at all: asking every frame keeps the row repainting and it flickers
                                if k == active && opening && scrolls {
                                    r.scroll_to_me(Some(egui::Align::Center));
                                }
                                let font = egui::FontId::proportional(12.0);
                                let mut job = egui::text::LayoutJob::simple_singleline(label.clone(), font, if k == active { p.text } else { p.text.gamma_multiply(0.9) });
                                job.wrap = egui::text::TextWrapping::truncate_at_width(row.width() - 24.0);
                                let galley = ui.painter().layout_job(job);
                                ui.painter().galley(egui::pos2(row.left() + 12.0, row.center().y - galley.size().y / 2.0), galley, p.text);
                                if r.clicked() {
                                    go = Some(*i);
                                }
                            }
                        });
                    });
                });
            ui.ctx().data_mut(|d| d.insert_temp(popup_id, area.response.rect));
        } else {
            ui.ctx().data_mut(|d| d.remove::<egui::Rect>(popup_id));
        }
        if let Some(i) = go {
            self.jump_to = Some((id.to_string(), i, JUMP_FRAMES));
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::rail_label;

    #[test]
    fn a_message_is_named_by_its_first_words() {
        assert_eq!(rail_label("fix the cache\nand the rest"), "fix the cache");
        assert_eq!(rail_label("[Image #1]\n  \nwhat is this?"), "what is this?");
        let with_file = format!("{}\nsummarise it", crate::runtime::attachments::mark(std::path::Path::new("/a/b/report.docx")));
        assert_eq!(rail_label(&with_file), "report.docx");
        assert_eq!(rail_label("[Image #1]"), "Attachment");
        assert_eq!(rail_label(""), "Attachment");
    }
}
