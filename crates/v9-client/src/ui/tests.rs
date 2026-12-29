//! Tests for the `ui` module (they use its private items through `super`).

use super::*;

#[test]
fn permission_card_expands_the_request_and_only_answers_on_an_action() {
    let ctx = egui::Context::default();
    theme::install(&ctx);
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        ctx.style_mut_of(theme, |style| style.animation_time = 0.0);
    }
    let title = "Run the checks?\nAdditional request details";
    let mut item = Item::Permission {
        req: "request".into(),
        title: title.into(),
        options: vec![crate::model::OptionRow {
            id: "once".into(),
            name: "Allow Once".into(),
            kind: "allow_once".into(),
        }],
        answer: None,
    };
    let render = |item: &Item, events| {
        let mut actions = Vec::new();
        let mut output = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
            items::item_ui(ui, "thread", item, &mut actions, &theme::pal(ui), 480.0, &Default::default());
        });
        output.textures_delta.clear();
        (output, actions)
    };
    let label_position = |output: &egui::FullOutput, label: &str| {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == label =>
                Some(text.pos + text.galley.size() * 0.5),
            _ => None,
        })
    };
    let click = |pos, pressed| vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        },
    ];

    let (collapsed, _) = render(&item, vec![]);
    assert!(label_position(&collapsed, title).is_none());
    let details = label_position(&collapsed, "Full request")
        .or_else(|| label_position(&collapsed, "完整请求")).unwrap();
    render(&item, click(details, true));
    let (expanded, actions) = render(&item, click(details, false));
    assert!(actions.is_empty());
    assert!(label_position(&expanded, title).is_some());

    let allow = label_position(&expanded, "Allow Once").unwrap();
    render(&item, click(allow, true));
    let (_, actions) = render(&item, click(allow, false));
    assert!(matches!(actions.as_slice(), [Action::Answer { thread, req, option: Some(id), .. }]
        if thread == "thread" && req == "request" && id == "once"));

    if let Item::Permission { answer, .. } = &mut item {
        *answer = Some("Allow Once".into());
    }
    let (answered, actions) = render(&item, vec![]);
    assert!(actions.is_empty());
    assert!(label_position(&answered, "Allow Once").is_none());
    assert!(label_position(&answered, &trf("Answered: {}", &[tr("Allow Once")])).is_some());
}

#[test]
fn reconnect_waits_longer_each_time() {
    let secs: Vec<u64> = (1..=8).map(|n| backoff(n).as_secs()).collect();
    assert_eq!(secs, vec![1, 2, 4, 8, 16, 30, 30, 30]);
}

#[test]
fn pipe_tables_become_one_block() {
    let md = "intro\n| a | b |\n|---|---|\n| 1 | `x` |\n| 2 | y |\nafter";
    assert_eq!(blocks(md), vec![
        Block::Para("intro".into()),
        Block::Table(vec![vec!["a".into(), "b".into()], vec!["1".into(), "`x`".into()], vec!["2".into(), "y".into()]], true),
        Block::Para("after".into()),
    ]);
}

fn reply(n: usize) -> String {
    format!(
        "## Step {n}\n\nI looked at `src/module_{n}.rs` and found the cause: the **state** is rebuilt on every call, so the cache never hits. \
         Here is what I changed and why it is safe, in a few sentences that wrap over several lines of the column.\n\n\
         - first change in `fn load_{n}`\n- second change: keep the map between calls\n- third: add a test\n\n\
         ```rust\nfn load_{n}(x: u32) -> u32 {{\n    let y = x + {n};\n    y * 2\n}}\n```\n\n**Result**: the test passes."
    )
}

#[test]
fn notification_opens_its_own_chat() {
    let (mut app, ctx, id) = chat_app(1, false);
    let other = app.state.new_thread("c", None);
    assert_eq!(app.state.selected.as_ref(), Some(&other));
    app.state.code_mode = true;
    app.code.file_front = true;
    app.pane_max = true;
    app.open_notice(&ctx, id.clone());
    assert_eq!(app.state.selected.as_ref(), Some(&id));
    assert!(!app.state.code_mode && !app.code.file_front && !app.pane_max);
}

#[test]
fn notification_for_missing_chat_preserves_selection() {
    let (mut app, ctx, id) = chat_app(1, false);
    app.state.code_mode = true;
    app.open_notice(&ctx, "deleted".into());
    assert_eq!(app.state.selected.as_ref(), Some(&id));
    assert!(app.state.code_mode);
}

/// An app with one thread of `turns` question/answer pairs, selected, and the window to draw it in.
fn chat_app(turns: usize, estimate: bool) -> (App, egui::Context, String) {
    let ctx = egui::Context::default();
    let path = std::env::temp_dir().join(format!("v9-chat-{}-{}.json", std::process::id(), crate::model::new_id()));
    // the language is a setting of the whole process: say English in the saved state, so that
    // opening the app does not switch to the system's language under the tests running beside
    let saved = State { language: "en".into(), ..Default::default() };
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let mut app = App::new(ctx.clone(), path.clone());
    let _ = std::fs::remove_file(&path);
    app.estimate_cold = estimate;
    app.state.connections.push(crate::model::Connection { id: "c".into(), name: "c".into(), address: "h:1".into(), token: "t".into(), agent: String::new(), preset: None });
    let id = app.state.new_thread("c", None);
    let t = app.state.thread_mut(&id).unwrap();
    for n in 0..turns {
        t.items.push(Item::User(format!("question {n}: can you look at module_{n} and fix the cache?")));
        t.items.push(Item::Agent(reply(n)));
        t.items.push(Item::Elapsed(5));
    }
    (app, ctx, id)
}

#[test]
fn selected_icon_buttons_use_white_in_dark_mode_and_accent_in_light_mode() {
    let ctx = egui::Context::default();
    theme::install(&ctx);
    for (pref, dark) in [("dark", true), ("light", false)] {
        apply_theme(&ctx, pref);
        let p = theme::palette(dark);
        let active_color = if dark { egui::Color32::WHITE } else { p.accent };
        let mut buttons = Vec::new();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            buttons.clear();
            let palette = theme::pal(ui);
            for (selected, color) in [(true, active_color), (false, p.weak)] {
                let response = icons::button(ui, Icon::Sidebar, "", selected, &palette);
                buttons.push((response.rect, color));
            }
        });
        output.textures_delta.clear();
        for (button, color) in buttons {
            assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Rect(rect) if rect.rect.center() == button.center() && rect.stroke.color == color
            )), "{pref} icon should be {color:?}");
        }
    }
}

#[test]
fn quota_card_and_tip_follow_the_reported_windows() {
    let ctx = egui::Context::default();
    ctx.global_style_mut(|style| {
        style.interaction.tooltip_delay = 0.0;
        style.interaction.show_tooltips_only_when_still = false;
    });
    let p = theme::palette(false);
    let now = now_secs();
    let windows = [
        crate::model::QuotaWindow { window: "seven_day".into(), used: 0.06, resets_at: now + 554_400 },
        crate::model::QuotaWindow { window: "five_hour".into(), used: 0.39, resets_at: now + 8_760 },
    ];

    let text = |output: &egui::FullOutput| -> Vec<String> {
        output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        }).collect()
    };
    for (windows, expected) in [
        (&windows[..1], &[(tr("Weekly limit"), "94", 0.94)][..]),
        (&windows[..], &[(tr("5-hour limit"), "61", 0.61), (tr("Weekly limit"), "94", 0.94)][..]),
    ] {
        let mut icon = egui::Rect::NOTHING;
        let mut time = ctx.input(|input| input.time);
        let mut frame = |pos: Option<egui::Pos2>, icon: &mut egui::Rect| {
            time += 0.1;
            let input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0))),
                events: pos.map(egui::Event::PointerMoved).into_iter().collect(),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                quota_card(ui, &p, windows);
                ui.add_space(6.0);
                let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(28.0), egui::Sense::click());
                *icon = rect;
                quota_tip(&response, windows);
            });
            output.textures_delta.clear();
            output
        };

        let card = frame(None, &mut icon);
        assert!(icon.top() < 180.0, "quota rows should fit in a compact card: {icon:?}");
        let card_text = text(&card);
        let tracks = card.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect) if rect.fill == p.text && rect.rect.height() == 6.0 =>
                Some(shape.clip_rect.width() / rect.rect.width()),
            _ => None,
        }).collect::<Vec<_>>();
        assert_eq!(tracks.len(), expected.len());
        for ((title, percent, fraction), track) in expected.iter().zip(tracks) {
            assert!(card_text.contains(&title.to_string()), "{card_text:?}");
            assert!(card_text.contains(&trf("{}% remaining", &[*percent])), "{card_text:?}");
            assert!((track - fraction).abs() < 0.01, "wrong remaining bar width: {track}");
        }

        for _ in 0..3 {
            frame(Some(icon.center()), &mut icon);
        }
        let hovered = frame(Some(icon.center()), &mut icon);
        let label = hovered.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(label) if label.galley.text().contains(" · ") => Some(label),
            _ => None,
        }).expect("quota tip should be visible");
        let expected_tip = expected.iter().map(|(title, percent, _)| {
            format!("{title} · {}", trf("{}% remaining", &[*percent]))
        }).collect::<Vec<_>>();
        assert_eq!(label.galley.text().lines().collect::<Vec<_>>(), expected_tip);
        assert_eq!(label.galley.job.halign, egui::Align::LEFT);
        assert!(label.galley.rows.iter().all(|row| row.pos.x.abs() < 0.5));
        assert!(label.galley.job.sections.iter().all(|section| section.format.font_id.size == 12.0));
        let text_width = label.galley.size().x;
        fn tip_frame(shape: &egui::Shape) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Rect(frame) if frame.fill == egui::Color32::BLACK => Some(frame.rect),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(tip_frame),
                _ => None,
            }
        }
        let frame = hovered.shapes.iter().find_map(|shape| tip_frame(&shape.shape))
            .expect("quota tip should use the shared frame");
        assert!((frame.width() - text_width - 18.0).abs() <= 1.0, "quota tip should fit its text: {frame:?}");
    }
}

#[test]
fn usage_page_spaces_agent_groups_and_aligns_quota_rows() {
    let (mut app, ctx, thread) = chat_app(0, false);
    app.open_settings_page("Usage");
    app.state.connections[0].name = "ChatGPT".into();
    let link = app.state.connections[0].link();
    let mut current = usage_resets::AgentUsage::default();
    current.use_link(&link);
    current.arrived(thread, Instant::now(), v9_core::quota::UsageSnapshot {
        windows: vec![
            crate::model::QuotaWindow { window: "five_hour".into(), used: 0.5, resets_at: 1 },
            crate::model::QuotaWindow { window: "seven_day".into(), used: 0.08, resets_at: 0 },
        ],
        resets: Some(0),
        ..Default::default()
    });
    app.agent_usage.insert("c".into(), current);
    app.state.connections.push(crate::model::Connection {
        id: "other".into(),
        name: "Claude".into(),
        ..Default::default()
    });
    app.state.limits.push(("other".into(), vec![
        crate::model::QuotaWindow { window: "seven_day".into(), used: 0.39, resets_at: 0 },
    ]));

    for width in [880.0, 340.0] {
        let mut palette = theme::palette(false);
        let mut output = ctx.run_ui(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 700.0))),
            ..Default::default()
        }, |ui| {
            palette = theme::pal(ui);
            app.settings_content(ui);
        });
        output.textures_delta.clear();
        let label = |name: &str| output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == name =>
                Some(text.galley.rect.translate(text.pos.to_vec2())),
            _ => None,
        }).unwrap_or_else(|| panic!("missing usage label: {name}"));
        let cards = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect) if rect.fill == palette.card && rect.stroke.color == palette.bubble =>
                Some(rect.rect),
            _ => None,
        }).collect::<Vec<_>>();
        let [first, second] = cards.as_slice() else { panic!("expected two quota cards: {cards:?}") };
        let status = label(tr("No free reset is available."));
        let other_header = label("Claude").union(label(tr("Last reported quota")));
        assert!(first.top() - label("ChatGPT").bottom() >= 8.0);
        assert!(status.top() - first.bottom() >= 8.0);
        assert!(other_header.top() - status.bottom() >= 20.0);
        assert!(second.top() - other_header.bottom() >= 8.0);

        let title = label(tr("5-hour limit"));
        let remaining = label(&trf("{}% remaining", &["50"]));
        assert!((title.center().y - remaining.center().y).abs() <= 1.0);
        assert!(remaining.left() - title.right() >= 10.0 && remaining.right() < first.right());
        let track = output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect) if rect.fill == palette.gauge_track => Some(rect.rect),
            _ => None,
        }).expect("quota progress bar");
        let reset = label(tr("Resets soon"));
        assert!(track.top() - title.bottom() >= 6.0 && reset.top() - track.bottom() >= 6.0);
        assert!(label(tr("Weekly limit")).top() - reset.bottom() >= 14.0);
    }
}

#[test]
fn usage_page_lists_each_free_reset_with_its_expiry() {
    let (mut app, ctx, thread) = chat_app(0, false);
    app.open_settings_page("Usage");
    app.state.connections[0].name = "Claude".into();
    let link = app.state.connections[0].link();
    let at = now_secs() + 2 * 3600 + 1800;
    let mut current = usage_resets::AgentUsage::default();
    current.use_link(&link);
    current.arrived(thread, Instant::now(), v9_core::quota::UsageSnapshot {
        windows: vec![crate::model::QuotaWindow { window: "five_hour".into(), used: 0.13, resets_at: 0 }],
        resets: Some(2),
        grants: vec![
            v9_core::quota::ResetGrant {
                title: Some("One full limit reset (December 2026)".into()),
                left: 1,
                expires_at: Some(at),
                covers: vec!["five_hour".into(), "seven_day".into()],
                usable: true,
                needs_limit: false,
            },
            v9_core::quota::ResetGrant {
                title: Some("Weekend bonus".into()),
                left: 1,
                expires_at: None,
                covers: Vec::new(),
                usable: false,
                needs_limit: true,
            },
        ],
        ..Default::default()
    });
    app.agent_usage.insert("c".into(), current);

    for width in [880.0, 340.0] {
        let mut output = ctx.run_ui(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 900.0))),
            ..Default::default()
        }, |ui| app.settings_content(ui));
        output.textures_delta.clear();
        let rect_of = |name: &str| output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == name =>
                Some(text.galley.rect.translate(text.pos.to_vec2())),
            _ => None,
        }).unwrap_or_else(|| panic!("missing at {width}: {name}"));
        let title = rect_of("One full limit reset (December 2026)");
        let expiry = rect_of(&usage_resets::expiry_text(at, now_secs()));
        let covers = rect_of(&trf("Restores: {}", &[&format!("{}, {}", tr("5-hour limit"), tr("Weekly limit"))]));
        assert!(expiry.top() - title.bottom() >= 2.0 && covers.top() - expiry.bottom() >= 2.0);
        // a reset with no date shows none, and says why it cannot be used yet
        let second = rect_of("Weekend bonus");
        let why = rect_of(tr("Usable once you reach a limit"));
        assert!(second.top() > covers.bottom() && why.top() > second.bottom());
        assert!(title.left() >= 0.0 && title.right() <= width);
    }
}

#[test]
fn source_control_icon_counts_changes_for_the_selected_project_with_the_sidebar_hidden() {
    let (mut app, ctx, thread) = chat_app(1, false);
    app.sidebar_open = false;
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    for (id, dir) in [("first", first.path()), ("second", second.path())] {
        assert!(std::process::Command::new("git")
            .current_dir(dir).args(["init", "--quiet"]).status().unwrap().success());
        std::fs::write(dir.join("one.txt"), "one").unwrap();
        app.state.projects.push(Project {
            id: id.into(),
            path: dir.to_string_lossy().into_owned(),
            ..Default::default()
        });
    }
    let nested = first.path().join("nested");
    std::fs::create_dir(&nested).unwrap();
    app.state.projects[0].extra.push(nested.to_string_lossy().into_owned());
    std::fs::write(second.path().join("two.txt"), "two").unwrap();
    app.state.thread_mut(&thread).unwrap().project = Some("first".into());

    let badge = |app: &mut App| {
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| app.activity_bar(ui));
        output.textures_delta.clear();
        let area = egui::Rect::from_min_max(egui::pos2(0.0, 96.0), egui::pos2(ACTIVITY_WIDTH, 128.0));
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if area.contains(text.pos) => Some(text.galley.text().to_owned()),
            _ => None,
        })
    };
    let wait_for_badge = |app: &mut App, expected: Option<&str>| {
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            let actual = badge(app);
            if actual.as_deref() == expected {
                return;
            }
            assert!(Instant::now() < deadline, "expected {expected:?}, got {actual:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };

    wait_for_badge(&mut app, Some("1"));
    app.scm_project = Some("second".into());
    assert_ne!(badge(&mut app).as_deref(), Some("1"));
    wait_for_badge(&mut app, Some("2"));
    std::fs::remove_file(second.path().join("one.txt")).unwrap();
    std::fs::remove_file(second.path().join("two.txt")).unwrap();
    wait_for_badge(&mut app, None);
}

#[test]
fn source_control_scrollbar_clears_the_selectors_and_refresh_has_its_own_hit_area() {
    let (mut app, ctx, _) = chat_app(1, false);
    theme::install(&ctx);
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    assert!(std::process::Command::new("git").current_dir(dir.path())
        .args(["init", "--quiet", "-b", "main"]).status().unwrap().success());
    for i in 0..30 {
        std::fs::write(dir.path().join(format!("change-{i}.txt")), "change\n").unwrap();
    }
    for (name, path) in [("Git project", dir.path()), ("Other project", other.path())] {
        app.state.projects.push(Project { id: name.into(), name: name.into(), path: path.to_string_lossy().into_owned(), ..Default::default() });
    }

    let mut time = 0.0;
    let mut frame = |app: &mut App, events| {
        time += 0.1;
        let input = egui::RawInput {
            time: Some(time),
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(330.0, 360.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| app.source_body(ui));
        });
        out.textures_delta.clear();
        out
    };
    let rect_for = |out: &egui::FullOutput, label: &str| {
        let position = out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos),
            _ => None,
        }).expect("selector label");
        out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Rect(r) if r.rect.contains(position) && r.rect.height() == 32.0 && r.stroke.width == 1.0 => Some(r.rect),
            _ => None,
        }).expect("selector frame")
    };

    let first = frame(&mut app, vec![]);
    let project = rect_for(&first, "Git project");
    let branch = rect_for(&first, "main*");
    assert_eq!(project.x_range(), branch.x_range());
    let pos = egui::pos2(branch.right() + 6.0, branch.center().y + 20.0);
    let scrolled = frame(&mut app, vec![egui::Event::PointerMoved(pos)]);
    let narrow_rects: Vec<_> = scrolled.shapes.iter().filter_map(|s| match &s.shape {
        egui::Shape::Rect(r) if r.rect.width() <= 7.0 && r.rect.height() > 20.0 => Some(r.rect),
        _ => None,
    }).collect();
    assert!(narrow_rects.iter().any(|rect| rect.left() >= branch.right() + 3.0),
        "scrollbar should clear the frame {branch:?}: {narrow_rects:?}");

    std::fs::write(dir.path().join("another-change.txt"), "change\n").unwrap();
    assert_eq!(app.scm.change_count(), 30);
    let mut click = |app: &mut App, pos| {
        for pressed in [true, false] {
            frame(app, vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE },
            ]);
        }
        frame(app, vec![])
    };
    let has_other_project = |out: &egui::FullOutput| out.shapes.iter().any(|s| matches!(&s.shape,
        egui::Shape::Text(t) if t.galley.text() == "Other project"
    ));
    let refreshed = click(&mut app, project.right_center() - egui::vec2(42.0, 0.0));
    assert_eq!(app.scm.change_count(), 31);
    assert!(!has_other_project(&refreshed));

    let menu = click(&mut app, project.right_center() - egui::vec2(16.0, 0.0));
    assert!(has_other_project(&menu));
}

#[test]
fn changes_open_in_the_workspace_on_the_right() {
    let (mut app, ctx, thread) = chat_app(1, false);
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    for (dir, file, patch) in [
        (first.path(), "first.txt", "first patch"),
        (second.path(), "second.txt", "second patch"),
    ] {
        assert!(std::process::Command::new("git").current_dir(dir)
            .args(["init", "--quiet", "-b", "main"]).status().unwrap().success());
        std::fs::write(dir.join(file), format!("{patch}\n")).unwrap();
    }
    app.state.projects.push(Project {
        id: "review".into(),
        name: "Review".into(),
        path: first.path().to_string_lossy().into_owned(),
        extra: vec![second.path().to_string_lossy().into_owned()],
        ..Default::default()
    });
    let t = app.state.thread_mut(&thread).unwrap();
    t.project = Some("review".into());
    t.items = vec![Item::User("Update the files".into()), Item::Agent("Files updated.".into())];
    t.items.push(Item::Changes {
        checkpoint: "turn-start".into(),
        files: ["chat.txt", "notes.txt"].into_iter().map(|path| crate::model::FileRow {
            path: path.into(), status: "M".into(), additions: 1, deletions: 0,
        }).collect(),
    });

    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1100.0, 850.0));
    let mut frame = eframe::Frame::_new_kittest();
    let mut render = |app: &mut App, events| {
        let input = egui::RawInput { screen_rect: Some(screen), focused: true, events, ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| eframe::App::ui(app, ui, &mut frame));
        output.textures_delta.clear();
        output
    };
    render(&mut app, vec![]);
    let mut click = |app: &mut App, pos| {
        render(app, vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            render(app, vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE },
            ]);
        }
        render(app, vec![])
    };
    let label = |output: &egui::FullOutput, name: &str| {
        output.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == name && s.clip_rect.contains(t.pos) => {
                Some(t.pos + t.galley.size() / 2.0)
            }
            _ => None,
        })
    };

    let source = click(&mut app, egui::pos2(ACTIVITY_WIDTH / 2.0, BAR_HEIGHT + 23.0 + 2.0 * (30.0 + 14.0)));
    let edge = ACTIVITY_WIDTH + app.side_w;
    let first_pos = label(&source, "first.txt").unwrap();
    let second_pos = label(&source, "second.txt").unwrap();
    assert!(first_pos.x < edge && second_pos.x < edge);

    let first_diff = click(&mut app, first_pos);
    assert!(label(&first_diff, "first patch").unwrap().x > edge);
    assert_eq!(label(&first_diff, "second.txt"), Some(second_pos));

    let second_diff = click(&mut app, second_pos);
    assert!(label(&second_diff, "first patch").is_none());
    assert!(label(&second_diff, "second patch").unwrap().x > edge);

    let chat = click(&mut app, egui::pos2(screen.right() - 29.0, BAR_HEIGHT + 23.0));
    assert!(!app.scm.has_selection());
    let changes_pos = label(&chat, tr("View changes")).unwrap();
    let changes = click(&mut app, changes_pos);
    assert!(app.pane_open && app.pane_max && app.active == Pane::Changes);
    assert_eq!(app.compare, Compare::Checkpoint("turn-start".into()));
    assert!(label(&changes, tr("View changes")).is_none());
}

#[test]
fn window_icons_switch_the_left_sidebar_and_keep_the_status_bar_at_the_bottom() {
    let (mut app, ctx, old_thread) = chat_app(1, false);
    app.settings_open = false;
    let project_dir = tempfile::tempdir().unwrap();
    let other_dir = tempfile::tempdir().unwrap();
    app.state.projects.push(Project {
        id: "other-project".into(),
        name: "Other project".into(),
        path: other_dir.path().to_string_lossy().into_owned(),
        ..Default::default()
    });
    app.state.projects.push(Project {
        id: "status-project".into(),
        name: "Status project".into(),
        path: project_dir.path().to_string_lossy().into_owned(),
        ..Default::default()
    });
    app.state.thread_mut(&old_thread).unwrap().project = Some("status-project".into());
    app.state.new_thread("c", None);
    app.state.selected = Some(old_thread.clone());
    let now = now_secs();
    app.server_stats.insert("h".into(), trend::ServerStats {
        asked: Instant::now(),
        pending: false,
        result: Some(Ok(vec![
            [now - 1900, 1024, 600, 1, 1],
            [now - 1350, 1024, 100, 1, 1],
            [now - 450, 1024, 200, 1, 1],
        ])),
    });
    let mut frame = eframe::Frame::_new_kittest();
    let mut render = |app: &mut App, events| {
        let input = egui::RawInput {
            events,
            focused: true,
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 800.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| eframe::App::ui(app, ui, &mut frame));
        output.textures_delta.clear();
        output
    };
    render(&mut app, vec![]);
    let mut click = |app: &mut App, pos| {
        for pressed in [true, false] {
            render(app, vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE },
            ]);
        }
        render(app, vec![])
    };
    let has_label = |output: &egui::FullOutput, label: &str, area: egui::Rect| {
        output.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(text) if text.galley.text() == label && area.contains(text.pos)))
    };
    let sidebar = egui::Rect::from_min_max(egui::pos2(ACTIVITY_WIDTH, BAR_HEIGHT), egui::pos2(360.0, 760.0));
    let status = egui::Rect::from_min_max(egui::pos2(0.0, 770.0), egui::pos2(1000.0, 800.0));

    let rail_at = |y| egui::pos2(ACTIVITY_WIDTH / 2.0, BAR_HEIGHT + y);
    let (chat_icon, code_icon, source_icon) = (rail_at(23.0), rail_at(23.0 + 44.0), rail_at(23.0 + 88.0));
    let code = click(&mut app, code_icon);
    assert!(app.state.code_mode && app.sidebar_open);
    assert!(has_label(&code, tr("Explorer"), sidebar));
    assert!(has_label(&code, tr("Code"), status));
    assert!(app.chat_rect.unwrap().bottom() <= status.top());

    let file = tempfile::Builder::new().suffix(".rs").tempfile().unwrap();
    std::fs::write(file.path(), "fn main() {}\n").unwrap();
    app.code.open(file.path());
    let editor = click(&mut app, code_icon);
    assert!(app.state.code_mode && !app.sidebar_open);
    assert!(has_label(&editor, "Rust   UTF-8   LF", status));
    assert!(has_label(&editor, &trf("Ln {}, Col {}", &["1", "1"]), status));

    let chat = click(&mut app, chat_icon);
    assert!(!app.state.code_mode && app.sidebar_open);
    let sidebar_top = egui::Rect::from_min_max(sidebar.min, egui::pos2(sidebar.right(), BAR_HEIGHT + 38.0));
    assert!(!has_label(&chat, tr("Chat"), sidebar));
    assert!(has_label(&chat, tr("Search threads"), sidebar_top));
    assert!(has_label(&chat, tr("Chats"), sidebar));
    let activity_bar = egui::Rect::from_min_max(egui::pos2(0.0, BAR_HEIGHT), egui::pos2(ACTIVITY_WIDTH, status.top()));
    for output in [&code, &chat] {
        assert!(!has_label(output, "Status project", status));
        assert!(!output.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::LineSegment { points, .. } if points[0].x == points[1].x
                && (points[1].y - points[0].y).abs() >= 24.0
                && status.expand(1.0).contains(points[0]) && status.expand(1.0).contains(points[1])
        )), "the status bar should have no vertical separators");
        assert!(!output.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Rect(rect) if activity_bar.contains_rect(rect.rect)
                && rect.rect.left() < 4.0 && rect.rect.size() == egui::vec2(2.0, 18.0)
        )), "active mode should have no marker at the edge of the activity bar");
    }
    assert!(has_label(&chat, tr("Chat"), status));

    app.state.bot.profiles.push(crate::model::Bot {
        name: "Long bot name ".repeat(50),
        ..Default::default()
    });
    let bots = click(&mut app, rail_at(23.0 + 132.0));
    assert!(has_label(&bots, tr("Bot"), sidebar));
    // editing is in the right-click menu of a bot, no longer a button on its row
    assert!(!has_label(&bots, tr("Edit"), sidebar));
    for label in [tr("Search threads"), tr("Chats"), "Other project"] {
        assert!(!has_label(&bots, label, sidebar));
    }
    let width = app.side_w;
    click(&mut app, rail_at(350.0));
    assert_eq!(app.side_w, width);
    let chat = click(&mut app, chat_icon);
    assert!(has_label(&chat, tr("Search threads"), sidebar_top));

    let source = click(&mut app, source_icon);
    assert!(app.source_sidebar && app.sidebar_open && !app.state.code_mode);
    assert_eq!(app.state.selected.as_deref(), Some(old_thread.as_str()));
    assert!(has_label(&source, tr("Source control"), sidebar));
    assert!(!has_label(&source, tr("Search threads"), sidebar));
    let label_pos = |output: &egui::FullOutput, label: &str| {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == label && sidebar.contains(text.pos) => {
                Some(text.pos + text.galley.size() / 2.0)
            }
            _ => None,
        }).unwrap_or_else(|| panic!("expected {label} in the sidebar"))
    };
    let projects = click(&mut app, label_pos(&source, "Status project"));
    let switched = click(&mut app, label_pos(&projects, "Other project"));
    assert_eq!(app.scm_project.as_deref(), Some("other-project"));
    assert!(has_label(&switched, "Other project", sidebar));

    click(&mut app, source_icon);
    assert!(!app.sidebar_open);
    click(&mut app, source_icon);
    assert!(app.source_sidebar && app.sidebar_open);
    let code = click(&mut app, code_icon);
    assert!(!app.source_sidebar && has_label(&code, tr("Explorer"), sidebar));
    click(&mut app, code_icon);
    assert!(app.state.code_mode && !app.sidebar_open);

    app.state.threads.retain(|t| t.start || t.project.is_some());
    app.draft.new_project = Some("status-project".into());
    let chat = click(&mut app, chat_icon);
    assert_eq!(app.state.selected.as_deref(), Some(old_thread.as_str()));
    let chats_y = label_pos(&chat, tr("Chats")).y;
    let add = egui::pos2(ACTIVITY_WIDTH + app.side_w - 24.0, chats_y);
    let new = click(&mut app, add);
    let selected = app.state.thread(app.state.selected.as_deref().unwrap()).unwrap();
    assert_ne!(selected.id, old_thread);
    assert!(selected.project.is_none() && selected.items.is_empty());
    assert!(has_label(&new, "New thread", sidebar));
    assert!(has_label(&new, tr("Chat"), status));
}

