//! The search panel of the code sidebar, laid out like VS Code's: a query with its switches inside
//! the field, a replace row, optional file filters, and the hits grouped by file. The matching
//! itself is in `search`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

use super::search::{self, Hit, Matcher, Only, Query, Results, With};
use super::*;
use crate::theme::Tip;

const ROW: f32 = 24.0;
const FILE_CHEVRON_X: f32 = 12.0;
/// How long after the last keystroke a search starts.
const DEBOUNCE: f64 = 0.35;

#[derive(Default)]
pub(super) struct SearchPanel {
    /// The panel is shown in the sidebar instead of the file tree.
    pub(super) open: bool,
    pub(super) focus: bool,
    pub(super) q: Query,
    pub(super) replace: String,
    pub(super) keep_case: bool,
    pub(super) show_replace: bool,
    /// The fields for the files to search and to leave out are shown.
    pub(super) details: bool,
    pub(super) results: Results,
    /// The query the results are for.
    pub(super) ran: Option<Query>,
    pub(super) running: Option<(mpsc::Receiver<Results>, Arc<AtomicBool>)>,
    /// When the next search starts (egui time), after typing.
    pub(super) due: Option<f64>,
    pub(super) collapsed: HashSet<PathBuf>,
    /// The hit last opened: file, line, column.
    selected: Option<(PathBuf, u32, u32)>,
    pub(super) notice: String,
    pub(super) confirm_all: bool,
    /// "Replace all" was confirmed: done once the list is drawn.
    pub(super) go_all: bool,
    /// The last replacement: each file with its text before and after, for "Undo replace".
    pub(super) last_replace: Option<Vec<(PathBuf, String, String)>>,
}

/// What a click in the list asked for.
enum Act {
    Open(PathBuf, Hit),
    ReplaceAll,
    ReplaceFile(PathBuf),
    ReplaceHit(PathBuf, u32, u32),
    Dismiss(usize, Option<usize>),
    Toggle(PathBuf),
}

enum Row {
    File(usize),
    Hit(usize, usize),
}

impl SearchPanel {
    #[cfg(test)]
    pub(super) fn fresh_for_test(&self) -> bool {
        self.fresh()
    }

    fn fresh(&self) -> bool {
        self.ran.as_ref() == Some(&self.q) && self.running.is_none() && self.due.is_none()
    }
}

/// A small switch in a field (`Aa`, `ab`, `.*`): lit when on. Returns true when clicked.
fn switch(ui: &mut egui::Ui, label: &str, on: &mut bool, tip: &str, p: &Palette) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(24.0, 22.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).tip(tip);
    if *on {
        ui.painter().rect(rect, 5.0, p.accent.gamma_multiply(0.3), egui::Stroke::new(1.0, p.accent), egui::StrokeKind::Inside);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 5.0, p.bubble);
    }
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(12.5), if *on { p.text } else { p.weak });
    let clicked = resp.clicked();
    if clicked {
        *on = !*on;
    }
    clicked
}

#[allow(clippy::too_many_arguments)]
/// A text field in a frame with room for switches at its right end. `tools` draws the switches and
/// returns whether one was clicked. Returns the field's response and that.
fn field(ui: &mut egui::Ui, text: &mut String, hint: &str, id: egui::Id, tools: f32, _p: &Palette, width: f32, multi: bool, tools_fn: impl FnOnce(&mut egui::Ui) -> bool) -> (egui::Response, bool) {
    let mut clicked = false;
    // the look of every text field of the app: its fill, rounding and the stroke it has at rest,
    // under the pointer and with the keyboard
    let v = ui.visuals().clone();
    let radius = v.widgets.inactive.corner_radius;
    let inner = egui::Frame::new().fill(v.extreme_bg_color).corner_radius(radius).inner_margin(Margin { left: 12, right: 6, top: 0, bottom: 0 }).show(ui, |ui| {
        ui.set_width(width - 18.0);
        ui.set_min_height(FIELD_H);
        ui.horizontal(|ui| {
            ui.set_min_height(FIELD_H);
            ui.spacing_mut().item_spacing.x = 4.0;
            let w = (width - 18.0 - tools - 10.0).max(30.0);
            let edit = if multi { egui::TextEdit::multiline(text).desired_rows(1) } else { egui::TextEdit::singleline(text) };
            // the text sits in the middle of the row, whatever its size
            let r = ui.add(edit.id(id).hint_text(egui::RichText::new(hint).size(FIELD_FONT)).font(egui::FontId::proportional(FIELD_FONT)).frame(egui::Frame::NONE).margin(Margin::symmetric(0, 0)).align(egui::Align2::LEFT_CENTER).desired_width(w));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| clicked = tools_fn(ui));
            r
        })
        .inner
    });
    let (focused, hovered) = (ui.memory(|m| m.has_focus(id)), inner.response.hovered());
    let stroke = if focused { v.selection.stroke } else if hovered { v.widgets.hovered.bg_stroke } else { crate::theme::input_stroke(ui) };
    if stroke.width > 0.0 {
        ui.painter().rect_stroke(inner.response.rect, radius, stroke, egui::StrokeKind::Inside);
    }
    (inner.inner, clicked)
}

