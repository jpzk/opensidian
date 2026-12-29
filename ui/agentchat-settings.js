// SPDX-License-Identifier: GPL-3.0-or-later
/* agent-core: Settings › Agent (design §4), the options pane of the "agent-chat" core plugin (pane id
   "agentchat"; the MCP pane keeps "agent"). Everything is read from agentchat_cfg_get (Rust; the vault
   is the window's own) and written through one command per change; the page never holds a stored
   secret: an endpoint only reports keySet, a typed key goes straight to agentchat_key_set (OS keyring)
   and the field is emptied at once. Every change that widens what the Agent may do or moves a key is
   asked in a NATIVE window by Rust (Cancel changes nothing); this page only redraws from the answer.
   Sections (#648 settings steer): a) endpoints (radio = active, Edit, Add with an optional key),
   a2) New chats (default model + refresh, default permission mode), then Advanced: e), b), c), d).
   b) models (whitelist, default, Fetch /models helper), b2) web search server (empty = off), c) system
   prompt (text + Reset, or a vault note), d) sessions folder (+ the offer to move existing sessions),
   e) tools / permissions (MCP's rows over the Agent's OWN policy, one Save = one native window) and
   the permanent grants made from chat, each revocable. */
(() => {
  "use strict";
  const T = window.__TAURI__;   // captured at load: plugins/loader.js deletes window.__TAURI__ before any plugin runs
  const I18 = window.I18N;
  if (!T || !T.core) return;
  const inv = (c, a) => T.core.invoke(c, a);
  const tr = (id, en, args) => { try { if (I18 && typeof I18.tk === "function") return I18.tk(id, en, args); } catch (_) {} return en; };
  const el = (tag, cls, txt) => { const d = document.createElement(tag); if (cls) d.className = cls; if (txt != null) d.textContent = txt; return d; };
  const PANE = "agentchat";
  const open = () => typeof settingsOpen !== "undefined" && settingsOpen && typeof sPane !== "undefined" && sPane === PANE;
  let R = null, err = "", busy = false, pol = null, fetched = {}, moveFrom = null, moveMsg = "", seq = 0;
  // unsaved field text survives a redraw (a Fetch answer, another section's save)
  const keep = {};
  const keepV = (k, d) => (Object.prototype.hasOwnProperty.call(keep, k) ? keep[k] : d);

  function rebuild() {
    if (!open()) return;
    const pg = document.getElementById("spage"); if (!pg) return;
    const y = pg.scrollTop; build(pg); pg.scrollTop = y;
  }
  async function refresh() { R = await inv("agentchat_cfg_get"); pol = null; return R; }
  const msg = e => String(e && e.message || e);
  // one call -> R (every write command returns the fresh report)
  async function call(cmd, args, after) {
    if (busy) return; busy = true; err = "";
    try { const r = await inv(cmd, args); if (r && typeof r === "object" && !Array.isArray(r) && r.vault) { R = r; pol = null; } if (after) after(r); }
    catch (e) { err = msg(e); console.error("[agentchat] " + cmd + ":", err); }
    busy = false; seq++;
    rebuild();
    try { if (window.__osAgentChat) window.__osAgentChat.refresh(); } catch (_) {}
  }
  const setCfg = (change, after) => call("agentchat_cfg_set", { change }, after);

  function toggle(on, onclick, label) {
    const t = el("div", "sctl toggle live" + (on ? " on" : ""));
    t.appendChild(el("i"));
    t.setAttribute("role", "switch"); t.setAttribute("aria-checked", on ? "true" : "false");
    if (label) t.setAttribute("aria-label", label);
    t.tabIndex = 0;
    t.onclick = ev => { ev.stopPropagation(); onclick(); };
    t.onkeydown = ev => { if (ev.key === " " || ev.key === "Enter") { ev.preventDefault(); onclick(); } };
    return t;
  }
  function row(card, label, desc) {
    const r = el("div", "srow"), info = el("div", "sinfo");
    if (label != null) info.appendChild(el("div", "slabel", label));
    if (desc) info.appendChild(el("div", "sdesc", desc));
    r.appendChild(info); card.appendChild(r);
    return [r, info];
  }
  const section = (pg, id, en) => { pg.appendChild(el("div", "ssec", tr(id, en))); const c = el("div", "scard"); pg.appendChild(c); return c; };
  function btn(txt, cls, f, data) {
    const b = el("button", "sbtn" + (cls ? " " + cls : ""), txt); b.type = "button";
    if (data) b.dataset.acs = data;
    b.onclick = ev => { ev.stopPropagation(); f(); };
    return b;
  }
  function input(k, val, label, type) {
    const i = el("input", "sctl text acs-in"); i.type = type || "text"; i.spellcheck = false; i.autocomplete = "off";
    i.value = keepV(k, val); i.setAttribute("aria-label", label); i.dataset.acsin = k;
    i.oninput = () => { keep[k] = i.value; };
    i.onkeydown = ev => { if (ev.key !== "Escape") ev.stopPropagation(); };
    return i;
  }
  const ctl = (...xs) => { const s = el("div", "sctl acs-ctl"); for (const x of xs) s.appendChild(x); return s; };
  const epName = id => { const e = (R.endpoints || []).find(x => x.id === id); return e ? e.name : "?"; };

  /* a) endpoints (operator steer on #648, comment 7910997392): one row per server — a radio (the
     ACTIVE endpoint = the one the default model is on; one at a time), the name, "base · key state"
     and Edit. Edit opens the row's form: name + base URL (Save), the key (Set / Replace = a password
     field whose text goes to the keyring and is dropped from the page at once, Clear) and Remove
     (keyed: asks natively). Add endpoint: name, URL, API key (optional) in one row. */
  const loopbackHttp = b => /^http:\/\/(localhost|127\.0\.0\.1|\[::1\])(:|\/|$)/i.test(String(b || ""));
  function activeEp() {
    const eps = R.endpoints || [];
    if (keep.activeEp && eps.some(e => e.id === keep.activeEp)) return keep.activeEp;
    const d = (R.models || []).find(m => m.id === R.defaultModel);
    return d ? d.endpoint : null;
  }
  async function fetchFor(ep) {
    try { fetched[ep] = await inv("agentchat_models_fetch", { endpoint: ep }); err = ""; }
    catch (e) { err = msg(e); }
    seq++; rebuild();
  }
  // pick endpoint `ep` as the active one: its first whitelisted model becomes the default; with none
  // yet, the New chats picker offers what its /models lists (nothing is added until one is picked)
  function activate(ep) {
    keep.activeEp = ep;
    const m = (R.models || []).find(x => x.endpoint === ep);
    if (m) { if (R.defaultModel !== m.id) setCfg({ defaultModel: m.id }); else rebuild(); return; }
    if (!fetched[ep]) fetchFor(ep); else rebuild();
  }
  function endpoints(pg) {
    const card = section(pg, "acs-sec-endpoints", "Endpoints");
    row(card, null, tr("acs-endpoints-desc1", "OpenAI-compatible servers. One is active at a time. The API key is kept in the system keychain, never in a file."));
    const act = activeEp();
    for (const e of R.endpoints || []) {
      const on = e.id === act, ek = "edit:" + e.id;
      const [r, info] = row(card, null, null);
      r.classList.add("acs-ep"); if (on) r.classList.add("is-active");
      r.dataset.acsep = e.id; r.dataset.keyset = e.keySet ? "1" : "0"; r.dataset.active = on ? "1" : "0";
      const rb = el("button", "acs-radio" + (on ? " on" : "")); rb.type = "button"; rb.dataset.acs = "epactive";
      rb.setAttribute("role", "radio"); rb.setAttribute("aria-checked", on ? "true" : "false");
      rb.setAttribute("aria-label", tr("acs-ep-active", "Use " + e.name, { name: e.name }));
      rb.onclick = ev => { ev.stopPropagation(); if (!on) activate(e.id); };
      r.insertBefore(rb, info);
      info.appendChild(el("div", "slabel", e.name));
      const ks = e.keySet ? tr("acs-key-set1", "API key set") : loopbackHttp(e.base) ? tr("acs-key-none-needed", "no key needed") : tr("acs-key-unset1", "no API key");
      const sub = el("div", "sdesc acs-epsub"); sub.appendChild(el("span", "acs-mono", e.base)); sub.appendChild(document.createTextNode(" · "));
      sub.appendChild(el("span", "acs-keystate", ks)); info.appendChild(sub);
      r.appendChild(ctl(btn(keep[ek] ? tr("acs-done", "Done") : tr("acs-edit", "Edit"), "acs-link", () => { keep[ek] = !keep[ek]; rebuild(); }, "epedit")));
      if (!keep[ek]) continue;
      const [r2, i2] = row(card, null, null); r2.classList.add("acs-epform"); r2.dataset.acsepform = e.id;
      const nk = "epname:" + e.id, bk = "epbase:" + e.id;
      const ni = input(nk, e.name, tr("acs-ep-name", "Name")), bi = input(bk, e.base, tr("acs-ep-base", "Base URL"));
      i2.appendChild(ctl(ni, bi, btn(tr("acs-save", "Save"), "", () => setCfg({ endpoint: { id: e.id, name: ni.value, base: bi.value } }, () => { delete keep[nk]; delete keep[bk]; }), "epsave")));
      const kk = "key:" + e.id, ki = input(kk, "", tr("acs-key", "API key"), "password");
      ki.value = ""; delete keep[kk];   // never redrawn with a typed key in it
      ki.placeholder = e.keySet ? tr("acs-key-replace-ph", "New key") : tr("acs-key-ph", "Paste the key");
      const sk = btn(e.keySet ? tr("acs-key-replace", "Replace") : tr("acs-key-save", "Set key"), "", () => {
        const v = ki.value; ki.value = "";
        if (!v.trim()) return;
        call("agentchat_key_set", { endpoint: e.id, key: v });
      }, "keyset");
      const cs = [ki, sk];
      if (e.keySet) cs.push(btn(tr("acs-key-clear", "Clear"), "mod-warning", () => call("agentchat_key_clear", { endpoint: e.id }), "keyclear"));
      cs.push(btn(tr("acs-remove", "Remove"), "mod-warning", () => setCfg({ endpointDel: e.id }), "epdel"));
      i2.appendChild(ctl(...cs));
    }
    const [r, info] = row(card, tr("acs-ep-add", "Add endpoint"), tr("acs-ep-add-desc1", "https:// to any host; plain http:// only to this machine. Leave the key empty for local servers."));
    r.dataset.acs = "epadd"; r.classList.add("acs-epadd");
    const ni = input("epname:new", "", tr("acs-ep-name", "Name")), bi = input("epbase:new", "", tr("acs-ep-base", "Base URL"));
    const ki = input("epkey:new", "", tr("acs-key-optional", "API key (optional)"), "password"); ki.value = ""; delete keep["epkey:new"];
    ni.placeholder = tr("acs-ep-name", "Name"); bi.placeholder = "https://api.example.com/v1"; ki.placeholder = tr("acs-key-optional", "API key (optional)");
    bi.classList.add("acs-mono");
    info.appendChild(ctl(ni, bi, ki, btn(tr("acs-add", "Add"), "", () => {
      const key = ki.value; ki.value = "";
      const before = new Set((R.endpoints || []).map(e => e.id));
      setCfg({ endpoint: { name: ni.value, base: bi.value } }, () => {
        delete keep["epname:new"]; delete keep["epbase:new"];
        const made = (R.endpoints || []).find(e => !before.has(e.id));
        // the key goes to the keyring right after (Rust asks natively); the page keeps no copy
        if (made && key.trim()) Promise.resolve().then(() => call("agentchat_key_set", { endpoint: made.id, key }));
      });
    }, "epaddbtn")));
  }

  /* a2) New chats: the default model (the whitelisted models of the active endpoint + what its
     /models lists, refreshed by the round button; picking a listed one adds it to the whitelist)
     and the default permission mode (Rust asks natively before Auto edit; lowering does not) */
  const CHAT_MODES = [["ask", "agc-mode-ask", "Ask first"], ["edit", "agc-mode-auto", "Auto edit"], ["read", "agc-mode-read", "Read only"]];
  function newChats(pg) {
    const card = section(pg, "acs-sec-newchats", "New chats");
    const act = activeEp(), ep = (R.endpoints || []).find(e => e.id === act);
    const mine = (R.models || []).filter(m => m.endpoint === act), got = fetched[act] || [];
    let desc = tr("acs-defmodel-desc", "New chats start with this model.");
    if (ep && fetched[act]) desc += " " + tr("acs-found", "Found " + got.length + " models on " + ep.name + ".", { n: String(got.length), name: ep.name });
    let [r] = row(card, tr("acs-defmodel", "Default model"), desc); r.dataset.acs = "defmodel";
    const rf = el("button", "clickable-icon acs-refresh"); rf.type = "button"; rf.dataset.acs = "fetch";
    rf.innerHTML = typeof lucideSvg === "function" ? lucideSvg("rotate-cw") : "↻";
    rf.setAttribute("aria-label", tr("acs-fetch", "Fetch /models")); rf.title = tr("acs-fetch", "Fetch /models"); rf.disabled = !act;
    rf.onclick = ev => { ev.stopPropagation(); if (act) fetchFor(act); };
    const sel = el("select", "dropdown acs-sel"); sel.dataset.acsin = "defmodel"; sel.setAttribute("aria-label", tr("acs-defmodel", "Default model"));
    if (!act) { const o = el("option", "", (R.endpoints || []).length ? tr("acs-pick-ep", "Pick an endpoint above") : tr("acs-model-need-ep", "Add an endpoint first.")); o.value = ""; sel.appendChild(o); sel.disabled = true; }
    const cur = mine.find(m => m.id === R.defaultModel);
    if (act && !cur) { const o = el("option", "", tr("acs-pick-model", "Pick a model")); o.value = ""; sel.appendChild(o); }
    for (const m of mine) { const o = el("option", "", m.name); o.value = "m:" + m.id; sel.appendChild(o); }
    for (const id of got) if (!mine.some(m => m.model === id)) { const o = el("option", "", id); o.value = "f:" + id; sel.appendChild(o); }
    sel.value = cur ? "m:" + cur.id : "";
    sel.onchange = () => {
      const v = sel.value;
      if (v.startsWith("m:")) return setCfg({ defaultModel: v.slice(2) });
      if (!v.startsWith("f:")) return;
      const id = v.slice(2), before = new Set((R.models || []).map(m => m.id));
      setCfg({ model: { endpoint: act, model: id, name: id } }, () => {
        const made = (R.models || []).find(m => !before.has(m.id));
        if (made) Promise.resolve().then(() => setCfg({ defaultModel: made.id }));
      });
    };
    r.appendChild(ctl(rf, sel));
    [r] = row(card, tr("acs-defmode", "Default permission mode"), tr("acs-defmode-desc", "New chats start in this mode. You can change it per chat from the composer."));
    r.dataset.acs = "defmode";
    const ms = el("select", "dropdown acs-sel"); ms.dataset.acsin = "defmode"; ms.setAttribute("aria-label", tr("acs-defmode", "Default permission mode"));
    for (const [v, id, en] of CHAT_MODES) { const o = el("option", "", tr(id, en)); o.value = v; ms.appendChild(o); }
    ms.value = R.defaultMode || "ask";
    ms.onchange = () => setCfg({ defaultMode: ms.value });
    r.appendChild(ctl(ms));
  }

  /* b) models: the only ids a session's picker offers; one default. Fetch /models fills a list to
     pick the id from (the base URL and key are the STORED endpoint's, Rust side) */
  function models(pg) {
    const card = section(pg, "acs-sec-models", "Models");
    row(card, null, tr("acs-models-desc", "The models a chat may use. New chats start with the default."));
    for (const m of R.models || []) {
      const def = R.defaultModel === m.id;
      const [r] = row(card, m.name + (def ? " · " + tr("acs-default", "Default") : ""), epName(m.endpoint) + " · " + m.model);
      r.dataset.acsmodel = m.id; r.dataset.def = def ? "1" : "0";
      const cs = [];
      if (!def) cs.push(btn(tr("acs-make-default", "Make default"), "", () => setCfg({ defaultModel: m.id }), "mdef"));
      cs.push(btn(tr("acs-remove", "Remove"), "mod-warning", () => setCfg({ modelDel: m.id }), "mdel"));
      r.appendChild(ctl(...cs));
    }
    if (!(R.models || []).length) row(card, tr("acs-models-none", "No models yet."), null);
    const eps = R.endpoints || [];
    const [r, info] = row(card, tr("acs-model-add", "Add model"), eps.length ? null : tr("acs-model-need-ep", "Add an endpoint first."));
    r.dataset.acs = "madd";
    if (!eps.length) return;
    const sel = el("select", "dropdown acs-sel"); sel.setAttribute("aria-label", tr("acs-model-endpoint", "Endpoint")); sel.dataset.acsin = "mep";
    for (const e of eps) { const o = el("option", "", e.name); o.value = e.id; sel.appendChild(o); }
    sel.value = keepV("mep", eps[0].id); if (!sel.value) sel.value = eps[0].id;
    sel.onchange = () => { keep.mep = sel.value; rebuild(); };
    const mi = input("mid", "", tr("acs-model-id", "Model id")); mi.placeholder = "gpt-4o-mini";
    const dl = el("datalist"); dl.id = "acs-fetched"; mi.setAttribute("list", dl.id);
    for (const id of fetched[sel.value] || []) { const o = el("option"); o.value = id; dl.appendChild(o); }
    const di = input("mname", "", tr("acs-model-name", "Display name"));
    const fb = btn(tr("acs-fetch", "Fetch /models"), "", async () => {
      const ep = sel.value;
      try { fetched[ep] = await inv("agentchat_models_fetch", { endpoint: ep }); err = ""; }
      catch (e) { err = msg(e); }
      seq++; rebuild();
    }, "fetch");
    const add = btn(tr("acs-add", "Add"), "mod-cta", () => {
      const id = mi.value.trim(); if (!id) return;
      setCfg({ model: { endpoint: sel.value, model: id, name: di.value.trim() || id } }, () => { delete keep.mid; delete keep.mname; });
    }, "maddbtn");
    info.appendChild(ctl(sel, mi, dl, fb, di, add));
    const n = (fetched[sel.value] || []).length;
    if (fetched[sel.value]) info.appendChild(el("div", "sdesc", tr("acs-fetched", "Models offered: " + n, { n: String(n) })));
  }

  /* b2) web search (#731): the address of a SearXNG server; empty = off (the default), the tool is
     then not offered to the model. Rust checks the address and asks in the chat before every search */
  function webSearch(pg) {
    const card = section(pg, "acs-sec-websearch", "Web search");
    row(card, null, tr("acs-web-desc", "Lets the Agent search the web through a SearXNG server you choose. It asks before every search and sends only the search words. Leave empty to turn it off."));
    const [r, info] = row(card, tr("acs-web-server", "SearXNG server"), tr("acs-web-server-desc", "https:// address; plain http:// only to this machine. The server must allow the JSON format."));
    r.dataset.acs = "websearch"; r.dataset.on = R.webSearch ? "1" : "0";
    const wi = input("websearch", R.webSearch || "", tr("acs-web-server", "SearXNG server"));
    wi.placeholder = "https://searxng.example.com"; wi.classList.add("acs-mono");
    info.appendChild(ctl(wi, btn(tr("acs-save", "Save"), "mod-cta", () => setCfg({ webSearch: wi.value }, () => { delete keep.websearch; }), "websave")));
  }

  /* c) system prompt: the editable text (shipped default + Reset) or a vault note. The tool schemas are
     added by Rust and are not part of this text */
  function prompt(pg) {
    const card = section(pg, "acs-sec-prompt", "System prompt");
    const p = R.prompt || {};
    const mode = keepV("pmode", p.mode || "text");
    let [r] = row(card, tr("acs-prompt-source", "Source"), tr("acs-prompt-note-tools", "The app adds the tool descriptions itself; they are not part of this text."));
    const seg = el("div", "sctl agentmodeseg"); seg.setAttribute("role", "radiogroup");
    for (const [v, id, en] of [["text", "acs-prompt-text", "Text"], ["note", "acs-prompt-vault", "Vault note"]]) {
      const b = btn(tr(id, en), v === mode ? "acc" : "", () => { keep.pmode = v; rebuild(); }, "pmode-" + v);
      b.setAttribute("role", "radio"); b.setAttribute("aria-checked", v === mode ? "true" : "false");
      seg.appendChild(b);
    }
    r.appendChild(seg);
    if (mode === "note") {
      let info; [r, info] = row(card, tr("acs-prompt-path", "Note"), tr("acs-prompt-path-desc", "A missing note uses the default prompt and shows a warning in the chat."));
      const ni = input("pnote", p.note || "agent/SYSTEM.md", tr("acs-prompt-path", "Note"));
      info.appendChild(ctl(ni, btn(tr("acs-save", "Save"), "mod-cta", () => setCfg({ prompt: { mode: "note", text: p.custom ? p.text : null, note: ni.value.trim() } }, () => { delete keep.pmode; delete keep.pnote; }), "psave")));
      return;
    }
    const [, info] = row(card, null, p.custom ? tr("acs-prompt-custom", "Edited.") : tr("acs-prompt-default", "The default prompt."));
    const ta = el("textarea", "acs-prompt"); ta.rows = 8; ta.spellcheck = false; ta.style.width = "100%";
    ta.value = keepV("ptext", p.text || ""); ta.dataset.acsin = "ptext"; ta.setAttribute("aria-label", tr("acs-sec-prompt", "System prompt"));
    ta.oninput = () => { keep.ptext = ta.value; };
    ta.onkeydown = ev => { if (ev.key !== "Escape") ev.stopPropagation(); };
    info.appendChild(ta);
    info.appendChild(ctl(
      btn(tr("acs-save", "Save"), "mod-cta", () => setCfg({ prompt: { mode: "text", text: ta.value === p.defaultText ? null : ta.value, note: p.note } }, () => { delete keep.pmode; delete keep.ptext; }), "psave"),
      btn(tr("acs-prompt-reset", "Reset to default"), "", () => setCfg({ prompt: { mode: "text", text: null, note: p.note } }, () => { delete keep.pmode; delete keep.ptext; }), "preset")));
  }

  /* d) sessions folder: new sessions go here; after a change the page offers to move the old ones */
  function folder(pg) {
    const card = section(pg, "acs-sec-folder", "Sessions folder");
    const [, info] = row(card, null, tr("acs-folder-desc", "Each chat is saved as a note in this folder."));
    const fi = input("folder", R.folder || "agent", tr("acs-sec-folder", "Sessions folder"));
    info.appendChild(ctl(fi, btn(tr("acs-save", "Save"), "mod-cta", () => {
      const from = R.folder;
      setCfg({ folder: fi.value.trim() }, r => { delete keep.folder; if (r && r.folder && r.folder !== from) { moveFrom = from; moveMsg = ""; } });
    }, "fsave")));
    if (moveFrom) {
      const [r] = row(card, tr("acs-move-q", "Move the existing sessions from " + moveFrom + "?", { name: moveFrom }), null);
      r.dataset.acs = "moveoffer";
      r.appendChild(ctl(
        btn(tr("acs-move", "Move"), "mod-cta", () => call("agentchat_sessions_move", { from: moveFrom }, x => {
          const n = String(x && x.moved || 0); moveMsg = tr("acs-moved", "Moved: " + n, { n }); moveFrom = null;
        }), "move"),
        btn(tr("acs-move-no", "Leave them"), "", () => { moveFrom = null; rebuild(); }, "moveno")));
    }
    if (moveMsg) row(card, null, moveMsg);
  }

  /* e) tools / permissions: MCP's rows (Read all / Write all, mode, tools, commands, folders) over the
     Agent's own policy. One Save = one batch = one native window (Rust shows before -> after). Plus
     "own session files" and the grants made from chat (revoke = written directly: it narrows) */
  const MODES = [["read", "agent-mode-read", "Read"], ["suggest", "agent-mode-suggest", "Suggest"], ["edit", "agent-mode-edit", "Edit"]];
  const lines = s => s.split("\n").map(x => x.trim().replace(/^\/+|\/+$/g, "")).filter(Boolean);
  const same = (a, b) => a.length === b.length && a.every((x, i) => x === b[i]);
  function polDraft(P) {
    const a = P.access || {};
    return { read: !!a.read, write: !!a.write, mode: P.mode, toolsOff: new Set(P.toolsOff || []), commands: new Set(P.commands || []),
      include: (P.include || []).join("\n"), exclude: (P.exclude || []).join("\n") };
  }
  function polBatch(P, d) {
    const out = [], a = P.access || {};
    if (d.read !== !!a.read || d.write !== !!a.write) out.push({ access: { read: d.read || d.write, write: d.write } });
    if (d.mode !== P.mode) out.push({ mode: d.mode });
    const off0 = new Set(P.toolsOff || []);
    for (const t of P.tools || []) if (off0.has(t.name) !== d.toolsOff.has(t.name)) out.push({ tool: t.name, on: !d.toolsOff.has(t.name) });
    const c0 = new Set(P.commands || []);
    if (c0.size !== d.commands.size || [...c0].some(x => !d.commands.has(x))) out.push({ commands: [...d.commands] });
    const inc = lines(d.include), exc = lines(d.exclude);
    if (!same(inc, P.include || []) || !same(exc, P.exclude || [])) out.push({ include: inc, exclude: exc });
    return out;
  }
  function tools(pg) {
    const P = R.policy || {};
    if (!pol) pol = polDraft(P);
    const d = pol, rd = f => () => { f(); rebuild(); };
    let card = section(pg, "agent-section-tools", "Tools");
    row(card, null, tr("acs-tools-desc", "What the Agent may do in this vault: the same settings as MCP, kept separately. Save asks in a system window."));
    let [r] = row(card, tr("agent-read-all", "Read all"), tr("acs-read-desc", "The Agent may read the notes of this vault."));
    r.dataset.acspol = "read"; r.appendChild(toggle(d.read, rd(() => { d.read = !d.read; if (!d.read) d.write = false; }), tr("agent-read-all", "Read all")));
    [r] = row(card, tr("agent-write-all", "Write all"), tr("acs-write-desc", "The Agent may also edit the notes of this vault."));
    r.dataset.acspol = "write"; r.appendChild(toggle(d.write, rd(() => { d.write = !d.write; if (d.write) d.read = true; }), tr("agent-write-all", "Write all")));
    [r] = row(card, tr("agent-mode", "Access mode"), tr("agent-mode-desc", "Read, Suggest edits for your review, or Edit directly."));
    const seg = el("div", "sctl agentmodeseg"); seg.setAttribute("role", "radiogroup");
    for (const [v, id, en] of MODES) {
      const b = btn(tr(id, en), v === d.mode ? "acc" : "", rd(() => { d.mode = v; }), "polmode-" + v);
      b.setAttribute("role", "radio"); b.setAttribute("aria-checked", v === d.mode ? "true" : "false"); seg.appendChild(b);
    }
    r.appendChild(seg);
    for (const t of P.tools || []) {
      [r] = row(card, t.name, null); r.dataset.acstool = t.name;
      r.appendChild(toggle(!d.toolsOff.has(t.name), rd(() => { if (d.toolsOff.has(t.name)) d.toolsOff.delete(t.name); else d.toolsOff.add(t.name); }), t.name));
    }
    card = section(pg, "agent-section-commands", "Allowed commands");
    for (const id of P.safeCommands || []) {
      [r] = row(card, id, null); r.dataset.acscmd = id;
      r.appendChild(toggle(d.commands.has(id), rd(() => { if (d.commands.has(id)) d.commands.delete(id); else d.commands.add(id); }), id));
    }
    card = section(pg, "agent-section-folders", "Folders");
    for (const [k, id, en, did, den] of [["include", "agent-include", "Only these folders", "agent-include-desc", "One folder per line. Empty = the whole vault."],
      ["exclude", "agent-exclude", "Never these folders", "agent-exclude-desc", "One folder per line. Wins over the list above."]]) {
      const [, inf] = row(card, tr(id, en), tr(did, den));
      const t = el("textarea", "agentfolders"); t.rows = 3; t.value = d[k]; t.spellcheck = false; t.style.width = "100%"; t.dataset.acsin = k;
      t.oninput = () => { d[k] = t.value; };
      t.onkeydown = ev => { if (ev.key !== "Escape") ev.stopPropagation(); };
      inf.appendChild(t);
    }
    card = section(pg, "acs-sec-save", "Save permissions");
    [r] = row(card, null, tr("agent-save-desc", "Saves the changes above. A system window asks first."));
    r.appendChild(ctl(
      btn(tr("agent-save", "Save"), "mod-cta", () => { const b = polBatch(P, d); if (!b.length) { pol = null; return rebuild(); } call("agentchat_policy_set", { change: { batch: b } }); }, "polsave"),
      btn(tr("agent-discard", "Discard"), "", () => { pol = null; rebuild(); }, "poldiscard")));
    [r] = row(card, tr("acs-own", "Let the Agent write its session files"), tr("acs-own-desc", "Off: the Agent's tools cannot change the chats in the sessions folder."));
    r.dataset.acspol = "own"; r.appendChild(toggle(!!R.ownFiles, () => setCfg({ ownFiles: !R.ownFiles }), tr("acs-own", "Let the Agent write its session files")));

    card = section(pg, "acs-sec-grants", "Always allowed from chat");
    row(card, null, tr("acs-grants-desc", "Answers of \"Always allow\" in a chat. Revoke to be asked again."));
    const gs = R.grants || [];
    if (!gs.length) row(card, tr("agent-askdeny-none", "Nothing here."), null);
    for (const g of gs) {
      const at = g.at ? new Date(Number(g.at) * 1000) : null;
      [r] = row(card, String(g.label || g.grant), at && !isNaN(at.getTime()) ? at.toISOString().slice(0, 10) : null);
      r.dataset.acsgrant = String(g.grant);
      r.appendChild(btn(tr("agent-revoke", "Revoke"), "mod-warning", () => setCfg({ grantDel: g.grant }), "grantdel"));
    }
  }

  function build(pg) {
    if (!pg) return;
    pg.innerHTML = ""; pg.className = "rows";
    if (!R) {
      pg.appendChild(el("div", "sempty", tr("agent-loading", "Loading…")));
      refresh().then(rebuild, e => { pg.innerHTML = ""; pg.appendChild(el("div", "sempty", tr("acs-unavailable", "Agent settings could not be read: " + msg(e), { error: msg(e) }))); });
      return;
    }
    if (!R.enabled) { pg.appendChild(el("div", "sempty", tr("acs-off", "The Agent core plugin is off for this vault."))); return; }
    if (err) { const e = el("div", "sdesc agenterr acs-err", tr("acs-error", "Could not change Agent settings: " + err, { error: err })); pg.appendChild(e); }
    endpoints(pg); newChats(pg);
    // Advanced (open unless folded; the fold is kept across redraws): the tool policy, the model whitelist, the prompt, the sessions folder
    const adv = el("details", "agentadv acs-adv"); adv.open = keep.advOpen !== false; adv.ontoggle = () => { keep.advOpen = adv.open; };
    adv.dataset.acs = "advanced"; adv.appendChild(el("summary", "ssec acs-advsum", tr("agent-advanced", "Advanced"))); pg.appendChild(adv);
    tools(adv); webSearch(adv); models(adv); prompt(adv); folder(adv);
    if (typeof updateTitle === "function") updateTitle();
  }

  /* census (OPENSIDIAN_CENSUS=1 only, ui/census.js) while the pane is open:
     [acs:<enabled>|e<endpoints>|k<keyed>|m<models>|d<default model id>|p<prompt mode><custom 1|0>|f<folder urlenc>|
      o<ownFiles>|g<grants>|x<fetched ids>|mv<move offer 1|0>|s<seq>|err<1|0>|dm<default mode>|ae<active endpoint id>] */
  /*#census-fn*/
  function tok() {
    if (!R || !open()) return "";
    const es = R.endpoints || [], ft = Object.values(fetched).reduce((a, l) => a + l.length, 0);
    return " [acs:" + (R.enabled ? 1 : 0) + "|e" + es.length + "|k" + es.filter(e => e.keySet).length + "|m" + (R.models || []).length +
      "|d" + (R.defaultModel || "-") + "|p" + ((R.prompt || {}).mode || "text") + ((R.prompt || {}).custom ? 1 : 0) +
      "|f" + encodeURIComponent(R.folder || "") + "|o" + (R.ownFiles ? 1 : 0) + "|g" + (R.grants || []).length + "|x" + ft +
      "|mv" + (moveFrom ? 1 : 0) + "|s" + seq + "|err" + (err ? 1 : 0) + "|dm" + (R.defaultMode || "ask") + "|ae" + (activeEp() || "-") + "]";
  }

  Object.defineProperty(window, "__osAgentChatSettings", { writable: false, configurable: false, value: Object.freeze({
    pane: PANE,
    build: pg => { R = null; err = ""; pol = null; moveFrom = null; moveMsg = ""; build(pg); },
    tok,
  }) });
})();
