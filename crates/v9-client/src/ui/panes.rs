//! The right-hand pane: changes, terminal, browser and simulator tabs.

use super::*;

impl App {
    /// The right-hand pane: a tab strip with a "+" launcher, the front tab below it, or the
    /// launcher itself when no tab is open.
    pub(super) fn side_pane(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let Some(id) = self.state.selected.clone().filter(|s| (self.pane_open || self.pane_t > 0.0) && self.state.thread(s).is_some()) else { return };
        let p = theme::pal(ui);
        let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin { left: 12, right: 12, top: 8, bottom: 12 });
        let maximized = self.pane_max;
        let (t, pane_w) = (self.pane_t, self.pane_w);
        let max_w = (ui.available_width() - CENTER_MIN).clamp(PANE_MIN, 900.0);
        let body = |ui: &mut egui::Ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                // window controls keep the right edge; the tabs take what is left
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icons::button(ui, Icon::PaneRight, tr("Hide the side panel"), false, &p).clicked() {
                        actions.push(Action::TogglePane);
                    }
                    let (icon, tip) = if maximized { (Icon::Shrink, tr("Show the session")) } else { (Icon::Expand, tr("Fill the window")) };
                    if icons::button(ui, icon, tip, false, &p).clicked() {
                        actions.push(Action::TogglePaneMax);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (pane, icon, label, open) in [(Pane::Changes, Icon::Diff, "Changes", self.changes_open), (Pane::Browser, Icon::Globe, "Browser", self.browser_open), (Pane::Terminal, Icon::Terminal, "Terminal", self.terminal_open), (Pane::Simulator, Icon::Phone, "iOS Simulator", self.sim_open), (Pane::Source, Icon::Branch, "Source control", self.source_open), (Pane::File, Icon::File, "File", self.file_open)] {
                            if !open {
                                continue;
                            }
                            if pane == Pane::Terminal {
                                // one tab per shell
                                let (thread, shells): (String, Vec<(String, bool, Option<String>)>) = match self.state.thread(&id) {
                                    Some(t) => (id.clone(), t.terminals.iter().map(|x| (x.id.clone(), t.active_term.as_deref().or(t.terminals.last().map(|l| l.id.as_str())) == Some(x.id.as_str()), x.name.clone())).collect()),
                                    None => (id.clone(), vec![]),
                                };
                                if shells.is_empty() {
                                    match tab(ui, icon, tr(label), self.active == pane, &p) {
                                        TabClick::Select => actions.push(Action::OpenTab(pane)),
                                        TabClick::Close => actions.push(Action::CloseTab(pane)),
                                        TabClick::None => {}
                                    }
                                }
                                // the user's own tabs are numbered; an agent's terminal carries the agent's name for it
                                let mut mine = 0;
                                for (tid, front, agent_name) in shells.iter() {
                                    let name = match agent_name {
                                        Some(a) => format!("{a} · {}", tr("Agent")),
                                        None => {
                                            mine += 1;
                                            if mine == 1 { tr(label).to_string() } else { format!("{} {mine}", tr(label)) }
                                        }
                                    };
                                    match tab(ui, icon, &name, self.active == pane && *front, &p) {
                                        TabClick::Select => actions.push(Action::SelectTerm(thread.clone(), tid.clone())),
                                        TabClick::Close => actions.push(Action::CloseTerm(thread.clone(), tid.clone())),
                                        TabClick::None => {}
                                    }
                                }
                                continue;
                            }
                            // a file's tab carries its name (cut in the middle when long)
                            let shown = match (pane, &self.side_file) {
                                (Pane::File, Some(f)) if f.name.chars().count() > 22 => {
                                    let n: Vec<char> = f.name.chars().collect();
                                    format!("{}…{}", n[..12].iter().collect::<String>(), n[n.len() - 8..].iter().collect::<String>())
                                }
                                (Pane::File, Some(f)) => f.name.clone(),
                                _ => tr(label).to_string(),
                            };
                            match tab(ui, icon, &shown, self.active == pane, &p) {
                                TabClick::Select => actions.push(Action::OpenTab(pane)),
                                TabClick::Close => actions.push(Action::CloseTab(pane)),
                                TabClick::None => {}
                            }
                        }
                        let plus = icons::button(ui, Icon::Plus, tr("Open a panel"), false, &p);
                        egui::Popup::menu(&plus).show(|ui| {
                            ui.set_min_width(250.0);
                            launcher(ui, actions, &p, self.terminal_open.then_some(id.as_str()));
                        });
                    });
                });
            });
            ui.add_space(6.0);
            if !self.any_open() {
                ui.add_space((ui.available_height() / 3.0 - 60.0).max(10.0));
                ui.vertical_centered(|ui| {
                    ui.allocate_ui_with_layout(egui::vec2(260.0, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| launcher(ui, actions, &p, self.terminal_open.then_some(id.as_str())));
                });
                return;
            }
            match self.active {
                Pane::Changes if self.changes_open => self.changes_body(ui, actions, &id),
                Pane::Terminal if self.terminal_open => self.terminal_body(ui, actions, &id),
                Pane::Browser if self.browser_open => self.device_body(ui, devices::Kind::Browser),
                Pane::Simulator if self.sim_open => self.device_body(ui, devices::Kind::Simulator),
                Pane::Source if self.source_open => self.source_body(ui),
                Pane::File if self.file_open => self.side_file_body(ui),
                _ => {}
            }
        };
        if maximized {
            egui::CentralPanel::default().frame(frame).show(ui, body);
        } else {
            if t < 1.0 {
                // Keep the conversation visible as the panel slides out of a narrow window.
                let room = (ui.available_width() - CENTER_MIN).max(1.0);
                let width = (pane_w * t).clamp(1.0, room);
                egui::Panel::right("pane").frame(frame).exact_size(width).show(ui, |_| {});
            } else {
                let r = egui::Panel::right("pane").frame(frame).resizable(true).default_size(pane_w).size_range(PANE_MIN..=max_w).show(ui, body);
                self.pane_w = r.response.rect.width();
            }
        }
    }

    /// The chosen project, the current workspace, or the first available project.
    pub(super) fn source_project(&self) -> Option<&crate::model::Project> {
        self.scm_project.as_deref().and_then(|id| self.state.project(id))
            .or_else(|| {
                if self.state.code_mode {
                    self.code.project.as_deref().and_then(|id| self.state.project(id))
                } else {
                    None
                }
            })
            .or_else(|| self.target_project(self.state.selected.as_deref().unwrap_or(""))
                .and_then(|id| self.state.project(&id)))
            .or_else(|| self.state.projects.first())
    }

    /// The project's Git controls. The source sidebar has a separate workspace for the diff.
    pub(super) fn source_body(&mut self, ui: &mut egui::Ui) {
        let p = theme::pal(ui);
        let Some(project) = self.source_project() else {
            ui.label(RichText::new(tr("Add a project to see its source control.")).color(p.weak));
            return;
        };
        let project_id = project.id.clone();
        let mut picked = None;
        let width = ui.available_width() - f32::from(crate::scm::sidebar_scroll_margin(ui).right);
        let (response, label_rect, refresh) = crate::scm::selector_row(ui, width, &project.name, tr("Projects"), Some(tr("Refresh")), &p);
        let painter = ui.painter().with_clip_rect(label_rect);
        let mut label = egui::text::LayoutJob::simple_singleline(project.name.clone(), egui::FontId::proportional(14.0), p.text);
        label.wrap = egui::text::TextWrapping {
            max_width: label_rect.width(),
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        };
        let text = painter.layout_job(label);
        painter.galley(label_rect.left_center() - egui::vec2(0.0, text.size().y / 2.0), text, p.text);
        egui::Popup::menu(&response).align(egui::RectAlign::BOTTOM_START).width(width).show(|ui| {
            theme::menu_look(ui);
            for candidate in &self.state.projects {
                if theme::menu_option(ui, candidate.name.as_str(), candidate.id == project_id).clicked() {
                    picked = Some(candidate.id.clone());
                    ui.close();
                }
            }
        });
        let project_id = if let Some(id) = picked {
            self.scm_project = Some(id.clone());
            id
        } else {
            project_id
        };
        let Some(project) = self.state.project(&project_id) else { return };
        self.scm.set_dirs(project.roots().into_iter().map(std::path::PathBuf::from).collect());
        if refresh {
            self.scm.refresh();
        }
        ui.add_space(4.0);
        let height = ui.available_height();
        let width = ui.available_width();
        if !self.source_sidebar && self.scm.has_selection() {
            ui.allocate_ui(egui::vec2(width, height * 0.45), |ui| self.scm.sidebar(ui, &p));
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(4.0);
            self.scm.panel(ui, &p, false);
        } else {
            ui.allocate_ui(egui::vec2(width, height), |ui| self.scm.sidebar(ui, &p));
        }
        // a file the user asked to open goes to the editor
        if let Some(f) = self.scm.open_request.take() {
            if self.source_sidebar {
                self.scm.clear_selection();
            }
            self.code.set_project(Some(project_id));
            self.code.open(&f);
            self.state.code_mode = true;
            self.dirty = true;
        }
    }

    pub(super) fn source_diff_visible(&self) -> bool {
        self.source_sidebar && self.scm.has_selection()
    }

    pub(super) fn source_diff_panel(&mut self, ui: &mut egui::Ui) {
        let p = theme::pal(ui);
        if !self.sidebar_open {
            self.scm.poll(ui.ctx());
        }
        let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin::symmetric(14, 8));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| self.scm.panel(ui, &p, true));
    }

    /// The browser and the iOS Simulator the agent drives: their picture, and the user's own taps on it.
    fn device_body(&mut self, ui: &mut egui::Ui, kind: devices::Kind) {
        use devices::{Input, Kind};
        let p = theme::pal(ui);
        devices::set_ctx(ui.ctx());
        #[cfg(target_os = "macos")]
        let embedded = kind == Kind::Browser && devices::native::enabled();
        #[cfg(not(target_os = "macos"))]
        let embedded = false;
        if !embedded { devices::poll(kind); }
        ui.ctx().request_repaint_after(Duration::from_millis(500));
        let v = devices::view(kind);
        let slot = kind as usize;
        if self.dev_tex[slot].as_ref().is_none_or(|(seq, _)| *seq != v.seq) {
            if let Some(img) = v.image.as_ref().and_then(|b| attach::decode_bytes(b).ok()) {
                self.dev_tex[slot] = Some((v.seq, ui.ctx().load_texture(if kind == Kind::Browser { "browser-view" } else { "sim-view" }, img, egui::TextureOptions::LINEAR)));
            }
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if kind == Kind::Browser {
                if icons::button(ui, Icon::ChevronLeft, tr("Back"), false, &p).clicked() {
                    devices::user(kind, Input::Back);
                }
                if icons::button(ui, Icon::ChevronRight, tr("Forward"), false, &p).clicked() {
                    devices::user(kind, Input::Forward);
                }
                if icons::button(ui, Icon::Refresh, tr("Reload"), false, &p).clicked() {
                    devices::user(kind, Input::Reload);
                }
                // ends the browser process, whatever it is doing (the Dock's Quit does not reach it reliably)
                if devices::live() && icons::button(ui, Icon::Close, tr("Close the browser"), false, &p).clicked() {
                    devices::reset_browser();
                }
                let id = ui.make_persistent_id("browser-url");
                if !ui.memory(|m| m.has_focus(id)) {
                    self.browser_url = v.url.clone();
                }
                let out = crate::theme::input(ui, egui::TextEdit::singleline(&mut self.browser_url).id(id).hint_text(tr("Type a URL")).desired_width(f32::INFINITY));
                if out.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !self.browser_url.trim().is_empty() {
                    devices::user(kind, Input::Navigate(self.browser_url.clone()));
                }
            } else {
                if ui.button(tr("Boot a simulator")).clicked() {
                    devices::user(kind, Input::Boot);
                }
                ui.label(RichText::new(tr("The agent can install and run your app here.")).small().color(p.weak));
            }
        });
        ui.add_space(6.0);
        #[cfg(target_os = "macos")]
        if embedded {
            if !v.status.is_empty() {
                ui.label(RichText::new(tr(&v.status)).small().color(p.weak));
            }
            let rect = ui.allocate_space(ui.available_size()).1.intersect(ui.clip_rect());
            self.browser_rect = rect.is_positive().then_some(rect);
            return;
        }
        let Some((_, tex)) = self.dev_tex[slot].as_ref() else {
            let msg = if !v.status.is_empty() {
                tr(&v.status).to_string()
            } else if kind == Kind::Browser {
                tr("Type a URL above, or ask the agent to open a page.").to_string()
            } else {
                tr("No simulator is running. Boot one to start.").to_string()
            };
            ui.add_space(24.0);
            ui.vertical_centered(|ui| ui.label(RichText::new(msg).color(p.weak)));
            return;
        };
        let size = tex.size_vec2();
        let avail = ui.available_size();
        let live = kind == Kind::Browser && devices::live();
        if live { devices::fit(avail.x, avail.y); }
        let scale = (avail.x / size.x).min(avail.y / size.y).min(if kind == Kind::Simulator { 1.6 } else { 4.0 });
        let shown = size * scale;
        let slot_rect = ui.allocate_space(avail).1;
        let rect = egui::Rect::from_min_size(egui::pos2(slot_rect.center().x - shown.x / 2.0, slot_rect.top()), shown);
        let resp = ui.interact(rect, ui.make_persistent_id(("device-pic", slot)), egui::Sense::click_and_drag());
        ui.painter().image(tex.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
        ui.painter().rect_stroke(rect, 4.0, egui::Stroke::new(1.0, p.weak.gamma_multiply(0.4)), egui::StrokeKind::Outside);
        let to_px = |pos: egui::Pos2| ((pos.x - rect.left()) / scale, (pos.y - rect.top()) / scale);
        if live {
            live_input(ui, &resp, rect, scale);
        } else if kind == Kind::Browser {
            if resp.clicked() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    let (x, y) = to_px(pos);
                    devices::user(kind, Input::Click(x, y));
                }
            }
            if resp.hovered() {
                let dy = ui.input(|i| i.smooth_scroll_delta.y);
                if dy.abs() > 0.5 {
                    devices::user(kind, Input::Scroll(-dy / scale));
                }
            }
        } else {
            if resp.drag_started() {
                self.sim_drag = resp.interact_pointer_pos();
            }
            if resp.clicked() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    let (x, y) = to_px(pos);
                    devices::user(kind, Input::Click(x, y));
                }
            } else if resp.drag_stopped() {
                if let (Some(a), Some(b)) = (self.sim_drag.take(), resp.interact_pointer_pos()) {
                    let (x, y) = to_px(a);
                    let (x2, y2) = to_px(b);
                    devices::user(kind, Input::Swipe(x, y, x2, y2));
                }
            }
        }
    }

    fn terminal_body(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, id: &str) {
        let id = id.to_string();
        let Some(t) = self.state.thread(&id) else { return };
        // a thread that connected after the panel was opened gets its shell now
        if t.live && t.terminals.is_empty() && t.terminal_error.is_none() {
            let thread = id.clone();
            self.start_terminal(&thread);
        }
        let Some(t) = self.state.thread(&id) else { return };
        let p = theme::pal(ui);
        {
            let active = t.active_term.as_deref().and_then(|a| t.terminals.iter().find(|x| x.id == a)).or_else(|| t.terminals.last());
            let Some(term) = active else {
                ui.add_space(8.0);
                let msg = match (&t.terminal_error, t.live) {
                    (Some(e), _) => trf("Cannot open a terminal: {}", &[e]),
                    (None, true) => tr("Starting a shell…").to_string(),
                    (None, false) => tr("Send a message first: the shell runs on the machine the agent runs on.").to_string(),
                };
                ui.label(RichText::new(msg).weak());
                return;
            };
            // the terminal keeps its own slate look, whatever the window's theme
            let _ = &p;
            for o in terminal::show(ui, term, crate::termview::BG, crate::termview::FG, crate::termview::SELECTION, true) {
                actions.push(match o {
                    terminal::Out::Input(data) => Action::TermInput { thread: id.clone(), id: term.id.clone(), data },
                    terminal::Out::Resize { cols, rows } => Action::TermResize { thread: id.clone(), id: term.id.clone(), cols, rows },
                    terminal::Out::Restart => Action::TermRestart(id.clone(), term.id.clone()),
                });
            }
        }
    }

    fn changes_body(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, id: &str) {
        let id = id.to_string();
        let Some(t) = self.state.thread(&id) else { return };
        let p = theme::pal(ui);
        let focus = self.focus_file.clone();
        {
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled(t.live, egui::Button::new(RichText::new(tr("Checkpoint")).small())).clicked() {
                        actions.push(Action::Checkpoint(id.clone()));
                    }
                    if icons::button(ui, Icon::Refresh, tr("Refresh changes"), false, &p).clicked() {
                        actions.push(Action::RefreshDiff);
                    }
                });
            });
            ui.add_space(4.0);
            if !t.live {
                let waiting = t.connecting || self.reconnect.contains_key(&id);
                ui.label(RichText::new(if waiting { tr("connecting…") } else { tr("Send a message first: changes are read from the machine the agent runs on.") }).color(p.weak));
                return;
            }
            let label_of = |c: &Compare| match c {
                Compare::Latest => tr("Since the latest checkpoint").to_string(),
                Compare::Head => tr("Since the last commit (HEAD)").to_string(),
                Compare::Checkpoint(cid) => t.checkpoints.iter().find(|c| &c.id == cid).map(|c| c.label.clone()).unwrap_or_else(|| tr("A checkpoint").into()),
            };
            ui.scope(|ui| {
                // Keep the button outlines and dropdown arrow stationary across pointer states.
                let widgets = &mut ui.visuals_mut().widgets;
                for state in [&mut widgets.inactive, &mut widgets.hovered, &mut widgets.active, &mut widgets.open] {
                    state.expansion = 0.0;
                    state.bg_stroke = egui::Stroke::new(1.0, p.line);
                }
                egui::ComboBox::from_id_salt("compare").width(ui.available_width()).selected_text(label_of(&self.compare)).show_ui(ui, |ui| {
                    theme::menu_look(ui);
                    for c in [Compare::Latest, Compare::Head] {
                        if theme::menu_option(ui, label_of(&c), self.compare == c).clicked() {
                            actions.push(Action::Compare(c));
                        }
                    }
                    for cp in t.checkpoints.iter().rev() {
                        let c = Compare::Checkpoint(cp.id.clone());
                        if theme::menu_option(ui, cp.label.as_str(), self.compare == c).clicked() {
                            actions.push(Action::Compare(c));
                        }
                    }
                });
                // restoring needs a checkpoint to restore to
                let target = match &self.compare {
                    Compare::Head => None,
                    Compare::Checkpoint(cid) => t.checkpoints.iter().find(|c| &c.id == cid),
                    Compare::Latest => t.checkpoints.last(),
                };
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.visuals_mut().widgets.inactive.weak_bg_fill = p.card;
                    let button = egui::Button::new(RichText::new(tr("Restore files to this point")).color(if target.is_some() { p.bad } else { p.weak })).stroke(egui::Stroke::new(1.0, p.line));
                    if ui.add_enabled(target.is_some(), button).clicked() {
                        if let Some(c) = target {
                            actions.push(Action::AskRestore { thread: id.clone(), id: c.id.clone(), label: c.label.clone() });
                        }
                    }
                });
            });
            if let Some(note) = &t.restore_note {
                ui.label(RichText::new(note).small().color(p.weak));
            }
            ui.add_space(6.0);
            match &t.diff {
                None => {
                    ui.label(RichText::new(tr("Loading…")).color(p.weak));
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(e).color(p.bad));
                }
                Some(Ok(d)) if d.files.is_empty() => {
                    ui.label(RichText::new(tr("No changes.")).color(p.weak));
                }
                Some(Ok(d)) => {
                    let (a, r) = d.files.iter().fold((0, 0), |(a, r), f| (a + f.additions, r + f.deletions));
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(trf(if d.files.len() == 1 { "{} file changed" } else { "{} files changed" }, &[&d.files.len().to_string()])).color(p.weak));
                        ui.label(RichText::new(format!("+{a}")).color(p.ok).bold());
                        ui.label(RichText::new(format!("-{r}")).color(p.bad).bold());
                    });
                    ui.add_space(4.0);
                    if let Some(path) = &focus {
                        ui.horizontal(|ui| {
                            if ui.add(egui::Button::new(RichText::new(format!("\u{2039} {}", tr("All changes")))).frame(false)).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                actions.push(Action::ClearFocus);
                            }
                            ui.add(egui::Label::new(RichText::new(path).small().color(p.weak)).truncate());
                        });
                        if !d.files.iter().any(|f| &f.path == path) {
                            ui.label(RichText::new(tr("No changes in this file.")).color(p.weak));
                        }
                    }
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        for f in d.files.iter().filter(|f| focus.as_deref().is_none_or(|x| x == f.path)) {
                            let open = focus.is_some() || d.files.len() <= 3 || d.files.first().is_some_and(|x| x.path == f.path) || d.files.get(1).is_some_and(|x| x.path == f.path);
                            let state_id = ui.make_persistent_id(("file", &f.path));
                            let state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), state_id, open);
                            egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(10).inner_margin(Margin::same(8)).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                let mut state = state;
                                if focus.is_some() {
                                    state.set_open(true);
                                }
                                let header = ui.horizontal(|ui| {
                                    state.show_toggle_button(ui, icons::chevron_icon);
                                    {
                                        let (badge, color) = match f.status.as_str() {
                                            "A" => ("A", p.ok),
                                            "D" => ("D", p.bad),
                                            "R" => ("R", p.accent),
                                            _ => ("M", p.accent),
                                        };
                                        egui::Frame::new().fill(color.gamma_multiply(0.2)).corner_radius(4).inner_margin(Margin::symmetric(5, 1)).show(ui, |ui| {
                                            ui.label(RichText::new(badge).small().bold().color(color));
                                        });
                                        let (dir, name) = f.path.rsplit_once('/').map(|(d, n)| (format!("{d}/"), n.to_string())).unwrap_or((String::new(), f.path.clone()));
                                        // the file's menu on its name and its counts
                                        let full = changed_path(ui, &id, &f.path);
                                        let touch = |ui: &mut egui::Ui, label: egui::Label| {
                                            let r = ui.add(label.sense(egui::Sense::click()).selectable(false));
                                            file_menu::attach(&r, &full);
                                        };
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            touch(ui, egui::Label::new(RichText::new(format!("-{}", f.deletions)).small().color(p.bad)));
                                            touch(ui, egui::Label::new(RichText::new(format!("+{}", f.additions)).small().color(p.ok)));
                                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                                touch(ui, egui::Label::new(RichText::new(format!("{dir}{name}"))).truncate());
                                            });
                                        });
                                    }
                                });
                                state.show_body_indented(&header.response, ui, |ui| {
                                    let Some(patch) = d.patch.iter().find(|p| p.path == f.path) else { return };
                                    diff_lines(ui, patch, &p);
                                });
                            });
                            ui.add_space(6.0);
                        }
                    });
                }
            }
        }
    }
}

