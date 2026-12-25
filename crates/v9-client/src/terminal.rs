//! The terminal panel's view: draws a `vt100` screen and turns mouse, keyboard, IME and
//! clipboard input into bytes for the shell.
//!
//! What it does beyond the basics: scrollback with the wheel, mouse selection (drag, double
//! click for a word, triple click for a line), copy and paste the way each platform expects
//! (Cmd+C / Ctrl+Shift+C, and Ctrl+C when something is selected on Windows and Linux), mouse
//! reporting for full-screen programs (vim, htop), IME input for Chinese and Japanese, and
//! drawing in runs rather than cell by cell so a full screen stays cheap.

use eframe::egui::{self, Color32, Event, Key, PointerButton, Pos2, Rect, Sense, Vec2};
use vt100::{MouseProtocolEncoding, MouseProtocolMode};

use crate::model::Terminal;
use crate::termview;

/// What the view asks the app to do.
pub enum Out {
    Input(Vec<u8>),
    Resize { cols: u16, rows: u16 },
    Restart,
}

type Cell = (u16, u16); // (row, col) in the visible grid
/// A place in the text, counted from the oldest line kept: it stays put while the view scrolls.
type Abs = (i64, u16);

#[derive(Clone, Default)]
struct View {
    anchor: Option<Abs>,
    head: Abs,
    /// Fractional rows of wheel movement not yet applied.
    wheel: f32,
    /// Cell and button of a mouse button held for a full-screen program.
    held: Option<(u8, Cell)>,
    preedit: String,
    seen: bool,
}

impl View {
    fn selection(&self) -> Option<(Abs, Abs)> {
        let a = self.anchor?;
        Some(if a <= self.head { (a, self.head) } else { (self.head, a) })
    }
}

const PAD: Vec2 = Vec2::new(10.0, 8.0);

/// One row's cells `from..=to` as text, trimmed on the right, and whether the program wrapped it.
fn row_text(screen: &vt100::Screen, row: u16, from: u16, to: u16) -> (String, bool) {
    let (_, cols) = screen.size();
    let mut line = String::new();
    for col in from..=to.min(cols.get() - 1) {
        match screen.cell(row, col) {
            Some(c) if c.is_wide_continuation() => {}
            Some(c) if c.has_contents() => line.push_str(c.contents()),
            _ => line.push(' '),
        }
    }
    (line.trim_end().to_string(), screen.row_wrapped(row))
}

/// Text of the selected cells: rows are trimmed on the right and joined by newlines, except
/// where the program wrapped a long line.
pub fn selection_text(screen: &vt100::Screen, (a, b): (Cell, Cell)) -> String {
    let (_, cols) = screen.size();
    let mut out = String::new();
    for row in a.0..=b.0 {
        let from = if row == a.0 { a.1 } else { 0 };
        let to = if row == b.0 { b.1 } else { cols.get() - 1 };
        let (line, wrapped) = row_text(screen, row, from, to);
        out.push_str(&line);
        if row != b.0 && !wrapped {
            out.push('\n');
        }
    }
    out
}

/// The same for a selection that may reach into the scrollback: each line is brought on screen in
/// turn, and the view is put back where it was.
pub fn history_text(parser: &mut vt100::Parser, (a, b): (Abs, Abs)) -> String {
    let saved = parser.screen().scrollback();
    let len = parser.screen().scrollback_len() as i64;
    let cols = parser.screen().size().1.get();
    let mut out = String::new();
    for line in a.0.max(0)..=b.0 {
        parser.screen_mut().set_scrollback((len - line).max(0) as usize);
        let base = len - parser.screen().scrollback() as i64;
        let row = (line - base).clamp(0, u16::MAX as i64) as u16;
        let from = if line == a.0 { a.1 } else { 0 };
        let to = if line == b.0 { b.1 } else { cols - 1 };
        let (text, wrapped) = row_text(parser.screen(), row, from, to);
        out.push_str(&text);
        if line != b.0 && !wrapped {
            out.push('\n');
        }
    }
    parser.screen_mut().set_scrollback(saved);
    out
}

fn word_at(screen: &vt100::Screen, (row, col): Cell) -> (Cell, Cell) {
    let (_, cols) = screen.size();
    let class = |c: u16| -> u8 {
        match screen.cell(row, c) {
            Some(cell) if cell.has_contents() => {
                let ch = cell.contents().chars().next().unwrap_or(' ');
                if ch.is_whitespace() || "\"'`()[]{}<>,;|".contains(ch) { 0 } else { 1 }
            }
            _ => 0,
        }
    };
    let k = class(col);
    let (mut s, mut e) = (col, col);
    while s > 0 && class(s - 1) == k {
        s -= 1;
    }
    while e + 1 < cols.get() && class(e + 1) == k {
        e += 1;
    }
    ((row, s), (row, e))
}