/// The height of a field's row and the size of its text: small, and centred in the row.
const FIELD_H: f32 = 32.0;
const FIELD_FONT: f32 = 13.0;

impl CodeView {
    /// Cmd+Shift+F: the search panel opens with the selection (or what is typed) ready to search.
    pub fn search_key(&mut self, ui: &mut egui::Ui) -> bool {
        let hit = ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::F));
        if hit {
            self.search.open = true;
            self.search.focus = true;
            if let Some(f) = self.tabs.get(self.active).filter(|_| self.file_front) {
                let (lo, hi) = self.last_sel;
                if hi > lo && hi - lo < 200 {
                    let sel: String = f.text.chars().skip(lo).take(hi - lo).collect();
                    if !sel.contains('\n') {
                        self.search.q.text = sel;
                        self.search.due = Some(0.0);
                    }
                }
            }
        }
        hit
    }

    /// Whether the sidebar shows the search instead of the files.
    pub fn search_open(&self) -> bool {
        self.search.open
    }

    pub fn set_search_open(&mut self, on: bool) {
        self.search.open = on;
        self.search.focus = on;
    }

    /// The header's "run again".
    pub fn search_rerun(&mut self, ctx: &egui::Context) {
        self.run_search(ctx);
    }

    /// The header's "clear results".
    pub fn search_clear(&mut self) {
        let s = &mut self.search;
        if let Some((_, cancel)) = s.running.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        *s = SearchPanel { open: true, focus: true, show_replace: s.show_replace, details: s.details, keep_case: s.keep_case, ..Default::default() };
    }

    /// The header's "collapse all" (or "expand all" when everything is already collapsed).
    pub fn search_fold_all(&mut self) {
        let s = &mut self.search;
        if s.results.files.iter().all(|f| s.collapsed.contains(&f.path)) {
            s.collapsed.clear();
        } else {
            s.collapsed = s.results.files.iter().map(|f| f.path.clone()).collect();
        }
    }

    /// The search panel, in the space of the file tree.
    pub fn search_panel(&mut self, ui: &mut egui::Ui, roots: &[PathBuf], p: &Palette) {
        self.roots = roots.to_vec();
        let ctx = ui.ctx().clone();
        let now = ui.input(|i| i.time);
        self.poll_search(&ctx);
        let mut changed = false;
        let mut run_now = false;
        let s = &mut self.search;
        let width = ui.available_width();
        let box_w = width - 28.0;
        ui.add_space(2.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(2.0, 6.0);
            // the arrow at the left opens and closes the replace row
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(20.0, FIELD_H), egui::Sense::click());
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).tip(tr("Toggle replace"));
            if resp.hovered() {
                ui.painter().rect_filled(rect, 5.0, p.bubble);
            }
            icons::paint(ui.painter(), if s.show_replace { Icon::ChevronDown } else { Icon::ChevronRight }, egui::Rect::from_center_size(rect.center(), egui::vec2(12.0, 12.0)), p.weak);
            if resp.clicked() {
                s.show_replace = !s.show_replace;
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                let id = ui.make_persistent_id("project_search");
                let (q, regex, word, case) = (&mut s.q.text, &mut s.q.regex, &mut s.q.word, &mut s.q.case);
                // Enter searches and Shift+Enter breaks the line
                let enter = ui.memory(|m| m.has_focus(id)) && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
                run_now |= enter;
                let (r, toggled) = field(ui, q, tr("Search"), id, 80.0, p, box_w, true, |ui| {
                    let mut t = false;
                    // right to left: the last one drawn is the leftmost
                    t |= switch(ui, ".*", regex, tr("Use regular expression"), p);
                    t |= switch(ui, "ab", word, tr("Whole word"), p);
                    t |= switch(ui, "Aa", case, tr("Match case"), p);
                    t
                });
                if s.focus {
                    r.request_focus();
                    s.focus = false;
                }
                changed |= r.changed();
                run_now |= toggled;
                if s.show_replace {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        let (r, _) = field(ui, &mut s.replace, tr("Replace"), ui.make_persistent_id("project_replace"), 28.0, p, box_w - 32.0, false, |ui| switch(ui, "AB", &mut s.keep_case, tr("Preserve case"), p));
                        if r.changed() {
                            s.confirm_all = false;
                        }
                        let ready = s.fresh() && s.results.total > 0;
                        // the button opens the page that shows what would change
                        ui.add_enabled_ui(ready, |ui| {
                            if icons::button(ui, Icon::Edit, tr("Replace all"), s.confirm_all, p).clicked() {
                                s.confirm_all = true;
                            }
                        });
                    });
                }
            });
        });
        // the "…" that shows the file filters
        ui.horizontal(|ui| {
            ui.add_space(width - 40.0);
            let mut d = s.details;
            if switch(ui, "…", &mut d, tr("Toggle search details"), p) {
                s.details = d;
            }
        });
        if s.details {
            for (label, text, id) in [(tr("files to include"), 0, "inc"), (tr("files to exclude"), 1, "exc")] {
                ui.horizontal(|ui| {
                    ui.add_space(22.0);
                    ui.label(RichText::new(label).small().color(p.weak));
                });
                ui.horizontal(|ui| {
                    ui.add_space(22.0);
                    let hint = if text == 0 { tr("e.g. *.rs, src/") } else { tr("e.g. *.min.js, test/") };
                    let val = if text == 0 { &mut s.q.files } else { &mut s.q.exclude };
                    let (r, _) = field(ui, val, hint, ui.make_persistent_id(id), 0.0, p, box_w, false, |_| false);
                    changed |= r.changed();
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        run_now = true;
                    }
                });
            }
        }
        if changed {
            s.due = Some(now + DEBOUNCE);
            s.confirm_all = false;
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(DEBOUNCE));
        }
        if run_now || s.due.is_some_and(|d| now >= d) {
            s.due = None;
            self.run_search(&ctx);
        }
        let s = &mut self.search;
        // a status line
        let (status, bad) = if let Some(e) = s.results.error.as_ref().filter(|_| s.running.is_none()) {
            (e.clone(), true)
        } else if s.running.is_some() {
            (tr("Searching…").to_string(), false)
        } else if s.q.text.is_empty() || s.ran.is_none() {
            (String::new(), false)
        } else if s.results.total == 0 {
            (tr("No results").to_string(), false)
        } else {
            let mut t = trf("{} results in {} files", &[&s.results.total.to_string(), &s.results.files.len().to_string()]);
            if s.results.truncated {
                t.push_str(&format!(" · {}", tr("more not shown")));
            }
            (t, false)
        };
        let line = if s.notice.is_empty() { status } else { s.notice.clone() };
        let (can_open, can_undo) = (s.results.total > 0 && s.running.is_none(), s.last_replace.is_some());
        let (mut open_results, mut undo) = (false, false);
        if !line.is_empty() || can_undo {
            ui.add_space(2.0);
            ui.horizontal_wrapped(|ui| {
                ui.add_space(6.0);
                ui.label(RichText::new(line).small().color(if bad { p.bad } else { p.weak }));
                if can_open && ui.link(RichText::new(tr("Open in editor")).small()).clicked() {
                    open_results = true;
                }
                if can_undo && ui.link(RichText::new(tr("Undo replace")).small()).clicked() {
                    undo = true;
                }
            });
        }
        ui.add_space(4.0);

        // the rows: a file, then its hits unless it is folded away
        let mut rows = Vec::new();
        for (i, f) in s.results.files.iter().enumerate() {
            rows.push(Row::File(i));
            if !s.collapsed.contains(&f.path) {
                rows.extend((0..f.hits.len()).map(|h| Row::Hit(i, h)));
            }
        }
        let replacing = s.show_replace && s.fresh();
        // the replacement shown next to each match: as typed, or in the case of the match
        let rep = replacing.then(|| (s.replace.clone(), s.keep_case, s.q.regex));
        let mut act = None;
        let results = &s.results;
        let (roots, collapsed, selected) = (&self.roots, &s.collapsed, &s.selected);
        ui.scope(|ui| {
            // show_rows uses this spacing to calculate which rows are visible.
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, ROW, rows.len(), |ui, range| {
                for row in &rows[range] {
                    match *row {
                        Row::File(i) => file_row(ui, &results.files[i], roots, replacing, collapsed, p, &mut act, i),
                        Row::Hit(i, h) => {
                            let f = &results.files[i];
                            let hit = &f.hits[h];
                            let sel = selected.as_ref().is_some_and(|(path, l, c)| *path == f.path && *l == hit.line && *c == hit.start);
                            hit_row(ui, f, hit, (i, h), rep.as_ref(), sel, p, &mut act);
                        }
                    }
                }
            });
        });
        self.confirm_page(&ctx, p);
        if open_results {
            self.open_results_in_editor();
        }
        if undo {
            self.undo_replace(&ctx);
        }
        let s = &mut self.search;
        let all = std::mem::take(&mut s.go_all);
        let act = act.or(all.then_some(Act::ReplaceAll));
        if let Some(act) = act {
            self.search_act(act, &ctx);
        }
    }

    /// The page that asks before "Replace all": every file with how many matches it has and, for the
    /// first few, the line as it is and as it will be; files that will be skipped are named.
    fn confirm_page(&mut self, ctx: &egui::Context, p: &Palette) {
        if !self.search.confirm_all {
            return;
        }
        let s = &self.search;
        let (files, total) = (s.results.files.len(), s.results.total);
        let unsaved: Vec<&PathBuf> = s.results.files.iter().map(|f| &f.path).filter(|path| self.tabs.iter().any(|t| &t.path == *path && t.dirty())).collect();
        let (mut go, mut cancel) = (false, false);
        egui::Window::new(tr("Replace all")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).default_width(460.0).show(ctx, |ui| {
            ui.label(trf("Replace {} matches in {} files?", &[&total.to_string(), &files.to_string()]));
            if !unsaved.is_empty() {
                ui.label(RichText::new(trf("{} files with unsaved changes will be skipped", &[&unsaved.len().to_string()])).small().color(p.weak));
            }
            ui.add_space(6.0);
            egui::ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
                for f in &s.results.files {
                    let rel = self.roots.iter().find_map(|r| f.path.strip_prefix(r).ok()).unwrap_or(&f.path);
                    let skipped = unsaved.contains(&&f.path);
                    ui.label(RichText::new(format!("{}  ({})", rel.display(), f.hits.len())).strong().color(if skipped { p.weak } else { p.text }));
                    for h in f.hits.iter().take(3) {
                        let chars: Vec<char> = h.preview.chars().collect();
                        let (a, b) = (h.shown.0 as usize, (h.shown.1 as usize).min(chars.len()));
                        let (pre, hit, post): (String, String, String) = (chars[..a.min(b)].iter().collect(), chars[a.min(b)..b].iter().collect(), chars[b..].iter().collect());
                        let with = if s.keep_case && !s.q.regex { search::follow_case(&hit, &s.replace) } else { s.replace.clone() };
                        ui.label(RichText::new(format!("− {pre}{hit}{post}")).monospace().small().color(p.bad));
                        ui.label(RichText::new(format!("+ {pre}{with}{post}")).monospace().small().color(egui::Color32::from_rgb(0x4f, 0xa0, 0x5f)));
                    }
                    if f.hits.len() > 3 {
                        ui.label(RichText::new(trf("… and {} more", &[&(f.hits.len() - 3).to_string()])).small().color(p.weak));
                    }
                    ui.add_space(6.0);
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button(tr("Replace")).clicked() {
                    go = true;
                }
                if ui.button(tr("Cancel")).clicked() {
                    cancel = true;
                }
            });
        });
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            cancel = true;
        }
        if go || cancel {
            self.search.confirm_all = false;
        }
        if go {
            self.search.go_all = true;
        }
    }

    pub(super) fn run_search(&mut self, ctx: &egui::Context) {
        let s = &mut self.search;
        if let Some((_, cancel)) = s.running.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        s.notice.clear();
        s.selected = None;
        if s.q.text.is_empty() || self.roots.is_empty() {
            s.results = Results::default();
            s.ran = None;
            return;
        }
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (roots, q, flag, repaint) = (self.roots.clone(), s.q.clone(), cancel.clone(), ctx.clone());
        let started = std::thread::Builder::new().name("project-search".into()).spawn(move || {
            let r = search::search(&roots, &q, &flag);
            if !flag.load(Ordering::Relaxed) && tx.send(r).is_ok() {
                repaint.request_repaint();
            }
        });
        if started.is_ok() {
            s.running = Some((rx, cancel));
            s.ran = Some(s.q.clone());
        }
    }

    pub(super) fn poll_search(&mut self, ctx: &egui::Context) {
        let s = &mut self.search;
        let Some((rx, _)) = &s.running else { return };
        match rx.try_recv() {
            Ok(r) => {
                s.results = r;
                s.running = None;
            }
            Err(mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(80)),
            Err(mpsc::TryRecvError::Disconnected) => s.running = None,
        }
    }

    fn search_act(&mut self, act: Act, ctx: &egui::Context) {
        match act {
            Act::Open(path, hit) => {
                self.search.selected = Some((path.clone(), hit.line, hit.start));
                self.open_hit(&path, &hit);
            }
            Act::Toggle(path) => {
                if !self.search.collapsed.remove(&path) {
                    self.search.collapsed.insert(path);
                }
            }
            Act::Dismiss(f, h) => {
                let r = &mut self.search.results;
                match h {
                    Some(h) => {
                        r.files[f].hits.remove(h);
                        r.total -= 1;
                        if r.files[f].hits.is_empty() {
                            r.files.remove(f);
                        }
                    }
                    None => {
                        r.total -= r.files[f].hits.len();
                        r.files.remove(f);
                    }
                }
            }
            Act::ReplaceAll => {
                let targets = self.search.results.files.iter().map(|f| (f.path.clone(), Only::All)).collect();
                self.replace_in(targets, ctx);
            }
            Act::ReplaceFile(path) => self.replace_in(vec![(path, Only::All)], ctx),
            Act::ReplaceHit(path, line, start) => self.replace_in(vec![(path, Only::At(line, start))], ctx),
        }
    }

    /// Replaces in the files; a file open with unsaved changes is skipped, one open without is
    /// read again. Searches again afterwards.
    pub(super) fn replace_in(&mut self, targets: Vec<(PathBuf, Only)>, ctx: &egui::Context) {
        let (q, text, keep_case) = (self.search.q.clone(), self.search.replace.clone(), self.search.keep_case);
        let with = With { text: &text, keep_case };
        let (mut count, mut files, mut skipped, mut failed) = (0, 0, 0, None);
        let mut undo = Vec::new();
        for (path, only) in targets {
            if self.tabs.iter().any(|t| t.path == path && t.dirty()) {
                skipped += 1;
                continue;
            }
            let before = std::fs::read_to_string(&path).ok();
            match search::replace_file(&path, &q, with, only) {
                Ok(0) => {}
                Ok(n) => {
                    count += n;
                    files += 1;
                    if let (Some(before), Ok(after)) = (before, std::fs::read_to_string(&path)) {
                        undo.push((path.clone(), before, after));
                    }
                    if let Some(t) = self.tabs.iter_mut().find(|t| t.path == path) {
                        let caret = t.caret_at;
                        if let Ok(mut fresh) = OpenFile::load(&path) {
                            fresh.caret_at = caret;
                            fresh.restore_caret = Some(caret);
                            *t = fresh;
                        }
                    }
                }
                Err(e) => failed = Some(e),
            }
        }
        self.search.last_replace = (!undo.is_empty()).then_some(undo);
        self.run_search(ctx);
        let mut note = trf("Replaced {} in {} files", &[&count.to_string(), &files.to_string()]);
        if skipped > 0 {
            note.push_str(&format!(" · {}", trf("{} skipped: unsaved changes", &[&skipped.to_string()])));
        }
        if let Some(e) = failed {
            note = e;
        }
        self.search.notice = note;
        self.search.confirm_all = false;
    }

    /// Puts the hits in a text file (as VS Code's search editor does) and opens it in a tab.
    pub(super) fn open_results_in_editor(&mut self) {
        let s = &self.search;
        let q = s.ran.as_ref().unwrap_or(&s.q);
        let mut flags = Vec::new();
        for (on, name) in [(q.regex, "RegExp"), (q.case, "CaseSensitive"), (q.word, "WordMatch")] {
            if on {
                flags.push(name);
            }
        }
        let mut text = format!("# Query: {}\n# Flags: {}\n# Including: {}\n# Excluding: {}\n\n", q.text.replace('\n', "\\n"), flags.join(" "), q.files, q.exclude);
        text.push_str(&trf("{} results in {} files", &[&s.results.total.to_string(), &s.results.files.len().to_string()]));
        text.push('\n');
        for f in &s.results.files {
            let rel = self.roots.iter().find_map(|r| f.path.strip_prefix(r).ok()).unwrap_or(&f.path);
            text.push_str(&format!("\n{}:\n", rel.display()));
            for h in &f.hits {
                text.push_str(&format!("  {:>5}: {}\n", h.line + 1, h.preview));
            }
        }
        static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join("v9-search").join(format!("search-results-{n}.txt"));
        if std::fs::create_dir_all(path.parent().unwrap_or(&path)).is_ok() && std::fs::write(&path, text).is_ok() {
            self.open(&path);
        }
    }

    /// Puts back the files of the last replacement, those that are still as the replacement left them.
    pub(super) fn undo_replace(&mut self, ctx: &egui::Context) {
        let Some(saved) = self.search.last_replace.take() else { return };
        let (mut back, mut skipped) = (0, 0);
        for (path, before, after) in saved {
            let unchanged = std::fs::read_to_string(&path).is_ok_and(|now| now == after) && !self.tabs.iter().any(|t| t.path == path && t.dirty());
            if unchanged && std::fs::write(&path, before).is_ok() {
                back += 1;
                if let Some(t) = self.tabs.iter_mut().find(|t| t.path == path) {
                    let caret = t.caret_at;
                    if let Ok(mut fresh) = OpenFile::load(&path) {
                        fresh.caret_at = caret;
                        fresh.restore_caret = Some(caret);
                        *t = fresh;
                    }
                }
            } else {
                skipped += 1;
            }
        }
        self.run_search(ctx);
        let mut note = trf("Restored {} files", &[&back.to_string()]);
        if skipped > 0 {
            note.push_str(&format!(" · {}", trf("{} skipped: changed since", &[&skipped.to_string()])));
        }
        self.search.notice = note;
    }

    /// 打开文件，把光标放到指定行（从 1 起）的开头并让文本获得焦点，用于聊天里的「文件:行号」链接。
    pub fn open_at_line(&mut self, path: &Path, line: usize) {
        self.open(path);
        let Some(f) = self.tabs.iter().find(|t| t.path == path) else { return };
        let at = super::editor::line_span(&f.text, line.saturating_sub(1)).0;
        self.select = Some((at, at));
        self.jump = Some(at);
        self.focus_text = true;
    }

    /// 下一次绘制要选中的位置（测试用）。
    #[cfg(test)]
    pub fn cursor_target(&self) -> Option<(usize, usize)> {
        self.select
    }

    /// Opens the file with the match selected and the text focused.
    pub(super) fn open_hit(&mut self, path: &Path, hit: &Hit) {
        self.open(path);
        let Some(f) = self.tabs.iter().find(|t| t.path == path) else { return };
        let at = super::editor::line_span(&f.text, hit.line as usize).0;
        let a = at + hit.start as usize;
        let b = super::editor::line_span(&f.text, hit.end_line as usize).0 + hit.end as usize;
        // the file changed since the search: go to the line at least
        let found = f.text.chars().skip(a).take(b - a).collect::<String>();
        let ok = Matcher::new(&self.search.q).is_ok_and(|m| m.find(&found).first().is_some_and(|r| r.0 == 0 && r.1 == b - a));
        self.select = Some(if ok { (a, b) } else { (at, at) });
        self.jump = Some(if ok { a } else { at });
        self.focus_text = true;
    }
}

