//! Colours and metrics. Warm paper tones in light mode, soft charcoal in dark, one accent.

use eframe::egui::{self, Color32, CornerRadius, FontId, Stroke, TextStyle, Theme, Visuals};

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
    if dark {
        Palette {
            bg: rgb(38, 38, 36),
            side: rgb(31, 30, 29),
            bubble: rgb(58, 57, 53),
            card: rgb(48, 48, 46),
            line: rgb(64, 63, 59),
            text: rgb(236, 234, 226),
            weak: rgb(156, 154, 144),
            accent: rgb(217, 119, 87),
            code: rgb(30, 30, 29),
            ok: rgb(98, 186, 128),
            bad: rgb(226, 110, 98),
            warn_fill: rgb(62, 52, 30),
            warn_line: rgb(120, 98, 52),
        }
    } else {
        Palette {
            bg: rgb(250, 249, 245),
            side: rgb(240, 238, 230),
            bubble: rgb(236, 233, 223),
            card: rgb(255, 255, 255),
            line: rgb(227, 224, 213),
            text: rgb(43, 42, 38),
            weak: rgb(122, 119, 108),
            accent: rgb(201, 100, 66),
            code: rgb(241, 239, 231),
            ok: rgb(63, 143, 90),
            bad: rgb(192, 70, 58),
            warn_fill: rgb(251, 241, 220),
            warn_line: rgb(232, 208, 156),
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
    v.extreme_bg_color = p.card;
    v.faint_bg_color = p.bubble;
    v.code_bg_color = p.code;
    v.override_text_color = Some(p.text);
    v.weak_text_color = Some(p.weak);
    v.hyperlink_color = p.accent;
    v.selection.bg_fill = p.accent.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, p.accent);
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
        s.text_styles.insert(TextStyle::Body, FontId::proportional(14.5));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(14.0));
        s.text_styles.insert(TextStyle::Heading, FontId::proportional(18.0));
        s.text_styles.insert(TextStyle::Small, FontId::proportional(12.0));
        s.text_styles.insert(TextStyle::Monospace, FontId::monospace(13.0));
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.scroll.bar_width = 6.0;
        s.spacing.scroll.floating = true;
        s.visuals.indent_has_left_vline = false;
    });
}