fn mouse_bytes(enc: MouseProtocolEncoding, button: u8, (row, col): Cell, mods: egui::Modifiers, release: bool) -> Option<Vec<u8>> {
    let mut b = button;
    if mods.shift {
        b |= 4;
    }
    if mods.alt {
        b |= 8;
    }
    if mods.ctrl {
        b |= 16;
    }
    let (x, y) = (col as u32 + 1, row as u32 + 1);
    if enc == MouseProtocolEncoding::Sgr {
        return Some(format!("\x1b[<{b};{x};{y}{}", if release { 'm' } else { 'M' }).into_bytes());
    }
    let b = if release { 3 | (b & !3) } else { b } as u32;
    if x > 222 || y > 222 {
        return None;
    }
    Some(vec![0x1b, b'[', b'M', (32 + b) as u8, (32 + x) as u8, (32 + y) as u8])
}

fn clipboard_text() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok().filter(|t| !t.is_empty())
}

fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    if bracketed {
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

/// Draws `term` into the available space and returns what to send to the shell.
pub fn show(ui: &mut egui::Ui, term: &Terminal, bg: Color32, fg: Color32, accent: Color32, dark: bool) -> Vec<Out> {
    let mut out = Vec::new();
    let font = egui::FontId::monospace(13.0);
    let cell = ui.painter().layout_no_wrap("M".into(), font.clone(), Color32::WHITE).size();
    let avail = ui.available_size();
    let cols = (((avail.x - PAD.x * 2.0) / cell.x).floor().max(10.0)) as u16;
    let rows = (((avail.y - PAD.y * 2.0) / cell.y).floor().max(3.0)) as u16;
    // an id of its own: an automatic one counts the widgets drawn before this one, so anything that
    // appears above it (a banner, a scrollbar) would change the id and drop the keyboard focus
    let widget_id = ui.scope_id().with(("v9-terminal-widget", &term.id));
    let (rect, _) = ui.allocate_exact_size(avail, Sense::hover());
    let resp = ui.interact(rect, widget_id, Sense::click_and_drag());
    let state_id = ui.scope_id().with(("v9-terminal", &term.id));
    let mut view: View = ui.data_mut(|d| d.get_temp(state_id)).unwrap_or_default();
    if !view.seen {
        view.seen = true;
        resp.request_focus();
    }
    if resp.clicked() || resp.drag_started() || resp.secondary_clicked() {
        resp.request_focus();
    }
    let focused = resp.has_focus();
    ui.painter().rect_filled(rect, 0.0, bg);
    let look = Look { bg, fg, selection: accent.gamma_multiply(0.35), dark, font };

    let mut parser = term.parser.lock().unwrap();
    let (cur_rows, cur_cols) = parser.screen().size();
    if (cur_rows.get(), cur_cols.get()) != (rows, cols) && term.exit.is_none() {
        term.reflow(&mut parser, rows, cols);
        out.push(Out::Resize { cols, rows });
        view.anchor = None;
    }
    let grid = Grid { rect, origin: rect.min + PAD, cell, cols, rows };
    let modes = Modes {
        mode: parser.screen().mouse_protocol_mode(),
        enc: parser.screen().mouse_protocol_encoding(),
        bracketed: parser.screen().bracketed_paste(),
        app_cursor: parser.screen().application_cursor(),
        alt_screen: parser.screen().alternate_screen(),
    };
    let mods = ui.input(|i| i.modifiers);
    let reporting = modes.mode != MouseProtocolMode::None && !mods.shift;
    let mut fr = Frame { term, resp, grid, modes, mods, reporting, focused, out, typed: false };
    fr.wheel(ui, &mut view, &mut parser);
    fr.pointer(ui, &mut view, &mut parser);
    fr.keyboard(ui, &mut view, &mut parser);
    if fr.typed {
        view.anchor = None;
        view.wheel = 0.0;
        parser.screen_mut().set_scrollback(0);
    }
    paint(ui, &fr, &view, parser.screen(), &look);
    drop(parser);
    fr.exit_note(ui, fg);
    ui.data_mut(|d| d.insert_temp(state_id, view));
    fr.out
}

/// Where the grid is on screen and how to find a cell in it.
#[derive(Clone, Copy)]
struct Grid {
    rect: Rect,
    /// The top left of the first cell.
    origin: Pos2,
    /// The size of one cell.
    cell: Vec2,
    cols: u16,
    rows: u16,
}

impl Grid {
    fn cell_at(&self, p: Pos2) -> Cell {
        let v = p - self.origin;
        (((v.y / self.cell.y).floor().max(0.0) as u16).min(self.rows - 1), ((v.x / self.cell.x).floor().max(0.0) as u16).min(self.cols - 1))
    }
}

/// What the program in the shell has asked for.
#[derive(Clone, Copy)]
struct Modes {
    mode: MouseProtocolMode,
    enc: MouseProtocolEncoding,
    bracketed: bool,
    app_cursor: bool,
    alt_screen: bool,
}

/// The colours and the font of the view.
struct Look {
    bg: Color32,
    fg: Color32,
    selection: Color32,
    dark: bool,
    font: egui::FontId,
}

/// What the parts of one frame of the view share, and what they have found out so far.
struct Frame<'a> {
    term: &'a Terminal,
    resp: egui::Response,
    grid: Grid,
    modes: Modes,
    mods: egui::Modifiers,
    /// The program wants mouse reports (and Shift is not held to select anyway).
    reporting: bool,
    focused: bool,
    /// What goes to the shell.
    out: Vec<Out>,
    /// Something was typed or pasted: the view goes back to the bottom.
    typed: bool,
}

