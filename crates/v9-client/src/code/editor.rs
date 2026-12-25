//! The text editor itself: input handling, painting, find and completion.
//!
//! `editor` runs the parts of one frame in a fixed order; each part is a method below. A part
//! borrows the open file as `self.tabs[self.active]`, which borrows only the `tabs` field, so it
//! can use the other fields of the view at the same time. What the parts hand to each other
//! within a frame lives in [`EditorFrame`].

use super::*;
use crate::theme::Tip;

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
    /// The editor: tabs, the path of the file, and its text with line numbers.
    pub fn editor(&mut self, ui: &mut egui::Ui, roots: &[PathBuf], p: &Palette) {
        self.editor_shortcuts(ui);
        if self.active >= self.tabs.len() {
            empty_editor(ui, p);
            return;
        }
        self.refresh_defs(ui.ctx(), roots);
        self.path_bar(ui, roots, p);
        self.disk_banner(ui, p);

        let mut fr = EditorFrame {
            ctx: ui.ctx().clone(),
            dark: ui.visuals().dark_mode,
            font: editor_font(),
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
        // a tab brought back from the last run: the caret goes where it was
        if let Some(at) = self.tabs[self.active].restore_caret.take() {
            self.select = Some((at, at));
            self.jump = Some(at);
            // the editor reports no caret until it has focus: the status bar and breadcrumbs take it from here
            let c = line_and_column(&self.tabs[self.active].text, at);
            self.cursor = c;
            self.tabs[self.active].caret_line = c.0 - 1;
        }
        // and the scroll: where it was left wins over bringing the caret into view
        if let Some(y) = self.tabs[self.active].restore_scroll.take() {
            self.scroll_to = Some(y);
            self.jump = None;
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
        if std::mem::take(&mut self.focus_text) {
            fr.ctx.memory_mut(|m| m.request_focus(edit_id));
        }
        fr.focused = fr.ctx.memory(|m| m.has_focus(edit_id));
        self.multi_carets(ui, &mut fr);
        self.completion_keys(ui, &mut fr);
        if fr.state_changed || fr.multi_changed {
            state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(fr.prim.anchor), CCursor::new(fr.prim.head))));
            state.store(&fr.ctx, fr.edit_id);
        }

        let file = &mut self.tabs[self.active];
        file.refresh(&fr.ctx, self.opts.bracket_colours);
        file.update_changes(&fr.ctx);
        let diags = file.diags.clone();
        self.restore_folds();
        self.sync_folds(&fr);
        self.remember_folds();
        let mt = self.metrics(ui, &fr);
        // the ruler is the outermost column, at the right edge; the minimap is next to it
        self.ruler(ui, p, &diags);
        if ui.available_width() > 520.0 && self.opts.minimap {
            self.minimap(ui, p, &fr, &mt);
        }
        self.text_area(ui, p, &fr, &mt, &diags);
        if let Some(nav) = self.track.show_peek(&fr.ctx, &self.defs.roots, p) {
            self.apply_nav(nav, &fr.ctx);
        }
    }

    /// Cmd+S saves, Cmd+F opens find, Cmd+W closes the tab (asking first when it has changes).
    fn editor_shortcuts(&mut self, ui: &mut egui::Ui) {
        self.track_keys(ui);
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S)) {
            self.save_active();
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) && !self.tabs.is_empty() {
            self.find.open = true;
            self.find.focus = true;
            self.find.prefill = true;
        }
        if !self.tabs.is_empty() && self.active < self.tabs.len() {
            self.fold_keys(ui);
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

    /// Cmd+Alt+[ folds the block around the caret, Cmd+Alt+] opens the fold on its line; with Shift
    /// they fold and open every block. Up and Down step over a fold instead of into it.
    fn fold_keys(&mut self, ui: &mut egui::Ui) {
        if self.fold_chord(ui) {
            return;
        }
        let both = Modifiers::COMMAND | Modifiers::ALT;
        // the shortcuts with Shift first: a match ignores extra Shift
        let (fold_all, unfold_all) = ui.input_mut(|i| (i.consume_key(both | Modifiers::SHIFT, Key::OpenBracket), i.consume_key(both | Modifiers::SHIFT, Key::CloseBracket)));
        let (fold, unfold) = if fold_all || unfold_all { (false, false) } else { ui.input_mut(|i| (i.consume_key(both, Key::OpenBracket), i.consume_key(both, Key::CloseBracket))) };
        let caret = self.cursor.0.saturating_sub(1);
        let file = &mut self.tabs[self.active];
        if unfold_all {
            file.folds.clear();
        } else if fold_all {
            for r in file.scopes.all_folds() {
                file.folds.add(r);
            }
        } else if fold {
            let folds = &file.folds;
            if let Some(r) = file.scopes.fold_around(caret, |r| folds.at_open(r.open as usize).is_some()) {
                file.folds.add(r);
            }
        } else if unfold {
            if !file.folds.remove_open(caret) {
                if let Some(r) = file.folds.container(caret).copied() {
                    file.folds.remove_open(r.open as usize);
                }
            }
        } else {
            self.step_over_fold(ui, caret);
            return;
        }
        file.fold_lines = file.line_bytes.len();
        // a caret inside what was folded goes to the line that shows it
        if let Some(f) = file.folds.container(caret).copied() {
            let at = line_span(&file.text, f.open as usize).1;
            self.select = Some((at, at));
        }
        ui.ctx().request_repaint();
    }

    /// Cmd+K and then Cmd+0 folds everything, J opens everything, L toggles the block at the caret,
    /// 1 to 7 fold that level, 8 / 9 fold / open the regions, / folds the block comments, [ and ] fold and
    /// open the block at the caret with what is inside it. True when the key was part of a chord.
    fn fold_chord(&mut self, ui: &mut egui::Ui) -> bool {
        let now = ui.input(|i| i.time);
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::K)) {
            self.chord = Some(now);
            return true;
        }
        match self.chord {
            Some(t) if now - t <= 3.0 => {}
            Some(_) => {
                self.chord = None;
                return false;
            }
            None => return false,
        }
        const LEVELS: [Key; 7] = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7];
        let keys = [Key::Num0, Key::J, Key::L, Key::OpenBracket, Key::CloseBracket, Key::Num8, Key::Num9, Key::Slash];
        let pressed = keys.into_iter().chain(LEVELS).find(|k| ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, *k)));
        let Some(key) = pressed else { return false };
        self.chord = None;
        let caret = self.cursor.0.saturating_sub(1);
        let file = &mut self.tabs[self.active];
        let level = LEVELS.iter().position(|k| *k == key).map(|n| n + 1);
        match (key, level) {
            (Key::Num0, _) => file.scopes.all_folds().into_iter().for_each(|r| file.folds.add(r)),
            (Key::J, _) => file.folds.clear(),
            (Key::L, _) => {
                if !file.folds.remove_open(caret) {
                    if let Some(c) = file.folds.container(caret).copied() {
                        file.folds.remove_open(c.open as usize);
                    } else if let Some(r) = file.scopes.fold_around(caret, |_| false) {
                        file.folds.add(r);
                    }
                }
            }
            (Key::OpenBracket, _) => {
                if let Some(r) = file.scopes.fold_around(caret, |_| false) {
                    for inner in file.scopes.all_folds().into_iter().filter(|f| r.open <= f.open && f.last <= r.last) {
                        file.folds.add(inner);
                    }
                }
            }
            (Key::CloseBracket, _) => {
                let r = file.folds.container(caret).copied().or_else(|| file.scopes.fold_around(caret, |_| false));
                if let Some(r) = r {
                    file.folds.remove_within(r.open, r.last);
                }
            }
            (Key::Num8, _) => file.scopes.mark_folds().into_iter().for_each(|r| file.folds.add(r)),
            (Key::Num9, _) => file.scopes.mark_folds().iter().for_each(|r| {
                file.folds.remove_open(r.open as usize);
            }),
            (Key::Slash, _) => file.scopes.comment_ranges().iter().for_each(|r| file.folds.add(*r)),
            (_, Some(n)) => {
                // the block the caret is in stays open
                for r in file.scopes.folds_by_level(n).into_iter().filter(|r| !(r.open as usize <= caret && caret <= r.last as usize)) {
                    file.folds.add(r);
                }
            }
            _ => {}
        }
        file.fold_lines = file.line_bytes.len();
        if let Some(f) = file.folds.container(caret).copied() {
            let at = line_span(&file.text, f.open as usize).1;
            self.select = Some((at, at));
        }
        ui.ctx().request_repaint();
        true
    }

    /// Arrow Down on the line of a fold goes to the line that closes it, Arrow Up on that line goes back.
    fn step_over_fold(&mut self, ui: &mut egui::Ui, caret: usize) {
        let file = &self.tabs[self.active];
        if file.folds.is_empty() || !self.extras.is_empty() || !ui.memory(|m| m.has_focus(ui.make_persistent_id(("code_edit", &file.path)))) {
            return;
        }
        let (target, key) = if let Some(f) = file.folds.at_open(caret) {
            (f.last as usize + 1, Key::ArrowDown)
        } else if let Some(f) = file.folds.closing(caret) {
            (f.open as usize, Key::ArrowUp)
        } else {
            return;
        };
        // with Shift the selection grows over the whole fold instead of the caret moving
        let shift = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { key: k, pressed: true, modifiers, .. } if *k == key && modifiers.shift)));
        if ui.input_mut(|i| i.consume_key(if shift { Modifiers::SHIFT } else { Modifiers::NONE }, key)) {
            let (start, end) = line_span(&file.text, target);
            let at = (start + self.cursor.1.saturating_sub(1)).min(end);
            self.select = Some((if shift { file.anchor_at } else { at }, at));
            ui.ctx().request_repaint();
        }
    }

    /// Puts the folds right after the text changed (they follow the lines that moved, and those
    /// that are not blocks any more are opened) and opens the ones that hide the caret or the
    /// place the window was asked to show.
    fn sync_folds(&mut self, fr: &EditorFrame) {
        let cursor_line = self.cursor.0.saturating_sub(1);
        let jump = self.jump;
        let file = &mut self.tabs[self.active];
        let lines = file.line_bytes.len();
        if !self.demo_folds.is_empty() && !file.scopes.is_empty() {
            for open in std::mem::take(&mut self.demo_folds) {
                if let Some(r) = file.scopes.fold_at(open) {
                    file.folds.add(r);
                }
            }
            file.fold_lines = lines;
        }
        if file.folds.is_empty() {
            file.fold_lines = lines;
            return;
        }
        let before = file.folds.clone();
        if lines != file.fold_lines {
            // the edit was at the caret, which the last frame left after what it typed or pasted
            let delta = lines as i64 - file.fold_lines as i64;
            let at = if delta > 0 { cursor_line.saturating_sub(delta as usize) } else { cursor_line };
            file.folds.edited(at, delta);
            file.fold_lines = lines;
        }
        if file.pending.is_none() {
            file.folds.retain_valid(&file.scopes);
        }
        // a caret goes where it is shown; a selection may reach into a fold without opening it
        let selecting = fr.prim.anchor != fr.prim.head;
        for at in [(!selecting).then_some(fr.prim.head), jump].into_iter().flatten() {
            if !file.folds.is_empty() {
                let line = line_of_char(&file.text, at);
                file.folds.reveal(line);
            }
        }
        if file.folds != before {
            fr.ctx.request_repaint();
        }
    }

    /// Folds a file the way it was left the last time: the remembered blocks that still open on the
    /// same line, with the same text, once the file has been analysed.
    fn restore_folds(&mut self) {
        let file = &mut self.tabs[self.active];
        if file.folds_restored || file.pending.is_some() || file.tokens_of.0 == usize::MAX {
            return;
        }
        file.folds_restored = true;
        let key = file.path.to_string_lossy();
        if let Some((_, saved)) = self.fold_memory.iter().find(|(p, _)| *p == key) {
            for &(open, fingerprint) in saved {
                if line_key(line_text(&file.text, open as usize)) == fingerprint {
                    if let Some(r) = file.scopes.fold_at(open as usize) {
                        file.folds.add(r);
                    }
                }
            }
        }
        file.fold_lines = file.line_bytes.len();
        file.folds_seen = file.folds.clone();
    }

    /// Writes the folds of the file in front to the memory when they changed.
    fn remember_folds(&mut self) {
        const FILES: usize = 200;
        const PER_FILE: usize = 300;
        let file = &mut self.tabs[self.active];
        if !file.folds_restored || file.folds == file.folds_seen {
            return;
        }
        file.folds_seen = file.folds.clone();
        let saved: Vec<(u32, u64)> = file
            .folds
            .opens()
            .take(PER_FILE)
            .map(|open| (open, line_key(line_text(&file.text, open as usize))))
            .collect();
        let key = file.path.to_string_lossy().into_owned();
        self.fold_memory.retain(|(p, _)| *p != key);
        if !saved.is_empty() {
            self.fold_memory.push((key, saved));
            let extra = self.fold_memory.len().saturating_sub(FILES);
            self.fold_memory.drain(..extra);
        }
        self.fold_memory_dirty = true;
    }

    /// Folds the block that opens on the line `open`, or opens it when it is folded.
    pub(super) fn toggle_fold(&mut self, open: usize) {
        let caret = self.cursor.0.saturating_sub(1);
        let file = &mut self.tabs[self.active];
        if file.folds.remove_open(open) {
            return;
        }
        let Some(r) = file.scopes.fold_at(open) else { return };
        file.folds.add(r);
        file.fold_lines = file.line_bytes.len();
        if (r.first as usize..=r.last as usize).contains(&caret) {
            let at = line_span(&file.text, open).1;
            self.select = Some((at, at));
        }
    }

    /// The breadcrumbs above the text (the path of the file, then the classes and functions the caret
    /// is in) and, for markdown, the preview / edit / source switch. A folder goes to its place in the
    /// explorer; the file and the symbols open a list to jump to one.
    fn path_bar(&mut self, ui: &mut egui::Ui, roots: &[PathBuf], p: &Palette) {
        let file = &mut self.tabs[self.active];
        let line = file.caret_line;
        // the parts of the project-relative path, and what is under the caret
        let (base, rel) = roots.iter().find_map(|r| file.path.strip_prefix(r).ok().map(|rel| (r.clone(), rel))).unwrap_or((PathBuf::from(std::path::MAIN_SEPARATOR_STR), file.path.as_path()));
        let names: Vec<String> = rel.components().filter(|c| matches!(c, std::path::Component::Normal(_))).map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        let mut crumbs: Vec<(String, Crumb)> = Vec::new();
        let mut dir = base;
        for (i, name) in names.iter().enumerate() {
            dir.push(name);
            crumbs.push((name.clone(), if i + 1 == names.len() { Crumb::File } else { Crumb::Dir(dir.clone()) }));
        }
        let outline = file.symbols.path_at(line);
        if file.lang != Lang::Markdown || file.markdown_mode != MarkdownMode::Preview {
            crumbs.extend(outline.iter().map(|&i| (file.symbols.get(i).name.clone(), Crumb::Symbol(i))));
        }
        let (mut goto, mut reveal, mut picked): (Option<usize>, Option<PathBuf>, Option<(PathBuf, bool)>) = (None, None, None);
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            if file.lang == Lang::Markdown {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.selectable_value(&mut file.markdown_mode, MarkdownMode::Preview, tr("Live preview"));
                ui.selectable_value(&mut file.markdown_mode, MarkdownMode::Inline, tr("Inline edit"));
                ui.selectable_value(&mut file.markdown_mode, MarkdownMode::Source, tr("Markdown source"));
                ui.add_space(8.0);
                ui.spacing_mut().item_spacing.x = 0.0;
            }
            let font = egui::TextStyle::Small.resolve(ui.style());
            let height = ui.text_style_height(&egui::TextStyle::Small) + 2.0;
            let text_w = |ui: &mut egui::Ui, s: &str| ui.fonts_mut(|f| f.layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE).size().x);
            let icon_w = |c: &Crumb| if matches!(c, Crumb::Symbol(_)) { 12.0 } else { 0.0 };
            let widths: Vec<f32> = crumbs.iter().map(|(n, c)| text_w(ui, n) + icon_w(c) + 8.0).collect();
            // too long: the folders furthest from the file go first
            let last_dir = crumbs.iter().position(|(_, c)| matches!(c, Crumb::File)).unwrap_or(0);
            let fits = |skip: usize| widths[skip..].iter().sum::<f32>() + 16.0 * (widths.len() - skip) as f32 + if skip > 0 { 30.0 } else { 0.0 } <= ui.available_width();
            let skip = (0..last_dir).find(|&s| fits(s)).unwrap_or(last_dir);
            if skip > 0 {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, height), egui::Sense::hover());
                ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "…", font.clone(), p.weak);
            }
            let last = crumbs.len().saturating_sub(1);
            for (k, (name, crumb)) in crumbs.iter().enumerate().skip(skip) {
                if k > skip || skip > 0 {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, height), egui::Sense::hover());
                    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "›", font.clone(), p.weak);
                }
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(widths[k], height), egui::Sense::click());
                let color = if resp.hovered() || k == last { p.text } else { p.weak };
                let mut x = rect.left() + 4.0;
                if let Crumb::Symbol(i) = crumb {
                    ui.painter().circle_filled(egui::pos2(x + 3.0, rect.center().y), 3.0, symbol_color(file.symbols.get(*i).kind, p));
                    x += 12.0;
                }
                ui.painter().text(egui::pos2(x, rect.center().y), egui::Align2::LEFT_CENTER, name, font.clone(), color);
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                match crumb {
                    // a folder lists what is next to it; a file with no symbols, the files of its folder
                    Crumb::Dir(path) => dir_list(&resp, path.parent().unwrap_or(path), path, &mut picked),
                    Crumb::File if file.symbols.is_empty() => dir_list(&resp, file.path.parent().unwrap_or(&file.path), &file.path, &mut picked),
                    Crumb::File => symbol_list(&resp, &file.symbols, (0..file.symbols.len()).collect(), true, &outline, &mut goto),
                    Crumb::Symbol(i) => symbol_list(&resp, &file.symbols, file.symbols.siblings(*i), false, &outline, &mut goto),
                }
            }
        });
        ui.add_space(4.0);
        if let Some((path, is_dir)) = picked {
            if is_dir {
                reveal = Some(path);
            } else {
                self.open(&path);
            }
        }
        if let Some(path) = reveal {
            self.reveal_in_tree(&path);
        }
        if let Some(line) = goto {
            self.goto_line(ui, line);
        }
    }

    /// Puts the caret on the first character of `line` (from 0), shows it and gives the text the keyboard.
    fn goto_line(&mut self, ui: &egui::Ui, line: usize) {
        let file = &mut self.tabs[self.active];
        file.caret_line = line;
        let edit_id = ui.make_persistent_id(("code_edit", &file.path));
        ui.memory_mut(|m| m.request_focus(edit_id));
        ui.ctx().request_repaint();
        let (start, end) = line_span(&file.text, line);
        let indent = file.text.chars().skip(start).take(end - start).take_while(|c| c.is_whitespace()).count();
        self.select = Some((start + indent, start + indent));
        self.jump = Some(start + indent);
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
            // it floats at the top right of the text, left of the minimap, and takes no row of the editor
            let right = ui.max_rect().right() - if ui.available_width() > 520.0 && self.opts.minimap { MINIMAP_W + 22.0 } else { 16.0 };
            let at = egui::pos2(right, ui.cursor().top() + 6.0);
            let area_id = ui.make_persistent_id("find_area");
            egui::Area::new(area_id).order(egui::Order::Foreground).pivot(egui::Align2::RIGHT_TOP).fixed_pos(at).show(&fr.ctx.clone(), |ui| {
              egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(10).inner_margin(Margin::symmetric(10, 8)).shadow(egui::epaint::Shadow { offset: [0, 2], blur: 10, spread: 0, color: Color32::from_black_alpha(60) }).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let r = crate::theme::input(ui, egui::TextEdit::singleline(&mut self.find.query).id(find_id).hint_text(tr("Find")).desired_width(220.0));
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
                    if ui.selectable_label(self.find.case, "Aa").tip(tr("Match case")).clicked() {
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
                    if icons::button(ui, Icon::Close, tr("Close"), false, p).clicked() {
                        self.find.open = false;
                    }
                });
                ui.horizontal(|ui| {
                    crate::theme::input(ui, egui::TextEdit::singleline(&mut self.find.replace).hint_text(tr("Replace")).desired_width(220.0));
                    if ui.button(tr("Replace")).clicked() {
                        replace = 1;
                    }
                    if ui.button(tr("Replace all")).clicked() {
                        replace = 2;
                    }
                });
              });
            });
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

    /// Shows the front file's editor details in the window status bar.
    pub(crate) fn status_items(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let Some(file) = self.tabs.get(self.active) else { return };
        let line_end = if file.text.contains("\r\n") { "CRLF" } else { "LF" };
        ui.label(RichText::new(format!("{}   UTF-8   {line_end}", file.lang.label())).small().color(p.weak));
        if file.lang == Lang::Markdown && file.markdown_mode == MarkdownMode::Preview {
            return;
        }
        let same_file = self.extras_file.as_ref() == Some(&file.path);
        let (line, column) = if same_file { self.cursor } else { line_and_column(&file.text, file.caret_at) };
        ui.label(RichText::new(trf("Ln {}, Col {}", &[&line.max(1).to_string(), &column.max(1).to_string()])).small().color(p.weak));
        if same_file && !self.extras.is_empty() {
            let count = 1 + self.extras.len();
            ui.label(RichText::new(trf("{} cursors", &[&count.to_string()])).small().color(p.accent));
        }
        if file.diags.is_empty() {
            ui.label(RichText::new(tr("No problems")).small().color(p.weak));
        } else if let Some(first) = file.diags.first() {
            let count = file.diags.len();
            let label = RichText::new(trf("{} problems", &[&count.to_string()])).small().color(p.bad);
            let response = ui.add(egui::Label::new(label).sense(egui::Sense::click()))
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .tip(format!("{}:{}  {}", first.line, first.col, first.msg));
            if response.clicked() {
                let caret = file.caret_at.min(file.anchor_at);
                let next = file.diags.iter().find(|diag| diag.start > caret).unwrap_or(first);
                self.select = Some((next.start, next.start));
                self.jump = Some(next.start);
                ui.ctx().request_repaint();
            }
        }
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
            || !self.extras.is_empty() || file.lang == Lang::Markdown || !file.folds.is_empty();
        let large = lines > 250 || file.text.len() > 16_384;
        Metrics { lines, char_w, gutter_w, gutter, large }
    }

    /// The overview ruler at the right edge, like VS Code's: a mark where the whole file has something to
    /// look at (lines that differ from git, problems, matches of the search and the caret), at the place
    /// the line is in the file whatever is on screen. A click goes there.
    fn ruler(&mut self, ui: &mut egui::Ui, p: &Palette, diags: &[crate::check::Diag]) {
        let (_, vh, ch) = self.scroll;
        // the lines of the matches of the search, found again only when they changed
        if self.find.open && !self.matches.is_empty() {
            let key = self.matches_key ^ self.active as u64;
            if self.match_lines.0 != key {
                let mut lines = Vec::with_capacity(self.matches.len());
                let (mut line, mut at, mut m) = (0u32, 0usize, 0usize);
                for c in self.tabs[self.active].text.chars() {
                    while m < self.matches.len() && self.matches[m].0 == at {
                        lines.push(line);
                        m += 1;
                    }
                    line += (c == '\n') as u32;
                    at += 1;
                }
                lines.extend(std::iter::repeat_n(line, self.matches.len() - m));
                self.match_lines = (key, lines);
            }
        }
        let file = &self.tabs[self.active];
        let folds = &file.folds;
        let found: &[u32] = if self.find.open { &self.match_lines.1 } else { &[] };
        let caret = self.cursor.0.saturating_sub(1);
        let mut want = None;
        egui::Panel::right("code_ruler").exact_size(RULER_W).frame(egui::Frame::NONE).show_separator_line(false).show(ui, |ui| {
            let (rect, resp) = ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
            let painter = ui.painter_at(rect);
            // as the file is tall as the window, or 1:1 when it is shorter
            let scale = rect.height() / ch.max(vh).max(1.0);
            let y_of = |line: usize| rect.top() + folds.row(line) as f32 * editor_line() * scale;
            let h = (editor_line() * scale).max(2.0);
            let lane = |n: f32| rect.left() + 1.0 + n * 3.0;
            let mark = |lane_n: f32, line: usize, lines: usize, color: Color32| {
                let top = y_of(line);
                if top <= rect.bottom() {
                    painter.rect_filled(egui::Rect::from_min_size(egui::pos2(lane(lane_n), top), egui::vec2(3.0, (h * lines as f32).max(2.0))), 0.0, color);
                }
            };
            for m in &file.changes {
                match m.kind {
                    gitdiff::Change::Deleted => mark(0.0, m.start as usize, 1, change_color(m.kind)),
                    k => mark(0.0, m.start as usize, m.len as usize, change_color(k)),
                }
            }
            for line in found {
                mark(1.0, *line as usize, 1, Color32::from_rgb(0xd1, 0x86, 0x16));
            }
            for d in diags {
                mark(2.0, d.line.saturating_sub(1), 1, p.bad);
            }
            // the caret
            let y = y_of(caret);
            painter.rect_filled(egui::Rect::from_min_size(egui::pos2(rect.left(), y), egui::vec2(rect.width(), 2.0)), 0.0, p.weak.gamma_multiply(0.9));
            if resp.dragged() || resp.clicked() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    want = Some(((pos.y - rect.top()) / scale - vh / 2.0).clamp(0.0, (ch - vh).max(0.0)));
                }
            }
            resp.on_hover_cursor(egui::CursorIcon::Default);
        });
        if want.is_some() {
            self.scroll_to = want;
        }
    }

    /// The minimap on the right: a block per word in its colour, the problems, and the visible
    /// part, which a click or drag moves.
    fn minimap(&mut self, ui: &mut egui::Ui, p: &Palette, fr: &EditorFrame, mt: &Metrics) {
        let (dark, lines) = (fr.dark, mt.lines);
        let file = &self.tabs[self.active];
        let (off, vh, ch) = self.scroll;
        let mut want = None;
        egui::Panel::right("code_minimap").exact_size(MINIMAP_W).frame(egui::Frame::NONE).show_separator_line(false).show(ui, |ui| {
            let (rect, resp) = ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
            // folded lines are not in the text field, so they are not here either: what follows moves up
            let folds = &file.folds;
            let rows = folds.row(lines).max(1);
            let row_of: Vec<u32> = if folds.is_empty() { Vec::new() } else { folds.rows(lines) };
            let row = |line: usize| row_of.get(line).map_or(line, |r| *r as usize);
            let pitch = (rect.height() / rows as f32).clamp(0.3, 3.0);
            let used = rows as f32 * pitch;
            let painter = ui.painter_at(rect);
            let plain = p.weak.gamma_multiply(0.55);
            let col_w = 0.7;
            // a `#region` shows its name where its line would be drawn
            let mark_lines: HashSet<u32> = file.scopes.marks().iter().map(|m| m.0.open).collect();
            for (r, name) in file.scopes.marks() {
                if folds.hidden(r.open as usize) {
                    continue;
                }
                let y = rect.top() + row(r.open as usize) as f32 * pitch;
                if y <= rect.bottom() - 4.0 {
                    painter.text(egui::pos2(rect.left() + 6.0, y + pitch.min(3.0) / 2.0), egui::Align2::LEFT_CENTER, name, egui::FontId::proportional(9.5), p.text);
                }
            }
            for b in &file.blocks {
                if folds.hidden(b.line as usize) || mark_lines.contains(&b.line) {
                    continue;
                }
                let y = rect.top() + row(b.line as usize) as f32 * pitch;
                if y > rect.bottom() {
                    break;
                }
                let x = rect.left() + 6.0 + b.col as f32 * col_w;
                if x > rect.right() - 3.0 {
                    continue;
                }
                let w = (b.len as f32 * col_w).max(1.0).min(rect.right() - 3.0 - x);
                let color = b.kind.filter(|k| *k != Kind::Html).map(|k| kind_color(k, dark)).unwrap_or(plain);
                painter.rect_filled(egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, (pitch * 0.8).max(1.0))), 0.0, color);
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
        let opts = self.opts;
        let menu_sel_ref = &mut self.menu_sel;
        let track = &mut self.track;
        let index = self.defs.index.clone();
        let def_roots = &self.defs.roots;
        let mut nav_out: Option<Nav> = None;
        let nav_ref = &mut nav_out;
        let last_sel_ref = &mut self.last_sel;
        let mut restore: Option<(usize, usize)> = None;
        let sel_restore = &mut restore;
        let mut menu_act: Option<MenuAct> = None;
        let act_ref = &mut menu_act;
        let mut pin_click: Option<(usize, f32)> = None;
        let mut pin_fix: Option<f32> = None;
        let mut fold_click: Option<usize> = None;
        let folds = file.folds.clone();
        let mut area = egui::ScrollArea::both().id_salt(("code_text", file.path.clone())).auto_shrink([false, false]);
        if let Some(y) = self.scroll_to.take() {
            area = area.vertical_scroll_offset(y);
        }
        let sa = area.show_viewport(ui, |ui, viewport| {
            // rows are not lines when blocks are folded
            let first = folds.line(((viewport.top() / editor_line()).floor() as usize).saturating_sub(1)).min(lines - 1);
            let end = folds.line((viewport.bottom() / editor_line()).ceil() as usize + 2).min(lines).max(first + 1);
            let top = folds.row(first) as f32 * editor_line();
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let origin = ui.cursor().min;
                paint_gutter(ui, (first, end), top, gutter_w, font, gutter, &folds);
                ui.add_space(10.0 + FOLD_COL);
                let geo = Geo { origin, text_x: ui.cursor().min.x, gutter_w, char_w: mt.char_w };
                if large && !file.editor_active {
                    if paint_still_text(ui, file, fr, mt, plain, (first, end), viewport) {
                        let pin = paint_structure(ui, file, fr, mt, &geo, viewport, (first, end), None, opts, p);
                        (pin_click, fold_click) = (pin.click, pin.fold);
                        return;
                    }
                    file.editor_active = true;
                }
                let runs = &file.tokens;
                let live = file.lang == Lang::Markdown && file.markdown_mode == MarkdownMode::Inline;
                let caret = ctx.memory(|m| m.has_focus(edit_id)).then_some(prim.head);
                let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, _wrap: f32| {
                    if large && !live {
                        return source_viewport(ui, text.as_str(), runs, first.saturating_sub(4)..end + 4, prim.head, viewport, SourceStyle { font, plain, dark, folds: &folds });
                    }
                    let job = if live {
                        markdown_job(text.as_str(), caret, p)
                    } else {
                        layout_job_folded(text.as_str(), runs, font, plain, dark, &folds.byte_ranges(text.as_str()))
                    };
                    ui.fonts_mut(|f| f.layout_job(job))
                };
                // the line the caret is on is lit under the text: its place is kept, and filled in below
                let lit = ui.painter().add(egui::Shape::Noop);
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
                    file.caret_at = range.primary.index.0;
                    file.anchor_at = range.secondary.index.0;
                    add_caret_on_alt_click(ui, &out, range, prim_before, extras);
                    if range.is_empty() {
                        let line = new_cursor.map_or(0, |c| c.0 - 1);
                        paint_current_line(ui, lit, &geo, viewport, (file.folds.row(line), line), fr, mt, p);
                    }
                }
                fold_click = paint_fold_markers(ui, &out, file, (first, end), p).or(fold_click);
                if let Some(ci) = jump {
                    let r = out.galley.pos_from_cursor(CCursor::new(ci)).translate(offset);
                    ui.scroll_to_rect(r.expand2(egui::vec2(0.0, 40.0)), Some(egui::Align::Center));
                }
                if let Some(pair) = out.cursor_range.filter(|r| r.is_empty()).and_then(|r| file.brackets.pair_at(r.primary.index.0)) {
                    paint_bracket_pair(ui, &out, pair, mt.char_w, p);
                }
                // names: Cmd+click goes to the declaration, resting on one shows it, F12 asks for it
                {
                    let me: &OpenFile = &*file;
                    let look = || Lookup { index: &index, live: head.iter().chain(rest.iter()).chain(std::iter::once(me)).map(|t| (t.path.as_path(), t.defs.as_slice())).collect() };
                    if let Some(n) = track.pointer(ui, &out, me, &look, def_roots, p) {
                        *nav_ref = Some(n);
                    }
                }
                let pin = paint_structure(ui, file, fr, mt, &geo, viewport, (first, end), new_cursor.map(|(l, _)| l - 1), opts, p);
                pin_click = pin.click;
                fold_click = pin.fold.or(fold_click);
                // a caret that moved up behind the pinned lines is brought down below them
                if let (Some(range), Some(bottom), None) = (out.cursor_range, pin.bottom, jump) {
                    let c = out.galley.pos_from_cursor(range.primary).translate(offset);
                    if range.primary.index.0 != prim_before.head && c.top() < bottom && c.bottom() > geo.origin.y + viewport.top() {
                        pin_fix = Some((viewport.top() - (bottom - c.top())).max(0.0));
                    }
                }
            });
        });
        if let Some(r) = restore {
            if r.1 > r.0 {
                self.select = Some(r);
            }
        }
        if let Some(open) = fold_click {
            self.toggle_fold(open);
            ctx.request_repaint();
        }
        if let Some((at, y)) = pin_click {
            self.select = Some((at, at));
            self.scroll_to = Some(y);
            ctx.memory_mut(|m| m.request_focus(edit_id));
            ctx.request_repaint();
        } else if let Some(y) = pin_fix {
            self.scroll_to = Some(y);
            ctx.request_repaint();
        }
        if let Some(act) = menu_act {
            self.apply_menu_act(act, ctx);
        }
        if req_out.is_some() {
            self.completion_req = req_out;
        }
        self.scroll = (sa.state.clamped_offset().y, sa.inner_rect.height(), sa.content_size.y);
        self.tabs[self.active].scroll_y = self.scroll.0;
        if let Some(c) = new_cursor {
            self.cursor = c;
            // the breadcrumbs above were drawn with the line of the frame before
            let file = &mut self.tabs[self.active];
            if file.caret_line != c.0 - 1 {
                file.caret_line = c.0 - 1;
                ctx.request_repaint();
            }
        }
        if let Some(nav) = nav_out {
            self.apply_nav(nav, ctx);
        }
    }

    /// Does what was picked in the right-click menu, on the selection the menu was opened with.
    pub(super) fn apply_menu_act(&mut self, act: MenuAct, ctx: &egui::Context) {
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
            MenuAct::GoTo | MenuAct::Peek | MenuAct::Usages => {
                let task = match act {
                    MenuAct::Peek => Task::Peek,
                    MenuAct::Usages => Task::Usages,
                    _ => Task::Go,
                };
                let at = self.track.menu_byte.take().map(|b| file.text[..b.min(file.text.len())].chars().count());
                self.track.want = Some(Want { task, at });
                ctx.request_repaint();
            }
            MenuAct::ToChat if !chosen.is_empty() => {
                // the lines the selection touches (one that ends at the start of a line stops above it)
                let first = line_of_char(&file.text, lo) + 1;
                let last = line_of_char(&file.text, if hi > lo && chosen.ends_with('\n') { hi - 1 } else { hi }) + 1;
                self.to_chat = Some(ToChat { path: file.path.clone(), name: file.name(), lang: file.lang.label().to_string(), first, last: last.max(first), text: chosen });
            }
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
    let top = first as f32 * editor_line();
    let (font, dark, edit_id) = (&fr.font, fr.dark, fr.edit_id);
    let (lines, char_w) = (mt.lines, mt.char_w);
    let runs = &file.tokens;
    let origin = ui.cursor().min;
    let size = egui::vec2((file.max_columns as f32 * char_w).max(ui.available_width()), lines as f32 * editor_line());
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
        crate::theme::menu_look(ui);
        let has = sel.1 > sel.0;
        for (label, key, what) in [("Go to definition", "F12", MenuAct::GoTo), ("Peek definitions", "Alt+F12", MenuAct::Peek), ("Find usages", "Shift+F12", MenuAct::Usages)] {
            if ui.add(egui::Button::new(tr(label)).shortcut_text(key)).clicked() {
                act = Some(what);
                ui.close();
            }
        }
        ui.separator();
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
            ui.interact(r, ui.make_persistent_id(("diag", n)), egui::Sense::hover()).tip(d.msg.clone());
        }
    }
}

