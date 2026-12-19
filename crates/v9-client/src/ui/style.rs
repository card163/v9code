//! Theme and fonts: the palette, the bold face and the system CJK font.

use super::*;

pub(super) fn palette_of(ctx: &egui::Context) -> theme::Palette {
    theme::palette(ctx.global_style().visuals.dark_mode)
}

pub fn apply_theme(ctx: &egui::Context, pref: &str) {
    ctx.set_theme(match pref {
        "light" => egui::ThemePreference::Light,
        "dark" => egui::ThemePreference::Dark,
        _ => egui::ThemePreference::System,
    });
}

/// The font family of bold text.
pub const BOLD_FONT: &str = "bold";

/// `RichText::bold()`: the real bold face, at the size the text already has (egui's own
/// `strong()` only changes the colour).
pub trait BoldText {
    fn bold(self) -> Self;
}

impl BoldText for RichText {
    fn bold(self) -> Self {
        self.family(FontFamily::Name(BOLD_FONT.into()))
    }
}

pub(crate) fn bold_font(size: f32) -> egui::FontId {
    egui::FontId::new(size, FontFamily::Name(BOLD_FONT.into()))
}

/// egui ships no CJK glyphs; borrow a system font, behind the Latin ones, when there is one.
pub fn install_fonts(ctx: &egui::Context) {
    // (path, collection index, downward shift as a fraction of the font size): some CJK faces
    // sit high next to the Latin font and are nudged onto the same baseline.
    const FACES: &[(&str, u32, f32)] = &[
        ("/System/Library/Fonts/PingFang.ttc", 0, 0.0),
        ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0, 0.25),
        ("/System/Library/Fonts/STHeiti Light.ttc", 0, 0.25),
        ("C:\\Windows\\Fonts\\msyh.ttc", 0, 0.0),
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 2, 0.0),
    ];
    let cjk = FACES.iter().find_map(|(path, index, shift)| {
        let mut d = FontData::from_owned(std::fs::read(path).ok()?);
        d.index = *index;
        d.tweak.y_offset_factor = *shift;
        Some(d)
    });
    // the bold weight of the same faces, for **bold** text: egui has no synthetic bold
    const BOLD_FACES: &[(&str, u32, f32)] = &[
        ("/System/Library/Fonts/Hiragino Sans GB.ttc", 1, 0.25),
        ("/System/Library/Fonts/STHeiti Medium.ttc", 0, 0.25),
        ("C:\\Windows\\Fonts\\msyhbd.ttc", 0, 0.0),
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc", 2, 0.0),
    ];
    let cjk_bold = BOLD_FACES.iter().find_map(|(path, index, shift)| {
        let mut d = FontData::from_owned(std::fs::read(path).ok()?);
        d.index = *index;
        d.tweak.y_offset_factor = *shift;
        Some(d)
    });
    let mut fonts = FontDefinitions::default();
    // the editor's face, as VS Code's default: Menlo on macOS, Consolas on Windows
    let mono = ["/System/Library/Fonts/Menlo.ttc", "C:\\Windows\\Fonts\\consola.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"]
        .iter()
        .find_map(|p| std::fs::read(p).ok());
    if let Some(data) = mono {
        fonts.font_data.insert("editor-mono".into(), Arc::new(FontData::from_owned(data)));
        fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "editor-mono".into());
    }
    // the system's own UI face for Latin text, as Claude's app uses: SF Pro on macOS, Segoe UI on Windows
    let ui_face = ["/System/Library/Fonts/SFNS.ttf", "C:\\Windows\\Fonts\\segoeui.ttf"].iter().find_map(|p| std::fs::read(p).ok());
    if let Some(data) = ui_face {
        fonts.font_data.insert("ui-sans".into(), Arc::new(FontData::from_owned(data)));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "ui-sans".into());
    }
    let mut bold_family: Vec<String> = Vec::new();
    // Latin bold: SF is a variable font (weight axis), Segoe UI has its own bold file
    let ui_bold = std::fs::read("/System/Library/Fonts/SFNS.ttf").ok().map(|d| {
        let mut f = FontData::from_owned(d);
        f.tweak.coords.push(b"wght", 700.0);
        f
    }).or_else(|| std::fs::read("C:\\Windows\\Fonts\\segoeuib.ttf").ok().map(FontData::from_owned));
    if let Some(f) = ui_bold {
        fonts.font_data.insert("ui-sans-bold".into(), Arc::new(f));
        bold_family.push("ui-sans-bold".into());
    }
    if let Some(f) = cjk_bold {
        fonts.font_data.insert("cjk-bold".into(), Arc::new(f));
        bold_family.push("cjk-bold".into());
    }
    if let Some(data) = cjk {
        fonts.font_data.insert("cjk".into(), Arc::new(data));
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push("cjk".into());
        }
    }
    let mut bold = bold_family;
    bold.extend(fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default());
    fonts.families.insert(FontFamily::Name(BOLD_FONT.into()), bold);
    // file-type icons: VS Code's Seti icon font (MIT), addressed by private-use codepoints
    fonts.font_data.insert("seti".into(), Arc::new(FontData::from_static(include_bytes!("../../assets/seti/seti.ttf"))));
    fonts.families.insert(FontFamily::Name(crate::code::SETI_FONT.into()), vec!["seti".into()]);
    ctx.set_fonts(fonts);
}
