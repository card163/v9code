//! Lazy layout of the message list: which messages are laid out for real and which are estimated.

use super::*;

/// The conversation view as the last frame left it.
pub(super) struct ChatView {
    pub(super) thread: String,
    pub(super) offset: f32,
    pub(super) content: f32,
    pub(super) view: f32,
}

/// What the last frame of the conversation did, for the tests.
#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub(super) struct ChatStats {
    /// Items laid out for real.
    pub(super) laid_out: usize,
    /// Messages left as a guessed gap.
    pub(super) estimated: usize,
    /// Messages measured in the hidden scratch area.
    pub(super) measured: usize,
}

/// How far beyond the visible part (in points) messages are still laid out for real.
pub(super) const BAND: f32 = 400.0;
/// How many guessed messages are measured per frame while the conversation is at its end.
pub(super) const MEASURE_PER_FRAME: usize = 12;

pub(super) fn height_key(thread: &str, n: usize) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (thread, n).hash(&mut h);
    h.finish()
}

/// A guess at the height of a message that was never laid out, from its text: good enough to keep
/// the scroll bar sensible until the real height is measured.
pub(super) fn estimate_height(item: &Item, col: f32) -> f32 {
    let lines = |s: &str, per_line: f32| -> f32 { s.lines().map(|l| (l.chars().count() as f32 / per_line).ceil().max(1.0)).sum::<f32>().max(1.0) };
    match item {
        // a file line is a card (62 high) rather than a line of text
        Item::User(s) => lines(&crate::runtime::attachments::strip(s), ((col * 0.82 - 28.0) / 8.0).max(12.0)) * 23.0 + crate::runtime::attachments::files(s).len() as f32 * 68.0 + crate::runtime::attachments::snippets(s).len() as f32 * 32.0 + 20.0 + 30.0,
        Item::Agent(s) => lines(s, (col / 8.0).max(12.0)) * 23.0 + 30.0,
        _ => 30.0,
    }
}

/// The height a message takes in the column, laid out in a hidden scratch area with the same
/// widgets and spacing as the real thing (nothing is drawn, and the view does not grow).
pub(super) fn measure_item(ui: &mut egui::Ui, thread: &str, items: &[Item], n: usize, p: &theme::Palette, col: f32, undone: &std::collections::HashSet<String>) -> f32 {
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
pub(super) fn assist_now(on_screen: bool, first_turn: bool) -> bool {
    on_screen || first_turn
}

// ---------------------------------------------------------------- app