/// A box round each bracket of the pair next to the caret (character offsets).
fn paint_bracket_pair(ui: &egui::Ui, out: &egui::text_edit::TextEditOutput, pair: (usize, usize), char_w: f32, p: &Palette) {
    let offset = out.galley_pos.to_vec2();
    for c in [pair.0, pair.1] {
        let at = out.galley.pos_from_cursor(CCursor::new(c)).translate(offset);
        let r = egui::Rect::from_min_size(at.left_top(), egui::vec2(char_w, at.height()));
        ui.painter().rect_filled(r, 1.0, Color32::from_rgba_unmultiplied(0, 100, 0, 38));
        ui.painter().rect_stroke(r, 1.0, egui::Stroke::new(1.0, p.weak), egui::StrokeKind::Inside);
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

/// Where the content of the text area sits on screen this frame.
struct Geo {
    /// The top left of the content, which scrolls with it.
    origin: egui::Pos2,
    /// The left edge of the text.
    text_x: f32,
    gutter_w: f32,
    char_w: f32,
}

/// What the structure painted over the text found out.
#[derive(Default)]
struct Pinned {
    /// A pinned line was clicked: the character offset of its start, and the scroll offset that
    /// brings that line to the place it was pinned at.
    click: Option<(usize, f32)>,
    /// The screen y where the pinned lines end; none when there are none.
    bottom: Option<f32>,
    /// A fold arrow was clicked: the line it is on.
    fold: Option<usize>,
}

/// What a part of the breadcrumbs stands for.
enum Crumb {
    /// A folder of the path.
    Dir(PathBuf),
    /// The file.
    File,
    /// A class, function or heading the caret is in (index in the file's symbols).
    Symbol(usize),
}

/// The colour of the dot before a symbol in the breadcrumbs and of its kind in the lists.
fn symbol_color(kind: SymKind, p: &Palette) -> Color32 {
    let dark = p.bg.r() < 128;
    match kind {
        SymKind::Function => kind_color(Kind::Function, dark),
        SymKind::Method => if dark { Color32::from_rgb(0xb1, 0x80, 0xd7) } else { Color32::from_rgb(0x65, 0x2d, 0x90) },
        SymKind::Heading => p.weak,
        SymKind::Key => kind_color(Kind::Variable, dark),
        SymKind::Region => kind_color(Kind::Comment, dark),
        _ => kind_color(Kind::Type, dark),
    }
}

/// The menu a breadcrumb opens: `items` of `symbols` (indented by nesting when `nested`), those on
/// the caret's path marked; a pick sets `goto` to its line.
/// The popup of a folder crumb: the entries of `dir` (folders first), `current` marked; a pick is
/// returned with whether it is a folder.
fn dir_list(resp: &egui::Response, dir: &Path, current: &Path, picked: &mut Option<(PathBuf, bool)>) {
    let _ = egui::Popup::menu(resp).show(|ui| {
        crate::theme::menu_look(ui);
        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            for e in list_dir(dir).into_iter().take(500) {
                let name = if e.dir { format!("{}/", e.name) } else { e.name.clone() };
                if crate::theme::menu_option(ui, name, e.path == current).clicked() {
                    *picked = Some((e.path.clone(), e.dir));
                    ui.close();
                }
            }
        });
    });
}

