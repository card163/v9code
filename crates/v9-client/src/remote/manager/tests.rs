use std::time::{Duration, Instant};

use super::*;
use crate::model::{Connection, Item, Project, RemoteRef};
use crate::remote::tests::{relay, Relay};

fn link(relay: &Relay, id: &str, name: &str, me: &Identity) -> Link {
    Link { base: relay.base.clone(), token: format!("tok-{id}"), me: me.clone(), device: id.into(), name: name.into(), repaint: Arc::new(|| {}) }
}

fn thread(id: &str, title: &str, items: Vec<Item>) -> Thread {
    let mut t = Thread::default();
    (t.id, t.title, t.connection, t.items) = (id.into(), title.into(), "c".into(), items);
    t
}

/// The controlled computer's state: two conversations, a start page, a project, a connection.
fn host_state() -> State {
    let mut s = State::default();
    s.connections.push(Connection { id: "c".into(), name: "Claude".into(), address: "h:1".into(), token: "t".into(), agent: String::new(), preset: None });
    s.projects.push(Project { id: "p".into(), name: "api".into(), path: "/work/api".into(), pinned: false, ..Default::default() });
    let mut first = thread("t1", "Fix the cache", vec![Item::User("fix it".into()), Item::Agent("on it".into())]);
    first.project = Some("p".into());
    first.live = true;
    let mut second = thread("t2", "Write docs", vec![Item::User("docs".into())]);
    second.busy = true;
    let mut start = thread("t3", "", vec![]);
    start.start = true;
    s.threads = vec![first, second, start];
    s
}

struct Pair {
    host: Manager,
    viewer: Manager,
    host_state: State,
    viewer_state: State,
}

/// A controlling window (`viewer_state`) and a controlled one (`host_state`), connected through a relay.
fn pair() -> (Relay, Pair) {
    let relay = relay();
    let (a, b) = (Identity::generate(), Identity::generate());
    let (view_link, host_link) = (link(&relay, "dev-a", "MacBook", &a), link(&relay, "dev-b", "Office PC", &b));
    let mut viewer_state = State::default();
    viewer_state.threads.push(thread("mine", "My own thread", vec![Item::User("local".into())]));
    viewer_state.selected = Some("mine".into());
    let mut p = Pair { host: Manager::default(), viewer: Manager::default(), host_state: host_state(), viewer_state };
    p.viewer.open_viewer(&view_link, Peer { id: "dev-b".into(), name: "Office PC".into(), key: b.public_bytes() }, "t1", &mut p.viewer_state).unwrap();
    p.host.open_host(&host_link, Peer { id: "dev-a".into(), name: "MacBook".into(), key: a.public_bytes() }, "t1");
    (relay, p)
}

impl Pair {
    /// One frame of each window; the commands the host would carry out.
    fn tick(&mut self) -> Vec<HostCmd> {
        self.viewer.tick_viewers(&mut self.viewer_state);
        let cmds = self.host.tick_hosts(&self.host_state, None);
        std::thread::sleep(Duration::from_millis(4));
        cmds
    }

    /// Ticks until `done`; every command seen on the way is returned.
    fn until(&mut self, what: &str, mut done: impl FnMut(&Pair) -> bool) -> Vec<HostCmd> {
        let mut all = Vec::new();
        let limit = Instant::now() + Duration::from_secs(8);
        while !done(self) {
            assert!(Instant::now() < limit, "timed out waiting for: {what}");
            all.extend(self.tick());
        }
        all
    }

    fn mirror(&self, thread: &str) -> Option<&Thread> {
        self.viewer_state.thread(&mirror_id("dev-b", thread))
    }
}

