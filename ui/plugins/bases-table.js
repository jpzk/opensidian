// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* Bases table view (goal bases-p2, SPEC §2.6 + §4.6). Read-only, virtual.
   Clean room: written from the SPEC (BASES-UI-16..23, 45, 47, 48, SEM-21) and our own black-box
   recon (DOM class names observed in DevTools); no stock code.

   DOM (stock class names, so theme selectors apply, BASES-UI-16):
     div.bases-view (THE scroll container; .is-grouped when grouped, UI-47)
       div.bases-thead (position: sticky, UI-17) > div.bases-tr > div.bases-td[.mod-implicit]
         > div.bases-table-header{ -label > (ƒ icon) -name, -sort, -resizer }
       div.bases-table-container > div.bases-table > div.bases-tbody (height = total × row height)
         > div.bases-tr (absolutely positioned, RECYCLED) > div.bases-td > div.bases-table-cell
           group lines: div.bases-tr.bases-group-heading{ div.bases-group-property, div.bases-group-value }
       div.bases-table-summary (the all-rows footer; position: sticky bottom, UI-19)
   VIRTUAL (§4.6): fixed row height (--bases-table-row-height, 30 px); render
   [first - OVERSCAN, last + OVERSCAN] with OVERSCAN 8 => <= ~45 row nodes at any window
   size. Only the lines on screen (plus a margin) are fetched (bases_query window), so
   IPC is O(visible). Row nodes are recycled: a scroll re-binds existing nodes.
   Cell models come from Rust (basescmd.rs cell_json) and are painted with
   textContent / properties only: never innerHTML of vault text.
   This file defines window.__osBasesTable and runs nothing else at load. */
