//! A fence around the agent's slash commands. A client's message that starts with `/name` is run
//! by the agent as a command (`/login`, `/add-dir`, `/mcp`, `/permissions` and the like change the
//! agent's credentials, folders, tool servers or permissions on THIS machine), so only the names
//! the operator allowed get through. The commands the agent advertises are cut down to the same
//! list, so the client's completion never offers one that would be refused.
use crate::config::Config;
use serde_json::{json, Value};

/// What a client may run when the operator says nothing: they read or shrink the conversation.
pub const DEFAULT_ALLOWED: &[&str] = &["compact", "context", "cost", "usage", "status", "help"];

pub fn allowed(cfg: &Config, name: &str) -> bool {
    cfg.slash_allow.iter().any(|a| a == "*" || a.eq_ignore_ascii_case(name))
}

fn invisible(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2060}' | '\u{feff}' | '\u{202a}'..='\u{202e}')
}

/// The name that stands for the shell mode: a message that starts with `!` is run as a shell
/// command by agents that have one (Claude Code's bash mode).
pub const SHELL: &str = "!";

/// The command a text would run, if it would run one. A path such as `/etc/hosts` is not one.
pub fn command_in(text: &str) -> Option<String> {
    let rest = text.trim_start_matches(invisible);
    if rest.starts_with('!') || rest.starts_with('！') {
        return Some(SHELL.into());
    }
    let rest = rest.strip_prefix('/').or_else(|| rest.strip_prefix('／'))?;
    let token: &str = rest.split(invisible).next().unwrap_or("");
    let name: String = token.chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '.' | '-')).collect();
    // `/name/more` is a path
    if name.is_empty() || token.len() > name.len() {
        return None;
    }
    Some(name)
}

/// The error answer to a `session/prompt` that would run a command the fence refuses.
pub fn check(line: &str, cfg: &Config) -> Option<String> {
    // cheap test first: most lines are not prompts
    if !line.contains("session/prompt") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    if v["method"] != "session/prompt" {
        return None;
    }
    let blocks = v["params"]["prompt"].as_array()?;
    let refused = blocks
        .iter()
        .filter(|b| b["type"] == "text")
        .filter_map(|b| command_in(b["text"].as_str()?))
        .find(|name| !allowed(cfg, name))?;
    let shown: String = refused.chars().take(40).collect();
    let message = if refused == SHELL {
        "Shell mode (a message that starts with !) is not allowed on this proxy (see --slash-allow).".to_string()
    } else {
        format!("The slash command /{shown} is not allowed on this proxy (allowed: --slash-allow).")
    };
    Some(json!({"jsonrpc":"2.0","id":v["id"],"error":{"code":-32000,"message":message}}).to_string())
}

/// Cuts an `available_commands_update` down to the allowed names. True when it changed.
pub fn filter_commands(v: &mut Value, cfg: &Config) -> bool {
    let update = &mut v["params"]["update"];
    if update["sessionUpdate"] != "available_commands_update" {
        return false;
    }
    let Some(list) = update["availableCommands"].as_array_mut() else { return false };
    let before = list.len();
    list.retain(|c| c["name"].as_str().is_some_and(|n| allowed(cfg, n)));
    list.len() != before
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(extra: &[&str]) -> Config {
        let mut args = vec!["--token", "0123456789abcdef", "--agent", "A=a"];
        args.extend(extra);
        crate::config::parse_args(args.into_iter().map(String::from), &Default::default()).unwrap()
    }

    fn prompt(text: &str) -> String {
        json!({"jsonrpc":"2.0","id":7,"method":"session/prompt","params":{"sessionId":"s","prompt":[{"type":"text","text":text}]}}).to_string()
    }

    #[test]
    fn only_listed_commands_pass() {
        let c = cfg(&[]);
        assert!(check(&prompt("/compact"), &c).is_none());
        assert!(check(&prompt("/Compact now"), &c).is_none());
        for bad in ["/login", "/add-dir /", "  /logout", "\u{200b}/mcp", "／permissions", "/plugin:x", "/mcp__srv__run"] {
            let out: Value = serde_json::from_str(&check(&prompt(bad), &c).unwrap_or_else(|| panic!("{bad}"))).unwrap();
            assert_eq!(out["id"], 7, "{bad}");
            assert!(out["error"]["message"].as_str().unwrap().contains("not allowed"));
        }
    }

    #[test]
    fn text_and_paths_are_not_commands() {
        let c = cfg(&[]);
        for ok in ["hello !ls", "wow! /", "hello /login", "look at /etc/hosts", "/", "/ login", "a\n/login", "1/2"] {
            assert!(check(&prompt(ok), &c).is_none(), "{ok}");
        }
        assert!(check(r#"{"id":1,"method":"session/new","params":{}}"#, &c).is_none());
    }

    #[test]
    fn shell_mode_is_fenced() {
        let c = cfg(&[]);
        for bad in ["!ls", "  !rm -rf /", "\u{200b}！ls", "!"] {
            let out: Value = serde_json::from_str(&check(&prompt(bad), &c).unwrap_or_else(|| panic!("{bad}"))).unwrap();
            assert!(out["error"]["message"].as_str().unwrap().contains("Shell mode"), "{bad}");
        }
        // `*` allows it, a list of commands does not
        assert!(check(&prompt("!ls"), &cfg(&["--slash-allow", "*"])).is_none());
        assert!(check(&prompt("!ls"), &cfg(&["--slash-allow", "compact,review"])).is_some());
        assert!(check(&prompt("!ls"), &cfg(&["--slash-allow", "compact,!"])).is_none());
    }

    #[test]
    fn the_operator_chooses() {
        assert!(check(&prompt("/review"), &cfg(&["--slash-allow", "review,init"])).is_none());
        assert!(check(&prompt("/login"), &cfg(&["--slash-allow", "review"])).is_some());
        assert!(check(&prompt("/compact"), &cfg(&["--slash-allow", "review"])).is_some());
        assert!(check(&prompt("/anything"), &cfg(&["--slash-allow", "*"])).is_none());
    }

    #[test]
    fn advertised_commands_are_cut_down() {
        let mut v = json!({"method":"session/update","params":{"update":{"sessionUpdate":"available_commands_update",
            "availableCommands":[{"name":"compact"},{"name":"login"},{"name":"cost"}]}}});
        assert!(filter_commands(&mut v, &cfg(&[])));
        let names: Vec<&str> = v["params"]["update"]["availableCommands"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["compact", "cost"]);
        assert!(!filter_commands(&mut v, &cfg(&[])));
    }
}
