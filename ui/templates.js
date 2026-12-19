// SPDX-License-Identifier: GPL-3.0-or-later
/* goal tpl-ui: the Templates core plugin — insert a template into the active note or create a new note from one,
   with the Templater-compatible syntax (<% %>, <%* %>, tp.*) rendered by our own interpreter in Rust (src-tauri/src/tpl,
   commands in src-tauri/src/tplcmd.rs) and stock's core tokens ({{title}} {{date}} {{time}} {{date:FMT}} {{time:FMT}}).
   Independent implementation, written from Templater's public documentation and black-box behaviour; no Templater
   source code is used. Works in restricted vaults (no eval anywhere: the template language is interpreted in Rust).
   - On / off: app.internalPlugins.plugins.templates, the vault's core-plugins.json "templates" (no key = ON, stock's
     default; a switch writes it). Off = the two commands are hidden; nothing else changes.
   - Options: <vault>/.obsidian/templates.json, stock's file and keys (folder, dateFormat, timeFormat), merged through
     settings_model vcfg (settings.rs: vault-confined values). instance.options is the live object (plugins such as
     Kanban read instance.options.folder).
   - Triggers ("Trigger on new note creation" + folder templates): OFF by default and stored OUTSIDE the vault (app
     store, ls_set "<vault id>-templates"), so a vault that arrives by sync cannot switch them on. They fire only for
     notes this app created through a user action (main.js tplCreated call sites), never for files the watcher, a
     sync client or git brought in, and never while the community Templater runs in this vault (it owns <% %> there).
     Startup templates are not supported.
   - A render either yields the WHOLE output or nothing: a refused construct (construct + line + class), a limit, a
     runtime error or a cancelled prompt / suggester shows a notice and inserts / creates nothing. File operations
     (tp.file.rename / move / create_new) are listed in ONE confirmation dialog and applied only after "Apply"
     (tpl_apply_ops: vault-confined, never overwrites).
   - Output goes into the editor as TEXT (CodeMirror transaction / note file), never as HTML.
   Names, labels and template text only reach the DOM through textContent.
   Loaded BEFORE main.js: main.js globals (inv, state, fg, curOf, Ed, say, errStr, flushSave, createNote, writeNote,
   afterWrite, applyRename, mkTab, loadActive, refreshTree, notesCache, groups, edInsertable, fuzzy, updateTitle,
   I18N) are read at call time only. Census: [tpl:on=|trig=|ft=|live=|last=|n=] [modal:tpl<kind>] [tplm:...] */
