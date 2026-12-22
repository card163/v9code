use serde_json::{json, Value};
use std::{fs::File, path::Path};
use umya_spreadsheet::{self as excel, helper::coordinate::coordinate_from_index as label};

pub(super) async fn run(args: Value, root: &Path) -> Result<Value, String> {
    let name = args["path"].as_str().ok_or("Missing path")?;
    let path = crate::local::resolve_in(root, &root.join(name).to_string_lossy())?;
    if path.is_symlink()
        || (path.exists() && !path.is_file())
        || !path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("xlsx"))
    {
        return Err("Expected a regular .xlsx file".into());
    }
    tokio::task::spawn_blocking(move || execute(&args, &path).map_err(|e| e.to_string()))
        .await
        .map_err(|e| format!("Excel processing failed: {e}"))?
}

type ResultBox<T> = Result<T, Box<dyn std::error::Error>>;
fn address(s: &str) -> ResultBox<(u32, u32)> {
    let s = s.strip_prefix('$').unwrap_or(s);
    let n = s.bytes().take_while(u8::is_ascii_alphabetic).count();
    if !(1..=3).contains(&n) {
        return Err("Expected A1 cell address".into());
    }
    let col = s[..n].bytes().fold(0u32, |v, b| {
        v * 26 + u32::from(b.to_ascii_uppercase() - b'A' + 1)
    });
    let row = s[n..].trim_start_matches('$').parse::<u32>()?;
    check((col, row), (col, row))?;
    Ok((col, row))
}
fn check((x, y): (u32, u32), (xx, yy): (u32, u32)) -> ResultBox<()> {
    if x == 0
        || y == 0
        || xx < x
        || yy < y
        || xx > 16384
        || yy > 1048576
        || u64::from(xx - x + 1) * u64::from(yy - y + 1) > 50000
    {
        return Err("Expected a valid Excel range of at most 50000 cells".into());
    }
    Ok(())
}
fn load(path: &Path) -> ResultBox<excel::Spreadsheet> {
    let mut zip = zip::ZipArchive::new(File::open(path)?)?;
    let mut remaining = 64_000_000u64;
    for i in 0..zip.len() {
        remaining = remaining
            .checked_sub(zip.by_index_raw(i)?.size())
            .ok_or("Workbook exceeds 64 MB uncompressed")?;
    }
    Ok(excel::reader::xlsx::read_reader(zip.into_inner(), true)?)
}
fn value(cell: &excel::Cell) -> Value {
    if !cell.get_formula().is_empty() {
        return json!(format!("={}", cell.get_formula()));
    }
    let v = cell.get_value();
    match cell.get_data_type() {
        "b" => json!(v == "1" || v.eq_ignore_ascii_case("true")),
        "n" => serde_json::from_str(&v).unwrap_or_else(|_| json!(cell.get_value_number())),
        "" => Value::Null,
        _ => json!(v),
    }
}
fn put(cell: &mut excel::Cell, v: &Value) -> ResultBox<()> {
    match v {
        Value::Null => cell.set_blank(),
        Value::Bool(b) => cell.set_value_bool(*b),
        Value::Number(n) => cell.set_value_number(n.as_f64().ok_or("Invalid number")?),
        Value::String(s) if s.encode_utf16().count() <= 32767 => cell.set_value_string(s),
        Value::Object(o) if o.len() == 1 => {
            let formula = v["formula"]
                .as_str()
                .and_then(|s| s.strip_prefix('='))
                .filter(|s| !s.is_empty() && s.encode_utf16().count() < 8192)
                .ok_or("Expected an Excel formula starting with =")?;
            cell.set_formula(formula)
        }
        _ => return Err("Invalid or oversized cell value".into()),
    };
    Ok(())
}
fn execute(a: &Value, path: &Path) -> ResultBox<Value> {
    let action = a["action"].as_str().ok_or("Missing action")?;
    let create = action == "create";
    let mut book = if create {
        excel::new_file()
    } else {
        load(path)?
    };
    let name = a["sheet"].as_str();
    if let (true, Some(s)) = (create, name) {
        if s.is_empty()
            || s.encode_utf16().count() > 31
            || s.contains(['[', ']', ':', '*', '?', '/', '\\'])
            || s.starts_with('\'')
            || s.ends_with('\'')
        {
            return Err("Invalid worksheet name".into());
        }
        book.get_active_sheet_mut().set_name(s);
    }
    let names: Vec<_> = book
        .get_sheet_collection()
        .iter()
        .map(|s| s.get_name().to_owned())
        .collect();
    let ws = match name {
        Some(s) => book.get_sheet_by_name_mut(s).ok_or("Worksheet not found")?,
        None => book.get_active_sheet_mut(),
    };
    let mut result = json!({"sheet":ws.get_name(),"sheets":names});
    let (width, height) = ws.get_highest_column_and_row();
    match action {
        "read" => {
            let (start, end) = if let Some(region) = a["range"].as_str() {
                let (first, last) = region.split_once(':').unwrap_or((region, region));
                (address(first)?, address(last)?)
            } else {
                ((1, 1), (width.max(1), height.max(1)))
            };
            check(start, end)?;
            let mut rows = Vec::new();
            let mut remaining = 510000usize;
            for y in start.1..=end.1 {
                let mut row = Vec::new();
                for x in start.0..=end.0 {
                    let v = ws.get_cell((x, y)).map(value).unwrap_or(Value::Null);
                    remaining = remaining
                        .checked_sub(v.to_string().len() + 1)
                        .ok_or("Read a smaller range")?;
                    row.push(v);
                }
                rows.push(row);
            }
            result["range"] = json!(format!(
                "{}:{}",
                label(&start.0, &start.1),
                label(&end.0, &end.1)
            ));
            result["rows"] = json!(rows);
        }
        "create" | "write" | "append" => {
            let rows = match a.get("rows") {
                None if create => &[][..],
                Some(Value::Array(rows)) if create || !rows.is_empty() => rows.as_slice(),
                _ => return Err("Supply a two-dimensional rows array".into()),
            };
            let (x, mut y) = address(a["start"].as_str().unwrap_or("A1"))?;
            if action == "append" {
                y = height.checked_add(1).ok_or("Invalid row")?;
            }
            if !rows.is_empty() {
                let width = rows
                    .iter()
                    .filter_map(Value::as_array)
                    .map(Vec::len)
                    .max()
                    .filter(|n| *n > 0)
                    .ok_or("Missing cells")?;
                if width > 16384 || rows.len() > 50000 {
                    return Err("Too many cells".into());
                }
                check((x, y), (x + width as u32 - 1, y + rows.len() as u32 - 1))?;
                for (dy, row) in rows.iter().enumerate() {
                    for (dx, v) in row
                        .as_array()
                        .filter(|r| !r.is_empty())
                        .ok_or("Expected nonempty row")?
                        .iter()
                        .enumerate()
                    {
                        put(ws.get_cell_mut((x + dx as u32, y + dy as u32)), v)?;
                    }
                }
                result["start"] = json!(label(&x, &y));
                result["written"] = json!(rows.len());
            }
        }
        "verify" => (),
        _ => return Err("Unknown spreadsheet action".into()),
    }
    let (w, h) = ws.get_highest_column_and_row();
    result["dimension"] = json!(format!("A1:{}", label(&w.max(1), &h.max(1))));
    let text = result.to_string();
    if text.len() > 512000 {
        return Err("Read a smaller range".into());
    }
    if !matches!(action, "read" | "verify") {
        let mut tmp = tempfile::NamedTempFile::new_in(path.parent().ok_or("Missing directory")?)?;
        excel::writer::xlsx::write_writer(&book, &mut tmp)?;
        if create {
            tmp.persist_noclobber(path)?;
        } else {
            tmp.as_file()
                .set_permissions(path.metadata()?.permissions())?;
            tmp.persist(path)?;
        }
    }
    Ok(json!({"text":text}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn spreadsheet_roundtrip() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let call = |mut args: Value| {
            args["path"] = json!("test.xlsx");
            run(args, &root)
        };
        let create = json!({"action":"create","sheet":"销售","rows":[["商品","数量"],["茶",2]]});
        call(create.clone()).await.unwrap();
        assert!(call(create).await.is_err());
        call(json!({"action":"write","start":"B2","rows":[[3]]}))
            .await
            .unwrap();
        call(json!({"action":"append","rows":[["=literal",{"formula":"=B2*2"}]]}))
            .await
            .unwrap();
        let result = call(json!({"action":"read","sheet":"销售","range":"A2:B3"}))
            .await
            .unwrap();
        let data: Value = serde_json::from_str(result["text"].as_str().unwrap()).unwrap();
        assert_eq!(data["rows"], json!([["茶", 3], ["=literal", "=B2*2"]]));
        assert!(call(json!({"action":"read","range":"A1:XFD100"}))
            .await
            .is_err());
        call(json!({"action":"verify"})).await.unwrap();
        call(json!({"action":"write","start":"B3","rows":[[true,null,1.25]]}))
            .await
            .unwrap();
        let result = call(json!({"action":"read","range":"B3:D3"}))
            .await
            .unwrap();
        let data: Value = serde_json::from_str(result["text"].as_str().unwrap()).unwrap();
        assert_eq!(data["rows"], json!([[true, null, 1.25]]));
    }
}
