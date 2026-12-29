// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* Settings › MCP — the pane (design/mcp-design.md §3).
   The page holds NO agent-access state of its own: every row is drawn from agent_get
   (src-tauri/src/mcp/cfg.rs report + the socket runtime's status) and every change goes
   through agent_set, which asks in a NATIVE window (consent.rs, Cancel is the default) before
   anything is stored: on AND off, up AND down, every field, shown as before -> after. On top:
   this vault's MCP switch (#563: per vault, no switch for all vaults) and its Read all / Write all / Read & write (one press = one
   window). Advanced (collapsed): mode, tools, commands, folders, TCP, edited as a draft and
   saved as ONE batch = one window. The TCP token never reaches this page: only whether it
   exists and when it was made; Show is a native window (agent_token_show returns nothing).
   The vault is the window's own, derived in Rust; nothing here names a vault or a path
   the backend trusts. Nothing here is an enforcement point: the policy is checked in Rust on
   every call (mcp-core).
   No toasts, no pop-ups: a refused change is shown inline under the switch.
   Markup = the settings pane's own rows (.ssec, .scard, .srow/.sinfo/.slabel/.sdesc,
   .sctl.toggle, .sbtn), like ui/security.js. Strings: locales agent-*. */
(() => {
  "use strict";
  let R = null;            // last agent_get / agent_set answer
  let busy = false, err = "", install = null;
  let draft = null, advOpen = false;   // Advanced: the unsaved edits (redrawn from R after every answer), open or collapsed
  const T = window.__TAURI__;   // captured at load: plugins/loader.js deletes window.__TAURI__ before any plugin runs
  const I18 = window.I18N;      // captured at load, before any plugin script
  const inv = (c, a) => T.core.invoke(c, a);
  const tr = (id, en, args) => { try { if (I18 && typeof I18.tk === "function") return I18.tk(id, en, args); } catch (_) {} return en; };
  const el = (tag, cls, txt) => { const d = document.createElement(tag); if (cls) d.className = cls; if (txt != null) d.textContent = txt; return d; };
  const open = () => typeof settingsOpen !== "undefined" && settingsOpen && typeof sPane !== "undefined" && sPane === "agent";
  /* #564: a repaint (install choice, mode, any switch, the periodic refresh) emptied the page, so every
     scrolling ancestor clamped to the top and the pressed control lost focus. Keep both: the scroll
     offsets of #spage and its ancestors, and the focused control, found again by tag + aria-label + text
     and its index among its twins in the new page (preventScroll: the offsets are restored as they were).
     Bot review #575: a control inside a connected-client row (Revoke) is found again only in the row of
     the SAME client (data-agentclient = the session id), never by position: rows are ordered by session
     token, so a client that disconnects or connects shifts the others, and index matching put the focus on
     ANOTHER client's Revoke (a 2nd Enter revoked the wrong session). Row gone (revoked, disconnected): the
     focus goes to the "Connected clients" heading (tabIndex -1, Enter does nothing there). Twins are only
     counted among controls with the same row id, so a control outside every row never lands in one. */
  const focusKey = e => e.tagName + "|" + (e.getAttribute("aria-label") || "") + "|" + e.textContent;   // not the class: a pressed choice gains "acc"
  const rowOf = e => { const r = e.closest("[data-agentclient]"); return r ? r.dataset.agentclient : null; };
  const twins = (pg, tag, fk, fr) => [...pg.querySelectorAll(tag)].filter(e => focusKey(e) === fk && rowOf(e) === fr);
  const rebuild = () => {
    if (!open()) return;
    const pg = document.getElementById("spage"); if (!pg) return;
    const sc = []; for (let e = pg; e && e !== document.documentElement; e = e.parentElement) if (e.scrollTop || e.scrollLeft) sc.push([e, e.scrollTop, e.scrollLeft]);
    const a = document.activeElement; let fk = null, fi = -1, fr = null;
    if (a && a !== pg && pg.contains(a)) { fk = focusKey(a); fr = rowOf(a); fi = twins(pg, a.tagName, fk, fr).indexOf(a); }
    build(pg);
    for (const [e, t, l] of sc) { e.scrollTop = t; e.scrollLeft = l; }
    if (fk != null && fi >= 0) {
      const b = twins(pg, fk.split("|")[0], fk, fr)[fi] || (fr != null ? pg.querySelector("[data-agent=clients-head]") : null);
      if (b) b.focus({ preventScroll: true });
    }
  };
  const MODES = [["read", "agent-mode-read", "Read"], ["suggest", "agent-mode-suggest", "Suggest"], ["edit", "agent-mode-edit", "Edit"]];
  const modeName = m => { const x = MODES.find(v => v[0] === m); return x ? tr(x[1], x[2]) : m; };

  async function refresh() { R = await inv("agent_get"); return R; }
  async function set(change) {
    if (busy) return; busy = true; err = "";
    // an answer (Allow or Cancel) redraws from the stored settings: the draft is dropped
    try { R = await inv("agent_set", { change }); draft = null; }
    catch (e) { err = String(e && e.message || e); console.error("[agent] set:", err); }
    busy = false;
    rebuild();
    // the Core plugins nav group lists this page while the vault is served: it follows a switch flipped here
    try { if (window.__osPluginSettings) window.__osPluginSettings.tabsChanged(); } catch (_) {}
  }
  async function revoke(id) {
    try { await inv("agent_revoke", { id }); } catch (e) { console.error("[agent] revoke:", e); }
    try { await refresh(); } catch (_) {}
    rebuild();
  }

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
    info.appendChild(el("div", "slabel", label));
    if (desc) info.appendChild(el("div", "sdesc", desc));
    r.appendChild(info); card.appendChild(r);
    return [r, info];
  }
  const section = (pg, id, en) => { pg.appendChild(el("div", "ssec", tr(id, en))); const c = el("div", "scard"); pg.appendChild(c); return c; };

  function status() {
    // #563: one switch per vault (R.served = this vault's), no master switch any more
    if (!R.served) return tr("agent-status-off", "Status: off");
    if (!R.running) return tr("agent-status-stopped", "Status: on, but not listening (see the log)");
    const n = (R.clients || []).length;
    return n ? tr("agent-status-connected", "Status: listening, agents connected: " + n, { n: String(n) })
             : tr("agent-status-listening", "Status: listening, no agent connected");
  }

  /* connect snippets (§3): matched to the install type Rust reports, the others one click away */
  const BIN = { linux: "opensidian", flatpak: "flatpak run --command=opensidian dev.koto.opensidian", macos: "/Applications/opensidian.app/Contents/MacOS/opensidian" };
  // Windows: the exe this copy runs from (agent_get "exe"), not a name on the PATH; quoted in a
  // command line when it has a space ("C:\Program Files\...")
  const binOf = kind => kind === "windows" ? [String((R && R.exe) || "opensidian.exe")] : BIN[kind].split(" ");
  const lineOf = kind => binOf(kind).map(a => /\s/.test(a) ? '"' + a + '"' : a).join(" ");
  function snippets(kind) {
    const cmd = binOf(kind);
    const server = { command: cmd[0], args: cmd.slice(1).concat("--mcp") };
    const json = JSON.stringify({ mcpServers: { opensidian: server } }, null, 2);
    return [
      ["agent-snip-claude", "Claude Code", "claude mcp add opensidian -- " + lineOf(kind) + " --mcp"],
      ["agent-snip-codex", "Codex", "codex mcp add opensidian -- " + lineOf(kind) + " --mcp"],
      ["agent-snip-gemini", "Gemini CLI (~/.gemini/settings.json)", json],
      ["agent-snip-json", "Other clients (mcpServers JSON: Claude Desktop, Cursor, VS Code, Zed, …)", json],
    ];
  }
  function claimHook(kind) {
    const c = 'f=$(jq -r \'.tool_input.file_path // empty\'); [ -z "$f" ] || ' + lineOf(kind) + ' claim "$f" --client claude-code; true';
    return JSON.stringify({ hooks: { PostToolUse: [{ matcher: "Write|Edit|MultiEdit", hooks: [{ type: "command", command: c }] }] } }, null, 2);
  }
  /* no programmatic clipboard write exists in the app (clipboard access only inside real copy
     events): "Select" selects the block, the user copies it with Ctrl+C / ⌘C */
  function codeBlock(card, label, text) {
    const [r, info] = row(card, label, null);
    r.classList.add("agentsnip");
    const pre = el("pre", "agentcode", text);
    pre.style.userSelect = "text"; pre.style.whiteSpace = "pre-wrap"; pre.style.wordBreak = "break-all";
    info.appendChild(pre);
    const b = el("button", "sbtn", tr("agent-select", "Select"));
    b.onclick = ev => {
      ev.stopPropagation();
      const s = window.getSelection(), rg = document.createRange();
      rg.selectNodeContents(pre); s.removeAllRanges(); s.addRange(rg);
    };
    r.appendChild(b);
  }

  /* Advanced (design §3 "Coarse switches and Advanced"): mode, tools, commands, folders,
     TCP. Edits here change only this page's draft; Save sends them as ONE
     agent_set {"batch": [...]}, which Rust asks about in ONE native window listing every
     change as before -> after. Nothing is stored before Allow there; the draft is dropped
     after every answer from Rust (it is redrawn from agent_get). */
  function freshDraft() {
    const tcp = R.tcp || {};
    return { mode: R.mode, toolsOff: new Set(R.toolsOff || []), commands: new Set(R.commands || []),
      include: (R.include || []).join("\n"), exclude: (R.exclude || []).join("\n"),
      tcp: !!tcp.on, port: tcp.port == null ? "auto" : String(tcp.port),
      bind: String(tcp.bind || "127.0.0.1"), network: !!tcp.network };
  }
  const lines = s => s.split("\n").map(x => x.trim().replace(/^\/+|\/+$/g, "")).filter(Boolean);
  const same = (a, b) => a.length === b.length && a.every((x, i) => x === b[i]);
  const sameSet = (a, b) => a.size === b.size && [...a].every(x => b.has(x));
  const loopback = a => /^127\./.test(a) || /^\[::1\]:/.test(a);
  const loopHost = a => /^127\./.test(a) || a === "::1" || a === "localhost";
  /* the draft as a batch: only what differs from the stored settings ([] = nothing to save).
     Throws a message for a malformed port or a network address without the network option;
     Rust checks everything again. */
  function batch(d) {
    const out = [], tcp = R.tcp || {};
    if (d.mode !== R.mode) out.push({ mode: d.mode });
    const off0 = new Set(R.toolsOff || []);
    for (const t of R.tools || []) if (off0.has(t.name) !== d.toolsOff.has(t.name)) out.push({ tool: t.name, on: !d.toolsOff.has(t.name) });
    if (!sameSet(new Set(R.commands || []), d.commands)) out.push({ commands: [...d.commands] });
    const inc = lines(d.include), exc = lines(d.exclude);
    if (!same(inc, R.include || []) || !same(exc, R.exclude || [])) out.push({ include: inc, exclude: exc });
    if (d.tcp !== !!tcp.on) out.push({ tcp: d.tcp });
    const pv = d.port.trim().toLowerCase() || "auto", p0 = tcp.port == null ? "auto" : String(tcp.port);
    if (pv !== p0) {
      if (pv === "auto") out.push({ tcpPort: "auto" });
      else if (!/^\d{1,5}$/.test(pv) || +pv < 1 || +pv > 65535) throw tr("agent-tcp-port-bad", "The port is a number from 1 to 65535, or auto.");
      else out.push({ tcpPort: +pv });
    }
    const addr = d.bind.trim() || "127.0.0.1";
    if (addr !== String(tcp.bind || "127.0.0.1") || d.network !== !!tcp.network) {
      if (d.network && loopHost(addr)) throw tr("agent-tcp-network-addr", "Enter the non-loopback address first (e.g. this machine's Tailscale address).");
      if (!d.network && !loopHost(addr)) throw tr("agent-tcp-network-need", "A non-loopback address needs the network option.");
      out.push({ tcpBind: addr, network: d.network });
    }
    return out;
  }
  function save() {
    let b;
    try { b = batch(draft); } catch (m) { err = String(m); return rebuild(); }
    if (!b.length) { draft = null; return rebuild(); }
    set({ batch: b });
  }
  const redraw = f => () => { f(); rebuild(); };

  /* the token (design §2): the page only learns whether one exists and when it was made.
     Show opens a NATIVE window (agent_token_show returns nothing) with a native Copy button;
     Regenerate is a change like any other (a native window, before -> after). */
  async function tokenShow() {
    if (busy) return; busy = true; err = "";
    try { await inv("agent_token_show"); }
    catch (e) { err = String(e && e.message || e); console.error("[agent] token:", err); }
    busy = false;
    rebuild();
  }
  function tcpSection(pg, d) {
    const tcp = R.tcp || {}, addrs = R.tcpAddrs || [];
    const card = section(pg, "agent-section-tcp", "Network (TCP)");
    let [r, info] = row(card, tr("agent-tcp", "Offer this vault on a TCP port"),
      tr("agent-tcp-desc", "Lets agents connect by URL. Each request needs the token."));
    r.dataset.agent = "tcp";
    if (tcp.on && !addrs.length) info.appendChild(el("div", "sdesc agentwarn", tr("agent-tcp-closed", "On, but not listening (MCP is off for this vault, or the port could not be opened: see the log).")));
    for (const a of addrs) {
      const x = el("div", "sdesc agenttcpaddr" + (loopback(a) ? "" : " agentwarn"), tr("agent-tcp-listening", "Listening: http://" + a + "/mcp", { addr: a }));
      if (!loopback(a)) x.title = tr("agent-tcp-net-warn", "Reachable from the network");
      info.appendChild(x);
    }
    r.appendChild(toggle(d.tcp, redraw(() => { d.tcp = !d.tcp; }), tr("agent-tcp", "Offer this vault on a TCP port")));

    const range = (tcp.autoRange || []).join("–");
    [r, info] = row(card, tr("agent-tcp-port", "Port"),
      tr("agent-tcp-port-desc", "A port, or auto (first free in " + range + ").", { range }));
    const pi = el("input", "agenttcpport"); pi.type = "text"; pi.value = d.port;
    pi.spellcheck = false; pi.maxLength = 5; pi.size = 6; pi.setAttribute("aria-label", tr("agent-tcp-port", "Port"));
    pi.oninput = () => { d.port = pi.value; };
    r.appendChild(pi);

    [r, info] = row(card, tr("agent-tcp-bind", "Address"),
      tr("agent-tcp-bind-desc", "127.0.0.1 unless the network option is on. No TLS."));
    const bi = el("input", "agenttcpbind"); bi.type = "text"; bi.value = d.bind;
    bi.spellcheck = false; bi.maxLength = 64; bi.setAttribute("aria-label", tr("agent-tcp-bind", "Address"));
    bi.oninput = () => { d.bind = bi.value; };
    r.appendChild(bi);

    [r, info] = row(card, tr("agent-tcp-network", "Reachable from the network"),
      tr("agent-tcp-network-desc", "Allows a non-loopback address. The token is still needed."));
    r.dataset.agent = "network";
    if (tcp.network) info.appendChild(el("div", "sdesc agentwarn", tr("agent-tcp-network-on", "On: this vault's port may be reachable from other machines.")));
    // off = back to loopback
    r.appendChild(toggle(d.network, redraw(() => { d.network = !d.network; if (!d.network) d.bind = "127.0.0.1"; }), tr("agent-tcp-network", "Reachable from the network")));

    // token: whether one exists and when it was made; Show / Regenerate act at once, natively
    const made = tcp.tokenCreated ? new Date(tcp.tokenCreated).toLocaleString() : "";
    [r, info] = row(card, tr("agent-tcp-token", "Token"),
      !tcp.tokenSet ? tr("agent-tcp-token-none", "Made when TCP is first turned on.")
        : made ? tr("agent-tcp-token-made", "Set, made " + made + ". Send it as the Authorization: Bearer header. Show opens a system window with a Copy button; Regenerate ends its use at once.", { date: made })
        : tr("agent-tcp-token-set", "Set. Send it as the Authorization: Bearer header. Show opens a system window with a Copy button; Regenerate ends its use at once."));
    r.dataset.agent = "token";
    const tc = el("div", "sctl");
    if (tcp.tokenSet) {
      const sh = el("button", "sbtn", tr("agent-tcp-show", "Show"));
      sh.onclick = ev => { ev.stopPropagation(); tokenShow(); };
      tc.appendChild(sh);
      const rg = el("button", "sbtn mod-warning", tr("agent-tcp-regen", "Regenerate"));
      rg.onclick = ev => { ev.stopPropagation(); set({ tcpToken: "regenerate" }); };
      tc.appendChild(rg);
    }
    r.appendChild(tc);

    // connect by URL: the token stays a placeholder here (the user pastes it)
    const url = "http://" + (addrs.find(loopback) || addrs[0] || "127.0.0.1:" + (tcp.port == null ? "<port>" : tcp.port)) + "/mcp";
    codeBlock(card, tr("agent-snip-tcp", "Claude Code over TCP"),
      "claude mcp add --transport http opensidian " + url + " --header \"Authorization: Bearer <token>\"");
  }

  /* the three coarse switches for this vault (design §3): one press = one change
     ({"access": {read, write}}) = one native window saying what it grants or removes.
     Write implies Read: turning Write on turns Read on, turning Read off turns Write off. */
  function coarse(card) {
    const a = R.access || { read: false, write: false };
    const rows = [
      ["read", "agent-read-all", "Read all", "agent-read-all-desc", "Agents may read the notes of this vault.",
        a.read, () => a.read ? { read: false, write: false } : { read: true, write: a.write }],
      ["write", "agent-write-all", "Write all", "agent-write-all-desc", "Agents may also edit the notes of this vault.",
        a.write, () => a.write ? { read: true, write: false } : { read: true, write: true }],
      ["readwrite", "agent-read-write", "Read & write", "agent-read-write-desc", "Both. Off removes all access to this vault.",
        a.read && a.write, () => a.read && a.write ? { read: false, write: false } : { read: true, write: true }],
    ];
    for (const [k, id, en, did, den, on, next] of rows) {
      const [r] = row(card, tr(id, en), tr(did, den));
      r.dataset.agentaccess = k;
      r.appendChild(toggle(on, () => set({ access: next() }), tr(id, en)));
    }
  }

  function build(pg) {
    if (!pg) return;
    pg.innerHTML = ""; pg.className = "rows";
    if (!R) {
      pg.appendChild(el("div", "sempty", tr("agent-loading", "Loading…")));
      refresh().then(rebuild, e => {
        pg.innerHTML = "";
        const m = String(e && e.message || e);
        pg.appendChild(el("div", "sempty", tr("agent-unavailable", "MCP settings could not be read: " + m, { error: m })));
      });
      return;
    }
    if (!draft) draft = freshDraft();
    const d = draft;
    // access: every switch here asks in a system window (Cancel changes nothing)
    let card = section(pg, "agent-section-access", "Access");
    // #563: THIS vault's switch (stored per vault in the app config, asked in the native window
    // that names the vault); data-agent="enabled" kept so the census/harness hooks still find it
    let [r, info] = row(card, tr("agent-vault-switch", "MCP for this vault"),
      tr("agent-vault-switch-desc", "Lets agents use this vault over MCP. Each vault has its own switch."));
    r.dataset.agent = "enabled";
    const st = el("div", "sdesc agentstatus", status()); info.appendChild(st);
    if (err) info.appendChild(el("div", "sdesc agenterr", tr("agent-error", "Could not change MCP settings: " + err, { error: err })));
    r.appendChild(toggle(!!R.served, () => set({ served: !R.served }), tr("agent-vault-switch", "MCP for this vault")));
    coarse(card);
    // agent edits need File recovery for this vault (never switched on from here)
    if (R.fileRecovery === false && (R.mode === "edit" || d.mode === "edit")) {
      const n = el("div", "sdesc agentfrnote",
        tr("agent-edit-needs-recovery", "File recovery is off for this vault: agent edits are refused until you turn File recovery on."));
      n.dataset.agent = "recovery-off";
      n.setAttribute("role", "note");
      info.appendChild(n);
    }

    // connected clients
    card = section(pg, "agent-section-clients", "Connected clients");
    // the neutral focus target of rebuild() when the focused client row is gone (bot review #575)
    { const h = card.previousElementSibling; h.dataset.agent = "clients-head"; h.tabIndex = -1; }
    const cl = R.clients || [];
    if (!cl.length) row(card, tr("agent-clients-none", "No agent is connected."), null);
    for (const c of cl) {
      const name = String(c.client || "?") + " " + tr("agent-client-self", "(self-reported)");
      const bits = [];
      if (c.hint) bits.push(tr("agent-client-hint", "started from " + c.hint, { program: String(c.hint) }));
      if (c.last) bits.push(tr("agent-client-last", "last call: " + c.last, { name: String(c.last) }));
      // refused calls of this session; "without a question" = refused silently (mcp::denied rationing)
      const nr = Number(c.refused) || 0, ns = Number(c.suppressed) || 0;
      if (nr) bits.push(tr("agent-client-refused", nr + " refused", { n: String(nr) }));
      if (ns) bits.push(tr("agent-client-suppressed", ns + " without a question", { n: String(ns) }));
      [r] = row(card, name, bits.join(" · ") || null);
      r.dataset.agentclient = String(c.id);
      r.dataset.agentrefused = String(nr);
      const b = el("button", "sbtn mod-warning", tr("agent-revoke", "Revoke"));
      b.onclick = ev => { ev.stopPropagation(); revoke(c.id); };
      r.appendChild(b);
    }

    // Advanced: collapsed by default; one Save = one batch = one system window
    const adv = el("details", "agentadv"); adv.open = advOpen;
    adv.ontoggle = () => { advOpen = adv.open; };
    const sum = el("summary", "ssec", tr("agent-advanced", "Advanced")); sum.dataset.agent = "advanced";
    adv.appendChild(sum); pg.appendChild(adv);

    card = section(adv, "agent-section-mode", "Access mode");
    [r] = row(card, tr("agent-mode", "Access mode"),
      tr("agent-mode-desc", "Read, Suggest edits for your review, or Edit directly."));
    const seg = el("div", "sctl agentmodeseg");
    seg.setAttribute("role", "radiogroup"); seg.setAttribute("aria-label", tr("agent-mode", "Access mode"));
    for (const [v, id, en] of MODES) {
      const b = el("button", "sbtn" + (v === d.mode ? " acc" : ""), tr(id, en));
      b.dataset.agentmode = v;
      b.setAttribute("role", "radio"); b.setAttribute("aria-checked", v === d.mode ? "true" : "false");
      b.onclick = ev => { ev.stopPropagation(); b.focus({ preventScroll: true }); d.mode = v; rebuild(); };   // #564: same as the install choice
      seg.appendChild(b);
    }
    r.appendChild(seg);

    card = section(adv, "agent-section-tools", "Tools");
    row(card, null, tr("agent-tools-desc", "Turn single tools off for this vault."));
    for (const t of R.tools || []) {
      const need = t.need === "allowlist" ? tr("agent-need-allowlist", "needs an allowed command")
        : t.need === "always" ? tr("agent-need-always", "in every mode")
        : tr("agent-need", "needs " + modeName(t.need), { v: modeName(t.need) });
      [r] = row(card, t.name, need);
      r.dataset.agenttool = t.name;
      r.appendChild(toggle(!d.toolsOff.has(t.name), redraw(() => { if (d.toolsOff.has(t.name)) d.toolsOff.delete(t.name); else d.toolsOff.add(t.name); }), t.name));
    }

    card = section(adv, "agent-section-commands", "Allowed commands");
    row(card, null, tr("agent-commands-desc", "View commands agents may run. None by default."));
    for (const id of R.safeCommands || []) {
      [r] = row(card, id, null);
      r.dataset.agentcmd = id;
      r.appendChild(toggle(d.commands.has(id), redraw(() => { if (d.commands.has(id)) d.commands.delete(id); else d.commands.add(id); }), id));
    }

    card = section(adv, "agent-section-folders", "Folders");
    const area = (label, desc, k) => {
      const [, inf] = row(card, label, desc);
      const t = el("textarea", "agentfolders"); t.rows = 3; t.value = d[k]; t.spellcheck = false;
      t.style.width = "100%"; t.dataset.agentfolders = k;
      t.oninput = () => { d[k] = t.value; };
      inf.appendChild(t);
    };
    area(tr("agent-include", "Only these folders"), tr("agent-include-desc", "One folder per line. Empty = the whole vault."), "include");
    area(tr("agent-exclude", "Never these folders"), tr("agent-exclude-desc", "One folder per line. Wins over the list above."), "exclude");

    // "Always deny" answers (mcp::denied): refused without a question. Removing one is a change
    // like any other: agent_set {"askDeny": [...]} -> a native window (before -> after)
    card = section(adv, "agent-section-askdeny", "Never ask about");
    row(card, null, tr("agent-askdeny-desc", "Refused calls you set to Always deny. Removal asks first."));
    const nd = R.askDeny || [];
    if (!nd.length) row(card, tr("agent-askdeny-none", "Nothing here."), null);
    for (const k of nd) {
      [r] = row(card, String(k), null);
      r.dataset.agentaskdeny = String(k);
      const b = el("button", "sbtn", tr("agent-askdeny-remove", "Remove"));
      b.onclick = ev => { ev.stopPropagation(); set({ askDeny: nd.filter(x => x !== k) }); };
      r.appendChild(b);
    }

    tcpSection(adv, d);

    // Save / Discard: the whole draft as one request
    card = section(adv, "agent-section-save", "Save");
    [r, info] = row(card, null, tr("agent-save-desc", "Saves the changes above. A system window asks first."));
    if (err) info.appendChild(el("div", "sdesc agenterr", tr("agent-error", "Could not change MCP settings: " + err, { error: err })));
    const sc = el("div", "sctl");
    const sv = el("button", "sbtn mod-cta", tr("agent-save", "Save")); sv.dataset.agent = "save";
    sv.onclick = ev => { ev.stopPropagation(); save(); };
    const dc = el("button", "sbtn", tr("agent-discard", "Discard")); dc.dataset.agent = "discard";
    dc.onclick = ev => { ev.stopPropagation(); draft = null; err = ""; rebuild(); };
    sc.appendChild(sv); sc.appendChild(dc); r.appendChild(sc);

    // connect snippets
    const kinds = [["linux", "agent-snip-linux", "Linux (package or AppImage)"], ["flatpak", "agent-snip-flatpak", "Flatpak"], ["macos", "agent-snip-macos", "macOS"], ["windows", "agent-snip-windows", "Windows"]];
    if (!install) install = BIN[R.install] || R.install === "windows" ? R.install : "linux";
    card = section(pg, "agent-section-connect", "Connect an agent");
    [r] = row(card, null, tr("agent-connect-desc", "Add opensidian to your agent once. Pick your install."));
    r.classList.add("agentconnect");   // #563: the install choice drops below when line + choice do not fit, the line stays one line
    const ks = el("div", "sctl agentinstall");
    for (const [k, id, en] of kinds) {
      const b = el("button", "sbtn" + (k === install ? " acc" : ""), tr(id, en));
      b.dataset.agentinstall = k;
      b.onclick = ev => { ev.stopPropagation(); b.focus({ preventScroll: true }); install = k; rebuild(); };   // #564: focus it (a click may not), rebuild keeps it
      ks.appendChild(b);
    }
    r.appendChild(ks);
    for (const [id, en, text] of snippets(install)) codeBlock(card, tr(id, en), text);
    if (R.path) row(card, null, tr("agent-vault-note", "Several vaults open? Add --vault " + R.path + " after --mcp to reach this one.", { path: String(R.path) }));

    // claim hook (§11.9)
    card = section(pg, "agent-section-claim", "Claim hook");
    codeBlock(card, tr("agent-claim-desc", "Claude Code hook, needs jq: marks its edits as agent edits."), claimHook(install));
    if (typeof updateTitle === "function") updateTitle();
  }

  /* census (OPENSIDIAN_CENSUS=1 only, ui/census.js), while the pane is open:
     [agentp:<this vault's switch 1|0>/<mode>/<running 1|0>/<clients>/<tool rows>/<command rows>/<snippets>/<install>]
     and [agentsw:x,y] (this vault's switch centre, #563), [agentacc:<read 1|0>,<write 1|0>] and
     [agentacc<read|write|readwrite>:x,y] (the coarse switches' centres),
     [agentrv:<client id>@x,y;...] (each connected-client row's Revoke centre, in row order) and
     [agentfoc:rv=<client id>|clients-head|other|none] (where the keyboard focus is, bot review #575) */
  /*#census-fn*/
  function tok() {
    if (!R || !open()) return "";
    const pg = document.getElementById("spage"), q = s => pg ? pg.querySelectorAll(s).length : 0;
    const sw = pg && pg.querySelector('[data-agent="enabled"] .sctl.toggle');
    const c = sw ? sw.getBoundingClientRect() : null;
    return " [agentp:" + (R.served ? 1 : 0) + "/" + R.mode + "/" + (R.running ? 1 : 0) + "/" + (R.clients || []).length + "/" +
      q("[data-agenttool]") + "/" + q("[data-agentcmd]") + "/" + q("pre.agentcode") + "/" + install + "]" +
      (c ? " [agentsw:" + Math.round(c.left + c.width / 2) + "," + Math.round(c.top + c.height / 2) + "]" : "") +
      " [agentacc:" + (R.access && R.access.read ? 1 : 0) + "," + (R.access && R.access.write ? 1 : 0) + "]" +
      ["read", "write", "readwrite"].map(k => {
        const s = pg && pg.querySelector('[data-agentaccess="' + k + '"] .sctl.toggle'), b = s ? s.getBoundingClientRect() : null;
        return b ? " [agentacc" + k + ":" + Math.round(b.left + b.width / 2) + "," + Math.round(b.top + b.height / 2) + "]" : "";
      }).join("") +
      " [agentrv:" + (pg ? [...pg.querySelectorAll("[data-agentclient] button")].map(b => {
        const r = b.getBoundingClientRect();
        return b.closest("[data-agentclient]").dataset.agentclient + "@" + Math.round(r.left + r.width / 2) + "," + Math.round(r.top + r.height / 2);
      }).join(";") : "") + "]" +
      " [agentfoc:" + (() => {
        const a = document.activeElement;
        if (!pg || !a || a === document.body || !pg.contains(a)) return "none";
        const rw = a.closest("[data-agentclient]");
        if (rw) return "rv=" + rw.dataset.agentclient;
        return a.dataset.agent === "clients-head" ? "clients-head" : "other";
      })() + "]";
  }
  /* the status-bar badge and the activity feed (design §3). The badge shows while this
     vault's agent socket is listening: "idle", or "active" for ACTIVE_MS after an agent call;
     its hover names the last call. A click opens/closes the feed: a side panel, CLOSED by
     default, listing every call this process saw (agent_activity, Rust's in-memory log, then
     the agent:activity events). No toast, no pop-up: nothing here appears unasked except the
     small badge. */
  const ACTIVE_MS = 4000, FEED_MAX = 500;
  let feed = [], feedOpen = false, on = false, activeT = 0, badge = null, panel = null;
  let tcpAddrs = [];       // the TCP addresses this vault listens on (agent:sessions "tcp", agent_get "tcpAddrs")
  let refusedN = 0;        // refused calls over the connected sessions (agent:sessions / agent_get "clients[].refused")
  const refusedOf = cl => (cl || []).reduce((a, c) => a + (Number(c && c.refused) || 0), 0);
  /* the badge and the feed live in a closed shadow root on a host outside <body>: the vault's
     CSS snippets and themes do not reach inside, and the few properties that do reach the host
     are pinned inline with !important on every paint. #561: the colours are the theme's, taken
     from the element of the same kind (the badge paints as a pane status bar item, "0 backlinks";
     the feed as a menu), see themeCols(). They reach the shadow as host custom properties
     resolved to rgb, never the raw variable text, and a pair whose ink hardly differs from its
     background falls back to the system colours, so a snippet cannot make the text invisible. */
  const PIN = [["display", "block"], ["visibility", "visible"], ["opacity", "1"], ["position", "fixed"], ["top", "auto"], ["left", "auto"],
    ["right", "0"], ["bottom", "0"], ["width", "0"], ["height", "0"], ["overflow", "visible"], ["z-index", "2147483000"],
    ["transform", "none"], ["translate", "none"], ["scale", "none"], ["rotate", "none"], ["filter", "none"], ["backdrop-filter", "none"],
    ["clip-path", "none"], ["mask", "none"], ["contain", "none"], ["content-visibility", "visible"], ["mix-blend-mode", "normal"],
    ["pointer-events", "none"], ["margin", "0"], ["padding", "0"], ["border", "0"], ["zoom", "1"], ["font-size", "12px"],
    ["line-height", "normal"], ["font-family", "system-ui, sans-serif"], ["color", "CanvasText"], ["direction", "ltr"]];
  const SHADOW_CSS = `
#agentbadge { position: fixed; right: 12px; bottom: 36px; display: flex; align-items: center; gap: 6px;
  padding: 2px 10px; border-radius: var(--ab-rad, 10px); background: var(--ab-bg, Canvas); color: var(--ab-fg, CanvasText); font-size: 12px;
  border: var(--ab-bdw, 1px) solid var(--ab-bdc, GrayText); pointer-events: auto; cursor: pointer }
#agentbadge::before { content: ""; width: 8px; height: 8px; border-radius: 50%; background: var(--ab-muted, GrayText) }
#agentbadge[data-st="active"]::before { background: var(--ab-acc, Highlight) }
[hidden] { display: none !important }
.agentwarn { color: var(--ab-warn, Mark) }
#agentfeed { position: fixed; right: 12px; bottom: 64px; width: 340px; max-width: calc(100vw - 24px); max-height: 50vh;
  display: flex; flex-direction: column; background: var(--af-bg, Canvas); color: var(--af-fg, CanvasText); pointer-events: auto;
  border: var(--af-bdw, 1px) solid var(--af-bdc, GrayText); border-radius: var(--af-rad, 8px); font-size: 12px; overflow: hidden }
#agentfeed .agentfeed-head { display: flex; justify-content: space-between; align-items: center; padding: 6px 10px; font-weight: 600 }
#agentfeed button { font: inherit; color: inherit; background: none; border: 0; cursor: pointer }
#agentfeed ul { list-style: none; margin: 0; padding: 0 6px 6px; overflow-y: auto }
#agentfeed li { display: flex; gap: 8px; padding: 2px 4px; white-space: nowrap }
#agentfeed .agentfeed-tool { flex: 1; overflow: hidden; text-overflow: ellipsis }
#agentfeed .agentfeed-target { overflow: hidden; text-overflow: ellipsis; max-width: 110px }
#agentfeed .agentfeed-client { color: var(--af-muted, GrayText); overflow: hidden; text-overflow: ellipsis; max-width: 110px }
#agentfeed li.refused .agentfeed-st { color: var(--ab-err, Mark) }`;
  let host = null, shadow = null, watch = null, themeWatch = null, cols = null, colsDirty = true;
  /* #561 what the theme paints for the element of the same kind: the badge <- the pane's status bar
     (.status, "0 backlinks"), the feed <- the menu surface (.ctxmenu), the toasts' reference <- a plugin
     Notice (.notice-container > .notice). Background as PAINTED (translucent layers composited down to
     the first opaque ancestor, the census [tlr:] rule), ink and border composited over it, all rgb
     arrays: no variable text crosses into the shadow (a var holding url() would load it there). Read
     from the pane's own status bar when one shows, else from probes of the same classes that live
     only for this one synchronous read (so nothing else ever finds a stray .status/.ctxmenu). */
  const rgba = s => { const m = (s || "").match(/[\d.]+/g) || []; if (m.length < 3) return null; const k = /^color\(/.test(s) ? 255 : 1; return [+m[0] * k, +m[1] * k, +m[2] * k, m.length > 3 ? +m[3] : 1]; };
  function painted(e) {
    const L = [];
    for (let x = e; x && x.nodeType === 1; x = x.parentElement) { const c = rgba(getComputedStyle(x).backgroundColor); if (!c || c[3] === 0) continue; L.push(c); if (c[3] >= 1) break; }
    if (!L.length) return null;
    let c = L[L.length - 1].slice(0, 3);
    for (let i = L.length - 2; i >= 0; i--) { const l = L[i]; c = c.map((v, j) => v * (1 - l[3]) + l[j] * l[3]); }
    return c.map(Math.round);
  }
  const over = (s, bg) => { const c = rgba(s); return c && bg ? c.slice(0, 3).map((v, j) => Math.round(v * c[3] + bg[j] * (1 - c[3]))) : null; };
  const lum = c => { const f = v => { v /= 255; return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); }; return 0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2]); };
  const contrast = (a, b) => { const x = lum(a), y = lum(b); return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05); };
  function boxCols(e) {   // { bg, fg, bdw, bdc, rad } as painted, or null when it paints nothing
    const bg = painted(e); if (!bg) return null;
    const cs = getComputedStyle(e), rad = cs.borderTopLeftRadius;
    return { bg, fg: over(cs.color, bg), bdw: Math.round(parseFloat(cs.borderTopWidth)) || 0, bdc: over(cs.borderTopColor, bg) || bg,
      rad: /^\d+(\.\d+)?px$/.test(rad) ? rad : "" };
  }
  function themeRefs() {
    const B = document.body; if (!B) return null;
    const P = el("div"); P.setAttribute("aria-hidden", "true");
    P.style.cssText = "position:fixed!important;left:-10000px!important;top:0!important;visibility:hidden!important;pointer-events:none!important";
    const mk = (cls, par) => (par || P).appendChild(el("div", cls));
    const ink = k => { const s = mk(null); s.style.color = "var(" + k + ")"; return s; };
    const st = [...document.querySelectorAll("#main .pane .status")].find(e => e.getClientRects().length) || mk("status");
    const mn = mk("ctxmenu"), nt = mk("notice", mk("notice-container"));
    const w = ink("--text-warning"), er = ink("--text-error"), ac = ink("--interactive-accent"), mu = ink("--text-muted");
    B.appendChild(P);
    try {
      const b = boxCols(st), f = boxCols(mn);
      return { b, f, pn: boxCols(nt),
        warn: b && over(getComputedStyle(w).color, b.bg), acc: b && over(getComputedStyle(ac).color, b.bg),
        err: f && over(getComputedStyle(er).color, f.bg), muted: f && over(getComputedStyle(mu).color, f.bg) };
    } finally { P.remove(); }
  }
  function themeCols() {
    if (cols && !colsDirty) return cols;
    const r = themeRefs(); if (!r) return null;
    // a pair the user could not read (ink within 2:1 of its background) keeps the system colours
    if (r.b && !(r.b.fg && contrast(r.b.fg, r.b.bg) >= 2)) r.b = null;
    if (r.f && !(r.f.fg && contrast(r.f.fg, r.f.bg) >= 2)) r.f = null;
    cols = r; colsDirty = false;
    return cols;
  }
  // the observer is off while pin() writes, so its own writes never call it again
  function pin() {
    if (!host) return;
    if (watch) watch.disconnect();
    for (const [k, v] of PIN) host.style.setProperty(k, v, "important");
    const dark = document.body && document.body.classList.contains("theme-dark");
    host.style.setProperty("color-scheme", dark ? "dark" : "light", "important");
    const c = themeCols() || {}, b = c.b, f = c.f, rgb = a => a ? "rgb(" + a.join(",") + ")" : "",
      set = (k, v) => { if (v !== "" && v != null) host.style.setProperty(k, String(v), "important"); else host.style.removeProperty(k); };
    set("--ab-bg", b && rgb(b.bg)); set("--ab-fg", b && rgb(b.fg)); set("--ab-bdw", b ? b.bdw + "px" : ""); set("--ab-bdc", b && rgb(b.bdc));
    set("--ab-rad", b && b.rad); set("--ab-muted", b && rgb(b.fg)); set("--ab-acc", b && rgb(c.acc)); set("--ab-warn", b && rgb(c.warn));
    set("--af-bg", f && rgb(f.bg)); set("--af-fg", f && rgb(f.fg)); set("--af-bdw", f ? f.bdw + "px" : ""); set("--af-bdc", f && rgb(f.bdc));
    set("--af-rad", f && f.rad); set("--af-muted", f && rgb(c.muted)); set("--ab-err", f && rgb(c.err));
    if (host.parentNode !== document.documentElement) document.documentElement.appendChild(host);
    if (watch) watch.observe(host, { attributes: true });
  }
  // a theme, snippet, light/dark or translucency change: read the colours again on the next frame
  /* #474 the census publishes through document.title on every keystroke: <title> mutations in head are not a
     theme change. Counting them rebuilt the hidden references (body append + style recalc + layout) one frame
     after every key, the ~60 ms settle floor of flatkeys. Same filter as stokWatch (#570). */
  const inTitleN = n => { const e = n && (n.nodeType === 1 ? n : n.parentElement); return !!(e && e.closest && e.closest("title")); };
  const onlyTitleL = l => { for (const n of l) if (!(n.nodeType === 1 && n.tagName === "TITLE") && !inTitleN(n)) return false; return true; };
  function themeDirty(recs) {
    if (colsDirty) return;
    if (recs && recs.length && recs.every(r => inTitleN(r.target) || (r.type === "childList" && onlyTitleL(r.addedNodes) && onlyTitleL(r.removedNodes)))) return;
    colsDirty = true; requestAnimationFrame(pin);
  }
  function presence() {
    if (shadow) return shadow;
    host = document.createElement("div");
    host.setAttribute("data-agent-presence", "");
    shadow = host.attachShadow({ mode: "closed" });
    const st = document.createElement("style"); st.textContent = SHADOW_CSS; shadow.appendChild(st);
    try { watch = new MutationObserver(pin); } catch (_) {}
    try {
      themeWatch = new MutationObserver(themeDirty);
      themeWatch.observe(document.head, { childList: true, subtree: true, characterData: true });
      themeWatch.observe(document.documentElement, { attributes: true, attributeFilter: ["class", "style"] });
      if (document.body) themeWatch.observe(document.body, { attributes: true, attributeFilter: ["class", "style"] });
    } catch (_) {}
    pin();
    return shadow;
  }
  function badgeEl() {
    if (badge) return badge;
    badge = el("div", "status-bar-item");
    badge.id = "agentbadge"; badge.hidden = true; badge.dataset.st = "idle";
    badge.appendChild(el("span", null, tr("agent-badge", "Agent")));
    badge.appendChild(el("span", "agenttcp"));   // "TCP <addr>", warning colour off loopback
    badge.appendChild(el("span", "agentrefused"));   // "N refused" over every session (agent:sessions), hidden at 0
    badge.setAttribute("role", "button"); badge.tabIndex = 0;
    badge.onclick = ev => { ev.stopPropagation(); feedShow(!feedOpen); };
    badge.onkeydown = ev => { if (ev.key === " " || ev.key === "Enter") { ev.preventDefault(); feedShow(!feedOpen); } };
    presence().appendChild(badge);
    return badge;
  }
  function badgePaint() {
    const b = badgeEl(), calls = feed.filter(x => x && x.tool !== "proposals" && x.tool !== "earlier"), last = calls[calls.length - 1];
    pin();
    b.hidden = !on;
    b.dataset.st = activeT ? "active" : "idle";
    const t = b.querySelector(".agenttcp"), shown = on ? tcpAddrs : [];
    t.textContent = shown.length ? "TCP " + shown.join(", ") : "";
    t.hidden = !shown.length;
    t.classList.toggle("agentwarn", shown.some(a => !loopback(a)));
    const rf = b.querySelector(".agentrefused"), nr = on ? refusedN : 0;
    rf.textContent = nr ? tr("agent-badge-refused", nr + " refused", { n: String(nr) }) : "";
    rf.hidden = !nr;
    rf.classList.toggle("agentwarn", !!nr);
    b.dataset.refused = String(nr);
    b.title = last ? tr("agent-badge-last", "Last agent call: " + last.tool + " by " + last.client + ". Click for the activity feed.", { name: String(last.tool || ""), program: String(last.client || "") })
      : tr("agent-badge-idle", "MCP is on for this vault, no agent call yet. Click for the activity feed.");
    if (!on && feedOpen) feedShow(false);
    if (typeof updateTitle === "function") updateTitle();
  }
  const hhmmss = ms => { const d = new Date(ms || 0), p = n => String(n).padStart(2, "0"); return p(d.getHours()) + ":" + p(d.getMinutes()) + ":" + p(d.getSeconds()); };
  function feedRow(e) {
    const li = el("li", "agentfeed-row" + (e.ok ? "" : " refused"));
    li.appendChild(el("span", "agentfeed-at", hhmmss(e.at)));
    li.appendChild(el("span", "agentfeed-tool", String(e.tool || "")));
    // what the call read or changed: the note, folder or search
    if (e.target) { const tg = li.appendChild(el("span", "agentfeed-target", String(e.target))); tg.title = String(e.target); }
    li.appendChild(el("span", "agentfeed-client", String(e.client || "")));
    li.appendChild(el("span", "agentfeed-st", e.ok ? tr("agent-feed-ok", "ok") : tr("agent-feed-refused", "refused")));
    if (!e.ok && e.error) li.title = String(e.error);
    // a claim: the note it labels and the process that sent it, on hover
    if (e.tool === "claim") li.title = [e.path, e.from, li.title].filter(Boolean).map(String).join("\n");
    // the app removed old proposals (expiry or the vault's limit): how many, the details on hover
    if (e.tool === "proposals" && e.pruned) {
      li.querySelector(".agentfeed-client").textContent = tr("agent-feed-pruned", "Old proposals removed: " + e.pruned, { n: Number(e.pruned) || 0 });
      li.title = String(e.note || "");
    }
    // an agent's calls that no longer fit into the feed: counted, the notes they named on hover
    if (e.tool === "earlier") {
      li.querySelector(".agentfeed-tool").textContent = tr("agent-feed-earlier", "Earlier calls: " + e.calls, { n: Number(e.calls) || 0 });
      const names = (Array.isArray(e.targets) ? e.targets : []).map(String);
      if (Number(e.more) > 0) names.push(tr("agent-feed-earlier-more", "and " + e.more + " more", { n: Number(e.more) || 0 }));
      li.title = names.join("\n");
    }
    return li;
  }
  function feedPaint() {
    if (!panel) return;
    const ul = panel.querySelector("ul");
    ul.textContent = "";
    if (!feed.length) ul.appendChild(el("li", "agentfeed-empty", tr("agent-feed-empty", "No agent calls yet.")));
    for (let i = feed.length - 1; i >= 0; i--) ul.appendChild(feedRow(feed[i]));   // newest first
  }
  async function feedShow(open) {
    feedOpen = !!open;
    if (feedOpen && !panel) {
      panel = el("aside"); panel.id = "agentfeed"; panel.hidden = true;
      const h = el("div", "agentfeed-head");
      h.appendChild(el("span", null, tr("agent-feed-title", "Agent activity")));
      const x = el("button", "sbtn", "×");
      x.setAttribute("aria-label", tr("agent-feed-close", "Close")); x.title = x.getAttribute("aria-label");
      x.onclick = ev => { ev.stopPropagation(); feedShow(false); };
      h.appendChild(x); panel.appendChild(h); panel.appendChild(el("ul"));
      presence().appendChild(panel);
    }
    if (feedOpen) { try { feed = (await inv("agent_activity")) || []; } catch (e) { console.error("[agent] activity:", e); } feedPaint(); }
    if (panel) panel.hidden = !feedOpen;
    if (typeof updateTitle === "function") updateTitle();
  }
  function onActivity(e) {
    feed.push(e || {});
    // over the cap: read the feed again from Rust (it keeps every agent's share and sums up the rest)
    if (feed.length > FEED_MAX) { feed = feed.slice(-FEED_MAX); inv("agent_activity").then(v => { feed = v || feed; if (feedOpen) feedPaint(); }, () => {}); }
    clearTimeout(activeT);
    activeT = setTimeout(() => { activeT = 0; badgePaint(); }, ACTIVE_MS);
    if (feedOpen) feedPaint();
    badgePaint();
  }
  /* census (OPENSIDIAN_CENSUS=1 only): [agentb:<hidden|idle|active>/<feed open 1|0>/<feed rows>/<x>,<y>]
     [agentref:<refused shown on the badge>/<"Never ask about" rows in the open pane>] */
  /*#census-fn*/
  function btok() {
    const b = badge; if (!b) return "";
    const r = b.hidden ? null : b.getBoundingClientRect();
    const t = " [agentb:" + (b.hidden ? "hidden" : b.dataset.st) + "/" + (feedOpen && panel && !panel.hidden ? 1 : 0) + "/" +
      (panel ? panel.querySelectorAll("li.agentfeed-row").length : 0) +
      (r ? "/" + Math.round(r.left + r.width / 2) + "," + Math.round(r.top + r.height / 2) : "") + "]";
    const pg = open() ? document.getElementById("spage") : null;
    return t + " [agentref:" + (b.dataset.refused || 0) + "/" + (pg ? pg.querySelectorAll("[data-agentaskdeny]").length : 0) + "]" + stok();
  }
  /* census (OPENSIDIAN_CENSUS=1 only), #561: what the badge, the open feed and the app's toasts paint
     next to what their theme reference paints, read fresh (not the cached copy the badge uses):
     [agentsty:b=<bg>,<fg>,<bdw>,<bdc>,<x>,<y>,<w>,<h>,<ovf>|f=<same, the open feed>|sb=<bg>,<fg>,<bdw>,<bdc> (.status)
     |m=<same, .ctxmenu>|pn=<bg>,<fg> (plugin .notice)|n=<bg>,<fg>,<has class notice> (#notice)
     |u=<same, #updtoast as updToastShell builds it>|vw=<innerWidth>,<innerHeight>]  colours r.g.b, bdw px, ovf 1 = overflows */
  /* #570 read the references fresh by building them: a hidden .notice (themeRefs, updToastShell) appended to
     document.body and removed again on EVERY census read (each updateTitle, so each keystroke). A plugin watching
     body for notices (stock-legal: Notice cards are body descendants) saw an empty .notice per title update
     (T2 top10func copilot:log-file: the harness notice log filled up with them, the real "Copilot log cleared."
     never made it in), and every read forced a style recalc + layout per key. The references only change when
     the theme does: build them once per theme generation (a head / html / body class-or-style change bumps it),
     so a census read inserts nothing while the theme stands still. */
  let stokGen = 0, stokAt = -1, stokRefs = null, stokU = null, stokMo = null, stokBump = null;
  function stokWatch() {
    if (stokMo) return;
    try {
      /* the census itself publishes through document.title (<title> text in head): those mutations are not a
         theme change, and counting them rebuilt the references on every read again (g1 top10func still RED) */
      const inTitle = n => { const e = n && (n.nodeType === 1 ? n : n.parentElement); return !!(e && e.closest && e.closest("title")); };
      const onlyTitle = l => { for (const n of l) if (!(n.nodeType === 1 && n.tagName === "TITLE") && !inTitle(n)) return false; return true; };
      stokBump = recs => {
        for (const r of recs) {
          if (inTitle(r.target)) continue;
          if (r.type === "childList" && onlyTitle(r.addedNodes) && onlyTitle(r.removedNodes)) continue;
          stokGen++; return;
        }
      };
      const mo = new MutationObserver(stokBump);
      mo.observe(document.head, { childList: true, subtree: true, characterData: true, attributes: true });
      mo.observe(document.documentElement, { attributes: true, attributeFilter: ["class", "style"] });
      if (document.body) mo.observe(document.body, { attributes: true, attributeFilter: ["class", "style"] });
      stokMo = mo;
    } catch (_) {}
  }
  /*#census-fn*/
  function stok() {
    stokWatch();
    /* the observer callback is a microtask: a theme change in the SAME task as this read (applyTheme() toggles the
       body class, then updateTitle() publishes) is still queued. Drain it here so this read sees the new theme. */
    if (stokMo && stokBump) try { stokBump(stokMo.takeRecords()); } catch (_) {}
    if (!stokMo || !stokRefs || stokAt !== stokGen) { stokRefs = themeRefs(); stokU = null; stokAt = stokGen; }
    const r = stokRefs; if (!r) return "";
    const c = a => a ? a.join(".") : "-", bx = o => o ? [c(o.bg), c(o.fg), o.bdw, c(o.bdc)].join(",") : "",
      rect = e => { const q = e.getBoundingClientRect(); return [q.x, q.y, q.width, q.height].map(Math.round).join(",") + "," + (e.scrollWidth > e.clientWidth || e.scrollHeight > e.clientHeight ? 1 : 0); },
      ncard = e => { const o = boxCols(e); return o ? c(o.bg) + "," + c(o.fg) + "," + (e.classList.contains("notice") ? 1 : 0) : ""; }, out = [];
    if (badge && !badge.hidden) out.push("b=" + bx(boxCols(badge)) + "," + rect(badge));
    if (panel && !panel.hidden) out.push("f=" + bx(boxCols(panel)) + "," + rect(panel));
    out.push("sb=" + bx(r.b), "m=" + bx(r.f), "pn=" + (r.pn ? c(r.pn.bg) + "," + c(r.pn.fg) : ""));
    const n = document.getElementById("notice"); if (n) out.push("n=" + ncard(n));
    let u = document.getElementById("updtoast");
    if (u) out.push("u=" + ncard(u));
    else if (stokU != null) { if (stokU) out.push(stokU); }
    else if (typeof updToastShell === "function" && document.body) {
      u = updToastShell(); u.style.cssText = "position:fixed!important;left:-10000px!important;visibility:hidden!important";
      document.body.appendChild(u);
      try { stokU = "u=" + ncard(u); out.push(stokU); } finally { u.remove(); }
    }
    out.push("vw=" + innerWidth + "," + innerHeight);
    return " [agentsty:" + out.join("|") + "]";
  }
  // boot: the runtime may have started before this page listened — ask once the vault is bound
  (async () => {
    for (let i = 0; i < 30 && !R; i++) {
      try { await refresh(); } catch (_) { await new Promise(r => setTimeout(r, 1000)); }
    }
    if (R) { on = !!R.running; tcpAddrs = R.tcpAddrs || []; refusedN = refusedOf(R.clients); try { feed = (await inv("agent_activity")) || []; } catch (_) {} badgePaint(); }
  })();

  // opening the pane reads the stored settings again (a plugin may have changed them since; an unsaved draft is dropped)
  // setServed: the Core plugins row (ui/plugins/settings.js) flips THIS vault's served switch through agent_set,
  // the same native consent as this page; nothing here reads or writes .obsidian/core-plugins.json. Frozen and
  // non-writable so a plugin script cannot swap the functions the settings page calls.
  Object.defineProperty(window, "__osAgent", { writable: false, configurable: false, value: Object.freeze({
    build: pg => { draft = null; err = ""; R = null; build(pg); }, refresh, tok: () => tok() + btok(), get: () => R, feedShow,
    setServed: on => set({ served: !!on }), error: () => err,
  }) });
  // the runtime's session table changed (connect, revoke, access off): the open pane follows
  // whether the badge shows comes from agent_get (Rust), never from the event's payload: page
  // script can emit an "agent:sessions" event too, and must not be able to hide the badge with it
  try { T.event.listen("agent:sessions", e => {
    tcpAddrs = (e.payload && e.payload.tcp) || []; refusedN = refusedOf(e.payload && e.payload.clients);
    refresh().then(r => { on = !!(r && r.running); if (r) { tcpAddrs = r.tcpAddrs || []; refusedN = refusedOf(r.clients); } badgePaint(); rebuild(); }, () => badgePaint());
  }); } catch (_) {}
  try { T.event.listen("agent:activity", e => onActivity(e.payload)); } catch (_) {}
})();