fn symbol_list(resp: &egui::Response, symbols: &Symbols, items: Vec<usize>, nested: bool, current: &[usize], goto: &mut Option<usize>) {
    let _ = egui::Popup::menu(resp).show(|ui| {
        crate::theme::menu_look(ui);
        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            for k in items.into_iter().take(500) {
                let s = symbols.get(k);
                let indent = if nested { "    ".repeat(symbols.depth(k)) } else { String::new() };
                if crate::theme::menu_option(ui, format!("{indent}{}", s.name), current.contains(&k)).clicked() {
                    *goto = Some(s.line as usize);
                    ui.close();
                }
            }
        });
    });
}

/// The width of the minimap column.
const MINIMAP_W: f32 = 92.0;

/// The column between the line numbers and the text that holds the fold arrows.
const FOLD_COL: f32 = 18.0;

/// The overview ruler: the column of marks next to the scroll bar.
const RULER_W: f32 = 10.0;

/// Indent guides and the pinned scope lines, over the text of the rows `rows`.
#[allow(clippy::too_many_arguments)]
fn paint_structure(ui: &mut egui::Ui, file: &OpenFile, fr: &EditorFrame, mt: &Metrics, geo: &Geo, view: egui::Rect, rows: (usize, usize), caret_line: Option<usize>, opts: EditorOpts, p: &Palette) -> Pinned {
    if file.lang != Lang::Markdown && opts.indent_guides {
        paint_guides(ui, file, rows, geo, caret_line, p);
    }
    paint_changes(ui, file, rows, geo);
    let fold = paint_fold_arrows(ui, file, rows, geo, p);
    if !opts.sticky_scroll {
        return Pinned { fold, ..Pinned::default() };
    }
    Pinned { fold, ..paint_sticky(ui, file, fr, mt, geo, view, p) }
}

