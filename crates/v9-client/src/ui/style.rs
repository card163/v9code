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

trait FromStaticIndex {
    fn from_static_index(data: &'static [u8], index: u32) -> FontData;
}

impl FromStaticIndex for FontData {
    fn from_static_index(data: &'static [u8], index: u32) -> FontData {
        let mut d = FontData::from_static(data);
        d.index = index;
        d
    }
}

/// The index of the face with this PostScript name in a font collection (`.ttc`), if it is in there.
pub(crate) fn ttc_face_index(data: &[u8], wanted: &str) -> Option<u32> {
    let be32 = |at: usize| data.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let be16 = |at: usize| data.get(at..at + 2).map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])));
    if data.get(..4)? != b"ttcf" {
        return None;
    }
    for face in 0..be32(8)? {
        let font = be32(12 + 4 * face)?;
        for table in 0..be16(font + 4)? {
            let record = font + 12 + 16 * table;
            if data.get(record..record + 4)? != b"name" {
                continue;
            }
            let names = be32(record + 8)?;
            let (count, strings) = (be16(names + 2)?, be16(names + 4)?);
            for n in 0..count {
                let entry = names + 6 + 12 * n;
                if be16(entry + 6)? != 6 {
                    continue; // 6: the PostScript name
                }
                let (len, at) = (be16(entry + 8)?, be16(entry + 10)?);
                let raw = data.get(names + strings + at..names + strings + at + len)?;
                let name: String = if be16(entry)? == 3 || be16(entry)? == 0 {
                    String::from_utf16_lossy(&raw.chunks(2).filter(|c| c.len() == 2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect::<Vec<_>>())
                } else {
                    raw.iter().map(|&b| char::from(b)).collect()
                };
                if name == wanted {
                    return Some(face as u32);
                }
            }
        }
    }
    None
}

/// PingFang SC, the system's face for Chinese: its collection (read once, kept for the life of the app, as it is
/// large) with the indexes of Regular and Semibold. Since macOS 26 the file is not in `/System/Library/Fonts` but
/// under the font assets.
fn pingfang() -> Option<(&'static [u8], u32, u32)> {
    static FACE: std::sync::OnceLock<Option<(&'static [u8], u32, u32)>> = std::sync::OnceLock::new();
    *FACE.get_or_init(|| {
        let mut places = vec![std::path::PathBuf::from("/System/Library/Fonts/PingFang.ttc")];
        if let Ok(kinds) = std::fs::read_dir("/System/Library/AssetsV2") {
            for kind in kinds.flatten().filter(|k| k.file_name().to_string_lossy().starts_with("com_apple_MobileAsset_Font")) {
                if let Ok(assets) = std::fs::read_dir(kind.path()) {
                    places.extend(assets.flatten().map(|a| a.path().join("AssetData/PingFang.ttc")));
                }
            }
        }
        places.into_iter().find_map(|path| {
            let data: &'static [u8] = Box::leak(std::fs::read(path).ok()?.into_boxed_slice());
            Some((data, ttc_face_index(data, "PingFangSC-Regular")?, ttc_face_index(data, "PingFangSC-Semibold")?))
        })
    })
}

/// egui ships no CJK glyphs; borrow a system font, behind the Latin ones, when there is one.
pub fn install_fonts(ctx: &egui::Context) {
    install_fonts_with(ctx, "");
}

/// [`install_fonts`] with the editor's font family list (empty: the default monospace font).
/// Returns the names that no font file was found for.
pub fn install_fonts_with(ctx: &egui::Context, editor_family: &str) -> Vec<String> {
    // (path, collection index, downward shift as a fraction of the font size): some CJK faces
    // sit high next to the Latin font and are nudged onto the same baseline.
    const FACES: &[(&str, u32, f32)] = &[
        ("/System/Library/Fonts/PingFang.ttc", 0, 0.0),
        ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0, 0.25),
        ("/System/Library/Fonts/STHeiti Light.ttc", 0, 0.25),
        ("C:\\Windows\\Fonts\\msyh.ttc", 0, 0.0),
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 2, 0.0),
    ];
    let pingfang = pingfang();
    let cjk = pingfang.map(|(data, regular, _)| FontData::from_static_index(data, regular)).or_else(|| FACES.iter().find_map(|(path, index, shift)| {
        let mut d = FontData::from_owned(std::fs::read(path).ok()?);
        d.index = *index;
        d.tweak.y_offset_factor = *shift;
        Some(d)
    }));
    // the bold weight of the same faces, for **bold** text: egui has no synthetic bold
    const BOLD_FACES: &[(&str, u32, f32)] = &[
        // faces of Hiragino Sans GB.ttc: 0 W3, 1 the interface W3 (not bold), 2 W6, 3 the interface W6
        ("/System/Library/Fonts/Hiragino Sans GB.ttc", 2, 0.25),
        // STHeiti Medium.ttc: 0 is the Traditional Chinese face, 1 the Simplified one
        ("/System/Library/Fonts/STHeiti Medium.ttc", 1, 0.25),
        ("C:\\Windows\\Fonts\\msyhbd.ttc", 0, 0.0),
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc", 2, 0.0),
    ];
    let cjk_bold = pingfang.map(|(data, _, semibold)| FontData::from_static_index(data, semibold)).or_else(|| BOLD_FACES.iter().find_map(|(path, index, shift)| {
        let mut d = FontData::from_owned(std::fs::read(path).ok()?);
        d.index = *index;
        d.tweak.y_offset_factor = *shift;
        Some(d)
    }));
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
    // the editor's own font: the faces named in the setting that exist, then the monospace ones
    let (files, missing) = crate::code::resolve(editor_family);
    let mut editor_faces: Vec<String> = Vec::new();
    for (i, path) in files.iter().enumerate() {
        if let Ok(data) = std::fs::read(path) {
            let name = format!("editor-font-{i}");
            fonts.font_data.insert(name.clone(), Arc::new(FontData::from_owned(data)));
            editor_faces.push(name);
        }
    }
    crate::code::set_custom_family(!editor_faces.is_empty());
    if !editor_faces.is_empty() {
        editor_faces.extend(fonts.families.get(&FontFamily::Monospace).cloned().unwrap_or_default());
        fonts.families.insert(FontFamily::Name(crate::code::EDITOR_FAMILY.into()), editor_faces);
    }
    ctx.set_fonts(fonts);
    missing
}

