import type { AcpRegistrySettings } from "../settings.ts";

// Runs under `node -e`: relays ACP JSON lines between stdio and the token-protected WebSocket proxy.
const BRIDGE_SOURCE = String.raw`
const [, rawAddress, agent] = process.argv;
const token = process.env.V9_ACP_TOKEN ?? "";
delete process.env.V9_ACP_TOKEN;
const base = /^wss?:\/\//i.test(rawAddress) ? rawAddress : "ws://" + rawAddress;
const url = new URL(base);
url.searchParams.set("token", token);
if (agent) url.searchParams.set("agent", agent);
const ws = new WebSocket(url);
const pending = [];
let open = false;
ws.addEventListener("open", () => {
  open = true;
  for (const line of pending.splice(0)) ws.send(line);
});
ws.addEventListener("message", (event) => {
  const text = typeof event.data === "string" ? event.data : Buffer.from(event.data).toString("utf8");
  process.stdout.write(text.endsWith("\n") ? text : text + "\n");
});
ws.addEventListener("close", (event) => process.exit(event.code === 1000 ? 0 : 1));
ws.addEventListener("error", () => {
  process.stderr.write("Unable to reach the ACP proxy (check address, token and agent name).\n");
  process.exit(1);
});
let buffer = "";
process.stdin.setEncoding("utf8");
process.stdin.on("data", (chunk) => {
  buffer += chunk;
  let index;
  while ((index = buffer.indexOf("\n")) >= 0) {
    const line = buffer.slice(0, index).trim();
    buffer = buffer.slice(index + 1);
    if (!line) continue;
    if (open) ws.send(line);
    else pending.push(line);
  }
});
process.stdin.on("end", () => ws.close(1000));
`;

export interface ProxySpawn {
  readonly args: ReadonlyArray<string>;
  readonly env: Record<string, string>;
}

/** Arguments and extra environment for `node` to bridge one ACP session to the proxy. */
export const proxySpawnFor = (
  settings: Pick<AcpRegistrySettings, "proxyUrl" | "proxyAgent"> & { readonly proxyToken: unknown },
): ProxySpawn => ({
  args: ["-e", BRIDGE_SOURCE, "--", settings.proxyUrl.trim(), settings.proxyAgent.trim()],
  env: { V9_ACP_TOKEN: typeof settings.proxyToken === "string" ? settings.proxyToken : "" },
});

export const proxyConfigured = (settings: Pick<AcpRegistrySettings, "proxyUrl">): boolean =>
  settings.proxyUrl.trim().length > 0;
