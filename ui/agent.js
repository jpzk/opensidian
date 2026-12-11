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
      tr("agent-switch-desc", "Lets AI agents on this computer (Claude Code, Codex, Gemini CLI, …) work with this vault through the opensidian --mcp bridge. Turning it on asks in a system window; turning it off closes every session at once."));
    r.dataset.agent = "enabled";
    const st = el("div", "sdesc agentstatus", status()); info.appendChild(st);
    if (err) info.appendChild(el("div", "sdesc agenterr", tr("agent-error", "Could not change agent access: " + err, { error: err })));
    r.appendChild(toggle(!!R.enabled, () => set({ enabled: !R.enabled }), tr("agent-switch", "Agent access")));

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
  function badgeEl() {
    if (badge) return badge;
    badge = el("div", "status-bar-item");
    badge.id = "agentbadge"; badge.hidden = true; badge.dataset.st = "idle";
    badge.appendChild(el("span", null, tr("agent-badge", "Agent")));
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
    if (R) { on = !!R.running; try { feed = (await inv("agent_activity")) || []; } catch (_) {} badgePaint(); }
  })();

  window.__osAgent = { build, refresh, tok: () => tok() + btok(), get: () => R, feedShow };
  // the runtime's session table changed (connect, revoke, access off): the open pane follows
  try { T.event.listen("agent:sessions", e => { on = !!(e.payload && e.payload.on); badgePaint(); if (open()) refresh().then(rebuild, () => {}); }); } catch (_) {}
  try { T.event.listen("agent:activity", e => onActivity(e.payload)); } catch (_) {}
})();
