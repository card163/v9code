mod agent;
mod bots;
mod events;
#[allow(deprecated)]
use rustls::crypto::ring::default_provider as direct_provider;
#[allow(dead_code)]
#[path = "../../../crates/v9-client/src/remote/channel.rs"]
mod channel;
#[allow(dead_code, deprecated)]
#[path = "../../../crates/v9-client/src/remote/direct.rs"]
mod direct;
#[path = "../../../crates/v9-client/src/remote/pipe.rs"]
mod pipe;
#[allow(dead_code)]
#[path = "../../../crates/v9-client/src/remote/secure.rs"]
mod secure;
mod i18n {
    pub fn tr(s: &str) -> &str {
        s
    }
}
use serde_json::{json, Value as V};
use std::{
    ffi::{c_char, CStr, CString},
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
type R<T> = Result<T, String>;
fn s(v: &V) -> &str {
    v.as_str().unwrap_or_default()
}
mod markdown;
fn rows(v: &V) -> impl Iterator<Item = &V> {
    v.as_array().into_iter().flatten()
}
fn user_row(text: &str, pic_count: usize) -> V {
    // written by a bot of the computer: its name leads the text
    if let Some((bot, rest)) = bots::split_bot(text) {
        let mut row = user_row(rest, pic_count);
        if row.is_null() {
            return row;
        }
        row["role"] = json!("Bot");
        row["bot"] = json!(bot);
        return row;
    }
    let mut text = text;
    if pic_count > 0 {
        let marks = (1..=pic_count)
            .map(|n| format!("[Image #{n}]"))
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(after) = text.strip_prefix(&marks) {
            if after.is_empty() || after.starts_with('\n') {
                text = after.trim_start_matches('\n');
            }
        }
    }
    let mut voice = None;
    let mut lines = Vec::new();
    for line in text.lines() {
        if let Some(path) = line.strip_prefix("\u{1}file:") {
            let name = path.rsplit(['/', '\\']).next().unwrap_or("");
            if let Some((id, secs)) = name
                .strip_prefix("voice-")
                .and_then(|x| x.strip_suffix(".m4a"))
                .and_then(|x| x.rsplit_once('-'))
            {
                if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
                    if let Some(duration) =
                        secs.parse::<u64>().ok().filter(|v| (1..=125).contains(v))
                    {
                        voice = Some((name, duration));
                        continue;
                    }
                }
            }
            lines.push(name);
        } else {
            lines.push(line)
        }
    }
    let text = lines.join("\n");
    if let Some((name, seconds)) = voice {
        json!({"role":"User","voice":name,"seconds":seconds,"text":text})
    } else if text.trim().is_empty() {
        V::Null
    } else {
        json!({"role":"User","text":text})
    }
}

// Keep one entry per wire item so incremental updates use desktop offsets.
// Only lightweight references cross the UI bridge on each tick.
#[derive(Default)]
struct History(Vec<(V, Vec<(String, String)>)>);
impl History {
    fn clear(&mut self) {
        self.0.clear();
    }
    fn update(&mut self, from: usize, batch: &mut V) -> R<V> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        if from > self.0.len() {
            return Err("会话同步中断".into());
        }
        self.0.truncate(from);
        for item in batch.take().as_array_mut().into_iter().flatten() {
            let mut pics = Vec::new();
            let mut row = V::Null;
            if let Some(images) = item.get_mut("Pics").and_then(V::as_array_mut) {
                for image in images {
                    if let V::String(data) = image.take() {
                        pics.push((NEXT.fetch_add(1, Ordering::Relaxed).to_string(), data));
                    }
                }
                if !pics.is_empty() {
                    row = json!({"role":"Pics","images":pics.iter().map(|p| &p.0).collect::<Vec<_>>()});
                }
            } else if let Some(text) = item["User"].as_str() {
                row = user_row(text, self.0.last().map_or(0, |(_, pics)| pics.len()));
            } else if item["Thought"].is_string() {
                // Match desktop: signal activity without forwarding private reasoning to the UI.
                row = json!({"role":"Thinking"});
            } else if let Some(seconds) = item["Elapsed"].as_u64() {
                row = json!({"role":"Elapsed","text":format!("用时 {} 分 {} 秒",seconds/60,seconds%60)});
            } else if item["Tool"].is_object() {
                let t = &item["Tool"];
                let purpose = s(&t["context"]["purpose"]);
                let title = s(&t["title"]);
                let summary = if !purpose.is_empty() {
                    purpose
                } else if !title.is_empty() {
                    title
                } else {
                    "工具调用"
                };
                let output = s(&t["text"]);
                let detail = if output.len() > 16000 {
                    format!(
                        "{}\n… 输出已截断",
                        &output[..output.floor_char_boundary(16000)]
                    )
                } else {
                    output.to_owned()
                };
                row = json!({"role":"Tool","id":t["id"],"text":summary,"command":title,"output":detail,"status":t["status"],"kind":t["kind"]});
            } else if let Some(plan) = item["Plan"].as_array() {
                let done = plan.iter().filter(|p| p["status"] == "completed").count();
                let detail = plan
                    .iter()
                    .map(|p| {
                        format!(
                            "{}  {}",
                            match s(&p["status"]) {
                                "completed" => "✓",
                                "in_progress" => "▶",
                                _ => "○",
                            },
                            s(&p["content"])
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                row = json!({"role":"Plan","text":format!("任务进度  {done}/{}",plan.len()),"output":detail,"status":if done==plan.len(){"completed"}else{"in_progress"}});
            } else if item["Permission"].is_object() {
                row = json!({"role":"审批","text":item["Permission"]["title"],"permission":item["Permission"]});
            } else {
                for k in ["Agent", "Notice"] {
                    if let Some(t) = item[k].as_str() {
                        row = json!({"role":k,"text":t});
                        // a plain note of the computer ("handed to a bot"), not a problem: marked "ℹ "
                        if let Some(note) = t.strip_prefix("ℹ ").filter(|_| k == "Notice") {
                            row = json!({"role":"Notice","text":note,"note":true});
                        }
                        if k == "Agent" {
                            row["blocks"] = markdown::blocks(t);
                            row["files"] = markdown::files(t);
                        }
                        break;
                    }
                }
            }
            self.0.push((row, pics));
        }
        Ok(V::Array(
            self.0
                .iter()
                .filter(|(row, _)| !row.is_null() && row["role"] != "Thinking")
                .map(|(row, _)| row.clone())
                .collect(),
        ))
    }
    fn activity(&self, view: &V) -> &'static str {
        let busy = rows(&view["threads"]).any(|t| t["id"] == view["thread"] && t["busy"] == true);
        if !busy {
            return "";
        }
        let turn = self
            .0
            .iter()
            .rev()
            .map(|(r, _)| r)
            .take_while(|r| r["role"] != "User" && r["role"] != "Elapsed");
        for row in turn {
            match s(&row["role"]) {
                "审批" if s(&row["permission"]["answer"]).is_empty() => return "等待你的确认",
                "Tool" if matches!(s(&row["status"]), "pending" | "in_progress") => {
                    return if row["kind"] == "execute" {
                        "正在执行命令"
                    } else {
                        "正在使用工具"
                    }
                }
                _ => {}
            }
        }
        match self.0.last().map(|(r, _)| s(&r["role"])) {
            Some("Agent") => "正在回复",
            _ => "正在思考",
        }
    }
    fn image(&self, id: &str) -> String {
        self.0
            .iter()
            .flat_map(|(_, pics)| pics)
            .find(|(key, _)| key == id)
            .map(|(_, data)| data.clone())
            .unwrap_or_default()
    }
}
fn outgoing_media(v: &V, view: &V) -> R<V> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let thread = s(&view["thread"]);
    if thread.is_empty() || v["thread"] != thread {
        return Err("会话已切换，请重新选择附件".into());
    }
    if view["hostVersion"].as_u64().unwrap_or_default() < 5 {
        return Err("请升级电脑端以发送附件".into());
    }
    let data = s(&v["data"]);
    if data.len() > 14_000_000 || s(&v["text"]).len() > 1024 * 1024 {
        return Err("附件或文字过大".into());
    }
    let bytes = STANDARD.decode(data).map_err(|_| "附件编码无效")?;
    if bytes.len() > 10 * 1024 * 1024 {
        return Err("附件不能超过 10 MB".into());
    }
    let name = match s(&v["kind"]) {
        "photo"
            if bytes.starts_with(b"\x89PNG\r\n\x1a\n")
                && bytes.len() >= 24
                && &bytes[12..16] == b"IHDR" =>
        {
            for n in [16, 20] {
                if !(1..=2000).contains(&u32::from_be_bytes(bytes[n..n + 4].try_into().unwrap())) {
                    return Err("图片尺寸超限".into());
                }
            }
            V::Null
        }
        "voice" if bytes.len() > 12 && &bytes[4..8] == b"ftyp" => json!(format!(
            "voice-{}.m4a",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
        )),
        _ => return Err("图片或录音格式无效".into()),
    };
    Ok(
        json!({"t":"attached","thread":thread,"text":s(&v["text"]),"items":[{"name":name,"data":data}]}),
    )
}

