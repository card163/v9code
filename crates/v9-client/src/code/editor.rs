//! The text editor itself: input handling, painting, find and completion.
//!
//! `editor` runs the parts of one frame in a fixed order; each part is a method below. A part
//! borrows the open file as `self.tabs[self.active]`, which borrows only the `tabs` field, so it
//! can use the other fields of the view at the same time. What the parts hand to each other
//! within a frame lives in [`EditorFrame`].

use super::*;

/// What the parts of one editor frame share.
struct EditorFrame {
    ctx: egui::Context,
    dark: bool,
    font: egui::FontId,
    /// The id of the text field.
    edit_id: egui::Id,
    /// The primary caret, as the frame has it so far.
    prim: Sel,
    /// The primary caret as the text field had it when the frame began.
    prim_before: Sel,
    /// The primary caret was moved by the frame and must be stored back into the text field.
    state_changed: bool,
    /// The carets next to the primary one changed.
    multi_changed: bool,
    /// The text field has keyboard focus.
    focused: bool,
    /// Ctrl+Space asked for the suggestion list.
    invoke: bool,
    /// A word character was typed this frame.
    typed: bool,
}

/// Sizes of the text area for this frame.
struct Metrics {
    lines: usize,
    char_w: f32,
    gutter_w: f32,
    gutter: Color32,
    /// The file is large enough to be laid out only around what is visible.
    large: bool,
}

