//! Finding the fonts a "font family" setting names, as VS Code's `editor.fontFamily` does:
//! a comma separated list, quotes allowed, generic names (`monospace`) skipped.
//! A font is found by the name of its file (`JetBrains Mono` → `JetBrainsMono-Regular.ttf`) in the
//! system's and the user's font folders; there is no other way to look a family up without
//! reading every font file.

use std::path::{Path, PathBuf};

/// The names in a family list, without quotes and without the generic ones.
pub fn family_names(list: &str) -> Vec<String> {
    const GENERIC: &[&str] = &["monospace", "serif", "sans-serif", "cursive", "fantasy", "system-ui", "ui-monospace"];
    list.split(',')
        .map(|n| n.trim().trim_matches(|c| c == '\'' || c == '"').trim().to_string())
        .filter(|n| !n.is_empty() && !GENERIC.contains(&n.to_lowercase().as_str()))
        .collect()
}

/// Lower case letters and digits only: `JetBrains Mono`, `jetbrains-mono` and `JetBrainsMono` agree.
fn key(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Files whose name differs from the family's: (family key, file name key).
const ALIASES: &[(&str, &str)] = &[
    ("consolas", "consola"),
    ("couriernew", "cour"),
    ("lucidaconsole", "lucon"),
    ("sfmono", "sfnsmono"),
    ("segoeui", "segoeui"),
    ("microsoftyahei", "msyh"),
    ("andalemono", "andalemono"),
];

/// Where fonts are kept.
pub fn font_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = vec!["/System/Library/Fonts".into(), "/Library/Fonts".into(), "/usr/share/fonts".into(), "/usr/local/share/fonts".into(), "C:\\Windows\\Fonts".into()];
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from) {
        dirs.push(home.join("Library/Fonts"));
        dirs.push(home.join(".fonts"));
        dirs.push(home.join(".local/share/fonts"));
        dirs.push(home.join("AppData/Local/Microsoft/Windows/Fonts"));
    }
    dirs
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    for entry in read.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth < 4 {
                walk(&path, depth + 1, out);
            }
        } else if path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_lowercase().as_str(), "ttf" | "otf" | "ttc")) {
            out.push(path);
        }
    }
}

/// How well a file name (as a key) is the regular face of the family (as a key): lower is
/// better, `None` is no match (another family, or bold, italic, light...).
fn rank(file: &str, family: &str) -> Option<u8> {
    let rest = file.strip_prefix(family)?;
    match rest {
        "" => Some(0),
        "regular" | "book" | "roman" => Some(1),
        "wght" | "vf" | "variable" | "regularwght" => Some(2),
        _ => None,
    }
}

/// The best file among `files` for the family `name`.
pub fn pick(files: &[PathBuf], name: &str) -> Option<PathBuf> {
    let wanted = key(name);
    if wanted.is_empty() {
        return None;
    }
    let alias = ALIASES.iter().find(|(f, _)| *f == wanted).map(|(_, a)| *a);
    files
        .iter()
        .filter_map(|path| {
            let stem = key(path.file_stem()?.to_str()?);
            let r = rank(&stem, &wanted).or_else(|| alias.and_then(|a| (stem == a).then_some(0)))?;
            Some((r, stem.len(), path))
        })
        .min_by_key(|(r, len, _)| (*r, *len))
        .map(|(.., path)| path.clone())
}

/// The font files for a family list, in order, and the names none was found for.
pub fn resolve(list: &str) -> (Vec<PathBuf>, Vec<String>) {
    let names = family_names(list);
    if names.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut files = Vec::new();
    for dir in font_dirs() {
        walk(&dir, 0, &mut files);
    }
    let (mut found, mut missing) = (Vec::new(), Vec::new());
    for name in names {
        match pick(&files, &name) {
            Some(path) if !found.contains(&path) => found.push(path),
            Some(_) => {}
            None => missing.push(name),
        }
    }
    (found, missing)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(|n| PathBuf::from(format!("/fonts/{n}"))).collect()
    }

    #[test]
    fn names_are_split_unquoted_and_generics_dropped() {
        assert_eq!(family_names("JetBrains Mono, Consolas, 'Courier New', monospace"), ["JetBrains Mono", "Consolas", "Courier New"]);
        assert_eq!(family_names("\"Fira Code\" ,, serif"), ["Fira Code"]);
        assert!(family_names("  ").is_empty());
    }

    #[test]
    fn the_regular_face_of_the_family_is_picked() {
        let all = files(&["JetBrainsMono-Bold.ttf", "JetBrainsMono-Regular.ttf", "JetBrainsMonoNL-Regular.ttf", "JetBrainsMono-Italic.ttf", "Menlo.ttc", "cour.ttf", "consola.ttf", "FiraCode-VF.ttf"]);
        let name = |n: &str| pick(&all, n).map(|p| p.file_name().unwrap().to_str().unwrap().to_string());
        assert_eq!(name("JetBrains Mono").as_deref(), Some("JetBrainsMono-Regular.ttf"));
        assert_eq!(name("Menlo").as_deref(), Some("Menlo.ttc"));
        assert_eq!(name("Courier New").as_deref(), Some("cour.ttf"));
        assert_eq!(name("Consolas").as_deref(), Some("consola.ttf"));
        assert_eq!(name("fira code").as_deref(), Some("FiraCode-VF.ttf"));
        assert_eq!(name("Nonexistent"), None);
        assert_eq!(name("JetBrains"), None);
    }

    #[test]
    fn line_height_follows_the_size_unless_set() {
        use crate::code::line_for;
        assert_eq!(line_for(14.0, 0.0), if cfg!(target_os = "macos") { 21.0 } else { 19.0 });
        assert_eq!(line_for(20.0, 0.0), if cfg!(target_os = "macos") { 30.0 } else { 27.0 });
        assert_eq!(line_for(14.0, 24.0), 24.0);
    }

    #[test]
    fn old_state_files_get_the_default_font() {
        let o: crate::model::EditorOpts = serde_json::from_str(r#"{"minimap":false}"#).unwrap();
        assert!(!o.minimap && o.font_size == 14.0 && o.line_height == 0.0);
        assert_eq!(crate::model::EditorOpts::default().font_size, crate::code::DEFAULT_FONT_SIZE);
    }
}
