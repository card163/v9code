//! The notification center: the bell at the right end of the status bar, with a count of what is new, and
//! the list that opens from it. It keeps what the desktop notifications say (and a few things they do not:
//! another computer taking over this one), also while the window is in front but the thread is not.

use std::collections::{HashSet, VecDeque};
use std::time::{Duration, Instant};

use super::*;

/// How many are kept; the oldest go first.
const KEEP: usize = 50;
const LIST_WIDTH: f32 = 340.0;

pub(super) struct Notice {
    id: u64,
    at: Instant,
    /// The thread it is about: a click opens it.
    thread: Option<String>,
    title: String,
    body: String,
    read: bool,
}

#[derive(Default)]
pub(super) struct Notices {
    pub(super) items: VecDeque<Notice>,
    next: u64,
    /// The list is open (it was drawn last frame).
    open: bool,
    /// What was new when the list was opened: those rows keep their dot while it is open.
    fresh: HashSet<u64>,
}

impl Notices {
    pub(super) fn unread(&self) -> usize {
        self.items.iter().filter(|n| !n.read).count()
    }
}

/// "just now", "5 min ago" …
fn ago(at: Instant) -> String {
    let s = at.elapsed().as_secs();
    if s < 60 {
        tr("just now").to_string()
    } else if s < 3600 {
        trf("{} min ago", &[&(s / 60).to_string()])
    } else if s < 86_400 {
        trf("{} h ago", &[&(s / 3600).to_string()])
    } else {
        trf("{} d ago", &[&(s / 86_400).to_string()])
    }
}

impl App {
    /// Records something for the list. `thread` is the thread it is about, if any.
    pub(super) fn push_notice(&mut self, thread: Option<&str>, title: Option<String>, body: String) {
        let title = title.or_else(|| thread.and_then(|id| self.state.thread(id)).map(|t| t.title.lines().next().unwrap_or_default().chars().take(80).collect::<String>()).filter(|t| !t.is_empty())).unwrap_or_else(|| "V9 Code".to_string());
        let center = &mut self.notices;
        // the same thing said again before it was seen is one notice
        if center.items.back().is_some_and(|n| !n.read && n.thread.as_deref() == thread && n.body == body && n.at.elapsed() < Duration::from_secs(60)) {
            return;
        }
        center.next += 1;
        let id = center.next;
        center.items.push_back(Notice { id, at: Instant::now(), thread: thread.map(str::to_string), title, body, read: false });
        while center.items.len() > KEEP {
            center.items.pop_front();
        }
    }

    /// Whether something about `thread` is worth a notice: the user is not looking at it.
    pub(super) fn unwatched(&self, thread: &str, background: bool) -> bool {
        background || self.state.selected.as_deref() != Some(thread)
    }

    /// The bell, at the right end of the status bar, and the list under it.
    pub(super) fn status_notices(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let unread = self.notices.unread();
        let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(24.0), egui::Sense::click());
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Notifications")));
        if response.hovered() || self.notices.open {
            ui.painter().rect_filled(rect, 8.0, p.bubble);
        }
        icons::paint(ui.painter(), Icon::Bell, egui::Rect::from_center_size(rect.center(), egui::vec2(16.0, 16.0)), if unread > 0 { p.text } else { p.weak });
        if unread > 0 {
            let label = if unread > 99 { "99+".to_owned() } else { unread.to_string() };
            let text = ui.painter().layout_no_wrap(label, egui::FontId::proportional(9.0), egui::Color32::WHITE);
            let size = egui::vec2((text.size().x + 6.0).max(14.0), 12.0);
            let badge = egui::Rect::from_min_size(rect.right_top() + egui::vec2(3.0 - size.x, -1.0), size);
            ui.painter().rect_filled(badge.expand(1.5), 7.5, p.side);
            ui.painter().rect_filled(badge, 6.0, p.bad);
            ui.painter().galley(badge.center() - text.size() / 2.0, text, egui::Color32::WHITE);
        }

        let mut open_thread: Option<String> = None;
        let mut clear = false;
        let shown = egui::Popup::menu(&response)
            .align(egui::RectAlign::TOP_END)
            .gap(8.0)
            .frame(egui::Frame::menu(ui.style()).inner_margin(Margin::same(12)))
            .show(|ui| {
                ui.set_width(LIST_WIDTH);
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(tr("Notifications")).size(14.0).bold());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !self.notices.items.is_empty() && ui.add(egui::Button::new(RichText::new(tr("Clear all")).size(12.0).color(p.weak)).frame(false)).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            clear = true;
                        }
                    });
                });
                ui.add_space(8.0);
                if self.notices.items.is_empty() {
                    ui.add_space(14.0);
                    ui.vertical_centered(|ui| ui.label(RichText::new(tr("No notifications")).size(13.0).color(p.weak)));
                    ui.add_space(14.0);
                    return;
                }
                egui::ScrollArea::vertical().max_height(340.0).auto_shrink([true, true]).show(ui, |ui| {
                    for n in self.notices.items.iter().rev() {
                        let fresh = self.notices.fresh.contains(&n.id);
                        let text_w = LIST_WIDTH - 26.0;
                        let title = ui.painter().layout(n.title.clone(), egui::FontId::proportional(13.0), p.text, text_w - 70.0);
                        let body = ui.painter().layout(n.body.clone(), egui::FontId::proportional(13.0), p.weak, text_w);
                        let when = ui.painter().layout_no_wrap(ago(n.at), egui::FontId::proportional(11.0), p.weak);
                        let height = 10.0 + title.size().y.max(when.size().y) + 3.0 + body.size().y + 10.0;
                        let (row, resp) = ui.allocate_exact_size(egui::vec2(LIST_WIDTH, height), if n.thread.is_some() { egui::Sense::click() } else { egui::Sense::hover() });
                        if n.thread.is_some() {
                            let resp = resp.clone().on_hover_cursor(egui::CursorIcon::PointingHand);
                            if resp.hovered() {
                                ui.painter().rect_filled(row, 8.0, p.bubble);
                            }
                        }
                        let left = row.left() + 13.0;
                        if fresh {
                            ui.painter().circle_filled(egui::pos2(row.left() + 5.0, row.top() + 10.0 + title.size().y / 2.0), 3.0, p.accent);
                        }
                        ui.painter().galley(egui::pos2(left, row.top() + 10.0), title.clone(), p.text);
                        ui.painter().galley(egui::pos2(row.right() - 4.0 - when.size().x, row.top() + 10.0 + (title.size().y - when.size().y).max(0.0) / 2.0), when, p.weak);
                        ui.painter().galley(egui::pos2(left, row.top() + 13.0 + title.size().y.max(14.0)), body, p.weak);
                        if resp.clicked() {
                            open_thread = n.thread.clone();
                        }
                    }
                });
            })
            .is_some();
        if shown && !self.notices.open {
            // just opened: what was new keeps its dot while the list is up, and the bell stops counting it
            self.notices.fresh = self.notices.items.iter().filter(|n| !n.read).map(|n| n.id).collect();
        }
        if shown {
            for n in &mut self.notices.items {
                n.read = true;
            }
        } else {
            self.notices.fresh.clear();
        }
        self.notices.open = shown;
        if clear {
            self.notices.items.clear();
            self.notices.fresh.clear();
        }
        if let Some(id) = open_thread {
            egui::Popup::close_all(ui.ctx());
            self.open_notice(&ui.ctx().clone(), id);
        }
    }
}
