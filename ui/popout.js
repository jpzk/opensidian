// SPDX-License-Identifier: GPL-3.0-or-later
/* #763 pop-out windows.

   A pop-out is an empty about:blank window made by THIS page's window.open, so it shares this page's JS
   context (stock works the same way). It is only another document that holds panes: its split tree is a
   root next to state.root (main.js roots()), its groups are part of groups(), its editors are the same
   kind of CM6 view, and every save goes through the same per-group queue. So there is one writer, and a
   note open in two windows is ONE text (EdSync live sync), exactly like two split panes.

   The backend opens a window only against a one-shot grant (src-tauri/src/popout.rs), and a pop-out
   cannot call the backend. */
const Popout = {
  wins: new Map(),                                 // window label -> { label, win, host, root, last: its focused group }
  mainLast: null,                                  // the main window's last focused group
  still: null,                                     // { g, main, tab, name }: the user came back from pop-out pane g to the main window and has used no pane there yet
  /* stock 1.15.0, measured: a click into the sidebar does not change the active note. So the explorer row of the note
     the pop-out was left on is the row of the ACTIVE note, and a click on it opens nothing. Any use of a main pane ends it. */
  stillOn(name) {
    const s = Popout.still, t = s && s.g.tabs[s.g.active], m = s && s.main.tabs[s.main.active];
    return !!t && !t.kind && t.name === name && fg() === s.main && m === s.tab && (m ? m.name : null) === s.name;
  },
  busy: false,

  /* the document of a pop-out: the app page's stylesheets, <html> attributes and <body> class. Copied
     again when they change (theme switch, snippet, plugin style). */
  css() { return [...document.head.querySelectorAll('link[rel="stylesheet"], style')]; },
  dress(r) {
    const doc = r.win.document, H = document.documentElement, D = doc.documentElement;
    for (const a of [...D.attributes]) if (!H.hasAttribute(a.name)) D.removeAttribute(a.name);
    // what the frame looks like is this window's own state, not the main window's (main.js wcPaint, wrzPaint)
    const cls = new Set(H.classList), own = (c, on) => (on ? cls.add(c) : cls.delete(c));
    own("os-wcomp", OS_LINUX && r.st.comp); own("os-wround", wcRound(r.st)); own("wf-nogrip", r.st.max || r.st.full);
    for (const a of H.attributes) { const v = a.name === "class" ? [...cls].join(" ") : a.value; if (D.getAttribute(a.name) !== v) D.setAttribute(a.name, v); }
    doc.body.className = document.body.className + " is-popout-window";
    doc.body.classList.toggle("window-focused", doc.hasFocus());   // each window has its own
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
    // a sheet made by code belongs to the document that made it (the colours of ui/comments.js): same text, a sheet of this window
    const made = [...(document.adoptedStyleSheets || [])].map(s => [...s.cssRules].map(x => x.cssText).join("\n"));
    if ((doc._made || "") !== made.join("\n\n")) {
      doc._made = made.join("\n\n");
      doc.adoptedStyleSheets = made.map(t => { const s = new r.win.CSSStyleSheet(); s.replaceSync(t); return s; });
    }
  },
  redress() { for (const r of Popout.wins.values()) if (!r.win.closed) Popout.dress(r); },
  watch: null,
  watchOn() {
    if (Popout.watch) return;
    let due = false;
    const again = () => { if (due) return; due = true; requestAnimationFrame(() => { due = false; Popout.redress(); }); };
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
    const s = (t ? titleOf(t.name) : I18N.m("New tab")) + " - " + vaultName(vaultPath) + " - Opensidian";
    if (r.win.document.title !== s) r.win.document.title = s;
  },

  /* the frame: as in the main window it is ours (main.js R33). The buttons and the grips are copies of
     index.html's, the gestures are main.js wfBegin with this window's label. */
  frame(r, box) {
    const doc = r.win.document, b = doc.importNode($("wframe"), true), z = doc.importNode($("wrz"), true);
    b.querySelector("#wf-min").onclick = () => wfPop(r.label, "min").catch(noteErr);
    b.querySelector("#wf-max").onclick = () => wfToggleMax(r.label);
    b.querySelector("#wf-close").onclick = () => Popout.close(r.label);
    box.append(b);
    doc.documentElement.append(z);                 // outside body: a rounded corner clips body, and the grips with it
    for (const i of z.querySelectorAll("i")) i.addEventListener("pointerdown", ev => wfBegin(i.dataset.d, ev, i, r.label));
    const on = (t, f) => r.win.addEventListener(t, f, true);
    on("pointerdown", ev => { if (wfDragRegion(ev.target)) wfBegin("move", ev, ev.target, r.label); });
    on("pointermove", wfDrag); on("pointerup", wfEnd); on("pointercancel", wfEnd);
    const soon = () => { clearTimeout(r.t1); r.t1 = setTimeout(() => Popout.state(r), 120); clearTimeout(r.t2); r.t2 = setTimeout(() => Popout.state(r), 1000); };   // as main.js wcSoon
    r.soon = soon;
    r.win.addEventListener("resize", soon); r.win.addEventListener("focus", soon);
  },
  /* maximized, fullscreen, tiled, composited: asked of the backend, like the main window's wcApply */
  async state(r) {
    if (OS_MAC || r.win.closed || !Popout.wins.has(r.label)) return;
    const n = r.stN = (r.stN || 0) + 1;
    let s; try { s = await wfPop(r.label, "rect"); } catch (_) { return; }
    if (n !== r.stN || r.win.closed) return;
    r.st = { max: !!s.max, full: !!s.full, tiled: !!s.tiled, comp: !!s.comp };
    r.rect = s;
    const o = r.norm || {};
    if (!s.max && !s.full && !s.tiled && (o.x !== s.x || o.y !== s.y || o.w !== s.w || o.h !== s.h)) { r.norm = { x: s.x, y: s.y, w: s.w, h: s.h }; wsTouch(); }   // what workspace.json keeps
    Popout.dress(r);
  },
  /* its own zoom level (in | out | reset, or set: x), kept in workspace.json like stock */
  async zoom(win, action, x) {
    const r = [...Popout.wins.values()].find(q => q.win === win);
    if (!r) return;
    try { r.zoom = (await wfPop(r.label, "zoom", { dir: action, x: x === undefined ? r.zoom : x })).level; } catch (e) { noteErr(e); return; }
    wsTouch(); if (r.soon) r.soon();
  },
  states() { for (const r of Popout.wins.values()) Popout.state(r); },
  fixed(label) { const r = Popout.wins.get(label); return !!r && (r.st.max || r.st.full); },   // no edge to drag

  /* after every layout change (main.js placeRToggle): which strips touch the top edge, and which one lies
     under the window buttons (or, on macOS, under the traffic lights) */
  chrome() {
    for (const r of Popout.wins.values()) {
      if (r.win.closed) continue;
      markTop(r.root, true);
      const host = topRight(r.root).pane.querySelector(".tabbar"), left = topLeft(r.root).pane.querySelector(".tabbar");
      for (const el of r.host.querySelectorAll(".wfinset")) if (el !== host) el.classList.remove("wfinset");
      host.classList.add("wfinset");
      if (!OS_MAC) continue;
      for (const el of r.host.querySelectorAll(".tlinset")) if (el !== left) { el.classList.remove("tlinset"); el.style.removeProperty("--tl-pad"); }
      left.classList.add("tlinset");
      left.style.setProperty("--tl-pad", Math.max(0, Math.round((parseFloat(r.win.getComputedStyle(r.win.document.documentElement).getPropertyValue("--os-tl-w")) || 78) - left.getBoundingClientRect().left)) + "px");
    }
  },

  /* the tab list of a strip (stock has it in a pop-out): Close all, then every tab of the pane, the shown one checked */
  listBtn(g) {
    const doc = g.pane.ownerDocument, b = doc.createElement("button");
    b.className = "tablistbtn"; b.type = "button";
    b.title = I18N.m("Tab list"); b.setAttribute("aria-label", b.title);
    b.innerHTML = lucideSvg("chevron-down");
    b.onmousedown = e => e.stopPropagation();      // the document mousedown closes menus; this button opens one
    b.onclick = () => {
      if (menuEl && menuEl.dataset.tablist === String(g.id)) { closeMenu(); return; }
      closeMenu();
      const m = OMenu.shell(), q = b.getBoundingClientRect();
      if (g.tabs.length) { m.item({ title: I18N.m("Close all"), icon: "close", fn: () => { closeMenu(); closeAllTabs(g); } }); m.sep(); }
      else m.item({ title: I18N.m("New tab"), fn: () => { closeMenu(); focusGroup(g); }, chk: true });
      g.tabs.forEach((t, i) => m.item({ title: OMenu.clip(t.name.split("/").pop(), 60), tip: t.name, chk: i === g.active, fn: () => { closeMenu(); focusGroup(g); switchTab(g, g.tabs.indexOf(t)); } }));
      m.el.dataset.tablist = String(g.id);
      placeMenu(m.el, Math.round(q.left), Math.round(q.bottom + 2));
    };
    return b;
  },

  /* ---- where the windows are, for a drag from one to another ----
     A press holds the pointer, so every move of a drag goes to the window it started in, with coordinates
     that run past its page. The screen rectangles (asked of the backend at the start) say which other window
     that is. A Wayland client does not know where its windows are: there the release asks landed(). */
  geo: new Map(),                                  // window object -> { x, y, w, h } in logical screen px
  all() { return [window, ...[...Popout.wins.values()].filter(r => !r.win.closed && !r.closing).map(r => r.win)]; },
  async scan() {
    Popout.geo = new Map();
    const geo = Popout.geo;
    if (!Popout.wins.size || wfProto === "wayland") return;
    await Promise.all([inv("win_rect").then(q => geo.set(window, q)), ...[...Popout.wins.values()].map(r => wfPop(r.label, "rect").then(q => geo.set(r.win, q)))].map(p => p.catch(() => {})));
  },
  inside: (w, x, y) => x >= 0 && y >= 0 && x < w.innerWidth && y < w.innerHeight,
  /* -> { w, x, y }: the window under the pointer and the point in ITS page, or null = over none of ours.
     The window of the press wins where two overlap (the press raised it), then the one used last. */
  at(ev, from) {
    if (Popout.inside(from, ev.clientX, ev.clientY)) return { w: from, x: ev.clientX, y: ev.clientY };
    for (const w of Popout.all().sort((a, b) => Cur.rank(b) - Cur.rank(a))) {
      const q = w === from || w.document.hidden ? null : Popout.geo.get(w);
      if (!q || !q.w) continue;
      const k = q.w / w.innerWidth || 1, x = (ev.screenX - q.x) / k, y = (ev.screenY - q.y) / k;   // k = the zoom level
      if (Popout.inside(w, x, y)) return { w, x, y };
    }
    return null;
  },
  /* after a release outside window `from`: the window the pointer is in now says so itself, because the hold
     on the pointer is over -> as at(), null when none answers in time (the pointer is over no window of ours) */
  landed(from) {
    return new Promise(done => {
      const ws = Popout.all().filter(w => w !== from), off = [], types = ["pointermove", "pointerover", "mousemove", "mouseover"];
      const end = v => { clearTimeout(t); off.forEach(f => f()); done(v); };
      const t = setTimeout(() => end(null), 300);
      for (const w of ws) for (const k of types) {
        const f = e => end({ w, x: e.clientX, y: e.clientY });
        w.addEventListener(k, f, true); off.push(() => w.removeEventListener(k, f, true));
      }
    });
  },
  winOf: g => g.pane.ownerDocument.defaultView || window,
  front(g) { Popout.raise(g.pop || "main"); },    // the user's hand is in that window now
  raise(label) { inv("popout_front", { label }).catch(e => console.warn("[popout] front:", e)); },
  /* something of the main window alone is about to take the keyboard (the search box). Without this its caret blinks
     there while the pop-out still gets the keys: the search text would be typed into the note. */
  home() {
    if (Cur.win === window) return;
    const w = Cur.win;
    Cur.to(window); Popout.raise("main");
    Cur.pass = (e, v) => Popout.lend(e, v, w);
  },
  /* A compositor may refuse to move the keyboard (Wayland: weston does), and on X11 it takes a moment. Until the main
     window has it, the keys still come to pop-out w: what is typed goes into the field the user asked for, never into
     the note behind it. A press in the pop-out or a shortcut there ends it (Cur.to). -> true = the key is done */
  lend(e, v, w) {
    const el = document.activeElement;
    if (v !== w || document.hasFocus() || !el || !el.matches("input, textarea") || e.isComposing || e.ctrlKey || e.altKey || e.metaKey) { Cur.pass = null; return false; }
    if (/^(Shift|Control|Alt|AltGraph|Meta|CapsLock)$/.test(e.key)) return !/^(Control|Alt|Meta)$/.test(e.key);
    e.preventDefault(); e.stopImmediatePropagation();
    if ([...e.key].length === 1) document.execCommand("insertText", false, e.key);
    else if (e.key === "Backspace" || e.key === "Delete") document.execCommand(e.key === "Delete" ? "forwardDelete" : "delete");
    else el.dispatchEvent(new KeyboardEvent("keydown", { key: e.key, code: e.code, keyCode: e.keyCode, shiftKey: e.shiftKey, bubbles: true, cancelable: true }));
    return true;
  },

  /* a note that arrived in another window has the keyboard: what is typed next goes into it. Stock 1.15.0 does so
     for a copy, a link and a new leaf; after a MOVE it leaves the focus on <body> and drops the keys, we do not.
     The question is asked in g's own window: Cur still names the old one until the window manager has answered. */
  keys(g) {
    const t = g.tabs[g.active], cm = Ed.cm(g), a = g.pane.ownerDocument.activeElement;
    if (!cm || !t || t.kind || t.mode === "reading" || g !== fg() || cm.hasFocus) return;
    if (a && !a.closest(".pane") && a.matches("input, textarea, [contenteditable=''], [contenteditable='true']") && a.getClientRects().length) return;   // a prompt or a search box is being typed in
    cm.focus();
  },

  /* g's tab t goes to `to` = { kind: strip | edge | bottom, g } in another window. The order is the one of
     open(): the tab is loaded where it arrives BEFORE its old pane paints anything, or that pane would put
     its next text into the editor that is leaving. */
  async moveTo(g, t, to) {
    if (Popout.busy || !g.tabs.includes(t)) return false;
    Popout.busy = true;
    try {
      await flushSave(g); await flushSave(to.g);
      if (!g.tabs.includes(t)) return false;       // closed while the save ran
      const tr = to.g.pop && Popout.wins.get(to.g.pop);
      if (!groups().includes(to.g) || (to.g.pop && (!tr || tr.closing))) return false;   // or the pane it goes to did
      Popout.take(g, t);
      if (to.kind === "strip") { to.g.tabs.push(t); to.g.active = to.g.tabs.length - 1; await loadActive(to.g); }
      else await splitWith(to.g, to.kind === "bottom" ? "col" : "row", t);
      await Popout.settle(g);
      const ng = groups().find(h => h.tabs.includes(t)) || to.g;
      Popout.arrived(t);
      Cur.tell("tabs", null);
      focusGroup(ng); Popout.front(ng); Popout.keys(ng); Popout.titles();
      return true;
    } finally { Popout.busy = false; }
  },

  /* fn() opens something "here": in an empty pane of a new window (Ctrl+Alt+Shift+click, as stock 1.15.0) */
  async into(fn, place) {
    const r = await Popout.make(place || { w: 680, h: 760 });
    if (!r) return false;
    focusGroup(r.last);
    await fn();
    Popout.title(r);
    return true;
  },

  /* ---- workspace.json `floating`, in stock's shape: one `window` per pop-out ----
     raw: windows of the file that are not open (yet): written back as they were read, so neither a slow
     start nor a window that cannot open costs the user a layout. */
  raw: [], next: null, top: null,                  // top: the keys of `floating` itself that are not ours
  rest(o, ours) { const x = {}; for (const k of Object.keys(o || {})) if (!ours.includes(k)) x[k] = wsClone(o[k]); return x; },   // keys we do not know go back as they came
  OURS: ["id", "type", "children", "direction", "x", "y", "width", "height", "maximize", "zoom"],
  wsOut() {
    const kids = [];
    for (const r of Popout.wins.values()) {
      if (r.closing) continue;
      const n = wsNode(r.root), q = r.norm || {};
      kids.push(Object.assign(Popout.rest(r.raw, Popout.OURS), { id: n.id, type: "window", children: n.children, direction: n.direction,
                  x: q.x, y: q.y, width: q.w, height: q.h, maximize: !!r.st.max, zoom: r.zoom }));
    }
    kids.push(...Popout.raw.map(wsClone));
    return kids.length || Popout.top ? Object.assign({}, Popout.top, { id: wsIdOf(wsIds, "floating"), type: "floating", children: kids }) : null;
  },
  /* the file's windows -> their panes, in memory. Nothing opens here: restore() does, once the main window
     is usable. A window whose notes are all gone is dropped, like a pane of the main window. */
  wsIn(doc, have) {
    Popout.raw = []; Popout.next = null; Popout.top = null;
    const f = doc.floating;
    if (!f || typeof f !== "object" || !Array.isArray(f.children)) return [];
    const more = Popout.rest(f, ["id", "type", "children"]);
    if (Object.keys(more).length) Popout.top = more;
    if (typeof f.id === "string" && f.id) wsIds.floating = f.id;
    const list = [], num = v => (typeof v === "number" && Number.isFinite(v) ? v : undefined);
    for (const n of f.children) {
      if (!n || typeof n !== "object") continue;
      if (n.type !== "window") { Popout.raw.push(wsClone(n)); continue; }
      let root = null;
      try { root = wsNodeIn(Object.assign({}, n, { type: "split" }), have); } catch (_) { root = null; }
      if (!root) {
        const el = wsEmptyLeaves(n);
        if (!el || !el.length) continue;
        root = mkGroup(); if (el[0]) root.eid = el[0];
      }
      if (!root.children) root = { dir: "row", children: [root], fractions: [1], wid: typeof n.id === "string" ? n.id : undefined };
      const raw = wsClone(n);
      Popout.raw.push(raw);
      list.push({ raw, root, max: n.maximize === true, zoom: num(n.zoom) || 0, place: { w: num(n.width), h: num(n.height), x: num(n.x), y: num(n.y) } });
    }
    let hit = null;
    if (typeof doc.active === "string" && doc.active) for (const w of list) for (const g of leaves(w.root)) {
      const i = g.tabs.findIndex(t => t.lid === doc.active);
      if (i >= 0) g.active = i;
      if (i >= 0 || g.eid === doc.active) hit = g;
    }
    if (list.length) Popout.next = { list, hit };
    return list.flatMap(w => leaves(w.root));
  },
  async restore() {
    const n = Popout.next; Popout.next = null;
    if (!n) return;
    const back = fg();
    for (const w of n.list) {
      if (!Popout.raw.includes(w.raw)) return;     // another layout was loaded meanwhile
      const r = await Popout.make(w.place, w.root);
      if (!Popout.raw.includes(w.raw)) { if (r) Popout.retire(r); return; }   // ... while this window opened: it belongs to the old one
      if (!r) continue;                            // said why; its entry stays in the file
      r.raw = w.raw;
      Popout.raw = Popout.raw.filter(x => x !== w.raw);
      for (const g of leaves(w.root)) { try { await loadActive(g); } catch (e) { console.error("[popout] restore:", e); } }
      if (w.zoom) await Popout.zoom(r.win, "set", w.zoom);
      if (w.max) wfPop(r.label, "max").catch(noteErr);
    }
    const g = n.hit && groups().includes(n.hit) ? n.hit : groups().includes(back) ? back : leaves(state.root)[0];
    focusGroup(g); Popout.front(g);                // each new window took the focus
    Popout.titles(); updateTitle();
  },
  /* before another layout is applied: the windows of the old one go. One that still holds text its file does
     not have stays open. */
  async clear() {
    Popout.raw = []; Popout.next = null; Popout.top = null;
    for (const r of [...Popout.wins.values()]) {
      if (r.closing) continue;
      for (const g of leaves(r.root)) { try { await flushSave(g); await (g.saveQ || Promise.resolve()); } catch (e) { console.error("[popout] save:", e); } }
      if (leaves(r.root).some(g => g.tabs.some(t => Popout.dirty(g, t)))) continue;
      Popout.retire(r);
    }
  },
  retire(r) {                                      // a window of a layout that is gone
    r.closing = true;
    Popout.drop(r, true);
    inv("popout_close", { label: r.label }).catch(e => console.error("[popout] close:", e));
  },

  /* a tab closed in a pop-out that is gone comes back in a window of its own, where the old one was
     (main.js undoCloseTab). gone: label -> its last place, or the window that took its place */
  gone: new Map(),
  async reopen(label, name) {
    let q = Popout.gone.get(label), k = label;
    while (typeof q === "string") { k = q; q = Popout.wins.has(k) ? null : Popout.gone.get(k); }
    const r = Popout.wins.get(k);
    if (r) { focusGroup(leaves(r.root).includes(r.last) ? r.last : leaves(r.root)[0]); return false; }   // the caller opens it there
    const n = await Popout.make(q || { w: 680, h: 760 });
    if (!n) return false;
    Popout.gone.set(k, n.label);
    const g = n.last; g.tabs.push(mkTab(name)); g.active = 0;
    await loadActive(g); focusGroup(g); Popout.keys(g); Popout.title(n);
    return true;
  },

  /* a new window holding ONE empty pane; -> its record, or null (said why). The caller fills the pane.
     place: { w, h, x, y } in logical px, any of them may be missing (popout.rs Place) */
  makeQ: Promise.resolve(),                        // one at a time: a grant is for the window.open that follows it
  make(place, root, item) { const p = Popout.makeQ.then(() => Popout.make1(place, root, item)); Popout.makeQ = p.catch(() => {}); return p; },
  async make1(place, root, item) {                 // item: the plugin API's WorkspaceWindow when it exists before the window (views.js)
    let label, win = null;
    // a grant is good for 5 s (popout.rs FRESH). A page that was busy longer, with a big graph on a slow machine, finds it
    // too old and asks for a new one. A window refused at once is refused.
    for (let k = 0; k < 3 && !win; k++) {
      const t0 = performance.now();
      try { label = await inv("popout_arm", place || {}); } catch (e) { say(I18N.t("pop-err-open-why", { err: I18N.err(e) }), "popout"); return null; }
      // from a timer of this page: WebKit refuses, without asking main.rs, when the code that runs was entered through
      // a pop-out (a promise settled by one that just closed), since only this page may open windows
      win = await new Promise((ok, no) => window.setTimeout(() => { try { ok(window.open("about:blank", "_blank")); } catch (e) { no(e); } }, 0));
      if (performance.now() - t0 < 4000) break;
    }
    if (!win) { say(I18N.t("pop-err-open"), "popout"); return null; }
    const doc = win.document, host = doc.createElement("div");
    const saved = !!root;                          // restore() brings its tree along
    root = root || { dir: "row", children: [mkGroup()], fractions: [1] };
    for (const g of leaves(root)) g.pop = label;
    const r = { label, win, host, item: item || null, last: leaves(root)[0], root, zoom: 0, norm: Object.assign({}, place), st: { max: false, full: false, tiled: false, comp: wcSt.comp } };
    Popout.listen(r);                              // before anything is in it
    host.id = "main";                              // style.css lays out #main > .split > .pane
    Popout.dress(r);
    const box = doc.createElement("div"); box.className = "app-container";   // as index.html: style.css and themes lay out .app-container > #main
    host.append(layoutEl(r.root)); Popout.frame(r, box); box.append(host); doc.body.append(box);
    Popout.wins.set(label, r);
    Popout.chrome(); Popout.state(r);
    Cur.join(win);                                 // before our own: menus, dialogs and every hotkey now work in it (ui/curdoc.js)
    win.addEventListener("focus", () => { if (!r.closing) focusGroup(leaves(r.root).includes(r.last) ? r.last : leaves(r.root)[0]); });
    if (zoomMain && !saved) Popout.zoom(win, "set", zoomMain);   // stock 1.15.0: a new window has the zoom of the main one, a restored one its own
    Popout.watchOn();
    Cur.tell("open", r);
    return r;
  },

  /* g's tab i in a window of its own. move: the tab leaves g (its view, undo history and unsaved text go
     with it); else a second tab of the same note, as Split right makes one. */
  async open(g, i, move, place, item) {
    const t = g.tabs[i];
    if (Popout.busy || !t) return false;
    Popout.busy = true;
    try {
      if (i === g.active) await flushSave(g);
      const r = await Popout.make(place || { w: 680, h: 760 }, null, item);   // stock 1.15.0, measured
      if (!r) return false;
      const ng = r.last;
      if (!g.tabs.includes(t)) { await Popout.close(r.label); return false; }   // closed while the window opened
      if (move) Popout.take(g, t);
      ng.tabs.push(move ? t : dupTab(t));
      ng.active = 0;
      await loadActive(ng);                        // first: a moved view leaves g before g paints its next tab
      if (move) { await Popout.settle(g); Popout.arrived(t); Cur.tell("tabs", r); }
      focusGroup(ng); Popout.keys(ng); Popout.title(r);
      return true;
    } finally { Popout.busy = false; }
  },

  /* a tab leaves its group; settle() afterwards paints what is left, or lets the empty pane go */
  take(g, t) {
    const i = g.tabs.indexOf(t);
    // until g paints its next tab its page still shows t's editor. Nothing may save that text under the next
    // tab's name: the pending save goes now, and saveBuf1 refuses g while g.gone is its view (arrived() saves it)
    if (i === g.active) { clearTimeout(g.saveT); g.saveT = null; g.saveDl = null; g.gone = g.view; }
    g.tabs.splice(i, 1);
    if (g.active >= g.tabs.length) g.active = g.tabs.length - 1; else if (i < g.active) g.active--;
  },
  settle(g) { return g.tabs.length || lonePane(g) ? loadActive(g) : collapseGroup(g, "popout"); },

  /* keys that landed in the editor while it changed windows: their save was dropped by take() */
  arrived(t) { const h = groups().find(x => x.tabs[x.active] === t); if (h && !t.kind && bufDirty(h)) scheduleSave(h); },

  /* does tab t hold text its file does not have? The shown tab's buffer, or a background tab's own view */
  dirty(g, t) {
    if (t.kind || t.base === undefined) return false;
    if (g.tabs[g.active] === t && !(g.gone && g.gone === g.view)) return bufDirty(g);
    return !!(t.view && t.view.loaded && t.view.cm && EdSync.lf(t.view.cm.state.doc.toString()) !== EdSync.lf(t.base));
  },

  /* the window is asked to close (its frame, the last tab): save every pane, then let it go. Text that did
     not reach the disk is never dropped with the window: its tab moves into the main window. */
  async close(label) {
    const r = Popout.wins.get(label);
    if (!r) { inv("popout_close", { label }).catch(() => {}); return; }
    if (r.closing) return;
    r.closing = true;
    r.t3 = setTimeout(() => { r.over = true; Popout.hush(r); }, 4000);   // a slow save: after 5 s main.rs closes the window without us (popout.rs GRACE)
    await Cur.quiet(r.win);                        // the last keys before the close may still be on their way
    // live sync: text typed in ANOTHER window sits in this window's editors too, unsaved for a moment. Its pane saves it first.
    const names = new Set(leaves(r.root).flatMap(g => g.tabs.filter(t => !t.kind).map(t => t.name)));
    for (const h of groups()) if (h.pop !== label && names.has(curOf(h)) && bufDirty(h)) { try { await saveBuf(h); } catch (e) { console.error("[popout] save:", e); } }
    // keys still arrive while a pane saves: again until nothing is left, a save that keeps failing ends it
    const gs = leaves(r.root), left = () => gs.some(g => g.tabs.some(t => Popout.dirty(g, t)));
    for (let k = 0; k < 3 && (!k || left()); k++) for (const g of gs) {
      try { await flushSave(g); await (g.saveQ || Promise.resolve()); } catch (e) { console.error("[popout] save:", e); }
    }
    // looked at in the same task as the drop() below: no key can come in between
    while (left()) {
      const mg = leaves(state.root)[0];
      // its own text first, and before a tab leaves this window: a save that throws must not leave tabs in no window at all
      try { await flushSave(mg); } catch (e) { console.error("[popout] save:", e); }
      const keep = [];
      for (const g of gs) for (const t of g.tabs.filter(x => Popout.dirty(g, x))) { keep.push(t); Popout.take(g, t); }
      if (!keep.length) break;
      for (const t of keep) if (t.view && !t.view.loaded) { t.view.lp.remove(); t.view.editor.remove(); t.view.preview.remove(); t.view = null; }   // never read: the main window reads the file again
      mg.tabs.push(...keep); mg.active = mg.tabs.length - 1;
      try { await loadActive(mg); } catch (e) { console.error("[popout] load:", e); }
      Cur.tell("tabs", null);
      say(I18N.t("pop-kept", { name: titleOf(keep[0].name) }), "popout");
    }
    Popout.drop(r);
    inv("popout_close", { label }).catch(e => console.error("[popout] close:", e));
  },

  /* WebKit takes a page's sound and video players down while it closes the page. For a player that is still starting that
     waits for ever, and every window's code stands still with it, notes and all: the main thread waits for the player's
     stream thread, which waits for the main thread. So a window's players move to the app page before it goes, and end there
     once they have started. They are written down when they come into the window: one whose tab closed right after has told
     nobody yet that it loads. */
  media: new Set(), known: new WeakSet(),          // a WeakRef of every player that was ever in a pop-out
  note(a) { if (a && /^(AUDIO|VIDEO)$/i.test(a.nodeName) && !Popout.known.has(a)) { Popout.known.add(a); Popout.media.add(new WeakRef(a)); } },
  seen(list) { for (const m of list) for (const n of m.addedNodes) { Popout.note(n); if (n.firstElementChild) n.querySelectorAll("audio, video").forEach(Popout.note); } },
  listen(r) {
    const doc = r.win.document, make = doc.createElement;
    doc.createElement = function () { const e = make.apply(doc, arguments); Popout.note(e); return e; };   // a plugin's player that is never shown
    r.eyes = new MutationObserver(l => { Popout.seen(l); if (r.over) Popout.hush(r); }); r.eyes.observe(doc, { childList: true, subtree: true });
  },
  hush(r) {
    Popout.seen(r.eyes.takeRecords());
    for (const w of [...Popout.media]) {
      const a = w.deref();
      if (!a) { Popout.media.delete(w); continue; }
      if (a.ownerDocument !== r.win.document) continue;
      try { a.pause(); document.adoptNode(a); Popout.end(a, 60); } catch (e) { console.error("[popout] player:", e); }
    }
  },
  end(a, n) {                                      // its threads go too; one that somebody uses again stays
    setTimeout(() => {
      if (a.isConnected || !a.paused) return;
      if (!a.readyState && !a.error) { if (n) Popout.end(a, n - 1); return; }
      a.querySelectorAll("source").forEach(s => s.remove()); a.removeAttribute("src"); a.load();
    }, 2000);
  },

  /* the window leaves the model (its tabs are saved or moved out by now) */
  drop(r, quiet) {                                 // quiet: another layout replaces it, nothing to reopen
    const gs = leaves(r.root);
    if (!quiet) Popout.gone.set(r.label, Object.assign({}, r.norm));
    Cur.tell("close", r);                          // its panes are still there and still its own, as a plugin expects in window-close
    Popout.wins.delete(r.label);
    Cur.leave(r.win);
    clearTimeout(r.t1); clearTimeout(r.t2); clearTimeout(r.t3);
    for (const g of gs) {
      clearTimeout(g.saveT); g.saveT = null;
      if (g.sim) cancelAnimationFrame(g.sim);      // a graph's machinery, as collapseGroup retires it
      g.simGen = 0; if (g.gwRelease) g.gwRelease();
      if (g.dprOff) g.dprOff();
      for (const t of g.tabs) { if (!quiet) tabGone("user-close", t, { dirty: false, flushed: true, via: "popout-close", tabsLeft: 0 }); if (!t.kind && !quiet) ucPush(t.name, null, "user-close", r.label); unlinkTab(g, t, true); if (t.view && t.view.cm) t.view.cm.destroy(); t.view = null; }
      g.tabs = []; g.active = -1; g.pane.remove();
    }
    Popout.hush(r); r.eyes.disconnect();
    if (state && gs.includes(state.focused)) { state.focused = null; const m = leaves(state.root); focusGroup(m.includes(Popout.mainLast) ? Popout.mainLast : m[0]); }
    if (!Popout.wins.size && Popout.watch) { Popout.watch.disconnect(); Popout.watch = null; }
    updateTitle();
  },

  /* The app page is loaded again (another CSP: security.js, plugins/loader.js). The code of every window lives in this page
     and ends with it: a pop-out that stayed would take keys and save nothing. So the notes and the layout go to disk, then
     the page goes; main.rs closes the old windows and restore() opens them again. A note that cannot be saved holds the
     reload, its text is nowhere else. */
  async renew() {
    try { void state; } catch (_) { location.reload(); return; }   // main.js has not run yet: nothing is open
    for (let said = false; ; said = true) {
      await Cur.quiet();                           // keys on their way are part of the note
      let draw = [];                               // drawings that could not be written
      if (EXCAL && typeof EXCAL.flush === "function") { try { draw = await EXCAL.flush() || []; } catch (e) { console.error("[popout] save:", e); } }
      for (const g of groups()) { try { await flushSave(g); await (g.saveQ || Promise.resolve()); } catch (e) { console.error("[popout] save:", e); } }
      if (wsT) { clearTimeout(wsT); await wsFlush(true); }
      await wsInFlight;
      // looked at in the same task as the reload: no key can come in between
      const t = groups().flatMap(g => g.tabs.filter(x => Popout.dirty(g, x)))[0];
      if (!t && !draw.length) break;
      if (!said) say(I18N.t("pop-unsaved", { name: titleOf(t ? t.name : draw[0]) }), "popout");
      await new Promise(r => setTimeout(r, 1000));
    }
    location.reload();
  },

  init() {
    Cur.mark = w => { const r = [...Popout.wins.values()].find(q => q.win === w); return w === window || r ? inv("popout_mark", { label: r ? r.label : "main" }) : Promise.resolve(false); };
    TAURI.event.listen("popout-close", e => Popout.close(String(e.payload)));
    I18N.onChange(() => { for (const w of Cur.wins()) I18N.apply(w.document); Popout.titles(); });   // ui/i18n.js renews the main document only
  },
};