impl CodeView {
    /// The editor: tabs, the path of the file, its text with line numbers, a status line.
    pub fn editor(&mut self, ui: &mut egui::Ui, roots: &[PathBuf], p: &Palette) {
        self.editor_shortcuts(ui);
        if self.active >= self.tabs.len() {
            empty_editor(ui, p);
            return;
        }
        self.path_bar(ui, roots, p);

        let mut fr = EditorFrame {
            ctx: ui.ctx().clone(),
            dark: ui.visuals().dark_mode,
            font: egui::FontId::monospace(EDITOR_FONT),
            edit_id: ui.make_persistent_id(("code_edit", &self.tabs[self.active].path)),
            prim: Sel::at(0),
            prim_before: Sel::at(0),
            state_changed: false,
            multi_changed: false,
            focused: false,
            invoke: false,
            typed: false,
        };
        let find_id = ui.make_persistent_id("code_find");
        if self.markdown_preview(ui, &fr) {
            return;
        }
        let file = &self.tabs[self.active];
        if self.extras_file.as_deref() != Some(file.path.as_path()) {
            self.extras.clear();
            self.extras_file = Some(file.path.clone());
        }
        let total = file.text.chars().count();

        // the caret the text field keeps
        let mut state = egui::TextEdit::load_state(&fr.ctx, fr.edit_id).unwrap_or_default();
        fr.prim = state.cursor.char_range().map(|r| Sel { anchor: r.secondary.index.0.min(total), head: r.primary.index.0.min(total) }).unwrap_or(Sel::at(0));
        fr.prim_before = fr.prim;
        if let Some((a, b)) = self.select.take() {
            fr.prim = Sel { anchor: a.min(total), head: b.min(total) };
            fr.state_changed = true;
        }

        self.find_bar(ui, p, find_id, &mut fr);
        let edit_id = fr.edit_id;
        fr.focused = fr.ctx.memory(|m| m.has_focus(edit_id));
        self.multi_carets(ui, &mut fr);
        self.completion_keys(ui, &mut fr);
        if fr.state_changed || fr.multi_changed {
            state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(fr.prim.anchor), CCursor::new(fr.prim.head))));
            state.store(&fr.ctx, fr.edit_id);
        }

        // status line first, so the text gets what is left
        let (diags, goto_problem) = self.status_line(ui, p, &fr);
        let mt = self.metrics(ui, &fr);
        if ui.available_width() > 520.0 {
            self.minimap(ui, p, &fr, &mt, &diags);
        }
        self.text_area(ui, p, &fr, &mt, &diags);
        if let Some(at) = goto_problem {
            self.select = Some((at, at));
            self.jump = Some(at);
        }
    }

    /// Cmd+S saves, Cmd+F opens find, Cmd+W closes the tab (asking first when it has changes).
    fn editor_shortcuts(&mut self, ui: &mut egui::Ui) {
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S)) {
            self.save_active();
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) && !self.tabs.is_empty() {
            self.find.open = true;
            self.find.focus = true;
            self.find.prefill = true;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::W)) && !self.tabs.is_empty() {
            let i = self.active;
            if self.tabs[i].dirty() {
                self.closing = Some(i);
            } else {
                self.close(i);
            }
        }
    }

    /// The path of the file under the tabs, and for markdown the preview / edit / source switch.
    fn path_bar(&mut self, ui: &mut egui::Ui, roots: &[PathBuf], p: &Palette) {
        let file = &mut self.tabs[self.active];
        // path under the tabs: project-relative, split into its parts
        let rel = roots.iter().find_map(|r| file.path.strip_prefix(r).ok()).unwrap_or(&file.path).to_string_lossy().replace(std::path::MAIN_SEPARATOR, "  ›  ");
        ui.add_space(2.0);
        if file.lang == Lang::Markdown {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut file.markdown_mode, MarkdownMode::Preview, tr("Live preview"));
                ui.selectable_value(&mut file.markdown_mode, MarkdownMode::Inline, tr("Inline edit"));
                ui.selectable_value(&mut file.markdown_mode, MarkdownMode::Source, tr("Markdown source"));
                ui.add(egui::Label::new(RichText::new(rel).small().color(p.weak)).truncate());
            });
        } else {
            ui.label(RichText::new(rel).small().color(p.weak));
        }
        ui.add_space(4.0);
    }

    /// Markdown in live preview is shown as a document instead of the text field; true when it
    /// was. Find, a selection to make or a scroll to do switch it to inline editing first.
    fn markdown_preview(&mut self, ui: &mut egui::Ui, fr: &EditorFrame) -> bool {
        let file = &mut self.tabs[self.active];
        if file.lang != Lang::Markdown || file.markdown_mode != MarkdownMode::Preview {
            return false;
        }
        if self.find.open || self.select.is_some() || self.scroll_to.is_some() {
            file.markdown_mode = MarkdownMode::Inline;
            return false;
        }
        fr.ctx.memory_mut(|m| m.surrender_focus(fr.edit_id));
        if let Some(target) = crate::ui::document::show(ui, &file.path, &file.text) {
            self.open(&target);
        }
        true
    }

    /// The find and replace bar: keeps the matches current, replaces, and moves the primary
    /// caret to the match asked for.
    fn find_bar(&mut self, ui: &mut egui::Ui, p: &Palette, find_id: egui::Id, fr: &mut EditorFrame) {
        let file = &mut self.tabs[self.active];
        let mut prim = fr.prim;
        let mut state_changed = fr.state_changed;
        if self.find.open && ui.input(|i| i.key_pressed(Key::Escape)) {
            self.find.open = false;
        }
        if self.find.prefill {
            self.find.prefill = false;
            let (lo, hi) = prim.range();
            if hi > lo && hi - lo < 200 {
                let sel: String = file.text.chars().skip(lo).take(hi - lo).collect();
                if !sel.contains('\n') {
                    self.find.query = sel;
                }
            }
        }
        if self.find.open && !self.find.query.is_empty() {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (&file.text, &self.find.query, self.find.case).hash(&mut h);
            let key = h.finish();
            if key != self.matches_key {
                self.matches = edit::find_all(&file.text, &self.find.query, self.find.case);
                self.matches_key = key;
            }
        } else {
            self.matches.clear();
            self.matches_key = 0;
        }
        if self.find.open {
            let mut nav: Option<(bool, bool)> = None; // (back, incremental)
            let mut replace = 0;
            let shift = ui.input(|i| i.modifiers.shift);
            egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(10).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let r = ui.add(egui::TextEdit::singleline(&mut self.find.query).id(find_id).hint_text(tr("Find")).desired_width(220.0));
                    if self.find.focus {
                        r.request_focus();
                        self.find.focus = false;
                    }
                    if r.changed() {
                        nav = Some((false, true));
                    }
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        nav = Some((shift, false));
                        r.request_focus();
                    }
                    if ui.selectable_label(self.find.case, "Aa").on_hover_text(tr("Match case")).clicked() {
                        self.find.case = !self.find.case;
                    }
                    let here = self.matches.iter().position(|m| *m == prim.range());
                    let count = if self.find.query.is_empty() {
                        String::new()
                    } else if self.matches.is_empty() {
                        tr("No results").to_string()
                    } else {
                        format!("{} / {}", here.map_or("–".to_string(), |i| (i + 1).to_string()), self.matches.len())
                    };
                    ui.label(RichText::new(count).small().color(p.weak));
                    if icons::button(ui, Icon::ArrowUp, tr("Previous match"), false, p).clicked() {
                        nav = Some((true, false));
                    }
                    if icons::button(ui, Icon::ArrowDown, tr("Next match"), false, p).clicked() {
                        nav = Some((false, false));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icons::button(ui, Icon::Close, tr("Close"), false, p).clicked() {
                            self.find.open = false;
                        }
                    });
                });
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.find.replace).hint_text(tr("Replace")).desired_width(220.0));
                    if ui.button(tr("Replace")).clicked() {
                        replace = 1;
                    }
                    if ui.button(tr("Replace all")).clicked() {
                        replace = 2;
                    }
                });
            });
            ui.add_space(4.0);
            let mut go_to = None;
            if replace == 1 && self.matches.contains(&prim.range()) {
                let (s, _) = prim.range();
                file.text = edit::replace_matches(&file.text, &[prim.range()], &self.find.replace);
                let after = s + self.find.replace.chars().count();
                let m = edit::find_all(&file.text, &self.find.query, self.find.case);
                go_to = edit::step(&m, after, false).map(|i| m[i]).or(Some((after, after)));
                self.extras.clear();
            } else if replace == 1 {
                nav = Some((false, false));
            } else if replace == 2 && !self.matches.is_empty() {
                file.text = edit::replace_matches(&file.text, &self.matches, &self.find.replace);
                self.extras.clear();
            }
            if let Some((back, incremental)) = nav {
                let (lo, hi) = prim.range();
                let from = if back || incremental || !self.matches.contains(&(lo, hi)) { lo } else { hi };
                go_to = edit::step(&self.matches, from, back).map(|i| self.matches[i]);
            }
            if let Some((a, b)) = go_to {
                prim = Sel { anchor: a, head: b };
                state_changed = true;
                self.jump = Some(a);
            }
        }
        fr.prim = prim;
        fr.state_changed = state_changed;
    }

    /// Carets next to the primary one: Cmd+D adds the next occurrence, Cmd+Shift+L all of them;
    /// while there are several, typing, Backspace, Delete, Enter and Tab go to every caret.
    fn multi_carets(&mut self, ui: &mut egui::Ui, fr: &mut EditorFrame) {
        let focused = fr.focused;
        if focused {
            crate::ui::multiline_shortcuts(ui);
        }
        let file = &mut self.tabs[self.active];
        let mut prim = fr.prim;
        let mut multi_changed = false;
        if focused {
            let mut all = vec![prim];
            all.extend(self.extras.iter().copied());
            let mut grew = false;
            if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::L)) {
                let mut one = vec![prim];
                if edit::select_all_occurrences(&file.text, &mut one) {
                    all = one;
                    grew = true;
                }
            } else if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::D)) {
                grew = edit::add_next_occurrence(&file.text, &mut all);
            }
            if grew {
                if let Some(last) = all.last() {
                    self.jump = Some(last.head);
                }
                prim = all[0];
                self.extras = all[1..].to_vec();
                multi_changed = true;
            }
        }
        if focused && !self.extras.is_empty() {
            enum Step {
                Do(String),
                Back,
                Del,
            }
            let mut steps: Vec<Step> = Vec::new();
            let mut clear = false;
            ui.input_mut(|i| {
                i.events.retain(|e| match e {
                    egui::Event::Text(s) | egui::Event::Paste(s) => {
                        steps.push(Step::Do(s.replace("\r\n", "\n")));
                        false
                    }
                    egui::Event::Key { key, pressed: true, modifiers, .. } => match key {
                        Key::Backspace if !modifiers.command && !modifiers.alt => {
                            steps.push(Step::Back);
                            false
                        }
                        Key::Delete if !modifiers.command && !modifiers.alt => {
                            steps.push(Step::Del);
                            false
                        }
                        Key::Enter if !modifiers.command => {
                            steps.push(Step::Do("\n".into()));
                            false
                        }
                        Key::Tab if !modifiers.shift && !modifiers.command => {
                            steps.push(Step::Do("    ".into()));
                            false
                        }
                        Key::Escape | Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown | Key::Home | Key::End | Key::PageUp | Key::PageDown => {
                            clear = true;
                            true
                        }
                        _ => true,
                    },
                    egui::Event::Cut => {
                        clear = true;
                        true
                    }
                    egui::Event::PointerButton { pressed: true, modifiers, .. } if !modifiers.alt => {
                        clear = true;
                        true
                    }
                    _ => true,
                })
            });
            if clear {
                self.extras.clear();
            } else if !steps.is_empty() {
                let mut all = vec![prim];
                all.extend(self.extras.iter().copied());
                let mut p_idx = 0;
                for s in steps {
                    p_idx = match &s {
                        Step::Do(t) => edit::apply(&mut file.text, &mut all, p_idx, Edit::Insert(t)),
                        Step::Back => edit::apply(&mut file.text, &mut all, p_idx, Edit::Backspace),
                        Step::Del => edit::apply(&mut file.text, &mut all, p_idx, Edit::Delete),
                    };
                }
                prim = all[p_idx.min(all.len() - 1)];
                self.extras = all.iter().enumerate().filter(|(n, _)| *n != p_idx).map(|(_, s)| *s).collect();
                multi_changed = true;
            }
        }
        fr.prim = prim;
        fr.multi_changed = multi_changed;
    }

    /// Completion keys: arrows, Tab / Enter and clicks for the open suggestion list, Tab and Esc
    /// for the greyed prediction; notes whether this frame's input should open the list.
    fn completion_keys(&mut self, ui: &mut egui::Ui, fr: &mut EditorFrame) {
        let (ctx, focused, edit_id) = (fr.ctx.clone(), fr.focused, fr.edit_id);
        let file = &mut self.tabs[self.active];
        let gh = &mut self.gh;
        let mut prim = fr.prim;
        let mut state_changed = fr.state_changed;
        let mut sugg = self.sugg.take();
        let (invoke, typed) = if focused && self.extras.is_empty() {
            ui.input_mut(|i| {
                let invoke = i.consume_key(Modifiers::CTRL, Key::Space);
                let typed = i.events.iter().any(|e| matches!(e, egui::Event::Text(t) if t.chars().last().is_some_and(crate::complete::is_word_char)));
                (invoke, typed)
            })
        } else {
            (false, false)
        };
        let mut chosen = None;
        if let Some(s) = sugg.as_mut() {
            if focused && self.extras.is_empty() {
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                    s.items.clear();
                } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
                    s.step(true);
                } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp)) {
                    s.step(false);
                } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab) || i.consume_key(Modifiers::NONE, Key::Enter)) {
                    chosen = Some(s.sel);
                }
            }
            // a click on a row (the rows are where they were drawn last frame)
            if let Some(pos) = ui.input(|i| if i.pointer.primary_pressed() { i.pointer.interact_pos() } else { None }) {
                if let Some((i, _)) = s.rows.iter().find(|(_, r)| r.contains(pos)) {
                    chosen = Some(*i);
                }
            }
        }
        sugg.take_if(|s| s.items.is_empty());
        if let Some((i, s)) = chosen.and_then(|i| sugg.take().map(|s| (i, s))) {
            if let Some(item) = s.items.get(i) {
                let at = crate::complete::accept(&mut file.text, s.start, prim.head.max(s.start), &item.label);
                prim = Sel::at(at);
                state_changed = true;
                ctx.memory_mut(|m| m.request_focus(edit_id));
            }
        }
        // the greyed prediction: Tab takes it, Esc dismisses it
        if sugg.is_none() && focused && self.extras.is_empty() {
            if let Some(g) = gh.ghost.clone().filter(|g| g.at == prim.head && prim.is_empty()) {
                let take = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab));
                let drop_it = !take && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
                if take {
                    let at = crate::complete::accept(&mut file.text, g.at, g.at, &g.text);
                    prim = Sel::at(at);
                    state_changed = true;
                    gh.ghost = None;
                    // taking it is not typing: do not ask for the next one at once
                    gh.key = (file.text.len(), at);
                    gh.len = file.text.len();
                    gh.edited = false;
                }
                if drop_it {
                    gh.ghost = None;
                    gh.edited = false;
                }
            }
        }
        self.sugg = sugg;
        fr.prim = prim;
        fr.state_changed = state_changed;
        fr.invoke = invoke;
        fr.typed = typed;
    }

    /// Re-checks the text and draws the status line (caret, problems, carets, language, line
    /// ends). Returns the problems and, when their count was clicked, where the next one starts.
    fn status_line(&mut self, ui: &mut egui::Ui, p: &Palette, fr: &EditorFrame) -> (Vec<crate::check::Diag>, Option<usize>) {
        let prim = fr.prim;
        let file = &mut self.tabs[self.active];
        // ---- problems found in the text
        file.refresh(&fr.ctx);
        let diags: Vec<crate::check::Diag> = file.diags.clone();
        let mut goto_problem = None;
        let (cursor_ln, cursor_col) = (self.cursor.0.max(1), self.cursor.1.max(1));
        let carets = 1 + self.extras.len();
        egui::Panel::bottom("code_status").show_separator_line(false).frame(egui::Frame::new().inner_margin(Margin { left: 4, right: 4, top: 4, bottom: 0 })).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(trf("Ln {}, Col {}", &[&cursor_ln.to_string(), &cursor_col.to_string()])).small().color(p.weak));
                if diags.is_empty() {
                    ui.label(RichText::new(tr("No problems")).small().color(p.weak));
                } else {
                    let caret = prim.range().0;
                    let next = diags.iter().find(|d| d.start > caret).or(diags.first()).map(|d| d.start);
                    let r = ui.add(egui::Label::new(RichText::new(trf("{} problems", &[&diags.len().to_string()])).small().color(p.bad)).sense(egui::Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(diags.iter().take(1).map(|d| format!("{}:{}  {}", d.line, d.col, d.msg)).collect::<String>());
                    if r.clicked() {
                        goto_problem = next;
                    }
                }
                if carets > 1 {
                    ui.label(RichText::new(trf("{} cursors", &[&carets.to_string()])).small().color(p.accent));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(format!("{}   UTF-8   {}", file.lang.label(), if file.text.contains("\r\n") { "CRLF" } else { "LF" })).small().color(p.weak));
                });
            });
        });
        (diags, goto_problem)
    }

    /// The sizes of the text area. Also decides whether the text field is used yet: on a newly
    /// opened large tab the text is only painted (no offscreen glyphs shaped) until it is edited.
    fn metrics(&mut self, ui: &mut egui::Ui, fr: &EditorFrame) -> Metrics {
        let file = &mut self.tabs[self.active];
        let lines = file.line_bytes.len();
        let digits = lines.to_string().len().max(3);
        let char_w = ui.fonts_mut(|f| f.glyph_width(&fr.font, '0'));
        let gutter_w = char_w * digits as f32 + 26.0;
        let gutter = if fr.dark { Color32::from_rgb(0x85, 0x85, 0x85) } else { Color32::from_rgb(0x23, 0x78, 0x93) };
        // Keep the normal TextEdit for all interactions. On a newly opened large
        // tab, avoid shaping offscreen glyphs until the user actually edits it.
        file.editor_active |= fr.focused || fr.state_changed || self.find.open || self.jump.is_some()
            || !self.extras.is_empty() || file.lang == Lang::Markdown;
        let large = lines > 250 || file.text.len() > 16_384;
        Metrics { lines, char_w, gutter_w, gutter, large }
    }

    /// The minimap on the right: a block per word in its colour, the problems, and the visible
    /// part, which a click or drag moves.
    fn minimap(&mut self, ui: &mut egui::Ui, p: &Palette, fr: &EditorFrame, mt: &Metrics, diags: &[crate::check::Diag]) {
        let (dark, lines) = (fr.dark, mt.lines);
        let file = &self.tabs[self.active];
        let (off, vh, ch) = self.scroll;
        let mut want = None;
        egui::Panel::right("code_minimap").exact_size(92.0).frame(egui::Frame::NONE).show_separator_line(false).show(ui, |ui| {
            let (rect, resp) = ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
            let pitch = (rect.height() / lines as f32).clamp(0.3, 3.0);
            let used = lines as f32 * pitch;
            let painter = ui.painter_at(rect);
            let plain = p.weak.gamma_multiply(0.55);
            let col_w = 0.7;
            for b in &file.blocks {
                let y = rect.top() + b.line as f32 * pitch;
                if y > rect.bottom() {
                    break;
                }
                let x = rect.left() + 6.0 + b.col as f32 * col_w;
                if x > rect.right() - 3.0 {
                    continue;
                }
                let w = (b.len as f32 * col_w).max(1.0).min(rect.right() - 3.0 - x);
                let color = b.kind.map(|k| kind_color(k, dark)).unwrap_or(plain);
                painter.rect_filled(egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, (pitch * 0.8).max(1.0))), 0.0, color);
            }
            for d in diags {
                let y = rect.top() + (d.line - 1) as f32 * pitch;
                if y <= rect.bottom() {
                    painter.rect_filled(egui::Rect::from_min_size(egui::pos2(rect.right() - 4.0, y), egui::vec2(3.0, (pitch).max(2.0))), 0.0, p.bad);
                }
            }
            if ch > vh && ch > 0.0 {
                let ratio = used / ch;
                let top = rect.top() + off * ratio;
                let view = egui::Rect::from_min_size(egui::pos2(rect.left(), top), egui::vec2(rect.width(), (vh * ratio).max(10.0)));
                painter.rect_filled(view, 2.0, p.accent.gamma_multiply(0.16));
                painter.rect_stroke(view, 2.0, egui::Stroke::new(1.0, p.accent.gamma_multiply(0.5)), egui::StrokeKind::Inside);
                if resp.dragged() || resp.clicked() {
                    if let Some(pos) = resp.interact_pointer_pos() {
                        want = Some(((pos.y - rect.top()) / ratio - vh / 2.0).clamp(0.0, (ch - vh).max(0.0)));
                    }
                }
            }
            resp.on_hover_cursor(egui::CursorIcon::Default);
        });
        if want.is_some() {
            self.scroll_to = want;
        }
    }

    /// Line numbers and the text field, with the suggestion list, the prediction, matches,
    /// problems and the other carets painted over it; then what the frame's input asked for
    /// (the right-click menu, a completion request, where the caret is).
    fn text_area(&mut self, ui: &mut egui::Ui, p: &Palette, fr: &EditorFrame, mt: &Metrics, diags: &[crate::check::Diag]) {
        let (ctx, dark, font, edit_id) = (&fr.ctx, fr.dark, &fr.font, fr.edit_id);
        let (prim, prim_before, invoke, typed) = (fr.prim, fr.prim_before, fr.invoke, fr.typed);
        let (lines, gutter_w, gutter, large) = (mt.lines, mt.gutter_w, mt.gutter, mt.large);
        // other tabs of the same language feed the word suggestions
        let (head, tail) = self.tabs.split_at_mut(self.active);
        let Some((file, rest)) = tail.split_first_mut() else {
            return;
        };
        let others: Vec<&str> = head.iter().chain(rest.iter()).filter(|t| t.lang == file.lang).map(|t| t.text.as_str()).collect();
        let plain = p.text;
        let jump = self.jump.take();
        let matches = &self.matches;
        let extras = &mut self.extras;
        let sugg_ref = &mut self.sugg;
        let gh_ref = &mut self.gh;
        let inline_on = self.inline_on;
        let mut req_out: Option<CompletionReq> = None;
        let req_ref = &mut req_out;
        let now = ui.input(|i| i.time);
        let others = &others;
        let mut new_cursor = None;
        let menu_sel_ref = &mut self.menu_sel;
        let last_sel_ref = &mut self.last_sel;
        let mut restore: Option<(usize, usize)> = None;
        let sel_restore = &mut restore;
        let mut menu_act: Option<MenuAct> = None;
        let act_ref = &mut menu_act;
        let mut area = egui::ScrollArea::both().id_salt(("code_text", file.path.clone())).auto_shrink([false, false]);
        if let Some(y) = self.scroll_to.take() {
            area = area.vertical_scroll_offset(y);
        }
        let sa = area.show_viewport(ui, |ui, viewport| {
            let first = ((viewport.top() / EDITOR_LINE).floor() as usize).saturating_sub(1).min(lines - 1);
            let end = ((viewport.bottom() / EDITOR_LINE).ceil() as usize + 2).min(lines).max(first + 1);
            let top = first as f32 * EDITOR_LINE;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                paint_gutter(ui, (first, end), top, gutter_w, font, gutter);
                ui.add_space(10.0);
                if large && !file.editor_active {
                    if paint_still_text(ui, file, fr, mt, plain, (first, end), viewport) {
                        return;
                    }
                    file.editor_active = true;
                }
                let runs = &file.tokens;
                let live = file.lang == Lang::Markdown && file.markdown_mode == MarkdownMode::Inline;
                let caret = ctx.memory(|m| m.has_focus(edit_id)).then_some(prim.head);
                let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, _wrap: f32| {
                    if large && !live {
                        return source_viewport(ui, text.as_str(), runs, first.saturating_sub(4)..end + 4, prim.head, viewport, SourceStyle { font, plain, dark });
                    }
                    let job = if live {
                        markdown_job(text.as_str(), caret, p)
                    } else {
                        layout_job(text.as_str(), runs, font, plain, dark)
                    };
                    ui.fonts_mut(|f| f.layout_job(job))
                };
                let out = egui::TextEdit::multiline(&mut file.text)
                    .id(edit_id)
                    .font(font.clone())
                    .code_editor()
                    .frame(egui::Frame::NONE)
                    .margin(Margin::ZERO)
                    .desired_width(f32::INFINITY)
                    .desired_rows(1)
                    .layouter(&mut layouter)
                    .show(ui);
                let offset = out.galley_pos.to_vec2();
                let total = file.text.chars().count();
                track_selection(ui, &out, total, last_sel_ref, menu_sel_ref, sel_restore);
                if let Some(act) = context_menu(&out.response, *menu_sel_ref) {
                    *act_ref = Some(act);
                }
                // completion: open on typing, refilter as the word changes, close when the caret leaves it
                let caret_now = out.cursor_range.filter(|r| r.is_empty()).map(|r| r.primary.index.0);
                let alone = extras.is_empty() && out.response.has_focus();
                update_suggestions(sugg_ref, file, caret_now, alone, typed, invoke, others);
                if let (Some(s), Some(c)) = (sugg_ref.as_mut(), caret_now) {
                    let at = out.galley.pos_from_cursor(CCursor::new(c)).translate(offset);
                    paint_suggest(ui.ctx(), s, at, p);
                }
                // the predicted code: follow what the user does, ask when they pause, show what comes back
                let len = file.text.len();
                if gh_ref.path != file.path {
                    let next_id = gh_ref.next_id;
                    *gh_ref = GhostState { path: file.path.clone(), key: (len, caret_now.unwrap_or(0)), len, since: now, next_id, ..Default::default() };
                }
                if let Some(req) = gh_ref.follow(ui, file, caret_now.filter(|_| alone), sugg_ref.is_some(), inline_on, now) {
                    *req_ref = Some(req);
                }
                if let (Some(g), Some(c)) = (gh_ref.ghost.as_ref(), caret_now) {
                    if g.at == c && sugg_ref.is_none() {
                        let at = out.galley.pos_from_cursor(CCursor::new(c)).translate(offset);
                        paint_ghost(ui, g, at, offset, font, p);
                    }
                }
                // what is painted over the text needs the character offset of each line start
                let mut starts = vec![0usize];
                if !extras.is_empty() || !matches.is_empty() || !diags.is_empty() {
                    starts.extend(file.text.chars().enumerate().filter(|(_, c)| *c == '\n').map(|(i, _)| i + 1));
                }
                paint_matches(ui, &out, &starts, total, matches);
                paint_problems(ui, &out, &starts, total, diags, p);
                paint_carets(ui, &out, &starts, total, extras.as_slice(), p);
                if let Some(range) = out.cursor_range {
                    new_cursor = Some(line_and_column(&file.text, range.primary.index.0));
                    add_caret_on_alt_click(ui, &out, range, prim_before, extras);
                }
                if let Some(ci) = jump {
                    let r = out.galley.pos_from_cursor(CCursor::new(ci)).translate(offset);
                    ui.scroll_to_rect(r.expand2(egui::vec2(0.0, 40.0)), Some(egui::Align::Center));
                }
            });
        });
        if let Some(r) = restore {
            if r.1 > r.0 {
                self.select = Some(r);
            }
        }
        if let Some(act) = menu_act {
            self.apply_menu_act(act, ctx);
        }
        if req_out.is_some() {
            self.completion_req = req_out;
        }
        self.scroll = (sa.state.clamped_offset().y, sa.inner_rect.height(), sa.content_size.y);
        if let Some(c) = new_cursor {
            self.cursor = c;
        }
    }

    /// Does what was picked in the right-click menu, on the selection the menu was opened with.
    fn apply_menu_act(&mut self, act: MenuAct, ctx: &egui::Context) {
        let file = &mut self.tabs[self.active];
        let (lo, hi) = self.menu_sel;
        let byte = |t: &str, n: usize| t.char_indices().nth(n).map_or(t.len(), |(b, _)| b);
        let (bl, bh) = (byte(&file.text, lo), byte(&file.text, hi));
        let chosen = file.text[bl..bh].to_string();
        match act {
            MenuAct::Copy if !chosen.is_empty() => ctx.copy_text(chosen),
            MenuAct::Cut if !chosen.is_empty() => {
                ctx.copy_text(chosen);
                file.text.replace_range(bl..bh, "");
                self.select = Some((lo, lo));
            }
            MenuAct::Paste => {
                if let Some(t) = arboard::Clipboard::new().ok().and_then(|mut c| c.get_text().ok()).filter(|t| !t.is_empty()) {
                    let t = t.replace("\r\n", "\n");
                    file.text.replace_range(bl..bh, &t);
                    let at = lo + t.chars().count();
                    self.select = Some((at, at));
                }
            }
            MenuAct::SelectAll => self.select = Some((0, file.text.chars().count())),
            MenuAct::ToChat if !chosen.is_empty() => self.to_chat = Some((file.name(), file.lang.label().to_string(), chosen)),
            _ => {}
        }
        if !matches!(act, MenuAct::Copy | MenuAct::ToChat) {
            self.extras.clear();
        }
    }
}

