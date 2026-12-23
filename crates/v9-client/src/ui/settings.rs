//! The settings window and its pages.

use super::*;

impl App {
    pub(super) fn settings(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let p = palette_of(ctx);
        let mut open = true;
        let mut probe: Option<String> = None;
        let frame = egui::Frame::window(&ctx.global_style()).corner_radius(16).inner_margin(Margin::ZERO).shadow(egui::Shadow { offset: [0, 8], blur: 32, spread: 0, color: Color32::from_black_alpha(60) });
        let screen = ctx.content_rect();
        let size = egui::vec2((screen.width() - 80.0).clamp(420.0, 860.0), (screen.height() - 80.0).clamp(300.0, 640.0));
        if scrim(ctx, "settings_scrim") {
            open = false;
        }
        egui::Window::new(tr("Settings")).order(egui::Order::Foreground).title_bar(false).frame(frame).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).fixed_size(size).collapsible(false).show(ctx, |ui| {
            let nav_w = (size.x * 0.34).clamp(164.0, 220.0);
            let header_h = 44.0;
            ui.spacing_mut().item_spacing.y = 0.0;
            for style in [egui::TextStyle::Body, egui::TextStyle::Button] {
                ui.style_mut().text_styles.insert(style, egui::FontId::proportional(14.0));
            }
            self.settings_header(ui, &p, size.x, header_h, &mut open);
            let y = ui.cursor().top();
            ui.painter().hline(ui.max_rect().x_range(), y, egui::Stroke::new(1.0, p.line));
            let body_h = size.y - header_h;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                // ---- navigation
                self.settings_nav(ui, &p, nav_w, body_h);
                let x = ui.cursor().left();
                let top = ui.cursor().top();
                ui.painter().vline(x, top..=top + body_h, egui::Stroke::new(1.0, p.line));
                // ---- page
                let page_w = size.x - nav_w - 1.0;
                ui.allocate_ui_with_layout(egui::vec2(page_w, body_h), egui::Layout::top_down(egui::Align::Min), |ui| {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        egui::Frame::new().inner_margin(Margin::same(16)).show(ui, |ui| {
                            ui.set_width(page_w - 32.0 - 8.0);
                            ui.spacing_mut().item_spacing.y = 0.0;
                            self.settings_page(ui, &p, &mut probe);
                        });
                    });
                });
            });
        });
        if let Some(id) = probe {
            if let Some(c) = self.state.connection(&id) {
                self.probes.insert(id.clone(), "Testing…".into());
                self.backend.send(Cmd::Probe { connection: id, link: c.link() });
            }
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            open = false;
        }
        self.settings_open = open;
    }

    /// The title bar: "Settings" and the button that closes the window.
    fn settings_header(&mut self, ui: &mut egui::Ui, p: &theme::Palette, width: f32, header_h: f32, open: &mut bool) {
        ui.allocate_ui_with_layout(egui::vec2(width, header_h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.add_space(16.0);
            ui.label(RichText::new(tr("Settings")).size(15.0).bold());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(14.0);
                if icons::button(ui, Icon::Close, tr("Done"), false, p).clicked() {
                    *open = false;
                }
            });
        });
    }

    /// The list of pages at the left, with a search box over it.
    fn settings_nav(&mut self, ui: &mut egui::Ui, p: &theme::Palette, nav_w: f32, body_h: f32) {
        ui.allocate_ui_with_layout(egui::vec2(nav_w, body_h), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_min_height(body_h);
            egui::Frame::new().inner_margin(Margin::same(16)).show(ui, |ui| {
                ui.set_width(nav_w - 32.0);
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 1.0);
                // search
                // the look of every field: its fill and stroke, the rounding, and room round the text
                let (fill, stroke, radius) = (ui.visuals().extreme_bg_color, theme::input_stroke(ui), ui.visuals().widgets.inactive.corner_radius);
                egui::Frame::new().fill(fill).stroke(stroke).corner_radius(radius).inner_margin(Margin { left: 12, right: 8, top: 0, bottom: 0 }).show(ui, |ui| {
                    ui.set_height(32.0);
                    ui.horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let (r, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                        icons::paint(ui.painter(), Icon::Search, r, p.weak);
                        ui.add(egui::TextEdit::singleline(&mut self.settings_search).hint_text(tr("Search")).frame(egui::Frame::new()).margin(Margin::ZERO).desired_width(f32::INFINITY));
                    });
                });
                ui.add_space(10.0);
                let query = self.settings_search.trim().to_lowercase();
                egui::ScrollArea::vertical().id_salt("settings_nav").max_height(body_h - 71.0).show(ui, |ui| {
                    let mut last_group = 0;
                    for (i, page) in SETTINGS_PAGES.iter().enumerate() {
                        let label = tr(page.title);
                        if !query.is_empty() && !label.to_lowercase().contains(&query) && !page.title.to_lowercase().contains(&query) {
                            continue;
                        }
                        if page.group != last_group && last_group != 0 {
                            ui.add_space(11.0);
                            let y = ui.cursor().top();
                            ui.painter().hline(ui.max_rect().shrink(12.0).x_range(), y, egui::Stroke::new(1.0, p.line));
                            ui.add_space(12.0);
                        }
                        last_group = page.group;
                        let selected = self.settings_page == i;
                        let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
                        let hover_id = ui.make_persistent_id(("settings_nav_hover", i));
                        let hover = ui.ctx().animate_bool_with_time(hover_id, resp.hovered(), 0.14);
                        let highlight = r.shrink2(egui::vec2(0.0, 1.0));
                        if selected || resp.is_pointer_button_down_on() {
                            ui.painter().rect_filled(highlight, 8, p.line);
                        } else if hover > 0.0 {
                            ui.painter().rect_filled(highlight, 8, p.bubble.gamma_multiply(0.75 * hover));
                        }
                        let ink = p.text;
                        icons::paint(ui.painter(), page.icon, egui::Rect::from_center_size(r.left_center() + egui::vec2(18.0, 0.0), egui::vec2(18.0, 18.0)), ink);
                        ui.painter().text(r.left_center() + egui::vec2(40.0, 0.0), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(14.0), ink);
                        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            self.settings_page = i;
                        }
                    }
                });
            });
        });
    }

    /// The page chosen in the list: its title, its hint and its controls.
    fn settings_page(&mut self, ui: &mut egui::Ui, p: &theme::Palette, probe: &mut Option<String>) {
        let page = &SETTINGS_PAGES[self.settings_page.min(SETTINGS_PAGES.len() - 1)];
        ui.label(RichText::new(tr(page.title)).size(15.0).bold());
        if !page.hint.is_empty() {
            ui.add_space(4.0);
            ui.label(RichText::new(tr(page.hint)).color(p.weak));
        }
        ui.add_space(8.0);
        match page.title {
            "Connections" => self.settings_connections(ui, p, probe),
            "Usage" => self.settings_usage(ui, p),
            "About Us" => about_page(ui, p, &self.update),
            "Appearance" => {
                let mut theme = self.state.theme.clone();
                setting_row(ui, p, tr("Theme"), tr("Light, dark, or follow the system."), |ui| {
                    segmented(ui, p, &mut theme, &[("", tr("System")), ("light", tr("Light")), ("dark", tr("Dark"))]);
                });
                if theme != self.state.theme {
                    self.state.theme = theme.clone();
                    apply_theme(ui.ctx(), &theme);
                    self.dirty = true;
                }
            }
            "Agents" => {
                if let Some(on) = toggle_row(ui, p, tr("Let agents operate the app"), tr("The agent can look at the window (the thread, panes, project and open files), switch panes and threads, open project files in the editor and fill the message box. It cannot send messages, change settings or delete anything. On by default."), self.state.agent_app) {
                    self.state.agent_app = on;
                    crate::local::set_agent_app(on);
                    self.dirty = true;
                }
                if let Some(on) = toggle_row(ui, p, tr("Let agents make network requests"), tr("The agent can send web requests from this computer (to your servers, your intranet, any site) and read the answers. The first request to each host asks; anything that changes data always asks. On by default."), self.state.agent_http) {
                    self.state.agent_http = on;
                    crate::local::set_agent_http(on);
                    self.dirty = true;
                }
            }
            "Terminal" => {
                if let Some(on) = toggle_row(ui, p, tr("Let agents use the terminal"), tr("The agent can read the terminal panel and type into it, press keys and wait for output, to drive ssh, vim, a REPL or a dev server with you. Every typing asks you first, and you can step in at any time. On by default."), self.state.agent_terminal) {
                    self.state.agent_terminal = on;
                    crate::local::set_agent_terminal(on);
                    self.dirty = true;
                }
            }
            "Editor" => {
                if let Some(on) = toggle_row(ui, p, tr("Predict code with the agent"), tr("Greys in the code the agent expects after the caret while you type; Tab takes it, Esc dismisses it. Needs a connected agent, and sends the code around the caret to it."), self.state.inline_suggest) {
                    self.state.inline_suggest = on;
                    self.dirty = true;
                }
                let o = self.state.editor;
                let rows = [
                    (tr("Minimap"), tr("A small picture of the whole file at the right edge; click or drag to scroll."), o.minimap),
                    (tr("Sticky scroll"), tr("Keeps the lines of the classes, functions and blocks around the top line pinned at the top of the editor."), o.sticky_scroll),
                    (tr("Indent guides"), tr("Vertical lines at each indent level; the block with the caret is brighter."), o.indent_guides),
                    (tr("Bracket colours"), tr("Colours brackets by nesting depth, and unmatched ones red."), o.bracket_colours),
                ];
                for (i, (title, desc, cur)) in rows.into_iter().enumerate() {
                    if let Some(on) = toggle_row(ui, p, title, desc, cur) {
                        match i {
                            0 => self.state.editor.minimap = on,
                            1 => self.state.editor.sticky_scroll = on,
                            2 => self.state.editor.indent_guides = on,
                            _ => self.state.editor.bracket_colours = on,
                        }
                        self.dirty = true;
                    }
                }
            }
            _ => {
                let mut lang = self.state.language.clone();
                setting_row(ui, p, tr("Display language"), tr("Used for menus and messages in V9 Code."), |ui| {
                    segmented(ui, p, &mut lang, &[("", tr("System")), ("en", "English"), ("zh", "中文")]);
                });
                if lang != self.state.language {
                    self.state.language = lang.clone();
                    i18n::apply(&lang);
                    self.dirty = true;
                }
            }
        }
    }

    fn settings_usage(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let thread = self.state.selected.as_ref().and_then(|id| self.state.thread(id));
        let (spent, ctx) = thread.map(|t| (t.spent, t.usage)).unwrap_or((0, None));
        let weak = |ui: &mut egui::Ui, text: &str| {
            ui.label(RichText::new(text).color(p.weak));
        };
        setting_row(ui, p, tr("Tokens used in this conversation"), "", |ui| {
            ui.label(RichText::new(if thread.is_some() { tokens(spent) } else { "—".into() }).size(14.0));
        });
        if let Some((used, size)) = ctx {
            setting_row(ui, p, tr("Context window"), "", |ui| {
                ui.label(RichText::new(format!("{} / {}  ({}%)", tokens(used), tokens(size), (used as f64 / size.max(1) as f64 * 100.0).round() as u32)).size(14.0));
            });
        }
        let today = self.state.today_tokens();
        setting_row(ui, p, tr("Used today"), tr("Counted by this app across all threads, on this computer."), |ui| {
            ui.label(RichText::new(tokens(today)).size(14.0));
        });
        let week: u64 = self.state.daily.iter().filter(|(d, _)| *d + 7 > crate::model::local_day()).map(|(_, n)| n).sum();
        setting_row(ui, p, tr("Last 7 days"), "", |ui| {
            ui.label(RichText::new(tokens(week)).size(14.0));
        });
        let mut any = false;
        for c in self.state.connections.clone() {
            let Some((_, windows)) = self.state.limits.iter().find(|(k, _)| *k == c.id) else { continue };
            any = true;
            ui.add_space(14.0);
            ui.label(RichText::new(&c.name).size(15.0).bold());
            ui.add_space(8.0);
            for w in windows {
                quota_row(ui, p, w);
            }
        }
        if !any {
            setting_row(ui, p, tr("Account quota left"), tr("Shown once an agent that reports it (Claude Code) has answered."), |ui| weak(ui, "—"));
        }
    }

    /// The configured connections, each with Test, Edit and Remove.
    fn connection_rows(&mut self, ui: &mut egui::Ui, p: &theme::Palette, probe: &mut Option<String>) {
        let mut remove = None;
        let mut edit: Option<Connection> = None;
        for c in &self.state.connections {
            let result = self.probes.get(&c.id);
            let color = match result.map(String::as_str) {
                Some(r) if r.starts_with("Connected") => p.ok,
                Some(r) if r.starts_with("Failed") => p.bad,
                Some(_) => p.accent,
                None => p.weak,
            };
            let agent = if c.agent.is_empty() { String::new() } else { trf(", agent {}", &[&c.agent]) };
            let desc = format!("{}{agent}", c.address);
            row_frame(ui, p, |ui| {
                split_row(ui, 0.6, |ui| {
                    ui.horizontal(|ui| {
                        // the agent's mark, with the test result as a dot in its corner
                        let brand = icons::Brand::detect(&[c.agent.as_str(), c.name.as_str()]);
                        let (r, _) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::hover());
                        icons::paint_brand(ui.painter(), brand, r.center(), 20.0, p.text);
                        let corner = r.center() + egui::vec2(9.0, 9.0);
                        ui.painter().circle_filled(corner, 5.0, p.bg);
                        ui.painter().circle_filled(corner, 3.5, color);
                        ui.add_space(6.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&c.name).size(14.0));
                            ui.add_space(2.0);
                            ui.label(RichText::new(&desc).small().color(p.weak));
                            if let Some(r) = result {
                                ui.add_space(2.0);
                                ui.label(RichText::new(probe_text(r)).small().color(color));
                            }
                        });
                    });
                }, |ui| {
                    if dialog_button(ui, tr("Remove"), true).clicked() {
                        remove = Some(c.id.clone());
                    }
                    if dialog_button(ui, tr("Test"), true).clicked() {
                        *probe = Some(c.id.clone());
                    }
                    if dialog_button(ui, tr("Edit"), true).clicked() {
                        edit = Some(c.clone());
                    }
                });
            });
        }
        if let Some(id) = remove {
            if self.editing_connection.as_deref() == Some(id.as_str()) {
                self.editing_connection = None;
                self.add_connection = Connection::default();
            }
            self.state.delete_connection(&id);
            self.dirty = true;
        }
        if let Some(c) = edit {
            self.editing_connection = Some(c.id.clone());
            self.add_connection = c;
            self.sniffed = None;
            self.sniff_due = None;
        }
    }

    fn settings_connections(&mut self, ui: &mut egui::Ui, p: &theme::Palette, probe: &mut Option<String>) {
        self.connection_rows(ui, p, probe);
        self.server_trends(ui, p);
        self.connection_form(ui, p);
    }

    /// The form that adds a connection, or edits the one being edited.
    fn connection_form(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        ui.add_space(18.0);
        let editing = self.editing_connection.clone();
        ui.label(RichText::new(tr(if editing.is_some() { "Edit connection" } else { "Add a connection" })).size(14.0).bold());
        ui.add_space(3.0);
        ui.label(RichText::new(tr("Each connection is a V9 proxy address plus its access token.")).small().color(p.weak));
        ui.add_space(12.0);
        field(ui, p, tr("Name"), |ui| crate::theme::input(ui, egui::TextEdit::singleline(&mut self.add_connection.name).hint_text(tr("Home server")).desired_width(f32::INFINITY).margin(Margin::symmetric(8, 6))));
        field(ui, p, tr("Address"), |ui| crate::theme::input(ui, egui::TextEdit::singleline(&mut self.add_connection.address).hint_text("192.168.1.8:8765").desired_width(f32::INFINITY).margin(Margin::symmetric(8, 6))));
        // say why an address cannot work as soon as it is typed, not after a failed handshake
        let address_error = if self.add_connection.address.trim().is_empty() { None } else { v9_core::link::check_address(&self.add_connection.address).err() };
        if let Some(e) = &address_error {
            ui.label(RichText::new(i18n::address_error(e)).small().color(p.bad));
        }
        self.token_field(ui, p);
        // once address and token are filled in and typing pauses, ask the proxy which agents it has
        let key = format!("{}\n{}", self.add_connection.address.trim(), self.add_connection.token);
        let can_ask = !self.add_connection.address.trim().is_empty() && !self.add_connection.token.is_empty() && address_error.is_none();
        self.ask_for_agents(ui, key.clone(), can_ask);
        self.agent_field(ui, p, &key);
        let c = &self.add_connection;
        let ok = !c.address.trim().is_empty() && !c.token.is_empty() && address_error.is_none();
        ui.add_space(4.0);
        self.connection_buttons(ui, &editing, ok);
    }

    /// The access token: hidden unless the eye is clicked.
    fn token_field(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        field(ui, p, tr("Access token"), |ui| {
            // one id for reading and writing: a child `ui` would hand out a different one each side
            let key = egui::Id::NULL.with("show_token");
            let shown = ui.ctx().data(|d| d.get_temp::<bool>(key)).unwrap_or(false);
            let mut input = None;
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 34.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let tip = if shown { tr("Hide token") } else { tr("Show token") };
                if icons::button(ui, if shown { Icon::EyeOff } else { Icon::Eye }, tip, false, p).clicked() {
                    ui.ctx().data_mut(|d| d.insert_temp(key, !shown));
                }
                let w = ui.available_width();
                input = Some(crate::theme::input(ui, egui::TextEdit::singleline(&mut self.add_connection.token).password(!shown).hint_text(tr("Token")).desired_width(w).margin(Margin::symmetric(8, 6))));
            });
            input.unwrap()
        });
    }

    /// Once the address and the token are there and typing pauses, asks the proxy which agents it has.
    fn ask_for_agents(&mut self, ui: &mut egui::Ui, key: String, can_ask: bool) {
        if !can_ask {
            self.sniffed = None;
            self.sniff_due = None;
        } else if self.sniffed.as_ref().is_none_or(|(k, _)| *k != key) {
            match &self.sniff_due {
                Some((k, at)) if *k == key => {
                    if at.elapsed() >= Duration::from_millis(700) {
                        self.sniff_due = None;
                        self.sniffed = Some((key.clone(), Sniff::Asking));
                        let link = v9_core::link::ProxyLink::new(self.add_connection.address.trim().to_string(), self.add_connection.token.clone());
                        self.backend.send(Cmd::ListAgents { key: key.clone(), link });
                    } else {
                        ui.ctx().request_repaint_after(Duration::from_millis(200));
                    }
                }
                _ => {
                    self.sniff_due = Some((key.clone(), Instant::now()));
                    ui.ctx().request_repaint_after(Duration::from_millis(750));
                }
            }
        }
    }

    /// The agent name: a list when the proxy named its agents, else a text box with a note on why.
    fn agent_field(&mut self, ui: &mut egui::Ui, p: &theme::Palette, key: &str) {
        let found = match &self.sniffed {
            Some((k, Sniff::Found(names, default))) if *k == key && !names.is_empty() => Some((names.clone(), default.clone())),
            _ => None,
        };
        let note = match &self.sniffed {
            Some((k, Sniff::Asking)) if *k == key => Some((tr("Looking for agents…").to_string(), p.weak)),
            Some((k, Sniff::Failed(e))) if *k == key => Some((trf("Could not list the agents ({}); type a name instead.", &[e]), p.weak)),
            Some((k, Sniff::Found(names, _))) if *k == key && names.is_empty() => Some((tr("This proxy does not list its agents; type a name instead.").to_string(), p.weak)),
            _ => None,
        };
        field(ui, p, tr("Agent name (optional)"), |ui| {
            if let Some((names, default)) = &found {
                let agent = &mut self.add_connection.agent;
                let shown = if agent.is_empty() { tr("Default agent").to_string() } else { agent.clone() };
                egui::ComboBox::from_id_salt("pick_agent").width(ui.available_width()).selected_text(shown).show_ui(ui, |ui| {
                    let default_label = match default {
                        Some(d) => format!("{} ({d})", tr("Default agent")),
                        None => tr("Default agent").to_string(),
                    };
                    if ui.selectable_label(agent.is_empty(), default_label).clicked() {
                        agent.clear();
                    }
                    for n in names {
                        if ui.selectable_label(agent.eq_ignore_ascii_case(n), n).clicked() {
                            *agent = n.clone();
                        }
                    }
                });
                // keep a name that is no longer offered visible rather than silently dropping it
                if !agent.is_empty() && !names.iter().any(|n| n.eq_ignore_ascii_case(agent)) {
                    ui.label(RichText::new(agent.as_str()).small().color(p.bad));
                }
            } else {
                crate::theme::input(ui, egui::TextEdit::singleline(&mut self.add_connection.agent).hint_text(tr("The proxy's default agent")).desired_width(f32::INFINITY).margin(Margin::symmetric(8, 6)));
                if let Some((text, color)) = &note {
                    ui.add_space(3.0);
                    ui.label(RichText::new(text).small().color(*color));
                }
            }
            ui.allocate_response(egui::vec2(0.0, 0.0), egui::Sense::hover())
        });
    }

    /// Save (or Add connection) and, when editing, Cancel.
    fn connection_buttons(&mut self, ui: &mut egui::Ui, editing: &Option<String>, ok: bool) {
        ui.horizontal(|ui| {
            if dialog_button(ui, tr(if editing.is_some() { "Save" } else { "Add connection" }), ok).clicked() {
                let mut c = std::mem::take(&mut self.add_connection);
                c.address = c.address.trim().to_string();
                if c.name.trim().is_empty() {
                    c.name = c.address.clone();
                }
                match &editing {
                    Some(id) => {
                        c.id = id.clone();
                        if let Some(slot) = self.state.connections.iter_mut().find(|x| x.id == *id) {
                            *slot = c;
                        }
                        self.probes.remove(id);
                    }
                    None => {
                        c.id = new_id();
                        self.state.connections.push(c);
                    }
                }
                self.editing_connection = None;
                self.sniffed = None;
                self.sniff_due = None;
                self.dirty = true;
            }
            if editing.is_some() && dialog_button(ui, tr("Cancel"), true).clicked() {
                self.editing_connection = None;
                self.add_connection = Connection::default();
                self.sniffed = None;
                self.sniff_due = None;
            }
        });
    }
}

/// A connection test result as shown: stored in English, drawn in the current language.
fn probe_text(r: &str) -> String {
    if let Some(rest) = r.strip_prefix("Connected: ") {
        trf("Connected: {}", &[rest])
    } else if let Some(rest) = r.strip_prefix("Failed: ") {
        trf("Failed: {}", &[rest])
    } else {
        tr(r).to_string()
    }
}

/// A conversation as Markdown, for "Export conversation".
pub(super) fn thread_markdown(t: &crate::model::Thread) -> String {
    let mut out = format!("# {}\n\n", t.title);
    for i in &t.items {
        match i {
            Item::User(u) => out.push_str(&format!("## You\n\n{}\n\n", crate::runtime::attachments::display(u))),
            Item::Agent(a) => out.push_str(&format!("## Assistant\n\n{a}\n\n")),
            _ => {}
        }
    }
    out.trim_end().to_string() + "\n"
}