/// The colour of a line that differs from git: green for added, blue for changed, red for removed lines.
fn change_color(kind: gitdiff::Change) -> Color32 {
    match kind {
        gitdiff::Change::Added => Color32::from_rgb(0x2e, 0xa0, 0x43),
        gitdiff::Change::Modified => Color32::from_rgb(0x1b, 0x81, 0xa8),
        gitdiff::Change::Deleted => Color32::from_rgb(0xc7, 0x4e, 0x39),
    }
}

/// The bars between the line numbers and the text, like VS Code's: a bar on every line that differs
/// from git (green added, blue changed) and a small triangle where lines were removed.
fn paint_changes(ui: &egui::Ui, file: &OpenFile, rows: (usize, usize), geo: &Geo) {
    let x = geo.origin.x + geo.gutter_w + 1.0;
    let y_of = |line: usize| geo.origin.y + file.folds.row(line) as f32 * editor_line();
    for m in &file.changes {
        let (a, b) = (m.start as usize, (m.start + m.len) as usize);
        let color = change_color(m.kind);
        if m.kind == gitdiff::Change::Deleted {
            if (rows.0..=rows.1).contains(&a) {
                let y = y_of(a);
                ui.painter().add(egui::Shape::convex_polygon(vec![egui::pos2(x, y - 3.5), egui::pos2(x + 5.0, y), egui::pos2(x, y + 3.5)], color, egui::Stroke::NONE));
            }
            continue;
        }
        for line in a.max(rows.0)..b.min(rows.1) {
            if !file.folds.hidden(line) {
                let top = y_of(line);
                ui.painter().rect_filled(egui::Rect::from_min_size(egui::pos2(x, top), egui::vec2(3.0, editor_line())), 0.0, color);
            }
        }
    }
}