struct Window {
    time: f64,
}

impl Window {
    fn frame(&mut self, app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        self.time += 0.05;
        let input = egui::RawInput { events, time: Some(self.time), focused: true, screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 800.0))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            let mut actions = Vec::new();
            app.main_panel(ui, &mut actions);
        });
        out.textures_delta.clear();
        out
    }

    /// Frames until nothing is left to measure (at most `limit`); how many it took.
    fn settle(&mut self, app: &mut App, ctx: &egui::Context, limit: usize) -> usize {
        for n in 1..=limit {
            self.frame(app, ctx, vec![]);
            if app.chat_stats.estimated == 0 && n > 2 {
                return n;
            }
        }
        limit
    }
}

fn at_end(app: &App) -> bool {
    let v = app.chat_view.as_ref().unwrap();
    v.offset + v.view >= v.content - 8.0
}

#[test]
fn opening_a_long_thread_lays_out_only_what_is_near_its_end() {
    let (mut app, ctx, _) = chat_app(600, true);
    let mut w = Window { time: 0.0 };
    w.frame(&mut app, &ctx, vec![]);
    let first = app.chat_stats;
    assert!(first.laid_out < 60, "{first:?} of 1800 items laid out in the first frame");
    assert!(first.estimated > 1000 && first.measured <= MEASURE_PER_FRAME, "{first:?}");
    // a few frames later the rest is measured, a few at a time
    let frames = w.settle(&mut app, &ctx, 400);
    assert!(frames < 400, "still estimating after {frames} frames: {:?}", app.chat_stats);
    assert!(at_end(&app), "the view stays at the end of the conversation");
}

#[test]
fn measured_heights_add_up_to_what_laying_everything_out_gives() {
    let (mut lazy, ctx_a, _) = chat_app(150, true);
    let (mut full, ctx_b, _) = chat_app(150, false);
    let (mut a, mut b) = (Window { time: 0.0 }, Window { time: 0.0 });
    a.settle(&mut lazy, &ctx_a, 200);
    for _ in 0..4 {
        b.frame(&mut full, &ctx_b, vec![]);
    }
    let (x, y) = (lazy.chat_view.as_ref().unwrap().content, full.chat_view.as_ref().unwrap().content);
    println!("content height: measured ahead {x:.0}, laid out in full {y:.0}");
    assert!((x - y).abs() / y < 0.005, "{x} against {y}");
    assert!(at_end(&lazy) && at_end(&full));
}

#[test]
fn scrolling_up_through_a_measured_thread_shows_real_messages() {
    let (mut app, ctx, _) = chat_app(200, true);
    let mut w = Window { time: 0.0 };
    w.settle(&mut app, &ctx, 300);
    let end = app.chat_view.as_ref().unwrap().content;
    let at = egui::pos2(500.0, 400.0);
    w.frame(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
    w.frame(&mut app, &ctx, vec![egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, 5000.0), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: Default::default() }]);
    w.frame(&mut app, &ctx, vec![]);
    let v = app.chat_view.as_ref().unwrap();
    assert!(!at_end(&app), "scrolled away from the end");
    assert!(v.offset < end - 4000.0 - v.view, "offset {} of {end}", v.offset);
    assert_eq!(app.chat_stats.estimated, 0, "nothing is guessed any more");
    assert!((v.content - end).abs() < 1.0, "scrolling does not change the content height");
    assert!(app.chat_stats.laid_out < 80, "{:?}: only what is near the view is laid out", app.chat_stats);
}

#[test]
fn a_streaming_reply_keeps_the_view_at_the_end_and_the_cache_bounded() {
    let (mut app, ctx, id) = chat_app(100, true);
    let mut w = Window { time: 0.0 };
    w.settle(&mut app, &ctx, 200);
    let size = app.heights.len();
    for n in 0..300 {
        if let Some(Item::Agent(s)) = app.state.thread_mut(&id).unwrap().items.iter_mut().rev().find(|i| matches!(i, Item::Agent(_))) {
            s.push_str(&format!("word{n} "));
        }
        w.frame(&mut app, &ctx, vec![]);
    }
    assert!(at_end(&app));
    assert_eq!(app.heights.len(), size, "one entry per message, however long it streams");
}

/// `cargo test -p v9-client --release ui::tests::opening_cost -- --ignored --nocapture`
#[test]
#[ignore]
fn opening_cost() {
    for (label, estimate) in [("laid out in full", false), ("guessed far from the end", true)] {
        let (mut app, ctx, _) = chat_app(600, estimate);
        let mut w = Window { time: 0.0 };
        let mut times = Vec::new();
        for _ in 0..8 {
            let t = std::time::Instant::now();
            w.frame(&mut app, &ctx, vec![]);
            times.push(t.elapsed());
        }
        println!("1800 items, {label}: first frames {:.2?}", &times[..5]);
    }
}

/// `cargo test -p v9-client --release ui::tests::conversation_layout_cost -- --ignored --nocapture`
#[test]
#[ignore]
fn conversation_layout_cost() {
    let ctx = egui::Context::default();
    let p = crate::theme::palette(true);
    let items: Vec<Item> = (0..500).flat_map(|n| [Item::User(format!("question {n}: can you look at module_{n} and fix the cache?")), Item::Agent(reply(n))]).collect();
    let undone = std::collections::HashSet::new();
    let mut t = 0.0;
    let mut frame = |range: std::ops::Range<usize>| {
        t += 0.05;
        let input = egui::RawInput { time: Some(t), screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 800.0))), ..Default::default() };
        let start = std::time::Instant::now();
        let mut actions = Vec::new();
        let _ = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for n in range.clone() {
                        ui.push_id(n, |ui| item_ui(ui, "t", &items[n], &mut actions, &p, 760.0, &undone));
                    }
                });
            });
        });
        start.elapsed()
    };
    let cold = frame(0..items.len());
    let warm = frame(0..items.len());
    let visible = frame(990..1000);
    println!("{} items: all laid out, first time {cold:.2?}; again {warm:.2?}; the 10 on screen {visible:.2?}", items.len());
}

#[test]
fn only_the_thread_on_screen_and_first_turns_are_asked_for_help() {
    assert!(assist_now(true, false), "the thread on screen");
    assert!(assist_now(true, true));
    assert!(assist_now(false, true), "a first turn needs its title");
    assert!(!assist_now(false, false), "a suggestion nobody sees is not worth a request");
}

#[test]
fn local_files_in_replies_become_artifacts() {
    let dir = std::env::temp_dir().join(format!("v9-art-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let pdf = dir.join("a b.pdf");
    std::fs::write(&pdf, b"x").unwrap();
    let png = dir.join("pic.png");
    std::fs::write(&png, b"x").unwrap();
    let text = format!("Done.\n\n[doc](file://{}/a%20b.pdf)\n\n![pic]({})\n\n[web](https://x.com/a.pdf) [gone](/no/such.pdf)\n\nReport: `{}/c.pdf` (about)", dir.display(), png.display(), dir.display());
    std::fs::write(dir.join("c.pdf"), b"x").unwrap();
    assert_eq!(artifacts(&text, None), vec![Artifact { path: pdf, image: false, remote: false }, Artifact { path: png, image: true, remote: false }, Artifact { path: "/no/such.pdf".into(), image: false, remote: true }, Artifact { path: dir.join("c.pdf"), image: false, remote: false }]);
    // the picture mark is not drawn as text
    assert_eq!(inline("![a](/x)").iter().map(|(_, t)| t.as_str()).collect::<String>(), "a");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn relative_and_sandbox_names_are_found_in_the_project() {
    let dir = std::env::temp_dir().join(format!("v9-rel-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("chat-bubble.png"), b"x").unwrap();
    let text = "Saved `chat-bubble.png`.\n\n[download](sandbox:/mnt/data/chat-bubble.png) [other](icon.png) [page](#top)";
    let found = artifacts(text, Some(&dir));
    assert_eq!(found, vec![Artifact { path: dir.join("chat-bubble.png"), image: true, remote: false }]);
    // a sandbox link to a file that is not in the project is a file of the agent's computer
    let far = artifacts("[get](sandbox:/home/v9/.codex/generated_images/a/b.png)", Some(&dir));
    assert_eq!(far, vec![Artifact { path: "/home/v9/.codex/generated_images/a/b.png".into(), image: true, remote: true }]);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn thinking_is_visible_only_until_execution_or_completion() {
    let (mut app, ctx, id) = chat_app(0, true);
    let t = app.state.thread_mut(&id).unwrap();
    t.busy = true;
    t.items.extend([Item::User("check".into()), Item::Thought("private detail".into())]);
    let mut window = Window { time: 0.0 };
    let mut rendered = |app: &mut App| {
        window.settle(app, &ctx, 5);
        window.frame(app, &ctx, vec![]).shapes.into_iter().filter_map(|s| match s.shape {
            egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        }).collect::<Vec<_>>().join("\n")
    };
    let first = rendered(&mut app);
    assert!(first.contains(tr("Thinking")) && !first.contains("private detail"), "{first}");
    let tool = |title: &str| Item::Tool(crate::model::ToolItem {
        context: Default::default(), id: title.into(), title: title.into(), status: "completed".into(), kind: "execute".into(), text: String::new(),
    });
    app.state.thread_mut(&id).unwrap().items.extend([
        tool("git grep main"), Item::Thought("more".into()), tool("cargo test --offline"),
    ]);
    let work = rendered(&mut app);
    assert!(!work.contains(tr("Thinking")));
    assert!(work.contains(tr("Search code")) && work.contains(tr("Run tests")), "{work}");
    let t = app.state.thread_mut(&id).unwrap();
    t.items.push(Item::Thought("done".into()));
    t.busy = false;
    assert!(!rendered(&mut app).contains(tr("Thinking")));
}

#[test]
fn clicking_a_live_choice_bypasses_the_prompt_queue() {
    let (mut app, ctx, id) = chat_app(1, true);
    app.settings_open = false;
    app.state.thread_mut(&id).unwrap().busy = true;
    let (reply, mut answer) = tokio::sync::oneshot::channel();
    app.live_questions.entry(id.clone()).or_default().push_back(LiveQuestion { selected: None, draft: String::new(),
        notified: false, title: "Which?".into(), options: vec!["First option".into(), "Second option".into()], reply,
    });
    let mut window = Window { time: 0.0 };
    window.settle(&mut app, &ctx, 5);
    click_question_text(&mut window, &mut app, &ctx, "First option");
    assert_eq!(app.live_questions[&id][0].selected, Some(0));
    click_question_text(&mut window, &mut app, &ctx, "Second option");
    assert_eq!(app.live_questions[&id][0].selected, Some(1));
    assert_eq!(answer.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty));
    click_question_text(&mut window, &mut app, &ctx, tr("Submit answer"));
    assert_eq!(answer.try_recv().unwrap(), "Second option");
    assert!(app.state.thread(&id).unwrap().busy);
    assert!(app.queue.is_empty());
}

#[test]
fn an_opened_session_is_put_back_to_the_picked_mode_model_and_effort() {
    use v9_core::acp::parse_choices;
    let (mut app, _ctx, id) = chat_app(1, false);
    app.state.remember_choice(&id, ChoiceKind::Model, "big");
    app.state.remember_choice(&id, ChoiceKind::Effort, "high");
    app.state.remember_choice(&id, ChoiceKind::Mode, "auto");
    let offered = |model: &str, effort: &str, mode: &str| parse_choices(&serde_json::json!({"configOptions": [
        {"id": "mode", "category": "mode", "currentValue": mode, "options": [{"value": "ask", "name": "Ask"}, {"value": "auto", "name": "Auto"}]},
        {"id": "model", "category": "model", "currentValue": model, "options": [{"value": "small", "name": "Small"}, {"value": "big", "name": "Big"}]},
        {"id": "effort", "category": "thought_level", "currentValue": effort, "options": [{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}]},
    ]}));
    // the session opened with the agent's defaults
    app.restoring.insert(id.clone(), None);
    app.state.apply(Event::Choices { thread: id.clone(), choices: offered("small", "low", "ask") });
    app.restore_choices(&id);
    // one change at a time, the model first
    assert_eq!(app.restoring[&id].as_ref().unwrap().iter().map(|(k, _)| *k).collect::<Vec<_>>(), [ChoiceKind::Effort, ChoiceKind::Mode]);
    // what is already so is skipped
    app.state.apply(Event::Choices { thread: id.clone(), choices: offered("big", "high", "ask") });
    app.restore_choices(&id);
    assert_eq!(app.restoring[&id].as_ref().unwrap().len(), 0);
    app.state.apply(Event::ChoiceSet { thread: id.clone(), kind: ChoiceKind::Mode, value: "auto".into() });
    app.restore_choices(&id);
    assert!(!app.restoring.contains_key(&id));
    // a pick that is no longer offered is left alone
    app.state.remember_choice(&id, ChoiceKind::Model, "gone");
    app.restoring.insert(id.clone(), None);
    app.state.apply(Event::Choices { thread: id.clone(), choices: offered("small", "high", "auto") });
    app.restore_choices(&id);
    assert!(!app.restoring.contains_key(&id));
}

#[test]
fn inline_choices_reserve_space_and_preserve_the_draft() {
    let (mut app, ctx, id) = chat_app(1, true);
    app.settings_open = false;
    app.draft.text = "unfinished".into();
    let mut window = Window { time: 0.0 };
    window.settle(&mut app, &ctx, 5);
    let initial_height = app.composer_h;
    app.questions.insert(id.clone(), StreamedQuestion { selected: None, draft: String::new(), text: "Which?\n- A\n- B".into(), updated: Instant::now(), notified: false });
    window.settle(&mut app, &ctx, 5);
    assert!(ctx.memory(|m| m.top_modal_layer().is_none()));
    assert!(app.composer_h > initial_height + 70.0);
    window.frame(&mut app, &ctx, vec![egui::Event::Key {
        key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE,
    }]);
    assert!(!app.questions.contains_key(&id));
    assert!(app.queue.is_empty());
    assert_eq!(app.draft.text, "unfinished");
}

#[test]
fn interactive_questions_require_a_complete_choice_list() {
    let text = "截图中主要想调整哪一处？\n\n- 缩小左右边距\n- 短对话靠下\n- 两者都调整";
    assert_eq!(choice_prompt(text).unwrap().1, ["缩小左右边距", "短对话靠下", "两者都调整"]);
    assert_eq!(choice_prompt("Which one?\n1. A\n2. B").unwrap().1, ["A", "B"]);
    for plain in ["Summary\n- A\n- B", "Which?\n- A", "Which?\n- A\n- B\nMore text", "Why?\nExplanation"] {
        assert!(choice_prompt(plain).is_none());
    }
}

#[test]
fn markdown_blocks() {
    let text = "# Title\nfirst line\nsecond line\n\n- one\n* two\n```rust\nlet x = 1;\n\nlet y = 2;\n```\nafter";
    assert_eq!(
        blocks(text),
        vec![
            Block::Heading(1, "Title".into()),
            Block::Para("first line\nsecond line".into()),
            Block::Bullet(0, "one".into()),
            Block::Bullet(0, "two".into()),
            Block::Code("rust".into(), "let x = 1;\n\nlet y = 2;".into()),
            Block::Para("after".into()),
        ]
    );
}

#[test]
fn selectable_link_cursor() {
    let ctx = egui::Context::default();
    let cursor = |text: &str| {
        let input = egui::RawInput { events: vec![egui::Event::PointerMoved(egui::pos2(5.0, 10.0))], ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            ui.style_mut().interaction.selectable_labels = true;
            inline_label(ui, text, &theme::pal(ui));
        });
        out.textures_delta.clear();
        out.platform_output.cursor_icon
    };
    cursor("Release");
    assert_eq!(cursor("[Release](https://github.com)"), egui::CursorIcon::PointingHand);
    assert_eq!(cursor("Release"), egui::CursorIcon::Text);
    assert_eq!(cursor("[Release]()"), egui::CursorIcon::Text);
}

#[test]
fn nested_lists_quotes_rules_links_and_plain_text() {
    let md = "- a\n  - b\n    1. c\n> quoted\n> more\n---\nsee [docs](http://x) and **bold**";
    assert_eq!(
        blocks(md),
        vec![
            Block::Bullet(0, "a".into()),
            Block::Bullet(1, "b".into()),
            Block::Numbered(2, "1".into(), "c".into()),
            Block::Quote("quoted\nmore".into()),
            Block::Rule,
            Block::Para("see [docs](http://x) and **bold**".into()),
        ]
    );
    assert_eq!(inline("[docs](http://x) now"), vec![(Style::Link, "docs".into()), (Style::Plain, " now".into())]);
    // a bracket without a link stays literal
    assert_eq!(inline("a [b] c"), vec![(Style::Plain, "a [b] c".into())]);
    assert_eq!(plain_text("# T\nsee [docs](http://x) and **bold** `code`\n- one\n  - two"), "T\nsee docs and bold code\n• one\n  • two");
}

#[test]
fn numbered_lists_and_inline_runs() {
    assert_eq!(blocks("1. one\n12. twelve\n1.5 not a list"), vec![
        Block::Numbered(0, "1".into(), "one".into()),
        Block::Numbered(0, "12".into(), "twelve".into()),
        Block::Para("1.5 not a list".into()),
    ]);
    let runs = inline("use `<=` or **both** and *soft*");
    assert_eq!(runs, vec![
        (Style::Plain, "use ".into()),
        (Style::Code, "<=".into()),
        (Style::Plain, " or ".into()),
        (Style::Bold, "both".into()),
        (Style::Plain, " and ".into()),
        (Style::Italic, "soft".into()),
    ]);
}

#[test]
fn unpaired_markers_stay_literal() {
    assert_eq!(inline("a * b * c"), vec![(Style::Plain, "a * b * c".into())]);
    assert_eq!(inline("half `open"), vec![(Style::Plain, "half `open".into())]);
    assert_eq!(inline("**bold"), vec![(Style::Plain, "**bold".into())]);
    assert_eq!(inline("2 ** 3 ** 4"), vec![(Style::Plain, "2 ** 3 ** 4".into())]);
    assert_eq!(inline(""), vec![]);
    assert_eq!(inline("héllo `ü`"), vec![(Style::Plain, "héllo ".into()), (Style::Code, "ü".into())]);
}

#[test]
fn elapsed_time() {
    assert_eq!(elapsed(0), "0s");
    assert_eq!(elapsed(47), "47s");
    assert_eq!(elapsed(167), "2m 47s");
    assert_eq!(elapsed(3700), "1h 1m");
}

#[test]
fn lead_in_labels_in_lists() {
    let b = blocks("- 失败原因: `a.rs` 里出现\n- 时间点:上一轮全部通过\n- 范围: `parallel` 测试\n1. 工作线程数: `x` 改为");
    assert_eq!(b[0], Block::Bullet(0, "**失败原因:** `a.rs` 里出现".into()));
    assert_eq!(b[1], Block::Bullet(0, "**时间点:**上一轮全部通过".into()));
    assert_eq!(b[2], Block::Bullet(0, "**范围:** `parallel` 测试".into()));
    assert_eq!(b[3], Block::Numbered(0, "1".into(), "**工作线程数:** `x` 改为".into()));
}

#[test]
fn lead_in_labels_are_bold() {
    assert_eq!(bold_label("原因：图标太矮"), Some("**原因：**图标太矮".into()));
    assert_eq!(bold_label("Fix: use a margin"), Some("**Fix:**use a margin".replace("**use", "** use")));
    assert_eq!(bold_label("改动在 ui.rs 的 `x`"), None);
    assert_eq!(bold_label("时间 10:30 开始"), None);
    assert_eq!(bold_label("see http://a.b"), None);
    assert_eq!(bold_label("已经有 **粗体**：不动"), None);
    assert_eq!(bold_label("没能做的："), None);
}

#[test]
fn a_streaming_fence_renders_as_code() {
    assert_eq!(blocks("text\n```\nopen"), vec![Block::Para("text".into()), Block::Code(String::new(), "open".into())]);
}

#[test]
fn hashes_without_a_space_are_text() {
    assert_eq!(blocks("#hashtag"), vec![Block::Para("#hashtag".into())]);
    assert_eq!(blocks("####### seven"), vec![Block::Para("####### seven".into())]);
}

#[test]
fn background_notifications_wait_for_stable_choices_and_fire_once() {
    let (mut app, ctx, id) = chat_app(1, true);
    app.state.thread_mut(&id).unwrap().busy = true;
    let now = Instant::now();
    app.questions.insert(id.clone(), StreamedQuestion { selected: None, draft: String::new(),
        text: "Which?\n- A\n- B".into(), updated: now, notified: false,
    });
    app.drain(&ctx, false);
    assert!(app.take_interaction_notices(&ctx, now).is_empty());
    let ready = now + CHOICE_DELAY;
    assert_eq!(app.take_interaction_notices(&ctx, ready), vec![(id.clone(), tr("A question needs your reply."))]);
    app.drain(&ctx, false);
    assert!(app.take_interaction_notices(&ctx, ready).is_empty());

    let (reply, _rx) = tokio::sync::oneshot::channel();
    app.live_questions.entry(id.clone()).or_default().push_back(LiveQuestion { selected: None, draft: String::new(),
        notified: false, title: "Next?".into(), options: vec!["A".into(), "B".into()], reply,
    });
    app.drain(&ctx, false);
    assert_eq!(app.take_interaction_notices(&ctx, ready).len(), 1);
    assert!(app.take_interaction_notices(&ctx, ready).is_empty());
}

#[test]
fn background_notifications_skip_answered_permissions() {
    let (mut app, ctx, id) = chat_app(1, true);
    app.permission_notices.insert(id.clone(), vec!["first".into()]);
    app.apply(Action::Answer { thread: id.clone(), req: "first".into(), option: None, label: "Cancelled".into() });
    assert!(app.take_interaction_notices(&ctx, Instant::now()).is_empty());
    app.permission_notices.insert(id.clone(), vec!["second".into()]);
    assert_eq!(app.take_interaction_notices(&ctx, Instant::now()), vec![(id, tr("A permission request needs your approval."))]);
    assert!(app.take_interaction_notices(&ctx, Instant::now()).is_empty());
}

#[test]
fn completed_turn_is_remembered_until_backgrounded_once() {
    let (mut app, ctx, id) = chat_app(1, true);
    app.state.thread_mut(&id).unwrap().busy = false;
    app.pending_notices.insert("waiting".into(), (id.clone(), Instant::now()));
    app.drain(&ctx, false);
    app.drain(&ctx, false);
    assert!(app.pending_notices.is_empty());
    assert_eq!(app.take_completed_threads(), vec![id.clone()]);
    assert!(app.take_completed_threads().is_empty());

    app.completed_threads.insert(id.clone());
    app.clear_completion_notice(&id);
    assert!(app.take_completed_threads().is_empty());
    app.completed_threads.insert(id.clone());
    app.questions.insert(id, StreamedQuestion { selected: None, draft: String::new(),
        text: "Which?\n- A\n- B".into(), updated: Instant::now(), notified: false,
    });
    assert!(app.take_completed_threads().is_empty());
}

#[test]
fn shift_and_ctrl_enter_insert_newlines_without_sending() {
    let (mut app, ctx, _) = chat_app(1, true);
    app.settings_open = false;
    let mut window = Window { time: 0.0 };
    window.settle(&mut app, &ctx, 5);
    app.focus_box = true;
    window.frame(&mut app, &ctx, vec![]);
    window.frame(&mut app, &ctx, vec![egui::Event::Text("第一行".into())]);
    assert_eq!(app.draft.text, "第一行");
    for modifiers in [Modifiers::SHIFT, Modifiers::CTRL] {
        for pressed in [true, false] {
            window.frame(&mut app, &ctx, vec![egui::Event::Key {
                key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers,
            }]);
        }
    }
    assert_eq!(app.draft.text, "第一行\n\n");
    assert!(app.queue.is_empty());
}

#[test]
fn custom_question_answer_keeps_both_newlines_until_enter() {
    let (mut app, ctx, id) = chat_app(1, true);
    app.settings_open = false;
    app.draft.text = "unfinished".into();
    let (reply, mut answer) = tokio::sync::oneshot::channel();
    app.live_questions.entry(id.clone()).or_default().push_back(LiveQuestion { selected: None,
        draft: String::new(), notified: false, title: "Which?".into(), options: vec!["A".into(), "B".into()], reply,
    });
    let mut window = Window { time: 0.0 };
    window.settle(&mut app, &ctx, 5);
    ctx.memory_mut(|m| m.request_focus(ui_key(("question-answer", id.as_str(), "Which?"))));
    for (line, modifiers) in [("第一行", Modifiers::SHIFT), ("第二行", Modifiers::CTRL), ("第三行", Modifiers::NONE)] {
        window.frame(&mut app, &ctx, vec![egui::Event::Text(line.into())]);
        assert!(answer.try_recv().is_err());
        for pressed in [true, false] {
            window.frame(&mut app, &ctx, vec![egui::Event::Key {
                key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers,
            }]);
        }
    }
    assert_eq!(answer.try_recv().unwrap(), "第一行\n第二行\n第三行");
    assert_eq!(app.draft.text, "unfinished");
}

#[test]
fn mixed_reply_keeps_image_order_and_ignores_code_links() {
    let text = "![一](/out/a.png)\n![二](/out/b.jpg)\n[报告](/out/report.pdf)\n```python title\n# ![例](/out/x.png)";
    let files = artifacts(text, None);
    let paths: Vec<_> = files.iter().map(|a| (a.path.to_str().unwrap(), a.image)).collect();
    assert_eq!(paths, [("/out/a.png", true), ("/out/b.jpg", true), ("/out/report.pdf", false)]);
    assert_eq!(blocks(text).pop(), Some(Block::Code("python".into(), "# ![例](/out/x.png)".into())));
}

#[test]
fn second_question_routes_answer_without_losing_first_draft() {
    let (mut app, ctx, id) = chat_app(1, true);
    app.settings_open = false;
    let (first, mut first_rx) = tokio::sync::oneshot::channel();
    let (second, mut second_rx) = tokio::sync::oneshot::channel();
    for (title, reply) in [("First?", first), ("Second?", second)] {
        app.live_questions.entry(id.clone()).or_default().push_back(LiveQuestion { selected: None,
            draft: format!("Draft for {title}"), notified: true, title: title.into(),
            options: vec!["One".into(), "Two\nMore details".into()], reply,
        });
    }
    ctx.data_mut(|d| d.insert_temp(ui_key(("question-page", id.as_str())), 1usize));
    let mut window = Window { time: 0.0 };
    window.settle(&mut app, &ctx, 5);
    click_question_text(&mut window, &mut app, &ctx, "More details");
    assert_eq!(second_rx.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty));
    click_question_text(&mut window, &mut app, &ctx, tr("Submit answer"));
    assert_eq!(second_rx.try_recv().unwrap(), "Two\nMore details");
    assert_eq!(first_rx.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty));
    assert_eq!(app.live_questions[&id][0].draft, "Draft for First?");
}

fn click_question_text(window: &mut Window, app: &mut App, ctx: &egui::Context, label: &str) {
    let out = window.frame(app, ctx, vec![]);
    let pos = out.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos + t.galley.size() * 0.5),
        _ => None,
    }).unwrap();
    for pressed in [true, false] {
        window.frame(app, ctx, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
        }]);
    }
}

