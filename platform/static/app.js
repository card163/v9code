"use strict";
const $ = (id) => document.getElementById(id);
const KEY = "v9p_token";

// This browser is a "web" device: it shows up in the list but cannot be controlled.
function clientKey() {
  let k = localStorage.getItem("v9p_client_key");
  if (!k) {
    k = "web-" + crypto.randomUUID();
    localStorage.setItem("v9p_client_key", k);
  }
  return k;
}
const deviceInfo = () => ({
  client_key: clientKey(),
  name: "网页 · " + (navigator.userAgentData?.platform || navigator.platform || "browser"),
  platform: "web",
  app_version: "",
  kind: "web",
});

// What the platform's error codes say to a person here.
const MESSAGES = {
  code_invalid: "验证码错误或已过期",
  too_soon: "验证码刚刚已发送,请稍后再重新发送",
  rate_limited: "操作太频繁,请稍后再试",
  sms_failed: "验证码发送失败,请稍后再试",
  phone_disabled: "平台尚未开通手机号登录",
  phone_taken: "这个手机号已经属于另一个账号",
  last_login_method: "这是你唯一的登录方式,不能移除",
  invalid_credentials: "邮箱或密码错误",
  email_taken: "这个邮箱已经注册过了",
  password_disabled: "平台没有开通邮箱登录",
  provider_disabled: "平台尚未开通这种登录方式",
};

async function api(path, opts = {}) {
  const headers = { "Content-Type": "application/json" };
  const token = localStorage.getItem(KEY);
  if (token) headers.Authorization = "Bearer " + token;
  const res = await fetch(path, { ...opts, headers, body: opts.body ? JSON.stringify(opts.body) : undefined });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw Object.assign(new Error(MESSAGES[data.error] || data.message || res.statusText), { status: res.status, code: data.error });
  return data;
}

function text(tag, cls, str) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  e.textContent = str;
  return e;
}

let mode = "login";
function setMode(m) {
  mode = m;
  $("tab-login").classList.toggle("on", m === "login");
  $("tab-register").classList.toggle("on", m === "register");
  $("name-row").classList.toggle("hidden", m !== "register");
  $("submit").textContent = m === "login" ? "登录" : "注册";
  $("password").autocomplete = m === "login" ? "current-password" : "new-password";
}

// ---------------------------------------------------------------- sign-in steps

let pendingPhone = "";
let countdown = null;

function view(name) {
  for (const id of ["login", "code", "email"]) $("view-" + id).classList.toggle("hidden", id !== name);
  $("msg").textContent = "";
}

function stopCountdown() {
  if (countdown) clearInterval(countdown);
  countdown = null;
}

// "Resend" is a link that waits out the minute the platform makes people wait.
function startCountdown(seconds) {
  stopCountdown();
  const resend = $("resend");
  let left = seconds;
  const show = () => {
    resend.disabled = left > 0;
    resend.textContent = left > 0 ? "重新发送验证码 (" + left + ")" : "重新发送验证码";
  };
  show();
  countdown = setInterval(() => { left -= 1; show(); if (left <= 0) stopCountdown(); }, 1000);
}

async function askCode(phone) {
  let cooldown = 60;
  try {
    cooldown = (await api("/api/auth/phone/send", { method: "POST", body: { phone } })).cooldown;
  } catch (e) {
    // a code was sent a moment ago and is still good: go on to enter it
    if (e.code !== "too_soon") throw e;
    if (phone !== pendingPhone) $("msg").textContent = "刚刚已发送过验证码,请稍后再重新发送。";
  }
  pendingPhone = phone;
  $("code-lead").textContent = "输入我们刚刚向 " + phone.slice(0, 3) + "****" + phone.slice(7) + " 发送的验证码";
  $("code").value = "";
  view("code");
  startCountdown(cooldown);
  $("code").focus();
}

function showAuth() {
  document.body.classList.add("guest");
  $("auth").classList.remove("hidden");
  $("app").classList.add("hidden");
  $("logout").classList.add("hidden");
  $("who").textContent = "";
}

let polling = false;
let me = null;
let providers = {};
let sock = null;

