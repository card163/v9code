//! Turning text into egui layouts: syntax-coloured source, live markdown and the suggestion popup.

use super::*;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Editor text as in VS Code: 14px by default, line height 1.5x on macOS (1.35x elsewhere).
/// The size and the line height are settings; they are read from here by every part of the editor.
pub const DEFAULT_FONT_SIZE: f32 = 14.0;
/// The font family that holds the user's editor font.
pub const EDITOR_FAMILY: &str = "editor";
static FONT_SIZE: AtomicU32 = AtomicU32::new(DEFAULT_FONT_SIZE.to_bits());
/// 0 is "automatic": derived from the font size.
static LINE_HEIGHT: AtomicU32 = AtomicU32::new(0);
/// A font family of the user's own is installed as `editor`; without one the monospace family is used.
static CUSTOM_FAMILY: AtomicBool = AtomicBool::new(false);

/// The line height for a font size and the setting (0 = automatic).
pub fn line_for(size: f32, setting: f32) -> f32 {
    if setting > 0.0 {
        setting
    } else {
        (size * if cfg!(target_os = "macos") { 1.5 } else { 1.35 }).round()
    }
}

/// Takes the font size and line height settings (clamped to what the editor can lay out).
pub fn set_editor_metrics(size: f32, line_height: f32) {
    let size = if size.is_finite() { size.clamp(8.0, 40.0) } else { DEFAULT_FONT_SIZE };
    let line = if line_height.is_finite() && line_height > 0.0 { line_height.clamp(size.round(), 100.0) } else { 0.0 };
    FONT_SIZE.store(size.to_bits(), Ordering::Relaxed);
    LINE_HEIGHT.store(line.to_bits(), Ordering::Relaxed);
}

/// Whether the `editor` font family exists (the user named a font that was found).
pub fn set_custom_family(on: bool) {
    CUSTOM_FAMILY.store(on, Ordering::Relaxed);
}

pub(super) fn editor_font_size() -> f32 {
    f32::from_bits(FONT_SIZE.load(Ordering::Relaxed))
}

pub(super) fn editor_line() -> f32 {
    line_for(editor_font_size(), f32::from_bits(LINE_HEIGHT.load(Ordering::Relaxed)))
}

/// The editor's text font.
pub(super) fn editor_font() -> egui::FontId {
    let family = if CUSTOM_FAMILY.load(Ordering::Relaxed) { egui::FontFamily::Name(EDITOR_FAMILY.into()) } else { egui::FontFamily::Monospace };
    egui::FontId::new(editor_font_size(), family)
}

/// The text as a layout job: plain between the coloured runs, never wrapped.
pub(super) fn layout_job(text: &str, runs: &[(usize, usize, Kind)], font: &egui::FontId, plain: Color32, dark: bool) -> LayoutJob {
    layout_job_folded(text, runs, font, plain, dark, &[])
}

/// [`layout_job`] with the byte ranges `hidden` (sorted, whole lines: those of folded blocks) laid
/// out with no height and no colour. They stay in the text, so offsets, selection and search are
/// the same; their rows are simply not there.
pub(super) fn layout_job_folded(text: &str, runs: &[(usize, usize, Kind)], font: &egui::FontId, plain: Color32, dark: bool, hidden: &[(usize, usize)]) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    let fmt = |color| TextFormat { font_id: font.clone(), color, line_height: Some(editor_line()), ..Default::default() };
    let gone = TextFormat { font_id: font.clone(), color: Color32::TRANSPARENT, line_height: Some(0.0), ..Default::default() };
    let put = |job: &mut LayoutJob, from: usize, to: usize, color: Color32| {
        let mut at = from;
        for &(hs, he) in &hidden[hidden.partition_point(|h| h.1 <= from)..] {
            if hs >= to {
                break;
            }
            if hs > at {
                job.append(&text[at..hs], 0.0, fmt(color));
                at = hs;
            }
            let stop = he.min(to);
            job.append(&text[at..stop], 0.0, gone.clone());
            at = stop;
        }
        if at < to {
            job.append(&text[at..to], 0.0, fmt(color));
        }
    };
    let mut at = 0;
    for &(s, e, kind) in runs {
        if s < at || e > text.len() || !text.is_char_boundary(s) || !text.is_char_boundary(e) {
            continue;
        }
        if s > at {
            put(&mut job, at, s, plain);
        }
        put(&mut job, s, e, if kind == Kind::Html { plain } else { kind_color(kind, dark) });
        at = e;
    }
    if at < text.len() {
        put(&mut job, at, text.len(), plain);
    }
    job
}

