//! The activity bar and the chat, explorer and source control sidebars.

use super::*;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

const SOURCE_COUNT_REFRESH: Duration = Duration::from_secs(3);

/// Keeps the activity bar's file count fresh while the Git panel is closed.
#[derive(Default)]
pub(super) struct SourceCount {
    roots: Vec<String>,
    count: usize,
    next_poll: Option<Instant>,
    pending: Option<Receiver<usize>>,
}

impl SourceCount {
    fn poll(&mut self, ctx: &egui::Context, roots: Vec<String>) -> usize {
        if self.roots != roots {
            *self = Self { roots, ..Self::default() };
        }
        if self.roots.is_empty() {
            return 0;
        }
        if let Some(pending) = &self.pending {
            match pending.try_recv() {
                Ok(count) => self.count = count,
                Err(TryRecvError::Empty) => return self.count,
                Err(TryRecvError::Disconnected) => {}
            }
            self.pending = None;
        }

        let now = Instant::now();
        if let Some(next) = self.next_poll.filter(|next| *next > now) {
            ctx.request_repaint_after(next - now);
        } else {
            let dirs: Vec<_> = self.roots.iter().map(PathBuf::from).collect();
            let (send, receive) = mpsc::channel();
            let ctx = ctx.clone();
            self.next_poll = Some(now + SOURCE_COUNT_REFRESH);
            self.pending = Some(receive);
            std::thread::spawn(move || {
                let count = crate::scm::count_changes(&dirs);
                if send.send(count).is_ok() {
                    ctx.request_repaint();
                }
            });
        }
        self.count
    }
}

fn paint_source_count(ui: &egui::Ui, button: egui::Rect, count: usize, p: &theme::Palette) {
    let label = if count > 99 { "99+".to_owned() } else { count.to_string() };
    let text = ui.painter().layout_no_wrap(label, egui::FontId::proportional(9.0), egui::Color32::WHITE);
    let size = egui::vec2((text.size().x + 6.0).max(14.0), 12.0);
    let end = button.right_bottom() + egui::vec2(4.0, 0.0);
    let badge = egui::Rect::from_min_size(end - size, size);
    ui.painter().rect_filled(badge, 6.0, p.badge);
    ui.painter().galley(badge.center() - text.size() / 2.0, text, egui::Color32::WHITE);
}

fn paint_unread(ui: &egui::Ui, rect: egui::Rect, count: usize) {
    let anchor = rect.right_top() + egui::vec2(4., 4.);
    let badge = egui::Rect::from_center_size(anchor, egui::vec2(if count > 99 { 26. } else if count > 9 { 20. } else { 16. }, 16.));
    ui.painter().rect_filled(badge, 8., egui::Color32::from_rgb(241, 68, 75));
    ui.painter().text(anchor, egui::Align2::CENTER_CENTER, if count > 99 { "99+".into() } else { count.to_string() },
        egui::FontId::proportional(10.), egui::Color32::WHITE);
}

/// The space between the icons of the left rail.
const ACTIVITY_GAP: f32 = 14.0;

pub(super) fn bot_image(ui: &egui::Ui, index: u8, size: f32) -> egui::Image<'static> {
    let key = egui::Id::unique("bot_avatar_atlas");
    let atlas = ui.ctx().data(|d| d.get_temp::<egui::TextureHandle>(key)).unwrap_or_else(|| {
        let image = attach::decode_bytes(include_bytes!("../../../../assets/bot-avatars.webp")).expect("embedded bot avatars");
        let texture = ui.ctx().load_texture("bot-avatars", image, egui::TextureOptions::LINEAR);
        ui.ctx().data_mut(|d| d.insert_temp(key, texture.clone()));
        texture
    });
    let index = index.min(19);
    let origin = egui::pos2(f32::from(index % 5) / 5.0, f32::from(index / 5) / 4.0);
    let uv = egui::Rect::from_min_size(origin, egui::vec2(0.2, 0.25)).shrink(0.003);
    egui::Image::new((atlas.id(), egui::Vec2::splat(size))).uv(uv)
}

fn bot_avatar(ui: &mut egui::Ui, index: u8, size: f32, selected: Option<bool>) -> egui::Response {
    let image = bot_image(ui, index, size).corner_radius(size / 2.0);
    let Some(chosen) = selected else { return ui.add(image) };
    let response = ui.add(image.sense(egui::Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand);
    if chosen || response.hovered() || response.has_focus() {
        let p = theme::pal(ui);
        ui.painter().circle_stroke(response.rect.center(), size / 2.0 + 2.5,
            egui::Stroke::new(2.0, if chosen { p.accent } else { p.weak }));
    }
    response.tip(format!("{} {}", tr("Avatar"), index + 1))
}

/// A conversation in the lists (people of the teams, bots): a card with the round face, the name, the time of
/// the last message and what it said, and what is unread.
struct ChatCard<'a> {
    face: Option<egui::Image<'static>>,
    name: &'a str,
    preview: &'a str,
    timestamp: u64,
    unread: usize,
    selected: bool,
    /// The last card of its list: no line under it.
    last: bool,
}