// The page keeps a connection to the platform: that is what shows it as online, and it hears at once when a
// device comes, goes or changes.
function connectSocket() {
  const token = localStorage.getItem(KEY);
  if (!token || sock) return;
  const scheme = location.protocol === "https:" ? "wss:" : "ws:";
  sock = new WebSocket(scheme + "//" + location.host + "/ws/device?token=" + encodeURIComponent(token));
  sock.onmessage = (m) => {
    let kind = "";
    try { kind = JSON.parse(m.data).type; } catch (_) {}
    // an administrator changed this account (the role, say): read it again
    if (kind === "me.changed") showApp().catch(() => {});
    else loadDevices().catch(() => {});
  };
  sock.onclose = () => {
    sock = null;
    if (localStorage.getItem(KEY)) setTimeout(connectSocket, 3000);
  };
}

async function showApp() {
  document.body.classList.remove("guest");
  me = await api("/api/me");
  if (!polling) {
    polling = true;
    setInterval(() => loadDevices().catch(() => {}), 30000);
  }
  connectSocket();
  $("auth").classList.add("hidden");
  $("app").classList.remove("hidden");
  $("logout").classList.remove("hidden");
  $("who").textContent = me.user.display_name;

  const u = $("user");
  u.replaceChildren();
  if (me.user.avatar_url) {
    const img = document.createElement("img");
    img.src = me.user.avatar_url;
    img.referrerPolicy = "no-referrer";
    u.append(img);
  }
  const box = document.createElement("div");
  box.append(text("div", "name", me.user.display_name));
  box.append(text("div", "sub", [me.user.email, me.user.phone].filter(Boolean).join(" · ") || "(未绑定邮箱或手机)"));
  u.append(box);
  renderSecurity();
  await loadDevices();
  $("admin-link").classList.toggle("hidden", me.user.role !== "admin");
}

// ------------------------------------------------------------ security settings

const LABEL = { github: "GitHub", google: "Google" };
let phoneOpen = false;

function smsg(message, ok) {
  const e = $("smsg");
  e.textContent = message || "";
  e.className = "msg" + (ok ? " ok" : "");
}

async function refreshMe() {
  me = await api("/api/me");
  $("who").textContent = me.user.display_name;
  renderSecurity();
}

function method(icon, title, status, buttons) {
  const row = document.createElement("div");
  row.className = "method";
  const ico = document.createElement("span");
  ico.className = "ico";
  ico.append(icon);
  const info = document.createElement("div");
  info.className = "info";
  info.append(text("div", "name", title), text("div", "sub", status));
  row.append(ico, info, ...buttons);
  return row;
}

function button(label, onclick, danger) {
  const b = text("button", "small" + (danger ? " danger" : ""), label);
  b.type = "button";
  b.onclick = onclick;
  return b;
}

function brand(name) {
  const i = document.createElement("img");
  i.src = "/brand/" + name + ".svg";
  i.alt = "";
  return i;
}

function renderSecurity() {
  const box = $("methods");
  box.replaceChildren();
  const user = me.user;
  const phoneIcon = text("span", "", "📱");

  box.append(method(phoneIcon, "手机号", user.phone || "未绑定", [
    ...(user.phone ? [button("移除", removePhone, true)] : []),
    button(user.phone ? "更换" : "绑定", () => { phoneOpen = !phoneOpen; smsg(""); renderSecurity(); }),
  ]));
  if (phoneOpen) box.append(phoneForm());

  for (const p of ["github", "google"]) {
    const bound = user.providers.includes(p);
    if (!bound && !providers[p]) continue; // not set up on this platform
    box.append(method(brand(p), LABEL[p], bound ? "已绑定" : "未绑定", [
      bound ? button("解绑", () => unbind(p), true) : button("绑定", () => bind(p)),
    ]));
  }
}

function phoneForm() {
  const form = document.createElement("div");
  form.className = "bindform";
  const phone = document.createElement("input");
  phone.type = "tel";
  phone.maxLength = 11;
  phone.placeholder = "11 位手机号";
  phone.oninput = () => { phone.value = phone.value.replace(/\D/g, "").slice(0, 11); };
  const send = button("获取验证码", async () => {
    smsg("");
    try {
      const r = await api("/api/me/phone/send", { method: "POST", body: { phone: phone.value } });
      let left = r.cooldown;
      send.disabled = true;
      const tick = setInterval(() => { send.textContent = left > 0 ? left-- + " 秒后重发" : "获取验证码"; if (left < 0) { send.disabled = false; clearInterval(tick); } }, 1000);
    } catch (e) { smsg(e.message); }
  });
  const code = document.createElement("input");
  code.type = "text";
  code.inputMode = "numeric";
  code.maxLength = 6;
  code.placeholder = "6 位验证码";
  code.oninput = () => { code.value = code.value.replace(/\D/g, "").slice(0, 6); };
  const ok = button("确定绑定", async () => {
    smsg("");
    try {
      await api("/api/me/phone/verify", { method: "POST", body: { phone: phone.value, code: code.value } });
      phoneOpen = false;
      await refreshMe();
      smsg("手机号已绑定", true);
    } catch (e) { smsg(e.message); }
  });
  form.append(phone, send, code, ok);
  return form;
}

