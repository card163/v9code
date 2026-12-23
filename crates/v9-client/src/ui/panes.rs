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
        let side = if self.sidebar_open { self.side_w } else { 0.0 };
        let max_w = (ui.ctx().content_rect().width() - side - CENTER_MIN).clamp(PANE_MIN, 900.0);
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
                // sliding in or out
                egui::Panel::right("pane").frame(frame).exact_size((pane_w * t).max(1.0)).show(ui, |_| {});
            } else {
                let r = egui::Panel::right("pane").frame(frame).resizable(true).default_size(pane_w).size_range(PANE_MIN..=max_w).show(ui, body);
                self.pane_w = r.response.rect.width();
            }
        }
    }

    /// The project whose source control the tab shows: the one chosen from the sidebar, else the open thread's, else the first.
    fn source_project(&self) -> Option<crate::model::Project> {
        let valid = |id: &String| self.state.project(id).is_some();
        let id = self.scm_project.clone().filter(valid).or_else(|| self.state.selected.as_ref().and_then(|t| self.state.thread(t)).and_then(|t| t.project.clone()).filter(valid)).or_else(|| self.state.projects.first().map(|p| p.id.clone()));
        id.and_then(|id| self.state.project(&id).cloned())
    }

    /// Source control in the side pane: the project's changes above, and under them the diff of the chosen one.
    fn source_body(&mut self, ui: &mut egui::Ui) {
        let p = theme::pal(ui);
        let Some(project) = self.source_project() else {
            ui.label(RichText::new(tr("Add a project to see its source control.")).color(p.weak));
            return;
        };
        self.scm.set_dirs(project.roots().into_iter().map(std::path::PathBuf::from).collect());
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(RichText::new(&project.name).size(14.0).bold()).truncate());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icons::button(ui, Icon::Refresh, tr("Refresh"), false, &p).clicked() {
                    self.scm.refresh();
                }
            });
        });
        ui.add_space(4.0);
        let height = ui.available_height();
        let width = ui.available_width();
        if self.scm.has_selection() {
            ui.allocate_ui(egui::vec2(width, height * 0.45), |ui| self.scm.sidebar(ui, &p));
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(4.0);
            self.scm.panel(ui, &p);
        } else {
            ui.allocate_ui(egui::vec2(width, height), |ui| self.scm.sidebar(ui, &p));
        }
        // a file the user asked to open goes to the editor
        if let Some(f) = self.scm.open_request.take() {
            self.code.open(&f);
            self.state.code_mode = true;
            self.dirty = true;
        }
    }

    /// The browser and the iOS Simulator the agent drives: their picture, and the user's own taps on it.
    fn device_body(&mut self, ui: &mut egui::Ui, kind: devices::Kind) {
        use devices::{Input, Kind};
        let p = theme::pal(ui);
        devices::set_ctx(ui.ctx());
        devices::poll(kind);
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
        let scale = (avail.x / size.x).min(avail.y / size.y).min(if kind == Kind::Simulator { 1.6 } else { 4.0 });
        let shown = size * scale;
        let slot_rect = ui.allocate_space(avail).1;
        let rect = egui::Rect::from_min_size(egui::pos2(slot_rect.center().x - shown.x / 2.0, slot_rect.top()), shown);
        let resp = ui.interact(rect, ui.make_persistent_id(("device-pic", slot)), egui::Sense::click_and_drag());
        ui.painter().image(tex.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
        ui.painter().rect_stroke(rect, 4.0, egui::Stroke::new(1.0, p.weak.gamma_multiply(0.4)), egui::StrokeKind::Outside);
        let to_px = |pos: egui::Pos2| ((pos.x - rect.left()) / scale, (pos.y - rect.top()) / scale);
        if kind == Kind::Browser {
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
                    for c in [Compare::Latest, Compare::Head] {
                        if ui.selectable_label(self.compare == c, label_of(&c)).clicked() {
                            actions.push(Action::Compare(c));
                        }
                    }
                    for cp in t.checkpoints.iter().rev() {
                        let c = Compare::Checkpoint(cp.id.clone());
                        if ui.selectable_label(self.compare == c, &cp.label).clicked() {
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
