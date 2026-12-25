// Full path against a running platform: node tests/remote-smoke.mjs http://127.0.0.1:8780
// Creates a throw-away account (smoke-*@example.com) with two devices and relays messages between them.
const BASE = process.argv[2] || "http://127.0.0.1:8780";
const WS = BASE.replace(/^http/, "ws");
const rid = () => Math.random().toString(16).slice(2, 10) + Math.random().toString(16).slice(2, 10);
let failed = false;
const check = (name, ok, extra = "") => { console.log((ok ? "PASS " : "FAIL ") + name + (ok ? "" : " " + extra)); if (!ok) failed = true; };

async function api(path, { method = "GET", token, body } = {}) {
  const r = await fetch(BASE + path, { method, headers: { "Content-Type": "application/json", ...(token ? { Authorization: "Bearer " + token } : {}) }, body: body ? JSON.stringify(body) : undefined });
  return { status: r.status, json: await r.json().catch(() => ({})) };
}
function open(path, token) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(`${WS}${path}?token=${encodeURIComponent(token)}`);
    ws.queue = []; ws.waiters = [];
    ws.onmessage = (m) => { const w = ws.waiters.shift(); w ? w(m.data) : ws.queue.push(m.data); };
    ws.onopen = () => resolve(ws);
    ws.onerror = () => reject(new Error("ws error " + path));
    ws.onclose = () => { ws.closed = true; ws.waiters.splice(0).forEach((w) => w(null)); };
  });
}
const next = (ws, ms = 5000) => new Promise((res, rej) => {
  if (ws.queue.length) return res(ws.queue.shift());
  if (ws.closed) return res(null);
  const t = setTimeout(() => rej(new Error("timeout")), ms);
  ws.waiters.push((d) => { clearTimeout(t); res(d); });
});

const email = `smoke-${rid()}@example.com`;
const dev = (n) => ({ client_key: "smoke-" + rid(), name: n, platform: "smoke", app_version: "0" });
let r = await api("/api/auth/register", { method: "POST", body: { email, password: "smoke-test-pass", device: dev("Controller") } });
check("register + bind first device", r.status === 200 && r.json.device?.id, JSON.stringify(r.json));
const tokA = r.json.token, devA = r.json.device.id;
r = await api("/api/auth/login", { method: "POST", body: { email, password: "smoke-test-pass", device: dev("Controlled") } });
const tokB = r.json.token, devB = r.json.device.id;
check("second device on the same account", devA !== devB);
r = await api("/api/devices", { token: tokA });
check("both devices listed", r.json.devices?.length === 2);

const ctlA = await open("/ws/device", tokA);
check("control hello", JSON.parse(await next(ctlA)).type === "hello");
const ctlB = await open("/ws/device", tokB);
await next(ctlB);
const pres = JSON.parse(await next(ctlA));
check("A sees B come online", pres.type === "presence" && pres.device_id === devB && pres.online === true);

r = await api("/api/tunnels", { method: "POST", token: tokA, body: { to: devB, purpose: "acp" } });
check("relay created", r.status === 200 && r.json.tunnel, JSON.stringify(r.json));
const inc = JSON.parse(await next(ctlB));
check("B is told about the relay", inc.type === "tunnel.incoming" && inc.tunnel === r.json.tunnel && inc.from === devA);

const a = await open(r.json.ws, tokA), b = await open(r.json.ws, tokB);
a.send(JSON.stringify({ jsonrpc: "2.0", id: 1, method: "session/prompt", params: { text: "hello from A" } }));
check("A -> B", JSON.parse(await next(b)).params.text === "hello from A");
b.send(JSON.stringify({ jsonrpc: "2.0", id: 1, result: { text: "hello from B" } }));
check("B -> A", JSON.parse(await next(a)).result.text === "hello from B");
b.close();
check("A is closed when B leaves", (await next(a)) === null);

for (const [t, d] of [[tokA, devB], [tokA, devA]]) await api("/api/devices/" + d, { method: "DELETE", token: t });
console.log("account used:", email);
process.exit(failed ? 1 : 0);