/// The "Replace" and "✕" at the right end of a hovered row; returns what was clicked.
fn row_buttons(ui: &mut egui::Ui, resp: &egui::Response, rect: egui::Rect, right: f32, replacing: bool, p: &Palette) -> (bool, bool) {
    let x = egui::Rect::from_center_size(egui::pos2(right - 9.0, rect.center().y), egui::vec2(18.0, 18.0));
    let dismiss = ui.interact(x, resp.id.with("x"), egui::Sense::click()).tip(tr("Dismiss")).on_hover_cursor(egui::CursorIcon::PointingHand);
    icons::paint(ui.painter(), Icon::Close, egui::Rect::from_center_size(x.center(), egui::vec2(10.0, 10.0)), p.weak);
    let mut replace = false;
    if replacing {
        let r = egui::Rect::from_center_size(egui::pos2(x.left() - 12.0, rect.center().y), egui::vec2(18.0, 18.0));
        let b = ui.interact(r, resp.id.with("r"), egui::Sense::click()).tip(tr("Replace")).on_hover_cursor(egui::CursorIcon::PointingHand);
        icons::paint(ui.painter(), Icon::Edit, egui::Rect::from_center_size(r.center(), egui::vec2(12.0, 12.0)), p.accent);
        replace = b.clicked();
    }
    (dismiss.clicked(), replace)
}

