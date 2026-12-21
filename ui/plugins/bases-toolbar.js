// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* Bases toolbar editors (goal bases-p3, SPEC §5 P3; BASES-UI-7..14, 55, FMT-32..37, 47, 48).
   Clean room: written from SPEC.md and our own black-box recon (DOM class names from the run8
   menu captures, recon/bases/fmt/evidence/uiw/run8-menus.json); no stock code.

   The menus (stock DOM): div.menu.bases-toolbar-menu.bases-toolbar-<kind>-menu
     > .menu-grabber, .modal-header > .modal-title (mobile only), .menu-scroll > content
   items: .bases-toolbar-menu-item > .bases-toolbar-menu-item-info{ -info-icon, -name }
   sections: .bases-toolbar-section > .bases-toolbar-section-header + .bases-toolbar-section-content
   form rows: .bases-toolbar-menu-form > .input-row{ .input-row-label, .input-row-content }

   WRITES: every change is one bases_edit call (Rust: D-3 span writer on the file's CURRENT bytes,
   vaultfs::write_atomic). OPENING a menu reads only (bases_view_conf) and writes nothing; Escape /
   a click outside closes it — a pending debounced write (sort, limit) is flushed on close, so a
   change the user made is kept, and a menu opened and closed without a change writes nothing
   (menu-escape-writes-nothing). Refused / dropped / parse errors show as the view's one-line
   notice and change nothing on disk.

   This file defines window.__osBasesToolbar and runs nothing else at load. */
