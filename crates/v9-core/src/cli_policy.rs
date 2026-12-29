//! The permission fence of CLI plugins: what a command does to the world. Commands that only read run freely; the
//! others need the user's authorization when an agent (or an unattended task) is the one that runs them.
//! Anything not recognised counts as modifying: the fence is a deny list by default, never an allow list by guess.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    /// Only reads.
    Read,
    /// Changes something (sends, creates, updates, deletes).
    Write,
    /// Arbitrary commands, deletions, services: the ones that can do the most harm.
    Danger,
}

impl Access {
    pub fn name(self) -> &'static str {
        match self {
            Access::Read => "read",
            Access::Write => "write",
            Access::Danger => "danger",
        }
    }
    /// How long an approval stays good, in seconds.
    pub fn grant_secs(self) -> u64 {
        if self == Access::Danger { 120 } else { 600 }
    }
}

fn base(executable: &str) -> String {
    let name = executable.rsplit(['/', '\\']).next().unwrap_or(executable).to_lowercase();
    name.trim_end_matches(".exe").to_string()
}

/// Classifies one run of `executable` (registered as plugin `plugin`) with `args`.
pub fn classify(plugin: &str, executable: &str, args: &[String]) -> Access {
    let exe = base(executable);
    // asking for help, or a preview that changes nothing (not for a command that runs what it is given:
    // `exec rm x --help` is still the rm)
    let preview = args.iter().any(|a| matches!(a.as_str(), "--help" | "-h" | "--dry-run" | "--version"));
    if exe == "v8ctl" {
        let access = v8ctl(args);
        return if preview && access != Access::Danger { Access::Read } else { access };
    }
    if exe == "tg" || exe == "tgctl" || plugin == "telegram" {
        let access = tg(args);
        return if preview && access != Access::Danger { Access::Read } else { access };
    }
    if exe == "xhs" || plugin == "xhs" || plugin == "xiaohongshu" {
        let access = xhs(args);
        return if preview && access != Access::Danger { Access::Read } else { access };
    }
    if exe == "dws" || plugin == "dingtalk" {
        return if preview { Access::Read } else { dws(args) };
    }
    // a CLI the fence does not know: everything is a change
    Access::Write
}

/// `tg` (tgctl): your own Telegram account. Reading the cache and listening change nothing; everything that
/// writes to Telegram needs approval, and what removes people or messages, or ends sessions, counts as dangerous.
fn tg(args: &[String]) -> Access {
    let mut skip = false;
    let mut command = "";
    for a in args {
        if skip {
            skip = false;
            continue;
        }
        if a == "--lock-wait" || a == "--account" {
            skip = true;
        } else if !a.starts_with('-') {
            command = a;
            break;
        }
    }
    match command {
        "me" | "stats" | "contacts" | "sync-contacts" | "show" | "search" | "list-msgs" | "get-msg" | "discover" | "unread" | "chats-info" | "topics-list" | "folders-list" | "folder-show"
        | "chat-pinned-list" | "chat-members" | "doctor" | "accounts-list" | "accounts-show" | "account-sessions" | "backfill" | "listen" => Access::Read,
        "delete-msg" | "ban-from-chat" | "kick" | "leave-chat" | "promote" | "demote" | "terminate-session" | "accounts-remove" | "set-permissions" | "block-user" => Access::Danger,
        _ => Access::Write,
    }
}

/// `xhs` (xhs-cli): your own Xiaohongshu account. Searching and reading change nothing; liking, saving, commenting,
/// posting and logging in do, and deleting a note is dangerous. What is not listed counts as a change.
fn xhs(args: &[String]) -> Access {
    let command = args.iter().find(|a| !a.starts_with('-')).map(String::as_str).unwrap_or("");
    match command {
        "status" | "whoami" | "search" | "read" | "feed" | "topics" | "user" | "user-posts" | "followers" | "following" | "favorites" => Access::Read,
        "delete" => Access::Danger,
        _ => Access::Write,
    }
}

fn v8ctl(args: &[String]) -> Access {
    // global options that take a value
    const VALUED: [&str; 11] = ["-p", "--profile", "-a", "--addr", "-u", "--user", "--fingerprint", "--proxy", "-s", "--server", "--timeout"];
    let mut words: Vec<&str> = Vec::new();
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
            continue;
        }
        if a == "--password-file" || VALUED.contains(&a.as_str()) {
            skip = true;
        } else if !a.starts_with('-') {
            words.push(a);
        }
    }
    let first = words.first().copied().unwrap_or("");
    let second = words.get(1).copied().unwrap_or("");
    match (first, second) {
        ("info" | "servers" | "ls" | "cat" | "fingerprint" | "sites" | "web-test" | "certs", _) => Access::Read,
        ("docker", "ps" | "logs") | ("db", "list" | "users" | "backups") | ("job", "list" | "runs" | "log") | ("profile", "list") | ("daemon", "status") => Access::Read,
        // arbitrary commands, other people's files, services and the AI assistant that can do any of it
        ("exec" | "write" | "upload" | "rm" | "service" | "call" | "ask", _) | ("docker", "rm" | "stop" | "restart") => Access::Danger,
        _ => Access::Write,
    }
}

