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
  /* UI-31: the layouts offered (Kanban since goal bases-p5a); Map is never offered (SEM-24). A view whose file already says
     another type keeps that type shown as its current choice (opening never rewrites), but it is not offered as a pick. */
  const LAYOUTS = [["table", "Table"], ["cards", "Cards"], ["list", "List"], ["kanban", "Kanban"]];
  /* labels for types a file may already carry but that are not offered yet (shown only as the current value) */
  const KNOWN_LAYOUTS = [];
  const SORT_DEBOUNCE = 1200;   // FMT-32/47 v2: sort writes land ~1-3 s after the click
  const LIMIT_DEBOUNCE = 600;
  /* BASES-UI-14 v2: search folds case + diacritics (NFD, combining marks stripped) */
  const fold = s => { s = String(s == null ? "" : s).toLowerCase(); try { return s.normalize("NFD").replace(/[\u0300-\u036f]/g, ""); } catch (_) { return s; } };
  const bare = id => String(id || "").replace(/^note\./, "");   // FMT-32: sort / groupBy write the bare id

  /* clipboard as TSV: a copy command inside the click (its copy event carries the text), then
     navigator.clipboard as the fallback — the same path as the canvas Copy URL */
  function copyText(t) {
    let ok = false;
    const back = Cur.active;
    const ta = el("textarea");
    ta.value = t; ta.setAttribute("readonly", "");
    ta.style.cssText = "position:fixed;left:-10000px;top:0;width:10px;height:10px;opacity:0";
    Cur.body.appendChild(ta);
    const on = e => { try { e.clipboardData.setData("text/plain", t); e.preventDefault(); ok = true; } catch (_) {} };
    Cur.on("copy", on, true);
    try { ta.focus(); ta.select(); ok = (ta.ownerDocument || document).execCommand("copy") || ok; } catch (_) {}
    Cur.off("copy", on, true);
    ta.remove();
    if (back && back !== Cur.body && back.isConnected && typeof back.focus === "function") try { back.focus({ preventScroll: true }); } catch (_) {}
    if (!ok && navigator.clipboard && typeof navigator.clipboard.writeText === "function") navigator.clipboard.writeText(t).catch(() => {});
    return ok;
  }

  function create(deps) {
    const { inv, tx, icon } = deps;
    const layoutOpts = t => {   // UI-31 (see LAYOUTS)
      const o = LAYOUTS.map(([k, en]) => [k, tx("bases-layout-" + k, en)]);
      if (typeof t === "string" && t && !LAYOUTS.some(([k]) => k === t)) {
        const kn = KNOWN_LAYOUTS.find(([k]) => k === t);
        o.push([t, kn ? tx("bases-layout-" + kn[0], kn[1]) : t]);
      }
      return o;
    };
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
      /* the census (window title) only moves on v.changed(): opening a menu, a UI-only row (Add sort / Add filter), a
         select/input change inside it are not writes, so ping the census for every DOM change of the open menu */
      let pq = false;
      const ping = () => { if (pq) return; pq = true; setTimeout(() => { pq = false; if (!st.closed) v.changed(); }, 0); };
      const mo = typeof MutationObserver === "function" ? new MutationObserver(ping) : null;
      if (mo) mo.observe(dom, { subtree: true, childList: true, attributes: true, characterData: true });
      dom.addEventListener("change", ping, true); dom.addEventListener("input", ping, true);
      st.close = () => {
        if (st.closed) return; st.closed = true;
        if (mo) mo.disconnect();
        Cur.off("keydown", onKey, true); Cur.off("mousedown", onDown, true);
        dom.remove(); anchor.classList.remove("has-active-menu");
        if (open === st) open = null;
        for (const f of flush.splice(0)) try { f(); } catch (e) { console.error("[bases] menu flush:", e); }
        v.changed();
      };
      Cur.on("keydown", onKey, true); Cur.on("mousedown", onDown, true);
      anchor.classList.add("has-active-menu");
      const doc = anchor.ownerDocument || Cur.doc, win = doc.defaultView || Cur.win;   // #763: the button's own window, the user may be in another by now
      doc.body.appendChild(dom); Cur.hold(dom, st.close);
      st.place = () => {
        const r = anchor.getBoundingClientRect(), W = win.innerWidth || 1280, H = win.innerHeight || 800;
        dom.style.top = Math.round(r.bottom + 4) + "px";
        dom.style.maxHeight = Math.max(120, Math.round(H - r.bottom - 12)) + "px";
        const w = dom.offsetWidth || 240;
        dom.style.left = Math.round(Math.max(8, Math.min(r.left, W - w - 8))) + "px";
      };
      st.place();
      open = st;
      ping();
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
      // no `order` (a new base, a view just added): the table shows the file name column (#750)
      c.order = (Array.isArray(c.vdoc.order) ? c.vdoc.order : c.vdoc.order == null ? ["file.name"] : []).map(norm);
      c.norm = norm;
      return c;
    }
    const propName = (c, id) => { const p = c.byId.get(c.norm(id)); return p ? p.name : bare(id); };
    /* picker value of a property id: file.* / formula.* as they are, note keys bare (FMT-32 writes the bare id) */
    const optVal = (c, id) => { const n = c.norm(id); return n.startsWith("note.") ? bare(n) : n; };
    const propOpts = c => c.props.map(p => [optVal(c, p.id), p.name]);
    /* the order entry as the file writes it: the existing line when the column is shown (`- status` / `- note.status`),
       else the picker form (FMT-32: note keys bare). The UI works on normalised ids; the writer matches lines exactly. */
    const colId = (c, id) => { const n = c.norm(id); const raw = (Array.isArray(c.vdoc.order) ? c.vdoc.order : []).find(x => x != null && c.norm(String(x)) === n); return raw != null ? String(raw) : optVal(c, n); };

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
        const lay = row(tx("bases-view-layout", "Layout"), select("bases-view-layout", layoutOpts(x.type), x.type || "table"));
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
            await write(v, { kind: on ? "addColumn" : "hideColumn", view: c.ref, id: colId(c, id) });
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
        await editFormula(v, n, anchor);   // UI-42: the Edit property panel at once
      });
      const hide = menuItem("eye-off", tx("bases-hide-all", "Hide all")); acts.append(hide);
      hide.addEventListener("click", async () => { st.close(); const ops = c.order.map(id => ({ kind: "hideColumn", view: c.ref, id: colId(c, id) })); if (ops.length) await write(v, ops); });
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

    /* ------------------------------------------------------------ filter editor (UI-11, 39..41, FMT-42, 44..46) */
    const FILTER_DEBOUNCE = 700;
    const CONJ = [["and", "All the following are true"], ["or", "Any of the following are true"], ["not", "None of the following are true"]];
    /* a row's property as the picker id (rows carry the id stock writes: bare note keys) */
    const selId = p => !p ? "" : (p === "file" || /^(file|formula|note)\./.test(p)) ? p : "note." + p;
    /* the tree without UI-only rows: no property / no operator (FMT-46: an empty row or group writes nothing) */
    function prune(g) {
      const items = [];
      for (const it of g.items || []) {
        if (it.t === "group") { const s = prune(it); if (s.items.length) items.push(s); }
        else if (it.t === "row") { if (it.prop && it.op) items.push({ t: "row", prop: it.prop, op: it.op, value: it.value == null ? null : it.value, src: it.src == null ? null : it.src }); }
        else if (it.t === "raw") { if (String(it.expr || "").trim()) items.push({ t: "raw", expr: it.expr, prop: it.prop == null ? null : it.prop }); }
        else items.push(it);
      }
      const out = { t: "group", conj: g.conj || "and", items };
      if (g.bare != null) out.bare = !!g.bare;
      return out;
    }
    async function filterMenu(v, anchor) {
      const c = await conf(v);
      const fr = await inv("bases_filter_rows", { handle: v.handle, index: c.viewIx });
      const st = popMenu(v, anchor, "filter", tx("bases-tb-filter", "Filter"));
      const menus = (fr && fr.menus) || {};
      const fprops = [{ id: "file", name: "file", type: "file" }].concat(c.props);
      const pById = new Map(fprops.map(p => [p.id, p]));
      const opsOf = ty => menus[ty] || [];
      const opInfo = (ty, k) => opsOf(ty).find(o => o.key === k) || null;
      const empty = () => ({ t: "group", conj: "and", items: [], bare: false });
      const scope = (key, tree, title, collapsed) => {
        const root = tree ? JSON.parse(JSON.stringify(tree)) : empty();
        let sent = JSON.stringify(prune(root));
        const save = debounced(st, FILTER_DEBOUNCE, () => {
          const p = prune(root); const j = JSON.stringify(p); if (j === sent) return; sent = j;
          write(v, Object.assign({ kind: "filters", scope: key, tree: p }, key === "view" ? { view: c.ref } : {}));
        });
        const sec = el("div", "bases-toolbar-section"); sec.dataset.scope = key;
        const hd = el("div", "bases-toolbar-section-header" + (collapsed ? " is-collapsed" : ""));
        const ci = ic(el("div", "tree-item-icon collapse-icon" + (collapsed ? " is-collapsed" : "")), "chevron-down");
        const flair = el("span", "flair");
        hd.append(ci, el("span", "", title), flair);
        const body = el("div", "bases-toolbar-section-content"); if (collapsed) body.style.display = "none";
        const qc = el("div", "bases-query-container"); body.append(qc);
        sec.append(hd, body);
        hd.addEventListener("click", () => { const on = body.style.display === "none"; body.style.display = on ? "" : "none"; hd.classList.toggle("is-collapsed", !on); ci.classList.toggle("is-collapsed", !on); st.place(); });
        const count = g => (g.items || []).reduce((n, it) => n + (it.t === "group" ? count(it) : 1), 0);
        const repaint = () => { qc.textContent = ""; qc.append(group(root, null)); const n = count(prune(root)); flair.textContent = n ? String(n) : ""; st.place(); };
        const changed = () => { const n = count(prune(root)); flair.textContent = n ? String(n) : ""; save(); };
        /* a value input per type (UI-40); none for unary operators */
        const valueBox = (row, rhs) => {
          rhs.textContent = "";
          const o = opInfo(row.type, row.op);
          if (!o || !o.value) { rhs.hidden = true; return; }
          rhs.hidden = false;
          let inp;
          if (row.type === "checkbox") {
            inp = el("input", "metadata-input-checkbox"); inp.type = "checkbox";
            inp.checked = row.value === true; inp.indeterminate = row.value == null;
            inp.addEventListener("change", () => { row.value = inp.checked; changed(); });
          } else {
            inp = el("input", "metadata-input metadata-input-" + (row.type === "number" ? "number" : row.type === "date" ? "date" : "text"));
            inp.type = row.type === "number" ? "number" : row.type === "date" ? "date" : "text";
            inp.placeholder = tx("bases-filter-empty", "Empty");
            const cur = row.value;
            inp.value = cur == null ? "" : Array.isArray(cur) ? cur.join(", ") : String(cur);
            inp.addEventListener("input", () => {
              const s = inp.value;
              if (o.list) { const a = s.split(",").map(x => x.trim()).filter(Boolean); row.value = a.length ? a : null; }
              else if (row.type === "number") row.value = s.trim() === "" || !isFinite(Number(s)) ? null : Number(s);
              else row.value = s === "" ? null : s;
              changed();
            });
          }
          rhs.append(inp);
        };
        /* stock's operator change keeps the value when the arity allows (filterui Row::with_op) */
        const withOp = (row, k) => {
          const o = opInfo(row.type, k); row.op = k;
          if (!o || !o.value) row.value = null;
          else if (o.list && row.value != null && !Array.isArray(row.value)) row.value = [String(row.value)];
          else if (!o.list && Array.isArray(row.value)) row.value = row.value.length ? row.value[0] : null;
          if (row.type === "number" && typeof row.value === "string") row.value = isFinite(Number(row.value)) && row.value.trim() !== "" ? Number(row.value) : null;
        };
        const rowEl = (it, parent, i) => {
          const r = el("div", "filter-row");
          r.append(el("span", "conjunction", i === 0 ? tx("bases-filter-where", "where") : parent.conj === "or" || parent.conj === "not" ? tx("bases-filter-or", "or") : tx("bases-filter-and", "and")));
          const stmt = el("div", "filter-statement"); r.append(stmt);
          const acts = el("div", "filter-row-actions");
          const modeB = ic(el("button", "clickable-icon filer-expression-mode-toggle"), "code-xml");
          modeB.setAttribute("aria-label", tx("bases-filter-advanced", "Advanced filter"));
          const delB = ic(el("button", "clickable-icon"), "trash-2");
          delB.setAttribute("aria-label", tx("bases-filter-remove", "Remove filter"));
          delB.addEventListener("click", () => { parent.items.splice(i, 1); repaint(); changed(); });
          acts.append(modeB, delB);
          const err = el("div", "filter-row-error"); err.style.display = "none";
          if (it.t === "row") {
            const ex = el("div", "filter-expression metadata-property");
            const lhs = el("div", "filter-lhs-container");
            const ps = select("filter-property-select", fprops.map(p => [p.id, p.name]), selId(it.prop), tx("bases-property-placeholder", "Property"));
            lhs.append(ps);
            const os = select("filter-operator", opsOf(it.type).map(o => [o.key, tx("bases-filter-op-" + o.key, o.label)]), it.op || "", tx("bases-filter-operator", "Operator"));
            const rhs = el("div", "filter-rhs-container metadata-property-value");
            ps.addEventListener("change", () => {
              const p = pById.get(ps.value); if (!p) return;
              it.prop = ps.value; it.type = p.type; it.src = null;   // Rust writes note.<k> as stock's bare id
              if (!opInfo(it.type, it.op)) { const first = opsOf(it.type)[0]; it.op = first ? first.key : ""; it.value = null; }
              repaint(); changed();
            });
            os.addEventListener("change", () => { withOp(it, os.value); valueBox(it, rhs); changed(); });
            ex.append(lhs, os, rhs);
            valueBox(it, rhs);
            stmt.append(ex);
          } else if (it.t === "raw" || it.t === "opaque") {
            const fc = el("div", "formula-editor-container");
            const fe = el("input", "formula-editor"); fe.type = "text"; fe.spellcheck = false;
            if (it.t === "raw") { fe.value = it.expr || ""; fe.addEventListener("input", () => { it.expr = fe.value; changed(); }); }
            else { fe.value = JSON.stringify(it.v); fe.readOnly = true; modeB.disabled = true; }
            fc.append(fe); stmt.append(fc);
          }
          /* `</>`: row ⇄ formula (Rust maps it; a formula that is no simple row stays a formula) */
          modeB.addEventListener("click", async () => {
            if (it.t === "opaque") return;
            const send = it.t === "row" ? { t: "row", prop: it.prop || "", op: it.op || (opsOf(it.type)[0] || {}).key || "is", value: it.value == null ? null : it.value, src: it.src || null } : it;
            try { const n = await inv("bases_filter_convert", { item: send }); parent.items[i] = n; repaint(); changed(); }
            catch (e) { err.textContent = String(e && e.message || e); err.style.display = ""; }
          });
          stmt.append(acts, err);
          return r;
        };
        const group = (g, parent) => {
          const ge = el("div", "filter-group");
          const gh = el("div", "filter-group-header");
          const cs = select("conjunction", CONJ.map(([k, en]) => [k, tx("bases-filter-conj-" + k, en)]), g.conj || "and");
          cs.addEventListener("change", () => { g.conj = cs.value; if (g === root) root.bare = false; repaint(); changed(); });
          const ga = el("div", "filter-group-header-actions");
          if (parent) {
            const del = ic(el("div", "clickable-icon"), "trash-2"); del.setAttribute("aria-label", tx("bases-filter-remove-group", "Remove filter group"));
            del.addEventListener("click", () => { const k = parent.items.indexOf(g); if (k >= 0) parent.items.splice(k, 1); repaint(); changed(); });
            ga.append(del);
          }
          gh.append(cs, ga);
          const stm = el("div", "filter-group-statements");
          (g.items || []).forEach((it, i) => {
            if (it.t === "group") {
              const r = el("div", "filter-row");
              r.append(el("span", "conjunction", i === 0 ? tx("bases-filter-where", "where") : g.conj === "and" ? tx("bases-filter-and", "and") : tx("bases-filter-or", "or")));
              r.append(group(it, g)); stm.append(r);
            } else stm.append(rowEl(it, g, i));
          });
          const foot = el("div", "filter-group-footer");
          const addF = el("div", "text-icon-button"); addF.append(ic(el("span", "text-button-icon"), "plus"), el("span", "text-button-label", tx("bases-add-filter", "Add filter")));
          const addG = el("div", "text-icon-button"); addG.append(ic(el("span", "text-button-icon"), "plus"), el("span", "text-button-label", tx("bases-add-filter-group", "Add filter group")));
          // UI-41 / FMT-46: new rows and groups are UI only until they hold a complete row
          addF.addEventListener("click", () => { g.items = g.items || []; g.items.push({ t: "row", prop: "", type: "text", op: "", value: null, src: null }); if (g === root) root.bare = false; repaint(); });
          addG.addEventListener("click", () => { g.items = g.items || []; g.items.push({ t: "group", conj: "and", items: [{ t: "row", prop: "", type: "text", op: "", value: null, src: null }] }); if (g === root) root.bare = false; repaint(); });
          foot.append(addF, addG);
          ge.append(gh, stm, foot);
          return ge;
        };
        repaint();
        return sec;
      };
      st.body.append(scope("global", fr && fr.global, tx("bases-filter-all-views", "All views"), true));
      if (fr && fr.view != null) st.body.append(scope("view", fr.view, tx("bases-filter-this-view", "This view"), false));
      st.place();
      return st;
    }

    /* ------------------------------------------------------------ formula editor (UI-42, FMT-47) */
    async function editFormula(v, name, anchor) {
      const c = await conf(v);
      anchor = anchor || (v.tbItems && v.tbItems.properties) || v.toolbar;
      const st = popMenu(v, anchor, "properties", tx("bases-tb-properties", "Properties"));
      const box = el("div", "bases-toolbar-menu-container"); st.body.append(box);
      const head = el("div", "bases-toolbar-menu-container-header");
      const back = el("div", "back-button"); back.append(ic(el("div", "back-icon"), "chevron-left"), el("div", "back-label", tx("bases-edit-property", "Edit property")));
      const close = ic(el("div", "close-icon clickable-icon"), "x");
      head.append(back, close); box.append(head);
      const f = el("div", "bases-toolbar-menu-form"); box.append(f);
      const row = (label, input) => { const r = el("div", "input-row"); if (label) { const l = el("div", "input-row-label", label); r.append(l); } const ct = el("div", "input-row-content"); ct.append(input); r.append(ct); f.append(r); return ct; };
      let cur = name;
      const nm = el("input"); nm.type = "text"; nm.spellcheck = false; nm.placeholder = name; nm.value = name;
      row(null, nm);
      const fc = el("div", "formula-editor-container");
      const fe = el("textarea", "formula-editor"); fe.spellcheck = false; fe.rows = 2; fe.placeholder = "x + y";
      const fm = (c.doc && c.doc.formulas) || {};
      fe.value = fm[name] == null ? "" : String(fm[name]);
      const stl = el("div", "formula-editor-status mod-empty"); const sic = ic(el("div", "status-icon"), "check"); const stx = el("span", "", tx("bases-formula-valid", "Valid formula"));
      stl.append(sic, stx);
      fc.append(fe, stl);
      row(tx("bases-formula", "Formula"), fc);
      let sentExpr = fe.value;
      const check = async () => {
        let r = null; try { r = await inv("bases_formula_check", { expr: fe.value }); } catch (_) { r = null; }
        if (!r) return;
        stl.classList.toggle("mod-empty", !!r.empty); stl.classList.toggle("mod-error", !r.ok);
        sic.innerHTML = icon(r.ok ? "check" : "alert-circle");
        stx.textContent = r.ok ? tx("bases-formula-valid", "Valid formula") : tx("bases-formula-invalid", "Invalid formula: " + r.error, { error: String(r.error) });
      };
      const save = debounced(st, 800, () => { if (fe.value === sentExpr) return; sentExpr = fe.value; write(v, { kind: "formula", name: cur, expr: fe.value }); });
      let ct = 0;
      fe.addEventListener("input", () => { save(); clearTimeout(ct); ct = setTimeout(check, 150); });
      // rename (FMT-47): formulas key + every formula.<name> reference replaced in place
      nm.addEventListener("change", async () => {
        const to = nm.value.trim(); if (!to || to === cur) return;
        save.flush();
        if (await write(v, { kind: "renameFormula", from: cur, to })) { cur = to; nm.placeholder = to; }
      });
      back.addEventListener("click", () => { st.close(); propertiesMenu(v, (v.tbItems && v.tbItems.properties) || anchor); });
      close.addEventListener("click", () => st.close());
      check();
      fe.focus();
      st.place();
      return st;
    }

    /* ------------------------------------------------------------ header context menu (UI-18, FMT-32..35, 38) */
    const SUMMARIES = ["Average", "Empty", "Filled", "Max", "Median", "Min", "Range", "Stddev", "Sum", "Unique"];
    const PTYPES = [["checkbox", "Checkbox"], ["date", "Date"], ["datetime", "Date & time"], ["multitext", "List"], ["number", "Number"], ["text", "Text"]];
    async function headerMenu(v, col, anchor) {
      if (!col || !v.handle || v.err) return null;
      const c = await conf(v);
      const id = c.norm(col), b = optVal(c, id), p = c.byId.get(id) || { id, name: bare(id), type: "text" };
      const st = popMenu(v, anchor, "header", p.name);
      const items = el("div", "bases-toolbar-items"); st.body.append(items);
      const add = (icn, label, fn, cls) => { const it = menuItem(icn, label, cls); it.addEventListener("click", fn); items.append(it); return it; };
      const sortOp = dir => {
        // FMT-32: the clicked column becomes the primary sort (prepended), its old entry dropped
        const cur = (Array.isArray(c.vdoc.sort) ? c.vdoc.sort : []).filter(s => s && s.property != null && c.norm(String(s.property)) !== id)
          .map(s => ({ property: String(s.property), direction: s.direction === "DESC" ? "DESC" : "ASC" }));
        return { kind: "sort", view: c.ref, sort: [{ property: b, direction: dir }].concat(cur) };
      };
      add("eye-off", tx("bases-hdr-hide", "Hide column"), async () => { st.close(); await write(v, { kind: "hideColumn", view: c.ref, id: colId(c, id) }); });   // FMT-34: exactly the order line as written
      add("sigma", tx("bases-hdr-summarize", "Summarize..."), () => summarize());
      add("list-tree", tx("bases-hdr-group", "Group by this property"), async () => { st.close(); await write(v, { kind: "groupBy", view: c.ref, group: { property: b, direction: "ASC" } }); });
      add("arrow-up-narrow-wide", tx("bases-hdr-sort-asc", "Sort A → Z"), async () => { st.close(); await write(v, sortOp("ASC")); });
      add("arrow-down-wide-narrow", tx("bases-hdr-sort-desc", "Sort Z → A"), async () => { st.close(); await write(v, sortOp("DESC")); });
      add("pencil", tx("bases-hdr-edit", "Edit property..."), () => { if (id.startsWith("formula.")) { st.close(); editFormula(v, id.slice(8), anchor); } else editProp(); });
      if (id.startsWith("note.")) add("chevron-right", tx("bases-hdr-type", "Property type"), () => typeList());
      const shell = () => { st.body.textContent = ""; const box = el("div", "bases-toolbar-menu-container"); st.body.append(box); return box; };
      /* Summarize... (FMT-38 / UI-19): every applicable built-in with its live value over the
         view's rows (bases_summary_preview, read only; thousands separators as stock), then
         Add summary. The current one is ticked; clicking it again removes the entry. */
      const summarize = async () => {
        const box = shell();
        const [sc, si] = searchBox(tx("bases-find-or-create", "Find or create..."));
        box.append(sc);
        const list = el("div", "bases-toolbar-items"); box.append(list);
        const grp = el("div", "suggestion-group"); grp.setAttribute("data-group", "formulas"); list.append(grp);
        const curS = c.vdoc.summaries && typeof c.vdoc.summaries === "object" && c.vdoc.summaries[b] != null ? String(c.vdoc.summaries[b]) : null;
        let pv = null;
        try { pv = await inv("bases_summary_preview", { handle: v.handle, view: v.viewName || null, col: b, tz: v.tzName() }); } catch (_) { pv = null; }
        const entries = pv && Array.isArray(pv.items) ? pv.items : SUMMARIES.map(name => ({ name, value: "" }));
        const rowsEl = [];
        entries.forEach((e, i) => {
          const on = e.name === curS;
          const it = el("div", "suggestion-item bases-toolbar-menu-item bases-summary-menu-item" + (i === 0 ? " is-selected" : ""));
          const info = el("div", "bases-toolbar-menu-item-info");
          info.append(ic(el("div", "bases-toolbar-menu-item-info-icon"), on ? "check" : ""), el("div", "bases-toolbar-menu-item-name", tx("bases-summary-" + e.name.toLowerCase(), e.name)));
          if (e.value !== "" && e.value != null) info.append(el("div", "bases-toolbar-menu-item-value", String(e.value)));
          it.append(info, ic(el("div", "clickable-icon bases-toolbar-menu-item-icon"), on ? "x" : ""));
          it.addEventListener("click", async () => { st.close(); await write(v, { kind: "summary", view: c.ref, col: b, summary: on ? null : e.name }); });
          grp.append(it); rowsEl.push([it, e.name]);
        });
        // Add summary: stock writes `<col>: new summary` at once (run10 W10-summary-add)
        const addIt = menuItem("plus", tx("bases-summary-add", "Add summary"), "suggestion-item");
        addIt.addEventListener("click", async () => { st.close(); await write(v, { kind: "summary", view: c.ref, col: b, summary: "new summary" }); });
        list.append(addIt);
        si.addEventListener("input", () => {
          const q = si.value.trim().toLowerCase();
          for (const [it, name] of rowsEl) it.style.display = !q || name.toLowerCase().includes(q) ? "" : "none";
        });
        st.place();
      };
      /* Edit property (FMT-35): Display name -> properties.<note.id>.displayName; type for note keys */
      const editProp = () => {
        const box = shell();
        const head = el("div", "bases-toolbar-menu-container-header");
        head.append(el("div", "menu-title", tx("bases-hdr-edit-title", "Edit " + p.name, { name: p.name })));
        box.append(head);
        const f = el("div", "bases-toolbar-menu-form"); box.append(f);
        const row = (label, input) => { const r = el("div", "input-row"); r.append(el("div", "input-row-label", label)); const ct = el("div", "input-row-content"); ct.append(input); r.append(ct); f.append(r); };
        const pdoc = c.doc && c.doc.properties && c.doc.properties[id];
        const dn = el("input"); dn.type = "text"; dn.spellcheck = false; dn.placeholder = bare(id);
        dn.value = pdoc && pdoc.displayName != null ? String(pdoc.displayName) : "";
        row(tx("bases-display-name", "Display name"), dn);
        const sent = dn.value;
        const put = () => { const val = dn.value.trim(); if (val === sent) return; write(v, { kind: "property", id, key: "displayName", value: val || null }); };
        st.flush.push(put);
        dn.addEventListener("keydown", e => { if (e.key === "Enter") { e.preventDefault(); st.close(); } });
        if (id.startsWith("note.")) row(tx("bases-property-type", "Property type"), typeSelect());
        dn.focus(); st.place();
      };
      /* Property type (vault-wide types.json, the Properties view's path set_prop_type) */
      const curType = () => { const t = p.type; return t === "list" ? "multitext" : t; };
      const setType = async ty => {
        if (ty === curType()) return;
        try { await inv("set_prop_type", { name: bare(id), ty }); } catch (e) { v.setNotice(tx("bases-write-error", "This change could not be saved: " + String(e && e.message || e), { error: String(e && e.message || e) })); v.changed(); return; }
        await v.requery(true, false);
      };
      const typeSelect = () => { const s = select("bases-property-type", PTYPES.map(([k, en]) => [k, tx("bases-ptype-" + k, en)]), curType()); s.addEventListener("change", () => setType(s.value)); return s; };
      const typeList = () => {
        const box = shell(); const list = el("div", "bases-toolbar-items"); box.append(list);
        for (const [k, en] of PTYPES) {
          const it = menuItem(k === curType() ? "check" : "", tx("bases-ptype-" + k, en), k === curType() ? "is-selected" : "");
          it.addEventListener("click", async () => { st.close(); await setType(k); });
          list.append(it);
        }
        st.place();
      };
      st.place();
      return st;
    }

    /* ------------------------------------------------------------ D-6 New (UI-15 DEVIATE, SEM-31) */
    /* goal bases-p5a SEM-30: `column` = a Kanban column (header + / footer New): the same D-6 popover, the note's
       content prefilled by Rust (bases_new_item column: one empty key per note property in `order`, the groupBy key =
       the column value; a file.folder column = its folder), the name the first free Untitled / Untitled 1 / ... */
    async function newMenu(v, anchor, _h, column) {
      const c = await conf(v);
      let fallback = "";
      try { if (typeof deps.newFolder === "function") fallback = String(await deps.newFolder() || ""); } catch (_) { fallback = ""; }
      const col = column ? { column: { v: column.value === undefined ? null : column.value } } : {};
      let plan = null;
      try { plan = await inv("bases_new_item", Object.assign({ handle: v.handle, index: c.viewIx, name: null, fallback }, col)); } catch (_) { plan = null; }
      const st = popMenu(v, anchor, "new", tx("bases-new-note", "New note"));
      const f = el("div", "bases-toolbar-menu-form bases-new-item"); st.body.append(f);
      const r = el("div", "input-row"); r.append(el("div", "input-row-label", tx("bases-new-note", "New note")));
      const ct = el("div", "input-row-content"); r.append(ct); f.append(r);
      let free = "Untitled";
      if (typeof deps.exists === "function") {
        const dir = plan && plan.folder ? plan.folder + "/" : "";
        for (let i = 1; i < 1000 && deps.exists(dir + free + ".md"); i++) free = "Untitled " + i;
      }
      const nm = el("input"); nm.type = "text"; nm.spellcheck = false; nm.value = free; ct.append(nm);
      const where = el("div", "setting-item-description bases-new-folder", tx("bases-new-in", "In: " + (plan && plan.folder ? plan.folder : "/"), { folder: plan && plan.folder ? plan.folder : "/" }));
      const err = el("div", "bases-new-error"); err.hidden = true;
      f.append(where, err);
      const acts = el("div", "bases-toolbar-menu-actions"); f.append(acts);
      const ok = el("button", "mod-cta", tx("bases-new-create", "Create")); acts.append(ok);
      // D-6: nothing exists until the name is confirmed; Escape / a click outside creates nothing
      const go = async () => {
        const name = nm.value.trim(); if (!name) return;
        let res;
        try { res = await inv("bases_new_item", Object.assign({ handle: v.handle, index: c.viewIx, name, fallback }, col)); }
        catch (e) { err.textContent = String(e && e.message || e); err.hidden = false; st.place(); return; }
        v.created = (v.created || 0) + 1;
        st.close();
        try { if (typeof deps.created === "function") await deps.created(res && res.path); } catch (_) {}
        await v.requery(true, false);
      };
      nm.addEventListener("keydown", e => { if (e.key === "Enter") { e.preventDefault(); go(); } });
      ok.addEventListener("click", go);
      nm.focus(); nm.select();
      st.place();
      return st;
    }

    const MENUS = { views: viewsMenu, results: resultsMenu, sort: sortMenu, group: groupMenu, filter: filterMenu, properties: propertiesMenu, new: newMenu };
    /* a toolbar item was clicked: toggle its menu */
    let lastItem = "-";   // harness probe ([btg:] me=): the last toolbar click and how it ended
    async function onItem(v, kind, anchor) {
      lastItem = kind + ":click"; v.changed();   // published at once: a menu that never resolves stays "click"
      if (open && open.anchor === anchor) { closeMenu(); lastItem = kind + ":toggled-closed"; return; }
      if (kind === "search") { closeMenu(); toggleSearch(v); lastItem = kind + ":search"; return; }
      const f = MENUS[kind] || (deps.extra && deps.extra[kind]);
      if (!f || !v.handle || v.err) { lastItem = kind + ":inert" + (!f ? "-nomenu" : !v.handle ? "-nohandle" : "-err"); return; }
      try { await f(v, anchor, { popMenu, write, conf, menuItem, section, select, searchBox, debounced, propOpts, fold }); lastItem = kind + ":open"; }
      catch (e) { lastItem = kind + ":error-" + String(e && e.message || e); console.error("[bases] menu " + kind + ":", e); }
      finally { v.changed(); }   // publish the outcome (menu open / error) to the census even when nothing else moves it
    }
    return {
      onItem, closeMenu, openMenu: () => open && { kind: open.kind, dom: open.dom }, lastItem: () => lastItem, fold, write, conf,
      editFormula: (v, name, anchor) => editFormula(v, name, anchor).catch(e => console.error("[bases] formula editor:", e)),
      headerMenu: (v, col, anchor) => headerMenu(v, col, anchor).catch(e => console.error("[bases] header menu:", e)),
      newItem: (v, anchor, column) => newMenu(v, anchor, null, column).catch(e => console.error("[bases] kanban new:", e)),
    };
  }
  Object.defineProperty(window, "__osBasesToolbar", { configurable: true, enumerable: false, writable: false, value: { create } });
})();