impl GhostState {
    /// Follows the caret for the greyed prediction: keeps it while the user types what it starts
    /// with, drops it otherwise, and returns a request for a new one once the user pauses.
    /// `caret` is the caret only while it is the single one and the text field has focus.
    fn follow(&mut self, ui: &egui::Ui, file: &OpenFile, caret: Option<usize>, sugg_open: bool, inline_on: bool, now: f64) -> Option<CompletionReq> {
        let len = file.text.len();
        let mut req = None;
        match caret {
            Some(c) => {
                if (len, c) != self.key {
                    let edited = len != self.len;
                    // typing what the prediction starts with keeps it, minus the typed part
                    let typed_on = edited && len == self.len + 1 && c == self.key.1 + 1;
                    let ch = file.text.chars().nth(c.wrapping_sub(1));
                    if let (Some(g), true, Some(ch)) = (self.ghost.as_mut(), typed_on, ch) {
                        if g.at + 1 == c && g.text.starts_with(ch) {
                            g.text.drain(..ch.len_utf8());
                            g.at = c;
                        } else {
                            self.ghost = None;
                        }
                    } else {
                        self.ghost = None;
                    }
                    if self.ghost.as_ref().is_some_and(|g| g.text.is_empty()) {
                        self.ghost = None;
                    }
                    self.pending = None;
                    self.sent = None;
                    self.edited = edited && self.ghost.is_none();
                    self.key = (len, c);
                    self.len = len;
                    self.since = now;
                }
                if sugg_open {
                    self.ghost = None;
                }
                let rest_blank = file.text.chars().skip(c).take_while(|ch| *ch != '\n').all(char::is_whitespace);
                if inline_on && self.edited && self.ghost.is_none() && !sugg_open && rest_blank && self.sent != Some((len, c)) && len < 200_000 {
                    if now - self.since >= GHOST_IDLE {
                        let byte = |n: usize| file.text.char_indices().nth(n).map_or(file.text.len(), |(b, _)| b);
                        let at = byte(c);
                        let head = &file.text[..at];
                        let tail = &file.text[at..];
                        let from = head.rmatch_indices('\n').nth(80).map_or(0, |(i, _)| i + 1);
                        let to = tail.match_indices('\n').nth(30).map_or(tail.len(), |(i, _)| i);
                        self.next_id += 1;
                        self.pending = Some(self.next_id);
                        self.sent = Some((len, c));
                        req = Some(CompletionReq { id: self.next_id, name: file.name(), lang: file.lang.label().to_string(), prefix: head[from..].to_string(), suffix: tail[..to].to_string() });
                    } else {
                        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(GHOST_IDLE - (now - self.since) + 0.02));
                    }
                }
            }
            None => {
                self.ghost = None;
                self.pending = None;
            }
        }
        req
    }
}

