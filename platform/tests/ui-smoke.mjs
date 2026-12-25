// Web page smoke test: node tests/ui-smoke.mjs http://127.0.0.1:8780
// With V9P_PASSWORD_AUTH=true on the platform it runs the whole email/password flow; without, it checks that the
// page offers GitHub / Google only.
// Drives headless Chrome through the DevTools protocol (not subject to the page's CSP).
import { spawn } from "node:child_process";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const BASE = process.argv[2] || "http://127.0.0.1:8780";
const CHROME = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const PORT = 9333;
const chrome = spawn(CHROME, [
  "--headless=new", `--remote-debugging-port=${PORT}`, `--user-data-dir=${mkdtempSync(join(tmpdir(), "v9p-ui-"))}`, "--no-first-run", "about:blank",
], { stdio: "ignore" });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let ws, id = 0;
const pending = new Map();
const errors = [];

async function connect() {
  for (let i = 0; i < 50 && !ws; i++) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${PORT}/json`)).json();
      const page = list.find((t) => t.type === "page");
      if (page) ws = new WebSocket(page.webSocketDebuggerUrl);
    } catch {}
    if (!ws) await sleep(200);
  }
  await new Promise((r) => (ws.onopen = r));
  ws.onmessage = (m) => {
    const d = JSON.parse(m.data);
    if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); }
    if (d.method === "Runtime.exceptionThrown") errors.push(d.params.exceptionDetails.exception?.description || d.params.exceptionDetails.text);
    if (d.method === "Log.entryAdded" && d.params.entry.level === "error" && !(String(d.params.entry.url).includes("/api/") && /status of 4\d\d/.test(d.params.entry.text))) errors.push(d.params.entry.text + " " + (d.params.entry.url || ""));
  };
}
const send = (method, params = {}) => new Promise((r) => { const i = ++id; pending.set(i, r); ws.send(JSON.stringify({ id: i, method, params })); });
const js = async (expression) => {
  const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (r.result.exceptionDetails) throw new Error(JSON.stringify(r.result.exceptionDetails));
  return r.result.result.value;
};
const check = (name, ok, extra = "") => { console.log((ok ? "PASS " : "FAIL ") + name + (ok ? "" : " " + extra)); if (!ok) process.exitCode = 1; };
const shown = (sel) => js(`!document.querySelector('${sel}').classList.contains('hidden')`);

try {
  await connect();
  await send("Runtime.enable"); await send("Log.enable"); await send("Page.enable");
  await send("Page.navigate", { url: BASE + "/" });
  await sleep(800);
  check("login card visible", await shown("#auth"));
  const providers = await (await fetch(BASE + "/api/auth/providers")).json();
  if (!providers.password) {
    check("no email button when the platform has password sign-in off", !(await shown("#btn-email")));
    check("no script errors", errors.length === 0, errors.join(" | "));
    throw Object.assign(new Error("done"), { done: true });
  }
  const email = `ui${Date.now()}@example.com`;
  await js(`document.getElementById('btn-email').click()`);
  check("email view opens", await shown("#view-email"));
  await js(`document.getElementById('tab-register').click(); document.getElementById('name').value='界面测试'; document.getElementById('email').value='${email}'; document.getElementById('password').value='correct horse'; document.getElementById('form').requestSubmit();`);
  await sleep(1500);
  check("register signs in", await shown("#app"));
  check("header shows the name", (await js(`document.getElementById('who').textContent`)) === "界面测试");
  const rows = await js(`document.querySelectorAll('.dev').length`);
  check("this browser is listed as one device", rows === 1, String(rows));
  check("device tagged current and web", await js(`(() => { const n = document.querySelector('.dev .name').textContent; return n.includes('当前') && n.includes('网页'); })()`));
  // the page keeps a connection to the platform: it is online, and the list says so
  await sleep(1000);
  check("this page shows as online", await js(`document.querySelector('.dev .sub').textContent.includes('在线') && !document.querySelector('.dev .sub').textContent.includes('离线')`));
  check("security settings are there", await js(`document.querySelector('#security h2').textContent === '安全设置' && document.querySelector('#methods .method .name').textContent === '手机号'`));
  await js(`[...document.querySelectorAll('#methods button')].find(b => b.textContent === '绑定').click()`);
  check("the phone form takes 11 digits and a 6 digit code", await js(`(() => { const i = document.querySelectorAll('.bindform input'); return i.length === 2 && i[0].maxLength === 11 && i[1].maxLength === 6; })()`));
  await js(`(() => { const i = document.querySelectorAll('.bindform input')[0]; i.value = '1a3b8c0d0e1f3g8h0i0j0k9'; i.dispatchEvent(new Event('input')); })()`);
  const kept = await js(`document.querySelectorAll('.bindform input')[0].value`);
  check("only digits are kept, at most 11", kept === '13800138000', JSON.stringify(kept));
  check("the brand marks are served", await js(`Promise.all(['github','google'].map(n => fetch('/brand/'+n+'.svg').then(r => r.headers.get('content-type')))).then(t => t.every(x => x === 'image/svg+xml'))`));

  await js(`localStorage.removeItem('v9p_token')`);
  await send("Page.navigate", { url: BASE + "/" }); await sleep(800);
  await js(`document.getElementById('btn-email').click()`);
  await js(`document.getElementById('email').value='${email}'; document.getElementById('password').value='wrong password'; document.getElementById('form').requestSubmit();`);
  await sleep(800);
  check("wrong password shows an error", (await js(`document.getElementById('msg').textContent`)).includes("邮箱或密码错误"));
  await js(`document.getElementById('password').value='correct horse'; document.getElementById('form').requestSubmit();`);
  await sleep(1200);
  check("login works", await shown("#app"));
  check("same browser stays the same device", (await js(`document.querySelectorAll('.dev').length`)) === 1);
  await send("Page.reload"); await sleep(1000);
  check("session survives reload", await shown("#app"));
  await js(`document.getElementById('logout').click()`); await sleep(1200);
  check("logout shows the sign-in page", (await shown("#auth")) && (await shown("#view-login")) && (await js(`!localStorage.getItem('v9p_token')`)));
  if (providers.phone && process.env.SMOKE_PHONE && process.env.SMOKE_CODE) {
    const phone = process.env.SMOKE_PHONE;
    await send("Page.navigate", { url: BASE + "/" }); await sleep(800);
    check("the first step offers the phone number box and 'continue'", (await shown("#phone-form")) && (await js(`document.getElementById('phone-continue').textContent`)) === "继续");
    // too short: nothing is sent
    await js(`(() => { const i = document.getElementById('phone'); i.value = '138'; i.dispatchEvent(new Event('input')); document.getElementById('phone-form').requestSubmit(); })()`);
    await sleep(300);
    check("a short number is refused here", (await js(`document.getElementById('msg').textContent`)).includes("11 位") && (await shown("#view-login")));
    await js(`(() => { const i = document.getElementById('phone'); i.value = '${phone}'; i.dispatchEvent(new Event('input')); document.getElementById('phone-form').requestSubmit(); })()`);
    await sleep(900);
    check("the second step: 'look at your phone'", (await shown("#view-code")) && (await js(`document.querySelector('#view-code h1').textContent`)) === "查看你的手机");
    const lead = await js(`document.getElementById('code-lead').textContent`);
    check("the number is shown masked", lead.includes(phone.slice(0, 3) + "****" + phone.slice(7)) && !lead.includes(phone), lead);
    check("resend waits out the minute", await js(`(() => { const r = document.getElementById('resend'); return r.disabled && /\\(\\d+\\)/.test(r.textContent); })()`));
    await js(`document.getElementById('change-phone').click()`);
    check("another number can be chosen", await shown("#view-login"));
    // too soon after the first: still goes on to the code that was sent
    await js(`(() => { const i = document.getElementById('phone'); i.value = '${phone}'; i.dispatchEvent(new Event('input')); document.getElementById('phone-form').requestSubmit(); })()`);
    await sleep(900);
    check("asking again within the minute still reaches the code step", await shown("#view-code"));
    await js(`(() => { const i = document.getElementById('code'); i.value = '000000'; document.getElementById('code-form').requestSubmit(); })()`);
    await sleep(700);
    check("a wrong code is said so and stays on the step", (await js(`document.getElementById('msg').textContent`)).includes("验证码") && (await shown("#view-code")));
    await js(`(() => { const i = document.getElementById('code'); i.value = '${process.env.SMOKE_CODE}'; document.getElementById('code-form').requestSubmit(); })()`);
    await sleep(1500);
    check("the right code signs in", await shown("#app"));
    check("the account shows the masked number", (await js(`document.getElementById('user').textContent`)).includes(phone.slice(0, 3) + "****" + phone.slice(7)));
  }
  check("no script errors", errors.length === 0, errors.join(" | "));
} catch (e) {
  if (!e.done) {
    console.log("FAIL exception", e.message);
    process.exitCode = 1;
  }
} finally {
  chrome.kill();
  process.exit(process.exitCode || 0);
}
