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
    assert!(k.contains(&("import", Kind::Control)));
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
        assert!(k.contains(&("function", Kind::Keyword)) && k.contains(&("return", Kind::Control)));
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
        let font = editor_font();
        let width = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
        let viewport = egui::Rect::from_min_size(egui::pos2(width * 18000., 0.), egui::vec2(800., 600.));
        let text = format!("{}\n中文\n\n{}\n", "abc\n".repeat(900), "x".repeat(30000));
        let g = source_viewport(ui, &text, &[], 900..905, 3601, viewport, SourceStyle { font: &font, plain: Color32::WHITE, dark: true, folds: &Folds::default() });
        assert_eq!(g.text(), text);
        assert_eq!(g.end().index.0, text.chars().count());
        assert_eq!(g.rows[901].text(), "中文");
        assert_eq!(g.rows[903].glyphs.len(), 30000);
        assert!(g.num_vertices < 2000);
        let index = 3605 + 18020;
        let rect = g.pos_from_cursor(CCursor::new(index));
        assert!((rect.top() - 903. * editor_line()).abs() < 1.);
        assert_eq!(g.cursor_from_pos(rect.center().to_vec2()).index.0, index);
    });
    out.textures_delta.clear();
}

#[cfg(test)]
mod structure_tests {
    use super::*;

    fn scopes(src: &str, lang: Lang) -> Scopes {
        Scopes::compute(src, lang, &tokens(src, lang))
    }

    fn headers(rows: &[Scope]) -> Vec<u32> {
        rows.iter().map(|s| s.header).collect()
    }

    const PHP: &str = "<?php\nclass Svc\n{\n    public function run()\n    {\n        if ($a ||\n            $b) {\n            foo();\n            bar();\n        }\n        return 1;\n    }\n}\n";

    #[test]
    fn a_bracket_alone_on_its_line_is_named_by_the_line_above() {
        let s = scopes(PHP, Lang::Php);
        // inside the `if`: the class, the method and the condition that starts two lines up
        assert_eq!(headers(&s.sticky(7, 5)), vec![1, 3, 5]);
        // past the `if`
        assert_eq!(headers(&s.sticky(8, 5)), vec![1, 3]);
        assert_eq!(headers(&s.sticky(10, 5)), vec![1, 3]);
        assert_eq!(headers(&s.sticky(2, 5)), vec![1]);
        // the header itself is not pinned over its own line
        assert!(s.sticky(1, 5).is_empty());
        assert!(s.sticky(0, 5).is_empty());
    }

    #[test]
    fn the_closing_line_still_holds_the_scope() {
        let s = scopes("fn a() {\n    if x {\n        y();\n    } else {\n        z();\n    }\n}\n", Lang::Rust);
        assert_eq!(headers(&s.sticky(2, 5)), vec![0, 1]);
        // `} else {` closes the `if` and opens the `else`, which is named by that line; the line
        // is behind the first pinned row when it is the one pinned for the second
        assert_eq!(headers(&s.sticky(3, 5)), vec![0, 3]);
        assert_eq!(headers(&s.sticky(4, 5)), vec![0, 3]);
        assert_eq!(headers(&s.sticky(6, 5)), vec![0]);
        assert!(s.sticky(7, 5).is_empty());
    }

    #[test]
    fn brackets_in_strings_and_comments_and_one_line_blocks_are_not_scopes() {
        let s = scopes("fn a() {\n    let s = \"{\";\n    // {\n    let t = { 1 };\n    z();\n}\n", Lang::Rust);
        assert_eq!(headers(&s.sticky(3, 5)), vec![0]);
        assert_eq!(headers(&s.sticky(5, 5)), vec![0]);
        // a block that is never closed pins nothing
        let s = scopes("fn a() {\n    x();\n    y();\n", Lang::Rust);
        assert!(s.sticky(2, 5).is_empty());
    }

    #[test]
    fn arrays_and_calls_over_several_lines_pin_their_first_line() {
        let src = "<?php\ncurl_setopt_array($curl, [\n    A => 1,\n    B => static function ($h) use ($f) {\n        return 1;\n    },\n]);\n";
        let s = scopes(src, Lang::Php);
        assert_eq!(headers(&s.sticky(4, 5)), vec![1, 3]);
    }

    #[test]
    fn indented_languages_pin_by_indent() {
        let s = scopes("class A:\n    def f(self):\n        x = 1\n# note\n        return x\n\n    def g(self):\n        pass\n", Lang::Python);
        assert_eq!(headers(&s.sticky(3, 5)), vec![0, 1]);
        assert_eq!(headers(&s.sticky(6, 5)), vec![0, 6]);
        let s = scopes("a:\n  b:\n    c: 1\n  d: 2\n", Lang::Yaml);
        assert_eq!(headers(&s.sticky(1, 5)), vec![0, 1]);
        assert_eq!(headers(&s.sticky(2, 5)), vec![0]);
        assert_eq!(headers(&s.sticky(3, 5)), vec![0]);
    }

    #[test]
    fn pinned_rows_slide_out_when_their_block_ends() {
        let rows = |end: usize| vec![99, end];
        // plenty of room: the rows stay in their slots
        assert_eq!(sticky_tops(&rows(50), 21.0 * 10.0, 21.0), vec![0.0, 21.0]);
        // the last line of the inner block is the line right behind the second row: it starts to push
        let t = sticky_tops(&rows(11), 21.0 * 10.0 + 8.0, 21.0);
        assert_eq!(t[0], 0.0);
        assert!((t[1] - 13.0).abs() < 0.01, "{t:?}");
        assert!(t[1] < 21.0);
    }

    #[test]
    fn indent_step_and_blank_lines() {
        let ind = Indents::compute("fn a() {\n    if x {\n        y();\n\n        z();\n    }\n}\n");
        assert_eq!(ind.unit, 4);
        assert_eq!((0..7).map(|l| ind.col(l)).collect::<Vec<_>>(), vec![0, 4, 8, 8, 8, 4, 0]);
        assert_eq!(Indents::compute("a\n  b\n    c\n  d\n").unit, 2);
        let tabs = Indents::compute("a\n\tb\n\t\tc\n");
        assert_eq!((tabs.unit, tabs.col(2)), (4, 8));
        assert_eq!(Indents::compute("").unit, 4);
    }

    #[test]
    fn the_bright_guide_follows_the_caret() {
        let ind = Indents::compute("fn a() {\n    if x {\n        y();\n\n        z();\n    }\n}\n");
        // in the body, on the line that opens it, and on the line that closes it: the same guide
        assert_eq!(ind.active(2), Some((4, 2, 4)));
        assert_eq!(ind.active(1), Some((4, 2, 4)));
        assert_eq!(ind.active(5), Some((4, 2, 4)));
        // the function body's guide runs from the first body line to the last
        assert_eq!(ind.active(0), Some((0, 1, 5)));
        assert_eq!(ind.active(6), Some((0, 1, 5)));
        assert_eq!(ind.active(99), None);
    }

    #[test]
    fn a_scrolled_file_shows_the_pinned_line_and_a_click_goes_to_it() {
        let path = std::env::temp_dir().join(format!("v9-sticky-{}.rs", std::process::id()));
        let mut text = String::from("fn main() {\n");
        for i in 0..400 {
            text.push_str(&format!("    let v{i} = {i};\n"));
        }
        text.push_str("}\n");
        std::fs::write(&path, &text).unwrap();
        let mut cv = CodeView::default();
        cv.open(&path);
        let ctx = egui::Context::default();
        crate::ui::install_fonts(&ctx);
        let p = crate::theme::palette(true);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 720.));
        let frame = |cv: &mut CodeView, events: Vec<egui::Event>| {
            let mut out = ctx.run_ui(egui::RawInput { events, screen_rect: Some(screen), ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| cv.editor(ui, &[], &p));
            });
            out.textures_delta.clear();
            out
        };
        let pinned = |out: &egui::FullOutput| out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "fn main() {" => Some(t.pos.y),
            _ => None,
        }).collect::<Vec<_>>();
        assert!(pinned(&frame(&mut cv, vec![])).is_empty(), "nothing is pinned at the top");
        cv.scroll_to = Some(editor_line() * 100.0);
        frame(&mut cv, vec![]);
        let out = frame(&mut cv, vec![]);
        let at = pinned(&out);
        assert_eq!(at.len(), 1, "the header is pinned once");
        // a click on it selects the start of that line and scrolls back to it
        let pos = egui::pos2(300., at[0] + 5.);
        let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frame(&mut cv, vec![egui::Event::PointerMoved(pos), button(true)]);
        frame(&mut cv, vec![button(false)]);
        assert!(cv.select.is_some() || cv.scroll_to.is_some() || cv.scroll.0 < editor_line() * 100.0, "the click was taken by the pinned line");
        for _ in 0..3 {
            frame(&mut cv, vec![]);
        }
        assert!(cv.scroll.0 < editor_line(), "scrolled back to the header: {}", cv.scroll.0);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_caret_moving_up_is_not_left_behind_the_pinned_lines() {
        let path = std::env::temp_dir().join(format!("v9-sticky-caret-{}.rs", std::process::id()));
        let mut text = String::from("fn main() {\n");
        for i in 0..400 {
            text.push_str(&format!("    let v{i} = {i};\n"));
        }
        text.push_str("}\n");
        std::fs::write(&path, &text).unwrap();
        let mut cv = CodeView::default();
        cv.open(&path);
        let ctx = egui::Context::default();
        crate::ui::install_fonts(&ctx);
        let p = crate::theme::palette(true);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 720.));
        let frame = |cv: &mut CodeView, events: Vec<egui::Event>, focus: bool| {
            let mut out = ctx.run_ui(egui::RawInput { events, screen_rect: Some(screen), ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    if focus {
                        let id = ui.make_persistent_id(("code_edit", &path));
                        ui.memory_mut(|m| m.request_focus(id));
                    }
                    cv.editor(ui, &[], &p)
                });
            });
            out.textures_delta.clear();
        };
        cv.scroll_to = Some(editor_line() * 100.0);
        for _ in 0..3 {
            frame(&mut cv, vec![], false);
        }
        assert!((cv.scroll.0 - editor_line() * 100.0).abs() < 1.0, "scrolled to line 100: {}", cv.scroll.0);
        // the caret on line 101, just below the one pinned row
        let at = text.lines().take(101).map(|l| l.len() + 1).sum::<usize>();
        cv.select = Some((at, at));
        for _ in 0..3 {
            frame(&mut cv, vec![], true);
        }
        let up = |pressed| egui::Event::Key { key: Key::ArrowUp, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
        frame(&mut cv, vec![up(true), up(false)], true);
        for _ in 0..3 {
            frame(&mut cv, vec![], true);
        }
        assert_eq!(cv.cursor.0, 101, "the caret is on line 101 (from 1) after going up once");
        assert!(cv.scroll.0 < editor_line() * 100.0 - editor_line() * 0.5, "scrolled up to keep the caret below the pinned line: {}", cv.scroll.0);
        std::fs::remove_file(path).unwrap();
    }
}

#[cfg(test)]
mod bracket_tests {
    use super::*;

    fn brackets(src: &str, lang: Lang) -> Brackets {
        Brackets::compute(src, lang, &tokens(src, lang))
    }

    /// The bracket characters of `src` with their levels, as the coloured runs say.
    fn levels(src: &str, lang: Lang) -> Vec<(char, u8)> {
        let runs = brackets(src, lang).colour(tokens(src, lang));
        runs.iter().filter_map(|&(s, _, k)| match k {
            Kind::Bracket(l) => Some((src[s..].chars().next().unwrap(), l)),
            _ => None,
        }).collect()
    }

    #[test]
    fn depth_picks_the_colour_and_cycles() {
        assert_eq!(levels("f(a[b{c}])", Lang::Rust), vec![('(', 0), ('[', 1), ('{', 2), ('}', 2), (']', 1), (')', 0)]);
        // a fourth level starts over; siblings share a level
        assert_eq!(levels("((((x))))", Lang::Rust).iter().map(|b| b.1).collect::<Vec<_>>(), vec![0, 1, 2, 0, 0, 2, 1, 0]);
        assert_eq!(levels("(a)(b)", Lang::Rust).iter().map(|b| b.1).collect::<Vec<_>>(), vec![0, 0, 0, 0]);
    }

    #[test]
    fn brackets_without_a_partner_are_unexpected() {
        assert_eq!(levels("a) b", Lang::Rust), vec![(')', UNEXPECTED)]);
        assert_eq!(levels("(a", Lang::Rust), vec![('(', UNEXPECTED)]);
        // `]` closes the `[` and leaves the `(` opened after it without a partner
        assert_eq!(levels("[ ( ]", Lang::Rust), vec![('[', 0), ('(', UNEXPECTED), (']', 0)]);
        // a closer of another kind than the open one finds no partner either
        assert_eq!(levels("( }", Lang::Rust), vec![('(', UNEXPECTED), ('}', UNEXPECTED)]);
    }

    #[test]
    fn strings_and_comments_have_no_brackets() {
        let src = "f(\"(\" /* ) */, ')') // (\n";
        assert_eq!(levels(src, Lang::Rust), vec![('(', 0), (')', 0)]);
        assert_eq!(levels("(a) # (b", Lang::Python), vec![('(', 0), (')', 0)]);
        // not in prose or in a shell script
        assert!(levels("a (b", Lang::Plain).is_empty() && levels("a (b", Lang::Markdown).is_empty());
        assert!(levels("case x in a) y;; esac", Lang::Shell).is_empty());
    }

    #[test]
    fn the_pair_next_to_the_caret_counts_characters_not_bytes() {
        // `<?php ` is six characters, 中文 two more but six bytes: `(` is character 8, `[` 10, `]` 12, `)` 13
        let b = brackets("<?php 中文(a[b])", Lang::Php);
        assert_eq!(b.pair_at(9), Some((8, 13)), "just after `(`");
        assert_eq!(b.pair_at(8), Some((8, 13)), "just before `(`");
        assert_eq!(b.pair_at(14), Some((13, 8)), "just after `)`");
        assert_eq!(b.pair_at(11), Some((10, 12)), "just after `[`");
        assert_eq!(b.pair_at(12), Some((12, 10)), "just before `]`");
        assert_eq!(b.pair_at(13), Some((12, 10)), "just after `]`: the bracket before the caret wins");
        assert_eq!(b.pair_at(0), None);
        assert_eq!(b.pair_at(7), None);
        // a bracket without a partner is not boxed
        assert_eq!(brackets("<?php (a", Lang::Php).pair_at(7), None);
    }

    #[test]
    fn analysis_colours_the_brackets_of_a_file() {
        let src = "<?php\nif ($a) { foo([1]); }\n";
        let a = analyze(src, Lang::Php);
        let found: Vec<_> = a.runs.iter().filter(|r| matches!(r.2, Kind::Bracket(_))).map(|r| &src[r.0..r.1]).collect();
        assert_eq!(found, vec!["(", ")", "{", "(", "[", "]", ")", "}"]);
        // runs stay in order, so the layout colours every one of them
        assert!(a.runs.windows(2).all(|w| w[0].1 <= w[1].0), "{:?}", a.runs);
        // and the problems and the blocks are still found from the plain runs
        assert!(a.diags.is_empty());
        let a = analyze("fn a() {\n    (\n}\n", Lang::Rust);
        assert!(!a.diags.is_empty());
    }

    #[test]
    fn the_pair_next_to_the_caret_is_boxed_when_the_editor_has_focus() {
        let path = std::env::temp_dir().join(format!("v9-pair-{}.php", std::process::id()));
        std::fs::write(&path, "<?php\nfoo(bar[1]);\n").unwrap();
        let mut cv = CodeView::default();
        cv.open(&path);
        let ctx = egui::Context::default();
        crate::ui::install_fonts(&ctx);
        let p = crate::theme::palette(true);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 720.));
        let boxes = |cv: &mut CodeView, focus: bool| {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    if focus {
                        let id = ui.make_persistent_id(("code_edit", &path));
                        ui.memory_mut(|m| m.request_focus(id));
                    }
                    cv.editor(ui, &[], &p)
                });
            });
            out.textures_delta.clear();
            // the outlines the pair is boxed with: one pixel wide, in the weak colour
            out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.stroke.width == 1.0 && r.stroke.color == p.weak => Some(r.rect),
                _ => None,
            }).collect::<Vec<_>>()
        };
        // the caret just after the `(` of `foo(`: character 9
        cv.select = Some((9, 9));
        for _ in 0..3 {
            boxes(&mut cv, true);
        }
        let found = boxes(&mut cv, true);
        assert_eq!(found.len(), 2, "{found:?}");
        // the `(` and the `)` are on one row, seven characters apart
        let (a, b) = (found[0], found[1]);
        assert!((a.top() - b.top()).abs() < 0.5 && (a.height() - editor_line()).abs() < 0.5, "{a:?} {b:?}");
        let w = a.width();
        assert!(((b.left() - a.left()).abs() - 7.0 * w).abs() < 1.0, "{a:?} {b:?}");
        // not at a bracket: nothing is boxed
        cv.select = Some((12, 12));
        for _ in 0..3 {
            boxes(&mut cv, true);
        }
        assert!(boxes(&mut cv, true).is_empty());
        std::fs::remove_file(path).unwrap();
    }
}

#[cfg(test)]
mod php_tests {
    use super::*;

    /// The words of PHP `src` that are coloured, with the colour, in order.
    fn php(src: &str) -> Vec<(&str, Kind)> {
        tokens(src, Lang::Php).into_iter().filter(|r| !matches!(r.2, Kind::Html | Kind::Str | Kind::Comment | Kind::Number)).map(|(s, e, k)| (&src[s..e], k)).collect()
    }

    fn has(src: &str, word: &str, kind: Kind) -> bool {
        php(src).contains(&(word, kind))
    }

    #[test]
    fn keywords_split_into_flow_control_and_declarations() {
        let src = "<?php\nfinal class A extends B {\n    public function f(string $s): void {\n        if ($s) { return new self; }\n        throw new E();\n    }\n}\n";
        for w in ["if", "return", "new", "throw"] {
            assert!(has(src, w, Kind::Control), "{w}");
        }
        for w in ["final", "class", "extends", "public", "function", "string", "void", "self", "<?php"] {
            assert!(has(src, w, Kind::Keyword), "{w}");
        }
        // keywords are not case sensitive
        assert!(has("<?php IF ($a) { RETURN TRUE; }", "IF", Kind::Control) && has("<?php IF ($a) { RETURN TRUE; }", "TRUE", Kind::Keyword));
    }

    #[test]
    fn calls_and_declared_functions_are_functions() {
        let src = "<?php\nfunction run($a) { return strlen(trim($a)) + $this->count($a) + Foo::make(1) + \\strtolower($a); }\n";
        for w in ["run", "strlen", "trim", "count", "make", "strtolower"] {
            assert!(has(src, w, Kind::Function), "{w}");
        }
        // language constructs followed by `(` stay keywords; `$f(` is a variable
        let src = "<?php\nif (isset($a) && empty($b)) { array(1); $f(2); }\n";
        assert!(has(src, "if", Kind::Control) && has(src, "isset", Kind::Keyword) && has(src, "empty", Kind::Keyword) && has(src, "array", Kind::Keyword));
        assert!(!php(src).iter().any(|(w, _)| *w == "f"));
        // a name with a gap before the parenthesis is not taken for a call (it may be prose)
        assert!(!has("<?php\n$x = foo ($a);", "foo", Kind::Function));
    }

    #[test]
    fn members_are_functions_when_called_and_variables_otherwise() {
        let src = "<?php\n$a->size = $a->items;\n$a\n    ->first()\n    ?->second();\n";
        assert!(has(src, "size", Kind::Variable) && has(src, "items", Kind::Variable), "{:?}", php(src));
        assert!(has(src, "first", Kind::Function) && has(src, "second", Kind::Function));
        // a member that is spelled like a keyword is not one
        let k = php("<?php\n$a->list = $a->print;");
        assert!(k.contains(&("list", Kind::Variable)) && k.contains(&("print", Kind::Variable)));
    }

    #[test]
    fn constants_and_class_names() {
        let src = "<?php\n$x = [CURLOPT_TIMEOUT => PHP_EOL, self::MAX_BYTES, Status::Active, Foo::class, Foo::make()];\n$o = new BusinessException('x');\n$p = new static;\n";
        for w in ["CURLOPT_TIMEOUT", "PHP_EOL", "MAX_BYTES", "Active"] {
            assert!(has(src, w, Kind::Constant), "{w}");
        }
        assert!(has(src, "class", Kind::Keyword), "`Foo::class`");
        // `Foo` before `::` and after `new` is a class, also in lower case
        assert!(has(src, "Foo", Kind::Type) && has(src, "Status", Kind::Type) && has(src, "BusinessException", Kind::Type));
        assert!(has("<?php\n$o = new foo();", "foo", Kind::Type));
        // `new static` and `new self` keep their keyword colour
        assert!(has(src, "static", Kind::Keyword) && !has(src, "static", Kind::Type));
        assert!(has("<?php\nclass A extends B implements C, D {}", "B", Kind::Type) && has("<?php\nclass A extends B implements C, D {}", "A", Kind::Type));
        // a one-letter name is not a constant
        assert!(!has("<?php\nfoo(A);", "A", Kind::Constant));
    }

    #[test]
    fn this_is_a_keyword_and_the_other_variables_are_variables() {
        let src = "<?php\n$this->x = $count + $class;\n";
        let k = tokens(src, Lang::Php);
        assert!(k.iter().any(|&(s, e, k)| &src[s..e] == "$this" && k == Kind::Keyword));
        // the `$` is part of the variable; a property is a variable too
        let k = php(src);
        assert!(k.contains(&("$count", Kind::Variable)) && k.contains(&("$class", Kind::Variable)) && k.contains(&("x", Kind::Variable)), "{k:?}");
    }

