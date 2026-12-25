//! Tracking names in the editor, the way VS Code does: Cmd+click or F12 goes to where a name is
//! declared, resting the pointer on a name shows its declaration with the comment above it, several
//! declarations are listed to pick from, and Ctrl+- (Alt+Left) goes back to where you were.
//!
//! What a name points to is worked out in `follow`, from the declarations of `defs`. This is the
//! part that has a window: the project index that is built in the background, the pointer, the
//! card and the list, and the history of jumps.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use super::*;

/// How long the pointer rests on a name before the card shows, in seconds.
const HOVER_DELAY: f64 = 0.35;
/// How often the project is read again for changes, in seconds.
const REFRESH: f64 = 30.0;
/// The places "back" remembers.
const HISTORY: usize = 100;
const CARD_WIDTH: f32 = 640.0;

/// The project's declarations, and the background run that keeps them current.
#[derive(Default)]
pub(super) struct DefsState {
    pub(super) index: Arc<Index>,
    /// The folders the index was made for.
    pub(super) roots: Vec<PathBuf>,
    running: Option<(mpsc::Receiver<Index>, Arc<AtomicBool>)>,
    /// When the last run started (egui time).
    started: f64,
    /// Something changed on disk by our hand (a save): read again soon.
    pub(super) stale: bool,
}

/// A place in a file, for going back.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Place {
    pub path: PathBuf,
    /// A character offset.
    pub at: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Task {
    Go,
    Peek,
    Usages,
}

/// What a key or the right-click menu asked for at a place (a character offset, else the caret).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Want {
    pub task: Task,
    pub at: Option<usize>,
}

/// What the pointer or a key decided, for the view to do after the frame.
pub(super) enum Nav {
    Go(Arc<Def>),
    /// Several declarations to pick from, and where to show the list.
    List(Vec<Arc<Def>>, egui::Pos2),
    /// Every place the name is written.
    Usages(String),
    /// Nothing declares it.
    Missing(String),
    /// The language itself has it: there is no source to go to.
    Builtin(String),
}

/// The word under the pointer: its bytes and where it is on screen.
#[derive(Debug, Clone, PartialEq)]
struct WordHit {
    start: usize,
    end: usize,
    rect: egui::Rect,
}

struct Hover {
    path: PathBuf,
    start: usize,
    /// The length of the text it was found in: a change drops it.
    text_len: usize,
    since: f64,
    rect: egui::Rect,
    /// Not looked up yet (`None`), or what the lookup found.
    found: Option<Option<Found>>,
    /// When the project declares nothing of the name: what the language offers under it.
    tip: Option<Vec<&'static Builtin>>,
    /// Where the card was drawn last frame: the pointer may rest on it.
    card: Option<egui::Rect>,
}

/// The declarations to pick from, and the one the keys are on.
pub(super) struct Peek {
    defs: Vec<Arc<Def>>,
    sel: usize,
    at: egui::Pos2,
}

type Probe = ((egui::Pos2, egui::Vec2, usize, PathBuf), Option<WordHit>);

#[derive(Default)]
pub(super) struct Track {
    hover: Option<Hover>,
    probe: Option<Probe>,
    pub(super) peek: Option<Peek>,
    pub(super) back: Vec<Place>,
    pub(super) fwd: Vec<Place>,
    pub(super) want: Option<Want>,
    /// The word (its first byte) the pointer was on when the right-click menu opened.
    pub(super) menu_byte: Option<usize>,
}

#[cfg(test)]
impl Track {
    /// The first byte of the word the pointer rests on.
    pub(super) fn hovered_start(&self) -> Option<usize> {
        self.hover.as_ref().map(|h| h.start)
    }

    /// The names the card on show is for.
    pub(super) fn card_names(&self) -> Option<Vec<String>> {
        let h = self.hover.as_ref()?;
        h.card?;
        match h.found.clone().flatten() {
            Some(f) => Some(f.defs.iter().map(|d| d.full_name()).collect()),
            None => Some(h.tip.as_ref()?.iter().map(|b| b.display.to_string()).collect()),
        }
    }

    /// The card on show is for something the language has, not the project.
    pub(super) fn card_is_builtin(&self) -> bool {
        self.hover.as_ref().is_some_and(|h| h.card.is_some() && h.tip.is_some())
    }

