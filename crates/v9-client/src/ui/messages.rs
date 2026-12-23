//! The messages of a conversation, one after the other: working steps folded under a "took"
//! line, runs of tool calls grouped, far-away messages standing in as gaps, the box a message is
//! edited in, and the bar of what can be done with a message.
//!
//! The list borrows the thread and some fields of the app one by one (not the whole app), so it
//! can change the measured heights while the thread's items are being read.

use super::*;
use crate::model::Thread;

/// The message being edited: its thread, its item index, the text and the pictures.
type Editing = (String, usize, String, Vec<String>);

/// What one frame of the message list shares between the messages.
pub(super) struct MessageList<'a> {
    pub(super) thread: &'a Thread,
    pub(super) id: &'a str,
    pub(super) p: &'a theme::Palette,
    pub(super) undone: &'a std::collections::HashSet<String>,
    /// Measured heights by `height_key`: the text length they were measured with, the column
    /// width, the height.
    pub(super) heights: &'a mut HashMap<u64, (usize, f32, f32)>,
    pub(super) stats: &'a mut ChatStats,
    /// The width messages are laid out in.
    pub(super) col: f32,
    /// The view follows the end of the conversation.
    pub(super) stuck: bool,
    /// While stuck: messages before this one stay a gap until they are measured.
    pub(super) live_from: usize,
    /// Messages never measured may be left as a guessed gap.
    pub(super) estimate_cold: bool,
    /// Where a secondary press happened this frame.
    pub(super) press: Option<egui::Pos2>,
    pub(super) editing: Option<Editing>,
    /// The right-click menu to open, found while laying out.
    pub(super) opened: Option<CtxMenu>,
    /// Messages left as a guessed gap this frame.
    pub(super) pending: Vec<usize>,
    /// The top of the content, for the places in `marks`.
    pub(super) origin: f32,
    /// Where each message of the user starts, from the top of the content: item index and place.
    pub(super) marks: Vec<(usize, f32)>,
}

