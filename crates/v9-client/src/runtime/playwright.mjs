// Playwright sidecar for the agent's browser. One JSON request per line on stdin, one JSON answer per line on stdout:
//   in : {"id": 1, "args": {"action": "click", "selector": "#ok"}}
//   out: {"id": 1, "text": "...", "image": "<base64 jpeg>"}  or  {"id": 1, "error": "..."}
// Input from the panel (no answer): {"input": {"type": "mouse"|"wheel"|"text"|"key"|"resize", ...}}.
// Unprompted lines: {"event": "url", "url": "..."} and {"event": "frame", "image": "<base64 jpeg>"}.
import { createRequire } from "node:module";
import readline from "node:readline";
import path from "node:path";
import { execFileSync } from "node:child_process";

const [, , libDir, vw = "1000", vh = "700"] = process.argv;
const VIEW = { width: Number(vw), height: Number(vh) };
const send = (o) => process.stdout.write(JSON.stringify(o) + "\n");
const require = createRequire(path.join(path.resolve(libDir), "x.js"));
const { chromium } = require("playwright-core");

const headless = process.env.V9_PLAYWRIGHT_HEADED ? false : true;
// a bundled Chromium (Windows) is named by V9_PLAYWRIGHT_CHROME; otherwise Playwright finds its own
// Headless Chromium renders in software (SwiftShader) unless told otherwise: ask for the GPU through the platform's
// native graphics API. Chromium falls back to software by itself where there is no usable GPU (VMs, CI).
// V9_PLAYWRIGHT_GPU=0 turns this off.
const GPU = process.env.V9_PLAYWRIGHT_GPU === "0" ? [] : [
  "--enable-gpu", "--ignore-gpu-blocklist", "--enable-gpu-rasterization", "--enable-zero-copy",
  ...({ darwin: ["--use-angle=metal"], win32: ["--use-angle=d3d11"] }[process.platform] ?? []),
];
const browser = await chromium.launch({ headless, executablePath: process.env.V9_PLAYWRIGHT_CHROME || undefined, args: GPU });
const context = await browser.newContext({ viewport: VIEW });
let page = await context.newPage();
let cdp = null;
// the panel's live picture: the page is screencast as it changes (jpeg frames the client draws), and the user's
// mouse and keyboard in the panel come back as {"input": ...} lines
async function attach(p) {
  page = p;
  try { await cdp?.send("Page.stopScreencast"); } catch {}
  cdp = await context.newCDPSession(p);
  // at most ~30 frames a second, but never lose the last one: a still page must end on its newest picture
  let latest = null, timer = null, sentAt = 0;
  const flush = () => { timer = null; sentAt = Date.now(); send({ event: "frame", image: latest }); latest = null; };
  cdp.on("Page.screencastFrame", async (f) => {
    latest = f.data;
    if (!timer) timer = setTimeout(flush, Math.max(0, 33 - (Date.now() - sentAt)));
    try { await cdp.send("Page.screencastFrameAck", { sessionId: f.sessionId }); } catch {}
  });
  await cdp.send("Page.startScreencast", { format: "jpeg", quality: 70, everyNthFrame: 1 });
  send({ event: "url", url: p.url() });
}
const watch = (p) => {
  p.on("framenavigated", (f) => f === p.mainFrame() && p === page && send({ event: "url", url: p.url() }));
  // closing the last window ends the session (otherwise Chrome stays running with no window, and keeps its Dock icon)
  p.on("close", () => {
    if (p !== page) return;
    const last = context.pages().at(-1);
    if (last) attach(last).catch(() => {}); else shutdown();
  });
};
watch(page);
await attach(page);
context.on("page", (p) => { watch(p); attach(p).catch(() => {}); });
// The browser must never outlive this process. It is closed politely first; then whatever is still running below us is
// killed. Playwright starts Chrome detached, in a group of its own, so each child's group is killed, not just ours.
let closing = false;
async function shutdown() {
  if (closing) return;
  closing = true;
  await Promise.race([browser.close().catch(() => {}), new Promise((r) => setTimeout(r, 2000))]);
  if (process.platform !== "win32") {
    let kids = [];
    try { kids = execFileSync("pgrep", ["-P", String(process.pid)], { encoding: "utf8" }).split("\n").filter(Boolean).map(Number); } catch {}
    for (const pid of kids) {
      try { process.kill(-pid, "SIGKILL"); } catch {}
      try { process.kill(pid, "SIGKILL"); } catch {}
    }
  }
  process.exit(0);
}
for (const sig of ["SIGTERM", "SIGINT", "SIGHUP"]) process.on(sig, shutdown);
browser.on("disconnected", shutdown);