    /// The declarations in the open list, and the one the keys are on.
    pub(super) fn peek_names(&self) -> Option<(Vec<String>, usize)> {
        self.peek.as_ref().map(|p| (p.defs.iter().map(|d| d.full_name()).collect(), p.sel))
    }
}

#[cfg(test)]
impl DefsState {
    /// The index is built and nothing is being read.
    pub(super) fn settled(&self) -> bool {
        self.running.is_none() && self.index.file_count() > 0
    }
}

fn modifier_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    }
}

/// `src/lib.rs:12`, relative to the project when it is in one.
fn place_text(def: &Def, roots: &[PathBuf]) -> String {
    let rel = roots.iter().find_map(|r| def.path.strip_prefix(r).ok()).unwrap_or(&def.path);
    format!("{}:{}", rel.display(), def.line + 1)
}

/// `$x` and `x`: where in the text a found word stands, as the (line, column) of its name.
fn name_place(text: &str, f: &Found) -> (usize, usize) {
    let before = &text[..f.start];
    let line = before.matches('\n').count();
    let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + usize::from(f.word.starts_with('$'));
    (line, col)
}

/// What a click on a found name does: goes to its declaration; on the declaration itself, lists where
/// it is used.
fn nav_for(f: &Found, file: &OpenFile, at: egui::Pos2) -> Nav {
    if let [d] = f.defs.as_slice() {
        let (line, col) = name_place(&file.text, f);
        if d.path == file.path && d.line as usize == line && d.col as usize == col {
            return Nav::Usages(f.word.clone());
        }
        return Nav::Go(d.clone());
    }
    Nav::List(f.defs.clone(), at)
}

impl CodeView {
    /// Starts reading the project's declarations in the background when the folders changed, a file
    /// was saved or a while has passed; takes the finished index.
    pub(super) fn refresh_defs(&mut self, ctx: &egui::Context, roots: &[PathBuf]) {
        let now = ctx.input(|i| i.time);
        let d = &mut self.defs;
        if let Some((rx, _)) = &d.running {
            match rx.try_recv() {
                Ok(index) => {
                    d.index = Arc::new(index);
                    d.running = None;
                }
                Err(mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(200)),
                Err(mpsc::TryRecvError::Disconnected) => d.running = None,
            }
        }
        let moved = d.roots != roots;
        if moved {
            // the old index is of another project
            if let Some((_, cancel)) = d.running.take() {
                cancel.store(true, Ordering::Relaxed);
            }
            d.index = Arc::new(Index::default());
        }
        if d.running.is_some() || roots.is_empty() || !(moved || d.stale || now - d.started >= REFRESH) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (prev, folders, flag, repaint) = (d.index.clone(), roots.to_vec(), cancel.clone(), ctx.clone());
        let started = std::thread::Builder::new().name("code-index".into()).spawn(move || {
            let index = Index::build(&prev, &folders, &flag);
            if !flag.load(Ordering::Relaxed) && tx.send(index).is_ok() {
                repaint.request_repaint();
            }
        });
        if started.is_ok() {
            d.running = Some((rx, cancel));
            d.roots = roots.to_vec();
            d.started = now;
            d.stale = false;
        }
    }

