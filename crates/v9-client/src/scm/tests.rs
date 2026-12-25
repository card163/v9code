//! Tests for source control (they run real `git` in temporary folders).

use super::*;

#[test]
fn decorations_colour_files_and_bubble_to_folders() {
    let ch = |path: &str, x, y| Change { path: path.into(), x, y };
    let root = Path::new("/r");
    let d = Decos::build(root, &[ch("src/a.rs", ' ', 'M'), ch("src/deep/b.rs", '?', '?'), ch("gone/c.rs", ' ', 'D'), ch("src/x.rs", 'U', 'U')], &["target/".into(), "log.txt".into()]);
    assert_eq!(d.get(Path::new("/r/src/a.rs"), false), Some((Deco::Modified, Some('M'))));
    assert_eq!(d.get(Path::new("/r/src/deep"), true), Some((Deco::Untracked, None)));
    // the conflict outranks the modification inside `src`
    assert_eq!(d.get(Path::new("/r/src"), true), Some((Deco::Conflict, None)));
    // a deleted file does not mark its folder
    assert_eq!(d.get(Path::new("/r/gone"), true), None);
    assert_eq!(d.get(Path::new("/r/target/debug/x"), false), Some((Deco::Ignored, None)));
    assert_eq!(d.get(Path::new("/r/log.txt"), false), Some((Deco::Ignored, None)));
    assert_eq!(d.get(Path::new("/r/clean.rs"), false), None);
}

#[test]
fn status_gives_branch_counts_and_changes() {
    let out = "## main...origin/main [ahead 2, behind 1]\0 M src/a.rs\0A  b.rs\0R  new.rs\0old.rs\0?? c.txt\0UU d.txt\0";
    let (branch, upstream, ahead, behind, changes) = parse_status(out);
    assert_eq!((branch.as_str(), upstream, ahead, behind), ("main", true, 2, 1));
    assert_eq!(changes.len(), 5);
    assert!(changes[0].unstaged() && !changes[0].staged());
    assert!(changes[1].staged() && !changes[1].unstaged());
    assert_eq!(changes[2].path, "new.rs");
    assert!(changes[3].untracked() && changes[3].unstaged());
    assert!(changes[4].conflicted() && !changes[4].staged() && !changes[4].unstaged());
}

#[test]
fn a_repository_without_commits_or_upstream() {
    let (branch, upstream, ..) = parse_status("## No commits yet on main\0?? x\0");
    assert_eq!((branch.as_str(), upstream), ("main", false));
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("v9scm-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn ready(dir: &Path) -> RepoView {
    let mut v = RepoView::new(0, dir.to_path_buf());
    v.init();
    let _ = git(dir, &["config", "user.email", "t@example.com"]);
    let _ = git(dir, &["config", "user.name", "T"]);
    v.load();
    v
}

fn commit_all(v: &mut RepoView, msg: &str) {
    v.message = msg.into();
    v.commit(CommitMode::Commit);
    assert!(v.notice.is_none(), "{:?}", v.notice);
    v.load();
}

#[test]
fn amend_keeps_the_message_and_includes_only_staged_changes() {
    let dir = temp("amend");
    std::fs::write(dir.join("a.txt"), "first\n").unwrap();
    std::fs::write(dir.join("b.txt"), "first\n").unwrap();
    let mut v = ready(&dir);
    commit_all(&mut v, "first");
    std::fs::write(dir.join("a.txt"), "staged\n").unwrap();
    std::fs::write(dir.join("b.txt"), "unstaged\n").unwrap();
    v.act(&["add", "--", "a.txt"]);
    v.load();

    v.commit(CommitMode::Amend);
    assert!(v.notice.is_none(), "{:?}", v.notice);
    v.load();
    assert_eq!(v.log.len(), 1);
    assert_eq!(v.log[0].subject, "first");
    assert_eq!(git(&dir, &["show", "HEAD:a.txt"]).unwrap(), "staged\n");
    assert_eq!(git(&dir, &["show", "HEAD:b.txt"]).unwrap(), "first\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sidebar_renders_change_guides_and_opens_commit_options_from_the_arrow() {
    let mut v = RepoView::new(0, PathBuf::new());
    v.repo = Repo::Found(Box::new(Info {
        branch: "main".into(),
        has_commits: true,
        has_remote: true,
        changes: vec![
            Change { path: "staged.txt".into(), x: 'M', y: ' ' },
            Change { path: "first.txt".into(), x: ' ', y: 'M' },
            Change { path: "second.txt".into(), x: ' ', y: 'M' },
        ],
        ..Info::default()
    }));
    v.message = "changes".into();
    let p = crate::theme::palette(true);
    let ctx = egui::Context::default();
    crate::ui::install_fonts(&ctx);
    let frame = |v: &mut RepoView, events| {
        let mut width = 0.0;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 600.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                width = ui.available_width();
                v.body(ui, &p, false);
            });
        });
        out.textures_delta.clear();
        (out.shapes, width)
    };
    let guides = |shapes: &[egui::epaint::ClippedShape]| {
        shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::LineSegment { points, stroke } if stroke.color == p.weak.gamma_multiply(0.35) => Some(*points),
            _ => None,
        }).collect::<Vec<_>>()
    };

    let (shapes, width) = frame(&mut v, vec![]);
    let button = shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Rect(r) if r.fill == p.accent && r.rect.height() == 32.0 => Some(r.rect),
        _ => None,
    }).expect("full-width commit button");
    assert_eq!(button.width(), width);
    let segments = guides(&shapes);
    assert_eq!(segments.len(), 3);
    assert!(segments[0][1].y < segments[1][0].y);
    assert_eq!(segments[1][1], segments[2][0]);
    v.changes_open = false;
    assert_eq!(guides(&frame(&mut v, vec![]).0).len(), 1);

    let pos = egui::pos2(button.right() - 14.0, button.center().y);
    for pressed in [true, false] {
        frame(&mut v, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }]);
    }
    let (shapes, _) = frame(&mut v, vec![]);
    for label in ["Commit (Amend)", "Commit and Push", "Commit and Sync"] {
        assert!(shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == tr(label))), "{label}");
    }
    assert_eq!(v.message, "changes");
    assert!(v.notice.is_none());
}

