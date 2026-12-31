//! The message box: input, attachments, pickers, voice and the activity line.

use super::*;

pub(super) fn plugin_tools() -> impl Iterator<Item = (&'static str, &'static str, &'static str, Icon)> {
    [
        ("documents", "Documents", "Create and edit documents", Icon::PluginDocuments),
        ("pdf", "PDF", "Read, create and verify PDFs", Icon::PluginPdf),
        ("spreadsheets", "Spreadsheets", "Create and edit spreadsheets", Icon::Spreadsheet),
        ("browser", "Browser", "Control the in-app browser", Icon::PluginBrowser),
        ("computer", "Computer", "Control Mac apps", Icon::PluginComputer),
    ].into_iter().filter(|(name, ..)| {
        matches!(*name, "browser" | "spreadsheets")
            || (matches!(*name, "documents" | "pdf") && cfg!(any(windows, target_os = "macos")))
            || (*name == "computer" && cfg!(target_os = "macos"))
    })
}

// egui counts characters, String ranges count bytes. Match the same token boundaries as send.
fn plugin_range(text: &str, cursor: usize) -> Option<std::ops::Range<usize>> {
    let end = text.char_indices().nth(cursor).map_or(text.len(), |(i, _)| i);
    let start = text[..end].rfind('@')?;
    if start > 0 && !text[..start].ends_with(char::is_whitespace) { return None; }
    if !text[start + 1..end].chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_')) { return None; }
    let tail = text[end..].find(char::is_whitespace).unwrap_or(text.len() - end);
    if !text[end..end + tail].chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_')) { return None; }
    Some(start..end + tail)
}

#[test]
fn platform_plugin_list() {
    let names: Vec<_> = plugin_tools().map(|(name, ..)| name).collect();
    assert_eq!(names.contains(&"computer"), cfg!(target_os = "macos"));
    for tool in ["documents", "pdf"] {
        assert_eq!(names.contains(&tool), cfg!(any(windows, target_os = "macos")));
    }
}

#[test]
fn plugin_mentions() {
    assert_eq!(plugin_range("@", 1), Some(0..1));
    assert_eq!(plugin_range("请 @pd 继续", 4), Some(4..7));
    assert_eq!(plugin_range("a@pdf", 5), None);
    assert_eq!(plugin_range("@pdf 已选", 7), None);
    assert_eq!(plugin_range("@p，", 2), None);
}

/// What the parts of one frame of the message box share.
struct BoxFrame {
    /// An empty thread id is the start page: sending makes a new thread.
    start: bool,
    busy: bool,
    box_id: egui::Id,
    /// The outline of the box (it changes with focus, and while pictures are dragged over it).
    stroke: egui::Stroke,
    /// The hint shown in the empty box.
    hint: String,
    /// Enter, the send button or a finished dictation asked to send.
    go: bool,
    /// Cmd+U or the + menu asked for the file / folder picker.
    pick_files: bool,
    pick_folder: bool,
    /// A slash command picked in the + menu, to put in the text.
    insert: Option<String>,
}

/// The keys of the box this frame.
struct BoxKeys {
    /// Enter was pressed in the box.
    enter: bool,
    /// The agent's guess at the next message, shown in the empty box.
    suggestion: Option<String>,
    pick_files: bool,
}

impl BoxFrame {
    /// The text field: one line while the text is one line, growing to a scrolling box. True when
    /// the text takes more than one line.
    fn text_box(&self, ui: &mut egui::Ui, id: &str, width: f32, margin: Margin, fixed_h: Option<f32>, text: &mut String) -> bool {
        let mut lines = 1;
        ui.allocate_ui_with_layout(egui::vec2(width, 200.0), egui::Layout::top_down(egui::Align::Min), |ui| {
            // no minimum height: a scroll area would keep 64px even for one line
            egui::ScrollArea::vertical().id_salt(("composer-scroll", id)).max_height(200.0).min_scrolled_height(0.0).auto_shrink([false, true]).show(ui, |ui| {
                let mut edit = egui::TextEdit::multiline(text).id(self.box_id).frame(egui::Frame::NONE).margin(margin).desired_rows(1).desired_width(f32::INFINITY).lock_focus(true).hint_text(self.hint.clone());
                if let Some(h) = fixed_h {
                    edit = edit.min_size(egui::vec2(width, h)).align(egui::Align2::LEFT_CENTER);
                }
                let out = edit.show(ui);
                lines = out.galley.rows.len();
            });
        });
        lines > 1
    }

    /// The button at the right: stop while a turn runs, send (when there is something) otherwise.
    /// `Some(true)` when stop was clicked, `Some(false)` for send.
    fn send_button(&self, ui: &mut egui::Ui, can: bool, p: &theme::Palette) -> Option<bool> {
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(30.0, 30.0), egui::Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).tip(if self.busy { tr("Stop") } else { tr("Send (Enter)") });
        let c = rect.center();
        if self.busy {
            let phase = ui.input(|i| (i.time % 1.6) as f32) * std::f32::consts::TAU / 1.6;
            let ring = p.text; // same colour as the stop square
            let painter = ui.painter();
            painter.circle_stroke(c, 11.5, egui::Stroke::new(1.5, ring.gamma_multiply(0.24)));
            let arc: Vec<_> = (0..=24)
                .map(|i| c + egui::Vec2::angled(phase + i as f32 * 0.1) * 11.5)
                .collect();
            painter.add(egui::Shape::line(arc.clone(), egui::Stroke::new(4.5, ring.gamma_multiply(0.14))));
            painter.add(egui::Shape::line(arc, egui::Stroke::new(1.8, ring)));
            ui.ctx().request_repaint_after(Duration::from_millis(32));
            ui.painter().rect_filled(egui::Rect::from_center_size(c, egui::vec2(12.0, 12.0)), 3.0, p.text);
        } else {
            let fill = if can { p.accent } else { p.bubble };
            let fill = if resp.hovered() && can { fill.gamma_multiply(0.85) } else { fill };
            ui.painter().rect_filled(rect, 10.0, fill);
            // the return mark: down, then left with an arrow head
            let st = egui::Stroke::new(1.8, if can { Color32::WHITE } else { p.weak });
            ui.painter().line_segment([c + egui::vec2(5.5, -6.0), c + egui::vec2(5.5, 1.0)], st);
            ui.painter().line_segment([c + egui::vec2(5.5, 1.0), c + egui::vec2(-6.0, 1.0)], st);
            ui.painter().line_segment([c + egui::vec2(-6.0, 1.0), c + egui::vec2(-2.0, -3.0)], st);
            ui.painter().line_segment([c + egui::vec2(-6.0, 1.0), c + egui::vec2(-2.0, 5.0)], st);
        }
        resp.clicked().then_some(self.busy)
    }
}

