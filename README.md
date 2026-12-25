<p align="center"><img src="assets/logo-512.png" width="96" alt="V9 Code"></p>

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

The proxy releases idle local agent processes after 30 minutes. Set
`--idle-timeout <seconds>` or `V9_IDLE_TIMEOUT` to change the interval. Use
`0` to disable recycling. The client connection stays open and counts toward
`--max-conn`. The proxy skips upstream links, agents without ACP resume/load,
multiple sessions sharing a process, and sessions with outstanding requests,
tools or workspace calls. On Unix the agent runs in its own process group so
recycling also stops children that remain in that group.

The next request starts a fresh process and restores the original session ID
and acknowledged model, mode and config choices before forwarding the request.
History replay from `session/load` stays on the proxy. If restoration fails or
takes over 30 seconds the request fails and can be retried. The proxy never
substitutes a blank session during wake-up. History persistence depends on the
agent. Disable recycling for adapters that do not reliably persist sessions
or run background jobs outside the ACP request lifecycle.

### The workspace is on the client

The proxy only serves agents (token, chaining, collaboration). Projects are folders on the computer
running the client, picked with the system folder dialog. Agents reach them through the client, over ACP's
own client methods, so an agent on a remote proxy works on your local files:

- `fs/read_text_file`, `fs/write_text_file`: only inside the project folder (paths are canonicalized, so
  `..` and symlinks cannot leave it).
- `terminal/create|output|wait_for_exit|kill|release`: commands run on the client, in the project folder.
- The client advertises these capabilities only when the thread has a real project folder (not `/`).
- Checkpoints and diffs: before every prompt the client snapshots the project (tracked and untracked
  files, not ignored ones) as a git commit under `refs/v9/…` with a private index, so HEAD, the index
  and stash are untouched (`v9_core::git`). Restoring rewrites edited files and deletes files created
  since, after a safety checkpoint. The folder must be a git repository.
- The terminal panel is a local PTY (`$SHELL`) in the project folder.

**Agents that run on the proxy** (Claude Code, Codex …) have their own file and shell tools, which would use the
proxy's disk. So when the client advertises the capabilities above, the proxy starts a per-connection MCP server
(`v9-workspace`: `read_file`, `write_file`, `edit_file`, `run_command`; HTTP, loopback, secret) and hands it to the agent
at `session/new`. Its tools forward to the client over the same WebSocket as `fs/*` and `terminal/*` requests, where
the folder confinement applies. For Claude Code the proxy also sends `_meta.claudeCode.options.tools` (only Task,
TodoWrite, WebFetch, WebSearch, ExitPlanMode stay built in) and a system-prompt note naming the project folder. The agent still
asks for permission as usual, and the client enforces the folder. `--no-workspace` turns the bridge off. Not covered:
agents whose built-in tools cannot be switched off (Codex keeps its own shell on the proxy).

If a client's path does not exist on the proxy's machine, the proxy starts the agent in its own `--cwd`
instead; the agent still edits the client's files through the methods above.

### The terminal panel as an agent tool

With **Settings > Terminal > Let agents use the terminal** on (off by default), the proxy's `terminal` tool lets the agent
read the panel's screen, type into it, press keys (`Enter`, `Ctrl+C`, arrows …) and wait for output or for a text to appear,
so it can drive `ssh`, `vim`, a REPL or a dev server together with you. The shell is the one you see and can type in at any
time. Every `send` / `key` shows a question first (*Allow*, *Allow for this thread*, *Deny*). For one-off commands the agent
keeps using `run_command`.

### Skills on the client

A skill is a folder with a `SKILL.md` (a name and a description in its front matter, then the instructions) that tells an
agent how to do one kind of task. The agents run on the proxy's machine, which cannot read the client's folders, so the
skills stay on the client: **Settings > Skills** lists those of the project (`.claude/skills`, `.agents/skills`,
`.codex/skills`), the ones added through V9 (`~/.v9/skills`), the user's own (`~/.agents/skills`, `~/.claude/skills`,
`~/.codex/skills`) and Codex's system ones (`~/.codex/skills/.system`, off until switched on), each with a switch.
*Add* takes a folder, a `.zip` file, a GitHub link (a repository, or a folder in it) or makes a new skill; only the skills
added through V9 can be removed there.