struct Link {
    channel: channel::Channel,
    start: Instant,
    connected: bool,
    lost: bool,
    attempt: u8,
    /// The conversation asked for (`watch`) and when: until its first items come, the screens say it is loading,
    /// and a request that is not answered is made again.
    loading: Option<(String, Instant)>,
}
impl Link {
    fn send(&mut self, msg: V) -> R<()> {
        if self.channel.send(&msg.to_string()) {
            Ok(())
        } else {
            Err("连接中".into())
        }
    }
    fn status(&self) -> &'static str {
        if !self.channel.is_direct() {
            return "平台中继";
        }
        match self.channel.direct_peer.map(|a| a.ip()) {
            Some(std::net::IpAddr::V4(ip)) if ip.is_private() || ip.is_loopback() => "局域网直连",
            _ => "公网直连",
        }
    }
    fn pump(&mut self, view: &mut V, items: &mut History) -> R<()> {
        if !self.connected && self.start.elapsed().as_secs() > 60 {
            return Err("连接超时".into());
        }
        if let Some((id, at)) = self.loading.clone() {
            if self.connected && at.elapsed() > Duration::from_secs(8) {
                self.send(json!({"t":"watch","thread":id}))?;
                self.loading = Some((id, Instant::now()));
            }
        }
        for event in self.channel.poll() {
            match event {
                channel::Event::Ready(_) => {
                    self.send(json!({"t":"hello","version":7,"name":"V9 Mobile"}))?
                }
                channel::Event::Direct(_) => {
                    if self.connected {
                        view["status"] = json!(self.status());
                    }
                }
                channel::Event::Closed(e) => {
                    self.lost = self.attempt < 3
                        && matches!(
                            e.as_str(),
                            "The direct connection was lost"
                                | "The connection was lost"
                                | "The other device disconnected"
                                | "Cannot reach the platform"
                                | "The connection request expired"
                        );
                    return Err(e);
                }
                channel::Event::Message(text) => {
                    let mut v: V = serde_json::from_str(&text).map_err(|e| e.to_string())?;
                    match s(&v["t"]) {
                        "welcome" | "threads" => {
                            if v["t"] == "welcome" {
                                view["hostVersion"] = v["version"].clone();
                            }
                            self.connected = true;
                            self.attempt = 0;
                            view["connected"] = json!(true);
                            view["status"] = json!(self.status());
                            view["threads"] = v["threads"].clone();
                            view["projects"] = v["projects"].clone();
                            view["agents"] = v["agents"].clone();
                            view["bots"] = if v["bots"].is_array() { v["bots"].clone() } else { json!([]) };
                            // a bot's conversation this phone asked the computer to make: open it once it is listed
                            if let Some(bot) = view["awaitBot"].as_str().map(str::to_string) {
                                let listed = rows(&view["bots"]).find(|b| b["id"] == bot.as_str()).and_then(|b| b["thread"].as_str()).map(str::to_string);
                                if let Some(t) = listed {
                                    view["newThread"] = json!(t);
                                    view["awaitBot"] = V::Null;
                                }
                            }
                            bots::decorate(view);
                            // a thread this phone asked the computer to start: open it once it is listed
                            if let Some(known) = view["awaitNew"].as_array() {
                                if let Some(t) = rows(&v["threads"]).find(|t| !known.contains(&t["id"])) {
                                    view["newThread"] = t["id"].clone();
                                    view["awaitNew"] = V::Null;
                                }
                            }
                        }
                        "items" if v["thread"] == view["thread"] => {
                            let from = v["from"].as_u64().unwrap_or(0) as usize;
                            self.loading = None;
                            view["loading"] = json!(false);
                            view["items"] = items.update(from, &mut v["items"])?;
                            bots::decorate(view);
                        }
                        "file_data" => {
                            // a picture the agent showed by file path: kept for the `image` op ("!" is a failure)
                            let key = format!("file:{}", s(&v["path"]));
                            let data = v["data"].as_str().map(str::to_string).unwrap_or_else(|| "!".into());
                            keep_picture(key, data);
                        }
                        "dictation" => {
                            view["dictation"] = json!({"id":v["id"],"text":v["text"],"error":v["error"]});
                        }
                        "voice_result" if v["thread"] == view["thread"] => {
                            view["voiceReply"] = v;
                        }
                        "bye" => return Err(s(&v["reason"]).into()),
                        _ => (),
                    }
                }
            }
        }
        update_run(view, items);
        Ok(())
    }
}
fn update_run(view: &mut V, items: &History) {
    let activity = items.activity(view);
    view["activity"] = json!(activity);
    if activity.is_empty() {
        view["run"] = V::Null;
        return;
    }
    let thread = rows(&view["threads"])
        .find(|t| t["id"] == view["thread"])
        .unwrap_or(&V::Null);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let start = thread["run_started_ms"]
        .as_u64()
        .filter(|t| *t > 0 && *t <= now)
        .or_else(|| view["run"]["start"].as_u64())
        .unwrap_or(now);
    let mut label = s(&thread["operation"]);
    if label.is_empty() {
        if let Some((row, _)) = items.0.last() {
            if row["role"] == "Tool" && matches!(s(&row["status"]), "pending" | "in_progress") {
                label = s(&row["text"]);
            }
        }
    }
    if label.is_empty() || activity == "等待你的确认" {
        label = activity;
    }
    let run = json!({"start":start,"label":label.chars().take(160).collect::<String>(),"queued":thread["queued"].as_u64().unwrap_or(0)});
    view["run"] = run;
}
fn inbox(v: &V) -> V {
    let mut result = vec![];
    let me = &v["me"];
    let tag = format!("@[{me}]");
    for m in rows(&v["members"]) {
        if m[3] == false {
            result.push(format!("审批 · {} 申请加入团队", s(&m[2])))
        }
    }
    for p in rows(&v["posts"]) {
        if p[8] == false {
            result.push(format!("待办 · {}", s(&p[3])))
        }
        if s(&p[4]).contains(&tag) || s(&p[3]).contains(&tag) {
            result.push(format!("{} 提到了你 · {}", s(&p[7]), s(&p[3])))
        }
    }
    for c in rows(&v["comments"]).collect::<Vec<_>>().into_iter().rev() {
        if s(&c[3]).contains(&tag) {
            result.push(format!(
                "{} 在评论中提到了你 · {}",
                s(&c[2]),
                s(&c[3]).replace(&tag, "@我")
            ))
        }
    }
    json!(result)
}
/// `v9m-` and 40 hex digits of a hash of the system's id for this phone; the id itself is not sent.
fn device_key(seed: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("v9-mobile-device:{seed}").as_bytes());
    format!("v9m-{}", digest.iter().take(20).map(|b| format!("{b:02x}")).collect::<String>())
}
/// Pictures that came from the computer or the web, by key (`file:/path`, `url:https://..`), as base64.
static PICTURES: LazyLock<Mutex<std::collections::HashMap<String, String>>> = LazyLock::new(Default::default);
fn keep_picture(key: String, data: String) {
    let mut all = PICTURES.lock().unwrap();
    // a few files at most, and not more than 64 MB of them
    if all.len() >= 24 || all.values().map(String::len).sum::<usize>() + data.len() > 64 << 20 {
        all.clear();
    }
    all.insert(key, data);
}
const PLATFORM: &str = "https://v9code.v8.hk";
/// The HTTP status of the last answer of the platform (0: none came), to tell a sign-in the platform no longer knows
/// from a platform that cannot be reached.
static LAST_STATUS: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);

