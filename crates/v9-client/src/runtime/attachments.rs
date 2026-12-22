//! Files attached to a message. The window puts one line `MARK<path>` per file into the prompt; here, where
//! the connection is, each is sent to the agent's computer (`v9/upload_file`) and replaced by where it
//! landed. A proxy that cannot take it (an older one, a file over the limit) gets the text instead.

use super::*;

/// Starts a line of the prompt that names an attached file.
pub const MARK: &str = "\u{1}file:";

/// The largest file sent as it is; the proxy takes the same.
const MAX_UPLOAD: u64 = 10 << 20;

pub fn mark(path: &std::path::Path) -> String {
    format!("{MARK}{}", path.display())
}

/// The text of the prompt with each file line turned into what the agent can use.
pub(super) async fn resolve(client: &AcpClient, text: String) -> String {
    if !text.contains(MARK) {
        return text;
    }
    let mut out = Vec::new();
    for line in text.lines() {
        match line.strip_prefix(MARK) {
            Some(path) => out.push(describe(client, std::path::Path::new(path)).await),
            None => out.push(line.to_string()),
        }
    }
    out.join("\n")
}

/// Removes the file lines, for places that show or log the prompt.
pub fn strip(text: &str) -> String {
    text.lines().filter(|l| !l.starts_with(MARK)).collect::<Vec<_>>().join("\n")
}

/// The text as the conversation shows it: each file line is just the file's name.
pub fn display(text: &str) -> String {
    text.lines()
        .map(|l| match l.strip_prefix(MARK) {
            Some(p) => std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            None => l.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

async fn describe(client: &AcpClient, path: &std::path::Path) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match upload(client, path, &name).await {
        Ok(r) => {
            let mut s = format!("[Attached file: {name}]\nSaved on this machine at: {}", r["path"].as_str().unwrap_or(""));
            if let Some(t) = r["text_path"].as_str() {
                s.push_str(&format!("\nPlain-text copy (read this one): {t}"));
            }
            s
        }
        Err(_) => match crate::doctext::kind(path).map(|k| (k, crate::doctext::extract(path))) {
            Some((kind, Ok(body))) => crate::doctext::block(&name, kind, &body),
            Some((_, Err(e))) => format!("[Attached file: {name} could not be read: {e}]"),
            None => format!("[Attached file: {name}]"),
        },
    }
}

async fn upload(client: &AcpClient, path: &std::path::Path, name: &str) -> Result<Value, String> {
    let meta = tokio::fs::metadata(path).await.map_err(|e| e.to_string())?;
    if meta.len() > MAX_UPLOAD {
        return Err("too large to send".into());
    }
    let bytes = tokio::fs::read(path).await.map_err(|e| e.to_string())?;
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    client.request("v9/upload_file", json!({"name": name, "data": data})).await.map_err(|e| e.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_lines_show_as_names_and_never_reach_a_title() {
        let text = format!("look\n{}\n{}", mark(std::path::Path::new("/a/b/x.xlsx")), mark(std::path::Path::new("/c/y.docx")));
        assert_eq!(display(&text), "look\nx.xlsx\ny.docx");
        assert_eq!(strip(&text), "look");
    }
}
