"use strict";
const $ = (id) => document.getElementById(id);
const KEY = "v9p_token";

async function api(path, opts = {}) {
  const headers = { "Content-Type": "application/json" };
  const token = localStorage.getItem(KEY);
  if (token) headers.Authorization = "Bearer " + token;
  const res = await fetch(path, { ...opts, headers, body: opts.body ? JSON.stringify(opts.body) : undefined });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw Object.assign(new Error(data.message || res.statusText), { status: res.status, code: data.error });
  return data;
}

function text(tag, cls, str) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  e.textContent = str;
  return e;
}

const NOTES = {
  self_lockout: "不能降级或停用自己",
  last_admin: "平台至少需要一位管理员",
};

let me = null;
const state = { page: 1, size: 20, q: "", total: 0 };
let editLimits = null; // the user whose connections and efforts are being edited
let allPresets = []; // every platform connection, for choosing among
const EFFORTS = ["low", "medium", "high", "xhigh", "max"];
let editPreset = null; // a preset being edited, {} for a new one, null for none

async function main() {
  if (!localStorage.getItem(KEY)) { location.replace("/"); return; }
  try {
    me = await api("/api/me");
  } catch (e) {
    if (e.status === 401) { localStorage.removeItem(KEY); location.replace("/"); return; }
    $("denied").classList.remove("hidden");
    return;
  }
  $("who").textContent = me.user.display_name;
  if (me.user.role !== "admin") { $("denied").classList.remove("hidden"); return; }
  $("admin").classList.remove("hidden");
  bindControls();
  await reload();
}

function bindControls() {
  $("search-form").onsubmit = (e) => { e.preventDefault(); state.q = $("search").value.trim(); state.page = 1; $("clear").classList.toggle("hidden", !state.q); reload(); };
  $("clear").onclick = () => { $("search").value = ""; state.q = ""; state.page = 1; $("clear").classList.add("hidden"); reload(); };
  $("size").onchange = () => { state.size = Number($("size").value); state.page = 1; reload(); };
  $("prev").onclick = () => { state.page -= 1; reload(); };
  $("next").onclick = () => { state.page += 1; reload(); };
}

async function reload() {
  $("amsg").textContent = "";
  try {
    const qs = new URLSearchParams({ page: state.page, page_size: state.size });
    if (state.q) qs.set("q", state.q);
    const [u, p] = await Promise.all([api("/api/admin/users?" + qs), api("/api/admin/presets")]);
    const pages = Math.max(1, Math.ceil(u.total / state.size));
    if (state.page > pages) { state.page = pages; return reload(); } // the last page emptied
    state.total = u.total;
    allPresets = p.presets;
    renderUsers(u.users);
    renderPager(pages);
    renderPresets(p.presets);
    renderPresetForm();
  } catch (e) {
    $("amsg").textContent = NOTES[e.code] || e.message;
  }
}

async function act(fn) {
  $("amsg").textContent = "";
  try { await fn(); await reload(); } catch (e) { $("amsg").textContent = NOTES[e.code] || e.message; }
}

function renderPager(pages) {
  const first = state.total ? (state.page - 1) * state.size + 1 : 0;
  const last = Math.min(state.total, state.page * state.size);
  $("count").textContent = state.total ? "第 " + first + "–" + last + " 位,共 " + state.total + " 位用户" + (state.q ? "(已筛选)" : "") : state.q ? "没有符合条件的用户" : "还没有用户";
  $("pageno").textContent = state.page + " / " + pages;
  $("prev").disabled = state.page <= 1;
  $("next").disabled = state.page >= pages;
}

function field(form, placeholder, value, type) {
  const i = document.createElement("input");
  i.type = type || "text";
  i.placeholder = placeholder;
  i.value = value || "";
  form.append(i);
  return i;
}

function renderUsers(users) {
  const box = $("admin-users");
  box.replaceChildren();
  if (!users.length) box.append(text("div", "sub", state.q ? "没有符合条件的用户。" : "还没有用户。"));
  for (const u of users) {
    const mine = u.id === me.user.id;
    const row = document.createElement("div");
    row.className = "dev";
    const info = document.createElement("div");
    info.className = "info";
    const name = text("div", "name", u.display_name || "#" + u.id);
    if (u.role === "admin") name.append(text("span", "tag admin", "管理员"));
    if (mine) name.append(text("span", "tag", "我"));
    if (u.disabled) name.append(text("span", "tag", "已停用"));
    info.append(name);
    const given = allPresets.filter((p) => u.presets.includes(p.id)).map((p) => p.name);
    const summary = [given.length ? "连接:" + given.join("、") : "没有可用连接", u.allowed_efforts.length ? "强度:" + u.allowed_efforts.join("/") : ""].filter(Boolean).join(" · ");
    info.append(text("div", "sub", ["#" + u.id, u.email, u.phone, u.devices + " 台设备"].filter(Boolean).join(" · ")));
    info.append(text("div", "sub", summary));
    const btns = document.createElement("div");
    btns.className = "btns";
    const lim = text("button", "small", "权限设置");
    lim.onclick = () => { editLimits = editLimits === u.id ? null : u.id; renderUsers(users); };
    btns.append(lim);
    if (!mine) {
      const role = text("button", "small", u.role === "admin" ? "设为普通用户" : "设为管理员");
      role.onclick = () => act(() => api("/api/admin/users/" + u.id, { method: "PATCH", body: { role: u.role === "admin" ? "user" : "admin" } }));
      const off = text("button", "small" + (u.disabled ? "" : " danger"), u.disabled ? "启用" : "停用");
      off.onclick = () => {
        if (u.disabled || confirm("停用「" + (u.display_name || u.id) + "」?该用户会立即退出登录,打开的连接也会断开。")) {
          act(() => api("/api/admin/users/" + u.id, { method: "PATCH", body: { disabled: !u.disabled } }));
        }
      };
      btns.append(role, off);
    }
    row.append(info, btns);
    box.append(row);
    if (editLimits === u.id) box.append(limitsForm(u, users));
  }
}

