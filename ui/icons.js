// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* THE ICON SOURCE for the app. The glyph geometry is Lucide's
   (lucide-icons/lucide, ISC — see THIRD-PARTY.md), pinned to lucide-static 1.94.0.
   The class names are the public lucide-<name> hooks themes and plugins select on.

   ONE MENU COMPONENT: MENU_ICON maps a stable semantic row key to the exact Lucide
   glyph used by every menu surface; menuIcon() is the only renderer for a menu row.
   The SVG always carries os-lucide-icon, so the CSS gives every menu icon the same
   16 px box, 1.75 px stroke and alignment in legacy .ctxmenu rows, stock-shaped OMenu
   rows and plugin/canvas menus alike. svgIcon() remains the 24 px renderer for the
   graph/settings/plugin API glyphs that are not menu rows.

   TWO MORE TABLES live here, so the icon system stays in ONE place:
     MENU_DANGER — the trash rows. Every menu surface asks it, so a destructive
                   row is --text-error ink (text AND glyph) wherever it is drawn.
     SNAV_ICON   — the settings left nav (#604, unchanged by the menu sweep): pane id -> the
                   glyph of its entry, drawn by snavIconEl() at the end of this file. */
const SVG_ICON = Object.freeze({
  "lucide-settings": '<path d="M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915" /> <circle cx="12" cy="12" r="3" />',
  "lucide-rotate-ccw": '<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8" /> <path d="M3 3v5h5" />',
  "lucide-x": '<path d="M18 6 6 18" /> <path d="m6 6 12 12" />',
  "right-triangle": '<path d="m6 9 6 6 6-6" />',
  "lucide-square-pen": '<path d="M12 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7" /> <path d="M18.375 2.625a1 1 0 0 1 3 3l-9.013 9.014a2 2 0 0 1-.853.505l-2.873.84a.5.5 0 0 1-.62-.62l.84-2.873a2 2 0 0 1 .506-.852z" />',
  "lucide-folder-open": '<path d="m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2" />',
  "lucide-layout-dashboard": '<rect width="7" height="9" x="3" y="3" rx="1" /> <rect width="7" height="5" x="14" y="3" rx="1" /> <rect width="7" height="9" x="14" y="12" rx="1" /> <rect width="7" height="5" x="3" y="16" rx="1" />',
  "lucide-layout-list": '<rect width="7" height="7" x="3" y="3" rx="1" /> <rect width="7" height="7" x="3" y="14" rx="1" /> <path d="M14 4h7" /> <path d="M14 9h7" /> <path d="M14 15h7" /> <path d="M14 20h7" />',
  "lucide-tag": '<path d="M12.586 2.586A2 2 0 0 0 11.172 2H4a2 2 0 0 0-2 2v7.172a2 2 0 0 0 .586 1.414l8.704 8.704a2.426 2.426 0 0 0 3.42 0l6.58-6.58a2.426 2.426 0 0 0 0-3.42z" /> <circle cx="7.5" cy="7.5" r=".5" fill="currentColor" />',
  "lucide-file-plus": '<path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z" /> <path d="M14 2v5a1 1 0 0 0 1 1h5" /> <path d="M9 15h6" /> <path d="M12 18v-6" />',
  "lucide-separator-vertical": '<path d="M12 3v18" /> <path d="m16 16 4-4-4-4" /> <path d="m8 8-4 4 4 4" />',
  "lucide-bookmark": '<path d="M17 3a2 2 0 0 1 2 2v15a1 1 0 0 1-1.496.868l-4.512-2.578a2 2 0 0 0-1.984 0l-4.512 2.578A1 1 0 0 1 5 20V5a2 2 0 0 1 2-2z" />',
  "lucide-file-clock": '<path d="M14 2v5a1 1 0 0 0 1 1h5" /> <path d="M14.5 22H18a2 2 0 0 0 2-2V8a2.4 2.4 0 0 0-.706-1.706l-3.588-3.588A2.4 2.4 0 0 0 14 2H6a2 2 0 0 0-2 2v4.512" /> <path d="M7 15.5v1.7l1 .625" /> <circle cx="7" cy="17" r="5" />',
  "lucide-pen-line": '<path d="M13 21h8" /> <path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z" />',
  "lucide-trash": '<path d="M10 11v6" /> <path d="M14 11v6" /> <path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6" /> <path d="M3 6h18" /> <path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2" />',
  "lucide-book-open": '<path d="M12 5v16" /> <path d="M20.001 19A2 2 0 0 0 22 17V5a2 2 0 0 0-1.999-2L16 3.002A5 5 0 0 0 12 5a5 5 0 0 0-4-2H4a2 2 0 0 0-2 2v12a2 2 0 0 0 1.999 2H8a5 5 0 0 1 4 2 5 5 0 0 1 4-2z" />',
  "lucide-code-xml": '<path d="m18 16 4-4-4-4" /> <path d="m6 8-4 4 4 4" /> <path d="m14.5 4-5 16" />',
  "lucide-separator-horizontal": '<path d="m16 16-4 4-4-4" /> <path d="M3 12h18" /> <path d="m8 8 4-4 4 4" />',
  "lucide-folder-tree": '<path d="M20 10a1 1 0 0 0 1-1V6a1 1 0 0 0-1-1h-2.5a1 1 0 0 1-.8-.4l-.9-1.2A1 1 0 0 0 15 3h-2a1 1 0 0 0-1 1v5a1 1 0 0 0 1 1Z" /> <path d="M20 21a1 1 0 0 0 1-1v-3a1 1 0 0 0-1-1h-2.9a1 1 0 0 1-.88-.55l-.42-.85a1 1 0 0 0-.92-.6H13a1 1 0 0 0-1 1v5a1 1 0 0 0 1 1Z" /> <path d="M3 5a2 2 0 0 0 2 2h3" /> <path d="M3 3v13a2 2 0 0 0 2 2h3" />',
  "lucide-link": '<path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/>',
  "lucide-git-merge": '<circle cx="18" cy="18" r="3" /> <circle cx="6" cy="6" r="3" /> <path d="M6 21V9a9 9 0 0 0 9 9" />',
  "lucide-circle-plus": '<circle cx="12" cy="12" r="10" /> <path d="M8 12h8" /> <path d="M12 8v8" />',
  "lucide-file-down": '<path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z" /> <path d="M14 2v5a1 1 0 0 0 1 1h5" /> <path d="M12 18v-6" /> <path d="m9 15 3 3 3-3" />',
  "lucide-file-search": '<path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z" /> <path d="M14 2v5a1 1 0 0 0 1 1h5" /> <circle cx="11.5" cy="14.5" r="2.5" /> <path d="M13.3 16.3 15 18" />',
  "lucide-clipboard": '<rect width="8" height="4" x="8" y="2" rx="1" ry="1" /> <path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2" />',
  "lucide-link-interlocked": '<path d="M10 13a5 5 0 0 0 7.54.54l2-2a5 5 0 0 0-7.07-7.07l-.72.71" /> <path d="M14 11a5 5 0 0 0-7.54-.54l-2 2a5 5 0 0 0 7.07 7.07l.71-.71" />',
  "lucide-tags": '<path d="M13.172 2a2 2 0 0 1 1.414.586l6.71 6.71a2.4 2.4 0 0 1 0 3.408l-4.592 4.592a2.4 2.4 0 0 1-3.408 0l-6.71-6.71A2 2 0 0 1 6 9.172V3a1 1 0 0 1 1-1z" /> <path d="M2 7v6.172a2 2 0 0 0 .586 1.414l6.71 6.71a2.4 2.4 0 0 0 3.191.193" /> <circle cx="10.5" cy="6.5" r=".5" fill="currentColor" />',
  "lucide-external-link": '<path d="M15 3h6v6" /> <path d="M10 14 21 3" /> <path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6" />',
  "lucide-paintbrush": '<path d="m14.622 17.897-10.68-2.913" /> <path d="M18.376 2.622a1 1 0 1 1 3.002 3.002L17.36 9.643a.5.5 0 0 0 0 .707l.944.944a2.41 2.41 0 0 1 0 3.408l-.944.944a.5.5 0 0 1-.707 0L8.354 7.348a.5.5 0 0 1 0-.707l.944-.944a2.41 2.41 0 0 1 3.408 0l.944.944a.5.5 0 0 0 .707 0z" /> <path d="M9 8c-1.804 2.71-3.97 3.46-6.583 3.948a.507.507 0 0 0-.302.819l7.32 8.883a1 1 0 0 0 1.185.204C12.735 20.405 16 16.792 16 15" />',
  "lucide-bold": '<path d="M6 12h9a4 4 0 0 1 0 8H7a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1h7a4 4 0 0 1 0 8" />',
  "lucide-italic": '<line x1="19" x2="10" y1="4" y2="4" /> <line x1="14" x2="5" y1="20" y2="20" /> <line x1="15" x2="9" y1="4" y2="20" />',
  "lucide-strikethrough": '<path d="M16 4H9a3 3 0 0 0-2.83 4" /> <path d="M14 12a4 4 0 0 1 0 8H6" /> <line x1="4" x2="20" y1="12" y2="12" />',
  "lucide-highlighter": '<path d="m9 11-6 6v3h9l3-3" /> <path d="m22 12-4.6 4.6a2 2 0 0 1-2.8 0l-5.2-5.2a2 2 0 0 1 0-2.8L14 4" />',
  "lucide-sigma": '<path d="M18 7V5a1 1 0 0 0-1-1H6.5a.5.5 0 0 0-.4.8l4.5 6a2 2 0 0 1 0 2.4l-4.5 6a.5.5 0 0 0 .4.8H17a1 1 0 0 0 1-1v-2" />',
  "lucide-percent": '<line x1="19" x2="5" y1="5" y2="19" /> <circle cx="6.5" cy="6.5" r="2.5" /> <circle cx="17.5" cy="17.5" r="2.5" />',
  "lucide-eraser": '<path d="M21 21H8a2 2 0 0 1-1.42-.587l-3.994-3.999a2 2 0 0 1 0-2.828l10-10a2 2 0 0 1 2.829 0l5.999 6a2 2 0 0 1 0 2.828L12.834 21" /> <path d="m5.082 11.09 8.828 8.828" />',
  "lucide-list": '<path d="M3 5h.01" /> <path d="M3 12h.01" /> <path d="M3 19h.01" /> <path d="M8 5h13" /> <path d="M8 12h13" /> <path d="M8 19h13" />',
  "lucide-list-ordered": '<path d="M11 5h10" /> <path d="M11 12h10" /> <path d="M11 19h10" /> <path d="M4 4h1v5" /> <path d="M4 9h2" /> <path d="M6.5 20H3.4c0-1 2.6-1.925 2.6-3.5a1.5 1.5 0 0 0-2.6-1.02" />',
  "lucide-square-check-big": '<path d="M21 10.656V19a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h12.344" /> <path d="m9 11 3 3L22 4" />',
  "lucide-heading-1": '<path d="M4 12h8" /> <path d="M4 18V6" /> <path d="M12 18V6" /> <path d="m17 12 3-2v8" />',
  "lucide-heading-2": '<path d="M4 12h8" /> <path d="M4 18V6" /> <path d="M12 18V6" /> <path d="M21 18h-4c0-4 4-3 4-6 0-1.5-2-2.5-4-1" />',
  "lucide-heading-3": '<path d="M4 12h8" /> <path d="M4 18V6" /> <path d="M12 18V6" /> <path d="M17.5 10.5c1.7-1 3.5 0 3.5 1.5a2 2 0 0 1-2 2" /> <path d="M17 17.5c2 1.5 4 .3 4-1.5a2 2 0 0 0-2-2" />',
  "lucide-heading-4": '<path d="M12 18V6" /> <path d="M17 10v3a1 1 0 0 0 1 1h3" /> <path d="M21 10v8" /> <path d="M4 12h8" /> <path d="M4 18V6" />',
  "lucide-heading-5": '<path d="M4 12h8" /> <path d="M4 18V6" /> <path d="M12 18V6" /> <path d="M17 13v-3h4" /> <path d="M17 17.7c.4.2.8.3 1.3.3 1.5 0 2.7-1.1 2.7-2.5S19.8 13 18.3 13H17" />',
  "lucide-heading-6": '<path d="M4 12h8" /> <path d="M4 18V6" /> <path d="M12 18V6" /> <circle cx="19" cy="16" r="2" /> <path d="M20 10c-2 2-3 3.5-3 6" />',
  "lucide-text-align-start": '<path d="M21 5H3" /> <path d="M15 12H3" /> <path d="M17 19H3" />',
  "lucide-quote": '<path d="M16 3a2 2 0 0 0-2 2v6a2 2 0 0 0 2 2 1 1 0 0 1 1 1v1a2 2 0 0 1-2 2 1 1 0 0 0-1 1v2a1 1 0 0 0 1 1 6 6 0 0 0 6-6V5a2 2 0 0 0-2-2z" /> <path d="M5 3a2 2 0 0 0-2 2v6a2 2 0 0 0 2 2 1 1 0 0 1 1 1v1a2 2 0 0 1-2 2 1 1 0 0 0-1 1v2a1 1 0 0 0 1 1 6 6 0 0 0 6-6V5a2 2 0 0 0-2-2z" />',
  "lucide-file-pen-line": '<path d="M14.364 13.634a2 2 0 0 0-.506.854l-.837 2.87a.5.5 0 0 0 .62.62l2.87-.837a2 2 0 0 0 .854-.506l4.013-4.009a1 1 0 0 0-3.004-3.004z" /> <path d="M14.487 7.858A1 1 0 0 1 14 7V2" /> <path d="M20 19.645V20a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l2.516 2.516" /> <path d="M8 18h1" />',
  "lucide-table": '<path d="M12 3v18" /> <rect width="18" height="18" x="3" y="3" rx="2" /> <path d="M3 9h18" /> <path d="M3 15h18" />',
  "lucide-minus": '<path d="M5 12h14" />',
  "lucide-code": '<path d="m16 18 6-6-6-6" /> <path d="m8 6-6 6 6 6" />',
  "lucide-square-sigma": '<rect x="3" y="3" width="18" height="18" rx="2" /> <path d="M15 9a1 1 0 0 0-.999-1H9.499a.5.5 0 0 0-.416.777l1.774 2.67a1 1 0 0 1 0 1.107l-1.774 2.67a.5.5 0 0 0 .416.776h4.602a.9.9 0 0 0 .9-.9" />',
  "lucide-clipboard-type": '<rect width="8" height="4" x="8" y="2" rx="1" ry="1" /> <path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2" /> <path d="M9 12v-1h6v1" /> <path d="M11 17h2" /> <path d="M12 11v6" />',
  "lucide-square-dashed": '<path d="M5 3a2 2 0 0 0-2 2" /> <path d="M19 3a2 2 0 0 1 2 2" /> <path d="M21 19a2 2 0 0 1-2 2" /> <path d="M5 21a2 2 0 0 1-2-2" /> <path d="M9 3h1" /> <path d="M9 21h1" /> <path d="M14 3h1" /> <path d="M14 21h1" /> <path d="M3 9v1" /> <path d="M21 9v1" /> <path d="M3 14v1" /> <path d="M21 14v1" />',
  "lucide-image": '<rect width="18" height="18" x="3" y="3" rx="2" ry="2" /> <circle cx="9" cy="9" r="2" /> <path d="m21 15-3.086-3.086a2 2 0 0 0-2.828 0L6 21" />',
  "lucide-group": '<path d="M3 7V5c0-1.1.9-2 2-2h2" /> <path d="M17 3h2c1.1 0 2 .9 2 2v2" /> <path d="M21 17v2c0 1.1-.9 2-2 2h-2" /> <path d="M7 21H5c-1.1 0-2-.9-2-2v-2" /> <rect width="7" height="5" x="7" y="7" rx="1" /> <rect width="7" height="5" x="10" y="12" rx="1" />',
  "lucide-grid-3x3": '<rect width="18" height="18" x="3" y="3" rx="2" /> <path d="M3 9h18" /> <path d="M3 15h18" /> <path d="M9 3v18" /> <path d="M15 3v18" />',
  "lucide-scan": '<path d="M3 7V5a2 2 0 0 1 2-2h2" /> <path d="M17 3h2a2 2 0 0 1 2 2v2" /> <path d="M21 17v2a2 2 0 0 1-2 2h-2" /> <path d="M7 21H5a2 2 0 0 1-2-2v-2" />',
  "lucide-lock": '<rect width="18" height="11" x="3" y="11" rx="2" ry="2" /> <path d="M7 11V7a5 5 0 0 1 10 0v4" />',
  "lucide-scan-search": '<path d="M3 7V5a2 2 0 0 1 2-2h2" /> <path d="M17 3h2a2 2 0 0 1 2 2v2" /> <path d="M21 17v2a2 2 0 0 1-2 2h-2" /> <path d="M7 21H5a2 2 0 0 1-2-2v-2" /> <circle cx="12" cy="12" r="3" /> <path d="m16 16-1.9-1.9" />',
  "lucide-pencil": '<path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z" /> <path d="m15 5 4 4" />',
  "lucide-arrow-left-right": '<path d="M8 3 4 7l4 4" /> <path d="M4 7h16" /> <path d="m16 21 4-4-4-4" /> <path d="M20 17H4" />',
  "lucide-text": '<path d="M21 5H3" /> <path d="M15 12H3" /> <path d="M17 19H3" />',
  "lucide-app-window": '<rect x="2" y="4" width="20" height="16" rx="2" /> <path d="M14 4v4" /> <path d="M18 4v4" /> <path d="M2 8h20" />',
  "lucide-scissors": '<circle cx="6" cy="6" r="3" /> <path d="M8.12 8.12 12 12" /> <path d="M20 4 8.12 15.88" /> <circle cx="6" cy="18" r="3" /> <path d="M14.8 14.8 20 20" />',
  "lucide-rotate-cw": '<path d="M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8" /> <path d="M21 3v5h-5" />',
  "lucide-text-cursor-input": '<path d="M12 20h-1a2 2 0 0 1-2-2 2 2 0 0 1-2 2H6" /> <path d="M13 8h7a2 2 0 0 1 2 2v4a2 2 0 0 1-2 2h-7" /> <path d="M5 16H4a2 2 0 0 1-2-2v-4a2 2 0 0 1 2-2h1" /> <path d="M6 4h1a2 2 0 0 1 2 2 2 2 0 0 1 2-2h1" /> <path d="M9 6v12" />',
  "lucide-file": '<path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z" /> <path d="M14 2v5a1 1 0 0 0 1 1h5" />',
  "lucide-check": '<path d="M20 6 9 17l-5-5" />',
  "lucide-chevron-right": '<path d="m9 18 6-6-6-6" />',
  "lucide-folder-plus": '<path d="M12 10v6" /> <path d="M9 13h6" /> <path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z" />',
  "lucide-hash": '<line x1="4" x2="20" y1="9" y2="9" /> <line x1="4" x2="20" y1="15" y2="15" /> <line x1="10" x2="8" y1="3" y2="21" /> <line x1="16" x2="14" y1="3" y2="21" />',
  "lucide-square-check": '<rect width="18" height="18" x="3" y="3" rx="2" /> <path d="m16 9-5.5 5.5L8 12" />',
  "lucide-calendar": '<path d="M8 2v3" /> <path d="M16 2v3" /> <rect x="3" y="3" width="18" height="18" rx="2" /> <path d="M3 9h18" />',
  "lucide-calendar-clock": '<path d="M16 2v3" /> <path d="M17 15.5v1.7l1 .625" /> <path d="M21 8.936V5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h3.935" /> <path d="M3 9h9.873" /> <path d="M8 2v3" /> <circle cx="17" cy="17" r="5" />',
  "lucide-corner-down-right": '<path d="m15 10 5 5-5 5" /> <path d="M4 4v7a4 4 0 0 0 4 4h12" />',
  "lucide-rows-3": '<rect width="18" height="18" x="3" y="3" rx="2" /> <path d="M21 9H3" /> <path d="M21 15H3" />',
  "lucide-columns-3": '<rect width="18" height="18" x="3" y="3" rx="2" /> <path d="M9 3v18" /> <path d="M15 3v18" />',
  "lucide-arrow-up": '<path d="m5 12 7-7 7 7" /> <path d="M12 19V5" />',
  "lucide-arrow-down": '<path d="M12 5v14" /> <path d="m19 12-7 7-7-7" />',
  "lucide-arrow-left": '<path d="m12 19-7-7 7-7" /> <path d="M19 12H5" />',
  "lucide-arrow-right": '<path d="M5 12h14" /> <path d="m12 5 7 7-7 7" />',
  "lucide-copy": '<rect width="14" height="14" x="8" y="8" rx="2" ry="2" /> <path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2" />',
  "lucide-text-align-center": '<path d="M21 5H3" /> <path d="M17 12H7" /> <path d="M19 19H5" />',
  "lucide-text-align-end": '<path d="M21 5H3" /> <path d="M21 12H9" /> <path d="M21 19H7" />',
  "lucide-arrow-down-a-z": '<path d="m3 16 4 4 4-4" /> <path d="M7 20V4" /> <path d="M20 8h-5" /> <path d="M15 10V6.5a2.5 2.5 0 0 1 5 0V10" /> <path d="M15 14h5l-5 6h5" />',
  "lucide-align-start-vertical": '<rect width="9" height="6" x="6" y="14" rx="2" /> <rect width="16" height="6" x="6" y="4" rx="2" /> <path d="M2 2v20" />',
  "lucide-align-center-vertical": '<path d="M12 2v20" /> <path d="M8 10H4a2 2 0 0 1-2-2V6c0-1.1.9-2 2-2h4" /> <path d="M16 10h4a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2h-4" /> <path d="M8 20H7a2 2 0 0 1-2-2v-2c0-1.1.9-2 2-2h1" /> <path d="M16 14h1a2 2 0 0 1 2 2v2a2 2 0 0 1-2 2h-1" />',
  "lucide-align-end-vertical": '<rect width="16" height="6" x="2" y="4" rx="2" /> <rect width="9" height="6" x="9" y="14" rx="2" /> <path d="M22 22V2" />',
  "lucide-align-start-horizontal": '<rect width="6" height="16" x="4" y="6" rx="2" /> <rect width="6" height="9" x="14" y="6" rx="2" /> <path d="M22 2H2" />',
  "lucide-align-center-horizontal": '<path d="M2 12h20" /> <path d="M10 16v4a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2v-4" /> <path d="M10 8V4a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v4" /> <path d="M20 16v1a2 2 0 0 1-2 2h-2a2 2 0 0 1-2-2v-1" /> <path d="M14 8V7c0-1.1.9-2 2-2h2a2 2 0 0 1 2 2v1" />',
  "lucide-align-end-horizontal": '<rect width="6" height="16" x="4" y="2" rx="2" /> <rect width="6" height="9" x="14" y="9" rx="2" /> <path d="M22 22H2" />',
  "lucide-align-horizontal-space-between": '<rect width="6" height="14" x="3" y="5" rx="2" /> <rect width="6" height="10" x="15" y="7" rx="2" /> <path d="M3 2v20" /> <path d="M21 2v20" />',
  "lucide-align-vertical-space-between": '<rect width="14" height="6" x="5" y="15" rx="2" /> <rect width="10" height="6" x="7" y="3" rx="2" /> <path d="M2 21h20" /> <path d="M2 3h20" />',
  "lucide-columns-2": '<rect width="18" height="18" x="3" y="3" rx="2" /> <path d="M12 3v18" />',
  "lucide-rows-2": '<rect width="18" height="18" x="3" y="3" rx="2" /> <path d="M3 12h18" />',
  "lucide-grid-2x2": '<path d="M12 3v18" /> <path d="M3 12h18" /> <rect x="3" y="3" width="18" height="18" rx="2" />',
  "lucide-stretch-horizontal": '<rect width="20" height="6" x="2" y="4" rx="2" /> <rect width="20" height="6" x="2" y="14" rx="2" />',
  "lucide-stretch-vertical": '<rect width="6" height="20" x="4" y="2" rx="2" /> <rect width="6" height="20" x="14" y="2" rx="2" />',
  "lucide-arrow-down-z-a": '<path d="m3 16 4 4 4-4" /> <path d="M7 4v16" /> <path d="M15 4h5l-5 6h5" /> <path d="M15 20v-3.5a2.5 2.5 0 0 1 5 0V20" /> <path d="M20 18h-5" />',
  "lucide-unlink": '<path d="m11 6 1.5-1.5a5 5 0 0 1 8.415 3.51A5 5 0 0 1 19.5 11.5L18 13" /> <path d="m13 18-1.5 1.5a5 5 0 0 1-8.415-3.51A5 5 0 0 1 4.5 12.5L6 11" /> <path d="M17 20v2" /> <path d="M2 7h2" /> <path d="M20 17h2" /> <path d="M7 2v2" />',
  "lucide-pin": '<path d="M12 17v5" /> <path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z" />',
  "lucide-search": '<path d="m21 21-4.34-4.34" /> <circle cx="11" cy="11" r="8" />',
  "lucide-sticky-note": '<path d="M21 9a2.4 2.4 0 0 0-.706-1.706l-3.588-3.588A2.4 2.4 0 0 0 15 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2z" /> <path d="M15 3v5a1 1 0 0 0 1 1h5" />',
  "lucide-file-text": '<path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z" /> <path d="M14 2v5a1 1 0 0 0 1 1h5" /> <path d="M10 9H8" /> <path d="M16 13H8" /> <path d="M16 17H8" />',
  "lucide-file-image": '<path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z" /> <path d="M14 2v5a1 1 0 0 0 1 1h5" /> <circle cx="10" cy="12" r="2" /> <path d="m20 17-1.296-1.296a2.41 2.41 0 0 0-3.408 0L9 22" />',
  "lucide-pilcrow": '<path d="M13 4v16" /> <path d="M17 4v16" /> <path d="M19 4H9.5a4.5 4.5 0 0 0 0 9H13" />',
  "lucide-list-plus": '<path d="M16 5H3" /> <path d="M11 12H3" /> <path d="M16 19H3" /> <path d="M18 9v6" /> <path d="M21 12h-6" />',
  "lucide-picture-in-picture-2": '<path d="M21 9V6a2 2 0 0 0-2-2H4a2 2 0 0 0-2 2v10c0 1.1.9 2 2 2h4" /> <rect width="10" height="7" x="12" y="13" rx="2" />',
  "lucide-puzzle": '<path d="M15.39 4.39a1 1 0 0 0 1.68-.474 2.5 2.5 0 1 1 3.014 3.015 1 1 0 0 0-.474 1.68l1.683 1.682a2.414 2.414 0 0 1 0 3.414L19.61 15.39a1 1 0 0 1-1.68-.474 2.5 2.5 0 1 0-3.014 3.015 1 1 0 0 1 .474 1.68l-1.683 1.682a2.414 2.414 0 0 1-3.414 0L8.61 19.61a1 1 0 0 0-1.68.474 2.5 2.5 0 1 1-3.014-3.015 1 1 0 0 0 .474-1.68l-1.683-1.682a2.414 2.414 0 0 1 0-3.414L4.39 8.61a1 1 0 0 1 1.68.474 2.5 2.5 0 1 0 3.014-3.015 1 1 0 0 1-.474-1.68l1.683-1.682a2.414 2.414 0 0 1 3.414 0z"/>',
  "lucide-sliders-horizontal": '<path d="M10 5H3"/><path d="M12 19H3"/><path d="M14 3v4"/><path d="M16 17v4"/><path d="M21 12h-9"/><path d="M21 19h-5"/><path d="M21 5h-7"/><path d="M8 10v4"/><path d="M8 12H3"/>',
  "lucide-contrast": '<circle cx="12" cy="12" r="10"/><path d="M12 18a6 6 0 0 0 0-12v12z"/>',
  "lucide-panels-top-left": '<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M3 9h18"/><path d="M9 21V9"/>',
  "lucide-pencil-line": '<path d="M13 21h8"/><path d="m15 5 4 4"/><path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z"/>',
  "lucide-keyboard": '<path d="M10 8h.01"/><path d="M12 12h.01"/><path d="M14 8h.01"/><path d="M16 12h.01"/><path d="M18 8h.01"/><path d="M6 8h.01"/><path d="M7 16h10"/><path d="M8 12h.01"/><rect width="20" height="16" x="2" y="4" rx="2"/>',
  "lucide-key-round": '<path d="M2.586 17.414A2 2 0 0 0 2 18.828V21a1 1 0 0 0 1 1h3a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h1a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h.172a2 2 0 0 0 1.414-.586l.814-.814a6.5 6.5 0 1 0-4-4z"/><circle cx="16.5" cy="7.5" r=".5" fill="currentColor"/>',
  "lucide-package": '<path d="M11 21.73a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73z"/><path d="M12 22V12"/><polyline points="3.29 7 12 12 20.71 7"/><path d="m7.5 4.27 9 5.15"/>',
  "lucide-plug": '<path d="M12 22v-5"/><path d="M15 8V2"/><path d="M17 8a1 1 0 0 1 1 1v4a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V9a1 1 0 0 1 1-1z"/><path d="M9 8V2"/>',
  "lucide-shield-check": '<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="m9 12 2 2 4-4"/>',
  "lucide-pen-tool": '<path d="m18 13-.654-4.736a4 4 0 00-2.756-3.266l-9.163-2.9a2 2 0 00-2.017.493l-.82.819a2 2 0 00-.492 2.017l2.9 9.163a4 4 0 003.266 2.756L13 18"/><path d="M18.648 12.352a1.205 1.205 0 011.704 0l1.296 1.296a1.205 1.205 0 010 1.704l-6.296 6.296a1.205 1.205 0 01-1.704 0l-1.296-1.296a1.205 1.205 0 010-1.704z"/><path d="m3 3 6.586 6.586"/><circle cx="11" cy="11" r="2"/>',
  "lucide-rotate-ccw-clock": '<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/><path d="M12 7v5l4 2"/>',
  "lucide-workflow": '<rect width="8" height="8" x="3" y="3" rx="2"/><path d="M7 11v4a2 2 0 0 0 2 2h4"/><rect width="8" height="8" x="13" y="13" rx="2"/>',
  /* goal pr619-2 all-menus: the stock-observed names (black-box census 1.13.7, svg class) — geometry from lucide-static 1.94.0 icons/<name>.svg */
  "lucide-trash-2": '<path d="M10 11v6" /> <path d="M14 11v6" /> <path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6" /> <path d="M3 6h18" /> <path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2" />',
  "lucide-files": '<path d="M15 2h-4a2 2 0 0 0-2 2v11a2 2 0 0 0 2 2h8a2 2 0 0 0 2-2V8" /> <path d="M16.706 2.706A2.4 2.4 0 0 0 15 2v5a1 1 0 0 0 1 1h5a2.4 2.4 0 0 0-.706-1.706z" /> <path d="M5 7a2 2 0 0 0-2 2v11a2 2 0 0 0 2 2h8a2 2 0 0 0 1.732-1" />',
  "lucide-clipboard-check": '<rect width="8" height="4" x="8" y="2" rx="1" ry="1" /> <path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2" /> <path d="m9 14 2 2 4-4" />',
  "lucide-edit": '<path d="M12 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7" /> <path d="M18.375 2.625a1 1 0 0 1 3 3l-9.013 9.014a2 2 0 0 1-.853.505l-2.873.84a.5.5 0 0 1-.62-.62l.84-2.873a2 2 0 0 1 .506-.852z" />',
  "lucide-edit-3": '<path d="M13 21h8" /> <path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z" />',
  "lucide-code-2": '<path d="m18 16 4-4-4-4" /> <path d="m6 8-4 4 4 4" /> <path d="m14.5 4-5 16" />',
  "lucide-plus-circle": '<circle cx="12" cy="12" r="10" /> <path d="M8 12h8" /> <path d="M12 8v8" />',
  "lucide-grid": '<rect width="18" height="18" x="3" y="3" rx="2" /> <path d="M3 9h18" /> <path d="M3 15h18" /> <path d="M9 3v18" /> <path d="M15 3v18" />',
  "lucide-box-select": '<path d="M5 3a2 2 0 0 0-2 2" /> <path d="M19 3a2 2 0 0 1 2 2" /> <path d="M21 19a2 2 0 0 1-2 2" /> <path d="M5 21a2 2 0 0 1-2-2" /> <path d="M9 3h1" /> <path d="M9 21h1" /> <path d="M14 3h1" /> <path d="M14 21h1" /> <path d="M3 9v1" /> <path d="M21 9v1" /> <path d="M3 14v1" /> <path d="M21 14v1" />',
  "lucide-history": '<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8" /> <path d="M3 3v5h5" /> <path d="M12 7v5l4 2" />',
  "lucide-arrow-up-right": '<path d="M7 7h10v10" /> <path d="M7 17 17 7" />',
  "lucide-globe-2": '<path d="M21.54 15H17a2 2 0 0 0-2 2v4.54" /> <path d="M7 3.34V5a3 3 0 0 0 3 3 2 2 0 0 1 2 2c0 1.1.9 2 2 2a2 2 0 0 0 2-2c0-1.1.9-2 2-2h3.17" /> <path d="M11 21.95V18a2 2 0 0 0-2-2 2 2 0 0 1-2-2v-1a2 2 0 0 0-2-2H2.05" /> <circle cx="12" cy="12" r="10" />',
  "lucide-file-input": '<path d="M14 2v5a1 1 0 0 0 1 1h5" /> <path d="M4 11V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.706.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2v-1" /> <path d="M4 15h8" /> <path d="m9 18 3-3-3-3" />',
  "lucide-picture-in-picture": '<path d="M2 10h6V4" /> <path d="m2 4 6 6" /> <path d="M21 10V7a2 2 0 0 0-2-2h-7" /> <path d="M3 14v2a2 2 0 0 0 2 2h3" /> <rect x="12" y="14" width="10" height="7" rx="1" />',
  "lucide-image-minus": '<path d="M21 9v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h7" /> <line x1="16" x2="22" y1="5" y2="5" /> <circle cx="9" cy="9" r="2" /> <path d="m21 15-3.086-3.086a2 2 0 0 0-2.828 0L6 21" />',
  "lucide-folder-search": '<path d="M10.7 20H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H20a2 2 0 0 1 2 2v4.1" /> <path d="m21 21-1.9-1.9" /> <circle cx="17" cy="17" r="3" />',
});

const MENU_ICON = Object.freeze({
  newNote: "edit",
  newFolder: "folder-open",
  newCanvas: "layout-dashboard",
  newBase: "layout-list",
  tag: "tag",
  tags: "tags",
  properties: "tags",
  addAnnotation: "sticky-note",
  openInNewTab: "file-plus",
  openToRight: "separator-vertical",
  bookmark: "bookmark",
  fileVersionHistory: "history",
  rename: "edit-3",
  delete: "trash-2",
  readingView: "book-open",
  sourceMode: "code-2",
  splitRight: "separator-vertical",
  splitDown: "separator-horizontal",
  moveFileTo: "folder-tree",
  backlinksInDocument: "link",
  mergeFile: "git-merge",
  addFileProperty: "plus-circle",
  exportPdf: "file-down",
  find: "file-search",
  replace: "file-search",
  findAndReplace: "file-search",
  copyPath: "clipboard",
  copyUrl: "link",
  openLinkedView: "link",
  revealFileInNavigation: "folder-open",
  addLink: "link",
  addExternalLink: "external-link",
  format: "paintbrush",
  paragraph: "pilcrow",
  insert: "list-plus",
  bold: "bold",
  italic: "italic",
  strikethrough: "strikethrough",
  highlight: "highlighter",
  code: "code-xml",
  math: "sigma",
  comment: "percent",
  clearFormatting: "eraser",
  bulletList: "list",
  numberedList: "list-ordered",
  taskList: "square-check-big",
  heading1: "heading-1",
  heading2: "heading-2",
  heading3: "heading-3",
  heading4: "heading-4",
  heading5: "heading-5",
  heading6: "heading-6",
  bodyText: "text-align-start",
  quote: "quote",
  footnote: "file-pen-line",
  table: "table",
  callout: "quote",
  horizontalRule: "minus",
  codeBlock: "code",
  mathBlock: "square-sigma",
  pasteAsPlainText: "clipboard-type",
  selectAll: "box-select",
  canvasAddCard: "sticky-note",
  canvasAddNote: "file-text",
  canvasAddMedia: "file-image",
  canvasAddWebPage: "external-link",
  canvasCreateGroup: "group",
  canvasMoreSettings: "settings",
  canvasAlignLeft: "align-start-vertical",
  canvasAlignCentre: "align-center-vertical",
  canvasAlignRight: "align-end-vertical",
  canvasAlignTop: "align-start-horizontal",
  canvasAlignMiddle: "align-center-horizontal",
  canvasAlignBottom: "align-end-horizontal",
  canvasDistributeHorizontal: "align-horizontal-space-between",
  canvasDistributeVertical: "align-vertical-space-between",
  canvasArrangeRow: "columns-2",
  canvasArrangeColumn: "rows-2",
  canvasArrangeGrid: "grid-2x2",
  canvasJustifyHorizontal: "stretch-horizontal",
  canvasJustifyVertical: "stretch-vertical",
  undo: "rotate-ccw",
  paste: "clipboard-check",
  snapGrid: "grid",
  snapObjects: "scan",
  readOnly: "lock",
  zoomSelection: "scan-search",
  edit: "edit",
  convertFile: "file-input",
  remove: "trash-2",
  swapFile: "arrow-left-right",
  narrowHeading: "heading-1",
  narrowBlock: "text",
  openNewWindow: "picture-in-picture-2",
  copy: "copy",
  changeUrl: "link-interlocked",
  openExternalLink: "external-link",
  reload: "rotate-cw",
  editLabel: "edit",
  followConnection: "corner-down-right",
  background: "image",
  file: "file",
  check: "check",
  submenu: "chevron-right",
  cut: "scissors",
  newGroup: "folder-plus",
  makeCopy: "files",
  moveFolderTo: "folder-tree",
  copyPaths: "clipboard",
  showInSystemExplorer: "arrow-up-right",
  openInDefaultApp: "arrow-up-right",
  removeBookmark: "bookmark",
  propText: "text",
  propList: "list",
  propNumber: "hash",
  propCheckbox: "square-check",
  propDate: "calendar",
  propDateTime: "calendar-clock",
  propTags: "tags",
  propAliases: "corner-down-right",
  tableRow: "rows-3",
  tableColumn: "columns-3",
  moveUp: "arrow-up",
  moveDown: "arrow-down",
  moveLeft: "arrow-left",
  moveRight: "arrow-right",
  duplicate: "copy",
  close: "x",
  pin: "pin",
  unpin: "pin",
  unlink: "unlink",
  link: "link",
  resetSize: "rotate-ccw",
  openLinkInDefaultBrowser: "globe-2",
  searchFor: "search",
  extractSelection: "square-pen",
  tableAddRow: "circle-plus",
  tableAddColumn: "circle-plus",
  alignLeft: "text-align-start",
  alignCenter: "text-align-center",
  alignRight: "text-align-end",
  sortAsc: "arrow-down-a-z",
  sortDesc: "arrow-down-z-a",
  search: "search",
  /* goal pr619-merge: the Templater folder row (#620) wears the glyph of develop's Settings > Templates entry */
  newNoteFromTemplate: "copy",
  /* goal pr619-2 all-menus: rows whose stock glyph differs from the key they shared (census 1.13.7, svg class) */
  editLink: "text-cursor-input",
  moveToNewWindow: "picture-in-picture",
  removeImage: "image-minus",
  searchInFolder: "folder-search",
});

const svgIcon = id => '<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class="svg-icon ' + id + '">' + SVG_ICON[id] + '</svg>';
/* Lucide's menu wrapper. The registry is the allow-list: an unknown name renders
   nothing, and the fixed attributes make every row's box and stroke identical. */
const lucideIcon = name => {
  const id = "lucide-" + name, body = SVG_ICON[id];
  if (!body) return "";
  return '<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" class="svg-icon lucide-' + name + ' os-lucide-icon">' + body.replace(/>\s+</g, "><") + '</svg>';
  // goal pr619-merge: ^ drop the whitespace between the vendored elements ("/> <path"), else every glyph adds
  // text nodes and a menu row's textContent becomes "   Remove" instead of its bare title
};
/* the ONE menu row renderer: a semantic key -> the shared Lucide glyph. An unknown
   key renders nothing (the row keeps its title, never a broken box). */
const menuIcon = key => lucideIcon(MENU_ICON[key] || "");
/* the ONE menu icon ELEMENT: a span carrying the shared glyph. Every row builder
   (the stock-shaped OMenu, the legacy .ctxmenu rows, the plugin menus) uses it,
   so a menu row's icon is the same element, the same 16 px box, the same 1.75
   stroke and the same alignment everywhere. The glyph lives in an ELEMENT, so a
   row's textContent — and the census [menu:] — stays the row's bare title. */
const menuIconEl = (key, cls) => {
  const s = document.createElement("span");
  s.className = "menu-item-icon os-menu-icon" + (cls ? " " + cls : "");
  s.innerHTML = menuIcon(key);
  return s;
};
/* a plugin names a Lucide glyph itself ("lucide-file-plus"): the same wrapper, so
   a plugin row's glyph is the shared geometry at the shared size. */
const menuLucideIcon = name => lucideIcon(String(name || "").replace(/^lucide-/, ""));
/* the semantic key -> the Lucide name it carries (the mapping under test). */
const menuIconName = key => MENU_ICON[key] || "";
/* a DESTRUCTIVE row: the trash rows (Delete, Remove). Every menu surface asks
   this ONE table, so a trash row is --text-error ink — its text AND its glyph —
   wherever it is drawn (the glyph takes the row's ink: style.css / ui/menu.css). */
const MENU_DANGER = Object.freeze(["delete", "remove"]);
const menuIsDanger = key => MENU_DANGER.indexOf(String(key || "")) >= 0;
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