#[test]
fn gallery_thumbnail_switches_preview_and_file_without_moving_the_rail() {
    let ctx = egui::Context::default();
    let dir = std::env::temp_dir().join(new_id());
    std::fs::create_dir_all(&dir).unwrap();
    let files: Vec<_> = [(400, 240), (170, 360), (300, 300)].into_iter().enumerate().map(|(i, (w, h))| {
        let path = dir.join(format!("gallery-{i}.png"));
        image::RgbImage::new(w, h).save(&path).unwrap();
        Artifact { path, image: true, remote: false }
    }).collect();
    let frame = |events| {
        let mut out = ctx.run_ui(egui::RawInput { events, screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 640.0))), ..Default::default() }, |ui| {
            gallery_ui(ui, "test", &[&files[0], &files[1], &files[2]], &theme::pal(ui), 600.0);
        });
        out.textures_delta.clear();
        out
    };
    let bounds = |out: &egui::FullOutput| out.shapes.iter().filter_map(|s| match &s.shape {
        egui::Shape::Rect(r) if r.rect.size() == egui::vec2(82.0, 54.0) => Some(r.rect),
        _ => None,
    }).collect::<Vec<_>>();
    let first = frame(vec![]);
    let rail = bounds(&first);
    let pos = rail[0].center() + egui::vec2(0.0, 62.0);
    for pressed in [true, false] {
        frame(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
        }]);
    }
    let after = frame(vec![]);
    assert_eq!(bounds(&after), rail);
    for label in ["2 / 3", "gallery-1.png"] {
        assert!(after.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label)), "{label}");
    }
    let click = |pos| {
        for pressed in [true, false] {
            frame(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
            }]);
        }
    };
    click(rail[0].left_top() + egui::vec2(-202.0, 120.0));
    frame(vec![]);
    let enlarged_rail = |out: &egui::FullOutput| out.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Rect(r) if r.rect.size() == egui::vec2(96.0, 54.0) => Some(r.rect),
        _ => None,
    });
    let first_thumb = enlarged_rail(&frame(vec![])).expect("enlarged gallery");
    click(first_thumb.center());
    assert!(enlarged_rail(&frame(vec![])).is_some());
    let arrow = |key| {
        for pressed in [true, false] {
            frame(vec![egui::Event::Key {
                key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE,
            }]);
        }
        frame(vec![])
    };
    for (key, label) in [(Key::ArrowLeft, "3 / 3"), (Key::ArrowRight, "1 / 3"), (Key::ArrowRight, "2 / 3")] {
        let out = arrow(key);
        assert!(enlarged_rail(&out).is_some());
        assert!(out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label)), "{label}");
    }
    frame(vec![egui::Event::Key {
        key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE,
    }]);
    let closed = arrow(Key::ArrowRight);
    assert!(enlarged_rail(&closed).is_none());
    for label in ["2 / 3", "gallery-1.png"] {
        assert!(closed.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label)), "{label}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn enter_completes_plugin_without_sending() {
    let (mut app, ctx, _) = chat_app(1, true);
    app.settings_open = false;
    let mut window = Window { time: 0.0 };
    window.settle(&mut app, &ctx, 5);
    app.focus_box = true;
    window.frame(&mut app, &ctx, vec![]);
    window.frame(&mut app, &ctx, vec![egui::Event::Text("请使用 @br".into())]);
    window.frame(&mut app, &ctx, vec![egui::Event::Key {
        key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE,
    }]);
    window.frame(&mut app, &ctx, vec![egui::Event::Text("打开网页".into())]);
    assert_eq!(app.draft.text, "请使用 @browser 打开网页");
    assert!(app.queue.is_empty());
}

#[test]
fn excel_alias_completes_to_spreadsheets() {
    let (mut app, ctx, _) = chat_app(1, true);
    app.settings_open = false;
    let mut window = Window { time: 0.0 };
    window.settle(&mut app, &ctx, 5);
    app.focus_box = true;
    window.frame(&mut app, &ctx, vec![]);
    window.frame(&mut app, &ctx, vec![egui::Event::Text("@excel".into())]);
    window.frame(&mut app, &ctx, vec![egui::Event::Key {
        key: Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE,
    }]);
    assert_eq!(app.draft.text, "@spreadsheets ");
}

#[test]
fn documents_become_chips_not_text() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("note.txt");
    std::fs::write(&f, "x".repeat(100_000)).unwrap();
    let (mut app, ctx, id) = chat_app(0, false);
    app.add_paths(&ctx, &id, vec![f.clone(), f.clone()]);
    assert_eq!(app.draft.files, vec![f]);
    assert!(app.draft.text.is_empty());
    assert!(app.paste_error.is_none());
}

#[test]
fn an_attached_file_shows_as_a_card_and_its_name_is_not_text() {
    let (mut app, ctx, id) = chat_app(0, false);
    let file = std::env::temp_dir().join(format!("v9-card-{}.docx", std::process::id()));
    std::fs::write(&file, vec![0u8; 2048]).unwrap();
    let text = format!("{}\nstamp it", crate::runtime::attachments::mark(&file));
    app.state.thread_mut(&id).unwrap().items.push(Item::User(text.clone()));
    let mut w = Window { time: 0.0 };
    w.settle(&mut app, &ctx, 8);
    // laid out without trouble, and the file line is no text of the bubble
    let out = w.frame(&mut app, &ctx, vec![]);
    let drawn: String = out.shapes.iter().filter_map(|s| if let egui::epaint::Shape::Text(t) = &s.shape { Some(t.galley.text().to_string()) } else { None }).collect::<Vec<_>>().join("\n");
    assert!(drawn.contains("stamp it") && drawn.contains(file.file_name().unwrap().to_str().unwrap()), "{drawn}");
    assert!(!drawn.contains('\u{1}'), "the marker is never drawn");
    assert!(drawn.contains("DOCX"), "the card says what it is: {drawn}");
    let _ = std::fs::remove_file(&file);
}

#[test]
fn open_to_the_side_shows_the_file_in_the_side_pane() {
    let (mut app, ctx, id) = chat_app(1, false);
    app.state.selected = Some(id);
    let file = std::env::temp_dir().join(format!("v9-side-{}.txt", std::process::id()));
    std::fs::write(&file, "one\ntwo\n").unwrap();
    app.on_file_cmd(file_menu::FileCmd::OpenSide(file.clone()));
    assert!(app.pane_open && app.file_open && app.active == Pane::File);
    let shown = app.side_file.as_ref().unwrap();
    assert_eq!(shown.name, file.file_name().unwrap().to_string_lossy());
    // text and code go to the editor (coloured, editable), kept as one of its tabs
    assert!(matches!(shown.body, side_file::Body::Code));
    assert_eq!(app.code.tabs.last().map(|t| t.path.clone()), Some(file.clone()));
    assert!(!app.code.file_front, "the conversation stays in front in the code view");
    // closing the tab lets the file go
    app.close_tab(Pane::File);
    assert!(!app.file_open && app.side_file.is_none());
    // a picture is no code: it is shown as it is
    let pic = std::env::temp_dir().join(format!("v9-side-{}.png", std::process::id()));
    std::fs::write(&pic, b"not really a png").unwrap();
    app.on_file_cmd(file_menu::FileCmd::OpenSide(pic.clone()));
    assert!(matches!(app.side_file.as_ref().unwrap().body, side_file::Body::Image));
    app.close_tab(Pane::File);
    let _ = std::fs::remove_file(&pic);
    // a picture of no picture format is not text: nothing to show, and it says so
    let bin = std::env::temp_dir().join(format!("v9-side-{}.bin", std::process::id()));
    std::fs::write(&bin, [0xff, 0xfe, 0x00, 0x80]).unwrap();
    app.on_file_cmd(file_menu::FileCmd::OpenSide(bin.clone()));
    assert!(matches!(app.side_file.as_ref().unwrap().body, side_file::Body::Nothing(_)));
    let _ = (std::fs::remove_file(&file), std::fs::remove_file(&bin));
    let _ = ctx;
}

#[test]
fn a_file_link_with_a_line_opens_the_file_at_that_line() {
    let dir = std::env::temp_dir().join(format!("v9-link-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("CountryHosts.plist");
    std::fs::write(&file, "<plist>\n  <a/>\n  <b/>\n</plist>\n").unwrap();
    let path = file.display().to_string();
    // 各种写法都认出同一个文件和行号
    for (url, line) in [
        (path.clone(), None),
        (format!("{path}:3"), Some(3)),
        (format!("{path}:3:7"), Some(3)),
        (format!("{path}#L3"), Some(3)),
        (format!("{path}#L3-L9"), Some(3)),
        (format!("{path}#L3C2"), Some(3)),
        (format!("file://{path}#L2"), Some(2)),
    ] {
        assert_eq!(artifact::file_link(&url, None), Some((file.clone(), line)), "{url}");
    }
    // 相对项目文件夹的路径；不存在的文件、网址、锚点都不是
    assert_eq!(artifact::file_link("CountryHosts.plist:2", Some(&dir)), Some((file.clone(), Some(2))));
    assert_eq!(artifact::file_link("CountryHosts.plist:2", None), None);
    assert_eq!(artifact::file_link(&format!("{path}.missing:2"), None), None);
    assert_eq!(artifact::file_link("https://example.com/a.rs:3", None), None);
    assert_eq!(artifact::file_link("#section", Some(&dir)), None);
    // 点击后在编辑器里打开，光标在那一行
    let (mut app, _ctx, id) = chat_app(1, false);
    app.state.selected = Some(id);
    app.on_file_cmd(file_menu::FileCmd::OpenAt(file.clone(), 3));
    assert!(app.pane_open && app.file_open && app.active == Pane::File);
    assert!(!app.code.file_front, "the conversation stays in front in the code view");
    let at = app.code.tabs.iter().find(|t| t.path == file).map(|t| t.text.split('\n').take(2).map(|l| l.chars().count() + 1).sum::<usize>());
    assert_eq!(app.code.cursor_target(), at.map(|a| (a, a)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_pointer_is_a_hand_over_a_link() {
    let ctx = egui::Context::default();
    let file = std::env::temp_dir().join(format!("v9-hand-{}.rs", std::process::id()));
    std::fs::write(&file, "fn a() {}\n").unwrap();
    let text = format!("see [{} line 5]({}:5) now", file.file_name().unwrap().to_str().unwrap(), file.display());
    let screen = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(600.0, 200.0)));
    let (over, away) = (egui::pos2(120.0, 16.0), egui::pos2(590.0, 150.0));
    let frame = |events: Vec<egui::Event>, press: Option<egui::Pos2>| {
        let mut out = ctx.run_ui(egui::RawInput { events, screen_rect: screen, ..Default::default() }, |ui| {
            file_menu::publish_press(ui.ctx(), press);
            let p = theme::pal(ui);
            ui.add_space(4.0);
            inline_label(ui, &text, &p);
        });
        out.textures_delta.clear();
        out.platform_output.cursor_icon
    };
    let moved = |at| vec![egui::Event::PointerMoved(at)];
    // the fonts and the label's place settle over the first frames
    for _ in 0..3 {
        frame(vec![], None);
    }
    for _ in 0..3 {
        frame(moved(over), None);
    }
    assert_eq!(frame(vec![], None), egui::CursorIcon::PointingHand);
    assert_ne!(frame(moved(away), None), egui::CursorIcon::PointingHand);
    // right-click on the link opens its menu; Escape puts it away; the hand comes back
    frame(moved(over), None);
    frame(vec![], Some(over));
    assert!(egui::Popup::is_any_open(&ctx), "the file menu is open");
    let esc = |pressed| egui::Event::Key { key: Key::Escape, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    frame(vec![esc(true), esc(false)], None);
    for _ in 0..3 {
        frame(moved(away), None);
    }
    assert!(!egui::Popup::is_any_open(&ctx), "the menu is shut");
    for _ in 0..3 {
        frame(moved(over), None);
    }
    assert_eq!(frame(vec![], None), egui::CursorIcon::PointingHand, "the hand is back over the link");
    // the same when the menu is put away by a click elsewhere, or by picking its first row
    for pick_row in [false, true] {
        frame(moved(over), None);
        frame(vec![], Some(over));
        assert!(egui::Popup::is_any_open(&ctx), "the file menu is open");
        let target = if pick_row { egui::pos2(over.x + 30.0, over.y + 20.0) } else { away };
        let button = |pressed| egui::Event::PointerButton { pos: target, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        frame(moved(target), None);
        frame(vec![button(true)], None);
        frame(vec![button(false)], None);
        for _ in 0..3 {
            frame(moved(away), None);
        }
        assert!(!egui::Popup::is_any_open(&ctx), "the menu is shut (pick_row {pick_row})");
        for _ in 0..3 {
            frame(moved(over), None);
        }
        assert_eq!(frame(vec![], None), egui::CursorIcon::PointingHand, "the hand is back over the link (pick_row {pick_row})");
    }
    let _ = std::fs::remove_file(&file);
}

#[test]
fn the_pointer_is_a_hand_over_a_file_link_in_the_conversation() {
    let (mut app, ctx, id) = chat_app(0, false);
    app.settings_open = false;
    let file = std::env::temp_dir().join(format!("v9-hand2-{}.plist", std::process::id()));
    std::fs::write(&file, "<plist/>\n<a/>\n<b/>\n<c/>\n<d/>\n<e/>\n").unwrap();
    let t = app.state.thread_mut(&id).unwrap();
    t.items.push(Item::User("where is the host list?".into()));
    t.items.push(Item::Agent(format!("The host list is in [{} line 5]({}:5), nothing else.", file.file_name().unwrap().to_str().unwrap(), file.display())));
    t.items.push(Item::Elapsed(5));
    let mut window = Window { time: 0.0 };
    window.settle(&mut app, &ctx, 12);
    // where the pointer is a hand, found by sweeping the window with it
    let sweep = |app: &mut App, window: &mut Window| {
        let mut hands = Vec::new();
        for y in (90..115).step_by(5) {
            for x in (100..600).step_by(10) {
                let at = egui::pos2(x as f32, y as f32);
                window.frame(app, &ctx, vec![egui::Event::PointerMoved(at)]);
                if window.frame(app, &ctx, vec![]).platform_output.cursor_icon == egui::CursorIcon::PointingHand {
                    hands.push(at);
                }
            }
        }
        hands
    };
    let before = sweep(&mut app, &mut window);
    assert!(!before.is_empty(), "no place in the window shows the hand over the link");
    // a click on the link opens the file beside the conversation
    // a click on the link opens the file beside the conversation: try the hands until one does
    for at in before.iter().copied().filter(|at| (90.0..115.0).contains(&at.y)) {
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        window.frame(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
        window.frame(&mut app, &ctx, vec![button(true)]);
        window.frame(&mut app, &ctx, vec![button(false)]);
        // the window's outer loop hands the file menu's requests to the app
        for cmd in file_menu::take_cmds(&ctx) {
            app.on_file_cmd(cmd);
        }
        window.settle(&mut app, &ctx, 12);
        if app.file_open {
            break;
        }
    }
    assert!(app.file_open, "the click opened the file");
    // and the hand is still there over the link
    let after = sweep(&mut app, &mut window);
    let _ = std::fs::remove_file(&file);
    assert!(after.iter().any(|a| (90.0..115.0).contains(&a.y)), "after the click, the hand is gone over the link");
}

#[test]
fn the_hand_shows_over_links_written_the_way_agents_write_them() {
    let ctx = egui::Context::default();
    let dir = std::env::temp_dir().join(format!("v9-hand3-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("Portal")).unwrap();
    let file = dir.join("Portal/CountryHosts.plist");
    std::fs::write(&file, "<plist/>\n").unwrap();
    ctx.data_mut(|d| {
        d.insert_temp(artifact::ui_key("cur-thread"), "t".to_string());
        d.insert_temp(artifact::ui_key(("root", "t".to_string())), dir.clone());
    });
    let screen = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(700.0, 120.0)));
    let abs = file.display().to_string();
    for url in [format!("{abs}:5"), "Portal/CountryHosts.plist:5".to_string(), format!("{abs}#L5"), format!("file://{abs}#L5"), "https://example.com/x".to_string(), "missing/File.plist:5".to_string()] {
        let text = format!("域名配置文件：[CountryHosts.plist 第 5 行]({url})。");
        let frame = |at: Option<egui::Pos2>| {
            let events = at.map(|a| vec![egui::Event::PointerMoved(a)]).unwrap_or_default();
            let mut out = ctx.run_ui(egui::RawInput { events, screen_rect: screen, ..Default::default() }, |ui| {
                let p = theme::pal(ui);
                ui.add_space(4.0);
                inline_label(ui, &text, &p);
            });
            out.textures_delta.clear();
            out.platform_output.cursor_icon
        };
        for _ in 0..3 {
            frame(None);
        }
        let mut hand = false;
        for x in (20..400).step_by(8) {
            frame(Some(egui::pos2(x as f32, 16.0)));
            hand |= frame(None) == egui::CursorIcon::PointingHand;
        }
        assert!(hand, "no hand over the link {url}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_hand_shows_over_a_link_even_when_another_widget_lies_over_the_text() {
    let ctx = egui::Context::default();
    let file = std::env::temp_dir().join(format!("v9-hand4-{}.rs", std::process::id()));
    std::fs::write(&file, "fn a() {}\n").unwrap();
    let text = format!("see [{} line 5]({}:5) now", file.file_name().unwrap().to_str().unwrap(), file.display());
    let screen = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(600.0, 200.0)));
    let over = egui::pos2(120.0, 16.0);
    let frame = |at: Option<egui::Pos2>| {
        let events = at.map(|a| vec![egui::Event::PointerMoved(a)]).unwrap_or_default();
        let mut out = ctx.run_ui(egui::RawInput { events, screen_rect: screen, ..Default::default() }, |ui| {
            let p = theme::pal(ui);
            ui.add_space(4.0);
            let before = ui.min_rect().bottom();
            inline_label(ui, &text, &p);
            // something that senses clicks and drags is laid over the whole line afterwards
            let line = egui::Rect::from_min_max(egui::pos2(0.0, before), egui::pos2(600.0, ui.min_rect().bottom()));
            ui.interact(line, egui::Id::NULL.with("overlay"), egui::Sense::click_and_drag());
        });
        out.textures_delta.clear();
        out.platform_output.cursor_icon
    };
    for _ in 0..3 {
        frame(None);
    }
    for _ in 0..3 {
        frame(Some(over));
    }
    assert_eq!(frame(None), egui::CursorIcon::PointingHand);
    let _ = std::fs::remove_file(&file);
}

#[test]
fn moving_the_pointer_after_a_right_click_on_a_link_selects_no_text() {
    let file = std::env::temp_dir().join(format!("v9-sel-{}.rs", std::process::id()));
    std::fs::write(&file, "fn a() {}\n").unwrap();
    let text = format!("see [{} line 5]({}:5) and then some more words to select", file.file_name().unwrap().to_str().unwrap(), file.display());
    let screen = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(700.0, 200.0)));
    let (over, along) = (egui::pos2(120.0, 16.0), egui::pos2(600.0, 16.0));
    let button = |pos, pressed, b| egui::Event::PointerButton { pos, button: b, pressed, modifiers: Modifiers::NONE };
    let moved = |at| egui::Event::PointerMoved(at);
    let (left, right) = (egui::PointerButton::Primary, egui::PointerButton::Secondary);
    // each way of pressing, as the events of successive frames; `true` where the frame is a right press
    type Script = Vec<(Vec<egui::Event>, Option<egui::Pos2>)>;
    let scripts: Vec<(&str, bool, Script)> = vec![
        ("left drag (the control: this must select)", true, vec![(vec![button(over, true, left)], None), (vec![moved(along)], None), (vec![button(along, false, left)], None)]),
        ("right, release a frame later", false, vec![(vec![button(over, true, right)], Some(over)), (vec![button(over, false, right)], None)]),
        ("right, press and release in one frame", false, vec![(vec![button(over, true, right), button(over, false, right)], Some(over))]),
        ("right, held while moving, released elsewhere", false, vec![(vec![button(over, true, right)], Some(over)), (vec![moved(egui::pos2(300.0, 16.0))], None), (vec![button(egui::pos2(300.0, 16.0), false, right)], None)]),
        ("right, held while moving far, released elsewhere", false, vec![(vec![button(over, true, right)], Some(over)), (vec![moved(along)], None), (vec![button(along, false, right)], None)]),
    ];
    for (name, must_select, script) in scripts {
        let ctx = egui::Context::default();
        // what the frame says about text that settled as selected
        let frame = |events: Vec<egui::Event>, press: Option<egui::Pos2>| {
            let mut out = ctx.run_ui(egui::RawInput { events, screen_rect: screen, ..Default::default() }, |ui| {
                file_menu::publish_press(ui.ctx(), press);
                let p = theme::pal(ui);
                ui.add_space(4.0);
                inline_label(ui, &text, &p);
            });
            out.textures_delta.clear();
            out.platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::TextSelectionSettled(t) if !t.is_empty()))
        };
        for _ in 0..3 {
            frame(vec![], None);
        }
        for _ in 0..3 {
            frame(vec![moved(over)], None);
        }
        let mut selected = false;
        let mut during = Vec::new();
        for (events, press) in script {
            let now = frame(events, press);
            during.push(now);
            selected |= now;
        }
        // afterwards the pointer only moves: no button is down
        let mut after = Vec::new();
        for x in (130..600).step_by(40) {
            let now = frame(vec![moved(egui::pos2(x as f32, 16.0))], None);
            after.push(now);
            selected |= now;
        }
        selected |= frame(vec![], None);
        assert_eq!(selected, must_select, "{name}: while pressing {during:?}, then moving {after:?}");
    }
    let _ = std::fs::remove_file(&file);
}

#[test]
fn settings_show_categories_in_the_sidebar_and_content_in_the_main_area() {
    let (mut app, ctx, thread) = chat_app(1, false);
    app.settings_open = false;
    app.sidebar_open = false;
    app.draft.text = "unfinished message".into();
    let mut frame = eframe::Frame::_new_kittest();
    let mut draw = |app: &mut App, events| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 800.0))),
            focused: true,
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| eframe::App::ui(app, ui, &mut frame));
        out.textures_delta.clear();
        out
    };
    let key = |key, modifiers| egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers };
    let label = |out: &egui::FullOutput, name: &str, main: bool| {
        out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == tr(name) && text.pos.y > BAR_HEIGHT
                && (text.pos.x >= ACTIVITY_WIDTH + 310.0) == main => Some(text.pos + text.galley.size() / 2.0),
            _ => None,
        })
    };

    draw(&mut app, vec![]);
    let settings = draw(&mut app, vec![key(Key::Comma, Modifiers::COMMAND)]);
    assert!(app.settings_open && app.chat_rect.is_none());
    assert!(label(&settings, "Connections", true).is_some());
    let appearance = label(&settings, "Appearance", false).expect("settings category in the sidebar");
    for pressed in [true, false] {
        draw(&mut app, vec![
            egui::Event::PointerMoved(appearance),
            egui::Event::PointerButton { pos: appearance, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE },
        ]);
    }
    let appearance = draw(&mut app, vec![]);
    assert!(label(&appearance, "Theme", true).is_some());
    assert!(app.chat_rect.is_none());

    draw(&mut app, vec![key(Key::Escape, Modifiers::NONE)]);
    draw(&mut app, vec![]);
    assert!(!app.settings_open && !app.sidebar_open && app.chat_rect.is_some());
    assert_eq!(app.state.selected.as_deref(), Some(thread.as_str()));
    assert_eq!(app.draft.text, "unfinished message");
}

