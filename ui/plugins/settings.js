// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* plugin-loader (recon M1), ledger item 6: Settings > Community plugins.
   goal/noplugins removed the pane; M1 brings back the COMMUNITY half only
   (Core plugins stays removed, operator 2026-10-01):
     - Options > "Community plugins" (pane id "community"): a Restricted mode
       toggle (default ON = no plugin code runs; the flag lives outside the vault,
       ~/.opensidian.json plugins_trusted[<vault>], so a vault cannot ship itself
       trusted) and the installed list (<vault>/.obsidian/plugins/<id>/manifest.json)
       with one enable toggle per plugin (.obsidian/community-plugins.json,
       Obsidian's format). cp-browser: a Browse button opens the community plugin
       browser (ui/plugins/browser.js) on this pane; copying a folder in still works.
     - a "Community plugins" GROUP under it with one entry per setting tab a
       LOADED plugin registered (pane id "plg:<id>"); the group exists only while
       it has entries (no empty heading — noplugins' structural rule).
   main.js calls in at four points (buildSettingsNav, showSettingsPage, setTok,
   closeSettings); everything else lives here so cm6-editor's main.js edits do
   not collide with it. Census (only while settings is open):
     [cpp:<R|T>,<installed>,<enabled>]   on the community pane
     [cpr:<x>,<y>,<1 restricted|0>]      the restricted toggle's centre
     [cpbb:<x>,<y>]                      the Browse button; [cpb...] browser.js tok() while browsing
     [cpa:<grants>,<outdated>,<seq>]    #74 Allowed programs list answered; [cpar:<x>,<y>] its first Revoke
     [cpt=<id>:<x>,<y>,<on>,<loaded>,<gear x|0>]   one per installed plugin
     [cpn=<pane id>:<x>,<y>]             every plugin-related nav entry's centre (core, community,
                                         core-canvas, core-daily-notes, core-file-recovery, plg:<id>)
     [ptab:<id>,<setting-items>,<elements>]  a plugin tab is on screen (display() ran)
   #425 "plugin section split" (gate plgnav, stock 1.13.7 recon goal/plcfg): core and community plugin
   settings are kept apart like stock — Options > "Core plugins" (pane "core": one switch row per core
   plugin this app implements, a-z, a search field over name + description, an Options gear on an enabled
   row that has a pane) and a "Core plugins" GROUP (the enabled core plugins with a pane, a-z, live on
   toggle) between Options and the Community plugins group. The Community plugins pane carries no core row.
   Census on pane "core": [cpc=<id>:x,y,<on>,<loaded>] [cpcg=<id>:x,y] [cpcs:x,y] [cpcl:<id>|...] (the
   VISIBLE rows in painted order); [snava:<pane>] (main.js) the nav entry marked active. */
"use strict";
(function () {
  /* BESPOKE glyphs (not Lucide) — gh-icons #20: monochrome inline svg icons (drawn for this app, currentColor) in place of
     text pictographs / emoji; class "gi" sizes them (style.css / plugins.css) */
  const I = d => '<svg class="gi" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">' + d + "</svg>";
  const GI = {
    gear: I('<circle cx="8" cy="8" r="2"/><circle cx="8" cy="8" r="4.4"/><path d="M8 1.6v2M8 12.4v2M1.6 8h2M12.4 8h2M3.5 3.5l1.4 1.4M11.1 11.1l1.4 1.4M3.5 12.5l1.4-1.4M11.1 4.9l1.4-1.4"/>'),
    check: I('<path d="M3.5 8.5l3 3 6-7"/>'),
  };
  /* BESPOKE glyph (not Lucide) — issue #115: the same gear drawn with createElementNS (no HTML sink: opengrep html-sink-nonliteral) */
  const SVGNS = "http://www.w3.org/2000/svg";
  function gearSvg() {
    const mk = (t, at) => { const e = document.createElementNS(SVGNS, t); for (const k in at) e.setAttribute(k, at[k]); return e; };
    const s = mk("svg", { class: "gi", viewBox: "0 0 16 16", fill: "none", stroke: "currentColor", "stroke-width": "1.6", "stroke-linecap": "round", "stroke-linejoin": "round" });
    s.appendChild(mk("circle", { cx: "8", cy: "8", r: "2" }));
    s.appendChild(mk("circle", { cx: "8", cy: "8", r: "4.4" }));
    s.appendChild(mk("path", { d: "M8 1.6v2M8 12.4v2M1.6 8h2M12.4 8h2M3.5 3.5l1.4 1.4M11.1 11.1l1.4 1.4M3.5 12.5l1.4-1.4M11.1 4.9l1.4-1.4" }));
    return s;
  }
  /* #425: the pure rules of the core plugin split (stock 1.13.7, gate plgnav), here so tests/coresplit.rs runs
     the REAL functions in JavaScriptCore. A core plugin is { id, name, desc, on, pane } (pane = its options
     pane id or null). order: the Core plugins pane rows, a-z by name. group: the Core plugins nav group =
     the enabled ones that have a pane, a-z. hit: the pane's search, name OR description, case-insensitive,
     blank = every row. vaultOn: a per-vault core-plugins.json switch - a boolean is respected, no key (or a
     non-boolean) = the plugin's default (goal excal-on: Excalidraw and Audio recorder default ON; goal dfon: Templater and Bases default ON too; plugin trust and MCP agent access stay OFF). */
  const coreByName = (a, b) => String(a.name).localeCompare(String(b.name));
  const CORE_SPLIT = Object.freeze({
    order: list => list.slice().sort(coreByName),
    group: list => list.filter(c => c.on && c.pane).sort(coreByName),
    hit: (q, name, desc) => { const s = String(q || "").trim().toLowerCase(); return !s || (String(name) + "\n" + String(desc)).toLowerCase().includes(s); },
    vaultOn: (core, id, dflt) => { const v = core && typeof core === "object" ? core[id] : undefined; return typeof v === "boolean" ? v : dflt === true; },
  });
  Object.defineProperty(window, "__osCoreSplit", { value: CORE_SPLIT, writable: false, configurable: false });
  const host = window.__osPluginHost;
  if (!host || !host.app) return;
  const setting = host.app.setting;
  let busy = false;           // one toggle round-trip at a time (a double click is one intent)
  /* cp-browser: the community plugin browser (ui/plugins/browser.js) is written into the page right
     after this script, while index.html is still parsing (before the loader's seal), and hands itself
     back through adoptBrowser() once. browsing = it owns #spage on the community pane. */
  let browser = null, browsing = false;
  if (document.readyState === "loading") document.write('<script src="plugins/browser.js"><\/script>');
  function adoptBrowser(b) {
    // only while index.html is parsing: no plugin code has run yet (plugins load after the vault opens)
    if (browser || document.readyState !== "loading" || !b || typeof b.open !== "function") return false;
    browser = b;
    return true;
  }
  const browserCtx = Object.freeze({
    host,
    page: () => (typeof settingsOpen !== "undefined" && settingsOpen && sPane === "community" && browsing ? document.getElementById("spage") : null),
    back: () => { stopBrowsing(); rebuild(); },
    title: () => updateTitle(),
  });
  function stopBrowsing() { if (browsing && browser) browser.close(); browsing = false; }
  function startBrowsing() {
    if (!browser) return;
    browsing = true;
    const pg = document.getElementById("spage"); pg.innerHTML = "";
    browser.open(browserCtx, true);
  }

  const el = (tag, cls, txt) => { const d = document.createElement(tag); if (cls) d.className = cls; if (txt != null) d.textContent = txt; return d; };
  const xtx = (id, en) => { const I = window.I18N; const s = I && I.t ? I.t(id) : null; return s && s !== id ? s : en; };
  const tk = (id, en, args) => (window.I18N && typeof window.I18N.tk === "function" ? window.I18N.tk(id, en, args) : en);
  const tabOf = id => setting.pluginTabs.find(t => t && t.id === id) || null;

  function toggle(on, onclick) {
    const t = el("div", "sctl toggle live" + (on ? " on" : ""));
    t.appendChild(el("i"));
    t.tabIndex = 0; t.setAttribute("role", "switch"); t.setAttribute("aria-checked", on ? "true" : "false");
    t.onclick = ev => { ev.stopPropagation(); onclick(); };
    t.onkeydown = ev => { if (ev.key === " " || ev.key === "Enter") { ev.preventDefault(); onclick(); } };
    return t;
  }
  function row(card, label, desc, ctls, dis) {
    const r = el("div", "srow" + (dis ? " dis" : ""));
    if (dis) r.setAttribute("aria-disabled", "true");
    const info = el("div", "sinfo");
    info.appendChild(el("div", "slabel", label));
    for (const d of [].concat(desc || [])) if (d) info.appendChild(el("div", "sdesc", d));
    r.appendChild(info);
    for (const c of ctls || []) r.appendChild(c);
    card.appendChild(r);
    return r;
  }

  /* ---- nav: Options > Community plugins, then the per-plugin group ---- */
  function nav(n) {
    for (const d of [...n.querySelectorAll("[data-cp]")]) d.remove();
    const entry = (pane, text, icon) => {
      const d = el("div", "snavi vertical-tab-nav-item", text);   /* #328: stock nav item class */
      /* top5-func: a plugin tab that set SettingTab.icon shows it before its name (data-icon = the name).
         #604: every other entry gets its own glyph from ui/icons.js SNAV_ICON (pane id -> static table); a
         plugin tab without an icon gets the neutral SNAV_ICON_PLUGIN. Same span.snavi-icon either way. */
      /* known = an id getIconIds lists (setIcon strips "lucide-" the same way); an unknown name would get setIcon's
         default rectangle, so it takes the neutral fallback instead (PR #605 review) */
      const api = host.api, nm = icon == null ? "" : String(icon).replace(/^lucide-/, "");
      const known = nm !== "" && api && typeof api.setIcon === "function" && typeof api.getIconIds === "function" && api.getIconIds().includes(nm);
      if (known) {
        const i = el("span", "snavi-icon"); i.setAttribute("aria-hidden", "true"); api.setIcon(i, String(icon));
        d.insertBefore(i, d.firstChild);
      } else if (typeof snavIconEl === "function") d.insertBefore(snavIconEl(pane), d.firstChild);
      d.dataset.pane = pane; d.dataset.cp = "1"; d.tabIndex = 0;
      d.onclick = () => showSettingsPage(pane);
      d.onkeydown = ev => { if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); showSettingsPage(pane); } };
      if (typeof sPane !== "undefined" && sPane === pane) d.classList.add("sel", "is-active");
      n.appendChild(d);
    };
    // #425 (stock 1.13.7): Options ends "... Keychain, Core plugins, Community plugins"; ours' Security and Licenses stay last
    const nk = (id, en) => (window.I18N ? I18N.tk(id, en) : en);   // app-i18n: these nav labels are not in the settings table (snav-* / snavh-*)
    entry("core", nk("snav-core", "Core plugins"));
    entry("community", nk("snav-community", "Community plugins"));
    // agent access (MCP) is a core plugin: its row in Core plugins, its page (pane "agent", ui/agent.js) in the Core plugins group below while on
    entry("security", nk("snav-security", "Security"));   // #144: Options > Security (ui/security.js), a recorded addition: stock has none
    entry("licenses", nk("snav-licenses", "Licenses"));   // #727: Options > Licenses (ui/licenses.js), below Security; stock has none
    // #425: the CORE PLUGINS group = the enabled core plugins that have an options pane, a-z (none -> no heading)
    const cg = CORE_SPLIT.group(coreInfo());
    if (cg.length) {
      const hc = el("div", "snavh", nk("snavh-core-plugins", "Core plugins")); hc.dataset.cp = "1";
      n.appendChild(hc);
      for (const c of cg) entry(c.pane, c.pane === "agent" && window.I18N ? I18N.tk("agent-nav", "MCP") : c.name);   // agent access (MCP): its page title in every locale (#562: "MCP")
    }
    const tabs = setting.pluginTabs.filter(t => t && t.id);
    if (!tabs.length) return;
    const h = el("div", "snavh", nk("snavh-community-plugins", "Community plugins")); h.dataset.cp = "1";
    n.appendChild(h);
    for (const t of tabs.slice().sort((a, b) => String(a.name).localeCompare(String(b.name))))
      entry("plg:" + t.id, String(t.name || t.id), t.icon);
  }
  /* a plugin added/removed a setting tab: the group follows (nav is otherwise built once). A tab
     removed while on screen was hidden by removeSettingTab (activeTab null); like stock, the page
     stays where it is (the next open() goes to General, a nav click anywhere) */
  function tabsChanged() {
    const n = document.getElementById("snav");
    if (n && n.dataset.built === "1") nav(n);
  }

  function leaveTab() { if (setting.activeTab) setting.closeActiveTab(); }
  /* closeSettings: the active tab is hidden and a plugin tab's containerEl leaves the page */
  function closeUi() {
    const t = setting.activeTab;
    leaveTab();
    if (t && t._pane === undefined && t.containerEl && t.containerEl.parentNode === document.getElementById("spage")) t.containerEl.remove();
  }

  /* ---- panes ----
     Every pane is a tab of app.setting (api-ui.js ui:setting): the app's own panes are its built-in
     tabs (settingTabs, pane id in _pane), a loaded plugin's tab is "plg:<id>". A nav click or
     showSettingsPage goes through app.setting.openTab, so activeTab / lastTabId / hide() / display()
     are the same whether the user or a plugin switched the pane. */
  let inBuiltin = false;      // main.js is building one of its own panes for a built-in tab
  const builtinOf = pane => setting.settingTabs.find(t => t._pane === pane) || null;
  const paneOf = t => t._pane !== undefined ? t._pane : "plg:" + t.id;
  function selNav(id) { for (const d of document.getElementById("snav").querySelectorAll(".snavi")) { const on = d.dataset.pane === id; d.classList.toggle("sel", on); d.classList.toggle("is-active", on); } }   /* #328 */
  function clearPage(id, cls) {
    stopBrowsing();
    fontPage = null; sPane = id; selNav(id);
    if (id === "core-calendar" && window.CAL) CAL.keep();   // goal cal-core: a re-show of the Calendar pane (core-plugin act, language switch) keeps the field being typed in
    const pg = document.getElementById("spage"); pg.innerHTML = ""; pg.className = cls;
    sRowsShown = 0; sEnabledShown = 0;
    return pg;
  }
  /* showSettingsPage(id) asks here first: true = handled */
  function show(id) {
    if (inBuiltin) return false;
    if (id === "security" && window.__osSecurity) {   // #144: the Security pane (ui/security.js); not an app.setting tab (stock has none)
      closeSpMenu(); leaveTab();
      const pg = clearPage("security", "rows");
      __osSecurity.build(pg);
      updateTitle();
      return true;
    }
    if (id === "licenses" && window.__osLicenses) {   // #727: Settings › Licenses (ui/licenses.js); not an app.setting tab
      closeSpMenu(); leaveTab();
      const pg = clearPage("licenses", "rows");
      __osLicenses.build(pg);
      updateTitle();
      return true;
    }
    if (id === "agent" && window.__osAgent) {   // MCP: the Settings › MCP pane (ui/agent.js); not an app.setting tab
      closeSpMenu(); leaveTab();
      const pg = clearPage("agent", "rows");
      __osAgent.build(pg);
      updateTitle();
      return true;
    }
    if (id === "agentchat" && window.__osAgentChatSettings) {   // agent-core: Settings › Agent (ui/agentchat-settings.js), the agent-chat core plugin's pane; not an app.setting tab
      closeSpMenu(); leaveTab();
      const pg = clearPage("agentchat", "rows");
      __osAgentChatSettings.build(pg);
      updateTitle();
      return true;
    }
    if (id === "core") return showCorePane(id);   // #425: Options > Core plugins
    if (id === "core-canvas" && canvasPlugin()) return showCorePane(id);   // goal cvf-board; #425: a Core plugins group entry while on, the row gear, the board gear
    if (id === "core-daily-notes" && dailyPlugin()) return showCorePane(id);   // issue #115; #425: group entry while on + the row gear
    if (id === "core-file-recovery" && frPlugin()) return showCorePane(id);   // goal fh098; #425: group entry while on + the row gear
    if (id === "core-excalidraw" && excalPlugin()) return showCorePane(id);   // goal excal-core: group entry while on + the row gear
    if (id === "core-bases" && basesPlugin()) return showCorePane(id);   // goal bases-p2: group entry while on + the row gear (D-1 remote content)
    if (id === "core-calendar" && calPlugin()) return showCorePane(id);   // goal cal-core: group entry while on + the row gear
    if (id === "core-templates" && tplPlugin()) return showCorePane(id);   // goal tpl-ui: group entry while on + the row gear
    closeSpMenu();
    let t;
    if (id === "community") t = builtinOf("community");
    else if (String(id).startsWith("plg:")) t = tabOf(id.slice(4)) || builtinOf("community");   // its plugin unloaded since
    else {
      const e = typeof SMODEL !== "undefined" && SMODEL ? SMODEL.nav.find(n => n.id === id) || SMODEL.nav.find(n => n.entry === id) : null;
      t = builtinOf(e ? e.id : "hotkeys");     // main.js's own fallback pane
    }
    if (!t) { leaveTab(); return false; }
    try { setting.openTab(t); } catch (e) {
      console.error("[plugin] " + t.id + " settings display:", e);
      const pg = document.getElementById("spage");
      if (pg && t._pane === undefined) pg.appendChild(el("div", "sempty", "This plugin's settings failed to render: " + (e && e.message || e)));
    }
    if (t._pane === undefined || t._pane === "community") updateTitle();   // main.js's panes update the census themselves
    return true;
  }
  /* app.setting.open(): the pane the modal opens on */
  function pane(t) { sPane = paneOf(t); }
  /* app.setting.openTab(t), before t.display(): a plugin tab goes on the page when the modal is open.
     Its containerEl goes on as is: stock never empties it around open/display/hide, so children the
     tab's constructor built there (a header + content pair display() fills) stay; display() clears itself */
  function mount(t) {
    pane(t);
    if (t._pane !== undefined || typeof settingsOpen === "undefined" || !settingsOpen) return;
    const pg = clearPage(sPane, "rows os-plugin-tab");
    pg.appendChild(t.containerEl);
    // api-settings: a declarative tab (getSettingDefinitions) refreshes its settingItems on every open
    try { if (typeof t.update === "function") t.update(); } catch (e) { console.error("[plugin] " + t.id + " settings update:", e); }
  }
  /* a built-in tab's display(): its pane, built by main.js (or the community pane, built here) */
  function builtin(t) {
    if (typeof settingsOpen === "undefined" || !settingsOpen) return;
    if (t._pane === "community") {
      const pg = clearPage("community", "rows");
      buildCommunity(pg);
      host.refresh().then(() => { if (settingsOpen && sPane === "community") rebuild(); }, () => {});
      return;
    }
    inBuiltin = true;
    try { showSettingsPage(t._pane); } finally { inBuiltin = false; }
  }
  function rebuild() {
    const pg = document.getElementById("spage"); if (!pg) return;
    if (browsing && browser) { browser.open(browserCtx, false); return; }
    pg.innerHTML = ""; pg.className = "rows"; buildCommunity(pg); updateTitle();
  }
  function buildCommunity(pg) {
    const s = host.state();
    const restricted = !s.trusted;
    const c1 = el("div", "scard"); pg.appendChild(c1);
    const rt = toggle(restricted, () => act(() => host.setRestricted(!restricted)));
    rt.id = "cprestrict";
    row(c1, xtx("cp-restricted", "Restricted mode"), [
      restricted ? xtx("cp-restricted-on", "On: no community plugin code runs in this vault.") : xtx("cp-restricted-off", "Off: enabled community plugins run with this app's access to your vault."),
      xtx("cp-restricted-warn", "Plugins are third-party code. Turn restricted mode off only for plugins you trust.")], [rt]);
    if (browser) {
      const b = el("button", "cpb-btn cpb-cta", xtx("cp-browse", "Browse"));
      b.id = "cpbrowse"; b.type = "button";
      b.onclick = ev => { ev.stopPropagation(); startBrowsing(); };
      row(c1, xtx("cp-community-list", "Community plugin list"), xtx("cp-community-list-desc", "Find plugins in the public community list, then install, update or remove them here."), [b]);
    }
    pg.appendChild(el("div", "ssec", xtx("cp-installed", "Installed plugins")));
    const c2 = el("div", "scard"); pg.appendChild(c2);
    const ids = Object.keys(s.installed).sort((a, b) => String(s.installed[a].name || a).localeCompare(String(s.installed[b].name || b)));
    if (!ids.length) {
      row(c2, xtx("cp-no-installed", "No community plugins installed"), xtx("cp-no-installed-desc", "Copy a plugin folder (main.js + manifest.json) into .obsidian/plugins/ in this vault."), [], true);
    }
    for (const id of ids) {
      const m = s.installed[id] || {};
      const on = s.enabled.includes(id), loaded = s.loaded.includes(id);
      const st = host.status.get(id);
      const ctls = [];
      if (loaded && tabOf(id)) {
        const opt = xtx("snavh-options", "Options");
        const g = el("div", "sctl cpgear"); g.innerHTML = GI.gear; g.title = opt; g.tabIndex = 0;
        g.setAttribute("role", "button"); g.setAttribute("aria-label", opt);
        g.onclick = ev => { ev.stopPropagation(); showSettingsPage("plg:" + id); };
        g.onkeydown = ev => { if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); showSettingsPage("plg:" + id); } };
        ctls.push(g);
      }
      /* #251: an enabled plugin whose files are new in this vault or changed on disk since the user
         allowed them does not run; "Review and allow" opens the native question (Rust shows what is on disk) */
      const pin = (s.pins || {})[id] || "new";
      const held = !restricted && on && !loaded && pin !== "ok" && pin !== "unreadable";
      if (held) {
        const a = el("button", "cpb-btn cpb-cta", xtx("cp-review-allow", "Review and allow"));
        a.type = "button"; a.dataset.pinallow = id;
        a.onclick = ev => { ev.stopPropagation(); act(async () => { await host.allow([id]); if ((host.state().pins || {})[id] === "ok") await host.enable(id); }); };
        ctls.push(a);
      }
      const t = toggle(on, () => act(() => host.setEnabled(id, !on)));
      t.dataset.plugin = id;
      ctls.push(t);
      const changedList = ((s.pinChanged || {})[id] || []).join(", ");
      const pinNote = !held ? "" : pin === "changed"
        ? tk("cp-pin-changed", "Changed on disk since you allowed it (" + changedList + "). Not running: review and allow it.", { list: changedList })
        : pin === "damaged" ? (s.pinError
          ? tk("cp-pin-damaged-err", "Not running: the record of allowed plugins is damaged (" + s.pinError + "). Review and allow it again.", { error: String(s.pinError) })
          : tk("cp-pin-damaged", "Not running: the record of allowed plugins is damaged. Review and allow it again."))
        : tk("cp-pin-new", "New in this vault, not allowed yet. Not running: review and allow it.");
      const ver = String(m.version || "?");
      const desc = [
        m.author ? tk("cp-version-by", "Version " + ver + " · By " + m.author, { v: ver, author: String(m.author) }) : tk("cp-version", "Version " + ver, { v: ver }),
        m.description || "",
        pinNote || (st && st.state === "failed" ? tk("cp-load-failed", "Failed to load: " + String(st.error || ""), { error: String(st.error || "") }) : (restricted && on ? xtx("cp-enabled-restricted", "Enabled, not running: restricted mode is on.") : "")),
      ];
      const r = row(c2, String(m.name || id), desc, ctls, restricted);
      r.dataset.plugin = id;
    }
    // #425: the core plugin switches left this pane for Options > Core plugins (buildCore; stock O9)
    buildAllowed(pg);
    sRowsShown = 1 + (browser ? 1 : 0) + ids.length;
    sEnabledShown = (restricted ? 0 : ids.length) + 1 + (browser ? 1 : 0);
  }
  /* #425: pane "core" (Options > Core plugins), stock 1.13.7's list: a search field, then one switch row per
     core plugin this app implements, a-z by name (stock's unimplemented core plugins get no switch: a switch
     for a feature that does nothing is not offered). Each switch is the plugin's enable()/disable() + the
     vault's core-plugins.json (merged by settings.rs). An enabled row whose plugin has an options pane carries
     an Options gear that opens it (Canvas too, like stock); a disabled row has none. Not gated by restricted
     mode: core plugins are app code. The search keeps the rows whose name OR description contains the text,
     case-insensitively, as you type (no empty-state text, like stock); it survives a switch's rebuild. */
  let coreQ = "";
  function coreFilter() {
    let n = 0;
    for (const r of document.querySelectorAll("#spage .srow[data-core]")) {
      const hit = CORE_SPLIT.hit(coreQ, r.dataset.cname || "", r.dataset.cdesc || "");
      r.hidden = !hit; r.style.display = hit ? "" : "none"; if (hit) n++;   // .srow paints display:flex over [hidden]
    }
    sRowsShown = n; sEnabledShown = n;
  }
  function buildCore(pg) {
    const sb = el("input", "sctl text live cpc-search");
    sb.id = "cpcsearch"; sb.type = "search"; sb.spellcheck = false; sb.autocomplete = "off";
    sb.placeholder = xtx("core-search-ph", "Search plugins..."); sb.setAttribute("aria-label", xtx("core-search-aria", "Search plugins")); sb.value = coreQ;
    sb.onmousedown = ev => ev.stopPropagation();
    sb.onkeydown = ev => { if (ev.key === "Escape") { sb.blur(); return; } ev.stopPropagation(); };   // Escape still closes Settings
    sb.oninput = () => { coreQ = sb.value; coreFilter(); if (typeof updateTitle === "function") updateTitle(); };
    sb.style.cssText = "width:100%;box-sizing:border-box;color:var(--text-chrome);background:var(--bg-surface)";
    const sw = el("div", "cpc-searchrow"); sw.style.cssText = "margin:0 0 10px"; sw.appendChild(sb); pg.appendChild(sw);
    const c3 = el("div", "scard"); pg.appendChild(c3);
    const core = CORE_SPLIT.order(coreInfo());
    for (const c of core) {
      const cid = c.id, p = c.p, name = c.name, desc = c.desc, on = c.on;
      const t = toggle(on, () => act(() => (cid === "canvas" ? setCanvasOn(!on) : cid === "bases" ? setCoreOn(cid, !on) : cid === "audio-recorder" || cid === "excalidraw" ? setCoreOn(cid, !on) : cid === AGENT_CORE ? setAgentServed(!on) : cid === AGENT_CHAT ? setAgentChatOn(!on) : on ? p.disable() : p.enable())));
      t.dataset.core = cid;
      const ctls = [t];
      const pid = on ? c.pane : null;   // stock: the gear only while the core plugin is on, and only if it has options
      if (pid) {
        const g = el("div", "sctl cpgear"); g.appendChild(gearSvg()); g.title = xtx("snavh-options", "Options"); g.tabIndex = 0;
        g.setAttribute("role", "button"); g.setAttribute("aria-label", xtx("snavh-options", "Options")); g.dataset.coregear = cid;
        const og = cid === "daily-notes" ? openDailySettings : cid === "file-recovery" ? openFrSettings : () => showSettingsPage(pid);   // the first two remember the pane to come back to
        g.onclick = ev => { ev.stopPropagation(); og(); };
        g.onkeydown = ev => { if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); og(); } };
        ctls.unshift(g);
      }
      const r = row(c3, name, desc, ctls);
      r.dataset.core = cid; r.dataset.cname = name; r.dataset.cdesc = desc;
    }
    coreFilter();
    agentWarm();
  }
  /* #74 "Allowed programs": every "Always allow this program" grant (all vaults), listed from
     the backend's spawn_allow_list — vault, plugin + version, program, date, and "outdated" when
     the plugin's main.js / manifest.json or the program file no longer match (an outdated grant
     is never used; the next spawn asks again). Revoke = spawn_allow_revoke. There is NO add:
     a grant is made only by the native spawn dialog's Always button, never from this page.
     The backend's ALWAYS_NOTE (arguments are not checked again) is shown above the list.
     Its rows are not settings rows: sRowsShown / sEnabledShown stay what they were.
     Census: [cpa:<grants>,<outdated>,<seq>] on the community pane once the list answered, and
     [cpar:<x>,<y>] = the centre of the first Revoke button (the harness clicks it). */
  /* dev-red3: every rebuild of the community pane (host.refresh after a native "allow plugin code"
     answer, a Revoke) makes a NEW, empty card while saList still held the last answer: [cpa:] named
     grants the page did not show and [cpar:] was missing until the list call came back (spawnconsent
     red on develop fae97a01, JD1). The card now shows the last answer at once (saLast, no seq bump)
     and the fresh answer replaces it, so the page and the census never disagree. */
  let saList = null, saSeq = 0, saBusy = false, saLast = null;
  function buildAllowed(pg) {
    if (typeof inv !== "function") return;
    const sec = el("div", "ssec", xtx("cp-allowed", "Allowed programs")); sec.id = "cpallowh";
    const note = el("div", "sdesc cpa-note"); note.id = "cpallownote";
    const card = el("div", "scard"); card.id = "cpallow";
    pg.append(sec, note, card);
    const paint = (r, cached) => {
      if (!card.isConnected) return;
      const rawNote = String(r && r.note || "");
      note.textContent = rawNote ? tk("cp-allowed-note", rawNote) : "";
      card.innerHTML = "";
      const gs = Array.isArray(r && r.grants) ? r.grants : [];
      if (!gs.length) row(card, xtx("cp-allowed-none", "No programs are always allowed"), xtx("cp-allowed-none-desc", "Answer “Always allow this program” in a plugin's run dialog to add one here."), [], true);
      for (const g of gs) {
        const dt = new Date(Number(g.added) * 1000); // a hand-edited u64 past the JS date range = Invalid Date, not a throw
        const day = g.added && !isNaN(dt.getTime()) ? dt.toISOString().slice(0, 10) : "?";
        const st = g.status === "outdated" ? xtx("cp-outdated", "Outdated: the plugin or the program changed, this grant is not used") : g.status === "unknown" ? xtx("cp-unknown", "Cannot be checked from this window") : "";
        const b = el("button", "cpb-btn cpa-revoke", xtx("cp-revoke", "Revoke")); b.type = "button";
        b.onclick = ev => { ev.stopPropagation(); revokeAllowed(g); };
        const gp = String(g.plugin || "?"), gv = String(g.vault || "?");
        const gl = g.pluginVersion
          ? tk("cp-grant-plugin-version", "Plugin " + gp + " (version " + g.pluginVersion + ") · Vault " + gv, { plugin: gp, version: String(g.pluginVersion), vault: gv })
          : tk("cp-grant-plugin", "Plugin " + gp + " · Vault " + gv, { plugin: gp, vault: gv });
        const r2 = row(card, String(g.program || "?"), [
          gl,
          tk("cp-grant-allowed", "Allowed " + day, { date: day }), st], [b]);
        r2.dataset.grant = String(g.plugin) + "|" + String(g.program);
        r2.dataset.status = String(g.status || "");
      }
      saList = gs; if (!cached) { saLast = r; saSeq++; } updateTitle();
    };
    if (saLast) paint(saLast, true);
    inv("spawn_allow_list").then(r => paint(r, false), e => { const m = String(e && e.message || e); note.textContent = tk("cp-allowed-error", "Allowed programs: " + m, { error: m }); });
  }
  async function revokeAllowed(g) {
    if (saBusy) return; saBusy = true;
    try { await inv("spawn_allow_revoke", { vault: g.vault, plugin: g.plugin, program: g.program }); }
    catch (e) { console.error("[plugin] revoke:", e); }
    saBusy = false;
    if (settingsOpen && sPane === "community") rebuild();
  }
  // #116: stock lists the core plugins a-z (Audio recorder above Canvas); its description is stock's
  const CORE_DESC = {
    "audio-recorder": ["Audio recorder", "Record audio notes and save them as attachments."],
    bases: ["Bases", "Open .base files as a table of your notes and files (read-only for now). Off by default."],   // goal bases-p2: a-z first; OFF by default (feature flag until P5)
    calendar: ["Calendar", "A month calendar of your notes in the right sidebar."],   // goal cal-core: a-z between Audio recorder and Canvas; ON by default (no stored record), an explicit off is kept
    canvas: ["Canvas", "Open and edit .canvas files (JSON Canvas): text, note, link and group cards on a board."],
    "daily-notes": ["Daily notes", "Open or create today's note from a folder, a date format and a template."],   // issue #115: right after Canvas
    excalidraw: ["Excalidraw", "Open, create and edit Excalidraw drawings (.excalidraw, .excalidraw.md). Works offline; network features only with Allow network access."],   // goal excal-on: on by default (no core-plugins.json key)
    "file-recovery": ["File recovery", "Snapshots are only saved for Markdown files."],   // goal fh098: stock A1 description, a-z after Daily notes
    templates: ["Templater", "Create and use templates."],   // goal tpl-ui/tpl-parity: named as the Templater plugin it matches; a-z after File recovery; localized in coreList (tpl-name, tpl-core-desc)
    "agent-access": ["MCP", "Let AI agents like Claude Code use this vault over MCP."],   // #562: named MCP, one-line description; localized in coreList (agent-nav, agent-core-desc)
    "agent-chat": ["Agent", "Chat with an AI model that can use this vault's notes."],   // agent-core: default OFF (core-plugins.json "agent-chat", only an explicit true is on; Rust reads the same key); localized in coreList (agc-nav, agc-core-desc)
  };
  /* agent access (MCP) as a core plugin. Its on/off is THIS vault's served switch in the app config
     (~/.opensidian.json, keyed by the vault folder's identity), read from agent_get and written through
     agent_set (native consent naming the vault) via __osAgent. It is never read from or written to the
     vault's .obsidian/core-plugins.json: a vault copied or synced from elsewhere cannot turn it on. It is
     not in app.internalPlugins either, so the boot read of core-plugins.json cannot reach it. */
  const AGENT_CORE = "agent-access";
  const agentApi = () => window.__osAgent && typeof window.__osAgent.setServed === "function" ? window.__osAgent : null;
  const agentCore = () => {
    const a = agentApi(); if (!a) return null;
    const R = a.get();
    return { enabled: !!(R && R.served), cfg: !!R };   // cfg: its page is offered once agent_get answered
  };
  let agentWarming = false;
  function agentWarm() {   // the first Core plugins paint before agent_get answered: read it, then repaint the row + nav
    const a = agentApi(); if (!a || a.get() || agentWarming) return;
    agentWarming = true;
    a.refresh().then(() => {
      agentWarming = false;
      if (typeof settingsOpen !== "undefined" && settingsOpen && sPane === "core") showCorePane("core");
      tabsChanged();
    }, e => { agentWarming = false; console.error("[agent] read:", e); });
  }
  /* agent-core: the Agent (chat) core plugin. Its switch is the vault's .obsidian/core-plugins.json
     "agent-chat" key (default OFF: only an explicit true is on). Rust reads the same key and refuses every
     Agent write while it is off, so this switch only decides what the page offers; the sidebar tab
     follows through __osAgentChat.refresh() (agentchat_cfg_get "enabled", read back from Rust). */
  const AGENT_CHAT = "agent-chat";
  const chatApi = () => window.__osAgentChat && typeof window.__osAgentChat.refresh === "function" ? window.__osAgentChat : null;
  const agentChatCore = () => {
    const a = chatApi(); if (!a) return null;
    return { enabled: !!a.enabled(), cfg: !!a.cfg() };   // cfg: its page is offered once agentchat_cfg_get answered
  };
  async function setAgentChatOn(on) {
    const a = chatApi(); if (!a) return;
    try { const v = await vinv("core-plugins", { [AGENT_CHAT]: !!on }); if (v && typeof v === "object") cvc.core = v; }
    catch (e) { say_("Core plugins: " + String(e && e.message || e)); }
    await a.refresh();
    if (!on && typeof settingsOpen !== "undefined" && settingsOpen && sPane === "agentchat") showCorePane("core");
  }
  async function setAgentServed(on) {
    const a = agentApi(); if (!a) return;
    await a.setServed(on);
    const e = a.error(); if (e) say_("MCP: " + e);
  }
  /* #425: the options pane of a core plugin, or null: Canvas always has one, Daily notes / File recovery once
     their config reader is up (p.cfg); Audio recorder has none (like stock). corePane(id) = its pane id */
  const CORE_PANE = { canvas: "core-canvas", "daily-notes": "core-daily-notes", excalidraw: "core-excalidraw", bases: "core-bases", "file-recovery": "core-file-recovery", calendar: "core-calendar", templates: "core-templates", [AGENT_CORE]: "agent", [AGENT_CHAT]: "agentchat" };
  function corePane(cid, p) {
    const pid = CORE_PANE[cid] || null;
    if (!pid || p === undefined) return pid;
    return cid === "canvas" || cid === "excalidraw" || cid === "bases" || cid === "calendar" || cid === "templates" || (p && p.cfg) ? pid : null;   // goal cal-core: the Calendar pane reads CAL itself
  }
  // #425: coreList() as CORE_SPLIT items ({ id, p, name, desc, on, pane })
  const coreInfo = () => coreList().map(([id, p, name, desc]) => ({ id, p, name, desc, on: !!p.enabled, pane: corePane(id, p) }));
  function coreList() {
    const ip = host.app.internalPlugins, ps = ip && ip.plugins || {};
    return Object.keys(CORE_DESC).map(id => [id, id === AGENT_CORE ? agentCore() : id === AGENT_CHAT ? agentChatCore() : ps[id]])
      .filter(([id, p]) => p && (id === AGENT_CORE || id === AGENT_CHAT || typeof p.enable === "function"))
      .map(([id, p]) => {
        const d = CORE_DESC[id];
        if (!window.I18N) return [id, p, ...d];
        if (id === AGENT_CORE) return [id, p, I18N.tk("agent-nav", "MCP"), I18N.tk("agent-core-desc", CORE_DESC[id][1])];
        if (id === AGENT_CHAT) return [id, p, I18N.tk("agc-nav", "Agent"), I18N.tk("agc-core-desc", CORE_DESC[id][1])];
        if (id === "templates") return [id, p, I18N.tk("tpl-name", "Templater"), I18N.tk("tpl-core-desc", CORE_DESC[id][1])];
        if (id === "bases") return [id, p, I18N.tk("core-bases-name", CORE_DESC[id][0]), I18N.tk("bases-core-desc", CORE_DESC[id][1])];
        if (id === "excalidraw") return [id, p, I18N.tk("excal-core-name", CORE_DESC[id][0]), I18N.tk("excal-core-desc", CORE_DESC[id][1])];
        if (id === "calendar") return [id, p, I18N.tk("cal-name", CORE_DESC[id][0]), I18N.tk("core-calendar-desc", CORE_DESC[id][1])];
        return [id, p, I18N.tk("core-" + id + "-name", CORE_DESC[id][0]), I18N.tk("core-" + id + "-desc", CORE_DESC[id][1])];
      });   // #562: MCP, Agent, Templater, Bases and the other core names/descriptions follow the active language
  }
  async function act(f) {
    if (busy) return; busy = true;
    try { await f(); } catch (e) { console.error("[plugin] settings:", e); }
    busy = false;
    if (settingsOpen && sPane === "community") rebuild();
    else if (settingsOpen && sPane === "core") showCorePane(sPane);   // #425: Options > Core plugins
    else if (settingsOpen && sPane === "core-canvas") showCorePane(sPane);   // goal cvf-board
    else if (settingsOpen && sPane === "core-daily-notes") showCorePane(sPane);   // issue #115
    else if (settingsOpen && sPane === "core-file-recovery") showCorePane(sPane);   // goal fh098
    else if (settingsOpen && sPane === "core-excalidraw") showCorePane(sPane);   // goal excal-core
    else if (settingsOpen && sPane === "core-bases") showCorePane(sPane);   // goal bases-p2
    else if (settingsOpen && sPane === "core-calendar") showCorePane(sPane);   // goal cal-core
    else if (settingsOpen && sPane === "core-templates") showCorePane(sPane);   // goal tpl-ui
    if (typeof refreshTree === "function") refreshTree().catch(() => {});   // canvas on/off: .canvas rows follow
    const n = document.getElementById("snav"); if (n && n.dataset.built === "1") nav(n);
    if (settingsOpen && typeof updateTitle === "function") updateTitle();   // #425: the census repaints the nav just rebuilt (Core plugins group)
  }
  /* ---- goal cvf-board: the Canvas core plugin's vault config + its settings pane ----
     <vault>/.obsidian/canvas.json (the Canvas page below, the board's snap toggles) and
     <vault>/.obsidian/core-plugins.json ({"canvas": bool}: honoured at launch, written by the Community plugins pane switch), stock's files and
     key names, read once when the vault is known and merged through the backend (settings.rs VaultCfg,
     reached via settings_model's vcfg argument; works in a restricted vault — this is app code).
     window.__osCanvasCfg is the one reader the canvas plugins use (canvas.js wire(), canvas-nav.js):
       get(key) -> the value or its default; set(patch) -> merge + write; on(fn) -> fn(changedKeys).
     Pane "core-canvas" (af-fix 2b: no Settings nav entry; the board settings control opens it via
     openCanvasSettings). Census while settings is open:
       [cvsp=<ctl>:x,y,<value>]   loc locf wheel cdrag names grid obj zth zthreset
       [cvspopt=<value>:x,y]      the open dropdown's options */
  /* goal cvf-create CVR-A-010/011 (ruling 03:00Z): stock leaves newFileLocation unset = vault root. Off while phase
     cvvault CV-107 asserts same-folder (operator go list); flipping it is this one line. */
  const CV_NEWLOC_STOCK = true;
  const CV_DEF = Object.freeze({
    newFileLocation: CV_NEWLOC_STOCK ? "root" : "current", newFileFolderPath: "", defaultWheelBehavior: "pan", defaultModDragBehavior: "menu",
    showCardNames: "always", zoomThreshold: 100, snapToGrid: true, snapToObjects: true,
  });
  const cvc = { canvas: {}, core: {}, loaded: false, subs: [] };
  const vinv = (file, patch) => {
    if (typeof inv !== "function") return Promise.reject(new Error("no backend"));
    return inv("settings_model", { vcfg: patch === undefined ? { file } : { file, patch } });
  };
  const say_ = m => { try { if (typeof say === "function") say(m, "canvas"); } catch (_) {} };
  // goal cvf-create (ruling 03:00Z): same-folder is "current" (stock's name); "same" (written today, see below) reads as "current"
  const cvRaw = k => (Object.prototype.hasOwnProperty.call(cvc.canvas, k) && cvc.canvas[k] != null ? cvc.canvas[k] : CV_DEF[k]);
  const cvNorm = (k, v) => (k === "newFileLocation" && v === "same" ? "current" : v);
  const cvGet = k => cvNorm(k, cvRaw(k));
  const cvEmit = keys => { for (const f of cvc.subs) { try { f(keys); } catch (e) { console.error("[canvas] cfg listener:", e); } } };
  // writes go out in order, one at a time (a slider drag is many patches; the file holds the last)
  let cvQ = Promise.resolve();
  function cvSet(patch) {
    const keys = Object.keys(patch || {}).filter(k => k in CV_DEF);
    if (!keys.length) return Promise.resolve();
    const p = {}; for (const k of keys) p[k] = patch[k];
    Object.assign(cvc.canvas, p);
    cvEmit(keys);
    cvQ = cvQ.then(() => vinv("canvas", p)).then(v => { if (v && typeof v === "object") cvc.canvas = v; },
      e => say_("Canvas settings: " + String(e && e.message || e)));
    return cvQ;
  }
  Object.defineProperty(window, "__osCanvasCfg", { value: Object.freeze({
    get: cvGet, set: cvSet, loaded: () => cvc.loaded,
    on(f) { if (typeof f === "function") cvc.subs.push(f); },
  }), writable: false, configurable: false });

  /* goal excal-settings: <vault>/.obsidian/excalidraw.json, the Excalidraw core plugin's options under the community
     plugin's own names (INVENTORY.md, class a). Defaults = what the community plugin 2.29.0 showed, except
     showSplashscreen false (operator choice: no welcome screen in new drawings), folder "" (vault root) and
     drawingFilenameDateTime "" ("Drawing <id>", goal excal-new). Read at vault boot, written per change through
     settings_model vcfg (settings.rs validates every key; a network key is refused there). */
  const EX_DEF = Object.freeze({
    showSplashscreen: false, folder: "", templateFilePath: "Excalidraw/Template.excalidraw", drawingFilenamePrefix: "Drawing ",
    drawingFilenameDateTime: "", disableContextMenu: false, matchTheme: true, matchThemeAlways: true, matchThemeTrigger: true,
    defaultMode: "normal", zoomToFitOnOpen: true, zoomToFitOnResize: false, zoomToFitMaxLevel: 2, defaultPenMode: "never",
    exportEmbedScene: false, pngExportScale: 1, exportWithBackground: true, exportWithTheme: true,
  });
  const exc = { cfg: {}, loaded: false, subs: [] };
  let exReady; const exReadyP = new Promise(r => { exReady = r; });   // a drawing restored at startup waits for the read
  const exGet = k => {
    const v = Object.prototype.hasOwnProperty.call(exc.cfg, k) ? exc.cfg[k] : undefined;
    return v != null && typeof v === typeof EX_DEF[k] ? v : EX_DEF[k];   // a hand-edited wrong type reads as the default
  };
  let exQ = Promise.resolve();
  function exSet(patch) {
    const keys = Object.keys(patch || {}).filter(k => k in EX_DEF);
    if (!keys.length) return Promise.resolve();
    const p = {}; for (const k of keys) p[k] = patch[k];
    Object.assign(exc.cfg, p);
    for (const f of exc.subs) { try { f(keys); } catch (e) { console.error("[excalidraw] cfg listener:", e); } }
    exQ = exQ.then(() => vinv("excalidraw", p)).then(v => { if (v && typeof v === "object") exc.cfg = v; },
      e => {   // refused (settings.rs): say why and show what the file still holds
        try { if (typeof say === "function") say("Excalidraw settings: " + String(e && e.message || e), "excalidraw"); } catch (_) {}
        return vinv("excalidraw").then(v => { exc.cfg = v && typeof v === "object" ? v : {}; rebuildExcalPage(); }, () => {});
      });
    return exQ;
  }
  const exLoad = () => vinv("excalidraw").catch(() => ({})).then(v => {
    exc.cfg = v && typeof v === "object" ? v : {}; exc.loaded = true; exReady();
    for (const f of exc.subs) { try { f(Object.keys(EX_DEF)); } catch (e) { console.error("[excalidraw] cfg listener:", e); } }
  });
  Object.defineProperty(window, "__osExcalCfg", { value: Object.freeze({
    get: exGet, set: exSet, loaded: () => exc.loaded, ready: () => exReadyP, defaults: EX_DEF, fileName: (id, now) => exFileName(id, now),
    on(f) { if (typeof f === "function") exc.subs.push(f); },
  }), writable: false, configurable: false });

  const canvasPlugin = () => { const ip = host.app.internalPlugins; return ip && ip.plugins && ip.plugins.canvas || null; };
  /* the Canvas switch: the plugin's enable()/disable() (view type, .canvas rows, ribbon follow) and the
     vault's core-plugins.json, written at once like stock */
  async function setCanvasOn(on) {
    const p = canvasPlugin(); if (!p) return;
    await (on ? p.enable() : p.disable());
    cvc.core.canvas = !!on;
    try { const v = await vinv("core-plugins", { canvas: !!on }); if (v && typeof v === "object") cvc.core = v; }
    catch (e) { say_("Core plugins: " + String(e && e.message || e)); }
  }
  /* #116: any other core plugin's switch (Audio recorder): its enable()/disable() and the same
     core-plugins.json write ({"<id>": bool}, foreign keys merged by settings.rs) */
  let coreGen = 0;   // #139: a core switch flipped while the boot read is in flight wins over that (stale) read
  /* goal bases-p2: the core-plugins.json key of a core plugin when it is not its id. Bases = "os-bases": stock writes
     "bases": true by default; our switch is read from "os-bases" only (goal dfon: no key = ON, "os-bases": false = OFF) */
  const CORE_KEY = { bases: "os-bases" };
  async function setCoreOn(cid, on) {
    coreGen++;
    const ip = host.app.internalPlugins, p = ip && ip.plugins && ip.plugins[cid]; if (!p) return;
    await (on ? p.enable() : p.disable());
    const id = CORE_KEY[cid] || cid;   // goal bases-p2: Bases persists under our own key
    cvc.core[id] = !!on;
    try { const v = await vinv("core-plugins", { [id]: !!on }); if (v && typeof v === "object") cvc.core = v; }
    catch (e) { say_("Core plugins: " + String(e && e.message || e)); }
  }
  /* boot: once main.js knows the vault (vaultPath, a bare global), read both files; a core-plugins.json
     that names canvas decides on/off for THIS vault (stock: per vault), else the app-wide choice stays */
  (function waitVault() {
    const vp = typeof vaultPath !== "undefined" ? vaultPath : null;
    if (!vp) { setTimeout(waitVault, 150); return; }
    exLoad();   // goal excal-settings: this vault's Excalidraw options (a vault switch is a new process)
    const g0 = coreGen;
    Promise.all([vinv("canvas").catch(() => ({})), vinv("core-plugins").catch(() => ({}))]).then(async ([cv, core]) => {
      cvc.canvas = cv && typeof cv === "object" ? cv : {};
      cvc.core = core && typeof core === "object" ? core : {};
      cvc.loaded = true;
      cvEmit(Object.keys(CV_DEF));
      const p = canvasPlugin();
      if (p && typeof cvc.core.canvas === "boolean" && !!p.enabled !== cvc.core.canvas) {
        try { await (cvc.core.canvas ? p.enable() : p.disable()); } catch (e) { console.error("[canvas] core-plugins.json:", e); }
        if (typeof refreshTree === "function") refreshTree().catch(() => {});
      }
      // #116: a core-plugins.json "audio-recorder" bool decides the Audio recorder for THIS vault too
      const ar = host.app.internalPlugins && host.app.internalPlugins.plugins && host.app.internalPlugins.plugins["audio-recorder"];
      // #139 (operator 2026-11-16): no key => ON for this vault (stock default); an explicit false is respected
      const arOn = CORE_SPLIT.vaultOn(cvc.core, "audio-recorder", true);
      if (ar && coreGen === g0 && !!ar.enabled !== arOn) {
        // codeant #145: applyVault(false) may wait for a recording to stop; a switch flipped meanwhile wins (live() re-checks coreGen)
        try { await (typeof ar.applyVault === "function" ? ar.applyVault(arOn, () => coreGen === g0) : arOn ? ar.enable() : ar.disable()); }
        catch (e) { console.error("[audio-recorder] core-plugins.json:", e); }
      }
      // goal excal-on (operator 2026-12-19): Excalidraw is per vault and ON by default - no "excalidraw" key => on,
      // an explicit false is respected (the Core plugins switch writes the key: setCoreOn)
      const xp = excalPlugin(), xOn = CORE_SPLIT.vaultOn(cvc.core, "excalidraw", true);
      if (xp && coreGen === g0 && !!xp.enabled !== xOn) {
        try { await (xOn ? xp.enable() : xp.disable()); } catch (e) { console.error("[excalidraw] core-plugins.json:", e); }
      }
      // goal bases-p2 + dfon (operator 2026-12-27): Bases is per vault and ON by default - no "os-bases" key => on, OUR key
      // "os-bases": false turns it off (the Core plugins switch writes it: setCoreOn). A stock vault's own "bases" key is not read
      const bp = basesPlugin(), bOn = CORE_SPLIT.vaultOn(cvc.core, CORE_KEY.bases, true);
      if (bp && coreGen === g0 && !!bp.enabled !== bOn) {
        try { await (bOn ? bp.enable() : bp.disable()); } catch (e) { console.error("[bases] core-plugins.json:", e); }
      }
      if (typeof updateTitle === "function") updateTitle();
    });
  })();

  const SVG = (paths, extra) => '<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"' + (extra || "") + ">" + paths + "</svg>";
  function iconBtn(cls, svg, title, onclick) {
    const b = el("div", "sctl " + cls); b.innerHTML = svg; b.title = title; b.tabIndex = 0;
    b.setAttribute("role", "button"); b.setAttribute("aria-label", title);
    b.style.cssText = "cursor:pointer;width:24px;height:24px;justify-content:center;border-radius:4px";
    b.onclick = ev => { ev.stopPropagation(); onclick(); };
    b.onkeydown = ev => { if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); onclick(); } };
    return b;
  }

  /* the dropdown: our own small menu under the control (no native popup — the census sees its options) */
  let spMenu = null;
  function closeSpMenu() { if (spMenu) { spMenu.remove(); spMenu = null; document.removeEventListener("mousedown", spAway, true); } }
  function spAway(ev) { if (spMenu && !spMenu.contains(ev.target)) closeSpMenu(); }
  function dropdown(ctl, key, opts, st) {
    // goal excal-settings: st = another options store (get / set / norm / rebuild / ds = the census data key); default Canvas
    st = st || { get: cvGet, set: cvSet, norm: cvNorm, rebuild: () => rebuildCanvasPage(), ds: "cvsp" };
    const d = el("div", "sctl dropdown live");
    // an option may carry a stored value apart from its id: [id, label, stored] (cvf-create: loc "same" is written "current")
    const sv = o => (o.length > 2 ? o[2] : o[0]);
    const curV = String(st.get(key));
    const cur = (opts.find(o => String(st.norm(key, sv(o))) === curV) || [curV])[0];
    const lab = (opts.find(o => o[0] === cur) || opts[0])[1];
    d.textContent = lab; d.title = lab; d.style.width = "220px";
    d.dataset[st.ds] = ctl; d.dataset.val = cur; d.tabIndex = 0;
    d.setAttribute("role", "button"); d.setAttribute("aria-haspopup", "listbox");
    const open = ev => {
      ev.preventDefault(); ev.stopPropagation();
      if (spMenu) { closeSpMenu(); return; }
      const b = d.getBoundingClientRect();
      const m = el("div", "cvsp-menu");
      m.setAttribute("role", "listbox");
      m.style.cssText = "position:fixed;z-index:200;left:" + Math.round(b.left) + "px;top:" + Math.round(b.bottom + 2) + "px;min-width:" +
        Math.round(b.width) + "px;background:var(--bg-base);border:1px solid var(--border-strong);border-radius:6px;padding:4px;box-shadow:0 4px 14px var(--shadow-popover);font-size:13px;color:var(--text-chrome)";
      for (const o of opts) {
        const [v, t] = o;
        const it = el("div", "cvsp-opt", t);
        if (v === cur) { const k = el("span", "cvsp-chk"); k.innerHTML = GI.check; it.prepend(k); }   // gh-icons: svg check mark, not a text glyph
        it.dataset.v = v; it.setAttribute("role", "option");
        it.style.cssText = "padding:4px 10px;border-radius:4px;cursor:pointer;white-space:nowrap";
        it.onmouseenter = () => { it.style.background = "var(--bg-surface)"; };
        it.onmouseleave = () => { it.style.background = ""; };
        it.onmousedown = e => e.stopPropagation();
        it.onclick = e => { e.stopPropagation(); closeSpMenu(); st.set({ [key]: sv(o) }); st.rebuild(); };
        m.appendChild(it);
      }
      document.body.appendChild(m); spMenu = m;
      // goal excal-settings: a dropdown low in the window opened its list past the bottom edge, so the last options
      // (Pen mode "Always") could not be clicked: open upwards when there is no room below, else keep it on screen
      const mh = m.getBoundingClientRect().height, vh = window.innerHeight || document.documentElement.clientHeight || 0;
      if (vh && b.bottom + 2 + mh > vh - 4) {
        m.style.top = Math.round(b.top - 2 - mh >= 4 ? b.top - 2 - mh : Math.max(4, vh - 4 - mh)) + "px";
      }
      document.addEventListener("mousedown", spAway, true);
      if (typeof updateTitle === "function") updateTitle();
    };
    d.onmousedown = ev => ev.stopPropagation();
    d.onclick = open;
    d.onkeydown = ev => { if (ev.key === "Enter" || ev.key === " ") open(ev); };
    return d;
  }
  function rebuildCanvasPage() {
    if (typeof settingsOpen === "undefined" || !settingsOpen || sPane !== "core-canvas") return;
    const pg = document.getElementById("spage"); if (!pg) return;
    const st = pg.scrollTop; pg.innerHTML = ""; buildCanvasPage(pg); pg.scrollTop = st;
    if (typeof updateTitle === "function") updateTitle();
  }
  function buildCanvasPage(pg) {
    const c = el("div", "scard"); pg.appendChild(c);
    let n = 0;
    const r = (label, desc, ctls) => { n++; return row(c, label, desc, ctls); };
    r(xtx("canvas-set-loc", "Default location for new canvas files"), xtx("canvas-set-loc-desc", "Where a new canvas goes when you create one from the palette or the ribbon."),
      [dropdown("loc", "newFileLocation", [["same", xtx("canvas-set-loc-same", "Same folder as current file"), "current"], ["root", xtx("canvas-set-loc-root", "Vault folder")], ["folder", xtx("canvas-set-loc-folder", "In the folder specified below")]])]);
    if (cvGet("newFileLocation") === "folder") {
      const f = el("input", "sctl text live");
      f.type = "text"; f.spellcheck = false; f.autocomplete = "off"; f.placeholder = xtx("canvas-set-ph", "Example: folder/sub");
      f.value = String(cvGet("newFileFolderPath") || ""); f.dataset.cvsp = "locf";
      f.style.cssText = "width:220px;color:var(--text-chrome);background:var(--bg-surface)";
      f.onmousedown = ev => ev.stopPropagation();
      f.onkeydown = ev => { if (ev.key === "Escape") { f.blur(); return; } ev.stopPropagation(); if (ev.key === "Enter") f.blur(); };   // Escape still closes Settings
      f.onchange = () => { cvSet({ newFileFolderPath: f.value.trim().replace(/^\/+|\/+$/g, "") }); if (typeof updateTitle === "function") updateTitle(); };
      f.oninput = () => { if (typeof updateTitle === "function") updateTitle(); };
      r(xtx("canvas-set-folder", "Folder for new canvas files"), xtx("canvas-set-folder-desc", "New canvas files are created in this folder."), [f]);
    }
    r(xtx("canvas-set-wheel", "Default mouse wheel behavior"), xtx("canvas-set-wheel-desc", "What a plain mouse wheel does on a board. Hold Ctrl for the other one."),
      [dropdown("wheel", "defaultWheelBehavior", [["pan", xtx("canvas-set-wheel-pan", "Pan the board")], ["zoom", xtx("canvas-set-wheel-zoom", "Zoom the board")]])]);
    r(xtx("canvas-set-cdrag", "Default Ctrl + Drag behavior"), xtx("canvas-set-cdrag-desc", "What a Ctrl + drag on an empty part of the board does."),
      [dropdown("cdrag", "defaultModDragBehavior", [["menu", xtx("canvas-set-cdrag-menu", "Show the add menu")], ["text", xtx("canvas-set-cdrag-text", "Add a text card")], ["note", xtx("canvas-set-cdrag-note", "Add a note from the vault")],
        ["media", xtx("canvas-set-cdrag-media", "Add media from the vault")], ["web", xtx("canvas-set-cdrag-web", "Add a web page")], ["group", xtx("canvas-set-cdrag-group", "Create a group")]])]);
    r(xtx("canvas-set-names", "Show card names"), xtx("canvas-set-names-desc", "When to show a file card's name above it."),
      [dropdown("names", "showCardNames", [["always", xtx("canvas-set-names-always", "Always")], ["hover", xtx("canvas-set-names-hover", "On hover")], ["never", xtx("canvas-set-names-never", "Never")]])]);
    const tg = (ctl, key) => { const t = toggle(!!cvGet(key), () => { cvSet({ [key]: !cvGet(key) }); rebuildCanvasPage(); }); t.dataset.cvsp = ctl; return t; };
    r(xtx("canvas-set-grid", "Snap to grid"), xtx("canvas-set-grid-desc", "Moved and resized cards line up with the board's grid."), [tg("grid", "snapToGrid")]);
    r(xtx("canvas-set-obj", "Snap to objects"), xtx("canvas-set-obj-desc", "Moved and resized cards line up with the edges and centres of nearby cards."), [tg("obj", "snapToObjects")]);
    const s = el("input", "cvsp-range"); s.type = "range"; s.min = "0"; s.max = "400"; s.step = "10";
    s.value = String(cvGet("zoomThreshold")); s.dataset.cvsp = "zth"; s.title = s.value + "%";
    s.style.cssText = "width:160px;accent-color:var(--accent-mauve, currentColor);cursor:pointer";
    const val = el("span", "cvsp-val", s.value + "%"); val.style.cssText = "min-width:42px;text-align:right;font-variant-numeric:tabular-nums";
    s.onmousedown = ev => ev.stopPropagation();
    s.onkeydown = ev => { if (ev.key !== "Escape") ev.stopPropagation(); };   // arrows/Home/End stay on the slider; Escape closes Settings
    s.oninput = () => { val.textContent = s.value + "%"; s.title = s.value + "%"; cvSet({ zoomThreshold: Number(s.value) }); if (typeof updateTitle === "function") updateTitle(); };
    const rs = iconBtn("cvsp-reset", SVG(lucideBody("rotate-ccw")), xtx("canvas-set-restore", "Restore default"), () => {
      cvSet({ zoomThreshold: CV_DEF.zoomThreshold }); rebuildCanvasPage();
    });
    rs.dataset.cvsp = "zthreset";
    const box = el("div", "sctl"); box.append(val, s, rs);
    r(xtx("canvas-set-zth", "Zoom threshold for hiding card content"), xtx("canvas-set-zth-desc", "Below this zoom level text and note cards hide their content (an outline on boards under 200 cards, nothing on bigger ones); images stay visible (100% is the default)."), [box]);
    sRowsShown = n; sEnabledShown = n;
  }
  function showCorePane(id) {
    leaveTab(); closeSpMenu();
    const pg = clearPage(id, "rows");
    // af-fix 2b: no extra heading — the page keeps develop's layout so its last row (zoom threshold) stays on screen
    if (id === "core") buildCore(pg); else if (id === "core-excalidraw") buildExcalPage(pg); else if (id === "core-bases") buildBasesPage(pg); else if (id === "core-daily-notes") buildDailyPage(pg); else if (id === "core-file-recovery") buildFrPage(pg); else if (id === "core-calendar") buildCalPage(pg); else if (id === "core-templates") buildTplPage(pg); else buildCanvasPage(pg);
    if (typeof updateTitle === "function") updateTitle();
    return true;
  }
  /* ---- issue #115: the Daily notes options pane (core-daily-notes), stock's four rows. Reads / writes
     <vault>/.obsidian/daily-notes.json through the plugin's cfg (main.js DN: merge, unknown keys kept, written as
     you type like stock's Setting.onChange). Census while it is open: [dnsp=<ctl>:x,y,<value>] fmt folder tpl
     autorun, [dnspv:<the live moment preview>] */
  const dailyPlugin = () => { const ip = host.app.internalPlugins; const p = ip && ip.plugins && ip.plugins["daily-notes"]; return p && p.cfg ? p : null; };
  let dnPrevPane = null;
  function openDailySettings() {
    if (!dailyPlugin()) return false;
    if (typeof settingsOpen !== "undefined" && settingsOpen) { if (sPane !== "core-daily-notes") dnPrevPane = sPane; showCorePane("core-daily-notes"); return true; }
    return false;
  }
  function dnPreview(f) {
    const m = window.moment;
    if (typeof m !== "function") return "";
    try { return m().format(f || "YYYY-MM-DD"); } catch (_) { return ""; }
  }
  function buildDailyPage(pg) {
    const p = dailyPlugin(); if (!p) return;
    const cfg = p.cfg, c = el("div", "scard"); pg.appendChild(c);
    const text = (ctl, key, ph, norm) => {
      const f = el("input", "sctl text live");
      f.type = "text"; f.spellcheck = false; f.autocomplete = "off"; f.placeholder = ph;
      f.value = String(cfg.raw()[key] != null ? cfg.raw()[key] : ""); f.dataset.dnsp = ctl;
      f.style.cssText = "width:220px;color:var(--text-chrome);background:var(--bg-surface)";
      f.onmousedown = ev => ev.stopPropagation();
      f.onkeydown = ev => { if (ev.key === "Escape") { f.blur(); return; } ev.stopPropagation(); if (ev.key === "Enter") f.blur(); };   // Escape still closes Settings
      f.oninput = () => { cfg.set({ [key]: norm ? norm(f.value) : f.value }); if (key === "format") pv.textContent = dnPreview(f.value); if (typeof updateTitle === "function") updateTitle(); };
      return f;
    };
    const pv = el("b", "dnsp-pv", dnPreview(cfg.get("format")));
    const fd = el("div", "sdesc");
    fd.append(xtx("daily-set-fmt-desc", "For more syntax, refer to the moment.js format reference. Your current syntax looks like this:") + " ", pv);
    const fr = row(c, xtx("daily-set-date", "Date format"), [], [text("fmt", "format", "YYYY-MM-DD")]);
    fr.querySelector(".sinfo").appendChild(fd);
    row(c, xtx("daily-set-loc", "New file location"), xtx("daily-set-loc-desc", "New daily notes will be placed here."), [text("folder", "folder", xtx("daily-set-loc-ph", "Example: folder 1/folder 2"))]);
    row(c, xtx("daily-set-tpl", "Template file location"), xtx("daily-set-tpl-desc", "Choose the file to use as a template."), [text("tpl", "template", xtx("daily-set-tpl-ph", "Example: folder/note"))]);
    const tg = toggle(cfg.get("autorun") === true, () => { cfg.set({ autorun: !(cfg.get("autorun") === true) }); rebuildDailyPage(); });
    tg.dataset.dnsp = "autorun";
    row(c, xtx("daily-set-autorun", "Open daily note on startup"), xtx("daily-set-autorun-desc", "Open your daily note automatically whenever you open this vault."), [tg]);
    sRowsShown = 4; sEnabledShown = 4;
    if (typeof window.moment !== "function") {   // restricted mode: moment comes with the plugin's first use; the preview follows
      const s = document.createElement("script"); s.src = "vendor/moment.min.js";
      s.onload = () => { if (pv.isConnected) pv.textContent = dnPreview(cfg.get("format")); if (typeof updateTitle === "function") updateTitle(); };
      document.head.appendChild(s);
    }
  }
  function rebuildDailyPage() {
    if (typeof settingsOpen === "undefined" || !settingsOpen || sPane !== "core-daily-notes") return;
    const pg = document.getElementById("spage"); if (!pg) return;
    const st = pg.scrollTop; pg.innerHTML = ""; buildDailyPage(pg); pg.scrollTop = st;
    if (typeof updateTitle === "function") updateTitle();
  }
  /*#census-fn*/
  function dailyTok() {
    let t = "";
    const esc = v => String(v).replace(/[\]|]/g, "");
    for (const d of document.querySelectorAll("#spage [data-dnsp]")) {
      const k = d.dataset.dnsp;
      t += " [dnsp=" + k + ":" + ctr(d) + "," + esc(k === "autorun" ? (d.classList.contains("on") ? 1 : 0) : d.value) + "]";
    }
    const pv = document.querySelector("#spage .dnsp-pv");
    if (pv) t += " [dnspv:" + esc(pv.textContent) + "]";
    return t;
  }
  /* ---- goal excal-core: the Excalidraw options pane (core-excalidraw). One switch, "Allow network access", per vault,
     OFF by default. Turning it ON goes through the plugin (native consent naming what it enables, app-side grant);
     the plugin is the only writer, so this pane never flips the value itself. Census: [exset:net=<0|1>@x,y]
     while the pane is open, and a note while the community Excalidraw plugin holds the field. */
  const excalPlugin = () => { const ip = host.app.internalPlugins; const p = ip && ip.plugins && ip.plugins.excalidraw; return p && typeof p.enable === "function" ? p : null; };
  function buildExcalPage(pg) {
    const p = excalPlugin(); if (!p) return;
    const c = el("div", "scard"); pg.appendChild(c);
    if (p.steppedAside && p.steppedAside())
      row(c, xtx("excal-set-aside", "Turned off while the community Excalidraw plugin is enabled"),
        xtx("excal-set-aside-desc", "Its view opens Excalidraw files. Disable it to use this core plugin."), []);
    const on = !!(p.net && p.net.allowed());
    const wired = !!(p.net && typeof p.net.request === "function");
    const t = toggle(on, () => act(async () => { if (wired) await p.net.request(!on); }));
    t.dataset.exset = "net";
    row(c, xtx("excal-set-net", "Allow network access"),
      xtx("excal-set-net-desc", "Off: the plugin makes no network requests (fonts and assets are local; no library browser, share link, collaboration, web embeds or image URLs). On: \"Browse libraries\" opens libraries.excalidraw.com in your browser."),
      [t], !wired);
    buildExcalOptions(pg);
  }
  /* ---- goal bases-p2 (D-1): the Bases options pane (core-bases). One switch, "Allow remote content", per vault, OFF
     by default. ON goes through the plugin (native consent, app-side grant bound to the vault folder identity); the
     plugin is the only writer. While Settings › Security "Load external resources" is off (also forced by offline
     mode / lockdown) remote images stay placeholders whatever the switch says: the note says so.
     Census: [bsset:net=<0|1>,allowed=<0|1>@x,y] while the pane is open. */
  const basesPlugin = () => { const ip = host.app.internalPlugins; const p = ip && ip.plugins && ip.plugins.bases; return p && typeof p.enable === "function" ? p : null; };
  function buildBasesPage(pg) {
    const p = basesPlugin(); if (!p) return;
    const c = el("div", "scard"); pg.appendChild(c);
    const n = p.net || {};
    const on = !!n.granted;
    const wired = typeof n.request === "function";
    const t = toggle(on, () => act(async () => { if (wired) await n.request(!on); }));
    t.dataset.bsset = "net";
    const desc = [xtx("bases-set-net-desc", "Off: image() cells that point to the web show a placeholder and nothing is requested. On: they load from the web after you confirm.")];
    if (on && n.known && !n.allowed) desc.push(xtx("bases-set-net-forced", "Remote images stay blocked while Settings › Security › Load external resources is off."));
    row(c, xtx("bases-set-net", "Allow remote content"), desc, [t], !wired);
    if (wired && typeof n.refresh === "function" && !n.known) n.refresh().then(() => { if (typeof settingsOpen !== "undefined" && settingsOpen && sPane === "core-bases") showCorePane(sPane); }, () => {});
  }
  /* goal excal-settings: the community Excalidraw plugin's options that apply here (INVENTORY.md class a), under its
     section names, with its labels and observed defaults (EX_DEF). Each writes excalidraw.json on change (a toggle /
     dropdown / slider at once, a text field on commit = Enter / Tab / blur). Census while open:
     [exopt=<key>:x,y,<value>] per control, [exoptopt=<value>:x,y] for an open dropdown, [exoptpv:<file name>] */
  const exStore = { get: exGet, set: exSet, norm: (k, v) => v, rebuild: () => rebuildExcalPage(), ds: "exopt" };
  function rebuildExcalPage() {
    if (typeof settingsOpen === "undefined" || !settingsOpen || sPane !== "core-excalidraw") return;
    const pg = document.getElementById("spage"); if (!pg) return;
    const st = pg.scrollTop; pg.innerHTML = ""; buildExcalPage(pg); pg.scrollTop = st;
    if (typeof updateTitle === "function") updateTitle();
  }
  function buildExcalOptions(pg) {
    let c = null;
    const sec = (id, en) => { pg.appendChild(el("div", "ssec", xtx(id, en))); c = el("div", "scard"); pg.appendChild(c); };
    const r = (id, label, desc, ctl) => row(c, xtx("excal-opt-" + id, label), xtx("excal-opt-" + id + "-desc", desc), [ctl]);
    const tg = key => { const t = toggle(!!exGet(key), () => { exSet({ [key]: !exGet(key) }); rebuildExcalPage(); }); t.dataset.exopt = key; return t; };
    const dd = (key, opts) => dropdown(key, key, opts.map(([v, id, en]) => [v, xtx("excal-opt-" + id, en)]), exStore);
    const text = (key, ph, norm) => {
      const f = el("input", "sctl text live");
      f.type = "text"; f.spellcheck = false; f.autocomplete = "off"; f.placeholder = ph;
      f.value = String(exGet(key)); f.dataset.exopt = key;
      f.style.cssText = "width:220px;color:var(--text-chrome);background:var(--bg-surface)";
      f.onmousedown = ev => ev.stopPropagation();
      f.onkeydown = ev => { if (ev.key === "Escape") { f.blur(); return; } ev.stopPropagation(); if (ev.key === "Enter") f.blur(); };   // Escape still closes Settings
      f.oninput = () => { if (typeof updateTitle === "function") updateTitle(); };
      f.onchange = () => { exSet({ [key]: norm ? norm(f.value) : f.value }).then(() => { if (key.startsWith("drawingFilename")) rebuildExcalPage(); }); };
      return f;
    };
    const slider = (key, min, max, step, fmt) => {
      const s = el("input", "cvsp-range"); s.type = "range"; s.min = String(min); s.max = String(max); s.step = String(step);
      s.value = String(exGet(key)); s.dataset.exopt = key; s.title = fmt(s.value);
      s.style.cssText = "width:160px;accent-color:var(--accent-mauve, currentColor);cursor:pointer";
      const val = el("span", "cvsp-val", fmt(s.value)); val.style.cssText = "min-width:42px;text-align:end;font-variant-numeric:tabular-nums";
      s.onmousedown = ev => ev.stopPropagation();
      s.onkeydown = ev => { if (ev.key !== "Escape") ev.stopPropagation(); };
      s.oninput = () => { val.textContent = fmt(s.value); s.title = fmt(s.value); exSet({ [key]: Number(s.value) }); if (typeof updateTitle === "function") updateTitle(); };
      const box = el("div", "sctl"); box.append(val, s); return box;
    };
    const path = v => v.trim().replace(/\\/g, "/").replace(/^\/+|\/+$/g, "");
    sec("excal-sec-files", "Files and folders");
    r("folder", "Excalidraw folder (CAsE sEnsITive!)", "Default location for new drawings. If empty, drawings are created in the vault root. A missing folder is created with the first drawing.", text("folder", "Excalidraw", path));
    r("template", "Excalidraw template file (caSe SenSiTive!)", "Full path of an .excalidraw drawing whose content every new drawing starts with. If the file does not exist, new drawings start empty.", text("templateFilePath", "Excalidraw/Template.excalidraw", path));
    sec("excal-sec-filename", "Filename");
    r("prefix", "Filename prefix", "The first part of the filename.", text("drawingFilenamePrefix", "Drawing "));
    r("date", "Filename Date", "The last part of the filename, a date pattern with YYYY MM DD HH mm ss. Leave empty for a short number, as New note does.", text("drawingFilenameDateTime", "YYYY-MM-DD HH.mm.ss"));
    const pv = el("b", "exopt-pv", exFileName("1234") + ".excalidraw");
    const pd = el("div", "sdesc"); pd.append(xtx("excal-opt-preview", "Filename preview:") + " ", pv);
    c.lastChild.querySelector(".sinfo").appendChild(pd);
    sec("excal-sec-startup", "Updates and startup");
    r("splash", "Show splash screen in new drawings", "An empty drawing shows the Excalidraw welcome screen with hints to the tools and the menu.", tg("showSplashscreen"));
    sec("excal-sec-editing", "Editing and previews");
    r("ctxmenu", "Disable Excalidraw context menu", "Right-click and long-press on the canvas do not open the Excalidraw context menu. Useful on touch devices where it pops up at unwanted moments.", tg("disableContextMenu"));
    sec("excal-sec-theme", "Theme and styling");
    r("matchtheme", "New drawing to match Opensidian theme", "On: a new drawing starts in the app's light or dark theme. Off: it starts light, or in its template's theme. Only matters while existing drawings do not follow the app theme.", tg("matchTheme"));
    r("matchalways", "Existing drawings to match Opensidian theme", "On: a drawing opens in the app's theme. Off: it opens in the theme it was last saved with (light if it has none).", tg("matchThemeAlways"));
    r("follow", "Excalidraw to follow when Opensidian theme changes", "On: open drawings switch to light or dark when the app theme changes. Off: they keep their theme.", tg("matchThemeTrigger"));
    r("mode", "Default mode when opening Excalidraw", "The mode a drawing opens in: normal, zen (tools hidden) or view (read only).",
      dd("defaultMode", [["normal", "mode-normal", "Always in normal-mode"], ["zen", "mode-zen", "Always in zen-mode"], ["view", "mode-view", "Always in view-mode"], ["view-mobile", "mode-viewmobile", "Usually normal, but view-mode on Phone"]]));
    sec("excal-sec-zoom", "Zoom and Pan");
    r("fitopen", "Zoom to fit on file open", "Zoom to fit the drawing when it is opened.", tg("zoomToFitOnOpen"));
    r("fitresize", "Zoom to fit on view resize", "Zoom to fit the drawing when its pane is resized.", tg("zoomToFitOnResize"));
    r("fitmax", "Zoom to fit max ZOOM level", "The largest zoom that zoom to fit may use, from 0.5 (50%) to 10 (1000%).", slider("zoomToFitMaxLevel", 0.5, 10, 0.5, v => Math.round(Number(v) * 100) + "%"));
    sec("excal-sec-pen", "Pen");
    r("pen", "Pen mode", "Turn on pen mode (a stylus draws, a finger pans) when a drawing opens.",
      dd("defaultPenMode", [["never", "pen-never", "Never"], ["mobile", "pen-mobile", "On mobile"], ["always", "pen-always", "Always"]]));
    sec("excal-sec-export", "Export Settings");
    r("embedscene", "Embed scene in exported image", "Preselects \"Embed scene\" in the export dialog, so an exported PNG or SVG can be opened as a drawing again. Applies to drawings opened after the change.", tg("exportEmbedScene"));
    r("pngscale", "PNG export image scale", "The scale preselected in the export dialog. The dialog offers 1x, 2x and 3x: the closest one is used.", slider("pngExportScale", 1, 5, 0.5, v => Number(v) + "x"));
    r("exportbg", "Export image with background", "If turned off, the exported image is transparent.", tg("exportWithBackground"));
    r("exporttheme", "Export image with theme", "Export the image in the dark or light theme of the drawing. If turned off, a dark drawing is exported as it looks in light mode.", tg("exportWithTheme"));
    sRowsShown = pg.querySelectorAll(".srow").length; sEnabledShown = pg.querySelectorAll(".srow:not(.dis)").length;
  }
  /* a new drawing's file name (without ".excalidraw"): prefix + the date pattern, else prefix + id (goal excal-new's
     "Drawing <id>"). Tokens YYYY MM DD HH mm ss; a character a file or link name cannot hold becomes "-" */
  function exFileName(id, now) {
    const d = now || new Date(), z = n => String(n).padStart(2, "0");
    const T = { YYYY: String(d.getFullYear()), MM: z(d.getMonth() + 1), DD: z(d.getDate()), HH: z(d.getHours()), mm: z(d.getMinutes()), ss: z(d.getSeconds()) };
    const fmt = String(exGet("drawingFilenameDateTime") || "");
    const tail = fmt ? fmt.replace(/YYYY|MM|DD|HH|mm|ss/g, t => T[t]) : String(id);
    const s = (String(exGet("drawingFilenamePrefix")) + tail).replace(/[\\/:*?"<>|#^[\]\x00-\x1f]/g, "-").trim();
    return s && !s.startsWith(".") ? s : "Drawing " + id;
  }
  /*#census-fn*/
  function exTok() {
    let t = "";
    const esc = v => String(v).replace(/[\]|]/g, "");
    for (const d of document.querySelectorAll("#spage [data-exopt]")) {
      const k = d.dataset.exopt;
      const v = d.tagName === "INPUT" ? d.value : d.classList.contains("toggle") ? (d.classList.contains("on") ? 1 : 0) : d.dataset.val;
      t += " [exopt=" + k + ":" + ctr(d) + "," + esc(v) + "]";
    }
    if (spMenu && spMenu.isConnected) for (const it of spMenu.querySelectorAll(".cvsp-opt")) t += " [exoptopt=" + it.dataset.v + ":" + ctr(it) + "]";
    const pv = document.querySelector("#spage .exopt-pv");
    if (pv) t += " [exoptpv:" + esc(pv.textContent) + "]";
    return t;
  }
  /* ---- goal fh098: the File recovery options pane (core-file-recovery), stock's four rows (RECON A2, shot 02):
     Snapshot interval + History length (text fields, written on commit = Tab/Enter/blur, FR-ENTRY-12, to <vault>/.obsidian/file-recovery.json
     {"intervalMinutes","keepDays"} through FR.cfg: merge, unknown keys and untouched raw values kept (FR-ENTRY-20);
     a value that is not a number >= min is not written, a blank field commits 0 (FR.parseField)), Snapshots: View (the recovery modal over Settings, empty
     "Choose a file..." picker, A3), Clear history: Clear (asks, then purges, A19).
     Census while open: [frsp=<int|keep|view|clear>:x,y,<value>] */
  const frPlugin = () => { const ip = host.app.internalPlugins; const p = ip && ip.plugins && ip.plugins["file-recovery"]; return p && p.cfg ? p : null; };
  let frPrevPane = null;
  function openFrSettings() {
    if (!frPlugin()) return false;
    if (typeof settingsOpen !== "undefined" && settingsOpen) { if (sPane !== "core-file-recovery") frPrevPane = sPane; showCorePane("core-file-recovery"); return true; }
    return false;
  }
  function buildFrPage(pg) {
    const p = frPlugin(); if (!p) return;
    const cfg = p.cfg, c = el("div", "scard"); pg.appendChild(c);
    const num = (ctl, key, max, min) => {
      const f = el("input", "sctl text live");
      f.type = "text"; f.spellcheck = false; f.autocomplete = "off"; f.inputMode = "numeric";
      f.value = cfg.shown(key); f.dataset.frsp = ctl;
      f.style.cssText = "width:220px;color:var(--text-chrome);background:var(--bg-surface)";
      f.onmousedown = ev => ev.stopPropagation();
      f.onkeydown = ev => { if (ev.key === "Escape") { f.blur(); return; } ev.stopPropagation(); if (ev.key === "Enter") f.blur(); };
      /* FR-ENTRY-13/14, FR-STORE-08: numeric text is a number ("1e2" = 100, "0.25" = 0.25); a value below min (or not a
         number) is rejected SILENTLY: the field keeps the text, the file keeps the last valid value. A BLANK field is
         stored as 0 when committed (Tab / Enter / blur), never per keystroke (select-all + Backspace before typing).
         FR-ENTRY-12 (MATCH stock): file-recovery.json is written ONLY on commit (the change event = Tab / Enter / blur);
         a keystroke only refreshes the census. */
      f.oninput = () => { if (typeof updateTitle === "function") updateTitle(); };
      f.onchange = () => {
        const n = FR.commitField(f.value, min, max);
        if (typeof n === "number") cfg.set({ [key]: n });
        if (typeof updateTitle === "function") updateTitle();
      };
      return f;
    };
    row(c, xtx("fr-set-interval", "Snapshot interval"), xtx("fr-set-interval-desc", "Minimal interval in minutes between two snapshots."), [num("int", "intervalMinutes", 525600, 0)]);
    row(c, xtx("fr-set-keep", "History length"), xtx("fr-set-keep-desc", "Number of days the snapshots are kept for."), [num("keep", "keepDays", 36500, 1)]);
    const view = el("button", "cpb-btn fr-view", xtx("fr-set-view", "View")); view.type = "button"; view.dataset.frsp = "view";
    view.onclick = ev => { ev.stopPropagation(); if (window.FR) FR.open(null); };
    row(c, xtx("fr-set-snaps", "Snapshots"), xtx("fr-set-snaps-desc", "View and restore saved snapshots."), [view]);
    const clr = el("button", "cpb-btn mod-warning fr-clear", xtx("fr-set-clear", "Clear")); clr.type = "button"; clr.dataset.frsp = "clear";
    clr.onclick = ev => { ev.stopPropagation(); if (window.FR) FR.clearAll(); };
    row(c, xtx("fr-set-clear-hist", "Clear history"), xtx("fr-set-clear-hist-desc", "Delete all snapshots."), [clr]);
    sRowsShown = 4; sEnabledShown = 4;
  }
  function frTok() {
    let t = "";
    for (const d of document.querySelectorAll("#spage [data-frsp]")) {
      const k = d.dataset.frsp;
      t += " [frsp=" + k + ":" + ctr(d) + "," + String(d.tagName === "INPUT" ? d.value : "").replace(/[\]|]/g, "") + "]";
    }
    return t;
  }
  /* ---- goal cal-core: the Calendar options pane (core-calendar), built by ui/calendar.js (CAL.buildSettings) with
     this file's row / toggle helpers; a dropdown is an app menu ([menu:]), a field writes as you type.
     Census while it is open: [calsp=<wpd|ws|conf|wn|wfmt|wtpl|wdir|loc>:x,y,<value>] */
  const calPlugin = () => { const ip = host.app.internalPlugins; return window.CAL && ip && ip.plugins && ip.plugins.calendar || null; };
  function buildCalPage(pg) {
    if (!calPlugin()) return;
    const rebuild = () => {
      if (typeof settingsOpen === "undefined" || !settingsOpen || sPane !== "core-calendar") return;
      CAL.keep();   // the field being typed in survives the rebuild (text, caret, focus)
      const st = pg.scrollTop; pg.innerHTML = ""; buildCalPage(pg); pg.scrollTop = st;
      if (typeof updateTitle === "function") updateTitle();
    };
    const n = CAL.buildSettings(pg, { el, row, toggle, rebuild });
    sRowsShown = n; sEnabledShown = n;
  }
  /* ---- goal tpl-ui: the Templates options pane (core-templates), built by ui/templates.js (TPL.buildSettings) with
     this file's row / toggle helpers. Census while it is open: [tplsp=<ctl>:x,y,<value>] */
  const tplPlugin = () => { const ip = host.app.internalPlugins; return window.TPL && ip && ip.plugins && ip.plugins.templates || null; };
  function buildTplPage(pg) {
    if (!tplPlugin()) return;
    const rebuild = () => {
      if (typeof settingsOpen === "undefined" || !settingsOpen || sPane !== "core-templates") return;
      const st = pg.scrollTop; pg.innerHTML = ""; buildTplPage(pg); pg.scrollTop = st;
      if (typeof updateTitle === "function") updateTitle();
    };
    const n = TPL.buildSettings(pg, { el, row, toggle, rebuild });
    sRowsShown = n; sEnabledShown = n;
  }
  /* af-fix 2b: the board's settings control (canvas-nav.js) opens Settings on the Canvas pane; closing
     Settings puts back the pane it had before, so ctrl+, never lands on a pane the nav does not list */
  let cvPrevPane = null;
  async function openCanvasSettings() {
    if (!canvasPlugin() || typeof openSettings !== "function") return false;
    if (typeof settingsOpen !== "undefined" && settingsOpen) { if (sPane !== "core-canvas") cvPrevPane = sPane; showCorePane("core-canvas"); return true; }
    if (sPane !== "core-canvas") cvPrevPane = sPane;
    sPane = "core-canvas";
    await openSettings();
    return true;
  }
  function leaveCanvasPane() {
    if (sPane === "core-canvas") { sPane = cvPrevPane || "general"; cvPrevPane = null; }
    else if (sPane === "core-daily-notes") { sPane = dnPrevPane || "core"; dnPrevPane = null; }   // issue #115; #425: the Core plugins pane holds its gear
    else if (sPane === "core-file-recovery") { sPane = frPrevPane || "core"; frPrevPane = null; }   // goal fh098; #425: the Core plugins pane holds its gear
    else if (sPane === "core-calendar") sPane = "core";   // goal cal-core: the Core plugins pane holds its gear
    else if (sPane === "core-templates") sPane = "core";   // goal tpl-ui: same
  }
  function coreTok() {
    let t = "";
    if (sPane === "core-canvas") {
      for (const d of document.querySelectorAll("#spage [data-cvsp]")) {
        const k = d.dataset.cvsp;
        const v = k === "grid" ? (cvGet("snapToGrid") ? 1 : 0) : k === "obj" ? (cvGet("snapToObjects") ? 1 : 0)
          : k === "zth" ? d.value : k === "locf" ? d.value : k === "zthreset" ? "" : d.dataset.val;
        t += " [cvsp=" + k + ":" + ctr(d) + "," + String(v).replace(/[\]|]/g, "") + "]";
      }
      if (spMenu && spMenu.isConnected) for (const it of spMenu.querySelectorAll(".cvsp-opt")) t += " [cvspopt=" + it.dataset.v + ":" + ctr(it) + "]";
    }
    return t;
  }
  /* ---- census ---- */
  const ctr = d => { const b = d.getBoundingClientRect(); return Math.round(b.left + b.width / 2) + "," + Math.round(b.top + b.height / 2); };
  /*#census-fn*/
  function tok() {
    if (typeof settingsOpen === "undefined" || !settingsOpen) return "";
    let t = "";
    const n = document.getElementById("snav");
    if (n) for (const d of n.querySelectorAll(".snavi[data-cp]")) t += " [cpn=" + d.dataset.pane + ":" + ctr(d) + "]";
    if (sPane === "community") {
      const s = host.state();
      t += " [cpp:" + (s.trusted ? "T" : "R") + "," + Object.keys(s.installed).length + "," + s.enabled.length + "]";
      const r = document.getElementById("cprestrict");
      if (r) t += " [cpr:" + ctr(r) + "," + (r.classList.contains("on") ? 1 : 0) + "]";
      const bb = document.getElementById("cpbrowse");
      if (bb) t += " [cpbb:" + ctr(bb) + "]";
      if (browsing && browser) t += browser.tok();
      const rv = document.querySelector("#cpallow .cpa-revoke");
      if (saList && rv) t += " [cpar:" + ctr(rv) + "]";
      if (saList && document.getElementById("cpallow")) t += " [cpa:" + saList.length + "," + saList.filter(g => g.status === "outdated").length + "," + saSeq + "]";
      for (const row of document.querySelectorAll("#spage .srow[data-plugin]")) {
        const id = row.dataset.plugin, tg = row.querySelector(".toggle"), g = row.querySelector(".cpgear");
        t += " [cpt=" + id + ":" + ctr(tg) + "," + (tg.classList.contains("on") ? 1 : 0) + "," +
             (s.loaded.includes(id) ? 1 : 0) + "," + (g ? ctr(g).split(",")[0] : 0) + "]";
      }
    } else if (sPane === "core") {   // #425: Options > Core plugins
      const vis = [];
      for (const tg of document.querySelectorAll("#spage .srow[data-core]:not([hidden]) .toggle[data-core]")) {
        const p = (host.app.internalPlugins.plugins || {})[tg.dataset.core];
        vis.push(tg.dataset.core);
        t += " [cpc=" + tg.dataset.core + ":" + ctr(tg) + "," + (tg.classList.contains("on") ? 1 : 0) + "," + (p && p._loaded ? 1 : 0) + "]";
        const cg = tg.parentNode && tg.parentNode.querySelector("[data-coregear]");
        if (cg) t += " [cpcg=" + tg.dataset.core + ":" + ctr(cg) + "]";   // the row's Options gear (issue #115)
      }
      const sb = document.getElementById("cpcsearch");
      if (sb) t += " [cpcs:" + ctr(sb) + "]";
      t += " [cpcl:" + vis.join("|") + "]";
    } else if (sPane === "core-excalidraw") {   // goal excal-core: [exset:net=<0|1>@x,y]
      const xs = document.querySelector("#spage .toggle[data-exset=net]");
      if (xs) t += " [exset:net=" + (xs.classList.contains("on") ? 1 : 0) + "@" + ctr(xs) + "]";
      t += exTok();   // goal excal-settings
    } else if (sPane === "core-bases") {   // goal bases-p2: [bsset:net=<0|1>,allowed=<0|1>@x,y]
      const bs = document.querySelector("#spage .toggle[data-bsset=net]"), bp = basesPlugin();
      if (bs) t += " [bsset:net=" + (bs.classList.contains("on") ? 1 : 0) + ",allowed=" + (bp && bp.net && bp.net.allowed ? 1 : 0) + "@" + ctr(bs) + "]";
    } else if (sPane === "core-templates") {   // goal tpl-ui: [tplsp=<ctl>:x,y,<value or on/off>]
      for (const d of document.querySelectorAll("#spage [data-tplsp]")) t += " [tplsp=" + d.dataset.tplsp + ":" + ctr(d) + "," + String(d.tagName === "INPUT" || d.tagName === "SELECT" ? d.value : d.classList.contains("toggle") ? (d.classList.contains("on") ? "on" : "off") : "").replace(/[\]|[]/g, "") + "]";
      // goal tpl-parity (PARITY 5.1): the painted row labels and section heads in order, the sub-page title, the credit line
      const cl = s => String(s || "").replace(/[\]|[;]/g, "_").slice(0, 60);
      t += " [tplsl:" + [...document.querySelectorAll("#spage .slabel, #spage .ssec, #spage .ostpl-subtitle")].map(e => (e.classList.contains("ssec") ? "#" : "") + cl(e.textContent)).join(";") + "]";
      const cr = document.querySelector("#spage .ostpl-credit"), om = document.querySelector("#spage .ostpl-omit .sdesc");
      t += " [tplsx:credit=" + cl(cr && cr.textContent) + "|omit=" + cl(om && om.textContent) + "|omitn=" + document.querySelectorAll("#spage .ostpl-omit.dis").length + "]";
    } else if (sPane === "core-calendar") {   // goal cal-core
      t += window.CAL ? CAL.settingsTok() : "";
    } else if (sPane === "core-file-recovery") {
      t += frTok();
    } else if (sPane === "core-daily-notes") {
      t += dailyTok();
    } else if (sPane === "core-canvas") {
      t += coreTok();
    } else if (String(sPane).startsWith("plg:") && setting.activeTab && setting.activeTab.containerEl.isConnected) {
      const ce = setting.activeTab.containerEl;
      t += " [ptab:" + setting.activeTab.id + "," + ce.querySelectorAll(".setting-item").length + "," + ce.querySelectorAll("*").length + "]";
    }
    return t;
  }

  /* kept for older callers: app.setting.openTabById */
  const openTab = id => setting.openTabById(id);

  const api = Object.freeze({ nav, show, tok, tabsChanged, close: () => { stopBrowsing(); closeSpMenu(); closeUi(); leaveCanvasPane(); }, openTab, openCanvasSettings, pane, mount, builtin, adoptBrowser });
  Object.defineProperty(window, "__osPluginSettings", { value: api, writable: false, configurable: false });
  Object.defineProperty(window, "openPluginSettingTab", { value: openTab, writable: false, configurable: false });
})();