    #[test]
    fn html_outside_the_tags_is_not_code() {
        // apostrophes and parentheses in the HTML must not start strings or colour words
        let src = "<p>Don't (panic) if</p>\n<?php if ($a): ?>\n  <b>it's here</b>\n<?php endif; ?>\n<?= strlen($x) ?>\n";
        let k = tokens(src, Lang::Php);
        assert!(!k.iter().any(|r| r.2 == Kind::Str), "{k:?}");
        assert!(k.iter().filter(|r| r.2 == Kind::Html).count() >= 3);
        assert!(has(src, "if", Kind::Control) && has(src, "endif", Kind::Control) && has(src, "strlen", Kind::Function));
        assert!(!php(src).iter().any(|(w, _)| *w == "Don" || *w == "panic"));
        // the tags are keywords, and no tag at all means no code
        assert!(has(src, "<?php", Kind::Keyword) && has(src, "?>", Kind::Keyword) && has(src, "<?=", Kind::Keyword));
        assert!(php("if ($a) { return; }\n").is_empty());
        // `<?xml` is not an open tag
        assert!(php("<?xml version=\"1.0\"?>\n").is_empty());
    }

    #[test]
    fn a_line_comment_ends_at_the_close_tag_and_attributes_are_not_comments() {
        let src = "<?php // note ?> text <?php foo();\n#[Route('/x')]\nfunction f() {}\n";
        let k = tokens(src, Lang::Php);
        assert!(k.iter().any(|&(s, e, k)| &src[s..e] == "// note " && k == Kind::Comment), "{k:?}");
        assert!(has(src, "foo", Kind::Function));
        assert!(!k.iter().any(|&(s, e, k)| k == Kind::Comment && src[s..e].starts_with("#[")));
        assert!(has(src, "Route", Kind::Type));
    }

    #[test]
    fn the_screenshot_code_reads_like_vs_code() {
        let src = "<?php\n$curl = curl_init($url);\ncurl_setopt_array($curl, [\n    CURLOPT_TIMEOUT => 120,\n    CURLOPT_WRITEFUNCTION => static function ($handle, string $data) use ($file, &$bytes) {\n        if ($bytes > self::MAX_BYTES) { return 0; }\n        return fwrite($file, $data);\n    },\n]);\n$status = (int)curl_getinfo($curl, CURLINFO_HTTP_CODE);\nif ($status === 404) throw new BusinessException('x', 404);\n";
        for (w, k) in [("curl_init", Kind::Function), ("curl_setopt_array", Kind::Function), ("CURLOPT_TIMEOUT", Kind::Constant), ("CURLINFO_HTTP_CODE", Kind::Constant), ("static", Kind::Keyword), ("function", Kind::Keyword),
            ("string", Kind::Keyword), ("use", Kind::Keyword), ("if", Kind::Control), ("self", Kind::Keyword), ("MAX_BYTES", Kind::Constant), ("return", Kind::Control), ("fwrite", Kind::Function),
            ("int", Kind::Keyword), ("curl_getinfo", Kind::Function), ("throw", Kind::Control), ("new", Kind::Control), ("BusinessException", Kind::Type)] {
            assert!(has(src, w, k), "{w} {k:?}");
        }
    }
}

#[cfg(test)]
mod fold_tests {
    use super::*;

    fn range(open: u32, first: u32, last: u32) -> FoldRange {
        FoldRange { open, first, last }
    }

    #[test]
    fn folded_lines_take_no_row() {
        let mut f = Folds::default();
        f.add(range(2, 3, 5));
        f.add(range(9, 10, 11));
        // shown: 0 1 2 | 6 7 8 9 | 12
        assert_eq!((0..13).map(|l| f.row(l)).collect::<Vec<_>>(), vec![0, 1, 2, 3, 3, 3, 3, 4, 5, 6, 7, 7, 7]);
        assert_eq!((0..8).map(|r| f.line(r)).collect::<Vec<_>>(), vec![0, 1, 2, 6, 7, 8, 9, 12]);
        assert!(f.hidden(3) && f.hidden(5) && f.hidden(11) && !f.hidden(2) && !f.hidden(6) && !f.hidden(12));
        assert_eq!(f.at_open(2), Some(&range(2, 3, 5)));
        assert!(f.at_open(3).is_none());
        assert_eq!(f.closing(6).map(|r| r.open), Some(2));
        assert_eq!(f.container(4).map(|r| r.open), Some(2));
        // the same in one pass
        assert_eq!(f.rows(13), (0..13).map(|l| f.row(l) as u32).collect::<Vec<_>>());
        assert_eq!(Folds::default().rows(4), vec![0, 1, 2, 3]);
        // nothing folded: rows are lines
        assert_eq!((Folds::default().row(7), Folds::default().line(7)), (7, 7));
    }

    #[test]
    fn nested_folds_are_one() {
        let mut f = Folds::default();
        f.add(range(5, 6, 8));
        // a fold inside an existing one changes nothing; one that holds it replaces it
        f.add(range(6, 7, 7));
        assert_eq!(f, { let mut g = Folds::default(); g.add(range(5, 6, 8)); g });
        f.add(range(1, 2, 12));
        assert!(f.at_open(5).is_none() && f.at_open(1).is_some());
        assert!(f.reveal(4) && f.is_empty());
        assert!(!f.reveal(4));
    }

    #[test]
    fn folds_follow_edits() {
        let folds = || { let mut f = Folds::default(); f.add(range(2, 3, 5)); f.add(range(9, 10, 11)); f };
        // a line added after line 1: both move down
        let mut f = folds();
        f.edited(1, 1);
        assert_eq!((f.at_open(3).map(|r| (r.first, r.last)), f.at_open(10).map(|r| (r.first, r.last))), (Some((4, 6)), Some((11, 12))));
        // one added at the line that opens a fold opens it; a line added below leaves it
        let mut f = folds();
        f.edited(2, 1);
        assert!(f.at_open(2).is_none() && f.at_open(10).is_some());
        let mut f = folds();
        f.edited(7, 2);
        assert!(f.at_open(2).is_some() && f.at_open(11).is_some());
        // two lines cut after line 6 take the second fold with them and move nothing of the first
        let mut f = folds();
        f.edited(7, -2);
        assert!(f.at_open(2).is_some() && f.at_open(9).is_none());
        // two lines cut above both move them up
        let mut f = folds();
        f.edited(0, -1);
        assert!(f.at_open(1).is_some() && f.at_open(8).is_some());
    }

    #[test]
    fn the_hidden_bytes_are_whole_lines() {
        let text = "a\n{\nb\nc\n}\nd\n";
        let mut f = Folds::default();
        f.add(range(1, 2, 3));
        assert_eq!(f.byte_ranges(text), vec![(4, 8)]);
        assert_eq!(&text[4..8], "b\nc\n");
        assert!(Folds::default().byte_ranges(text).is_empty());
        // a fold that runs to the end of the text
        let mut f = Folds::default();
        f.add(range(0, 1, 2));
        assert_eq!(f.byte_ranges("x:\n  a\n  b"), vec![(3, 10)]);
    }

    #[test]
    fn blocks_fold_to_the_line_before_the_closing_bracket() {
        let s = Scopes::compute(PHP_SRC, Lang::Php, &tokens(PHP_SRC, Lang::Php));
        // the class `{` is alone on line 2; its closing `}` is line 12 and stays shown
        assert_eq!(s.fold_at(2), Some(range(2, 3, 11)));
        assert_eq!(s.fold_at(4), Some(range(4, 5, 10)));
        // `if ($a ||` over two lines opens on the second
        assert_eq!(s.fold_at(6), Some(range(6, 7, 8)));
        assert_eq!(s.fold_at(5), None);
        assert_eq!(s.fold_at(7), None);
        // the innermost block around a line, then the next one when that is refused
        assert_eq!(s.fold_around(7, |_| false).map(|r| r.open), Some(6));
        assert_eq!(s.fold_around(7, |r| r.open == 6).map(|r| r.open), Some(4));
        assert_eq!(s.fold_around(10, |_| false).map(|r| r.open), Some(4));
        assert_eq!(s.all_folds().len(), 3);
        // one line between the brackets is a fold of nothing
        assert_eq!(Scopes::compute("{\n}\n", Lang::Rust, &[]).fold_at(0), None);
    }

    const PHP_SRC: &str = "<?php\nclass Svc\n{\n    public function run()\n    {\n        if ($a ||\n            $b) {\n            foo();\n            bar();\n        }\n        return 1;\n    }\n}\n";

    #[test]
    fn indented_blocks_fold_to_their_last_line() {
        let src = "class A:\n    def f(self):\n        x = 1\n        return x\n\n    def g(self):\n        pass\n";
        let s = Scopes::compute(src, Lang::Python, &[]);
        assert_eq!(s.fold_at(1), Some(range(1, 2, 3)));
        assert_eq!(s.fold_at(0), Some(range(0, 1, 6)));
        assert_eq!(s.fold_at(2), None);
    }

    #[test]
    fn folded_text_is_laid_out_without_height() {
        let ctx = egui::Context::default();
        crate::ui::install_fonts(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let font = editor_font();
            let text = "a\n{\nb\nc\n}\nd";
            let runs = [(0, 1, Kind::Keyword), (4, 5, Kind::Keyword)];
            let plain = layout_job(text, &runs, &font, Color32::WHITE, true);
            let folded = layout_job_folded(text, &runs, &font, Color32::WHITE, true, &[(4, 8)]);
            // the same characters, so the same offsets
            assert_eq!(folded.text, plain.text);
            let (p, f) = ui.fonts_mut(|fo| (fo.layout_job(plain), fo.layout_job(folded)));
            assert_eq!(p.rows.len(), f.rows.len());
            assert!((p.rect.height() - f.rect.height() - 2.0 * editor_line()).abs() < 0.5, "{} {}", p.rect.height(), f.rect.height());
            assert_eq!((f.rows[2].size.y, f.rows[3].size.y), (0.0, 0.0));
            assert_eq!(f.rows[4].pos.y, 2.0 * editor_line());
            // the cursor of a character in the folded text is still valid
            assert_eq!(f.end().index.0, 11);
        });
        out.textures_delta.clear();
    }

    /// A file of `blocks` five-line functions, open in a window.
    struct Harness {
        cv: CodeView,
        ctx: egui::Context,
        p: crate::theme::Palette,
        path: PathBuf,
        text: String,
        roots: Vec<PathBuf>,
        /// The folder everything of this test is in.
        dir: PathBuf,
    }

    impl Harness {
        fn new(blocks: usize) -> Harness {
            let mut text = String::new();
            for i in 0..blocks {
                text.push_str(&format!("fn f{i}() {{\n    let a = 1;\n    let b = 2;\n    let c = 3;\n}}\n"));
            }
            Harness::with_text(&format!("fold-{blocks}.rs"), text)
        }

        /// A file called `name` (a folder may come before it) with `text`; the temporary folder is the project.
        fn with_text(name: &str, text: String) -> Harness {
            static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!("v9-{}-{}", std::process::id(), COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &text).unwrap();
            let mut cv = CodeView::default();
            cv.open(&path);
            let ctx = egui::Context::default();
            crate::ui::install_fonts(&ctx);
            Harness { cv, ctx, p: crate::theme::palette(true), path, text, roots: vec![dir.clone()], dir }
        }

        fn frame(&mut self, events: Vec<egui::Event>, focus: bool) -> egui::FullOutput {
            let Harness { cv, ctx, p, path, roots, .. } = self;
            let mut out = ctx.run_ui(egui::RawInput { events, screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 720.))), ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    if focus {
                        let id = ui.make_persistent_id(("code_edit", &*path));
                        ui.memory_mut(|m| m.request_focus(id));
                    }
                    cv.editor(ui, roots, p)
                });
            });
            out.textures_delta.clear();
            out
        }

        fn frames(&mut self, n: usize, focus: bool) -> egui::FullOutput {
            let mut out = self.frame(vec![], focus);
            for _ in 1..n {
                out = self.frame(vec![], focus);
            }
            out
        }

        /// The character offset where line `line` starts.
        fn at(&self, line: usize) -> usize {
            self.text.lines().take(line).map(|l| l.chars().count() + 1).sum()
        }

        fn gutter(out: &egui::FullOutput) -> String {
            out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text().starts_with("1\n") => Some(t.galley.text().to_string()),
                _ => None,
            }).next().unwrap_or_default()
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.dir).ok();
        }
    }

    fn fold_second_function(h: &mut Harness) {
        let f = h.cv.tabs[0].scopes.fold_at(5).expect("`fn f1() {` opens a block");
        assert_eq!(f, range(5, 6, 8));
        h.cv.tabs[0].folds.add(f);
    }

    #[test]
    fn a_fold_takes_its_lines_out_of_the_window_in_both_layouts() {
        for blocks in [3, 100] {
            let mut h = Harness::new(blocks);
            let open = h.frames(3, false);
            let height = h.cv.scroll.2;
            assert!(Harness::gutter(&open).starts_with("1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n"), "{}", Harness::gutter(&open));
            fold_second_function(&mut h);
            let out = h.frames(3, false);
            // three lines fewer in the window, and in the numbers
            assert!((height - h.cv.scroll.2 - 3.0 * editor_line()).abs() < 1.0, "{blocks}: {height} -> {}", h.cv.scroll.2);
            let numbers = Harness::gutter(&out);
            assert!(numbers.starts_with("1\n2\n3\n4\n5\n6\n10\n11\n"), "{blocks}: {numbers:?}");
            // the text and its offsets are untouched
            assert_eq!(h.cv.tabs[0].text, h.text);
        }
    }

    #[test]
    fn a_caret_inside_a_fold_opens_it() {
        for blocks in [3, 100] {
            let mut h = Harness::new(blocks);
            h.frames(2, false);
            fold_second_function(&mut h);
            h.frames(2, false);
            assert!(!h.cv.tabs[0].folds.is_empty());
            // a search hit or a jump to a problem inside it
            h.cv.select = Some((h.at(7), h.at(7)));
            h.frames(3, true);
            assert!(h.cv.tabs[0].folds.is_empty(), "{blocks}");
        }
    }

    #[test]
    fn the_arrow_keys_step_over_a_fold() {
        let mut h = Harness::new(3);
        h.frames(2, false);
        fold_second_function(&mut h);
        h.cv.select = Some((h.at(5), h.at(5)));
        h.frames(3, true);
        let key = |key, pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
        h.frame(vec![key(Key::ArrowDown, true), key(Key::ArrowDown, false)], true);
        h.frames(3, true);
        assert_eq!(h.cv.cursor.0, 10, "on the closing `}}` (line 10 from 1)");
        assert!(!h.cv.tabs[0].folds.is_empty(), "the fold stays");
        h.frame(vec![key(Key::ArrowUp, true), key(Key::ArrowUp, false)], true);
        h.frames(3, true);
        assert_eq!(h.cv.cursor.0, 6, "back on the line that shows the fold");
        assert!(!h.cv.tabs[0].folds.is_empty());
    }

    #[test]
    fn shift_and_the_arrow_keys_select_over_a_fold_without_opening_it() {
        let mut h = Harness::new(3);
        h.frames(2, false);
        fold_second_function(&mut h);
        h.cv.select = Some((h.at(5), h.at(5)));
        h.frames(3, true);
        let shifted = egui::Modifiers { shift: true, ..Default::default() };
        let key = |key, pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: shifted };
        h.frame(vec![key(Key::ArrowDown, true), key(Key::ArrowDown, false)], true);
        h.frames(3, true);
        // from the start of the fold's line to the closing `}`: the folded lines are inside
        assert_eq!(h.cv.cursor.0, 10);
        assert!(h.cv.tabs[0].anchor_at == h.at(5) && h.cv.tabs[0].caret_at > h.at(8), "{} {}", h.cv.tabs[0].anchor_at, h.cv.tabs[0].caret_at);
        assert!(!h.cv.tabs[0].folds.is_empty(), "the fold stays");
        // and back
        h.frame(vec![key(Key::ArrowUp, true), key(Key::ArrowUp, false)], true);
        h.frames(3, true);
        assert_eq!(h.cv.cursor.0, 6);
        assert!(!h.cv.tabs[0].folds.is_empty());
    }

    #[test]
    fn cmd_k_chords_fold_and_open_by_kind_and_level() {
        let src = "// region R\n/* a\n   b */\nfn outer() {\n    fn inner() {\n        1;\n    }\n    2;\n}\n// endregion\nfn other() {\n    3;\n}\n";
        let mut h = Harness::with_text("chords.rs", src.to_string());
        h.frames(3, false);
        h.cv.select = Some((h.at(12), h.at(12)));
        h.frames(3, true);
        let cmd = egui::Modifiers { command: true, ..Default::default() };
        let press = |key| vec![egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: cmd }];
        let chord = |h: &mut Harness, second: Key| {
            h.frame(press(Key::K), true);
            h.frame(press(second), true);
            h.frames(2, true);
        };
        let opens = |h: &Harness| -> Vec<u32> {
            let mut v: Vec<u32> = h.cv.tabs[0].folds.opens().collect();
            v.sort();
            v
        };
        // everything, then nothing
        chord(&mut h, Key::Num0);
        assert_eq!(opens(&h), vec![0, 10], "a fold that holds the others hides them: the region, and `other` after it");
        chord(&mut h, Key::J);
        assert!(opens(&h).is_empty());
        // by level: 1 is the region and `other`, 2 the comment and `outer`, 3 `inner`
        chord(&mut h, Key::Num1);
        assert_eq!(opens(&h), vec![0, 10]);
        chord(&mut h, Key::J);
        chord(&mut h, Key::Num2);
        assert_eq!(opens(&h), vec![1, 3]);
        chord(&mut h, Key::J);
        chord(&mut h, Key::Num3);
        assert_eq!(opens(&h), vec![4]);
        chord(&mut h, Key::J);
        // regions and comments
        chord(&mut h, Key::Num8);
        assert_eq!(opens(&h), vec![0]);
        chord(&mut h, Key::Num9);
        assert!(opens(&h).is_empty());
        chord(&mut h, Key::Slash);
        assert_eq!(opens(&h), vec![1]);
        chord(&mut h, Key::J);
        // the block at the caret: L toggles it, [ and ] fold and open it with what is inside
        h.cv.select = Some((h.at(5), h.at(5)));
        h.frames(3, true);
        chord(&mut h, Key::L);
        assert_eq!(opens(&h), vec![4]);
        chord(&mut h, Key::L);
        assert!(opens(&h).is_empty());
        h.cv.select = Some((h.at(7), h.at(7)));
        h.frames(3, true);
        chord(&mut h, Key::OpenBracket);
        assert_eq!(opens(&h), vec![3], "`outer`, which holds `inner`");
        chord(&mut h, Key::CloseBracket);
        assert!(opens(&h).is_empty());
        // a second key with no Cmd+K before it is no chord
        h.frame(press(Key::Num0), true);
        h.frames(2, true);
        assert!(opens(&h).is_empty());
    }

    #[test]
    fn a_fold_follows_lines_added_above_it() {
        let mut h = Harness::new(3);
        h.frames(2, false);
        fold_second_function(&mut h);
        h.cv.select = Some((h.at(1), h.at(1)));
        h.frames(3, true);
        let enter = |pressed| egui::Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
        h.frame(vec![enter(true), enter(false)], true);
        h.frames(3, true);
        assert_eq!(h.cv.tabs[0].text.lines().count(), h.text.lines().count() + 1);
        assert!(h.cv.tabs[0].folds.at_open(6).is_some(), "it opens one line lower now");
        assert!(h.cv.tabs[0].folds.at_open(5).is_none());
    }

    #[test]
    fn the_shortcuts_fold_and_open() {
        let mut h = Harness::new(3);
        h.frames(2, false);
        h.cv.select = Some((h.at(6), h.at(6)));
        h.frames(3, true);
        let mods = egui::Modifiers { command: true, alt: true, ..Default::default() };
        let press = |key, modifiers| vec![egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }];
        // Cmd+Alt+[ with the caret in `fn f1`
        h.frame(press(Key::OpenBracket, mods), true);
        h.frames(2, true);
        assert!(h.cv.tabs[0].folds.at_open(5).is_some());
        assert_eq!(h.cv.cursor.0, 6, "the caret moved to the line that shows the fold");
        // Cmd+Alt+] opens it
        h.frame(press(Key::CloseBracket, mods), true);
        h.frames(2, true);
        assert!(h.cv.tabs[0].folds.is_empty());
        // with Shift: every block
        h.frame(press(Key::OpenBracket, egui::Modifiers { shift: true, ..mods }), true);
        h.frames(2, true);
        assert!(h.cv.tabs[0].folds.at_open(0).is_some() && h.cv.tabs[0].folds.at_open(10).is_some());
        h.frame(press(Key::CloseBracket, egui::Modifiers { shift: true, ..mods }), true);
        h.frames(2, true);
        assert!(h.cv.tabs[0].folds.is_empty());
    }

    #[test]
    fn the_line_of_the_caret_is_lit() {
        let mut h = Harness::new(3);
        h.frames(2, false);
        h.cv.select = Some((h.at(2), h.at(2)));
        h.frames(3, true);
        let out = h.frames(2, true);
        let lit: Vec<_> = out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Vec(v) if v.len() == 3 => match &v[0] {
                egui::Shape::Rect(r) if (r.rect.height() - editor_line()).abs() < 0.5 => Some(r.rect),
                _ => None,
            },
            _ => None,
        }).collect();
        assert_eq!(lit.len(), 1, "{lit:?}");
        // line 3 from 1: two rows down from the top of the text
        let top = out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text().starts_with("1\n") => Some(t.pos.y),
            _ => None,
        }).next().unwrap();
        assert!((lit[0].top() - top - 2.0 * editor_line()).abs() < 2.0, "{} {}", lit[0].top(), top);
    }

    const CRUMB_PHP: &str = "<?php\nnamespace App;\n\nfinal class Svc extends Base\n{\n    public function run($a)\n    {\n        $f = function () use ($a) {\n            return 1;\n        };\n        if ($a) {\n            foo();\n        }\n    }\n\n    private static function make(): static\n    {\n        return new static();\n    }\n}\n";

    /// The one-line texts drawn in the window, where they are.
    fn shown(out: &egui::FullOutput) -> Vec<(String, egui::Pos2)> {
        out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.rows.len() == 1 && t.galley.text().len() < 40 => Some((t.galley.text().to_string(), t.pos)),
            _ => None,
        }).collect()
    }

    fn click(h: &mut Harness, at: egui::Pos2) {
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        h.frame(vec![egui::Event::PointerMoved(at), button(true)], true);
        h.frame(vec![button(false)], true);
    }

    fn at(out: &egui::FullOutput, name: &str) -> egui::Pos2 {
        shown(out).into_iter().find(|(t, _)| t == name).unwrap_or_else(|| panic!("{name} is not on screen")).1 + egui::vec2(6.0, 6.0)
    }

    #[test]
    fn the_breadcrumbs_follow_the_caret_and_open_a_list_of_the_symbols_next_to_one() {
        let mut h = Harness::with_text("crumbs/Svc.php", CRUMB_PHP.to_string());
        h.frames(2, false);
        // the caret on `foo();`, inside `run`
        h.cv.select = Some((h.at(11), h.at(11)));
        h.frames(4, true);
        let out = h.frames(2, true);
        let names: Vec<String> = shown(&out).into_iter().map(|s| s.0).collect();
        for part in ["crumbs", "Svc.php", "Svc", "run"] {
            assert!(names.iter().any(|n| n == part), "{part} in {names:?}");
        }
        assert!(!names.iter().any(|n| n == "make"), "{names:?}");
        // a click on `run` lists the methods of the class
        click(&mut h, at(&out, "run"));
        let out = h.frames(2, true);
        assert!(shown(&out).iter().any(|(t, _)| t == "make"), "{:?}", shown(&out));
        // picking one goes there
        click(&mut h, at(&out, "make"));
        h.frames(4, true);
        assert_eq!(h.cv.tabs[0].caret_line, 15);
        assert_eq!(h.cv.cursor.0, 16);
        let names: Vec<String> = shown(&h.frames(2, true)).into_iter().map(|s| s.0).collect();
        assert!(names.contains(&"make".to_string()) && !names.contains(&"run".to_string()), "{names:?}");
    }

    #[test]
    fn the_file_name_lists_every_symbol_and_a_folder_goes_to_the_explorer() {
        let mut h = Harness::with_text("crumbs2/Svc.php", CRUMB_PHP.to_string());
        h.frames(3, false);
        let out = h.frames(2, false);
        click(&mut h, at(&out, "Svc.php"));
        let list: Vec<String> = shown(&h.frames(2, true)).into_iter().map(|s| s.0).collect();
        // the class, indented under nothing, and its two methods
        assert!(list.iter().any(|t| t == "Svc") && list.iter().any(|t| t.trim() == "run") && list.iter().any(|t| t.trim() == "make"), "{list:?}");
        // Esc closes it; a folder crumb lists what is next to the folder, and a pick of a folder reveals it
        h.frame(vec![egui::Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }], false);
        let out = h.frames(2, false);
        click(&mut h, at(&out, "crumbs2"));
        let out = h.frames(2, true);
        let list: Vec<String> = shown(&out).into_iter().map(|s| s.0).collect();
        assert!(list.iter().any(|t| t == "crumbs2/"), "{list:?}");
        assert!(h.cv.reveal.is_none());
        click(&mut h, at(&out, "crumbs2/"));
        h.frames(2, true);
        assert_eq!(h.cv.reveal.as_deref(), h.path.parent());
        assert!(h.cv.expanded.contains(&h.dir), "the folders above it are opened");
        assert!(h.cv.file_front, "the file stays in front");
    }

    #[test]
    fn a_long_path_loses_its_first_folders() {
        let mut h = Harness::with_text("a-folder-with-a-long-name/another-quite-long-folder-name/and-one-more/Svc.php", CRUMB_PHP.to_string());
        // a narrow window: the folders go, the file stays
        let mut out = h.ctx.run_ui(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300., 400.))), ..Default::default() }, |ui| {
            egui::CentralPanel::default().show(ui, |ui| h.cv.editor(ui, &h.roots, &h.p));
        });
        out.textures_delta.clear();
        let names: Vec<String> = shown(&out).into_iter().map(|s| s.0).collect();
        assert!(names.iter().any(|n| n == "Svc.php") && names.iter().any(|n| n == "…"), "{names:?}");
        assert!(!names.iter().any(|n| n.starts_with("a-folder")), "{names:?}");
    }

    /// A new window on the same project: it knows only what the folds memory kept.
    fn reopen(h: &mut Harness) {
        let mut cv = CodeView::default();
        cv.fold_memory = h.cv.fold_memory.clone();
        cv.open(&h.path);
        h.cv = cv;
    }

    #[test]
    fn folds_are_remembered_and_put_back_when_the_file_is_opened_again() {
        let mut h = Harness::new(3);
        h.frames(3, false);
        assert!(h.cv.fold_memory.is_empty() && !h.cv.fold_memory_dirty, "opening a file remembers nothing");
        fold_second_function(&mut h);
        h.frames(2, false);
        assert!(h.cv.fold_memory_dirty);
        assert_eq!(h.cv.fold_memory.len(), 1);
        assert_eq!(h.cv.fold_memory[0].0, h.path.to_string_lossy());
        assert_eq!(h.cv.fold_memory[0].1.iter().map(|f| f.0).collect::<Vec<_>>(), vec![5]);

        reopen(&mut h);
        assert!(h.cv.tabs[0].folds.is_empty());
        h.frames(3, false);
        assert_eq!(h.cv.tabs[0].folds.at_open(5), Some(&range(5, 6, 8)));
        assert!(h.cv.tabs[0].folds.at_open(0).is_none());
        // the restored fold is not news
        assert!(!h.cv.fold_memory_dirty);

        // opening it makes the file forgotten
        h.cv.tabs[0].folds.remove_open(5);
        h.frames(2, false);
        assert!(h.cv.fold_memory_dirty && h.cv.fold_memory.is_empty());
        reopen(&mut h);
        h.frames(3, false);
        assert!(h.cv.tabs[0].folds.is_empty());
    }

    #[test]
    fn a_file_that_changed_is_not_folded_in_the_wrong_place() {
        let mut h = Harness::new(3);
        h.frames(3, false);
        fold_second_function(&mut h);
        h.frames(2, false);
        // the same lines with another text on the one the fold opens on: not that block any more
        let changed = h.text.replace("fn f1() {", "fn renamed() {");
        std::fs::write(&h.path, &changed).unwrap();
        reopen(&mut h);
        h.frames(3, false);
        assert!(h.cv.tabs[0].folds.is_empty());
        // lines added above move the block: it is not found at the old line either
        std::fs::write(&h.path, format!("// new\n{}", h.text)).unwrap();
        reopen(&mut h);
        h.frames(3, false);
        assert!(h.cv.tabs[0].folds.is_empty());
        // a change elsewhere in the file leaves it
        std::fs::write(&h.path, h.text.replace("let c = 3;\n}\nfn f2", "let c = 4;\n}\nfn f2")).unwrap();
        reopen(&mut h);
        h.frames(3, false);
        assert!(h.cv.tabs[0].folds.at_open(5).is_some());
    }

    #[test]
    fn a_line_with_other_scripts_is_a_fingerprint_too() {
        let mut h = Harness::with_text("zh.rs", "// 中文注释，一行\nfn 你好() {\n    let a = 1;\n    let b = 2;\n}\n".to_string());
        h.frames(3, false);
        let r = h.cv.tabs[0].scopes.fold_at(1).expect("the block is found");
        h.cv.tabs[0].folds.add(r);
        h.frames(2, false);
        assert_eq!(h.cv.fold_memory.len(), 1);
        reopen(&mut h);
        h.frames(3, false);
        assert!(h.cv.tabs[0].folds.at_open(1).is_some());
    }

    #[test]
    fn the_memory_keeps_the_files_used_last() {
        let mut h = Harness::new(3);
        h.cv.fold_memory = (0..200).map(|i| (format!("/old/{i}.rs"), vec![(1, 1)])).collect();
        h.frames(3, false);
        fold_second_function(&mut h);
        h.frames(2, false);
        assert_eq!(h.cv.fold_memory.len(), 200);
        assert_eq!(h.cv.fold_memory.last().map(|f| f.0.clone()), Some(h.path.to_string_lossy().into_owned()));
        assert_eq!(h.cv.fold_memory[0].0, "/old/1.rs", "the file used longest ago went");
    }

    #[test]
    fn the_memory_is_saved_with_the_state_and_old_files_still_load() {
        let state = crate::model::State { code_folds: vec![("/a/b.rs".into(), vec![(5, u64::MAX), (9, 7)])], ..Default::default() };
        let json = serde_json::to_string(&state).unwrap();
        let back: crate::model::State = serde_json::from_str(&json).unwrap();
        assert_eq!(back.code_folds, state.code_folds);
        let mut old = serde_json::to_value(crate::model::State::default()).unwrap();
        old.as_object_mut().unwrap().remove("code_folds");
        let loaded: crate::model::State = serde_json::from_value(old).unwrap();
        assert!(loaded.code_folds.is_empty());
        // a line's fingerprint ignores its indentation and is the same on every run
        assert_eq!(line_key("    fn f1() {"), line_key("fn f1() {  "));
        assert_ne!(line_key("fn f1() {"), line_key("fn f2() {"));
        assert_eq!(line_key("abc"), 0xe71f_a219_0541_574b);
    }

    /// The minimap's blocks as `(top, left)` of every filled rectangle in its column (92 points wide, at the right).
    fn minimap_blocks_at(out: &egui::FullOutput) -> Vec<egui::Rect> {
        let mut rects = Vec::new();
        fn walk(s: &egui::Shape, rects: &mut Vec<egui::Rect>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, rects)),
                egui::Shape::Rect(r) if r.rect.height() < 4.0 && r.rect.width() < 100.0 => rects.push(r.rect),
                _ => {}
            }
        }
        out.shapes.iter().for_each(|s| walk(&s.shape, &mut rects));
        rects
    }

    #[test]
    fn the_minimap_gets_shorter_with_the_folds() {
        let mut h = Harness::new(8);
        let open = h.frames(3, false);
        let bottom = |out: &egui::FullOutput| {
            let mut r = minimap_blocks_at(out);
            r.retain(|r| r.left() > 700.0);
            r.iter().map(|r| r.bottom()).fold(0.0f32, f32::max)
        };
        let before = bottom(&open);
        assert!(before > 0.0);
        // every function folded: 40 lines are 16 rows, and the pitch is at its limit both times
        for open in (0..8).map(|n| n * 5) {
            let r = h.cv.tabs[0].scopes.fold_at(open).unwrap();
            h.cv.tabs[0].folds.add(r);
        }
        let folded = h.frames(3, false);
        let after = bottom(&folded);
        assert!(after > 0.0 && after < before * 0.6, "the last block was at {before} and is at {after}");
        // and the blocks of the hidden lines are not drawn
        let count = |out: &egui::FullOutput| minimap_blocks_at(out).into_iter().filter(|r| r.left() > 700.0).count();
        assert!(count(&folded) < count(&open));
    }
}

