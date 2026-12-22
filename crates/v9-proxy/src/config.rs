use std::collections::HashMap;
use std::net::SocketAddr;

use v9_core::link::ProxyLink;
use v9_core::net::Cidr;

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// A command started per session, speaking ACP on stdio.
    Local { program: String, args: Vec<String> },
    /// Another V9 proxy (or any V8-compatible one): sessions are relayed to it, which is
    /// how proxies chain.
    Upstream(ProxyLink),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Agent {
    pub name: String,
    pub kind: Kind,
}

#[derive(Debug)]
pub struct Config {
    pub token: String,
    pub listen: SocketAddr,
    pub agents: Vec<Agent>,
    pub default_agent: Option<String>,
    pub cwd: Option<String>,
    pub max_conn: usize,
    pub idle_secs: u64,
    pub allow: Vec<Cidr>,
    pub collab: bool,
    /// Offer agents the client's project folder through the v9-workspace tools.
    pub workspace: bool,
    /// Let client sessions use the agents' own file and shell tools, which run on the proxy's machine.
    pub host_tools: bool,
    pub collab_approve: bool,
    pub collab_timeout_secs: u64,
    pub max_depth: u32,
    /// Hours after which a file handed to a client (`v9/fetch_file`) is deleted here; 0 keeps them.
    pub artifact_ttl_hours: u64,
    /// The slash commands a client may run (lower case; `*` allows every one).
    pub slash_allow: Vec<String>,
}

impl Config {
    pub fn find_agent(&self, name: Option<&str>) -> Option<&Agent> {
        match name.filter(|n| !n.is_empty()) {
            Some(n) => self.agents.iter().find(|a| a.name.eq_ignore_ascii_case(n)),
            None => self
                .default_agent
                .as_deref()
                .and_then(|d| self.agents.iter().find(|a| a.name.eq_ignore_ascii_case(d)))
                .or_else(|| self.agents.first()),
        }
    }

    pub fn agent_cwd(&self) -> String {
        self.cwd
            .clone()
            .or_else(|| std::env::var("HOME").ok())
            .unwrap_or_else(|| "/".into())
    }
}

/// `Name=command args…` or `Name=ws://host:port/?token=…&agent=…`; without a name the
/// executable's file name is used.
pub fn parse_agent(entry: &str) -> Result<Agent, String> {
    let entry = entry.trim();
    let (name, command) = match entry.split_once('=') {
        Some((n, c)) if !n.is_empty() && !n.contains(char::is_whitespace) && !n.contains('/') && !n.contains(':') => {
            (Some(n.to_string()), c.trim())
        }
        _ => (None, entry),
    };
    if command.starts_with("ws://") || command.starts_with("wss://") {
        let link = ProxyLink::parse(command)?;
        let name = name.ok_or_else(|| format!("an upstream proxy needs a name: {entry:?}"))?;
        return Ok(Agent { name, kind: Kind::Upstream(link) });
    }
    let mut parts = command.split_whitespace().map(String::from);
    let program = parts.next().ok_or_else(|| format!("empty agent command: {entry:?}"))?;
    let name = name.unwrap_or_else(|| program.rsplit('/').next().unwrap_or(&program).to_string());
    Ok(Agent { name, kind: Kind::Local { program, args: parts.collect() } })
}

pub const USAGE: &str = "\
v9-proxy - V9 Code ACP proxy

USAGE:
    v9-proxy --token <TOKEN> [OPTIONS]

