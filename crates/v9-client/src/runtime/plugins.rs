use serde_json::{json, Value};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command};

pub(super) async fn run(tool: &str, mut args: Value, root: &Path) -> Result<Value, String> {
    if !args.is_object() {
        return Err("Expected plugin arguments".into());
    }
    args["tool"] = json!(tool);
    if tool == "computer" {
        let answer = rfd::AsyncMessageDialog::new()
            .set_title("V9 · Mac")
            .set_description(format!("{}\n{}", crate::i18n::tr("Control Mac apps"), args))
            .set_buttons(rfd::MessageButtons::OkCancel)
            .show()
            .await;
        if answer != rfd::MessageDialogResult::Ok {
            return Err("Computer action cancelled".into());
        }
    } else {
        let path = args["path"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("Missing path")?;
        let path = crate::local::resolve_in(root, &root.join(path).to_string_lossy())?;
        if path.is_symlink() || (path.exists() && !path.is_file()) {
            return Err("Expected a regular file".into());
        }
        args["path"] = json!(path);
    }
    let result = tokio::time::timeout(Duration::from_secs(90), async {
        let mut child = Command::new(crate::mac_helper()?)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(args.to_string().as_bytes())
            .await?;
        child.wait_with_output().await
    })
    .await
    .map_err(|_| "Plugin timed out")?
    .map_err(|e| format!("{tool} helper: {e}"))?;
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).into_owned());
    }
    let mut text = String::from_utf8_lossy(&result.stdout).into_owned();
    if text.len() > 512_000 {
        text.truncate(text.floor_char_boundary(512_000));
        text.push_str("\n[truncated]");
    }
    Ok(json!({"text":text}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn plugin_roundtrip() {
        let root = std::env::temp_dir().join(format!("v9-plugins-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let call = |tool, args| run(tool, args, &root);
        assert!(call(
            "documents",
            json!({"action":"read","path":"../outside.txt"})
        )
        .await
        .is_err());
        for (tool, path) in [("documents", "test.docx"), ("pdf", "test.pdf")] {
            let create = json!({"action":"create","path":path,"text":"你好 V9"});
            call(tool, create.clone()).await.unwrap();
            assert!(call(tool, create).await.is_err());
            if tool == "documents" {
                call(
                    tool,
                    json!({"action":"replace","path":path,"find":"V9","text":"世界"}),
                )
                .await
                .unwrap();
            } else {
                call(tool, json!({"action":"verify","path":path}))
                    .await
                    .unwrap();
            }
            let result = call(tool, json!({"action":"read","path":path}))
                .await
                .unwrap();
            let expected = if tool == "documents" {
                "世界"
            } else {
                "你好"
            };
            assert!(result["text"].as_str().unwrap().contains(expected));
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
