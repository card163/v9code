//! The conversation column: the page without a thread, the message box floating over the list,
//! the list itself (see `messages`), the right-click menu of a message and files added to the box.

use super::*;
use crate::model::Thread;

/// The widest the conversation and the message box grow.
const COLUMN: f32 = 760.0;

impl App {
    pub(super) fn main_panel(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let gutter = (ui.available_width() * 0.02).clamp(8.0, 16.0).round() as i8;
        let p = theme::pal(ui);
        let selected = self.state.selected.clone().filter(|s| self.state.thread(s).is_some());
        let Some(id) = selected else {
            self.start_page(ui, "", actions, &p, gutter);
            return;
        };
        // the thread behind the start page shows as the page, until a message makes it a conversation
        if self.state.thread(&id).is_some_and(|t| t.start) {
            self.start_page(ui, &id, actions, &p, gutter);
            return;
        }

        // the box floats over the bottom of the conversation, which scrolls behind it
        let avail = ui.available_rect_before_wrap();
        let col = (avail.width() - 2.0 * f32::from(gutter)).clamp(200.0, COLUMN);
        self.floating_composer(ui, &id, actions, &p, avail, col);

        let stick = std::mem::take(&mut self.scroll_down);
        let jump_y = self.jump_offset(ui.ctx(), &id);
        let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin::symmetric(gutter, 8));
        let mut open_bot: Option<String> = None;
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            let Some(t) = self.state.thread(&id) else { return };
            let width = ui.available_width();
            let (stuck, live_from) = self.live_window(ui, &id, t, col);
            // the project folder, where an agent's relative file names point
            let root: std::path::PathBuf = self.state.thread(&id).and_then(|t| t.project.clone()).and_then(|p| self.state.project(&p).map(|p| std::path::PathBuf::from(&p.path))).unwrap_or_else(|| std::path::PathBuf::from(crate::local::chat_dir()));
            ui.ctx().data_mut(|d| d.insert_temp(ui_key(("root", id.clone())), root));
            // the bots in the conversation float over its top, the messages passing behind them
            let mut bots = self.state.bot_participants(&id);
            // the conversation of a bot has a bar of its own on top (face, name, the state at the right); the floating
            // faces are for the other bots that take part
            let own = self.state.thread_bot(&id).map(|b| (b.id.clone(), b.name.trim().to_string(), b.avatar));
            if let Some((own_id, name, avatar)) = &own {
                bot_bar(ui, &p, name, *avatar, t);
                bots.retain(|b| b.3 != *own_id);
            }
            let strip = egui::Rect::from_min_size(ui.cursor().min - egui::vec2(0.0, 6.0), egui::vec2(ui.available_width(), STRIP_H));
            let top = if bots.is_empty() { 0.0 } else { STRIP_H };
            self.chat_stats = ChatStats::default();
            let area = egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true);
            // "jump to latest": scroll to the end of the content (an enormous offset breaks the layout maths)
            let jump = std::mem::take(&mut self.jump_bottom);
            let press = self.secondary_pos.take().or_else(|| ui.input(|i| i.pointer.secondary_pressed().then(|| i.pointer.interact_pos()).flatten()));
            file_menu::publish_press(ui.ctx(), press);
            // who speaks in the conversation: the bots, and the one this conversation belongs to
            let faces = BotFaces { all: self.state.bot.profiles.iter().map(|b| (b.name.trim().to_string(), b.avatar)).collect(), own: self.state.thread_bot(&id).map(|b| b.name.trim().to_string()) };
            ui.ctx().data_mut(|d| d.insert_temp(ui_key("bot-faces"), faces));
            let mut list = MessageList {
                thread: t,
                id: &id,
                p: &p,
                undone: &self.undone,
                heights: &mut self.heights,
                stats: &mut self.chat_stats,
                col: width.min(COLUMN),
                stuck,
                live_from,
                estimate_cold: self.estimate_cold,
                press,
                editing: self.editing.take(),
                opened: None,
                pending: Vec::new(),
                origin: 0.0,
                marks: Vec::new(),
            };
            let room = 24.0 + self.composer_h;
            let out = area.show(ui, |ui| {
                ui.set_width(width);
                // the outline asked to go to a message: its place (from the content's top) is scrolled to the top of the view.
                // An explicit scroll, so that the view leaves the end it sticks to.
                if let Some(y) = jump_y {
                    let origin = ui.cursor().min;
                    ui.scroll_to_rect(egui::Rect::from_min_size(egui::pos2(origin.x, origin.y + y + if top > 0.0 { 8.0 } else { 0.0 }), egui::vec2(1.0, 1.0)), Some(egui::Align::TOP));
                }
                if stick {
                    ui.ctx().request_repaint();
                }
                let col = width.min(COLUMN);
                ui.vertical_centered(|ui| {
                    ui.allocate_ui_with_layout(egui::vec2(col, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.add_space(8.0 + top);
                        list.show(ui, actions);
                        // room for the floating box
                        ui.add_space(room);
                        if jump {
                            ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                        }
                    });
                });
            });
            let (editing, opened, marks) = (list.editing, list.opened, std::mem::take(&mut list.marks));
            self.chat_marks = (id.clone(), marks);
            self.chat_rect = Some(out.inner_rect);
            self.chat_view = Some(ChatView { thread: id.clone(), offset: out.state.clamped_offset().y, content: out.content_size.y, view: out.inner_rect.height() });
            self.editing = editing;
            if opened.is_some() {
                self.ctx_menu = opened;
            }
            self.message_menu(ui.ctx(), ui.make_persistent_id("message_menu"), &p, actions);
            self.message_rail(ui, &id, out.inner_rect, col, &p);
            // away from the end of a long conversation: a way back
            let away = out.content_size.y - (out.state.unclamped_offset().y + out.inner_rect.height()) > 80.0;
            if away {
                self.jump_button(ui, out.inner_rect, &p);
            }
            // drawn last, so that it is on top of the messages and takes the clicks
            let greet: Vec<(String, f32)> = self.greet.iter().map(|(b, t)| (b.clone(), t.elapsed().as_secs_f32())).collect();
            let residents = self.state.thread(&id).map(|t| t.residents.clone()).unwrap_or_default();
            ui.ctx().data_mut(|d| d.insert_temp(ui_key("bot-residents"), residents));
            open_bot = participants_strip(ui, &bots, &greet, &p, strip);
        });
        if let Some((bot, stay)) = ui.ctx().data_mut(|d| d.remove_temp::<(String, bool)>(ui_key("bot-resident-toggle"))) {
            self.set_resident(&id, &bot, stay);
        }
        // a face at the top was clicked: that bot's own conversation
        if let Some(bot) = open_bot {
            if let Some(index) = self.state.bot.profiles.iter().position(|b| b.id == bot) {
                let thread = self.state.bot_thread(&bot);
                self.open_bot(index, thread);
            }
        }
    }

    /// No thread open: the start page. The message box sits right under the greeting, with where to work
    /// below it (the project and the connection); without a connection it asks for one.
    fn start_page(&mut self, ui: &mut egui::Ui, id: &str, actions: &mut Vec<Action>, p: &theme::Palette, gutter: i8) {
        let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin::symmetric(gutter, 10));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            let col = ui.available_width().min(COLUMN);
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() / 3.0 - 50.0).max(20.0));
                ui.label(RichText::new(tr("What should we build?")).size(30.0));
                ui.add_space(18.0);
                if self.state.connections.is_empty() {
                    ui.label(RichText::new(tr("Add a connection first: the proxy address and its access token.")).color(p.weak));
                    ui.add_space(8.0);
                    if primary_button(ui, tr("Add a connection"), true, p) {
                        self.open_settings_page("Connections");
                    }
                    return;
                }
                ui.allocate_ui_with_layout(egui::vec2(col, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| self.composer(ui, id, actions, p));
            });
        });
    }

    /// The message box of thread `id`, floating over the bottom of `avail` (a fade from the
    /// background under it). Remembers its height, which the list leaves room for.
    fn floating_composer(&mut self, ui: &mut egui::Ui, id: &str, actions: &mut Vec<Action>, p: &theme::Palette, avail: egui::Rect, col: f32) {
        let fade_h = self.composer_h + 46.0;
        {
            let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Background, egui::Id::NULL.with("composer_fade")));
            let (top, mid, bottom) = (avail.bottom() - fade_h, avail.bottom() - self.composer_h * 0.55, avail.bottom());
            let mut mesh = egui::Mesh::default();
            let clear = p.bg.gamma_multiply(0.0);
            for (y, c) in [(top, clear), (mid, p.bg), (bottom, p.bg)] {
                mesh.colored_vertex(egui::pos2(avail.left(), y), c);
                mesh.colored_vertex(egui::pos2(avail.right(), y), c);
            }
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(1, 2, 3);
            mesh.add_triangle(2, 3, 4);
            mesh.add_triangle(3, 4, 5);
            painter.add(egui::Shape::mesh(mesh));
        }
        let floating = egui::Area::new(egui::Id::NULL.with("composer_float"))
            .order(egui::Order::Middle)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(egui::pos2(avail.center().x - col / 2.0, avail.bottom() - 10.0))
            .show(ui.ctx(), |ui| {
                ui.set_width(col);
                // Include the question in composer_h so the message list reserves its space.
                if !self.question_card(ui, id, p, avail.height()) {
                    self.composer(ui, id, actions, p);
                }
            });
        self.composer_h = floating.response.rect.height() + 10.0;
    }

    /// Whether the view follows the end of the conversation, and, if so, which message is the
    /// first one laid out for real. At the end of the conversation (as a thread is opened) what
    /// is far above is not laid out: it is a gap of guessed height until it is measured, a few
    /// messages a frame. The view follows the end, so heights changing up there move nothing
    /// that is on screen.
    fn live_window(&self, ui: &egui::Ui, id: &str, t: &Thread, col: f32) -> (bool, usize) {
        let stuck = self.chat_view.as_ref().filter(|v| v.thread == id).is_none_or(|v| v.offset + v.view >= v.content - 8.0);
        let live_from = if stuck && self.estimate_cold {
            let known = |i: usize| match &t.items[i] {
                Item::User(s) | Item::Agent(s) => self.heights.get(&height_key(id, i)).filter(|(l, ..)| *l == s.len()).map(|(_, _, h)| *h),
                _ => None,
            };
            let (mut sum, mut i) = (0.0, t.items.len());
            while i > 0 && sum < ui.available_height() + 2.0 * BAND {
                i -= 1;
                sum += known(i).unwrap_or_else(|| estimate_height(&t.items[i], col));
            }
            i
        } else {
            0
        };
        (stuck, live_from)
    }

    /// The round button above the box that scrolls a long conversation back to its end.
    fn jump_button(&mut self, ui: &mut egui::Ui, view: egui::Rect, p: &theme::Palette) {
        let c = egui::pos2(view.center().x, view.bottom() - self.composer_h - 22.0);
        egui::Area::new(ui.make_persistent_id("jump_bottom")).fixed_pos(c - egui::vec2(16.0, 16.0)).order(egui::Order::Foreground).show(ui.ctx(), |ui| {
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::click());
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).tip(tr("Jump to latest"));
            ui.painter().circle(rect.center(), 16.0, if resp.hovered() { p.bubble } else { p.card }, egui::Stroke::new(1.0, p.line));
            icons::paint(ui.painter(), Icon::ArrowDown, rect, p.text);
            if resp.clicked() {
                self.jump_bottom = true;
                ui.ctx().request_repaint();
            }
        });
    }

    /// The right-click menu of a message: copy what is selected, the message, or its markdown.
    fn message_menu(&mut self, ctx: &egui::Context, id: egui::Id, p: &theme::Palette, actions: &mut Vec<Action>) {
        let Some(menu) = &self.ctx_menu else { return };
        let mut done = false;
        let mut copy: Option<String> = None;
        let frame = egui::Frame::menu(&ctx.global_style());
        let resp = egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(menu.pos).constrain(true).show(ctx, |ui| {
            frame.show(ui, |ui| {
                ui.set_width(250.0);
                ui.spacing_mut().item_spacing.y = 2.0;
                let row = |ui: &mut egui::Ui, text: &str, hint: &str, enabled: bool| -> bool { menu_text_row(ui, text, hint, enabled, p) };
                let hint = if cfg!(target_os = "macos") { "⌘C" } else { "Ctrl+C" };
                // the selection already went to the clipboard when the menu opened
                if row(ui, tr("Copy"), hint, menu.selection) {
                    done = true;
                }
                ui.separator();
                if row(ui, tr("Copy message"), "", true) {
                    copy = Some(menu.plain.clone());
                }
                if row(ui, tr("Copy message as Markdown"), "", true) {
                    copy = Some(menu.markdown.clone());
                }
                ui.separator();
                if row(ui, tr("Attach message as context"), "", true) {
                    actions.push(Action::AttachMessage(menu.plain.clone()));
                    done = true;
                }
                ui.separator();
                let sub = |ui: &mut egui::Ui, text: &str, note: &str| -> bool { menu_note_row(ui, text, note, p) };
                if menu.user && sub(ui, tr("Rewind to here"), tr("Takes this and what follows out of the conversation")) {
                    actions.push(Action::Rewind { thread: menu.thread.clone(), index: menu.index });
                    done = true;
                }
                if sub(ui, tr("Fork from here"), tr("Starts a new thread, keeps this one")) {
                    actions.push(Action::Fork { thread: menu.thread.clone(), index: menu.index });
                    done = true;
                }
            });
        });
        let outside = ctx.input(|i| i.pointer.any_pressed()) && ctx.input(|i| i.pointer.interact_pos()).is_some_and(|pos| !resp.response.rect.contains(pos)) && !ctx.input(|i| i.pointer.secondary_pressed());
        if let Some(text) = copy {
            ctx.copy_text(text);
            done = true;
        }
        if done || outside || ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.ctx_menu = None;
        }
    }

    /// Files and folders chosen with the + menu: pictures are attached to the message, anything
    /// inside the project is mentioned as `@path` (the agent reads it from the project).
    pub(super) fn add_paths(&mut self, _ctx: &egui::Context, id: &str, paths: Vec<std::path::PathBuf>) {
        let root = self.target_project(id).and_then(|p| self.state.project(&p).map(|p| std::path::PathBuf::from(&p.path))).and_then(|r| r.canonicalize().ok());
        let no_images = self.state.thread(id).is_some_and(|t| t.takes_images == Some(false));
        let mut errors = Vec::new();
        for path in paths {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if path.is_file() {
                if let Ok(img) = attach::decode_file(&path) {
                    if no_images {
                        errors.push(format!("{name}: {}", tr("this agent does not take images")));
                    } else {
                        self.draft.images.push(Pasted::from_pixels(Arc::new(img)));
                    }
                    continue;
                }
            }
            let remote = self.state.thread(id).is_some_and(|t| t.remote.is_some());
            if remote && !path.is_file() {
                errors.push(format!("{name}: {}", tr("Select individual files")));
                continue;
            }
            if remote || (path.is_file() && crate::doctext::kind(&path).is_some()) {
                if !self.draft.files.contains(&path) {
                    self.draft.files.push(path);
                }
                continue;
            }
            let inside = root.as_ref().and_then(|r| path.canonicalize().ok().and_then(|c| c.strip_prefix(r).ok().map(|rel| rel.to_string_lossy().into_owned())));
            match inside {
                Some(rel) if !rel.is_empty() => {
                    let mention = format!("@{rel}{}", if path.is_dir() { "/" } else { "" });
                    let sep = if self.draft.text.is_empty() || self.draft.text.ends_with(char::is_whitespace) { "" } else { " " };
                    self.draft.text = format!("{}{sep}{mention} ", self.draft.text);
                }
                _ => errors.push(format!("{name}: {}", tr("only pictures, Word, Excel and text files, or things inside the project folder can be added"))),
            }
        }
        self.paste_error = (!errors.is_empty()).then(|| errors.join("; "));
    }
}

