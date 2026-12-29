// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* Bases cards view (goal bases-p5, SPEC §2.7 BASES-UI-24..29 + §4.6). Read-only, virtual.
   Clean room: written from the SPEC and our own black-box recon (DOM class names observed in
   DevTools, recon ui/SPEC-ui.md §D); no stock code.

   DOM (stock class names, so theme selectors apply, BASES-UI-24):
     div.bases-view.bases-cards-view (the scroll container, or grows inside an embed: o.scroller)
       div.bases-cards-container (height = the whole flow; children absolutely positioned, RECYCLED)
         div.bases-group-heading{ div.bases-group-property, div.bases-group-value }   (grouped views)
         div.bases-cards-item[data-path]
           div.bases-cards-cover (only with an image property; height = imageAspectRatio × card width, UI-28)
             img.bases-image (local image / granted remote) | colour fill (hex) | span.bases-image-blocked (D-1)
           div.bases-cards-property.mod-title{ div.bases-cards-label, div.bases-cards-line }   (click = open, UI-29)
           div.bases-cards-property{ div.bases-cards-label, div.bases-cards-line.bases-rendered-value }  (missing = "—")
   GRID: cardSize = the MINIMUM column width; columns stretch to fill the row (UI-28).
   VIRTUAL (§4.6): every card of a layout has the same height, so the flow is computed from the
   line count plus the group marks (bases_query "marks") alone: no measuring, O(groups). Only the
   cards in the viewport (± one row) are bound; only their lines are fetched (bases_query window).
   Cell models come from Rust and are painted with textContent / properties only (never innerHTML).

   window.__osBasesFlow is the shared virtual flow (cards + list, bases-list.js), also used against
   a note's scroller for embeds (o.scroller, BASES-UI-35).
   This file defines window.__osBasesCards / __osBasesFlow and runs nothing else at load. */