async function removePhone() {
  if (!confirm("确定移除手机号?")) return;
  smsg("");
  try { await api("/api/me/phone", { method: "DELETE" }); await refreshMe(); } catch (e) { smsg(e.message); }
}

async function bind(provider) {
  smsg("");
  try {
    const r = await api("/api/me/identities/" + provider + "/start", { method: "POST", body: { web: true } });
    sessionStorage.setItem("v9p_bind_id", r.login_id);
    location.href = r.url;
  } catch (e) { smsg(e.message); }
}

async function unbind(provider) {
  if (!confirm("确定解绑 " + LABEL[provider] + "?")) return;
  smsg("");
  try { await api("/api/me/identities/" + provider, { method: "DELETE" }); await refreshMe(); } catch (e) { smsg(e.message); }
}

// back from the provider's page
async function finishBind(result) {
  history.replaceState(null, "", "/");
  const id = sessionStorage.getItem("v9p_bind_id");
  sessionStorage.removeItem("v9p_bind_id");
  await showApp();
  if (result !== "done" || !id) return smsg("绑定失败,请重试");
  try {
    const r = await api("/api/me/identities/poll", { method: "POST", body: { login_id: id } });
    if (r.status === "ok") { await refreshMe(); smsg("已绑定", true); } else smsg(r.message || "绑定失败");
  } catch (e) { smsg(e.message); }
}

async function loadDevices() {
  const { devices, current } = await api("/api/devices");
  const list = $("devices");
  list.replaceChildren();
  if (!devices.length) list.append(text("div", "sub", "还没有设备。在 V9 Code 客户端登录后会自动出现在这里。"));
  for (const d of devices) {
    const row = document.createElement("div");
    row.className = "dev";
    const dot = document.createElement("span");
    dot.className = "dot" + (d.online ? " on" : "");
    const info = document.createElement("div");
    info.className = "info";
    const name = text("div", "name", d.name);
    if (d.id === current) name.append(text("span", "tag", "当前"));
    if (d.kind === "web") name.append(text("span", "tag", "网页"));
    info.append(name);
    info.append(text("div", "sub", [d.platform, d.app_version, d.online ? "在线" : "离线 · 最后在线 " + new Date(d.last_seen_at).toLocaleString()].filter(Boolean).join(" · ")));
    row.append(dot, info);

    if (d.kind === "client") {
      const toggle = text("button", "small", d.allow_remote ? "允许被远程控制" : "已禁止被远程控制");
      toggle.onclick = () => act(() => api("/api/devices/" + d.id, { method: "PATCH", body: { allow_remote: !d.allow_remote } }));
      row.append(toggle);
    }
    const del = text("button", "small danger", "解绑");
    del.onclick = () => {
      if (confirm("解绑「" + d.name + "」?该设备会立即退出登录。")) act(async () => {
        await api("/api/devices/" + d.id, { method: "DELETE" });
        if (d.id === current) { localStorage.removeItem(KEY); location.reload(); }
      });
    };
    row.append(del);
    list.append(row);
  }
}

async function act(fn) {
  $("dmsg").textContent = "";
  try { await fn(); await loadDevices(); } catch (e) { $("dmsg").textContent = e.message; }
}

function saveAndEnter(r) {
  localStorage.setItem(KEY, r.token);
  return showApp();
}

async function oauth(provider) {
  $("msg").textContent = "";
  try {
    const r = await api("/api/auth/oauth/start", { method: "POST", body: { provider, web: true } });
    sessionStorage.setItem("v9p_login_id", r.login_id);
    location.href = r.url;
  } catch (e) { $("msg").textContent = e.message; }
}

