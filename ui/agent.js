// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* Settings › Agent access — the pane (design/mcp-design.md §3).
   The page holds NO agent-access state of its own: every row is drawn from agent_get
   (src-tauri/src/mcp/cfg.rs report + the socket runtime's status) and every press goes
   through agent_set, which asks in a NATIVE window before access goes on or the mode is
   raised (consent.rs Kind::Agent, Cancel is the default). Switching off and lowering apply at
   once. The vault is the window's own, derived in Rust; nothing here names a vault or a path
   the backend trusts. Nothing here is an enforcement point: the policy is checked in Rust on
   every call (mcp-core).
   No toasts, no pop-ups: a refused change is shown inline under the switch.
   Markup = the settings pane's own rows (.ssec, .scard, .srow/.sinfo/.slabel/.sdesc,
   .sctl.toggle, .sbtn), like ui/security.js. Strings: locales agent-*. */
(() => {
  "use strict";
  let R = null;            // last agent_get / agent_set answer
  let busy = false, err = "", install = null;
  let tokShown = null;     // this vault's TCP token, only while the user has pressed Show
  const T = window.__TAURI__;   // captured at load: plugins/loader.js deletes window.__TAURI__ before any plugin runs
  const I18 = window.I18N;      // captured at load, before any plugin script
  const inv = (c, a) => T.core.invoke(c, a);
  const tr = (id, en, args) => { try { if (I18 && typeof I18.tk === "function") return I18.tk(id, en, args); } catch (_) {} return en; };
  const el = (tag, cls, txt) => { const d = document.createElement(tag); if (cls) d.className = cls; if (txt != null) d.textContent = txt; return d; };
  const open = () => typeof settingsOpen !== "undefined" && settingsOpen && typeof sPane !== "undefined" && sPane === "agent";
  const rebuild = () => { if (open()) build(document.getElementById("spage")); };
  const MODES = [["read", "agent-mode-read", "Read"], ["suggest", "agent-mode-suggest", "Suggest"], ["edit", "agent-mode-edit", "Edit"]];
  const modeName = m => { const x = MODES.find(v => v[0] === m); return x ? tr(x[1], x[2]) : m; };

  async function refresh() { R = await inv("agent_get"); return R; }
  async function set(change) {
    if (busy) return; busy = true; err = "";
    try { R = await inv("agent_set", { change }); }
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
    if (!R.enabled) return tr("agent-status-off", "Status: off");
    if (!R.served) return tr("agent-status-not-served", "Status: on, but this vault is not served");
    if (!R.running) return tr("agent-status-stopped", "Status: on, but not listening (see the log)");
    const n = (R.clients || []).length;
    return n ? tr("agent-status-connected", "Status: listening, agents connected: " + n, { n: String(n) })
             : tr("agent-status-listening", "Status: listening, no agent connected");
  }

  /* connect snippets (§3): matched to the install type Rust reports, the others one click away */
  const BIN = { linux: "opensidian", flatpak: "flatpak run --command=opensidian dev.koto.opensidian", macos: "/Applications/opensidian.app/Contents/MacOS/opensidian" };
  function snippets(kind) {
    const cmd = BIN[kind].split(" ");
    const server = { command: cmd[0], args: cmd.slice(1).concat("--mcp") };
    const json = JSON.stringify({ mcpServers: { opensidian: server } }, null, 2);
    return [
      ["agent-snip-claude", "Claude Code", "claude mcp add opensidian -- " + BIN[kind] + " --mcp"],
      ["agent-snip-codex", "Codex", "codex mcp add opensidian -- " + BIN[kind] + " --mcp"],
      ["agent-snip-gemini", "Gemini CLI (~/.gemini/settings.json)", json],
      ["agent-snip-json", "Other clients (mcpServers JSON: Claude Desktop, Cursor, VS Code, Zed, …)", json],
    ];
  }
  function claimHook(kind) {
    const c = 'f=$(jq -r \'.tool_input.file_path // empty\'); [ -z "$f" ] || ' + BIN[kind] + ' claim "$f" --client claude-code; true';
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

  /* TCP (design §2): this vault's Streamable HTTP port. Rust decides everything (port clash,
     address check, consent for opening the port or a network address); the page only sends
     the wish. The token is fetched only on Show (agent_token), held in this closure while
     shown, never logged, never put in a URL or a snippet. */
  const loopback = a => /^127\./.test(a) || /^\[::1\]:/.test(a);
  async function tokenShow(show) {
    tokShown = null;
    if (show) {
      try { tokShown = await inv("agent_token"); }
      catch (e) { err = String(e && e.message || e); }
    }
    rebuild();
  }
  function tcpSection(pg) {
    const tcp = R.tcp || {}, addrs = R.tcpAddrs || [];
    const card = section(pg, "agent-section-tcp", "Network (TCP)");
    let [r, info] = row(card, tr("agent-tcp", "Offer this vault on a TCP port"),
      tr("agent-tcp-desc", "For agents that connect by URL (MCP Streamable HTTP), e.g. a harness on another machine through Tailscale or an SSH tunnel. Off by default; the socket keeps working either way. Every request needs this vault's token, and every new connection still asks you in a system window. Opening the port asks in a system window."));
    r.dataset.agent = "tcp";
    if (tcp.on && !addrs.length) info.appendChild(el("div", "sdesc agentwarn", tr("agent-tcp-closed", "On, but not listening (the main switch or this vault is off, or the port could not be opened: see the log).")));
    for (const a of addrs) {
      const d = el("div", "sdesc agenttcpaddr" + (loopback(a) ? "" : " agentwarn"), tr("agent-tcp-listening", "Listening: http://" + a + "/mcp", { addr: a }));
      if (!loopback(a)) d.title = tr("agent-tcp-net-warn", "Reachable from the network");
      info.appendChild(d);
    }
    r.appendChild(toggle(!!tcp.on, () => set({ tcp: !tcp.on }), tr("agent-tcp", "Offer this vault on a TCP port")));

    // port: a number, or auto (the first free port of the documented range)
    const range = (tcp.autoRange || []).join("–");
    [r, info] = row(card, tr("agent-tcp-port", "Port"),
      tr("agent-tcp-port-desc", "A port number, or auto: the first free port in " + range + ". A port another vault uses is refused.", { range }));
    const pi = el("input", "agenttcpport"); pi.type = "text"; pi.value = tcp.port == null ? "auto" : String(tcp.port);
    pi.spellcheck = false; pi.maxLength = 5; pi.size = 6; pi.setAttribute("aria-label", tr("agent-tcp-port", "Port"));
    const ps = el("button", "sbtn", tr("agent-tcp-save", "Save"));
    ps.onclick = ev => {
      ev.stopPropagation();
      const v = pi.value.trim().toLowerCase();
      if (v === "" || v === "auto") return set({ tcpPort: "auto" });
      if (!/^\d{1,5}$/.test(v) || +v < 1 || +v > 65535) { err = tr("agent-tcp-port-bad", "The port is a number from 1 to 65535, or auto."); return rebuild(); }
      set({ tcpPort: +v });
    };
    const pc = el("div", "sctl"); pc.appendChild(pi); pc.appendChild(ps); r.appendChild(pc);

    // address: loopback unless the network option is on (its own system-window question)
    [r, info] = row(card, tr("agent-tcp-bind", "Address"),
      tr("agent-tcp-bind-desc", "127.0.0.1 (this computer only) unless the network option is on. For a tailnet, prefer tailscale serve to the loopback port, or enter this machine's Tailscale address. Never a public interface: there is no TLS."));
    const bi = el("input", "agenttcpbind"); bi.type = "text"; bi.value = String(tcp.bind || "127.0.0.1");
    bi.spellcheck = false; bi.maxLength = 64; bi.setAttribute("aria-label", tr("agent-tcp-bind", "Address"));
    const bs = el("button", "sbtn", tr("agent-tcp-save", "Save"));
    bs.onclick = ev => { ev.stopPropagation(); set({ tcpBind: bi.value.trim(), network: !!tcp.network }); };
    const bc = el("div", "sctl"); bc.appendChild(bi); bc.appendChild(bs); r.appendChild(bc);

    [r, info] = row(card, tr("agent-tcp-network", "Reachable from the network"),
      tr("agent-tcp-network-desc", "Lets the address above be a non-loopback one (a Tailscale 100.x address, 0.0.0.0, …). Anyone who can reach it and has the token can ask to connect. Turning it on asks in a system window."));
    r.dataset.agent = "network";
    if (tcp.network) info.appendChild(el("div", "sdesc agentwarn", tr("agent-tcp-network-on", "On: this vault's port may be reachable from other machines.")));
    r.appendChild(toggle(!!tcp.network, () => {
      // off = back to loopback; on = the address typed above (a loopback one needs no option)
      if (tcp.network) return set({ tcpBind: "127.0.0.1", network: false });
      const a = bi.value.trim();
      if (!a || /^127\./.test(a) || a === "::1") { err = tr("agent-tcp-network-addr", "Enter the non-loopback address first (e.g. this machine's Tailscale address)."); return rebuild(); }
      set({ tcpBind: a, network: true });
    }, tr("agent-tcp-network", "Reachable from the network")));

    // token: hidden until Show; Select for Ctrl+C / ⌘C (no programmatic clipboard in the app)
    [r, info] = row(card, tr("agent-tcp-token", "Token"),
      tcp.tokenSet ? tr("agent-tcp-token-desc", "Send it as the Authorization: Bearer header. Keep it secret; Regenerate ends its use at once (connected TCP agents need the new one).")
                   : tr("agent-tcp-token-none", "Made when TCP is first turned on."));
    r.dataset.agent = "token";
    const tc = el("div", "sctl");
    if (tcp.tokenSet) {
      const pre = el("pre", "agenttoken", tokShown || "••••••••••••••••");
      pre.style.userSelect = tokShown ? "text" : "none"; pre.style.whiteSpace = "pre-wrap"; pre.style.wordBreak = "break-all";
      info.appendChild(pre);
      const sh = el("button", "sbtn", tokShown ? tr("agent-tcp-hide", "Hide") : tr("agent-tcp-show", "Show"));
      sh.onclick = ev => { ev.stopPropagation(); tokenShow(!tokShown); };
      tc.appendChild(sh);
      if (tokShown) {
        const se = el("button", "sbtn", tr("agent-select", "Select"));
        se.onclick = ev => { ev.stopPropagation(); const s = window.getSelection(), rg = document.createRange(); rg.selectNodeContents(pre); s.removeAllRanges(); s.addRange(rg); };
        tc.appendChild(se);
      }
      const rg = el("button", "sbtn mod-warning", tr("agent-tcp-regen", "Regenerate"));
      rg.onclick = async ev => { ev.stopPropagation(); const was = !!tokShown; tokShown = null; await set({ tcpToken: "regenerate" }); if (was) tokenShow(true); };
      tc.appendChild(rg);
    }
    r.appendChild(tc);

    // connect by URL: the token stays a placeholder here (the user pastes it)
    const url = "http://" + (addrs.find(loopback) || addrs[0] || "127.0.0.1:" + (tcp.port == null ? "<port>" : tcp.port)) + "/mcp";
    codeBlock(card, tr("agent-snip-tcp", "Claude Code over TCP"),
      "claude mcp add --transport http opensidian " + url + " --header \"Authorization: Bearer <token>\"");
  }

  function build(pg) {
    if (!pg) return;
    pg.innerHTML = ""; pg.className = "rows";
    if (!R) {
      pg.appendChild(el("div", "sempty", tr("agent-loading", "Loading…")));
      refresh().then(rebuild, e => {
        pg.innerHTML = "";
        const m = String(e && e.message || e);
        pg.appendChild(el("div", "sempty", tr("agent-unavailable", "Agent access settings could not be read: " + m, { error: m })));
      });
      return;
    }
    // access
    let card = section(pg, "agent-section-access", "Access");
    let [r, info] = row(card, tr("agent-switch", "Agent access"),
      tr("agent-switch-desc", "The main switch for every vault: lets AI agents on this computer (Claude Code, Codex, Gemini CLI, …) work with vaults that are served (below) through the opensidian --mcp bridge. Turning it on asks in a system window; turning it off closes every session at once."));
    r.dataset.agent = "enabled";
    const st = el("div", "sdesc agentstatus", status()); info.appendChild(st);
    if (err) info.appendChild(el("div", "sdesc agenterr", tr("agent-error", "Could not change agent access: " + err, { error: err })));
    r.appendChild(toggle(!!R.enabled, () => set({ enabled: !R.enabled }), tr("agent-switch", "Agent access")));

    // this vault's own switch: every setting on this page is for this vault only
    [r] = row(card, tr("agent-served", "Serve this vault"),
      tr("agent-served-desc", "Agents reach this vault only while this is on (and the main switch too). Each vault has its own settings; turning one vault on never serves another. Turning it on asks in a system window."));
    r.dataset.agent = "served";
    r.appendChild(toggle(!!R.served, () => set({ served: !R.served }), tr("agent-served", "Serve this vault")));

    [r] = row(card, tr("agent-mode", "Access mode"),
      tr("agent-mode-desc", "Read: agents only read. Suggest: agents may also propose edits that you accept or reject; the note on disk does not change until you do. Edit: agents may change notes directly (File recovery keeps every version). Raising the mode asks in a system window."));
    const seg = el("div", "sctl agentmodeseg");
    seg.setAttribute("role", "radiogroup"); seg.setAttribute("aria-label", tr("agent-mode", "Access mode"));
    for (const [v, id, en] of MODES) {
      const b = el("button", "sbtn" + (v === R.mode ? " acc" : ""), tr(id, en));
      b.dataset.agentmode = v;
      b.setAttribute("role", "radio"); b.setAttribute("aria-checked", v === R.mode ? "true" : "false");
      b.onclick = ev => { ev.stopPropagation(); if (v !== R.mode) set({ mode: v }); };
      seg.appendChild(b);
    }
    r.appendChild(seg);

    // connected clients
    card = section(pg, "agent-section-clients", "Connected clients");
    const cl = R.clients || [];
    if (!cl.length) row(card, tr("agent-clients-none", "No agent is connected."), null);
    for (const c of cl) {
      const name = String(c.client || "?") + " " + tr("agent-client-self", "(self-reported)");
      const bits = [];
      if (c.hint) bits.push(tr("agent-client-hint", "started from " + c.hint, { program: String(c.hint) }));
      if (c.last) bits.push(tr("agent-client-last", "last call: " + c.last, { name: String(c.last) }));
      [r] = row(card, name, bits.join(" · ") || null);
      r.dataset.agentclient = String(c.id);
      const b = el("button", "sbtn mod-warning", tr("agent-revoke", "Revoke"));
      b.onclick = ev => { ev.stopPropagation(); revoke(c.id); };
      r.appendChild(b);
    }

    // per-tool switches
    card = section(pg, "agent-section-tools", "Tools");
    row(card, null, tr("agent-tools-desc", "Turn single tools off for this vault. A tool is offered only when the mode allows it too."));
    const off = new Set(R.toolsOff || []);
    for (const t of R.tools || []) {
      const need = t.need === "allowlist" ? tr("agent-need-allowlist", "needs an allowed command")
        : t.need === "always" ? tr("agent-need-always", "in every mode")
        : tr("agent-need", "needs " + modeName(t.need), { v: modeName(t.need) });
      [r] = row(card, t.name, need);
      r.dataset.agenttool = t.name;
      r.appendChild(toggle(!off.has(t.name), () => set({ tool: t.name, on: off.has(t.name) }), t.name));
    }

    // command allowlist
    card = section(pg, "agent-section-commands", "Allowed commands");
    row(card, null, tr("agent-commands-desc", "Commands an agent may run with command_run. Only view commands that change no file are offered. None by default."));
    const allowed = new Set(R.commands || []);
    for (const id of R.safeCommands || []) {
      [r] = row(card, id, null);
      r.dataset.agentcmd = id;
      r.appendChild(toggle(allowed.has(id), () => {
        const next = new Set(allowed); if (next.has(id)) next.delete(id); else next.add(id);
        set({ commands: [...next] });
      }, id));
    }

    // folders
    card = section(pg, "agent-section-folders", "Folders");
    const area = (label, desc, list) => {
      const [, inf] = row(card, label, desc);
      const t = el("textarea", "agentfolders"); t.rows = 3; t.value = (list || []).join("\n"); t.spellcheck = false;
      t.style.width = "100%";
      inf.appendChild(t);
      return t;
    };
    const inc = area(tr("agent-include", "Only these folders"), tr("agent-include-desc", "One folder per line, relative to the vault. Empty = the whole vault."), R.include);
    const exc = area(tr("agent-exclude", "Never these folders"), tr("agent-exclude-desc", "One folder per line. An excluded folder wins over an included one."), R.exclude);
    [r] = row(card, null, null);
    const sv = el("button", "sbtn mod-cta", tr("agent-folders-save", "Save folders"));
    const lines = t => t.value.split("\n").map(s => s.trim().replace(/^\/+|\/+$/g, "")).filter(Boolean);
    sv.onclick = ev => { ev.stopPropagation(); set({ include: lines(inc), exclude: lines(exc) }); };
    r.appendChild(sv);

    // connect snippets
    const kinds = [["linux", "agent-snip-linux", "Linux (package or AppImage)"], ["flatpak", "agent-snip-flatpak", "Flatpak"], ["macos", "agent-snip-macos", "macOS"]];
    if (!install) install = BIN[R.install] ? R.install : "linux";
    card = section(pg, "agent-section-connect", "Connect an agent");
    [r] = row(card, null, tr("agent-connect-desc", "Add opensidian to your agent once; the agent starts the bridge itself while this app is running. Pick how opensidian is installed."));
    const ks = el("div", "sctl agentinstall");
    for (const [k, id, en] of kinds) {
      const b = el("button", "sbtn" + (k === install ? " acc" : ""), tr(id, en));
      b.onclick = ev => { ev.stopPropagation(); install = k; rebuild(); };
      ks.appendChild(b);
    }
    r.appendChild(ks);
    for (const [id, en, text] of snippets(install)) codeBlock(card, tr(id, en), text);
    if (R.path) row(card, null, tr("agent-vault-note", "Several vaults open? Add --vault " + R.path + " after --mcp to reach this one.", { path: String(R.path) }));

    tcpSection(pg);

    // claim hook (§11.9)
    card = section(pg, "agent-section-claim", "Claim hook");
    codeBlock(card, tr("agent-claim-desc", "Tells opensidian which file changes an agent made with its own tools, so they show as agent changes. Add this to Claude Code's settings.json (needs jq)."), claimHook(install));
    if (typeof updateTitle === "function") updateTitle();
  }

  /* census (OPENSIDIAN_CENSUS=1 only, ui/census.js), while the pane is open:
     [agentp:<enabled 1|0>/<mode>/<running 1|0>/<clients>/<tool rows>/<command rows>/<snippets>/<install>]
     and [agentsw:x,y] (the master switch's centre) */
  function tok() {
    if (!R || !open()) return "";
    const pg = document.getElementById("spage"), q = s => pg ? pg.querySelectorAll(s).length : 0;
    const sw = pg && pg.querySelector('[data-agent="enabled"] .sctl.toggle');
    const c = sw ? sw.getBoundingClientRect() : null;
    return " [agentp:" + (R.enabled ? 1 : 0) + "/" + R.mode + "/" + (R.running ? 1 : 0) + "/" + (R.clients || []).length + "/" +
      q("[data-agenttool]") + "/" + q("[data-agentcmd]") + "/" + q("pre.agentcode") + "/" + install + "]" +
      (c ? " [agentsw:" + Math.round(c.left + c.width / 2) + "," + Math.round(c.top + c.height / 2) + "]" : "");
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
  function badgeEl() {
    if (badge) return badge;
    badge = el("div", "status-bar-item");
    badge.id = "agentbadge"; badge.hidden = true; badge.dataset.st = "idle";
    badge.appendChild(el("span", null, tr("agent-badge", "Agent")));
    badge.appendChild(el("span", "agenttcp"));   // "TCP <addr>", warning colour off loopback
    badge.setAttribute("role", "button"); badge.tabIndex = 0;
    badge.onclick = ev => { ev.stopPropagation(); feedShow(!feedOpen); };
    badge.onkeydown = ev => { if (ev.key === " " || ev.key === "Enter") { ev.preventDefault(); feedShow(!feedOpen); } };
    document.body.appendChild(badge);
    return badge;
  }
  function badgePaint() {
    const b = badgeEl(), last = feed[feed.length - 1];
    b.hidden = !on;
    b.dataset.st = activeT ? "active" : "idle";
    const t = b.querySelector(".agenttcp"), shown = on ? tcpAddrs : [];
    t.textContent = shown.length ? "TCP " + shown.join(", ") : "";
    t.hidden = !shown.length;
    t.classList.toggle("agentwarn", shown.some(a => !loopback(a)));
    b.title = last ? tr("agent-badge-last", "Last agent call: " + last.tool + " by " + last.client + ". Click for the activity feed.", { name: String(last.tool || ""), program: String(last.client || "") })
      : tr("agent-badge-idle", "Agent access is on, no agent call yet. Click for the activity feed.");
    if (!on && feedOpen) feedShow(false);
    if (typeof updateTitle === "function") updateTitle();
  }
  const hhmmss = ms => { const d = new Date(ms || 0), p = n => String(n).padStart(2, "0"); return p(d.getHours()) + ":" + p(d.getMinutes()) + ":" + p(d.getSeconds()); };
  function feedRow(e) {
    const li = el("li", "agentfeed-row" + (e.ok ? "" : " refused"));
    li.appendChild(el("span", "agentfeed-at", hhmmss(e.at)));
    li.appendChild(el("span", "agentfeed-tool", String(e.tool || "")));
    li.appendChild(el("span", "agentfeed-client", String(e.client || "")));
    li.appendChild(el("span", "agentfeed-st", e.ok ? tr("agent-feed-ok", "ok") : tr("agent-feed-refused", "refused")));
    if (!e.ok && e.error) li.title = String(e.error);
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
      document.body.appendChild(panel);
    }
    if (feedOpen) { try { feed = (await inv("agent_activity")) || []; } catch (e) { console.error("[agent] activity:", e); } feedPaint(); }
    if (panel) panel.hidden = !feedOpen;
    if (typeof updateTitle === "function") updateTitle();
  }
  function onActivity(e) {
    feed.push(e || {}); while (feed.length > FEED_MAX) feed.shift();
    clearTimeout(activeT);
    activeT = setTimeout(() => { activeT = 0; badgePaint(); }, ACTIVE_MS);
    if (feedOpen) feedPaint();
    badgePaint();
  }
  /* census (OPENSIDIAN_CENSUS=1 only): [agentb:<hidden|idle|active>/<feed open 1|0>/<feed rows>/<x>,<y>] */
  function btok() {
    const b = badge; if (!b) return "";
    const r = b.hidden ? null : b.getBoundingClientRect();
    return " [agentb:" + (b.hidden ? "hidden" : b.dataset.st) + "/" + (feedOpen && panel && !panel.hidden ? 1 : 0) + "/" +
      (panel ? panel.querySelectorAll("li.agentfeed-row").length : 0) +
      (r ? "/" + Math.round(r.left + r.width / 2) + "," + Math.round(r.top + r.height / 2) : "") + "]";
  }
  // boot: the runtime may have started before this page listened — ask once the vault is bound
  (async () => {
    for (let i = 0; i < 30 && !R; i++) {
      try { await refresh(); } catch (_) { await new Promise(r => setTimeout(r, 1000)); }
    }
    if (R) { on = !!R.running; tcpAddrs = R.tcpAddrs || []; try { feed = (await inv("agent_activity")) || []; } catch (_) {} badgePaint(); }
  })();

  // opening the pane starts with the token hidden again
  // setServed: the Core plugins row (ui/plugins/settings.js) flips THIS vault's served switch through agent_set,
  // the same native consent as this page; nothing here reads or writes .obsidian/core-plugins.json. Frozen and
  // non-writable so a plugin script cannot swap the functions the settings page calls.
  Object.defineProperty(window, "__osAgent", { writable: false, configurable: false, value: Object.freeze({
    build: pg => { tokShown = null; build(pg); }, refresh, tok: () => tok() + btok(), get: () => R, feedShow,
    setServed: on => set({ served: !!on }), error: () => err,
  }) });
  // the runtime's session table changed (connect, revoke, access off): the open pane follows
  try { T.event.listen("agent:sessions", e => { on = !!(e.payload && e.payload.on); tcpAddrs = (e.payload && e.payload.tcp) || []; badgePaint(); if (open()) refresh().then(rebuild, () => {}); }); } catch (_) {}
  try { T.event.listen("agent:activity", e => onActivity(e.payload)); } catch (_) {}
})();