var TPL = null;
{
  const host = window.__osPluginHost, ip = host && host.app && host.app.internalPlugins;
  const tk = (id, en, a) => (typeof I18N !== "undefined" && I18N.tk ? I18N.tk(id, en, a) : en);
  const ut = () => { if (typeof updateTitle === "function" && typeof state !== "undefined" && state) updateTitle(); };
  const own = (o, k) => Object.prototype.hasOwnProperty.call(o, k);
  const DEF = Object.freeze({ folder: "", dateFormat: "", timeFormat: "" });
  const TEMPLATER_ID = "templater-obsidian";
  const MAX_ROUNDS = 21;   // the engine allows 20 prompts per render; one more round returns the result
  const file = {};         // templates.json as last read / written
  const options = {};      // instance.options (live): the stock keys present in the file
  const syncOpts = () => { for (const k of Object.keys(DEF)) { if (own(file, k)) options[k] = file[k]; else delete options[k]; } };
  let rec = { trigger: false, folderTemplates: [] };   // app-side trigger record (see header)
  let vid = null, gen = 0, onGen = 0, cfgGen = 0, wq = Promise.resolve(), cq = Promise.resolve();
  let modal = null;        // the open dialog: { kind, bg, done, ... }
  let uid = 0;             // element ids for aria wiring
  const st = { last: "-", n: 0, cursor: -1, ops: "", why: "-" };   // census: last outcome, renders done, caret offset placed
  let pendingCursor = null;   // a trigger-rendered note's caret, placed when that note is the active tab

  const vinv = (f, patch) => inv("settings_model", { vcfg: patch === undefined ? { file: f } : { file: f, patch } });
  const plugin = {
    id: "templates",
    enabled: false,
    _loaded: false,
    instance: { id: "templates", name: "Templates", description: "Insert templates into the active note.", defaultOn: true, options },
    async load() { this._loaded = true; sync(); },
    async unload() { this._loaded = false; sync(); },
    async enable() { return setOn(true); },
    async disable() { return setOn(false); },
    async toggle(on) { return setOn(!!on); },
  };
  const on = () => !!(plugin.enabled && plugin._loaded);
  /* PARITY (Templater 2.26.0 run1): ONE ribbon icon, the "<%" glyph, last in the ribbon; a click opens the insert
     template picker. Shown while the plugin is on and the community Templater is NOT running in the vault (it shows its
     own). Built on first sync (the #ribbon element exists by then) and moved to the end on every sync. */
  let rib = null;
  function syncRib() {
    const rb = document.getElementById("ribbon");
    if (!rb) return;
    if (!rib) {
      rib = document.createElement("button");
      rib.id = "tplribbonbtn"; rib.type = "button";
      rib.innerHTML = '<svg class="templater-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 6 3 12l6 6"/><circle cx="14" cy="8" r="1.6"/><circle cx="20" cy="16" r="1.6"/><path d="M21 6 13 18"/></svg>';
      rib.addEventListener("click", () => { insertTemplate().catch(e => console.error("[templates] ribbon:", e)); });
    }
    const label = tk("tpl-ribbon", "Insert template");
    rib.title = label; rib.setAttribute("aria-label", label);
    rib.hidden = !on() || templaterLive();
    if (rb.lastElementChild !== rib) rb.appendChild(rib);
  }
  function sync() { if (ip && ip.config) ip.config.templates = !!plugin.enabled; if (!on()) close(null); syncRib(); ut(); }
  async function setOn(v) {
    plugin.enabled = !!v; sync();
    if (!plugin._loaded) await plugin.load();
    if (typeof state === "undefined" || !state) return;
    onGen++;
    cq = cq.then(() => vinv("core-plugins", { templates: !!v })).catch(e => say(tk("tpl-name", "Templates") + ": " + errStr(e), "templates"));
    await cq;
  }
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
        say(tk("tpl-err-settings", "Templates settings not saved: { $error }", { error: errStr(e) }), "templates");
        return vinv("templates").then(v => { for (const k of Object.keys(file)) delete file[k]; if (v && typeof v === "object") Object.assign(file, v); syncOpts(); ut(); }, () => {});
      });
      return wq;
    },
  });
  Object.defineProperty(plugin, "cfg", { value: cfg, enumerable: false });

  /* the app-side record: {trigger, folderTemplates}, typed back to its shape (a hand-edited store cannot inject) */
  function cleanRec(r) {
    const o = { trigger: !!(r && r.trigger === true), folderTemplates: [] };
    const a = r && Array.isArray(r.folderTemplates) ? r.folderTemplates : [];
    for (const x of a.slice(0, 200)) if (x && typeof x === "object") o.folderTemplates.push({ folder: String(x.folder == null ? "" : x.folder).slice(0, 1024), template: String(x.template == null ? "" : x.template).slice(0, 1024) });
    return o;
  }
  async function saveRec() {
    if (!vid) { try { vid = await inv("vault_id", { mint: true }); } catch (_) { vid = null; } }
    if (!vid) { say(tk("tpl-err-store", "Templates: this setting could not be stored"), "templates"); return; }
    try { await inv("ls_set", { key: vid + "-templates", value: rec }); } catch (e) { say(tk("tpl-err-store", "Templates: this setting could not be stored") + " (" + errStr(e) + ")", "templates"); }
  }
  function setRec(patch) { rec = cleanRec(Object.assign({}, rec, patch)); ut(); return saveRec(); }

  async function boot() {   // enterVault: core-plugins.json decides on/off, templates.json the options, the app store the triggers
    const g = ++gen, g0 = onGen, c0 = cfgGen;
    vid = null; rec = cleanRec(null); pendingCursor = null;
    const [core, tj] = await Promise.all([vinv("core-plugins").catch(() => ({})), vinv("templates").catch(() => ({}))]);
    try { vid = await inv("vault_id", { mint: false }); } catch (_) { vid = null; }
    let r = null;
    if (vid) { try { r = await inv("ls_get", { key: vid + "-templates" }); } catch (_) { r = null; } }
    if (g !== gen) return;
    rec = cleanRec(r);
    if (cfgGen === c0) { for (const k of Object.keys(file)) delete file[k]; if (tj && typeof tj === "object") Object.assign(file, tj); syncOpts(); }
    const c = core && typeof core === "object" ? core.templates : undefined;
    if (onGen === g0) plugin.enabled = typeof c === "boolean" ? c : true;
    await plugin.load();
    sync();
  }

  /* the community Templater is running in this vault: it owns <% %> here, our triggers stay off (commands still work:
     they are explicit user actions on a template the user picked) */
  function templaterLive() {
    try { const p = host && host.app && host.app.plugins; return !!(p && ((typeof p.getPlugin === "function" && p.getPlugin(TEMPLATER_ID)) || (p.enabledPlugins && p.enabledPlugins.has && p.enabledPlugins.has(TEMPLATER_ID)))); } catch (_) { return false; }
  }

  /* ---- dialogs: picker, prompt, suggester, ops confirmation. One at a time; Escape / outside click = cancel ---- */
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
  function shell(kind, title) {
    close(null);
    const bg = document.createElement("div"); bg.className = "ostpl-bg modal-container";
    const card = document.createElement("div"); card.className = "ostpl-modal modal"; card.setAttribute("role", "dialog"); card.setAttribute("aria-modal", "true"); card.dataset.tpl = kind;
    if (title) { const h = document.createElement("div"); h.className = "modal-title"; h.id = "ostpl-t" + (++uid); h.textContent = title; card.appendChild(h); card.setAttribute("aria-labelledby", h.id); }
    bg.appendChild(card);
    bg.addEventListener("mousedown", ev => { if (ev.target === bg) { ev.preventDefault(); close(null); } });
    return { bg, card };
  }
  function open(kind, bg, key0, extra) {
    return new Promise(res => {
      const card = bg.firstElementChild;
      const key = ev => { if (!trapTab(card, ev)) key0(ev); };
      modal = Object.assign({ kind, bg, key, done: res, prev: document.activeElement }, extra || {});
      document.addEventListener("keydown", key, true);
      document.body.appendChild(bg);
      ut();
    });
  }
  const btn = (cls, txt, fn) => { const b = document.createElement("button"); b.type = "button"; b.className = cls; b.textContent = txt; b.addEventListener("click", fn); return b; };
  const label = p => String(p).replace(/\.md$/i, "");

  /* a fuzzy list: items [{label, value}], returns the picked value(s) or null. multi: Enter toggles, Ctrl+Enter / Done
     finishes (multi_suggester) */
  function chooser(kind, title, placeholder, items, multi) {
    const { bg, card } = shell(kind, title);
    const inp = document.createElement("input"); inp.type = "text"; inp.className = "ostpl-input prompt-input"; inp.placeholder = placeholder || ""; inp.spellcheck = false; inp.autocomplete = "off";
    const list = document.createElement("div"); list.className = "ostpl-list prompt-results";
    // PR #620 review: listbox semantics for assistive technology
    const lid = "ostpl-l" + (++uid);
    list.id = lid; list.setAttribute("role", "listbox"); if (multi) list.setAttribute("aria-multiselectable", "true");
    inp.setAttribute("role", "combobox"); inp.setAttribute("aria-expanded", "true"); inp.setAttribute("aria-controls", lid); inp.setAttribute("aria-autocomplete", "list");
    inp.setAttribute("aria-label", title || placeholder || "");
    card.append(inp, list);
    const picked = new Set();
    let shown = [], sel = 0;
    const paint = () => {
      const q = inp.value.trim();
      shown = items.map((it, i) => [q ? fuzzy(q, it.label) : 0, i]).filter(([s]) => s >= 0).sort((a, b) => a[0] - b[0] || a[1] - b[1]).map(([, i]) => i).slice(0, 200);
      if (sel >= shown.length) sel = Math.max(0, shown.length - 1);
      list.replaceChildren(); inp.removeAttribute("aria-activedescendant");
      shown.forEach((i, j) => {
        const d = document.createElement("div"); d.className = "ostpl-item suggestion-item" + (j === sel ? " is-selected" : "") + (picked.has(i) ? " ostpl-picked" : "");
        d.textContent = (multi ? (picked.has(i) ? "✓ " : " ") : "") + items[i].label;
        d.id = lid + "-" + j; d.setAttribute("role", "option");
        d.setAttribute("aria-selected", String(multi ? picked.has(i) : j === sel));
        if (j === sel) inp.setAttribute("aria-activedescendant", d.id);
        d.addEventListener("mousedown", ev => { ev.preventDefault(); sel = j; choose(); });
        list.appendChild(d);
      });
      if (!shown.length) { const d = document.createElement("div"); d.className = "ostpl-empty suggestion-empty"; d.textContent = tk("tpl-none-match", "No match"); list.appendChild(d); }
      if (modal && modal.bg === bg) { modal.rows = shown.map(i => items[i].label); modal.sel = sel; modal.picked = [...picked]; ut(); }
    };
    const choose = () => {
      if (!shown.length) return;
      const i = shown[sel];
      if (!multi) return close(items[i].value);
      if (picked.has(i)) picked.delete(i); else picked.add(i);
      paint();
    };
    const finish = () => close([...picked].sort((a, b) => a - b).map(i => items[i].value));
    if (multi) { const bs = document.createElement("div"); bs.className = "modal-button-container"; bs.appendChild(btn("mod-cta ostpl-done", tk("tpl-done", "Done"), finish)); card.appendChild(bs); }
    const key = ev => {
      if (ev.key === "Escape") { ev.preventDefault(); ev.stopPropagation(); close(null); }
      else if (ev.key === "Enter") { ev.preventDefault(); ev.stopPropagation(); if (multi && (ev.ctrlKey || ev.metaKey)) finish(); else choose(); }
      else if (ev.key === "ArrowDown" || ev.key === "ArrowUp") { ev.preventDefault(); ev.stopPropagation(); if (shown.length) { sel = (sel + (ev.key === "ArrowDown" ? 1 : shown.length - 1)) % shown.length; paint(); } }
    };
    inp.addEventListener("input", () => { sel = 0; paint(); });
    const p = open(kind, bg, key, { title, rows: [], sel: 0, picked: [] });
    paint(); inp.focus();
    return p;
  }
  function promptBox(tpl, text, def, multiline) {
    const { bg, card } = shell("prompt", tk("tpl-asks", "Template { $name } asks:", { name: label(tpl) }));
    const q = document.createElement("div"); q.className = "modal-content ostpl-q"; q.textContent = text || "";
    const inp = document.createElement(multiline ? "textarea" : "input");
    if (!multiline) inp.type = "text";
    inp.className = "ostpl-input"; inp.spellcheck = false; inp.value = def == null ? "" : String(def);
    const bs = document.createElement("div"); bs.className = "modal-button-container";
    bs.append(btn("ostpl-cancel", tk("tpl-cancel", "Cancel"), () => close(null)), btn("mod-cta ostpl-ok", tk("tpl-ok", "OK"), () => close(inp.value)));
    card.append(q, inp, bs);
    const key = ev => {
      if (ev.key === "Escape") { ev.preventDefault(); ev.stopPropagation(); close(null); }
      else if (ev.key === "Enter" && (!multiline || ev.ctrlKey || ev.metaKey)) { ev.preventDefault(); ev.stopPropagation(); close(inp.value); }
    };
    const p = open("prompt", bg, key, { title: text || "", input: inp });
    inp.focus(); if (inp.select) inp.select();
    return p;
  }
  /* ONE dialog listing every file operation with its paths; resolves true only on "Apply" */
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
      if (ev.key === "Escape") { ev.preventDefault(); ev.stopPropagation(); close(false); }
      else if (ev.key === "Enter") { ev.preventDefault(); ev.stopPropagation(); close(document.activeElement === yes); }
      else if (ev.key === "Tab") { ev.preventDefault(); ev.stopPropagation(); (document.activeElement === yes ? no : yes).focus(); }
    };
    const p = open("ops", bg, key, { lines });
    no.focus();   // the safe default: Enter on the opened dialog cancels
    return p.then(v => v === true);
  }

  /* ---- render loop: NeedInput -> dialog -> replay with one more answer; anything but "done" inserts nothing ---- */
  function nowTm() {
    const d = new Date();
    return { y: d.getFullYear(), mo: d.getMonth() + 1, d: d.getDate(), h: d.getHours(), mi: d.getMinutes(), s: d.getSeconds(), ms: d.getMilliseconds(), off: -d.getTimezoneOffset(), epoch_ms: d.getTime() };
  }
  function refusedText(tpl, r) {
    const rs = (r.refusals || []).slice(0, 3).map(x => tk("tpl-refusal", "{ $construct } (line { $line }, { $class })", { construct: String(x.construct).slice(0, 80), line: String(x.line), class: String(x.class) }));
    const more = (r.refusals || []).length > 3 ? " …" : "";
    return tk("tpl-refused", "Template { $name } was not inserted: it uses features Opensidian does not run: { $list }", { name: label(tpl), list: rs.join("; ") + more });
  }
  function fail(kind, msg, why) { st.last = kind; st.why = why || "-"; say(msg, "templates"); ut(); }
  async function render(tpl, target, content, selection, mode, active) {
    const tm = nowTm(), answers = [];   // the clock is pinned for the whole round trip: a replay sees the same "now"
    for (let i = 0; i < MAX_ROUNDS; i++) {
      let r;
      try { r = await inv("tpl_render", { req: { template: tpl, target, content, selection, active: active || null, tm, answers, mode } }); }
      catch (e) { fail("error", tk("tpl-error", "Template { $name } failed: { $error }", { name: label(tpl), error: errStr(e) })); return null; }
      if (!r || typeof r !== "object") { fail("error", tk("tpl-error", "Template { $name } failed: { $error }", { name: label(tpl), error: "?" })); return null; }
      if (r.kind === "done") return r;
      if (r.kind === "refused") { fail("refused", refusedText(tpl, r), (r.refusals || []).slice(0, 3).map(x => String(x.class) + "@" + String(x.line)).join(",")); return null; }
      if (r.kind === "error") {
        const m = r.line ? tk("tpl-error-line", "Template { $name } failed at line { $line }: { $error }", { name: label(tpl), line: String(r.line), error: String(r.msg) })
          : tk("tpl-error", "Template { $name } failed: { $error }", { name: label(tpl), error: String(r.msg) });
        fail(r.limit ? "limit" : "error", m); return null;
      }
      if (r.kind !== "need") { fail("error", tk("tpl-error", "Template { $name } failed: { $error }", { name: label(tpl), error: String(r.kind) })); return null; }
      let a;
      if (r.need === "prompt") {
        const v = await promptBox(tpl, r.prompt, r.default, !!r.multiline);
        if (v == null) { fail("cancel", tk("tpl-cancelled", "Template { $name } cancelled: nothing was inserted", { name: label(tpl) })); return null; }
        a = { t: "Text", v: String(v) };
      } else {
        const labels = Array.isArray(r.labels) ? r.labels.map(String) : [];
        const items = labels.map((l, j) => ({ label: l, value: j }));
        const title = tk("tpl-asks", "Template { $name } asks:", { name: label(tpl) });
        const v = await chooser(r.multi ? "multi" : "suggest", title, r.placeholder || "", items, !!r.multi);
        if (v == null) { fail("cancel", tk("tpl-cancelled", "Template { $name } cancelled: nothing was inserted", { name: label(tpl) })); return null; }
        a = r.multi ? { t: "Picks", v } : { t: "Pick", v };
      }
      answers.push(a);
    }
    fail("limit", tk("tpl-error", "Template { $name } failed: { $error }", { name: label(tpl), error: "too many prompts" }));
    return null;
  }
  async function confirmAndApply(tpl, ops, phase) {   // phase "ask": dialog only; "apply": run the confirmed ops
    if (phase === "ask") {
      if (!ops || !ops.length) return true;
      st.ops = ops.map(o => o.op).join(",");
      const ok = await confirmOps(tpl, ops);
      if (!ok) fail("denied", tk("tpl-ops-denied", "Template { $name } cancelled: no file was changed and nothing was inserted", { name: label(tpl) }));
      return ok;
    }
    if (!ops || !ops.length) return true;
    if (typeof groups === "function") for (const g of groups()) await flushSave(g);
    let res;
    try { res = await inv("tpl_apply_ops", { ops: ops.map(o => ({ op: o.op, from: o.from || null, to: o.to, content: o.content == null ? null : String(o.content) })) }); }
    catch (e) { fail("opsfail", tk("tpl-ops-failed", "Template file operation failed: { $error }", { error: errStr(e) })); return false; }
    let ok = true;
    for (let i = 0; i < res.length; i++) {
      const r = res[i], o = ops[i];
      if (!r.ok) { ok = false; fail("opsfail", tk("tpl-ops-failed", "Template file operation failed: { $error }", { error: o.to + ": " + String(r.msg) })); break; }
      if (o.op === "rename" || o.op === "move") await applyRename(label(o.from), label(o.to));
      else {
        await afterWrite(label(o.to));
        if (o.open) { const g = fg(); g.tabs.push(mkTab(label(o.to))); g.active = g.tabs.length - 1; await loadActive(g); }
      }
    }
    if (typeof refreshTree === "function") await refreshTree();
    return ok;
  }
  function placeCursor(g, base, cursors) {
    if (!cursors || !cursors.length || !Ed.cm(g)) return;
    const at = base + cursors[0].at;
    Ed.placeOffset(g, at);
    st.cursor = at;
  }
  /* PARITY (Templater 2.26.0 docs: "navigate between the different cursors using the configured hotkey"): the caret
     goes to the FIRST cursor; every later tp.file.cursor stays in the text as its marker, so "Jump to next cursor
     location" reaches it. r.cursors are UTF-16 offsets (= JS string indices) in jump order; markers go in from the
     end so earlier offsets stay valid. Returns r with output/cursors rewritten (cursors = [first, shifted]). */
  const mark = n => "<% tp.file.cursor(" + String(n == null ? "" : n) + ") %>";
  function keepRest(r) {
    const c = (r && r.cursors) || [];
    if (c.length < 2) return r;
    let out = String(r.output), first = c[0].at;
    const rest = c.slice(1).map((x, i) => ({ at: x.at, n: x.n, i })).sort((x, y) => y.at - x.at || y.i - x.i);
    for (const x of rest) {
      out = out.slice(0, x.at) + mark(x.n) + out.slice(x.at);
      if (x.at < first) first += mark(x.n).length;   // a marker AT the caret goes after it
    }
    return Object.assign({}, r, { output: out, cursors: [{ n: c[0].n, at: first }] });
  }
  const CUR_RE = /<%\s*tp\.file\.cursor\(\s*(\d*)\s*\)\s*%>/g;
  /* "Templates: Jump to next cursor location": the lowest-order cursor marker in the active note (no order first, then
     1, 2, ...; ties: first in the text) is removed and the caret placed there. None left: nothing happens. */
  function jumpToNextCursor() {
    if (!on() || typeof edInsertable !== "function" || !edInsertable()) return false;
    const g = fg(); if (!Ed.cm(g)) return false;
    const text = Ed.text(g); let best = null;
    for (const m of text.matchAll(CUR_RE)) {
      const o = m[1] === "" ? -1 : Number(m[1]);
      if (!best || o < best.o) best = { o, at: m.index, len: m[0].length };
    }
    if (!best) return false;
    Ed.replace(g, { a: Ed.lc(g, best.at), b: Ed.lc(g, best.at + best.len), empty: false }, "", "template");
    Ed.placeOffset(g, best.at);
    st.cursor = best.at; st.last = "jumped"; ut();
    return true;
  }
  /* "Templates: Replace templates in the active file": the note itself is rendered (Templater's overwrite mode, as the
     self-trigger) and replaces its whole text, saved first so the engine reads what the editor shows. */
  async function replaceInFile() {
    if (!on() || typeof edInsertable !== "function" || !edInsertable()) return;
    const g = fg(), t = g.tabs[g.active], name = curOf(g);
    if (!name || !Ed.cm(g)) return;
    await flushSave(g);
    const content = Ed.text(g);
    let r = await render(name + ".md", name + ".md", content, "", 2, name + ".md");
    if (!r) return;
    if (!(await confirmAndApply(name + ".md", r.ops, "ask"))) return;
    if (fg() !== g || g.tabs[g.active] !== t || Ed.text(g) !== content) { fail("stale", tk("tpl-stale", "The note changed while the template ran: nothing was inserted")); return; }
    r = keepRest(r);
    Ed.replace(g, { a: Ed.lc(g, 0), b: Ed.lc(g, content.length), empty: false }, r.output, "template");
    placeCursor(g, 0, r.cursors);
    st.last = "replaced"; st.why = "-"; st.n++; ut();
    if (r.ops && r.ops.length) { await flushSave(g); await confirmAndApply(name + ".md", r.ops, "apply"); }
  }

  async function pickTemplate() {
    const folder = String(cfg.get("folder") || "").trim().replace(/^\/+|\/+$/g, "");
    if (!folder) { fail("nofolder", tk("tpl-no-folder", "Set a template folder first: Settings › Core plugins › Templates")); return null; }
    let r;
    try { r = await inv("tpl_list", { folder }); } catch (e) { fail("nofolder", tk("tpl-folder-err", "Template folder { $folder }: { $error }", { folder, error: errStr(e) })); return null; }
    const list = (r && r.templates) || [];
    if (!list.length) { fail("empty", tk("tpl-folder-empty", "No templates in { $folder }", { folder })); return null; }
    const pre = folder + "/";
    const items = list.map(p => ({ label: label(p.startsWith(pre) ? p.slice(pre.length) : p), value: p }));
    return chooser("pick", null, tk("tpl-pick", "Type the name of a template..."), items, false);
  }

  /* "Templates: Insert template": into the active note at the caret (the selection is replaced, as tp.file.selection
     hands it to the template). The note must be unchanged between the pick and the insert, else nothing goes in. */
  async function insertTemplate(tplPath) {
    if (!on() || typeof edInsertable !== "function" || !edInsertable()) return;
    const g = fg(), t = g.tabs[g.active], name = curOf(g);
    if (!name) return;
    const tpl = tplPath || await pickTemplate();
    if (!tpl) return;
    if (fg() !== g || g.tabs[g.active] !== t || !edInsertable()) return;
    const s = Ed.sel(g); if (!s) return;
    const content = Ed.text(g), selection = s.empty ? "" : Ed.slice(g, s);
    let r = await render(tpl, name + ".md", content, selection, 1, name + ".md");
    if (!r) return;
    if (!(await confirmAndApply(tpl, r.ops, "ask"))) return;
    if (fg() !== g || g.tabs[g.active] !== t || Ed.text(g) !== content) { fail("stale", tk("tpl-stale", "The note changed while the template ran: nothing was inserted")); return; }
    r = keepRest(r);
    const base = Ed.offsetOf(g, s.a);
    Ed.replace(g, s, r.output, "template");
    placeCursor(g, base, r.cursors);
    st.last = "inserted"; st.why = "-"; st.n++; ut();
    if (r.ops && r.ops.length) { await flushSave(g); await confirmAndApply(tpl, r.ops, "apply"); }
  }
  /* "Templates: Create new note from template": a new note "Untitled" (then "Untitled 1", ...) in the active note's
     folder, created O_EXCL with the WHOLE rendered text, then opened */
  async function createFromTemplate(tplPath, folder) {
    if (!on() || typeof state === "undefined" || !state) return;
    const tpl = tplPath || await pickTemplate();
    if (!tpl) return;
    const g = fg(), cur = curOf(g);
    const dir = folder != null ? folder : (cur && cur.includes("/") ? cur.slice(0, cur.lastIndexOf("/")) : "");
    const base = tk("tpl-untitled", "Untitled");
    let name = (dir ? dir + "/" : "") + base;
    for (let i = 1; notesCache.includes(name) && i < 1000; i++) name = (dir ? dir + "/" : "") + base + " " + i;
    let r = await render(tpl, name + ".md", "", "", 0, cur ? cur + ".md" : null);
    if (!r) return;
    if (!(await confirmAndApply(tpl, r.ops, "ask"))) return;
    r = keepRest(r);
    await flushSave(g);
    const c = await createNote(name, r.output);
    if (c === "exists") { fail("exists", tk("tpl-exists", "{ $name } already exists: nothing was created", { name })); return; }
    if (c !== "ok") return;
    if (typeof refreshTree === "function") await refreshTree();
    g.tabs.push(mkTab(name)); g.active = g.tabs.length - 1;
    await loadActive(g);
    placeCursor(g, 0, r.cursors);
    st.last = "created"; st.why = "-"; st.n++; ut();
    if (r.ops && r.ops.length) await confirmAndApply(tpl, r.ops, "apply");
  }
  /* a note THIS app just created through a user action (main.js tplCreated): the trigger, if the user turned it on.
     An empty note gets its folder's template; a note created WITH text (e.g. a daily note from its template) is
     rendered as a template itself when it holds <% %>. Written only if the file still holds what was read. */
  async function onCreated(name) {
    if (!on() || !rec.trigger || templaterLive()) return;
    let d;
    try { d = await inv("tpl_trigger", { note: name + ".md", templaterLive: templaterLive() }); } catch (_) { return; }
    if (!d || d.mode === "off") return;
    const content = await inv("read_note", { name }).catch(() => null);
    if (content == null) return;
    let tpl, mode;
    if (content.trim() === "" && d.mode === "folder") { tpl = d.template; mode = 0; }
    else if (content.includes("<%")) { tpl = name + ".md"; mode = 2; }
    else return;
    let r = await render(tpl, name + ".md", content, "", mode, name + ".md");
    if (!r) return;
    if (!(await confirmAndApply(tpl, r.ops, "ask"))) return;
    r = keepRest(r);
    const now = await inv("read_note", { name }).catch(() => null);
    if (now !== content) { fail("stale", tk("tpl-stale", "The note changed while the template ran: nothing was inserted")); return; }
    try { await writeNote(name, r.output); } catch (e) { fail("error", tk("tpl-error", "Template { $name } failed: { $error }", { name: label(tpl), error: errStr(e) })); return; }
    st.last = "triggered"; st.why = "-"; st.n++;
    pendingCursor = r.cursors && r.cursors.length ? { name, at: r.cursors[0].at, text: r.output, t: Date.now() } : null;
    if (pendingCursor) setTimeout(noteShown, 150);
    ut();
    if (r.ops && r.ops.length) await confirmAndApply(tpl, r.ops, "apply");
  }
  /* the trigger-rendered note becomes the active tab (its creator opens it right after onCreated) -> its caret, once,
     when the editor holds exactly the rendered text; polled every 150 ms for at most 5 s */
  function noteShown() {
    const p = pendingCursor;
    if (!p || Date.now() - p.t > 5000) { pendingCursor = null; return; }
    const g = typeof state !== "undefined" && state ? fg() : null;
    if (!g || curOf(g) !== p.name || !Ed.cm(g) || Ed.text(g) !== p.text) { setTimeout(noteShown, 150); return; }
    pendingCursor = null;
    placeCursor(g, 0, [{ at: p.at }]);
    ut();
  }

  /* ---- Settings > Core plugins > Templates ---- */
  function buildSettings(pg, h) {   // h = settings.js helpers { el, row, toggle, rebuild }
    let c = null, n = 0;
    const head = t => { pg.appendChild(h.el("div", "ssec", t)); c = h.el("div", "scard"); pg.appendChild(c); };
    const text = (ctl, val, ph, onv, w) => {
      const f = h.el("input", "sctl text live");
      f.type = "text"; f.spellcheck = false; f.autocomplete = "off"; f.placeholder = ph; f.value = val; f.dataset.tplsp = ctl;
      f.style.cssText = "width:" + (w || 220) + "px;color:var(--text-chrome);background:var(--bg-surface)";
      f.onmousedown = ev => ev.stopPropagation();
      f.onkeydown = ev => { if (ev.key === "Escape") { f.blur(); return; } ev.stopPropagation(); if (ev.key === "Enter") f.blur(); };
      let tm = 0;
      const commit = () => { if (!tm) return; clearTimeout(tm); tm = 0; onv(f.value); };
      f.oninput = () => { clearTimeout(tm); tm = setTimeout(() => { tm = -1; commit(); }, 300); };
      f.onblur = commit;
      return f;
    };
    const r = (label, desc, ctl, dis) => { n++; return h.row(c, label, desc, [].concat(ctl || []), !!dis); };
    head(tk("tpl-sh-general", "General"));
    r(tk("tpl-set-folder", "Template folder location"), tk("tpl-set-folder-desc", "Files in this folder will be available as templates."),
      text("folder", cfg.get("folder"), tk("tpl-ph-folder", "Example: folder 1/folder 2"), v => cfg.set({ folder: v })));
    r(tk("tpl-set-date", "Date format"), tk("tpl-set-date-desc", "{{date}} in the template file will be replaced with this value."),
      text("date", cfg.get("dateFormat"), "YYYY-MM-DD", v => cfg.set({ dateFormat: v })));
    r(tk("tpl-set-time", "Time format"), tk("tpl-set-time-desc", "{{time}} in the template file will be replaced with this value."),
      text("time", cfg.get("timeFormat"), "HH:mm", v => cfg.set({ timeFormat: v })));
    head(tk("tpl-sh-auto", "Automatic templates"));
    const live = templaterLive();
    if (live) { const d = h.el("div", "sdesc ostpl-coexist", tk("tpl-coexist", "The community Templater plugin is enabled in this vault, so it handles new notes. The automatic templates below stay off to avoid rendering a note twice.")); d.dataset.tplsp = "coexist"; c.appendChild(d); }
    // coexistence: while the community Templater runs here the switch is inert (onCreated also refuses), so a click
    // cannot arm a second renderer behind the user's back
    const tg = h.toggle(!!rec.trigger && !live, () => { if (live) return; setRec({ trigger: !rec.trigger }).then(() => h.rebuild()); });
    tg.dataset.tplsp = "trigger";
    // PR #620 review: inert for keyboard and assistive technology too, not only visually
    if (live) { tg.tabIndex = -1; tg.setAttribute("aria-disabled", "true"); tg.onkeydown = null; }
    r(tk("tpl-set-trigger", "Trigger on new note creation"), tk("tpl-set-trigger-desc", "Render templates when you create a note in this app: a folder template for an empty note, or the note itself when it contains template commands. Off by default. Saved on this device only, never in the vault, and never applied to files that arrive by sync."), tg, live);
    head(tk("tpl-sh-folder", "Folder templates"));
    const ft = rec.folderTemplates;
    ft.forEach((x, i) => {
      const fi = text("ftf" + i, x.folder, tk("tpl-ph-ffolder", "Folder"), v => { const a = rec.folderTemplates.slice(); a[i] = { folder: v, template: a[i].template }; setRec({ folderTemplates: a }); }, 150);
      const ti = text("ftt" + i, x.template, tk("tpl-ph-ftemplate", "Template file, e.g. Templates/Meeting.md"), v => { const a = rec.folderTemplates.slice(); a[i] = { folder: a[i].folder, template: v }; setRec({ folderTemplates: a }); }, 200);
      const del = h.el("button", "sbtn ostpl-del", tk("tpl-remove", "Remove")); del.type = "button"; del.dataset.tplsp = "ftdel" + i;
      del.onclick = () => { const a = rec.folderTemplates.slice(); a.splice(i, 1); setRec({ folderTemplates: a }).then(() => h.rebuild()); };
      // PR #620 review: the row wraps / shrinks its controls on narrow panes (.ostpl-ftrow)
      r(tk("tpl-set-ft", "Folder template { $n }", { n: String(i + 1) }), "", [fi, ti, del]).classList.add("ostpl-ftrow");
    });
    const add = h.el("button", "sbtn mod-cta", tk("tpl-add-ft", "Add folder template")); add.type = "button"; add.dataset.tplsp = "ftadd";
    add.onclick = () => { setRec({ folderTemplates: rec.folderTemplates.concat([{ folder: "", template: "" }]) }).then(() => h.rebuild()); };
    r(tk("tpl-set-ftadd", "New folder template"), tk("tpl-set-ftadd-desc", "Notes created in a folder get its template (the deepest matching folder wins; an empty folder means the whole vault). Used only while the trigger is on."), add);
    head(tk("tpl-sh-import", "Templater"));
    const imp = h.el("button", "sbtn", tk("tpl-import", "Import Templater settings")); imp.type = "button"; imp.dataset.tplsp = "import";
    imp.onclick = () => importTemplater().then(() => h.rebuild());
    r(tk("tpl-set-import", "Import from the community Templater plugin"), tk("tpl-set-import-desc", "Copies the template folder and the folder templates from Templater's settings in this vault. You confirm before anything changes. Startup templates, user scripts and system commands are not imported."), imp);
    return n;
  }
  async function importTemplater() {
    let v;
    try { v = await inv("tpl_templater_import"); } catch (e) { fail("import", errStr(e)); return; }
    if (!v) { fail("import", tk("tpl-import-none", "No Templater settings found in this vault")); return; }
    const lines = [];
    if (v.folder) lines.push(tk("tpl-imp-folder", "Template folder: { $folder }", { folder: v.folder }));
    for (const x of v.folderTemplates || []) lines.push(tk("tpl-imp-ft", "Folder template: { $folder } → { $template }", { folder: x.folder || "/", template: x.template }));
    if (v.trigger) lines.push(tk("tpl-imp-trigger", "Trigger on new note creation: on"));
    const sk = v.skipped || {};
    if (sk.startup || sk.commands) lines.push(tk("tpl-imp-skipped", "Not imported: { $n } startup templates or system commands", { n: String((sk.startup || 0) + (sk.commands || 0)) }));
    if (!lines.length) { fail("import", tk("tpl-import-none", "No Templater settings found in this vault")); return; }
    const ok = await confirmList(tk("tpl-import", "Import Templater settings"), lines);
    if (!ok) return;
    if (v.folder) await cfg.set({ folder: v.folder });
    const patch = {};
    if ((v.folderTemplates || []).length) patch.folderTemplates = v.folderTemplates;
    if (v.trigger) patch.trigger = true;
    if (Object.keys(patch).length) await setRec(patch);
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
      if (ev.key === "Escape") { ev.preventDefault(); ev.stopPropagation(); close(false); }
      else if (ev.key === "Enter") { ev.preventDefault(); ev.stopPropagation(); close(document.activeElement === yes); }
    };
    const p = open("import", bg, key, { lines });
    no.focus();
    return p.then(x => x === true);
  }

  /* census (gate phase tpl): [tpl:on=|trig=|ft=|live=|last=|n=|cur=|ops=|why=<class@line,..>] and, while a dialog is open,
     [modal:tpl<kind>] [tplm:<title>|<rows or lines>|sel=] [tplbtn:<class>@x,y ...] */
  const q = s => String(s == null ? "" : s).replace(/[[\]|]/g, "_").slice(0, 80);
  function tok() {
    let t = " [tpl:on=" + (on() ? 1 : 0) + "|trig=" + (rec.trigger ? 1 : 0) + "|ft=" + rec.folderTemplates.length + "|live=" + (templaterLive() ? 1 : 0) +
      "|last=" + st.last + "|n=" + st.n + "|cur=" + st.cursor + "|ops=" + (st.ops || "-") + "|why=" + q(st.why) + "|folder=" + q(cfg.get("folder")) + "]";
    if (modal) {
      const rows = modal.rows ? modal.rows.slice(0, 12).map(q).join(";") : modal.lines ? modal.lines.map(q).join(";") : "";
      t += " [modal:tpl" + modal.kind + "] [tplm:" + q(modal.title) + "|" + rows + "|sel=" + (modal.sel == null ? "-" : modal.sel) + "|picked=" + (modal.picked ? modal.picked.join(",") : "-") + "]";
      const bs = [...modal.bg.querySelectorAll("button, input, textarea")].map(b => {
        const r = b.getBoundingClientRect();
        return (b.className.split(" ").find(c => c.startsWith("ostpl-")) || b.tagName.toLowerCase()) + "@" + Math.round(r.left + r.width / 2) + "," + Math.round(r.top + r.height / 2);
      });
      t += " [tplbtn:" + bs.join(" ") + "]";
    }
    return t;
  }
  if (typeof CENSUS !== "undefined" && Array.isArray(CENSUS)) CENSUS.push(() => (TPL ? TPL.tok() : ""));
  if (ip && ip.plugins) ip.plugins.templates = plugin;
  TPL = Object.freeze({ plugin, cfg, boot, on, insertTemplate, createFromTemplate, replaceInFile, jumpToNextCursor, keepRest, onCreated, buildSettings, templaterLive, tok,
    rec: () => cleanRec(rec), isModal: () => !!modal });
}
