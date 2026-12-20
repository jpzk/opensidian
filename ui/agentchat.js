// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* agent-core: the Agent core plugin's LEFT SIDEBAR view (design/agent-design.md §6).
   The page holds NO agent state that matters for security: the run, the history, the pending
   permission requests (nonce, TTL, args hash), the grants and the API keys all live in Rust
   (src-tauri/src/agentchat). This file only draws what Rust says and sends what the user typed:
     agentchat_cfg_get        the model whitelist + default, and whether the core plugin is on
     agentchat_sessions       the session list (newest first) + running / waiting
     agentchat_session_new    a free session path (the file is written with the first message)
     agentchat_session_open   a session file parsed back into the chat log
     agentchat_send / _stop   start / cancel a run (the run streams "agentchat:ev" to THIS window)
     agentchat_session_model  the session's model (whitelist only; stored in the frontmatter)
     agentchat_session_delete into the vault trash, after the inline confirm
     agentchat_perm_answer    the inline card's answer: nonce + session + args hash, checked in Rust
   Rendering: assistant text goes through the app's markdown renderer (the Rust `render` command,
   which demotes raw HTML to text); everything else is textContent. A link in the chat log never
   navigates the webview: a wiki link opens its note, nothing else follows.
   Leaving a session never stops it: events for every session of this window are kept in memory
   (S below), the list shows a spinner, an unread badge and a "needs permission" badge.
   Strings: Fluent ids agc-* (locales/<lang>/main.ftl). Census: [agc:...] (census.js). */
