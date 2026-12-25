//! Markdown-lite parsing (`blocks`, `inline`) and its egui rendering.

use super::*;

// ---------------------------------------------------------------- markdown-lite

#[derive(Debug, PartialEq)]
pub enum Block {
    Heading(u8, String),
    Code(String, String), // language, source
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

/// Splits agent text into the few block kinds the client renders. Inline markup is left
/// as written.
pub fn blocks(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut code: Option<(&str, Vec<&str>)> = None;
    let mut para: Vec<&str> = Vec::new();
    let flush = |para: &mut Vec<&str>, out: &mut Vec<Block>| {
        if !para.is_empty() {
            out.push(Block::Para(para.join("\n")));
            para.clear();
        }
    };
    for line in text.lines() {
        if let Some((lang, buf)) = code.as_mut() {
            if line.trim_start().starts_with("```") {
                out.push(Block::Code(lang.to_string(), buf.join("\n")));
                code = None;
            } else {
                buf.push(line);
            }
            continue;
        }
        let t = line.trim_start();
        let level = ((line.len() - t.len()) / 2).min(4);
        if let Some(info) = t.strip_prefix("```") {
            flush(&mut para, &mut out);
            code = Some((info.split_whitespace().next().unwrap_or(""), Vec::new()));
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
    if let Some((lang, buf)) = code {
        out.push(Block::Code(lang.to_string(), buf.join("\n")));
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
pub(super) fn bold_label(text: &str) -> Option<String> {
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
pub(super) fn numbered(line: &str) -> Option<(&str, &str)> {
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

pub(super) fn inline_label(ui: &mut egui::Ui, text: &str, p: &theme::Palette) {
    inline_label_ex(ui, text, p, false)
}

/// `inline_label`; with `all_bold` the plain runs are bold too (a heading).
pub(super) fn inline_label_ex(ui: &mut egui::Ui, text: &str, p: &theme::Palette, all_bold: bool) {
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
    // 指针下链接的地址，右键时用来判断是不是本机文件
    let mut hovered_url: Option<String> = None;
    // 别的控件叠在文字上方时 egui 不再认为文字被悬停，所以按「指针在文字范围内」判断
    if !link_spans.is_empty() && (resp.hovered() || resp.contains_pointer()) {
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
                            hovered_url = Some(url.clone());
                            if ui.input(|i| i.pointer.primary_clicked()) && !document::follow(ui, url) {
                                open_link(ui.ctx(), url);
                            }
                        }
                    }
                    break;
                }
                start += row.glyphs.len() + usize::from(row.ends_with_newline);
            }
        }
    }
    // 正文里指向本机文件的链接：右键弹出文件菜单
    let local_file = hovered_url.as_deref().and_then(|u| artifact::file_link(u, artifact::current_root(ui.ctx()).as_deref())).map(|(path, _)| path);
    if !link_spans.is_empty() {
        file_menu::attach_link(&resp, local_file.as_deref());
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
        // egui 把右键按下也当成选择文字的开始：右键点在文件链接上时（那一下归文件菜单）不走它，直接画文字
        let right_on_file = local_file.is_some() && ui.input(|i| {
            let secondary = egui::PointerButton::Secondary;
            i.pointer.button_pressed(secondary) || i.pointer.button_down(secondary) || i.pointer.button_released(secondary)
        });
        if ui.style().interaction.selectable_labels && !right_on_file {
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

pub(super) fn heading(line: &str) -> Option<Block> {
    let level = line.bytes().take_while(|b| *b == b'#').count();
    let rest = line[level..].strip_prefix(' ')?;
    (1..=6).contains(&level).then(|| Block::Heading(level as u8, rest.trim().to_string()))
}

/// Agent text as laid out blocks: 8px between blocks, 3px between list items, lists with a
/// hanging indent so wrapped lines stay under their text.
pub(super) fn cached_blocks(text: &str) -> std::rc::Rc<Vec<Block>> {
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

pub(super) fn markdown(ui: &mut egui::Ui, text: &str) {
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
            Block::Code(lang, c) => code_block(ui, lang, c, &p),
            Block::Bullet(level, t) => list_item(ui, *level, if *level == 0 { "•" } else { "–" }, t, &p),
            Block::Numbered(level, n, t) => list_item(ui, *level, &format!("{n}."), t, &p),
            Block::Quote(t) => {
                let top = ui.cursor().top();
                let r = ui.horizontal_top(|ui| {
                    ui.add_space(14.0);
                    ui.vertical(|ui| inline_label(ui, t, &p));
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
            Block::Para(t) => inline_label(ui, t, &p),
        }
    }
    ui.spacing_mut().item_spacing.y = saved_gap;
}

/// A pipe table, as Claude Code draws it: no frame, columns spread over the width in proportion
/// to their text, a bold header and a thin rule under every row.
pub(super) fn table(ui: &mut egui::Ui, rows: &[Vec<String>], header: bool, p: &theme::Palette) {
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
pub(super) fn list_item(ui: &mut egui::Ui, level: usize, marker: &str, text: &str, p: &theme::Palette) {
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
            Block::Code(_, c) => c,
            Block::Bullet(l, t) => format!("{}• {}", "  ".repeat(l), runs(&t)),
            Block::Numbered(l, n, t) => format!("{}{n}. {}", "  ".repeat(l), runs(&t)),
            Block::Rule => "---".to_string(),
            Block::Table(rows, _) => rows.iter().map(|r| r.iter().map(|c| runs(c)).collect::<Vec<_>>().join("\t")).collect::<Vec<_>>().join("\n"),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A code block with a Copy button that says tr("Copied") for a moment.
pub(super) fn code_block(ui: &mut egui::Ui, lang: &str, code: &str, p: &theme::Palette) {
    let frame = egui::Frame::new().fill(p.code).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(10).inner_margin(Margin { left: 12, right: 40, top: 10, bottom: 10 });
    let shown = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        use egui_extras::syntax_highlighting::{CodeTheme, highlight};
        if !lang.is_empty() {
            ui.label(RichText::new(lang).small().strong());
            ui.add_space(6.0);
        }
        let theme = CodeTheme::from_style(ui.style());
        let job = highlight(ui.ctx(), ui.style(), &theme, code, lang);
        ui.add(egui::Label::new(job).selectable(true).wrap());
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