OPTIONS (each also readable from an env var):
    --token <TOKEN>         shared secret, at least 16 characters         [V9_TOKEN] (required)
    --listen <ADDR>         listen address                  [V9_LISTEN] (default 0.0.0.0:8765)
    --agent <NAME=CMD>      add an agent, repeatable. CMD is a local command, or the
                            ws:// URL of another proxy, which chains the two:
                              --agent 'Claude=claude-agent-acp'
                              --agent 'Remote=ws://10.0.0.3:8765/?token=...&agent=Codex'
                                                                          [V9_AGENT]
    --agents-file <FILE>    one `NAME=CMD` per line, `#` for comments     [V9_AGENTS_FILE]
    --default-agent <NAME>  agent used when the client names none         [V9_DEFAULT_AGENT]
    --cwd <DIR>             working directory of agents and fallback for
                            directories that do not exist here            [V9_CWD]
    --idle-timeout <SEC>    park idle local agents (1800, 0 disables)    [V9_IDLE_TIMEOUT]
    --max-conn <N>          concurrent sessions (default 16)              [V9_MAX_CONN]
    --allow <IP/CIDR>       only accept these sources (repeatable; loopback is
                            always accepted)                              [V9_ALLOW]
    --artifact-ttl <HOURS>  delete files the agents made once a client has fetched them, after
                            this many hours (default 24, 0 keeps them)   [V9_ARTIFACT_TTL]
    --slash-allow <NAMES>   slash commands clients may run, comma separated, repeatable; `*`
                            allows all (UNSAFE: /login, /add-dir, /mcp ... act on THIS
                            machine); `!` allows shell mode (a message starting with !). Default: compact,context,cost,usage,status,help
                                                                          [V9_SLASH_ALLOW]
    --no-collab             do not offer agents the v9 collaboration tools [V9_NO_COLLAB]
    --no-workspace          do not let agents reach the client's project folder [V9_NO_WORKSPACE]
    --host-tools            UNSAFE: let clients use the agents' own shell and file tools, which
                            run on THIS machine (default: locked down)  [V9_HOST_TOOLS]
    --collab-approve        let delegated agents run tools without asking  [V9_COLLAB_APPROVE]
    --collab-timeout <SEC>  give up on a delegated prompt after this long (default 600)
    --max-depth <N>         how many agents may delegate in a row (default 2)

Clients connect to ws://HOST:PORT/?token=TOKEN[&agent=NAME].";

