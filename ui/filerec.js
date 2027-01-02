// SPDX-License-Identifier: GPL-3.0-or-later
/* goal fh098: the File recovery core plugin (stock Obsidian 1.13.7 "file-recovery", RECON A1-A19), independent of Sync.
   - On / off: app.internalPlugins.plugins["file-recovery"]; the vault's core-plugins.json "file-recovery" decides at
     launch (no key = ON, stock A1; an explicit false = off). The backend (src-tauri/src/filehist.rs) reads the same file
     and keeps no snapshot while it is off; a switch writes core-plugins.json by merge and the backend follows at once.
   - Settings (pane core-file-recovery, ui/plugins/settings.js): Snapshot interval (minutes) + History length (days) in
     <vault>/.obsidian/file-recovery.json {"intervalMinutes":N,"keepDays":N} (stock A2), read + merged through
     settings_model's vcfg (settings.rs validates the ranges); "Snapshots: View" opens the modal (A3), "Clear history:
     Clear" asks, then purges every snapshot of this vault (A19).
   - Modal (palette "File recovery: Open local history", A4/A5): a fuzzy "Choose a file..." picker over every snapshotted
     path (deleted files included, A9/G6), the file's snapshots newest first (date + size), the selected snapshot's text
     (editable, throwaway: A13), "Show changes" = inline line diff vs the next OLDER snapshot (A12, backend
     filehist_diff), Copy (exact text -> clipboard, notice "Copied to your clipboard", A14), Restore (no confirmation,
     notice "Successfully restored version from <relative time>", A15/A10).
   Loaded BEFORE main.js: main.js globals (inv, say, updateTitle, fg, curOf, state, errStr) are read at call time only.
   Census: [frc:on=|loaded=|int=|keep=] always; while the modal is open [modal:fr] [fr:q=|file=|n=|sel=|diff=|text=]
   [frpick=<i>:x,y,<path>] [frrow=<i>:x,y,<date>,<size>] [frbtn=<copy|restore|diff|close>:x,y] [frdl:<ops>] [frdw:<removed>/<added>] [frcls:...]
   [frconf:yes x,y|no x,y] while the Clear confirmation is up. */