fn dws(args: &[String]) -> Access {
    const WRITE: [&str; 37] = [
        "send", "create", "update", "delete", "remove", "add", "set", "cancel", "approve", "reject", "reply", "recall", "dm", "broadcast", "write", "upload", "transfer", "revoke", "join",
        "exit", "flag", "mute", "modify", "edit", "move", "copy", "rename", "import", "start", "stop", "finish", "complete", "submit", "invite", "kick", "login", "logout",
    ];
    const READ: [&str; 20] = [
        "list", "get", "search", "query", "status", "info", "schema", "show", "read", "view", "help", "whoami", "messages", "members", "at-me", "download", "export", "find", "check", "version",
    ];
    // The user allows bots to write in chats without asking each time: sending to one group or one person, and
    // replying. Judged by the command itself (`chat +send-to-group ...`), never by the words of the message.
    // Mass sending (`+broadcast`) and everything else that changes things still wants approval.
    // `dws schema ...` and `dws help ...` only describe commands: the name of the command they are about (reply, send...)
    // must not make them look like changes
    if matches!(args.first().map(String::as_str), Some("schema" | "help" | "version")) {
        return Access::Read;
    }
    // `dws aisearch ...` only looks for people and content (it finds, it does not change); what is searched for must
    // not make it look like a change either
    if args.first().map(String::as_str) == Some("aisearch") {
        return Access::Read;
    }
    const SEND: [&str; 5] = ["+send-to-group", "+messages-send", "+messages-reply", "+dm", "+messages-send-card"];
    if matches!(args.first().map(String::as_str), Some("chat" | "im")) && args.get(1).is_some_and(|c| SEND.contains(&c.as_str())) {
        return Access::Read;
    }
    let words: Vec<String> = args
        .iter()
        .filter(|a| !a.starts_with("--") && a.as_str() != "-y" && a.as_str() != "-f")
        .flat_map(|a| {
            let whole = a.trim_start_matches('+').to_lowercase();
            let mut parts: Vec<String> = whole.split(['-', '_', '.']).map(str::to_owned).collect();
            parts.push(whole);
            parts
        })
        .collect();
    if words.iter().any(|w| WRITE.contains(&w.as_str())) {
        return Access::Write;
    }
    if words.iter().any(|w| READ.contains(&w.as_str())) {
        return Access::Read;
    }
    Access::Write
}

