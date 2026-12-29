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
        if menu_row_with(ui, icon, tr(label), keys, p) {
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

/// A folding sidebar section and its add button. Returns the fold state and whether add was clicked.
pub(super) fn section_head(ui: &mut egui::Ui, p: &theme::Palette, id: &str, title: &str, add_tip: Option<&str>) -> (egui::collapsing_header::CollapsingState, bool) {
    let mut fold = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), ui.make_persistent_id(("section", id)), true);
    let (row, row_resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), egui::Sense::hover());
    let fold_rect = if add_tip.is_some() { egui::Rect::from_min_max(row.min, row.max - egui::vec2(28.0, 0.0)) } else { row };
    let resp = ui.interact(fold_rect, row_resp.id.with("fold"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let clicked = add_tip.is_some_and(|add_tip| {
        let add = egui::Rect::from_center_size(row.right_center() - egui::vec2(14.0, 0.0), egui::vec2(22.0, 22.0));
        let add_resp = ui.interact(add, row_resp.id.with("add"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).tip(add_tip);
        add_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, add_tip));
        if add_resp.hovered() || add_resp.has_focus() {
            ui.painter().rect_filled(add, 6.0, p.bubble);
        }
        icons::paint(ui.painter(), Icon::Plus, add.shrink(4.0), if add_resp.hovered() { p.text } else { p.weak });
        add_resp.clicked()
    });
    let galley = ui.painter().layout_no_wrap(title.to_string(), egui::FontId::proportional(13.5), p.weak);
    let w = galley.size().x;
    ui.painter().galley(egui::pos2(row.left() + 6.0, row.center().y - galley.size().y / 2.0), galley, p.weak);
    if resp.clicked() {
        fold.toggle(ui);
    }
    let chev = egui::Rect::from_center_size(egui::pos2(row.left() + 6.0 + w + 12.0, row.center().y), egui::vec2(14.0, 14.0));
    icons::chevron_icon(ui, fold.openness(ui.ctx()) , &resp.clone().with_new_rect(chev));
    fold.store(ui.ctx());
    (fold, clicked)
}

/// A person without a picture: a round face with a soft gradient (its colour follows the name) and the first
/// letter of the name in white.
pub(super) fn letter_face(painter: &egui::Painter, rect: egui::Rect, name: &str) {
    use egui::{pos2, vec2, Color32};
    type Rgb = (u8, u8, u8);
    const TONES: [(Rgb, Rgb); 6] = [
        ((255, 196, 112), (255, 146, 62)),
        ((132, 204, 255), (72, 132, 238)),
        ((150, 226, 176), (64, 170, 124)),
        ((226, 168, 255), (158, 104, 232)),
        ((255, 160, 178), (236, 96, 126)),
        ((134, 222, 216), (52, 164, 174)),
    ];
    let seed: usize = name.chars().map(|c| c as usize).sum();
    let (top, bottom) = TONES[seed % TONES.len()];
    let mix = |t: f32| {
        let l = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t) as u8;
        Color32::from_rgb(l(top.0, bottom.0), l(top.1, bottom.1), l(top.2, bottom.2))
    };
    let (c, r) = (rect.center(), rect.width().min(rect.height()) / 2.0);
    let at = |y: f32| mix(((y - (c.y - r)) / (2.0 * r)).clamp(0.0, 1.0));
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(c, at(c.y));
    const STEPS: u32 = 56;
    for i in 0..=STEPS {
        let a = i as f32 / STEPS as f32 * std::f32::consts::TAU;
        let p = pos2(c.x + a.cos() * r, c.y + a.sin() * r);
        mesh.colored_vertex(p, at(p.y));
    }
    for i in 1..=STEPS {
        mesh.add_triangle(0, i, i + 1);
    }
    painter.add(egui::Shape::mesh(mesh));
    // the edge, drawn once more so that it is smooth
    painter.circle_stroke(c, r - 0.4, egui::Stroke::new(0.8, at(c.y)));
    // a bold letter: drawn twice, a hair apart
    let letter = name.chars().next().map_or('?', |ch| ch.to_uppercase().next().unwrap_or(ch));
    let font = egui::FontId::proportional(r * 1.0);
    for dx in [-0.4_f32, 0.4] {
        painter.text(c + vec2(dx, 0.0), egui::Align2::CENTER_CENTER, letter, font.clone(), Color32::WHITE);
    }
}

