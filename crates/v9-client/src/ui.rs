//! The egui front end. Drawing code only collects [`Action`]s; they are applied after the
//! frame so state is never mutated while it is being iterated.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, Key, Margin, Modifiers, RichText};

use crate::attach;
use crate::devices;
use crate::i18n::{self, tr, trf};
use v9_core::acp::{self, ChoiceKind};
use crate::icons::{self, Icon};
use crate::model::{new_id, Connection, Event, Item, Project, State};
use crate::runtime::{Backend, Cmd, Out};
use crate::store;
use crate::terminal;
use crate::theme;

// ---------------------------------------------------------------- markdown-lite

/// The tabs of the right-hand pane.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Pane {
    Changes,
    Terminal,
    Browser,
    Simulator,
}

#[derive(Debug, PartialEq)]
pub enum Block {
    Heading(u8, String),
    Code(String),
    /// A bullet: its nesting level (two spaces per level), then the text.
    Bullet(usize, String),
    /// `1. text`: nesting level, the number as written, then the text.
    Numbered(usize, String, String),
    /// `> text`
    Quote(String),
    /// `---`
    Rule,
    /// A pipe table: its rows of cells (the divider row left out); the first row is the header
    /// when a divider followed it.
    Table(Vec<Vec<String>>, bool),
    Para(String),
}

/// The conversation view as the last frame left it.
struct ChatView {
    thread: String,
    offset: f32,
    content: f32,
    view: f32,
}

/// What the last frame of the conversation did, for the tests.
#[derive(Default, Debug, Clone, Copy, PartialEq)]
struct ChatStats {
    /// Items laid out for real.
    laid_out: usize,
    /// Messages left as a guessed gap.
    estimated: usize,
    /// Messages measured in the hidden scratch area.
    measured: usize,
}

/// How far beyond the visible part (in points) messages are still laid out for real.
const BAND: f32 = 400.0;
/// How many guessed messages are measured per frame while the conversation is at its end.
const MEASURE_PER_FRAME: usize = 12;

fn height_key(thread: &str, n: usize) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (thread, n).hash(&mut h);
    h.finish()
}

/// A guess at the height of a message that was never laid out, from its text: good enough to keep
/// the scroll bar sensible until the real height is measured.
fn estimate_height(item: &Item, col: f32) -> f32 {
    let lines = |s: &str, per_line: f32| -> f32 { s.lines().map(|l| (l.chars().count() as f32 / per_line).ceil().max(1.0)).sum::<f32>().max(1.0) };
    match item {
        Item::User(s) => lines(s, ((col * 0.82 - 28.0) / 8.0).max(12.0)) * 23.0 + 20.0 + 30.0,
        Item::Agent(s) => lines(s, (col / 8.0).max(12.0)) * 23.0 + 30.0,
        _ => 30.0,
    }
}

/// The height a message takes in the column, laid out in a hidden scratch area with the same
/// widgets and spacing as the real thing (nothing is drawn, and the view does not grow).
fn measure_item(ui: &mut egui::Ui, thread: &str, items: &[Item], n: usize, p: &theme::Palette, col: f32, undone: &std::collections::HashSet<String>) -> f32 {
    let start = ui.cursor().min;
    let mut m = ui.new_child(egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(start, egui::vec2(col, 100_000.0))).layout(egui::Layout::top_down(egui::Align::Min)).invisible());
    m.push_id(("measure", n), |ui| item_ui(ui, thread, &items[n], &mut Vec::new(), p, col, undone));
    let ends_reply = items.get(n + 1).is_none_or(|i| matches!(i, Item::User(_) | Item::Elapsed(_)));
    let has_bar = matches!(items[n], Item::User(_)) || (matches!(items[n], Item::Agent(_)) && ends_reply);
    if has_bar {
        let w = m.available_width();
        m.allocate_exact_size(egui::vec2(w, 26.0), egui::Sense::hover());
    }
    m.add_space(if has_bar { 4.0 } else if matches!(items[n], Item::Agent(_)) { 8.0 } else { 6.0 });
    m.cursor().top() - start.y
}

/// Whether the agent is asked, after a turn, for a title and a next-message suggestion right away:
/// for the thread on screen, and for a first turn (its title shows in the sidebar either way).
fn assist_now(on_screen: bool, first_turn: bool) -> bool {
    on_screen || first_turn
}

/// Splits agent text into the few block kinds the client renders. Inline markup is left
/// as written.
pub fn blocks(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut code: Option<Vec<&str>> = None;
    let mut para: Vec<&str> = Vec::new();
    let flush = |para: &mut Vec<&str>, out: &mut Vec<Block>| {
        if !para.is_empty() {
            out.push(Block::Para(para.join("\n")));
            para.clear();
        }
    };
    for line in text.lines() {
        if let Some(buf) = code.as_mut() {
            if line.trim_start().starts_with("```") {
                out.push(Block::Code(buf.join("\n")));
                code = None;
            } else {
                buf.push(line);
            }
            continue;
        }
        let t = line.trim_start();
        let level = ((line.len() - t.len()) / 2).min(4);
        if t.starts_with("```") {
            flush(&mut para, &mut out);
            code = Some(Vec::new());
        } else if let Some(h) = heading(t) {
            flush(&mut para, &mut out);
            out.push(h);
        } else if let Some(b) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
            flush(&mut para, &mut out);
            out.push(Block::Bullet(level, b.to_string()));
        } else if let Some((n, rest)) = numbered(t) {
            flush(&mut para, &mut out);
            out.push(Block::Numbered(level, n.to_string(), rest.to_string()));
        } else if let Some(q) = t.strip_prefix("> ").or_else(|| t.strip_prefix('>')) {
            flush(&mut para, &mut out);
            match out.last_mut() {
                Some(Block::Quote(s)) => {
                    s.push('\n');
                    s.push_str(q);
                }
                _ => out.push(Block::Quote(q.to_string())),
            }
        } else if t.starts_with('|') && t.trim_end().len() > 1 {
            flush(&mut para, &mut out);
            let cells: Vec<String> = t.trim().trim_start_matches('|').trim_end_matches('|').split('|').map(|c| c.trim().to_string()).collect();
            let divider = cells.iter().all(|c| !c.is_empty() && c.chars().all(|x| matches!(x, '-' | ':' | ' ')));
            match out.last_mut() {
                Some(Block::Table(rows, header)) => {
                    if divider {
                        *header = rows.len() == 1;
                    } else {
                        rows.push(cells);
                    }
                }
                _ if divider => {}
                _ => out.push(Block::Table(vec![cells], false)),
            }
        } else if is_rule(t) {
            flush(&mut para, &mut out);
            out.push(Block::Rule);
        } else if t.is_empty() {
            flush(&mut para, &mut out);
        } else {
            para.push(line);
        }
    }
    // an unterminated fence is still code: the reply may be mid-stream
    if let Some(buf) = code {
        out.push(Block::Code(buf.join("\n")));
    }
    flush(&mut para, &mut out);
    for b in out.iter_mut() {
        if let Block::Para(t) | Block::Bullet(_, t) | Block::Numbered(_, _, t) = b {
            if let Some(s) = bold_label(t) {
                *t = s;
            }
        }
    }
    bold_pseudo_headings(&mut out);
    out
}

/// A lead-in such as `原因：…`, `Fix: …` or `位置:…` at the start of a paragraph or list item:
/// the short label and its colon are drawn bold, as if written `**原因：**…`. The label must be
/// short, free of markup and punctuation, and followed by text; times (`10:30`), addresses
/// (`http://…`) and sentences with a colon in the middle are left alone.
fn bold_label(text: &str) -> Option<String> {
    let t = text.trim_start();
    if t.starts_with(['*', '`', '[', '>', '|']) {
        return None;
    }
    let (at, colon) = t.char_indices().take(26).find(|(_, c)| matches!(c, ':' | '：'))?;
    let (label, rest) = (&t[..at], &t[at + colon.len_utf8()..]);
    if rest.trim().is_empty() {
        return None;
    }
    let ascii = label.is_ascii();
    // ASCII colon: only before a space or CJK text, never inside `a:b`, `10:30` or `http://`
    if colon == ':' && rest.chars().next().is_some_and(|c| c.is_ascii() && !c.is_whitespace()) {
        return None;
    }
    let short = if ascii { label.chars().count() <= 24 && label.split_whitespace().count() <= 3 } else { label.chars().count() <= 12 };
    let clean = !label.trim().is_empty() && !label.chars().any(|c| matches!(c, '*' | '`' | '[' | ']' | '(' | ')' | '（' | '）' | ',' | '，' | '.' | '。' | ';' | '；' | '、' | '"' | '“' | '/' | '\\' | '=' | '<' | '>'));
    let numeric = label.chars().all(|c| c.is_ascii_digit() || c == ' ');
    (short && clean && !numeric).then(|| format!("**{label}{colon}**{rest}"))
}

/// Some agents write a section title as a plain short line above a list. Such a line (one line,
/// short, no closing punctuation, no markup of its own) followed by a list
/// is drawn bold, as if it had been written `**like this**`. Only lists count: a short line before
/// a table or code block is usually a lead-in sentence.
fn bold_pseudo_headings(out: &mut [Block]) {
    for i in 0..out.len().saturating_sub(1) {
        let next_is_body = matches!(out[i + 1], Block::Bullet(..) | Block::Numbered(..));
        if !next_is_body {
            continue;
        }
        if let Block::Para(t) = &mut out[i] {
            let s = t.trim();
            let ends_like_sentence = s.ends_with(['。', '.', '!', '！', '?', '？', ',', '，', ';', '；', '、', ')', '）', '"', '”']);
            if !s.is_empty() && !s.contains('\n') && s.chars().count() <= 30 && !ends_like_sentence && !s.contains(['*', '`', '[']) {
                *t = format!("**{}**", s.trim_end_matches([':', '：']));
            }
        }
    }
}

/// `---`, `***` or `___` on a line of its own.
fn is_rule(line: &str) -> bool {
    let t = line.trim();
    t.len() >= 3 && ['-', '*', '_'].iter().any(|c| t.chars().all(|x| x == *c))
}

/// `12. text` -> ("12", "text").
fn numbered(line: &str) -> Option<(&str, &str)> {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 3 {
        return None;
    }
    let rest = line[digits..].strip_prefix(". ")?;
    Some((&line[..digits], rest))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Style {
    Plain,
    Bold,
    Italic,
    Code,
    /// `[text](url)`: shown as the text, underlined.
    Link,
}

/// Splits one line of text into styled runs: `code`, **bold**, *italic*. A marker without a
/// partner stays literal, so half-streamed text never flickers into odd shapes.
pub fn inline(text: &str) -> Vec<(Style, String)> {
    inline_ex(text).into_iter().map(|(s, t, _)| (s, t)).collect()
}

/// `inline`, with the address of each link run (empty for the other runs).
pub(crate) fn inline_ex(text: &str) -> Vec<(Style, String, String)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<(Style, String, String)> = Vec::new();
    let mut plain = String::new();
    let mut i = 0;
    let find = |from: usize, pat: &[char]| -> Option<usize> { (from..chars.len().saturating_sub(pat.len() - 1)).find(|&j| chars[j..j + pat.len()] == *pat) };
    while i < chars.len() {
        if chars[i] == '[' {
            // [text](url)
            if let Some(close) = (i + 1..chars.len()).find(|&j| chars[j] == ']').filter(|&j| j > i + 1 && chars.get(j + 1) == Some(&'(')) {
                if let Some(end) = (close + 2..chars.len()).find(|&j| chars[j] == ')') {
                    // `![alt](path)`: the picture mark is not text
                    if plain.ends_with('!') {
                        plain.pop();
                    }
                    if !plain.is_empty() {
                        out.push((Style::Plain, std::mem::take(&mut plain), String::new()));
                    }
                    out.push((Style::Link, chars[i + 1..close].iter().collect(), chars[close + 2..end].iter().collect()));
                    i = end + 1;
                    continue;
                }
            }
        }
        let (marker, style): (&[char], Style) = if chars[i] == '`' {
            (&['`'], Style::Code)
        } else if chars[i..].starts_with(&['*', '*']) {
            (&['*', '*'], Style::Bold)
        } else if chars[i] == '*' {
            (&['*'], Style::Italic)
        } else {
            plain.push(chars[i]);
            i += 1;
            continue;
        };
        let start = i + marker.len();
        // the content must not start or end with a space, and must not be empty
        let end = find(start, marker).filter(|&e| e > start && !chars[start].is_whitespace() && !chars[e - 1].is_whitespace());
        match end {
            Some(e) => {
                if !plain.is_empty() {
                    out.push((Style::Plain, std::mem::take(&mut plain), String::new()));
                }
                out.push((style, chars[start..e].iter().collect(), String::new()));
                i = e + marker.len();
            }
            None => {
                plain.extend(marker);
                i = start;
            }
        }
    }
    if !plain.is_empty() {
        out.push((Style::Plain, plain, String::new()));
    }
    out
}

fn inline_label(ui: &mut egui::Ui, text: &str, p: &theme::Palette) {
    inline_label_ex(ui, text, p, false)
}

/// `inline_label`; with `all_bold` the plain runs are bold too (a heading).
fn inline_label_ex(ui: &mut egui::Ui, text: &str, p: &theme::Palette, all_bold: bool) {
    use egui::text::{LayoutJob, TextFormat};
    let body = egui::TextStyle::Body.resolve(ui.style());
    // conversation text: 15px on a 21px line, as in Claude
    let mut job = LayoutJob::default();
    let strong = if ui.visuals().dark_mode { Color32::WHITE } else { Color32::BLACK };
    // code runs get a background painted below, so keep their neighbours that far away
    let mut code_spans: Vec<(usize, usize)> = Vec::new();
    let mut link_spans: Vec<(usize, usize, String)> = Vec::new();
    let mut chars_so_far = 0usize;
    let mut after_code = false;
    for (i, (style, run, url)) in inline_ex(text).into_iter().enumerate() {
        let style = if all_bold && style == Style::Plain { Style::Bold } else { style };
        let gap = match (style == Style::Code, after_code) {
            (true, _) if i > 0 => 5.0,
            (false, true) => 5.0,
            _ => 0.0,
        };
        after_code = style == Style::Code;
        let fmt = match style {
            Style::Plain => TextFormat::simple(body.clone(), p.text),
            Style::Bold => TextFormat::simple(bold_font(body.size), strong),
            Style::Italic => TextFormat { italics: true, ..TextFormat::simple(body.clone(), p.text) },
            Style::Code => TextFormat::simple(egui::FontId::monospace(12.5), p.text),
            // no underline: it was drawn run by run, so it broke at every change of font (Chinese next to Latin) and ran on under spaces
            Style::Link => TextFormat::simple(body.clone(), p.link),
        };
        let fmt = TextFormat { line_height: Some(21.0), valign: egui::Align::Center, ..fmt };
        let n = run.chars().count();
        if style == Style::Code {
            code_spans.push((chars_so_far, chars_so_far + n));
        }
        if style == Style::Link {
            link_spans.push((chars_so_far, chars_so_far + n, url));
        }
        chars_so_far += n;
        job.append(&run, gap, fmt);
    }
    let (pos, galley, resp) = egui::Label::new(job).wrap().layout_in_ui(ui);
    // links: a pointing hand over them and an underline under the whole link, a click opens web
    // addresses and files (those of the agent's computer are brought over first)
    let mut hovered_link: Option<(usize, usize)> = None;
    if !link_spans.is_empty() && resp.hovered() {
        if let Some(at) = ui.input(|i| i.pointer.hover_pos()) {
            // Hit the glyph itself, including the right half of a link's last letter.
            let mut start = 0;
            for row in &galley.rows {
                let local = at - pos - row.pos.to_vec2();
                if (0.0..row.size.y).contains(&local.y) {
                    if let Some(offset) = row.glyphs.iter().position(|g| (g.pos.x..g.pos.x + g.advance_width).contains(&local.x)) {
                        let index = start + offset;
                        if let Some((a, b, url)) = link_spans.iter().find(|(a, b, url)| !url.is_empty() && (*a..*b).contains(&index)) {
                            hovered_link = Some((*a, *b));
                            if ui.input(|i| i.pointer.primary_clicked()) {
                                if !document::follow(ui, url) {
                                    open_link(ui.ctx(), url);
                                }
                            }
                        }
                    }
                    break;
                }
                start += row.glyphs.len() + usize::from(row.ends_with_newline);
            }
        }
    }
    if let Some((a, b)) = hovered_link {
        let mut index = 0usize;
        for row in &galley.rows {
            let mut span: Option<(f32, f32, f32)> = None;
            for g in &row.glyphs {
                if index >= a && index < b {
                    let (l, r) = (g.pos.x, g.pos.x + g.advance_width);
                    match &mut span {
                        Some((_, right, _)) => *right = r,
                        None => span = Some((l, r, g.pos.y)),
                    }
                }
                index += 1;
            }
            // one line under the link's part of the row, whatever fonts its letters are in
            if let Some((l, r, _)) = span {
                // near the bottom of the row: the glyphs' own baselines differ between the fonts
                let y = pos.y + row.pos.y + row.size.y - 2.5;
                ui.painter().line_segment([egui::pos2(pos.x + row.pos.x + l, y), egui::pos2(pos.x + row.pos.x + r, y)], egui::Stroke::new(1.0, p.link));
            }
        }
    }
    if ui.is_rect_visible(resp.rect) {
        // the background is drawn here, not by the text, so it can sit around what you see
        // (the middle of the lower-case letters) instead of around the font's full height
        let mut index = 0usize;
        for row in &galley.rows {
            let mut span: Option<(f32, f32, f32)> = None; // left, right, baseline
            let flush = |span: &mut Option<(f32, f32, f32)>| {
                if let Some((l, r, base)) = span.take() {
                    let mid = pos.y + row.pos.y + base - 4.6;
                    let rect = egui::Rect::from_min_max(egui::pos2(pos.x + row.pos.x + l - 3.0, mid - 10.0), egui::pos2(pos.x + row.pos.x + r + 3.0, mid + 10.0));
                    ui.painter().rect_filled(rect, 5.0, p.code);
                }
            };
            for g in &row.glyphs {
                let code = code_spans.iter().any(|&(a, b)| index >= a && index < b);
                index += 1;
                if code {
                    let (l, r) = (g.pos.x, g.pos.x + g.advance_width);
                    match &mut span {
                        Some((_, right, _)) => *right = r,
                        None => span = Some((l, r, g.pos.y)),
                    }
                } else {
                    flush(&mut span);
                }
            }
            flush(&mut span);
        }
        if ui.style().interaction.selectable_labels {
            egui::text_selection::LabelSelectionState::label_text_selection(ui, &resp, pos, galley, p.text, egui::Stroke::NONE);
        } else {
            ui.painter().galley(pos, galley, p.text);
        }
        // Selectable labels set the text cursor while painting.
        if hovered_link.is_some() {
            ui.set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }
}

fn heading(line: &str) -> Option<Block> {
    let level = line.bytes().take_while(|b| *b == b'#').count();
    let rest = line[level..].strip_prefix(' ')?;
    (1..=6).contains(&level).then(|| Block::Heading(level as u8, rest.trim().to_string()))
}

/// Agent text as laid out blocks: 8px between blocks, 3px between list items, lists with a
/// hanging indent so wrapped lines stay under their text.
fn cached_blocks(text: &str) -> std::rc::Rc<Vec<Block>> {
    use std::hash::{Hash, Hasher};
    thread_local! {
        static CACHE: std::cell::RefCell<HashMap<u64, std::rc::Rc<Vec<Block>>>> = Default::default();
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    let key = h.finish();
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if let Some(b) = c.get(&key) {
            return b.clone();
        }
        if c.len() > 512 {
            c.clear();
        }
        let b = std::rc::Rc::new(blocks(text));
        c.insert(key, b.clone());
        b
    })
}

fn markdown(ui: &mut egui::Ui, text: &str) {
    let p = theme::pal(ui);
    let mut prev: Option<bool> = None; // whether the block before was a list item
    let parsed = cached_blocks(text);
    // the gaps below are the whole spacing: none is added on top of them
    let saved_gap = std::mem::replace(&mut ui.spacing_mut().item_spacing.y, 0.0);
    for block in parsed.iter() {
        let item = matches!(block, Block::Bullet(..) | Block::Numbered(..));
        if let Some(was_item) = prev {
            // a list item next to its neighbour 4, a list under its lead-in line 8, other blocks 12
            ui.add_space(if was_item && item { 4.0 } else if item { 8.0 } else if matches!(block, Block::Heading(..)) { 16.0 } else { 12.0 });
        }
        prev = Some(item);
        match block {
            Block::Heading(_, t) => {
                // body size, bold: the level only decides how much room it gets above
                inline_label_ex(ui, t, &p, true);
            }
            Block::Code(c) => code_block(ui, &c, &p),
            Block::Bullet(level, t) => list_item(ui, *level, if *level == 0 { "•" } else { "–" }, &t, &p),
            Block::Numbered(level, n, t) => list_item(ui, *level, &format!("{n}."), &t, &p),
            Block::Quote(t) => {
                let top = ui.cursor().top();
                let r = ui.horizontal_top(|ui| {
                    ui.add_space(14.0);
                    ui.vertical(|ui| inline_label(ui, &t, &p));
                });
                let bar = egui::Rect::from_min_max(egui::pos2(r.response.rect.left() + 2.0, top), egui::pos2(r.response.rect.left() + 5.0, r.response.rect.bottom()));
                ui.painter().rect_filled(bar, 2.0, p.line);
            }
            Block::Rule => {
                ui.add_space(2.0);
                let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
                ui.painter().rect_filled(rect, 0.0, p.line);
                ui.add_space(2.0);
            }
            Block::Table(rows, header) => table(ui, rows, *header, &p),
            Block::Para(t) => inline_label(ui, &t, &p),
        }
    }
    ui.spacing_mut().item_spacing.y = saved_gap;
}

/// A pipe table, as Claude Code draws it: no frame, columns spread over the width in proportion
/// to their text, a bold header and a thin rule under every row.
fn table(ui: &mut egui::Ui, rows: &[Vec<String>], header: bool, p: &theme::Palette) {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    if cols == 0 {
        return;
    }
    // each column's share: its longest cell, kept between 6 and 40 characters
    let weight: Vec<f32> = (0..cols).map(|c| rows.iter().filter_map(|r| r.get(c)).map(|t| inline(t).iter().map(|(_, s)| s.chars().count()).sum::<usize>()).max().unwrap_or(1).clamp(6, 40) as f32).collect();
    let total: f32 = weight.iter().sum();
    let width = ui.available_width();
    let widths: Vec<f32> = weight.iter().map(|w| (width * w / total).max(60.0)).collect();
    let saved = ui.spacing().item_spacing;
    ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
    for (r, row) in rows.iter().enumerate() {
        let top = ui.cursor().top();
        let mut bottom = top;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
            for (c, w) in widths.iter().enumerate() {
                let cell = row.get(c).map(String::as_str).unwrap_or("");
                let shown = if header && r == 0 && !cell.is_empty() { format!("**{cell}**") } else { cell.to_string() };
                let out = ui.allocate_ui_with_layout(egui::vec2(*w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.set_width(*w - 12.0);
                    ui.add_space(8.0);
                    inline_label(ui, &shown, p);
                    ui.add_space(8.0);
                });
                bottom = bottom.max(out.response.rect.bottom());
            }
        });
        let left = ui.min_rect().left();
        ui.painter().line_segment([egui::pos2(left, bottom), egui::pos2(left + width, bottom)], egui::Stroke::new(1.0, p.line));
    }
    ui.spacing_mut().item_spacing = saved;
}

/// One list item: the marker in its own column, the text wrapping beside it.
fn list_item(ui: &mut egui::Ui, level: usize, marker: &str, text: &str, p: &theme::Palette) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        ui.add_space(6.0 + level as f32 * 20.0);
        let w = if marker.len() > 2 { 26.0 } else { 18.0 };
        ui.allocate_ui_with_layout(egui::vec2(w, 22.0), egui::Layout::right_to_left(egui::Align::TOP), |ui| {
            ui.add_space(6.0);
            if marker == "•" {
                ui.label(RichText::new(marker).size(17.0).color(p.text));
            } else {
                ui.label(RichText::new(marker).color(p.weak));
            }
        });
        ui.vertical(|ui| inline_label(ui, text, p));
    });
}

/// The text of agent markdown without its markup: what "Copy message" puts on the clipboard.
pub fn plain_text(md: &str) -> String {
    let runs = |t: &str| inline(t).into_iter().map(|(_, s)| s).collect::<String>();
    blocks(md)
        .into_iter()
        .map(|b| match b {
            Block::Heading(_, t) | Block::Para(t) | Block::Quote(t) => runs(&t),
            Block::Code(c) => c,
            Block::Bullet(l, t) => format!("{}• {}", "  ".repeat(l), runs(&t)),
            Block::Numbered(l, n, t) => format!("{}{n}. {}", "  ".repeat(l), runs(&t)),
            Block::Rule => "---".to_string(),
            Block::Table(rows, _) => rows.iter().map(|r| r.iter().map(|c| runs(c)).collect::<Vec<_>>().join("\t")).collect::<Vec<_>>().join("\n"),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A code block with a Copy button that says tr("Copied") for a moment.
fn code_block(ui: &mut egui::Ui, code: &str, p: &theme::Palette) {
    let frame = egui::Frame::new().fill(p.code).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(10).inner_margin(Margin { left: 12, right: 40, top: 10, bottom: 10 });
    let shown = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add(egui::Label::new(RichText::new(code).monospace()).wrap());
    });
    // the copy button floats in the top right corner, so the code starts at the top
    let key = ui.make_persistent_id(("copied", code));
    let now = ui.input(|i| i.time);
    let recent = ui.ctx().data(|d| d.get_temp::<f64>(key)).is_some_and(|t| now - t < 1.5);
    let spot = egui::Rect::from_min_size(shown.response.rect.right_top() + egui::vec2(-36.0, 6.0), egui::vec2(30.0, 30.0));
    // a child ui, so the parent's cursor stays below the block
    let mut floating = ui.new_child(egui::UiBuilder::new().max_rect(spot));
    let copy = icons::button(&mut floating, if recent { Icon::Check } else { Icon::Copy }, if recent { tr("Copied") } else { tr("Copy code") }, false, p);
    if copy.clicked() {
        ui.ctx().copy_text(code.to_string());
        ui.ctx().data_mut(|d| d.insert_temp(key, now));
        ui.ctx().request_repaint_after(Duration::from_millis(1600));
    }
}

// ---------------------------------------------------------------- app

enum Action {
    NewThread,
    NewThreadIn(Option<String>),
    PinProject(String),
    EditProject(String),
    RevealProject(String),
    RemoveProject(String),
    Select(String),
    Send(String),
    Stop(String),
    /// Changes the permission mode or the model of a thread's session.
    SetChoice { thread: String, kind: v9_core::acp::ChoiceKind, via: v9_core::acp::Via, value: String },
    Answer { thread: String, req: String, option: Option<String>, label: String },
    DeleteThread(String),
    ToggleChanges,
    TogglePane,
    OpenTab(Pane),
    CloseTab(Pane),
    /// Send from the start page: a new thread, then its first message.
    StartThread,
    ToggleTerminal,
    ToggleBrowser,
    TogglePaneMax,
    TermInput { thread: String, id: String, data: Vec<u8> },
    TermResize { thread: String, id: String, cols: u16, rows: u16 },
    TermRestart(String, String),
    /// Another shell, in a tab of its own.
    NewTerminal(String),
    SelectTerm(String, String),
    CloseTerm(String, String),
    RefreshDiff,
    Compare(Compare),
    /// Opens the Changes panel on what one turn changed.
    ShowChanges(String),
    /// One file of a turn's changes: the side pane shows just its diff.
    ShowFile { checkpoint: String, path: String },
    ClearFocus,
    Checkpoint(String),
    AskRestore { thread: String, id: String, label: String },
    ConfirmRestore,
    CancelRestore,
    /// Starts a new thread from a message of this one.
    Fork { thread: String, index: usize },
    /// Takes a message and what follows out of the conversation.
    Rewind { thread: String, index: usize },
    /// Continue this thread with another configured agent.
    SwitchAgent { thread: String, connection: String },
    /// Quotes a message in the box.
    AttachMessage(String),
    /// Sends the edited text of an earlier message in its place.
    EditSend { thread: String, index: usize, text: String, pics: Vec<String> },
    /// Marks (or unmarks) a model as drawing on paid usage credits.
    SetCreditModel { value: String, name: String, on: bool },
}

/// Developer aid: `V9_SNAPSHOT=out.ppm` drives a scripted session (open the first thread, send
/// `V9_DEMO_PROMPT`, open both panels, type into the shell) and saves a screenshot of the window.
struct Demo {
    out: PathBuf,
    prompts: Vec<String>,
    sent: usize,
    frame: u32,
    typed: bool,
    asked: bool,
}

impl Demo {
    fn from_env() -> Option<Demo> {
        let out = std::env::var_os("V9_SNAPSHOT")?.into();
        let prompts = std::env::var("V9_DEMO_PROMPT").unwrap_or_else(|_| "echo:hello".into()).split('|').map(String::from).collect();
        Some(Demo { out, prompts, sent: 0, frame: 0, typed: false, asked: false })
    }
}

/// What the Changes panel compares the working tree against.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Compare {
    /// The checkpoint taken before the latest prompt: "what the agent did this turn".
    #[default]
    Latest,
    Head,
    Checkpoint(String),
}

/// The right-click menu of one message.
struct CtxMenu {
    pos: egui::Pos2,
    thread: String,
    /// The item in the thread, and whether it is the user's own message.
    index: usize,
    user: bool,
    /// The message without markup, and as written.
    plain: String,
    markdown: String,
    /// Some of its text was selected when the menu opened (and went to the clipboard).
    selection: bool,
}

/// An image pasted into the composer, waiting to be sent with the message.
struct Pasted {
    /// The picture, prepared on its own thread (see `attach::Pending`).
    pending: attach::Pending,
    /// The preview as a texture, made when the thread is done.
    thumb: Option<egui::TextureHandle>,
    size: [usize; 2],
}

impl Pasted {
    /// Starts preparing pixels already in hand.
    fn from_pixels(img: Arc<egui::ColorImage>) -> Pasted {
        let size = img.size;
        Pasted { pending: attach::Pending::spawn(move || attach::prepare(&img)), thumb: None, size }
    }

    /// Starts reading and preparing a picture file.
    fn from_file(path: std::path::PathBuf) -> Pasted {
        Pasted { pending: attach::Pending::spawn(move || attach::prepare(&attach::decode_file(&path)?)), thumb: None, size: [64, 64] }
    }

    /// Picks up the finished preview as a texture; false while the picture is still being prepared.
    fn poll(&mut self, ctx: &egui::Context) -> Option<Result<(), String>> {
        if self.thumb.is_some() {
            return Some(Ok(()));
        }
        let got = self.pending.peek(|r| r.as_ref().map(|r| (r.preview.clone(), r.size)).map_err(Clone::clone))?;
        Some(got.map(|(preview, size)| {
            self.thumb = Some(ctx.load_texture("added-image", preview, egui::TextureOptions::LINEAR));
            self.size = size;
        }))
    }
}

/// A message held back while the agent is busy.
type Queued = (String, Vec<Pasted>);

#[derive(Default)]
struct Draft {
    text: String,
    /// Images pasted into the box, sent with the next message.
    images: Vec<Pasted>,
    /// Project files put in the box (chips above the text); their paths lead the next message.
    files: Vec<PathBuf>,
    search: String,
    new_connection: Option<String>,
    new_project: Option<String>,
    /// What is typed in the project menu's search box.
    project_search: String,
}

// ACP delivers these prompts as ordinary streamed agent text.
fn choice_prompt(text: &str) -> Option<(&str, Vec<&str>)> {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let title = lines.next()?.trim_matches('*').trim();
    if !title.ends_with(['?', '？']) || title.len() > 500 {
        return None;
    }
    let mut options = Vec::new();
    for line in lines {
        let body = ["- ", "* ", "• ", "+ "].iter().find_map(|prefix| line.strip_prefix(prefix))
            .or_else(|| {
                let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
                if rest == line { return None; }
                rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")).or_else(|| rest.strip_prefix('、'))
            })?.trim().trim_matches('*').trim();
        if body.is_empty() || body.len() > 600 || options.len() >= 10 || options.contains(&body) {
            return None;
        }
        options.push(body);
    }
    (options.len() >= 2).then_some((title, options))
}

struct LiveQuestion {
    title: String,
    options: Vec<String>,
    reply: tokio::sync::oneshot::Sender<String>,
}

pub struct App {
    /// A newer release on GitHub, once the background check finds one.
    update: crate::update::Shared,
    state: State,
    backend: Backend,
    path: PathBuf,
    draft: Draft,
    settings_open: bool,
    /// Which page of the settings window is showing (index into `SETTINGS_PAGES`).
    settings_page: usize,
    settings_search: String,
    probes: std::collections::HashMap<String, String>,
    add_connection: Connection,
    /// The connection the form is changing, when it is not adding one.
    editing_connection: Option<String>,
    /// What the form's address and token (the key) turned up when asked which agents the proxy has.
    sniffed: Option<(String, Sniff)>,
    /// The key last typed and when, so a request goes out once typing pauses.
    sniff_due: Option<(String, Instant)>,
    adding_project: bool,
    /// The project the dialog is changing, when it is not creating one.
    editing_project: Option<String>,
    add_project: Project,
    /// Folders picked in the add-project dialog (several can be added at once).
    add_paths: Vec<String>,
    dirty: bool,
    last_save: Instant,
    scroll_down: bool,
    /// Set by the jump-to-latest button: scroll to the end on the next frame.
    jump_bottom: bool,
    /// When each running thread started its turn, for the elapsed-time line.
    busy_since: HashMap<String, Instant>,
    /// Why the last pasted image was refused, shown in the box until the next paste.
    paste_error: Option<String>,
    /// The message box shows more than one line (or pictures): it opens up (see `composer`).
    composer_multi: bool,
    voice: crate::voice::Voice,
    /// Whisper language code for dictation; empty detects it.
    voice_lang: String,
    /// The waveform button was used: send when the text arrives.
    voice_send: bool,
    voice_error: Option<String>,
    voice_fetching: bool,
    /// Microphones found the last time the menu was opened.
    voice_devices: Vec<String>,
    /// The current recording was started by pressing the button (hold to record), so letting go ends it.
    voice_held: bool,
    /// The right-click menu of a message, while it is open.
    ctx_menu: Option<CtxMenu>,
    /// A sent message being edited: its thread, its item, the text so far.
    editing: Option<(String, usize, String, Vec<String>)>,
    /// Where the conversation is on screen, and a right-click in it that was kept from egui (so the
    /// selected text stays selected) for the message menu.
    chat_rect: Option<egui::Rect>,
    /// The sidebar can be folded away from the top bar.
    sidebar_open: bool,
    /// Window layout rules: the sidebar's width last frame (and a counter that renews its saved
    /// width when it is folded by dragging), the side pane's width, its slide-in progress (0..1),
    /// how much the window was widened to make room for it, and the window width it grows from.
    side_w: f32,
    side_gen: u32,
    pane_w: f32,
    pane_t: f32,
    prev_pane_open: bool,
    last_screen_w: f32,
    code_w: f32,
    explorer_folded: bool,
    side_auto_folded: bool,
    last_min_w: f32,
    /// Threads visited, for the back and forward buttons: the list, where we are in it, the thread
    /// seen last frame, and whether the change came from the buttons themselves.
    nav: Vec<String>,
    nav_pos: usize,
    nav_last: Option<String>,
    nav_moving: bool,
    secondary_pos: Option<egui::Pos2>,
    /// Code mode: the explorer and the editor tabs.
    code: crate::code::CodeView,
    scm: crate::scm::Scm,
    /// Where the composer box was drawn last frame: the + menu opens above it.
    box_rect: Option<egui::Rect>,
    /// Height of the floating message box with its status line (it covers the end of the conversation).
    composer_h: f32,
    /// Measured height of each laid-out message (keyed by thread, index, width and length), so
    /// messages far off screen are skipped instead of laid out again every frame.
    heights: HashMap<u64, (usize, f32, f32)>,
    /// What the conversation showed last frame: whether it was at the end decides how unmeasured
    /// messages far above are treated.
    chat_view: Option<ChatView>,
    /// Whether messages never laid out are given a guessed height while far off screen.
    estimate_cold: bool,
    chat_stats: ChatStats,
    /// A picture from the message box shown large over the window.
    viewing: Option<egui::TextureHandle>,
    /// Threads whose agent the app has already tried to start by itself.
    started: std::collections::HashSet<String>,
    /// Threads whose connection dropped: the attempt about to be made and when.
    reconnect: HashMap<String, (u32, Instant)>,
    /// Threads whose reconnecting ran out of tries, and when: said above the box for a while.
    gave_up: HashMap<String, Instant>,
    /// The error line above the box as it was last seen, and since when (it goes away by itself).
    notice_seen: Option<(String, Instant)>,
    /// Put the cursor in the message box on the next frame.
    focus_box: bool,
    /// Messages typed while a thread is busy; each is sent when the turn ends.
    queue: HashMap<String, Vec<Queued>>,
    pending_notices: HashMap<String, (String, Instant)>,
    notice_clicks: (std::sync::mpsc::Sender<String>, std::sync::mpsc::Receiver<String>),
    questions: HashMap<String, (String, Instant)>,
    live_questions: HashMap<String, std::collections::VecDeque<LiveQuestion>>,
    demo: Option<Demo>,
    /// The right-hand pane is shown (its tabs keep their state while it is hidden).
    pane_open: bool,
    /// The side pane fills the window, the session hidden.
    pane_max: bool,
    /// Which tabs are open, and which one is in front.
    changes_open: bool,
    terminal_open: bool,
    browser_open: bool,
    sim_open: bool,
    /// The browser's address box while it is being edited, and the pictures the two device tabs show.
    browser_url: String,
    dev_tex: [Option<(u64, egui::TextureHandle)>; 2],
    /// Where a drag on the simulator picture started.
    sim_drag: Option<egui::Pos2>,
    active: Pane,
    compare: Compare,
    /// The one file the Changes tab shows, when it was opened from a file row.
    focus_file: Option<String>,
    want_diff: bool,
    confirm_restore: Option<(String, String, String)>,
    /// Turns whose changes were undone from the conversation (checkpoint ids).
    undone: std::collections::HashSet<String>,
}

impl App {
    pub fn new(ctx: egui::Context, path: PathBuf) -> App {
        let state = store::load(&path);
        Self::from_state(ctx, path, state)
    }

    pub fn from_state(ctx: egui::Context, path: PathBuf, state: State) -> App {
        let repaint = {
            let ctx = ctx.clone();
            Arc::new(move || ctx.request_repaint())
        };
        crate::local::set_agent_terminal(state.agent_terminal);
        crate::local::set_agent_app(state.agent_app);
        crate::local::set_agent_http(state.agent_http);
        let voice_lang = state.voice_lang.clone();
        i18n::apply(&state.language);
        if !state.theme.is_empty() {
            apply_theme(&ctx, &state.theme);
        }
        App {
            update: crate::update::spawn(repaint.clone()),
            settings_open: state.connections.is_empty(),
            settings_page: 0,
            settings_search: String::new(),
            state,
            backend: Backend::start(repaint),
            path,
            draft: Draft::default(),
            probes: Default::default(),
            add_connection: Connection::default(),
            editing_connection: None,
            sniffed: None,
            sniff_due: None,
            adding_project: false,
            editing_project: None,
            add_project: Project::default(),
            add_paths: Vec::new(),
            dirty: false,
            last_save: Instant::now(),
            scroll_down: false,
            jump_bottom: false,
            busy_since: HashMap::new(),
            paste_error: None,
            composer_multi: false,
            voice: Default::default(),
            voice_lang,
            voice_send: false,
            voice_error: None,
            voice_fetching: false,
            voice_devices: Vec::new(),
            voice_held: false,
            ctx_menu: None,
            editing: None,
            chat_rect: None,
            sidebar_open: true,
            side_w: 310.0,
            side_gen: 0,
            pane_w: 480.0,
            pane_t: 0.0,
            prev_pane_open: false,
            last_screen_w: 0.0,
            code_w: 300.0,
            explorer_folded: false,
            side_auto_folded: false,
            last_min_w: 0.0,
            nav: Vec::new(),
            nav_pos: 0,
            nav_last: None,
            nav_moving: false,
            secondary_pos: None,
            scm: crate::scm::Scm::default(),
            code: {
                // developer aid: V9_DEMO_CODE=<file> starts in code mode with that file open
                let mut v = crate::code::CodeView::default();
                if let Some(f) = std::env::var_os("V9_DEMO_CODE") {
                    v.open(std::path::Path::new(&f));
                }
                if let Ok(q) = std::env::var("V9_DEMO_FIND") {
                    v.demo(&q, &[(5, 9), (62, 66)]);
                }
                v
            },
            box_rect: None,
            composer_h: 90.0,
            heights: HashMap::new(),
            chat_view: None,
            estimate_cold: true,
            chat_stats: ChatStats::default(),
            viewing: None,
            started: Default::default(),
            reconnect: HashMap::new(),
            gave_up: HashMap::new(),
            notice_seen: None,
            focus_box: false,
            queue: HashMap::new(),
            pending_notices: HashMap::new(),
            notice_clicks: std::sync::mpsc::channel(),
            questions: HashMap::new(),
            live_questions: HashMap::new(),
            demo: Demo::from_env(),
            pane_open: false,
            pane_max: false,
            changes_open: false,
            terminal_open: false,
            browser_open: false,
            sim_open: false,
            browser_url: String::new(),
            dev_tex: [None, None],
            sim_drag: None,
            active: Pane::Changes,
            compare: Compare::default(),
            focus_file: None,
            want_diff: false,
            confirm_restore: None,
            undone: Default::default(),
        }
    }

    /// Tells the backend which terminal the user is looking at, so an agent reading "the terminal"
    /// reads that one.
    fn sync_panel_front(&self) {
        let Some(id) = self.state.selected.as_deref() else { return };
        let front = self.state.thread(id).filter(|_| self.pane_open && self.terminal_open && self.active == Pane::Terminal).and_then(|t| {
            t.active_term.clone().filter(|a| t.terminals.iter().any(|x| x.id == *a)).or_else(|| t.terminals.last().map(|x| x.id.clone()))
        });
        crate::local::set_panel_front(id, front);
    }

    fn drain(&mut self, ctx: &egui::Context, background: bool) {
        if !background {
            self.pending_notices.clear();
        }
        self.sync_panel_front();
        for (thread, path) in std::mem::take(&mut *FETCH_QUEUE.lock().unwrap()) {
            self.backend.send(Cmd::Fetch { thread, path });
        }
        self.backend.set_focus(self.state.selected.as_deref());
        while let Ok(out) = self.backend.out.try_recv() {
            self.dirty = true;
            // only what happens in the thread on screen moves its scroll position
            self.scroll_down |= match &out {
                Out::Event(e) => self.state.selected.as_deref() == Some(e.thread()),
                _ => true,
            };
            match out {
                Out::Question { thread, question, options, reply } => {
                    if self.state.thread(&thread).is_some_and(|t| t.busy) {
                        self.questions.remove(&thread);
                        self.live_questions.entry(thread).or_default().push_back(LiveQuestion { title: question, options, reply });
                    }
                }
                Out::Event(e) => {
                    if let Event::Done { thread, .. } | Event::Closed { thread } = &e {
                        self.live_questions.remove(thread);
                    }
                    let refresh = match &e {
                        Event::Done { thread, .. } | Event::CheckpointCreated { thread, .. } | Event::Restored { thread, .. } => {
                            self.state.selected.as_deref() == Some(thread.as_str())
                        }
                        _ => false,
                    };
                    self.want_diff |= refresh && self.changes_open;
                    match &e {
                        Event::Fetched { thread, path, result } => fetch_done(thread, path, result),
                        Event::AgentUi { thread, id, op, args } => {
                            let result = self.run_agent_op(thread, op, args);
                            crate::appctl::reply(*id, result);
                        }
                        // an agent uses the terminal: open the panel so the user sees it
                        Event::TermReveal { thread } if self.state.selected.as_deref() == Some(thread.as_str()) => {
                            self.show_tab(Pane::Terminal);
                        }
                        // a live connection that ends by itself is brought back
                        Event::Closed { thread } if self.state.thread(thread).is_some_and(|t| t.live || t.connecting) => {
                            self.reconnect.insert(thread.clone(), (1, Instant::now() + backoff(1)));
                        }
                        Event::OpenFailed { thread, .. } => {
                            if let Some(&(n, _)) = self.reconnect.get(thread) {
                                if n >= RECONNECT_TRIES {
                                    // say so, but keep trying slowly: a proxy that restarts or a laptop
                                    // that wakes without network comes back after more than a minute
                                    self.gave_up.insert(thread.clone(), Instant::now());
                                    self.reconnect.insert(thread.clone(), (n, Instant::now() + backoff(n + 1)));
                                } else {
                                    self.reconnect.insert(thread.clone(), (n + 1, Instant::now() + backoff(n + 1)));
                                }
                            }
                        }
                        Event::Opened { thread, .. } => {
                            self.reconnect.remove(thread);
                            self.gave_up.remove(thread);
                        }
                        _ => {}
                    }
                    let finished = match &e {
                        Event::Done { thread, result: Ok(reason) } if reason != "cancelled" => Some(thread.clone()),
                        _ => None,
                    };
                    if let Event::Completion { id, text, .. } = &e {
                        self.code.completion_arrived(*id, text.clone());
                    }
                    let incoming = match &e {
                        Event::Update { thread, update: acp::Update::AgentText(_) } => Some(thread.clone()),
                        Event::Closed { thread } | Event::Done { thread, result: Err(_) } => {
                            self.questions.remove(thread);
                            None
                        }
                        Event::Done { thread, result: Ok(reason) } if reason == "cancelled" => {
                            self.questions.remove(thread);
                            None
                        }
                        _ => None,
                    };
                    let suggestion = match &e {
                        Event::Assist { notice: Some(key), next, .. } => self.pending_notices.remove(key)
                            .map(|(id, _)| (id, next.clone())),
                        _ => None,
                    };
                    self.state.apply(e);
                    if let Some((id, next)) = suggestion {
                        self.notify_turn_finished(ctx, &id, next.as_deref());
                    }
                    if let Some(id) = incoming {
                        if let Some(Item::Agent(text)) = self.state.thread(&id).and_then(|t| t.items.last()) {
                            if text.len() <= 7000 && choice_prompt(text).is_some() {
                                self.questions.insert(id, (text.clone(), Instant::now()));
                            } else if self.questions.get(&id).is_some_and(|(old, _)| text.starts_with(old)) {
                                self.questions.remove(&id);
                            }
                        }
                    }
                    if let Some(id) = finished {
                        let notice = background.then(new_id);
                        if let Some(key) = &notice {
                            self.pending_notices.insert(key.clone(), (id.clone(), Instant::now() + Duration::from_secs(8)));
                        }
                        self.assist(&id, notice);
                    }
                }
                Out::Agents { key, result } => {
                    if self.sniffed.as_ref().is_some_and(|(k, _)| *k == key) {
                        self.sniffed = Some((key, match result {
                            Ok((names, default)) => Sniff::Found(names, default),
                            Err(e) => Sniff::Failed(e),
                        }));
                    }
                }
                Out::Probe { connection, result } => {
                    self.probes.insert(connection, result.map(|r| format!("Connected: {r}")).unwrap_or_else(|e| format!("Failed: {e}")));
                }
            }
        }
        let now = Instant::now();
        let mut expired = Vec::new();
        self.pending_notices.retain(|_, (id, deadline)| {
            if *deadline <= now {
                expired.push(id.clone());
                return false;
            }
            ctx.request_repaint_after(*deadline - now);
            true
        });
        for id in expired {
            self.notify_turn_finished(ctx, &id, None);
        }
    }

    fn open_notice(&mut self, ctx: &egui::Context, id: String) {
        let Some(thread) = self.state.thread(&id) else { return };
        if let Some(project) = thread.project.clone().filter(|p| self.state.project(p).is_some()) {
            self.code.project = Some(project);
        }
        self.code.file_front = false;
        self.state.code_mode = false;
        self.state.scm_mode = false;
        self.settings_open = false;
        self.pane_max = false;
        self.apply(Action::Select(id));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn notify_turn_finished(&self, ctx: &egui::Context, id: &str, next: Option<&str>) {
        let Some(thread) = self.state.thread(id) else { return };
        let title: String = thread.title.lines().next().unwrap_or_default().chars().take(80).collect();
        let summary = if title.is_empty() { format!("V9 Code · {}", tr("Response ready")) } else { title };
        let body = match next.map(str::trim).filter(|s| !s.is_empty()) {
            Some(text) => trf("Next step: {}", &[&text.chars().take(120).collect::<String>()]),
            None => tr("Response ready. Click to view.").to_owned(),
        };
        let (ctx, clicks, id) = (ctx.clone(), self.notice_clicks.0.clone(), id.to_owned());
        // Desktop notification services can block while connecting.
        std::thread::spawn(move || {
            #[cfg(target_os = "macos")]
            {
                static INIT: std::sync::Once = std::sync::Once::new();
                INIT.call_once(|| {
                    if std::env::current_exe().is_ok_and(|path| path.ends_with("Contents/MacOS/V9 Code")) {
                        let _ = notify_rust::set_application("dev.v9code.client");
                    }
                });
            }
            let mut notification = notify_rust::Notification::new();
            notification.summary(&summary).body(&body);
            #[cfg(all(unix, not(target_os = "macos")))]
            notification.action("default", "Open");
            match notification.show() {
                Ok(handle) => handle.wait_for_action(move |action| {
                    if action == "default" && clicks.send(id).is_ok() {
                        ctx.request_repaint();
                    }
                }),
                Err(err) => eprintln!("Desktop notification failed: {err}"),
            }
        });
    }

    /// After a turn: asks the agent for the next-message suggestion, and on the very first turn
    /// also for a title that fits what the thread is about. The title is made once, never again.
    /// Hidden threads defer suggestions unless a background notification needs one.
    fn assist(&mut self, id: &str, notice: Option<String>) {
        let Some(t) = self.state.thread(id).filter(|t| t.live) else { return };
        let users = t.items.iter().filter(|i| matches!(i, Item::User(_))).count();
        let user = t.items.iter().rev().find_map(|i| if let Item::User(u) = i { Some(u.clone()) } else { None }).unwrap_or_default();
        let from = t.items.iter().rposition(|i| matches!(i, Item::User(_))).map_or(0, |i| i + 1);
        let agent = t.items[from..].iter().filter_map(|i| if let Item::Agent(a) = i { Some(a.as_str()) } else { None }).collect::<Vec<_>>().join("\n");
        if user.is_empty() || agent.is_empty() {
            return;
        }
        let on_screen = notice.is_some() || self.state.selected.as_deref() == Some(id);
        let want_title = users == 1;
        if let Some(t) = self.state.thread_mut(id) {
            t.assist_owed = !assist_now(on_screen, want_title);
        }
        if assist_now(on_screen, want_title) {
            self.backend.send(Cmd::Assist { thread: id.to_string(), user, agent, want_title, notice });
        }
    }

    /// Asks for the suggestion a thread was owed while it was out of sight, now that it is open.
    fn pay_assist(&mut self) {
        let Some(id) = self.state.selected.clone() else { return };
        if self.state.thread(&id).is_some_and(|t| t.assist_owed && !t.busy) {
            if let Some(t) = self.state.thread_mut(&id) {
                t.assist_owed = false;
            }
            self.assist(&id, None);
        }
    }

    fn save_soon(&mut self, force: bool) {
        if self.dirty && (force || self.last_save.elapsed() > Duration::from_secs(1)) {
            if let Err(e) = if force { store::save(&self.path, &self.state) } else { store::save_async(&self.path, &self.state) } {
                eprintln!("cannot save {}: {e}", self.path.display());
            }
            self.dirty = false;
            self.last_save = Instant::now();
        }
    }

    fn connection_for_new(&self) -> Option<String> {
        self.draft
            .new_connection
            .clone()
            .filter(|c| self.state.connection(c).is_some())
            .or_else(|| self.state.connections.first().map(|c| c.id.clone()))
    }

    fn apply(&mut self, action: Action) {
        self.dirty = true;
        match action {
            Action::NewThread => {
                if let Some(c) = self.connection_for_new() {
                    let p = self.draft.new_project.clone().filter(|p| self.state.project(p).is_some());
                    self.state.new_thread(&c, p.as_deref());
                    self.draft.text.clear();
                    self.draft.images.clear();
                }
            }
            Action::NewThreadIn(project) => {
                if let Some(c) = self.connection_for_new() {
                    self.state.new_thread(&c, project.as_deref());
                    self.draft.text.clear();
                    self.draft.images.clear();
                }
            }
            Action::PinProject(id) => {
                if let Some(pr) = self.state.projects.iter_mut().find(|p| p.id == id) {
                    pr.pinned = !pr.pinned;
                }
            }
            Action::EditProject(id) => {
                if let Some(pr) = self.state.project(&id).cloned() {
                    self.add_paths = pr.roots();
                    self.add_project = pr;
                    self.editing_project = Some(id);
                    self.adding_project = true;
                }
            }
            Action::RevealProject(id) => {
                if let Some(pr) = self.state.project(&id) {
                    crate::code::open_external(std::path::Path::new(&pr.path), true);
                }
            }
            Action::RemoveProject(id) => {
                if self.draft.new_project.as_deref() == Some(id.as_str()) {
                    self.draft.new_project = None;
                }
                if self.code.project.as_deref() == Some(id.as_str()) {
                    self.code.project = None;
                }
                self.state.delete_project(&id);
            }
            Action::Select(id) => self.state.selected = Some(id),
            Action::DeleteThread(id) => {
                self.live_questions.remove(&id);
                self.questions.remove(&id);
                self.backend.send(Cmd::Close { thread: id.clone() });
                crate::local::drop_shells(&id);
                self.state.delete_thread(&id);
            }
            Action::Stop(thread) => {
                self.backend.send(Cmd::Cancel { thread: thread.clone() });
                self.live_questions.remove(&thread);
            }
            Action::Fork { thread, index } => {
                if let Some(id) = self.state.fork_at(&thread, index) {
                    self.draft = Draft::default();
                    self.jump_bottom = true;
                    self.dirty = true;
                    self.save_soon(true);
                    let _ = id;
                }
            }
            Action::SwitchAgent { thread, connection } => {
                if self.state.switch_connection(&thread, &connection) {
                    self.backend.send(Cmd::Close { thread: thread.clone() });
                    // bring the new agent up at once (the reconnect machinery opens it)
                    self.reconnect.insert(thread, (1, Instant::now()));
                    self.dirty = true;
                    self.save_soon(true);
                }
            }
            Action::Rewind { thread, index } => {
                if let Some(text) = self.state.rewind_to(&thread, index) {
                    self.backend.send(Cmd::Close { thread });
                    self.draft.text = text;
                    self.draft.images.clear();
                    self.dirty = true;
                    self.save_soon(true);
                }
            }
            // needs the window context for the pictures: see `edit_send`
            Action::EditSend { .. } => {}
            Action::AttachMessage(text) => {
                let quoted: String = text.lines().map(|l| format!("> {l}\n")).collect();
                if !self.draft.text.is_empty() && !self.draft.text.ends_with('\n') {
                    self.draft.text.push('\n');
                }
                self.draft.text.push_str(&quoted);
                self.draft.text.push('\n');
            }
            Action::SetCreditModel { value, name, on } => {
                self.state.set_credit_model(&value, &name, on);
                self.dirty = true;
            }
            Action::SetChoice { thread, kind, via, value } => self.backend.send(Cmd::SetChoice { thread, kind, via, value }),
            Action::Answer { thread, req, option, label } => {
                if let Some(t) = self.state.thread_mut(&thread) {
                    for i in &mut t.items {
                        if let Item::Permission { req: r, answer, .. } = i {
                            if *r == req {
                                *answer = Some(label.clone());
                            }
                        }
                    }
                }
                self.backend.send(Cmd::Answer { thread, req, option });
            }
            Action::Send(thread) => self.send(&thread),
            Action::StartThread => {
                let (text, images) = (std::mem::take(&mut self.draft.text), std::mem::take(&mut self.draft.images));
                self.apply(Action::NewThread);
                (self.draft.text, self.draft.images) = (text, images);
                if let Some(id) = self.state.selected.clone() {
                    self.send(&id);
                }
            }
            Action::ToggleChanges => self.toggle_tab(Pane::Changes),
            Action::ToggleTerminal => self.toggle_tab(Pane::Terminal),
            Action::ToggleBrowser => self.toggle_tab(Pane::Browser),
            Action::TogglePane => {
                self.pane_open = !self.pane_open;
                self.pane_max = false;
            }
            Action::TogglePaneMax => self.pane_max = !self.pane_max,
            Action::OpenTab(pane) => self.show_tab(pane),
            Action::CloseTab(pane) => self.close_tab(pane),
            Action::TermRestart(thread, id) => {
                if let Some(t) = self.state.thread_mut(&thread) {
                    t.terminals.retain(|x| x.id != id);
                }
                self.backend.send(Cmd::TermClose { thread: thread.clone(), id });
                self.new_terminal(&thread);
            }
            Action::NewTerminal(thread) => {
                self.pane_open = true;
                self.terminal_open = true;
                self.active = Pane::Terminal;
                self.new_terminal(&thread);
            }
            Action::SelectTerm(thread, id) => {
                if let Some(t) = self.state.thread_mut(&thread) {
                    t.active_term = Some(id);
                }
                self.show_tab(Pane::Terminal);
            }
            Action::CloseTerm(thread, id) => {
                if let Some(t) = self.state.thread_mut(&thread) {
                    t.terminals.retain(|x| x.id != id);
                    if t.active_term.as_deref() == Some(id.as_str()) {
                        t.active_term = t.terminals.last().map(|x| x.id.clone());
                    }
                    if t.terminals.is_empty() {
                        // closing the last shell closes the tab, and a shell is not started again by itself
                        t.terminal_error = Some(String::new());
                    }
                }
                self.backend.send(Cmd::TermClose { thread: thread.clone(), id });
                if self.state.thread(&thread).is_some_and(|t| t.terminals.is_empty()) {
                    self.close_tab(Pane::Terminal);
                    if !self.any_open() {
                        self.pane_open = false;
                    }
                }
            }
            Action::TermInput { thread, id, data } => self.backend.send(Cmd::TermInput { thread, id, data }),
            Action::TermResize { thread, id, cols, rows } => self.backend.send(Cmd::TermResize { thread, id, cols, rows }),
            Action::RefreshDiff => self.want_diff = true,
            Action::ShowChanges(id) => {
                self.compare = Compare::Checkpoint(id);
                self.focus_file = None;
                self.show_chat_changes();
            }
            Action::ShowFile { checkpoint, path } => {
                self.compare = Compare::Checkpoint(checkpoint);
                self.focus_file = Some(path);
                self.show_chat_changes();
                // an old conversation has no connection; the diff is read from the agent's machine
                if let Some(id) = self.state.selected.clone() {
                    if self.state.thread(&id).is_some_and(|t| !t.live && !t.connecting) && !self.reconnect.contains_key(&id) {
                        self.reconnect.insert(id, (1, Instant::now()));
                    }
                }
            }
            Action::ClearFocus => self.focus_file = None,
            Action::Compare(c) => {
                self.focus_file = None;
                self.compare = c;
                self.want_diff = true;
            }
            Action::Checkpoint(thread) => self.backend.send(Cmd::CreateCheckpoint { thread, label: "Manual checkpoint".into() }),
            Action::AskRestore { thread, id, label } => self.confirm_restore = Some((thread, id, label)),
            Action::CancelRestore => self.confirm_restore = None,
            Action::ConfirmRestore => {
                if let Some((thread, checkpoint, _)) = self.confirm_restore.take() {
                    self.undone.insert(checkpoint.clone());
                    self.backend.send(Cmd::Restore { thread, checkpoint });
                }
            }
        }
    }

    fn run_demo(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.demo.take() else { return };
        d.frame += 1;
        if d.frame == 3 && std::env::var_os("V9_DEMO_SETTINGS").is_some() {
            // look at the settings window instead of a conversation
            self.settings_open = std::env::var("V9_DEMO_PROJECT").is_err();
            self.adding_project = std::env::var("V9_DEMO_PROJECT").as_deref() == Ok("add");
            self.settings_page = std::env::var("V9_DEMO_PAGE").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
            if let Ok(address) = std::env::var("V9_DEMO_ADDRESS") {
                self.add_connection.address = address;
                self.add_connection.token = "not-a-real-token".into();
            }
            if std::env::var_os("V9_DEMO_QUOTA").is_some() {
                let now = now_secs();
                for c in self.state.connections.clone() {
                    self.state.limits.push((c.id, vec![
                        crate::model::QuotaWindow { window: "five_hour".into(), used: 0.38, resets_at: now + 2 * 3600 + 24 * 60 },
                        crate::model::QuotaWindow { window: "seven_day".into(), used: 0.44, resets_at: now + 4 * 86_400 },
                    ]));
                }
            }
            d.sent = d.prompts.len();
            d.typed = true;
            d.frame = 40;
            for c in self.state.connections.clone() {
                self.probes.insert(c.id.clone(), "Testing…".into());
                self.backend.send(Cmd::Probe { connection: c.id.clone(), link: c.link() });
            }
        }
        if d.frame == 3 && self.state.threads.is_empty() {
            // nothing to drive: just show the start page
            d.sent = d.prompts.len();
            d.typed = true;
            d.frame = 40;
        }
        if d.frame == 12 {
            if let Ok(text) = std::env::var("V9_DEMO_DRAFT") {
                // text already typed into the inputs, to look at how it sits in them
                self.draft.text = text.clone();
                self.draft.search = text.clone();
                self.add_connection.name = text;
            }
        }
        ctx.request_repaint_after(Duration::from_millis(100));
        let thread = self.state.threads.first().map(|t| t.id.clone());
        if let Some(id) = thread {
            if d.frame == 3 {
                self.state.selected = Some(id.clone());
                self.changes_open = true;
                self.terminal_open = true;
                self.pane_open = true;
                self.active = if std::env::var("V9_DEMO_TAB").as_deref() == Ok("terminal") { Pane::Terminal } else { Pane::Changes };
                self.compare = Compare::Head;
                self.want_diff = true;
                if std::env::var("V9_DEMO_TAB").as_deref() == Ok("none") {
                    // the launcher an empty pane shows
                    self.changes_open = false;
                    self.terminal_open = false;
                    d.typed = true;
                } else {
                    // the demo types into the shell whichever tab is in front
                    self.start_terminal(&id);
                }
            }
            // one prompt after another, each once the previous turn is over
            let (busy, connecting) = self.state.thread(&id).map(|t| (t.busy, t.connecting)).unwrap_or_default();
            if d.frame >= 3 && !busy && !connecting && d.sent < d.prompts.len() {
                self.draft.text = d.prompts[d.sent].clone();
                self.send(&id);
                d.sent += 1;
            }
            let live = self.state.thread(&id).is_some_and(|t| t.live);
            if live && !d.typed && self.state.thread(&id).is_some_and(|t| t.terminals.is_empty() && t.terminal_error.is_none()) {
                self.start_terminal(&id);
            }
            if live && d.frame > 3 && d.sent == d.prompts.len() {
                self.want_diff = self.want_diff || d.frame % 10 == 0;
                if let Some(term) = self.state.thread(&id).and_then(|t| t.terminals.first()).filter(|t| !d.typed && !t.parser.lock().unwrap().screen().contents().trim().is_empty()) {
                    let data = b"echo \"V9 terminal works\"; ls --color=auto 2>/dev/null || ls -G; printf '\\033[31mred\\033[0m \\033[1;32mbold green\\033[0m\\n'\n".to_vec();
                    self.backend.send(Cmd::TermInput { thread: id.clone(), id: term.id.clone(), data });
                    d.typed = true;
                    d.frame = 40;
                }
            }
        }
        let shoot = if std::env::var_os("V9_DEMO_MENU").is_some() || std::env::var_os("V9_DEMO_PLUS").is_some() || std::env::var_os("V9_DEMO_USAGE").is_some() || std::env::var_os("V9_DEMO_PROJECT").is_some() { 90 } else { 50 };
        if d.typed && d.frame == shoot && !d.asked {
            let out = d.out.clone();
            ctx.request_screenshot(move |img| {
                let mut bytes = format!("P6\n{} {}\n255\n", img.width(), img.height()).into_bytes();
                for p in &img.pixels {
                    bytes.extend_from_slice(&[p.r(), p.g(), p.b()]);
                }
                let _ = std::fs::write(&out, bytes);
                std::process::exit(0);
            });
            d.asked = true;
        }
        if d.frame > 400 {
            eprintln!("demo timed out");
            std::process::exit(2);
        }
        self.demo = Some(d);
    }

    /// Opens a shell for the thread unless it has a running one.
    /// Carries out one operation of `appctl` for an agent. Everything here only moves around the
    /// window; nothing is sent, changed or deleted.
    fn run_agent_op(&mut self, thread: &str, op: &str, args: &serde_json::Value) -> Result<serde_json::Value, String> {
        use serde_json::json;
        let pane = |args: &serde_json::Value| match args["pane"].as_str().unwrap_or("") {
            "changes" => Ok(Pane::Changes),
            "terminal" => Ok(Pane::Terminal),
            "browser" => Ok(Pane::Browser),
            "simulator" => Ok(Pane::Simulator),
            other => Err(format!("unknown pane {other:?}: use changes, terminal, browser or simulator")),
        };
        let panes = |s: &Self| {
            json!({"changes": s.changes_open, "terminal": s.terminal_open, "browser": s.browser_open, "simulator": s.sim_open, "side_panel_visible": s.pane_open,
                   "front": match s.active { Pane::Changes => "changes", Pane::Terminal => "terminal", Pane::Browser => "browser", Pane::Simulator => "simulator" }})
        };
        match op {
            "state" => {
                let sel = self.state.selected.clone();
                let t = sel.as_deref().and_then(|id| self.state.thread(id));
                let project = t.and_then(|t| t.project.as_deref()).and_then(|p| self.state.project(p));
                Ok(json!({
                    "thread": sel, "title": t.map(|t| t.title.clone()), "busy": t.is_some_and(|t| t.busy),
                    "project": project.map(|p| json!({"id": p.id, "name": p.name, "path": p.path})),
                    "panes": panes(self),
                    "view": if self.state.scm_mode { "source control" } else if self.state.code_mode { "code" } else { "chat" },
                    "message_box": self.draft.text,
                    "threads": self.state.threads.iter().take(40).map(|t| json!({"id": t.id, "title": t.title, "project": t.project})).collect::<Vec<_>>(),
                }))
            }
            "open_pane" => {
                self.show_tab(pane(args)?);
                Ok(panes(self))
            }
            "close_pane" => {
                self.close_tab(pane(args)?);
                if !self.any_open() {
                    self.pane_open = false;
                }
                Ok(panes(self))
            }
            "select_thread" => {
                let id = args["id"].as_str().ok_or("\"id\" is required")?.to_string();
                if self.state.thread(&id).is_none() {
                    return Err(format!("no thread {id}: see op \"state\" for the ids"));
                }
                if let Some(pr) = self.state.thread(&id).and_then(|t| t.project.clone()).filter(|p| self.state.project(p).is_some()) {
                    self.code.project = Some(pr);
                }
                self.code.file_front = false;
                self.apply(Action::Select(id.clone()));
                Ok(json!({"thread": id}))
            }
            "open_file" => {
                let path = args["path"].as_str().ok_or("\"path\" is required")?;
                let project = self.state.thread(thread).and_then(|t| t.project.clone()).or_else(|| self.code.project.clone());
                let root = project.and_then(|p| self.state.project(&p).map(|p| std::path::PathBuf::from(&p.path))).ok_or("this thread has no project folder")?;
                let full = if std::path::Path::new(path).is_absolute() { path.to_string() } else { root.join(path).to_string_lossy().into_owned() };
                let real = crate::local::resolve_in(&root, &full)?;
                if !real.is_file() {
                    return Err(format!("{path} is not a file"));
                }
                self.state.code_mode = true;
                self.state.scm_mode = false;
                self.code.open(&real);
                self.dirty = true;
                Ok(json!({"opened": real.to_string_lossy()}))
            }
            "prefill_prompt" => {
                let text = args["text"].as_str().ok_or("\"text\" is required")?;
                if args["append"].as_bool().unwrap_or(false) && !self.draft.text.is_empty() {
                    if !self.draft.text.ends_with('\n') {
                        self.draft.text.push('\n');
                    }
                    self.draft.text.push_str(text);
                } else {
                    self.draft.text = text.to_string();
                }
                // it is only put in the box: the user decides whether to send it
                Ok(json!({"message_box": self.draft.text}))
            }
            other => Err(format!("unknown operation {other:?}")),
        }
    }

    fn show_chat_changes(&mut self) {
        // The changes pane is only rendered in chat, even when chat is visible in Code.
        if self.state.code_mode || self.state.scm_mode {
            self.state.code_mode = false;
            self.state.scm_mode = false;
            self.prev_pane_open = false;
            self.dirty = true;
        }
        self.show_tab(Pane::Changes);
    }

    /// Opens a tab (if it is not open), brings it to the front and shows the pane.
    fn show_tab(&mut self, pane: Pane) {
        self.pane_open = true;
        self.active = pane;
        match pane {
            Pane::Changes => {
                self.changes_open = true;
                self.want_diff = true;
            }
            Pane::Terminal => {
                self.terminal_open = true;
                if let Some(id) = self.state.selected.clone() {
                    self.start_terminal(&id);
                }
            }
            Pane::Browser => self.browser_open = true,
            Pane::Simulator => self.sim_open = true,
        }
    }

    fn is_open(&self, pane: Pane) -> bool {
        match pane {
            Pane::Changes => self.changes_open,
            Pane::Terminal => self.terminal_open,
            Pane::Browser => self.browser_open,
            Pane::Simulator => self.sim_open,
        }
    }

    fn any_open(&self) -> bool {
        self.changes_open || self.terminal_open || self.browser_open || self.sim_open
    }

    fn close_tab(&mut self, pane: Pane) {
        match pane {
            Pane::Changes => self.changes_open = false,
            Pane::Terminal => self.terminal_open = false,
            Pane::Browser => self.browser_open = false,
            Pane::Simulator => self.sim_open = false,
        }
        if self.active == pane {
            // fall back to another open tab
            if let Some(other) = [Pane::Changes, Pane::Terminal, Pane::Browser, Pane::Simulator].into_iter().find(|p| self.is_open(*p)) {
                self.active = other;
            }
        }
    }

    /// The keyboard shortcuts: show the tab, or close it when it is already in front.
    fn toggle_tab(&mut self, pane: Pane) {
        let open = self.is_open(pane);
        if self.pane_open && open && self.active == pane {
            self.close_tab(pane);
            if !self.any_open() {
                self.pane_open = false;
            }
        } else {
            self.show_tab(pane);
        }
    }

    fn start_terminal(&mut self, thread: &str) {
        let Some(t) = self.state.thread_mut(thread) else { return };
        if t.live && t.terminals.is_empty() && !t.term_starting {
            t.terminal_error = None;
            t.term_starting = true;
            self.backend.send(Cmd::TermOpen { thread: thread.to_string(), cols: 80, rows: 24 });
        }
    }

    /// Starts one more shell for the thread; it shows as a new tab when it is up.
    fn new_terminal(&mut self, thread: &str) {
        let Some(t) = self.state.thread_mut(thread) else { return };
        if t.live {
            t.terminal_error = None;
            self.backend.send(Cmd::TermOpen { thread: thread.to_string(), cols: 80, rows: 24 });
        }
    }

    /// The checkpoint id to diff from; `None` is HEAD.
    fn compare_id(&self, thread: &str) -> Option<String> {
        match &self.compare {
            Compare::Head => None,
            Compare::Checkpoint(id) => Some(id.clone()),
            Compare::Latest => self.state.thread(thread).and_then(|t| t.checkpoints.last()).map(|c| c.id.clone()),
        }
    }

    fn request_diff(&mut self) {
        let Some(id) = self.state.selected.clone() else {
            self.want_diff = false;
            return;
        };
        // a thread that is still connecting is asked again once it is live
        self.want_diff = self.state.thread(&id).is_some_and(|t| !t.live && (t.connecting || self.reconnect.contains_key(&id)));
        if self.state.thread(&id).is_some_and(|t| t.live) {
            self.backend.send(Cmd::Checkpoints { thread: id.clone() });
            let from = self.compare_id(&id);
            self.backend.send(Cmd::Diff { thread: id, from, to: None });
        }
    }

    /// Brings dropped connections back: each try waits a little longer than the one before, and
    /// the agent picks its session up again, so the conversation goes on where it was.
    fn reconnect_tick(&mut self, ctx: &egui::Context) {
        let due: Vec<String> = self.reconnect.iter().filter(|(_, (_, at))| *at <= Instant::now()).map(|(id, _)| id.clone()).collect();
        for id in due {
            let Some(t) = self.state.thread(&id) else {
                self.reconnect.remove(&id);
                continue;
            };
            if t.live {
                self.reconnect.remove(&id);
                continue;
            }
            if t.connecting {
                continue;
            }
            let (connection, project, resume) = (t.connection.clone(), t.project.clone(), t.session.clone());
            let Some(link) = self.state.connection(&connection).map(Connection::link) else {
                self.reconnect.remove(&id);
                continue;
            };
            let cwd = project.and_then(|p| self.state.project(&p).map(|p| p.path.clone())).unwrap_or_else(|| crate::local::chat_dir());
            if let Some(t) = self.state.thread_mut(&id) {
                t.connecting = true;
            }
            self.backend.send(Cmd::Open { thread: id, link, cwd, prompt: None, images: vec![], resume });
        }
        if let Some(next) = self.reconnect.values().map(|(_, at)| *at).min() {
            ctx.request_repaint_after(next.saturating_duration_since(Instant::now()).max(Duration::from_millis(200)));
        }
    }

    /// Sends the next queued message of every thread whose turn has ended.
    fn send_queued(&mut self) {
        let ids: Vec<String> = self.queue.iter().filter(|(_, q)| !q.is_empty()).map(|(id, _)| id.clone()).collect();
        for id in ids {
            let idle = self.state.thread(&id).is_some_and(|t| t.live && !t.busy && !t.connecting);
            if !idle {
                continue;
            }
            let Some((text, images)) = self.queue.get_mut(&id).filter(|q| !q.is_empty()).map(|q| q.remove(0)) else { continue };
            let files = std::mem::take(&mut self.draft.files);
            let saved = std::mem::replace(&mut self.draft.text, text);
            let saved_images = std::mem::replace(&mut self.draft.images, images);
            self.send(&id);
            self.draft.files = files;
            self.draft.text = saved;
            self.draft.images = saved_images;
        }
        self.queue.retain(|_, q| !q.is_empty());
    }

    /// Starts the agent of the thread on screen as soon as it is shown, so its modes and models
    /// are there before the first message. One try per thread: a failure is shown on the thread,
    /// and the next message tries again.
    fn autostart(&mut self) {
        let Some(id) = self.state.selected.clone() else { return };
        if self.started.contains(&id) {
            return;
        }
        let Some(t) = self.state.thread(&id) else { return };
        if t.live || t.connecting || t.busy {
            return;
        }
        let (connection, project, resume) = (t.connection.clone(), t.project.clone(), t.session.clone());
        let Some(link) = self.state.connection(&connection).map(Connection::link) else { return };
        self.started.insert(id.clone());
        let cwd = project.and_then(|p| self.state.project(&p).map(|p| p.path.clone())).unwrap_or_else(|| crate::local::chat_dir());
        if let Some(t) = self.state.thread_mut(&id) {
            t.connecting = true;
        }
        self.backend.send(Cmd::Open { thread: id, link, cwd, prompt: None, images: vec![], resume });
    }

    /// Sends an edited message in place of the old one, with the pictures that were kept.
    fn edit_send(&mut self, ctx: &egui::Context, thread: &str, index: usize, text: String, pics: Vec<String>) {
        if self.state.rewind_to(thread, index).is_none() {
            return;
        }
        self.backend.send(Cmd::Close { thread: thread.to_string() });
        self.draft.text = text;
        self.draft.images.clear();
        for data in pics {
            use base64::Engine;
            let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&data) else { continue };
            let Ok(img) = attach::decode_bytes(&bytes) else { continue };
            let size = img.size;
            let thumb = Some(ctx.load_texture("edited-image", img.clone(), egui::TextureOptions::LINEAR));
            let ready = attach::Ready { image: acp::Image { mime_type: "image/jpeg".into(), data }, preview: img, size };
            self.draft.images.push(Pasted { pending: attach::Pending::done(ready), thumb, size });
        }
        self.send(thread);
    }

    fn send(&mut self, thread: &str) {
        let text = self.draft.text.trim().to_string();
        let Some(t) = self.state.thread(thread) else { return };
        if (text.is_empty() && self.draft.images.is_empty()) || t.busy {
            return;
        }
        let no_text = text.is_empty();
        let (live, connecting, connection, project, resume) = (t.live, t.connecting, t.connection.clone(), t.project.clone(), t.session.clone());
        // the files in the box lead the message
        let text = if self.draft.files.is_empty() {
            text
        } else {
            let paths: Vec<String> = std::mem::take(&mut self.draft.files).iter().map(|f| f.display().to_string()).collect();
            if text.is_empty() { paths.join(" ") } else { format!("{}\n{text}", paths.join(" ")) }
        };
        // still (re)connecting: hold the message until the agent is there
        if connecting && !live {
            let images = std::mem::take(&mut self.draft.images);
            self.draft.text.clear();
            self.queue.entry(thread.to_string()).or_default().push((text, images));
            return;
        }
        // pictures the agent would refuse stay behind
        if t.takes_images == Some(false) {
            self.draft.images.clear();
            if no_text {
                return;
            }
        }
        self.draft.text.clear();
        // a forked or rewound thread's new session starts from the earlier conversation
        let shown_text = text.clone();
        let text = match self.state.thread_mut(thread).and_then(|t| t.carry.take()) {
            Some(history) => format!("Earlier conversation, for context only:\n\n{history}\n\nNew message:\n{text}"),
            None => text,
        };
        let images: Vec<acp::Image> = std::mem::take(&mut self.draft.images).into_iter().filter_map(|p| p.pending.wait().ok()).collect();
        self.state.push_pics(thread, images.iter().filter_map(attach::thumbnail).collect());
        // the thread shows "[Image #1]" where an image went, as Claude Code does
        let marks: Vec<String> = (1..=images.len()).map(|n| format!("[Image #{n}]")).collect();
        let shown = [marks.join(" "), shown_text].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
        self.questions.remove(thread);
        self.state.push_user(thread, &shown);
        if live {
            self.backend.send(Cmd::Prompt { thread: thread.into(), text, images });
        } else if !connecting {
            let Some(link) = self.state.connection(&connection).map(Connection::link) else {
                self.state.apply(Event::OpenFailed { thread: thread.into(), error: "This thread's connection was removed.".into() });
                return;
            };
            let cwd = project.and_then(|p| self.state.project(&p).map(|p| p.path.clone())).unwrap_or_else(|| crate::local::chat_dir());
            if let Some(t) = self.state.thread_mut(thread) {
                t.connecting = true;
            }
            self.backend.send(Cmd::Open { thread: thread.into(), link, cwd, prompt: Some(text), images, resume });
        }
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // A right-click makes egui drop the text selection. Over the conversation, with something
        // selected, the click is kept back and handled by the message menu alone.
        let Some(rect) = self.chat_rect else { return };
        if !ctx.plugin_opt::<egui::text_selection::LabelSelectionState>().is_some_and(|s| s.lock().has_selection()) {
            return;
        }
        let mut pos = None;
        raw.events.retain(|e| match e {
            egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, .. } if rect.contains(*at) => {
                if *pressed {
                    pos = Some(*at);
                }
                false
            }
            _ => true,
        });
        if pos.is_some() {
            self.secondary_pos = pos;
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx();
        let zoom = ctx.zoom_factor();
        let size = ctx.content_rect().size() * zoom;
        self.dirty |= ctx.input(|input| {
            let v = input.viewport();
            if v.minimized == Some(true) || v.fullscreen == Some(true) || size.min_elem() <= 0.0 {
                return false;
            }
            let maximized = v.maximized.unwrap_or(false);
            let mut changed = self.state.window_maximized != maximized;
            self.state.window_maximized = maximized;
            if !maximized {
                let logical = [size.x.round(), size.y.round()];
                if self.state.window_size != Some(logical) {
                    self.state.window_size = Some(logical);
                    changed = true;
                }
            }
            changed
        });
        #[cfg(target_os = "macos")]
        crate::mac::place_window_buttons(frame, f64::from(BAR_HEIGHT));
        #[cfg(target_os = "macos")]
        if crate::mac::ZOOM_REQUEST.swap(false, std::sync::atomic::Ordering::Relaxed) {
            crate::mac::toggle_zoom(frame);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = frame;
        self.chat_rect = None;
        while let Ok(id) = self.notice_clicks.1.try_recv() {
            self.open_notice(ctx, id);
        }
        self.drain(ctx, ui.input(|i| !i.focused || i.viewport().minimized == Some(true)));
        self.pay_assist();
        self.send_queued();
        self.autostart();
        self.reconnect_tick(ui.ctx());
        self.run_demo(ui.ctx());
        let mut actions = Vec::new();
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::N)) {
            actions.push(Action::NewThread);
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Comma)) {
            self.settings_open = !self.settings_open;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::D)) {
            actions.push(Action::ToggleChanges);
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::J)) {
            actions.push(Action::ToggleTerminal);
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::B)) {
            actions.push(Action::ToggleBrowser);
        }
        if self.want_diff && self.changes_open && self.pane_open {
            self.request_diff();
        }
        self.track_nav();
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::B)) {
            self.sidebar_open = !self.sidebar_open;
        }
        if cfg!(windows) {
            window_edges(ui.ctx());
        }
        self.layout_rules(ui.ctx());
        self.sidebar(ui, &mut actions);
        self.topbar(ui, &mut actions);
        if self.state.scm_mode {
            self.scm_panel(ui);
        } else if self.state.code_mode {
            self.code_explorer_panel(ui);
            self.code_panel(ui, &mut actions);
        } else {
            self.side_pane(ui, &mut actions);
            if !(self.pane_open && self.pane_max && self.state.selected.is_some()) {
                self.main_panel(ui, &mut actions);
            }
        }
        self.restore_dialog(ui.ctx(), &mut actions);
        #[cfg(target_os = "macos")]
        if about_menu::requested(ui.ctx()) {
            self.settings_search.clear();
            self.settings_page = SETTINGS_PAGES.iter().position(|p| p.title == "About Us").unwrap();
            self.settings_open = true;
        }
        self.settings(ui.ctx());
        self.add_project_dialog(ui.ctx());
        if actions.iter().any(|a| matches!(a, Action::Select(_) | Action::NewThread)) {
            // picking or starting a thread brings the conversation tab forward
            self.code.file_front = false;
        }
        // the explorer follows the project of the thread picked
        for a in &actions {
            if let Action::Select(id) = a {
                if let Some(pr) = self.state.thread(id).and_then(|t| t.project.clone()).filter(|p| self.state.project(p).is_some()) {
                    self.code.project = Some(pr);
                }
            }
        }
        for a in actions {
            match a {
                Action::EditSend { thread, index, text, pics } => self.edit_send(ui.ctx(), &thread, index, text, pics),
                a => self.apply(a),
            }
        }
        self.save_soon(false);
        if self.dirty {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
    }

    fn on_exit(&mut self) {
        self.dirty = true;
        self.save_soon(true);
    }
}

impl App {
    /// Keeps the back/forward history of the threads that were open.
    fn track_nav(&mut self) {
        let cur = self.state.selected.clone();
        if cur == self.nav_last {
            return;
        }
        if self.nav_moving {
            self.nav_moving = false;
        } else if let Some(id) = &cur {
            self.nav.truncate(self.nav_pos + 1);
            if self.nav.last() != Some(id) {
                self.nav.push(id.clone());
            }
            self.nav_pos = self.nav.len() - 1;
        }
        self.nav_last = cur;
    }

    /// Moves `step` threads back (-1) or forward (+1) in the history, skipping deleted ones.
    fn nav_target(&self, step: i32) -> Option<(usize, String)> {
        let mut at = self.nav_pos as i32 + step;
        while at >= 0 && (at as usize) < self.nav.len() {
            let id = &self.nav[at as usize];
            if self.state.thread(id).is_some() {
                return Some((at as usize, id.clone()));
            }
            at += step;
        }
        None
    }

    /// Sidebar toggle, back and forward: the first thing in the top strip, after the macOS window buttons.
    fn nav_controls(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, p: &theme::Palette, margin: f32) {
        ui.spacing_mut().item_spacing.x = 4.0;
        if cfg!(windows) {
            window_caption(ui, margin);
        }
        if cfg!(target_os = "macos") {
            // macOS hides the real buttons in full screen until the pointer hits the top edge:
            // draw our own, so they stay in reach
            if ui.ctx().input(|i| i.viewport().fullscreen.unwrap_or(false)) {
                ui.add_space(12.0 - margin);
                let ctx = ui.ctx().clone();
                for (color, tip, cmd) in [
                    (egui::Color32::from_rgb(0xFF, 0x5F, 0x57), tr("Close"), Some(egui::ViewportCommand::Close)),
                    (egui::Color32::from_rgb(0xFE, 0xBC, 0x2E), "", None),
                    (egui::Color32::from_rgb(0x28, 0xC8, 0x40), tr("Exit full screen"), Some(egui::ViewportCommand::Fullscreen(false))),
                ] {
                    let (rect, r) = ui.allocate_exact_size(egui::vec2(12.0, 30.0), egui::Sense::click());
                    let c = egui::pos2(rect.center().x, rect.center().y);
                    let on = cmd.is_some();
                    ui.painter().circle_filled(c, 6.0, if on { color } else { p.weak.gamma_multiply(0.35) });
                    if on {
                        let r = r.on_hover_text(tip);
                        if r.clicked() {
                            ctx.send_viewport_cmd(cmd.unwrap());
                        }
                    }
                    ui.add_space(4.0);
                }
                ui.add_space(8.0);
            } else {
                ui.add_space(72.0 - margin);
            }
        }
        if icons::button(ui, Icon::Sidebar, tr("Toggle sidebar (Cmd+B)"), false, p).clicked() {
            self.sidebar_open = !self.sidebar_open;
        }
        for (step, icon, tip) in [(-1, Icon::ChevronLeft, tr("Back")), (1, Icon::ChevronRight, tr("Forward"))] {
            match self.nav_target(step) {
                Some((at, id)) => {
                    if icons::button(ui, icon, tip, false, p).clicked() {
                        self.nav_pos = at;
                        self.nav_moving = true;
                        actions.push(Action::Select(id));
                    }
                }
                None => {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(30.0, 30.0), egui::Sense::hover());
                    icons::paint(ui.painter(), icon, rect, p.weak.gamma_multiply(0.4));
                }
            }
        }
    }

    /// The Chat / Code / Source control switch.
    fn mode_tabs(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let mode = if self.state.scm_mode { 2 } else if self.state.code_mode { 1 } else { 0 };
        if let Some(m) = mode_switch(ui, mode, self.scm.change_count(), p) {
            self.state.code_mode = m == 1;
            self.state.scm_mode = m == 2;
            self.dirty = true;
        }
    }

    /// The strip along the top of the window: sidebar, back and forward, the Chat / Code /
    /// Source control switch, the thread's title and menu, and the panel buttons on the right.
    fn topbar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let p = theme::pal(ui);
        let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin::symmetric(8, 0));
        egui::Panel::top("topbar").exact_size(BAR_HEIGHT).frame(frame).show(ui, |ui| {
            window_grab(ui);
            let selected = self.state.selected.clone().filter(|s| self.state.thread(s).is_some());
            let chat = !self.state.scm_mode && !(self.state.code_mode && self.code.file_front);
            let pane_btn = !self.state.code_mode;
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                // with the sidebar folded the controls stay here, beside the window buttons
                if !self.sidebar_open {
                    self.nav_controls(ui, actions, &p, 8.0);
                    ui.add_space(6.0);
                    self.mode_tabs(ui, &p);
                    ui.add_space(10.0);
                }
                // on the right: the side panel and export; the title takes what is left
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.state.code_mode {
                        // code mode: the conversation and the open files are tabs in this strip
                        if let Some(t) = selected.as_ref().filter(|_| chat).and_then(|id| self.state.thread(id)) {
                            if icons::button(ui, Icon::Share, tr("Export conversation"), false, &p).clicked() {
                                ui.ctx().copy_text(thread_markdown(t));
                            }
                        }
                        let title = selected.as_ref().and_then(|t| self.state.thread(t)).map(|t| t.title.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| tr("Chat").to_string());
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| self.code.tab_strip(ui, &p, &title));
                        return;
                    }
                    let Some(id) = selected.as_ref().filter(|_| chat) else { return };
                    if pane_btn && icons::button(ui, Icon::PaneRight, tr("Side panel: changes and terminal"), self.pane_open, &p).clicked() {
                        actions.push(Action::TogglePane);
                    }
                    let share = icons::button(ui, Icon::Share, tr("Export conversation"), false, &p);
                    if share.clicked() {
                        if let Some(t) = self.state.thread(id) {
                            ui.ctx().copy_text(thread_markdown(t));
                        }
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let title = self.state.thread(id).map(|t| t.title.clone()).unwrap_or_default();
                        let more_w = 34.0;
                        // as tall as the buttons, so the title and the dots share one centre line
                        let w = (ui.available_width() - more_w).max(40.0);
                        ui.allocate_ui_with_layout(egui::vec2(w, 30.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(egui::Label::new(RichText::new(title).size(15.0)).truncate());
                        });
                        let more = icons::button(ui, Icon::More, tr("More"), false, &p);
                        egui::Popup::menu(&more).align(egui::RectAlign::BOTTOM_START).show(|ui| {
                            ui.set_min_width(180.0);
                            if ui.button(tr("Export conversation")).clicked() {
                                if let Some(t) = self.state.thread(id) {
                                    ui.ctx().copy_text(thread_markdown(t));
                                }
                                ui.close();
                            }
                            if ui.button(tr("Delete thread")).clicked() {
                                actions.push(Action::DeleteThread(id.clone()));
                                ui.close();
                            }
                        });
                    });
                });
            });
        });
    }

    /// Window rules: the conversation keeps a minimum width; the side pane gives way (closes) when
    /// the window gets too narrow for it; opening it widens the window to the right when the screen
    /// has room, else it pushes the conversation over, and when even that is too tight the pane
    /// fills the window.
    fn layout_rules(&mut self, ctx: &egui::Context) {
        let screen_w = ctx.content_rect().width();
        let chat = !self.state.code_mode && !self.state.scm_mode;
        let side = if self.sidebar_open { self.side_w } else { 0.0 };
        if self.pane_open != self.prev_pane_open {
            self.prev_pane_open = self.pane_open;
            if self.pane_open {
                // not enough room beside the conversation: it folds away and the pane fills the window
                if chat && !self.pane_max && screen_w - side < CENTER_MIN + self.pane_w {
                    self.pane_max = true;
                }
            }
        }
        let t = if self.pane_max || !chat { self.pane_open as u8 as f32 } else { ctx.animate_bool_with_time(egui::Id::unique("pane_t"), self.pane_open, 0.2) };
        self.pane_t = t;
        if t > 0.0 && t < 1.0 {
            ctx.request_repaint();
        }
        // As the window narrows the conversation keeps its width: the right side (the pane, or the
        // explorer in code mode) folds first, then the sidebar. They come back, sidebar first, as
        // the window widens again (the pane is only opened by hand).
        let code = self.state.code_mode && !self.state.scm_mode;
        let narrowing = screen_w < self.last_screen_w - 0.5;
        let widening = screen_w > self.last_screen_w + 0.5;
        self.last_screen_w = screen_w;
        if self.sidebar_open {
            self.side_auto_folded = false;
        }
        let pane_shown = chat && self.pane_open && self.state.selected.is_some() && !self.pane_max;
        let explorer_shown = code && !self.explorer_folded;
        if narrowing && !self.pane_max && !(pane_shown && t < 1.0) {
            let mut side = side;
            let mut right = if pane_shown { self.pane_w } else if explorer_shown { self.code_w } else { 0.0 };
            if screen_w - side - right < CENTER_MIN - 2.0 && right > 0.0 {
                if pane_shown {
                    self.pane_open = false;
                    self.prev_pane_open = false;
                } else {
                    self.explorer_folded = true;
                }
                right = 0.0;
            }
            if screen_w - side - right < CENTER_MIN - 2.0 && self.sidebar_open {
                self.sidebar_open = false;
                self.side_auto_folded = true;
                self.side_gen += 1;
                side = 0.0;
            }
            let _ = side;
        }
        if widening && !self.pane_max {
            if self.side_auto_folded && screen_w - self.side_w >= CENTER_MIN + 20.0 {
                self.sidebar_open = true;
                self.side_auto_folded = false;
            } else if !self.side_auto_folded && code && self.explorer_folded {
                let side = if self.sidebar_open { self.side_w } else { 0.0 };
                if screen_w - side - self.code_w >= CENTER_MIN + 20.0 {
                    self.explorer_folded = false;
                }
            }
        }
        // the window never goes narrower than the conversation and its top bar need
        if (MIN_WINDOW_W - self.last_min_w).abs() > 0.5 {
            self.last_min_w = MIN_WINDOW_W;
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(egui::vec2(MIN_WINDOW_W, 420.0)));
        }
    }

    fn sidebar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        if !self.sidebar_open {
            return;
        }
        let p = theme::pal(ui);
        let frame = egui::Frame::new().fill(p.side).inner_margin(Margin { left: 10, right: 10, top: 0, bottom: ((BAR_HEIGHT - icons::LABELLED_ROW_HEIGHT) / 2.0) as i8 });
        let screen_w = ui.ctx().content_rect().width();
        let pane_w = if self.pane_open && !self.state.code_mode && !self.state.scm_mode && !self.pane_max { self.pane_w } else { 0.0 };
        let max_w = (screen_w - CENTER_MIN - pane_w).clamp(SIDE_MIN + 10.0, 520.0);
        let sidebar_resp = egui::Panel::left(("sidebar", self.side_gen)).resizable(true).default_size(310.0).size_range(SIDE_MIN - 80.0..=max_w).frame(frame).show(ui, |ui| {
            // the sidebar runs up to the top of the window: its top strip holds the window controls
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), BAR_HEIGHT), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                window_grab(ui);
                self.nav_controls(ui, actions, &p, 10.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| self.mode_tabs(ui, &p));
            });
            ui.add_space(6.0);
            if self.state.scm_mode {
                self.code_sidebar(ui, &p);
                return;
            }
            let conn = self.connection_for_new();
            ui.horizontal(|ui| {
                let w = ui.available_width();
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 34.0), egui::Sense::click());
                let enabled = conn.is_some();
                let resp = if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("New thread (Cmd+N)")) } else { resp };
                let fill = if enabled && resp.hovered() { p.bubble } else { p.card };
                ui.painter().rect(rect, 9.0, fill, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
                let color = if enabled { p.text } else { p.weak };
                icons::paint(ui.painter(), Icon::Plus, egui::Rect::from_center_size(egui::pos2(rect.left() + 20.0, rect.center().y), egui::vec2(16.0, 16.0)), color);
                ui.painter().text(egui::pos2(rect.left() + 38.0, rect.center().y), egui::Align2::LEFT_CENTER, tr("New thread"), egui::FontId::proportional(15.0), color);
                if enabled && resp.clicked() {
                    actions.push(Action::NewThread);
                }
            });
            if conn.is_none() {
                if ui.link(tr("Add a connection to begin")).clicked() {
                    self.settings_open = true;
                }
            }
            ui.add_space(6.0);
            let search = ui.add(egui::TextEdit::singleline(&mut self.draft.search).hint_text(tr("Search threads")).desired_width(f32::INFINITY).margin(Margin { left: 32, right: 28, top: 7, bottom: 7 }));
            icons::paint(ui.painter(), Icon::Search, egui::Rect::from_center_size(egui::pos2(search.rect.left() + 17.0, search.rect.center().y), egui::vec2(16.0, 16.0)), p.weak);
            if !self.draft.search.is_empty() {
                let x = egui::Rect::from_center_size(egui::pos2(search.rect.right() - 16.0, search.rect.center().y), egui::vec2(20.0, 20.0));
                let r = ui.interact(x, ui.make_persistent_id("search_clear"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                icons::paint(ui.painter(), Icon::Close, x, if r.hovered() { p.text } else { p.weak });
                if r.clicked() {
                    self.draft.search.clear();
                }
            }
            ui.add_space(8.0);

            let needle = self.draft.search.trim().to_lowercase();
            egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(ui.available_height() - BAR_HEIGHT).show(ui, |ui| {
                let thread_rows = |ui: &mut egui::Ui, threads: &[&crate::model::Thread], actions: &mut Vec<Action>, selected_id: Option<&str>| {
                    for t in threads {
                        let selected = selected_id == Some(t.id.as_str());
                        let (resp, delete) = list_row(ui, selected, &t.title, t.busy || t.connecting, true, &p);
                        if delete {
                            actions.push(Action::DeleteThread(t.id.clone()));
                        } else if resp.clicked() {
                            actions.push(Action::Select(t.id.clone()));
                        }
                        resp.context_menu(|ui| {
                            if ui.button(tr("Delete thread")).clicked() {
                                actions.push(Action::DeleteThread(t.id.clone()));
                                ui.close();
                            }
                        });
                    }
                };
                let selected_id = self.state.selected.clone();
                let matches = |t: &&crate::model::Thread, pid: &Option<String>| t.project == *pid && (needle.is_empty() || t.title.to_lowercase().contains(&needle));

                // loose chats
                let chats: Vec<_> = self.state.threads.iter().filter(|t| matches(t, &None)).rev().collect();
                if !chats.is_empty() {
                    let (mut fold, _, _) = section_head(ui, &p, "chats", tr("Chats"));
                    fold.show_body_unindented(ui, |ui| thread_rows(ui, &chats, actions, selected_id.as_deref()));
                    ui.add_space(6.0);
                }

                // projects: a folder row each, its threads underneath
                let (mut fold, head, _) = section_head(ui, &p, "projects", tr("Projects"));
                let add = egui::Rect::from_center_size(egui::pos2(head.right() - 14.0, head.center().y), egui::vec2(22.0, 22.0));
                let r = ui.interact(add, ui.make_persistent_id("projects_add"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("Create project"));
                if r.hovered() {
                    ui.painter().rect_filled(add, 6.0, p.bubble);
                }
                icons::paint(ui.painter(), Icon::Plus, egui::Rect::from_center_size(add.center(), egui::vec2(14.0, 14.0)), if r.hovered() { p.text } else { p.weak });
                if r.clicked() {
                    self.adding_project = true;
                }
                let mut projects: Vec<(String, String, bool)> = self.state.projects.iter().map(|p| (p.id.clone(), p.name.clone(), p.pinned)).collect();
                projects.sort_by_key(|p| !p.2); // pinned first, otherwise as added
                fold.show_body_unindented(ui, |ui| {
                    for (id, name, pinned) in projects {
                        let pid = Some(id.clone());
                        let threads: Vec<_> = self.state.threads.iter().filter(|t| matches(t, &pid)).rev().collect();
                        if threads.is_empty() && !needle.is_empty() {
                            continue;
                        }
                        let mut open = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), ui.make_persistent_id(("group", &pid)), true);
                        let (row, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        if resp.hovered() {
                            ui.painter().rect_filled(row, 8.0, p.bubble.gamma_multiply(0.55));
                        }
                        if resp.clicked() {
                            open.toggle(ui);
                        }
                        let is_open = open.is_open();
                        let icon = if is_open { Icon::FolderOpen } else { Icon::Folder };
                        icons::paint(ui.painter(), icon, egui::Rect::from_center_size(egui::pos2(row.left() + 18.0, row.center().y), egui::vec2(18.0, 18.0)), p.weak);
                        ui.painter().text(egui::pos2(row.left() + 40.0, row.center().y), egui::Align2::LEFT_CENTER, &name, egui::FontId::proportional(15.0), p.text);
                        // hovering the row reveals a + that starts a thread in this project
                        if conn.is_some() && ui.rect_contains_pointer(row) {
                            let b = egui::Rect::from_center_size(egui::pos2(row.right() - 14.0, row.center().y), egui::vec2(22.0, 22.0));
                            let r = ui.interact(b, ui.make_persistent_id(("group_add", &pid)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("New thread"));
                            if r.hovered() {
                                ui.painter().rect_filled(b, 6.0, p.bubble);
                            }
                            icons::paint(ui.painter(), Icon::Plus, egui::Rect::from_center_size(b.center(), egui::vec2(14.0, 14.0)), if r.hovered() { p.text } else { p.weak });
                            if r.clicked() {
                                actions.push(Action::NewThreadIn(pid.clone()));
                            }
                        }
                        resp.context_menu(|ui| {
                            ui.set_width(200.0);
                            if menu_row(ui, Icon::Pin, if pinned { tr("Unpin") } else { tr("Pin") }, &p) {
                                actions.push(Action::PinProject(id.clone()));
                                ui.close();
                            }
                            if menu_row(ui, Icon::Gear, tr("Edit"), &p) {
                                actions.push(Action::EditProject(id.clone()));
                                ui.close();
                            }
                            ui.separator();
                            if menu_row(ui, Icon::FolderOpen, tr("Show in Finder"), &p) {
                                actions.push(Action::RevealProject(id.clone()));
                                ui.close();
                            }
                            ui.separator();
                            if menu_row(ui, Icon::Close, tr("Remove project"), &p) {
                                actions.push(Action::RemoveProject(id.clone()));
                                ui.close();
                            }
                        });
                        open.store(ui.ctx());
                        open.show_body_indented(&resp, ui, |ui| thread_rows(ui, &threads, actions, selected_id.as_deref()));
                    }
                });
            });
            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                let height = icons::LABELLED_ROW_HEIGHT;
                let width = ui.available_width();
                let (row, ring) = ui.allocate_ui_with_layout(egui::vec2(width, height), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let update = self.update.available.lock().unwrap().clone();
                    let gap = ui.spacing().item_spacing.x;
                    let extra = if update.is_some() { UPDATE_BUTTON_SIZE + gap } else { 0.0 };
                    let settings_width = (width - height - gap - extra).max(0.0);
                    let row = ui.allocate_ui(egui::vec2(settings_width, height), |ui| {
                        icons::labelled_row(ui, Icon::Gear, tr("Settings"), &p).on_hover_text(tr("Settings (Cmd+,)"))
                    }).inner;
                    if let Some(u) = update {
                        update_button(ui, &u, &p);
                    }
                    let (_, ring) = ui.allocate_exact_size(egui::vec2(height, height), egui::Sense::click());
                    (row, ring.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("Usage")))
                }).inner;
                let spot = ring.rect;
                let thread = self.state.selected.as_ref().and_then(|id| self.state.thread(id));
                // the account's nearest quota window when the agent reports one, else the context window
                let quota = thread.and_then(|t| self.state.limits.iter().find(|(k, _)| *k == t.connection)).and_then(|(_, w)| w.first()).map(|w| w.used as f32);
                let frac = quota.or_else(|| thread.and_then(|t| t.usage).map(|(u, s)| u as f32 / s.max(1) as f32)).unwrap_or(0.0).clamp(0.0, 1.0);
                if ring.hovered() {
                    ui.painter().rect_filled(spot, 8.0, p.bubble);
                }
                ring_gauge(ui.painter(), spot.center(), 6.75, frac, if frac >= 0.9 { p.bad } else if frac >= 0.7 { p.warn_line } else { p.accent }, p.line);
                if ring.clicked() {
                    self.settings_page = SETTINGS_PAGES.iter().position(|pg| pg.title == "Usage").unwrap_or(0);
                    self.settings_open = true;
                } else if row.clicked() {
                    self.settings_open = true;
                }
            });
        });
        // dragged narrower than the least it can be: it folds away (and forgets that width)
        let bounds = sidebar_resp.response.rect;
        let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
        // Match egui's top panel separator, drawn just inside the panel edge.
        let offset = BAR_HEIGHT - stroke.width * 0.5;
        ui.painter().hline(bounds.x_range(), bounds.top() + offset, stroke);
        ui.painter().hline(bounds.x_range(), bounds.bottom() - offset, stroke);
        self.side_w = bounds.width();
        if self.side_w < SIDE_MIN {
            self.sidebar_open = false;
            self.side_gen += 1;
            self.side_w = 310.0;
        }
    }

    /// The project whose folder code mode shows: the chosen one, else the open thread's, else the first.
    fn code_project(&mut self) -> Option<crate::model::Project> {
        let valid = |id: &String| self.state.project(id).is_some();
        let id = self.code.project.clone().filter(valid).or_else(|| self.state.selected.as_ref().and_then(|t| self.state.thread(t)).and_then(|t| t.project.clone()).filter(valid)).or_else(|| self.state.projects.first().map(|p| p.id.clone()));
        self.code.set_project(id.clone());
        id.and_then(|id| self.state.project(&id).cloned())
    }

    /// Code mode, right: the explorer, on the right-hand side of the window.
    fn code_explorer_panel(&mut self, ui: &mut egui::Ui) {
        let p = theme::pal(ui);
        let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin { left: 10, right: 10, top: 8, bottom: 12 });
        let side = if self.sidebar_open { self.side_w } else { 0.0 };
        let max_w = (ui.ctx().content_rect().width() - side - CENTER_MIN).clamp(EXPLORER_MIN, 560.0);
        if !self.explorer_folded {
            let r = egui::Panel::right("code_explorer").resizable(true).default_size(300.0).size_range(EXPLORER_MIN..=max_w).frame(frame).show(ui, |ui| self.code_sidebar(ui, &p));
            self.code_w = r.response.rect.width();
        }
        // files chosen with "Add file to chat": their paths go into the message, and chat shows
        let refs = std::mem::take(&mut self.code.chat_refs);
        if !refs.is_empty() {
            for f in refs {
                if !self.draft.files.contains(&f) {
                    self.draft.files.push(f);
                }
            }
            self.focus_box = true;
            self.code.file_front = false;
        }
    }

    /// The project and its files (the explorer in code mode, the changes list in source control).
    fn code_sidebar(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let project = self.code_project();
        let scm = self.state.scm_mode;
        ui.horizontal(|ui| {
            ui.set_height(30.0);
            ui.spacing_mut().item_spacing.x = 3.0;
            ui.label(RichText::new(if scm { tr("Source control") } else { tr("Explorer") }).size(14.0).bold().color(p.weak));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icons::button(ui, Icon::Refresh, tr("Refresh"), false, p).clicked() {
                    self.code.refresh();
                    self.scm.refresh();
                }
                if let (false, Some(pr)) = (scm, &project) {
                    let root = std::path::PathBuf::from(&pr.path);
                    if icons::button(ui, Icon::FolderPlus, tr("New folder"), false, p).clicked() {
                        self.code.begin(crate::code::FileOp::NewDir(root.clone()));
                    }
                    if icons::button(ui, Icon::FilePlus, tr("New file"), false, p).clicked() {
                        self.code.begin(crate::code::FileOp::NewFile(root));
                    }
                }
            });
        });
        ui.add_space(4.0);
        // which project's folder
        let name = project.as_ref().map(|p| p.name.clone()).unwrap_or_else(|| tr("No project").to_string());
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        ui.painter().rect(rect, 9.0, if resp.hovered() { p.bubble } else { p.card }, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
        icons::paint(ui.painter(), Icon::Folder, egui::Rect::from_center_size(rect.left_center() + egui::vec2(16.0, 0.0), egui::vec2(16.0, 16.0)), p.accent);
        ui.painter().text(rect.left_center() + egui::vec2(32.0, 0.0), egui::Align2::LEFT_CENTER, &name, egui::FontId::proportional(14.0), p.text);
        icons::paint(ui.painter(), Icon::ChevronDown, egui::Rect::from_center_size(rect.right_center() - egui::vec2(16.0, 0.0), egui::vec2(14.0, 14.0)), p.weak);
        let mut pick = None;
        let mut add = false;
        egui::Popup::menu(&resp).align(egui::RectAlign::BOTTOM_START).show(|ui| {
            ui.set_width(240.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            // roomy rows: the text sits well inside its highlight
            let row = |ui: &mut egui::Ui, icon: Option<Icon>, text: &str, on: bool| -> bool {
                let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                if on {
                    ui.painter().rect_filled(r, 8.0, p.accent.gamma_multiply(0.25));
                } else if resp.hovered() {
                    ui.painter().rect_filled(r, 8.0, p.bubble);
                }
                let mut x = r.left() + 14.0;
                if let Some(i) = icon {
                    icons::paint(ui.painter(), i, egui::Rect::from_center_size(egui::pos2(x + 8.0, r.center().y), egui::vec2(16.0, 16.0)), if on { p.accent } else { p.weak });
                    x += 26.0;
                }
                ui.painter().text(egui::pos2(x, r.center().y), egui::Align2::LEFT_CENTER, text, egui::FontId::proportional(14.0), p.text);
                resp.clicked()
            };
            ui.add_space(4.0);
            for pr in &self.state.projects {
                if row(ui, Some(Icon::Folder), &pr.name, project.as_ref().is_some_and(|c| c.id == pr.id)) {
                    pick = Some(pr.id.clone());
                    ui.close();
                }
            }
            ui.add_space(2.0);
            ui.separator();
            ui.add_space(2.0);
            if row(ui, Some(Icon::FolderPlus), tr("Add project…"), false) {
                add = true;
                ui.close();
            }
            ui.add_space(4.0);
        });
        if let Some(id) = pick {
            self.code.set_project(Some(id.clone()));
            self.code.project = Some(id);
        }
        if add {
            self.adding_project = true;
        }
        ui.add_space(8.0);
        self.scm.set_dirs(project.as_ref().map(|pr| pr.roots().into_iter().map(std::path::PathBuf::from).collect()).unwrap_or_default());
        match &project {
            Some(_) if scm => {
                let h = (ui.available_height() - BAR_HEIGHT).max(60.0);
                ui.allocate_ui(egui::vec2(ui.available_width(), h), |ui| self.scm.sidebar(ui, p));
                if let Some(f) = self.scm.open_request.take() {
                    self.code.open(&f);
                    self.state.scm_mode = false;
                    self.state.code_mode = true;
                    self.dirty = true;
                }
            }
            Some(pr) => {
                let roots: Vec<std::path::PathBuf> = pr.roots().into_iter().map(std::path::PathBuf::from).collect();
                let ctx = ui.ctx().clone();
                self.scm.poll(&ctx);
                let scm = &self.scm;
                ui.allocate_ui(egui::vec2(ui.available_width(), ui.available_height().max(60.0)), |ui| self.code.explorer(ui, &roots, scm, p));
            }
            None => {
                ui.label(RichText::new(tr("Add a project to browse its files.")).color(p.weak));
            }
        }
        if !scm {
            return;
        }
        ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
            if icons::labelled_row(ui, Icon::Gear, tr("Settings"), p).on_hover_text(tr("Settings (Cmd+,)")).clicked() {
                self.settings_open = true;
            }
        });
    }

    /// Source control, centre: the diff of the chosen file.
    fn scm_panel(&mut self, ui: &mut egui::Ui) {
        let p = theme::pal(ui);
        let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin { left: 14, right: 14, top: 10, bottom: 8 });
        egui::CentralPanel::default().frame(frame).show(ui, |ui| self.scm.panel(ui, &p));
    }

    /// The connected agent that predicts code: the open thread's if it is live, else a live one of the
    /// code project, else any live one.
    fn completion_thread(&self) -> Option<String> {
        let live = |t: &&crate::model::Thread| t.live;
        let project = self.code.project.clone();
        self.state.selected.as_ref().and_then(|id| self.state.thread(id)).filter(|t| t.live && (project.is_none() || t.project == project)).map(|t| t.id.clone())
            .or_else(|| self.state.threads.iter().filter(live).find(|t| project.is_some() && t.project == project).map(|t| t.id.clone()))
            .or_else(|| self.state.threads.iter().find(live).map(|t| t.id.clone()))
    }

    /// Code mode, centre: the editor.
    fn code_panel(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let p = theme::pal(ui);
        if self.code.tabs.is_empty() {
            self.code.file_front = false;
        }
        if self.code.has_prompt() {
            let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin { left: 14, right: 14, top: 6, bottom: 4 });
            egui::Panel::top("code_close").frame(frame).show_separator_line(false).show(ui, |ui| self.code.close_prompt(ui, &p));
        }
        if !self.code.file_front {
            self.main_panel(ui, actions);
            self.code.dialogs(ui.ctx(), &p);
            return;
        }
        let roots: Vec<std::path::PathBuf> = self.code_project().map(|pr| pr.roots().into_iter().map(std::path::PathBuf::from).collect()).unwrap_or_default();
        let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin { left: 14, right: 14, top: 4, bottom: 8 });
        let thread = if self.state.inline_suggest { self.completion_thread() } else { None };
        self.code.inline_on = thread.is_some();
        egui::CentralPanel::default().frame(frame).show(ui, |ui| self.code.editor(ui, &roots, &p));
        if let (Some(thread), Some(r)) = (thread, self.code.completion_req.take()) {
            self.backend.send(Cmd::Complete { thread, id: r.id, name: r.name, lang: r.lang, prefix: r.prefix, suffix: r.suffix });
        }
        if let Some((name, lang, text)) = self.code.to_chat.take() {
            let lang = if lang.eq_ignore_ascii_case("plain text") || lang.eq_ignore_ascii_case("text") { String::new() } else { lang.to_lowercase() };
            if !self.draft.text.is_empty() && !self.draft.text.ends_with('\n') {
                self.draft.text.push('\n');
            }
            self.draft.text.push_str(&format!("{name}:\n```{lang}\n{}\n```\n", text.trim_end_matches('\n')));
        }
        self.code.dialogs(ui.ctx(), &p);
    }

    /// The right-hand pane: a tab strip with a "+" launcher, the front tab below it, or the
    /// launcher itself when no tab is open.
    fn side_pane(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let Some(id) = self.state.selected.clone().filter(|s| (self.pane_open || self.pane_t > 0.0) && self.state.thread(s).is_some()) else { return };
        let p = theme::pal(ui);
        let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin { left: 12, right: 12, top: 8, bottom: 12 });
        let maximized = self.pane_max;
        let (t, pane_w) = (self.pane_t, self.pane_w);
        let side = if self.sidebar_open { self.side_w } else { 0.0 };
        let max_w = (ui.ctx().content_rect().width() - side - CENTER_MIN).max(PANE_MIN).min(900.0);
        let body = |ui: &mut egui::Ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                // window controls keep the right edge; the tabs take what is left
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icons::button(ui, Icon::PaneRight, tr("Hide the side panel"), false, &p).clicked() {
                        actions.push(Action::TogglePane);
                    }
                    let (icon, tip) = if maximized { (Icon::Shrink, tr("Show the session")) } else { (Icon::Expand, tr("Fill the window")) };
                    if icons::button(ui, icon, tip, false, &p).clicked() {
                        actions.push(Action::TogglePaneMax);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (pane, icon, label, open) in [(Pane::Changes, Icon::Diff, "Changes", self.changes_open), (Pane::Browser, Icon::Globe, "Browser", self.browser_open), (Pane::Terminal, Icon::Terminal, "Terminal", self.terminal_open), (Pane::Simulator, Icon::Phone, "iOS Simulator", self.sim_open)] {
                            if !open {
                                continue;
                            }
                            if pane == Pane::Terminal {
                                // one tab per shell
                                let (thread, shells): (String, Vec<(String, bool, Option<String>)>) = match self.state.thread(&id) {
                                    Some(t) => (id.clone(), t.terminals.iter().map(|x| (x.id.clone(), t.active_term.as_deref().or(t.terminals.last().map(|l| l.id.as_str())) == Some(x.id.as_str()), x.name.clone())).collect()),
                                    None => (id.clone(), vec![]),
                                };
                                if shells.is_empty() {
                                    match tab(ui, icon, tr(label), self.active == pane, &p) {
                                        TabClick::Select => actions.push(Action::OpenTab(pane)),
                                        TabClick::Close => actions.push(Action::CloseTab(pane)),
                                        TabClick::None => {}
                                    }
                                }
                                // the user's own tabs are numbered; an agent's terminal carries the agent's name for it
                                let mut mine = 0;
                                for (tid, front, agent_name) in shells.iter() {
                                    let name = match agent_name {
                                        Some(a) => format!("{a} · {}", tr("Agent")),
                                        None => {
                                            mine += 1;
                                            if mine == 1 { tr(label).to_string() } else { format!("{} {mine}", tr(label)) }
                                        }
                                    };
                                    match tab(ui, icon, &name, self.active == pane && *front, &p) {
                                        TabClick::Select => actions.push(Action::SelectTerm(thread.clone(), tid.clone())),
                                        TabClick::Close => actions.push(Action::CloseTerm(thread.clone(), tid.clone())),
                                        TabClick::None => {}
                                    }
                                }
                                continue;
                            }
                            match tab(ui, icon, tr(label), self.active == pane, &p) {
                                TabClick::Select => actions.push(Action::OpenTab(pane)),
                                TabClick::Close => actions.push(Action::CloseTab(pane)),
                                TabClick::None => {}
                            }
                        }
                        let plus = icons::button(ui, Icon::Plus, tr("Open a panel"), false, &p);
                        egui::Popup::menu(&plus).show(|ui| {
                            ui.set_min_width(250.0);
                            launcher(ui, actions, &p, self.terminal_open.then_some(id.as_str()));
                        });
                    });
                });
            });
            ui.add_space(6.0);
            if !self.any_open() {
                ui.add_space((ui.available_height() / 3.0 - 60.0).max(10.0));
                ui.vertical_centered(|ui| {
                    ui.allocate_ui_with_layout(egui::vec2(260.0, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| launcher(ui, actions, &p, self.terminal_open.then_some(id.as_str())));
                });
                return;
            }
            match self.active {
                Pane::Changes if self.changes_open => self.changes_body(ui, actions, &id),
                Pane::Terminal if self.terminal_open => self.terminal_body(ui, actions, &id),
                Pane::Browser if self.browser_open => self.device_body(ui, devices::Kind::Browser),
                Pane::Simulator if self.sim_open => self.device_body(ui, devices::Kind::Simulator),
                _ => {}
            }
        };
        if maximized {
            egui::CentralPanel::default().frame(frame).show(ui, body);
        } else {
            if t < 1.0 {
                // sliding in or out
                egui::Panel::right("pane").frame(frame).exact_size((pane_w * t).max(1.0)).show(ui, |_| {});
            } else {
                let r = egui::Panel::right("pane").frame(frame).resizable(true).default_size(pane_w).size_range(PANE_MIN..=max_w).show(ui, body);
                self.pane_w = r.response.rect.width();
            }
        }
    }

    /// The browser and the iOS Simulator the agent drives: their picture, and the user's own taps on it.
    fn device_body(&mut self, ui: &mut egui::Ui, kind: devices::Kind) {
        use devices::{Input, Kind};
        let p = theme::pal(ui);
        devices::set_ctx(ui.ctx());
        devices::poll(kind);
        ui.ctx().request_repaint_after(Duration::from_millis(500));
        let v = devices::view(kind);
        let slot = kind as usize;
        if self.dev_tex[slot].as_ref().is_none_or(|(seq, _)| *seq != v.seq) {
            if let Some(img) = v.image.as_ref().and_then(|b| attach::decode_bytes(b).ok()) {
                self.dev_tex[slot] = Some((v.seq, ui.ctx().load_texture(if kind == Kind::Browser { "browser-view" } else { "sim-view" }, img, egui::TextureOptions::LINEAR)));
            }
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if kind == Kind::Browser {
                if icons::button(ui, Icon::ChevronLeft, tr("Back"), false, &p).clicked() {
                    devices::user(kind, Input::Back);
                }
                if icons::button(ui, Icon::ChevronRight, tr("Forward"), false, &p).clicked() {
                    devices::user(kind, Input::Forward);
                }
                if icons::button(ui, Icon::Refresh, tr("Reload"), false, &p).clicked() {
                    devices::user(kind, Input::Reload);
                }
                let id = ui.make_persistent_id("browser-url");
                if !ui.memory(|m| m.has_focus(id)) {
                    self.browser_url = v.url.clone();
                }
                let out = ui.add(egui::TextEdit::singleline(&mut self.browser_url).id(id).hint_text(tr("Type a URL")).desired_width(f32::INFINITY));
                if out.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !self.browser_url.trim().is_empty() {
                    devices::user(kind, Input::Navigate(self.browser_url.clone()));
                }
            } else {
                if ui.button(tr("Boot a simulator")).clicked() {
                    devices::user(kind, Input::Boot);
                }
                ui.label(RichText::new(tr("The agent can install and run your app here.")).small().color(p.weak));
            }
        });
        ui.add_space(6.0);
        let Some((_, tex)) = self.dev_tex[slot].as_ref() else {
            let msg = if !v.status.is_empty() {
                tr(&v.status).to_string()
            } else if kind == Kind::Browser {
                tr("Type a URL above, or ask the agent to open a page.").to_string()
            } else {
                tr("No simulator is running. Boot one to start.").to_string()
            };
            ui.add_space(24.0);
            ui.vertical_centered(|ui| ui.label(RichText::new(msg).color(p.weak)));
            return;
        };
        let size = tex.size_vec2();
        let avail = ui.available_size();
        let scale = (avail.x / size.x).min(avail.y / size.y).min(if kind == Kind::Simulator { 1.6 } else { 4.0 });
        let shown = size * scale;
        let slot_rect = ui.allocate_space(avail).1;
        let rect = egui::Rect::from_min_size(egui::pos2(slot_rect.center().x - shown.x / 2.0, slot_rect.top()), shown);
        let resp = ui.interact(rect, ui.make_persistent_id(("device-pic", slot)), egui::Sense::click_and_drag());
        ui.painter().image(tex.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
        ui.painter().rect_stroke(rect, 4.0, egui::Stroke::new(1.0, p.weak.gamma_multiply(0.4)), egui::StrokeKind::Outside);
        let to_px = |pos: egui::Pos2| ((pos.x - rect.left()) / scale, (pos.y - rect.top()) / scale);
        if kind == Kind::Browser {
            if resp.clicked() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    let (x, y) = to_px(pos);
                    devices::user(kind, Input::Click(x, y));
                }
            }
            if resp.hovered() {
                let dy = ui.input(|i| i.smooth_scroll_delta.y);
                if dy.abs() > 0.5 {
                    devices::user(kind, Input::Scroll(-dy / scale));
                }
            }
        } else {
            if resp.drag_started() {
                self.sim_drag = resp.interact_pointer_pos();
            }
            if resp.clicked() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    let (x, y) = to_px(pos);
                    devices::user(kind, Input::Click(x, y));
                }
            } else if resp.drag_stopped() {
                if let (Some(a), Some(b)) = (self.sim_drag.take(), resp.interact_pointer_pos()) {
                    let (x, y) = to_px(a);
                    let (x2, y2) = to_px(b);
                    devices::user(kind, Input::Swipe(x, y, x2, y2));
                }
            }
        }
    }

    fn terminal_body(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, id: &str) {
        let id = id.to_string();
        let Some(t) = self.state.thread(&id) else { return };
        // a thread that connected after the panel was opened gets its shell now
        if t.live && t.terminals.is_empty() && t.terminal_error.is_none() {
            let thread = id.clone();
            self.start_terminal(&thread);
        }
        let Some(t) = self.state.thread(&id) else { return };
        let p = theme::pal(ui);
        {
            let active = t.active_term.as_deref().and_then(|a| t.terminals.iter().find(|x| x.id == a)).or_else(|| t.terminals.last());
            let Some(term) = active else {
                ui.add_space(8.0);
                let msg = match (&t.terminal_error, t.live) {
                    (Some(e), _) => trf("Cannot open a terminal: {}", &[e]),
                    (None, true) => tr("Starting a shell…").to_string(),
                    (None, false) => tr("Send a message first: the shell runs on the machine the agent runs on.").to_string(),
                };
                ui.label(RichText::new(msg).weak());
                return;
            };
            // the terminal keeps its own slate look, whatever the window's theme
            let _ = &p;
            for o in terminal::show(ui, term, crate::termview::BG, crate::termview::FG, crate::termview::SELECTION, true) {
                actions.push(match o {
                    terminal::Out::Input(data) => Action::TermInput { thread: id.clone(), id: term.id.clone(), data },
                    terminal::Out::Resize { cols, rows } => Action::TermResize { thread: id.clone(), id: term.id.clone(), cols, rows },
                    terminal::Out::Restart => Action::TermRestart(id.clone(), term.id.clone()),
                });
            }
        }
    }

    fn changes_body(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, id: &str) {
        let id = id.to_string();
        let Some(t) = self.state.thread(&id) else { return };
        let p = theme::pal(ui);
        let focus = self.focus_file.clone();
        {
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled(t.live, egui::Button::new(RichText::new(tr("Checkpoint")).small())).clicked() {
                        actions.push(Action::Checkpoint(id.clone()));
                    }
                    if icons::button(ui, Icon::Refresh, tr("Refresh changes"), false, &p).clicked() {
                        actions.push(Action::RefreshDiff);
                    }
                });
            });
            ui.add_space(4.0);
            if !t.live {
                let waiting = t.connecting || self.reconnect.contains_key(&id);
                ui.label(RichText::new(if waiting { tr("connecting…") } else { tr("Send a message first: changes are read from the machine the agent runs on.") }).color(p.weak));
                return;
            }
            let label_of = |c: &Compare| match c {
                Compare::Latest => tr("Since the latest checkpoint").to_string(),
                Compare::Head => tr("Since the last commit (HEAD)").to_string(),
                Compare::Checkpoint(cid) => t.checkpoints.iter().find(|c| &c.id == cid).map(|c| c.label.clone()).unwrap_or_else(|| tr("A checkpoint").into()),
            };
            ui.scope(|ui| {
                // Keep the button outlines and dropdown arrow stationary across pointer states.
                let widgets = &mut ui.visuals_mut().widgets;
                for state in [&mut widgets.inactive, &mut widgets.hovered, &mut widgets.active, &mut widgets.open] {
                    state.expansion = 0.0;
                    state.bg_stroke = egui::Stroke::new(1.0, p.line);
                }
                egui::ComboBox::from_id_salt("compare").width(ui.available_width()).selected_text(label_of(&self.compare)).show_ui(ui, |ui| {
                    for c in [Compare::Latest, Compare::Head] {
                        if ui.selectable_label(self.compare == c, label_of(&c)).clicked() {
                            actions.push(Action::Compare(c));
                        }
                    }
                    for cp in t.checkpoints.iter().rev() {
                        let c = Compare::Checkpoint(cp.id.clone());
                        if ui.selectable_label(self.compare == c, &cp.label).clicked() {
                            actions.push(Action::Compare(c));
                        }
                    }
                });
                // restoring needs a checkpoint to restore to
                let target = match &self.compare {
                    Compare::Head => None,
                    Compare::Checkpoint(cid) => t.checkpoints.iter().find(|c| &c.id == cid),
                    Compare::Latest => t.checkpoints.last(),
                };
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.visuals_mut().widgets.inactive.weak_bg_fill = p.card;
                    let button = egui::Button::new(RichText::new(tr("Restore files to this point")).color(if target.is_some() { p.bad } else { p.weak })).stroke(egui::Stroke::new(1.0, p.line));
                    if ui.add_enabled(target.is_some(), button).clicked() {
                        if let Some(c) = target {
                            actions.push(Action::AskRestore { thread: id.clone(), id: c.id.clone(), label: c.label.clone() });
                        }
                    }
                });
            });
            if let Some(note) = &t.restore_note {
                ui.label(RichText::new(note).small().color(p.weak));
            }
            ui.add_space(6.0);
            match &t.diff {
                None => {
                    ui.label(RichText::new(tr("Loading…")).color(p.weak));
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(e).color(p.bad));
                }
                Some(Ok(d)) if d.files.is_empty() => {
                    ui.label(RichText::new(tr("No changes.")).color(p.weak));
                }
                Some(Ok(d)) => {
                    let (a, r) = d.files.iter().fold((0, 0), |(a, r), f| (a + f.additions, r + f.deletions));
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(trf(if d.files.len() == 1 { "{} file changed" } else { "{} files changed" }, &[&d.files.len().to_string()])).color(p.weak));
                        ui.label(RichText::new(format!("+{a}")).color(p.ok).bold());
                        ui.label(RichText::new(format!("-{r}")).color(p.bad).bold());
                    });
                    ui.add_space(4.0);
                    if let Some(path) = &focus {
                        ui.horizontal(|ui| {
                            if ui.add(egui::Button::new(RichText::new(format!("\u{2039} {}", tr("All changes")))).frame(false)).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                actions.push(Action::ClearFocus);
                            }
                            ui.add(egui::Label::new(RichText::new(path).small().color(p.weak)).truncate());
                        });
                        if !d.files.iter().any(|f| &f.path == path) {
                            ui.label(RichText::new(tr("No changes in this file.")).color(p.weak));
                        }
                    }
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        for f in d.files.iter().filter(|f| focus.as_deref().is_none_or(|x| x == f.path)) {
                            let open = focus.is_some() || d.files.len() <= 3 || d.files.first().is_some_and(|x| x.path == f.path) || d.files.get(1).is_some_and(|x| x.path == f.path);
                            let state_id = ui.make_persistent_id(("file", &f.path));
                            let state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), state_id, open);
                            egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(10).inner_margin(Margin::same(8)).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                let mut state = state;
                                if focus.is_some() {
                                    state.set_open(true);
                                }
                                let header = ui.horizontal(|ui| {
                                    state.show_toggle_button(ui, icons::chevron_icon);
                                    {
                                        let (badge, color) = match f.status.as_str() {
                                            "A" => ("A", p.ok),
                                            "D" => ("D", p.bad),
                                            "R" => ("R", p.accent),
                                            _ => ("M", p.accent),
                                        };
                                        egui::Frame::new().fill(color.gamma_multiply(0.2)).corner_radius(4).inner_margin(Margin::symmetric(5, 1)).show(ui, |ui| {
                                            ui.label(RichText::new(badge).small().bold().color(color));
                                        });
                                        let (dir, name) = f.path.rsplit_once('/').map(|(d, n)| (format!("{d}/"), n.to_string())).unwrap_or((String::new(), f.path.clone()));
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            ui.label(RichText::new(format!("-{}", f.deletions)).small().color(p.bad));
                                            ui.label(RichText::new(format!("+{}", f.additions)).small().color(p.ok));
                                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                                ui.add(egui::Label::new(RichText::new(format!("{dir}{name}"))).truncate());
                                            });
                                        });
                                    }
                                });
                                state.show_body_indented(&header.response, ui, |ui| {
                                    let Some(patch) = d.patch.iter().find(|p| p.path == f.path) else { return };
                                    diff_lines(ui, patch, &p);
                                });
                            });
                            ui.add_space(6.0);
                        }
                    });
                }
            }
        }
    }

    /// Projects (pick one for new threads, add, remove) and the connection, as one menu.
    /// The project a thread (or, for an empty id, the next new thread) works in.
    fn target_project(&self, id: &str) -> Option<String> {
        let own = if id.is_empty() { self.draft.new_project.clone() } else { self.state.thread(id).and_then(|t| t.project.clone()) };
        own.filter(|p| self.state.project(p).is_some())
    }

    fn target_connection(&self, id: &str) -> Option<String> {
        if id.is_empty() {
            return self.connection_for_new();
        }
        self.state.thread(id).map(|t| t.connection.clone()).filter(|c| self.state.connection(c).is_some())
    }

    /// Chooses the project and/or connection of a thread that has not started yet, and always of
    /// the next new thread. The agent of an empty thread is restarted so it works in the new place.
    fn set_target(&mut self, id: &str, project: Option<Option<String>>, connection: Option<String>) {
        if let Some(p) = &project {
            self.draft.new_project = p.clone();
        }
        if let Some(c) = &connection {
            self.draft.new_connection = Some(c.clone());
        }
        self.dirty = true;
        if id.is_empty() {
            return;
        }
        let Some(t) = self.state.thread_mut(id) else { return };
        if !t.items.is_empty() || t.busy {
            return;
        }
        if let Some(p) = project {
            t.project = p;
        }
        if let Some(c) = connection {
            t.connection = c;
        }
        let was_open = t.live || t.connecting;
        t.live = false;
        t.connecting = false;
        t.takes_images = None;
        t.session = None;
        t.choices = Default::default();
        if was_open {
            self.backend.send(Cmd::Close { thread: id.to_string() });
        }
        self.started.remove(id);
    }

    fn project_menu(&mut self, ui: &mut egui::Ui, p: &theme::Palette, target: &str) {
        ui.set_width(250.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        let mut remove = None;
        let mut pick: Option<Option<String>> = None;
        let current = self.target_project(target);
        // search box; focused when the menu opens
        let focus_key = egui::Id::NULL.with("project_search_focus");
        egui::Frame::new().fill(p.side).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(9).inner_margin(Margin::symmetric(8, 0)).show(ui, |ui| {
            ui.set_height(30.0);
            ui.horizontal_centered(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(15.0, 15.0), egui::Sense::hover());
                icons::paint(ui.painter(), Icon::Search, r, p.weak);
                ui.add_space(4.0);
                let edit = ui.add(egui::TextEdit::singleline(&mut self.draft.project_search).hint_text(tr("Search folders…")).frame(egui::Frame::new()).desired_width(f32::INFINITY));
                if ui.ctx().data_mut(|d| d.get_temp::<bool>(focus_key)).unwrap_or(false) {
                    edit.request_focus();
                    ui.ctx().data_mut(|d| d.insert_temp(focus_key, false));
                }
            });
        });
        ui.add_space(4.0);
        if menu_row(ui, Icon::Close, tr("No project"), p) {
            pick = Some(None);
            ui.close();
        }
        // most recently used first: the newest thread of a project says when it was last used
        let needle = self.draft.project_search.trim().to_lowercase();
        let mut projects: Vec<(i64, crate::model::Project)> = self
            .state
            .projects
            .iter()
            .enumerate()
            .map(|(i, pr)| {
                let used = self.state.threads.iter().rposition(|t| t.project.as_deref() == Some(pr.id.as_str())).map_or(-1, |n| n as i64);
                (used * 1000 + i as i64, pr.clone())
            })
            .filter(|(_, pr)| needle.is_empty() || pr.name.to_lowercase().contains(&needle) || pr.roots().iter().any(|r| r.to_lowercase().contains(&needle)))
            .collect();
        projects.sort_by(|a, b| b.0.cmp(&a.0));
        if !projects.is_empty() {
            ui.add_space(4.0);
            ui.label(RichText::new(tr("Recent")).small().color(p.weak));
        } else if !needle.is_empty() {
            ui.add_space(4.0);
            ui.label(RichText::new(tr("No matching folder")).small().color(p.weak));
        }
        for (_, pr) in projects {
            let selected = current.as_deref() == Some(pr.id.as_str());
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(pr.roots().join("\n"));
            if resp.hovered() {
                ui.painter().rect_filled(rect, 8.0, p.bubble);
            }
            icons::paint(ui.painter(), Icon::Folder, egui::Rect::from_center_size(rect.left_center() + egui::vec2(18.0, 0.0), egui::vec2(16.0, 16.0)), p.weak);
            ui.painter().text(rect.left_center() + egui::vec2(34.0, 0.0), egui::Align2::LEFT_CENTER, &pr.name, egui::TextStyle::Body.resolve(ui.style()), p.text);
            let right = egui::Rect::from_center_size(rect.right_center() - egui::vec2(18.0, 0.0), egui::vec2(22.0, 22.0));
            let over_trash = resp.hovered() && ui.input(|i| i.pointer.hover_pos()).is_some_and(|h| right.contains(h));
            if resp.hovered() {
                icons::paint(ui.painter(), Icon::Trash, right, if over_trash { p.bad } else { p.weak });
            } else if selected {
                icons::paint(ui.painter(), Icon::Check, right, p.accent);
            }
            if resp.clicked() {
                if over_trash {
                    remove = Some(pr.id.clone());
                } else {
                    pick = Some(Some(pr.id.clone()));
                    ui.close();
                }
            }
        }
        ui.add_space(4.0);
        ui.separator();
        if menu_row(ui, Icon::Plus, tr("Add project…"), p) {
            self.adding_project = true;
            ui.close();
        }
        if let Some(pick) = pick {
            self.set_target(target, Some(pick), None);
        }
        if let Some(id) = remove {
            if current.as_deref() == Some(id.as_str()) {
                self.set_target(target, Some(None), None);
            }
            if self.draft.new_project.as_deref() == Some(id.as_str()) {
                self.draft.new_project = None;
            }
            self.state.delete_project(&id);
            self.dirty = true;
        }
    }

    /// "Add a project": a folder picked on this computer (when the proxy runs here), or a path typed
    /// for a proxy on another machine.
    fn add_project_dialog(&mut self, ctx: &egui::Context) {
        if !self.adding_project {
            return;
        }
        let p = palette_of(ctx);
        let mut close = scrim(ctx, "add_project_scrim");
        let editing = self.editing_project.clone();
        let heading = if editing.is_some() { tr("Edit project") } else { tr("Create project") };
        egui::Window::new(heading).order(egui::Order::Foreground).title_bar(false).frame(egui::Frame::window(&ctx.global_style()).corner_radius(16).inner_margin(Margin::same(20))).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).fixed_size([460.0, 0.0]).show(ctx, |ui| {
            const ROW_H: f32 = 38.0;
            const BUTTON_H: f32 = 32.0;
            for style in [egui::TextStyle::Body, egui::TextStyle::Button] {
                ui.style_mut().text_styles.insert(style, egui::FontId::proportional(14.0));
            }
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 0.0);
            // title and close
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.label(RichText::new(heading).size(17.0).bold());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (r, resp) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
                    icons::paint(ui.painter(), Icon::Close, egui::Rect::from_center_size(r.center(), egui::vec2(14.0, 14.0)), if resp.hovered() { p.text } else { p.weak });
                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        close = true;
                    }
                });
            });
            ui.add_space(14.0);
            // the name, with a folder glyph in a cell on the left
            let width = ui.available_width();
            let (row, _) = ui.allocate_exact_size(egui::vec2(width, ROW_H), egui::Sense::hover());
            let stroke = egui::Stroke::new(1.0, p.line);
            ui.painter().rect(row, 10.0, p.card, stroke, egui::StrokeKind::Inside);
            let cell = egui::Rect::from_min_size(row.min, egui::vec2(ROW_H, ROW_H));
            ui.painter().vline(cell.right(), row.y_range(), stroke);
            icons::paint(ui.painter(), Icon::Folder, egui::Rect::from_center_size(cell.center(), egui::vec2(18.0, 18.0)), p.text);
            let edit = egui::Rect::from_min_max(egui::pos2(cell.right() + 8.0, row.top() + 4.0), egui::pos2(row.right() - 8.0, row.bottom() - 4.0));
            ui.put(edit, egui::TextEdit::singleline(&mut self.add_project.name).hint_text(tr("Project name")).frame(egui::Frame::NONE).desired_width(edit.width()).align(egui::Align2::LEFT_CENTER));
            ui.add_space(16.0);
            // "Source folders" on the left, where they live on the right
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr("Source folders")).bold());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(tr("This computer")).size(13.0).color(p.weak));
                    let (r, _) = ui.allocate_exact_size(egui::vec2(20.0, 16.0), egui::Sense::hover());
                    let st = egui::Stroke::new(1.4, p.weak);
                    let screen = egui::Rect::from_min_max(egui::pos2(r.left() + 3.0, r.top() + 1.5), egui::pos2(r.right() - 3.0, r.bottom() - 4.5));
                    ui.painter().rect_stroke(screen, 2.0, st, egui::StrokeKind::Inside);
                    ui.painter().hline(r.left()..=r.right(), r.bottom() - 1.5, st);
                });
            });
            ui.add_space(8.0);
            // the folders: a card of rows, then the "add" row (or a centred invitation while empty)
            let mut drop_at = None;
            let mut add = false;
            let frame = egui::Frame::new().fill(p.card).stroke(stroke).corner_radius(10);
            frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 0.0;
                if self.add_paths.is_empty() {
                    ui.add_space(14.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(tr("Add folders on this computer")).color(p.weak));
                        ui.add_space(10.0);
                        let label = tr("Add");
                        let font = egui::TextStyle::Button.resolve(ui.style());
                        let galley = ui.painter().layout_no_wrap(label.to_string(), font, p.text);
                        let (r, resp) = ui.allocate_exact_size(egui::vec2(18.0 + 6.0 + galley.size().x + 28.0, 32.0), egui::Sense::click());
                        let fill = if resp.hovered() { ui.visuals().widgets.hovered.weak_bg_fill } else { p.bubble };
                        ui.painter().rect_filled(r, 8.0, fill);
                        let left = r.left() + 14.0;
                        icons::paint(ui.painter(), Icon::FolderPlus, egui::Rect::from_center_size(egui::pos2(left + 9.0, r.center().y), egui::vec2(18.0, 18.0)), p.text);
                        ui.painter().galley(egui::pos2(left + 24.0, r.center().y - galley.size().y / 2.0), galley, p.text);
                        add = resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
                    });
                    ui.add_space(14.0);
                } else {
                    // a long list scrolls inside the card so the buttons below stay on screen
                    let max_list_h = (ctx.content_rect().height() - 300.0).clamp(ROW_H, 4.0 * ROW_H);
                    let list_h = (self.add_paths.len() as f32 * ROW_H).min(max_list_h);
                    egui::ScrollArea::vertical().min_scrolled_height(list_h).max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
                        for (i, path) in self.add_paths.iter().enumerate() {
                            let (row, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_H), egui::Sense::hover());
                            icons::paint(ui.painter(), Icon::Folder, egui::Rect::from_center_size(egui::pos2(row.left() + 19.0, row.center().y), egui::vec2(20.0, 20.0)), p.weak);
                            let name = path.trim_end_matches('/').rsplit('/').find(|s| !s.is_empty()).unwrap_or(path.as_str());
                            let x = egui::Rect::from_center_size(egui::pos2(row.right() - 19.0, row.center().y), egui::vec2(24.0, 24.0));
                            let start = row.left() + 38.0;
                            let mut job = egui::text::LayoutJob::simple_singleline(name.to_string(), egui::TextStyle::Body.resolve(ui.style()), p.text);
                            job.wrap = egui::text::TextWrapping { max_width: x.left() - start - 6.0, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
                            let text = ui.painter().layout_job(job);
                            ui.painter().galley(egui::pos2(start, row.center().y - text.size().y / 2.0), text, p.text);
                            let over = ui.rect_contains_pointer(x);
                            icons::paint(ui.painter(), Icon::Close, egui::Rect::from_center_size(x.center(), egui::vec2(11.0, 11.0)), if over { p.bad } else { p.weak });
                            if over && ui.input(|i| i.pointer.primary_clicked()) {
                                drop_at = Some(i);
                            }
                            resp.on_hover_text(path);
                            ui.painter().hline(row.x_range(), row.bottom(), stroke);
                        }
                    });
                    let (row, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_H), egui::Sense::click());
                    let c = if resp.hovered() { p.text } else { p.weak };
                    icons::paint(ui.painter(), Icon::FolderPlus, egui::Rect::from_center_size(egui::pos2(row.left() + 19.0, row.center().y), egui::vec2(20.0, 20.0)), c);
                    ui.painter().text(egui::pos2(row.left() + 38.0, row.center().y), egui::Align2::LEFT_CENTER, tr("Add folder"), egui::TextStyle::Body.resolve(ui.style()), p.text);
                    add = resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
                }
            });
            if let Some(i) = drop_at {
                self.add_paths.remove(i);
            }
            if add {
                let mut dialog = rfd::FileDialog::new().set_title(tr("Choose project folders"));
                if let Some(home) = dirs::home_dir() {
                    dialog = dialog.set_directory(home);
                }
                if let Some(dirs) = dialog.pick_folders() {
                    for dir in dirs {
                        let d = dir.to_string_lossy().into_owned();
                        if !self.add_paths.contains(&d) {
                            self.add_paths.push(d);
                        }
                    }
                }
            }
            ui.add_space(18.0);
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), BUTTON_H), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().button_padding.x = 14.0;
                let ok = !self.add_paths.is_empty();
                let (fill, color) = if ok { (p.text, p.card) } else { (p.bubble, p.weak) };
                let btn = ui.add(egui::Button::new(RichText::new(if editing.is_some() { tr("Save") } else { heading }).color(color).bold()).fill(fill).stroke(egui::Stroke::NONE).corner_radius(8).min_size(egui::vec2(84.0, BUTTON_H)).sense(if ok { egui::Sense::click() } else { egui::Sense::hover() }));
                if ok && btn.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    // one project, however many folders it has
                    let mut paths = std::mem::take(&mut self.add_paths).into_iter().map(|d| d.trim().trim_end_matches('/').to_string());
                    let mut pr = self.add_project.clone();
                    pr.id = editing.clone().unwrap_or_else(new_id);
                    pr.path = paths.next().unwrap_or_default();
                    pr.extra = paths.collect();
                    if pr.name.trim().is_empty() {
                        pr.name = pr.path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("project").to_string();
                    }
                    if let Some(old) = self.state.projects.iter_mut().find(|p| Some(&p.id) == editing.as_ref()) {
                        *old = pr;
                    } else {
                        // the new project is where the next thread goes
                        self.draft.new_project = Some(pr.id.clone());
                        self.state.projects.push(pr);
                    }
                    self.dirty = true;
                    close = true;
                }
                if ui.add(egui::Button::new(RichText::new(tr("Cancel")).color(p.text)).fill(p.card).stroke(stroke).corner_radius(8).min_size(egui::vec2(64.0, BUTTON_H))).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    close = true;
                }
            });
        });
        if close {
            self.adding_project = false;
            self.editing_project = None;
            self.add_project = Project::default();
            self.add_paths.clear();
        }
    }

    fn restore_dialog(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let Some((_, _, label)) = &self.confirm_restore else { return };
        if scrim(ctx, "restore_scrim") {
            actions.push(Action::CancelRestore);
        }
        egui::Window::new(tr("Restore files?")).order(egui::Order::Foreground).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.label(trf("Put the working tree back to \u{201c}{}\u{201d}.", &[label]));
            ui.label(tr("Edited files are rewritten and files created since are deleted. A safety checkpoint is taken first, so this can be undone."));
            ui.horizontal(|ui| {
                if primary_button(ui, tr("Restore"), true, &palette_of(ctx)) {
                    actions.push(Action::ConfirmRestore);
                }
                if ui.button(tr("Cancel")).clicked() {
                    actions.push(Action::CancelRestore);
                }
            });
        });
    }

    fn question_dialog(&mut self, ctx: &egui::Context, id: &str) {
        let Some(thread) = self.state.thread(id) else { return };
        let live = self.live_questions.get(id).and_then(|q| q.front());
        let (title, options) = if let Some(q) = live {
            (q.title.as_str(), q.options.iter().map(String::as_str).collect())
        } else {
            let Some((text, updated)) = self.questions.get(id) else { return };
            if thread.busy && updated.elapsed() < Duration::from_millis(650) {
                ctx.request_repaint_after(Duration::from_millis(650).saturating_sub(updated.elapsed()));
                return;
            }
            let Some(prompt) = choice_prompt(text) else { return };
            prompt
        };
        let mut answer = None;
        let mut cancel = false;
        let dialog = egui::Modal::new(ui_key(("question", id))).show(ctx, |ui| {
            let p = theme::pal(ui);
            ui.set_width((ctx.content_rect().width() - 64.0).clamp(120.0, 420.0));
            ui.spacing_mut().item_spacing.y = 8.0;
            egui::ScrollArea::vertical().max_height(ctx.content_rect().height() * 0.65).show(ui, |ui| {
                ui.label(RichText::new(title).strong().size(17.0).color(p.text));
                if thread.busy && live.is_none() {
                    ui.label(RichText::new(tr("Your choice will be sent after this turn.")).color(p.weak));
                }
                for option in options {
                    let button = egui::Button::new(RichText::new(option).color(p.text)).wrap()
                        .fill(p.bubble).corner_radius(9).min_size(egui::vec2(ui.available_width(), 40.0));
                    if ui.add(button).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        answer = Some(option.to_owned());
                    }
                }
            });
            cancel = ui.button(tr("Cancel")).clicked();
        });
        if !cancel && !dialog.should_close() && answer.is_none() {
            return;
        }
        if let Some(q) = self.live_questions.get_mut(id).and_then(|q| q.pop_front()) {
            if let Some(text) = answer {
                let _ = q.reply.send(text);
            }
            ctx.request_repaint();
            return;
        }
        self.questions.remove(id);
        if let Some(text) = answer {
            self.queue.entry(id.to_owned()).or_default().insert(0, (text, Vec::new()));
            ctx.request_repaint();
        }
    }

    fn main_panel(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        const COLUMN: f32 = 760.0;
        let gutter = (ui.available_width() * 0.02).clamp(8.0, 16.0).round() as i8;
        let p = theme::pal(ui);
        let selected = self.state.selected.clone().filter(|s| self.state.thread(s).is_some());
        let Some(id) = selected else {
            if !self.state.connections.is_empty() {
                let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin::symmetric(gutter, 10));
                egui::Panel::bottom("composer").frame(frame).show_separator_line(false).show(ui, |ui| {
                    let col = ui.available_width().min(COLUMN);
                    ui.vertical_centered(|ui| {
                        ui.allocate_ui_with_layout(egui::vec2(col, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| self.composer(ui, "", actions, &p));
                    });
                });
            }
            egui::CentralPanel::default().show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() / 3.0 - 40.0).max(20.0));
                    ui.label(RichText::new(tr("What should we build?")).size(30.0));
                    if self.state.connections.is_empty() {
                        ui.add_space(14.0);
                        ui.label(RichText::new(tr("Add a connection first: the proxy address and its access token.")).color(p.weak));
                        ui.add_space(8.0);
                        if primary_button(ui, tr("Add a connection"), true, &p) {
                            self.settings_open = true;
                        }
                    }
                });
            });
            return;
        };

        if !self.settings_open {
            self.question_dialog(ui.ctx(), &id);
        }
        // the box floats over the bottom of the conversation, which scrolls behind it
        let avail = ui.available_rect_before_wrap();
        let col = (avail.width() - 2.0 * f32::from(gutter)).min(COLUMN).max(200.0);
        let fade_h = self.composer_h + 46.0;
        {
            let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Background, egui::Id::NULL.with("composer_fade")));
            let (top, mid, bottom) = (avail.bottom() - fade_h, avail.bottom() - self.composer_h * 0.55, avail.bottom());
            let mut mesh = egui::Mesh::default();
            let clear = p.bg.gamma_multiply(0.0);
            for (y, c) in [(top, clear), (mid, p.bg), (bottom, p.bg)] {
                mesh.colored_vertex(egui::pos2(avail.left(), y), c);
                mesh.colored_vertex(egui::pos2(avail.right(), y), c);
            }
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(1, 2, 3);
            mesh.add_triangle(2, 3, 4);
            mesh.add_triangle(3, 4, 5);
            painter.add(egui::Shape::mesh(mesh));
        }
        let floating = egui::Area::new(egui::Id::NULL.with("composer_float"))
            .order(egui::Order::Middle)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(egui::pos2(avail.center().x - col / 2.0, avail.bottom() - 10.0))
            .show(ui.ctx(), |ui| {
                ui.set_width(col);
                self.composer(ui, &id, actions, &p);
            });
        self.composer_h = floating.response.rect.height() + 10.0;

        let stick = std::mem::take(&mut self.scroll_down);
        let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin::symmetric(gutter, 8));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            let Some(t) = self.state.thread(&id) else { return };
            let width = ui.available_width();
            // At the end of the conversation (as a thread is opened) what is far above is not laid
            // out: it is a gap of guessed height until it is measured, a few messages a frame. The
            // view follows the end, so heights changing up there move nothing that is on screen.
            let stuck = self.chat_view.as_ref().filter(|v| v.thread == id).is_none_or(|v| v.offset + v.view >= v.content - 8.0);
            let live_from = if stuck && self.estimate_cold {
                let known = |i: usize| match &t.items[i] {
                    Item::User(s) | Item::Agent(s) => self.heights.get(&height_key(&id, i)).filter(|(l, ..)| *l == s.len()).map(|(_, _, h)| *h),
                    _ => None,
                };
                let (mut sum, mut i) = (0.0, t.items.len());
                while i > 0 && sum < ui.available_height() + 2.0 * BAND {
                    i -= 1;
                    sum += known(i).unwrap_or_else(|| estimate_height(&t.items[i], col));
                }
                i
            } else {
                0
            };
            // the project folder, where an agent's relative file names point
            let root: std::path::PathBuf = self.state.thread(&id).and_then(|t| t.project.clone()).and_then(|p| self.state.project(&p).map(|p| std::path::PathBuf::from(&p.path))).unwrap_or_else(|| std::path::PathBuf::from(crate::local::chat_dir()));
            ui.ctx().data_mut(|d| d.insert_temp(ui_key(("root", id.clone())), root));
            let mut pending: Vec<usize> = Vec::new();
            self.chat_stats = ChatStats::default();
            let area = egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true);
            // "jump to latest": scroll to the end of the content (an enormous offset breaks the layout maths)
            let jump = std::mem::take(&mut self.jump_bottom);
            let mut opened: Option<CtxMenu> = None;
            let mut editing = self.editing.take();
            let press = self.secondary_pos.take().or_else(|| ui.input(|i| i.pointer.secondary_pressed().then(|| i.pointer.interact_pos()).flatten()));
            let out = area.show(ui, |ui| {
                ui.set_width(width);
                if stick {
                    ui.ctx().request_repaint();
                }
                let col = width.min(COLUMN);
                ui.vertical_centered(|ui| {
                    ui.allocate_ui_with_layout(egui::vec2(col, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.add_space(8.0);
                        let mut n = 0;
                        // working steps hidden under a turn's "took" line: (first, last) item index
                        let mut folded: Option<(usize, usize)> = None;
                        while n < t.items.len() {
                            if let Some((a, b)) = folded {
                                if n > b {
                                    folded = None;
                                } else if n >= a {
                                    n = b + 1;
                                    folded = None;
                                    continue;
                                }
                            }
                            if let Item::Elapsed(secs) = &t.items[n] {
                                let end = t.items[n + 1..].iter().position(|i| matches!(i, Item::User(_))).map_or(t.items.len(), |i| n + 1 + i);
                                let last = t.items[n + 1..end].iter().rposition(|i| matches!(i, Item::Tool(_) | Item::Permission { .. } | Item::Plan(_)));
                                let more_id = ui.make_persistent_id(("took", &id, n));
                                let open = ui.data_mut(|d| d.get_temp::<bool>(more_id)).unwrap_or(false);
                                let label = trf("Took {}", &[&format_elapsed(*secs)]);
                                let (row, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::click());
                                let g = ui.painter().layout_no_wrap(label, egui::TextStyle::Body.resolve(ui.style()), p.weak);
                                let w = g.size().x;
                                ui.painter().galley(egui::pos2(row.left(), row.center().y - g.size().y / 2.0), g, p.weak);
                                icons::chevron_icon(ui, if open { 1.0 } else { 0.0 }, &resp.clone().with_new_rect(egui::Rect::from_center_size(egui::pos2(row.left() + w + 14.0, row.center().y), egui::vec2(14.0, 14.0))));
                                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                    ui.data_mut(|d| d.insert_temp(more_id, !open));
                                }
                                if !open {
                                    if let Some(l) = last {
                                        folded = Some((n + 1, n + 1 + l));
                                    }
                                }
                                ui.add_space(6.0);
                                n += 1;
                                continue;
                            }
                            if matches!(t.items[n], Item::Thought(_)) {
                                if t.busy && n + 1 == t.items.len() {
                                    thinking_row(ui, &p);
                                    ui.add_space(6.0);
                                }
                                n += 1;
                                continue;
                            }
                            // Transient thoughts do not split a run of tools.
                            if matches!(t.items[n], Item::Tool(_)) {
                                let start = n;
                                while n < t.items.len() && (matches!(t.items[n], Item::Tool(_))
                                    || (matches!(t.items[n], Item::Thought(_)) && n + 1 < t.items.len())) {
                                    n += 1;
                                }
                                let tools: Vec<&crate::model::ToolItem> = t.items[start..n].iter().filter_map(|i| if let Item::Tool(t) = i { Some(t) } else { None }).collect();
                                // the review card of this turn, if the turn changed files
                                let changes = t.items[n..].iter().take_while(|i| !matches!(i, Item::User(_))).find_map(|i| if let Item::Changes { files, .. } = i { Some(files.as_slice()) } else { None });
                                ui.push_id(start, |ui| tool_group(ui, &tools, changes, &p));
                            } else {
                                let is_editing = matches!(&editing, Some((th, i, _, _)) if *th == id && *i == n);
                                // a message far off screen is not laid out: its measured height stands in for it
                                // keyed by thread and position; the text length it was measured with is kept
                                // beside the height, so a message that grew is measured again and replaces its
                                // entry (a key with the length in it left one stale entry per streamed word)
                                let height_key = (!is_editing)
                                    .then(|| match &t.items[n] {
                                        Item::User(s) | Item::Agent(s) => Some(s.len()),
                                        _ => None,
                                    })
                                    .flatten()
                                    .map(|len| (height_key(&id, n), len));
                                let top = ui.cursor().top();
                                if let Some((_, w, h)) = height_key.and_then(|(k, len)| self.heights.get(&k).copied().filter(|(l, ..)| *l == len)) {
                                    // measured at another width (the window is being resized): text height
                                    // scales about inversely with the width, near enough for what is off screen
                                    let h = if (w - col).abs() > 0.5 { h * w / col.max(1.0) } else { h };
                                    let view = ui.clip_rect();
                                    if top + h < view.top() - BAND || top > view.bottom() + BAND {
                                        ui.add_space(h);
                                        n += 1;
                                        continue;
                                    }
                                } else if height_key.is_some() && self.estimate_cold {
                                    // never measured: a gap of the guessed height, if it is far from what is shown
                                    let guess = estimate_height(&t.items[n], col);
                                    let view = ui.clip_rect();
                                    let far = if stuck { n < live_from } else { top + guess < view.top() - BAND || top > view.bottom() + BAND };
                                    if far {
                                        ui.add_space(guess);
                                        pending.push(n);
                                        self.chat_stats.estimated += 1;
                                        n += 1;
                                        continue;
                                    }
                                }
                                let shown = if let (true, Some((_, _, buf, pics))) = (is_editing, editing.as_mut()) {
                                    let mut finish: Option<bool> = None; // Some(true): send, Some(false): cancel
                                    let original = if let Item::User(s) = &t.items[n] { s.trim().to_string() } else { String::new() };
                                    let r = ui.push_id(("edit", n), |ui| {
                                        ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                                            ui.scope(|ui| {
                                                ui.set_width((col * 0.82).max(200.0));
                                                // the box: white, rounded, a blue outline while it is being edited
                                                egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.5, p.accent)).corner_radius(20).inner_margin(Margin::symmetric(18, 14)).show(ui, |ui| {
                                                    ui.set_width(ui.available_width());
                                                    if !pics.is_empty() {
                                                        let mut drop = None;
                                                        ui.horizontal_wrapped(|ui| {
                                                            for (i, data) in pics.iter().enumerate() {
                                                                let Some(tex) = pic_texture(ui.ctx(), ui.make_persistent_id(("edit-pic", data.len(), i)), data) else { continue };
                                                                let [w, h] = tex.size();
                                                                let sc = (72.0 / h as f32).min(1.0);
                                                                let img = ui.add(egui::Image::new(&tex).fit_to_exact_size(egui::vec2(w as f32 * sc, h as f32 * sc)).corner_radius(8));
                                                                // a small cross on the corner takes the picture out
                                                                let cross = egui::Rect::from_center_size(egui::pos2(img.rect.right() - 9.0, img.rect.top() + 9.0), egui::vec2(18.0, 18.0));
                                                                let resp = ui.interact(cross, ui.make_persistent_id(("edit-pic-x", i)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("Remove image"));
                                                                ui.painter().circle_filled(cross.center(), 9.0, p.card);
                                                                icons::paint(ui.painter(), Icon::Close, cross.shrink(3.0), p.text);
                                                                if resp.clicked() {
                                                                    drop = Some(i);
                                                                }
                                                            }
                                                        });
                                                        if let Some(i) = drop {
                                                            pics.remove(i);
                                                        }
                                                        ui.add_space(6.0);
                                                    }
                                                    // a fixed id: the box keeps its focus and cursor as it grows a line
                                                    let edit_id = egui::Id::NULL.with(("edit-message", &id, n));
                                                    // Enter saves, Shift+Enter starts a new line
                                                    let enter = ui.memory(|m| m.has_focus(edit_id)) && ui.input_mut(|i| !i.modifiers.shift && i.consume_key(Modifiers::NONE, Key::Enter));
                                                    let edit = ui.add(egui::TextEdit::multiline(buf).id(edit_id).desired_width(f32::INFINITY).desired_rows(1).frame(egui::Frame::NONE));
                                                    // focus it once, when editing starts; asking again every frame fights the text input
                                                    let started = edit_id.with("focused");
                                                    let pics_key = edit_id.with("pics");
                                                    if !ui.data(|d| d.get_temp::<bool>(started).unwrap_or(false)) {
                                                        edit.request_focus();
                                                        ui.data_mut(|d| {
                                                            d.insert_temp(started, true);
                                                            d.insert_temp(pics_key, pics.len());
                                                        });
                                                    }
                                                    let first_pics = ui.data(|d| d.get_temp::<usize>(pics_key)).unwrap_or(pics.len());
                                                    let changed = buf.trim() != original || pics.len() != first_pics;
                                                    let can_save = changed && !(buf.trim().is_empty() && pics.is_empty());
                                                    // below the box, to the right: an info mark, Cancel and Save
                                                    ui.data_mut(|d| d.insert_temp(edit_id.with("can"), can_save));
                                                    if enter && can_save {
                                                        finish = Some(true);
                                                    }
                                                });
                                                let can_save = ui.data(|d| d.get_temp::<bool>(egui::Id::NULL.with(("edit-message", &id, n)).with("can"))).unwrap_or(false);
                                                ui.add_space(8.0);
                                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                    let (save_fill, save_ink) = if can_save { (p.text, p.card) } else { (p.bubble, p.weak) };
                                                    let save = ui.add(egui::Button::new(RichText::new(tr("Save")).size(15.0).color(save_ink)).fill(save_fill).stroke(egui::Stroke::NONE).corner_radius(10).min_size(egui::vec2(0.0, 32.0)).sense(if can_save { egui::Sense::click() } else { egui::Sense::hover() }));
                                                    if can_save && save.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                                        finish = Some(true);
                                                    }
                                                    let cancel = ui.add(egui::Button::new(RichText::new(tr("Cancel")).size(15.0)).frame(false).min_size(egui::vec2(0.0, 32.0)));
                                                    if cancel.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                                                        finish = Some(false);
                                                    }
                                                    // the info mark: what saving does, in a dark tooltip
                                                    let (rect, info) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::hover());
                                                    let c = rect.center();
                                                    let ink = if info.hovered() { p.text } else { p.weak };
                                                    ui.painter().circle_stroke(c, 8.5, egui::Stroke::new(1.5, ink));
                                                    ui.painter().circle_filled(c - egui::vec2(0.0, 3.6), 1.1, ink);
                                                    ui.painter().line_segment([c - egui::vec2(0.0, 1.0), c + egui::vec2(0.0, 4.2)], egui::Stroke::new(1.6, ink));
                                                    if info.hovered() {
                                                        egui::Area::new(egui::Id::NULL.with("edit-info-tip")).order(egui::Order::Tooltip).fixed_pos(egui::pos2(rect.right() - 300.0, rect.bottom() + 8.0)).interactable(false).show(ui.ctx(), |ui| {
                                                            egui::Frame::new().fill(Color32::from_rgb(17, 17, 17)).corner_radius(10).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                                                                ui.set_max_width(272.0);
                                                                ui.add(egui::Label::new(RichText::new(tr("Saving sends this as your latest message and restarts from here.")).size(15.0).color(Color32::WHITE)));
                                                            });
                                                        });
                                                    }
                                                });
                                            });
                                        });
                                    });
                                    match finish {
                                        Some(true) => {
                                            actions.push(Action::EditSend { thread: id.clone(), index: n, text: buf.trim().to_string(), pics: pics.clone() });
                                            editing = None;
                                        }
                                        Some(false) => editing = None,
                                        None => {}
                                    }
                                    r
                                } else {
                                    self.chat_stats.laid_out += 1;
                                    ui.push_id(n, |ui| item_ui(ui, &id, &t.items[n], actions, &p, col, &self.undone))
                                };
                                {
                                    if press.is_some_and(|at| shown.response.rect.contains(at)) {
                                        let (plain, markdown) = match &t.items[n] {
                                            Item::User(s) => (s.clone(), s.clone()),
                                            Item::Agent(s) => (plain_text(s), s.clone()),
                                            _ => (String::new(), String::new()),
                                        };
                                        let selection = ui.ctx().plugin_opt::<egui::text_selection::LabelSelectionState>().is_some_and(|s| s.lock().has_selection());
                                        if selection {
                                            // the selection is cleared by the next press: take it now
                                            ui.input_mut(|i| i.events.push(egui::Event::Copy));
                                        }
                                        opened = press.map(|pos| CtxMenu { pos, thread: id.clone(), index: n, user: matches!(t.items[n], Item::User(_)), plain, markdown, selection });
                                    }
                                }
                                // hovering a message shows what can be done with it, under it
                                // only under a user message or the last text of a reply: a line of text between
                                // two tool calls would get a tall empty row it never uses
                                let ends_reply = t.items.get(n + 1).is_none_or(|i| matches!(i, Item::User(_) | Item::Elapsed(_)));
                                let has_bar = matches!(t.items[n], Item::User(_)) || (matches!(t.items[n], Item::Agent(_)) && ends_reply);
                                if has_bar {
                                    let user = matches!(t.items[n], Item::User(_));
                                    let (row, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.0), egui::Sense::hover());
                                    let hot = ui.rect_contains_pointer(shown.response.rect.union(row));
                                    if hot {
                                        let layout = if user { egui::Layout::right_to_left(egui::Align::Center) } else { egui::Layout::left_to_right(egui::Align::Center) };
                                        let mut bar = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(layout));
                                        bar.spacing_mut().item_spacing.x = 2.0;
                                        let id2 = id.clone();
                                        // the user's row is laid out from the right: copy first, then edit, rewind, fork
                                        let mut buttons: Vec<(Icon, &str)> = vec![(Icon::Copy, tr("Copy message"))];
                                        if user {
                                            buttons.push((Icon::Edit, tr("Edit message")));
                                            buttons.push((Icon::Undo, tr("Rewind to here")));
                                        }
                                        buttons.push((Icon::Branch, tr("Fork from here")));
                                        for (icon, tip) in buttons {
                                            // editing and rewinding wait until the agent is done
                                            if t.busy && matches!(icon, Icon::Edit | Icon::Undo) {
                                                let (rect, resp) = bar.allocate_exact_size(egui::vec2(30.0, 30.0), egui::Sense::hover());
                                                icons::paint(bar.painter(), icon, rect, p.weak.gamma_multiply(0.45));
                                                resp.on_hover_text(tr("Not available while the agent is working."));
                                                continue;
                                            }
                                            if icons::button(&mut bar, icon, tip, false, &p).clicked() {
                                                let copy_text = match &t.items[n] {
                                                    Item::User(s) => s.clone(),
                                                    Item::Agent(s) => plain_text(s),
                                                    _ => String::new(),
                                                };
                                                match icon {
                                                    Icon::Copy => bar.ctx().copy_text(copy_text),
                                                    Icon::Branch => actions.push(Action::Fork { thread: id2.clone(), index: n }),
                                                    Icon::Edit => {
                                                        let text = copy_text.lines().filter(|l| !l.starts_with("[Image #")).collect::<Vec<_>>().join("\n");
                                                        let pics = match n.checked_sub(1).and_then(|i| t.items.get(i)) {
                                                            Some(Item::Pics(p)) => p.clone(),
                                                            _ => Vec::new(),
                                                        };
                                                        editing = Some((id2.clone(), n, text.trim().to_string(), pics));
                                                        // the box takes the focus once, when it opens
                                                        let key = egui::Id::NULL.with(("edit-message", &id2, n)).with("focused");
                                                        ui.data_mut(|d| d.remove::<bool>(key));
                                                    }
                                                    _ => actions.push(Action::Rewind { thread: id2.clone(), index: n }),
                                                }
                                            }
                                        }
                                    }
                                }
                                // one rhythm: a text between tool calls sits 8pt from its neighbours, the rest 6pt
                                ui.add_space(if has_bar { 4.0 } else if matches!(t.items[n], Item::Agent(_)) { 8.0 } else { 6.0 });
                                if let Some((k, len)) = height_key {
                                    // one entry per message position; threads that were deleted leave theirs behind
                                    if self.heights.len() > 20_000 {
                                        self.heights.clear();
                                    }
                                    self.heights.insert(k, (len, col, ui.cursor().top() - top));
                                }
                                n += 1;
                                continue;
                            }
                            ui.add_space(6.0);
                        }
                        // measure some of the guessed messages, nearest the end first, so that they are
                        // known by the time the user scrolls up to them
                        if stuck {
                            let mut left = pending.len();
                            for &i in pending.iter().rev().take(MEASURE_PER_FRAME) {
                                if let Item::User(s) | Item::Agent(s) = &t.items[i] {
                                    let h = measure_item(ui, &id, &t.items, i, &p, col, &self.undone);
                                    self.heights.insert(height_key(&id, i), (s.len(), col, h));
                                    self.chat_stats.measured += 1;
                                    left -= 1;
                                }
                            }
                            if left > 0 {
                                ui.ctx().request_repaint();
                            }
                        }
                        // room for the floating box
                        ui.add_space(24.0 + self.composer_h);
                        if jump {
                            ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                        }
                    });
                });
            });
            self.chat_rect = Some(out.inner_rect);
            self.chat_view = Some(ChatView { thread: id.clone(), offset: out.state.clamped_offset().y, content: out.content_size.y, view: out.inner_rect.height() });
            self.editing = editing;
            if opened.is_some() {
                self.ctx_menu = opened;
            }
            self.message_menu(ui.ctx(), ui.make_persistent_id("message_menu"), &p, actions);
            // away from the end of a long conversation: a way back
            let away = out.content_size.y - (out.state.unclamped_offset().y + out.inner_rect.height()) > 80.0;
            if away {
                let c = egui::pos2(out.inner_rect.center().x, out.inner_rect.bottom() - self.composer_h - 22.0);
                egui::Area::new(ui.make_persistent_id("jump_bottom")).fixed_pos(c - egui::vec2(16.0, 16.0)).order(egui::Order::Foreground).show(ui.ctx(), |ui| {
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("Jump to latest"));
                    ui.painter().circle(rect.center(), 16.0, if resp.hovered() { p.bubble } else { p.card }, egui::Stroke::new(1.0, p.line));
                    icons::paint(ui.painter(), Icon::ArrowDown, rect, p.text);
                    if resp.clicked() {
                        self.jump_bottom = true;
                        ui.ctx().request_repaint();
                    }
                });
            }
        });
    }

    /// The rounded input box with the send/stop button, and a quiet status line under it.
    /// The right-click menu of a message: copy what is selected, the message, or its markdown.
    fn message_menu(&mut self, ctx: &egui::Context, id: egui::Id, p: &theme::Palette, actions: &mut Vec<Action>) {
        let Some(menu) = &self.ctx_menu else { return };
        let mut done = false;
        let mut copy: Option<String> = None;
        let frame = egui::Frame::menu(&ctx.global_style()).corner_radius(14).inner_margin(Margin::same(6));
        let resp = egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(menu.pos).constrain(true).show(ctx, |ui| {
            frame.show(ui, |ui| {
                ui.set_width(250.0);
                ui.spacing_mut().item_spacing.y = 2.0;
                let row = |ui: &mut egui::Ui, text: &str, hint: &str, enabled: bool| -> bool {
                    let (rect, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click());
                    if enabled && r.hovered() {
                        ui.painter().rect_filled(rect, 8.0, p.bubble);
                    }
                    let ink = if enabled { p.text } else { p.weak };
                    ui.painter().text(rect.left_center() + egui::vec2(10.0, 0.0), egui::Align2::LEFT_CENTER, text, egui::TextStyle::Body.resolve(ui.style()), ink);
                    if !hint.is_empty() {
                        ui.painter().text(rect.right_center() - egui::vec2(10.0, 0.0), egui::Align2::RIGHT_CENTER, hint, egui::TextStyle::Small.resolve(ui.style()), p.weak);
                    }
                    enabled && r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                };
                let hint = if cfg!(target_os = "macos") { "⌘C" } else { "Ctrl+C" };
                // the selection already went to the clipboard when the menu opened
                if row(ui, tr("Copy"), hint, menu.selection) {
                    done = true;
                }
                ui.separator();
                if row(ui, tr("Copy message"), "", true) {
                    copy = Some(menu.plain.clone());
                }
                if row(ui, tr("Copy message as Markdown"), "", true) {
                    copy = Some(menu.markdown.clone());
                }
                ui.separator();
                if row(ui, tr("Attach message as context"), "", true) {
                    actions.push(Action::AttachMessage(menu.plain.clone()));
                    done = true;
                }
                ui.separator();
                let sub = |ui: &mut egui::Ui, text: &str, note: &str| -> bool {
                    let (rect, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 52.0), egui::Sense::click());
                    if r.hovered() {
                        ui.painter().rect_filled(rect, 8.0, p.bubble);
                    }
                    ui.painter().text(rect.left_top() + egui::vec2(10.0, 8.0), egui::Align2::LEFT_TOP, text, egui::TextStyle::Body.resolve(ui.style()), p.text);
                    let g = ui.painter().layout(note.to_string(), egui::TextStyle::Small.resolve(ui.style()), p.weak, rect.width() - 20.0);
                    ui.painter().galley(rect.left_top() + egui::vec2(10.0, 28.0), g, p.weak);
                    r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                };
                if menu.user && sub(ui, tr("Rewind to here"), tr("Takes this and what follows out of the conversation")) {
                    actions.push(Action::Rewind { thread: menu.thread.clone(), index: menu.index });
                    done = true;
                }
                if sub(ui, tr("Fork from here"), tr("Starts a new thread, keeps this one")) {
                    actions.push(Action::Fork { thread: menu.thread.clone(), index: menu.index });
                    done = true;
                }
            });
        });
        let outside = ctx.input(|i| i.pointer.any_pressed()) && ctx.input(|i| i.pointer.interact_pos()).is_some_and(|pos| !resp.response.rect.contains(pos)) && !ctx.input(|i| i.pointer.secondary_pressed());
        if let Some(text) = copy {
            ctx.copy_text(text);
            done = true;
        }
        if done || outside || ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.ctx_menu = None;
        }
    }

    /// Files and folders chosen with the + menu: pictures are attached to the message, anything
    /// inside the project is mentioned as `@path` (the agent reads it from the project).
    fn add_paths(&mut self, _ctx: &egui::Context, id: &str, paths: Vec<std::path::PathBuf>) {
        let root = self.target_project(id).and_then(|p| self.state.project(&p).map(|p| std::path::PathBuf::from(&p.path))).and_then(|r| r.canonicalize().ok());
        let no_images = self.state.thread(id).is_some_and(|t| t.takes_images == Some(false));
        let mut errors = Vec::new();
        for path in paths {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if path.is_file() {
                if let Ok(img) = attach::decode_file(&path) {
                    if no_images {
                        errors.push(format!("{name}: {}", tr("this agent does not take images")));
                    } else {
                        self.draft.images.push(Pasted::from_pixels(Arc::new(img)));
                    }
                    continue;
                }
            }
            let inside = root.as_ref().and_then(|r| path.canonicalize().ok().and_then(|c| c.strip_prefix(r).ok().map(|rel| rel.to_string_lossy().into_owned())));
            match inside {
                Some(rel) if !rel.is_empty() => {
                    let mention = format!("@{rel}{}", if path.is_dir() { "/" } else { "" });
                    let sep = if self.draft.text.is_empty() || self.draft.text.ends_with(char::is_whitespace) { "" } else { " " };
                    self.draft.text = format!("{}{sep}{mention} ", self.draft.text);
                }
                _ => errors.push(format!("{name}: {}", tr("only pictures and things inside the project folder can be added"))),
            }
        }
        self.paste_error = (!errors.is_empty()).then(|| errors.join("; "));
    }

    fn composer(&mut self, ui: &mut egui::Ui, id: &str, actions: &mut Vec<Action>, p: &theme::Palette) {
        // an empty id is the start page: sending makes a new thread
        let start = id.is_empty();
        let busy = !start && self.state.thread(id).is_some_and(|t| t.busy);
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
        let box_id = ui.make_persistent_id(("composer", id));
        let focused = ui.ctx().memory(|m| m.has_focus(box_id));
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
        let stroke = egui::Stroke::new(1.0, if focused { p.weak.gamma_multiply(0.45) } else { p.line });
        let mut go = enter;
        let mut pick_files = focused && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::U));
        let mut pick_folder = false;
        let mut insert: Option<String> = None;
        // an agent that does not take images (known once it is connected) gets none
        let no_images = self.state.thread(id).is_some_and(|t| t.takes_images == Some(false));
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
                    go |= std::mem::take(&mut self.voice_send);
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
        let dragging = !no_images && ui.input(|i| !i.raw.hovered_files.is_empty());
        let stroke = if dragging { egui::Stroke::new(2.0, p.accent) } else { stroke };
        let hint = if dragging { tr("Drop pictures to attach them") } else if busy { tr("Enter to queue the next message") } else { tr("Ask anything. Ctrl+Enter for a new line.") };
        let hint = match &suggestion {
            Some(sug) if !dragging => format!("{sug}   Tab"),
            _ => hint.to_string(),
        };
        // what went wrong, in a line above the box, level with its text
        if let Some(tex) = self.viewing.clone() {
            if lightbox(ui.ctx(), egui::Id::NULL.with("draft_lightbox"), &tex) {
                self.viewing = None;
            }
        }
        // errors fade away by themselves: a while after they appeared (longer when there is something to click)
        {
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
        // passing problems of this thread: counted, and gone after a while
        {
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
        // the file open in the editor, offered as a dashed chip above the text (as VS Code does)
        let open_file: Option<std::path::PathBuf> = if self.state.code_mode && !self.state.scm_mode {
            self.code.tabs.get(self.code.active).map(|t| t.path.clone()).filter(|f| !self.draft.files.contains(f))
        } else {
            None
        };
        let has_chips = open_file.is_some() || !self.draft.files.is_empty();
        let boxed = egui::Frame::new().fill(p.card).stroke(stroke).corner_radius(22).inner_margin(if self.composer_multi || !self.draft.images.is_empty() || has_chips { Margin { left: 14, right: 12, top: 14, bottom: 8 } } else { Margin { left: 8, right: 8, top: 6, bottom: 6 } }).show(ui, |ui| {
            ui.set_width(ui.available_width());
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
            if has_chips {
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
            if !self.draft.images.is_empty() {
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
            // precomputed for the pieces below
            let typed = !self.draft.text.trim().is_empty() || !self.draft.images.is_empty();
            let can = busy || (typed && (!start || self.connection_for_new().is_some()));
            // one row while the text is one line; with a second line (or pictures) the box opens up:
            // text above, the + menu and the send button in a row beneath it
            let multi = self.composer_multi || !self.draft.images.is_empty();
            let mut multi_now = false;
            let mut plus_menu = |ui: &mut egui::Ui| {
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
                pick_files = true;
                ui.close();
            }
            if menu_row(ui, Icon::Folder, tr("Add folder"), p) {
                pick_folder = true;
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
                                insert = Some(format!("/{name} "));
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
            if !start {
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
            };
            let text_box = |ui: &mut egui::Ui, width: f32, margin: Margin, fixed_h: Option<f32>, text: &mut String| -> bool {
                let mut lines = 1;
                ui.allocate_ui_with_layout(egui::vec2(width, 200.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                    // no minimum height: a scroll area would keep 64px even for one line
                    egui::ScrollArea::vertical().id_salt(("composer-scroll", id)).max_height(200.0).min_scrolled_height(0.0).auto_shrink([false, true]).show(ui, |ui| {
                        let mut edit = egui::TextEdit::multiline(text).id(box_id).frame(egui::Frame::NONE).margin(margin).desired_rows(1).desired_width(f32::INFINITY).lock_focus(true).hint_text(hint.clone());
                        if let Some(h) = fixed_h {
                            edit = edit.min_size(egui::vec2(width, h)).align(egui::Align2::LEFT_CENTER);
                        }
                        let out = edit.show(ui);
                        lines = out.galley.rows.len();
                    });
                });
                lines > 1
            };
            // the button at the right: stop while a turn runs, send (when there is something) otherwise;
            // `Some(true)` when stop was clicked, `Some(false)` for send
            let action_button = |ui: &mut egui::Ui| -> Option<bool> {
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(34.0, 34.0), egui::Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(if busy { tr("Stop") } else { tr("Send (Enter)") });
                let c = rect.center();
                if busy {
                    let phase = ui.input(|i| (i.time % 1.6) as f32) * std::f32::consts::TAU / 1.6;
                    let ring = stroke.color;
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
                resp.clicked().then_some(busy)
            };
            let mut clicked = None;
            let phase = self.voice.phase();
            let (level, lang) = (self.voice.level(), self.voice_lang.clone());
            let voice_w = if phase == crate::voice::Phase::Idle { 80.0 } else { 250.0 };
            let mut vact = None;
            let vui = VoiceUi { phase, level, lang: &lang, devices: &self.voice_devices, device: &self.state.voice_device, hold: self.state.voice_hold, held: self.voice_held };
            if multi {
                multi_now = text_box(ui, ui.available_width(), Margin { left: 6, right: 6, top: 2, bottom: 10 }, None, &mut self.draft.text);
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
                ui.scope_builder(egui::UiBuilder::new().max_rect(plus_rect).layout(vlayout), |ui| plus_menu(ui));
                ui.scope_builder(egui::UiBuilder::new().max_rect(vox).layout(if phase == crate::voice::Phase::Idle { vlayout } else { egui::Layout::right_to_left(egui::Align::Center) }), |ui| vact = voice_controls(ui, &vui, p));
                if busy {
                    ui.scope_builder(egui::UiBuilder::new().max_rect(at(row.max.x - 34.0, row.max.x)).layout(vlayout), |ui| clicked = action_button(ui));
                }
                let text_rect = egui::Rect::from_min_max(egui::pos2(row.min.x + 36.0, row.min.y), egui::pos2(vox.min.x - 6.0, row.max.y));
                ui.scope_builder(egui::UiBuilder::new().max_rect(text_rect), |ui| {
                    // one line, centred on the row of the buttons beside it
                    multi_now = text_box(ui, text_rect.width(), Margin::symmetric(4, 0), Some(row_h), &mut self.draft.text);
                });
            } else {
                // text above, then the row of + and the buttons (the text box sits where the row was reserved)
                ui.scope_builder(egui::UiBuilder::new().max_rect(plus_rect).layout(vlayout), |ui| plus_menu(ui));
                ui.scope_builder(egui::UiBuilder::new().max_rect(vox).layout(if phase == crate::voice::Phase::Idle { vlayout } else { egui::Layout::right_to_left(egui::Align::Center) }), |ui| vact = voice_controls(ui, &vui, p));
                ui.scope_builder(egui::UiBuilder::new().max_rect(at(row.max.x - 34.0, row.max.x)).layout(vlayout), |ui| clicked = action_button(ui));
            }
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
            match clicked {
                Some(true) => actions.push(Action::Stop(id.to_string())),
                Some(false) => go = true,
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
        });
        self.box_rect = Some(boxed.response.rect);
        if let Some(c) = insert {
            self.draft.text = if self.draft.text.trim().is_empty() { c } else { format!("{}{}{}", self.draft.text, if self.draft.text.ends_with(char::is_whitespace) { "" } else { " " }, c) };
        }
        if pick_files || pick_folder {
            let mut dialog = rfd::FileDialog::new();
            if let Some(dir) = self.target_project(id).and_then(|p| self.state.project(&p).map(|p| p.path.clone())).map(std::path::PathBuf::from).or_else(dirs::home_dir) {
                dialog = dialog.set_directory(dir);
            }
            let paths = if pick_folder { dialog.set_title(tr("Add folder")).pick_folder().into_iter().collect() } else { dialog.set_title(tr("Add files or photos")).pick_files().unwrap_or_default() };
            self.add_paths(ui.ctx(), id, paths);
        }
        if go {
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
        // status on the left, the agent on the right, as a quiet line under the box
        let conn_id = if start { self.connection_for_new() } else { self.state.thread(id).map(|t| t.connection.clone()) };
        let agent = conn_id.as_deref().and_then(|c| self.state.connection(c)).map(|c| if c.agent.is_empty() { c.name.clone() } else { format!("{}, {}", c.name, c.agent) });
        let agent = agent.unwrap_or_default();
        ui.add_space(4.0);
        let picking = start || self.state.thread(id).is_some_and(|t| t.items.is_empty() && !t.busy);
        ui.horizontal(|ui| {
            if picking {
                self.workspace_picker(ui, id, p);
            } else {
                // where this thread works: project folder, connection, git branch
                let project = self.target_project(id).and_then(|pid| self.state.project(&pid).map(|p| p.name.clone()));
                let branch = self.scm.branch();
                ui.spacing_mut().item_spacing.x = 18.0;
                ui.add_space(8.0);
                // the agent: its mark and name; a click lists the configured agents to continue with
                if let Some(cur) = self.target_connection(id).and_then(|c| self.state.connection(&c).cloned()) {
                    let busy_now = self.state.thread(id).is_some_and(|t| t.busy);
                    let brand = icons::Brand::detect(&[cur.agent.as_str(), cur.name.as_str()]);
                    let label = cur.name.clone();
                    // the connection state as a dot in the mark's corner
                    let (color, status) = match self.state.thread(id) {
                        Some(t) if t.connecting => (p.accent, tr("connecting…")),
                        Some(t) if t.busy => (p.ok, tr("working…")),
                        Some(t) if t.live => (p.ok, tr("connected")),
                        Some(t) if t.session.is_some() => (p.weak, tr("not connected. Resumes on your next message")),
                        _ => (p.weak, tr("not connected")),
                    };
                    let galley = ui.painter().layout_no_wrap(format!("{label}  \u{2304}"), egui::FontId::proportional(15.0), p.weak);
                    let (r, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 30.0, 24.0), egui::Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(if busy_now { tr("Not available while the agent is working.").to_string() } else { format!("{}: {}", tr("Agent for this thread"), status) });
                    if resp.hovered() {
                        ui.painter().rect_filled(r.expand2(egui::vec2(4.0, 0.0)), 8, p.bubble);
                    }
                    icons::paint_brand(ui.painter(), brand, r.left_center() + egui::vec2(8.0, 0.0), 15.0, p.weak);
                    let dot = r.left_center() + egui::vec2(13.0, 6.0);
                    ui.painter().circle_filled(dot, 4.5, p.bg);
                    ui.painter().circle_filled(dot, 3.0, color);
                    ui.painter().galley(r.left_center() + egui::vec2(24.0, -galley.size().y / 2.0), galley, p.weak);
                    if !busy_now {
                        let others = self.state.connections.clone();
                        let frame = egui::Frame::menu(ui.style()).corner_radius(16).inner_margin(Margin::same(8));
                        egui::Popup::menu(&resp).align(egui::RectAlign::TOP_START).gap(8.0).frame(frame).show(|ui| {
                            ui.set_width(280.0);
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(RichText::new(tr("Agent")).small().color(p.weak));
                            for c in &others {
                                if agent_menu_row(ui, &c.agent, &c.name, c.id == cur.id, p) {
                                    if c.id != cur.id {
                                        actions.push(Action::SwitchAgent { thread: id.to_string(), connection: c.id.clone() });
                                    }
                                    ui.close();
                                }
                            }
                        });
                    }
                }
                // folder and branch: plain labels on the same centre line as the agent button
                for (icon, label) in [(Icon::Folder, project), (Icon::Branch, branch)] {
                    if let Some(label) = label {
                        let galley = ui.painter().layout_no_wrap(label, egui::FontId::proportional(15.0), p.weak);
                        let (r, _) = ui.allocate_exact_size(egui::vec2(galley.size().x + 24.0, 24.0), egui::Sense::hover());
                        icons::paint(ui.painter(), icon, egui::Rect::from_center_size(r.left_center() + egui::vec2(8.0, 0.0), egui::vec2(16.0, 16.0)), p.weak);
                        ui.painter().galley(r.left_center() + egui::vec2(24.0, -galley.size().y / 2.0), galley, p.weak);
                    }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // (before the thread has started) rightmost: the agent's mark, with a dot for the connection state in its corner
                if let Some(t) = self.state.thread(id).filter(|_| picking) {
                    let status = if t.connecting { tr("connecting…") } else if t.busy { tr("working…") } else if t.live { tr("connected") } else if t.session.is_some() { tr("not connected. Resumes on your next message") } else { tr("not connected") };
                    let names: Vec<&str> = conn_id.as_deref().and_then(|c| self.state.connection(c)).map(|c| vec![c.agent.as_str(), c.name.as_str()]).unwrap_or_default();
                    let brand = icons::Brand::detect(&names);
                    let (r, resp) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
                    icons::paint_brand(ui.painter(), brand, r.center(), 16.0, p.text);
                    let color = if t.live { p.ok } else if t.connecting { p.accent } else { p.weak };
                    let dot = r.center() + egui::vec2(7.0, 7.0);
                    ui.painter().circle_filled(dot, 4.5, p.bg);
                    ui.painter().circle_filled(dot, 3.0, color);
                    resp.on_hover_text(if agent.is_empty() { status.to_string() } else { format!("{agent}: {status}") });
                }
                if let Some(u) = self.update.available.lock().unwrap().clone() {
                    update_button(ui, &u, p);
                }
                if let Some((used, size)) = self.state.thread(id).and_then(|t| t.usage) {
                    usage_ring(ui, used, size, p);
                }
                if let Some(t) = self.state.thread(id) {
                    // right to left: the mode sits next to the agent mark, then the effort, then the model
                    if let Some(c) = t.choices.get(ChoiceKind::Mode) {
                        choice_menu(ui, id, ChoiceKind::Mode, tr("Mode"), c, &self.state, actions, p);
                    }
                    if let Some(e) = t.choices.effort.as_ref() {
                        effort_menu(ui, id, e, &self.state, actions, p);
                    }
                    if let Some(c) = t.choices.get(ChoiceKind::Model) {
                        choice_menu(ui, id, ChoiceKind::Model, tr("Model"), c, &self.state, actions, p);
                    }
                }
            });
        });
    }

    /// Under the box of a thread that has not started: where it runs (connection) and which
    /// project folder it works in.
    fn workspace_picker(&mut self, ui: &mut egui::Ui, id: &str, p: &theme::Palette) {
        ui.spacing_mut().item_spacing.x = 4.0;
        let frame = egui::Frame::popup(ui.style()).corner_radius(14).inner_margin(8);
        let chip = |ui: &mut egui::Ui, brand: Option<icons::Brand>, label: &str, tip: &str| {
            let galley = ui.painter().layout_no_wrap(label.to_owned(), egui::FontId::proportional(13.0), p.weak);
            let (r, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 54.0, 28.0), egui::Sense::click());
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
            let active = resp.hovered() || resp.has_focus() || egui::Popup::is_id_open(ui.ctx(), resp.id.with("popup"));
            if active {
                ui.painter().rect_filled(r, 8, p.card);
            }
            let ink = if active { p.text } else { p.weak };
            let center = r.left_center() + egui::vec2(16.0, 0.0);
            if let Some(brand) = brand {
                icons::paint_brand(ui.painter(), brand, center, 16.0, ink);
            } else {
                icons::paint(ui.painter(), Icon::Folder, egui::Rect::from_center_size(center, egui::Vec2::splat(15.0)), ink);
            }
            ui.painter().galley_with_override_text_color(r.left_center() + egui::vec2(30.0, -galley.size().y / 2.0), galley, ink);
            let arrow = r.right_center() - egui::vec2(12.0, 0.0);
            icons::paint(ui.painter(), Icon::ChevronDown, egui::Rect::from_center_size(arrow, egui::Vec2::splat(12.0)), ink);
            resp
        };
        // which connection runs the thread
        let current = self.target_connection(id);
        let (brand, label) = current.as_deref().and_then(|key| self.state.connection(key))
            .map(|c| (icons::Brand::detect(&[&c.agent, &c.name]), c.name.as_str()))
            .unwrap_or((icons::Brand::Other, tr("Agent")));
        let resp = chip(ui, Some(brand), label, tr("Connection for this thread"));
        let mut pick_conn = None;
        let agent_frame = egui::Frame::menu(ui.style()).corner_radius(16).inner_margin(Margin::same(8));
        egui::Popup::menu(&resp).align(egui::RectAlign::TOP_START).gap(8.0).frame(agent_frame).show(|ui| {
            ui.set_width(280.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(RichText::new(tr("Agent")).small().color(p.weak));
            for c in &self.state.connections {
                if agent_menu_row(ui, &c.agent, &c.name, current.as_deref() == Some(c.id.as_str()), p) {
                    pick_conn = Some(c.id.clone());
                    ui.close();
                }
            }
        });
        if let Some(c) = pick_conn {
            self.set_target(id, None, Some(c));
        }
        // which project folder it works in
        let name = self.target_project(id).and_then(|pid| self.state.project(&pid).map(|p| p.name.clone())).unwrap_or_else(|| tr("No project").to_string());
        let resp = chip(ui, None, &name, tr("Project for this thread"));
        if std::env::var("V9_DEMO_PROJECT").as_deref() == Ok("menu") && ui.ctx().cumulative_frame_nr() > 20 && !DEMO_OPENED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            egui::Popup::open_id(ui.ctx(), resp.id.with("popup"));
        }
        if resp.clicked() {
            self.draft.project_search.clear();
            ui.ctx().data_mut(|d| d.insert_temp(egui::Id::NULL.with("project_search_focus"), true));
        }
        egui::Popup::menu(&resp).align(egui::RectAlign::TOP_START).frame(frame).show(|ui| self.project_menu(ui, p, id));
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

    fn settings(&mut self, ctx: &egui::Context) {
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
            // header
            ui.allocate_ui_with_layout(egui::vec2(size.x, header_h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add_space(16.0);
                ui.label(RichText::new(tr("Settings")).size(15.0).bold());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(14.0);
                    if icons::button(ui, Icon::Close, tr("Done"), false, &p).clicked() {
                        open = false;
                    }
                });
            });
            let y = ui.cursor().top();
            ui.painter().hline(ui.max_rect().x_range(), y, egui::Stroke::new(1.0, p.line));
            let body_h = size.y - header_h;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                // ---- navigation
                ui.allocate_ui_with_layout(egui::vec2(nav_w, body_h), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.set_min_height(body_h);
                    egui::Frame::new().inner_margin(Margin::same(16)).show(ui, |ui| {
                        ui.set_width(nav_w - 32.0);
                        ui.spacing_mut().item_spacing = egui::vec2(0.0, 1.0);
                        // search
                        egui::Frame::new().fill(p.bubble).corner_radius(8).inner_margin(Margin::symmetric(10, 0)).show(ui, |ui| {
                            ui.set_height(28.0);
                            ui.horizontal_centered(|ui| {
                                let (r, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                                icons::paint(ui.painter(), Icon::Search, r, p.weak);
                                ui.add_space(14.0);
                                ui.add(egui::TextEdit::singleline(&mut self.settings_search).hint_text(tr("Search")).frame(egui::Frame::new()).desired_width(f32::INFINITY));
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
                            let page = &SETTINGS_PAGES[self.settings_page.min(SETTINGS_PAGES.len() - 1)];
                            ui.label(RichText::new(tr(page.title)).size(15.0).bold());
                            if !page.hint.is_empty() {
                                ui.add_space(4.0);
                                ui.label(RichText::new(tr(page.hint)).color(p.weak));
                            }
                            ui.add_space(8.0);
                            match page.title {
                                "Connections" => self.settings_connections(ui, &p, &mut probe),
                                "Usage" => self.settings_usage(ui, &p),
                                "About Us" => about_page(ui, &p, &self.update),
                                "Appearance" => {
                                    let mut theme = self.state.theme.clone();
                                    setting_row(ui, &p, tr("Theme"), tr("Light, dark, or follow the system."), |ui| {
                                        segmented(ui, &p, &mut theme, &[("", tr("System")), ("light", tr("Light")), ("dark", tr("Dark"))]);
                                    });
                                    if theme != self.state.theme {
                                        self.state.theme = theme.clone();
                                        apply_theme(ctx, &theme);
                                        self.dirty = true;
                                    }
                                }
                                "Agents" => {
                                    let mut on = if self.state.agent_app { "on" } else { "off" }.to_string();
                                    setting_row(ui, &p, tr("Let agents operate the app"), tr("The agent can look at the window (the thread, panes, project and open files), switch panes and threads, open project files in the editor and fill the message box. It cannot send messages, change settings or delete anything. On by default."), |ui| {
                                        segmented(ui, &p, &mut on, &[("off", tr("Off")), ("on", tr("On"))]);
                                    });
                                    if (on == "on") != self.state.agent_app {
                                        self.state.agent_app = on == "on";
                                        crate::local::set_agent_app(self.state.agent_app);
                                        self.dirty = true;
                                    }
                                    let mut web = if self.state.agent_http { "on" } else { "off" }.to_string();
                                    setting_row(ui, &p, tr("Let agents make network requests"), tr("The agent can send web requests from this computer (to your servers, your intranet, any site) and read the answers. The first request to each host asks; anything that changes data always asks. On by default."), |ui| {
                                        segmented(ui, &p, &mut web, &[("off", tr("Off")), ("on", tr("On"))]);
                                    });
                                    if (web == "on") != self.state.agent_http {
                                        self.state.agent_http = web == "on";
                                        crate::local::set_agent_http(self.state.agent_http);
                                        self.dirty = true;
                                    }
                                }
                                "Terminal" => {
                                    let mut on = if self.state.agent_terminal { "on" } else { "off" }.to_string();
                                    setting_row(ui, &p, tr("Let agents use the terminal"), tr("The agent can read the terminal panel and type into it, press keys and wait for output, to drive ssh, vim, a REPL or a dev server with you. Every typing asks you first, and you can step in at any time. On by default."), |ui| {
                                        segmented(ui, &p, &mut on, &[("off", tr("Off")), ("on", tr("On"))]);
                                    });
                                    if (on == "on") != self.state.agent_terminal {
                                        self.state.agent_terminal = on == "on";
                                        crate::local::set_agent_terminal(self.state.agent_terminal);
                                        self.dirty = true;
                                    }
                                }
                                "Editor" => {
                                    let mut on = if self.state.inline_suggest { "on" } else { "off" }.to_string();
                                    setting_row(ui, &p, tr("Predict code with the agent"), tr("Greys in the code the agent expects after the caret while you type; Tab takes it, Esc dismisses it. Needs a connected agent, and sends the code around the caret to it."), |ui| {
                                        segmented(ui, &p, &mut on, &[("off", tr("Off")), ("on", tr("On"))]);
                                    });
                                    if (on == "on") != self.state.inline_suggest {
                                        self.state.inline_suggest = on == "on";
                                        self.dirty = true;
                                    }
                                }
                                _ => {
                                    let mut lang = self.state.language.clone();
                                    setting_row(ui, &p, tr("Display language"), tr("Used for menus and messages in V9 Code."), |ui| {
                                        segmented(ui, &p, &mut lang, &[("", tr("System")), ("en", "English"), ("zh", "中文")]);
                                    });
                                    if lang != self.state.language {
                                        self.state.language = lang.clone();
                                        i18n::apply(&lang);
                                        self.dirty = true;
                                    }
                                }
                            }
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
        ui.add_space(18.0);
        ui.label(RichText::new(tr("Usage credits")).size(15.0).bold());
        ui.label(RichText::new(tr("Tick the models that draw on paid usage credits. They get a \"Requires usage credits\" tag in the model menu.")).color(p.weak));
        ui.add_space(6.0);
        let rows: Vec<(String, String)> = self.state.seen_models.clone();
        if rows.is_empty() {
            ui.add_space(6.0);
            weak(ui, tr("Models appear here once a connection has offered them."));
        }
        for (value, name) in rows {
            let marked = self.state.credit_models.iter().any(|m| m.eq_ignore_ascii_case(&value) || m.eq_ignore_ascii_case(&name));
            let mut on = if marked { "on" } else { "off" }.to_string();
            let desc = if name != value { value.clone() } else { String::new() };
            setting_row(ui, p, &name, &desc, |ui| segmented(ui, p, &mut on, &[("off", tr("Off")), ("on", tr("On"))]));
            if (on == "on") != marked {
                self.state.set_credit_model(&value, &name, on == "on");
                self.dirty = true;
            }
        }
    }

    fn settings_connections(&mut self, ui: &mut egui::Ui, p: &theme::Palette, probe: &mut Option<String>) {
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
                    if ui.button(RichText::new(tr("Remove")).color(p.bad)).clicked() {
                        remove = Some(c.id.clone());
                    }
                    if ui.button(tr("Test")).clicked() {
                        *probe = Some(c.id.clone());
                    }
                    if ui.button(tr("Edit")).clicked() {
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
        ui.add_space(18.0);
        let editing = self.editing_connection.clone();
        ui.label(RichText::new(tr(if editing.is_some() { "Edit connection" } else { "Add a connection" })).size(14.0).bold());
        ui.add_space(3.0);
        ui.label(RichText::new(tr("Each connection is a V9 proxy address plus its access token.")).small().color(p.weak));
        ui.add_space(12.0);
        field(ui, p, tr("Name"), |ui| ui.add(egui::TextEdit::singleline(&mut self.add_connection.name).hint_text(tr("Home server")).desired_width(f32::INFINITY).margin(Margin::symmetric(8, 6))));
        field(ui, p, tr("Address"), |ui| ui.add(egui::TextEdit::singleline(&mut self.add_connection.address).hint_text("192.168.1.8:8765").desired_width(f32::INFINITY).margin(Margin::symmetric(8, 6))));
        // say why an address cannot work as soon as it is typed, not after a failed handshake
        let address_error = if self.add_connection.address.trim().is_empty() { None } else { v9_core::link::check_address(&self.add_connection.address).err() };
        if let Some(e) = &address_error {
            ui.label(RichText::new(i18n::address_error(e)).small().color(p.bad));
        }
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
                input = Some(ui.add(egui::TextEdit::singleline(&mut self.add_connection.token).password(!shown).hint_text(tr("Token")).desired_width(w).margin(Margin::symmetric(8, 6))));
            });
            input.unwrap()
        });
        // once address and token are filled in and typing pauses, ask the proxy which agents it has
        let key = format!("{}\n{}", self.add_connection.address.trim(), self.add_connection.token);
        let can_ask = !self.add_connection.address.trim().is_empty() && !self.add_connection.token.is_empty() && address_error.is_none();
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
                ui.add(egui::TextEdit::singleline(&mut self.add_connection.agent).hint_text(tr("The proxy's default agent")).desired_width(f32::INFINITY).margin(Margin::symmetric(8, 6)));
                if let Some((text, color)) = &note {
                    ui.add_space(3.0);
                    ui.label(RichText::new(text).small().color(*color));
                }
            }
            ui.allocate_response(egui::vec2(0.0, 0.0), egui::Sense::hover())
        });
        let c = &self.add_connection;
        let ok = !c.address.trim().is_empty() && !c.token.is_empty() && address_error.is_none();
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if primary_button(ui, tr(if editing.is_some() { "Save" } else { "Add connection" }), ok, p) {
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
            if editing.is_some() && ui.button(tr("Cancel")).clicked() {
                self.editing_connection = None;
                self.add_connection = Connection::default();
                self.sniffed = None;
                self.sniff_due = None;
            }
        });
    }
}

/// The outcome of asking a proxy which agents it has.
enum Sniff {
    Asking,
    Found(Vec<String>, Option<String>),
    Failed(String),
}

fn about_page(ui: &mut egui::Ui, p: &theme::Palette, update: &crate::update::Shared) {
    use crate::update::Status;

    ui.add_space(14.0);
    ui.spacing_mut().item_spacing = egui::vec2(12.0, 6.0);
    ui.horizontal(|ui| {
        let id = egui::Id::unique("about_app_icon");
        let icon = ui.ctx().data(|d| d.get_temp::<egui::TextureHandle>(id)).or_else(|| {
            let image = attach::decode_bytes(include_bytes!("../../../assets/icon-256.png")).ok()?;
            let icon = ui.ctx().load_texture("about_app_icon", image, egui::TextureOptions::LINEAR);
            ui.ctx().data_mut(|d| d.insert_temp(id, icon.clone()));
            Some(icon)
        });
        if let Some(icon) = icon {
            ui.image((icon.id(), egui::vec2(56.0, 56.0)));
        }
        ui.vertical(|ui| {
            ui.label(RichText::new("V9 Code").size(22.0).bold().color(p.text));
            ui.label(RichText::new(tr("Desktop client for coding agents")).color(p.weak));
        });
    });
    ui.add_space(14.0);
    let status = update.status.lock().unwrap().clone();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.allocate_ui_with_layout(egui::vec2(58.0, 22.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.set_min_width(58.0);
            ui.label(RichText::new(tr("Version")).color(p.weak));
        });
        let link = egui::Link::new(env!("CARGO_PKG_VERSION"));
        if ui.add_enabled(!matches!(status, Status::Checking), link).on_hover_text(tr("Check for updates")).clicked() {
            update.check();
            ui.ctx().request_repaint();
        }
        match &status {
            Status::Idle => {
                if ui.small_button(tr("Check for updates")).clicked() {
                    update.check();
                }
            }
            Status::Checking => {
                ui.spinner();
                ui.weak(tr("Checking for updates…"));
            }
            Status::Current => { ui.colored_label(p.ok, tr("Up to date")); }
            Status::Failed => { ui.colored_label(p.bad, tr("Check failed. Click the version to retry.")); }
            Status::Available(u) => {
                ui.hyperlink_to(format!("{} {}", tr("Update"), u.version), &u.url);
            }
        }
    });
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.allocate_ui_with_layout(egui::vec2(58.0, 22.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.set_min_width(58.0);
            ui.label(RichText::new(tr("Author")).color(p.weak));
        });
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.label("木匠");
        ui.hyperlink_to("（card126@gmail.com）", "mailto:card126@gmail.com");
    });

    ui.add_space(22.0);
    ui.label(RichText::new(tr("Technology")).size(16.0).bold());
    ui.add_space(4.0);
    egui::Frame::new().fill(p.side).corner_radius(12).inner_margin(Margin::symmetric(16, 10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        for (i, (name, role)) in [
            ("Rust", "Core application logic"),
            ("eframe + egui", "Desktop windows and interface"),
            ("Tokio", "Asynchronous tasks and network I/O"),
            ("ACP", "Agent Client Protocol for communicating with coding agents"),
        ].into_iter().enumerate() {
            if i > 0 {
                ui.separator();
            }
            if ui.available_width() < 320.0 {
                ui.strong(name);
                ui.label(RichText::new(tr(role)).color(p.weak));
            } else {
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(egui::vec2(124.0, 26.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.set_min_width(124.0);
                        ui.strong(name);
                    });
                    ui.add(egui::Label::new(RichText::new(tr(role)).color(p.weak)).wrap());
                });
            }
        }
    });
}

struct SettingsPage {
    title: &'static str,
    hint: &'static str,
    icon: Icon,
    group: u8,
}

const SETTINGS_PAGES: [SettingsPage; 8] = [
    SettingsPage { title: "Connections", hint: "", icon: Icon::Link, group: 1 },
    SettingsPage { title: "Usage", hint: "Tokens spent and the models that draw on paid usage credits.", icon: Icon::Diff, group: 1 },
    SettingsPage { title: "Appearance", hint: "", icon: Icon::Palette, group: 2 },
    SettingsPage { title: "Editor", hint: "", icon: Icon::Code, group: 2 },
    SettingsPage { title: "Terminal", hint: "", icon: Icon::Terminal, group: 2 },
    SettingsPage { title: "Agents", hint: "", icon: Icon::Sparkle, group: 2 },
    SettingsPage { title: "Language", hint: "", icon: Icon::Translate, group: 2 },
    SettingsPage { title: "About Us", hint: "", icon: Icon::Globe, group: 3 },
];

/// One setting: title and description on the left, its control on the right, a hairline below.
fn setting_row(ui: &mut egui::Ui, p: &theme::Palette, title: &str, desc: &str, control: impl FnOnce(&mut egui::Ui)) {
    row_frame(ui, p, |ui| {
        let labels = |ui: &mut egui::Ui| {
            ui.label(RichText::new(title).size(14.0));
            if !desc.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new(desc).color(p.weak));
            }
        };
        if ui.available_width() < 470.0 {
            labels(ui);
            ui.add_space(8.0);
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 28.0), egui::Layout::right_to_left(egui::Align::Center), control);
        } else {
            split_row(ui, 0.55, labels, control);
        }
    });
}

/// Text on the left (`frac` of the width), a control on the right, both centred on the row's height.
fn split_row(ui: &mut egui::Ui, frac: f32, left: impl FnOnce(&mut egui::Ui), right: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let total = ui.available_width();
        let left_w = (total * frac).max(120.0);
        let h = ui.allocate_ui_with_layout(egui::vec2(left_w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_width(left_w);
            left(ui)
        }).response.rect.height();
        ui.allocate_ui_with_layout(egui::vec2((total - left_w - 8.0).max(0.0), h), egui::Layout::right_to_left(egui::Align::Center), right);
    });
}

/// Vertical padding and a hairline under a row.
fn row_frame(ui: &mut egui::Ui, p: &theme::Palette, content: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(16.0);
    content(ui);
    ui.add_space(16.0);
    let y = ui.cursor().top();
    let r = ui.max_rect();
    ui.painter().hline(r.x_range(), y, egui::Stroke::new(1.0, p.line.gamma_multiply(0.6)));
}

/// A row of exclusive choices in one rounded track; the chosen one is raised.
fn segmented(ui: &mut egui::Ui, p: &theme::Palette, current: &mut String, options: &[(&str, &str)]) {
    egui::Frame::new().fill(p.card).corner_radius(10).inner_margin(Margin::same(3)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        // right_to_left lays out backwards: add the last option first so the order reads left to right
        for (value, label) in options.iter().rev() {
            let selected = current.as_str() == *value;
            let galley = ui.painter().layout_no_wrap(label.to_string(), egui::FontId::proportional(14.0), if selected { p.text } else { p.weak });
            let (r, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 18.0, 24.0), egui::Sense::click());
            if selected {
                ui.painter().rect(r, 8, p.bg, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
            }
            ui.painter().galley(r.center() - galley.size() / 2.0, galley, p.text);
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                *current = value.to_string();
            }
        }
    });
}

/// How many times a dropped connection is retried before the thread waits for the next message.
const RECONNECT_TRIES: u32 = 6;

/// 1s, 2s, 4s, 8s, 16s, then 30s.
fn backoff(attempt: u32) -> Duration {
    Duration::from_secs((1u64 << attempt.saturating_sub(1).min(5)).min(30))
}

static DEMO_USAGE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static DEMO_PLUS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn palette_of(ctx: &egui::Context) -> theme::Palette {
    theme::palette(ctx.global_style().visuals.dark_mode)
}

pub fn apply_theme(ctx: &egui::Context, pref: &str) {
    ctx.set_theme(match pref {
        "light" => egui::ThemePreference::Light,
        "dark" => egui::ThemePreference::Dark,
        _ => egui::ThemePreference::System,
    });
}

enum TabClick {
    None,
    Select,
    Close,
}

/// One tab of the side pane: icon, name and a close cross that shows on hover or when in front.
fn tab(ui: &mut egui::Ui, icon: Icon, label: &str, active: bool, p: &theme::Palette) -> TabClick {
    let font = egui::FontId::proportional(13.5);
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, p.text);
    let size = egui::vec2(12.0 + 16.0 + 6.0 + galley.size().x + 8.0 + 18.0 + 8.0, 30.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if active || resp.hovered() {
        ui.painter().rect_filled(rect, 8.0, if active { p.bubble } else { p.bubble.gamma_multiply(0.55) });
    }
    let color = if active { p.text } else { p.weak };
    icons::paint(ui.painter(), icon, egui::Rect::from_center_size(egui::pos2(rect.left() + 20.0, rect.center().y), egui::vec2(16.0, 16.0)), color);
    ui.painter().galley(egui::pos2(rect.left() + 34.0, rect.center().y - galley.size().y / 2.0), galley.clone(), color);
    let cross = egui::Rect::from_center_size(egui::pos2(rect.right() - 16.0, rect.center().y), egui::vec2(18.0, 18.0));
    let over_cross = ui.input(|i| i.pointer.hover_pos()).is_some_and(|pos| cross.contains(pos));
    if active || resp.hovered() {
        if over_cross {
            ui.painter().rect_filled(cross, 5.0, p.line);
        }
        icons::paint(ui.painter(), Icon::Close, cross, if over_cross { p.text } else { p.weak });
    }
    if resp.clicked() {
        if over_cross { TabClick::Close } else { TabClick::Select }
    } else if resp.middle_clicked() {
        TabClick::Close
    } else {
        TabClick::None
    }
}

/// The list of panels that can be opened, each with its shortcut.
fn launcher(ui: &mut egui::Ui, actions: &mut Vec<Action>, p: &theme::Palette, new_shell: Option<&str>) {
    for (pane, icon, label, keys) in [
        (Pane::Changes, Icon::Diff, "Changes", "Cmd+Shift+D"),
        (Pane::Browser, Icon::Globe, "Browser", "Cmd+Shift+B"),
        (Pane::Terminal, Icon::Terminal, "Terminal", "Cmd+J"),
        (Pane::Simulator, Icon::Phone, "iOS Simulator", ""),
    ] {
        if pane == Pane::Simulator && !cfg!(target_os = "macos") {
            continue;
        }
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.hovered() {
            ui.painter().rect_filled(rect, 8.0, p.bubble.gamma_multiply(0.7));
        }
        icons::paint(ui.painter(), icon, egui::Rect::from_center_size(egui::pos2(rect.left() + 18.0, rect.center().y), egui::vec2(16.0, 16.0)), p.text);
        ui.painter().text(egui::pos2(rect.left() + 38.0, rect.center().y), egui::Align2::LEFT_CENTER, tr(label), egui::FontId::proportional(15.0), p.text);
        ui.painter().text(egui::pos2(rect.right() - 10.0, rect.center().y), egui::Align2::RIGHT_CENTER, keys, egui::FontId::proportional(12.0), p.weak);
        if resp.clicked() {
            // another shell when the panel already has one: that is what "+" is for
            match (pane, new_shell) {
                (Pane::Terminal, Some(thread)) => actions.push(Action::NewTerminal(thread.to_string())),
                _ => actions.push(Action::OpenTab(pane)),
            }
            ui.close();
        }
    }
}

/// The filled call-to-action button; true when clicked. A disabled one is drawn by hand so its
/// text stays readable: muted fill, muted but clear text, no click.
pub(crate) fn primary_button(ui: &mut egui::Ui, text: &str, enabled: bool, p: &theme::Palette) -> bool {
    let (fill, color) = if enabled { (p.accent, Color32::WHITE) } else { (p.bubble, p.weak) };
    let r = ui.add(egui::Button::new(RichText::new(text).color(color).bold()).fill(fill).stroke(egui::Stroke::NONE).min_size(egui::vec2(0.0, 32.0)).sense(if enabled { egui::Sense::click() } else { egui::Sense::hover() }));
    if enabled {
        r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
    } else {
        false
    }
}

/// Dims everything behind a modal. Returns true when the dimmed area is clicked.
fn scrim(ctx: &egui::Context, id: &str) -> bool {
    let dark = ctx.global_style().visuals.dark_mode;
    let rect = ctx.content_rect();
    egui::Area::new(egui::Id::NULL.with(id)).order(egui::Order::Middle).fixed_pos(rect.min).show(ctx, |ui| {
        let (r, resp) = ui.allocate_exact_size(rect.size(), egui::Sense::click());
        ui.painter().rect_filled(r, 0.0, Color32::from_black_alpha(if dark { 150 } else { 90 }));
        resp.clicked()
    }).inner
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

static DEMO_OPENED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A quiet "Sonnet 5.5" button that opens, above it, the options the agent offers for `kind`:
/// the first four with their number keys, the rest under a submenu.
fn choice_menu(ui: &mut egui::Ui, thread: &str, kind: ChoiceKind, label: &str, c: &v9_core::acp::Choice, state: &State, actions: &mut Vec<Action>, p: &theme::Palette) {
    let current = c.current_name();
    let current = if current.chars().count() > 28 { format!("{}…", current.chars().take(27).collect::<String>()) } else { current.to_string() };
    let resp = ui
        .add(egui::Button::new(RichText::new(current).size(14.0).color(if kind == ChoiceKind::Model { p.text } else { p.weak })).frame(false))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label);
    if kind == ChoiceKind::Model && std::env::var_os("V9_DEMO_MENU").is_some() && ui.ctx().cumulative_frame_nr() > 20 && !DEMO_OPENED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        egui::Popup::open_id(ui.ctx(), resp.id.with("popup"));
    }
    const SHOWN: usize = 4;
    const KEYS: [Key; SHOWN] = [Key::Num1, Key::Num2, Key::Num3, Key::Num4];
    let mut pick: Option<usize> = None;
    let mut mark: Option<usize> = None;
    let frame = egui::Frame::popup(ui.style()).corner_radius(14).inner_margin(8);
    egui::Popup::menu(&resp).align(egui::RectAlign::TOP_START).frame(frame).show(|ui| {
        ui.set_width(310.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        for (n, o) in c.options.iter().take(SHOWN).enumerate() {
            let (clicked, toggled) = choice_row(ui, &o.name, &o.description, state.needs_credits(o), kind == ChoiceKind::Model && !o.credits, o.value == c.current, Some(n + 1), p);
            if toggled {
                mark = Some(n);
            }
            if clicked || ui.input_mut(|i| i.consume_key(Modifiers::NONE, KEYS[n])) {
                pick = Some(n);
                ui.close();
            }
        }
        if c.options.len() > SHOWN {
            ui.separator();
            ui.menu_button(format!("  {}", tr("More models")), |ui| {
                ui.set_width(230.0);
                for (n, o) in c.options.iter().enumerate().skip(SHOWN) {
                    let (clicked, toggled) = choice_row(ui, &o.name, &o.description, state.needs_credits(o), kind == ChoiceKind::Model && !o.credits, o.value == c.current, None, p);
                    if toggled {
                        mark = Some(n);
                    }
                    if clicked {
                        pick = Some(n);
                        ui.close();
                    }
                }
            });
        }
    });
    if let Some(n) = mark {
        let o = &c.options[n];
        actions.push(Action::SetCreditModel { value: o.value.clone(), name: o.name.clone(), on: !state.needs_credits(o) });
    }
    if let Some(n) = pick {
        let o = &c.options[n];
        if o.value != c.current {
            actions.push(Action::SetChoice { thread: thread.to_string(), kind, via: c.via.clone(), value: o.value.clone() });
        }
    }
}

/// The reasoning effort: its own quiet button beside the mode, opening the levels above it.
fn effort_menu(ui: &mut egui::Ui, thread: &str, e: &v9_core::acp::Choice, state: &State, actions: &mut Vec<Action>, p: &theme::Palette) {
    let resp = ui
        .add(egui::Button::new(RichText::new(e.current_name()).size(14.0).color(p.weak)).frame(false))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tr("Effort"));
    let mut pick: Option<usize> = None;
    let frame = egui::Frame::popup(ui.style()).corner_radius(14).inner_margin(8);
    egui::Popup::menu(&resp).align(egui::RectAlign::TOP_START).frame(frame).show(|ui| {
        ui.set_width(160.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        for (n, o) in e.options.iter().enumerate() {
            if choice_row(ui, &o.name, &o.description, state.needs_credits(o), false, o.value == e.current, None, p).0 {
                pick = Some(n);
                ui.close();
            }
        }
    });
    if let Some(n) = pick {
        let o = &e.options[n];
        if o.value != e.current {
            actions.push(Action::SetChoice { thread: thread.to_string(), kind: ChoiceKind::Effort, via: e.via.clone(), value: o.value.clone() });
        }
    }
}

/// The chat / code switch: two icon buttons in a pill. Returns the new mode when one is clicked.
/// Makes the empty parts of the top strip move the window (the macOS title bar is hidden); a
/// double click zooms it. Call before the widgets, so they sit on top.
fn window_edges(ctx: &egui::Context) {
    use egui::{CursorIcon as Cursor, viewport::ResizeDirection as Edge};
    let screen = ctx.content_rect();
    let Some((pos, pressed)) = ctx.input(|i| {
        let v = i.viewport();
        if v.maximized == Some(true) || v.fullscreen == Some(true) || (i.pointer.any_down() && !i.pointer.primary_pressed()) {
            return None;
        }
        Some((i.pointer.hover_pos()?, i.pointer.primary_pressed()))
    }) else { return };
    if !screen.contains(pos) {
        return;
    }
    let (edge, cursor) = match (pos.x - screen.left() < 5.0, screen.right() - pos.x < 5.0,
                               pos.y - screen.top() < 5.0, screen.bottom() - pos.y < 5.0) {
        (true, _, true, _) => (Edge::NorthWest, Cursor::ResizeNwSe),
        (true, _, _, true) => (Edge::SouthWest, Cursor::ResizeNeSw),
        (_, true, true, _) => (Edge::NorthEast, Cursor::ResizeNeSw),
        (_, true, _, true) => (Edge::SouthEast, Cursor::ResizeNwSe),
        (true, ..) => (Edge::West, Cursor::ResizeHorizontal),
        (_, true, ..) => (Edge::East, Cursor::ResizeHorizontal),
        (_, _, true, _) => (Edge::North, Cursor::ResizeVertical),
        (_, _, _, true) => (Edge::South, Cursor::ResizeVertical),
        _ => return,
    };
    ctx.set_cursor_icon(cursor);
    if pressed {
        ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(edge));
    }
}

/// Use the same 72-point leading inset as the macOS title bar.
fn window_caption(ui: &mut egui::Ui, margin: f32) {
    use egui::{Color32, ViewportCommand, vec2};
    let (maximized, fullscreen) = ui.ctx().input(|i| {
        let v = i.viewport();
        (v.maximized.unwrap_or(false), v.fullscreen.unwrap_or(false))
    });
    let (green_tip, green_cmd) = if fullscreen {
        (tr("Exit full screen"), ViewportCommand::Fullscreen(false))
    } else {
        (tr(if maximized { "Restore" } else { "Maximize" }), ViewportCommand::Maximized(!maximized))
    };
    ui.add_space(12.0 - margin);
    let (group, _) = ui.allocate_exact_size(vec2(56.0, 30.0), egui::Sense::hover());
    let hover = ui.rect_contains_pointer(group);
    for (index, (color, tip, command)) in [
        (Color32::from_rgb(255, 95, 87), tr("Close"), ViewportCommand::Close),
        (Color32::from_rgb(255, 189, 46), tr("Minimize"), ViewportCommand::Minimized(true)),
        (Color32::from_rgb(40, 200, 64), green_tip, green_cmd),
    ].into_iter().enumerate() {
        let c = group.left_center() + vec2(6.0 + index as f32 * 22.0, 0.0);
        let hit = egui::Rect::from_center_size(c, vec2(20.0, 24.0));
        let response = ui.interact(hit, ui.make_persistent_id(("caption", index)), egui::Sense::click()).on_hover_text(tip);
        let painter = ui.painter();
        painter.circle_filled(c, 6.5, color);
        if hover || response.hovered() {
            let stroke = egui::Stroke::new(1.2, Color32::from_black_alpha(175));
            let line = |d: egui::Vec2| painter.line_segment([c - d, c + d], stroke);
            if index == 0 {
                line(vec2(2.6, 2.6));
                line(vec2(2.6, -2.6));
            } else {
                line(vec2(3.5, 0.0));
                if index == 2 && !maximized && !fullscreen {
                    line(vec2(0.0, 3.5));
                } else if index == 2 {
                    line(vec2(2.5, -2.5));
                }
            }
        }
        if response.clicked() {
            ui.ctx().send_viewport_cmd(command);
        }
    }
}

fn window_grab(ui: &mut egui::Ui) {
    let grab = ui.interact(ui.max_rect(), ui.make_persistent_id("window-grab"), egui::Sense::click_and_drag());
    if grab.drag_started() {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
    if grab.double_clicked() {
        #[cfg(target_os = "macos")]
        {
            crate::mac::ZOOM_REQUEST.store(true, std::sync::atomic::Ordering::Relaxed);
            return;
        }
        #[allow(unreachable_code)]
        let max = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
    }
}

/// A conversation as Markdown, for "Export conversation".
fn thread_markdown(t: &crate::model::Thread) -> String {
    let mut out = format!("# {}\n\n", t.title);
    for i in &t.items {
        match i {
            Item::User(u) => out.push_str(&format!("## You\n\n{u}\n\n")),
            Item::Agent(a) => out.push_str(&format!("## Assistant\n\n{a}\n\n")),
            _ => {}
        }
    }
    out.trim_end().to_string() + "\n"
}

fn mode_switch(ui: &mut egui::Ui, mode: usize, changes: usize, p: &theme::Palette) -> Option<usize> {
    let mut picked = None;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(105.0, theme::TOP_TAB_HEIGHT), egui::Sense::hover());
    let (track, selected, border) = if ui.visuals().dark_mode {
        (p.bubble, Color32::from_rgb(61, 68, 83), Color32::from_rgb(78, 86, 102))
    } else {
        (p.line, p.card, Color32::from_gray(216))
    };
    ui.painter().rect_filled(rect, 8.0, track);
    for (n, (icon, tip)) in [(Icon::Chat, tr("Chat")), (Icon::ModeCode, tr("Code")), (Icon::Branch, tr("Source control"))].into_iter().enumerate() {
        let width = rect.width() / 3.0;
        let cell = egui::Rect::from_min_size(rect.min + egui::vec2(n as f32 * width, 0.0), egui::vec2(width, rect.height()));
        let resp = ui.interact(cell, ui.make_persistent_id(("mode", n)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
        if mode == n {
            ui.painter().rect(cell, 8.0, selected, egui::Stroke::new(1.0, border), egui::StrokeKind::Inside);
        } else if resp.hovered() {
            ui.painter().rect_filled(cell, 8.0, selected.gamma_multiply(0.5));
        }
        icons::paint(ui.painter(), icon, cell, p.text);
        if n == 2 && changes > 0 {
            let badge = egui::Rect::from_center_size(cell.right_top() + egui::vec2(-8.0, 7.0), egui::vec2(14.0, 12.0));
            ui.painter().rect_filled(badge, 6.0, p.accent);
            ui.painter().text(badge.center(), egui::Align2::CENTER_CENTER, changes.min(99), egui::FontId::proportional(9.0), egui::Color32::WHITE);
        }
        if resp.clicked() && mode != n {
            picked = Some(n);
        }
    }
    picked
}

/// 53_000 -> "53k", 1_200_000 -> "1.2M".
fn tokens(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{}k", (n as f64 / 1000.0).round() as u64),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0).replace(".0M", "M"),
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// "2:00 PM" (English) or "14:00" (Chinese) for a unix time, on the local clock.
fn clock_text(at: u64) -> String {
    let local = (at as i64 + crate::model::local_offset()).max(0) as u64;
    let (h, m) = (local % 86_400 / 3600, local % 3600 / 60);
    match i18n::current() {
        i18n::Lang::Zh => format!("{h:02}:{m:02}"),
        i18n::Lang::En => format!("{}:{m:02} {}", if h % 12 == 0 { 12 } else { h % 12 }, if h < 12 { "AM" } else { "PM" }),
    }
}

/// "Resets at 2:00 PM" today, "Resets Tuesday 12:00 PM" on another day.
fn resets_text(at: u64) -> String {
    let day = |t: u64| ((t as i64 + crate::model::local_offset()).max(0) / 86_400) as u64;
    let time = clock_text(at);
    if day(at) == day(now_secs()) {
        return trf("Resets at {}", &[&time]);
    }
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    // 1970-01-01 was a Thursday
    let name = DAYS[((day(at) + 4) % 7) as usize];
    trf("Resets {} {}", &[tr(name), &time])
}

/// "2 hr 36 min" / "1 hr" / "12 min" for a span in seconds.
fn span_text(secs: u64) -> String {
    let (h, m) = (secs / 3600, secs % 3600 / 60);
    match (h, m) {
        (0, m) => trf("{} min", &[&m.to_string()]),
        (h, 0) => trf("{} hr", &[&h.to_string()]),
        (h, m) => format!("{} {}", trf("{} hr", &[&h.to_string()]), trf("{} min", &[&m.to_string()])),
    }
}

/// One quota window: its name and reset time, a bar of the share used with a tick for how far the
/// window itself has run, and the percentage.
fn quota_row(ui: &mut egui::Ui, p: &theme::Palette, w: &crate::model::QuotaWindow) {
    let (title, len) = match w.window.as_str() {
        "five_hour" => (tr("Current session").to_string(), 5 * 3600),
        "seven_day" => (tr("This week").to_string(), 7 * 86_400),
        other => (other.replace('_', " "), 0),
    };
    let now = now_secs();
    let remaining = w.resets_at.saturating_sub(now);
    let elapsed_frac = if len > 0 { 1.0 - (remaining.min(len) as f32 / len as f32) } else { 0.0 };
    let caption = if len == 0 {
        String::new()
    } else if len > 86_400 {
        let day = ((len - remaining.min(len)) / 86_400 + 1).min(len / 86_400);
        trf("Now: day {} of {}", &[&day.to_string(), &(len / 86_400).to_string()])
    } else {
        trf("Now: {} of {}", &[&span_text(len - remaining.min(len)), &span_text(len)])
    };
    let used = w.used.clamp(0.0, 1.0) as f32;
    let width = ui.available_width();
    let compact = width < 530.0;
    let (row, response) = ui.allocate_exact_size(egui::vec2(width, if compact { 100.0 } else { 66.0 }), egui::Sense::hover());
    let painter = ui.painter();
    let hover = ui.ctx().animate_bool_with_time(response.id.with("quota_hover"), response.hovered(), 0.14);
    let bg = p.card.lerp_to_gamma(p.bubble, 0.75 * hover);
    let detail = p.weak.lerp_to_gamma(p.text, 0.45 * hover);
    painter.rect_filled(row.shrink2(egui::vec2(0.0, 2.0)), 8.0, bg);
    let left = row.left() + 10.0;
    let right = row.right() - 10.0;
    let center = row.top() + 29.0;
    let bar_left = if compact { left } else { left + (width * 0.30).max(190.0) };
    let bar_right = if compact { right } else { right - width * 0.12 };
    let y = if compact { row.top() + 62.0 } else { center };
    let bar = egui::Rect::from_min_max(egui::pos2(bar_left, y - 4.0), egui::pos2(bar_right, y + 4.0));
    let label_right = if compact { right - 48.0 } else { bar_left - 8.0 };
    let labels = painter.with_clip_rect(row.intersect(ui.clip_rect()).intersect(egui::Rect::everything_left_of(label_right)));
    let font = egui::FontId::proportional;
    labels.text(egui::pos2(left, center - 11.0), egui::Align2::LEFT_CENTER, title, font(14.0), p.text);
    if w.resets_at > 0 {
        labels.text(egui::pos2(left, center + 11.0), egui::Align2::LEFT_CENTER, resets_text(w.resets_at), font(13.0), detail);
    }
    painter.text(egui::pos2(right, center), egui::Align2::RIGHT_CENTER, format!("{:.0}%", used * 100.0), font(13.0), detail);
    if bar.width() <= 0.0 {
        return;
    }
    let blue = Color32::from_rgb(35, 128, 230);
    let track = if used > 0.0 { blue } else { p.weak };
    painter.rect(bar, 4.0, track.gamma_multiply(0.12), egui::Stroke::new(1.0, p.text.gamma_multiply(0.06)), egui::StrokeKind::Inside);
    if used > 0.0 {
        let mut fill = bar;
        fill.set_width(bar.width() * used);
        painter.rect_filled(fill, 4.0, blue);
    }
    if len > 0 && w.resets_at > 0 {
        let x = bar.left() + bar.width() * elapsed_frac;
        let tick = egui::Rect::from_center_size(egui::pos2(x, y), egui::vec2(2.0, 16.0));
        painter.rect_filled(tick.expand(1.0), 2.0, bg);
        painter.rect_filled(tick, 1.0, p.text);
        let text = painter.layout_no_wrap(caption, font(12.5), detail);
        let start = (x - text.size().x / 2.0).clamp(bar.left(), (bar.right() - text.size().x).max(bar.left()));
        painter.galley(egui::pos2(start, y + 11.0), text, detail);
    }
}

/// A ring of radius `r` filled clockwise from the top up to `frac`.
fn ring_gauge(painter: &egui::Painter, c: egui::Pos2, r: f32, frac: f32, color: Color32, track: Color32) {
    painter.circle_stroke(c, r, egui::Stroke::new(2.5, track));
    if frac > 0.0 {
        let steps = ((frac * 48.0).ceil() as usize).max(2);
        let pts: Vec<egui::Pos2> = (0..=steps)
            .map(|k| {
                let a = -std::f32::consts::FRAC_PI_2 + frac * std::f32::consts::TAU * k as f32 / steps as f32;
                c + egui::vec2(a.cos(), a.sin()) * r
            })
            .collect();
        painter.add(egui::Shape::line(pts, egui::Stroke::new(2.5, color)));
    }
}

const UPDATE_BUTTON_SIZE: f32 = 28.0;



/// Show the target version on hover and open its release page on click.
fn update_button(ui: &mut egui::Ui, u: &crate::update::Update, p: &theme::Palette) {
    let (rect, resp) = ui.allocate_exact_size(egui::Vec2::splat(UPDATE_BUTTON_SIZE), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = if resp.hovered() { p.text.gamma_multiply(0.85) } else { p.text };
    ui.painter().circle_filled(rect.center(), 8.0, fill);
    icons::paint(ui.painter(), Icon::Download, egui::Rect::from_center_size(rect.center(), egui::vec2(16.0, 16.0)), p.bg);
    resp.clone().on_hover_text(format!("{} v{}", tr("Update"), u.version));
    if resp.clicked() {
        crate::code::open_external(std::path::Path::new(&u.url), false);
    }
}

/// A small ring showing how full the context window is; click it for the numbers.
fn usage_ring(ui: &mut egui::Ui, used: u64, size: u64, p: &theme::Palette) {
    let frac = (used as f32 / size.max(1) as f32).clamp(0.0, 1.0);
    let color = if frac >= 0.9 { p.bad } else if frac >= 0.7 { p.warn_line } else { p.accent };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(trf("Context window: {}% used", &[&format!("{}", (frac * 100.0).round() as u32)]));
    if resp.hovered() {
        ui.painter().rect_filled(rect, 8.0, p.bubble);
    }
    ring_gauge(ui.painter(), rect.center(), 8.0, frac, color, p.line);
    if std::env::var_os("V9_DEMO_USAGE").is_some() && ui.ctx().cumulative_frame_nr() > 20 && !DEMO_USAGE.swap(true, std::sync::atomic::Ordering::Relaxed) {
        egui::Popup::open_id(ui.ctx(), resp.id.with("popup"));
    }
    let frame = egui::Frame::popup(ui.style()).corner_radius(16).inner_margin(Margin::symmetric(18, 14));
    egui::Popup::menu(&resp).align(egui::RectAlign::TOP_END).gap(8.0).frame(frame).show(|ui| {
        ui.set_width(300.0);
        ui.label(RichText::new(tr("Context window")).color(p.weak));
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Used in this conversation")).size(15.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(format!("{}%", (frac * 100.0).round() as u32)).size(15.0));
                ui.label(RichText::new(format!("{} / {}", tokens(used), tokens(size))).color(p.weak));
            });
        });
        ui.add_space(6.0);
        let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.0), egui::Sense::hover());
        ui.painter().rect_filled(bar, 3.0, p.line);
        ui.painter().rect_filled(egui::Rect::from_min_size(bar.min, egui::vec2(bar.width() * frac, bar.height())), 3.0, color);
    });
}

/// One roomy menu row: the name on the left, a blue check (current) or its number key on the right.
/// Returns (the row was picked, its credits mark was toggled). `markable` rows show a small button
/// on hover to mark the model as drawing on paid usage credits (or take the mark off).
fn choice_row(ui: &mut egui::Ui, name: &str, description: &str, credits: bool, markable: bool, current: bool, number: Option<usize>, p: &theme::Palette) -> (bool, bool) {
    let (rect, mut resp) = ui.allocate_exact_size(egui::vec2(ui.available_width().min(400.0), 32.0), egui::Sense::click());
    resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if !description.is_empty() {
        resp = resp.on_hover_text(description);
    }
    if resp.hovered() {
        ui.painter().rect_filled(rect, 8.0, p.bubble);
    }
    let font = egui::TextStyle::Body.resolve(ui.style());
    let name_rect = ui.painter().text(rect.left_center() + egui::vec2(10.0, 0.0), egui::Align2::LEFT_CENTER, name, font.clone(), p.text);
    if credits {
        // a small pill: (i) Requires usage credits
        let small = egui::TextStyle::Small.resolve(ui.style());
        let galley = ui.painter().layout_no_wrap(tr("Requires usage credits").to_string(), small, p.weak);
        let pill = egui::Rect::from_min_size(
            egui::pos2(name_rect.right() + 10.0, rect.center().y - 11.0),
            egui::vec2(galley.size().x + 32.0, 22.0),
        );
        ui.painter().rect_filled(pill, 11.0, p.bubble);
        let ic = egui::pos2(pill.left() + 12.0, pill.center().y);
        ui.painter().circle_stroke(ic, 5.5, egui::Stroke::new(1.2, p.weak));
        ui.painter().line_segment([ic + egui::vec2(0.0, -0.5), ic + egui::vec2(0.0, 2.5)], egui::Stroke::new(1.2, p.weak));
        ui.painter().circle_filled(ic + egui::vec2(0.0, -2.5), 0.8, p.weak);
        ui.painter().galley(egui::pos2(pill.left() + 22.0, pill.center().y - galley.size().y / 2.0), galley, p.weak);
    }
    let right = rect.right_center() - egui::vec2(12.0, 0.0);
    let mut toggled = false;
    if markable && (resp.hovered() || resp.contains_pointer()) {
        let spot = egui::Rect::from_center_size(right - egui::vec2(34.0, 0.0), egui::vec2(24.0, 24.0));
        let tip = if credits { tr("Remove the usage credits mark") } else { tr("Mark as requiring usage credits") };
        let mark = ui.interact(spot, resp.id.with("credit-mark"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
        let ink = if mark.hovered() { p.text } else { p.weak };
        if mark.hovered() {
            ui.painter().rect_filled(spot, 6.0, p.line);
        }
        let ic = spot.center();
        ui.painter().circle_stroke(ic, 6.5, egui::Stroke::new(1.3, ink));
        if credits {
            ui.painter().line_segment([ic + egui::vec2(-3.0, 0.0), ic + egui::vec2(3.0, 0.0)], egui::Stroke::new(1.3, ink));
        } else {
            ui.painter().line_segment([ic + egui::vec2(0.0, -3.0), ic + egui::vec2(0.0, 3.0)], egui::Stroke::new(1.3, ink));
            ui.painter().line_segment([ic + egui::vec2(-3.0, 0.0), ic + egui::vec2(3.0, 0.0)], egui::Stroke::new(1.3, ink));
        }
        toggled = mark.clicked();
    }
    if current {
        icons::paint(ui.painter(), Icon::Check, egui::Rect::from_center_size(right - egui::vec2(4.0, 0.0), egui::vec2(16.0, 16.0)), p.accent);
    } else if let Some(n) = number {
        ui.painter().text(right, egui::Align2::RIGHT_CENTER, n.to_string(), font, p.weak);
    }
    (resp.clicked() && !toggled, toggled)
}

/// A roomy menu row with an icon, for actions rather than choices.
/// A row of a menu that picks one value: the chosen one has a check at its end.
fn menu_choice(ui: &mut egui::Ui, text: &str, selected: bool, p: &theme::Palette) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().rect_filled(rect, 8.0, p.bubble);
    }
    ui.painter().text(rect.left_center() + egui::vec2(12.0, 0.0), egui::Align2::LEFT_CENTER, text, egui::TextStyle::Body.resolve(ui.style()), p.text);
    if selected {
        icons::paint(ui.painter(), Icon::Check, egui::Rect::from_center_size(rect.right_center() - egui::vec2(18.0, 0.0), egui::vec2(16.0, 16.0)), p.text);
    }
    resp.clicked()
}

fn agent_menu_row(ui: &mut egui::Ui, agent: &str, name: &str, selected: bool, p: &theme::Palette) -> bool {
    let (rect, row) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), egui::Sense::click());
    let row = row.on_hover_cursor(egui::CursorIcon::PointingHand);
    if row.hovered() || row.has_focus() {
        ui.painter().rect_filled(rect, 8.0, p.bubble);
    }
    let b = icons::Brand::detect(&[agent, name]);
    icons::paint_brand(ui.painter(), b, rect.left_center() + egui::vec2(20.0, 0.0), 18.0, p.text);
    ui.painter().with_clip_rect(rect.shrink2(egui::vec2(34.0, 0.0))).text(rect.left_center() + egui::vec2(40.0, 0.0), egui::Align2::LEFT_CENTER, name, egui::TextStyle::Body.resolve(ui.style()), p.text);
    if selected {
        icons::paint(ui.painter(), Icon::Check, egui::Rect::from_center_size(rect.right_center() - egui::vec2(18.0, 0.0), egui::vec2(16.0, 16.0)), p.text);
    }
    row.widget_info(|| egui::WidgetInfo::selected(egui::Role::MenuItemRadio, true, selected, name));
    row.clicked()
}

fn menu_row(ui: &mut egui::Ui, icon: Icon, text: &str, p: &theme::Palette) -> bool {
    menu_row_with(ui, icon, text, "", p)
}

/// A row that opens a submenu to its right; greyed out (and returning `false`) when `enabled` is not set.
fn submenu_row(ui: &mut egui::Ui, icon: Icon, text: &str, enabled: bool, p: &theme::Palette) -> (egui::Response, bool) {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect_filled(rect, 8.0, p.bubble);
    }
    let ink = if enabled { p.text } else { p.weak };
    icons::paint(ui.painter(), icon, egui::Rect::from_center_size(rect.left_center() + egui::vec2(18.0, 0.0), egui::vec2(16.0, 16.0)), p.weak);
    ui.painter().text(rect.left_center() + egui::vec2(34.0, 0.0), egui::Align2::LEFT_CENTER, text, egui::TextStyle::Body.resolve(ui.style()), ink);
    icons::paint(ui.painter(), Icon::ChevronRight, egui::Rect::from_center_size(rect.right_center() - egui::vec2(16.0, 0.0), egui::vec2(16.0, 16.0)), p.weak);
    (resp, enabled)
}

/// A menu row with a keyboard hint at its right edge.
fn menu_row_with(ui: &mut egui::Ui, icon: Icon, text: &str, hint: &str, p: &theme::Palette) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().rect_filled(rect, 8.0, p.bubble);
    }
    icons::paint(ui.painter(), icon, egui::Rect::from_center_size(rect.left_center() + egui::vec2(18.0, 0.0), egui::vec2(16.0, 16.0)), p.weak);
    ui.painter().text(rect.left_center() + egui::vec2(34.0, 0.0), egui::Align2::LEFT_CENTER, text, egui::TextStyle::Body.resolve(ui.style()), p.text);
    if !hint.is_empty() {
        ui.painter().text(rect.right_center() - egui::vec2(12.0, 0.0), egui::Align2::RIGHT_CENTER, hint, egui::TextStyle::Small.resolve(ui.style()), p.weak);
    }
    resp.clicked()
}

/// 47 -> "47s", 167 -> "2m 47s", 3700 -> "1h 1m".
fn elapsed(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m {}s", secs / 60, secs % 60),
        _ => format!("{}h {}m", secs / 3600, secs % 3600 / 60),
    }
}

/// A label above a full-width input.
fn field(ui: &mut egui::Ui, p: &theme::Palette, label: &str, input: impl FnOnce(&mut egui::Ui) -> egui::Response) {
    ui.label(RichText::new(label).small().color(p.weak));
    ui.add_space(4.0);
    input(ui);
    ui.add_space(12.0);
}

/// A file's patch the way a review tool shows it: old and new line numbers, a coloured bar and tint
/// on added and removed lines, and a "N unmodified lines" divider where the patch skips over the
/// untouched part of the file. Long lines scroll sideways.
pub(crate) fn diff_lines(ui: &mut egui::Ui, patch: &crate::diffview::FileDiff, p: &theme::Palette) {
    use crate::diffview::{hunk_start, Kind};
    if patch.binary {
        ui.label(RichText::new(tr("Binary file")).color(p.weak));
    }
    const MAX: usize = 1500;
    // (kind, old line, new line, text, unmodified lines skipped before a hunk)
    let mut rows: Vec<(Kind, Option<u32>, Option<u32>, &str, u32)> = Vec::new();
    let (mut old, mut new, mut seen) = (0u32, 0u32, 1u32);
    for (kind, line) in patch.lines.iter().take(MAX) {
        match kind {
            Kind::Hunk => match hunk_start(line) {
                Some((a, c, _)) => {
                    rows.push((Kind::Hunk, None, None, line.as_str(), c.saturating_sub(seen)));
                    (old, new) = (a, c);
                }
                None => rows.push((Kind::Hunk, None, None, line.as_str(), 0)),
            },
            Kind::Add => {
                rows.push((Kind::Add, None, Some(new), line, 0));
                new += 1;
            }
            Kind::Del => {
                rows.push((Kind::Del, Some(old), None, line, 0));
                old += 1;
            }
            Kind::Context => {
                rows.push((Kind::Context, Some(old), Some(new), line, 0));
                old += 1;
                new += 1;
            }
        }
        if *kind != Kind::Hunk {
            seen = new;
        }
    }
    let font = egui::FontId::monospace(12.5);
    let height = ui.fonts_mut(|f| f.row_height(&font)) + 4.0;
    let char_w = ui.painter().layout_no_wrap("M".into(), font.clone(), Color32::WHITE).size().x;
    let digits = old.max(new).max(1).to_string().len() as f32;
    let num_w = digits * char_w + 12.0;
    let text_x = 6.0 + num_w * 2.0 + 8.0;
    let widest = rows.iter().map(|r| r.3.chars().count()).max().unwrap_or(0) as f32;
    let width = (text_x + widest * char_w + 24.0).max(ui.available_width());
    let small = egui::FontId::proportional(12.0);
    egui::ScrollArea::horizontal().id_salt(("diff", &patch.path)).auto_shrink([false, true]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (kind, o, n, text, gap) in &rows {
            if *kind == Kind::Hunk {
                let ctx = hunk_start(text).map(|h| h.2).unwrap_or_else(|| text.to_string());
                if *gap == 0 && ctx.is_empty() {
                    continue;
                }
                let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height + 4.0), egui::Sense::hover());
                ui.painter().rect_filled(rect, 0.0, p.accent.gamma_multiply(0.10));
                let label = if *gap > 0 { trf("{} unmodified lines", &[&gap.to_string()]) } else { String::new() };
                let galley = ui.painter().layout_no_wrap(label, small.clone(), p.weak);
                let w = galley.size().x;
                ui.painter().galley(egui::pos2(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0), galley, p.weak);
                ui.painter().text(rect.left_center() + egui::vec2(10.0 + w + if w > 0.0 { 14.0 } else { 0.0 }, 0.0), egui::Align2::LEFT_CENTER, ctx, font.clone(), p.weak);
                continue;
            }
            let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
            let bar = match kind {
                Kind::Add => Some(p.ok),
                Kind::Del => Some(p.bad),
                _ => None,
            };
            if let Some(c) = bar {
                ui.painter().rect_filled(rect, 0.0, c.gamma_multiply(0.16));
                ui.painter().rect_filled(egui::Rect::from_min_size(rect.min, egui::vec2(3.0, rect.height())), 0.0, c);
            }
            for (i, no) in [o, n].into_iter().enumerate() {
                if let Some(no) = no {
                    let x = rect.left() + 6.0 + num_w * (i as f32 + 1.0) - 6.0;
                    ui.painter().text(egui::pos2(x, rect.center().y), egui::Align2::RIGHT_CENTER, no.to_string(), font.clone(), p.weak.gamma_multiply(0.8));
                }
            }
            let color = if bar.is_some() { p.text } else { p.weak };
            ui.painter().text(egui::pos2(rect.left() + text_x, rect.center().y), egui::Align2::LEFT_CENTER, text, font.clone(), color);
        }
    });
    if patch.lines.len() > MAX {
        ui.label(RichText::new(format!("… {} more lines", patch.lines.len() - MAX)).small().color(p.weak));
    }
}

/// One clickable list row: highlight on hover/selection, text cut with "…", optional busy dot.
/// Window layout limits: the least width the sidebar keeps before it folds away, the least the
/// conversation keeps, the narrowest side pane, and the narrowest window.
const BAR_HEIGHT: f32 = 44.0;
const SIDE_MIN: f32 = 230.0;
const CENTER_MIN: f32 = 440.0;
const PANE_MIN: f32 = 320.0;
const EXPLORER_MIN: f32 = 220.0;
const MIN_WINDOW_W: f32 = 480.0;

/// A sidebar thread row. The bool is true when its hover trash icon was clicked.
/// A section title with the turning chevron after it, folding on a click. Returns the fold state, the row and its response.
fn section_head(ui: &mut egui::Ui, p: &theme::Palette, id: &str, title: &str) -> (egui::collapsing_header::CollapsingState, egui::Rect, egui::Response) {
    let mut fold = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), ui.make_persistent_id(("section", id)), true);
    let (row, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let galley = ui.painter().layout_no_wrap(title.to_string(), egui::FontId::proportional(13.5), p.weak);
    let w = galley.size().x;
    ui.painter().galley(egui::pos2(row.left() + 6.0, row.center().y - galley.size().y / 2.0), galley, p.weak);
    if resp.clicked() {
        fold.toggle(ui);
    }
    let chev = egui::Rect::from_center_size(egui::pos2(row.left() + 6.0 + w + 12.0, row.center().y), egui::vec2(14.0, 14.0));
    icons::chevron_icon(ui, fold.openness(ui.ctx()) , &resp.clone().with_new_rect(chev));
    fold.store(ui.ctx());
    (fold, row, resp)
}

fn list_row(ui: &mut egui::Ui, selected: bool, text: &str, busy: bool, deletable: bool, p: &theme::Palette) -> (egui::Response, bool) {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click());
    if selected || resp.hovered() {
        let fill = if selected { p.bubble } else { p.bubble.gamma_multiply(0.55) };
        ui.painter().rect_filled(rect, 8.0, fill);
    }
    let trash = egui::Rect::from_center_size(egui::pos2(rect.right() - 16.0, rect.center().y), egui::vec2(22.0, 22.0));
    let show_trash = deletable && resp.hovered();
    let over_trash = show_trash && ui.input(|i| i.pointer.hover_pos()).is_some_and(|pos| trash.contains(pos));
    let reserve = if show_trash || busy { 36.0 } else { 20.0 };
    let mut job = egui::text::LayoutJob::single_section(text.to_string(), egui::TextFormat::simple(egui::FontId::proportional(15.0), p.text));
    job.wrap = egui::text::TextWrapping { max_width: rect.width() - reserve, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(egui::pos2(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0), galley, p.text);
    if show_trash {
        if over_trash {
            ui.painter().rect_filled(trash, 6.0, p.line);
        }
        icons::paint(ui.painter(), Icon::Trash, trash, if over_trash { p.bad } else { p.weak });
    } else if busy {
        ui.painter().circle_filled(egui::pos2(rect.right() - 14.0, rect.center().y), 3.5, p.accent);
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let delete = resp.clicked() && over_trash;
    (resp, delete)
}

/// Success, failure or progress for a tool call.
enum VoiceAct {
    Dictate,
    /// Started by pressing the microphone button in hold-to-record mode.
    DictateHold,
    Finish,
    Lang(&'static str),
    Device(String),
    Hold(bool),
    /// The menu opened: look for microphones again.
    Refresh,
}

struct VoiceUi<'a> {
    phase: crate::voice::Phase,
    level: f32,
    lang: &'a str,
    devices: &'a [String],
    device: &'a str,
    hold: bool,
    held: bool,
}

/// Voice input at the right of the box: microphone (dictate), waveform, and a menu with the
/// microphone, the language and hold-to-record; while it runs, one pill shows what is going on.
fn voice_controls(ui: &mut egui::Ui, v: &VoiceUi, p: &theme::Palette) -> Option<VoiceAct> {
    use crate::voice::Phase;
    let (phase, level, lang) = (v.phase, v.level, v.lang);
    let mut act = None;
    if phase != Phase::Idle {
        let label = match phase {
            Phase::Downloading(n) => trf("Downloading the voice model {}%", &[&n.to_string()]),
            Phase::Transcribing => tr("Transcribing…").to_string(),
            _ if v.held => tr("Listening. Let go to finish").to_string(),
            _ => tr("Listening. Click to finish").to_string(),
        };
        let galley = ui.painter().layout_no_wrap(label.clone(), egui::FontId::proportional(13.0), p.weak);
        let (r, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 58.0, 30.0), egui::Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        ui.painter().rect_filled(r, 15.0, if resp.hovered() { p.line } else { p.bubble });
        let c = r.left_center() + egui::vec2(20.0, 0.0);
        if phase == Phase::Recording {
            let t = ui.input(|i| i.time) as f32;
            // bars that keep moving even in silence, and grow with the voice
            let amp = (0.3 + level * 2.0).min(1.0);
            for k in 0..5 {
                let wob = ((t * 6.0 + k as f32 * 1.1).sin() * 0.5 + 0.5) * 0.8 + 0.2;
                let h = 4.0 + 14.0 * amp * wob;
                let x = c.x + (k as f32 - 2.0) * 4.5;
                ui.painter().line_segment([egui::pos2(x, c.y - h / 2.0), egui::pos2(x, c.y + h / 2.0)], egui::Stroke::new(2.4, Color32::from_rgb(217, 70, 60)));
            }
            ui.ctx().request_repaint();
        } else {
            ui.put(egui::Rect::from_center_size(c, egui::vec2(16.0, 16.0)), icons::spinner(p.weak));
        }
        ui.painter().galley(r.left_center() + egui::vec2(40.0, -galley.size().y / 2.0), galley, p.weak);
        let let_go = v.held && phase == Phase::Recording && !ui.input(|i| i.pointer.any_down());
        if resp.clicked() || let_go {
            act = Some(VoiceAct::Finish);
        }
        return act;
    }
    ui.spacing_mut().item_spacing.x = 0.0;
    let mic = icons::button(ui, Icon::Mic, if v.hold { tr("Hold to dictate") } else { tr("Dictate") }, false, p);
    if v.hold {
        if mic.is_pointer_button_down_on() {
            act = Some(VoiceAct::DictateHold);
        }
    } else if mic.clicked() {
        act = Some(VoiceAct::Dictate);
    }
    if icons::button(ui, Icon::Wave, tr("Voice input"), false, p).clicked() {
        act = Some(VoiceAct::Dictate);
    }
    let (r, more) = ui.allocate_exact_size(egui::vec2(18.0, 30.0), egui::Sense::click());
    let more = more.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("Dictation settings"));
    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "\u{2304}", egui::FontId::proportional(15.0), if more.hovered() { p.text } else { p.weak });
    if more.clicked() {
        act = Some(VoiceAct::Refresh);
    }
    egui::Popup::menu(&more).align(egui::RectAlign::TOP_END).gap(8.0).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).frame(egui::Frame::menu(ui.style()).corner_radius(16).inner_margin(Margin::same(8))).show(|ui| {
        ui.set_width(280.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(RichText::new(tr("Microphone")).small().color(p.weak));
        let default_name = crate::voice::default_device().unwrap_or_default();
        let default_label = if default_name.is_empty() { tr("System default").to_string() } else { format!("{} - {}", tr("Default"), default_name) };
        if menu_choice(ui, &default_label, v.device.is_empty(), p) {
            act = Some(VoiceAct::Device(String::new()));
            ui.close();
        }
        for d in v.devices.iter() {
            if menu_choice(ui, d, v.device == d, p) {
                act = Some(VoiceAct::Device(d.clone()));
                ui.close();
            }
        }
        ui.separator();
        let current = match lang {
            "zh" => "中文",
            "en" => "English",
            "ja" => "日本語",
            _ => tr("Auto"),
        };
        // the languages unfold right under the row: a submenu popup would close its parent when
        // clicked, so nothing could be picked
        let open_id = egui::Id::NULL.with("voice-lang-open");
        let open = ui.data(|d| d.get_temp::<bool>(open_id).unwrap_or(false));
        let (row, _) = menu_value_row(ui, tr("Language"), current, p);
        if row.clicked() {
            ui.data_mut(|d| d.insert_temp(open_id, !open));
        }
        if open {
            for (code, name) in [("", tr("Detect language")), ("zh", "中文"), ("en", "English"), ("ja", "日本語")] {
                if menu_choice(ui, name, lang == code, p) {
                    // the menu stays open: the check mark moves to the new choice
                    act = Some(VoiceAct::Lang(code));
                }
            }
        }
        // hold to record: a switch
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.hovered() {
            ui.painter().rect_filled(rect, 8.0, p.bubble);
        }
        ui.painter().text(rect.left_center() + egui::vec2(12.0, 0.0), egui::Align2::LEFT_CENTER, tr("Hold to record"), egui::TextStyle::Body.resolve(ui.style()), p.text);
        let sw = egui::Rect::from_center_size(rect.right_center() - egui::vec2(30.0, 0.0), egui::vec2(40.0, 24.0));
        ui.painter().rect_filled(sw, 12.0, if v.hold { p.accent } else { p.line });
        let knob = if v.hold { sw.right_center() - egui::vec2(12.0, 0.0) } else { sw.left_center() + egui::vec2(12.0, 0.0) };
        ui.painter().circle_filled(knob, 9.0, Color32::WHITE);
        if resp.clicked() {
            act = Some(VoiceAct::Hold(!v.hold));
        }
    });
    ui.spacing_mut().item_spacing.x = 6.0;
    act
}

/// A menu row that opens a submenu, with the current value and an arrow at its end.
fn menu_value_row(ui: &mut egui::Ui, text: &str, value: &str, p: &theme::Palette) -> (egui::Response, bool) {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect_filled(rect, 8.0, p.bubble);
    }
    ui.painter().text(rect.left_center() + egui::vec2(12.0, 0.0), egui::Align2::LEFT_CENTER, text, egui::TextStyle::Body.resolve(ui.style()), p.text);
    icons::paint(ui.painter(), Icon::ChevronRight, egui::Rect::from_center_size(rect.right_center() - egui::vec2(16.0, 0.0), egui::vec2(16.0, 16.0)), p.weak);
    ui.painter().text(rect.right_center() - egui::vec2(32.0, 0.0), egui::Align2::RIGHT_CENTER, value, egui::TextStyle::Body.resolve(ui.style()), p.weak);
    (resp, true)
}

/// The round mark in front of a plan step: a filled disc with a check (done), a turning ring
/// (working), a dashed ring (waiting).
fn plan_mark(ui: &mut egui::Ui, status: &str, p: &theme::Palette) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
    let c = r.center();
    let rad = 8.5;
    let arc = |from: f32, to: f32, stroke: egui::Stroke| {
        let n = 12;
        let pts: Vec<egui::Pos2> = (0..=n).map(|i| {
            let a = from + (to - from) * i as f32 / n as f32;
            c + egui::vec2(a.cos(), a.sin()) * (rad - 1.0)
        }).collect();
        ui.painter().add(egui::Shape::line(pts, stroke));
    };
    match status {
        "completed" => {
            ui.painter().circle_filled(c, rad, p.weak);
            let st = egui::Stroke::new(1.6, Color32::WHITE);
            ui.painter().add(egui::Shape::line(vec![c + egui::vec2(-3.5, 0.2), c + egui::vec2(-1.0, 2.8), c + egui::vec2(3.5, -2.6)], st));
        }
        "in_progress" => {
            let t = ui.input(|i| i.time) as f32;
            arc(0.0, std::f32::consts::TAU, egui::Stroke::new(1.5, p.line));
            let start = t * 4.0;
            arc(start, start + std::f32::consts::PI * 1.3, egui::Stroke::new(1.5, p.weak));
            ui.ctx().request_repaint();
        }
        _ => {
            let n = 10;
            let step = std::f32::consts::TAU / n as f32;
            for i in 0..n {
                let a = i as f32 * step;
                arc(a + step * 0.15, a + step * 0.65, egui::Stroke::new(1.3, p.weak));
            }
        }
    }
}

fn thinking_row(ui: &mut egui::Ui, p: &theme::Palette) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(FOLD_ICON, 20.0), egui::Sense::hover());
        if ui.is_rect_visible(rect) {
            let phase = ui.input(|i| (i.time % 1.2) as f32) * std::f32::consts::TAU / 1.2;
            for i in 0..3 {
                let wave = 0.5 + 0.5 * (phase - i as f32 * 1.15).sin();
                let pos = rect.center() + egui::vec2((i as f32 - 1.0) * 6.0, 1.5 - 3.0 * wave);
                ui.painter().circle_filled(pos, 1.6 + 0.6 * wave, p.weak.lerp_to_gamma(p.accent, wave));
            }
            ui.ctx().request_repaint_after(Duration::from_millis(32));
        }
        ui.label(RichText::new(tr("Thinking")).color(p.weak));
    });
}

fn tool_row(ui: &mut egui::Ui, t: &crate::model::ToolItem, p: &theme::Palette) {
    let label = t.explanation();
    let show_title = label != t.title && !t.title.is_empty();
    if t.text.is_empty() && !show_title {
        // nothing to unfold: the disc sits where an arrow would
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(FOLD_ICON, 18.0), egui::Sense::hover());
            icons::status_disc(ui, rect.center(), &t.status, p, false, resp.hovered());
            ui.add(egui::Label::new(RichText::new(&label).color(p.weak)).wrap());
        });
        return;
    }
    fold(ui, icons::status_header(RichText::new(label).color(p.weak), &t.status, p).id_salt(&t.id), |ui| {
        egui::Frame::new().fill(p.code).corner_radius(8).inner_margin(Margin::same(8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if show_title {
                ui.label(RichText::new(&t.title).monospace().color(p.weak));
            }
            if !t.text.is_empty() {
                ui.label(RichText::new(&t.text).monospace());
            }
        });
    });
}

const CHANGE_FONT_SIZE: f32 = 14.0;
const CHANGE_ROW_HEIGHT: f32 = 26.0;

/// An outlined pill button of a fixed size: hovering only tints it. egui's own button grows and
/// shrinks its frame under the pointer, which made the rows around it jump.
fn pill_button(ui: &mut egui::Ui, text: &str, p: &theme::Palette) -> egui::Response {
    let font = egui::FontId::proportional(CHANGE_FONT_SIZE);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, p.text);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 24.0, CHANGE_ROW_HEIGHT), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = if resp.is_pointer_button_down_on() { p.line } else if resp.hovered() { p.bubble } else { p.card };
    ui.painter().rect(rect, CHANGE_ROW_HEIGHT / 2.0, fill, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, p.text);
    resp
}

/// A text-only button of a fixed size: hovering tints a soft pill behind it and changes nothing
/// about its size, so the row it sits in never moves.
fn quiet_button(ui: &mut egui::Ui, text: &str, ink: Color32, p: &theme::Palette) -> egui::Response {
    let font = egui::FontId::proportional(CHANGE_FONT_SIZE);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, ink);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 16.0, CHANGE_ROW_HEIGHT), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().rect_filled(rect, CHANGE_ROW_HEIGHT / 2.0, if resp.is_pointer_button_down_on() { p.line } else { p.bubble });
    }
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, ink);
    resp
}

/// Width of the arrow / status slot of a folding row: the disc is centred in it, the text starts
/// right after it, so there is about 7pt between the two.
const FOLD_ICON: f32 = 30.0;

/// A folding row of the conversation (tool call, group, thought), its arrow slot `FOLD_ICON` wide
/// so the text of all of them starts at the same place.
fn fold<R>(ui: &mut egui::Ui, header: egui::CollapsingHeader, body: impl FnOnce(&mut egui::Ui) -> R) {
    ui.scope(|ui| {
        // the arrow is centred at half the indent and the text starts at the indent
        ui.spacing_mut().indent = FOLD_ICON;
        header.show(ui, body);
    });
}

/// Group related work while keeping the original commands and output expandable.
fn tool_group(ui: &mut egui::Ui, tools: &[&crate::model::ToolItem], changes: Option<&[crate::model::FileRow]>, p: &theme::Palette) {
    if let [one] = tools {
        return tool_row(ui, one, p);
    }
    let running = tools.iter().any(|t| matches!(t.status.as_str(), "pending" | "in_progress"));
    let failed = tools.iter().filter(|t| t.status == "failed").count();
    let title = crate::model::tool_summary(tools);
    let totals = changes.map(|fs| fs.iter().fold((0, 0), |(a, d), f| (a + f.additions, d + f.deletions)));
    let font = egui::TextStyle::Body.resolve(ui.style());
    let mut job = egui::text::LayoutJob::default();
    job.append(&title, 0.0, egui::TextFormat::simple(font.clone(), p.weak));
    if let Some((a, d)) = totals.filter(|(a, d)| a + d > 0) {
        job.append(&format!("+{a}"), 10.0, egui::TextFormat::simple(font.clone(), p.ok));
        job.append(&format!("\u{2212}{d}"), 6.0, egui::TextFormat::simple(font, p.bad));
    }
    // as in the reference: a finished group is just its grey summary and an arrow; a running or
    // failed one swaps the arrow for the status disc
    let header = if running || failed > 0 { icons::status_header(job, if running { "in_progress" } else { "failed" }, p) } else { icons::header(job) };
    fold(ui, header.id_salt(("group", &tools[0].id)).default_open(false), |ui| {
        for t in tools {
            tool_row(ui, t, p);
        }
    });
}

/// "2m 6s", "45s", "1h 3m".
fn format_elapsed(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m {}s", secs / 60, secs % 60),
        _ => format!("{}h {}m", secs / 3600, secs % 3600 / 60),
    }
}

/// The texture of a stored picture (base64), decoded once and remembered under `key`.
fn pic_texture(ctx: &egui::Context, key: egui::Id, data: &str) -> Option<egui::TextureHandle> {
    if let Some(t) = ctx.data_mut(|d| d.get_temp::<Option<egui::TextureHandle>>(key)) {
        return t;
    }
    use base64::Engine;
    let t = base64::engine::general_purpose::STANDARD.decode(data).ok().and_then(|b| attach::decode_bytes(&b).ok()).map(|img| ctx.load_texture("sent-pic", img, egui::TextureOptions::LINEAR));
    ctx.data_mut(|d| d.insert_temp(key, t.clone()));
    t
}

/// A file the agent produced and named in its reply: `[name](/abs/path)` or `![alt](/abs/path)`
/// pointing at a file that exists on this machine.
#[derive(Debug, Clone, PartialEq)]
pub struct Artifact {
    pub path: std::path::PathBuf,
    pub image: bool,
    /// Not on this computer: the agent's computer has it, and it is fetched when shown.
    pub remote: bool,
}

fn ui_key(salt: impl std::hash::Hash + std::fmt::Debug) -> egui::Id {
    egui::Id::NULL.with(salt)
}

/// The kinds of file the proxy hands out (see `v9_proxy::files`).
fn fetchable_kind(path: &std::path::Path) -> bool {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "csv" | "tsv" | "txt" | "md" | "json" | "html" | "zip" | "mp3" | "wav" | "mp4" | "mov")
}

/// Where the files of the agent's computer stand: asked for, here, or not to be had.
enum Fetch {
    Loading,
    Ready(std::path::PathBuf),
    Failed,
}

static FETCHES: std::sync::Mutex<Vec<((String, String), Fetch)>> = std::sync::Mutex::new(Vec::new());
/// Files to ask for, taken by the window on its next frame.
static FETCH_QUEUE: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// The local copy of a file of the agent's computer, asking for it the first time:
/// `None` when it could not be had, `Some(None)` while it is on its way.
fn fetched(thread: &str, path: &std::path::Path) -> Option<Option<std::path::PathBuf>> {
    let key = (thread.to_string(), path.to_string_lossy().into_owned());
    let mut all = FETCHES.lock().unwrap();
    match all.iter().find(|(k, _)| *k == key) {
        Some((_, Fetch::Ready(p))) => Some(Some(p.clone())),
        Some((_, Fetch::Loading)) => Some(None),
        Some((_, Fetch::Failed)) => None,
        None => {
            // brought over before (an earlier run, another visit to this thread): nothing to ask for
            if let Some(copy) = crate::runtime::fetched_copy(&key.0, &key.1).filter(|c| c.is_file()) {
                all.push((key, Fetch::Ready(copy.clone())));
                return Some(Some(copy));
            }
            all.push((key.clone(), Fetch::Loading));
            FETCH_QUEUE.lock().unwrap().push(key);
            Some(None)
        }
    }
}

fn artifact_frame(p: &theme::Palette) -> egui::Frame {
    egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.0, p.line))
        .corner_radius(12).inner_margin(Margin::symmetric(10, 8))
}

fn artifact_details(ui: &mut egui::Ui, name: &str, detail: &str, p: &theme::Palette, reserved: f32) -> egui::Rect {
    let (row, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 40.0), egui::Sense::hover());
    let icon = egui::Rect::from_min_size(row.min, egui::vec2(40.0, 40.0));
    ui.painter().rect_filled(icon, 9.0, p.bubble);
    crate::code::paint_file_icon_sized(ui.painter(), name, icon.center(), p, 34.0);
    let x = icon.right() + 10.0;
    let width = (row.right() - reserved - x).max(0.0);
    if width > 0.0 {
        let painter = ui.painter().with_clip_rect(egui::Rect::from_min_size(
            egui::pos2(x, row.top()), egui::vec2(width, row.height()),
        ));
        for (text, size, offset, color) in [(name, 14.0, -9.0, p.text), (detail, 12.0, 10.0, p.weak)] {
            let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), egui::FontId::proportional(size), color);
            job.wrap = egui::text::TextWrapping::truncate_at_width(width);
            let galley = painter.layout_job(job);
            let y = row.center().y + offset - galley.size().y / 2.0;
            painter.galley(egui::pos2(x, y), galley, color);
        }
    }
    row
}

/// A card for a file that is still being brought over, with a bar that runs while it does.
fn fetching_card(ui: &mut egui::Ui, path: &std::path::Path, p: &theme::Palette) {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    artifact_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width().min(440.0));
        artifact_details(ui, &name, tr("Fetching from the agent\u{2026}"), p, 0.0);
        ui.add_space(6.0);
        let (track, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 4.0), egui::Sense::hover());
        ui.painter().rect_filled(track, 2.0, p.line);
        // a piece a third as long runs across and starts over
        let t = (ui.input(|i| i.time) * 0.8).fract() as f32;
        let len = track.width() / 3.0;
        let left = track.left() + (track.width() + len) * t - len;
        let piece = egui::Rect::from_min_max(egui::pos2(left.max(track.left()), track.top()), egui::pos2((left + len).min(track.right()), track.bottom()));
        if piece.width() > 0.0 {
            ui.painter().rect_filled(piece, 2.0, p.link);
        }
    });
    ui.ctx().request_repaint();
}

/// Files to open as soon as they are here (the user clicked their link before the copy arrived).
static OPEN_AFTER: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// What a click on a link does: a web address opens in the browser; a file, or a name the agent gave
/// for one, opens with the system's app, bringing it over from the agent's computer first.
fn open_link(ctx: &egui::Context, url: &str) {
    if url.starts_with("http://") || url.starts_with("https://") {
        ctx.open_url(egui::OpenUrl::new_tab(url.to_string()));
        return;
    }
    let thread: String = ctx.data_mut(|d| d.get_temp(ui_key("cur-thread"))).unwrap_or_default();
    let root: Option<std::path::PathBuf> = ctx.data_mut(|d| d.get_temp(ui_key(("root", thread.clone()))));
    let Some(a) = artifacts(&format!("[link]({url})"), root.as_deref()).into_iter().next() else {
        if url.starts_with("file://") {
            ctx.open_url(egui::OpenUrl::new_tab(url.to_string()));
        }
        return;
    };
    if !a.remote {
        crate::code::open_external(&a.path, false);
        return;
    }
    let key = (thread, a.path.to_string_lossy().into_owned());
    let mut all = FETCHES.lock().unwrap();
    match all.iter_mut().find(|(k, _)| *k == key) {
        Some((_, Fetch::Ready(local))) => crate::code::open_external(local, false),
        None if crate::runtime::fetched_copy(&key.0, &key.1).is_some_and(|c| c.is_file()) => {
            let copy = crate::runtime::fetched_copy(&key.0, &key.1).unwrap();
            crate::code::open_external(&copy, false);
            all.push((key, Fetch::Ready(copy)));
        }
        slot => {
            // on its way, or failed and tried again
            match slot {
                Some((_, state)) => *state = Fetch::Loading,
                None => all.push((key.clone(), Fetch::Loading)),
            }
            FETCH_QUEUE.lock().unwrap().push(key.clone());
            OPEN_AFTER.lock().unwrap().push(key);
        }
    }
    ctx.request_repaint();
}

fn fetch_done(thread: &str, path: &str, result: &Result<String, String>) {
    let key = (thread.to_string(), path.to_string());
    let state = match result {
        Ok(local) => Fetch::Ready(std::path::PathBuf::from(local)),
        Err(_) => Fetch::Failed,
    };
    let wanted = {
        let mut after = OPEN_AFTER.lock().unwrap();
        let had = after.iter().any(|k| *k == key);
        after.retain(|k| *k != key);
        had
    };
    if let (true, Fetch::Ready(local)) = (wanted, &state) {
        crate::code::open_external(local, false);
    }
    let mut all = FETCHES.lock().unwrap();
    match all.iter_mut().find(|(k, _)| *k == key) {
        Some(slot) => slot.1 = state,
        None => all.push((key, state)),
    }
}

fn is_image_path(path: &std::path::Path) -> bool {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp")
}

/// `%20` and friends in a `file://` address.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = if b[i] == b'%' { s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) } else { None };
        match hex {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The local files linked from agent markdown, in order, each once. Addresses on the web and
/// files that are not there are left out (they stay ordinary links).
pub fn artifacts(text: &str, root: Option<&std::path::Path>) -> Vec<Artifact> {
    let mut out: Vec<Artifact> = Vec::new();
    for block in blocks(text) {
        let cells: Vec<&str> = match &block {
            Block::Para(t) | Block::Quote(t) | Block::Heading(_, t) | Block::Bullet(_, t) | Block::Numbered(_, _, t) => vec![t.as_str()],
            Block::Table(rows, _) => rows.iter().flatten().map(String::as_str).collect(),
            _ => Vec::new(),
        };
        for cell in cells {
            for (style, text, url) in inline_ex(cell) {
                // a link, or a path written as `code` or plainly in the text
                let mut found: Vec<String> = Vec::new();
                match style {
                    Style::Link => found.push(url),
                    Style::Code => found.push(text),
                    Style::Plain => found.extend(text.split(|c: char| c.is_whitespace() || "()（）[]，。：；、,;:\"'“”‘’<>".contains(c)).filter(|w| w.starts_with('/')).map(str::to_string)),
                    _ => {}
                }
                for raw in found {
                    let raw = raw.trim();
                    if raw.starts_with("//") || raw.is_empty() {
                        continue;
                    }
                    // `sandbox:/mnt/data/a.png` and `computer://…` name a file of the agent's own sandbox: look for it by name in the project
                    let sandboxed = raw.starts_with("sandbox:") || raw.starts_with("computer:");
                    let bare = raw.strip_prefix("sandbox:").or_else(|| raw.strip_prefix("computer:")).unwrap_or(raw).trim_start_matches("//");
                    let (path, explicit) = if let Some(p) = raw.strip_prefix("file://") {
                        (std::path::PathBuf::from(percent_decode(p)), true)
                    } else if bare.starts_with('/') || bare.as_bytes().get(1) == Some(&b':') {
                        (std::path::PathBuf::from(if sandboxed { format!("/{}", bare.trim_start_matches('/')) } else { bare.to_string() }), false)
                    } else if root.is_some() && !bare.contains("://") && !bare.starts_with('#') && !bare.contains(':') && fetchable_kind(std::path::Path::new(bare)) && style != Style::Plain {
                        // written relative to the project folder
                        (root.unwrap().join(bare), true)
                    } else {
                        continue;
                    };
                    let path = if sandboxed && !path.is_file() { root.zip(path.file_name()).map(|(r, n)| r.join(n)).filter(|p| p.is_file()).unwrap_or(path) } else { path };
                    if out.iter().any(|a| a.path == path) {
                        continue;
                    }
                    if path.is_file() {
                        out.push(Artifact { image: is_image_path(&path), path, remote: false });
                    } else if !path.exists() && !explicit && fetchable_kind(&path) {
                        out.push(Artifact { image: is_image_path(&path), path, remote: true });
                    }
                }
            }
        }
    }
    out
}

/// `artifacts`, looked up on disk once per text instead of on every frame.
fn artifacts_of(ctx: &egui::Context, text: &str, root: Option<&std::path::Path>) -> std::sync::Arc<Vec<Artifact>> {
    use std::hash::{Hash, Hasher};
    if !text.contains('/') {
        return std::sync::Arc::new(Vec::new());
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    root.hash(&mut h);
    let key = ui_key(("artifacts", h.finish()));
    if let Some(found) = ctx.data_mut(|d| d.get_temp::<std::sync::Arc<Vec<Artifact>>>(key)) {
        return found;
    }
    let found = std::sync::Arc::new(artifacts(text, root));
    ctx.data_mut(|d| d.insert_temp(key, found.clone()));
    found
}

fn artifact_texture(ctx: &egui::Context, path: &std::path::Path) -> Option<egui::TextureHandle> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    let key = ui_key(("artifact-pic", h.finish()));
    if let Some(t) = ctx.data_mut(|d| d.get_temp::<Option<egui::TextureHandle>>(key)) {
        return t;
    }
    let t = attach::decode_file(path).ok().map(|img| ctx.load_texture("artifact-pic", img, egui::TextureOptions::LINEAR));
    ctx.data_mut(|d| d.insert_temp(key, t.clone()));
    t
}

fn file_size_text(bytes: u64) -> String {
    if bytes >= 1 << 20 {
        format!("{:.1} MB", bytes as f64 / (1u64 << 20) as f64)
    } else if bytes >= 1 << 10 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// A file the agent made: a picture shows large (click to enlarge), and every file gets a card with
/// its name and kind and an Open button; the arrow beside it offers showing it in the file manager.
fn artifact_ui(ui: &mut egui::Ui, thread: &str, a: &Artifact, p: &theme::Palette, col: f32) {
    // a file of the agent's computer shows once its copy is here
    let local;
    let a = if a.remote {
        let Some(found) = fetched(thread, &a.path) else { return };
        let Some(path) = found else {
            ui.add_space(10.0);
            fetching_card(ui, &a.path, p);
            return;
        };
        local = Artifact { path, image: a.image, remote: false };
        &local
    } else {
        a
    };
    ui.add_space(10.0);
    let name = a.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if a.image {
        if let Some(tex) = artifact_texture(ui.ctx(), &a.path) {
            let open_id = ui.make_persistent_id(("artifact-open", &a.path));
            let [w, h] = tex.size();
            let scale = ((col * 0.8) / w as f32).min(360.0 / h as f32).min(1.0);
            let resp = ui.add(egui::Image::new(&tex).fit_to_exact_size(egui::vec2(w as f32 * scale, h as f32 * scale)).corner_radius(12).sense(egui::Sense::click()));
            if resp.on_hover_cursor(egui::CursorIcon::ZoomIn).clicked() {
                ui.ctx().data_mut(|d| d.insert_temp(open_id, true));
            }
            if ui.ctx().data_mut(|d| d.get_temp::<bool>(open_id)).unwrap_or(false) && lightbox(ui.ctx(), open_id.with("box"), &tex) {
                ui.ctx().data_mut(|d| d.insert_temp(open_id, false));
            }
            ui.add_space(8.0);
        }
    }
    let ext = a.path.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default();
    let size = std::fs::metadata(&a.path).map(|m| file_size_text(m.len())).unwrap_or_default();
    let kind = if ext.is_empty() { size } else if size.is_empty() { ext } else { format!("{ext} · {size}") };
    artifact_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width().min(440.0));
        let font = egui::FontId::proportional(13.0);
        let galley = ui.painter().layout_no_wrap(tr("Open").to_string(), font, p.text);
        let word_w = galley.size().x + 20.0;
        let button_w = word_w + 28.0;
        let row = artifact_details(ui, &name, &kind, p, button_w + 10.0);
        let rect = egui::Rect::from_center_size(
            egui::pos2(row.right() - button_w / 2.0, row.center().y),
            egui::vec2(button_w, 32.0),
        );
        let word = egui::Rect::from_min_size(rect.min, egui::vec2(word_w, rect.height()));
        let arrow = egui::Rect::from_min_max(egui::pos2(rect.left() + word_w, rect.top()), rect.max);
        let word_resp = ui.interact(word, ui.make_persistent_id(("artifact-word", &a.path)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let arrow_resp = ui.interact(arrow, ui.make_persistent_id(("artifact-arrow", &a.path)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let hot = word_resp.hovered() || arrow_resp.hovered();
        ui.painter().rect(rect, 16.0, if hot { p.bubble } else { p.card }, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
        ui.painter().galley(egui::pos2(word.left() + 12.0, rect.center().y - galley.size().y / 2.0), galley, p.text);
        icons::paint(ui.painter(), icons::Icon::ChevronDown, egui::Rect::from_center_size(arrow.center() + egui::vec2(-2.0, 0.0), egui::vec2(14.0, 14.0)), p.weak);
        if word_resp.clicked() {
            crate::code::open_external(&a.path, false);
        }
        egui::Popup::menu(&arrow_resp).align(egui::RectAlign::BOTTOM_END).show(|ui| {
            if ui.button(tr("Open with default app")).clicked() {
                crate::code::open_external(&a.path, false);
                ui.close();
            }
            let reveal = if cfg!(target_os = "macos") { "Reveal in Finder" } else { "Reveal in file manager" };
            if ui.button(tr(reveal)).clicked() {
                crate::code::open_external(&a.path, true);
                ui.close();
            }
        });
    });
}

/// One picture of a sent message; decoded once and kept as a texture. Click to see it larger.
fn pic_ui(ui: &mut egui::Ui, data: &str, col: f32) {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    data.hash(&mut h);
    let key = ui.make_persistent_id(("sent-pic", h.finish()));
    let tex = pic_texture(ui.ctx(), key, data);
    let Some(tex) = tex else { return };
    let open_id = key.with("open");
    let [w, h] = tex.size();
    let scale = (col * 0.5 / w as f32).min(260.0 / h as f32).min(1.0);
    let resp = ui.add(egui::Image::new(&tex).fit_to_exact_size(egui::vec2(w as f32 * scale, h as f32 * scale)).corner_radius(10).sense(egui::Sense::click()));
    if resp.on_hover_cursor(egui::CursorIcon::ZoomIn).clicked() {
        ui.ctx().data_mut(|d| d.insert_temp(open_id, true));
    }
    if ui.ctx().data_mut(|d| d.get_temp::<bool>(open_id)).unwrap_or(false) && lightbox(ui.ctx(), open_id.with("box"), &tex) {
        ui.ctx().data_mut(|d| d.insert_temp(open_id, false));
    }
}

/// A picture over the whole window on a dark veil. Click anywhere, the cross or Esc closes it;
/// returns true when it should close.
fn lightbox(ctx: &egui::Context, id: egui::Id, tex: &egui::TextureHandle) -> bool {
    let screen = ctx.content_rect();
    let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
    egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
        let (rect, resp) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
        ui.painter().rect_filled(rect, 0.0, Color32::from_black_alpha(225));
        let [w, h] = tex.size();
        let fit = ((rect.width() - 96.0) / w as f32).min((rect.height() - 96.0) / h as f32).clamp(0.05, 3.0);
        let size = egui::vec2(w as f32 * fit, h as f32 * fit);
        let img = egui::Rect::from_center_size(rect.center(), size);
        egui::Image::new(tex).fit_to_exact_size(size).corner_radius(6).paint_at(ui, img);
        let hover = resp.hover_pos();
        if hover.is_some_and(|p| img.contains(p)) {
            ctx.set_cursor_icon(egui::CursorIcon::ZoomOut);
        }
        // the cross at the top right
        let cross = egui::Rect::from_center_size(rect.right_top() + egui::vec2(-32.0, 32.0), egui::vec2(36.0, 36.0));
        let over = hover.is_some_and(|p| cross.contains(p));
        ui.painter().circle_filled(cross.center(), 18.0, Color32::from_white_alpha(if over { 70 } else { 36 }));
        let st = egui::Stroke::new(2.0, Color32::WHITE);
        for d in [egui::vec2(1.0, 1.0), egui::vec2(1.0, -1.0)] {
            ui.painter().line_segment([cross.center() - d * 6.0, cross.center() + d * 6.0], st);
        }
        if over {
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            close = true;
        }
    });
    close
}

fn item_ui(ui: &mut egui::Ui, thread: &str, item: &Item, actions: &mut Vec<Action>, p: &theme::Palette, col: f32, undone: &std::collections::HashSet<String>) {
    match item {
        Item::User(t) => {
            // the pictures are shown above the bubble: the "[Image #n]" marks stay in the text but are not drawn
            let shown = t.lines().filter(|l| !l.starts_with("[Image #")).collect::<Vec<_>>().join("\n");
            let t = &shown;
            if t.trim().is_empty() {
                return;
            }
            // the bubble hugs its text and sits at the right edge; the text is a label, so it can be selected
            ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                ui.scope(|ui| {
                    ui.set_max_width((col * 0.82).max(80.0));
                    egui::Frame::new().fill(p.bubble).corner_radius(16).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                        let text = RichText::new(t).color(p.text).line_height(Some(21.0));
                        ui.add(egui::Label::new(text).halign(egui::Align::Min).selectable(true));
                    });
                });
            });
        }
        Item::Pics(pics) => {
            ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                ui.horizontal_wrapped(|ui| {
                    for data in pics {
                        pic_ui(ui, data, col);
                    }
                });
            });
        }
        Item::Agent(t) => {
            ui.ctx().data_mut(|d| d.insert_temp(ui_key("cur-thread"), thread.to_string()));
            markdown(ui, t);
            let root: Option<std::path::PathBuf> = ui.ctx().data_mut(|d| d.get_temp(ui_key(("root", thread.to_string()))));
            for a in artifacts_of(ui.ctx(), t, root.as_deref()).iter() {
                artifact_ui(ui, thread, a, p, col);
            }
        }
        Item::Thought(_) | Item::Tool(_) | Item::Elapsed(_) => {}
        Item::Permission { req, title, options, answer } => {
            egui::Frame::new().fill(p.warn_fill).stroke(egui::Stroke::new(1.0, p.warn_line)).corner_radius(12).inner_margin(Margin::same(12)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(tr("Permission requested")).small().color(p.weak));
                ui.label(RichText::new(title).bold());
                match answer {
                    Some(a) => {
                        ui.label(RichText::new(trf("Answered: {}", &[tr(a)])).color(p.weak));
                    }
                    None => {
                        ui.add_space(2.0);
                        ui.horizontal_wrapped(|ui| {
                            for o in options {
                                let allow = o.name.to_lowercase().contains("allow");
                                let b = if allow { egui::Button::new(RichText::new(&o.name).color(Color32::WHITE)).fill(p.accent) } else { egui::Button::new(&o.name) };
                                if ui.add(b).clicked() {
                                    actions.push(Action::Answer { thread: thread.into(), req: req.clone(), option: Some(o.id.clone()), label: o.name.clone() });
                                }
                            }
                            if ui.button(tr("Cancel")).clicked() {
                                actions.push(Action::Answer { thread: thread.into(), req: req.clone(), option: None, label: "Cancelled".into() });
                            }
                        });
                    }
                }
            });
        }
        Item::Plan(rows) => {
            egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(14).inner_margin(Margin::symmetric(16, 12)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 10.0;
                for r in rows {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        plan_mark(ui, &r.status, p);
                        let text = RichText::new(&r.content).size(15.0);
                        ui.add(egui::Label::new(match r.status.as_str() {
                            "in_progress" => text.color(p.text),
                            _ => text.color(p.weak),
                        }));
                    });
                }
            });
        }
        Item::Notice(t) => {
            ui.label(RichText::new(tr(t)).small().color(p.bad));
        }
        Item::Changes { checkpoint, files } => {
            let gone = undone.contains(checkpoint);
            let (adds, dels) = files.iter().fold((0, 0), |(a, d), f| (a + f.additions, d + f.deletions));
            let more_id = ui.make_persistent_id(("changes_more", checkpoint));
            let mut expanded = ui.data_mut(|d| d.get_temp::<bool>(more_id)).unwrap_or(false);
            const FIRST: usize = 3;
            // Reserve the full action height before placing the icon and text.
            let header_size = |ui: &egui::Ui| egui::vec2(ui.available_width(), CHANGE_ROW_HEIGHT);
            let centered = egui::Layout::left_to_right(egui::Align::Center);
            if let [f] = files.as_slice() {
                let row = egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(14).inner_margin(Margin::symmetric(14, 4)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.allocate_ui_with_layout(header_size(ui), centered, |ui| {
                        let (icon, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                        icons::paint(ui.painter(), Icon::Diff, icon, p.weak);
                        ui.add_space(2.0);
                        let name = f.path.rsplit('/').next().unwrap_or(&f.path);
                        ui.add(egui::Label::new(RichText::new(name).size(CHANGE_FONT_SIZE).color(if gone { p.weak } else { p.text })).truncate());
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(RichText::new(format!("+{adds}")).size(CHANGE_FONT_SIZE).color(p.ok));
                        ui.label(RichText::new(format!("\u{2212}{dels}")).size(CHANGE_FONT_SIZE).color(p.bad));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if gone {
                                ui.label(RichText::new(tr("Undone")).size(CHANGE_FONT_SIZE).color(p.weak));
                            } else if quiet_button(ui, tr("Undo"), p.weak, p).clicked() {
                                actions.push(Action::AskRestore { thread: thread.into(), id: checkpoint.clone(), label: tr("the start of this turn").into() });
                            }
                        });
                    });
                });
                if ui.interact(row.response.rect, ui.make_persistent_id(("one_file", checkpoint)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    actions.push(Action::ShowFile { checkpoint: checkpoint.clone(), path: f.path.clone() });
                }
                return;
            }
            egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(14).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 0.0;
                // header: icon tile, the count with +/-, and the two actions
                egui::Frame::new().inner_margin(Margin::symmetric(14, 4)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.allocate_ui_with_layout(header_size(ui), centered, |ui| {
                        // one line: the icon as big as the text, then the count and +/-
                        let (icon, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                        icons::paint(ui.painter(), Icon::Diff, icon, p.weak);
                        ui.add_space(2.0);
                        ui.label(RichText::new(trf(if files.len() == 1 { "Edited {} file" } else { "Edited {} files" }, &[&files.len().to_string()])).size(CHANGE_FONT_SIZE));
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(RichText::new(format!("+{adds}")).size(CHANGE_FONT_SIZE).color(p.ok));
                        ui.label(RichText::new(format!("\u{2212}{dels}")).size(CHANGE_FONT_SIZE).color(p.bad));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if pill_button(ui, tr("View changes"), p).clicked() {
                                actions.push(Action::ShowChanges(checkpoint.clone()));
                            }
                            if gone {
                                ui.label(RichText::new(tr("Undone")).size(CHANGE_FONT_SIZE).color(p.weak));
                            } else if quiet_button(ui, &format!("{} \u{21b6}", tr("Undo")), p.text, p).clicked() {
                                actions.push(Action::AskRestore { thread: thread.into(), id: checkpoint.clone(), label: tr("the start of this turn").into() });
                            }
                        });
                    });
                });
                let shown = if expanded { files.len() } else { files.len().min(FIRST) };
                for f in &files[..shown] {
                    let rule = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), 1.0));
                    ui.painter().rect_filled(rule, 0.0, p.line);
                    let row = egui::Frame::new().inner_margin(Margin::symmetric(14, 6)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let (dir, name) = f.path.rsplit_once('/').map(|(d, n)| (format!("{d}/"), n)).unwrap_or((String::new(), &f.path));
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                ui.label(RichText::new(format!("\u{2212}{}", f.deletions)).color(p.bad));
                                ui.label(RichText::new(format!("+{}", f.additions)).color(p.ok));
                                // long paths are cut from the left of the folder part, the file name stays
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    let font = egui::TextStyle::Body.resolve(ui.style());
                                    let mut job = egui::text::LayoutJob::default();
                                    job.append(&dir, 0.0, egui::TextFormat::simple(font.clone(), p.weak));
                                    job.append(name, 0.0, egui::TextFormat::simple(font, if gone { p.weak } else { p.text }));
                                    ui.add(egui::Label::new(job).truncate());
                                });
                            });
                        });
                    });
                    let resp = ui.interact(row.response.rect, ui.make_persistent_id(("changed_file", checkpoint, &f.path)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                    if resp.hovered() {
                        ui.painter().rect_filled(resp.rect, 0.0, p.text.gamma_multiply(0.05));
                    }
                    if resp.clicked() {
                        actions.push(Action::ShowFile { checkpoint: checkpoint.clone(), path: f.path.clone() });
                    }
                }
                if files.len() > FIRST {
                    let rule = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), 1.0));
                    ui.painter().rect_filled(rule, 0.0, p.line);
                    let hidden = files.len() - FIRST;
                    let (row, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), egui::Sense::click());
                    let label = if expanded { tr("Show fewer").to_string() } else { trf("Show {} more files", &[&hidden.to_string()]) };
                    let g = ui.painter().layout_no_wrap(label, egui::TextStyle::Body.resolve(ui.style()), p.text);
                    let w = g.size().x;
                    ui.painter().galley(egui::pos2(row.left() + 14.0, row.center().y - g.size().y / 2.0), g, p.text);
                    icons::chevron_icon(ui, if expanded { 1.0 } else { 0.0 }, &resp.clone().with_new_rect(egui::Rect::from_center_size(egui::pos2(row.left() + 14.0 + w + 14.0, row.center().y), egui::vec2(14.0, 14.0))));
                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        expanded = !expanded;
                    }
                }
            });
            ui.data_mut(|d| d.insert_temp(more_id, expanded));
        }
    }
}

/// The font family of bold text.
pub const BOLD_FONT: &str = "bold";

/// `RichText::bold()`: the real bold face, at the size the text already has (egui's own
/// `strong()` only changes the colour).
pub trait BoldText {
    fn bold(self) -> Self;
}

impl BoldText for RichText {
    fn bold(self) -> Self {
        self.family(FontFamily::Name(BOLD_FONT.into()))
    }
}

pub(crate) fn bold_font(size: f32) -> egui::FontId {
    egui::FontId::new(size, FontFamily::Name(BOLD_FONT.into()))
}

/// egui ships no CJK glyphs; borrow a system font, behind the Latin ones, when there is one.
pub fn install_fonts(ctx: &egui::Context) {
    // (path, collection index, downward shift as a fraction of the font size): some CJK faces
    // sit high next to the Latin font and are nudged onto the same baseline.
    const FACES: &[(&str, u32, f32)] = &[
        ("/System/Library/Fonts/PingFang.ttc", 0, 0.0),
        ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0, 0.25),
        ("/System/Library/Fonts/STHeiti Light.ttc", 0, 0.25),
        ("C:\\Windows\\Fonts\\msyh.ttc", 0, 0.0),
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 2, 0.0),
    ];
    let cjk = FACES.iter().find_map(|(path, index, shift)| {
        let mut d = FontData::from_owned(std::fs::read(path).ok()?);
        d.index = *index;
        d.tweak.y_offset_factor = *shift;
        Some(d)
    });
    // the bold weight of the same faces, for **bold** text: egui has no synthetic bold
    const BOLD_FACES: &[(&str, u32, f32)] = &[
        ("/System/Library/Fonts/Hiragino Sans GB.ttc", 1, 0.25),
        ("/System/Library/Fonts/STHeiti Medium.ttc", 0, 0.25),
        ("C:\\Windows\\Fonts\\msyhbd.ttc", 0, 0.0),
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc", 2, 0.0),
    ];
    let cjk_bold = BOLD_FACES.iter().find_map(|(path, index, shift)| {
        let mut d = FontData::from_owned(std::fs::read(path).ok()?);
        d.index = *index;
        d.tweak.y_offset_factor = *shift;
        Some(d)
    });
    let mut fonts = FontDefinitions::default();
    // the editor's face, as VS Code's default: Menlo on macOS, Consolas on Windows
    let mono = ["/System/Library/Fonts/Menlo.ttc", "C:\\Windows\\Fonts\\consola.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"]
        .iter()
        .find_map(|p| std::fs::read(p).ok());
    if let Some(data) = mono {
        fonts.font_data.insert("editor-mono".into(), Arc::new(FontData::from_owned(data)));
        fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "editor-mono".into());
    }
    // the system's own UI face for Latin text, as Claude's app uses: SF Pro on macOS, Segoe UI on Windows
    let ui_face = ["/System/Library/Fonts/SFNS.ttf", "C:\\Windows\\Fonts\\segoeui.ttf"].iter().find_map(|p| std::fs::read(p).ok());
    if let Some(data) = ui_face {
        fonts.font_data.insert("ui-sans".into(), Arc::new(FontData::from_owned(data)));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "ui-sans".into());
    }
    let mut bold_family: Vec<String> = Vec::new();
    // Latin bold: SF is a variable font (weight axis), Segoe UI has its own bold file
    let ui_bold = std::fs::read("/System/Library/Fonts/SFNS.ttf").ok().map(|d| {
        let mut f = FontData::from_owned(d);
        f.tweak.coords.push(b"wght", 700.0);
        f
    }).or_else(|| std::fs::read("C:\\Windows\\Fonts\\segoeuib.ttf").ok().map(FontData::from_owned));
    if let Some(f) = ui_bold {
        fonts.font_data.insert("ui-sans-bold".into(), Arc::new(f));
        bold_family.push("ui-sans-bold".into());
    }
    if let Some(f) = cjk_bold {
        fonts.font_data.insert("cjk-bold".into(), Arc::new(f));
        bold_family.push("cjk-bold".into());
    }
    if let Some(data) = cjk {
        fonts.font_data.insert("cjk".into(), Arc::new(data));
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push("cjk".into());
        }
    }
    let mut bold = bold_family;
    bold.extend(fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default());
    fonts.families.insert(FontFamily::Name(BOLD_FONT.into()), bold);
    // file-type icons: VS Code's Seti icon font (MIT), addressed by private-use codepoints
    fonts.font_data.insert("seti".into(), Arc::new(FontData::from_static(include_bytes!("../assets/seti/seti.ttf"))));
    fonts.families.insert(FontFamily::Name(crate::code::SETI_FONT.into()), vec!["seti".into()]);
    ctx.set_fonts(fonts);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_waits_longer_each_time() {
        let secs: Vec<u64> = (1..=8).map(|n| backoff(n).as_secs()).collect();
        assert_eq!(secs, vec![1, 2, 4, 8, 16, 30, 30, 30]);
    }

    #[test]
    fn pipe_tables_become_one_block() {
        let md = "intro\n| a | b |\n|---|---|\n| 1 | `x` |\n| 2 | y |\nafter";
        assert_eq!(blocks(md), vec![
            Block::Para("intro".into()),
            Block::Table(vec![vec!["a".into(), "b".into()], vec!["1".into(), "`x`".into()], vec!["2".into(), "y".into()]], true),
            Block::Para("after".into()),
        ]);
    }

    fn reply(n: usize) -> String {
        format!(
            "## Step {n}\n\nI looked at `src/module_{n}.rs` and found the cause: the **state** is rebuilt on every call, so the cache never hits. \
             Here is what I changed and why it is safe, in a few sentences that wrap over several lines of the column.\n\n\
             - first change in `fn load_{n}`\n- second change: keep the map between calls\n- third: add a test\n\n\
             ```rust\nfn load_{n}(x: u32) -> u32 {{\n    let y = x + {n};\n    y * 2\n}}\n```\n\n**Result**: the test passes."
        )
    }

    #[test]
    fn notification_opens_its_own_chat() {
        let (mut app, ctx, id) = chat_app(1, false);
        let other = app.state.new_thread("c", None);
        assert_eq!(app.state.selected.as_ref(), Some(&other));
        app.state.code_mode = true;
        app.code.file_front = true;
        app.pane_max = true;
        app.open_notice(&ctx, id.clone());
        assert_eq!(app.state.selected.as_ref(), Some(&id));
        assert!(!app.state.code_mode && !app.code.file_front && !app.pane_max);
    }

    #[test]
    fn notification_for_missing_chat_preserves_selection() {
        let (mut app, ctx, id) = chat_app(1, false);
        app.state.scm_mode = true;
        app.open_notice(&ctx, "deleted".into());
        assert_eq!(app.state.selected.as_ref(), Some(&id));
        assert!(app.state.scm_mode);
    }

    /// An app with one thread of `turns` question/answer pairs, selected, and the window to draw it in.
    fn chat_app(turns: usize, estimate: bool) -> (App, egui::Context, String) {
        let ctx = egui::Context::default();
        let path = std::env::temp_dir().join(format!("v9-chat-{}-{}.json", std::process::id(), crate::model::new_id()));
        // the language is a setting of the whole process: say English in the saved state, so that
        // opening the app does not switch to the system's language under the tests running beside
        let saved = State { language: "en".into(), ..Default::default() };
        std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        let mut app = App::new(ctx.clone(), path.clone());
        let _ = std::fs::remove_file(&path);
        app.estimate_cold = estimate;
        app.state.connections.push(crate::model::Connection { id: "c".into(), name: "c".into(), address: "h:1".into(), token: "t".into(), agent: String::new() });
        let id = app.state.new_thread("c", None);
        let t = app.state.thread_mut(&id).unwrap();
        for n in 0..turns {
            t.items.push(Item::User(format!("question {n}: can you look at module_{n} and fix the cache?")));
            t.items.push(Item::Agent(reply(n)));
            t.items.push(Item::Elapsed(5));
        }
        (app, ctx, id)
    }

    struct Window {
        time: f64,
    }

    impl Window {
        fn frame(&mut self, app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
            self.time += 0.05;
            let input = egui::RawInput { events, time: Some(self.time), focused: true, screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 800.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                let mut actions = Vec::new();
                app.main_panel(ui, &mut actions);
            });
            out.textures_delta.clear();
            out
        }

        /// Frames until nothing is left to measure (at most `limit`); how many it took.
        fn settle(&mut self, app: &mut App, ctx: &egui::Context, limit: usize) -> usize {
            for n in 1..=limit {
                self.frame(app, ctx, vec![]);
                if app.chat_stats.estimated == 0 && n > 2 {
                    return n;
                }
            }
            limit
        }
    }

    fn at_end(app: &App) -> bool {
        let v = app.chat_view.as_ref().unwrap();
        v.offset + v.view >= v.content - 8.0
    }

    #[test]
    fn opening_a_long_thread_lays_out_only_what_is_near_its_end() {
        let (mut app, ctx, _) = chat_app(600, true);
        let mut w = Window { time: 0.0 };
        w.frame(&mut app, &ctx, vec![]);
        let first = app.chat_stats;
        assert!(first.laid_out < 60, "{first:?} of 1800 items laid out in the first frame");
        assert!(first.estimated > 1000 && first.measured <= MEASURE_PER_FRAME, "{first:?}");
        // a few frames later the rest is measured, a few at a time
        let frames = w.settle(&mut app, &ctx, 400);
        assert!(frames < 400, "still estimating after {frames} frames: {:?}", app.chat_stats);
        assert!(at_end(&app), "the view stays at the end of the conversation");
    }

    #[test]
    fn measured_heights_add_up_to_what_laying_everything_out_gives() {
        let (mut lazy, ctx_a, _) = chat_app(150, true);
        let (mut full, ctx_b, _) = chat_app(150, false);
        let (mut a, mut b) = (Window { time: 0.0 }, Window { time: 0.0 });
        a.settle(&mut lazy, &ctx_a, 200);
        for _ in 0..4 {
            b.frame(&mut full, &ctx_b, vec![]);
        }
        let (x, y) = (lazy.chat_view.as_ref().unwrap().content, full.chat_view.as_ref().unwrap().content);
        println!("content height: measured ahead {x:.0}, laid out in full {y:.0}");
        assert!((x - y).abs() / y < 0.005, "{x} against {y}");
        assert!(at_end(&lazy) && at_end(&full));
    }

    #[test]
    fn scrolling_up_through_a_measured_thread_shows_real_messages() {
        let (mut app, ctx, _) = chat_app(200, true);
        let mut w = Window { time: 0.0 };
        w.settle(&mut app, &ctx, 300);
        let end = app.chat_view.as_ref().unwrap().content;
        let at = egui::pos2(500.0, 400.0);
        w.frame(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
        w.frame(&mut app, &ctx, vec![egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, 5000.0), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: Default::default() }]);
        w.frame(&mut app, &ctx, vec![]);
        let v = app.chat_view.as_ref().unwrap();
        assert!(!at_end(&app), "scrolled away from the end");
        assert!(v.offset < end - 4000.0 - v.view, "offset {} of {end}", v.offset);
        assert_eq!(app.chat_stats.estimated, 0, "nothing is guessed any more");
        assert!((v.content - end).abs() < 1.0, "scrolling does not change the content height");
        assert!(app.chat_stats.laid_out < 80, "{:?}: only what is near the view is laid out", app.chat_stats);
    }

    #[test]
    fn a_streaming_reply_keeps_the_view_at_the_end_and_the_cache_bounded() {
        let (mut app, ctx, id) = chat_app(100, true);
        let mut w = Window { time: 0.0 };
        w.settle(&mut app, &ctx, 200);
        let size = app.heights.len();
        for n in 0..300 {
            if let Some(Item::Agent(s)) = app.state.thread_mut(&id).unwrap().items.iter_mut().rev().find(|i| matches!(i, Item::Agent(_))) {
                s.push_str(&format!("word{n} "));
            }
            w.frame(&mut app, &ctx, vec![]);
        }
        assert!(at_end(&app));
        assert_eq!(app.heights.len(), size, "one entry per message, however long it streams");
    }

    /// `cargo test -p v9-client --release ui::tests::opening_cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn opening_cost() {
        for (label, estimate) in [("laid out in full", false), ("guessed far from the end", true)] {
            let (mut app, ctx, _) = chat_app(600, estimate);
            let mut w = Window { time: 0.0 };
            let mut times = Vec::new();
            for _ in 0..8 {
                let t = std::time::Instant::now();
                w.frame(&mut app, &ctx, vec![]);
                times.push(t.elapsed());
            }
            println!("1800 items, {label}: first frames {:.2?}", &times[..5]);
        }
    }

    /// `cargo test -p v9-client --release ui::tests::conversation_layout_cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn conversation_layout_cost() {
        let ctx = egui::Context::default();
        let p = crate::theme::palette(true);
        let items: Vec<Item> = (0..500).flat_map(|n| [Item::User(format!("question {n}: can you look at module_{n} and fix the cache?")), Item::Agent(reply(n))]).collect();
        let undone = std::collections::HashSet::new();
        let mut t = 0.0;
        let mut frame = |range: std::ops::Range<usize>| {
            t += 0.05;
            let input = egui::RawInput { time: Some(t), screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 800.0))), ..Default::default() };
            let start = std::time::Instant::now();
            let mut actions = Vec::new();
            let _ = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for n in range.clone() {
                            ui.push_id(n, |ui| item_ui(ui, "t", &items[n], &mut actions, &p, 760.0, &undone));
                        }
                    });
                });
            });
            start.elapsed()
        };
        let cold = frame(0..items.len());
        let warm = frame(0..items.len());
        let visible = frame(990..1000);
        println!("{} items: all laid out, first time {cold:.2?}; again {warm:.2?}; the 10 on screen {visible:.2?}", items.len());
    }

    #[test]
    fn only_the_thread_on_screen_and_first_turns_are_asked_for_help() {
        assert!(assist_now(true, false), "the thread on screen");
        assert!(assist_now(true, true));
        assert!(assist_now(false, true), "a first turn needs its title");
        assert!(!assist_now(false, false), "a suggestion nobody sees is not worth a request");
    }

    #[test]
    fn local_files_in_replies_become_artifacts() {
        let dir = std::env::temp_dir().join(format!("v9-art-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pdf = dir.join("a b.pdf");
        std::fs::write(&pdf, b"x").unwrap();
        let png = dir.join("pic.png");
        std::fs::write(&png, b"x").unwrap();
        let text = format!("Done.\n\n[doc](file://{}/a%20b.pdf)\n\n![pic]({})\n\n[web](https://x.com/a.pdf) [gone](/no/such.pdf)\n\nReport: `{}/c.pdf` (about)", dir.display(), png.display(), dir.display());
        std::fs::write(dir.join("c.pdf"), b"x").unwrap();
        assert_eq!(artifacts(&text, None), vec![Artifact { path: pdf, image: false, remote: false }, Artifact { path: png, image: true, remote: false }, Artifact { path: "/no/such.pdf".into(), image: false, remote: true }, Artifact { path: dir.join("c.pdf"), image: false, remote: false }]);
        // the picture mark is not drawn as text
        assert_eq!(inline("![a](/x)").iter().map(|(_, t)| t.as_str()).collect::<String>(), "a");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn relative_and_sandbox_names_are_found_in_the_project() {
        let dir = std::env::temp_dir().join(format!("v9-rel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("chat-bubble.png"), b"x").unwrap();
        let text = "Saved `chat-bubble.png`.\n\n[download](sandbox:/mnt/data/chat-bubble.png) [other](icon.png) [page](#top)";
        let found = artifacts(text, Some(&dir));
        assert_eq!(found, vec![Artifact { path: dir.join("chat-bubble.png"), image: true, remote: false }]);
        // a sandbox link to a file that is not in the project is a file of the agent's computer
        let far = artifacts("[get](sandbox:/home/v9/.codex/generated_images/a/b.png)", Some(&dir));
        assert_eq!(far, vec![Artifact { path: "/home/v9/.codex/generated_images/a/b.png".into(), image: true, remote: true }]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn thinking_is_visible_only_until_execution_or_completion() {
        let (mut app, ctx, id) = chat_app(0, true);
        let t = app.state.thread_mut(&id).unwrap();
        t.busy = true;
        t.items.extend([Item::User("check".into()), Item::Thought("private detail".into())]);
        let mut window = Window { time: 0.0 };
        let mut rendered = |app: &mut App| {
            window.settle(app, &ctx, 5);
            window.frame(app, &ctx, vec![]).shapes.into_iter().filter_map(|s| match s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            }).collect::<Vec<_>>().join("\n")
        };
        let first = rendered(&mut app);
        assert!(first.contains(tr("Thinking")) && !first.contains("private detail"), "{first}");
        let tool = |title: &str| Item::Tool(crate::model::ToolItem {
            context: Default::default(), id: title.into(), title: title.into(), status: "completed".into(), kind: "execute".into(), text: String::new(),
        });
        app.state.thread_mut(&id).unwrap().items.extend([
            tool("git grep main"), Item::Thought("more".into()), tool("cargo test --offline"),
        ]);
        let work = rendered(&mut app);
        assert!(!work.contains(tr("Thinking")));
        assert!(work.contains(tr("Search code")) && work.contains(tr("Run tests")), "{work}");
        let t = app.state.thread_mut(&id).unwrap();
        t.items.push(Item::Thought("done".into()));
        t.busy = false;
        assert!(!rendered(&mut app).contains(tr("Thinking")));
    }

    #[test]
    fn clicking_a_live_choice_bypasses_the_prompt_queue() {
        let (mut app, ctx, id) = chat_app(1, true);
        app.settings_open = false;
        app.state.thread_mut(&id).unwrap().busy = true;
        let (reply, mut answer) = tokio::sync::oneshot::channel();
        app.live_questions.entry(id.clone()).or_default().push_back(LiveQuestion {
            title: "Which?".into(), options: vec!["First option".into(), "Second option".into()], reply,
        });
        let mut window = Window { time: 0.0 };
        window.settle(&mut app, &ctx, 5);
        let out = window.frame(&mut app, &ctx, vec![]);
        let pos = out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "Second option" => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        }).unwrap();
        for pressed in [true, false] {
            window.frame(&mut app, &ctx, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
            }]);
        }
        assert_eq!(answer.try_recv().unwrap(), "Second option");
        assert!(app.state.thread(&id).unwrap().busy);
        assert!(app.queue.is_empty());
    }

    #[test]
    fn dismissing_a_choice_dialog_preserves_the_draft() {
        let (mut app, ctx, id) = chat_app(1, true);
        app.settings_open = false;
        app.draft.text = "unfinished".into();
        app.questions.insert(id.clone(), ("Which?\n- A\n- B".into(), Instant::now()));
        let mut window = Window { time: 0.0 };
        window.settle(&mut app, &ctx, 5);
        assert!(ctx.memory(|m| m.top_modal_layer().is_some()));
        window.frame(&mut app, &ctx, vec![egui::Event::Key {
            key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE,
        }]);
        assert!(!app.questions.contains_key(&id));
        assert!(app.queue.is_empty());
        assert_eq!(app.draft.text, "unfinished");
    }

    #[test]
    fn interactive_questions_require_a_complete_choice_list() {
        let text = "截图中主要想调整哪一处？\n\n- 缩小左右边距\n- 短对话靠下\n- 两者都调整";
        assert_eq!(choice_prompt(text).unwrap().1, ["缩小左右边距", "短对话靠下", "两者都调整"]);
        assert_eq!(choice_prompt("Which one?\n1. A\n2. B").unwrap().1, ["A", "B"]);
        for plain in ["Summary\n- A\n- B", "Which?\n- A", "Which?\n- A\n- B\nMore text", "Why?\nExplanation"] {
            assert!(choice_prompt(plain).is_none());
        }
    }

    #[test]
    fn markdown_blocks() {
        let text = "# Title\nfirst line\nsecond line\n\n- one\n* two\n```rust\nlet x = 1;\n\nlet y = 2;\n```\nafter";
        assert_eq!(
            blocks(text),
            vec![
                Block::Heading(1, "Title".into()),
                Block::Para("first line\nsecond line".into()),
                Block::Bullet(0, "one".into()),
                Block::Bullet(0, "two".into()),
                Block::Code("let x = 1;\n\nlet y = 2;".into()),
                Block::Para("after".into()),
            ]
        );
    }

    #[test]
    fn selectable_link_cursor() {
        let ctx = egui::Context::default();
        let cursor = |text: &str| {
            let input = egui::RawInput { events: vec![egui::Event::PointerMoved(egui::pos2(5.0, 10.0))], ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                ui.style_mut().interaction.selectable_labels = true;
                inline_label(ui, text, &theme::pal(ui));
            });
            out.textures_delta.clear();
            out.platform_output.cursor_icon
        };
        cursor("Release");
        assert_eq!(cursor("[Release](https://github.com)"), egui::CursorIcon::PointingHand);
        assert_eq!(cursor("Release"), egui::CursorIcon::Text);
        assert_eq!(cursor("[Release]()"), egui::CursorIcon::Text);
    }

    #[test]
    fn nested_lists_quotes_rules_links_and_plain_text() {
        let md = "- a\n  - b\n    1. c\n> quoted\n> more\n---\nsee [docs](http://x) and **bold**";
        assert_eq!(
            blocks(md),
            vec![
                Block::Bullet(0, "a".into()),
                Block::Bullet(1, "b".into()),
                Block::Numbered(2, "1".into(), "c".into()),
                Block::Quote("quoted\nmore".into()),
                Block::Rule,
                Block::Para("see [docs](http://x) and **bold**".into()),
            ]
        );
        assert_eq!(inline("[docs](http://x) now"), vec![(Style::Link, "docs".into()), (Style::Plain, " now".into())]);
        // a bracket without a link stays literal
        assert_eq!(inline("a [b] c"), vec![(Style::Plain, "a [b] c".into())]);
        assert_eq!(plain_text("# T\nsee [docs](http://x) and **bold** `code`\n- one\n  - two"), "T\nsee docs and bold code\n• one\n  • two");
    }

    #[test]
    fn numbered_lists_and_inline_runs() {
        assert_eq!(blocks("1. one\n12. twelve\n1.5 not a list"), vec![
            Block::Numbered(0, "1".into(), "one".into()),
            Block::Numbered(0, "12".into(), "twelve".into()),
            Block::Para("1.5 not a list".into()),
        ]);
        let runs = inline("use `<=` or **both** and *soft*");
        assert_eq!(runs, vec![
            (Style::Plain, "use ".into()),
            (Style::Code, "<=".into()),
            (Style::Plain, " or ".into()),
            (Style::Bold, "both".into()),
            (Style::Plain, " and ".into()),
            (Style::Italic, "soft".into()),
        ]);
    }

    #[test]
    fn unpaired_markers_stay_literal() {
        assert_eq!(inline("a * b * c"), vec![(Style::Plain, "a * b * c".into())]);
        assert_eq!(inline("half `open"), vec![(Style::Plain, "half `open".into())]);
        assert_eq!(inline("**bold"), vec![(Style::Plain, "**bold".into())]);
        assert_eq!(inline("2 ** 3 ** 4"), vec![(Style::Plain, "2 ** 3 ** 4".into())]);
        assert_eq!(inline(""), vec![]);
        assert_eq!(inline("héllo `ü`"), vec![(Style::Plain, "héllo ".into()), (Style::Code, "ü".into())]);
    }

    #[test]
    fn elapsed_time() {
        assert_eq!(elapsed(0), "0s");
        assert_eq!(elapsed(47), "47s");
        assert_eq!(elapsed(167), "2m 47s");
        assert_eq!(elapsed(3700), "1h 1m");
    }

    #[test]
    fn lead_in_labels_in_lists() {
        let b = blocks("- 失败原因: `a.rs` 里出现\n- 时间点:上一轮全部通过\n- 范围: `parallel` 测试\n1. 工作线程数: `x` 改为");
        assert_eq!(b[0], Block::Bullet(0, "**失败原因:** `a.rs` 里出现".into()));
        assert_eq!(b[1], Block::Bullet(0, "**时间点:**上一轮全部通过".into()));
        assert_eq!(b[2], Block::Bullet(0, "**范围:** `parallel` 测试".into()));
        assert_eq!(b[3], Block::Numbered(0, "1".into(), "**工作线程数:** `x` 改为".into()));
    }

    #[test]
    fn lead_in_labels_are_bold() {
        assert_eq!(bold_label("原因：图标太矮"), Some("**原因：**图标太矮".into()));
        assert_eq!(bold_label("Fix: use a margin"), Some("**Fix:**use a margin".replace("**use", "** use")));
        assert_eq!(bold_label("改动在 ui.rs 的 `x`"), None);
        assert_eq!(bold_label("时间 10:30 开始"), None);
        assert_eq!(bold_label("see http://a.b"), None);
        assert_eq!(bold_label("已经有 **粗体**：不动"), None);
        assert_eq!(bold_label("没能做的："), None);
    }

    #[test]
    fn a_streaming_fence_renders_as_code() {
        assert_eq!(blocks("text\n```\nopen"), vec![Block::Para("text".into()), Block::Code("open".into())]);
    }

    #[test]
    fn hashes_without_a_space_are_text() {
        assert_eq!(blocks("#hashtag"), vec![Block::Para("#hashtag".into())]);
        assert_eq!(blocks("####### seven"), vec![Block::Para("####### seven".into())]);
    }
}

#[cfg(target_os = "macos")]
mod about_menu {
    use super::{egui, tr};
    use objc2::{define_class, sel, ClassType, MainThreadMarker};
    use objc2_app_kit::NSApplication;
    use objc2_foundation::{NSObject, NSString};
    use std::cell::{Cell, RefCell};

    thread_local! {
        static CONTEXT: RefCell<Option<egui::Context>> = const { RefCell::new(None) };
        static OPEN: Cell<bool> = const { Cell::new(false) };
        static TITLE: Cell<&'static str> = const { Cell::new("") };
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "V9AboutMenu"]
        struct AboutMenu;

        impl AboutMenu {
            #[unsafe(method(showV9About:))]
            fn show_about(_sender: &objc2::runtime::AnyObject) {
                OPEN.set(true);
                CONTEXT.with_borrow(|ctx| {
                    if let Some(ctx) = ctx {
                        ctx.request_repaint();
                    }
                });
            }
        }
    );

    pub fn requested(ctx: &egui::Context) -> bool {
        let title = tr("About Us");
        if TITLE.get() != title {
            if let Some(mtm) = MainThreadMarker::new() {
                if let Some(item) = NSApplication::sharedApplication(mtm).mainMenu()
                    .and_then(|bar| bar.itemAtIndex(0))
                    .and_then(|app| app.submenu())
                    .and_then(|menu| menu.itemAtIndex(0))
                    .filter(|item| matches!(item.action(), Some(s) if s == sel!(orderFrontStandardAboutPanel:) || s == sel!(showV9About:)))
                {
                    CONTEXT.set(Some(ctx.clone()));
                    item.setTitle(&NSString::from_str(title));
                    // The class lives for the process lifetime and implements this action.
                    unsafe {
                        item.setTarget(Some(AboutMenu::class().as_ref()));
                        item.setAction(Some(sel!(showV9About:)));
                    }
                    TITLE.set(title);
                }
            }
        }
        OPEN.replace(false)
    }
}

#[path = "document.rs"]
pub(crate) mod document;
