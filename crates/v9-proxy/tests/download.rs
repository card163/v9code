use serde_json::{json, Value};
use v9_proxy::files;

#[tokio::test]
async fn download_preserves_metadata_and_padding_across_chunks() {
    let name = format!("v9-下载-{}.txt", std::process::id());
    let path = std::env::temp_dir().join(&name);
    let id = json!("fetch\"1");
    let data = "abc".repeat(16384) + "x";
    std::fs::write(&path, &data).unwrap();
    let reply = files::read(id.clone(), path.to_string_lossy().into_owned()).await;
    std::fs::remove_file(path).unwrap();
    let response: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(response["id"], id);
    assert_eq!(response["result"]["name"], name);
    assert_eq!(response["result"]["size"], data.len());
    assert_eq!(response["result"]["data"], "YWJj".repeat(16384) + "eA==");
}

#[tokio::test]
async fn an_uploaded_workbook_gets_a_text_copy() {
    use serde_json::{json, Value};
    let dir = std::env::temp_dir().join(format!("v9-up-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("HOME", &dir);
    let sheet = dir.join("s.xlsx");
    let mut book = umya_spreadsheet::new_file();
    book.get_sheet_mut(&0).unwrap().get_cell_mut("A1").set_value("hello");
    umya_spreadsheet::writer::xlsx::write(&book, &sheet).unwrap();
    let bytes = std::fs::read(&sheet).unwrap();
    let mut data = String::new();
    {
        use std::fmt::Write;
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        for c in bytes.chunks(3) {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            let _ = write!(data, "{}{}{}{}", T[(n >> 18) as usize & 63] as char, T[(n >> 12) as usize & 63] as char,
                if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' }, if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
        }
    }
    let line = json!({"jsonrpc": "2.0", "id": 3, "method": "v9/upload_file", "params": {"name": "../s.xlsx", "data": data}}).to_string();
    let reply: Value = serde_json::from_str(&v9_proxy::files::upload(&line).await.unwrap()).unwrap();
    let saved = reply["result"]["path"].as_str().unwrap();
    assert!(saved.starts_with(dir.join(".v9/uploads").to_str().unwrap()) && saved.ends_with("/s.xlsx"), "{reply}");
    assert_eq!(std::fs::read(saved).unwrap(), bytes);
    let copy = std::fs::read_to_string(reply["result"]["text_path"].as_str().unwrap()).unwrap();
    assert!(copy.contains("hello"), "{copy}");
    assert!(v9_proxy::files::upload(&json!({"method": "v9/upload_file", "id": 1, "params": {"name": ".x", "data": ""}}).to_string()).await.unwrap().contains("error"));
}