struct App {
    claim: Option<(String, Instant)>,
    key: secure::Identity,
    /// What the platform knows this phone by: a hash of an id the system keeps for the device (see `identity`).
    device_key: String,
    token: String,
    id: String,
    link: Option<Link>,
    retry: Option<(String, Instant, u8)>,
    view: V,
    items: History,
    submitting: Option<(String, Instant)>,
    refresh: Instant,
    events: Option<tokio::sync::mpsc::Receiver<String>>,
    recent: Vec<String>,
    /// Picture keys already asked for (the computer, or the web), so each is fetched once.
    asked: std::collections::HashSet<String>,
    /// The conversations with platform agents (the second working mode).
    agent: agent::Hub,
    /// Where the app lets this core keep files (private to the app, not backed up); empty: nowhere.
    dir: String,
    /// The signed-in user: each user has a file of conversations of their own.
    user_id: String,
    saved_at: Instant,
}
impl Default for App {
    fn default() -> Self {
        Self {
            claim: None,
            key: secure::Identity::generate(),
            device_key: String::new(),
            token: String::new(),
            id: String::new(),
            link: None,
            retry: None,
            view: json!({"server":PLATFORM,"mode":"computer"}),
            items: History::default(),
            submitting: None,
            refresh: Instant::now(),
            events: None,
            recent: vec![],
            asked: Default::default(),
            agent: Default::default(),
            dir: String::new(),
            user_id: String::new(),
            saved_at: Instant::now(),
        }
    }
}
impl App {
    fn agent_mode(&self) -> bool {
        self.view["mode"] == "agent"
    }
    /// The file this user's conversations with platform agents are kept in.
    fn agents_file(&self) -> Option<std::path::PathBuf> {
        let ok = !self.dir.is_empty() && !self.user_id.is_empty() && self.user_id.bytes().all(|b| b.is_ascii_digit());
        ok.then(|| std::path::Path::new(&self.dir).join(format!("agent-chats-{}.json", self.user_id)))
    }
    /// Writes the conversations down now (a file that is replaced whole, so a crash leaves the old one).
    fn write_agents(&mut self) {
        self.saved_at = Instant::now();
        let Some(path) = self.agents_file() else { return };
        let text = self.agent.to_json().to_string();
        let tmp = path.with_extension("tmp");
        if std::fs::create_dir_all(&self.dir).is_ok() && std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
    /// Saves what changed: at once when `force`, else after a turn ended or when nothing was saved for two seconds.
    fn save_agents(&mut self, force: bool) {
        if !self.agent_mode() {
            return;
        }
        if force {
            self.agent.mark_dirty();
        }
        if self.agent.should_save(force || self.saved_at.elapsed() >= Duration::from_secs(2)) {
            self.write_agents();
        }
    }
    /// Takes back the conversations written down by an earlier run (or an earlier stay in this mode).
    fn load_agents(&mut self) {
        let Some(path) = self.agents_file() else { return };
        if let Some(saved) = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str::<V>(&t).ok()) {
            self.agent.restore(&saved);
        }
    }
    /// The first of the user's computers that can be controlled now.
    fn first_host(&self) -> Option<String> {
        rows(&self.view["devices"]).find(|d| d["online"] == true && d["allow_remote"] == true).and_then(|d| d["id"].as_str()).map(str::to_owned)
    }
    /// Switches between controlling a computer and chatting with a platform agent.
    fn set_mode(&mut self, mode: &str) -> R<()> {
        match mode {
            "agent" if !self.agent_mode() => {
                self.reset_link();
                self.view["mode"] = json!("agent");
                self.view["host"] = json!("agent");
                self.view["connected"] = json!(true);
                self.view["status"] = json!("平台智能体");
                self.view["projects"] = json!([]);
                self.refresh()?;
                self.load_agents();
                self.view["threads"] = self.agent.threads();
                self.view["agents"] = self.agent.agents();
            }
            "computer" if self.agent_mode() => {
                // what was said is kept: the conversations come back when this mode is chosen again
                self.agent.mark_dirty();
                self.save_agents(true);
                self.agent.clear();
                self.reset_link();
                self.view["mode"] = json!("computer");
                self.view["host"] = V::Null;
                self.refresh()?;
                if let Some(host) = self.first_host() {
                    self.connect(&host)?;
                }
            }
            "agent" | "computer" => {}
            _ => return Err("未知的工作模式".into()),
        }
        Ok(())
    }
    /// Shows the conversation `id` of the agent mode (its items as the screens take them).
    fn show_conversation(&mut self, id: &str) -> R<()> {
        let items = self.agent.items(id).ok_or("对话已不存在")?.clone();
        self.view["items"] = self.items.update(0, &mut V::Array(items))?;
        Ok(())
    }
    /// What the agent mode does with the operations the screens send.
    fn agent_op(&mut self, op: &str, v: &V) -> R<()> {
        let result = self.agent_do(op, v);
        // what the user did is kept at once (even when it failed halfway: it may have changed something)
        if matches!(op, "new_thread" | "send" | "answer" | "switch_agent" | "delete_thread" | "save") {
            self.save_agents(true);
        }
        result
    }
    fn agent_do(&mut self, op: &str, v: &V) -> R<()> {
        let thread = s(&self.view["thread"]).to_string();
        match op {
            // the app went to the background: nothing may wait for the next change
            "save" => {}
            "new_thread" => {
                let preset = v["agent"].as_str().filter(|p| !p.is_empty());
                let id = self.agent.open(preset, PLATFORM, &self.token)?;
                self.view["threads"] = self.agent.threads();
                self.view["newThread"] = json!(id);
            }
            "watch" => {
                let id = s(&v["id"]).to_string();
                self.agent.items(&id).ok_or("对话已不存在")?;
                self.items.clear();
                self.view["approval"] = V::Null;
                self.view["activity"] = V::Null;
                self.view["run"] = V::Null;
                self.view["thread"] = json!(id);
                self.view["newThread"] = V::Null;
                self.show_conversation(&id)?;
            }
            "back" => {
                self.items.clear();
                self.view["approval"] = V::Null;
                self.view["items"] = json!([]);
                self.view["activity"] = V::Null;
                self.view["run"] = V::Null;
                self.view["thread"] = V::Null;
                self.view["newThread"] = V::Null;
            }
            "send" => {
                // the screens send only the text: it goes to the conversation that is open (a thread they name must be it)
                if thread.is_empty() || v["thread"].as_str().is_some_and(|t| !t.is_empty() && t != thread) {
                    return Err("会话已切换，请重新发送".into());
                }
                self.agent.send(&thread, s(&v["text"]), PLATFORM, &self.token)?;
                self.view["sent"] = v["text"].clone();
                self.view["threads"] = self.agent.threads();
                self.show_conversation(&thread)?;
            }
            "cancel" => {
                let start = self.view["run"]["start"].as_u64().ok_or("当前任务已结束")?;
                if v["thread"] != self.view["thread"] || s(&v["start"]) != start.to_string() {
                    return Err("任务已切换，未发送停止请求".into());
                }
                self.agent.cancel(&thread)?;
            }
            "answer" => {
                self.sync_approval();
                let p = self.view["approval"].clone();
                let req = s(&v["req"]);
                if req.is_empty() || p["req"] != req || v["thread"] != self.view["thread"] || v["title"] != p["title"] {
                    return Err("该审批已处理或会话已切换".into());
                }
                let option = if v["decline"] == "yes" {
                    None
                } else {
                    let choice = s(&v["option"]);
                    if !rows(&p["options"]).any(|o| o["id"] == choice) {
                        return Err("无效的审批选项".into());
                    }
                    Some(choice)
                };
                self.agent.answer(&thread, req, option)?;
                self.view["threads"] = self.agent.threads();
                self.show_conversation(&thread)?;
                self.sync_approval();
            }
            "choose" => {
                if v["thread"] != self.view["thread"] {
                    return Err("当前会话已切换，未更改".into());
                }
                self.agent.choose(&thread, s(&v["kind"]), s(&v["value"]))?;
                self.view["threads"] = self.agent.threads();
            }
            "switch_agent" => {
                if v["thread"] != self.view["thread"] || thread.is_empty() {
                    return Err("当前会话已切换，未更改".into());
                }
                self.agent.switch(&thread, s(&v["connection"]), PLATFORM, &self.token)?;
                self.view["threads"] = self.agent.threads();
                self.show_conversation(&thread)?;
            }
            "delete_thread" => {
                let id = s(&v["id"]).to_string();
                self.agent.remove(&id)?;
                if id == thread {
                    // the screens go back to the list
                    self.items.clear();
                    self.view["approval"] = V::Null;
                    self.view["items"] = json!([]);
                    self.view["activity"] = V::Null;
                    self.view["run"] = V::Null;
                    self.view["thread"] = V::Null;
                }
                self.view["threads"] = self.agent.threads();
            }
            "media" | "voice" | "dictate" => return Err("平台智能体暂不支持图片和语音，请输入文字".into()),
            "answer_question" => return Err("这个问题已处理或已失效".into()),
            "connect" => return Err("请先在「设置」切换到控制电脑模式".into()),
            _ => {}
        }
        Ok(())
    }
    /// Once a tick in the agent mode: what the workers reported.
    fn pump_agents(&mut self) -> R<()> {
        let changed = self.agent.pump();
        let thread = s(&self.view["thread"]).to_string();
        if !thread.is_empty() && changed.contains(&thread) {
            self.show_conversation(&thread)?;
            if let Some(note) = self.agent.take_note(&thread) {
                self.view["note"] = json!(note);
            }
        }
        self.view["threads"] = self.agent.threads();
        update_run(&mut self.view, &self.items);
        self.save_agents(false);
        Ok(())
    }
    fn sync_approval(&mut self) {
        let thread = &self.view["thread"];
        let active = thread.is_string()
            && rows(&self.view["threads"]).any(|t| t["id"] == *thread && t["busy"] == true);
        let mut approval = V::Null;
        if active {
            for (row, _) in self.items.0.iter().rev() {
                if row["role"] == "User" || row["role"] == "Elapsed" {
                    break;
                }
                let p = &row["permission"];
                if !s(&p["req"]).is_empty() && p["answer"].is_null() {
                    approval = p.clone();
                }
            }
        }
        if let Some((req, at)) = &self.submitting {
            if approval["req"] != *req {
                self.submitting = None
            } else if at.elapsed() >= Duration::from_secs(15) {
                self.submitting = None;
                self.view["note"] = json!("尚未收到电脑确认，请核对电脑上的审批状态");
            } else {
                approval["waiting"] = json!(true);
            }
        }
        self.view["approval"] = approval;
    }
    fn answer(&mut self, v: &V) -> R<()> {
        self.sync_approval();
        let p = &self.view["approval"];
        let req = s(&v["req"]);
        if self.submitting.is_some() {
            return Err("正在等待电脑确认".into());
        }
        if req.is_empty()
            || p["req"] != req
            || v["thread"] != self.view["thread"]
            || v["host"] != self.view["host"]
            || v["title"] != p["title"]
        {
            return Err("该审批已处理或会话已切换".into());
        }
        let option = if v["decline"] == "yes" {
            V::Null
        } else {
            let choice = s(&v["option"]);
            if choice.is_empty() || !rows(&p["options"]).any(|o| o["id"] == choice) {
                return Err("无效的审批选项".into());
            }
            json!(choice)
        };
        self.link
            .as_mut()
            .ok_or("请先连接电脑")?
            .send(json!({"t":"answer","thread":self.view["thread"],"req":req,"option":option}))?;
        self.submitting = Some((req.to_owned(), Instant::now()));
        self.sync_approval();
        Ok(())
    }
    fn api(&self, path: &str, data: V) -> R<V> {
        Self::request(&self.token, path, data, 15)
    }
    fn request(token: &str, path: &str, data: V, timeout: u64) -> R<V> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(timeout)))
            .http_status_as_error(false)
            .build()
            .into();
        let mut b = ureq::http::Request::builder()
            .uri(format!("{}/api/{path}", PLATFORM))
            .header("Content-Type", "application/json");
        if !token.is_empty() {
            b = b.header("Authorization", format!("Bearer {}", token))
        }
        let req = if data.is_null() {
            b.method("GET").body(String::new())
        } else {
            b.method("POST").body(data.to_string())
        };
        LAST_STATUS.store(0, std::sync::atomic::Ordering::Relaxed);
        let mut r = agent
            .run(req.map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        LAST_STATUS.store(r.status().as_u16(), std::sync::atomic::Ordering::Relaxed);
        let v: V = serde_json::from_str(
            &r.body_mut()
                .with_config()
                .limit(8_000_000)
                .read_to_string()
                .map_err(|e| e.to_string())?,
        )
        .map_err(|_| "平台响应异常")?;
        if !r.status().is_success() {
            let message = v["message"].as_str().unwrap_or("登录失效或服务不可用");
            // the platform answers in English; what a person can do about these is told here
            return Err(match message {
                m if m.contains("devices per account") => "此账号的设备数已达上限，请先在电脑端「设置 → 账号」里解绑不用的设备".into(),
                "too many requests, try again later" => "验证码获取或验证太频繁，每个号码每天最多获取 50 次，请稍后再试".into(),
                m if m.starts_with("a code was just sent") => {
                    let secs: String = m.chars().filter(|c| c.is_ascii_digit()).collect();
                    format!("验证码刚发送过，请 {secs} 秒后再试")
                }
                m if m.contains("could not be sent") => "验证码发送失败，请稍后重试".into(),
                m if m.contains("code is wrong") => "验证码不正确、已过期或已使用，请重新获取".into(),
                m if m.contains("invalid phone") => "请输入正确的 11 位手机号".into(),
                m => m.to_string(),
            });
        }
        Ok(v)
    }
    /// The base64 of a picture for the apps: chat pictures by id, others by key. Empty while it is on its way; "!" when it
    /// cannot be had. The apps ask again until it is there.
    fn image(&mut self, id: &str) -> String {
        if let Some(path) = id.strip_prefix("file:") {
            if let Some(data) = PICTURES.lock().unwrap().get(id) {
                return data.clone();
            }
            if self.agent_mode() {
                // the agent's own machine is not reachable from here
                return "!".into();
            }
            if self.asked.insert(id.to_string()) {
                let thread = s(&self.view["thread"]).to_string();
                let sent = self.link.as_mut().is_some_and(|l| l.send(json!({"t":"fetch_file","thread":thread,"path":path})).is_ok());
                if !sent {
                    self.asked.remove(id);
                }
            }
            return String::new();
        }
        if let Some(url) = id.strip_prefix("url:") {
            if let Some(data) = PICTURES.lock().unwrap().get(id) {
                return data.clone();
            }
            if url.starts_with("https://") && url.len() <= 2000 && self.asked.insert(id.to_string()) {
                let (key, url) = (id.to_string(), url.to_string());
                std::thread::spawn(move || {
                    use base64::{engine::general_purpose::STANDARD, Engine};
                    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).http_status_as_error(false).build().into();
                    let got = agent.get(&url).call().ok().filter(|r| r.status().is_success()).and_then(|mut r| r.body_mut().with_config().limit(8_000_000).read_to_vec().ok());
                    keep_picture(key, got.map(|b| STANDARD.encode(b)).unwrap_or_else(|| "!".into()));
                });
            } else if !url.starts_with("https://") {
                return "!".into();
            }
            return String::new();
        }
        self.items.image(id)
    }
    fn reset_link(&mut self) {
        self.retry = None;
        self.link = None;
        self.view["connected"] = json!(false);
        self.items.clear();
        self.submitting = None;
        self.view["approval"] = V::Null;
        for k in [
            "thread", "threads", "projects", "agents", "bots", "participants", "loading", "awaitBot", "awaitNew", "newThread", "items", "host", "activity", "run",
        ] {
            self.view[k] = V::Null
        }
        self.view["status"] = json!("未连接")
    }
    fn refresh(&mut self) -> R<()> {
        self.refresh = Instant::now();
        let d = self.api("devices", V::Null)?;
        self.view["pushProviders"] = d["pushProviders"].clone();
        self.view["devices"] = json!(rows(&d["devices"])
            .filter(|x| x["kind"] == "client" && x["id"] != self.id)
            .collect::<Vec<_>>());
        // the agents the platform gave this user, and the efforts it allows them
        if let Ok(p) = self.api("presets", V::Null) {
            self.agent.set_presets(&p["presets"]);
            self.view["platformAgents"] = self.agent.agents();
            if self.agent_mode() {
                self.view["agents"] = self.agent.agents();
            }
        }
        if let Ok(me) = self.api("me", V::Null) {
            self.agent.set_efforts(&me["user"]["allowed_efforts"]);
        }
        match self.api("teams", V::Null) {
            Ok(data) => {
                let mut messages = inbox(&data);
                if let Some(list) = messages.as_array_mut() {
                    list.splice(0..0, self.recent.iter().map(|t| json!(t)));
                }
                self.view["messages"] = messages;
            }
            Err(e) => self.view["note"] = json!(format!("团队消息刷新失败 · {e}")),
        }
        Ok(())
    }
    fn connect(&mut self, host: &str) -> R<()> {
        self.reset_link();
        let v = self.api("tunnels", json!({"to":host,"purpose":"acp"}))?;
        let tunnel = s(&v["tunnel"]);
        let peer = secure::parse_public(s(&v["peer_public_key"])).ok_or("设备密钥无效")?;
        let bound = channel::Bound {
            tunnel: tunnel.into(),
            controller: self.id.clone(),
            controlled: host.into(),
        };
        let pipe = pipe::open(PLATFORM, &self.token, tunnel, Arc::new(|| {}));
        let token = self.token.clone();
        let upgrade = channel::Upgrade {
            repaint: Arc::new(|| {}),
            options: Arc::new(move || {
                let token = token.clone();
                direct::Options::new(Box::new(move || {
                    let data = App::request(&token, "stun", V::Null, 3).unwrap_or_default();
                    rows(&data["servers"])
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                }))
            }),
        };
        let channel = channel::Channel::controller(pipe, self.key.clone(), peer, bound)
            .map_err(|e| e.0)?
            .with_direct(upgrade);
        self.link = Some(Link {
            channel,
            connected: false,
            lost: false,
            attempt: 0,
            start: Instant::now(),
            loading: None,
        });
        self.view["host"] = json!(host);
        self.view["status"] = json!(format!(
            "请在电脑核对安全码并允许连接 · {}",
            secure::safety_code(&self.key.public_bytes(), &peer)
        ));
        Ok(())
    }
    fn schedule_retry(&mut self, host: String, attempt: u8) {
        self.reset_link();
        let delay = Duration::from_secs(2 << attempt);
        self.retry = Some((host, Instant::now() + delay, attempt));
        self.view["status"] = json!("连接中断，正在重连");
    }
    /// What the apps keep in their secure store to stay signed in after the process is gone: the platform's token for
    /// this phone, who is signed in, and how the phone was working (the mode and the computer).
    fn session_json(&self) -> String {
        json!({
            "token": self.token, "id": self.id, "user_id": self.user_id,
            "name": self.view["user"], "avatar": self.view["avatar"],
            "mode": self.view["mode"],
            "host": if self.agent_mode() { V::Null } else { self.view["host"].clone() },
        })
        .to_string()
    }
    fn act(&mut self, v: V) -> R<()> {
        let op = s(&v["op"]).to_string();
        let result = self.act_inner(v);
        // handed over once, when it is made or changes (like the key); an empty one tells the apps to forget it
        if !self.token.is_empty() && matches!(op.as_str(), "login" | "poll_login" | "resume" | "mode" | "connect") {
            self.view["session"] = json!(self.session_json());
        }
        result
    }
    /// Signs in again with what an earlier run kept (see `session_json`), without asking for a code.
    fn resume(&mut self, saved: &str) -> R<()> {
        let Ok(saved) = serde_json::from_str::<V>(saved) else { return Ok(()) };
        let (token, id, user_id) = (s(&saved["token"]), s(&saved["id"]), s(&saved["user_id"]));
        if token.is_empty() || id.is_empty() {
            return Ok(());
        }
        self.token = token.into();
        self.id = id.into();
        self.user_id = user_id.into();
        self.events = Some(events::listen(PLATFORM, &self.token));
        let avatar = saved["avatar"].as_str().filter(|u| u.starts_with("https://") && u.len() <= 500 && !u.contains(char::is_whitespace));
        self.view = json!({"user":saved["name"],"avatar":avatar,"signed":true,"status":"未连接","server":PLATFORM,"mode":"computer"});
        if let Err(e) = self.refresh() {
            if LAST_STATUS.load(std::sync::atomic::Ordering::Relaxed) == 401 {
                // the platform no longer knows this sign-in: forget it, keeping the phone's key and where files go
                let (dir, key, device_key) = (std::mem::take(&mut self.dir), self.key.clone(), std::mem::take(&mut self.device_key));
                *self = Self::default();
                (self.dir, self.key, self.device_key) = (dir, key, device_key);
                self.view["session"] = json!("");
                return Err("登录已失效，请重新登录".into());
            }
            // no way to the platform now: stay signed in, the next refresh tries again
            self.view["note"] = json!(format!("暂时连不上服务器 · {e}"));
            return Ok(());
        }
        if saved["mode"] == "agent" {
            return self.set_mode("agent");
        }
        let wanted = s(&saved["host"]).to_string();
        let online = |h: &str| rows(&self.view["devices"]).any(|d| d["id"] == h && d["online"] == true && d["allow_remote"] == true);
        let host = if !wanted.is_empty() && online(&wanted) { Some(wanted) } else { self.first_host() };
        if let Some(h) = host {
            self.connect(&h)?;
        }
        Ok(())
    }
    fn act_inner(&mut self, v: V) -> R<()> {
        let op = s(&v["op"]);
        if op != "identity" {
            // the private key goes to the app's secure store once, not with every poll
            self.view.as_object_mut().map(|o| o.remove("identity"));
            self.view.as_object_mut().map(|o| o.remove("session"));
        }
        match op {
            "identity" if self.token.is_empty() => {
                // The phone keeps its key between launches, so the computer sees the same device and
                // does not ask to allow it again. A damaged or missing copy gets a fresh key.
                if let Ok(saved) = serde_json::from_str::<secure::Identity>(s(&v["saved"])) {
                    if saved.is_valid() {
                        self.key = saved;
                    }
                }
                self.view["identity"] = json!(serde_json::to_string(&self.key).unwrap_or_default());
                self.dir = s(&v["dir"]).to_string();
                // The phone is known by a fingerprint the app gets from the system (Android: the Android id; iPhone:
                // an id kept in the Keychain, first taken from the vendor id), so reinstalling does not make a new device.
                let seed = s(&v["seed"]).trim();
                self.device_key = if seed.len() >= 8 { device_key(seed) } else { String::new() };
            }
            "resume" if self.token.is_empty() => self.resume(s(&v["saved"]))?,
            "mode" => self.set_mode(s(&v["value"]))?,
            // the apps say they are going to the background: only the platform-agent mode has something to keep
            "save" if !self.agent_mode() => {}
            "new_thread" | "watch" | "back" | "send" | "cancel" | "answer" | "choose" | "switch_agent" | "media" | "voice" | "dictate"
            | "answer_question" | "connect" | "refresh_agents" | "delete_thread" | "save"
                if self.agent_mode() =>
            {
                self.agent_op(op, &v)?
            }
            "sms" => {
                self.api("auth/phone/send", json!({"phone":v["phone"]}))?;
                self.view["note"] = json!("验证码已发送")
            }
            "scan" if self.token.is_empty() => {
                let ticket = s(&v["ticket"]);
                if !ticket.starts_with("v9pair_") || ticket.len() != 50 {
                    return Err("请扫描桌面端配对二维码".into());
                }
                let scan = self.api("mobile/scan", json!({"ticket":ticket}))?;
                let secret = s(&scan["claim"]);
                if secret.is_empty() || s(&scan["code"]).len() != 6 {
                    return Err("配对响应无效".into());
                }
                self.claim = Some((secret.into(), Instant::now()));
                self.view["pairCode"] = scan["code"].clone();
            }
            "cancel_scan" => {
                self.view["pairCode"] = V::Null;
                if let Some((claim, _)) = self.claim.take() {
                    self.api("mobile/cancel", json!({"claim":claim}))?;
                }
            }
            "login" | "poll_login" => {
                // without a seed (an old app) the key of the pair stands in, as before
                let (client_key, previous) = if self.device_key.is_empty() { (self.key.public.clone(), V::Null) } else { (self.device_key.clone(), json!(self.key.public)) };
                let device = json!({"client_key":client_key,"previous_client_key":previous,"public_key":self.key.public,"name":"V9 Mobile","kind":"web","platform":std::env::consts::OS});
                let login = if op == "poll_login" {
                    let Some((secret, start)) = &self.claim else {
                        return Ok(());
                    };
                    if start.elapsed().as_secs() >= 90 {
                        self.claim = None;
                        self.view["pairCode"] = V::Null;
                        return Err("配对已过期，请刷新后重扫".into());
                    }
                    let response =
                        self.api("mobile/login", json!({"claim":secret,"device":device}));
                    match response {
                        Ok(r) if r["pending"] == true => return Ok(()),
                        Ok(r) => r,
                        Err(e) => {
                            self.claim = None;
                            self.view["pairCode"] = V::Null;
                            return Err(format!("配对已取消、过期或连接中断，请重新扫码 · {e}"));
                        }
                    }
                } else {
                    self.api(
                        "auth/phone/verify",
                        json!({"phone":v["phone"],"code":v["code"],"device":device}),
                    )?
                };
                self.claim = None;
                if s(&login["token"]).is_empty() || s(&login["device"]["id"]).is_empty() {
                    return Err("登录响应无效".into());
                }
                self.token = s(&login["token"]).into();
                self.events = Some(events::listen(PLATFORM, &self.token));
                self.id = s(&login["device"]["id"]).into();
                self.user_id = login["user"]["id"].as_u64().map(|n| n.to_string()).unwrap_or_default();
                // only a plain https address is handed to the apps for drawing; anything else shows the default avatar
                let avatar = login["user"]["avatar_url"].as_str().filter(|u| u.starts_with("https://") && u.len() <= 500 && !u.contains(char::is_whitespace));
                self.view = json!({"user":login["user"]["display_name"],"avatar":avatar,"signed":true,"status":"未连接","server":PLATFORM,"mode":"computer"});
                self.refresh()?;
                let host = login["host"]
                    .as_str()
                    .or_else(|| {
                        rows(&self.view["devices"])
                            .find(|d| d["online"] == true && d["allow_remote"] == true)
                            .and_then(|d| d["id"].as_str())
                    })
                    .map(str::to_owned);
                if let Some(h) = host {
                    self.connect(&h)?
                }
            }
            "connect" => self.connect(s(&v["id"]))?,
            "refresh" => self.refresh()?,
            "logout" => {
                let result = self.api("auth/logout", json!({}));
                // another person may sign in on this phone next: the conversations go with this sign-in
                if let Some(path) = self.agents_file() {
                    let _ = std::fs::remove_file(path);
                }
                let dir = std::mem::take(&mut self.dir);
                *self = Self::default();
                self.dir = dir;
                result?;
            }
            "push" if !self.token.is_empty() => {
                let r = self.api(
                    "mobile/push",
                    json!({"provider":v["provider"],"token":v["token"],"installation":v["installation"]}),
                )?;
                self.view["pushChannel"] = if r["registered"] == true {
                    v["provider"].clone()
                } else {
                    V::Null
                };
                self.view["push"] = json!(if r["registered"] != true {
                    "已关闭"
                } else if r["enabled"] == true {
                    "已开启"
                } else {
                    "设备已登记，平台尚未启用推送"
                });
            }
            "tick" => {
                if self.claim.is_some() {
                    return self.act(json!({"op":"poll_login"}));
                }
                if self
                    .retry
                    .as_ref()
                    .is_some_and(|(_, at, _)| Instant::now() >= *at)
                {
                    let (host, _, attempt) = self.retry.take().unwrap();
                    if let Err(e) = self.connect(&host) {
                        if attempt >= 2 {
                            return Err(e);
                        }
                        self.schedule_retry(host, attempt + 1);
                    } else if let Some(link) = self.link.as_mut() {
                        link.attempt = attempt + 1;
                    }
                }
                if let Some(link) = &mut self.link {
                    if let Err(e) = link.pump(&mut self.view, &mut self.items) {
                        if link.lost {
                            let attempt = link.attempt;
                            self.schedule_retry(s(&self.view["host"]).to_owned(), attempt);
                            return Ok(());
                        }
                        self.reset_link();
                        return Err(e);
                    }
                }
                if self.agent_mode() {
                    self.pump_agents()?;
                }
                self.sync_approval();
                let mut changed = false;
                if let Some(events) = &mut self.events {
                    while let Ok(body) = events.try_recv() {
                        changed = true;
                        if !body.is_empty() {
                            self.recent.insert(0, body);
                            self.recent.truncate(50);
                        }
                    }
                }
                if !self.token.is_empty() && (changed || self.refresh.elapsed().as_secs() >= 30) {
                    self.refresh()?
                }
            }
            "voice" => {
                if v["thread"] != self.view["thread"]
                    || !self
                        .items
                        .0
                        .iter()
                        .any(|(r, _)| r["voice"].is_string() && r["voice"] == v["name"])
                {
                    return Err("语音已失效".into());
                }
                if self.view["hostVersion"].as_u64().unwrap_or(0) < 8 {
                    return Err("请升级电脑客户端后播放语音".into());
                }
                self.link.as_mut().ok_or("电脑未连接")?.send(json!({"t":"voice","thread":v["thread"],"name":v["name"],"transcribe":v["mode"]=="text"}))?;
            }
            "media" => {
                let msg = outgoing_media(&v, &self.view)?;
                self.link.as_mut().ok_or("请先连接电脑")?.send(msg)?;
                self.view["sent"] = v["text"].clone();
                self.view["mediaSent"] = v["token"].clone();
            }
            "answer" => self.answer(&v)?,
            "delete_thread" => {
                // the computer deletes it (and its sub-threads) as if the user had, from protocol version 4
                let id = s(&v["id"]);
                if !rows(&self.view["threads"]).any(|t| t["id"] == id) {
                    return Err("会话已不存在".into());
                }
                if self.view["hostVersion"].as_u64().unwrap_or(0) < 4 {
                    return Err("请升级电脑端后再删除会话".into());
                }
                let open = self.view["thread"] == id;
                let l = self.link.as_mut().ok_or("请先连接电脑")?;
                if open {
                    l.send(json!({"t":"unwatch","thread":id}))?;
                }
                l.send(json!({"t":"delete_thread","thread":id}))?;
                if open {
                    self.items.clear();
                    self.submitting = None;
                    for k in ["approval", "activity", "run", "thread"] {
                        self.view[k] = V::Null;
                    }
                    self.view["items"] = json!([]);
                }
                // gone from the list now; the computer's own list comes next
                if let Some(list) = self.view["threads"].as_array_mut() {
                    list.retain(|t| t["id"] != id);
                }
            }
            "choose" => {
                let kind = s(&v["kind"]);
                if !["mode", "model", "effort"].contains(&&*kind)
                    || v["thread"] != self.view["thread"]
                {
                    return Err("当前会话已切换，未更改".into());
                }
                self.link.as_mut().ok_or("请先连接电脑")?.send(
                    json!({"t":"choose","thread":v["thread"],"kind":kind,"value":v["value"]}),
                )?;
                if let Some(t) = self.view["threads"].as_array_mut().and_then(|a| {
                    a.iter_mut().find(|t| t["id"] == v["thread"])
                }) {
                    t["choices"][&kind]["current"] = v["value"].clone();
                }
            }
            "dictate" => {
                // hold to talk: the computer turns the recording into text (its model is better than the phone's)
                let (id, data) = (s(&v["id"]), s(&v["data"]));
                if id.is_empty() || id.len() > 64 || data.is_empty() || data.len() > 4 << 20 {
                    return Err("录音无效".into());
                }
                if self.view["hostVersion"].as_u64().unwrap_or(0) < 11 {
                    return Err("电脑端版本过旧，请先更新电脑端".into());
                }
                self.view["dictation"] = V::Null;
                self.link.as_mut().ok_or("请先连接电脑")?.send(json!({"t":"dictate","id":id,"data":data}))?;
            }
            "answer_question" => {
                // the title names the question; one that was answered elsewhere is no longer listed
                let title = s(&v["title"]).to_string();
                let thread = rows(&self.view["threads"]).find(|t| t["id"] == v["thread"]);
                if v["thread"] != self.view["thread"]
                    || !thread.is_some_and(|t| rows(&t["questions"]).any(|q| q["title"] == title.as_str()))
                {
                    return Err("这个问题已处理或已失效".into());
                }
                let text = if v["dismiss"] == "1" { V::Null } else { json!(s(&v["text"])) };
                self.link.as_mut().ok_or("请先连接电脑")?.send(
                    json!({"t":"answer_question","thread":v["thread"],"title":title,"text":text}),
                )?;
                if let Some(list) = self.view["threads"].as_array_mut().and_then(|a| a.iter_mut().find(|t| t["id"] == v["thread"])).and_then(|t| t["questions"].as_array_mut()) {
                    list.retain(|q| q["title"] != title.as_str());
                }
            }
            "switch_agent" => {
                let id = s(&v["connection"]);
                let thread = rows(&self.view["threads"]).find(|t| t["id"] == v["thread"]);
                if v["thread"] != self.view["thread"]
                    || !rows(&self.view["agents"]).any(|a| a["id"] == id)
                    || thread.is_none_or(|t| t["busy"] == true)
                {
                    return Err("当前不能切换 Agent".into());
                }
                self.link.as_mut().ok_or("请先连接电脑")?.send(
                    json!({"t":"switch_agent","thread":v["thread"],"connection":id}),
                )?;
                if let Some(t) = self.view["threads"].as_array_mut().and_then(|a| a.iter_mut().find(|t| t["id"] == v["thread"])) {
                    t["connection"] = json!(id);
                }
            }
            "new_thread" => {
                if self.view["awaitNew"].is_array() {
                    return Err("正在创建会话".into());
                }
                let project = v["project_id"].as_str().filter(|p| !p.is_empty());
                let agent = v["agent"].as_str().filter(|p| !p.is_empty());
                if project.is_some_and(|p| !rows(&self.view["projects"]).any(|x| x["id"] == p))
                    || agent.is_some_and(|a| !rows(&self.view["agents"]).any(|x| x["id"] == a))
                {
                    return Err("项目或 Agent 已不存在".into());
                }
                let known: Vec<V> = rows(&self.view["threads"]).map(|t| t["id"].clone()).collect();
                self.link.as_mut().ok_or("请先连接电脑")?.send(
                    json!({"t":"new_thread","project_id":project,"agent":agent}),
                )?;
                self.view["awaitNew"] = json!(known);
            }
            "cancel" => {
                // A queued tap must never stop a different thread or a newer turn.
                let start = self.view["run"]["start"].as_u64().ok_or("当前任务已结束")?;
                if v["thread"] != self.view["thread"]
                    || v["host"] != self.view["host"]
                    || s(&v["start"]) != start.to_string()
                {
                    return Err("任务已切换，未发送停止请求".into());
                }
                self.link
                    .as_mut()
                    .ok_or("请先连接电脑")?
                    .send(json!({"t":"cancel","thread":v["thread"]}))?;
            }
            "open_bot" => {
                if self.view["hostVersion"].as_u64().unwrap_or(0) < 13 {
                    return Err("请升级电脑客户端后使用机器人".into());
                }
                let id = s(&v["id"]).to_string();
                let thread = rows(&self.view["bots"]).find(|b| b["id"] == id.as_str()).ok_or("机器人已不存在")?["thread"].as_str().map(str::to_string);
                match thread {
                    Some(thread) => self.act(json!({"op":"watch","id":thread}))?,
                    None => {
                        // the computer makes the bot's conversation and lists it
                        self.link.as_mut().ok_or("请先连接电脑")?.send(json!({"t":"open_bot","bot":id}))?;
                        self.view["awaitBot"] = json!(id);
                    }
                }
            }
            "watch" | "back" | "send" => {
                let l = self.link.as_mut().ok_or("请在「设置」中连接电脑")?;
                if op == "watch" || op == "back" {
                    if self.view["thread"].is_string() {
                        l.send(json!({"t":"unwatch","thread":self.view["thread"]}))?
                    }
                    self.items.clear();
                    self.submitting = None;
                    self.view["approval"] = V::Null;
                    self.view["items"] = json!([]);
                    self.view["activity"] = V::Null;
                    self.view["run"] = V::Null;
                    self.view["thread"] = v["id"].clone();
                    self.view["newThread"] = V::Null;
                    l.loading = None;
                    self.view["loading"] = json!(false);
                    if op == "watch" {
                        l.send(json!({"t":"watch","thread":v["id"]}))?;
                        l.loading = Some((s(&v["id"]).to_string(), Instant::now()));
                        self.view["loading"] = json!(true);
                    }
                } else {
                    l.send(json!({"t":op,"thread":self.view["thread"],"text":v["text"],"req":v["req"],"option":v["option"]}))?;
                    if op == "send" {
                        self.view["sent"] = v["text"].clone()
                    }
                }
            }
            _ => return Err("未知操作".into()),
        }
        Ok(())
    }
}
fn call(input: &str) -> String {
    static APP: LazyLock<Mutex<App>> = LazyLock::new(|| {
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let _ = provider.install_default();
        Mutex::new(App::default())
    });
    let mut app = APP.lock().unwrap();
    let v: V = serde_json::from_str(input).unwrap_or_default();
    if v["op"] == "image" {
        return app.image(s(&v["id"]));
    }
    // A poll with no change should not re-serialize the entire conversation.
    let tick = v["op"] == "tick";
    let previous = if tick {
        let history = app.view.as_object_mut().and_then(|o| o.remove("items"));
        Some((app.view.clone(), history))
    } else {
        None
    };
    if !tick {
        app.view["note"] = V::Null;
        app.view["mediaSent"] = V::Null;
        app.view["sent"] = V::Null
    }
    if let Err(e) = app.act(v) {
        app.view["note"] = json!(e)
    }
    if let Some((old, history)) = previous {
        let unchanged = app.view == old;
        if app.view.get("items").is_none() && old["thread"] == app.view["thread"] {
            if let Some(history) = history {
                app.view["items"] = history;
            }
            if unchanged {
                return String::new();
            }
            // what changed without the items at hand (the list of threads, the bots) is brought to them now
            bots::decorate(&mut app.view);
        }
    }
    let out = app.view.to_string();
    if let Some(obj) = app.view.as_object_mut() {
        obj.remove("voiceReply");
    }
    out
}
#[no_mangle]
pub unsafe extern "C" fn v9_call(p: *const c_char) -> *mut c_char {
    CString::new(call(&CStr::from_ptr(p).to_string_lossy()))
        .unwrap()
        .into_raw()
}
#[no_mangle]
pub unsafe extern "C" fn v9_free(p: *mut c_char) {
    drop(CString::from_raw(p))
}
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_hk_v8_v9_MainActivity_call(
    mut env: jni::JNIEnv,
    _: jni::objects::JObject,
    input: jni::objects::JString,
) -> jni::sys::jstring {
    let input: String = env.get_string(&input).unwrap().into();
    env.new_string(call(&input)).unwrap().into_raw()
}