const shot = async () => (await page.screenshot({ type: "jpeg", quality: 75 })).toString("base64");
const url = (u) => {
  u = u.trim();
  if (/^[a-z][a-z0-9+.-]*:/i.test(u) && !/^localhost:/i.test(u)) return u;
  return /^(localhost|127\.0\.0\.1|\[::1\])/.test(u) ? "http://" + u : "https://" + u;
};
const target = (a) => (a.selector ? page.locator(a.selector).first() : null);
const KEYS = { esc: "Escape", return: "Enter", up: "ArrowUp", down: "ArrowDown", left: "ArrowLeft", right: "ArrowRight", space: "Space" };

const ELEMENTS = () => {
  const sel = "a[href],button,input,select,textarea,summary,[role=button],[role=link],[role=tab],[role=menuitem],[onclick],[contenteditable=true]";
  const out = [];
  for (const e of document.querySelectorAll(sel)) {
    const r = e.getBoundingClientRect();
    if (r.width < 2 || r.height < 2 || r.bottom < 0 || r.top > innerHeight || r.right < 0 || r.left > innerWidth) continue;
    const st = getComputedStyle(e);
    if (st.visibility === "hidden" || st.display === "none") continue;
    const label = (e.innerText || e.value || e.placeholder || e.getAttribute("aria-label") || e.title || e.alt || "").trim().replace(/\s+/g, " ").slice(0, 60);
    let path = e.tagName.toLowerCase();
    if (e.id) path += "#" + CSS.escape(e.id);
    else if (e.getAttribute("name")) path += '[name="' + e.getAttribute("name") + '"]';
    out.push(`${out.length + 1}. <${e.tagName.toLowerCase()}${e.type ? " type=" + e.type : ""}> "${label}" ${path} at (${Math.round(r.x + r.width / 2)}, ${Math.round(r.y + r.height / 2)})`);
    if (out.length >= 80) break;
  }
  return out.join("\n");
};