#[allow(clippy::too_many_arguments)]
fn file_row(ui: &mut egui::Ui, f: &search::FileHits, roots: &[PathBuf], replacing: bool, collapsed: &HashSet<PathBuf>, p: &Palette, act: &mut Option<Act>, index: usize) {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width().max(160.0), ROW), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().rect_filled(rect, 5.0, p.bubble.gamma_multiply(0.6));
    }
    let shut = collapsed.contains(&f.path);
    icons::paint(ui.painter(), if shut { Icon::ChevronRight } else { Icon::ChevronDown }, egui::Rect::from_center_size(egui::pos2(rect.left() + FILE_CHEVRON_X, rect.center().y), egui::vec2(12.0, 12.0)), p.weak);
    let name = f.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    paint_file_icon_sized(ui.painter(), &name, egui::pos2(rect.left() + 32.0, rect.center().y), p, 14.0);
    let galley = ui.painter().layout_no_wrap(name, egui::FontId::proportional(13.0), p.text);
    let w = galley.size().x;
    ui.painter().galley(egui::pos2(rect.left() + 46.0, rect.center().y - galley.size().y / 2.0), galley, p.text);
    // the count in a pill at the right end
    let count = ui.painter().layout_no_wrap(f.hits.len().to_string(), egui::FontId::proportional(11.0), p.bg);
    let pill = egui::Rect::from_center_size(egui::pos2(rect.right() - 8.0 - (count.size().x + 12.0) / 2.0, rect.center().y), egui::vec2((count.size().x + 12.0).max(18.0), 16.0));
    // the folder, cut to what is left of the row
    let dir = roots.iter().find_map(|r| f.path.strip_prefix(r).ok()).and_then(|r| r.parent()).map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    let room = pill.left() - 8.0 - if resp.hovered() { 44.0 } else { 0.0 } - (rect.left() + 54.0 + w);
    if !dir.is_empty() && room > 30.0 {
        let mut job = egui::text::LayoutJob::simple_singleline(dir, egui::FontId::proportional(11.0), p.weak);
        job.wrap = egui::text::TextWrapping { max_width: room, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
        let g = ui.painter().layout_job(job);
        ui.painter().galley(egui::pos2(rect.left() + 54.0 + w, rect.center().y - g.size().y / 2.0), g, p.weak);
    }
    ui.painter().rect_filled(pill, 8.0, p.accent);
    ui.painter().galley(pill.center() - count.size() / 2.0, count, p.bg);
    let mut hot = false;
    if resp.hovered() {
        let (dismiss, replace) = row_buttons(ui, &resp, rect, pill.left() - 6.0, replacing, p);
        if dismiss {
            *act = Some(Act::Dismiss(index, None));
        } else if replace {
            *act = Some(Act::ReplaceFile(f.path.clone()));
        }
        hot = dismiss || replace;
    }
    if resp.clicked() && !hot {
        *act = Some(Act::Toggle(f.path.clone()));
    }
}