/// The editor with no file open.
fn empty_editor(ui: &mut egui::Ui, p: &Palette) {
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() / 3.0).max(20.0));
        ui.label(RichText::new(tr("Open a file from the explorer")).color(p.weak).size(16.0));
        ui.add_space(6.0);
        ui.label(RichText::new(tr("Cmd+S saves")).color(p.weak).small());
    });
}

/// A large file that has not been edited yet: only the visible rows (and, for one very long
/// line, the visible columns) are laid out and painted, without a text field. Returns false
/// when the pointer is pressed on it, so the caller shows the real text field instead.
fn paint_still_text(ui: &mut egui::Ui, file: &OpenFile, fr: &EditorFrame, mt: &Metrics, plain: Color32, rows: (usize, usize), viewport: egui::Rect) -> bool {
    let (first, end) = rows;
    let top = first as f32 * EDITOR_LINE;
    let (font, dark, edit_id) = (&fr.font, fr.dark, fr.edit_id);
    let (lines, char_w) = (mt.lines, mt.char_w);
    let runs = &file.tokens;
    let origin = ui.cursor().min;
    let size = egui::vec2((file.max_columns as f32 * char_w).max(ui.available_width()), lines as f32 * EDITOR_LINE);
    let rect = egui::Rect::from_min_size(origin, size);
    let pressed = ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos()
        .is_some_and(|pos| rect.intersect(ui.clip_rect()).contains(pos)));
    if pressed {
        return false;
    }
    // Register the same widget id so the first press goes straight
    // to TextEdit, including drag selection and context menus.
    ui.allocate_space(size);
    ui.interact(rect, edit_id, egui::Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::Text);
    let mut lo = file.line_bytes[first];
    let mut hi = file.line_bytes.get(end).map_or(file.text.len(), |n| n - 1);
    let mut left = 0.;
    if end == first + 1 && hi - lo > 16_384 {
        let line = &file.text[lo..hi];
        if line.is_ascii() && !line.contains('\t') {
            let skip = ((viewport.left() / char_w) as usize).saturating_sub(32).min(line.len());
            left = skip as f32 * char_w;
            lo += skip;
            hi = hi.min(lo + (viewport.width() / char_w).ceil() as usize + 64);
        }
    }
    let start = runs.partition_point(|r| r.1 <= lo);
    let visible: Vec<_> = runs[start..].iter().take_while(|r| r.0 < hi)
        .map(|&(a, b, kind)| (a.max(lo) - lo, b.min(hi) - lo, kind)).collect();
    let job = layout_job(&file.text[lo..hi], &visible, font, plain, dark);
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    ui.painter().galley(origin + egui::vec2(left, top), galley, plain);
    true
}