/// The arrows in the column before the text: down on the line that opens a block (while the pointer
/// is over the line numbers), right on one that is folded. Returns the line whose arrow was clicked.
fn paint_fold_arrows(ui: &mut egui::Ui, file: &OpenFile, rows: (usize, usize), geo: &Geo, p: &Palette) -> Option<usize> {
    let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|pos| ui.clip_rect().contains(*pos));
    let near = pointer.is_some_and(|pos| pos.x >= geo.origin.x && pos.x < geo.text_x);
    let mut clicked = None;
    for line in rows.0..rows.1.min(file.line_bytes.len()) {
        if file.folds.hidden(line) {
            continue;
        }
        let folded = file.folds.at_open(line).is_some();
        if !folded && file.scopes.fold_at(line).is_none() {
            continue;
        }
        let rect = egui::Rect::from_min_size(egui::pos2(geo.origin.x + geo.gutter_w, geo.origin.y + file.folds.row(line) as f32 * editor_line()), egui::vec2(FOLD_COL, editor_line()));
        let resp = ui.interact(rect, ui.make_persistent_id(("fold_arrow", line)), egui::Sense::click());
        if resp.clicked() {
            clicked = Some(line);
        }
        if !(folded || near) {
            continue;
        }
        let c = rect.center();
        let stroke = egui::Stroke::new(1.4, if resp.hovered() { p.text } else { p.weak });
        let points = if folded { [c + egui::vec2(-1.5, -4.0), c + egui::vec2(2.5, 0.0), c + egui::vec2(-1.5, 4.0)] } else { [c + egui::vec2(-4.0, -2.0), c + egui::vec2(0.0, 2.5), c + egui::vec2(4.0, -2.0)] };
        ui.painter().add(egui::Shape::line(points.to_vec(), stroke));
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }
    clicked
}