/// A hit: its line number, the line with the match lit and, when replacing, the match struck through
/// with what replaces it after it.
#[allow(clippy::too_many_arguments)]
fn hit_row(ui: &mut egui::Ui, f: &search::FileHits, hit: &Hit, at: (usize, usize), rep: Option<&(String, bool, bool)>, selected: bool, p: &Palette, act: &mut Option<Act>) {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width().max(160.0), ROW), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if selected {
        ui.painter().rect(rect.shrink2(egui::vec2(1.0, 0.0)), 4.0, p.accent.gamma_multiply(0.14), egui::Stroke::new(1.0, p.accent.gamma_multiply(0.7)), egui::StrokeKind::Inside);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 5.0, p.bubble.gamma_multiply(0.6));
    }
    ui.painter().vline(rect.left() + FILE_CHEVRON_X, rect.y_range(), egui::Stroke::new(1.0, p.weak.gamma_multiply(0.35)));
    let font = egui::FontId::monospace(12.0);
    let chars: Vec<char> = hit.preview.chars().collect();
    let (a, b) = (hit.shown.0 as usize, (hit.shown.1 as usize).min(chars.len()));
    let part = |from: usize, to: usize| chars[from.min(to)..to].iter().collect::<String>();
    let mut job = egui::text::LayoutJob::default();
    let plain = egui::TextFormat { font_id: font.clone(), color: p.text, ..Default::default() };
    job.append(&part(0, a), 0.0, plain.clone());
    let matched = part(a, b);
    match rep {
        Some((with, keep, regex)) => {
            // the match is struck through in red, and what replaces it follows in green
            let red = egui::TextFormat { font_id: font.clone(), color: p.text, background: p.bad.gamma_multiply(0.3), strikethrough: egui::Stroke::new(1.0, p.bad), ..Default::default() };
            let green = egui::TextFormat { font_id: font, color: p.text, background: Color32::from_rgb(0x3f, 0x8f, 0x4f).gamma_multiply(0.45), ..Default::default() };
            job.append(&matched, 0.0, red);
            let shown = if *keep && !*regex { search::follow_case(&matched, with) } else { with.clone() };
            job.append(&shown, 0.0, green);
        }
        None => job.append(&matched, 0.0, egui::TextFormat { font_id: font, color: p.text, background: p.accent.gamma_multiply(0.35), ..Default::default() }),
    }
    job.append(&part(b, chars.len()), 0.0, plain.clone());
    if hit.end_line > hit.line {
        job.append(" ↵", 0.0, egui::TextFormat { color: p.weak, ..plain });
    }
    let room = (rect.width() - 64.0 - if resp.hovered() { 52.0 } else { 8.0 }).max(40.0);
    job.wrap = egui::text::TextWrapping { max_width: room, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    let g = ui.painter().layout_job(job);
    let num = ui.painter().layout_no_wrap((hit.line + 1).to_string(), egui::FontId::proportional(11.0), p.weak);
    ui.painter().galley(egui::pos2(rect.left() + 56.0 - num.size().x, rect.center().y - num.size().y / 2.0), num, p.weak);
    ui.painter().galley(egui::pos2(rect.left() + 64.0, rect.center().y - g.size().y / 2.0), g, p.text);
    let mut hot = false;
    if resp.hovered() {
        let (dismiss, replace) = row_buttons(ui, &resp, rect, rect.right() - 6.0, rep.is_some(), p);
        if dismiss {
            *act = Some(Act::Dismiss(at.0, Some(at.1)));
        } else if replace {
            *act = Some(Act::ReplaceHit(f.path.clone(), hit.line, hit.start));
        }
        hot = dismiss || replace;
    }
    if resp.clicked() && !hot {
        *act = Some(Act::Open(f.path.clone(), hit.clone()));
    }
}