/// The editor's right-click menu; `sel` is the selection it acts on.
fn context_menu(resp: &egui::Response, sel: (usize, usize)) -> Option<MenuAct> {
    let mut act = None;
    resp.context_menu(|ui| {
        let has = sel.1 > sel.0;
        if ui.add_enabled(has, egui::Button::new(tr("Cut"))).clicked() {
            act = Some(MenuAct::Cut);
            ui.close();
        }
        if ui.add_enabled(has, egui::Button::new(tr("Copy"))).clicked() {
            act = Some(MenuAct::Copy);
            ui.close();
        }
        if ui.button(tr("Paste")).clicked() {
            act = Some(MenuAct::Paste);
            ui.close();
        }
        ui.separator();
        if ui.button(tr("Select all")).clicked() {
            act = Some(MenuAct::SelectAll);
            ui.close();
        }
        if ui.add_enabled(has, egui::Button::new(tr("Insert selection into chat"))).clicked() {
            act = Some(MenuAct::ToChat);
            ui.close();
        }
    });
    act
}

/// The greyed prediction at the caret (`at`); lines after the first cover the text below them.
fn paint_ghost(ui: &mut egui::Ui, g: &Ghost, at: egui::Rect, offset: egui::Vec2, font: &egui::FontId, p: &Palette) {
    let row_h = at.height();
    let grey = p.weak.gamma_multiply(0.85);
    let lines: Vec<&str> = g.text.split('\n').collect();
    let width = |l: &str| ui.fonts_mut(|f| f.glyph_width(font, 'm')) * l.chars().count() as f32;
    if lines.len() > 1 {
        // lines below the caret cover the text that is there, as a preview
        let w = lines[1..].iter().map(|l| width(l)).fold(0.0, f32::max) + 8.0;
        let r = egui::Rect::from_min_size(egui::pos2(offset.x, at.top() + row_h), egui::vec2(w, row_h * (lines.len() - 1) as f32));
        ui.painter().rect_filled(r, 0.0, p.bg);
    }
    for (n, l) in lines.iter().enumerate() {
        let x = if n == 0 { at.left() } else { offset.x };
        ui.painter().text(egui::pos2(x, at.top() + row_h * n as f32), egui::Align2::LEFT_TOP, l, font.clone(), grey);
    }
}

