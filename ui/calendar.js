// SPDX-License-Identifier: GPL-3.0-or-later
/* goal cal-core: the Calendar core plugin — a month calendar in the right sidebar over the Daily notes core
   (folder / date format / template), with word-count dots, a task indicator, week numbers and weekly notes.
   Feature parity with the MIT-licensed Calendar plugin by Liam Cain; independent implementation (written from
   its README and from running the released plugin as a black box; none of its code is used).
   - On / off: app.internalPlugins.plugins.calendar (Settings > Core plugins, a-z), OFF by default for new and
     existing vaults. On/off + options live per vault in the app store (ls_get / ls_set, key "<vault id>-calendar"):
     shared-core commands only, so it works in the desktop and the web build alike.
   - View: a right-sidebar tab (#rtab-cal / #rpane-cal), never a plugin-API view type, so the community plugin's
     "calendar" view type, its commands (calendar:*) and its CSS (#calendar-container) cannot clash with ours
     (ours: calendar-core:*, .oscal-*). "Calendar: Open view" shows it (no ribbon icon since 2026-12-14); a second call adds nothing.
   - Cells: 6 rows x 7 days, adjacent-month days included; dots = clamp(floor(words / wordsPerDot), 1, 5) for a
     day with a note (none when wordsPerDot <= 0), one hollow dot for an unfinished "- [ ]" / "* [ ]" task.
     Only the <= 48 notes the grid shows are read (cached by name; a write / vault event drops that one entry):
     no vault scan per keystroke or per render.
   - Click = open the day's / week's note (create it from the template, after a confirmation when that setting
     is on); Ctrl/Cmd-click = in a new split; Ctrl/Cmd-hover = a text preview; right-click = the file menu.
   - Keyboard: prev / Today / next are buttons; the grid is one tab stop (roving), arrows move the day (the
     month follows), Enter / Space open it.
   Names and paths only ever reach the DOM through textContent; created paths are vault-relative and refused
   when the folder / format names "..", a hidden component, "\" or NUL (dnBadPath; the backend refuses again).
   Loaded BEFORE main.js: main.js globals (inv, state, fg, rowOpen, createNote, splitWith, mkTab, noteMenu,
   notesCache, dnMoment, dnFmt, dnDir, dnTpl, dnPath, dnBadPath, dnFill, rightOpen, rTab, setRTab,
   cmdToggleRight, placeMenu, closeMenu, updateTitle, say, I18N, CMDS) are read at call time only. */
