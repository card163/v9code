//! Files on disk: directory listing, file icons and opening a path in the system.

use super::*;

// ---------------------------------------------------------------- files

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub dir: bool,
}

pub(super) fn copy_recursive(src: &Path, dest: &Path) -> std::io::Result<()> {
    if src.is_dir() {
        std::fs::create_dir_all(dest)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &dest.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(src, dest).map(|_| ())
    }
}

/// Hands a path to the system: opens it with its default app, or shows it in the file manager.
pub fn open_external(path: &Path, reveal: bool) {
    let mut cmd;
    if cfg!(target_os = "macos") {
        cmd = std::process::Command::new("open");
        if reveal {
            cmd.arg("-R");
        }
        cmd.arg(path);
    } else if cfg!(target_os = "windows") {
        if reveal {
            cmd = std::process::Command::new("explorer");
            cmd.arg(format!("/select,{}", path.display()));
        } else {
            cmd = std::process::Command::new("cmd");
            cmd.args(["/C", "start", ""]).arg(path);
        }
    } else {
        cmd = std::process::Command::new("xdg-open");
        cmd.arg(if reveal { path.parent().unwrap_or(path) } else { path });
    }
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
    let _ = cmd.spawn();
}

/// The Seti glyph for a file: its character in the bundled icon font and its colour, found the
/// way VS Code does: by exact file name, then by the longest dotted suffix (`d.ts` before `ts`).
pub(super) fn seti_icon(name: &str, dark: bool) -> (char, egui::Color32) {
    use crate::seti_map::{BY_EXT, BY_NAME, DEFAULT};
    let lower = name.to_lowercase();
    let find = |table: &'static [(&'static str, char, u32, u32)], key: &str| table.binary_search_by(|e| e.0.cmp(key)).ok().map(|i| (table[i].1, table[i].2, table[i].3));
    let hit = find(BY_NAME, &lower).or_else(|| {
        lower.match_indices('.').find_map(|(i, _)| find(BY_EXT, &lower[i + 1..]))
    });
    let (ch, dk, lt) = hit.unwrap_or(DEFAULT);
    let rgb = if dark { dk } else { lt };
    (ch, egui::Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8))
}

/// Paints the icon for a file of this name, centred on `c`, with the glyph VS Code's Seti theme
/// uses for that kind of file.
pub(crate) fn paint_file_icon(painter: &egui::Painter, name: &str, c: egui::Pos2, p: &Palette) {
    paint_file_icon_sized(painter, name, c, p, 16.0);
}

pub(crate) fn paint_file_icon_sized(painter: &egui::Painter, name: &str, c: egui::Pos2, p: &Palette, size: f32) {
    let (ch, color) = seti_icon(name, p.bg.r() < 128);
    painter.text(c, egui::Align2::CENTER_CENTER, ch, egui::FontId::new(size, egui::FontFamily::Name(SETI_FONT.into())), color);
}

/// Name of the font family that holds the Seti file icons.
pub const SETI_FONT: &str = "seti";

/// The entries of a folder: folders first, then files, each sorted by name without regard to case.
/// `.git` and `.DS_Store` are left out.
pub fn list_dir(dir: &Path) -> Vec<Entry> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<Entry> = read
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name == ".git" || name == ".DS_Store" {
                return None;
            }
            let path = e.path();
            let dir = path.is_dir();
            Some(Entry { name, path, dir })
        })
        .collect();
    out.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}
