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

/// The space between the icons of the left rail.
const ACTIVITY_GAP: f32 = 14.0;

impl App {
    /// The fixed icon rail switches the left sidebar.
    pub(super) fn activity_bar(&mut self, ui: &mut egui::Ui) {
        let p = theme::pal(ui);
        let frame = egui::Frame::new().fill(p.side).inner_margin(Margin::symmetric(0, 8));
        egui::Panel::left("activity_bar").exact_size(ACTIVITY_WIDTH).frame(frame).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                // roomy, so that each icon is easy to hit
                ui.spacing_mut().item_spacing.y = ACTIVITY_GAP;
                for (code, icon, label) in [(false, Icon::Chat, "Chat"), (true, Icon::ModeCode, "Code")] {
                    let active = !self.settings_open && !self.source_sidebar && !self.devices_sidebar && self.state.code_mode == code;
                    let response = icons::activity_button(ui, icon, tr(label), active, &p);
                    if response.clicked() {
                        self.settings_open = false;
                        if active {
                            self.toggle_sidebar();
                        } else {
                            self.source_sidebar = false;
                            self.devices_sidebar = false;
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
                let source_active = !self.settings_open && self.source_sidebar;
                let source = icons::activity_button(ui, Icon::Branch, &tip, source_active, &p);
                if count > 0 {
                    paint_source_count(ui, source.rect, count, &p);
                }
                if source.clicked() {
                    self.settings_open = false;
                    if source_active {
                        self.toggle_sidebar();
                    } else {
                        self.source_sidebar = true;
                        self.devices_sidebar = false;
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
                // the user's other computers
                let devices_active = !self.settings_open && self.devices_sidebar;
                if icons::activity_button(ui, Icon::Monitor, tr("Remote devices"), devices_active, &p).clicked() {
                    self.settings_open = false;
                    if devices_active {
                        self.toggle_sidebar();
                    } else {
                        self.devices_sidebar = true;
                        self.source_sidebar = false;
                        // the conversations of another computer are read as a chat
                        self.state.code_mode = false;
                        self.show_sidebar();
                        self.dirty = true;
                    }
                    ui.ctx().request_repaint();
                }
            });
            // from the bottom up: the gear, then the account above it, spaced like the icons above
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.y = ACTIVITY_GAP;
                let on_account = self.account_page_open();
                if icons::activity_button(ui, Icon::Gear, tr("Settings (Cmd+,)"), self.settings_open && !on_account, &p).clicked() {
                    self.settings_open = !self.settings_open;
                }
                if self.account_button(ui, &p).clicked() {
                    if on_account {
                        self.settings_open = false;
                    } else {
                        self.open_settings_page("Account");
                    }
                }
            });
        });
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
        let panel_id = if self.source_sidebar {
            "source_sidebar"
        } else if self.devices_sidebar {
            "devices_sidebar"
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
                if self.devices_sidebar && !code {
                    self.devices_body(ui, actions, &p);
                    return;
                }
                if code {
                    self.code_sidebar(ui, &p);
                    return;
                }
                let has_connection = self.connection_for_new().is_some();
                if !has_connection && ui.link(tr("Add a connection to begin")).clicked() {
                    self.open_settings_page("Connections");
                }
                self.search_box(ui, &p);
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
    pub(super) fn search_box(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let search = crate::theme::input_with(ui, egui::TextEdit::singleline(&mut self.draft.search).hint_text(tr("Search threads")).desired_width(f32::INFINITY), Margin { left: 32, right: 28, top: 8, bottom: 8 });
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
        egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(ui.available_height()).show(ui, |ui| {
            let selected_id = self.state.selected.clone();
            // loose chats
            let (mut fold, add) = section_head(ui, p, "chats", tr("Chats"), tr("New thread"));
            if add {
                if has_connection {
                    actions.push(Action::NewThreadIn(None));
                    fold.set_open(true);
                } else {
                    self.open_settings_page("Connections");
                }
            }
            let chats: Vec<_> = self.state.threads.iter().filter(|t| thread_matches(&self.state.threads, t, &None, &needle)).rev().collect();
            fold.show_body_unindented(ui, |ui| {
                thread_rows(ui, &chats, &self.state, &needle, actions, selected_id.as_deref(), p);
            });
            ui.add_space(6.0);
            self.projects_section(ui, actions, p, &needle, selected_id.as_deref(), has_connection);
        });
    }

    /// The "Projects" section: a folder row each, its threads underneath.
    fn projects_section(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, p: &theme::Palette, needle: &str, selected_id: Option<&str>, has_connection: bool) {
        // projects: a folder row each, its threads underneath
        let (mut fold, add) = section_head(ui, p, "projects", tr("Projects"), tr("Create project"));
        if add {
            self.adding_project = true;
        }
        let mut projects: Vec<(String, String, bool)> = self.state.projects.iter().map(|p| (p.id.clone(), p.name.clone(), p.pinned)).collect();
        projects.sort_by_key(|p| !p.2); // pinned first, otherwise as added
        fold.show_body_unindented(ui, |ui| {
            for (id, name, pinned) in projects {
                let pid = Some(id.clone());
                let threads: Vec<_> = self.state.threads.iter().filter(|t| thread_matches(&self.state.threads, t, &pid, needle)).rev().collect();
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
                    if self.state.threads.iter().any(|t| t.project.as_deref() == Some(id.as_str())) {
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

/// One thread's row; `fold` is whether its sub-threads are shown, when it has some. Returns whether the
/// pointer is over it, where the row is, and whether the fold arrow was clicked.
fn thread_row(ui: &mut egui::Ui, t: &crate::model::Thread, fold: Option<bool>, state: &crate::model::State, actions: &mut Vec<Action>, selected_id: Option<&str>, p: &theme::Palette) -> (bool, egui::Rect, bool) {
    let selected = selected_id == Some(t.id.as_str());
    let brand = state.connection(&t.connection).map(|c| icons::Brand::detect(&[c.agent.as_str(), c.name.as_str()]));
    let (resp, hit) = list_row(ui, selected, &t.title, brand, RowOpts { busy: t.busy || t.connecting, deletable: t.remote.is_none(), fold }, p);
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
        if t.remote.is_none() && ui.button(tr("Delete thread")).clicked() {
            actions.push(Action::DeleteThread(t.id.clone()));
            ui.close();
        }
    });
    (hovered, rect, hit == Some(RowHit::Fold))
}