pub fn parse_args(args: impl IntoIterator<Item = String>, env: &HashMap<String, String>) -> Result<Config, String> {
    let mut single: HashMap<&'static str, String> = HashMap::new();
    let mut agents_cli = Vec::new();
    let mut allow_cli = Vec::new();
    let mut slash_cli: Vec<String> = Vec::new();
    let mut flags: Vec<&'static str> = Vec::new();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let key: &'static str = match a.as_str() {
            "--token" => "token",
            "--listen" => "listen",
            "--agent" => "agent",
            "--agents-file" => "agents_file",
            "--default-agent" => "default_agent",
            "--cwd" => "cwd",
            "--idle-timeout" => "idle_timeout",
            "--max-conn" => "max_conn",
            "--allow" => "allow",
            "--collab-timeout" => "collab_timeout",
            "--max-depth" => "max_depth",
            "--artifact-ttl" => "artifact_ttl",
            "--slash-allow" => "slash_allow",
            "--no-collab" => {
                flags.push("no_collab");
                continue;
            }
            "--no-workspace" => {
                flags.push("no_workspace");
                continue;
            }
            "--host-tools" => {
                flags.push("host_tools");
                continue;
            }
            "--collab-approve" => {
                flags.push("collab_approve");
                continue;
            }
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown argument: {other}")),
        };
        let v = it.next().ok_or_else(|| format!("{a} needs a value"))?;
        match key {
            "agent" => agents_cli.push(v),
            "allow" => allow_cli.push(v),
            "slash_allow" => slash_cli.push(v),
            _ => {
                single.insert(key, v);
            }
        }
    }
    let get = |k: &str, e: &str| single.get(k).cloned().or_else(|| env.get(e).cloned());
    let flag = |f: &str, e: &str| flags.contains(&f) || env.get(e).is_some_and(|v| !v.is_empty() && v != "0");

    let token = get("token", "V9_TOKEN").ok_or("missing --token / V9_TOKEN")?;
    if token.len() < 16 {
        return Err("the token must be at least 16 characters".into());
    }
    let listen = get("listen", "V9_LISTEN")
        .unwrap_or_else(|| "0.0.0.0:8765".into())
        .parse()
        .map_err(|e| format!("bad --listen: {e}"))?;

    let mut entries = agents_cli;
    if let Some(file) = get("agents_file", "V9_AGENTS_FILE") {
        let text = std::fs::read_to_string(&file).map_err(|e| format!("cannot read {file}: {e}"))?;
        entries.extend(
            text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(String::from),
        );
    }
    if let Some(e) = env.get("V9_AGENT").filter(|e| !e.trim().is_empty()) {
        entries.push(e.clone());
    }
    if entries.is_empty() {
        entries.push("claude-agent-acp".into());
    }
    let mut agents: Vec<Agent> = Vec::new();
    for e in &entries {
        let agent = parse_agent(e)?;
        if agents.iter().any(|a| a.name.eq_ignore_ascii_case(&agent.name)) {
            return Err(format!("duplicate agent name: {}", agent.name));
        }
        agents.push(agent);
    }
    let default_agent = get("default_agent", "V9_DEFAULT_AGENT").filter(|d| !d.is_empty());
    if let Some(d) = &default_agent {
        if !agents.iter().any(|a| a.name.eq_ignore_ascii_case(d)) {
            return Err(format!("default agent not found: {d}"));
        }
    }
    let mut allow_specs = allow_cli;
    if let Some(v) = env.get("V9_ALLOW") {
        allow_specs.extend(v.split(',').map(String::from));
    }
    let allow = allow_specs
        .iter()
        .filter(|s| !s.trim().is_empty())
        .map(|s| Cidr::parse(s))
        .collect::<Result<Vec<_>, _>>()?;
    let mut slash_specs = slash_cli;
    if let Some(v) = env.get("V9_SLASH_ALLOW") {
        slash_specs.push(v.clone());
    }
    let slash_allow: Vec<String> = if slash_specs.is_empty() {
        crate::fence::DEFAULT_ALLOWED.iter().map(|s| s.to_string()).collect()
    } else {
        slash_specs.iter().flat_map(|s| s.split(',')).map(|s| s.trim().trim_start_matches('/').to_lowercase()).filter(|s| !s.is_empty()).collect()
    };
    let num = |k: &str, e: &str, default: u64| -> Result<u64, String> {
        get(k, e).map(|s| s.parse().map_err(|err| format!("bad --{}: {err}", k.replace('_', "-")))).transpose().map(|v| v.unwrap_or(default))
    };
    Ok(Config {
        token,
        listen,
        agents,
        default_agent,
        cwd: get("cwd", "V9_CWD"),
        idle_secs: num("idle_timeout", "V9_IDLE_TIMEOUT", 1800)?,
        max_conn: num("max_conn", "V9_MAX_CONN", 16)? as usize,
        allow,
        collab: !flag("no_collab", "V9_NO_COLLAB"),
        workspace: !flag("no_workspace", "V9_NO_WORKSPACE"),
        host_tools: flag("host_tools", "V9_HOST_TOOLS"),
        collab_approve: flag("collab_approve", "V9_COLLAB_APPROVE"),
        collab_timeout_secs: num("collab_timeout", "V9_COLLAB_TIMEOUT", 600)?,
        max_depth: num("max_depth", "V9_MAX_DEPTH", 2)? as u32,
        artifact_ttl_hours: num("artifact_ttl", "V9_ARTIFACT_TTL", 24)?,
        slash_allow,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn agent_entries() {
        let a = parse_agent("Codex=codex-acp --flag x=1").unwrap();
        assert_eq!(a.name, "Codex");
        assert_eq!(a.kind, Kind::Local { program: "codex-acp".into(), args: vec!["--flag".into(), "x=1".into()] });
        assert_eq!(parse_agent("/usr/local/bin/claude-agent-acp").unwrap().name, "claude-agent-acp");
        assert_eq!(parse_agent("node --foo=bar agent.js").unwrap().name, "node");
        assert!(parse_agent("X=").is_err());
    }

    #[test]
    fn upstream_entries_chain_proxies() {
        let a = parse_agent("Far=ws://10.0.0.3:8765/?token=secret&agent=Codex").unwrap();
        let Kind::Upstream(link) = a.kind else { panic!() };
        assert_eq!((link.token.as_str(), link.agent.as_deref()), ("secret", Some("Codex")));
        assert!(parse_agent("ws://10.0.0.3:8765/?token=x").is_err(), "needs a name");
    }

    #[test]
    fn arguments_and_environment() {
        let env = HashMap::from([("V9_TOKEN".to_string(), "0123456789abcdef".to_string())]);
        let cfg = parse_args(args(&["--agent", "A=a", "--agent", "B=b", "--default-agent", "b", "--no-collab"]), &env).unwrap();
        assert_eq!(cfg.find_agent(None).unwrap().name, "B");
        assert_eq!(cfg.find_agent(Some("a")).unwrap().name, "A");
        assert!(cfg.find_agent(Some("zzz")).is_none());
        assert!(!cfg.collab);
        assert_eq!((cfg.max_conn, cfg.max_depth, cfg.collab_timeout_secs), (16, 2, 600));
        assert!(parse_args(args(&["--token", "short"]), &HashMap::new()).is_err());
        assert!(parse_args(args(&[]), &HashMap::new()).is_err());
        assert!(parse_args(args(&["--agent", "A=a", "--agent", "a=b"]), &env).is_err());
        assert!(parse_args(args(&["--default-agent", "nope"]), &env).is_err());
    }
}