#[cfg(test)]
mod symbol_tests {
    use super::*;

    fn symbols(src: &str, lang: Lang) -> Symbols {
        Symbols::compute(src, lang, &Scopes::compute(src, lang, &tokens(src, lang)))
    }

    /// (name, kind, depth) of every symbol.
    fn outline(src: &str, lang: Lang) -> Vec<(String, SymKind, usize)> {
        let s = symbols(src, lang);
        (0..s.len()).map(|i| (s.get(i).name.clone(), s.get(i).kind, s.depth(i))).collect()
    }

    fn o(name: &str, kind: SymKind, depth: usize) -> (String, SymKind, usize) {
        (name.to_string(), kind, depth)
    }

    const PHP: &str = "<?php\nnamespace App;\n\nfinal class Svc extends Base\n{\n    public function run($a)\n    {\n        $f = function () use ($a) {\n            return 1;\n        };\n        if ($a) {\n            foo();\n        }\n    }\n\n    private static function make(): static\n    {\n        return new static();\n    }\n}\n";

    #[test]
    fn php_classes_and_methods() {
        use SymKind::*;
        assert_eq!(outline(PHP, Lang::Php), vec![o("Svc", Class, 0), o("run", Method, 1), o("make", Method, 1)]);
        // a function outside a class is a function
        assert_eq!(outline("<?php\nfunction helper($a)\n{\n    return 1;\n}\n", Lang::Php), vec![o("helper", Function, 0)]);
    }

    #[test]
    fn rust_items() {
        use SymKind::*;
        let src = "mod a {\n    pub struct S {\n        x: i32,\n    }\n    impl<T> Tr for S<T> where T: X {\n        fn f(&self) {\n            if x {\n            }\n        }\n    }\n    pub(crate) fn g() {\n        let c = |x| {\n            x\n        };\n    }\n}\n";
        assert_eq!(outline(src, Lang::Rust), vec![o("a", Module, 0), o("S", Struct, 1), o("impl Tr for S<T>", Class, 1), o("f", Method, 2), o("g", Function, 1)]);
        assert_eq!(outline("impl Foo {\n    fn a() {\n    }\n}\n", Lang::Rust), vec![o("impl Foo", Class, 0), o("a", Method, 1)]);
    }

    #[test]
    fn python_classes_methods_and_nested_functions() {
        use SymKind::*;
        let src = "class A:\n    def f(self):\n        def inner():\n            pass\n        if x:\n            pass\n\n    async def g(self):\n        pass\n";
        assert_eq!(outline(src, Lang::Python), vec![o("A", Class, 0), o("f", Method, 1), o("inner", Function, 2), o("g", Method, 1)]);
    }

    #[test]
    fn javascript_declarations_but_not_control_flow_or_callbacks() {
        use SymKind::*;
        let src = "class Foo extends Bar {\n  constructor(a) {\n    if (a) {\n    }\n  }\n  static async load(x) {\n  }\n}\nfunction top(a, b) {\n}\nconst arrow = (a) => {\n};\nexport const other = function () {\n};\ndescribe('x', () => {\n  it('y', () => {\n  });\n});\nfor (const a of b) {\n}\n";
        assert_eq!(outline(src, Lang::Script), vec![o("Foo", Class, 0), o("constructor", Method, 1), o("load", Method, 1), o("top", Function, 0), o("arrow", Function, 0), o("other", Function, 0)]);
    }

    #[test]
    fn java_and_go() {
        use SymKind::*;
        let src = "public class Main {\n    public static void main(String[] args) {\n        if (args.length > 0) {\n        }\n        for (int i = 0; i < 3; i++) {\n        }\n    }\n    private int count(List<String> xs) {\n        return xs.size();\n    }\n}\n";
        assert_eq!(outline(src, Lang::Java), vec![o("Main", Class, 0), o("main", Method, 1), o("count", Method, 1)]);
        let go = "type Server struct {\n    port int\n}\n\nfunc (s *Server) Start() {\n    x := 1\n}\n\nfunc main() {\n    y := 2\n}\n";
        assert_eq!(outline(go, Lang::CLike), vec![o("Server", Struct, 0), o("Start", Function, 0), o("main", Function, 0)]);
        // C: a function, and a call with a block after it is not one
        assert_eq!(outline("int main(void) {\n    if (x) {\n    }\n}\n", Lang::CLike), vec![o("main", Function, 0)]);
    }

    #[test]
    fn markdown_headings_nest() {
        let src = "# A\ntext\n## B\n```sh\n# not a heading\n```\n### C\n## D\n# E\n";
        let s = symbols(src, Lang::Markdown);
        assert_eq!(outline(src, Lang::Markdown), vec![o("A", SymKind::Heading, 0), o("B", SymKind::Heading, 1), o("C", SymKind::Heading, 2), o("D", SymKind::Heading, 1), o("E", SymKind::Heading, 0)]);
        assert_eq!(s.path_at(6), vec![0, 1, 2], "line 7 is the heading C");
        assert_eq!(s.path_at(4), vec![0, 1], "inside the fence under B");
        assert_eq!(s.path_at(8), vec![4]);
        assert_eq!(s.siblings(3), vec![1, 3]);
        assert_eq!(s.get(0).end, 7, "A runs up to the line before E");
    }

    #[test]
    fn the_symbols_around_a_line() {
        let s = symbols(PHP, Lang::Php);
        let names = |line| s.path_at(line).into_iter().map(|i| s.get(i).name.clone()).collect::<Vec<_>>();
        assert_eq!(names(11), vec!["Svc", "run"], "inside the `if` of run");
        assert_eq!(names(5), vec!["Svc", "run"], "on the line that names run");
        assert_eq!(names(13), vec!["Svc", "run"], "on the closing bracket of run");
        assert_eq!(names(14), vec!["Svc"], "between the methods");
        assert_eq!(names(16), vec!["Svc", "make"]);
        assert!(names(2).is_empty() && names(0).is_empty(), "before the class");
        assert_eq!(s.siblings(1), vec![1, 2]);
        assert_eq!(s.siblings(0), vec![0]);
    }

    #[test]
    fn languages_without_symbols_have_none() {
        assert!(symbols("fn x() {\n}\n", Lang::Plain).is_empty());
        assert!(symbols("a b\n", Lang::Shell).is_empty());
    }

    #[test]
    fn data_files_have_keys_and_toml_has_tables() {
        use SymKind::*;
        let json = "{\n  \"a\": {\n    \"b\": 1,\n    \"c\": [\n      { \"d\": 2 }\n    ]\n  },\n  \"e\": \"x\"\n}\n";
        assert_eq!(outline(json, Lang::Json), vec![o("a", Key, 0), o("b", Key, 1), o("c", Key, 1), o("d", Key, 2), o("e", Key, 0)]);
        let s = symbols(json, Lang::Json);
        let names = |line| s.path_at(line).into_iter().map(|i| s.get(i).name.clone()).collect::<Vec<_>>();
        assert_eq!(names(2), vec!["a", "b"]);
        assert_eq!(names(4), vec!["a", "c", "d"]);
        assert_eq!(names(7), vec!["e"]);
        let yaml = "name: x\nitems:\n  - id: 1\n    tags:\n      - a\n  - id: 2\nother: \"q: r\"\n# note: no\n";
        assert_eq!(outline(yaml, Lang::Yaml).iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), vec!["name", "items", "id", "tags", "id", "other"]);
        let toml = "[package]\nname = \"x\"\n\n[[bin]]\nname = \"y\"\n\n[dependencies.serde]\nversion = \"1\"\n";
        assert_eq!(outline(toml, Lang::Toml), vec![o("package", Module, 0), o("bin", Module, 0), o("dependencies.serde", Module, 0)]);
        let s = symbols(toml, Lang::Toml);
        assert_eq!(s.path_at(4).into_iter().map(|i| s.get(i).name.clone()).collect::<Vec<_>>(), vec!["bin"]);
    }

    #[test]
    fn declarations_on_one_line_are_symbols() {
        use SymKind::*;
        assert_eq!(outline("fn a() { 1 }\nfn b();\nstruct P(u8);\nmod m;\nlet x = 1;\n", Lang::Rust), vec![o("a", Function, 0), o("b", Function, 0), o("P", Struct, 0)]);
        assert_eq!(outline("class A:\n    def f(self): return 1\n    x = 2\ndef g(): pass\n", Lang::Python), vec![o("A", Class, 0), o("f", Method, 1), o("g", Function, 0)]);
        let js = "export const f = (a) => a + 1;\nfunction g() { return 2; }\nclass C {\n  m() { return 3; }\n}\nfunction h() {\n  const local = () => 1;\n  if (x) { y(); }\n}\n";
        assert_eq!(outline(js, Lang::Script), vec![o("f", Function, 0), o("g", Function, 0), o("C", Class, 0), o("m", Method, 1), o("h", Function, 0)]);
        assert_eq!(outline("<?php\ninterface I\n{\n    public function a();\n    public function b(): int;\n}\n", Lang::Php), vec![o("I", Interface, 0), o("a", Method, 1), o("b", Method, 1)]);
        // a statement is no declaration
        assert!(outline("foo(function () { return 1; });\nlet f = foo;\n", Lang::Script).is_empty());
    }

    #[test]
    fn analysis_finds_the_symbols_of_a_file() {
        let a = analyze(PHP, Lang::Php);
        assert_eq!(a.symbols.len(), 3);
    }
}

#[cfg(test)]
mod code_colour_tests {
    use super::*;

    /// The words of `src` that carry a colour other than comment, string and number, in order.
    fn words(src: &str, lang: Lang) -> Vec<(&str, Kind)> {
        tokens(src, lang).into_iter().filter(|r| !matches!(r.2, Kind::Comment | Kind::Str | Kind::Number)).map(|(s, e, k)| (&src[s..e], k)).collect()
    }

    fn has(src: &str, lang: Lang, word: &str, kind: Kind) -> bool {
        words(src, lang).contains(&(word, kind))
    }

    #[test]
    fn rust_splits_control_declarations_calls_and_constants() {
        let src = "const MAX_LEN: usize = 4;\npub fn run<T>(x: Vec<T>) -> Option<T> {\n    if x.is_empty() { return None; }\n    println!(\"{}\", MAX_LEN);\n    helper(x.len())\n}\n";
        for w in ["if", "return"] {
            assert!(has(src, Lang::Rust, w, Kind::Control), "{w}");
        }
        for w in ["const", "pub", "fn"] {
            assert!(has(src, Lang::Rust, w, Kind::Keyword), "{w}");
        }
        // a declaration without `(` right after the name, a method call, a macro and a plain call
        for w in ["run", "is_empty", "println", "helper", "len"] {
            assert!(has(src, Lang::Rust, w, Kind::Function), "{w}");
        }
        assert!(has(src, Lang::Rust, "MAX_LEN", Kind::Constant));
        assert!(has(src, Lang::Rust, "Vec", Kind::Type) && has(src, Lang::Rust, "None", Kind::Type));
        // variables and fields are variables; `!=` is no macro
        let k = words("let a = b.count; if a != c {}", Lang::Rust);
        assert!(k.iter().filter(|(_, k)| *k == Kind::Variable).count() == 5 && !k.iter().any(|(_, k)| *k == Kind::Function), "{k:?}");
        // a module path is a namespace, and `::<T>(` is a call
        let k = words("let v = std::fmt::format(x); parse::<u32>(s);", Lang::Rust);
        assert!(k.contains(&("std", Kind::Type)) && k.contains(&("fmt", Kind::Type)) && k.contains(&("format", Kind::Function)) && k.contains(&("parse", Kind::Function)), "{k:?}");
    }

