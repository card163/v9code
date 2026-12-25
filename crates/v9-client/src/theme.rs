//! Colours and metrics. Warm paper tones in light mode, soft charcoal in dark, one accent.

use eframe::egui::{self, Color32, CornerRadius, FontId, Stroke, TextStyle, Theme, Visuals};

pub(crate) const TOP_TAB_HEIGHT: f32 = 28.0;

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: Color32,
    pub side: Color32,
    pub bubble: Color32,
    pub card: Color32,
    pub line: Color32,
    pub text: Color32,
    pub weak: Color32,
    pub accent: Color32,
    /// Foreground of a selected icon button.
    pub selected_icon: Color32,
    /// Count badges (source control): a filled pill with white numbers.
    pub badge: Color32,
    /// The usage rings: the arc and the track under it.
    pub gauge: Color32,
    pub gauge_track: Color32,
    /// Links in conversation text: a deep blue, darker than the accent.
    pub link: Color32,
    pub code: Color32,
    pub ok: Color32,
    pub bad: Color32,
    pub warn_fill: Color32,
    pub warn_line: Color32,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub fn palette(dark: bool) -> Palette {
    // Cool slate neutrals with an ink-blue accent: the diff greens and reds stay the only
    // warm/green colours on screen, so state is never confused with decoration.
    if dark {
        Palette {
            bg: rgb(22, 26, 34),
            side: rgb(17, 20, 27),
            bubble: rgb(40, 46, 60),
            card: rgb(30, 35, 46),
            line: rgb(46, 53, 68),
            text: rgb(226, 231, 240),
            weak: rgb(138, 148, 166),
            accent: rgb(78, 106, 226),
            selected_icon: Color32::WHITE,
            badge: rgb(30, 125, 157),
            gauge: rgb(226, 226, 226),
            gauge_track: rgb(66, 66, 70),
            link: rgb(120, 156, 240),
            code: rgb(14, 17, 24),
            ok: rgb(86, 196, 150),
            bad: rgb(240, 112, 120),
            warn_fill: rgb(58, 50, 30),
            warn_line: rgb(120, 100, 56),
        }
    } else {
        // Claude's light look: a white conversation next to a light-grey sidebar. Text is
        // near-black neutral grey, secondary text mid grey, chips and bubbles a flat #f3f3f3.
        let accent = rgb(47, 91, 230);
        Palette {
            bg: rgb(255, 255, 255),
            side: rgb(247, 247, 247),
            bubble: rgb(243, 243, 243),
            card: rgb(255, 255, 255),
            line: rgb(229, 229, 229),
            text: rgb(17, 17, 17),
            weak: rgb(95, 95, 95),
            accent,
            selected_icon: accent,
            badge: rgb(20, 100, 214),
            gauge: rgb(98, 98, 98),
            gauge_track: rgb(226, 226, 226),
            link: rgb(32, 76, 140),
            code: rgb(243, 243, 243),
            ok: rgb(5, 95, 17),
            bad: rgb(200, 58, 68),
            warn_fill: rgb(253, 244, 222),
            warn_line: rgb(232, 208, 150),
        }
    }
}

pub fn pal(ui: &egui::Ui) -> Palette {
    palette(ui.visuals().dark_mode)
}

fn visuals(dark: bool) -> Visuals {
    let p = palette(dark);
    let mut v = if dark { Visuals::dark() } else { Visuals::light() };
    v.panel_fill = p.bg;
    v.window_fill = p.card;
    v.window_stroke = Stroke::new(1.0, p.line);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(14);
    v.extreme_bg_color = p.bg;
    v.faint_bg_color = p.bubble;
    v.code_bg_color = p.code;
    v.override_text_color = Some(p.text);
    v.weak_text_color = Some(p.weak);
    v.hyperlink_color = p.accent;
    // selected text: the soft opaque blue of macOS and Claude, the text itself keeps its colour
    v.selection.bg_fill = if dark { rgb(52, 82, 140) } else { rgb(179, 212, 252) };
    // egui paints selected text in this colour: keep it the normal text colour
    v.selection.stroke = Stroke::new(1.0, p.text);
    let radius = CornerRadius::same(8);
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = radius;
        w.fg_stroke.color = p.text;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
    v.widgets.noninteractive.bg_fill = p.bg;
    v.widgets.inactive.weak_bg_fill = p.bubble.gamma_multiply(0.6);
    v.widgets.inactive.bg_fill = p.bubble;
    v.widgets.inactive.bg_stroke = Stroke::NONE;
    v.widgets.hovered.weak_bg_fill = p.bubble;
    v.widgets.hovered.bg_fill = p.bubble;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.line);
    v.widgets.active.weak_bg_fill = p.line;
    v.widgets.active.bg_fill = p.line;
    v.widgets.open.weak_bg_fill = p.bubble;
    v
}

