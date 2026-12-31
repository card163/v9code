//! Pickers and menu rows (model, effort, agent, plain rows).

use super::*;

/// A quiet "Sonnet 5.5" button that opens, above it, the options the agent offers for `kind`:
/// the first four with their number keys, the rest under a submenu.
pub(super) fn choice_menu(ui: &mut egui::Ui, thread: &str, kind: ChoiceKind, c: &v9_core::acp::Choice, actions: &mut Vec<Action>, p: &theme::Palette) {
    let current = tr(c.current_name());
    let current = if current.chars().count() > 28 { format!("{}…", current.chars().take(27).collect::<String>()) } else { current.to_string() };
    let resp = ui
        .add(egui::Button::new(RichText::new(current).size(14.0).color(if kind == ChoiceKind::Model { p.text } else { p.weak })).frame(false))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .tip(kind_label(kind));
    if kind == ChoiceKind::Model && std::env::var_os("V9_DEMO_MENU").is_some() && ui.ctx().cumulative_frame_nr() > 20 && !DEMO_OPENED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        egui::Popup::open_id(ui.ctx(), resp.id.with("popup"));
    }
    const SHOWN: usize = 4;
    const KEYS: [Key; SHOWN] = [Key::Num1, Key::Num2, Key::Num3, Key::Num4];
    let mut pick: Option<usize> = None;
    let frame = egui::Frame::popup(ui.style());
    egui::Popup::menu(&resp).align(egui::RectAlign::TOP_START).frame(frame).show(|ui| {
        ui.set_width(310.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        for (n, o) in c.options.iter().take(SHOWN).enumerate() {
            if choice_row(ui, option_row(o, c, Some(n + 1)), p) || ui.input_mut(|i| i.consume_key(Modifiers::NONE, KEYS[n])) {
                pick = Some(n);
                ui.close();
            }
        }
        if c.options.len() > SHOWN {
            ui.separator();
            ui.menu_button(format!("  {}", if kind == ChoiceKind::Model { tr("More models") } else { tr("More modes") }), |ui| {
                ui.set_width(230.0);
                for (n, o) in c.options.iter().enumerate().skip(SHOWN) {
                    if choice_row(ui, option_row(o, c, None), p) {
                        pick = Some(n);
                        ui.close();
                    }
                }
            });
        }
    });
    if let Some(n) = pick {
        let o = &c.options[n];
        if o.value != c.current {
            actions.push(Action::SetChoice { thread: thread.to_string(), kind, via: c.via.clone(), value: o.value.clone() });
        }
    }
}