impl App {
    /// The rounded input box with the send/stop button, and a quiet status line under it.
    pub(super) fn composer(&mut self, ui: &mut egui::Ui, id: &str, actions: &mut Vec<Action>, p: &theme::Palette) {
        // an empty id is the start page: sending makes a new thread
        let start = id.is_empty();
        let busy = !start && self.state.thread(id).is_some_and(|t| t.busy);
        self.composer_status(ui, id, busy, p);
        let box_id = ui.make_persistent_id(("composer", id));
        self.refresh_mention(id);
        let focused = ui.ctx().memory(|m| m.has_focus(box_id));
        if self.slash_dismissed.as_ref() != Some(&self.draft.text) || !focused {
            self.slash_dismissed = None;
        }
        let mention = egui::TextEdit::load_state(ui.ctx(), box_id)
            .and_then(|st| st.cursor.char_range())
            .filter(|r| focused && r.is_empty() && self.slash_dismissed.is_none())
            .and_then(|r| plugin_range(&self.draft.text, r.primary.index.into()));
        let mut list = if let Some(range) = &mention {
            let query = self.draft.text[range.start + 1..range.end].to_ascii_lowercase();
            let tools = plugin_tools().filter(|(name, ..)| name.starts_with(&query) || (*name == "spreadsheets" && "excel".starts_with(&query)))
                .map(|(name, _, desc, _)| (name.to_owned(), tr(desc).to_string()));
            // the user's skills after the tools
            let skills = self.skills.mention.iter().filter(|s| s.name.to_ascii_lowercase().starts_with(&query) && !plugin_tools().any(|(name, ..)| name == s.name))
                .map(|s| (s.name.clone(), s.description.clone()));
            // the bots, who take what is said to them with the conversation so far
            let own = self.state.thread_bot(id).map(|b| b.id.clone());
            let bots = self.state.bot.profiles.iter().filter(|b| !b.mention().is_empty() && Some(&b.id) != own.as_ref() && b.mention().to_lowercase().starts_with(&query))
                .map(|b| (b.mention(), b.instructions.clone()));
            tools.chain(bots).chain(skills).collect()
        } else {
            self.slash_matches(id, focused)
        };
        if list.is_empty() { self.slash_sel = 0; }
        self.completion_keys(ui, box_id, &mut list, mention.clone());
        let keys = self.composer_keys(ui, id, box_id, focused, busy);
        let stroke = egui::Stroke::new(1.0, if focused { p.weak.gamma_multiply(0.45) } else { p.line });
        // an agent that does not take images (known once it is connected) gets none
        let no_images = self.state.thread(id).is_some_and(|t| t.takes_images == Some(false));
        let remote = self.state.thread(id).is_some_and(|t| t.remote.is_some());
        if remote {
            let dropped = ui.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
            if !dropped.is_empty() {
                self.add_paths(ui.ctx(), id, dropped.iter().map(|f| f.path().to_path_buf()).collect());
            }
        }
        let dictated = self.take_box_inputs(ui, focused, no_images);
        let dragging = !no_images && ui.input(|i| !i.raw.hovered_files.is_empty());
        let stroke = if dragging { egui::Stroke::new(2.0, p.accent) } else { stroke };
        let hint = if dragging && remote { tr("Drop files or pictures to attach them") } else if dragging { tr("Drop pictures to attach them") } else if busy { tr("Enter to queue the next message") } else { tr("Ask anything. Shift+Enter or Ctrl+Enter for a new line.") };
        let hint = match &keys.suggestion {
            Some(sug) if !dragging => format!("{sug}   Tab"),
            _ => hint.to_string(),
        };
        // what went wrong, in a line above the box, level with its text
        if let Some(tex) = self.viewing.clone() {
            if lightbox(ui.ctx(), egui::Id::NULL.with("draft_lightbox"), &tex, self.viewing_pic.as_deref().map(super::file_menu::Pic::Pixels)) {
                self.viewing = None;
                self.viewing_pic = None;
            }
        }
        self.expire_errors(ui);
        self.connection_lost_notice(ui, id, p);
        self.alert_lines(ui, id, p);
        self.problem_lines(ui, p);
        if let Some((sent,total)) = self.remote.progress(id) {
            ui.add(egui::ProgressBar::new(sent as f32 / total.max(1) as f32).text(format!("{}  {:.1} / {:.1} MiB", tr("Sending files"), sent as f64 / 1048576., total as f64 / 1048576.)));
        }
        let mut bf = BoxFrame { start, busy, box_id, stroke, hint, go: keys.enter || dictated, pick_files: keys.pick_files, pick_folder: false, insert: None };
        // the file open in the editor, offered as a dashed chip above the text (as VS Code does)
        let open_file: Option<std::path::PathBuf> = if self.state.code_mode {
            self.code.tabs.get(self.code.active).map(|t| t.path.clone()).filter(|f| !self.draft.files.contains(f) && !self.draft.snippets.iter().any(|s| s.path == *f))
        } else {
            None
        };
        let has_chips = open_file.is_some() || !self.draft.files.is_empty() || !self.draft.snippets.is_empty();
        let boxed = egui::Frame::new().fill(p.card).stroke(bf.stroke).corner_radius(22).inner_margin(if self.composer_multi || !self.draft.images.is_empty() || has_chips { Margin { left: 14, right: 12, top: 14, bottom: 8 } } else { Margin { left: 8, right: 8, top: 6, bottom: 6 } }).show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.poll_draft_images(ui);
            if has_chips {
                self.draft_chips(ui, &open_file, p);
            }
            if !self.draft.images.is_empty() {
                self.draft_images(ui, id, p);
            }
            self.input_row(ui, id, actions, p, &mut bf);
        });
        self.box_rect = Some(boxed.response.rect);
        if let Some(name) = self.completion_popup(ui, &list, if mention.is_some() { '@' } else { '/' }, p) {
            self.accept_completion(ui, box_id, &name, mention);
        }
        if let Some(c) = bf.insert {
            self.draft.text = if self.draft.text.trim().is_empty() { c } else { format!("{}{}{}", self.draft.text, if self.draft.text.ends_with(char::is_whitespace) { "" } else { " " }, c) };
        }
        if bf.pick_files || bf.pick_folder {
            let mut dialog = rfd::FileDialog::new();
            if let Some(dir) = self.target_project(id).and_then(|p| self.state.project(&p).map(|p| p.path.clone())).map(std::path::PathBuf::from).or_else(dirs::home_dir) {
                dialog = dialog.set_directory(dir);
            }
            let paths = if bf.pick_folder { dialog.set_title(tr("Add folder")).pick_folder().into_iter().collect() } else { dialog.set_title(tr("Add files or photos")).pick_files().unwrap_or_default() };
            self.add_paths(ui.ctx(), id, paths);
        }
        if bf.go {
            if busy && self.state.thread(id).is_some_and(|t| t.remote.is_some()) && !(self.draft.files.is_empty() && self.draft.images.is_empty()) {
                actions.push(Action::Send(id.to_string()));
            } else if busy {
                // a turn is running: keep the message for when it ends
                let mut text = std::mem::take(&mut self.draft.text).trim().to_string();
                let images = std::mem::take(&mut self.draft.images);
                // Word, Excel and text files go with the queued message, as lines the connection uploads
                let (docs, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.draft.files).into_iter().partition(|f| crate::doctext::kind(f).is_some());
                self.draft.files = rest;
                for f in &docs {
                    text.push_str(&format!("\n{}", crate::runtime::attachments::mark(f)));
                }
                // the pieces of code go in as they are: the chips cannot wait in the box
                let pieces = std::mem::take(&mut self.draft.snippets);
                if !pieces.is_empty() {
                    let blocks: Vec<String> = pieces.iter().map(|s| self.snippet_of(s).mark()).collect();
                    text = format!("{}\n{text}", blocks.join("\n"));
                }
                if !text.trim().is_empty() || !images.is_empty() {
                    self.queue.entry(id.to_string()).or_default().push((text.trim().to_string(), images));
                }
            } else {
                actions.push(if start { Action::StartThread } else { Action::Send(id.to_string()) });
            }
        }
        self.composer_footer(ui, id, start, actions, p);
    }

    /// Above the box: what the agent is doing while a turn runs, or that the connection dropped and
    /// is being brought back.
    fn composer_status(&mut self, ui: &mut egui::Ui, id: &str, busy: bool, p: &theme::Palette) {
        if busy {
            self.busy_since.entry(id.to_string()).or_insert_with(Instant::now);
        } else {
            self.busy_since.remove(id);
        }
        if self.state.thread(id).is_some_and(|t| t.live && t.recovering) {
            ui.horizontal(|ui| {
                ui.add_space(16.);
                ui.add(icons::spinner(p.accent));
                ui.label(RichText::new(tr("Connection lost. Reconnecting to the same session…")).size(13.).color(p.weak));
            });
            ui.add_space(6.);
        } else if busy {
            self.activity_line(ui, id, p);
        } else if let Some(&(n, _)) = self.reconnect.get(id) {
            // the connection dropped and is being brought back
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                ui.add(icons::spinner(p.accent));
                ui.label(RichText::new(trf("Connection lost. Reconnecting… (try {} of {})", &[&n.to_string(), &RECONNECT_TRIES.to_string()])).size(13.0).color(p.weak));
            });
            ui.add_space(6.0);
        }
    }

    /// Shift+Enter or Ctrl+Enter breaks the line, Enter sends, Tab takes the agent's
    /// suggestion, Cmd+U picks files.
    fn composer_keys(&mut self, ui: &mut egui::Ui, id: &str, box_id: egui::Id, focused: bool, busy: bool) -> BoxKeys {
        if focused {
            multiline_shortcuts(ui);
        }
        let enter = focused && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        // the agent's guess at the next message shows in the empty box; Tab takes it
        let suggestion = if busy || !self.draft.text.is_empty() { None } else { self.state.thread(id).and_then(|t| t.suggestion.clone()) };
        // Tab never leaves the box (`lock_focus` below) and never types a tab: it only takes the suggestion
        let tab = focused && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab));
        if tab && suggestion.is_some() {
            self.draft.text = suggestion.clone().unwrap_or_default();
            if let Some(t) = self.state.thread_mut(id) {
                t.suggestion = None;
            }
            // egui moves focus on Tab before we see the key: take it back, with the cursor after the text
            let mut st = egui::TextEdit::load_state(ui.ctx(), box_id).unwrap_or_default();
            let end = egui::text::CCursor::new(self.draft.text.chars().count());
            st.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
            st.store(ui.ctx(), box_id);
            ui.memory_mut(|m| m.request_focus(box_id));
        }
        if std::mem::take(&mut self.focus_box) {
            ui.memory_mut(|m| m.request_focus(box_id));
        }
        let pick_files = focused && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::U));
        BoxKeys { enter, suggestion, pick_files }
    }

    /// Pictures pasted or dropped, and a finished dictation. True when the dictation asks to send.
    fn take_box_inputs(&mut self, ui: &mut egui::Ui, focused: bool, no_images: bool) -> bool {
        let mut send = false;
        // a screenshot or copied picture: egui reports it as PasteImage when the clipboard has no text
        if focused {
            let pasted: Vec<Arc<egui::ColorImage>> = ui.input_mut(|i| {
                let mut got = Vec::new();
                i.events.retain(|e| match e {
                    egui::Event::PasteImage(img) => {
                        got.push(img.clone());
                        false
                    }
                    _ => true,
                });
                got
            });
            if !pasted.is_empty() {
                self.paste_error = no_images.then(|| tr("this agent does not take images").to_string());
            }
            for img in pasted.into_iter().filter(|_| !no_images) {
                self.draft.images.push(Pasted::from_pixels(img));
            }
        }
        // picture files dropped on the window
        let dropped: Vec<egui::DroppedFileHandle> = ui.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
        if !dropped.is_empty() {
            self.paste_error = no_images.then(|| tr("this agent does not take images").to_string());
        }
        for f in dropped.into_iter().filter(|_| !no_images) {
            self.draft.images.push(Pasted::from_file(f.path().to_path_buf()));
        }
        // dictation finished: its text goes into the box (and is sent, for the waveform button)
        if let Some(r) = self.voice.take_result() {
            match r {
                Ok(_) if self.voice_fetching => {
                    // the model has just arrived: carry on with the recording the user asked for
                    self.voice_fetching = false;
                    self.voice.start(&self.voice_lang, &self.state.voice_device);
                }
                Ok(t) if !t.is_empty() => {
                    let sep = if self.draft.text.is_empty() || self.draft.text.ends_with(char::is_whitespace) { "" } else { " " };
                    self.draft.text.push_str(&format!("{sep}{t}"));
                    send |= std::mem::take(&mut self.voice_send);
                }
                Ok(_) => self.voice_send = false,
                Err(e) => {
                    self.voice_fetching = false;
                    self.voice_send = false;
                    self.voice_error = Some(e);
                }
            }
        }
        if self.voice.phase() != crate::voice::Phase::Idle {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        send
    }

    /// Errors fade away by themselves: a while after they appeared (longer when there is something
    /// to click).
    fn expire_errors(&mut self, ui: &mut egui::Ui) {
        let current = self.voice_error.clone().or_else(|| self.paste_error.clone());
        match (&current, &self.notice_seen) {
            (None, _) => self.notice_seen = None,
            (Some(c), Some((seen, _))) if c == seen => {}
            (Some(c), _) => self.notice_seen = Some((c.clone(), Instant::now())),
        }
        if let Some((_, since)) = &self.notice_seen {
            let ttl = Duration::from_secs(if self.voice_error.as_deref().is_some_and(crate::voice::is_permission_problem) { 20 } else { 8 });
            if since.elapsed() >= ttl {
                self.voice_error = None;
                self.paste_error = None;
                self.notice_seen = None;
            } else {
                ui.ctx().request_repaint_after(ttl - since.elapsed());
            }
        }
    }

    /// The connection did not come back: said for a few seconds above the box.
    fn connection_lost_notice(&mut self, ui: &mut egui::Ui, id: &str, p: &theme::Palette) {
        // the connection did not come back
        if let Some(at) = self.gave_up.get(id).copied() {
            if at.elapsed() < Duration::from_secs(10) {
                ui.horizontal(|ui| {
                    ui.add_space(16.0);
                    ui.label(RichText::new(tr("Connection lost. It reconnects on your next message.")).size(13.0).color(p.bad));
                });
                ui.add_space(6.0);
                ui.ctx().request_repaint_after(Duration::from_secs(10) - at.elapsed());
            } else {
                self.gave_up.remove(id);
            }
        }
    }

    /// Passing problems of this thread, counted, fading out after a while.
    fn alert_lines(&mut self, ui: &mut egui::Ui, id: &str, p: &theme::Palette) {
        const ALERT_TTL: Duration = Duration::from_secs(10);
        const FADE: Duration = Duration::from_millis(800);
        let mut shown: Vec<(String, u32, f32)> = Vec::new();
        let mut next: Option<Duration> = None;
        if let Some(t) = self.state.thread_mut(id) {
            t.alerts.retain(|a| a.at.elapsed() < ALERT_TTL);
            for a in &t.alerts {
                let left = ALERT_TTL.saturating_sub(a.at.elapsed());
                // the last moments fade out; while one is fading the screen keeps redrawing
                let opacity = (left.as_secs_f32() / FADE.as_secs_f32()).min(1.0);
                shown.push((a.text.clone(), a.count, opacity));
                let wake = if left <= FADE { Duration::from_millis(16) } else { left - FADE };
                next = Some(next.map_or(wake, |n| n.min(wake)));
            }
        }
        for (text, count, opacity) in shown {
            ui.horizontal_wrapped(|ui| {
                ui.set_opacity(opacity);
                ui.add_space(16.0);
                let label = if count > 1 { format!("{}  ×{count}", tr(&text)) } else { tr(&text).to_string() };
                ui.label(RichText::new(label).size(13.0).color(p.bad));
            });
            ui.add_space(4.0);
        }
        if let Some(n) = next {
            ui.ctx().request_repaint_after(n);
        }
    }

    /// What went wrong with voice input or a pasted image, in a line above the box, with how to fix
    /// a missing microphone permission.
    fn problem_lines(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let problem = self.voice_error.as_ref().map(|e| trf("Voice input failed: {}", &[tr(e)])).or_else(|| self.paste_error.as_ref().map(|e| trf("Attachment error: {}", &[tr(e)])));
        if let Some(text) = problem {
            let perm = self.voice_error.as_deref().is_some_and(crate::voice::is_permission_problem);
            ui.horizontal_wrapped(|ui| {
                ui.add_space(16.0);
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.label(RichText::new(text).size(13.0).color(p.bad));
                if perm && crate::voice::CAN_OPEN_SETTINGS && ui.add(egui::Button::new(RichText::new(tr("Open microphone settings")).size(13.0).color(p.accent)).frame(false)).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    crate::voice::open_privacy_settings();
                }
            });
            if perm {
                // how to allow it differs by system
                let how = if cfg!(target_os = "macos") {
                    tr("System Settings > Privacy & Security > Microphone: turn on V9 Code, then try again. Or pick another microphone in the menu next to the buttons.")
                } else if cfg!(windows) {
                    tr("Settings > Privacy & security > Microphone: turn on microphone access and \"Let desktop apps access your microphone\", then try again. Or pick another microphone in the menu next to the buttons.")
                } else {
                    tr("Check that the microphone is not muted and is the input chosen in your system's sound settings, or pick another one in the menu next to the buttons.")
                };
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(16.0);
                    ui.label(RichText::new(how).size(12.5).color(p.weak));
                });
            }
            ui.add_space(6.0);
        }
    }

    /// Pictures still being prepared are picked up; a failed one leaves a note.
    fn poll_draft_images(&mut self, ui: &mut egui::Ui) {
        // pictures still being prepared are picked up here; a failed one leaves a note
        let mut failed = Vec::new();
        for (n, img) in self.draft.images.iter_mut().enumerate() {
            match img.poll(ui.ctx()) {
                Some(Err(e)) => failed.push((n, e)),
                Some(Ok(())) => {}
                None => ui.ctx().request_repaint_after(Duration::from_millis(30)),
            }
        }
        for (n, e) in failed.into_iter().rev() {
            self.draft.images.remove(n);
            self.paste_error = Some(e);
        }
    }

    /// The files of the draft as chips above the text, and the file open in the editor offered as a
    /// dashed chip (as VS Code does).
    /// Word, Excel and text files in the box, as cards: a badge with the type, the name cut in the
    /// middle, the folder below it and a round close button on the corner.
    fn draft_cards(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let mut remove = None;
        let home = dirs::home_dir();
        let any = self.draft.files.iter().any(|f| crate::doctext::kind(f).is_some());
        if !any {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(10.0, 10.0);
            for (n, f) in self.draft.files.iter().enumerate().filter(|(_, f)| crate::doctext::kind(f).is_some()) {
                let dir = f.parent().map(|d| match home.as_ref().and_then(|h| d.strip_prefix(h).ok()) {
                    Some(rel) if rel.as_os_str().is_empty() => "~".to_string(),
                    Some(rel) => format!("~/{}", rel.display()),
                    None => d.display().to_string(),
                }).unwrap_or_default();
                if attachment_card(ui, p, f, &dir, Some(("card-close", n))) {
                    remove = Some(n);
                }
            }
        });
        if let Some(n) = remove {
            self.draft.files.remove(n);
        }
        ui.add_space(6.0);
    }

    fn draft_chips(&mut self, ui: &mut egui::Ui, open_file: &Option<std::path::PathBuf>, p: &theme::Palette) {
        let mut remove: Option<usize> = None;
        let mut add: Option<std::path::PathBuf> = None;
        self.draft_cards(ui, p);
        let files: Vec<(usize, std::path::PathBuf)> = self.draft.files.iter().cloned().enumerate().filter(|(_, f)| crate::doctext::kind(f).is_none()).collect();
        if open_file.is_none() && files.is_empty() && self.draft.snippets.is_empty() {
            return;
        }
        let mut drop_piece: Option<usize> = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            // pieces of code from the editor lead: `name:29-31`
            for (n, s) in self.draft.snippets.iter().enumerate() {
                if snippet_chip(ui, &s.name, &s.path, &if s.first == s.last { s.first.to_string() } else { format!("{}-{}", s.first, s.last) }, ChipLead::Remove, p).clicked() {
                    drop_piece = Some(n);
                }
            }
            let offered = open_file.iter().map(|f| (f, false, 0usize)).chain(files.iter().map(|(i, f)| (f, true, *i)));
            for (f, attached, orig) in offered {
                let name = f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                let galley = ui.painter().layout_no_wrap(name.clone(), egui::FontId::proportional(13.5), p.text);
                let size = egui::vec2(8.0 + 14.0 + 6.0 + 16.0 + 6.0 + galley.size().x + 10.0, 26.0);
                let (rect, chip) = ui.allocate_exact_size(size, egui::Sense::click());
                let tip = if attached { tr("Remove file") } else { tr("Add file to chat") };
                let chip = chip.on_hover_cursor(egui::CursorIcon::PointingHand).tip(format!("{}\n{tip}", f.display()));
                super::file_menu::attach(&chip, f);
                if chip.hovered() {
                    ui.painter().rect_filled(rect, 6, p.bubble);
                }
                let r = rect.shrink(0.5);
                if attached {
                    ui.painter().rect_stroke(r, 6, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
                } else {
                    let pts = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
                    ui.painter().add(egui::Shape::dashed_line(&pts, egui::Stroke::new(1.0, p.line), 3.0, 3.0));
                }
                let lead = egui::Rect::from_center_size(egui::pos2(rect.left() + 15.0, rect.center().y), egui::vec2(14.0, 14.0));
                if attached {
                    let c = lead.center();
                    let st = egui::Stroke::new(1.4, p.weak);
                    for d in [egui::vec2(1.0, 1.0), egui::vec2(1.0, -1.0)] {
                        ui.painter().line_segment([c - d * 4.0, c + d * 4.0], st);
                    }
                } else {
                    icons::paint(ui.painter(), Icon::Plus, lead, p.weak);
                }
                crate::code::paint_file_icon(ui.painter(), &name, egui::pos2(rect.left() + 36.0, rect.center().y), p);
                ui.painter().galley(egui::pos2(rect.left() + 50.0, rect.center().y - galley.size().y / 2.0), galley, p.text);
                if chip.clicked() {
                    if attached {
                        remove = Some(orig);
                    } else {
                        add = Some(f.clone());
                    }
                }
            }
        });
        if let Some(n) = drop_piece {
            self.draft.snippets.remove(n);
            self.focus_box = true;
        }
        if let Some(n) = remove {
            if n < self.draft.files.len() {
                self.draft.files.remove(n);
            }
        }
        if let Some(f) = add {
            self.draft.files.push(f);
            self.focus_box = true;
        }
        ui.add_space(6.0);
    }

    /// The pictures of the draft as thumbnails above the text: click to enlarge, a cross to remove.
    fn draft_images(&mut self, ui: &mut egui::Ui, id: &str, p: &theme::Palette) {
        let mut remove = None;
        let mut enlarge = None;
        ui.horizontal_wrapped(|ui| {
            for (n, img) in self.draft.images.iter().enumerate() {
                let h = 64.0;
                let w = (h * img.size[0] as f32 / img.size[1].max(1) as f32).clamp(24.0, 160.0);
                let (rect, view) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
                match &img.thumb {
                    Some(t) => egui::Image::new((t.id(), rect.size())).corner_radius(8).paint_at(ui, rect),
                    None => {
                        ui.painter().rect_filled(rect, 8, p.bubble);
                        ui.put(egui::Rect::from_center_size(rect.center(), egui::vec2(18.0, 18.0)), icons::spinner(p.weak));
                    }
                }
                ui.painter().rect_stroke(rect, 8, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
                if img.thumb.is_some() {
                    let view = view.on_hover_cursor(egui::CursorIcon::ZoomIn);
                    // the original pixels when there are some, else the file they came from
                    let pic = match (&img.full, &img.path) {
                        (Some(full), _) => Some(super::file_menu::Pic::Pixels(full)),
                        (None, Some(path)) => Some(super::file_menu::Pic::File(path)),
                        _ => None,
                    };
                    if let Some(pic) = pic {
                        super::file_menu::attach_image(&view, pic, None);
                    }
                    if view.clicked() {
                        enlarge = Some(n);
                    }
                }
                let cross = egui::Rect::from_center_size(rect.right_top() + egui::vec2(-9.0, 9.0), egui::vec2(18.0, 18.0));
                let resp = ui.interact(cross, ui.make_persistent_id(("remove-image", id, n)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).tip(tr("Remove image"));
                ui.painter().circle_filled(cross.center(), 8.0, Color32::from_black_alpha(if resp.hovered() { 200 } else { 140 }));
                let st = egui::Stroke::new(1.5, Color32::WHITE);
                for d in [egui::vec2(1.0, 1.0), egui::vec2(1.0, -1.0)] {
                    ui.painter().line_segment([cross.center() - d * 3.0, cross.center() + d * 3.0], st);
                }
                if resp.clicked() {
                    remove = Some(n);
                }
            }
        });
        if let Some(n) = remove {
            self.draft.images.remove(n);
        }
        if let Some(n) = enlarge {
            let pasted = &self.draft.images[n];
            // the original pixels when there are some (the sent copy is scaled to 2000px)
            let full = pasted.full.clone().or_else(|| pasted.path.as_deref().and_then(|p| attach::decode_file(p).ok()).map(Arc::new));
            if let Some(full) = full {
                self.viewing = Some(ui.ctx().load_texture("draft-full", attach::fit_texture((*full).clone()), egui::TextureOptions::LINEAR));
                self.viewing_pic = Some(full);
            } else if let Ok(image) = pasted.pending.wait() {
                self.viewing = pic_texture(ui.ctx(), ui.make_persistent_id(("draft-view", n, image.data.len())), &image.data);
                self.viewing_pic = {
                    use base64::Engine;
                    base64::engine::general_purpose::STANDARD.decode(&image.data).ok().and_then(|b| attach::decode_bytes(&b).ok()).map(Arc::new)
                };
            }
        }
        ui.add_space(8.0);
    }

    /// Inside the box: the text and, in one row, the + menu, the voice buttons and the send / stop
    /// button. One row while the text is one line; with a second line (or pictures) the box opens up,
    /// text above and the buttons beneath it.
    fn input_row(&mut self, ui: &mut egui::Ui, id: &str, actions: &mut Vec<Action>, p: &theme::Palette, bf: &mut BoxFrame) {
        let (start, busy) = (bf.start, bf.busy);
        // precomputed for the pieces below
        let typed = !self.draft.text.trim().is_empty() || !self.draft.images.is_empty() || !self.draft.files.is_empty() || !self.draft.snippets.is_empty();
        let can = busy || (typed && (!start || self.connection_for_new().is_some()));
        // one row while the text is one line; with a second line (or pictures) the box opens up:
        // text above, the + menu and the send button in a row beneath it
        let multi = self.composer_multi || !self.draft.images.is_empty();
        let mut multi_now = false;
        let mut clicked = None;
        let phase = self.voice.phase();
        let (level, lang) = (self.voice.level(), self.voice_lang.clone());
        let voice_w = if phase == crate::voice::Phase::Idle { 80.0 } else { 250.0 };
        let mut vact = None;
        let vui = VoiceUi { phase, level, lang: &lang, devices: &self.voice_devices, device: &self.state.voice_device, hold: self.state.voice_hold, held: self.voice_held };
        if multi {
            multi_now = bf.text_box(ui, id, ui.available_width(), Margin { left: 6, right: 6, top: 2, bottom: 10 }, None, &mut self.draft.text);
        }
        let row_h = if multi { 32.0 } else { 30.0 };
        let (row, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row_h), egui::Sense::hover());
        let at = |l: f32, r: f32| egui::Rect::from_min_max(egui::pos2(l, row.min.y), egui::pos2(r, row.max.y));
        let stop_w = if busy { 36.0 } else { 0.0 };
        // with the box open the send button sits at the right end of this row, beside the voice buttons
        let stop_w = if multi { 36.0 } else { stop_w };
        let vox = at(row.max.x - stop_w - voice_w, row.max.x - stop_w);
        let vlayout = egui::Layout::left_to_right(egui::Align::Center);
        let plus_rect = at(row.min.x, row.min.x + 32.0);
        if !multi {
            ui.scope_builder(egui::UiBuilder::new().max_rect(plus_rect).layout(vlayout), |ui| self.plus_menu(ui, id, actions, p, bf));
            ui.scope_builder(egui::UiBuilder::new().max_rect(vox).layout(if phase == crate::voice::Phase::Idle { vlayout } else { egui::Layout::right_to_left(egui::Align::Center) }), |ui| vact = voice_controls(ui, &vui, p));
            if busy {
                ui.scope_builder(egui::UiBuilder::new().max_rect(at(row.max.x - 30.0, row.max.x)).layout(vlayout), |ui| clicked = bf.send_button(ui, can, p));
            }
            let text_rect = egui::Rect::from_min_max(egui::pos2(row.min.x + 36.0, row.min.y), egui::pos2(vox.min.x - 6.0, row.max.y));
            ui.scope_builder(egui::UiBuilder::new().max_rect(text_rect), |ui| {
                // one line, centred on the row of the buttons beside it
                multi_now = bf.text_box(ui, id, text_rect.width(), Margin::symmetric(4, 0), Some(row_h), &mut self.draft.text);
            });
        } else {
            // text above, then the row of + and the buttons (the text box sits where the row was reserved)
            ui.scope_builder(egui::UiBuilder::new().max_rect(plus_rect).layout(vlayout), |ui| self.plus_menu(ui, id, actions, p, bf));
            ui.scope_builder(egui::UiBuilder::new().max_rect(vox).layout(if phase == crate::voice::Phase::Idle { vlayout } else { egui::Layout::right_to_left(egui::Align::Center) }), |ui| vact = voice_controls(ui, &vui, p));
            ui.scope_builder(egui::UiBuilder::new().max_rect(at(row.max.x - 30.0, row.max.x)).layout(vlayout), |ui| clicked = bf.send_button(ui, can, p));
        }
        self.apply_voice_act(vact);
        match clicked {
            Some(true) => actions.push(Action::Stop(id.to_string())),
            Some(false) => bf.go = true,
            None => {}
        }
        if self.draft.text.is_empty() && self.draft.images.is_empty() {
            self.composer_multi = false;
        } else if multi_now {
            self.composer_multi = true;
        }
        if multi_now != multi && !self.draft.text.is_empty() {
            ui.ctx().request_repaint();
        }
    }

    /// The commands of a thread: the agent's, and what the app itself can do for agents that offer
    /// nothing of the kind.
    fn slash_commands(&self, id: &str) -> Vec<(String, String)> {
        let Some(t) = self.state.thread(id) else { return vec![] };
        let mut commands = t.commands.clone();
        if !commands.iter().any(|(n, _)| n == "compact") {
            commands.push(("compact".into(), tr("Compact context").into()));
        }
        commands
    }

    /// The commands that fit what is typed, when the message so far is just "/" and a word.
    fn slash_matches(&mut self, id: &str, focused: bool) -> Vec<(String, String)> {
        let text = &self.draft.text;
        if !focused || id.is_empty() || !text.starts_with('/') || text.contains(char::is_whitespace) || self.slash_dismissed.as_deref() == Some(text.as_str()) {
            self.slash_sel = 0;
            return vec![];
        }
        let q = text[1..].to_lowercase();
        let all = self.slash_commands(id);
        let mut out: Vec<(String, String)> = all.iter().filter(|(n, _)| n.to_lowercase().starts_with(&q)).cloned().collect();
        out.extend(all.iter().filter(|(n, _)| { let l = n.to_lowercase(); !l.starts_with(&q) && l.contains(&q) }).cloned());
        // a whole command typed out: Enter sends it
        if out.len() == 1 && out[0].0.to_lowercase() == q {
            return vec![];
        }
        out
    }

    /// Up and Down move in the list, Tab or Enter take the row, Esc closes it.
    fn completion_keys(&mut self, ui: &mut egui::Ui, box_id: egui::Id, list: &mut Vec<(String, String)>, mention: Option<std::ops::Range<usize>>) {
        if list.is_empty() {
            return;
        }
        let n = list.len();
        self.slash_sel = self.slash_sel.min(n - 1);
        let mut sel = self.slash_sel;
        let (mut take, mut close) = (false, false);
        ui.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                sel = (sel + 1) % n;
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                sel = (sel + n - 1) % n;
            }
            take = i.consume_key(Modifiers::NONE, Key::Tab) | i.consume_key(Modifiers::NONE, Key::Enter);
            close = i.consume_key(Modifiers::NONE, Key::Escape);
        });
        self.slash_sel = sel;
        if close {
            list.clear();
            self.slash_dismissed = Some(self.draft.text.clone());
        } else if take {
            let name = list[sel].0.clone();
            list.clear();
            self.accept_completion(ui, box_id, &name, mention);
        }
    }

    fn accept_completion(&mut self, ui: &mut egui::Ui, box_id: egui::Id, name: &str, mention: Option<std::ops::Range<usize>>) {
        let cursor = if let Some(range) = mention {
            let start = self.draft.text[..range.start].chars().count();
            let space = if self.draft.text[range.end..].starts_with(' ') { "" } else { " " };
            self.draft.text.replace_range(range, &format!("@{name}{space}"));
            start + name.chars().count() + 2
        } else {
            self.draft.text = format!("/{name} ");
            self.draft.text.chars().count()
        };
        self.slash_sel = 0;
        let mut st = egui::TextEdit::load_state(ui.ctx(), box_id).unwrap_or_default();
        let end = egui::text::CCursor::new(cursor);
        st.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
        st.store(ui.ctx(), box_id);
        ui.memory_mut(|m| m.request_focus(box_id));
    }

    /// The list above the box. Returns the command that was clicked.
    pub(super) fn completion_popup(&self, ui: &mut egui::Ui, list: &[(String, String)], prefix: char, p: &theme::Palette) -> Option<String> {
        let rect = self.box_rect?;
        // what the list last scrolled to: only a new selection or a new list scrolls it. Scrolling to the selected row on
        // every frame holds the list there against the wheel (the first row is selected at first, so it flew back to the top)
        let scrolled_key = egui::Id::NULL.with("slash-list-scrolled");
        if list.is_empty() {
            ui.data_mut(|d| d.remove::<(usize, usize)>(scrolled_key));
            return None;
        }
        let shown = (self.slash_sel, list.len());
        let scroll_to_selected = ui.data(|d| d.get_temp::<(usize, usize)>(scrolled_key)) != Some(shown);
        let mut picked = None;
        egui::Area::new(egui::Id::NULL.with("slash-list")).order(egui::Order::Foreground).fixed_pos(egui::pos2(rect.left(), rect.top() - 8.0)).pivot(egui::Align2::LEFT_BOTTOM).show(ui.ctx(), |ui| {
            egui::Frame::menu(ui.style()).show(ui, |ui| {
                ui.set_width((rect.width() - 16.0).clamp(240.0, 560.0));
                ui.spacing_mut().item_spacing.y = 2.0;
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    for (i, (name, desc)) in list.iter().enumerate() {
                        let (row, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        if i == self.slash_sel || resp.hovered() {
                            ui.painter().rect_filled(row, 8.0, p.bubble);
                        }
                        if i == self.slash_sel && scroll_to_selected {
                            ui.scroll_to_rect(row, None);
                        }
                        let font = egui::TextStyle::Body.resolve(ui.style());
                        let title = ui.painter().layout_no_wrap(format!("{prefix}{name}"), font.clone(), p.text);
                        let mut left = row.left() + 12.0;
                        if prefix == '@' {
                            // a tool has its own mark; anything else after an @ is a skill
                            let bot = self.state.bot.profiles.iter().find(|b| b.mention() == *name && !plugin_tools().any(|(tool, ..)| tool == name));
                            let center = egui::pos2(left + 9.0, row.center().y);
                            if let Some(bot) = bot {
                                // a bot shows its own face
                                let face = egui::Rect::from_center_size(center, egui::Vec2::splat(22.0));
                                super::sidebar::bot_image(ui, bot.avatar, 22.0).corner_radius(6.0).paint_at(ui, face);
                                left += 4.0;
                            } else {
                                let icon = plugin_tools().find(|(tool, ..)| tool == name).map_or(Icon::Sparkle, |(_, _, _, icon)| icon);
                                icons::paint(ui.painter(), icon, egui::Rect::from_center_size(center, egui::Vec2::splat(18.0)), p.weak);
                            }
                            left += 26.0;
                        }
                        let right = left + title.size().x;
                        ui.painter().galley(egui::pos2(left, row.center().y - title.size().y / 2.0), title, p.text);
                        let desc: String = desc.lines().next().unwrap_or("").chars().take(80).collect();
                        ui.painter().with_clip_rect(row).text(egui::pos2(right + 12.0, row.center().y), egui::Align2::LEFT_CENTER, desc, egui::TextStyle::Small.resolve(ui.style()), p.weak);
                        if resp.clicked() {
                            picked = Some(name.clone());
                        }
                    }
                });
            });
        });
        ui.data_mut(|d| d.insert_temp(scrolled_key, shown));
        picked
    }

    /// The + menu: files and folders, the agent's slash commands, its plugins, and for a started
    /// thread a checkpoint and the side panes.
    fn plus_menu(&self, ui: &mut egui::Ui, id: &str, actions: &mut Vec<Action>, p: &theme::Palette, bf: &mut BoxFrame) {
        let plus = icons::button(ui, Icon::Plus, tr("Add"), false, p);
        if std::env::var_os("V9_DEMO_PLUS").is_some() && ui.ctx().cumulative_frame_nr() > 20 && !DEMO_PLUS.swap(true, std::sync::atomic::Ordering::Relaxed) {
            egui::Popup::open_id(ui.ctx(), plus.id.with("popup"));
        }
        let live = self.state.thread(id).is_some_and(|t| t.live);
        let commands = self.slash_commands(id);
        let plugins: Vec<(String, String)> = self.state.thread(id).map(|t| t.plugins.clone()).unwrap_or_default();
        let frame = egui::Frame::menu(ui.style());
        let mut popup = egui::Popup::menu(&plus).align(egui::RectAlign::TOP_START).gap(8.0).frame(frame);
        if let Some(r) = self.box_rect {
            popup = popup.anchor(egui::PopupAnchor::ParentRect(r));
        }
        popup.show(|ui| {
            ui.set_width(272.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            if menu_row_with(ui, Icon::Attach, tr("Add files or photos"), if cfg!(target_os = "macos") { "⌘U" } else { "Ctrl+U" }, p) {
                bf.pick_files = true;
                ui.close();
            }
            if menu_row(ui, Icon::FolderPlus, tr("Add folder"), p) {
                bf.pick_folder = true;
                ui.close();
            }
            // the commands the agent offers, as a list to pick from
            let (resp, enabled) = submenu_row(ui, Icon::Slash, tr("Slash commands"), !commands.is_empty(), p);
            if enabled {
                egui::containers::menu::SubMenu::new().show(ui, &resp, |ui| {
                    ui.set_width(320.0);
                    egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                        for (name, desc) in &commands {
                            let note: String = desc.lines().next().unwrap_or("").chars().take(70).collect();
                            if menu_note_row(ui, &format!("/{name}"), &note, p) {
                                bf.insert = Some(format!("/{name} "));
                                ui.close();
                            }
                        }
                    });
                });
            }
            // what the proxy attached to this session (tool servers)
            let (resp, enabled) = submenu_row(ui, Icon::Plug, tr("Plugins"), true, p);
            if enabled {
                egui::containers::menu::SubMenu::new().show(ui, &resp, |ui| {
                    ui.set_width(344.0);
                    for (tool, title, desc, icon) in plugin_tools() {
                        if menu_row_with(ui, icon, tr(title), tr(desc), p) {
                            let tag = format!("@{tool}");
                            if !self.draft.text.split_whitespace().any(|part| part == tag) {
                                bf.insert = Some(format!("{tag} "));
                            }
                            ui.memory_mut(|m| m.request_focus(bf.box_id));
                            ui.close();
                        }
                    }
                    if !plugins.is_empty() { ui.separator(); }
                    for (name, desc) in &plugins {
                        let title = match name.as_str() {
                            "v9-workspace" => tr("This computer").to_string(),
                            "v9-collab" => tr("Other agents").to_string(),
                            other => other.to_string(),
                        };
                        ui.label(RichText::new(title).bold());
                        if !desc.is_empty() {
                            ui.label(RichText::new(tr(desc)).small().color(p.weak));
                        }
                        ui.add_space(6.0);
                    }
                });
            }
            // the skills that are switched on: one picked is named in the message with an @
            let (resp, enabled) = submenu_row(ui, Icon::Sparkle, tr("Skills"), !self.skills.mention.is_empty(), p);
            if enabled {
                egui::containers::menu::SubMenu::new().show(ui, &resp, |ui| {
                    ui.set_width(344.0);
                    egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                        for skill in &self.skills.mention {
                            let note: String = skill.description.chars().take(70).collect();
                            if menu_note_row(ui, &skill.name, &note, p) {
                                let tag = format!("@{}", skill.name);
                                if !self.draft.text.split_whitespace().any(|part| part == tag) {
                                    bf.insert = Some(format!("{tag} "));
                                }
                                ui.memory_mut(|m| m.request_focus(bf.box_id));
                                ui.close();
                            }
                        }
                    });
                });
            }
            if !bf.start {
                ui.separator();
                if live && menu_row(ui, Icon::Checkpoint, tr("Checkpoint"), p) {
                    actions.push(Action::Checkpoint(id.to_string()));
                    ui.close();
                }
                let idle = self.state.thread(id).is_some_and(|t| t.live && !t.busy && !t.items.is_empty());
                if idle && menu_row(ui, Icon::Compact, tr("Compact context"), p) {
                    actions.push(Action::Compact(id.to_string()));
                    ui.close();
                }
                if menu_row(ui, Icon::Diff, tr("Changes"), p) {
                    actions.push(Action::OpenTab(Pane::Changes));
                    ui.close();
                }
                if menu_row(ui, Icon::Terminal, tr("Terminal"), p) {
                    actions.push(Action::OpenTab(Pane::Terminal));
                    ui.close();
                }
            }
        });
    }

    /// What the voice buttons asked for: start or finish dictating, the microphone, hold-to-talk,
    /// the language.
    fn apply_voice_act(&mut self, vact: Option<VoiceAct>) {
        match vact {
            Some(VoiceAct::Dictate) | Some(VoiceAct::DictateHold) => {
                self.voice_held = matches!(vact, Some(VoiceAct::DictateHold));
                self.voice_send = false;
                self.voice_error = None;
                self.voice_fetching = !crate::voice::model_path().exists();
                self.voice.start(&self.voice_lang, &self.state.voice_device);
            }
            Some(VoiceAct::Finish) => {
                self.voice_held = false;
                self.voice.stop();
            }
            Some(VoiceAct::Refresh) => self.voice_devices = crate::voice::input_devices(),
            Some(VoiceAct::Device(d)) => {
                self.state.voice_device = d;
                self.save_soon(true);
            }
            Some(VoiceAct::Hold(on)) => {
                self.state.voice_hold = on;
                self.save_soon(true);
            }
            Some(VoiceAct::Lang(l)) => {
                self.voice_lang = l.to_string();
                self.state.voice_lang = self.voice_lang.clone();
                self.save_soon(true);
            }
            None => {}
        }
    }

    /// "Working… 2m 47s" (or what is running, if the steps above do not say it) with how many messages wait, above the box.
    fn activity_line(&mut self, ui: &mut egui::Ui, id: &str, p: &theme::Palette) {
        ui.ctx().request_repaint_after(Duration::from_millis(500));
        let secs = self.busy_since.get(id).map(|t| t.elapsed().as_secs()).unwrap_or(0);
        // what is running, unless the step group above the box already says the same
        let doing = self.state.thread(id).and_then(|t| {
            let Some(Item::Tool(tool)) = t.items.last() else { return None };
            if !matches!(tool.status.as_str(), "pending" | "in_progress") {
                return None;
            }
            let run = crate::model::last_tool_run(&t.items);
            let what = tool.explanation();
            (!crate::model::run_headline(&run).starts_with(&what)).then_some(what)
        });
        let queued = self.queue.get(id).map_or(0, Vec::len);
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.x = 14.0;
            // four dots that take turns brightening, in Claude's orange
            let (r, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
            let t = ui.input(|i| i.time);
            let orange = Color32::from_rgb(217, 119, 87);
            for (k, d) in [egui::vec2(-4.5, -4.5), egui::vec2(4.5, -4.5), egui::vec2(4.5, 4.5), egui::vec2(-4.5, 4.5)].into_iter().enumerate() {
                let phase = ((t * 2.0 - k as f64 * 0.25).rem_euclid(1.0) * std::f64::consts::TAU).cos() as f32 * 0.5 + 0.5;
                ui.painter().circle_filled(r.center() + d, 2.4, orange.gamma_multiply(0.35 + 0.65 * phase));
            }
            ui.ctx().request_repaint_after(Duration::from_millis(60));
            let title = doing.unwrap_or_else(|| tr("Working…").to_string());
            let mut job = egui::text::LayoutJob::default();
            let font = egui::FontId::proportional(16.0);
            job.append(&title, 0.0, egui::TextFormat::simple(font.clone(), p.weak));
            job.append(&format!("  {}", elapsed(secs)), 0.0, egui::TextFormat::simple(font.clone(), p.text));
            if queued > 0 {
                job.append(&format!("   {}", trf("{} queued", &[&queued.to_string()])), 0.0, egui::TextFormat::simple(font, p.weak));
            }
            ui.add(egui::Label::new(job).truncate());
        });
        ui.add_space(6.0);
    }
}

