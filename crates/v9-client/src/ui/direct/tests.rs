use super::*;
use crate::remote::direct::Options;

fn device(root: &std::path::Path, me: u64, peer: u64) -> Direct {
    let mut d = Direct {
        me,
        history: History::open(root, "test", me).unwrap(),
        ..Default::default()
    };
    d.contacts.push(Contact {
        id: peer,
        name: "Alice".into(),
        picture: None,
        preview: String::new(),
        at: 0,
        unread: 0,
    });
    d.select(Some(peer));
    d.summaries();
    d
}
fn options() -> Options {
    Options {
        stun: Box::new(Vec::new),
        loopback: true,
        timeout: Duration::from_secs(6),
    }
}
fn wait(link: &mut Link, key: &secure::Identity, local: &str, other: &str) -> Change {
    let start = Instant::now();
    loop {
        if let Some(c) = link.poll(key, local, other) {
            return c;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "direct link timeout"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}
#[test]
fn direct_chat_offline_queue_and_encrypted_receipts_without_platform() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("state.json");
    let mut a = device(&root, 1, 2);
    a.drafts.insert(2, "Hello".into());
    a.enqueue(2);
    assert!(!a.history.list(2)[0].delivered);
    drop(a);
    let mut a = device(&root, 1, 2);
    let mut b = device(&root, 2, 1);
    assert!(b.history.list(1).is_empty());
    let ka = secure::Identity::generate();
    let kb = secure::Identity::generate();
    let call = uuid::Uuid::new_v4().to_string();
    let mut left = Link::start(
        2,
        kb.public_bytes(),
        call.clone(),
        None,
        options(),
        std::sync::Arc::new(|| {}),
    );
    let Change::Offer(offer) = wait(&mut left, &ka, "a", "b") else {
        panic!("offer")
    };
    let mut right = Link::start(
        1,
        ka.public_bytes(),
        call,
        Some(offer),
        options(),
        std::sync::Arc::new(|| {}),
    );
    let Change::Offer(answer) = wait(&mut right, &kb, "b", "a") else {
        panic!("answer")
    };
    left.answer(answer);
    let start = Instant::now();
    while !left.ready() || !right.ready() {
        for change in [left.poll(&ka, "a", "b"), right.poll(&kb, "b", "a")]
            .into_iter()
            .flatten()
        {
            assert!(matches!(change, Change::Ready));
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    a.links.insert("b".into(), left);
    b.links.insert("a".into(), right);
    // The other end no longer has a signaling socket, but its key is still authorized.
    let session = Session {
        base: "test".into(),
        token: "test".into(),
        device: "a".into(),
        repaint: std::sync::Arc::new(|| {}),
    };
    a.session = Some(("test".into(), "test".into()));
    a.refresh = false;
    let (tx, rx) = mpsc::channel();
    a.pending = Some(rx);
    tx.send(Ok(Directory {
        me: 1,
        contacts: std::mem::take(&mut a.contacts),
        devices: vec![],
        offline: vec![(2, "b".into(), kb.public.clone())],
    }))
    .ok()
    .unwrap();
    a.tick(Some(session), vec![], &ka, &root, &egui::Context::default());
    assert!(a.links["b"].ready());
    for _ in 0..2 {
        let packet = a.history.list(2)[0].packet(&a.history);
        a.send_to(2, &packet);
        let Change::Data(packet) = wait(b.links.get_mut("a").unwrap(), &kb, "b", "a") else {
            panic!("text")
        };
        b.receive(1, packet);
        let Change::Data(ack) = wait(a.links.get_mut("b").unwrap(), &ka, "a", "b") else {
            panic!("receipt")
        };
        a.receive(2, ack);
    }
    assert_eq!(b.contacts[0].unread, 1);
    assert!(a.history.list(2)[0].delivered);
    assert!(!a.history.list(2)[0].seen);
    let ctx = egui::Context::default();
    let mut out = ctx.run_ui(
        egui::RawInput {
            focused: true,
            ..Default::default()
        },
        |ui| b.panel(ui),
    );
    out.textures_delta.clear();
    assert_eq!(b.contacts[0].unread, 0);
    let Change::Data(ack) = wait(a.links.get_mut("b").unwrap(), &ka, "a", "b") else {
        panic!("read")
    };
    a.receive(2, ack);
    assert!(device(&root, 1, 2).history.list(2)[0].seen);
    assert_eq!(device(&root, 2, 1).history.list(1).len(), 1);
}
#[test]
fn direct_chat_rejects_peer_mirror_and_keeps_drafts_separate() {
    let tmp = tempfile::tempdir().unwrap();
    let mut d = device(&tmp.path().join("state.json"), 1, 2);
    d.drafts.insert(2, "draft".into());
    d.select(Some(3));
    assert!(!d.drafts.contains_key(&3));
    let m = Message {
        id: uuid::Uuid::new_v4().to_string(),
        mine: true,
        text: "forged".into(),
        at: 1,
        delivered: true,
        seen: true,
        ..Default::default()
    };
    d.receive(
        2,
        Packet::Copy {
            peer: 2,
            message: m.clone(),
            blobs: Vec::new(),
        },
    );
    assert!(d.history.list(2).is_empty());
    d.receive(
        1,
        Packet::Copy {
            peer: 2,
            message: m,
            blobs: Vec::new(),
        },
    );
    assert_eq!(d.history.list(2).len(), 1);
}

#[test]
fn an_agent_reads_and_writes_private_messages_in_the_users_name() {
    let tmp = tempfile::tempdir().unwrap();
    let mut a = device(tmp.path(), 1, 2);
    a.drafts.insert(2, "half written".into());
    assert_eq!(a.agent_contacts()[0]["name"], "Alice");
    let sent = a.agent_send(2, "  hello  ").unwrap();
    assert_eq!(sent["direct"], false);
    assert_eq!(a.drafts[&2], "half written", "the user's own draft is kept");
    let read = a.agent_read(2, 20).unwrap();
    assert_eq!(read["messages"][0]["text"], "hello");
    assert_eq!(read["messages"][0]["from"], "me");
    assert!(a.agent_send(9, "x").is_err(), "only contacts");
    assert!(a.agent_send(2, "   ").is_err());
    assert!(a.agent_read(9, 5).is_err());
}
#[test]
fn files_travel_with_a_message_and_are_kept_by_both_ends() {
    let tmp = tempfile::tempdir().unwrap();
    let mut a = device(&tmp.path().join("a").join("state.json"), 1, 2);
    let mut b = device(&tmp.path().join("b").join("state.json"), 2, 1);
    let file = tmp.path().join("../report.txt");
    let file = tmp.path().join(file.file_name().unwrap());
    std::fs::write(&file, b"hello file").unwrap();
    a.attach_paths(2, vec![file.clone(), file.clone()]);
    assert_eq!(a.attach[&2].len(), 1, "the same file is added once");
    a.enqueue(2);
    assert!(a.attach.is_empty());
    let m = a.history.list(2)[0].clone();
    assert_eq!(m.files.len(), 1);
    assert!(m.text.is_empty());
    let packet = m.packet(&a.history);
    b.receive(1, packet);
    let got = &b.history.list(1)[0];
    assert_eq!(got.files, m.files);
    let kept = b.history.file_path(&got.id, 0, &got.files[0].name);
    assert_eq!(std::fs::read(kept).unwrap(), b"hello file");
    assert!(b.contacts[0].preview.starts_with("[文件]"));
    // a name that tries to leave its folder is cleaned, and too many files are refused
    assert_eq!(history::clean("../../etc/passwd"), "passwd");
    let many: Vec<Blob> = (0..7).map(|i| Blob { name: format!("{i}"), data: String::new() }).collect();
    assert!(b.history.store("x", &many).is_err());
}
#[test]
fn a_message_left_at_the_platform_is_taken_in_when_the_device_comes_online() {
    use base64::Engine;
    let tmp = tempfile::tempdir().unwrap();
    let mut a = device(&tmp.path().join("a").join("state.json"), 1, 2);
    let mut b = device(&tmp.path().join("b").join("state.json"), 2, 1);
    let (ka, kb, eve) = (secure::Identity::generate(), secure::Identity::generate(), secure::Identity::generate());
    // b is signed in on device "b-dev"; it knows a's device "a-dev" from the directory
    b.mail = Some(network::Mail {
        base: "http://127.0.0.1:9".into(),
        token: "t".into(),
        device: "b-dev".into(),
        identity: kb.clone(),
        repaint: std::sync::Arc::new(|| {}),
    });
    b.devices.insert("a-dev".into(), (1, ka.public_bytes()));
    // a writes while b is offline: the message is only a sealed packet
    a.drafts.insert(2, "while you were away".into());
    a.enqueue(2);
    let packet = a.history.list(2)[0].packet(&a.history);
    let bytes = serde_json::to_vec(&packet).unwrap();
    let seal = |by: &secure::Identity, from: &str, to: &str| {
        let blob = secure::seal_once(by, &kb.public_bytes(), &network::context(from, to), &bytes).unwrap();
        base64::engine::general_purpose::STANDARD.encode(blob)
    };
    let item = |id: u64, from_user: u64, blob: String| serde_json::json!({"id": id, "from_device": "a-dev", "from_user": from_user, "key": "k", "blob": blob});
    let inbox = |items: Vec<serde_json::Value>| serde_json::from_value::<network::Inbox>(serde_json::json!({"items": items, "more": false})).unwrap();
    // sealed by another key, for another place, or claimed by another user: dropped
    b.take_inbox(inbox(vec![item(1, 1, seal(&eve, "a-dev", "b-dev")), item(2, 1, seal(&ka, "a-dev", "other")), item(3, 9, seal(&ka, "a-dev", "b-dev"))]));
    assert!(b.history.list(1).is_empty());
    // the real one is taken in, once, however often it is handed over
    for _ in 0..2 {
        b.take_inbox(inbox(vec![item(4, 1, seal(&ka, "a-dev", "b-dev"))]));
    }
    assert_eq!(b.history.list(1).len(), 1);
    assert_eq!(b.history.list(1)[0].text, "while you were away");
    assert!(!b.history.list(1)[0].mine);
    assert_eq!(b.contacts[0].unread, 1);
}
#[test]
fn an_answer_typed_into_a_notification_reads_what_was_said_and_is_sent() {
    let tmp = tempfile::tempdir().unwrap();
    let mut a = device(&tmp.path().join("a").join("state.json"), 1, 2);
    let mut b = device(&tmp.path().join("b").join("state.json"), 2, 1);
    a.drafts.insert(2, "are you there?".into());
    a.enqueue(2);
    let packet = a.history.list(2)[0].packet(&a.history);
    b.receive(1, packet);
    assert_eq!(b.contacts[0].unread, 1);
    assert_eq!(b.take_alerts().len(), 1, "a new message is told to the window");
    b.reply(1, "  yes, here  ");
    // what was said is read now, and the answer is a message of mine
    assert_eq!(b.contacts[0].unread, 0);
    let rows = b.history.list(1);
    assert_eq!(rows.len(), 2);
    assert!(!rows[0].mine && rows[0].seen);
    assert!(rows[1].mine && rows[1].text == "yes, here");
}
#[test]
fn messages_are_answered_changed_pinned_and_taken_back_by_whom_may_do_so() {
    let tmp = tempfile::tempdir().unwrap();
    let mut a = device(&tmp.path().join("a").join("state.json"), 1, 2);
    let mut b = device(&tmp.path().join("b").join("state.json"), 2, 1);
    a.drafts.insert(2, "first".into());
    a.enqueue(2);
    let m = a.history.list(2)[0].clone();
    b.receive(1, m.packet(&a.history));
    let id = m.id.clone();
    let now = |n: u64| 1_000 + n;

    // b answers with an emoji, and pins it: a sees both, and b's own answer is one per person
    let react = Op::React { id: id.clone(), emoji: Some("👍".into()), at: now(1) };
    b.change(1, react.clone());
    a.receive(2, Packet::Op(react));
    let seen_by_a = &a.history.list(2)[0];
    assert_eq!(seen_by_a.reactions.len(), 1);
    assert!(!seen_by_a.reactions[0].mine, "b's answer is theirs on a's side");
    let again = Op::React { id: id.clone(), emoji: Some("🔥".into()), at: now(2) };
    b.change(1, again.clone());
    a.receive(2, Packet::Op(again));
    assert_eq!(a.history.list(2)[0].reactions.iter().map(|r| r.emoji.as_str()).collect::<Vec<_>>(), vec!["🔥"]);
    let pin = Op::Pin { id: id.clone(), on: true, at: now(3) };
    b.change(1, pin.clone());
    a.receive(2, Packet::Op(pin));
    assert!(a.history.list(2)[0].pinned && b.history.list(1)[0].pinned);

    // only the author changes the words: b's edit of a's message is refused, a's own goes through
    b.change(1, Op::Edit { id: id.clone(), text: "forged".into(), at: now(4) });
    assert_eq!(b.history.list(1)[0].text, "first");
    let forged = Op::Edit { id: id.clone(), text: "forged".into(), at: now(5) };
    b.receive(1, Packet::Op(forged.clone()));
    a.receive(2, Packet::Op(forged));
    assert_eq!(a.history.list(2)[0].text, "first", "the other person cannot edit my message");
    let edit = Op::Edit { id: id.clone(), text: "second".into(), at: now(6) };
    a.change(2, edit.clone());
    b.receive(1, Packet::Op(edit));
    assert_eq!(b.history.list(1)[0].text, "second");
    assert_eq!(b.history.list(1)[0].edited, now(6));

    // taking it back: the author for both, the other side's "only me" is not accepted from the network
    b.receive(1, Packet::Op(Op::Delete { id: id.clone(), all: false, at: now(7) }));
    assert!(!b.history.list(1)[0].deleted);
    let gone = Op::Delete { id: id.clone(), all: true, at: now(8) };
    a.change(2, gone.clone());
    b.receive(1, Packet::Op(gone));
    assert!(a.history.list(2)[0].deleted && b.history.list(1)[0].deleted);
    assert!(b.history.list(1)[0].text.is_empty());
    assert_eq!(b.contacts[0].unread, 0, "what was taken back is not unread");
    // a copy of the message that comes later does not bring it back
    let mut copy = m.clone();
    copy.deleted = false;
    assert!(!b.history.merge(1, Message { mine: false, delivered: true, ..copy }).unwrap());
    assert!(b.history.list(1)[0].deleted);
}

#[test]
fn an_answer_to_a_message_is_quoted_on_both_sides() {
    let tmp = tempfile::tempdir().unwrap();
    let mut a = device(&tmp.path().join("a").join("state.json"), 1, 2);
    let mut b = device(&tmp.path().join("b").join("state.json"), 2, 1);
    a.drafts.insert(2, "lunch?".into());
    a.enqueue(2);
    let first = a.history.list(2)[0].clone();
    b.receive(1, first.packet(&a.history));
    // b answers it: the quote says the quoted one is not b's own
    let quoted = Quote { id: first.id.clone(), text: Direct::gist(&b.history.list(1)[0]), mine: b.history.list(1)[0].mine };
    b.replying = Some((1, quoted));
    b.drafts.insert(1, "sure".into());
    b.enqueue(1);
    assert!(b.replying.is_none());
    let answer = b.history.list(1).iter().find(|m| m.mine).unwrap().clone();
    assert_eq!(answer.reply.as_ref().unwrap().text, "lunch?");
    assert!(!answer.reply.as_ref().unwrap().mine);
    // on a's side the quoted message is a's own
    a.receive(2, answer.packet(&b.history));
    let got = a.history.list(2).iter().find(|m| !m.mine).unwrap();
    assert!(got.reply.as_ref().unwrap().mine);
    // a message sent on is a new one in the other conversation, with its words
    let mut c = device(&tmp.path().join("c").join("state.json"), 1, 2);
    c.contacts.push(Contact { id: 3, name: "Carol".into(), picture: None, preview: String::new(), at: 0, unread: 0 });
    c.forward(3, &first);
    assert_eq!(c.history.list(3)[0].text, "lunch?");
    assert!(c.history.list(3)[0].mine && c.history.list(3)[0].reply.is_none());
}

fn app_with_a_chat(me: u64, peer: u64) -> (crate::ui::App, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let saved = crate::model::State { language: "en".into(), ..Default::default() };
    let path = tmp.path().join("app.json");
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let mut app = crate::ui::App::new(egui::Context::default(), path);
    app.state.connections.push(crate::model::Connection { id: "c".into(), name: "c".into(), address: "h:1".into(), token: "t".into(), agent: String::new(), preset: None });
    app.direct = device(&tmp.path().join("chat.json"), me, peer);
    app.state.bot.profiles.push(crate::model::Bot { name: "Helper".into(), instructions: "help".into(), ..Default::default() });
    (app, tmp)
}

fn says(app: &mut crate::ui::App, from: u64, text: &str) {
    // later than anything said before, so that it is the last of the chat
    static LATER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1000);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let at = now + LATER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let packet = Packet::Text { id: uuid::Uuid::new_v4().to_string(), text: text.into(), at, files: Vec::new(), reply: None };
    app.direct.receive(from, packet);
}

#[test]
fn a_bot_helping_with_a_chat_is_asked_when_a_message_comes_and_never_answers_another_bot() {
    let (mut app, _tmp) = app_with_a_chat(1, 2);
    let bot = app.state.bot.profiles[0].id.clone();
    // nobody helps: nothing happens
    says(&mut app, 2, "are you free at 3?");
    app.assist_dm(2);
    assert!(app.state.bot_thread(&bot).is_none());
    // a bot that drafts
    app.set_dm_bot(2, Some((bot.clone(), false)));
    app.assist_dm(2);
    let mine = app.state.bot_thread(&bot).expect("the bot has a conversation");
    let asked = app.state.thread(&mine).unwrap().items.iter().find_map(|i| if let crate::model::Item::User(x) = i { Some(x.clone()) } else { None }).unwrap();
    assert!(asked.contains("dm_read") && asked.contains("dm_draft") && asked.contains("Do not send anything"), "{asked}");
    // its suggestion lands in the box, after what the user has begun to write
    { let t = app.state.thread_mut(&mine).unwrap(); t.busy = false; t.connecting = false; t.live = true; }
    app.direct.drafts.insert(2, "I think".into());
    app.run_agent_op(&mine, "dm_draft", &serde_json::json!({"peer": 2, "text": "Yes, 3 works."})).unwrap();
    assert_eq!(app.direct.drafts[&2], "I think\nYes, 3 works.");
    assert!(app.run_agent_op(&mine, "dm_draft", &serde_json::json!({"peer": 9, "text": "x"})).is_err());
    // what a bot sends is marked as one
    app.direct.me = 1;
    app.run_agent_op(&mine, "dm_send", &serde_json::json!({"peer": 2, "text": "Sure."})).unwrap();
    let all = app.direct.tail(2, 10);
    assert!(all.iter().any(|(mine, text)| *mine && text == "🤖 Helper: Sure."), "{all:?}");
    // a message that a bot wrote is not answered by a bot, and neither is what the user wrote last
    let before = app.state.threads.len();
    let asked_count = |app: &crate::ui::App| app.state.thread(&mine).unwrap().items.iter().filter(|i| matches!(i, crate::model::Item::User(_))).count();
    let n = asked_count(&app);
    says(&mut app, 2, "🤖 Other: I am free at 3.");
    app.set_dm_bot(2, Some((bot.clone(), true)));
    app.assist_dm(2);
    assert_eq!(asked_count(&app), n);
    assert_eq!(app.state.threads.len(), before);
    // the answer on its own: told so, and only so many times an hour
    says(&mut app, 2, "and 4?");
    { let t = app.state.thread_mut(&mine).unwrap(); t.busy = false; t.connecting = false; t.live = true; }
    app.queue.clear();
    app.assist_dm(2);
    let last = app.state.thread(&mine).unwrap().items.iter().rev().find_map(|i| if let crate::model::Item::User(x) = i { Some(x.clone()) } else { None }).unwrap();
    let t = app.state.thread(&mine).unwrap();
    assert!(last.contains("Answer for the user yourself"), "busy={} connecting={} queue={:?} sent={:?} items={}\n{last}", t.busy, t.connecting, app.queue.get(&mine).map(|q| q.len()), app.dm_auto.get(&2).map(|v| v.len()), t.items.len());
    for _ in 0..8 {
        says(&mut app, 2, "another");
        { let t = app.state.thread_mut(&mine).unwrap(); t.busy = false; t.connecting = false; t.live = true; }
        app.queue.clear();
        app.assist_dm(2);
    }
    let last = app.state.thread(&mine).unwrap().items.iter().rev().find_map(|i| if let crate::model::Item::User(x) = i { Some(x.clone()) } else { None }).unwrap();
    assert!(last.contains("Do not send anything"), "after the hourly limit it only drafts");
}