/// The look every menu shares: roomy rows (32 high, text well inside its highlight), the hover fill of the
/// pickers, a quiet pick colour. egui's own menu style leaves buttons flush against their text, so a menu
/// that is made of `ui.button`, `ui.menu_button` or the like calls this first thing in its closure. Rows
/// that are drawn by hand (`menus.rs`) look the same.
pub fn menu_look(ui: &mut egui::Ui) {
    let p = pal(ui);
    ui.set_min_width(200.0);
    let s = ui.style_mut();
    s.spacing.button_padding = egui::vec2(12.0, 6.0);
    s.spacing.item_spacing.y = 2.0;
    s.spacing.interact_size.y = 32.0;
    let v = &mut s.visuals;
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = CornerRadius::same(8);
        w.expansion = 0.0;
        w.bg_stroke = Stroke::NONE;
    }
    v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    v.widgets.hovered.weak_bg_fill = p.bubble;
    v.widgets.active.weak_bg_fill = p.line;
    v.widgets.open.weak_bg_fill = p.bubble;
    v.selection.bg_fill = p.bubble;
}

/// A row of a menu that picks one value, made of egui's button: the chosen one has a check at its end,
/// as in the pickers. Use after [`menu_look`].
pub fn menu_option(ui: &mut egui::Ui, text: impl Into<egui::WidgetText>, selected: bool) -> egui::Response {
    let p = pal(ui);
    // the blanks keep the text clear of the check
    let r = ui.add(egui::Button::new(text).right_text("      ")).on_hover_cursor(egui::CursorIcon::PointingHand);
    if selected {
        crate::icons::paint(ui.painter(), crate::icons::Icon::Check, egui::Rect::from_center_size(r.rect.right_center() - egui::vec2(18.0, 0.0), egui::vec2(16.0, 16.0)), p.text);
    }
    r
}

/// The stroke round a text field at rest (the one it has under the pointer and with the keyboard
/// comes from the visuals as it is); every field of the app has it.
pub fn input_stroke(ui: &egui::Ui) -> Stroke {
    ui.visuals().widgets.noninteractive.bg_stroke
}

/// Adds a text field that has its stroke at rest, like every field of the app. Buttons and the other
/// widgets keep theirs (none).
pub fn input(ui: &mut egui::Ui, edit: egui::TextEdit<'_>) -> egui::Response {
    input_with(ui, edit, INPUT_MARGIN)
}

/// The room between the border of a text field and its text: more at the sides than above and below.
pub const INPUT_MARGIN: egui::Margin = egui::Margin { left: 12, right: 12, top: 8, bottom: 8 };

/// [`input`] with a margin of its own (a field with an icon inside it needs more on one side).
pub fn input_with(ui: &mut egui::Ui, edit: egui::TextEdit<'_>, margin: egui::Margin) -> egui::Response {
    let edit = edit.margin(margin);
    let stroke = input_stroke(ui);
    ui.scope(|ui| {
        ui.visuals_mut().widgets.inactive.bg_stroke = stroke;
        ui.add(edit)
    })
    .inner
}

/// The text of hover tips: the smallest size that stays readable, with a looser line than the body text.
const TIP_SIZE: f32 = 12.0;
const TIP_LINE: f32 = 17.0;
const TIP_MAX_WIDTH: f32 = 300.0;