/// How source text is painted: its font, the colour of what no run colours, and whether the theme is dark.
#[derive(Clone, Copy)]
pub(super) struct SourceStyle<'a> {
    pub(super) font: &'a egui::FontId,
    pub(super) plain: Color32,
    pub(super) dark: bool,
    /// The folded blocks: their lines are laid out with no height.
    pub(super) folds: &'a Folds,
}

// TextEdit keeps the entire source for undo, clipboard and IME. Outside the
// viewport, share unpainted rows by character count so global cursor offsets
// remain valid. Always shape the caret neighbourhood for vertical navigation.
pub(super) fn source_viewport(
    ui: &egui::Ui, text: &str, runs: &[(usize, usize, Kind)], visible: std::ops::Range<usize>,
    caret: usize, viewport: egui::Rect, style: SourceStyle,
) -> std::sync::Arc<egui::Galley> {
    use std::sync::Arc;
    let SourceStyle { font, plain, dark, folds } = style;
    let scale = ui.ctx().pixels_per_point();
    let format = TextFormat { font_id: font.clone(), color: plain, line_height: Some(editor_line()), ..Default::default() };
    let job = LayoutJob::simple_format(text.to_owned(), format.clone());
    let gone = TextFormat { line_height: Some(0.0), ..format.clone() };
    ui.fonts_mut(|fonts| {
        let mut blanks = HashMap::new();
        let mut folded = HashMap::new();
        let mut rows = Vec::new();
        let mut byte = 0;
        let mut character = 0;
        let mut after_caret = false;
        for (i, line) in text.split('\n').enumerate() {
            let count = line.chars().count();
            let at_caret = (character..=character + count).contains(&caret);
            let end = byte + line.len();
            let row = if folds.hidden(i) {
                // a folded line keeps its characters but takes no height
                Arc::clone(folded.entry(count).or_insert_with(|| fonts.layout_job(LayoutJob::simple_format(" ".repeat(count), gone.clone()))))
            } else if visible.contains(&i) || at_caret || after_caret {
                // Minified ASCII has fixed advances. Shape only the horizontal
                // window, retaining all hit-test positions for Home/End/selection.
                let wide = count > 16_384 && line.is_ascii() && !line.contains('\t');
                let width = fonts.glyph_width(font, '0');
                let skip = if wide { ((viewport.left() / width) as usize).saturating_sub(64).min(count - 1) } else { 0 };
                let lo = byte + skip;
                let hi = if wide { end.min(lo + (viewport.width() / width).ceil() as usize + 128) } else { end };
                let start = runs.partition_point(|r| r.1 <= lo);
                let local: Vec<_> = runs[start..].iter().take_while(|r| r.0 < hi)
                    .map(|&(a, b, kind)| (a.max(lo) - lo, b.min(hi) - lo, kind)).collect();
                let mut layout = layout_job(&text[lo..hi], &local, font, plain, dark);
                if line.is_empty() {
                    layout = LayoutJob::simple_format(String::new(), format.clone());
                }
                let mut shaped = fonts.layout_job(layout);
                if wide {
                    let galley = Arc::make_mut(&mut shaped);
                    let row = Arc::make_mut(&mut galley.rows[0].row);
                    let delta = egui::vec2(skip as f32 * width, 0.);
                    row.visuals.mesh.translate(delta);
                    row.visuals.mesh_bounds = row.visuals.mesh_bounds.translate(delta);
                    let window = std::mem::take(&mut row.glyphs);
                    let last = row.visuals.glyph_vertex_range.end as u32;
                    row.glyphs = line.bytes().enumerate().map(|(col, ch)| {
                        let mut glyph = window[0];
                        glyph.chr = ch as char;
                        glyph.pos.x = col as f32 * width;
                        glyph.first_vertex = if col < skip { 0 } else {
                            window.get(col - skip).map_or(last, |g| g.first_vertex)
                        };
                        glyph
                    }).collect();
                    row.size.x = count as f32 * width;
                }
                shaped
            } else {
                Arc::clone(blanks.entry(count).or_insert_with(|| {
                    fonts.layout_job(LayoutJob::simple_format(" ".repeat(count), format.clone()))
                }))
            };
            rows.push(row);
            after_caret = at_caret;
            byte = end + 1;
            character += count + 1;
        }
        Arc::new(egui::Galley::concat(Arc::new(job), &rows, scale))
    })
}