fn chat_card(ui: &mut egui::Ui, row: ChatCard<'_>) -> egui::Response {
    use egui::{pos2, vec2, Color32, FontId};
    let p = theme::pal(ui);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 74.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let card = rect.shrink2(vec2(2.0, 2.0));
    let painter = ui.painter().clone();
    if row.selected {
        painter.rect_filled(card, 14.0, p.bubble);
    } else if resp.hovered() {
        painter.rect_filled(card, 14.0, p.bubble.gamma_multiply(0.55));
    }
    // the face
    let avatar = egui::Rect::from_center_size(pos2(card.left() + 35.0, card.center().y), vec2(46.0, 46.0));
    match &row.face {
        Some(image) => image.clone().fit_to_exact_size(avatar.size()).corner_radius(23.0).paint_at(ui, avatar),
        None => widgets::letter_face(&painter, avatar, row.name),
    }
    // what is unread: an orange-red disc at the top right of the face
    if row.unread > 0 {
        let text = if row.unread > 99 { "99+".to_string() } else { row.unread.to_string() };
        let w = if row.unread > 99 { 28.0 } else if row.unread > 9 { 22.0 } else { 17.0 };
        let badge = egui::Rect::from_center_size(pos2(avatar.right() - 2.0 + (w - 17.0) / 2.0, avatar.top() + 3.0), vec2(w, 17.0));
        painter.rect_filled(badge, 8.5, Color32::from_rgb(255, 87, 34));
        painter.text(badge.center(), egui::Align2::CENTER_CENTER, text, FontId::proportional(11.0), Color32::WHITE);
    }
    let x = avatar.right() + 12.0;
    let right = card.right() - 14.0;
    let (top_y, bottom_y) = (card.center().y - 12.0, card.center().y + 13.0);
    // the time, at the right end of the first line
    let mut end = right;
    if row.timestamp > 0 {
        let stamp = usage_resets::local_stamp(row.timestamp);
        let today = usage_resets::local_stamp(usage::now_secs());
        let label = if stamp[..10] == today[..10] { &stamp[11..] } else { &stamp[5..10] };
        end = painter.text(pos2(right, top_y), egui::Align2::RIGHT_CENTER, label, FontId::proportional(13.0), p.weak).left() - 10.0;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(row.name.chars().take(80).collect(), super::style::bold_font(14.5), p.text);
    job.wrap = egui::text::TextWrapping::truncate_at_width((end - x).max(30.0));
    let name = painter.layout_job(job);
    painter.galley(pos2(x, top_y - name.size().y / 2.0), name, p.text);
    // the last message
    let mut job = egui::text::LayoutJob::simple_singleline(row.preview.chars().take(160).collect(), FontId::proportional(13.0), p.weak);
    job.wrap = egui::text::TextWrapping::truncate_at_width((right - x).max(1.0));
    let galley = painter.layout_job(job);
    painter.galley(pos2(x, bottom_y - galley.size().y / 2.0), galley, p.weak);
    // a grey line between cards, from the text to the right edge; the highlighted card needs none
    if !row.last && !row.selected && !resp.hovered() {
        painter.hline(x..=right, rect.bottom() - 0.5, egui::Stroke::new(1.0, p.line));
    }
    resp
}

impl App {
    /// Shows a bot's conversation (the given one, else what it last had). False when the bot has no
    /// name or instructions yet, and so cannot be opened.
    pub(super) fn open_bot(&mut self, index: usize, thread: Option<String>) -> bool {
        self.direct.select(None);
        let mut bots = self.state.bot.clone();
        bots.selected = index;
        bots.enabled = true;
        if bots.active().is_none() {
            return false;
        }
        self.bot_editor = None;
        self.switch_bots(bots);
        if let Some(id) = thread {
            self.apply(Action::Select(id));
        }
        self.focus_box = true;
        true
    }

    pub(super) fn switch_bots(&mut self, bots: crate::model::Bots) {
        let old = self.state.active_bot_id().map(str::to_owned);
        let next = bots.active().map(|b| b.id.clone());
        let agent_changed = self.state.bot.active().and_then(|b| b.connection.as_ref())
            != bots.active().and_then(|b| b.connection.as_ref());
        self.state.replace_bots(bots);
        if agent_changed && self.state.selected.as_deref().and_then(|id| self.state.thread(id)).is_some_and(|t| t.start) {
            self.state.selected = None;
        }
        if old != next {
            self.bot_sidebar = next.is_some();
            self.bot_drafts.insert(old, std::mem::take(&mut self.draft));
            self.draft = self.bot_drafts.remove(&next).unwrap_or_default();
            self.editing = None;
            self.focus_box = true;
            self.cli.open = false;
                    self.settings_open = false;
            self.source_sidebar = false;
            self.teams.open = false;
            self.state.code_mode = false;
            self.code.file_front = false;
            self.pane_max = false;
            self.show_sidebar();
        }
        self.bot_drafts.retain(|id, _| id.as_ref().is_none_or(|id| self.state.bot.profiles.iter().any(|b| b.id == *id)));
        self.dirty = true;
    }

    fn save_bot_profiles(&mut self, mut bots: crate::model::Bots) {
        // Editing a profile should leave the current conversation in place.
        let current = self.state.active_bot_id()
            .and_then(|id| bots.profiles.iter().position(|b| b.id == id));
        bots.enabled = current.is_some();
        if let Some(index) = current {
            bots.selected = index;
        }
        self.switch_bots(bots);
        self.bot_sidebar = true;
        self.show_sidebar();
    }

    fn edit_bot(&mut self, index: Option<usize>) {
        let mut bots = self.state.bot.clone();
        bots.selected = index.unwrap_or_else(|| {
            bots.profiles.push(crate::model::Bot::default());
            bots.profiles.len() - 1
        });
        self.bot_editor = Some(bots);
    }

    fn bot_list(&mut self, ui: &mut egui::Ui) {
        let mut member = None;
        let mut open = None;
        let mut edit = None;
        let mut delete = None;
        // one row of its own height: the title centred in it on the left, the button on the right
        let mut add = false;
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 38.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.add_space(8.0);
            ui.strong(tr("Bot"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(8.0);
                add = ui.add(egui::Button::new(format!("＋ {}", tr("Add"))).min_size(egui::vec2(0.0, 26.0))).clicked();
            });
        });
        if add {
            self.edit_bot(None);
        }
        if let Some(error) = &self.direct.error {
            ui.colored_label(theme::pal(ui).bad, error);
            if ui.button("重新同步").clicked() {
                self.direct.refresh();
                ui.ctx().request_repaint();
            }
        }
        egui::ScrollArea::vertical().id_salt("bot_list")
            .auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let mut rows = Vec::new();
                for (index, bot) in self.state.bot.profiles.iter().enumerate() {
                    let selected = self.state.active_bot_id() == Some(bot.id.as_str());
                    let id = if selected { self.state.selected.as_ref() } else { bot.last_thread.as_ref() };
                    let eligible = |t: &&crate::model::Thread| !t.start && t.remote.is_none()
                        && t.parent.is_none() && t.bot_id.as_deref() == Some(bot.id.as_str());
                    let unread = self.state.threads.iter().filter(eligible).filter(|t| t.unread_replies>0)
                        .max_by_key(|t| t.last_message_at);
                    let thread = unread.or_else(|| id.and_then(|id| self.state.thread(id)).filter(eligible))
                        .or_else(|| self.state.threads.iter().rev().find(eligible));
                    let preview = thread.and_then(|t| t.items.iter().rev().find_map(|item| match item {
                        Item::Agent(s) | Item::User(s) => crate::runtime::attachments::bot_of(s).map_or(s.as_str(), |(_, rest)| rest).trim_start().lines().next(),
                        _ => None,
                    })).unwrap_or_else(|| tr("No messages yet"));
                    let row = ChatCard {
                        face: Some(bot_image(ui, bot.avatar, 40.0)),
                        unread: self.state.threads.iter().filter(eligible).map(|t|t.unread_replies).sum(),
                        name: if bot.name.trim().is_empty() { tr("New bot") } else { bot.name.trim() },
                        preview,
                        timestamp: thread.map_or(0, |t| t.last_message_at),
                        selected: selected && self.direct.peer.is_none(),
                        last: false,
                    };
                    rows.push((row, Some(index), unread.map(|t| t.id.clone()), None));
                }
                rows.sort_by_key(|r| std::cmp::Reverse(r.0.timestamp));
                if let Some(end) = rows.last_mut() {
                    end.0.last = true;
                }
                for (row, bot, thread, peer) in rows {
                    let name = row.name;
                    let response = ui.push_id((bot.map(|i| &self.state.bot.profiles[i].id), peer), |ui| {
                        chat_card(ui, row)
                    }).inner;
                    if let Some(index) = bot {
                        response.context_menu(|ui| {
                            if ui.button(tr("Edit")).clicked() {
                                edit = Some(index);
                                ui.close();
                            }
                            ui.menu_button(tr("Delete bot"), |ui| {
                                ui.label(name);
                                if ui.button(tr("Confirm deletion")).clicked() {
                                    delete = Some(index);
                                    ui.close();
                                }
                            });
                        });
                    }
                    if response.clicked() {
                        member = peer;
                        open = bot.map(|i| (i, thread));
                    }
                }
            });
        if let Some(id) = member {
            self.bot_sidebar = true;
            self.direct.select(Some(id));
            ui.ctx().request_repaint();
        }
        if let Some((index, thread)) = open {
            if !self.open_bot(index, thread) {
                edit = Some(index);
            }
        }
        if let Some(index) = delete {
            let mut bots = self.state.bot.clone();
            bots.selected = index;
            bots.remove_selected();
            self.save_bot_profiles(bots);
        } else if let Some(index) = edit {
            self.edit_bot(Some(index));
        }
    }

    pub(super) fn bot_panel(&mut self, ui: &mut egui::Ui) {
        let frame = egui::Frame::new().fill(theme::pal(ui).bg).inner_margin(20);
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt("bot_editor").show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(680.0));
                self.bot_form(ui);
            });
        });
    }

    fn bot_form(&mut self, ui: &mut egui::Ui) {
        let Some(bots) = self.bot_editor.as_mut() else { return };
        let state = &self.state;
        let mut missing = false;
        let mut save = false;
        let mut cancel = false;
        ui.push_id("bot_form", |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.spacing_mut().interact_size.y = 30.0;
            ui.heading(tr("Bot"));
            ui.weak(tr("When enabled, this client sends the name and instructions to the model with each chat message."));
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                let label = bots.profiles.get(bots.selected).map_or("", |bot| bot.name.trim());
                egui::ComboBox::from_id_salt("bot_picker").width((ui.available_width() - 140.0).max(100.0))
                    .selected_text(if label.is_empty() { tr("New bot") } else { label })
                    .show_ui(ui, |ui| {
                        for (index, bot) in bots.profiles.iter().enumerate() {
                            let name = bot.name.trim();
                            let label = if name.is_empty() { tr("New bot") } else { name };
                            ui.selectable_value(&mut bots.selected, index, format!("{}. {label}", index + 1));
                        }
                    });
                let can_add = bots.profiles.iter().all(|b| !b.name.trim().is_empty());
                if ui.add_enabled(can_add, egui::Button::new(tr("Add"))).clicked() {
                    bots.selected = bots.profiles.len();
                    bots.profiles.push(crate::model::Bot::default());
                }
                if ui.add_enabled(!bots.profiles.is_empty(), egui::Button::new(tr("Delete"))).clicked() {
                    bots.remove_selected();
                }
            });
            if let Some(bot) = bots.profiles.get_mut(bots.selected) {
                ui.push_id(("bot", bots.selected), |ui| {
                    ui.separator();
                    ui.horizontal(|ui| {
                        bot_avatar(ui, bot.avatar, 68.0, None);
                        ui.add_space(6.0);
                        ui.vertical(|ui| {
                            ui.strong(tr("Bot name"));
                            ui.add(egui::TextEdit::singleline(&mut bot.name).hint_text(tr("New bot"))
                                .desired_width(f32::INFINITY).char_limit(64));
                        });
                    });
                    ui.add_space(4.0);
                    let cols = if ui.available_width() >= 440.0 { 10 } else { 5 };
                    let size = ((ui.available_width() + 10.0) / cols as f32 - 10.0).floor().clamp(24.0, 54.0);
                    for row in 0..20 / cols {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            for i in row * cols..(row + 1) * cols {
                                if bot_avatar(ui, i, size, Some(bot.avatar == i)).clicked() {
                                    bot.avatar = i;
                                }
                            }
                        });
                    }
                    ui.add_space(6.0);
                    ui.columns(2, |columns| {
                        let ui = &mut columns[0];
                        ui.strong(tr("Default agent"));
                        let title = |c: &Connection| if c.agent.is_empty() || c.agent == c.name {
                            c.name.clone()
                        } else { format!("{} · {}", c.name, c.agent) };
                        let previous = bot.connection.clone();
                        let current = previous.as_deref().and_then(|id| state.connection(id));
                        let default = tr("Use app default");
                        egui::ComboBox::from_id_salt("bot_agent").width(ui.available_width())
                            .selected_text(current.map(title).unwrap_or_else(|| previous.clone().unwrap_or_else(|| default.into())))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut bot.connection, None, default);
                                for c in &state.connections {
                                    ui.selectable_value(&mut bot.connection, Some(c.id.clone()), title(c));
                                }
                            });
                        if bot.connection != previous {
                            bot.model = None;
                        }
                        missing = bot.connection.as_deref().is_some_and(|id| state.connection(id).is_none());
                        let selected = state.selected.as_deref().and_then(|id| state.thread(id));
                        let models = selected.into_iter().chain(state.threads.iter().rev())
                            .filter(|t| bot.connection.as_ref().map_or(Some(&t.id) == state.selected.as_ref(),
                                |id| t.remote.is_none() && *id == t.connection))
                            .find_map(|t| t.choices.get(ChoiceKind::Model));
                        let ui = &mut columns[1];
                        ui.strong(tr("Model"));
                        let follow = tr("Use conversation model");
                        let label = bot.model.as_deref().map(|id| {
                            models.and_then(|c| c.options.iter().find(|o| o.value == id))
                                .map_or(id, |o| o.name.as_str())
                        }).unwrap_or(follow);
                        egui::ComboBox::from_id_salt("bot_model").width(ui.available_width())
                            .selected_text(label).show_ui(ui, |ui| {
                                ui.selectable_value(&mut bot.model, None, follow);
                                if let Some(c) = models {
                                    for o in &c.options {
                                        ui.selectable_value(&mut bot.model, Some(o.value.clone()), &o.name);
                                    }
                                }
                            });
                        if models.is_none_or(|c| c.options.is_empty()) {
                            ui.weak(tr("Connect to a conversation to load available models."));
                        } else if bot.model.as_ref().is_some_and(|id| !models.unwrap().options.iter().any(|o| &o.value == id)) {
                            ui.weak(tr("Bot model unavailable in this conversation."));
                        }
                    });
                    ui.weak(if missing { tr("Select another agent. This connection was removed.") }
                        else { tr("Applies to new chats. Existing chats keep their agent.") });
                    ui.strong(tr("Role instructions"));
                    ui.add(egui::TextEdit::multiline(&mut bot.instructions).desired_width(f32::INFINITY).desired_rows(6));
                });

            }
            if self.state.bot.profiles.iter().any(|old| !bots.profiles.iter().any(|b| b.id == old.id)) {
                ui.weak(tr("Chats of deleted bots will move to regular chat."));
            }
            let valid = bots.profiles.iter().all(|b| {
                b.name.trim().is_empty() == b.instructions.trim().is_empty()
            });
            if !valid {
                ui.label(tr("Enter a name and instructions to enable the bot."));
            }
            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let save_button = egui::Button::new(RichText::new(tr("Save")).color(egui::Color32::WHITE))
                    .fill(theme::pal(ui).accent).min_size(egui::vec2(86.0, 32.0));
                save = ui.add_enabled(valid && !missing, save_button).clicked();
                cancel = ui.button(tr("Cancel")).clicked();
            });
        });
        if save {
            let bots = self.bot_editor.take().unwrap().without_empty_drafts();
            self.save_bot_profiles(bots);
        } else if cancel || ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.bot_editor = None;
        }
    }

    /// The fixed icon rail switches the left sidebar.
    pub(super) fn activity_bar(&mut self, ui: &mut egui::Ui) {
        let p = theme::pal(ui);
        let frame = egui::Frame::new().fill(p.side).inner_margin(Margin::symmetric(0, 8));
        egui::Panel::left("activity_bar").exact_size(ACTIVITY_WIDTH).frame(frame).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                // roomy, so that each icon is easy to hit
                ui.spacing_mut().item_spacing.y = ACTIVITY_GAP;
                for (code, icon, label) in [(false, Icon::Chat, "Chat"), (true, Icon::ModeCode, "Code")] {
                    let active = self.bot_editor.is_none() && !self.contacts_open && !self.cli.open && !self.settings_open && !self.source_sidebar && !self.teams.open && self.state.code_mode == code && (code || !self.bot_sidebar && self.state.bot.active().is_none());
                    let response = icons::activity_button(ui, icon, tr(label), active, &p);
                    let people_unread: usize = self.direct.contacts.iter().map(|c| c.unread).sum();
                    if !code && people_unread > 0 {
                        paint_unread(ui, response.rect.shrink(9.), people_unread);
                    }
                    if response.clicked() {
                        self.cli.open = false;
                        self.bot_editor = None;
                        self.contacts_open = false;
                    self.settings_open = false;
                        if !code {
                            if self.state.bot.active().is_some() {
                                let mut bots = self.state.bot.clone();
                                bots.enabled = false;
                                self.switch_bots(bots);
                            }
                            self.bot_sidebar = false;
                        }
                        if active {
                            self.toggle_sidebar();
                        } else {
                            self.source_sidebar = false;
                            self.teams.open = false;
                            self.state.code_mode = code;
                            if !code {
                                self.pane_max = false;
                            }
                            self.show_sidebar();
                            self.dirty = true;
                        }
                        ui.ctx().request_repaint();
                    }
                }
                let roots = self.source_project().map(Project::roots).unwrap_or_default();
                let count = self.source_count.poll(ui.ctx(), roots);
                let mut tip = tr("Source control").to_owned();
                if count > 0 {
                    let label = if count == 1 { "{} file changed" } else { "{} files changed" };
                    tip.push('\n');
                    tip.push_str(&trf(label, &[&count.to_string()]));
                }
                let source_active = self.bot_editor.is_none() && !self.contacts_open && !self.cli.open && !self.settings_open && self.source_sidebar;
                let source = icons::activity_button(ui, Icon::Branch, &tip, source_active, &p);
                if count > 0 {
                    paint_source_count(ui, source.rect, count, &p);
                }
                if source.clicked() {
                    self.bot_editor = None;
                    self.contacts_open = false;
                    self.cli.open = false;
                    self.settings_open = false;
                    if source_active {
                        self.toggle_sidebar();
                    } else {
                        self.source_sidebar = true;
                        self.teams.open = false;
                        self.show_sidebar();
                        if self.source_open {
                            self.close_tab(Pane::Source);
                            if !self.any_open() {
                                self.pane_open = false;
                                self.pane_max = false;
                            }
                        }
                    }
                    ui.ctx().request_repaint();
                }
                let bot_view = (self.bot_sidebar || self.state.bot.active().is_some())
                    && !self.state.code_mode && !self.settings_open && !self.cli.open && !self.source_sidebar
                    && !self.teams.open && !self.contacts_open;
                let conversations = icons::activity_button(ui, Icon::Bot, tr("Bot"), bot_view, &p);
                let unread = self.state.threads.iter().filter(|t| t.bot_id.is_some()).map(|t| t.unread_replies).sum::<usize>();
                if unread > 0 { paint_unread(ui, conversations.rect.shrink(9.), unread); }
                if conversations.clicked() {
                    if bot_view && self.bot_editor.is_none() {
                        self.toggle_sidebar();
                    } else {
                        self.direct.select(None);
                        self.bot_editor = None;
                        self.contacts_open = false;
                        self.cli.open = false;
                    self.settings_open = false;
                        self.source_sidebar = false;
                        self.teams.open = false;
                        self.state.code_mode = false;
                        self.pane_max = false;
                        self.code.file_front = false;
                        self.bot_sidebar = true;
                        self.show_sidebar();
                        if self.state.bot.profiles.is_empty() && self.account.session().is_none() {
                            self.edit_bot(None);
                        }
                    }
                }
                for (icon, tip, view) in [(Icon::Cli, "CLI", crate::cli_manager::View::Plugins), (Icon::Clock, "Scheduled tasks", crate::cli_manager::View::Scheduler)] {
                    let active = self.cli.open && self.cli.view == view;
                    if icons::activity_button(ui, icon, tr(tip), active, &p).clicked() {
                        self.cli.open = !active;
                        self.cli.view = view;
                        self.settings_open = false;
                        self.bot_editor = None;
                        self.contacts_open = false;
                    }
                }
                let active = self.bot_editor.is_none() && !self.contacts_open && !self.cli.open && !self.settings_open && self.teams.open;
                let team_button = icons::activity_button(ui, Icon::Team, "团队", active, &p);
                let mut issue_choice: Option<Option<(String, bool)>> = None;
                team_button.context_menu(|ui| {
                    ui.label(egui::RichText::new(tr("A bot helps with issue comments")).small().weak());
                    let current = self.state.issue_bot.clone();
                    for b in self.state.bot.profiles.iter().filter(|b| !b.name.trim().is_empty()) {
                        for (auto, label) in [(false, tr("drafts the answers")), (true, tr("answers by itself"))] {
                            let on = current.as_ref().is_some_and(|c| c.bot == b.id && c.auto == auto);
                            if ui.button(format!("{}{} · {label}", if on { "✓ " } else { "" }, b.name.trim())).clicked() {
                                issue_choice = Some(Some((b.id.clone(), auto)));
                                ui.close();
                            }
                        }
                    }
                    if current.is_some() && ui.button(tr("No bot")).clicked() {
                        issue_choice = Some(None);
                        ui.close();
                    }
                });
                if let Some(choice) = issue_choice {
                    self.set_issue_bot(choice);
                }
                if team_button.clicked() {
                    self.bot_editor = None;
                    self.contacts_open = false;
                    self.cli.open = false;
                    self.settings_open = false;
                    if active {
                        self.toggle_sidebar();
                    } else {
                        self.source_sidebar = false;
                        self.teams.open = true;
                        self.show_sidebar();
                    }
                }
            });
            // from the bottom up: the gear, then the account above it, spaced like the icons above
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.y = ACTIVITY_GAP;
                let on_account = self.account_page_open();
                if icons::activity_button(ui, Icon::Gear, tr("Settings (Cmd+,)"), self.settings_open && !on_account, &p).clicked() {
                    self.cli.open = false;
                    self.settings_open = !self.settings_open;
                }
                if self.account_button(ui, &p).clicked() {
                    self.cli.open = false;
                    if on_account {
                        self.cli.open = false;
                    self.settings_open = false;
                    } else {
                        self.open_settings_page("Account");
                    }
                }
                if icons::activity_button(ui, Icon::Phone, "手机端", self.mobile.visible, &p).clicked() {
                    self.mobile.start(self.account.session());
                }
            });
        });
        if self.mobile.visible {
            if !self.remote_ui.prompts.is_empty() { self.mobile = Default::default(); }
            else { self.mobile.show(ui.ctx(), self.account.session()); }
        }
    }

    pub(super) fn show_sidebar(&mut self) {
        self.sidebar_open = true;
        self.side_auto_folded = false;
    }

    pub(super) fn toggle_sidebar(&mut self) {
        self.sidebar_open = !self.sidebar_open;
        self.side_auto_folded = false;
    }

    pub(super) fn sidebar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        if !self.sidebar_open {
            return;
        }
        let p = theme::pal(ui);
        let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin { left: 10, right: 10, top: 8, bottom: 8 });
        let code = self.state.code_mode;
        let pane_w = if self.pane_open && !code && !self.pane_max && !self.source_diff_visible() { self.pane_w } else { 0.0 };
        let width = if code { self.code_w } else { self.side_w };
        let min_w = if code { EXPLORER_MIN } else { SIDE_MIN };
        let max_w = (ui.available_width() - CENTER_MIN - pane_w).clamp(min_w + 10.0, 520.0);
        let panel_id = if self.teams.open {
            "team_sidebar"
        } else if self.source_sidebar {
            "source_sidebar"
        } else if code {
            "code_sidebar"
        } else {
            "chat_sidebar"
        };
        let sidebar = egui::Panel::left((panel_id, self.side_gen))
            .resizable(true)
            .default_size(width)
            .size_range((min_w - 80.0)..=max_w)
            .frame(frame)
            .show(ui, |ui| {
                if self.source_sidebar {
                    ui.label(RichText::new(tr("Source control")).size(14.0).bold().color(p.weak));
                    ui.add_space(4.0);
                    self.source_body(ui);
                    return;
                }
                if self.teams.open {
                    self.teams.show(ui, self.account.session(), &self.state.projects, &self.avatar_tex, self.contacts_open);
                    if self.teams.take_book_request() {
                        // the address book in the main area; no team project is open behind it
                        self.contacts_open = !self.contacts_open;
                        self.teams.close_project();
                        self.direct.select(None);
                    }
                    return;
                }
                if code {
                    self.code_sidebar(ui, &p);
                    return;
                }
                if self.bot_sidebar || self.state.bot.active().is_some() {
                    ui.add_enabled_ui(self.bot_editor.is_none(), |ui| self.bot_list(ui));
                    return;
                }
                let has_connection = self.connection_for_new().is_some();
                if !has_connection && ui.link(tr("Add a connection to begin")).clicked() {
                    self.open_settings_page("Connections");
                }
                self.search_box(ui, &p, tr("Search threads"));
                ui.add_space(8.0);
                self.thread_list(ui, actions, &p, has_connection);
            });
        let width = sidebar.response.rect.width();
        if width < min_w {
            self.toggle_sidebar();
            self.side_gen += 1;
        } else if code {
            self.code_w = width;
        } else {
            self.side_w = width;
        }
    }

    /// The thread search box, with a cross that clears it.
    pub(super) fn search_box(&mut self, ui: &mut egui::Ui, p: &theme::Palette, hint: &str) {
        let search = crate::theme::input_with(ui, egui::TextEdit::singleline(&mut self.draft.search).hint_text(hint).desired_width(f32::INFINITY), Margin { left: 32, right: 28, top: 8, bottom: 8 });
        icons::paint(ui.painter(), Icon::Search, egui::Rect::from_center_size(egui::pos2(search.rect.left() + 17.0, search.rect.center().y), egui::vec2(16.0, 16.0)), p.weak);
        if !self.draft.search.is_empty() {
            let x = egui::Rect::from_center_size(egui::pos2(search.rect.right() - 16.0, search.rect.center().y), egui::vec2(20.0, 20.0));
            let r = ui.interact(x, ui.make_persistent_id("search_clear"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            icons::paint(ui.painter(), Icon::Close, x, if r.hovered() { p.text } else { p.weak });
            if r.clicked() {
                self.draft.search.clear();
            }
        }
    }

    /// The threads: loose chats, then each project with its threads, filtered by the search.
    fn thread_list(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, p: &theme::Palette, has_connection: bool) {
        let needle = self.draft.search.trim().to_lowercase();
        self.teams.sync_contact_pictures(ui.ctx(), &self.direct.contacts);
        let actions_before = actions.len();
        // the people of the teams to talk to: their rows come first under "Chats"
        let people: Vec<(u64, String, Option<egui::Image<'static>>, usize, String, u64)> = self.direct.contacts.iter()
            .filter(|c| needle.is_empty() || c.name.to_lowercase().contains(&needle) || self.state.contact_notes.iter().any(|n| n.user == c.id && (n.remark.to_lowercase().contains(&needle) || n.aliases.iter().any(|a| a.to_lowercase().contains(&needle)))))
            .map(|c| (c.id, self.state.contact_notes.iter().find(|n| n.user == c.id && !n.remark.is_empty()).map_or_else(|| c.name.clone(), |n| n.remark.clone()), c.picture.as_deref().and_then(|url| self.teams.contact_picture(url)), c.unread, c.preview.lines().next().unwrap_or("团队成员").to_string(), c.at))
            .collect();
        let peer = self.direct.peer;
        let mut picked = None;
        let mut dm_choice: Option<(u64, Option<(String, bool)>)> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(ui.available_height()).show(ui, |ui| {
            // keep the rows clear of the scroll bar, which floats over the right edge
            ui.set_max_width((ui.available_width() - 12.0).max(0.0));
            // the user's other computers, above the teams
            self.devices_group(ui, actions, p, &needle);
            // while a person is open, no thread is the open one
            let selected_id = if peer.is_some() { None } else { self.state.selected.clone() };
            // the people of the teams: their own section above the chats
            if !people.is_empty() {
                // the folded state lives in the saved state: bring the header to it once, then follow the header
                let synced = ui.make_persistent_id("teams_synced");
                if !ui.data(|d| d.get_temp::<bool>(synced).unwrap_or(false)) {
                    let mut st = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), ui.make_persistent_id(("section", "teams")), true);
                    st.set_open(!self.state.teams_folded);
                    st.store(ui.ctx());
                    ui.data_mut(|d| d.insert_temp(synced, true));
                }
                let (mut team_fold, _) = section_head(ui, p, "teams", tr("Teams"), None);
                if team_fold.is_open() == self.state.teams_folded {
                    self.state.teams_folded = !team_fold.is_open();
                    self.dirty = true;
                }
                team_fold.show_body_unindented(ui, |ui| {
                for (n, (id, name, face, unread, preview, at)) in people.iter().enumerate() {
                    let card = ChatCard { face: face.clone(), name, preview, timestamp: *at, unread: *unread, selected: peer == Some(*id), last: n + 1 == people.len() };
                    let row = ui.push_id(("team_chat", id), |ui| chat_card(ui, card)).inner;
                    let helper = self.state.dm_bots.iter().find(|d| d.peer == *id).cloned();
                    let bots: Vec<(String, String)> = self.state.bot.profiles.iter().filter(|b| !b.name.trim().is_empty()).map(|b| (b.id.clone(), b.name.trim().to_string())).collect();
                    row.context_menu(|ui| {
                        ui.label(egui::RichText::new(tr("A bot helps with this chat")).small().weak());
                        for (bot, name) in &bots {
                            for (auto, label) in [(false, tr("drafts the answers")), (true, tr("answers by itself"))] {
                                let on = helper.as_ref().is_some_and(|h| &h.bot == bot && h.auto == auto);
                                if ui.button(format!("{}{name} · {label}", if on { "✓ " } else { "" })).clicked() {
                                    dm_choice = Some((*id, Some((bot.clone(), auto))));
                                    ui.close();
                                }
                            }
                        }
                        if helper.is_some() && ui.button(tr("No bot")).clicked() {
                            dm_choice = Some((*id, None));
                            ui.close();
                        }
                    });
                    if row.clicked() {
                        picked = Some(*id);
                    }
                }
                });
                ui.add_space(6.0);
            }
            // loose chats
            let (mut fold, add) = section_head(ui, p, "chats", tr("Chats"), Some(tr("New thread")));
            if add {
                if has_connection {
                    actions.push(Action::NewThreadIn(None));
                    fold.set_open(true);
                } else {
                    self.open_settings_page("Connections");
                }
            }
            let chats: Vec<_> = self.state.threads.iter().filter(|t| self.state.visible_thread(t) && thread_matches(&self.state.threads, t, &None, &needle)).rev().collect();
            fold.show_body_unindented(ui, |ui| {
                thread_rows(ui, &chats, &self.state, &needle, actions, selected_id.as_deref(), p);
            });
            ui.add_space(6.0);
            self.projects_section(ui, actions, p, &needle, selected_id.as_deref(), has_connection);
        });
        if let Some((peer, choice)) = dm_choice {
            self.set_dm_bot(peer, choice);
        }
        if let Some(id) = picked {
            self.direct.select(Some(id));
            ui.ctx().request_repaint();
        } else if actions.len() > actions_before {
            // a thread was opened, or a new one begun: the conversation with a person gives way to it
            self.direct.select(None);
        }
    }

    /// The "Projects" section: a folder row each, its threads underneath.
    fn projects_section(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, p: &theme::Palette, needle: &str, selected_id: Option<&str>, has_connection: bool) {
        // projects: a folder row each, its threads underneath
        let (mut fold, add) = section_head(ui, p, "projects", tr("Projects"), Some(tr("Create project")));
        if add {
            self.adding_project = true;
        }
        let mut projects: Vec<(String, String, bool)> = self.state.projects.iter().map(|p| (p.id.clone(), p.name.clone(), p.pinned)).collect();
        projects.sort_by_key(|p| !p.2); // pinned first, otherwise as added
        fold.show_body_unindented(ui, |ui| {
            for (id, name, pinned) in projects {
                let pid = Some(id.clone());
                let threads: Vec<_> = self.state.threads.iter().filter(|t| self.state.visible_thread(t) && thread_matches(&self.state.threads, t, &pid, needle)).rev().collect();
                if threads.is_empty() && !needle.is_empty() {
                    continue;
                }
                let mut open = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), ui.make_persistent_id(("group", &pid)), true);
                let (row, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                if resp.hovered() {
                    ui.painter().rect_filled(row, 8.0, p.bubble.gamma_multiply(0.55));
                }
                if resp.clicked() {
                    // a project with no conversation has nothing to unfold: it opens the start page instead
                    if self.state.threads.iter().any(|t| self.state.visible_thread(t) && t.project.as_deref() == Some(id.as_str())) {
                        open.toggle(ui);
                    } else {
                        actions.push(Action::StartIn(id.clone()));
                    }
                }
                let is_open = open.is_open();
                let icon = if is_open { Icon::FolderOpen } else { Icon::Folder };
                icons::paint(ui.painter(), icon, egui::Rect::from_center_size(egui::pos2(row.left() + 18.0, row.center().y), egui::vec2(18.0, 18.0)), p.weak);
                ui.painter().text(egui::pos2(row.left() + 40.0, row.center().y), egui::Align2::LEFT_CENTER, &name, egui::FontId::proportional(15.0), p.text);
                // Hovering the row reveals a button to start a thread in this project.
                if has_connection && ui.rect_contains_pointer(row) {
                    let b = egui::Rect::from_center_size(egui::pos2(row.right() - 14.0, row.center().y), egui::vec2(22.0, 22.0));
                    let r = ui.interact(b, ui.make_persistent_id(("group_add", &pid)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).tip(tr("New thread"));
                    if r.hovered() {
                        ui.painter().rect_filled(b, 6.0, p.bubble);
                    }
                    icons::paint(ui.painter(), Icon::Plus, egui::Rect::from_center_size(b.center(), egui::vec2(14.0, 14.0)), if r.hovered() { p.text } else { p.weak });
                    if r.clicked() {
                        actions.push(Action::NewThreadIn(pid.clone()));
                    }
                }
                resp.context_menu(|ui| {
                    ui.set_width(200.0);
                    if menu_row(ui, Icon::Pin, if pinned { tr("Unpin") } else { tr("Pin") }, p) {
                        actions.push(Action::PinProject(id.clone()));
                        ui.close();
                    }
                    if menu_row(ui, Icon::Gear, tr("Edit"), p) {
                        actions.push(Action::EditProject(id.clone()));
                        ui.close();
                    }
                    ui.separator();
                    if menu_row(ui, Icon::FolderOpen, tr("Show in Finder"), p) {
                        actions.push(Action::RevealProject(id.clone()));
                        ui.close();
                    }
                    ui.separator();
                    if menu_row(ui, Icon::Close, tr("Remove project"), p) {
                        actions.push(Action::RemoveProject(id.clone()));
                        ui.close();
                    }
                });
                open.store(ui.ctx());
                // the branch under the folder mark, shown while a thread of the project is hovered
                let guide_x = row.left() + 18.0;
                let painter = ui.painter().clone();
                // the rows start a little to the right of the line, so that it never touches their highlight
                ui.scope(|ui| {
                    ui.spacing_mut().indent = PROJECT_INDENT;
                    open.show_body_indented(&resp, ui, |ui| {
                        let top = ui.next_widget_position().y;
                        let (hovered, rows) = thread_rows(ui, &threads, &self.state, needle, actions, selected_id, p);
                        if hovered {
                            paint_branch(&painter, guide_x, top, &rows, p);
                        }
                    });
                });
            }
        });
    }

    /// The project whose folder code mode shows: the chosen one, else the open thread's, else the first.
    pub(super) fn code_project(&mut self) -> Option<crate::model::Project> {
        let valid = |id: &String| self.state.project(id).is_some();
        let id = self.code.project.clone().filter(valid).or_else(|| self.state.selected.as_ref().and_then(|t| self.state.thread(t)).and_then(|t| t.project.clone()).filter(valid)).or_else(|| self.state.projects.first().map(|p| p.id.clone()));
        self.code.set_project(id.clone());
        id.and_then(|id| self.state.project(&id).cloned())
    }

    /// Moves paths from the explorer's "Add file to chat" action into the composer.
    pub(super) fn take_code_chat_refs(&mut self) {
        let refs = std::mem::take(&mut self.code.chat_refs);
        if !refs.is_empty() {
            for f in refs {
                if !self.draft.files.contains(&f) {
                    self.draft.files.push(f);
                }
            }
            self.focus_box = true;
            self.code.file_front = false;
        }
    }

    /// The project and its files: the explorer in code mode.
    fn code_sidebar(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let project = self.code_project();
        ui.horizontal(|ui| {
            ui.set_height(30.0);
            ui.spacing_mut().item_spacing.x = 3.0;
            let searching = self.code.search_open();
            ui.label(RichText::new(if searching { tr("Search") } else { tr("Explorer") }).size(14.0).bold().color(p.weak));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icons::button(ui, Icon::Search, tr("Find in files"), searching, p).clicked() {
                    self.code.set_search_open(!searching);
                }
                if searching {
                    // right to left: re-run, clear, collapse all
                    if icons::button(ui, Icon::Refresh, tr("Refresh"), false, p).clicked() {
                        let ctx = ui.ctx().clone();
                        self.code.search_rerun(&ctx);
                    }
                    if icons::button(ui, Icon::Close, tr("Clear results"), false, p).clicked() {
                        self.code.search_clear();
                    }
                    if icons::button(ui, Icon::Shrink, tr("Collapse all"), false, p).clicked() {
                        self.code.search_fold_all();
                    }
                    return;
                }
                if icons::button(ui, Icon::Refresh, tr("Refresh"), false, p).clicked() {
                    self.code.refresh();
                    self.scm.refresh();
                }
                if let Some(pr) = &project {
                    let root = std::path::PathBuf::from(&pr.path);
                    if icons::button(ui, Icon::FolderPlus, tr("New folder"), false, p).clicked() {
                        self.code.begin(crate::code::FileOp::NewDir(root.clone()));
                    }
                    if icons::button(ui, Icon::FilePlus, tr("New file"), false, p).clicked() {
                        self.code.begin(crate::code::FileOp::NewFile(root));
                    }
                }
            });
        });
        ui.add_space(4.0);
        if self.code.search_open() {
            match &project {
                Some(pr) => {
                    let roots: Vec<std::path::PathBuf> = pr.roots().into_iter().map(std::path::PathBuf::from).collect();
                    self.code.search_panel(ui, &roots, p);
                }
                None => {
                    ui.label(RichText::new(tr("Add a project to browse its files.")).color(p.weak));
                }
            }
            return;
        }
        // which project's folder
        let name = project.as_ref().map(|p| p.name.clone()).unwrap_or_else(|| tr("No project").to_string());
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        ui.painter().rect(rect, 9.0, if resp.hovered() { p.bubble } else { p.card }, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
        icons::paint(ui.painter(), Icon::Folder, egui::Rect::from_center_size(rect.left_center() + egui::vec2(16.0, 0.0), egui::vec2(16.0, 16.0)), p.accent);
        ui.painter().text(rect.left_center() + egui::vec2(32.0, 0.0), egui::Align2::LEFT_CENTER, &name, egui::FontId::proportional(14.0), p.text);
        icons::paint(ui.painter(), Icon::ChevronDown, egui::Rect::from_center_size(rect.right_center() - egui::vec2(16.0, 0.0), egui::vec2(14.0, 14.0)), p.weak);
        let mut pick = None;
        let mut add = false;
        egui::Popup::menu(&resp).align(egui::RectAlign::BOTTOM_START).show(|ui| {
            ui.set_width(240.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add_space(4.0);
            for pr in &self.state.projects {
                if menu_row_checked(ui, Icon::Folder, &pr.name, project.as_ref().is_some_and(|c| c.id == pr.id), p) {
                    pick = Some(pr.id.clone());
                    ui.close();
                }
            }
            ui.add_space(2.0);
            ui.separator();
            ui.add_space(2.0);
            if menu_row(ui, Icon::FolderPlus, tr("Add project…"), p) {
                add = true;
                ui.close();
            }
            ui.add_space(4.0);
        });
        if let Some(id) = pick {
            self.code.set_project(Some(id.clone()));
            self.code.project = Some(id);
        }
        if add {
            self.adding_project = true;
        }
        ui.add_space(8.0);
        self.scm.set_dirs(project.as_ref().map(|pr| pr.roots().into_iter().map(std::path::PathBuf::from).collect()).unwrap_or_default());
        match &project {
            Some(pr) => {
                let roots: Vec<std::path::PathBuf> = pr.roots().into_iter().map(std::path::PathBuf::from).collect();
                let ctx = ui.ctx().clone();
                self.scm.poll(&ctx);
                let scm = &self.scm;
                ui.allocate_ui(egui::vec2(ui.available_width(), ui.available_height().max(60.0)), |ui| self.code.explorer(ui, &roots, scm, p));
            }
            None => {
                ui.label(RichText::new(tr("Add a project to browse its files.")).color(p.weak));
            }
        }
    }

    /// The connected agent that predicts code: the open thread's if it is live, else a live one of the
    /// code project, else any live one.
    fn completion_thread(&self) -> Option<String> {
        let live = |t: &&crate::model::Thread| t.live;
        let project = self.code.project.clone();
        self.state.selected.as_ref().and_then(|id| self.state.thread(id)).filter(|t| t.live && (project.is_none() || t.project == project)).map(|t| t.id.clone())
            .or_else(|| self.state.threads.iter().filter(live).find(|t| project.is_some() && t.project == project).map(|t| t.id.clone()))
            .or_else(|| self.state.threads.iter().find(live).map(|t| t.id.clone()))
    }

    /// Code mode, centre: the editor.
    pub(super) fn code_panel(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let p = theme::pal(ui);
        if self.code.tabs.is_empty() {
            self.code.file_front = false;
        }
        // the open files as tabs at the top of the main window (not in the window's top bar, which is for dragging it)
        if !self.code.tabs.is_empty() {
            let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin::symmetric(8, 0));
            egui::Panel::top("code_tabs").exact_size(BAR_HEIGHT).frame(frame).show_separator_line(false).show(ui, |ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| self.code.tab_strip(ui, &p));
            });
        }
        if self.code.has_prompt() {
            let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin { left: 14, right: 14, top: 6, bottom: 4 });
            egui::Panel::top("code_close").frame(frame).show_separator_line(false).show(ui, |ui| self.code.close_prompt(ui, &p));
        }
        if !self.code.file_front {
            self.main_panel(ui, actions);
            self.code.dialogs(ui.ctx(), &p);
            return;
        }
        let roots: Vec<std::path::PathBuf> = self.code_project().map(|pr| pr.roots().into_iter().map(std::path::PathBuf::from).collect()).unwrap_or_default();
        let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin { left: 14, right: 14, top: 4, bottom: 8 });
        let thread = if self.state.inline_suggest { self.completion_thread() } else { None };
        self.code.inline_on = thread.is_some();
        egui::CentralPanel::default().frame(frame).show(ui, |ui| self.code.editor(ui, &roots, &p));
        if let (Some(thread), Some(r)) = (thread, self.code.completion_req.take()) {
            self.backend.send(Cmd::Complete { thread, id: r.id, name: r.name, lang: r.lang, prefix: r.prefix, suffix: r.suffix });
        }
        // "Add to chat": the code goes into the message box and the conversation comes to the front
        if let Some(piece) = self.code.to_chat.take() {
            self.insert_code_into_chat(piece);
            self.code.file_front = false;
        }
        self.code.dialogs(ui.ctx(), &p);
    }
}

