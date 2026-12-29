// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* #718: the page's side of the agent tools that need the window (src-tauri/src/mcp/uiask.rs).
   Rust emits "agent:intent" {kind, ask}; the answer goes back once through agent_ui_answer with that
   id. A fixed switch over typed kinds: nothing from the event is ever evaluated or put into the DOM.
     kind "state"   what is open: the focused pane's active tab, every tab, the editor selection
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

  async function run(ev) {
    if (ev.kind === "state") return workspaceState();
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

  Object.defineProperty(window, "__osAgentUi", { value: Object.freeze({ workspaceState }), writable: false, configurable: false });
})();