#[cfg(test)]
mod tests {
    use super::*;
    fn c(plugin: &str, exe: &str, args: &[&str]) -> Access {
        classify(plugin, exe, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn describing_a_command_is_a_read() {
        let schema = ["schema", "--cli-path", "chat", "+messages-reply", "--compact", "--jq", "{parameters}", "-f", "json"];
        assert_eq!(c("dingtalk", "dws", &schema), Access::Read);
        assert_eq!(c("dingtalk", "dws", &["schema", "--cli-path", "todo", "task", "create"]), Access::Read);
        assert_eq!(c("dingtalk", "dws", &["help", "chat", "+broadcast"]), Access::Read);
        assert_eq!(c("dingtalk", "dws", &["todo", "task", "create"]), Access::Write);
    }

    #[test]
    fn searching_for_people_with_aisearch_is_a_read() {
        assert_eq!(c("dingtalk", "dws", &["aisearch", "person", "--query", "Z.pefei"]), Access::Read);
        assert_eq!(c("dingtalk", "dws", &["aisearch", "person", "--query", "send delete"]), Access::Read);
        assert_eq!(c("dingtalk", "dws", &["contact", "user", "search", "--query", "张三"]), Access::Read);
    }

    #[test]
    fn dingtalk_messages_may_be_sent_without_asking() {
        assert_eq!(c("dingtalk", "dws", &["chat", "+send-to-group", "--group", "技术群", "--content", "delete it"]), Access::Read);
        assert_eq!(c("dingtalk", "dws", &["chat", "+messages-reply", "--content", "ok"]), Access::Read);
        assert_eq!(c("dingtalk", "dws", &["chat", "+dm", "--user-query", "李森", "--content", "hi"]), Access::Read);
        // not everything: mass sending, and changes of other kinds
        assert_eq!(c("dingtalk", "dws", &["chat", "+broadcast", "--content", "hi"]), Access::Write);
        assert_eq!(c("dingtalk", "dws", &["chat", "+chat-update", "--name", "x"]), Access::Write);
        assert_eq!(c("dingtalk", "dws", &["contact", "+send-to-group"]), Access::Write);
        assert_eq!(c("dingtalk", "dws", &["todo", "task", "create"]), Access::Write);
    }

    #[test]
    fn v8ctl_reads_and_writes() {
        assert_eq!(c("v8", "/x/v8ctl", &["-s", "web1", "docker", "ps"]), Access::Read);
        assert_eq!(c("v8", "v8ctl", &["servers"]), Access::Read);
        assert_eq!(c("v8", "v8ctl", &["-s", "ls", "exec", "--", "df"]), Access::Danger);
        assert_eq!(c("v8", "v8ctl", &["docker", "start", "abc"]), Access::Write);
        assert_eq!(c("v8", "v8ctl", &["db", "backup", "x"]), Access::Write);
        assert_eq!(c("v8", "v8ctl", &["rm", "/tmp/a"]), Access::Danger);
        assert_eq!(c("v8", "v8ctl", &["exec", "rm", "-rf", "x", "--help"]), Access::Danger);
        assert_eq!(c("v8", "v8ctl", &["docker", "start", "--help"]), Access::Read);
        assert_eq!(c("v8", "v8ctl", &["mystery"]), Access::Write);
    }

    #[test]
    fn dingtalk_reads_and_writes() {
        assert_eq!(c("dingtalk", "dws", &["chat", "+at-me"]), Access::Read);
        assert_eq!(c("dingtalk", "dws", &["auth", "status"]), Access::Read);
        assert_eq!(c("dingtalk", "dws", &["chat", "+chat-messages", "--group", "x"]), Access::Read);
        assert_eq!(c("dingtalk", "dws", &["chat", "+broadcast", "--text", "hi"]), Access::Write);
        assert_eq!(c("dingtalk", "dws", &["todo", "task", "create"]), Access::Write);
        assert_eq!(c("dingtalk", "dws", &["calendar", "event", "list"]), Access::Read);
        assert_eq!(c("dingtalk", "dws", &["unknownthing"]), Access::Write);
        assert_eq!(c("dingtalk", "dws", &["chat", "+dm", "--dry-run"]), Access::Read);
    }

    #[test]
    fn telegram_reads_and_writes() {
        assert_eq!(c("telegram", "/x/tg", &["--account", "work", "unread"]), Access::Read);
        assert_eq!(c("telegram", "tg", &["--read-only", "list-msgs", "123"]), Access::Read);
        assert_eq!(c("telegram", "tg", &["listen"]), Access::Read);
        assert_eq!(c("telegram", "tg", &["send", "@a", "hi", "--allow-write"]), Access::Write);
        assert_eq!(c("telegram", "tg", &["send", "@a", "hi", "--dry-run"]), Access::Read);
        assert_eq!(c("telegram", "tg", &["delete-msg", "1", "2"]), Access::Danger);
        assert_eq!(c("telegram", "tg", &["kick", "1", "2", "--help"]), Access::Danger);
        assert_eq!(c("telegram", "tg", &["new-thing"]), Access::Write);
    }

    #[test]
    fn xhs_reads_and_writes() {
        assert_eq!(c("xhs", "/x/xhs", &["search", "咖啡", "--json"]), Access::Read);
        assert_eq!(c("xhs", "xhs", &["-v", "read", "abc", "--comments"]), Access::Read);
        assert_eq!(c("xhs", "xhs", &["favorites", "--max", "10"]), Access::Read);
        assert_eq!(c("xhs", "xhs", &["favorite", "abc"]), Access::Write);
        assert_eq!(c("xhs", "xhs", &["like", "abc"]), Access::Write);
        assert_eq!(c("xhs", "xhs", &["comment", "abc", "hi"]), Access::Write);
        assert_eq!(c("xhs", "xhs", &["login"]), Access::Write);
        assert_eq!(c("xhs", "xhs", &["delete", "abc"]), Access::Danger);
        assert_eq!(c("xhs", "xhs", &["delete", "abc", "--help"]), Access::Danger);
        assert_eq!(c("xhs", "xhs", &["post", "t", "--help"]), Access::Read);
    }

    #[test]
    fn unknown_cli_is_a_change() {
        assert_eq!(c("x", "foo", &["list"]), Access::Write);
    }
}
