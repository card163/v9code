//! Under the message box: where the thread works, the agent's mark, usage and the pickers.

use super::*;

impl App {
    /// Under the box: where the thread works, on the left, and the agent's mark, usage and
    /// pickers, on the right, as a quiet line.
    pub(super) fn composer_footer(&mut self, ui: &mut egui::Ui, id: &str, start: bool, actions: &mut Vec<Action>, p: &theme::Palette) {
        let conn_id = if start { self.connection_for_new() } else { self.state.thread(id).map(|t| t.connection.clone()) };
        ui.add_space(4.0);
        let copy = self.state.thread(id).is_some_and(|t| t.remote.is_some());
        let picking = !copy && (start || self.state.thread(id).is_some_and(|t| t.items.is_empty() && !t.busy));
        ui.horizontal(|ui| {
            if picking {
                self.workspace_picker(ui, id, p);
            } else if copy {
                self.remote_location(ui, id, p);
            } else {
                self.thread_location(ui, id, actions, p);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // (before the thread has started) rightmost: the agent's mark, with a dot for the connection state in its corner
                if picking {
                    self.agent_mark(ui, id, &conn_id, p);
                }
                if let Some((used, size)) = self.state.thread(id).and_then(|thread| thread.usage) {
                    context_usage_ring(ui, used, size, p);
                }
                self.choice_menus(ui, id, actions, p);
            });
        });
    }

    /// For a copy of another device's thread: what that device shows under its box, the agent with its
    /// state, the project and the git branch.
    fn remote_location(&self, ui: &mut egui::Ui, id: &str, p: &theme::Palette) {
        let Some(t) = self.state.thread(id) else { return };
        let Some(view) = t.remote.as_ref().map(|r| r.view.clone()) else { return };
        ui.spacing_mut().item_spacing.x = 18.0;
        ui.add_space(8.0);
        if !view.agent.is_empty() {
            let (color, status) = if t.busy { (p.ok, tr("working…")) } else if t.live { (p.ok, tr("connected")) } else { (p.weak, tr("not connected")) };
            let galley = ui.painter().layout_no_wrap(view.agent.clone(), egui::FontId::proportional(15.0), p.weak);
            let (r, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 30.0, 24.0), egui::Sense::hover());
            resp.tip(format!("{}: {}", tr("Agent for this thread"), status));
            icons::paint_brand(ui.painter(), icons::Brand::detect(&[view.agent_kind.as_str(), view.agent.as_str()]), r.left_center() + egui::vec2(8.0, 0.0), 15.0, p.weak);
            let dot = r.left_center() + egui::vec2(13.0, 6.0);
            ui.painter().circle_filled(dot, 4.5, p.bg);
            ui.painter().circle_filled(dot, 3.0, color);
            ui.painter().galley(r.left_center() + egui::vec2(24.0, -galley.size().y / 2.0), galley, p.weak);
        }
        for (icon, label) in [(Icon::Folder, view.project), (Icon::Branch, view.branch)] {
            if let Some(label) = label {
                let galley = ui.painter().layout_no_wrap(label, egui::FontId::proportional(15.0), p.weak);
                let (r, _) = ui.allocate_exact_size(egui::vec2(galley.size().x + 24.0, 24.0), egui::Sense::hover());
                icons::paint(ui.painter(), icon, egui::Rect::from_center_size(r.left_center() + egui::vec2(8.0, 0.0), egui::vec2(16.0, 16.0)), p.weak);
                ui.painter().galley(r.left_center() + egui::vec2(24.0, -galley.size().y / 2.0), galley, p.weak);
            }
        }
    }

    /// Where a started thread works: the agent (a click lists the others), the project folder and
    /// the git branch.
    fn thread_location(&self, ui: &mut egui::Ui, id: &str, actions: &mut Vec<Action>, p: &theme::Palette) {
        // where this thread works: project folder, connection, git branch
        let project = self.target_project(id).and_then(|pid| self.state.project(&pid).map(|p| p.name.clone()));
        let branch = self.scm.branch();
        ui.spacing_mut().item_spacing.x = 18.0;
        ui.add_space(8.0);

        self.agent_button(ui, id, actions, p);
        // folder and branch: plain labels on the same centre line as the agent button
        for (icon, label) in [(Icon::Folder, project), (Icon::Branch, branch)] {
            if let Some(label) = label {
                let galley = ui.painter().layout_no_wrap(label, egui::FontId::proportional(15.0), p.weak);
                let (r, _) = ui.allocate_exact_size(egui::vec2(galley.size().x + 24.0, 24.0), egui::Sense::hover());
                icons::paint(ui.painter(), icon, egui::Rect::from_center_size(r.left_center() + egui::vec2(8.0, 0.0), egui::vec2(16.0, 16.0)), p.weak);
                ui.painter().galley(r.left_center() + egui::vec2(24.0, -galley.size().y / 2.0), galley, p.weak);
            }
        }
    }

    /// The agent of a started thread: its mark and name with the connection state as a dot; a click
    /// lists the configured agents to continue with.
    fn agent_button(&self, ui: &mut egui::Ui, id: &str, actions: &mut Vec<Action>, p: &theme::Palette) {
        // the agent: its mark and name; a click lists the configured agents to continue with
        if let Some(cur) = self.target_connection(id).and_then(|c| self.state.connection(&c).cloned()) {
            let busy_now = self.state.thread(id).is_some_and(|t| t.busy);
            let brand = icons::Brand::detect(&[cur.agent.as_str(), cur.name.as_str()]);
            let label = cur.name.clone();
            // the connection state as a dot in the mark's corner
            let (color, status) = match self.state.thread(id) {
                Some(t) if t.connecting => (p.accent, tr("connecting…")),
                Some(t) if t.busy => (p.ok, tr("working…")),
                Some(t) if t.live => (p.ok, tr("connected")),
                Some(t) if t.session.is_some() => (p.weak, tr("not connected. Resumes on your next message")),
                _ => (p.weak, tr("not connected")),
            };
            let galley = ui.painter().layout_no_wrap(format!("{label}  \u{2304}"), egui::FontId::proportional(15.0), p.weak);
            let (r, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 30.0, 24.0), egui::Sense::click());
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).tip(if busy_now { tr("Not available while the agent is working.").to_string() } else { format!("{}: {}", tr("Agent for this thread"), status) });
            if resp.hovered() {
                ui.painter().rect_filled(r.expand2(egui::vec2(4.0, 0.0)), 8, p.bubble);
            }
            icons::paint_brand(ui.painter(), brand, r.left_center() + egui::vec2(8.0, 0.0), 15.0, p.weak);
            let dot = r.left_center() + egui::vec2(13.0, 6.0);
            ui.painter().circle_filled(dot, 4.5, p.bg);
            ui.painter().circle_filled(dot, 3.0, color);
            ui.painter().galley(r.left_center() + egui::vec2(24.0, -galley.size().y / 2.0), galley, p.weak);
            if !busy_now {
                let others = self.state.connections.clone();
                let frame = egui::Frame::menu(ui.style());
                egui::Popup::menu(&resp).align(egui::RectAlign::TOP_START).gap(8.0).frame(frame).show(|ui| {
                    ui.set_width(280.0);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(RichText::new(tr("Agent")).small().color(p.weak));
                    for c in &others {
                        if agent_menu_row(ui, &c.agent, &c.name, c.id == cur.id, p) {
                            if c.id != cur.id {
                                actions.push(Action::SwitchAgent { thread: id.to_string(), connection: c.id.clone() });
                            }
                            ui.close();
                        }
                    }
                });
            }
        }
    }

    /// The agent's mark, with a dot for the connection state in its corner, for a thread that has
    /// not started.
    fn agent_mark(&self, ui: &mut egui::Ui, id: &str, conn_id: &Option<String>, p: &theme::Palette) {
        let agent = conn_id.as_deref().and_then(|c| self.state.connection(c)).map(|c| if c.agent.is_empty() { c.name.clone() } else { format!("{}, {}", c.name, c.agent) });
        let agent = agent.unwrap_or_default();
        let Some(t) = self.state.thread(id) else { return };
        let status = if t.connecting { tr("connecting…") } else if t.busy { tr("working…") } else if t.live { tr("connected") } else if t.session.is_some() { tr("not connected. Resumes on your next message") } else { tr("not connected") };
        let names: Vec<&str> = conn_id.as_deref().and_then(|c| self.state.connection(c)).map(|c| vec![c.agent.as_str(), c.name.as_str()]).unwrap_or_default();
        let brand = icons::Brand::detect(&names);
        let (r, resp) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
        icons::paint_brand(ui.painter(), brand, r.center(), 16.0, p.text);
        let color = if t.live { p.ok } else if t.connecting { p.accent } else { p.weak };
        let dot = r.center() + egui::vec2(7.0, 7.0);
        ui.painter().circle_filled(dot, 4.5, p.bg);
        ui.painter().circle_filled(dot, 3.0, color);
        resp.tip(if agent.is_empty() { status.to_string() } else { format!("{agent}: {status}") });
    }

    /// The pickers of a thread, right to left: mode next to the agent mark, then effort, then model.
    fn choice_menus(&self, ui: &mut egui::Ui, id: &str, actions: &mut Vec<Action>, p: &theme::Palette) {
        if let Some(t) = self.state.thread(id) {
            // right to left: the permissions sit next to the agent mark, then the mode, the effort, the model
            perm_menu(ui, id, t.perm, actions, p);
            if let Some(c) = t.choices.get(ChoiceKind::Mode) {
                choice_menu(ui, id, ChoiceKind::Mode, c, actions, p);
            }
            if let Some(e) = t.choices.effort.as_ref() {
                effort_menu(ui, id, &self.limited(ChoiceKind::Effort, e), actions, p);
            }
            if let Some(c) = t.choices.get(ChoiceKind::Model) {
                choice_menu(ui, id, ChoiceKind::Model, c, actions, p);
            }
        }
    }

    /// Under the box of a thread that has not started: where it runs (connection) and which
    /// project folder it works in.
    fn workspace_picker(&mut self, ui: &mut egui::Ui, id: &str, p: &theme::Palette) {
        ui.spacing_mut().item_spacing.x = 4.0;
        let frame = egui::Frame::popup(ui.style());
        let chip = |ui: &mut egui::Ui, brand: Option<icons::Brand>, label: &str, tip: &str| {
            let galley = ui.painter().layout_no_wrap(label.to_owned(), egui::FontId::proportional(13.0), p.weak);
            let (r, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 54.0, 28.0), egui::Sense::click());
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).tip(tip);
            let active = resp.hovered() || resp.has_focus() || egui::Popup::is_id_open(ui.ctx(), resp.id.with("popup"));
            if active {
                ui.painter().rect_filled(r, 8, p.card);
            }
            let ink = if active { p.text } else { p.weak };
            let center = r.left_center() + egui::vec2(16.0, 0.0);
            if let Some(brand) = brand {
                icons::paint_brand(ui.painter(), brand, center, 16.0, ink);
            } else {
                icons::paint(ui.painter(), Icon::Folder, egui::Rect::from_center_size(center, egui::Vec2::splat(15.0)), ink);
            }
            ui.painter().galley_with_override_text_color(r.left_center() + egui::vec2(30.0, -galley.size().y / 2.0), galley, ink);
            let arrow = r.right_center() - egui::vec2(12.0, 0.0);
            icons::paint(ui.painter(), Icon::ChevronDown, egui::Rect::from_center_size(arrow, egui::Vec2::splat(12.0)), ink);
            resp
        };
        // which connection runs the thread
        let current = self.target_connection(id);
        let (brand, label) = current.as_deref().and_then(|key| self.state.connection(key))
            .map(|c| (icons::Brand::detect(&[&c.agent, &c.name]), c.name.as_str()))
            .unwrap_or((icons::Brand::Other, tr("Agent")));
        let resp = chip(ui, Some(brand), label, tr("Connection for this thread"));
        let mut pick_conn = None;
        let agent_frame = egui::Frame::menu(ui.style());
        egui::Popup::menu(&resp).align(egui::RectAlign::TOP_START).gap(8.0).frame(agent_frame).show(|ui| {
            ui.set_width(280.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(RichText::new(tr("Agent")).small().color(p.weak));
            for c in &self.state.connections {
                if agent_menu_row(ui, &c.agent, &c.name, current.as_deref() == Some(c.id.as_str()), p) {
                    pick_conn = Some(c.id.clone());
                    ui.close();
                }
            }
        });
        if let Some(c) = pick_conn {
            self.set_target(id, None, Some(c));
        }
        // which project folder it works in
        let name = self.target_project(id).and_then(|pid| self.state.project(&pid).map(|p| p.name.clone())).unwrap_or_else(|| tr("No project").to_string());
        let resp = chip(ui, None, &name, tr("Project for this thread"));
        if std::env::var("V9_DEMO_PROJECT").as_deref() == Ok("menu") && ui.ctx().cumulative_frame_nr() > 20 && !DEMO_OPENED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            egui::Popup::open_id(ui.ctx(), resp.id.with("popup"));
        }
        if resp.clicked() {
            self.draft.project_search.clear();
            ui.ctx().data_mut(|d| d.insert_temp(egui::Id::NULL.with("project_search_focus"), true));
        }
        egui::Popup::menu(&resp).align(egui::RectAlign::TOP_START).frame(frame).show(|ui| self.project_menu(ui, p, id));
    }
}