/// Line numbers of the visible rows are counted from the oldest line kept.
fn base_line(parser: &vt100::Parser) -> i64 {
    parser.screen().scrollback_len() as i64 - parser.screen().scrollback() as i64
}

/// A place in the grid as a place in the text.
fn abs_cell(parser: &vt100::Parser, c: Cell) -> Abs {
    (base_line(parser) + c.0 as i64, c.1)
}

impl Frame<'_> {
    /// The wheel: scrollback, arrows on the alternate screen, or reports for the program.
    fn wheel(&mut self, ui: &mut egui::Ui, view: &mut View, parser: &mut vt100::Parser) {
        let (grid, resp, mods, reporting) = (self.grid, &self.resp, self.mods, self.reporting);
        let Modes { enc, app_cursor, alt_screen, .. } = self.modes;
        let cell = grid.cell;
        let cell_at = |p: Pos2| grid.cell_at(p);
        if resp.hovered() {
            let dy = ui.input(|i| i.smooth_scroll_delta.y);
            view.wheel += dy / cell.y;
        }
        let steps = view.wheel.trunc() as i32;
        if steps != 0 {
            view.wheel -= steps as f32;
            let n = steps.unsigned_abs() as usize;
            let up = steps > 0;
            if reporting {
                let at = ui.input(|i| i.pointer.hover_pos()).map(&cell_at).unwrap_or((0, 0));
                for _ in 0..n.min(10) {
                    if let Some(b) = mouse_bytes(enc, if up { 64 } else { 65 }, at, mods, false) {
                        self.out.push(Out::Input(b));
                    }
                }
            } else if alt_screen {
                let key: &[u8] = match (up, app_cursor) {
                    (true, true) => b"\x1bOA",
                    (true, false) => b"\x1b[A",
                    (false, true) => b"\x1bOB",
                    (false, false) => b"\x1b[B",
                };
                self.out.push(Out::Input(key.repeat(n.min(10))));
            } else {
                let cur = parser.screen().scrollback();
                let next = if up { cur + n } else { cur.saturating_sub(n) };
                parser.screen_mut().set_scrollback(next);
            }
        }
    }

    /// The pointer: reports for the program, or a selection and its menu.
    fn pointer(&mut self, ui: &mut egui::Ui, view: &mut View, parser: &mut vt100::Parser) {
        let pointer = ui.input(|i| i.pointer.interact_pos());
        if self.reporting {
            self.report_mouse(ui, view, pointer);
        } else {
            view.held = None;
            self.select_with_mouse(ui, view, parser, pointer);
            self.context_menu(ui, view, parser);
        }
    }

    /// The buttons and the motion of the mouse as reports for a full-screen program.
    fn report_mouse(&mut self, ui: &mut egui::Ui, view: &mut View, pointer: Option<Pos2>) {
        let (grid, resp, mods) = (self.grid, &self.resp, self.mods);
        let Modes { mode, enc, .. } = self.modes;
        let rect = grid.rect;
        let cell_at = |p: Pos2| grid.cell_at(p);
        let events = ui.input(|i| i.events.clone());
        for e in events {
            if let Event::PointerButton { pos, button, pressed, modifiers, .. } = e {
                let b = match button {
                    PointerButton::Primary => 0,
                    PointerButton::Middle => 1,
                    PointerButton::Secondary => 2,
                    _ => continue,
                };
                if pressed && rect.contains(pos) {
                    resp.request_focus();
                    view.held = Some((b, cell_at(pos)));
                    self.out.extend(mouse_bytes(enc, b, cell_at(pos), modifiers, false).map(Out::Input));
                } else if !pressed && view.held.is_some_and(|(hb, _)| hb == b) {
                    view.held = None;
                    if mode != MouseProtocolMode::Press {
                        self.out.extend(mouse_bytes(enc, b, cell_at(pos), modifiers, true).map(Out::Input));
                    }
                }
            }
        }
        if let (Some((b, last)), Some(p)) = (view.held, pointer) {
            let now = cell_at(p);
            if now != last && matches!(mode, MouseProtocolMode::ButtonMotion | MouseProtocolMode::AnyMotion) {
                view.held = Some((b, now));
                self.out.extend(mouse_bytes(enc, b + 32, now, mods, false).map(Out::Input));
            }
        }
    }

    /// Drag, double click (a word) and triple click (a line) select; a click lets go.
    fn select_with_mouse(&mut self, ui: &mut egui::Ui, view: &mut View, parser: &mut vt100::Parser, pointer: Option<Pos2>) {
        let (grid, resp) = (self.grid, &self.resp);
        let (rect, cell, cols) = (grid.rect, grid.cell, grid.cols);
        let cell_at = |p: Pos2| grid.cell_at(p);
        let abs = abs_cell;
        view.held = None;
        if resp.drag_started_by(PointerButton::Primary) {
            if let Some(p) = ui.input(|i| i.pointer.press_origin()) {
                view.anchor = Some(abs(parser, cell_at(p)));
                view.head = abs(parser, cell_at(p));
            }
        } else if resp.dragged_by(PointerButton::Primary) {
            if let Some(p) = pointer {
                // dragging past the top or bottom edge scrolls the history, faster the further out
                let (over_top, over_bottom) = (rect.top() - p.y, p.y - rect.bottom());
                if over_top > 0.0 || over_bottom > 0.0 {
                    let n = (((over_top.max(over_bottom)) / cell.y).ceil() as usize).clamp(1, 6);
                    let cur = parser.screen().scrollback();
                    parser.screen_mut().set_scrollback(if over_top > 0.0 { cur + n } else { cur.saturating_sub(n) });
                    ui.ctx().request_repaint();
                }
                view.head = abs(parser, cell_at(p));
            }
        } else if resp.triple_clicked() {
            if let Some(p) = pointer {
                let r = abs(parser, cell_at(p)).0;
                view.anchor = Some((r, 0));
                view.head = (r, cols - 1);
            }
        } else if resp.double_clicked() {
            if let Some(p) = pointer {
                let (a, b) = word_at(parser.screen(), cell_at(p));
                view.anchor = Some(abs(parser, a));
                view.head = abs(parser, b);
            }
        } else if resp.clicked() {
            view.anchor = None;
        }
    }

    /// The right-click menu: copy, paste, select all, clear.
    fn context_menu(&mut self, ui: &mut egui::Ui, view: &mut View, parser: &mut vt100::Parser) {
        let (resp, term) = (&self.resp, self.term);
        let (rows, cols) = (self.grid.rows, self.grid.cols);
        let bracketed = self.modes.bracketed;
        // the right-click menu
        let mut menu = None;
        resp.context_menu(|ui| {
            crate::theme::menu_look(ui);
            let has_sel = view.anchor.is_some();
            if ui.add_enabled(has_sel, egui::Button::new(crate::i18n::tr("Copy"))).clicked() {
                menu = Some("copy");
            }
            if ui.add_enabled(term.exit.is_none(), egui::Button::new(crate::i18n::tr("Paste"))).clicked() {
                menu = Some("paste");
            }
            ui.separator();
            if ui.button(crate::i18n::tr("Select all")).clicked() {
                menu = Some("all");
            }
            if ui.add_enabled(term.exit.is_none(), egui::Button::new(crate::i18n::tr("Clear"))).clicked() {
                menu = Some("clear");
            }
            if menu.is_some() {
                ui.close();
            }
        });
        match menu {
            Some("copy") => {
                if let Some(sel) = view.selection() {
                    ui.ctx().copy_text(history_text(parser, sel));
                }
            }
            Some("paste") => {
                if let Some(t) = clipboard_text() {
                    self.out.push(Out::Input(paste_bytes(&t, bracketed)));
                    self.typed = true;
                }
            }
            Some("all") => {
                view.anchor = Some((0, 0));
                view.head = (parser.screen().scrollback_len() as i64 + rows as i64 - 1, cols - 1);
            }
            Some("clear") => {
                self.out.push(Out::Input(vec![0x0c]));
                self.typed = true;
            }
            _ => {}
        }
    }

    /// Keyboard, text, IME and clipboard: bytes for the shell, and the copying and selecting the
    /// platform expects.
    fn keyboard(&mut self, ui: &mut egui::Ui, view: &mut View, parser: &mut vt100::Parser) {
        let (term, resp, focused) = (self.term, &self.resp, self.focused);
        let (grid, bracketed, app_cursor) = (self.grid, self.modes.bracketed, self.modes.app_cursor);
        let (rect, origin, cell, rows, cols) = (grid.rect, grid.origin, grid.cell, grid.rows, grid.cols);
        if term.exit.is_none() && focused {
            ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true }));
            let events = ui.input_mut(|i| std::mem::take(&mut i.events));
            let mut keep = Vec::new();
            let mut copy_now = false;
            // Option+letter is Meta (ESC letter) for the shell: the character macOS composes (Option+B is a
            // "∫") must not be typed as well
            let meta_letter = cfg!(target_os = "macos")
                && events.iter().any(|e| matches!(e, Event::Key { key, pressed: true, modifiers, .. } if modifiers.alt && !modifiers.ctrl && !modifiers.mac_cmd && termview::is_letter(*key)));
            for e in events {
                match &e {
                    Event::Text(_) if meta_letter => {}
                    Event::Text(s) => {
                        self.out.push(Out::Input(s.clone().into_bytes()));
                        self.typed = true;
                    }
                    Event::Ime(egui::ImeEvent::Commit(s)) => {
                        view.preedit.clear();
                        self.out.push(Out::Input(s.clone().into_bytes()));
                        self.typed = true;
                    }
                    Event::Ime(egui::ImeEvent::Preedit { text, .. }) => view.preedit = text.clone(),
                    Event::Paste(s) => {
                        self.out.push(Out::Input(paste_bytes(s, bracketed)));
                        self.typed = true;
                    }
                    // egui-winit turns Cmd+C / Ctrl+C / Ctrl+X into these and sends no key event for them
                    Event::Copy => {
                        if view.anchor.is_some() {
                            copy_now = true;
                        } else if !cfg!(target_os = "macos") {
                            // nothing selected: Ctrl+C is the interrupt
                            self.out.push(Out::Input(vec![0x03]));
                            self.typed = true;
                        }
                    }
                    Event::Cut => {
                        if !cfg!(target_os = "macos") {
                            self.out.push(Out::Input(vec![0x18]));
                            self.typed = true;
                        }
                    }
                    Event::Key { key, pressed: true, modifiers, .. } => {
                        let has_sel = view.anchor.is_some();
                        let is_mac = cfg!(target_os = "macos");
                        if *key == Key::C && modifiers.command && (is_mac || modifiers.shift || has_sel) {
                            copy_now = true;
                        } else if is_mac && modifiers.mac_cmd && *key == Key::A {
                            view.anchor = Some((0, 0));
                            view.head = (parser.screen().scrollback_len() as i64 + rows as i64 - 1, cols - 1);
                        } else if is_mac && modifiers.mac_cmd && *key == Key::K {
                            // clear: the shell redraws its prompt at the top
                            self.out.push(Out::Input(vec![0x0c]));
                            self.typed = true;
                        } else if (*key == Key::V && modifiers.command) || (*key == Key::Insert && modifiers.shift) {
                            // the Paste event that comes with it does the work; ^V would paste twice
                        } else if modifiers.ctrl && modifiers.alt && !is_mac {
                            // AltGr: the character comes as Text
                        } else {
                            match termview::key_bytes(*key, *modifiers, app_cursor) {
                                Some(b) => {
                                    self.out.push(Out::Input(b));
                                    self.typed = true;
                                }
                                None => keep.push(e.clone()),
                            }
                        }
                    }
                    Event::Key { pressed: false, .. } => {}
                    _ => keep.push(e.clone()),
                }
            }
            ui.input_mut(|i| i.events = keep);
            if copy_now {
                if let Some(sel) = view.selection() {
                    ui.ctx().copy_text(history_text(parser, sel));
                }
            }
            // where the IME candidate window goes
            let (cr, cc) = parser.screen().cursor_position();
            let caret = Rect::from_min_size(origin + egui::vec2(cc as f32 * cell.x, cr as f32 * cell.y), cell);
            ui.output_mut(|o| {
                o.ime = Some(egui::output::IMEOutput { purpose: egui::IMEPurpose::Terminal, rect, cursor_rect: caret, should_interrupt_composition: false })
            });
        }
    }

    /// "exited (code)" and a Restart button in the corner of a shell that has ended.
    fn exit_note(&mut self, ui: &mut egui::Ui, fg: Color32) {
        if let Some(code) = self.term.exit {
            let note = Rect::from_min_size(self.grid.rect.right_top() + egui::vec2(-230.0, 6.0), Vec2::new(224.0, 26.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(note), |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(format!("exited ({code})")).color(fg.gamma_multiply(0.6)));
                    if ui.small_button(crate::i18n::tr("Restart")).clicked() {
                        self.out.push(Out::Restart);
                    }
                });
            });
        }
    }
}