(function () {
  "use strict";
  const el = (tag, cls, txt) => { const e = document.createElement(tag); if (cls) e.className = cls; if (txt != null) e.textContent = txt; return e; };
  const VIEW_ICON = { table: "table", cards: "grid-2x2", list: "list", kanban: "columns-3" };
  const TYPE_ICON = { text: "text", number: "hash", date: "calendar", datetime: "calendar-clock", list: "list", checkbox: "square-check-big", file: "info" };
  const LAYOUTS = [["table", "Table"], ["cards", "Cards"], ["list", "List"], ["kanban", "Kanban"]];
  const SORT_DEBOUNCE = 1200;   // FMT-32/47 v2: sort writes land ~1-3 s after the click
  const LIMIT_DEBOUNCE = 600;
  /* BASES-UI-14 v2: search folds case + diacritics (NFD, combining marks stripped) */
  const fold = s => { s = String(s == null ? "" : s).toLowerCase(); try { return s.normalize("NFD").replace(/[\u0300-\u036f]/g, ""); } catch (_) { return s; } };
  const bare = id => String(id || "").replace(/^note\./, "");   // FMT-32: sort / groupBy write the bare id

  /* clipboard as TSV: a copy command inside the click (its copy event carries the text), then
     navigator.clipboard as the fallback — the same path as the canvas Copy URL */
  function copyText(t) {
    let ok = false;
    const back = document.activeElement;
    const ta = el("textarea");
    ta.value = t; ta.setAttribute("readonly", "");
    ta.style.cssText = "position:fixed;left:-10000px;top:0;width:10px;height:10px;opacity:0";
    document.body.appendChild(ta);
    const on = e => { try { e.clipboardData.setData("text/plain", t); e.preventDefault(); ok = true; } catch (_) {} };
    document.addEventListener("copy", on, true);
    try { ta.focus(); ta.select(); ok = document.execCommand("copy") || ok; } catch (_) {}
    document.removeEventListener("copy", on, true);
    ta.remove();
    if (back && back !== document.body && back.isConnected && typeof back.focus === "function") try { back.focus({ preventScroll: true }); } catch (_) {}
    if (!ok && navigator.clipboard && typeof navigator.clipboard.writeText === "function") navigator.clipboard.writeText(t).catch(() => {});
    return ok;
  }

  function create(deps) {
    const { inv, tx, icon } = deps;
    const ic = (host, n) => { host.innerHTML = icon(n); return host; };
    let open = null;   // the one open menu {dom, anchor, close}

    /* ------------------------------------------------------------ popover plumbing */
    function closeMenu() { if (open) open.close(); }
    function popMenu(v, anchor, kind, title) {
      closeMenu();
      const dom = el("div", "menu bases-toolbar-menu bases-toolbar-" + kind + "-menu");
      dom.append(el("div", "menu-grabber"));
      const hd = el("div", "modal-header"); hd.append(el("div", "modal-title", title)); dom.append(hd);
      const body = el("div", "menu-scroll"); dom.append(body);
      const flush = [];
      const st = { dom, body, anchor, kind, flush, closed: false };
      const onKey = e => { if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); st.close(); } };
      const onDown = e => { if (!dom.contains(e.target) && !anchor.contains(e.target)) st.close(); };
      st.close = () => {
        if (st.closed) return; st.closed = true;
        document.removeEventListener("keydown", onKey, true); document.removeEventListener("mousedown", onDown, true);
        dom.remove(); anchor.classList.remove("has-active-menu");
        if (open === st) open = null;
        for (const f of flush.splice(0)) try { f(); } catch (e) { console.error("[bases] menu flush:", e); }
        v.changed();
      };
      document.addEventListener("keydown", onKey, true); document.addEventListener("mousedown", onDown, true);
      anchor.classList.add("has-active-menu");
      document.body.appendChild(dom);
      st.place = () => {
        const r = anchor.getBoundingClientRect(), W = window.innerWidth || 1280, H = window.innerHeight || 800;
        dom.style.top = Math.round(r.bottom + 4) + "px";
        dom.style.maxHeight = Math.max(120, Math.round(H - r.bottom - 12)) + "px";
        const w = dom.offsetWidth || 240;
        dom.style.left = Math.round(Math.max(8, Math.min(r.left, W - w - 8))) + "px";
      };
      st.place();
      open = st;
      return st;
    }
    /* a debounced write that also runs when the menu closes (flush) */
    function debounced(st, ms, fn) {
      let t = 0, args = null;
      const run = () => { if (!t) return; clearTimeout(t); t = 0; const a = args; args = null; fn(...a); };
      st.flush.push(run);
      const call = (...a) => { args = a; clearTimeout(t); t = setTimeout(run, ms); };
      call.flush = run;
      return call;
    }
    const menuItem = (iconName, name, cls) => {
      const it = el("div", "bases-toolbar-menu-item" + (cls ? " " + cls : ""));
      const info = el("div", "bases-toolbar-menu-item-info");
      info.append(ic(el("div", "bases-toolbar-menu-item-info-icon"), iconName), el("div", "bases-toolbar-menu-item-name", name));
      it.append(info);
      return it;
    };
    const searchBox = placeholder => {
      const c = el("div", "search-input-container mod-raised");
      const i = el("input"); i.type = "search"; i.spellcheck = false; i.placeholder = placeholder; i.setAttribute("enterkeyhint", "search");
      const clr = el("div", "search-input-clear-button");
      clr.addEventListener("click", () => { i.value = ""; i.dispatchEvent(new Event("input")); i.focus(); });
      c.append(i, clr);
      return [c, i];
    };
    const section = (head) => {
      const s = el("div", "bases-toolbar-section");
      s.append(el("div", "bases-toolbar-section-header", head));
      const c = el("div", "bases-toolbar-section-content"); s.append(c);
      const items = el("div", "bases-toolbar-items"); c.append(items);
      return [s, items, c];
    };
    const select = (cls, opts, value, placeholder) => {
      const s = el("select", "dropdown " + cls);
      if (placeholder != null) { const o = el("option", "", placeholder); o.value = ""; o.disabled = true; s.append(o); }
      for (const [val, label] of opts) { const o = el("option", "", label); o.value = val; s.append(o); }
      s.value = value == null ? "" : value;
      return s;
    };
    const dirOpts = () => [["ASC", tx("bases-dir-asc", "A → Z")], ["DESC", tx("bases-dir-desc", "Z → A")]];

    /* ------------------------------------------------------------ data */
    async function conf(v) {
      const c = await inv("bases_view_conf", { handle: v.handle, view: v.viewName || null, tz: v.tzName() });
      if (!c || c.error) throw new Error(c && c.error ? c.error.banner : "no view");
      c.vdoc = ((c.doc && c.doc.views) || [])[c.viewIx] || {};
      c.ref = { index: c.viewIx, name: c.view };
      c.byId = new Map(c.props.map(p => [p.id, p]));
      // the view's columns: `order` (normalised: bare note keys -> note.<k>)
      const norm = id => /^(file|formula|note)\./.test(String(id)) ? String(id) : "note." + id;
      c.order = (Array.isArray(c.vdoc.order) ? c.vdoc.order : []).map(norm);
      c.norm = norm;
      return c;
    }
    const propName = (c, id) => { const p = c.byId.get(c.norm(id)); return p ? p.name : bare(id); };
    /* picker value of a property id: file.* / formula.* as they are, note keys bare (FMT-32 writes the bare id) */
    const optVal = (c, id) => { const n = c.norm(id); return n.startsWith("note.") ? bare(n) : n; };
    const propOpts = c => c.props.map(p => [optVal(c, p.id), p.name]);

    /* one write; answers true when the file changed */
    async function write(v, op) {
      let r;
      try { r = await inv("bases_edit", { handle: v.handle, op }); }
      catch (e) { v.setNotice(tx("bases-write-error", "This change could not be saved: " + String(e && e.message || e), { error: String(e && e.message || e) })); v.changed(); return false; }
      const why = r && (r.refused || r.dropped || r.error);
      if (why) { v.setNotice(tx("bases-write-error", "This change could not be saved: " + why, { error: why })); v.changed(); return false; }
      if (r && r.def) v.meta = r.def;
      if (r && r.bytesWritten > 0) { v.writes = (v.writes || 0) + 1; await v.requery(true, false); }
      return r && r.bytesWritten > 0;
    }

    /* ------------------------------------------------------------ views menu (UI-8, UI-9, FMT-36, 48) */
    async function viewsMenu(v, anchor) {
      const c = await conf(v);
      const st = popMenu(v, anchor, "views", tx("bases-views-title", "Views"));
      const list = () => {
        st.body.textContent = "";
        const box = el("div", "bases-toolbar-menu-container"); st.body.append(box);
        const [sc, si] = searchBox(tx("bases-search-placeholder", "Search...")); box.append(sc);
        const items = el("div", "bases-toolbar-items"); box.append(items);
        const gv = el("div", "suggestion-group"); gv.dataset.group = "views";
        const ga = el("div", "suggestion-group"); ga.dataset.group = "actions";
        items.append(gv, ga);
        const views = (c.doc.views || []).map((x, i) => ({ i, name: x && x.name != null ? String(x.name) : tx("bases-view-default", "View"), type: x && x.type }));
        const paint = () => {
          gv.textContent = "";
          const q = fold(si.value.trim());
          for (const w of views) {
            if (q && !fold(w.name).includes(q)) continue;
            const it = menuItem(VIEW_ICON[w.type] || "table", w.name, "suggestion-item" + (w.i === c.viewIx ? " mod-active is-selected" : ""));
            it.dataset.view = String(w.i);
            const cfg = ic(el("div", "clickable-icon bases-toolbar-menu-item-icon"), "chevron-right");
            cfg.setAttribute("aria-label", tx("bases-configure-view", "Configure view"));
            cfg.addEventListener("click", e => { e.stopPropagation(); form(w.i); });
            it.append(cfg);
            it.addEventListener("click", () => { st.close(); v.switchView(w.name); });
            gv.append(it);
          }
        };
        si.addEventListener("input", paint);
        paint();
        const add = menuItem("plus", tx("bases-add-view", "Add view"), "suggestion-item");
        add.dataset.action = "add-view";
        // FMT-36: Add view appends `- type: table` + `name: View` at once, then opens its form
        add.addEventListener("click", async () => {
          const names = new Set(views.map(w => w.name));
          let name = tx("bases-view-default", "View"), n = 1;
          while (names.has(name)) name = tx("bases-view-default", "View") + " " + (++n);
          st.close();
          if (await write(v, { kind: "addView", type: "table", name })) v.switchView(name);
        });
        ga.append(add);
        si.focus();
        st.place();
      };
      /* Configure view (UI-9): Name, Layout, layout-specific rows; each change writes once */
      const form = i => {
        const x = (c.doc.views || [])[i] || {};
        const ref = { index: i, name: x.name != null ? String(x.name) : null };
        st.body.textContent = "";
        const f = el("div", "bases-toolbar-menu-form bases-view-config"); st.body.append(f);
        const back = menuItem("chevron-left", tx("bases-configure-view", "Configure view"), "bases-view-config-back");
        back.addEventListener("click", list);
        f.append(back);
        const row = (label, input) => { const r = el("div", "input-row"); r.append(el("div", "input-row-label", label)); const ct = el("div", "input-row-content"); ct.append(input); r.append(ct); f.append(r); return input; };
        const name = row(tx("bases-view-name", "Name"), el("input")); name.type = "text"; name.spellcheck = false; name.value = ref.name || "";
        name.addEventListener("change", async () => {
          const nv = name.value.trim(); if (!nv || nv === ref.name) return;
          if (await write(v, { kind: "renameView", view: ref, name: nv })) { if (v.viewName === ref.name) v.viewName = nv; ref.name = nv; v.paintToolbar(); }
        });
        const lay = row(tx("bases-view-layout", "Layout"), select("bases-view-layout", LAYOUTS.map(([k, en]) => [k, tx("bases-layout-" + k, en)]), x.type || "table"));
        lay.addEventListener("change", () => write(v, { kind: "viewKey", view: ref, key: "type", value: lay.value }));
        const key = (k, label, input, conv) => {
          row(label, input);
          input.addEventListener("change", () => { const val = conv(input); write(v, { kind: "viewKey", view: ref, key: k, value: val }); });
        };
        const num = (val, ph) => { const n = el("input"); n.type = "number"; n.placeholder = ph; if (val != null) n.value = String(val); return n; };
        const asNum = n => n.value.trim() === "" ? null : Number(n.value);
        if (x.type === "cards") {
          key("cardSize", tx("bases-cards-size", "Card size"), num(x.cardSize, "200"), asNum);
          const img = select("bases-cards-image", [["", tx("bases-none", "None")]].concat(c.props.filter(p => p.id.startsWith("note.") || p.id.startsWith("formula.")).map(p => [p.id, p.name])), x.image == null ? "" : c.norm(x.image));
          key("image", tx("bases-cards-image", "Image property"), img, s => s.value || null);
          key("imageFit", tx("bases-cards-fit", "Image fit"), select("bases-cards-fit", [["cover", tx("bases-fit-cover", "Cover")], ["contain", tx("bases-fit-contain", "Contain")]], x.imageFit || "cover"), s => s.value);
          key("imageAspectRatio", tx("bases-cards-ratio", "Image aspect ratio"), num(x.imageAspectRatio, "1"), asNum);
        } else if (x.type === "list") {
          key("markers", tx("bases-list-markers", "Markers"), select("bases-list-markers", [["bullet", tx("bases-markers-bullet", "Bullet")], ["number", tx("bases-markers-number", "Number")], ["none", tx("bases-markers-none", "None")]], x.markers || "bullet"), s => s.value);
          const ind = el("input"); ind.type = "checkbox"; ind.checked = x.indentProperties === true;
          key("indentProperties", tx("bases-list-indent", "Indent properties"), ind, b => b.checked);
          const sep = el("input"); sep.type = "text"; sep.value = x.separator != null ? String(x.separator) : ", ";
          key("separator", tx("bases-list-separator", "Property separator"), sep, s => s.value);
        }
        const acts = el("div", "bases-toolbar-menu-actions"); f.append(acts);
        const dup = menuItem("copy", tx("bases-duplicate-view", "Duplicate view")); acts.append(dup);
        dup.addEventListener("click", async () => { st.close(); const nn = (ref.name || tx("bases-view-default", "View")) + " 2"; if (await write(v, { kind: "duplicateView", view: ref, name: nn })) v.switchView(nn); });
        if ((c.doc.views || []).length > 1) {
          const del = menuItem("trash-2", tx("bases-delete-view", "Delete view"), "mod-warning"); acts.append(del);
          del.addEventListener("click", async () => { st.close(); if (await write(v, { kind: "removeView", view: ref }) && v.viewName === ref.name) v.switchView(null); });
        }
        name.focus(); name.select();   // UI-9: the name is preselected
        st.place();
      };
      list();
      return st;
    }

    /* ------------------------------------------------------------ results menu (UI-13, FMT-37) */
    async function resultsMenu(v, anchor) {
      const c = await conf(v);
      const st = popMenu(v, anchor, "results", v.countLabel());
      const f = el("div", "bases-toolbar-menu-form"); st.body.append(f);
      const r = el("div", "input-row"); f.append(r);
      r.append(el("div", "input-row-label", tx("bases-limit-label", "Limit number of results")));
      const ct = el("div", "input-row-content"); r.append(ct);
      const inp = el("input"); inp.type = "number"; inp.spellcheck = false; inp.placeholder = tx("bases-limit-placeholder", "e.g. 10"); inp.min = "1"; inp.step = "1";
      const cur = Number.isInteger(c.vdoc.limit) ? c.vdoc.limit : null;
      if (cur != null) inp.value = String(cur);
      ct.append(inp);
      const acts = el("div", "bases-toolbar-menu-actions"); st.body.append(acts);
      const all = menuItem("rotate-ccw", tx("bases-show-all", "Show all"), cur == null ? "mod-hidden" : ""); acts.append(all);
      let last = cur;
      const put = debounced(st, LIMIT_DEBOUNCE, async n => { if (n === last) return; last = n; all.classList.toggle("mod-hidden", n == null); await write(v, { kind: "limit", view: c.ref, limit: n }); });
      inp.addEventListener("input", () => { const s = inp.value.trim(), n = Number(s); if (s === "") put(null); else if (Number.isInteger(n) && n >= 1) put(n); });
      inp.addEventListener("keydown", e => { if (e.key === "Enter") put.flush(); });
      all.addEventListener("click", () => { if (last == null) return; inp.value = ""; put(null); put.flush(); st.close(); });
      const copy = menuItem("copy", tx("bases-copy-clipboard", "Copy to clipboard")); acts.append(copy);
      copy.addEventListener("click", async () => {
        st.close();
        try { const j = await inv("bases_csv", { handle: v.handle, view: v.viewName || null, search: v.search || null, tz: v.tzName(), tsv: true }); copyText(j.text); v.copied = j.rows; }
        catch (e) { v.setNotice(tx("bases-copy-error", "Could not copy: " + String(e && e.message || e), { error: String(e && e.message || e) })); }
        v.changed();
      });
      const exp = menuItem("file-down", tx("bases-export-csv", "Export CSV...")); acts.append(exp);
      exp.addEventListener("click", async () => {
        st.close();
        try { const p = await inv("bases_csv_export", { handle: v.handle, view: v.viewName || null, search: v.search || null, tz: v.tzName() }); if (p) v.exported = p; }
        catch (e) { v.setNotice(tx("bases-export-error", "Could not export: " + String(e && e.message || e), { error: String(e && e.message || e) })); }
        v.changed();
      });
      st.place();
      return st;
    }

    /* ------------------------------------------------------------ sort menu (UI-10 v2, FMT-32, 47) */
    async function sortMenu(v, anchor) {
      const c = await conf(v);
      const st = popMenu(v, anchor, "sort", tx("bases-tb-sort", "Sort"));
      const rows = (Array.isArray(c.vdoc.sort) ? c.vdoc.sort : []).filter(s => s && typeof s === "object" && s.property != null)
        .map(s => ({ property: String(s.property), direction: s.direction === "DESC" ? "DESC" : "ASC" }));
      let sent = JSON.stringify(rows);
      const save = debounced(st, SORT_DEBOUNCE, () => {
        const sort = rows.filter(r => r.property);    // an empty (Add sort) row is UI only (FMT-47 v2)
        const j = JSON.stringify(sort); if (j === sent) return; sent = j;
        write(v, { kind: "sort", view: c.ref, sort });
      });
      const [sec, items] = section(tx("bases-sort-by", "Sort by")); st.body.append(sec);
      let drag = -1;
      const paint = () => {
        items.textContent = "";
        rows.forEach((r, i) => {
          const it = el("div", "base-toolbar-sort-item"); it.draggable = true; it.dataset.index = String(i);
          const h = ic(el("div", "bases-sort-handle clickable-icon"), "grip-vertical");
          const box = el("div", "metadata-property bases-sort-property-container");
          const p = select("bases-sort-property", propOpts(c), r.property ? optVal(c, r.property) : "", tx("bases-property-placeholder", "Property"));
          const d = select("bases-sort-direction", dirOpts(), r.direction);
          p.addEventListener("change", () => { r.property = p.value; save(); });
          d.addEventListener("change", () => { r.direction = d.value; save(); });
          box.append(p, d);
          const del = ic(el("div", "clickable-icon bases-sort-remove"), "trash-2");
          del.setAttribute("aria-label", tx("bases-remove", "Remove"));
          del.addEventListener("click", () => { rows.splice(i, 1); paint(); save(); });
          it.addEventListener("dragstart", e => { drag = i; try { e.dataTransfer.effectAllowed = "move"; e.dataTransfer.setData("text/plain", String(i)); } catch (_) {} });
          it.addEventListener("dragover", e => { if (drag >= 0) e.preventDefault(); });
          it.addEventListener("drop", e => { e.preventDefault(); if (drag < 0 || drag === i) return; const [m] = rows.splice(drag, 1); rows.splice(i, 0, m); drag = -1; paint(); save(); });
          it.append(h, box, del);
          items.append(it);
        });
      };
      paint();
      const acts = el("div", "bases-toolbar-menu-actions"); st.body.append(acts);
      const add = menuItem("plus", tx("bases-add-sort", "Add sort")); acts.append(add);
      add.addEventListener("click", () => { rows.push({ property: "", direction: "ASC" }); paint(); st.place(); });
      st.place();
      return st;
    }

    /* ------------------------------------------------------------ group menu (UI-55, FMT-33) */
    async function groupMenu(v, anchor) {
      const c = await conf(v);
      const st = popMenu(v, anchor, "group", tx("bases-tb-group", "Group"));
      const g = c.vdoc.groupBy && typeof c.vdoc.groupBy === "object" ? c.vdoc.groupBy : null;
      const go = Array.isArray(c.vdoc.groupOrder) ? c.vdoc.groupOrder : null;
      const [sec, items, content] = section(tx("bases-group-by", "Group by")); sec.classList.add("bases-groupby-container"); st.body.append(sec);
      const it = el("div", "base-toolbar-sort-item"); items.append(it);
      const box = el("div", "metadata-property bases-sort-property-container"); it.append(box);
      const p = select("bases-sort-property", propOpts(c), g && g.property != null ? optVal(c, String(g.property)) : "", tx("bases-property-placeholder", "Property"));
      const order = dirOpts(); if (g) order.push(["manual", tx("bases-group-manual", "Manual")]);
      const d = select("bases-sort-direction", order, go ? "manual" : (g && g.direction === "DESC" ? "DESC" : "ASC"));
      box.append(p, d);
      if (g) {
        const del = ic(el("div", "clickable-icon bases-sort-remove"), "trash-2");
        del.setAttribute("aria-label", tx("bases-remove", "Remove"));
        del.addEventListener("click", async () => { st.close(); await write(v, [{ kind: "groupBy", view: c.ref, group: null }].concat(go ? [{ kind: "viewKey", view: c.ref, key: "groupOrder", value: null }] : [])); });
        it.append(del);
      }
      const dir = () => d.value === "DESC" ? "DESC" : "ASC";
      p.addEventListener("change", async () => { st.close(); if (p.value) await write(v, { kind: "groupBy", view: c.ref, group: { property: p.value, direction: dir() } }); });
      d.addEventListener("change", async () => {
        if (!g) return;
        st.close();
        // Manual: groupOrder lists every current group (all shown); A → Z / Z → A drop it
        if (d.value === "manual") await write(v, { kind: "viewKey", view: c.ref, key: "groupOrder", value: (c.groups || []).map(x => x.key) });
        else await write(v, [{ kind: "groupBy", view: c.ref, group: { property: String(g.property), direction: d.value } }].concat(go ? [{ kind: "viewKey", view: c.ref, key: "groupOrder", value: null }] : []));
      });
      if (g && go) {
        // Manual (UI-55): one row per group of the filtered rows with its count and a show / hide toggle
        const shown = go.map(k => k == null ? null : String(k));
        const keyOf = x => x.key == null ? null : String(x.key);
        const list = el("div", "bases-toolbar-items bases-group-order"); content.append(list);
        const rows = (c.groups || []).slice();
        for (const k of shown) if (!rows.some(x => keyOf(x) === k)) rows.push({ label: k == null ? "None" : k, key: k, count: 0 });
        const putOrder = vals => write(v, { kind: "viewKey", view: c.ref, key: "groupOrder", value: vals });
        for (const x of rows) {
          const r = el("div", "bases-toolbar-menu-item bases-group-order-item");
          const cb = el("input"); cb.type = "checkbox"; cb.checked = shown.includes(keyOf(x));
          const info = el("div", "bases-toolbar-menu-item-info");
          info.append(el("div", "bases-toolbar-menu-item-name", x.label), el("div", "bases-group-count", String(x.count)));
          r.append(cb, info);
          cb.addEventListener("change", () => {
            const k = keyOf(x);
            const next = cb.checked ? shown.concat([k]) : shown.filter(s => s !== k);
            shown.length = 0; shown.push(...next);
            putOrder(next.slice());
          });
          list.append(r);
        }
        const acts = el("div", "bases-toolbar-menu-actions"); content.append(acts);
        const addG = menuItem("plus", tx("bases-add-group", "Add group")); acts.append(addG);
        // Add group: a value picker; nothing is written until a value is picked (Enter)
        addG.addEventListener("click", () => {
          if (acts.querySelector(".bases-add-group-input")) return;
          const inp = el("input", "bases-add-group-input"); inp.type = "text"; inp.placeholder = tx("bases-add-group-placeholder", "Value");
          inp.addEventListener("keydown", e => { if (e.key === "Enter" && inp.value.trim()) { const k = inp.value.trim(); st.close(); if (!shown.includes(k)) putOrder(shown.concat([k])); } });
          acts.insertBefore(inp, addG.nextSibling); inp.focus();
        });
        const hide = menuItem("eye-off", tx("bases-hide-all", "Hide all")); acts.append(hide);
        hide.addEventListener("click", () => { st.close(); putOrder([]); });
      }
      st.place();
      return st;
    }

    /* ------------------------------------------------------------ properties picker (UI-12) */
    async function propertiesMenu(v, anchor) {
      const c = await conf(v);
      const st = popMenu(v, anchor, "properties", tx("bases-tb-properties", "Properties"));
      const box = el("div", "bases-toolbar-menu-container"); st.body.append(box);
      const [sc, si] = searchBox(tx("bases-find-or-create", "Find or create...")); box.append(sc);
      const items = el("div", "bases-toolbar-items"); box.append(items);
      const grp = el("div", "suggestion-group"); grp.dataset.group = "properties"; items.append(grp);
      const shown = new Set(c.order);
      const paint = () => {
        grp.textContent = "";
        const q = fold(si.value.trim());
        // checked columns first in `order` order, then the rest (file.*, note keys, formulas)
        const ids = c.order.filter(id => c.byId.has(id)).concat(c.props.map(p => p.id).filter(id => !shown.has(id)));
        for (const id of ids) {
          const p = c.byId.get(id);
          if (q && !fold(p.name).includes(q) && !fold(id).includes(q)) continue;
          const it = el("div", "suggestion-item bases-toolbar-menu-item" + (id.startsWith("file.") ? " mod-implicit" : ""));
          it.dataset.prop = id;
          const cb = el("input"); cb.type = "checkbox"; cb.checked = shown.has(id);
          const info = el("div", "bases-toolbar-menu-item-info");
          info.append(ic(el("div", "bases-toolbar-menu-item-info-icon"), id.startsWith("formula.") ? "sigma" : TYPE_ICON[p.type] || "text"), el("div", "bases-toolbar-menu-item-name", p.name));
          it.append(cb, info, ic(el("div", "clickable-icon bases-toolbar-menu-item-icon"), "chevron-right"));
          const toggle = async () => {
            const on = !shown.has(id);
            if (on) shown.add(id); else shown.delete(id);
            cb.checked = on;
            await write(v, { kind: on ? "addColumn" : "hideColumn", view: c.ref, id });
          };
          cb.addEventListener("change", () => { if (cb.checked !== shown.has(id)) toggle(); });   // the box already flipped itself
          info.addEventListener("click", toggle);
          grp.append(it);
        }
      };
      si.addEventListener("input", paint);
      // Find or create: Enter on a name that matches nothing adds it as a new note property column
      si.addEventListener("keydown", async e => {
        if (e.key !== "Enter") return;
        const s = si.value.trim(); if (!s) return;
        const hit = c.props.find(p => fold(p.name) === fold(s) || fold(p.id) === fold(s) || fold(bare(p.id)) === fold(s));
        const id = hit ? hit.id : "note." + s;
        if (shown.has(id)) return;
        shown.add(id); st.close();
        await write(v, { kind: "addColumn", view: c.ref, id });
      });
      paint();
      const acts = el("div", "bases-toolbar-menu-actions"); st.body.append(acts);
      const addF = menuItem("sigma", tx("bases-add-formula", "Add formula")); acts.append(addF);
      // FMT-47: `formulas.Untitled: ""` + `formula.Untitled` appended to order, at once
      addF.addEventListener("click", async () => {
        st.close();
        const have = new Set(c.props.filter(p => p.id.startsWith("formula.")).map(p => p.id.slice(8)));
        let n = "Untitled", k = 1; while (have.has(n)) n = "Untitled " + (++k);
        await write(v, [{ kind: "formula", name: n, expr: "" }, { kind: "addColumn", view: c.ref, id: "formula." + n }]);
        if (typeof v.editFormula === "function") v.editFormula(n);
      });
      const hide = menuItem("eye-off", tx("bases-hide-all", "Hide all")); acts.append(hide);
      hide.addEventListener("click", async () => { st.close(); const ops = c.order.map(id => ({ kind: "hideColumn", view: c.ref, id })); if (ops.length) await write(v, ops); });
      si.focus();
      st.place();
      return st;
    }

    /* ------------------------------------------------------------ search row (UI-14) */
    function toggleSearch(v) {
      if (v.searchRow) { v.searchRow.remove(); v.searchRow = null; if (v.search) { v.search = ""; v.requery(false, false); } v.changed(); return; }
      const row = el("div", "bases-search-row");
      const [sc, si] = searchBox(tx("bases-search-placeholder", "Search..."));
      const cnt = el("div", "bases-search-count");
      row.append(sc, cnt);
      v.searchRow = row; v.searchCount = cnt;
      v.headerBox.after(row);
      let t = 0;
      si.addEventListener("input", () => { clearTimeout(t); t = setTimeout(() => { v.search = si.value; v.requery(false, false); }, 150); });
      si.addEventListener("keydown", e => { if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); toggleSearch(v); } });
      si.focus();
      v.paintToolbar();
      v.changed();
    }

    const MENUS = { views: viewsMenu, results: resultsMenu, sort: sortMenu, group: groupMenu, properties: propertiesMenu };
    /* a toolbar item was clicked: toggle its menu */
    async function onItem(v, kind, anchor) {
      if (open && open.anchor === anchor) { closeMenu(); return; }
      if (kind === "search") { closeMenu(); toggleSearch(v); return; }
      const f = MENUS[kind] || (deps.extra && deps.extra[kind]);
      if (!f || !v.handle || v.err) return;
      try { await f(v, anchor, { popMenu, write, conf, menuItem, section, select, searchBox, debounced, propOpts, fold }); }
      catch (e) { console.error("[bases] menu " + kind + ":", e); }
    }
    return { onItem, closeMenu, openMenu: () => open && { kind: open.kind, dom: open.dom }, fold, write, conf };
  }
  Object.defineProperty(window, "__osBasesToolbar", { configurable: true, enumerable: false, writable: false, value: { create } });
})();
