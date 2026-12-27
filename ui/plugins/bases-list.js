// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* Bases list view (goal bases-p5, SPEC §2.7 BASES-UI-30, written keys BASES-FMT-48). Read-only, virtual.
   Clean room: written from the SPEC and our own black-box recon (ui/SPEC-ui.md §D); no stock code.

   DOM (stock class names, BASES-UI-30):
     div.bases-view.bases-list-view
       div.bases-list-container.show-indentation-guide (height = the whole flow; items absolutely positioned, RECYCLED)
         div.bases-group-heading (grouped views)
         div.bases-list-item[data-path] > div.bases-list-item-properties
           > span.bases-list-property{ span.list-bullet | span.list-number, span.bases-rendered-value }, span.bases-list-separator, ...
   One line per note: marker, the first property (the note link) then the other properties joined by the
   separator (default ", "); missing values are left out. markers: bullet (default) / number / none.
   indentProperties: every further property on its own line, indented under the first.
   The virtual flow is window.__osBasesFlow (bases-cards.js), one column, fixed item height.
   This file defines window.__osBasesList and runs nothing else at load. */
(function () {
  "use strict";
  const LINE_H = 24;                         // one list line (recon ui-d10: ~23-24 px pitch)
  const PAD_X = 16, PAD_Y = 8;
  const el = (tag, cls, txt) => { const e = document.createElement(tag); if (cls) e.className = cls; if (txt != null) e.textContent = txt; return e; };
  const lay = q => Object.assign({ markers: "bullet", indentProperties: false, separator: ", " }, q && q.layout || {});
  const empty = m => !m || (m.t === "check" ? m.on == null : m.t === "chips" ? !(m.chips || []).length : m.t === "img" ? false : m.v == null || String(m.v) === "");
  const isMd = p => /\.md$/i.test(String(p || ""));

  function geometry(w, q) {
    const L = lay(q), n = Math.max(1, (q.columns || []).length);
    const lines = L.indentProperties ? n : 1;
    return { cols: 1, itemW: Math.max(1, w - 2 * PAD_X), itemH: lines * LINE_H, gap: 0, padX: PAD_X, padTop: PAD_Y, padBottom: PAD_Y, groupH: 36, overscan: 4 };
  }

  function value(m, o, formula) {
    const v = el("span", "bases-rendered-value markdown-rendered");
    const P = window.__osBasesTable && window.__osBasesTable.paintCell;
    if (P) { P(v, m, o, formula); v.className = "bases-rendered-value markdown-rendered" + (m && m.t === "check" ? " mod-checkbox" : ""); }
    else v.textContent = m && m.v != null ? String(m.v) : "";
    return v;
  }

  function item(n, ix, line, ctx) {
    const q = ctx.meta, L = lay(q), cells = line.cells || [], cols = q.columns || [];
    n.className = "bases-list-item" + (isMd(line.path) ? "" : " mod-muted") + (L.indentProperties ? " mod-indent" : "");
    const props = el("div", "bases-list-item-properties");
    // the first property: the marker + the note (a link to it whatever the column shows)
    const first = el("span", "bases-list-property mod-first");
    first.dataset.property = cols[0] || "";
    if (L.markers === "number") first.appendChild(el("span", "list-number", (ctx.ord + 1) + "."));
    else if (L.markers !== "none") first.appendChild(el("span", "list-bullet"));
    const c0 = cells[0];
    const m0 = c0 && c0.t === "link" ? c0 : { t: "link", v: c0 && c0.v != null && String(c0.v) !== "" ? String(c0.v) : String(line.path).split("/").pop(), path: line.path };
    first.appendChild(value(m0, ctx.o, false));
    props.appendChild(first);
    const sep = L.separator == null ? ", " : String(L.separator);
    for (let i = 1; i < cells.length; i++) {
      if (empty(cells[i])) { if (L.indentProperties) props.appendChild(el("span", "bases-list-property is-empty")); continue; }
      if (!L.indentProperties) props.appendChild(el("span", "bases-list-separator", sep));
      const p = el("span", "bases-list-property");
      p.dataset.property = cols[i] || "";
      p.appendChild(value(cells[i], ctx.o, (q.formula || [])[i]));
      props.appendChild(p);
    }
    n.appendChild(props);
  }

  function create(host, o) {
    const F = window.__osBasesFlow;
    const f = F.flow(host, o, { cls: "bases-list-view", container: "bases-list-container show-indentation-guide", itemCls: "bases-list-item", geometry, item });
    return f;
  }

  Object.defineProperty(window, "__osBasesList", { configurable: true, enumerable: false, writable: false, value: { create, geometry, LINE_H } });
})();