/// The bots in the conversation, as faces at the top, centred with the name under each and nothing behind
/// them. One that is working has a ring turning round its face and "Working…" under its name.
/// The height the faces at the top take, which the messages leave free at their start.
const STRIP_H: f32 = 108.0;
/// How long a bot says "I'm here!" after being named.
const GREETING: f32 = 3.2;

/// The bots in the conversation, centred at the top over the messages. Each is a face with a small card under it:
/// its name in bold and what it does. A bot that is working has a ring turning round its face; one that was just
/// named says "I'm here!" with a smile in a bubble over its head, and one with nothing to do sleeps.
/// Returns the bot whose face was clicked.
/// The top of a bot's own conversation: its face and name at the left, and at the right the state of the connection
/// (and that it is working).
fn bot_bar(ui: &mut egui::Ui, p: &theme::Palette, name: &str, avatar: u8, t: &Thread) {
    let (state, dot) = if t.live {
        (tr("Connected"), egui::Color32::from_rgb(52, 168, 83))
    } else if t.connecting || t.recovering {
        (tr("Reconnecting…"), egui::Color32::from_rgb(214, 160, 40))
    } else {
        (tr("Disconnected"), p.weak)
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.add(super::sidebar::bot_image(ui, avatar, 36.0).corner_radius(18.0));
        ui.label(RichText::new(name).size(15.0).bold().color(p.text));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if t.busy {
                ui.label(RichText::new(tr("Working…")).size(12.0).color(p.accent));
                ui.label(RichText::new("·").size(12.0).color(p.weak));
            }
            ui.label(RichText::new(state).size(12.0).color(p.weak));
            let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 14.0), egui::Sense::hover());
            ui.painter().circle_filled(r.center(), 3.5, dot);
        });
    });
    let (line, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().rect_filled(line, 0.0, p.line);
    ui.add_space(4.0);
}