/// Hover tips in one look everywhere: use `tip` where egui's `on_hover_text` would be.
pub trait Tip {
    fn tip(self, text: impl Into<String>) -> Self;

    /// Prefer a given position relative to the hovered widget and build the text when shown.
    fn tip_aligned(self, align: egui::RectAlign, text: impl FnOnce() -> String) -> Self;
}

impl Tip for egui::Response {
    fn tip(self, text: impl Into<String>) -> Self {
        self.tip_aligned(egui::RectAlign::BOTTOM_START, || text.into())
    }

    fn tip_aligned(self, align: egui::RectAlign, text: impl FnOnce() -> String) -> Self {
        if !(self.hovered() || self.is_tooltip_open()) {
            return self;
        }
        show_tip(egui::Tooltip::for_enabled(&self), align, text);
        self
    }
}

/// Apply the shared tip style to a tooltip whose caller controls when it opens.
pub(crate) fn show_tip(mut tip: egui::Tooltip<'_>, align: egui::RectAlign, text: impl FnOnce() -> String) {
    let ctx = tip.popup.ctx();
    let frame = egui::Frame::popup(&ctx.global_style())
        .fill(Color32::BLACK)
        .stroke(Stroke::new(1.0, Color32::from_rgb(64, 64, 68)))
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(8, 5));
    let width = TIP_MAX_WIDTH.min(ctx.content_rect().width());
    tip.popup = tip.popup.align(align).width(width).frame(frame);
    tip.layout(egui::Layout::top_down(egui::Align::LEFT)).show(|ui| {
        // Use the width as a wrapping limit even if the previous frame's tip was shorter.
        ui.set_max_width((width - frame.total_margin().sum().x).max(0.0));
        let text = egui::RichText::new(text())
            .size(TIP_SIZE)
            .line_height(Some(TIP_LINE))
            .color(Color32::WHITE);
        ui.add(egui::Label::new(text).wrap());
    });
}

pub fn install(ctx: &egui::Context) {
    ctx.set_visuals_of(Theme::Light, visuals(false));
    ctx.set_visuals_of(Theme::Dark, visuals(true));
    ctx.all_styles_mut(|s| {
        s.text_styles.insert(TextStyle::Body, FontId::proportional(15.0));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(15.0));
        s.text_styles.insert(TextStyle::Heading, FontId::proportional(18.0));
        s.text_styles.insert(TextStyle::Small, FontId::proportional(12.5));
        s.text_styles.insert(TextStyle::Monospace, FontId::monospace(12.5));
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        // every menu and popup: the same frame, whoever draws it
        s.spacing.menu_margin = egui::Margin::same(8);
        s.spacing.scroll.bar_width = 6.0;
        s.spacing.scroll.floating = true;
        s.visuals.indent_has_left_vline = false;
    });
}

#[cfg(test)]
mod tests {
    /// Every menu made of egui's own widgets looks like the hand-drawn ones: rows 32 high, each as wide as the
    /// menu, the text well inside its highlight.
    #[test]
    fn menu_rows_are_roomy_and_as_wide_as_the_menu() {
        let ctx = eframe::egui::Context::default();
        super::install(&ctx);
        let mut seen = Vec::new();
        for _ in 0..2 {
            ctx.run_ui(eframe::egui::RawInput::default(), |ui| {
                ui.with_layout(eframe::egui::Layout::top_down_justified(eframe::egui::Align::LEFT), |ui| {
                    super::menu_look(ui);
                    seen.clear();
                    seen.push(ui.button("Create new branch…").rect);
                    seen.push(super::menu_option(ui, "main", true).rect);
                    seen.push(super::menu_option(ui, "a-much-longer-branch-name", false).rect);
                });
            }).textures_delta.clear();
        }
        assert!(seen.iter().all(|r| (r.height() - 32.0).abs() < 0.5), "{seen:?}");
        assert!(seen.iter().all(|r| r.width() >= 200.0 && (r.width() - seen[0].width()).abs() < 0.5), "{seen:?}");
    }