    /// F12 goes to the declaration, Alt+F12 lists it, Shift+F12 lists the uses; Ctrl+- (Alt+Left) goes
    /// back, with Shift (Alt+Right) forward; the mouse's back and forward buttons do too. While a list
    /// of declarations is open, the arrows move in it, Enter goes and Esc closes.
    pub(super) fn track_keys(&mut self, ui: &mut egui::Ui) {
        if self.tabs.is_empty() || !self.file_front {
            return;
        }
        if let Some(peek) = self.track.peek.as_mut() {
            let n = peek.defs.len();
            let (up, down, enter, esc) = ui.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::ArrowUp), i.consume_key(Modifiers::NONE, Key::ArrowDown), i.consume_key(Modifiers::NONE, Key::Enter), i.consume_key(Modifiers::NONE, Key::Escape)));
            if up {
                peek.sel = (peek.sel + n - 1) % n;
            }
            if down {
                peek.sel = (peek.sel + 1) % n;
            }
            if enter {
                let def = peek.defs[peek.sel].clone();
                self.track.peek = None;
                self.go_to(&def);
            } else if esc {
                self.track.peek = None;
            }
        }
        let task = ui.input_mut(|i| {
            if i.consume_key(Modifiers::ALT, Key::F12) {
                Some(Task::Peek)
            } else if i.consume_key(Modifiers::SHIFT, Key::F12) {
                Some(Task::Usages)
            } else if i.consume_key(Modifiers::NONE, Key::F12) {
                Some(Task::Go)
            } else {
                None
            }
        });
        if let Some(task) = task {
            self.track.want = Some(Want { task, at: None });
        }
        let (back, forward) = ui.input_mut(|i| {
            let mac = cfg!(target_os = "macos");
            let (b, f) = if mac { ((Modifiers::CTRL, Key::Minus), (Modifiers::CTRL | Modifiers::SHIFT, Key::Minus)) } else { ((Modifiers::ALT, Key::ArrowLeft), (Modifiers::ALT, Key::ArrowRight)) };
            // the one with Shift first: Ctrl+Shift+- also is a Ctrl+-
            let forward = i.consume_key(f.0, f.1) || i.pointer.button_pressed(egui::PointerButton::Extra2);
            let back = i.consume_key(b.0, b.1) || i.pointer.button_pressed(egui::PointerButton::Extra1);
            (back, forward)
        });
        if back {
            self.step_history(false);
        } else if forward {
            self.step_history(true);
        }
    }

    /// Does what the pointer or a key decided.
    pub(super) fn apply_nav(&mut self, nav: Nav, ctx: &egui::Context) {
        match nav {
            Nav::Go(def) => {
                self.track.peek = None;
                self.go_to(&def);
            }
            Nav::List(defs, at) => {
                self.track.hover = None;
                self.track.peek = Some(Peek { defs, sel: 0, at });
            }
            Nav::Usages(word) => self.find_usages(&word, ctx),
            Nav::Missing(word) => self.notice = Some(trf("No definition found for {}", &[&word])),
            Nav::Builtin(word) => self.notice = Some(trf("{} is built into the language: there is no source to go to", &[&word])),
        }
        ctx.request_repaint();
    }

    /// Opens the file of the declaration with the caret on its name, remembering where it came from.
    pub(super) fn go_to(&mut self, def: &Def) {
        let here = self.tabs.get(self.active).map(|f| Place { path: f.path.clone(), at: f.caret_at });
        self.track.hover = None;
        if !self.show_place(&def.path, None, Some((def.line as usize, def.col as usize))) {
            return;
        }
        if let Some(h) = here {
            push_place(&mut self.track.back, h);
            self.track.fwd.clear();
        }
    }

    /// Back to the place before the last jump, or on again after going back.
    pub(super) fn step_history(&mut self, forward: bool) {
        let here = self.tabs.get(self.active).map(|f| Place { path: f.path.clone(), at: f.caret_at });
        let list = if forward { &mut self.track.fwd } else { &mut self.track.back };
        let Some(place) = list.pop() else { return };
        if !self.show_place(&place.path, Some(place.at), None) {
            return;
        }
        if let Some(h) = here {
            push_place(if forward { &mut self.track.back } else { &mut self.track.fwd }, h);
        }
    }

    /// Brings a file to the front with the caret at a character offset or at a line and column.
    fn show_place(&mut self, path: &Path, at: Option<usize>, line_col: Option<(usize, usize)>) -> bool {
        self.open(path);
        let Some(f) = self.tabs.iter().find(|t| t.path == path) else { return false };
        let at = at.or_else(|| line_col.map(|(l, c)| super::editor::line_span(&f.text, l).0 + c)).unwrap_or(0).min(f.text.chars().count());
        self.select = Some((at, at));
        self.jump = Some(at);
        self.focus_text = true;
        true
    }

    /// Lists where `word` is written, in the search of the sidebar.
    pub(super) fn find_usages(&mut self, word: &str, ctx: &egui::Context) {
        let name = word.trim_start_matches('$');
        if name.is_empty() {
            return;
        }
        let s = &mut self.search;
        s.q.text = name.to_string();
        s.q.word = true;
        s.q.case = true;
        s.q.regex = false;
        s.open = true;
        s.focus = false;
        s.due = None;
        self.run_search(ctx);
    }
}

