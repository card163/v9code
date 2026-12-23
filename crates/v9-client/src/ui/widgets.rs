//! Small controls the views share: tabs, the launcher, buttons, the modal scrim, the mode switch, form fields and list rows.

use super::*;

pub(super) enum TabClick {
    None,
    Select,
    Close,
}

/// One tab of the side pane: icon, name and a close cross that shows on hover or when in front.
pub(super) fn tab(ui: &mut egui::Ui, icon: Icon, label: &str, active: bool, p: &theme::Palette) -> TabClick {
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
pub(super) fn launcher(ui: &mut egui::Ui, actions: &mut Vec<Action>, p: &theme::Palette, new_shell: Option<&str>) {
    for (pane, icon, label, keys) in [
        (Pane::Changes, Icon::Diff, "Changes", "Cmd+Shift+D"),
        (Pane::Browser, Icon::Globe, "Browser", "Cmd+Shift+B"),
        (Pane::Terminal, Icon::Terminal, "Terminal", "Cmd+J"),
        (Pane::Source, Icon::Branch, "Source control", ""),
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

/// Text actions in dialogs and inline chat cards. Keep style changes local to this widget.
pub(crate) fn dialog_button(ui: &mut egui::Ui, label: &str, enabled: bool) -> egui::Response {
    let p = theme::pal(ui);
    let dark = ui.visuals().dark_mode;
    let fg = if dark { Color32::WHITE } else { Color32::BLACK };
    let original = ui.style().clone();
    ui.spacing_mut().button_padding = egui::vec2(10.0, 4.0);
    // the button keeps its size under the pointer: no growing or shrinking, so nothing jitters
    {
        let w = &mut ui.visuals_mut().widgets;
        // the same outline in every state: egui trades a changing outline width against the padding, which
        // made the button a little smaller under the pointer
        for state in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.noninteractive] {
            state.expansion = 0.0;
            state.bg_stroke = egui::Stroke::new(1.0, p.line);
        }
    }
    // the height is set, not the line height: the text sits in the middle of the button
    let text = RichText::new(label).size(13.0).color(fg);
    let button = egui::Button::new(text).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(8).min_size(egui::vec2(0.0, 28.0));
    let button = if dark {
        button.fill(p.card)
    } else {
        let widgets = &mut ui.visuals_mut().widgets;
        widgets.inactive.weak_bg_fill = p.card;
        widgets.hovered.weak_bg_fill = p.bubble;
        widgets.active.weak_bg_fill = p.bubble;
        button
    };
    let response = ui.add_enabled(enabled, button);
    ui.set_style(original);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Dims everything behind a modal. Returns true when the dimmed area is clicked.
pub(super) fn scrim(ctx: &egui::Context, id: &str) -> bool {
    let dark = ctx.global_style().visuals.dark_mode;
    let rect = ctx.content_rect();
    egui::Area::new(egui::Id::NULL.with(id)).order(egui::Order::Middle).fixed_pos(rect.min).show(ctx, |ui| {
        let (r, resp) = ui.allocate_exact_size(rect.size(), egui::Sense::click());
        ui.painter().rect_filled(r, 0.0, Color32::from_black_alpha(if dark { 150 } else { 90 }));
        resp.clicked()
    }).inner
}

pub(super) fn mode_switch(ui: &mut egui::Ui, mode: usize, p: &theme::Palette) -> Option<usize> {
    let mut picked = None;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(70.0, theme::TOP_TAB_HEIGHT), egui::Sense::hover());
    let (track, selected, border) = if ui.visuals().dark_mode {
        (p.bubble, Color32::from_rgb(61, 68, 83), Color32::from_rgb(78, 86, 102))
    } else {
        (p.line, p.card, Color32::from_gray(216))
    };
    ui.painter().rect_filled(rect, 8.0, track);
    for (n, (icon, tip)) in [(Icon::Chat, tr("Chat")), (Icon::ModeCode, tr("Code"))].into_iter().enumerate() {
        let width = rect.width() / 2.0;
        let cell = egui::Rect::from_min_size(rect.min + egui::vec2(n as f32 * width, 0.0), egui::vec2(width, rect.height()));
        let resp = ui.interact(cell, ui.make_persistent_id(("mode", n)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
        if mode == n {
            ui.painter().rect(cell, 8.0, selected, egui::Stroke::new(1.0, border), egui::StrokeKind::Inside);
        } else if resp.hovered() {
            ui.painter().rect_filled(cell, 8.0, selected.gamma_multiply(0.5));
        }
        icons::paint(ui.painter(), icon, cell, p.text);
        if resp.clicked() && mode != n {
            picked = Some(n);
        }
    }
    picked
}

/// 47 -> "47s", 167 -> "2m 47s", 3700 -> "1h 1m".
pub(super) fn elapsed(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m {}s", secs / 60, secs % 60),
        _ => format!("{}h {}m", secs / 3600, secs % 3600 / 60),
    }
}

/// A label above a full-width input.
pub(super) fn field(ui: &mut egui::Ui, p: &theme::Palette, label: &str, input: impl FnOnce(&mut egui::Ui) -> egui::Response) {
    ui.label(RichText::new(label).small().color(p.weak));
    ui.add_space(4.0);
    input(ui);
    ui.add_space(12.0);
}

/// A section title with the turning chevron after it, folding on a click. Returns the fold state, the row and its response.
pub(super) fn section_head(ui: &mut egui::Ui, p: &theme::Palette, id: &str, title: &str) -> (egui::collapsing_header::CollapsingState, egui::Rect, egui::Response) {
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

/// A sidebar thread row: highlight on hover/selection, text cut with "…", an optional busy dot. The bool is true when its hover trash icon was clicked.
pub(super) fn list_row(ui: &mut egui::Ui, selected: bool, text: &str, busy: bool, deletable: bool, p: &theme::Palette) -> (egui::Response, bool) {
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
