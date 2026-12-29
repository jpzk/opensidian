// SPDX-License-Identifier: GPL-3.0-or-later
/* goal tpl-ui + tpl-parity: the Templater core plugin — the community Templater 2.26.0 UI (its commands, picker,
   prompt / suggester modals, notices, cursor jumps, new-file trigger, settings tab and data.json keys) as a core
   plugin, minus custom JS (user scripts, system commands, startup templates). Templates use the Templater syntax
   (<% %>, <%* %>, tp.*) rendered by our own interpreter in Rust (src-tauri/src/tpl, commands in
   src-tauri/src/tplcmd.rs) plus stock core Templates' tokens ({{title}} {{date}} {{time}} {{date:FMT}} {{time:FMT}}).
   Compatible with the Templater plugin by SilentVoid13 (independent implementation): written from Templater's public
   documentation and black-box behaviour (harness recon/templater-ui/PARITY.md); no Templater source code is used.
   No eval anywhere: the template language is interpreted in Rust.
   - On / off: app.internalPlugins.plugins.templates, the vault's core-plugins.json "templates" (no key = ON: a fresh vault starts with it on; an explicit false = OFF). While
     the community Templater is enabled in the vault this plugin stays OFF (no commands, ribbon, trigger, highlighting)
     and its settings tab says so: Templater owns <% %> there.
   - Options: <vault>/.obsidian/templater.json, Templater 2.26.0's data.json keys (templates_folder,
     trigger_on_file_creation_mode, auto_jump_to_cursor, jump_to_cursor_after_file_name, syntax_highlighting(_mobile),
     folder_templates, file_templates, enabled_templates_hotkeys, ignore_folders_on_creation), validated by
     settings_model (settings.rs). Core tokens' formats stay in templates.json (dateFormat, timeFormat).
     instance.options is the live object (plugins such as Kanban read instance.options.folder).
   - The trigger ("Trigger Templater on new file creation"): OFF by default, armed only through its confirm modal ("I
     understand the risks"), stored OUTSIDE the vault (app store, ls_set "<vault id>-templates"; Templater keeps it
     device-only in localStorage), so a vault that arrives by sync cannot switch it on. It fires only for notes this
     app created through a user action (main.js tplCreated call sites), never for files the watcher, a sync client or
     git brought in. Startup templates, user scripts and system commands are shown as "not supported".
   - A render either yields the WHOLE output or nothing: an error, a refused construct (construct + line + class), a
     limit or a required prompt that was cancelled shows a "Templater error" notice and inserts / creates nothing. A
     plain cancelled prompt / suggester yields null, as Templater does. File operations (tp.file.rename / move /
     create_new) are listed in ONE confirmation dialog and applied only after "Apply" (tpl_apply_ops: vault-confined,
     never overwrites).
   - Output goes into the editor as TEXT (CodeMirror transaction / note file), never as HTML.
   Names, labels and template text only reach the DOM through textContent.
   Loaded BEFORE main.js: main.js globals (inv, state, fg, curOf, Ed, say, errStr, flushSave, createNote, writeNote,
   afterWrite, applyRename, mkTab, loadActive, refreshTree, notesCache, groups, edInsertable, fuzzy, fuzzySpans,
   updateTitle, noticeT, I18N, CMs) are read at call time only.
   Census: [tpl:on=|trig=|ft=|rt=|mode=|aj=|live=|last=|n=|cur=|ops=|why=|folder=] [modal:tpl<kind>] [tplm:...] */
