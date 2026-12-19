// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* #130: THE icon source for the graph card's glyphs and every settings cog in the app. The glyph geometry is
   Lucide's (lucide-icons/lucide, ISC — see THIRD-PARTY.md): settings, rotate-ccw, x, chevron-down. The class names
   are the public lucide-<name> / right-triangle hooks themes and plugins select on (observed in the vault-compatible
   app's DOM, no asset copied). One copy, loaded before every other script (index.html): the graph card (main.js
   GF_ICON), the vault bar's Settings gear (#sgear), the plugin API setIcon("settings"/"gear")
   (plugins/api-functions.js) and the canvas settings button (plugins/canvas-nav.js) all draw from here, so the
   Open-graph-settings cog can never again drift from the other cogs. #604 adds the Settings sidebar icons
   (SNAV_ICON at the end of this file). The table is frozen: a plugin running in the same page cannot swap a glyph. */
const SVG_ICON = Object.freeze({
  "lucide-settings": '<path d="M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915"/><circle cx="12" cy="12" r="3"/>',
  "lucide-rotate-ccw": '<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/>',
  "lucide-x": '<path d="M18 6 6 18"/><path d="m6 6 12 12"/>',
  "right-triangle": '<path d="m6 9 6 6 6-6"/>',   // Lucide chevron-down (expanded); CSS turns it -90deg when collapsed
  /* #604: the Settings sidebar glyphs (SNAV_ICON below), Lucide 1.66.0 geometry copied verbatim */
  "lucide-sliders-horizontal": '<path d="M10 5H3"/><path d="M12 19H3"/><path d="M14 3v4"/><path d="M16 17v4"/><path d="M21 12h-9"/><path d="M21 19h-5"/><path d="M21 5h-7"/><path d="M8 10v4"/><path d="M8 12H3"/>',
  "lucide-contrast": '<circle cx="12" cy="12" r="10"/><path d="M12 18a6 6 0 0 0 0-12v12z"/>',
  "lucide-panels-top-left": '<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M3 9h18"/><path d="M9 21V9"/>',
  "lucide-pencil-line": '<path d="M13 21h8"/><path d="m15 5 4 4"/><path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z"/>',
  "lucide-link": '<path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/>',
  "lucide-keyboard": '<path d="M10 8h.01"/><path d="M12 12h.01"/><path d="M14 8h.01"/><path d="M16 12h.01"/><path d="M18 8h.01"/><path d="M6 8h.01"/><path d="M7 16h10"/><path d="M8 12h.01"/><rect width="20" height="16" x="2" y="4" rx="2"/>',
  "lucide-key-round": '<path d="M2.586 17.414A2 2 0 0 0 2 18.828V21a1 1 0 0 0 1 1h3a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h1a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h.172a2 2 0 0 0 1.414-.586l.814-.814a6.5 6.5 0 1 0-4-4z"/><circle cx="16.5" cy="7.5" r=".5" fill="currentColor"/>',
  "lucide-package": '<path d="M11 21.73a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73z"/><path d="M12 22V12"/><polyline points="3.29 7 12 12 20.71 7"/><path d="m7.5 4.27 9 5.15"/>',
  "lucide-plug": '<path d="M12 22v-5"/><path d="M15 8V2"/><path d="M17 8a1 1 0 0 1 1 1v4a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V9a1 1 0 0 1 1-1z"/><path d="M9 8V2"/>',
  "lucide-shield-check": '<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="m9 12 2 2 4-4"/>',
  "lucide-calendar": '<path d="M8 2v3"/><path d="M16 2v3"/><rect x="3" y="3" width="18" height="18" rx="2"/><path d="M3 9h18"/>',
  "lucide-layout-dashboard": '<rect width="7" height="9" x="3" y="3" rx="1"/><rect width="7" height="5" x="14" y="3" rx="1"/><rect width="7" height="9" x="14" y="12" rx="1"/><rect width="7" height="5" x="3" y="16" rx="1"/>',
  "lucide-file-text": '<path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z"/><path d="M14 2v5a1 1 0 0 0 1 1h5"/><path d="M10 9H8"/><path d="M16 13H8"/><path d="M16 17H8"/>',
  "lucide-pen-tool": '<path d="m18 13-.654-4.736a4 4 0 00-2.756-3.266l-9.163-2.9a2 2 0 00-2.017.493l-.82.819a2 2 0 00-.492 2.017l2.9 9.163a4 4 0 003.266 2.756L13 18"/><path d="M18.648 12.352a1.205 1.205 0 011.704 0l1.296 1.296a1.205 1.205 0 010 1.704l-6.296 6.296a1.205 1.205 0 01-1.704 0l-1.296-1.296a1.205 1.205 0 010-1.704z"/><path d="m3 3 6.586 6.586"/><circle cx="11" cy="11" r="2"/>',
  "lucide-rotate-ccw-clock": '<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/><path d="M12 7v5l4 2"/>',
  "lucide-workflow": '<rect width="8" height="8" x="3" y="3" rx="2"/><path d="M7 11v4a2 2 0 0 0 2 2h4"/><rect width="8" height="8" x="13" y="13" rx="2"/>',
  "lucide-copy": '<rect width="14" height="14" x="8" y="8" rx="2" ry="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/>',   // goal tpl-ui: Settings > Templates
  "lucide-puzzle": '<path d="M15.39 4.39a1 1 0 0 0 1.68-.474 2.5 2.5 0 1 1 3.014 3.015 1 1 0 0 0-.474 1.68l1.683 1.682a2.414 2.414 0 0 1 0 3.414L19.61 15.39a1 1 0 0 1-1.68-.474 2.5 2.5 0 1 0-3.014 3.015 1 1 0 0 1 .474 1.68l-1.683 1.682a2.414 2.414 0 0 1-3.414 0L8.61 19.61a1 1 0 0 0-1.68.474 2.5 2.5 0 1 1-3.014-3.015 1 1 0 0 0 .474-1.68l-1.683-1.682a2.414 2.414 0 0 1 0-3.414L4.39 8.61a1 1 0 0 1 1.68.474 2.5 2.5 0 1 0 3.014-3.015 1 1 0 0 1-.474-1.68l1.683-1.682a2.414 2.414 0 0 1 3.414 0z"/>',
});
const svgIcon = id => '<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class="svg-icon ' + id + '">' + SVG_ICON[id] + '</svg>';
/* #604: the Settings sidebar icons. One glyph per nav entry, keyed by pane id; every Options entry and every
   core plugin that can open a pane (plugins/settings.js CORE_PANE) has its own, distinct one. A community
   plugin tab that set no SettingTab.icon gets SNAV_ICON_PLUGIN. Keys and values are this file's constants only:
   no pane id, plugin name or plugin string ever reaches the markup. */
