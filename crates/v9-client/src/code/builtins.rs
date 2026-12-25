//! What the language itself offers: the functions and methods of the standard library, with their
//! signature and a line on what they do, for the card that shows when the pointer rests on a name
//! that nothing in the project declares (`is_array`, `array_map`, `arr.map`, `len`, `println!`).
//!
//! The tables are text files in `assets/builtins`, one per language, a line each:
//! `name¦signature¦what it does`. `@Math.max` is reached through the name of its owner; `Array.map`
//! is a method of a value of that type, which this does not know (it lists every owner that has the
//! name). A macro keeps its `!` (`println!`). No `egui`.

use std::collections::HashMap;
use std::sync::OnceLock;

use super::*;

#[derive(Debug, PartialEq)]
pub(super) struct Builtin {
    /// As written: `is_array`, `Vec::push`, `os.path.join`.
    pub display: &'static str,
    pub name: &'static str,
    /// What it belongs to (`Vec`, `os.path`); empty for a function of its own.
    pub owner: &'static str,
    /// Reached through the name of the owner (`Math.max`), not through a value.
    pub namespace: bool,
    pub signature: &'static str,
    pub doc: &'static str,
}

impl Builtin {
    /// The last name of the owner: `path` for `os.path`.
    fn owner_key(&self) -> &'static str {
        self.owner.rsplit(['.', ':']).next().unwrap_or("")
    }
}

type Table = HashMap<&'static str, Vec<Builtin>>;

fn parse(text: &'static str) -> Table {
    let mut map: Table = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut f = line.splitn(3, '¦');
        let (Some(head), Some(signature), Some(doc)) = (f.next(), f.next(), f.next()) else { continue };
        let (namespace, display) = match head.strip_prefix('@') {
            Some(r) => (true, r),
            None => (false, head),
        };
        // the owner is what stands before the last `.` or `::`
        let cut = [display.rfind("::").map(|i| (i, 2)), display.rfind('.').map(|i| (i, 1))].into_iter().flatten().max_by_key(|c| c.0);
        let (owner, name) = match cut {
            Some((i, n)) => (&display[..i], &display[i + n..]),
            None => ("", display),
        };
        map.entry(name).or_default().push(Builtin { display, name, owner, namespace, signature, doc });
    }
    map
}

pub(super) fn tables() -> &'static HashMap<&'static str, Table> {
    static T: OnceLock<HashMap<&'static str, Table>> = OnceLock::new();
    T.get_or_init(|| {
        [
            ("php", include_str!("../../assets/builtins/php.txt")),
            ("js", include_str!("../../assets/builtins/js.txt")),
            ("py", include_str!("../../assets/builtins/py.txt")),
            ("rs", include_str!("../../assets/builtins/rs.txt")),
            ("java", include_str!("../../assets/builtins/java.txt")),
            ("go", include_str!("../../assets/builtins/go.txt")),
            ("c", include_str!("../../assets/builtins/c.txt")),
        ]
        .into_iter()
        .map(|(id, text)| (id, parse(text)))
        .collect()
    })
}

/// The table a file's words are looked up in.
fn lang_id(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_string_lossy().to_lowercase();
    Some(match ext.as_str() {
        "php" | "phtml" | "php5" | "php7" => "php",
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" => "js",
        "py" => "py",
        "rs" => "rs",
        "java" => "java",
        "go" => "go",
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" => "c",
        _ => return None,
    })
}

/// How many entries a card lists when several owners have the name.
const MOST: usize = 3;

/// The standard-library entries for the word at byte `at`, the best first; `None` when it is not a name
/// the language offers (a variable, something in a string or a comment, a method of a value whose
/// owner is a namespace, like `foo.max`).
pub(super) fn builtin_at(h: &Here, at: usize, kind: Option<Kind>) -> Option<Vec<&'static Builtin>> {
    let id = lang_id(h.path)?;
    if matches!(kind, Some(Kind::Comment | Kind::Str | Kind::Regex | Kind::Number | Kind::Html)) {
        return None;
    }
    let text = h.text;
    let (s, e) = word_at(text, at)?;
    let word = &text[s..e];
    if word.starts_with('$') || word.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    let key = if id == "rs" && text[e..].starts_with('!') { format!("{word}!") } else { word.to_string() };
    let entries = tables().get(id)?.get(key.as_str())?;
    let items: Vec<&'static Builtin> = match access_before(text, s, h.lang) {
        Access::Member(op) | Access::Static(op) => {
            let (rs, re) = ident_before(text, skip_ws_back(text, op));
            let receiver = text[rs..re].trim_start_matches('$');
            // `Math.max`, `fmt.Println`: the receiver is the owner itself. Otherwise it is a value of a type this does not know
            let by_name: Vec<_> = entries.iter().filter(|b| b.namespace && b.owner_key() == receiver).collect();
            if by_name.is_empty() {
                entries.iter().filter(|b| !b.namespace && !b.owner.is_empty()).collect()
            } else {
                by_name
            }
        }
        _ => entries.iter().filter(|b| b.owner.is_empty()).collect(),
    };
    (!items.is_empty()).then(|| items.into_iter().take(MOST).collect())
}