A skill is for the agent whose folder it lives in: what is really in `.claude/skills` is for Claude, what is in
`.codex/skills` (and Codex's system skills) for Codex, and what is in `.agents/skills` or was added through V9 for every
agent (a link in `.claude/skills` to a skill kept in `.agents/skills` counts as shared). Each row's label (*All agents*,
*Claude*, *Codex*) says so and can be changed. An agent is told about, can load, and is offered with `@` only the skills
that are for it: the agent is the one named by the connection's *Agent name*, and a connection with none (or another
agent than Claude and Codex) gets the skills that are for all. Two skills with one name can be for different agents; for
one agent the first (the project's before the user's) wins.

The client names the enabled skills (name and description, at most 60) in its `initialize` (`_meta.v9.computer.skills`).
The proxy lists them on its `skill` tool, and an agent calls `skill {name}` to load one: the client answers with the
`SKILL.md`, the skill's folder and its files, and `skill {name, file}` reads one of those files (text, inside the folder).
A script of a skill runs through the usual `run_command`. Changes apply to sessions opened or reconnected afterwards.

In a conversation an agent loads a skill by itself when the task matches its description. To make it use one, type `@` and
the name (the list after `@` shows the tools and then the skills that are on; Tab or Enter takes one), or pick it from the
**+** menu > *Skills*. A message that names skills is sent with a first line telling the agent to load them with the `skill`
tool; the conversation shows the message as typed.

### Lock-down (the client cannot reach the proxy's machine)

A client is not trusted with the proxy's machine. For agents that run on the proxy, every session is sealed
unless the operator passes `--host-tools`:

- The agent's own file and shell tools are off (`Bash`, `Read`, `Write`, `Edit`, `Glob`, `Grep` … are both left out of `tools` and put in
  `disallowedTools`), whether or not the client has a project folder. Only the client's computer is reachable, through `v9-workspace`.