    /// Every text field with a frame goes through [`super::input`], so that it has the stroke the
    /// others have. A field drawn without a frame (inside a box of its own) may be added directly.
    #[test]
    fn framed_text_fields_are_added_through_the_theme() {
        fn files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let path = e.path();
                if path.is_dir() {
                    files(&path, out);
                } else if path.extension().is_some_and(|x| x == "rs") && !path.file_name().unwrap().to_string_lossy().ends_with("tests.rs") {
                    out.push(path);
                }
            }
        }
        let mut all = Vec::new();
        files(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut all);
        let add = regex::Regex::new(r"\.(?:add|add_enabled)\(\s*eframe::egui::TextEdit::").unwrap();
        let mut bad = Vec::new();
        for path in all {
            let text = std::fs::read_to_string(&path).unwrap();
            for m in add.find_iter(&text) {
                // the statement: up to the semicolon that ends it
                let stmt = &text[m.start()..text[m.start()..].find(';').map_or(text.len(), |e| m.start() + e)];
                if !stmt.contains(".frame(") {
                    let line = text[..m.start()].matches('\n').count() + 1;
                    bad.push(format!("{}:{line}", path.strip_prefix(env!("CARGO_MANIFEST_DIR")).unwrap().display()));
                }
            }
        }
        assert!(bad.is_empty(), "add these with `theme::input(ui, eframe::egui::TextEdit::…)`: {bad:?}");
    }
}

#[cfg(test)]
mod tip_tests {
    use super::*;

    fn rect_fills(shape: &egui::Shape, out: &mut Vec<Color32>) {
        match shape {
            egui::Shape::Rect(r) => out.push(r.fill),
            egui::Shape::Vec(v) => v.iter().for_each(|s| rect_fills(s, out)),
            _ => {}
        }
    }

    fn text_colors(shape: &egui::Shape, out: &mut Vec<Color32>) {
        match shape {
            egui::Shape::Text(t) => out.extend(t.galley.job.sections.iter().map(|s| s.format.color)),
            egui::Shape::Vec(v) => v.iter().for_each(|s| text_colors(s, out)),
            _ => {}
        }
    }

    /// A hover tip is black with white text and goes back to the theme's look afterwards.
    #[test]
    fn hover_tips_are_black_with_white_text_and_leave_the_style_alone() {
        let ctx = egui::Context::default();
        install(&ctx);
        ctx.global_style_mut(|s| {
            s.interaction.tooltip_delay = 0.0;
            s.interaction.show_tooltips_only_when_still = false;
        });
        let before = ctx.global_style();
        let mut button = egui::Rect::NOTHING;
        let (mut fills, mut colors) = (Vec::new(), Vec::new());
        for frame in 0..5 {
            let events = if frame == 0 { vec![] } else { vec![egui::Event::PointerMoved(button.center())] };
            let input = egui::RawInput { time: Some(frame as f64 * 0.1), events, screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 300.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                let r = ui.button("Hover me").tip("Server memory\n1.91 GiB");
                button = r.rect;
            });
            fills.clear();
            colors.clear();
            for s in &out.shapes {
                rect_fills(&s.shape, &mut fills);
                text_colors(&s.shape, &mut colors);
            }
            out.textures_delta.clear();
        }
        assert!(fills.contains(&Color32::BLACK), "the tip is on a black frame: {fills:?}");
        assert!(colors.contains(&Color32::WHITE), "its text is white: {colors:?}");
        assert!(*ctx.global_style() == *before, "the theme's style is back");
    }

    /// Tips come from `Tip::tip`: egui's own `on_hover_text` would draw them in the theme's look.
    #[test]
    fn no_hover_tip_is_drawn_by_egui_directly() {
        fn walk(dir: &std::path::Path, bad: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let path = e.path();
                if path.is_dir() {
                    walk(&path, bad);
                } else if path.extension().is_some_and(|x| x == "rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    let call = [".on_hover", "_text("].concat();
                    if text.lines().any(|l| l.contains(&call) && !l.trim_start().starts_with("//")) {
                        bad.push(path.display().to_string());
                    }
                }
            }
        }
        let mut bad = Vec::new();
        walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut bad);
        assert!(bad.is_empty(), "use `.tip(..)` instead of egui's on_hover_text in {bad:?}");
    }
}