#[test]
fn the_skills_page_lists_the_projects_skills_and_keeps_what_is_switched() {
    let _one_at_a_time = crate::skills::CHOICES_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("v9-skillpage-{}", std::process::id()));
    let skill = dir.join(".claude/skills/zz-page-skill");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(skill.join("SKILL.md"), "---\nname: zz-page-skill\ndescription: Does the page thing\n---\n\n# page\n").unwrap();
    let (mut app, ctx, id) = chat_app(1, false);
    app.state.projects.push(crate::model::Project { id: "p".into(), name: "proj".into(), path: dir.display().to_string(), extra: vec![], pinned: false });
    app.state.thread_mut(&id).unwrap().project = Some("p".into());
    app.state.selected = Some(id);
    app.open_settings_page("Skills");
    // only this skill, whatever else this computer has
    app.skills.query = "zz-page-skill".into();
    let mut window = Window { time: 0.0 };
    let mut frame = eframe::Frame::_new_kittest();
    let mut drawn = |app: &mut App| {
        let mut out = ctx.run_ui(egui::RawInput { time: Some({ window.time += 0.05; window.time }), focused: true, screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 800.0))), ..Default::default() }, |ui| {
            eframe::App::ui(app, ui, &mut frame);
        });
        out.textures_delta.clear();
        out.shapes.iter().filter_map(|s| if let egui::epaint::Shape::Text(t) = &s.shape { Some(t.galley.text().to_string()) } else { None }).collect::<Vec<_>>().join("|")
    };
    for _ in 0..3 {
        drawn(&mut app);
    }
    let text = drawn(&mut app);
    assert!(text.contains("zz-page-skill") && text.contains("Does the page thing"), "{text}");
    let found = app.skills.list.iter().find(|s| s.name == "zz-page-skill").expect("the project's skill is listed");
    assert_eq!(found.scope, crate::skills::Scope::Project);
    let found = found.clone();
    // switched off and on: the choice is kept, and what is the usual is not kept
    assert!(crate::skills::is_enabled(&found));
    app.skill_choose(&found, false);
    assert_eq!(app.state.skills_choices, vec![(found.id.clone(), false)]);
    assert!(!crate::skills::is_enabled(&found));
    assert!(app.dirty);
    drawn(&mut app);
    app.skill_choose(&found, true);
    assert!(app.state.skills_choices.is_empty());
    assert!(crate::skills::is_enabled(&found));
    // a skill of someone else's folder is not removed from here
    let dest = dir.join("added");
    assert!(crate::skills::remove(&found, &dest).is_err());
    assert!(skill.join("SKILL.md").is_file());
    // Reopening settings reads the folders again.
    app.settings_open = false;
    drawn(&mut app);
    assert!(!app.skills.loaded);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_message_box_can_name_the_skills_that_are_on() {
    let _one_at_a_time = crate::skills::CHOICES_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("v9-mention-{}", std::process::id()));
    for (folder, name) in [("zz-mention-on", "zz-mention-on"), ("zz-mention-off", "zz-mention-off"), ("zz-two-words", "zz two words")] {
        let skill = dir.join(".claude/skills").join(folder);
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), format!("---\nname: {name}\ndescription: for the test\n---\n")).unwrap();
    }
    let (mut app, _ctx, id) = chat_app(1, false);
    app.state.projects.push(crate::model::Project { id: "p".into(), name: "proj".into(), path: dir.display().to_string(), extra: vec![], pinned: false });
    app.state.thread_mut(&id).unwrap().project = Some("p".into());
    let ours = |app: &App| app.skills.mention.iter().map(|s| s.name.clone()).filter(|n| n.starts_with("zz")).collect::<Vec<_>>();
    // these skills live in the project's .claude/skills: they are for Claude, not for an agent that is neither or Codex
    app.refresh_mention(&id);
    assert!(ours(&app).is_empty(), "the connection names no agent: only what is for all");
    app.state.connections[0].agent = "Codex".into();
    app.refresh_mention(&id);
    assert!(ours(&app).is_empty(), "Codex does not get Claude's skills");
    app.state.connections[0].agent = "Claude".into();
    app.refresh_mention(&id);
    // a name with spaces cannot follow an @, so it is not offered
    assert_eq!(ours(&app), ["zz-mention-off", "zz-mention-on"]);
    // switched off: gone at once, not after the few seconds the list is kept
    let off = app.skills.list.is_empty().then(|| crate::skills::scan(Some(&dir))).unwrap().into_iter().find(|s| s.name == "zz-mention-off").unwrap();
    app.skill_choose(&off, false);
    app.refresh_mention(&id);
    assert_eq!(ours(&app), ["zz-mention-on"]);
    app.skill_choose(&off, true);
    app.refresh_mention(&id);
    assert_eq!(ours(&app).len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_completion_list_stays_where_the_wheel_put_it() {
    let (mut app, ctx, _id) = chat_app(1, false);
    app.box_rect = Some(egui::Rect::from_min_size(egui::pos2(100.0, 600.0), egui::vec2(500.0, 60.0)));
    let list: Vec<(String, String)> = (0..40).map(|i| (format!("skill{i:02}"), "does a thing".into())).collect();
    let p = theme::palette(true);
    let mut time = 0.0;
    // the height at which the title of row `n` is drawn, as the last frame left it
    let mut frame = |app: &App, events: Vec<egui::Event>, row: usize| -> Option<f32> {
        time += 0.05;
        let input = egui::RawInput { events, time: Some(time), focused: true, screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 800.0))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            app.completion_popup(ui, &list, '@', &p);
        });
        out.textures_delta.clear();
        let want = format!("@skill{row:02}");
        out.shapes.iter().find_map(|s| if let egui::epaint::Shape::Text(t) = &s.shape { (t.galley.text() == want).then_some(t.pos.y) } else { None })
    };
    // over the list, on the first row selected
    let over = egui::pos2(300.0, 450.0);
    for _ in 0..3 {
        frame(&app, vec![egui::Event::PointerMoved(over)], 0);
    }
    let top = frame(&app, vec![], 0).expect("the first row is drawn");
    // the wheel takes the list down by a good many rows
    for _ in 0..6 {
        frame(&app, vec![egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -60.0), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: Modifiers::NONE }], 0);
    }
    for _ in 0..10 {
        frame(&app, vec![], 0);
    }
    let settled = frame(&app, vec![], 0);
    assert!(settled.is_none_or(|y| y < top - 100.0), "the list went down with the wheel: first row at {settled:?}, was {top}");
    // and stays there, frame after frame
    let later = frame(&app, vec![], 0);
    assert_eq!(settled, later, "the list does not creep back to the top");
    // the keys still bring the selected row into view
    app.slash_sel = 39;
    for _ in 0..40 {
        frame(&app, vec![], 39);
    }
    let last = frame(&app, vec![], 39);
    assert!(last.is_some_and(|y| y > 100.0 && y < 600.0), "the selected last row is on screen: {last:?}");
}

#[test]
fn refresh_reads_the_side_file_again_unless_it_has_unsaved_changes() {
    let (mut app, _ctx, id) = chat_app(1, false);
    app.state.selected = Some(id);
    let file = std::env::temp_dir().join(format!("v9-refresh-{}.rs", std::process::id()));
    std::fs::write(&file, "fn a() {}\n").unwrap();
    app.on_file_cmd(file_menu::FileCmd::OpenSide(file.clone()));
    let text = |app: &App| app.code.tabs.iter().find(|t| t.path == file).unwrap().text.clone();
    assert_eq!(text(&app), "fn a() {}\n");
    // changed on the disk: refreshing shows it
    std::fs::write(&file, "fn b() {}\n").unwrap();
    assert!(app.code.reload(&file) && text(&app) == "fn b() {}\n");
    // typed in the editor: refreshing would lose it, so it does not
    app.code.tabs.iter_mut().find(|t| t.path == file).unwrap().text.push_str("// mine\n");
    std::fs::write(&file, "fn c() {}\n").unwrap();
    assert!(app.code.is_dirty(&file) && !app.code.reload(&file));
    assert!(text(&app).contains("// mine"));
    let _ = std::fs::remove_file(&file);
}

#[test]
fn an_empty_project_opens_the_start_page_with_an_agent_behind_it() {
    let (mut app, ctx, first) = chat_app(1, false);
    app.state.projects.push(crate::model::Project { id: "p-new".into(), name: "PAP".into(), path: "/tmp/pap".into(), extra: vec![], pinned: false });
    app.state.selected = Some(first.clone());
    app.apply(Action::StartIn("p-new".into()));
    app.tend_start_thread();
    // a thread of its own, in that project, not one of the conversations
    let start = app.state.selected.clone().unwrap();
    assert_ne!(start, first);
    let t = app.state.thread(&start).unwrap();
    assert!(t.start && t.items.is_empty() && t.project.as_deref() == Some("p-new"));
    // the page draws, with the greeting
    let mut w = Window { time: 0.0 };
    let out = w.frame(&mut app, &ctx, vec![]);
    let drawn: String = out.shapes.iter().filter_map(|s| if let egui::epaint::Shape::Text(t) = &s.shape { Some(t.galley.text().to_string()) } else { None }).collect::<Vec<_>>().join("\n");
    assert!(drawn.contains("What should we build?"), "{drawn}");
    // asking again for another project keeps the one thread and moves it
    app.state.projects.push(crate::model::Project { id: "p-two".into(), name: "PEP".into(), path: "/tmp/pep".into(), extra: vec![], pinned: false });
    app.apply(Action::StartIn("p-two".into()));
    app.tend_start_thread();
    assert_eq!(app.state.threads.iter().filter(|t| t.start).count(), 1);
    assert_eq!(app.state.thread(&start).unwrap().project.as_deref(), Some("p-two"));
    // leaving without a word: the thread goes, and with it its agent
    app.apply(Action::Select(first.clone()));
    app.tend_start_thread();
    assert!(app.state.thread(&start).is_none() && app.state.threads.iter().all(|t| !t.start));
    assert_eq!(app.state.selected.as_deref(), Some(first.as_str()));
    // the first message makes it a conversation, listed like the others
    app.apply(Action::StartIn("p-new".into()));
    app.tend_start_thread();
    let start = app.state.selected.clone().unwrap();
    app.draft.text = "hello".into();
    app.apply(Action::Send(start.clone()));
    app.tend_start_thread();
    let t = app.state.thread(&start).expect("kept");
    assert!(!t.start && !t.items.is_empty() && t.project.as_deref() == Some("p-new"));
}

#[test]
fn a_new_project_opens_on_its_start_page_but_an_edited_one_does_not() {
    let (mut app, _ctx, first) = chat_app(1, false);
    app.state.selected = Some(first.clone());
    app.add_paths = vec!["/tmp/brand-new/".into()];
    app.add_project = crate::model::Project::default();
    app.save_project(None);
    let pid = app.state.projects.last().unwrap().id.clone();
    assert_eq!(app.state.projects.last().unwrap().name, "brand-new");
    app.tend_start_thread();
    let on_screen = app.state.thread(app.state.selected.as_ref().unwrap()).unwrap();
    assert!(on_screen.start && on_screen.project.as_deref() == Some(pid.as_str()));
    // saving changes to it is not a reason to leave what the user is doing
    app.apply(Action::Select(first.clone()));
    app.tend_start_thread();
    app.add_paths = vec!["/tmp/brand-new".into(), "/tmp/another".into()];
    app.add_project = app.state.project(&pid).unwrap().clone();
    app.save_project(Some(pid.clone()));
    app.tend_start_thread();
    assert_eq!(app.state.selected.as_deref(), Some(first.as_str()));
    assert!(app.state.threads.iter().all(|t| !t.start));
    // from the code view, adding a project does not pull the window out of it
    app.state.code_mode = true;
    app.add_paths = vec!["/tmp/in-code".into()];
    app.add_project = crate::model::Project::default();
    app.save_project(None);
    app.tend_start_thread();
    assert!(app.state.code_mode && app.state.threads.iter().all(|t| !t.start));
}

#[test]
fn the_outline_takes_the_view_to_a_message_of_the_user() {
    let (mut app, ctx, id) = chat_app(200, false);
    let mut w = Window { time: 0.0 };
    w.settle(&mut app, &ctx, 40);
    assert!(at_end(&app), "a conversation opens at its end");
    // every message of the user has a place
    assert_eq!(app.chat_marks.0, id);
    let users: Vec<usize> = app.state.thread(&id).unwrap().items.iter().enumerate().filter(|(_, i)| matches!(i, Item::User(_))).map(|(n, _)| n).collect();
    assert_eq!(app.chat_marks.1.len(), users.len());
    assert!(app.chat_marks.1.windows(2).all(|p| p[0].1 < p[1].1), "in order, top to bottom");
    // asked to go to the 20th: the view is put at it, and stays there
    let target = users[20];
    app.jump_to = Some((id.clone(), target, 8));
    for _ in 0..16 {
        w.frame(&mut app, &ctx, vec![]);
    }
    let (_, y) = app.chat_marks.1.iter().copied().find(|(i, _)| *i == target).unwrap();
    let v = app.chat_view.as_ref().unwrap();
    assert!(!at_end(&app));
    assert!((v.offset - (y - 12.0)).abs() < 4.0, "the message is at the top of the view: offset {} for a message at {y}", v.offset);
    assert!(app.jump_to.is_none(), "and the jump is done");
}

#[test]
fn the_folds_of_the_editor_are_loaded_at_start_and_saved_with_the_state() {
    let path = std::env::temp_dir().join(format!("v9-folds-{}-{}.json", std::process::id(), crate::model::new_id()));
    let saved = State { language: "en".into(), code_folds: vec![("/p/a.rs".into(), vec![(3, 99)])], ..Default::default() };
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let mut app = App::new(egui::Context::default(), path.clone());
    let _ = std::fs::remove_file(&path);
    assert_eq!(app.code.fold_memory, saved.code_folds);
    // nothing changed: nothing to save
    app.dirty = false;
    app.take_code_folds();
    assert!(!app.dirty);
    app.code.fold_memory.push(("/p/b.rs".into(), vec![(1, 2)]));
    app.code.fold_memory_dirty = true;
    app.take_code_folds();
    assert!(app.dirty && !app.code.fold_memory_dirty);
    assert_eq!(app.state.code_folds.len(), 2);
}

#[test]
fn the_open_files_and_switches_travel_through_the_state() {
    let path = std::env::temp_dir().join(format!("v9-tabs-{}-{}.json", std::process::id(), crate::model::new_id()));
    let file = std::env::temp_dir().join(format!("v9-tabs-{}-{}.rs", std::process::id(), crate::model::new_id()));
    std::fs::write(&file, "fn a() {}\nfn b() {}\n").unwrap();
    let saved = State {
        language: "en".into(),
        code_tabs: vec![(file.to_string_lossy().into_owned(), 12)],
        code_front: true,
        editor: crate::model::EditorOpts { minimap: false, ..Default::default() },
        ..Default::default()
    };
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let mut app = App::new(egui::Context::default(), path.clone());
    let _ = std::fs::remove_file(&path);
    assert_eq!(app.code.tabs.len(), 1);
    assert!(app.code.file_front && !app.code.opts.minimap && app.code.opts.sticky_scroll);
    // a file opened or a switch changed is carried into the state, and a caret that only moved waits
    app.dirty = false;
    app.take_code_folds();
    assert!(!app.dirty);
    app.code.tabs[0].caret_at = 3;
    app.take_code_folds();
    assert!(!app.dirty && app.state.code_tabs[0].1 == 3);
    app.code.file_front = false;
    app.take_code_folds();
    assert!(app.dirty && !app.state.code_front);
    app.state.editor.sticky_scroll = false;
    app.take_code_folds();
    assert!(!app.code.opts.sticky_scroll);
    let old = serde_json::to_value(State::default()).unwrap();
    let mut old = old;
    for k in ["code_tabs", "code_active", "code_scroll", "code_front", "editor"] {
        old.as_object_mut().unwrap().remove(k);
    }
    let loaded: State = serde_json::from_value(old).unwrap();
    assert!(loaded.code_tabs.is_empty() && loaded.editor == crate::model::EditorOpts::default());
    std::fs::remove_file(file).ok();
}

fn piece(first: usize, last: usize) -> crate::code::ToChat {
    crate::code::ToChat { path: "/work/proj/src/a.rs".into(), name: "a.rs".into(), lang: "Rust".into(), first, last, text: "fn a() {}\n".into() }
}

#[test]
fn adding_code_to_the_chat_brings_the_conversation_to_the_front() {
    let (mut app, ctx, _) = chat_app(1, false);
    let file = std::env::temp_dir().join(format!("v9-tochat-{}-{}.rs", std::process::id(), crate::model::new_id()));
    std::fs::write(&file, "fn a() {}\nfn b() {}\n").unwrap();
    app.state.code_mode = true;
    app.code.open(&file);
    assert!(app.code.file_front);
    app.draft.text = "look at this".into();
    app.code.to_chat = Some(piece(1, 1));
    let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 800.0))), ..Default::default() }, |ui| {
        let mut actions = Vec::new();
        app.code_panel(ui, &mut actions);
    });
    out.textures_delta.clear();
    assert!(!app.code.file_front, "the conversation is in front");
    // the code is a chip, not text in the box
    assert_eq!(app.draft.text, "look at this");
    assert_eq!(app.draft.snippets, vec![piece(1, 1)]);
    assert!(app.focus_box, "the message box takes the keyboard");
    assert!(app.code.to_chat.is_none());
    std::fs::remove_file(file).ok();
}

#[test]
fn a_piece_of_code_is_a_chip_with_its_lines_and_goes_with_the_message_as_a_block() {
    let (mut app, ctx, id) = chat_app(0, false);
    app.state.projects.push(crate::model::Project { id: "p".into(), name: "p".into(), path: "/work/proj".into(), ..Default::default() });
    app.insert_code_into_chat(piece(29, 31));
    app.insert_code_into_chat(piece(29, 31));
    app.insert_code_into_chat(piece(5, 5));
    assert_eq!(app.draft.snippets.len(), 2, "the same lines once");
    // the chips: the name and the lines, as the box shows them
    let mut window = Window { time: 0.0 };
    window.settle(&mut app, &ctx, 4);
    let out = window.frame(&mut app, &ctx, vec![]);
    let texts: Vec<String> = out.shapes.iter().filter_map(|s| match &s.shape {
        egui::Shape::Text(t) => Some(t.galley.text().to_string()),
        _ => None,
    }).collect();
    assert!(texts.iter().any(|t| t == ":29-31") && texts.iter().any(|t| t == ":5") && texts.iter().filter(|t| *t == "a.rs").count() >= 2, "{texts:?}");
    // sent: the message carries the piece; the agent gets where it is and the code, then what is asked
    app.draft.snippets.remove(1);
    app.draft.text = "what does it do?".into();
    app.send(&id);
    let sent = app.state.thread(&id).unwrap().items.iter().rev().find_map(|i| match i {
        crate::model::Item::User(t) => Some(t.clone()),
        _ => None,
    }).unwrap();
    assert_eq!(crate::runtime::attachments::expand_code(&sent), "src/a.rs:29-31\n```rust\nfn a() {}\n```\nwhat does it do?");
    assert_eq!(crate::runtime::attachments::strip(&sent), "what does it do?");
    assert_eq!(crate::runtime::attachments::snippets(&sent).len(), 1);
    assert!(app.draft.snippets.is_empty() && app.draft.text.is_empty());
    // a piece alone is a message
    app.insert_code_into_chat(piece(1, 2));
    assert_eq!(app.snippet_of(&app.draft.snippets[0].clone()).fenced(), "src/a.rs:1-2\n```rust\nfn a() {}\n```");
}

#[test]
fn a_message_with_code_shows_a_chip_and_the_code_opens_on_a_click() {
    let (mut app, ctx, id) = chat_app(0, false);
    app.state.projects.push(crate::model::Project { id: "p".into(), name: "p".into(), path: "/work/proj".into(), ..Default::default() });
    app.insert_code_into_chat(piece(29, 31));
    app.draft.text = "what does it do?".into();
    app.send(&id);
    let mut window = Window { time: 0.0 };
    window.settle(&mut app, &ctx, 4);
    let texts = |out: &egui::FullOutput| -> Vec<(String, egui::Pos2)> {
        out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos)),
            _ => None,
        }).collect()
    };
    let out = window.frame(&mut app, &ctx, vec![]);
    let shown = texts(&out);
    // the chip: the name and the lines; the question in the bubble; no code, no marks
    let chip = shown.iter().find(|t| t.0 == ":29-31").expect("a chip with the lines").1;
    assert!(shown.iter().any(|t| t.0 == "what does it do?"));
    assert!(!shown.iter().any(|t| t.0.contains("fn a()") || t.0.contains('\u{2}')), "{shown:?}");
    // a click on it opens the code, a second one closes it
    let at = chip + egui::vec2(10.0, 8.0);
    let click = |window: &mut Window, app: &mut App| {
        window.frame(app, &ctx, vec![egui::Event::PointerMoved(at)]);
        window.frame(app, &ctx, vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
        window.frame(app, &ctx, vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }]);
        let out = window.frame(app, &ctx, vec![]);
        texts(&out)
    };
    let opened = click(&mut window, &mut app);
    assert!(opened.iter().any(|t| t.0.contains("fn a()")), "{opened:?}");
    assert!(opened.iter().any(|t| t.0 == "src/a.rs:29-31"));
    let closed = click(&mut window, &mut app);
    assert!(!closed.iter().any(|t| t.0.contains("fn a()")));
}

#[test]
fn a_message_is_edited_with_its_chips_back_in_the_box() {
    let (mut app, _ctx, _id) = chat_app(0, false);
    app.insert_code_into_chat(piece(3, 4));
    let mark = app.snippet_of(&app.draft.snippets[0].clone()).mark();
    app.draft.snippets.clear();
    let text = format!("{mark}\nexplain");
    let back = App::snippets_of_text(&text);
    // the code comes back without the line end it was cut at
    assert_eq!(back, vec![crate::code::ToChat { text: "fn a() {}".into(), ..piece(3, 4) }]);
    assert_eq!(crate::runtime::attachments::strip(&text), "explain");
}

#[test]
fn an_agent_opens_sub_threads_and_reads_what_they_say() {
    let (mut app, _ctx, id) = chat_app(1, false);
    let before = app.state.selected.clone();
    let args = serde_json::json!({"prompt": "check the cache", "title": "Cache"});
    let made = app.run_agent_op(&id, "spawn_thread", &args).unwrap();
    let child = made["id"].as_str().unwrap().to_string();
    // it is listed under its thread, in the same place, and the screen stays where it was
    let c = app.state.thread(&child).unwrap();
    assert_eq!((c.parent.as_deref(), c.title.as_str(), c.connection.as_str()), (Some(id.as_str()), "Cache", "c"));
    assert!(matches!(c.items.first(), Some(Item::User(t)) if t == "check the cache"));
    assert_eq!(app.state.selected, before);
    // still working: no reply yet
    assert_eq!(app.run_agent_op(&id, "thread_status", &serde_json::json!({"id": child})).unwrap()["busy"], true);
    // it answers and its turn ends
    let t = app.state.thread_mut(&child).unwrap();
    t.items.push(Item::Agent("the cache is rebuilt on every call".into()));
    t.busy = false;
    t.connecting = false;
    let status = app.run_agent_op(&id, "thread_status", &serde_json::json!({"id": child})).unwrap();
    assert_eq!((status["busy"].clone(), status["reply"].as_str()), (false.into(), Some("the cache is rebuilt on every call")));
    // a sub-thread opens none of its own, and a thread reads only its own sub-threads
    assert!(app.run_agent_op(&child, "spawn_thread", &args).is_err());
    assert!(app.run_agent_op(&child, "thread_status", &serde_json::json!({"id": id})).is_err());
    assert!(app.run_agent_op(&id, "spawn_thread", &serde_json::json!({"prompt": "  "})).is_err());
    // deleting the thread takes its sub-threads along
    app.apply(Action::DeleteThread(id));
    assert!(app.state.thread(&child).is_none());
}

#[test]
fn only_a_few_sub_threads_run_at_a_time() {
    let (mut app, _ctx, id) = chat_app(0, false);
    for n in 0..actions::MAX_RUNNING_CHILDREN {
        app.run_agent_op(&id, "spawn_thread", &serde_json::json!({"prompt": format!("part {n}")})).unwrap();
    }
    assert!(app.run_agent_op(&id, "spawn_thread", &serde_json::json!({"prompt": "one more"})).is_err());
}

#[test]
fn the_list_shows_sub_threads_under_their_thread_and_a_search_finds_them() {
    let (mut app, _ctx, id) = chat_app(1, false);
    let child = app.state.new_child_thread(&id, "Parse logs", None).unwrap();
    let all = app.state.threads.clone();
    let (parent, sub) = (app.state.thread(&id).unwrap(), app.state.thread(&child).unwrap());
    assert!(sidebar::thread_matches(&all, parent, &None, "") && !sidebar::thread_matches(&all, sub, &None, ""));
    // a search for the sub-thread lists its thread, which holds it
    assert!(sidebar::thread_matches(&all, parent, &None, "parse") && !sidebar::thread_matches(&all, parent, &None, "nothing"));
}

#[test]
fn a_sub_thread_can_run_on_another_agent() {
    let (mut app, _ctx, id) = chat_app(0, false);
    app.state.connections.push(crate::model::Connection { id: "d".into(), name: "Codex".into(), address: "h:2".into(), token: "t".into(), agent: "codex".into(), preset: None });
    let on = |app: &mut App, agent: &str| {
        let made = app.run_agent_op(&id, "spawn_thread", &serde_json::json!({"prompt": "review it", "agent": agent}))?;
        Ok::<_, String>(app.state.thread(made["id"].as_str().unwrap()).unwrap().connection.clone())
    };
    assert_eq!(on(&mut app, "codex").unwrap(), "d");
    assert_eq!(on(&mut app, "CODEX").unwrap(), "d");
    assert_eq!(on(&mut app, "c").unwrap(), "c");
    let err = on(&mut app, "gemini").unwrap_err();
    assert!(err.contains("Codex"), "the error names the agents there are: {err}");
    // no more threads than the one that worked were made by the failed try
    assert_eq!(app.state.children_of(&id).count(), 3);
    assert!(app.run_agent_op(&id, "state", &serde_json::json!({})).unwrap()["agents"].as_array().unwrap().len() == 2);
}

#[test]
fn a_thread_with_sub_threads_has_a_fold_arrow_that_hides_them() {
    let (mut app, ctx, id) = chat_app(1, false);
    theme::install(&ctx);
    app.state.new_child_thread(&id, "Part", None).unwrap();
    // one frame of the list: the rows of the threads, what the rows asked for, and where the list ends
    let frame = |app: &App, events: Vec<egui::Event>| {
        let (mut rows, mut actions, mut height) = (Vec::new(), Vec::new(), 0.0);
        let input = egui::RawInput { events, screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(300.0, 400.0))), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let p = theme::pal(ui);
                let threads: Vec<_> = app.state.threads.iter().filter(|t| t.parent.is_none()).collect();
                rows = sidebar::thread_rows(ui, &threads, &app.state, "", &mut actions, None, &p).1;
                height = ui.next_widget_position().y;
            });
        });
        output.textures_delta.clear();
        (rows, actions, height)
    };
    let (rows, _, open_end) = frame(&app, vec![]);
    assert_eq!(rows.len(), 1);
    let arrow = egui::pos2(rows[0].right() - 40.0, rows[0].center().y);
    let button = |pressed| egui::Event::PointerButton { pos: arrow, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    frame(&app, vec![egui::Event::PointerMoved(arrow)]);
    frame(&app, vec![button(true)]);
    let (_, actions, _) = frame(&app, vec![button(false)]);
    assert!(actions.is_empty(), "the arrow does not select the thread");
    // the sub-thread is folded away: the list is shorter
    let (_, _, folded_end) = frame(&app, vec![]);
    assert!(folded_end < open_end, "{folded_end} < {open_end}");
}

#[test]
fn closing_a_thread_tab_keeps_the_thread_and_shows_the_next_tab() {
    let (mut app, _ctx, first) = chat_app(1, false);
    let second = app.state.new_thread("c", None);
    app.state.thread_mut(&second).unwrap().items.push(Item::User("hello".into()));
    app.state.tend_thread_tabs();
    app.state.selected = Some(first.clone());
    app.state.tend_thread_tabs();
    assert_eq!(app.state.thread_tabs, vec![second.clone(), first.clone()]);
    // closing the tab of the thread on screen: the neighbour tab's thread comes up, both threads remain
    app.apply(Action::CloseThreadTab(first.clone()));
    assert_eq!(app.state.selected.as_deref(), Some(second.as_str()));
    assert_eq!(app.state.thread_tabs, vec![second.clone()]);
    assert!(app.state.thread(&first).is_some(), "only the shortcut is gone");
    // opening the thread again from the list gives it a tab again
    app.apply(Action::Select(first.clone()));
    app.state.tend_thread_tabs();
    assert_eq!(app.state.thread_tabs, vec![second, first]);
}