const SNAV_ICON = Object.freeze({
  general: "lucide-sliders-horizontal",
  appearance: "lucide-contrast",
  interface: "lucide-panels-top-left",
  editor: "lucide-pencil-line",
  fileslinks: "lucide-link",
  hotkeys: "lucide-keyboard",
  keychain: "lucide-key-round",
  core: "lucide-package",
  community: "lucide-plug",
  security: "lucide-shield-check",
  "core-calendar": "lucide-calendar",
  "core-canvas": "lucide-layout-dashboard",
  "core-daily-notes": "lucide-file-text",
  "core-excalidraw": "lucide-pen-tool",
  "core-file-recovery": "lucide-rotate-ccw-clock",
  "core-templates": "lucide-copy",   // goal tpl-ui
  agent: "lucide-workflow",
});
const SNAV_ICON_PLUGIN = "lucide-puzzle";
/* the icon element of a nav entry: <span class="snavi-icon" aria-hidden="true"><svg class="svg-icon lucide-…"></span>.
   Built by parsing the static SVG_ICON markup as XML (image/svg+xml: no HTML parser, no script execution) and
   importing the node, so no HTML sink is involved. An id outside SVG_ICON yields an empty span. */
const SVG_PARSER = new DOMParser();
function svgIconEl(id) {
  const s = document.createElement("span");
  s.className = "snavi-icon"; s.setAttribute("aria-hidden", "true");
  if (!Object.prototype.hasOwnProperty.call(SVG_ICON, id)) return s;
  const doc = SVG_PARSER.parseFromString(svgIcon(id), "image/svg+xml");
  const root = doc.documentElement;
  if (root && root.namespaceURI === "http://www.w3.org/2000/svg" && root.localName === "svg") s.appendChild(document.importNode(root, true));
  return s;
}
const snavIconEl = pane => svgIconEl(Object.prototype.hasOwnProperty.call(SNAV_ICON, pane) ? SNAV_ICON[pane] : SNAV_ICON_PLUGIN);