async function finishOauth() {
  const id = sessionStorage.getItem("v9p_login_id");
  history.replaceState(null, "", "/");
  if (!id) throw new Error("登录已过期,请重试");
  sessionStorage.removeItem("v9p_login_id");
  const r = await api("/api/auth/oauth/poll", { method: "POST", body: { login_id: id, device: deviceInfo() } });
  if (r.status !== "ok") throw new Error(r.message || "登录失败");
  await saveAndEnter(r);
}

async function main() {
  $("tab-login").onclick = () => setMode("login");
  $("tab-register").onclick = () => setMode("register");
  $("form").onsubmit = async (ev) => {
    ev.preventDefault();
    $("msg").textContent = "";
    try {
      const body = { email: $("email").value, password: $("password").value, device: deviceInfo() };
      if (mode === "register") body.display_name = $("name").value;
      await saveAndEnter(await api("/api/auth/" + mode, { method: "POST", body }));
    } catch (e) { $("msg").textContent = e.message; }
  };
  $("btn-email").onclick = () => view("email");
  $("email-back").onclick = () => view("login");
  $("phone").oninput = () => { $("phone").value = $("phone").value.replace(/\D/g, "").slice(0, 11); };
  $("code").oninput = () => { $("code").value = $("code").value.replace(/\D/g, "").slice(0, 6); };
  $("phone-form").onsubmit = async (ev) => {
    ev.preventDefault();
    $("msg").textContent = "";
    const phone = $("phone").value;
    if (phone.length !== 11) { $("msg").textContent = "请输入 11 位手机号"; return; }
    try { await askCode(phone); } catch (e) { $("msg").textContent = e.message; }
  };
  $("code-form").onsubmit = async (ev) => {
    ev.preventDefault();
    $("msg").textContent = "";
    if ($("code").value.length !== 6) { $("msg").textContent = "请输入 6 位验证码"; return; }
    try { await saveAndEnter(await api("/api/auth/phone/verify", { method: "POST", body: { phone: pendingPhone, code: $("code").value, device: deviceInfo() } })); }
    catch (e) { $("msg").textContent = e.message; }
  };
  $("resend").onclick = async () => {
    $("msg").textContent = "";
    try { await askCode(pendingPhone); } catch (e) { $("msg").textContent = e.message; }
  };
  $("change-phone").onclick = () => { stopCountdown(); $("msg").textContent = ""; view("login"); $("phone").focus(); };
  $("btn-github").onclick = () => oauth("github");
  $("btn-google").onclick = () => oauth("google");
  $("logout").onclick = async () => {
    const token = localStorage.getItem(KEY);
    localStorage.removeItem(KEY);
    if (sock) sock.close();
    try { await fetch("/api/auth/logout", { method: "POST", headers: { Authorization: "Bearer " + token } }); } catch (_) {}
    location.reload();
  };

  const p = await api("/api/auth/providers").catch(() => ({}));
  providers = p;
  $("btn-github").classList.toggle("hidden", !p.github);
  $("btn-google").classList.toggle("hidden", !p.google);
  // email and password is only there when the platform has it on; the default is GitHub and Google
  $("phone-form").classList.toggle("hidden", p.phone !== true);
  const password = p.password === true;
  $("btn-email").classList.toggle("hidden", !password);
  // the line between the buttons and the phone box, when there are both
  $("or").classList.toggle("hidden", !(p.phone === true && (p.github || p.google || password)));
  if (p.registration === false) $("tab-register").classList.add("hidden");
  if (!password && !p.github && !p.google && !p.phone) $("msg").textContent = "平台还没有开通任何登录方式";

  const bound = new URLSearchParams(location.search).get("bind");
  if (bound && localStorage.getItem(KEY)) {
    try { await finishBind(bound); return; } catch (e) { if (e.status === 401) localStorage.removeItem(KEY); }
  }
  const q = new URLSearchParams(location.search).get("oauth");
  if (q === "done") {
    try { await finishOauth(); return; } catch (e) { showAuth(); $("msg").textContent = e.message; return; }
  }
  if (q === "error") {
    history.replaceState(null, "", "/");
    sessionStorage.removeItem("v9p_login_id");
    showAuth();
    $("msg").textContent = "第三方登录失败,请重试";
    return;
  }
  if (localStorage.getItem(KEY)) {
    try { await showApp(); return; }
    catch (e) { if (e.status === 401) localStorage.removeItem(KEY); }
  }
  showAuth();
}
main();