#[cfg(test)]
mod mobile_tests {
    use super::*;
    #[test]
    fn a_missing_or_damaged_session_leaves_the_phone_signed_out() {
        for saved in ["", "not json", "{}", "{\"token\":\"t\"}"] {
            let mut app = App::default();
            app.act(json!({"op":"resume","saved":saved})).unwrap();
            assert!(app.token.is_empty());
            assert!(app.view["signed"] != true);
        }
    }
    #[test]
    fn the_session_to_keep_names_the_token_the_user_and_the_way_of_working() {
        let mut app = App::default();
        app.token = "tok".into();
        app.id = "dev1".into();
        app.user_id = "42".into();
        app.view = json!({"user":"Ann","avatar":null,"mode":"computer","host":"pc9"});
        let kept: V = serde_json::from_str(&app.session_json()).unwrap();
        assert_eq!((s(&kept["token"]), s(&kept["id"]), s(&kept["user_id"]), s(&kept["name"]), s(&kept["host"])), ("tok", "dev1", "42", "Ann", "pc9"));
        app.view["mode"] = json!("agent");
        let kept: V = serde_json::from_str(&app.session_json()).unwrap();
        assert!(kept["host"].is_null() && kept["mode"] == "agent");
    }
    #[test]
    fn the_phone_keeps_its_key_between_launches() {
        let mut first = App::default();
        first.act(json!({"op":"identity","saved":""})).unwrap();
        let saved = first.view["identity"].as_str().unwrap().to_string();
        let mut second = App::default();
        assert_ne!(second.key.public, first.key.public);
        second.act(json!({"op":"identity","saved":saved})).unwrap();
        assert_eq!(second.key.public, first.key.public);
        // a damaged copy is not used
        let mut third = App::default();
        let before = third.key.public.clone();
        third.act(json!({"op":"identity","saved":"{\"private\":\"x\",\"public\":\"y\"}"})).unwrap();
        assert_eq!(third.key.public, before);
        // and the key is handed out once
        third.act(json!({"op":"nothing"})).ok();
        assert!(third.view.get("identity").is_none());
    }
    #[test]
    fn the_phone_is_known_by_a_fingerprint_of_its_system_id() {
        let mut app = App::default();
        app.act(json!({"op":"identity","saved":"","seed":"android-id-0123456789ab"})).unwrap();
        let first = app.device_key.clone();
        assert!(first.starts_with("v9m-") && first.len() == 44 && !first.contains("0123456789ab"));
        // a reinstall: a new key pair, the same system id, the same fingerprint
        let mut again = App::default();
        again.act(json!({"op":"identity","saved":"","seed":"android-id-0123456789ab"})).unwrap();
        assert_ne!(again.key.public, app.key.public);
        assert_eq!(again.device_key, first);
        // no seed: no fingerprint
        let mut old = App::default();
        old.act(json!({"op":"identity","saved":""})).unwrap();
        assert!(old.device_key.is_empty());
    }
    #[test]
    fn platform_is_fixed() {
        let mut app = App::default();
        assert_eq!(app.view["server"], "https://v9code.v8.hk");
        for op in ["server", "change_server"] {
            assert!(app
                .act(json!({"op":op,"url":"https://example.org"}))
                .is_err());
        }
        assert!(app
            .act(json!({"op":"scan","ticket":"https://other.example"}))
            .is_err());
        assert_eq!(app.view["server"], PLATFORM);
    }
    #[test]
    fn team_notifications() {
        let result = inbox(
            &json!({"me":8,"members":[[1,2,"甲",false],[1,3,"乙",true]],"posts":[[1,2,"issue","修复","@[8]","","","乙",false],[1,3,"issue","已办","@[88]","","","甲",true]],"comments":[[2,4,"丙","@[8] 请确认"]]}),
        );
        assert_eq!(
            result,
            json!([
                "审批 · 甲 申请加入团队",
                "待办 · 修复",
                "乙 提到了你 · 修复",
                "丙 在评论中提到了你 · @我 请确认"
            ])
        );
    }
}