#[test]
fn the_viewer_lists_the_hosts_own_threads_as_copies() {
    let (_relay, mut p) = pair();
    p.until("the copies", |p| p.mirror("t1").is_some() && p.mirror("t2").is_some());
    assert_eq!(p.viewer.viewers()[0].status, Status::Live);
    assert_eq!(p.host.hosts()[0].status, Status::Live);

    let first = p.mirror("t1").unwrap();
    assert_eq!(first.title, "Fix the cache");
    assert_eq!(first.remote, Some(RemoteRef { device: "dev-b".into(), thread: "t1".into(), view: first.remote.clone().unwrap().view }));
    assert!(first.live && !first.busy, "a copy counts as open: the window sends to it, the host decides");
    assert!(p.mirror("t2").unwrap().busy, "the host's turn is shown as running");
    assert!(p.mirror("t3").is_none(), "the host's start page is not a conversation");
    assert!(p.viewer_state.thread("mine").is_some_and(|t| t.remote.is_none()), "this window's own thread is untouched");
    assert_eq!(p.viewer_state.selected.as_deref(), Some("mine"));
    // the order the window lists them in: newest last
    let order: Vec<&str> = p.viewer_state.threads.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(order, vec!["mine", "remote:dev-b:t1", "remote:dev-b:t2"]);
}

#[test]
fn copies_are_never_written_to_the_state_file() {
    let (_relay, mut p) = pair();
    p.until("the copies", |p| p.mirror("t1").is_some());
    let saved = serde_json::to_string(&p.viewer_state).unwrap();
    assert!(!saved.contains("remote:dev-b") && !saved.contains("Fix the cache"), "{saved}");
    assert!(saved.contains("My own thread"));
    let back: State = serde_json::from_str(&saved).unwrap();
    assert!(back.threads.iter().all(|t| t.remote.is_none()));
}

#[test]
fn the_conversation_on_screen_is_streamed_and_kept_up_to_date() {
    let (_relay, mut p) = pair();
    p.until("the copies", |p| p.mirror("t1").is_some());
    assert!(p.mirror("t1").unwrap().items.is_empty(), "nothing is streamed until it is on screen");

    p.viewer_state.selected = Some(mirror_id("dev-b", "t1"));
    p.until("the conversation", |p| p.mirror("t1").is_some_and(|t| t.items.len() == 2));
    assert_eq!(p.mirror("t1").unwrap().items, p.host_state.thread("t1").unwrap().items);
    assert!(p.mirror("t2").unwrap().items.is_empty(), "only the one on screen");

    // the agent keeps talking on the host
    p.host_state.thread_mut("t1").unwrap().items[1] = Item::Agent("on it, and done".into());
    p.host_state.thread_mut("t1").unwrap().items.push(Item::Notice("finished".into()));
    p.until("the update", |p| p.mirror("t1").is_some_and(|t| t.items.len() == 3));
    assert_eq!(p.mirror("t1").unwrap().items, p.host_state.thread("t1").unwrap().items);

    // a turn ends and a title changes: the list follows
    {
        let t = p.host_state.thread_mut("t2").unwrap();
        t.busy = false;
        t.title = "Docs written".into();
    }
    p.until("the list", |p| p.mirror("t2").is_some_and(|t| !t.busy && t.title == "Docs written"));

    // looking at another thread moves the stream
    p.viewer_state.selected = Some(mirror_id("dev-b", "t2"));
    p.until("the other", |p| p.mirror("t2").is_some_and(|t| !t.items.is_empty()));
}

#[test]
fn attachments_cross_the_encrypted_channel_in_multiple_frames() {
    use crate::remote::attachments::{Attachment, receive};
    let (_relay, mut p) = pair();
    p.until("the copies", |p| p.mirror("t1").is_some());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sample.bin");
    let bytes = vec![123u8; 150_000];
    std::fs::write(&file, &bytes).unwrap();
    let png = crate::attach::encode(&eframe::egui::ColorImage::filled([3, 2], eframe::egui::Color32::RED)).unwrap();
    let items = vec![Attachment::file(&file).unwrap(), Attachment::image(png.image.data)];
    p.viewer.send_attached(&mirror_id("dev-b", "t1"), String::new(), items).unwrap();
    for _ in 0..100 {
        for cmd in p.tick() {
            if let HostCmd::Attached { thread, text, items } = cmd {
                assert_eq!(thread, "t1");
                assert!(text.is_empty());
                let r = receive(items).unwrap();
                assert_eq!(std::fs::read(&r.files[0]).unwrap(), bytes);
                assert_eq!(crate::attach::decode_file(&r.images[0]).unwrap().size, [3, 2]);
                return;
            }
        }
    }
    panic!("missing attachments");
}