    #[test]
    fn script_python_and_c_like_get_the_same_colours() {
        let js = "import { a } from 'x';\nexport default async function load(id) {\n  try { return await fetch(id); } catch (e) { throw e; }\n}\nconst API_URL = 1;\n";
        for w in ["import", "from", "export", "default", "try", "return", "await", "catch", "throw"] {
            assert!(has(js, Lang::Script, w, Kind::Control), "js {w}");
        }
        assert!(has(js, Lang::Script, "function", Kind::Keyword) && has(js, Lang::Script, "async", Kind::Keyword));
        assert!(has(js, Lang::Script, "load", Kind::Function) && has(js, Lang::Script, "fetch", Kind::Function));
        assert!(has(js, Lang::Script, "API_URL", Kind::Constant));
        // `catch (e)` and `if (x)` are keywords, never calls
        assert!(!has(js, Lang::Script, "catch", Kind::Function));
        let ts = "export class A implements B { private readonly n: number = 0; }";
        for w in ["class", "implements", "private", "readonly", "number"] {
            assert!(has(ts, Lang::Script, w, Kind::Keyword), "ts {w}");
        }

        let py = "def run(self, x):\n    if x is None:\n        raise ValueError(x)\n    return print(MAX)\n";
        for w in ["if", "raise", "return"] {
            assert!(has(py, Lang::Python, w, Kind::Control), "py {w}");
        }
        assert!(has(py, Lang::Python, "def", Kind::Keyword) && has(py, Lang::Python, "is", Kind::Keyword) && has(py, Lang::Python, "None", Kind::Keyword));
        assert!(has(py, Lang::Python, "run", Kind::Function) && has(py, Lang::Python, "print", Kind::Function));
        assert!(has(py, Lang::Python, "ValueError", Kind::Type) && has(py, Lang::Python, "MAX", Kind::Constant));

        let go = "func (s *Server) Start() error {\n\tif err := run(); err != nil {\n\t\treturn err\n\t}\n\tdefer s.close()\n}\n";
        assert!(has(go, Lang::CLike, "func", Kind::Keyword) && has(go, Lang::CLike, "if", Kind::Control) && has(go, Lang::CLike, "return", Kind::Control));
        assert!(has(go, Lang::CLike, "run", Kind::Function) && has(go, Lang::CLike, "close", Kind::Function) && has(go, Lang::CLike, "defer", Kind::Control));
        let c = "static int sum(const int *a, size_t n) { for (int i = 0; i < n; i++) { } return sizeof(a); }";
        assert!(has(c, Lang::CLike, "for", Kind::Control) && has(c, Lang::CLike, "int", Kind::Keyword) && has(c, Lang::CLike, "sum", Kind::Function));

        let java = "public static void main(String[] args) { while (true) { System.out.println(args.length); } }";
        assert!(has(java, Lang::Java, "while", Kind::Control) && has(java, Lang::Java, "main", Kind::Function) && has(java, Lang::Java, "println", Kind::Function));
        assert!(has(java, Lang::Java, "System", Kind::Type) && !has(java, Lang::Java, "length", Kind::Function));
    }

    #[test]
    fn data_shell_and_prose_files_get_no_function_or_constant_colours() {
        let sh = "if [ -f a ]; then\n  echo HOME\nfi\n";
        assert!(has(sh, Lang::Shell, "if", Kind::Control) && has(sh, Lang::Shell, "then", Kind::Control) && has(sh, Lang::Shell, "fi", Kind::Control));
        for (src, lang) in [(sh, Lang::Shell), ("{\"a\": f(1), \"B\": MAX}", Lang::Json), ("name = FOO\nx = bar(1)", Lang::Toml), ("key: MAX_ITEMS", Lang::Yaml), ("Call foo(1) at MAX", Lang::Plain)] {
            let k = words(src, lang);
            assert!(!k.iter().any(|(_, k)| matches!(k, Kind::Function | Kind::Constant)), "{lang:?} {k:?}");
        }
    }

    #[test]
    fn the_new_colours_reach_the_minimap() {
        // a minimap block is a whole word, as wide as the characters up to the next blank, in the colour of its first character
        let src = "fn main() {\n    if ok { run(MAX); }\n}\n";
        let a = analyze(src, Lang::Rust);
        let kind_of = |w: &str| {
            a.blocks.iter().find_map(|b| {
                let line = src.lines().nth(b.line as usize)?;
                let text: String = line.chars().skip(b.col as usize).take(b.len as usize).collect();
                (text == w).then_some(b.kind)
            })
        };
        assert_eq!(kind_of("if"), Some(Some(Kind::Control)));
        assert_eq!(kind_of("run(MAX);"), Some(Some(Kind::Function)));
        assert_eq!(kind_of("fn"), Some(Some(Kind::Keyword)));
    }
}

#[cfg(test)]
mod option_tests {
    use super::*;

    struct Win {
        cv: CodeView,
        ctx: egui::Context,
        dir: PathBuf,
    }

    impl Win {
        fn new(files: &[(&str, String)]) -> Win {
            static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!("v9-opt-{}-{}", std::process::id(), COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
            std::fs::create_dir_all(&dir).unwrap();
            for (name, text) in files {
                std::fs::write(dir.join(name), text).unwrap();
            }
            let ctx = egui::Context::default();
            crate::ui::install_fonts(&ctx);
            Win { cv: CodeView::default(), ctx, dir }
        }

        fn frames(&mut self, n: usize) -> egui::FullOutput {
            let p = crate::theme::palette(true);
            let mut last = None;
            for _ in 0..n {
                let cv = &mut self.cv;
                let mut out = self.ctx.run_ui(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 720.))), ..Default::default() }, |ui| {
                    egui::CentralPanel::default().show(ui, |ui| cv.editor(ui, &[], &p));
                });
                out.textures_delta.clear();
                last = Some(out);
            }
            last.unwrap()
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.join(name)
        }
    }

    impl Drop for Win {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.dir).ok();
        }
    }

    fn long_fn() -> String {
        let mut text = String::from("fn main() {\n    if (1) {\n");
        for i in 0..400 {
            text.push_str(&format!("        let v{i} = [{i}];\n"));
        }
        text.push_str("    }\n}\n");
        text
    }

    fn pinned(out: &egui::FullOutput) -> usize {
        out.shapes.iter().filter(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "fn main() {")).count()
    }

    fn lines(out: &egui::FullOutput) -> usize {
        fn walk(s: &egui::Shape) -> usize {
            match s {
                egui::Shape::Vec(v) => v.iter().map(walk).sum(),
                egui::Shape::LineSegment { points, .. } if (points[0].x - points[1].x).abs() < 0.01 => 1,
                _ => 0,
            }
        }
        out.shapes.iter().map(|s| walk(&s.shape)).sum()
    }

    fn minimap_rects(out: &egui::FullOutput) -> usize {
        fn walk(s: &egui::Shape) -> usize {
            match s {
                egui::Shape::Vec(v) => v.iter().map(walk).sum(),
                // the minimap's blocks, not the marks of the ruler at the very edge
                egui::Shape::Rect(r) if r.rect.height() < 4.0 && r.rect.width() < 100.0 && r.rect.left() > 700.0 && r.rect.right() < 890.0 => 1,
                _ => 0,
            }
        }
        out.shapes.iter().map(|s| walk(&s.shape)).sum()
    }

    #[test]
    fn each_switch_turns_its_feature_off() {
        let mut w = Win::new(&[("a.rs", long_fn())]);
        w.cv.open(&w.path("a.rs"));
        w.frames(3);
        w.cv.scroll_to = Some(editor_line() * 100.0);
        w.frames(2);
        let all = w.frames(2);
        assert_eq!(pinned(&all), 1);
        assert!(lines(&all) > 0 && minimap_rects(&all) > 0);
        assert!(w.cv.tabs[0].tokens.iter().any(|t| matches!(t.2, Kind::Bracket(_))));

        w.cv.opts.sticky_scroll = false;
        assert_eq!(pinned(&w.frames(2)), 0);
        w.cv.opts.sticky_scroll = true;
        assert_eq!(pinned(&w.frames(2)), 1);

        w.cv.opts.indent_guides = false;
        let off = w.frames(2);
        assert!(lines(&off) < lines(&all), "{} guides with them off, {} with them on", lines(&off), lines(&all));
        w.cv.opts.indent_guides = true;

        w.cv.opts.minimap = false;
        assert_eq!(minimap_rects(&w.frames(2)), 0);
        w.cv.opts.minimap = true;
        assert!(minimap_rects(&w.frames(2)) > 0);

        w.cv.opts.bracket_colours = false;
        w.frames(3);
        assert!(!w.cv.tabs[0].tokens.iter().any(|t| matches!(t.2, Kind::Bracket(_))), "the brackets are plain");
        // the pairs are still known, for the box round the one at the caret
        assert!(w.cv.tabs[0].brackets.pair_at(11).is_some());
        w.cv.opts.bracket_colours = true;
        w.frames(3);
        assert!(w.cv.tabs[0].tokens.iter().any(|t| matches!(t.2, Kind::Bracket(_))));
    }

    #[test]
    fn an_import_run_folds_in_the_window_and_is_remembered() {
        let src = "use std::fmt;\nuse std::io;\nuse std::fs;\n\nfn main() {\n    let a = 1;\n}\n";
        let mut w = Win::new(&[("m.rs", src.to_string())]);
        w.cv.open(&w.path("m.rs"));
        w.frames(3);
        w.cv.toggle_fold(0);
        let out = w.frames(3);
        assert!(w.cv.tabs[0].folds.at_open(0).is_some() && w.cv.tabs[0].folds.hidden(2) && !w.cv.tabs[0].folds.hidden(3));
        // 8 lines (the last one empty), two of them hidden
        let numbers = out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text().starts_with("1\n") => Some(t.galley.text().to_string()),
            _ => None,
        });
        assert_eq!(numbers.as_deref(), Some("1\n4\n5\n6\n7\n8"));
        // the same file in a new window folds the run again
        let memory = w.cv.fold_memory.clone();
        assert_eq!(memory.len(), 1);
        w.cv = CodeView::default();
        w.cv.fold_memory = memory;
        w.cv.open(&w.path("m.rs"));
        w.frames(4);
        assert!(w.cv.tabs[0].folds.at_open(0).is_some());
        // and a click on its arrow opens it
        w.cv.toggle_fold(0);
        assert!(w.cv.tabs[0].folds.is_empty());
    }

    #[test]
    fn the_scroll_of_a_file_comes_back_and_wins_over_the_caret() {
        let mut w = Win::new(&[("a.rs", long_fn())]);
        w.cv.open(&w.path("a.rs"));
        w.frames(3);
        w.cv.scroll_to = Some(editor_line() * 150.0);
        w.frames(3);
        let y = w.cv.scroll_memory()[0];
        assert!((y - editor_line() * 150.0).abs() < 1.0, "{y}");
        // a new window: the caret was at the top, the scroll far down; the scroll is kept
        let pa = w.path("a.rs").to_string_lossy().into_owned();
        let mut cv = CodeView::default();
        cv.restore_tabs(&[(pa, 5)], &[y], 0, true);
        w.cv = cv;
        w.frames(4);
        assert!((w.cv.scroll.0 - y).abs() < 2.0, "scrolled to {} not {y}", w.cv.scroll.0);
        assert!(w.cv.tabs[0].restore_scroll.is_none());
    }

    #[test]
    fn the_find_bar_floats_at_the_top_right_and_takes_no_row() {
        let mut w = Win::new(&[("a.rs", long_fn())]);
        w.cv.open(&w.path("a.rs"));
        let gutter_y = |out: &egui::FullOutput| out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text().starts_with("1\n") => Some(t.pos.y),
            _ => None,
        });
        w.frames(3);
        let closed = gutter_y(&w.frames(2)).expect("line numbers");
        w.cv.find.open = true;
        w.cv.find.query = "let".into();
        w.frames(2);
        let out = w.frames(2);
        assert_eq!(gutter_y(&out), Some(closed), "the text stays where it was");
        // the bar is a frame in the right half, below the breadcrumbs, left of the minimap column
        let query = out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "let" => Some(t.pos),
            _ => None,
        }).expect("the query is shown");
        // it is as wide as its content, not the whole row: it starts well to the right, and ends before the minimap
        assert!(query.x > 250.0, "x = {}", query.x);
        let end = out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == tr("Replace all") => Some(t.pos.x + t.galley.size().x),
            _ => None,
        }).next().expect("the button");
        assert!(end < 900.0 - 92.0, "ends at {end}");
        assert!(query.y < closed + 4.0 * editor_line(), "y = {}", query.y);
    }

    #[test]
    fn open_files_and_carets_come_back() {
        let a = "fn a() {\n    let x = 1;\n    let y = 2;\n}\n".to_string();
        let mut w = Win::new(&[("a.rs", a.clone()), ("b.rs", "fn b() {}\n".into())]);
        let (pa, pb) = (w.path("a.rs").to_string_lossy().into_owned(), w.path("b.rs").to_string_lossy().into_owned());
        let gone = w.path("gone.rs").to_string_lossy().into_owned();
        let caret = a.find("let y").unwrap();
        w.cv.restore_tabs(&[(pa.clone(), caret), (gone, 3), (pb.clone(), 0)], &[0.0, 0.0, 0.0], 2, true);
        // the file that is gone is skipped, and the front one is found by its path
        assert_eq!(w.cv.tabs.len(), 2);
        assert_eq!((w.cv.active, w.cv.file_front), (1, true));
        w.cv.active = 0;
        w.frames(4);
        assert_eq!(w.cv.cursor.0, 3, "the caret of a.rs is on its third line");
        assert_eq!(w.cv.tab_memory(), vec![(pa, caret), (pb, 0)]);
        // nothing to restore: the conversation stays in front
        let mut empty = CodeView::default();
        empty.restore_tabs(&[], &[], 0, true);
        assert!(empty.tabs.is_empty() && !empty.file_front);
    }
}

#[cfg(test)]
mod import_tests {
    use super::*;

    fn regions(src: &str, lang: Lang) -> Vec<(u32, u32, u32)> {
        Scopes::compute(src, lang, &tokens(src, lang)).import_runs()
    }

    #[test]
    fn runs_of_imports_fold_to_their_first_line() {
        let rust = "//! docs\n\nuse std::fmt;\nuse std::io;\n// a note\nuse crate::a::{\n    b,\n    c,\n};\n\nfn main() {}\n";
        assert_eq!(regions(rust, Lang::Rust), vec![(2, 3, 8)]);
        let py = "import os\nimport sys\nfrom a import b\n\ndef f():\n    import json\n    return 1\n";
        assert_eq!(regions(py, Lang::Python), vec![(0, 1, 2)]);
        let js = "import a from 'a';\nimport { b } from 'b';\nimport {\n  c,\n} from 'c';\n\nexport const x = 1;\n";
        assert_eq!(regions(js, Lang::Script), vec![(0, 1, 4)]);
        let php = "<?php\nnamespace App;\n\nuse Foo\\Bar;\nuse Foo\\Baz;\nrequire_once 'x.php';\n\nclass A {}\n";
        assert_eq!(regions(php, Lang::Php), vec![(3, 4, 5)]);
        let java = "package p;\n\nimport java.util.List;\nimport java.util.Map;\n\nclass A {}\n";
        assert_eq!(regions(java, Lang::Java), vec![(2, 3, 3)]);
        let c = "#include <stdio.h>\n#include <stdlib.h>\n#define X 1\nint main() { return 0; }\n";
        assert_eq!(regions(c, Lang::CLike), vec![(0, 1, 1)]);
        let cs = "using System;\nusing System.IO;\n\nclass A { void f() { using (var x = g()) { } } }\n";
        assert_eq!(regions(cs, Lang::CLike), vec![(0, 1, 1)]);
    }

    #[test]
    fn what_is_no_run_of_imports() {
        // one import, a multi-line import alone, an import in a comment or a string, a closure's `use (`
        assert!(regions("use std::fmt;\nfn main() {}\n", Lang::Rust).is_empty());
        assert!(regions("use a::{\n    b,\n    c,\n};\nfn main() {}\n", Lang::Rust).is_empty());
        assert!(regions("/*\nuse a;\nuse b;\n*/\nfn main() {}\n", Lang::Rust).is_empty());
        assert!(regions("x = \"\"\"\nimport a\nimport b\n\"\"\"\n", Lang::Python).is_empty());
        assert!(regions("<?php\n$f = function ($a)\n    use ($b) {\n    use ($c) {\n};\n", Lang::Php).is_empty());
        // code in between ends the run
        assert!(regions("use a;\nfn f() {}\nuse b;\n", Lang::Rust).is_empty());
        assert_eq!(regions("use a;\nuse b;\nfn f() {}\nuse c;\nuse d;\n", Lang::Rust), vec![(0, 1, 1), (3, 4, 4)]);
        // a first import over several lines is a block of its own: the run starts after it
        assert_eq!(regions("use a::{\n    b,\n};\nuse c;\nuse d;\n", Lang::Rust), vec![(3, 4, 4)]);
        // other kinds of file have none
        assert!(regions("use a;\nuse b;\n", Lang::Plain).is_empty() && regions("import a\nimport b\n", Lang::Yaml).is_empty());
    }

    #[test]
    fn the_run_folds_like_a_block() {
        let src = "use a;\nuse b;\nuse c;\n\nfn main() {\n    let x = 1;\n}\n";
        let s = Scopes::compute(src, Lang::Rust, &tokens(src, Lang::Rust));
        let run = FoldRange { open: 0, first: 1, last: 2 };
        assert_eq!(s.fold_at(0), Some(run));
        assert_eq!(s.fold_at(1), None);
        // Cmd+Alt+[ with the caret in the run, then (as it is folded) in the function
        assert_eq!(s.fold_around(2, |_| false), Some(run));
        assert_eq!(s.fold_around(0, |r| *r == run), None);
        // outermost first, and a block does not hide the run
        assert_eq!(s.all_folds(), vec![run, FoldRange { open: 4, first: 5, last: 5 }]);
        assert!(!s.is_empty());
        assert!(Scopes::compute("use a;\nuse b;\n", Lang::Rust, &[]).fold_at(0).is_some());
        // a run inside a function is smaller than the function: it is the one around a caret in it
        let inner = "fn f() {\n    use a;\n    use b;\n    go();\n}\n";
        let s = Scopes::compute(inner, Lang::Rust, &tokens(inner, Lang::Rust));
        assert_eq!(s.fold_around(1, |_| false), Some(FoldRange { open: 1, first: 2, last: 2 }));
        assert_eq!(s.fold_around(3, |_| false), Some(FoldRange { open: 0, first: 1, last: 3 }));
    }
}

#[cfg(test)]
mod region_tests {
    use super::*;

    fn regions(src: &str, lang: Lang) -> Vec<(u32, u32, u32)> {
        Scopes::compute(src, lang, &tokens(src, lang)).import_runs()
    }

    #[test]
    fn region_comments_fold_from_start_to_end() {
        let js = "//#region A\nconst a = 1;\n// #region inner\nconst b = 2;\n// #endregion\n//#endregion\n";
        assert_eq!(regions(js, Lang::Script), vec![(0, 1, 5), (2, 3, 4)]);
        assert_eq!(regions("// region: tests\nfn a() {}\n// endregion\n", Lang::Rust), vec![(0, 1, 2)]);
        assert_eq!(regions("# region x\nx = 1\n# endregion\n", Lang::Python), vec![(0, 1, 2)]);
        assert_eq!(regions("#region Fields\nint a;\n#endregion\n", Lang::CLike), vec![(0, 1, 2)]);
        assert_eq!(regions("#pragma region R\nint a;\n#pragma endregion\n", Lang::CLike), vec![(0, 1, 2)]);
        assert_eq!(regions("// <editor-fold desc=\"x\">\nint a;\n// </editor-fold>\n", Lang::Java), vec![(0, 1, 2)]);
        assert_eq!(regions("<?php\n// region Helpers\nfunction f() {}\n// endregion\n", Lang::Php), vec![(1, 2, 3)]);
        // an import run inside a region folds on its own too
        assert_eq!(regions("// region a\nuse a;\nuse b;\n// endregion\n", Lang::Rust), vec![(0, 1, 3), (1, 2, 2)]);
    }

    #[test]
    fn what_is_no_region() {
        // a start with no end, an end with no start, another word, a string, a block comment, another kind of file
        assert!(regions("// region a\nfn f() {}\n", Lang::Rust).is_empty());
        assert!(regions("// endregion\nfn f() {}\n", Lang::Rust).is_empty());
        assert!(regions("// regional notes\nfn f() {}\n// endregional\n", Lang::Rust).is_empty());
        assert!(regions("x = \"\"\"\n# region a\n# endregion\n\"\"\"\n", Lang::Python).is_empty());
        assert!(regions("/*\n// region a\n// endregion\n*/\n", Lang::Rust).is_empty());
        assert!(regions("# region a\n# endregion\n", Lang::Yaml).is_empty());
        // marks side by side: the fold hides just the closing mark
        assert_eq!(regions("// region a\n// endregion\n", Lang::Rust), vec![(0, 1, 1)]);
        assert!(regions("#[derive(Debug)]\nstruct A;\n", Lang::Rust).is_empty());
    }

    #[test]
    fn a_region_folds_like_a_block() {
        let src = "// region a\nfn f() {\n    1;\n}\n// endregion\nfn g() {}\n";
        let s = Scopes::compute(src, Lang::Rust, &tokens(src, Lang::Rust));
        let region = FoldRange { open: 0, first: 1, last: 4 };
        assert_eq!(s.fold_at(0), Some(region));
        // around the caret in the function: the function; once folded, the region
        assert_eq!(s.fold_around(2, |_| false), Some(FoldRange { open: 1, first: 2, last: 2 }));
        assert_eq!(s.fold_around(2, |r| r.open == 1), Some(region));
        assert_eq!(s.all_folds().first(), Some(&region));
    }
}