/// The close mark of the app: a small circle with a cross in it (the one on the cards of attached files).
pub(super) fn circle_close(ui: &mut egui::Ui, p: &theme::Palette) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let c = rect.center();
    ui.painter().circle(c, 9.5, if resp.hovered() { p.bubble } else { p.card }, egui::Stroke::new(1.0, p.line));
    let stroke = egui::Stroke::new(1.3, p.text);
    for d in [egui::vec2(1.0, 1.0), egui::vec2(1.0, -1.0)] {
        ui.painter().line_segment([c - d * 3.5, c + d * 3.5], stroke);
    }
    resp
}

/// What a sidebar thread row shows besides its title.
#[derive(Clone, Copy)]
pub(super) struct RowOpts {
    /// A dot at the end while the thread works.
    pub busy: bool,
    /// The trash icon on hover.
    pub deletable: bool,
    /// For a row with sub-threads: whether they are shown. A fold arrow then appears on hover, and
    /// stays while they are folded away.
    pub fold: Option<bool>,
}

/// What a click on a sidebar thread row hit.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum RowHit {
    Row,
    Delete,
    Fold,
}

/// A sidebar thread row: highlight on hover/selection, text cut with "…", an optional busy dot, and on
/// hover a fold arrow (when it has sub-threads) and a trash icon. The hit is set when it was clicked.
pub(super) fn list_row(ui: &mut egui::Ui, selected: bool, text: &str, lead: Option<icons::Brand>, opts: RowOpts, p: &theme::Palette) -> (egui::Response, Option<RowHit>) {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click());
    if selected || resp.hovered() {
        let fill = if selected { p.bubble } else { p.bubble.gamma_multiply(0.55) };
        ui.painter().rect_filled(rect, 8.0, fill);
    }
    let pointer = ui.input(|i| i.pointer.hover_pos());
    let over = |r: egui::Rect| pointer.is_some_and(|pos| r.contains(pos));
    let trash = egui::Rect::from_center_size(egui::pos2(rect.right() - 16.0, rect.center().y), egui::vec2(22.0, 22.0));
    let show_trash = opts.deletable && resp.hovered();
    let over_trash = show_trash && over(trash);
    // the fold arrow sits left of the trash icon
    let fold = egui::Rect::from_center_size(egui::pos2(rect.right() - 40.0, rect.center().y), egui::vec2(22.0, 22.0));
    let show_fold = opts.fold.is_some_and(|open| resp.hovered() || !open);
    let over_fold = show_fold && over(fold);
    // the mark of the agent the row's thread talks to, ahead of the title
    let text_left = if lead.is_some() { 32.0 } else { 10.0 };
    if let Some(brand) = lead {
        icons::paint_brand(ui.painter(), brand, egui::pos2(rect.left() + 19.0, rect.center().y), 15.0, p.weak);
    }
    let reserve = text_left + if show_trash || opts.busy { 26.0 } else { 10.0 } + if show_fold { 24.0 } else { 0.0 };
    let mut job = egui::text::LayoutJob::single_section(text.to_string(), egui::TextFormat::simple(egui::FontId::proportional(15.0), p.text));
    job.wrap = egui::text::TextWrapping { max_width: rect.width() - reserve, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(egui::pos2(rect.left() + text_left, rect.center().y - galley.size().y / 2.0), galley, p.text);
    if show_trash {
        if over_trash {
            ui.painter().rect_filled(trash, 6.0, p.line);
        }
        icons::paint(ui.painter(), Icon::Trash, trash, if over_trash { p.bad } else { p.weak });
    } else if opts.busy {
        ui.painter().circle_filled(egui::pos2(rect.right() - 14.0, rect.center().y), 3.5, p.accent);
    }
    if show_fold {
        if over_fold {
            ui.painter().rect_filled(fold, 6.0, p.line);
        }
        let arrow = if opts.fold == Some(true) { Icon::ChevronDown } else { Icon::ChevronRight };
        icons::paint(ui.painter(), arrow, egui::Rect::from_center_size(fold.center(), egui::vec2(14.0, 14.0)), if over_fold { p.text } else { p.weak });
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hit = resp.clicked().then_some(if over_trash { RowHit::Delete } else if over_fold { RowHit::Fold } else { RowHit::Row });
    (resp, hit)
}