/// A file as a card: its type on a small sheet, its name, and `sub` under the name. With a `close` id
/// the card has a round × on its corner; returns whether that was clicked.
pub(super) fn attachment_card(ui: &mut egui::Ui, p: &theme::Palette, f: &std::path::Path, sub: &str, close: Option<(&str, usize)>) -> bool {
    // a right-click on the card is the file's menu
    let mut closed = false;
    let name = f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let ext = f.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default();
    let title_font = egui::FontId::proportional(15.0);
    let sub_font = egui::FontId::proportional(13.0);
    let text_w = 190.0;
    let title = ellipsize(ui, &name, &title_font, text_w);
    let sub = ellipsize(ui, sub, &sub_font, text_w);
    let title_g = ui.painter().layout_no_wrap(title, title_font, p.text);
    let sub_g = ui.painter().layout_no_wrap(sub, sub_font, p.weak);
    let w = 8.0 + 38.0 + 12.0 + title_g.size().x.max(sub_g.size().x) + 16.0;
    let (rect, card) = ui.allocate_exact_size(egui::vec2(w, 62.0), egui::Sense::click());
    super::file_menu::attach(&card.tip(f.display().to_string()), f);
    ui.painter().rect_filled(rect, 14, p.bubble);
    // the badge: a small sheet with the file type under it
    let badge = egui::Rect::from_min_size(rect.left_top() + egui::vec2(8.0, 8.0), egui::vec2(38.0, 46.0));
    ui.painter().rect(badge, 8, p.card, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
    let art = egui::Rect::from_min_size(badge.left_top() + egui::vec2(6.0, 6.0), egui::vec2(26.0, 22.0));
    let line = egui::Stroke::new(1.0, p.line);
    match crate::doctext::kind(f) {
        Some(crate::doctext::Kind::Excel) => {
            ui.painter().rect_filled(egui::Rect::from_min_size(art.left_top(), egui::vec2(art.width(), 5.0)), 1, p.line);
            for k in 1..4 { let y = art.top() + 5.0 + k as f32 * 4.25; ui.painter().line_segment([egui::pos2(art.left(), y), egui::pos2(art.right(), y)], line); }
            for k in 0..=3 { let x = art.left() + k as f32 * art.width() / 3.0; ui.painter().line_segment([egui::pos2(x, art.top() + 5.0), egui::pos2(x, art.bottom())], line); }
        }
        _ => {
            for (k, frac) in [1.0f32, 0.85, 1.0, 0.6].into_iter().enumerate() {
                let y = art.top() + 3.0 + k as f32 * 5.5;
                ui.painter().line_segment([egui::pos2(art.left(), y), egui::pos2(art.left() + art.width() * frac, y)], egui::Stroke::new(1.5, p.line));
            }
        }
    }
    ui.painter().text(egui::pos2(badge.center().x, badge.bottom() - 9.0), egui::Align2::CENTER_CENTER, &ext, egui::FontId::proportional(10.0), p.weak);
    let tx = badge.right() + 12.0;
    ui.painter().galley(egui::pos2(tx, rect.center().y - 19.0), title_g, p.text);
    ui.painter().galley(egui::pos2(tx, rect.center().y + 3.0), sub_g, p.weak);
    let Some((salt, n)) = close else { return closed };
    // the close button sits on the card's top-right corner
    let center = egui::pos2(rect.right() - 2.0, rect.top() + 2.0);
    let close_rect = egui::Rect::from_center_size(center, egui::vec2(24.0, 24.0));
    let close = ui.interact(close_rect, ui.make_persistent_id((salt, n)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).tip(tr("Remove file"));
    ui.painter().circle(center, 11.0, if close.hovered() { p.bubble } else { p.card }, egui::Stroke::new(1.0, p.line));
    let st = egui::Stroke::new(1.4, p.text);
    for d in [egui::vec2(1.0, 1.0), egui::vec2(1.0, -1.0)] {
        ui.painter().line_segment([center - d * 4.0, center + d * 4.0], st);
    }
    closed = close.clicked();
    closed
}

/// `text` cut in the middle with an ellipsis until it fits `max` points wide.
fn ellipsize(ui: &egui::Ui, text: &str, font: &egui::FontId, max: f32) -> String {
    let width = |t: &str| ui.painter().layout_no_wrap(t.to_string(), font.clone(), Color32::WHITE).size().x;
    if width(text) <= max {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut keep = chars.len();
    while keep > 2 {
        keep -= 1;
        let head = keep.div_ceil(2);
        let tail = keep - head;
        let cut: String = chars[..head].iter().chain(['…'].iter()).chain(chars[chars.len() - tail..].iter()).collect();
        if width(&cut) <= max {
            return cut;
        }
    }
    "…".to_string()
}

/// How a piece-of-code chip starts: a cross that removes it (in the box), or a chevron that opens it (in the chat).
pub(super) enum ChipLead {
    Remove,
    Chevron(bool),
}

/// A chip for a piece of a file: the lead, the file's icon and `name:29-31`, the lines a little dimmer.
pub(super) fn snippet_chip(ui: &mut egui::Ui, name: &str, path: &std::path::Path, lines: &str, lead: ChipLead, p: &theme::Palette) -> egui::Response {
    let font = egui::FontId::proportional(13.5);
    let name_g = ui.painter().layout_no_wrap(name.to_string(), font.clone(), p.text);
    let range = ui.painter().layout_no_wrap(format!(":{lines}"), font, p.weak);
    let size = egui::vec2(8.0 + 14.0 + 6.0 + 16.0 + 6.0 + name_g.size().x + range.size().x + 10.0, 26.0);
    let (rect, chip) = ui.allocate_exact_size(size, egui::Sense::click());
    let tip = match lead {
        ChipLead::Remove => tr("Remove from the message"),
        ChipLead::Chevron(true) => tr("Hide the code"),
        ChipLead::Chevron(false) => tr("Show the code"),
    };
    let chip = chip.on_hover_cursor(egui::CursorIcon::PointingHand).tip(format!("{}:{lines}\n{tip}", path.display()));
    if chip.hovered() {
        ui.painter().rect_filled(rect, 6, p.bubble);
    }
    ui.painter().rect_stroke(rect.shrink(0.5), 6, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
    let c = egui::pos2(rect.left() + 15.0, rect.center().y);
    match lead {
        ChipLead::Remove => {
            for d in [egui::vec2(1.0, 1.0), egui::vec2(1.0, -1.0)] {
                ui.painter().line_segment([c - d * 4.0, c + d * 4.0], egui::Stroke::new(1.4, p.weak));
            }
        }
        ChipLead::Chevron(open) => icons::paint(ui.painter(), if open { Icon::ChevronDown } else { Icon::ChevronRight }, egui::Rect::from_center_size(c, egui::vec2(12.0, 12.0)), p.weak),
    }
    crate::code::paint_file_icon(ui.painter(), name, egui::pos2(rect.left() + 36.0, rect.center().y), p);
    let x = rect.left() + 50.0;
    let w = name_g.size().x;
    ui.painter().galley(egui::pos2(x, rect.center().y - name_g.size().y / 2.0), name_g, p.text);
    ui.painter().galley(egui::pos2(x + w, rect.center().y - range.size().y / 2.0), range, p.weak);
    chip
}
