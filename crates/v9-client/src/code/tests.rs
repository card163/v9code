//! Tests for the code view.

use super::*;

#[test]
fn markdown_live_edit_keeps_source_offsets() {
    let p = crate::theme::palette(true);
    let text = "# 中文 **bold**\n- *item* [链接](地址) ![图](a.png)\r\n```rs\n**literal**\n```\n> `x`";
    for caret in [None, Some(0), Some(15), Some(text.chars().count())] {
        let job = markdown_job(text, caret, &p);
        assert_eq!(job.text, text);
        assert_eq!(job.sections[0].format.color == Color32::TRANSPARENT, caret != Some(0));
        assert!(job.sections.iter().any(|s| &text[s.byte_range.start.0..s.byte_range.end.0] == "**literal**"));
    }
}


#[test]
fn seti_icons_by_name_and_suffix() {
    let g = |n: &str| seti_icon(n, true).0;
    assert_eq!(g("main.rs"), g("lib.RS"));
    assert_ne!(g("main.rs"), g("notes.unknownext"));
    assert_eq!(g("notes.unknownext"), g("no_extension"));
    assert_eq!(g("logo.svg"), g("a.b.svg"));
    assert_eq!(g(".gitignore"), g(".dockerignore"));
    assert_eq!(g("v9.png"), g("assets/icon.PNG".rsplit('/').next().unwrap()));
}

fn kinds(text: &str, lang: Lang) -> Vec<(&str, Kind)> {
    tokens(text, lang).into_iter().map(|(s, e, k)| (&text[s..e], k)).collect()
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("v9-code-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn rust_comments_strings_numbers_keywords_and_types() {
    let src = "fn main() { // go\n    let s = \"a // b\"; let n = 42; let c = 'x'; let r: &'a Vec<u8>; }";
    let k = kinds(src, Lang::Rust);
    assert!(k.contains(&("fn", Kind::Keyword)));
    assert!(k.contains(&("// go", Kind::Comment)));
    assert!(k.contains(&("\"a // b\"", Kind::Str)), "a // inside a string is not a comment: {k:?}");
    assert!(k.contains(&("42", Kind::Number)));
    assert!(k.contains(&("'x'", Kind::Str)));
    assert!(!k.iter().any(|(t, _)| t.starts_with("'a")), "a lifetime is not a string: {k:?}");
    assert!(k.contains(&("Vec", Kind::Type)));
}

#[test]
fn block_comments_and_unterminated_strings_stop_where_they_should() {
    let k = kinds("a /* x\ny */ b \"open\nnext", Lang::Script);
    assert!(k.contains(&("/* x\ny */", Kind::Comment)));
    assert!(k.contains(&("\"open", Kind::Str)), "a string ends at the line: {k:?}");
    let k = kinds("let url = \"http://x\"; // c", Lang::Rust);
    assert!(k.contains(&("// c", Kind::Comment)));
}

#[test]
fn python_hash_comments_and_triple_quotes() {
    let k = kinds("x = 1  # one\ns = \"\"\"a\nb\"\"\"\nimport os", Lang::Python);
    assert!(k.contains(&("# one", Kind::Comment)));
    assert!(k.contains(&("\"\"\"a\nb\"\"\"", Kind::Str)));
    assert!(k.contains(&("import", Kind::Keyword)));
}

#[test]
fn json_and_markdown() {
    let k = kinds("{\"a\": [1, true, null]}", Lang::Json);
    assert!(k.contains(&("\"a\"", Kind::Str)) && k.contains(&("1", Kind::Number)) && k.contains(&("true", Kind::Keyword)));
    let k = kinds("# Title\ntext `code` more\n```\nx # y\n```\n", Lang::Markdown);
    assert!(k.contains(&("# Title", Kind::Heading)));
    assert!(k.contains(&("`code`", Kind::Str)));
    assert!(k.contains(&("x # y", Kind::Str)), "inside a fence everything is code: {k:?}");
}

#[test]
fn non_ascii_text_does_not_break_the_scanner() {
    let k = kinds("let 名字 = \"你好\"; // 注释 é", Lang::Rust);
    assert!(k.contains(&("\"你好\"", Kind::Str)));
    assert!(k.contains(&("// 注释 é", Kind::Comment)));
}

#[test]
fn folders_come_first_and_names_sort_without_case() {
    let d = scratch("list");
    std::fs::create_dir_all(d.join("src")).unwrap();
    std::fs::create_dir_all(d.join(".git")).unwrap();
    std::fs::write(d.join("b.txt"), "").unwrap();
    std::fs::write(d.join("A.txt"), "").unwrap();
    std::fs::write(d.join(".DS_Store"), "").unwrap();
    let names: Vec<String> = list_dir(&d).into_iter().map(|e| e.name).collect();
    assert_eq!(names, vec!["src", "A.txt", "b.txt"]);
    assert!(list_dir(&d.join("missing")).is_empty());
}

#[test]
fn files_open_edit_and_save_and_refusals_say_why() {
    let d = scratch("open");
    let f = d.join("a.rs");
    std::fs::write(&f, "fn a() {}\n").unwrap();
    let mut o = OpenFile::load(&f).unwrap();
    assert_eq!(o.lang, Lang::Rust);
    assert!(!o.dirty());
    o.text.push_str("fn b() {}\n");
    assert!(o.dirty());
    o.save().unwrap();
    assert!(!o.dirty());
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "fn a() {}\nfn b() {}\n");
    std::fs::write(d.join("bin.dat"), [0xff, 0xfe, 0x00]).unwrap();
    assert!(OpenFile::load(&d.join("bin.dat")).err().unwrap().contains("not a UTF-8"));
    assert!(OpenFile::load(&d.join("nope.txt")).is_err());
    let big = d.join("big.txt");
    std::fs::write(&big, vec![b'a'; (MAX_FILE + 1) as usize]).unwrap();
    assert!(OpenFile::load(&big).err().unwrap().contains("larger than"));
}