#[test]
fn what_the_user_does_in_a_copy_reaches_the_host_as_commands() {
    let (_relay, mut p) = pair();
    p.until("the copies", |p| p.mirror("t1").is_some());
    let (_, ops) = p.viewer.routes();
    let mirror = mirror_id("dev-b", "t1");
    ops.send(Op { mirror: mirror.clone(), what: OpKind::Send("run the tests".into()) }).unwrap();
    ops.send(Op { mirror: mirror.clone(), what: OpKind::Cancel }).unwrap();
    ops.send(Op { mirror: mirror.clone(), what: OpKind::Answer { req: "r1".into(), option: Some("allow".into()) } }).unwrap();
    ops.send(Op { mirror, what: OpKind::Answer { req: "r2".into(), option: None } }).unwrap();
    // and one for a copy that does not exist: dropped
    ops.send(Op { mirror: "remote:dev-b:nope".into(), what: OpKind::Cancel }).unwrap();

    let mut cmds = Vec::new();
    for _ in 0..80 {
        cmds.extend(p.tick());
    }
    assert_eq!(
        cmds,
        vec![
            HostCmd::Send { thread: "t1".into(), text: "run the tests".into() },
            HostCmd::Cancel { thread: "t1".into() },
            HostCmd::Answer { thread: "t1".into(), req: "r1".into(), option: Some("allow".into()) },
            HostCmd::Answer { thread: "t1".into(), req: "r2".into(), option: None },
        ]
    );
}

#[test]
fn a_thread_started_from_the_controlling_device_is_listed_and_shown() {
    let (_relay, mut p) = pair();
    p.until("the copies", |p| p.mirror("t1").is_some());
    p.until("the version", |p| p.viewer.can_start_thread("dev-b"));
    p.viewer.start_thread("dev-b", Some("p".into()));
    // the host is asked, and starts it the way its user would
    let mut cmds = Vec::new();
    for _ in 0..80 {
        cmds.extend(p.tick());
        if !cmds.is_empty() {
            break;
        }
    }
    assert_eq!(cmds, vec![HostCmd::NewThread { project_id: Some("p".into()), agent: None }]);
    // an unknown project is not started
    let mut none = Vec::new();
    p.host.hosts[0].on_message(ToHost::NewThread { project_id: Some("nope".into()), agent: None }, &p.host_state, None, &mut none);
    assert!(none.is_empty());
    // an answer to the agent's question is handed to the window, and one for another device's thread is not
    p.host.hosts[0].on_message(ToHost::AnswerQuestion { thread: "t1".into(), title: "Which?".into(), text: Some("A".into()) }, &p.host_state, None, &mut none);
    p.host.hosts[0].on_message(ToHost::AnswerQuestion { thread: "unknown".into(), title: "Which?".into(), text: None }, &p.host_state, None, &mut none);
    assert_eq!(none, vec![HostCmd::AnswerQuestion { thread: "t1".into(), title: "Which?".into(), text: Some("A".into()) }]);
    none.clear();
    let mut fresh = thread("t4", "New thread", vec![]);
    (fresh.start, fresh.offered, fresh.project) = (true, true, Some("p".into()));
    p.host_state.threads.push(fresh);
    // the empty start thread is listed, and the controlling window goes to it
    p.until("the new thread", |p| p.mirror("t4").is_some());
    assert_eq!(p.viewer_state.selected.as_deref(), Some(mirror_id("dev-b", "t4").as_str()));
    // and the host takes a message for it
    let mut cmds = Vec::new();
    p.host.hosts[0].on_message(ToHost::Send { thread: "t4".into(), text: "hi".into() }, &p.host_state, None, &mut cmds);
    assert_eq!(cmds, vec![HostCmd::Send { thread: "t4".into(), text: "hi".into() }]);
}