fn push_place(list: &mut Vec<Place>, place: Place) {
    if list.last() != Some(&place) {
        list.push(place);
        if list.len() > HISTORY {
            list.remove(0);
        }
    }
}

// ---------------------------------------------------------------- the pointer

impl Track {
    /// The word under the pointer, if it really is over the letters of one.
    fn word_under(&mut self, pos: egui::Pos2, out: &egui::text_edit::TextEditOutput, file: &OpenFile) -> Option<WordHit> {
        let offset = out.galley_pos.to_vec2();
        let key = (pos, offset, file.text.len(), file.path.clone());
        if let Some((k, hit)) = &self.probe {
            if *k == key {
                return hit.clone();
            }
        }
        let text = &file.text;
        let idx = out.galley.cursor_from_pos(pos - out.galley_pos).index.0;
        let byte = text.char_indices().nth(idx).map_or(text.len(), |(b, _)| b);
        let hit = word_at(text, byte).and_then(|(s, e)| {
            let a = out.galley.pos_from_cursor(CCursor::new(idx - text[s..byte].chars().count())).translate(offset);
            let b = out.galley.pos_from_cursor(CCursor::new(idx + text[byte..e].chars().count())).translate(offset);
            // a word cut by a fold or a wrap is not looked at
            if (a.center().y - b.center().y).abs() > 2.0 {
                return None;
            }
            let rect = egui::Rect::from_min_max(a.left_top(), egui::pos2(b.left(), a.bottom()));
            rect.contains(pos).then_some(WordHit { start: s, end: e, rect })
        });
        self.probe = Some((key, hit.clone()));
        hit
    }