#[test]
fn tabs_open_once_and_close() {
    let d = scratch("tabs");
    std::fs::write(d.join("a.txt"), "a").unwrap();
    std::fs::write(d.join("b.txt"), "b").unwrap();
    let mut v = CodeView::default();
    v.open(&d.join("a.txt"));
    v.open(&d.join("b.txt"));
    v.open(&d.join("a.txt"));
    assert_eq!((v.tabs.len(), v.active), (2, 0));
    v.close(0);
    assert_eq!((v.tabs.len(), v.active), (1, 0));
    v.open(&d.join("missing.txt"));
    assert!(v.notice.is_some());
    assert_eq!(v.tabs.len(), 1);
}

#[test]
fn the_minimap_gets_a_block_per_word_with_its_colour() {
    let text = "fn a() { // hi\n    let x = 1;\n}";
    let runs = tokens(text, Lang::Rust);
    let b = minimap_blocks(text, &runs);
    assert_eq!(b[0], Block { line: 0, col: 0, len: 2, kind: Some(Kind::Keyword) });
    assert!(b.iter().any(|b| b.line == 0 && b.kind == Some(Kind::Comment)));
    let l = b.iter().find(|b| b.line == 1 && b.col == 4).unwrap();
    assert_eq!((l.len, l.kind), (3, Some(Kind::Keyword)));
    assert!(b.iter().any(|b| b.line == 2 && b.len == 1));
    assert!(minimap_blocks("", &[]).is_empty());
}