// Keep every source character in the galley so selection, undo and search use the
// same offsets as TextEdit. Reveal syntax on the caret line for direct editing.
pub(super) fn markdown_job(text: &str, caret: Option<usize>, p: &Palette) -> LayoutJob {
    use crate::ui::{bold_font, inline_ex, Style};
    let mut job = LayoutJob::default();
    let body = TextFormat {
        font_id: egui::FontId::proportional(15.0),
        line_height: Some(editor_line()),
        color: p.text,
        ..Default::default()
    };
    let hidden = TextFormat {
        font_id: egui::FontId::monospace(0.1),
        color: Color32::TRANSPARENT,
        ..body.clone()
    };
    let code = TextFormat {
        font_id: editor_font(),
        background: p.weak.gamma_multiply(0.13),
        ..body.clone()
    };
    let mut start = 0;
    let mut fence = None;
    for row in text.split_inclusive('\n') {
        let line = row.strip_suffix('\n').unwrap_or(row);
        let end = start + row.chars().count();
        let active = caret.is_some_and(|at| at >= start && (at < end || (at == end && !row.ends_with('\n'))));
        start = end;
        let marker = if active { TextFormat { color: p.weak, ..body.clone() } } else { hidden.clone() };
        let trimmed = line.trim_start();
        let delimiter = trimmed.starts_with("```") || trimmed.starts_with("~~~");
        if fence.is_some() || delimiter {
            let mut fmt = &code;
            if fence.is_none() {
                let ch = trimmed.as_bytes()[0];
                fence = Some((ch, trimmed.bytes().take_while(|&b| b == ch).count()));
                fmt = &marker;
            } else if let Some((ch, len)) = fence {
                if trimmed.trim_end().len() >= len && trimmed.trim_end().bytes().all(|b| b == ch) {
                    fence = None;
                    fmt = &marker;
                }
            }
            job.append(line, 0.0, fmt.clone());
        } else {
            let mut base = body.clone();
            let level = trimmed.bytes().take_while(|&b| b == b'#').count();
            let mut prefix = 0;
            if (1..=6).contains(&level) && trimmed[level..].starts_with(' ') {
                base.font_id = bold_font((20.0 - level as f32).max(15.0));
                base.color = p.accent;
                prefix = level + 1;
            } else if trimmed.starts_with("> ") {
                base.italics = true;
                base.color = p.weak;
                prefix = 2;
            } else if ["- ", "* ", "+ "].iter().any(|m| trimmed.starts_with(m)) {
                prefix = 2;
            }
            let offset = line.len() - trimmed.len();
            if offset > 0 {
                job.append(&line[..offset], 0.0, body.clone());
            }
            if prefix > 0 {
                let fmt = if level > 0 { marker.clone() } else { TextFormat { color: p.accent, ..body.clone() } };
                job.append(&trimmed[..prefix], 0.0, fmt);
            }
            let mut rest = &trimmed[prefix..];
            // Bound work on minified files and pathological unmatched delimiters.
            if rest.len() <= 8192 {
                for (style, run, url) in inline_ex(rest) {
                    let (left, right) = match style {
                        Style::Plain => (0, 0),
                        Style::Bold => (2, 2),
                        Style::Italic | Style::Code => (1, 1),
                        Style::Link => (if rest.starts_with("![") { 2 } else { 1 }, url.len() + 3),
                    };
                    let mut fmt = base.clone();
                    match style {
                        Style::Plain => {}
                        Style::Bold => fmt.font_id = bold_font(base.font_id.size),
                        Style::Italic => fmt.italics = true,
                        Style::Code => fmt = code.clone(),
                        Style::Link => {
                            fmt.color = p.link;
                            fmt.underline = egui::Stroke::new(1.0, p.link);
                        }
                    }
                    let finish = left + run.len();
                    if left > 0 { job.append(&rest[..left], 0.0, marker.clone()); }
                    job.append(&run, 0.0, fmt);
                    if right > 0 { job.append(&rest[finish..finish + right], 0.0, marker.clone()); }
                    rest = &rest[finish + right..];
                }
            }
            if !rest.is_empty() { job.append(rest, 0.0, base); }
        }
        if row.ends_with('\n') { job.append("\n", 0.0, body.clone()); }
    }
    job
}