#[cfg(test)]
mod search_tests {
    use super::search::*;
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn q(text: &str) -> Query {
        Query { text: text.into(), ..Default::default() }
    }

    fn find_hits(text: &str, q: &Query, limit: usize) -> Vec<Hit> {
        search_text(text, &Matcher::new(q).unwrap(), limit)
    }

    fn rep(text: &str, q: &Query, with: &str, only: Only) -> (String, usize) {
        replace_text(text, &Matcher::new(q).unwrap(), With { text: with, keep_case: false }, only)
    }

    struct Project {
        dir: PathBuf,
    }

    impl Project {
        fn new(files: &[(&str, &str)]) -> Project {
            static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!("v9-search-{}-{}", std::process::id(), COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
            for (name, text) in files {
                let path = dir.join(name);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
            Project { dir }
        }

        fn names(&self, r: &Results) -> Vec<String> {
            r.files.iter().map(|f| f.path.strip_prefix(&self.dir).unwrap().to_string_lossy().into_owned()).collect()
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.dir).ok();
        }
    }

    #[test]
    fn matches_respect_case_and_whole_words_and_count_characters() {
        let hits = find_hits("Foo foo\n  中文 foo_bar foo\n", &q("foo"), 100);
        // case does not matter by default: the three `foo`, the one in `foo_bar` as well
        assert_eq!(hits.iter().map(|h| (h.line, h.start, h.end)).collect::<Vec<_>>(), vec![(0, 0, 3), (0, 4, 7), (1, 5, 8), (1, 13, 16)]);
        assert_eq!(hits[2].preview, "中文 foo_bar foo");
        assert_eq!(hits[2].shown, (3, 6));
        let case = Query { case: true, ..q("foo") };
        assert_eq!(find_hits("Foo foo", &case, 10).len(), 1);
        let word = Query { word: true, ..q("foo") };
        assert_eq!(find_hits("foo foo_bar xfoo foo.", &word, 10).iter().map(|h| h.start).collect::<Vec<_>>(), vec![0, 17]);
        assert!(Matcher::new(&q("")).is_err());
        // a limit stops the scan
        assert_eq!(find_hits("a a a a", &q("a"), 2).len(), 2);
    }

    #[test]
    fn a_long_line_is_cut_around_the_match() {
        let line = format!("    {}needle{}", "x".repeat(300), "y".repeat(300));
        let h = &find_hits(&line, &q("needle"), 1)[0];
        assert!(h.preview.chars().count() < 220 && h.preview.starts_with('…') && h.preview.ends_with('…'));
        let shown: String = h.preview.chars().skip(h.shown.0 as usize).take(6).collect();
        assert_eq!(shown, "needle");
        // indentation is not shown
        assert_eq!(find_hits("        let a = 1;", &q("let"), 1)[0].preview, "let a = 1;");
    }

    #[test]
    fn the_project_is_walked_without_ignored_or_binary_files() {
        let pr = Project::new(&[
            ("src/a.rs", "let needle = 1;\n"),
            ("src/b.txt", "needle\n"),
            ("docs/c.md", "a needle\n"),
            ("node_modules/x/index.js", "needle\n"),
            ("target/debug/o.rs", "needle\n"),
            ("build/out.log", "needle\n"),
            ("dist/keep.rs", "needle\n"),
            ("secret.key", "needle\n"),
            ("deep/skipme/f.rs", "needle\n"),
            (".gitignore", "# a comment\nbuild/\n*.key\n/dist\nskipme\n"),
        ]);
        std::fs::write(pr.dir.join("bin.dat"), b"needle\0\x01").unwrap();
        std::fs::write(pr.dir.join("latin1.txt"), b"needle \xe9").unwrap();
        let none = AtomicBool::new(false);
        let r = search(std::slice::from_ref(&pr.dir), &q("needle"), &none);
        assert_eq!(pr.names(&r), vec!["docs/c.md", "src/a.rs", "src/b.txt"]);
        assert_eq!(r.total, 3);
        // the files filter: an extension, a folder, a part of the path, and what to leave out
        let only = |files: &str| pr.names(&search(std::slice::from_ref(&pr.dir), &Query { files: files.into(), ..q("needle") }, &none));
        assert_eq!(only("*.rs"), vec!["src/a.rs"]);
        assert_eq!(only("docs/"), vec!["docs/c.md"]);
        assert_eq!(only("src/, *.md"), vec!["docs/c.md", "src/a.rs", "src/b.txt"]);
        assert_eq!(only("!*.txt, !docs/"), vec!["src/a.rs"]);
        assert_eq!(only("B.TXT"), vec!["src/b.txt"]);
        // a search that was told to stop returns at once
        let stop = AtomicBool::new(true);
        assert!(search(std::slice::from_ref(&pr.dir), &q("needle"), &stop).files.is_empty());
    }

    #[test]
    fn too_many_hits_are_cut_and_said_so() {
        let pr = Project::new(&[("many.txt", &"x\n".repeat(MAX_HITS + 50))]);
        let r = search(std::slice::from_ref(&pr.dir), &q("x"), &AtomicBool::new(false));
        assert!(r.truncated && r.total == MAX_HITS && r.files[0].hits.len() == MAX_HITS);
    }

    #[test]
    fn replacing_takes_all_matches_or_one() {
        let text = "foo Foo\r\nbar foo\nfoobar\n";
        let (all, n) = rep(text, &q("foo"), "X", Only::All);
        assert_eq!((all.as_str(), n), ("X X\r\nbar X\nXbar\n", 4));
        let word = Query { word: true, ..q("foo") };
        assert_eq!(rep(text, &word, "X", Only::All).1, 3);
        // the one on line 1 at character 4; one that is not there is not made up
        assert_eq!(rep(text, &q("foo"), "X", Only::At(1, 4)), ("foo Foo\r\nbar X\nfoobar\n".to_string(), 1));
        assert_eq!(rep(text, &q("foo"), "X", Only::At(1, 3)).1, 0);
        // replacing with nothing, and with the text itself inside
        assert_eq!(rep("a-a", &q("a"), "", Only::All).0, "-");
        assert_eq!(rep("a", &q("a"), "aa", Only::All).0, "aa");
        assert_eq!(rep("中文中", &q("中"), "x", Only::All).0, "x文x");
    }

    #[test]
    fn files_on_disk_are_replaced_and_binaries_left_alone() {
        let pr = Project::new(&[("a.txt", "one foo\r\ntwo foo\r\n")]);
        let path = pr.dir.join("a.txt");
        assert_eq!(replace_file(&path, &q("foo"), With { text: "bar", keep_case: false }, Only::All), Ok(2));
        assert_eq!(std::fs::read(&path).unwrap(), b"one bar\r\ntwo bar\r\n");
        assert_eq!(replace_file(&path, &q("zzz"), With { text: "x", keep_case: false }, Only::All), Ok(0));
        let bin = pr.dir.join("b.bin");
        std::fs::write(&bin, b"foo\0foo").unwrap();
        assert_eq!(replace_file(&bin, &q("foo"), With { text: "x", keep_case: false }, Only::All), Ok(0));
        assert_eq!(std::fs::read(&bin).unwrap(), b"foo\0foo");
    }

    /// A window with the project's files in tabs and a search run to its end.
    fn searched(pr: &Project, text: &str) -> (CodeView, egui::Context) {
        let mut cv = CodeView { roots: vec![pr.dir.clone()], ..Default::default() };
        cv.search.q = q(text);
        let ctx = egui::Context::default();
        crate::ui::install_fonts(&ctx);
        cv.run_search(&ctx);
        for _ in 0..200 {
            cv.poll_search(&ctx);
            if cv.search.running.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        (cv, ctx)
    }

    #[test]
    fn the_panel_searches_replaces_and_opens_hits() {
        let pr = Project::new(&[("a.rs", "fn foo() {}\nlet x = foo();\n"), ("b.rs", "foo\n")]);
        let (mut cv, ctx) = searched(&pr, "foo");
        assert_eq!((cv.search.results.total, cv.search.results.files.len()), (3, 2));
        assert!(cv.search.fresh_for_test());

        // drawing it with the replace row open
        cv.search.show_replace = true;
        cv.search.replace = "bar".into();
        let p = crate::theme::palette(true);
        let roots = cv.roots.clone();
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360., 600.))), ..Default::default() }, |ui| {
            egui::CentralPanel::default().show(ui, |ui| cv.search_panel(ui, &roots, &p));
        });
        out.textures_delta.clear();
        let shown: Vec<String> = out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text().to_string()),
            _ => None,
        }).collect();
        assert!(shown.iter().any(|t| t == "a.rs") && shown.iter().any(|t| t.contains("let x = foobar();")), "{shown:?}");

        // a hit opens its file with the match selected
        let hit = cv.search.results.files[0].hits[1].clone();
        let path = cv.search.results.files[0].path.clone();
        cv.open_hit(&path, &hit);
        assert_eq!(cv.tabs.len(), 1);
        let at = "fn foo() {}\nlet x = ".chars().count();
        assert_eq!((cv.select, cv.jump, cv.focus_text), (Some((at, at + 3)), Some(at), true));

        // one hit replaced: the file on disk, the tab and the list follow
        cv.replace_in(vec![(path.clone(), Only::At(0, 3))], &ctx);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "fn bar() {}\nlet x = foo();\n");
        assert_eq!(cv.tabs[0].text, "fn bar() {}\nlet x = foo();\n");
        assert!(cv.search.notice.contains('1'));
    }

    #[test]
    fn search_guides_join_hits_only_within_expanded_files() {
        let pr = Project::new(&[("a.rs", "foo\nfoo\n"), ("b.rs", "foo\n")]);
        let (mut cv, ctx) = searched(&pr, "foo");
        let p = crate::theme::palette(true);
        let roots = cv.roots.clone();
        let guides = |cv: &mut CodeView| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 600.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| cv.search_panel(ui, &roots, &p));
            });
            out.textures_delta.clear();
            out.shapes.into_iter().filter_map(|s| match s.shape {
                egui::Shape::LineSegment { points, stroke } if stroke.color == p.weak.gamma_multiply(0.35) => Some(points),
                _ => None,
            }).collect::<Vec<_>>()
        };

        let segments = guides(&mut cv);
        assert_eq!(segments.len(), 3);
        assert_eq!(segments[0][1], segments[1][0]);
        assert!(segments[1][1].y < segments[2][0].y);

        cv.search_fold_all();
        assert!(guides(&mut cv).is_empty());
    }

    #[test]
    fn a_query_with_a_line_break_matches_across_lines() {
        let text = "a\nfoo\nbar\nbaz\r\nfoo\r\nbar\n";
        let m = Matcher::new(&q("foo\nbar")).unwrap();
        let h = search_text(text, &m, 10);
        // both line ends fit, the hit starts on the first line and ends on the last
        assert_eq!(h.iter().map(|h| (h.line, h.start, h.end_line, h.end)).collect::<Vec<_>>(), vec![(1, 0, 2, 3), (4, 0, 5, 3)]);
        assert_eq!(h[0].preview, "foo");
        let re = Query { regex: true, ..q(r"foo\s*\n\s*bar") };
        assert_eq!(search_text(text, &Matcher::new(&re).unwrap(), 10).len(), 2);
        let (out, n) = replace_text(text, &m, With { text: "X", keep_case: false }, Only::All);
        assert_eq!((out.as_str(), n), ("a\nX\nbaz\r\nX\n", 2));
        // the second only
        assert_eq!(replace_text(text, &m, With { text: "X", keep_case: false }, Only::At(4, 0)).0, "a\nfoo\nbar\nbaz\r\nX\n");
        // `^` and `$` are those of a line
        assert_eq!(search_text("ab\ncd\n", &Matcher::new(&Query { regex: true, ..q("^cd$\\n") }).unwrap(), 10).len(), 1);
    }

    #[test]
    fn a_hit_over_several_lines_is_selected_whole() {
        let pr = Project::new(&[("a.rs", "x\nfoo\nbar\ny\n")]);
        let (mut cv, _ctx) = searched(&pr, "foo\nbar");
        let hit = cv.search.results.files[0].hits[0].clone();
        let path = cv.search.results.files[0].path.clone();
        cv.open_hit(&path, &hit);
        assert_eq!(cv.select, Some((2, 9)));
    }

    #[test]
    fn the_results_open_as_a_text_file_and_a_replacement_can_be_undone() {
        let pr = Project::new(&[("a.rs", "foo one\nfoo two\n"), ("b.rs", "foo\n")]);
        let (mut cv, ctx) = searched(&pr, "foo");
        cv.open_results_in_editor();
        let t = &cv.tabs[0];
        assert!(t.name().starts_with("search-results-") && t.text.starts_with("# Query: foo\n"), "{}", t.text);
        assert!(t.text.contains("3 results in 2 files") && t.text.contains("a.rs:\n      1: foo one\n      2: foo two\n"), "{}", t.text);
        // replace everything, then take it back
        cv.search.replace = "bar".into();
        let targets = cv.search.results.files.iter().map(|f| (f.path.clone(), Only::All)).collect();
        cv.replace_in(targets, &ctx);
        assert_eq!(std::fs::read_to_string(pr.dir.join("a.rs")).unwrap(), "bar one\nbar two\n");
        assert!(cv.search.last_replace.is_some());
        // a file changed after the replacement is not touched by the undo
        std::fs::write(pr.dir.join("b.rs"), "bar and more\n").unwrap();
        cv.undo_replace(&ctx);
        assert_eq!(std::fs::read_to_string(pr.dir.join("a.rs")).unwrap(), "foo one\nfoo two\n");
        assert_eq!(std::fs::read_to_string(pr.dir.join("b.rs")).unwrap(), "bar and more\n");
        assert!(cv.search.notice.contains('1') && cv.search.last_replace.is_none(), "{}", cv.search.notice);
        std::fs::remove_dir_all(std::env::temp_dir().join("v9-search")).ok();
    }

    #[test]
    fn replace_all_asks_first_with_the_lines_before_and_after() {
        let pr = Project::new(&[("a.rs", "fn foo() {}\nlet x = Foo();\n"), ("b.rs", "foo\n")]);
        let (mut cv, ctx) = searched(&pr, "foo");
        cv.search.replace = "bar".into();
        cv.search.keep_case = true;
        cv.search.show_replace = true;
        cv.search.confirm_all = true;
        let p = crate::theme::palette(true);
        let roots = cv.roots.clone();
        // a window is laid out in the frame after it first shows
        let mut out = None;
        for _ in 0..3 {
            let mut o = ctx.run_ui(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 600.))), ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| cv.search_panel(ui, &roots, &p));
            });
            o.textures_delta.clear();
            out = Some(o);
        }
        let texts: Vec<String> = out.unwrap().shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text().to_string()),
            _ => None,
        }).collect();
        assert!(texts.iter().any(|t| t == "− fn foo() {}") && texts.iter().any(|t| t == "+ fn bar() {}"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "+ let x = Bar();"), "the case is kept: {texts:?}");
        // nothing is written while it asks
        assert_eq!(std::fs::read_to_string(pr.dir.join("b.rs")).unwrap(), "foo\n");
        assert!(cv.search.confirm_all && !cv.search.go_all);
    }

    #[test]
    fn a_file_with_unsaved_changes_is_not_replaced() {
        let pr = Project::new(&[("a.rs", "foo\n"), ("b.rs", "foo\n")]);
        let (mut cv, ctx) = searched(&pr, "foo");
        cv.open(&pr.dir.join("a.rs"));
        cv.tabs[0].text.push_str("edited\n");
        cv.search.replace = "bar".into();
        let targets = cv.search.results.files.iter().map(|f| (f.path.clone(), Only::All)).collect();
        cv.replace_in(targets, &ctx);
        assert_eq!(std::fs::read_to_string(pr.dir.join("a.rs")).unwrap(), "foo\n", "the changed buffer keeps the file as it is");
        assert_eq!(std::fs::read_to_string(pr.dir.join("b.rs")).unwrap(), "bar\n");
        assert_eq!(cv.tabs[0].text, "foo\nedited\n");
        assert!(cv.search.notice.contains('1'), "{}", cv.search.notice);
    }
}

#[cfg(test)]
mod variable_tests {
    use super::*;

    fn words(src: &str, lang: Lang) -> Vec<(&str, Kind)> {
        tokens(src, lang).into_iter().filter(|r| !matches!(r.2, Kind::Comment | Kind::Str | Kind::Number)).map(|(s, e, k)| (&src[s..e], k)).collect()
    }

    #[test]
    fn names_are_variables_in_every_language_with_code() {
        let js = words("const total = items.length + obj.count;", Lang::Script);
        for w in ["total", "items", "length", "obj", "count"] {
            assert!(js.contains(&(w, Kind::Variable)), "{w} {js:?}");
        }
        let py = words("def f(self, x):\n    return self.y + x\n", Lang::Python);
        assert!(py.contains(&("self", Kind::Keyword)) && py.contains(&("x", Kind::Variable)) && py.contains(&("y", Kind::Variable)));
        assert!(words("int n = a[0];", Lang::CLike).contains(&("n", Kind::Variable)));
        assert!(words("String s = x.name;", Lang::Java).contains(&("name", Kind::Variable)));
        // not in data, prose or shell files
        for (src, lang) in [("{\"a\": b}", Lang::Json), ("a = b", Lang::Toml), ("a: b", Lang::Yaml), ("hello world", Lang::Plain), ("echo foo", Lang::Shell)] {
            assert!(!words(src, lang).iter().any(|(_, k)| *k == Kind::Variable), "{lang:?}");
        }
    }

    #[test]
    fn typescript_generic_calls_are_calls() {
        let ts = words("const a = useState<string>(0); const b = map<Map<string, number>>(x); if (i < n && n > (m)) {}", Lang::Script);
        for w in ["useState", "map"] {
            assert!(ts.contains(&(w, Kind::Function)), "{w} {ts:?}");
        }
        // a comparison is no generic call
        assert!(ts.contains(&("i", Kind::Variable)) && ts.contains(&("n", Kind::Variable)));
        assert!(!ts.iter().any(|(w, k)| *w == "n" && *k == Kind::Function));
    }
}

#[cfg(test)]
mod search_more_tests {
    use super::search::*;

    fn q(text: &str) -> Query {
        Query { text: text.into(), ..Default::default() }
    }

    fn rep(text: &str, q: &Query, with: &str, keep_case: bool) -> (String, usize) {
        replace_text(text, &Matcher::new(q).unwrap(), With { text: with, keep_case }, Only::All)
    }

    #[test]
    fn regular_expressions_find_and_replace_with_groups() {
        let re = Query { regex: true, ..q(r"(\w+)@(\w+)") };
        let m = Matcher::new(&re).unwrap();
        // `\w` takes the Chinese letter too, and the offsets are characters
        assert_eq!(m.find("a@b and 中c@d"), vec![(0, 3), (8, 12)]);
        assert_eq!(rep("a@b c@d", &re, "$2:$1", false), ("b:a d:c".to_string(), 2));
        // a plain text is no pattern: `.` and `$1` mean themselves
        assert_eq!(rep("a.b axb", &q("a.b"), "$1", false), ("$1 axb".to_string(), 1));
        // empty matches are none, `$` works in a file with Windows line ends, case and whole words apply
        assert_eq!(rep("abc", &Query { regex: true, ..q("x*") }, "-", false).1, 0);
        assert_eq!(rep("one\r\ntwo\r\n", &Query { regex: true, ..q("e$") }, "E", false).0, "onE\r\ntwo\r\n");
        assert_eq!(Matcher::new(&Query { regex: true, word: true, ..q("a|b") }).unwrap().find("a ab b").len(), 2);
        assert_eq!(Matcher::new(&Query { regex: true, case: true, ..q("A") }).unwrap().find("aA").len(), 1);
        // a pattern that does not parse says why
        assert!(Matcher::new(&Query { regex: true, ..q("(") }).is_err());
        let r = search(&[], &Query { regex: true, ..q("(") }, &std::sync::atomic::AtomicBool::new(false));
        assert!(r.error.is_some() && r.files.is_empty());
        // only the match at one place
        let m = Matcher::new(&q("a")).unwrap();
        assert_eq!(replace_text("a a", &m, With { text: "b", keep_case: false }, Only::At(0, 2)), ("a b".to_string(), 1));
    }

    #[test]
    fn a_replacement_can_keep_the_case_of_what_it_replaces() {
        assert_eq!(follow_case("FOO", "bar"), "BAR");
        assert_eq!(follow_case("Foo", "bar"), "Bar");
        assert_eq!(follow_case("foo", "BAR"), "bar");
        assert_eq!(follow_case("fOo", "bar"), "bar");
        assert_eq!(follow_case("123", "Bar"), "Bar");
        assert_eq!(rep("foo Foo FOO", &q("foo"), "bar", true).0, "bar Bar BAR");
        assert_eq!(rep("foo Foo FOO", &q("foo"), "bar", false).0, "bar bar bar");
    }

    #[test]
    fn globs_fit_names_and_paths() {
        assert!(glob("*.rs", "a.rs") && !glob("*.rs", "src/a.rs") && glob("**/*.rs", "src/a.rs") && glob("**/*.rs", "a.rs"));
        assert!(glob("src/*/mod.rs", "src/code/mod.rs") && !glob("src/*/mod.rs", "src/a/b/mod.rs") && glob("src/**/mod.rs", "src/a/b/mod.rs"));
        assert!(glob("a?c", "abc") && !glob("a?c", "a/c") && glob("*", "anything") && !glob("a", "ab"));
        // the file filters take patterns too
        assert!(wanted("*.test.ts", "", "x/a.test.ts") && !wanted("*.test.ts", "", "x/a.ts"));
        assert!(wanted("", "*.min.js, test/", "a.js") && !wanted("", "*.min.js, test/", "a.min.js") && !wanted("", "*.min.js, test/", "test/a.js"));
        assert!(wanted("src/*/", "", "src/a/b.rs") || wanted("src/", "", "src/a/b.rs"));
    }