#[test]
fn renaming_a_folder_moves_its_open_tabs_and_deleting_closes_them() {
    let d = scratch("ops");
    std::fs::create_dir_all(d.join("src")).unwrap();
    std::fs::write(d.join("src/a.rs"), "a").unwrap();
    std::fs::write(d.join("keep.txt"), "k").unwrap();
    let mut v = CodeView::default();
    v.open(&d.join("src/a.rs"));
    v.open(&d.join("keep.txt"));
    v.expanded.insert(d.join("src"));
    v.begin(FileOp::Rename(d.join("src")));
    v.op_text = "lib".into();
    v.run_op(FileOp::Rename(d.join("src")));
    assert!(v.op.is_none() && v.op_error.is_none());
    assert_eq!(v.tabs[0].path, d.join("lib/a.rs"));
    assert!(v.expanded.contains(&d.join("lib")));
    assert!(d.join("lib/a.rs").is_file());
    // a name that exists is refused and the dialog stays
    v.begin(FileOp::NewFile(d.clone()));
    v.op_text = "keep.txt".into();
    v.run_op(FileOp::NewFile(d.clone()));
    assert!(v.op.is_some() && v.op_error.is_some());
    v.op_text = "new.rs".into();
    v.run_op(FileOp::NewFile(d.clone()));
    assert!(v.op.is_none());
    assert_eq!(v.tabs.last().unwrap().path, d.join("new.rs"), "a new file opens");
    v.run_op(FileOp::Delete(d.join("lib")));
    assert!(!d.join("lib").exists());
    assert!(v.tabs.iter().all(|t| !t.path.starts_with(d.join("lib"))));
    assert!(v.active < v.tabs.len());
}

#[cfg(test)]
mod suggest_ui_tests {
    use super::*;

    /// Types into the real editor, frame by frame, and watches the suggestion list.
    #[test]
    fn typing_a_word_opens_the_list_and_tab_completes_it() {
        let dir = std::env::temp_dir().join(format!("v9-sugg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.php");
        std::fs::write(&f, "<?php\nfunction curl_setopt_all() {}\nfunction other() {\n    \n}\n").unwrap();
        let mut cv = CodeView::default();
        cv.open(&f);
        let ctx = egui::Context::default();
        let p = crate::theme::palette(true);
        let mut t = 0.0;
        let mut frame = |cv: &mut CodeView, events: Vec<egui::Event>| {
            t += 0.05;
            let mut input = egui::RawInput { events, time: Some(t), screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 700.0))), ..Default::default() };
            input.focused = true;
            let mut out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| cv.editor(ui, &[], &p));
            });
            out.textures_delta.clear();
        };
        frame(&mut cv, vec![]);
        frame(&mut cv, vec![]);
        // click in the empty indented line 4 to focus the text and put the caret there
        let click = egui::pos2(120.0, 105.0);
        let btn = |pressed| egui::Event::PointerButton { pos: click, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frame(&mut cv, vec![egui::Event::PointerMoved(click)]);
        frame(&mut cv, vec![btn(true)]);
        frame(&mut cv, vec![btn(false)]);
        frame(&mut cv, vec![]);
        for ch in ["c", "u", "r", "l"] {
            frame(&mut cv, vec![egui::Event::Text(ch.into())]);
        }
        frame(&mut cv, vec![]);
        let open = cv.sugg.as_ref().map(|s| s.items.iter().map(|i| i.label.clone()).collect::<Vec<_>>());
        assert!(open.as_ref().is_some_and(|l| l.contains(&"curl_setopt_all".to_string())), "text is {:?}, list {open:?}", cv.tabs[0].text);
        let tab = egui::Event::Key { key: Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        frame(&mut cv, vec![tab]);
        assert!(cv.tabs[0].text.contains("    curl_setopt_all\n"), "{:?}", cv.tabs[0].text);
    }
    #[test]
    fn a_pause_asks_the_agent_and_its_answer_is_greyed_in_and_taken_with_tab() {
        let dir = std::env::temp_dir().join(format!("v9-ghost-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("b.php");
        std::fs::write(&f, "<?php\n$a = 1;\n").unwrap();
        let mut cv = CodeView::default();
        cv.open(&f);
        cv.inline_on = true;
        let ctx = egui::Context::default();
        let p = crate::theme::palette(true);
        let mut t = 0.0;
        let mut frame = |cv: &mut CodeView, dt: f64, events: Vec<egui::Event>| {
            t += dt;
            let mut input = egui::RawInput { events, time: Some(t), screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 700.0))), ..Default::default() };
            input.focused = true;
            let mut out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| cv.editor(ui, &[], &p));
            });
            out.textures_delta.clear();
        };
        for _ in 0..2 {
            frame(&mut cv, 0.05, vec![]);
        }
        // click at the end of line 3 (empty), then type
        let click = egui::pos2(120.0, 85.0);
        let btn = |pressed| egui::Event::PointerButton { pos: click, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frame(&mut cv, 0.05, vec![egui::Event::PointerMoved(click)]);
        frame(&mut cv, 0.05, vec![btn(true)]);
        frame(&mut cv, 0.05, vec![btn(false)]);
        frame(&mut cv, 0.05, vec![]);
        // typing alone does not ask: the user is still going
        frame(&mut cv, 0.1, vec![egui::Event::Text("q".into())]);
        frame(&mut cv, 0.1, vec![egui::Event::Text("u".into())]);
        assert!(cv.completion_req.is_none());
        // a pause does
        frame(&mut cv, 1.0, vec![]);
        let req = cv.completion_req.take().expect("a request after the pause");
        assert!(req.prefix.ends_with("$a = 1;\nqu") && req.name == "b.php", "{req:?}");
        // a stale answer is ignored
        cv.completion_arrived(req.id + 7, "zzz".into());
        assert!(cv.gh.ghost.is_none());
        cv.completion_arrived(req.id, "ux = 2;".into());
        frame(&mut cv, 0.05, vec![]);
        assert_eq!(cv.gh.ghost.as_ref().map(|g| g.text.as_str()), Some("ux = 2;"));
        // typing the next letters keeps it, shrinking
        frame(&mut cv, 0.05, vec![egui::Event::Text("u".into())]);
        assert_eq!(cv.gh.ghost.as_ref().map(|g| g.text.as_str()), Some("x = 2;"));
        let tab = egui::Event::Key { key: Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        frame(&mut cv, 0.05, vec![tab]);
        assert!(cv.tabs[0].text.contains("quux = 2;"), "{:?}", cv.tabs[0].text);
        // taking it does not ask for another at once
        frame(&mut cv, 2.0, vec![]);
        assert!(cv.completion_req.is_none());
        // typing something else drops it
        cv.completion_arrived(99, "x".into());
        assert!(cv.gh.ghost.is_none());
    }
}