    /// One frame of the pointer over the text: the name under it is looked up once it rests there (or
    /// at once with Cmd held); with Cmd it is underlined and a click goes to it; resting shows the card.
    /// Also answers what a key or the menu asked for at the caret.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn pointer<'a>(&mut self, ui: &egui::Ui, out: &egui::text_edit::TextEditOutput, file: &OpenFile, look: &impl Fn() -> Lookup<'a>, roots: &[PathBuf], p: &Palette) -> Option<Nav> {
        let ctx = ui.ctx();
        // in a markdown or JSON file the words are prose and keys: nothing to follow
        if !supports(file.lang) {
            (self.want, self.hover) = (None, None);
            return None;
        }
        if let Some(want) = self.want.take() {
            return self.answer(want, out, file, look);
        }
        // the menu acts on the word that was right-clicked, not on where the caret was
        if ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Secondary)) {
            let pos = ui.input(|i| i.pointer.interact_pos()).filter(|pos| out.response.rect.contains(*pos));
            self.menu_byte = pos.and_then(|pos| self.word_under(pos, out, file)).map(|w| w.start);
        }
        let now = ui.input(|i| i.time);
        let (ptr, cmd, down, esc, typed) = ui.input(|i| (i.pointer.hover_pos(), i.modifiers.command, i.pointer.any_down(), i.key_pressed(Key::Escape), i.events.iter().any(|e| matches!(e, egui::Event::Text(_)))));
        if esc || typed || self.peek.is_some() {
            self.hover = None;
            return None;
        }
        let over = ptr.filter(|pos| out.response.hovered() && !down && out.response.rect.contains(*pos));
        let hit = over.and_then(|pos| self.word_under(pos, out, file));
        // the card stays while the pointer is on it or between it and the word
        let on_card = ptr.is_some_and(|pos| self.hover.as_ref().and_then(|h| h.card.map(|c| c.union(h.rect).expand(3.0))).is_some_and(|r| r.contains(pos)));
        match (&hit, self.hover.as_mut()) {
            (Some(w), Some(h)) if h.path == file.path && h.start == w.start && h.text_len == file.text.len() => h.rect = w.rect,
            (Some(w), _) => self.hover = Some(Hover { path: file.path.clone(), start: w.start, text_len: file.text.len(), since: now, rect: w.rect, found: None, tip: None, card: None }),
            (None, _) if on_card => {}
            (None, _) => self.hover = None,
        }
        let h = self.hover.as_mut()?;
        let waited = now - h.since;
        if h.found.is_none() {
            if cmd || waited >= HOVER_DELAY {
                let lookup = look();
                let here = Here::new(&file.path, &file.text, file.lang, &file.symbols);
                let kind = run_kind_at(&file.tokens, h.start);
                let found = resolve_name(&here, &lookup, h.start, kind);
                // a name the project does not declare may be one the language has
                h.tip = if found.is_none() { builtin_at(&here, h.start, kind) } else { None };
                h.found = Some(found);
            } else {
                ctx.request_repaint_after(Duration::from_secs_f64(HOVER_DELAY - waited + 0.02));
            }
        }
        let Some(found) = h.found.clone().flatten() else {
            h.card = match (&h.tip, waited >= HOVER_DELAY) {
                (Some(items), true) => Some(tip_card(ctx, items, h.rect, ui.clip_rect(), file.lang, p)),
                _ => None,
            };
            return None;
        };
        let mut nav = None;
        if cmd && hit.is_some() {
            ui.painter().hline(h.rect.x_range(), h.rect.bottom() - 1.0, egui::Stroke::new(1.0, p.accent));
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            if out.response.clicked() {
                nav = Some(nav_for(&found, file, h.rect.left_bottom() + egui::vec2(0.0, 2.0)));
            }
        }
        if waited >= HOVER_DELAY && nav.is_none() {
            let (rect, from_card) = card(ctx, &found, file, roots, h.rect, ui.clip_rect(), p);
            h.card = Some(rect);
            nav = from_card;
        } else {
            h.card = None;
        }
        nav
    }

    /// F12, Alt+F12, Shift+F12 and the menu: at the caret (or the place asked for).
    fn answer<'a>(&mut self, want: Want, out: &egui::text_edit::TextEditOutput, file: &OpenFile, look: &impl Fn() -> Lookup<'a>) -> Option<Nav> {
        let text = &file.text;
        let char_at = want.at.or_else(|| out.cursor_range.map(|r| r.primary.index.0)).unwrap_or(file.caret_at).min(text.chars().count());
        let byte = text.char_indices().nth(char_at).map_or(text.len(), |(b, _)| b);
        let (s, e) = word_at(text, byte)?;
        let word = text[s..e].to_string();
        if want.task == Task::Usages {
            return Some(Nav::Usages(word));
        }
        let lookup = look();
        let here = Here::new(&file.path, &file.text, file.lang, &file.symbols);
        let kind = run_kind_at(&file.tokens, s);
        let Some(found) = resolve_name(&here, &lookup, s, kind) else {
            return Some(if builtin_at(&here, s, kind).is_some() { Nav::Builtin(word) } else { Nav::Missing(word) });
        };
        // the list goes under the word
        let offset = out.galley_pos.to_vec2();
        let anchor = out.galley.pos_from_cursor(CCursor::new(char_at - text[s..byte].chars().count())).translate(offset).left_bottom() + egui::vec2(0.0, 2.0);
        Some(if want.task == Task::Peek { Nav::List(found.defs, anchor) } else { nav_for(&found, file, anchor) })
    }

    /// The list of declarations to pick from, under the word it was opened on. Returns the pick.
    pub(super) fn show_peek(&mut self, ctx: &egui::Context, roots: &[PathBuf], p: &Palette) -> Option<Nav> {
        let peek = self.peek.as_mut()?;
        let dark = p.bg.r() < 128;
        let mut picked = None;
        let area = egui::Area::new(egui::Id::NULL.with("code_def_peek")).order(egui::Order::Tooltip).fixed_pos(peek.at).constrain(true).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).fill(p.card).inner_margin(Margin::same(6)).show(ui, |ui| {
                ui.set_width(CARD_WIDTH - 80.0);
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(RichText::new(trf("{} definitions", &[&peek.defs.len().to_string()])).size(12.0).color(p.weak));
                ui.add_space(3.0);
                let font = egui::FontId::new(editor_font().size - 1.5, editor_font().family);
                for (i, d) in peek.defs.iter().enumerate() {
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 42.0), egui::Sense::click());
                    if resp.hovered() {
                        peek.sel = i;
                    }
                    if i == peek.sel {
                        ui.painter().rect_filled(rect, 4.0, p.accent.gamma_multiply(0.28));
                    }
                    let clip = ui.painter_at(rect.shrink2(egui::vec2(8.0, 0.0)));
                    let name = clip.text(rect.left_top() + egui::vec2(8.0, 4.0), egui::Align2::LEFT_TOP, d.full_name(), egui::FontId::proportional(14.0), p.text);
                    clip.text(egui::pos2(name.right() + 8.0, rect.top() + 6.0), egui::Align2::LEFT_TOP, tr(d.kind.label()), egui::FontId::proportional(12.0), p.weak);
                    clip.text(egui::pos2(rect.right() - 8.0, rect.top() + 5.0), egui::Align2::RIGHT_TOP, place_text(d, roots), egui::FontId::proportional(12.0), p.weak);
                    let job = snippet_job(&d.signature, Lang::of(&d.path), &font, p.text, dark, f32::INFINITY);
                    let galley = ui.fonts_mut(|f| f.layout_job(job));
                    clip.galley(rect.left_top() + egui::vec2(8.0, 23.0), galley, p.text);
                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        picked = Some(d.clone());
                    }
                }
            });
        });
        // a click anywhere else closes it
        let outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|pos| !area.response.rect.contains(pos)));
        if outside {
            self.peek = None;
        }
        picked.map(Nav::Go)
    }
}