    #[test]
    fn gitignore_has_wildcards_negations_and_nested_files() {
        let ig = Ignore::parse("# note\n*.log\n!keep.log\nbuild/\n/out\ndocs/*.tmp\n**/gen\n");
        assert_eq!(ig.verdict("a.log", false), Some(true));
        assert_eq!(ig.verdict("x/a.log", false), Some(true));
        assert_eq!(ig.verdict("x/keep.log", false), Some(false), "a later `!` takes it back");
        assert_eq!(ig.verdict("build", true), Some(true));
        assert_eq!(ig.verdict("build", false), None, "a rule with a slash at its end is for folders");
        assert_eq!(ig.verdict("out", true), Some(true));
        assert_eq!(ig.verdict("x/out", true), None, "a rule with a slash at its start is for the top");
        assert_eq!(ig.verdict("docs/a.tmp", false), Some(true));
        assert_eq!(ig.verdict("docs/x/a.tmp", false), None);
        assert_eq!(ig.verdict("a/b/gen", true), Some(true));
        assert_eq!(ig.verdict("src/a.rs", false), None);

        let dir = std::env::temp_dir().join(format!("v9-ign-{}", std::process::id()));
        for (name, text) in [(".gitignore", "*.log\n"), ("sub/.gitignore", "!keep.log\nlocal.txt\n"), ("sub/keep.log", "x"), ("sub/local.txt", "x"), ("sub/a.log", "x"), ("top.log", "x"), ("sub/ok.txt", "x")] {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let files: Vec<String> = project_files(std::slice::from_ref(&dir), "", "", &std::sync::atomic::AtomicBool::new(false)).iter().map(|p| p.strip_prefix(&dir).unwrap().to_string_lossy().replace('\\', "/")).collect();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(files, vec![".gitignore", "sub/.gitignore", "sub/keep.log", "sub/ok.txt"]);
    }
}

#[cfg(test)]
mod scanner_more_tests {
    use super::*;
    use crate::check::check;

    fn runs(src: &str, lang: Lang) -> Vec<(&str, Kind)> {
        decorate(src, lang, tokens(src, lang)).into_iter().map(|(s, e, k)| (&src[s..e], k)).collect()
    }

    #[test]
    fn php_heredocs_are_strings_and_interpolate() {
        let src = "<?php\n$a = <<<EOT\nHello $name, you owe {$x} \\$no.\nif (1) { echo; }\nEOT;\n$b = <<<'RAW'\n$raw (\nRAW;\nreturn $a;\n";
        let r = runs(src, Lang::Php);
        // one string, with the variable of the text lit; the code in it is no code
        assert!(r.contains(&("$name", Kind::Variable)) && r.contains(&("$x", Kind::Variable)));
        assert!(!r.contains(&("$no", Kind::Variable)), "an escaped dollar is text");
        assert!(!r.iter().any(|(w, k)| (*w == "if" || *w == "echo") && *k != Kind::Str));
        // a nowdoc does not interpolate
        assert!(r.iter().any(|(w, k)| w.starts_with("<<<'RAW'") && *k == Kind::Str) && !r.contains(&("$raw", Kind::Variable)));
        // and the code after both is code again
        assert!(r.contains(&("return", Kind::Control)));
        // brackets in a heredoc are not counted
        assert!(check(src, Lang::Php, &tokens(src, Lang::Php)).is_empty());
        // no closing label: to the end
        assert_eq!(tokens("<?php\n$a = <<<X\nabc\n", Lang::Php).last().map(|r| r.2), Some(Kind::Str));
    }

    #[test]
    fn variables_in_double_quoted_strings_are_variables() {
        let r = runs("<?php echo \"a $b and {$c->d} \\$e\" . 'x $f';", Lang::Php);
        assert!(r.contains(&("$b", Kind::Variable)) && r.contains(&("$c", Kind::Variable)));
        assert!(!r.contains(&("$e", Kind::Variable)) && !r.iter().any(|(w, k)| w.contains("$f") && *k == Kind::Variable));
        // the pieces make the string again
        let joined: String = r.iter().filter(|(_, k)| matches!(k, Kind::Str | Kind::Variable)).map(|(w, _)| *w).collect::<Vec<_>>().concat();
        assert!(joined.contains("\"a $b and {$c->d} \\$e\""));
    }

    #[test]
    fn a_comment_is_one_grey_run_whatever_it_says() {
        let src = "/**\n * Does it.\n * @param int $a the a\n * {@link Foo} mail me@x.org\n */\nfunction f($a) {}\n// @todo `x` \"y\" 1\n";
        let r = runs(src, Lang::Script);
        assert_eq!(r.iter().filter(|(_, k)| *k == Kind::Comment).count(), 2, "{r:?}");
        assert!(!r.iter().any(|(w, k)| w.starts_with('@') && *k != Kind::Comment));
        assert!(check(src, Lang::Script, &tokens(src, Lang::Script)).is_empty());
        assert!(runs("/// @see Foo\nfn a() {}\n", Lang::Rust).iter().any(|(w, k)| w.starts_with("/// @see") && *k == Kind::Comment));
        // and it is grey: neither green nor any colour of the code
        let (dark, light) = (kind_color(Kind::Comment, true), kind_color(Kind::Comment, false));
        assert!(dark.g().abs_diff(dark.r()) < 20 && light.g().abs_diff(light.r()) < 20, "{dark:?} {light:?}");
    }

    #[test]
    fn javascript_patterns_are_strings_and_division_is_not() {
        let src = "const r = /[/]\\/(a|b)+/gi.test(x); const q = a / b / c; if (x) return /\\d+/.exec(y);\nfoo(/}/);";
        let r = runs(src, Lang::Script);
        assert!(r.contains(&("/[/]\\/(a|b)+/gi", Kind::Regex)), "{r:?}");
        assert!(r.contains(&("/\\d+/", Kind::Regex)) && r.contains(&("/}/", Kind::Regex)));
        // the divisions are not patterns, and the brackets in patterns are not brackets
        assert!(!r.iter().any(|(w, k)| *k == Kind::Regex && w.contains("b /")));
        assert!(check(src, Lang::Script, &tokens(src, Lang::Script)).is_empty(), "{:?}", check(src, Lang::Script, &tokens(src, Lang::Script)));
        // JSX closing tags are not patterns
        assert!(!runs("const a = <div>x</div>;\nconst b = <p>y</p>;", Lang::Script).iter().any(|(_, k)| *k == Kind::Regex));
        // a pattern that does not end on its line is a division
        assert!(!runs("a = b /\n c / d", Lang::Script).iter().any(|(_, k)| *k == Kind::Regex));
    }

    #[test]
    fn files_up_to_the_open_limit_are_coloured() {
        assert!(MAX_HIGHLIGHT >= MAX_FILE as usize);
        let big = "fn a() { let x = 1; }\n".repeat(60_000); // about 1.3 MB
        let a = analyze(&big, Lang::Rust);
        assert!(!a.runs.is_empty() && !a.scopes.is_empty() && a.symbols.len() > 1000);
    }
}

#[cfg(test)]
mod region_view_tests {
    use super::*;

    const SRC: &str = "// region Helpers\nfn a() {\n    1;\n}\n// region Inner\nfn b() {\n    2;\n}\n// endregion\n// endregion\nfn c() {\n    3;\n}\n";

    #[test]
    fn a_region_is_pinned_and_holds_the_blocks_in_it() {
        let s = Scopes::compute(SRC, Lang::Rust, &tokens(SRC, Lang::Rust));
        let headers = |line| s.chain(line).iter().map(|c| c.header).collect::<Vec<_>>();
        assert_eq!(headers(2), vec![0, 1], "inside `a`: the region, then the function");
        assert_eq!(headers(6), vec![0, 4, 5], "regions nest, and the function is in the inner one");
        assert_eq!(headers(11), vec![10], "after the regions only `c`");
        assert_eq!(headers(4), vec![0], "on the header of the inner region only the outer holds it");
        // the sticky rows for a window whose first row is line 2
        assert_eq!(s.sticky(2, 5).iter().map(|c| c.header).collect::<Vec<_>>(), vec![0, 1]);
        // a marker folds as a region, not as a block: one fold per line
        assert_eq!(s.fold_at(0), Some(FoldRange { open: 0, first: 1, last: 9 }));
        assert_eq!(s.all_folds().iter().filter(|f| f.open == 0).count(), 1);
        assert_eq!(s.marks().iter().map(|m| m.1.as_str()).collect::<Vec<_>>(), vec!["Helpers", "Inner"]);
    }

    #[test]
    fn region_names_are_what_follows_the_word() {
        for (line, name) in [("// region Helpers", "Helpers"), ("//#region  A b ", "A b"), ("# region: tests", "tests"), ("#region Fields", "Fields"), ("#pragma region R", "R"), ("// <editor-fold desc=\"x y\">", "x y"), ("// region", "region")] {
            let src = format!("{line}\nx\n// endregion\n");
            let lang = if line.starts_with('#') && !line.starts_with("#pragma") && !line.starts_with("#region") { Lang::Python } else { Lang::CLike };
            let s = Scopes::compute(&src, lang, &tokens(&src, lang));
            assert_eq!(s.marks().first().map(|m| m.1.as_str()), Some(name), "{line}");
        }
    }

    #[test]
    fn the_breadcrumbs_list_regions_with_their_symbols() {
        let a = analyze(SRC, Lang::Rust);
        let names = |line| a.symbols.path_at(line).into_iter().map(|i| a.symbols.get(i).name.clone()).collect::<Vec<_>>();
        assert_eq!(names(2), vec!["Helpers", "a"]);
        assert_eq!(names(6), vec!["Helpers", "Inner", "b"]);
        assert_eq!(names(11), vec!["c"]);
        assert_eq!(a.symbols.get(0).kind, SymKind::Region);
    }

    #[test]
    fn block_comments_of_several_lines_fold() {
        let src = "/* one\n two\n three */\nfn a() {}\n/** doc\n */\n/* single */\nfn b() {}\n";
        let s = Scopes::compute(src, Lang::Rust, &tokens(src, Lang::Rust));
        assert_eq!(s.fold_at(0), Some(FoldRange { open: 0, first: 1, last: 2 }));
        assert_eq!(s.fold_at(4), Some(FoldRange { open: 4, first: 5, last: 5 }));
        assert_eq!(s.fold_at(6), None);
        assert_eq!(s.fold_around(1, |_| false), Some(FoldRange { open: 0, first: 1, last: 2 }));
    }

    #[test]
    fn the_minimap_names_a_region_where_its_line_is() {
        let ctx = egui::Context::default();
        crate::ui::install_fonts(&ctx);
        let dir = std::env::temp_dir().join(format!("v9-minimap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.rs");
        std::fs::write(&path, SRC).unwrap();
        let mut cv = CodeView::default();
        cv.open(&path);
        let p = crate::theme::palette(true);
        let mut out = None;
        for _ in 0..3 {
            let mut o = ctx.run_ui(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 720.))), ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| cv.editor(ui, &[], &p));
            });
            o.textures_delta.clear();
            out = Some(o);
        }
        let texts: Vec<(String, f32)> = out.unwrap().shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos.x)),
            _ => None,
        }).collect();
        std::fs::remove_dir_all(&dir).ok();
        assert!(texts.iter().any(|(t, x)| t == "Helpers" && *x > 700.0) && texts.iter().any(|(t, x)| t == "Inner" && *x > 700.0), "{texts:?}");
    }
}

#[cfg(test)]
mod disk_tests {
    use super::*;

    struct Dir {
        dir: PathBuf,
    }

    impl Dir {
        fn new(files: &[(&str, &str)]) -> Dir {
            static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!("v9-disk-{}-{}", std::process::id(), COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
            std::fs::create_dir_all(&dir).unwrap();
            for (n, t) in files {
                std::fs::write(dir.join(n), t).unwrap();
            }
            Dir { dir }
        }
        fn path(&self, n: &str) -> PathBuf {
            self.dir.join(n)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.dir).ok();
        }
    }

    /// Another program writes the file a moment later (a time that the disk tells apart).
    fn write_later(path: &Path, text: &str) {
        std::thread::sleep(std::time::Duration::from_millis(30));
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn explorer_hover_shows_the_full_ancestor_guides() {
        let d = Dir::new(&[("root.txt", "")]);
        let outer = d.path("outer");
        let inner = outer.join("inner");
        let leaf = inner.join("leaf.txt");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(&leaf, "").unwrap();
        std::fs::write(inner.join("other.txt"), "").unwrap();
        std::fs::write(outer.join("peer.txt"), "").unwrap();

        let mut cv = CodeView::default();
        cv.expanded.extend([outer, inner]);
        cv.open(&leaf);
        let ctx = egui::Context::default();
        crate::ui::install_fonts(&ctx);
        let scm = crate::scm::Scm::default();
        let p = crate::theme::palette(true);
        let mut frame = |events| {
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    cv.explorer(ui, std::slice::from_ref(&d.dir), &scm, &p);
                });
            });
            out.textures_delta.clear();
            out.shapes
        };
        let guides = |shapes: &[egui::epaint::ClippedShape]| {
            shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::LineSegment { points, stroke }
                    if stroke.color == p.weak.gamma_multiply(0.35) => Some(*points),
                _ => None,
            }).collect::<Vec<_>>()
        };

        let initial = frame(vec![]);
        assert!(guides(&initial).is_empty());
        let row_center = |name| {
            initial.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == name => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            }).unwrap()
        };
        let hover = |name| vec![egui::Event::PointerMoved(row_center(name))];
        let spans_row = |guide: [egui::Pos2; 2], name| {
            (guide[0].y..guide[1].y).contains(&row_center(name).y)
        };

        let mut leaf_guides = guides(&frame(hover("leaf.txt")));
        leaf_guides.sort_by(|a, b| a[0].x.total_cmp(&b[0].x));
        let [outer_guide, inner_guide] = leaf_guides.as_slice() else {
            panic!("expected both ancestor guides, got {leaf_guides:?}");
        };
        assert!(outer_guide[0].x < inner_guide[0].x);
        for name in ["inner", "leaf.txt", "other.txt", "peer.txt"] {
            assert!(spans_row(*outer_guide, name), "{name}");
        }
        for name in ["leaf.txt", "other.txt"] {
            assert!(spans_row(*inner_guide, name), "{name}");
        }
        assert!(!spans_row(*outer_guide, "outer"));
        assert!(!spans_row(*outer_guide, "root.txt"));
        assert!(!spans_row(*inner_guide, "inner"));
        assert!(!spans_row(*inner_guide, "peer.txt"));
        assert_eq!(guides(&frame(hover("peer.txt"))), [*outer_guide]);
        assert!(guides(&frame(vec![egui::Event::PointerGone])).is_empty());
        assert!(guides(&frame(hover("root.txt"))).is_empty());
    }

    #[test]
    fn the_explorer_reads_a_folder_again_when_something_is_added_removed_or_renamed() {
        let d = Dir::new(&[("a.txt", "a")]);
        std::fs::create_dir_all(d.path("sub")).unwrap();
        let mut cv = CodeView::default();
        for dir in [d.dir.clone(), d.path("sub")] {
            cv.watch.note_dir(&dir);
            cv.listings.insert(dir.clone(), std::rc::Rc::new(list_dir(&dir)));
        }
        cv.check_disk();
        assert_eq!(cv.listings.len(), 2, "nothing changed: the listings stay");
        // added
        write_later(&d.path("b.txt"), "b");
        cv.check_disk();
        assert!(!cv.listings.contains_key(&d.dir) && cv.listings.contains_key(&d.path("sub")));
        // listed again, then renamed, then removed
        for what in 0..2 {
            cv.watch.note_dir(&d.dir);
            cv.listings.insert(d.dir.clone(), std::rc::Rc::new(list_dir(&d.dir)));
            std::thread::sleep(std::time::Duration::from_millis(30));
            if what == 0 {
                std::fs::rename(d.path("b.txt"), d.path("c.txt")).unwrap();
            } else {
                std::fs::remove_file(d.path("c.txt")).unwrap();
            }
            cv.check_disk();
            assert!(!cv.listings.contains_key(&d.dir), "{what}");
        }
        // a folder that is gone loses its listing too
        std::fs::remove_dir_all(d.path("sub")).unwrap();
        cv.check_disk();
        assert!(cv.listings.is_empty());
    }

    #[test]
    fn an_open_file_that_changed_is_read_again_and_keeps_its_place() {
        let d = Dir::new(&[("a.txt", "one\ntwo\n")]);
        let mut cv = CodeView::default();
        cv.open(&d.path("a.txt"));
        cv.tabs[0].caret_at = 5;
        cv.tabs[0].scroll_y = 40.0;
        cv.check_disk();
        assert_eq!(cv.tabs[0].text, "one\ntwo\n");
        assert!(!cv.tabs[0].external, "nothing changed");
        write_later(&d.path("a.txt"), "one\nTWO\nthree\n");
        cv.check_disk();
        let t = &cv.tabs[0];
        assert_eq!(t.text, "one\nTWO\nthree\n");
        assert!(!t.dirty() && !t.external);
        assert_eq!((t.caret_at, t.restore_caret, t.restore_scroll), (5, Some(5), Some(40.0)));
        // a touch that changes nothing is no reload
        let before = cv.tabs[0].disk;
        std::thread::sleep(std::time::Duration::from_millis(30));
        std::fs::write(d.path("a.txt"), "one\nTWO\nthree\n").unwrap();
        cv.tabs[0].caret_at = 7;
        cv.check_disk();
        assert_ne!(cv.tabs[0].disk, before);
        assert_eq!(cv.tabs[0].caret_at, 7);
    }

    #[test]
    fn a_tab_with_changes_is_never_overwritten_and_says_so() {
        let d = Dir::new(&[("a.txt", "one\n")]);
        let mut cv = CodeView::default();
        cv.open(&d.path("a.txt"));
        cv.tabs[0].text.push_str("mine\n");
        write_later(&d.path("a.txt"), "theirs\n");
        cv.check_disk();
        assert!(cv.tabs[0].external);
        assert_eq!(cv.tabs[0].text, "one\nmine\n");
        // it says so once, not every second
        cv.tabs[0].external = false;
        cv.check_disk();
        assert!(!cv.tabs[0].external);
        // saving makes the file ours again, with no word about it
        write_later(&d.path("a.txt"), "theirs again\n");
        cv.check_disk();
        assert!(cv.tabs[0].external);
        cv.save_active();
        cv.check_disk();
        assert!(!cv.tabs[0].external && !cv.tabs[0].dirty());
        assert_eq!(std::fs::read_to_string(d.path("a.txt")).unwrap(), "one\nmine\n");
    }

    #[test]
    fn a_file_that_goes_away_is_flagged_and_comes_back() {
        let d = Dir::new(&[("a.txt", "one\n")]);
        let mut cv = CodeView::default();
        cv.open(&d.path("a.txt"));
        std::fs::remove_file(d.path("a.txt")).unwrap();
        cv.check_disk();
        assert!(cv.tabs[0].deleted && !cv.tabs[0].deleted_ack && !cv.tabs[0].dirty());
        // the file is written again by someone: the tab takes it
        write_later(&d.path("a.txt"), "back\n");
        cv.check_disk();
        assert!(!cv.tabs[0].deleted);
        assert_eq!(cv.tabs[0].text, "back\n");
        // gone again, and kept: its text is unsaved now, and saving writes it
        std::fs::remove_file(d.path("a.txt")).unwrap();
        cv.check_disk();
        cv.tabs[0].deleted_ack = true;
        cv.tabs[0].saved = String::new();
        assert!(cv.tabs[0].dirty());
        cv.save_active();
        cv.check_disk();
        assert!(!cv.tabs[0].deleted && d.path("a.txt").exists());
    }

    #[test]
    fn the_banner_offers_what_can_be_done() {
        let d = Dir::new(&[("a.txt", "one\n")]);
        let mut cv = CodeView::default();
        cv.open(&d.path("a.txt"));
        cv.tabs[0].text.push_str("mine\n");
        write_later(&d.path("a.txt"), "theirs\n");
        cv.check_disk();
        let ctx = egui::Context::default();
        crate::ui::install_fonts(&ctx);
        let p = crate::theme::palette(true);
        let shown = |cv: &mut CodeView| -> Vec<String> {
            let mut o = ctx.run_ui(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 400.))), ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| cv.disk_banner(ui, &p));
            });
            o.textures_delta.clear();
            o.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            }).collect()
        };
        let texts = shown(&mut cv);
        assert!(texts.iter().any(|t| *t == tr("This file changed on disk, and so did your copy.")) && texts.iter().any(|t| *t == tr("Reload from disk")), "{texts:?}");
        // nothing to say once it is dealt with
        cv.tabs[0].external = false;
        assert!(shown(&mut cv).is_empty());
        cv.tabs[0].deleted = true;
        assert!(shown(&mut cv).iter().any(|t| *t == tr("This file was deleted on disk.")));
    }
}

#[cfg(test)]
mod git_margin_tests {
    use super::gitdiff::*;
    use super::*;

    fn marks(base: &str, text: &str) -> Vec<(Change, u32, u32)> {
        diff(base, text).into_iter().map(|m| (m.kind, m.start, m.len)).collect()
    }

