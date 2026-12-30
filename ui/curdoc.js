// SPDX-License-Identifier: GPL-3.0-or-later
/* #763 the current document. The app page can own several windows (ui/popout.js), each with a document of
   its own, all in one JS context. Whatever floats (menu, dialog, palette, tooltip, drag ghost) belongs to the
   window the user is in, so code asks here instead of writing `document` or `window`:

     Cur.doc / Cur.win / Cur.body / Cur.active / Cur.sel()   the focused window's, the main window's by default
     Cur.on(type, fn, opt) / Cur.off(...)                    a document listener in EVERY window of the app
     Cur.onWin(type, fn, opt) / Cur.offWin(...)              the same on the window objects
     Cur.bring(id)                                           a dialog of index.html moves to the focused window
     Cur.isEl(x) / Cur.isNode(x)                             instanceof is false for a node of another window
     Cur.rank(w)                                             which window was used last: the higher number
     Cur.quiet()                                             resolves once no key is on its way any more

   A plugin's own listeners are NOT copied: as in stock, a plugin registers on a new window itself
   (workspace "window-open"), and a copy would call it twice.
   `document` and `window` are read when used, never at load: the headless tests evaluate files without them. */
const Cur = (() => {
  const wins = [], reg = [], homes = new Map();   // pop-out windows; {win, type, fn, opt}; overlay element -> its place in index.html
  let cur = null;                                  // null = the main window
  const used = new WeakMap();                      // window -> when it was used last, in steps
  let step = 0, keys = 0, keyAt = -Infinity;       // key presses so far in all windows, and when the last one came
  const cap = o => o === true || !!(o && o.capture);
  const at = (win, w) => (win ? w : w.document);
  const each = (win, f) => { f(win ? window : document); for (const w of wins) if (!w.closed) f(at(win, w)); };
  const same = (r, win, type, fn, opt) => r.win === win && r.type === type && r.fn === fn && cap(r.opt) === cap(opt);
  const add = win => (type, fn, opt) => {          // no {once}: it would fire once PER window
    if (reg.some(r => same(r, win, type, fn, opt))) return;
    reg.push({ win, type, fn, opt });
    each(win, t => t.addEventListener(type, fn, opt));
  };
  const del = win => (type, fn, opt) => {
    const i = reg.findIndex(r => same(r, win, type, fn, opt));
    if (i < 0) return;
    reg.splice(i, 1);
    each(win, t => t.removeEventListener(type, fn, opt));
  };
  const box = w => w.document.querySelector(".app-container") || w.document.body;
  const home = el => { const p = homes.get(el); if (p) { homes.delete(el); p.replaceWith(el); } };

  const C = {
    moved: [],                                     // f(): the user went to another window of the app
    seen: [],                                      // f(what, rec): "open" | "close" a pop-out (ui/popout.js record), "tabs" = tabs changed window
    tell(what, rec) { for (const f of C.seen) { try { f(what, rec); } catch (e) { console.error("[curdoc]", e); } } },
    rank: w => used.get(w) || 0,
    /* The browser process hands us one key at a time, the next one when we are done with the last. A close request
       does not queue behind them: it can arrive while keys the user pressed BEFORE it still wait there. So a close
       that follows typing waits until none has come for a moment. At once when nobody was typing. */
    async quiet() {
      const t0 = performance.now();
      if (t0 - keyAt > 2000) return;
      for (let n = -1; n !== keys && performance.now() - t0 < 1500;) { n = keys; await new Promise(r => setTimeout(r, 150)); }
    },
    /* set by ui/popout.js home(): f(event, window) -> true = the key was meant for another window and is done */
    pass: null,
    get win() { return cur && !cur.closed ? cur : window; },
    get doc() { return cur && !cur.closed ? cur.document : document; },
    get body() { return C.doc.body; },
    get active() { return C.doc.activeElement; },
    sel() { return C.win.getSelection(); },
    on: add(false), off: del(false), onWin: add(true), offWin: del(true),
    isNode: x => !!x && typeof x === "object" && typeof x.nodeType === "number",
    isEl: x => C.isNode(x) && x.nodeType === 1,

    /* an element of index.html by id: in the main document, or in the window it was brought to */
    id(id) {
      const e = document.getElementById(id);
      if (e || !homes.size) return e;
      for (const el of homes.keys()) { if (el.id === id) return el; const x = el.querySelector("#" + id); if (x) return x; }
      return null;
    },
    /* the overlay with this id shows in the focused window. A placeholder keeps its place in index.html, so
       it goes back exactly there; the element, its handlers and its state are the same object throughout. */
    bring(id) {
      let el = C.id(id);
      if (!el) return;
      if (el.parentElement && el.parentElement.classList.contains("rnmc")) el = el.parentElement;   // #rnbox lives in a display:contents wrapper that carries .modal-container
      if (C.win === window) { home(el); return; }
      if (el.ownerDocument === C.doc) return;
      if (!homes.has(el)) { const p = document.createComment("away"); homes.set(el, p); el.replaceWith(p); }
      box(C.win).appendChild(el);
    },

    /* the user is in window w now */
    to(w) {
      if (w !== window && !wins.includes(w)) return;
      used.set(w, ++step);
      if (C.win === w) return;
      if (w !== window) C.pass = null;
      cur = w === window ? null : w;
      for (const f of C.moved) { try { f(); } catch (e) { console.error("[curdoc]", e); } }
    },
    /* focus tells which window has the keyboard; a press counts too, because it reaches our handlers before
       a window manager without click-to-focus has said anything */
    track(w) {
      const f = () => C.to(w);
      w.addEventListener("focus", f);
      w.addEventListener("pointerdown", f, true);
      w.addEventListener("keydown", e => { keys++; keyAt = performance.now(); if (!(C.pass && C.pass(e, w))) f(); }, true);
    },
    join(w) {
      C.track(w);                                  // first: every other listener finds Cur already right
      wins.push(w);
      for (const r of reg) at(r.win, w).addEventListener(r.type, r.fn, r.opt);
    },
    wins: () => wins.filter(w => !w.closed),       // the pop-outs' window objects
    /* w is about to go: the app's own overlays return to index.html, or they would die with it */
    leave(w) {
      const i = wins.indexOf(w);
      if (i < 0) return;
      for (const el of [...homes.keys()]) { const v = el.ownerDocument.defaultView; if (!v || v === w) home(el); }
      if (cur === w) { C.to(window); cur = null; }           // null also when w is closed already (to() then sees no change)
      wins.splice(i, 1);
      for (const r of reg) { try { at(r.win, w).removeEventListener(r.type, r.fn, r.opt); } catch (_) {} }
    },
  };
  return C;
})();
if (typeof window !== "undefined" && typeof window.addEventListener === "function" && typeof document !== "undefined") Cur.track(window);