// ---------------------------------------------------------------- the card

/// The text as a one-line code snippet in colours; PHP is coloured only inside its tags, so the snippet
/// is read as if it came after one.
pub(super) fn snippet_job(text: &str, lang: Lang, font: &egui::FontId, plain: Color32, dark: bool, width: f32) -> LayoutJob {
    let prefix = if lang == Lang::Php { "<?php " } else { "" };
    let src = format!("{prefix}{text}");
    let runs: Vec<(usize, usize, Kind)> = tokens(&src, lang).into_iter().filter(|r| r.0 >= prefix.len()).map(|(s, e, k)| (s - prefix.len(), e - prefix.len(), k)).collect();
    let mut job = layout_job(text, &runs, font, plain, dark);
    job.wrap.max_width = width;
    job
}

/// A `@param string $msg The message` line: the type and name (code), then the rest (text).
pub(super) fn tag_parts(tag: &str, body: &str) -> (String, String) {
    let mut words = body.split_whitespace();
    let take = match tag {
        "param" | "property" | "property-read" | "property-write" => 2,
        "return" | "returns" | "var" | "type" | "throws" | "throw" | "see" => 1,
        _ => 0,
    };
    let mut code: Vec<&str> = Vec::new();
    for _ in 0..take {
        if let Some(w) = words.clone().next() {
            // `@param $msg` has no type: the name alone is the code
            if take == 2 && !code.is_empty() && !(w.starts_with('$') || w.starts_with("...")) {
                break;
            }
            code.push(w);
            words.next();
        }
    }
    (code.join(" "), words.collect::<Vec<_>>().join(" "))
}

/// Where a card goes: above the word, below it near the top of the editor.
fn popup_at(word: egui::Rect, clip: egui::Rect) -> (egui::Pos2, egui::Align2) {
    if word.top() - clip.top() < 260.0 {
        (egui::pos2(word.left(), word.bottom() + 2.0), egui::Align2::LEFT_TOP)
    } else {
        (egui::pos2(word.left(), word.top() - 2.0), egui::Align2::LEFT_BOTTOM)
    }
}