/// The live browser picture is used like the page itself: the mouse (move, buttons, wheel, double clicks) and the
/// keyboard go to Playwright's page once the picture has been clicked.
fn live_input(ui: &mut egui::Ui, resp: &egui::Response, rect: egui::Rect, scale: f32) {
    use serde_json::json;
    use std::sync::Mutex;
    // (a press began on the picture, the last pointer position sent, the last press for double clicks)
    type Live = (bool, Option<(i32, i32)>, Option<(Instant, egui::Pos2, u8)>);
    static STATE: Mutex<Live> = Mutex::new((false, None, None));
    let to_px = |pos: egui::Pos2| ((pos.x - rect.left()) / scale, (pos.y - rect.top()) / scale);
    let name = |b: egui::PointerButton| match b {
        egui::PointerButton::Primary => "left",
        egui::PointerButton::Secondary => "right",
        egui::PointerButton::Middle => "middle",
        _ => "none",
    };
    let (events, down) = ui.input(|i| (i.events.clone(), i.pointer.primary_down()));
    let mut st = STATE.lock().unwrap();
    for e in &events {
        match e {
            egui::Event::PointerButton { pos, button, pressed: true, .. } if rect.contains(*pos) && resp.hovered() => {
                resp.request_focus();
                st.0 = true;
                let clicks = match st.2 {
                    Some((at, p, n)) if at.elapsed() < Duration::from_millis(400) && p.distance(*pos) < 6.0 => (n + 1).min(3),
                    _ => 1,
                };
                st.2 = Some((Instant::now(), *pos, clicks));
                let (x, y) = to_px(*pos);
                devices::pw_input(json!({"type": "mouse", "kind": "down", "x": x, "y": y, "button": name(*button), "buttons": 1, "clicks": clicks}));
            }
            // a release counts even outside the picture, after a drag that began on it
            egui::Event::PointerButton { pos, button, pressed: false, .. } if st.0 => {
                st.0 = false;
                let (x, y) = to_px(*pos);
                let clicks = st.2.map_or(1, |s| s.2);
                devices::pw_input(json!({"type": "mouse", "kind": "up", "x": x, "y": y, "button": name(*button), "buttons": 0, "clicks": clicks}));
            }
            _ => {}
        }
    }
    if let Some(pos) = ui.input(|i| i.pointer.hover_pos()).filter(|p| (resp.hovered() && rect.contains(*p)) || st.0) {
        let (x, y) = to_px(pos);
        let at = (x.round() as i32, y.round() as i32);
        if st.1 != Some(at) {
            st.1 = Some(at);
            devices::pw_input(json!({"type": "mouse", "kind": "move", "x": x, "y": y, "button": if down { "left" } else { "none" }, "buttons": down as u8}));
        }
    }
    drop(st);
    if resp.hovered() {
        let d = ui.input(|i| i.smooth_scroll_delta);
        if d.length() > 0.5 {
            let (x, y) = ui.input(|i| i.pointer.hover_pos()).map_or((0.0, 0.0), to_px);
            devices::pw_input(json!({"type": "wheel", "x": x, "y": y, "dx": -d.x / scale, "dy": -d.y / scale}));
        }
    }
    if !resp.has_focus() {
        return;
    }
    // Tab, the arrows and Escape belong to the page now, not to the window's focus movement
    ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true }));
    const SPECIAL: [&str; 12] = ["Enter", "Backspace", "Tab", "Escape", "Delete", "ArrowLeft", "ArrowUp", "ArrowRight", "ArrowDown", "Home", "End", "PageUp"];
    for e in &events {
        match e {
            egui::Event::Text(t) | egui::Event::Paste(t) if !t.is_empty() => devices::pw_input(json!({"type": "text", "text": t})),
            egui::Event::Key { key, pressed, modifiers, .. } => {
                let k = key.name();
                if SPECIAL.contains(&k) || k == "PageDown" {
                    devices::pw_input(json!({"type": "key", "key": k, "down": pressed}));
                } else if *pressed && (modifiers.command || modifiers.ctrl) && k.len() == 1 && !matches!(k, "C" | "V" | "X") {
                    // Cmd/Ctrl+A, Z, F, ...: the page's own shortcut
                    devices::pw_input(json!({"type": "key", "key": k, "chord": true}));
                }
            }
            _ => {}
        }
    }
}