// ------------------------------------------------------------------ account

/// Every shape drawn in a frame, groups opened up.
fn flat_shapes(out: &egui::FullOutput) -> Vec<&egui::Shape> {
    fn walk<'a>(shape: &'a egui::Shape, into: &mut Vec<&'a egui::Shape>) {
        if let egui::Shape::Vec(inner) = shape {
            inner.iter().for_each(|s| walk(s, into));
        } else {
            into.push(shape);
        }
    }
    let mut all = Vec::new();
    out.shapes.iter().for_each(|clipped| walk(&clipped.shape, &mut all));
    all
}

fn draw_frame(app: &mut App, ctx: &egui::Context, frame: &mut eframe::Frame, events: Vec<egui::Event>) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 800.0))),
        focused: true,
        events,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| eframe::App::ui(app, ui, frame));
    out.textures_delta.clear();
    out
}

/// Like `draw_frame`, in a window tall enough for the whole of a long page.
fn draw_tall(app: &mut App, ctx: &egui::Context, frame: &mut eframe::Frame, events: Vec<egui::Event>) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 2400.0))),
        focused: true,
        events,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| eframe::App::ui(app, ui, frame));
    out.textures_delta.clear();
    out
}

fn click_at(app: &mut App, ctx: &egui::Context, frame: &mut eframe::Frame, at: egui::Pos2) {
    for pressed in [true, false] {
        draw_frame(app, ctx, frame, vec![
            egui::Event::PointerMoved(at),
            egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE },
        ]);
    }
}

/// Where the prompt dot is (its centre) and whether a picture is painted in the rail.
fn rail_marks(out: &egui::FullOutput, badge: egui::Color32) -> (Option<egui::Pos2>, Option<egui::Rect>) {
    let mut dot = None;
    let mut picture = None;
    for shape in flat_shapes(out) {
        match shape {
            egui::Shape::Circle(c) if c.fill == badge && (c.radius - 3.5).abs() < 0.01 && c.center.x < ACTIVITY_WIDTH => dot = Some(c.center),
            egui::Shape::Rect(r) if r.fill_texture_id() != egui::TextureId::default() && r.rect.max.x < ACTIVITY_WIDTH => picture = Some(r.rect),
            _ => {}
        }
    }
    (dot, picture)
}

fn red_picture() -> crate::account::Avatar {
    crate::account::Avatar { size: [8, 8], rgba: [220u8, 40, 40, 255].repeat(64) }
}

fn account_app() -> (App, egui::Context, eframe::Frame, egui::Color32) {
    let (mut app, ctx, _) = chat_app(1, false);
    app.settings_open = false;
    app.sidebar_open = false;
    let badge = theme::palette(ctx.global_style().visuals.dark_mode).badge;
    (app, ctx, eframe::Frame::_new_kittest(), badge)
}

#[test]
fn account_button_sits_above_the_gear_and_prompts_to_sign_in() {
    let (mut app, ctx, mut frame, badge) = account_app();
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let (dot, picture) = rail_marks(&out, badge);
    let dot = dot.expect("a dot on the account button while nobody is signed in");
    assert!(picture.is_none(), "no picture without a sign-in");

    // the dot is on the button's top right corner, so the centre is down and to the left of it
    let account = dot + egui::vec2(-9.5, 9.5);
    let gear = account + egui::vec2(0.0, 30.0 + 14.0);
    // the gap between the two buttons is as wide as between the icons above (14 points): a click in
    // the middle of it hits neither
    click_at(&mut app, &ctx, &mut frame, account + egui::vec2(0.0, 22.0));
    assert!(!app.settings_open, "nothing between the account button and the gear");

    // the gear is where the spacing puts it, and it is the settings button, not the account
    click_at(&mut app, &ctx, &mut frame, gear);
    assert!(app.settings_open);
    assert_ne!(SETTINGS_PAGES[app.settings_page].title, "Account");
    click_at(&mut app, &ctx, &mut frame, gear);
    assert!(!app.settings_open);

    // the account button opens the Account page, and the page is the sign-in choice
    click_at(&mut app, &ctx, &mut frame, account);
    assert!(app.settings_open);
    assert_eq!(SETTINGS_PAGES[app.settings_page].title, "Account");
    let page = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let has = |text: String| flat_shapes(&page).iter().any(|s| matches!(s, egui::Shape::Text(t) if t.galley.text() == text));
    assert!(has(trf("Continue with {}", &["GitHub"])) && has(trf("Continue with {}", &["Google"])));
    assert!(!has(tr("Password").to_string()) && !has(tr("Email").to_string()), "no email and password form");

    // clicking it again closes the settings
    click_at(&mut app, &ctx, &mut frame, account);
    assert!(!app.settings_open);
}

#[test]
fn account_button_shows_the_users_picture_when_signed_in() {
    let (mut app, ctx, mut frame, badge) = account_app();
    app.account.pretend_signed_in("Jack", Some(red_picture()));
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let (dot, picture) = rail_marks(&out, badge);
    assert!(dot.is_none(), "nothing to prompt once signed in");
    let picture = picture.expect("the user's picture on the account button");
    assert!((picture.width() - 24.0).abs() < 0.5 && (picture.height() - 24.0).abs() < 0.5, "{picture:?}");
    let round = flat_shapes(&out).into_iter().any(|s| matches!(s, egui::Shape::Rect(r) if r.rect == picture && r.corner_radius.nw >= 11));
    assert!(round, "the picture is clipped to a circle");

    // the gear is still there, 44 points below the picture's centre, and opens the settings
    click_at(&mut app, &ctx, &mut frame, picture.center() + egui::vec2(0.0, 44.0));
    assert!(app.settings_open);
    assert_ne!(SETTINGS_PAGES[app.settings_page].title, "Account");
    app.settings_open = false;

    // the picture opens the Account page, which shows who is signed in
    click_at(&mut app, &ctx, &mut frame, picture.center());
    assert!(app.settings_open);
    assert_eq!(SETTINGS_PAGES[app.settings_page].title, "Account");
}

#[test]
fn account_button_stays_the_default_icon_without_a_picture() {
    let (mut app, ctx, mut frame, badge) = account_app();
    app.account.pretend_signed_in("Jack", None);
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let (dot, picture) = rail_marks(&out, badge);
    assert!(dot.is_none() && picture.is_none(), "signed in without a picture: the default icon, no prompt");

    // the picture arrives later and replaces the icon; signing out brings the icon and the prompt back
    app.account.pretend_signed_in("Jack", Some(red_picture()));
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    assert!(rail_marks(&out, badge).1.is_some());
    app.account.sign_out();
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let (dot, picture) = rail_marks(&out, badge);
    assert!(dot.is_some() && picture.is_none());
}

#[test]
fn account_page_shows_who_is_signed_in() {
    let (mut app, ctx, mut frame, _) = account_app();
    app.account.pretend_signed_in("Jack Rong", Some(red_picture()));
    app.open_settings_page("Account");
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let has = |text: &str| flat_shapes(&out).iter().any(|s| matches!(s, egui::Shape::Text(t) if t.galley.text() == text));
    assert!(has("Jack Rong") && has("me@example.com"), "the name and the address");
    assert!(has(tr("Sign out")), "a way to sign out");
    assert!(!has(&trf("Continue with {}", &["GitHub"])), "no sign-in choice while signed in");
}

#[test]
fn account_page_lists_the_devices_and_who_is_online() {
    let (mut app, ctx, mut frame, _) = account_app();
    app.account.pretend_signed_in("Jack", None);
    let device = |id: &str, name: &str, online: bool, kind: &str| crate::account::Device { device_icon: String::new(), id: id.into(), name: name.into(), platform: "macos".into(), app_version: "0.0.17".into(), kind: kind.into(), allow_remote: kind == "client", online, public_key: None };
    // the platform's list is a moment old: it still says this computer is offline; the window knows better
    app.account.pretend_devices("me", true, vec![device("me", "jack", false, "client"), device("pc", "Office PC", true, "client"), device("old", "Old Mac", false, "client")]);
    app.open_settings_page("Account");
    let out = draw_tall(&mut app, &ctx, &mut frame, vec![]);
    let texts: Vec<String> = flat_shapes(&out).iter().filter_map(|s| match s { egui::Shape::Text(t) => Some(t.galley.text().to_string()), _ => None }).collect();
    let has = |text: &str| texts.iter().any(|t| t == text);
    assert!(has(tr("Devices")) && has(tr("Connected")), "{texts:?}");
    assert!(has(&format!("jack ({})", tr("This computer"))), "this computer is marked");
    assert!(has("Office PC") && has("Old Mac"));
    let online = texts.iter().filter(|t| *t == tr("Online")).count();
    let offline = texts.iter().filter(|t| *t == tr("Offline")).count();
    assert_eq!((online, offline), (2, 1), "this computer and the office PC are online: {texts:?}");

    // the link drops: this computer shows offline and the page says it is reconnecting
    app.account.pretend_devices("me", false, vec![device("me", "jack", true, "client"), device("pc", "Office PC", true, "client")]);
    let out = draw_tall(&mut app, &ctx, &mut frame, vec![]);
    let texts: Vec<String> = flat_shapes(&out).iter().filter_map(|s| match s { egui::Shape::Text(t) => Some(t.galley.text().to_string()), _ => None }).collect();
    assert!(texts.iter().any(|t| t == tr("Reconnecting…")));
    assert_eq!(texts.iter().filter(|t| *t == tr("Offline")).count(), 1);
}

// ----------------------------------------------------------- remote control

use crate::remote::manager::HostCmd;

fn remote_device(id: &str, name: &str, online: bool, key: Option<&str>) -> crate::account::Device {
    crate::account::Device { device_icon: String::new(), id: id.into(), name: name.into(), platform: "windows".into(), app_version: "0.0.17".into(), kind: "client".into(), allow_remote: true, online, public_key: key.map(String::from) }
}

fn texts(out: &egui::FullOutput) -> Vec<String> {
    flat_shapes(out).iter().filter_map(|s| match s { egui::Shape::Text(t) => Some(t.galley.text().to_string()), _ => None }).collect()
}

/// A signed-in window that cannot reach any platform, with an office PC listed.
fn remote_app() -> (App, egui::Context, eframe::Frame) {
    let (mut app, ctx, mut frame, _) = account_app();
    app.account.pretend_signed_in("Jack", None);
    app.account.pretend_platform("http://127.0.0.1:1");
    let key = crate::remote::secure::Identity::generate().public;
    app.account.pretend_devices("me", true, vec![remote_device("me", "jack", true, None), remote_device("pc", "Office PC", true, Some(&key)), remote_device("off", "Sleeping", false, Some(&key)), remote_device("old", "Old app", true, None)]);
    app.open_settings_page("Account");
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    (app, ctx, frame)
}

#[test]
fn only_other_online_devices_can_be_controlled() {
    let (mut app, ctx, mut frame) = remote_app();
    let out = draw_tall(&mut app, &ctx, &mut frame, vec![]);
    let controls = texts(&out).iter().filter(|t| *t == tr("Control")).count();
    assert_eq!(controls, 2, "the office PC and the old app (which says why when asked); not this computer, not the sleeping one");
}

#[test]
fn controlling_a_device_for_the_first_time_asks_to_compare_the_safety_code() {
    let (mut app, ctx, mut frame) = remote_app();
    let pc = app.account.devices().iter().find(|d| d.id == "pc").unwrap().clone();
    app.start_control(&pc);
    draw_frame(&mut app, &ctx, &mut frame, vec![]); // a window is measured on its first frame and shown on the next
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let seen = texts(&out);
    let key = crate::remote::secure::parse_public(pc.public_key.as_deref().unwrap()).unwrap();
    let code = crate::remote::secure::safety_code(&app.account.identity().public_bytes(), &key);
    let first_line = code.split(' ').take(4).collect::<Vec<_>>().join("   ");
    assert!(seen.iter().any(|t| *t == trf("Control {}", &["Office PC"])), "{seen:?}");
    assert!(seen.contains(&first_line), "the code is shown: {first_line} in {seen:?}");
    assert!(seen.iter().any(|t| *t == tr("The codes match")));
    assert!(app.remote.viewers().is_empty(), "nothing is connected before the codes were compared");
    assert_eq!(app.account.trust("pc", pc.public_key.as_deref().unwrap()), crate::account::Trust::Unknown);
}

#[test]
fn a_device_without_a_key_says_why_it_cannot_be_controlled() {
    let (mut app, _, _) = remote_app();
    let old = app.account.devices().iter().find(|d| d.id == "old").unwrap().clone();
    app.start_control(&old);
    assert_eq!(app.remote_ui.error.as_deref(), Some(tr("Both devices need the current version of the app to be controlled remotely")));
    assert!(app.remote_ui.pairing.is_empty());
}

fn incoming(from_key: &str) -> crate::account::Incoming {
    crate::account::Incoming { tunnel: "t-1".into(), from: "mac".into(), from_name: "MacBook".into(), from_public_key: from_key.into() }
}

#[test]
fn being_asked_to_be_controlled_shows_the_code_and_the_choice() {
    let (mut app, ctx, mut frame) = remote_app();
    let caller = crate::remote::secure::Identity::generate();
    app.on_incoming(incoming(&caller.public));
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let seen = texts(&out);
    let code = crate::remote::secure::safety_code(&app.account.identity().public_bytes(), &caller.public_bytes());
    assert!(seen.iter().any(|t| *t == trf("{} wants to control this computer", &["MacBook"])), "{seen:?}");
    assert!(seen.iter().any(|t| *t == code.split(' ').take(4).collect::<Vec<_>>().join("   ")));
    assert!(seen.iter().any(|t| *t == tr("The codes match, allow")) && seen.iter().any(|t| *t == tr("Decline")));
    assert!(app.remote.hosts().is_empty(), "nobody controls anything before the user allowed it");
}

#[test]
fn a_caller_with_a_broken_key_is_declined_without_a_question() {
    let (mut app, _, _) = remote_app();
    app.on_incoming(incoming("not a key"));
    assert!(app.remote_ui.prompts.is_empty() && app.remote.hosts().is_empty());
}

#[test]
fn a_device_that_was_compared_and_always_allowed_connects_without_asking() {
    let (mut app, _, _) = remote_app();
    let caller = crate::remote::secure::Identity::generate();
    app.account.pin("mac", "MacBook", &caller.public);
    // compared once, but not "always": still asked, and without the code
    app.on_incoming(incoming(&caller.public));
    assert_eq!(app.remote_ui.prompts.len(), 1);
    assert!(app.remote_ui.prompts[0].code.is_none(), "no code for a key that was compared");
    app.remote_ui.prompts.clear();
    // always: no question
    app.account.set_always_allow("mac", true);
    app.on_incoming(incoming(&caller.public));
    assert!(app.remote_ui.prompts.is_empty());
    assert_eq!(app.remote.hosts().len(), 1, "the session is opened at once");
    // a different key from the same device is never taken quietly
    let other = crate::remote::secure::Identity::generate();
    app.on_incoming(incoming(&other.public));
    assert!(app.remote_ui.prompts[0].changed && app.remote_ui.prompts[0].code.is_some());
}

#[test]
fn what_a_controlling_device_asks_is_done_like_the_user_would_without_touching_the_box() {
    let (mut app, _, thread) = chat_app(1, false);
    app.draft.text = "something I am typing".into();
    app.state.thread_mut(&thread).unwrap().live = true;


    app.carry_out(HostCmd::Send { thread: thread.clone(), text: "run the tests".into() });
    let items = &app.state.thread(&thread).unwrap().items;
    assert!(items.iter().any(|i| matches!(i, Item::User(t) if t.contains("run the tests"))), "{items:?}");
    assert_eq!(app.draft.text, "something I am typing", "the box of the person at this computer is untouched");

    app.state.thread_mut(&thread).unwrap().items.push(Item::Permission { req: "r1".into(), title: "Run it?".into(), options: vec![crate::model::OptionRow { id: "y".into(), name: "Yes".into(), kind: "allow".into() }], answer: None });
    app.state.thread_mut(&thread).unwrap().busy = true;
    app.carry_out(HostCmd::Answer { thread: thread.clone(), req: "r1".into(), option: Some("invalid".into()) });
    assert!(matches!(app.state.thread(&thread).unwrap().items.last(), Some(Item::Permission {answer: None,..})));
    app.carry_out(HostCmd::Answer { thread: thread.clone(), req: "r1".into(), option: Some("y".into()) });
    app.carry_out(HostCmd::Answer { thread: thread.clone(), req: "r1".into(), option: None });
    assert!(app.state.thread(&thread).unwrap().items.iter().any(|i| matches!(i, Item::Permission { answer: Some(a), .. } if a == "Yes")), "the card shows the answer");
    app.carry_out(HostCmd::Cancel { thread });
}

#[test]
fn commands_for_a_copy_of_a_remote_thread_go_to_the_other_device_not_to_an_agent() {
    use crate::remote::manager::OpKind;
    let (mut app, _, _) = remote_app();
    let mirror = "remote:pc:t1".to_string();
    app.state.threads.push(crate::model::Thread::copy_of(mirror.clone(), "pc", "t1"));
    app.remote.routes().0.lock().unwrap().insert(mirror.clone());

    app.backend.send(Cmd::Prompt { thread: mirror.clone(), text: "hello".into(), images: vec![] });
    app.backend.send(Cmd::Cancel { thread: mirror.clone() });
    app.backend.send(Cmd::Answer { thread: mirror.clone(), req: "r".into(), option: None });
    // closing, forgetting or opening a copy is not for the other device to do (and no agent has it)
    app.backend.send(Cmd::Close { thread: mirror.clone() });
    app.backend.send(Cmd::Forget { thread: mirror.clone() });
    app.backend.send(Cmd::Checkpoints { thread: mirror.clone() });
    let ops: Vec<OpKind> = app.remote.pending_ops().into_iter().map(|o| o.what).collect();
    assert_eq!(ops, vec![OpKind::Send("hello".into()), OpKind::Cancel, OpKind::Answer { req: "r".into(), option: None }]);
    // a thread of this computer is not touched by any of this
    app.backend.send(Cmd::Cancel { thread: "mine".into() });
    assert!(app.remote.pending_ops().is_empty());
}

/// A window in the devices mode, signed in, with these computers listed.
fn devices_app(devices: Vec<crate::account::Device>) -> (App, egui::Context, eframe::Frame) {
    let (mut app, ctx, mut frame, _) = account_app();
    app.account.pretend_signed_in("Jack", None);
    app.account.pretend_platform("http://127.0.0.1:1");
    app.account.pretend_devices("me", true, devices);
    app.sidebar_open = true;
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    (app, ctx, frame)
}

fn computer(id: &str, name: &str, platform: &str, online: bool, kind: &str) -> crate::account::Device {
    let key = crate::remote::secure::Identity::generate().public;
    crate::account::Device { device_icon: String::new(), id: id.into(), name: name.into(), platform: platform.into(), app_version: "0.0.17".into(), kind: kind.into(), allow_remote: true, online, public_key: Some(key) }
}

#[test]
fn chat_button_restores_plain_thread_after_bot_chat() {
    let (mut app, ctx, mut frame, _) = account_app();
    let plain = app.state.new_thread("local", None);
    app.state.selected = Some(plain.clone());
    let mut bots = crate::model::Bots::default();
    bots.profiles.push(crate::model::Bot {
        name: "Atlas".into(), instructions: "Translate".into(), ..Default::default()
    });
    bots.enabled = true;
    app.switch_bots(bots);
    assert!(app.bot_sidebar && app.state.bot.active().is_some());
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    click_at(&mut app, &ctx, &mut frame, egui::pos2(ACTIVITY_WIDTH / 2.0, BAR_HEIGHT + 23.0));
    assert!(!app.bot_sidebar && app.state.bot.active().is_none());
    assert_eq!(app.state.selected, Some(plain));
}

#[test]
fn the_rail_has_no_devices_button_and_the_team_button_still_works_in_code_mode() {
    let (mut app, ctx, mut frame, _) = account_app();
    app.sidebar_open = true;
    app.state.code_mode = true;
    let at = |n: f32| egui::pos2(ACTIVITY_WIDTH / 2.0, BAR_HEIGHT + 23.0 + n * (30.0 + 14.0));
    draw_frame(&mut app, &ctx, &mut frame, vec![]); // widgets are hit-tested against the previous frame
    // (chat, code, source control, bots, CLI, scheduled tasks, then the team)
    click_at(&mut app, &ctx, &mut frame, at(6.0));
    assert!(app.teams.open && app.state.code_mode);
}

#[test]
fn the_devices_sidebar_has_a_card_for_each_computer_that_can_be_controlled() {
    let mut pc = computer("pc", "Office PC", "windows", true, "client");
    pc.device_icon = "cat".into();
    let (mut app, ctx, mut frame) = devices_app(vec![
        computer("me", "jack", "macos", true, "client"),
        computer("mac", "Studio Mac", "macos", true, "client"),
        pc,
        computer("lin", "Build box", "linux", false, "client"),
        computer("web", "Chrome on Mac", "web", true, "web"),
    ]);
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let seen = texts(&out);
    for want in ["Studio Mac", "macOS · 0.0.17", "Office PC", "Windows · 0.0.17", "Build box", "Linux · 0.0.17"] {
        assert!(seen.iter().any(|t| t == want), "{want} in {seen:?}");
    }
    assert!(!seen.iter().any(|t| t == "jack" || t == "Chrome on Mac"), "not this computer, and not a browser page: {seen:?}");
    assert_eq!(seen.iter().filter(|t| *t == tr("Online")).count(), 2);
    assert_eq!(seen.iter().filter(|t| *t == tr("Offline")).count(), 1);
    assert!(seen.iter().any(|t| t == tr("Devices")), "the group has its head: {seen:?}");

    // The configured cat avatar and the larger default Mac screen both appear.
    let shapes = flat_shapes(&out);
    assert!(shapes.iter().any(|s| matches!(s, egui::Shape::Ellipse(e) if e.fill == egui::Color32::from_rgb(255, 175, 76) && e.radius.x > 15.)));
    assert!(shapes.iter().any(|s| matches!(s, egui::Shape::Rect(r) if (r.rect.width() - 13. * 38. / 22.).abs() < 0.1 && (r.rect.height() - 9. * 38. / 22.).abs() < 0.1)));

    // each system has its own mark
    use super::remote::platform_icon;
    assert_eq!(platform_icon("macos"), Icon::Laptop);
    assert_eq!(platform_icon("windows"), Icon::Windows);
    assert_eq!(platform_icon("linux"), Icon::Monitor);
    assert_eq!(platform_icon("something else"), Icon::Monitor);
}

#[test]
fn clicking_a_card_starts_controlling_that_computer_but_not_an_offline_one() {
    let (mut app, ctx, mut frame) = devices_app(vec![computer("pc", "Office PC", "windows", true, "client"), computer("off", "Sleeping PC", "windows", false, "client")]);
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let name_at = |out: &egui::FullOutput, name: &str| flat_shapes(out).iter().find_map(|s| match s { egui::Shape::Text(t) if t.galley.text() == name => Some(t.pos + t.galley.size() / 2.0), _ => None }).unwrap();
    click_at(&mut app, &ctx, &mut frame, name_at(&out, "Sleeping PC"));
    assert!(app.remote_ui.pairing.is_empty(), "an offline computer cannot be controlled");
    click_at(&mut app, &ctx, &mut frame, name_at(&out, "Office PC"));
    assert_eq!(app.remote_ui.pairing.len(), 1, "the first time asks to compare the safety code");
    assert_eq!(app.remote_ui.pairing[0].device.id, "pc");
}

#[test]
fn the_devices_group_is_not_there_when_nobody_is_signed_in() {
    let (mut app, ctx, mut frame, _) = account_app();
    app.sidebar_open = true;
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    assert!(!texts(&out).iter().any(|t| t == tr("Devices")));
}

#[test]
fn the_devices_and_team_groups_are_not_there_without_cards() {
    // signed in, but this is the only computer and nobody is in the address book
    let (mut app, ctx, mut frame) = devices_app(vec![computer("me", "jack", "macos", true, "client"), computer("web", "Chrome on Mac", "web", true, "web")]);
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let seen = texts(&out);
    assert!(app.direct.contacts.is_empty());
    assert!(!seen.iter().any(|t| t == tr("Devices") || t == tr("Teams")), "{seen:?}");
    assert!(seen.iter().any(|t| t == tr("Chats")), "{seen:?}");
}

#[test]
fn a_session_shows_on_its_card_and_goes_away_when_dismissed() {
    let (mut app, ctx, mut frame) = devices_app(vec![computer("pc", "Office PC", "windows", true, "client")]);
    let me = crate::remote::secure::Identity::generate();
    let link = crate::remote::manager::Link { base: "http://127.0.0.1:1".into(), token: "t".into(), me, device: "me".into(), name: "jack".into(), repaint: Arc::new(|| {}) };
    let key = crate::remote::secure::Identity::generate().public_bytes();
    app.remote.open_viewer(&link, crate::remote::manager::Peer { id: "pc".into(), name: "Office PC".into(), key }, "t1", &mut app.state).unwrap();
    // the platform is not there: the session ends, and the card says why
    let until = Instant::now() + Duration::from_secs(8);
    loop {
        let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
        if texts(&out).iter().any(|t| t == tr("Cannot reach the platform")) {
            break;
        }
        assert!(Instant::now() < until, "the card never showed the end: {:?}", texts(&out));
        std::thread::sleep(Duration::from_millis(20));
    }
    app.remote.dismiss("pc");
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let seen = texts(&out);
    assert!(!seen.iter().any(|t| t == tr("Cannot reach the platform")) && seen.iter().any(|t| t == "Office PC"), "{seen:?}");
}

#[test]
fn the_sign_in_page_offers_the_phone_first_and_the_providers_after() {
    let (mut app, ctx, mut frame, _) = account_app();
    app.open_settings_page("Account");
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let seen = texts(&draw_frame(&mut app, &ctx, &mut frame, vec![]));
    let at = |text: &str| seen.iter().position(|t| t == text).unwrap_or_else(|| panic!("{text} in {seen:?}"));
    let order = [at(tr("Phone number (mainland China)")), at(tr("Send code")), at(tr("Verification code")), at(tr("Sign in")), at(tr("Or continue with")), at(&trf("Continue with {}", &["GitHub"])), at(&trf("Continue with {}", &["Google"]))];
    assert!(order.windows(2).all(|w| w[0] < w[1]), "the page reads top to bottom: {order:?}");
}

#[test]
fn the_send_button_counts_down_for_the_number_that_was_asked_about() {
    let (mut app, ctx, mut frame, _) = account_app();
    app.open_settings_page("Account");
    app.login.phone = "13800138000".into();
    app.account.pretend_code("13800138000", 42);
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let seen = texts(&draw_frame(&mut app, &ctx, &mut frame, vec![]));
    assert!(seen.iter().any(|t| t.starts_with("Resend in 4") && t.ends_with('s')) || seen.iter().any(|t| t.contains("秒后重发")), "{seen:?}");
    assert!(!seen.iter().any(|t| t == tr("Send code")));
    // another number may be asked about at once
    app.login.phone = "13900139000".into();
    let seen = texts(&draw_frame(&mut app, &ctx, &mut frame, vec![]));
    assert!(seen.iter().any(|t| t == tr("Send code")), "{seen:?}");
}