impl MessageList<'_> {
    /// Lays out the messages from the first to the last, then measures some of the guessed ones.
    pub(super) fn show(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let (t, id, p) = (self.thread, self.id, self.p);
        self.origin = ui.cursor().top();
        let mut n = 0;
        // working steps hidden under a turn's "took" line: (first, last) item index
        let mut folded: Option<(usize, usize)> = None;
        while n < t.items.len() {
            if let Some((a, b)) = folded {
                if n > b {
                    folded = None;
                } else if n >= a {
                    n = b + 1;
                    folded = None;
                    continue;
                }
            }
            if let Item::Elapsed(secs) = &t.items[n] {
                let end = t.items[n + 1..].iter().position(|i| matches!(i, Item::User(_))).map_or(t.items.len(), |i| n + 1 + i);
                let last = t.items[n + 1..end].iter().rposition(|i| matches!(i, Item::Tool(_) | Item::Permission { .. } | Item::Plan(_)));
                let open = took_row(ui, id, n, *secs, p);
                if !open {
                    if let Some(l) = last {
                        folded = Some((n + 1, n + 1 + l));
                    }
                }
                ui.add_space(6.0);
                n += 1;
                continue;
            }
            if matches!(t.items[n], Item::Thought(_)) {
                if t.busy && n + 1 == t.items.len() {
                    thinking_row(ui, p);
                    ui.add_space(6.0);
                }
                n += 1;
                continue;
            }
            // Transient thoughts do not split a run of tools.
            if matches!(t.items[n], Item::Tool(_)) {
                let start = n;
                while n < t.items.len() && (matches!(t.items[n], Item::Tool(_))
                    || (matches!(t.items[n], Item::Thought(_)) && n + 1 < t.items.len())) {
                    n += 1;
                }
                let tools: Vec<&crate::model::ToolItem> = t.items[start..n].iter().filter_map(|i| if let Item::Tool(t) = i { Some(t) } else { None }).collect();
                // the review card of this turn, if the turn changed files
                let changes = t.items[n..].iter().take_while(|i| !matches!(i, Item::User(_))).find_map(|i| if let Item::Changes { files, .. } = i { Some(files.as_slice()) } else { None });
                ui.push_id(start, |ui| tool_group(ui, &tools, changes, p));
            } else {
                self.message(ui, actions, n);
                n += 1;
                continue;
            }
            ui.add_space(6.0);
        }
        self.measure_pending(ui);
    }

    /// One message: a gap in its place when it is far from what is shown, else the message (or
    /// its edit box), its menu on a right-click and the bar under it.
    fn message(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, n: usize) {
        let (t, id, p, col) = (self.thread, self.id, self.p, self.col);
        let is_editing = matches!(&self.editing, Some((th, i, _, _)) if *th == id && *i == n);
        // a message far off screen is not laid out: its measured height stands in for it
        // keyed by thread and position; the text length it was measured with is kept
        // beside the height, so a message that grew is measured again and replaces its
        // entry (a key with the length in it left one stale entry per streamed word)
        let key = (!is_editing)
            .then(|| match &t.items[n] {
                Item::User(s) | Item::Agent(s) => Some(s.len()),
                _ => None,
            })
            .flatten()
            .map(|len| (height_key(id, n), len));
        let top = ui.cursor().top();
        if matches!(t.items[n], Item::User(_)) {
            self.marks.push((n, top - self.origin));
        }
        if self.gap_for_far(ui, n, key, top) {
            return;
        }
        let shown = if let (true, Some(edit)) = (is_editing, self.editing.as_mut()) {
            let (r, finish) = edit_box(ui, edit, &t.items[n], col, p);
            match finish {
                Some(true) => {
                    actions.push(Action::EditSend { thread: id.to_string(), index: n, text: edit.2.trim().to_string(), pics: edit.3.clone() });
                    self.editing = None;
                }
                Some(false) => self.editing = None,
                None => {}
            }
            r
        } else {
            self.stats.laid_out += 1;
            ui.push_id(n, |ui| item_ui(ui, id, &t.items[n], actions, p, col, self.undone))
        };
        // a file in the message answers a right press with its own menu
        if self.press.is_some_and(|at| shown.response.rect.contains(at)) && !file_menu::claimed(ui.ctx()) {
            self.open_menu(ui, n);
        }
        // hovering a message shows what can be done with it, under it
        // only under a user message or the last text of a reply: a line of text between
        // two tool calls would get a tall empty row it never uses
        let ends_reply = t.items.get(n + 1).is_none_or(|i| matches!(i, Item::User(_) | Item::Elapsed(_)));
        let has_bar = matches!(t.items[n], Item::User(_)) || (matches!(t.items[n], Item::Agent(_)) && ends_reply);
        if has_bar {
            self.hover_bar(ui, actions, n, shown.response.rect);
        }
        // one rhythm: a text between tool calls sits 8pt from its neighbours, the rest 6pt
        ui.add_space(if has_bar { 4.0 } else if matches!(t.items[n], Item::Agent(_)) { 8.0 } else { 6.0 });
        if let Some((k, len)) = key {
            // one entry per message position; threads that were deleted leave theirs behind
            if self.heights.len() > 20_000 {
                self.heights.clear();
            }
            self.heights.insert(k, (len, col, ui.cursor().top() - top));
        }
    }

    /// A message far from what is shown is not laid out; a gap stands in for it: its measured
    /// height, or a guess (to be measured later) when it never was. True when it was left out.
    fn gap_for_far(&mut self, ui: &mut egui::Ui, n: usize, key: Option<(u64, usize)>, top: f32) -> bool {
        let col = self.col;
        if let Some((_, w, h)) = key.and_then(|(k, len)| self.heights.get(&k).copied().filter(|(l, ..)| *l == len)) {
            // measured at another width (the window is being resized): text height
            // scales about inversely with the width, near enough for what is off screen
            let h = if (w - col).abs() > 0.5 { h * w / col.max(1.0) } else { h };
            let view = ui.clip_rect();
            if top + h < view.top() - BAND || top > view.bottom() + BAND {
                ui.add_space(h);
                return true;
            }
        } else if key.is_some() && self.estimate_cold {
            // never measured: a gap of the guessed height, if it is far from what is shown
            let guess = estimate_height(&self.thread.items[n], col);
            let view = ui.clip_rect();
            let far = if self.stuck { n < self.live_from } else { top + guess < view.top() - BAND || top > view.bottom() + BAND };
            if far {
                ui.add_space(guess);
                self.pending.push(n);
                self.stats.estimated += 1;
                return true;
            }
        }
        false
    }

    /// A right-click on message `n`: opens its menu. What is selected goes to the clipboard first.
    fn open_menu(&mut self, ui: &mut egui::Ui, n: usize) {
        let item = &self.thread.items[n];
        let (plain, markdown) = match item {
            Item::User(s) => (crate::runtime::attachments::display(s), crate::runtime::attachments::display(s)),
            Item::Agent(s) => (plain_text(s), s.clone()),
            _ => (String::new(), String::new()),
        };
        let selection = ui.ctx().plugin_opt::<egui::text_selection::LabelSelectionState>().is_some_and(|s| s.lock().has_selection());
        if selection {
            // the selection is cleared by the next press: take it now
            ui.input_mut(|i| i.events.push(egui::Event::Copy));
        }
        self.opened = self.press.map(|pos| CtxMenu { pos, thread: self.id.to_string(), index: n, user: matches!(item, Item::User(_)), plain, markdown, selection });
    }

    /// What can be done with a message while the pointer is over it: copy, edit, rewind, fork.
    fn hover_bar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, n: usize, shown: egui::Rect) {
        let (t, id, p) = (self.thread, self.id, self.p);
        let user = matches!(t.items[n], Item::User(_));
        let (row, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.0), egui::Sense::hover());
        let hot = ui.rect_contains_pointer(shown.union(row));
        if !hot {
            return;
        }
        let layout = if user { egui::Layout::right_to_left(egui::Align::Center) } else { egui::Layout::left_to_right(egui::Align::Center) };
        let mut bar = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(layout));
        bar.spacing_mut().item_spacing.x = 2.0;
        // the user's row is laid out from the right: copy first, then edit, rewind, fork
        let mut buttons: Vec<(Icon, &str)> = vec![(Icon::Copy, tr("Copy message"))];
        if user {
            buttons.push((Icon::Edit, tr("Edit message")));
            buttons.push((Icon::Undo, tr("Rewind to here")));
        }
        buttons.push((Icon::Branch, tr("Fork from here")));
        for (icon, tip) in buttons {
            // editing and rewinding wait until the agent is done
            if t.busy && matches!(icon, Icon::Edit | Icon::Undo) {
                let (rect, resp) = bar.allocate_exact_size(egui::vec2(30.0, 30.0), egui::Sense::hover());
                icons::paint(bar.painter(), icon, rect, p.weak.gamma_multiply(0.45));
                resp.on_hover_text(tr("Not available while the agent is working."));
                continue;
            }
            if icons::button(&mut bar, icon, tip, false, p).clicked() {
                let copy_text = match &t.items[n] {
                    Item::User(s) => crate::runtime::attachments::display(s),
                    Item::Agent(s) => plain_text(s),
                    _ => String::new(),
                };
                match icon {
                    Icon::Copy => bar.ctx().copy_text(copy_text),
                    Icon::Branch => actions.push(Action::Fork { thread: id.to_string(), index: n }),
                    Icon::Edit => {
                        // the files are not in the edit box: they stay with the message
                        let raw = if let Item::User(s) = &t.items[n] { crate::runtime::attachments::strip(s) } else { String::new() };
                        let text = raw.lines().filter(|l| !l.starts_with("[Image #")).collect::<Vec<_>>().join("\n");
                        let pics = match n.checked_sub(1).and_then(|i| t.items.get(i)) {
                            Some(Item::Pics(p)) => p.clone(),
                            _ => Vec::new(),
                        };
                        self.editing = Some((id.to_string(), n, text.trim().to_string(), pics));
                        // the box takes the focus once, when it opens
                        let key = egui::Id::NULL.with(("edit-message", id, n)).with("focused");
                        ui.data_mut(|d| d.remove::<bool>(key));
                    }
                    _ => actions.push(Action::Rewind { thread: id.to_string(), index: n }),
                }
            }
        }
    }

    /// Measures some of the guessed messages, nearest the end first, so that they are known by
    /// the time the user scrolls up to them.
    fn measure_pending(&mut self, ui: &mut egui::Ui) {
        if !self.stuck {
            return;
        }
        let (t, id, p, col) = (self.thread, self.id, self.p, self.col);
        let mut left = self.pending.len();
        for &i in self.pending.iter().rev().take(MEASURE_PER_FRAME) {
            if let Item::User(s) | Item::Agent(s) = &t.items[i] {
                let h = measure_item(ui, id, &t.items, i, p, col, self.undone);
                self.heights.insert(height_key(id, i), (s.len(), col, h));
                self.stats.measured += 1;
                left -= 1;
            }
        }
        if left > 0 {
            ui.ctx().request_repaint();
        }
    }
}