fn participants_strip(ui: &mut egui::Ui, bots: &[(String, u8, bool, String)], greet: &[(String, f32)], p: &theme::Palette, area: egui::Rect) -> Option<String> {
    use egui::{pos2, vec2, Color32, CornerRadius, Rect};
    let mut open = None;
    if bots.is_empty() {
        return open;
    }
    const FACE: f32 = 46.0;
    const GAP: f32 = 20.0;
    const CARD_H: f32 = 50.0;
    let time = ui.input(|i| i.time) as f32;
    let small = egui::TextStyle::Small.resolve(ui.style());
    let bold = style::bold_font(15.0);
    // the card of each: its name and a small arrow, or its state, whichever is wider
    let cards: Vec<_> = bots.iter().map(|(name, _, working, _)| {
        let title = ui.painter().layout_no_wrap(format!("{name} ›"), bold.clone(), p.text);
        let state = ui.painter().layout_no_wrap(if *working { tr("Working…") } else { tr("Idle") }.to_string(), small.clone(), if *working { p.accent } else { p.weak });
        let width = (title.size().x.max(state.size().x) + 32.0).max(92.0);
        (title, state, width)
    }).collect();
    let total = cards.iter().map(|c| c.2).sum::<f32>() + GAP * (bots.len() - 1) as f32;
    let mut x = area.center().x - total / 2.0;
    for ((name, avatar, working, bot), (title, state, width)) in bots.iter().zip(cards) {
        let cell = Rect::from_min_size(pos2(x, area.top()), vec2(width, area.height()));
        x += width + GAP;
        let resp = ui.interact(cell, ui.make_persistent_id(("participant", bot)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let greeted = greet.iter().find(|(b, t)| b == bot && *t < GREETING).map(|(_, t)| *t);
        let center = pos2(cell.center().x, cell.top() + 22.0 + FACE / 2.0);
        // the card, with a soft shadow; the face sits on its top edge
        let card = Rect::from_min_size(pos2(cell.left(), center.y + 8.0), vec2(width, CARD_H + 8.0));
        let round = CornerRadius::same(16);
        ui.painter().add(egui::Shadow { offset: [0, 4], blur: 14, spread: 0, color: Color32::from_black_alpha(34) }.as_shape(card, round));
        ui.painter().rect(card, round, p.card, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
        let text_top = center.y + FACE / 2.0 + 2.0;
        ui.painter().galley(pos2(card.center().x - title.size().x / 2.0, text_top), title.clone(), p.text);
        ui.painter().galley(pos2(card.center().x - state.size().x / 2.0, text_top + title.size().y + 1.0), state, p.weak);
        // the face, breathing a little when it has nothing to do
        let lift = if *working || greeted.is_some() { 0.0 } else { 1.5 * (time * 1.6).sin() };
        let face = Rect::from_center_size(center + vec2(0.0, lift), egui::Vec2::splat(FACE));
        // a white rim with a hairline outside it, and a soft shadow under the face
        let rim = FACE / 2.0 + 3.0;
        ui.painter().add(egui::Shadow { offset: [0, 3], blur: 10, spread: 0, color: Color32::from_black_alpha(if ui.visuals().dark_mode { 130 } else { 52 }) }.as_shape(Rect::from_center_size(face.center(), egui::Vec2::splat(rim * 2.0)), CornerRadius::same(255)));
        ui.painter().circle_filled(face.center(), rim, p.card);
        ui.painter().circle_stroke(face.center(), rim, egui::Stroke::new(1.0, p.line));
        super::sidebar::bot_image(ui, *avatar, FACE).corner_radius(FACE / 2.0).paint_at(ui, face);
        if *working {
            let radius = FACE / 2.0 + 4.5;
            let start = time * 4.0;
            let points: Vec<egui::Pos2> = (0..=18).map(|k| {
                let a = start + k as f32 / 18.0 * 4.2;
                center + vec2(a.cos(), a.sin()) * radius
            }).collect();
            let pulse = 0.5 + 0.5 * (time * 3.0).sin();
            ui.painter().circle_stroke(center, radius, egui::Stroke::new(1.0, p.accent.gamma_multiply(0.15 + 0.25 * pulse)));
            ui.painter().add(egui::Shape::line(points, egui::Stroke::new(2.5, p.accent)));
            ui.ctx().request_repaint();
        } else if greeted.is_none() {
            // asleep: a "z" drifting up beside the face
            let phase = (time * 0.5).fract();
            let z = ui.painter().layout_no_wrap("z".into(), small.clone(), p.weak.gamma_multiply(1.0 - phase));
            ui.painter().galley(pos2(face.right() - 2.0 + phase * 6.0, face.top() - 2.0 - phase * 10.0), z, p.weak);
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(60));
        }
        if let Some(t) = greeted {
            // "I'm here!" and a smile in a bubble over the head, which hops once and fades at the end
            let fade = ((GREETING - t) / 0.6).clamp(0.0, 1.0);
            let hop = -5.0 * (t * 9.0).sin().abs() * (1.0 - t / GREETING);
            let text = ui.painter().layout_no_wrap(tr("I'm here!").to_string(), style::bold_font(14.0), p.text.gamma_multiply(fade));
            let bubble = Rect::from_center_size(pos2(center.x, face.top() - 14.0 + hop), vec2(text.size().x + 50.0, 28.0));
            ui.painter().rect(bubble, CornerRadius::same(14), p.card.gamma_multiply(fade), egui::Stroke::new(1.0, p.line.gamma_multiply(fade)), egui::StrokeKind::Inside);
            let tail = bubble.center_bottom();
            ui.painter().add(egui::Shape::convex_polygon(vec![tail + vec2(-5.0, -1.0), tail + vec2(5.0, -1.0), tail + vec2(0.0, 6.0)], p.card.gamma_multiply(fade), egui::Stroke::NONE));
            ui.painter().galley(pos2(bubble.left() + 14.0, bubble.center().y - text.size().y / 2.0), text.clone(), p.text);
            // the smile: a yellow face with two eyes and a curve
            let smile = pos2(bubble.right() - 17.0, bubble.center().y);
            let ink = Color32::from_rgb(110, 70, 20).gamma_multiply(fade);
            ui.painter().circle_filled(smile, 8.0, Color32::from_rgb(255, 205, 60).gamma_multiply(fade));
            ui.painter().circle_filled(smile + vec2(-2.8, -2.0), 1.1, ink);
            ui.painter().circle_filled(smile + vec2(2.8, -2.0), 1.1, ink);
            let curve: Vec<egui::Pos2> = (0..=8).map(|k| { let a = 0.25 * std::f32::consts::PI + k as f32 / 8.0 * 0.5 * std::f32::consts::PI; smile + vec2(a.cos(), a.sin()) * 4.4 }).collect();
            ui.painter().add(egui::Shape::line(curve, egui::Stroke::new(1.3, ink)));
            ui.ctx().request_repaint();
        }
        if resp.clicked() {
            open = Some(bot.clone());
        }
        // right-click: stay in this conversation (listen in and chime in without an @), or leave it
        let stays = ui.ctx().data(|d| d.get_temp::<Vec<String>>(ui_key("bot-residents"))).unwrap_or_default().contains(bot);
        resp.context_menu(|ui| {
            let label = if stays { tr("Leave this conversation") } else { tr("Stay in this conversation") };
            let button = ui.button(label);
            let clicked = button.clicked();
            button.tip(tr("A resident bot reads each turn and may chime in without an @; it takes a turn of the bot each time."));
            if clicked {
                ui.ctx().data_mut(|d| d.insert_temp(ui_key("bot-resident-toggle"), (bot.clone(), !stays)));
                ui.close();
            }
        });
        resp.tip(name);
    }
    open
}