#[test]
fn the_host_ignores_commands_for_threads_that_are_not_its_own() {
    let (_relay, mut p) = pair();
    p.until("the copies", |p| p.mirror("t1").is_some());
    // the host also holds a copy of a third device's thread, and a start page
    p.host_state.threads.push(Thread::copy_of("remote:dev-c:x".into(), "dev-c", "x"));
    let host = &mut p.host.hosts[0];
    let mut cmds = Vec::new();
    for (thread, ok) in [("t1", true), ("t3", false), ("remote:dev-c:x", false), ("nope", false)] {
        host.on_message(ToHost::Send { thread: thread.into(), text: "hi".into() }, &p.host_state, None, &mut cmds);
        host.on_message(ToHost::Cancel { thread: thread.into() }, &p.host_state, None, &mut cmds);
        host.on_message(ToHost::Watch { thread: thread.into() }, &p.host_state, None, &mut cmds);
        assert_eq!(host.watches.contains_key(thread), ok, "watch {thread}");
    }
    assert_eq!(cmds, vec![HostCmd::Send { thread: "t1".into(), text: "hi".into() }, HostCmd::Cancel { thread: "t1".into() }]);
    // empty and huge messages are not passed on
    let mut cmds = Vec::new();
    host.on_message(ToHost::Send { thread: "t1".into(), text: "  ".into() }, &p.host_state, None, &mut cmds);
    host.on_message(ToHost::Send { thread: "t1".into(), text: "x".repeat(proto::MAX_TEXT + 1) }, &p.host_state, None, &mut cmds);
    assert!(cmds.is_empty());
    // at most a few conversations stream at once
    for n in 0..20 {
        p.host_state.threads.push(thread(&format!("w{n}"), "w", vec![]));
    }
    let host = &mut p.host.hosts[0];
    host.watches.clear();
    for n in 0..20 {
        host.on_message(ToHost::Watch { thread: format!("w{n}") }, &p.host_state, None, &mut Vec::new());
    }
    assert_eq!(host.watches.len(), MAX_WATCHES);
}

#[test]
fn a_thread_deleted_on_the_host_disappears_from_the_viewer() {
    let (_relay, mut p) = pair();
    p.until("the copies", |p| p.mirror("t1").is_some() && p.mirror("t2").is_some());
    p.viewer_state.selected = Some(mirror_id("dev-b", "t2"));
    p.host_state.threads.retain(|t| t.id != "t2");
    p.until("the removal", |p| p.mirror("t2").is_none());
    assert!(p.mirror("t1").is_some());
    assert_eq!(p.viewer_state.selected.as_deref(), Some("mine"), "the window goes back to a thread of its own");
}

#[test]
fn ending_a_session_removes_the_copies_and_both_ends_know() {
    let (_relay, mut p) = pair();
    p.until("the copies", |p| p.mirror("t1").is_some());
    p.viewer_state.selected = Some(mirror_id("dev-b", "t1"));
    p.viewer.close_viewer("dev-b", &mut p.viewer_state);
    assert!(p.viewer_state.threads.iter().all(|t| t.remote.is_none()));
    assert_eq!(p.viewer_state.selected.as_deref(), Some("mine"));
    assert!(p.viewer.routes().0.lock().unwrap().is_empty(), "the backend no longer treats them as copies");
    p.until("the host noticing", |p| matches!(p.host.hosts()[0].status, Status::Closed(_)));

    // the other way: the host ends it
    let (_relay, mut p) = pair();
    p.until("the copies", |p| p.mirror("t1").is_some());
    p.viewer_state.selected = Some(mirror_id("dev-b", "t2"));
    p.host.close_host("dev-a");
    p.until("the viewer noticing", |p| matches!(p.viewer.viewers()[0].status, Status::Closed(_)));
    assert!(p.viewer_state.threads.iter().all(|t| t.remote.is_none()), "the copies go with the session");
    assert_eq!(p.viewer_state.selected.as_deref(), Some("mine"));
    // the entry stays until dismissed, so the window can say why
    assert_eq!(p.viewer.viewers().len(), 1);
    p.viewer.dismiss("dev-b");
    assert!(p.viewer.viewers().is_empty());
}