    #[test]
    fn lines_are_added_modified_or_deleted() {
        use Change::*;
        let base = "a\nb\nc\nd\ne\n";
        assert!(diff(base, base).is_empty());
        assert_eq!(marks(base, "a\nb\nX\nc\nd\ne\n"), vec![(Added, 2, 1)]);
        assert_eq!(marks(base, "a\nB\nc\nd\ne\n"), vec![(Modified, 1, 1)]);
        assert_eq!(marks(base, "a\nb\nd\ne\n"), vec![(Deleted, 2, 0)]);
        // two lines taken for three: modified, and the one more is part of it
        assert_eq!(marks(base, "a\nb\nX\nY\nZ\nd\ne\n"), vec![(Modified, 2, 3)]);
        // several places, the top and the end of the file
        assert_eq!(marks(base, "0\na\nb\nc\nd\ne\nf\n"), vec![(Added, 0, 1), (Added, 6, 1)]);
        assert_eq!(marks(base, "b\nc\nd\n"), vec![(Deleted, 0, 0), (Deleted, 3, 0)]);
        assert_eq!(marks(base, "a\nb\nc\nD\ne\nnew\n"), vec![(Modified, 3, 1), (Added, 5, 1)]);
        // a Windows line end is no change, a trailing space is
        assert!(diff("a\r\nb\r\n", "a\nb\n").is_empty());
        assert_eq!(marks("a\nb\n", "a \nb\n"), vec![(Modified, 0, 1)]);
        // from nothing
        assert_eq!(marks("", "x\ny"), vec![(Modified, 0, 2)]);
        assert_eq!(kind_at(&diff(base, "a\nB\nc\nd\ne\n"), 1), Some(Modified));
        assert_eq!(kind_at(&diff(base, "a\nB\nc\nd\ne\n"), 2), None);
    }

    #[test]
    fn huge_changes_are_one_block_and_cost_little() {
        let base: String = (0..3000).map(|i| format!("line {i}\n")).collect();
        let text: String = (0..3000).map(|i| format!("other {i}\n")).collect();
        let t = std::time::Instant::now();
        let m = diff(&base, &text);
        assert!(t.elapsed().as_millis() < 1000);
        assert_eq!(m.iter().map(|m| (m.kind, m.start)).collect::<Vec<_>>(), vec![(Change::Modified, 0)]);
        // one line changed in a long file: only that line
        let mut edited = base.clone();
        edited = edited.replace("line 1500\n", "changed\n");
        assert_eq!(marks(&base, &edited), vec![(Change::Modified, 1500, 1)]);
    }

    #[test]
    fn env_files_are_shell_like_with_comments() {
        for name in [".env", ".env.example", ".env.local", "prod.env"] {
            assert_eq!(Lang::of(Path::new(name)), Lang::Shell, "{name}");
        }
        assert_eq!(Lang::of(Path::new("environment.rs")), Lang::Rust);
        let src = "# 数据库配置\nDB_HOST=127.0.0.1\n";
        let r = tokens(src, Lang::Shell);
        assert_eq!(r.first().map(|r| (&src[r.0..r.1], r.2)), Some(("# 数据库配置", Kind::Comment)));
    }

    fn git_ok() -> bool {
        std::process::Command::new("git").arg("--version").output().is_ok_and(|o| o.status.success())
    }

    fn repo(files: &[(&str, &str)]) -> PathBuf {
        static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("v9-gitmargin-{}-{}", std::process::id(), COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(&dir).output().unwrap().status.success(), "{args:?}");
        git(&["init", "-q"]);
        for (n, t) in files {
            std::fs::write(dir.join(n), t).unwrap();
        }
        git(&["add", "."]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "x"]);
        dir
    }

    #[test]
    fn git_gives_the_staged_text_and_nothing_for_other_files() {
        if !git_ok() {
            return;
        }
        let dir = repo(&[("a.txt", "one\ntwo\n")]);
        assert_eq!(crate::scm::index_text(&dir.join("a.txt")).as_deref(), Some("one\ntwo\n"));
        std::fs::write(dir.join("a.txt"), "changed\n").unwrap();
        assert_eq!(crate::scm::index_text(&dir.join("a.txt")).as_deref(), Some("one\ntwo\n"), "the working copy is not the base");
        std::fs::write(dir.join("new.txt"), "x").unwrap();
        assert_eq!(crate::scm::index_text(&dir.join("new.txt")), None);
        assert_eq!(crate::scm::index_text(&std::env::temp_dir().join("v9-not-a-repo.txt")), None);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn the_margin_and_the_ruler_show_what_differs_from_git() {
        if !git_ok() {
            return;
        }
        let base: String = (1..=40).map(|i| format!("line {i}\n")).collect();
        let dir = repo(&[("a.txt", &base)]);
        let mut cv = CodeView::default();
        cv.open(&dir.join("a.txt"));
        cv.tabs[0].text = base.replace("line 10\n", "line ten\n").replace("line 30\n", "");
        let ctx = egui::Context::default();
        crate::ui::install_fonts(&ctx);
        let p = crate::theme::palette(true);
        let mut out = None;
        for _ in 0..200 {
            let mut o = ctx.run_ui(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 720.))), ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| cv.editor(ui, &[], &p));
            });
            o.textures_delta.clear();
            let done = !cv.tabs[0].changes.is_empty();
            out = Some(o);
            if done {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        let kinds: Vec<_> = cv.tabs[0].changes.iter().map(|m| (m.kind, m.start)).collect();
        assert_eq!(kinds, vec![(Change::Modified, 9), (Change::Deleted, 29)]);
        // one more frame to draw them: green/blue bars in the margin and marks in the ruler at the right edge
        let mut o = ctx.run_ui(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 720.))), ..Default::default() }, |ui| {
            egui::CentralPanel::default().show(ui, |ui| cv.editor(ui, &[], &p));
        });
        o.textures_delta.clear();
        let _ = out;
        let blue = Color32::from_rgb(0x1b, 0x81, 0xa8);
        let mut rects = Vec::new();
        fn walk(s: &egui::Shape, color: Color32, rects: &mut Vec<egui::Rect>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, color, rects)),
                egui::Shape::Rect(r) if r.fill == color => rects.push(r.rect),
                _ => {}
            }
        }
        o.shapes.iter().for_each(|s| walk(&s.shape, blue, &mut rects));
        let bar = rects.iter().find(|r| r.width() == 3.0 && r.height() == editor_line() && r.left() < 100.0).expect("a bar in the margin");
        let mark = rects.iter().find(|r| r.width() == 3.0 && r.left() > 880.0).expect("a mark in the ruler");
        // the changed line is the 10th: the bar is as far down as its row, and the ruler's mark is in proportion
        assert!((bar.top() - mark.top()).abs() < editor_line() * 12.0);
        std::fs::remove_dir_all(dir).ok();
    }
}

#[cfg(test)]
mod to_chat_tests {
    use super::*;

    #[test]
    fn the_lines_of_the_selection_go_with_it() {
        let dir = std::env::temp_dir().join(format!("v9-lines-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.rs");
        std::fs::write(&path, "one\ntwo\nthree\nfour\n").unwrap();
        let mut cv = CodeView::default();
        cv.open(&path);
        let ctx = egui::Context::default();
        let send = |cv: &mut CodeView, lo: usize, hi: usize| {
            cv.menu_sel = (lo, hi);
            cv.apply_menu_act(MenuAct::ToChat, &ctx);
            cv.to_chat.take().map(|t| (t.first, t.last, t.text))
        };
        // inside one line, across two, and to the start of the line after (which is not in it)
        assert_eq!(send(&mut cv, 1, 3), Some((1, 1, "ne".into())));
        assert_eq!(send(&mut cv, 5, 11), Some((2, 3, "wo\nthr".into())));
        assert_eq!(send(&mut cv, 4, 8), Some((2, 2, "two\n".into())));
        assert_eq!(send(&mut cv, 0, 19), Some((1, 4, "one\ntwo\nthree\nfour\n".into())));
        assert_eq!(send(&mut cv, 3, 3), None, "nothing selected, nothing sent");
        let t = {
            cv.menu_sel = (4, 7);
            cv.apply_menu_act(MenuAct::ToChat, &ctx);
            cv.to_chat.take().unwrap()
        };
        assert_eq!((t.path, t.name.as_str(), t.lang.as_str()), (path, "a.rs", "Rust"));
        std::fs::remove_dir_all(dir).ok();
    }
}

// ---------------------------------------------------------------- definitions: where names point to

mod follow_tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    struct World {
        root: PathBuf,
        index: Index,
    }

    fn world(name: &str, files: &[(&str, &str)]) -> World {
        // tests run side by side: each world gets a folder of its own
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = scratch(&format!("{name}-{}", N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        for (file, text) in files {
            let p = root.join(file);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        let index = Index::build(&Index::default(), std::slice::from_ref(&root), &AtomicBool::new(false));
        World { root, index }
    }

    /// What the word at the `‸` of `marked` (the text of `file`, with the mark taken out) points to.
    fn at(w: &World, file: &str, marked: &str) -> Option<Found> {
        let caret = marked.find('‸').expect("a mark");
        let text = marked.replace('‸', "");
        let path = w.root.join(file);
        let lang = Lang::of(&path);
        let a = analyze(&text, lang);
        let defs: Vec<Arc<Def>> = file_defs(&path, &text, lang, &a.symbols).into_iter().map(Arc::new).collect();
        let look = Lookup { index: &w.index, live: vec![(path.as_path(), defs.as_slice())] };
        let here = Here::new(&path, &text, lang, &a.symbols);
        resolve_name(&here, &look, caret, run_kind_at(&a.runs, caret))
    }

    fn names(f: &Found) -> Vec<String> {
        f.defs.iter().map(|d| format!("{}@{}:{}", d.full_name(), d.path.file_name().unwrap().to_string_lossy(), d.line + 1)).collect()
    }

    const BASE: &str = r#"<?php
namespace App\Controller;

use Psr\Http\Message\ResponseInterface;

class BaseController extends AbstractController
{
    protected $request;

    /**
     * Returns an error response.
     *
     * @param string $msg
     * @param int $error
     * @param array $data
     * @return \Psr\Http\Message\ResponseInterface
     */
    public function error($msg = '', $error = 400, array $data = []): ResponseInterface { return $this->json([]); }

    public function getRequest(): Request
    {
        return $this->request;
    }
}
"#;

    fn php_world() -> World {
        world(
            "php",
            &[
                ("app/BaseController.php", BASE),
                ("app/AbstractController.php", "<?php\nabstract class AbstractController\n{\n    /** The signed in user. */\n    public function getUserId(): int\n    {\n        return 1;\n    }\n}\n"),
                ("app/Request.php", "<?php\nclass Request\n{\n    public function all(): array\n    {\n        return [];\n    }\n}\n"),
                ("app/Logger.php", "<?php\nclass Logger\n{\n    public function error($message)\n    {\n    }\n}\n"),
                ("app/ToUseRedPacketService.php", "<?php\nclass ToUseRedPacketService\n{\n    public function activityPage($tpl, $uid, $language, $all)\n    {\n    }\n}\n"),
            ],
        )
    }

    const HIT: &str = "<?php\nclass RedController extends BaseController\n{\n    public function hit()\n    {\n        $request = $this->getRequest();\n        $uid = $this->getUserId() ?? 0;\n        if (!$uid) {\n            return $this->error('x');\n        }\n        $data = (new ToUseRedPacketService())->activityPage($uid, $request->all());\n        return $request->all();\n    }\n}\n";

    #[test]
    fn this_method_goes_to_the_parent_class_and_not_to_a_method_of_another_class() {
        let w = php_world();
        let f = at(&w, "app/RedController.php", &HIT.replace("$this->error(", "$this->er‸ror(")).unwrap();
        assert_eq!(names(&f), ["BaseController::error@BaseController.php:18"], "{:?}", names(&f));
        let d = &f.defs[0];
        assert_eq!(d.kind, DefKind::Method);
        assert_eq!(d.signature, "public function error($msg = '', $error = 400, array $data = []): ResponseInterface");
        assert_eq!(f.word, "error");
    }

    #[test]
    fn the_comment_above_a_method_is_its_doc() {
        let w = php_world();
        let f = at(&w, "app/RedController.php", &HIT.replace("$this->error(", "$this->er‸ror(")).unwrap();
        let (text, tags) = parse_doc(&f.defs[0].doc);
        assert_eq!(text, "Returns an error response.");
        assert_eq!(tags[0], ("param".to_string(), "string $msg".to_string()));
        assert_eq!(tags[3].0, "return");
    }

    #[test]
    fn a_call_on_a_variable_follows_the_return_type_of_the_method_that_made_it() {
        let w = php_world();
        let f = at(&w, "app/RedController.php", &HIT.replace("return $request->all();", "return $request->a‸ll();")).unwrap();
        assert_eq!(names(&f), ["Request::all@Request.php:4"]);
    }

    #[test]
    fn a_call_on_a_new_object_in_parentheses_goes_to_its_class() {
        let w = php_world();
        let f = at(&w, "app/RedController.php", &HIT.replace("->activityPage(", "->activity‸Page(")).unwrap();
        assert_eq!(names(&f), ["ToUseRedPacketService::activityPage@ToUseRedPacketService.php:4"]);
    }

    #[test]
    fn a_class_after_new_goes_to_the_class() {
        let w = php_world();
        let f = at(&w, "app/RedController.php", &HIT.replace("new ToUse", "new ‸ToUse")).unwrap();
        assert_eq!(f.defs[0].kind, DefKind::Class);
        assert_eq!(names(&f), ["ToUseRedPacketService@ToUseRedPacketService.php:2"]);
    }

    #[test]
    fn a_variable_goes_to_where_it_is_first_written() {
        let w = php_world();
        let f = at(&w, "app/RedController.php", &HIT.replace("return $request->all();", "return $req‸uest->all();")).unwrap();
        assert_eq!(f.defs[0].kind, DefKind::Variable);
        assert_eq!(f.defs[0].line, 5);
        assert_eq!(f.defs[0].signature, "$request = $this->getRequest()");
        assert_eq!((f.defs[0].col, f.word.as_str()), (8, "$request"));
    }

    #[test]
    fn a_receiver_of_unknown_type_lists_every_member_of_that_name() {
        let w = php_world();
        let f = at(&w, "app/RedController.php", &HIT.replace("$this->error('x')", "$mystery->er‸ror('x')")).unwrap();
        let mut got = names(&f);
        got.sort();
        assert_eq!(got, ["BaseController::error@BaseController.php:18", "Logger::error@Logger.php:4"]);
        assert!(f.guess, "the list says it is by name");
        let f = at(&w, "app/RedController.php", &HIT.replace("$this->error('x')", "$this->er‸ror('x')")).unwrap();
        assert!(!f.guess);
    }

    #[test]
    fn a_receiver_of_a_known_outside_type_is_not_matched_by_name() {
        let w = php_world();
        // `Vendor` is not in the project: its `error` is none of the project's
        let src = "<?php\nfunction f()\n{\n    $v = new Vendor();\n    $v->er‸ror();\n}\n";
        assert!(at(&w, "app/x.php", src).is_none());
        let rs = world("rs-vec", &[("src/lib.rs", "pub struct Repo {}\nimpl Repo {\n    pub fn push(&self) {}\n}\n")]);
        let main = "fn f() {\n    let v: Vec<u8> = Vec::new();\n    v.pu‸sh(1);\n}\n";
        assert!(at(&rs, "src/main.rs", main).is_none(), "a Vec is not a Repo");
    }

    #[test]
    fn a_trait_method_is_found_for_a_type_that_implements_the_trait() {
        let lib = "pub trait Show {\n    fn show(&self) -> String {\n        String::new()\n    }\n}\n\npub struct Point {}\n\nimpl Show for Point {}\n";
        let w = world("rs-impl", &[("src/lib.rs", lib)]);
        let main = "fn f(p: Point) {\n    p.sh‸ow();\n}\n";
        let f = at(&w, "src/main.rs", main).unwrap();
        assert_eq!(names(&f), ["Show::show@lib.rs:2"]);
        assert!(!f.guess);
        // the impl is not a place to go to: `Point` is the struct
        let f = at(&w, "src/main.rs", "fn f(p: ‸Point) {}\n").unwrap();
        assert_eq!((f.defs.len(), f.defs[0].kind), (1, DefKind::Struct));
    }

    #[test]
    fn a_pattern_is_not_a_variable() {
        let w = world("rs-pattern", &[("src/lib.rs", "")]);
        let src = "fn f(x: Option<u8>) {\n    let So‸me(n) = x else { return };\n}\n";
        assert!(at(&w, "src/main.rs", src).is_none());
        let src = "fn f(x: Option<u8>) {\n    let Some(n) = x else { return };\n    println!(\"{}\", ‸n);\n}\n";
        assert_eq!(at(&w, "src/main.rs", src).unwrap().defs[0].kind, DefKind::Variable);
    }

    #[test]
    fn a_property_goes_to_its_declaration_with_the_column_after_the_dollar() {
        let w = php_world();
        let f = at(&w, "app/RedController.php", &HIT.replace("$this->error('x')", "$this->req‸uest")).unwrap();
        let d = &f.defs[0];
        assert_eq!((d.kind, d.name.as_str(), d.line, d.col), (DefKind::Property, "request", 7, 15));
    }

    #[test]
    fn the_name_in_a_declaration_is_its_own_definition() {
        let w = php_world();
        let f = at(&w, "app/BaseController.php", &BASE.replace("function getRequest", "function get‸Request")).unwrap();
        assert_eq!(names(&f), ["BaseController::getRequest@BaseController.php:20"]);
    }

    #[test]
    fn this_goes_to_the_class_and_keywords_and_strings_to_nothing() {
        let w = php_world();
        let f = at(&w, "app/RedController.php", &HIT.replace("$this->error('x')", "$th‸is->error('x')")).unwrap();
        assert_eq!(names(&f), ["RedController@RedController.php:2"]);
        assert!(at(&w, "app/RedController.php", &HIT.replace("return $this->error('x');", "ret‸urn $this->error('x');")).is_none());
        assert!(at(&w, "app/RedController.php", &HIT.replace("error('x')", "error('‸x')")).is_none());
        assert!(at(&w, "app/RedController.php", &HIT.replace("?? 0", "?? ‸0")).is_none());
    }

    #[test]
    fn traits_used_in_a_class_body_are_bases_of_it() {
        let w = world("php-trait", &[("a/Greets.php", "<?php\ntrait Greets\n{\n    public function hello() {}\n}\n"), ("a/Person.php", "<?php\nclass Person\n{\n    use Greets;\n}\n")]);
        let f = at(&w, "a/Main.php", "<?php\nclass Main extends Person\n{\n    function run() { $this->he‸llo(); }\n}\n").unwrap();
        assert_eq!(names(&f), ["Greets::hello@Greets.php:4"]);
    }

    const RS: &str = r#"pub struct Editor {
    pub name: String,
    cursor: Cursor,
}

pub struct Cursor {
    pub at: usize,
}

const MAX: usize = 3;

impl Editor {
    /// A new editor.
    pub fn new() -> Self {
        Editor { name: String::new(), cursor: Cursor { at: 0 } }
    }

    /// Moves the cursor.
    pub fn go(&mut self, to: usize) -> Cursor {
        Cursor { at: to }
    }
}

impl Cursor {
    pub fn reset(&mut self) {}
}
"#;

    const MAIN: &str = "fn main() {\n    let mut e = Editor::new();\n    e.go(MAX).reset();\n}\n";

    #[test]
    fn rust_paths_methods_fields_and_constants() {
        let w = world("rust", &[("src/lib.rs", RS)]);
        let f = at(&w, "src/main.rs", &MAIN.replace("Editor::new()", "Editor::ne‸w()")).unwrap();
        assert_eq!(names(&f), ["Editor::new@lib.rs:14"]);
        assert_eq!(f.defs[0].doc, "A new editor.");
        let f = at(&w, "src/main.rs", &MAIN.replace("e.go(MAX)", "e.go(MA‸X)")).unwrap();
        assert_eq!((f.defs[0].kind, f.defs[0].line), (DefKind::Constant, 9));
        let f = at(&w, "src/main.rs", &MAIN.replace("= Editor::new()", "= Ed‸itor::new()")).unwrap();
        assert_eq!((f.defs[0].kind, f.defs[0].line), (DefKind::Struct, 0));
    }

    #[test]
    fn rust_chain_through_self_and_a_returned_type() {
        let w = world("rust-chain", &[("src/lib.rs", RS)]);
        // `Editor::new()` is a `Self`, `go` returns a `Cursor`, which has `reset`
        let f = at(&w, "src/main.rs", &MAIN.replace(".reset()", ".re‸set()")).unwrap();
        assert_eq!(names(&f), ["Cursor::reset@lib.rs:25"]);
        let f = at(&w, "src/main.rs", &MAIN.replace("e.go(", "e.‸go(")).unwrap();
        assert_eq!(names(&f), ["Editor::go@lib.rs:19"]);
    }

    #[test]
    fn rust_struct_fields_are_properties() {
        let w = world("rust-field", &[("src/lib.rs", RS)]);
        let f = at(&w, "src/main.rs", &MAIN.replace("e.go(MAX).reset();", "e.cur‸sor;")).unwrap();
        assert_eq!((f.defs[0].kind, f.defs[0].container.as_deref(), f.defs[0].line), (DefKind::Property, Some("Editor"), 2));
    }

    #[test]
    fn python_methods_of_a_base_class_and_attributes_made_in_init() {
        let src = "class Base:\n    limit = 3\n\n    def run(self):\n        \"\"\"Runs it.\"\"\"\n\n\nclass Job(Base):\n    def __init__(self):\n        self.name = 'x'\n\n    def start(self):\n        self.run()\n        return self.name\n";
        let w = world("py", &[("job.py", src)]);
        let f = at(&w, "job.py", &src.replace("self.run()", "self.ru‸n()")).unwrap();
        assert_eq!(names(&f), ["Base.run@job.py:4"]);
        assert_eq!(f.defs[0].doc, "Runs it.");
        let f = at(&w, "job.py", &src.replace("return self.name", "return self.na‸me")).unwrap();
        assert_eq!((f.defs[0].kind, f.defs[0].line), (DefKind::Property, 9));
        let f = at(&w, "job.py", &src.replace("self.run()", "self.li‸mit")).unwrap();
        assert_eq!((f.defs[0].kind, f.defs[0].container.as_deref()), (DefKind::Property, Some("Base")));
    }

    #[test]
    fn typescript_property_types_lead_through_a_chain() {
        let store = "export class Store {\n  dispatch(action: string): void {\n  }\n}\n";
        let app = "import { Store } from './store';\n\nexport class App {\n  private store: Store;\n\n  run() {\n    this.store.dispatch('go');\n  }\n}\n";
        let w = world("ts", &[("store.ts", store), ("app.ts", app)]);
        let f = at(&w, "app.ts", &app.replace(".dispatch(", ".dis‸patch(")).unwrap();
        assert_eq!(names(&f), ["Store.dispatch@store.ts:2"]);
    }

    #[test]
    fn a_typed_parameter_gives_the_type_of_a_variable() {
        let src = "class A {\n    function f(Request $r) {\n        $r->all();\n    }\n}\n";
        let w = world("param", &[("Request.php", "<?php\nclass Request\n{\n    function all() {}\n}\n")]);
        let f = at(&w, "A.php", &format!("<?php\n{}", src.replace("$r->all()", "$r->a‸ll()"))).unwrap();
        assert_eq!(names(&f), ["Request::all@Request.php:4"]);
    }

    #[test]
    fn open_files_win_over_the_disk() {
        let w = world("live", &[("a.py", "def old():\n    pass\n")]);
        // the editor has the file with another function: the one on disk is not offered
        let f = at(&w, "a.py", "def fresh():\n    pass\n\nfre‸sh()\n").unwrap();
        assert_eq!(names(&f), ["fresh@a.py:1"]);
        assert!(at(&w, "a.py", "def fresh():\n    pass\n\nol‸d()\n").is_none());
    }

    #[test]
    fn signatures_that_span_lines_are_put_on_one() {
        let src = "<?php\nclass A\n{\n    public function make(\n        string $a,\n        int $b = 2,\n    ): static\n    {\n        return $this;\n    }\n}\n";
        let a = analyze(src, Lang::Php);
        let defs = file_defs(Path::new("A.php"), src, Lang::Php, &a.symbols);
        let m = defs.iter().find(|d| d.name == "make").unwrap();
        assert_eq!(m.signature, "public function make(string $a, int $b = 2): static");
    }

    #[test]
    fn bases_of_types_in_each_language() {
        let check = |lang, src: &str, want: &[&str]| {
            let a = analyze(src, lang);
            let defs = file_defs(Path::new("x"), src, lang, &a.symbols);
            assert_eq!(defs[0].bases, want, "{src}");
        };
        check(Lang::Php, "<?php\nclass A extends \\App\\B implements C, D\n{\n}\n", &["B", "C", "D"]);
        check(Lang::Python, "class A(B, metaclass=M):\n    pass\n", &["B"]);
        check(Lang::Rust, "trait A: B + C {\n    fn f(&self);\n}\n", &["B", "C"]);
        check(Lang::Java, "class A extends B<T> implements C {\n}\n", &["B", "C"]);
        check(Lang::CLike, "class A : B, C {\n}\n", &["B", "C"]);
    }

    #[test]
    fn index_keeps_what_has_not_changed_and_rereads_what_has() {
        let w = world("reuse", &[("a.py", "def one():\n    pass\n"), ("b.py", "def two():\n    pass\n")]);
        let again = Index::build(&w.index, std::slice::from_ref(&w.root), &AtomicBool::new(false));
        assert_eq!(again.file_count(), 2);
        assert!(Arc::ptr_eq(&w.index.named("one")[0], &again.named("one")[0]), "the unchanged file is not read again");
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(w.root.join("a.py"), "def one_more():\n    pass\n\n\ndef another():\n    pass\n").unwrap();
        let after = Index::build(&again, std::slice::from_ref(&w.root), &AtomicBool::new(false));
        assert!(after.named("one").is_empty());
        assert_eq!(after.named("another").len(), 1);
        assert!(Arc::ptr_eq(&again.named("two")[0], &after.named("two")[0]));
    }

    #[test]
    fn a_cancelled_build_stops() {
        let w = world("cancel", &[("a.py", "def one():\n    pass\n")]);
        let stop = AtomicBool::new(true);
        assert_eq!(Index::build(&Index::default(), std::slice::from_ref(&w.root), &stop).file_count(), 0);
    }

    #[test]
    fn the_word_under_a_place() {
        let t = "a $this->name_2 + 計算(x)";
        let at = |i: usize| word_at(t, i).map(|(s, e)| &t[s..e]);
        assert_eq!(at(3), Some("$this"));
        assert_eq!(at(9), Some("name_2"));
        assert_eq!(at(15), Some("name_2"), "a place at the end of a word is in it");
        assert_eq!(at(17), None, "between words and signs");
        assert_eq!(at(t.find('計').unwrap()), Some("計算"));
    }
}

// ---------------------------------------------------------------- definitions in the real editor

mod follow_ui_tests {
    use super::*;

    /// The editor in an egui context of its own, run frame by frame like the window does.
    pub(super) struct Rig {
        pub(super) cv: CodeView,
        ctx: egui::Context,
        p: Palette,
        t: f64,
        dir: PathBuf,
    }

    pub(super) fn keys(key: Key, mods: Modifiers) -> Vec<egui::Event> {
        [true, false].map(|pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: mods }).to_vec()
    }

    impl Rig {
        pub(super) fn new(name: &str, files: &[(&str, &str)], open: &str) -> Rig {
            static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let dir = scratch(&format!("{name}-{}", N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
            for (file, text) in files {
                std::fs::write(dir.join(file), text).unwrap();
            }
            let mut cv = CodeView::default();
            cv.open(&dir.join(open));
            let mut rig = Rig { cv, ctx: egui::Context::default(), p: crate::theme::palette(true), t: 0.0, dir };
            // the project is read in the background: frames until it is in
            for _ in 0..800 {
                rig.frame(0.02, vec![], Modifiers::NONE);
                if rig.cv.defs.settled() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(rig.cv.defs.settled(), "the index never finished");
            rig.frame(0.02, vec![], Modifiers::NONE);
            rig
        }

        pub(super) fn frame(&mut self, dt: f64, events: Vec<egui::Event>, mods: Modifiers) {
            self.t += dt;
            let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 700.0));
            let mut events = events;
            events.insert(0, egui::Event::ModifiersChanged(mods));
            let mut input = egui::RawInput { events, time: Some(self.t), screen_rect: Some(screen), ..Default::default() };
            input.focused = true;
            let roots = [self.dir.clone()];
            let (cv, p) = (&mut self.cv, &self.p);
            let mut out = self.ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| cv.editor(ui, &roots, p));
            });
            out.textures_delta.clear();
        }

