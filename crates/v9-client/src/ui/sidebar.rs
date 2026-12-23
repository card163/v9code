//! The left side bar: threads, projects and the code-mode explorer.

use super::*;

/// What the sidebar knows of each project's uncommitted files. Asking runs git, so it happens on a
/// thread, every few seconds (sooner for the project under the pointer).
pub(super) struct SourceCounts {
    counts: HashMap<String, usize>,
    asked: HashMap<String, Instant>,
    tx: std::sync::mpsc::Sender<(String, usize)>,
    rx: std::sync::mpsc::Receiver<(String, usize)>,
}

impl Default for SourceCounts {
    fn default() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        Self { counts: HashMap::new(), asked: HashMap::new(), tx, rx }
    }
}

impl SourceCounts {
    fn take_answers(&mut self) {
        while let Ok((id, n)) = self.rx.try_recv() {
            self.counts.insert(id, n);
        }
    }

    /// The count known for a project; asks again when it is old (sooner under the pointer).
    fn get(&mut self, ctx: &egui::Context, id: &str, dirs: Vec<std::path::PathBuf>, hovered: bool) -> usize {
        let every = Duration::from_secs(if hovered { 3 } else { 10 });
        ctx.request_repaint_after(every);
        if self.asked.get(id).is_none_or(|t| t.elapsed() >= every) {
            self.asked.insert(id.to_string(), Instant::now());
            let (tx, ctx, id) = (self.tx.clone(), ctx.clone(), id.to_string());
            std::thread::spawn(move || {
                let _ = tx.send((id, crate::scm::count_changes(&dirs)));
                ctx.request_repaint();
            });
        }
        self.counts.get(id).copied().unwrap_or(0)
    }
}