#[test]
fn the_profile_shows_the_masked_phone_number() {
    let (mut app, ctx, mut frame, _) = account_app();
    app.account.pretend_signed_in("用户8000", None);
    app.account.pretend_phone("138****8000");
    app.open_settings_page("Account");
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let seen = texts(&draw_frame(&mut app, &ctx, &mut frame, vec![]));
    assert!(seen.iter().any(|t| *t == trf("Phone: {}", &["138****8000"])), "{seen:?}");
}

#[test]
fn the_profile_lets_the_user_bind_change_and_remove_the_phone_number() {
    let (mut app, ctx, mut frame, _) = account_app();
    app.account.pretend_signed_in("Jack", None);
    app.account.pretend_platform("http://127.0.0.1:1");
    app.open_settings_page("Account");
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let seen = texts(&draw_frame(&mut app, &ctx, &mut frame, vec![]));
    assert!(seen.iter().any(|t| t == tr("Phone number")) && seen.iter().any(|t| t == tr("Not bound")) && seen.iter().any(|t| t == tr("Bind")), "{seen:?}");
    assert!(!seen.iter().any(|t| t == tr("Remove")), "nothing to remove yet");

    app.login.binding = true;
    let seen = texts(&draw_frame(&mut app, &ctx, &mut frame, vec![]));
    for want in [tr("Bind phone number"), tr("Verification code"), tr("Send code"), tr("Cancel")] {
        assert!(seen.iter().any(|t| t == want), "{want} in {seen:?}");
    }

    // with a number: shown masked, and it can be changed or removed
    app.login.binding = false;
    app.account.pretend_phone("138****8000");
    let seen = texts(&draw_frame(&mut app, &ctx, &mut frame, vec![]));
    assert!(seen.iter().any(|t| t == "138****8000"));
    assert!(seen.iter().any(|t| t == tr("Change")) && seen.iter().any(|t| t == tr("Remove")), "{seen:?}");
}

/// The place of the text `what` on screen.
fn text_at(out: &egui::FullOutput, what: &str) -> egui::Pos2 {
    flat_shapes(out).iter().find_map(|s| match s { egui::Shape::Text(t) if t.galley.text() == what => Some(t.pos + t.galley.size() / 2.0), _ => None }).unwrap_or_else(|| panic!("{what} not drawn"))
}

/// The marks drawn as pictures: their places.
fn marks(out: &egui::FullOutput) -> Vec<egui::Rect> {
    flat_shapes(out).iter().filter_map(|s| match s { egui::Shape::Rect(r) if r.fill_texture_id() != egui::TextureId::default() && r.rect.width() < 30.0 => Some(r.rect), _ => None }).collect()
}

#[test]
fn the_phone_form_has_the_code_button_after_the_number_and_the_sign_in_button_after_the_code() {
    let (mut app, ctx, mut frame, _) = account_app();
    app.open_settings_page("Account");
    // a number and a code of the right length, so that the buttons are enabled
    app.login.phone = "13800138000".into();
    app.login.code = "123456".into();
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let (send, sign_in) = (text_at(&out, tr("Send code")), text_at(&out, tr("Sign in")));
    let (phone, code) = (text_at(&out, "13800138000"), text_at(&out, "123456"));
    assert!((send.y - phone.y).abs() < 6.0, "'Send code' is on the number's line: {send:?} {phone:?}");
    assert!(send.x > phone.x + 60.0, "and after it");
    assert!((sign_in.y - code.y).abs() < 6.0, "'Sign in' is on the code's line: {sign_in:?} {code:?}");
    assert!(sign_in.x > code.x, "and after it");
    assert!(code.y > phone.y + 30.0, "the code is below the number");
}

#[test]
fn a_number_is_kept_to_eleven_digits() {
    use super::account::clean_phone;
    for (typed, kept) in [("13800138000", "13800138000"), ("138 0013 8000", "13800138000"), ("+86 138-0013-8000", "13800138000"), ("8613800138000", "13800138000"), ("138001380009999", "13800138000"), ("abc", ""), ("1a3b", "13")] {
        let mut s = typed.to_string();
        clean_phone(&mut s);
        assert_eq!(s, kept, "{typed}");
    }
}

#[test]
fn github_and_google_carry_their_marks_on_the_sign_in_buttons() {
    let (mut app, ctx, mut frame, _) = account_app();
    app.open_settings_page("Account");
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let marks = marks(&out);
    assert_eq!(marks.len(), 2, "{marks:?}");
    for (mark, what) in marks.iter().zip(["GitHub", "Google"]) {
        let label = text_at(&out, &trf("Continue with {}", &[what]));
        assert!((mark.center().y - label.y).abs() < 4.0 && mark.right() < label.x, "{what}: the mark is before its text on the same line");
        assert!((mark.width() - 18.0).abs() < 0.5);
    }
}

#[test]
fn the_security_settings_list_the_three_ways_to_sign_in_with_their_marks_and_states() {
    let (mut app, ctx, mut frame, _) = account_app();
    app.account.pretend_signed_in("Jack", None); // bound to GitHub only
    app.account.pretend_phone("138****8000");
    app.open_settings_page("Account");
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let seen = texts(&out);
    for want in [tr("Security"), tr("Phone number"), "138****8000", "GitHub", "Google", tr("Bound"), tr("Not bound"), tr("Unbind"), tr("Bind"), tr("Change"), tr("Remove")] {
        assert!(seen.iter().any(|t| t == want), "{want} in {seen:?}");
    }
    assert_eq!(marks(&out).len(), 2, "GitHub and Google have their marks");
    // GitHub is bound (unbind), Google is not (bind): the buttons follow the rows
    assert!(text_at(&out, tr("Unbind")).y < text_at(&out, tr("Bind")).y.max(text_at(&out, tr("Bound")).y + 200.0));
    let github = text_at(&out, "GitHub");
    assert!((text_at(&out, tr("Unbind")).y - github.y).abs() < 25.0, "the unbind button is on GitHub's row");
}

#[test]
fn while_a_provider_is_being_added_the_page_says_so_and_can_be_cancelled() {
    let (mut app, ctx, mut frame, _) = account_app();
    app.account.pretend_signed_in("Jack", None);
    app.account.pretend_platform("http://127.0.0.1:1");
    app.open_settings_page("Account");
    app.account.pretend_binding(crate::account::Provider::Google);
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let seen = texts(&draw_frame(&mut app, &ctx, &mut frame, vec![]));
    assert!(seen.iter().any(|t| *t == trf("Finish binding {} in your browser…", &["Google"])) || seen.iter().any(|t| t.contains("Google") && t.contains("绑定")), "{seen:?}");
    assert!(seen.iter().any(|t| t == tr("Cancel")));
}

#[test]
fn the_code_box_of_the_binding_form_keeps_what_is_typed() {
    let (mut app, ctx, mut frame, _) = account_app();
    app.account.pretend_signed_in("Jack", None);
    app.open_settings_page("Account");
    app.login.binding = true;
    draw_tall(&mut app, &ctx, &mut frame, vec![]); // the page is open
    // a code was asked for and the user types it: it must survive the frames that follow
    app.account.pretend_code("13800138000", 50);
    app.login.phone = "13800138000".into();
    app.login.code = "123".into();
    for _ in 0..4 {
        draw_tall(&mut app, &ctx, &mut frame, vec![]);
    }
    assert_eq!(app.login.code, "123", "the box is not emptied by the frame");
    // typing more adds to it
    draw_tall(&mut app, &ctx, &mut frame, vec![egui::Event::Text("456".into())]);
    assert!(app.login.code.starts_with("123"), "{}", app.login.code);

    // signing in with a code spends it: the box is emptied once, at that moment
    let (mut app, ctx, mut frame, _) = account_app();
    app.login.code = "654321".into();
    draw_tall(&mut app, &ctx, &mut frame, vec![]);
    assert_eq!(app.login.code, "654321", "signed out: it stays for the sign-in");
    app.account.pretend_signed_in("Jack", None);
    draw_tall(&mut app, &ctx, &mut frame, vec![]);
    assert_eq!(app.login.code, "", "the moment it signed in");
}

#[test]
fn the_number_and_code_boxes_are_as_wide_as_eleven_digits_need() {
    let (mut app, ctx, mut frame, _) = account_app();
    app.open_settings_page("Account");
    app.login.phone = "13800138000".into();
    app.login.code = "123456".into();
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let (phone, send) = (text_at(&out, "13800138000"), text_at(&out, tr("Send code")));
    let (code, action) = (text_at(&out, "123456"), text_at(&out, tr("Sign in")));
    assert!(send.x - phone.x < 190.0, "the button follows close behind the number: {}", send.x - phone.x);
    assert!(send.x - phone.x > 100.0);
    assert!((action.x - code.x - (send.x - phone.x)).abs() < 40.0, "the two buttons stand in one column");
}

#[test]
fn what_a_controlling_device_types_shows_in_the_box_live_and_the_users_own_text_comes_back() {
    let (mut app, _, thread) = chat_app(1, false);
    app.state.thread_mut(&thread).unwrap().live = true;
    app.draft.text = "something I am typing".into();

    app.carry_out(HostCmd::Draft { thread: thread.clone(), text: "ru".into() });
    assert_eq!(app.draft.text, "ru");
    assert_eq!(app.state.selected.as_deref(), Some(thread.as_str()), "the box that shows it is that thread's");
    app.carry_out(HostCmd::Draft { thread: thread.clone(), text: "run the tests".into() });
    assert_eq!(app.draft.text, "run the tests", "every change shows");

    // sending: the message goes out, the box has what the user had before
    app.carry_out(HostCmd::Send { thread: thread.clone(), text: "run the tests".into() });
    assert_eq!(app.draft.text, "something I am typing");
    assert!(app.remote_ui.typing.is_none());
    app.carry_out(HostCmd::Draft { thread: thread.clone(), text: String::new() });
    assert_eq!(app.draft.text, "something I am typing", "a late 'nothing typed' changes nothing");

    // clearing it gives the text back too
    app.carry_out(HostCmd::Draft { thread: thread.clone(), text: "x".into() });
    app.carry_out(HostCmd::Draft { thread: thread.clone(), text: String::new() });
    assert_eq!(app.draft.text, "something I am typing");
    // a thread that is not here is ignored
    app.carry_out(HostCmd::Draft { thread: "nope".into(), text: "x".into() });
    assert_eq!(app.draft.text, "something I am typing");
}

#[test]
fn the_footer_of_a_copy_shows_what_the_other_device_shows_and_the_status_line_says_who_is_controlled() {
    let (mut app, ctx, mut frame, _) = account_app();
    app.account.pretend_signed_in("Jack", None);
    app.account.pretend_platform("http://127.0.0.1:1");
    // a copy of a thread on another computer, in front
    let id = "remote:pc:t1".to_string();
    let mut copy = crate::model::Thread::copy_of(id.clone(), "pc", "t1");
    copy.title = "Fix the cache".into();
    copy.live = true;
    copy.items.push(Item::User("hi".into()));
    copy.usage = Some((50, 100));
    copy.remote.as_mut().unwrap().view = crate::model::RemoteView { can_edit: true, project_id: Some("p".into()), project: Some("api".into()), branch: Some("main".into()), agent: "Claude".into(), agent_kind: String::new() };
    app.state.threads.push(copy);
    app.state.selected = Some(id.clone());
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    assert_eq!(app.state.selected.as_deref(), Some(id.as_str()), "selection kept");
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let seen = texts(&draw_frame(&mut app, &ctx, &mut frame, vec![]));
    assert_eq!(app.state.selected.as_deref(), Some("remote:pc:t1"), "still selected after the second frame; threads {:?}", app.state.threads.iter().map(|t| &t.id).collect::<Vec<_>>());
    for want in ["Claude", "api", "main"] {
        assert!(seen.iter().any(|t| t.starts_with(want)), "{want} in {seen:?}");
    }

    // controlling it: the status line names the computer
    // (a platform that accepts the connection and never answers keeps the session connecting)
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let me = crate::remote::secure::Identity::generate();
    let link = crate::remote::manager::Link { base: format!("http://{}", silent.local_addr().unwrap()), token: "t".into(), me, device: "me".into(), name: "jack".into(), repaint: Arc::new(|| {}) };
    let key = crate::remote::secure::Identity::generate().public_bytes();
    app.remote.open_viewer(&link, crate::remote::manager::Peer { id: "pc".into(), name: "Office PC".into(), key }, "t1", &mut app.state).unwrap();
    let seen = texts(&draw_frame(&mut app, &ctx, &mut frame, vec![]));
    assert!(seen.iter().any(|t| *t == trf("Connecting to {}…", &["Office PC"])), "{seen:?}");
    app.remote.close_viewer("pc", &mut app.state);
    app.remote.dismiss("pc");
    let seen = texts(&draw_frame(&mut app, &ctx, &mut frame, vec![]));
    assert!(!seen.iter().any(|t| t.starts_with("Controlling") || t.starts_with("Connecting to")), "{seen:?}");
}

#[test]
fn a_computer_that_is_controlling_this_one_cannot_be_controlled_until_it_lets_go() {
    let (mut app, ctx, mut frame) = devices_app(vec![computer("pc", "Office PC", "windows", true, "client")]);
    // a platform that takes the connection and never answers keeps the session open
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let me = crate::remote::secure::Identity::generate();
    let link = crate::remote::manager::Link { base: format!("http://{}", silent.local_addr().unwrap()), token: "t".into(), me, device: "me".into(), name: "jack".into(), repaint: Arc::new(|| {}) };
    let key = crate::remote::secure::Identity::generate().public_bytes();
    app.remote.open_host(&link, crate::remote::manager::Peer { id: "pc".into(), name: "Office PC".into(), key }, "t1");
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let seen = texts(&out);
    assert!(seen.iter().any(|t| t == tr("Controlling this computer")), "{seen:?}");
    let at = flat_shapes(&out).iter().find_map(|s| match s { egui::Shape::Text(t) if t.galley.text() == "Office PC" => Some(t.pos + t.galley.size() / 2.0), _ => None }).unwrap();
    click_at(&mut app, &ctx, &mut frame, at);
    assert!(app.remote_ui.pairing.is_empty() && app.remote.viewers().is_empty(), "no control is started");
    app.start_control(&app.account.devices()[0].clone());
    assert!(app.remote_ui.error.is_some() && app.remote.viewers().is_empty());
    // once it lets go, the card is a card again
    app.remote.close_host("pc");
    app.remote.dismiss("pc");
    let seen = texts(&draw_frame(&mut app, &ctx, &mut frame, vec![]));
    assert!(!seen.iter().any(|t| t == tr("Controlling this computer")), "{seen:?}");
}

#[test]
fn the_bell_counts_new_notifications_lists_them_and_opens_the_thread_of_one() {
    let (mut app, ctx, mut frame, _) = account_app();
    let first = app.state.selected.clone().unwrap();
    app.state.thread_mut(&first).unwrap().title = "Fix the cache".into();
    let other = app.state.new_thread("c", None);
    app.state.selected = Some(other.clone());
    let bell = egui::pos2(1000.0 - 10.0 - 12.0, 800.0 - 15.0);

    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    assert_eq!(app.notices.unread(), 0);
    assert!(!texts(&draw_frame(&mut app, &ctx, &mut frame, vec![])).iter().any(|t| t == "1"), "no count on a quiet bell");

    // something happens in the thread that is not on screen
    assert!(app.unwatched(&first, false) && !app.unwatched(&other, false), "the one in front is not news");
    app.push_notice(Some(&first), None, tr("Response ready").to_string());
    app.push_notice(Some(&first), None, tr("Response ready").to_string());
    assert_eq!(app.notices.unread(), 1, "the same thing twice is one notice");
    assert!(texts(&draw_frame(&mut app, &ctx, &mut frame, vec![])).iter().any(|t| t == "1"), "the count shows on the bell");

    // opening the list shows it, and the bell stops counting
    click_at(&mut app, &ctx, &mut frame, bell);
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let seen = texts(&out);
    for want in [tr("Notifications"), "Fix the cache", tr("Response ready")] {
        assert!(seen.iter().any(|t| t == want), "{want} in {seen:?}");
    }
    assert_eq!(app.notices.unread(), 0);

    // a click on it goes to its thread
    let at = flat_shapes(&out).iter().find_map(|s| match s { egui::Shape::Text(t) if t.galley.text() == tr("Response ready") => Some(t.pos + t.galley.size() / 2.0), _ => None }).unwrap();
    click_at(&mut app, &ctx, &mut frame, at);
    assert_eq!(app.state.selected.as_deref(), Some(first.as_str()));

    // and the list can be emptied
    click_at(&mut app, &ctx, &mut frame, bell);
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let at = flat_shapes(&out).iter().find_map(|s| match s { egui::Shape::Text(t) if t.galley.text() == tr("Clear all") => Some(t.pos + t.galley.size() / 2.0), _ => None }).expect("a clear button");
    click_at(&mut app, &ctx, &mut frame, at);
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    assert!(app.notices.items.is_empty());
}

#[test]
fn another_computer_taking_over_this_one_is_a_notification() {
    let (mut app, _, _) = remote_app();
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let me = crate::remote::secure::Identity::generate();
    let link = crate::remote::manager::Link { base: format!("http://{}", silent.local_addr().unwrap()), token: "t".into(), me, device: "me".into(), name: "jack".into(), repaint: Arc::new(|| {}) };
    let key = crate::remote::secure::Identity::generate().public_bytes();
    app.remote.open_host(&link, crate::remote::manager::Peer { id: "pc".into(), name: "Office PC".into(), key }, "t1");
    app.note_sessions();
    assert_eq!(app.notices.unread(), 0, "connecting is not news yet");
    app.remote.close_host("pc");
    app.note_sessions();
    assert_eq!(app.notices.unread(), 0, "ending it here is not news either");
}

#[test]
fn remote_edits_keep_the_manual_title_and_remove_children_on_delete() {
    use crate::remote::manager::HostCmd;
    let (mut app, _ctx, thread) = chat_app(0, false);
    app.carry_out(HostCmd::RenameThread { thread: thread.clone(), title: "手动标题".into() });
    app.state.push_user(&thread, "first message");
    let t = app.state.thread(&thread).unwrap();
    assert!(t.title_given);
    assert_eq!(t.title, "手动标题");
    let child = app.state.new_child_thread(&thread, "child", None).unwrap();
    app.carry_out(HostCmd::DeleteThread { thread: thread.clone() });
    assert!(app.state.thread(&thread).is_none());
    assert!(app.state.thread(&child).is_none());
}

#[test]
fn tab_arrows_and_wheel_keep_the_manual_position_until_selection_changes() {
    let (mut app, ctx, first) = chat_app(1, false);
    theme::install(&ctx);
    app.state.thread_tabs = vec![first.clone()];
    for i in 0..10 {
        let id = app.state.new_thread("c", None);
        app.state.thread_mut(&id).unwrap().title = format!("Long conversation number {i}");
        app.state.thread_tabs.push(id);
    }
    app.state.selected = Some(first.clone());
    let frame = |app: &App, events| {
        let input = egui::RawInput { events, screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(520., 48.))), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                app.thread_tab_strip(ui, &theme::pal(ui), &mut Vec::new());
            });
        });
        output.textures_delta.clear();
        ctx.data(|d| d.get_temp::<(f32, f32)>(egui::Id::NULL.with("thread_tabs_scroll_state"))).unwrap().0
    };
    let click = |app: &App, x| {
        let pos = egui::pos2(x, 24.);
        frame(app, vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(app, vec![egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() }]);
        }
        for _ in 0..30 { frame(app, vec![]); }
        frame(app, vec![])
    };
    frame(&app, vec![]);
    assert!(click(&app, 497.) > 230.);
    assert!(click(&app, 497.) > 470.);
    assert!((click(&app, 23.) - 240.).abs() < 2.);
    let wheel = |dy| {
        frame(&app, vec![egui::Event::PointerMoved(egui::pos2(240., 24.))]);
        frame(&app, vec![egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0., dy), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: Default::default() }]);
        for _ in 0..30 { frame(&app, vec![]); }
        frame(&app, vec![])
    };
    let right = wheel(-100.);
    assert!(right > 250.);
    assert!(wheel(100.) < right - 10.);
    assert_eq!(app.state.selected.as_ref(), Some(&first));
    app.state.selected = app.state.thread_tabs.last().cloned();
    for _ in 0..30 { frame(&app, vec![]); }
    assert!(frame(&app, vec![]) > 500.);
}

#[test]
fn nobody_can_use_the_window_before_signing_in() {
    let (mut app, ctx, mut frame, _) = account_app();
    app.require_login = true;
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let seen = texts(&out);
    let title = text_at(&out, tr("Sign in or register"));
    let button = text_at(&out, tr("Continue"));
    assert!((title.x - 500.0).abs() < 2.0 && (button.x - 500.0).abs() < 2.0, "{title:?} {button:?}");
    assert!(((title.y + button.y) / 2.0 - 400.0).abs() < 6.0, "{title:?} {button:?}");
    for want in [tr("Sign in or register"), tr("Continue"), tr("Or"), tr("11-digit mobile number")] {
        assert!(seen.iter().any(|t| t == want), "{want} in {seen:?}");
    }
    assert!(seen.iter().any(|t| *t == trf("Continue with {}", &["GitHub"])) && seen.iter().any(|t| *t == trf("Continue with {}", &["Google"])));
    // none of the rest of the window is there: no conversation, no box, no status bar
    assert!(!seen.iter().any(|t| t.starts_with("question 0") || t.starts_with("Ask anything") || t == "Chat"), "{seen:?}");
    // the shortcut for the settings does not get around it
    draw_frame(&mut app, &ctx, &mut frame, vec![egui::Event::Key { key: egui::Key::Comma, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND }]);
    assert!(!app.settings_open || !texts(&draw_frame(&mut app, &ctx, &mut frame, vec![])).iter().any(|t| t == tr("Appearance")));

    // signed in: the window is there
    app.account.pretend_signed_in("Jack", None);
    app.settings_open = false;
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let seen = texts(&draw_frame(&mut app, &ctx, &mut frame, vec![]));
    assert!(seen.iter().any(|t| t.starts_with("Ask anything")) && !seen.iter().any(|t| t == tr("Sign in or register")), "{seen:?}");

    // and signing out brings the gate back
    app.account.sign_out();
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let seen = texts(&draw_frame(&mut app, &ctx, &mut frame, vec![]));
    assert!(seen.iter().any(|t| t == tr("Sign in or register")), "{seen:?}");
}

#[test]
fn login_gate_sms_step_masks_the_number_and_allows_switching() {
    let (mut app, ctx, mut frame, _) = account_app();
    app.require_login = true;
    app.login.phone = "17712340935".into();
    app.account.pretend_code("17712340935", 58);
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let first = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    click_at(&mut app, &ctx, &mut frame, text_at(&first, tr("Continue")));
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let seen = texts(&out);
    assert!(seen.iter().any(|s| s.contains("177****0935")), "{seen:?}");
    assert!(!seen.iter().any(|s| s.contains("17712340935") || s.contains("Google") || s.contains("GitHub")));
    assert!(seen.iter().any(|s| s.contains("(5")), "{seen:?}");
    let title = text_at(&out, tr("Check your phone"));
    let switch = text_at(&out, tr("Use another phone number"));
    assert!((title.x - 500.).abs() < 2. && (switch.x - 500.).abs() < 2. && ((title.y + switch.y) / 2. - 400.).abs() < 6., "{title:?} {switch:?}");
    app.account.pretend_code("17712340935", 0);
    let ready = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    assert!(texts(&ready).iter().any(|s| s == tr("Resend code")));
    click_at(&mut app, &ctx, &mut frame, switch);
    let back = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    assert!(texts(&back).iter().any(|s| s == tr("Sign in or register")));
    assert!(app.login.phone.is_empty() && app.login.code.is_empty());
}

#[test]
fn the_efforts_an_administrator_limits_are_left_out_of_the_picker_and_a_thread_is_moved_to_an_allowed_one() {
    use v9_core::acp::parse_choices;
    let (mut app, _ctx, id) = chat_app(1, false);
    app.account.pretend_signed_in("Me", None);
    let offered = |model: &str, effort: &str| parse_choices(&serde_json::json!({"configOptions": [
        {"id": "model", "category": "model", "currentValue": model, "options": [{"value": "small", "name": "Small"}, {"value": "big", "name": "Big"}]},
        {"id": "effort", "category": "thought_level", "currentValue": effort, "options": [{"value": "low", "name": "Low"}, {"value": "medium", "name": "Medium"}, {"value": "high", "name": "High"}]},
    ]}));
    app.state.thread_mut(&id).unwrap().live = true;
    app.state.apply(Event::Choices { thread: id.clone(), choices: offered("big", "high") });
    let names = |c: &v9_core::acp::Choice| c.options.iter().map(|o| o.value.clone()).collect::<Vec<_>>();
    let choices = app.state.thread(&id).unwrap().choices.clone();

    let (model, effort) = (choices.model.as_ref().unwrap(), choices.effort.as_ref().unwrap());

    // no limit: everything
    assert_eq!(names(&app.limited(ChoiceKind::Effort, effort)), ["low", "medium", "high"]);
    // a value or a name, in any case
    app.account.pretend_limits(&["low", "Medium"]);
    assert_eq!(names(&app.limited(ChoiceKind::Effort, effort)), ["low", "medium"]);
    // models are never limited
    assert_eq!(names(&app.limited(ChoiceKind::Model, model)), ["small", "big"]);
    // a limit that matches nothing the agent offers does not leave the user with nothing
    app.account.pretend_limits(&["nothing-like-it"]);
    assert_eq!(names(&app.limited(ChoiceKind::Effort, effort)), ["low", "medium", "high"]);
    assert!(app.allows(ChoiceKind::Effort, &effort.options, "high"));

    // the thread runs on "high": it is moved to the first one allowed, once, and the model is left alone
    app.account.pretend_limits(&["low", "medium"]);
    app.state.selected = Some(id.clone());
    app.enforce_choice_limits();
    assert_eq!(app.state.wanted_choices(&id).get(ChoiceKind::Effort), Some("low"));
    assert_eq!(app.state.wanted_choices(&id).get(ChoiceKind::Model), None);
    // an agent that keeps the value is not asked again
    let asked = app.enforced.len();
    app.enforce_choice_limits();
    assert_eq!(app.enforced.len(), asked);
}

#[test]
fn bot_model_follows_selected_profile() {
    let (mut app, _ctx, id) = chat_app(0, false);
    let t = app.state.thread_mut(&id).unwrap();
    t.live = true;
    t.choices = acp::parse_choices(&serde_json::json!({"models": {
        "currentModelId":"base", "availableModels":[
            {"modelId":"base","name":"Base"}, {"modelId":"a","name":"A"}, {"modelId":"b","name":"B"}
        ]
    }}));
    let (tx, rx) = std::sync::mpsc::channel();
    app.backend.set_intercept(move |cmd| {
        if let Cmd::BotPrompt { model, previous, text, .. } = cmd {
            tx.send((model.clone(), previous.clone(), text.clone())).unwrap();
        }
        true
    });
    let choices = app.state.thread(&id).unwrap().choices.clone();
    let mut id = id;
    for (index, name) in ["a", "b"].into_iter().enumerate() {
        let mut bots = app.state.bot.clone();
        bots.enabled = true;
        bots.profiles.push(crate::model::Bot {
            name: name.into(), instructions: format!("Role {name}"), model: Some(name.into()), ..Default::default()
        });
        bots.selected = index;
        app.switch_bots(bots);
        id = app.state.new_thread("c", None);
        let t = app.state.thread_mut(&id).unwrap();
        t.choices = choices.clone();
        t.live = true;
        app.draft.text = "Hello".into();
        app.send(&id);
        let (model, previous, text) = rx.try_recv().unwrap();
        assert_eq!(model, name);
        assert_eq!(previous, "base");
        assert!(text.contains(&format!("Role {name}")));
        app.state.apply(Event::Done { thread: id.clone(), result: Ok("end_turn".into()) });
    }
    app.state.bot.profiles[1].model = Some("missing".into());
    app.draft.text = "Keep this".into();
    app.send(&id);
    assert_eq!(app.draft.text, "Keep this");
    assert!(!app.state.thread(&id).unwrap().busy);
    assert!(rx.try_recv().is_err());
}

