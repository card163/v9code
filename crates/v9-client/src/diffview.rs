//! Reads a unified diff into per-file line lists the UI can colour.

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Add,
    Del,
    Context,
    Hunk,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileDiff {
    pub path: String,
    pub lines: Vec<(Kind, String)>,
    pub binary: bool,
}

/// Splits `git diff` output into files. Header lines (index, mode, ---/+++) are dropped;
/// the path comes from the `+++` line, or from `---` for a deletion.
pub fn parse_patch(patch: &str) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = Vec::new();
    let mut in_hunk = false;
    for line in patch.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            in_hunk = false;
            // "a/x b/x": the new path is the second half
            let path = rest.split_once(" b/").map(|(_, b)| b).unwrap_or(rest).to_string();
            files.push(FileDiff { path, lines: Vec::new(), binary: false });
            continue;
        }
        let Some(file) = files.last_mut() else { continue };
        if !in_hunk {
            if line.starts_with("Binary files") || line.starts_with("GIT binary patch") {
                file.binary = true;
            } else if let Some(p) = line.strip_prefix("--- a/") {
                // a deletion has no `+++ b/` path; keep the old one
                file.path = p.to_string();
            } else if let Some(p) = line.strip_prefix("+++ b/") {
                file.path = p.to_string();
            } else if let Some(p) = line.strip_prefix("rename to ") {
                file.path = p.to_string();
            } else if line.starts_with("@@") {
                in_hunk = true;
                file.lines.push((Kind::Hunk, line.to_string()));
            }
            continue;
        }
        let (kind, text) = match line.as_bytes().first() {
            Some(b'+') => (Kind::Add, &line[1..]),
            Some(b'-') => (Kind::Del, &line[1..]),
            Some(b'@') => (Kind::Hunk, line),
            Some(b'\\') => continue,
            Some(b' ') => (Kind::Context, &line[1..]),
            _ => (Kind::Context, line),
        };
        file.lines.push((kind, text.to_string()));
    }
    files
}

/// Reads `@@ -a,b +c,d @@ context`: the first old line, the first new line and the text after the
/// header (usually the enclosing function). A hunk that adds nothing starts after line `c`.
pub fn hunk_start(header: &str) -> Option<(u32, u32, String)> {
    let rest = header.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(" +")?;
    let (new, ctx) = rest.split_once(" @@")?;
    let first = |r: &str| r.split(',').next().and_then(|n| n.parse::<u32>().ok());
    let count = |r: &str| r.split_once(',').and_then(|(_, n)| n.parse::<u32>().ok()).unwrap_or(1);
    let c = first(new)?;
    let c = if count(new) == 0 { c + 1 } else { c };
    Some((first(old)?, c, ctx.trim().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_hunk_headers() {
        assert_eq!(hunk_start("@@ -376,6 +376,7 @@ enum Action {"), Some((376, 376, "enum Action {".into())));
        assert_eq!(hunk_start("@@ -1 +1,2 @@"), Some((1, 1, String::new())));
        assert_eq!(hunk_start("@@ -0,0 +1,3 @@"), Some((0, 1, String::new())));
        assert_eq!(hunk_start("@@ -4,2 +3,0 @@"), Some((4, 4, String::new())));
        assert_eq!(hunk_start("not a header"), None);
    }

    const PATCH: &str = "diff --git a/a.txt b/a.txt\nindex 1..2 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1,2 @@\n one\n+two\n\
diff --git a/gone.txt b/gone.txt\ndeleted file mode 100644\nindex 3..0\n--- a/gone.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-bye\n\
diff --git a/img.png b/img.png\nBinary files a/img.png and b/img.png differ\n\
diff --git a/old.rs b/new.rs\nsimilarity index 90%\nrename from old.rs\nrename to new.rs\n";

    #[test]
    fn splits_files_and_classifies_lines() {
        let files = parse_patch(PATCH);
        assert_eq!(files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["a.txt", "gone.txt", "img.png", "new.rs"]);
        assert_eq!(
            files[0].lines,
            vec![(Kind::Hunk, "@@ -1 +1,2 @@".into()), (Kind::Context, "one".into()), (Kind::Add, "two".into())]
        );
        assert_eq!(files[1].lines.last(), Some(&(Kind::Del, "bye".into())));
        assert!(files[2].binary && files[2].lines.is_empty());
        assert!(files[3].lines.is_empty());
    }

    #[test]
    fn lines_that_look_like_headers_inside_a_hunk_are_content() {
        let p = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@\n--- not a header\n+++ also content\n";
        let f = &parse_patch(p)[0];
        assert_eq!(f.path, "x");
        assert_eq!(f.lines[1], (Kind::Del, "-- not a header".into()));
        assert_eq!(f.lines[2], (Kind::Add, "++ also content".into()));
    }

    #[test]
    fn empty_input_is_no_files() {
        assert!(parse_patch("").is_empty());
    }
}