- The client's `_meta` is dropped (it carries the agent's options: tools, permission mode, hooks, env).
- Client-supplied stdio `mcpServers` are dropped (they are command lines); only HTTP/SSE servers stay.
- The agent starts in the proxy's `--cwd`, never in a directory the client names. Delegated agents get the same treatment.
- The proxy's `V9_TOKEN`, `V9_AGENT` and `V9_AGENTS_FILE` are removed from the agent's environment.
- Slash commands are fenced. A message that starts with `/name` is run by the agent as a command, and `/login`, `/add-dir`,
  `/mcp`, `/permissions` and the like act on the proxy's machine. Only `compact,context,cost,usage,status,help` pass by
  default; anything else gets a JSON-RPC error and never reaches (or wakes) the agent. The commands the agent advertises are cut
  down to the same list, so the client's `/` completion never offers a refused one. Change the list with `--slash-allow a,b`
  (`V9_SLASH_ALLOW`); `*` allows all and is unsafe. Paths such as `/etc/hosts` are text, not commands. A message that starts
  with `!` (Claude Code's shell mode) is refused the same way, since it runs a shell command on the proxy's machine; only `*` or
  an explicit `!` in `--slash-allow` lets it through.

Not covered: agents whose built-in shell cannot be switched off over ACP (Codex). Run those in a container or as an
unprivileged user, or do not offer them to untrusted clients.

### Resuming threads

A thread remembers its ACP session id (in `~/.v9/state.json`). After a restart, the next message reconnects and
asks the agent to pick the session up again: `session/resume` when the agent advertises it, otherwise
`session/load` (the history it replays is dropped, since the thread already shows it). If the agent cannot
restore the session, a new one is started and the thread says so. Agents that support neither start fresh
every time. Verified against `claude-agent-acp`: a restarted thread kept its session id and the agent remembered
the earlier turn. `V9_REAL_AGENT=<cmd> cargo test -p v9-client --test real_agent -- --ignored` repeats that check
(it spends two tiny prompts of the agent's own quota).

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

### Desktop plugin requirements

The macOS app includes a precompiled `v9-helper` for Documents, PDF, Computer and the private WebKit browser. Building from source requires the Swift compiler and macOS SDK. Users of the packaged app need neither Xcode nor Office. Computer asks for confirmation and requires Accessibility permission for clicks and typing. The target app must be installed.

Spreadsheets reads and writes .xlsx files in the client without Python. Both Windows x64 release packages include a private Chromium build and app-local Visual C++ runtime DLLs. Extract the entire portable ZIP before launching `v9-client.exe`. Keep the `browser` directory and DLLs beside it. Windows source builds without a bundle and Linux builds use an installed Chromium-based browser. Windows includes Documents and PDF alongside Spreadsheets and Browser. Computer is available only on macOS. Set `V9_BROWSER` to a compatible executable to override browser selection on any platform. On macOS, Chromium is also a fallback if WebKit cannot start.

Windows Documents supports UTF-8 TXT and Markdown, DOCX and RTF. DOCX replacement works across styled runs within a paragraph. RTF writes regenerate the document from plain text and lose rich formatting. Windows PDF uses the bundled Chromium for creation and a Rust parser for verification and selectable text extraction. It does not require Office or Acrobat.

Windows release builds use `assets/windows-bundle.py` with Python 3.11+ and the Visual Studio x64 redistributable files on the build host. Update VERSION and SHA256 together when refreshing the bundled browser for security fixes. The client never downloads it at runtime.

The optional iOS Simulator needs Xcode and an installed iOS runtime. Install idb and idb-companion for touch and keyboard input. Simulator screenshots work without them.

On macOS, local debug and release binaries in the default Cargo target directory automatically launch **V9 Code.app**. To build and open the debug bundle manually, run

```sh
cargo build -p v9-client && ./assets/make-app.sh target/debug/v9-client && open "target/debug/V9 Code.app"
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

## Code mode

The switch at the top left of the sidebar changes the window between chat and code. Code mode shows the files of a project folder on this computer (explorer, with a project picker) and opens them in tabs: line numbers, colours for Rust, JavaScript/TypeScript, Python, Java, PHP, C-like languages, JSON, TOML, YAML, Markdown and shell, Cmd+S to save, and a prompt before closing a tab with unsaved changes. Files above 2 MB or that are not UTF-8 are not opened. The explorer and the open files follow the disk: what another program adds, removes, renames or changes shows within a second (a tab without changes of its own reads the file again, keeping its caret and scroll; one with changes says so and offers to reload or keep its copy; a deleted file is flagged and can be closed, or kept and saved again). The open tabs, the one in front, each caret and how far each is scrolled come back after a restart (a file that is gone is skipped; unsaved changes are not kept). The magnifier in the explorer header (or Cmd+Shift+F, which takes the selected text) searches the whole project, laid out like VS Code's search: the switches for case, whole word and regular expression sit inside the field; results come as you type (Shift+Enter in the field breaks the line: a query can span lines), grouped by file with a count and the match lit; a click opens the file at the match. The arrow at the left opens a replace row (preserve case with `AB`, groups `$1` in a regular expression; each match shows struck through with its replacement next to it; replace all opens a page that lists each file with its lines before and after and asks first, one file or one hit replace from the row). `…` shows the files to include and to leave out (`*.rs, src/, *.min.js`). `.gitignore` files are read in every folder (patterns, `**`, `!` rules), and `node_modules`, `target` and the like are left out; binary files and files above 2 MB are not searched; up to 5000 hits. Files with unsaved changes are never replaced; a replacement is written to disk at once, and "Undo replace" puts back the files that are still as it left them. "Open in editor" puts the hits in a text file in a tab. Settings → Editor switches the minimap, sticky scroll, indent guides and bracket colours on and off.

PHP heredocs and the variables in PHP strings, and JavaScript patterns (`/ab+c/g`, in red) are coloured too, and files are coloured up to the 2 MB the editor opens. Comments are plain grey, nothing in them is coloured. Variables, parameters and properties are light blue (`$x` in PHP, any lower-case name elsewhere), module paths (`std::fmt`) are namespace-coloured, and a TypeScript call with type arguments (`useState<string>(0)`) is a call. PHP is coloured the way VS Code does it: flow keywords (`if`, `return`, `throw`, `new`) apart from declarations (`function`, `class`, `static`, types), function and method calls and declarations, constants (`CURLOPT_TIMEOUT`, `self::MAX`), class names, `$this`, and attributes; the HTML outside `<?php … ?>` is left plain. Rust, JavaScript/TypeScript, Python, Java and the C-like languages get the same split: flow keywords (`if`, `return`, `try`, `import`, `await` …) apart from declarations, called functions and the name after `fn`/`def`/`function`/`func` (and Rust macros such as `println!`), and constants in capitals (`MAX_LEN`); shell colours its flow keywords too.

Above the text are breadcrumbs: the path of the file, then the classes, functions and methods the caret is in (for markdown, the headings). A folder in the path lists what is next to it (a pick opens the file or shows the folder in the explorer); the file name lists every symbol of the file, and a symbol lists the ones next to it; a pick goes there. Symbols are found for Rust, JavaScript/TypeScript, Python, Java, C-like languages (Go included), PHP and markdown, and for the keys of JSON and YAML files and the tables of TOML; functions and types declared on one line count too. Names are tracked as in VS Code: resting the pointer on a function, method, class, property, constant or variable shows its declaration in colour with the comment above it (`@param` and `@return` lines included); Cmd+click (Ctrl+click elsewhere) or F12 goes to where it is declared, in the project (read in the background with the `.gitignore` files applied, and read again after a save and every 30 seconds) or in the open files as they are in the editor; a name with several declarations says so (`Show 3 definitions`) and lists them to pick from instead of guessing (also Alt+F12 and the right-click menu; arrows and Enter, or a click). Cmd+click on a declaration, or Shift+F12, lists where the name is used, in the search. Ctrl+- and Ctrl+Shift+- (Alt+Left and Alt+Right outside macOS, or the mouse's back and forward buttons) go back and forward through the jumps. It reads the text instead of running a language server: `$this->name`, `self::name`, `Foo::name`, `new Foo`, `(new Foo())->name()` and `$x = $this->make(); $x->name()` are followed to the class and its parents, through typed parameters, `new`, property types, return types and `@return` / `@var`; where the type cannot be told, every member of that name is listed. Works for Rust, JavaScript/TypeScript, Python, Java, PHP and C-like languages. A name the project does not declare but the language has (`is_array`, `array_map`, `arr.map`, `Math.max`, `len`, `os.path.join`, `println!`, `fmt.Println`, `printf`, …) gets a card too: a line on what it does, and its signature; this covers the commonly used functions and methods of the standard library of PHP, JavaScript/TypeScript, Python, Rust, Java, Go and C/C++ (the tables are text files in `assets/builtins`, in English), and when a method is called on a value whose type is not known, every type that has a method of that name is listed. The editor lights the line the caret is on and folds code: an arrow in the margin next to a line that opens a block (`{ … }`, `[ … ]`, an indented Python or YAML body, or a run of two or more `use` / `import` / `#include` lines, which folds to its first line, or the lines from a `#region` comment to its `#endregion`, or a block comment over several lines) folds it to a `⋯` box (click the box or the arrow to open it; Cmd+Alt+[ folds the block around the caret, Cmd+Alt+] opens it, with Shift every block; Up and Down step over a fold (with Shift the selection takes the whole fold in, which stays shut); Cmd+K then Cmd+0 folds everything, J opens everything, L toggles the block at the caret, 1–7 fold that level, 8 / 9 fold / open the regions, / folds the block comments, [ / ] fold / open the block at the caret with what is inside; and a search hit or a jump to a problem inside one opens it; the folds of a file are remembered and put back when it is opened again, also after a restart, unless the line that opens a fold has changed since). It also has sticky scroll (the lines of the blocks that hold the top line — `class`, `function`, `if`, an indented Python body — stay pinned at the top, up to five; click one to go there) indent guides (the guide of the caret's block is brighter), bracket pairs coloured by nesting depth (red when a bracket has no partner; the pair next to the caret is boxed), a margin bar like VS Code's on every line that differs from what git has staged (green added, blue changed, a red triangle where lines were removed), an overview ruler at the right edge (the same changes, problems, matches of the search and the caret, placed where they are in the whole file; a click goes there), a minimap on the right (click or drag to scroll; folded lines are left out of it, and a `#region` shows its name there), find and replace (Cmd+F; a panel floating at the top right of the text; match case, previous/next, replace one or all), multiple cursors (Cmd+D adds the next occurrence of the selection, Cmd+Shift+L selects every occurrence, Alt+click adds a caret; typing, Backspace, Delete, Enter and paste go to all of them, arrow keys or Esc go back to one), a syntax check (red wave under unbalanced or mismatched brackets, unterminated strings and comments, a missing `:` in Python, and JSON that does not parse; the message shows on hover, the status bar counts the problems and jumps to the next one), "Add to chat" in the right-click menu puts the selection in the message box as a chip with its file and lines (`.env.example:29-31`, a cross removes it) and brings the conversation forward; the code goes with the message and the agent reads it as a block under its path and lines; in the conversation the message shows the same chip, a click on it opens the code under it (and another closes it); copying or exporting the message gives the fenced block, and editing it puts the chips back in the box; the same lines are added once; and file management in the explorer (new file and new folder from the header or the right-click menu, rename, delete; deleting is permanent and asks first).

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

Code layout, naming, performance and testing conventions are in [DEVELOPMENT.md](DEVELOPMENT.md).

## Language

The client speaks English and Chinese. With no choice saved it follows the system language (any `zh` locale gives Chinese, everything else English); Settings > Language pins one. Strings are looked up by their English text in `crates/v9-client/src/i18n.rs`, so adding a language means adding a table there.

## App icon

`assets/` holds the mark (`logo.svg`) and the app icon (`icon.svg`, PNG sizes, `v9.icns`, `v9.ico`). The window uses it on every platform; on macOS run `./assets/make-app.sh` after `cargo build --release -p v9-client` to get `target/V9 Code.app` with the icon in the Dock.

## Releases

Push a tag like `v0.0.5` and the `Release` workflow builds the client and the proxy for macOS (Apple silicon and Intel), Linux and Windows and publishes them as a GitHub release. Run it by hand from the Actions tab (with the tag) to add platforms to an existing release.

`scripts/release.sh` does the whole thing: it checks the tree, runs the checks, bumps the version, commits `Release X.Y.Z`, tags it and pushes (see DEVELOPMENT.md).

macOS builds are signed with a Developer ID certificate and notarized when these repository secrets are set (the same ones the V8 project uses): `APPLE_CERTIFICATE` (base64 of the `.p12`), `APPLE_CERTIFICATE_PASSWORD`, `APPLE_ID`, `APPLE_PASSWORD` (an app-specific password) and `APPLE_TEAM_ID`. Without them the macOS build is left unsigned.

On macOS the release carries a guided installer (`V9-Code-…-macos-arm64.pkg` / `-macos-x64.pkg`: Introduction, License, Destination, Install, Summary, in English and Chinese) next to the plain `.zip` of the app. It is built by `assets/make-pkg.sh` (resources in `assets/pkg/`). To have the `.pkg` itself signed and notarized, add a "Developer ID Installer" certificate as `APPLE_INSTALLER_CERTIFICATE` (base64 of its `.p12`; the password is `APPLE_INSTALLER_CERTIFICATE_PASSWORD`, or `APPLE_CERTIFICATE_PASSWORD` when omitted). Without it the `.pkg` is unsigned, and macOS asks the user to approve it in System Settings > Privacy & Security.

## Network requests as an agent tool

The `http` tool makes an HTTP(S) request from the **client's** computer, never from the proxy machine, so
an agent can reach the user's servers, intranet and local dev servers, or find the user's own public IP.
It is off until the user turns on *Settings > Agents > Let agents make network requests*. The first request to
each host asks, and a request that changes something (anything but GET and HEAD) always asks; addresses on the
user's own machine or network are marked in the question. Same-host redirects are followed, a redirect to another
host is reported instead, bodies are cut at 1 MB, and only http and https addresses are accepted.