(function () {
  "use strict";
  const MARGIN = 40;            // lines fetched beyond the bound window
  const el = (tag, cls, txt) => { const e = document.createElement(tag); if (cls) e.className = cls; if (txt != null) e.textContent = txt; return e; };
  const HEX = /^#([0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})$/i;
  const isMd = p => /\.md$/i.test(String(p || ""));

  /* ---------------------------------------------------------------- the shared virtual flow
     g = { cols, itemW, itemH, gap, pad, groupH, overscan (rows) }. Lines [0, total) laid out in
     blocks: a group heading spans the row (groupH), a summary line is not shown (0), runs of rows
     pack `cols` per visual row (pitch itemH + gap). */
  function blocks(total, marks, g) {
    const out = [];
    let y = g.padTop, ix = 0;
    const run = to => {
      if (to <= ix) return;
      const n = to - ix, rows = Math.ceil(n / g.cols);
      out.push({ k: "rows", a: ix, b: to, y, h: rows * (g.itemH + g.gap) });
      y += rows * (g.itemH + g.gap); ix = to;
    };
    for (const [m, k] of marks || []) {
      if (m < ix || m >= total) continue;
      run(m);
      const h = k === "g" ? g.groupH : 0;
      out.push({ k, a: m, b: m + 1, y, h });
      y += h; ix = m + 1;
    }
    run(total);
    return { list: out, height: y + g.padBottom };
  }
  /* the block holding line ix (binary search on a) */
  function blockOf(L, ix) {
    let lo = 0, hi = L.length - 1;
    while (lo < hi) { const m = (lo + hi + 1) >> 1; if (L[m].a <= ix) lo = m; else hi = m - 1; }
    return L[lo];
  }
  /* x, y of line ix */
  function place(L, g, ix) {
    const B = blockOf(L, ix);
    if (!B) return { x: g.padX, y: 0, k: "rows" };
    if (B.k !== "rows") return { x: 0, y: B.y, k: B.k };
    const i = ix - B.a, r = Math.floor(i / g.cols), c = i % g.cols;
    return { x: g.padX + c * (g.itemW + g.gap), y: B.y + r * (g.itemH + g.gap), k: "rows", c };
  }
  /* the lines [a, b) intersecting [top, bot] (content coordinates), widened by g.overscan rows */
  function span(L, g, top, bot) {
    if (!L.length || bot <= top) return [0, 0];
    const ov = g.overscan * (g.itemH + g.gap);
    top -= ov; bot += ov;
    let lo = 0, hi = L.length - 1;
    while (lo < hi) { const m = (lo + hi + 1) >> 1; if (L[m].y <= top) lo = m; else hi = m - 1; }
    let a = -1, b = -1;
    for (let i = lo; i < L.length && L[i].y < bot; i++) {
      const B = L[i];
      if (B.y + B.h <= top && B.h > 0) continue;
      let s, e;
      if (B.k === "rows") {
        const p = g.itemH + g.gap, rows = Math.ceil((B.b - B.a) / g.cols);
        const r0 = Math.max(0, Math.floor((top - B.y) / p)), r1 = Math.min(rows, Math.ceil((bot - B.y) / p));
        if (r1 <= r0) continue;
        s = B.a + r0 * g.cols; e = Math.min(B.b, B.a + r1 * g.cols);
      } else { s = B.a; e = B.b; }
      if (a < 0) a = s;
      b = e;
    }
    return a < 0 ? [0, 0] : [a, b];
  }

  /* the generic virtual flow view. spec = { cls (extra class of .bases-view), container (class), item(node, ix, line, ctx),
     geometry(width, meta) -> g, heading(node, line) }. o = { fetch, onLink, imgSrc, tx, scroller (embed: the note's
     scroll container; the view then grows to its content, BASES-UI-35), onError, onScrollIdle } */
  function flow(host, o, spec) {
    o = Object.assign({ tx: (id, en) => en }, o || {});
    const view = el("div", "bases-view " + spec.cls);
    const box = el("div", spec.container);
    box.style.position = "relative";
    const head = el("div", "bases-flow-head");   // no header in cards / list: a zero-size anchor for census geometry
    view.append(head, box);
    if (o.scroller) view.classList.add("is-embedded");
    host.appendChild(view);

    let meta = null, cache = new Map(), epoch = 0, pending = null, raf = 0;
    let g = null, lay = { list: [], height: 0 };
    const nodes = new Map();      // ix -> node (bound)
    const free = [];              // recycled nodes
    const st = { fetches: 0, renders: 0, maxDom: 0 };

    /* the visible part of the flow, in box coordinates */
    function viewport() {
      if (o.scroller) {
        const br = box.getBoundingClientRect(), sr = o.scroller.getBoundingClientRect();
        return [sr.top - br.top, sr.bottom - br.top];
      }
      const t = view.scrollTop - (box.offsetTop || 0);
      return [t, t + (view.clientHeight || 600)];
    }
    function relayout() {
      const w = (o.scroller ? view.clientWidth || box.clientWidth : box.clientWidth || view.clientWidth) || 800;
      g = spec.geometry(w, meta || {});
      lay = blocks(meta ? meta.total : 0, meta && meta.marks, g);
      box.style.height = lay.height + "px";
    }
    function bind(n, ix, line) {
      const key = line ? (line.k === "row" ? line.path : line.k) + ":" + ix : "-:" + ix;
      const p = place(lay.list, g, ix);
      n.style.transform = "translate(" + Math.round(p.x) + "px," + Math.round(p.y) + "px)";
      n.hidden = false;
      if (n._key === key && n._line === line && n._w === g.itemW) return;
      n._key = key; n._line = line; n._w = g.itemW;
      n.textContent = "";
      n.style.position = "absolute"; n.style.left = "0"; n.style.top = "0"; n.style.width = ""; n.style.height = "";
      delete n.dataset.path;
      if (!line) { n.className = spec.itemCls + " is-loading"; n.style.width = g.itemW + "px"; n.style.height = g.itemH + "px"; return; }
      if (line.k === "group") {
        n.className = "bases-group-heading";
        n.style.width = "calc(100% - " + 2 * g.padX + "px)"; n.style.left = g.padX + "px"; n.style.transform = "translateY(" + Math.round(p.y) + "px)";
        n.style.height = g.groupH + "px";
        const s = String(line.text), k = s.indexOf(" = ");
        n.append(el("div", "bases-group-property", k >= 0 ? s.slice(0, k) : ""), el("div", "bases-group-value", k >= 0 ? s.slice(k + 3) : s));
        return;
      }
      if (line.k !== "row") { n.className = spec.itemCls; n.hidden = true; return; }
      n.style.width = g.itemW + "px"; n.style.height = g.itemH + "px";
      n.dataset.path = line.path;
      spec.item(n, ix, line, { meta, g, o, tx: o.tx, ord: ix - blockOf(lay.list, ix).a });
    }
    function render() {
      raf = 0;
      if (!meta || !g) return;
      st.renders++;
      const [vt, vb] = viewport();
      const [a, b] = span(lay.list, g, vt, vb);
      for (const [ix, n] of nodes) if (ix < a || ix >= b) { nodes.delete(ix); n.hidden = true; n._key = null; n._line = null; free.push(n); }
      let missing = false;
      for (let ix = a; ix < b; ix++) {
        const line = cache.get(ix);
        if (!line) missing = true;
        let n = nodes.get(ix);
        if (!n) { n = free.pop() || box.appendChild(el("div", spec.itemCls)); nodes.set(ix, n); }
        bind(n, ix, line || null);
      }
      // the pool never keeps much more than one window of spare nodes
      while (free.length > 16) free.pop().remove();
      st.maxDom = Math.max(st.maxDom, nodes.size);
      if (b > a) {
        if (missing) fetch(Math.max(0, a - MARGIN), Math.min(meta.total, b + MARGIN));
        else { const lo = Math.max(0, a - 8), hi = Math.min(meta.total, b + 8); if (!cache.has(lo) || !cache.has(hi - 1)) fetch(Math.max(0, a - MARGIN), Math.min(meta.total, b + MARGIN)); }
      }
    }
    function fetch(from, to) {
      if (!o.fetch || to <= from) return;
      if (pending && pending[0] <= from && pending[1] >= to) return;
      const my = epoch;
      pending = [from, to];
      st.fetches++;
      Promise.resolve().then(() => o.fetch(from, to)).then(q => {
        if (my !== epoch || !q) return;
        pending = null;
        if (q.total !== meta.total) { set(q, true); return; }
        (q.lines || []).forEach((l, i) => cache.set(q.from + i, l));
        if (cache.size > 4000) for (const k of [...cache.keys()]) if (Math.abs(k - from) > 2000) cache.delete(k);
        schedule();
      }, e => { if (my === epoch) pending = null; if (o.onError) o.onError(e); });
    }
    const schedule = () => { if (!raf) raf = requestAnimationFrame(render); };
    let idle = 0;
    const onScroll = () => { schedule(); if (o.onScrollIdle) { clearTimeout(idle); idle = setTimeout(() => o.onScrollIdle(), 250); } };
    const scroller = o.scroller || view;
    // embeds: listen to the note scroller only while the flow is near the viewport (IntersectionObserver, §4.6)
    let io = null, live = !o.scroller;
    if (o.scroller && typeof IntersectionObserver === "function") {
      io = new IntersectionObserver(es => { for (const e of es) live = e.isIntersecting; if (live) schedule(); }, { root: o.scroller, rootMargin: "400px 0px" });
      try { io.observe(box); } catch (_) {}
    } else live = true;
    const onScrollGate = () => { if (live) onScroll(); };
    scroller.addEventListener("scroll", onScrollGate, { passive: true });
    let ro = null, lastW = -1;
    if (typeof ResizeObserver === "function") {
      ro = new ResizeObserver(() => { const w = box.clientWidth; if (w !== lastW) { lastW = w; if (meta) { relayout(); for (const n of nodes.values()) n._key = null; } } schedule(); });
      try { ro.observe(view); } catch (_) {}
    }
    function set(q, keep) {
      epoch++; pending = null;
      meta = q;
      cache = new Map();
      (q.lines || []).forEach((l, i) => cache.set((q.from || 0) + i, l));
      relayout();
      for (const n of nodes.values()) { n._key = null; n._line = null; }
      if (!keep) { for (const [, n] of nodes) { n.hidden = true; free.push(n); } nodes.clear(); }
      render();
    }
    function visiblePaths() {
      const [vt, vb] = viewport();
      return [...nodes.entries()].filter(([, n]) => !n.hidden && n.dataset.path).filter(([ix]) => {
        const p = place(lay.list, g, ix);
        return p.y + g.itemH > vt + 1 && p.y < vb - 1;
      }).sort((x, y) => x[0] - y[0]).map(([, n]) => n.dataset.path);
    }
    return {
      el: view, head, box,
      set,
      refresh: q => set(q, true),
      window: () => { const [vt, vb] = viewport(); const [a, b] = g ? span(lay.list, g, vt, vb) : [0, 0]; return [Math.max(0, a - MARGIN), Math.min(meta ? meta.total : 0, b + MARGIN)]; },
      scrollTop: v => { if (o.scroller) return 0; if (typeof v === "number") view.scrollTop = v; return view.scrollTop; },
      stats: () => ({ dom: nodes.size, maxDom: st.maxDom, fetches: st.fetches, renders: st.renders, total: meta ? meta.total : 0, rowH: g ? g.itemH : 0, cols: g ? g.cols : 0, itemW: g ? Math.round(g.itemW) : 0, widths: [], fr: { n: 0, p95: 0, max: 0, o50: 0 } }),
      visiblePaths,
      geometry: () => g,
      // the table's P4 cell-editing surface: not offered in cards / list (read-only)
      hold() {}, release() {}, select() {}, tdOf: () => null, repaint() { render(); }, moving: () => false, selected: () => null,
      columns: () => (meta && meta.columns || []).slice(),
      destroy() { epoch++; if (raf) cancelAnimationFrame(raf); clearTimeout(idle); if (scroller.removeEventListener) scroller.removeEventListener("scroll", onScrollGate); if (ro) { try { ro.disconnect(); } catch (_) {} } if (io) { try { io.disconnect(); } catch (_) {} } view.remove(); nodes.clear(); free.length = 0; },
    };
  }

  /* ---------------------------------------------------------------- cards */
  const PAD = 12, GAP = 12;                 // container padding / grid gap (recon ui-d00: 12 px)
  const TITLE_H = 35, PROP_H = 48;          // title block, one label + value block (recon ui-d00: 179 px card with 3 properties)
  const lay = q => Object.assign({ image: null, imageFit: "cover", imageAspectRatio: 1, cardSize: 200 }, q && q.layout || {});

  function geometry(w, q) {
    const L = lay(q);
    const min = Math.max(50, Math.min(800, Number(L.cardSize) || 200));
    const inner = Math.max(1, w - 2 * PAD);
    const cols = Math.max(1, Math.floor((inner + GAP) / (min + GAP)));
    const itemW = Math.max(1, (inner - (cols - 1) * GAP) / cols);
    const ratio = Math.max(0.25, Math.min(4, Number(L.imageAspectRatio) || 1));
    const cover = L.image ? Math.round(ratio * itemW) : 0;
    const n = Math.max(0, (q.columns || []).length - 1);
    return { cols, itemW, itemH: cover + TITLE_H + n * PROP_H, cover, gap: GAP, padX: PAD, padTop: PAD, padBottom: PAD, groupH: 44, overscan: 1 };
  }

  /* one cover (BASES-UI-27): local image -> <img>, hex -> colour fill, missing -> blank, remote / outside -> D-1 placeholder (no src) */
  function paintCover(c, cv, ctx) {
    const fit = lay(ctx.meta).imageFit === "contain" ? "contain" : "cover";
    c.classList.add("mod-" + fit);
    c.style.height = ctx.g.cover + "px";
    if (!cv || cv.k === "none") { c.classList.add("is-empty"); return; }
    if (cv.k === "color") { if (HEX.test(String(cv.v))) { c.style.backgroundColor = cv.v; c.classList.add("mod-color"); } else c.classList.add("is-empty"); return; }
    if (cv.k === "img") {
      const src = cv.path ? (ctx.o.imgSrc ? ctx.o.imgSrc(cv.path) : null) : cv.src || null;
      if (!src) { c.classList.add("is-empty"); return; }
      const i = el("img", "bases-image");
      i.loading = "lazy"; i.decoding = "async"; i.alt = ""; i.referrerPolicy = "no-referrer"; i.draggable = false;
      i.style.objectFit = fit;
      i.src = src;
      c.appendChild(i);
      return;
    }
    // blocked (D-1): an inert, empty placeholder — nothing loadable in the DOM before consent
    const why = cv.blocked || "missing";
    const ph = el("span", "bases-image-blocked mod-cover");
    ph.dataset.blocked = why;
    ph.setAttribute("aria-label", ctx.tx("bases-img-blocked-" + why, why === "remote" ? "Remote image blocked" : why === "outside" ? "Image outside the vault" : why === "scheme" ? "Image not loaded" : "Image not found"));
    if (why === "remote") ph.title = ctx.tx("bases-img-blocked-hint", "Allow remote content in Settings › Bases to load it.");
    c.appendChild(ph);
  }

  /* is a cell model empty (missing value, UI-24: "—") */
  const empty = m => !m || (m.t === "check" ? m.on == null : m.t === "chips" ? !(m.chips || []).length : m.t === "img" ? false : m.v == null || String(m.v) === "");

  function paintValue(line, m, ctx, formula) {
    if (empty(m)) { line.className = "bases-cards-line bases-rendered-value mod-empty"; line.textContent = "—"; return; }
    const P = window.__osBasesTable && window.__osBasesTable.paintCell;
    if (P) P(line, m, ctx.o, formula); else line.textContent = String(m.v);
    line.className = "bases-cards-line bases-rendered-value" + (m.t === "check" ? " mod-checkbox" : "");
  }

  function card(n, ix, line, ctx) {
    n.className = "bases-cards-item" + (isMd(line.path) ? "" : " mod-muted");
    const q = ctx.meta, heads = q.headers || [], cells = line.cells || [];
    if (ctx.g.cover) { const c = el("div", "bases-cards-cover"); paintCover(c, line.cover, ctx); n.appendChild(c); }
    // the title = the first property of the order (file name by default); a click opens the note (UI-29)
    const t = el("div", "bases-cards-property mod-title");
    t.dataset.property = (q.columns || [])[0] || "";
    t.appendChild(el("div", "bases-cards-label", heads[0] || ""));
    const tl = el("div", "bases-cards-line", cells[0] ? (cells[0].v == null ? "" : String(cells[0].v)) : "");
    tl.tabIndex = -1;
    t.appendChild(tl);
    t.addEventListener("click", ev => { ev.preventDefault(); ev.stopPropagation(); if (ctx.o.onLink) ctx.o.onLink(line.path, ev); });
    t.addEventListener("auxclick", ev => { if (ev.button !== 1) return; ev.preventDefault(); if (ctx.o.onLink) ctx.o.onLink(line.path, ev); });
    n.appendChild(t);
    for (let i = 1; i < heads.length; i++) {
      const p = el("div", "bases-cards-property");
      p.dataset.property = (q.columns || [])[i] || "";
      const v = el("div", "bases-cards-line");
      paintValue(v, cells[i], ctx, (q.formula || [])[i]);
      p.append(el("div", "bases-cards-label", heads[i]), v);
      n.appendChild(p);
    }
  }

  function create(host, o) {
    const f = flow(host, o, { cls: "bases-cards-view", container: "bases-cards-container", itemCls: "bases-cards-item", geometry, item: card });
    return f;
  }

  Object.defineProperty(window, "__osBasesFlow", { configurable: true, enumerable: false, writable: false, value: { flow, blocks, span, place } });
  Object.defineProperty(window, "__osBasesCards", { configurable: true, enumerable: false, writable: false, value: { create, geometry, TITLE_H, PROP_H, GAP, PAD } });
})();
