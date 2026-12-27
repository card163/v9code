//! One partial file per connection. Only publish the path after the last write.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::{io::AsyncWriteExt, time::Instant};
const METHOD: &str = "v9/upload_file_chunk";
const BLOCK: usize = 512 * 1024;

#[derive(Default)]
pub(crate) struct Uploads(Option<Partial>);
struct Partial {
    file: tokio::fs::File,
    dir: tempfile::TempDir,
    name: String,
    token: String,
    size: u64,
    offset: u64,
    deadline: Instant,
}

impl Uploads {
    pub fn active(&self) -> bool {
        self.0.is_some()
    }
    pub fn deadline(&self) -> Instant {
        self.0
            .as_ref()
            .map(|p| p.deadline)
            .unwrap_or_else(Instant::now)
    }
    pub async fn handle(&mut self, line: &str) -> Option<String> {
        if !line.contains(METHOD) {
            return None;
        }
        let v: Value = serde_json::from_str(line).ok()?;
        if v["method"] != METHOD {
            return None;
        }
        let id = &v["id"];
        Some(
            match self.write(&v["params"]).await {
                Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
                Err(e) => {
                    self.0 = None;
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":e}})
                }
            }
            .to_string(),
        )
    }
    async fn write(&mut self, p: &Value) -> Result<Value, String> {
        let name = p["name"].as_str().ok_or("missing name")?;
        let token = p["token"].as_str().ok_or("missing token")?;
        let size = p["size"].as_u64().ok_or("missing size")?;
        let offset = p["offset"].as_u64().ok_or("missing offset")?;
        let data = p["data"].as_str().ok_or("missing data")?;
        if name.is_empty()
            || name.len() > 255
            || name.starts_with('.')
            || name.contains(['/', '\\', ':'])
            || name.chars().any(char::is_control)
            || token.is_empty()
            || token.len() > 64
            || size > 1 << 30
            || offset >= size
            || data.len() > BLOCK.div_ceil(3) * 4
        {
            return Err("invalid upload".into());
        }
        let bytes = STANDARD.decode(data).map_err(|e| e.to_string())?;
        if bytes.len() != BLOCK.min((size - offset) as usize) {
            return Err("invalid block length".into());
        }
        if offset == 0 {
            let base = std::env::var_os("HOME")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join(".v9")
                .join("uploads");
            tokio::fs::create_dir_all(&base)
                .await
                .map_err(|e| e.to_string())?;
            let dir = tempfile::tempdir_in(base).map_err(|e| e.to_string())?;
            let file = tokio::fs::File::create_new(dir.path().join(name))
                .await
                .map_err(|e| e.to_string())?;
            self.0 = Some(Partial {
                file,
                dir,
                name: name.into(),
                token: token.into(),
                size,
                offset,
                deadline: Instant::now(),
            });
        }
        let mut part = self.0.take().ok_or("upload expired")?;
        if part.token != token || part.offset != offset || part.size != size || part.name != name {
            return Err("unexpected file block".into());
        }
        part.file
            .write_all(&bytes)
            .await
            .map_err(|e| e.to_string())?;
        part.file.flush().await.map_err(|e| e.to_string())?;
        part.offset += bytes.len() as u64;
        part.deadline = Instant::now() + Duration::from_secs(120);
        let mut result = json!({"offset":part.offset});
        if part.offset == size {
            drop(part.file);
            let path = part.dir.keep().join(name);
            super::served(&path.to_string_lossy());
            result["path"] = json!(path);
        } else {
            self.0 = Some(part);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn large_file_round_trip_and_interruption() {
        let mut uploads = Uploads::default();
        let size = BLOCK * 21 + 13;
        let packet = |offset: usize| json!({"name":"sample.bin","size":size,"token":"a","offset":offset,"data":STANDARD.encode(vec![(offset/BLOCK) as u8; BLOCK.min(size-offset)])});
        uploads.write(&packet(0)).await.unwrap();
        let partial = uploads.0.as_ref().unwrap().dir.path().to_owned();
        assert!(uploads.write(&packet(BLOCK * 2)).await.is_err());
        assert!(!partial.exists());
        for offset in (0..size).step_by(BLOCK) {
            let line = json!({"method":METHOD,"id":1,"params":packet(offset)}).to_string();
            let reply: Value = serde_json::from_str(&uploads.handle(&line).await.unwrap()).unwrap();
            let r = &reply["result"];
            assert_eq!(r["offset"], (offset + BLOCK).min(size));
            if offset + BLOCK < size {
                assert!(r["path"].is_null());
                continue;
            }
            let path = std::path::Path::new(r["path"].as_str().unwrap());
            let bytes = std::fs::read(path).unwrap();
            assert_eq!(bytes.len(), size);
            assert!(bytes
                .iter()
                .enumerate()
                .all(|(i, b)| *b == (i / BLOCK) as u8));
            std::fs::remove_file(path).unwrap();
            std::fs::remove_dir(path.parent().unwrap()).unwrap();
        }
        assert!(!uploads.active());
    }
}
