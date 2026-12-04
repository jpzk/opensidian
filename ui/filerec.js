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
   [frpick=<i>:x,y,<path>] [frrow=<i>:x,y,<date>,<size>] [frbtn=<copy|restore|diff|close>:x,y] [frdl:<ops>]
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
    cq = cq.then(() => vinv("core-plugins", { "file-recovery": !!on })).catch(e => say("Core plugins: " + errStr(e), "file-recovery"));
    await cq;
  }
  /* the settings pane's reader / writer: get(k) = the stored value or its default; set(patch) = merge + write, in order */
  const cfg = Object.freeze({
    get: k => (own(file, k) && typeof file[k] === "number" ? file[k] : DEF[k]),
    raw: () => Object.assign({}, file),
    set(patch) {
      const p = {};
      for (const k of Object.keys(patch || {})) if (own(DEF, k)) p[k] = patch[k];
      if (!Object.keys(p).length) return wq;
      /* stock A2/FR3: a change writes BOTH keys ({"intervalMinutes":1,"keepDays":7} after only the interval changed) */
      for (const k of Object.keys(DEF)) if (!own(p, k)) p[k] = cfg.get(k);
      cfgGen++;
      Object.assign(file, p); ut();
      wq = wq.then(() => vinv("file-recovery", p)).then(v => {
        if (v && typeof v === "object") { for (const k of Object.keys(file)) delete file[k]; Object.assign(file, v); ut(); }
      }, e => {
        say("File recovery settings: " + errStr(e), "file-recovery");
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
    const s = Math.max(0, (Date.now() - ms) / 1000), r = Math.round;
    if (s < 45) return "a few seconds ago";
    if (s < 90) return "a minute ago";
    const m = s / 60; if (m < 45) return r(m) + " minutes ago";
    if (m < 90) return "an hour ago";
    const h = m / 60; if (h < 22) return r(h) + " hours ago";
    if (h < 36) return "a day ago";
    const d = h / 24; if (d < 26) return r(d) + " days ago";
    if (d < 45) return "a month ago";
    if (d < 320) return r(d / 30.4) + " months ago";
    if (d < 548) return "a year ago";
    return r(d / 365) + " years ago";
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
  function build() {
    const root = el("div", "modal-container fr-container"); root.id = "frbox";
    const m = el("div", "modal mod-file-recovery"); m.id = "frcard";
    const left = el("div", "fr-left"), right = el("div", "fr-right");
    const sw = el("div", "fr-search search-input-container");
    const input = el("input", "fr-input"); input.type = "search"; input.placeholder = "Choose a file..."; input.spellcheck = false; input.autocomplete = "off";
    sw.appendChild(input);
    const pick = el("div", "fr-pick suggestion-container"); pick.hidden = true;
    const list = el("div", "fr-list");
    left.append(sw, pick, list);
    const head = el("div", "fr-head");
    const title = el("div", "fr-title");
    const ctl = el("div", "fr-ctl");
    const dl = el("label", "fr-difflabel", "Show changes");
    const diffT = el("div", "checkbox-container fr-diff"); diffT.tabIndex = 0; diffT.setAttribute("role", "switch");
    const copy = el("button", "fr-copy", "Copy"), rest = el("button", "fr-restore", "Restore");
    copy.type = rest.type = "button";
    ctl.append(dl, diffT, copy, rest);
    const x = el("div", "modal-close-button fr-close"); x.setAttribute("aria-label", "Close"); x.textContent = "×";
    head.append(title, ctl);
    const body = el("div", "fr-body");
    const empty = el("div", "fr-empty", "Please select a file on the left to view snapshots.");
    right.append(head, body, empty);
    m.append(left, right, x);
    root.appendChild(m);
    document.body.appendChild(root);
    mo = { root, m, input, pick, list, head, title, body, empty, diffT, copy, rest, x, files: [], file: null, vers: [], sel: -1, text: "", diff: false, dl: null, conf: null, picks: [] };
    root.addEventListener("mousedown", e => { if (e.target === root) close(); });
    root.addEventListener("keydown", e => {
      e.stopPropagation();   // the modal owns the keyboard (the workspace keymap and Settings' own keys stay out)
      if (e.key === "Escape") { e.preventDefault(); if (mo && mo.conf) closeConf(); else if (mo && !mo.pick.hidden && mo.file) { mo.pick.hidden = true; ut(); } else close(); return; }
      if (e.target === input && (e.key === "ArrowDown" || e.key === "ArrowUp" || e.key === "Enter")) pickKey(e);
    });
    input.addEventListener("input", () => { paintPick(); });
    input.addEventListener("focus", () => { paintPick(); });
    diffT.onclick = () => setDiff(!mo.diff);
    diffT.onkeydown = e => { if (e.key === " " || e.key === "Enter") { e.preventDefault(); setDiff(!mo.diff); } };
    dl.onclick = () => setDiff(!mo.diff);
    copy.onclick = () => doCopy();
    rest.onclick = () => doRestore();
    x.onclick = () => close();
  }
  let pickIx = 0;
  function paintPick() {
    if (!mo) return;
    const q = mo.input.value.trim();
    const hits = mo.files.map(p => [p, fuzzy(q, label(p))]).filter(h => h[1] >= 0).sort((a, b) => a[1] - b[1] || a[0].localeCompare(b[0]));
    mo.picks = hits.map(h => h[0]);
    mo.pick.innerHTML = "";
    pickIx = Math.min(pickIx, Math.max(0, mo.picks.length - 1));
    mo.picks.forEach((p, i) => {
      const d = el("div", "suggestion-item fr-pickrow" + (i === pickIx ? " is-selected" : ""), label(p));
      d.dataset.path = p;
      d.onmousedown = e => { e.preventDefault(); choose(p); };
      d.onmousemove = () => { if (pickIx !== i) { pickIx = i; paintPick(); } };
      mo.pick.appendChild(d);
    });
    mo.pick.hidden = !mo.picks.length || document.activeElement !== mo.input;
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
  async function choose(p) {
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
    } catch (e) { say("File recovery: " + errStr(e), "file-recovery"); }
    if (!mo || mo.want !== p) return;
    mo.vers = Array.isArray(vers) ? vers : [];
    mo.title.textContent = label(p).split("/").pop();
    mo.list.innerHTML = "";
    mo.vers.forEach((v, i) => {
      const r = el("div", "fr-row");
      r.append(el("div", "fr-date", fmtDate(v.ts_ms)), el("div", "fr-size", fmtSize(rowLen(v))));
      r.dataset.seq = String(v.seq);
      r.onclick = () => select(i);
      mo.list.appendChild(r);
    });
    mo.file = p;
    mo.sel = -1;
    if (mo.vers.length) await select(0); else paintRight();
  }
  async function select(i) {
    if (!mo || !mo.vers[i]) return;
    mo.sel = i;
    [...mo.list.children].forEach((r, j) => r.classList.toggle("is-selected", j === i));
    const seq = mo.vers[i].seq;
    let t = "";
    const big = (mo.vers[i].size || 0) > PREVIEW_MAX;   // FR-TYPES-S2: never pull a 50 MB snapshot into the webview to preview it
    try { t = await inv("filehist_read", big ? { seq, max: PREVIEW_MAX } : { seq }); } catch (e) { say("File recovery: " + errStr(e), "file-recovery"); }
    if (!mo || mo.sel !== i) return;
    mo.text = String(t);
    mo.trunc = big;
    mo.dl = null;
    if (mo.diff) await loadDiff();
    paintRight();
  }
  async function loadDiff() {
    const v = mo.vers[mo.sel]; if (!v) return;
    try { mo.dl = await inv("filehist_diff", { seq: v.seq }); } catch (e) { mo.dl = []; say("File recovery: " + errStr(e), "file-recovery"); }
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
    if (!has) { ut(); return; }
    if (mo.diff) {
      const pre = el("div", "fr-diffview");
      for (const l of mo.dl || []) {
        const d = el("div", "fr-dl fr-dl-" + l.op, l.text === "" ? "​" : l.text);
        d.dataset.op = l.op;
        pre.appendChild(d);
      }
      mo.body.appendChild(pre);
    } else {
      const ta = el("textarea", "fr-text"); ta.spellcheck = false; ta.value = mo.text;   // A13: editable, never saved
      mo.body.appendChild(ta);
    }
    ut();
  }
  async function doCopy() {
    if (!mo || mo.sel < 0) return;
    let text = mo.text;
    if (mo.trunc) {   // the preview of a big snapshot is cut: Copy reads the whole text
      try { text = String(await inv("filehist_read", { seq: mo.vers[mo.sel].seq })); } catch (e) { say("File recovery: " + errStr(e), "file-recovery"); return; }
    }
    try { await inv("clip_set_text", { text }); say("Copied to your clipboard", "file-recovery"); }
    catch (e) { say(errStr(e), "secclip"); }
  }
  async function doRestore() {
    if (!mo || mo.sel < 0) return;
    const v = mo.vers[mo.sel];
    try {
      /* FR-TYPES-15: the name the modal shows (NFC) is offered for a RECREATE; the backend takes it only if the stored
         spelling is gone from disk too (filehist::recreate_alias_ok), else writes the version's own path */
      const as = mo.file && mo.file !== v.path ? mo.file : null;
      const r = await inv("filehist_restore", as ? { seq: v.seq, asPath: as } : { seq: v.seq });
      say("Successfully restored version from " + fromNow(r && r.ts_ms ? r.ts_ms : v.ts_ms), "file-recovery");
      if (typeof refreshTree === "function") refreshTree().catch(() => {});   // A10: a deleted file comes back in the tree
      const p = mo.file;
      await refreshFiles();
      if (mo && mo.file === p) await choose(p);   // A15: the restore added a snapshot, listed on top
    } catch (e) { say("File recovery: " + errStr(e), "file-recovery"); }
  }
  async function refreshFiles() {
    let f = [];
    try { f = await inv("filehist_files"); } catch (e) { say("File recovery: " + errStr(e), "file-recovery"); }
    if (!mo) return;
    /* FR-TYPES-15: one picker entry per NFC name; mo.raw = NFC name -> the stored spellings (NFD and/or NFC) */
    const raw = new Map();
    for (const p of Array.isArray(f) ? f : []) { const k = nfc(p); if (!raw.has(k)) raw.set(k, []); raw.get(k).push(p); }
    mo.raw = raw;
    mo.files = [...raw.keys()];
  }
  /* open(path): the palette passes the active note ("Note" -> "Note.md"); Settings' View passes nothing (A3: empty picker) */
  async function open(path) {
    if (!on()) return false;
    if (!mo) build();
    mo.root.hidden = false;
    mo.file = null; mo.want = null; mo.vers = []; mo.sel = -1; mo.text = ""; mo.dl = null; mo.input.value = ""; mo.list.innerHTML = ""; mo.title.textContent = "";
    paintRight();
    await refreshFiles();
    if (!mo) return true;
    if (path && mo.files.includes(nfc(path))) await choose(nfc(path));
    else { mo.input.focus(); paintPick(); }
    ut();
    return true;
  }
  function close() {
    if (!mo) return;
    closeConf();
    mo.root.remove(); mo = null;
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
      hd.appendChild(el("div", "modal-title", "Clear history"));
      ct.appendChild(el("p", "mod-warning", "Are you sure you want to delete all snapshots? Files inside your vault will not be affected."));
      m.append(hd, ct);
      const bs = el("div", "modal-button-container");
      const yes = el("button", "mod-cta mod-destructive fr-yes", "Clear"), no = el("button", "mod-cancel fr-no", "Cancel");
      yes.type = no.type = "button";
      bs.append(yes, no); m.appendChild(bs); root.appendChild(m);
      document.body.appendChild(root); conf = root; if (mo) mo.conf = root;
      const done = v => { closeConf(); res(v); };
      yes.onclick = () => done(true); no.onclick = () => done(false);
      root.addEventListener("mousedown", e => { if (e.target === root) done(false); });
      root.addEventListener("keydown", e => { e.stopPropagation(); if (e.key === "Escape") { e.preventDefault(); done(false); } });
      no.focus(); ut();
    });
  }
  async function clearAll() {
    if (!(await askClear())) return false;
    try { await inv("filehist_clear"); say("Local history cleared.", "file-recovery"); }
    catch (e) { say("File recovery: " + errStr(e), "file-recovery"); return false; }
    if (mo) { await refreshFiles(); mo.file = null; mo.want = null; mo.vers = []; mo.sel = -1; mo.list.innerHTML = ""; mo.input.value = ""; paintRight(); }
    return true;
  }
  /* the palette command: the active note's local history (A4) */
  function openActive() {
    let n = null;
    try { const g = fg(); n = g ? curOf(g) : null; } catch (_) { n = null; }
    return open(n ? n + ".md" : null);
  }
  /* A6: a note loaded into an editor gets its baseline snapshot (backend dedups) */
  /* gated on enabled only: the vault's first note opens BEFORE boot() (main.js), and the backend reads core-plugins.json itself */
  function opened(name) { return plugin.enabled && name ? inv("filehist_opened", { name }).catch(() => {}) : Promise.resolve(); }

  /* ---- census ---- */
  const q = s => String(s == null ? "" : s).replace(/[[\]|,\n]/g, "").slice(0, 80);
  const ctr = d => { const b = d.getBoundingClientRect(); return Math.round(b.left + b.width / 2) + "," + Math.round(b.top + b.height / 2); };
  function tok() {
    let t = " [frc:on=" + (plugin.enabled ? 1 : 0) + "|loaded=" + (plugin._loaded ? 1 : 0) + "|int=" + cfg.get("intervalMinutes") + "|keep=" + cfg.get("keepDays") + "]";
    if (conf) { const y = conf.querySelector(".fr-yes"), n = conf.querySelector(".fr-no"); t += " [modal:frconf] [frconf:yes " + ctr(y) + "|no " + ctr(n) + "]"; }
    if (!mo) return t;
    t += " [modal:fr] [fr:q=" + q(mo.input.value) + "|file=" + q(mo.file || "") + "|files=" + mo.files.length + "|n=" + mo.vers.length + "|sel=" + mo.sel + "|diff=" + (mo.diff ? 1 : 0) + "|text=" + mo.text.length + "|empty=" + (mo.empty.hidden ? 0 : 1) + "]";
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
    return t;
  }
  if (typeof CENSUS !== "undefined") CENSUS.push(() => tok());

  if (ip && ip.plugins) { ip.plugins["file-recovery"] = plugin; sync(); }
  FR = { plugin, cfg, boot, on, open, openActive, close, clearAll, opened, isOpen: () => !!mo, fmtDate, fmtSize, fromNow };
}
