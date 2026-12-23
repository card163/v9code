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
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            let Some(t) = self.state.thread(&id) else { return };
            let width = ui.available_width();
            let (stuck, live_from) = self.live_window(ui, &id, t, col);
            // the project folder, where an agent's relative file names point
            let root: std::path::PathBuf = self.state.thread(&id).and_then(|t| t.project.clone()).and_then(|p| self.state.project(&p).map(|p| std::path::PathBuf::from(&p.path))).unwrap_or_else(|| std::path::PathBuf::from(crate::local::chat_dir()));
            ui.ctx().data_mut(|d| d.insert_temp(ui_key(("root", id.clone())), root));
            self.chat_stats = ChatStats::default();
            let area = egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true);
            // "jump to latest": scroll to the end of the content (an enormous offset breaks the layout maths)
            let jump = std::mem::take(&mut self.jump_bottom);
            let press = self.secondary_pos.take().or_else(|| ui.input(|i| i.pointer.secondary_pressed().then(|| i.pointer.interact_pos()).flatten()));
            file_menu::publish_press(ui.ctx(), press);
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
                    ui.scroll_to_rect(egui::Rect::from_min_size(egui::pos2(origin.x, origin.y + y), egui::vec2(1.0, 1.0)), Some(egui::Align::TOP));
                }
                if stick {
                    ui.ctx().request_repaint();
                }
                let col = width.min(COLUMN);
                ui.vertical_centered(|ui| {
                    ui.allocate_ui_with_layout(egui::vec2(col, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.add_space(8.0);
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
        });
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
                        self.settings_open = true;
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
                if self.settings_open || !self.question_card(ui, id, p, avail.height()) {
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
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("Jump to latest"));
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
        let frame = egui::Frame::menu(&ctx.global_style()).corner_radius(14).inner_margin(Margin::same(6));
        let resp = egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(menu.pos).constrain(true).show(ctx, |ui| {
            frame.show(ui, |ui| {
                ui.set_width(250.0);
                ui.spacing_mut().item_spacing.y = 2.0;
                let row = |ui: &mut egui::Ui, text: &str, hint: &str, enabled: bool| -> bool {
                    let (rect, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click());
                    if enabled && r.hovered() {
                        ui.painter().rect_filled(rect, 8.0, p.bubble);
                    }
                    let ink = if enabled { p.text } else { p.weak };
                    ui.painter().text(rect.left_center() + egui::vec2(10.0, 0.0), egui::Align2::LEFT_CENTER, text, egui::TextStyle::Body.resolve(ui.style()), ink);
                    if !hint.is_empty() {
                        ui.painter().text(rect.right_center() - egui::vec2(10.0, 0.0), egui::Align2::RIGHT_CENTER, hint, egui::TextStyle::Small.resolve(ui.style()), p.weak);
                    }
                    enabled && r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                };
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
                let sub = |ui: &mut egui::Ui, text: &str, note: &str| -> bool {
                    let (rect, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 52.0), egui::Sense::click());
                    if r.hovered() {
                        ui.painter().rect_filled(rect, 8.0, p.bubble);
                    }
                    ui.painter().text(rect.left_top() + egui::vec2(10.0, 8.0), egui::Align2::LEFT_TOP, text, egui::TextStyle::Body.resolve(ui.style()), p.text);
                    let g = ui.painter().layout(note.to_string(), egui::TextStyle::Small.resolve(ui.style()), p.weak, rect.width() - 20.0);
                    ui.painter().galley(rect.left_top() + egui::vec2(10.0, 28.0), g, p.weak);
                    r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                };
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
            if path.is_file() && crate::doctext::kind(&path).is_some() {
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