// A row of buttons that switch on and off; `on` is the set of values that are on.
function chips(values, on, label) {
  const row = document.createElement("div");
  row.className = "chips";
  for (const v of values) {
    const b = text("button", "chip" + (on.has(v.value) ? " on" : ""), label(v));
    b.type = "button";
    b.onclick = () => { if (on.has(v.value)) on.delete(v.value); else on.add(v.value); b.classList.toggle("on", on.has(v.value)); };
    row.append(b);
  }
  return row;
}

function limitsForm(u, users) {
  const f = document.createElement("div");
  f.className = "aform";
  const conns = new Set(u.presets);
  f.append(text("div", "name", "可用的平台连接"));
  f.append(text("div", "hint", "点选即可;没选的连接这个用户看不到,也连不上。"));
  if (allPresets.length) f.append(chips(allPresets.map((p) => ({ value: p.id, name: p.name + (p.enabled ? "" : "(已停用)") })), conns, (v) => v.name));
  else f.append(text("div", "sub", "还没有平台连接,请先在下方添加。"));
  const efforts = new Set(u.allowed_efforts);
  f.append(text("div", "name", "可选的推理强度"));
  f.append(text("div", "hint", "点选允许使用的强度;一个都不选表示不限制。只限制应用里的选择器,不限制智能体本身。"));
  const known = [...EFFORTS, ...u.allowed_efforts.filter((e) => !EFFORTS.includes(e))];
  f.append(chips(known.map((e) => ({ value: e })), efforts, (v) => v.value));
  const r = document.createElement("div");
  r.className = "row";
  const save = text("button", "small", "保存");
  save.onclick = () => {
    editLimits = null;
    act(() => api("/api/admin/users/" + u.id, { method: "PATCH", body: { presets: [...conns], allowed_efforts: known.filter((e) => efforts.has(e)) } }));
  };
  const cancel = text("button", "small", "取消");
  cancel.onclick = () => { editLimits = null; renderUsers(users); };
  r.append(save, cancel);
  f.append(r);
  return f;
}

function renderPresets(presets) {
  const box = $("admin-presets");
  box.replaceChildren();
  if (!presets.length) box.append(text("div", "sub", "还没有平台连接。"));
  for (const p of presets) {
    const row = document.createElement("div");
    row.className = "dev";
    const info = document.createElement("div");
    info.className = "info";
    const name = text("div", "name", p.name);
    if (!p.enabled) name.append(text("span", "tag", "已停用"));
    info.append(name);
    info.append(text("div", "sub", [p.address, p.agent && "智能体 " + p.agent].filter(Boolean).join(" · ")));
    const btns = document.createElement("div");
    btns.className = "btns";
    const edit = text("button", "small", "编辑");
    edit.onclick = () => { editPreset = p; renderPresetForm(); };
    const toggle = text("button", "small", p.enabled ? "停用" : "启用");
    toggle.onclick = () => act(() => api("/api/admin/presets/" + p.id, { method: "PATCH", body: { enabled: !p.enabled } }));
    const del = text("button", "small danger", "删除");
    del.onclick = () => { if (confirm("删除「" + p.name + "」?用户的这条连接会被移除。")) act(() => api("/api/admin/presets/" + p.id, { method: "DELETE" })); };
    btns.append(edit, toggle, del);
    row.append(info, btns);
    box.append(row);
  }
}

function renderPresetForm() {
  const box = $("admin-form");
  box.replaceChildren();
  const p = editPreset;
  if (p === null) {
    const add = text("button", "small", "添加平台连接");
    add.onclick = () => { editPreset = {}; renderPresetForm(); };
    box.append(add);
    return;
  }
  const f = document.createElement("div");
  f.className = "aform";
  f.append(text("div", "name", p.id ? "编辑平台连接" : "添加平台连接"));
  const name = field(f, "名称", p.name);
  const address = field(f, "地址,例如 192.168.1.8:8765 或 wss://host/", p.address);
  const token = field(f, p.id ? "访问令牌(留空保持不变)" : "访问令牌", "", "password");
  const agent = field(f, "智能体名称(可选)", p.agent);
  const r = document.createElement("div");
  r.className = "row";
  const save = text("button", "small", p.id ? "保存" : "添加");
  save.onclick = () => {
    const body = { name: name.value.trim(), address: address.value.trim(), token: token.value, agent: agent.value.trim() };
    editPreset = null;
    act(() => api(p.id ? "/api/admin/presets/" + p.id : "/api/admin/presets", { method: p.id ? "PATCH" : "POST", body }));
  };
  const cancel = text("button", "small", "取消");
  cancel.onclick = () => { editPreset = null; renderPresetForm(); };
  r.append(save, cancel);
  f.append(r);
  box.append(f);
}

main();