#[test]
fn a_viewer_that_is_not_the_expected_device_never_sees_a_thing() {
    let relay = relay();
    let (a, b, stranger) = (Identity::generate(), Identity::generate(), Identity::generate());
    let mut host = Manager::default();
    let mut viewer = Manager::default();
    let (mut vs, hs) = (State::default(), host_state());
    // the platform said the caller is `stranger`, but `a` is the one calling
    host.open_host(&link(&relay, "dev-b", "Office PC", &b), Peer { id: "dev-a".into(), name: "x".into(), key: stranger.public_bytes() }, "t1");
    viewer.open_viewer(&link(&relay, "dev-a", "MacBook", &a), Peer { id: "dev-b".into(), name: "Office PC".into(), key: b.public_bytes() }, "t1", &mut vs).unwrap();
    let limit = Instant::now() + Duration::from_secs(8);
    while !(matches!(host.hosts()[0].status, Status::Closed(_)) && matches!(viewer.viewers()[0].status, Status::Closed(_))) {
        assert!(Instant::now() < limit);
        viewer.tick_viewers(&mut vs);
        host.tick_hosts(&hs, None);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(vs.threads.is_empty(), "no thread of the host was ever shown");
}

#[test]
fn the_host_lists_what_a_person_would_see() {
    let state = host_state();
    let list = metas(&state, None);
    assert_eq!(list.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["t2", "t1"], "newest first, no start page");
    let first = list.iter().find(|m| m.id == "t1").unwrap();
    assert_eq!((first.project.as_deref(), first.agent.as_str(), first.live), (Some("api"), "Claude", true));
    assert!(list.iter().find(|m| m.id == "t2").unwrap().busy);
}

#[test]
fn the_viewer_gets_what_the_host_shows_around_its_threads_and_can_pick_a_model() {
    use v9_core::acp::{Choice, ChoiceOption, Choices, Via};
    let (_relay, mut p) = pair();
    {
        let option = |v: &str, n: &str| ChoiceOption { credits: false, value: v.into(), name: n.into(), description: String::new() };
        let first = p.host_state.thread_mut("t1").unwrap();
        first.usage = Some((40, 200));
        first.choices = Choices { model: Some(Choice { via: Via::Config("model".into()), current: "sonnet".into(), options: vec![option("sonnet", "Sonnet 5.5"), option("opus", "Opus")] }), ..Default::default() };
        p.host_state.thread_mut("t2").unwrap().parent = Some("t1".into());
        p.host_state.projects.push(Project { id: "q".into(), name: "web".into(), path: "/work/web".into(), pinned: true, ..Default::default() });
        p.host_state.selected = Some("t1".into());
    }
    let tick = |p: &mut Pair, branch: Option<&str>| {
        p.viewer.tick_viewers(&mut p.viewer_state);
        let cmds = p.host.tick_hosts(&p.host_state, branch);
        std::thread::sleep(Duration::from_millis(4));
        cmds
    };
    let limit = Instant::now() + Duration::from_secs(8);
    while !p.mirror("t1").is_some_and(|t| t.remote.as_ref().is_some_and(|r| r.view.branch.is_some())) {
        assert!(Instant::now() < limit, "the details never came");
        tick(&mut p, Some("main"));
    }
    let first = p.mirror("t1").unwrap();
    let view = &first.remote.as_ref().unwrap().view;
    assert_eq!((view.project.as_deref(), view.project_id.as_deref(), view.branch.as_deref(), view.agent.as_str()), (Some("api"), Some("p"), Some("main"), "Claude"));
    assert_eq!(first.usage, Some((40, 200)));
    assert_eq!(first.choices.model.as_ref().map(|c| c.current_name()), Some("Sonnet 5.5"));
    assert_eq!(p.mirror("t2").unwrap().parent.as_deref(), Some("remote:dev-b:t1"), "a sub-thread stays under its thread");
    assert!(p.mirror("t2").unwrap().remote.as_ref().unwrap().view.branch.is_none(), "the branch is shown for the thread in front only");
    let projects = p.viewer.remote_projects("dev-b");
    assert_eq!(projects.iter().map(|x| (x.name.as_str(), x.pinned)).collect::<Vec<_>>(), vec![("api", false), ("web", true)]);

    // picking a model in the copy reaches the host as a request for that value
    let (_, ops) = p.viewer.routes();
    ops.send(Op { mirror: mirror_id("dev-b", "t1"), what: OpKind::Choose { kind: "model".into(), value: "opus".into() } }).unwrap();
    let limit = Instant::now() + Duration::from_secs(8);
    let mut got = Vec::new();
    while got.is_empty() {
        assert!(Instant::now() < limit, "the choice never arrived");
        got.extend(tick(&mut p, Some("main")));
    }
    assert_eq!(got, vec![HostCmd::Choose { thread: "t1".into(), kind: "model".into(), value: "opus".into() }]);
}

#[test]
fn remote_thread_edits_use_host_ids_and_require_version_four() {
    let (_relay, mut p) = pair();
    p.until("editable mirror", |p| p.mirror("t1").is_some_and(|t| t.remote.as_ref().unwrap().view.can_edit));
    let (_, ops) = p.viewer.routes();
    for version in [4, 3] {
        p.viewer.viewers[0].host_version = version;
        for what in [OpKind::Rename("  新标题  ".into()), OpKind::Delete] {
            ops.send(Op { mirror: mirror_id("dev-b", "t1"), what }).unwrap();
        }
        let mut cmds = Vec::new();
        for _ in 0..80 {
            cmds.extend(p.tick());
        }
        if version == 4 {
            assert_eq!(cmds, vec![HostCmd::RenameThread { thread: "t1".into(), title: "新标题".into() }, HostCmd::DeleteThread { thread: "t1".into() }]);
        } else {
            assert!(cmds.is_empty());
        }
    }
    let host = &mut p.host.hosts[0];
    let mut cmds = Vec::new();
    for title in [" ".into(), "a\nb".into(), "猫".repeat(101)] {
        host.on_message(ToHost::RenameThread { thread: "t1".into(), title }, &p.host_state, None, &mut cmds);
    }
    p.host_state.threads.push(Thread::copy_of("other".into(), "dev-c", "t1"));
    host.on_message(ToHost::DeleteThread { thread: "other".into() }, &p.host_state, None, &mut cmds);
    assert!(cmds.is_empty());
}

#[test]
fn large_files_arrive_only_after_the_last_acknowledged_block() {
    let (_relay, mut p) = pair();
    p.until("the copies", |p| p.mirror("t1").is_some());
    let dir = tempfile::tempdir().unwrap();
    let paths = ["empty", "big.bin", "end.txt"].map(|n| dir.path().join(n));
    let bytes = (0..(17 * 1024 * 1024 + 23)).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    std::fs::write(&paths[0], []).unwrap();
    std::fs::write(&paths[1], &bytes).unwrap();
    std::fs::write(&paths[2], b"end").unwrap();
    let mirror = mirror_id("dev-b", "t1");
    p.viewer.send_files(&mirror, "check".into(), &paths, vec![]).unwrap();
    let until = Instant::now() + Duration::from_secs(60);
    let mut received = vec![];
    while p.viewer.progress(&mirror).is_some() {
        assert!(Instant::now() < until, "transfer timed out");
        received.extend(p.tick());
    }
    assert_eq!(p.viewer.upload_error(), None);
    let [HostCmd::Staged { thread, text, incoming }] = received.as_slice() else { panic!("expected one completed message") };
    assert_eq!((thread.as_str(), text.as_str()), ("t1", "check"));
    let files = &incoming.0.files;
    assert_eq!(std::fs::metadata(&files[0]).unwrap().len(), 0);
    assert_eq!(std::fs::read(&files[1]).unwrap(), bytes);
    assert_eq!(std::fs::read(&files[2]).unwrap(), b"end");
}

#[test]
fn reconnect_resumes_after_a_lost_block_and_a_lost_final_ack() {
    let (a, b) = (Identity::generate(), Identity::generate());
    let mut p = Pair { viewer: Manager::default(), host: Manager::default(), host_state: host_state(), viewer_state: State::default() };
    let connect = |p: &mut Pair, relay: &Relay, tunnel: &str| {
        p.viewer.open_viewer(&link(relay, "dev-a", "Mac", &a), Peer { id: "dev-b".into(), name: "PC".into(), key: b.public_bytes() }, tunnel, &mut p.viewer_state).unwrap();
        p.host.open_host(&link(relay, "dev-b", "PC", &b), Peer { id: "dev-a".into(), name: "Mac".into(), key: a.public_bytes() }, tunnel);
    };
    let first = relay();
    connect(&mut p, &first, "first");
    p.until("ready", |p| p.mirror("t1").is_some());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("resume.bin");
    let bytes = (0..(1536 * 1024 + 37)).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    std::fs::write(&file, &bytes).unwrap();
    let mirror = mirror_id("dev-b", "t1");
    p.viewer.send_files(&mirror, "once".into(), &[file], vec![]).unwrap();
    p.until("first write", |p| p.host.hosts[0].incoming.as_ref().is_some_and(|r| r.offset > 0));
    let path = p.host.hosts[0].incoming.as_ref().unwrap().received.files[0].clone();
    assert_eq!(std::fs::metadata(&path).unwrap().len(), 512 * 1024);
    // Drop the receiver before it can process the second block.
    p.host.hosts[0].channel.close();
    p.host.hosts[0].status = Status::Closed("offline".into());
    p.host.dismiss("dev-a");
    p.until("lost connection", |p| matches!(p.viewer.viewers[0].status, Status::Closed(_)));
    assert_eq!(p.viewer.retry_uploads().len(), 1);
    assert!(p.viewer.retry_uploads().is_empty());
    let second = relay();
    connect(&mut p, &second, "second");
    let cmds = p.until("last block", |p| p.host.hosts[0].completed.is_some());
    let [HostCmd::Staged { incoming, .. }] = cmds.as_slice() else { panic!("must deliver once") };
    assert_eq!(incoming.0.files[0], path);
    assert_eq!(std::fs::read(path).unwrap(), bytes);
    // Discard the completion ACK before it can reach the manager.
    assert!(p.viewer.pending_upload("dev-b").is_some());
    p.viewer.viewers[0].channel.close();
    p.viewer.viewers[0].status = Status::Closed("offline".into());
    let third = relay();
    connect(&mut p, &third, "third");
    let repeated = p.until("completion receipt", |p| p.viewer.pending_upload("dev-b").is_none());
    assert!(repeated.is_empty());
    assert_eq!(p.viewer.upload_error(), None);
}

#[test]
fn abandoned_uploads_expire_and_manual_disconnect_cancels_retry() {
    let (_relay, mut p) = pair();
    p.until("ready", |p| p.mirror("t1").is_some());
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), vec![1; 1024 * 1024]).unwrap();
    p.viewer.send_files(&mirror_id("dev-b","t1"), "test".into(), &[file.path().into()], vec![]).unwrap();
    p.until("started", |p| p.host.hosts[0].incoming.is_some());
    let r = p.host.hosts[0].incoming.as_mut().unwrap();
    let dir = r.received.dir.path().to_owned();
    r.touched -= crate::remote::attachments::RETENTION;
    p.host.tick_hosts(&p.host_state, None);
    assert!(!dir.exists());
    p.viewer.close_viewer("dev-b", &mut p.viewer_state);
    assert!(p.viewer.retry_uploads().is_empty());
}

#[test]
fn files_that_hold_secrets_are_not_handed_to_a_phone() {
    use std::path::Path;
    for p in ["/Users/a/.ssh/id_rsa", "/Users/a/proj/.env", "/Users/a/proj/.env.local", "/Users/a/cert/server.pem", "/Users/a/.aws/credentials", "/Users/a/.v9/account.json", "/Users/a/.config/gh/hosts.yml", "/x/id_ed25519.pub"] {
        assert!(super::secret_path(Path::new(p)), "{p}");
    }
    for p in ["/Users/a/proj/report.pdf", "/tmp/v9img/test.png", "/Users/a/proj/src/main.rs", "/Users/a/environment.md"] {
        assert!(!super::secret_path(Path::new(p)), "{p}");
    }
}
