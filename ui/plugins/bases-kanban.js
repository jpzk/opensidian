// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* Bases Kanban view (goal bases-p5a, SPEC §2.7a BASES-UI-49..53, BASES-SEM-25..30).
   Clean room: written from the SPEC and our own black-box recon (fuzz/newver r5 / r6 1.15.0); no stock code.

   DATA: the board comes from Rust (basescmd.rs kanban_json, bases::kanban): q.kanban =
     {state: columns|nogroupby|nocolumns, prop, key, drop: set|move|none,
      columns: [{key, label, value, count, more, cards: [{path, cells}]}]}
   Columns = groupBy groups (SEM-25/26: order, groupOrder, None); the count in the toolbar = cards in visible
   columns (UI-53). Cards follow the view sort (no manual card order, UI-50).

   DOM (stock class names, UI-49/50/51):
     div.bases-view.bases-kanban-view
       div.bases-kanban-container
         div.bases-kanban-column[data-ix]
           div.bases-kanban-column-header > div.bases-group-heading > div.bases-group-value, span.bases-kanban-column-count,
                                            div.bases-kanban-column-create.clickable-icon (aria-label Create new note)
           div.bases-kanban-column-content > div.bases-kanban-column-inner > div.bases-kanban-card[data-path]
             > div.bases-kanban-card-property.mod-title / div.bases-kanban-card-property
               > div.bases-kanban-card-label, div.bases-kanban-card-line.bases-rendered-value
           div.bases-kanban-column-footer > div.text-icon-button (+ New)
       or div.bases-kanban-placeholder (title / text / pill button) for the empty states
   GESTURES (UI-52): pointer drag of a card onto another column (o.kanban.drop), of a column header between
   columns (o.kanban.moveColumn: the view's groupOrder, SEM-29). Dropping inside its own column / onto its own
   place changes nothing. KEYBOARD alternative: cards and headers are focusable; on a card Space picks it up,
   Left / Right choose the column, Enter or Space drops, Escape cancels; Alt+Left / Alt+Right moves a card (or a
   focused column header) one column at once; Enter on a card opens the note; Up / Down walk the cards;
   Ctrl/Cmd+Z undoes the last drop of this board (o.kanban.undo).
   The renderer never writes: every write is the view's (bases.js). This file defines window.__osBasesKanban
   and runs nothing else at load. */
(function () {
  "use strict";
  const COL_W = 280;
  const DRAG_PX = 4;
  const el = (tag, cls, txt) => { const e = document.createElement(tag); if (cls) e.className = cls; if (txt != null) e.textContent = txt; return e; };
  const empty = m => !m || (m.t === "check" ? m.on == null : m.t === "chips" ? !(m.chips || []).length : m.t === "img" ? false : m.v == null || String(m.v) === "");
  const near = (e, sel) => (e && typeof e.closest === "function" ? e.closest(sel) : null);
  const stem = p => String(p || "").split("/").pop().replace(/\.md$/i, "");

  function create(host, o) {
    o = Object.assign({ tx: (id, en) => en }, o || {});
    const tx = o.tx;
    const K = o.kanban || {};
    const view = el("div", "bases-view bases-kanban-view");
    if (o.scroller) view.classList.add("is-embedded");
    const head = el("div", "bases-kanban-head");   // the census reads a header box (bases.js censusX): an empty strip
    const box = el("div", "bases-kanban-container");
    box.tabIndex = 0;
    const live = el("div", "bases-kanban-live");      // keyboard drag announcements (screen readers)
    live.setAttribute("aria-live", "polite");
    view.append(head, box, live);
    host.appendChild(view);

    let q = null, cols = [], colEls = [];
    let drag = null;          // pointer drag {kind, ix, path, x0, y0, started, ghost, src, target}
    let lift = null;          // keyboard pick-up {path, from, target}
    let swallow = false;      // the click that ends a pointer drag
    const st = { renders: 0, maxDom: 0, drops: 0, same: 0, colMoves: 0, last: "-" };

    function label(c) { return c.label == null ? "" : String(c.label); }
    function value(m, formula) {
      const v = el("div", "bases-kanban-card-line bases-rendered-value");
      const P = window.__osBasesTable && window.__osBasesTable.paintCell;
      if (P) {
        const s = el("span");
        P(s, m, o, formula);
        s.className = "bases-rendered-value";
        v.appendChild(s);
      } else v.textContent = m && m.v != null ? String(m.v) : "";
      v.dataset.propertyType = m && m.t ? m.t : "text";
      return v;
    }
    function card(c, ci, ix) {
      const n = el("div", "bases-kanban-card");
      n.tabIndex = 0;
      n.dataset.path = c.path; n.dataset.col = String(ci); n.dataset.ix = String(ix);
      n.setAttribute("role", "button");
      const heads = q.headers || [], ids = q.columns || [], fm = q.formula || [], cells = c.cells || [];
      // UI-50: the title = the first order property (its value only), then one label / value line per further property
      const t = el("div", "bases-kanban-card-property mod-title");
      t.dataset.property = ids[0] || "";
      const c0 = cells[0];
      const m0 = c0 && !empty(c0) ? c0 : { t: "text", v: stem(c.path) };
      t.appendChild(value(m0, fm[0]));
      n.appendChild(t);
      for (let i = 1; i < cells.length; i++) {
        if (empty(cells[i])) continue;
        const p = el("div", "bases-kanban-card-property");
        p.dataset.property = ids[i] || "";
        p.append(el("div", "bases-kanban-card-label", heads[i] == null ? String(ids[i] || "") : String(heads[i])), value(cells[i], fm[i]));
        n.appendChild(p);
      }
      return n;
    }
    function button(cls, ic, text) {
      const b = el("div", "text-icon-button tappable" + (cls ? " " + cls : ""));
      b.tabIndex = 0; b.setAttribute("role", "button");
      const i = el("span", "text-button-icon"); i.innerHTML = o.icon ? o.icon(ic) : "";
      b.append(i, el("span", "text-button-label", text));
      return b;
    }
    function placeholder(title, text, btn, ic, act) {
      const p = el("div", "bases-kanban-placeholder");
      p.append(el("div", "bases-kanban-placeholder-title", title), el("div", "bases-kanban-placeholder-text", text));
      const b = button("mod-pill", ic, btn);
      const go = e => { e.preventDefault(); e.stopPropagation(); if (typeof act === "function") act(b); };
      b.addEventListener("click", go);
      b.addEventListener("keydown", e => { if (e.key === "Enter" || e.key === " ") go(e); });
      p.appendChild(b);
      return p;
    }
    function column(c, ci) {
      const col = el("div", "bases-kanban-column");
      col.dataset.ix = String(ci);
      const h = el("div", "bases-kanban-column-header");
      h.tabIndex = 0;
      h.dataset.ix = String(ci);
      h.setAttribute("aria-label", label(c) || tx("bases-kanban-blank", "(empty)"));
      const g = el("div", "bases-group-heading");
      g.appendChild(el("div", "bases-group-value", label(c)));
      h.append(g, el("span", "bases-kanban-column-count", String(c.count || 0)));
      const add = el("div", "bases-kanban-column-create clickable-icon");
      add.setAttribute("aria-label", tx("bases-kanban-create", "Create new note"));
      add.title = add.getAttribute("aria-label");
      add.innerHTML = o.icon ? o.icon("plus") : "";
      const mk = e => { e.preventDefault(); e.stopPropagation(); if (typeof K.newNote === "function") K.newNote(c, e.currentTarget || add); };
      add.addEventListener("click", mk);
      h.appendChild(add);
      const content = el("div", "bases-kanban-column-content");
      const inner = el("div", "bases-kanban-column-inner");
      (c.cards || []).forEach((x, i) => inner.appendChild(card(x, ci, i)));
      if (c.more) inner.appendChild(el("div", "bases-kanban-column-more", tx("bases-kanban-more", c.more + " more", { count: String(c.more) })));
      content.appendChild(inner);
      const foot = el("div", "bases-kanban-column-footer");
      const nb = button("", "plus", tx("bases-kanban-new", "New"));
      nb.addEventListener("click", mk);
      nb.addEventListener("keydown", e => { if (e.key === "Enter" || e.key === " ") mk(e); });
      foot.appendChild(nb);
      col.append(h, content, foot);
      return col;
    }

    function render(keep) {
      const k = q && q.kanban || { state: "nogroupby", columns: [] };
      const fp = keep ? focused() : null;
      const left = box.scrollLeft, tops = keep ? colEls.map(c => { const x = c.querySelector(".bases-kanban-column-content"); return x ? x.scrollTop : 0; }) : [];
      box.textContent = "";
      cols = k.state === "columns" ? (k.columns || []) : [];
      colEls = [];
      box.classList.toggle("is-empty", k.state !== "columns");
      if (k.state === "nogroupby") box.appendChild(placeholder(tx("bases-kanban-add-columns", "Add columns"), tx("bases-kanban-add-columns-text", "Choose a property to group by."),
        tx("bases-kanban-choose-property", "Choose property"), "stretch-horizontal", K.chooseProperty));
      else if (k.state === "nocolumns") box.appendChild(placeholder(tx("bases-kanban-no-columns", "No columns"), tx("bases-kanban-no-columns-text", "Select groups to show as columns."),
        tx("bases-kanban-edit-groups", "Edit groups..."), "stretch-horizontal", K.editGroups || K.chooseProperty));
      else cols.forEach((c, ci) => { const e = column(c, ci); colEls.push(e); box.appendChild(e); });
      if (keep) {
        box.scrollLeft = left;
        colEls.forEach((c, i) => { const x = c.querySelector(".bases-kanban-column-content"); if (x && tops[i]) x.scrollTop = tops[i]; });
        if (fp) refocus(fp);
      }
      if (lift) paintLift();
      st.renders++;
      st.maxDom = Math.max(st.maxDom, cardEls().length);
    }
    const cardEls = () => [...box.querySelectorAll(".bases-kanban-card")];
    function focused() {
      const a = typeof document !== "undefined" ? document.activeElement : null;
      if (!a || !box.contains(a)) return null;
      if (a.classList.contains("bases-kanban-card")) return { path: a.dataset.path };
      if (a.classList.contains("bases-kanban-column-header")) { const c = cols[+a.dataset.ix]; return { colKey: c ? c.key : undefined, has: !!c }; }
      return null;
    }
    function refocus(fp) {
      let t = null;
      if (fp.path != null) t = cardEls().find(n => n.dataset.path === fp.path) || null;
      else if (fp.has) { const i = cols.findIndex(c => c.key === fp.colKey); if (i >= 0) t = colEls[i].querySelector(".bases-kanban-column-header"); }
      if (t) try { t.focus({ preventScroll: true }); } catch (_) { t.focus(); }
    }
    function colOfCard(path) { for (let i = 0; i < cols.length; i++) if ((cols[i].cards || []).some(x => x.path === path)) return i; return -1; }

    /* ---------------------------------------------------------------- the writes (bases.js does them) */
    async function dropCard(path, from, to, via) {
      if (from === to || to < 0 || to >= cols.length) { st.same++; st.last = "same"; return; }
      st.drops++; st.last = "drop:" + via;
      if (typeof K.drop === "function") await K.drop(path, cols[from], cols[to]);
    }
    async function moveColumn(from, to, via) {   // to = the index the column ends up at
      if (from === to || to < 0 || to >= cols.length) { st.same++; st.last = "same"; return; }
      const keys = cols.map(c => c.key);
      const shown = keys.slice();
      const [k] = keys.splice(from, 1);
      keys.splice(to, 0, k);
      st.colMoves++; st.last = "column:" + via;
      if (typeof K.moveColumn === "function") await K.moveColumn(k, to + 1 < keys.length ? { before: keys[to + 1] } : {}, shown);
    }

    /* ---------------------------------------------------------------- pointer drag (UI-52) */
    function colAt(x) {
      let best = -1, bd = Infinity;
      colEls.forEach((c, i) => {
        const r = c.getBoundingClientRect();
        const d = x < r.left ? r.left - x : x > r.right ? x - r.right : 0;
        if (d < bd) { bd = d; best = i; }
      });
      return best;
    }
    function slotAt(x) {   // the index a dragged column lands on
      let n = 0;
      const src = drag ? drag.ix : -1;
      colEls.forEach((c, i) => { if (i === src) return; const r = c.getBoundingClientRect(); if (x > r.left + r.width / 2) n++; });
      return n;
    }
    function clearMarks() {
      for (const c of colEls) c.classList.remove("is-drop-target", "is-drop-before", "is-drop-after");
    }
    function onMove(e) {
      if (!drag) return;
      if (!drag.started) {
        if (Math.abs(e.clientX - drag.x0) < DRAG_PX && Math.abs(e.clientY - drag.y0) < DRAG_PX) return;
        drag.started = true;
        const r = drag.src.getBoundingClientRect();
        const g = drag.src.cloneNode(true);
        g.classList.add("bases-kanban-ghost");
        g.removeAttribute("tabindex");
        g.style.width = Math.round(r.width) + "px";
        drag.dx = drag.x0 - r.left; drag.dy = drag.y0 - r.top;
        document.body.appendChild(g);
        drag.ghost = g;
        drag.src.classList.add("is-dragging");
        box.classList.add("is-dragging");
      }
      e.preventDefault();
      drag.ghost.style.left = Math.round(e.clientX - drag.dx) + "px";
      drag.ghost.style.top = Math.round(e.clientY - drag.dy) + "px";
      clearMarks();
      if (drag.kind === "card") {
        drag.target = colAt(e.clientX);
        if (drag.target >= 0) colEls[drag.target].classList.add("is-drop-target");
      } else {
        drag.target = slotAt(e.clientX);
        const others = colEls.filter((_, i) => i !== drag.ix);
        if (others.length) {
          if (drag.target < others.length) others[drag.target].classList.add("is-drop-before");
          else others[others.length - 1].classList.add("is-drop-after");
        }
      }
      if (typeof o.changed === "function") o.changed();
    }
    function endDrag() {
      document.removeEventListener("mousemove", onMove, true);
      document.removeEventListener("mouseup", onUp, true);
      if (!drag) return null;
      const d = drag; drag = null;
      if (d.ghost) d.ghost.remove();
      if (d.src) d.src.classList.remove("is-dragging");
      box.classList.remove("is-dragging");
      clearMarks();
      return d;
    }
    function onUp(e) {
      const d = endDrag();
      if (!d || !d.started) return;
      e.preventDefault();
      swallow = true; setTimeout(() => { swallow = false; }, 0);
      if (d.kind === "card") dropCard(d.path, d.ix, colAt(e.clientX), "pointer").catch(x => console.error("[bases] kanban drop:", x));
      else moveColumn(d.ix, slotAt(e.clientX), "pointer").catch(x => console.error("[bases] kanban column:", x));
    }
    box.addEventListener("mousedown", e => {
      if (e.button !== 0 || drag || lift) return;
      if (near(e.target, ".bases-kanban-column-create, .bases-kanban-column-footer, .bases-kanban-placeholder, input")) return;
      const c = near(e.target, ".bases-kanban-card");
      const h = !c && near(e.target, ".bases-kanban-column-header");
      if (!c && !h) return;
      const src = c || h;
      drag = { kind: c ? "card" : "column", ix: +(c ? c.dataset.col : h.dataset.ix), path: c ? c.dataset.path : null, x0: e.clientX, y0: e.clientY, started: false, ghost: null, src, target: -1 };
      if (!near(e.target, "a")) e.preventDefault();   // no text selection while dragging; a link keeps its own click
      try { src.focus({ preventScroll: true }); } catch (_) {}
      document.addEventListener("mousemove", onMove, true);
      document.addEventListener("mouseup", onUp, true);
    });
    box.addEventListener("click", e => {
      if (swallow) { e.preventDefault(); e.stopPropagation(); return; }
      const c = near(e.target, ".bases-kanban-card");
      if (!c || near(e.target, "a, input")) return;
      if (typeof o.onLink === "function") o.onLink(c.dataset.path, e);   // a click on a card opens its note
    }, true);

    /* ---------------------------------------------------------------- keyboard alternative */
    function paintLift() {
      for (const n of cardEls()) n.classList.toggle("is-lifted", !!lift && n.dataset.path === lift.path);
      clearMarks();
      if (lift && colEls[lift.target]) colEls[lift.target].classList.add("is-drop-target");
    }
    function announce(s) { live.textContent = s; }
    function cancelLift() { if (!lift) return; lift = null; paintLift(); announce(tx("bases-kanban-lift-cancel", "Move cancelled")); if (typeof o.changed === "function") o.changed(); }
    function focusCard(ci, i) {
      const n = colEls[ci] && colEls[ci].querySelectorAll(".bases-kanban-card")[i];
      if (n) try { n.focus({ preventScroll: false }); } catch (_) { n.focus(); }
    }
    box.addEventListener("keydown", e => {
      const mod = e.ctrlKey || e.metaKey;
      if (mod && !e.shiftKey && !e.altKey && (e.key === "z" || e.key === "Z")) {
        e.preventDefault(); e.stopPropagation();
        cancelLift();
        if (typeof K.undo === "function") K.undo();
        return;
      }
      const c = near(e.target, ".bases-kanban-card");
      const h = !c && near(e.target, ".bases-kanban-column-header");
      if (h && e.altKey && (e.key === "ArrowLeft" || e.key === "ArrowRight")) {
        e.preventDefault();
        const i = +h.dataset.ix;
        moveColumn(i, i + (e.key === "ArrowLeft" ? -1 : 1), "key").catch(x => console.error("[bases] kanban column:", x));
        return;
      }
      if (!c) { if (e.key === "Escape") cancelLift(); return; }
      const ci = +c.dataset.col, ix = +c.dataset.ix, path = c.dataset.path;
      if (lift) {
        if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
          e.preventDefault();
          lift.target = Math.max(0, Math.min(cols.length - 1, lift.target + (e.key === "ArrowLeft" ? -1 : 1)));
          paintLift();
          announce(label(cols[lift.target]) || tx("bases-kanban-blank", "(empty)"));
          if (typeof o.changed === "function") o.changed();
          return;
        }
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          const l = lift; lift = null; paintLift();
          dropCard(l.path, l.from, l.target, "key").catch(x => console.error("[bases] kanban drop:", x));
          return;
        }
        if (e.key === "Escape" || e.key === "Tab") { if (e.key === "Escape") e.preventDefault(); cancelLift(); }
        return;
      }
      if (e.altKey && (e.key === "ArrowLeft" || e.key === "ArrowRight")) {
        e.preventDefault();
        dropCard(path, ci, ci + (e.key === "ArrowLeft" ? -1 : 1), "key").catch(x => console.error("[bases] kanban drop:", x));
        return;
      }
      if (e.key === " ") {
        e.preventDefault();
        lift = { path, from: ci, target: ci };
        paintLift();
        announce(tx("bases-kanban-lifted", "Picked up " + stem(path) + ". Left and Right choose a column, Enter drops, Escape cancels.", { name: stem(path) }));
        if (typeof o.changed === "function") o.changed();
        return;
      }
      if (e.key === "Enter") { e.preventDefault(); if (typeof o.onLink === "function") o.onLink(path, e); return; }
      if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); focusCard(ci, ix + (e.key === "ArrowDown" ? 1 : -1)); return; }
      if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
        e.preventDefault();
        const t = ci + (e.key === "ArrowLeft" ? -1 : 1);
        const n = colEls[t] ? colEls[t].querySelectorAll(".bases-kanban-card").length : 0;
        if (n) focusCard(t, Math.min(ix, n - 1));
      }
    });
    box.addEventListener("focusout", e => { if (lift && e.relatedTarget && !box.contains(e.relatedTarget)) cancelLift(); });

    function set(nq, keep) {
      q = nq || null;
      if (lift && colOfCard(lift.path) < 0 && q) lift = null;
      render(!!keep);
    }
    function visiblePaths() { return cardEls().map(n => n.dataset.path); }
    return {
      el: view, head, box,
      set,
      refresh: nq => set(nq, true),
      window: () => [0, 0],
      scrollTop: () => 0,
      stats: () => ({ dom: cardEls().length, maxDom: st.maxDom, fetches: 0, renders: st.renders, total: q ? q.count || 0 : 0, rowH: 0, cols: cols.length, itemW: COL_W, widths: [], fr: { n: 0, p95: 0, max: 0, o50: 0 } }),
      kstats: () => Object.assign({}, st, { lift: lift ? { path: lift.path, target: lift.target } : null, drag: drag && drag.started ? { kind: drag.kind, ix: drag.ix, target: drag.target } : null }),
      board: () => ({ cols: colEls.slice(), data: cols.slice() }),
      visiblePaths,
      geometry: () => null,
      // the table's P4 cell-editing surface: not offered on a board (a drop is the write)
      hold() {}, release() {}, select() {}, tdOf: () => null, repaint() { render(true); }, moving: () => !!(drag && drag.started), selected: () => null,
      columns: () => (q && q.columns || []).slice(),
      destroy() { endDrag(); lift = null; view.remove(); },
    };
  }

  Object.defineProperty(window, "__osBasesKanban", { configurable: true, enumerable: false, writable: false, value: { create, COL_W } });
})();