/// One frame of the screen, to paint: the painter, where things are, and what is selected.
struct Scene<'a> {
    painter: egui::Painter,
    grid: Grid,
    screen: &'a vt100::Screen,
    look: &'a Look,
    focused: bool,
    /// The line number (from the oldest kept) of the first visible row.
    first_line: i64,
    sel: Option<(Abs, Abs)>,
    /// Where the cursor is drawn, when it is drawn at all.
    cursor: Option<Cell>,
    /// The cursor is a block (not an underline or a bar).
    block: bool,
    pixels_per_point: f32,
}

/// Paints the screen: the cells, the cursor (with the IME's text at it), the scrollbar.
fn paint(ui: &egui::Ui, fr: &Frame, view: &View, screen: &vt100::Screen, look: &Look) {
    let scrolled = screen.scrollback();
    let scene = Scene {
        painter: ui.painter_at(fr.grid.rect),
        grid: fr.grid,
        screen,
        look,
        focused: fr.focused,
        first_line: screen.scrollback_len() as i64 - scrolled as i64,
        sel: view.selection(),
        cursor: (scrolled == 0 && !screen.hide_cursor() && fr.term.exit.is_none()).then(|| screen.cursor_position()),
        block: !matches!(
            screen.cursor_style(),
            vt100::CursorStyle::BlinkUnderline | vt100::CursorStyle::SteadyUnderline | vt100::CursorStyle::BlinkVerticalBar | vt100::CursorStyle::SteadyVerticalBar
        ),
        pixels_per_point: ui.ctx().pixels_per_point(),
    };
    scene.cells();
    scene.cursor_mark(&view.preedit);
    scene.scrollbar();
}