#[cfg(test)]
mod lang_tests {
    use super::*;

    #[test]
    fn java_and_php_are_recognised_and_coloured() {
        assert_eq!(Lang::of(Path::new("A.java")), Lang::Java);
        assert_eq!(Lang::of(Path::new("index.php")), Lang::Php);
        let src = "public class Foo { private int n = 3; // x\n  @Override String s = \"hi\"; }";
        let k: Vec<_> = tokens(src, Lang::Java).into_iter().map(|(s, e, k)| (&src[s..e], k)).collect();
        assert!(k.contains(&("public", Kind::Keyword)) && k.contains(&("int", Kind::Keyword)) && k.contains(&("Foo", Kind::Type)));
        assert!(k.contains(&("// x", Kind::Comment)) && k.contains(&("\"hi\"", Kind::Str)) && k.contains(&("3", Kind::Number)));
        let src = "<?php\n# note\n$class = 'x'; // y\nfunction f() { return $class; }\n";
        let k: Vec<_> = tokens(src, Lang::Php).into_iter().map(|(s, e, k)| (&src[s..e], k)).collect();
        assert!(k.contains(&("# note", Kind::Comment)) && k.contains(&("// y", Kind::Comment)));
        assert!(k.contains(&("function", Kind::Keyword)) && k.contains(&("return", Kind::Keyword)));
        assert!(!k.contains(&("class", Kind::Keyword)), "$class is a variable: {k:?}");
    }
}

#[test]
fn edit_and_save_in_markdown_preview() {
    let path = std::env::temp_dir().join(format!("v9-preview-{}.md", std::process::id()));
    std::fs::write(&path, "# 标题\n**内容**").unwrap();
    let mut cv = CodeView::default();
    cv.open(&path);
    let ctx = egui::Context::default();
    crate::ui::install_fonts(&ctx);
    let p = crate::theme::palette(true);
    for step in 0..3 {
        let mut input = egui::RawInput::default();
        if step == 2 { input.events.push(egui::Event::Text("新".into())); }
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                if step == 1 {
                    cv.select = Some((7, 7));
                    let id = ui.make_persistent_id(("code_edit", &path));
                    ui.memory_mut(|m| m.request_focus(id));
                }
                cv.editor(ui, &[], &p);
            });
        });
        out.textures_delta.clear();
    }
    assert!(cv.tabs[0].dirty());
    cv.save_active();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "# 标题\n**新内容**");
    std::fs::remove_file(path).unwrap();
}