(function () {
  "use strict";
  const OVERSCAN = 8;          // §4.6
  const OVERSCAN_EMBED = 3;    // an embed (o.scroller) binds against the note scroller: <= 45 rows up to an 1110 px note pane (BASES-UI-35)
  const MARGIN = 40;           // lines fetched beyond the rendered window (fewer IPC round trips while scrolling)
  const MIN_W = 40, MAX_W = 300;   // --bases-table-column-min/max-width (UI-37)
  const PAD = 16;              // cell padding (8 + 8) used by the width estimate

  const el = (tag, cls, txt) => { const e = document.createElement(tag); if (cls) e.className = cls; if (txt != null) e.textContent = txt; return e; };
  const isNum = s => /^[-+]?(\d{1,3}(,\d{3})+|\d+)(\.\d+)?(e[-+]?\d+)?%?$/i.test(String(s).trim());
  const isMd = p => /\.md$/i.test(String(p || ""));

  /* one cell -> its DOM (into an existing .bases-table-cell). m = {t, v, ...} from bases_query */
  function paintCell(cell, m, o, formula) {
    cell.textContent = "";
    cell.className = "bases-table-cell bases-metadata-value metadata-property-value";
    if (!m) return;
    const t = m.t;
    if (t === "check") {
      const b = el("input", "metadata-input-checkbox");
      b.type = "checkbox"; b.disabled = !o.edit; b.tabIndex = -1;   // P4: with the cell editor (o.edit) a click toggles it, else read-only
      if (m.on === true) b.checked = true;
      else if (m.on === false) b.checked = false;
      else b.indeterminate = true;           // missing (UI-23)
      b.dataset.state = m.on === true ? "on" : m.on === false ? "off" : "mixed";
      cell.appendChild(b);
      cell.classList.add("mod-checkbox");
    } else if (t === "chips") {
      const w = el("div", "multi-select-container");
      for (const c of m.chips || []) w.appendChild(el("span", "multi-select-pill", String(c)));
      cell.appendChild(w);
    } else if (t === "link") {
      if (m.path) {
        const a = el("a", "internal-link", m.v);
        a.dataset.href = m.path;
        a.href = "#"; a.draggable = false;
        a.addEventListener("click", ev => { ev.preventDefault(); ev.stopPropagation(); if (o.onLink) o.onLink(m.path, ev); });
        a.addEventListener("auxclick", ev => { if (ev.button !== 1) return; ev.preventDefault(); if (o.onLink) o.onLink(m.path, ev); });
        cell.appendChild(a);
      } else cell.appendChild(el("span", "internal-link is-unresolved", m.v));
    } else if (t === "img") {
      // D-1: a source only for a vault image or an allowed remote URL; everything else is the placeholder
      const src = m.path ? (o.imgSrc ? o.imgSrc(m.path) : null) : m.src || null;
      if (src) {
        const i = el("img", "bases-image");
        i.loading = "lazy"; i.decoding = "async"; i.alt = ""; i.referrerPolicy = "no-referrer";
        i.src = src;
        cell.appendChild(i);
      } else {
        const why = m.blocked || "missing";
        const ph = el("span", "bases-image-blocked", o.tx("bases-img-blocked-" + why,
          why === "remote" ? "Remote image blocked" : why === "outside" ? "Image outside the vault" : why === "scheme" ? "Image not loaded" : "Image not found"));
        ph.dataset.blocked = why;
        ph.title = why === "remote" ? o.tx("bases-img-blocked-hint", "Allow remote content in Settings › Bases to load it.") : "";
        cell.appendChild(ph);
      }
    } else if (t === "err") {
      cell.appendChild(el("span", "bases-cell-error", m.v));
    } else {
      cell.textContent = m.v == null ? "" : String(m.v);
      if (formula && isNum(m.v)) cell.classList.add("mod-number");   // UI-21: formula numbers right-aligned
    }
  }

  /* width estimate of the not-sized columns: header + the first window's texts, clamped (FMT-67:
     columnSize wins; the last unsized column takes the rest of the row) */
  let measCtx = null;
  function textW(s, font) {
    if (!measCtx) { try { measCtx = document.createElement("canvas").getContext("2d"); } catch (_) { measCtx = null; } }
    if (!measCtx) return String(s).length * 7;
    measCtx.font = font;
    return measCtx.measureText(String(s)).width;
  }

  function create(host, o) {
    o = Object.assign({ tx: (id, en) => en }, o || {});
    const view = el("div", "bases-view");
    const thead = el("div", "bases-thead");
    const headRow = el("div", "bases-tr");
    thead.appendChild(headRow);
    const cont = el("div", "bases-table-container");
    const table = el("div", "bases-table");
    const tbody = el("div", "bases-tbody");
    table.appendChild(tbody); cont.appendChild(table);
    const foot = el("div", "bases-table-summary");
    foot.hidden = true;
    view.append(thead, cont, foot);
    if (o.scroller) view.classList.add("is-embedded");   // BASES-UI-35: grows to its content, header not sticky, the NOTE scrolls
    host.appendChild(view);
    const OVER = o.scroller ? OVERSCAN_EMBED : OVERSCAN;

    let meta = null;          // last query result (headers, columns, total, ...)
    let cache = new Map();    // line index -> line
    let epoch = 0;            // bumps on every set(): stale fetches are dropped
    let pending = null;       // [from, to] in flight
    let rowH = 30;
    const pool = [];          // recycled row nodes {node, ix, key}
    let raf = 0;
    const st = { fetches: 0, renders: 0, maxDom: 0, fr: [] };
    /* frame meter (census builds only, harness phase basesperf §6.4): while the table scrolls,
       every animation-frame interval is kept (last 2000) -> stats().fr = n / p95 / max / frames > 50 ms.
       Off in shipped launches (the census flag is injected only with OPENSIDIAN_CENSUS=1; a release build has none) */
    const FR_ON = /*#census*/window.__OS_CENSUS === true || /*#/census*/false;
    let frLast = 0, frUntil = 0, frRaf = 0;
    const frNow = () => (typeof performance !== "undefined" && performance.now ? performance.now() : Date.now());
    function frTick(t) {
      frRaf = 0;
      if (frLast) { st.fr.push(t - frLast); if (st.fr.length > 2000) st.fr.shift(); }
      if (frNow() < frUntil) { frLast = t; frRaf = requestAnimationFrame(frTick); } else { frLast = 0; if (o.onScrollIdle) o.onScrollIdle(); }   // census: republish after a scroll burst
    }
    const frKick = () => { frUntil = frNow() + 250; if (!frRaf) frRaf = requestAnimationFrame(frTick); };
    function frStats() {
      const a = st.fr.slice().sort((x, y) => x - y), n = a.length;
      if (!n) return { n: 0, p95: 0, max: 0, o50: 0 };
      return { n, p95: Math.round(a[Math.min(n - 1, Math.ceil(n * 0.95) - 1)]), max: Math.round(a[n - 1]), o50: a.filter(v => v > 50).length };
    }
    /* the row paths painted inside the scroller's visible box, top to bottom (census: live checks) */
    function visiblePaths() {
      const vr = view.getBoundingClientRect(), hh = thead.getBoundingClientRect().height || 0;
      return pool.filter(r => !r.node.hidden && r.node.dataset.path).map(r => [r.ix, r.node]).filter(([, n]) => {
        const b = n.getBoundingClientRect(); return b.bottom > vr.top + hh + 1 && b.top < vr.bottom - 1;
      }).sort((a, b) => a[0] - b[0]).map(([, n]) => n.dataset.path);
    }

    const readRowH = () => {
      const v = parseFloat(getComputedStyle(view).getPropertyValue("--bases-table-row-height"));
      return Number.isFinite(v) && v > 0 ? v : 30;
    };

    function header(m) {
      headRow.textContent = "";
      (m.headers || []).forEach((h, i) => {
        const col = (m.columns || [])[i] || "";
        const td = el("div", "bases-td" + (col === "file.name" ? " mod-implicit" : ""));
        td.dataset.property = col;
        const hd = el("div", "bases-table-header");
        const lab = el("div", "bases-table-header-label");
        if ((m.formula || [])[i]) { const ic = el("span", "bases-table-header-icon mod-formula", "ƒ"); ic.setAttribute("aria-hidden", "true"); lab.appendChild(ic); }
        lab.appendChild(el("div", "bases-table-header-name", h));
        hd.append(lab, el("div", "bases-table-header-sort"), el("div", "bases-table-header-resizer"));
        td.appendChild(hd);
        headRow.appendChild(td);
      });
    }

    function grid(m) {
      const n = (m.headers || []).length;
      let font = "13px sans-serif";
      try { const cs = getComputedStyle(view); font = (parseFloat(cs.fontSize) * 0.875).toFixed(2) + "px " + cs.fontFamily; } catch (_) {}
      const ws = [];
      let lastFree = -1;
      for (let i = 0; i < n; i++) {
        const fixed = (m.widths || [])[i];
        if (typeof fixed === "number" && fixed > 0) { ws.push(Math.round(fixed)); continue; }
        let w = textW(m.headers[i], font) + PAD + ((m.formula || [])[i] ? 16 : 0);
        for (const l of m.lines || []) if (l.k === "row" && l.cells[i]) {
          const c = l.cells[i];
          const s = c.t === "chips" ? (c.chips || []).join("    ") : c.t === "check" ? "xx" : c.v;
          w = Math.max(w, textW(s, font) + PAD);
        }
        ws.push(Math.round(Math.min(MAX_W, Math.max(MIN_W, w))));
        lastFree = i;
      }
      // a phone keeps the first column in view while the rest is swiped (bases.css, .is-mobile): it may take 45% of the
      // screen at most, whatever width the file names, so the others stay readable. Display only, nothing is saved.
      let phone = false;
      try { phone = n > 1 && document.body.classList.contains("is-mobile"); } catch (_) {}
      const first = phone ? "min(" + ws[0] + "px, 45vw)" : "";
      const tpl = ws.map((w, i) => first && i === 0 ? first : i === n - 1 && lastFree === n - 1 ? "minmax(" + w + "px, 1fr)" : w + "px").join(" ");
      view.style.setProperty("--bases-grid", tpl || "1fr");
      const sum = ws.reduce((a, b) => a + b, 0);
      view.style.setProperty("--bases-min-width", first ? "calc(" + (sum - ws[0]) + "px + " + first + ")" : sum + "px");
      st.widths = ws;
    }

    function footer(m) {
      foot.textContent = "";
      foot.hidden = !m.footer;
      if (!m.footer) return;
      const tr = el("div", "bases-tr");
      for (const c of m.footer) {
        const td = el("div", "bases-td bases-table-summary-cell");
        td.appendChild(el("div", "summary-content", c));
        tr.appendChild(td);
      }
      foot.appendChild(tr);
    }

    function bindRow(r, ix, line) {
      const key = line ? ix + ":" + (line.k === "row" ? line.path : line.k) : ix + ":-";
      r.node.style.transform = "translateY(" + ix * rowH + "px)";
      r.node.hidden = false;
      r.node.dataset.ix = ix;
      if (r.key === key && r.line === line) return;
      r.key = key; r.line = line; r.ix = ix;
      const n = r.node;
      // the open cell editor's td stays IN PLACE when its own row is re-bound (a detach would blur it = a commit)
      const keepTd = held && line && line.k === "row" && line.path === held.path && held.el.parentNode && held.el.parentNode.parentNode === n ? held.el.parentNode : null;
      if (keepTd) { for (const c of [...n.children]) if (c !== keepTd) n.removeChild(c); }
      else {
        const had = held && held.el.parentNode && held.el.parentNode.parentNode === n;   // the editor's row now shows another line: it moves
        if (had) held.moving = true;
        try { n.textContent = ""; } finally { if (had) held.moving = false; }
      }
      r.keepTd = keepTd;
      n.className = "bases-tr";
      delete n.dataset.path;
      if (!line) { n.classList.add("is-loading"); return; }
      if (line.k === "group") {
        n.classList.add("bases-group-heading");
        const s = String(line.text), k = s.indexOf(" = ");
        n.append(el("div", "bases-group-property", k >= 0 ? s.slice(0, k) : ""), el("div", "bases-group-value", k >= 0 ? s.slice(k + 3) : s));
        return;
      }
      if (line.k === "sum") {
        n.classList.add("bases-table-group-summary");
        for (const c of line.cells) { const td = el("div", "bases-td bases-table-summary-cell"); td.appendChild(el("div", "summary-content", c)); n.appendChild(td); }
        return;
      }
      n.dataset.path = line.path;
      if (!isMd(line.path)) n.classList.add("mod-muted");    // non-md rows muted (UI-23, UI-4)
      const keep = r.keepTd;
      let after = false;
      line.cells.forEach((m, ci) => {
        if (held && held.path === line.path && held.ci === ci) {
          // the open cell editor survives a re-query / scroll re-bind (SEM-17: unrelated writes do not disturb it)
          if (keep) { after = true; return; }
          const td = el("div", "bases-td is-editing");
          td.tabIndex = -1; td.dataset.ci = ci;
          held.moving = true;
          try { td.appendChild(held.el); n.appendChild(td); } finally { held.moving = false; }
          if (o.editMoved) o.editMoved();
          return;
        }
        const td = el("div", "bases-td");
        if (o.edit) { td.tabIndex = -1; td.dataset.ci = ci; if (sel && sel.path === line.path && sel.ci === ci) td.classList.add("is-selected"); }
        const cell = el("div", "bases-table-cell");
        paintCell(cell, m, o, (meta.formula || [])[ci]);
        td.appendChild(cell);
        if (keep && !after) n.insertBefore(td, keep); else n.appendChild(td);
      });
    }

    /* P4 cell editing (goal bases-p4): with o.edit(info) every click / double click / right click / key / hover on a
       body cell is handed over as {kind, path, ci, col, m, td, ev}; the editor itself lives in bases-cells.js.
       hold(path, ci, el): that cell shows el (the open editor) through every re-bind until release(). */
    let held = null, sel = null, keepFocus = false;
    function refocus() {
      if (!keepFocus || !sel) return;
      let a = null; try { a = document.activeElement; } catch (_) { return; }
      if (a && a !== document.body && a.isConnected !== false) return;   // something else holds the keyboard
      const td = tdOf(sel.path, sel.ci);
      if (td && !td.classList.contains("is-editing") && typeof td.focus === "function") try { td.focus({ preventScroll: true }); } catch (_) {}
    }
    const cellOf = ev => {
      const t = ev.target, td = t && t.closest ? t.closest(".bases-td") : null;
      if (!td || !tbody.contains(td)) return null;
      const tr = td.parentNode, path = tr && tr.dataset ? tr.dataset.path : null;
      if (!path) return null;
      const r = pool.find(p => p.node === tr);
      const ci = Array.prototype.indexOf.call(tr.children, td);
      const line = r && r.line && r.line.k === "row" ? r.line : null;
      return { path, ci, col: (meta && meta.columns || [])[ci] || "", m: line ? line.cells[ci] : null, td, ev, link: !!(t.closest && t.closest(".internal-link")) };
    };
    if (o.edit) {
      const hand = kind => ev => { const c = cellOf(ev); if (c) { c.kind = kind; o.edit(c); } };
      tbody.addEventListener("click", hand("click"));
      tbody.addEventListener("dblclick", hand("dbl"));
      tbody.addEventListener("contextmenu", hand("context"));
      tbody.addEventListener("keydown", hand("key"));
      tbody.addEventListener("mouseover", hand("hover"));
      // a selected cell keeps the keyboard through re-binds: a write re-queries and re-creates the row's tds, which drops
      // focus to <body> (Ctrl+Z / Enter would then reach no cell). focusin on a td arms it; a pointer press or a focus move
      // outside the table disarms it; render() hands focus back to the selected td while armed and nothing else holds it.
      tbody.addEventListener("focusin", ev => { keepFocus = !!(ev.target && ev.target.closest && ev.target.closest(".bases-td")); });
      tbody.addEventListener("focusout", ev => { if (ev.relatedTarget && !tbody.contains(ev.relatedTarget)) keepFocus = false; });
      try { document.addEventListener("mousedown", ev => { if (!tbody.contains(ev.target)) keepFocus = false; }, true); } catch (_) {}
    }
    function hold(path, ci, node) { held = node ? { path, ci, el: node } : null; }
    function release() { held = null; }
    function select(path, ci) {
      sel = path == null ? null : { path, ci };
      for (const r of pool) for (const td of r.node.children) if (td.classList) td.classList.toggle("is-selected", !!sel && r.node.dataset.path === sel.path && +td.dataset.ci === sel.ci);
    }
    /* the live td of (path, ci) when its row is painted, else null */
    function tdOf(path, ci) {
      for (const r of pool) if (!r.node.hidden && r.node.dataset.path === path) return r.node.children[ci] || null;
      return null;
    }
    function repaint(path) { for (const r of pool) if (r.node.dataset.path === path) r.key = null; if (raf) { cancelAnimationFrame(raf); raf = 0; } render(); }   // synchronous: the caller focuses the fresh td

    /* the visible rows. Embed: the part of the note scroller's box lying over the tbody (no inner scrollbar, §4.6);
       an embed far off screen binds none */
    function range() {
      let top, vh;
      if (o.scroller) {
        const br = tbody.getBoundingClientRect(), sr = o.scroller.getBoundingClientRect();
        top = Math.max(0, sr.top - br.top);
        vh = live ? Math.max(0, Math.min(sr.bottom, br.bottom) - Math.max(sr.top, br.top)) : 0;
      } else { top = view.scrollTop - (cont.offsetTop || 0); vh = view.clientHeight || 600; }
      const total = meta ? meta.total : 0;
      const first = Math.max(0, Math.floor(top / rowH) - OVER);
      const last = vh > 0 ? Math.min(total, Math.ceil((top + vh) / rowH) + OVER) : first;
      return [first, Math.max(first, last)];
    }

    function render() {
      raf = 0;
      if (!meta) return;
      st.renders++;
      const [a, b] = range();
      const want = b - a;
      while (pool.length < want) { const node = el("div", "bases-tr"); node.style.position = "absolute"; tbody.appendChild(node); pool.push({ node, ix: -1, key: null, line: null }); }
      // keep nodes whose index stays in range (no re-paint), re-bind the rest
      const byIx = new Map();
      const free = [];
      for (const r of pool) { if (r.ix >= a && r.ix < b && !byIx.has(r.ix)) byIx.set(r.ix, r); else free.push(r); }
      let missing = false;
      for (let ix = a; ix < b; ix++) {
        const line = cache.get(ix);
        if (!line) missing = true;
        const r = byIx.get(ix) || free.pop();
        bindRow(r, ix, line || null);
      }
      for (const r of free) { r.node.hidden = true; r.ix = -1; r.key = null; r.line = null; }
      // pool never exceeds the largest window seen; trim when the window shrinks a lot
      for (let i = pool.length - 1; i >= 0 && pool.length > want + OVER * 2; i--) if (pool[i].node.hidden) { pool[i].node.remove(); pool.splice(i, 1); }
      st.maxDom = Math.max(st.maxDom, domRows());
      refocus();
      if (missing) fetch(Math.max(0, a - MARGIN), Math.min(meta.total, b + MARGIN));
      else {
        // prefetch when the cached margin runs low
        const lo = Math.max(0, a - OVER * 2), hi = Math.min(meta.total, b + OVER * 2);
        if (!cache.has(lo) || !cache.has(hi - 1)) fetch(Math.max(0, a - MARGIN), Math.min(meta.total, b + MARGIN));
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
    const scroller = o.scroller || view;
    // embeds: the note scroller drives the window only while the table is near the viewport (IntersectionObserver, §4.6)
    let io = null, live = true;
    if (o.scroller && typeof IntersectionObserver === "function") {
      live = false;
      io = new IntersectionObserver(es => { for (const e of es) live = e.isIntersecting; schedule(); }, { root: o.scroller, rootMargin: "400px 0px" });
      try { io.observe(view); } catch (_) { live = true; }
    }
    const onScroll = () => { if (live) schedule(); };
    scroller.addEventListener("scroll", onScroll, { passive: true });
    if (FR_ON) scroller.addEventListener("scroll", frKick, { passive: true });
    let ro = null;
    if (typeof ResizeObserver === "function") { ro = new ResizeObserver(schedule); try { ro.observe(view); } catch (_) {} }

    /* set(q): a fresh result (open, live re-query). keepCols: the columns stay as sized (live update /
       scroll re-sync), so a re-query never makes the table jump */
    function set(q, keepCols) {
      epoch++; pending = null;
      const sameCols = meta && keepCols && JSON.stringify(meta.columns) === JSON.stringify(q.columns) && JSON.stringify(meta.widths) === JSON.stringify(q.widths);
      meta = q;
      cache = new Map();
      (q.lines || []).forEach((l, i) => cache.set((q.from || 0) + i, l));
      rowH = readRowH();
      view.classList.toggle("is-grouped", (q.lines || []).some(l => l.k === "group") || !!q.grouped);
      header(q);
      if (!sameCols) grid(q);
      tbody.style.height = q.total * rowH + "px";
      tbody.style.position = "relative";
      footer(q);
      for (const r of pool) { r.key = null; r.line = null; }
      render();
    }

    function domRows() { let n = 0; for (const r of pool) if (!r.node.hidden) n++; return n; }

    return {
      el: view,
      set,
      refresh: q => set(q, true),
      window: () => { const [a, b] = range(); return [Math.max(0, a - MARGIN), Math.min(meta ? meta.total : 0, b + MARGIN)]; },
      scrollTop: v => { if (o.scroller) return 0; if (typeof v === "number") view.scrollTop = v; return view.scrollTop; },
      stats: () => ({ dom: domRows(), maxDom: st.maxDom, fetches: st.fetches, renders: st.renders, total: meta ? meta.total : 0, rowH, widths: st.widths || [], fr: frStats() }),
      visiblePaths,
      // P4 cell editing (bases-cells.js)
      hold, release, select, tdOf, repaint,
      moving: () => !!(held && held.moving),
      selected: () => (sel ? Object.assign({}, sel) : null),
      columns: () => (meta && meta.columns || []).slice(),
      head: thead,
      destroy() { epoch++; if (raf) cancelAnimationFrame(raf); if (frRaf) cancelAnimationFrame(frRaf); if (scroller.removeEventListener) { scroller.removeEventListener("scroll", onScroll); scroller.removeEventListener("scroll", frKick); } if (io) { try { io.disconnect(); } catch (_) {} } if (ro) { try { ro.disconnect(); } catch (_) {} } view.remove(); pool.length = 0; },
    };
  }

  Object.defineProperty(window, "__osBasesTable", { configurable: true, enumerable: false, writable: false, value: { create, paintCell, OVERSCAN } });
})();
