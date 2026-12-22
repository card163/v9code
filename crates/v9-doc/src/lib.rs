//! Turns a document picked with the + menu into plain text for the message: the agent may run on
//! another machine and cannot open the file itself. Needs no Office, Python or other install.

use std::{fs::File, io::Read, path::Path};

/// Longest text taken from one file, in characters.
const MAX_CHARS: usize = 120_000;
/// Largest file read at all.
const MAX_BYTES: u64 = 32 << 20;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Text,
    Word,
    Excel,
}

/// What `path` is, going by its extension; `None` for anything else (pictures, project files...).
pub fn kind(path: &Path) -> Option<Kind> {
    let ext = path.extension()?.to_string_lossy().to_lowercase();
    match ext.as_str() {
        "docx" => Some(Kind::Word),
        "xlsx" | "xlsm" => Some(Kind::Excel),
        "txt" | "md" | "markdown" | "csv" | "tsv" | "log" | "json" | "xml" | "yaml" | "yml" | "ini" | "rtf" | "doc" | "xls" => Some(Kind::Text),
        _ => None,
    }
}

/// The readable text of the file, cut at [`MAX_CHARS`] with a note when it was longer.
pub fn extract(path: &Path) -> Result<String, String> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if matches!(ext.as_str(), "doc" | "xls") {
        return Err("old .doc/.xls files are not supported; save as .docx/.xlsx".into());
    }
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > MAX_BYTES {
        return Err(format!("larger than {} MB", MAX_BYTES >> 20));
    }
    let text = match kind(path) {
        Some(Kind::Word) => word(path)?,
        Some(Kind::Excel) => excel(path)?,
        Some(Kind::Text) => String::from_utf8_lossy(&std::fs::read(path).map_err(|e| e.to_string())?).into_owned(),
        None => return Err("unsupported file type".into()),
    };
    Ok(clip(text))
}

/// The text as it goes into the message: a header with the file name, then the content.
pub fn block(name: &str, kind: Kind, body: &str) -> String {
    let label = match kind {
        Kind::Text => "text",
        Kind::Word => "Word",
        Kind::Excel => "Excel",
    };
    let fence = if body.contains("```") { "~~~~" } else { "```" };
    format!("[{label}: {name}]\n{fence}\n{}\n{fence}", body.trim_end())
}

fn clip(text: String) -> String {
    match text.char_indices().nth(MAX_CHARS) {
        Some((i, _)) => format!("{}\n... (cut: the file is longer)", &text[..i]),
        None => text,
    }
}

fn word(path: &Path) -> Result<String, String> {
    let mut zip = zip::ZipArchive::new(File::open(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let mut xml = String::new();
    zip.by_name("word/document.xml").map_err(|e| e.to_string())?.take(64_000_000).read_to_string(&mut xml).map_err(|e| e.to_string())?;
    let doc = roxmltree::Document::parse(&xml).map_err(|e| e.to_string())?;
    let mut out = String::new();
    for p in doc.descendants().filter(|n| n.has_tag_name("p")) {
        for n in p.descendants() {
            match n.tag_name().name() {
                "t" => out.push_str(n.text().unwrap_or("")),
                "tab" => out.push('\t'),
                "br" | "cr" => out.push('\n'),
                _ => {}
            }
        }
        out.push('\n');
    }
    Ok(out)
}

fn excel(path: &Path) -> Result<String, String> {
    let sheets = umya_spreadsheet::reader::xlsx::read(path).map_err(|e| e.to_string())?;
    let mut out = String::new();
    for sheet in sheets.get_sheet_collection() {
        let (cols, rows) = sheet.get_highest_column_and_row();
        out.push_str(&format!("## {}\n", sheet.get_name()));
        for r in 1..=rows {
            let cells: Vec<String> = (1..=cols).map(|c| sheet.get_value((c, r)).replace(['\t', '\n', '\r'], " ")).collect();
            if cells.iter().any(|c| !c.is_empty()) {
                out.push_str(cells.join("\t").trim_end());
                out.push('\n');
            }
            if out.len() > MAX_CHARS * 4 {
                return Ok(out);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_text_word_excel() {
        let dir = tempfile::tempdir().unwrap();
        let txt = dir.path().join("a.txt");
        std::fs::write(&txt, "你好\nworld").unwrap();
        assert_eq!(extract(&txt).unwrap(), "你好\nworld");

        let xlsx = dir.path().join("b.xlsx");
        let mut book = umya_spreadsheet::new_file();
        book.get_sheet_mut(&0).unwrap().get_cell_mut("A1").set_value("姓名");
        book.get_sheet_mut(&0).unwrap().get_cell_mut("B2").set_value_number(7);
        umya_spreadsheet::writer::xlsx::write(&book, &xlsx).unwrap();
        let got = extract(&xlsx).unwrap();
        assert!(got.contains("姓名") && got.contains("\t7"), "{got}");

        let docx = dir.path().join("c.docx");
        let mut zip = zip::ZipWriter::new(File::create(&docx).unwrap());
        zip.start_file("word/document.xml", zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut zip, r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>第一段</w:t></w:r></w:p><w:p><w:r><w:t>second</w:t></w:r></w:p></w:body></w:document>"#.as_bytes()).unwrap();
        zip.finish().unwrap();
        assert_eq!(extract(&docx).unwrap(), "第一段\nsecond\n");
        assert!(block("c.docx", Kind::Word, "x").starts_with("[Word: c.docx]"));
        assert!(extract(&dir.path().join("d.doc")).is_err());
    }
}