/// The boxes covering characters `lo..hi` of the text, one per line (the text is never wrapped).
/// The suggestion list under (or, near the bottom of the window, above) the caret.
pub(super) fn paint_suggest(ctx: &egui::Context, s: &mut crate::complete::Suggest, caret: egui::Rect, p: &Palette) {
    const ROW: f32 = 22.0;
    const SHOWN: usize = 8;
    let shown = s.items.len().min(SHOWN);
    let first = (s.sel + 1).saturating_sub(SHOWN).min(s.items.len().saturating_sub(shown));
    let height = shown as f32 * ROW + 12.0;
    let below = caret.bottom() + 2.0;
    let y = if below + height > ctx.content_rect().bottom() && caret.top() - height > 0.0 { caret.top() - height - 2.0 } else { below };
    let mut rows = Vec::new();
    egui::Area::new(egui::Id::NULL.with("code_suggest")).order(egui::Order::Foreground).fixed_pos(egui::pos2(caret.left(), y)).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).inner_margin(Margin::same(4)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.set_width(300.0);
            let font = egui::FontId::monospace(13.0);
            for (idx, item) in s.items.iter().enumerate().skip(first).take(shown) {
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), egui::Sense::click());
                if idx == s.sel {
                    ui.painter().rect_filled(rect, 4.0, p.accent.gamma_multiply(0.28));
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, 4.0, p.bubble);
                }
                let mut job = egui::text::LayoutJob::default();
                for (i, ch) in item.label.chars().enumerate() {
                    let marked = item.marks.contains(&i);
                    job.append(&ch.to_string(), 0.0, egui::TextFormat { font_id: font.clone(), color: if marked { p.accent } else { p.text }, ..Default::default() });
                }
                let galley = ui.fonts_mut(|f| f.layout_job(job));
                ui.painter().galley(egui::pos2(rect.left() + 6.0, rect.center().y - galley.size().y / 2.0), galley, p.text);
                let tag = match item.kind {
                    crate::complete::Kind::Keyword => tr("keyword"),
                    crate::complete::Kind::Word => tr("word"),
                };
                ui.painter().text(egui::pos2(rect.right() - 6.0, rect.center().y), egui::Align2::RIGHT_CENTER, tag, egui::FontId::proportional(11.0), p.weak);
                rows.push((idx, rect));
            }
        });
    });
    s.rows = rows;
}

pub(super) fn range_rects(galley: &egui::Galley, starts: &[usize], lo: usize, hi: usize, total: usize) -> Vec<egui::Rect> {
    if lo >= hi || starts.is_empty() {
        return Vec::new();
    }
    let line_of = |i: usize| starts.partition_point(|s| *s <= i).saturating_sub(1);
    let (l0, l1) = (line_of(lo), line_of(hi));
    let mut out = Vec::new();
    for l in l0..=l1.min(starts.len() - 1) {
        let a = if l == l0 { lo } else { starts[l] };
        let line_end = if l + 1 < starts.len() { starts[l + 1] - 1 } else { total };
        let b = if l == l1 { hi } else { line_end };
        let r0 = galley.pos_from_cursor(CCursor::new(a));
        let r1 = galley.pos_from_cursor(CCursor::new(b));
        let extra = if l < l1 { 6.0 } else { 0.0 };
        out.push(egui::Rect::from_min_max(egui::pos2(r0.min.x, r0.min.y), egui::pos2((r1.min.x + extra).max(r0.min.x + 1.0), r0.max.y)));
    }
    out
}