/// Whether a thread of `project` belongs in the list for this search (empty: all of them). Sub-threads
/// are listed under their thread, which is found by a sub-thread that matches too.
pub(super) fn thread_matches(all: &[crate::model::Thread], t: &crate::model::Thread, project: &Option<String>, needle: &str) -> bool {
    let named = |t: &crate::model::Thread| t.title.to_lowercase().contains(needle);
    !t.start && t.remote.is_none() && t.parent.is_none() && t.project == *project && (needle.is_empty() || named(t) || all.iter().any(|c| c.parent.as_deref() == Some(t.id.as_str()) && named(c)))
}

/// How far the threads of a project are indented: past the guide line under its folder mark (18 in)
/// with room to spare.
const PROJECT_INDENT: f32 = 27.0;
/// Where the mark of a thread is centred, from the left of its row.
const GUIDE_X: f32 = 19.0;
/// How far its sub-threads are indented: past the guide line with room to spare.
const SUB_INDENT: f32 = GUIDE_X + 8.0;

/// A row for each thread, led by its agent's mark, with its sub-threads indented below it: select on a
/// click, delete from the trash icon or the context menu. Returns whether the pointer is over one of the
/// rows (a sub-thread's too), and where the rows of the threads themselves are.
pub(super) fn thread_rows(ui: &mut egui::Ui, threads: &[&crate::model::Thread], state: &crate::model::State, needle: &str, actions: &mut Vec<Action>, selected_id: Option<&str>, p: &theme::Palette) -> (bool, Vec<egui::Rect>) {
    let mut any_hovered = false;
    let mut rows = Vec::new();
    for t in threads {
        // a search that found the thread by its name shows all of its sub-threads, else the ones it found
        let parent_named = !needle.is_empty() && t.title.to_lowercase().contains(needle);
        let children: Vec<_> = state.children_of(&t.id).filter(|c| needle.is_empty() || parent_named || c.title.to_lowercase().contains(needle)).collect();
        // folded away by the arrow of the row (not while searching: what was found is shown)
        let fold_id = ui.make_persistent_id(("sub_threads_open", &t.id));
        let open = !needle.is_empty() || ui.data(|d| d.get_temp::<bool>(fold_id)).unwrap_or(true);
        let (hovered, row, toggled) = thread_row(ui, t, (!children.is_empty()).then_some(open), state, actions, selected_id, p);
        if toggled {
            ui.data_mut(|d| d.insert_temp(fold_id, !open));
        }
        any_hovered |= hovered;
        rows.push(row);
        if !children.is_empty() && open {
            // the branch under the mark of the thread, shown while one of its sub-threads is hovered
            let painter = ui.painter().clone();
            let mut sub_rows = Vec::new();
            let mut sub_hovered = false;
            // the rows start to the right of the line (the mark of the thread is `GUIDE_X` in), so the
            // line runs beside their highlight and never under it
            ui.scope(|ui| {
                ui.spacing_mut().indent = SUB_INDENT;
                ui.indent(("sub_threads", &t.id), |ui| {
                    for c in children {
                        let (hovered, rect, _) = thread_row(ui, c, None, state, actions, selected_id, p);
                        sub_hovered |= hovered;
                        sub_rows.push(rect);
                    }
                });
            });
            if sub_hovered {
                paint_branch(&painter, row.left() + GUIDE_X, row.bottom(), &sub_rows, p);
            }
            any_hovered |= sub_hovered;
        }
    }
    (any_hovered, rows)
}