(() => {
  "use strict";
  const T = window.__TAURI__;   // captured at load: plugins/loader.js deletes window.__TAURI__ before any plugin runs
  const I18 = window.I18N;
  if (!T || !T.core) return;
  const inv = (c, a) => T.core.invoke(c, a);
  const tr = (id, en, args) => { try { if (I18 && typeof I18.tk === "function") return I18.tk(id, en, args); } catch (_) {} return en; };
  const el = (tag, cls, txt) => { const d = document.createElement(tag); if (cls) d.className = cls; if (txt != null) d.textContent = txt; return d; };
  const byId = id => document.getElementById(id);
  const icon = n => (typeof lucideSvg === "function" ? lucideSvg(n) : "");
  const errStr = e => String(e && e.message || e || "");
  const notice = m => { try { if (typeof say === "function") say(m, "agent"); } catch (_) {} };
  const census = () => { try { if (typeof updateTitle === "function") updateTitle(); } catch (_) {} };

  let enabled = false, cfg = null;     // agentchat_cfg_get (models, defaultModel, enabled)
  let list = [];                       // agentchat_sessions rows
  let view = "list";                   // "list" | "chat"
  let cur = null;                      // the open session's path
  let confirmDel = "";                 // the row whose inline delete confirm is showing
  let lastErr = "";
  let firstShow = true;
  const S = new Map();                 // path -> { items, live, running, waiting, unread, model, title, loaded, retry }

  function st(path) {
    let s = S.get(path);
    if (!s) { s = { items: [], live: null, running: false, waiting: false, unread: false, model: "", title: "", loaded: false, retry: "" }; S.set(path, s); }
    return s;
  }
  const visible = () => typeof sidePane !== "undefined" && sidePane === "agent";
  const models = () => (cfg && Array.isArray(cfg.models) ? cfg.models : []);
  const modelByName = n => models().find(m => m.name === n) || null;
  const defModel = () => models().find(m => m.id === (cfg && cfg.defaultModel)) || models()[0] || null;

  /* ---------- relative time ---------- */
  function rel(secs) {
    if (!secs) return "";
    const d = Math.round(secs - Date.now() / 1000);
    const a = Math.abs(d);
    let rtf = null;
    try { rtf = new Intl.RelativeTimeFormat(I18 && I18.lang ? I18.lang() : undefined, { numeric: "auto" }); } catch (_) {}
    if (a < 45) return tr("agc-just-now", "just now");
    const [v, u] = a < 3600 ? [Math.round(d / 60), "minute"] : a < 86400 ? [Math.round(d / 3600), "hour"] : a < 86400 * 30 ? [Math.round(d / 86400), "day"] : a < 86400 * 365 ? [Math.round(d / (86400 * 30)), "month"] : [Math.round(d / (86400 * 365)), "year"];
    return rtf ? rtf.format(v, u) : v + " " + u;
  }

  /* ---------- the core plugin switch + config ---------- */
  async function refresh() {
    try { cfg = await inv("agentchat_cfg_get"); enabled = !!(cfg && cfg.enabled); }
    catch (e) { cfg = null; enabled = false; }
    const b = byId("stab-agent");
    if (b) b.hidden = !enabled;
    if (!enabled && visible() && typeof setPane === "function") setPane("files");
    if (enabled && visible()) paint();
    try { if (window.__osPluginSettings) window.__osPluginSettings.tabsChanged(); } catch (_) {}   // the Core plugins nav group lists Settings › Agent while on
    census();
    return cfg;
  }

  async function loadList() {
    try {
      const r = await inv("agentchat_sessions");
      list = r && Array.isArray(r.sessions) ? r.sessions : [];
      for (const row of list) {
        const s = st(row.path);
        s.running = !!row.running;
        s.waiting = !!row.waiting;
        if (!s.title) s.title = row.title || "";
      }
      lastErr = "";
    } catch (e) { list = []; lastErr = errStr(e); }
  }

  /* ---------- entry: the sidebar tab was clicked (main.js setPane("agent")) ---------- */
  async function show() {
    if (!enabled) { await refresh(); if (!enabled) return; }
    if (view === "chat" && cur) { paint(); return; }
    await loadList();
    // empty -> the first click opens a NEW session directly
    if (!list.length && !lastErr && (firstShow || view === "list")) { firstShow = false; await newSession(); return; }
    firstShow = false;
    view = "list"; paint();
  }

  async function newSession() {
    const d = new Date();
    const tm = { y: d.getFullYear(), mo: d.getMonth() + 1, d: d.getDate(), h: d.getHours(), mi: d.getMinutes(), s: d.getSeconds(), ms: d.getMilliseconds(), off: -d.getTimezoneOffset(), epoch_ms: d.getTime() };
    try {
      const v = await inv("agentchat_session_new", { tm });
      const s = st(v.path);
      s.items = []; s.loaded = true; s.title = ""; s.model = (defModel() || {}).name || "";
      cur = v.path; view = "chat"; s.unread = false;
      paint(); focusInput();
    } catch (e) { lastErr = errStr(e); view = "list"; paint(); }
  }

  async function openSession(path) {
    const s = st(path);
    cur = path; view = "chat"; s.unread = false; confirmDel = "";
    if (!s.loaded || (!s.running && s.live === null)) {
      try {
        const v = await inv("agentchat_session_open", { path });
        // an unanswered permission card lives only in memory (Rust holds its nonce): a reload from the file keeps it
        const cards = s.items.filter(x => x.kind === "card");
        if (!(s.running && s.items.length)) s.items = (v.items || []).map(fromFile).concat(cards);
        s.title = v.title || s.title; s.model = v.model || s.model || (defModel() || {}).name || "";
        s.running = !!v.running || s.running; s.waiting = !!v.waiting || s.waiting;
        s.loaded = true;
      } catch (e) { s.items = [{ kind: "error", text: errStr(e) }]; }
    }
    paint(); focusInput();
  }
  function fromFile(it) {
    if (it.kind === "tool") return { kind: "tool", name: it.name, args: it.args, result: it.result, error: !!it.error, done: true };
    if (it.kind === "perm") return { kind: "permlog", text: it.tool + (it.target ? " " + it.target : "") + " — " + it.outcome };
    return { kind: it.kind, text: it.text || "" };
  }

  function back() { view = "list"; cur = null; confirmDel = ""; paint(); loadList().then(() => { if (view === "list" && visible()) paintList(); census(); }); }

  async function delSession(path) {
    confirmDel = "";
    try { await inv("agentchat_session_delete", { path }); S.delete(path); }
    catch (e) { notice(tr("agc-delete-failed", "Could not delete the session") + ": " + errStr(e)); }
    await loadList(); paint();
  }

  /* ---------- sending / stopping ---------- */
  async function send() {
    const ta = byId("agc-input"); if (!ta || !cur) return;
    const text = ta.value.trim(); if (!text) return;
    const s = st(cur), path = cur;
    if (s.running) return;
    const m = modelByName(s.model) || defModel();
    s.items.push({ kind: "user", text });
    if (!s.title) s.title = text.split("\n")[0].slice(0, 80);
    ta.value = ""; s.running = true; paint();
    try {
      const r = await inv("agentchat_send", { path, text, model: m ? m.id : null });
      if (r && r.model) s.model = r.model;
    } catch (e) {
      s.running = false;
      s.items.push({ kind: "error", text: errStr(e) });
      if (cur === path) paint();
    }
  }
  async function stop() {
    if (!cur) return;
    try { await inv("agentchat_stop", { path: cur }); } catch (e) { notice(errStr(e)); }
  }
  async function setModel(id) {
    if (!cur) return;
    const s = st(cur);
    try { const r = await inv("agentchat_session_model", { path: cur, model: id }); s.model = r && r.model || s.model; }
    catch (e) { notice(errStr(e)); }
    paint();
  }

  /* ---------- the inline permission card ---------- */
  async function answer(path, card, ans) {
    if (card.busy) return;
    card.busy = true; card.err = ""; paint();
    try {
      await inv("agentchat_perm_answer", { session: path, nonce: card.nonce, argsHash: card.argsHash, answer: ans });
      // the card leaves on perm_end (Rust); "always allow" may come back if the native confirm was cancelled
    } catch (e) { card.err = errStr(e); }
    card.busy = false; paint();
  }

  /* ---------- events from Rust ---------- */
  function onEv(p) {
    if (!p || typeof p.session !== "string") return;
    const path = p.session, s = st(path), isCur = view === "chat" && cur === path && visible();
    const flush = () => { if (s.live !== null && s.live.text) s.items.push({ kind: "assistant", text: s.live.text }); s.live = null; };
    switch (p.kind) {
      case "start": s.running = true; s.live = null; s.retry = ""; break;
      case "step": s.retry = ""; break;
      case "retry": s.retry = tr("agc-retrying", "Retrying ({ $n })…", { n: String(p.n) }); break;
      case "delta":
        if (s.live === null) s.live = { text: "" };
        s.live.text += String(p.text || "");
        if (isCur && liveDelta(s)) { census(); return; }
        break;
      case "assistant": {
        const m = p.message || {};
        s.live = null;
        if (typeof m.content === "string" && m.content) s.items.push({ kind: "assistant", text: m.content });
        break;
      }
      case "tool_call": flush(); s.items.push({ kind: "tool", id: p.id, name: p.name, args: p.args, result: "", error: false, done: false }); break;
      case "tool_result": {
        const t = [...s.items].reverse().find(i => i.kind === "tool" && i.id === p.id && !i.done);
        if (t) { t.result = p.content; t.error = !!p.error; t.done = true; }
        else s.items.push({ kind: "tool", id: p.id, name: p.name, args: "", result: p.content, error: !!p.error, done: true });
        break;
      }
      case "perm":
        s.items.push({ kind: "card", nonce: p.nonce, argsHash: p.argsHash, tool: p.tool, target: p.target || "", preview: p.preview || "", diff: p.diff || "", grants: p.grants || [], until: Date.now() + (p.ttlMs || 0), busy: false, err: "" });
        s.waiting = true;
        if (!isCur) s.unread = true;
        break;
      case "perm_end": {
        const i = s.items.findIndex(x => x.kind === "card" && x.nonce === p.nonce);
        if (i >= 0) s.items.splice(i, 1, { kind: "permlog", text: (p.tool || "") + " — " + permWord(p.decision === "AllowAlways" ? "always" : p.outcome) });
        s.waiting = s.items.some(x => x.kind === "card");
        break;
      }
      case "toast": notice(String(p.message || p.text || "")); break;
      case "warning": s.items.push({ kind: "warning", text: String(p.message || "") }); break;
      case "notify":
        notice((p.title ? p.title + ": " : "") + (p.message || ""));
        s.items.push({ kind: "notify", text: (p.title ? p.title + ": " : "") + (p.message || "") });
        if (!isCur) s.unread = true;
        break;
      case "end":
        flush();
        s.running = false; s.retry = "";
        if (s.items.some(x => x.kind === "card")) { s.items = s.items.filter(x => x.kind !== "card"); s.waiting = false; }
        if (p.end === "cancelled") s.items.push({ kind: "info", text: tr("agc-stopped", "Stopped.") });
        else if (p.end === "max_steps") s.items.push({ kind: "error", text: tr("agc-max-steps", "The agent reached its step limit for this message.") });
        else if (p.end === "error" || p.end === "no_tools") s.items.push({ kind: "error", text: String(p.error || p.end) });
        if (!isCur) s.unread = true;
        break;
      default: return;
    }
    if (visible()) { if (view === "list") paintList(); else if (cur === path) paint(); }
    census();
  }
  const permWord = o => o === "allowed" ? tr("agc-perm-allowed", "allowed once") : o === "always" ? tr("agc-perm-always", "always allowed") : o === "declined" ? tr("agc-perm-declined", "declined") : String(o || "");

  /* ---------- painting ---------- */
  function paint() {
    const pane = byId("pane-agent"); if (!pane) return;
    pane.textContent = "";
    pane.dataset.session = view === "chat" && cur ? cur : "";   // the open session (harness phases read it; the page holds it anyway)
    if (view === "chat" && cur) paintChat(pane); else { pane.appendChild(listHead()); pane.appendChild(el("div", "agc-list")); paintList(); }
    census();
  }
  function btn(cls, ic, title, f) {
    const b = el("button", cls); b.innerHTML = icon(ic); b.title = title; b.setAttribute("aria-label", title);
    b.onclick = ev => { ev.stopPropagation(); f(); };
    return b;
  }
  function listHead() {
    const h = el("div", "agc-head hbar");
    h.appendChild(el("span", "agc-htitle", tr("agc-sessions", "Agent sessions")));
    h.appendChild(btn("agc-new", "square-pen", tr("agc-new-session", "New session"), newSession));
    return h;
  }
  function paintList() {
    const box = document.querySelector("#pane-agent .agc-list"); if (!box) return;
    // rebuild only when something visible changed: every background delta and every session-file write
    // lands here, and replacing the rows between mousedown and mouseup would swallow a click on a row
    const sig = JSON.stringify([lastErr, confirmDel, list.map(r => { const s = st(r.path); return [r.path, s.title || r.title || "", rel(r.updatedSecs), !!s.running, !!s.waiting, !!s.unread]; })]);
    if (box.dataset.sig === sig) { census(); return; }
    box.dataset.sig = sig; box.dataset.gen = String((+box.dataset.gen || 0) + 1);   // rebuild count (harness phases read it)
    box.textContent = "";
    if (lastErr) box.appendChild(el("div", "agc-err", lastErr));
    if (!list.length && !lastErr) box.appendChild(el("div", "agc-empty", tr("agc-no-sessions", "No sessions yet.")));
    for (const r of list) {
      const s = st(r.path);
      const row = el("div", "agc-row"); row.dataset.path = r.path; row.tabIndex = 0;
      if (confirmDel === r.path) {
        row.classList.add("agc-confirm");
        row.appendChild(el("span", "agc-ctext", tr("agc-delete-confirm", "Move this session to the trash?")));
        const y = el("button", "agc-cyes mod-warning", tr("agc-delete", "Delete")); y.onclick = ev => { ev.stopPropagation(); delSession(r.path); };
        const n = el("button", "agc-cno", tr("agc-cancel", "Cancel")); n.onclick = ev => { ev.stopPropagation(); confirmDel = ""; paintList(); };
        row.append(y, n); box.appendChild(row); continue;
      }
      const t = el("div", "agc-rmain");
      t.appendChild(el("div", "agc-rtitle", s.title || r.title || tr("agc-untitled", "New session")));
      t.appendChild(el("div", "agc-rtime", rel(r.updatedSecs)));
      row.appendChild(t);
      const badges = el("div", "agc-badges");
      if (s.running) { const sp = el("span", "agc-spin"); sp.title = tr("agc-working", "Working…"); badges.appendChild(sp); }
      if (s.waiting) badges.appendChild(el("span", "agc-badge agc-bperm", tr("agc-needs-permission", "needs permission")));
      if (s.unread) { const u = el("span", "agc-badge agc-unread"); u.title = tr("agc-unread", "New activity"); badges.appendChild(u); }
      row.appendChild(badges);
      const del = btn("agc-del", "trash-2", tr("agc-delete", "Delete"), () => { confirmDel = r.path; paintList(); });
      if (s.running) del.disabled = true;
      row.appendChild(del);
      row.onkeydown = ev => { if (ev.key === "Enter") openSession(r.path); };
      box.appendChild(row);
    }
    census();
  }

  let liveNode = null, liveT = 0;
  function paintChat(pane) {
    const s = st(cur);
    const h = el("div", "agc-head hbar");
    h.appendChild(btn("agc-back", "arrow-left", tr("agc-back", "Back to sessions"), back));
    h.appendChild(el("span", "agc-htitle", s.title || tr("agc-untitled", "New session")));
    h.appendChild(btn("agc-new", "square-pen", tr("agc-new-session", "New session"), newSession));
    pane.appendChild(h);
    const log = el("div", "agc-log");
    liveNode = null;
    for (const it of s.items) log.appendChild(item(it));
    if (s.live !== null) { liveNode = bubble("assistant", s.live.text, true); log.appendChild(liveNode); }
    if (s.running) { const w = el("div", "agc-status"); w.appendChild(el("span", "agc-spin")); w.appendChild(el("span", "", s.retry || tr("agc-working", "Working…"))); log.appendChild(w); }
    pane.appendChild(log);
    pane.appendChild(inputBox(s));
    log.scrollTop = log.scrollHeight;
  }
  function inputBox(s) {
    const f = el("div", "agc-foot");
    const ta = el("textarea", "agc-input"); ta.id = "agc-input"; ta.rows = 3; ta.spellcheck = true;
    ta.placeholder = tr("agc-input-ph", "Ask the agent…");
    ta.onkeydown = ev => { if (ev.key === "Enter" && !ev.shiftKey && !ev.isComposing) { ev.preventDefault(); send(); } };
    f.appendChild(ta);
    const row = el("div", "agc-frow");
    const sel = el("select", "agc-model"); sel.title = tr("agc-model", "Model for this session");
    const ms = models();
    if (!ms.length) { const o = el("option", "", tr("agc-no-models", "No models configured")); o.value = ""; sel.appendChild(o); sel.disabled = true; }
    const curM = modelByName(s.model) || defModel();
    for (const m of ms) { const o = el("option", "", m.name); o.value = m.id; if (curM && m.id === curM.id) o.selected = true; sel.appendChild(o); }
    sel.disabled = sel.disabled || s.running;
    sel.onchange = () => setModel(sel.value);
    row.appendChild(sel);
    if (s.running) row.appendChild(btn("agc-stop", "square", tr("agc-stop", "Stop"), stop));
    else row.appendChild(btn("agc-send", "arrow-up", tr("agc-send", "Send"), send));
    f.appendChild(row);
    return f;
  }
  function focusInput() { const t = byId("agc-input"); if (t) t.focus({ preventScroll: true }); }

  function bubble(who, text, live) {
    const b = el("div", "agc-msg agc-" + who);
    if (who === "user") { b.textContent = text; return b; }
    const md = el("div", "agc-md markdown-rendered"); b.appendChild(md);
    md.textContent = text;                 // plain text first, the rendered markdown replaces it
    renderMd(md, text, live);
    return b;
  }
  let rq = 0;
  function renderMd(node, text, live) {
    const seq = ++rq; node.dataset.seq = String(seq);
    inv("render", { content: String(text) }).then(html => {
      if (node.dataset.seq !== String(seq) || !node.isConnected) return;
      node.innerHTML = html;               // Rust render: raw HTML demoted to text, links are the app's own anchors
      node.dataset.md = "1";
      if (live) { const log = node.closest(".agc-log"); if (log) log.scrollTop = log.scrollHeight; }
    }, () => {});
  }
  // a delta for the visible session: update the live bubble only (throttled markdown render)
  function liveDelta(s) {
    if (!liveNode || !liveNode.isConnected) return false;
    const md = liveNode.querySelector(".agc-md"); if (!md) return false;
    if (!md.dataset.md) md.textContent = s.live.text;
    if (!liveT) liveT = setTimeout(() => { liveT = 0; if (s.live !== null && liveNode && liveNode.isConnected) renderMd(md, s.live.text, true); }, 120);
    const log = liveNode.closest(".agc-log"); if (log) log.scrollTop = log.scrollHeight;
    return true;
  }
  function item(it) {
    switch (it.kind) {
      case "user": return bubble("user", it.text);
      case "assistant": return bubble("assistant", it.text);
      case "tool": {
        const d = el("details", "agc-tool" + (it.error ? " agc-terr" : "") + (it.done ? "" : " agc-trun"));
        const sm = el("summary", "agc-tsum");
        sm.textContent = (it.done ? (it.error ? "✕ " : "✓ ") : "… ") + it.name;
        d.appendChild(sm);
        if (it.args) { d.appendChild(el("div", "agc-tlbl", tr("agc-tool-args", "Arguments"))); d.appendChild(el("pre", "agc-pre", String(it.args))); }
        if (it.done) { d.appendChild(el("div", "agc-tlbl", it.error ? tr("agc-tool-error", "Error") : tr("agc-tool-result", "Result"))); d.appendChild(el("pre", "agc-pre", String(it.result || ""))); }
        return d;
      }
      case "card": return permCard(it);
      case "permlog": return el("div", "agc-permlog", tr("agc-permission", "Permission") + ": " + it.text);
      case "error": return el("div", "agc-errcard", it.text);
      case "warning": return el("div", "agc-warn", it.text);
      case "notify": return el("div", "agc-notify", it.text);
      default: return el("div", "agc-info", it.text || "");
    }
  }
  function permCard(c) {
    const d = el("div", "agc-card"); d.dataset.nonce = c.nonce; d.dataset.argsHash = c.argsHash || "";   // what answer() sends back (phase agent-perm replays it with other values)
    d.appendChild(el("div", "agc-ctitle", tr("agc-perm-title", "The agent wants to use { $name }", { name: c.tool })));
    if (c.target) d.appendChild(el("div", "agc-ctarget", c.target));
    if (c.diff) d.appendChild(el("pre", "agc-pre agc-diff", c.diff));
    else if (c.preview) d.appendChild(el("pre", "agc-pre", c.preview));
    if (c.grants && c.grants.length) d.appendChild(el("div", "agc-cgrants", tr("agc-perm-always-grants", "Always allow grants") + ": " + c.grants.join(", ")));
    if (c.err) d.appendChild(el("div", "agc-err", c.err));
    const row = el("div", "agc-cbtns");
    const path = cur;
    const b = (cls, id, en, ans) => { const x = el("button", cls, tr(id, en)); x.disabled = !!c.busy; x.onclick = ev => { ev.stopPropagation(); answer(path, c, ans); }; return x; };
    row.append(b("agc-allow mod-cta", "agc-allow-once", "Allow once", "allow_once"), b("agc-decline", "agc-decline", "Decline", "decline"), b("agc-always", "agc-always-allow", "Always allow", "always_allow"));
    d.appendChild(row);
    return d;
  }

  // a session row opens on press+release over the same session, matched by path at the release point: a
  // background delta or a file write may rebuild the rows in between, and a plain "click" on a replaced row
  // never fires (the press and the release hit different nodes)
  let downRow = "";
  const rowAt = ev => {
    if (view !== "list" || ev.button !== 0) return "";
    const t = document.elementFromPoint(ev.clientX, ev.clientY);
    if (!t || !t.closest || t.closest("button")) return "";
    const r = t.closest("#pane-agent .agc-row");
    return r && !r.classList.contains("agc-confirm") ? r.dataset.path || "" : "";
  };
  document.addEventListener("mousedown", ev => { downRow = rowAt(ev); }, true);
  document.addEventListener("mouseup", ev => {
    const p = downRow; downRow = "";
    if (p && rowAt(ev) === p) openSession(p);
  }, true);

  // a link in the chat log never navigates the webview: a wiki link opens its note, nothing else follows
  document.addEventListener("click", ev => {
    const a = ev.target && ev.target.closest ? ev.target.closest("#pane-agent a") : null;
    if (!a) return;
    ev.preventDefault();
    const n = a.dataset && a.dataset.note;
    if (n && !a.classList.contains("wiki-unresolved") && typeof openInTab === "function") openInTab(n.replace(/\.md$/i, "")).catch(() => {});
  }, true);

  /* ---------- census: [agc:<on>|<view>|n<rows>|r<running>|w<waiting>|u<unread>|c<cards>|m<msgs>|<model>] ---------- */
  function tok() {
    if (!enabled && !byId("stab-agent")) return "";
    const all = [...S.values()];
    const s = cur ? S.get(cur) : null;
    const cards = s ? s.items.filter(i => i.kind === "card").length : 0;
    const msgs = s ? s.items.filter(i => i.kind === "user" || i.kind === "assistant").length : 0;
    return " [agc:" + (enabled ? 1 : 0) + "|" + (visible() ? view : "-") + "|n" + list.length + "|r" + all.filter(x => x.running).length +
      "|w" + all.filter(x => x.waiting).length + "|u" + all.filter(x => x.unread).length + "|c" + cards + "|m" + msgs + "|" + (s ? encodeURIComponent(s.model || "") : "") + "]";
  }

  try { T.event.listen("agentchat:ev", e => onEv(e.payload)); } catch (_) {}
  // a session file added/removed on disk (sync, another app, by hand) shows up in an open list without a re-click
  let vcT = 0;
  try { T.event.listen("vault-changed", () => {
    if (!enabled || view !== "list" || !visible()) return;
    clearTimeout(vcT);
    vcT = setTimeout(() => { if (view === "list" && visible()) loadList().then(() => { if (view === "list" && visible()) paintList(); census(); }); }, 250);
  }); } catch (_) {}
  (function waitVault() {
    const vp = typeof vaultPath !== "undefined" ? vaultPath : null;
    if (!vp) { setTimeout(waitVault, 200); return; }
    refresh();
  })();

  Object.defineProperty(window, "__osAgentChat", { value: Object.freeze({
    refresh, show, tok,
    cfg: () => cfg, enabled: () => enabled,
  }), writable: false, configurable: false });
})();
