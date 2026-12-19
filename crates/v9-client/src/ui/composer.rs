//! The message box: input, attachments, pickers, voice and the activity line.

use super::*;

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
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(34.0, 34.0), egui::Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(if self.busy { tr("Stop") } else { tr("Send (Enter)") });
        let c = rect.center();
        if self.busy {
            let phase = ui.input(|i| (i.time % 1.6) as f32) * std::f32::consts::TAU / 1.6;
            let ring = self.stroke.color;
            let painter = ui.painter();
            painter.circle_stroke(c, 13.0, egui::Stroke::new(1.5, ring.gamma_multiply(0.24)));
            let arc: Vec<_> = (0..=24)
                .map(|i| c + egui::Vec2::angled(phase + i as f32 * 0.1) * 13.0)
                .collect();
            painter.add(egui::Shape::line(arc.clone(), egui::Stroke::new(4.5, ring.gamma_multiply(0.14))));
            painter.add(egui::Shape::line(arc, egui::Stroke::new(1.8, ring)));
            ui.ctx().request_repaint_after(Duration::from_millis(32));
            ui.painter().rect_filled(egui::Rect::from_center_size(c, egui::vec2(14.0, 14.0)), 3.0, p.text);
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
        let focused = ui.ctx().memory(|m| m.has_focus(box_id));
        let keys = self.composer_keys(ui, id, box_id, focused, busy);
        let stroke = egui::Stroke::new(1.0, if focused { p.weak.gamma_multiply(0.45) } else { p.line });
        // an agent that does not take images (known once it is connected) gets none
        let no_images = self.state.thread(id).is_some_and(|t| t.takes_images == Some(false));
        let dictated = self.take_box_inputs(ui, focused, no_images);
        let dragging = !no_images && ui.input(|i| !i.raw.hovered_files.is_empty());
        let stroke = if dragging { egui::Stroke::new(2.0, p.accent) } else { stroke };
        let hint = if dragging { tr("Drop pictures to attach them") } else if busy { tr("Enter to queue the next message") } else { tr("Ask anything. Ctrl+Enter for a new line.") };
        let hint = match &keys.suggestion {
            Some(sug) if !dragging => format!("{sug}   Tab"),
            _ => hint.to_string(),
        };
        // what went wrong, in a line above the box, level with its text
        if let Some(tex) = self.viewing.clone() {
            if lightbox(ui.ctx(), egui::Id::NULL.with("draft_lightbox"), &tex) {
                self.viewing = None;
            }
        }
        self.expire_errors(ui);
        self.connection_lost_notice(ui, id, p);
        self.alert_lines(ui, id, p);
        self.problem_lines(ui, p);
        let mut bf = BoxFrame { start, busy, box_id, stroke, hint, go: keys.enter || dictated, pick_files: keys.pick_files, pick_folder: false, insert: None };
        // the file open in the editor, offered as a dashed chip above the text (as VS Code does)
        let open_file: Option<std::path::PathBuf> = if self.state.code_mode && !self.state.scm_mode {
            self.code.tabs.get(self.code.active).map(|t| t.path.clone()).filter(|f| !self.draft.files.contains(f))
        } else {
            None
        };
        let has_chips = open_file.is_some() || !self.draft.files.is_empty();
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
            if busy {
                // a turn is running: keep the message for when it ends
                let text = std::mem::take(&mut self.draft.text);
                let images = std::mem::take(&mut self.draft.images);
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
        if busy {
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

    /// The keys of the box: Ctrl+Enter breaks the line, Enter sends, Tab takes the agent's
    /// suggestion, Cmd+U picks files.
    fn composer_keys(&mut self, ui: &mut egui::Ui, id: &str, box_id: egui::Id, focused: bool, busy: bool) -> BoxKeys {
        // Ctrl+Enter breaks the line where the cursor is (Shift+Enter does too); Enter alone sends
        if focused && ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Enter)) {
            if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), box_id) {
                let at = st.cursor.char_range().map_or(self.draft.text.chars().count(), |r| r.primary.index.0.min(r.secondary.index.0)).min(self.draft.text.chars().count());
                let to = st.cursor.char_range().map_or(at, |r| r.primary.index.0.max(r.secondary.index.0)).min(self.draft.text.chars().count());
                let byte = |n: usize| self.draft.text.char_indices().nth(n).map_or(self.draft.text.len(), |(b, _)| b);
                let (a, b) = (byte(at), byte(to));
                self.draft.text.replace_range(a..b, "\n");
                st.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(at + 1))));
                st.store(ui.ctx(), box_id);
            } else {
                self.draft.text.push('\n');
            }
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
        let problem = self.voice_error.as_ref().map(|e| trf("Voice input failed: {}", &[tr(e)])).or_else(|| self.paste_error.as_ref().map(|e| trf("Could not use the pasted image: {}", &[tr(e)])));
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
    fn draft_chips(&mut self, ui: &mut egui::Ui, open_file: &Option<std::path::PathBuf>, p: &theme::Palette) {
        let mut remove: Option<usize> = None;
        let mut add: Option<std::path::PathBuf> = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            let files = self.draft.files.clone();
            let offered = open_file.iter().map(|f| (f, false)).chain(files.iter().map(|f| (f, true)));
            for (n, (f, attached)) in offered.enumerate() {
                let name = f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                let galley = ui.painter().layout_no_wrap(name.clone(), egui::FontId::proportional(13.5), p.text);
                let size = egui::vec2(8.0 + 14.0 + 6.0 + 16.0 + 6.0 + galley.size().x + 10.0, 26.0);
                let (rect, chip) = ui.allocate_exact_size(size, egui::Sense::click());
                let tip = if attached { tr("Remove file") } else { tr("Add file to chat") };
                let chip = chip.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(format!("{}\n{tip}", f.display()));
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
                        remove = Some(n - usize::from(open_file.is_some()));
                    } else {
                        add = Some(f.clone());
                    }
                }
            }
        });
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
                if img.thumb.is_some() && view.on_hover_cursor(egui::CursorIcon::ZoomIn).clicked() {
                    enlarge = Some(n);
                }
                let cross = egui::Rect::from_center_size(rect.right_top() + egui::vec2(-9.0, 9.0), egui::vec2(18.0, 18.0));
                let resp = ui.interact(cross, ui.make_persistent_id(("remove-image", id, n)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("Remove image"));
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
            if let Ok(image) = self.draft.images[n].pending.wait() {
                self.viewing = pic_texture(ui.ctx(), ui.make_persistent_id(("draft-view", n, image.data.len())), &image.data);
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
        let typed = !self.draft.text.trim().is_empty() || !self.draft.images.is_empty();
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
        let stop_w = if busy { 40.0 } else { 0.0 };
        // with the box open the send button sits at the right end of this row, beside the voice buttons
        let stop_w = if multi { 40.0 } else { stop_w };
        let vox = at(row.max.x - stop_w - voice_w, row.max.x - stop_w);
        let vlayout = egui::Layout::left_to_right(egui::Align::Center);
        let plus_rect = at(row.min.x, row.min.x + 32.0);
        if !multi {
            ui.scope_builder(egui::UiBuilder::new().max_rect(plus_rect).layout(vlayout), |ui| self.plus_menu(ui, id, actions, p, bf));
            ui.scope_builder(egui::UiBuilder::new().max_rect(vox).layout(if phase == crate::voice::Phase::Idle { vlayout } else { egui::Layout::right_to_left(egui::Align::Center) }), |ui| vact = voice_controls(ui, &vui, p));
            if busy {
                ui.scope_builder(egui::UiBuilder::new().max_rect(at(row.max.x - 34.0, row.max.x)).layout(vlayout), |ui| clicked = bf.send_button(ui, can, p));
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
            ui.scope_builder(egui::UiBuilder::new().max_rect(at(row.max.x - 34.0, row.max.x)).layout(vlayout), |ui| clicked = bf.send_button(ui, can, p));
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

    /// The + menu: files and folders, the agent's slash commands, its plugins, and for a started
    /// thread a checkpoint and the side panes.
    fn plus_menu(&self, ui: &mut egui::Ui, id: &str, actions: &mut Vec<Action>, p: &theme::Palette, bf: &mut BoxFrame) {
        let plus = icons::button(ui, Icon::Plus, tr("Add"), false, p);
        if std::env::var_os("V9_DEMO_PLUS").is_some() && ui.ctx().cumulative_frame_nr() > 20 && !DEMO_PLUS.swap(true, std::sync::atomic::Ordering::Relaxed) {
            egui::Popup::open_id(ui.ctx(), plus.id.with("popup"));
        }
        let live = self.state.thread(id).is_some_and(|t| t.live);
        let commands: Vec<(String, String)> = self.state.thread(id).map(|t| t.commands.clone()).unwrap_or_default();
        let plugins: Vec<(String, String)> = self.state.thread(id).map(|t| t.plugins.clone()).unwrap_or_default();
        let frame = egui::Frame::menu(ui.style()).corner_radius(16).inner_margin(Margin::same(8));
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
            if menu_row(ui, Icon::Folder, tr("Add folder"), p) {
                bf.pick_folder = true;
                ui.close();
            }
            // the commands the agent offers, as a list to pick from
            let (resp, enabled) = submenu_row(ui, Icon::Slash, tr("Slash commands"), !commands.is_empty(), p);
            if enabled {
                egui::Popup::menu(&resp).align(egui::RectAlign::RIGHT_START).show(|ui| {
                    ui.set_width(320.0);
                    egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                        for (name, desc) in &commands {
                            let row = ui.add(egui::Button::new(RichText::new(format!("/{name}")).bold()).frame(false)).on_hover_text(desc);
                            if !desc.is_empty() {
                                ui.label(RichText::new(desc).small().color(p.weak));
                            }
                            if row.clicked() {
                                bf.insert = Some(format!("/{name} "));
                                ui.close();
                            }
                        }
                    });
                });
            }
            // what the proxy attached to this session (tool servers)
            let (resp, enabled) = submenu_row(ui, Icon::Plug, tr("Plugins"), !plugins.is_empty(), p);
            if enabled {
                egui::Popup::menu(&resp).align(egui::RectAlign::RIGHT_START).show(|ui| {
                    ui.set_width(300.0);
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
            if !bf.start {
                ui.separator();
                if live && menu_row(ui, Icon::Check, tr("Checkpoint"), p) {
                    actions.push(Action::Checkpoint(id.to_string()));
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

    /// "Working… 2m 47s" with what is running and how many messages wait, above the box.
    fn activity_line(&mut self, ui: &mut egui::Ui, id: &str, p: &theme::Palette) {
        ui.ctx().request_repaint_after(Duration::from_millis(500));
        let secs = self.busy_since.get(id).map(|t| t.elapsed().as_secs()).unwrap_or(0);
        let doing = self.state.thread(id).and_then(|t| match t.items.last() {
            Some(Item::Tool(tool)) if matches!(tool.status.as_str(), "pending" | "in_progress") => Some(tool.explanation()),
            _ => None,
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
