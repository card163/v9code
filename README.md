# V9 Code

A GUI for coding agents, written in Rust. Agents are reached through an access token:
a **V9 proxy** serves them over WebSocket, and the **V9 client** connects with
`address + token (+ agent name)`. Proxies can chain to one another and agents can
delegate work to each other.

```
 v9-client (egui) ── ws://host:8765/?token=…&agent=Claude ──▶ v9-proxy ──▶ claude-agent-acp (stdio)
                                                                  │
                                                                  ├─▶ codex-acp (stdio)
                                                                  └─▶ ws://other-host:8765/?token=…   (another v9-proxy)
```

## Crates

| Crate | What it is |
|---|---|
| `v9-core` | ACP types, async JSON-RPC client, line transports (WebSocket, child-process stdio), proxy links |
| `v9-proxy` | The proxy: token auth, several agents, source allow-list, chaining, agent-to-agent collaboration |
| `v9-client` | The desktop client (egui) |

## Proxy

```sh
cargo run -p v9-proxy -- --token <at-least-16-chars> \
  --agent 'Claude=claude-agent-acp' \
  --agent 'Far=ws://10.0.0.3:8765/?token=<their-token>&agent=Codex'
```

Clients connect to `ws://HOST:PORT/?token=TOKEN[&agent=NAME]` (the token may also be sent as
`Authorization: Bearer`). `401` bad token, `404` unknown agent, `503` no free slot.
Every option has a `V9_*` environment variable; see `v9-proxy --help`.

### Checkpoints and diffs

Before every prompt the proxy snapshots the session's working directory (tracked and untracked files,
not ignored ones) as a git commit under `refs/v9/…`, using a private index, so HEAD, the user's index
and stash are never touched. The client reads and restores them through extension requests the proxy
answers itself (they never reach the agent):
`_v9/checkpoints`, `_v9/checkpoint/create`, `_v9/diff {from?, to?}`, `_v9/restore {checkpoint}`, plus a
`_v9/checkpoint_created` notification. Restoring rewrites edited files and deletes files created since,
after taking a safety checkpoint so the restore itself can be undone. The working directory must be a git
repository; `--no-checkpoints` turns the automatic snapshots off. Chained proxies pass these through to the
proxy that actually owns the directory.

### Resuming threads

A thread remembers its ACP session id (in `~/.v9/state.json`). After a restart, the next message reconnects and
asks the agent to pick the session up again: `session/resume` when the agent advertises it, otherwise
`session/load` (the history it replays is dropped, since the thread already shows it). If the agent cannot
restore the session, a new one is started and the thread says so. Agents that support neither start fresh
every time. Verified against `claude-agent-acp`: a restarted thread kept its session id and the agent remembered
the earlier turn. `V9_REAL_AGENT=<cmd> cargo test -p v9-client --test real_agent -- --ignored` repeats that check
(it spends two tiny prompts of the agent's own quota).

### Terminals

A client can open a shell on the proxy's machine, in the session's working directory (`$SHELL` on a PTY,
`TERM=xterm-256color`). `_v9/terminal/open` (request), `_v9/terminal/input|resize` (notifications),
`_v9/terminal/close` (request); the proxy streams `_v9/terminal/output` (base64) and `_v9/terminal/exit`.
Terminals belong to one client connection and are killed when it drops. `--no-terminal` refuses them.
**A terminal gives whoever holds the token a shell as the proxy's user** — the token already allows running
agents, but treat it accordingly and keep the allow-list tight. Chained proxies pass terminal traffic through
to the proxy that owns the directory.

### Collaboration

Each agent the proxy starts is given an MCP server (`v9-collab`, HTTP, loopback, per-process secret) with
two tools: `v9_list_agents` and `v9_ask_agent {agent, prompt, cwd?}`. An agent can therefore hand a
self-contained task to another agent — local or behind a chained proxy — and get the full reply back.
Delegated agents ask permission as usual; by default their permission requests are **declined**
(`--collab-approve` lets them run). `--max-depth` bounds how far delegation can nest, and
`--no-collab` turns the feature off.

## Client

```sh
cargo run -p v9-client
```

Add a connection in Settings (proxy address, access token, optional agent name), optionally add projects
(a directory on the machine the agent runs on), then start a thread. State is kept in `~/.v9/state.json`
(owner-readable only; it contains the tokens). Streamed replies, tool calls, plans and permission
requests are shown inline. Each thread opens its own ACP session; after a restart a thread starts a
fresh session, so the agent does not remember earlier turns.

The **Changes** panel (button in the thread header) shows what the agent changed since a checkpoint, per file
with coloured lines, and can restore the files to that point. Checkpoints belong to an ACP session and live in the
repository, so a resumed thread finds them again.

The **Terminal** button opens an emulated terminal (colours, cursor, resize, paste, arrow/Ctrl/Alt keys) in a
bottom panel.

For development, `V9_SNAPSHOT=out.ppm V9_DEMO_PROMPT='first|second|…'` (prompts sent one after another; `V9_THEME=dark` for dark mode) runs a scripted session against the first saved thread
(opens both panels, types into the shell) and writes a screenshot of the window, then exits. It saves state
like a normal run, so point `V9_STATE` at a scratch file.

## Mode and model

Under the message box, the client shows the permission mode and the model the agent offers for the
session and lets you change them. It reads session config options (`configOptions`, categories `mode`
and `model`) and falls back to the older `modes` / `models` fields; changes go out as
`session/set_config_option`, `session/set_mode` or `session/set_model`. Agents that offer neither
show no selector. An option the agent marks with `_meta.requiresUsageCredits: true` gets a
"Requires usage credits" tag; the client never guesses this from a model's name. Settings has a "Usage credits" list where you tick
the models that need credits yourself (it lists every model an agent has offered; you can also type an
id or name).

Not built yet: mobile clients.

## Development

```sh
cargo test --workspace
```

`v9-mock-agent` (in `v9-proxy`) is a scripted ACP agent the tests and demos use.

## Language

The client speaks English and Chinese. With no choice saved it follows the system language (any `zh` locale gives Chinese, everything else English); Settings > Language pins one. Strings are looked up by their English text in `crates/v9-client/src/i18n.rs`, so adding a language means adding a table there.