impl App {
    pub(super) fn sidebar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        if !self.sidebar_open {
            return;
        }
        let p = theme::pal(ui);
        let frame = egui::Frame::new().fill(p.side).inner_margin(Margin { left: 10, right: 10, top: 0, bottom: ((BAR_HEIGHT - icons::LABELLED_ROW_HEIGHT) / 2.0) as i8 });
        let screen_w = ui.ctx().content_rect().width();
        let pane_w = if self.pane_open && !self.state.code_mode && !self.pane_max { self.pane_w } else { 0.0 };
        let max_w = (screen_w - CENTER_MIN - pane_w).clamp(SIDE_MIN + 10.0, 520.0);
        let sidebar_resp = egui::Panel::left(("sidebar", self.side_gen)).resizable(true).default_size(310.0).size_range(SIDE_MIN - 80.0..=max_w).frame(frame).show(ui, |ui| {
            // the sidebar runs up to the top of the window: its top strip holds the window controls
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), BAR_HEIGHT), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                window_grab(ui);
                self.nav_controls(ui, actions, &p, 10.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| self.mode_tabs(ui, &p));
            });
            ui.add_space(6.0);
            let has_connection = self.connection_for_new().is_some();
            self.new_thread_row(ui, actions, &p, has_connection);
            ui.add_space(6.0);
            self.search_box(ui, &p);
            ui.add_space(8.0);
            self.thread_list(ui, actions, &p, has_connection);
            self.sidebar_footer(ui, &p);
        });
        self.fold_when_narrow(ui, sidebar_resp.response.rect);
    }

    /// The "New thread" button, and a link to add a connection while there is none.
    fn new_thread_row(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, p: &theme::Palette, has_connection: bool) {
        ui.horizontal(|ui| {
            let w = ui.available_width();
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 34.0), egui::Sense::click());
            let enabled = has_connection;
            let resp = if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("New thread (Cmd+N)")) } else { resp };
            let fill = if enabled && resp.hovered() { p.bubble } else { p.card };
            ui.painter().rect(rect, 9.0, fill, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
            let color = if enabled { p.text } else { p.weak };
            icons::paint(ui.painter(), Icon::Plus, egui::Rect::from_center_size(egui::pos2(rect.left() + 20.0, rect.center().y), egui::vec2(16.0, 16.0)), color);
            ui.painter().text(egui::pos2(rect.left() + 38.0, rect.center().y), egui::Align2::LEFT_CENTER, tr("New thread"), egui::FontId::proportional(15.0), color);
            if enabled && resp.clicked() {
                actions.push(Action::NewThread);
            }
        });
        if !has_connection && ui.link(tr("Add a connection to begin")).clicked() {
            self.settings_open = true;
        }
    }

    /// The thread search box, with a cross that clears it.
    fn search_box(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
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
        egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(ui.available_height() - BAR_HEIGHT).show(ui, |ui| {
            let selected_id = self.state.selected.clone();
            // loose chats
            let chats: Vec<_> = self.state.threads.iter().filter(|t| thread_matches(t, &None, &needle)).rev().collect();
            if !chats.is_empty() {
                let (mut fold, _, _) = section_head(ui, p, "chats", tr("Chats"));
                fold.show_body_unindented(ui, |ui| thread_rows(ui, &chats, actions, selected_id.as_deref(), p));
                ui.add_space(6.0);
            }
            self.projects_section(ui, actions, p, &needle, selected_id.as_deref(), has_connection);
        });
    }

    /// The "Projects" section: a folder row each, its threads underneath.
    fn projects_section(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, p: &theme::Palette, needle: &str, selected_id: Option<&str>, has_connection: bool) {
        // projects: a folder row each, its threads underneath
        let (mut fold, head, _) = section_head(ui, p, "projects", tr("Projects"));
        let add = egui::Rect::from_center_size(egui::pos2(head.right() - 14.0, head.center().y), egui::vec2(22.0, 22.0));
        let r = ui.interact(add, ui.make_persistent_id("projects_add"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("Create project"));
        if r.hovered() {
            ui.painter().rect_filled(add, 6.0, p.bubble);
        }
        icons::paint(ui.painter(), Icon::Plus, egui::Rect::from_center_size(add.center(), egui::vec2(14.0, 14.0)), if r.hovered() { p.text } else { p.weak });
        if r.clicked() {
            self.adding_project = true;
        }
        self.source_counts.take_answers();
        let mut projects: Vec<(String, String, bool)> = self.state.projects.iter().map(|p| (p.id.clone(), p.name.clone(), p.pinned)).collect();
        projects.sort_by_key(|p| !p.2); // pinned first, otherwise as added
        fold.show_body_unindented(ui, |ui| {
            for (id, name, pinned) in projects {
                let pid = Some(id.clone());
                let threads: Vec<_> = self.state.threads.iter().filter(|t| thread_matches(t, &pid, needle)).rev().collect();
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
                // hovering the row reveals a + that starts a thread in this project
                // the count of changed files: always known, so its badge stays on while there are some
                let dirs: Vec<std::path::PathBuf> = self.state.project(&id).map(|pr| pr.roots().into_iter().map(std::path::PathBuf::from).collect()).unwrap_or_default();
                let hovered = ui.rect_contains_pointer(row);
                let changes = self.source_counts.get(ui.ctx(), &id, dirs, hovered);
                if hovered || changes > 0 {
                    // source control of the project, in the side pane, beside the +
                    let g = egui::Rect::from_center_size(egui::pos2(row.right() - if has_connection { 42.0 } else { 14.0 }, row.center().y), egui::vec2(22.0, 22.0));
                    let r = ui.interact(g, ui.make_persistent_id(("group_source", &pid)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("Source control"));
                    if r.hovered() {
                        ui.painter().rect_filled(g, 6.0, p.bubble);
                    }
                    icons::paint(ui.painter(), Icon::Branch, egui::Rect::from_center_size(g.center(), egui::vec2(15.0, 15.0)), if r.hovered() { p.text } else { p.weak });
                    if changes > 0 {
                        let text = changes.min(99).to_string();
                        let w = 8.0 + 5.5 * text.len() as f32;
                        let badge = egui::Rect::from_center_size(g.right_top() + egui::vec2(-1.0, 4.0), egui::vec2(w, 12.0));
                        ui.painter().rect_filled(badge, 6.0, p.badge);
                        ui.painter().text(badge.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(9.0), egui::Color32::WHITE);
                    }
                    if r.clicked() {
                        actions.push(Action::OpenSource(id.clone()));
                    }
                }
                if has_connection && ui.rect_contains_pointer(row) {
                    let b = egui::Rect::from_center_size(egui::pos2(row.right() - 14.0, row.center().y), egui::vec2(22.0, 22.0));
                    let r = ui.interact(b, ui.make_persistent_id(("group_add", &pid)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("New thread"));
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
                open.show_body_indented(&resp, ui, |ui| thread_rows(ui, &threads, actions, selected_id, p));
            }
        });
    }

    /// The settings row, the update button and the usage ring at the bottom.
    fn sidebar_footer(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
            let height = icons::LABELLED_ROW_HEIGHT;
            let width = ui.available_width();
            let (row, ring) = ui.allocate_ui_with_layout(egui::vec2(width, height), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let update = self.update.available.lock().unwrap().clone();
                let gap = ui.spacing().item_spacing.x;
                let extra = if update.is_some() { UPDATE_BUTTON_SIZE + gap } else { 0.0 };
                let settings_width = (width - height - gap - extra).max(0.0);
                let row = ui.allocate_ui(egui::vec2(settings_width, height), |ui| {
                    icons::labelled_row(ui, Icon::Gear, tr("Settings"), p).on_hover_text(tr("Settings (Cmd+,)"))
                }).inner;
                if let Some(u) = update {
                    update_button(ui, &u, p);
                }
                let (_, ring) = ui.allocate_exact_size(egui::vec2(height, height), egui::Sense::click());
                (row, ring.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("Usage")))
            }).inner;
            let spot = ring.rect;
            let thread = self.state.selected.as_ref().and_then(|id| self.state.thread(id));
            // the account's nearest quota window when the agent reports one, else the context window
            let quota = thread.and_then(|t| self.state.limits.iter().find(|(k, _)| *k == t.connection)).and_then(|(_, w)| w.first()).map(|w| w.used as f32);
            let frac = quota.or_else(|| thread.and_then(|t| t.usage).map(|(u, s)| u as f32 / s.max(1) as f32)).unwrap_or(0.0).clamp(0.0, 1.0);
            if ring.hovered() {
                ui.painter().rect_filled(spot, 8.0, p.bubble);
            }
            ring_gauge(ui.painter(), spot.center(), frac, if frac >= 0.9 { p.bad } else if frac >= 0.7 { p.warn_line } else { p.gauge }, p.gauge_track);
            if ring.clicked() {
                self.settings_page = SETTINGS_PAGES.iter().position(|pg| pg.title == "Usage").unwrap_or(0);
                self.settings_open = true;
            } else if row.clicked() {
                self.settings_open = true;
            }
        });
    }

    /// Dragged narrower than the least it can be, the side bar folds away (and forgets that width).
    fn fold_when_narrow(&mut self, ui: &mut egui::Ui, sidebar_rect: egui::Rect) {
        let bounds = sidebar_rect;
        let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
        // Match egui's top panel separator, drawn just inside the panel edge.
        let offset = BAR_HEIGHT - stroke.width * 0.5;
        ui.painter().hline(bounds.x_range(), bounds.top() + offset, stroke);
        ui.painter().hline(bounds.x_range(), bounds.bottom() - offset, stroke);
        self.side_w = bounds.width();
        if self.side_w < SIDE_MIN {
            self.sidebar_open = false;
            self.side_gen += 1;
            self.side_w = 310.0;
        }
    }

    /// The project whose folder code mode shows: the chosen one, else the open thread's, else the first.
    fn code_project(&mut self) -> Option<crate::model::Project> {
        let valid = |id: &String| self.state.project(id).is_some();
        let id = self.code.project.clone().filter(valid).or_else(|| self.state.selected.as_ref().and_then(|t| self.state.thread(t)).and_then(|t| t.project.clone()).filter(valid)).or_else(|| self.state.projects.first().map(|p| p.id.clone()));
        self.code.set_project(id.clone());
        id.and_then(|id| self.state.project(&id).cloned())
    }

    /// Code mode, right: the explorer, on the right-hand side of the window.
    pub(super) fn code_explorer_panel(&mut self, ui: &mut egui::Ui) {
        let p = theme::pal(ui);
        let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin { left: 10, right: 10, top: 8, bottom: 12 });
        let side = if self.sidebar_open { self.side_w } else { 0.0 };
        let max_w = (ui.ctx().content_rect().width() - side - CENTER_MIN).clamp(EXPLORER_MIN, 560.0);
        if !self.explorer_folded {
            let r = egui::Panel::right("code_explorer").resizable(true).default_size(300.0).size_range(EXPLORER_MIN..=max_w).frame(frame).show(ui, |ui| self.code_sidebar(ui, &p));
            self.code_w = r.response.rect.width();
        }
        // files chosen with "Add file to chat": their paths go into the message, and chat shows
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
        // Cmd+Shift+F, and the search panel in the place of the tree
        self.code.search_key(ui);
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
            // roomy rows: the text sits well inside its highlight
            let row = |ui: &mut egui::Ui, icon: Option<Icon>, text: &str, on: bool| -> bool {
                let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                if on {
                    ui.painter().rect_filled(r, 8.0, p.accent.gamma_multiply(0.25));
                } else if resp.hovered() {
                    ui.painter().rect_filled(r, 8.0, p.bubble);
                }
                let mut x = r.left() + 14.0;
                if let Some(i) = icon {
                    icons::paint(ui.painter(), i, egui::Rect::from_center_size(egui::pos2(x + 8.0, r.center().y), egui::vec2(16.0, 16.0)), if on { p.accent } else { p.weak });
                    x += 26.0;
                }
                ui.painter().text(egui::pos2(x, r.center().y), egui::Align2::LEFT_CENTER, text, egui::FontId::proportional(14.0), p.text);
                resp.clicked()
            };
            ui.add_space(4.0);
            for pr in &self.state.projects {
                if row(ui, Some(Icon::Folder), &pr.name, project.as_ref().is_some_and(|c| c.id == pr.id)) {
                    pick = Some(pr.id.clone());
                    ui.close();
                }
            }
            ui.add_space(2.0);
            ui.separator();
            ui.add_space(2.0);
            if row(ui, Some(Icon::FolderPlus), tr("Add project…"), false) {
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

/// Whether a thread of `project` belongs in the list for this search (empty: all of them).
fn thread_matches(t: &crate::model::Thread, project: &Option<String>, needle: &str) -> bool {
    !t.start && t.project == *project && (needle.is_empty() || t.title.to_lowercase().contains(needle))
}

/// A row for each thread: select on a click, delete from the trash icon or the context menu.
fn thread_rows(ui: &mut egui::Ui, threads: &[&crate::model::Thread], actions: &mut Vec<Action>, selected_id: Option<&str>, p: &theme::Palette) {
    for t in threads {
        let selected = selected_id == Some(t.id.as_str());
        let (resp, delete) = list_row(ui, selected, &t.title, t.busy || t.connecting, true, p);
        if delete {
            actions.push(Action::DeleteThread(t.id.clone()));
        } else if resp.clicked() {
            actions.push(Action::Select(t.id.clone()));
        }
        resp.context_menu(|ui| {
            if ui.button(tr("Delete thread")).clicked() {
                actions.push(Action::DeleteThread(t.id.clone()));
                ui.close();
            }
        });
    }
}