async function run(a) {
  let text = "";
  switch (a.action) {
    case "navigate": {
      const u = url(a.url ?? (() => { throw new Error('"url" is required'); })());
      await page.goto(u, { waitUntil: "load", timeout: 30000 }).catch((e) => {
        if (!/Timeout/.test(e.message)) throw new Error(`cannot open ${u}: ${e.message.split("\n")[0]}`);
      });
      text = `Opened ${u}`;
      break;
    }
    case "back": await page.goBack({ timeout: 15000 }).catch(() => {}); break;
    case "forward": await page.goForward({ timeout: 15000 }).catch(() => {}); break;
    case "reload": await page.reload({ timeout: 30000 }).catch(() => {}); break;
    case "click": {
      const loc = target(a);
      if (loc) { await loc.click({ timeout: 8000 }); text = `Clicked ${a.selector}`; }
      else if (a.x != null && a.y != null) { await page.mouse.click(a.x, a.y); text = `Clicked (${Math.round(a.x)}, ${Math.round(a.y)})`; }
      else throw new Error('give a "selector", or "x" and "y"');
      await page.waitForLoadState("load", { timeout: 3000 }).catch(() => {});
      break;
    }
    case "type": {
      if (a.text == null) throw new Error('"text" is required');
      const loc = target(a);
      if (loc) { await loc.click({ timeout: 8000 }); await loc.fill(a.text, { timeout: 8000 }).catch(() => page.keyboard.insertText(a.text)); }
      else await page.keyboard.insertText(a.text);
      if (a.submit) { await page.keyboard.press("Enter"); await page.waitForLoadState("load", { timeout: 5000 }).catch(() => {}); }
      text = `Typed ${[...a.text].length} characters`;
      break;
    }
    case "key": {
      if (!a.key) throw new Error('"key" is required');
      await page.keyboard.press(KEYS[a.key.toLowerCase()] ?? a.key);
      await page.waitForTimeout(300);
      break;
    }
    case "scroll":
      await page.mouse.move(VIEW.width / 2, VIEW.height / 2);
      await page.mouse.wheel(0, a.dy ?? 400);
      await page.waitForTimeout(300);
      break;
    case "text": {
      const s = await page.evaluate(() => document.title + "\n\n" + document.body.innerText);
      return { text: s.slice(0, 30000), image: await shot() };
    }
    case "elements": {
      const list = await page.evaluate(ELEMENTS);
      const size = page.viewportSize();
      text = `Interactive elements in view (${size.width}x${size.height}):\n${list}`;
      break;
    }
    case "snapshot":
      text = (await page.locator("body").ariaSnapshot({ timeout: 8000 })).slice(0, 30000);
      return { text };
    case "eval": {
      if (!a.expression) throw new Error('"expression" is required');
      const v = await page.evaluate(`(async () => (${a.expression}))()`);
      return { text: (JSON.stringify(v, null, 2) ?? "undefined").slice(0, 30000) };
    }
    case "screenshot": break;
    default: throw new Error(`unknown browser action ${a.action}`);
  }
  return { text: `${text}${text ? "\n" : ""}Page: ${page.url()}`, image: await shot() };
}

send({ event: "ready" });
const rl = readline.createInterface({ input: process.stdin });
// what the user does in the panel: applied at once, not queued behind the agent's actions
const DOWN = { Enter: 13, Backspace: 8, Tab: 9, Escape: 27, Delete: 46, ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40, Home: 36, End: 35, PageUp: 33, PageDown: 34 };
async function userInput(i) {
  if (!cdp) return;
  switch (i.type) {
    case "mouse": {
      const type = { move: "mouseMoved", down: "mousePressed", up: "mouseReleased" }[i.kind];
      if (type) await cdp.send("Input.dispatchMouseEvent", { type, x: i.x, y: i.y, button: i.button ?? "none", buttons: i.buttons ?? 0, clickCount: i.kind === "move" ? 0 : (i.clicks ?? 1) });
      break;
    }
    case "wheel":
      await cdp.send("Input.dispatchMouseEvent", { type: "mouseWheel", x: i.x, y: i.y, deltaX: i.dx ?? 0, deltaY: i.dy ?? 0 });
      break;
    case "text": await page.keyboard.insertText(i.text); break;
    case "key":
      if (i.key in DOWN || i.chord) {
        if (i.chord) await page.keyboard.press("ControlOrMeta+" + i.key);
        else if (i.down) await page.keyboard.down(i.key); else await page.keyboard.up(i.key);
      }
      break;
    case "resize":
      await page.setViewportSize({ width: Math.max(200, Math.round(i.width)), height: Math.max(200, Math.round(i.height)) });
      VIEW.width = Math.round(i.width); VIEW.height = Math.round(i.height);
      break;
  }
}

// requests run one at a time, in order
let queue = Promise.resolve();
rl.on("line", (line) => {
  let req;
  try { req = JSON.parse(line); } catch { return; }
  if (req.input) { userInput(req.input).catch(() => {}); return; }
  queue = queue.then(async () => {
    try { send({ id: req.id, ...(await run(req.args)) }); }
    catch (e) { send({ id: req.id, error: String(e.message ?? e).split("\n")[0] }); }
  });
});
// the client closed the pipe (it quit, or it dropped this session)
rl.on("close", shutdown);
