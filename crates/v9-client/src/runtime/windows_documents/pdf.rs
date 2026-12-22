use super::ResultDoc;
use serde_json::Value;
use std::{path::Path, process::Stdio, time::Duration};
use tempfile::TempDir;
use tokio::process::Command;

pub(super) async fn generate(text: &str) -> Result<TempDir, String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let html = dir.path().join("document.html");
    let escaped = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let body = format!(
        r#"<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'"><style>@page{{size:A4;margin:18mm}}body{{margin:0;white-space:pre-wrap;overflow-wrap:anywhere;font:13pt/1.5 sans-serif}}</style><body>{escaped}</body>"#
    );
    tokio::fs::write(&html, body)
        .await
        .map_err(|e| e.to_string())?;
    let output = dir.path().join("output.pdf");
    let mut cmd = Command::new(crate::devices::chromium_executable()?);
    // All arguments and output filenames are fixed. The supplied text is escaped, never executed.
    cmd.current_dir(dir.path())
        .args([
            "--headless=new",
            "--disable-gpu",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--no-pdf-header-footer",
        ])
        .arg(format!("--print-to-pdf={}", output.display()))
        .arg(format!(
            "--user-data-dir={}",
            dir.path().join("profile").display()
        ))
        .arg(file_url(&html))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let done = tokio::time::timeout(Duration::from_secs(60), cmd.output())
        .await
        .map_err(|_| "PDF generation timed out")?
        .map_err(|e| e.to_string())?;
    if !done.status.success() || !output.is_file() {
        // what Chromium said, so a failure can be told apart (a bad flag, a missing file, a sandbox)
        let said = String::from_utf8_lossy(&done.stderr);
        let said: String = said.trim().chars().rev().take(600).collect::<Vec<_>>().into_iter().rev().collect();
        return Err(format!("Chromium could not generate the PDF ({}; output written: {}): {said}", done.status, output.is_file()));
    }
    Ok(dir)
}

/// `file:///C:/dir/document.html`: a local path as the URL the browser is given.
fn file_url(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let encoded: String = text
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b':' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    format!("file://{}{encoded}", if encoded.starts_with('/') { "" } else { "/" })
}

fn valid_bounds(doc: &lopdf::Document, id: lopdf::ObjectId) -> ResultDoc<()> {
    let mut node = doc.get_dictionary(id)?;
    for _ in 0..64 {
        if let Ok(bounds) = node.get_deref(b"MediaBox", doc) {
            let values = bounds
                .as_array()?
                .iter()
                .map(|v| doc.dereference(v)?.1.as_float())
                .collect::<lopdf::Result<Vec<_>>>()?;
            if values.len() == 4
                && values.iter().all(|n| n.is_finite())
                && values[2] > values[0]
                && values[3] > values[1]
            {
                return Ok(());
            }
            break;
        }
        node = node.get_deref(b"Parent", doc)?.as_dict()?;
    }
    Err("Invalid PDF page bounds".into())
}

pub(super) fn inspect(path: &Path, a: &Value, generated: Option<TempDir>) -> ResultDoc<String> {
    let src = generated.as_ref().map(|d| d.path().join("output.pdf"));
    let file = src.as_deref().unwrap_or(path);
    let doc = lopdf::Document::load(file)?;
    if doc.is_encrypted() {
        return Err("Encrypted PDF".into());
    }
    let pages = doc.get_pages();
    if pages.is_empty() {
        return Err("Empty PDF".into());
    }
    let selected = match a.get("page") {
        None => None,
        Some(v) => Some(
            v.as_u64()
                .filter(|n| *n > 0 && *n <= pages.len() as u64)
                .ok_or("Page out of range")? as u32,
        ),
    };
    let mut text = format!("{} pages", pages.len());
    for (num, id) in pages {
        valid_bounds(&doc, id)?;
        if a["action"] == "read" && selected.is_none_or(|n| n == num) && text.len() < 512000 {
            let page = doc.extract_text(&[num])?;
            text.push_str(&format!("\n[{num}] {page}"));
        }
    }
    if let Some(src) = src {
        let mut tmp = tempfile::NamedTempFile::new_in(path.parent().ok_or("Missing directory")?)?;
        std::io::copy(&mut std::fs::File::open(src)?, tmp.as_file_mut())?;
        tmp.persist_noclobber(path)?;
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_paths_become_file_urls() {
        assert_eq!(file_url(Path::new("C:\\Users\\a b\\x.html")), "file:///C:/Users/a%20b/x.html");
        assert_eq!(file_url(Path::new("/tmp/x y.html")), "file:///tmp/x%20y.html");
    }
}