/// The card for a name of the language: what it does, then its signature. Returns where it was drawn.
fn tip_card(ctx: &egui::Context, items: &[&'static Builtin], word: egui::Rect, clip: egui::Rect, lang: Lang, p: &Palette) -> egui::Rect {
    let dark = p.bg.r() < 128;
    let (pos, pivot) = popup_at(word, clip);
    let area = egui::Area::new(egui::Id::NULL.with("code_def_card")).order(egui::Order::Tooltip).fixed_pos(pos).pivot(pivot).constrain(true).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).fill(p.card).inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
            ui.set_max_width(CARD_WIDTH);
            ui.spacing_mut().item_spacing.y = 7.0;
            let font = egui::FontId::new(editor_font().size - 0.5, editor_font().family);
            for (i, b) in items.iter().enumerate() {
                if i > 0 {
                    ui.separator();
                }
                if !b.owner.is_empty() {
                    ui.label(RichText::new(b.display).strong().size(14.0).color(p.text));
                }
                ui.label(RichText::new(b.doc).size(13.0).color(p.text));
                egui::Frame::NONE.fill(p.bg).corner_radius(egui::CornerRadius::same(4)).inner_margin(Margin::symmetric(8, 6)).show(ui, |ui| {
                    ui.add(egui::Label::new(snippet_job(b.signature, lang, &font, p.text, dark, CARD_WIDTH - 40.0)).wrap());
                });
            }
        });
    });
    area.response.rect
}

/// The card for a found name: its declaration, the comment above it, and what to do next. Above the
/// word (below it near the top). Returns where it was drawn and what was clicked on it.
fn card(ctx: &egui::Context, f: &Found, file: &OpenFile, roots: &[PathBuf], word: egui::Rect, clip: egui::Rect, p: &Palette) -> (egui::Rect, Option<Nav>) {
    let def = &f.defs[0];
    let dark = p.bg.r() < 128;
    let (pos, pivot) = popup_at(word, clip);
    let mut nav = None;
    let area = egui::Area::new(egui::Id::NULL.with("code_def_card")).order(egui::Order::Tooltip).fixed_pos(pos).pivot(pivot).constrain(true).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).fill(p.card).inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
            ui.set_max_width(CARD_WIDTH);
            ui.spacing_mut().item_spacing.y = 7.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(RichText::new(def.full_name()).strong().size(15.0).color(p.text));
                ui.label(RichText::new(tr(def.kind.label())).size(12.0).color(p.weak));
            });
            let font = egui::FontId::new(editor_font().size - 0.5, editor_font().family);
            if !def.signature.is_empty() {
                egui::Frame::NONE.fill(p.bg).corner_radius(egui::CornerRadius::same(4)).inner_margin(Margin::symmetric(8, 6)).show(ui, |ui| {
                    let job = snippet_job(&def.signature, Lang::of(&def.path), &font, p.text, dark, CARD_WIDTH - 40.0);
                    ui.add(egui::Label::new(job).wrap());
                });
            }
            if !def.doc.is_empty() {
                let (text, tags) = parse_doc(&def.doc);
                if !text.is_empty() {
                    let shown: Vec<&str> = text.lines().take(10).collect();
                    ui.label(RichText::new(shown.join("\n")).size(13.0).color(p.text));
                }
                for (tag, body) in tags.iter().take(10) {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(RichText::new(format!("@{tag}")).italics().size(13.0).color(p.weak));
                        let (code, rest) = tag_parts(tag, body);
                        if !code.is_empty() {
                            ui.label(RichText::new(code).monospace().size(12.5).color(p.text).background_color(p.bg));
                        }
                        if !rest.is_empty() {
                            ui.label(RichText::new(rest).size(13.0).color(p.text));
                        }
                    });
                }
            }
            if f.guess {
                ui.label(RichText::new(tr("Matched by name only")).italics().size(12.0).color(p.weak));
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                if f.defs.len() > 1 {
                    let link = ui.add(egui::Label::new(RichText::new(trf("Show {} definitions", &[&f.defs.len().to_string()])).size(12.5).color(p.accent)).sense(egui::Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand);
                    if link.clicked() {
                        nav = Some(Nav::List(f.defs.clone(), word.left_bottom() + egui::vec2(0.0, 2.0)));
                    }
                } else {
                    let (line, col) = name_place(&file.text, f);
                    let itself = def.path == file.path && def.line as usize == line && def.col as usize == col;
                    let hint = if itself { trf("{}+click to find usages", &[modifier_name()]) } else { trf("{}+click to go to definition", &[modifier_name()]) };
                    ui.label(RichText::new(hint).size(12.0).color(p.weak));
                }
                ui.label(RichText::new(place_text(def, roots)).size(12.0).color(p.weak));
            });
        });
    });
    (area.response.rect, nav)
}