#[cfg(test)]
mod route_tests;

#[test]
fn history_pictures_preserve_offsets_and_expire() {
    let mut h = History::default();
    let rows = h
        .update(
            0,
            &mut json!([{"Thought":"skip"},{"Pics":["YWJj","ZGVm"]},{"User":"hi"}]),
        )
        .unwrap();
    assert_eq!(rows[1]["text"], "hi");
    assert!(!rows.to_string().contains("YWJj"));
    let id = s(&rows[0]["images"][1]);
    assert_eq!(h.image(id), "ZGVm");
    assert_eq!(
        h.update(3, &mut json!([{"Agent":"ok"}])).unwrap()[2]["text"],
        "ok"
    );
    assert_eq!(h.image(id), "ZGVm");
    h.update(1, &mut json!([])).unwrap();
    assert!(h.image(id).is_empty());
    assert!(h.update(3, &mut json!([])).is_err());
}

#[test]
fn media_is_bound_to_the_active_thread() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let view = json!({"thread":"A","hostVersion":7});
    let mut v = json!({"thread":"A","text":"说明","kind":"voice","data":STANDARD.encode(b"0000ftypM4A 0000")});
    let m = outgoing_media(&v, &view).unwrap();
    assert_eq!(m["t"], "attached");
    assert!(s(&m["items"][0]["name"]).ends_with(".m4a"));
    v["kind"] = json!("photo");
    assert!(outgoing_media(&v, &view).is_err());
    v["data"]=json!("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=");
    assert!(outgoing_media(&v, &view).unwrap()["items"][0]["name"].is_null());
    assert!(outgoing_media(&v, &json!({"thread":"A","hostVersion":4})).is_err());
    v["thread"] = json!("B");
    assert!(outgoing_media(&v, &view).is_err());
}