/// A small box with dots after the text of a folded line; a click on it opens the fold.
fn paint_fold_markers(ui: &mut egui::Ui, out: &egui::text_edit::TextEditOutput, file: &OpenFile, rows: (usize, usize), p: &Palette) -> Option<usize> {
    let mut clicked = None;
    for line in rows.0..rows.1.min(out.galley.rows.len()) {
        if file.folds.hidden(line) || file.folds.at_open(line).is_none() {
            continue;
        }
        let row = &out.galley.rows[line];
        let at = out.galley_pos + egui::vec2(row.rect().right() + 6.0, row.pos.y + (editor_line() - 14.0) / 2.0);
        let rect = egui::Rect::from_min_size(at, egui::vec2(26.0, 14.0));
        let resp = ui.interact(rect, ui.make_persistent_id(("fold_marker", line)), egui::Sense::click());
        let fill = p.weak.gamma_multiply(if resp.hovered() { 0.4 } else { 0.22 });
        ui.painter().rect_filled(rect, 3.0, fill);
        for k in 0..3 {
            ui.painter().circle_filled(rect.center() + egui::vec2((k as f32 - 1.0) * 5.0, 0.0), 1.2, p.text);
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            clicked = Some(line);
        }
    }
    clicked
}

/// Lights the line the caret is on: a faint fill under the text (in the slot kept for it), and its
/// number in the brighter colour. `at` is the row and the line.
#[allow(clippy::too_many_arguments)]
fn paint_current_line(ui: &egui::Ui, slot: egui::layers::ShapeIdx, geo: &Geo, view: egui::Rect, at: (usize, usize), fr: &EditorFrame, mt: &Metrics, p: &Palette) {
    let y = geo.origin.y + at.0 as f32 * editor_line();
    let row = egui::Rect::from_min_max(egui::pos2(geo.text_x, y), egui::pos2(geo.origin.x + view.right(), y + editor_line()));
    let edge = egui::Stroke::new(1.0, p.text.gamma_multiply(0.1));
    ui.painter().set(slot, egui::Shape::Vec(vec![
        egui::Shape::rect_filled(row, 0.0, p.text.gamma_multiply(0.045)),
        egui::Shape::line_segment([row.left_top(), row.right_top()], edge),
        egui::Shape::line_segment([row.left_bottom(), row.right_bottom()], edge),
    ]));
    // the number: over the old one, which is covered first
    let mut job = LayoutJob::default();
    job.append(&(at.1 + 1).to_string(), 0.0, TextFormat { font_id: fr.font.clone(), color: p.text, line_height: Some(editor_line()), ..Default::default() });
    let number = ui.fonts_mut(|f| f.layout_job(job));
    let cell = egui::Rect::from_min_size(egui::pos2(geo.origin.x, y), egui::vec2(geo.gutter_w, editor_line()));
    ui.painter().rect_filled(cell, 0.0, p.bg);
    ui.painter().galley(egui::pos2(geo.origin.x + geo.gutter_w - number.size().x, y), number, mt.gutter);
}