var TPL = null;
{
  const host = window.__osPluginHost, ip = host && host.app && host.app.internalPlugins;
  const tk = (id, en, a) => (typeof I18N !== "undefined" && I18N.tk ? I18N.tk(id, en, a) : en);
  const ut = () => { if (typeof updateTitle === "function" && typeof state !== "undefined" && state) updateTitle(); };
  const own = (o, k) => Object.prototype.hasOwnProperty.call(o, k);
  const DEF = Object.freeze({ folder: "", dateFormat: "", timeFormat: "" });   // templates.json (core tokens)
  /* templater.json = Templater 2.26.0 data.json defaults (the keys we support) */
  const TDEF = Object.freeze({ templates_folder: "", trigger_on_file_creation_mode: "none", auto_jump_to_cursor: false, jump_to_cursor_after_file_name: false,
    syntax_highlighting: true, syntax_highlighting_mobile: false, folder_templates: [], file_templates: [], enabled_templates_hotkeys: [], ignore_folders_on_creation: [] });
  const ROWS = 200;
  const TEMPLATER_ID = "templater-obsidian";
  const MAX_ROUNDS = 21;   // the engine allows 20 prompts per render; one more round returns the result
  const file = {};         // templates.json as last read / written
  const tfile = {};        // templater.json as last read / written
  const options = {};      // instance.options (live)
  let rec = { trigger: false };   // app-side trigger record (see header)
  let vid = null, gen = 0, onGen = 0, cfgGen = 0, wq = Promise.resolve(), cq = Promise.resolve();
  let modal = null;        // the open dialog: { kind, bg, done, ... }
  let uid = 0;             // element ids for aria wiring
  let sub = "";            // the settings sub-page shown: "" | hotkeys | excluded | folder | regex
  const st = { last: "-", n: 0, cursor: -1, ops: "", why: "-" };   // census
  let pendingCursor = null;   // a trigger-rendered note's caret, placed when that note is the active tab

  const vinv = (f, patch) => inv("settings_model", { vcfg: patch === undefined ? { file: f } : { file: f, patch } });
  const plugin = {
    id: "templates",
    enabled: false,
    _loaded: false,
    instance: { id: "templates", name: "Templater", description: "Create and use templates.", defaultOn: true, options },
    async load() { this._loaded = true; sync(); },
    async unload() { this._loaded = false; sync(); },
    async enable() { return setOn(true); },
    async disable() { return setOn(false); },
    async toggle(on) { return setOn(!!on); },
  };
  /* the community Templater is running in this vault: it owns <% %> here and this core plugin stays off */
  function templaterLive() {
    try { const p = host && host.app && host.app.plugins; return !!(p && ((typeof p.getPlugin === "function" && p.getPlugin(TEMPLATER_ID)) || (p.enabledPlugins && p.enabledPlugins.has && p.enabledPlugins.has(TEMPLATER_ID)))); } catch (_) { return false; }
  }
  const on = () => !!(plugin.enabled && plugin._loaded) && !templaterLive();
  /* PARITY 2.1: ONE ribbon icon, tooltip / aria-label "Templater", the "<%" glyph, last in the ribbon; a click opens
     the insert template picker (with or without an editor) */
  let rib = null;
  function syncRib() {
    const rb = document.getElementById("ribbon");
    if (!rb) return;
    if (!rib) {
      rib = document.createElement("button");
      rib.id = "tplribbonbtn"; rib.type = "button";
      rib.innerHTML = '<svg class="templater-icon" viewBox="0 0 100 100" fill="currentColor" aria-hidden="true"><path d="M30 18 4 50l26 32 6-6-21-26 21-26z"/><circle cx="54" cy="30" r="8"/><circle cx="86" cy="70" r="8"/><path d="M90 22 50 82l-7-5 40-60z"/></svg>';   // BESPOKE glyph (not Lucide): the Templater plugin mark, 100-grid
      rib.addEventListener("click", () => { insertTemplate().catch(e => console.error("[templater] ribbon:", e)); });
    }
    const label = tk("tpl-ribbon", "Templater");
    rib.title = label; rib.setAttribute("aria-label", label);
    rib.hidden = !on();
    if (rb.lastElementChild !== rib) rb.appendChild(rib);
  }
  function sync() { if (ip && ip.config) ip.config.templates = !!plugin.enabled; if (!on()) close(null); syncRib(); hlSync(); ut(); }
  async function setOn(v) {
    plugin.enabled = !!v; sync();
    if (!plugin._loaded) await plugin.load();
    if (typeof state === "undefined" || !state) return;
    onGen++;
    cq = cq.then(() => vinv("core-plugins", { templates: !!v })).catch(e => say(tk("tpl-name", "Templater") + ": " + errStr(e), "templates"));
    await cq;
  }
  const syncOpts = () => {
    for (const k of ["dateFormat", "timeFormat"]) { if (own(file, k)) options[k] = file[k]; else delete options[k]; }
    options.folder = folder();
  };
  /* templates.json: the core tokens' formats (and the pre-parity folder key, read as a fallback) */
  const cfg = Object.freeze({
    get: k => (own(file, k) && file[k] != null ? file[k] : DEF[k]),
    set(patch) {
      const p = {};
      for (const k of Object.keys(patch || {})) if (own(DEF, k)) p[k] = String(patch[k] == null ? "" : patch[k]);
      if (!Object.keys(p).length) return wq;
      cfgGen++;
      Object.assign(file, p); syncOpts(); ut();
      wq = wq.then(() => vinv("templates", p)).then(v => {
        if (v && typeof v === "object") { for (const k of Object.keys(file)) delete file[k]; Object.assign(file, v); syncOpts(); ut(); }
      }, e => {
        say(tk("tpl-err-settings", "Templater settings not saved: { $error }", { error: errStr(e) }), "templates");
        return vinv("templates").then(v => { for (const k of Object.keys(file)) delete file[k]; if (v && typeof v === "object") Object.assign(file, v); syncOpts(); ut(); }, () => {});
      });
      return wq;
    },
  });
  /* templater.json: Templater's own keys, typed back to their shape on read (a hand-edited file cannot inject) */
  const str = (v, n) => String(v == null ? "" : v).slice(0, n || 1024);
  function tclean(k, v) {
    const d = TDEF[k];
    if (typeof d === "boolean") return typeof v === "boolean" ? v : d;
    if (k === "trigger_on_file_creation_mode") return ["none", "folder", "regex"].includes(v) ? v : d;
    if (k === "templates_folder") return typeof v === "string" ? str(v) : d;
    const a = Array.isArray(v) ? v.slice(0, ROWS) : [];
    if (k === "folder_templates") return a.filter(x => x && typeof x === "object").map(x => ({ folder: str(x.folder), template: str(x.template) }));
    if (k === "file_templates") return a.filter(x => x && typeof x === "object").map(x => ({ regex: str(x.regex), template: str(x.template) }));
    return a.filter(x => typeof x === "string").map(x => str(x));
  }
  const tget = k => tclean(k, own(tfile, k) ? tfile[k] : TDEF[k]);
  const folder = () => String(own(tfile, "templates_folder") ? tget("templates_folder") : (cfg.get("folder") || "")).trim().replace(/^\/+|\/+$/g, "");
  function tset(patch) {
    const p = {};
    for (const k of Object.keys(patch || {})) if (own(TDEF, k)) p[k] = tclean(k, patch[k]);
    if (!Object.keys(p).length) return wq;
    // Templater writes its whole default key set with the first change: so do we (data_version 2)
    const full = Object.keys(tfile).length ? Object.assign({}, p) : Object.assign(JSON.parse(JSON.stringify(TDEF)), { data_version: 2 }, p);
    cfgGen++;
    Object.assign(tfile, full); syncOpts(); hlSync(); ut();
    wq = wq.then(() => vinv("templater", full)).then(v => {
      if (v && typeof v === "object") { for (const k of Object.keys(tfile)) delete tfile[k]; Object.assign(tfile, v); syncOpts(); hlSync(); ut(); }
    }, e => {
      say(tk("tpl-err-settings", "Templater settings not saved: { $error }", { error: errStr(e) }), "templates");
      return vinv("templater").then(v => { for (const k of Object.keys(tfile)) delete tfile[k]; if (v && typeof v === "object") Object.assign(tfile, v); syncOpts(); hlSync(); ut(); }, () => {});
    });
    return wq;
  }
  Object.defineProperty(plugin, "cfg", { value: cfg, enumerable: false });

  /* the app-side record: {trigger}, typed back to its shape (a hand-edited store cannot inject) */
  const cleanRec = r => ({ trigger: !!(r && r.trigger === true) });
  async function saveRec() {
    if (!vid) { try { vid = await inv("vault_id", { mint: true }); } catch (_) { vid = null; } }
    if (!vid) { say(tk("tpl-err-store", "Templater: this setting could not be stored"), "templates"); return; }
    try { await inv("ls_set", { key: vid + "-templates", value: rec }); } catch (e) { say(tk("tpl-err-store", "Templater: this setting could not be stored") + " (" + errStr(e) + ")", "templates"); }
  }
  function setRec(patch) { rec = cleanRec(Object.assign({}, rec, patch)); ut(); return saveRec(); }

  async function boot() {   // enterVault: core-plugins.json decides on/off, templates.json + templater.json the options, the app store the trigger
    const g = ++gen, g0 = onGen, c0 = cfgGen;
    vid = null; rec = cleanRec(null); pendingCursor = null; sub = "";
    const [core, tj, tr] = await Promise.all([vinv("core-plugins").catch(() => ({})), vinv("templates").catch(() => ({})), vinv("templater").catch(() => ({}))]);
    try { vid = await inv("vault_id", { mint: false }); } catch (_) { vid = null; }
    let r = null;
    if (vid) { try { r = await inv("ls_get", { key: vid + "-templates" }); } catch (_) { r = null; } }
    if (g !== gen) return;
    rec = cleanRec(r);
    if (cfgGen === c0) {
      for (const k of Object.keys(file)) delete file[k]; if (tj && typeof tj === "object") Object.assign(file, tj);
      for (const k of Object.keys(tfile)) delete tfile[k]; if (tr && typeof tr === "object") Object.assign(tfile, tr);
      syncOpts();
    }
    const c = core && typeof core === "object" ? core.templates : undefined;
    if (onGen === g0) plugin.enabled = typeof c === "boolean" ? c : true;   // goal dfon: no key = ON, an explicit false = OFF
    await plugin.load();
    regHotkeys();
    sync();
  }

  /* ---- PARITY 4.7 / 6.1 / 6.2: ONE notice family. Bold "Templater error" + ":" then one line per entry (stock's
     notice look, TOP right under the title bar like every stock notice, 13px, about 6 s). The detail stock sends to the console goes to the console here too. ---- */
  const L_PARSE = () => [tk("tpl-err-parse", "Template parsing error, aborting."), tk("tpl-err-console", "Check console for more information")];
  function terr(kind, lines, why, detail) {
    st.last = kind; st.why = why || "-";
    if (detail) console.error("[templater]", detail);
    const head = tk("tpl-err-head", "Templater error");
    say(head + ": " + lines.join(" / "), "templates");   // the flat text: census [notice:]
    const b = document.getElementById("notice");
    if (b) {
      const m = document.createElement("div"); m.className = "notice-message";
      const s = document.createElement("b"); s.textContent = head;
      m.append(s, document.createTextNode(":"));
      for (const l of lines) m.append(document.createElement("br"), document.createTextNode(l));
      b.replaceChildren(m); b.classList.add("ostpl-n");
    }
    try { clearTimeout(noticeT); noticeT = setTimeout(() => { const n = document.getElementById("notice"); if (n) n.hidden = true; }, 6000); } catch (_) {}
    ut();
  }
  const noEditor = () => terr("noeditor", [tk("tpl-err-noeditor", "Active editor is null, can't overwrite content")]);

  /* ---- dialogs: picker, prompt, suggester, multi suggester, ops confirmation, trigger confirm, row editors.
     One at a time; Escape / outside click = cancel (null) ---- */
  function close(v) {
    if (!modal) return;
    const m = modal; modal = null;
    document.removeEventListener("keydown", m.key, true);
    m.bg.remove();
    // PR #620 review: give focus back to where it was before the dialog opened
    try { if (m.prev && m.prev.isConnected && typeof m.prev.focus === "function") m.prev.focus(); } catch (_) {}
    m.done(v); ut();
  }
  /* PR #620 review: Tab / Shift+Tab cycle inside the open dialog */
  function trapTab(card, ev) {
    if (ev.key !== "Tab") return false;
    const f = [...card.querySelectorAll("input, textarea, button, select, [tabindex]:not([tabindex='-1'])")].filter(e => !e.disabled && e.offsetParent !== null);
    ev.preventDefault(); ev.stopPropagation();
    if (!f.length) return true;
    const i = f.indexOf(document.activeElement);
    const n = i < 0 ? 0 : (i + (ev.shiftKey ? f.length - 1 : 1)) % f.length;
    f[n].focus();
    return true;
  }
  /* a stock .modal (title, x close button) or a stock suggest .prompt (no title), inside a dimmed container */
  function shell(kind, title, cls, prompt) {
    close(null);
    const bg = document.createElement("div"); bg.className = "ostpl-bg modal-container mod-dim" + (prompt ? "" : " ostpl-center") + (cls ? " " + cls : "");
    const card = document.createElement("div"); card.className = prompt ? "ostpl-modal ostpl-prompt prompt" : "ostpl-modal modal";
    card.setAttribute("role", "dialog"); card.setAttribute("aria-modal", "true"); card.dataset.tpl = kind;
    if (!prompt) {
      const x = document.createElement("div"); x.className = "modal-close-button ostpl-x"; x.setAttribute("role", "button"); x.tabIndex = 0;
      x.setAttribute("aria-label", tk("tpl-close", "Close")); x.textContent = "×";
      x.addEventListener("click", () => close(null));
      card.appendChild(x);
    }
    if (title) { const h = document.createElement("div"); h.className = "modal-title"; h.id = "ostpl-t" + (++uid); h.textContent = title; card.appendChild(h); card.setAttribute("aria-labelledby", h.id); }
    bg.appendChild(card);
    bg.addEventListener("mousedown", ev => { if (ev.target === bg) { ev.preventDefault(); close(null); } });
    return { bg, card };
  }
  function openDlg(kind, bg, key0, extra) {
    return new Promise(res => {
      const card = bg.firstElementChild;
      const key = ev => { if (!trapTab(card, ev)) key0(ev); };
      // census title falls back to the rendered .modal-title (trigger / ops / import dialogs pass none)
      const ht = card.querySelector(".modal-title");
      modal = Object.assign({ kind, bg, key, done: res, prev: document.activeElement, title: ht ? ht.textContent : "" }, extra || {});
      document.addEventListener("keydown", key, true);
      document.body.appendChild(bg);
      ut();
    });
  }
  const btn = (cls, txt, fn) => { const b = document.createElement("button"); b.type = "button"; b.className = cls; b.textContent = txt; b.addEventListener("click", fn); return b; };
  const label = p => String(p).replace(/\.md$/i, "");
  const stop = ev => { ev.preventDefault(); ev.stopPropagation(); };
  const NO_RESULTS = () => tk("tpl-no-results", "No results found.");

  /* PARITY 3.1-3.3 / 4.4: a stock suggest prompt — input with a clear (x) button, results with the fuzzy matches in
     span.suggestion-highlight, first item selected, "No results found."; limit = shown after filtering. Returns the
     picked value or null. */
  function suggest(kind, cls, placeholder, items, limit) {
    const { bg, card } = shell(kind, null, cls, true);
    const ic = document.createElement("div"); ic.className = "prompt-input-container";
    const inp = document.createElement("input"); inp.type = "text"; inp.className = "ostpl-input prompt-input"; inp.placeholder = placeholder || ""; inp.spellcheck = false; inp.autocomplete = "off";
    const clr = document.createElement("div"); clr.className = "search-input-clear-button ostpl-clear"; clr.setAttribute("role", "button"); clr.setAttribute("aria-label", tk("tpl-clear", "Clear search")); clr.hidden = true;
    clr.addEventListener("mousedown", ev => { stop(ev); inp.value = ""; sel = 0; paint(); inp.focus(); });
    ic.append(inp, clr);
    const list = document.createElement("div"); list.className = "ostpl-list prompt-results";
    // PR #620 review: listbox semantics for assistive technology
    const lid = "ostpl-l" + (++uid);
    list.id = lid; list.setAttribute("role", "listbox");
    inp.setAttribute("role", "combobox"); inp.setAttribute("aria-expanded", "true"); inp.setAttribute("aria-controls", lid); inp.setAttribute("aria-autocomplete", "list");
    inp.setAttribute("aria-label", placeholder || "");
    card.append(ic, list);
    let shown = [], sel = 0;
    const cap = limit > 0 ? limit : 2000;
    const paint = () => {
      const q = inp.value.trim();
      clr.hidden = !inp.value;
      shown = items.map((it, i) => [q ? fuzzy(q, it.label) : 0, i]).filter(([s]) => s >= 0).sort((a, b) => a[0] - b[0] || a[1] - b[1]).map(([, i]) => i).slice(0, cap);
      if (sel >= shown.length) sel = Math.max(0, shown.length - 1);
      list.replaceChildren(); inp.removeAttribute("aria-activedescendant");
      shown.forEach((i, j) => {
        const d = document.createElement("div"); d.className = "ostpl-item suggestion-item mod-complex" + (j === sel ? " is-selected" : "");
        const c = document.createElement("div"); c.className = "suggestion-content";
        const t = document.createElement("div"); t.className = "suggestion-title";
        if (q && typeof fuzzyLabel === "function") fuzzyLabel(t, q, items[i].label); else t.textContent = items[i].label;
        c.appendChild(t); d.appendChild(c);
        d.id = lid + "-" + j; d.setAttribute("role", "option"); d.setAttribute("aria-selected", String(j === sel));
        if (j === sel) inp.setAttribute("aria-activedescendant", d.id);
        d.addEventListener("mousemove", () => { if (sel !== j) { sel = j; paint(); } });
        d.addEventListener("mousedown", ev => { ev.preventDefault(); sel = j; choose(); });
        list.appendChild(d);
      });
      if (!shown.length) { const d = document.createElement("div"); d.className = "ostpl-empty suggestion-empty"; d.textContent = NO_RESULTS(); list.appendChild(d); }
      if (modal && modal.bg === bg) { modal.rows = shown.map(i => items[i].label); modal.sel = sel; ut(); }
      const e = list.children[sel]; if (e && e.scrollIntoView) e.scrollIntoView({ block: "nearest" });
    };
    const choose = () => { if (shown.length) close(items[shown[sel]].value); };
    const key = ev => {
      if (ev.key === "Escape") { stop(ev); close(null); }
      else if (ev.key === "Enter") { stop(ev); choose(); }
      else if (ev.key === "ArrowDown" || ev.key === "ArrowUp") { stop(ev); if (shown.length) { sel = (sel + (ev.key === "ArrowDown" ? 1 : shown.length - 1)) % shown.length; paint(); } }
    };
    inp.addEventListener("input", () => { sel = 0; paint(); });
    const p = openDlg(kind, bg, key, { title: placeholder || "", rows: [], sel: 0 });
    paint(); inp.focus();
    return p;
  }
  /* PARITY 4.6: the multi suggester — a .modal titled with the placeholder, chosen items as rows above an input with
     its suggestion list, Enter adds the highlighted item, "Save" returns them all, "Cancel" = cancelled. Escape in
     the input does not close it (stock). */
  function multiSuggest(title, items, limit) {
    const { bg, card } = shell("multi", title || "", "templater-multisuggester-modal", false);
    const rows = document.createElement("div"); rows.className = "ostpl-chips templater-multisuggester-rows";
    const inp = document.createElement("input"); inp.type = "text"; inp.className = "ostpl-input templater-multisuggester-input"; inp.spellcheck = false; inp.autocomplete = "off";
    inp.setAttribute("aria-label", title || "");
    const list = document.createElement("div"); list.className = "ostpl-list suggestion-container prompt-results";
    const lid = "ostpl-l" + (++uid); list.id = lid; list.setAttribute("role", "listbox"); list.setAttribute("aria-multiselectable", "true");
    inp.setAttribute("role", "combobox"); inp.setAttribute("aria-controls", lid); inp.setAttribute("aria-expanded", "true");
    const picked = [];
    let shown = [], sel = 0;
    const cap = limit > 0 ? limit : 2000;
    const paintRows = () => {
      rows.replaceChildren();
      picked.forEach((i, j) => {
        const r = document.createElement("div"); r.className = "ostpl-chip setting-item"; r.textContent = items[i].label;
        const x = document.createElement("span"); x.className = "ostpl-chip-x"; x.setAttribute("role", "button"); x.setAttribute("aria-label", tk("tpl-remove", "Remove")); x.textContent = "×";
        x.addEventListener("mousedown", ev => { stop(ev); picked.splice(j, 1); paintRows(); paint(); });
        r.appendChild(x); rows.appendChild(r);
      });
    };
    const paint = () => {
      const q = inp.value.trim();
      shown = items.map((it, i) => [q ? fuzzy(q, it.label) : 0, i]).filter(([s]) => s >= 0).sort((a, b) => a[0] - b[0] || a[1] - b[1]).map(([, i]) => i).slice(0, cap);
      if (sel >= shown.length) sel = Math.max(0, shown.length - 1);
      list.replaceChildren();
      shown.forEach((i, j) => {
        const d = document.createElement("div"); d.className = "ostpl-item suggestion-item" + (j === sel ? " is-selected" : "");
        if (q && typeof fuzzyLabel === "function") fuzzyLabel(d, q, items[i].label); else d.textContent = items[i].label;
        d.id = lid + "-" + j; d.setAttribute("role", "option"); d.setAttribute("aria-selected", String(picked.includes(i)));
        d.addEventListener("mousedown", ev => { ev.preventDefault(); sel = j; add(); });
        list.appendChild(d);
      });
      if (!shown.length) { const d = document.createElement("div"); d.className = "ostpl-empty suggestion-empty"; d.textContent = NO_RESULTS(); list.appendChild(d); }
      if (modal && modal.bg === bg) { modal.rows = shown.map(i => items[i].label); modal.sel = sel; modal.picked = picked.slice(); ut(); }
    };
    const add = () => { if (!shown.length) return; picked.push(shown[sel]); inp.value = ""; sel = 0; paintRows(); paint(); inp.focus(); };
    const bs = document.createElement("div"); bs.className = "modal-button-container";
    bs.append(btn("mod-cta ostpl-done", tk("tpl-save", "Save"), () => close(picked.slice())), btn("ostpl-cancel", tk("tpl-cancel", "Cancel"), () => close(null)));
    card.append(rows, inp, list, bs);
    const key = ev => {
      if (ev.key === "Escape") { stop(ev); if (document.activeElement !== inp) close(null); }
      else if (ev.key === "Enter" && document.activeElement === inp) { stop(ev); add(); }
      else if ((ev.key === "ArrowDown" || ev.key === "ArrowUp") && document.activeElement === inp) { stop(ev); if (shown.length) { sel = (sel + (ev.key === "ArrowDown" ? 1 : shown.length - 1)) % shown.length; paint(); } }
    };
    inp.addEventListener("input", () => { sel = 0; paint(); });
    const p = openDlg("multi", bg, key, { title: title || "", rows: [], sel: 0, picked: [] });
    paint(); inp.focus();
    return p;
  }
  /* PARITY 4.1 / 4.2: tp.system.prompt — a .modal titled with the prompt text, input.templater-prompt-input
     ("Type text here", prefilled with the default, focused), ONE "Submit" button. Enter submits, in the multiline
     textarea too (Shift+Enter adds a line). Escape / outside click / x = cancelled (null). */
  function promptBox(text, def, multiline) {
    const { bg, card } = shell("prompt", text || "", "templater-prompt-modal", false);
    const c = document.createElement("div"); c.className = "modal-content";
    const inp = document.createElement(multiline ? "textarea" : "input");
    if (multiline) inp.rows = 2; else inp.type = "text";
    inp.className = "ostpl-input templater-prompt-input"; inp.placeholder = tk("tpl-ph-prompt", "Type text here"); inp.spellcheck = false; inp.value = def == null ? "" : String(def);
    inp.setAttribute("aria-label", text || "");
    c.appendChild(inp);
    const bs = document.createElement("div"); bs.className = "modal-button-container";
    bs.append(btn("mod-cta ostpl-ok", tk("tpl-submit", "Submit"), () => close(inp.value)));
    card.append(c, bs);
    const key = ev => {
      if (ev.key === "Escape") { stop(ev); close(null); }
      else if (ev.key === "Enter" && !ev.shiftKey && !ev.isComposing) { stop(ev); close(inp.value); }
    };
    const p = openDlg("prompt", bg, key, { title: text || "", input: inp });
    inp.focus(); if (inp.select) inp.select();
    return p;
  }
  /* ONE dialog listing every file operation with its paths; resolves true only on "Apply" (our safeguard: Templater
     performs these without asking) */
  function confirmOps(tpl, ops) {
    const { bg, card } = shell("ops", tk("tpl-ops-title", "Template { $name } wants to change files", { name: label(tpl) }));
    const p0 = document.createElement("div"); p0.className = "modal-content"; p0.textContent = tk("tpl-ops-text", "Nothing has been changed yet. Apply these file operations?");
    const ul = document.createElement("ul"); ul.className = "ostpl-ops";
    const lines = ops.map(o => o.op === "rename" ? tk("tpl-op-rename", "Rename { $from } to { $to }", { from: o.from, to: o.to })
      : o.op === "move" ? tk("tpl-op-move", "Move { $from } to { $to }", { from: o.from, to: o.to })
      : tk("tpl-op-create", "Create { $to }", { to: o.to }));
    for (const t of lines) { const li = document.createElement("li"); li.textContent = t; ul.appendChild(li); }
    const bs = document.createElement("div"); bs.className = "modal-button-container";
    const no = btn("ostpl-cancel", tk("tpl-cancel", "Cancel"), () => close(false)), yes = btn("mod-cta ostpl-apply", tk("tpl-apply", "Apply"), () => close(true));
    bs.append(no, yes); card.append(p0, ul, bs);
    const key = ev => {
      if (ev.key === "Escape") { stop(ev); close(false); }
      else if (ev.key === "Enter") { stop(ev); close(document.activeElement === yes); }
      else if (ev.key === "Tab") { stop(ev); (document.activeElement === yes ? no : yes).focus(); }
    };
    const p = openDlg("ops", bg, key, { lines });
    no.focus();   // the safe default: Enter on the opened dialog cancels
    return p.then(v => v === true);
  }

  /* ---- render loop: NeedInput -> dialog -> replay with one more answer; anything but "done" inserts nothing ---- */
  function nowTm() {
    const d = new Date();
    return { y: d.getFullYear(), mo: d.getMonth() + 1, d: d.getDate(), h: d.getHours(), mi: d.getMinutes(), s: d.getSeconds(), ms: d.getMilliseconds(), off: -d.getTimezoneOffset(), epoch_ms: d.getTime() };
  }
  /* a construct we do not run (clipboard, JS outside the sandbox, ...): Templater's parse-error notice, with the
     construct named on its second line instead of "check console" (the user cannot fix what is not named) */
  function refused(tpl, r) {
    const rs = (r.refusals || []).slice(0, 3).map(x => tk("tpl-refusal", "{ $construct } (line { $line }, { $class })", { construct: String(x.construct).slice(0, 80), line: String(x.line), class: String(x.class) }));
    const more = (r.refusals || []).length > 3 ? " …" : "";
    terr("refused", [tk("tpl-err-parse", "Template parsing error, aborting."), tk("tpl-err-unsupported", "Not supported in Opensidian: { $list }", { list: rs.join("; ") + more })],
      (r.refusals || []).slice(0, 3).map(x => String(x.class) + "@" + String(x.line)).join(","), label(tpl) + ": " + JSON.stringify(r.refusals || []));
  }
  async function render(tpl, target, content, selection, mode, active) {
    const tm = nowTm(), answers = [];   // the clock is pinned for the whole round trip: a replay sees the same "now"
    for (let i = 0; i < MAX_ROUNDS; i++) {
      let r;
      try { r = await inv("tpl_render", { req: { template: tpl, target, content, selection, active: active || null, tm, answers, mode } }); }
      catch (e) { terr("error", L_PARSE(), "-", label(tpl) + ": " + errStr(e)); return null; }
      if (!r || typeof r !== "object") { terr("error", L_PARSE(), "-", label(tpl) + ": no result"); return null; }
      if (r.kind === "done") return r;
      if (r.kind === "refused") { refused(tpl, r); return null; }
      if (r.kind === "error") {
        // PARITY 4.3 / 4.5: a required prompt / suggester that was cancelled throws "Cancelled prompt"
        if (/Cancelled prompt/.test(String(r.msg))) { terr("cancel", [tk("tpl-err-cancelled", "Cancelled prompt")], "cancel@" + (r.line || 0)); return null; }
        terr(r.limit ? "limit" : "error", L_PARSE(), (r.limit ? "limit@" : "error@") + (r.line || 0), label(tpl) + (r.line ? " line " + r.line : "") + ": " + String(r.msg));
        return null;
      }
      if (r.kind !== "need") { terr("error", L_PARSE(), "-", label(tpl) + ": " + String(r.kind)); return null; }
      let a;
      if (r.need === "prompt") {
        // PARITY 4.3: a plain cancel answers null (the template sees null, "Hello null!"); required ones throw
        const v = await promptBox(r.prompt, r.default, !!r.multiline);
        a = { t: "Text", v: v == null ? null : String(v) };
      } else {
        const labels = Array.isArray(r.labels) ? r.labels.map(String) : [];
        const items = labels.map((l, j) => ({ label: l, value: j }));
        const lim = typeof r.limit === "number" ? r.limit : 0;
        const v = r.multi ? await multiSuggest(r.placeholder || "", items, lim) : await suggest("suggest", "templater-suggester-modal", r.placeholder || "", items, lim);
        a = r.multi ? { t: "Picks", v: v == null ? null : v } : { t: "Pick", v: v == null ? null : v };
      }
      answers.push(a);
    }
    terr("limit", L_PARSE(), "limit@0", label(tpl) + ": too many prompts");
    return null;
  }
  async function confirmAndApply(tpl, ops, phase) {   // phase "ask": dialog only; "apply": run the confirmed ops
    if (phase === "ask") {
      if (!ops || !ops.length) return true;
      st.ops = ops.map(o => o.op).join(",");
      const ok = await confirmOps(tpl, ops);
      if (!ok) terr("denied", [tk("tpl-ops-denied", "Template { $name } cancelled: no file was changed and nothing was inserted", { name: label(tpl) })]);
      return ok;
    }
    if (!ops || !ops.length) return true;
    if (typeof groups === "function") for (const g of groups()) await flushSave(g);
    let res;
    try { res = await inv("tpl_apply_ops", { ops: ops.map(o => ({ op: o.op, from: o.from || null, to: o.to, content: o.content == null ? null : String(o.content) })) }); }
    catch (e) { terr("opsfail", [tk("tpl-ops-failed", "Template file operation failed: { $error }", { error: errStr(e) })]); return false; }
    let ok = true;
    for (let i = 0; i < res.length; i++) {
      const r = res[i], o = ops[i];
      if (!r.ok) { ok = false; terr("opsfail", [tk("tpl-ops-failed", "Template file operation failed: { $error }", { error: o.to + ": " + String(r.msg) })]); break; }
      if (o.op === "rename" || o.op === "move") await applyRename(label(o.from), label(o.to));
      else {
        await afterWrite(label(o.to));
        if (o.open) { const g = fg(); g.tabs.push(mkTab(label(o.to))); g.active = g.tabs.length - 1; await loadActive(g); }
      }
    }
    if (typeof refreshTree === "function") await refreshTree();
    return ok;
  }

  /* ---- cursors (PARITY 1.2 / 1.4 / 5.4 / 6.4). The engine returns the output with every tp.file.cursor marker taken
     out, as r.cursors [{n, at}] (UTF-16 offsets, jump order: no number first, then 1, 2, ...). Templater's default
     (auto jump off): EVERY marker stays in the text and the caret ends after the insertion. Auto jump on: the markers
     with the lowest number are removed and each gets a caret (several = several selections); the rest stay. ---- */
  const mark = n => "<% tp.file.cursor(" + String(n == null ? "" : n) + ") %>";
  function markers(r, jump) {
    const c = (r && r.cursors) || [], out0 = String(r.output);
    const n0 = jump && c.length ? String(c[0].n) : null;
    const xs = c.map((x, i) => ({ at: x.at, n: x.n, i, take: n0 != null && String(x.n) === n0 })).sort((x, y) => x.at - y.at || x.i - y.i);
    let out = "", prev = 0; const sel = [];
    for (const x of xs) { out += out0.slice(prev, x.at); prev = x.at; if (x.take) sel.push(out.length); else out += mark(x.n); }
    out += out0.slice(prev);
    return { output: out, sel };
  }
  /* carets at these offsets: one = a plain caret, several = multiple selections (allowed for this view first) */
  function setSels(g, offs) {
    const cm = Ed.cm(g);
    if (!cm || !offs.length) return;
    st.cursor = offs[0];
    if (offs.length === 1 || typeof CMs === "undefined") { Ed.placeOffset(g, offs[0]); return; }
    try {
      if (!cm.state.facet(CMs.EditorState.allowMultipleSelections)) cm.dispatch({ effects: CMs.StateEffect.appendConfig.of(CMs.EditorState.allowMultipleSelections.of(true)) });
      const n = cm.state.doc.length;
      cm.dispatch({ selection: CMs.EditorSelection.create(offs.map(o => CMs.EditorSelection.cursor(Math.max(0, Math.min(o, n))))), scrollIntoView: true });
      cm.focus();
    } catch (e) { Ed.placeOffset(g, offs[0]); }
  }
  const CUR_RE = /<%\s*tp\.file\.cursor\(\s*(\d*)\s*\)\s*%>/g;
  /* "Templater: Jump to next cursor location": the markers with the lowest number in the active note are removed and
     each gets a caret. None left: nothing happens, no notice. No editor: the "Active editor is null" notice. */
  function jumpToNextCursor() {
    if (!on()) return false;
    if (typeof edInsertable !== "function" || !edInsertable()) { noEditor(); return false; }
    const g = fg(); if (!Ed.cm(g)) { noEditor(); return false; }
    const text = Ed.text(g); let lo = null; const all = [];
    for (const m of text.matchAll(CUR_RE)) { const o = m[1] === "" ? -1 : Number(m[1]); all.push({ o, at: m.index, len: m[0].length }); if (lo == null || o < lo) lo = o; }
    if (lo == null) return false;
    const hit = all.filter(x => x.o === lo);
    const offs = []; let shift = 0;
    for (const x of hit) { offs.push(x.at - shift); shift += x.len; }
    for (const x of hit.slice().reverse()) Ed.replace(g, { a: Ed.lc(g, x.at), b: Ed.lc(g, x.at + x.len), empty: false }, "", "template");
    setSels(g, offs);
    st.last = "jumped"; ut();
    return true;
  }
  /* "Templater: Replace templates in the active file": the note itself is rendered (Templater's overwrite mode) and
     replaces its whole text, saved first so the engine reads what the editor shows; caret at the start */
  async function replaceInFile() {
    if (!on()) return;
    if (typeof edInsertable !== "function" || !edInsertable()) { noEditor(); return; }
    const g = fg(), t = g.tabs[g.active], name = curOf(g);
    if (!name || !Ed.cm(g)) { noEditor(); return; }
    await flushSave(g);
    const content = Ed.text(g);
    let r = await render(name + ".md", name + ".md", content, "", 2, name + ".md");
    if (!r) return;
    if (!(await confirmAndApply(name + ".md", r.ops, "ask"))) return;
    if (fg() !== g || g.tabs[g.active] !== t || Ed.text(g) !== content) { terr("stale", [tk("tpl-stale", "The note changed while the template ran: nothing was inserted")]); return; }
    const aj = tget("auto_jump_to_cursor"), m = markers(r, aj);
    Ed.replace(g, { a: Ed.lc(g, 0), b: Ed.lc(g, content.length), empty: false }, m.output, "template");
    if (aj && m.sel.length) setSels(g, m.sel); else { Ed.placeOffset(g, 0); st.cursor = 0; }
    st.last = "replaced"; st.why = "-"; st.n++; ut();
    if (r.ops && r.ops.length) { await flushSave(g); await confirmAndApply(name + ".md", r.ops, "apply"); }
  }

  /* PARITY 3.4: the picker's list. Folder unset = every note in the vault (path without .md); a folder with no notes
     = the empty picker ("No results found."); a folder that does not exist = the empty picker AND the "Couldn't
     retrieve template files" notice. */
  async function pickTemplate() {
    const f = folder();
    let r;
    try { r = await inv("tpl_list", { folder: f }); } catch (e) { r = { templates: [], missing: true, err: errStr(e) }; }
    const list = (r && r.templates) || [];
    if (r && r.missing) terr("nofolder", [tk("tpl-err-nofolder", "Couldn't retrieve template files from templates folder { $folder }", { folder: f }), tk("tpl-err-console", "Check console for more information")], "-", r.err || ("missing folder " + f));
    const pre = f ? f + "/" : "";
    const items = list.map(p => ({ label: label(pre && p.startsWith(pre) ? p.slice(pre.length) : p), value: p }));
    return suggest("pick", "templater-fuzzy-suggester-modal", tk("tpl-pick", "Type name of a template..."), items, 0);
  }

  /* "Templater: Open insert template modal": the picker, then into the active note at the caret (the selection is
     replaced, as tp.file.selection hands it to the template). Offered without an editor too (the picker opens; the
     insert then says "Active editor is null"). The note must be unchanged between the pick and the insert. */
  async function insertTemplate(tplPath) {
    if (!on()) return;
    const tpl = tplPath || await pickTemplate();
    if (!tpl) return;
    if (typeof edInsertable !== "function" || !edInsertable()) { noEditor(); return; }
    const g = fg(), t = g.tabs[g.active], name = curOf(g);
    if (!name || !Ed.cm(g)) { noEditor(); return; }
    const s = Ed.sel(g); if (!s) return;
    const content = Ed.text(g), selection = s.empty ? "" : Ed.slice(g, s);
    let r = await render(tpl, name + ".md", content, selection, 1, name + ".md");
    if (!r) return;
    if (!(await confirmAndApply(tpl, r.ops, "ask"))) return;
    if (fg() !== g || g.tabs[g.active] !== t || Ed.text(g) !== content) { terr("stale", [tk("tpl-stale", "The note changed while the template ran: nothing was inserted")]); return; }
    const aj = tget("auto_jump_to_cursor"), m = markers(r, aj);
    const base = Ed.offsetOf(g, s.a);
    Ed.replace(g, s, m.output, "template");   // caret after the insertion (Ed.replace)
    if (aj && m.sel.length) setSels(g, m.sel.map(o => base + o)); else st.cursor = base + m.output.length;
    st.last = "inserted"; st.why = "-"; st.n++; ut();
    if (r.ops && r.ops.length) { await flushSave(g); await confirmAndApply(tpl, r.ops, "apply"); }
  }
  /* "Templater: Create new note from template": a new note "Untitled" (then "Untitled 1", ...) in the given folder
     (the folder menu) or the active note's folder, created O_EXCL with the WHOLE rendered text, then opened. PARITY
     5.5: the inline title takes the focus (rename) unless "Jump to note content after creating note" is on. */
  async function createFromTemplate(tplPath, inFolder) {
    if (!on() || typeof state === "undefined" || !state) return;
    const tpl = tplPath || await pickTemplate();
    if (!tpl) return;
    const g = fg(), cur = curOf(g);
    const dir = inFolder != null ? String(inFolder).replace(/^\/+|\/+$/g, "") : (cur && cur.includes("/") ? cur.slice(0, cur.lastIndexOf("/")) : "");
    const base = tk("tpl-untitled", "Untitled");
    let name = (dir ? dir + "/" : "") + base;
    for (let i = 1; notesCache.includes(name) && i < 1000; i++) name = (dir ? dir + "/" : "") + base + " " + i;
    let r = await render(tpl, name + ".md", "", "", 0, cur ? cur + ".md" : null);
    if (!r) return;
    if (!(await confirmAndApply(tpl, r.ops, "ask"))) return;
    const aj = tget("auto_jump_to_cursor"), m = markers(r, aj);
    await flushSave(g);
    const c = await createNote(name, m.output);
    if (c === "exists") { terr("exists", [tk("tpl-exists", "{ $name } already exists: nothing was created", { name })]); return; }
    if (c !== "ok") return;
    if (typeof refreshTree === "function") await refreshTree();
    g.tabs.push(mkTab(name)); g.active = g.tabs.length - 1;
    await loadActive(g);
    if (tget("jump_to_cursor_after_file_name")) { if (aj && m.sel.length) setSels(g, m.sel); else { Ed.placeOffset(g, 0); st.cursor = 0; } st.focus = "body"; }
    else { st.focus = titleFocus(g) ? "title" : "body"; }
    st.last = "created"; st.why = "-"; st.n++; ut();
    if (r.ops && r.ops.length) await confirmAndApply(tpl, r.ops, "apply");
  }
  /* the new note's inline title gets the focus with its text selected (stock's rename prompt after a create) */
  function titleFocus(g) {
    try {
      if (typeof openTitleEdit !== "function" || !g || !g.content) return false;
      const host = g.content.querySelector(".cm-scroller") || g.content.querySelector(".preview") || g.content;
      if (!openTitleEdit(g, host)) return false;
      const el = document.querySelector(".titleedit");
      if (el && window.getSelection) { const rg = document.createRange(); rg.selectNodeContents(el); const s = window.getSelection(); s.removeAllRanges(); s.addRange(rg); }
      return true;
    } catch (_) { return false; }
  }
  /* a note THIS app just created through a user action (main.js tplCreated): the trigger, if the user armed it.
     Excluded folders: nothing. An empty note gets the matching folder / regex template (templater.json mode); a note
     created WITH text holding <% %> is rendered as a template itself. Written only if the file still holds what was
     read. */
  async function onCreated(name) {
    if (!on() || !rec.trigger) return;
    let d;
    try { d = await inv("tpl_trigger", { note: name + ".md", templaterLive: templaterLive() }); } catch (_) { return; }
    if (!d || d.mode === "off") return;
    const content = await inv("read_note", { name }).catch(() => null);
    if (content == null) return;
    let tpl, mode;
    if (content.trim() === "" && (d.mode === "folder" || d.mode === "regex")) { tpl = d.template; mode = 0; }
    else if (content.includes("<%")) { tpl = name + ".md"; mode = 2; }
    else return;
    const r = await render(tpl, name + ".md", content, "", mode, name + ".md");
    if (!r) return;
    if (!(await confirmAndApply(tpl, r.ops, "ask"))) return;
    const aj = tget("auto_jump_to_cursor"), m = markers(r, aj);
    const now = await inv("read_note", { name }).catch(() => null);
    if (now !== content) { terr("stale", [tk("tpl-stale", "The note changed while the template ran: nothing was inserted")]); return; }
    try { await writeNote(name, m.output); } catch (e) { terr("error", L_PARSE(), "-", label(tpl) + ": " + errStr(e)); return; }
    st.last = "triggered"; st.why = "-"; st.n++;
    pendingCursor = aj && m.sel.length ? { name, sel: m.sel, text: m.output, t: Date.now() } : null;
    if (pendingCursor) setTimeout(noteShown, 150);
    ut();
    if (r.ops && r.ops.length) await confirmAndApply(tpl, r.ops, "apply");
  }
  /* the trigger-rendered note becomes the active tab (its creator opens it right after onCreated) -> its carets, once,
     when the editor holds exactly the rendered text; polled every 150 ms for at most 5 s */
  function noteShown() {
    const p = pendingCursor;
    if (!p || Date.now() - p.t > 5000) { pendingCursor = null; return; }
    const g = typeof state !== "undefined" && state ? fg() : null;
    if (!g || curOf(g) !== p.name || !Ed.cm(g) || Ed.text(g) !== p.text) { setTimeout(noteShown, 150); return; }
    pendingCursor = null;
    setSels(g, p.sel);
    ut();
  }

  /* ---- PARITY 5.3: template hotkeys — one palette command per listed template ("Templater: Insert <path>"), which
     Settings › Hotkeys can then bind. Registered into main.js's CMDS registry (tplHotkeyCmds) on boot / change. ---- */
  function regHotkeys() {
    if (typeof tplHotkeyCmds !== "function") return;
    tplHotkeyCmds(tget("enabled_templates_hotkeys").filter(p => p && /\.md$/i.test(p)).map(p => ({
      id: "templates:insert-" + p.replace(/\.md$/i, ""),
      name: tk("tpl-cmd-insert-path", "Templater: Insert { $path }", { path: p }),
      run: () => insertTemplate(p),
    })));
  }

  /* ---- PARITY 6.3 / 5.6: <% %> syntax highlighting in edit mode (source + live preview; reading view stays raw).
     Lines holding a command carry .templater-inline; the tags (<% <%- <%_ %> -%> _%>) are bold in the interpolation
     colour, <%* and its %> in the execution colour; inside: tp in the tag colour, properties, strings, operators.
     Colours (Templater 2.26.0 computed, light / dark) live in style.css .cm-templater-*. Gated on "Syntax
     highlighting on desktop" (default on) / "on mobile" (default off). Decorations only (no DOM, no eval); notes
     over 1 MiB are not scanned. Mounted by editor.js through its own compartment (Ed.tplHlMount / Ed.tplHlSync). ---- */
  const HL_MAX = 1 << 20;
  const TAG_RE = /<%([*_-]?)([\s\S]*?)([-_]?)%>/g;
  const TOK_RE = /("(?:[^"\\\n]|\\.)*"|'(?:[^'\\\n]|\\.)*'|`(?:[^`\\]|\\.)*`)|(\btp\b)|(\.\s*[A-Za-z_$][\w$]*)|([+\-*/%=<>!&|?:]+)|([A-Za-z_$][\w$]*)/g;
  const mobile = () => !!(document.body && document.body.classList.contains("is-mobile")) || /Android|iPhone|iPad/i.test(navigator.userAgent || "");
  const hlOn = () => on() && (mobile() ? tget("syntax_highlighting_mobile") : tget("syntax_highlighting"));
  let hlPlugin = null;
  function hlDecos(view) {
    const D = CMv.Decoration, out = [], doc = view.state.doc;
    if (doc.length > HL_MAX) return D.none;
    const text = doc.toString(), lines = new Set();
    for (const m of text.matchAll(TAG_RE)) {
      const a = m.index, b = a + m[0].length, exec = m[1] === "*", kind = exec ? "exec" : "interp";
      const oL = 2 + m[1].length, cL = 2 + m[3].length, inner = m[2], ia = a + oL;
      for (let l = doc.lineAt(a).number, le = doc.lineAt(b).number; l <= le && lines.size < 100000; l++) lines.add(l);
      out.push(D.mark({ class: "cm-templater-command cm-templater-" + kind }).range(a, b));
      out.push(D.mark({ class: "cm-templater-tag cm-templater-" + kind + "-tag" }).range(a, ia));
      out.push(D.mark({ class: "cm-templater-tag cm-templater-" + kind + "-tag" }).range(b - cL, b));
      for (const t of inner.matchAll(TOK_RE)) {
        const s = ia + t.index, e = s + t[0].length;
        if (e <= s) continue;
        const cls = t[1] ? "string" : t[2] ? kind + "-tag" : t[3] ? "property" : t[4] ? "operator" : null;
        if (cls) out.push(D.mark({ class: "cm-templater-" + cls }).range(t[3] ? s + t[0].indexOf(t[0].replace(/^\.\s*/, "")) : s, e));
      }
    }
    for (const l of lines) out.push(D.line({ class: "templater-inline" }).range(doc.line(l).from));
    return D.set(out, true);
  }
  function hlExt() {
    if (typeof CMv === "undefined" || !hlOn()) return [];
    if (!hlPlugin) hlPlugin = CMv.ViewPlugin.fromClass(class {
      constructor(v) { this.decorations = hlDecos(v); }
      update(u) { if (u.docChanged) this.decorations = hlDecos(u.view); }
    }, { decorations: x => x.decorations });
    return hlPlugin;
  }
  let hlWas = null;
  function hlSync() { const v = hlOn(); if (v === hlWas) return; hlWas = v; if (typeof Ed !== "undefined" && Ed && typeof Ed.tplHlSync === "function") { try { Ed.tplHlSync(); } catch (e) { console.error("[templater] highlight:", e); } } }

  /* ---- Settings › Core plugins › Templater (PARITY 5.1-5.14 / 7.2): stock's tab — an info row, General, Syntax
     highlighting, File creation, then the unsupported custom-JS sections shown disabled, our core-token formats,
     the import offer and the credit line. Lists are drill-down sub-pages (back arrow, title, "+", rows). ---- */
  function buildSettings(pg, h) {   // h = settings.js helpers { el, row, toggle, rebuild }
    const live = templaterLive();
    let c = null, n = 0;
    const card = () => { c = h.el("div", "scard"); pg.appendChild(c); };
    const head = t => { pg.appendChild(h.el("div", "ssec", t)); card(); };
    const r = (lab, desc, ctl, dis) => { n++; return h.row(c, lab, desc, [].concat(ctl || []), !!dis); };
    const text = (ctl, val, ph, onv, w) => {
      const f = h.el("input", "sctl text live");
      f.type = "text"; f.spellcheck = false; f.autocomplete = "off"; f.placeholder = ph || ""; f.value = val; f.dataset.tplsp = ctl;
      f.style.cssText = "width:" + (w || 220) + "px;color:var(--text-chrome);background:var(--bg-surface)";
      f.onmousedown = ev => ev.stopPropagation();
      f.onkeydown = ev => { if (ev.key === "Escape") { f.blur(); return; } ev.stopPropagation(); if (ev.key === "Enter") f.blur(); };
      let tm = 0;
      const commit = () => { if (!tm) return; clearTimeout(tm); tm = 0; onv(f.value); };
      f.oninput = () => { clearTimeout(tm); tm = setTimeout(() => { tm = -1; commit(); }, 300); };
      f.onblur = commit;
      if (live) f.disabled = true;
      return f;
    };
    const tog = (ctl, val, fn) => {
      const t = h.toggle(!!val && !live, () => { if (!live) fn(); });
      t.dataset.tplsp = ctl;
      // coexistence: inert for mouse, keyboard and assistive technology while the community Templater runs here
      if (live) { t.tabIndex = -1; t.setAttribute("aria-disabled", "true"); t.onkeydown = null; }
      return t;
    };
    const chev = ctl => { const d = h.el("div", "sctl ostpl-chev", "›"); d.dataset.tplsp = ctl; d.setAttribute("aria-hidden", "true"); return d; };
    const drill = (lab, desc, to) => { const row = r(lab, desc, chev("sub-" + to), live); row.classList.add("ostpl-drill"); if (!live) { row.tabIndex = 0; row.setAttribute("role", "button"); row.onclick = () => { sub = to; h.rebuild(); }; row.onkeydown = ev => { if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); sub = to; h.rebuild(); } }; } return row; };
    const code = s => { const e = h.el("code", "ostpl-code", s); return e; };
    const rich = parts => { const d = document.createElement("span"); for (const p of parts) d.append(typeof p === "string" ? document.createTextNode(p) : p); return d; };
    if (sub) return buildSub(pg, h, card, () => c, r) || n;
    card();
    if (live) { const d = h.el("div", "sdesc ostpl-coexist", tk("tpl-coexist", "The community Templater plugin is enabled in this vault, so this core plugin stays off.")); d.dataset.tplsp = "coexist"; c.appendChild(d); }
    // the info row
    const info = r(tk("tpl-set-internal", "Internal variables and functions"), "", []);
    const idesc = info.querySelector(".sinfo");
    const a = h.el("a", "ostpl-doc", tk("tpl-doc-link", "documentation")); a.href = "https://silentvoid13.github.io/Templater/"; a.target = "_blank"; a.rel = "noopener noreferrer";
    a.onclick = ev => { ev.preventDefault(); ev.stopPropagation(); inv("open_external", { url: a.href }).catch(e => console.warn("open_external:", e)); };
    const di = h.el("div", "sdesc");
    di.append(document.createTextNode(tk("tpl-set-internal-desc1", "Templater provides multiples predefined variables / functions that you can use.")), document.createElement("br"),
      document.createTextNode(tk("tpl-set-internal-desc2a", "Check the") + " "), a, document.createTextNode(" " + tk("tpl-set-internal-desc2b", "to get a list of all the available internal variables / functions.")));
    idesc.appendChild(di);
    r(tk("tpl-set-folder", "Template folder location"), tk("tpl-set-folder-desc", "Files in this folder will be available as templates."),
      text("folder", folder(), "", v => tset({ templates_folder: String(v).trim().replace(/^\/+|\/+$/g, "") })));
    drill(tk("tpl-set-hotkeys", "Template hotkeys"), tk("tpl-set-hotkeys-desc", "Bind templates to commands. Bind commands to hotkeys in \"Hotkeys\" settings."), "hotkeys");
    const ajDesc = h.el("div", "sdesc");
    ajDesc.append(rich([tk("tpl-set-autojump-desc1a", "Automatically triggers") + " ", code("tp.file.cursor"), " " + tk("tpl-set-autojump-desc1b", "after inserting a template.")]), document.createElement("br"),
      rich([tk("tpl-set-autojump-desc2", "You can also set a hotkey to manually trigger") + " ", code("tp.file.cursor"), "."]));
    const aj = r(tk("tpl-set-autojump", "Automatic jump to cursor"), "", tog("autojump", tget("auto_jump_to_cursor"), () => tset({ auto_jump_to_cursor: !tget("auto_jump_to_cursor") }).then(h.rebuild)));
    aj.querySelector(".sinfo").appendChild(ajDesc);
    r(tk("tpl-set-jumpbody", "Jump to note content after creating note"), tk("tpl-set-jumpbody-desc", "When creating a new note from a template, skip the rename prompt and immediately move the cursor to the note body."),
      tog("jumpbody", tget("jump_to_cursor_after_file_name"), () => tset({ jump_to_cursor_after_file_name: !tget("jump_to_cursor_after_file_name") }).then(h.rebuild)));
    head(tk("tpl-sh-syntax", "Syntax highlighting"));
    r(tk("tpl-set-hl", "Syntax highlighting on desktop"), tk("tpl-set-hl-desc", "Adds syntax highlighting for Templater commands in edit mode."),
      tog("hl", tget("syntax_highlighting"), () => tset({ syntax_highlighting: !tget("syntax_highlighting") }).then(h.rebuild)));
    r(tk("tpl-set-hlm", "Syntax highlighting on mobile"), tk("tpl-set-hlm-desc", "Adds syntax highlighting for Templater commands in edit mode on mobile. Use with caution: this may break live preview on mobile platforms."),
      tog("hlm", tget("syntax_highlighting_mobile"), () => tset({ syntax_highlighting_mobile: !tget("syntax_highlighting_mobile") }).then(h.rebuild)));
    head(tk("tpl-sh-creation", "File creation"));
    const device = () => { const d = h.el("div", "sdesc ostpl-warn mod-warning", tk("tpl-device-only", "This setting is stored on this device only and must be enabled separately on each device.")); return d; };
    const trig = r(tk("tpl-set-trigger", "Trigger Templater on new file creation"),
      tk("tpl-set-trigger-desc", "Templater will listen for the new file creation event, and, if it matches a rule you've set, replace every command it finds in the new file's content. This makes Templater compatible with other plugins like the Daily note core plugin, Calendar plugin, Review plugin, Note refactor plugin, etc."),
      tog("trigger", rec.trigger, () => {
        if (rec.trigger) { setRec({ trigger: false }).then(h.rebuild); return; }   // off: no modal (stock)
        confirmTrigger().then(ok => { if (ok) return setRec({ trigger: true }).then(h.rebuild); }).catch(() => {});
      }), live);
    trig.querySelector(".sinfo").appendChild(device());
    if (rec.trigger && !live) {
      drill(tk("tpl-set-excluded", "Excluded folders"), tk("tpl-set-excluded-desc", "New files created in these folders will never trigger Templater."), "excluded");
      const sel = h.el("select", "dropdown sctl ostpl-select"); sel.dataset.tplsp = "mode";
      for (const [v, t] of [["none", tk("tpl-mode-none", "None")], ["folder", tk("tpl-mode-folder", "Folder templates")], ["regex", tk("tpl-mode-regex", "File regex templates")]]) {
        const o = document.createElement("option"); o.value = v; o.textContent = t; sel.appendChild(o);
      }
      sel.value = tget("trigger_on_file_creation_mode");
      sel.onmousedown = ev => ev.stopPropagation();
      sel.onchange = () => { tset({ trigger_on_file_creation_mode: sel.value }).then(h.rebuild); };
      const mr = r(tk("tpl-set-mode", "Template matching mode"), tk("tpl-set-mode-desc", "Choose the matching mode for triggering templates on file creation."), sel);
      const ul = h.el("ul", "sdesc ostpl-modes");
      for (const t of [tk("tpl-mode-none-desc", "None: Do not auto apply templates. Templater will still listen for the new file creation event and replace every command it finds in the new file's content."),
        tk("tpl-mode-folder-desc", "Folder templates: Apply templates based on folder structure."), tk("tpl-mode-regex-desc", "File regex templates: Apply templates based on regex file name patterns.")]) ul.appendChild(h.el("li", null, t));
      mr.querySelector(".sinfo").appendChild(ul);
      const mode = tget("trigger_on_file_creation_mode");
      if (mode === "folder") drill(tk("tpl-set-ft", "Folder templates"), tk("tpl-set-ft-desc", "Templates applied to new files by the folder they are created in. The deepest matching folder wins."), "folder");
      if (mode === "regex") drill(tk("tpl-set-rt", "File regex templates"), tk("tpl-set-rt-desc", "Templates applied to new files whose path matches a regular expression. The first match wins."), "regex");
    }
    // OMIT (PARITY 5.12-5.14): the custom-JS features, shown disabled, never silently missing
    const NS = tk("tpl-unsupported", "Not supported in Opensidian: runs arbitrary code");
    for (const [hd, lab, ctl] of [[tk("tpl-sh-startup", "Startup templates"), tk("tpl-set-startup", "Enable startup templates"), "omit-startup"],
      [tk("tpl-sh-scripts", "User scripts"), tk("tpl-set-scripts", "User scripts folder"), "omit-scripts"],
      [tk("tpl-sh-syscmd", "User system commands"), tk("tpl-set-syscmd", "Enable user system command functions"), "omit-syscmd"]]) {
      head(hd);
      const row = r(lab, NS, [], true); row.dataset.tplsp = ctl; row.classList.add("ostpl-omit");
    }
    // core Templates' token formats ({{date}} / {{time}}), which this plugin also renders
    head(tk("tpl-sh-core", "Core template tokens"));
    r(tk("tpl-set-date", "Date format"), tk("tpl-set-date-desc", "{{date}} in the template file will be replaced with this value."),
      text("date", cfg.get("dateFormat"), "YYYY-MM-DD", v => cfg.set({ dateFormat: v })));
    r(tk("tpl-set-time", "Time format"), tk("tpl-set-time-desc", "{{time}} in the template file will be replaced with this value."),
      text("time", cfg.get("timeFormat"), "HH:mm", v => cfg.set({ timeFormat: v })));
    const imp = h.el("button", "sbtn", tk("tpl-import", "Import Templater settings")); imp.type = "button"; imp.dataset.tplsp = "import"; imp.disabled = live;
    imp.onclick = () => importTemplater().then(() => { regHotkeys(); h.rebuild(); });
    r(tk("tpl-set-import", "Import from the community Templater plugin"), tk("tpl-set-import-desc", "Copies Templater's settings (data.json) of this vault. You confirm before anything changes. Startup templates, user scripts, system commands and the trigger are not imported."), imp, live);
    const credit = h.el("div", "sdesc ostpl-credit", tk("tpl-credit", "Compatible with the Templater plugin by SilentVoid13 (independent implementation)."));
    credit.dataset.tplsp = "credit"; pg.appendChild(credit);
    return n;
  }
  /* a drill-down sub-page: back arrow + title, "+" (aria label), the rows or the empty text */
  function buildSub(pg, h, card, cur, r) {
    const S = {
      hotkeys: { title: tk("tpl-set-hotkeys", "Template hotkeys"), add: tk("tpl-add-hotkey", "Add template hotkey"), empty: tk("tpl-empty-hotkeys", "No template hotkeys added."), key: "enabled_templates_hotkeys" },
      excluded: { title: tk("tpl-set-excluded", "Excluded folders"), add: tk("tpl-add-folder", "Add folder"), empty: tk("tpl-empty-excluded", "No exclusions added."), key: "ignore_folders_on_creation" },
      folder: { title: tk("tpl-set-ft", "Folder templates"), add: tk("tpl-add-ft", "Add folder template"), empty: tk("tpl-empty-ft", "No folder templates added."), key: "folder_templates" },
      regex: { title: tk("tpl-set-rt", "File regex templates"), add: tk("tpl-add-rt", "Add file regex template"), empty: tk("tpl-empty-rt", "No file regex templates added."), key: "file_templates" },
    }[sub];
    if (!S) { sub = ""; return 0; }
    const top = h.el("div", "ostpl-subhead");
    const back = h.el("div", "ostpl-back clickable-icon", "‹"); back.setAttribute("role", "button"); back.tabIndex = 0; back.setAttribute("aria-label", tk("tpl-back", "Back")); back.dataset.tplsp = "back";
    const goBack = () => { sub = ""; h.rebuild(); };
    back.onclick = goBack; back.onkeydown = ev => { if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); goBack(); } };
    top.append(back, h.el("div", "ostpl-subtitle", S.title)); pg.appendChild(top);
    const bar = h.el("div", "ostpl-addbar");
    const plus = h.el("div", "ostpl-plus clickable-icon", "+"); plus.setAttribute("role", "button"); plus.tabIndex = 0; plus.setAttribute("aria-label", S.add); plus.dataset.tplsp = "add";
    const doAdd = () => editRow(sub, null).then(v => { if (v == null) return; tset({ [S.key]: tget(S.key).concat([v]) }).then(() => { if (sub === "hotkeys") regHotkeys(); h.rebuild(); }); });
    plus.onclick = doAdd; plus.onkeydown = ev => { if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); doAdd(); } };
    bar.appendChild(plus); pg.appendChild(bar);
    card();
    const list = tget(S.key);
    if (!list.length) { const e = h.el("div", "sdesc ostpl-subempty", S.empty); e.dataset.tplsp = "empty"; cur().appendChild(e); return 0; }
    let n = 0;
    list.forEach((x, i) => {
      const lab = typeof x === "string" ? x : (sub === "folder" ? (x.folder || "/") : x.regex) + " → " + x.template;
      const ed = h.el("button", "sbtn ostpl-edit", tk("tpl-edit", "Edit")); ed.type = "button"; ed.dataset.tplsp = "edit" + i;
      ed.onclick = () => editRow(sub, x).then(v => { if (v == null) return; const a = tget(S.key).slice(); a[i] = v; tset({ [S.key]: a }).then(() => { if (sub === "hotkeys") regHotkeys(); h.rebuild(); }); });
      const del = h.el("button", "sbtn ostpl-del", tk("tpl-remove", "Remove")); del.type = "button"; del.dataset.tplsp = "del" + i;
      del.onclick = () => { const a = tget(S.key).slice(); a.splice(i, 1); tset({ [S.key]: a }).then(() => { if (sub === "hotkeys") regHotkeys(); h.rebuild(); }); };
      r(lab, "", [ed, del]).dataset.tplsp = "row" + i; n++;
    });
    return n;
  }
  /* the row editor modals (PARITY 5.10 / 5.11): "Folder template" (Folder + Template), "File regex template" (File
     regex + Template), a template for a hotkey, a folder to exclude. Done (mod-cta) / Cancel / x. Folder and template
     fields suggest the vault's folders / notes (datalist). An invalid file regex is refused here, before it is saved. */
  async function editRow(kind, cur) {
    let folders = [], notes = [];
    try { folders = (await inv("list_folders")) || []; } catch (_) { folders = []; }
    try { notes = (typeof notesCache !== "undefined" ? notesCache : []).slice(0, 5000); } catch (_) { notes = []; }
    const T = { folder: tk("tpl-ft-title", "Folder template"), regex: tk("tpl-rt-title", "File regex template"), hotkeys: tk("tpl-hk-title", "Template hotkey"), excluded: tk("tpl-ex-title", "Excluded folder") }[kind];
    const { bg, card } = shell("row", T);
    const fields = [];
    const dl = (id, vals) => { const d = document.createElement("datalist"); d.id = id; for (const v of vals.slice(0, 5000)) { const o = document.createElement("option"); o.value = v; d.appendChild(o); } card.appendChild(d); return id; };
    const fid = dl("ostpl-dlf" + (++uid), folders), tid = dl("ostpl-dlt" + (++uid), notes.map(x => x + ".md"));
    const field = (key, lab, desc, ph, val, list) => {
      const s = document.createElement("div"); s.className = "setting-item ostpl-field";
      const i = document.createElement("div"); i.className = "setting-item-info";
      const n = document.createElement("div"); n.className = "setting-item-name"; n.textContent = lab;
      const d = document.createElement("div"); d.className = "setting-item-description"; d.textContent = desc;
      i.append(n, d);
      const inp = document.createElement("input"); inp.type = "text"; inp.className = "ostpl-input ostpl-f-" + key; inp.placeholder = ph; inp.value = val || ""; inp.spellcheck = false; inp.autocomplete = "off";
      if (list) inp.setAttribute("list", list);
      inp.setAttribute("aria-label", lab);
      s.append(i, inp); card.appendChild(s); fields.push([key, inp]);
      return inp;
    };
    const tplF = () => field("template", tk("tpl-f-template", "Template"), tk("tpl-f-template-desc", "Template to apply on match."), tk("tpl-f-template-ph", "Template"), cur && typeof cur === "object" ? cur.template : (typeof cur === "string" && kind === "hotkeys" ? cur : ""), tid);
    if (kind === "folder") { field("folder", tk("tpl-f-folder", "Folder"), tk("tpl-f-folder-desc", "Folder to match on. Includes subfolders of this folder."), tk("tpl-f-folder-ph", "Folder"), cur ? cur.folder : "", fid); tplF(); }
    else if (kind === "regex") { field("regex", tk("tpl-f-regex", "File regex"), tk("tpl-f-regex-desc", "Regex to match on. Tests against full file path relative to the root of the vault, including file extension."), tk("tpl-f-regex-ph", "File regex"), cur ? cur.regex : "", null); tplF(); }
    else if (kind === "hotkeys") tplF();
    else field("folder", tk("tpl-f-folder", "Folder"), tk("tpl-f-exfolder-desc", "New files created in this folder or its subfolders never trigger Templater."), tk("tpl-f-folder-ph", "Folder"), typeof cur === "string" ? cur : "", fid);
    const err = document.createElement("div"); err.className = "sdesc ostpl-ferr mod-warning"; err.hidden = true; card.appendChild(err);
    // {v} = the row to save, {msg} = why it cannot be saved (shown in the dialog)
    const val = () => {
      const o = {}; for (const [k, inp] of fields) o[k] = inp.value.trim();
      const p = s => s.replace(/^\/+|\/+$/g, "");
      const md = s => (s && !/\.md$/i.test(s) ? s + ".md" : s);
      const bad = s => /(^|\/)\./.test(s) || s.includes("\\") || s.includes("\0");
      if (o.template != null) { o.template = md(p(o.template)); if (!o.template || bad(o.template)) return { msg: tk("tpl-f-bad-template", "Choose a template note in this vault.") }; }
      if (o.folder != null) { o.folder = p(o.folder); if (bad(o.folder) || (kind === "excluded" && !o.folder)) return { msg: tk("tpl-f-bad-folder", "Choose a folder in this vault.") }; }
      if (o.regex != null) {
        let ok = !!o.regex && o.regex.length <= 1024;
        try { if (ok) new RegExp(o.regex); } catch (_) { ok = false; }   // syntax check only: the regex never runs here (Rust matches it, bounded)
        if (!ok) return { msg: tk("tpl-f-bad-regex", "Enter a valid regular expression (at most 1024 characters).") };
      }
      return { v: kind === "folder" ? { folder: o.folder, template: o.template } : kind === "regex" ? { regex: o.regex, template: o.template } : kind === "hotkeys" ? o.template : o.folder };
    };
    const submit = () => { const x = val(); if (x.msg != null) { err.textContent = x.msg; err.hidden = false; ut(); return; } close(x.v); };
    const bs = document.createElement("div"); bs.className = "modal-button-container";
    bs.append(btn("mod-cta ostpl-done", tk("tpl-done", "Done"), submit), btn("ostpl-cancel", tk("tpl-cancel", "Cancel"), () => close(null)));
    card.appendChild(bs);
    const key = ev => { if (ev.key === "Escape") { stop(ev); close(null); } else if (ev.key === "Enter" && document.activeElement && document.activeElement.tagName === "INPUT") { stop(ev); submit(); } };
    const p = openDlg("row", bg, key, { title: T, lines: fields.map(f => f[0]) });
    if (fields[0]) fields[0][1].focus();
    return p;
  }
  /* the one-click import of the community Templater's data.json (tpl_templater_import): Templater's keys map 1:1
     onto templater.json; the list of what changes is confirmed first; the trigger and the custom-JS features are
     never imported */
  async function importTemplater() {
    let v;
    try { v = await inv("tpl_templater_import"); } catch (e) { say(errStr(e), "templates"); return; }
    const s = v && v.settings;
    if (!s || typeof s !== "object") { say(tk("tpl-import-none", "No Templater settings found in this vault"), "templates"); return; }
    const lines = [];
    if (s.templates_folder != null) lines.push(tk("tpl-imp-folder", "Template folder: { $folder }", { folder: s.templates_folder || "/" }));
    if (s.trigger_on_file_creation_mode) lines.push(tk("tpl-imp-mode", "Template matching mode: { $mode }", { mode: s.trigger_on_file_creation_mode }));
    for (const x of s.folder_templates || []) lines.push(tk("tpl-imp-ft", "Folder template: { $folder } → { $template }", { folder: x.folder || "/", template: x.template }));
    for (const x of s.file_templates || []) lines.push(tk("tpl-imp-rt", "File regex template: { $regex } → { $template }", { regex: x.regex, template: x.template }));
    for (const x of s.enabled_templates_hotkeys || []) lines.push(tk("tpl-imp-hk", "Template hotkey: { $template }", { template: x }));
    for (const x of s.ignore_folders_on_creation || []) lines.push(tk("tpl-imp-ex", "Excluded folder: { $folder }", { folder: x }));
    const sk = v.skipped || {};
    const nsk = (sk.startup || 0) + (sk.commands || 0) + (sk.scripts ? 1 : 0);
    if (nsk) lines.push(tk("tpl-imp-skipped", "Not imported: { $n } startup templates, user scripts or system commands", { n: String(nsk) }));
    const ok = await confirmList(tk("tpl-import", "Import Templater settings"), lines);
    if (!ok) return;
    const patch = {};
    for (const k of Object.keys(TDEF)) if (own(s, k)) patch[k] = s[k];
    await tset(patch);
    st.last = "imported"; say(tk("tpl-imported", "Templater settings imported"), "templates"); ut();
  }
  function confirmList(title, lines) {
    const { bg, card } = shell("import", title);
    const ul = document.createElement("ul"); ul.className = "ostpl-ops";
    for (const t of lines) { const li = document.createElement("li"); li.textContent = t; ul.appendChild(li); }
    const bs = document.createElement("div"); bs.className = "modal-button-container";
    const no = btn("ostpl-cancel", tk("tpl-cancel", "Cancel"), () => close(false)), yes = btn("mod-cta ostpl-apply", tk("tpl-apply", "Apply"), () => close(true));
    bs.append(no, yes); card.append(ul, bs);
    const key = ev => {
      if (ev.key === "Escape") { stop(ev); close(false); }
      else if (ev.key === "Enter") { stop(ev); close(document.activeElement === yes); }
    };
    const p = openDlg("import", bg, key, { lines });
    no.focus();
    return p.then(x => x === true);
  }
  /* PARITY 7.2: arming the trigger — title = the setting's name, the risk text, the orange trust sentence, the
     device-only line, checkbox "I understand the risks"; "Enable" (mod-cta) stays disabled until it is ticked */
  function confirmTrigger() {
    const { bg, card } = shell("trigger", tk("tpl-set-trigger", "Trigger Templater on new file creation"));
    const c = document.createElement("div"); c.className = "modal-content";
    const p1 = document.createElement("p"); p1.textContent = tk("tpl-trig-risk", "This can be dangerous if you create new files with unknown / unsafe content on creation. Make sure that every new file's content is safe on creation.");
    const p2 = document.createElement("p"); p2.className = "mod-warning ostpl-warn"; p2.textContent = tk("tpl-trig-trust", "Only enable this if you trust the current and future contents of this vault, including files you may later download, copy, or sync from other people.");
    const p3 = document.createElement("p"); p3.textContent = tk("tpl-trig-device", "This setting is stored on this device only; enable it separately on each device where you use this vault.");
    c.append(p1, p2, p3);
    const foot = document.createElement("div"); foot.className = "modal-button-container ostpl-trigfoot";
    const lab = document.createElement("label"); lab.className = "ostpl-ack";
    const cb = document.createElement("input"); cb.type = "checkbox"; cb.className = "ostpl-ackbox";
    lab.append(cb, document.createTextNode(" " + tk("tpl-trig-ack", "I understand the risks")));
    const yes = btn("mod-cta ostpl-apply", tk("tpl-enable", "Enable"), () => { if (cb.checked) close(true); });
    yes.disabled = true;
    cb.addEventListener("change", () => { yes.disabled = !cb.checked; ut(); });
    const no = btn("ostpl-cancel", tk("tpl-cancel", "Cancel"), () => close(false));
    foot.append(lab, yes, no);
    card.append(c, foot);
    const key = ev => { if (ev.key === "Escape") { stop(ev); close(false); } };
    const p = openDlg("trigger", bg, key, { lines: [p1.textContent.slice(0, 40)] });
    cb.focus();
    return p.then(v => v === true);
  }

  /* census (gate phase tpl): [tpl:on=|trig=|ft=|rt=|mode=|aj=|hl=|live=|last=|n=|cur=|focus=|ops=|why=|folder=|sub=] and,
     while a dialog is open, [modal:tpl<kind>] [tplm:<title>|<rows or lines>|sel=|picked=] [tplbtn:<class>@x,y ...] */
  const q = s => String(s == null ? "" : s).replace(/[[\]|]/g, "_").slice(0, 80);
  /*#census-fn*/
  function tok() {
    let t = " [tpl:on=" + (on() ? 1 : 0) + "|trig=" + (rec.trigger ? 1 : 0) + "|ft=" + tget("folder_templates").length + "|rt=" + tget("file_templates").length +
      "|ex=" + tget("ignore_folders_on_creation").length + "|hk=" + tget("enabled_templates_hotkeys").length + "|mode=" + tget("trigger_on_file_creation_mode") +
      "|aj=" + (tget("auto_jump_to_cursor") ? 1 : 0) + "|hl=" + (hlOn() ? 1 : 0) + "|live=" + (templaterLive() ? 1 : 0) +
      "|last=" + st.last + "|n=" + st.n + "|cur=" + st.cursor + "|focus=" + (st.focus || "-") + "|ops=" + (st.ops || "-") + "|why=" + q(st.why) + "|folder=" + q(folder()) + "|sub=" + (sub || "-") +
      "|hlc=" + document.querySelectorAll(".cm-templater-command").length + "|il=" + document.querySelectorAll(".templater-inline").length + "]";
    // PARITY 2.1: the ribbon button (centre, label, last in the ribbon or not)
    if (rib && rib.isConnected && !rib.hidden) {
      const rr = rib.getBoundingClientRect();
      t += " [tplrib:" + Math.round(rr.left + rr.width / 2) + "," + Math.round(rr.top + rr.height / 2) + "," + q(rib.getAttribute("aria-label")) + "," + (rib.parentNode.lastElementChild === rib ? "last" : "notlast") + "]";
    }
    if (modal) {
      const rows = modal.rows ? modal.rows.slice(0, 12).map(q).join(";") : modal.lines ? modal.lines.map(q).join(";") : "";
      t += " [modal:tpl" + modal.kind + "] [tplm:" + q(modal.title) + "|" + rows + "|sel=" + (modal.sel == null ? "-" : modal.sel) + "|picked=" + (modal.picked ? modal.picked.join(",") : "-") + "]";
      const bs = [...modal.bg.querySelectorAll("button, input, textarea, .ostpl-x, .ostpl-clear")].map(b => {
        const r = b.getBoundingClientRect();
        return (String(b.className).split(" ").find(c => c.startsWith("ostpl-")) || b.tagName.toLowerCase()) + (b.disabled ? ":dis" : "") + "@" + Math.round(r.left + r.width / 2) + "," + Math.round(r.top + r.height / 2);
      });
      t += " [tplbtn:" + bs.join(" ") + "]";
    }
    return t;
  }
  /*#census*/if (typeof CENSUS !== "undefined" && Array.isArray(CENSUS)) CENSUS.push(() => (TPL ? TPL.tok() : ""));/*#/census*/
  if (ip && ip.plugins) ip.plugins.templates = plugin;
  TPL = Object.freeze({ plugin, cfg, tget, tset, boot, on, insertTemplate, createFromTemplate, replaceInFile, jumpToNextCursor, markers, onCreated, buildSettings, templaterLive, tok,
    hlExt, hlSync, noEditor, rec: () => cleanRec(rec), isModal: () => !!modal });
}