#[test]
fn live_activity_tracks_wire_offsets_and_busy_state() {
    let mut h = History::default();
    let mut view = json!({"thread":"a","threads":[{"id":"a","busy":true}]});
    let visible = h
        .update(0, &mut json!([{"User":"test"},{"Thought":"hidden"}]))
        .unwrap();
    assert_eq!(visible.as_array().unwrap().len(), 1);
    assert_eq!(h.activity(&view), "正在思考");
    let v=h.update(2,&mut json!([{"Tool":{"id":"t","kind":"execute","title":"cargo test","status":"in_progress","context":{"purpose":"运行测试"}}}])).unwrap();
    assert_eq!(v[1]["text"], "运行测试");
    assert_eq!(h.activity(&view), "正在执行命令");
    let v=h.update(2,&mut json!([{"Tool":{"status":"completed","text":"ok"}},{"Plan":[{"content":"核对","status":"completed"}]},{"Agent":"完成"}])).unwrap();
    assert_eq!(v[1]["output"], "ok");
    assert_eq!(v[2]["text"], "任务进度  1/1");
    assert_eq!(h.activity(&view), "正在回复");
    view["threads"][0]["busy"] = json!(false);
    assert_eq!(h.activity(&view), "");
}

#[test]
fn run_bar_tracks_host_and_resets_when_idle() {
    let mut view = json!({"thread":"a","threads":[{"id":"a","busy":true,"run_started_ms":1234,"queued":2,"operation":"运行测试"}]});
    let mut history = History::default();
    update_run(&mut view, &history);
    assert_eq!(
        view["run"],
        json!({"label":"运行测试","start":1234,"queued":2})
    );
    view["threads"][0] = json!({"id":"a","busy":true});
    history
        .update(
            0,
            &mut json!([{"Tool":{"title":"cargo test","status":"in_progress"}}]),
        )
        .unwrap();
    update_run(&mut view, &history);
    assert_eq!(view["run"]["label"], "cargo test");
    assert_eq!(view["run"]["start"], 1234);
    view["threads"][0]["busy"] = json!(false);
    update_run(&mut view, &history);
    assert!(view["run"].is_null());
}

#[test]
fn hide_only_generated_picture_labels_and_keep_voice_captions() {
    let mut h = History::default();
    let rows=h.update(0,&mut json!([{"Pics":["x","y"]},{"User":"[Image #1] [Image #2]\n说明"},{"User":"[Image #1]"},{"Pics":["z"]},{"User":"[Image #1]"}])).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 4);
    assert_eq!(rows[1]["text"], "说明");
    assert_eq!(rows[2]["text"], "[Image #1]");
    let v = user_row(
        "\u{1}file:/tmp/voice-0123456789abcdef0123456789abcdef-2.m4a\n附言",
        0,
    );
    assert_eq!(v["seconds"], 2);
    assert_eq!(v["text"], "附言");
}