/// The vertical lines at each indent level of the rows; the one of the caret's block is brighter.
fn paint_guides(ui: &egui::Ui, file: &OpenFile, rows: (usize, usize), geo: &Geo, caret_line: Option<usize>, p: &Palette) {
    let ind = &file.indents;
    let end = rows.1.min(ind.len());
    if rows.0 >= end {
        return;
    }
    let unit = ind.unit.max(1) as usize;
    let active = caret_line.and_then(|c| ind.active(c));
    let ppp = ui.ctx().pixels_per_point();
    let snap = |v: f32| (v * ppp).round() / ppp + 0.5 / ppp;
    let (dim, lit) = (egui::Stroke::new(1.0, p.text.gamma_multiply(0.2)), egui::Stroke::new(1.0, p.text.gamma_multiply(0.5)));
    let y = |l: usize| geo.origin.y + file.folds.row(l) as f32 * editor_line();
    let deepest = (rows.0..end).map(|l| ind.col(l) as usize).max().unwrap_or(0);
    for col in (0..deepest).step_by(unit) {
        let x = snap(geo.text_x + col as f32 * geo.char_w);
        // one segment per stretch of lines that have the guide and agree on being the bright one
        let mut run: Option<(usize, bool)> = None;
        for l in rows.0..=end {
            if l < end && file.folds.hidden(l) {
                continue; // a folded line has no row: the guide runs on over the fold
            }
            let state = (l < end && ind.col(l) as usize > col).then(|| active.is_some_and(|(c, from, to)| c as usize == col && (from..=to).contains(&l)));
            if let Some((start, bright)) = run.filter(|&(_, a)| state != Some(a)) {
                ui.painter().line_segment([egui::pos2(x, y(start)), egui::pos2(x, y(l))], if bright { lit } else { dim });
                run = None;
            }
            if run.is_none() {
                run = state.map(|a| (l, a));
            }
        }
    }
}