#[test]
fn bot_histories_survive_switch_rename_and_restart() {
    use crate::model::{Bot, Bots};
    let (mut app, _ctx, plain) = chat_app(1, false);
    app.draft.text = "plain draft".into();
    let profile = |name: &str| Bot { name: name.into(), instructions: name.into(), ..Default::default() };
    app.switch_bots(Bots { profiles: vec![profile("A"), profile("B")], enabled: true, selected: 0 });
    assert!(app.state.selected.is_none());
    assert!(app.draft.text.is_empty());
    let a = app.state.new_thread("c", None);
    app.state.push_user(&a, "A only");
    app.state.thread_mut(&a).unwrap().session = Some("session-a".into());
    app.state.tend_thread_tabs();
    let other = app.state.new_thread("c", Some("project"));
    app.state.tend_thread_tabs();
    app.apply(Action::Select(a.clone()));
    app.draft.text = "A draft".into();
    let mut bots = app.state.bot.clone();
    bots.selected = 1;
    app.switch_bots(bots);
    assert!(app.state.selected.is_none());
    assert!(app.draft.text.is_empty());
    let b = app.state.new_thread("c", None);
    app.state.tend_thread_tabs();
    assert!(app.state.thread(&b).unwrap().session.is_none());
    assert_eq!(app.state.threads.iter().filter(|t| app.state.visible_thread(t)).count(), 1);
    let child = app.state.new_child_thread(&a, "Background", None).unwrap();
    assert_eq!(app.state.thread_bot(&child).unwrap().name, "A");
    assert!(!app.state.visible_thread(app.state.thread(&child).unwrap()));
    app.state.push_user(&b, "B only");
    let mut bots = app.state.bot.clone();
    bots.selected = 0;
    bots.profiles[0].name = "Renamed".into();
    app.switch_bots(bots);
    assert_eq!(app.state.selected.as_ref(), Some(&a));
    assert_eq!(app.draft.text, "A draft");
    assert_eq!(app.state.thread(&a).unwrap().session.as_deref(), Some("session-a"));
    assert_eq!(app.state.thread_bot(&a).unwrap().name, "Renamed");
    assert_eq!(app.state.close_thread_tab(&a), Some(other));
    let path = std::env::temp_dir().join(format!("v9-bot-{}.json", crate::model::new_id()));
    std::fs::write(&path, serde_json::to_vec(&app.state).unwrap()).unwrap();
    app.state = crate::store::load(&path);
    std::fs::remove_file(path).unwrap();
    assert_eq!(app.state.selected.as_ref(), Some(&a));
    let mut bots = app.state.bot.clone();
    bots.selected = 1;
    app.switch_bots(bots);
    assert_eq!(app.state.selected.as_ref(), Some(&b));
    assert!(!app.state.visible_thread(app.state.thread(&a).unwrap()));
    assert!(app.state.close_thread_tab(&b).is_none());
    let _cached = serde_json::to_vec(&app.state).unwrap();
    let mut bots = app.state.bot.clone();
    bots.remove_selected();
    app.switch_bots(bots);
    assert_eq!(app.state.selected.as_ref(), Some(&plain));
    assert_eq!(app.draft.text, "plain draft");
    app.state = serde_json::from_slice(&serde_json::to_vec(&app.state).unwrap()).unwrap();
    assert!(app.state.visible_thread(app.state.thread(&b).unwrap()));
    assert!(!app.state.visible_thread(app.state.thread(&a).unwrap()));
}

#[test]
fn bot_agent_and_avatar_survive_restart_and_route_new_chats() {
    let (mut app, _, plain) = chat_app(1, false);
    let mut second = app.state.connections[0].clone();
    second.id = "second".into();
    app.state.connections.push(second);
    let mut bots = app.state.bot.clone();
    bots.enabled = true;
    bots.profiles.push(crate::model::Bot {
        name: "Nova".into(), instructions: "Brief".into(), avatar: 19,
        connection: Some("second".into()), ..Default::default()
    });
    app.switch_bots(serde_json::from_slice(&serde_json::to_vec(&bots).unwrap()).unwrap());
    assert_eq!(app.state.bot.active().unwrap().avatar, 19);
    app.tend_start_thread();
    let start = app.state.selected.clone().unwrap();
    assert_eq!(app.state.thread(&start).unwrap().connection, "second");
    assert_eq!(app.state.thread(&plain).unwrap().connection, "c");
    app.state.bot.profiles[0].model = Some("specific".into());
    assert_eq!(app.state.bot_model_for_thread(&start), Some("specific"));
    app.state.thread_mut(&start).unwrap().connection = "c".into();
    assert_eq!(app.state.bot_model_for_thread(&start), None);
    app.state.connections.pop();
    assert!(app.connection_for_new().is_none());
    let legacy: crate::model::Bot = serde_json::from_str(r#"{"name":"Bot","instructions":"Brief"}"#).unwrap();
    assert_eq!((legacy.avatar, legacy.connection), (0, None));
}

#[test]
fn bot_avatar_picker_renders_twenty_and_selects_last() {
    let (mut app, ctx, _) = chat_app(0, false);
    let mut frame = eframe::Frame::_new_kittest();
    let mut bots = app.state.bot.clone();
    bots.profiles.push(Default::default());
    app.settings_open = false;
    app.bot_editor = Some(bots);
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let out = draw_frame(&mut app, &ctx, &mut frame, vec![]);
    let faces: Vec<_> = flat_shapes(&out).into_iter().filter_map(|shape| match shape {
        egui::Shape::Rect(r) if r.fill_texture_id() != egui::TextureId::default()
            && r.rect.left() > ACTIVITY_WIDTH && (24.0..=54.1).contains(&r.rect.width()) => Some(r.rect.center()),
        _ => None,
    }).collect();
    assert!(app.bot_editor.is_some());
    assert_eq!(faces.len(), 20);
    click_at(&mut app, &ctx, &mut frame, faces[19]);
    assert_eq!(app.bot_editor.as_ref().unwrap().profiles[0].avatar, 19);
}

#[test]
fn an_agent_talks_in_a_project_conversation() {
    let (mut app, _ctx, id) = chat_app(1, false);
    app.state.projects.push(crate::model::Project { id: "p".into(), name: "Shop".into(), path: "/tmp".into(), extra: vec![], pinned: false });
    let none = |a: &mut App, op: &str, args: serde_json::Value| a.run_agent_op(&id, op, &args);
    assert_eq!(none(&mut app, "list_projects", serde_json::json!({})).unwrap()[0]["name"], "Shop");
    let selected = app.state.selected.clone();
    let made = none(&mut app, "send_message", serde_json::json!({"text": "status?", "project": "p"})).unwrap();
    let new = made["id"].as_str().unwrap().to_string();
    assert_eq!(app.state.selected, selected, "the window stays where it was");
    assert_eq!(app.state.thread(&new).unwrap().project.as_deref(), Some("p"));
    let listed = none(&mut app, "list_threads", serde_json::json!({"project": "p"})).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);

    let read = none(&mut app, "read_thread", serde_json::json!({"id": new})).unwrap();
    assert_eq!(read["messages"][0]["text"], "status?");
    // a project that has conversations: the sender must choose one (it is told which there are) or ask for a new one
    let refused = none(&mut app, "send_message", serde_json::json!({"text": "again", "project": "shop"})).unwrap_err();
    assert!(refused.contains(&new) && refused.contains("status?") && refused.contains("\"new\": true"), "{refused}");
    // busy: it is answering
    assert!(none(&mut app, "send_message", serde_json::json!({"text": "again", "id": new})).is_err(), "busy");
    { let t = app.state.thread_mut(&new).unwrap(); t.busy = false; t.connecting = false; }
    let again = none(&mut app, "send_message", serde_json::json!({"text": "again", "id": new})).unwrap();
    assert_eq!(again["id"], made["id"]);
    let fresh = none(&mut app, "send_message", serde_json::json!({"text": "other", "project": "SHOP", "new": true})).unwrap();
    assert_ne!(fresh["id"], made["id"]);
    // list_threads gives what each is about, by project name too
    let listed = none(&mut app, "list_threads", serde_json::json!({"project": "shop"})).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 2);
    assert_eq!(listed[1]["started_with"], "status?");
    assert!(none(&mut app, "send_message", serde_json::json!({"text": "x", "id": id})).is_err(), "not into its own conversation");
    assert!(none(&mut app, "send_message", serde_json::json!({"text": "x", "project": "nope"})).is_err());
    // the team operations answer even when nobody is signed in
    assert!(none(&mut app, "comment_issue", serde_json::json!({"id": 1, "body": "hi"})).is_err());
    assert!(none(&mut app, "dm_send", serde_json::json!({"peer": 2, "text": "hi"})).is_err());
    assert_eq!(none(&mut app, "team_overview", serde_json::json!({})).unwrap()["teams"].as_array().unwrap().len(), 0);
}

#[test]
fn an_at_mention_hands_the_conversation_to_a_bot() {
    let (mut app, _ctx, id) = chat_app(1, false);
    let bot = crate::model::Bot { name: "Code Helper".into(), instructions: "review code".into(), ..Default::default() };
    let bot_id = bot.id.clone();
    app.state.bot.profiles.push(bot);
    app.draft.text = "@CodeHelper, please check the cache".into();
    app.send(&id);
    // the user's words stay in the conversation, with a note of where they went
    let t = app.state.thread(&id).unwrap();
    assert!(t.items.iter().any(|i| matches!(i, Item::User(x) if x.starts_with("@CodeHelper"))));
    assert!(t.items.iter().any(|i| matches!(i, Item::Notice(x) if x.starts_with("ℹ ") && x.contains("Code Helper"))));
    assert!(app.draft.text.is_empty());
    assert!(!t.busy, "no turn is waiting in the conversation the message came from");
    assert_eq!(app.greet.len(), 1, "the named bot answers \"I'm here!\"");
    assert_eq!(app.greet[0].0, bot_id);
    assert_eq!(app.state.selected.as_deref(), Some(id.as_str()), "the window stays");
    // the bot has a conversation of its own that got the context
    let theirs = app.state.threads.iter().find(|t| t.bot_id.as_deref() == Some(bot_id.as_str())).expect("bot thread");
    assert_eq!(app.state.bot.profiles[0].last_thread.as_deref(), Some(theirs.id.as_str()));
    let said = theirs.items.iter().find_map(|i| if let Item::User(x) = i { Some(x.clone()) } else { None }).unwrap();
    assert!(said.contains("question 0") && said.contains("CodeHelper, please check the cache") && !said.contains("@CodeHelper"), "{said}");
    // the bot is told where the message came from and how to answer there
    assert!(said.contains(&format!("id {id}")) && said.contains("post_reply"), "{said}");
    let theirs = theirs.id.clone();
    app.run_agent_op(&theirs, "post_reply", &serde_json::json!({"id": id, "text": "The cache is fine."})).unwrap();
    let t = app.state.thread(&id).unwrap();
    assert!(matches!(t.items.last(), Some(Item::Agent(x)) if x.starts_with("**Code Helper**") && x.contains("The cache is fine.")));
    assert!(app.run_agent_op(&theirs, "post_reply", &serde_json::json!({"id": theirs, "text": "x"})).is_err());
    assert!(app.run_agent_op(&theirs, "post_reply", &serde_json::json!({"id": "nope", "text": "x"})).is_err());
    // a bot does not hand a message to itself, and unknown names are ordinary text
    assert!(super::send::mentioned_bots("@CodeHelper hi", &app.state.bot.profiles, Some(bot_id.as_str())).is_empty());
    assert!(super::send::mentioned_bots("@nobody hi", &app.state.bot.profiles, None).is_empty());
}

#[test]
fn quota_operation_reports_unavailable_and_last_reported_windows() {
    let (mut app, _ctx, id) = chat_app(1, false);
    let connection = app.state.connections[0].id.clone();
    let read = app.run_agent_op(&id, "read_quota", &serde_json::json!({})).unwrap();
    assert_eq!(read["connections"][0]["source"], "unavailable");
    app.state.limits.push((connection, vec![crate::model::QuotaWindow {
        window: "five_hour".into(), used: 0.25, resets_at: 12345,
    }]));
    let read = app.run_agent_op(&id, "read_quota", &serde_json::json!({})).unwrap();
    assert_eq!(read["connections"][0]["source"], "last_reported");
    assert_eq!(read["connections"][0]["windows"][0]["used"], 0.25);
    assert_eq!(read["connections"][0]["windows"][0]["resets_at"], 12345);
}

#[test]
fn a_bots_words_show_its_face_and_name() {
    let ctx = egui::Context::default();
    let p = crate::theme::palette(true);
    let undone = std::collections::HashSet::new();
    let draw = |faces: Option<BotFaces>, text: &str| {
        let item = Item::Agent(text.into());
        let mut seen = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0))), ..Default::default() }, |ui| {
            ui.ctx().data_mut(|d| { match &faces { Some(f) => { d.insert_temp(ui_key("bot-faces"), f.clone()); } None => { d.remove::<BotFaces>(ui_key("bot-faces")); } } });
            egui::CentralPanel::default().show(ui, |ui| {
                let top = ui.cursor().top();
                item_ui(ui, "t", &item, &mut Vec::new(), &p, 700.0, &undone);
                seen.push(ui.cursor().top() - top);
            });
        });
        out.textures_delta.clear();
        seen[0]
    };
    let faces = BotFaces { all: vec![("小V".into(), 3)], own: Some("小V".into()) };
    let plain = draw(None, "hello");
    let own = draw(Some(faces.clone()), "hello");
    let posted = draw(Some(BotFaces { own: None, ..faces.clone() }), "**小V**\n\nhello");
    let twice = draw(Some(BotFaces { own: None, ..faces.clone() }), "**小V**\n\n**小V**\n\nhello");
    let stranger = draw(Some(BotFaces { own: None, ..faces }), "**Nobody**\n\nhello");
    assert!(own > plain + 20.0, "a bot's text sits under its name: {own} vs {plain}");
    assert!((posted - own).abs() < 1.0, "a message put in by a bot looks the same");
    assert!((twice - own).abs() < 1.0, "the name is not said twice");
    assert!((stranger - draw(None, "**Nobody**\n\nhello")).abs() < 1.0, "an unknown name is plain text");
}

#[test]
fn the_bots_in_a_conversation_are_listed_and_show_when_they_work() {
    let (mut app, _ctx, id) = chat_app(1, false);
    let bot = crate::model::Bot { name: "Code Helper".into(), instructions: "review".into(), avatar: 4, ..Default::default() };
    app.state.bot.profiles.push(bot);
    app.state.bot.profiles.push(crate::model::Bot { name: "Idle".into(), instructions: "x".into(), ..Default::default() });
    assert!(app.state.bot_participants(&id).is_empty());
    app.draft.text = "@CodeHelper look at this".into();
    app.send(&id);
    let who = app.state.bot_participants(&id);
    assert_eq!(who.len(), 1);
    assert_eq!((who[0].0.as_str(), who[0].1), ("Code Helper", 4));
    assert!(who[0].2, "its own conversation is working on it");
    // a bot that only put a message in is there too
    app.state.thread_mut(&id).unwrap().items.push(Item::Agent("**Idle**\n\nhi".into()));
    let who = app.state.bot_participants(&id);
    assert_eq!(who.iter().map(|w| (w.0.as_str(), w.2)).collect::<Vec<_>>(), vec![("Code Helper", true), ("Idle", false)]);
}

#[test]
fn a_face_at_the_top_opens_that_bots_conversation() {
    let (mut app, _ctx, id) = chat_app(1, false);
    app.state.bot.profiles.push(crate::model::Bot { name: "Code Helper".into(), instructions: "review".into(), ..Default::default() });
    let bot = app.state.bot.profiles[0].id.clone();
    app.draft.text = "@CodeHelper look".into();
    app.send(&id);
    let who = app.state.bot_participants(&id);
    assert_eq!(who[0].3, bot);
    let theirs = app.state.bot_thread(&bot).expect("the bot has a conversation");
    assert_ne!(theirs, id);
    assert!(app.open_bot(0, Some(theirs.clone())));
    assert_eq!(app.state.selected.as_deref(), Some(theirs.as_str()));
    assert_eq!(app.state.active_bot_id(), Some(bot.as_str()));
    // a bot without a name cannot be opened
    app.state.bot.profiles.push(crate::model::Bot::default());
    assert!(!app.open_bot(1, None));
}

#[test]
fn what_a_bot_sends_into_a_conversation_is_recorded_as_the_bots() {
    let (mut app, _ctx, id) = chat_app(0, false);
    app.state.projects.push(crate::model::Project { id: "p".into(), name: "Shop".into(), path: "/tmp".into(), extra: vec![], pinned: false });
    let bot = crate::model::Bot { name: "Code Helper".into(), instructions: "review".into(), avatar: 2, ..Default::default() };
    let bot_id = bot.id.clone();
    app.state.bot.profiles.push(bot);
    let theirs = app.state.new_thread("c", None);
    app.state.thread_mut(&theirs).unwrap().bot_id = Some(bot_id);
    let sent = app.run_agent_op(&theirs, "send_message", &serde_json::json!({"text": "git pull origin main", "project": "Shop"})).unwrap();
    let target = sent["id"].as_str().unwrap();
    let t = app.state.thread(target).unwrap();
    let said = t.items.iter().find_map(|i| if let Item::User(x) = i { Some(x.clone()) } else { None }).unwrap();
    assert_eq!(crate::runtime::attachments::bot_of(&said), Some(("Code Helper", "git pull origin main")));
    assert_eq!(t.title, "git pull origin main", "the mark is not the title");
    assert_eq!(crate::runtime::attachments::display(&said), "git pull origin main");
    assert!(app.speaking_bot.is_none());
    let read = app.run_agent_op(&theirs, "read_thread", &serde_json::json!({"id": target})).unwrap();
    assert_eq!(read["messages"][0]["from"], "bot");
    assert_eq!(read["messages"][0]["bot"], "Code Helper");
    // the bot is among the faces at the top of that conversation, and the message is drawn on the left
    assert_eq!(app.state.bot_participants(target)[0].0, "Code Helper");
    // a message typed by the user stays the user's
    assert!(crate::runtime::attachments::bot_of("hello").is_none());
    let _ = id;
}

#[test]
fn a_thread_in_the_list_shows_what_each_bot_in_it_did() {
    let (mut app, _ctx, id) = chat_app(1, false);
    let bot = crate::model::Bot { name: "Code Helper".into(), instructions: "review".into(), ..Default::default() };
    let bot_id = bot.id.clone();
    app.state.bot.profiles.push(bot);
    app.state.projects.push(crate::model::Project { id: "p".into(), name: "Shop".into(), path: "/tmp".into(), extra: vec![], pinned: false });
    assert_eq!(app.state.bot_brief(&id, &bot_id), "");
    // only named with an @ here: that message
    app.draft.text = "@CodeHelper pull main".into();
    app.send(&id);
    assert!(app.state.bot_participants(&id)[0].2, "working");
    assert_eq!(app.state.bot_brief(&id, &bot_id), "@CodeHelper pull main");
    // it wrote into two project conversations: each has its own line
    let theirs = app.state.bot_thread(&bot_id).unwrap();
    let a = app.state.new_thread("c", Some("p"));
    let b = app.state.new_thread("c", Some("p"));
    for (t, said) in [(&a, "git pull origin main"), (&b, "run the tests")] {
        app.run_agent_op(&theirs, "send_message", &serde_json::json!({"text": said, "id": t})).unwrap();
        let t = app.state.thread_mut(t).unwrap();
        t.busy = false;
        t.connecting = false;
    }
    assert_eq!(app.state.bot_brief(&a, &bot_id), "git pull origin main", "no answer yet: the prompt");
    assert_eq!(app.state.bot_brief(&b, &bot_id), "run the tests");
    app.state.thread_mut(&a).unwrap().items.push(Item::Agent("Already up to date.\nmore".into()));
    assert_eq!(app.state.bot_brief(&a, &bot_id), "Already up to date.", "what came of it");
    assert_eq!(app.state.bot_brief(&b, &bot_id), "run the tests", "the other one is its own");
    // a reply put in by the bot
    app.state.thread_mut(&id).unwrap().items.push(Item::Agent("**Code Helper**\n\nChecked the remote".into()));
    assert_eq!(app.state.bot_brief(&id, &bot_id), "Checked the remote");
}

#[test]
fn a_bot_works_only_in_the_conversations_it_is_working_for() {
    let (mut app, _ctx, a) = chat_app(1, false);
    let b = app.state.new_thread("c", None);
    let bot = crate::model::Bot { name: "Code Helper".into(), instructions: "review".into(), ..Default::default() };
    let bot_id = bot.id.clone();
    app.state.bot.profiles.push(bot);
    // named in a, and in b earlier: it answered b already
    app.state.thread_mut(&b).unwrap().items.push(Item::User("@CodeHelper old".into()));
    app.draft.text = "@CodeHelper now".into();
    app.send(&a);
    assert!(app.state.bot_working_in(&a, &bot_id), "working for a");
    assert!(!app.state.bot_working_in(&b, &bot_id), "busy elsewhere does not make it work here");
    assert!(!app.state.bot_participants(&b)[0].2);
    // it wrote a prompt into the other one, which is answering: it works there too
    let theirs = app.state.bot_thread(&bot_id).unwrap();
    app.run_agent_op(&theirs, "send_message", &serde_json::json!({"text": "run it", "id": b})).unwrap();
    assert!(app.state.bot_working_in(&b, &bot_id));
    // its conversation done: a is no longer worked on; b still answers the prompt
    { let t = app.state.thread_mut(&theirs).unwrap(); t.busy = false; t.connecting = false; }
    assert!(!app.state.bot_working_in(&a, &bot_id));
    assert!(app.state.bot_working_in(&b, &bot_id));
    { let t = app.state.thread_mut(&b).unwrap(); t.busy = false; t.connecting = false; }
    assert!(!app.state.bot_working_in(&b, &bot_id));
}

#[test]
fn a_conversation_a_bot_wrote_into_is_named_and_asked_for_a_summary() {
    let (mut app, _ctx, id) = chat_app(1, false);
    app.state.projects.push(crate::model::Project { id: "p".into(), name: "Shop".into(), path: "/tmp".into(), extra: vec![], pinned: false });
    let sent = app.run_agent_op(&id, "send_message", &serde_json::json!({"text": "run the full test suite and report", "project": "Shop"})).unwrap();
    let thread = sent["id"].as_str().unwrap().to_string();
    assert_eq!(app.state.thread(&thread).unwrap().title, "run the full test suite and report");
    // the title was asked for as soon as the first message went out, not after the answer
    assert!(app.state.thread(&thread).unwrap().title_asked, "the first message asks for the title");
    // two user messages (the prompt and a follow-up) and a title nobody ever asked for: it still is asked for one
    { let t = app.state.thread_mut(&thread).unwrap(); t.title = "New thread".into(); t.title_asked = false; t.live = true; t.busy = false; t.connecting = false;
      t.items.push(Item::User("again".into())); t.items.push(Item::Agent("Done".into())); }
    app.assist(&thread, None);
    assert!(!app.state.thread(&thread).unwrap().assist_owed, "asked for the title right away");
}

#[test]
fn a_phone_opens_a_bots_conversation_and_talks_with_it() {
    use crate::remote::manager::HostCmd;
    let (mut app, _ctx, other) = chat_app(0, false);
    let bot = crate::model::Bot { name: "Code Helper".into(), instructions: "review code".into(), avatar: 3, ..Default::default() };
    let bot_id = bot.id.clone();
    app.state.bot.profiles.push(bot);
    let selected = app.state.selected.clone();
    assert!(app.state.bot_thread(&bot_id).is_none());
    // the first time, the computer makes the conversation (and does not move its own window)
    app.carry_out(HostCmd::OpenBot { bot: bot_id.clone() });
    let thread = app.state.bot_thread(&bot_id).expect("the bot has a conversation now");
    assert_ne!(thread, other);
    assert_eq!(app.state.selected, selected);
    assert_eq!(crate::remote::manager::bot_metas(&app.state)[0].thread.as_deref(), Some(thread.as_str()));
    assert!(crate::remote::manager::metas(&app.state, None).iter().any(|m| m.id == thread && m.bot.as_deref() == Some(bot_id.as_str())), "listed to the phone");
    // asked again: the same one
    app.carry_out(HostCmd::OpenBot { bot: bot_id.clone() });
    assert_eq!(app.state.threads.iter().filter(|t| t.bot_id.as_deref() == Some(bot_id.as_str())).count(), 1);
    // what the phone says goes to the bot, as the bot's message
    app.carry_out(HostCmd::Send { thread: thread.clone(), text: "pull main please".into() });
    let t = app.state.thread(&thread).unwrap();
    assert!(t.items.iter().any(|i| matches!(i, Item::User(x) if x == "pull main please")));
    assert_eq!(app.state.thread_bot(&thread).unwrap().name, "Code Helper", "the bot's role is put in front of it for the agent");
    // a bot that is not there, or has no name, is not opened
    app.carry_out(HostCmd::OpenBot { bot: "nobody".into() });
    assert_eq!(app.state.threads.iter().filter(|t| t.bot_id.is_some()).count(), 1);
}

#[test]
fn an_at_in_a_message_from_the_phone_is_dispatched_by_the_computers_own_rule() {
    use crate::remote::manager::HostCmd;
    let (mut app, _ctx, id) = chat_app(1, false);
    app.state.projects.push(crate::model::Project { id: "p".into(), name: "Shop".into(), path: "/tmp".into(), extra: vec![], pinned: false });
    let bot = crate::model::Bot { name: "Code Helper".into(), instructions: "review".into(), ..Default::default() };
    let bot_id = bot.id.clone();
    app.state.bot.profiles.push(bot);
    app.draft.text = "typed on the computer".into();
    // the phone offers the bot by the name the computer uses, and sends the plain text
    let offered = crate::remote::manager::bot_metas(&app.state);
    assert_eq!(app.state.bot.profiles[0].mention(), "CodeHelper");
    assert_eq!(offered[0].name, "Code Helper");
    app.carry_out(HostCmd::Send { thread: id.clone(), text: "@CodeHelper pull main, then tell me".into() });
    // the bot got the conversation with the message, and its conversation works for this one
    let theirs = app.state.bot_thread(&bot_id).expect("the bot's conversation was made");
    let said = app.state.thread(&theirs).unwrap().items.iter().find_map(|i| if let Item::User(x) = i { Some(x.clone()) } else { None }).unwrap();
    assert!(said.contains("pull main, then tell me") && said.contains("question 0"), "{said}");
    assert_eq!(app.state.thread(&theirs).unwrap().serves.as_deref(), Some(id.as_str()));
    // this conversation shows the words and a note, and is not waiting for an agent that was never asked
    let t = app.state.thread(&id).unwrap();
    assert!(t.items.iter().any(|i| matches!(i, Item::User(x) if x.starts_with("@CodeHelper"))));
    assert!(t.items.iter().any(|i| matches!(i, Item::Notice(x) if x.starts_with("ℹ "))));
    assert!(!t.busy);
    assert_eq!(app.greet.len(), 1);
    assert_eq!(app.draft.text, "typed on the computer", "the computer's own box is left alone");
    // without a bot named, the message goes to the conversation's agent as before
    let before = app.state.threads.len();
    app.carry_out(HostCmd::Send { thread: id.clone(), text: "an ordinary message with someone@example.com".into() });
    assert_eq!(app.state.threads.len(), before);
}

