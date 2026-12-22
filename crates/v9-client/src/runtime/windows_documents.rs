//! Windows document tools. Also compiled by tests on other hosts.
mod docx;
mod pdf;
use serde_json::{json, Value};
use std::{fs, io::Write, path::Path};
use tempfile::NamedTempFile;

type ResultDoc<T> = Result<T, Box<dyn std::error::Error>>;

pub(super) async fn run(tool: &str, args: Value, root: &Path) -> Result<Value, String> {
    let name = args["path"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("Missing path")?;
    let path = crate::local::resolve_in(root, &root.join(name).to_string_lossy())?;
    if path.is_symlink() || (path.exists() && !path.is_file()) {
        return Err("Expected a regular file".into());
    }
    let action = args["action"].as_str().ok_or("Missing action")?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if action == "create" && path.exists() {
        return Err("File already exists".into());
    }
    if action != "create" && path.metadata().map_err(|e| e.to_string())?.len() > 64_000_000 {
        return Err("File exceeds 64 MB".into());
    }
    let generated = match (tool, ext.as_str()) {
        ("pdf", "pdf") if action == "create" => Some(
            pdf::generate(
                args["text"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or("Missing text")?,
            )
            .await?,
        ),
        ("pdf", "pdf") if matches!(action, "read" | "verify") => None,
        ("documents", "docx" | "rtf" | "txt" | "md")
            if matches!(action, "create" | "read" | "append" | "replace") =>
        {
            None
        }
        _ => return Err("Unsupported tool, action or file extension".into()),
    };
    let is_pdf = tool == "pdf";
    tokio::task::spawn_blocking(move || {
        let result = if is_pdf {
            pdf::inspect(&path, &args, generated)
        } else {
            document(&path, &ext, &args)
        };
        let mut text = result.map_err(|e| e.to_string())?;
        if text.len() > 512000 {
            text.truncate(text.floor_char_boundary(512000));
            text.push_str("\n[truncated]");
        }
        Ok(json!({"text":text}))
    })
    .await
    .map_err(|e| format!("Document processing failed: {e}"))?
}

fn document(path: &Path, ext: &str, a: &Value) -> ResultDoc<String> {
    let action = a["action"].as_str().unwrap();
    let mut xml = None;
    let old = if action == "create" {
        String::new()
    } else {
        match ext {
            "docx" => {
                let source = docx::load(path)?;
                let body = docx::text(&source)?;
                xml = Some(source);
                body
            }
            "rtf" => rtf_parser_tt::RtfDocument::from_bytes(&fs::read(path)?)
                .map_err(|e| format!("Invalid RTF: {e}"))?
                .get_text(),
            _ => fs::read_to_string(path)?,
        }
    };
    if action == "read" {
        return Ok(old);
    }
    let input = a["text"].as_str().ok_or("Missing text")?;
    let range = if action == "replace" {
        let find = a["find"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("Missing find")?;
        let start = old.find(find).ok_or("Text not found")?;
        start..start + find.len()
    } else {
        old.len()..old.len()
    };
    let mut tmp = NamedTempFile::new_in(path.parent().ok_or("Missing directory")?)?;
    if ext == "docx" {
        docx::write(path, tmp.as_file_mut(), xml.as_deref(), range, input)?;
    } else {
        let mut body = old;
        body.replace_range(range, input);
        if ext == "rtf" {
            body = rtf(&body)
        }
        tmp.write_all(body.as_bytes())?;
    }
    tmp.as_file().sync_all()?;
    if action == "create" {
        tmp.persist_noclobber(path)?;
    } else {
        if path.metadata()?.permissions().readonly() {
            return Err("File is read-only".into());
        }
        tmp.persist(path)?;
    }
    Ok(format!("Saved {}", path.display()))
}

fn rtf(text: &str) -> String {
    use std::fmt::Write;
    let mut out = String::from(r"{\rtf1\ansi\uc1 ");
    for c in text.replace("\r\n", "\n").encode_utf16() {
        match c {
            10 | 13 => out.push_str(r"\par "),
            9 => out.push_str(r"\tab "),
            92 | 123 | 125 => {
                out.push('\\');
                out.push(c as u8 as char);
            }
            32..=126 => out.push(c as u8 as char),
            _ => write!(out, r"\u{}?", c as i16).unwrap(),
        }
    }
    out.push('}');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn documents_roundtrip() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        for ext in ["txt", "md", "docx", "rtf"] {
            let name = format!("中文 文档.{ext}");
            let call = |mut a: Value| {
                a["path"] = json!(name);
                run("documents", a, &root)
            };
            let create = json!({"action":"create","text":"你好 V9 & <标签> {test}\nV9"});
            call(create.clone()).await.unwrap();
            assert!(call(create).await.is_err());
            call(json!({"action":"replace","find":"V9","text":"世界"}))
                .await
                .unwrap();
            call(json!({"action":"append","text":"!"})).await.unwrap();
            assert!(
                call(json!({"action":"replace","find":"missing","text":"x"}))
                    .await
                    .is_err()
            );
            let result = call(json!({"action":"read"})).await.unwrap();
            assert_eq!(result["text"], "你好 世界 & <标签> {test}\nV9!", "{ext}");
        }
        assert!(run(
            "documents",
            json!({"path":"../outside.txt","action":"create","text":"x"}),
            &root
        )
        .await
        .is_err());
        assert!(run(
            "computer",
            json!({"path":"test.txt","action":"read"}),
            &root
        )
        .await
        .is_err());
    }
    #[tokio::test]
    #[cfg_attr(not(windows), ignore = "requires Chromium")]
    async fn pdf_roundtrip() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let call = |mut a: Value| {
            a["path"] = json!("中文 文档.pdf");
            run("pdf", a, &root)
        };
        let create = json!({"action":"create","text":format!("你好 V9 <script>\n{}","second page\n".repeat(95))});
        call(create.clone()).await.unwrap();
        assert!(call(create).await.is_err());
        let result = call(json!({"action":"read","page":1})).await.unwrap();
        let s = result["text"].as_str().unwrap();
        assert!(
            s.contains("你好") && s.contains("<script>") && !s.contains("[2]"),
            "{s}"
        );
        assert!(call(json!({"action":"read","page":999})).await.is_err());
        let verified = call(json!({"action":"verify"})).await.unwrap();
        assert!(!verified["text"].as_str().unwrap().starts_with("1 pages"));
        fs::write(root.join("中文 文档.pdf"), b"invalid").unwrap();
        assert!(call(json!({"action":"verify"})).await.is_err());
    }
}