/// The reasoning effort: its own quiet button beside the mode, opening the levels above it.
pub(super) fn effort_menu(ui: &mut egui::Ui, thread: &str, e: &v9_core::acp::Choice, actions: &mut Vec<Action>, p: &theme::Palette) {
    let resp = ui
        .add(egui::Button::new(RichText::new(tr(e.current_name())).size(14.0).color(p.weak)).frame(false))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .tip(tr("Effort"));
    let mut pick: Option<usize> = None;
    let frame = egui::Frame::popup(ui.style());
    egui::Popup::menu(&resp).align(egui::RectAlign::TOP_START).frame(frame).show(|ui| {
        ui.set_width(160.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        for (n, o) in e.options.iter().enumerate() {
            if choice_row(ui, option_row(o, e, None), p) {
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

/// The permission policy of a thread: a quiet button that opens, above it, the three ways requests are answered.
pub(super) fn perm_menu(ui: &mut egui::Ui, thread: &str, current: crate::model::PermPolicy, actions: &mut Vec<Action>, p: &theme::Palette) {
    let resp = ui
        .add(egui::Button::new(RichText::new(perm_name(current)).size(14.0).color(if current == crate::model::PermPolicy::AllowAll { p.accent } else { p.weak })).frame(false))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .tip(tr("Permissions"));
    let mut pick = None;
    let frame = egui::Frame::popup(ui.style());
    egui::Popup::menu(&resp).align(egui::RectAlign::TOP_START).frame(frame).show(|ui| {
        ui.set_width(310.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        for (n, policy) in crate::model::PermPolicy::ALL.into_iter().enumerate() {
            let row = ChoiceRow { name: perm_name(policy), description: perm_hint(policy), current: policy == current, number: Some(n + 1) };
            if choice_row(ui, row, p) {
                pick = Some(policy);
                ui.close();
            }
        }
    });
    if let Some(policy) = pick.filter(|q| *q != current) {
        actions.push(Action::SetPerm { thread: thread.to_string(), policy });
    }
}

fn perm_name(policy: crate::model::PermPolicy) -> &'static str {
    match policy {
        crate::model::PermPolicy::Manual => tr("Manual permissions"),
        crate::model::PermPolicy::Assisted => tr("Assisted permissions"),
        crate::model::PermPolicy::AllowAll => tr("Allow all"),
    }
}

fn perm_hint(policy: crate::model::PermPolicy) -> &'static str {
    match policy {
        crate::model::PermPolicy::Manual => tr("Ask when the review settings do not apply"),
        crate::model::PermPolicy::Assisted => tr("Assess the risk before running tools"),
        crate::model::PermPolicy::AllowAll => tr("Run tool calls without asking"),
    }
}

/// What a choice picker is called: the tooltip of its button.
fn kind_label(kind: ChoiceKind) -> &'static str {
    match kind {
        ChoiceKind::Mode => tr("Mode"),
        ChoiceKind::Model => tr("Model"),
        ChoiceKind::Effort => tr("Effort"),
    }
}

/// What one row of a choice menu shows.
struct ChoiceRow<'a> {
    name: &'a str,
    description: &'a str,
    /// The agent's current choice: it has a check at its end.
    current: bool,
    /// The number key that picks it, shown at its end.
    number: Option<usize>,
}

/// The row of a choice menu for option `o` of `c`.
fn option_row<'a>(o: &'a v9_core::acp::ChoiceOption, c: &v9_core::acp::Choice, number: Option<usize>) -> ChoiceRow<'a> {
    ChoiceRow { name: tr(&o.name), description: tr(&o.description), current: o.value == c.current, number }
}

/// One roomy menu row: the name on the left, a blue check (current) or its number key on the right.
/// Returns whether the row was picked.
fn choice_row(ui: &mut egui::Ui, row: ChoiceRow, p: &theme::Palette) -> bool {
    let ChoiceRow { name, description, current, number } = row;
    let (rect, mut resp) = ui.allocate_exact_size(egui::vec2(ui.available_width().min(400.0), 32.0), egui::Sense::click());
    resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if !description.is_empty() {
        resp = resp.tip(description);
    }
    if resp.hovered() {
        ui.painter().rect_filled(rect, 8.0, p.bubble);
    }
    let font = egui::TextStyle::Body.resolve(ui.style());
    ui.painter().text(rect.left_center() + egui::vec2(10.0, 0.0), egui::Align2::LEFT_CENTER, name, font.clone(), p.text);
    let right = rect.right_center() - egui::vec2(12.0, 0.0);
    if current {
        icons::paint(ui.painter(), Icon::Check, egui::Rect::from_center_size(right - egui::vec2(4.0, 0.0), egui::vec2(16.0, 16.0)), p.accent);
    } else if let Some(n) = number {
        ui.painter().text(right, egui::Align2::RIGHT_CENTER, n.to_string(), font, p.weak);
    }
    resp.clicked()
}

/// A roomy menu row with an icon, for actions rather than choices.
/// A row of a menu that picks one value: the chosen one has a check at its end.
pub(super) fn menu_choice(ui: &mut egui::Ui, text: &str, selected: bool, p: &theme::Palette) -> bool {
    menu_row_full(ui, None, text, "", selected, true, p)
}

pub(super) fn agent_menu_row(ui: &mut egui::Ui, agent: &str, name: &str, selected: bool, p: &theme::Palette) -> bool {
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

pub(super) fn menu_row(ui: &mut egui::Ui, icon: Icon, text: &str, p: &theme::Palette) -> bool {
    menu_row_with(ui, icon, text, "", p)
}

/// A row that opens a submenu to its right; greyed out (and returning `false`) when `enabled` is not set.
pub(super) fn submenu_row(ui: &mut egui::Ui, icon: Icon, text: &str, enabled: bool, p: &theme::Palette) -> (egui::Response, bool) {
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
pub(super) fn menu_row_with(ui: &mut egui::Ui, icon: Icon, text: &str, hint: &str, p: &theme::Palette) -> bool {
    menu_row_full(ui, Some(icon), text, hint, false, true, p)
}

/// A row of a menu with an icon that picks one value: the chosen one has a check at its end.
pub(super) fn menu_row_checked(ui: &mut egui::Ui, icon: Icon, text: &str, checked: bool, p: &theme::Palette) -> bool {
    menu_row_full(ui, Some(icon), text, "", checked, true, p)
}

/// A text-only row of a menu, which can be greyed out, with an optional keyboard hint.
pub(super) fn menu_text_row(ui: &mut egui::Ui, text: &str, hint: &str, enabled: bool, p: &theme::Palette) -> bool {
    menu_row_full(ui, None, text, hint, false, enabled, p)
}

/// The one row of every menu that is drawn by hand: 32 high, text 12 in from the highlight (34 when it has an
/// icon), a hint or a check at the end.
fn menu_row_full(ui: &mut egui::Ui, icon: Option<Icon>, text: &str, hint: &str, checked: bool, enabled: bool, p: &theme::Palette) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
    let resp = if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
    if enabled && resp.hovered() {
        ui.painter().rect_filled(rect, 8.0, p.bubble);
    }
    let ink = if enabled { p.text } else { p.weak };
    let mut x = 12.0;
    if let Some(icon) = icon {
        icons::paint(ui.painter(), icon, egui::Rect::from_center_size(rect.left_center() + egui::vec2(18.0, 0.0), egui::vec2(16.0, 16.0)), p.weak);
        x = 34.0;
    }
    ui.painter().text(rect.left_center() + egui::vec2(x, 0.0), egui::Align2::LEFT_CENTER, text, egui::TextStyle::Body.resolve(ui.style()), ink);
    if checked {
        icons::paint(ui.painter(), Icon::Check, egui::Rect::from_center_size(rect.right_center() - egui::vec2(18.0, 0.0), egui::vec2(16.0, 16.0)), p.text);
    } else if !hint.is_empty() {
        ui.painter().text(rect.right_center() - egui::vec2(12.0, 0.0), egui::Align2::RIGHT_CENTER, hint, egui::TextStyle::Small.resolve(ui.style()), p.weak);
    }
    enabled && resp.clicked()
}

/// A two-line row of a menu: the name, and under it what it does in small grey type.
pub(super) fn menu_note_row(ui: &mut egui::Ui, text: &str, note: &str, p: &theme::Palette) -> bool {
    let height = if note.is_empty() { 32.0 } else { 52.0 };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().rect_filled(rect, 8.0, p.bubble);
    }
    if note.is_empty() {
        ui.painter().text(rect.left_center() + egui::vec2(12.0, 0.0), egui::Align2::LEFT_CENTER, text, egui::TextStyle::Body.resolve(ui.style()), p.text);
    } else {
        ui.painter().text(rect.left_top() + egui::vec2(12.0, 8.0), egui::Align2::LEFT_TOP, text, egui::TextStyle::Body.resolve(ui.style()), p.text);
        let galley = ui.painter().layout(note.to_string(), egui::TextStyle::Small.resolve(ui.style()), p.weak, rect.width() - 24.0);
        ui.painter().galley(rect.left_top() + egui::vec2(12.0, 28.0), galley, p.weak);
    }
    resp.clicked()
}

/// A menu row that opens a submenu, with the current value and an arrow at its end.
pub(super) fn menu_value_row(ui: &mut egui::Ui, text: &str, value: &str, p: &theme::Palette) -> (egui::Response, bool) {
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