#[cfg(test)]
mod font_tests {
    use super::ttc_face_index;

    /// A collection of two faces, each with one name table holding its PostScript name.
    fn collection(names: &[&str]) -> Vec<u8> {
        let mut out = b"ttcf".to_vec();
        out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        out.extend_from_slice(&(names.len() as u32).to_be_bytes());
        let header = 12 + 4 * names.len();
        let one = 12 + 16 + 6 + 12; // an sfnt header, a table record, a name table's header and one record
        for i in 0..names.len() {
            out.extend_from_slice(&((header + i * (one + 64)) as u32).to_be_bytes());
        }
        for name in names {
            let utf16: Vec<u8> = name.encode_utf16().flat_map(u16::to_be_bytes).collect();
            let start = out.len();
            out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
            out.extend_from_slice(&1u16.to_be_bytes());
            out.extend_from_slice(&[0; 6]);
            out.extend_from_slice(b"name");
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&((start + 28) as u32).to_be_bytes());
            out.extend_from_slice(&((18 + utf16.len()) as u32).to_be_bytes());
            out.extend_from_slice(&0u16.to_be_bytes()); // format
            out.extend_from_slice(&1u16.to_be_bytes()); // one record
            out.extend_from_slice(&18u16.to_be_bytes()); // where the strings start
            for v in [3u16, 1, 0x409, 6, utf16.len() as u16, 0] {
                out.extend_from_slice(&v.to_be_bytes());
            }
            out.extend_from_slice(&utf16);
            out.resize(start + one + 64, 0);
        }
        out
    }

    #[test]
    fn a_face_of_a_collection_is_found_by_its_postscript_name() {
        let data = collection(&["PingFangSC-Regular", "PingFangSC-Semibold"]);
        assert_eq!(ttc_face_index(&data, "PingFangSC-Regular"), Some(0));
        assert_eq!(ttc_face_index(&data, "PingFangSC-Semibold"), Some(1));
        assert_eq!(ttc_face_index(&data, "PingFangSC-Light"), None);
        assert_eq!(ttc_face_index(b"not a collection", "x"), None);
        assert_eq!(ttc_face_index(&data[..40], "PingFangSC-Semibold"), None);
    }

    /// Where the system has PingFang, its Regular and Semibold are two faces of the collection.
    #[test]
    fn the_system_pingfang_is_found_when_there_is_one() {
        if let Some((data, regular, semibold)) = super::pingfang() {
            assert_ne!(regular, semibold);
            assert_eq!(ttc_face_index(data, "PingFangSC-Regular"), Some(regular));
            assert_eq!(ttc_face_index(data, "PingFangSC-Semibold"), Some(semibold));
            eprintln!("PingFang SC: regular {regular}, semibold {semibold}");
        }
    }
}
