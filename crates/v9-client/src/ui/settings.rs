//! Settings navigation and pages.

use super::*;

const EDITOR_FONT_PENDING: &str = "settings_editor_font_pending";

impl App {
    pub(super) fn open_settings_page(&mut self, title: &str) {
        self.settings_search.clear();
        self.settings_page = SETTINGS_PAGES.iter().position(|page| page.title == title).unwrap_or(0);
        self.settings_open = true;
    }

    /// The settings categories occupy the resource sidebar.
    pub(super) fn settings_sidebar(&mut self, ui: &mut egui::Ui) {
        let p = theme::pal(ui);
        let width = if self.state.code_mode { self.code_w } else { self.side_w };
        let width = width.min(ui.available_width() * 0.38);
        let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin { left: 10, right: 10, top: 8, bottom: 8 });
        egui::Panel::left("settings_sidebar").exact_size(width).frame(frame).show(ui, |ui| {
            let search = theme::input_with(
                ui,
                egui::TextEdit::singleline(&mut self.settings_search).hint_text(tr("Search")).desired_width(f32::INFINITY),
                Margin { left: 32, right: 8, top: 8, bottom: 8 },
            );
            let icon = egui::Rect::from_center_size(search.rect.left_center() + egui::vec2(17.0, 0.0), egui::vec2(16.0, 16.0));
            icons::paint(ui.painter(), Icon::Search, icon, p.weak);
            ui.add_space(8.0);
            let query = self.settings_search.trim().to_lowercase();
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                let mut last_group = None;
                for (i, page) in SETTINGS_PAGES.iter().enumerate() {
                    let label = tr(page.title);
                    if !query.is_empty() && !label.to_lowercase().contains(&query) && !page.title.to_lowercase().contains(&query) {
                        continue;
                    }
                    if last_group.is_some_and(|group| group != page.group) {
                        ui.add_space(10.0);
                        ui.separator();
                        ui.add_space(10.0);
                    }
                    last_group = Some(page.group);

                    let selected = self.settings_page == i;
                    let (row, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
                    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListItem, true, selected, label));
                    if selected || response.hovered() || response.has_focus() {
                        ui.painter().rect_filled(row, 8.0, if selected { p.line } else { p.bubble });
                    }
                    let icon = egui::Rect::from_center_size(row.left_center() + egui::vec2(18.0, 0.0), egui::vec2(18.0, 18.0));
                    icons::paint(ui.painter(), page.icon, icon, p.weak);
                    let painter = ui.painter().with_clip_rect(row.shrink2(egui::vec2(6.0, 0.0)));
                    painter.text(row.left_center() + egui::vec2(36.0, 0.0), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(14.0), p.text);
                    if response.clicked() {
                        self.settings_page = i;
                    }
                }
            });
        });
    }

    /// The selected settings page fills the main area and scrolls independently of the categories.
    pub(super) fn settings_content(&mut self, ui: &mut egui::Ui) {
        let p = theme::pal(ui);
        let mut probe = None;
        let frame = egui::Frame::new().fill(p.bg);
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            for style in [egui::TextStyle::Body, egui::TextStyle::Button] {
                ui.style_mut().text_styles.insert(style, egui::FontId::proportional(14.0));
            }
            egui::ScrollArea::vertical()
                .id_salt(("settings_content", self.settings_page))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    egui::Frame::new().inner_margin(Margin::symmetric(20, 18)).show(ui, |ui| {
                        let width = ui.available_width().min(820.0);
                        ui.vertical_centered(|ui| {
                            ui.allocate_ui_with_layout(egui::vec2(width, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                                ui.set_width(width);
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
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.settings_open = false;
        }
    }

    /// The page chosen in the list: its title, its hint and its controls.
    fn settings_page(&mut self, ui: &mut egui::Ui, p: &theme::Palette, probe: &mut Option<String>) {
        let page = &SETTINGS_PAGES[self.settings_page.min(SETTINGS_PAGES.len() - 1)];
        if page.title != "Usage" {
            self.close_usage_dialogs();
        }
        if page.title != "Editor" {
            self.apply_pending_editor_font(ui.ctx());
        }
        ui.label(RichText::new(tr(page.title)).size(20.0).bold());
        if !page.hint.is_empty() {
            ui.add_space(4.0);
            ui.label(RichText::new(tr(page.hint)).color(p.weak));
        }
        ui.add_space(8.0);
        match page.title {
            "Account" => self.settings_account(ui, p),
            "Connections" => self.settings_connections(ui, p, probe),
            "Self-hosted GitLab" => self.teams.gitlab_settings(ui, &self.path),
            "Usage" => self.settings_usage(ui, p),
            "Skills" => self.settings_skills(ui, p),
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
                if let Some(on) = toggle_row(ui, p, tr("Let agents operate the app"), tr("The agent can look at the window (the thread, panes, project and open files), switch panes and threads, open project files in the editor, fill the message box, and open sub-threads for parts of a big task (each runs its own agent turn, listed under the thread). It can also list projects and conversations, read them and send messages into them, such as a project's conversation. It can also read team issues, comment on them and write private messages to team members, in your name. It cannot change settings or delete anything. On by default."), self.state.agent_app) {
                    self.state.agent_app = on;
                    crate::local::set_agent_app(on);
                    self.dirty = true;
                }
                if let Some(on) = toggle_row(ui, p, tr("Let agents make network requests"), tr("The agent can send web requests from this computer (to your servers, your intranet, any site) and read the answers. The first request to each host asks; anything that changes data always asks. On by default."), self.state.agent_http) {
                    self.state.agent_http = on;
                    crate::local::set_agent_http(on);
                    self.dirty = true;
                }
                if let Some(on) = toggle_row(ui, p, tr("Show the agent's browser window"), tr("The agent's browser opens as a real Google Chrome window you can watch and use, instead of running in the background. Some sites block background browsers. Needs Google Chrome (or Edge, Chromium) installed. Takes effect on the browser's next start. On by default."), self.state.browser_visible) {
                    self.state.browser_visible = on;
                    crate::local::set_browser_visible(on);
                    // the running browser restarts in the new mode on the agent's next use
                    crate::devices::reset_browser();
                    self.dirty = true;
                }
            }
            "Speech recognition" => self.settings_voice(ui, p),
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
                self.editor_font_rows(ui, p);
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
                if let Some(on) = settings_widgets::toggle_row(ui, p, tr("Notification sounds"), tr("Team messages, team news and bots each have a sound of their own, with their notifications."), !self.state.mute_sounds) {
                    self.state.mute_sounds = !on;
                    self.dirty = true;
                }
            }
        }
    }

    /// Font family, size and line height of the code editor.
    fn editor_font_rows(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let family_id = ui.make_persistent_id("editor_font_family");
        // the families that no font file was found for, looked up once per text
        let missing = |ui: &egui::Ui, list: &str| -> Vec<String> {
            let id = family_id.with("missing");
            if let Some((for_list, names)) = ui.data(|d| d.get_temp::<(String, Vec<String>)>(id)) {
                if for_list == list {
                    return names;
                }
            }
            let names = crate::code::resolve(list).1;
            ui.data_mut(|d| d.insert_temp(id, (list.to_string(), names.clone())));
            names
        };
        let mut family = self.state.editor_font.clone();
        let mut applied = false;
        row_frame(ui, p, |ui| {
            ui.label(RichText::new(tr("Font family")).size(14.0));
            ui.add_space(6.0);
            ui.label(RichText::new(tr("A comma separated list, tried in order: fonts are found by the name of their file in the system font folders. Applied when you leave the field.")).color(p.weak));
            ui.add_space(8.0);
            let r = crate::theme::input(ui, egui::TextEdit::singleline(&mut family).hint_text("JetBrains Mono, Consolas, 'Courier New', monospace").desired_width(f32::INFINITY).margin(Margin::symmetric(8, 6)));
            applied = r.lost_focus();
            let gone = missing(ui, &self.state.editor_font);
            if !gone.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new(trf("Not found: {}", &[&gone.join(", ")])).color(egui::Color32::from_rgb(214, 96, 96)));
            }
        });
        let changed = family != self.state.editor_font;
        self.state.editor_font = family;
        if changed {
            ui.data_mut(|d| d.insert_temp(egui::Id::unique(EDITOR_FONT_PENDING), true));
            self.dirty = true;
        }
        if applied {
            self.apply_pending_editor_font(ui.ctx());
        }
        let o = self.state.editor;
        if let Some(v) = number_row(ui, p, tr("Font size"), tr("The size of the code, in points."), o.font_size, 8.0..=40.0) {
            self.state.editor.font_size = v;
            self.dirty = true;
        }
        if let Some(v) = number_row(ui, p, tr("Line height"), tr("The height of a line, in points; 0 follows the font size."), o.line_height, 0.0..=100.0) {
            self.state.editor.line_height = v;
            self.dirty = true;
        }
    }

    /// Apply an edited font when its field loses focus or the editor settings are left.
    pub(super) fn apply_pending_editor_font(&self, ctx: &egui::Context) {
        let pending = ctx.data_mut(|d| d.remove_temp::<bool>(egui::Id::unique(EDITOR_FONT_PENDING)));
        if pending == Some(true) {
            crate::ui::install_fonts_with(ctx, &self.state.editor_font);
        }
    }

    fn settings_usage(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let selected = self.state.selected.as_deref().and_then(|id| self.state.thread(id));
        let active = selected.map(|thread| thread.connection.as_str());
        let live = selected.filter(|thread| thread.live).map(|thread| thread.id.as_str());
        self.agent_usage.retain(|id, _| self.state.connection(id).is_some());
        if self.state.connections.is_empty() {
            ui.weak(tr("Add an agent connection to see its quota."));
            return;
        }
        let connections = self.state.connections.iter().filter(|c| active == Some(c.id.as_str()))
            .chain(self.state.connections.iter().filter(|c| active != Some(c.id.as_str())));
        for (index, connection) in connections.enumerate() {
            ui.add_space(if index == 0 { 14.0 } else { 26.0 });
            let is_active = active == Some(connection.id.as_str());
            let usage = self.agent_usage.entry(connection.id.clone()).or_default();
            usage.use_link(&connection.link());
            let live_windows = usage.windows();
            let windows = live_windows.unwrap_or_else(|| {
                self.state.limits.iter().find(|(id, _)| id == &connection.id)
                    .map_or(&[], |(_, windows)| windows.as_slice())
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(10.0, 4.0);
                ui.label(RichText::new(&connection.name).size(16.0).line_height(Some(23.0)).bold());
                if is_active {
                    ui.label(RichText::new(tr("Current agent")).size(12.5).color(p.weak));
                }
                if live_windows.is_none() && !windows.is_empty() {
                    ui.label(RichText::new(tr("Last reported quota")).size(12.5).color(p.weak));
                }
            });
            ui.add_space(10.0);
            if windows.is_empty() {
                ui.label(RichText::new(tr("Quota unavailable")).size(13.0).line_height(Some(19.0)).color(p.weak));
            } else {
                quota_card(ui, p, windows);
            }
            ui.add_space(10.0);
            usage.show_reset(ui, p, &self.backend, live.filter(|_| is_active));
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
            // a connection from the platform: no address, no port
            let desc = if c.is_preset() { tr("Provided by the platform").to_string() } else { format!("{}{agent}", c.address) };
            row_frame(ui, p, |ui| {
                let details = |ui: &mut egui::Ui| {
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
                };
                let buttons = |ui: &mut egui::Ui| {
                    if dialog_button(ui, tr("Remove"), true).clicked() {
                        remove = Some(c.id.clone());
                    }
                    if dialog_button(ui, tr("Test"), true).clicked() {
                        *probe = Some(c.id.clone());
                    }
                    if !c.is_preset() && dialog_button(ui, tr("Edit"), true).clicked() {
                        edit = Some(c.clone());
                    }
                };
                if ui.available_width() < 530.0 {
                    details(ui);
                    ui.add_space(8.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center).with_main_wrap(true), buttons);
                } else {
                    split_row(ui, 0.6, details, buttons);
                }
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
        self.platform_connections(ui, p);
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
                    theme::menu_look(ui);
                    let default_label = match default {
                        Some(d) => format!("{} ({d})", tr("Default agent")),
                        None => tr("Default agent").to_string(),
                    };
                    if theme::menu_option(ui, default_label, agent.is_empty()).clicked() {
                        agent.clear();
                    }
                    for n in names {
                        if theme::menu_option(ui, n.as_str(), agent.eq_ignore_ascii_case(n)).clicked() {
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
                            if slot.link() != c.link() {
                                self.agent_usage.remove(id);
                                self.state.limits.retain(|(connection, _)| connection != id);
                            }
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