#[test]
fn large_source_open() {
    let ctx = egui::Context::default();
    crate::ui::install_fonts(&ctx);
    let p = crate::theme::palette(true);
    for (ext, line) in [("rs", "let value = compute(42); // example"), ("json", "    \"name\": \"value\","), ("txt", "一段普通文本 with words")] {
        let path = std::env::temp_dir().join(format!("v9-open-{}.{ext}", std::process::id()));
        let text = if ext == "json" { format!("{{\n{}\"end\": true\n}}", format!("{line}\n").repeat(5000)) } else { format!("{line}\n").repeat(5000) };
        std::fs::write(&path, &text).unwrap();
        let mut cv = CodeView::default();
        let start = std::time::Instant::now();
        cv.open(&path);
        let mut out = ctx.run_ui(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 720.))),
            ..Default::default()
        }, |ui| {
            egui::CentralPanel::default().show(ui, |ui| cv.editor(ui, &[], &p));
        });
        eprintln!("{ext} first frame {:?}", start.elapsed());
        out.textures_delta.clear();
        assert_eq!(cv.tabs[0].text, text);
        assert!(!cv.tabs[0].editor_active);
        assert!(out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t)
            if t.galley.text().contains(line) && t.galley.rows.len() < 100)));
        // Keep successive file clicks outside egui's double-click radius.
        let pos = egui::pos2(110., match ext { "rs" => 105., "json" => 147., _ => 189. });
        let button = |pressed| egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
        };
        for events in [vec![egui::Event::PointerMoved(pos), button(true)], vec![button(false)], vec![egui::Event::Text("新".into())]] {
            let started = std::time::Instant::now();
            let mut out = ctx.run_ui(egui::RawInput {
                events, screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 720.))),
                ..Default::default()
            }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| cv.editor(ui, &[], &p));
            });
            eprintln!("{ext} interaction {:?}", started.elapsed());
            out.textures_delta.clear();
        }
        assert!(cv.tabs[0].editor_active);
        assert!(cv.tabs[0].text.find('新').is_some_and(|i| i > 0 && i < 500));
        assert_eq!(cv.tabs[0].text.replace('新', ""), text);
        cv.save_active();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), cv.tabs[0].text);
        let mut undo = ctx.run_ui(egui::RawInput {
            events: vec![egui::Event::Key {
                key: Key::Z, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND,
            }],
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 720.))),
            ..Default::default()
        }, |ui| {
            egui::CentralPanel::default().show(ui, |ui| cv.editor(ui, &[], &p));
        });
        undo.textures_delta.clear();
        assert!(cv.tabs[0].text == text, "undo should restore the complete file");
        std::fs::remove_file(path).unwrap();
    }
}

#[test]
fn viewport_keeps_global_positions_and_limits_meshes() {
    let ctx = egui::Context::default();
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        let font = egui::FontId::monospace(EDITOR_FONT);
        let width = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
        let viewport = egui::Rect::from_min_size(egui::pos2(width * 18000., 0.), egui::vec2(800., 600.));
        let text = format!("{}\n中文\n\n{}\n", "abc\n".repeat(900), "x".repeat(30000));
        let g = source_viewport(ui, &text, &[], 900..905, 3601, viewport, SourceStyle { font: &font, plain: Color32::WHITE, dark: true });
        assert_eq!(g.text(), text);
        assert_eq!(g.end().index.0, text.chars().count());
        assert_eq!(g.rows[901].text(), "中文");
        assert_eq!(g.rows[903].glyphs.len(), 30000);
        assert!(g.num_vertices < 2000);
        let index = 3605 + 18020;
        let rect = g.pos_from_cursor(CCursor::new(index));
        assert!((rect.top() - 903. * EDITOR_LINE).abs() < 1.);
        assert_eq!(g.cursor_from_pos(rect.center().to_vec2()).index.0, index);
    });
    out.textures_delta.clear();
}