/// Find matches over the text (the selected one stronger), only those in view.
fn paint_matches(ui: &egui::Ui, out: &egui::text_edit::TextEditOutput, starts: &[usize], total: usize, matches: &[(usize, usize)]) {
    let offset = out.galley_pos.to_vec2();
    let clip = ui.clip_rect();
    let current = out.cursor_range.map(|r| {
        let (a, b) = (r.primary.index.0.min(r.secondary.index.0), r.primary.index.0.max(r.secondary.index.0));
        (a, b)
    });
    for &(s, e) in matches.iter().take(5000) {
        for r in range_rects(&out.galley, starts, s, e, total) {
            let r = r.translate(offset);
            if r.bottom() < clip.top() || r.top() > clip.bottom() {
                continue;
            }
            let on = current == Some((s, e));
            let c = if on { egui::Color32::from_rgba_unmultiplied(255, 150, 0, 110) } else { egui::Color32::from_rgba_unmultiplied(255, 200, 0, 70) };
            ui.painter().rect_filled(r, 2.0, c);
        }
    }
}

/// Problems: a red wave under the text, the message on hover.
fn paint_problems(ui: &egui::Ui, out: &egui::text_edit::TextEditOutput, starts: &[usize], total: usize, diags: &[crate::check::Diag], p: &Palette) {
    let offset = out.galley_pos.to_vec2();
    let clip = ui.clip_rect();
    for (n, d) in diags.iter().enumerate() {
        for r in range_rects(&out.galley, starts, d.start, d.end, total) {
            let r = r.translate(offset);
            if r.bottom() < clip.top() || r.top() > clip.bottom() {
                continue;
            }
            let y = r.bottom() - 1.0;
            let mut pts = Vec::new();
            let mut x = r.left();
            let mut up = false;
            while x < r.right() {
                pts.push(egui::pos2(x, if up { y - 2.0 } else { y }));
                x += 2.0;
                up = !up;
            }
            pts.push(egui::pos2(r.right(), y));
            ui.painter().add(egui::Shape::line(pts, egui::Stroke::new(1.2, p.bad)));
            ui.interact(r, ui.make_persistent_id(("diag", n)), egui::Sense::hover()).on_hover_text(RichText::new(&d.msg).color(p.bad));
        }
    }
}

