use super::ResultDoc;
use std::{
    fs::File,
    io::{Read, Write},
    ops::Range,
    path::Path,
};
use zip::{write::SimpleFileOptions, ZipArchive, ZipWriter};
const MAIN: &str = "word/document.xml";
const NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

pub(super) fn load(path: &Path) -> ResultDoc<String> {
    let mut archive = ZipArchive::new(File::open(path)?)?;
    let mut xml = String::new();
    archive
        .by_name(MAIN)?
        .take(16_000_001)
        .read_to_string(&mut xml)?;
    if xml.len() > 16_000_000 {
        return Err("Word document body exceeds 16 MB".into());
    }
    Ok(xml)
}

struct Run {
    bytes: Range<usize>,
    xml: Range<usize>,
}
fn parse(xml: &str) -> ResultDoc<(String, Vec<Run>, usize)> {
    let doc = roxmltree::Document::parse(xml)?;
    let body = doc
        .descendants()
        .find(|n| n.has_tag_name((NS, "body")))
        .ok_or("Missing Word document body")?;
    let mut out = String::new();
    let mut runs = Vec::new();
    let mut first = true;
    for el in body
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().namespace() == Some(NS))
    {
        match el.tag_name().name() {
            "p" => {
                if !first {
                    out.push('\n')
                }
                first = false;
            }
            "t" => {
                let start = out.len();
                out.push_str(el.text().unwrap_or(""));
                runs.push(Run {
                    bytes: start..out.len(),
                    xml: el.range(),
                });
            }
            "tab" => out.push('\t'),
            "br" | "cr" => out.push('\n'),
            _ => (),
        }
    }
    let end = body
        .children()
        .find(|n| n.has_tag_name((NS, "sectPr")))
        .map(|n| n.range().start)
        .or_else(|| xml[..body.range().end].rfind("</"))
        .ok_or("Invalid document body")?;
    Ok((out, runs, end))
}
pub(super) fn text(xml: &str) -> ResultDoc<String> {
    Ok(parse(xml)?.0)
}

fn markup(s: &str) -> String {
    let escaped = s
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace("\r\n", "\n")
        .replace(['\n', '\r'], r#"</w:t><w:br/><w:t xml:space="preserve">"#)
        .replace('\t', r#"</w:t><w:tab/><w:t xml:space="preserve">"#);
    format!(r#"<w:t xml:space="preserve">{escaped}</w:t>"#)
}

fn edit(source: &str, range: Range<usize>, input: &str) -> ResultDoc<String> {
    let (text, runs, end) = parse(source)?;
    let mut xml = source.to_owned();
    let mut count = 0;
    for run in runs.iter().rev() {
        let r = &run.bytes;
        if range.is_empty() && r.end == range.start && count == 0 {
            xml.replace_range(
                run.xml.clone(),
                &markup(&format!("{}{input}", &text[r.clone()])),
            );
            count = 1;
            break;
        }
        if r.start >= range.end || r.end <= range.start || r.is_empty() {
            continue;
        }
        let from = range.start.max(r.start);
        let to = range.end.min(r.end);
        let new = format!(
            "{}{}{}",
            &text[r.start..from],
            if from == range.start { input } else { "" },
            &text[to..r.end]
        );
        xml.replace_range(run.xml.clone(), &markup(&new));
        count += to - from;
    }
    if range.is_empty() && count == 0 {
        xml.insert_str(end, &format!("<w:p><w:r>{}</w:r></w:p>", markup(input)));
    } else if !range.is_empty() && count != range.len() {
        return Err("Select text within a paragraph, without tabs or line breaks".into());
    }
    Ok(xml)
}

pub(super) fn write(
    path: &Path,
    file: &mut File,
    source: Option<&str>,
    range: Range<usize>,
    input: &str,
) -> ResultDoc<()> {
    let mut zip = ZipWriter::new(file);
    let opt = SimpleFileOptions::default();
    let xml = if let Some(source) = source {
        let mut old = ZipArchive::new(File::open(path)?)?;
        for i in 0..old.len() {
            let entry = old.by_index_raw(i)?;
            if entry.name() != MAIN {
                zip.raw_copy_file(entry)?;
            }
        }
        edit(source, range, input)?
    } else {
        zip.start_file("[Content_Types].xml", opt)?;
        zip.write_all(br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#)?;
        zip.start_file("_rels/.rels", opt)?;
        zip.write_all(br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#)?;
        format!(
            r#"<w:document xmlns:w="{NS}"><w:body><w:p><w:r>{}</w:r></w:p></w:body></w:document>"#,
            markup(input)
        )
    };
    roxmltree::Document::parse(&xml)?;
    zip.start_file(MAIN, opt)?;
    zip.write_all(xml.as_bytes())?;
    zip.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_across_runs_preserves_styles() {
        let xml = format!(
            r#"<w:document xmlns:w="{NS}"><w:body><w:p><w:r><w:rPr><w:b/></w:rPr><w:t>前半</w:t></w:r><w:r><w:t>部分</w:t></w:r></w:p></w:body></w:document>"#
        );
        let changed = edit(&xml, "前".len().."前半部".len(), "中").unwrap();
        assert_eq!(text(&changed).unwrap(), "前中分");
        assert!(changed.contains("<w:b/>"));
    }
}
