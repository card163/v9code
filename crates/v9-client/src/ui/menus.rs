//! Pickers and menu rows (model, effort, agent, plain rows).

use super::*;

/// A quiet "Sonnet 5.5" button that opens, above it, the options the agent offers for `kind`:
/// the first four with their number keys, the rest under a submenu.
pub(super) fn choice_menu(ui: &mut egui::Ui, thread: &str, kind: ChoiceKind, c: &v9_core::acp::Choice, state: &State, actions: &mut Vec<Action>, p: &theme::Palette) {
    let current = c.current_name();
    let current = if current.chars().count() > 28 { format!("{}…", current.chars().take(27).collect::<String>()) } else { current.to_string() };
    let resp = ui
        .add(egui::Button::new(RichText::new(current).size(14.0).color(if kind == ChoiceKind::Model { p.text } else { p.weak })).frame(false))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(kind_label(kind));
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
            let (clicked, toggled) = choice_row(ui, option_row(o, c, kind, state, Some(n + 1)), p);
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
                    let (clicked, toggled) = choice_row(ui, option_row(o, c, kind, state, None), p);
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
pub(super) fn effort_menu(ui: &mut egui::Ui, thread: &str, e: &v9_core::acp::Choice, state: &State, actions: &mut Vec<Action>, p: &theme::Palette) {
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
            if choice_row(ui, option_row(o, e, ChoiceKind::Effort, state, None), p).0 {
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
    /// The option is marked as drawing on paid usage credits.
    credits: bool,
    /// The row offers a button to put that mark on, or take it off.
    markable: bool,
    /// The agent's current choice: it has a check at its end.
    current: bool,
    /// The number key that picks it, shown at its end.
    number: Option<usize>,
}

/// The row of a choice menu for option `o` of `c`. Only models can be marked as needing credits.
fn option_row<'a>(o: &'a v9_core::acp::ChoiceOption, c: &v9_core::acp::Choice, kind: ChoiceKind, state: &State, number: Option<usize>) -> ChoiceRow<'a> {
    ChoiceRow { name: &o.name, description: &o.description, credits: state.needs_credits(o), markable: kind == ChoiceKind::Model && !o.credits, current: o.value == c.current, number }
}

/// One roomy menu row: the name on the left, a blue check (current) or its number key on the right.
/// Returns (the row was picked, its credits mark was toggled). `markable` rows show a small button
/// on hover to mark the model as drawing on paid usage credits (or take the mark off).
fn choice_row(ui: &mut egui::Ui, row: ChoiceRow, p: &theme::Palette) -> (bool, bool) {
    let ChoiceRow { name, description, credits, markable, current, number } = row;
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
pub(super) fn menu_choice(ui: &mut egui::Ui, text: &str, selected: bool, p: &theme::Palette) -> bool {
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
