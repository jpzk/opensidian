// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* #718, #719: the page's side of the agent tools that need the window (src-tauri/src/mcp/uiask.rs).
   Rust emits "agent:intent" {kind, ask}; the answer goes back once through agent_ui_answer with that
   id. A fixed switch over typed kinds: nothing from the event is ever evaluated or put into the DOM.
     kind "state"   what is open: the focused pane's active tab, every tab, the editor selection
     kind "show"    open a note / canvas / search / graph (#719), answered once it is on screen
   "Open" is the MAIN area (state / groups() / fg(), main.js). The Agent chat is a sidebar pane, so
   typing in its composer does not change which note is active.
   Paths go out as vault paths WITH extension (a tab holds a note's name without ".md"), because that
   is what the agent's other tools take. Rust checks every path and applies the folder policy.
   Offsets are code points (as note_read counts), not JavaScript's UTF-16 units. */
(() => {
  "use strict";
  const T = window.__TAURI__;   // captured at load: plugins/loader.js deletes window.__TAURI__ before any plugin runs
  if (!T || !T.core || !T.event) return;
  const inv = (c, a) => T.core.invoke(c, a);
  const SEL_MAX = 4000, SNIP = 80, TABS_MAX = 200;
  const cps = s => { let n = 0; for (const _ of s) n++; return n; };   // code points of s

  /* the canvas object of a canvas tab, or null */
  function boardOf(t) {
    try {
      const l = PLG.app.workspace.getLeavesOfType("canvas").find(x => x && x._t === t);
      return l && l.view && l.view.canvas || null;
    } catch (_) { return null; }
  }
  /* one tab -> {view, path?, mode?}. A tab without a file has no path; a local graph names its centre
     note as path, never in a title, so an excluded note stays hidden by the same rule. */
  function tabInfo(t) {
    if (t.kind === "gg") return { view: "graph" };
    if (t.kind === "lg") return { view: "local_graph", path: t.center + ".md" };
    if (t.kind) {
      const n = pvNoteName(t), p = n ? n + ".md" : fileTabPath(t), o = { view: String(t.utype || t.kind) };
      if (p) o.path = p;
      return o;
    }
    return { view: "note", path: t.name + ".md", mode: t.mode };
  }
  function selection(g, path) {
    const cm = Ed.cm(g);
    if (!cm) return null;
    const d = cm.state.doc, s = cm.state.selection.main;
    if (s.empty) return null;
    const from = cps(d.sliceString(0, s.from)), n = cps(d.sliceString(s.from, s.to));
    return {
      path, from, to: from + n, line_from: d.lineAt(s.from).number, line_to: d.lineAt(s.to).number,
      text: d.sliceString(s.from, Math.min(s.to, s.from + SEL_MAX)), truncated: s.to - s.from > SEL_MAX,
      before: d.sliceString(Math.max(0, s.from - SNIP), s.from), after: d.sliceString(s.to, s.to + SNIP),
    };
  }
  function workspaceState() {
    const tabs = [];
    for (const g of groups()) for (const t of g.tabs) {
      if (tabs.length < TABS_MAX) tabs.push(Object.assign(tabInfo(t), { visible: t === g.tabs[g.active] }));
    }
    const g = state && fg(), t = g && g.active >= 0 ? g.tabs[g.active] : null;
    if (!t) return { active: null, tabs, selection: null };
    const active = tabInfo(t);
    let sel = null;
    if (!t.kind) {
      active.unsaved = bufDirty(g);
      const c = typeof CMT !== "undefined" && CMT.active(t.name);   // #781: the comment the user is at
      if (c) active.comment_id = c;
      if (t.mode !== "reading") sel = selection(g, active.path);
    }
    const c = t.utype === "canvas" ? boardOf(t) : null;
    if (c) {
      const r = c.wrapperEl.getBoundingClientRect(), z = c.zoom || 1;
      active.viewport = { x: -c.tx / z, y: -c.ty / z, w: r.width / z, h: r.height / z, zoom: z };
      active.selected_ids = [...c.selection].map(n => String(n.id)).slice(0, TABS_MAX);
    }
    return { active, tabs, selection: sel };
  }

  /* ---- kind "show" (#719) ----
     Opens what the agent asked for the way the user's own click would (rowOpen, openCanvas, cmdGlobalGraph,
     splitWith), and answers shown:true only after checking that the pane really shows it. A note that is already
     open is brought forward instead of opened again. A range is scrolled to and marked like a search hit; the caret
     and the selection stay where they are. While the user types in a note, the tab under them is not switched: the
     show waits for a pause, then gives up with a reason the agent can read. */
  const TYPING_MS = 1500, TYPING_WAIT_MS = 4000;
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  let typedAt = 0;
  document.addEventListener("keydown", e => {
    const el = e.target;
    if (el && el.closest && el.closest("#main .cm-editor")) typedAt = Date.now();
  }, true);
  const no = reason => ({ shown: false, reason });
  const YES = { shown: true };
  const activeTab = () => { const g = state && fg(); return g && g.active >= 0 ? g.tabs[g.active] : null; };

  /* bring a tab that already shows it to the front; the focused pane is looked at first */
  async function front(is) {
    const f = fg();
    for (const g of [f, ...groups().filter(x => x !== f)]) {
      const at = g.active >= 0 && is(g.tabs[g.active]) ? g.active : g.tabs.findIndex(is);
      if (at < 0) continue;
      focusGroup(g);
      await switchTab(g, at);
      return true;
    }
    return false;
  }
  /* code point offset -> UTF-16 offset in s, clamped to its end */
  function u16(s, n) { let i = 0; for (const c of s) { if (n-- <= 0) break; i += c.length; } return i; }
  async function mark(g, t, from, to) {
    const text = g.editor.value, a = u16(text, from), b = to == null ? a : u16(text, to);
    if (t.mode === "reading") return scJump(g, [{ note: t.name, offset: a, len: b - a }]);   // reading view: scrolls and flashes the block, no caret
    scSet(g, [{ off: a, len: b - a }]);
    Ed.revealPos(Ed.cm(g), a, "center");
  }
  async function showNote(it) {
    const name = String(it.path).replace(/\.md$/i, "");
    const is = t => (t.kind ? pvNoteName(t) : t.name) === name;   // a drawing note shows in its own view
    if (it.split && splitOk()) await splitWith(fg(), "row", mkTab(name));
    else if (!await front(is)) await rowOpen(name);
    const t = activeTab();
    if (!t || !is(t)) return no("the note did not open");
    const from = it.from != null ? it.from : it.to != null ? 0 : null;
    if (from != null && !t.kind) await mark(fg(), t, from, it.to);
    return YES;
  }
  async function showCanvas(it) {
    const is = t => cvTabPath(t) === it.path;
    if (it.split || !await front(is)) {
      if (!await openCanvas(it.path, it.split && splitOk() ? "split" : "here")) return no("the Canvas core plugin is off");
    }
    const t = activeTab();
    if (!t || !is(t)) return no("the canvas did not open");
    const c = boardOf(t), ids = new Set(Array.isArray(it.node_ids) ? it.node_ids : []);
    if (!c || !ids.size) return YES;
    for (let i = 0; i < 20 && !c.fitted; i++) await sleep(50);   // the board's own zoom-to-fit comes first
    const box = [...c.nodes.values()].filter(n => ids.has(n.id)).map(n => n.data);
    if (!box.length) return YES;
    const x = Math.min(...box.map(d => d.x)), y = Math.min(...box.map(d => d.y));
    const width = Math.max(...box.map(d => d.x + d.width)) - x, height = Math.max(...box.map(d => d.y + d.height)) - y;
    CanvasNav.jumpTo(c, { data: { x, y, width, height } });
    return YES;
  }
  async function showSearch(it) {
    if (!sideOpen) cmdToggleSide();
    setPane("search");
    const i = document.getElementById("sinput");
    i.value = String(it.query);
    i.dispatchEvent(new Event("input"));   // the field's own handler: debounce, clear button, results
    return YES;
  }
  async function showGraph() {
    await cmdGlobalGraph();
    const t = activeTab();
    return t && t.kind === "gg" ? YES : no("the graph did not open");
  }
  async function showLocal(it) {
    const center = String(it.path).replace(/\.md$/i, ""), is = t => t.kind === "lg" && t.center === center;
    if (!await front(is))   // an unlinked local graph, as "Split right" makes one: the tab the user has stays
      await splitWith(fg(), "row", { kind: "lg", name: "Graph of " + center.split("/").pop(), center, depth: 1, inc: true, out: true, mode: "source", hist: [], hpos: 0 });
    const t = activeTab();
    return t && is(t) ? YES : no("the local graph did not open");
  }
  const SHOW = { note: showNote, canvas: showCanvas, search: showSearch, graph: showGraph, local_graph: showLocal };
  async function show(it) {
    if (!state) return no("no vault is open in the window");
    if (!it || !Object.prototype.hasOwnProperty.call(SHOW, it.view)) return no("unknown view");
    for (const t0 = Date.now(); Date.now() - typedAt < TYPING_MS;) {
      if (Date.now() - t0 > TYPING_WAIT_MS) return no("the user is typing; try again later or leave it");
      await sleep(200);
    }
    return SHOW[it.view](it);
  }
  let queue = Promise.resolve();   // one show at a time: two opens at once would race for the same tab
  const enqueue = it => { const p = queue.then(() => show(it)); queue = p.catch(() => {}); return p; };

  async function run(ev) {
    if (ev.kind === "state") return workspaceState();
    if (ev.kind === "show") return enqueue(ev.intent).catch(err => { console.error("[agentui] show:", err); return no("the window could not show it"); });
    return null;
  }
  try {
    T.event.listen("agent:intent", async e => {
      const ev = e && e.payload;
      if (!ev || typeof ev.ask !== "string") return;
      let value = null;
      try { value = await run(ev); } catch (err) { console.error("[agentui]", err); }
      if (value) inv("agent_ui_answer", { id: ev.ask, value }).catch(() => {});
    });
  } catch (_) {}

  Object.defineProperty(window, "__osAgentUi", { value: Object.freeze({ workspaceState, show: enqueue }), writable: false, configurable: false });
})();