var CAL = null;
{
  const host = window.__osPluginHost, ip = host && host.app && host.app.internalPlugins;
  const DEF = Object.freeze({ wordsPerDot: 250, weekStart: -1, shouldConfirmBeforeCreate: true, showWeeklyNote: false,
    weeklyNoteFormat: "", weeklyNoteTemplate: "", weeklyNoteFolder: "", localeOverride: "system-default" });
  const WFMT = "gggg-[W]ww", MAXDOTS = 5, NS = "http://www.w3.org/2000/svg";
  const CREDIT_URL = "https://github.com/liamcain/obsidian-calendar-plugin";   // #574: the settings pane credit line
  const DAYS = ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"];
  const tk = (id, en, a) => (typeof I18N !== "undefined" && I18N.tk ? I18N.tk(id, en, a) : en);
  const ut = () => { if (typeof updateTitle === "function" && typeof state !== "undefined" && state) updateTitle(); };
  const own = (o, k) => Object.prototype.hasOwnProperty.call(o, k);
  let cfg = Object.assign({}, DEF);
  let vid = null, gen = 0, wq = Promise.resolve();
  let stored = false, unreadNow = false;   // t2fix-b: this vault holds an explicit on/off; its store could not be read
  const info = new Map();          // note name -> { w, task, tags } (only notes the grid shows)
  const reading = new Set();
  let shown = null;                // moment: the first day of the shown month
  let fdate = "";                  // the grid's keyboard day (YYYY-MM-DD)
  let cells = [], weeks = [];      // the painted grid: { d, name, el } / { row, start, name, el }
  let modal = null, hov = null, rT = 0, M = null;
  /* settings-field probe, census [calsf:] (settingsTok, read by the harness when a field does not read back what was
     typed): the focused element, whether the window holds the keyboard, keys that reached the app / a pane field,
     the element the last press landed on, and ms since the last save / grid paint / pane rebuild / field commit */
  const sd = { app: 0, fld: 0, down: "-", save: 0, paint: 0, reb: 0, commit: 0 };
  const sdDesc = e => !e || e.nodeType !== 1 ? "-" : (e.tagName.toLowerCase() + (e.id ? "#" + e.id : "") + (e.dataset && e.dataset.calsp ? "." + e.dataset.calsp : "") +
    (e.dataset && e.dataset.calf ? "@" + e.dataset.calf : "")).replace(/[[\]|,:]/g, "_");
  window.addEventListener("keydown", () => { sd.app++; }, true);
  window.addEventListener("mousedown", ev => { sd.down = sdDesc(ev.target); }, true);
  /* the pane field being typed in, captured by settings.js just before it empties the pane (keep()); buildSettings
     puts its live text and caret back on the new field and gives it the focus again (the old field's pending commit
     still runs with its own text) */
  let kept = null;

  const plugin = {
    id: "calendar",
    enabled: false,
    _loaded: false,
    instance: { id: "calendar", name: "Calendar", description: "A month calendar of your daily notes.", defaultOn: true },
    async load() { this._loaded = true; sync(); },
    async unload() { this._loaded = false; sync(); },
    async enable() { return setOn(true); },
    async disable() { return setOn(false); },
    async toggle(on) { return setOn(!!on); },
  };
  const on = () => !!(plugin.enabled && plugin._loaded);

  /* ---- persistence: one record per vault, {enabled, settings} ---- */
  async function save() {
    stored = true;   // t2fix-b: the record written below is an explicit on/off from now on
    const g = gen;
    sd.save = performance.now();
    wq = wq.then(async () => {
      if (g !== gen) return;
      if (!vid) { try { vid = await inv("vault_id", { mint: true }); } catch (_) { vid = null; } }
      if (!vid || g !== gen) return;
      const s = {}; for (const k of Object.keys(DEF)) if (own(cfg, k) && cfg[k] !== DEF[k]) s[k] = cfg[k];
      await inv("ls_set", { key: vid + "-calendar", value: { enabled: !!plugin.enabled, settings: s } });
    }).catch(e => { if (typeof say === "function") say("Calendar: " + (e && e.message || e), "calendar"); });
    return wq;
  }
  function clean(s) {   // a stored record, typed back to the defaults' shapes (a hand-edited store cannot inject)
    const c = Object.assign({}, DEF);
    if (!s || typeof s !== "object") return c;
    if (typeof s.wordsPerDot === "number" && isFinite(s.wordsPerDot)) c.wordsPerDot = s.wordsPerDot;
    if (Number.isInteger(s.weekStart) && s.weekStart >= -1 && s.weekStart <= 6) c.weekStart = s.weekStart;
    for (const k of ["shouldConfirmBeforeCreate", "showWeeklyNote"]) if (typeof s[k] === "boolean") c[k] = s[k];
    for (const k of ["weeklyNoteFormat", "weeklyNoteTemplate", "weeklyNoteFolder", "localeOverride"]) if (typeof s[k] === "string") c[k] = s[k].slice(0, 256);
    return c;
  }
  async function boot() {   // enterVault: this vault's record (no record = ON with the defaults; a stored enabled:false = off)
    const g = ++gen;
    vid = null; info.clear(); shown = null; fdate = "";
    let rec = null, unread = false;   // unread: the store could not be read -> stay off (never flip a vault the user switched off)
    try { vid = await inv("vault_id", { mint: false }); } catch (_) { vid = null; unread = true; }
    if (vid) { try { rec = await inv("ls_get", { key: vid + "-calendar" }); } catch (_) { rec = null; unread = true; } }
    if (g !== gen) return;
    cfg = clean(rec && rec.settings);
    // operator 2026-12-13 (as the Audio recorder, #139): ON unless this vault stored an explicit enabled:false (the user
    // switched it off; that choice survives restarts). Nothing is written at boot, so an untouched vault stays "no record".
    // t2fix-b (plgtb): an explicit choice = a stored enabled flag. Without one the default is on, except while the
    // community Calendar plugin (id "calendar") runs in this vault: the default yields to it (community()), so a vault
    // that already uses it does not get a second calendar and a second "Calendar: Open Weekly Note" row.
    unreadNow = unread;
    stored = !unread && !!rec && typeof rec === "object" && typeof rec.enabled === "boolean";
    plugin.enabled = !unread && (stored ? rec.enabled !== false : !commLive());
    if (plugin.enabled) { try { M = await dnMoment(); } catch (_) {} }
    await plugin.load();
    sync();
  }
  /* t2fix-b (plgtb, T2 0910-dev): the core Calendar is on by default (operator 2026-12-13), and its commands carry
     the community plugin's names ("Calendar: Open Weekly Note", ...). With the community Calendar loaded in the
     same vault and no stored choice for the core one, both answered: the palette ran the core row first and the
     core confirm modal came up instead of the community plugin's weekly note. The default now yields while the
     community plugin is loaded (api-core.js enable/teardown call community()); a stored choice (Settings > Core
     plugins toggle, any setting change) wins either way, so an explicit "on" still runs both side by side.
     Nothing is written here: yielding is not a choice. */
  function commLive() {
    try { const a = host && host.app, p = a && a.plugins; return !!(p && typeof p.getPlugin === "function" && p.getPlugin("calendar")); } catch (_) { return false; }
  }
  async function community() {
    if (stored || unreadNow) return;
    const want = !commLive();
    if (plugin.enabled === want) return;
    plugin.enabled = want;
    if (want && !M) { try { M = await dnMoment(); } catch (_) {} }
    sync();
  }
  async function setOn(v) {
    plugin.enabled = !!v;
    stored = true;   // a user's toggle is a choice (save() below writes it)
    if (v) { try { M = await dnMoment(); } catch (_) {} }
    if (!plugin._loaded) await plugin.load();
    sync();
    if (typeof state !== "undefined" && state) await save();
  }
  function set(patch) {
    for (const k of Object.keys(patch || {})) {
      if (!own(DEF, k)) continue;
      if (patch[k] === undefined) cfg[k] = DEF[k]; else cfg[k] = patch[k];
    }
    cfg = clean(cfg);
    info.clear();      // words per dot / weekly folder changed what a cell shows
    render(); ut();
    return save();
  }

  /* ---- chrome: ribbon icon, right tab, commands follow on/off ---- */
  const svg = (paths, w) => {
    const s = document.createElementNS(NS, "svg");
    s.setAttribute("viewBox", "0 0 24 24"); s.setAttribute("fill", "none"); s.setAttribute("stroke", "currentColor");
    s.setAttribute("stroke-width", "2"); s.setAttribute("stroke-linecap", "round"); s.setAttribute("stroke-linejoin", "round");
    if (w) { s.setAttribute("width", w); s.setAttribute("height", w); }
    for (const d of paths) { const p = document.createElementNS(NS, "path"); p.setAttribute("d", d); s.appendChild(p); }
    return s;
  };
  /* No ribbon (left sidebar) icon, on or off (operator 2026-12-14): Calendar lives in the right sidebar tab and
     "Calendar: Open view". btn stays null, so sync() and the census ([cal:rib=0], no [ribbon:calendar@]) follow. */
  const btn = null;
  function chrome() {
    const tab = document.getElementById("rtab-cal");
    if (tab) { const t = tk("cal-name", "Calendar"); tab.title = t; tab.setAttribute("aria-label", t); }
  }
  function sync() {
    if (ip && ip.config) ip.config.calendar = !!plugin.enabled;
    chrome();
    const v = on();
    if (btn) btn.hidden = !v;
    const tab = document.getElementById("rtab-cal");
    if (tab) tab.hidden = !v;
    if (!v) {
      closeModal(false); hidePreview();
      const p = document.getElementById("rpane-cal"); if (p) p.textContent = "";
      cells = []; weeks = [];
      if (typeof rTab !== "undefined" && rTab === "cal" && typeof setRTab === "function") setRTab("bl", false);
    } else render();
    ut();
  }
  async function openView() {   // "Open view" / ribbon: the right sidebar on the Calendar tab; never a second tab
    if (!on() || typeof state === "undefined" || !state) return;
    if (!M) M = await dnMoment();
    if (!rightOpen) { rTab = "cal"; await cmdToggleRight(); }
    await setRTab("cal", false);
    render(); ut();
  }

  /* ---- dates and names ---- */
  const mm = s => M(s, "YYYY-MM-DD");
  const loc = m => (cfg.localeOverride && cfg.localeOverride !== "system-default" && M.locales && M.locales().includes(cfg.localeOverride) ? m.locale(cfg.localeOverride) : m);
  const wsOf = () => (cfg.weekStart >= 0 ? cfg.weekStart : loc(M()).localeData().firstDayOfWeek());
  const wfmt = () => (String(cfg.weeklyNoteFormat || "").trim() || WFMT);
  const join = (dir, n) => dnPath((dir ? dir + "/" : "") + n);
  const dayName = m => join(dnDir(), m.format(dnFmt()));
  const weekName = start => join(dnPath(cfg.weeklyNoteFolder), loc(start.clone()).format(wfmt()));
  const bn = n => String(n).split("/").pop();
  const exists = n => typeof notesCache !== "undefined" && notesCache.includes(n);
  function activeName() {
    try { const g = fg(), t = g && g.active >= 0 ? g.tabs[g.active] : null; return t && !t.kind && t.name ? t.name : ""; } catch (_) { return ""; }
  }
  /* census tok() (L670) asks this on every title publish (~2.5/s while a pane changes): the strict moment parse
     cost 125-628 ms per call in the webview (box P7, pdfsec), which starved the quick switcher. The answer is a
     function of the name, the daily / weekly settings and the moment locale (a date-less format also of the
     hour), so it is kept until one of them changes; every caller gets its own clone of the moment */
  let perMemo = null;
  function periodic(n) {   // a note name -> { kind: "d"|"w", m } when it is a daily / weekly note
    if (!n || !M) return null;
    const key = [n, dnDir(), dnFmt(), cfg.showWeeklyNote ? dnPath(cfg.weeklyNoteFolder) + "\u0001" + wfmt() : "",
      typeof M.locale === "function" ? M.locale() : "", Math.floor(Date.now() / 3600000)].join("\u0000");
    if (!perMemo || perMemo.key !== key || perMemo.M !== M) perMemo = { key, M, r: periodicNow(n) };
    const r = perMemo.r;
    return r ? { kind: r.kind, m: r.m.clone() } : null;
  }
  function periodicNow(n) {
    if (!n || !M) return null;
    const pick = (dir, fmt) => {
      const pre = dir ? dir + "/" : "";
      if (pre && !n.startsWith(pre)) return null;
      const x = M(n.slice(pre.length), fmt, true);
      return x.isValid() ? x : null;
    };
    const d = pick(dnDir(), dnFmt()); if (d) return { kind: "d", m: d };
    if (cfg.showWeeklyNote) { const w = pick(dnPath(cfg.weeklyNoteFolder), wfmt()); if (w) return { kind: "w", m: w }; }
    return null;
  }
  const withNow = m => { const n = M(); return m.clone().hour(n.hour()).minute(n.minute()).second(n.second()); };

  /* ---- note facts: words, unfinished task, frontmatter tags ---- */
  function facts(text) {
    let body = String(text), tags = [];
    const fm = body.match(/^---\r?\n([\s\S]*?)\r?\n---\s*(\r?\n|$)/);
    if (fm) {
      body = body.slice(fm[0].length);
      const y = fm[1], one = y.match(/^tags?:[ \t]*(.*)$/m);
      if (one) {
        let v = one[1].trim();
        if (v) tags = v.replace(/^\[|\]$/g, "").split(/[,\s]+/);
        else { const after = y.slice(one.index + one[0].length).split(/\r?\n/); for (const l of after) { const li = l.match(/^\s*-\s+(.*)$/); if (!li) break; tags.push(li[1]); } }
        tags = tags.map(t => t.trim().replace(/^["']|["']$/g, "").replace(/^#/, "")).filter(Boolean);
      }
    }
    const w = (body.match(/\S+/g) || []).length;
    const task = /^[ \t]*[-*][ \t]+\[ \]/m.test(body);
    return { w, task, tags };
  }
  function dots(n) {
    const f = info.get(n); if (!f) return 0;
    const wpd = cfg.wordsPerDot;
    if (!(wpd > 0)) return 0;
    return Math.max(1, Math.min(MAXDOTS, Math.floor(f.w / wpd)));
  }
  async function fetchInfo(names) {   // only the shown notes not cached yet, in parallel
    const want = names.filter(n => exists(n) && !info.has(n) && !reading.has(n));
    if (!want.length) return false;
    for (const n of want) reading.add(n);
    await Promise.all(want.map(async n => {
      try { info.set(n, facts(await inv("read_note", { name: n }))); } catch (_) { info.set(n, { w: 0, task: false, tags: [] }); }
      reading.delete(n);
    }));
    return true;
  }
  function touched(names) {   // a write / delete / rename / external change: drop those entries; null = the note list changed
    for (const n of names || []) if (n) info.delete(String(n).replace(/\.md$/i, ""));
    schedule();
  }
  function schedule() {   // repaint soon, only while the view is on screen (showing it renders anyway)
    if (!on() || !visible()) return;
    clearTimeout(rT);   // debounce: the last change (e.g. refreshTree after a vault event) paints with the fresh note list
    rT = setTimeout(() => { rT = 0; render(); }, 120);
  }

  /* ---- the view ---- */
  const visible = () => { const p = document.getElementById("rpane-cal"); return !!(p && p.getClientRects().length); };
  function render() {
    const pane = document.getElementById("rpane-cal");
    if (!pane || !on()) return;
    sd.paint = performance.now();
    if (!M) { dnMoment().then(m => { M = m; render(); }, () => {}); return; }
    if (!shown) shown = M().startOf("month");
    const hadFocus = pane.contains(document.activeElement) ? document.activeElement.dataset.calf || "" : "";
    const ws = wsOf(), wn = !!cfg.showWeeklyNote, today = M().format("YYYY-MM-DD"), act = activeName();
    const first = shown.clone().startOf("month"), start = first.clone().subtract((first.day() - ws + 7) % 7, "days");
    if (!fdate || !inGrid(fdate, start)) fdate = first.isSame(M(), "month") ? today : first.format("YYYY-MM-DD");
    const root = document.createElement("div"); root.className = "oscal";
    const head = document.createElement("div"); head.className = "oscal-head";
    const title = document.createElement("div"); title.className = "oscal-title";
    const tm = document.createElement("span"); tm.className = "oscal-month"; tm.textContent = loc(first.clone()).format("MMM");
    const ty = document.createElement("span"); ty.className = "oscal-year"; ty.textContent = first.format("YYYY");
    title.append(tm, " ", ty);
    const nav = document.createElement("div"); nav.className = "oscal-nav";
    const mkb = (cls, label, kids, fn, f) => {
      const b = document.createElement("button"); b.type = "button"; b.className = cls; b.dataset.calf = f;
      if (label) { b.title = label; b.setAttribute("aria-label", label); }
      for (const k of kids) b.append(k);
      b.addEventListener("click", ev => { ev.preventDefault(); fn(); const x = document.querySelector('#rpane-cal [data-calf="' + f + '"]'); if (x) x.focus(); ut(); });
      return b;
    };
    const prev = mkb("oscal-arrow oscal-prev", tk("cal-prev", "Previous Month"), [svg(lucidePaths("chevron-left"), 16)], () => step(-1), "prev");
    const tday = mkb("oscal-today", "", [tk("cal-today", "Today")], () => { shown = M().startOf("month"); fdate = ""; render(); }, "today");
    const next = mkb("oscal-arrow oscal-next", tk("cal-next", "Next Month"), [svg(lucidePaths("chevron-right"), 16)], () => step(1), "next");
    tday.addEventListener("keydown", ev => { if (ev.key === "Tab" && !ev.shiftKey) { const c = root.querySelector("td.oscal-day[tabindex='0']"); if (c) { ev.preventDefault(); c.focus(); ut(); } } });
    nav.append(prev, tday, next);
    head.append(title, nav);
    const tbl = document.createElement("table"); tbl.className = "oscal-grid"; tbl.setAttribute("role", "grid");
    const thead = document.createElement("thead"), hr = document.createElement("tr");
    if (wn) { const th = document.createElement("th"); th.className = "oscal-wn"; th.textContent = "W"; hr.appendChild(th); }
    const short = loc(M()).localeData().weekdaysShort();
    for (let i = 0; i < 7; i++) { const th = document.createElement("th"); const d = (ws + i) % 7; th.textContent = short[d]; if (d === 0 || d === 6) th.className = "oscal-weekend"; hr.appendChild(th); }
    thead.appendChild(hr); tbl.appendChild(thead);
    const tb = document.createElement("tbody");
    cells = []; weeks = [];
    for (let r = 0; r < 6; r++) {
      const tr = document.createElement("tr"), rs = start.clone().add(r * 7, "days");
      if (wn) {
        const name = weekName(rs), td = document.createElement("td");
        td.className = "oscal-wn"; td.tabIndex = -1; td.dataset.calf = "w" + (r + 1);
        const num = document.createElement("div"); num.className = "oscal-num"; num.textContent = String(+loc(rs.clone()).format("w"));
        td.appendChild(num);
        const w = { row: r + 1, start: rs, name, el: td, wk: +loc(rs.clone()).format("w") };
        hookNote(td, () => w.name);
        weeks.push(w); tr.appendChild(td);
      }
      for (let i = 0; i < 7; i++) {
        const d = rs.clone().add(i, "days"), ds = d.format("YYYY-MM-DD"), name = dayName(d), td = document.createElement("td");
        td.className = "oscal-day"; td.dataset.date = ds; td.dataset.calf = ds;
        td.tabIndex = ds === fdate ? 0 : -1;
        td.setAttribute("role", "gridcell"); td.setAttribute("aria-label", d.format("LL"));
        const num = document.createElement("div"); num.className = "oscal-num"; num.textContent = String(d.date());
        td.appendChild(num);
        const c = { d, ds, name, el: td, row: r + 1 };
        td.addEventListener("keydown", ev => keyNav(ev, c));
        hookNote(td, () => c.name);
        cells.push(c); tr.appendChild(td);
      }
      tb.appendChild(tr);
    }
    tbl.appendChild(tb);
    root.append(head, tbl);
    for (const c of cells) paintCell(c, today, act);
    for (const w of weeks) paintWeek(w, act);
    pane.textContent = ""; pane.appendChild(root); reanchor();
    if (hadFocus) { const x = pane.querySelector('[data-calf="' + (/^\d{4}-/.test(hadFocus) ? fdate : hadFocus) + '"]'); if (x) x.focus(); }
    const names = cells.map(c => c.name).concat(weeks.map(w => w.name));
    fetchInfo(names).then(ch => { if (ch && on()) { for (const c of cells) paintCell(c, today, activeName()); for (const w of weeks) paintWeek(w, activeName()); ut(); } });
    ut();
  }
  const inGrid = (ds, start) => { const d = mm(ds); return d.isValid() && d.diff(start, "days") >= 0 && d.diff(start, "days") < 42; };
  function marks(el, name) {
    let box = el.querySelector(".oscal-dots");
    if (box) box.remove();
    box = document.createElement("div"); box.className = "oscal-dots";
    if (exists(name)) {
      const n = dots(name), f = info.get(name);
      for (let i = 0; i < n; i++) box.appendChild(dot("oscal-dot filled"));
      if (f && f.task) box.appendChild(dot("oscal-dot task"));
    }
    el.appendChild(box);
  }
  function dot(cls) {
    const s = document.createElementNS(NS, "svg"); s.setAttribute("class", cls); s.setAttribute("viewBox", "0 0 6 6"); s.setAttribute("width", "6"); s.setAttribute("height", "6");
    const c = document.createElementNS(NS, "circle"); c.setAttribute("cx", "3"); c.setAttribute("cy", "3"); c.setAttribute("r", "2"); s.appendChild(c);
    return s;
  }
  function paintCell(c, today, act) {
    const el = c.el, has = exists(c.name);
    el.classList.toggle("today", c.ds === today);
    el.classList.toggle("active", !!act && act === c.name);
    el.classList.toggle("has-note", has);
    el.classList.toggle("adjacent-month", !c.d.isSame(shown, "month"));
    el.classList.toggle("weekend", c.d.day() === 0 || c.d.day() === 6);
    marks(el, c.name);
  }
  function paintWeek(w, act) {
    w.el.classList.toggle("active", !!act && act === w.name);
    w.el.classList.toggle("has-note", exists(w.name));
    marks(w.el, w.name);
  }
  function step(n) { shown = shown.clone().add(n, "months"); fdate = ""; render(); }
  function keyNav(ev, c) {
    const mv = { ArrowLeft: -1, ArrowRight: 1, ArrowUp: -7, ArrowDown: 7 }[ev.key];
    if (mv) {
      ev.preventDefault(); ev.stopPropagation();
      const d = mm(fdate || c.ds).add(mv, "days");
      fdate = d.format("YYYY-MM-DD");
      if (!cells.some(x => x.ds === fdate && x.d.isSame(shown, "month")) && !d.isSame(shown, "month")) shown = d.clone().startOf("month");
      render();
      const x = document.querySelector('#rpane-cal td[data-calf="' + fdate + '"]'); if (x) x.focus();
      ut(); return;
    }
    if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); ev.stopPropagation(); openDay(c.d, ev).catch(e => console.error("[calendar] day:", e)); }
  }

  /* ---- open / create ---- */
  async function readTpl(tpl, names) {
    if (!tpl) return "";
    if (dnBadPath(tpl) || !names.includes(tpl)) { say(tk("cal-err-tpl", "Failed to read the template '" + tpl + "'", { file: tpl }), "calendar"); return ""; }
    try { return await inv("read_note", { name: tpl }); } catch (_) { say(tk("cal-err-tpl", "Failed to read the template '" + tpl + "'", { file: tpl }), "calendar"); return ""; }
  }
  async function openNote(name, ev, heading, body) {
    if (!state || !on()) return null;
    if (dnBadPath(name)) { say(tk("cal-err-path", "Calendar: the folder or date format points outside the vault (" + name + "), no note created", { name }), "calendar"); return null; }
    const split = !!(ev && (ev.ctrlKey || ev.metaKey));
    if (!exists(name)) {
      if (cfg.shouldConfirmBeforeCreate && !(await confirmNew(heading, bn(name)))) return null;
      const r = await createNote(name, await body());
      if (r === "err") return null;
    }
    if (split) await splitWith(fg(), "row", mkTab(name)); else await rowOpen(name);
    render(); ut();
    return name;
  }
  async function openDay(d, ev) {
    if (!M) M = await dnMoment();
    const name = dayName(d);
    return openNote(name, ev, tk("cal-new-daily", "New Daily Note"), async () => {
      const names = typeof dnNames === "function" ? await dnNames() : notesCache.slice();
      const t = await readTpl(dnTpl(), names);
      return t ? dnFill(t, withNow(d), bn(name), dnFmt()) : "";
    });
  }
  async function openWeek(start, ev) {
    if (!M) M = await dnMoment();
    const name = weekName(start);
    return openNote(name, ev, tk("cal-new-weekly", "New Weekly Note"), async () => {
      const names = typeof dnNames === "function" ? await dnNames() : notesCache.slice();
      const t = await readTpl(dnPath(cfg.weeklyNoteTemplate).replace(/\.md$/i, ""), names);
      if (!t) return "";
      const wd = String(t).replace(/{{\s*(sunday|monday|tuesday|wednesday|thursday|friday|saturday)\s*:(.*?)}}/gi, (_, day, f) => {
        const i = DAYS.indexOf(day.toLowerCase()), x = start.clone().add((i - start.day() + 7) % 7, "days");
        return x.format(f.trim());
      });
      return dnFill(wd, withNow(start), bn(name), wfmt());
    });
  }
  function weekStartOf(d) { return d.clone().startOf("day").subtract((d.day() - wsOf() + 7) % 7, "days"); }
  async function openThisWeek() {   // "Open Weekly Note": the current week, the shown month stays
    if (!on()) return null;
    if (!M) M = await dnMoment();
    return openWeek(weekStartOf(M()), null);
  }
  async function reveal() {   // "Reveal active note": the calendar jumps to the active daily / weekly note
    if (!on()) return;
    if (!M) M = await dnMoment();
    const p = periodic(activeName());
    if (!p) return;
    if (!visible()) await openView();
    shown = p.m.clone().startOf("month"); fdate = p.kind === "d" ? p.m.format("YYYY-MM-DD") : "";
    render(); ut();
  }

  /* ---- confirm modal ---- */
  function confirmNew(heading, base) {
    closeModal(false);
    return new Promise(res => {
      const bg = document.createElement("div"); bg.className = "oscal-modal-bg modal-container";
      const card = document.createElement("div"); card.className = "oscal-modal modal"; card.setAttribute("role", "dialog");
      const h = document.createElement("div"); h.className = "modal-title"; h.textContent = heading;
      const p = document.createElement("div"); p.className = "modal-content";
      p.textContent = tk("cal-new-text", "File " + base + " does not exist. Would you like to create it?", { name: base });
      const bs = document.createElement("div"); bs.className = "modal-button-container";
      const no = document.createElement("button"); no.type = "button"; no.className = "oscal-no"; no.textContent = tk("cal-nevermind", "Never mind");
      const yes = document.createElement("button"); yes.type = "button"; yes.className = "mod-cta oscal-yes"; yes.textContent = tk("cal-create", "Create");
      bs.append(no, yes); card.append(h, p, bs); bg.appendChild(card);
      const key = ev => {
        if (ev.key === "Escape") { ev.preventDefault(); ev.stopPropagation(); closeModal(false); }
        else if (ev.key === "Enter") { ev.preventDefault(); ev.stopPropagation(); closeModal(document.activeElement !== no); }
        else if (ev.key === "Tab") { ev.preventDefault(); ev.stopPropagation(); (document.activeElement === yes ? no : yes).focus(); }
      };
      modal = { bg, res, key, heading, text: p.textContent, yes, no };
      no.addEventListener("click", () => closeModal(false));
      yes.addEventListener("click", () => closeModal(true));
      bg.addEventListener("mousedown", ev => { if (ev.target === bg) { ev.preventDefault(); closeModal(false); } });
      document.addEventListener("keydown", key, true);
      document.body.appendChild(bg);
      yes.focus();
      ut();
    });
  }
  function closeModal(ok) {
    if (!modal) return;
    const m = modal; modal = null;
    document.removeEventListener("keydown", m.key, true);
    m.bg.remove(); m.res(!!ok); ut();
  }

  /* ---- a press + release on the same day / week opens it ----
     Matched by the cell's data-calf, not a click listener on the td: a repaint between press and release (the
     debounced render after a vault event) replaces every cell, and the browser then fires no click at all, so
     the press was silently lost (Ctrl-click split, a box run under load). */
  let downF = "";
  const calfOf = t => { const td = t && t.nodeType === 1 ? t.closest("#rpane-cal td[data-calf]") : null; return td ? td.dataset.calf : ""; };
  document.addEventListener("mousedown", ev => { downF = ev.button === 0 ? calfOf(ev.target) : ""; }, true);
  document.addEventListener("mouseup", ev => {
    const f = downF; downF = "";
    if (ev.button !== 0 || !f || calfOf(ev.target) !== f || !on()) return;
    const w = weeks.find(x => x.el.dataset.calf === f);
    if (w) { openWeek(w.start, ev).catch(e => console.error("[calendar] week:", e)); return; }
    const c = cells.find(x => x.ds === f);
    if (c) { fdate = c.ds; openDay(c.d, ev).catch(e => console.error("[calendar] day:", e)); }
  });

  /* ---- Ctrl/Cmd-hover preview + right-click file menu ---- */
  let hovEl = null;
  function hookNote(td, nameOf) {
    td.addEventListener("mouseenter", ev => { hovEl = td; if (hov && hov.el === td) keepPreview(); if (ev.ctrlKey || ev.metaKey) showPreview(td, nameOf()); });
    td.addEventListener("mousemove", ev => { if ((ev.ctrlKey || ev.metaKey) && (!hov || hov.el !== td)) showPreview(td, nameOf()); });
    td.addEventListener("mouseleave", () => { if (hovEl === td) hovEl = null; if (hov && hov.el === td) hideSoon(); });
    td.addEventListener("contextmenu", ev => {
      const n = nameOf();
      if (!exists(n)) return;   // a day without a note: no menu
      noteMenu(ev, n);
    });
  }
  /* dismissal as the app's hover popovers (plugins/views.js HoverPopover): the pointer leaving the day starts
     hiding, HIDE_MS later it is gone, coming back cancels; a press anywhere or any other key (ctrl+, opening
     Settings) ends it at once. The preview is a plain-text peek with nothing to click or scroll
     (pointer-events: none), so it never catches the pointer, and it sits beside the calendar pane, not over its
     days (over the grid it swallowed the pointer moving to the next day and stayed). A repaint re-anchors it to
     the new cell of the same note, else drops it (a re-render after a Ctrl-click split detached the hovered cell). */
  const HIDE_MS = 300;
  const inHov = t => !!(hov && t && t.nodeType === 1 && hov.el.isConnected && hov.el.contains(t));
  function keepPreview() { if (hov && hov.hideT) { clearTimeout(hov.hideT); hov.hideT = 0; } }
  function hideSoon() { if (!hov || hov.hideT) return; const me = hov; me.hideT = setTimeout(() => { if (hov === me) hidePreview(); }, HIDE_MS); }
  document.addEventListener("keydown", ev => { if (hov && !["Control", "Meta", "Shift", "Alt"].includes(ev.key)) hidePreview(); }, true);
  document.addEventListener("mousedown", () => { if (hov) hidePreview(); }, true);
  document.addEventListener("mousemove", ev => { if (!hov) return; if (inHov(ev.target)) keepPreview(); else hideSoon(); }, true);
  function reanchor() {
    if (!hov || hov.el.isConnected) return;
    const c = cells.find(x => x.name === hov.name) || weeks.find(x => x.name === hov.name);
    if (c) hov.el = c.el; else hidePreview();
  }
  document.addEventListener("keydown", ev => { if ((ev.key === "Control" || ev.key === "Meta") && hovEl && on()) { const c = cells.find(x => x.el === hovEl) || weeks.find(x => x.el === hovEl); if (c) showPreview(hovEl, c.name); } }, true);
  async function showPreview(td, name) {
    if (!exists(name)) return;
    hidePreview();
    const box = document.createElement("div"); box.className = "oscal-preview popover";
    const h = document.createElement("div"); h.className = "oscal-preview-title"; h.textContent = bn(name);
    const body = document.createElement("div"); body.className = "oscal-preview-body";
    box.append(h, body);
    const me = hov = { el: td, box, name, chars: 0, hideT: 0 };
    let text = "";
    try { text = await inv("read_note", { name }); } catch (_) { text = ""; }
    if (hov !== me) return;
    text = String(text).replace(/^---\r?\n[\s\S]*?\r?\n---\s*(\r?\n|$)/, "");
    body.textContent = text.length > 4000 ? text.slice(0, 4000) + "…" : text;   // textContent only: a note never becomes markup here
    document.body.appendChild(box);
    /* beside the calendar pane (left of it, level with the day); no room there: under the day (above if it does
       not fit), as the app's popovers are placed */
    const r = td.getBoundingClientRect(), bw = Math.min(360, innerWidth - 16);
    const pane = document.getElementById("rpane-cal"), pl = pane ? pane.getBoundingClientRect().left : r.left;
    box.style.width = bw + "px";
    let x = pl - bw - 8, y = r.top;
    if (x < 8) {
      x = Math.max(8, Math.min(r.left, innerWidth - bw - 8)); y = r.bottom + 6;
      if (y + box.offsetHeight > innerHeight - 8 && r.top - 6 - box.offsetHeight >= 8) y = r.top - 6 - box.offsetHeight;
    }
    box.style.left = Math.round(x) + "px";
    box.style.top = Math.round(Math.max(8, Math.min(y, innerHeight - box.offsetHeight - 8))) + "px";
    me.chars = body.textContent.length;
    ut();
  }
  function hidePreview() { if (hov) { if (hov.hideT) clearTimeout(hov.hideT); hov.box.remove(); hov = null; ut(); } }

  /* ---- settings pane (Settings > Core plugins > Calendar, pane core-calendar) ---- */
  function menuFor(anchor, opts, cur, pick) {
    if (typeof closeMenu === "function") closeMenu();
    const m = document.createElement("div"); m.className = "ctxmenu"; m.dataset.mt = "calsp";
    for (const [v, label] of opts) {
      const d = document.createElement("div"); d.textContent = label;
      if (v === cur) d.className = "oscal-cur";
      d.onmousedown = ev => ev.stopPropagation();
      d.onclick = ev => { ev.stopPropagation(); closeMenu(); pick(v); };
      m.appendChild(d);
    }
    const b = anchor.getBoundingClientRect();
    placeMenu(m, Math.round(b.left), Math.round(b.bottom + 2));
  }
  function buildSettings(pg, h) {   // h = settings.js helpers { el, row, toggle, rebuild }
    sd.reb = performance.now();
    /* #574: the settings panes' own section grammar (settings.js buildExcalOptions, agent.js section()): a .ssec
       heading on the page, then one .scard per section holding only .srow rows. The headings used to sit INSIDE a
       single card (flush with its edge, styled by a private .oscal-sh), which no other pane does. */
    let c = null, n = 0, back = null;   // back: the rebuilt twin of the field keep() saw focused
    const k = kept && performance.now() - kept.t < 1000 ? kept : null; kept = null;
    const r = (label, desc, ctl) => { n++; return h.row(c, label, desc, [ctl]); };
    const head = t => { pg.appendChild(h.el("div", "ssec", t)); c = h.el("div", "scard"); pg.appendChild(c); };
    const text = (ctl, val, ph, onv) => {
      const f = h.el("input", "sctl text live");
      f.type = "text"; f.spellcheck = false; f.autocomplete = "off"; f.placeholder = ph; f.value = val; f.dataset.calsp = ctl;
      f.style.cssText = "width:220px;color:var(--text-chrome);background:var(--bg-surface)";
      f.onmousedown = ev => ev.stopPropagation();
      f.onkeydown = ev => { sd.fld++; if (ev.key === "Escape") { f.blur(); return; } ev.stopPropagation(); if (ev.key === "Enter") f.blur(); };
      /* commit 300 ms after the last key (or on blur/Enter), not per key: each commit repaints the grid, drops the
         cell cache and saves, which per keystroke lagged typing (cal8: "Templates/Week" read back "Template").
         A commit never rebuilds this pane and never moves the focus (render() only refocuses inside the grid). */
      let tm = 0;
      const commit = () => { if (!tm) return; clearTimeout(tm); tm = 0; sd.commit = performance.now(); onv(f.value); ut(); };
      f.oninput = () => { clearTimeout(tm); tm = setTimeout(() => { tm = -1; commit(); }, 300); };
      f.onblur = commit;
      /* a rebuild while typing (a toggle / dropdown / core-plugin act / language switch re-renders the pane) keeps the
         typed text even before it is committed: the old field's pending commit still runs with its own text */
      if (k && k.ctl === ctl) { f.value = k.v; back = f; }
      return f;
    };
    const tog = (ctl, key) => { const t = h.toggle(!!cfg[key], () => { set({ [key]: !cfg[key] }); h.rebuild(); }); t.dataset.calsp = ctl; return t; };
    const drop = (ctl, opts, cur, pick) => {
      const d = h.el("div", "sctl dropdown live", (opts.find(o => o[0] === cur) || opts[0])[1]);
      d.dataset.calsp = ctl; d.dataset.val = String(cur); d.tabIndex = 0; d.style.width = "220px";
      d.setAttribute("role", "button"); d.setAttribute("aria-haspopup", "listbox");
      const open = ev => { ev.preventDefault(); ev.stopPropagation(); menuFor(d, opts, cur, v => { pick(v); h.rebuild(); }); };
      d.onmousedown = ev => ev.stopPropagation(); d.onclick = open;
      d.onkeydown = ev => { if (ev.key === "Enter" || ev.key === " ") open(ev); };
      return d;
    };
    const dayL = i => tk("cal-day-" + DAYS[i], DAYS[i][0].toUpperCase() + DAYS[i].slice(1));
    const lw = M ? M().localeData().firstDayOfWeek() : 0;
    head(tk("cal-sh-general", "General"));   // #574: sentence case like every other .ssec
    r(tk("cal-set-wpd", "Words per dot"), tk("cal-set-wpd-desc", "How many words should be represented by a single dot?"),
      text("wpd", own(cfg, "wordsPerDot") && cfg.wordsPerDot !== DEF.wordsPerDot ? String(cfg.wordsPerDot) : String(DEF.wordsPerDot), String(DEF.wordsPerDot), v => {
        const t = v.trim(), x = Number(t);
        set({ wordsPerDot: t !== "" && isFinite(x) ? x : undefined });
      }));
    r(tk("cal-set-ws", "Start week on"), tk("cal-set-ws-desc", "Choose the first day of the week. Locale default uses your language's first day of the week."),
      drop("ws", [[-1, tk("cal-ws-locale", "Locale default (" + dayL(lw) + ")", { name: dayL(lw) })]].concat(DAYS.map((_, i) => [i, dayL(i)])), cfg.weekStart, v => set({ weekStart: v })));
    r(tk("cal-set-conf", "Confirm before creating new note"), tk("cal-set-conf-desc", "Show a confirmation modal before creating a new note"), tog("conf", "shouldConfirmBeforeCreate"));
    r(tk("cal-set-wn", "Show week number"), tk("cal-set-wn-desc", "Enable this to add a column with the week number"), tog("wn", "showWeeklyNote"));
    if (cfg.showWeeklyNote) {
      head(tk("cal-sh-weekly", "Weekly notes"));
      r(tk("cal-set-wfmt", "Weekly note format"), tk("cal-set-wfmt-desc", "Date format of weekly note names, e.g. gggg-[W]ww (week-based year and week number)."),
        text("wfmt", cfg.weeklyNoteFormat, WFMT, v => set({ weeklyNoteFormat: v })));
      r(tk("cal-set-wtpl", "Weekly note template"), tk("cal-set-wtpl-desc", "Choose the file you want to use as the template for your weekly notes"),
        text("wtpl", cfg.weeklyNoteTemplate, tk("cal-ph-tpl", "Example: folder/note"), v => set({ weeklyNoteTemplate: v })));
      r(tk("cal-set-wdir", "Weekly note folder"), tk("cal-set-wdir-desc", "New weekly notes will be placed here"),
        text("wdir", cfg.weeklyNoteFolder, tk("cal-ph-dir", "Example: folder 1/folder 2"), v => set({ weeklyNoteFolder: v })));
    }
    head(tk("cal-sh-advanced", "Advanced"));
    const sys = (navigator.language || "en").toLowerCase();
    const locs = [["system-default", tk("cal-loc-system", "Same as system (" + sys + ")", { lang: sys })]].concat((M && M.locales ? M.locales() : ["en"]).map(l => [l, l]));
    r(tk("cal-set-loc", "Override locale"), tk("cal-set-loc-desc", "Set this if you want to use a locale different from the default"),
      drop("loc", locs, cfg.localeOverride, v => set({ localeOverride: v })));
    /* #574: credit to the original. An a.ext never navigates the webview: main.js's capture-phase gate (S1) swallows
       the click and hands the href to open_external, which re-checks the scheme in Rust and opens the system
       browser. Nothing remote is loaded here; the name and the licence are Fluent variables (kept in every locale).
       The credit sentence itself is the link text: the href keeps the attribution, but no rendered string spells the
       upstream URL (its repo name names the stock app, which the noobsidian gate forbids on screen). */
    const cr = h.el("div", "sdesc oscal-credit");
    const a = h.el("a", "ext slink", tk("cal-credit", "Inspired by the Calendar plugin by Liam Cain (MIT License).", { author: "Liam Cain", license: "MIT License" }));
    a.href = CREDIT_URL; a.rel = "noopener noreferrer";
    cr.appendChild(a); pg.appendChild(cr);
    if (back) { try { back.focus({ preventScroll: true }); back.setSelectionRange(k.s, k.e); } catch (_) {} }
    return n;
  }
  function keep() {   // settings.js calls this just before it empties the Calendar pane
    const a = document.activeElement;
    kept = a && a.tagName === "INPUT" && a.dataset.calsp && a.closest("#spage") ?
      { ctl: a.dataset.calsp, v: a.value, s: a.selectionStart, e: a.selectionEnd, t: performance.now() } : null;
  }
  /*#census-fn*/
  function settingsTok() {
    let t = "";
    const ctr = d => { const b = d.getBoundingClientRect(); return Math.round(b.left + b.width / 2) + "," + Math.round(b.top + b.height / 2); };
    for (const d of document.querySelectorAll("#spage [data-calsp]")) {
      const k = d.dataset.calsp;
      const v = d.tagName === "INPUT" ? d.value : d.classList.contains("toggle") ? (d.classList.contains("on") ? 1 : 0) : d.dataset.val;
      t += " [calsp=" + k + ":" + ctr(d) + "," + String(v).replace(/[\]|]/g, "") + "]";
    }
    if (t) {
      const now = performance.now(), ago = s => s ? String(Math.round(now - s)) : "-";
      t += " [calsf:act=" + sdDesc(document.activeElement) + "|win=" + (document.hasFocus() ? 1 : 0) + "|app=" + sd.app + "|fld=" + sd.fld +
        "|down=" + sd.down + "|save=" + ago(sd.save) + "|paint=" + ago(sd.paint) + "|reb=" + ago(sd.reb) + "|commit=" + ago(sd.commit) + "]";
    }
    return t;
  }

  /* ---- census (test / dev probe only; census.js) ---- */
  /*#census-fn*/
  function tok() {
    const esc = s => String(s).replace(/[[\]|@,:]/g, "_");
    const ctr = e => { const b = e.getBoundingClientRect(); return Math.round(b.left + b.width / 2) + "," + Math.round(b.top + b.height / 2); };
    let cmd = 0;
    try { if (on()) cmd = CMDS.filter(c => c.id.startsWith("calendar-core:") && !(c.coreOff && c.coreOff())).length; } catch (_) {}
    const rib = !!(btn && btn.getClientRects().length), view = on() && visible() && cells.length ? 1 : 0;
    const p = on() ? periodic(activeName()) : null;
    let t = " [cal:on=" + (on() ? 1 : 0) + "|view=" + view + "|cmd=" + cmd + "|rib=" + (rib ? 1 : 0) +
      "|ym=" + (shown ? shown.format("YYYY-MM") : "-") + "|ws=" + cfg.weekStart + "|wn=" + (cfg.showWeeklyNote ? 1 : 0) +
      "|wpd=" + cfg.wordsPerDot + "|conf=" + (cfg.shouldConfirmBeforeCreate ? 1 : 0) + "|act=" + (p ? esc(bn(activeName())) : "-") + "]";
    if (rib) t += " [ribbon:calendar@" + ctr(btn) + "]";
    if (view) {
      const pane = document.getElementById("rpane-cal");
      const ti = pane.querySelector(".oscal-title"), hd = [...pane.querySelectorAll("thead th")].map(e => e.textContent);
      t += " [caltitle:" + (ti ? ti.textContent : "") + "] [calhd:" + hd.join("|") + "]";
      for (const k of ["prev", "today", "next"]) { const b = pane.querySelector('[data-calf="' + k + '"]'); if (b) t += " [cal" + k + ":" + ctr(b) + "]"; }
      const fl = (el, extra) => { let f = ""; if (el.classList.contains("today")) f += "t"; if (el.classList.contains("active")) f += "a"; if (el.classList.contains("has-note")) f += "n"; if (extra) f += extra; return f || "-"; };
      for (const c of cells) {
        const e = c.el, j = e.classList.contains("adjacent-month") ? "j" : "", w = e.classList.contains("weekend") ? "w" : "";
        t += " [cald=" + c.ds + ":" + ctr(e) + "," + e.querySelectorAll(".oscal-dot.filled").length + "," + e.querySelectorAll(".oscal-dot.task").length + "," + fl(e, j + w) + "," + c.row + "]";
        const f = info.get(c.name);
        if (f && f.tags.length && exists(c.name)) t += " [caltags=" + c.ds + ":" + f.tags.map(esc).join(" ") + "]";
      }
      for (const w of weeks) {
        const e = w.el;
        t += " [calw=" + w.row + ":" + ctr(e) + "," + e.querySelectorAll(".oscal-dot.filled").length + "," + e.querySelectorAll(".oscal-dot.task").length + "," + fl(e, "") + "," + w.wk + "," + esc(bn(w.name)) + "]";
      }
      const a = document.activeElement, f = a && pane.contains(a) ? a.dataset.calf || "-" : "-";
      t += " [calfocus:" + f + "]";
    }
    if (hov) t += " [calhov:" + esc(bn(hov.name)) + "|" + hov.chars + "]";
    if (modal) t += " [modal:calnew] [calnew:" + String(modal.heading).replace(/[[\]|]/g, "_") + "|" + String(modal.text).replace(/[[\]|]/g, "_") + "] [calnewc:" + ctr(modal.yes) + "] [calnewx:" + ctr(modal.no) + "]";
    return t;
  }

  if (ip && ip.plugins) { ip.plugins.calendar = plugin; }
  CAL = Object.freeze({ plugin, boot, on, community, openView, openThisWeek, reveal, render, touched, buildSettings, keep, settingsTok, tok,
    cfg: () => Object.assign({}, cfg), set, facts, isModal: () => !!modal });
}
