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

#[derive(Clone, Default)]
struct View {
    anchor: Option<Cell>,
    head: Cell,
    /// Fractional rows of wheel movement not yet applied.
    wheel: f32,
    /// Cell and button of a mouse button held for a full-screen program.
    held: Option<(u8, Cell)>,
    preedit: String,
    seen: bool,
}

impl View {
    fn selection(&self) -> Option<(Cell, Cell)> {
        let a = self.anchor?;
        Some(if a <= self.head { (a, self.head) } else { (self.head, a) })
    }
}

const PAD: Vec2 = Vec2::new(2.0, 4.0);

/// Text of the selected cells: rows are trimmed on the right and joined by newlines, except
/// where the program wrapped a long line.
pub fn selection_text(screen: &vt100::Screen, (a, b): (Cell, Cell)) -> String {
    let (_, cols) = screen.size();
    let mut out = String::new();
    for row in a.0..=b.0 {
        let from = if row == a.0 { a.1 } else { 0 };
        let to = if row == b.0 { b.1 } else { cols.get() - 1 };
        let mut line = String::new();
        for col in from..=to.min(cols.get() - 1) {
            match screen.cell(row, col) {
                Some(c) if c.is_wide_continuation() => {}
                Some(c) if c.has_contents() => line.push_str(c.contents()),
                _ => line.push(' '),
            }
        }
        out.push_str(line.trim_end());
        if row != b.0 && !screen.row_wrapped(row) {
            out.push('\n');
        }
    }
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
    let (rect, resp) = ui.allocate_exact_size(avail, Sense::click_and_drag());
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
    let selection = accent.gamma_multiply(0.32);

    let mut parser = term.parser.lock().unwrap();
    let (cur_rows, cur_cols) = parser.screen().size();
    if (cur_rows.get(), cur_cols.get()) != (rows, cols) && term.exit.is_none() {
        parser.set_size(std::num::NonZeroU16::new(rows).unwrap(), std::num::NonZeroU16::new(cols).unwrap());
        out.push(Out::Resize { cols, rows });
        view.anchor = None;
    }
    let origin = rect.min + PAD;
    let cell_at = |p: Pos2| -> Cell {
        let v = p - origin;
        (((v.y / cell.y).floor().max(0.0) as u16).min(rows - 1), ((v.x / cell.x).floor().max(0.0) as u16).min(cols - 1))
    };
    let mode = parser.screen().mouse_protocol_mode();
    let enc = parser.screen().mouse_protocol_encoding();
    let bracketed = parser.screen().bracketed_paste();
    let app_cursor = parser.screen().application_cursor();
    let alt_screen = parser.screen().alternate_screen();
    let mods = ui.input(|i| i.modifiers);
    let reporting = mode != MouseProtocolMode::None && !mods.shift;
    let mut typed = false;

    // ---- wheel: scrollback, arrows on the alternate screen, or reports for the program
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
                    out.push(Out::Input(b));
                }
            }
        } else if alt_screen {
            let key: &[u8] = match (up, app_cursor) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            out.push(Out::Input(key.repeat(n.min(10))));
        } else {
            let cur = parser.screen().scrollback();
            let next = if up { cur + n } else { cur.saturating_sub(n) };
            parser.screen_mut().set_scrollback(next);
            view.anchor = None;
        }
    }

    // ---- pointer: reports for the program, or selection
    let pointer = ui.input(|i| i.pointer.interact_pos());
    if reporting {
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
                    out.extend(mouse_bytes(enc, b, cell_at(pos), modifiers, false).map(Out::Input));
                } else if !pressed && view.held.is_some_and(|(hb, _)| hb == b) {
                    view.held = None;
                    if mode != MouseProtocolMode::Press {
                        out.extend(mouse_bytes(enc, b, cell_at(pos), modifiers, true).map(Out::Input));
                    }
                }
            }
        }
        if let (Some((b, last)), Some(p)) = (view.held, pointer) {
            let now = cell_at(p);
            if now != last && matches!(mode, MouseProtocolMode::ButtonMotion | MouseProtocolMode::AnyMotion) {
                view.held = Some((b, now));
                out.extend(mouse_bytes(enc, b + 32, now, mods, false).map(Out::Input));
            }
        }
    } else {
        view.held = None;
        if resp.drag_started_by(PointerButton::Primary) {
            if let Some(p) = ui.input(|i| i.pointer.press_origin()) {
                view.anchor = Some(cell_at(p));
                view.head = cell_at(p);
            }
        } else if resp.dragged_by(PointerButton::Primary) {
            if let Some(p) = pointer {
                view.head = cell_at(p);
            }
        } else if resp.triple_clicked() {
            if let Some(p) = pointer {
                let r = cell_at(p).0;
                view.anchor = Some((r, 0));
                view.head = (r, cols - 1);
            }
        } else if resp.double_clicked() {
            if let Some(p) = pointer {
                let (a, b) = word_at(parser.screen(), cell_at(p));
                view.anchor = Some(a);
                view.head = b;
            }
        } else if resp.clicked() {
            view.anchor = None;
        }
        // right click: copy the selection, or paste when nothing is selected
        if resp.secondary_clicked() && term.exit.is_none() {
            if let Some(sel) = view.selection() {
                ui.ctx().copy_text(selection_text(parser.screen(), sel));
                view.anchor = None;
            } else if let Some(t) = clipboard_text() {
                out.push(Out::Input(paste_bytes(&t, bracketed)));
                typed = true;
            }
        }
    }

    // ---- keyboard, text, IME and clipboard
    if term.exit.is_none() && focused {
        ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true }));
        let events = ui.input_mut(|i| std::mem::take(&mut i.events));
        let mut keep = Vec::new();
        let mut copy_now = false;
        for e in events {
            match &e {
                Event::Text(s) => {
                    out.push(Out::Input(s.clone().into_bytes()));
                    typed = true;
                }
                Event::Ime(egui::ImeEvent::Commit(s)) => {
                    view.preedit.clear();
                    out.push(Out::Input(s.clone().into_bytes()));
                    typed = true;
                }
                Event::Ime(egui::ImeEvent::Preedit { text, .. }) => view.preedit = text.clone(),
                Event::Paste(s) => {
                    out.push(Out::Input(paste_bytes(s, bracketed)));
                    typed = true;
                }
                Event::Copy | Event::Cut => {}
                Event::Key { key, pressed: true, modifiers, .. } => {
                    let has_sel = view.anchor.is_some();
                    let is_mac = cfg!(target_os = "macos");
                    if *key == Key::C && modifiers.command && (is_mac || modifiers.shift || has_sel) {
                        copy_now = true;
                    } else if (*key == Key::V && modifiers.command) || (*key == Key::Insert && modifiers.shift) {
                        // the Paste event that comes with it does the work; ^V would paste twice
                    } else if modifiers.ctrl && modifiers.alt && !is_mac {
                        // AltGr: the character comes as Text
                    } else {
                        match termview::key_bytes(*key, *modifiers, app_cursor) {
                            Some(b) => {
                                out.push(Out::Input(b));
                                typed = true;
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
                ui.ctx().copy_text(selection_text(parser.screen(), sel));
            }
        }
        // where the IME candidate window goes
        let (cr, cc) = parser.screen().cursor_position();
        let caret = Rect::from_min_size(origin + egui::vec2(cc as f32 * cell.x, cr as f32 * cell.y), cell);
        ui.output_mut(|o| {
            o.ime = Some(egui::output::IMEOutput { purpose: egui::IMEPurpose::Terminal, rect, cursor_rect: caret, should_interrupt_composition: false })
        });
    }
    if typed {
        view.anchor = None;
        view.wheel = 0.0;
        parser.screen_mut().set_scrollback(0);
    }

    // ---- paint
    let screen = parser.screen();
    let painter = ui.painter_at(rect);
    let scrolled = screen.scrollback();
    let sel = view.selection();
    let cursor = (scrolled == 0 && !screen.hide_cursor() && term.exit.is_none()).then(|| screen.cursor_position());
    let block = !matches!(
        screen.cursor_style(),
        vt100::CursorStyle::BlinkUnderline | vt100::CursorStyle::SteadyUnderline | vt100::CursorStyle::BlinkVerticalBar | vt100::CursorStyle::SteadyVerticalBar
    );
    let color_of = |c: vt100::Color, default: Color32| match c {
        vt100::Color::Default => default,
        vt100::Color::Idx(n) => termview::indexed(n, dark),
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
    };
    for row in 0..rows.min(screen.size().0.get()) {
        let y = origin.y + row as f32 * cell.y;
        // background runs and the text runs of this row
        let mut bg_run: Option<(u16, u16, Color32)> = None;
        let mut text_run: Option<(u16, String, Color32, bool)> = None;
        let flush_bg = |run: &mut Option<(u16, u16, Color32)>| {
            if let Some((a, b, c)) = run.take() {
                painter.rect_filled(Rect::from_min_size(Pos2::new(origin.x + a as f32 * cell.x, y), Vec2::new((b - a) as f32 * cell.x, cell.y)), 0.0, c);
            }
        };
        let flush_text = |run: &mut Option<(u16, String, Color32, bool)>| {
            if let Some((a, s, c, underline)) = run.take() {
                let pos = Pos2::new(origin.x + a as f32 * cell.x, y);
                painter.text(pos, egui::Align2::LEFT_TOP, &s, font.clone(), c);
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
                    Some((start, s, color, ul)) if *color == f && *ul == c.underline() && *start as usize + s.chars().count() == col as usize => s.push_str(ch),
                    _ => {
                        flush_text(&mut text_run);
                        text_run = Some((col, ch.to_string(), f, c.underline()));
                    }
                }
            } else {
                flush_text(&mut text_run);
                if ch != " " {
                    let pos = Pos2::new(origin.x + col as f32 * cell.x, y);
                    painter.text(pos, egui::Align2::LEFT_TOP, ch, font.clone(), f);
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
            if row >= a.0 && row <= b.0 {
                let from = if row == a.0 { a.1 } else { 0 };
                let to = if row == b.0 { b.1 } else { cols - 1 };
                painter.rect_filled(
                    Rect::from_min_size(Pos2::new(origin.x + from as f32 * cell.x, y), Vec2::new((to + 1 - from.min(to + 1)) as f32 * cell.x, cell.y)),
                    0.0,
                    selection,
                );
            }
        }
    }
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
        if !view.preedit.is_empty() {
            let galley = painter.layout_no_wrap(view.preedit.clone(), font.clone(), fg);
            let r = Rect::from_min_size(pos, galley.size());
            painter.rect_filled(r, 0.0, bg.lerp_to_gamma(fg, 0.12));
            painter.galley(pos, galley, fg);
            painter.line_segment([r.left_bottom(), r.right_bottom()], (1.0, fg));
        }
    }
    // a thin scrollbar while looking at history
    if scrolled > 0 {
        let total = (screen.scrollback_len() + rows as usize) as f32;
        let h = (rect.height() * rows as f32 / total).max(18.0);
        let top = rect.top() + (rect.height() - h) * (1.0 - scrolled as f32 / screen.scrollback_len().max(1) as f32);
        painter.rect_filled(Rect::from_min_size(Pos2::new(rect.right() - 6.0, top), Vec2::new(3.0, h)), 1.5, fg.gamma_multiply(0.3));
    }
    drop(parser);

    if let Some(code) = term.exit {
        let note = Rect::from_min_size(rect.right_top() + egui::vec2(-230.0, 6.0), Vec2::new(224.0, 26.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(note), |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(format!("exited ({code})")).weak());
                if ui.small_button(crate::i18n::tr("Restart")).clicked() {
                    out.push(Out::Restart);
                }
            });
        });
    }
    ui.data_mut(|d| d.insert_temp(state_id, view));
    out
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
}