/// The carets next to the primary one, with their selections.
fn paint_carets(ui: &egui::Ui, out: &egui::text_edit::TextEditOutput, starts: &[usize], total: usize, extras: &[Sel], p: &Palette) {
    let offset = out.galley_pos.to_vec2();
    for s in extras {
        let (lo, hi) = s.range();
        for r in range_rects(&out.galley, starts, lo, hi, total) {
            ui.painter().rect_filled(r.translate(offset), 2.0, p.accent.gamma_multiply(0.3));
        }
        let c = out.galley.pos_from_cursor(CCursor::new(s.head)).translate(offset);
        ui.painter().line_segment([c.left_top(), c.left_bottom()], egui::Stroke::new(1.5, p.text));
    }
}

/// The line numbers of the rows `first..end` (0-based), in a column of their own at the left,
/// starting `top` down so they line up with the text.
fn paint_gutter(ui: &mut egui::Ui, rows: (usize, usize), top: f32, width: f32, font: &egui::FontId, color: Color32) {
    let (first, end) = rows;
    let numbers: String = (first + 1..=end).map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
    ui.allocate_ui_with_layout(egui::vec2(width, 0.0), egui::Layout::top_down(egui::Align::Max), |ui| {
        ui.set_width(width);
        ui.add_space(top);
        ui.add(egui::Label::new(RichText::new(numbers).font(font.clone()).line_height(Some(EDITOR_LINE)).color(color)).selectable(false));
    });
}

