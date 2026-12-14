# V9 Code

V9 Code is a GUI for coding agents, built on [T3 Code](https://github.com/pingdotgg/t3code) (MIT).
It keeps the T3 Code server, web, desktop and mobile clients, and changes one thing:
**every agent connects through an access token**, the same way the V8 operations client
attaches agents.

Instead of launching Codex, Claude Code, Cursor, OpenCode and the rest as local CLIs with
their own sign-in flows, V9 Code talks to an
[Agent Client Protocol](https://agentclientprotocol.com) (ACP) proxy over WebSocket:

```
ws://HOST:PORT/?token=TOKEN[&agent=NAME]
```

| Field         | Meaning                                                                                 |
| ------------- | --------------------------------------------------------------------------------------- |
| Proxy address | `host:port` of the proxy, or a full `ws://` / `wss://` URL                              |
| Access token  | Sent as the `token` query parameter; stored as a secret on the host, never in arguments |
| Agent name    | Optional. Picks one agent on the proxy; blank uses the proxy default                    |

Each provider instance in **Settings → Providers → Add** is one proxy + token + agent name.
Add several instances to reach several agents or several machines.

The proxy is the V8 `acp-proxy` service (`crates/acp-proxy` in V8). Any server speaking the
same protocol works: line-delimited JSON-RPC forwarded verbatim over WebSocket, `401` for a bad
token and `404` for an unknown agent. The proxy runs the agent on its own machine, so that
machine's agent login and quota are what you use. Traffic is not encrypted by `ws://`; use a VPN,
an SSH tunnel or a `wss://` reverse proxy across networks, and rotate tokens regularly.

## How it works

`packages/provider-acp-registry` is the single built-in driver. Its new `proxy` source starts
`node -e <bridge>` per session ([`proxyBridge.ts`](packages/provider-acp-registry/src/server/proxyBridge.ts)),
which relays ACP lines between stdio and the WebSocket. The token travels in the child's
environment (`V9_ACP_TOKEN`), not in its arguments. Node.js 22+ must be on `PATH` of the machine
running the V9 Code server (it provides the built-in `WebSocket`).

The other built-in drivers (Codex, Claude, Cursor, OpenCode, Antigravity, Kiro, Pi, Muse, fx)
are no longer registered; their source stays in the tree to keep upstream merges easy.

## Develop

```bash
pnpm install
node_modules/.bin/vp run dev
node_modules/.bin/vp run check
```

See [AGENTS.md](AGENTS.md) and `docs/` for the upstream architecture notes. The original T3 Code
README is kept at [docs/UPSTREAM_README.md](docs/UPSTREAM_README.md). T3 Code's name and logos
are covered by [TRADEMARK.md](TRADEMARK.md); V9 Code does not use them.

## License

MIT, as upstream. See [LICENSE](LICENSE).
