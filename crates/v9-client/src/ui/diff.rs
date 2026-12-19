//! A file's patch as the review views show it.

use super::*;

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
    type Row<'a> = (Kind, Option<u32>, Option<u32>, &'a str, u32);
    let mut rows: Vec<Row> = Vec::new();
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
