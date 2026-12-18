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
        Palette {
            bg: rgb(255, 255, 255),
            side: rgb(247, 247, 247),
            bubble: rgb(243, 243, 243),
            card: rgb(255, 255, 255),
            line: rgb(229, 229, 229),
            text: rgb(17, 17, 17),
            weak: rgb(95, 95, 95),
            accent: rgb(47, 91, 230),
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
    v.menu_corner_radius = CornerRadius::same(10);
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
        s.spacing.scroll.bar_width = 6.0;
        s.spacing.scroll.floating = true;
        s.visuals.indent_has_left_vline = false;
    });
}