/// The lines of the scopes that hold the first line in view, pinned over the top of the text
/// like VS Code's sticky scroll. A click on one goes to it.
fn paint_sticky(ui: &mut egui::Ui, file: &OpenFile, fr: &EditorFrame, mt: &Metrics, geo: &Geo, view: egui::Rect, p: &Palette) -> Pinned {
    let mut pinned = Pinned::default();
    let top_row = (view.top() / editor_line()).floor() as usize;
    let rows: Vec<Scope> = file.scopes.sticky_by(top_row, MAX_STICKY, |r| file.folds.line(r)).into_iter().take_while(|s| (s.header as usize) < file.line_bytes.len()).collect();
    if rows.is_empty() {
        return pinned;
    }
    let ends: Vec<usize> = rows.iter().map(|s| file.folds.row(s.end as usize)).collect();
    let tops = sticky_tops(&ends, view.top(), editor_line());
    let (x0, y0) = (geo.origin.x + view.left(), geo.origin.y + view.top());
    let zone = egui::Rect::from_min_size(egui::pos2(x0, y0), egui::vec2(view.width(), rows.len() as f32 * editor_line())).intersect(ui.clip_rect());
    let painter = ui.painter().with_clip_rect(zone);
    let mut bottom = y0;
    for (i, (s, top)) in rows.iter().zip(&tops).enumerate() {
        let rect = egui::Rect::from_min_size(egui::pos2(x0, y0 + top), egui::vec2(view.width(), editor_line()));
        let hit = rect.intersect(zone);
        if hit.height() < 1.0 {
            continue;
        }
        bottom = bottom.max(rect.bottom());
        // the row covers the text under it, and takes the clicks that would have gone there
        let resp = ui.interact(hit, ui.make_persistent_id(("sticky_row", i)), egui::Sense::click_and_drag());
        painter.rect_filled(rect, 0.0, p.bg);
        if resp.hovered() {
            painter.rect_filled(rect, 0.0, p.weak.gamma_multiply(0.15));
            resp.clone().on_hover_cursor(egui::CursorIcon::PointingHand);
        }
        let line = s.header as usize;
        let lo = file.line_bytes[line];
        let mut hi = file.line_bytes.get(line + 1).map_or(file.text.len(), |n| n - 1).min(lo + 1000);
        while !file.text.is_char_boundary(hi) {
            hi -= 1;
        }
        let text = file.text[lo..hi].trim_end_matches('\r');
        let from = file.tokens.partition_point(|r| r.1 <= lo);
        let runs: Vec<_> = file.tokens[from..].iter().take_while(|r| r.0 < hi).map(|&(a, b, k)| (a.max(lo) - lo, b.min(hi) - lo, k)).collect();
        let galley = ui.fonts_mut(|f| f.layout_job(layout_job(text, &runs, &fr.font, p.text, fr.dark)));
        painter.galley(egui::pos2(geo.text_x, rect.top()), galley, p.text);
        let mut number = LayoutJob::default();
        number.append(&(line + 1).to_string(), 0.0, TextFormat { font_id: fr.font.clone(), color: mt.gutter, line_height: Some(editor_line()), ..Default::default() });
        let number = ui.fonts_mut(|f| f.layout_job(number));
        painter.galley(egui::pos2(geo.origin.x + geo.gutter_w - number.size().x, rect.top()), number, mt.gutter);
        if resp.clicked() {
            pinned.click = Some((file.text[..lo].chars().count(), (file.folds.row(line) as f32 - i as f32).max(0.0) * editor_line()));
        }
    }
    if bottom > y0 {
        // a line under the pinned rows, and a short shadow
        let edge = |dy: f32, h: f32, c: Color32| ui.painter().rect_filled(egui::Rect::from_min_size(egui::pos2(x0, bottom + dy), egui::vec2(view.width(), h)), 0.0, c);
        edge(0.0, 1.0, p.weak.gamma_multiply(0.3));
        let shade = if fr.dark { 70 } else { 28 };
        for k in 0..3 {
            edge(1.0 + k as f32, 1.0, Color32::from_black_alpha(shade >> k));
        }
        pinned.bottom = Some(bottom);
    }
    pinned
}

/// The line numbers of the rows `first..end` (0-based), in a column of their own at the left,
/// starting `top` down so they line up with the text.
fn paint_gutter(ui: &mut egui::Ui, rows: (usize, usize), top: f32, width: f32, font: &egui::FontId, color: Color32, folds: &Folds) {
    let (first, end) = rows;
    let numbers: String = (first + 1..=end).filter(|n| !folds.hidden(n - 1)).map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
    ui.allocate_ui_with_layout(egui::vec2(width, 0.0), egui::Layout::top_down(egui::Align::Max), |ui| {
        ui.set_width(width);
        ui.add_space(top);
        ui.add(egui::Label::new(RichText::new(numbers).font(font.clone()).line_height(Some(editor_line())).color(color)).selectable(false));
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

/// The character offsets where line `line` (from 0) starts and ends (before its `\n`).
pub(super) fn line_span(text: &str, line: usize) -> (usize, usize) {
    let mut start = 0;
    for (n, l) in text.split('\n').enumerate() {
        let len = l.chars().count();
        if n == line {
            return (start, start + len);
        }
        start += len + 1;
    }
    (start.saturating_sub(1), start.saturating_sub(1))
}

/// The line (from 0) the character offset `at` is on.
fn line_of_char(text: &str, at: usize) -> usize {
    text.chars().take(at).filter(|c| *c == '\n').count()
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