/// Remembers the selection, so that the right-click menu acts on it. A right-click would move the
/// caret and drop the selection: the one from before it is put back.
fn track_selection(ui: &egui::Ui, out: &egui::text_edit::TextEditOutput, total: usize, last_sel: &mut (usize, usize), menu_sel: &mut (usize, usize), restore: &mut Option<(usize, usize)>) {
    let rpress = out.response.hovered() && ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Secondary));
    if rpress {
        let (a, b) = *last_sel;
        *menu_sel = (a.min(total), b.min(total));
        *restore = Some(*menu_sel);
        ui.ctx().request_repaint();
    } else if let Some(r) = out.cursor_range {
        let (a, b) = (r.primary.index.0.min(r.secondary.index.0), r.primary.index.0.max(r.secondary.index.0));
        *last_sel = (a, b);
        if out.response.long_touched() {
            *menu_sel = (a.min(total), b.min(total));
        }
    }
}

/// Completion: opens on typing, refilters as the word changes, closes when the caret leaves it.
/// `alone` is whether there is a single caret and the text field has focus.
fn update_suggestions(sugg: &mut Option<crate::complete::Suggest>, file: &OpenFile, caret: Option<usize>, alone: bool, typed: bool, invoke: bool, others: &[&str]) {
    match caret {
        Some(c) if alone => {
            if let Some(s) = sugg.as_mut() {
                if !s.update(&file.text, c) {
                    *sugg = None;
                }
            } else if typed || invoke {
                *sugg = crate::complete::Suggest::open(&file.text, c, file.lang.keywords(), others, invoke);
            }
        }
        _ => *sugg = None,
    }
}

/// The line and the column (both from 1) of the character offset `at`.
fn line_and_column(text: &str, at: usize) -> (usize, usize) {
    let before: String = text.chars().take(at).collect();
    let ln = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    (ln, col)
}

/// Alt+click adds a caret where the primary one was.
fn add_caret_on_alt_click(ui: &egui::Ui, out: &egui::text_edit::TextEditOutput, range: CCursorRange, prim_before: Sel, extras: &mut Vec<Sel>) {
    if out.response.clicked() && ui.input(|i| i.modifiers.alt) {
        let moved = Sel { anchor: range.secondary.index.0, head: range.primary.index.0 };
        if prim_before.range() != moved.range() {
            extras.push(prim_before);
        }
        let mut all = vec![moved];
        all.extend(extras.iter().copied());
        edit::normalize(&mut all, 0);
        let keep: Vec<Sel> = all.into_iter().filter(|s| s.range() != moved.range()).collect();
        *extras = keep;
    }
}