#[test]
fn commit_and_push_sets_up_the_only_remote() {
    let base = temp("commit-push");
    let remote = base.join("remote.git");
    let local = base.join("local");
    std::fs::create_dir(&remote).unwrap();
    std::fs::create_dir(&local).unwrap();
    git(&remote, &["init", "--bare", "-b", "main"]).unwrap();
    let mut v = ready(&local);
    v.act(&["remote", "add", "upstream", remote.to_str().unwrap()]);
    std::fs::write(local.join("file.txt"), "content\n").unwrap();
    v.load();

    v.message = "publish this change".into();
    v.commit(CommitMode::Push);
    let job = v.job.take().expect("push started after commit");
    assert!(job.rx.recv_timeout(Duration::from_secs(10)).unwrap().is_ok());
    assert!(v.message.is_empty());
    assert_eq!(git(&remote, &["log", "-1", "--format=%s"]).unwrap().trim(), "publish this change");
    v.load();
    assert!(v.info().unwrap().upstream);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn init_stage_commit_and_see_the_log() {
    let dir = temp("basic");
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    let mut v = RepoView::new(0, dir.clone());
    v.load();
    assert_eq!(v.repo, Repo::NoRepo);
    let mut v = ready(&dir);
    assert!(v.info().unwrap().changes[0].untracked());
    commit_all(&mut v, "first");
    assert_eq!(v.log.len(), 1);
    std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
    v.load();
    let c = v.info().unwrap().changes[0].clone();
    v.select(&c, false);
    assert!(v.diff.as_ref().unwrap().lines.iter().any(|(k, l)| *k == Kind::Add && l == "two"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn branches_switch_and_a_merge_conflict_is_settled() {
    let dir = temp("merge");
    std::fs::write(dir.join("a.txt"), "base\n").unwrap();
    let mut v = ready(&dir);
    commit_all(&mut v, "base");
    let main = v.info().unwrap().branch.clone();
    v.act(&["checkout", "-b", "side"]);
    std::fs::write(dir.join("a.txt"), "side\n").unwrap();
    commit_all(&mut v, "side change");
    v.act(&["checkout", &main]);
    std::fs::write(dir.join("a.txt"), "main\n").unwrap();
    commit_all(&mut v, "main change");
    assert_eq!(v.info().unwrap().branches.len(), 2);
    v.act(&["merge", "--no-edit", "side"]);
    v.load();
    let info = v.info().unwrap().clone();
    assert!(info.merging);
    let c = info.changes.iter().find(|c| c.conflicted()).unwrap().clone();
    v.select(&c, false);
    assert!(v.diff.as_ref().unwrap().lines.iter().any(|(k, _)| *k == Kind::Hunk));
    // committing is refused until it is settled
    v.message = "merge".into();
    v.commit(CommitMode::Commit);
    assert!(v.notice.is_some());
    v.act(&["checkout", "--theirs", "--", "a.txt"]);
    v.act(&["add", "--", "a.txt"]);
    v.load();
    commit_all(&mut v, "merge");
    assert!(!v.info().unwrap().merging);
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "side\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn deleting_a_branch_asks_again_when_it_is_not_merged() {
    let dir = temp("delete");
    std::fs::write(dir.join("a.txt"), "base\n").unwrap();
    let mut v = ready(&dir);
    commit_all(&mut v, "base");
    let main = v.info().unwrap().branch.clone();
    v.act(&["checkout", "-b", "side"]);
    std::fs::write(dir.join("a.txt"), "side\n").unwrap();
    commit_all(&mut v, "side");
    v.act(&["checkout", &main]);
    v.load();
    v.act(&["branch", "-d", "side"]);
    assert!(v.notice.as_deref().is_some_and(|n| n.contains("not fully merged")), "{:?}", v.notice);
    v.act(&["branch", "-D", "side"]);
    v.load();
    assert_eq!(v.info().unwrap().branches, vec![main]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sync_merges_a_diverged_branch_and_stops_on_conflict() {
    let base = temp("sync");
    let remote = base.join("remote.git");
    let (a, b) = (base.join("a"), base.join("b"));
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "--bare", "-b", "main"]).unwrap();
    std::fs::create_dir_all(&a).unwrap();
    std::fs::write(a.join("f.txt"), "base\n").unwrap();
    let mut va = ready(&a);
    commit_all(&mut va, "base");
    va.act(&["remote", "add", "origin", remote.to_str().unwrap()]);
    va.act(&["push", "-u", "origin", "HEAD"]);
    git(&base, &["clone", remote.to_str().unwrap(), "b"]).unwrap();
    let _ = git(&b, &["config", "user.email", "t@example.com"]);
    let _ = git(&b, &["config", "user.name", "T"]);
    // b changes the same line and pushes; a changes it too, locally
    std::fs::write(b.join("f.txt"), "from b\n").unwrap();
    git(&b, &["commit", "-am", "b"]).unwrap();
    git(&b, &["push"]).unwrap();
    std::fs::write(a.join("f.txt"), "from a\n").unwrap();
    va.load();
    va.message = "a".into();
    va.commit(CommitMode::Sync);
    assert!(va.job.is_some(), "{:?}", va.notice);
    while va.job.is_some() {
        std::thread::sleep(Duration::from_millis(50));
        let r = va.job.as_ref().unwrap().rx.try_recv();
        if let Ok(r) = r {
            va.notice = r.err();
            va.job = None;
        }
    }
    assert!(va.notice.as_deref().is_some_and(|n| n.contains("conflicts")), "{:?}", va.notice);
    va.load();
    assert!(va.info().unwrap().merging);
    assert_eq!(va.log[0].subject, "a");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn stash_puts_changes_aside_and_pop_brings_them_back() {
    let dir = temp("stash");
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    let mut v = ready(&dir);
    commit_all(&mut v, "base");
    std::fs::write(dir.join("a.txt"), "two\n").unwrap();
    std::fs::write(dir.join("new.txt"), "n\n").unwrap();
    v.message = "wip".into();
    v.load();
    v.stash();
    assert!(v.notice.is_none(), "{:?}", v.notice);
    v.load();
    assert!(v.info().unwrap().changes.is_empty());
    assert_eq!(v.info().unwrap().stashes.len(), 1);
    v.act(&["stash", "pop", "stash@{0}"]);
    v.load();
    assert!(v.info().unwrap().stashes.is_empty());
    assert_eq!(v.info().unwrap().changes.len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_badge_counts_changed_files_once_per_repository() {
    let dir = temp("badge");
    let v = ready(&dir);
    let _ = v;
    assert_eq!(count_changes(std::slice::from_ref(&dir)), 0);
    std::fs::write(dir.join("a.txt"), "a").unwrap();
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub/b.txt"), "b").unwrap();
    // two folders of one repository are one repository
    assert_eq!(count_changes(&[dir.clone(), dir.join("sub")]), 2);
    // a folder that is no repository has no changes
    let none = temp("badge-none");
    assert_eq!(count_changes(&[none]), 0);
}
