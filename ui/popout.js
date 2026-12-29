// SPDX-License-Identifier: GPL-3.0-or-later
/* #763 pop-out windows.

   A pop-out is an empty about:blank window made by THIS page's window.open, so it shares this page's JS
   context (stock works the same way). It is only another document that holds panes: its split tree is a
   root next to state.root (main.js roots()), its groups are part of groups(), its editors are the same
   kind of CM6 view, and every save goes through the same per-group queue. So there is one writer, and a
   note open in two windows follows through EdSync exactly like two split panes.

   The backend opens a window only against a one-shot grant (src-tauri/src/popout.rs), and a pop-out
   cannot call the backend. */
const Popout = {
  wins: new Map(),                                 // window label -> { label, win, host, root, last: its focused group }
  mainLast: null,                                  // the main window's last focused group
  busy: false,

  /* the document of a pop-out: the app page's stylesheets, <html> attributes and <body> class. Copied
     again when they change (theme switch, snippet, plugin style). */
  css() { return [...document.head.querySelectorAll('link[rel="stylesheet"], style')]; },
  dress(doc) {
    const H = document.documentElement;
    for (const a of [...doc.documentElement.attributes]) if (!H.hasAttribute(a.name)) doc.documentElement.removeAttribute(a.name);
    for (const a of H.attributes) if (doc.documentElement.getAttribute(a.name) !== a.value) doc.documentElement.setAttribute(a.name, a.value);
    doc.body.className = document.body.className + " is-popout-window";
    const b = document.body.getAttribute("style");
    if (b) doc.body.setAttribute("style", b); else doc.body.removeAttribute("style");
    // same list, same text -> the nodes stay (a new <link> would flash unstyled); else only what differs is replaced
    const src = Popout.css(), have = [...doc.head.querySelectorAll("[data-pop]")];
    src.forEach((n, i) => {
      const key = n.nodeName === "LINK" ? n.href : n.textContent;
      if (have[i] && have[i]._k === key) return;
      let c;
      if (n.nodeName === "LINK") { c = doc.createElement("link"); c.rel = "stylesheet"; c.href = n.href; }
      else { c = doc.createElement("style"); c.textContent = key; }
      c.dataset.pop = ""; c._k = key;
      if (have[i]) have[i].replaceWith(c); else doc.head.append(c);
    });
    have.slice(src.length).forEach(n => n.remove());
  },
  watch: null,
  watchOn() {
    if (Popout.watch) return;
    let due = false;
    const again = () => { if (due) return; due = true; requestAnimationFrame(() => { due = false; for (const r of Popout.wins.values()) if (!r.win.closed) Popout.dress(r.win.document); }); };
    Popout.watch = new MutationObserver(again);
    Popout.watch.observe(document.head, { childList: true, subtree: true, characterData: true });
    Popout.watch.observe(document.documentElement, { attributes: true });
    Popout.watch.observe(document.body, { attributes: true, attributeFilter: ["class", "style"] });
  },

  of: g => Popout.wins.get(g.pop),                 // the window record of a group
  roots() { return [...Popout.wins.values()].map(r => r.root); },
  titles() { for (const r of Popout.wins.values()) if (!r.win.closed) Popout.title(r); },
  title(r) {
    const g = leaves(r.root).includes(r.last) ? r.last : leaves(r.root)[0], t = g && g.active >= 0 ? g.tabs[g.active] : null;
    const s = (t ? titleOf(t.name) : "New tab") + " - " + vaultName(vaultPath) + " - Opensidian";
    if (r.win.document.title !== s) r.win.document.title = s;
  },

  /* a new window holding ONE empty pane; -> its record, or null (said why). The caller fills the pane. */
  async make() {
    let label;
    try { label = await inv("popout_arm"); } catch (e) { say("Could not open a new window: " + errStr(e), "popout"); return null; }
    const win = window.open("about:blank", "_blank");
    if (!win) { say("Could not open a new window", "popout"); return null; }
    const doc = win.document, g = mkGroup(), host = doc.createElement("div");
    g.pop = label;
    const r = { label, win, host, last: g, root: { dir: "row", children: [g], fractions: [1] } };
    host.id = "main";                              // style.css lays out #main > .split > .pane
    Popout.dress(doc);
    host.append(layoutEl(r.root)); doc.body.append(host);
    Popout.wins.set(label, r);
    win.addEventListener("focus", () => { if (!r.closing) focusGroup(leaves(r.root).includes(r.last) ? r.last : leaves(r.root)[0]); });
    win.addEventListener("keydown", e => Popout.key(r, e));
    doc.addEventListener("contextmenu", e => e.preventDefault());   // our menus live in the main document
    Popout.watchOn();
    return r;
  },

  /* g's tab i in a window of its own. move: the tab leaves g (its view, undo history and unsaved text go
     with it); else a second tab of the same note, as Split right makes one. */
  async open(g, i, move) {
    const t = g.tabs[i];
    if (Popout.busy || !t || t.kind) return false;
    Popout.busy = true;
    try {
      if (i === g.active) await flushSave(g);
      const r = await Popout.make();
      if (!r) return false;
      const ng = r.last;
      if (move) Popout.take(g, t);
      ng.tabs.push(move ? t : Object.assign(mkTab(t.name), { src: !!t.src, mode: t.mode }));
      ng.active = 0;
      await loadActive(ng);                        // first: a moved view leaves g before g paints its next tab
      if (move) await Popout.settle(g);
      focusGroup(ng); Popout.title(r);
      return true;
    } finally { Popout.busy = false; }
  },

  /* a tab leaves its group; settle() afterwards paints what is left, or lets the empty pane go */
  take(g, t) {
    const i = g.tabs.indexOf(t);
    g.tabs.splice(i, 1);
    if (g.active >= g.tabs.length) g.active = g.tabs.length - 1; else if (i < g.active) g.active--;
  },
  settle(g) { return g.tabs.length || lonePane(g) ? loadActive(g) : collapseGroup(g, "popout"); },

  key(r, e) {
    if (e.defaultPrevented) return;
    const g = r.last;
    if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "w") {
      e.preventDefault();
      if (g.active >= 0) closeTab(g, g.active); else closeEmptyLeaf(g);
    }
  },

  /* does tab t hold text its file does not have? The shown tab's buffer, or a background tab's own view */
  dirty(g, t) {
    if (t.kind || t.base === undefined) return false;
    if (g.tabs[g.active] === t) return bufDirty(g);
    return !!(t.view && t.view.loaded && t.view.cm && EdSync.lf(t.view.cm.state.doc.toString()) !== EdSync.lf(t.base));
  },

  /* the window is asked to close (its frame, the last tab): save every pane, then let it go. Text that did
     not reach the disk is never dropped with the window: its tab moves into the main window. */
  async close(label) {
    const r = Popout.wins.get(label);
    if (!r) { inv("popout_close", { label }).catch(() => {}); return; }
    if (r.closing) return;
    r.closing = true;
    const keep = [];
    for (const g of leaves(r.root)) {
      try { await flushSave(g); await (g.saveQ || Promise.resolve()); } catch (e) { console.error("[popout] save:", e); }
      for (const t of g.tabs.slice()) if (Popout.dirty(g, t)) { keep.push(t); Popout.take(g, t); }
    }
    if (keep.length) {
      const mg = leaves(state.root)[0];
      for (const t of keep) if (t.view && !t.view.loaded) { t.view.lp.remove(); t.view.editor.remove(); t.view.preview.remove(); t.view = null; }   // never read: the main window reads the file again
      await flushSave(mg);
      mg.tabs.push(...keep); mg.active = mg.tabs.length - 1;
      await loadActive(mg);
      say("The window closed before “" + titleOf(keep[0].name) + "” was saved. It is open here now.", "popout");
    }
    Popout.drop(r);
    inv("popout_close", { label }).catch(e => console.error("[popout] close:", e));
  },

  /* the window leaves the model (its tabs are saved or moved out by now) */
  drop(r) {
    const gs = leaves(r.root);
    Popout.wins.delete(r.label);
    for (const g of gs) {
      clearTimeout(g.saveT); g.saveT = null;
      if (g.sim) cancelAnimationFrame(g.sim);      // a graph's machinery, as collapseGroup retires it
      g.simGen = 0; if (g.gwRelease) g.gwRelease();
      if (g.dprOff) g.dprOff();
      for (const t of g.tabs) { if (!t.kind) ucPush(t.name, null, "user-close"); unlinkTab(g, t, true); if (t.view && t.view.cm) t.view.cm.destroy(); t.view = null; }
      g.tabs = []; g.active = -1; g.pane.remove();
    }
    if (state && gs.includes(state.focused)) { state.focused = null; const m = leaves(state.root); focusGroup(m.includes(Popout.mainLast) ? Popout.mainLast : m[0]); }
    if (!Popout.wins.size && Popout.watch) { Popout.watch.disconnect(); Popout.watch = null; }
    updateTitle();
  },

  init() { TAURI.event.listen("popout-close", e => Popout.close(String(e.payload))); },
};