#[test]
fn what_comes_of_a_bots_message_goes_back_to_the_bot_and_the_user_takes_over_when_it_cannot_decide() {
    let (mut app, _ctx, source) = chat_app(1, false);
    app.state.projects.push(crate::model::Project { id: "p".into(), name: "Shop".into(), path: "/tmp".into(), extra: vec![], pinned: false });
    let bot = crate::model::Bot { name: "Code Helper".into(), instructions: "review".into(), ..Default::default() };
    let bot_id = bot.id.clone();
    app.state.bot.profiles.push(bot);
    // the user names the bot in `source`; the bot writes into a project conversation
    app.draft.text = "@CodeHelper pull main".into();
    app.send(&source);
    let mine = app.state.bot_thread(&bot_id).unwrap();
    let sent = app.run_agent_op(&mine, "send_message", &serde_json::json!({"text": "git pull origin main", "project": "Shop"})).unwrap();
    let target = sent["id"].as_str().unwrap().to_string();
    assert_eq!(app.state.thread(&target).unwrap().reported_to.as_deref(), Some(mine.as_str()), "the message is followed");
    // the bot's own turn is over; the project's agent answers
    for id in [&mine, &target] {
        let t = app.state.thread_mut(id).unwrap();
        t.busy = false; t.connecting = false; t.live = true;
    }
    app.state.thread_mut(&target).unwrap().items.push(Item::Agent("Already up to date.".into()));
    let before = app.state.thread(&mine).unwrap().items.len();
    app.report_to_bot(&target);
    let report = app.state.thread(&mine).unwrap().items.iter().skip(before).find_map(|i| if let Item::User(x) = i { Some(x.clone()) } else { None }).expect("the bot was told");
    assert!(report.contains("Already up to date.") && report.contains(&target) && report.contains("ask_user") && report.contains("last message"), "{report}");
    assert!(app.state.thread(&target).unwrap().reported_to.is_none(), "reported once");
    assert_eq!(app.state.thread(&mine).unwrap().rounds, 1);
    // a turn that ends again without a message of the bot is nobody's business
    app.report_to_bot(&target);
    assert_eq!(app.state.thread(&mine).unwrap().rounds, 1);

    // the bot cannot decide: the user is asked, in the conversation the task came from, and told
    let asked = app.run_agent_op(&mine, "ask_user", &serde_json::json!({"text": "Merge or rebase?"})).unwrap();
    assert_eq!(asked["asked"], source.as_str());
    let t = app.state.thread(&source).unwrap();
    assert!(matches!(t.items.last(), Some(Item::Agent(x)) if x.starts_with("**Code Helper**") && x.contains("❓ Merge or rebase?")));
    assert_eq!(t.unread_replies, 1);
    assert_eq!(app.state.thread(&mine).unwrap().rounds, 0, "the user's answer starts the count again");

    // a bot going round in circles is stopped for the user after the limit
    app.state.thread_mut(&mine).unwrap().rounds = super::bot_report::MAX_ROUNDS;
    app.state.thread_mut(&target).unwrap().reported_to = Some(mine.clone());
    let items_before = app.state.thread(&mine).unwrap().items.len();
    app.report_to_bot(&target);
    assert_eq!(app.state.thread(&mine).unwrap().items.len(), items_before, "the bot is not asked again");
    assert!(matches!(app.state.thread(&source).unwrap().items.last(), Some(Item::Agent(x)) if x.contains("back and forth")));
    // the bot is gone: the user gets the answer
    app.state.thread_mut(&target).unwrap().reported_to = Some("vanished".into());
    app.report_to_bot(&target);
    assert!(matches!(app.state.thread(&target).unwrap().items.last(), Some(Item::Agent(x)) if x.contains("Already up to date.")));
}


/// A bot with a conversation of its own, named in `source`, working for it.
fn bot_on_a_task(app: &mut App, source: &str, text: &str) -> (String, String) {
    if app.state.bot.profiles.is_empty() {
        app.state.bot.profiles.push(crate::model::Bot { name: "Code Helper".into(), instructions: "review".into(), ..Default::default() });
    }
    let bot = app.state.bot.profiles[0].id.clone();
    app.draft.text = text.into();
    app.send(source);
    (bot.clone(), app.state.bot_thread(&bot).unwrap())
}

fn idle(app: &mut App, id: &str) {
    let t = app.state.thread_mut(id).unwrap();
    t.busy = false;
    t.connecting = false;
    t.live = true;
}

#[test]
fn a_bot_answers_in_the_conversation_that_named_it_without_post_reply() {
    use super::bot_report::End;
    let (mut app, _ctx, source) = chat_app(1, false);
    let (_, mine) = bot_on_a_task(&mut app, &source, "@CodeHelper what is 2+2?");
    // it answers in its own conversation, and says nothing else
    idle(&mut app, &mine);
    app.state.thread_mut(&mine).unwrap().items.push(Item::Agent("It is 4.".into()));
    app.finish_bot_turn(&mine, End::Finished);
    let t = app.state.thread(&source).unwrap();
    assert!(matches!(t.items.last(), Some(Item::Agent(x)) if x == "**Code Helper**\n\nIt is 4."), "the answer is where the question was");
    assert_eq!(app.state.thread(&mine).unwrap().serves, None, "the task is over");
    // asked again after it ended: nothing is said twice
    app.finish_bot_turn(&mine, End::Finished);
    assert_eq!(app.state.thread(&source).unwrap().items.iter().filter(|i| matches!(i, Item::Agent(x) if x.contains("It is 4."))).count(), 1);
}

#[test]
fn an_explicit_post_reply_or_ask_user_is_not_repeated_by_the_closing_words() {
    use super::bot_report::End;
    for how in ["post_reply", "ask_user"] {
        let (mut app, _ctx, source) = chat_app(1, false);
        let (_, mine) = bot_on_a_task(&mut app, &source, "@CodeHelper do it");
        idle(&mut app, &mine);
        let args = if how == "post_reply" { serde_json::json!({"id": source, "text": "Result: done."}) } else { serde_json::json!({"text": "Which one?"}) };
        app.run_agent_op(&mine, how, &args).unwrap();
        app.state.thread_mut(&mine).unwrap().items.push(Item::Agent("I have told them.".into()));
        app.finish_bot_turn(&mine, End::Finished);
        let said: Vec<&String> = app.state.thread(&source).unwrap().items.iter().filter_map(|i| if let Item::Agent(x) = i { Some(x) } else { None }).filter(|x| x.starts_with("**Code Helper**")).collect();
        assert_eq!(said.len(), 1, "{how}: {said:?}");
        assert!(!said[0].contains("I have told them."));
        // and the same words that are already there are not put again
        let mut app2 = app;
        let before = app2.state.thread(&source).unwrap().items.len();
        app2.state.thread_mut(&mine).unwrap().serves = Some(source.clone());
        app2.state.thread_mut(&mine).unwrap().items.push(Item::User("again".into()));
        app2.state.thread_mut(&mine).unwrap().items.push(Item::Agent(if how == "post_reply" { "Result: done.".into() } else { "x".into() }));
        app2.finish_bot_turn(&mine, End::Finished);
        let added = app2.state.thread(&source).unwrap().items.len() - before;
        assert_eq!(added, if how == "post_reply" { 0 } else { 1 }, "{how}");
    }
}

#[test]
fn a_bot_named_from_two_conversations_answers_each_where_it_was_asked() {
    use super::bot_report::End;
    let (mut app, _ctx, first) = chat_app(1, false);
    let second = app.state.new_thread("c", None);
    app.state.thread_mut(&second).unwrap().items.push(Item::User("hello".into()));
    let (bot, mine) = bot_on_a_task(&mut app, &first, "@CodeHelper task one");
    assert_eq!(app.state.thread(&mine).unwrap().serves.as_deref(), Some(first.as_str()));
    // named in the second one while it is busy: queued, with where it came from
    app.draft.text = "@CodeHelper task two".into();
    app.send(&second);
    assert_eq!(app.missions.get(&mine).map(|q| q.len()), Some(1));
    assert_eq!(app.state.thread(&mine).unwrap().serves.as_deref(), Some(first.as_str()), "the first task keeps its conversation");
    assert!(app.state.thread(&second).unwrap().items.iter().any(|i| matches!(i, Item::Notice(x) if x.contains("next"))));
    // the first ends: its answer goes to the first, and the second task starts for the second
    idle(&mut app, &mine);
    app.state.thread_mut(&mine).unwrap().items.push(Item::Agent("Answer one.".into()));
    app.finish_bot_turn(&mine, End::Finished);
    assert!(matches!(app.state.thread(&first).unwrap().items.last(), Some(Item::Agent(x)) if x.contains("Answer one.")));
    assert!(!app.state.thread(&second).unwrap().items.iter().any(|i| matches!(i, Item::Agent(x) if x.contains("Answer one."))), "not crossed");
    assert_eq!(app.state.thread(&mine).unwrap().serves.as_deref(), Some(second.as_str()));
    assert!(app.state.thread(&mine).unwrap().items.iter().rev().find_map(|i| if let Item::User(x) = i { Some(x.clone()) } else { None }).unwrap().contains("task two"));
    assert!(app.missions.is_empty());
    idle(&mut app, &mine);
    app.state.thread_mut(&mine).unwrap().items.push(Item::Agent("Answer two.".into()));
    app.finish_bot_turn(&mine, End::Finished);
    assert!(matches!(app.state.thread(&second).unwrap().items.last(), Some(Item::Agent(x)) if x.contains("Answer two.")));
    assert!(!app.state.thread(&first).unwrap().items.iter().any(|i| matches!(i, Item::Agent(x) if x.contains("Answer two."))));
    let _ = bot;
}

#[test]
fn the_answer_waits_while_what_the_bot_started_is_still_out_and_failures_go_to_the_user() {
    use super::bot_report::End;
    let (mut app, _ctx, source) = chat_app(1, false);
    app.state.projects.push(crate::model::Project { id: "p".into(), name: "Shop".into(), path: "/tmp".into(), extra: vec![], pinned: false });
    let (_, mine) = bot_on_a_task(&mut app, &source, "@CodeHelper pull main");
    idle(&mut app, &mine);
    let sent = app.run_agent_op(&mine, "send_message", &serde_json::json!({"text": "git pull", "project": "Shop"})).unwrap();
    let target = sent["id"].as_str().unwrap().to_string();
    idle(&mut app, &mine);
    app.state.thread_mut(&mine).unwrap().items.push(Item::Agent("Asking the project.".into()));
    app.finish_bot_turn(&mine, End::Finished);
    assert!(!app.state.thread(&source).unwrap().items.iter().any(|i| matches!(i, Item::Agent(x) if x.contains("Asking the project."))), "not yet: what it started is still out");
    assert_eq!(app.state.thread(&mine).unwrap().serves.as_deref(), Some(source.as_str()));
    // the project's turn ends, the bot is told, answers, and only then does the user get the answer
    idle(&mut app, &target);
    app.state.thread_mut(&target).unwrap().items.push(Item::Agent("Up to date.".into()));
    app.report_to_bot(&target);
    app.state.thread_mut(&mine).unwrap().items.push(Item::Agent("The project is up to date.".into()));
    idle(&mut app, &mine);
    app.finish_bot_turn(&mine, End::Finished);
    assert!(matches!(app.state.thread(&source).unwrap().items.last(), Some(Item::Agent(x)) if x.contains("The project is up to date.")));
    // a task that failed is handed to the user, and a stopped one says nothing
    let (mut app, _ctx, source) = chat_app(1, false);
    let (_, mine) = bot_on_a_task(&mut app, &source, "@CodeHelper try");
    idle(&mut app, &mine);
    app.finish_bot_turn(&mine, End::Failed);
    assert!(matches!(app.state.thread(&source).unwrap().items.last(), Some(Item::Agent(x)) if x.contains("❓")));
    let (mut app, _ctx, source) = chat_app(1, false);
    let (_, mine) = bot_on_a_task(&mut app, &source, "@CodeHelper try");
    idle(&mut app, &mine);
    let before = app.state.thread(&source).unwrap().items.len();
    app.finish_bot_turn(&mine, End::Stopped);
    assert_eq!(app.state.thread(&source).unwrap().items.len(), before);
}

#[test]
fn platform_connections_come_with_their_address_and_token_and_are_connected_to_directly() {
    use crate::account::Preset;
    let (mut app, _, _, _) = account_app();
    app.account.pretend_signed_in("Jack", None);
    app.account.pretend_platform("https://platform.example");
    // one that an earlier version made: through the platform's relay, with this sign-in's token
    app.state.connections.push(crate::model::Connection { id: "old".into(), name: "Codex".into(), address: "wss://platform.example/ws/preset/7".into(), token: "v9p_signin".into(), agent: String::new(), preset: Some(7) });
    app.state.connections.push(crate::model::Connection { id: "mine".into(), name: "Mine".into(), address: "10.0.0.5:9765".into(), token: "mine-token".into(), agent: String::new(), preset: None });
    app.state.connections.push(crate::model::Connection { id: "gone".into(), name: "Taken away".into(), address: "x:1".into(), token: "t".into(), agent: String::new(), preset: Some(9) });

    app.account.pretend_presets(vec![Preset { id: 7, name: "Codex".into(), agent: "Codex".into(), address: "47.84.90.121:9765".into(), token: "proxy-secret".into() }]);
    app.sync_presets();
    let codex = app.state.connections.iter().find(|c| c.id == "old").unwrap();
    assert_eq!((codex.address.as_str(), codex.token.as_str(), codex.agent.as_str()), ("47.84.90.121:9765", "proxy-secret", "Codex"), "the proxy itself, not the relay");
    assert!(app.state.connections.iter().any(|c| c.id == "mine" && c.token == "mine-token"), "the user's own are left alone");
    assert!(!app.state.connections.iter().any(|c| c.id == "gone"), "one the platform no longer gives is removed");

    // a platform that does not send addresses (not updated) keeps the relay working
    let old_platform = Preset { id: 7, name: "Codex".into(), agent: String::new(), address: String::new(), token: String::new() };
    let (address, token) = app.account.endpoint(&old_platform).unwrap();
    assert_eq!(address, "wss://platform.example/ws/preset/7");
    assert_eq!(token, app.account.relay(7).unwrap().1);
}

#[test]
fn an_agent_manages_threads_projects_and_bots_like_the_user_and_confirms_what_cannot_be_undone() {
    use serde_json::json;
    let (mut app, _ctx, me) = chat_app(2, false);
    let other = app.state.new_thread("c", None);
    // a project: added, renamed, pinned
    let added = app.run_agent_op(&me, "add_project", &json!({"path": "/tmp/agent-made/", "name": "Made"})).unwrap();
    let pid = added["id"].as_str().unwrap().to_string();
    assert_eq!(app.state.project(&pid).unwrap().path, "/tmp/agent-made");
    assert!(app.run_agent_op(&me, "add_project", &json!({"path": "/tmp/agent-made"})).is_err(), "not twice");
    assert!(app.run_agent_op(&me, "add_project", &json!({"path": "relative/dir"})).is_err());
    app.run_agent_op(&me, "update_project", &json!({"id": "made", "name": "Renamed", "pinned": true})).unwrap();
    assert!(app.state.project(&pid).is_some_and(|p| p.name == "Renamed" && p.pinned));
    // a thread: renamed; deleting needs the confirmation, and never the one it works in
    app.run_agent_op(&me, "rename_thread", &json!({"id": other, "title": "Fresh title\nsecond line"})).unwrap();
    assert_eq!(app.state.thread(&other).unwrap().title, "Fresh title");
    assert!(app.run_agent_op(&me, "delete_thread", &json!({"id": other})).unwrap_err().contains("confirm"));
    assert!(app.state.thread(&other).is_some());
    assert!(app.run_agent_op(&me, "delete_thread", &json!({"id": me, "confirm": true})).is_err());
    app.run_agent_op(&me, "delete_thread", &json!({"id": other, "confirm": true})).unwrap();
    assert!(app.state.thread(&other).is_none());
    assert!(app.run_agent_op(&me, "remove_project", &json!({"id": pid})).unwrap_err().contains("confirm"));
    app.run_agent_op(&me, "remove_project", &json!({"id": pid, "confirm": true})).unwrap();
    assert!(app.state.project(&pid).is_none());
    // bots: created, found by @mention, changed, refused when the name is taken, deleted with confirmation
    let made = app.run_agent_op(&me, "create_bot", &json!({"name": "Night Owl", "instructions": "Review code at night.", "avatar": 3})).unwrap();
    assert_eq!(made["mention"], "@NightOwl");
    assert!(app.run_agent_op(&me, "create_bot", &json!({"name": "night owl", "instructions": "x"})).is_err());
    assert!(app.run_agent_op(&me, "create_bot", &json!({"name": "Bad", "instructions": "x", "avatar": 99})).is_err());
    assert!(app.run_agent_op(&me, "create_bot", &json!({"name": "NoRole"})).is_err());
    assert_eq!(app.state.bot.profiles.len(), 1, "failed attempts leave nothing behind");
    app.run_agent_op(&me, "update_bot", &json!({"id": "@nightowl", "instructions": "Review at dawn.", "avatar": 5})).unwrap();
    let listed = app.run_agent_op(&me, "list_bots", &json!({})).unwrap();
    assert_eq!(listed["bots"][0]["instructions"], "Review at dawn.");
    assert_eq!(listed["bots"][0]["avatar"], 5);
    assert_eq!(app.state.selected.as_deref(), Some(me.as_str()), "the conversation on screen stays");
    assert!(app.run_agent_op(&me, "delete_bot", &json!({"id": "Night Owl"})).unwrap_err().contains("confirm"));
    app.run_agent_op(&me, "delete_bot", &json!({"id": "Night Owl", "confirm": true})).unwrap();
    assert!(app.state.bot.profiles.is_empty());
}

#[test]
fn an_agent_types_into_and_reads_the_terminal_and_runs_git_on_its_project() {
    use serde_json::json;
    let (mut app, _ctx, me) = chat_app(1, false);
    // no running agent, no shell
    assert!(app.run_agent_op(&me, "terminal_list", &json!({})).is_err());
    app.state.thread_mut(&me).unwrap().live = true;
    let term = crate::model::Terminal::new("t1".into(), 24, 80);
    term.feed(b"hello from the shell\r\n$ ");
    let t = app.state.thread_mut(&me).unwrap();
    t.terminals.push(term);
    t.active_term = Some("t1".into());
    let listed = app.run_agent_op(&me, "terminal_list", &json!({})).unwrap();
    assert_eq!(listed["terminals"][0]["id"], "t1");
    let read = app.run_agent_op(&me, "terminal_read", &json!({})).unwrap();
    assert!(read["screen"].as_str().unwrap().contains("hello from the shell"));
    assert!(app.run_agent_op(&me, "terminal_send", &json!({})).is_err(), "nothing to type");
    assert!(app.run_agent_op(&me, "terminal_send", &json!({"key": "f13"})).is_err());
    assert!(app.run_agent_op(&me, "terminal_send", &json!({"text": "ls", "term": "nope"})).is_err());
    app.run_agent_op(&me, "terminal_send", &json!({"text": "ls"})).unwrap();
    app.run_agent_op(&me, "terminal_send", &json!({"key": "ctrl-c"})).unwrap();
    app.run_agent_op(&me, "terminal_close", &json!({"term": "t1"})).unwrap();
    assert!(app.state.thread(&me).unwrap().terminals.is_empty());
    // git: needs a project; then it works on that folder
    assert!(app.run_agent_op(&me, "git_status", &json!({})).is_err());
    let dir = std::env::temp_dir().join(format!("v9-agent-proj-{}", crate::model::new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    let made = app.run_agent_op(&me, "add_project", &json!({"path": dir.to_string_lossy(), "name": "G"})).unwrap();
    std::fs::write(dir.join("f.txt"), "x\n").unwrap();
    let s = app.run_agent_op(&me, "git_status", &json!({"project": "g"})).unwrap();
    assert_eq!(s["files"][0]["path"], "f.txt");
    app.run_agent_op(&me, "git_stage", &json!({"project": made["id"], "paths": ["f.txt"]})).unwrap();
    assert_eq!(app.run_agent_op(&me, "git_status", &json!({"project": "G"})).unwrap()["files"][0]["staged"], "A");
    let _ = std::fs::remove_dir_all(&dir);
    // team issues: refused without a sign-in, and with a wrong kind
    assert!(app.run_agent_op(&me, "create_issue", &json!({"project": 1, "title": "t"})).is_err());
    assert!(app.run_agent_op(&me, "todo_issue", &json!({"id": 1})).is_err());
}

#[test]
fn a_resident_bot_listens_in_after_a_turn_and_chimes_in_only_when_it_has_something_to_say() {
    use super::bot_report::End;
    use serde_json::json;
    let (mut app, _ctx, source) = chat_app(1, false);
    app.state.bot.profiles.push(crate::model::Bot { name: "Code Helper".into(), instructions: "review".into(), ..Default::default() });
    let bot = app.state.bot.profiles[0].id.clone();
    // made a resident through the app op, and shown among the participants without having said anything
    app.run_agent_op(&source, "join_thread", &json!({"id": source, "bot": "@CodeHelper"})).unwrap();
    assert_eq!(app.state.bot_participants(&source).len(), 1);
    // a turn ends: the bot is shown the conversation, as a listening task for it
    app.watch_by_residents(&source, End::Finished);
    let mine = app.state.bot_thread(&bot).expect("the bot got a conversation of its own");
    let t = app.state.thread(&mine).unwrap();
    assert_eq!(t.serves.as_deref(), Some(source.as_str()));
    assert!(t.watching);
    assert!(matches!(t.items.iter().rev().find(|i| matches!(i, Item::User(_))), Some(Item::User(x)) if x.contains("listening in") && x.contains("PASS") && x.contains("question 0")));
    // it has nothing to add: nothing appears, and no trace of the task is left
    idle(&mut app, &mine);
    app.state.thread_mut(&mine).unwrap().items.push(Item::Agent("PASS".into()));
    let before = app.state.thread(&source).unwrap().items.len();
    app.finish_bot_turn(&mine, End::Finished);
    assert_eq!(app.state.thread(&source).unwrap().items.len(), before);
    assert!(!app.state.thread(&mine).unwrap().watching && app.state.thread(&mine).unwrap().serves.is_none());
    // right away again: the bot waits between two turns
    app.watch_by_residents(&source, End::Finished);
    assert!(app.state.thread(&mine).unwrap().serves.is_none(), "cool-down");
    app.watch_at.clear();
    // it has something to say: that is put into the conversation under its name
    app.watch_by_residents(&source, End::Finished);
    idle(&mut app, &mine);
    app.state.thread_mut(&mine).unwrap().items.push(Item::Agent("The cache key ignores the user id.".into()));
    app.finish_bot_turn(&mine, End::Finished);
    let t = app.state.thread(&source).unwrap();
    assert!(matches!(t.items.last(), Some(Item::Agent(x)) if x == "**Code Helper**\n\nThe cache key ignores the user id."));
    // two bot messages in a row, nobody writing in between: no more listening, until a person writes
    app.watch_at.clear();
    app.state.thread_mut(&source).unwrap().items.push(Item::Agent("**Code Helper**\n\nAnd another thing.".into()));
    idle(&mut app, &mine);
    app.watch_by_residents(&source, End::Finished);
    assert!(app.state.thread(&mine).unwrap().serves.is_none(), "bots do not talk among themselves");
    // a stopped or failed turn is not listened to; a bot that is named with an @ is answered by the @ already
    app.state.thread_mut(&source).unwrap().items.push(Item::User("@CodeHelper take a look".into()));
    app.watch_by_residents(&source, End::Failed);
    app.watch_by_residents(&source, End::Finished);
    assert!(app.state.thread(&mine).unwrap().serves.is_none());
    // a failure of a listening task is silent
    app.state.thread_mut(&source).unwrap().items.push(Item::User("thanks".into()));
    app.watch_by_residents(&source, End::Finished);
    idle(&mut app, &mine);
    let before = app.state.thread(&source).unwrap().items.len();
    app.finish_bot_turn(&mine, End::Failed);
    assert_eq!(app.state.thread(&source).unwrap().items.len(), before);
    // and it can leave
    app.run_agent_op(&source, "leave_thread", &json!({"id": source, "bot": "Code Helper"})).unwrap();
    assert!(app.state.thread(&source).unwrap().residents.is_empty());
}

#[test]
fn an_agent_finds_a_person_by_a_name_the_user_noted() {
    use serde_json::json;
    let (mut app, _ctx, me) = chat_app(1, false);
    for (id, name) in [(7u64, "张鹏飞"), (8, "Alice")] {
        app.direct.contacts.push(super::direct::Contact { id, name: name.into(), picture: None, preview: String::new(), at: 0, unread: 0 });
    }
    // nobody is called Z.pefei yet: it says so, and what it looked in
    let none = app.run_agent_op(&me, "find_person", &json!({"query": "Z.pefei"})).unwrap();
    assert!(none["matches"].as_array().unwrap().is_empty());
    assert!(none["searched"].as_str().unwrap().contains("2 people") && none["not_searched"].as_str().unwrap().contains("DingTalk"));
    // the user says who it is: noted, and found from then on, also by what is in the query
    app.run_agent_op(&me, "set_person_note", &json!({"user": 7, "remark": "鹏飞", "aliases": ["Z.pefei", " z.pefei ", "老张"]})).unwrap();
    let found = app.run_agent_op(&me, "find_person", &json!({"query": "Z.pefei"})).unwrap();
    assert_eq!(found["matches"][0]["id"], 7);
    assert_eq!(found["matches"][0]["matched"], "alias");
    assert_eq!(found["matches"][0]["aliases"], json!(["Z.pefei", "老张"]), "no duplicate");
    assert_eq!(found["matches"][0]["can_chat"], true);
    assert_eq!(app.run_agent_op(&me, "find_person", &json!({"query": "alice"})).unwrap()["matches"][0]["id"], 8);
    // a person who is not in the book cannot be noted; an empty note takes it away
    assert!(app.run_agent_op(&me, "set_person_note", &json!({"user": 99, "remark": "x"})).is_err());
    assert!(app.run_agent_op(&me, "set_person_note", &json!({"user": 7})).is_err());
    app.run_agent_op(&me, "set_person_note", &json!({"user": 7, "remark": "", "aliases": []})).unwrap();
    assert!(app.state.contact_notes.is_empty());
}

#[test]
fn the_address_book_lives_in_the_team_sidebar_and_a_project_picked_there_replaces_it() {
    let (mut app, ctx, mut frame, _) = account_app();
    app.sidebar_open = true;
    app.teams.open = true;
    app.contacts_open = true;
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    assert!(app.contacts_open, "open next to the team sidebar");
    // a project is picked in the sidebar: it is the main view now
    app.teams.pick_project_for_test(2);
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    assert!(!app.contacts_open);
    // leaving the teams takes the book away too
    app.teams.close_project();
    app.contacts_open = true;
    app.teams.open = false;
    draw_frame(&mut app, &ctx, &mut frame, vec![]);
    assert!(!app.contacts_open);
}