/// The "Took 2m 6s" line that ends a turn and folds its working steps away when clicked.
/// Returns whether they are shown (as it was before this click).
fn took_row(ui: &mut egui::Ui, thread: &str, n: usize, secs: u64, p: &theme::Palette) -> bool {
    let more_id = ui.make_persistent_id(("took", thread, n));
    let open = ui.data_mut(|d| d.get_temp::<bool>(more_id)).unwrap_or(false);
    let label = trf("Took {}", &[&format_elapsed(secs)]);
    let (row, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::click());
    let g = ui.painter().layout_no_wrap(label, egui::TextStyle::Body.resolve(ui.style()), p.weak);
    let w = g.size().x;
    ui.painter().galley(egui::pos2(row.left(), row.center().y - g.size().y / 2.0), g, p.weak);
    icons::chevron_icon(ui, if open { 1.0 } else { 0.0 }, &resp.clone().with_new_rect(egui::Rect::from_center_size(egui::pos2(row.left() + w + 14.0, row.center().y), egui::vec2(14.0, 14.0))));
    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        ui.data_mut(|d| d.insert_temp(more_id, !open));
    }
    open
}

/// The box a user message is edited in, with Cancel and Save below it. `edit` is the message
/// being edited; `item` the message as it was. Returns what was laid out and whether the edit
/// ended: `Some(true)` to send it, `Some(false)` to cancel.
fn edit_box(ui: &mut egui::Ui, edit: &mut Editing, item: &Item, col: f32, p: &theme::Palette) -> (egui::InnerResponse<()>, Option<bool>) {
    let (id, n, buf, pics) = edit;
    let (id, n) = (&*id, *n);
    let mut finish: Option<bool> = None; // Some(true): send, Some(false): cancel
    // as it was when the box opened: without the file lines (they stay with the message) and the picture marks
    let original = if let Item::User(s) = item { crate::runtime::attachments::strip(s).lines().filter(|l| !l.starts_with("[Image #")).collect::<Vec<_>>().join("\n").trim().to_string() } else { String::new() };
    let r = ui.push_id(("edit", n), |ui| {
        ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
            ui.scope(|ui| {
                ui.set_width((col * 0.82).max(200.0));
                // the box: white, rounded, a blue outline while it is being edited
                egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.5, p.accent)).corner_radius(20).inner_margin(Margin::symmetric(18, 14)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if !pics.is_empty() {
                        let mut drop = None;
                        ui.horizontal_wrapped(|ui| {
                            for (i, data) in pics.iter().enumerate() {
                                let Some(tex) = pic_texture(ui.ctx(), ui.make_persistent_id(("edit-pic", data.len(), i)), data) else { continue };
                                let [w, h] = tex.size();
                                let sc = (72.0 / h as f32).min(1.0);
                                let img = ui.add(egui::Image::new(&tex).fit_to_exact_size(egui::vec2(w as f32 * sc, h as f32 * sc)).corner_radius(8));
                                // a small cross on the corner takes the picture out
                                let cross = egui::Rect::from_center_size(egui::pos2(img.rect.right() - 9.0, img.rect.top() + 9.0), egui::vec2(18.0, 18.0));
                                let resp = ui.interact(cross, ui.make_persistent_id(("edit-pic-x", i)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("Remove image"));
                                ui.painter().circle_filled(cross.center(), 9.0, p.card);
                                icons::paint(ui.painter(), Icon::Close, cross.shrink(3.0), p.text);
                                if resp.clicked() {
                                    drop = Some(i);
                                }
                            }
                        });
                        if let Some(i) = drop {
                            pics.remove(i);
                        }
                        ui.add_space(6.0);
                    }
                    // a fixed id: the box keeps its focus and cursor as it grows a line
                    let edit_id = egui::Id::NULL.with(("edit-message", id, n));
                    let focused = ui.memory(|m| m.has_focus(edit_id));
                    if focused {
                        multiline_shortcuts(ui);
                    }
                    let enter = focused && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
                    let text = ui.add(egui::TextEdit::multiline(buf).id(edit_id).desired_width(f32::INFINITY).desired_rows(1).frame(egui::Frame::NONE));
                    // focus it once, when editing starts; asking again every frame fights the text input
                    let started = edit_id.with("focused");
                    let pics_key = edit_id.with("pics");
                    if !ui.data(|d| d.get_temp::<bool>(started).unwrap_or(false)) {
                        text.request_focus();
                        ui.data_mut(|d| {
                            d.insert_temp(started, true);
                            d.insert_temp(pics_key, pics.len());
                        });
                    }
                    let first_pics = ui.data(|d| d.get_temp::<usize>(pics_key)).unwrap_or(pics.len());
                    let changed = buf.trim() != original || pics.len() != first_pics;
                    let can_save = changed && !(buf.trim().is_empty() && pics.is_empty());
                    // below the box, to the right: an info mark, Cancel and Save
                    ui.data_mut(|d| d.insert_temp(edit_id.with("can"), can_save));
                    if enter && can_save {
                        finish = Some(true);
                    }
                });
                let can_save = ui.data(|d| d.get_temp::<bool>(egui::Id::NULL.with(("edit-message", id, n)).with("can"))).unwrap_or(false);
                ui.add_space(8.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if dialog_button(ui, tr("Save"), can_save).clicked() {
                        finish = Some(true);
                    }
                    if dialog_button(ui, tr("Cancel"), true).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        finish = Some(false);
                    }
                    edit_info_mark(ui, p);
                });
            });
        });
    });
    (r, finish)
}

/// The info mark beside Save: what saving does, in a dark tooltip.
fn edit_info_mark(ui: &mut egui::Ui, p: &theme::Palette) {
    let (rect, info) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::hover());
    let c = rect.center();
    let ink = if info.hovered() { p.text } else { p.weak };
    ui.painter().circle_stroke(c, 8.5, egui::Stroke::new(1.5, ink));
    ui.painter().circle_filled(c - egui::vec2(0.0, 3.6), 1.1, ink);
    ui.painter().line_segment([c - egui::vec2(0.0, 1.0), c + egui::vec2(0.0, 4.2)], egui::Stroke::new(1.6, ink));
    if info.hovered() {
        egui::Area::new(egui::Id::NULL.with("edit-info-tip")).order(egui::Order::Tooltip).fixed_pos(egui::pos2(rect.right() - 300.0, rect.bottom() + 8.0)).interactable(false).show(ui.ctx(), |ui| {
            egui::Frame::new().fill(Color32::from_rgb(17, 17, 17)).corner_radius(10).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                ui.set_max_width(272.0);
                ui.add(egui::Label::new(RichText::new(tr("Saving sends this as your latest message and restarts from here.")).size(15.0).color(Color32::WHITE)));
            });
        });
    }
}