impl Scene<'_> {
    /// The cells row by row, in runs rather than one by one so a full screen stays cheap, with the
    /// selection over them.
    fn cells(&self) {
        let Scene { painter, grid, screen, focused, first_line, sel, cursor, block, .. } = self;
        let (focused, first_line, sel, cursor, block) = (*focused, *first_line, *sel, *cursor, *block);
        let Grid { origin, cell, cols, rows, .. } = *grid;
        let (bg, fg, selection, dark) = (self.look.bg, self.look.fg, self.look.selection, self.look.dark);
        let font = &self.look.font;
        let color_of = |c: vt100::Color, default: Color32| match c {
            vt100::Color::Default => default,
            vt100::Color::Idx(n) => termview::indexed(n, dark),
            vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        };
        // glyphs and fills sit on whole physical pixels: fractional offsets blur the text and leave seams
        let ppp = self.pixels_per_point;
        let snap = |v: f32| (v * ppp).round() / ppp;
        for row in 0..rows.min(screen.size().0.get()) {
            let y = snap(origin.y + row as f32 * cell.y);
            let row_h = snap(origin.y + (row + 1) as f32 * cell.y) - y;
            // background runs and the text runs of this row
            let mut bg_run: Option<(u16, u16, Color32)> = None;
            let mut text_run: Option<(u16, String, Color32, bool, bool)> = None;
            let flush_bg = |run: &mut Option<(u16, u16, Color32)>| {
                if let Some((a, b, c)) = run.take() {
                    let (x0, x1) = (snap(origin.x + a as f32 * cell.x), snap(origin.x + b as f32 * cell.x));
                    painter.rect_filled(Rect::from_min_size(Pos2::new(x0, y), Vec2::new(x1 - x0, row_h)), 0.0, c);
                }
            };
            let flush_text = |run: &mut Option<(u16, String, Color32, bool, bool)>| {
                if let Some((a, s, c, underline, bold)) = run.take() {
                    let pos = Pos2::new(snap(origin.x + a as f32 * cell.x), y);
                    painter.text(pos, egui::Align2::LEFT_TOP, &s, font.clone(), c);
                    if bold {
                        // the font has one weight: a second pass a hair to the right thickens it
                        painter.text(pos + egui::vec2(0.6, 0.0), egui::Align2::LEFT_TOP, &s, font.clone(), c);
                    }
                    if underline {
                        let w = s.chars().count() as f32 * cell.x;
                        painter.line_segment([pos + egui::vec2(0.0, cell.y - 1.0), pos + egui::vec2(w, cell.y - 1.0)], (1.0, c));
                    }
                }
            };
            let mut col = 0u16;
            while col < cols.min(screen.size().1.get()) {
                let Some(c) = screen.cell(row, col) else {
                    col += 1;
                    continue;
                };
                if c.is_wide_continuation() {
                    col += 1;
                    continue;
                }
                let width = if c.is_wide() { 2 } else { 1 };
                let (mut f, mut b) = (color_of(c.fgcolor(), fg), color_of(c.bgcolor(), bg));
                if c.bold() {
                    if let vt100::Color::Idx(n @ 0..=7) = c.fgcolor() {
                        f = termview::indexed(n + 8, dark);
                    }
                }
                if c.inverse() {
                    std::mem::swap(&mut f, &mut b);
                }
                if c.dim() {
                    f = f.lerp_to_gamma(b, 0.45);
                }
                let is_cursor = focused && block && cursor == Some((row, col));
                if is_cursor {
                    (f, b) = (bg, fg);
                }
                if b != bg {
                    match &mut bg_run {
                        Some((_, end, color)) if *color == b && *end == col => *end = col + width,
                        _ => {
                            flush_bg(&mut bg_run);
                            bg_run = Some((col, col + width, b));
                        }
                    }
                } else {
                    flush_bg(&mut bg_run);
                }
                let ch = if c.has_contents() { c.contents() } else { " " };
                let simple = !c.is_wide() && ch.len() == 1 && !is_cursor;
                if simple {
                    match &mut text_run {
                        Some((start, s, color, ul, bd)) if *color == f && *ul == c.underline() && *bd == c.bold() && *start as usize + s.chars().count() == col as usize => s.push_str(ch),
                        _ => {
                            flush_text(&mut text_run);
                            text_run = Some((col, ch.to_string(), f, c.underline(), c.bold()));
                        }
                    }
                } else {
                    flush_text(&mut text_run);
                    if ch != " " {
                        let pos = Pos2::new(snap(origin.x + col as f32 * cell.x), y);
                        painter.text(pos, egui::Align2::LEFT_TOP, ch, font.clone(), f);
                        if c.bold() {
                            painter.text(pos + egui::vec2(0.6, 0.0), egui::Align2::LEFT_TOP, ch, font.clone(), f);
                        }
                        if c.underline() {
                            painter.line_segment([pos + egui::vec2(0.0, cell.y - 1.0), pos + egui::vec2(cell.x * width as f32, cell.y - 1.0)], (1.0, f));
                        }
                    }
                }
                col += width;
            }
            flush_bg(&mut bg_run);
            flush_text(&mut text_run);
            // selection over the row
            if let Some((a, b)) = sel {
                let line = first_line + row as i64;
                if line >= a.0 && line <= b.0 {
                    let from = if line == a.0 { a.1 } else { 0 };
                    let to = if line == b.0 { b.1 } else { cols - 1 };
                    painter.rect_filled(
                        Rect::from_min_size(Pos2::new(origin.x + from as f32 * cell.x, y), Vec2::new((to + 1 - from.min(to + 1)) as f32 * cell.x, cell.y)),
                        0.0,
                        selection,
                    );
                }
            }
        }
    }

    /// The cursor as a block (outlined when the view has no focus), an underline or a bar, and
    /// the text the IME is composing at it.
    fn cursor_mark(&self, preedit: &str) {
        let Scene { painter, grid, screen, focused, cursor, block, .. } = self;
        let (focused, cursor, block) = (*focused, *cursor, *block);
        let Grid { origin, cell, .. } = *grid;
        let (bg, fg) = (self.look.bg, self.look.fg);
        let font = &self.look.font;
        if let Some((cr, cc)) = cursor {
            let pos = origin + egui::vec2(cc as f32 * cell.x, cr as f32 * cell.y);
            let c = fg;
            if !focused && block {
                painter.rect_stroke(Rect::from_min_size(pos, cell), 0.0, (1.0, c), egui::StrokeKind::Inside);
            } else if !block {
                let underline = matches!(screen.cursor_style(), vt100::CursorStyle::BlinkUnderline | vt100::CursorStyle::SteadyUnderline);
                let r = if underline { Rect::from_min_size(pos + egui::vec2(0.0, cell.y - 2.0), Vec2::new(cell.x, 2.0)) } else { Rect::from_min_size(pos, Vec2::new(2.0, cell.y)) };
                painter.rect_filled(r, 0.0, c);
            }
            if !preedit.is_empty() {
                let galley = painter.layout_no_wrap(preedit.to_string(), font.clone(), fg);
                let r = Rect::from_min_size(pos, galley.size());
                painter.rect_filled(r, 0.0, bg.lerp_to_gamma(fg, 0.12));
                painter.galley(pos, galley, fg);
                painter.line_segment([r.left_bottom(), r.right_bottom()], (1.0, fg));
            }
        }
    }

    /// A thin scrollbar while looking at history.
    fn scrollbar(&self) {
        let (painter, screen) = (&self.painter, self.screen);
        let Grid { rect, rows, .. } = self.grid;
        let fg = self.look.fg;
        let scrolled = screen.scrollback();
        if scrolled > 0 {
            let total = (screen.scrollback_len() + rows as usize) as f32;
            let h = (rect.height() * rows as f32 / total).max(18.0);
            let top = rect.top() + (rect.height() - h) * (1.0 - scrolled as f32 / screen.scrollback_len().max(1) as f32);
            painter.rect_filled(Rect::from_min_size(Pos2::new(rect.right() - 6.0, top), Vec2::new(3.0, h)), 1.5, fg.gamma_multiply(0.3));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(text: &str) -> vt100::Parser {
        sized(text, 10)
    }

    fn sized(text: &str, cols: u16) -> vt100::Parser {
        let mut p = vt100::Parser::new(std::num::NonZeroU16::new(4).unwrap(), std::num::NonZeroU16::new(cols).unwrap(), 100);
        p.process(text.as_bytes());
        p
    }

    #[test]
    fn selection_joins_rows_and_trims() {
        let p = screen("hello  \r\nworld\r\n你好");
        assert_eq!(selection_text(p.screen(), ((0, 0), (1, 4))), "hello\nworld");
        assert_eq!(selection_text(p.screen(), ((0, 1), (0, 3))), "ell");
        assert_eq!(selection_text(p.screen(), ((2, 0), (2, 3))), "你好");
    }

    #[test]
    fn wrapped_lines_are_not_split() {
        let p = screen("abcdefghijklm");
        assert_eq!(selection_text(p.screen(), ((0, 0), (1, 2))), "abcdefghijklm");
    }

    #[test]
    fn double_click_picks_a_word() {
        let p = sized("cd /tmp/x.rs now", 30);
        assert_eq!(word_at(p.screen(), (0, 5)), ((0, 3), (0, 11)));
        assert_eq!(word_at(p.screen(), (0, 0)), ((0, 0), (0, 1)));
    }

    #[test]
    fn mouse_reports() {
        let m = egui::Modifiers::NONE;
        assert_eq!(mouse_bytes(MouseProtocolEncoding::Sgr, 0, (2, 4), m, false).unwrap(), b"\x1b[<0;5;3M");
        assert_eq!(mouse_bytes(MouseProtocolEncoding::Sgr, 0, (2, 4), m, true).unwrap(), b"\x1b[<0;5;3m");
        assert_eq!(mouse_bytes(MouseProtocolEncoding::Default, 0, (0, 0), m, false).unwrap(), [0x1b, b'[', b'M', 32, 33, 33]);
    }

    #[test]
    fn paste_wraps_only_when_asked() {
        assert_eq!(paste_bytes("a\nb", true), b"\x1b[200~a\nb\x1b[201~");
        assert_eq!(paste_bytes("a\r\nb\nc", false), b"a\rb\rc");
    }

    #[test]
    fn a_selection_reaches_into_the_scrollback() {
        let mut p = vt100::Parser::new(std::num::NonZeroU16::new(3).unwrap(), std::num::NonZeroU16::new(10).unwrap(), 100);
        p.process(b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix");
        // line 0 is the oldest kept line; the view is at the bottom
        let len = p.screen().scrollback_len() as i64;
        assert!(len >= 3);
        assert_eq!(history_text(&mut p, ((0, 0), (2, 4))), "one\ntwo\nthree");
        assert_eq!(history_text(&mut p, ((1, 1), (len + 2, 2))), "wo\nthree\nfour\nfive\nsix");
        assert_eq!(p.screen().scrollback(), 0, "the view is put back");
    }
}
