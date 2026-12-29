// SPDX-License-Identifier: GPL-3.0-or-later
/* #763 pop-out windows, phase 1 (prototype; off unless the app was started with OPENSIDIAN_POPOUT=1).

   A pop-out is an empty about:blank window made by THIS page's window.open, so it shares this page's JS
   context (stock works the same way). It is only another document that holds a pane: the pane's group
   stays in the one model (popG, part of groups()), its editors are the same kind of CM6 view, and every
   save goes through the same per-group queue. So there is one writer, and a note open in both windows
   follows through EdSync exactly like two split panes.

   The backend opens a window only against a one-shot grant (src-tauri/src/popout.rs), and a pop-out
   cannot call the backend. Phase 1 holds ONE pane with one note tab and has no menus, tooltips or modals of its own:
   those still belong to the main document. */
let popG = [];                                     // the groups living in pop-outs (main.js groups() appends them)
const Popout = {
  on: false,
  wins: new Map(),                                 // window label -> { label, win, g, off }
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

  title(r) {
    const t = r.g.active >= 0 ? r.g.tabs[r.g.active] : null;
    const s = (t ? titleOf(t.name) : "New tab") + " - " + vaultName(vaultPath) + " - Opensidian";
    if (r.win.document.title !== s) r.win.document.title = s;
  },

  /* g's tab i in a window of its own. move: the tab leaves g (its view, undo history and unsaved text go
     with it); else a second tab of the same note, as Split right makes one. */
  async open(g, i, move) {
    const t = g.tabs[i];
    if (!Popout.on || Popout.busy || !t || t.kind) return false;
    Popout.busy = true;
    try {
      if (i === g.active) await flushSave(g);
      let label;
      try { label = await inv("popout_arm"); } catch (e) { say("Could not open a new window: " + errStr(e), "popout"); return false; }
      const win = window.open("about:blank", "_blank");
      if (!win) { say("Could not open a new window", "popout"); return false; }
      const doc = win.document, ng = mkGroup(), host = doc.createElement("div");
      host.id = "main";                            // style.css lays out #main > .pane
      Popout.dress(doc);
      ng.pop = label;
      host.append(ng.pane); doc.body.append(host);
      const r = { label, win, g: ng };
      Popout.wins.set(label, r); popG.push(ng);
      win.addEventListener("focus", () => { if (popG.includes(ng)) focusGroup(ng); });
      win.addEventListener("keydown", e => Popout.key(r, e));
      doc.addEventListener("contextmenu", e => e.preventDefault());   // our menus live in the main document
      Popout.watchOn();
      if (move) {
        g.tabs.splice(g.tabs.indexOf(t), 1);
        if (g.active >= g.tabs.length) g.active = g.tabs.length - 1; else if (i < g.active) g.active--;
        ng.tabs.push(t);
      } else ng.tabs.push(Object.assign(mkTab(t.name), { src: !!t.src, mode: t.mode }));
      ng.active = 0;
      await loadActive(ng);                        // first: a moved view leaves g before g paints its next tab
      if (move) { if (!g.tabs.length && !g.pop) await collapseGroup(g, "popout"); else await loadActive(g); }
      focusGroup(ng); Popout.title(r);
      return true;
    } finally { Popout.busy = false; }
  },

  key(r, e) {
    if (e.defaultPrevented) return;
    if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "w") { e.preventDefault(); Popout.close(r.label); }
  },

  /* the window is asked to close (its frame, Ctrl+W, the last tab): save, then let it go. Text that did
     not reach the disk is never dropped with the window: its tab moves into the main window. */
  async close(label) {
    const r = Popout.wins.get(label);
    if (!r) { inv("popout_close", { label }).catch(() => {}); return; }
    if (r.closing) return;
    r.closing = true;
    const g = r.g;
    let saved = false;
    try { await flushSave(g); await (g.saveQ || Promise.resolve()); saved = !bufDirty(g); } catch (e) { console.error("[popout] save:", e); }
    const mg = leaves(state.root)[0];
    if (!saved && g.tabs.length) {
      const keep = g.tabs.splice(0);
      for (const t of keep) if (t.view && !t.view.loaded) { t.view.lp.remove(); t.view.editor.remove(); t.view.preview.remove(); t.view = null; }   // never read: the main window reads the file again
      g.active = -1;
      mg.tabs.push(...keep); mg.active = mg.tabs.length - 1;
      await loadActive(mg);
      say("The window closed before “" + titleOf(keep[0].name) + "” was saved. It is open here now.", "popout");
    }
    Popout.drop(g);
    inv("popout_close", { label }).catch(e => console.error("[popout] close:", e));
  },

  /* the pane leaves the model (its tabs are closed, saved or moved out by now) */
  drop(g) {
    const r = Popout.wins.get(g.pop);
    popG = popG.filter(x => x !== g);
    if (r) Popout.wins.delete(g.pop);
    clearTimeout(g.saveT); g.saveT = null;
    for (const t of g.tabs) { ucPush(t.name, null, "user-close"); unlinkTab(g, t, true); if (t.view && t.view.cm) t.view.cm.destroy(); t.view = null; }
    g.tabs = []; g.active = -1; g.pane.remove();
    if (state && state.focused === g) { state.focused = null; focusGroup(leaves(state.root)[0]); }
    if (!popG.length && Popout.watch) { Popout.watch.disconnect(); Popout.watch = null; }
    updateTitle();
  },

  init() {
    inv("popout_on").then(on => {
      Popout.on = on === true;
      if (Popout.on) TAURI.event.listen("popout-close", e => Popout.close(String(e.payload)));
    }).catch(() => {});
  },
};
