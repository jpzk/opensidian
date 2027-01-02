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
     agentchat_session_delete stops a running session (its pending permission requests dropped),
                              then into the vault trash, after the "Delete session?" dialog
     agentchat_session_rename the session's title (frontmatter only; the file keeps its name)
     agentchat_session_mode   the session's permission mode: Ask first / Auto edit (Rust asks the
                              native consent window first) / Read only; held in Rust, never here
     agentchat_perm_answer    the inline card's answer: nonce + session + args hash, checked in Rust
   Rendering: assistant text goes through the app's markdown renderer (the Rust `render` command,
   which demotes raw HTML to text); everything else is textContent. A link in the chat log never
   navigates the webview: a wiki link opens its note, nothing else follows.
   Leaving a session never stops it: events for every session of this window are kept in memory
   (S below); each list row shows its status (running + what it does / waiting for your approval /
   error / idle: date and message count) and an unread dot. agent-ux (PR #648 items 1-8): new session
   empty state, inline rename, status rows, delete dialog, model + permission-mode popovers, grouped
   tool calls, the "Working" indicator with timer and token count.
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
  /* only for the places that show an error: the text in the UI language where i18n.js knows it (I18N.err) */
  const errStr = e => { const s = String(e && e.message || e || ""); return I18 && typeof I18.err === "function" ? I18.err(s) : s; };
  const notice = m => { try { if (typeof say === "function") say(m, "agent"); } catch (_) {} };
  const census = () => { try { if (typeof updateTitle === "function") updateTitle(); } catch (_) {} };

  let enabled = false, cfg = null;     // agentchat_cfg_get (models, defaultModel, enabled)
  let list = [];                       // agentchat_sessions rows
  let view = "list";                   // "list" | "chat"
  let cur = null;                      // the open session's path
  let confirmDel = "";                 // the session whose "Delete session?" dialog is showing
  let lastErr = "";
  let firstShow = true;
  let pop = "";                        // the open composer popover: "" | "model" | "mode"
  let renaming = false;                // the chat header's title is an inline input
  let follow = true, logTop = 0, logOwe = 0, logHid = false;   // #716: the log follows its end; the scrollTop last seen; a reading place to get back to; the log was hidden
  const S = new Map();                 // path -> { items, live, running, waiting, unread, model, title, loaded, retry, ... }

  function st(path) {
    let s = S.get(path);
    if (!s) {
      s = { items: [], live: null, running: false, waiting: false, unread: false, model: "", title: "", loaded: false, retry: "",
        mode: "ask", act: "", state: "", messages: 0, updated: 0, t0: 0, tokens: 0, pendTitle: "", pendModel: "", shut: new Set() };
      S.set(path, s);
    }
    return s;
  }
  const AC = window.__osAgentComplete;   // #714: the [[ list of the prompt box (agentcomplete.js)
  const visible = () => typeof sidePane !== "undefined" && sidePane === "agent";
  const ACTS = new Map();   // agent-ux: named press+release actions (pressAct, below)
  let downAct = "", actAt = 0;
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
    if (typeof CMT !== "undefined") CMT.agentChanged();   // #781: the comment fields show the model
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
        if (!s.pendTitle) s.title = row.title || s.title || "";
        s.state = String(row.state || "");
        if (row.activity) s.act = String(row.activity);
        s.messages = +row.messages || 0;
        s.updated = +row.updatedSecs || 0;
        if (row.mode) s.mode = String(row.mode);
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

  /* agent-ux item 1: "+" opens a NEW session at once — an empty state ("What should we work on?" +
     suggestions from the open notes) above the composer; nothing is written until the first message.
     A new session starts with the default model and in the mode Rust gave it (Settings › Agent ›
     New chats › Default permission mode, Ask first unless set): a chat's mode never carries over. */
  async function newSession(quiet) {
    const d = new Date();
    const tm = { y: d.getFullYear(), mo: d.getMonth() + 1, d: d.getDate(), h: d.getHours(), mi: d.getMinutes(), s: d.getSeconds(), ms: d.getMilliseconds(), off: -d.getTimezoneOffset(), epoch_ms: d.getTime() };
    try {
      const v = await inv("agentchat_session_new", { tm });
      const s = st(v.path);
      s.items = []; s.loaded = true; s.title = ""; s.pendTitle = ""; s.model = (defModel() || {}).name || ""; s.mode = String(v.mode || "ask");
      cur = v.path; view = "chat"; s.unread = false; pop = ""; renaming = false;
      paint(); if (quiet !== true) focusInput();
    } catch (e) { lastErr = errStr(e); view = "list"; paint(); }
  }

  async function openSession(path, quiet) {
    const s = st(path);
    cur = path; view = "chat"; s.unread = false; confirmDel = ""; pop = ""; renaming = false; closeDlg();
    if (!s.loaded || (!s.running && s.live === null)) {
      try {
        const v = await inv("agentchat_session_open", { path });
        // an unanswered permission card lives only in memory (Rust holds its nonce): a reload from the file keeps it
        const cards = s.items.filter(x => x.kind === "card");
        if (!(s.running && s.items.length)) s.items = (v.items || []).map(fromFile).concat(cards);
        s.title = v.title || s.title; s.model = v.model || s.model || (defModel() || {}).name || "";
        s.running = !!v.running || s.running; s.waiting = !!v.waiting || s.waiting;
        if (v.mode) s.mode = String(v.mode);
        s.loaded = true;
      } catch (e) { s.items = [{ kind: "error", text: errStr(e) }]; }
    }
    paint(); if (quiet !== true) focusInput();
  }
  function fromFile(it) {
    if (it.kind === "tool") return { kind: "tool", name: it.name, args: it.args, result: it.result, error: !!it.error, done: true };
    if (it.kind === "perm") return { kind: "permlog", text: it.tool + (it.target ? " " + it.target : "") + " — " + it.outcome };
    return { kind: it.kind, text: it.text || "" };
  }

  /* #715: the Agent view in the vault's layout (main.js wsSide / wsSidesIn: workspace.json and the saved
     Workspaces). Saved: the open session's path; {} = the session list, or a new session, which has no file yet.
     Restored: a layout file is synced and editable, so its path is only matched against the sessions Rust
     lists; anything else shows the list. A restore never takes the focus and never starts a run. */
  function wsState() {
    const s = view === "chat" && cur ? st(cur) : null;
    return s && (s.items.length || !s.loaded) ? { session: cur } : {};
  }
  let wsRun = 0;
  async function wsRestore(w) {
    const n = ++wsRun, from = sidePane, stale = () => n !== wsRun || sidePane !== from;   // another layout, or the user picked a tab
    if (!w) return;
    if (!cfg) await refresh();
    if (!enabled || stale()) return;
    await loadList();
    if (stale()) return;
    firstShow = false;
    if (list.some(r => r.path === w.session)) { if (view !== "chat" || cur !== w.session) await openSession(w.session, true); }
    else if (!list.length && !lastErr) await newSession(true);
    else { view = "list"; cur = null; confirmDel = ""; pop = ""; renaming = false; }
    if (stale()) return;
    if (visible()) paint(); else setPane("agent");
  }

  /* Back paints the list from a FRESH agentchat_sessions: the list kept from the last visit lacks the chat
     just left (or has it lower), so painting it first and re-sorting when the refresh lands moved the rows
     under the pointer (a click aimed at one session opened another). The chat stays up until then. */
  function back() {
    const from = cur; confirmDel = ""; pop = ""; renaming = false;
    loadList().then(() => { if (view !== "chat" || cur !== from) return; view = "list"; cur = null; paint(); census(); });
  }

  /* agent-ux item 4: the "x" on a row asks first ("Delete session?", with a line when the agent is still
     working there); Rust stops the run, drops its pending permission requests and moves the file to
     the vault trash (recoverable — the dialog does not say "can't be undone"). */
  async function delSession(path) {
    confirmDel = ""; closeDlg();
    try {
      await inv("agentchat_session_delete", { path });
      S.delete(path);
      if (cur === path) { cur = null; view = "list"; }
    } catch (e) { notice(tr("agc-delete-failed", "Could not delete the session") + ": " + errStr(e)); }
    await loadList(); paint();
  }
  function closeDlg() { const d = byId("agc-dlg"); if (d) d.remove(); }
  function delDialog(path) {
    closeDlg();
    confirmDel = path;
    const s = st(path), row = list.find(r => r.path === path) || {};
    const bg = el("div", "agc-dlg-bg"); bg.id = "agc-dlg"; bg.dataset.path = path;
    const box = el("div", "agc-dlg"); box.setAttribute("role", "dialog"); box.setAttribute("aria-modal", "true");
    box.appendChild(el("div", "agc-dlg-title", tr("agc-delete-title", "Delete session?")));
    const name = s.title || row.title || tr("agc-untitled", "New session");
    box.appendChild(el("div", "agc-dlg-body", tr("agc-delete-body", "“{ $name }” and all its messages will be moved to the vault trash.", { name })));
    if (s.running) box.appendChild(el("div", "agc-dlg-body agc-dlg-run", tr("agc-delete-running", "The agent is still working in this session; it will be stopped.")));
    const btns = el("div", "agc-dlg-btns");
    const no = el("button", "agc-cno", tr("agc-cancel", "Cancel"));
    const yes = el("button", "agc-cyes mod-warning", tr("agc-delete", "Delete"));
    const cancel = () => { confirmDel = ""; closeDlg(); if (view === "list") paintList(); census(); };
    no.onclick = ev => { ev.stopPropagation(); cancel(); };
    yes.onclick = ev => { ev.stopPropagation(); delSession(path); };
    bg.onmousedown = ev => { if (ev.target === bg) cancel(); };
    bg.onkeydown = ev => { if (ev.key === "Escape") { ev.stopPropagation(); cancel(); } };
    btns.append(no, yes); box.appendChild(btns); bg.appendChild(box);
    document.body.appendChild(bg);
    no.focus({ preventScroll: true });   // the safe button has the focus: Enter cancels
    census();
  }

  /* agent-ux item 2: a click on the chat header's title makes it an input (all selected); Enter or
     leaving it renames (Rust: the frontmatter title only, cleaned), Escape keeps the old name. A
     session with no file yet keeps the name here and hands it to Rust once its run starts. */
  function startRename() {
    if (!cur || renaming) return;
    renaming = true; pop = ""; paint();
    const i = byId("agc-hinput"); if (i) { i.focus(); i.select(); }
  }
  async function commitRename(text, keep) {
    if (!renaming) return;
    renaming = false;
    const path = cur, s = cur ? st(cur) : null;
    const t = String(text || "").replace(/\s+/g, " ").trim();
    if (!s || keep || !t || t === s.title) { paint(); return; }
    const old = s.title;
    s.title = t; paint();
    if (!s.items.length && !s.running) { s.pendTitle = t; return; }   // no file yet (written with the first message): named when its run starts
    try { const r = await inv("agentchat_session_rename", { path, title: t }); s.title = (r && r.title) || t; s.pendTitle = ""; }
    catch (e) { s.title = old; notice(tr("agc-rename-failed", "Could not rename the session") + ": " + errStr(e)); }
    if (cur === path && view === "chat") paint();
  }

  /* ---------- sending / stopping ---------- */
  async function send() {
    const ta = byId("agc-input"); if (!ta || !cur) return;
    const text = ta.value.trim(); if (!text) return;
    const s = st(cur), path = cur;
    if (s.running) return;
    const m = modelByName(s.model) || defModel();
    const said = { kind: "user", text };
    s.items.push(said);
    if (!s.title) s.title = text.split("\n")[0].slice(0, 80);
    ta.value = ""; s.running = true; s.pendModel = ""; pop = ""; follow = true; paint();
    try {
      const r = await inv("agentchat_send", { path, text, model: m ? m.id : null });
      if (r && r.model) s.model = r.model;
      if (r && r.text) { said.text = r.text; if (cur === path && view === "chat") paint(); }   // #723: "/name" was sent as its saved prompt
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
  /* agent-ux item 5: the model popover offers only the configured list (Rust checks the whitelist
     again). While the session runs the choice is held here and stored when the run ends; the next
     message uses it either way. */
  async function setModel(id, path) {
    path = path || cur; if (!path) return;
    const s = st(path), m = models().find(x => x.id === id);
    if (!m) return;
    pop = "";
    if (s.running) { s.model = m.name; s.pendModel = m.id; if (cur === path) paint(); return; }
    try { const r = await inv("agentchat_session_model", { path, model: id }); s.model = r && r.model || s.model; s.pendModel = ""; }
    catch (e) { notice(errStr(e)); }
    if (cur === path) paint();
  }
  /* agent-ux item 6: the permission mode lives in Rust (per session, this run of the app only).
     Auto edit opens the native consent window there; Cancel keeps the old mode. Ask first and
     Read only take effect at once (they only narrow). */
  async function setMode(mode) {
    if (!cur) return;
    const path = cur, s = st(path);
    pop = ""; paint();
    try {
      const r = await inv("agentchat_session_mode", { path, mode });
      s.mode = String(r && r.mode || s.mode);
      if (r && r.cancelled) notice(tr("agc-mode-cancelled", "Auto edit was not turned on."));
    } catch (e) { notice(errStr(e)); }
    if (cur === path && view === "chat") paint();
    if (view === "list") paintList();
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
    if (p.session.startsWith("comment:")) return;   // #781: the agent called from a comment; ui/comments.js shows it
    const path = p.session, s = st(path), isCur = view === "chat" && cur === path && visible();
    const flush = () => { if (s.live !== null && s.live.text) s.items.push({ kind: "assistant", text: s.live.text }); s.live = null; };
    switch (p.kind) {
      case "start":
        s.running = true; s.live = null; s.retry = ""; s.act = "thinking"; s.state = "running"; s.t0 = Date.now(); s.tokens = 0;
        if (s.pendTitle) {   // named before its file existed: the run's Writer takes it now
          const t = s.pendTitle; s.pendTitle = "";
          inv("agentchat_session_rename", { path, title: t }).then(r => { s.title = (r && r.title) || t; if (visible() && cur === path) paint(); }, e => notice(tr("agc-rename-failed", "Could not rename the session") + ": " + errStr(e)));
        }
        break;
      case "step": s.retry = ""; s.act = "thinking"; break;
      case "retry": s.retry = tr("agc-retrying", "Retrying ({ $n })…", { n: String(p.n) }); break;
      case "delta":
        if (s.live === null) s.live = { text: "" };
        s.live.text += String(p.text || "");
        if (typeof p.tokens === "number") s.tokens = p.tokens; else s.tokens++;
        s.act = "writing";
        if (isCur && liveDelta(s)) { tickInd(); census(); return; }
        break;
      case "assistant": {
        const m = p.message || {};
        s.live = null;
        if (typeof m.content === "string" && m.content) s.items.push({ kind: "assistant", text: m.content });
        break;
      }
      case "tool_call":
        flush();
        s.items.push({ kind: "tool", id: p.id, name: p.name, args: p.args, result: "", error: false, done: false, step: p.step, t0: Date.now(), ms: 0 });
        s.act = "tool:" + String(p.name || "").slice(0, 64);
        break;
      case "tool_result": {
        const t = [...s.items].reverse().find(i => i.kind === "tool" && i.id === p.id && !i.done);
        const ms = typeof p.ms === "number" ? p.ms : 0;
        if (t) { t.result = p.content; t.error = !!p.error; t.done = true; t.ms = ms || (t.t0 ? Date.now() - t.t0 : 0); }
        else s.items.push({ kind: "tool", id: p.id, name: p.name, args: "", result: p.content, error: !!p.error, done: true, step: p.step, ms });
        s.act = "thinking";
        break;
      }
      case "perm":
        s.items.push({ kind: "card", nonce: p.nonce, argsHash: p.argsHash, tool: p.tool, target: p.target || "", preview: p.preview || "", diff: p.diff || "", grants: p.grants || [], until: Date.now() + (p.ttlMs || 0), busy: false, err: "" });
        s.waiting = true; s.act = "waiting";
        if (!isCur) s.unread = true;
        break;
      case "perm_end": {
        const i = s.items.findIndex(x => x.kind === "card" && x.nonce === p.nonce);
        if (i >= 0) s.items.splice(i, 1, { kind: "permlog", text: (p.tool || "") + " — " + permWord(p.decision === "AllowAlways" ? "always" : p.outcome) });
        s.waiting = s.items.some(x => x.kind === "card");
        if (!s.waiting) s.act = "thinking";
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
        s.running = false; s.retry = ""; s.act = ""; s.t0 = 0;
        s.state = p.end === "error" || p.end === "no_tools" ? "error" : "idle";
        s.messages = s.items.filter(x => x.kind === "user" || x.kind === "assistant").length;
        s.updated = Date.now() / 1000;
        if (s.items.some(x => x.kind === "card")) { s.items = s.items.filter(x => x.kind !== "card"); s.waiting = false; }
        for (const t of s.items) if (t.kind === "tool" && !t.done) { t.done = true; t.error = true; }
        if (p.end === "cancelled") s.items.push({ kind: "info", text: tr("agc-stopped", "Stopped.") });
        else if (p.end === "max_steps") s.items.push({ kind: "error", text: tr("agc-max-steps", "The agent reached its step limit for this message.") });
        else if (p.end === "error" || p.end === "no_tools") s.items.push({ kind: "error", text: errStr(p.error || p.end) });
        if (!isCur) s.unread = true;
        if (s.pendModel) { const id = s.pendModel; s.pendModel = ""; setModel(id, path); }   // the choice made while it ran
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
    // a repaint (every run event) must not eat what the user is typing: the draft, the rename text,
    // the focus and the selection survive it
    const a = document.activeElement, keepId = a && pane.contains(a) && (a.id === "agc-input" || a.id === "agc-hinput") ? a.id : "";
    const sel = keepId ? [a.selectionStart, a.selectionEnd] : null;
    const ren = byId("agc-hinput"), renVal = renaming && ren ? ren.value : null;
    // the log sticks to its end (new output scrolls in) unless the user scrolled up in THIS session (logMoved): then a
    // repaint (a run event, folding a tool group) keeps the place they are reading
    const ol = pane.querySelector(".agc-log"), same = view === "chat" && cur && pane.dataset.session === cur;
    if (!same) { follow = true; logOwe = 0; }
    else if (ol && ol.clientHeight) logMoved(ol);
    const keepTop = follow ? 0 : logOwe || (ol && ol.clientHeight && !logHid ? ol.scrollTop : logTop);
    pane.textContent = "";
    pane.dataset.session = view === "chat" && cur ? cur : "";   // the open session (harness phases read it; the page holds it anyway)
    pane.dataset.mode = view === "chat" && cur ? st(cur).mode : "";
    if (view === "chat" && cur) paintChat(pane, renVal, keepTop); else { pane.appendChild(listHead()); pane.appendChild(el("div", "agc-list")); paintList(); }
    if (keepId) { const n = byId(keepId); if (n) { n.focus({ preventScroll: true }); try { n.setSelectionRange(sel[0], sel[1]); } catch (_) {} } }
    if (AC) AC.sync();
    census();
  }
  function btn(cls, ic, title, f) {
    const b = el("button", cls); b.innerHTML = icon(ic); b.title = title; b.setAttribute("aria-label", title);
    b.onclick = ev => { ev.stopPropagation(); f(); };
    return b;
  }
  function listHead() {
    const h = el("div", "agc-head hbar");
    h.appendChild(el("span", "agc-htitle", tr("agc-sessions", "Sessions")));
    h.appendChild(btn("agc-new", "plus", tr("agc-new-session", "New session"), newSession));
    return h;
  }
  /* agent-ux item 3: a row's second line is its STATUS — running (spinner + what it is doing),
     waiting for your approval (clock), error, or idle (date · message count). */
  const ACT = a => a === "writing" ? tr("agc-act-writing", "Writing a reply…")
    : a === "waiting" ? tr("agc-act-waiting", "Waiting for your approval")
    : a && a.startsWith("tool:") ? tr("agc-act-tool", "Using { $name }…", { name: a.slice(5) })
    : tr("agc-act-thinking", "Thinking…");
  function day(secs) {
    if (!secs) return "";
    try { return new Intl.DateTimeFormat(I18 && I18.lang ? I18.lang() : undefined, { month: "short", day: "numeric" }).format(new Date(secs * 1000)); } catch (_) { return ""; }
  }
  function rowStatus(r, s) {
    const n = s.messages || +r.messages || 0, d = day(s.updated || r.updatedSecs) || rel(r.updatedSecs);
    if (s.waiting) return ["waiting", "clock", tr("agc-act-waiting", "Waiting for your approval")];
    if (s.running) return ["running", "", ACT(s.act)];
    if ((s.state || r.state) === "error") return ["error", "alert-circle", tr("agc-st-error", "Stopped with an error") + " · " + d];
    return ["idle", "", n === 1 ? tr("agc-st-idle-one", "{ $date } · 1 message", { date: d }) : tr("agc-st-idle", "{ $date } · { $n } messages", { date: d, n: String(n) })];
  }
  function paintList() {
    const box = document.querySelector("#pane-agent .agc-list"); if (!box) return;
    // rebuild only when something visible changed: every background delta and every session-file write
    // lands here, and replacing the rows between mousedown and mouseup would swallow a click on a row
    const sig = JSON.stringify([lastErr, list.map(r => { const s = st(r.path); return [r.path, s.title || r.title || "", rowStatus(r, s), !!s.unread]; })]);
    if (box.dataset.sig === sig) { census(); return; }
    box.dataset.sig = sig; box.dataset.gen = String((+box.dataset.gen || 0) + 1);   // rebuild count (harness phases read it)
    box.textContent = "";
    if (lastErr) box.appendChild(el("div", "agc-err", lastErr));
    if (!list.length && !lastErr) box.appendChild(el("div", "agc-empty", tr("agc-no-sessions", "No sessions yet.")));
    for (const r of list) {
      const s = st(r.path);
      const row = el("div", "agc-row"); row.dataset.path = r.path; row.tabIndex = 0;
      const [state, ic, text] = rowStatus(r, s);
      row.dataset.state = state;
      const t = el("div", "agc-rmain");
      t.appendChild(el("div", "agc-rtitle", s.title || r.title || tr("agc-untitled", "New session")));
      const line = el("div", "agc-rstat agc-rs-" + state);
      if (state === "running") { const sp = el("span", "agc-spin"); sp.title = tr("agc-working", "Working…"); line.appendChild(sp); }
      else if (state === "waiting") { const c = el("span", "agc-bperm"); c.innerHTML = icon(ic); line.appendChild(c); }
      else if (ic) { const c = el("span", "agc-ricon"); c.innerHTML = icon(ic); line.appendChild(c); }
      line.appendChild(el("span", "agc-rtime", text));
      t.appendChild(line);
      row.appendChild(t);
      const badges = el("div", "agc-badges");
      if (s.unread) { const u = el("span", "agc-badge agc-unread"); u.title = tr("agc-unread", "New activity"); badges.appendChild(u); }
      row.appendChild(badges);
      row.appendChild(btn("agc-del", "x", tr("agc-delete-session", "Delete session"), () => delDialog(r.path)));
      row.onkeydown = ev => { if (ev.key === "Enter") openSession(r.path); else if (ev.key === "Delete") delDialog(r.path); };
      box.appendChild(row);
    }
    census();
  }

  let liveNode = null, liveT = 0;
  function paintChat(pane, renVal, keepTop) {
    const s = st(cur);
    const h = el("div", "agc-head hbar");
    h.appendChild(btn("agc-back", "chevron-left", tr("agc-back", "Back to sessions"), back));
    if (renaming) {
      const i = el("input", "agc-hinput"); i.id = "agc-hinput"; i.type = "text"; i.maxLength = 200;
      i.value = renVal != null ? renVal : (s.title || ""); i.setAttribute("aria-label", tr("agc-rename", "Rename session"));
      i.onkeydown = ev => { if (ev.key === "Enter") { ev.preventDefault(); commitRename(i.value); } else if (ev.key === "Escape") { ev.preventDefault(); ev.stopPropagation(); commitRename("", true); } };
      i.onblur = () => { if (renaming && i.isConnected) commitRename(i.value); };
      h.appendChild(i);
    } else {
      const t = el("button", "agc-htitle agc-hname", s.title || tr("agc-untitled", "New session"));
      t.title = tr("agc-rename", "Rename session");
      t.onclick = ev => { ev.stopPropagation(); startRename(); };
      h.appendChild(t);
    }
    h.appendChild(btn("agc-new", "plus", tr("agc-new-session", "New session"), newSession));
    pane.appendChild(h);
    const log = el("div", "agc-log");
    liveNode = null;
    if (!s.items.length && s.live === null && !s.running) log.appendChild(emptyState());
    for (const g of groups(s.items)) log.appendChild(g.tools ? toolGroup(s, g) : item(g.it));
    if (s.live !== null) { liveNode = bubble("assistant", s.live.text, true); log.appendChild(liveNode); }
    if (s.running) log.appendChild(indicator(s));
    pane.appendChild(log);
    pane.appendChild(inputBox(s));
    const ta = byId("agc-input"); if (ta) { fitInput(ta); watchInput(ta); }   // the box takes its final height BEFORE the log is pinned (a later resize would move the log under the pointer)
    logTop = 0; logOwe = keepTop; logPlace(log);
    log.addEventListener("scroll", () => { if (log.isConnected && log.clientHeight) logMoved(log); }, { passive: true });
    log.addEventListener("wheel", ev => logWheel(log, ev), { passive: true });
    log.addEventListener("load", () => logPlace(log), true);   // an image in a reply got its height
    if (logRO) { logRO.disconnect(); logRO.observe(log); }
  }

  /* #716: the log FOLLOWS its end (streamed text, tool calls, permission cards) until the user scrolls up,
     and again once they are back at the end or send a message. What the user did is read from the scroll
     itself: output only makes the log longer, so a scrollTop that went DOWN is the user. The distance to
     the end does not tell: a reply that grows by a table is far from its end with nobody touching it. */
  const LOG_END = 24;   // px from the end that still count as "at the end"
  function logMoved(l) {
    if (logHid) return;   // just shown again: its scrollTop is the engine's, not the user's
    const t = l.scrollTop, end = l.scrollHeight - t - l.clientHeight <= LOG_END;
    if (t < logTop && !end) { follow = false; logOwe = 0; }
    else if (t > logTop && end) { follow = true; logOwe = 0; }
    logTop = t;
  }
  // the wheel says it before the first (animated) scroll step, which the next delta would undo
  function logWheel(l, ev) {
    if (!(ev.deltaY < 0) || l.scrollTop <= 0) return;
    const p = ev.target && ev.target.closest ? ev.target.closest(".agc-pre") : null;
    if (p && p.scrollTop > 0) return;   // it scrolls a tool result inside the log
    follow = false; logOwe = 0;
  }
  // after every change of the log: to its end, or back to the reading place once the log is long enough again
  // (a repaint starts from plain text, which can be shorter than the rendered markdown)
  function logPlace(l) {
    if (!l) return;
    if (!l.clientHeight) { logHid = true; return; }   // hidden: the ResizeObserver comes back here when it shows
    if (logHid) { logHid = false; if (!follow && !logOwe) logOwe = logTop; } else logMoved(l);
    if (follow) l.scrollTop = l.scrollHeight;
    else if (logOwe) { l.scrollTop = logOwe; if (l.scrollTop >= logOwe - 1) logOwe = 0; }
    else return;
    logTop = l.scrollTop;
  }
  const logBox = () => document.querySelector("#pane-agent .agc-log");
  const logRO = typeof ResizeObserver === "function" ? new ResizeObserver(() => logPlace(logBox())) : null;
  let placeT = 0;   // a long session renders all its messages at once: one placement per frame
  function logPlaceSoon() { if (!placeT) placeT = requestAnimationFrame(() => { placeT = 0; logPlace(logBox()); }); }

  /* agent-ux item 1: the new session's empty state — what the agent can do here and up to three
     suggestions from the open notes; a suggestion fills the input (nothing is sent by itself). */
  function openNotes() {
    const out = [];
    try {
      const g = typeof state !== "undefined" && state && typeof fg === "function" ? fg() : null;
      const a = g && g.active >= 0 ? g.tabs[g.active] : null;
      if (a && !a.kind && a.name) out.push(a.name);
      if (g) for (const t of g.tabs) if (t && !t.kind && t.name && !out.includes(t.name)) out.push(t.name);
    } catch (_) {}
    return out.map(n => String(n).replace(/\.md$/i, "").split("/").pop());
  }
  function emptyState() {
    const d = el("div", "agc-es");
    const tile = el("div", "agc-es-icon"); tile.innerHTML = icon("astroid"); d.appendChild(tile);
    d.appendChild(el("div", "agc-es-title", tr("agc-es-title", "What should we work on?")));
    const vname = String(typeof vaultPath !== "undefined" && vaultPath ? vaultPath : "").replace(/[\\/]+$/, "").split(/[\\/]/).pop() || "";
    const s = st(cur);
    const sub = s.mode === "read" ? tr("agc-es-sub-read", "The agent can search and read notes in { $vault }.", { vault: vname })
      : tr("agc-es-sub", "The agent can search, read and edit notes in { $vault }.", { vault: vname });
    const p = el("div", "agc-es-sub"), at = vname ? sub.indexOf(vname) : -1;
    if (at >= 0) { p.append(sub.slice(0, at), el("b", "", vname), sub.slice(at + vname.length)); } else p.textContent = sub;
    d.appendChild(p);
    d.appendChild(suggestions(s));
    return d;
  }
  /* #648 comment 7912994098 (F5): a suggestion is a short label for a whole prompt, not a title
     pasted into a template. With a note open: summarize it / find related notes / suggest tags for
     it, the prompt naming the note as a [[link]] so the agent knows it is a note. With none open:
     an overview of the vault / notes about a topic (the prompt ends where the user types the topic)
     / notes without tags. A click FILLS the prompt box (and the draft); nothing is sent by itself. */
  const bare = t => String(t).replace(/[\u2068\u2069]/g, "");
  function suggestions(s) {
    const n = (openNotes()[0] || "").replace(/[\[\]|#^]/g, ""), sug = [];
    if (n) {
      sug.push(["text", tr("agc-sug-summarize", "Summarize this note"), tr("agc-sugp-summarize", "Summarize [[{ $name }]] in a few bullet points.", { name: n })]);
      sug.push(["search", tr("agc-sug-related", "Find notes related to this one"), tr("agc-sugp-related", "Find notes related to [[{ $name }]] and say in one line how each connects.", { name: n })]);
      sug.push(["tag", tr("agc-sug-tags", "Suggest tags for this note"), tr("agc-sugp-tags", "Suggest tags for [[{ $name }]], reusing tags this vault already has.", { name: n })]);
    } else {
      sug.push(["text", tr("agc-sug-overview", "Give me an overview of this vault"), tr("agc-sugp-overview", "Give me a short overview of this vault: its main folders and topics.")]);
      sug.push(["search", tr("agc-sug-topic", "Find notes about a topic"), tr("agc-sugp-topic", "Find my notes about"), " "]);   // the user types the topic after it
      sug.push(["tag", tr("agc-sug-untagged", "Find notes without tags"), tr("agc-sugp-untagged", "Find notes that have no tags yet and suggest a few for each.")]);
    }
    const l = el("div", "agc-sugs");
    for (const [ic, label, prompt, more] of sug) {
      const b = el("button", "agc-sug"); b.innerHTML = icon(ic); b.appendChild(el("span", "", bare(label)));
      b.dataset.prompt = bare(prompt) + (more || "");
      b.onclick = ev => { ev.stopPropagation(); const ta = byId("agc-input"); if (ta) { ta.value = b.dataset.prompt; s.draft = ta.value; fitInput(ta); ta.focus(); ta.setSelectionRange(ta.value.length, ta.value.length); } };
      l.appendChild(b);
    }
    return l;
  }

  /* agent-ux item 7: consecutive tool calls of one model turn are ONE group ("Using N tools", open
     while it runs, a click on the header folds it); a permission card or its log line between two
     calls of the same turn stays inside. Each call keeps its own expandable block. */
  const sameTurn = (a, b) => a.step === b.step;
  function groups(items) {
    const out = [];
    for (let i = 0; i < items.length; i++) {
      const it = items[i];
      if (it.kind !== "tool") { out.push({ it }); continue; }
      const g = { tools: [it], items: [it], key: String(it.id || "") + "@" + i };
      let j = i + 1;
      while (j < items.length) {
        const x = items[j];
        if (x.kind === "tool" && sameTurn(x, it)) { g.tools.push(x); g.items.push(x); j++; continue; }
        if (x.kind === "card" || x.kind === "permlog") {
          // the "Agent needs permission" notice (perm.rs asker) lands right after its card: same run
          const cardRun = y => y.kind === "card" || y.kind === "permlog" || y.kind === "notify";
          let k = j; while (k < items.length && cardRun(items[k])) k++;
          const runningTail = k === items.length && g.tools.some(t => !t.done);
          if ((k < items.length && items[k].kind === "tool" && sameTurn(items[k], it)) || runningTail) { for (; j < k; j++) g.items.push(items[j]); continue; }
        }
        break;
      }
      out.push(g); i = j - 1;
    }
    return out;
  }
  function secs(ms) {
    const v = Math.max(0, ms) / 1000;
    if (v >= 60) { const m = Math.floor(v / 60), r = Math.floor(v % 60); return m + ":" + String(r).padStart(2, "0"); }
    try { return new Intl.NumberFormat(I18 && I18.lang ? I18.lang() : undefined, { style: "unit", unit: "second", unitDisplay: "narrow", minimumFractionDigits: 1, maximumFractionDigits: 1 }).format(v); }
    catch (_) { return v.toFixed(1) + "s"; }
  }
  function toolGroup(s, g) {
    const run = g.tools.some(t => !t.done), bad = g.tools.filter(t => t.error).length;
    const d = el("div", "agc-tgroup" + (run ? " agc-tgrun" : "") + (bad ? " agc-tgerr" : ""));
    d.dataset.n = String(g.tools.length);
    const open = !s.shut.has(g.key) || g.items.some(x => x.kind === "card");   // a waiting card never hides in a folded group
    if (!open) d.classList.add("agc-tgshut");
    const hd = el("button", "agc-tghead"); hd.setAttribute("aria-expanded", open ? "true" : "false");
    hd.innerHTML = icon(open ? "chevron-down" : "chevron-right");
    hd.appendChild(el("span", "agc-tglabel", g.tools.length === 1 ? tr("agc-tools-one", "Using 1 tool") : tr("agc-tools-n", "Using { $n } tools", { n: String(g.tools.length) })));
    const meta = el("span", "agc-tgmeta");
    if (run) { meta.appendChild(el("span", "agc-spin")); meta.appendChild(el("span", "", tr("agc-tool-running", "running"))); }
    else if (bad) meta.textContent = tr("agc-tools-failed", "{ $n } failed", { n: String(bad) });
    else meta.textContent = tr("agc-tools-done", "done");
    hd.appendChild(meta);
    pressAct(hd, "tg:" + g.key, () => { if (s.shut.has(g.key)) s.shut.delete(g.key); else s.shut.add(g.key); paint(); });
    d.appendChild(hd);
    if (open) { const b = el("div", "agc-tgbody"); for (const it of g.items) b.appendChild(item(it)); d.appendChild(b); }
    return d;
  }

  /* agent-ux item 8: while a run streams — spinner, "Working", the elapsed time (ticking) and the
     streamed token count; a retry shows instead of "Working". */
  const kfmt = n => n >= 1000 ? (Math.round(n / 100) / 10) + "k" : String(n);
  function indText(s) {
    const parts = [s.retry || tr("agc-ind-working", "Working")];
    if (s.t0) parts.push(secs(Date.now() - s.t0));
    let t = parts.join(" ");
    if (s.tokens) t += " · " + tr("agc-ind-tokens", "↓ { $n } tokens", { n: kfmt(s.tokens) });
    return t;
  }
  function indicator(s) {
    const w = el("div", "agc-status agc-ind");
    w.appendChild(el("span", "agc-spin"));
    w.appendChild(el("span", "agc-indt", indText(s)));
    return w;
  }
  // the indicator's clock and the running tools' times tick without a repaint
  function tickInd() {
    if (view !== "chat" || !cur || !visible()) return;
    const s = st(cur), pane = byId("pane-agent"); if (!pane) return;
    const t = pane.querySelector(".agc-indt"); if (t && s.running) t.textContent = indText(s);
    for (const m of pane.querySelectorAll(".agc-tmeta[data-t0]")) m.textContent = tr("agc-tool-running-for", "running · { $text }", { text: secs(Date.now() - +m.dataset.t0) });
  }
  setInterval(() => { if (view === "chat" && cur && S.has(cur) && st(cur).running) tickInd(); }, 200);

  /* agent-ux items 5 + 6: the composer's toolbar — the model and the permission mode, each a
     popover above the composer; Send / Stop at the right. */
  const MODES = [
    ["ask", "shield-check", () => tr("agc-mode-ask", "Ask first"), () => tr("agc-mode-ask-desc", "Asks before changing a note; reading follows your Agent settings.")],
    ["edit", "zap", () => tr("agc-mode-auto", "Auto edit"), () => tr("agc-mode-auto-desc", "Edits notes on its own; anything outside its limits still asks.")],
    ["read", "eye", () => tr("agc-mode-read", "Read only"), () => tr("agc-mode-read-desc", "Can search and read, but never changes a note.")],
  ];
  const modeOf = m => MODES.find(x => x[0] === m) || MODES[0];
  function endpointName(id) {
    const e = cfg && Array.isArray(cfg.endpoints) ? cfg.endpoints.find(x => x.id === id) : null;
    return e ? String(e.name || "") : "";
  }
  function popover(kind, s) {
    const p = el("div", "agc-pop agc-pop-" + kind); p.setAttribute("role", "menu");
    p.appendChild(el("div", "agc-pophead", kind === "model" ? tr("agc-model-head", "Model") : tr("agc-mode-head", "Permission mode")));
    const opt = (key, on, l1, l2, ic, f) => {
      const o = el("button", "agc-popt" + (on ? " is-on" : "")); o.dataset.key = key; o.setAttribute("role", "menuitemradio"); o.setAttribute("aria-checked", on ? "true" : "false");
      if (ic) { const i = el("span", "agc-popic"); i.innerHTML = icon(ic); o.appendChild(i); }
      const t = el("span", "agc-poptxt"); t.appendChild(el("span", "agc-popl1", l1)); if (l2) t.appendChild(el("span", "agc-popl2", l2)); o.appendChild(t);
      const c = el("span", "agc-popck"); if (on) c.innerHTML = icon("check"); o.appendChild(c);
      pressAct(o, "pop:" + kind + ":" + key, f);
      p.appendChild(o);
    };
    if (kind === "model") {
      const curM = modelByName(s.model) || defModel();
      for (const m of models()) opt(m.id, !!(curM && curM.id === m.id), m.name, endpointName(m.endpoint), "", () => setModel(m.id));
    } else {
      for (const [k, ic, l, desc] of MODES) opt(k, s.mode === k, l(), desc(), ic, () => setMode(k));
    }
    return p;
  }
  function inputBox(s) {
    const f = el("div", "agc-foot");
    const ta = el("textarea", "agc-input"); ta.id = "agc-input"; ta.rows = 1; ta.spellcheck = true;
    ta.placeholder = s.items.length ? tr("agc-input-ph", "Ask the agent…") : tr("agc-input-ph-new", "Ask anything about your notes…");
    ta.value = s.draft || "";
    ta.oninput = () => { s.draft = ta.value; fitInput(ta); };
    ta.onkeydown = ev => { if (AC && AC.key(ev)) return; if (ev.key === "Enter" && !ev.shiftKey && !ev.isComposing) { ev.preventDefault(); s.draft = ""; send(); } };
    f.appendChild(ta);
    if (AC) AC.bind(ta, f, cur);
    if (pop) f.appendChild(popover(pop, s));
    const row = el("div", "agc-frow");
    const ms = models(), curM = modelByName(s.model) || defModel();
    const mb = el("button", "agc-mbtn"); mb.setAttribute("aria-label", tr("agc-model", "Model for this session"));   // no native tooltip: a click rebuilds the button under the pointer
    mb.setAttribute("aria-haspopup", "menu"); mb.setAttribute("aria-expanded", pop === "model" ? "true" : "false");
    mb.appendChild(el("span", "agc-mname", ms.length ? (curM ? curM.name : "") : tr("agc-no-models", "No models configured")));
    mb.insertAdjacentHTML("beforeend", icon("chevron-down"));
    mb.disabled = !ms.length;
    mb.onclick = ev => { ev.stopPropagation(); pop = pop === "model" ? "" : "model"; paint(); };
    row.appendChild(mb);
    const [mk, mic, ml] = modeOf(s.mode);
    const pb = el("button", "agc-modebtn agc-mode-" + mk); pb.setAttribute("aria-label", tr("agc-mode-head", "Permission mode")); pb.dataset.mode = mk;
    pb.setAttribute("aria-haspopup", "menu"); pb.setAttribute("aria-expanded", pop === "mode" ? "true" : "false");
    pb.innerHTML = icon(mic); pb.appendChild(el("span", "agc-modename", ml())); pb.insertAdjacentHTML("beforeend", icon("chevron-down"));
    pb.onclick = ev => { ev.stopPropagation(); pop = pop === "mode" ? "" : "mode"; paint(); };
    row.appendChild(pb);
    row.appendChild(el("span", "agc-fgap"));
    if (s.running) row.appendChild(btn("agc-stop", "square", tr("agc-stop", "Stop"), stop));
    else row.appendChild(btn("agc-send", "arrow-up", tr("agc-send", "Send"), send));
    f.appendChild(row);
    return f;
  }
  /* #648 mock: one line, grows with its text up to max-height (CSS). #712: only a text past max-height makes the
     box scrollable (.agc-over); its 18.85px line height rounds, so 1px of difference is not an overflow. */
  function fitInput(ta) {
    const top = ta.scrollTop, foot = ta.parentElement;
    foot.style.minHeight = foot.offsetHeight + "px";   // held while "auto" collapses the box: a log that got taller for a moment is clamped, which logMoved reads as the user scrolling up
    ta.style.height = "auto"; ta.style.height = ta.scrollHeight + "px";
    ta.classList.toggle("agc-over", ta.scrollHeight - ta.clientHeight > 1);
    foot.style.minHeight = "";
    ta.scrollTop = top;   // "auto" also resets the scroll of a long prompt
  }
  // #712: a narrower sidebar wraps the draft into more lines: fit again when the box WIDTH changes (also hidden -> shown)
  let inputW = -1;
  const inputRO = typeof ResizeObserver === "function" ? new ResizeObserver(() => {
    const ta = byId("agc-input"); if (!ta || ta.clientWidth === inputW) return;
    inputW = ta.clientWidth; if (inputW) fitInput(ta);
  }) : null;
  function watchInput(ta) { if (!inputRO) return; inputRO.disconnect(); inputW = ta.clientWidth; inputRO.observe(ta); }
  function focusInput() { const t = byId("agc-input"); if (t) t.focus({ preventScroll: true }); }

  function bubble(who, text, live, it) {
    const b = el("div", "agc-msg agc-" + who);
    if (who === "user") { b.textContent = text; return b; }
    const md = el("div", "agc-md markdown-rendered"); b.appendChild(md);
    // plain text first, the rendered markdown replaces it; a repaint starts from what was rendered (same height)
    if (it && typeof it.html === "string") { md.innerHTML = it.html; md.dataset.md = "1"; } else md.textContent = text;
    renderMd(md, text, live, it);
    return b;
  }
  let rq = 0;
  function renderMd(node, text, live, it) {
    const had = it ? it.html : undefined, seq = ++rq; node.dataset.seq = String(seq);
    inv("render", { content: String(text) }).then(html => {
      if (it) it.html = html;              // only ever what Rust rendered; asked again on each paint (a link may resolve by now)
      if (node.dataset.seq !== String(seq) || !node.isConnected || html === had) return;
      node.innerHTML = html;               // Rust render: raw HTML demoted to text, links are the app's own anchors
      node.dataset.md = "1";
      if (live) logPlace(node.closest(".agc-log")); else logPlaceSoon();
    }, () => {});
  }
  // a delta for the visible session: update the live bubble only (throttled markdown render)
  function liveDelta(s) {
    if (!liveNode || !liveNode.isConnected) return false;
    const md = liveNode.querySelector(".agc-md"); if (!md) return false;
    if (!md.dataset.md) md.textContent = s.live.text;
    if (!liveT) liveT = setTimeout(() => { liveT = 0; if (s.live !== null && liveNode && liveNode.isConnected) renderMd(md, s.live.text, true); }, 120);
    logPlace(liveNode.closest(".agc-log"));
    return true;
  }
  function item(it) {
    switch (it.kind) {
      case "user": return bubble("user", it.text);
      case "assistant": return bubble("assistant", it.text, false, it);
      case "tool": {
        const d = el("details", "agc-tool" + (it.error ? " agc-terr" : "") + (it.done ? "" : " agc-trun"));
        const sm = el("summary", "agc-tsum");
        sm.append(el("span", "agc-tst", it.done ? (it.error ? "✕" : "✓") : "…"), el("span", "agc-tname", " " + it.name));   // text stays "✓ name"; the mark is coloured (#648 mock)
        // the call's time: ticking while it runs (tickInd), its run time once done (live calls only)
        if (!it.done && it.t0) { const m = el("span", "agc-tmeta", tr("agc-tool-running-for", "running · { $text }", { text: secs(Date.now() - it.t0) })); m.dataset.t0 = String(it.t0); sm.appendChild(m); }
        else if (it.done && it.ms) sm.appendChild(el("span", "agc-tmeta", secs(it.ms)));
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
    row.append(b("agc-allow mod-cta", "agc-allow-once", "Allow once", "allow_once"), b("agc-decline", "agc-decline", "Decline", "decline"));
    // no grants (web_search): it asks every time, Rust refuses an "always" (perm.rs)
    if (c.grants && c.grants.length) row.append(b("agc-always", "agc-always-allow", "Always allow", "always_allow"));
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
  // the same for a popover option and a tool group's header (agent-ux): a named action runs on press+release
  // over the same name (any node carrying it, so a repaint in between does not eat it); a keyboard click
  // (detail 0) or a click the release did not handle runs it as well, never twice
  const actKey = ev => { const t = ev.type === "mousedown" ? ev.target : document.elementFromPoint(ev.clientX, ev.clientY); const a = t && t.closest ? t.closest("#pane-agent [data-act]") : null; return a ? a.dataset.act || "" : ""; };
  function pressAct(node, key, f) {
    node.dataset.act = key; ACTS.set(key, f);
    node.onclick = ev => { ev.stopPropagation(); if (ev.detail && Date.now() - actAt < 1000) return; f(); };
  }
  document.addEventListener("mousedown", ev => {
    downRow = rowAt(ev);
    downAct = ev.button === 0 ? actKey(ev) : "";
    // a press outside the open popover (and outside its button) closes it
    if (pop && view === "chat") {
      const t = ev.target;
      if (!(t && t.closest && t.closest("#pane-agent .agc-pop, #pane-agent .agc-mbtn, #pane-agent .agc-modebtn"))) { pop = ""; const n = document.querySelector("#pane-agent .agc-pop"); if (n) n.remove(); census(); }   // no repaint: the press goes on to its target
    }
  }, true);
  document.addEventListener("keydown", ev => {
    if (ev.key === "Escape" && byId("agc-dlg")) { ev.stopPropagation(); ev.preventDefault(); confirmDel = ""; closeDlg(); if (view === "list") paintList(); census(); }
    else if (ev.key === "Escape" && pop && view === "chat" && visible()) { ev.stopPropagation(); pop = ""; paint(); }
  }, true);
  document.addEventListener("mouseup", ev => {
    const p = downRow; downRow = "";
    if (p && rowAt(ev) === p) openSession(p);
    const k = downAct; downAct = "";
    if (k && ev.button === 0 && actKey(ev) === k && ACTS.has(k)) { actAt = Date.now(); ACTS.get(k)(); }
  }, true);

  // a link in the chat log never navigates the webview: a wiki link opens its note, nothing else follows
  document.addEventListener("click", ev => {
    const a = ev.target && ev.target.closest ? ev.target.closest("#pane-agent a") : null;
    if (!a) return;
    ev.preventDefault();
    const n = a.dataset && a.dataset.note;
    if (n && !a.classList.contains("wiki-unresolved") && typeof openInTab === "function") openInTab(n.replace(/\.md$/i, "")).catch(() => {});
  }, true);

  /* ---------- census: [agc:<on>|<view>|n<rows>|r<running>|w<waiting>|u<unread>|c<cards>|m<msgs>|p<mode>|<model>] ---------- */
  /*#census-fn*/
  function tok() {
    if (!enabled && !byId("stab-agent")) return "";
    const all = [...S.values()];
    const s = cur ? S.get(cur) : null;
    const cards = s ? s.items.filter(i => i.kind === "card").length : 0;
    const msgs = s ? s.items.filter(i => i.kind === "user" || i.kind === "assistant").length : 0;
    return " [agc:" + (enabled ? 1 : 0) + "|" + (visible() ? view : "-") + "|n" + list.length + "|r" + all.filter(x => x.running).length +
      "|w" + all.filter(x => x.waiting).length + "|u" + all.filter(x => x.unread).length + "|c" + cards + "|m" + msgs + "|p" + (s ? s.mode : "") + "|" + (s ? encodeURIComponent(s.model || "") : "") + "]";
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
    refresh, show, tok, wsState, wsRestore,
    cfg: () => cfg, enabled: () => enabled,
  }), writable: false, configurable: false });
})();
