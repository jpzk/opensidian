// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* Bases core plugin (goal bases-p2, SPEC §5 P2): a `.base` opens in a READ-ONLY table with
   virtual scrolling and live updates. Clean room: written from SPEC.md (§2.4-2.6, §3 D-1/D-5,
   §4.4-4.6) and our own black-box recon; no stock code.

   Load order (index.html): ... canvas.js -> excalidraw.js -> bases-table.js -> bases-cards.js -> bases-list.js -> bases-toolbar.js -> bases-cells.js -> bases.js -> main.js.
   This file runs NO code at load beyond defining one factory, window.__osBasesFactory(deps),
   which main.js calls ONCE and then deletes.

   ON BY DEFAULT (goal dfon, operator 2026-12-27): Settings > Core plugins "Bases" switches it per vault
   (core-plugins.json "os-bases": no key = on, false = off; a stock vault's own "bases" key is not read). While off: no view type, no .base extension.

   DATA: everything comes from Rust (basescmd.rs): bases_open (parse, handle), bases_query (one
   window of cell models), bases_close. The page never reads a vault file itself.
   LIVE (§4.5): vaultChanged(c) from main.js onVaultChanged (external) and touched() after an
   in-app write: every open base re-queries its visible window with fresh=true (the Rust snapshot
   is incremental), keeping view and scroll. D-5: a change of the base file itself re-reads it into
   the SAME handle (bases_open with handle): a valid file re-renders (view + scroll kept), an
   invalid one shows the parse banner, a removed active view falls back to the first view with a
   one-line notice (BASES-UI-58); a deleted base closes its tab, a renamed one follows.
   D-1: image cells carry a source only for a vault image or, with the per-vault grant, a remote
   URL; otherwise a placeholder. The grant lives app-side (bases_net_get / bases_net_set, native
   consent), never in a vault file. */
(function () {
  "use strict";
  const VIEW = "bases";
  const EXTS = ["base"];
  const coreTag = f => Object.defineProperty(f, Symbol.for("opensidian.coreView"), { value: true });
  const stem = p => String(p || "").split("/").pop().replace(/\.base$/i, "");
  const errText = e => String(e && e.message || e);
  function tx(id, en, args) {
    const I = window.I18N;
    if (I && typeof I.t === "function") { const s = I.t(id, args); if (s && s !== id) return s; }
    if (args) for (const k of Object.keys(args)) en = en.split("{ $" + k + " }").join(String(args[k]));
    return en;
  }
  const el = (tag, cls, txt) => { const e = document.createElement(tag); if (cls) e.className = cls; if (txt != null) e.textContent = txt; return e; };
  const tz = () => { try { return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC"; } catch (_) { return "UTC"; } };
  const now = () => (typeof performance !== "undefined" && performance.now ? performance.now() : Date.now());

  /* toolbar items (BASES-UI-7, 1.15.0 order): views, results, spacer, sort, group, filter, properties,
     search, new. P2 is read-only: the editors behind them arrive in P3, so the items show but do nothing */
  const TOOLBAR = [
    ["sort", "bases-toolbar-sort-menu", "Sort", "arrow-up-down"],
    ["group", "bases-toolbar-group-menu", "Group", "list-tree"],
    ["filter", "bases-toolbar-filter-menu", "Filter", "list-filter"],
    ["properties", "bases-toolbar-properties-menu", "Properties", "list"],
    ["search", "bases-toolbar-search", "Search", "search"],
    ["new", "bases-toolbar-new-item-menu", "New", "plus"],
  ];
  /* goal bases-p7 (E2E-3): the --bases-* custom properties stock publishes (recon ui/data/ui-f-vars-{light,dark}.json) */
  const BASES_VAR_NAMES = ["--bases-cards-background", "--bases-cards-border-width", "--bases-cards-container-background", "--bases-cards-corner-shape", "--bases-cards-cover-background", "--bases-cards-font-size", "--bases-cards-line-height", "--bases-cards-radius", "--bases-cards-scale", "--bases-cards-shadow-hover", "--bases-cards-shadow", "--bases-embed-border-color", "--bases-embed-border-radius", "--bases-embed-border-width", "--bases-filter-input-background", "--bases-filter-menu-width", "--bases-group-heading-property-color", "--bases-group-heading-property-display", "--bases-group-heading-property-size", "--bases-group-heading-property-weight", "--bases-group-heading-value-size", "--bases-group-heading-value-weight", "--bases-header-border-width", "--bases-header-height", "--bases-header-padding-end", "--bases-header-padding-start", "--bases-table-border-color", "--bases-table-cell-background-active", "--bases-table-cell-background-disabled", "--bases-table-cell-background-selected", "--bases-table-cell-edge-padding", "--bases-table-cell-radius-active", "--bases-table-cell-radius-focus", "--bases-table-cell-shadow-active", "--bases-table-cell-shadow-focus", "--bases-table-column-border-width", "--bases-table-column-max-width", "--bases-table-column-min-width", "--bases-table-container-border-radius", "--bases-table-container-border-width", "--bases-table-font-size", "--bases-table-group-background", "--bases-table-group-gap", "--bases-table-header-background-hover", "--bases-table-header-background", "--bases-table-header-color", "--bases-table-header-icon-display", "--bases-table-header-sort-mask", "--bases-table-header-weight", "--bases-table-row-background-hover", "--bases-table-row-border-width", "--bases-table-row-height", "--bases-table-summary-background-hover", "--bases-table-summary-background", "--bases-toolbar-badge-display", "--bases-toolbar-label-display", "--bases-view-padding"];

  function basesFactory(deps) {
    const { X, app } = deps;
    const T = deps.table || window.__osBasesTable;
    const inv = deps.inv;
    /* P5 renderers (goal bases-p5); absent = every view renders as a table */
    const RENDER = { cards: deps.cards || window.__osBasesCards || null, list: deps.list || window.__osBasesList || null, kanban: deps.kanban || window.__osBasesKanban || null };
    const changed = () => { if (typeof deps.changed === "function") try { deps.changed(); } catch (_) {} };
    const views = new Set();
    const icon = n => (typeof deps.icon === "function" ? deps.icon(n) : "");
    /* P3 toolbar editors (bases-toolbar.js); absent = the P2 read-only toolbar */
    const TBF = deps.toolbar || window.__osBasesToolbar;
    const tbx = TBF && typeof TBF.create === "function" ? TBF.create({ inv, tx, icon, newFolder: deps.newFolder, created: deps.created, exists: p => { try { return typeof deps.fileOf === "function" && !!deps.fileOf(p); } catch (_) { return false; } } }) : null;
    /* P4 cell editing (bases-cells.js, goal bases-p4); absent = the read-only P3 table. The view only exists while Bases is on */
    const CF = deps.cells || window.__osBasesCells;
    const cellx = CF && typeof CF.create === "function" ? CF.create({
      inv, tx, changed, touched: () => touched(),
      cms: p => (typeof deps.cms === "function" ? deps.cms(p) : []),
      rename: (o, n) => (typeof deps.rename === "function" ? deps.rename(o, n) : Promise.resolve(false)),
      fileMenu: (ev, p) => { if (typeof deps.fileMenu === "function") deps.fileMenu(ev, p); },
      notice: m => { if (typeof deps.notice === "function") deps.notice(m); else console.log("[bases] " + m); },
    }) : null;
    const LIVE = new Set(["views", "results", "sort", "group", "filter", "properties", "search", "new"]);
    /* harness probe ([btg:] md=): the last mousedown that landed inside a bases toolbar row — where and on which element —
       so a toolbar click that reaches no item handler is told apart from one whose menu never opened. Toolbar row only:
       other clicks are not recorded and never rebuild the census. */
    let lastDown = "-";
    if (tbx && typeof document !== "undefined" && document.addEventListener) Cur.on("mousedown", e => {
      for (const v of views) {
        const t = v.toolbar; if (!t || typeof t.getBoundingClientRect !== "function") continue;
        const r = t.getBoundingClientRect();
        if (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom) continue;
        const g = e.target, it = g && g.closest ? g.closest(".bases-toolbar-item") : null;
        lastDown = Math.round(e.clientX) + "x" + Math.round(e.clientY) + ":" + (it ? (it.dataset.kind || "item") : "none-" + ((g && typeof g.className === "string" && g.className.split(/\s+/)[0]) || (g && g.tagName) || "-"));
        setTimeout(changed, 0); return;
      }
    }, true);

    class BasesView extends X.ItemView {
      constructor(leaf) {
        super(leaf);
        this.navigation = true; this.icon = "lucide-database";
        this.initBody(null);
      }
      /* goal bases-p5: the body shared by the leaf view and the embeds (BasesEmbed below): header + toolbar, notice,
         error banner and the renderer host. e = null (a leaf) or { scroller, view } (an embed: rows bound against
         the note's scroller, BASES-UI-35) */
      initBody(e) {
        this.path = null; this.file = null; this.handle = null; this.viewName = e && e.view || null;
        this.nav = null;    // { to }: the file a setState is opening here, until it is loaded (#695)
        this.meta = null; this.q = null; this.err = null; this.notice = null;
        this.firstMs = null; this.t0 = 0; this.seq = 0; this.busy = null; this.again = false;
        this.contentEl.classList.add("bases-view-content");
        this.headerBox = el("div", "bases-header");
        this.toolbar = el("div", "bases-toolbar");
        this.headerBox.appendChild(this.toolbar);
        this.noticeEl = el("div", "bases-notice"); this.noticeEl.hidden = true;
        this.errEl = el("div", "bases-error"); this.errEl.hidden = true;
        this.tableHost = el("div", "bases-table-host");
        this.contentEl.append(this.headerBox, this.noticeEl, this.errEl, this.tableHost);
        this.kind = "table";
        this.table = T.create(this.tableHost, this.rOpts = {
          tx,
          fetch: (from, to) => this.fetch(from, to),
          onLink: (p, ev) => { if (typeof deps.open === "function") deps.open(p, ev); },
          imgSrc: p => (typeof deps.imgSrc === "function" ? deps.imgSrc(p) : null),
          onError: e => console.error("[bases] query:", e),
          onScrollIdle: () => changed(),
          edit: cellx ? cellx.hook(this) : null,
          editMoved: () => { if (cellx) cellx.moved(); },
          scroller: e && e.scroller || null,   // an embed: the note scroller (BASES-UI-35)
          icon, changed,
          // goal bases-p5a: the board's gestures; every write is done here (bases-kanban.js never writes)
          kanban: {
            drop: (path, from, to) => this.kanbanDrop(path, from, to),
            moveColumn: (key, at, shown) => this.kanbanMoveColumn(key, at, shown),
            newNote: (col, anchor) => { if (tbx && tbx.newItem && this.handle) tbx.newItem(this, anchor, col); },
            chooseProperty: () => { if (tbx && this.tbItems && this.tbItems.group) tbx.onItem(this, "group", this.tbItems.group); },
            undo: () => this.kanbanUndo(),
          },
        });
        this.kundo = [];    // the board's undo stack: {k: "cell"} (cellx holds the span) | {k: "move", from, to}
        this.kst = { writes: 0, zero: 0, moves: 0, undos: 0, refused: 0, none: 0, cols: 0, last: "-" };
        this.buildToolbar();
        /* BASES-UI-18: right-click on a column header opens the header menu (cells: no menu here, P4) */
        this.tableHost.addEventListener("contextmenu", e => {
          const td = e.target && e.target.closest ? e.target.closest(".bases-thead .bases-td") : null;
          if (!td || !tbx) return;
          e.preventDefault(); e.stopPropagation();
          tbx.headerMenu(this, td.dataset.property || "", td);
        });
        views.add(this);
      }
      /* goal bases-p5: the renderer follows the view's type — table (bases-table.js), cards (bases-cards.js),
         list (bases-list.js), kanban (bases-kanban.js, goal bases-p5a). Returns true when the renderer was replaced
         (the caller then sets a fresh result instead of refreshing) */
      useKind(type) {
        const k = type === "cards" && RENDER.cards ? "cards" : type === "list" && RENDER.list ? "list" : type === "kanban" && RENDER.kanban ? "kanban" : "table";
        if (k === this.kind) return false;
        if (cellx) cellx.closeAll(this);
        try { this.table.destroy(); } catch (_) {}
        this.kind = k;
        this.table = (k === "cards" ? RENDER.cards : k === "list" ? RENDER.list : k === "kanban" ? RENDER.kanban : T).create(this.tableHost, this.rOpts);
        return true;
      }
      /* ---------------------------------------------------------------- Kanban writes (goal bases-p5a)
         card drop (UI-52): q.kanban.drop says what it writes —
           set  = the groupBy key of that one note through the P4 cell path (BASES-SEM-27; None column = key removed)
           move = groupBy file.folder: the FILE moves into the column's folder through the app's rename path
                  (move_note: vaultfs, inside the vault, no symlink follow, O_EXCL so an existing name is refused;
                  links per the existing consent rules), after a confirm prompt naming both (BASES-SEM-28)
           none = a derived key (formula / other file.*): nothing is written, columns unchanged (BASES-SEM-28)
         Ctrl+Z on the board undoes the newest drop (a move goes back the same way). */
      async kanbanDrop(path, from, to) {
        const k = this.q && this.q.kanban, s = this.kst;
        if (!k || !from || !to) return;
        const md = /\.md$/i.test(String(path));
        if (k.drop === "set") {
          if (!cellx || !md) { s.refused++; s.last = "refused"; if (!md && typeof deps.notice === "function") deps.notice(tx("bases-kanban-not-note", "Only notes can be moved between columns.")); changed(); return; }
          const out = await cellx.drop(this, path, k.key, to.value === undefined ? null : to.value);
          if (out === "ok") { s.writes++; this.kundo.push({ k: "cell" }); }
          else if (out === "zero") s.zero++;
          else s.refused++;
          s.last = out; changed();
          return;
        }
        if (k.drop === "move") {
          if (!md) { s.refused++; s.last = "refused"; if (typeof deps.notice === "function") deps.notice(tx("bases-kanban-not-note", "Only notes can be moved between columns.")); changed(); return; }
          const folder = String(to.value == null ? "" : to.value).replace(/^\/+|\/+$/g, "");
          const old = String(path).replace(/\.md$/i, ""), base = old.split("/").pop();
          const nn = folder ? folder + "/" + base : base;
          if (nn === old) { s.zero++; s.last = "zero"; changed(); return; }
          const ok = await this.confirmMove(base, folder || "/");
          if (!ok) { s.zero++; s.last = "cancel"; changed(); return; }
          const done = typeof deps.rename === "function" ? await deps.rename(old, nn) : false;
          if (done) { s.moves++; s.last = "move"; this.kundo.push({ k: "move", from: nn, to: old }); }
          else { s.refused++; s.last = "refused"; }
          changed(); touched();
          return;
        }
        s.none++; s.last = "none";
        if (typeof deps.notice === "function") deps.notice(tx("bases-kanban-derived", "These columns come from a computed property; moving a card changes nothing."));
        changed();
      }
      async kanbanUndo() {
        const u = this.kundo.pop(), s = this.kst;
        if (!u) return false;
        let ok = false;
        if (u.k === "cell") ok = !!(cellx && await cellx.undo(this));
        else if (typeof deps.rename === "function") { ok = !!await deps.rename(u.from, u.to); touched(); }
        if (ok) { s.undos++; s.last = "undo"; }
        changed();
        return ok;
      }
      /* column drag (UI-52, SEM-29): the view's groupOrder through the D-3 writer (bases_edit moveGroup: comments,
         unknown keys and order kept; seeded from the shown columns when the view has none) */
      async kanbanMoveColumn(key, at, shown) {
        if (!tbx || !this.q) return;
        const op = { kind: "moveGroup", view: { index: this.q.viewIx, name: this.q.view }, key, shown };
        if (at && Object.prototype.hasOwnProperty.call(at, "before")) op.before = at.before;
        const ok = await tbx.write(this, op);
        if (ok) { this.kst.cols++; this.kst.last = "column"; }
        changed();
      }
      /* KD-2: the folder drop asks first (Move / Cancel; Escape or a click outside = Cancel) */
      confirmMove(name, folder) {
        return new Promise(res => {
          if (this.moveAsk) this.moveAsk(false);
          const wrap = el("div", "modal-container bases-kanban-move mod-dim");
          const bg = el("div", "modal-bg"), m = el("div", "modal");
          m.appendChild(el("div", "modal-title", tx("bases-kanban-move-title", "Move note")));
          m.appendChild(el("div", "modal-content", tx("bases-kanban-move-text", "Move \"" + name + "\" to \"" + folder + "\"?", { name, folder })));
          const bc = el("div", "modal-button-container");
          const yes = el("button", "mod-cta", tx("bases-kanban-move", "Move"));
          const no = el("button", "mod-cancel", tx("bases-kanban-cancel", "Cancel"));
          bc.append(yes, no); m.appendChild(bc); wrap.append(bg, m);
          let over = false;
          const done = v => { if (over) return; over = true; if (this.moveAsk === done) this.moveAsk = null; wrap.remove(); res(v); changed(); };
          this.moveAsk = done;
          yes.addEventListener("click", e => { e.stopPropagation(); done(true); });
          no.addEventListener("click", e => { e.stopPropagation(); done(false); });
          bg.addEventListener("click", () => done(false));
          wrap.addEventListener("mousedown", e => e.stopPropagation());
          wrap.addEventListener("keydown", e => { e.stopPropagation(); if (e.key === "Escape") { e.preventDefault(); done(false); } });
          Cur.body.appendChild(wrap);
          try { yes.focus(); } catch (_) {}
          changed();
        });
      }
      /* harness probe (phases basesui kanban-* / baseslive kanban-* / basessec drop-*), one token per open board:
         [bkb:<path>|st=<columns|nogroupby|nocolumns>|dk=<set|move|none>|c=<label>:<count>@<header x,y>;..|k=<card>@<column ix>@<x,y>;..
              |cr=<column ix>@<header + x,y>;..|nw=<column ix>@<New x,y>;..|ph=<placeholder button x,y or ->|lf=<lifted card>@<target ix> or -
              |dg=<pointer drag kind:ix>target or -|mv=<move prompt: move x,y>/<cancel x,y> or -|n=<writes>/<zero>/<moves>/<undos>/<refused>/<none>/<column writes>|last=<last>] */
      /*#census-fn*/
      censusKb() {
        if (this.kind !== "kanban" || !this.path || !this.table.board) return "";
        const nm = v => String(v == null ? "-" : v).replace(/[\[\]|;,@:\s]+/g, "_");
        const at = e => { if (!e || typeof e.getBoundingClientRect !== "function") return ""; const r = e.getBoundingClientRect(); return r.width > 0 && r.height > 0 ? Math.round(r.x + r.width / 2) + "," + Math.round(r.y + r.height / 2) : ""; };
        const k = this.q && this.q.kanban || {}, b = this.table.board(), ks = this.table.kstats();
        const c = [], cards = [], cr = [], nw = [];
        b.cols.forEach((ce, i) => {
          const d = b.data[i] || {};
          const h = ce.querySelector(".bases-kanban-column-header");
          c.push(nm(d.label === "" ? "(blank)" : d.label) + ":" + (d.count || 0) + "@" + (at(h) || "-"));
          const p = at(ce.querySelector(".bases-kanban-column-create")); if (p) cr.push(i + "@" + p);
          const f = at(ce.querySelector(".bases-kanban-column-footer .text-icon-button")); if (f) nw.push(i + "@" + f);
          for (const n of ce.querySelectorAll(".bases-kanban-card")) { if (cards.length >= 80) break; const pc = at(n); if (pc) cards.push(nm(String(n.dataset.path).split("/").pop().replace(/\.md$/i, "")) + "@" + i + "@" + pc); }
        });
        const ph = at(this.contentEl.querySelector(".bases-kanban-placeholder .text-icon-button")) || "-";
        let mv = "-";
        const mp = typeof document !== "undefined" && document.querySelector ? document.querySelector(".bases-kanban-move") : null;
        if (mp) { const bs = mp.querySelectorAll("button"); if (bs.length >= 2) mv = at(bs[0]) + "/" + at(bs[1]); }
        const s = this.kst;
        return "[bkb:" + nm(this.path) + "|st=" + nm(k.state) + "|dk=" + nm(k.drop) + "|c=" + c.join(";") + "|k=" + cards.join(";") + "|cr=" + cr.join(";") + "|nw=" + nw.join(";") +
          "|ph=" + ph + "|lf=" + (ks.lift ? nm(String(ks.lift.path).split("/").pop().replace(/\.md$/i, "")) + "@" + ks.lift.target : "-") +
          "|dg=" + (ks.drag ? ks.drag.kind + ":" + ks.drag.ix + ">" + ks.drag.target : "-") + "|mv=" + mv +
          "|n=" + [s.writes, s.zero, s.moves, s.undos, s.refused, s.none, s.cols].join("/") + "|last=" + nm(s.last) + "]";
      }
      /* the formula editor panel (UI-42) for formula `name` */
      editFormula(name) { if (tbx) tbx.editFormula(this, name); }
      /* the open call (an embedded fence overrides it: bases_open_src) */
      openCmd(p, a) { return inv("bases_open", Object.assign({ path: p }, a)); }
      getViewType() { return VIEW; }
      getDisplayText() { return this.path ? stem(this.path) : "Bases"; }
      getIcon() { return this.icon; }
      getState() { return this.path ? Object.assign({ file: this.path }, this.viewName ? { viewName: this.viewName } : {}) : {}; }
      async setState(state) {
        const p = state && typeof state.file === "string" ? state.file.replace(/^\/+/, "") : (state && state.file && state.file.path) || "";
        const vn = state && typeof state.viewName === "string" ? state.viewName : null;
        if (!p) return;
        if (p === this.path && (vn === null || vn === this.viewName)) return;
        if (vn !== null) this.viewName = vn;
        // File recovery (FR-TYPES-11, stock: a .base gets history): opening a base in its view is its baseline snapshot,
        // as a note in an editor (main.js FR.opened) and a board (canvas.js). Without it, Bases ON (#682) left an
        // opened .base with no history at all, so the File recovery picker never offered it.
        // #695: this.path stays the OLD file until bases_open answers; nav names the new one from the first moment
        const nav = this.nav = { to: p };
        try {
          if (p !== this.path) { try { if (typeof FR !== "undefined" && FR) await FR.opened(p); } catch (_) {} }
          await this.load(p);
        } finally { if (this.nav === nav) this.nav = null; }   // a newer setState owns it now
      }
      buildToolbar() {
        const tb = this.toolbar;
        tb.textContent = "";
        const item = (cls, label, ic, aux) => {
          const it = el("div", "bases-toolbar-item " + cls);
          const b = el("div", "text-icon-button");
          b.tabIndex = 0;
          const i = el("span", "text-button-icon"); i.innerHTML = icon(ic);
          b.append(i, el("span", "text-button-label", label));
          if (aux) { const a = el("span", "text-button-icon mod-aux"); a.innerHTML = icon("chevrons-up-down"); b.appendChild(a); }
          it.appendChild(b); it._btn = b;
          tb.appendChild(it);
          return it;
        };
        this.viewsItem = item("bases-toolbar-views-menu", this.viewLabel(), "table", true);
        this.countItem = item("bases-toolbar-results-menu bases-toolbar-result-count", this.q ? this.countLabel() : "", "");
        this.viewsItem.dataset.kind = "views"; this.countItem.dataset.kind = "results";
        tb.appendChild(el("div", "bases-toolbar-spacer"));
        for (const [k, cls, en, ic] of TOOLBAR) {
          const it = item(cls, tx("bases-tb-" + k, en), ic);
          it.dataset.kind = k;
        }
        this.tbItems = {};
        for (const it of tb.querySelectorAll(".bases-toolbar-item")) {
          const k = it.dataset.kind; this.tbItems[k] = it;
          if (!tbx || !LIVE.has(k)) { it.setAttribute("aria-disabled", "true"); continue; }   // not wired (yet): inert, as in P2
          const b = it._btn;
          const go = () => { tbx.onItem(this, k, it); };
          b.addEventListener("click", go);
          b.addEventListener("keydown", e => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); go(); } });
        }
        // goal bases-p5 UI-33 (stock e00): a fence embed's "Edit this block" (</>) is the toolbar's LAST item, always shown
        if (this.editBtn) tb.appendChild(this.editBtn);
      }
      viewLabel() { return (this.q && this.q.view) || this.viewName || tx("bases-view-default", "View"); }
      /* BASES-UI-14: the toolbar count keeps the UNFILTERED view count while a search is active */
      countLabel() { const n = this.search ? (this.fullCount == null ? (this.q ? this.q.count : 0) : this.fullCount) : (this.q ? this.q.count : 0); return n === 1 ? tx("bases-results-one", "1 result") : tx("bases-results", n + " results", { count: String(n) }); }   // a string: no locale digit grouping, English stays byte-identical
      paintToolbar() {
        const l = this.viewsItem && this.viewsItem.querySelector(".text-button-label"); if (l) l.textContent = this.viewLabel();
        const c = this.countItem && this.countItem.querySelector(".text-button-label"); if (c) c.textContent = this.q ? this.countLabel() : "";
        // badges (UI-7): the number of sort rows on Sort; Search is active while its row is open
        const s = this.tbItems && this.tbItems.sort;
        if (s) { const n = this.q && this.q.sorts || 0; let bd = s.querySelector(".toolbar-badge"); if (n && !bd) { bd = el("span", "toolbar-badge"); s._btn.appendChild(bd); } if (bd) { if (n) bd.textContent = String(n); else bd.remove(); } s.classList.toggle("has-badge", !!n); }
        const se = this.tbItems && this.tbItems.search; if (se) se.classList.toggle("is-active", !!this.searchRow);
        if (this.searchCount) this.searchCount.textContent = tx("bases-search-showing", "Showing " + (this.q ? this.q.count : 0), { count: String(this.q ? this.q.count : 0) });
      }
      changed() { changed(); }
      tzName() { return tz(); }
      /* the views menu picked another view: fresh first window, view kept in the leaf state */
      async switchView(name) {
        if (name === this.viewName && name !== null) return;
        this.viewName = name; this.fullCount = null; this.setNotice(null);
        if (this.q) this.q = Object.assign({}, this.q, { view: name });
        this.paintToolbar();
        try { if (this.leaf && this.leaf.updateHeader) this.leaf.updateHeader(); } catch (_) {}
        await this.requery(true, true);
        if (name === null && this.q) this.viewName = this.q.view;
        try { if (deps.saveLayout) deps.saveLayout(); } catch (_) {}
        changed();
      }
      setError(e, quiet) {   // quiet: the caller publishes the change itself (first paint: after the frame)
        this.err = e || null;
        this.errEl.hidden = !e;
        this.errEl.textContent = e ? (e.line ? tx("bases-err-at", e.banner + " (line " + e.line + ", column " + e.col + ")", { text: e.banner, line: String(e.line), n: String(e.col) }) : e.banner) : "";
        this.tableHost.hidden = !!e;
        if (!quiet) changed();
      }
      setNotice(s) { this.notice = s || null; this.noticeEl.hidden = !s; this.noticeEl.textContent = s || ""; }
      async load(p) {
        const seq = ++this.seq;
        this.t0 = now(); this.firstMs = null;
        if (this.handle && p !== this.path) { try { await inv("bases_close", { handle: this.handle }); } catch (_) {} this.handle = null; }
        let meta;
        // perf (goal bases-p2b): the first window rides on bases_open (q) — one IPC round trip before first rows
        const w = this.firstWindow(0), fw = { view: this.viewName || null, from: w[0], to: w[1], tz: tz() };
        try { meta = await this.openCmd(p, this.handle ? { handle: this.handle, ...fw } : fw); }
        catch (e) { if (seq === this.seq) { this.path = p; this.setError({ banner: tx("bases-err-open", "This base could not be opened: " + errText(e), { error: errText(e) }) }); } return; }
        this.tm = { open: Math.round(now() - this.t0) };
        if (seq !== this.seq) return;
        this.path = p; this.handle = meta.handle; this.meta = meta;
        this.file = typeof deps.fileOf === "function" ? deps.fileOf(p) : null;
        try { if (this.leaf && this.leaf.updateHeader) this.leaf.updateHeader(); } catch (_) {}
        if (meta.error) { this.setError(meta.error); this.paintToolbar(); return; }
        await this.requery(true, true, meta.q && !meta.q.qerr ? meta.q : null);
      }
      /* the window [a, b) fetched around scroll offset top: the viewport plus a margin */
      firstWindow(top) {
        const h = 30, vh = (this.tableHost.clientHeight || 800);
        const a = Math.max(0, Math.floor(top / h) - 48);
        return [a, a + Math.ceil(vh / h) + 96];
      }
      /* one window of the current view; the first window of a fresh result is sized from the viewport */
      ask(from, to, fresh) {
        return inv("bases_query", { handle: this.handle, view: this.viewName || null, this: this.thisPath || null, from, to, search: this.search || null, tz: tz(), fresh: !!fresh });
      }
      async fetch(from, to) {
        if (!this.handle) return null;
        const q = await this.ask(from, to, false);
        return q && !q.error ? q : null;
      }
      /* fresh query (open / live). keep = keep the scroll position (live update) */
      async requery(fresh, first, pre) {   // pre: the first window already answered by bases_open
        if (!this.handle) return;
        if (this.busy) { this.again = true; return this.busy; }
        const run = async () => {
          const seq = this.seq;
          const keepTop = first ? 0 : this.table.scrollTop();
          const [a, b] = this.firstWindow(keepTop);
          let q;
          try { q = pre || await this.ask(a, b, fresh); if (first && this.tm) { this.tm.query = Math.round(now() - this.t0); this.tm.srv = q && q.ms; } }
          catch (e) { if (seq === this.seq) this.setError({ banner: tx("bases-err-query", "This base could not be queried: " + errText(e), { error: errText(e) }) }); return; }
          if (seq !== this.seq) return;
          if (q.error) { this.setError(q.error); this.paintToolbar(); return; }
          // BASES-UI-58: the view is gone (removed / renamed by an external write) -> first view + one-line notice
          if (q.missing) {
            this.setNotice(tx("bases-view-missing", "View \"" + q.missing + "\" not found. Showing \"" + q.view + "\".", { name: q.missing, text: q.view }));
            this.viewName = q.view;
          } else if (this.notice && !first) { /* keep the notice until the next open */ }
          else this.setNotice(null);
          if (!this.viewName) this.viewName = q.view;
          this.setError(null, first);
          this.q = q;
          if (!this.search) this.fullCount = q.count;
          if (this.useKind(q.viewType)) first = true;   // another renderer: a fresh set (scroll from the top)
          if (first) { this.table.set(q); if (this.tm) this.tm.set = Math.round(now() - this.t0); } else { this.table.refresh(q); this.table.scrollTop(keepTop); }
          this.paintToolbar();
          if (first) {
            const t0 = this.t0;
            requestAnimationFrame(() => { if (seq === this.seq && this.firstMs === null) { this.firstMs = Math.round(now() - t0); changed(); } });
          }
          if (!first) changed();   // first: the rAF above publishes once the rows are painted (no census build before the frame)
        };
        this.busy = run().finally(() => { this.busy = null; });
        await this.busy;
        if (this.again) { this.again = false; await this.requery(true, false); }
      }
      /* D-5: the base file itself changed on disk: re-read into the same handle, keep view + scroll */
      async reapply() {
        if (!this.path || !this.handle) return;
        const seq = this.seq;
        let meta;
        try { meta = await this.openCmd(this.path, { handle: this.handle }); } catch (e) { console.error("[bases] reapply:", e); return; }
        if (seq !== this.seq) return;
        this.meta = meta; this.handle = meta.handle;
        this.reapplied = (this.reapplied || 0) + 1;
        if (meta.error) { this.setError(meta.error); return; }
        this.setNotice(null);
        await this.requery(true, false);
      }
      async renamed(to) {
        this.path = to;
        this.file = typeof deps.fileOf === "function" ? deps.fileOf(to) : null;
        try { if (this.leaf && this.leaf.updateHeader) this.leaf.updateHeader(); } catch (_) {}
        await this.reapply();
      }
      /* goal bases-p5 layout probe (cards / list), shared by the leaf token [bsk:] and the embed token [bemb:]:
         vt=<table|cards|list>|g=<cols>x<item w>x<item h>x<cover h>|cv=<img>/<fill>/<blank>/<blocked>
         |ttl=<first in-viewport item's title (cards) / first value (list) centre x,y, or ->|ph=<remote>/<outside>/<scheme>/<missing>
         |img=<remote src>/<all img> */
      censusK() {
        const c = this.contentEl, q = sel => c.querySelectorAll(sel);
        const s = this.table.stats();
        const imgs = [...q("img")], remote = imgs.filter(i => /^(https?:)?\/\//i.test(i.getAttribute("src") || "")).length;
        const ph = k => q('.bases-image-blocked[data-blocked="' + k + '"]').length;
        // covers classified per element (plain class selectors + child scan: works on the DOM and the JSC test stub)
        const cv = [0, 0, 0, 0];
        for (const e of q(".bases-cards-cover")) {
          const ch = [...(e.children || [])];
          if (ch.some(x => x.tagName === "IMG")) cv[0]++;
          else if (e.classList.contains("mod-color")) cv[1]++;
          else if (ch.some(x => x.classList && x.classList.contains("bases-image-blocked"))) cv[3]++;
          else if (e.classList.contains("is-empty")) cv[2]++;
        }
        let ttl = "-";
        const p0 = this.kind === "cards" || this.kind === "list" ? this.table.visiblePaths()[0] : null;
        const n0 = p0 == null ? null : [...q(".bases-cards-item,.bases-list-item")].find(n => !n.hidden && n.dataset.path === p0);
        const pick = n => { if (!n) return null; const tt = [...(n.querySelectorAll(".mod-title") || [])][0]; return tt ? [...tt.querySelectorAll(".bases-cards-line")][0] || null : [...n.querySelectorAll(".bases-rendered-value")][0] || null; };
        const t = pick(n0);
        if (t && typeof t.getBoundingClientRect === "function") {
          const r = t.getBoundingClientRect();
          if (r.width > 0 && r.height > 0) ttl = Math.round(r.x + r.width / 2) + "," + Math.round(r.y + r.height / 2);
        }
        const g = typeof this.table.geometry === "function" ? this.table.geometry() : null;
        return "vt=" + (this.kind || "table") + "|g=" + (s.cols || 0) + "x" + (s.itemW || 0) + "x" + (s.rowH || 0) + "x" + (g && g.cover || 0) +
          "|cv=" + cv.join("/") + "|ttl=" + ttl + "|ph=" + ph("remote") + "/" + ph("outside") + "/" + ph("scheme") + "/" + ph("missing") +
          "|img=" + remote + "/" + imgs.length;
      }
      /*#census-fn*/
      census() {
        if (!this.path) return "";
        const s = this.table.stats();
        const clean = v => String(v == null ? "-" : v).replace(/[\[\]|,\s]+/g, "_");
        return "[bases:" + clean(this.path) + "," + clean(this.q ? this.q.view : this.viewName) + "," + (this.q ? this.q.count : -1) + "," + s.dom + "," + s.maxDom +
          "," + (this.firstMs === null ? -1 : this.firstMs) + "," + (this.err ? "err" : "ok") + "," + (this.reapplied || 0) + "," + (this.notice ? "miss" : "-") + "]" +
          " " + (() => { try { return this.censusX(s, clean); } catch (e) { return "[bsx:" + clean(this.path) + "|err=" + clean(e && e.message) + "]"; } })();
      }
      /* goal bases-p7, harness phase basestheme (E2E-3 parity, BASES-UI-37/38), one token per open base leaf:
         [bvar:<path>|th=<light|dark>|vw=<name>=<value>;..|tb=<name>=<value>;..|nw=<toolbar h>/<shown labels>/<view scrollW>/<view clientW>/<inner W>|mr=<open toolbar menu x,y,w,h or ->|tr=<toolbar x,y,w,h>|vr=<view x,w,offsetW,clientW,parent x,w>]
         vw = the computed --bases-* custom properties of .bases-view (the 57 names stock publishes, recon ui-f-vars-*.json);
         tb = only the names whose value on .bases-toolbar differs from vw (stock: view padding, embed border width);
         nw = narrow-window layout (UI-38): toolbar height, the item kinds whose text label is displayed, horizontal scroll.
         Values: '[ ] | ; , whitespace' -> '_' (the harness normalises stock values the same way). */
      /*#census-fn*/
      censusVars() {
        if (this.isEmbed || !this.path || !this.contentEl) return "";
        const vw = this.contentEl.querySelector(".bases-view"), tb = this.toolbar;
        if (!vw || !tb || typeof getComputedStyle !== "function") return "";
        const nm = v => String(v == null ? "-" : v).trim().replace(/[\[\]|;,\s]+/g, "_");
        const a = getComputedStyle(vw), b = getComputedStyle(tb);
        const V = [], T = [];
        for (const n of BASES_VAR_NAMES) {
          const x = nm(a.getPropertyValue(n)), y = nm(b.getPropertyValue(n));
          V.push(n + "=" + x); if (y !== x) T.push(n + "=" + y);
        }
        const lab = [...tb.querySelectorAll(".bases-toolbar-item")].filter(i => {
          const l = i.querySelector(".text-button-label"); return l && getComputedStyle(l).display !== "none" && l.getBoundingClientRect().width > 0;
        }).map(i => ([...i.classList].find(c => c !== "bases-toolbar-item") || "item").replace(/^bases-toolbar-/, ""));
        const th = document.body.classList.contains("theme-dark") ? "dark" : document.body.classList.contains("theme-light") ? "light" : "-";
        return "[bvar:" + nm(this.path) + "|th=" + th + "|vw=" + V.join(";") + "|tb=" + T.join(";") +
          "|nw=" + Math.round(tb.getBoundingClientRect().height) + "/" + (lab.join("+") || "-") + "/" + vw.scrollWidth + "/" + vw.clientWidth + "/" + innerWidth +
          "|mr=" + (m => { if (!m) return "-"; const r = m.getBoundingClientRect(); return [r.x, r.y, r.width, r.height].map(Math.round).join(","); })([...document.querySelectorAll(".menu.bases-toolbar-menu")].find(m => m.getClientRects().length > 0)) +
          "|tr=" + (r => [r.x, r.y, r.width, r.height].map(Math.round).join(","))(tb.getBoundingClientRect()) +
          "|vr=" + (r => { const p = (vw.parentElement || vw).getBoundingClientRect(); return [r.x, r.width, vw.offsetWidth, vw.clientWidth, p.x, p.width].map(Math.round).join(","); })(vw.getBoundingClientRect()) + "]";
      }
      /* harness probe (phases basesui / baseslive / basessec / basesperf), one token per open base:
         [bsx:<path>|fr=<n>/<p95>/<max>/<frames over 50 ms>|img=<remote src>/<all img>|ph=<remote>/<outside>/<scheme>/<missing>
              |d2=<script>/<iframe>/<on* attrs>/<javascript: urls>|rows=<visible row names ; separated>|top=<scrollTop>
              |hd=<header top - scroller top>|w=<column px / separated>|cols=<header names ; separated>|xy=<x,y,w,h>
              |tm=<timings>]
         followed by the P3 toolbar token (goal bases-p3; separate so the P2 token keeps its shape):
         [bst:<path>|mn=<open toolbar menu kind or ->|wr=<toolbar writes that changed bytes>|sr=<search hits>/<view count> or -] */
      /*#census-fn*/
      censusX(s, clean) {
        const c = this.contentEl, q = sel => c.querySelectorAll(sel);
        const nm = v => String(v).replace(/[\[\]|;,\s]+/g, "_");
        const imgs = [...q("img")], remote = imgs.filter(i => /^(https?:)?\/\//i.test(i.getAttribute("src") || "")).length;
        const ph = k => q('.bases-image-blocked[data-blocked="' + k + '"]').length;
        let on = 0, js = 0;
        for (const e of q("*")) for (const a of e.attributes) {
          if (/^on/i.test(a.name)) on++;
          if (/^\s*javascript:/i.test(a.value) && /^(href|src|action|formaction|xlink:href)$/i.test(a.name)) js++;
        }
        const vr = this.table.el.getBoundingClientRect(), hr = this.table.head.getBoundingClientRect(), cr = c.getBoundingClientRect();
        const rows = this.table.visiblePaths().slice(0, 12).map(p => nm(String(p).split("/").pop().replace(/\.md$/i, "")));
        const cols = this.q ? (this.q.headers || []).map(nm) : [];
        const f = s.fr;
        return "[bsx:" + clean(this.path) + "|fr=" + f.n + "/" + f.p95 + "/" + f.max + "/" + f.o50 + "|img=" + remote + "/" + imgs.length +
          "|ph=" + ph("remote") + "/" + ph("outside") + "/" + ph("scheme") + "/" + ph("missing") +
          "|d2=" + q("script").length + "/" + q("iframe,object,embed,frame").length + "/" + on + "/" + js +
          "|rows=" + rows.join(";") + "|top=" + Math.round(this.table.scrollTop()) + "|hd=" + Math.round(hr.top - vr.top) +
          "|w=" + (s.widths || []).join("/") + "|cols=" + cols.join(";") +
          "|xy=" + Math.round(cr.x) + "," + Math.round(cr.y) + "," + Math.round(cr.width) + "," + Math.round(cr.height) +
          "|tm=" + (t => t ? [t.open, t.query, t.srv, t.set].map(v => v == null ? "-" : v).join("/") : "-")(this.tm) + "/" + (lastWarm ? lastWarm.ms + (lastWarm.built ? "b" : "h") : "-") + "]" +
          " [bst:" + clean(this.path) + "|mn=" + (m => m ? m.kind : "-")(tbx && tbx.openMenu()) + "|wr=" + (this.writes || 0) + "|sr=" + (this.searchRow ? (this.q ? this.q.count : 0) + "/" + (this.fullCount == null ? "-" : this.fullCount) : "-") + "]";
      }
      /*#census-fn*/
      censusG() {
        const winOf = e => (e.ownerDocument && e.ownerDocument.defaultView) || Cur.win;   // #763: a view is measured in its own window
        if (!this.path || !this.contentEl || typeof this.contentEl.getBoundingClientRect !== "function") return "";
        const nm = s => String(s == null ? "" : s).trim().replace(/[\[\]|;,@\/\s]+/g, "_").slice(0, 40);
        const at = e => { const r = e.getBoundingClientRect(); return r && r.width > 0 && r.height > 0 ? Math.round(r.x + r.width / 2) + "," + Math.round(r.y + r.height / 2) : ""; };
        const tb = [];
        for (const [k, e] of Object.entries(this.tbItems || {})) { const p = at(e._btn || e);   // the clickable button (the item box can be wider: filter, properties)
          if (p) tb.push(k + "@" + p); }
        const hd = [];
        for (const e of this.contentEl.querySelectorAll(".bases-thead .bases-td")) { const p = at(e); if (p) hd.push(nm(e.dataset.property || e.textContent) + "@" + p); }
        const mi = [], m = tbx && tbx.openMenu();
        /* in view = the centre is inside the window and inside every clipping (overflow) ancestor up to the menu: a row
           scrolled out of the property list is not published (geometry only — a greyed, pointer-events:none row still is) */
        const hit = e => {
          if (typeof getComputedStyle !== "function") return true;
          const r = e.getBoundingClientRect(), cx = r.x + r.width / 2, cy = r.y + r.height / 2;
          if (cx < 0 || cy < 0 || cx > (winOf(e).innerWidth || 1e9) || cy > (winOf(e).innerHeight || 1e9)) return false;
          for (let a = e.parentElement; a && a !== Cur.body; a = a.parentElement) {
            const cs = getComputedStyle(a);
            if (cs && /(auto|scroll|hidden)/.test(String(cs.overflowY) + String(cs.overflowX))) { const q = a.getBoundingClientRect(); if (cx < q.left || cx > q.right || cy < q.top || cy > q.bottom) return false; }
            if (m && a === m.dom) break;
          }
          return true;
        };
        if (m && m.dom) {
          const sel = ".bases-toolbar-menu-item-name, .bases-toolbar-menu-item-icon, .text-icon-button, button, select, input, textarea, .clickable-icon, .bases-toolbar-section-header, .menu-item";
          for (const e of m.dom.querySelectorAll(sel)) {
            const p = at(e); if (!p || !hit(e)) continue;   // in view only (not scrolled out of the list)
            const tag = e.tagName.toLowerCase();
            let l = e.getAttribute("aria-label") || "";
            if (tag === "select") l = "sel:" + (e.className.split(/\s+/).filter(k => k && k !== "dropdown")[0] || "select") + "=" + (e.selectedIndex >= 0 && e.options[e.selectedIndex] ? e.options[e.selectedIndex].textContent : "");
            else if (tag === "input") l = "in:" + (e.placeholder || e.type || "input") + (e.value ? "=" + e.value : "");
            else if (tag === "textarea") l = "ta:" + (e.placeholder || "textarea");
            else if (!l) l = e.textContent || (e.className.split(/\s+/)[0] || tag);
            mi.push(nm(l) + "@" + p);
            if (mi.length >= 80) break;
          }
        }
        return "[btg:" + String(this.path).replace(/[\[\]|,\s]+/g, "_") + "|tb=" + tb.join("/") + "|hd=" + hd.join("/") + "|mi=" + mi.join(";") + "|me=" + nm(tbx && tbx.lastItem ? tbx.lastItem() : "-") + "|md=" + nm(lastDown) + "]";
      }
      /* goal bases-p4 harness probe (phases basesui cell-* / baseslive edit-while-open), one token per open base:
         [bce:<path>|ed=<note>:<column>:<type> or -|er=<inline error> or -|cf=<conflict prompt open 0/1>|st=<writes>/<zero-byte leaves>/<conflicts>/<undos>/<renames>
              |last=<last outcome>|sel=<note>:<column index> or -|ro=<tooltip of the selected cell> or -
              |cb=<mine x,y>/<theirs x,y> or -|cx=<note>:<column index>@x,y;..(centres of the body cells IN VIEW: window + scroll view, below the sticky header, screen order)
              |sr=<left,top,width,height of the selected cell> or -] (sr anchors the stock 360x90 ui-i26 crop: cell left-80, top-30) */
      /*#census-fn*/
      censusC() {
        if (!cellx || !this.path) return "";
        const nm = v => String(v == null ? "-" : v).replace(/[\[\]|;,@:\s]+/g, "_");
        const ctr = e => { const r = e.getBoundingClientRect(); return Math.round(r.x + r.width / 2) + "," + Math.round(r.y + r.height / 2); };
        const note = p => nm(String(p).split("/").pop().replace(/\.md$/i, ""));
        const e = cellx.editing();
        const s = cellx.stats(), sel = this.table.selected();
        let ro = "-", sr = "-";
        if (sel) {
          const td = this.table.tdOf(sel.path, sel.ci);
          if (td && td.title) ro = nm(td.title);
          if (td) { const r = td.getBoundingClientRect(); sr = [r.x, r.y, r.width, r.height].map(Math.round).join(","); }
        }
        let cb = "-";
        const cf = typeof document !== "undefined" && document.querySelector ? document.querySelector(".bases-cell-conflict") : null;
        if (cf) { const b = cf.querySelectorAll("button"); if (b.length >= 2) cb = ctr(b[0]) + "/" + ctr(b[1]); }
        // cx = centres of the body cells that are IN VIEW (like btg mi=): inside the window and the scroll view,
        // below the sticky header and above a shown summary; rows in screen order (the virtual pool's DOM order is arbitrary)
        const cx = [];
        const winOf = e => (e.ownerDocument && e.ownerDocument.defaultView) || Cur.win;
        const vw = this.table.el, vr = vw.getBoundingClientRect();
        const hd = this.table.head ? this.table.head.getBoundingClientRect() : null;
        const ft = vw.querySelector(".bases-table-summary");
        const fr = ft && !ft.hidden ? ft.getBoundingClientRect() : null;
        const top = Math.max(0, vr.top, hd && hd.height > 0 ? hd.bottom : 0);
        const bot = Math.min(winOf(vw).innerHeight || 1e9, vr.bottom, fr && fr.height > 0 ? fr.top : 1e9);
        const lft = Math.max(0, vr.left), rgt = Math.min(winOf(vw).innerWidth || 1e9, vr.right);
        const rows = [];
        for (const tr of vw.querySelectorAll(".bases-tr")) {   // body rows only (parent .bases-tbody); no child combinator: the JSC test DOM has none
          const pa = tr.parentNode;
          if (tr.hidden || !tr.dataset || !tr.dataset.path || !pa || !pa.classList || !pa.classList.contains("bases-tbody")) continue;
          rows.push([tr.getBoundingClientRect().top, tr]);
        }
        rows.sort((a, b) => a[0] - b[0]);
        for (const [, tr] of rows) {
          const tds = tr.children;
          for (let i = 0; i < tds.length && cx.length < 240; i++) {
            const r = tds[i].getBoundingClientRect();
            if (!(r.width > 0 && r.height > 0)) continue;
            const x = r.x + r.width / 2, y = r.y + r.height / 2;
            if (x < lft || x > rgt || y < top || y > bot) continue;   // scrolled out: not clickable, not published
            cx.push(note(tr.dataset.path) + ":" + i + "@" + ctr(tds[i]));
          }
        }
        return "[bce:" + nm(this.path) + "|ed=" + (e && this.table.tdOf(e.path, e.ci) ? note(e.path) + ":" + nm(e.col) + ":" + e.type : "-") + "|er=" + (e && e.err ? nm(e.err) : "-") +
          "|cf=" + (cellx.conflictOpen() ? 1 : 0) + "|st=" + [s.writes, s.zero, s.conflicts, s.undos, s.renames].join("/") + "|last=" + nm(s.last) +
          "|sel=" + (sel ? note(sel.path) + ":" + sel.ci : "-") + "|ro=" + ro + "|cb=" + cb + "|cx=" + cx.join(";") + "|sr=" + sr + "]";
      }
      async onClose() {
        views.delete(this);
        if (cellx) cellx.closeAll(this);
        if (tbx) tbx.closeMenu();
        if (this.moveAsk) this.moveAsk(false);
        if (this.searchRow) { this.searchRow.remove(); this.searchRow = null; }
        this.seq++;
        if (this.handle) { const h = this.handle; this.handle = null; try { await inv("bases_close", { handle: h }); } catch (_) {} }
        try { this.table.destroy(); } catch (_) {}
        changed();
      }
    }


    /* ---------------------------------------------------------------- embeds (goal bases-p5, SPEC §2.8)
       BASES-UI-32 / FMT-43: a ```base fence renders as an interactive base (full toolbar) in live preview and reading;
       its edits write back into THAT fence only (Rust bases_open_src: the fence-local D-3 writer, the text outside
       byte-identical) and `this` is the host note (SEM-19). UI-33: "Edit this block" (live preview) puts the caret into
       the fence, which then shows its source until the caret leaves (editor.js Ed.cbField). UI-34: ![[x.base]] = the
       first view, ![[x.base#View]] = that view; `this` = the embedding note. UI-35: the block grows to its content (no
       inner scrollbar, header not sticky); the rows are bound against the NOTE's scroller (§4.6), so a 5000-row embed
       binds a viewport's worth. SEM-19 v2: recursion is cut at depth 5 (an empty block, no error). Never in source
       mode (the callers render nothing there). Only while Bases is on: off = the fence stays code, the embed a link. */
    const EMBED_DEPTH = 5;
    const embedDepth = n => { let d = 0; for (let a = n; a; a = a.parentNode) if (a.classList && (a.classList.contains("bases-embed") || a.classList.contains("markdown-embed"))) d++; return d; };
    let embedCut = 0;
    class BasesEmbed {
      /* o = { host: the embedding note (vault path, ".md"), fence: true + nth (the note's nth ```base fence, as Rust
         counts them) | base: the .base path + view (#View or null), scroller: the note's scroll container,
         editBlock: () => void (live preview only), depth: the nesting depth of the host element (1 = top level) } */
      constructor(hostEl, o) {
        this.leaf = null; this.emb = o; this.isEmbed = true;
        this.thisPath = o.host || null;
        this.containerEl = hostEl;
        hostEl.classList.add("bases-embed");
        hostEl.dataset.embed = o.fence ? "fence" : "file";
        this.contentEl = el("div", "bases-view-content");
        hostEl.appendChild(this.contentEl);
        this.initBody({ scroller: o.scroller || null, view: o.view || null });
        if (o.fence && typeof o.editBlock === "function") {
          const b = el("div", "edit-block-button");
          b.setAttribute("aria-label", tx("bases-edit-block", "Edit this block"));
          b.title = b.getAttribute("aria-label");
          b.tabIndex = 0; b.innerHTML = icon("code-2");
          const go = e => { e.preventDefault(); e.stopPropagation(); try { o.editBlock(); } catch (x) { console.error("[bases] edit block:", x); } };
          b.addEventListener("mousedown", go);
          b.addEventListener("keydown", e => { if (e.key === "Enter" || e.key === " ") go(e); });
          this.toolbar.appendChild(b);   // in the toolbar row after New (stock e00), not a hover overlay
          this.editBtn = b;
        }
      }
      openCmd(p, a) {
        if (this.emb.fence) return inv("bases_open_src", Object.assign({ path: this.emb.host, nth: this.emb.nth }, a));
        return inv("bases_open", Object.assign({ path: p }, a));
      }
      open() { return this.load(this.emb.fence ? this.emb.host : this.emb.base); }
      async renamed(to) {   // a fence's host (path = the note) or the embedded base was renamed
        if (this.emb.fence) { this.emb.host = to; this.thisPath = to; }
        this.path = to;
        await this.reapply();
      }
      /* harness probe (phase basesui embed-* / basesperf embed): one token per embed
         [bemb:<fence|file>|<host note>|<base path or #nth>|<view>|<count>|<bound rows>/<max bound>|<depth>|<ok|err>|xy=<x,y,w,h>|sb=<inner scroll px>|hd=<header position>
         |tb=<toolbar item>@<x,y>/... (published button centres; edit = Edit this block)|<censusK fields: vt g cv ttl ph img>] */
      /*#census-fn*/
      census() {
        // an embed in the view a mode switch keeps laid out (.vkeep, modeswitch opt6: moved off the pane) or in a
        // display:none host is not on screen: no token (as codehl/mathview/props vis), so the harness reads the
        // embed the user sees — not the stale copy of the mode just left (p5b: reading's embed listed first in lp)
        const ce = this.containerEl;
        if (!ce || ce.isConnected === false || (typeof ce.closest === "function" && ce.closest(".vkeep"))
            || (typeof ce.getClientRects === "function" && !ce.getClientRects().length)) return "";
        const nm = v => String(v == null ? "-" : v).replace(/[\[\]|,;\s]+/g, "_");
        const s = this.table.stats();
        const r = this.containerEl.getBoundingClientRect(), tv = this.table.el;
        const sb = tv ? Math.max(0, tv.scrollHeight - tv.clientHeight) : 0;
        let hp = "-"; try { const h = this.table.head; if (h && typeof getComputedStyle === "function") hp = getComputedStyle(h).position || "-"; } catch (_) {}
        const at = e => { if (!e || typeof e.getBoundingClientRect !== "function") return ""; const b = e.getBoundingClientRect(); return b.width > 0 && b.height > 0 ? Math.round(b.x + b.width / 2) + "," + Math.round(b.y + b.height / 2) : ""; };
        const tbl = [];
        for (const [k, e] of Object.entries(this.tbItems || {})) { const p = at(e._btn || e); if (p) tbl.push(k + "@" + p); }
        { const p = at(this.editBtn); if (p) tbl.push("edit@" + p); }
        const tb = tbl.join("/") || "-";
        return "[bemb:" + (this.emb.fence ? "fence" : "file") + "|" + nm(this.emb.host) + "|" + nm(this.emb.fence ? "#" + this.emb.nth : this.emb.base) + "|" +
          nm(this.q ? this.q.view : this.viewName) + "|" + (this.q ? this.q.count : -1) + "|" + s.dom + "/" + s.maxDom + "|" + (this.emb.depth || 1) + "|" +
          (this.err ? "err" : "ok") + "|xy=" + [r.x, r.y, r.width, r.height].map(Math.round).join(",") + "|sb=" + sb + "|hd=" + hp +
          "|tb=" + tb + "|" + (() => { try { return this.censusK(); } catch (e) { return "err=" + nm(e && e.message); } })() + "]";
      }
      censusG() { return ""; }
      censusC() { return ""; }
      close() { return this.onClose(); }
    }
    for (const k of Object.getOwnPropertyNames(BasesView.prototype)) {
      if (k === "constructor" || Object.prototype.hasOwnProperty.call(BasesEmbed.prototype, k)) continue;
      Object.defineProperty(BasesEmbed.prototype, k, Object.getOwnPropertyDescriptor(BasesView.prototype, k));
    }
    /* mount an embed into hostEl (an empty element the caller owns). Returns the dispose function, or null when Bases
       is off (the caller keeps its fallback: the fence as code, the embed as a link). Past EMBED_DEPTH: an empty block */
    function mountEmbed(hostEl, o) {
      if (!registered || !hostEl) return null;
      const depth = Math.max(o.depth || 0, embedDepth(hostEl) + 1);
      if (depth > EMBED_DEPTH) { hostEl.classList.add("bases-embed", "is-cut"); hostEl.dataset.depth = String(depth); embedCut++; return () => {}; }
      const v = new BasesEmbed(hostEl, Object.assign({}, o, { depth }));
      hostEl.dataset.depth = String(depth);
      v.open().catch(e => console.error("[bases] embed:", e));
      let gone = false;
      return () => { if (gone) return; gone = true; v.close().catch(() => {}); try { v.contentEl.remove(); if (v.editBtn) v.editBtn.remove(); } catch (_) {} };
    }
    /* the ```base fences of a note as Rust's fence_span counts them (write.rs): the 0-based line of each opening
       fence (``` or ~~~ after leading whitespace, info exactly "base", closed by the same run), its inner source */
    function noteFences(text) {
      const L = String(text || "").replace(/\r\n/g, "\n").split("\n"), out = [];
      for (let i = 0; i < L.length;) {
        const l = L[i].replace(/^\s+/, "");
        const f = l.startsWith("```") ? "`" : l.startsWith("~~~") ? "~" : "";
        if (!f) { i++; continue; }
        const info = l.replace(new RegExp("^\\" + f + "+"), "").trim();
        let j = -1;
        for (let k = i + 1; k < L.length; k++) { const t = L[k].replace(/^\s+/, ""); if (t.startsWith(f.repeat(3)) && !t.trim().replace(new RegExp("^\\" + f + "+"), "")) { j = k; break; } }
        if (j < 0) break;
        if (info === "base") out.push({ line: i, src: L.slice(i + 1, j).join("\n") });
        i = j + 1;
      }
      return out;
    }
    const embedApi = { mount: mountEmbed, fences: noteFences, depthMax: EMBED_DEPTH, on: () => registered, cut: () => embedCut };
    /* ---------------------------------------------------------------- live updates (§4.5) */
    let tTouch = 0;
    /* an embed whose element left the document (its reading DOM was replaced, its tab closed) closes: handle released */
    function gcEmbeds() {
      for (const v of [...views]) {
        if (!v.isEmbed) continue;
        if (v.containerEl.isConnected) { v.wasIn = true; continue; }
        if (v.wasIn) v.close().catch(() => {});
      }
    }
    function touched() {               // an in-app write (note save / create / delete / rename)
      gcEmbeds();
      if (!views.size || tTouch) return;
      tTouch = setTimeout(() => { tTouch = 0; for (const v of [...views]) v.requery(true, false).catch(e => console.error("[bases] live:", e)); }, 60);
    }
    /* §4.7 warm index (goal bases-p2b): the parsed table of the vault is built at idle — once after the plugin
       loads, and again a while after an external change — so opening a base pays only the query of its view.
       Main thread work in Rust (bases_warm); never while a base is open (its own live re-query builds it). */
    let tWarm = 0, warmRescan = false;
    function warmSoon(rescan, ms) {
      if (!registered) return;
      warmRescan = warmRescan || !!rescan;
      clearTimeout(tWarm);
      tWarm = setTimeout(() => {
        tWarm = 0;
        const go = () => {
          if (!registered || views.size) { warmRescan = false; return; }
          const r = warmRescan; warmRescan = false;
          inv("bases_warm", { tz: tz(), rescan: r }).then(w => { lastWarm = w; }).catch(() => {});
        };
        if (typeof requestIdleCallback === "function") requestIdleCallback(go, { timeout: 2000 }); else go();
      }, ms == null ? 1500 : ms);
    }
    let lastWarm = null;
    async function vaultChanged(c) {
      gcEmbeds();
      if (c && !views.size) warmSoon(true);
      if (!views.size || !c) return;
      const f = c.files || {};
      const ren = new Map((f.renamed || []).map(r => [r[0], r[1]]));
      const removed = new Set(f.removed || []), modified = new Set(f.modified || []);
      for (const v of [...views]) {
        if (!v.path) continue;
        /* #695: the tab may be on its way to another file: this view is opening another base (v.path is still the old
           one), or another view took the leaf while this loop awaited. An event for the file it LEAVES must not close
           the tab or start work on it; the running open reads the new file from disk anyway */
        const to = v.nav ? v.nav.to : v.path;
        if (removed.has(to)) { try { if (v.leaf && v.leaf.view === v && v.leaf.detach) await v.leaf.detach(); } catch (e) { console.error("[bases] close removed:", e); } continue; }
        if (to !== v.path) continue;
        if (ren.has(v.path)) { await v.renamed(ren.get(v.path)); continue; }
        if (modified.has(v.path)) { await v.reapply(); continue; }
        await v.requery(true, false);
      }
    }
    /* D-1 grant flipped (Settings › Bases): image cells change -> re-query */
    function netChanged() { for (const v of [...views]) v.requery(false, false).catch(() => {}); }

    /* D-1: the per-vault remote-content grant, app-side only (Rust basesnet.rs). request(true) asks natively
       (consent::Kind::BasesNet); Keep blocked / closed = nothing changes. allowed = grant AND Settings ›
       Security "Load external resources" (forced off by offline mode / lockdown) */
    const net = {
      granted: false, allowed: false, remoteMedia: true, known: false,
      async refresh() {
        try { const r = await inv("bases_net_get"); net.granted = !!(r && r.granted); net.allowed = !!(r && r.allowed); net.remoteMedia = !!(r && r.remoteMedia); net.known = true; }
        catch (_) { net.known = false; }
        changed();
        return net;
      },
      async request(on) {
        const was = net.allowed;
        try { await inv("bases_net_set", { on: on === true }); } catch (e) { console.error("[bases] remote content:", e); }
        await net.refresh();
        if (net.allowed !== was) netChanged();
        return net.granted;
      },
    };
    /* ---------------------------------------------------------------- the core plugin */
    const reg = () => app.viewRegistry;
    let registered = false;
    function register() {
      if (registered) return;
      const r = reg();
      if (!Object.prototype.hasOwnProperty.call(r.viewByType, VIEW)) r.registerView(VIEW, plugin.views[VIEW]);
      for (const e of EXTS) if (!r.isExtensionRegistered(e)) r.registerExtensions([e], VIEW);
      registered = true;
    }
    function unregister() {
      if (!registered) return;
      registered = false;
      const r = reg();
      for (const v of [...views]) { try { if (v.leaf && v.leaf.detach) v.leaf.detach(); } catch (_) {} }
      for (const e of EXTS) if (r.getTypeByExtension(e) === VIEW) r.unregisterExtensions([e]);
      if (r.viewByType[VIEW] === plugin.views[VIEW]) r.unregisterView(VIEW);
    }
    const pref = deps.pref || { get: () => null, set() {} };
    const plugin = {
      id: "bases",
      enabled: false,                         // until the boot read: settings.js turns it on unless core-plugins.json says "os-bases": false (goal dfon: default ON)
      _on: false,
      get _loaded() { return this._on && registered; },
      instance: { id: "bases", name: "Bases", description: "Open .base files as a table of your notes and files (read-only).", defaultOn: true },
      views: { [VIEW]: coreTag(leaf => new BasesView(leaf)) },
      net,
      async load() { this._on = true; if (this.enabled) { register(); net.refresh(); warmSoon(false, 800); } },
      async unload() { unregister(); this._on = false; },
      async enable() { this.enabled = true; pref.set(true); sync(); await this.load(); changed(); },
      async disable() { this.enabled = false; pref.set(false); sync(); unregister(); changed(); },
      async toggle(on) { return on ? this.enable() : this.disable(); },
    };
    const sync = () => { if (deps.config) deps.config.bases = plugin.enabled; };
    sync();
    /* + one geometry token per base on screen (goal bases-p3, harness phase basesuitb drives the toolbar with real clicks):
       [btg:<path>|tb=<kind>@x,y/..|hd=<column>@x,y/..|mi=<control>@x,y;..|me=<last toolbar click>:<open|error-..|inert-..>|md=<last mousedown in a toolbar row>:<item kind|none-<class>>] — centres of the toolbar items, the header cells
       and the clickable controls of the open toolbar menu (label = aria-label / name / text / placeholder; prefixes
       sel: <select> = <chosen option>, in: <input>, ta: <textarea>). Separate from [bst:] so that token keeps its shape. */
    /*#census-fn*/
    const census = () => {
      gcEmbeds();
      let t = "";
      for (const v of views) { const c = v.census(); if (c) t += " " + c; }
      for (const v of views) { try { const g = v.censusG && v.censusG(); if (g) t += " " + g; } catch (_) {} }
      for (const v of views) { try { const g = v.censusC && v.censusC(); if (g) t += " " + g; } catch (_) {} }
      for (const v of views) { try { const g = v.censusKb && v.censusKb(); if (g) t += " " + g; } catch (e) { t += " [bkb:err=" + String(e && e.message).replace(/[\[\]|,\s]+/g, "_") + "]"; } }
      for (const v of views) { try { const g = v.censusVars && v.censusVars(); if (g) t += " " + g; } catch (e) { t += " [bvar:err=" + String(e && e.message).replace(/[\[\]|,\s]+/g, "_") + "]"; } }
      // goal bases-p5: the cards / list layout token of each open base leaf (embeds carry the same fields in [bemb:])
      for (const v of views) { if (v.isEmbed || !v.path) continue; try { t += " [bsk:" + String(v.path).replace(/[\[\]|,\s]+/g, "_") + "|" + v.censusK() + "]"; } catch (e) { t += " [bsk:err]"; } }
      return t;
    };
    /* BASES-UI-4: a new base is written EMPTY (0 bytes); it opens as one table view of all files */
    const newFileText = () => "";
    return { plugin, net, VIEW, BasesView, views, isRegistered: () => registered, touched, vaultChanged, netChanged, census, newFileText, tx, embed: embedApi };
  }

  Object.defineProperty(window, "__osBasesFactory", { configurable: true, enumerable: false, writable: false, value: basesFactory });
})();