/// A tree branch: a line down at `x` from `top` to the middle of the last of `rows`, and a right angle
/// out of it into each row, stopping just short of the row's highlight.
fn paint_branch(painter: &egui::Painter, x: f32, top: f32, rows: &[egui::Rect], p: &theme::Palette) {
    let Some(last) = rows.last() else { return };
    let stroke = egui::Stroke::new(1.0, p.weak.gamma_multiply(0.35));
    painter.vline(x, top..=last.center().y, stroke);
    for r in rows {
        painter.hline(x..=(r.left() - 2.0), r.center().y, stroke);
    }
}

/// The mark of the agent a thread talks to. A copy of another device's thread has no connection here: the
/// device said what the agent is.
pub(super) fn thread_brand(state: &crate::model::State, t: &crate::model::Thread) -> Option<icons::Brand> {
    match &t.remote {
        Some(r) => Some(icons::Brand::detect(&[r.view.agent_kind.as_str(), r.view.agent.as_str()])),
        None => state.connection(&t.connection).map(|c| icons::Brand::detect(&[c.agent.as_str(), c.name.as_str()])),
    }
}

/// One thread's row; `fold` is whether its sub-threads are shown, when it has some. Returns whether the
/// pointer is over it, where the row is, and whether the fold arrow was clicked.
fn thread_row(ui: &mut egui::Ui, t: &crate::model::Thread, fold: Option<bool>, state: &crate::model::State, actions: &mut Vec<Action>, selected_id: Option<&str>, p: &theme::Palette) -> (bool, egui::Rect, bool) {
    let selected = selected_id == Some(t.id.as_str());
    let brand = thread_brand(state, t);
    let title = if t.title.is_empty() { tr("New thread").to_string() } else { t.title.clone() };
    let (resp, hit) = list_row(ui, selected, &title, brand, RowOpts { busy: t.busy || t.connecting, deletable: t.remote.as_ref().is_none_or(|r| r.view.can_edit), fold }, p);
    // egui keeps the last interaction position for the frame the pointer leaves
    let (hovered, rect) = (resp.hovered() && ui.input(|i| i.pointer.has_pointer()), resp.rect);
    match hit {
        Some(RowHit::Delete) => actions.push(Action::DeleteThread(t.id.clone())),
        Some(RowHit::Row) => actions.push(Action::Select(t.id.clone())),
        Some(RowHit::Fold) | None => {}
    }
    resp.context_menu(|ui| {
        theme::menu_look(ui);
        if ui.button(tr("Export conversation")).clicked() {
            ui.ctx().copy_text(thread_markdown(t));
            ui.close();
        }
        if t.remote.as_ref().is_some_and(|r| r.view.can_edit) && ui.button(tr("Rename")).clicked() {
            actions.push(Action::RenameRemoteThread(t.id.clone()));
            ui.close();
        }
        if t.remote.as_ref().is_none_or(|r| r.view.can_edit) && ui.button(tr("Delete thread")).clicked() {
            actions.push(Action::DeleteThread(t.id.clone()));
            ui.close();
        }
    });
    // the bots that took part: a small line each under the thread, with the face, the name and what it did
    let bots = state.bot_participants(&t.id);
    if t.bot_id.is_none() && !bots.is_empty() {
        for (name, avatar, working, id) in bots {
            let brief = if working { tr("Working…").to_string() } else { state.bot_brief(&t.id, &id) };
            let line = ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.add_space(30.0);
                ui.add(bot_image(ui, avatar, 14.0).corner_radius(4.0));
                let ink = if working { p.accent } else { p.text };
                ui.label(egui::RichText::new(&name).size(11.0).bold().color(ink));
                if !brief.is_empty() {
                    ui.add(egui::Label::new(egui::RichText::new(brief).size(11.0).color(p.weak.gamma_multiply(0.85))).truncate());
                }
            });
            if working {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
            }
            let _ = line;
        }
    }
    (hovered, rect, hit == Some(RowHit::Fold))
}