        /// Moves the pointer along the row of `line` (from 0) until it is on the word that starts at `byte`. The rows are
        /// about 20 high, but a blank line or a lone brace is a little different, so the height is tried around.
        pub(super) fn point_at(&mut self, line: usize, byte: usize) -> egui::Pos2 {
            let mut seen = Vec::new();
            for dy in [0.0, 6.0, 12.0, -6.0, 18.0, -12.0] {
                let y = 45.0 + 20.0 * line as f32 + dy;
                for x in (40..700).step_by(3) {
                    let pos = egui::pos2(x as f32, y);
                    self.frame(0.02, vec![egui::Event::PointerMoved(pos)], Modifiers::NONE);
                    if self.cv.track.hovered_start() == Some(byte) {
                        return pos;
                    }
                    if let Some(s) = self.cv.track.hovered_start() {
                        if !seen.contains(&s) {
                            seen.push(s);
                        }
                    }
                }
            }
            panic!("the pointer was never on the word at byte {byte}; it was on the words at {seen:?}");
        }

        pub(super) fn click(&mut self, pos: egui::Pos2, mods: Modifiers) {
            let btn = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: mods };
            self.frame(0.02, vec![egui::Event::PointerMoved(pos)], mods);
            self.frame(0.02, vec![btn(true)], mods);
            self.frame(0.02, vec![btn(false)], mods);
        }

        pub(super) fn front(&self) -> String {
            self.cv.tabs[self.cv.active].name()
        }
    }

    const LIB: &str = "<?php\nclass Base\n{\n    /** Says hi. */\n    public function hello($who) {}\n}\n";
    const MAIN: &str = "<?php\nclass Main extends Base\n{\n    public function run()\n    {\n        $this->hello('x');\n    }\n}\n";

    fn at_hello(text: &str) -> usize {
        text.find("hello").unwrap()
    }

    #[test]
    fn resting_on_a_name_shows_its_card_and_cmd_click_goes_to_it() {
        let mut r = Rig::new("ui-go", &[("lib.php", LIB), ("main.php", MAIN)], "main.php");
        let pos = r.point_at(5, at_hello(MAIN));
        assert_eq!(r.cv.track.card_names(), None, "the card waits for the pointer to rest");
        for _ in 0..3 {
            r.frame(0.2, vec![egui::Event::PointerMoved(pos)], Modifiers::NONE);
        }
        assert_eq!(r.cv.track.card_names(), Some(vec!["Base::hello".to_string()]));
        // a plain click stays in the file
        r.click(pos, Modifiers::NONE);
        assert_eq!(r.front(), "main.php");
        r.click(pos, Modifiers::COMMAND);
        assert_eq!(r.front(), "lib.php");
        let want = LIB[..at_hello(LIB)].chars().count();
        assert_eq!(r.cv.cursor_target(), Some((want, want)), "the caret goes to the name");
        assert_eq!(r.cv.track.back.len(), 1);
        // and back to where it came from
        r.cv.step_history(false);
        assert_eq!(r.front(), "main.php");
        assert!(r.cv.track.back.is_empty() && r.cv.track.fwd.len() == 1);
        r.cv.step_history(true);
        assert_eq!(r.front(), "lib.php");
    }

    #[test]
    fn f12_goes_to_the_declaration_of_the_name_at_the_caret() {
        let mut r = Rig::new("ui-f12", &[("lib.php", LIB), ("main.php", MAIN)], "main.php");
        let pos = r.point_at(5, at_hello(MAIN));
        r.click(pos, Modifiers::NONE);
        r.frame(0.02, keys(Key::F12, Modifiers::NONE), Modifiers::NONE);
        r.frame(0.02, vec![], Modifiers::NONE);
        assert_eq!(r.front(), "lib.php");
    }

    #[test]
    fn a_name_with_several_declarations_opens_a_list_to_pick_from() {
        let other = "<?php\nclass Other\n{\n    public function hello() {}\n}\n";
        let main = "<?php\nfunction run($mystery)\n{\n    $mystery->hello();\n}\n";
        let mut r = Rig::new("ui-list", &[("lib.php", LIB), ("other.php", other), ("main.php", main)], "main.php");
        let pos = r.point_at(3, at_hello(main));
        r.click(pos, Modifiers::COMMAND);
        let (names, sel) = r.cv.track.peek_names().expect("a list");
        assert_eq!((names.len(), sel), (2, 0), "{names:?}");
        assert_eq!(r.front(), "main.php", "nothing opens before a pick");
        r.frame(0.02, keys(Key::ArrowDown, Modifiers::NONE), Modifiers::NONE);
        assert_eq!(r.cv.track.peek_names().unwrap().1, 1);
        r.frame(0.02, keys(Key::Enter, Modifiers::NONE), Modifiers::NONE);
        assert!(r.cv.track.peek_names().is_none());
        // the list is in file order: Base (lib.php) first, Other second
        assert_eq!(r.front(), if names[1].starts_with("Other") { "other.php" } else { "lib.php" });
    }

    #[test]
    fn escape_closes_the_list_without_going() {
        let other = "<?php\nclass Other\n{\n    public function hello() {}\n}\n";
        let main = "<?php\nfunction run($mystery)\n{\n    $mystery->hello();\n}\n";
        let mut r = Rig::new("ui-esc", &[("lib.php", LIB), ("other.php", other), ("main.php", main)], "main.php");
        let pos = r.point_at(3, at_hello(main));
        r.click(pos, Modifiers::COMMAND);
        assert!(r.cv.track.peek_names().is_some());
        r.frame(0.02, keys(Key::Escape, Modifiers::NONE), Modifiers::NONE);
        assert!(r.cv.track.peek_names().is_none());
        assert_eq!(r.front(), "main.php");
    }

    #[test]
    fn cmd_click_on_the_declaration_itself_looks_for_its_uses() {
        let mut r = Rig::new("ui-usages", &[("lib.php", LIB), ("main.php", MAIN)], "lib.php");
        let pos = r.point_at(4, at_hello(LIB) - LIB[..at_hello(LIB)].rfind('\n').map_or(0, |_| 0));
        r.click(pos, Modifiers::COMMAND);
        assert!(r.cv.search_open());
        assert_eq!(r.cv.search.q.text, "hello");
        assert!(r.cv.search.q.word);
        assert_eq!(r.front(), "lib.php");
    }

    #[test]
    fn a_name_nothing_declares_is_said_so() {
        let main = "<?php\nfunction run()\n{\n    nothing_declares_this();\n}\n";
        let mut r = Rig::new("ui-missing", &[("main.php", main)], "main.php");
        let pos = r.point_at(3, main.find("nothing").unwrap());
        r.click(pos, Modifiers::NONE);
        r.frame(0.02, keys(Key::F12, Modifiers::NONE), Modifiers::NONE);
        assert!(r.cv.notice.as_deref().is_some_and(|n| n.contains("nothing_declares_this")), "{:?}", r.cv.notice);
        assert_eq!(r.front(), "main.php");
    }

    #[test]
    fn card_tag_lines_split_into_code_and_text() {
        assert_eq!(tag_parts("param", "string $msg The message"), ("string $msg".to_string(), "The message".to_string()));
        assert_eq!(tag_parts("param", "$msg The message"), ("$msg".to_string(), "The message".to_string()));
        assert_eq!(tag_parts("return", "\\Psr\\ResponseInterface the response"), ("\\Psr\\ResponseInterface".to_string(), "the response".to_string()));
        assert_eq!(tag_parts("deprecated", "use other"), (String::new(), "use other".to_string()));
    }
}

// ---------------------------------------------------------------- what the language offers

mod builtin_tests {
    use super::*;

    /// The entries for the word at the `‸` of `marked`, a file called `file`.
    fn tip(file: &str, marked: &str) -> Option<Vec<&'static str>> {
        let caret = marked.find('‸').expect("a mark");
        let text = marked.replace('‸', "");
        let path = PathBuf::from(file);
        let lang = Lang::of(&path);
        let a = analyze(&text, lang);
        let here = Here::new(&path, &text, lang, &a.symbols);
        builtin_at(&here, caret, run_kind_at(&a.runs, caret)).map(|v| v.into_iter().map(|b| b.display).collect())
    }

    #[test]
    fn php_functions_with_their_signature_and_description() {
        let path = PathBuf::from("a.php");
        let text = "<?php\nif (is_array($value) && !empty($value)) {}\n";
        let a = analyze(text, Lang::Php);
        let here = Here::new(&path, text, Lang::Php, &a.symbols);
        let at = text.find("is_array").unwrap() + 2;
        let found = builtin_at(&here, at, run_kind_at(&a.runs, at)).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].signature, "is_array( mixed $value ): bool");
        assert_eq!(found[0].doc, "Finds whether a variable is an array");
        // `empty` is a keyword to the colouring, and still a name with a card
        assert_eq!(tip("a.php", "<?php\nif (!em‸pty($v)) {}\n"), Some(vec!["empty"]));
        assert_eq!(tip("a.php", "<?php\narray_ma‸p(fn($x) => $x, $a);\n"), Some(vec!["array_map"]));
    }

    #[test]
    fn variables_strings_comments_and_unknown_words_have_no_card() {
        assert_eq!(tip("a.php", "<?php\n$cou‸nt = 1;\n"), None);
        assert_eq!(tip("a.php", "<?php\n$a = 'is_ar‸ray';\n"), None);
        assert_eq!(tip("a.php", "<?php\n// is_ar‸ray\n"), None);
        assert_eq!(tip("a.php", "<?php\nmy_own_fun‸ction();\n"), None);
        assert_eq!(tip("notes.md", "is_ar‸ray\n"), None, "a file of prose has no table");
    }

    #[test]
    fn javascript_methods_by_owner_and_namespaces_by_name() {
        assert_eq!(tip("a.js", "Math.ma‸x(1, 2);\n"), Some(vec!["Math.max"]));
        assert_eq!(tip("a.ts", "console.lo‸g(1);\n"), Some(vec!["console.log"]));
        assert_eq!(tip("a.js", "items.ma‸p(x => x);\n"), Some(vec!["Array.map"]));
        // a value of unknown type: every owner that has the method
        let mut got = tip("a.js", "items.inc‸ludes('a');\n").unwrap();
        got.sort();
        assert_eq!(got, ["Array.includes", "String.includes"]);
        // a namespace is reached by its name only
        assert_eq!(tip("a.js", "foo.ma‸x(1);\n"), None);
        assert_eq!(tip("a.js", "parseI‸nt('1');\n"), Some(vec!["parseInt"]));
    }

    #[test]
    fn python_builtins_modules_and_string_methods() {
        assert_eq!(tip("a.py", "n = le‸n(x)\n"), Some(vec!["len"]));
        assert_eq!(tip("a.py", "p = os.path.jo‸in(a, b)\n"), Some(vec!["os.path.join"]));
        assert_eq!(tip("a.py", "s = ', '.jo‸in(x)\n"), Some(vec!["str.join"]));
        assert_eq!(tip("a.py", "d.ite‸ms()\n"), Some(vec!["dict.items"]));
    }

    #[test]
    fn rust_macros_and_methods() {
        assert_eq!(tip("a.rs", "fn f() { printl‸n!(\"x\"); }\n"), Some(vec!["println!"]));
        assert_eq!(tip("a.rs", "fn f() { v.pu‸sh(1); }\n"), Some(vec!["Vec::push", "String::push"]), "the type of v is not known: both are offered");
        assert_eq!(tip("a.rs", "fn f() { let s = String::ne‸w(); }\n"), Some(vec!["String::new"]));
        assert_eq!(tip("a.rs", "fn f() { x.unw‸rap(); }\n"), Some(vec!["Option::unwrap", "Result::unwrap"]));
        // the word without its `!` is not the macro
        assert_eq!(tip("a.rs", "fn f() { let vec‸ = 1; }\n"), None);
    }

    #[test]
    fn java_go_and_c() {
        assert_eq!(tip("A.java", "class A { void f() { System.out.print‸ln(1); } }\n"), Some(vec!["System.out.println"]));
        assert_eq!(tip("A.java", "class A { int f(String s) { return s.len‸gth(); } }\n"), Some(vec!["String.length"]));
        assert_eq!(tip("a.go", "func f() { fmt.Print‸ln(1) }\n"), Some(vec!["fmt.Println"]));
        assert_eq!(tip("a.go", "func f() { n := le‸n(x) }\n"), Some(vec!["len"]));
        assert_eq!(tip("a.c", "int main() { prin‸tf(\"x\"); }\n"), Some(vec!["printf"]));
        assert_eq!(tip("a.cpp", "void f() { v.push_‸back(1); }\n"), Some(vec!["vector::push_back"]));
    }

    #[test]
    fn every_table_line_is_complete_and_names_are_not_listed_twice() {
        for (id, table) in tables() {
            let all: Vec<&Builtin> = table.values().flatten().collect();
            assert!(all.len() >= 50, "{id} has only {} entries", all.len());
            let mut seen = HashSet::new();
            for b in all {
                assert!(!b.signature.trim().is_empty() && !b.doc.trim().is_empty(), "{id}: {} is incomplete", b.display);
                assert!(b.signature.contains(b.name), "{id}: the signature of {} does not name it: {}", b.display, b.signature);
                assert!(!b.namespace || !b.owner.is_empty(), "{id}: {} is a namespace entry with no owner", b.display);
                assert!(seen.insert(b.display), "{id}: {} is listed twice", b.display);
            }
        }
        assert_eq!(tables().len(), 7);
    }
}

mod builtin_ui_tests {
    use super::*;

    impl follow_ui_tests::Rig {
        pub(super) fn hover_and_rest(&mut self, line: usize, byte: usize) {
            let pos = self.point_at(line, byte);
            for _ in 0..3 {
                self.frame(0.2, vec![egui::Event::PointerMoved(pos)], Modifiers::NONE);
            }
        }
    }

    #[test]
    fn resting_on_a_php_function_shows_its_description_and_signature() {
        let main = "<?php\nfunction f($v)\n{\n    return is_array($v);\n}\n";
        let mut r = follow_ui_tests::Rig::new("ui-builtin", &[("main.php", main)], "main.php");
        r.hover_and_rest(3, main.find("is_array").unwrap());
        assert_eq!(r.cv.track.card_names(), Some(vec!["is_array".to_string()]));
        assert!(r.cv.track.card_is_builtin());
    }

    #[test]
    fn what_the_project_declares_comes_before_the_language() {
        let main = "<?php\nfunction trim($v)\n{\n    return $v;\n}\n\nfunction g()\n{\n    return trim(' x');\n}\n";
        let mut r = follow_ui_tests::Rig::new("ui-shadow", &[("main.php", main)], "main.php");
        r.hover_and_rest(8, main.rfind("trim").unwrap());
        assert_eq!(r.cv.track.card_names(), Some(vec!["trim".to_string()]));
        assert!(!r.cv.track.card_is_builtin(), "the project's own trim");
    }

    #[test]
    fn f12_on_a_builtin_says_there_is_no_source() {
        let main = "<?php\nfunction f($v)\n{\n    return is_array($v);\n}\n";
        let mut r = follow_ui_tests::Rig::new("ui-builtin-f12", &[("main.php", main)], "main.php");
        let pos = r.point_at(3, main.find("is_array").unwrap());
        r.click(pos, Modifiers::NONE);
        r.frame(0.02, follow_ui_tests::keys(Key::F12, Modifiers::NONE), Modifiers::NONE);
        assert!(r.cv.notice.as_deref().is_some_and(|n| n.contains("is_array") && n.contains("built")), "{:?}", r.cv.notice);
    }

    #[test]
    fn cmd_click_on_a_builtin_stays_where_it_is() {
        let main = "<?php\nfunction f($v)\n{\n    return is_array($v);\n}\n";
        let mut r = follow_ui_tests::Rig::new("ui-builtin-click", &[("main.php", main)], "main.php");
        let pos = r.point_at(3, main.find("is_array").unwrap());
        r.click(pos, Modifiers::COMMAND);
        assert_eq!(r.front(), "main.php");
        assert!(r.cv.track.back.is_empty());
    }
}