var FR = null;
{
  const host = window.__osPluginHost, ip = host && host.app && host.app.internalPlugins;
  const DEF = Object.freeze({ intervalMinutes: 5, keepDays: 7 });
  const own = (o, k) => Object.prototype.hasOwnProperty.call(o, k);
  const vinv = (f, patch) => inv("settings_model", { vcfg: patch === undefined ? { file: f } : { file: f, patch } });
  const ut = () => { if (typeof updateTitle === "function" && typeof state !== "undefined" && state) updateTitle(); };
  const file = {};   // file-recovery.json as last read / written (every key)
  let onGen = 0, cfgGen = 0, cq = Promise.resolve(), wq = Promise.resolve();
  const plugin = {
    id: "file-recovery",
    enabled: true,
    _loaded: false,
    instance: { id: "file-recovery", name: "File recovery", description: "Snapshots are only saved for Markdown files.", defaultOn: true },
    async load() { this._loaded = true; sync(); },
    async unload() { this._loaded = false; sync(); },
    async enable() { return setOn(true); },
    async disable() { return setOn(false); },
    async toggle(on) { return setOn(!!on); },
  };
  function sync() { if (ip && ip.config) ip.config["file-recovery"] = !!plugin.enabled; ut(); }
  async function setOn(on) {
    plugin.enabled = !!on; sync();
    if (!on && mo) close();
    if (!plugin._loaded) await plugin.load();
    if (typeof state === "undefined" || !state) return;
    onGen++;
    cq = cq.then(() => vinv("core-plugins", { "file-recovery": !!on })).catch(e => say(I18N.t("err-core-plugins", { err: I18N.err(e) }), "file-recovery"));
    await cq;
  }
  /* the settings pane's reader / writer: get(k) = the stored value or its default; set(patch) = merge + write, in order */
  const cfg = Object.freeze({
    get: k => (own(file, k) && typeof file[k] === "number" ? file[k] : DEF[k]),
    /* the field text (FR-ENTRY-19/20): absent key = the default; a hand-edited number is shown raw ("-3"); a value that
       is not a number (the string "abc") shows blank */
    shown: k => (!own(file, k) ? String(DEF[k]) : typeof file[k] === "number" ? String(file[k]) : ""),
    raw: () => Object.assign({}, file),
    set(patch) {
      const p = {};
      for (const k of Object.keys(patch || {})) if (own(DEF, k)) p[k] = patch[k];
      if (!Object.keys(p).length) return wq;
      /* stock A2/FR3: a change writes BOTH keys ({"intervalMinutes":1,"keepDays":7} after only the interval changed);
         FR-ENTRY-20: a key the file already holds is left as it is (even a raw "abc" / -3: the backend merges) */
      for (const k of Object.keys(DEF)) if (!own(p, k) && !own(file, k)) p[k] = DEF[k];
      { const o = {}; for (const k of Object.keys(DEF)) if (own(p, k)) o[k] = p[k]; for (const k of Object.keys(o)) delete p[k]; Object.assign(p, o); }   // FR-ENTRY-12 key order: intervalMinutes, keepDays
      cfgGen++;
      Object.assign(file, p); ut();
      wq = wq.then(() => vinv("file-recovery", p)).then(v => {
        if (v && typeof v === "object") { for (const k of Object.keys(file)) delete file[k]; Object.assign(file, v); ut(); }
      }, e => {
        say(I18N.t("err-fr-settings", { err: I18N.err(e) }), "file-recovery");
        return vinv("file-recovery").then(v => { for (const k of Object.keys(file)) delete file[k]; if (v && typeof v === "object") Object.assign(file, v); ut(); }, () => {});
      });
      return wq;
    },
  });
  Object.defineProperty(plugin, "cfg", { value: cfg, enumerable: false });
  async function boot() {   // enterVault: core-plugins.json decides on/off, file-recovery.json the two numbers
    const g0 = onGen, c0 = cfgGen;
    const [core, fr] = await Promise.all([vinv("core-plugins").catch(() => ({})), vinv("file-recovery").catch(() => ({}))]);
    if (cfgGen === c0) { for (const k of Object.keys(file)) delete file[k]; if (fr && typeof fr === "object") Object.assign(file, fr); }
    const c = core && typeof core === "object" ? core["file-recovery"] : undefined;
    if (onGen === g0) plugin.enabled = typeof c === "boolean" ? c : true;   // stock A1: no key => ON
    await plugin.load();
    sync();
    try { const g = fg(), n = g ? curOf(g) : null; if (n) opened(n); } catch (_) {}   // A6 for the note opened before boot
  }
  const on = () => !!(plugin.enabled && plugin._loaded);

  /* ---- formatting (stock A5 rows: "Sat, Nov 28, 2026 11:40 AM" / "84 B"; A15 notice: moment's fromNow wording) ---- */
  const DAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"], MONS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
  function fmtDate(ms) {
    if (I18N.lang() !== "en") return new Date(ms).toLocaleString(I18N.lang(), { weekday: "short", month: "short", day: "numeric", year: "numeric", hour: "numeric", minute: "2-digit" });
    const d = new Date(ms), h = d.getHours(), m = d.getMinutes();
    return DAYS[d.getDay()] + ", " + MONS[d.getMonth()] + " " + d.getDate() + ", " + d.getFullYear() + " " +
      (h % 12 || 12) + ":" + (m < 10 ? "0" : "") + m + " " + (h < 12 ? "AM" : "PM");
  }
  /* FR-TYPES-02 / S1: "<n> B" below 1024, else binary units (1024^k) with exactly 2 decimals ("1.00 MB", "195.31 KB",
     "49.89 MB"). n = the snapshot's text length in UTF-16 units (FR-TYPES-01, backend Row.len), not its bytes. */
  function fmtSize(n) {
    n = Math.max(0, Number(n) || 0);
    if (n < 1024) return n + " B";
    const U = ["KB", "MB", "GB", "TB"];
    let i = 0, v = n / 1024;
    while (v >= 1024 && i < U.length - 1) { v /= 1024; i++; }
    return v.toFixed(2) + " " + U[i];
  }
  const rowLen = v => (v && typeof v.len === "number" ? v.len : v ? v.size : 0);
  /* FR-TYPES-15: a stored path is shown / queried / recreated in NFC (an NFD on-disk name "Café" is "Café") */
  const nfc = p => { try { return String(p).normalize("NFC"); } catch (_) { return String(p); } };
  const PREVIEW_MAX = 1 << 20;   // FR-TYPES-S2: the preview of a bigger snapshot is its first 1 MiB (Copy reads it in full)
  function fromNow(ms) {   // moment.js relativeTime thresholds (s 45, m 45, h 22, d 26, M 11)
    // num = the bare number: a language with several plural forms selects on it ({ $num -> [one] ... }); n is what is shown
    const s = Math.max(0, (Date.now() - ms) / 1000), r = Math.round, cnt = v => ({ n: String(v) });
    if (s < 45) return I18N.t("ago-seconds");
    if (s < 90) return I18N.t("ago-minute");
    const m = s / 60; if (m < 45) return I18N.t("ago-minutes", cnt(r(m)));
    if (m < 90) return I18N.t("ago-hour");
    const h = m / 60; if (h < 22) return I18N.t("ago-hours", cnt(r(h)));
    if (h < 36) return I18N.t("ago-day");
    const d = h / 24; if (d < 26) return I18N.t("ago-days", cnt(r(d)));
    if (d < 45) return I18N.t("ago-month");
    if (d < 320) return I18N.t("ago-months", cnt(r(d / 30.4)));
    if (d < 548) return I18N.t("ago-year");
    return I18N.t("ago-years", cnt(r(d / 365)));
  }
  /* settings field text -> number (FR-ENTRY-13): JS number syntax ("1e2" = 100, "0.25"), >= min and <= max; null = blank
     (committed as 0, FR-STORE-08); undefined = rejected (silently: nothing is written, no notice) */
  function parseField(text, min, max) {
    const v = String(text == null ? "" : text).trim();
    if (v === "") return null;
    const n = Number(v);
    return Number.isFinite(n) && n >= min && n <= max ? n : undefined;
  }
  /* FR-ENTRY-12: the value a COMMIT (Tab / Enter / blur = the field's change event) writes to file-recovery.json:
     a valid number as typed, a blank field = 0 (FR-STORE-08), undefined = rejected (nothing written, FR-ENTRY-13).
     Keystrokes (input events) never write. */
  function commitField(text, min, max) {
    const n = parseField(text, min, max);
    return n === null ? 0 : n;
  }
  const label = p => String(p).replace(/\.md$/i, "");
  function fuzzy(q, s) {   // subsequence match, case-insensitive; score = earlier + tighter is better; -1 = no match
    q = q.toLowerCase(); s = s.toLowerCase();
    if (!q) return 0;
    let i = 0, last = -1, score = 0;
    for (let j = 0; j < s.length && i < q.length; j++) if (s[j] === q[i]) { score += j - last - 1; last = j; i++; }
    return i === q.length ? score : -1;
  }

  /* ---- the modal ---- */
  let mo = null;   // { root, input, pick, list, title, body, diffT, files, file, vers, sel, text, diff, conf, picks }
  const el = (t, c, txt) => { const e = document.createElement(t); if (c) e.className = c; if (txt != null) e.textContent = txt; return e; };
  const I18 = window.I18N;   // captured at load, before any plugin script
  const tr = (id, en, args) => { try { if (I18 && typeof I18.tk === "function") return I18.tk(id, en, args); } catch (_) {} return en; };
  /* a version an agent wrote directly names the agent (journal origin agent:<name>); as text, never markup */
  const byAgent = v => (v && typeof v.by === "string" && v.by.startsWith("agent:") ? v.by.slice(6) : null);
  function build() {
    const root = el("div", "modal-container fr-container"); root.id = "frbox";
    /* FR-ENTRY-33: the class names themes / CSS snippets target (modal, rows, textarea, diff) are stock's; ours styles
       through #frcard + the same names (ui/style.css) */
    const m = el("div", "modal mod-sync-history mod-sidebar-layout"); m.id = "frcard";
    const left = el("div", "fr-left"), right = el("div", "fr-right");
    const sw = el("div", "fr-search search-input-container");
    const input = el("input", "fr-input"); input.type = "search"; input.placeholder = I18N.t("fr-choose-ph"); input.spellcheck = false; input.autocomplete = "off";
    sw.appendChild(input);
    const pick = el("div", "fr-pick suggestion-container"); pick.hidden = true;
    pick.addEventListener("scroll", ut);   // census: [frpick=] row geometry follows a wheel / key scroll of the list (#472)
    const list = el("div", "fr-list");
    left.append(sw, pick, list);
    const head = el("div", "fr-head");
    const title = el("div", "fr-title");
    const ctl = el("div", "fr-ctl");
    const dl = el("label", "fr-difflabel", I18N.t("fr-show-changes"));
    const diffT = el("div", "checkbox-container fr-diff"); diffT.tabIndex = 0; diffT.setAttribute("role", "switch");
    const copy = el("button", "fr-copy", I18N.t("menu-copy")), rest = el("button", "fr-restore", I18N.t("fr-restore"));
    copy.type = rest.type = "button";
    ctl.append(dl, diffT, copy, rest);
    const x = el("div", "modal-close-button fr-close"); x.setAttribute("aria-label", I18N.t("ui-close")); x.textContent = "×";
    head.append(title, ctl);
    const body = el("div", "fr-body");
    const empty = el("div", "fr-empty", I18N.t("fr-pick-file"));
    right.append(head, body, empty);
    m.append(left, right, x);
    root.appendChild(m);
    Cur.body.appendChild(root); Cur.hold(root, close);   // #763: gone with its window, and the held autosaves go on
    mo = { root, m, input, pick, list, head, title, body, empty, diffT, copy, rest, x, files: [], file: null, vers: [], sel: -1, text: "", diff: false, dl: null, conf: null, picks: [] };
    root.addEventListener("mousedown", e => { if (e.target === root) close(); });
    root.addEventListener("keydown", e => {
      e.stopPropagation();   // the modal owns the keyboard (the workspace keymap and Settings' own keys stay out)
      /* FR-ENTRY-22: Escape closes an open suggestion list first (modal and query stay), then the modal; the list
         shown for an EMPTY query on open (Settings' View, no active note: 998-filerec FR11) is not "the user's"
         suggestions: Escape closes the modal at once */
      if (e.key === "Escape") { e.preventDefault(); if (mo && mo.conf) closeConf(); else if (mo && !mo.pick.hidden && (mo.file || mo.input.value.trim() !== "")) { mo.pick.hidden = true; ut(); } else close(); return; }
      if (e.key === "Tab") { tabCycle(e); return; }
      if (e.target === input && (e.key === "ArrowDown" || e.key === "ArrowUp" || e.key === "Enter")) pickKey(e);
      // editsync (098) FR-CONC-04: Ctrl+Z / Ctrl+Y / Ctrl+Shift+Z with focus on the modal (its Restore button) undo / redo
      // in the focused pane's editor, as in stock; the modal stays open. A text field keeps its own undo.
      const tg = e.target, txt = tg && (tg.tagName === "INPUT" || tg.tagName === "TEXTAREA" || tg.isContentEditable);
      const k = (e.key || "").toLowerCase();
      if (!txt && (e.ctrlKey || e.metaKey) && !e.altKey && (k === "z" || k === "y") && typeof EdSync !== "undefined") { e.preventDefault(); EdSync.undoKey(k === "y" || e.shiftKey); }
    });
    input.addEventListener("input", () => { pickIx = 0; paintPick(); });
    input.addEventListener("focus", () => { paintPick(); });
    diffT.onclick = () => setDiff(!mo.diff);
    diffT.onkeydown = e => { if (e.key === " " || e.key === "Enter") { e.preventDefault(); setDiff(!mo.diff); } };
    dl.onclick = () => setDiff(!mo.diff);
    copy.onclick = () => doCopy();
    rest.onclick = () => doRestore();
    x.onclick = () => close();
  }
  /* FR-ENTRY-28: Tab cycles toggle -> Copy -> Restore -> preview textarea -> search input -> toggle; the rows (focused
     on open, tabIndex -1) are never re-entered; Shift+Tab walks back */
  function tabCycle(e) {
    e.preventDefault();
    if (!mo) return;
    const ta = mo.body.querySelector("textarea");
    const stops = (mo.head.hidden ? [] : [mo.diffT, mo.copy, mo.rest]).filter(b => !b.disabled).concat(ta ? [ta] : [], [mo.input]);
    const i = stops.indexOf(Cur.active);
    const n = i < 0 ? (e.shiftKey ? stops.length - 1 : 0) : (i + (e.shiftKey ? -1 : 1) + stops.length) % stops.length;
    stops[n].focus();
    ut();
  }
  /* FR-ENTRY-21: natural, locale order ("a9" before "a10", "ÄBC" among the a's), matching accent- and case-insensitive */
  const coll = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
  const fold = s => String(s).normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
  /* the picker rows for a query: matching paths, best fuzzy score first, then natural locale order of the name */
  const pickHits = (files, query) => { const q = fold(String(query || "").trim()); return files.map(p => [p, fuzzy(q, fold(label(p)))]).filter(h => h[1] >= 0).sort((a, b) => a[1] - b[1] || coll.compare(label(a[0]), label(b[0]))).map(h => h[0]); };
  let pickIx = 0, pickXY = "";
  /* #472: the rows are rebuilt only when the hit list changes (a rebuild resets the list's scroll); a selection change
     just moves is-selected and scrolls that row into the list box. Only a real pointer move selects the hovered row:
     the engine also fires mousemove at an unchanged position when rows scroll under a resting pointer. */
  function paintPick() {
    if (!mo) return;
    const picks = pickHits(mo.files, mo.input.value);
    pickIx = Math.min(pickIx, Math.max(0, picks.length - 1));
    if (!mo.picks || picks.join("\n") !== mo.picks.join("\n") || mo.pick.children.length !== picks.length) {
      mo.picks = picks;
      mo.pick.innerHTML = "";
      picks.forEach((p, i) => {
        const d = el("div", "suggestion-item fr-pickrow", label(p));
        d.dataset.path = p;
        d.onmousedown = e => { e.preventDefault(); choose(p); };
        d.onmousemove = e => { const xy = e.clientX + "," + e.clientY; if (xy === pickXY) return; pickXY = xy; if (pickIx !== i) { pickIx = i; paintPick(); } };
        mo.pick.appendChild(d);
      });
    }
    mo.pick.hidden = !mo.picks.length || Cur.active !== mo.input;
    [...mo.pick.children].forEach((d, i) => d.classList.toggle("is-selected", i === pickIx));
    const sel = mo.pick.children[pickIx];
    if (sel && !mo.pick.hidden) sel.scrollIntoView({ block: "nearest" });
    ut();
  }
  function pickKey(e) {
    e.preventDefault();
    if (mo.pick.hidden) { paintPick(); return; }
    if (e.key === "ArrowDown") pickIx = (pickIx + 1) % Math.max(1, mo.picks.length);
    else if (e.key === "ArrowUp") pickIx = (pickIx - 1 + mo.picks.length) % Math.max(1, mo.picks.length);
    else if (e.key === "Enter") { if (mo.picks[pickIx]) choose(mo.picks[pickIx]); return; }
    paintPick();
  }
  async function choose(p, keepFocus) {
    if (!mo) return;
    /* FR-TYPES-S1/S2: the version query of a big note is slow; the modal names the new file only once its rows are in
       (stale rows of the previous file are dropped at once, so a reader never sees file=new with rows=old) */
    mo.want = p; mo.input.value = label(p); mo.pick.hidden = true; mo.input.blur();
    if (mo.file !== p) { mo.vers = []; mo.sel = -1; mo.text = ""; mo.dl = null; mo.list.innerHTML = ""; }
    let vers = [];
    try {
      /* every stored spelling of this NFC name (NFD + NFC after a recreate), newest first */
      const raws = (mo.raw && mo.raw.get(p)) || [p];
      const all = await Promise.all(raws.map(r => inv("filehist_versions", { path: r }).then(a => (Array.isArray(a) ? a : []))));
      vers = [].concat(...all).sort((a, b) => b.ts_ms - a.ts_ms || b.seq - a.seq);
    } catch (e) { say(I18N.t("err-fr", { err: I18N.err(e) }), "file-recovery"); }
    if (!mo || mo.want !== p) return;
    /* #781: opened from a comment whose version File recovery holds without listing it (a rename record): it gets a row */
    const cv = mo.cmt && nfc(mo.cmt.path) === p ? mo.cmt : null;
    if (!cv) mo.cmt = null;              // another file was picked: the window is the usual one again
    if (cv && !vers.some(x => x.seq === cv.seq)) { vers.push({ seq: cv.seq, ts_ms: cv.ts_ms, size: cv.size, path: cv.path }); vers.sort((a, b) => b.ts_ms - a.ts_ms || b.seq - a.seq); }
    mo.vers = Array.isArray(vers) ? vers : [];
    mo.title.textContent = label(p).split("/").pop();
    mo.list.innerHTML = "";
    mo.vers.forEach((v, i) => {
      const r = el("div", "modal-sidebar-list-item file-recovery-list-item-header tappable");   // FR-ENTRY-33
      const who = byAgent(v);
      r.append(el("div", "fr-date", fmtDate(v.ts_ms)));
      if (who !== null) r.append(el("div", "fr-by", tr("filerec-by-agent", "Written by agent: " + who, { name: who })));
      r.append(el("div", "fr-size", fmtSize(rowLen(v))));
      r.dataset.seq = String(v.seq);
      r.tabIndex = -1;   // FR-ENTRY-28: focusable (the active row has focus on open), not a Tab stop
      r.onclick = () => select(i);
      mo.list.appendChild(r);
    });
    mo.file = p;
    mo.sel = -1;
    /* FR-ENTRY-28: the newest row takes the focus on open — unless the user went to the picker while the rows were
       loading (FR-TYPES-14: a click + query typed then must stay in the input, not land on the row) */
    if (mo.vers.length) { await select(cv ? vers.findIndex(x => x.seq === cv.seq) : 0); if (!keepFocus && mo && mo.file === p && mo.list.firstChild && Cur.active !== mo.input) (mo.list.children[mo.sel] || mo.list.firstChild).focus(); }
    else paintRight();
  }
  async function select(i) {
    if (!mo || !mo.vers[i]) return;
    mo.sel = i;
    [...mo.list.children].forEach((r, j) => r.classList.toggle("is-active", j === i));
    const seq = mo.vers[i].seq;
    let t = "";
    const big = (mo.vers[i].size || 0) > PREVIEW_MAX;   // FR-TYPES-S2: never pull a 50 MB snapshot into the webview to preview it
    try { t = await inv("filehist_read", big ? { seq, max: PREVIEW_MAX } : { seq }); } catch (e) { say(I18N.t("err-fr", { err: I18N.err(e) }), "file-recovery"); }
    if (!mo || mo.sel !== i) return;
    mo.text = String(t);
    mo.trunc = big;
    mo.dl = null;
    if (mo.diff) await loadDiff();
    paintRight();
  }
  async function loadDiff() {
    const v = mo.vers[mo.sel]; if (!v) return;
    try { mo.dl = await inv("filehist_diff", mo.cmt ? { seq: v.seq, now: mo.cmt.path } : { seq: v.seq }); } catch (e) { mo.dl = []; say(I18N.t("err-fr", { err: I18N.err(e) }), "file-recovery"); }
  }
  async function setDiff(onp) {
    if (!mo) return;
    mo.diff = !!onp;
    if (mo.diff && mo.sel >= 0 && !mo.dl) await loadDiff();
    paintRight();
  }
  function paintRight() {
    if (!mo) return;
    const has = mo.sel >= 0;
    mo.head.hidden = !mo.file;
    mo.empty.hidden = !!mo.file;
    mo.diffT.classList.toggle("is-enabled", mo.diff);
    mo.diffT.setAttribute("aria-checked", mo.diff ? "true" : "false");
    mo.copy.disabled = mo.rest.disabled = !has;
    mo.body.innerHTML = "";
    cmtBar(has);
    if (!has) { ut(); return; }
    if (mo.diff) {
      /* FR-ENTRY-24/33: div.file-recovery-diff > div.diff-view > div.diff-line (mod-left = removed, mod-right = added);
         a removed line paired with an added one marks the changed WORDS (span.diff-word) */
      const wrap = el("div", "file-recovery-diff"), pre = el("div", "diff-view");
      const dl = mo.dl || [], marks = pairWords(dl);
      mo.dw = null;
      dl.forEach((l, i) => {
        const d = el("div", "diff-line" + (l.op === "del" ? " mod-left" : l.op === "ins" ? " mod-right" : ""));
        d.dataset.op = l.op;
        const mk = marks.get(i);
        if (mk) for (const [t, ch] of mk) d.appendChild(ch ? el("span", "diff-word", t) : document.createTextNode(t));
        else d.textContent = l.text === "" ? "​" : l.text;
        pre.appendChild(d);
      });
      { const ks = [...marks.keys()].sort((x, y) => x - y), i = ks.find(k => dl[k].op === "del"), j = ks.find(k => k > i && dl[k].op === "ins");   // [frdw:] = the first pair
        if (i != null && j != null) mo.dw = changed(marks.get(i)) + "/" + changed(marks.get(j)); }
      wrap.appendChild(pre);
      mo.body.appendChild(wrap);
    } else {
      const mk = cmtText(); if (mk) { mo.body.appendChild(mk); const x = mk.querySelector("mark"); if (x) x.scrollIntoView({ block: "center" }); ut(); return; }
      const ta = el("textarea", "file-recovery-text"); ta.spellcheck = false; ta.value = mo.text;   // A13: editable, never saved
      /* FR-ENTRY-28: Escape in the preview closes the modal (focus back where it was before) */
      mo.body.appendChild(ta);
    }
    ut();
  }
  /* ---- #781: a version opened from a comment (ui/comments.js): mo.cmt = { path, seq, ts_ms, size, exact, at, label } ----
     The line above the text says which version this is; its passage is marked. "Show changes" compares with the note
     as it is now instead of with the next older snapshot. */
  function cmtBar(has) {
    if (mo.bar) { mo.bar.remove(); mo.bar = null; }
    const c = mo.cmt, v = mo.vers[mo.sel];
    if (!has || !c || !v) return;
    const own = v.seq === c.seq, near = own && !c.exact, t = [];
    if (own) t.push(c.exact ? tr("cmt-ver-exact", "The version this comment was written on.") : tr("cmt-ver-near", "The exact version is not available. This is the nearest one in time."));
    if (mo.diff) t.push(tr("cmt-ver-now", "Compared with the note as it is now."));
    if (!t.length) return;
    mo.bar = el("div", "fr-cmtbar" + (near ? " mod-warning" : ""), t.join(" "));
    mo.body.before(mo.bar);
  }
  function cmtText() {
    const c = mo.cmt, v = mo.vers[mo.sel], s = String(mo.text).replace(/\r\n?/g, "\n");
    if (!c || !v || v.seq !== c.seq || !c.at || c.at.to > s.length) return null;
    const d = el("div", "file-recovery-text fr-cmttext");
    d.tabIndex = 0; d.setAttribute("dir", "auto");
    d.append(s.slice(0, c.at.from), el("mark", "cmt-mark is-active", s.slice(c.at.from, c.at.to)), s.slice(c.at.to));
    return d;
  }
  const changed = mk => mk.filter(x => x[1]).map(x => x[0].trim()).filter(Boolean).join(" ");
  /* word level (FR-ENTRY-24): each run of removed lines followed by a run of added lines is paired line by line; a pair
     is split into words / spaces / punctuation and the tokens outside their longest common subsequence are marked.
     Common prefix / suffix are trimmed first; a pair still too large for the LCS table (FR-TYPES-10: a 200 KB line)
     is marked whole. -> Map(line index -> [[text, changed]]) */
  const WORD = /\s+|[\p{L}\p{N}_]+|[^\s\p{L}\p{N}_]/gu;
  function pairWords(dl) {
    const out = new Map();
    for (let i = 0; i < dl.length;) {
      if (dl[i].op !== "del") { i++; continue; }
      let a = i; while (a < dl.length && dl[a].op === "del") a++;
      let b = a; while (b < dl.length && dl[b].op === "ins") b++;
      for (let k = 0; k < Math.min(a - i, b - a); k++) {
        const [l, r] = wordMarks(String(dl[i + k].text), String(dl[a + k].text));
        out.set(i + k, l); out.set(a + k, r);
      }
      i = b > a ? b : a;
    }
    return out;
  }
  function wordMarks(x, y) {
    const A = x.match(WORD) || [], B = y.match(WORD) || [];
    let p = 0; while (p < A.length && p < B.length && A[p] === B[p]) p++;
    let s = 0; while (s < A.length - p && s < B.length - p && A[A.length - 1 - s] === B[B.length - 1 - s]) s++;
    const a = A.slice(p, A.length - s), b = B.slice(p, B.length - s);
    const ka = new Array(a.length).fill(true), kb = new Array(b.length).fill(true);
    const whole = a.length * b.length > 250000;   // too large for the LCS table (FR-TYPES-10): the middle is one changed run
    if (!whole) {
      const n = a.length, m = b.length, T = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1));
      for (let u = n - 1; u >= 0; u--) for (let v = m - 1; v >= 0; v--) T[u][v] = a[u] === b[v] ? T[u + 1][v + 1] + 1 : Math.max(T[u + 1][v], T[u][v + 1]);
      for (let u = 0, v = 0; u < n && v < m;) {
        if (a[u] === b[v]) { ka[u] = kb[v] = false; u++; v++; } else if (T[u + 1][v] >= T[u][v + 1]) u++; else v++;
      }
    }
    const side = (all, mid, k) => {
      const r = []; const push = (t, c) => { const q = r[r.length - 1]; if (q && q[1] === c) q[0] += t; else r.push([t, c]); };
      all.slice(0, p).forEach(t => push(t, false));
      if (whole) { if (mid.length) push(mid.join(""), true); } else mid.forEach((t, j) => push(t, k[j] && !/^\s+$/.test(t)));
      all.slice(all.length - s).forEach(t => push(t, false));
      return r;
    };
    return [side(A, a, ka), side(B, b, kb)];
  }
  async function doCopy() {
    if (!mo || mo.sel < 0) return;
    let text = mo.text;
    if (mo.trunc) {   // the preview of a big snapshot is cut: Copy reads the whole text
      try { text = String(await inv("filehist_read", { seq: mo.vers[mo.sel].seq })); } catch (e) { say(I18N.t("err-fr", { err: I18N.err(e) }), "file-recovery"); return; }
    }
    try { await inv("clip_set_text", { text }); say(I18N.t("fr-copied"), "file-recovery"); }
    catch (e) { say(I18N.err(e), "secclip"); }
  }
  async function doRestore() {
    if (!mo || mo.sel < 0) return;
    const v = mo.vers[mo.sel];
    try {
      /* FR-TYPES-15: the name the modal shows (NFC) is offered for a RECREATE; the backend takes it only if the stored
         spelling is gone from disk too (filehist::recreate_alias_ok), else writes the version's own path */
      const as = mo.file && mo.file !== v.path ? mo.file : null;
      const r = await inv("filehist_restore", as ? { seq: v.seq, asPath: as } : { seq: v.seq });
      say(I18N.t("fr-restored", { when: fromNow(r && r.ts_ms ? r.ts_ms : v.ts_ms) }), "file-recovery");
      if (typeof refreshTree === "function") refreshTree().catch(() => {});   // A10: a deleted file comes back in the tree
      const p = mo.file;
      await refreshFiles();
      if (mo && mo.file === p) await choose(p, true);   // A15: the restore added a snapshot, listed on top
      // editsync (098) FR-CONC-04: the keyboard stays on the Restore button (a WebKitGTK click may leave it on <body>,
      // outside the modal's keydown) so Ctrl+Z right after Restore reaches the modal and undoes the restore
      if (mo && mo.rest && Cur.active !== mo.rest && !mo.rest.disabled) mo.rest.focus({ preventScroll: true });
    } catch (e) { say(I18N.t("err-fr", { err: I18N.err(e) }), "file-recovery"); }
  }
  async function refreshFiles() {
    let f = [];
    try { f = await inv("filehist_files"); } catch (e) { say(I18N.t("err-fr", { err: I18N.err(e) }), "file-recovery"); }
    if (!mo) return;
    /* FR-TYPES-15: one picker entry per NFC name; mo.raw = NFC name -> the stored spellings (NFD and/or NFC) */
    const raw = new Map();
    for (const p of Array.isArray(f) ? f : []) { const k = nfc(p); if (!raw.has(k)) raw.set(k, []); raw.get(k).push(p); }
    mo.raw = raw;
    mo.files = [...raw.keys()];
  }
  /* open(path): the palette passes the active note ("Note" -> "Note.md"); Settings' View passes nothing (A3: empty picker) */
  async function openHist(path, cmt, diff) {   // cmt, diff: a version seen from a comment (ui/comments.js version)
    if (!on()) return false;
    // editsync (098): pending edits reach disk (and the list) before the modal opens; while it is open the autosave is held
    if (!mo && typeof EdSync !== "undefined") await EdSync.openFlush();
    if (!mo) { const prev = Cur.active; build(); mo.prev = prev; }
    pickIx = 0;
    mo.cmt = cmt || null; if (cmt) mo.diff = !!diff;
    mo.root.hidden = false;
    mo.file = null; mo.want = null; mo.vers = []; mo.sel = -1; mo.text = ""; mo.dl = null; mo.input.value = ""; mo.list.innerHTML = ""; mo.title.textContent = "";
    mo.loading = true;   // census: [modal:fr] only once the opening list (and the active note's rows) are in
    const m0 = mo;
    try {
      paintRight();
      await refreshFiles();
      if (!mo) return true;
      // FR-TYPES-14: a user who already went to the picker (click / typing while the list loaded) keeps it: no pick of
      // the active note over the query being typed
      if (path && (cmt || mo.files.includes(nfc(path))) && Cur.active !== mo.input) await choose(nfc(path));
      else { mo.input.focus(); paintPick(); }
    } finally { m0.loading = false; }
    ut();
    return true;
  }
  function close() {
    if (!mo) return;
    closeConf();
    const prev = mo.prev;
    mo.root.remove(); mo = null;
    /* FR-ENTRY-28: focus goes back where it was when the modal opened (the editor), if that element is still there */
    if (prev && prev.isConnected && typeof prev.focus === "function" && prev !== Cur.body && prev.getClientRects().length) try { prev.focus(); } catch (_) {}
    if (typeof EdSync !== "undefined") EdSync.release();   // editsync (098): the held autosaves run now
    ut();
  }
  /* A19/A20 "Clear history > Clear": confirmation modal "Clear history" (p.mod-warning, Clear/Cancel), then notice "Local history cleared." (stock OBSERVED, RECON A20) */
  let conf = null;
  function closeConf() { if (conf) { conf.remove(); conf = null; if (mo) mo.conf = null; ut(); } }
  function askClear() {
    return new Promise(res => {
      closeConf();
      const root = el("div", "modal-container fr-container fr-confbox"); root.id = "frconf";
      const m = el("div", "modal mod-file-recovery-clear");
      const hd = el("div", "modal-header"), ct = el("div", "modal-content");
      hd.appendChild(el("div", "modal-title", I18N.t("fr-clear-title")));
      ct.appendChild(el("p", "mod-warning", I18N.t("fr-clear-warn")));
      m.append(hd, ct);
      const bs = el("div", "modal-button-container");
      const yes = el("button", "mod-cta mod-destructive fr-yes", I18N.t("acs-key-clear")), no = el("button", "mod-cancel fr-no", I18N.t("dlg-cancel"));
      yes.type = no.type = "button";
      bs.append(yes, no); m.appendChild(bs); root.appendChild(m);
      Cur.body.appendChild(root); conf = root; if (mo) mo.conf = root;
      const done = v => { closeConf(); res(v); };
      yes.onclick = () => done(true); no.onclick = () => done(false);
      root.addEventListener("mousedown", e => { if (e.target === root) done(false); });
      root.addEventListener("keydown", e => { e.stopPropagation(); if (e.key === "Escape") { e.preventDefault(); done(false); } });
      yes.focus(); ut();   // FR-ENTRY-16/17: stock focuses the Clear button (Enter confirms)
    });
  }
  async function clearAll() {
    if (!(await askClear())) return false;
    try { await inv("filehist_clear"); say(I18N.t("fr-cleared"), "file-recovery"); }
    catch (e) { say(I18N.t("err-fr", { err: I18N.err(e) }), "file-recovery"); return false; }
    if (mo) { await refreshFiles(); mo.file = null; mo.want = null; mo.vers = []; mo.sel = -1; mo.list.innerHTML = ""; mo.input.value = ""; paintRight(); }
    return true;
  }
  /* the palette command: the active note's local history (A4) */
  function openActive() {
    let n = null;
    try { const g = fg(); n = g ? curOf(g) : null; } catch (_) { n = null; }
    return openHist(n ? n + ".md" : null);
  }
  /* A6: a note loaded into an editor gets its baseline snapshot (backend dedups) */
  /* gated on enabled only: the vault's first note opens BEFORE boot() (main.js), and the backend reads core-plugins.json itself */
  let lastNote = null;   // the note the editor last showed (tracked while File recovery is off too: enabling it baselines nothing, FR-TRIG-29)
  function opened(name) { lastNote = name; return plugin.enabled && name ? inv("filehist_opened", { name }).catch(() => {}) : Promise.resolve(); }
  /* a retained tab brought to the front (no re-read) is an open too when it shows another note than before:
     the renamed note opened again after another one gets its baseline under the new path (FR-TRIG-16); the backend dedups */
  function activated(name) { if (name && name !== lastNote) opened(name); }

  /* ---- census ---- */
  const q = s => String(s == null ? "" : s).replace(/[[\]|,\n]/g, "").slice(0, 80);
  const ctr = d => { const b = d.getBoundingClientRect(); return Math.round(b.left + b.width / 2) + "," + Math.round(b.top + b.height / 2); };
  /*#census-fn*/
  function tok() {
    let t = " [frc:on=" + (plugin.enabled ? 1 : 0) + "|loaded=" + (plugin._loaded ? 1 : 0) + "|int=" + cfg.get("intervalMinutes") + "|keep=" + cfg.get("keepDays") + "]";
    if (conf) { const y = conf.querySelector(".fr-yes"), n = conf.querySelector(".fr-no"); t += " [modal:frconf] [frconf:yes " + ctr(y) + "|no " + ctr(n) + "]"; }
    if (!mo) return t;
    t += (mo.loading ? "" : " [modal:fr]") + " [fr:q=" + q(mo.input.value) + "|file=" + q(mo.file || "") + "|files=" + mo.files.length + "|n=" + mo.vers.length + "|sel=" + mo.sel + "|diff=" + (mo.diff ? 1 : 0) + "|text=" + mo.text.length + "|empty=" + (mo.empty.hidden ? 0 : 1) + "]";
    t += " [frbox:" + (() => { const b = mo.m.getBoundingClientRect(); return Math.round(b.left) + "," + Math.round(b.top) + "," + Math.round(b.width) + "," + Math.round(b.height); })() + "]";
    t += " [frin:" + ctr(mo.input) + "]";
    /* FR-TYPES-11: a note whose extension is .md in another case (Up.MD) is offered by its shown name ("Up"), like stock;
       a lowercase .md path keeps its full path (FR-ENTRY-21 reads "Émile.md") */
    const pk = p => (/\.md$/i.test(p) && !/\.md$/.test(p)) ? label(p) : p;
    if (!mo.pick.hidden) [...mo.pick.children].slice(0, 12).forEach((d, i) => { t += " [frpick=" + i + ":" + ctr(d) + "," + q(pk(d.dataset.path)) + "]"; });
    [...mo.list.children].slice(0, 12).forEach((r, i) => { t += " [frrow=" + i + ":" + ctr(r) + "," + q(r.firstChild.textContent) + "," + q(r.lastChild.textContent) + "]"; });
    if (mo.file) t += " [frbtn=copy:" + ctr(mo.copy) + "] [frbtn=restore:" + ctr(mo.rest) + "] [frbtn=diff:" + ctr(mo.diffT) + "]";
    t += " [frbtn=close:" + ctr(mo.x) + "]";
    if (mo.diff && mo.dl) t += " [frdl:" + mo.dl.map(l => l.op === "del" ? "-" : l.op === "ins" ? "+" : "=").join("") + "]";
    if (mo.diff && mo.dw != null) t += " [frdw:" + String(mo.dw).replace(/[[\]|\n]/g, "").slice(0, 120) + "]";   // FR-ENTRY-24: the first pair's changed words, removed/added
    /* FR-ENTRY-33: [frcls:<modal className>|<row 0 className>|<ta|nota>|<1 = a div.file-recovery-diff > div.diff-view > div.diff-line>] */
    { const r0 = mo.list.firstElementChild;
      t += " [frcls:" + mo.m.className + "|" + (r0 ? r0.className : "") + "|" + (mo.body.querySelector("textarea.file-recovery-text") ? "ta" : "nota") + "|" +
        (mo.body.querySelector("div.file-recovery-diff > div.diff-view > div.diff-line") ? 1 : 0) + "]"; }
    return t;
  }
  /*#census*/if (typeof CENSUS !== "undefined") CENSUS.push(() => tok());/*#/census*/

  if (ip && ip.plugins) { ip.plugins["file-recovery"] = plugin; sync(); }
  FR = { plugin, cfg, boot, on, open: openHist, openActive, close, clearAll, opened, activated, isOpen: () => !!mo, fmtDate, fmtSize, fromNow, parseField, commitField, pairWords, wordMarks, pickHits };
}
