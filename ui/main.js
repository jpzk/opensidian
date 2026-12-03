// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
// This program comes with ABSOLUTELY NO WARRANTY. It is free software, and you
// are welcome to redistribute it under the terms of the GNU GPL version 3 or
// (at your option) any later version. See LICENSE, or <https://www.gnu.org/licenses/>.
// macOS port: Mod is Cmd on macOS and Ctrl elsewhere (ui/plugins/api-core.js Keymap uses the same test);
// MODNAME is how labels and hints spell it. A physical Ctrl on macOS is not Mod (it stays the editor's).
const OS_MAC = /Mac/.test(navigator.platform);
const modKey = e => !!(e && (OS_MAC ? e.metaKey : e.ctrlKey));
const MODNAME = OS_MAC ? "Cmd" : "Ctrl";
if (OS_MAC) document.documentElement.classList.add("os-mac");   // style.css: native traffic lights, no own window buttons
/* otel (R18): every invoke carries the innermost open UI action span as the
   `otel` arg, so backend spans nest under it (commands without the param
   ignore it). ui/otel.js owns ids, buffering and the 250ms batched IPC. */
const TAURI = window.__TAURI__;   // plugin-loader item 7: captured at load; ui/plugins/loader.js deletes window.__TAURI__ before any plugin runs (security.md)
// cp-hover-editor: the plugin host's app + "obsidian" module, captured at load like TAURI (the seal narrows the
// host before any plugin runs); main.js fills the core-plugin hooks plugins read (see QuickSwitcherModal)
const PLG = window.__osPluginHost && __osPluginHost.app && __osPluginHost.api ? { app: __osPluginHost.app, X: __osPluginHost.api } : null;
// #51 / PR #65 review F1: the html->Markdown converter of a rich-text drop (Ed.htmlDrop), captured before the seal
if (PLG && typeof PLG.X.htmlToMarkdown === "function" && typeof Ed !== "undefined") Ed.h2m = PLG.X.htmlToMarkdown;
// the app's own note writes reach the plugin vault through this (api-vault host.noteWritten), captured before the seal
const PLGNW = window.__osPluginHost && typeof __osPluginHost.noteWritten === "function" ? __osPluginHost.noteWritten : null;
// goal cv-model: the plugin vault's FILE model alone (api-vault host.vaultModel: no window.app, no plugin runtime), captured before the seal for Canvas
const PLGVM = window.__osPluginHost && typeof __osPluginHost.vaultModel === "function" ? __osPluginHost.vaultModel : null;
// goal cv-journeys: re-list the model's image / PDF / audio / video files (api-vault host.vaultSync) when the explorer re-lists them
const PLGVS = window.__osPluginHost && typeof __osPluginHost.vaultSync === "function" ? __osPluginHost.vaultSync : null;
// goal cv-journeys: the app's own note rename reaches the file model (api-vault host.noteMoved: the watcher never reports it)
const PLGNM = window.__osPluginHost && typeof __osPluginHost.noteMoved === "function" ? __osPluginHost.noteMoved : null;
// CodeAnt #262/#283: the core media_rename (restricted-vault canvas Rename) reaches the file model (api-vault host.mediaMoved)
const PLGMM = window.__osPluginHost && typeof __osPluginHost.mediaMoved === "function" ? __osPluginHost.mediaMoved : null;
const inv = (c, a) => { const x = otel.ctx(); return TAURI.core.invoke(c, x ? Object.assign({ otel: x }, a) : a); };
// #281: one boot stage is done -> the backend's fail-open reveal timer restarts its stall window
// (reveal.rs): a slow boot that keeps moving keeps its ONE reveal, a stopped one is still shown.
// Unawaited; a no-op once the window is shown.
const bootStep = () => { TAURI.core.invoke("boot_progress").catch(() => {}); };
/* perf-spans shim over otel: mark(name, t0, extra) = a span that started at
   t0 and ends now; push(name, ms, extra) = an already-measured span (graph
   frames); both no-ops once the backend said telemetry is off. */
const perf = {
  now: () => performance.now(),
  mark(name, t0, extra = {}) { otel.span(name, extra, performance.now() - t0); },
  push(name, ms, extra = {}) { otel.span(name, extra, ms); },
  flush() { otel.flush(); },
};
/* R18 action span: act(name, attrs, fn) runs fn (sync or async) inside an
   open span and ends it at PAINT (otel.paint: double rAF). Backend calls made
   by fn nest under it (inv attaches the ctx). Returns fn's result. */
/* W6: actN counts user actions still between begin and their PAINT. The layout
   writer (wsFlush) yields while it is non-zero, so a note_open span can never
   contain the workspace serialisation or its IPC. The count is released only
   after the paint promise settles, which is exactly where the span ends. */
let actN = 0;
async function act(name, attrs, fn) {
  const sp = otel.begin(name, attrs);
  actN++;
  try { return await fn(sp); }
  finally { Promise.resolve(otel.paint(sp)).finally(() => { actN--; }); }
}
/* perfhunt: pspan(name, attrs, fn) = an act()-shaped span (begin .. PAINT) for
   the flows act() never covered, WITHOUT touching actN — a measurement must not
   change when the layout writer yields. fn may be sync or async; its result and
   its errors pass through unchanged. */
function pspan(name, attrs, fn) {
  const sp = otel.begin(name, attrs);
  let r;
  try { r = fn(sp); }
  finally { if (!(r && typeof r.then === "function")) otel.paint(sp); }
  if (r && typeof r.then === "function") { const done = () => otel.paint(sp); r.then(done, done); }
  return r;
}
/* perfhunt: first_paint = page start -> first committed frame (boot ends at the first note rendered) */
requestAnimationFrame(() => setTimeout(() => perf.mark("first_paint", 0), 0));
const $ = id => document.getElementById(id);
/* R20: an uncaught error / rejected action left the UI mid-mutation and the
   census silently STALE (the title only moves in updateTitle) — smoke then
   reports the symptom, never the cause. Surface it as [jserr:...]. */
let jsErr = "";
function noteErr(m) {
  if (jsErr) return;                       // first error wins (the rest are fallout)
  jsErr = String(m || "err").replace(/[\[\]]/g, "").slice(0, 60);
  try { updateTitle(); } catch (_) {}
}
window.addEventListener("error", e => noteErr(e.message));
window.addEventListener("unhandledrejection", e => noteErr(e.reason && e.reason.message || e.reason));
let vaultPath = null, pmode = null, bpath = null;
let bootNote = null;   // vaultarg: the rejected-argument reason, taken once from boot_notice
/* vaultarg census: [vault:<open vault|->] always; [vargerr:<reason>] while that
   reason is ON SCREEN (picker error line, or the notice banner it was said into).
   Full path, `[ ] |` stripped so a folder name cannot forge a token. */
function vargTok() {
  const q = s => String(s).replace(/[[\]|]/g, "");
  let t = " [vault:" + q(vaultPath || "-") + "]";
  if (bootNote) {
    const shown = !$("picker").hidden ? $("p-err").textContent
      : (noticeSrc === "vaultarg" ? noticeTxt : "");
    if (shown === bootNote) t += " [vargerr:" + q(bootNote) + "]";
  }
  return t;
}

/* ---------- pane model (M6 / R6.1): split tree, leaves = tab groups ----------
   Layout = Split | Group
   Split  = { dir: "row"|"col", children: [Layout...], fractions: [f...] }
   Group  = { id, tabs: [{name,mode,hist,hpos}], active, pane DOM refs,
              per-group graph / autosave / autocomplete state }
   state.focused is THE focused group (R6.3): explorer clicks, Ctrl+N,
   keymap and the graph button all target it; clicking a pane focuses it. */
let state = null;                 // { root: Split, focused: Group }
let lgT0 = 0;                     // perfhunt: pending local-graph open time (cmdLocalGraph -> startGraph)
let gidSeq = 1;

function leaves(node, out = []) {
  if (node.children) node.children.forEach(c => leaves(c, out));
  else out.push(node);
  return out;
}
const groups = () => (state ? leaves(state.root) : []);
let rlwOn = true;   // goal/minimalmargin: app.json readableLineLength mirror (rlwLoad, near loadVaultCss); declared up here because mkView reads it
const fg = () => state.focused;
// a visible text field outside group g's editor holds the keyboard (quick switcher, palette, rename prompt, settings)
function typingElsewhere(g) {
  const a = document.activeElement;
  if (!a || a === document.body || (g.lp && g.lp.contains(a))) return false;
  if (!(a.matches && a.matches("input, textarea, [contenteditable=''], [contenteditable='true']"))) return false;
  return a.getClientRects().length > 0;
}
/* plugin-views: the plugin host (ui/plugins/views.js) sets PVHOST when a plugin registers a view
   type; loadActive asks it to mount a kept "unk" tab of that type (and to hide it again). */
let PVHOST = null;
/* plugin-views item 5: set by ui/plugins/api.js when a plugin listens for "file-menu" / "editor-menu";
   noteMenu and the editor right-click ask it to add the plugin rows. */
let PMENU = null;
/* plugin-views item 7: set by ui/plugins/api.js while a plugin has a markdown post / code-block
   processor or a plugin embed extension; preview() runs it over the fresh reading html. Its gen keys the retained reading DOM. */
let PPOST = null;
/* SEAM S3: set by ui/plugins/editor-api.js; tabGone hands it the closed tab so the reading
   view's plugin embed children of that tab are unloaded. */
let PTABGONE = null;
/* issue #101 explorer row editor / issue #142 tab editor state (exRenStart). Declared HERE, ahead of every
   function that reads it at top-level evaluation time (renderTabs re-hosts an open tab editor). */
let exRen = null;                          // {path, kind: "note"|"canvas", inp, tn, row, orig, label, tab, moving}
const curOf = g => (g.active >= 0 ? g.tabs[g.active].name : null);
/* #242: stock 1.13.7 never shows a main area without a leaf. Closing the last tab (Ctrl+W, the tab's
   close glyph, Close all, the empty state's Close) leaves ONE empty "New tab" leaf whose empty state
   offers Create new note / Go to file / Close. Here a tab is a note name, so that leaf is the lone
   group's empty tab list: once the vault has booted (leafBoot) a group with zero tabs paints the
   "New tab" header + the empty state, counts as one tab in the census ([tabs:1] [tord:empty*]) and is
   written to workspace.json as Obsidian's `empty` leaf (restored as such on the next start). Opening
   a note there fills it, as stock replaces its empty leaf. Before boot the window has no leaf yet. */
let leafBoot = false;
const emptyLeaf = g => leafBoot && !!g && !g.tabs.length;
const cur = () => (state && fg() ? curOf(fg()) : null);
// R18: is this group's active tab showing the READING pane? (the only pane the
// Rust renderer feeds — lp/source render in JS, see ui/editor.js)
const isReading = g => { const t = g.active >= 0 ? g.tabs[g.active] : null; return !!t && !t.kind && t.mode === "reading"; };
// R19: per-tab history = [{n: note, s: scrollTop}], hpos = cursor; a nav pushes at
// hpos+1 and drops the forward slice (browser semantics, docs/requirements.md R19)
// R12.4 / feedback #16: a leaf carries TWO ORTHOGONAL BITS, exactly as Obsidian
// persists them in .obsidian/workspace.json ({"mode":"source|preview","source":
// true|false}):  tab.read = READING vs EDITING, tab.src = Source vs Live Preview.
// The view-header icon and Ctrl+E flip the FIRST one only (two states); the tab
// menu radio and the "Toggle Live Preview/Source mode" command flip the second.
// Because they are independent, the sub-mode SURVIVES a trip through reading
// view: source -> reading -> source. `tab.mode` stays as the derived 3-value
// string the rest of the app (and the [mode:] census token) reads — one name for
// a view, not a third state: setting it "reading" never touches tab.src.
function modeBits(t) {
  const m = t.mode;                       // seed from a plain literal (graph tabs carry mode: "source")
  t.read = !!t.read || m === "reading";
  t.src  = !!t.src  || m === "source";
  delete t.mode;
  Object.defineProperty(t, "mode", {
    enumerable: true, configurable: true,
    get: () => t.read ? "reading" : t.src ? "source" : "livepreview",
    set: v => { if (v === "reading") { t.read = true; return; } t.read = false; t.src = v === "source"; },
  });
  return t;
}
const mkTab = name => modeBits({ name, read: false, src: false, hist: [{ n: name, s: 0 }], hpos: 0 });  // R8.8: LP default
// #125/#137: an edit view's history position is a CM6 LINE anchor (Ed.snapOf), not scroller px
const scrollOf = g => { const t = g.active >= 0 ? g.tabs[g.active] : null; return !t || t.kind ? 0 : t.mode === "reading" ? g.preview.scrollTop : isLp(t.mode) ? (Ed.cm(g) ? Ed.snapOf(Ed.cm(g)) || 0 : g.lp.scrollTop) : g.editor.scrollTop; };
function histPush(g, tab, name) {     // record where the CURRENT entry was scrolled to, then push the new note
  if (tab.hist[tab.hpos]) tab.hist[tab.hpos].s = scrollOf(g);
  tab.hist = tab.hist.slice(0, tab.hpos + 1); tab.hist.push({ n: name, s: 0 }); tab.hpos++;
}

/* R13: manual linked tabs ('Link with tab...'). tab.link = link-group id
   shared by every member; tab objects move by reference (drag / split), so a
   link survives moves. Layered on the R7.3 group-level auto-link of local
   graph tabs (tab.linkId = group id), which stays as is. */
let linkSeq = 0;
function linkMembers(t) {           // every OTHER member of t's link group
  const out = [];
  if (t.link == null) return out;
  for (const h of groups()) for (const x of h.tabs) if (x !== t && x.link === t.link) out.push({ g: h, t: x });
  return out;
}
function linkTabs(a, b) {           // link two tabs; joining a member joins its group
  if (a === b) return;
  if (a.link != null && b.link != null) {
    const old = b.link;
    for (const h of groups()) for (const x of h.tabs) if (x.link === old) x.link = a.link;
  } else if (a.link != null) b.link = a.link;
  else if (b.link != null) a.link = b.link;
  else a.link = b.link = ++linkSeq;
  for (const h of groups()) renderTabs(h);
}
function isLinked(g, t, i) {        // manual member, lg auto-link, or the auto-linked group's active tab
  if (t.link != null || (t.kind === "lg" && t.linkId != null)) return true;
  return i === g.active && groups().some(h => h.tabs.some(x => x.kind === "lg" && x.linkId === g.id));
}
function unlinkTab(g, t, closing) { // R13.4: drop t from its group; a group of 1 dissolves
  if (t.link != null) {
    const rest = linkMembers(t);
    delete t.link;
    if (rest.length < 2) for (const m of rest) delete m.t.link;
  }
  if (t.kind === "lg") delete t.linkId;
  // menu on the auto-linked group's tab: detach its local graphs. bug-graph #13: so does CLOSING
  // the tab a graph was linked FROM (x.linkTab: the tab it was opened on, or the leaf that carried
  // the shared group on restore). Stock links a pane to a leaf and keeps it open when that leaf
  // closes (forum.obsidian.md/t/3050, staff: "design decision"), so the graph stays, centred
  // where it was — but unlinked, instead of jumping to whatever tab takes the focus and staying
  // chained to a note that is gone. Closing any OTHER tab of the pane (one the graph only
  // followed, e.g. a note opened in a new tab) keeps the link: the graph follows the tab that
  // becomes active, as before.
  else for (const h of groups()) for (const x of h.tabs)
    if (x.kind === "lg" && x.linkId === g.id && (!closing || x.linkTab === t)) { delete x.linkId; delete x.linkTab; }
  for (const h of groups()) renderTabs(h);
}
async function linkSync(src, name) { // R13.3: a member opening a note reaches every member
  for (const { g: h, t } of linkMembers(src)) {
    const act = h.tabs[h.active] === t;
    if (t.kind === "lg") {          // graph members re-center + re-title
      if (t.center === name) continue;
      t.center = name; t.name = "Graph of " + name.split("/").pop();
      h.graphSettled = false;
      renderTabs(h);
      if (act && h.graphRefresh) await h.graphRefresh();
      continue;
    }
    if (t.kind || t.name === name) continue;
    if (act) await flushSave(h);
    histPush(h, t, name);           // editors navigate in place, own mode kept
    t.name = name;
    if (act) await loadActive(h);   // loadActive -> lgFollow -> rgFollow refreshes the panes
    else { renderTabs(h); if (rLeaf && rLeaf.t === t) rgFollow(); }   // lgpanes: an unfocused rLeaf moved
  }
  updateTitle();
}

/* R9.2: left sidebar pane state — Files / Search / Bookmarks (census [pane:]) */
let sidePane = "files";
/* R9.5/R9.6: sidebar visibility — census [side:lXrX] (r wired in R9.6) */
let sideOpen = true, rightOpen = false;
function cmdToggleSide() {
  return act("pane_toggle_left", { open: !sideOpen, tabs: groups().reduce((a, g) => a + g.tabs.length, 0) }, () => {
    sideOpen = !sideOpen;
    $("side").hidden = $("ldiv").hidden = !sideOpen;
    $("collapsebtn").title = sideOpen ? "Collapse sidebar" : "Expand sidebar";
    updateTitle();
  });
}

/* R20 (#4): the right sidebar holds the list panes only (Backlinks | Outgoing
   links | Tags | Outline), like Obsidian; the local graph is a main-area tab view
   (palette 'Open local graph', Ctrl+Shift+G, ribbon).
   lgpanes (recon docs/recon-lgpanes, Obsidian 1.13.7): the panes render the
   note of the most recently focused NOTE LEAF (rLeaf, a tab object, so it
   follows that leaf when it navigates) — not the graph's t.center:
   - a note tab focused          -> that note (and it becomes rLeaf);
   - a LOCAL graph tab focused   -> rLeaf's current note, null if none yet
     (shots 04, 17: Obsidian keeps the last note; a node click navigates the
     linked leaf, so the panes then show the clicked note, shot 08);
   - GLOBAL graph / other views  -> null, the panes empty (shot 16, Q4).
   rTrack() runs from updateTitle too, so rLeaf is current while the right
   sidebar is closed. Census [rpnote:<note>|-] = the note last rendered. */
let rLeaf = null, rpNote = "-";
function rTrack() {
  if (!state) return null;
  const g = fg(), t = g && g.active >= 0 ? g.tabs[g.active] : null;
  if (t && !t.kind) rLeaf = { g, t };
  if (rLeaf && !(groups().includes(rLeaf.g) && rLeaf.g.tabs.includes(rLeaf.t))) rLeaf = null;  // leaf closed
  return t;
}
function rNote() {
  const t = rTrack();
  if (t && !t.kind) return t.name;
  if (t && t.kind === "lg" && rLeaf) return rLeaf.t.name;
  return null;
}
async function rgFollow() {                // active note changed -> panes follow
  if (!rightOpen) return;
  rPanesRefresh();
}
/* R20 (#3): #rtoggle is an in-flow flex item, never position:fixed — in #rtabs
   while the right sidebar is open (Obsidian: the toggle lives in the sidebar's
   header), else at the END of the top-right pane's tabbar after .modebtn, so
   the two can never overlap at any width. Called after every layout change.
   [rt:x0-x1|mb:x0-x1] census (rects, read 60ms after paint = outside every
   action span) is the headless overlap probe. */
let rtInfo = "", rtT = null, rtBtn = null;
function topRight(node) { return node.children ? topRight(node.children[node.dir === "row" ? node.children.length - 1 : 0]) : node; }
function placeRToggle() {
  // The button is CACHED, never re-looked-up: while the right sidebar is closed it
  // lives in the top-right pane's tabbar, so collapseGroup's g.pane.remove() takes
  // it out of the document with its host. getElementById would then return null and
  // the b.parentNode below threw — aborting pane_close/pane_split mid-action and
  // leaving the toggle gone for good. A detached node re-mounts fine on appendChild.
  // #59 slice 2 (themecompat strip): stock's .workspace-tabs.mod-top = a tab group whose tabbar touches the window
  // top — every child of a row, only the first of a column. Kept here because this runs after every layout change.
  if (state) (function markTop(n, top) {
    if (n.children) n.children.forEach((c, i) => markTop(c, top && (n.dir === "row" || i === 0)));
    else if (n.pane) n.pane.classList.toggle("mod-top", top);
  })(state.root, true);
  const b = rtBtn || (rtBtn = $("rtoggle"));
  if (!b) return;
  const host = rightOpen ? $("rtabs") : (state ? topRight(state.root).pane.querySelector(".tabbar") : null);
  if (host && b.parentNode !== host) host.appendChild(b);
  /* R33: the window controls are pinned to the window's TOP-RIGHT corner, which is
     the right end of exactly this row — the same end #rtoggle and .modebtn sit at.
     The row reserves their width instead of being covered by them: an invisible
     #rtoggle is a control the user has lost. */
  for (const el of document.querySelectorAll(".wfinset")) if (el !== host) el.classList.remove("wfinset");
  if (host) host.classList.add("wfinset");
  clearTimeout(rtT);
  rtT = setTimeout(() => {
    rtT = null;
    // graphhdr: mb = the header action IMMEDIATELY left of #rtoggle — the ⋮ now (always
    // shown); the mode toggle is hidden on graph/empty views and sits left of the ⋮.
    const r = b.getBoundingClientRect(), mb = host && host.classList.contains("tabbar") ? host.querySelector(".morebtn") : null;
    const m = mb ? mb.getBoundingClientRect() : null;
    const f = x => Math.round(x);
    rtInfo = "rt:" + f(r.left) + "-" + f(r.right) + (m ? "|mb:" + f(m.left) + "-" + f(m.right) : "");
    updateTitle();
  }, 60);
}
async function cmdToggleRight() {
  if (!state) return;
  await act("pane_toggle_right", { open: !rightOpen, rtab: rTab }, () => {
    rightOpen = !rightOpen;
    $("rside").hidden = $("rdiv").hidden = !rightOpen;
    $("rtoggle").title = rightOpen ? "Collapse right sidebar" : "Expand right sidebar";
    placeRToggle();
    if (rightOpen && !(PVHOST && PVHOST.sideShowing("right"))) setRTab(rTab, false);   // pane content fills in AFTER the toggle paints (not awaited); a plugin pane that was showing stays
    updateTitle();
  });
}
$("rtoggle").onclick = cmdToggleRight;
async function cmdShowProps() {         // #119 "Properties view: Show all properties"
  if (!state) return;
  // open the sidebar ON the props tab: toggling first with the old tab started an un-awaited
  // backlinks render that finished after the props one and overwrote rpInfo (stale [rp:bl:])
  if (!rightOpen) { rTab = "props"; await cmdToggleRight(); }
  await setRTab("props");
}

/* rsidebar (R9.L1): icon strip Backlinks | Outgoing links | Tags | Outline.
   Active tab persisted as rside_tab in ~/.opensidian.json; census
   [side:l1r1:<tab>]. All panes follow the focused group's active note
   (rgFollow) and refresh 200ms after a save lands (rSchedule). */
const RPANES = { bl: "rpane-bl", out: "rpane-out", tags: "rpane-tags", toc: "rpane-toc", props: "rpane-props" };   // #119 props: the Properties view (its tab shows once opened)
let rTab = "bl", rT = null, rpInfo = "";   // rpInfo -> census [rp:...]
/* F1 (lostwrite-ui) repaint probe -> census [rpn:<n>]: how many times the
   backlinks pane has STARTED a paint. The pane's CONTENT cannot prove the
   optimistic repaint was skipped after a refused write — the backend index is
   only upserted after the bytes land, so a repaint that DID run reads back the
   same bl/ul numbers and looks exactly like no repaint at all. The counter is
   the difference, and it is monotone, so a probe compares it across an action
   instead of trusting a snapshot. */
let rbN = 0;
/* issue #176: a render generation per pane. rBacklinks / rOutgoing clear their box, AWAIT, then append —
   two calls in flight (fast note switches) both appended, so the pane showed two "Unlinked mentions"
   headers or the previous note's rows. A call that is no longer the latest drops its result after
   every await (stock 1.13.7 always shows one set, for the active note). */
let blGen = 0, outGen = 0, tagGen = 0, tocGen = 0;   // #315: + Tags / Outline (fetch-then-swap)
async function setRTab(t, persist = true) {
  if (!RPANES[t]) t = "bl";
  rTab = t;
  if (t === "props") $("rtab-props").hidden = false;   // #119: opened (command / restored rside_tab) -> the tab stays in the strip
  for (const [k, id] of Object.entries(RPANES)) {
    $(id).hidden = k !== t;
    $("rtab-" + k).classList.toggle("active", k === t);
  }
  if (PVHOST) PVHOST.sideHide("right");   // plugin-views: a plugin view's pane in the right sidebar hides
  if (persist) inv("set_rside_tab", { tab: t }).catch(() => {});
  if (!rightOpen) return;
  await rPanesRefresh();
  updateTitle();
}
for (const k of Object.keys(RPANES)) $("rtab-" + k).onclick = () => setRTab(k);
function rSchedule() {                     // debounced refresh after edits
  clearTimeout(rT);
  rT = setTimeout(() => { rT = null; rPanesRefresh(); }, 200);
}
function rEmpty(box, msg) {
  const d = document.createElement("div");
  d.className = "rempty"; d.textContent = msg; box.appendChild(d);
}
const CHEV = '<svg viewBox="0 0 10 10" fill="currentColor"><path d="M3 1l4 4-4 4z"/></svg>';
/* issue #315: a right pane never paints EMPTY between two refreshes. Every pane used to
   clear its box, AWAIT the backend, then rebuild — so each save-triggered refresh
   (rSchedule, 200 ms after typing) handed the compositor the empty box for a frame:
   blank / transient sidebar frames while typing with Outgoing links / Tags / Outline open
   (stock 1.13.7 shows none). Now a pane fetches FIRST, builds its new rows off-DOM (b / h
   are DocumentFragments) and swaps them in with one replaceChildren — the old rows stay
   painted until then. key = everything the pane is built from (note + backend data); a
   refresh whose key matches what is painted (a keystroke in plain text leaves the links,
   tags and headings as they were) does not touch the DOM at all. Returns true = swapped. */
function rpSwap(box, head, key, build) {
  if (key != null && box._rpKey === key && box.firstChild) return false;
  const b = document.createDocumentFragment(), h = head ? document.createDocumentFragment() : null;
  build(b, h);
  box.replaceChildren(b);
  if (head) head.replaceChildren(h);
  box._rpKey = key;
  return true;
}
// #315: a fetch that FAILED must not leave the previous note's rows painted (stale after a
// note switch) — the pane ends empty, as before the fix, and the next refresh rebuilds it
function rpDrop(box, head) {
  box.replaceChildren(); if (head) head.replaceChildren();
  box._rpKey = null;
}
async function rPanesRefresh() {
  if (!rightOpen) return;
  const n = rNote() || (rTab === "bl" ? cvTabPath(rTrack()) : null);   // cvf-links CVR-A-097: a canvas tab's backlinks
  rpNote = n || "-";                      // census [rpnote:] — the note the panes render
  await pspan("rpane_refresh", { tab: rTab }, async () => {   // perfhunt: right pane re-render -> paint
    if (rTab === "bl") await rBacklinks(n);
    else if (rTab === "out") await rOutgoing(n);
    else if (rTab === "toc") await rOutline(n);
    else if (rTab === "tags") await rTags();
    else if (rTab === "props") await rPropsView();
  });
  updateTitle();
}
// Backlinks: "Linked mentions N" + one expandable row per linking note; the
// matching lines show with the [[link]] highlighted; click opens the note
async function rBacklinks(n) {
  rbN++; const gen = ++blGen;            // [rpn:] — counted at ENTRY: the bug is calling it at all
  const box = $("bllist"), head = $("blhead");
  // cv-vault CV-141: + the canvases whose file cards point at this note (fetched alongside, one await)
  // cvf-links CVR-A-097: a CANVAS (n = its .canvas path) is backlinked by the notes linking / embedding it
  // #315: fetch FIRST (the painted rows stay until the swap); the unlinked mentions are fetched
  // alongside (they used to be fetched after the linked rows were painted into the cleared box)
  const isCv = !!n && /\.canvas$/i.test(n);
  let bl, cvb, ul;
  try {
    [bl, cvb, ul] = !n ? [[], [], []] : isCv ? [await cvCanvasBacklinks(n), [], []]
      : await Promise.all([inv("backlinks_ctx", { name: n }), cvBacklinks(n), inv("unlinked_mentions", { name: n }).catch(() => [])]);
  } catch (e) { if (gen === blGen) rpDrop(box, head); throw e; }
  if (gen !== blGen) return;              // issue #176: a newer render owns the pane
  rpInfo = "bl:" + bl.length + "|ul:" + ul.length;   // (a canvas: ul = [] -> "|ul:0", as before)
  rpSwap(box, head, JSON.stringify(["bl", n, bl, cvb, ul, ulOpen]), (box, head) => {
    head.appendChild(document.createTextNode("Linked mentions"));
    const c = document.createElement("span");
    c.className = "scount"; c.textContent = bl.length + cvb.length; head.appendChild(c);
    cvBacklinkRows(box, cvb);
    if (!bl.length && !cvb.length) rEmpty(box, "No backlinks found.");
    for (const b of bl) {
      const row = document.createElement("div");
      row.className = "blnote open"; row.dataset.ol = "bt:" + b.note;
      row.innerHTML = '<span class="tc">' + CHEV + '</span><span class="bln"></span><span class="scount"></span>';
      row.querySelector(".bln").textContent = b.note;
      row.querySelector(".scount").textContent = b.lines.length;
      const kids = document.createElement("div");
      for (const [ln, text] of b.lines) {
        const d = document.createElement("div");
        d.className = "blline"; d.dataset.ol = "bl:" + b.note;
        d.title = "line " + (ln + 1);
        text.split(/(\[\[[^\]]*\]\])/).forEach((part, i) => {
          const el = i % 2 ? document.createElement("mark") : document.createTextNode(part);
          if (i % 2) el.className = "search-result-file-matched-text";   // #323: stock match class, so theme rules for it reach the mark
          if (i % 2) el.textContent = part;
          d.appendChild(el);
        });
        sideRow(d, b.note);
        kids.appendChild(d);
      }
      row.querySelector(".tc").onclick = e => {
        e.stopPropagation();
        row.classList.toggle("open"); kids.hidden = !row.classList.contains("open");
      };
      sideRow(row, b.note);
      box.appendChild(row); box.appendChild(kids);
    }
    const UL_SHOW = 200;
    if (isCv) return;                     // a canvas: linked mentions only
    // R10.5 Unlinked mentions: plain-text hits of this note's name in other
    // notes (collapsed like Obsidian); each row = the line with the hit marked +
    // a Link button that wraps it in [[ ]] on disk (the hit then migrates up
    // to Linked mentions on the pane's next refresh)
    if (!n) return;
    const uh = document.createElement("div");
    uh.className = "rhead ulhead" + (ulOpen ? " open" : ""); uh.dataset.ol = "uh:" + (ulOpen ? "open" : "shut");
    uh.innerHTML = '<span class="tc">' + CHEV + '</span>Unlinked mentions<span class="scount"></span>';
    uh.querySelector(".scount").textContent = ul.length;
    const ub = document.createElement("div");
    ub.hidden = !ulOpen;
    uh.onclick = () => { ulOpen = !ulOpen; uh.classList.toggle("open", ulOpen); uh.dataset.ol = "uh:" + (ulOpen ? "open" : "shut"); ub.hidden = !ulOpen; updateTitle(); };
    box.appendChild(uh); box.appendChild(ub);
    if (!ul.length) return rEmpty(ub, "No unlinked mentions found.");
    // audit #12: a note named in 75k places used to build 75k rows here (~2 s, even
    // collapsed). The count above stays exact; the list shows the first UL_SHOW.
    for (const m of ul.slice(0, UL_SHOW)) {
      const row = document.createElement("div");
      row.className = "blnote ulnote"; row.dataset.ol = "ut:" + m.note;
      row.innerHTML = '<span class="bln"></span><button class="ullink">Link</button>';
      row.querySelector(".bln").textContent = m.note;
      row.title = "line " + (m.line + 1);
      const d = document.createElement("div");
      d.className = "blline"; d.dataset.ol = "ul:" + m.note;
      // issue #178: mark THIS row's occurrence (m.mcol/m.mlen, UTF-16 inside m.text), like stock 1.13.7 —
      // an indexOf of the name always marked the first one on the line (a [[link]] or another hit)
      const t = m.text, i = m.mcol == null ? -1 : m.mcol, w = m.mlen || 0;
      if (i >= 0 && i < t.length && w > 0) {
        d.appendChild(document.createTextNode(t.slice(0, i)));
        const mk = document.createElement("mark"); mk.className = "search-result-file-matched-text"; mk.textContent = t.slice(i, i + w); d.appendChild(mk);   // #323
        d.appendChild(document.createTextNode(t.slice(i + w)));
      } else d.textContent = t;
      sideRow(d, m.note);
      sideRow(row, m.note);
      row.querySelector(".ullink").onclick = async e => {
        e.stopPropagation();
        /* F1 (lostwrite-ui): Link REWRITES A NOTE ON DISK, so it is a write seam and
           obeys the same rule as saveBuf — a write that did not land is VISIBLE and
           nothing repaints as if it had. The catch here used to log the Err to the
           devtools console — which nobody is looking at — and then the three lines
           below ran anyway: rowSrc dropped (so an open copy
           of the note re-reads and shows the OLD text as if refreshed), the backlinks
           pane repainted the mention as LINKED, and the title republished. On a
           refused write (EROFS/ENOSPC/EACCES) that painted the link the user asked
           for and never got. saveFailed() is the existing F1 surface (#saveerr banner
           + [saveerr:<note>] census token) — reused, not re-invented. */
        try {
          await inv("link_mention", { note: m.note, target: n, line: m.line, col: m.col, len: m.len });
        } catch (err) { saveFailed(m.note, err); return; }   // no optimistic repaint on the failure path
        saveCleared();                                       // this write DID land: retire an older banner
        for (const gg of groups()) if (gg.view) gg.view.rowSrc = null;  // the linked note may be open elsewhere
        await rBacklinks(n); updateTitle();
      };
      ub.appendChild(row); ub.appendChild(d);
    }
    if (ul.length > UL_SHOW) {
      const more = document.createElement("div");
      more.className = "rempty ulmore";
      more.textContent = "\u2026 and " + (ul.length - UL_SHOW) + " more";
      ub.appendChild(more);
    }
  });
}
/* outlinks census (docs/outlinks/recon.md). [olf:<note>|ae:<where>] = the note leaf the
   right-sidebar panes describe (rLeaf) and where DOM focus is (aeWhere, same codes as
   [tj:ae]); [olf:<note>|bg] while that leaf is a background tab. [olxy:...] = PAINTED
   click points of the Backlinks / Outgoing rows (no literal x,y in a phase):
   o=<note>@x,y outgoing resolved, u=<text>@ unresolved, bt=/bl= backlinks linked
   title/line, ut=/ul= unlinked title/line, ';'-joined per kind. Only while the right
   sidebar shows Backlinks or Outgoing. */
function aeWhere(g) {
  const a = document.activeElement;
  let ae = a ? a.tagName.toLowerCase() : "-";
  if (g && a && (a === g.lp || g.lp.contains(a))) ae = "lp";
  else if (g && a && g.preview.contains(a)) ae = "rv";
  else if (a && a.closest) {
    const p = a.closest(".pane"), h = p && p._g;
    if (h) { const x = h.tabs[h.active]; ae = "g" + (groups().indexOf(h) + 1) + ":" + (x ? x.kind || "note" : "-"); }
    else if (a.closest("#side")) ae = "side";
    else if (a.closest("#rside")) ae = "rside";
  }
  return ae;
}
function olfTok() {
  if (!rightOpen || (rTab !== "bl" && rTab !== "out") || !rLeaf) return "";
  const { g, t } = rLeaf, nm = String(t.name).replace(/[[\]|]/g, "");
  if (g.tabs[g.active] !== t) return " [olf:" + nm + "|bg]";
  return " [olf:" + nm + "|ae:" + aeWhere(g) + "]";
}
// census refresh for [olf:ae] — same reason as the [tj:ae] listener below
document.addEventListener("focusout", () => { if (rightOpen && (rTab === "bl" || rTab === "out")) setTimeout(updateTitle, 0); }, true);
function olxyTok() {
  if (!rightOpen || (rTab !== "bl" && rTab !== "out")) return "";
  const c = e => { const r = e.getBoundingClientRect(); return Math.round(r.left + Math.min(r.width / 2, 40)) + "," + Math.round(r.top + r.height / 2); };
  const K = { o: [], u: [], bt: [], bl: [], ut: [], ul: [], uh: [], p: [] };
  for (const e of document.querySelectorAll("#rside [data-ol]")) {
    if (!e.getClientRects().length) continue;
    const s = e.dataset.ol, i = s.indexOf(":"), k = s.slice(0, i), n = s.slice(i + 1), at = e.querySelector(".bln") || e;
    K[k].push(String(n).replace(/[[\]|;@=]/g, "") + "@" + c(at));
  }
  // p=<i>@tabx,taby/cx,cy per pane (census order): left third of its ACTIVE tab, 14px inside its content's bottom-left (the tjxy rule)
  document.querySelectorAll("#main .pane").forEach((p, i) => {
    const a = p.querySelector(".tabs .tab.active"), ar = a ? a.getBoundingClientRect() : null, r = p._g && p._g.content ? p._g.content.getBoundingClientRect() : null;
    K.p.push((i + 1) + "@" + (ar ? Math.round(ar.left + Math.min(18, ar.width / 3)) + "," + Math.round(ar.top + ar.height / 2) : "-") + "/" + (r ? Math.round(r.left + 14) + "," + Math.round(r.bottom - 14) : "-"));
  });
  return " [olxy:" + Object.keys(K).map(k => k + "=" + K[k].join(";")).join("|") + "]";
}
/* outlinks (docs/outlinks/recon.md): ONE seam for every right-sidebar row that opens
   a note — Outgoing (resolved + unresolved), Backlinks linked title/line, unlinked
   title/line. The panes describe rLeaf (the note leaf, tocLeaf() rule), NOT fg():
   with the linked local graph focused, fg() is the graph tab and navigate(fg())
   rewrote it (record run, Measured on main). Obsidian 1.13.7:
   - plain click: rLeaf's group becomes active, rLeaf navigates in place (history
     push), linkSync re-centres the linked graph, keyboard focus in its editor
     (REQ-1..6 — focus was body even with the note focused);
   - ctrl/meta/middle: new tab right of the ACTIVE leaf, in the active group (REQ-7);
   - unresolved outgoing: created first, then the plain path (REQ-8);
   - no note leaf to follow: rowOpen semantics on the active leaf (REQ-10). */
async function sideNav(name, ev, create) {
  if (create && await createNote(name) === "err") return;    // "exists" = a racing create: just open it
  if (ev && (ev.button === 1 || ev.ctrlKey || ev.metaKey)) return openNewTab(name);
  const L = tocLeaf();
  if (!L) return rowOpen(name);
  const { g } = L;
  if (fg() !== g) focusGroup(g);
  await navigate(g, name);
  const t = g.tabs[g.active];
  if (t && isLp(t.mode) && g.lp && g.lp.isConnected) g.lp.focus({ preventScroll: true });
  updateTitle();
}
function sideRow(el, name, create) {
  el.onclick = e => { if (!e.defaultPrevented) sideNav(name, e, create); };
  el.onauxclick = e => { if (e.button === 1 && !e.target.closest("button")) { e.preventDefault(); sideNav(name, e, create); } };
  el.onmousedown = e => { if (e.button === 1) e.preventDefault(); };   // no autoscroll cursor
}
// Outgoing links: resolved rows navigate, unresolved rows are greyed
async function rOutgoing(n) {
  const box = $("outlist"), head = $("outhead"), gen = ++outGen;
  let out;                                // #315: fetch first, the painted rows stay until the swap
  try { out = n ? await inv("outgoing", { name: n }) : []; }
  catch (e) { if (gen === outGen) rpDrop(box, head); throw e; }
  if (gen !== outGen) return;             // issue #176: a newer render owns the pane
  rpInfo = "out:" + out.filter(o => o.target).length + "/" + out.filter(o => !o.target).length;
  rpSwap(box, head, JSON.stringify(["out", n, out]), (box, head) => {
    head.appendChild(document.createTextNode("Links"));
    const c = document.createElement("span");
    c.className = "scount"; c.textContent = out.length; head.appendChild(c);
    if (!out.length) return rEmpty(box, "No outgoing links.");
    for (const o of out) {
      const d = document.createElement("div");
      d.className = "outrow" + (o.target ? "" : " unresolved"); d.dataset.ol = (o.target ? "o:" + o.target : "u:" + o.text);
      d.textContent = o.text;
      sideRow(d, o.target || o.text, !o.target);
      box.appendChild(d);
    }
  });
}
// Tags: every vault tag sorted by count desc then name; nested a/b tags fold
// into a collapsible tree (parent row count = own + kids); click a row ->
// search pane prefilled "tag:<name>"
async function rTags() {
  const box = $("taglist"), head = $("tagshead"), gen = ++tagGen;
  const counts = await inv("tag_counts").catch(() => ({}));   // #315: fetch first, the painted rows stay
  if (gen !== tagGen) return;             // #315: a newer render owns the pane (two in flight both appended)
  const names = Object.keys(counts);
  rpInfo = "tags:" + names.length;
  const paint = fill => rpSwap(box, head, JSON.stringify(["tags", counts]), (box, head) => {
    head.appendChild(document.createTextNode("Tags"));
    const c = document.createElement("span");
    c.className = "scount"; c.textContent = names.length; head.appendChild(c);
    if (!names.length) return rEmpty(box, "No tags.");
    fill(box);
  });
  const root = { own: 0, kids: new Map() };
  for (const n of names) {
    let cur = root, path = "";
    for (const seg of n.split("/")) {
      path = path ? path + "/" + seg : seg;
      if (!cur.kids.has(seg)) cur.kids.set(seg, { name: path, own: 0, kids: new Map() });
      cur = cur.kids.get(seg);
    }
    cur.own = counts[n];
  }
  const total = nd => { nd.total = nd.own; for (const k of nd.kids.values()) nd.total += total(k); return nd.total; };
  total(root);
  const build = (parent, nd, depth) => {
    const list = [...nd.kids.values()].sort((a, b) => b.total - a.total || a.name.localeCompare(b.name));
    for (const k of list) {
      const row = document.createElement("div");
      row.className = "tagrow open"; row.dataset.tag = k.name; row.title = "#" + k.name;
      row.style.paddingLeft = (6 + depth * 12) + "px";
      row.innerHTML = '<span class="tc"></span><span class="tn"></span><span class="scount"></span>';
      row.querySelector(".tn").textContent = "#" + k.name.split("/").pop();
      row.querySelector(".scount").textContent = k.total;
      const kids = document.createElement("div");
      kids.className = "tockids";
      parent.appendChild(row); parent.appendChild(kids);
      build(kids, k, depth + 1);
      if (kids.childElementCount) {
        row.querySelector(".tc").innerHTML = CHEV;
        row.querySelector(".tc").onclick = e => {
          e.stopPropagation();
          row.classList.toggle("open"); kids.hidden = !row.classList.contains("open");
        };
      }
      row.onclick = () => tagSearch(k.name);
    }
  };
  paint(b => build(b, root, 0));
}
/* #119 the Properties view (stock core plugin "Properties view"): every vault property
   with the number of notes holding it, sorted by name or frequency (ui/props.js
   Props.renderView). Click = search "[key:]"; the row menu sets the type (types.json)
   or renames the key in every note holding it (propsRenameAll). */
async function rPropsView() {
  if (!window.Props) return;
  await Props.renderView($("propslist"), $("propshead"), { search: propSearch, renameAll: propsRenameAll, refresh: () => rPanesRefresh() });
  rpInfo = Props.viewInfo;
}
function propSearch(q) {
  if (!sideOpen) cmdToggleSide();
  setPane("search");
  $("sinput").value = q;
  clearTimeout(searchT); runSearch();
}
/* rename a key vault-wide through the byte-safe model (ui/props-model.js): only the
   key's own text changes in each note. A note shown in an editor is edited in its
   buffer (one undoable transaction, the normal save); any other note is read and
   written. A note whose block the model refuses (invalid YAML, the new name already
   there) is left untouched and counted. */
async function propsRenameAll(oldK, newK) {
  const M = window.PropsModel, lc = String(oldK).toLowerCase();
  const notes = await inv("props_notes", { key: oldK }).catch(() => []);
  const keyIn = text => { const p = M.parse(text); const e = p && !p.invalid ? p.entries.find(x => x.key.toLowerCase() === lc) : null; return e ? e.key : null; };
  let done = 0, kept = 0;
  for (const g of groups()) await flushSave(g);   // the disk holds every typed edit before a closed note is read
  for (const n of notes) {
    // every pane showing the note edits its own buffer (a split of the same note would
    // otherwise keep the old key and save it back over the rename)
    const cms = typeof Ed === "undefined" ? [] : groups()
      .filter(x => x.active >= 0 && !x.tabs[x.active].kind && x.tabs[x.active].name === n).map(x => Ed.cm(x)).filter(Boolean);
    if (cms.length) {
      let ok = false, seen = new Set();
      for (const cm of cms) {
        if (seen.has(cm.state.doc)) continue;   // panes sharing one document: one change
        const text = cm.state.doc.toString(), k = keyIn(text), ch = k != null ? M.rename(text, k, newK) : null;
        if (ch) { if (ch.from !== ch.to || ch.insert) cm.dispatch({ changes: ch, userEvent: "input.props" }); ok = true; }
        seen.add(cm.state.doc);
      }
      if (ok) done++; else kept++;
      continue;
    }
    let text;
    try { text = await inv("read_note", { name: n }); } catch (_) { kept++; continue; }
    const k = keyIn(text), ch = k != null ? M.rename(text, k, newK) : null;
    if (!ch) { kept++; continue; }
    if (await saveNote(n, M.apply(text, ch))) done++; else kept++;
  }
  const ty = Props.types[lc];
  if (ty) try { await Props.setType(newK, ty); } catch (_) {}
  say("Renamed the property " + oldK + " to " + newK + " in " + done + " note" + (done === 1 ? "" : "s") + (kept ? "; " + kept + " left unchanged (invalid properties or " + newK + " already there)" : ""));
}
function tagSearch(tag) {                  // pane row / inline pill -> search "tag:<name>"
  if (!sideOpen) cmdToggleSide();
  setPane("search");
  $("sinput").value = "tag:" + tag;
  clearTimeout(searchT); runSearch();
}
// Outline: nested collapsible heading tree; click scrolls the focused
// group's view to that heading; the heading at the viewport top is .active
let tocHeads = [], ulOpen = false;
async function rOutline(n) {
  const box = $("toclist"), gen = ++tocGen;
  let heads;                               // #315: fetch first, the painted rows stay until the swap
  try { heads = n ? await inv("outline", { name: n }) : []; }
  catch (e) { if (gen === tocGen) rpDrop(box, null); throw e; }
  if (gen !== tocGen) return;              // #315: a newer render owns the pane
  tocHeads = heads;
  rpInfo = "toc:" + tocHeads.length;
  // build tree: a heading's children = following headings with a deeper level
  const build = (parent, i, minLv) => {
    while (i < tocHeads.length && tocHeads[i].level > minLv) {
      const h = tocHeads[i], lv = h.level;
      const row = document.createElement("div");
      row.className = "tocrow open"; row.dataset.line = h.line;
      row.style.paddingLeft = (6 + (lv - 1) * 12) + "px";
      row.innerHTML = '<span class="tc"></span><span class="tn"></span>';
      row.querySelector(".tn").textContent = h.text || "(untitled)";
      const kids = document.createElement("div");
      kids.className = "tockids";
      parent.appendChild(row); parent.appendChild(kids);
      i = build(kids, i + 1, lv);
      if (kids.childElementCount) {
        row.querySelector(".tc").innerHTML = CHEV;
        row.querySelector(".tc").onclick = e => {
          e.stopPropagation();
          row.classList.toggle("open"); kids.hidden = !row.classList.contains("open");
        };
      }
      row.onclick = () => tocGo(h.line);
    }
    return i;
  };
  rpSwap(box, null, JSON.stringify(["toc", n, heads]), b => {
    if (!tocHeads.length) return rEmpty(b, "No headings.");
    build(b, 0, 0);
  });
  tocSync();                               // (returns at once without headings, as before)
}
/* tocjump: the outline belongs to rLeaf (the note leaf rNote() rendered it for),
   NOT to the focused group — with the linked local graph focused, fg() is the
   graph tab (t.kind) and the old fg()-based lookup returned without jumping.
   tocLeaf() = that note leaf while it is its group's active tab, else null. */
function tocLeaf() {
  rTrack();
  if (!rLeaf) return null;
  const { g, t } = rLeaf;
  return g.tabs[g.active] === t && !t.kind ? { g, t } : null;
}
async function tocGo(line) {               // scroll + focus the heading at `line`
  const L = tocLeaf();
  if (!L) return;
  const { g, t } = L;
  if (fg() !== g) focusGroup(g);           // Obsidian 1.13.7: the active leaf moves to the note (docs/tocjump recon, shots 06,16)
  if (isLp(t.mode)) {                     // R12: source mode = lp with reveal
    await lpMove(g, line, 0, "heading");   // raw row = the heading, caret on it
    if (!Ed.revealTop(g, line)) Ed.scrollToLine(g, line);   // the heading line at the top (CM6 scroll effect)
  } else {
    const k = tocHeads.findIndex(h => h.line === line);
    const el = g.preview.querySelectorAll("h1,h2,h3,h4,h5,h6")[k];
    if (el) { g.preview.scrollTop = el.offsetTop - g.preview.offsetTop; el.setAttribute("tabindex", "-1"); el.focus(); }
  }
  tocSync();
}
function tocSync() {                       // highlight the heading at the viewport top
  if (!rightOpen || rTab !== "toc" || !tocHeads.length) return;
  const L = tocLeaf();                     // tocjump: the outline's own note, whatever is focused
  if (!L) return;
  const { g, t } = L;
  let top = 0;                             // first visible source line
  if (isLp(t.mode)) {
    top = Math.floor(Ed.topLine(g, 2) || 0);
  } else {
    const st = g.preview.scrollTop + 2, hs = g.preview.querySelectorAll("h1,h2,h3,h4,h5,h6");
    let k = -1;
    hs.forEach((el, i) => { if (el.offsetTop - g.preview.offsetTop <= st) k = i; });
    top = k >= 0 && tocHeads[k] ? tocHeads[k].line : 0;
  }
  let cur = null;
  for (const h of tocHeads) if (h.line <= top) cur = h.line; else break;
  if (cur === null) cur = tocHeads[0].line;
  for (const r of $("toclist").querySelectorAll(".tocrow"))
    r.classList.toggle("active", +r.dataset.line === cur);
  const info = "toc:" + tocHeads.length + "@" + cur;
  if (info !== rpInfo) { rpInfo = info; updateTitle(); }
}
$("main").addEventListener("scroll", tocSync, true);   // scroll doesn't bubble: capture
/* tocjump census [tj:<note>|top:<l>|car:<l>|st:<px>|ae:<where>] — the outline's
   OWN note leaf (rLeaf, the leaf rNote() renders), read whatever group is
   focused: top = first source line visible in that leaf's view (lp) or the line
   of the heading at its top (reading), car = its lp caret line (-1 none),
   st = scrollTop, ae = where DOM focus is (lp|rv = that leaf's view, g<i>:<kind>
   = another pane's group i, side|rside|body|<tag>). [tj:<note>|bg] = the leaf
   is a background tab. Only while the outline tab is showing. */
function tjTok() {
  if (!rightOpen || rTab !== "toc" || !rLeaf) return "";
  const { g, t } = rLeaf, nm = String(t.name).replace(/[[\]|]/g, "");
  if (g.tabs[g.active] !== t) return " [tj:" + nm + "|bg]";
  let top = 0, st = 0;
  if (isLp(t.mode)) {
    st = Ed.sc(g).scrollTop; top = Math.floor(Ed.topLine(g, 2) || 0);   // #125: cm.scrollDOM scrolls
  } else {
    st = g.preview.scrollTop; let k = -1;
    g.preview.querySelectorAll("h1,h2,h3,h4,h5,h6").forEach((el, i) => { if (el.offsetTop - g.preview.offsetTop <= st + 2) k = i; });
    top = k >= 0 && tocHeads[k] ? tocHeads[k].line : 0;
  }
  const car = g.lpActive ? g.lpActive.l0 : -1, a = document.activeElement;
  let ae = a ? a.tagName.toLowerCase() : "-";
  if (a && (a === g.lp || g.lp.contains(a))) ae = "lp";
  else if (a && g.preview.contains(a)) ae = "rv";
  else if (a && a.closest) {
    const p = a.closest(".pane"), h = p && p._g;
    if (h) { const x = h.tabs[h.active]; ae = "g" + (groups().indexOf(h) + 1) + ":" + (x ? x.kind || "note" : "-"); }
    else if (a.closest("#side")) ae = "side";
    else if (a.closest("#rside")) ae = "rside";
  }
  return " [tj:" + nm + "|top:" + top + "|car:" + car + "|st:" + Math.round(st) + "|ae:" + ae + "]";
}
/* tocjump geometry [tjxy:toc=<line>@x,y;...|p<i>=tabx,taby/cx,cy;...|tree=x,y|-]
   — PAINTED points the phase clicks (no literal x,y in a phase): each visible
   outline row's text centre by source line; per pane (census order) a point in the left
   third of its ACTIVE tab (a narrow tab's centre is its close button) and a point 14px inside the bottom-left of its content;
   a blank point in the file explorer: below its last row, else the header's
   reserved blank slot (- if neither is painted). */
// census refresh for [tj:ae]: a click on a non-focusable surface (the explorer) blurs
// the editor without any handler that repaints the title — the token would go stale.
document.addEventListener("focusout", () => { if (rightOpen && rTab === "toc") setTimeout(updateTitle, 0); }, true);
function tjxyTok() {
  if (!rightOpen || rTab !== "toc") return "";
  const c = r => Math.round(r.left + r.width / 2) + "," + Math.round(r.top + r.height / 2);
  const rows = [...document.querySelectorAll("#toclist .tocrow")].filter(r => r.getClientRects().length)
    .map(r => r.dataset.line + "@" + c(r.querySelector(".tn").getBoundingClientRect()));
  const ps = [...document.querySelectorAll("#main .pane")].map((p, i) => {
    const a = p.querySelector(".tabs .tab.active"), r = p._g && p._g.content ? p._g.content.getBoundingClientRect() : null;
    const ar = a ? a.getBoundingClientRect() : null;   // tab point = left third: the centre of a narrow tab is its close button
    return "p" + (i + 1) + "=" + (ar ? Math.round(ar.left + Math.min(18, ar.width / 3)) + "," + Math.round(ar.top + ar.height / 2) : "-") + "/" + (r ? Math.round(r.left + 14) + "," + Math.round(r.bottom - 14) : "-");
  });
  const tr = $("tree"), T = tr.getBoundingClientRect();
  let lb = T.top;
  for (const e of tr.querySelectorAll("*")) { const r = e.getBoundingClientRect(); if (r.height && r.bottom > lb) lb = r.bottom; }
  const hs = document.querySelector("#pane-files .hslot"), H = hs ? hs.getBoundingClientRect() : null;   // a full tree has no blank: the explorer header's reserved blank slot, a no-op click inside the pane
  const tree = T.bottom - lb > 24 ? Math.round(T.left + T.width / 2) + "," + Math.round((lb + T.bottom) / 2)
    : H && H.width ? c(H) : "-";
  return " [tjxy:toc=" + rows.join(";") + "|" + ps.join(";") + "|tree=" + tree + "]";
}
/* ux-4: left sidebar drag-resize (clamped 150-600, ribbon is 44px);
   width persisted as sidebar_w in ~/.opensidian.json on mouseup */
$("ldiv").onmousedown = e => {
  e.preventDefault();
  let w = 0;
  const move = ev => {
    w = Math.max(150, Math.min(600, ev.clientX - 44 + 3));
    $("side").style.width = w + "px";
  };
  const up = () => {
    window.removeEventListener("mousemove", move);
    window.removeEventListener("mouseup", up);
    if (w) inv("set_sidebar_w", { w }).catch(() => {});
    updateTitle();                         // gh-icons #21: republish the sidebar geometry ([ghw:]) the drag changed
  };
  window.addEventListener("mousemove", move);
  window.addEventListener("mouseup", up);
};
$("rdiv").onmousedown = e => {             // resizable divider (clamped 140-600)
  e.preventDefault();
  const move = ev => {
    const w = Math.max(140, Math.min(600, window.innerWidth - ev.clientX - 3));
    $("rside").style.width = w + "px";
  };
  const up = () => {
    window.removeEventListener("mousemove", move);
    window.removeEventListener("mouseup", up);
    updateTitle();                         // gh-icons #21: republish the sidebar geometry ([ghw:]) the drag changed
  };
  window.addEventListener("mousemove", move);
  window.addEventListener("mouseup", up);
};
const SPANES = { files: "pane-files", search: "pane-search", bm: "pane-bm" };
function setPane(p) {
  sidePane = p;
  if (revealInfo) {                        // bmmenu: the reveal ring is a pointer, not a selection — a pane switch drops it
    revealInfo = "";
    document.querySelectorAll("#tree .trow.revealed").forEach(r => r.classList.remove("revealed"));
  }
  for (const [k, id] of Object.entries(SPANES)) {
    $(id).hidden = k !== p;
    $("stab-" + k).classList.toggle("active", k === p);
  }
  if (PVHOST) PVHOST.sideHide("left");    // plugin-views: a plugin view's pane in the left sidebar hides
  if (p === "search") $("sinput").focus();
  if (p === "bm") refreshBm();               // re-read: disk is the truth
  updateTitle();
}

/* ============ R25.13a..m — CLICKING A SEARCH RESULT ============
   Every rule below was MEASURED against Obsidian 1.13.7 first; the measurements,
   with a shot each, are docs/recon-srclick/README.md (C1-C12) and the rules
   they produced are R25.13a-m in docs/requirements.md. Nothing here is a guess:
   what Obsidian does that we do not yet do is listed LATER in that README, not
   approximated.

   The one non-obvious fact, and the reason the payload grew an `offset`
   (src-tauri/src/main.rs, search_hits_carry_absolute_utf16_offsets): Obsidian
   records a hit as an ABSOLUTE CHARACTER OFFSET into the file as indexed, not
   as a line number and not as a string to re-find. Delete five lines above a
   match and Obsidian jumps to the same offset, which is now other text (C12,
   shots 58-61). So the frontend NEVER re-searches the buffer — a second search
   that can disagree with the first is exactly the bug the brief forbids — it
   maps the backend's offset into the current text and lands wherever it lands.

   The decoration (R25.13d) is stored as offsets on the VIEW, not as a class in
   the DOM and not behind a timer (R25.13f: it survives blur, arrow keys,
   typing, undo and tab switches, measured in shots 19-25). The view is the
   per-tab object, so "the editor instance going away" — the tab takes another
   file, the tab is closed — drops it exactly as measured, with no bookkeeping. */
const SC_MARK = "is-flashing";
let scInfo = "";                           // census [sc:...] — the last jump, as it happened
function scView(g) { return g && g.view ? g.view : null; }
function scHits(g) {                       // the live decoration set, or [] once the view holds another note
  const v = scView(g);
  return v && v.scHl && v.scNote === curOf(g) ? v.scHl : [];
}
// the cheap guard editor.js asks on every keystroke before paying for offOf
function scLive(g) { const v = scView(g); return !!(v && v.scHl && v.scHl.length); }
function scSet(g, list) {                  // R25.13e: the next result click REPLACES the set, never accumulates
  const v = scView(g);
  if (!v) return;
  v.scHl = (list || []).filter(h => h && h.len > 0);
  v.scNote = curOf(g);
  scMarks(g);
}
function scClear(g) {                      // R25.13f: a pointer click in that editor, or the next result click
  const v = scView(g);
  if (!v || !(v.scHl && v.scHl.length)) return;
  v.scHl = [];
  scMarks(g);
  updateTitle();
}
/* R25.13d "a range that follows subsequent edits": the offsets are mapped
   through the splice at Ed.replace — the single edit choke point — the way a
   cm6 range is mapped, so typing above the match moves it and typing inside it
   grows it. Called from editor.js by name, the same way it calls updateTitle. */
function scShift(g, from, to, ins) {
  const v = scView(g);
  if (!v || !(v.scHl && v.scHl.length)) return;
  const d = ins - (to - from);
  // issue #174: both ends are NON-inclusive, as stock 1.13.7 maps its flash: a pure insert AT the start
  // pushes the start along (text typed right before the match stays outside), one at the end stays outside
  const map = (p, start) => (p < from || (p === from && (!start || from < to)) ? p : p >= to ? p + d : start ? from : from + ins);
  v.scHl = v.scHl.map(h => {
    const a = map(h.off, true), b = map(h.off + h.len, false);
    return { off: a, len: Math.max(0, b - a) };
  }).filter(h => h.len > 0);
}
/* absolute UTF-16 offset -> {l,c}, CLAMPED to the document end (R25.13m: an
   offset past the end lands at the end, with no highlight and no crash). */
function scLC(g, off) {
  const L = Ed.lines(g);
  let o = Math.max(0, off);
  for (let l = 0; l < L.length; l++) {
    if (o <= L[l].length) return { l, c: o };
    o -= L[l].length + 1;                  // + the newline this line ends with
  }
  const last = Math.max(0, L.length - 1);
  return { l: last, c: (L[last] || "").length };
}
/* R25.13f/m: this runs on EVERY keystroke while a decoration is live (from
   lpRender and from scheduleSave). The R17 painter did DOM surgery on the row
   the caret was in and had to put the caret back (ZCDIRTY, box 12:54); the CM6
   painter is a decoration set (Ed.hl "sc"), which never touches the document
   or the selection, so there is nothing to restore. */
function scMarks(g) { scPaint(g); }
/* paint the set as ONE decoration range per hit: CM6 splits a range that
   straddles a rendered <strong> into two spans itself. Only the lp surface is
   painted — R25.13k measured that Obsidian paints NO highlight in the reading
   renderer; the preview unwrap below clears what an older build left there. */
function scPaint(g) {
  if (g.preview) for (const m of [...g.preview.querySelectorAll("span." + SC_MARK)]) {
    const p = m.parentNode;
    if (!p) continue;
    while (m.firstChild) p.insertBefore(m.firstChild, m);
    p.removeChild(m);
    p.normalize();
  }
  if (!g.lp) return;
  const hs = scHits(g), t = g.active >= 0 ? g.tabs[g.active] : null;
  const on = hs.length && t && !t.kind && isLp(t.mode);
  Ed.hl(g, "sc", on ? hs.map((h, i) => ({ from: h.off, to: h.off + h.len, cls: SC_MARK, fh: i })) : []);
}
/* R25.13c: the match is CENTRED — measured at a 349 px offset in a 718 px
   viewport, independent of note length — and the scroll is a SINGLE-FRAME JUMP
   (a 60 Hz frame sampler saw exactly one scrollTop change, shots 15-18). The
   clamp is the scroller's own range: no overscroll is invented. */
function scCenter(sc, top, h) {
  if (!sc) return;
  sc.scrollTop = Math.max(0, Math.min(top - (sc.clientHeight - h) / 2,
                                      Math.max(0, sc.scrollHeight - sc.clientHeight)));
}
/* the jump itself. `hits` = the occurrences to decorate (one for a hit row,
   every occurrence in the note for a group header, R25.13b); hits[0] is the
   one jumped to. */
async function scJump(g, hits) {
  const t = g.active >= 0 ? g.tabs[g.active] : null;
  if (!t || t.kind || !hits.length) return;
  const h0 = hits[0], p = scLC(g, h0.offset);
  if (t.mode === "reading") {
    // R25.13k: a hit click NEVER changes the view mode. In reading mode Obsidian
    // scrolls the PREVIEW renderer to centre the occurrence and does nothing
    // else — no highlight, no caret (shots 51-53). The preview's text offsets
    // are the rendered ones, so the occurrence is located with the find bar's
    // own reading-view segment map (fRSegs) rather than with a source offset.
    scSet(g, []);
    const el = scPreviewEl(g, h0);
    if (el) scCenter(g.preview, el.offsetTop - g.preview.offsetTop, el.offsetHeight);
    scInfo = "sc:" + curOf(g) + "@read|hl:0|top:" + Math.round(g.preview.scrollTop);
    updateTitle();
    return;
  }
  scSet(g, hits.map(h => ({ off: h.offset, len: h.len })));
  // R25.13l: ONE COLLAPSED caret at the first character of the match — the
  // match is never selected, and a selection that was live is replaced by it.
  await lpMove(g, p.l, p.c, "search");
  scMarks(g);                              // the caret move re-rendered the touched rows
  const row = Ed.rowAt(g, p.l);
  // The four numbers R25.13c's rule is MADE of, published beside the result it
  // produced: the smoke phase recomputes
  //   clamp(rowTop - (clientHeight - rowHeight)/2, 0, scrollHeight - clientHeight)
  // and compares it to the scrollTop that was actually set, so "the match is
  // CENTRED, clamped to the scroller's own range" is an arithmetic assertion
  // rather than a screenshot — and the two clamped ends (a match above the
  // first half-viewport, a match on the last line) are distinguishable from a
  // jump that simply did not scroll. Row heights differ per line, so they are
  // MEASURED here and never assumed by the phase.
  // a cm-line's offsetParent is .cm-editor (position: relative), not the scroller's:
  // its top in scroller CONTENT coordinates is read from the two boxes
  // An off-screen line has no cm-line yet (CM6 draws only its viewport), so the
  // geometry comes from CM6's height map (lineBlockAt covers undrawn lines); once
  // the scroll has drawn it, the block is re-read from the measured DOM and the
  // centring corrected if the estimate differed.
  // #125/#137: cm.scrollDOM is the scroller, and the centring is CM6's own snapshot
  // effect — scrollTop = lineBlockAt(line).top - ym, set INSIDE CM6's measure loop on
  // the heights it measured that frame — instead of a px write to g.lp that the next
  // measure of the estimated lines it scrolled past could move.
  const cm = Ed.cm(g), sc = Ed.sc(g);
  const geo = () => {
    const r = Ed.rowAt(g, p.l);
    if (r) return [r.getBoundingClientRect().top - sc.getBoundingClientRect().top - sc.clientTop + sc.scrollTop, r.offsetHeight];
    if (!cm || p.l + 1 > cm.state.doc.lines) return [-1, -1];
    const b = cm.lineBlockAt(cm.state.doc.line(p.l + 1).from);
    return [cm.documentTop + b.top - sc.getBoundingClientRect().top - sc.clientTop + sc.scrollTop, b.height];
  };
  const centre = (top, h) => {   // R25.13c: clamp(rowTop - (clientHeight - rowHeight)/2, 0, max)
    const T = Math.max(0, Math.min(top - (sc.clientHeight - h) / 2, Math.max(0, sc.scrollHeight - sc.clientHeight)));
    if (!cm) { sc.scrollTop = T; return; }
    // ym = blockTop - T, blockTop in CM6 document coordinates = top - off
    cm.dispatch({ effects: Ed.snapFx(cm, cm.state.doc.line(p.l + 1).from, top - Ed.scOff(cm) - T) });
  };
  let [rt, rh] = geo();
  if (rh >= 0) centre(rt, rh);
  if (cm && rh >= 0) {
    // the effect lands in CM6's next measure: wait for it (and the paint), then re-read the
    // block on the measured DOM and re-centre once if the estimate differed
    await new Promise(res => cm.requestMeasure({ key: "osScJump", read: () => null, write: () => res() }));
    await new Promise(res => requestAnimationFrame(() => res()));
    const [rt2, rh2] = geo();
    if (rh2 >= 0 && (Math.round(rt2) !== Math.round(rt) || Math.round(rh2) !== Math.round(rh))) {
      rt = rt2; rh = rh2; centre(rt, rh);
      await new Promise(res => cm.requestMeasure({ key: "osScJump", read: () => null, write: () => res() }));
    }
  }
  scInfo = "sc:" + curOf(g) + "@" + p.l + "." + p.c + "|hl:" + scHits(g).length +
           "|top:" + Math.round(sc.scrollTop) +
           "|vp:" + Math.round(sc.clientHeight) + "x" + Math.round(sc.scrollHeight) +
           "|row:" + Math.round(rt) + "x" + Math.round(rh);
  updateTitle();
}
/* the reading-view block holding a hit: the rendered text is not the source
   text, so the occurrence is found by its INDEX among the note's hits (the
   n-th match in document order), never by a second search of the buffer. */
function scPreviewEl(g, h) {
  if (!g.preview) return null;
  const { segs } = fRSegs(g.preview);
  let k = h.nth || 0;
  const q = (h.text || "").toLowerCase();
  if (!q) return g.preview.firstElementChild;
  for (const s of segs) {
    const low = (s.n.nodeValue || "").toLowerCase();
    let i = low.indexOf(q);
    while (i >= 0) {
      if (k === 0) {
        const e = s.n.parentElement;
        return e ? (e.closest("p,li,h1,h2,h3,h4,h5,h6,blockquote,pre,td") || e) : null;
      }
      k--;
      i = low.indexOf(q, i + 1);
    }
  }
  return null;
}
/* R25.13a: a hit click loads the file into the ACTIVE tab, replacing whatever
   it held. No tab is created and a tab that already holds that file elsewhere
   is NEITHER reused NOR focused (shots 04-10). R25.13i: Ctrl+click and MIDDLE
   click open a NEW tab in the active group and activate it; Shift+click and
   Alt+click are plain clicks; every variant performs the full jump.
   Ctrl+Alt+click (Obsidian: a new split pane) is LATER — see the README. */
async function scOpen(g, note, ev) {
  const newTab = !!(ev && (ev.ctrlKey || ev.metaKey || ev.button === 1)) && !(ev && ev.altKey);
  if (newTab) {
    await flushSave(g);
    // #173: the new tab goes DIRECTLY RIGHT of the active one (openNewTab's contract), not at the far end — stock
    // 1.13.7: cfA,cfB*,cfC,cfD + Ctrl/middle-click a cfC match -> cfA,cfB,cfC*,cfC,cfD. An insert without splice:
    // the tabclose census (main.rs tabclose_every_removal_path_names_a_cause) counts every g.tabs splice as a removal.
    const at = g.active >= 0 ? g.active + 1 : g.tabs.length, nt = mkTab(note);
    g.tabs.push(nt); g.tabs.copyWithin(at + 1, at); g.tabs[at] = nt;
    g.active = at;
    await loadActive(g);
    return;
  }
  const t = g.active >= 0 ? g.tabs[g.active] : null;
  if (t && !t.kind && curOf(g) === note) { await flushSave(g); return; }  // already here: R25.13m still flushes
  await navigate(g, note);                 // replaces the ACTIVE tab, appends when there is none
}
/* the handler the rows and the group headers share. `hits` are this note's
   hits in document order; `one` = the clicked occurrence, or null for the
   group header, which jumps to the FIRST hit and decorates EVERY occurrence
   in that note (R25.13b, shots 11-13). */
async function scClick(ev, note, hits, one) {
  const g = fg();
  if (!g) return;
  const set = one ? [one] : hits;
  await scOpen(g, note, ev);
  await scJump(g, set);
}
/* the index of a hit among the hits of ITS note, in document order. The
   reading renderer has no source offsets, so this ordinal is the only honest
   way to point at the same occurrence there (R25.13k). */
function scNth(hits, h) {
  let k = 0;
  for (const x of hits) {
    if (x === h) return k;
    if (x.note === h.note && x.len > 0) k++;
  }
  return 0;
}

/* R9.3 search pane: debounced rust search(query), grouped by note.
   census [sr:N] (total hits) while the search pane is showing a query. */
let searchCount = -1;                       // -1 = no query -> no [sr:] flag
let searchT = null, searchSeq = 0, searchT0 = -1, searchSp = null;   // searchSp: R18 search_type span of the latest keystroke
async function runSearch() {
  const q = $("sinput").value.trim();
  const seq = ++searchSeq;                  // stale-response guard
  const box = $("sresults");
  if (!q) {
    searchCount = -1; box.textContent = ""; updateTitle();
    otel.paint(searchSp, { hits: 0 }); searchSp = null; return;
  }
  const st0 = searchT0 >= 0 ? searchT0 : perf.now(); searchT0 = -1;
  const [hits, cvh] = await Promise.all([inv("search", { query: q }), cvSearch(q).catch(() => [])]);   // cvf-links CVR-A-101: + canvas text cards
  if (seq !== searchSeq) { otel.cancel(searchSp); return; }
  searchCount = hits.length + cvh.length;
  box.textContent = "";
  if (!hits.length && !cvh.length) {
    const d = document.createElement("div");
    d.className = "sempty"; d.textContent = "No results.";
    box.appendChild(d);
  }
  const ql = q.toLowerCase();
  let curNote = null;
  for (const h of hits) {                   // hits arrive ordered by note
    if (h.note !== curNote) {
      curNote = h.note;
      const n = curNote, grp = document.createElement("div");
      grp.className = "sgroup"; grp.textContent = n;
      const c = document.createElement("span");
      c.className = "scount";
      c.textContent = "(" + hits.filter(x => x.note === n).length + ")";
      grp.appendChild(c);
      // R25.13b: the note-name row opens the note AND jumps to its FIRST hit,
      // with EVERY occurrence in that note decorated.
      const nh = hits.filter(x => x.note === n)
                     .map(x => ({ offset: x.offset, len: x.len, nth: scNth(hits, x), text: q }));
      grp.onclick = ev => scClick(ev, n, nh, null);
      box.appendChild(grp);
    }
    const note = h.note, row = document.createElement("div");
    row.className = "shit"; row.title = h.snippet;
    const at = h.snippet.toLowerCase().indexOf(ql);  // highlight first hit
    if (at >= 0) {
      row.append(h.snippet.slice(0, at));
      const m = document.createElement("mark"); m.className = "search-result-file-matched-text";   // #323: stock match class
      m.textContent = h.snippet.slice(at, at + q.length);
      row.appendChild(m);
      row.append(h.snippet.slice(at + q.length));
    } else row.textContent = h.snippet;     // name-hit snippet may differ in case
    // R25.13a/d/e: the clicked occurrence, and ONLY it, is decorated. The row
    // carries the backend's absolute offset (R25.13m) — the frontend never
    // re-finds the text. `nth` is its index among this note's hits, which is
    // how the reading renderer locates the same occurrence (R25.13k).
    const one = { offset: h.offset, len: h.len, nth: scNth(hits, h), text: q };
    row.onclick = ev => scClick(ev, note, [one], one);
    // R25.13i: MIDDLE click opens a new tab. mousedown prevents the paste-on-
    // middle-click default; the open runs on auxclick, where button === 1.
    row.onmousedown = ev => { if (ev.button === 1) ev.preventDefault(); };
    row.onauxclick = ev => { if (ev.button === 1) { ev.preventDefault(); scClick(ev, note, [one], one); } };
    box.appendChild(row);
  }
  // cvf-links CVR-A-101: canvases whose text cards match, after the notes; a row opens the canvas
  for (const c of [...new Set(cvh.map(h => h.canvas))]) {
    const mine = cvh.filter(h => h.canvas === c), grp = document.createElement("div");
    grp.className = "sgroup"; grp.textContent = c;
    const k = document.createElement("span");
    k.className = "scount"; k.textContent = "(" + mine.length + ")";
    grp.appendChild(k);
    grp.onclick = () => openCanvas(c);
    box.appendChild(grp);
    for (const h of mine) {
      const row = document.createElement("div");
      row.className = "shit"; row.title = h.snippet;
      const w = q.toLowerCase().split(/\s+/)[0], at = h.snippet.toLowerCase().indexOf(w);
      if (at >= 0) {
        row.append(h.snippet.slice(0, at));
        const m = document.createElement("mark"); m.className = "search-result-file-matched-text";   // #323: stock match class
        m.textContent = h.snippet.slice(at, at + w.length);
        row.appendChild(m);
        row.append(h.snippet.slice(at + w.length));
      } else row.textContent = h.snippet;
      row.onclick = () => openCanvas(c);
      box.appendChild(row);
    }
  }
  updateTitle();
  perf.mark("search", st0, { q_len: q.length, hits: hits.length });
  otel.paint(searchSp, { hits: hits.length }); searchSp = null;   // R18 search_type: keystroke -> results painted
}
/* [srg:<centre x>|Q<y>|G<y>|H<y>|H<y>…] — the PAINTED geometry of the search
   pane, in paint order: `Q` the query input, `G` a note-name group row, `H` a
   hit row, each y the element's centre in window coordinates. Same idea as
   [bmg:] for the bookmark rows and [mgy:] for menu rows, and for the same
   reason: the srclick phase clicks the row it MEASURED, never a y computed
   from a padding it read off a stylesheet. A row scrolled out of the #sresults
   viewport publishes y = -1 rather than a coordinate a click would miss, so
   "the row is reachable" is a census fact and not an assumption.
   ONE x for all of them: #sinput and the rows are the same full-width column
   of the pane, so the results box's centre is inside every one of them — and
   the phase needs the input's coordinate too, because "the decoration survives
   BLUR" (R25.13f) is a pointer click OUTSIDE that editor, which has to land
   somewhere that is not another result row.
   Emitted only while the search pane shows a query ([sr:] is showing). */
function srGeom() {
  const box = $("sresults");
  if (!box) return "";
  const rows = box.querySelectorAll(".sgroup, .shit");
  if (!rows.length) return "";
  const b = box.getBoundingClientRect();
  const parts = [];
  const qi = $("sinput");
  if (qi) {
    const a = qi.getBoundingClientRect();
    parts.push("Q" + Math.round(a.top + a.height / 2));
  }
  for (const r of rows) {
    const a = r.getBoundingClientRect();
    const cy = Math.round(a.top + a.height / 2);
    const vis = a.top >= b.top - 1 && a.bottom <= b.bottom + 1;
    parts.push((r.className === "sgroup" ? "G" : "H") + (vis ? cy : -1));
  }
  return " [srg:" + Math.round(b.left + b.width / 2) + "|" + parts.join("|") + "]";
}

/* R9.4 bookmarks: tree-row context menu toggles; rust persists the tree in
   vault/.obsidian/bookmarks.json (Obsidian's own file, R4X.10). census [bm:N] while the pane shows —
   N counts the .bmrow nodes actually PAINTED in #bmlist, so an assertion on
   it fails if renderBm() stops repainting even while the model is correct.

   bmfolder (R4X.*, docs/bookmark-groups.md): the list is a TREE now. The pane
   paints `bookmark_rows()` — a PRE-ORDER vector of {kind,depth,name,label}, one
   entry per painted row, in the same order as the file on disk — so the UI never
   walks a tree and cannot invent an order the file does not have. Every
   structural command is addressed by the row's INDEX into that vector, never by
   title: two sibling groups may carry the same title (measured on Obsidian,
   docs/recon-bmfolder/05-nest.png), so a title is not a key.
   bmCache stays the FLAT name list every other caller asks `includes()` of
   (tab menu, note menu, R9.6 rename) — derived from bmTree, never fetched. */
let bmCache = [];                         // the `f` rows' names, pre-order (== list_bookmarks)
let bmTree = [];                          // the PAINTED rows: [{kind:"f"|"g", depth, name, label}]
let bmRenaming = null;                    // row index whose label is an inline editor (Obsidian's Rename, 07-nest-named.png)
/* collapseall R1/R6: the COLLAPSED bookmark groups, keyed by the group's title
   path from the top level ("Work\u001fInner"). IN MEMORY ONLY, like the explorer's
   `collapsed` Set: Obsidian keeps its folds in Electron localStorage
   ("<vaultId>-bookmarks-folds"), never in bookmarks.json (recon-bmcollapse Q1-Q5),
   and R2 forbids a fold from writing that file — so nothing here calls inv().
   Persisting the folds is todo id:bmcollapsebuild (spec R6). A group not in the
   set paints EXPANDED (M5: an unrecorded group is expanded). */
let bmFolds = new Set();
let bmEdit = null;                        // the open Edit bookmark modal: {ix, name, opts}
let revealInfo = "";                      // bmmenu: [bmrv:<name>] after "Reveal file in navigation" (bmReveal), cleared by setPane
const BM_INDENT = 17;                     // px per depth level — matched to Obsidian's indent (14-saved.png), icon and label both shift
const BM_PAD = 12;                        // .bmrow's own left padding (style.css), depth 0
const bmRows = () => document.querySelectorAll("#bmlist .bmrow").length;
/* collapseall: a row inside a collapsed group stays IN the DOM (class .bmhide,
   display:none) so row i is still bmTree[i] for the drag machine and [bm:]/[bmn:]/
   [bmt:] keep describing the whole rendered model ([bmdesync:] stays meaningful).
   What the user can SEE is [bmvis:<n>]; geometry tokens read visible rows only. */
const bmVisRows = () => Array.from(document.querySelectorAll("#bmlist .bmrow:not(.bmhide)"));
/* R20.6: the LABELS the user can actually read, taken from the painted rows in
   paint order. A count alone passes a renderBm() that paints the right NUMBER of
   wrong rows, so [bmn:] is what proves the pane tracks disk. '|' and ']' are
   stripped so a note named with a separator cannot forge a census token.
   Group rows are painted rows, so they count in [bm:] and name themselves in
   [bmn:] — R20.6/R20.7 keep their meanings exactly, there are simply more rows. */
const bmNames = () => Array.from(document.querySelectorAll("#bmlist .bmrow"))
  .map(r => r.textContent.replace(/[|\]]/g, "")).join("|");
/* R4X.5 [bmt:<kind><depth>|…] — the painted TREE SHAPE, one field per row in
   paint order, positionally parallel to [bmn:]: a driver reads shape and labels
   off the same index. Read off the DOM (the class and the row's own data-bmd),
   not off bmTree, for the reason [bm:] is: a model that is right while the pane
   paints something else is the bug this token exists to catch. */
const bmShape = () => Array.from(document.querySelectorAll("#bmlist .bmrow"))
  .map(r => (r.classList.contains("bmgrp") ? "g" : "f") + (r.dataset.bmd || "0")).join("|");
/* R4X.6 [bmi:<px>] — the painted INDENT STEP, measured between the SHALLOWEST
   and DEEPEST painted row's content (the icon, which Obsidian shifts too) and
   divided by the depth difference. A class that is applied but paints no offset
   passes [bmt:] and fails this. Empty when fewer than two depths are painted. */
function bmIndentTok() {
  const k = bmVisRows();
  let lo = null, hi = null;
  for (const r of k) {
    const ic = r.querySelector(".bmic");
    if (!ic) continue;
    const e = { d: Number(r.dataset.bmd || 0), x: ic.getBoundingClientRect().left };
    if (lo === null || e.d < lo.d) lo = e;
    if (hi === null || e.d > hi.d) hi = e;
  }
  if (!lo || !hi || hi.d === lo.d) return " [bmi:]";
  return " [bmi:" + Math.round((hi.x - lo.x) / (hi.d - lo.d)) + "]";
}
/* R4X.8 [bmren:<text in the inline editor>] — Rename opens an editor IN the row
   and the model is untouched until Return (Obsidian: the dump still says "Untitled
   group" while the box reads "Inner", 07-nest-named.png -> 08-nest-commit.png).
   Without this token a phase cannot tell "the editor is open" from "the rename
   already committed", which is exactly the difference Obsidian draws. */
const bmRenTok = () => (bmRenaming === null ? "" :
  " [bmren:" + String(($("bmren") && $("bmren").value) || "").replace(/[|\]]/g, "") + "]");
function bmSync() {                        // the flat view every non-pane caller uses
  bmCache = bmTree.filter(r => r.kind === "f" && !r.path && !r.graph).map(r => r.name);   // issue #44/#31: a PDF, canvas, plugin-file or graph row is no note name (== list_bookmarks)
}
const BM_ICON_FILE = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M6 3h12v18l-6-4.5L6 21z"/></svg>';
// a group row carries a CHEVRON where a file row carries its bookmark glyph, at
// the same slot and the same depth (14-saved.png). It points DOWN when expanded;
// .bmfold on the row rotates it to point RIGHT (collapseall R1, style.css).
const BM_ICON_GROUP = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M6 9l6 6 6-6"/></svg>';
function renderBm() {
  const box = $("bmlist");
  box.textContent = "";
  box.oncontextmenu = e => { if (e.target === box) bmPaneMenu(e); };   // the pane BACKGROUND: Obsidian's one-item "New group" (02-emptymenu.png)
  if (!bmTree.length) {
    const d = document.createElement("div");
    d.className = "sempty"; d.textContent = "No bookmarks.";
    d.oncontextmenu = e => bmEmptyMenu(e);   // bmmenu: Obsidian's one-item "New group" menu, disabled on THIS line — see bmEmptyMenu
    box.appendChild(d);
  }
  const anc = [];                          // collapseall: the open ancestor chain {depth, key, folded}
  bmTree.forEach((r, ix) => {              // pre-order == file order == paint order
    const row = document.createElement("div");
    const grp = r.kind === "g";
    while (anc.length && anc[anc.length - 1].depth >= r.depth) anc.pop();
    const hide = anc.some(a => a.folded);  // inside ANY collapsed ancestor: in the DOM, not painted
    const key = grp ? anc.map(a => a.name).concat(r.name).join("\u001f") : null;
    const folded = grp && bmFolds.has(key);
    if (grp) anc.push({ depth: r.depth, name: r.name, folded });
    row.className = "bmrow" + (grp ? " bmgrp" : "") + (folded ? " bmfold" : "") + (hide ? " bmhide" : "");
    if (grp) row.dataset.bmk = key;
    if (grp && r.ctime) row.dataset.bmid = "item-" + r.ctime;   // treefold: stock's fold id, read by [tfold:]
    row.dataset.bmd = String(r.depth);
    row.style.paddingLeft = (BM_PAD + r.depth * BM_INDENT) + "px";   // content shifts, background still spans the pane (14-saved.png)
    row.title = r.name;
    const s = document.createElement("span");
    s.className = "bmic " + (grp ? "bmchev" : "bmstar");             // svg, not ★/▾ — headless fonts lack the glyphs
    s.innerHTML = grp ? BM_ICON_GROUP : BM_ICON_FILE;
    row.appendChild(s);
    if (ix === bmRenaming) {               // Rename: an editor INSIDE the row's ring, model untouched until Return (issue #101: file rows too, 06-rename.png)
      const inp = document.createElement("input");
      inp.id = "bmren"; inp.className = "bmren";
      inp.value = grp ? r.name : (r.label ?? r.name.split("/").pop());   // a file row edits its DISPLAY title (stock: the painted label, selected)
      inp.spellcheck = false; inp.autocomplete = "off";
      inp.onclick = e => e.stopPropagation();
      inp.oninput = () => updateTitle();
      inp.onblur = () => { if (bmRenaming === ix) { bmRenaming = null; renderBm(); } };   // blur is not a commit: only Return is (08-nest-commit.png)
      inp.onkeydown = e => {
        e.stopPropagation();               // a group title may contain any chord the global keymap owns
        if (e.key === "Enter") { e.preventDefault(); (grp ? bmGroupRenameCommit(ix, inp.value) : bmTitleCommit(ix, inp.value)); }
        else if (e.key === "Escape") { e.preventDefault(); bmRenaming = null; renderBm(); }
      };
      row.appendChild(inp);
    } else {
      // R4X.17: the backend computes the painted label by Obsidian's measured rule
      // (title when typed, else basename — recon-bmcompat 30-afterinject.png);
      // r.name stays the full extensionless name the click opens by.
      row.append(r.label ?? (grp ? r.name : r.name.split("/").pop()));
    }
    // a GROUP row opens nothing — a click on its chevron, label or row background
    // TOGGLES its fold (collapseall R1, M5 / recon-bmcollapse). A FILE row opens.
    const open = e => bmOpenRow(r, e);    // issue #44: a PDF bookmark opens the PDF view; #31: a graph / canvas / plugin file its own view
    row.onclick = grp ? () => { if (bmClickEaten()) return; bmFoldToggle(key); }
                      : e => { if (bmClickEaten()) return; open(e); };   // bmdrag: a drop's click opens nothing; opentab REQ-2/3/5/7
    if (!grp) row.onauxclick = e => { if (e.button === 1) { e.preventDefault(); open(e); } };   // opentab REQ-6
    row.oncontextmenu = e => (grp ? bmGroupMenu(e, ix, r.name) : bmRowMenu(e, r.name, ix));
    row.addEventListener("mousedown", e => bmDragStart(e, ix));   // bmdrag: every row drags, groups included (recon case 5)
    box.appendChild(row);
  });
  if (bmRenaming !== null) { const i = $("bmren"); if (i) { i.focus(); i.select(); } }
  updateTitle();
}
/* sidefont: [sfont:t<px>b<px>r<px>] — the COMPUTED font-size of the first
   explorer .trow, bookmark .bmrow and right-strip .rlist row in the DOM ("-"
   when that kind has no row rendered). Read off getComputedStyle, not off the CSS
   text, so a theme or a stray rule that overrides --sidebar-font-size shows up
   here. The gate phase `sfont` asserts t==b==13 (recon Q1) and r==t. */
function sfontTok() {
  const fs = sel => {            // first row IN THE DOM: Files and Bookmarks share one slot, so
    const el = document.querySelector(sel);   // one of the two is always [hidden] — computed style still resolves there
    return el ? Math.round(parseFloat(getComputedStyle(el).fontSize)) : "-";
  };
  return " [sfont:t" + fs("#tree .trow") + "b" + fs("#bmlist .bmrow") + "r" + fs(".rlist > :not(.rempty)") + "]";
}
/* listlinks (docs/listlinks/recon.md REQ-n): [lstl:k=v,...] the reading-view
   list/link geometry of the listlinks fixture, read off the live DOM — only
   while the focused leaf is READING a note whose preview carries the fixture's
   body h1 "Lists of links" ("" otherwise, so it costs nothing elsewhere).
   x values are relative to the li's TEXT x (left of its first painted glyph,
   a Range rect — what the recon measured against); pseudo-element boxes
   (bullet, ordered marker, indent guide) come from getComputedStyle's
   RESOLVED left/right/width of the positioned ::before against the li/ul box.
   "-" = not measurable (missing element / auto inset) — the phase dies on it. */
/* goal anudefault — [tyw:] R15 typography WANT values, read off the live DOM of
   the typo fixture (docs/fixtures/typo.md) in whichever view shows it. Phase
   typo compares its pixel measurements against these, never against typed
   numbers: change a token, a theme or a font and the expectation follows.
   Keys match scripts/typo-measure.sh output. Absolute client px for x keys
   (*X_ABS, the phase subtracts its measured h1 ink x), ink-adjusted with the
   glyph's own bearing (canvas measureText at the element's computed font);
   caps = actualBoundingBoxAscent of "H"/"P"; boxes = border-box rects. */
/* caret-color: [ccl:car=<r.g.b>|cur=<r.g.b>|drop=<r.g.b>|bg=<r.g.b>] the caret colours a
   theme resolves to in the focused editor (else the focused pane's): car = computed
   caret-color of .cm-content (the native caret this editor paints), cur / drop = the
   border-left-color of a .cm-cursor and a .cm-dropCursor probe (display:none, removed
   at once) inside that editor's .cm-scroller — where CM6's drawn and drop cursors live,
   so the probe meets the same rules they would — and bg = the content's background
   composited down to the first opaque ancestor, as painted. The probe result is cached
   per (caret-color, bg) so a title update does not touch the DOM while nothing changed. */
let cclKey = "", cclProbe = "";
function cclTok() {
  const ed = document.querySelector(".cm-editor.cm-focused") || document.querySelector("#main .pane.focused .cm-editor");
  const ct = ed && ed.querySelector(".cm-content"), sc = ed && ed.querySelector(".cm-scroller");
  if (!ct || !sc) return "";
  const c3 = s => { const m = (s || "").match(/[\d.]+/g) || [], k = /^color\(/.test(s || "") ? 255 : 1; return m.length >= 3 ? m.slice(0, 3).map(v => Math.round(+v * k)).join(".") : "-"; };
  const L = [];
  for (let x = ct; x && x.nodeType === 1; x = x.parentElement) {
    const s = getComputedStyle(x).backgroundColor || "", m = s.match(/[\d.]+/g) || [];
    if (m.length < 3) continue;
    const k = /^color\(/.test(s) ? 255 : 1, a = m.length > 3 ? +m[3] : 1;
    if (a === 0) continue;
    L.push([+m[0] * k, +m[1] * k, +m[2] * k, a]); if (a >= 1) break;
  }
  let bg = "-";
  if (L.length) { let c = L[L.length - 1].slice(0, 3); for (let i = L.length - 2; i >= 0; i--) { const l = L[i]; c = c.map((v, j) => v * (1 - l[3]) + l[j] * l[3]); } bg = c.map(Math.round).join("."); }
  const car = c3(getComputedStyle(ct).caretColor), key = car + "|" + bg + "|" + document.body.className;
  if (key !== cclKey) {
    const p = n => { const d = document.createElement("div"); d.className = n; d.style.display = "none"; sc.appendChild(d); const c = c3(getComputedStyle(d).borderLeftColor); d.remove(); return c; };
    cclProbe = "cur=" + p("cm-cursor") + "|drop=" + p("cm-dropCursor"); cclKey = key;
  }
  return " [ccl:car=" + car + "|" + cclProbe + "|bg=" + bg + "]";
}
/* goal/minimalmargin: [nmw:] — the note column's geometry and the computed
   styles that size it, off the live DOM of the focused group's visible view.
     <read|lp>|rlw=<0|1>|pane=<l>,<r>|sb=<scrollbar px>|col=<l>,<r>
     |lgap=|rgap=|colw=|pad=<t>,<r>,<b>,<l>|mw=<computed max-width of the column>
     |lw=<--line-width>|mxw=<--max-width>|fm=<--file-margins>|flw=<--file-line-width>
   pane = the view's border box (the pane border is its left edge; its right
   edge includes the scrollbar, as stock's measured right gap does). col = the
   widest in-flow block child (every block child is the column: max-width +
   auto inline margins); lgap = col.l - pane.l, rgap = pane.r - col.r — the same
   definitions as the recon's pixel measurer. Spaces in var values -> "_". */
function nmwTok() {
  const g = state && fg();
  if (!g || g.active < 0 || g.graphOn) return "";
  const rd = isReading(g), R = rd ? g.preview : Ed.sc(g);   // #125: the edit column lives in cm.scrollDOM (padding, scrollbar)
  if (!R || !R.getClientRects().length) return "";
  const p = R.getBoundingClientRect(), cs = getComputedStyle(R);
  let col = null, colEl = null, n = 0;
  for (const c of R.children) {
    if (++n > 400) break;
    const st = getComputedStyle(c);
    if (!/^(block|flex|grid|flow-root)$/.test(st.display) || st.position === "absolute" || st.position === "fixed") continue;
    const r = c.getBoundingClientRect();
    if (r.width > 0 && (!col || r.width > col.width + 0.5)) { col = r; colEl = c; }
  }
  if (!col) return "";
  const v = k => (cs.getPropertyValue(k).trim() || "-").replace(/\s+/g, "_").replace(/[|\]]/g, "");
  const px = x => Math.round(x * 10) / 10;
  return " [nmw:" + (rd ? "read" : "lp") + "|rlw=" + ((rd ? R : g.lp).classList.contains("is-readable-line-width") ? 1 : 0) +
         "|pane=" + px(p.left) + "," + px(p.right) + "|sb=" + px(R.offsetWidth - R.clientWidth - R.clientLeft * 2) +
         "|col=" + px(col.left) + "," + px(col.right) +
         "|lgap=" + px(col.left - p.left) + "|rgap=" + px(p.right - col.right) + "|colw=" + px(col.width) +
         "|pad=" + [cs.paddingTop, cs.paddingRight, cs.paddingBottom, cs.paddingLeft].map(s => px(parseFloat(s))).join(",") +
         "|mw=" + getComputedStyle(colEl).maxWidth.replace(/\s+/g, "_") +
         "|lw=" + v("--line-width") + "|mxw=" + v("--max-width") + "|fm=" + v("--file-margins") + "|flw=" + v("--file-line-width") + "]";
}
let tywCanvas = null;
function tywTok() {
  const g = fg();
  if (!g || g.active < 0) return "";
  const rd = isReading(g), R = rd ? g.preview : g.lp;
  if (!R || !R.textContent.includes("Heading one Hxg")) return "";
  const gh = rd ? null : tywGhost(g, R);
  try { return tywMeasure(rd, R); } finally { if (gh) gh.remove(); }
}
/* cm6-editor: CM6 draws only its viewport; R17 drew every row. The want values
   are read at the TOP of the fixture, where the code-span and blockquote rows
   are not drawn yet. Those undrawn "Hxg" lines are rendered for the read by the
   same parser the LP decorations come from (Ed.row / Ed.lpParse), into a hidden
   shallow clone of CM6's .cm-editor > .cm-scroller > .cm-content > .cm-line
   chain appended to .lp. As .lp's second child it takes the same column
   (.lp > *) and carries the same theme classes. It sits outside contentDOM (CM6's
   observer never sees it) and is removed before the census returns. */
function tywGhost(g, R) {
  const cm = typeof Ed !== "undefined" && Ed.cm ? Ed.cm(g) : null;
  if (!cm || !R.contains(cm.dom)) return null;
  const d = cm.state.doc, vp = cm.viewport, rows = [];
  for (let i = 1; i <= d.lines; i++) { const ln = d.line(i); if ((ln.to < vp.from || ln.from > vp.to) && ln.text.includes("Hxg")) rows.push(ln.text); }
  if (!rows.length) return null;
  const ed = cm.dom.cloneNode(false), sc = cm.scrollDOM.cloneNode(false), ct = cm.contentDOM.cloneNode(false);
  ct.removeAttribute("contenteditable"); ed.setAttribute("aria-hidden", "true"); ed.style.visibility = "hidden";
  // #125: .lp.cmown is a flex column — an in-flow ghost .cm-editor would take half the real scroller's height
  ed.style.position = "absolute"; ed.style.left = ed.style.right = ed.style.top = "0";
  for (const t of rows) {
    const r = Ed.row(g, t, 0), l = document.createElement("div");
    l.className = "cm-line " + Ed.lpParse(g, t).cls;
    while (r.firstChild) l.appendChild(r.firstChild);
    ct.appendChild(l);
  }
  sc.appendChild(ct); ed.appendChild(sc); R.appendChild(ed);
  // approach B: the real column is centred in cm.scrollDOM's CLIENT box (its classic
  // scrollbar takes the right edge); the short ghost scroller draws none, so spanning
  // .lp it centred half a scrollbar (6px) further right and the census predicted the
  // blockquote 6px off its own pixels (typo BQ_BORDER_X). Pin the ghost onto the
  // real scroller's client box instead, whatever its containing block is.
  const rs = cm.scrollDOM.getBoundingClientRect(), rg = ed.getBoundingClientRect();
  ed.style.right = "auto";
  ed.style.left = (rs.left + cm.scrollDOM.clientLeft - rg.left) + "px";
  ed.style.width = cm.scrollDOM.clientWidth + "px";
  return ed;
}
function tywMeasure(rd, R) {
  const ctx = (tywCanvas = tywCanvas || document.createElement("canvas")).getContext("2d");
  if (!ctx) return "";   // #144 toggle 6: HTML canvas off (census only)
  const fnt = el => { const s = getComputedStyle(el); return s.fontStyle + " " + s.fontWeight + " " + s.fontSize + " " + s.fontFamily; };
  const met = (el, ch) => { ctx.font = fnt(el); return ctx.measureText(ch); };
  const find = s => { const w = document.createTreeWalker(R, NodeFilter.SHOW_TEXT);
    for (let t; (t = w.nextNode());) { const i = t.data.indexOf(s); if (i >= 0) { const r = document.createRange(); r.setStart(t, i); r.setEnd(t, i + s.length); return { r, el: t.parentElement }; } }
    return null; };
  const f = v => Number.isFinite(v) ? String(Math.round(v * 100) / 100) : "-";
  const o = [], put = (k, v) => o.push(k + "=" + f(v));
  const inkx = s => { const h = find(s); if (!h) return NaN; const rc = [...h.r.getClientRects()].find(q => q.width > 0); return rc ? rc.left - met(h.el, s[0]).actualBoundingBoxLeft : NaN; };
  const P = rd ? "READING" : "LP";
  // caps (H1..H6 "Heading", P "Paragraph"), the h1 ink x
  ["one", "two", "three", "four", "five", "six"].forEach((n, i) => { const h = find("Heading " + n + " Hxg"); put("H" + (i + 1) + "_CAP", h ? met(h.el, "H").actualBoundingBoxAscent : NaN); });
  put("CX_ABS", inkx("Heading one Hxg"));
  const p1 = find("Paragraph one Hxg");
  put("P_CAP", p1 ? met(p1.el, "P").actualBoundingBoxAscent : NaN);
  // pitch: first two distinct line tops of paragraph one (its whole text node)
  if (p1) { const r = document.createRange(); r.selectNodeContents(p1.r.startContainer);
    const tops = [...new Set([...r.getClientRects()].filter(q => q.width > 0).map(q => Math.round(q.top * 100) / 100))].sort((a, b) => a - b);
    put("P_PITCH", tops.length > 1 ? tops[1] - tops[0] : NaN); } else put("P_PITCH", NaN);
  // ::before box of a marker host (absolute pseudo): left/top resolve against the nearest positioned ancestor
  const pbox = el => { if (!el) return null; const s = getComputedStyle(el, "::before"); if (s.content === "none" || s.display === "none") return null;
    let cb = el; while (cb && getComputedStyle(cb).position === "static") cb = cb.parentElement; if (!cb) return null;
    const c = cb.getBoundingClientRect(), w = parseFloat(s.width), x = s.left !== "auto" ? c.left + cb.clientLeft + parseFloat(s.left) : c.right - cb.clientLeft - parseFloat(s.right) - w;
    return { x, w, h: parseFloat(s.height), s }; };
  const host = s => { const h = find(s); return h ? (rd ? h.el.closest("li") : h.el.closest(".lprow")) : null; };
  const bul = s => { const H = host(s); return rd ? pbox(H) : pbox(H && H.querySelector(".mk.lim")); };
  const b1 = bul("Bullet one Hxg"), b2 = bul("Nested bullet one Hxg");
  put(P + "_UL_BULLET_X_ABS", b1 ? b1.x : NaN); put("UL_BULLET_W", b1 ? b1.w : NaN); put("UL_BULLET_H", b1 ? b1.h : NaN);
  put(P + "_UL_TEXT_X_ABS", inkx("Bullet one Hxg"));
  put(P + "_UL_NEST_BULLET_X_ABS", b2 ? b2.x : NaN); put(P + "_UL_NEST_TEXT_X_ABS", inkx("Nested bullet one Hxg"));
  // ordered: reading = right-aligned ::before "1." (tabular "1" centred in its advance); LP = the literal "1." text
  let ol = NaN; const oh = host("Numbered one Hxg");
  if (rd) { const b = pbox(oh); if (b) { ctx.font = b.s.fontStyle + " " + b.s.fontWeight + " " + b.s.fontSize + " " + b.s.fontFamily;
      const one = ctx.measureText("1"), adv = b.w - ctx.measureText(".").width; ol = b.x + Math.max(0, adv - one.width) / 2 - one.actualBoundingBoxLeft; } }
  else if (oh) { const mk = oh.querySelector(".mk"); if (mk) { const w = document.createTreeWalker(mk, NodeFilter.SHOW_TEXT); let t; while ((t = w.nextNode()) && !/\d/.test(t.data)); if (t) { const i = t.data.search(/\d/), r = document.createRange(); r.setStart(t, i); r.setEnd(t, i + 1); ol = r.getBoundingClientRect().left - met(t.parentElement, t.data[i]).actualBoundingBoxLeft; } } }
  put(P + "_OL_NUM_X_ABS", ol); put(P + "_OL_TEXT_X_ABS", inkx("Numbered one Hxg"));
  // task: the unchecked box ("Open task one"), border-box rect
  const th = host("Open task one Hxg"), cb = th && th.querySelector("input[type=checkbox]"), cr = cb && cb.getBoundingClientRect();
  put(P + "_TASK_BOX_X_ABS", cr ? cr.left : NaN); put("TASK_BOX_W", cr ? cr.width : NaN); put("TASK_BOX_H", cr ? cr.height : NaN);
  put(P + "_TASK_TEXT_X_ABS", inkx("Open task one Hxg"));
  // inline code box + its painted background (the measurer floods on it)
  const ch = find("code span Hxg"), ce = ch && ch.el.closest("code");
  put("CODE_H", ce ? ce.getBoundingClientRect().height : NaN);
  const bgc = ce ? (getComputedStyle(ce).backgroundColor.match(/[\d.]+/g) || []) : [];
  o.push("CODE_BG=" + (bgc.length >= 3 ? "#" + bgc.slice(0, 3).map(v => (+v | 0).toString(16).padStart(2, "0")).join("") : "-"));
  // blockquote: border box x + inline-start border width, text ink
  const qh = find("Blockquote Hxg"), qe = qh && qh.el.closest(rd ? "blockquote" : ".bq");
  put("BQ_BORDER_X_ABS", qe ? qe.getBoundingClientRect().left : NaN); put("BQ_BORDER_W", qe ? parseFloat(getComputedStyle(qe).borderInlineStartWidth) : NaN);
  put(P + "_BQ_TEXT_X_ABS", inkx("Blockquote Hxg"));
  return " [tyw:" + (rd ? "read" : "lp") + "|" + o.join("|") + "]";
}
/* goal anutrain — [ttl:<view>|TOP=|BOT=|CAP=|BODY=] inline-title WANT geometry,
   read off the live DOM of the title fixtures ("Title Fixture", "Title Zero")
   in whichever view shows them. Phase title compares its pixel rows against
   these, never against typed numbers: change --h1-* or a spacing token and the
   expectation follows. All values are client-px y (the phase subtracts its
   crop origin). The title is the scroller's ::before (no DOM node), so its
   baseline comes from the box top + half-leading + the font's ascent:
     base = boxTop + (lineHeight - (asc + desc)) / 2 + asc
   TOP/BOT = ink top/bottom of the whole string, CAP = the first glyph's ascent.
   BODY = ink top of the first visible text row under it, from its Range rect
   the same way (rect top + half its slack + ascent - the run's ink ascent);
   "-" when the note has no text (the zero-byte fixture). */
let ttlCanvas = null;
function ttlTok() {
  const g = fg();
  if (!g || g.active < 0) return "";
  const R = isReading(g) ? g.preview : Ed.sc(g);   // #125: the edit ::before is on cm.scrollDOM
  const t = R && R.dataset.title;
  if (!t || !/^Title (Fixture|Zero)$/.test(t) || !R.getClientRects().length) return "";
  const s = getComputedStyle(R, "::before");
  if (s.content === "none" || s.display === "none") return "";
  const ctx = (ttlCanvas = ttlCanvas || document.createElement("canvas")).getContext("2d");
  if (!ctx) return "";   // #144 toggle 6: HTML canvas off (census only)
  const fnt = c => c.fontStyle + " " + c.fontWeight + " " + c.fontSize + " " + c.fontFamily;
  const f = v => Number.isFinite(v) ? String(Math.round(v * 100) / 100) : "-";
  const rr = R.getBoundingClientRect(), rs = getComputedStyle(R);
  const top = rr.top + R.clientTop + parseFloat(rs.paddingTop) - R.scrollTop + (parseFloat(s.marginTop) || 0);
  ctx.font = fnt(s);
  const m = ctx.measureText(t), asc = m.fontBoundingBoxAscent, dsc = m.fontBoundingBoxDescent;
  let L = parseFloat(s.lineHeight); if (!Number.isFinite(L)) L = asc + dsc;
  const base = top + (L - (asc + dsc)) / 2 + asc;
  const o = ["TOP=" + f(base - m.actualBoundingBoxAscent), "BOT=" + f(base + m.actualBoundingBoxDescent),
             "CAP=" + f(ctx.measureText(t[0]).actualBoundingBoxAscent)];
  // BODY = the ink top of the whole first visible ROW, not of its first text node: on the
  // caret's line live preview reveals the heading marker, so that row's first text node is the
  // bare "#" (SPAN.mk rv), whose ascent (22 px at the h1 size) is below the row's tallest glyph
  // (the "l"/"T" of "Title Fixture", 24 px) — the pixels' ink top is the row's, so the old
  // first-node value sat 1.78 px low (rt2-title, LP_BLOCK 58 vs 60). Every painted text node
  // whose first rect starts on that first line counts; the minimum ink top wins.
  let body = NaN, row = null;
  const w = document.createTreeWalker(R, NodeFilter.SHOW_TEXT);
  for (let n; (n = w.nextNode());) {
    const i = n.data.search(/\S/); if (i < 0) continue;
    const txt = n.data.slice(i).replace(/\s+$/, ""), r = document.createRange();
    r.setStart(n, i); r.setEnd(n, i + txt.length);
    const rc = [...r.getClientRects()].find(q => q.width > 0); if (!rc) continue;
    if (row && rc.top >= row.bottom) break;            // past the first visible row
    const ps = getComputedStyle(n.parentElement);
    if (ps.visibility !== "visible") continue;
    if (!row) row = rc;
    ctx.font = fnt(ps);
    const b = ctx.measureText(txt), a2 = b.fontBoundingBoxAscent, d2 = b.fontBoundingBoxDescent;
    const ink = rc.top + (rc.height - (a2 + d2)) / 2 + a2 - b.actualBoundingBoxAscent;
    if (!(ink >= body)) body = ink;
  }
  o.push("BODY=" + f(body));
  return " [ttl:" + (isReading(g) ? "read" : "lp") + "|" + o.join("|") + "]";
}
function llTok() {
  const g = fg();
  if (!g || !g.preview || !isReading(g)) return "";
  const P = g.preview;
  if (![...P.querySelectorAll("h1")].some(h => h.textContent.trim() === "Lists of links")) return "";
  const h2 = c => [...P.querySelectorAll("h2")].find(e => e.textContent.trim().startsWith(c + " "));
  const sec = c => { let n = h2(c); n = n && n.nextElementSibling;
    while (n && !/^(UL|OL)$/.test(n.tagName)) { if (/^H[1-6]$/.test(n.tagName)) return null; n = n.nextElementSibling; }
    return n; };
  const lis = l => l ? [...l.children].filter(e => e.tagName === "LI") : [];
  const f = v => Number.isFinite(v) ? String(Math.round(v * 10) / 10) : "-";
  const tx = li => {
    if (!li) return NaN;
    const w = document.createTreeWalker(li, NodeFilter.SHOW_TEXT, { acceptNode: t => t.parentElement.closest("li") === li && t.textContent.trim() ? 1 : 3 });
    const t = w.nextNode(); if (!t) return NaN;
    const r = document.createRange(); r.selectNodeContents(t);
    const rc = [...r.getClientRects()].find(q => q.width > 0); return rc ? rc.left : NaN;
  };
  const top = li => li ? li.getBoundingClientRect().top : NaN;
  const pse = el => { const s = getComputedStyle(el, "::before"); return s.content === "none" || s.display === "none" ? null : s; };
  const bc = li => { const s = li && pse(li); if (!s) return NaN; return li.getBoundingClientRect().left + parseFloat(s.left) + parseFloat(s.width) / 2 - tx(li); };
  const o = [];
  const A = lis(sec("A")), C = sec("C"), D = sec("D"), F = lis(sec("F")), G = lis(sec("G")), H = lis(sec("H")), I = lis(sec("I")), K = sec("K"), L = lis(sec("L"));
  const hA = h2("A");
  o.push("ap=" + f(top(A[1]) - top(A[0])), "ab=" + f(bc(A[0])), "aw=" + f(A[0] && pse(A[0]) ? parseFloat(pse(A[0]).width) : NaN),
         "at=" + f(tx(A[0]) - (hA ? hA.getBoundingClientRect().left : NaN)));
  o.push("cw=" + (C ? C.querySelectorAll("a.wiki[data-note]").length : "-"), "cr=" + (C ? lis(C).filter(li => li.textContent.includes("](")).length : "-"));
  const ex = D ? [...D.querySelectorAll("a.ext")] : [], e0 = ex[0] && getComputedStyle(ex[0]);
  o.push("dx=" + ex.length, "dpr=" + f(e0 ? parseFloat(e0.paddingRight) : NaN), "dbs=" + f(e0 ? parseFloat(e0.backgroundSize) : NaN),
         "dbi=" + (e0 && e0.backgroundImage !== "none" ? 1 : 0), "dbp=" + (e0 ? e0.backgroundPosition.replace(/\s+/g, "_") : "-"));
  const f2 = F[0] && lis(F[0].querySelector(":scope > ul, :scope > ol")), f3 = f2 && f2[0] && lis(f2[0].querySelector(":scope > ul, :scope > ol"));
  const nu = F[0] && F[0].querySelector(":scope > ul, :scope > ol"), gs = nu && pse(nu);
  o.push("f1=" + f(tx(f2 && f2[0]) - tx(F[0])), "f2=" + f(tx(f3 && f3[0]) - tx(f2 && f2[0])), "fb=" + f(bc(f2 && f2[0])),
         "fg=" + f(gs ? nu.getBoundingClientRect().left + parseFloat(gs.left) - tx(F[0]) : NaN), "fgw=" + f(gs ? parseFloat(gs.width) : NaN));
  const om = li => { const s = li && pse(li); if (!s) return NaN; return li.getBoundingClientRect().right - parseFloat(s.right) - tx(li); };
  o.push("go1=" + f(om(G[0])), "go2=" + f(om(G[1])), "gt=" + (G[0] && pse(G[0]) && /tabular-nums/.test(pse(G[0]).fontVariantNumeric) ? 1 : 0));
  const cb = H[0] && H[0].querySelector(":scope > input[type=checkbox]"), cr = cb && cb.getBoundingClientRect();
  const col = hA ? hA.getBoundingClientRect().left : NaN;   // Obsidian DOM x is relative to the sizer = the h2 left edge
  o.push("hb=" + f(cr ? cr.left - col : NaN), "ht=" + f(tx(H[0]) - col), "hw=" + f(cr ? cr.width : NaN), "hn=" + (H[0] && !pse(H[0]) ? 1 : 0));
  o.push("ip=" + f(top(I[1]) - top(I[0])), "ib=" + f(bc(I[0])), "it=" + f(tx(I[0]) - tx(A[0])));
  const ku = K && K.querySelector("a.wiki-unresolved"), ks = ku && getComputedStyle(ku);
  const al = c => { const m = /([\d.]+)\s*\)\s*$/.exec(c || ""); return /\/|rgba|,.*,.*,/.test(c || "") && m ? parseFloat(m[1]) : 1; };
  o.push("ks=" + (ks ? ks.fontStyle : "-"), "ka=" + f(ks ? al(ks.textDecorationColor) : NaN));
  o.push("lp=" + f(top(L[1]) - top(L[0])));
  return " [lstl:" + o.join(",") + "]" + llWant(P, A[0], cb);
}
/* [lstw:p=,s=,w=,b=,hb=] — what [lstl:] should measure, read off the live tokens
   (resolved through a probe inside the preview, so a theme override applies):
   p row pitch = the li's computed line-height + --list-spacing above and below,
   s nested step = --list-indent, w bullet = --list-bullet-size, b task box =
   --checkbox-size, hb task box x = task text x - box - the box's own inline-end
   margin (in the column frame [lstl:] uses). */
function llWant(P, li, cb) {
  const f = v => Number.isFinite(v) ? String(Math.round(v * 10) / 10) : "-";
  const pr = document.createElement("div");
  pr.style.cssText = "position:absolute;visibility:hidden;pointer-events:none;padding:0;border:0;" +
    "width:var(--list-bullet-size);height:var(--checkbox-size);margin-inline-start:var(--list-indent);padding-block-start:var(--list-spacing)";
  P.appendChild(pr);
  const ps = getComputedStyle(pr);
  const sp = parseFloat(ps.paddingBlockStart), s = parseFloat(ps.marginInlineStart), w = parseFloat(ps.width), b = parseFloat(ps.height);
  pr.remove();
  const p = li ? parseFloat(getComputedStyle(li).lineHeight) + 2 * sp : NaN;
  let hb = NaN;
  if (cb) {
    const H0 = cb.parentElement, w0 = document.createTreeWalker(H0, NodeFilter.SHOW_TEXT, { acceptNode: t => t.parentElement.closest("li") === H0 && t.textContent.trim() ? 1 : 3 });
    const t = w0.nextNode();
    if (t) {
      const r = document.createRange(); r.selectNodeContents(t);
      const rc = [...r.getClientRects()].find(q => q.width > 0);
      const hA = [...P.querySelectorAll("h2")].find(e => e.textContent.trim().startsWith("A "));
      if (rc && hA) hb = rc.left - hA.getBoundingClientRect().left - b - parseFloat(getComputedStyle(cb).marginInlineEnd);
    }
  }
  return " [lstw:p=" + f(p) + ",s=" + f(s) + ",w=" + f(w) + ",b=" + f(b) + ",hb=" + f(hb) + "]";
}
/* collapseall R1/R2: flip ONE group's fold. Pure view state — no inv(), so the
   bookmarks.json bytes cannot move (the phase sha256s the file around it). */
function bmFoldToggle(key) {
  if (key == null || bmRenaming !== null) return;
  return act("bm_fold", { depth: key.split("\u001f").length, open: bmFolds.has(key) }, () => {
    bmFolds.has(key) ? bmFolds.delete(key) : bmFolds.add(key);
    lsTouch();                             // treefold: the fold record, not bookmarks.json (R2 holds)
    renderBm();
  });
}
/* [bmg:<row centre x>,<first row centre y>,<row pitch>] — the PAINTED geometry of the
   bookmark rows, so a driver right-clicks a row it measured, not a y it guessed
   (the same idea as [mg:] for menus). Emitted only while the pane shows rows. */
function bmGeom() {
  const k = bmVisRows();                   // a folded row paints nothing: it has no centre to click
  if (!k.length) return "";
  const a = k[0].getBoundingClientRect();
  const pitch = k.length > 1 ? k[1].getBoundingClientRect().top - a.top : a.height;
  return " [bmg:" + Math.round(a.left + a.width / 2) + "," + Math.round(a.top + a.height / 2) + "," + Math.round(pitch) + "]";
}
/* ---------- bmmenu: the bookmark-row context menu, Obsidian 1.13.7's list ----------
   THE SPEC is docs/recon-bmmenu/README.md — seven items, three separators, measured
   on the box against /srv/reference/obsidian.AppImage (sha256 e0d8e0a6…72663). Not
   one label below is from memory; the README's WIRED / NOT WIRED section names the
   function behind each row. Rows Obsidian has that this tree has no backing for are
   shown DISABLED the way the settings rows are (R30 note below SDIS_TITLE: .dis +
   aria-disabled + pointer-events:none, a stated reason in the hover title) — Obsidian
   itself has no disabled style to copy, and inventing a second one would be worse.
   Separators are real children (div.sep) so the census reads the list EXACTLY as
   the README writes it: [menu:…|Open in new window|---|Rename|…]. */
function bmMenuItems(m) {
  const item = (label, fn, why) => {       // why != null -> disabled, with the reason as the tooltip
    const d = document.createElement("div");
    d.textContent = label;
    if (why != null) { d.className = "dis"; d.setAttribute("aria-disabled", "true"); d.title = why; }
    else { d.onmousedown = ev => ev.stopPropagation(); d.onclick = () => { closeMenu(); fn(); }; }
    m.appendChild(d);
  };
  const sep = () => { const d = document.createElement("div"); d.className = "sep"; m.appendChild(d); };
  return { item, sep };
}
function bmRowMenu(e, nm, ix) {             // right-click a FILE .bmrow -> Obsidian's file-bookmark menu
  e.preventDefault();
  e.stopPropagation();
  closeMenu();
  const m = document.createElement("div");
  m.className = "ctxmenu";
  const { item, sep } = bmMenuItems(m);
  /* Edit... is the route that MOVES a bookmark between groups (recon: 11-edit.png
     -> 14-saved.png; it is not a "Move to group" item). It stays DISABLED while
     the pane holds no group: the modal's only wired field is the group chooser,
     and a chooser whose every option is "(top level)" is a dialog that cannot
     change anything. That is also why phase_bmmenu — which runs on a FLAT list
     and asserts [mdis:3|5|6] — keeps passing unedited (criterion 8). */
  const hasGrp = bmTree.some(r => r.kind === "g");
  // issue #44 (PR #57 review): a painted PDF row is named by its vault PATH — its opens go through the PDF view,
  // never through a note tab (openNewTab/mkTab would read "<path>.md"); its Remove toggles that path (rust drops the Pdf node)
  const pdf = !!(bmTree[ix] && bmTree[ix].pdf && bmTree[ix].name === nm);
  // issue #31: a graph row (no file behind it) and a canvas / plugin-file row (a vault PATH) open through bmOpenRow
  const vr = bmTree[ix] && bmTree[ix].name === nm && !pdf && (bmTree[ix].graph || bmTree[ix].path) ? bmTree[ix] : null;
  if (vr) {
    item(I18N.m("Open in new tab"), () => bmOpenRow(vr, { ctrlKey: true, metaKey: true }));
    if (vr.path && Ed.isImg(vr.name)) item(I18N.m("Open to the right"), () => openImage(vr.name, null, "split"));   // issue #102: an image bookmark opens the image view to the right
    else if (vr.path && Ed.isAudio(vr.name)) item(I18N.m("Open to the right"), () => openAudio(vr.name, null, "split"));   // issue #140: a recording, the audio view
    else item(I18N.m("Open to the right"), null, "Not wired for a graph / canvas / plugin-file bookmark: click the row, then Split right");
  } else {
  item(I18N.m("Open in new tab"),   () => (pdf ? openPdf(nm, null, "tab") : openNewTab(nm)));                         // WIRED: openNewTab — right of the active tab, focused, never deduped (opentab REQ-8/9/14, Obsidian c20)
  item(I18N.m("Open to the right"), () => (pdf ? openPdf(nm, null, "split") : splitWith(fg(), "row", mkTab(nm))));      // WIRED: splitWith — the verb behind the tab menu's "Split right" (M7/R6.2), carrying a fresh tab of this note
  }
  item(I18N.m("Open in new window"), null, "Single-window app: there is no second window to open into");   // NOT WIRED
  sep();
  item(I18N.m("Rename"),  () => bmGroupRenameStart(ix));                          // WIRED (issue #101): the inline editor in the row edits the bookmark TITLE, never the file (06-rename.png -> 08-rename-enter.png)
  item(I18N.m("Edit..."), hasGrp ? () => openBmEdit(ix) : null,                    // WIRED (R4X.7) once a group exists: the move route, in and out
       hasGrp ? null : "Edit bookmark chooses a GROUP and this pane has none — right-click the pane background to create one");
  sep();
  if (vr && vr.graph) item(I18N.m("Reveal file in navigation"), null, "A graph bookmark has no file behind it");   // issue #31
  else item(I18N.m("Reveal file in navigation"), () => bmReveal(nm));              // WIRED: bmReveal — setPane("files") + the explorer row's focus ring (R9.3 pane switch, treeRows)
  sep();
  item(I18N.m("Remove"), () => { if (vr) bmApply("bm_remove", { ix }); else if (pdf) toggleBm(nm, true); else if (bmCache.includes(nm)) toggleBm(nm); });   // issue #31: a graph / canvas row is removed BY ROW (bm_remove)
  // WIRED: toggleBm — the same toggle the explorer-row / tab menus use (R9.4 / R20.4); guarded so it can only REMOVE. A PDF row removes its Pdf entry EXPLICITLY (pdf:true) so a same-named note bookmark ("x.pdf.md") is never the one dropped (PR #57 qodo High)
  placeMenu(m, e.clientX, e.clientY);      // R22: viewport-clamped by measured size — the same seam as noteMenu/tabMenu
}
/* ---------- bmfolder: the GROUP-row menu, Obsidian 1.13.7's list ----------
   SEVEN items, TWO separators, verbatim and in order off the pixels of
   docs/recon-bmfolder/04-groupmenu.png (re-measured on 23-del-menu.png for a
   group that HAS children: the same seven, no confirmation item). It differs
   from the file-row menu exactly as the recon says: no Edit..., no Reveal file
   in navigation, and it gains "Bookmark the active tab..." and "New group". */
function bmGroupMenu(e, ix, title) {
  e.preventDefault();
  e.stopPropagation();
  closeMenu();
  const m = document.createElement("div");
  m.className = "ctxmenu";
  const { item, sep } = bmMenuItems(m);
  const OPEN_WHY = "A group holds NAMES, not a note (R9.4) — there is nothing behind this row to open; the behaviour to match here is UNMEASURED (docs/recon-bmfolder/README.md)";
  item(I18N.m("Open in new tab"),    null, OPEN_WHY);                              // NOT WIRED
  item(I18N.m("Open to the right"),  null, OPEN_WHY);                              // NOT WIRED
  item(I18N.m("Open in new window"), null, "Single-window app: there is no second window to open into");   // NOT WIRED
  sep();
  item(I18N.m("Rename"), () => bmGroupRenameStart(ix));                            // WIRED: inline editor in the row (07-nest-named.png -> 08-nest-commit.png)
  item(I18N.m("Bookmark the active tab..."), () => openBmAdd(ix));                // WIRED (bmactive): Obsidian's "Add bookmark" modal, docs/recon-bmactive F1/F2
  item(I18N.m("New group"), () => bmGroupNew(ix));                                 // WIRED: nests INSIDE this group (04-groupmenu.png -> 05-nest.png)
  sep();
  item(I18N.m("Remove"), () => bmGroupDelete(ix));                                 // WIRED: takes the SUBTREE, no confirmation (23-del-menu.png -> 24-deleted.png)
  // [mt:bmgroup:<title>] — WHICH row the browser's hit test handed us (R20.8's
  // lesson): "Remove" on a group drops its whole subtree, so an OCR/geometry
  // miss followed by Remove would delete a group nobody named and still look green.
  m.dataset.mt = "bmgroup:" + String(title).replace(/[|\]]/g, "");
  placeMenu(m, e.clientX, e.clientY);
}
function bmEmptyMenu(e) {                  // right-click the "No bookmarks." LINE -> Obsidian's one-item menu
  e.preventDefault();
  e.stopPropagation();
  closeMenu();
  const m = document.createElement("div");
  m.className = "ctxmenu";
  /* DELIBERATE DELTA, and the doc says so: Obsidian enables New group here
     (02-emptymenu.png). phase_bmmenu asserts [menu:New group] [mdis:1] on this
     exact line and criterion 8 forbids editing it, so THIS line keeps its
     committed answer. The affordance is not lost: the same right-click anywhere
     else in the pane background creates a group (bmPaneMenu), empty list or not. */
  bmMenuItems(m).item(I18N.m("New group"), null, "Not from the empty-state line — right-click the pane background below it to create a group");
  placeMenu(m, e.clientX, e.clientY);
}
function bmPaneMenu(e) {                   // right-click the pane BACKGROUND -> Obsidian's one-item "New group" (02-emptymenu.png)
  e.preventDefault();
  e.stopPropagation();
  closeMenu();
  const m = document.createElement("div");
  m.className = "ctxmenu";
  bmMenuItems(m).item(I18N.m("New group"), () => bmGroupNew(null));                // WIRED: appends at the END of the top level, titled "Untitled group" (03-newgroup.png)
  m.dataset.mt = "bmpane:";
  placeMenu(m, e.clientX, e.clientY);
}
/* Reveal file in navigation: Obsidian switches the left sidebar to Files and puts the
   focus ring on that note's row — no tab opens, the editor is untouched (recon
   10-reveal.png). The ring is .revealed on the explorer row (one at a time); the
   census publishes [bmrv:<name>] so a driver asserts the HANDLER ran, not merely
   that the Files pane is showing (it was showing before the click too). Cleared
   by the next pane switch (setPane) — the ring is a pointer, not a selection. */

function bmReveal(nm) {
  setPane("files");
  document.querySelectorAll("#tree .trow.revealed").forEach(r => r.classList.remove("revealed"));
  const r = treeRows.get(nm) || [...document.querySelectorAll("#tree .trow.file")].find(e => e.dataset.file === nm);   // issue #44: PDF rows are not in treeRows (fileRow)
  if (r) { r.classList.add("revealed"); r.scrollIntoView({ block: "nearest" }); }
  revealInfo = r ? nm.replace(/[|\]:]/g, "") : "";
  updateTitle();
}
async function refreshBm() { bmTree = await inv("bookmark_rows"); lsBmResolve(); bmSync(); renderBm(); }
async function toggleBm(nm, pdf) {
  await inv("toggle_bookmark", pdf ? { name: nm, pdf: true } : { name: nm });   // by NAME (R9.4/R20.4): ON appends at the top level, OFF removes at any depth
  await refreshBm();                            // the TREE is the model the pane paints — never patch bmCache behind it
}
/* ---------- issue #31: VIEW bookmarks (docs/recon-bm31 D1-D4) ----------
   A graph item {type:"graph",title,options[,local]} and a non-note file item {type:"file",path}
   are rows too (rust paints them: r.graph / r.path). tabBmItem builds the item a TAB stands
   for — the one shape the tab menu, "Bookmark the active tab..." and a tab drop all write:
     global graph -> stock's item: options = graph.json as it is NOW (a pending card edit lands first)
     local graph  -> the same + our "local" key (centre file, depth, the three link toggles)
     canvas / plugin board -> stock's plain file item; null = not bookmarkable (empty tab,
     a fileless plugin view — stock offers nothing there either). */
const bmHasPath = p => bmTree.some(r => r.path && r.name === p);
const BM_LG_KEYS = ["localJumps", "localBacklinks", "localForelinks", "localInterlinks"];
const bmLgTitle = t => titleOf(t.center) + " (local)";
async function ggOptsNow() {               // graph.json with any debounced card edit flushed first
  if (gfSaveT && Object.keys(gfPatch).length) {
    clearTimeout(gfSaveT); gfSaveT = null;
    const p = gfPatch; gfPatch = {};
    try { await inv("set_graph_settings", { vault: vaultPath, patch: p }); } catch (_) {}
  }
  try { return (await inv("graph_settings")) || {}; } catch (_) { return {}; }
}
async function tabBmItem(t) {
  if (!t) return null;
  if (t.kind === "gg") return { type: "graph", options: await ggOptsNow() };
  if (t.kind === "lg") {
    const o = wsLgOpts(t), local = { file: wsPathOut(t.center) };
    for (const k of BM_LG_KEYS) { local[k] = o[k]; delete o[k]; }
    return { type: "graph", title: bmLgTitle(t), options: o, local };
  }
  const cp = fileTabPath(t);               // a canvas, or (#140) an image / PDF / audio viewer tab: stock's plain file item
  if (cp) return { type: "file", path: cp };
  const pv = pvNoteName(t);
  if (pv) return { type: "file", path: wsPathOut(pv) };
  if (!t.kind && t.name) return { type: "file", path: wsPathOut(t.name) };
  return null;
}
async function toggleBmPath(p) {           // a canvas / plugin file: ON appends, OFF drops that path (rust Path node)
  try { await inv("toggle_bookmark", { name: p, path: true }); } catch (err) { say(String(err && err.message || err)); }
  await refreshBm();
}
/* a row click. Graph: the BOOKMARK's settings win (stock s3: graph.json is overwritten with
   them, then a global graph opens); local: a local graph on the stored centre at the stored
   depth, or — centre gone — a notice and nothing else (D5: no re-create, no write). Path:
   its own view (canvas -> the canvas view, a registered extension -> its view); a path that
   is gone is a notice, never a create. */
async function bmOpenRow(r, ev) {
  if (r.graph) return bmOpenGraph(r, ev);
  if (r.pdf) return openPdf(r.name, ev);
  if (r.path) return bmOpenPath(r.name, ev);
  return rowOpen(r.name, ev);
}
// the 20 graph.json keys set_graph_settings writes (src-tauri GRAPH_NUM_KEYS + GRAPH_BOOL_KEYS + scale,
// search, colorGroups) — stock's options are exactly these; anything else in an item stays in the item only
const BM_GG_KEYS = ["centerStrength", "repelStrength", "linkStrength", "linkDistance", "textFadeMultiplier",
  "nodeSizeMultiplier", "lineSizeMultiplier", "close", "collapse-filter", "collapse-color-groups", "collapse-display",
  "collapse-forces", "showTags", "showAttachments", "hideUnresolved", "showOrphans", "showArrow", "scale", "search", "colorGroups"];
/* issue #118 (operator ruling 2026-11-15): a graph tab OPENED FROM a graph bookmark writes its
   parameter edits (the card's Filters / Groups / Display / Forces, zoom, local depth + link
   toggles) back to THAT bookmark item — the same 120 ms coalescing as the graph.json save.
   t.bmRef = the item's key as its row carried it (ctime + title + global/local); rust
   bm_graph_patch finds exactly that item or refuses ("gone": deleted, renamed, re-created),
   and then this tab simply stops writing back — nothing is re-created. A graph tab NOT opened
   from a bookmark has no bmRef and never touches bookmarks.json. Opening a graph by the ribbon
   / command / a node click drops the link. The link lives in memory only (not workspace.json). */
const bmGraphRef = r => {
  const sp = (r && r.graph) || {};
  return { ctime: typeof sp.ctime === "number" ? sp.ctime : null, title: typeof sp.title === "string" ? sp.title : null,
           lg: !!(sp.local && typeof sp.local === "object") };
};
const bmRefKey = ref => JSON.stringify([ref.ctime, ref.title, ref.lg]);
const bmWbQ = new Map();                   // ref key -> { ref, o: options patch, l: local patch, t: timer, v: vault }
function bmWb(t, patch) {
  const ref = t && t.bmRef;
  if (!ref || !patch) return;
  const k = bmRefKey(ref);
  let q = bmWbQ.get(k);
  if (!q) bmWbQ.set(k, q = { ref, o: {}, l: {}, t: null, v: vaultPath });
  for (const [pk, pv] of Object.entries(patch)) {
    if (BM_LG_KEYS.includes(pk)) { if (ref.lg) q.l[pk] = pv; }   // a global item has no local keys
    else q.o[pk] = pv;
  }
  clearTimeout(q.t);
  q.t = setTimeout(() => { bmWbFlush(k); }, 120);
}
async function bmWbFlush(k) {
  const q = bmWbQ.get(k);
  if (!q) return;
  bmWbQ.delete(k); clearTimeout(q.t);
  if (q.v !== vaultPath || (!Object.keys(q.o).length && !Object.keys(q.l).length)) return;
  try {
    bmTree = await inv("bm_graph_patch", { ctime: q.ref.ctime, title: q.ref.title, lg: q.ref.lg, opts: q.o, lopts: q.l });
  } catch (err) {
    const m = String(err && err.message || err);
    if (/gone/.test(m)) { for (const g of groups()) for (const t of g.tabs) if (t.bmRef && bmRefKey(t.bmRef) === k) delete t.bmRef; }
    else say("Graph bookmark: " + m);
    return;
  }
  bmSync(); renderBm();                    // the row now carries the edited settings: a click reopens THEM
}
async function bmWbFlushAll() { for (const k of [...bmWbQ.keys()]) await bmWbFlush(k); }
async function bmOpenGraph(r, ev) {
  if (!state) return;
  if (bmWbQ.size) {                        // issue #118: a pending write-back lands first, then the row is read as the FILE now says
    const k = bmRefKey(bmGraphRef(r));
    await bmWbFlushAll();
    r = bmTree.find(x => x.graph && bmRefKey(bmGraphRef(x)) === k) || r;
  }
  const sp = r.graph || {}, o = sp.options && typeof sp.options === "object" ? sp.options : {};
  const g = fg();
  await flushSave(g);
  const lc = sp.local && typeof sp.local === "object" ? sp.local : null;
  if (lc) {
    const c = wsPathIn(lc.file);
    if (typeof c !== "string" || !c || !notesCache.includes(c)) {
      say("Cannot open \"" + r.label + "\": its centre note \"" + String(c || "").split("/").pop() + "\" no longer exists", "bm");
      return;
    }
    const d = Number.isInteger(lc.localJumps) ? Math.min(5, Math.max(1, lc.localJumps)) : 1;
    const t = { kind: "lg", name: "Graph of " + c.split("/").pop(), center: c, depth: d,
                inc: lc.localBacklinks !== false, out: lc.localForelinks !== false, inter: lc.localInterlinks === true,
                opts: Object.assign({}, o, { localJumps: d }), mode: "source", hist: [], hpos: 0,
                bmRef: bmGraphRef(r) };   // issue #118: its edits write back to this bookmark
    g.tabs.push(t);                        // a bookmark-opened local graph is pinned to its centre: not linked to a pane
    g.active = g.tabs.length - 1;
    await loadActive(g);
    return;
  }
  clearTimeout(gfSaveT); gfSaveT = null; gfPatch = {};   // the bookmark's settings replace any pending card edit
  const patch = {};
  for (const k of BM_GG_KEYS) if (k in o) patch[k] = o[k];
  try { await inv("set_graph_settings", { vault: vaultPath, patch }); }
  catch (err) { say("Graph bookmark: " + String(err && err.message || err)); return; }
  gfCfg = null;                            // re-read: the card and [ggo:] now show the bookmark's settings
  await ggOpen(bmGraphRef(r));             // issue #118: this graph tab now writes back to the bookmark
}
async function bmOpenPath(p, ev) {
  const gone = () => say("Cannot open \"" + p.split("/").pop() + "\": the file no longer exists", "bm");
  if (/\.canvas$/i.test(p)) {
    let ls = [];
    try { ls = (await inv("canvas_io", { op: "list" })) || []; } catch (_) {}
    if (!ls.includes(p)) return gone();
    return openCanvas(p);
  }
  // issue #102: an image is not a vault TFile here (the plugin vault indexes notes), so it is checked against the
  // image list the explorer paints and opened in the image view directly; a path not in the list is gone
  if (Ed.isImg(p)) return Array.isArray(imgsCache) && imgsCache.includes(p) ? openImage(p, ev) : gone();
  // issue #140: a recording likewise — checked against the media list (canvas_io media, what the explorer paints)
  if (Ed.isAudio(p)) return Array.isArray(mediaCache) && mediaCache.includes(p) ? openAudio(p, ev) : gone();
  let f = null;
  try { f = PLG && PLG.app.vault.getAbstractFileByPath(p); } catch (_) {}
  if (!f) return gone();
  const nt = ev && (ev.button === 1 || ev.ctrlKey || ev.metaKey);
  try { await PLG.app.workspace.getLeaf(nt ? "tab" : false).openFile(f); } catch (err) { say(String(err && err.message || err)); }
}
/* ---------- bmfolder: the four structural commands ----------
   Every one is addressed by the ROW INDEX the pane just painted, and every one
   returns the new row vector, so the pane repaints what rust actually wrote
   instead of a prediction of it. NONE of them takes a vault path: a group
   operation moves NAMES and never touches a .md (R4X.2, criterion 6). */
async function bmApply(cmd, args) {
  try { bmTree = await inv(cmd, args); }
  catch (err) { say(String(err && err.message || err)); return; }   // a refused move (into its own child) is stated, not swallowed
  bmSync();
  renderBm();
}
const bmGroupNew = parent => bmApply("bm_group_new", { parent });   // parent = a group's row index, or null for the top level
const bmGroupDelete = ix => bmApply("bm_group_delete", { ix });     // the SUBTREE goes with it, and nothing asks (R4X.3)
function bmGroupRenameStart(ix) { bmRenaming = ix; renderBm(); }    // renderBm focuses+selects the editor it just painted
function bmGroupRenameCommit(ix, title) { bmRenaming = null; return bmApply("bm_group_rename", { ix, title }); }
/* issue #101: a FILE row's Rename is the bookmark's DISPLAY title (bookmarks.json "title"); the file, its tabs
   and its links are untouched (docs/recon-bmmenu 06..08: Ideas.md on disk unchanged, tabs still `Ideas`). */
function bmTitleCommit(ix, title) { bmRenaming = null; return bmApply("bm_title", { ix, title }); }
/* ---------- bmdrag: DRAG A BOOKMARK ROW (R4X.n placeholders) ----------
   R24.6's mouse machine, not a second convention (and HTML5 dragstart/
   dataTransfer stays used NOWHERE — the R24.6 comment is binding here too):
   mousedown + window mousemove/mouseup, a 6px Manhattan threshold, a
   #tabghost chip, targets resolved once per rAF frame against rects cached at
   drag start, the census published only on a DECISION change, the drag's
   click eaten, the commit through bmApply.
   THE DECISION is [bmdrop:...] ([wfp:] pattern, criterion 3) — the app's own
   computed drop target, so a phase asserts what the app DECIDED:
     gap@<parent>.<pos> — insert between siblings; <parent> = the parent
       group's flat row ix, '-' for the top level; <pos> = painted slot among
       its children. The pane background below the last row SNAPS to the END
       of the top level at root depth (recon-bmdrag case 3).
     grp@<ix>          — onto group row <ix>: the drop PREPENDS as its first
       child (recon case 2, row fill, no line).
     none              — drag live, no legal target: over the source row or
       its own descendants NOTHING paints, and mouseup calls NOTHING — the
       refusal never even reaches the backend (recon case 6; the file is
       asserted on BYTES because Obsidian rewrites identical bytes there).
   Groups drag exactly like files, the whole subtree moves intact (case 5).
   Spring-load (case 4: a COLLAPSED group under a held hover opens mid-drag,
   takes the drop as a prepend, stays open). collapseall R5 makes groups
   collapsible, so it ships here: a grp@<ix> decision on a .bmfold row arms a
   BM_SPRING_MS timer (0.85s, spec R5 / M6); ANY decision change or the mouseup
   disarms it. On fire the group leaves bmFolds (in memory — no inv(), R2),
   renderBm() repaints, and the zone cache is REBUILT, because the rects cached
   at drag start do not contain the rows that just started painting. */
const BM_SPRING_MS = 850;
let bmDropTok = "", bmEat = 0, bmDrop = null;
function bmClickEaten() {                  // a completed drag must not also open the note under the cursor
  const t = bmEat;
  bmEat = 0;
  return !!t && performance.now() - t < 400;
}
function bmSubEnd(ix) {                    // one past the last painted row of ix's subtree
  const d = bmTree[ix].depth;
  let j = ix + 1;
  while (j < bmTree.length && bmTree[j].depth > d) j++;
  return j;
}
/* tab-bookmark: bmdrag's ZONE CACHE, DECISION and FEEDBACK, shared by the two
   drags that land on the bookmarks pane — a bookmark row (bmDragStart) and a
   TAB (tabDragStart). One copy, so a tab gets exactly the gap lines and group
   fills a row gets. exFrom/exTo = the dragged row's subtree, which is not a
   target; a tab passes -1/-1 (it has no row) and src -1 (no slot it already
   occupies). */
function bmZones(exFrom, exTo) {           // rects cached ONCE per paint (R20, like treeDragStart)
  const rows = [...document.querySelectorAll("#bmlist .bmrow")];
  const par = bmTree.map((_, i) => bmParentOf(i));
  const cix = bmTree.map((_, i) => { let n = 0; for (let k = 0; k < i; k++) if (par[k] === par[i]) n++; return n; });
  return {
    // collapseall: a folded row (.bmhide) keeps its slot so rows[i] stays bmTree[i],
    // but it is not a target — vis=false, and hit tests skip it
    rows: rows.map((el, i) => ({ el, i, r: el.getBoundingClientRect(), vis: !el.classList.contains("bmhide") })),
    box: $("bmlist").getBoundingClientRect(),
    par, cix,
    rootLen: par.filter(p => p === null).length,
    exFrom, exTo,
  };
}
const bmInPane = (z, x, y) => x >= z.box.left && x <= z.box.right && y >= z.box.top && y <= z.box.bottom;
function bmDecide(z, x, y, src) {          // -> {grp?, parent, pos, y} or null; the pointer is inside z.box
  let nd = null;
  let lastVis = null;                      // the last PAINTED row (a folded tail has no bottom)
  for (const w of z.rows) if (w.vis) lastVis = w;
  const gapAt = j => j >= z.rows.length
    ? { parent: null, pos: z.rootLen, y: lastVis ? lastVis.r.bottom : z.box.top }
    : { parent: z.par[j], pos: z.cix[j], y: z.rows[j].r.top };
  let hit = null;
  for (const w of z.rows) if (w.vis && y >= w.r.top && y < w.r.bottom) { hit = w; break; }
  if (!hit) {
    // pane background: the line SNAPS below the last row, root depth (case 3)
    if (!lastVis || y >= lastVis.r.bottom) nd = gapAt(z.rows.length);
  } else if (hit.i >= z.exFrom && hit.i < z.exTo) {
    nd = null;                             // self or own descendant: NOTHING paints (case 6)
  } else {
    const band = y - hit.r.top;
    const grp = bmTree[hit.i] && bmTree[hit.i].kind === "g";
    if (band < 6) nd = gapAt(hit.i);                       // top band: the gap above
    else if (grp && band < hit.r.height - 6) nd = { grp: hit.i, parent: hit.i, pos: 0, y: 0 };   // group middle: PREPEND (case 2)
    // bottom band / file middle: the gap below. Below a COLLAPSED group that is
    // after its whole (unpainted) subtree, never inside it (collapseall)
    else nd = gapAt(hit.el.classList.contains("bmfold") ? bmSubEnd(hit.i) : hit.i + 1);
  }
  // the slot the row already occupies is not a move — treeDragStart's
  // "the folder it is ALREADY in is not a destination", gap edition
  if (src >= 0 && nd && nd.grp == null && nd.parent === z.par[src] && (nd.pos === z.cix[src] || nd.pos === z.cix[src] + 1)) nd = null;
  // a first-child slot reached via a gap can still name a dragged group's
  // descendant as parent — same refusal as the row-band test above
  if (nd && nd.parent !== null && nd.parent >= z.exFrom && nd.parent < z.exTo) nd = null;
  return nd;
}
const bmDecTok = nd => nd.grp != null ? "grp@" + nd.grp : "gap@" + (nd.parent === null ? "-" : nd.parent) + "." + nd.pos;
function bmFbPaint(z, nd) {                // -> {line, hl}: the pane feedback for one decision
  const fb = { line: null, hl: null };
  if (nd.grp != null) {
    fb.hl = z.rows[nd.grp].el;
    fb.hl.classList.add("bmdrop-into");    // measured row fill, no line (case 2)
  } else {
    fb.line = document.createElement("div");
    fb.line.id = "bmdropline";             // 3px accent line spanning the pane (cases 1/3)
    fb.line.style.left = z.box.left + "px";
    fb.line.style.width = z.box.width + "px";
    fb.line.style.top = (nd.y - 1) + "px";
    document.body.appendChild(fb.line);
  }
  return fb;
}
function bmFbClear(fb) {
  if (fb.line) { fb.line.remove(); fb.line = null; }
  if (fb.hl) { fb.hl.classList.remove("bmdrop-into"); fb.hl = null; }
}
function bmDragStart(e, ix) {
  if (e.button !== 0 || bmRenaming !== null) return;
  const src = bmTree[ix];
  if (!src) return;
  // bug-ui #11: the press is this drag machine's, not WebKit's — without this the travel
  // text-selected the rows it crossed (and the next press on that selection would start a native
  // text drag). Same guard as treeDragStart; removed on mouseup.
  const own = ev => ev.preventDefault();
  document.addEventListener("selectstart", own, true);
  document.addEventListener("dragstart", own, true);
  const sx = e.clientX, sy = e.clientY;
  const label = src.label ?? (src.kind === "g" ? src.name : src.name.split("/").pop());
  // cv-dragin: the row as pressed (bmTree may repaint mid-drag), plus a group's painted file rows — CanvasDrop's
  // fallback when .obsidian/bookmarks.json cannot be read
  // issue #44 (PR #57 review): files are VAULT PATHS (a PDF row is named by its path, a note row by its name) and pdf flags a PDF row
  const srcRow = { kind: src.kind, name: src.name, pdf: !!src.pdf, files: src.kind === "g" ? bmTree.slice(ix + 1, bmSubEnd(ix)).filter(r => r.kind === "f").map(r => (r.pdf ? r.name : r.name + ".md")) : [] };
  let ghost = null, fb = { line: null, hl: null }, srcEl = null, zones = null, raf = 0, last = null;
  let spring = 0;                          // collapseall R5: the armed spring-load timer
  let pz = null, pnd = null;               // issue #40: pane zones / the live pane decision (a FILE bookmark only)
  bmDrop = null;
  const clearFb = () => bmFbClear(fb);
  const disarm = () => { if (spring) { clearTimeout(spring); spring = 0; } };
  // rects cached ONCE per paint (bmZones), plus the parent/slot tables, so a gap
  // names its exact slot without a per-frame model walk. Rebuilt only when a
  // spring-load repaints the pane mid-drag.
  const cacheZones = () => {
    zones = bmZones(ix, bmSubEnd(ix));     // the dragged row and its descendants are not targets
    if (srcEl) srcEl.classList.remove("bmdrop-src");
    srcEl = zones.rows[ix] ? zones.rows[ix].el : null;
    if (srcEl) srcEl.classList.add("bmdrop-src");   // the dragged row keeps its fill (recon case 1)
  };
  const springFire = key => {
    spring = 0;
    if (!ghost || !bmFolds.has(key)) return;
    act("bm_spring", { depth: key.split("\u001f").length }, () => {
      bmFolds.delete(key);                 // in memory only — the file is never written (R2)
      lsTouch();                           // treefold: the record follows the painted folds
      clearFb();
      renderBm();                          // repaints: every cached rect/element is now stale
      cacheZones();
      bmDropTok = "";                      // force the next frame to re-publish + re-highlight
      if (last && !raf) raf = requestAnimationFrame(step);
    });
  };
  const step = () => {
    raf = 0;
    const ev = last;
    if (!ghost) {
      if (Math.abs(ev.clientX - sx) + Math.abs(ev.clientY - sy) < 6) return;
      ghost = document.createElement("div");
      ghost.id = "tabghost";
      ghost.textContent = label;
      document.body.appendChild(ghost);
      cacheZones();
      if (src.kind === "f") pz = nDropZones();   // issue #40: a note bookmark can open on a pane
      bmDropTok = "none";
      updateTitle();
    }
    ghost.style.transform = "translate3d(" + (ev.clientX + 10) + "px," + (ev.clientY + 12) + "px,0)";
    const z = zones;
    let nd = null;                         // {grp, parent, pos, y} | {cv}
    if (bmInPane(z, ev.clientX, ev.clientY)) {
      nd = bmDecide(z, ev.clientX, ev.clientY, ix);
    } else if (window.CanvasDrop && typeof window.CanvasDrop.boardUnder === "function") {
      // goal cv-dragin: outside the pane, an editable canvas board under the pointer is a target —
      // the release hands the bookmark to CanvasDrop.dropBookmark (no bmApply: bookmarks.json is untouched)
      const cvb = window.CanvasDrop.boardUnder(ev.clientX, ev.clientY);
      if (cvb) nd = { cv: cvb };
    }
    const tok = nd == null ? "none" : nd.cv ? "cv" : bmDecTok(nd);
    if (tok !== bmDropTok) {
      clearFb();
      disarm();                            // R5: a decision change restarts the hover clock
      if (nd && nd.grp != null && z.rows[nd.grp].el.classList.contains("bmfold")) {
        const key = z.rows[nd.grp].el.dataset.bmk;
        spring = setTimeout(() => springFire(key), BM_SPRING_MS);
      }
      if (nd && !nd.cv) fb = bmFbPaint(z, nd);   // cv-dragin: a board paints no pane feedback; the chip names the decision
      bmDrop = nd;
      bmDropTok = tok;
      ghost.textContent = label + (nd ? " -> " + tok : "");   // the chip names the decision
      updateTitle();                       // ONLY on a decision change — never per frame
    }
    if (pz) {                              // issue #40: no bookmark/board target under the pointer -> a pane may take the note
      const pn = nDropShow(pnd, nd ? null : nDropDecide(pz, ev.clientX, ev.clientY));
      if (pn !== pnd) { pnd = pn; if (!nd) ghost.textContent = label + (pnd ? " -> " + nDropName(pnd) : ""); }
    }
  };
  const move = ev => { last = ev; if (!raf) raf = requestAnimationFrame(step); };
  const up = async uev => {             // cv-dragin: the release point decides the board drop
    window.removeEventListener("mousemove", move);
    window.removeEventListener("mouseup", up);
    document.removeEventListener("selectstart", own, true);
    document.removeEventListener("dragstart", own, true);
    if (raf) { cancelAnimationFrame(raf); raf = 0; if (last) step(); }
    disarm();                              // R5: a release before 0.85s opens nothing
    const d = bmDrop, dragged = !!ghost;
    const pn = pnd; pnd = nDropShow(pnd, null);   // issue #40: the pane decision at the release
    if (ghost) { ghost.remove(); ghost = null; }
    clearFb();
    if (srcEl) srcEl.classList.remove("bmdrop-src");
    bmDropTok = "";
    bmDrop = null;
    if (!dragged) return;                  // below the threshold: a plain click, let it through
    bmEat = performance.now();
    if (!d && pn) { await nDropOpen(pn, src.name); return; }   // issue #40: a pane took the note — a tab / split, bookmarks.json untouched
    if (!d) { updateTitle(); return; }     // no legal target: NOTHING is called — byte-level refusal
    if (d.cv) {                            // goal cv-dragin: bookmark -> board = file card(s) at the release point
      const ux = uev ? uev.clientX : last.clientX, uy = uev ? uev.clientY : last.clientY;
      const cvb = window.CanvasDrop.boardUnder(ux, uy) || d.cv;
      try { await window.CanvasDrop.dropBookmark(cvb, ix, srcRow, ux, uy); }
      catch (err) { console.warn("[bm] canvas drop:", err); }
      updateTitle();
      return;
    }
    await bmApply("bm_drag", { ix, parent: d.parent, pos: d.pos });
  };
  window.addEventListener("mousemove", move);
  window.addEventListener("mouseup", up);
}
/* ---------- R4X.7 the Edit bookmark modal — the MOVE route ----------
   Obsidian's `Edit...` opens a modal whose `Bookmark group` dropdown lists the
   existing groups by TITLE with nesting shown by indentation (12-groupdd.png),
   and picking one + Save relocates the bookmark, first among that group's
   children, without touching the note on disk (14-saved.png).
   THE ONE DELIBERATE DELTA: option 0 is a TOP-LEVEL entry. Obsidian's chooser has
   no such option — measured three ways (16-dd2.png, 18-dd-up-shot.png,
   19-crop.png) — so in Obsidian this route cannot move a bookmark back OUT and
   only drag-and-drop can. Drag is goal bmdrag; criterion 2 needs both
   directions through the menu, so opensidian ships the superset and records it. */
const BM_TOP = "(top level)";
function bmGroupOpts() {                   // option 0 = the top level, then every group row in pre-order
  const out = [{ ix: null, title: BM_TOP, depth: 0 }];
  bmTree.forEach((r, i) => { if (r.kind === "g") out.push({ ix: i, title: r.name, depth: r.depth }); });
  return out;
}
function bmParentOf(ix) {                  // the row index of the group this row sits in, or null at the top level
  const d = bmTree[ix] ? bmTree[ix].depth : 0;
  for (let i = ix - 1; i >= 0; i--) if (bmTree[i].depth < d) return bmTree[i].kind === "g" ? i : null;
  return null;
}
function openBmEdit(ix) {
  const r = bmTree[ix];
  if (!r || r.kind !== "f") return;        // a group row has no Edit... in Obsidian's menu either
  const opts = bmGroupOpts();
  bmEdit = { ix, name: r.name, opts };
  const sel = $("bme-grp");
  sel.textContent = "";
  opts.forEach((o, i) => {
    const op = document.createElement("option");
    op.value = String(i);
    op.textContent = "  ".repeat(o.depth) + o.title;   // nesting shown by indentation, like Obsidian's chooser
    sel.appendChild(op);
  });
  const p = bmParentOf(ix);
  const cur = opts.findIndex(o => o.ix === p);
  sel.value = String(cur < 0 ? 0 : cur);
  $("bme-path").value = r.name;            // read-only: a bookmark IS the vault-relative name (R9.4), there is no title to edit
  $("bmebox").hidden = false;
  sel.focus();
  updateTitle();
}
function closeBmEdit() {
  if (!bmEdit) return;
  bmEdit = null;
  $("bmebox").hidden = true;
  updateTitle();
}
async function bmEditSave() {
  if (!bmEdit) return;
  const o = bmEdit.opts[Number($("bme-grp").value)] || bmEdit.opts[0];
  const ix = bmEdit.ix;
  closeBmEdit();
  await bmApply("bm_move", { ix, into: o.ix });    // into: null == back to the top level (the delta above)
}
/* [modal:bmedit] + [bmedit:<name>|<selected>|<option>|<option>…] (R4X.7) +
   [bmex:<cx,cy>;…] for the chooser and the two buttons, the [delx:] pattern:
   a driver clicks what it measured. The option list is published by TITLE with
   the indentation stripped — the indent is presentation, and a shell assertion
   should not have to spell non-breaking spaces. */
function bmEditTok() {
  const q = s => String(s == null ? "" : s).replace(/[|\]]/g, "");
  const sel = $("bme-grp");
  const cur = bmEdit.opts[Number(sel.value)] || bmEdit.opts[0];
  const xs = [sel, $("bme-no"), $("bme-yes")].map(e => {
    const r = e.getBoundingClientRect();
    return Math.round(r.left + r.width / 2) + "," + Math.round(r.top + r.height / 2);
  }).join(";");
  return " [bmedit:" + q(bmEdit.name) + "|" + q(cur.title) + "|" +
         bmEdit.opts.map(o => q(o.title)).join("|") + "] [bmex:" + xs + "]";
}
/* ---------- bmactive: "Bookmark the active tab..." — the SAME card, Add mode ----------
   THE SPEC is docs/recon-bmactive/README.md (Obsidian 1.13.7, black box):
   F1 the modal is "Add bookmark": Path (read-only basename), Title (EMPTY, the
      basename as placeholder, FOCUSED), Bookmark group (preset to the group
      right-clicked), Cancel / Save, an X. So it is #bmebox with the Title row
      and the X shown — one modal geometry, not a second card.
   F2 Save APPENDS a file item as the LAST child of the chosen group; `title` is
      written only when typed (bm_add_in, the one serializer does the bytes).
   F3 an already-bookmarked note is DUPLICATED, never moved: no lookup here.
   F4/F7 the active tab is the last-focused MAIN leaf: rTrack() (lgpanes), not
      rNote() — rNote maps a local graph to its note, and Obsidian NO-OPS on a local
      graph and on an empty tab (our zero-tab pane). A GLOBAL graph is the one
      deliberate delta (spec B2): Obsidian writes a type:"graph" item this pane
      cannot paint, so we refuse VISIBLY and write nothing.
   F6 Cancel / Escape / X write nothing: closing never calls inv().
   bmAdd is its own state (not bmEdit) so R4X.7's [modal:bmedit] census stays
   exactly what it was; the add census is one ui/census.js line (bmAddTok). */
let bmAdd = null;                          // the open Add bookmark modal: {name, opts}
function openBmAdd(gix, vt) {            // vt: the tab whose own menu asked (issue #31), else the active tab
  const t = vt || rTrack();
  if (!t) return;                          // a pane with no tab = Obsidian's empty tab: no-op (108-emptyitem)
  const cvp = fileTabPath(t);              // issue #31: graph / canvas tabs write stock's view item; #140: an image / PDF / audio tab too
  const view = t.kind === "gg" || (t.kind === "lg" && !!vt) || !!cvp;   // lg via the group row stays a no-op (102-lgitem)
  const nm = view ? null : t.kind ? pvNoteName(t) : t.name;   // issue-48: a plugin view backed by a note (Excalidraw board) = that note
  if (!view && !nm) return;                // local graph from the group row (and any non-note view): no-op
  const def = t.kind === "gg" ? "Untitled Graph" : t.kind === "lg" ? bmLgTitle(t) : null;
  const opts = bmGroupOpts();
  const cur = opts.findIndex(o => o.ix === gix);
  bmAdd = { name: nm || def || cvp, opts, view: view ? t : null, def };
  const sel = $("bme-grp");
  sel.textContent = "";
  opts.forEach((o, i) => {
    const op = document.createElement("option");
    op.value = String(i);
    op.textContent = "  ".repeat(o.depth) + o.title;
    sel.appendChild(op);
  });
  sel.value = String(cur < 0 ? 0 : cur);
  const base = def || bmAdd.name.split("/").pop();
  $("bmetitle").textContent = "Add bookmark";
  $("bme-path").value = base;
  $("bme-title").value = "";
  $("bme-title").placeholder = base;
  $("bme-trow").hidden = false;
  $("bme-x").hidden = false;
  $("bmebox").hidden = false;
  $("bme-title").focus();
  updateTitle();
}
function closeBmAdd() {
  if (!bmAdd) return;
  bmAdd = null;
  $("bmebox").hidden = true;
  $("bme-trow").hidden = true;             // back to the Edit card's shape
  $("bme-x").hidden = true;
  $("bmetitle").textContent = "Edit bookmark";
  updateTitle();
}
async function bmAddSave() {
  if (!bmAdd) return;
  const o = bmAdd.opts[Number($("bme-grp").value)] || bmAdd.opts[0];
  const name = bmAdd.name, view = bmAdd.view, title = $("bme-title").value;
  closeBmAdd();
  if (view) { const item = await tabBmItem(view); await bmApply("bm_add_view", { into: o.ix, item, title: title || null }); return; }
  await bmApply("bm_add", { into: o.ix, name, title: title || null });
}
/* [modal:bmadd] [bmadd:<note>|<selected group>|<typed title>|<option>…]
   [bmax:<title>;<chooser>;<cancel>;<save>;<x>] — centres a driver clicks
   (the [bmex:] pattern), plus [bmafocus:title|-]: F1 says the Title input
   has the focus on open. */
function bmAddTok() {
  if (!bmAdd) return "";
  const q = s => String(s == null ? "" : s).replace(/[|\]]/g, "");
  const sel = $("bme-grp");
  const cur = bmAdd.opts[Number(sel.value)] || bmAdd.opts[0];
  const xs = [$("bme-title"), sel, $("bme-no"), $("bme-yes"), $("bme-x")].map(e => {
    const r = e.getBoundingClientRect();
    return Math.round(r.left + r.width / 2) + "," + Math.round(r.top + r.height / 2);
  }).join(";");
  return " [modal:bmadd] [bmadd:" + q(bmAdd.name) + "|" + q(cur.title) + "|" + q($("bme-title").value) + "|" +
         bmAdd.opts.map(o => q(o.title)).join("|") + "] [bmax:" + xs + "] [bmafocus:" +
         (document.activeElement === $("bme-title") ? "title" : "-") + "]";
}
$("bme-no").onclick = () => (bmAdd ? closeBmAdd() : closeBmEdit());   // Cancel writes nothing
$("bme-yes").onclick = () => (bmAdd ? bmAddSave() : bmEditSave());
$("bme-x").onclick = () => closeBmAdd();             // the X exists only in Add mode
$("bme-title").oninput = () => updateTitle();        // the census carries the typed title
$("bme-grp").onchange = () => updateTitle();        // the census follows the selection, keyboard or mouse
$("bmebox").addEventListener("keydown", e => {
  if (bmAdd) {
    if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); closeBmAdd(); return; }
    if (e.key === "Enter") { e.preventDefault(); e.stopPropagation(); bmAddSave(); return; }
    e.stopPropagation();                            // typing belongs to the Title input, not the global keymap
    setTimeout(updateTitle, 0);
    return;
  }
  if (!bmEdit) return;
  if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); closeBmEdit(); return; }
  if (e.key === "Enter") { e.preventDefault(); e.stopPropagation(); bmEditSave(); return; }
  e.stopPropagation();                              // arrows belong to the chooser, not to the global keymap
  setTimeout(updateTitle, 0);                       // a <select> changed by arrow keys publishes its new value
});
$("bmebox").addEventListener("mousedown", e => { if (e.target === $("bmebox")) e.preventDefault(); });   // click-off is not Save
function noteMenu(e, nm) {                 // right-click a tree note row
  e.preventDefault();
  e.stopPropagation();
  closeMenu();
  const m = document.createElement("div");
  m.className = "ctxmenu";
  const mkItem = (label, fn, warn) => {     // warn: stock's destructive row (.is-warning = --text-error ink, #345)
    const d = document.createElement("div");
    d.textContent = label;
    if (warn) d.className = "is-warning";
    d.onmousedown = ev => ev.stopPropagation();
    d.onclick = () => { closeMenu(); fn(); };
    m.appendChild(d);
  };
  /* opentab REQ-10/11/12/16: Obsidian 1.13.7's file menu opens with this group (recon c07-b.json) */
  { const { item, sep } = bmMenuItems(m);
    item(I18N.m("Open in new tab"),    () => openNewTab(nm));                     // WIRED: REQ-11
    item(I18N.m("Open to the right"),  () => splitWith(fg(), "row", mkTab(nm)));  // WIRED: REQ-12, the bookmark menu's verb
    item(I18N.m("Open in new window"), null, "Single-window app: there is no second window to open into");   // REQ-16 EXCEPTION
    sep(); }
  mkItem(bmCache.includes(nm) ? "Remove bookmark" : "Bookmark", () => toggleBm(nm));
  /* goal fh098 / stock A16: the file menu's "Open version history" opens the File recovery modal for this note (stock
     routes it through the Sync modal's "Open local history"; this build has no Sync, RESULT.md DEVIATIONS). Absent while
     File recovery is off: there is nothing to open (stock A17 shows no row without its history provider). */
  if (frOn()) mkItem(I18N.m("Open version history"), () => FR.open(nm + ".md"));
  /* CVR-A-087 / issue #101: the row names the note, so its menu renames it — IN THE ROW, as stock
     (exRenStart): no tab is opened or navigated, no modal. The disk move and the link prompt stay
     renameThenAsk's. Only a row that is not painted (never, from its own menu) falls back to F2's prompt. */
  mkItem("Rename...", async () => {
    if (exRenStart("note", nm)) return;
    await rowOpen(nm);
    const g = fg(), t = g && g.active >= 0 ? g.tabs[g.active] : null;
    if (t && !t.kind && t.name === nm) cmdRename();
  });
  /* R24.7: Delete lives HERE, on the explorer row, because that is where the
     user is when they decide a note is finished — and it opens a question, not
     a deletion. askDelete does no I/O of its own beyond counting the inbound
     links the confirmation has to state. */
  mkItem("Delete", () => askDelete(nm), true);   // #345: .is-warning, like stock's file-menu Delete
  /* [mt:note:<name>] — WHICH ROW the browser's hit test actually handed us. The
     explorer row is found by OCR in the harness, and R20.8's lesson applies
     harder here than it did for tabs: an OCR row miss followed by "Delete" would
     delete a note nobody named and still look green. */
  m.dataset.mt = "note:" + nm;
  if (PMENU) PMENU.fileMenu(m, nm, "file-explorer-context-menu");   // plugin-views: workspace "file-menu" rows, after a rule
  placeMenu(m, e.clientX, e.clientY);   /* R22: viewport-clamped by measured size */
}

/* graphctx GC29-GC31 (recon-graphctx §6): right-click a graph node. Stock opens its FILE
   menu at the pointer for a resolved note (global and local alike) and for an attachment
   (the same menu minus "Merge entire file with..."); a ghost, a tag node and the empty
   canvas open nothing. The first row is the file's basename as an inert label, then
   stock's groups with a rule between them: [Open in new tab, Open in new window]
   [Move file to..., Bookmark..., Merge entire file with...] [Copy path] [Open linked view]
   [Open in default app, Show in system explorer, Reveal file in navigation] [Delete file].
   GC29: a row we cannot back is OMITTED, never shown dead, and a group left empty takes
   its rule with it. Every verb here is note-only (open / move / bookmark / reveal /
   delete address a .md by name), so an attachment's menu is its label row alone until
   an attachment backend exists. [mt:gnode:<gg|lg>:<kind>:<name>] names the node the
   browser's hit test handed us, so a phase asserts the menu of the node it aimed at. */
function graphNodeMenu(e, hit, scope) {
  e.preventDefault();
  e.stopPropagation();
  closeMenu();
  const nm = hit.n, note = hit.kind === 0;
  const m = document.createElement("div");
  m.className = "ctxmenu";
  const { item, sep } = bmMenuItems(m);
  const label = () => {
    const d = document.createElement("div");
    d.className = "mlbl";
    d.textContent = nm.split("/").pop();
    m.appendChild(d);
  };
  label();
  const groupsOf = [];
  if (note) {
    groupsOf.push([["Open in new tab", () => openNewTab(nm)]]);                       // WIRED: openNewTab (opentab REQ-8/9)
    groupsOf.push([["Move file to...", null],                                          // WIRED below: moveNoteTo behind the in-place folder list (R38.16)
                   [bmCache.includes(nm) ? "Remove bookmark" : "Bookmark...", () => toggleBm(nm)]]);   // WIRED: toggleBm (R20.4)
    groupsOf.push([["Reveal file in navigation", () => bmReveal(nm)]]);                // WIRED: bmReveal (R38.28)
    groupsOf.push([["Delete file", () => askDelete(nm), "del"]]);                      // WIRED: askDelete, the link-counting confirmation (R38.29)
  }
  const pickFolder = async () => {
    let fl = [];
    try { fl = await inv("list_folders"); } catch (err) { fl = []; }
    const here = nm.includes("/") ? nm.slice(0, nm.lastIndexOf("/")) : "";
    m.innerHTML = "";
    label();
    sep();
    if (here) item(I18N.m("(vault root)"), () => moveNoteTo(nm, ""));
    for (const f of fl) if (f !== here) item(f, () => moveNoteTo(nm, f));
    if (m.children.length === 2) item(I18N.m("(no other folder)"), () => {});
    clampMenu(m);                        // re-clamp NOW: updateTitle() below must publish [mg:]/[mgy:] of the PLACED list
    setTimeout(() => { clampMenu(m); updateTitle(); }, 0);   // late layout (fonts/async rows) re-clamps AND re-publishes
    updateTitle();
  };
  for (const grp of groupsOf) {
    sep();
    for (const [l, fn, cls] of grp) {
      if (l === "Move file to...") {
        const d = document.createElement("div");
        d.textContent = l;
        d.onmousedown = ev => ev.stopPropagation();
        d.onclick = () => pickFolder();          // the menu stays open and becomes the folder list
        m.appendChild(d);
        continue;
      }
      item(l, fn);
      if (cls) m.lastChild.className = cls;
    }
  }
  m.dataset.mt = "gnode:" + scope + ":" + (note ? "note" : "att") + ":" + nm.replace(/[|\]:]/g, "");
  placeMenu(m, e.clientX, e.clientY);   /* R22: viewport-clamped by measured size */
}

// R23 (feedback #15) built this helper because the four creation paths
// disagreed about the new note's body: cmdNewNote seeded an H1 of the note's
// own name inline, while the three INDIRECT paths (an unresolved wikilink
// clicked in live preview, the same in reading view, a ghost node clicked in
// the graph) wrote "". ONE shared seam was the fix, not four edits — and it is
// why feedback #20 below is a one-line change instead of four.
// SUPERSEDED BY feedback #20: the seeded heading is gone (see the block below);
// what R23 still buys is that every path funnels through here.
/* F4 (dataloss-audit): creation must never replace an existing note with a
   stub. The backend uses create_new(2) — the kernel's atomic exists-check —
   so unlike a JS-side notesCache test there is no window for another writer
   (git checkout, sync client, the 1000ms-stale index) to land a real file
   between check and truncate. "exists" is not an error here: every creation
   path means "take me to Foo", so the caller opens the existing note (Obsidian
   behaviour); nothing is overwritten either way. -> "ok" | "exists" | "err" */
/* feedback #20: creation materializes NOTHING. Obsidian's brand-new note is a
   ZERO-BYTE file (recon Q1: Ctrl+N -> Untitled.md, wc -c = 0); the big title
   the user sees is the INLINE TITLE — a render of the FILENAME (mkInlineTitle)
   that lives in no file. This is the single seam all four creation paths share,
   so the default body is "" here and nowhere else; the rust command defaults an
   absent `content` to "" too, so neither side can re-mint a heading alone. */
async function createNote(name, content) {
  const body = content != null ? content : "";
  try { await inv("create_note", { name, content: body }); }
  catch (e) {
    if (errStr(e) === "exists") return "exists";
    saveFailed(name, e);
    return "err";
  }
  await afterWrite(name);
  return "ok";
}

async function writeNote(name, content) {   // every save funnels here so graphs live-update
  const t0 = perf.now();
  await inv("write_note", { name, content });   // F1: REJECTS if the bytes did not land
  await afterWrite(name);
  perf.mark("save", t0, { bytes: content.length });
}
async function afterWrite(name) {           // bookkeeping shared by write + create
  markStale(name);                          // R20: inactive tabs on this note re-read on activation
  const fresh = !notesCache.includes(name);
  if (fresh) await refreshTree();           // R20: a NEW note is the only save that changes the tree
  if (PLGNW) try { PLGNW(name, fresh); } catch (e) { console.error("[plugin] noteWritten:", e); }   // plugins: create / modify + re-index, like stock
  for (const g of groups()) if (g.graphOn && g.graphRefresh) await g.graphRefresh();
  /* perfhunt P9: the Backlinks tab of note X lists OTHER notes only (linked
     mentions skip self-links, unlinked_in skips X itself), so saving X — an
     existing note, no tree change — cannot change what it shows. Typing in X
     autosaved every few keys and each save re-ran the pane (huge: ~120 ms JS
     + ~75 ms layout, landing in the next keystroke's frame). Any other tab,
     any other note, a NEW note: refresh as before. */
  if (rightOpen && (fresh || rTab !== "bl" || name !== rpNote || rpNote === "-")) rSchedule();   // rsidebar: list panes refresh (200ms)
}

/* F1 (dataloss-audit): a save that did not land must be VISIBLE and must not
   mark the buffer clean. write_note now rejects on ENOSPC/EROFS/EACCES, and
   saveBuf() — the single write seam for the active note under R11.3 — surfaces
   the failure (banner + census [saveerr:<note>]) and returns false, so the tab
   keeps its base and stays dirty: the next debounce / ctrl+s retries the same
   bytes. Swallowing it costs every edit of a whole session with zero signal. */
let saveErr = "";
/* R31.9 last drop outcome, declared up here with saveErr so updateTitle (below)
   can never read it through a temporal-dead-zone. The drop code itself is in
   the R31 section further down. */
let dropTok = "", dropT = null, dropAtTok = "";
let pasteTok = "", pasteN = 0, pasteR = 0;   // gh-paste census (attachPaste), declared before updateTitle can run
/* R24.6 explorer drag-to-move, declared here for the same reason as dropTok:
   updateTitle() reads both and runs from load-time code ABOVE the explorer
   section, where a `let` in its own section would be a temporal-dead-zone
   throw rather than an empty token. [dragt:] is live (a drag is up, this is
   the destination it resolved to), [mv:] is the last completed move. */
let dragTok = "", mvTok = "";
/* F2 test hook: the vault-switch race lives inside the debounce window, so it
   is not mechanically reproducible at 250ms — OPENSIDIAN_SAVE_MS widens it for
   the smoke (backend save_debounce_ms; default 250 in every normal run). */
let SAVE_MS = 250;
/* save-maxwait: the longest an edit waits in RAM while typing never pauses for
   SAVE_MS — a continuous burst reaches disk at least this often (scheduleSave). */
const SAVE_MAX_MS = 2000;
const errStr = e => String((e && e.message) || e);
function saveFailed(name, e) {
  saveErr = String(name).replace(/[\[\]|]/g, "").slice(0, 60);
  const b = $("saveerr");
  b.textContent = "Save failed — " + name + ": " + errStr(e).slice(0, 120);
  b.hidden = false;
  updateTitle();
}
/* the banner is persistent by design (F1), so exactly one thing retires it: a
   write to the vault that DID land. Was inline in saveNote; named because the
   Link seam (rBacklinks) needs the same three lines and a second copy of them
   is how the two surfaces drift apart. */
function saveCleared() {
  if (!saveErr) return;
  saveErr = ""; $("saveerr").hidden = true; updateTitle();
}
// typing-j: [svq:n,bytes] = the count and UTF-8 size of the last save whose
// bytes are on disk. Set only AFTER the write resolved, so any census title that
// shows it was BUILT after that flush: its [buf:] is a model read ordered with
// the flush, which is what typing J compares a disk sample against (the native
// title is an async IPC behind the save, so a bare [buf:] can predate it).
let svqN = 0, svqB = 0;
function svqTok() { return " [svq:" + svqN + "," + svqB + "]"; }
async function saveNote(name, content) {    // true == the bytes are on disk
  try { await writeNote(name, content); }
  catch (e) { saveFailed(name, e); return false; }
  svqN++; svqB = new TextEncoder().encode(content).length;
  requestAnimationFrame(updateTitle);         // publish [svq:] (one coalesced title per frame)
  saveCleared();
  return true;
}

/* F2 (dataloss-audit): a timer armed in vault A fires AFTER the swap and
   writes A's buffer into B's same-named note — two notes damaged by one
   action, and A's own edits never reach A. Every path that leaves a vault
   flushes first and then clears the handle UNCONDITIONALLY: losing a 250ms
   burst is strictly better than writing it into the wrong vault. */
/* vbswitch (symptom 1): -> the notes whose bytes did NOT reach disk. A failed
   flush used to be ignored here and the switch went on to exit this process,
   taking the typed edit with it (saveNote had put the banner up on a window
   about to vanish). openVault now refuses to leave while any buffer is still
   dirty after its flush. */
async function leaveVault() {
  if (!state) return [];
  const lost = [];
  for (const h of groups()) {
    try { await flushSave(h); }
    catch (e) { /* an IPC fault: the buffer reads dirty below */ }
    finally { clearTimeout(h.saveT); h.saveT = null; }
    if (bufDirty(h)) lost.push(curOf(h) || "?");
  }
  // R28: the LAYOUT timer is process-wide, so the loop above cannot reach it.
  // Same rule as the buffers — flush into the vault we are leaving, then make
  // sure nothing from it can still fire into the next one.
  try { await wsLeave(); } catch (e) { /* a layout is never worth blocking a switch */ }
  try { await lsFlush(); } catch (e) { /* treefold: the fold records go to the vault we leave, same rule */ }
  return lost;
}

/* -> true iff bytes reached DISK in this call (false = nothing needed writing,
   or the write failed and the banner is up).

   tabclose: this used to `return` on `!g.saveT` — "no pending timer, nothing
   to write". That is true for every buffer the EDITOR filled (typing arms the
   debounce) and false for the one buffer that matters here: undoCloseTab
   restores rescued keystrokes with reloadInPlace, which arms no timer, so the
   tab read DIRTY and flushed NOTHING, and the next close dropped the rescue on
   the floor (phase_tabrepro RP4 at cdb768f: seq=5 dirty=1 flushed=1 with the
   bytes nowhere on disk). The timer is not the question — the BUFFER is. */
async function flushSave(g) {               // write g's pending edits NOW
  if (!g) return false;
  lpCommit(g);                              // fold any active lp raw row first
  const armed = !!g.saveT;
  clearTimeout(g.saveT); g.saveT = null;
  if (!armed && !bufDirty(g)) return false; // genuinely nothing at risk
  return await saveBuf(g);                  // R11.3 merge-before-write
}
/* "does the active tab hold bytes the disk does not have?" — the one test
   behind both the [dirty:] census and every flush decision. A non-note tab
   (kind) and a tab with no base have no buffer of their own. */
function bufDirty(g) {
  if (!g || g.active < 0) return false;
  const t = g.tabs[g.active];
  return !!(t && !t.kind && t.base !== undefined && bufOf(g) !== t.base);
}

/* ---------- group DOM + layout render ---------- */
function mkGroup() {
  const g = { id: gidSeq++, tabs: [], active: -1,
              graphOn: false, graphRefresh: null, sim: null, saveT: null,
              lpActive: null, view: null };
  const pane = document.createElement("div");
  // #59 slice 2: Obsidian compat classes NEXT TO ours, so a theme rule written for Obsidian's
  // tab group reaches this chrome. A pane = one tab group (.workspace-tabs, + .mod-active while
  // focused), its strip = .workspace-tab-header-container(-inner), each tab = .workspace-tab-header
  // (+ .is-active) with -inner-title / -inner-close-button. Our own classes stay the styling anchors.
  pane.className = "pane workspace-tabs";
  pane._g = g;                                   // R20: gOf(el) — event-time group lookup
  pane.innerHTML =
    // R4X.1 (navbtn): Back/Forward live at the LEFT edge of the view header,
    // before the tabs — Obsidian 1.13.7 measured placement (docs/recon-navbtn
    // §1: back then forward, thin chevrons, ~28px apart, left of the title).
    // Obsidian's titlebar variant is NOT copied: our titlebar is a gated surface
    // (phases hdrdragwm/wmframe) — divergence recorded in the recon README.
    '<div class="tabbar workspace-tab-header-container"><div class="navbtns">' +
      '<button class="navbtn navback" title="Navigate back" disabled>' +
        '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M15 5l-7 7 7 7"/></svg></button>' +
      '<button class="navbtn navfwd" title="Navigate forward" disabled>' +
        '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M9 5l7 7-7 7"/></svg></button>' +
    '</div><div class="tabs workspace-tab-header-container-inner"></div>' +
    '<button class="modebtn" hidden></button>' +   // graphhdr: born hidden — updateModeBtn shows it once a NOTE is active (a split with no tab never renders tabs)
    // graphhdr REQ-5: Obsidian's ⋮ "More options" (lucide-more-vertical) at the header's
    // right end on EVERY main-area view kind; its menu depends on the kind (hdrMenu).
    '<button class="morebtn" title="More options" aria-label="More options">' +
      '<svg viewBox="0 0 24 24" fill="currentColor" stroke="none"><circle cx="12" cy="5" r="1.6"/><circle cx="12" cy="12" r="1.6"/><circle cx="12" cy="19" r="1.6"/></svg></button></div>' +
    '<div class="content">' +
      '<canvas class="graph" hidden></canvas>' +
      '<div class="ac" hidden></div>' +
      '<div class="status status-bar" hidden><span class="st-bl"></span><span class="st-wc"></span><span class="st-cc"></span></div>' +
    '</div>';
  g.pane = pane;
  const q = s => pane.querySelector(s);
  g.tabsEl = q(".tabs"); g.modebtn = q(".modebtn"); g.morebtn = q(".morebtn"); g.content = q(".content");
  g.tabsEl.addEventListener("dblclick", e => tabDblClick(e, g));   // issue #142: delegated — renderTabs rebuilds the tabs between the two clicks
  g.navback = q(".navback"); g.navfwd = q(".navfwd");
  g.graph = q(".graph");
  g.acEl = q(".ac"); g.status = q(".status");
  g.stBl = q(".st-bl"); g.stWc = q(".st-wc"); g.stCc = q(".st-cc");
  pane.addEventListener("mousedown", () => focusGroup(g), true);  // R6.3: click focuses
  // graphhdr REQ-4: Ctrl+Click = Obsidian's "open to the right" (a linked pane in the OTHER mode)
  g.modebtn.onclick = e => (e.ctrlKey || e.metaKey) ? modeOpenRight(g) : cmdToggleMode(g);
  g.morebtn.onmousedown = e => e.stopPropagation();   // the document mousedown closes menus; this button OPENS one
  g.morebtn.onclick = e => { if (menuEl && menuEl.dataset.hdr === String(g.id)) { closeMenu(); return; } hdrMenu(e, g); };
  // R4X.2 (navbtn): the buttons walk THIS pane's history through the R19
  // model (histGo — same entry point as Alt+Left/Right, mouse 8/9, palette).
  // A disabled button never fires (native disabled), matching Obsidian's
  // measured no-op (docs/recon-navbtn §2); histGo's own range guard backs
  // that up even if the disabled paint were ever stale.
  g.navback.onclick = () => histGo(-1, g);
  g.navfwd.onclick = () => histGo(1, g);
  // R4X.5: plain right-click drops the history menu (navHistMenu — Obsidian's
  // measured gesture, docs/recon-navbtn §4); a disabled button opens nothing.
  g.navback.oncontextmenu = e => navHistMenu(e, g, -1, g.navback);
  g.navfwd.oncontextmenu = e => navHistMenu(e, g, 1, g.navfwd);
  attachView(g, mkView(g));                      // scratch view until the first tab adopts it
  return g;
}

/* R20 (#d) per-tab VIEW retention (Obsidian keeps every leaf's view alive):
   view = { editor (hidden model textarea), lp, preview, lp* state, loaded }.
   Every note tab owns one; all of a group's views live in .content, the
   active one shown, the rest display:none. Switching tabs = attachView
   (re-point g.editor/g.lp/g.preview + swap display) — no read, no render,
   no caret re-find. A view re-renders only when its file changed (t.stale:
   watcher / another tab saved it).
   Tab objects move by reference between groups; their view nodes follow
   (attachView re-parents) and handlers resolve the group via gOf(). */
function mkView(g) {
  const v = { g, tab: null, loaded: false, scrollTop: 0,
              lines: null, rowSrc: null, undo: [], redo: [], lpActive: null, lpLines: 0 };
  const ed = document.createElement("textarea");
  ed.className = "editor"; ed.spellcheck = false; ed.style.display = "none";
  ed.placeholder = "# write markdown, link with [[Note]]";
  const lp = document.createElement("div"); lp.className = "lp";
  const pv = document.createElement("div"); pv.className = "preview markdown-rendered";   // stock reading-view root class: a theme's .markdown-rendered rules reach it (AnuPpuccin: .internal-link decoration none)
  lp.classList.toggle("is-readable-line-width", rlwOn); pv.classList.toggle("is-readable-line-width", rlwOn);   // minimalmargin
  v.editor = ed; v.lp = lp; v.preview = pv;
  v.lines = [""];                                 // the seed doc (CM6 state.doc is the model)
  Ed.mount(v);                                    // cm6-editor: a CM6 EditorView inside lp (the scroller)
  // R17: click below the last row (empty pane space) = caret at the end of
  // the note, like Obsidian; rows themselves get the native caret placement
  lp.addEventListener("mousedown", e => {
    const g = v.g;
    /* R25.13f: a POINTER CLICK inside this editor is one of the three things
       that remove the search flash (the others are the next result click and
       the editor instance going away). Keystrokes, blur, undo and tab
       switches do NOT — that was measured, shots 19-25, and the flash is
       stored on the view precisely so nothing else has to remember it. */
    if (g) scClear(g);
    const sc = Ed.scOf(lp);              // #125: the CM6 scroller fills .lp, so an empty-space click lands on it
    if ((e.target !== lp && e.target !== sc) || g.graphOn) return;
    // R34.15: the ::before is not an event target — a click on the title's ink
    // reports .lp itself, so the title band is identified by GEOMETRY. Inside
    // it a single press is inert and the DOUBLE click opens the rename surface (R34.1, issue #142); anywhere else below the
    // last row keeps R17's "caret at the end of the note".
    // issue #142 (operator 2026-11-16, diverges from stock on purpose): a SINGLE press on the band opens
    // nothing and moves no caret; only the double click below opens the rename surface.
    if (titleHit(sc, e.clientX, e.clientY)) { e.preventDefault(); return; }
    e.preventDefault();
    const L = Ed.lines(g);
    Ed.place(g, L.length - 1, L[L.length - 1].length);
  });
  // issue #142: DOUBLE CLICK on the title band = the R34 rename surface, caret at the click point
  // (openTitleEdit maps (x, y) into the editor with caretRangeFromPoint).
  lp.addEventListener("dblclick", e => {
    const g = v.g;
    const sc = Ed.scOf(lp);              // approach B: the CM6 scroller fills .lp and carries the title band
    if (!g || (e.target !== lp && e.target !== sc) || g.graphOn || e.button !== 0) return;
    if (!titleHit(sc, e.clientX, e.clientY)) return;
    e.preventDefault();
    openTitleEdit(g, sc, e.clientX, e.clientY);
  });
  return v;
}
function attachView(g, v) {          // v becomes g's live editor/lp/preview
  if (g.view === v) return;
  // R26: the find bar belongs to the NOTE it was opened on. Its hits are model
  // positions in THAT text, and its marks are spans in THAT view's rows — both
  // are meaningless one tab later, and the marks would ride back into the old
  // view when it is re-attached. Closing here (without moving the caret: this
  // is a tab switch, not an Escape) is the one choke point every swap passes.
  if (g.find && g.find.open) fClose(g, false);
  const old = g.view;
  if (old && old.g === g) {          // skip when old already moved to another group (tab drop)
    // #125: the edit position leaves as a CM6 line anchor (display:none drops scrollTop); loadActive lands it
    Object.assign(old, { lpActive: g.lpActive, lpLines: g.lpLines, scrollTop: Ed.scOf(old.lp).scrollTop, snap: old.cm ? Ed.snapOf(old.cm) : null });
    old.lp.style.display = old.preview.style.display = "none";
  }
  v.g = g;
  if (v.editor.parentNode !== g.content) g.content.prepend(v.editor, v.lp, v.preview);
  g.view = v; g.editor = v.editor; g.lp = v.lp; g.preview = v.preview;
  g.lpActive = v.lpActive; g.lpLines = v.lpLines;
}
function viewOf(g, t) {              // the tab's view; a tab-less scratch view is adopted
  if (t.view) return t.view;
  const v = g.view && !g.view.tab ? g.view : mkView(g);
  v.tab = t; t.view = v;
  return v;
}
function dropView(t) {               // tab closed: its nodes go
  const v = t.view; if (!v) return;
  v.editor.remove(); v.lp.remove(); v.preview.remove();
  if (v.g && v.g.view === v) attachView(v.g, mkView(v.g));
  t.view = null;
}
function markStale(name) {           // a save of `name` -> every INACTIVE retained view of it re-reads on activation
  for (const h of groups()) for (const t of h.tabs)
    if (!t.kind && t.name === name && h.tabs[h.active] !== t && t.view && t.view.loaded) t.stale = true;
}

function layoutEl(node) {         // split tree -> DOM; flex weights from fractions
  if (!node.children) return node.pane;
  const d = document.createElement("div");
  d.className = "split " + node.dir;
  node.el = d;
  node.children.forEach((c, i) => {
    if (i > 0) d.appendChild(divider(node));
    d.appendChild(layoutEl(c));
  });
  applyFlex(node);
  return d;
}
const elOf = node => (node.children ? node.el : node.pane);
function applyFlex(node) {        // node.fractions -> child flex weights (in place, no rebuild)
  node.children.forEach((c, i) => { elOf(c).style.flex = ((node.fractions && node.fractions[i]) || 1) + " 1 0"; });
}

// R6.6: draggable divider between split siblings — drag re-weights
// node.fractions (each side floored at 15% of the split), flex updated live.
// R20: siblings are resolved at mousedown from the DOM (the split's children
// are inserted/removed in place now, so a captured index would go stale).
function divider(node) {
  const h = document.createElement("div");
  h.className = "divider " + node.dir;
  h.addEventListener("mousedown", e => {
    e.preventDefault();
    e.stopPropagation();               // don't let mousedown-to-focus swallow it
    const box = node.el, row = node.dir === "row";
    const i = [...box.children].filter(c => c.classList.contains("divider")).indexOf(h);
    const els = [elOf(node.children[i]), elOf(node.children[i + 1])];
    if (!node.fractions) node.fractions = node.children.map(() => 1);
    const total = node.fractions.reduce((a, b) => a + b, 0);
    const r = box.getBoundingClientRect();
    const size = row ? r.width : r.height;
    const f0 = node.fractions[i], f1 = node.fractions[i + 1];
    const p0 = row ? e.clientX : e.clientY;
    const min = 0.15 * total;
    const move = ev => {
      if (f0 + f1 < 2 * min || size <= 0) return;
      const df = ((row ? ev.clientX : ev.clientY) - p0) / size * total;
      const a = Math.min(Math.max(f0 + df, min), f0 + f1 - min);
      node.fractions[i] = a;
      node.fractions[i + 1] = f0 + f1 - a;
      els[0].style.flex = a + " 1 0";
      els[1].style.flex = (f0 + f1 - a) + " 1 0";
    };
    const up = () => {
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
      updateTitle();                   // republish [fx:...] census for probes
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  });
  return h;
}

function renderLayout() {         // boot / vault switch only — every later change edits the DOM in place (R20)
  const main = $("main");
  main.innerHTML = "";
  main.appendChild(layoutEl(state.root));
  placeRToggle();
  updateTitle();
}

/* ---------- R28 WORKSPACE PERSISTENCE: quit, relaunch, your layout is there ---
   The file is the vault's own `.obsidian/workspace.json`, in OBSIDIAN's shape
   (R28.1/R28.16) — an opensidian vault stays openable by Obsidian and back.
   Shape, as measured off an Obsidian vault:
     { main:  { id, type:"split", direction:"vertical"|"horizontal",
                children: [ { id, type:"tabs", currentTab?, dimension?,
                              children: [ { id, type:"leaf",
                                            state:{ type:"markdown",
                                                    state:{ file, mode, source },
                                                    icon, title } } ] } ] },
       left / right: the sidebars, same node grammar, `collapsed` on the split,
       active: <the focused LEAF's id>,
       lastOpenFiles: [names, newest first] }
   Two shape details that are not decoration:
     R28.5  `currentTab` is OMITTED when it is 0 — Obsidian writes it only when a
            tab other than the first is active, and a file that carries it
            anyway is a file Obsidian did not write.
     R28.6  a split child's size is a PERCENTAGE (`dimension`), never pixels, so
            a layout restored into a differently sized window keeps its
            PROPORTIONS instead of overflowing or leaving a gap.
   `direction` is Obsidian's, and it is the OPPOSITE word to ours: Obsidian's
   "vertical" split stands its children side by side (our dir:"row"), its
   "horizontal" stacks them (our dir:"col"). Translated in exactly two places
   (wsNode and wsNodeIn) so the confusion cannot spread.
   R28.4 leaf ids are STABLE across restarts: an id is minted once per tab and
   then carried through the file, so a restore is a restore (the ids the next
   save writes are the ids the last one wrote) rather than a rebuild. */
const WS_VIEW_L = { files: "file-explorer", search: "search", bm: "bookmarks" };
const WS_VIEW_R = { bl: "backlink", out: "outgoing-link", tags: "tag", toc: "outline" };
let wsWrites = 0;        // successful write_workspace calls THIS PROCESS (census [ws:])
let wsRestored = 0;      // leaves rebuilt from the file on this launch
let wsDropped = 0;       // R28.17: leaves whose file was gone, dropped instead of failing
let wsT = null, wsLast = "", wsIds = {}, wsInFlight = null;
let wsGrp = {};          // W3: link-group key ("L<link>" | "G<group id>") -> the 16-hex `group` value on file
/* W4 (F6, frozen): what this app does not understand it hands back unchanged.
     wsExtra   top-level keys other than WS_TOP, in file order (Obsidian drops
               them; keeping them is the documented safe divergence)
     wsSideRaw the left / right sidebar subtree AS READ. Obsidian keeps several
               leaves per sidebar (file-explorer+search+bookmarks; backlink+
               outgoing+localgraph+tag+all-properties+outline; `width`) and
               opensidian shows one pane at a time: writing only that one leaf
               would delete the rest from an Obsidian vault opened here once
     wsSide0   the pane each sidebar showed right after the restore. While it
               is unchanged the file's currentTab stands — it may name a leaf
               there is no pane for here (an Obsidian sidebar local graph) */
let wsExtra = null, wsSideRaw = {}, wsSide0 = {};
const WS_TOP = ["main", "left", "right", "active", "lastOpenFiles"];
const WS_KNOWN = new Set(["markdown", "graph", "localgraph", "empty"]);
const wsClone = o => JSON.parse(JSON.stringify(o));
const wsId = () => {     // Obsidian's ids are 16 hex chars; the VALUE is opaque, only stability matters
  let s = "";
  for (let i = 0; i < 16; i++) s += ((Math.random() * 16) | 0).toString(16);
  return s;
};
const wsIdOf = (o, k) => (o[k] || (o[k] = wsId()));
// Obsidian stores VAULT PATHS WITH THE EXTENSION ("file": "sub/A.md", lastOpenFiles
// ["sub/A.md"]); a tab here is named without it. Convert at the file boundary
// only — a bare name in a leaf is a file Obsidian would not open (gate 1247154).
const wsPathOut = n => n + ".md";
const wsPathIn = f => (typeof f === "string" && f.endsWith(".md")) ? f.slice(0, -3) : f;
// W2 (F1/F2): the two graph views are leaves too — global graph and local graph
// persist with Obsidian's type/state; any other kind (none today) is not written.
const wsPersistable = t => !!t && typeof t.name === "string" &&
  (!t.kind || t.kind === "gg" || (t.kind === "unk" && !!t.raw) || (t.kind === "lg" && typeof t.center === "string" && !!t.center));
const WS_GICON = "lucide-git-fork";
// F2: `options` is 23 keys of Obsidian graph settings. Only three mean anything
// here (depth, incoming, outgoing); the rest ride along OPAQUE in t.opts so a
// Obsidian file loses nothing by passing through (W2 frozen: round-tripped as-is).
function wsLgOpts(t) {
  const o = Object.assign({}, t.opts && typeof t.opts === "object" ? t.opts : {});
  o.localJumps = t.depth; o.localBacklinks = !!t.inc; o.localForelinks = !!t.out; o.localInterlinks = !!t.inter;
  // ggpanel: stock's local leaf options always state the whole panel layout (close + the four
  // collapse-*), from creation on (recon goal/ggpanel L1/L2) — fill what the tab has not written yet
  const gc = t.gc || gcParse(o);
  if (typeof o.close !== "boolean") o.close = !!gc.close;
  for (const [k, , , ck] of GC_SECS) if (typeof o[ck] !== "boolean") o[ck] = !!gc.cs[k];
  return o;
}
function wsLeaf(t) {
  if (t.kind === "unk") {                    // W4: the leaf as read, id and all; `group` is re-decided by wsNode
    const l = wsClone(t.raw);
    delete l.group;
    return l;
  }
  if (t.kind === "gg")                       // F1: state is EMPTY in Obsidian
    return { id: wsIdOf(t, "lid"), type: "leaf",
             state: { type: "graph", state: {}, icon: WS_GICON, title: "Graph view" } };
  if (t.kind === "lg")                       // F2: main-area lg is bound to its stored file
    return { id: wsIdOf(t, "lid"), type: "leaf",
             state: { type: "localgraph", state: { file: wsPathOut(t.center), options: wsLgOpts(t) },
                      icon: WS_GICON, title: "Graph of " + titleOf(t.center) } };
  // R28.9: the per-tab view mode, in Obsidian's two orthogonal bits (see modeBits).
  // Without it every tab that was READING comes back as an editor.
  const st = t.read
    ? { file: wsPathOut(t.name), mode: "preview", source: !!t.src }
    : { file: wsPathOut(t.name), mode: "source", source: !!t.src };
  return { id: wsIdOf(t, "lid"), type: "leaf",
           state: { type: "markdown", state: st, icon: "lucide-file", title: titleOf(t.name) } };
}
/* W3 (F3, Obsidian 1.13.7): LINKED LEAVES CARRY A SHARED `group` (16 hex, opaque)
   on every member, and Obsidian restores them linked. Two link models live here:
   manual links (t.link, R13 — a tab-level set) and the lg auto-link (t.linkId =
   a PANE id, R7.3 — the graph follows whatever tab is active in that pane). On
   file both become one `group` value:
     t.link L                        -> key "L<L>"
     lg with linkId P                -> the active tab of pane P is its partner:
                                        that partner's "L<L>" if it has one, else "G<P>"
     the active note of a pane some lg follows -> "G<pane id>"
   An lg whose partner is not a note (a graph is focused there) writes no group:
   a group of one links nothing. The hex is minted once per key and remembered
   (wsGrp), and wsLinksIn seeds it from the file, so a restore writes back the
   bytes it read (Obsidian: byte-identical across relaunch). */
function wsLkPartner(pid) {
  const h = groups().find(x => x.id === pid);
  const pt = h && h.active >= 0 ? h.tabs[h.active] : null;
  return pt && !pt.kind && wsPersistable(pt) ? pt : null;
}
function wsGroupKey(t, g) {
  if (t.link != null) return "L" + t.link;
  if (t.kind === "lg") {
    if (t.linkId == null) return null;
    const pt = wsLkPartner(t.linkId);
    return pt ? (pt.link != null ? "L" + pt.link : "G" + t.linkId) : null;
  }
  if (t.kind || g.tabs[g.active] !== t) return null;
  return groups().some(h => h.tabs.some(x => x.kind === "lg" && x.linkId === g.id && wsPersistable(x)))
    ? "G" + g.id : null;
}
function wsNode(node) {
  if (node.children) {
    const kids = node.children.map(wsNode);
    const fr = node.fractions || [];
    const tot = fr.reduce((a, b) => a + (b || 0), 0) || kids.length;
    kids.forEach((k, i) => { if (k) k.dimension = Math.round(((fr[i] != null ? fr[i] : 1) / tot) * 1e4) / 1e2; });
    return { id: wsIdOf(node, "wid"), type: "split",
             children: kids.filter(Boolean),
             direction: node.dir === "row" ? "vertical" : "horizontal" };
  }
  // #242: the empty leaf is written as Obsidian writes it (one leaf of type `empty`), never a 0-leaf layout
  if (emptyLeaf(node))
    return { id: wsIdOf(node, "wid"), type: "tabs",
             children: [{ id: wsIdOf(node, "eid"), type: "leaf", state: { type: "empty", state: {} } }] };
  const tabs = node.tabs.filter(wsPersistable);
  const act = node.active >= 0 ? tabs.indexOf(node.tabs[node.active]) : -1;
  const o = { id: wsIdOf(node, "wid"), type: "tabs", children: tabs.map(t => {
    const l = wsLeaf(t), k = wsGroupKey(t, node);
    if (k) l.group = wsIdOf(wsGrp, k);      // F3: Obsidian writes `group` after `state`, on EVERY member
    return l;
  }) };
  if (act > 0) o.currentTab = act;          // R28.5: 0 is written by its ABSENCE
  return o;
}
function wsSide(which) {
  const open = which === "left" ? sideOpen : rightOpen;
  const view = which === "left" ? (WS_VIEW_L[sidePane] || "file-explorer") : (WS_VIEW_R[rTab] || "backlink");
  // R28.11: a sidebar leaf carries its OWN view state, not just which pane is
  // showing. Obsidian's search leaf comes back still holding its query, so the
  // query travels in the leaf's state where Obsidian puts it.
  const lst = which === "left" && sidePane === "search" ? { query: $("sinput").value } : {};
  if (wsSideRaw[which]) return wsSideKeep(which, view, open, lst);
  const o = { id: wsIdOf(wsIds, which), type: "split", direction: "horizontal",
              children: [{ id: wsIdOf(wsIds, which + "tabs"), type: "tabs",
                           children: [{ id: wsIdOf(wsIds, which + "leaf"), type: "leaf",
                                        state: { type: view, state: lst } }] }] };
  // R28.10: the key is ABSENT when the sidebar is open, not `false` — Obsidian
  // writes `collapsed` only for a collapsed sidebar, and a file carrying
  // `collapsed: false` is a file Obsidian did not write.
  if (!open) o.collapsed = true;
  return o;
}
/* W4: a sidebar that came from the file is written back AS READ, with only the
   three facts this app owns laid over it: collapsed, which leaf is showing
   (only once the user has changed pane — until then the file's currentTab
   stands), and the search leaf's query. Every other leaf, id, key and `width`
   rides through untouched. */
function wsSideTabs(o) {
  const ts = [];
  (function walk(n) {
    if (!n || typeof n !== "object" || !Array.isArray(n.children)) return;
    if (n.type === "tabs") ts.push(n); else n.children.forEach(walk);
  })(o);
  return ts;
}
function wsSideKeep(which, view, open, lst) {
  const cur = which === "left" ? sidePane : rTab;
  const moved = cur !== wsSide0[which];
  const has = tn => tn.children.some(l => l && l.state && l.state.type === view);
  const rts = wsSideTabs(wsSideRaw[which]);
  if (moved && rts.length && !rts.some(has))    // a pane the file had no leaf for: ADD one (never replace),
    rts[0].children.push({ id: wsId(), type: "leaf", state: { type: view, state: {} } });   // kept in raw so its id is stable
  const o = wsClone(wsSideRaw[which]);
  let hit = null;
  for (const tn of wsSideTabs(o)) {
    const i = tn.children.findIndex(l => l && l.state && l.state.type === view);
    if (i >= 0) { hit = { tn, i }; break; }
  }
  if (moved && hit) { if (hit.i > 0) hit.tn.currentTab = hit.i; else delete hit.tn.currentTab; }
  if (hit && lst.query !== undefined) {
    const ls = hit.tn.children[hit.i].state;
    ls.state = Object.assign({}, ls.state && typeof ls.state === "object" ? ls.state : {}, lst);
  }
  if (open) delete o.collapsed; else o.collapsed = true;
  return o;
}
function wsDoc() {
  const ft = fg() && fg().active >= 0 ? fg().tabs[fg().active] : null;
  const d = {
    main: wsNode(state.root),
    left: wsSide("left"),
    right: wsSide("right"),
  };
  // W4: unknown top-level keys, where Obsidian puts its own extra key (left-ribbon)
  if (wsExtra) for (const k of Object.keys(wsExtra)) d[k] = wsClone(wsExtra[k]);
  return Object.assign(d, {
    active: wsPersistable(ft) ? wsIdOf(ft, "lid") : emptyLeaf(fg()) ? wsIdOf(fg(), "eid") : "",   // R28.12: focus lands on the NAMED leaf (#242: or the empty one)
    // R28.15: `lastOpenFiles` is the note-use order, newest first. It is the
    // SAME list the quick switcher already keeps (mruList) rather than a second
    // one that could disagree with it — nothing reads the key back yet beyond
    // seeding that list on restore, which is exactly what the row says: written
    // for a recent-files affordance that does not exist.
    lastOpenFiles: mruList.slice(0, 20).map(wsPathOut),
  });
}
/* R28.3 — WRITTEN WHILE RUNNING, NOT AT EXIT. This is the data-loss row of the
   section and the reason there is no beforeunload/window-close handler anywhere
   in this feature: a handler that runs on a clean quit is exactly what a
   `kill -9`, an OOM kill or a power cut skips, and the layout would be lost in
   precisely the cases the user did not choose. wsTouch() is called from
   updateTitle(), which every mutation in this app already funnels through, so
   "something changed" needs no second list of call sites to fall out of date.
   THROTTLE, not debounce: the timer is armed by the first change and NOT reset
   by later ones, so continuous typing cannot starve the write forever — at most
   WS_MS of layout change is ever unwritten. The write is skipped when the
   serialized layout is byte-identical to the last one, so a typing burst costs
   one stringify and no IPC. */
const WS_MS = 400;
function wsTouch() {
  if (!state || !vaultPath || wsT) return;
  wsT = setTimeout(() => wsFlush(), WS_MS);
}
/* W6 — OFF THE note_open PATH. The throttle timer can fall due in the middle of
   an action (between two awaits of openInTab, or between its last IPC and the
   paint), and a flush there would put wsDoc + stringify + the write IPC inside
   the user-visible span. So while an action is open the flush YIELDS and
   re-arms in WS_YIELD_MS steps. The yield is CAPPED (WS_YIELD_MAX): a paint
   that never comes (hidden window, throttled rAF) must not starve R28.3, so
   after the cap the write goes anyway — worst case 400 + 2000ms unwritten,
   still inside the 5s the wspace phase asserts. `force` (wsLeave) never yields:
   a vault switch is a hard boundary. */
const WS_YIELD_MS = 50, WS_YIELD_MAX = 40;
let wsYields = 0;
async function wsFlush(force) {
  wsT = null;
  if (!state || !vaultPath) return;
  if (!force && actN > 0 && wsYields < WS_YIELD_MAX) { wsYields++; wsT = setTimeout(() => wsFlush(), WS_YIELD_MS); return; }
  wsYields = 0;
  let doc, s;
  try { doc = wsDoc(); s = JSON.stringify(doc); } catch (e) { return; }   // never let a census update throw
  if (s === wsLast) return;
  // The vault is captured HERE, with the bytes it describes, and travels with
  // them: everything below this line is asynchronous, and `vaultPath` is not a
  // constant across an await (see wsLeave). The backend refuses a write whose
  // `vault` is not the one it has open, so a layout serialized in A can never
  // land in B no matter how the timers fall.
  const v = vaultPath;
  wsInFlight = (async () => {
    try {
      await inv("write_workspace", { vault: v, layout: doc });
      if (v !== vaultPath) return;     // switched under us: the backend dropped it, so must our bookkeeping
      wsLast = s; wsWrites++;
      updateTitle();                 // republish [ws:] — the write is observable, not asserted by faith
    } catch (e) { /* R28.13/R28.17: persistence must never be able to break the session */ }
  })();
  await wsInFlight;
  wsInFlight = null;
}
/* A VAULT SWITCH IS A HARD BOUNDARY FOR THE LAYOUT WRITER, and it needs its own
   function because leaveVault's existing loop disarms `saveT` per group — it
   knows nothing about the single process-wide layout timer. Three things have
   to happen, in this order, BEFORE this process exits for a switch (vaultbleed:
   a switch is a new process now; nothing swaps a root):
     1. flush what is pending, so leaving a vault persists the layout you had
        (R28.3 is "while running", and a switch is not an exit);
     2. await any write already in flight, because clearTimeout cannot recall an
        IPC that has left;
     3. forget `wsLast` and `wsIds`. wsLast is a CONTENT dedupe: carried across
        the switch, a vault B whose layout happened to serialize identically to
        A's would have its first write skipped and keep a stale file forever.
        wsIds are the ids the FILE named (R28.4) and belong to A's file alone. */
async function wsLeave() {
  if (wsT) { clearTimeout(wsT); wsT = null; await wsFlush(true); }
  try { await wsInFlight; } catch (e) { /* its own catch already ate it */ }
  wsInFlight = null; wsLast = ""; wsIds = {}; wsGrp = {};
  wsExtra = null; wsSideRaw = {}; wsSide0 = {};          // W4: A's unknowns belong to A's file alone
}

/* ---------- R28 GROUP 2: READ IT BACK ----------------------------------------
   The inverse of wsDoc(), and deliberately written as a SEPARATE pair of
   functions rather than a generic walker: the two directions disagree about
   what is authoritative. Writing trusts the live model; READING trusts nothing
   — the file may have been written by Obsidian, by an older opensidian, by a half
   finished sync, or by a text editor. Every branch below therefore has a "this
   is not what I expected" exit that returns null, and a null anywhere means
   DROP THAT SUBTREE, never "fail the restore" (R28.17).

   THE DEGRADE RULE, stated once so the three call sites can be read against it:
     leaf  whose file is gone / has no file  -> dropped, wsDropped++  (R28.17/R28.14)
     tabs  node left with zero tabs          -> dropped, the group does not exist
     split node left with zero children      -> dropped
     split node left with ONE child          -> collapses to that child; a split
                                                with one side is not a split, and
                                                leaving it would show the user a
                                                divider they cannot remove
     nothing restorable at all               -> false, and the caller takes the
                                                ordinary first-launch path (R28.13)
   R28.8 IS AN EXPLICIT NON-GOAL: Obsidian does not restore scroll position and
   neither does this. Cloning the absence is the requirement — no hpos/scroll
   value is read here, and none is written by wsLeaf(). */
function wsGraphIn(leaf, have) {
  const ls = leaf.state, st = ls.state && typeof ls.state === "object" ? ls.state : {};
  let t;
  if (ls.type === "graph") {                         // F1: nothing to bind, nothing to check
    t = { kind: "gg", name: "Graph view", mode: "source", hist: [], hpos: -1 };
  } else {
    const c = wsPathIn(st.file);
    // a local graph of a note that is gone is dropped like that note's tab
    // (R28.17): a graph centred on nothing is not a view the user can use
    if (typeof c !== "string" || !c || !have.has(c)) { wsDropped++; return null; }
    const o = st.options && typeof st.options === "object" && !Array.isArray(st.options) ? st.options : {};
    const d = Number.isInteger(o.localJumps) ? Math.min(5, Math.max(1, o.localJumps)) : 1;
    t = { kind: "lg", name: "Graph of " + c.split("/").pop(), center: c, depth: d,
          inc: o.localBacklinks !== false, out: o.localForelinks !== false, inter: o.localInterlinks === true,
          opts: o, mode: "source", hist: [], hpos: 0 };
  }
  if (typeof leaf.id === "string" && leaf.id) t.lid = leaf.id;   // R28.4
  wsRestored++;
  return t;
}
function wsTabIn(leaf, have) {
  if (leaf && leaf.state && (leaf.state.type === "graph" || leaf.state.type === "localgraph"))
    return wsGraphIn(leaf, have);
  // W4 (F6): a leaf type this app has no view for (canvas, pdf, a plugin's view)
  // is KEPT as a placeholder tab carrying the leaf verbatim — id, slot, type,
  // state — the way Obsidian keeps a disabled plugin's leaf ("Plugin no longer
  // active"). Nothing about it is checked: its file is not ours to judge.
  const ty = leaf && leaf.state && leaf.state.type;
  if (typeof ty === "string" && ty && !WS_KNOWN.has(ty) && typeof leaf.id === "string" && leaf.id) {
    const ti = leaf.state.title;
    wsRestored++;
    return { kind: "unk", name: typeof ti === "string" && ti ? ti : ty, utype: ty, raw: wsClone(leaf),
             lid: leaf.id, mode: "source", hist: [], hpos: -1 };
  }
  const st = leaf && leaf.state && leaf.state.state;
  const f = wsPathIn(st && st.file);
  if (typeof f !== "string" || !f) return null;      // Obsidian's `empty` leaf carries no file
  if (!have.has(f)) { wsDropped++; return null; }     // R28.17 / R28.14
  const t = mkTab(f);
  // R28.9: the two orthogonal bits back out of Obsidian's two keys — the exact
  // inverse of wsLeaf(). Assigned to t.read/t.src rather than through the
  // t.mode setter, because that setter is deliberately not symmetric (setting
  // "reading" leaves the source bit alone) and would silently lose one bit.
  t.read = st.mode === "preview";
  t.src = st.source === true;
  if (typeof leaf.id === "string" && leaf.id) t.lid = leaf.id;   // R28.4: the id the file names is the id we keep
  wsRestored++;
  return t;
}
/* W3 inverse. Members of one `group`, after the degrade drops (a member whose
   note is gone is simply absent; a group left with ONE member links nothing):
     >= 2 non-graph members         -> manual link (t.link) between them
     only local graphs (>= 2)       -> manual link between them (linkSync handles lg members)
     every lg member                -> follows the pane holding the group's note
                                       (the one ACTIVE in its pane, else the first),
                                       never its own pane
   and the key the next write computes for this set is mapped to the hex on file. */
function wsLinksIn(gs) {
  const by = new Map();
  for (const g of gs) for (const t of g.tabs) {
    if (typeof t.wsg !== "string") continue;
    if (!by.has(t.wsg)) by.set(t.wsg, []);
    by.get(t.wsg).push({ g, t });
    delete t.wsg;
  }
  for (const [hex, ms] of by) {
    if (ms.length < 2) continue;
    const lgs = ms.filter(m => m.t.kind === "lg"), rest = ms.filter(m => m.t.kind !== "lg");
    const notes = rest.filter(m => !m.t.kind);
    const anchor = notes.find(m => m.g.tabs[m.g.active] === m.t) || notes[0] || null;
    let key = null;
    const man = rest.length >= 2 ? rest : (!rest.length && lgs.length >= 2 ? lgs : null);
    if (man) { const L = ++linkSeq; for (const m of man) m.t.link = L; key = "L" + L; }
    if (anchor) for (const m of lgs) if (m.g !== anchor.g) { m.t.linkId = anchor.g.id; m.t.linkTab = anchor.t; }   // linkTab: bug-graph #13
    if (!key && anchor && lgs.some(m => m.t.linkId === anchor.g.id)) key = "G" + anchor.g.id;
    if (key) wsGrp[key] = hex;
  }
}
/* #242: the ids of the main area's leaves when EVERY leaf in it is an `empty` one, else null
   (a leaf of any other type, or a malformed node, means the layout was not just the empty leaf). */
function wsEmptyLeaves(node, out = []) {
  if (!node || typeof node !== "object" || !Array.isArray(node.children)) return null;
  for (const c of node.children) {
    if (!c || typeof c !== "object") return null;
    if (c.type === "leaf") {
      if (!c.state || c.state.type !== "empty") return null;
      out.push(typeof c.id === "string" ? c.id : "");
    } else if (!wsEmptyLeaves(c, out)) return null;
  }
  return out;
}
function wsNodeIn(node, have) {
  if (!node || typeof node !== "object") return null;
  if (node.type === "split" && Array.isArray(node.children)) {
    const kids = [], dims = [];
    for (const c of node.children) {
      const k = wsNodeIn(c, have);
      if (!k) continue;                                 // a dropped child costs its share, not the split
      kids.push(k);
      // R28.6: the size on the file is a PERCENTAGE, so a layout restored into
      // a window of a different size keeps its PROPORTIONS. They are
      // renormalised over the SURVIVORS below, which is what makes a dropped
      // child give its space back instead of leaving a gap.
      dims.push(typeof c.dimension === "number" && c.dimension > 0 ? c.dimension : 1);
    }
    if (!kids.length) return null;
    if (kids.length === 1) return kids[0];
    const tot = dims.reduce((a, b) => a + b, 0) || kids.length;
    const out = { dir: node.direction === "vertical" ? "row" : "col",   // Obsidian's word is the OPPOSITE of ours
                  children: kids, fractions: dims.map(d => d / tot) };
    if (typeof node.id === "string" && node.id) out.wid = node.id;      // R28.4
    return out;
  }
  if (node.type === "tabs" && Array.isArray(node.children)) {
    const want = Number.isInteger(node.currentTab) ? node.currentTab : 0;   // R28.5: absent means 0
    const g = mkGroup();
    let act = 0;
    node.children.forEach((leaf, i) => {
      const t = wsTabIn(leaf, have);
      if (!t) return;
      if (typeof leaf.group === "string" && leaf.group) t.wsg = leaf.group;   // W3: resolved by wsLinksIn once every group exists
      // the active index must survive the drops BEFORE it: if the tab that was
      // active is itself gone, focus falls back to the nearest survivor to its
      // left rather than to a tab the user was not looking at.
      if (i <= want) act = g.tabs.length;
      g.tabs.push(t);
    });
    if (!g.tabs.length) return null;
    if (typeof node.id === "string" && node.id) g.wid = node.id;
    g.active = Math.min(act, g.tabs.length - 1);
    return g;
  }
  return null;
}
/* Read the file. Separated from wsApply so enterVault can do it BEFORE the
   first renderLayout(): renderLayout calls updateTitle, updateTitle arms
   wsTouch, and a 400ms timer that fires before we have read would overwrite the
   very file we came to restore with the empty boot layout. */
async function wsRead() {
  try { return await inv("read_workspace"); } catch (e) { return null; }
}
async function wsApply(doc, names, boot) {   // #242: boot = the launch restore (may answer "empty")
  if (!doc || typeof doc !== "object") return false;     // R28.13: missing/corrupt == first launch
  // W4: captured BEFORE anything can bail — even a file whose main area is
  // unusable must not lose its unknown keys or its sidebars on the next write
  wsExtra = {};
  for (const k of Object.keys(doc)) if (!WS_TOP.includes(k)) wsExtra[k] = wsClone(doc[k]);
  for (const k of ["left", "right"])
    if (doc[k] && typeof doc[k] === "object" && !Array.isArray(doc[k]) && wsSideTabs(doc[k]).length)
      wsSideRaw[k] = wsClone(doc[k]);
  const have = new Set(names);
  let root = null;
  try { root = wsNodeIn(doc.main, have); } catch (e) { root = null; }
  if (!root) {
    // #158: no main leaf survived (every tab closed = stock's one "empty" leaf) — the SIDEBARS are still the
    // file's: stock 1.13.7 restores a collapsed left sidebar collapsed and its next write keeps "collapsed": true.
    // Returning before wsSidesIn left them at their defaults, and wsSideKeep then erased the saved collapse.
    try { wsSidesIn(doc); } catch (e) { /* a sidebar is not worth the layout */ }
    wsSide0 = { left: sidePane, right: rTab };
    wsSideIdsIn(doc);
    // #242: a main area that holds ONLY Obsidian `empty` leaves (what closing the last tab writes, here and in
    // stock) comes back as that empty leaf, not as the first-launch note. A layout whose notes were all
    // dropped (gone from disk, unknown) still takes the first-launch path (R28.13).
    const el = wsEmptyLeaves(doc.main);
    if (boot && el && el.length) {
      const g = fg();
      if (g && !g.tabs.length) { if (typeof el[0] === "string" && el[0]) g.eid = el[0]; return "empty"; }
    }
    return false;
  }
  if (!root.children) root = { dir: "row", children: [root], fractions: [1] };
  state.root = root;
  state.focused = null;
  renderLayout();
  const gs = groups();
  // R28.12: focus lands on the leaf NAMED by `active`, not on "the first group"
  let target = gs[0];
  if (typeof doc.active === "string" && doc.active) {
    for (const g of gs) {
      const i = g.tabs.findIndex(t => t.lid === doc.active);
      if (i >= 0) { g.active = i; target = g; break; }
    }
  }
  try { wsLinksIn(gs); } catch (e) { /* a link is not worth the layout */ }
  focusGroup(target);
  for (const g of gs) if (g !== target) await loadActive(g);
  await loadActive(target);                              // the focused pane renders LAST, so it owns the caret
  // R28.10 / R28.11: the sidebars, each independently, with their own view state
  try { wsSidesIn(doc); } catch (e) { /* a sidebar is not worth the layout */ }
  wsSide0 = { left: sidePane, right: rTab };             // W4: the file's currentTab stands until the user moves
  // R28.15: seed the quick switcher's recency from the file, filtered to notes
  // that still exist — the list is written for a recent-files affordance and a
  // dead name in it would offer the user a note they cannot open.
  if (Array.isArray(doc.lastOpenFiles)) {
    mruList = doc.lastOpenFiles.map(wsPathIn).filter(n => typeof n === "string" && have.has(n)).slice(0, 20);
  }
  wsSideIdsIn(doc);
  updateTitle();
  return true;
}
function wsSideIdsIn(doc) {           // the sidebar ids the file used are the ids the next save writes (R28.4)
  for (const k of ["left", "right"]) {
    const s = doc[k];
    if (!s || typeof s.id !== "string") continue;
    wsIds[k] = s.id;
    const tabs = s.children && s.children[0];
    if (tabs && typeof tabs.id === "string") wsIds[k + "tabs"] = tabs.id;
    const leaf = tabs && tabs.children && tabs.children[0];
    if (leaf && typeof leaf.id === "string") wsIds[k + "leaf"] = leaf.id;
  }
}
const WS_VIEW_L_IN = { "file-explorer": "files", search: "search", bookmarks: "bm" };
const WS_VIEW_R_IN = { backlink: "bl", "outgoing-link": "out", tag: "tags", outline: "toc" };
function wsSideLeaf(s) {               // the SHOWING leaf of a sidebar split (currentTab, absent = 0), or null
  const tabs = s && Array.isArray(s.children) ? s.children[0] : null;
  const ci = tabs && Number.isInteger(tabs.currentTab) ? tabs.currentTab : 0;
  const leaf = tabs && Array.isArray(tabs.children) ? tabs.children[ci] : null;
  return leaf && leaf.state ? leaf.state : null;
}
function wsSidesIn(doc) {
  // R28.10: `collapsed` is ABSENT when the sidebar is open, so "open" is the
  // absence of the key and not `collapsed === false`.
  const lOpen = !(doc.left && doc.left.collapsed === true);
  const rOpen = !!(doc.right && doc.right.collapsed !== true);
  const ls = wsSideLeaf(doc.left), rs = wsSideLeaf(doc.right);
  if (ls) {
    const p = WS_VIEW_L_IN[ls.type];
    if (p && p !== sidePane) setPane(p);
    // R28.11: the search leaf comes back holding its query, and the results
    // that query produced — the pane is restored, not merely selected.
    if (ls.state && typeof ls.state.query === "string" && ls.state.query) {
      $("sinput").value = ls.state.query;
      runSearch();                     // fire+forget: results fill in, boot is not blocked on them
    }
  }
  if (rs) {
    const t = WS_VIEW_R_IN[rs.type];
    if (t && t !== rTab) setRTab(t, false);
  }
  if (lOpen !== sideOpen) {
    sideOpen = lOpen;
    $("side").hidden = $("ldiv").hidden = !sideOpen;
    $("collapsebtn").title = sideOpen ? "Collapse sidebar" : "Expand sidebar";
  }
  if (rOpen !== rightOpen) {
    rightOpen = rOpen;
    $("rside").hidden = $("rdiv").hidden = !rightOpen;
    $("rtoggle").title = rightOpen ? "Collapse right sidebar" : "Expand right sidebar";
    placeRToggle();
    if (rightOpen) setRTab(rTab, false);
  }
}
/* ---------- #94 WORKSPACE MANAGER: named layouts (core "Workspaces" parity, stock 1.13.7) ----------
   STORAGE is the backend's (src-tauri/src/wsmgr.rs): <vault>/.obsidian/workspaces.json in stock's shape,
   {"workspaces":{"<name>":<layout>},"active":"<name>"}, atomic + vault-scoped like workspace.json.
   A SAVED LAYOUT IS wsDoc() — the very object the R28 writer puts in workspace.json — minus
   lastOpenFiles (stock's getLayout() leaves the recent list to the session). One serializer, one
   restorer (wsApply): a workspace saved here and one saved by stock are the same bytes to read back.
   A LOAD is a restore into the RUNNING window: every pane's pending edits are flushed first (a buffer
   that still reads dirty after its flush REFUSES the load — the openVault rule: a layout is never
   worth a keystroke), the R28 file bookkeeping of the layout being replaced is dropped (ids, link
   groups, foreign sidebar subtrees belong to the layout they came from), then wsApply rebuilds. Its
   degrade rule holds unchanged: a leaf whose note is gone is dropped; nothing restorable at all
   leaves one empty pane (stock: an empty leaf), never an error. workspace.json then follows through
   the ordinary wsTouch path, which is all "the last session" ever was. */
let wsmNames = [], wsmActive = "", wsmBad = false;   // last list the backend returned
let wsmSaves = 0, wsmLoadsN = 0, wsmErr = "";        // census [wsm:]: completed saves / loads, last refusal
let wsmOpen = false, wsmRen = null;                  // the Manage modal; the row being renamed (name) or null
function wsmTake(r) {
  if (!r || typeof r !== "object") return;
  wsmNames = Array.isArray(r.names) ? r.names.filter(n => typeof n === "string") : [];
  wsmActive = typeof r.active === "string" ? r.active : "";
  wsmBad = r.corrupt === true;
}
async function wsmRefresh() {
  try { wsmTake(await inv("wsm_list")); } catch (e) { wsmNames = []; wsmActive = ""; }
  if (wsmOpen) wsmRender();
  updateTitle();
}
async function wsmOp(op, name, extra) {
  const v = vaultPath;                       // the vault the call is ABOUT travels with it (write_workspace rule)
  if (!state || !v) return false;
  try {
    wsmTake(await inv("wsm_op", Object.assign({ vault: v, op, name, to: null, layout: null }, extra || {})));
    wsmErr = "";
    return true;
  } catch (e) {
    wsmErr = errStr(e) || String(e);
    say(wsmErr, "wsm");
    return false;
  } finally {
    if (wsmOpen) wsmRender();
    updateTitle();
  }
}
function wsmLayout() {
  const d = wsDoc();
  delete d.lastOpenFiles;
  return d;
}
async function wsmSave(name) {
  const n = String(name || "").trim();
  if (!n) { wsmErr = "workspace name is empty"; say(wsmErr, "wsm"); updateTitle(); return false; }
  const ok = await wsmOp("save", n, { layout: wsmLayout() });
  if (ok) wsmSaves++;
  updateTitle();
  return ok;
}
async function wsmLoad(name) {
  if (!state || !vaultPath) return false;
  let doc = null;
  try { doc = await inv("wsm_get", { name }); } catch (e) { doc = null; }
  if (!doc || typeof doc !== "object") { wsmErr = "no workspace named " + name; say(wsmErr, "wsm"); updateTitle(); return false; }
  for (const h of groups()) {
    try { await flushSave(h); } catch (e) { /* reads dirty below */ }
    if (bufDirty(h)) { wsmErr = "unsaved changes in " + (curOf(h) || "a pane") + ": workspace not loaded"; say(wsmErr, "wsm"); updateTitle(); return false; }
  }
  for (const h of groups()) {               // retire the panes being replaced (collapseGroup's teardown)
    if (h.sim) cancelAnimationFrame(h.sim);
    h.simGen = 0; if (h.gwRelease) h.gwRelease();
    if (h.saveT) { clearTimeout(h.saveT); h.saveT = null; }
  }
  wsIds = {}; wsGrp = {}; wsExtra = null; wsSideRaw = {}; wsSide0 = {};
  let names = [];
  try { names = await inv("list_notes"); } catch (e) { names = []; }
  let ok = false;
  try { ok = await wsApply(doc, names); } catch (e) { ok = false; }
  if (!ok) {                                // nothing in it survived: one empty pane, like stock's empty leaf
    const g = mkGroup();
    state.root = { dir: "row", children: [g], fractions: [1] };
    state.focused = null;
    renderLayout();
    focusGroup(g);
    if (emptyLeaf(g)) showEmptyLeaf(g);     // #242: stock's empty leaf, with its empty state
    renderTabs(g);
  }
  wsmLoadsN++;
  await wsmOp("activate", name);
  treeHighlight();
  updateTitle();
  return true;
}
/* the Manage modal: name + Save on top, then one row per saved layout — the name (click = load),
   Rename (inline input, Enter commits / Escape cancels), Delete. Stock's "Manage workspace layouts". */
function wsmRender() {
  const box = $("wsmlist");
  box.textContent = "";
  $("wsmempty").hidden = wsmNames.length > 0;
  $("wsmempty").textContent = wsmBad ? "workspaces.json could not be read; it is left untouched" : "No saved workspace layouts.";
  for (const n of wsmNames) {
    const row = document.createElement("div");
    row.className = "wsmrow" + (n === wsmActive ? " is-active" : "");
    row.dataset.name = n;
    if (wsmRen === n) {
      const inp = document.createElement("input");
      inp.className = "wsmren"; inp.value = n; inp.spellcheck = false;
      inp.onkeydown = async e => {
        if (e.key === "Enter") { e.preventDefault(); e.stopPropagation(); const to = inp.value.trim(); wsmRen = null; if (to && to !== n) await wsmOp("rename", n, { to }); else wsmRender(); }
        else if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); wsmRen = null; wsmRender(); }
      };
      row.appendChild(inp);
      box.appendChild(row);
      setTimeout(() => { inp.focus(); inp.select(); }, 0);
      continue;
    }
    const nm = document.createElement("button");
    nm.className = "wsmname"; nm.textContent = n; nm.title = "Load";
    nm.onclick = async () => { wsmClose(); await wsmLoad(n); };
    const rn = document.createElement("button");
    rn.className = "wsmbtn wsmrn"; rn.title = "Rename"; rn.setAttribute("aria-label", "Rename");
    rn.innerHTML = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M12 20h9"/><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z"/></svg>';
    rn.onclick = () => { wsmRen = n; wsmRender(); updateTitle(); };
    const dl = document.createElement("button");
    dl.className = "wsmbtn wsmdel"; dl.title = "Delete"; dl.setAttribute("aria-label", "Delete");
    dl.innerHTML = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M3 6h18"/><path d="M8 6V4h8v2"/><path d="M19 6l-1 14H6L5 6"/></svg>';
    dl.onclick = () => wsmOp("delete", n);
    row.append(nm, rn, dl);
    box.appendChild(row);
  }
}
async function wsmOpenModal(focusSave) {
  if (!state || !vaultPath) return;
  closeModal(); closeMenu();
  wsmOpen = true; wsmRen = null;
  $("wsmname").value = focusSave && wsmActive ? wsmActive : "";
  // stock 1.13.7 keeps the saved layouts in memory and draws the rows in the modal's onOpen, so the rows
  // paint WITH the modal. Draw them from the cache (boot wsmRefresh + every wsmOp keep it current) before
  // the box shows; the wsm_list round trip below only corrects an outside edit of workspaces.json.
  wsmRender();
  $("wsmbox").hidden = false;
  await wsmRefresh();
  if (focusSave && wsmActive && !$("wsmname").value) $("wsmname").value = wsmActive;
  $("wsmname").focus();
  updateTitle();
}
function wsmClose() {
  if (!wsmOpen) return;
  wsmOpen = false; wsmRen = null;
  $("wsmbox").hidden = true;
  updateTitle();
}
$("wsmsave").onclick = async () => { if (await wsmSave($("wsmname").value)) $("wsmname").value = ""; };
$("wsmx").onclick = () => wsmClose();
$("wsmname").oninput = () => updateTitle();
$("wsmbox").addEventListener("keydown", e => {
  if (!wsmOpen) return;
  if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); if (wsmRen) { wsmRen = null; wsmRender(); } else wsmClose(); return; }
  if (e.key === "Enter" && document.activeElement === $("wsmname")) {
    e.preventDefault(); e.stopPropagation();
    wsmSave($("wsmname").value).then(ok => { if (ok) $("wsmname").value = ""; });
    return;
  }
  e.stopPropagation();                      // typing belongs to the inputs, not the global keymap
});
$("wsmbox").addEventListener("mousedown", e => { if (e.target === $("wsmbox")) { e.preventDefault(); wsmClose(); } });
/* "Load workspace layout": stock's suggester — the shared modal over the saved names, Enter loads */
async function cmdWsmLoad() {
  if (!state || !vaultPath) return;
  await wsmRefresh();
  openModal("wsl", () => wsmNames.map(n => ({ label: n, hint: n === wsmActive ? "active" : "", run: () => wsmLoad(n) })));
}
/* census [wsm:<saves>,<loads>|<active>|<name>;<name>…|<open 0/1>] + while the modal is open
   [wsmxy:in=x,y|save=x,y|<name>=load x,y;rename x,y;delete x,y|…] painted centres a driver clicks,
   [wsmerr:<last refusal>] when one is up, [ribbon:wsm@x,y] for the ribbon button */
function wsmTok() {
  const q = s => String(s).replace(/[|\];,=@[]/g, "_");
  const c = e => { const r = e.getBoundingClientRect(); return Math.round(r.left + r.width / 2) + "," + Math.round(r.top + r.height / 2); };
  let t = " [wsm:" + wsmSaves + "," + wsmLoadsN + "|" + q(wsmActive) + "|" + wsmNames.map(q).join(";") + "|" + (wsmOpen ? 1 : 0) + (wsmRen ? "|ren=" + q(wsmRen) : "") + "]";
  if (wsmOpen) {
    const xs = ["in=" + c($("wsmname")), "save=" + c($("wsmsave"))];
    t += " [wsmin:" + q($("wsmname").value).slice(0, 60) + "]";   // the name input as the page sees it (harness: type, wait for it, then click Save)
    for (const row of document.querySelectorAll("#wsmlist .wsmrow")) {
      const b = [".wsmname", ".wsmrn", ".wsmdel", ".wsmren"].map(s => row.querySelector(s)).filter(Boolean);
      xs.push(q(row.dataset.name) + "=" + b.map(c).join(";"));
    }
    t += " [wsmxy:" + xs.join("|") + "]";
  }
  if (wsmErr) t += " [wsmerr:" + q(wsmErr).slice(0, 80) + "]";
  if (wsmRibbonBtn && wsmRibbonBtn.getClientRects().length) t += " [ribbon:wsm@" + c(wsmRibbonBtn) + "]";
  return t;
}
/* R28.2 — THE WINDOW RECTANGLE GOES SOMEWHERE ELSE. Not in the vault: a vault
   synced between a laptop and a desktop would otherwise carry one machine's
   window size to the other. Goal winsize moved it to Rust entirely: saved on a
   clean close to ~/.opensidian.json "windows"[<vault>] in stock's schema and
   restored before the first show (src-tauri/src/winsize.rs). Nothing here. */

/* ---------- R22 layout census: [ovf:<dw>,<dh>,<n>] ----------
   R22 (no scrollbars, ever): at EVERY window size the app chrome fits
   exactly. dw/dh = documentElement.scrollWidth-clientWidth /
   scrollHeight-clientHeight — the WINDOW must never scroll, so both are 0.
   n = elements in the app FRAME that spill: content wider/taller than their
   own box while that box neither clips nor scrolls it, or a box that reaches
   past the viewport edge. OVF_SCROLL lists the containers that scroll BY
   DESIGN (note body, file tree, result/link lists, picker + modal lists):
   they are not counted, and the walk does not descend into them — their
   contents are content, not chrome, and cost is bounded to the frame.
   When n > 0 the census also carries [ovfe:<el>@<why>|...] so a fuzz failure
   names the element instead of just a number. Only LEAF offenders are named:
   an overflowing child makes every ancestor's scrollWidth overflow too, and
   reporting `#main` when the real culprit is a button in the tab strip costs
   an iteration every time. */
const OVF_SCROLL = "#tree,#sresults,#bmlist,.rlist,.lp,.preview,.editor,.ac," +
                   "#mlist,#p-dirs,#p-recent,#sbody,#snav,#spage,#hklist,#wsmlist";
/* OVF_CLIP: chrome boxes that CLIP by design, like stock 1.13.7 `.workspace-ribbon { overflow: hidden }` (app.css):
   when the window is shorter than the icon column, the icons that do not fit are cut off at the ribbon's own box,
   never a scrollbar, never a spill. The box itself is still checked (viewport bounds, and sh+ the moment its
   overflow is not hidden any more), but the walk does not descend: a clipped child cannot paint outside it. */
const OVF_CLIP = "#ribbon";
function ovfName(el) {              // short, stable selector for a failure message
  const c = (el.className && el.className.baseVal !== undefined ? el.className.baseVal : el.className) || "";
  const k = String(c).trim().split(/\s+/).filter(Boolean).slice(0, 2).map(x => "." + x).join("");
  return el.tagName.toLowerCase() + (el.id ? "#" + el.id : "") + k;
}
function ovfCause(el, why) {         // "<child" = the child that makes el overflow (leaf case only)
  const horiz = why[1] === "w" || why[0] === "r" || why[0] === "l";
  const box = el.getBoundingClientRect();
  let worst = null, worstBy = 1;
  for (const c of el.children) {
    if (c.hidden) continue;
    const r = c.getBoundingClientRect();
    if (!r.width && !r.height) continue;
    const by = horiz ? Math.max(r.right - box.right, box.left - r.left)
                     : Math.max(r.bottom - box.bottom, box.top - r.top);
    if (by > worstBy) { worstBy = by; worst = c; }
  }
  return worst ? "<" + ovfName(worst) + "+" + Math.round(worstBy) : "";
}
/* R33.13 — the window-control strip reserves 140px at the right end of the row
   it covers (.wfinset), and the four rside tabs are `flex: 1`, so EVERY ONE OF
   THEM MOVED when the strip shipped (measured at 1100x700, 260px sidebar:
   868/926/981/1036 -> the numbers this token now reports). A test that keeps
   clicking the old x hits whatever is there now — the chrome phase's 1082 landed
   on the new CLOSE button and shut the app down mid-phase, which the harness
   reported as "APP DIED ... OOM-kill is the usual cause". So the app publishes
   where they actually are and smoke clicks THAT: re-measured, not suppressed,
   and it cannot rot the next time something shifts the row. */
function stabCentres() {
  return [...document.querySelectorAll("#rtabs .stab:not([hidden])")]
    .map(b => { const r = b.getBoundingClientRect(); return Math.round(r.left + r.width / 2); })
    .join(",");
}
function ovfScan() {
  const de = document.documentElement;
  const vw = de.clientWidth, vh = de.clientHeight;
  const bad = [];
  let n = 0;
  const walk = el => {                 // returns how many offenders live BELOW el
    let deep = 0;
    for (const c of el.children) {
      if (c.hidden || c.tagName === "SCRIPT" || c.tagName === "STYLE") continue;
      const r = c.getBoundingClientRect();
      if (!r.width && !r.height) continue;                 // display:none / not laid out
      if (c.matches(OVF_SCROLL)) continue;                 // allowed scroll container: skip it AND its subtree
      const st = getComputedStyle(c);
      const sw = c.scrollWidth - c.clientWidth, sh = c.scrollHeight - c.clientHeight;
      let why = "";
      if (sw > 1 && st.overflowX === "visible") why = "sw+" + sw;
      else if (sh > 1 && st.overflowY === "visible") why = "sh+" + sh;
      else if (r.right > vw + 1) why = "r" + Math.round(r.right) + ">" + vw;
      else if (r.bottom > vh + 1) why = "b" + Math.round(r.bottom) + ">" + vh;
      else if (r.left < -1) why = "l" + Math.round(r.left);
      else if (r.top < -1) why = "t" + Math.round(r.top);
      const sub = c.matches(OVF_CLIP) ? 0 : walk(c);         // clip container: check the box, not its clipped contents
      if (why) {
        n++;
        // a LEAF offender is overflowed by a child the walk does not check
        // (an allowed scroll container, or an absolutely-positioned box):
        // name the widest/tallest such child so the cause is not a mystery
        if (!sub && bad.length < 4) bad.push(ovfName(c) + "@" + why + ovfCause(c, why));
      }
      deep += sub + (why ? 1 : 0);
    }
    return deep;
  };
  walk(document.body);
  return { dw: de.scrollWidth - vw, dh: de.scrollHeight - vh, n, bad };
}
/* noscroll: [sbar:<root dw>,<root dh>|<n>|<el>:<v|h>+<px>,...] every element that would PAINT a
   scrollbar right now (computed overflow auto/scroll AND content past its box, or overflow:scroll),
   the root first. Allowed scroll containers (OVF_SCROLL) carry a leading "*"; the noscroll phase
   fails on the root or on any un-starred entry. ovfScan cannot see these: it only counts boxes whose
   overflow is VISIBLE, and it skips the allowed containers' subtrees. */
function sbarTok() {
  const de = document.documentElement, out = [];
  let n = 0;
  const walk = el => {                 // the frame only, like ovfScan: an allowed container is reported, never descended
    for (const e of el.children) {
      if (e.hidden || e.tagName === "SCRIPT" || e.tagName === "STYLE" || !e.getClientRects().length) continue;
      const st = getComputedStyle(e), sc = v => v === "auto" || v === "scroll";
      const v = sc(st.overflowY) && (st.overflowY === "scroll" || e.scrollHeight > e.clientHeight) ? "v+" + (e.scrollHeight - e.clientHeight) : "";
      const h = sc(st.overflowX) && (st.overflowX === "scroll" || e.scrollWidth > e.clientWidth) ? "h+" + (e.scrollWidth - e.clientWidth) : "";
      const ok = e.matches(OVF_SCROLL);
      if (v || h) {
        if (!ok) n++;
        const tag = (ok ? "*" : "") + ovfName(e).replace(/[[\]|,:]/g, "") + ":" + [v, h].filter(Boolean).join("/");
        if (ok) out.push(tag); else out.unshift(tag);   // offenders first: they must survive the cut below
      }
      if (!ok) walk(e);
    }
  };
  walk(document.body);
  return " [sbar:" + (de.scrollWidth - de.clientWidth) + "," + (de.scrollHeight - de.clientHeight) + "|" + n + "|" + out.slice(0, 8).join(",") + "]";
}
let ovfT = 0;
addEventListener("resize", () => {                 // the census must follow the window, not only UI state
  // #281: a vault window boots HIDDEN, so the boot-time placeRToggle measured #rtoggle in the
  // unmapped webview's viewport; re-measure once the window is mapped at its real size, or the
  // [rt:] rect stays stale (the toggle itself is in-flow and always where CSS puts it).
  placeRToggle();
  requestAnimationFrame(updateTitle);
  clearTimeout(ovfT); ovfT = setTimeout(updateTitle, 150);   // after the relayout settles
});

/* rvcursor (criterion 3): a MOUSE drag over READING VIEW runs no application
   code at all — WebKit does the selection natively — so the [rvsel:] census
   would stay STALE from before the drag and a phase could only ever read "no
   selection". This listener is the republish, and it is deliberately narrow:
   the guard returns on the very first branch unless the selection's anchor is
   inside a `.preview`, so the EDITOR's keystroke path (every caret move fires
   selectionchange too) does exactly what it did before this goal — no title
   write, no layout read. When it does fire it is deferred+coalesced 30ms, the
   same shape Ed.census() uses, so the title write can never land inside a
   key_to_paint span. */
let rvSelT = null;
document.addEventListener("selectionchange", () => {
  if (!CENSUS_ON) return;        // census-gate: only republishes [rvsel:]
  const s = window.getSelection(), n = s && s.anchorNode;
  if (!n) return;
  const e = n.nodeType === 1 ? n : n.parentNode;
  if (!e || !e.closest || !e.closest(".preview")) return;
  if (rvSelT) return;
  rvSelT = setTimeout(() => { rvSelT = null; updateTitle(); }, 30);
});

/* R28 census (goal wsrestore) — registered in ui/census.js, not inline.
   [wstabs:<note>:<mode>,<note>:<mode>|<note>:<mode>] — EVERY tab of EVERY
   group, in paint order, with its own view mode; groups separated by "|".
   [mode:] publishes the FOCUSED tab only, so without this token "each tab's
   mode came back" is unobservable and a restore that flattened every reading
   tab into an editor would pass.
   [ws:<writes>,<restored>,<dropped>] — writes = write_workspace calls that
   RETURNED this process (R28.3 is a claim about the running app, so the
   census counts the act, not the intent); restored = leaves rebuilt from the
   file on this launch; dropped = leaves whose file was gone and which were
   dropped instead of failing the restore (R28.17). A degrade that silently
   did nothing and a degrade that dropped a leaf are different numbers. */
function wsTok() {
  return " [wstabs:" + groups().map(h => h.tabs.map(x =>
        (x.kind ? x.kind : titleOf(x.name)) + ":" + (x.kind ? "-" : (MODE_ABBR[x.mode] || "?"))).join(",")).join("|") + "]" +
       " [ws:" + wsWrites + "," + wsRestored + "," + wsDropped + "]" + wsUnkTok();
}
// W4: the kept-but-unviewable leaves, by Obsidian type, in layout order; the
// right-sidebar leaf types as they will be written (only while a file supplied them)
function wsUnkTok() {
  const u = [];
  for (const h of groups()) for (const x of h.tabs) if (x.kind === "unk") u.push(x.utype);
  let s = u.length ? " [wsunk:" + u.join(",") + "]" : "";
  if (wsSideRaw.right) s += " [wsside:" + wsSideTabs(wsSideRaw.right).map(tn =>
    tn.children.map(l => (l && l.state && l.state.type) || "?").join(",")).join("|") + "]";
  return s;
}

// G2 (goal gatetrain): the registered census tokens from ui/census.js, in
// registration order. typeof guard: a page that failed to load census.js must
// still publish every inline token. A throwing token is named, not swallowed.
function censusToks() {
  if (typeof CENSUS === "undefined") return "";
  let s = "";
  for (let i = 0; i < CENSUS.length; i++) {
    try { s += CENSUS[i]() || ""; } catch (_) { s += " [cerr:" + i + "]"; }
  }
  return s;
}
/* collapseall R7 [fold:fe<collapsed>/<folders>:<C|E>,bm<collapsed>/<groups>:<C|E>]
   read off the DOM of BOTH panes (hidden panes keep their DOM), so a phase asserts
   fold state without pixels. C|E = what that pane's header toggle would do NOW
   (R4, M3): Collapse while anything is expanded, else Expand. A pane with NOTHING
   to fold has no state to derive it from, and Obsidian then flips the label as a
   FLAG on every click (recon-collapseall Q5, 42/46/47): the explorer's flag
   starts on Expand (Obsidian's folders start collapsed, 40-q5-fe-flat.png), the
   bookmarks' on Collapse (43-q5-bm-flat.png). Reset per vault (enterVault). */
let feCaFlag = "E", bmCaFlag = "C";
const feFoldRows = () => document.querySelectorAll("#tree .trow.folder");
const bmGroupRows = () => document.querySelectorAll("#bmlist .bmrow.bmgrp");
/* caperf C2b: the fold counts are EVENT-driven, not re-queried per updateTitle.
   caFold caches {fc,fn,bc,bn}; a MutationObserver on #tree and #bmlist (static
   elements, index.html) drops it on a child-list change or on a class flip that
   moves a row in/out of folder|open (explorer) or bmgrp|bmfold (bookmarks) —
   hover/selection class churn does not. Readers drain takeRecords() first, so a
   fold followed by updateTitle() in the SAME task (feCollapseAll) is never stale. */
let caFold = null, caObs = null;
const caCls = (s, a, b) => { const t = " " + (s || "") + " "; return (t.includes(" " + a + " ") ? 1 : 0) + (t.includes(" " + b + " ") ? 2 : 0); };
function caRel(m) {
  if (m.type === "childList") return true;
  if (m.attributeName !== "class") return false;
  const now = m.target.getAttribute("class"), inTree = !!m.target.closest("#tree");
  return inTree ? caCls(m.oldValue, "folder", "open") !== caCls(now, "folder", "open")
                : caCls(m.oldValue, "bmgrp", "bmfold") !== caCls(now, "bmgrp", "bmfold");
}
function caCounts() {
  if (!caObs) {
    caObs = new MutationObserver(ms => { if (caFold && ms.some(caRel)) caFold = null; });
    const o = { childList: true, subtree: true, attributes: true, attributeFilter: ["class"], attributeOldValue: true };
    for (const id of ["tree", "bmlist"]) { const el = $(id); if (el) caObs.observe(el, o); }
  } else if (caFold && caObs.takeRecords().some(caRel)) caFold = null;
  else caObs.takeRecords();
  if (!caFold) caFold = {
    fn: feFoldRows().length, fc: document.querySelectorAll("#tree .trow.folder:not(.open)").length,
    bn: bmGroupRows().length, bc: document.querySelectorAll("#bmlist .bmrow.bmgrp.bmfold").length,
  };
  return caFold;
}
function feCaState() {
  const k = caCounts(), n = k.fn, c = k.fc;
  return { c, n, lab: n ? (c === n ? "E" : "C") : feCaFlag };
}
function bmCaState() {
  const k = caCounts(), n = k.bn, c = k.bc;
  return { c, n, lab: n ? (c === n ? "E" : "C") : bmCaFlag };
}
function foldTok() {
  const f = feCaState(), b = bmCaState();
  return " [fold:fe" + f.c + "/" + f.n + ":" + f.lab + ",bm" + b.c + "/" + b.n + ":" + b.lab + "]";
}
/* collapseall R4: the header toggle's face. Title = the NEXT action (M3); glyph
   chevrons-IN (pointing at each other) when the next action is Collapse, chevrons-
   OUT when it is Expand (recon-collapseall Q3: a glyph flip, NO state highlight —
   the hover background every #bar button has is all Obsidian paints). Written only
   when it changes: updateTitle runs this on every census tick. */
const CA_IN = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M7 20l5-5 5 5M7 4l5 5 5-5"/></svg>';
const CA_OUT = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M7 15l5 5 5-5M7 9l5-5 5 5"/></svg>';
function caFace(btn, lab) {
  if (!btn || btn.dataset.ca === lab) return;
  btn.dataset.ca = lab;
  btn.title = lab === "C" ? "Collapse all" : "Expand all";
  btn.innerHTML = lab === "C" ? CA_IN : CA_OUT;
}
/* [fecab:x0-x1,y] / [bmcab:x0-x1,y] — the toggle's PAINTED rect (x span, centre y),
   so a phase clicks what it measured (lessons/a-phase-must-not-own-a-layout.md).
   Only while the button paints: a hidden pane's button has a zero rect. */
function cabTok(id, name) {
  const b = $(id);
  if (!b) return "";
  const r = b.getBoundingClientRect();
  if (!r.width || !r.height) return "";
  return " [" + name + ":" + Math.round(r.left) + "-" + Math.round(r.right) + "," + Math.round(r.top + r.height / 2) + "]";
}
/* collapseall R4, explorer: any folder expanded -> collapse ALL (nested included:
   every folder path leaves `unfold` (treefold: the record becomes [], as stock's
   A10), so re-opening a parent shows its children still shut, recon Q2 05-fe-open-projects.png); else expand ALL. Same
   zero-IPC DOM flip as a single folder click (renderNode), no tree rebuild. */
/* bmcollbtn: [bmhdr:i/n|title|x0-x1,y0-y1] — the toggle's index among the
   VISIBLE bookmarks-header icons (stock: 3/4), its live title (the tooltip text,
   read from the DOM, not from pixels), and the header row's painted rect, so a
   phase asserts the toggle sits IN the top row at stock's position. */
function bmHdrTok() {
  const bar = $("bmbar"), btn = $("bmcabtn");
  if (!bar || !btn) return "";
  const r = bar.getBoundingClientRect();
  if (!r.width || !r.height) return "";
  const vis = [...bar.children].filter(e => { const q = e.getBoundingClientRect(); return e.tagName === "BUTTON" && q.width && q.height && getComputedStyle(e).visibility !== "hidden"; });
  return " [bmhdr:" + (vis.indexOf(btn) + 1) + "/" + vis.length + "|" + btn.title + "|" +
    Math.round(r.left) + "-" + Math.round(r.right) + "," + Math.round(r.top) + "-" + Math.round(r.bottom) + "]";
}
/* updateTitle hook: repaint both toggle faces from the live state, then publish
   their rects (after the face is set, so the rect is the one a click will hit). */
function caSync() {
  caFace($("fecabtn"), feCaState().lab);
  caFace($("bmcabtn"), bmCaState().lab);
  return cabTok("fecabtn", "fecab") + cabTok("bmcabtn", "bmcab") + bmHdrTok();
}
function feCollapseAll() {
  const s = feCaState();
  return act("fe_foldall", { action: s.lab, folders: s.n, collapsed: s.c }, () => {
    if (!s.n) { feCaFlag = feCaFlag === "C" ? "E" : "C"; updateTitle(); return; }
    const shut = s.lab === "C";
    // treefold: stock writes [] on collapse-all (A10) and every folder on expand-all (A11)
    unfold.clear();
    for (const row of feFoldRows()) {
      const full = row.dataset.folder;
      if (!shut) unfold.add(full);
      row.classList.toggle("open", !shut);
      const kids = row.nextElementSibling;
      if (kids && kids.classList.contains("tkids")) kids.classList.toggle("collapsed", shut);
    }
    lsTouch();
    updateTitle();
  });
}
/* collapseall R4 + R2, bookmarks: the same rule over the groups. View state only:
   no inv(), so bookmarks.json cannot move (the phase sha256s it around this). */
function bmCollapseAll() {
  if (bmRenaming !== null) return;
  const s = bmCaState();
  return act("bm_foldall", { action: s.lab, groups: s.n, collapsed: s.c }, () => {
    if (!s.n) { bmCaFlag = bmCaFlag === "C" ? "E" : "C"; updateTitle(); return; }
    if (s.lab === "C") for (const r of bmGroupRows()) bmFolds.add(r.dataset.bmk);
    else bmFolds.clear();
    lsTouch();
    renderBm();
  });
}
// one pending rAF for every image load/error in a frame (audit #10, see the [xi:] probe)
let xiPending = false;
function xiAgain() {
  if (!CENSUS_ON) return;        // census-gate: only republishes [xi:]/[pf:]
  if (xiPending) return;
  xiPending = true;
  requestAnimationFrame(() => { xiPending = false; updateTitle(); });
}
// [xrw:] the words an element PAINTS: its text plus its ::before / ::after content as the
// computed style resolved it. Serialisations differ by engine (attr(x) kept or already
// substituted), so both forms are read: "..." strings (CSS escapes undone) and attr(name).
// No content (none / normal) paints nothing — an empty answer, never a guess.
function pseudoText(el, which) {
  const c = getComputedStyle(el, which).content;
  if (!c || c === "none" || c === "normal") return "";
  let out = "", m;
  const re = /"((?:[^"\\]|\\[\s\S])*)"|attr\(\s*([\w-]+)\s*\)/g;
  while ((m = re.exec(c))) {
    out += m[1] != null
      ? m[1].replace(/\\([0-9a-fA-F]{1,6})\s?/g, (_, h) => String.fromCodePoint(parseInt(h, 16))).replace(/\\([\s\S])/g, "$1")
      : (el.getAttribute(m[2]) || "");
  }
  return out;
}
function paintedText(el) {
  return (pseudoText(el, "::before") + el.textContent + pseudoText(el, "::after")).replace(/\s+/g, " ").trim();
}
/* title-frame: the census is built at most once per animation frame, app-wide.
   updateTitle() is the scheduler every caller already uses; updateTitleNow() is the
   explicit flush (hold releases, anything that must publish in this task).
   - the first call of a frame publishes synchronously (one-off actions stay
     synchronous — scrollsync reads the mode right after a switcher open);
   - further calls in that frame become ONE trailing publish in the next frame;
   - a HEAVY census (last build > UT_HEAVY ms, e.g. a 500-card board, ~25 ms) fed by a
     stream of calls in consecutive frames (a pan, a drag) is not rebuilt every frame
     either — that alone is a frame budget: it publishes UT_TRAIL ms after the stream
     goes quiet, and at least every UT_MAXW ms while it lasts.
   A timer backs every rAF so a window that gets no frames still publishes.
   title-fresh: the trailing rule applies ONLY while a canvas pan/drag over a big board is live
   (CanvasPerf.live(), ui/plugins/canvas-perf.js). A heavy census anywhere else (a loaded box
   makes an ordinary census cost > UT_HEAVY) publishes within a frame like any other; when the
   gesture ends the next frame (or the trail timer) publishes the final state. */
const UT_HEAVY = 8, UT_TRAIL = 120, UT_MAXW = 1000;
const cvLive = () => { const P = window.CanvasPerf; try { return !!(P && P.live && P.live()); } catch (_) { return false; } };
let utRan = false, utDue = false, utRaf = 0, utRafT = 0, utCost = 0, utLast = -1e9, utTrailT = 0, utFirst = 0;
function utFrame() {             // a new frame: the next call may publish again
  if (utRaf) { cancelAnimationFrame(utRaf); utRaf = 0; }
  clearTimeout(utRafT); utRafT = 0;
  utRan = false;
  if (utDue && (!utTrailT || !cvLive())) { utDue = false; updateTitleNow(); }
}
function utArm() {
  if (!utRaf) utRaf = requestAnimationFrame(utFrame);
  if (!utRafT) utRafT = setTimeout(utFrame, 100);
}
function updateTitle() {
  const now = performance.now();
  if (utCost > UT_HEAVY && now - utLast < UT_TRAIL && cvLive()) {   // heavy census under a LIVE canvas pan/drag: trail it
    utDue = true;
    if (!utTrailT) utFirst = now;
    clearTimeout(utTrailT);
    utTrailT = setTimeout(() => { utTrailT = 0; if (utDue) { utDue = false; updateTitleNow(); } },
      Math.max(0, Math.min(UT_TRAIL, utFirst + UT_MAXW - now)));
    utLast = now;
    return;
  }
  if (utRan) { utDue = true; utArm(); utLast = now; return; }
  updateTitleNow();
}
function updateTitleNow() {      // flush: publish the census in this task
  if (fHold > 0) return;          // a find reveal is in flight: fGo republishes when it lands
  if (twHold > 0) { twDue = true; return; }   // a tab switch is in flight: switchTab republishes after its paint
  if (utTrailT) { clearTimeout(utTrailT); utTrailT = 0; }
  utDue = false;
  const t0 = performance.now();
  try { utBuild(); }
  finally { const t1 = performance.now(); utCost = t1 - t0; utLast = t1; utRan = true; utArm(); }
}
/* census-gate (issue #30): the title path with the census OFF (CENSUS_ON false, ui/census.js —
   every launch without OPENSIDIAN_CENSUS=1). utBuild returns here right after rTrack(), so no
   inline or registered token is built and no layout is read. What still runs is every NON-census
   side effect the census build carried (DESIGN.md, goal census-gate):
   - navBtnSync(): back/forward .disabled per pane (the census build ran it before [nvb:]);
   - caFace() of both collapse-all toggles (caSync, ui/census.js, without its rects);
   - the plugin host's censusTick(): focusTick (file-open / active-leaf-change) + EA.tick;
   - wsTouch(): R28.3, every mutation funnels through updateTitle — arm the layout write.
   The title is the plain "<note> - <vault> - Opensidian", written (DOM + one setTitle IPC) only
   when it CHANGES, so a keystroke costs no IPC. */
let utPlain = "";
function utLite() {
  navBtnSync();
  caFace($("fecabtn"), feCaState().lab);
  caFace($("bmcabtn"), bmCaState().lab);
  const H = window.__osPluginHost;
  if (H && H.censusTick) { try { H.censusTick(); } catch (e) { console.error("[plugin] tick:", e); } }
  const g = fg(), tb = g && g.active >= 0 ? g.tabs[g.active] : null;
  // #177: a view tab (graph, local graph, plugin view) carries its display text in name, the same text its tab
  // header shows ("Graph view", "Graph of note") — stock 1.13.7 titles the window with it; there is no tb.title
  const nm = tb ? (!tb.kind ? String(tb.name || "").split("/").pop().replace(/\.md$/i, "") : String(tb.name || "").split("/").pop()) : "";
  const vn = String(vaultPath || "").replace(/[\\/]+$/, "").split(/[\\/]/).pop();
  const t = (nm ? nm + " - " : "") + (vn ? vn + " - " : "") + "Opensidian";
  if (t !== utPlain) { utPlain = t; document.title = t; pushTitle(t); }
  wsTouch();
}
function utBuild() {             // pane/focus census in the window title (headless probe)
  /* No layout yet (boot, before the first vault load sets `state`): there is nothing
     to publish. Every updateTitle() caller used to be guarded one by one (the R33.6b
     scars in wfArm/wfTitleSafe); the settings-gear focus/blur listeners and
     onVaultChanged are not, and on a boot where one of them fires first the read
     of state.root below threw "null is not an object (evaluating 'state.root')"
     into window.onerror. noteErr latches the FIRST error as [jserr:] for the whole
     session, so a later phase that asserts "no JS error" (panedrag's header click,
     wspace R28.13, fileops) went red on a boot-time throw it did not cause.
     Guard the one place that reads it, so no future caller can bring it back. */
  if (!state) return;
  rTrack();                     // lgpanes: keep rLeaf current even with the right sidebar closed
  if (!CENSUS_ON) return utLite();   // census-gate (issue #30): shipped builds stop HERE — no token, no layout read, no census title
  const ps = [...document.querySelectorAll("#main .pane")];
  const nf = document.querySelectorAll("#main .pane.focused").length;
  const fx = (state.root.fractions || []).map(f => f.toFixed(2)).join(",");
  let lg = "";                    // M8: first localgraph tab -> [lg:<center>@<depth>]
  // graph-parity: settled node screen coords (<= 32 nodes; the fast-mode smoke vault is 17 incl. ghosts) -> [lgpos:A@x,y|B@x,y]
  // for the first localgraph group (+ [lgt:<tab title>]), [ggpos:...] for a
  // focused global graph;
  // [lgl:<note>] = the lg tab's LINKED group's active note; [chain:N] = tabs
  // carrying the link glyph. Headless probe for the graphnav smoke.
  const posTok = h => {
    if (!h.graphOn || !h.graphSettled || !h.graphNodes) return "";
    const ns = h.graphNodes();
    return ns.length > 32 ? "" : ns.map(p => p.n + "@" + p.x + "," + p.y).join("|");
  };
  for (const h of groups()) {
    const t = h.tabs.find(t => t.kind === "lg");
    if (t) {
      lg = " [lg:" + t.center + "@" + t.depth + "] [lgt:" + t.name + "]";
      const lk = groups().find(x => x.id === t.linkId);
      if (lk && curOf(lk)) lg += " [lgl:" + curOf(lk) + "]";
      const pt = h.tabs[h.active] === t ? posTok(h) : "";
      if (pt) lg += " [lgpos:" + pt + "]";
      if (h.tabs[h.active] === t) lg += gfTok(h, "lf");   // graphctx: the local leaf's card ([lff:]/[lfp:]/[lfb:]/[lfs:]/[lfc:]/[lft:])
      // C5: the last re-centre's continuity record (see rcRecord) — first-frame evidence that
      // the survivors kept their place and their motion, that the new node was seeded beside
      // a placed neighbour, that the restart was warm and the neighbourhood was prefetched.
      const rc = h.tabs[h.active] === t && h.graphRc ? h.graphRc() : "";
      if (rc) lg += " [lgrc:" + rc + "]";
      break;
    }
  }
  {
    let chain = 0; const lk = [];  // R13: [lk:a|b] = names of manually linked tabs
    for (const h of groups()) h.tabs.forEach((t, i) => {
      if (isLinked(h, t, i)) chain++;
      if (t.link != null) lk.push(t.name.split("/").pop());
    });
    if (chain) lg += " [chain:" + chain + "]";
    if (lk.length) lg += " [lk:" + lk.join("|") + "]";
    // R38.7/R38.34: [pin:<names>] = every PINNED tab, in layout order. Pin is
    // the one row in the tab menu whose effect is a tab-bar glyph, and a glyph
    // is not assertable headlessly — this token is, so the gate reads the
    // handler's state instead of OCRing the strip.
    const pn = [];
    for (const h of groups()) for (const t of h.tabs)
      if (t.pinned) pn.push(String(t.name).split("/").pop().replace(/[[\]|]/g, ""));
    if (pn.length) lg += " [pin:" + pn.join("|") + "]";
    // opentab: [tord:a|b*|c] = the FOCUSED group's tab strip left to right, * = active —
    // where a new tab lands (REQ-9) and a duplicate tab (REQ-3/8) become assertable headlessly.
    const tg = fg();
    if (tg && tg.tabs.length) lg += " [tord:" + tg.tabs.map((t, i) =>
      String(t.kind ? t.kind : t.name).split("/").pop().replace(/[[\]|*]/g, "") + (i === tg.active ? "*" : "")).join("|") + "]";
    else if (emptyLeaf(tg)) lg += " [tord:empty*]";   // #242: the empty "New tab" leaf, named by its kind like gg / lg
  }
  // R8.10: focused tab's view mode -> [mode:lp|src|read]; when the lp raw
  // row is active, [mode:lp:<l0>] exposes its block start line (headless probe)
  const ft = fg() && fg().active >= 0 ? fg().tabs[fg().active] : null;
  let md = ft && !ft.kind ? " [mode:" + (MODE_ABBR[ft.mode] || "?") : "";
  if (md && isLp(ft.mode) && fg().lpActive) md += ":" + fg().lpActive.l0;
  if (md) md += "]";
  if (lpMs >= 0) md += " [lp:" + lpMs + "]";     // perf: last lpRender ms
  /* R25.13 census — the ONE headless record of a search-result click, read by
     scripts/gate.sh phase srclick:
       [sc:<note>@<line>.<col>|hl:<ranges>|top:<scrollTop>]  (source / lp)
       [sc:<note>@read|hl:0|top:<preview scrollTop>]         (reading, R25.13k)
     plus [scm:<spans>/<ranges>] read from the LIVE DOM of the focused pane, so
     the phase can tell "a range is remembered" from "a range is painted": the
     decoration is what the user sees, and the offsets alone would let a broken
     painter report a green. scm is published whenever the view holds a set,
     which is how the lifetime rules (R25.13f) are asserted after a keystroke,
     an undo or a tab switch. */
  if (scInfo) md += " [" + scInfo + "]";
  if (fg() && scHits(fg()).length) {
    const sc = fg().lp;
    // CM6: distinct hits painted (a hit split by rendered markup is 2 spans, 1 data-fh),
    // plus hits whose mark sits in the decoration set on a line CM6 has not drawn
    const scPainted = sc ? new Set([...sc.querySelectorAll("span." + SC_MARK)].map(m => m.dataset.fh)) : null;
    if (scPainted && Ed.hlUndrawn) for (const fh of Ed.hlUndrawn(fg(), "sc")) scPainted.add(fh);
    md += " [scm:" + (scPainted ? scPainted.size : -1) +
          "/" + scHits(fg()).length + "]";
  }
  if (md) md += mswTok();                        // R35 perf: the mode switch's own cost (see mswEnd)
  /* R34.15 title probe -> [te:<text in the box>/<g.lp.children.length>]. Two
     facts in one token, and the second one is the R32.4 acceptance condition
     made observable: while the title is being edited the scroller's child list
     must be EXACTLY what it is when it is not (the caret surface is a sibling,
     ui/style.css .titlewrap). A phase compares the row count in this token with
     the count from Ed.geom before the click; a mechanism that prepended a node
     would read one higher here and break every positional index silently. */
  /* CM6: g.lp holds ONE host (.cm-editor); the positional rows are .cm-content's
     children (one .cm-line per line, block widgets in between). Count those, plus
     anything else that landed beside the host in g.lp — a node prepended either
     into the content or into the scroller still reads one higher. */
  if (titling) {
    const tl = titling.g.lp, cm = tl && Ed.cm(titling.g);
    const rows = !tl ? -1 : cm ? cm.contentDOM.children.length + tl.children.length - 1 : tl.children.length;
    md += " [te:" + titling.el.textContent.replace(/[[\]|/]/g, "") + "/" + rows + "]";
  }
  /* R34.18 — the two surfaces, MEASURED, not claimed (see tpType above).
     [tty:<rendered>~<editing>], each side
       font-size/weight/letter-spacing/line-height/colour/family-hash/family-head
     read with getComputedStyle from the live DOM: the ::before that paints the
     rendered title, and the .titleedit that stands in for it while renaming.
     [lpc:] is the scroller's child-list signature (R34.15), published open AND
     closed so the phase can diff the two instead of trusting the comment.
     [tpf:] is --font-text-size as the document actually resolves it, which is
     what makes the size-independence re-run readable in the log. */
  if (typeProbe && md) {
    if (titling) md += " [tty:" + tpType(getComputedStyle(titling.host, "::before")) +
                       "~" + tpType(getComputedStyle(titling.el)) + "]";
    if (fg() && fg().lp) md += " [lpc:" + tpKids(fg().lp) + "]";
    md += " [tpf:" + getComputedStyle(document.documentElement).getPropertyValue("--font-text-size").trim() +
          "/" + (tpPerturb || "-") + "]";
  }
  // R17: renderer/token-map self test. A failure names its FIRST bad case
  // (Ed.edtWhy) so the smoke log says what broke, not just how many.
  if (edtBad >= 0) md += " [edt:" + (edtBad ? "fail" + edtBad + ":" + (Ed.edtWhy || "?") : "ok") + "]";
  // R17 editor probe: the MODEL selection range [sel:l.c-l.c], the R17.6/R17.7
  // REVEAL SET [rv:<l>.<s>-<e>:<kind>,...] (which tokens are showing their raw
  // markers — "-" for none, "src" in source mode) and the measured row geometry
  // [edx:] [ery:] of the focused pane — the `edit` smoke asserts selections,
  // reveal scope and clicks on source lines instead of guessed pixels.
  if (md && ft && !ft.kind && isLp(ft.mode) && typeof Ed !== "undefined" && fg() && fg().lp)
    md += Ed.selTok(fg()) + Ed.rvTok(fg()) + Ed.cmTok() + Ed.geom(fg());
  // R17.7 link probe: the FIRST rendered link of the focused note view -> [xl:<dest>|<visible line>].
  // BOTH renderers publish it (live preview/source from g.lp, reading from g.preview, i.e. Rust's
  // pulldown-cmark HTML), so the smoke can assert they AGREE on a destination containing balanced
  // parens — and that no leftover ')' is sitting there as text — from the DOM instead of OCR-ing a
  // paren. dest = the href routing would use for an a.ext, else the parsed destination. innerText,
  // not textContent: lp hides the link markup off the caret row and hidden markup is not rendered text.
  if (md && ft && !ft.kind && fg()) {
    const rt = ft.mode === "reading" ? fg().preview : fg().lp;
    const la = rt && rt.querySelector("a.ext, a.lt");
    if (la) {
      const host = la.closest(".lprow, p, li, h1, h2, h3, h4, h5, h6") || la.parentNode;
      const xs = s => String(s == null ? "" : s).replace(/[[\]|]/g, "").trim().slice(0, 120);
      md += " [xl:" + xs(la.classList.contains("ext") ? la.getAttribute("href") : la.dataset.url) +
            "|" + xs(host.innerText) + "]";
    }
  }
  // R29 image probe: the focused note view's images -> [xi:<n>/<loaded>/<miss>|<src>|<src>].
  // TRAP: an <img> in the DOM is NOT evidence that any byte arrived — a CSP-blocked,
  // out-of-vault or 404 image is still an element with the src you asked for. `loaded`
  // counts naturalWidth > 0, which ONLY a decoded image has, so the census can tell
  // "rendered" from "requested". <miss> is the R29.4 banner count (span.imgmiss), which is
  // the defined answer for a target that resolves to nothing — it must never be an <img>.
  // BOTH renderers publish this from their OWN DOM (reading = Rust's pulldown-cmark HTML,
  // lp = the R17 JS engine), so the smoke asserts they agree on the RESOLVED src byte for
  // byte (getAttribute, not .src: the property is absolutised and would hide a disagreement).
  if (md && ft && !ft.kind && fg()) {
    const rv = ft.mode === "reading" ? fg().preview : fg().lp;
    const ims = rv ? [...rv.querySelectorAll("img:not(.pdf-page):not(.cm-widgetBuffer)")] : [];  // pdfembed: frame pages are [pf:]'s; CM6 caret buffers are not images
    const nmiss = rv ? rv.querySelectorAll(".imgmiss:not(.pdfmiss)").length : 0;
    if (ims.length || nmiss) {
      // the title only MOVES in updateTitle (see noteErr's note), and an image decodes
      // asynchronously — so at render time every naturalWidth is 0 and the census would
      // sit there saying "0 loaded" forever, which a poll cannot tell from "blocked".
      // Re-publish once per element when its bytes land (or fail): one-shot, so this can
      // never become a title loop.
      // audit #10: one rAF per FRAME, not per image — 20k images loading used to queue
      // 20k updateTitle calls, each re-walking all 20k <img> (images^2).
      for (const i of ims) {
        if (i.dataset.xiw || i.complete) continue;
        i.dataset.xiw = "1";
        i.addEventListener("load", xiAgain, { once: true });
        i.addEventListener("error", xiAgain, { once: true });
      }
      const xi = s => String(s == null ? "" : s).replace(/[[\]|]/g, "").slice(0, 100);
      md += " [xi:" + ims.length + "/" + ims.filter(i => i.naturalWidth > 0).length + "/" + nmiss +
            ims.slice(0, 3).map(i => "|" + xi(i.getAttribute("src"))).join("") + "]";
      // #144 toggle 1: [xr:<banners naming Load external resources>/<https players>/<page CSP https: 1|0>]
      const rs = window.__osSecurity && __osSecurity.get();
      md += " [xr:" + rv.querySelectorAll(".imgmiss[data-sec=\"remoteMedia\"]").length + "/" +
            rv.querySelectorAll("audio.rmedia, video.rmedia").length + "/" + (rs && rs.pageRemote ? 1 : 0) + "]";
      // [xrw:<sentence>|<sentence>] the distinct sentences those remote banners PAINT (first 2):
      // text nodes + the resolved ::before/::after content, read back from the computed style
      // (live preview has no text node, R17 — the words are CSS). OCR of one raster of a 14px
      // ::after is not a reliable reader of the words; this is the DOM's own answer, so the gate
      // can hold both renderers to the same sentence byte for byte.
      const xrw = [...new Set([...rv.querySelectorAll(".imgmiss[data-sec=\"remoteMedia\"]")].map(paintedText))];
      if (xrw.length) md += " [xrw:" + xrw.slice(0, 2).map(s => s.replace(/[[\]|]/g, "").slice(0, 160)).join("|") + "]";
      // #144 toggle 4: [xm:<placeholders naming Render media>/<vault media elements>/<page CSP vault media 1|0>]
      md += " [xm:" + rv.querySelectorAll(".imgmiss[data-sec=\"vaultMedia\"]").length + "/" +
            rv.querySelectorAll("img.vimg, .pdf-embed, .audio-embed").length + "/" + (rs && rs.pageMedia === false ? 0 : 1) + "]";
    }
  }
  // pdfembed probe: the focused note view's PDF frames ->
  // [pf:<frames>/<miss>|<w>x<h>+<x>+<y>p<cur>/<of><L|->|...] (first 4 frames). The box is the
  // frame's own (viewport px) (getBoundingClientRect, rounded), cur = the page at the middle
  // of the frame's view, L = the requested page's PNG decoded (is-loaded). <miss>
  // counts the "could not be found" banners for pdf targets (span.pdfmiss).
  // Published from each engine's OWN DOM, so the smoke can hold RV and LP to the
  // same numbers. Re-published by Ed.pdfFill (xiAgain) as frames load / scroll.
  if (md && ft && !ft.kind && fg()) {
    const rv = ft.mode === "reading" ? fg().preview : fg().lp;
    const fr = rv ? [...rv.querySelectorAll("span.pdf-embed")] : [];
    const pm = rv ? rv.querySelectorAll(".pdfmiss").length : 0;
    if (fr.length || pm) {
      md += " [pf:" + fr.length + "/" + pm + fr.slice(0, 4).map(s => {
        const r = s.getBoundingClientRect();
        return "|" + Math.round(r.width) + "x" + Math.round(r.height) + "+" + Math.round(r.left) + "+" + Math.round(r.top) + "p" + (s.dataset.cur || "0") + "/" +
          (s.dataset.of || "0") + (s.classList.contains("is-loaded") ? "L" : "-");
      }).join("");
      if (pm) {                                        // |m<w>x<h>: the first banner's box
        const r = rv.querySelector(".pdfmiss").getBoundingClientRect();
        md += "|m" + Math.round(r.width) + "x" + Math.round(r.height);
      }
      md += "]";
    }
  }
  /* rvcursor census -> [rvc:p=default|h1=default|wiki=pointer|wikiu=pointer|ext=pointer|
     tag=pointer|task=default:dis1|img=default|lprow=text] — the computed cursor
     SHAPE of every surface this goal names, read with getComputedStyle from the
     LIVE DOM of the focused group, never from the stylesheet text and never
     from a pixel. "-" = the surface is not in this note's DOM (so a phase can
     tell "wrong cursor" from "the note never rendered the element", which an
     absent-equals-pass token would hide). The reading-view surfaces come from
     g.preview (Rust's pulldown-cmark HTML) and `lprow` from g.lp, published in
     EVERY mode — the hidden view still computes a cursor, so one shot asserts
     both the fix and criterion 4's "live preview unchanged".
     WHY THIS IS NOT THE WHOLE PROOF: getComputedStyle returns the literal
     "auto" for the UA link fallback, so it cannot tell a hand from an I-beam
     (docs/recon-rvcursor/CLICKABLES.md H1/H3). The shape the X server actually
     draws is measured independently by the -draw_mouse grab (POINTER-GRAB.md).
     `task` also publishes the `disabled` attribute its inert verdict rests on
     (dis1/dis0), so that classification is measured here, not taken from a note. */
  if (md && fg()) {
    const rvg = fg(), rvp = rvg.preview, rvl = rvg.lp;
    const rvc = el => el ? String(getComputedStyle(el).cursor || "?").replace(/[[\]|=]/g, "").slice(0, 24) : "-";
    const rvq = (r, s) => (r ? r.querySelector(s) : null);
    const rvtb = rvq(rvp, "input[type=checkbox]");
    md += " [rvc:p=" + rvc(rvq(rvp, "p")) +
          "|h1=" + rvc(rvq(rvp, "h1")) +
          "|wiki=" + rvc(rvq(rvp, "a.wiki:not(.wiki-unresolved)")) +
          "|wikiu=" + rvc(rvq(rvp, "a.wiki-unresolved")) +
          "|ext=" + rvc(rvq(rvp, "a.ext")) +
          "|tag=" + rvc(rvq(rvp, "a.tag")) +
          "|task=" + rvc(rvtb) + (rvtb ? ":dis" + (rvtb.disabled ? 1 : 0) : "") +
          "|img=" + rvc(rvq(rvp, "img")) +
          "|lprow=" + rvc(rvq(rvl, ".lprow")) + "]";
    /* issue #142 -> [tcur:tab=<cursor>|ttl=<cursor>|rvttl=<cursor>|ted=<cursor>] — the computed cursor of the focused
       group's ACTIVE tab header, of the live-preview title band (.lp::before, the double-click target), of
       the reading view's title band and of an open tab rename field (.tab .exren, the caret surface). "-" = not in the DOM (no active tab / no title on this note). */
    const tcAct = rvg.tabsEl && rvg.tabsEl.querySelector(".tab.active");
    const tcPs = el => el && el.dataset.title ? String(getComputedStyle(el, "::before").cursor || "?").replace(/[[\]|=]/g, "").slice(0, 24) : "-";
    const tcEd = rvg.tabsEl && rvg.tabsEl.querySelector(".tab .exren");
    md += " [tcur:tab=" + rvc(tcAct) + "|ttl=" + tcPs(rvl) + "|rvttl=" + tcPs(rvp) + "|ted=" + rvc(tcEd) + "]";
    /* rvcursor criterion 3 -> [rvsel:<chars>|<x0>,<y>,<x1>] — the SELECTION
       CAPABILITY, which is a different question from the cursor SHAPE: Obsidian
       ships the I-beam over reading-view prose, and the I-beam is the
       affordance that says "this text can be selected", so removing it is
       exactly the change that could quietly take selectability with it.
       <chars> = the length of the live DOM selection when BOTH its ends sit
       inside this pane's .preview (0 = nothing selected there, "-" = no
       preview in this view), read with window.getSelection() — never from
       CSS, which would only re-assert what the stylesheet already says.
       <x0>,<y>,<x1> = the first paragraph's first painted line box (range
       client rect, so generated content and hidden runs cannot move it),
       which is what the phase DRAGS along — a guessed pixel would make a
       failure mean "missed the text", not "cannot select". */
    /* ONE implementation of "where is this element painted", used by [rvsel:]
       and [rvlb:] alike: the FIRST painted line box of the element's contents
       (a range client rect — generated content and hidden runs cannot move it),
       as <x0>,<y-middle>,<x1> in viewport pixels, or "-" when it paints
       nothing. Two copies of this would be two chances to disagree about which
       pixel a driver is aiming at. */
    const rvbox = el => {
      if (!el) return "-";
      const rr = document.createRange(); rr.selectNodeContents(el);
      const rcs = rr.getClientRects(), q = rcs.length ? rcs[0] : el.getBoundingClientRect();
      return q.width ? Math.round(q.left) + "," + Math.round(q.top + q.height / 2) + "," + Math.round(q.right) : "-";
    };
    let rvsl = "-", rvsx = "-";
    if (rvp) {
      const ss = window.getSelection();
      rvsl = (ss && ss.rangeCount && ss.anchorNode && ss.focusNode &&
              rvp.contains(ss.anchorNode) && rvp.contains(ss.focusNode))
             ? String(ss.toString().length) : "0";
      rvsx = rvbox(rvq(rvp, "p"));
    }
    md += " [rvsel:" + rvsl + "|" + rvsx + "]";
    /* rvcursor criterion 2 -> [rvlb:wiki=<x0>,<y>,<x1>|p=<x0>,<y>,<x1>] — WHERE
       the two surfaces of the X-pointer measurement are painted. The computed
       style ([rvc:]) cannot see the shape the X server draws (getComputedStyle
       returns the literal "auto" for the UA link fallback, hand and I-beam
       alike), so the second, INDEPENDENT measurement grabs the screen with the
       pointer drawn over a link and over plain text — and it must warp to a
       pixel that is REALLY inside each of them. A guessed pixel would turn
       "wrong shape" and "missed the element" into the same result. `p` is the
       same box [rvsel:] publishes (same rvbox call), so a driver can read one
       token for both points. */
    md += " [rvlb:wiki=" + (rvp ? rvbox(rvq(rvp, "a.wiki:not(.wiki-unresolved)")) : "-") +
          "|p=" + (rvp ? rvsx : "-") + "]";
    /* goal/linebreak -> [rvab:<yA>,<yB>,<br>,<blk>] — the DOM measurement the
       `linebreak` phase asserts (docs/linebreak/recon.md, the same ruler the
       Obsidian recon used): the painted row (Range client-rect top, px) of the
       FIRST "Alpha" and the first "Beta" in this pane's reading view ("-" =
       absent / not painted), the number of <br> in the view, and the first
       code/table/math block as <tag>:<height>:<br inside> ("-" = none).
       Reading view only, and the text walk is capped at 400 nodes, so a big
       note costs the census nothing it did not already pay. */
    if (rvp && isReading(rvg)) {
      const tw = document.createTreeWalker(rvp, NodeFilter.SHOW_TEXT);
      const ys = { Alpha: "-", Beta: "-" };
      for (let n, k = 0; (n = tw.nextNode()) && k < 400 && (ys.Alpha === "-" || ys.Beta === "-"); k++) {
        for (const w of ["Alpha", "Beta"]) {
          const i = ys[w] === "-" ? n.data.indexOf(w) : -1;
          if (i < 0) continue;
          const rr = document.createRange(); rr.setStart(n, i); rr.setEnd(n, i + w.length);
          // the WIDEST rect: WebKit hands a zero-width box at the END of the previous
          // line first when the word follows a "\n" inside a <pre> (measured: code
          // block, Alpha and Beta both reported on row 1)
          let q = null;
          for (const c of rr.getClientRects()) if (c.height && (!q || c.width > q.width)) q = c;
          if (q && q.width) ys[w] = Math.round(q.top);
        }
      }
      const bk = rvq(rvp, "pre, table, .math-display, .math-block");   // #185: a typeset $$ block is div.math-block
      const bh = bk ? bk.tagName.toLowerCase() + ":" + Math.round(bk.getBoundingClientRect().height) + ":" + bk.querySelectorAll("br").length : "-";
      md += " [rvab:" + ys.Alpha + "," + ys.Beta + "," + rvp.querySelectorAll("br").length + "," + bh + "]";
    }
  }
  // R26: the in-note find bar of the FOCUSED pane (open only) — see fTok.
  if (md && fg()) md += fTok(fg());
  // R31.9 drop probe: the LAST drop's outcome -> [drop:<copied>/<refused>].
  // Deliberately not derived from the banner (which times out): "no drop yet"
  // and "a drop whose banner faded" must not look the same to a probe.
  if (dropTok) md += " [drop:" + dropTok.replace(/[[\]|]/g, "") + "]";
  if (dropAtTok) md += " [dropat:" + dropAtTok + "]";   // osdrop: where the last REAL drop put the caret
  if (pasteTok || pasteN || pasteR) md += " [paste:" + pasteN + "/" + pasteR + "|" + pasteTok + "]";   // gh-paste: images pasted / refused | the last clipboard's types
  // R24.6 explorer drag-to-move: [dragt:<dest or - >:<the chip's own text>] while
  // a drag is up, [mv:<old>><new>/<files linking in>] for the last completed move.
  if (dragTok) md += " [dragt:" + dragTok.replace(/[[\]|]/g, "").slice(0, 120) + "]";
  if (mvTok) md += " [mv:" + mvTok.replace(/[[\]|]/g, "").slice(0, 120) + "]";
  md += " [zoom:" + zoomTok + "]" + qfsTok() + fontsTok();   // fontwheel [qfs:] beside it. R36: always present — a probe must be able to read "still at 100%"
  // R15.2 font probe: bundled @font-face entries that actually LOADED (lazy: a face loads when text first uses it) -> [fonts:SourceCodePro/400/normal|...]
  { const fl = document.fonts ? [...document.fonts].filter(f => f.status === "loaded").map(f => f.family.replace(/[" ]/g, "") + "/" + f.weight + "/" + f.style) : [];
    if (fl.length) md += " [fonts:" + fl.join("|") + "]"; }
  let gg = ft && ft.kind === "gg" ? " [gg]" : "";  // R9.7: global graph tab focused
  // issue #31: [ggo:search=<q>,repel=<r>,dist=<d>] = the focused global graph's LIVE settings (the card's state), so a
  // phase proves a reopened graph bookmark runs the BOOKMARK's settings, not just that graph.json was written
  if (gg && gfCfg && gfCfg.vault === vaultPath) gg += " [ggo:search=" + String(gfCfg.f.search).replace(/[[\]|,]/g, "") + ",repel=" + gfCfg.v.repel + ",dist=" + gfCfg.v.dist + "]";
  if (gg) { const pt = posTok(fg()); if (pt) gg += " [ggpos:" + pt + "]"; }
  // goal graphzoom: [ggz:s,tx,ty,notch] [ggzb:x0,y0,x1,y1,n] once settled (any node count) — see g.graphZoom
  if (gg) { const h = fg(); if (h.graphOn && h.graphSettled && h.graphZoom) { const z = h.graphZoom(); gg += " [ggz:" + z.z + "]" + (z.b ? " [ggzb:" + z.b + "]" : ""); } }
  if (gg) { const h = fg(); if (h.graphOn && h.ggkTok) gg += " [ggk:" + h.ggkTok + "]"; }   // ggkeep: the first frame after a (re)start, settled or not — see startGraph
  if (gg) gg += gfTok(fg());        // Forces panel: [gff:] live F, [gfp:] card state/rect, [gfb:]/[gfs:] click targets
  gg += gcnTok();                  // graphctx GC1: settings surfaces per graph leaf
  gg += gfnTok();                  // graphctx GC4-GC11: drawn node set per graph leaf
  // GRAPH THEME census (goal graphtheme). [graphbg:]/[graphnode:] are a FRESH read of the
  // stylesheet off the root element — deliberately NOT the graph's own cached palette: the
  // defect under test is a cache that outlives a palette switch, and a token read from that
  // cache would agree with the stale pixels and pass. The phase compares the pixels the graph
  // painted against what the stylesheet says it should have painted. [gl:] names the draw path
  // the same shot came from (gl = ui/graph-gl.js, 2d = the Canvas 2D fallback).
  // BOTH GRAPHS, NOT JUST THE GLOBAL ONE (goal themeone item 11, criterion 4). The
  // block above only ever fired for a focused GLOBAL graph, so a phase asserting the
  // LOCAL graph's canvas had no token to compare its pixels against and no way to
  // know which draw path painted them. The tokens are document-level (the stylesheet
  // read) plus the FOCUSED GROUP's renderer, so publishing them for a focused `lg`
  // tab is the same read about the other canvas — nothing here is gg-specific.
  // [gcv:<kind>:<x>,<y>,<w>,<h>] is the canvas's MEASURED rect in window coordinates
  // (the window is undecorated at 0,0, so this is also the screenshot crop): a pixel
  // phase crops what the app says it painted instead of a hand-counted box. That is
  // the navbtn/phase_ux lesson — drive and measure the PUBLISHED body, never a
  // remembered coordinate. The rect is omitted while the canvas is hidden (no graph
  // is painting, so there is nothing to crop); the colour tokens are published
  // whenever a graph tab is focused, exactly as before for `gg`.
  let gpx = "";
  {
    const fkind = ft && ft.kind, fgr = fg();
    if (fkind === "gg" || fkind === "lg") {
      // READ WHERE THE THEME DECLARES (item 5). The colour tokens moved from
      // :root to body — a theme declares on body.theme-dark/.theme-light (T6
      // RESULT 3) and custom-property substitution happens on the element that
      // carries the declaration, so an <html> lookup sees our defaults and can
      // never see a theme's value. That is DESIGN §3 cause (1), arriving with
      // the declarations it follows; item 6 owns causes 2-4.
      const cs = getComputedStyle(document.body), tokv = n => cs.getPropertyValue(n).trim().toLowerCase();
      // themematch: --accent-blue is now var(--text-accent) = an hsl-of-calc expression, which
      // getPropertyValue hands back UNRESOLVED. Resolve it the way the graph's own
      // palette() does (a probe's computed colour) so the token is the colour drawn.
      // goal/themes4: and FALL BACK the way palette() does. A theme's text the browser
      // refuses (Solarized's --accent-h is "17.57deg", so our derived accent, a calc() on --accent-h minus 3,
      // is an invalid calc) is not what the graph draws — palette() then takes the same
      // token off :root, our own block. The census must name THAT colour, not the refused text.
      const csR = getComputedStyle(document.documentElement);
      const res = raw => { const pr = document.createElement("span");
        pr.style.cssText = "position:absolute;left:-9999px;visibility:hidden"; pr.style.color = raw;
        if (!pr.style.color) return "";
        document.body.appendChild(pr); const out = getComputedStyle(pr).color.trim().toLowerCase(); pr.remove();
        return out; };
      const tokc = (n, alt) => { const raw = tokv(n);   // the same three rungs as palette() (PAL_ALT)
        return res(raw) || res(csR.getPropertyValue(n).trim().toLowerCase()) || (alt ? res(tokv(alt)) : "") || raw; };
      gpx = " [gl:" + ((fgr && fgr.graphRenderer) || "none") + "] [graphbg:" + tokc("--graph-bg") + "] [graphnode:" + tokc("--accent-blue", "--color-accent") + "]";
      if (fgr && fgr.graphGlWhy) gpx += " [glsec:" + fgr.graphGlWhy + "]";   // #144 toggle 5
      const cvEl = fgr && fgr.graph;
      if (cvEl && !cvEl.hidden) {
        const r = cvEl.getBoundingClientRect();
        gpx += " [gcv:" + fkind + ":" + Math.round(r.left) + "," + Math.round(r.top) +
               "," + Math.round(r.width) + "," + Math.round(r.height) + "]";
        // gh-graphdpr: [gdpr:<kind>:<dpr>:<css w>x<css h>:<label/2D backing w>x<h>:<gl css w>x<h>:<gl backing w>x<h>]
        // a phase asserts backing == round(css x dpr) on BOTH canvases ("-" = no GL canvas shown)
        const gd = fgr.graphDpr ? fgr.graphDpr() : null, gc = fgr.glcv && !fgr.glcv.hidden ? fgr.glcv : null;
        if (gd) gpx += " [gdpr:" + fkind + ":" + gd.dpr + ":" + gd.cssW + "x" + gd.cssH + ":" + cvEl.width + "x" + cvEl.height +
               ":" + (gc ? gc.clientWidth + "x" + gc.clientHeight + ":" + gc.width + "x" + gc.height : "-:-") + "]";
      }
    }
  }
  const tokq = s => String(s == null ? "" : s).replace(/[[\]|]/g, "").slice(0, 80);
  const modal = modalKind ? " [modal:" + modalKind + "]" +
                            (mdNew ? " [mdnew:" + tokq(mdNew) + "]" : "")   // C4: the create-this-note affordance is on screen
                          + (mdNew && $("mlist").querySelector(".mcreate") ? " [mdhint:" + tokq($("mlist").querySelector(".mcreate").textContent) + "]" : "")   // qscreate: the create row's hint, as painted
                          + ($("mfoot") && !$("mfoot").hidden ? " [mfoot:" + [...$("mfoot").children].map(s => tokq(s.textContent)).join("|") + "]" : "")   // qscreate: stock's instructions row, as painted
                          + (modalKind === "cp" ? " [cpl:" + mdItems.map(it => tokq(it.label)).join("|") + "]" : "")   // graphhdr REQ-14: the palette rows actually OFFERED
    : ($("rnbox") && !$("rnbox").hidden ? " [modal:rn]" : "")  // m5 fuzzy modal / rename prompt
    + ($("anew") && !$("anew").hidden ? " [modal:att]" : "")   // R31.7 Insert attachment prompt
    + (settingsOpen ? " [modal:settings]" + setTok() + hkInfo : "")   // R14 hotkeys + R30 settings probe
    + (ulPending ? " [modal:ul]" + ulTok() : "")                // R34.6 Update links prompt
    + (delPending ? " [modal:del]" + delTok() : "")             // R24.7 delete confirmation
    + (bmEdit ? " [modal:bmedit]" + bmEditTok() : "")           // R4X.7 Edit bookmark (the group MOVE route)
    + (noticeTxt ? " [notice:" + tokq(noticeTxt) + "]" : "")    // R34.12/13 the last refusal — does NOT expire with the banner
    + (menuEl ? " [menu:1]" : "");                             // R22: a context menu is open (fuzz probe)
  // [note:<name>] = the FOCUSED group's active note (null for a graph tab).
  // Which note is active was previously only observable by mutating it (type a
  // marker, grep the disk) or by renaming it — both destroy the thing under
  // test, which is useless for a data-loss assertion.
  const anote = state && fg() ? curOf(fg()) : null;
  const noteTok = anote ? " [note:" + tokq(anote) + "]" : "";
  // THEME census: the mode read back OFF THE DOM, not off themeMode — a probe
  // must not be able to pass because a variable says "light" while the root
  // attribute (the thing that actually paints) was never written. Pixels remain
  // the assertion of record in the phase; this token is how it knows WHICH
  // theme the pixels it just sampled are supposed to be.
  const themeTok = " [theme:" + (document.documentElement.getAttribute("data-theme") || "unset") + "]";
  // R1 (themecsp): Obsidian marks the mode as a CLASS on <body>
  // (.theme-dark / .theme-light); T6 measured an Obsidian-shaped rule keys off
  // body.theme-dark, which our :root[data-theme] shadows. We emit BOTH so
  // Obsidian-shaped CSS can match. This token reads the body class back OFF THE
  // DOM (not off themeMode) so a phase can assert the marker Obsidian CSS sees.
  const bodyCls = document.body ? document.body.classList : null;
  const thmTok = " [thm:" + (bodyCls && bodyCls.contains("theme-dark") ? "dark"
                          : bodyCls && bodyCls.contains("theme-light") ? "light" : "unset") + "]";
  // THE [palette:] TOKEN IS GONE (themeone item 7/8). It published
  // documentElement's data-palette attribute — the second theme axis, which
  // this goal deletes. What a phase wants to know now ("which theme is
  // painting") is [vtheme:] below, and it is a STRICTLY better token: it reads
  // the name off the injected <style> element, so it says what is painting
  // rather than what an attribute wishes were painting.
  // themecsp crit 5: with the rig applicator active (OPENSIDIAN_SMOKE_CSS), publish
  // body's COMPUTED background-color so a phase can prove an Obsidian-shaped rule
  // targeting body.theme-dark won a pixel (getComputedStyle before/after). Off
  // (empty) on every normal run, so no pre-existing phase's census changes.
  const thmpxTok = (smokeCssOn && document.body)
    ? " [thmpx:" + getComputedStyle(document.body).backgroundColor.replace(/\s+/g, "") + "]"
    : "";
  // R4X.4 (navbtn) census [nvb:bXfX] — the app's DECIDED button state for the
  // focused pane (1 = enabled), from the same navState the buttons paint from.
  // Published on every title write, so it moves with nav, tab switch and
  // focus change; a phase asserts the DECISION, never pixels.
  navBtnSync();
  const nv = navState(fg());
  const navTok = " [nvb:b" + (nv.b ? 1 : 0) + "f" + (nv.f ? 1 : 0) + "]";
  // R4X.4b [navg:<back cx>,<fwd cx>,<cy>] — the PAINTED centres of the focused
  // pane's nav buttons, same idea as [mg:]/[bmg:]: the phase clicks MEASURED
  // geometry, never a guessed pixel. Empty only if the pair is not painted.
  let navgTok = "";
  const nfg = fg();
  if (nfg && nfg.navback) {
    const nbr = nfg.navback.getBoundingClientRect(), nfr = nfg.navfwd.getBoundingClientRect();
    if (nbr.width) navgTok = " [navg:" + Math.round(nbr.left + nbr.width / 2) + "," +
      Math.round(nfr.left + nfr.width / 2) + "," + Math.round(nbr.top + nbr.height / 2) + "]";
  }
  // themefs R3: how many snippet <style> elements are ACTUALLY in the head —
  // counted off the DOM (snipEls maps label -> live element), not off the
  // enabled array, so an injection that failed loudly is not counted as on.
  const snipTok = " [snips:" + snipEls.size + "]";
  // themefs R5: the active VAULT theme — the name only when its <style> is
  // really in the head (a refused/unlisted cssTheme reads "none": the census
  // reports what is painting, not what the config wishes were)
  const vthemeTok = " [vtheme:" +
    (document.getElementById("vault-theme") && effTheme()
      ? String(effTheme()).replace(/[[\]|]/g, "").slice(0, 40) : "none") + "]";
  // themefs item 6: hot reloads APPLIED this session — the phase's latency
  // clock (edit the file, poll the title until this bumps, subtract; the
  // pixels are then proved separately with getComputedStyle/thmpx).
  const creloadTok = " [creload:" + vaultCssReloads + "]";
  // themefs item 8: alias rows the R4 bridge is painting (0 = no #vault-bridge
  // element — no theme, or a theme declaring none of the aliased Obsidian names)
  const vbridgeTok = " [vbridge:" + vaultBridgeAliases + "]";
  // themeone item 6 (R5 causes 3+4): the ROOT ATTRIBUTE the graph's cache key
  // and its MutationObserver both read — "<generation>:<name>", "-" before the
  // first theme decision of the session. Deliberately a SEPARATE token from
  // [vtheme:]: that one reads the <style> element (what is painting), this one
  // reads documentElement.dataset.vtheme (what the graph was TOLD). A phase
  // asserting the repaint trigger needs the second, and the two disagreeing is
  // itself the bug — a theme painting whose generation never reached the root
  // is exactly the silent staleness cause 4 describes.
  const vtgTok = " [vtg:" + (document.documentElement.dataset.vtheme || "-") + "]";
  // themeone item 4 (C3): the boot's seeding decision — w<wrote> k<kept>
  // f<failed>. Always on, like [snips:]/[vtheme:]: a fresh vault must read
  // w3k0f0 and the NEXT boot on the same vault k3, which is legs 1 and 2 of
  // criterion 3 readable off the title.
  const bseedTok = " [bseed:" + vaultSeedTok + "]";
  // themefs item 10, MIGRATED by themeone item 14: the phase's
  // getComputedStyle surface — five COMPUTED chrome backgrounds, in three
  // classes, so one instrument answers both halves of "how far does a vault
  // theme reach":
  //   1-3  body / #side / #wframe — the R4 ALIAS BRIDGE's points
  //        (--bg-base / --bg-sidebar / --titlebar-bg): an Obsidian name the
  //        BRIDGE_ALIASES table names, emitted as a var() row.
  //   4    #bar button (--bg-surface) — the INVERSION's point. No bridge row
  //        aliases it and none ever will: since item 5, style.css declares
  //        `--bg-surface: var(--background-secondary-alt)` on BODY (layer 2),
  //        so a theme declaring that Obsidian name on body.theme-dark wins the
  //        cascade on the same element and reaches our chrome with no table
  //        in the path. This field was "must NOT move" before item 5; it is
  //        "must move" now, which is the whole R4 thesis as a pixel.
  //   5    #mbox (--bg-elevated) — LAYER 3, ours alone: no Obsidian name sits
  //        behind it (style.css ships the literal), so neither route can
  //        carry a theme there. The containment half of the old field-4
  //        assert lives here now. #mbox is static in index.html under
  //        #modal[hidden], and getComputedStyle resolves custom properties
  //        on a display:none element, so it reads without opening the modal.
  // Always on, like [snips:]/[vtheme:]: a probe cannot pass by setting a
  // variable — these are resolved pixels off the live cascade.
  const vpxBg = el => el ? getComputedStyle(el).backgroundColor.replace(/\s+/g, "") : "-";
  const vpxTok = document.body
    ? " [vpx:" + vpxBg(document.body) + "/" + vpxBg(document.getElementById("side")) +
      "/" + vpxBg(document.getElementById("wframe")) + "/" + vpxBg(document.querySelector("#bar button")) +
      "/" + vpxBg(document.getElementById("mbox")) + "]"
    : "";
  let t = "Opensidian [panes:" + ps.length + " focused:" + nf +
            "@" + (ps.indexOf(fg() && fg().pane) + 1) + "] [fx:" + fx + "]" +
            " [tabs:" + groups().map(g => g.tabs.length || (emptyLeaf(g) ? 1 : 0)).join(",") + "]" + noteTok + themeTok + thmTok + thmpxTok + snipTok + vthemeTok + creloadTok + vbridgeTok + vtgTok + bseedTok + vpxTok + navTok + navgTok + lg + md + gg + gpx + modal +
            " [side:l" + (sideOpen ? 1 : 0) + "r" + (rightOpen ? 1 : 0) +
            (rightOpen ? ":" + rTab : "") + "]" +
            (rightOpen && rpInfo ? " [rp:" + rpInfo + "]" : "") +
            (rightOpen ? " [rpnote:" + rpNote + "]" : "") +      // lgpanes: the note the right panes render (- = none)
            " [rpn:" + rbN + "]" +                              // F1: backlink repaints ENTERED, so a skipped one is observable
            (rtInfo ? " [" + rtInfo + "]" : "") +
            (rightOpen ? " [stx:" + stabCentres() + "]" : "") +   // R33.13: the strip MOVED these — smoke reads them, never guesses
            (jsErr ? " [jserr:" + jsErr + "]" : "") +
            (saveErr ? " [saveerr:" + saveErr + "]" : "") +             // F1: a save that did not land
            " [armed:" + groups().filter(h => h.saveT).length + "]" +   // F2: groups holding a live save timer
            menuTok() + (typeof Ed !== "undefined" && Ed.tblCensus ? Ed.tblCensus() + Ed.rvthCensus() : "") +   // #37: rendered LP tables, the reading-view th
            (navInfo ? " [" + navInfo + "]" + (nvRv ? " [nvr:" + nvRv + "]" : "") : "") +
            (revealInfo ? " [bmrv:" + revealInfo + "]" : "") +      // bmmenu: "Reveal file in navigation" ran (bmReveal) — not merely "the Files pane is showing"
            (acItems.length ? " [ac:" + acKind + ":" + acItems.length + "]" : "") +
            " [pane:" + sidePane + "]" +
            exRenTok() +                                        // issue #101: an explorer row is in inline rename, [exren:<path>|sel=<selected>]
            pvHdrTok() +                                        // issue #239: plugin-view header titles, [pvhdr:<i>:<title>@x,y]
            sfontTok() +                                        // sidefont: computed sidebar row font sizes (t=trow b=bmrow r=rlist)
            (sidePane === "search" && searchCount >= 0 ? " [sr:" + searchCount + "]" + srGeom() : "") +
            (sidePane === "bm" ? " [bm:" + bmRows() + "]" +          // RENDERED rows, not the model's length:
              " [bmn:" + bmNames() + "]" +                          // and their painted LABELS, in paint order
              bmGeom() +                                            // bmmenu: [bmg:x,y,pitch] of the painted rows — a driver right-clicks what it measured
              " [bmt:" + bmShape() + "]" +                          // R4X.5: the painted TREE SHAPE, parallel to [bmn:]
              bmIndentTok() +                                       // R4X.6: the painted indent STEP in px
              bmRenTok() +                                          // R4X.8: an inline group rename is OPEN and not yet committed
              (bmDropTok ? " [bmdrop:" + bmDropTok.replace(/[[\]|]/g, "") + "]" : "") +   // bmdrag: the app-computed drop target, live only mid-drag
              (tabBmTok ? " [tabbm:" + tabBmTok.replace(/[[\]|]/g, "") + "]" : "") +   // tab-bookmark: a TAB's decision over the pane, live only mid-drag
              (bmRows() === bmTree.length ? "" :                     // the smoke assertion must prove the PANE
               " [bmdesync:" + bmTree.length + "/" + bmRows() + "]") : "");   // repainted, not just the model

  // R17: ONE model->text join per title publish, shared by [buf:] and F1's
  // [dirty:] — the token must not put a second full join on the typing path.
  const fb = fg() && fg().active >= 0 && !fg().tabs[fg().active].kind ? bufOf(fg()) : null;
  const t2 = (fb !== null ? " [buf:" + fb.length + "]" + dirtyTok(fb) : "") +
             " [tree:" + notesCache.length + "] [vc:" + vcCount + "]" +   // R11 probes
             tgTok() +                                                    // tabclose: why every tab went
             ucTok() +                                                    // tabclose: the undo-close RESCUE buffer (depth/with-bytes)
             tcxTok() +                                                   // tabclose S4: the close glyph's PAINTED centres
             esaTok() +                                                   // #242: the empty leaf's header + empty-state actions
             (extCount ? " [ext:" + extCount + "]" : "");                 // S1: external-link clicks routed to open_external
  t += t2;
  const ov = ovfScan();            // R22: layout overflow census (window + frame)
  t += " [vp:" + innerWidth + "x" + innerHeight + "]" +   // resize-completed signal for the fuzz harness
       " [ovf:" + ov.dw + "," + ov.dh + "," + ov.n + "]" +
       (ov.bad.length ? " [ovfe:" + ov.bad.join("|").slice(0, 180) + "]" : "");
  t += wfTok();                    // R33: the window's own frame (controls, grips, maximised, keyboard focus)
  t += censusToks();               // G2: registered tokens (ui/census.js) — new tokens go THERE, not on the lines above
  document.title = t;
  // publish to the native title: ONE call in flight, last-write-wins, 500ms
  // timeout guard — a hung/rejected setTitle IPC can neither reorder titles
  // nor starve later updates (the old promise-chain stalled forever on one)
  pushTitle(t);
  wsTouch();   // R28.3: every mutation already funnels through here — arm the layout write
}
let tSending = false, tWant = "";
/* #144 toggle 12: while the process runs in lockdown (latched at start; security.js sets
   window.__osLockdown from security_get) the WINDOW title carries " — Lockdown", inserted
   before the first census token so the tokens stay at the end. document.title is untouched. */
function lockTitle(t) {
  if (!window.__osLockdown) return t;
  const i = t.indexOf(" [");
  return i < 0 ? t + " — Lockdown" : t.slice(0, i) + " — Lockdown" + t.slice(i);
}
function pushTitle(t) {
  tWant = t;
  if (tSending) return;
  tSending = true;
  const cur = tWant;
  let done = false;
  const fin = () => {
    if (done) return; done = true;
    tSending = false;
    if (tWant !== cur) pushTitle(tWant);
  };
  try {
    TAURI.window.getCurrentWindow().setTitle(lockTitle(cur)).catch(() => {}).then(fin);
  } catch (e) { fin(); }
  setTimeout(fin, 500);
}

function focusGroup(g) {
  const prev = state.focused;
  if (prev === g) return;
  state.focused = g;
  for (const x of groups()) { x.pane.classList.toggle("focused", x === g); x.pane.classList.toggle("mod-active", x === g); }   // #59 slice 2: .mod-active = Obsidian's focused tab group
  rgFollow();                     // R9.6: right panel follows focus (fire+forget)
  updateTitle();
  if (prev) treeHighlight();      // explorer active-note highlight follows focus
}

/* ---------- split verbs (M7 / R6.2): tab context menu + tree mutation ---------- */
function findParent(node, target, parent = null) {
  if (node === target) return parent;
  if (!node.children) return null;
  for (const c of node.children) {
    const p = findParent(c, target, node);
    if (p) return p;
  }
  return null;
}

async function splitGroup(g, dir, ti) {  // duplicate g's tab ti into a new sibling group
  const src = g.tabs[ti];
  if (src && src.kind === "unk") {         // W4: a kept leaf duplicates as itself under a NEW id (two leaves never share one)
    const id = wsId(), raw = wsClone(src.raw);
    raw.id = id; delete raw.group;
    return splitWith(g, dir, { kind: "unk", name: src.name, utype: src.utype, raw, lid: id, mode: "source", hist: [], hpos: -1 });
  }
  // graphhdr REQ-9/10: Split right/down on a GRAPH (⋮ or tab menu) duplicates the
  // VIEW — a new global graph, or a local graph of the same centre/options
  // (unlinked: the new leaf is a plain tab). It used to fall through to mkTab and
  // open a NOTE named "Graph view".
  if (src && src.kind === "gg")
    return splitWith(g, dir, { kind: "gg", name: "Graph view", mode: "source", hist: [], hpos: -1 });
  if (src && src.kind === "lg")
    return splitWith(g, dir, { kind: "lg", name: src.name, center: src.center, depth: src.depth,
                               inc: src.inc, out: src.out, inter: src.inter, opts: src.opts, mode: "source", hist: [], hpos: 0 });
  const t = src ? Object.assign(mkTab(src.name), { src: !!src.src, mode: src.mode }) : null;   // #16: BOTH bits ride along (sub-mode survives a split of a reading tab)
  await splitWith(g, dir, t);
}

async function splitWith(g, dir, tab) {  // insert a new sibling group carrying `tab`
  const parent = findParent(state.root, g);
  if (!parent) return;
  await act("pane_split", { dir, groups: groups().length + 1 }, async () => {
  const ng = mkGroup();
  if (tab) { ng.tabs.push(tab); ng.active = 0; }
  if (parent.children.length === 1) {    // lone child: re-aim the split
    parent.dir = dir;
    parent.el.className = "split " + dir;
    parent.el.querySelectorAll(":scope > .divider").forEach(d => { d.className = "divider " + dir; });
  }
  const idx = parent.children.indexOf(g);
  if (!parent.fractions) parent.fractions = parent.children.map(() => 1);
  if (parent.dir === dir) {              // same axis: insert sibling, halve g's share (DOM: divider + pane after g)
    const f = parent.fractions[idx] || 1;
    parent.children.splice(idx + 1, 0, ng);
    parent.fractions.splice(idx, 1, f / 2, f / 2);
    g.pane.after(divider(parent), ng.pane);
    applyFlex(parent);
  } else {                               // cross axis: wrap g in a nested split (DOM: new .split takes g's slot)
    const node = { dir, children: [g, ng], fractions: [0.5, 0.5] };
    parent.children[idx] = node;
    const s = document.createElement("div");
    s.className = "split " + dir;
    node.el = s;
    s.style.flex = g.pane.style.flex;
    g.pane.replaceWith(s);
    s.append(g.pane, divider(node), ng.pane);
    applyFlex(node);
  }
  placeRToggle();
  updateTitle();
  focusGroup(ng);
  if (ng.active >= 0) await loadActive(ng);
  });
}

async function collapseGroup(g, via) {  // R6.5: closing the last tab removes the group
  const parent = findParent(state.root, g);
  if (!parent) return;                        // lone root group: caller keeps it
  if (g.sim) cancelAnimationFrame(g.sim);     // stop the removed group's machinery
  g.simGen = 0; if (g.gwRelease) g.gwRelease();   // and retire its sim: a physics batch still in the Worker is dropped, not stepped on
  if (g.dprOff) g.dprOff();                   // #166: and its dpr media-query listener (holds the sim closure)
  // tabclose: the SECOND unflushed path. This clears an armed save exactly like
  // dropTab does, and it is reachable with tabs still in the group (a drag that
  // moves the last tab out, :1837/:1844) — so the record is unconditional and
  // names the pane, not a tab. dirty is stated only when the group still owns
  // its active tab; a group emptied by a move no longer holds the buffer.
  const at = g.active >= 0 && g.tabs[g.active] ? g.tabs[g.active] : null;
  // criterion 4: a pane that still owns a dirty tab FLUSHES before it goes.
  // Unlike dropTab's path the file is still on disk here, so the honest rescue
  // is the write itself — the timer below then clears nothing that mattered.
  // tabclose: dirty is read from the BUFFER (bufDirty), not from `g.saveT`. A
  // pane can hold unsaved bytes with no timer armed (the undo-close restore),
  // and "no timer" said clean while the bytes were still only in RAM.
  const atDirty = !!at && bufDirty(g);
  const risked = atDirty ? bufOf(g) : null;
  let atFlushed = false;
  if (atDirty) { try { atFlushed = await flushSave(g); } catch (_) { atFlushed = false; } }
  // a write that did not land (F1 banner, or a vanished file) still must not
  // cost the keystrokes: park them where Ctrl+Shift+T can return them
  if (atDirty && !atFlushed && !at.kind) ucPush(at.name, risked, "user-close");
  tabGone("pane-collapse", at || ("pane#" + (g.id == null ? "?" : g.id)),
          { dirty: atDirty, flushed: atFlushed, preserved: atDirty && !atFlushed, via: via || "collapseGroup", tabsLeft: g.tabs.length });
  if (g.saveT) clearTimeout(g.saveT);
  const idx = parent.children.indexOf(g);
  const heir = parent.children[idx + 1] || parent.children[idx - 1];
  parent.children.splice(idx, 1);
  const f = (parent.fractions || []).splice(idx, 1)[0] || 0;
  const hi = parent.children.indexOf(heir);   // nearest sibling absorbs the space
  if (hi >= 0 && parent.fractions[hi] != null) parent.fractions[hi] += f;
  // DOM: drop the pane and one adjacent divider (R20: siblings stay mounted, no re-render)
  const dv = g.pane.previousElementSibling || g.pane.nextElementSibling;
  if (dv && dv.classList.contains("divider")) dv.remove();
  g.pane.remove();
  applyFlex(parent);
  if (parent.children.length === 1) {         // simplify single-child splits
    const child = parent.children[0];
    const gp = findParent(state.root, parent);
    if (gp) {                                 // unwrap: child takes the split's slot + flex share
      gp.children[gp.children.indexOf(parent)] = child;
      elOf(child).style.flex = parent.el.style.flex;
      parent.el.replaceWith(elOf(child));
    } else if (child.children) {
      state.root = child;
      parent.el.replaceWith(child.el);
    }
    // lone Group at root keeps the boot wrapper { dir, children:[g] } —
    // splitGroup depends on every group having a findParent hit
  }
  if (state.focused === g) state.focused = null;
  placeRToggle();
  updateTitle();
  focusGroup(leaves(heir)[0]);                // focus nearest surviving group
  for (const h of groups()) renderTabs(h);    // drop stale chain glyphs (M8)
  treeHighlight();
}

let menuEl = null;
// the context menu carries no census, so smoke had to OCR it (flaky under llvmpipe).
// placeMenu()/closeMenu() publish the live item labels as [menu:a|b|c] instead.
function menuTok() {   // [menu:<labels>] + [mg:<left>,<first row centre y>,<row pitch>] — MEASURED, so a
  if (!menuEl) return "";                      // driver clicks item i at (left+20, centre + pitch*i) with no
  // bmmenu: a separator child (div.sep) reads as "---", so the census spells the list the way
  // docs/recon-bmmenu/README.md does; no other menu has one, so their tokens are unchanged.
  // #37: an OMenu (ui/menu.js, stock .menu DOM) nests its rows in .menu-scroll > .menu-group;
  // its rows are .menu-item (label = .menu-item-title) and .menu-separator ("---"). The flat
  // .ctxmenu menus (and plugin menus) keep the child census below, byte for byte.
  const om = !!menuEl.dataset.om;
  const k = om ? OMenu.census.rows(menuEl) : menuEl.children;
  const isSep = d => d.classList.contains(om ? "menu-separator" : "sep");
  const lbl = [...k].map(d => om ? OMenu.census.label(d) : d.classList.contains("sep") ? "---" : d.textContent).join("|");   // hardcoded padding/line-height guess
  // [mt:<kind>:<label>] — WHICH tab this menu belongs to (R20.8). Without it an assertion like
  // "a graph tab offers no Bookmark" rests on the driver's guess that x=380 hit the gg tab: hit
  // the wrong tab and the claim is about a tab nobody named. tabMenu stamps the target it was
  // handed by the browser's hit test, so the census reports the tab that was ACTUALLY clicked.
  const mt = menuEl.dataset.mt ? " [mt:" + menuEl.dataset.mt + "]" : "";
  // bmmenu: [mdis:i|j] = 1-based indices (in [menu:] order) of the rows shown DISABLED —
  // the label list alone cannot tell a wired row from a stated-reason stub.
  const dis = [...k].map((d, i) => d.classList.contains(om ? "is-disabled" : "dis") ? i + 1 : 0).filter(Boolean);
  const md = dis.length ? " [mdis:" + dis.join("|") + "]" : "";
  if (!k.length) return " [menu:" + lbl + "]" + mt + md;
  const a = k[0].getBoundingClientRect();
  const pitch = k.length > 1 ? k[1].getBoundingClientRect().top - a.top : a.height;
  // bmmenu: with separators the rows are NOT one pitch apart, so a menu that has one also
  // publishes every child's centre y — [mgy:y1|y2|…] in [menu:] order (separators included, so
  // the index a driver found in [menu:] is the index it clicks). menu_click prefers it when present.
  // #37: an OMenu always publishes it (its groups are not one pitch apart either).
  const cy = d => { const b = d.getBoundingClientRect(); return Math.round(b.top + b.height / 2); };
  const mgy = om || [...k].some(isSep) ? " [mgy:" + [...k].map(cy).join("|") + "]" : "";
  return " [menu:" + lbl + "] [mg:" + Math.round(menuEl.getBoundingClientRect().left) + "," +
         Math.round(a.top + a.height / 2) + "," + Math.round(pitch) + "]" + mt + md + mgy + (om ? omSubTok() : "");
}
/* #37 [menu2:<labels>] [mg2:<left>] [mgy2:<centres>] [mdis2:] — the OPEN submenu (a sibling
   div.menu, ui/menu.js), same grammar as the root's; [msel:<label>] the keyboard-selected row
   of the deepest open menu (Up/Down/Right/Left are asserted on it). */
function omSubTok() {
  let s = "";
  const sub = menuEl._sub;
  if (sub) {
    const r = OMenu.census.rows(sub);
    const d2 = r.map((d, i) => d.classList.contains("is-disabled") ? i + 1 : 0).filter(Boolean);
    s += " [menu2:" + r.map(OMenu.census.label).join("|") + "] [mg2:" + Math.round(sub.getBoundingClientRect().left) + "]" +
      " [mgy2:" + r.map(d => { const b = d.getBoundingClientRect(); return Math.round(b.top + b.height / 2); }).join("|") + "]" +
      (d2.length ? " [mdis2:" + d2.join("|") + "]" : "");
  }
  const sel = OMenu.deepest(menuEl).querySelector(".menu-item.selected");
  return s + (sel ? " [msel:" + OMenu.census.label(sel).replace(/[|\]]/g, "") + "]" + omHoverTok(sel) : "");
}
/* #37 theme compat: [mhbg:<computed bg of the selected row>|<our fallback, var(--border)>] —
   ui/menu.css paints a hovered/selected row var(--background-modifier-hover, var(--border));
   a theme that defines the stock variable (AnuPpuccin, Tokyo Night) must win over our own token. */
function omHoverTok(sel) {
  const p = document.createElement("div");
  p.style.cssText = "position:fixed;left:-9px;top:-9px;width:1px;height:1px;background-color:var(--border)";
  document.body.appendChild(p);
  const def = getComputedStyle(p).backgroundColor;
  p.remove();
  const q = c => c.replace(/[^0-9.,]/g, "");
  return " [mhbg:" + q(getComputedStyle(sel).backgroundColor) + "|" + q(def) + "]";
}
function closeMenu() { if (menuEl) { if (menuEl.dataset.om) OMenu.closeSub(menuEl); menuEl.remove(); menuEl = null; updateTitle(); } }
/* R22: a context menu is position:fixed — clamp it to the viewport by its
   MEASURED box. The old `innerWidth - 150 / innerHeight - 60` guesses spilled
   whenever the menu was wider/taller than the guess or the window was small.
   placeMenu appends first (so offsetWidth/Height are real), then places;
   clampMenu re-runs it after the menu's contents change (R13.1 pick list). */
function placeMenu(m, x, y) {
  m.style.left = "0px"; m.style.top = "0px";
  document.body.appendChild(m);
  m.dataset.x = x; m.dataset.y = y;
  menuEl = m;
  /* R38: Obsidian's note-tab menu is long, TALLER than
     the 700 px smoke window, so .ctxmenu's overflow:auto scrolls it and the
     bottom rows (Reveal file in navigation, Delete file) sit below the viewport
     until it does. [mgy:] is measured from the live rects, so it stays true —
     but only if the census is REFRESHED when the menu scrolls, which a scroll
     alone does not do. Without this the geometry a driver clicks is the
     geometry from before its own wheel event. */
  m.addEventListener("scroll", () => updateTitle());
  clampMenu(m);
  updateTitle();                  // census [menu:1]
}
function clampMenu(m) {
  m.style.left = Math.max(0, Math.min(+m.dataset.x, innerWidth - m.offsetWidth)) + "px";
  m.style.top = Math.max(0, Math.min(+m.dataset.y, innerHeight - m.offsetHeight)) + "px";
}
document.addEventListener("contextmenu", e => {   // app-like: native menu never
  e.preventDefault();
  if (!(e.target instanceof Element)) return;
  if (e.target.closest(".preview")) { EdMenu.openReading(e); return; }   // #37 C3-4: reading-view link menus + selection Copy
  if (!e.target.closest(".cm-editor")) return;
  if (EdMenu.open(e)) return;                       // #37 C3-3: the core editor menu (ui/edmenu.js), plugin rows appended
  if (PMENU) PMENU.editorMenu(e);                   // plugin-views: workspace "editor-menu" (an editor EdMenu declines)
});
document.addEventListener("mousedown", e => {
  if (menuEl && !(menuEl.dataset.om ? OMenu.owns(menuEl, e.target) : menuEl.contains(e.target))) closeMenu();   // #37: an OMenu submenu is a SIBLING div.menu — a press in it is in the menu
}, true);
// S1 (docs/security-review.md): external links (a.ext from render) NEVER
// navigate the webview. One capture-phase gate for both mousedown (the lp raw
// row opens on mousedown) and click (the default navigation): swallow, then
// hand the href to open_external, which re-checks the scheme in Rust and
// spawns xdg-open. [ext:N] census counts the attempts (headless probe).
let extCount = 0;
for (const ev of ["mousedown", "click"])
  document.addEventListener(ev, e => {
    const a = e.target && e.target.closest && e.target.closest("a.ext");
    if (!a) return;
    e.preventDefault(); e.stopPropagation();
    if (ev !== "click") return;
    extCount++; updateTitle();
    inv("open_external", { url: a.getAttribute("href") }).catch(err => console.warn("open_external:", err));
  }, true);

const DIS_WIN = "Missing subsystem: a second OS window — single-window tauri app, and no backend command creates one";
/* ---------- R38: THE TAB CONTEXT MENU — Obsidian 1.13.7's list, measured ----------
   THE SPEC is docs/requirements.md §36 (R38) + docs/recon-tabmenu/README.md's
   WIRED / NOT WIRED split: 28 rows in 9 groups on an ACTIVE NOTE tab, 11 on a
   graph tab, and three ABSENCE rules (R38.31) — Obsidian's grammar for an
   inapplicable row is that the row is NOT THERE (R38.2: across 12 measured
   menus not one row was greyed), so our disabled treatment is reserved for the
   rows we cannot WIRE, each carrying its missing subsystem in the hover title
   (the rule bmRowMenu already established). Nothing below is from memory: the
   labels, the group boundaries and every effect were measured on the box
   against the reference AppImage, one fresh instance per
   performed row (docs/recon-tabmenu/effects/, shots/eff-*).
   SUPERSEDES the six-item menu (Split right first) and, with it, R12.4's
   "Live preview / Source mode" pair: Obsidian has NO Live preview row, so the ✓
   moves out of the label TEXT into a marker element (#37: the row's .menu-item-icon) and the rendered
   label set equals Obsidian's character for character (R38.10). */
const ICON_PIN = '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6"' +
  ' stroke-linecap="round" stroke-linejoin="round"><path d="M6 2h4l-.6 4.2 2.6 2.4H3.9l2.7-2.4z"/><path d="M8 8.6V14"/></svg>';
/* gh-icons: linked-tab mark — two interlocking rounded links, drawn for this app */
const ICON_LINK = '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6"' +
  ' stroke-linecap="round" stroke-linejoin="round"><path d="M7 9.2a2.6 2.6 0 0 0 3.7 0l2.3-2.3a2.6 2.6 0 0 0-3.7-3.7l-.9.9"/><path d="M9 6.8a2.6 2.6 0 0 0-3.7 0L3 9.1a2.6 2.6 0 0 0 3.7 3.7l.9-.9"/></svg>';
/* gh-icons #20: small monochrome glyphs for icon-only buttons that used to carry a text pictograph.
   class "gi" (style.css) sizes them inline at 12px so the button box does not move. */
const GI_SVG = d => '<svg class="gi" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">' + d + "</svg>";
const ICON_X = GI_SVG('<path d="M4 4l8 8M12 4l-8 8"/>');
const ICON_XCIRC = GI_SVG('<circle cx="8" cy="8" r="6"/><path d="M5.8 5.8l4.4 4.4M10.2 5.8l-4.4 4.4"/>');
const ICON_UP = GI_SVG('<path d="M4 10l4-4 4 4"/>');
const ICON_DOWN = GI_SVG('<path d="M4 6l4 4 4-4"/>');
/* The close verbs, R38.3-R38.6. EVERY one of them goes through the existing
   flush-then-close path (closeTab -> flushSave), and each also flushes ONCE up
   front because the doomed set may contain the tab whose buffer is pending
   while the right-clicked target is a different one — R38.32, the data-loss
   rule, is the reason these are three functions and not three inline loops. */
async function closeOtherTabs(g, i) {      // Close others: the TARGET survives and takes focus (measured: not the active tab)
  await flushSave(g);
  const keep = g.tabs[i];
  for (let j = g.tabs.length - 1; j >= 0; j--) if (g.tabs[j] !== keep) await closeTab(g, j);
  const k = g.tabs.indexOf(keep);
  if (k >= 0 && g.active !== k) { g.active = k; await loadActive(g); }
}
async function closeTabsAfter(g, i) {      // Close tabs after: target + everything to its LEFT kept (5 -> 2 measured)
  await flushSave(g);
  const keep = g.tabs[i];
  for (let j = g.tabs.length - 1; j > i; j--) await closeTab(g, j);
  const k = g.tabs.indexOf(keep);
  // focus: the target if the active tab was one of the doomed ones (Obsidian's
  // survivor rule). A surviving active tab LEFT of the target keeps focus —
  // Obsidian's behaviour in that case is UNMEASURED and is not guessed here.
  if (k >= 0 && g.active < 0) { g.active = k; await loadActive(g); }
}
async function closeAllTabs(g) {           // Close all: a split pane goes with its tabs (#8); the lone root pane survives
  await flushSave(g);
  /* #175: LEFT to right, so the undo stack holds the strip in order and Ctrl+Shift+T
     reopens the rightmost first — stock 1.13.7 (lone pane cfA,cfB,cfC -> Close all ->
     undo x3 = cfC, cfB, cfA, each a real note tab). */
  while (g.tabs.length > 1) await closeTab(g, 0);
  if (!g.tabs.length) return;
  /* #8: in a SPLIT the emptied pane leaves the tree, exactly like the ✕ / Ctrl+W
     close of a last tab (closeTab's R6.5 path). Kept, it was a zero-tab pane with
     no tab and no close glyph — nothing could ever remove it. Only the LONE root
     pane stays: R38.6 was measured on a lone group, and there the group is not
     removed. That case cannot go through closeTab (it would collapse nothing but
     must still tear the tab down), so it keeps the hand teardown below.
     #242: like stock, the group is then the empty "New tab" leaf (emptyLeaf): zero tabs in the
     model, painted and counted as the one empty leaf ([tabs:1] [tord:empty*]), never [tabs:0]. */
  if (groups().length > 1) return closeTab(g, 0, undefined, "closeAll");
  const t = g.tabs[0];
  await act("pane_close", { kind: t.kind || "note", pane_removed: false, groups: groups().length, tabs: 0 }, async () => {
    // R14: undo close tab still works on the last one. #175: through ucPush — a bare
    // name string here had no .name, so Ctrl+Shift+T reopened a tab called "undefined".
    // flushSave above already wrote the buffer, so nothing is at risk (text null).
    if (!t.kind) ucPush(t.name, null, "user-close");
    unlinkTab(g, t, true);
    dropView(t);
    g.tabs.length = 0;
    g.active = -1;
    await loadActive(g);
  });
}
/* graphhdr REQ-5/9..12: the view header's ⋮ "More options" menu. Obsidian builds it
   from the VIEW, not the tab: the tab menu's view rows minus the tab-only ones
   (close group, Pin, Link with tab..., Move to new window). Measured 1.13.7
   (docs/graphhdr/recon.md): markdown = the note rows; global graph = Split
   right, Split down, ---, Copy screenshot, Bookmark...; local graph = the same
   without Bookmark...; empty tab = Split right, Split down. One builder for
   both menus, so a row wired (or disabled with a reason) in one is the same in
   the other. Census: [mt:hdr-<kind>:<label>] names the pane's view. */
function hdrMenu(e, g) { tabMenu(e, g, g.active, true); }
function tabMenu(e, g, i, hdr) {
  e.preventDefault();
  closeMenu();
  // #37 C3-2: the tab menu is the first menu on the stock .menu DOM (ui/menu.js) — same rows,
  // same order, same census ([menu:] [mdis:] [mgy:] [mt:]); only the DOM and the theming change
  const B = OMenu.shell(), m = B.el;
  const tab = i >= 0 ? g.tabs[i] : null;
  // stamp the menu with the tab the hit test actually handed us -> census [mt:kind:label].
  // gg/lg tabs carry no note, so they publish their kind and an empty label. Separators and ':'
  // are stripped so a note named 'a:b]' cannot forge a token.
  m.dataset.mt = (hdr ? "hdr-" : "") + (tab ? (tab.kind || "note") : "empty") + ":" +
    (!tab || tab.kind ? "" : String(tab.name).split("/").pop().replace(/[|\]:]/g, ""));
  const place = () => {                  // a header menu drops from its button (Obsidian), a tab menu at the pointer
    if (!hdr) { placeMenu(m, e.clientX, e.clientY); return; }
    m.dataset.hdr = String(g.id);
    const r = g.morebtn.getBoundingClientRect();
    placeMenu(m, Math.round(r.left), Math.round(r.bottom + 2));
  };
  /* item(label, fn) wires a row; item(label, null, why) renders it DISABLED with
     `why` (the missing subsystem) as the hover title; chk adds the radio marker
     as an ELEMENT so textContent — and therefore [menu:] — stays Obsidian's label. */
  const item = (label, fn, why, chk, warn) =>   // chk: a RADIO row — true puts the check mark after the title (#214: no reserved gutter)
    B.item({ title: label, fn: fn || undefined, why: why == null ? undefined : why, chk, warn });
  const sep = () => B.sep();
  const inPlace = fill => {              // the ctxmenu's ONE submenu seam: rebuild in place (R13.1's pick list)
    B.clear();
    fill();
    clampMenu(m);                        // re-clamp NOW: updateTitle() below must publish [mg:]/[mgy:] of the PLACED list (R22: the new list resizes the menu)
    setTimeout(() => { clampMenu(m); updateTitle(); }, 0);   // late layout (fonts/async rows) re-clamps AND re-publishes
    updateTitle();                       // the menu was rebuilt in place -> refresh [menu:]
  };
  const pick = () => inPlace(() => {     // R13.1/R38.8: every other open tab, in layout order
    let any = false;
    for (const h of groups()) for (const t of h.tabs) {
      if (t === tab) continue;
      any = true;
      item((t.kind === "gg" ? "Graph" : t.name.split("/").pop()), () => { closeMenu(); linkTabs(tab, t); });
    }
    if (!any) item(I18N.m("(no other tabs)"));
  });
  const pickFolder = async () => {       // R38.16: Obsidian opens a modal folder SUGGESTER; ours is the same in-place list
    let fl = [];
    try { fl = await inv("list_folders"); } catch (err) { fl = []; }
    const here = tab.name.includes("/") ? tab.name.slice(0, tab.name.lastIndexOf("/")) : "";
    inPlace(() => {
      if (here) item(I18N.m("(vault root)"), () => { closeMenu(); moveNoteTo(tab.name, ""); });
      for (const f of fl) if (f !== here) item(f, () => { closeMenu(); moveNoteTo(tab.name, f); });
      if (!OMenu.census.rows(m).length) item(I18N.m("(no other folder)"));
    });
  };
  if (hdr && !tab) {                     // graphhdr REQ-11: the empty tab's ⋮ — a split of an empty pane is an empty pane
    item(I18N.m("Split right"), () => { closeMenu(); splitGroup(g, "row", -1); });
    item(I18N.m("Split down"),  () => { closeMenu(); splitGroup(g, "col", -1); });
    place();
    return;
  }
  // ---- group 1, the close group. R38.31: the SET is the absence rule ----
  const n = g.tabs.length, rightmost = i === n - 1;
  if (!hdr) {
  item(I18N.m("Close"), () => { closeMenu(); closeTab(g, i); });                        // WIRED: closeTab — flushes, focus to the NEXT tab (R38.3)
  if (n > 1) {
    item(I18N.m("Close others"), () => { closeMenu(); closeOtherTabs(g, i); });         // WIRED (R38.4)
    if (!rightmost) item(I18N.m("Close tabs after"), () => { closeMenu(); closeTabsAfter(g, i); });   // WIRED, absent when rightmost (R38.5)
    item(I18N.m("Close all"), () => { closeMenu(); closeAllTabs(g); });                 // WIRED (R38.6)
  }
  /* R38.31, the first absence rule: an INACTIVE tab's menu is the close group
     and NOTHING else (M5/M8, 4 rows not 28). Measured twice, and it is why
     every row below may assume the target IS this group's active tab — which is
     what lets Reading view / Find... / Rename... keep taking the group. */
  if (i !== g.active) { placeMenu(m, e.clientX, e.clientY); return; }
  sep();
  }                                      // !hdr: the close group is a TAB verb — Obsidian's ⋮ has none
  const pinRow = () => item(tab.pinned ? "Unpin" : "Pin", () => { closeMenu(); togglePin(g, tab); });   // WIRED (R38.7)
  const linkRow = () => isLinked(g, tab, i)
    ? item(I18N.m("Unlink tab"), () => { closeMenu(); unlinkTab(g, tab); })             // WIRED: R6.8, unchanged — Obsidian's wording in Obsidian's slot
    : item(I18N.m("Link with tab..."), pick);
  if (tab.kind) {
    /* ---- R38.30: a GRAPH tab gets a DIFFERENT menu, assembled from the view
       type — 11 rows with a second tab in the group, 8 alone. It drops every
       row that needs a file behind the tab and adds Copy screenshot. ---- */
    if (!hdr) {
      pinRow(); linkRow();
      sep();
      item(I18N.m("Move to new window"), null, DIS_WIN);
    }
    item(I18N.m("Split right"), () => { closeMenu(); splitGroup(g, "row", i); });
    item(I18N.m("Split down"),  () => { closeMenu(); splitGroup(g, "col", i); });
    sep();
    item(I18N.m("Copy screenshot"), null, "Missing subsystem: canvas-to-clipboard — no programmatic clipboard write exists in this tree (ui/editor.js writes only inside real copy events) and the graph view has no canvas-to-PNG step");
    const pvn = pvNoteName(tab);          // issue-48: a board backed by a note bookmarks that note (STOCK.md S2/S3/S5)
    const cvp = fileTabPath(tab);         // issue #31 (D3): a canvas bookmarks its path, as stock; #140: so does an image / PDF / audio viewer tab
    if (pvn) item(bmCache.includes(pvn) ? "Remove bookmark" : "Bookmark...", () => { closeMenu(); toggleBm(pvn); });
    else if (cvp) item(bmHasPath(cvp) ? "Remove bookmark" : "Bookmark...", () => { closeMenu(); toggleBmPath(cvp); });
    // issue #31 (D1/D2): a graph TAB opens stock's Add bookmark modal ("Untitled Graph"); the ⋮ header keeps its
    // pinned shape (graphhdr REQ-10: global inert row, local no row) — the tab menu carries the verb
    else if ((tab.kind === "gg" || tab.kind === "lg") && !hdr) item(I18N.m("Bookmark..."), () => { closeMenu(); openBmAdd(null, tab); });
    else if (!hdr || tab.kind !== "lg")
      item(I18N.m("Bookmark..."), null, "Not bookmarkable: this view has no file behind it (stock offers no bookmark for it either)");
    place();
    return;
  }
  // ---- group 2 (5 rows) ----
  if (!hdr) { pinRow(); linkRow(); }
  item(I18N.m("Backlinks in document"), null, "Missing subsystem: an in-document backlinks section, appended to the BOTTOM OF THE NOTE PANE; ours is a right-sidebar pane (R27), a different surface");
  // #179: both rows are TOGGLES, as stock 1.13.7: the checked Reading view goes back to editing in the
  // sub-mode it left from (tab.src untouched), the checked Source mode goes back to Live Preview.
  item(I18N.m("Reading view"), () => { closeMenu(); setMode(g, tab.mode === "reading" ? (tab.src ? "source" : "livepreview") : "reading"); }, null, tab.mode === "reading");     // WIRED: setMode (R38.10)
  item(I18N.m("Source mode"),  () => { closeMenu(); setMode(g, tab.mode === "source" ? "livepreview" : "source"); },  null, tab.mode === "source");      // WIRED: setMode — the ✓ is the R12.4 radio, now a marker element
  // ---- group 3 (4 rows) ----
  sep();
  if (!hdr) item(I18N.m("Move to new window"), null, DIS_WIN);
  item(I18N.m("Split right"), () => { closeMenu(); splitGroup(g, "row", i); });         // WIRED: R6.2 — row 11 now, not row 1 (R38.12)
  item(I18N.m("Split down"),  () => { closeMenu(); splitGroup(g, "col", i); });         // WIRED: R6.2 (R38.13)
  item(I18N.m("Open in new window"), null, DIS_WIN + " — and this row COPIES the tab where the one above MOVES it (measured), so the two stay distinct");
  // ---- group 4 (6 rows) ----
  sep();
  item(I18N.m("Rename..."), () => { closeMenu(); focusGroup(g); cmdRename(); });        // WIRED: R24.2/R34 rename + the prompted link update
  item(I18N.m("Move file to..."), pickFolder);                                          // WIRED: moveNoteTo behind the in-place folder list (R38.16)
  item(bmCache.includes(tab.name) ? "Remove bookmark" : "Bookmark...",          // WIRED: toggleBm — Obsidian's wording, our flat-list toggle (R38.17/R20.4)
    () => { closeMenu(); toggleBm(tab.name); });
  item(I18N.m("Merge entire file with..."), null, "Missing subsystem: file merge — no command concatenates one note into another (a suggester with four modifier behaviours)");
  item(I18N.m("Add file property"), async () => { closeMenu(); focusGroup(g); if (tab.mode === "reading") await setMode(g, "lp"); if (window.Props) Props.addCommand(g); });   // WIRED: #119 ui/props.js, the Ctrl+; command
  item(I18N.m("Export to PDF..."), null, "Missing subsystem: a PDF pipeline — no renderer and no page-size/margin model; PDF export is an explicit project non-goal");
  // ---- group 5 (2 rows) ----
  sep();
  item(I18N.m("Find..."),    () => { closeMenu(); fOpen(g); });                         // WIRED: R26 find bar
  item(I18N.m("Replace..."), () => { closeMenu(); fOpenRep(g); });                      // WIRED: R26 replace row
  // ---- group 6 (1 row) ----
  sep();
  item(I18N.m("Copy path"), null, "Missing subsystems: submenu panels in ctxmenu (the parent menu stays OPEN beside a child panel; ours can only rebuild itself in place) and a programmatic clipboard write (the only clipboard access in the tree is inside real copy/paste events, ui/editor.js)");
  // ---- group 7 (2 rows) ----
  sep();
  if (frOn()) item(I18N.m("Open version history"), () => { closeMenu(); FR.open(tab.name + ".md"); });   // WIRED: goal fh098, the File recovery modal for this note (stock A16 ends there; no Sync modal, RESULT.md DEVIATIONS)
  item(I18N.m("Open linked view"), null, "Missing subsystem: submenu panels in ctxmenu — four of its five children already have backends here (R7 local graph, backlinks, outgoing, outline), so this is the highest-value row in this list");
  // ---- group 8 (3 rows) ----
  sep();
  item(I18N.m("Open in default app"), null, "Missing subsystem: a file-path opener — open_external takes a URL, not a vault path");
  item(I18N.m("Show in system explorer"), null, "Missing subsystem: a file-manager handler — no command reveals a path in a file manager");
  item(I18N.m("Reveal file in navigation"), () => { closeMenu(); bmReveal(tab.name); });  // WIRED: bmReveal — the identical verb bmRowMenu wires, publishes [bmrv:] (R38.28)
  // ---- group 9 (1 row) ----
  sep();
  item(I18N.m("Delete file"), () => { closeMenu(); askDelete(tab.name); }, null, undefined, true);   // .is-warning (stock). WIRED: askDelete — Obsidian's row is the link-COUNTING confirmation, not an unlink (R38.29)
  place();   /* R22: viewport-clamped by MEASURED size */
}
async function togglePin(g, tab) {      // R38.7: the flag + the tab-bar glyph; Close stays enabled on a pinned tab (measured)
  tab.pinned = !tab.pinned;
  renderTabs(g);
  updateTitle();                        // census [pin:<names>]
}

/* ---------- view modes (R8.8: livepreview / source / reading per tab) ---------- */
const ICON_BOOK = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M2 3h6a4 4 0 0 1 4 4v14a3 3 0 0 0-3-3H2z"/><path d="M22 3h-6a4 4 0 0 0-4 4v14a3 3 0 0 1 3-3h7z"/></svg>';
const ICON_PEN = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M17 3a2.8 2.8 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5z"/></svg>';
const MODE_ABBR = { livepreview: "lp", source: "src", reading: "read" };
const isLp = m => m === "livepreview" || m === "source";  // R12: both render in g.lp
function caretLC(g) { return Ed.caretLC(g); }   // [line, col] of the caret in the lp view

/* ---------- R35 SCROLL SYNC: the position that survives Ctrl+E is CONTENT ----------
   /workspace/notes/brief-scroll-sync.txt, docs/requirements.md §34 (R35).
   The two views are TWO INDEPENDENT SCROLLERS (g.lp and g.preview) over the
   SAME note at DIFFERENT pixel heights: reading collapses markdown syntax and
   re-flows, measured at 0.868x the edit document on the 320-line fixture, and
   the compaction is NOT uniform along the note (1.00 across plain prose, 0.90
   across headings and lists), so `preview.scrollTop = lp.scrollTop` has no
   correct scale factor — it is 9-20 source lines wrong mid-note (negative
   control N2, docs/scroll-sync-controls/).
   What is preserved instead is the SOURCE LINE at the top of the viewport,
   fractional so a position inside a long block survives too:
     edit side    row i of g.lp IS source line i (Ed.render, one row per line)
     reading side block k of g.preview starts at source line pvLines[k]
                  (block_lines, from the renderer's own parser)
   Both directions map line -> pixels through the destination's OWN geometry,
   so neither view's height is ever assumed from the other's. */
function ssTopOf(cont, kids) {   // -> [index, fraction] of the first child not scrolled off the top
  const ct = cont.getBoundingClientRect().top;
  for (let i = 0; i < kids.length; i++) {
    const r = kids[i].getBoundingClientRect();
    if (r.bottom > ct + 1) {
      const f = r.height > 0 ? Math.min(1, Math.max(0, (ct - r.top) / r.height)) : 0;
      return [i, f];
    }
  }
  return [Math.max(0, kids.length - 1), 0];
}
function ssScrollTo(cont, el, frac) {   // put `frac` into `el` at the top of `cont`, clamped
  const d = el.getBoundingClientRect().top - cont.getBoundingClientRect().top
          + frac * el.getBoundingClientRect().height;
  const max = Math.max(0, cont.scrollHeight - cont.clientHeight);
  cont.scrollTop = Math.min(max, Math.max(0, cont.scrollTop + d));
}
function ssAnchor(g) {   // the (fractional, 0-based) SOURCE LINE at the top of the CURRENT view, or null
  const t = g.active >= 0 ? g.tabs[g.active] : null;
  if (!t || t.kind || g.graphOn) return null;
  if (t.mode === "reading") {
    const ch = g.preview.children, bl = g.pvLines;
    if (!ch.length || !bl || bl.length !== ch.length) return null;   // map out of step: no anchor beats a wrong one
    // reading at its very top (properties + first block in view) = the top of the note, not
    // the first RENDERED block's line (frontmatter has none: lp L2 -> read -> lp landed on L5)
    if (g.preview.scrollTop < 1) return 0;
    const [i, f] = ssTopOf(g.preview, ch);
    const a = bl[i] - 1, b = i + 1 < bl.length ? bl[i + 1] - 1 : a + 1;
    return a + f * Math.max(1, b - a);
  }
  return Ed.topLineNow(g, 1);         // #125: drawn rows after a synchronous CM6 measure
}
function ssRestore(g, line) {   // scroll the CURRENT view so `line` is at the top
  const t = g.active >= 0 ? g.tabs[g.active] : null;
  if (!t || t.kind || line == null || g.graphOn) return;
  if (t.mode === "reading") {
    const ch = g.preview.children, bl = g.pvLines;
    g._ssrD = "ret:" + ch.length + "/" + (bl ? bl.length : "-");   // #125 red-path diag ([ssa:] after the "|")
    if (!ch.length || !bl || bl.length !== ch.length) return;
    // above the first rendered block (frontmatter / properties, line 0) = the top of the note:
    // block 0's start would scroll the properties off and read back as L5 (fm lp->read->lp off 3)
    if (line <= 0 || line < bl[0] - 1) { g.preview.scrollTop = 0; g._ssrD = "top"; return; }
    let i = 0;
    while (i + 1 < bl.length && bl[i + 1] - 1 <= line) i++;
    const a = bl[i] - 1, b = i + 1 < bl.length ? bl[i + 1] - 1 : a + 1;
    ssScrollTo(g.preview, ch[i], Math.min(1, Math.max(0, (line - a) / Math.max(1, b - a))));
    g._ssrD = (Math.round(line * 100) / 100) + ":" + i + ":" + bl[i] + ":" + Math.round(g.preview.scrollTop) + ":" + g.preview.scrollHeight;
    return;
  }
  Ed.scrollToLine(g, line);           // #125/#137: ONE CM6 snapshot effect on cm.scrollDOM (lp<->src and reading->edit)
}
// Reading view has no height map: an <img> that is still decoding when ssRestore
// lands is 0 px tall, and when its bytes arrive it grows (~360 px for the longpos
// fixture's images) and pushes the anchored block down — the view ends up showing
// lines ABOVE the one it restored (longpos 10% lp->read off 35: the first hop of
// the sweep is the one that loads each fixture image cold). So re-land on each
// late image load — only while this switch is the latest one, the tab is still
// in reading view, and the scroller is still where the restore put it (a user
// scroll since then wins), for at most 5 s after the switch.
function ssRelandOnImages(g, tab, line) {
  if (line == null || !g.preview) return;
  const ims = [...g.preview.querySelectorAll("img")].filter(i => !i.complete);
  if (!ims.length) return;
  const seq = g._ssReland = (g._ssReland || 0) + 1, t0 = performance.now();
  let at = g.preview.scrollTop;
  const again = () => {
    if (g._ssReland !== seq || performance.now() - t0 > 5000) return;
    if (g.active < 0 || g.tabs[g.active] !== tab || tab.mode !== "reading") return;
    if (Math.abs(g.preview.scrollTop - at) >= 1) { g._ssReland = 0; return; }   // the user scrolled
    ssRestore(g, line); at = g.preview.scrollTop;
  };
  for (const i of ims) { i.addEventListener("load", again, { once: true }); i.addEventListener("error", again, { once: true }); }
}

/* ---------- R35 PERF: the mode switch against the 100 ms ceiling ----------
   Three numbers, because they fail for different reasons and one of them is
   the only one this feature OWNS:
     [msw:<last>/<max>/<avg>/<n>] command -> FIRST PAINT (rAF -> task, the same
       pattern as Ed.cmEnd/[cm:] and [sfp:], so the numbers are comparable);
     [mswk:<last>/<max>]          the synchronous work before the frame —
       flushSave + the full re-render of the destination view + the restore;
     [mswss:<last>/<max>]         ssAnchor + ssRestore ALONE, i.e. the cost the
       scroll-sync feature ADDED on top of a mode switch that already had to
       re-render. A regression in the anchoring (say an O(n^2) walk over the
       block map) moves this number and nothing else, and it cannot hide behind
       the re-render or behind a stalled compositor frame.
   t0 is taken at the top of setMode — the command, before any DOM work — not
   at the keystroke: Ctrl+E, the view-header icon and the tab-menu radio all
   funnel through here, so one probe covers every way in. */
let mswMs = -1, mswMax = 0, mswN = 0, mswSum = 0, mswW = -1, mswWMax = 0, mswSs = -1, mswSsMax = 0;
const mswR = x => Math.round(x * 100) / 100;
function mswEnd(t0, ss) {
  mswSs = mswR(ss); if (mswSs > mswSsMax) mswSsMax = mswSs;
  mswW = mswR(performance.now() - t0); if (mswW > mswWMax) mswWMax = mswW;
  requestAnimationFrame(() => setTimeout(() => {
    const ms = mswR(performance.now() - t0);
    mswMs = ms; mswN++; mswSum += ms;
    if (ms > mswMax) mswMax = ms;
    if (typeof otel !== "undefined" && otel.span) otel.span("mode_switch", { ss_ms: mswSs }, ms);
    updateTitle();
  }, 0));
}
/* ---------- modeswitch probe (goal/modeswitch, PASSIVE: reads clocks + geometry only) ----------
   [msw:] above starts at setMode; the user feels the switch from the INPUT. This
   probe arms on the input itself (capture-phase Ctrl+E keydown / header-icon
   click, event.timeStamp) and ends at the first frame of a STABLE paint: the
   destination view's scrollHeight/scrollTop/clientHeight/children unchanged for
   two rAF frames in a row (a lazy row wake-up or a late layout shift resets it).
     [msi:<seq>:<dir>:<in>:<total>:<steps>:<top>:<maxgap>]
       dir   e2r | r2e   (edit -> reading / reading -> edit; sub-mode in <in>)
       in    key | clk | cmd (no input armed: palette / menu)
       total input -> stable paint, ms
       steps ev,flush,apply,render,html,blines,wire,lp,ss,layout,paint,settle (ms,
             '~' separated) — where the switch spends its time
       top   ssAnchor of the destination after the switch (scroll oracle)
       maxgap longest frame gap while settling (long-task proxy)
     [pvh:<fnv1a of #preview innerHTML>/<children>] — reading output fingerprint,
       computed AFTER the measurement closes (never inside it).
   Steps are marked with mswpMark(name); a mark outside an armed switch is free. */
const mswp = { arm: null, cur: null, seq: 0, tok: "", pvh: "" };
const mswpTs = e => {   // event.timeStamp is a DOMHighResTimeStamp in WebKit; refuse anything that is not
  const n = performance.now(), t = e && e.timeStamp;
  return typeof t === "number" && t > 0 && t <= n + 1 && n - t < 5000 ? t : n;
};
window.addEventListener("keydown", e => {
  if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && (e.key === "e" || e.key === "E"))
    mswp.arm = { kind: "key", t0: mswpTs(e) };
}, true);
window.addEventListener("click", e => {
  if (e.target && e.target.closest && e.target.closest(".modebtn") && !e.ctrlKey && !e.metaKey)
    mswp.arm = { kind: "clk", t0: mswpTs(e) };
}, true);
function mswpBegin(from, to) {
  const now = performance.now();
  const a = mswp.arm && now - mswp.arm.t0 < 3000 ? mswp.arm : { kind: "cmd", t0: now };
  mswp.arm = null;
  const dir = to === "reading" ? "e2r" : from === "reading" ? "r2e" : "e2e";
  mswp.cur = { kind: a.kind, t0: a.t0, dir: dir + (to === "reading" ? (from === "source" ? "s" : "l") : (to === "source" ? "s" : "l")),
               last: now, st: { ev: now - a.t0 } };
}
function mswpMark(name) {
  const c = mswp.cur; if (!c) return;
  const n = performance.now();
  c.st[name] = (c.st[name] || 0) + (n - c.last); c.last = n;
}
function mswpWatch(g) {   // after setMode's synchronous work: force the layout, then rAF until stable
  const c = mswp.cur; if (!c) return;
  mswp.cur = null;
  const t = g.active >= 0 ? g.tabs[g.active] : null;
  const el = t && t.mode === "reading" ? g.preview : Ed.sc(g);   // #125: the edit view scrolls in cm.scrollDOM
  c.last = performance.now();
  const sig = () => el.scrollHeight + ":" + el.scrollTop + ":" + el.clientHeight + ":" + el.childElementCount;
  let prev = sig(); const tL = performance.now(); c.st.layout = tL - c.last;
  let stable = 0, frames = 0, tCand = 0, tPaint = 0, lastF = tL, maxgap = 0;
  const done = () => {
    const end = tCand, R = x => Math.round(x * 10) / 10, s = c.st;
    s.paint = tPaint - tL; s.settle = end - tPaint;
    const steps = ["ev", "flush", "apply", "render", "html", "blines", "wire", "lp", "ss", "layout", "paint", "settle"]
      .map(k => R(s[k] || 0)).join("~");
    const top = ssAnchor(g);
    mswp.seq++;
    mswp.tok = " [msi:" + mswp.seq + ":" + c.dir + ":" + c.kind + ":" + R(end - c.t0) + ":" + steps + ":" +
               (top == null ? "-" : Math.round(top * 100) / 100) + ":" + R(maxgap) + "]" +
               (c.dir[0] === "e" && mswp.ssa && mswp.ssa !== "-" ? " [ssa:" + mswp.ssa + "]" : "");
    if (t && t.mode === "reading") {   // fingerprint, outside the measured window
      const h = g.preview.innerHTML; let x = 0x811c9dc5;
      for (let i = 0; i < h.length; i++) { x ^= h.charCodeAt(i); x = Math.imul(x, 0x01000193); }
      mswp.pvh = " [pvh:" + (x >>> 0).toString(16) + "/" + g.preview.children.length + "]";
    } else mswp.pvh = "";
    updateTitle();
  };
  const frame = ts => {
    frames++;
    const n = performance.now(); maxgap = Math.max(maxgap, n - lastF); lastF = n;
    setTimeout(() => {               // after this frame's paint (the [msw:] rAF -> task pattern)
      const p = performance.now();
      if (!tPaint) tPaint = p;
      const s = sig();
      if (s === prev) { if (!stable) tCand = p; stable++; }
      else { prev = s; stable = 0; tCand = 0; }
      if (stable >= 2 || frames > 600) { if (!tCand) tCand = p; done(); }
      else requestAnimationFrame(frame);
    }, 0);
  };
  requestAnimationFrame(frame);
}
function mswTok() {
  return mswp.tok + mswp.pvh +
         (mswMs >= 0 ? " [msw:" + mswMs + "/" + mswMax + "/" + mswR(mswSum / mswN) + "/" + mswN + "]" : "") +
         (mswW >= 0 ? " [mswk:" + mswW + "/" + mswWMax + "]" : "") +
         (mswSs >= 0 ? " [mswss:" + mswSs + "/" + mswSsMax + "]" : "");
}

function updateModeBtn(g) {
  const tb = g.active >= 0 ? g.tabs[g.active] : null;
  const m = tb ? tb.mode : "livepreview";
  g.modebtn.innerHTML = m === "reading" ? ICON_PEN : ICON_BOOK;   // R20 (#3)/#16: Obsidian shows pen/book only — TWO states; source vs LP lives in the tab menu radio + its own command
  // graphhdr REQ-6/7/8: Obsidian renders the mode toggle ONLY for a markdown view — a
  // global graph, a local graph and an empty tab have no editing/reading mode.
  g.modebtn.hidden = !tb || !!tb.kind;
  // graphhdr REQ-3: Obsidian's three-line tooltip for the CURRENT mode
  g.modebtn.title = m === "reading"
    ? "Current view: reading\nClick to edit\n" + MODNAME + "+Click to open to the right"
    : "Current view: editing\nClick to read\n" + MODNAME + "+Click to open to the right";
}

function applyMode(g, keep) {  // exactly ONE of lp / preview fills the pane
  if (typeof Ed !== "undefined" && Ed.rvEnd) Ed.rvEnd(g);   // rvtask R3: a mode change closes the reading-view undo step
  const m = g.active >= 0 ? g.tabs[g.active].mode : "livepreview";
  g.editor.style.display = "none";          // R12: the model textarea never shows; source = lp + reveal
  g.lp.style.display = isLp(m) ? "" : "none";
  if (m !== "reading") g.lp.classList.toggle("src", m === "source");   // opt10b: reading keeps the lp sub-mode class — flipping .lp.src restyled + relaid the kept 30k lp both ways
  if (m !== "reading" && typeof Ed !== "undefined" && Ed.lpSrcSync) Ed.lpSrcSync(g);   // #278: source-mode marker decorations follow the flip
  /* plug-top5: plugin code blocks render in lp only. goal mt-fix: not in the lp a reading view keeps laid out either —
     a widget there is a second, stale copy of every dataview/tasks block (rendered before a setting changed, never
     refreshed on a vault change) beside the reading view's live one; it is rebuilt fresh on the way back to edit. */
  const cbk = m === "reading" ? "r" : m === "source" ? "s" : "l";
  // #187: the app's own mermaid widgets live in the same field — rebuild for them too (no plugin hook needed)
  if (g.lp._cbk !== cbk) { g.lp._cbk = cbk; const cm = Ed.cm(g); if (Ed.cbFx && cm && (Ed.cbHook || (Ed.cbMm && Ed.cbMm(cm.state.doc)))) cm.dispatch({ effects: Ed.cbFx.of(null) }); }
  g.preview.style.display = m === "reading" ? "" : "none";
  // modeswitch opt6: the view the edit <-> reading switch LEAVES (setMode passes
  // it as `keep`) stays laid out instead of display:none — hidden, out of flow,
  // at the same width — so the switch back re-shows it without WebKit laying
  // out the whole note again (30k: ~0.9 s each way, the ss / lp steps). Every
  // other applyMode (note open, tab switch) drops any kept view to display:none,
  // and so does a pane width change (vkWatch): a kept view never costs a
  // relayout the old code would not have paid.
  // opt8: while a view is kept, BOTH views sit out of flow over the same box (.content.vk2),
  // so a toggle swaps only which one hides — neither ever changes its containing block
  // (opt6 flipped the shown view absolute -> in flow and the left one back on every toggle:
  // a full relayout of both, ~600 ms of the 30k apply step).
  g.lp.classList.remove("vkeep"); g.preview.classList.remove("vkeep");
  const vk = !!keep && (keep === g.lp || keep === g.preview) && keep.style.display === "none";
  g.content.classList.toggle("vk2", vk);
  if (vk) {
    keep.style.display = ""; keep.classList.add("vkeep");
    // a caret left inside the hidden kept view must not keep typing into it
    const ae = document.activeElement; if (ae && keep.contains(ae) && ae.blur) ae.blur();
    // opt10 hides it off the pane, which (unlike visibility:hidden) leaves it focusable:
    // a Tab / programmatic focus landing inside a kept view is refused the same way
    if (!keep._vkFocus) {
      keep._vkFocus = true;
      keep.addEventListener("focusin", e => { if (keep.classList.contains("vkeep") && e.target.blur) e.target.blur(); });
    }
    vkWatch(g);
  }
  updateModeBtn(g);
}
function vkWatch(g) {   // modeswitch opt6: a pane width change drops the kept view (see applyMode)
  const C = g.content;
  C._vkW = C.clientWidth;
  if (C._vkRO) return;
  C._vkRO = new ResizeObserver(() => {
    if (C.clientWidth === C._vkW) return;
    C._vkW = C.clientWidth;
    for (const el of C.querySelectorAll(":scope > .vkeep")) { el.classList.remove("vkeep"); el.style.display = "none"; }
    C.classList.remove("vk2");
  });
  C._vkRO.observe(C);
}
const vkShown = el => !!el && !!el.offsetParent && !el.classList.contains("vkeep");   // opt6: offsetParent alone counts a kept (hidden) view

async function cmdToggleMode(g) {  // #16: Ctrl+E / the view-header icon = EDIT <-> READING, two states, nothing else
  g = g || fg();
  if (!g || g.active < 0 || g.graphOn) return;
  const tab = g.tabs[g.active];
  if (tab.kind) return;             // graph tabs (lg/gg) have no view mode
  // leaving reading lands in the sub-mode you left from (tab.src is untouched by
  // the reading flag) -> source -> reading -> source, like Obsidian
  await setMode(g, tab.read ? (tab.src ? "source" : "livepreview") : "reading");
}
/* graphhdr REQ-4: Ctrl+Click on the mode toggle. Obsidian 1.13.7 (recon 60/61):
   the original pane is UNCHANGED, a NEW pane opens split to the right showing the
   same note in the OTHER mode, LINKED to the original (R13 link group), and it is
   the active pane. Same sub-mode bit (src) rides along, like a split. */
async function modeOpenRight(g) {
  g = g || fg();
  if (!g || g.active < 0 || g.graphOn) return;
  const tab = g.tabs[g.active];
  if (tab.kind) return;             // no mode toggle on a non-markdown view (REQ-6/7/8)
  await flushSave(g);
  const t = Object.assign(mkTab(tab.name), { src: !!tab.src, read: !tab.read });
  await splitWith(g, "row", t);
  linkTabs(tab, t);
}
async function cmdToggleSource(g) {  // Obsidian "Toggle Live Preview/Source mode": flips the OTHER bit
  g = g || fg();
  if (!g || g.active < 0 || g.graphOn) return;
  const tab = g.tabs[g.active];
  if (tab.kind) return;
  await setMode(g, tab.src ? "livepreview" : "source");   // an editing choice: it also leaves reading view
}
async function setMode(g, mode) {   // R20 (#3): one target mode — tab menu radio / palette / the Ctrl+E edit<->reading toggle
  const tab = g.tabs[g.active];
  const mswT0 = performance.now();               // R35 perf: the command, before any DOM work
  mswpBegin(tab.mode, mode);                     // modeswitch probe (passive)
  // R12.4: caret survives lp<->src. Read ONLY out of an edit mode and only a REAL
  // caret: g.lpActive outlives reading view, and caretLC() falls back to [0,0]
  // when the selection is elsewhere (the palette input) — that [0,0] is the bug.
  // modeswitch: the whole SELECTION survives, not only its caret end. ks = the
  // model range (a <= b); the caret is its moving end (focus, else b) and the
  // other end is the anchor — a backward selection comes back backward.
  const ks = isLp(tab.mode) && g.lpActive ? Ed.sel(g) : null;
  const kc = ks ? (Ed.focusPos(g) || ks.b) : null;
  const keep = kc ? [kc.l, kc.c] : null;
  const ka = ks && !ks.empty ? (kc.l === ks.a.l && kc.c === ks.a.c ? ks.b : ks.a) : null;
  // caretkeep: the caret is remembered PER TAB whenever an edit mode is left, so
  // edit -> reading -> edit lands where it was (it read null on the way back and
  // the caret went to line 0). Per tab: two tabs / split panes never share it.
  if (keep) tab.caret = { n: curOf(g), lc: keep, an: ka ? [ka.l, ka.c] : null };   // keyed to the NOTE: an in-place navigate must not inherit it
  const mswA0 = performance.now();
  Ed.tlDiag = "-";
  const anchor = ssAnchor(g);                    // R35: read the top SOURCE LINE from the OLD view, before anything flips
  mswp.ssa = Ed.tlDiag;                          // #125 red-path diag: capture pre/post the CM6 measure flush
  let mswSsMs = performance.now() - mswA0;
  await flushSave(g);
  mswpMark("flush");
  // modeswitch opt3: leaving an edit mode for reading, remember what the lp rows
  // were built from — the rows stay in g.lp (display:none) while reading shows.
  if (mode === "reading" && isLp(tab.mode) && g.view && g.view.rowSrc)
    g.lp._msk = { n: curOf(g), notes: notesCache, imgs: imgsCache, rows: g.view.rowSrc, len: g.lp.children.length };
  const leave = (mode === "reading") !== (tab.mode === "reading") ? (tab.mode === "reading" ? g.preview : g.lp) : null;   // opt6: the view this switch leaves
  /* title-hdr: the switch publishes the census ONCE, complete (twHold, like twOpen). From
     tab.mode = mode on, lpRender's own updateTitle() ran mid-switch — [mode:lp] from the
     model, the rows still at the scroll ssRestore had not restored yet — and took the frame's
     one synchronous publish, so this function's final updateTitle() trailed to the NEXT
     frame. A reader that saw [mode:lp] read [rvtaskex:] from the half-switched view: empty. */
  twHold++;
  try {
  tab.mode = mode;
  hideAc();
  if (typeof Ed.closeSuggest === "function") Ed.closeSuggest();   // FZ-E30.2: a plugin suggest does not outlive the edit mode
  applyMode(g, leave);
  mswpMark("apply");
  if (tab.mode === "reading") await preview(g, true);
  if (tab.mode === "livepreview" || tab.mode === "source") {   // mode switch: full rebuild
    // caret where it was (this switch, else the tab's remembered one), clamped to
    // the note AS IT IS NOW: an external edit in reading view may have shortened it.
    // Nothing remembered: livepreview = no caret, source = end of note.
    // modeswitch opt3: back from reading onto the SAME rows (same note, same
    // note/image lists the rows resolved links against, nobody re-rendered them
    // since: rowSrc identity) = no full rebuild. Ed.render's patch path still
    // diffs the model against those rows, so an edit made meanwhile is patched.
    // lp vs source is a class on g.lp, not a different row build.
    const mk = g.lp._msk; g.lp._msk = null;
    const reuse = !!mk && mk.n === curOf(g) && mk.notes === notesCache && mk.imgs === imgsCache
      && g.view && g.view.rowSrc === mk.rows && g.lp.children.length === mk.len;
    if (reuse) for (const el of (g.lp._rv || [])) el.classList.remove("rv");   // the patch path forgets the old reveal set
    const full = !reuse;
    const mem = tab.caret && tab.caret.n === curOf(g) ? tab.caret : null;
    const L = Ed.lines(g), want = keep || (mem ? mem.lc : null), wa = keep ? (ka ? [ka.l, ka.c] : null) : (mem ? mem.an : null);
    const clampLC = p => { const l = Math.max(0, Math.min(p[0], L.length - 1)); return [l, Math.max(0, Math.min(p[1], (L[l] || "").length))]; };
    if (want) {
      const [l, c] = clampLC(want);
      await lpRender(g, l, c, full);
      if (wa) {                                  // modeswitch: re-span the selection anchor -> caret
        const [al, ac] = clampLC(wa);
        if (al !== l || ac !== c) { Ed.place(g, al, ac); Ed.extendTo(g, l, c); }
      }
    } else if (tab.mode === "livepreview") { await lpRender(g, -1, 0, full); Ed.home(g, 0, 0); }   // plug-top5: stock reading -> edit (nothing remembered) = caret 0:0, focused; goal mt-fix: no raw row opens
    else await lpRender(g, L.length - 1, L[L.length - 1].length, full);
  }
  mswpMark("lp");
  // R35: the destination is rendered — place the SAME source line at the top of
  // it, through its own geometry. AFTER the caret work above on purpose: source
  // mode's Ed.place() scrolls the caret into view, and the scroll the USER chose
  // outranks the caret they cannot see (the brief's "caret off-screen" case).
  const mswR0 = performance.now();
  g._ssrD = "-";
  ssRestore(g, anchor);
  if (tab.mode === "reading") mswp.ssa = (mswp.ssa || "-") + "|" + g._ssrD;   // #125 red-path diag: where reading landed
  if (tab.mode === "reading") ssRelandOnImages(g, tab, anchor);
  mswSsMs += performance.now() - mswR0;
  mswEnd(mswT0, mswSsMs);
  mswpMark("ss");
  mswpWatch(g);
  fModeSwitched(g);   // R26.21/R26.23: an open find bar re-shapes and re-scans for the new surface
  } finally {
    // unconditional: a held call may have landed in utDue (frame slot taken), not twDue
    if (--twHold === 0) { twDue = false; updateTitleNow(); } else twDue = true;
  }
}

/* ---------- tabs (per group) ---------- */
function renderTabs(g) {
  // issue #142: an open TAB rename editor survives a repaint of its strip — the input is lifted out
  // (moving: its blur is not a commit), the strip is rebuilt, and it is re-hosted in its tab's new label.
  const ren = exRen && exRen.tab && exRen.row.parentNode === g.tabsEl ? exRen : null;
  if (ren) ren.moving = true;
  g.tabsEl.innerHTML = "";
  // R7.3 / R13.2: chain glyph on every linked tab (lg auto-link + manual links)
  g.tabs.forEach((tab, i) => {
    const d = document.createElement("div");
    d.className = "tab workspace-tab-header" + (i === g.active ? " active is-active" : "");   // #59 slice 2: + Obsidian compat
    const ttl = document.createElement("span");
    ttl.className = "t workspace-tab-header-inner-title";
    const chain = isLinked(g, tab, i);
    // R38.7: a PINNED tab carries a pin glyph in FRONT of the label, the way
    // Obsidian paints it (shots/m3-pinned-tabbar.png). It is a marker element, not
    // text, so [tabs:]/[note:] and every label assertion are unchanged.
    if (tab.pinned) { const p = document.createElement("span"); p.className = "pin"; p.innerHTML = ICON_PIN; d.appendChild(p); }
    // gh-icons #18/#20: the linked-tab mark is a monochrome svg marker element in front of the
    // label (like the pin), not a colour emoji in the label text
    if (chain) { const k = document.createElement("span"); k.className = "lk"; k.innerHTML = ICON_LINK; d.appendChild(k); }
    ttl.textContent = tab.name.split("/").pop();
    const x = document.createElement("span");
    x.className = "x workspace-tab-header-inner-close-button";
    // ux-1: inline svg cross — the ✕ glyph tofu'd under webkit2gtk
    x.innerHTML = '<svg viewBox="0 0 10 10"><path d="M1 1l8 8M9 1l-8 8" ' +
      'stroke="currentColor" stroke-width="1.4" stroke-linecap="round" fill="none"/></svg>';
    x.onclick = e => { e.stopPropagation(); closeTab(g, i, "user-close", "close-glyph"); };
    d.append(ttl, x);
    d.onclick = () => { g.swP = switchTab(g, i); };   // issue #142: a click only ACTIVATES; the dblclick awaits this switch
    d.oncontextmenu = e => tabMenu(e, g, i);   // R6.2: split verbs
    d.addEventListener("mousedown", e => tabDragStart(e, g, i));  // ux-5: tab drag
    g.tabsEl.appendChild(d);
    if (ren && ren.tab === tab) {                // re-host the open rename editor in this tab's new label
      ren.label = ttl.textContent; ttl.textContent = ""; ttl.appendChild(ren.inp);
      d.classList.add("renaming"); ren.row = d; ren.tn = ttl;
    }
  });
  if (emptyLeaf(g)) {                            // #242: the empty leaf's own tab header, stock "New tab" + close glyph
    const d = document.createElement("div");
    d.className = "tab workspace-tab-header active is-active etab";
    const ttl = document.createElement("span");
    ttl.className = "t workspace-tab-header-inner-title";
    ttl.textContent = I18N.m("New tab");
    const x = document.createElement("span");
    x.className = "x workspace-tab-header-inner-close-button";
    x.innerHTML = '<svg viewBox="0 0 10 10"><path d="M1 1l8 8M9 1l-8 8" ' +
      'stroke="currentColor" stroke-width="1.4" stroke-linecap="round" fill="none"/></svg>';
    x.onclick = e => { e.stopPropagation(); closeEmptyLeaf(g, "close-glyph"); };
    d.append(ttl, x);
    d.onclick = () => focusGroup(g);
    g.tabsEl.appendChild(d);
  }
  if (ren) {
    if (exRen === ren && ren.inp.isConnected) {
      const a = ren.inp.selectionStart, b = ren.inp.selectionEnd;
      ren.inp.focus(); try { ren.inp.setSelectionRange(a, b); } catch (_) {}
      ren.moving = false;
    } else if (exRen === ren) { ren.moving = false; exRen = null; if (noticeSrc === "exren") say("", "exren"); }   // its tab is gone from this strip: nothing moved on disk
  }
  updateModeBtn(g);
  updateTitle();                    // keep [tabs:] census fresh on tab changes
}

/* issue #142 (operator 2026-11-16) — DOUBLE CLICK A TAB = INLINE RENAME IN THE TAB. A single click only
   activates (switchTab). The editor is the explorer row editor of #101/#105 (exRenStart, hosted in the tab's
   label): Return and blur commit, Escape reverts, an illegal or taken name raises the notice and Return keeps
   the editor open. A note tab commits through renameThenAsk -> applyRename (tabs, history, MRU, bookmarks and
   links follow; the Update links question); a canvas tab through cvRetarget; a plugin view backed by a vault
   note (issue #239: an Excalidraw board) as that note. Every other view kind (graph, pdf, audio, a plugin view
   with no note behind it) has no rename path, so its double click does nothing.
   [tabren:<vault path>|sel=<selected text>] is published while the editor is open. */
async function tabRenStart(g, tab) {
  if (g.swP) { try { await g.swP; } catch (_) {} }   // the dblclick's first click may still be switching to this tab
  const i = g.tabs.indexOf(tab);
  if (i < 0) return false;
  let kind = null, path = null;
  if (!tab.kind && tab.name) { kind = "note"; path = tab.name; }
  else { const cp = cvTabPath(tab); if (cp) { kind = "canvas"; path = cp; } }
  // issue #239: a plugin view backed by a vault note (an Excalidraw board is its Drawing.excalidraw.md) renames as
  // that note; the name keeps its inner suffix and only the stem is selected (Drawing|.excalidraw)
  let pv = false;
  if (!kind) { const pn = pvNoteName(tab); if (pn) { kind = "note"; path = pn; pv = true; } }
  if (!kind) return false;
  const d = g.tabsEl.children[i], tn = d && d.querySelector(".t");
  if (!tn) return false;
  return exRenStart(kind, path, { row: d, tn, tab, stem: pv });
}
function tabDblClick(e, g) {
  if (e.button !== 0) return;
  const d = e.target.closest && e.target.closest(".tab");
  if (!d || d.parentNode !== g.tabsEl || e.target.closest(".x") || e.target.closest(".exren")) return;
  const tab = g.tabs[[...g.tabsEl.children].indexOf(d)];
  if (!tab) return;
  e.preventDefault(); e.stopPropagation();
  tabRenStart(g, tab);
}

/* ux-5 (R6.7): tab drag — ghost chip follows the cursor past a 6px threshold.
   Drop targets, resolved per mousemove against every pane:
     - another group's tab strip (cursor inside that pane, above the strip's
       bottom edge)            -> tab MOVES there (appended, becomes active)
     - the right EDGE zone of any pane (last 40px, below the strip)
                               -> new row-split carrying the tab (splitWith)
     - the BOTTOM zone of any pane (last 40px; #17, help.obsidian.md/tabs
       "split a tab group by dragging a tab to the bottom")
                               -> new col-split BELOW, carrying the tab.
       In the corner both apply: the nearer edge wins.
   Source group emptied by the move collapses (same rule as closeTab).
   tab-bookmark: the BOOKMARKS PANE (#bmlist, while it is showing) is one more
   target. Over it the tab speaks bmdrag's vocabulary through the SAME code
   (bmZones/bmDecide/bmFbPaint): gap@<parent>.<pos> line, grp@<ix> row fill =
   prepend into the group, pane background = end of the top level. The release
   is ONE bm_add_at (a new FILE bookmark at exactly that slot; a graph / canvas / board tab:
   ONE bm_add_view_at with tabBmItem's item, issue #31); the tab is not
   moved, closed or reloaded. Census [tabbm:<tok>], published only on change.
   Refused, with the reason on the chip and a say() line on release, and NO
   backend call (bookmarks.json keeps its bytes):
     no:dup    the note is already bookmarked — a drag adds no second row
               (unlike bmactive F3, whose menu path duplicates on purpose)
     (issue #31: a canvas or a board already bookmarked is no:dup too; a graph never is)
     no:view   a fileless view (an unknown plugin view) has nothing to bookmark
               (issue #140: an image / PDF / audio viewer tab is NOT fileless — it bookmarks its path, fileTabPath)
   A plugin view backed by a note (an Excalidraw board, issue-48) bookmarks THAT note. */
const TAB_EDGE = 40;
let tabBmTok = "";                           // tab-bookmark: the live [tabbm:] decision ("" = not over the pane)
/* issue-48: the note name a tab bookmarks as: a note tab = its name; a plugin view backed by a
   vault .md (an Excalidraw board) = that note's path (pvNoteName, the name the menus write); else null */
function tabBmName(tab) {
  if (!tab) return null;
  return tab.kind ? pvNoteName(tab) : (tab.name || null);
}
function tabBmWhy(tab) {                     // -> null (bookmarkable) or {code, msg}
  if (!tab) return { code: "view", msg: "nothing to bookmark" };
  const cvp = fileTabPath(tab), pvn = pvNoteName(tab);   // issue #31: canvas / graph / board tabs are views with an item; #140: so is an image / PDF / audio viewer tab (by its path)
  if (cvp) return bmHasPath(cvp) ? { code: "dup", msg: "\"" + cvp.split("/").pop() + "\" is already bookmarked" } : null;
  if (tab.kind === "gg" || tab.kind === "lg") return null;   // a graph item is never a duplicate (bm_add_view_at)
  if (pvn) return bmCache.includes(pvn) ? { code: "dup", msg: "\"" + pvn.split("/").pop() + "\" is already bookmarked" } : null;
  if (tab.kind || !tab.name) return { code: "view", msg: "Only a note tab can be bookmarked by drag" };
  if (bmCache.includes(tab.name)) return { code: "dup", msg: "\"" + tab.name.split("/").pop() + "\" is already bookmarked" };
  return null;
}
function tabDragStart(e, g, i) {
  if (e.button !== 0 || e.target.closest(".x")) return;
  const sx = e.clientX, sy = e.clientY;
  let ghost = null, target = null, hl = null, zones = null, raf = 0, last = null, rsR = null;
  let bmZ = null, bmFb = { line: null, hl: null }, bmWhy = null, bmTab = null, label = "";   // tab-bookmark
  const clearHl = () => {
    if (hl) { hl.classList.remove("drop-strip", "drop-edge", "drop-bottom"); hl = null; }
  };
  const sameT = (a, b) => (a ? a.kind + (a.g ? a.g.id : bmDecTok(a.d)) : "") === (b ? b.kind + (b.g ? b.g.id : bmDecTok(b.d)) : "");
  const step = () => {                       // R20: one span per FRAME; rects cached at drag start, classes only on target change
    raf = 0;
    const ev = last, mT0 = performance.now();
    if (!ghost) {
      if (Math.abs(ev.clientX - sx) + Math.abs(ev.clientY - sy) < 6) return;
      ghost = document.createElement("div");
      ghost.id = "tabghost";
      label = g.tabs[i] ? g.tabs[i].name.split("/").pop() : "";
      ghost.textContent = label;
      document.body.appendChild(ghost);
      zones = groups().map(h => ({ g: h, pr: h.pane.getBoundingClientRect(), tb: h.tabsEl.getBoundingClientRect().bottom }));
      // tab-bookmark: the bookmarks pane is a target only while it is SHOWING
      // (sidebar open, Bookmarks the active side pane, #bmlist laid out)
      const bl = $("bmlist");
      bmZ = sidePane === "bm" && bl && bl.getClientRects().length ? bmZones(-1, -1) : null;
      bmTab = g.tabs[i];
      bmWhy = tabBmWhy(bmTab);
      // R20.3 (operator 2026-09-30, wsrestore): the right sidebar is content panes ONLY.
      // No tab is ever accepted there — a drop over #rside (its strip included) is
      // refused, the tab stays where it was. Explicit, not an accident of zones[].
      const rs = $("rside");
      rsR = rs && !rs.hidden ? rs.getBoundingClientRect() : null;
    }
    ghost.style.transform = "translate3d(" + (ev.clientX + 10) + "px," + (ev.clientY + 12) + "px,0)";
    let nt = null;
    // tab-bookmark: over the bookmarks pane the decision is bmdrag's (bmDecide),
    // or a refusal named on the chip; the pane groups below are not consulted
    const overBm = !!bmZ && bmInPane(bmZ, ev.clientX, ev.clientY);
    let btok = "";
    if (overBm) {
      const d = bmWhy ? null : bmDecide(bmZ, ev.clientX, ev.clientY, -1);
      btok = bmWhy ? "no:" + bmWhy.code : d ? bmDecTok(d) : "none";
      if (d) nt = { kind: "bm", d };
    }
    if (btok !== tabBmTok) {                 // ONLY on a decision change — never per frame
      bmFbClear(bmFb);
      if (nt) bmFb = bmFbPaint(bmZ, nt.d);
      tabBmTok = btok;
      ghost.textContent = label + (!btok ? "" : bmWhy ? " — " + bmWhy.msg : " -> " + btok);
      updateTitle();
    }
    const overSide = rsR && ev.clientX >= rsR.left && ev.clientX <= rsR.right &&
                     ev.clientY >= rsR.top && ev.clientY <= rsR.bottom;
    for (const z of overSide || overBm ? [] : zones) {
      const pr = z.pr;
      if (ev.clientX < pr.left || ev.clientX > pr.right ||
          ev.clientY < pr.top || ev.clientY > pr.bottom) continue;
      if (ev.clientY <= z.tb) {
        if (z.g !== g) nt = { kind: "strip", g: z.g };   // own strip: reorder unsupported, no-op
      } else {
        const dr = pr.right - ev.clientX, db = pr.bottom - ev.clientY;
        if (dr < TAB_EDGE && dr <= db) nt = { kind: "edge", g: z.g };
        else if (db < TAB_EDGE) nt = { kind: "bottom", g: z.g };
      }
      break;
    }
    if (!sameT(nt, target)) {
      clearHl();
      if (nt && nt.g) { hl = nt.kind === "strip" ? nt.g.tabsEl : nt.g.pane; hl.classList.add("drop-" + nt.kind); }
    }
    target = nt;
    otel.span("tab_drag_move", { groups: zones.length, target: target ? target.kind : "" }, performance.now() - mT0);
  };
  // A tab drag is OUR gesture, never a text selection: WebKit otherwise extends a
  // selection from the press across whatever the pointer crosses, and a drop that
  // moves nothing (refused over #rside, or nowhere) leaves it behind — the NEXT
  // press on a tab then starts a native selection DnD that swallows every
  // mousemove (measured on the box, rside drag positive control, 2026-09-30).
  const noSel = ev => ev.preventDefault();
  window.addEventListener("selectstart", noSel, true);
  const move = ev => { last = ev; if (!raf) raf = requestAnimationFrame(step); };
  const up = async () => {
    window.removeEventListener("mousemove", move);
    window.removeEventListener("mouseup", up);
    window.removeEventListener("selectstart", noSel, true);
    if (raf) { cancelAnimationFrame(raf); raf = 0; if (last) step(); }
    const t = target;
    const refused = ghost && tabBmTok.startsWith("no:") ? bmWhy : null;   // tab-bookmark: released on a refusal
    if (ghost) ghost.remove();
    clearHl();
    bmFbClear(bmFb);
    if (tabBmTok) { tabBmTok = ""; updateTitle(); }
    if (ghost) { const s = getSelection(); if (s && !s.isCollapsed) s.removeAllRanges(); }
    if (refused) { say(refused.msg, "tabbm"); return; }   // NO backend call: bookmarks.json keeps its bytes
    if (!ghost || !t) return;                // plain click, or dropped nowhere
    if (t.kind === "bm") {                   // tab-bookmark: ONE write; the tab stays where it is
      await act("tab_bm", { grp: t.d.grp != null ? 1 : 0 }, () =>
        bmTab.kind ? tabBmItem(bmTab).then(item => bmApply("bm_add_view_at", { parent: t.d.parent, pos: t.d.pos, item }))   // issue #31
                   : bmApply("bm_add_at", { parent: t.d.parent, pos: t.d.pos, name: tabBmName(bmTab) }));
      return;
    }
    await act("tab_drop", { kind: t.kind, groups: groups().length }, async () => {   // R20: pane/tab nodes MOVE, no layout rebuild
    await flushSave(g);
    const tab = g.tabs.splice(i, 1)[0];
    if (!tab) return;
    if (g.active >= g.tabs.length) g.active = g.tabs.length - 1;
    else if (i < g.active) g.active--;
    if (t.kind === "strip") {
      t.g.tabs.push(tab);
      t.g.active = t.g.tabs.length - 1;
      if (!g.tabs.length && groups().length > 1) await collapseGroup(g, "tabdrag-strip");
      else { await loadActive(g); renderTabs(g); }
      focusGroup(t.g);
      await loadActive(t.g);
      renderTabs(t.g);
    } else {                                 // edge/bottom: split, then collapse an
      await splitWith(t.g, t.kind === "bottom" ? "col" : "row", tab);  // emptied source (lone-tab drag to
      if (!g.tabs.length) await collapseGroup(g, "tabdrag-edge");  // own edge nets a plain move)
      else { await loadActive(g); renderTabs(g); }
    }
    });
  };
  window.addEventListener("mousemove", move);
  window.addEventListener("mouseup", up);
}

/* issue #40: a NOTE dragged out of the FILE EXPLORER or the BOOKMARKS pane lands on a
   pane exactly where a dragged TAB lands (tabDragStart's zones, TAB_EDGE): over a
   pane's tab strip -> the note opens as a NEW tab in that pane (openNewTab: right of
   its active tab, focused); the right edge -> a new split right of that pane; the
   bottom edge -> a new split below it. Elsewhere (the pane body, #rside, the
   sidebars) is no target and the release opens nothing. Rects are cached once at
   drag start (R20). Census [ndrop:<strip|edge|bottom>@<pane ix>] while a decision
   is live, published only on a decision change. */
let nDropTok = "";
function nDropZones() {
  const rs = $("rside");
  return {
    panes: groups().map((h, ix) => ({ g: h, ix, pr: h.pane.getBoundingClientRect(), tb: h.tabsEl.getBoundingClientRect().bottom })),
    rs: rs && !rs.hidden ? rs.getBoundingClientRect() : null,
  };
}
function nDropDecide(z, x, y) {            // -> {kind, g, ix} or null
  if (!z) return null;
  if (z.rs && x >= z.rs.left && x <= z.rs.right && y >= z.rs.top && y <= z.rs.bottom) return null;
  for (const p of z.panes) {
    const pr = p.pr;
    if (x < pr.left || x > pr.right || y < pr.top || y > pr.bottom) continue;
    if (y <= p.tb) return { kind: "strip", g: p.g, ix: p.ix };
    const dr = pr.right - x, db = pr.bottom - y;
    if (dr < TAB_EDGE && dr <= db) return { kind: "edge", g: p.g, ix: p.ix };
    if (db < TAB_EDGE) return { kind: "bottom", g: p.g, ix: p.ix };
    return null;
  }
  return null;
}
const nDropName = nd => nd.kind === "strip" ? "new tab" : nd.kind === "edge" ? "split right" : "split down";
function nDropShow(prev, nd) {             // -> nd; repaints the target outline and [ndrop:] only on a change
  const key = d => d ? d.kind + "@" + d.ix : "";
  if (key(prev) === key(nd)) return prev;
  if (prev) (prev.kind === "strip" ? prev.g.tabsEl : prev.g.pane).classList.remove("drop-" + prev.kind);
  if (nd) (nd.kind === "strip" ? nd.g.tabsEl : nd.g.pane).classList.add("drop-" + nd.kind);
  nDropTok = key(nd);
  updateTitle();
  return nd;
}
async function nDropOpen(nd, name) {       // the release: a new tab in that pane, or a split carrying the note
  await act("note_drop", { kind: nd.kind, groups: groups().length }, async () => {
    if (nd.kind === "strip") { focusGroup(nd.g); await openNewTab(name, nd.g); }
    else await splitWith(nd.g, nd.kind === "bottom" ? "col" : "row", mkTab(name));
  });
}

/* #20 (R32): the big title a note shows is its FILENAME, rendered — never
   bytes in the file (Obsidian calls it the inline title; a new note is zero
   bytes). It is published as data-title on the two SCROLLERS and drawn by a
   ::before in ui/style.css, deliberately NOT as a DOM child: ui/editor.js
   indexes model rows positionally (g.lp.children[l], editor.js:491), so a
   prepended element would shift every line index by one and break the caret.
   Inside the scroller = it scrolls with the content, like Obsidian, and adds no
   scroll container (R22.2's allowlist is unchanged). No name -> attribute
   REMOVED, so an empty pane keeps its y-origin. */
const titleOf = name => (name ? name.split("/").pop().replace(/\.md$/i, "") : "");
function setInlineTitle(v, name) {
  const t = titleOf(name);
  for (const el of [v.lp, v.preview]) {
    if (!el) continue;
    if (t) el.dataset.title = t; else delete el.dataset.title;
    const sc = Ed.scOf(el);            // #125: the CM6 scroller draws the edit view's ::before (style.css .lp.cmown)
    if (sc !== el) { if (t) sc.dataset.title = t; else delete sc.dataset.title; }
  }
}

/* R34.15 — THE CARET PROBLEM, SOLVED OUTSIDE THE ROW LIST.
   R34 makes the inline title a rename surface (reversing half of R32.5), and
   the hard part is not the rename: it is that ui/editor.js addresses model
   rows POSITIONALLY (`rowAt(g,l) = g.lp.children[l]`, editor.js:491). Anything
   editable placed INSIDE the scroller — prepended, appended, or absolutely
   positioned — becomes a member of `g.lp.children` and either shifts every
   line index by one or lengthens a list that `Ed.pos`/`Ed.paint`/`lpRender`
   read as "one child per source line". R15's measured offsets and phase
   `typo`'s SKIP=1 sit on top of that.
   So the caret surface is a SIBLING of the scroller, in `.content` (which is
   position:relative), positioned over the ::before's measured box; the
   ::before itself stays in place and merely goes `visibility: hidden`
   (ui/style.css .lp.titling::before), so the LAYOUT is untouched — the title
   box still reserves its 44px and row 0 does not move.
   Consequence, and it is the point: `g.lp.children` is IDENTICAL whether the
   title is being edited or not. updateTitle publishes [te:<text>/<rows>] so a
   smoke phase can assert that number instead of trusting this comment. */
let titling = null;          // {g, host, wrap, el, name, orig} while the title is being edited
const titleEditing = () => !!titling;

/* ---------- R34.18 TYPE PROBE (test-only, OPENSIDIAN_TYPEPROBE=1) ------------
   The operator's report was "renaming the h1 changes the font-size/decoration",
   and ui/style.css answered it with a COMMENT ("repeats the ::before's type
   declarations verbatim"). A comment is what produced the bug. So the two
   surfaces are made MEASURABLE instead: this probe reads getComputedStyle off
   the LIVE DOM — the ::before that draws the rendered title, and the .titleedit
   that replaces it — and publishes both in the census, so a phase compares the
   two surfaces to EACH OTHER and never to a pixel literal.
   Everything here is inert unless the backend hook says the env var is set:
   no pre-existing phase sees a changed census, and a shipped build has no
   perturbation chords. */
let typeProbe = false;
inv("type_probe").then(v => { typeProbe = !!v; if (typeProbe) tpInstall(); }).catch(() => {});
/* ---------- themecsp RIG APPLICATOR (test-only, OPENSIDIAN_SMOKE_CSS=<path>) ---
   NOT a CSS loader. The threat model is attacker-controlled CSS living in the
   document; the CHEAPEST injector for that is an inline <style> (style-src
   'unsafe-inline' lets the style EXIST — what the egress proof falsifies is that
   anything inside it can REACH the network). The backend hook returns the file
   only when the operator set the env var; a shipped build never sets it and no
   product feature calls smoke_css. Once injected we republish the census so the
   [thmpx:] computed-style probe reflects whatever rule just won the cascade. */
let smokeCssOn = false;
inv("smoke_css").then(css => {
  if (typeof css === "string" && css.length) {
    const s = document.createElement("style");
    s.id = "opensidian-smoke-css";
    s.textContent = css;                 // inline: allowed to exist, must not egress
    (document.head || document.documentElement).appendChild(s);
    smokeCssOn = true;
    try { updateTitle(); } catch (_) {}  // census now carries [thmpx:]
  }
}).catch(() => {});
let tpPerturb = "";          // the negative control's forced font-size on .titleedit ("" = none)
const tpHash = s => {        // FNV-1a/32 — font stacks are 250+ chars; the census compares
  let h = 2166136261;        // the HASH and prints the head, so "same family" is a measurement
  for (let i = 0; i < s.length; i++) { h ^= s.charCodeAt(i); h = Math.imul(h, 16777619); }
  return (h >>> 0).toString(16).padStart(8, "0");
};
const tpFam = s => s.split(",")[0].replace(/["']/g, "").trim().slice(0, 16).replace(/[[\]|/~ ]/g, "_");
const tpType = cs => [cs.fontSize, cs.fontWeight, cs.letterSpacing, cs.lineHeight,
                      cs.color.replace(/\s+/g, ""), tpHash(cs.fontFamily), tpFam(cs.fontFamily)].join("/");
/* the scroller's child list as a STRING, so R34.15 is proved byte-for-byte
   instead of by a count: one "<tag>.<class>" per child, plus the length. A
   caret surface that became a row changes this token; a count alone would not
   notice a swap. Published whenever a live-preview scroller exists, so the
   phase can read it with the editor CLOSED and OPEN and diff the two.
   CodeMirror's cm-focused is FOCUS state, not structure, and CM applies it 10 ms
   after the focus/blur event: an editor focused by the open path (quick
   switcher) published a closed signature without it and an open one with it.
   Dropped, so the token answers only "did the row list change". */
const tpKids = lp => {
  if (!lp) return "-";
  const sig = [...lp.children].map(c => c.tagName.toLowerCase() + "." +
                ((c.className || "").toString().split(" ").filter(k => k && k !== "cm-focused").join(" ") || "-").replace(/[[\]|/~ ]/g, "_")).join(",");
  return lp.children.length + ":" + tpHash(sig) + ":" + sig.slice(0, 90);
};
function tpInstall() {       // the three chords, capture-phase so a focused contenteditable cannot eat them
  window.addEventListener("keydown", e => {
    if (!(e.ctrlKey && e.altKey && e.shiftKey)) return;
    if (e.key === "1" || e.code === "Digit1") {          // PERTURB the caret surface's type
      tpPerturb = "31px";
      if (titling) titling.el.style.fontSize = tpPerturb;
    } else if (e.key === "2" || e.code === "Digit2") {   // RESTORE it
      tpPerturb = "";
      if (titling) titling.el.style.fontSize = "";
    } else if (e.key === "3" || e.code === "Digit3") {   // move --font-text-size off its default
      const r = document.documentElement;
      r.style.setProperty("--font-text-size", r.style.getPropertyValue("--font-text-size") ? "" : "22px");
    } else return;
    e.preventDefault(); e.stopPropagation();
    updateTitle();
  }, true);
}

/* The ::before's box in CLIENT coordinates (a pseudo-element has no node, so it
   cannot be measured with getBoundingClientRect — it is derived instead):
   top    = the scroller's content-box top, minus how far it has scrolled;
   height = the distance to row 0, less the ::before's own margin-bottom;
   width  = the content box (the text column inside it is re-centred by CSS,
            exactly as `.lp > *` and the ::before itself are). */
function titleBox(host) {
  if (!host || !host.dataset.title) return null;
  const cs = getComputedStyle(host), pre = getComputedStyle(host, "::before");
  const r = host.getBoundingClientRect();
  const padT = parseFloat(cs.paddingTop) || 0;
  const padL = parseFloat(cs.paddingLeft) || 0, padR = parseFloat(cs.paddingRight) || 0;
  const top = r.top + padT - host.scrollTop;
  const first = host.firstElementChild;
  const mb = parseFloat(pre.marginBottom) || 0;
  const h = first ? first.getBoundingClientRect().top - top - mb
                  : (parseFloat(pre.height) || parseFloat(pre.lineHeight) || 0);
  return { top, left: r.left + padL, width: Math.max(0, host.clientWidth - padL - padR), height: h };
}
const titleHit = (host, x, y) => {          // is this click on the title's own band?
  const b = titleBox(host);
  return !!b && b.height > 0 && y >= b.top && y < b.top + b.height && x >= b.left && x < b.left + b.width;
};

function openTitleEdit(g, host, x, y) {
  if (titling) closeTitleEdit();
  const name = curOf(g);
  const b = name ? titleBox(host) : null;
  if (!b || b.height <= 0) return false;
  const wrap = document.createElement("div");
  wrap.className = "titlewrap";
  if ((host.closest(".lp, .preview") || host).classList.contains("is-readable-line-width")) wrap.classList.add("is-readable-line-width");   // #125: host may be the CM6 scroller inside .lp. minimalmargin: same bounded column as the ::before it replaces
  const el = document.createElement("div");
  el.className = "titleedit";
  el.contentEditable = "plaintext-only";     // one line of text, no markup, no paste-in HTML
  el.spellcheck = false;
  if (tpPerturb) el.style.fontSize = tpPerturb;   // R34.18 negative control, armed before this open
  el.textContent = titleOf(name);
  wrap.appendChild(el);
  wrap.style.top = (b.top - g.content.getBoundingClientRect().top) + "px";
  wrap.style.left = (b.left - g.content.getBoundingClientRect().left) + "px";
  wrap.style.width = b.width + "px";
  host.classList.add("titling");             // hide the INK, keep the BOX
  g.content.appendChild(wrap);               // sibling of the scroller — never g.lp.children
  titling = { g, host, wrap, el, name, orig: titleOf(name) };
  el.focus();
  const rng = typeof x === "number" && document.caretRangeFromPoint ? document.caretRangeFromPoint(x, y) : null;
  const sel = window.getSelection();
  if (sel) {
    const r = rng && el.contains(rng.startContainer) ? rng : document.createRange();
    if (!(rng && el.contains(rng.startContainer))) r.selectNodeContents(el), r.collapse(false);
    sel.removeAllRanges(); sel.addRange(r);
  }
  el.addEventListener("keydown", onTitleKey);
  el.addEventListener("input", onTitleInput);   // R34.12/R34.13: refuse WHILE typing, as Obsidian does
  el.addEventListener("blur", onTitleBlur);   // #159: leaving the title COMMITS (stock 1.13.7); only Escape reverts
  host.addEventListener("scroll", onTitleScroll);
  updateTitle();
  return true;
}

/* Scrolling the note away from under an absolutely-positioned overlay would
   paint a title over the tab row (.content does not clip). Editing a filename
   while scrolling the body is not an interaction anyone performs, so a scroll
   REVERTS — which loses nothing, because a revert never renames. */
function onTitleScroll() { closeTitleEdit(); }

function closeTitleEdit() {
  if (!titling) return;
  const t = titling;
  titling = null;                            // first: el.remove() fires blur, which re-enters
  t.host.removeEventListener("scroll", onTitleScroll);
  t.wrap.remove();
  t.host.classList.remove("titling");
  if ((t.host === t.g.lp || t.host === Ed.sc(t.g)) && t.g.lp.isConnected) t.g.lp.focus({ preventScroll: true });
  updateTitle();
}

function onTitleKey(e) {
  if (e.key === "Escape") {                  // R34.10: Escape REVERTS, measured past blur
    e.preventDefault(); e.stopPropagation();
    closeTitleEdit();
    return;
  }
  if (e.key === "Enter") {
    e.preventDefault(); e.stopPropagation();
    commitTitleEdit();
    return;
  }
  e.stopPropagation();                       // a filename contains characters the R14 keymap binds
}

/* #159: stock 1.13.7 COMMITS the inline title when it loses focus (a click into the body renamed
   "Blur.md" -> "Blur X.md", twice); only Escape reverts. closeTitleEdit() clears `titling` before
   el.remove(), so the blur that removal fires (Escape / Enter / scroll / reopen) lands here as a no-op.
   A refused name (illegal characters, taken) cannot keep a box open that no longer has the focus:
   the notice titleCheck() raised stays up and the edit reverts. */
function onTitleBlur() {
  if (!titling) return;
  if (!titleCheck()) { closeTitleEdit(); return; }
  commitTitleEdit();
}

/* R34.1 — ENTER RENAMES THE FILE. The order is Obsidian's, measured, and it is
   not negotiable: the file moves FIRST (move_note), the links are still stale
   at that instant (R34.2), and only THEN is the question asked. The refusals
   come before any of it and produce a visible notice instead of a rename.

   Every branch here is a measurement:
     empty title      -> revert, no rename            (R34.14, E8/E9)
     unchanged title  -> nothing at all
     illegal chars    -> notice, BOX STAYS OPEN       (R34.13, E6/E7) — and a
                         "/" is a rejected character, never a move into a folder
     existing name    -> notice, BOX STAYS OPEN       (R34.12, E4/E5)
     otherwise        -> move now, ask after          (R34.1/R34.2)
   The UI's collision check is a COURTESY (Obsidian shows its notice before Enter);
   the one that counts is create_new/O_EXCL in move_note_in, and a move_note
   error is surfaced, never swallowed.

   NOTE NAMES CARRY NO EXTENSION. Every name on the IPC surface and in
   notesCache is vault-relative and `.md`-less ("sub/Nested"); the extension is
   appended at the filesystem boundary alone (`note_path_in` in
   src-tauri/src/main.rs: `cdir.join(format!("{}.md", …))`), which is why F2's
   rename box shows "Ideas" and not "Ideas.md". The first cut of this function
   built `t + ".md"` and produced `ZR Target X.md.md` on disk plus a
   notesCache collision check that could never match — invisible to every unit
   test (the rust side is asserted with `.md`-less keys) and to phase `title`
   (which never presses Enter). The `rename` phase caught it on the first run;
   that is what an end-to-end phase is FOR. */
const TITLE_ILLEGAL = /[\\/:*?"<>|]/;        // Obsidian's illegal set (R34.13)
async function commitTitleEdit() {
  if (!titling) return;
  const { g, el, name, orig } = titling;
  const t = (el.textContent || "").replace(/[\r\n]+/g, " ").trim();
  if (!t || t === orig) { closeTitleEdit(); return; }     // R34.14 / no-op
  if (!titleCheck()) return;                 // illegal chars or a name already taken:
                                             // the notice is up, the box stays open, NOTHING moved
  const dir = name.includes("/") ? name.slice(0, name.lastIndexOf("/") + 1) : "";
  const nn = dir + t;                        // NAMES CARRY NO EXTENSION (see NOTE NAMES below)
  closeTitleEdit();
  await flushSave(g);                        // the body's own bytes land before the file moves
  await renameThenAsk(name, nn);
}

/* R24.3 — THE RENAME TAIL, AND THE ONLY ONE. "After a rename that has incoming
   links, Obsidian shows the Update links modal ... because `Automatically update
   internal links` is OFF by default" — R24.3 says nothing about WHICH rename
   surface, and the app has two: the inline title (R34) and F2 / "Rename file"
   (cmdRename). Until now only the title road asked; F2 called `rename_note`,
   which is `move_note_in` + `update_links_in` with no question in between — a
   silent vault-wide rewrite, the exact shape ux-3 was deleted for (R32.5).
   Two roads with two different answers to "may I edit your other notes" is one
   road too many, so the tail is extracted here and both call it.

   The ORDER is R34.1's measured order and is not negotiable: the file moves
   FIRST (move_note), the links are stale at that instant (R34.2), and only
   then is the question asked. `update_links` therefore still has exactly two
   callers, both on the far side of a recorded answer (the modal, or R34.8
   consent already on disk in the vault).

   `rename_note` survives as the composite the rust unit tests exercise
   (rename_in); the UI no longer calls it, because nothing the USER does may
   rewrite another note without an answer. */
function renameThenAsk(old, nn) {        // perfhunt: rename = move + bookkeeping (+ the consented rewrite) -> paint
  return pspan("rename", {}, sp => renameThenAsk0(old, nn, sp));
}
async function renameThenAsk0(old, nn, sp) {
  let blast;
  try { blast = await inv("move_note", { old, new: nn }); }
  catch (err) { say(String(err && err.message || err)); updateTitle(); return false; }
  await applyRename(old, nn);
  let links = blast && blast.links || 0, files = blast && blast.files || 0;
  // goal cv-journeys: a canvas whose FILE cards name the note links to it (CV-141 canvas_io links) — it counts in
  // the radius like a note does, so a note that only a board points at still gets the question, and the consented
  // half (runUpdateLinks0) relinks the cards. Without it a board kept "Note.md" after the rename (J12).
  try {
    const cl = await inv("canvas_io", { op: "links", path: "" }), from = old + ".md";
    for (const k of Object.keys(cl || {})) if (Array.isArray(cl[k]) && cl[k].includes(from)) { files++; links++; }
  } catch (_) {}
  sp.attrs.links = links; sp.attrs.files = files;
  if (!files) { updateTitle(); return true; }   // R34.3: nothing links in -> NO modal, ever
  let consent = false;
  try { consent = await inv("link_consent"); } catch (err) { consent = false; }
  if (consent) { await runUpdateLinks(old, nn); return true; }   // R34.8: already answered, in the vault
  openUpdateLinks(old, nn, links, files);
  return true;
}

/* ---------- R34.4-R34.8 the "Update links" prompt --------------------------
   This modal is the difference between R34 and the DELETED ux-3 feature, which
   rewrote a whole vault's links with no question asked. So it is written as a
   gate, not as a notification: `update_links` is called from exactly two
   places, both of them on the far side of a recorded answer (this modal, or
   R34.8 consent already in the vault). */
let ulPending = null, noticeTxt = "", noticeT = 0, noticeSrc = "";
// R24.7: declared beside ulPending, not down in its own section, because
// updateTitle() reads it and updateTitle runs from load-time code ABOVE that
// section — a `let` in the temporal dead zone would throw there, not read null.
let delPending = null;

function say(msg, src) {                     // R34.12/R34.13: a refusal is VISIBLE
  const b = $("notice");
  b.textContent = msg;
  b.hidden = !msg;
  noticeTxt = msg || "";
  noticeSrc = msg ? (src || "") : "";
  clearTimeout(noticeT);
  if (msg) noticeT = setTimeout(() => { $("notice").hidden = true; }, 4000);
  updateTitle();
}

/* R34.12/R34.13 — the refusal is measured on Obsidian BEFORE Enter: the notice
   "There's already a file with the same name" is on screen while the title box
   still holds `Dup`, and Enter then does nothing (E4/E5). So the check runs on
   every keystroke, and it RETRACTS when the name becomes legal again — a notice
   that outlived the condition it describes is worse than none. It is a courtesy
   check, though: what actually refuses a collision is create_new/O_EXCL in the
   backend, which is the only thing that holds against another writer. */
function titleCheck() {
  if (!titling) return true;
  const t = (titling.el.textContent || "").replace(/[\r\n]+/g, " ").trim();
  const name = titling.name;
  const dir = name.includes("/") ? name.slice(0, name.lastIndexOf("/") + 1) : "";
  let msg = "";
  if (t && TITLE_ILLEGAL.test(t)) msg = 'File name cannot contain any of these characters: \\ / : * ? " < > |';
  else if (t && t !== titling.orig && notesCache.includes(dir + t)) msg = "There's already a file with the same name";
  if (msg) { if (msg !== noticeTxt) say(msg, "title"); return false; }
  if (noticeSrc === "title") say("", "title");
  return true;
}
function onTitleInput() { titleCheck(); updateTitle(); }

/* R34.5 — the counted sentence, rendered from the radius move_note counted
   BEFORE the move. The recon fixture was plural on both numbers (links and
   files); the SINGULAR form was never observed, so the n!==1 pluralisation is
   OURS and is flagged as such in docs/requirements.md R34.5. */
const ulSentence = (links, files) =>
  "This will affect " + links + (links === 1 ? " link" : " links") +
  " in " + files + (files === 1 ? " file" : " files") + ".";

function openUpdateLinks(old, nn, links, files) {
  ulPending = { old, nn, links, files };
  $("ulsay").textContent = ulSentence(links, files);
  $("ulbox").hidden = false;
  $("ul-always").focus();                    // R34.6/R34.7: the DEFAULT is the leftmost, measured in pixels
  updateTitle();
}
function closeUpdateLinks() {
  if (!ulPending) return;
  ulPending = null;
  $("ulbox").hidden = true;
  const g = fg();
  if (g && g.lp && g.lp.isConnected) g.lp.focus({ preventScroll: true });
  updateTitle();
}
function runUpdateLinks(old, nn) {          // perfhunt: rename_links = link rewrite + tree refresh -> paint
  return pspan("rename_links", {}, () => runUpdateLinks0(old, nn));
}
async function runUpdateLinks0(old, nn) {    // the CONSENTED half, and the only caller of update_links
  try { await inv("update_links", { old, new: nn }); }
  catch (err) { say(String(err && err.message || err)); }
  // goal cv-files CV-143: canvas file cards follow the note too — same consent, canvas_io relink (ui/plugins/canvas-files.js)
  if (window.__osCanvasFiles) try { await window.__osCanvasFiles.relink(old, nn, { inv, app: PLG && PLG.app }); } catch (err) { say("Canvas file cards not updated — " + String(err && err.message || err)); }
  // Bookkeeping ONLY, deliberately: the rewrite changed text in OTHER notes, and
  // reloading them here would discard any unsaved buffer they hold (some group's
  // dirty tab is not this rename's business). F2's rename does the same and no
  // more — a tab showing stale link text is a repaint, a clobbered buffer is a
  // data-loss bug.
  await refreshTree();
  updateTitle();
}
async function ulAnswer(kind) {
  if (!ulPending) return;
  const { old, nn } = ulPending;
  closeUpdateLinks();
  if (kind === "no") return;                 // renamed file, stale links — Obsidian's shape (R34.2)
  if (kind === "always") {
    try { await inv("set_link_consent", { on: true }); }   // R34.8: remembered in the VAULT
    catch (err) { say(String(err && err.message || err)); }
  }
  await runUpdateLinks(old, nn);
}
$("ul-always").onclick = () => ulAnswer("always");
$("ul-once").onclick = () => ulAnswer("once");
$("ul-no").onclick = () => ulAnswer("no");
/* Escape = "Do not update": the conservative answer is the one that writes
   nothing, and dismissing a question is not consent. */
$("ulbox").addEventListener("keydown", e => {
  if (!ulPending) return;
  if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); ulAnswer("no"); return; }
  /* MEASURED, not assumed: under WebKitGTK a shift+Tab arrives as
     `key = "Unidentified"`, `shiftKey = true`, `keyCode = 9` — X11 sends the
     ISO_Left_Tab keysym and GDK has no `key` name for it. A trap written as
     `e.key === "Tab"` therefore catches forward-Tab only and the ring can never
     walk back; the first cut of this handler did exactly that and phase `rename`
     caught it ([ulk:Unidentified,S,9], measured with a throwaway census probe).
     keyCode 9 is the spelling both directions share. */
  if (e.key === "Tab" || e.keyCode === 9) {  // a focus TRAP: three buttons, and the ring never leaves them
    e.preventDefault();
    const b = [$("ul-always"), $("ul-once"), $("ul-no")];
    const i = b.indexOf(document.activeElement);
    b[(i < 0 ? 0 : i + (e.shiftKey ? b.length - 1 : 1)) % b.length].focus();
    updateTitle();
    return;
  }
  e.stopPropagation();                       // Enter activates the FOCUSED button (the browser does that)
});
$("ulbox").addEventListener("mousedown", e => { if (e.target === $("ulbox")) e.preventDefault(); });  // click-off is not an answer

/* R34.5/R34.6 made observable WITHOUT a screenshot, and the geometry published
   so the pixel test does not have to guess where to look (R33.13's idiom):
     [ul:<links>/<files>/<focused button index 0..2>]
     [ulsay:<the counted sentence, verbatim>]
     [ulx:<cx,cy>;<cx,cy>;<cx,cy>]   centres of Always / Just once / Do not update
   The focus index is the DEFAULT-button assertion (R34.6/R34.7) in a form that
   cannot be faked by a screenshot's antialiasing, and [ulx:] is what a
   focus-ring colour-delta probe reads its coordinates from. */
function ulTok() {
  const b = [$("ul-always"), $("ul-once"), $("ul-no")];
  const f = b.indexOf(document.activeElement);
  const xs = b.map(e => {
    const r = e.getBoundingClientRect();
    return Math.round(r.left + r.width / 2) + "," + Math.round(r.top + r.height / 2);
  }).join(";");
  return " [ul:" + ulPending.links + "/" + ulPending.files + "/" + f + "]" +
         " [ulsay:" + $("ulsay").textContent.replace(/[[\]|]/g, "") + "]" +
         " [ulx:" + xs + "]";
}

/* ---------- R24.7/R24.8 the delete confirmation --------------------------
   The only irreversible act the explorer offers, so it is written as a
   QUESTION with two answers that are both real: Cancel leaves the file exactly
   where it was (nothing is called at all — not even a "dry run" of the
   backend), Delete calls delete_note once.

   WHAT THE DIALOG STATES, and why each part is there:
     - the file, by its vault-relative name (two notes can share a basename);
     - where it goes: `.trash/` inside THIS vault. delete_note_in moves it
       there with one rename(2) and the commit message argues why that, and not
       "your system trash", is the honest sentence under the Landlock ruleset;
     - how many notes link to it. R24.8 forbids editing those notes, and R24.9
       (shipped) renders their now-unresolved links faded. The count is the
       warning the user gets BEFORE the fact; the faded links are what they see
       after. A delete that quietly breaks four links in three notes and says
       nothing is the failure mode this line exists to prevent.
   The count comes from `backlinks_ctx` — the command the backlinks pane
   already uses. No second counter: R24.8 says a delete must not even READ the
   other notes for the purpose of rewriting them, and it does not, but the
   number on screen must still come from the same index everything else reads,
   not from a private walk that can disagree with the pane one panel away. */
const delSentence = (files, lines) =>
  files ? "Its links break in " + files + (files === 1 ? " note" : " notes") +
          " (" + lines + (lines === 1 ? " line" : " lines") +
          "). Those notes are not edited — their links go faded."
        : "No other note links to it.";

async function askDelete(nm) {
  let bl = [];
  try { bl = await inv("backlinks_ctx", { name: nm }); }
  catch (err) { bl = []; }                   // a count we could not take must not block the delete
  const files = bl.length, lines = bl.reduce((a, b) => a + b.lines.length, 0);
  openDelete(nm, files, lines);
}
function openDelete(nm, files, lines) {
  delPending = { name: nm, files, lines };
  $("delq").textContent = "Are you sure you want to delete " + nm + "? It will be moved to .trash in this vault.";
  $("delsay").textContent = delSentence(files, lines);
  $("delsay").classList.toggle("mod-warning", files > 0);   // #59 slice 3: stock marks its backlink warning p.mod-warning
  $("delbox").hidden = false;
  $("del-no").focus();                       // the DEFAULT is Cancel — see style.css
  updateTitle();
}
function closeDelete() {
  if (!delPending) return;
  delPending = null;
  $("delbox").hidden = true;
  const g = fg();
  if (g && g.lp && g.lp.isConnected) g.lp.focus({ preventScroll: true });
  updateTitle();
}
async function delAnswer(kind) {
  if (!delPending) return;
  const nm = delPending.name;
  const cv = !!delPending.canvas;             // cv-vault CV-148: a .canvas row asked (explorer menu Delete)
  closeDelete();
  if (kind !== "yes") return;                // Cancel: the vault is not touched at all
  if (cv) { await cvTrash(nm); return; }
  try { await inv("delete_note", { name: nm }); }
  catch (err) { say(String(err && err.message || err)); return; }
  await afterDelete(nm);
}
/* The note is gone from disk; now the UI stops claiming otherwise. Tabs first,
   because a tab holding an unsaved buffer of a deleted note would RESURRECT it:
   closeTab flushes the pending save, and that write recreates the file the user
   just deleted. So the pending timer is cancelled before the tab is closed —
   the user's answer was "delete", and honouring a 400 ms-old keystroke over it
   is the same data-loss shape in reverse. */
async function afterDelete(nm) {
  for (const g of groups()) {
    for (let i = g.tabs.length - 1; i >= 0; i--) {
      const t = g.tabs[i];
      if (t.kind || t.name !== nm) continue;
      if (i === g.active && g.saveT) { clearTimeout(g.saveT); g.saveT = null; }
      await closeTab(g, i, "user-close", "delete-dialog", true);   // noFlush: never resurrect what the user deleted
    }
  }
  // R14 undo-close would otherwise offer to reopen a note that no longer exists
  for (let i = closedTabs.length - 1; i >= 0; i--) if (closedTabs[i].name === nm) closedTabs.splice(i, 1);
  const mi = mruList.indexOf(nm);
  if (mi >= 0) mruList.splice(mi, 1);
  await refreshTree();                       // the explorer row goes
  await refreshBm();                         // a bookmark of it is now a bookmark with no file (backend leaves it: R24.8)
  updateTitle();
}
$("del-no").onclick = () => delAnswer("no");
$("del-yes").onclick = () => delAnswer("yes");
/* Escape = Cancel: dismissing a question is never consent, and here consent is
   irreversible. Same focus trap as the Update links prompt (keyCode 9 for the
   ISO_Left_Tab spelling WebKitGTK actually sends). */
$("delbox").addEventListener("keydown", e => {
  if (!delPending) return;
  if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); delAnswer("no"); return; }
  if (e.key === "Tab" || e.keyCode === 9) {
    e.preventDefault();
    const b = [$("del-no"), $("del-yes")];
    const i = b.indexOf(document.activeElement);
    b[(i < 0 ? 0 : i + (e.shiftKey ? b.length - 1 : 1)) % b.length].focus();
    updateTitle();
    return;
  }
  e.stopPropagation();
});
$("delbox").addEventListener("mousedown", e => { if (e.target === $("delbox")) e.preventDefault(); });  // click-off is not an answer

/* [modal:del] + [del:<name>/<files>/<lines>/<focused button 0=Cancel,1=Delete>]
   + [delsay:<the stated sentence>] + [delx:<cx,cy>;<cx,cy>].
   The phase asserts the DIALOG, not just the end state: without a token, a
   Cancel test cannot tell "the dialog came up and was dismissed" from "Delete
   did nothing at all", and those are the two things a confirmation is between. */
function delTok() {
  const b = [$("del-no"), $("del-yes")];
  const f = b.indexOf(document.activeElement);
  const xs = b.map(e => {
    const r = e.getBoundingClientRect();
    return Math.round(r.left + r.width / 2) + "," + Math.round(r.top + r.height / 2);
  }).join(";");
  const q = s => String(s == null ? "" : s).replace(/[[\]|]/g, "");
  return " [del:" + q(delPending.name) + "/" + delPending.files + "/" + delPending.lines + "/" + f + "]" +
         " [delsay:" + q($("delq").textContent + " " + $("delsay").textContent).slice(0, 200) + "]" +
         " [delx:" + xs + "]";
}

async function loadActive(g) {
  hideAc();
  const t = g.active >= 0 ? g.tabs[g.active] : null;
  /* title-hdr: the header follows the active view BEFORE the first await. The caller has
     already switched the model (g.active / the tab's kind); a graph view then awaits its
     start (renderer, fetch) before renderTabs rebuilds the header. Any census published in
     that gap (the once-per-frame trailing publish lands there) read kind=gg from the model
     and the markdown toggle from the DOM: [hdra:1:gg:mode-edit@..]. */
  updateModeBtn(g);
  if (g.unkEl) g.unkEl.hidden = !(t && t.kind === "unk");
  if (g.emptyEl) g.emptyEl.hidden = true;   // #242: shown again below only while this group is the empty leaf
  if (PVHOST) PVHOST.hide(g, t);   // plugin-views: another tab shows -> this pane's plugin views hide
  if (t && t.kind === "unk") {      // W4: a kept leaf we have no view for — say so, keep it, touch nothing
    showEditor(g);                  // stops a graph sim this pane may have been running
    g.status.hidden = true;
    g.lp.style.display = g.preview.style.display = g.editor.style.display = "none";
    if (PVHOST && PVHOST.mount(g, t)) {   // plugin-views: its type is registered -> the plugin's view is the tab
      if (g.unkEl) g.unkEl.hidden = true;
      renderTabs(g); treeHighlight(); rgFollow();
      if (t.utype === "canvas") { updateStatus(g); setTimeout(() => { if (g.tabs[g.active] === t) { updateStatus(g); rgFollow(); } }, 400); }   // cvf-links CVR-A-097: a canvas shows its backlink count (async; again once its view has a path)
      return;
    }
    if (!g.unkEl) {
      g.unkEl = document.createElement("div");
      g.unkEl.className = "unkview";
      g.content.append(g.unkEl);
    }
    g.unkEl.innerHTML = "";
    const h = document.createElement("div"); h.className = "unkt";
    h.textContent = "No view for “" + t.utype + "” here";
    const p = document.createElement("div");
    p.textContent = "This tab is kept in the layout unchanged, so the app that made it finds it again.";
    g.unkEl.append(h, p);
    g.unkEl.hidden = false;
    renderTabs(g);
    treeHighlight();
    rgFollow();
    return;
  }
  if (t && t.kind === "lg") {       // R7.1: localgraph tab owns the pane's canvas
    await showLocalGraph(g, t);
    renderTabs(g);
    treeHighlight();
    rgFollow();                     // lgpanes: lg focused -> panes = rLeaf note (not awaited: outside graph perf spans)
    return;
  }
  if (t && t.kind === "gg") {       // R9.7: global graph as a main tab
    cancelAnimationFrame(g.sim);    // the sim is restarted, but from the tab's KEPT layout + camera (ggkeep)
    await startGraph(g, {
      keep: t,                      // ggkeep: the tab carries its live layout across a switch (t.gk)
      fetch: gcFetchGg,              // graphctx GC4-GC11: graph_view when a filter/group is set
      scope: () => gcScopeGg(t),    // graphparity/graphctx: the leaf's ONE graph-controls card, bound to graph.json
      center: () => null,
      onClick: async (n, e) => {    // node click: this tab BECOMES the note
        // ggclick Q3 (notes/stock.md): Ctrl/Cmd or middle = new tab right of the graph, Ctrl+Alt
        // (+Shift: stock's new window, which we do not have) = split right; Shift = plain click
        if (e && (e.button === 1 || e.ctrlKey || e.metaKey))
          return e.altKey && e.button !== 1 ? splitWith(g, "row", mkTab(n)) : openNewTab(n, g);
        const tt = g.active >= 0 ? g.tabs[g.active] : null;
        if (tt && tt.kind === "gg") {
          // ggclick Q1/Q2: the graph becomes this leaf's Back entry (forward slice dropped)
          tt.hist = tt.hpos >= 0 ? tt.hist.slice(0, tt.hpos + 1) : [];
          if (!tt.hist.length || !tt.hist[tt.hist.length - 1].gg) tt.hist.push({ n: tt.name, s: 0, gg: 1 });
          tt.hpos = tt.hist.length - 1;
          delete tt.kind; delete tt.gk; delete tt.base; delete tt.bmRef; modeBits(tt);   // #16: it is a NOTE tab now — give it the two mode bits; ggkeep: its kept graph goes with the kind
        }
        await navigate(g, n);
      },
    });
    renderTabs(g);
    treeHighlight();
    rgFollow();                     // lgpanes (Q4, shot 16): GLOBAL graph focused -> panes empty
    return;
  }
  // R20 (#d): the tab's retained view is swapped in; read + render only on
  // first activation or when the file changed underneath (t.stale)
  const v = t ? viewOf(g, t) : g.view;
  attachView(g, v);
  showEditor(g);
  const n = curOf(g);
  setInlineTitle(v, n);              // #20: the rendered filename, before any body render
  if (n) mruTouch(n);                // m5: quick-switcher MRU order
  const m = t ? t.mode : "livepreview";
  if (!t || !v.loaded || t.stale || v.name !== n) {   // v.name: navigate() renames the tab in place
    Ed.setText(g, n ? await inv("read_note", { name: n }) : "", true);   // R17: load the MODEL (fresh parse, one LP build)
    if (n && FR) FR.opened(n);    // goal fh098 / stock A6: opening a note in an editor takes its baseline snapshot
    v.name = n;
    if (t) { t.base = g.editor.value; t.stale = false; v.loaded = true; }  // R11: disk base
    if (m === "reading") await preview(g);
    else if (isLp(m)) {
      await lpRender(g, -1, 0, true);
      // plug-top5: a freshly opened note has its caret at the top, focused when it is the focused pane
      // (stock 1.13.7: open from the file tree, then type = text lands at 0:0). Plugins that only
      // redraw on a selection change (dataview inline queries in Live Preview) see that change.
      // goal mt-fix: focus only if nothing else took the keyboard while the note loaded — a big note's render can end
      // after the user opened the quick switcher (or any prompt); stealing focus then sent the typed query into the note
      if (n && Ed.cm(g)) Ed.home(g, 0, 0, g === fg() && !typingElsewhere(g));   // goal mt-fix: the caret only — no raw row opens on open ([mode:lp])
    }
  } else if (isLp(m) && v.snap && Ed.cm(g)) Ed.land(Ed.cm(g), v.snap);   // #125/#137: the retained edit position, as a CM6 effect
  if (!t && emptyLeaf(g)) showEmptyLeaf(g);   // #242: no tab = stock's empty "New tab" leaf, not a blank editor
  renderTabs(g);
  treeHighlight();
  updateStatus(g);                   // word/char count sync, backlinks async (not awaited: outside the action span)
  await lgFollow(g);                 // R7.3: linked localgraphs track this group
}

/* #242: the empty leaf's view — stock 1.13.7's empty state, three actions, centred (measured shot
   notabs/stock-1137-2: Create new note (Ctrl + N), Go to file (Ctrl + O), Close). The note views are
   hidden; the next loadActive of a real tab (applyMode) shows them again and hides this one. */
function showEmptyLeaf(g) {
  g.lp.style.display = g.preview.style.display = g.editor.style.display = "none";
  if (!g.emptyEl) {
    g.emptyEl = document.createElement("div");
    g.emptyEl.className = "empty-state";
    const acts = [
      [I18N.m("Create new note (Ctrl + N)"), "new", () => cmdNewNote()],
      [I18N.m("Go to file (Ctrl + O)"), "goto", () => cmdQuickSwitch()],
      [I18N.m("Close"), "close", () => closeEmptyLeaf(g, "empty-state")],
    ];
    const box = document.createElement("div");
    box.className = "empty-state-container";
    for (const [label, id, fn] of acts) {
      const a = document.createElement("div");
      a.className = "empty-state-action";
      a.dataset.act = id;
      a.textContent = label;
      a.onclick = e => { e.stopPropagation(); focusGroup(g); fn(); };
      box.append(a);
    }
    g.emptyEl.append(box);
    g.content.append(g.emptyEl);
  }
  g.emptyEl.hidden = false;
}
/* #242: closing the empty leaf (its close glyph, Ctrl+W, the empty state's Close). Stock leaves the
   main area with an empty leaf again, so the lone pane stays exactly as it is; a pane of a split
   (never empty here — R6.5 removes it with its last tab) would leave the tree like any closed pane. */
async function closeEmptyLeaf(g, via) {
  if (!emptyLeaf(g)) return;
  if (groups().length > 1) return collapseGroup(g, via || "closeEmptyLeaf");
  focusGroup(g);
  await loadActive(g);
}

// R7.3: any localgraph tab linked to `src` re-centers on src's active note
async function lgFollow(src) {
  await rgFollow();                 // R9.6: right panel tracks the active note too
  const n = curOf(src);
  if (!n) return;
  if (lgCanvasTab(src.tabs[src.active])) return;   // lg-canvas: a canvas is no centre — the graph keeps its last note
  for (const h of groups()) {
    const t = h.active >= 0 ? h.tabs[h.active] : null;
    if (!t || t.kind !== "lg" || t.linkId !== src.id || t.center === n) continue;
    t.center = n;
    t.name = "Graph of " + n.split("/").pop();
    h.graphSettled = false;         // census: old node coords are stale until the re-filtered sim settles
    renderTabs(h);
    if (h.graphRefresh) await h.graphRefresh();
    updateTitle();
  }
}

/* cm6-editor (graphperf tabsw_note_ms): the window-title census (updateTitle) is a headless probe,
   and on a CM6 note it reads row geometry (Ed.geom / rowAt / firstRect), which FORCES the newly
   shown view's style + layout in the middle of the switch and then walks it (prof qkqhgF2F:
   updateTitle ~7-8 ms of the switch's ~9-10 ms JS). A tab switch now holds every census call
   made inside it and publishes ONE census after the switch has painted: the view is laid out
   once, in its own frame, and the probe reads settled geometry. The title still moves
   atomically (old census -> full new census, nothing in between), like the fHold find reveal.
   The graph is untouched: no view is kept, no element changes its box or pointer path. */
var twHold = 0, twDue = false;
/* perfslow (note_open ceiling 100 ms): a note OPEN swaps in a freshly setState'd view exactly like a
   tab switch — measured on the box (perfslow fixture, 81-line Z-Outline, clean run @32a6ae4): 2
   updateTitle census calls MID-open (inside lpRender) took 62 of its 105 ms of JS, each forcing style +
   layout of a half-built view. twOpen(fn) wraps an open's own body: the census calls made inside it
   coalesce into ONE, published as the body's last step — still inside the span (js_ms, not the
   subtracted vsync wait), and still before the open returns, so the title is current as soon as the
   open is (scrollsync probes the mode right after a switcher open; a publish deferred to after paint
   landed 260-630 ms late there, behind the frame tick). */
function twOpen(fn) {
  return async sp => {
    twHold++;
    try { return await fn(sp); }
    finally { if (--twHold === 0 && twDue) { twDue = false; updateTitleNow(); } }
  };
}
async function switchTab(g, i) {
  if (i === g.active) return;
  twHold++;
  try {
    await act("tab_switch", { kind: g.tabs[i].kind || "note", tabs: g.tabs.length }, async () => {
      await flushSave(g);
      g.active = i;
      await loadActive(g);
    });
  } finally {
    // act() queued its paint end (rAF -> setTimeout) before returning: this rAF + timeout run after it
    requestAnimationFrame(() => setTimeout(() => {
      if (--twHold === 0 && twDue) { twDue = false; updateTitleNow(); }
    }, 0));
  }
}

async function openInTab(name, via = "tab") {   // explorer click -> FOCUSED group (R6.3); via:"boot" = auto-open at startup (already inside the boot span)
  const g = fg();
  if (via !== "boot" && PVHOST && PVHOST.openAs && await PVHOST.openAs(g, name, "tab")) return;   // top5-func: a plugin view may own this note (views.js PV.openAs)
  const lt = g.active >= 0 ? g.tabs[g.active] : null;
  if (lt && !lt.kind && lt.link != null && lt.name !== name) return navigate(g, name);  // R13.3: a linked member navigates in place
  await act("note_open", { via, tabs: g.tabs.length }, twOpen(async sp => {
    await flushSave(g);
    const i = g.tabs.findIndex(x => x.name === name);
    if (i >= 0) g.active = i;
    else { g.tabs.push(mkTab(name)); g.active = g.tabs.length - 1; }
    await loadActive(g);
    Object.assign(sp.attrs, { mode: g.tabs[g.active].mode, bytes: g.editor.value.length, lines: g.lpLines || 0 });
  }));
}

/* opentab (docs/opentab/requirements.md): Obsidian 1.13.7 opens a note from the
   file explorer and from bookmarks like this (black-box, display :150):
   - plain click REPLACES the active tab's note, even when the note is already
     open in another tab (REQ-1/2/3, no dedup); a PINNED active tab is never
     replaced, the note opens in a new tab (REQ-5); no tab at all -> one tab.
   - middle click, Ctrl/Cmd click and menu "Open in new tab" open a NEW tab
     IMMEDIATELY RIGHT of the active one, focused, never deduped (REQ-6..9,11,14).
   rowOpen is the one seam the two row kinds share. */
async function openNewTab(name, g = fg()) {   // ggclick: a graph click passes the graph's own group
  if (PVHOST && PVHOST.openAs && await PVHOST.openAs(g, name, "tab")) return;   // top5-func: PV.openAs
  await act("note_open", { via: "newtab", tabs: g.tabs.length }, twOpen(async sp => {
    await flushSave(g);
    const at = g.active >= 0 ? g.active + 1 : g.tabs.length;
    // an INSERT at `at`, written without splice: the tabclose census (main.rs test
    // tabclose_every_removal_path_names_a_cause) counts every splice on g.tabs as a removal site
    const nt = mkTab(name);
    g.tabs.push(nt); g.tabs.copyWithin(at + 1, at); g.tabs[at] = nt;
    g.active = at;
    await loadActive(g);
    Object.assign(sp.attrs, { mode: g.tabs[g.active].mode, bytes: g.editor.value.length, lines: g.lpLines || 0 });
  }));
}
async function rowOpen(name, ev) {
  if (ev && (ev.button === 1 || ev.ctrlKey || ev.metaKey)) return openNewTab(name);
  const g = fg();
  const t = g.active >= 0 ? g.tabs[g.active] : null;
  if (t && t.pinned) return openNewTab(name);                 // REQ-5
  if (t && t.kind) return openInTab(name);                   // a graph/special tab is not a note slot: keep the old push
  if (t && t.name === name) { await flushSave(g); return; }  // REQ-4: already showing it
  return navigate(g, name);                                  // REQ-1/2/3 (+ R13.3 linked members follow)
}
async function navigate(g, name, anchor) { // wikilink / graph click: replace g's ACTIVE tab, push history
  if (PVHOST && PVHOST.openAs && await PVHOST.openAs(g, name, "replace")) return;   // top5-func: PV.openAs (the plugin view replaces the active note tab)
  navInfo = ""; nvRv = "";
  await act("note_open", { via: "link", tabs: g.tabs.length }, twOpen(async sp => {
    await flushSave(g);
    if (g.active < 0) { g.tabs.push(mkTab(name)); g.active = 0; }
    else {
      const tab = g.tabs[g.active];
      histPush(g, tab, name);
      tab.name = name;
    }
    await loadActive(g);
    Object.assign(sp.attrs, { mode: g.tabs[g.active].mode, bytes: g.editor.value.length, lines: g.lpLines || 0 });
  }));
  await linkSync(g.tabs[g.active], name);   // R13.3: linked members follow
  if (anchor) await navAnchor(g, anchor);
}

/* R10.2: after opening the note, scroll to the #heading / #^block target and
   flash it ~2 s. LP centers the row (Obsidian), reading/source put it at the
   top. Unresolvable anchor -> note stays at the top. [nav:<anchor>@<line>]
   in the census reports the line that was hit (headless probe). */
let navInfo = "", nvRv = "";   // nvRv: [nvr:] the last LP heading-nav reveal, per frame n:drawn,scrollTop|f<centred>
function anchorLine(text, anchor) {  // 0-based source line of the target, or -1
  const L = text.split("\n");
  if (anchor.startsWith("^")) {
    const id = anchor.slice(1);
    return L.findIndex(l => l.trimEnd().endsWith(" ^" + id));
  }
  const want = anchor.trim().toLowerCase();
  for (const h of tocHeadsOf(text)) if (h.text.toLowerCase() === want) return h.line;
  return -1;
}
function tocHeadsOf(text) {          // cheap ATX scan (outline.rs is the source of truth for the pane)
  const out = []; let fence = false;
  text.split("\n").forEach((l, i) => {
    if (/^ {0,3}(```|~~~)/.test(l)) { fence = !fence; return; }
    const m = !fence && l.match(/^ {0,3}(#{1,6})\s+(.*?)\s*#*\s*$/);
    if (m) out.push({ level: m[1].length, line: i,
      text: m[2].replace(/\[\[([^\]]*)\]\]/g, (_, s) => s.split("|").pop().split("#")[0])
                 .replace(/[*_`~]/g, "").replace(/ \^[A-Za-z0-9-]+$/, "").trim() });
  });
  return out;
}
function flash(el) {
  if (!el) return;
  el.classList.add("navflash");
  setTimeout(() => el.classList.add("fade"), 400);
  setTimeout(() => el.classList.remove("navflash", "fade"), 2400);
}
async function navAnchor(g, anchor) {
  const t = g.active >= 0 ? g.tabs[g.active] : null;
  if (!t || t.kind) return;
  const line = anchorLine(g.editor.value, anchor);
  navInfo = "nav:" + anchor + "@" + line;
  if (line < 0) return updateTitle();
  if (isLp(t.mode)) {
    // CM6 draws only the viewport: a line it has not drawn is brought in first and
    // centred once CM6 has measured it; a drawn line is centred on its real box
    // #125/#137: cm.scrollDOM is the scroller; every landing below is a CM6 scrollIntoView effect
    const sc = Ed.sc(g), cm = Ed.cm(g);
    const centred = () => {          // the target row's middle within the middle half of the scroller
      const row = Ed.rowAt(g, line); if (!row) return false;
      const r = row.getBoundingClientRect(), b = sc.getBoundingClientRect();
      return Math.abs(r.top + r.height / 2 - b.top - sc.clientTop - sc.clientHeight / 2) < sc.clientHeight / 4;
    };
    if (!cm) flash(Ed.rowAt(g, line));
    else {
      // One scrollIntoView dispatch was not enough: the heading stayed at scrollTop 0 after
      // a wikilink opened the note (links blob '') — the effect raced the note load's own
      // measure. Same shape as the find reveal: ask CM6, then check per frame INSIDE its
      // measure loop until the row is drawn and centred (re-ask / centre on its real box),
      // bounded. [nvr:] logs the frames (diagnostic, no phase asserts it).
      // #148: CM6 owns the scroller and a plain scrollIntoView effect never scrolled it here
      // ([nvr:] scrollTop 0 for 13 frames): centre (R10.2, like stock) through the snapshot
      // effect, held while the row re-measures (Ed.revealPos)
      const at = cm.state.doc.line(Math.min(cm.state.doc.lines, line + 1)).from;
      Ed.revealPos(cm, at, "center"); Ed.flashLine(g, line);
      let seq = cm._landSeq;
      nvRv = "s" + Math.round(sc.scrollTop);
      let n = 0;
      const step = () => cm.requestMeasure({ key: "osNavAnchor", read: () => null, write: () => {
        if (Ed.cm(g) !== cm) { nvRv += "|gone"; return updateTitle(); }
        const ok = centred(), drawn = !!Ed.rowAt(g, line);
        nvRv += "|" + n + ":" + (drawn ? 1 : 0) + "," + Math.round(sc.scrollTop);
        if (ok || ++n > 12) { nvRv += "|f" + (ok ? 1 : 0); return updateTitle(); }
        // the user scrolled / typed / clicked inside the window (revealPos or holdLand quit()):
        // their position wins, never re-centre over it
        if (cm._landUser === cm._landSeq) { nvRv += "|u"; return updateTitle(); }
        // a newer landing (the note load's own) ended the hold before the row was centred:
        // centre again in the NEXT frame — a dispatch inside a measure write throws
        requestAnimationFrame(() => { if (Ed.cm(g) === cm && cm._landSeq !== seq && cm._landUser !== cm._landSeq) { Ed.revealPos(cm, at, "center"); seq = cm._landSeq; } step(); });
      } });
      requestAnimationFrame(step);
    }
    if (t.mode === "source") await lpEdit(g, line, 0);  // R12: source puts the caret on the line
  } else {
    let el = null;
    if (anchor.startsWith("^")) {
      const s = [...g.preview.querySelectorAll(".blockid")].find(x => x.dataset.bid === anchor.slice(1));
      el = s && s.closest("p,li,h1,h2,h3,h4,h5,h6,blockquote");
    } else {
      const k = tocHeadsOf(g.editor.value).findIndex(h => h.line === line);
      el = g.preview.querySelectorAll("h1,h2,h3,h4,h5,h6")[k];
    }
    if (el) { g.preview.scrollTop = el.offsetTop - g.preview.offsetTop; flash(el); }
  }
  tocSync();
  updateTitle();
}

/* R19 per-tab history (feedback #6/#6b): Back/Forward = mouse buttons 4/5,
   Alt+Left/Right, palette "Navigate back/forward". The target group is the
   one under the pointer (mouse) or the focused one (keys/palette); a local
   graph tab delegates to its LINKED group, whose history the graph clicks
   pushed (#6b) — the graph then re-centres through lgFollow like any nav.
   Restores the note + its scroll. Span history_nav: action -> note painted,
   or -> graph settled when a linked local graph had to re-centre. */
/* R4X.3 (navbtn): the buttons' TRUTH comes from the R19 model, not pixels.
   navState resolves the group's acting tab exactly the way histGo does — a
   linked local graph delegates to its linked group — and reads hpos against
   the history bounds. navBtnSync repaints every pane's pair from that state;
   it is called from updateTitle, the one census choke point, so the buttons
   can never be fresher or staler than the [nvb:] token a phase asserts. */
// ggclick: a global-graph leaf that a node click turned into a note keeps the graph as a
// history entry ({gg:1}); back on that entry the leaf is a graph again and still walks it
const histable = t => !t.kind || (t.kind === "gg" && t.hist.length > 0);
function navState(g) {
  if (!g || g.active < 0) return { b: false, f: false };
  let tab = g.tabs[g.active];
  if (tab.kind === "lg" && tab.linkId != null) {
    const h = groups().find(x => x.id === tab.linkId);
    if (!h || h.active < 0) return { b: false, f: false };
    tab = h.tabs[h.active];
  }
  if (!histable(tab)) return { b: false, f: false };
  return { b: tab.hpos > 0, f: tab.hpos < tab.hist.length - 1 };
}
function navBtnSync() {
  for (const h of groups()) {
    if (!h.navback) continue;
    const s = navState(h);
    h.navback.disabled = !s.b;
    h.navfwd.disabled = !s.f;
  }
}
/* R4X.5 (navbtn): right-click on a nav button drops that stack as a menu
   BELOW the button — Obsidian 1.13.7 measured (docs/recon-navbtn §4): the back
   menu lists the back stack most-recent-first, the forward menu the forward
   stack nearest-first, the CURRENT entry marked by EXCLUSION (never listed,
   no checkmark), a file icon per row. Selecting a row is a move WITHIN the
   stack — histGo with that row's delta — so BOTH stacks survive the jump
   (browser semantics, §4 19-mid-click.png: only a NEW navigation, histPush,
   discards forward). Right-clicking a DISABLED button opens NOTHING, not
   even an empty panel (§4 23-fwd-after.png): native disabled suppresses the
   event, and the stack-empty guard below backs that up if an engine ever
   dispatches it anyway. The menu inherits the shared .ctxmenu plumbing, so
   [menu:]/[mt:]/[mg:] census, outside-click and Escape dismissal all come
   from the same seam every other menu is asserted through. */
function navHistMenu(e, g, dir, btn) {
  e.preventDefault();
  e.stopPropagation();
  closeMenu();
  if (!g || g.active < 0) return;
  let h = g, tab = h.tabs[h.active];
  if (tab.kind === "lg" && tab.linkId != null) {  // lg delegates to its linked group — exactly navState/histGo
    h = groups().find(x => x.id === tab.linkId);
    if (!h || h.active < 0) return;
    tab = h.tabs[h.active];
  }
  if (!histable(tab)) return;
  const idx = [];
  if (dir < 0) { for (let i = tab.hpos - 1; i >= 0; i--) idx.push(i); }               // back: most-recent-first
  else { for (let i = tab.hpos + 1; i < tab.hist.length; i++) idx.push(i); }          // fwd: nearest-first
  if (!idx.length) return;                        // disabled end: opens nothing
  const m = document.createElement("div");
  m.className = "ctxmenu";
  // [mt:navback|navfwd:<note>] — WHICH button on WHICH note this menu came off
  // (same forge-stripping as tabMenu), so per-tab menu assertions name their tab.
  m.dataset.mt = (dir < 0 ? "navback" : "navfwd") + ":" +
    String(tab.name).split("/").pop().replace(/[|\]:]/g, "");
  for (const i of idx) {
    const d = document.createElement("div");
    const s = document.createElement("span");
    s.className = "mi";                           // file icon per row (recon §4, 18-menu-crop.png)
    s.innerHTML = BM_ICON_FILE;
    d.appendChild(s);
    d.appendChild(document.createTextNode(String(tab.hist[i].n).split("/").pop()));
    d.onmousedown = ev => ev.stopPropagation();
    d.onclick = () => { closeMenu(); histGo(i - tab.hpos, h); };   // delta read at CLICK time
    m.appendChild(d);
  }
  const r = btn.getBoundingClientRect();          // Obsidian: panel below the button, left-aligned (§4)
  placeMenu(m, Math.round(r.left), Math.round(r.bottom) + 2);
}
async function histGo(d, from) {
  let g = from || fg();
  if (!g || g.active < 0) return;
  let tab = g.tabs[g.active];
  if (tab.kind === "lg" && tab.linkId != null) {
    g = groups().find(x => x.id === tab.linkId);
    if (!g || g.active < 0) return;
    tab = g.tabs[g.active];
  }
  if (!histable(tab)) return;
  const p = tab.hpos + d;
  if (p < 0 || p >= tab.hist.length) return;
  const sp = otel.begin("history_nav", { dir: d < 0 ? "back" : "forward", pos: p, len: tab.hist.length });
  await flushSave(g);
  tab.hist[tab.hpos].s = scrollOf(g);
  tab.hpos = p;
  tab.name = tab.hist[p].n;
  // ggclick Q2: a graph entry turns the leaf back into a FRESH global graph (stock re-simulates,
  // zoom from graph.json — ggkeep's reopen path); leaving it makes the leaf a note again
  if (tab.hist[p].gg) { tab.kind = "gg"; delete tab.gk; delete tab.base; tab.stale = true; }   // no disk base: the editor buffer is not this leaf's any more (a stale base made flushSave write it to "Graph view.md")
  else if (tab.kind === "gg") { delete tab.kind; delete tab.gk; modeBits(tab); }
  // R19 (HARD RULE 100ms): history_nav always ends at PAINT. A linked local graph
  // re-centres in loadActive -> lgFollow -> graphRefresh; its settling is animation and
  // is measured by that group's own graph_settle span, never by history_nav.
  const lgh = groups().find(h => { const t = h.active >= 0 ? h.tabs[h.active] : null; return t && t.kind === "lg" && t.linkId === g.id && t.center !== tab.name; });
  if (lgh) { otel.cancel(lgh.settleSp); lgh.settleSp = otel.begin("graph_settle", { from: "history", nodes: 0 }); }
  await loadActive(g);
  const s = !tab.kind && tab.hist[p].s;
  if (s) {
    const cm = isLp(tab.mode) ? Ed.cm(g) : null, o = typeof s === "object";
    if (cm) { if (o) Ed.land(cm, s); else Ed.scrollToTop(cm, s); }   // #125: a CM6 effect, landed in CM6's measure loop
    else if (!o) { if (tab.mode === "reading") g.preview.scrollTop = s; else if (!isLp(tab.mode)) g.editor.scrollTop = s; }
  }
  otel.paint(sp);
}
// mouse buttons 4/5 (X11 8/9 -> DOM button 3/4): nav fires on mousedown (capture) with
// preventDefault + stopPropagation so WebKit never turns them into webview history and no
// row/pane handler sees them; the matching auxclick/mouseup are swallowed the same way
function histBtn(e) { return e.button === 3 ? -1 : e.button === 4 ? 1 : 0; }
for (const ev of ["mousedown", "mouseup", "auxclick", "click"])
  document.addEventListener(ev, e => {
    const d = histBtn(e); if (!d) return;
    e.preventDefault(); e.stopPropagation();
    if (ev !== "mousedown") return;
    const pane = e.target && e.target.closest ? e.target.closest("#main .pane") : null;
    histGo(d, pane ? groups().find(h => h.pane === pane) : null);
  }, true);

/* ---------- TABCLOSE: why did that tab disappear? ----------
   Operator report 2026-09-19: "when I'm editing a note, it randomly closes."
   The report could not be answered from any artifact, because nothing recorded
   WHY a tab went — and dropTab() below cancels the pending save first, so a
   spurious close is silent data loss of everything typed inside the debounce.

   So: there are exactly THREE places in this file that remove a tab from a
   group, and every one of them now names its cause here.
     closeTab()      user-close     (close glyph :1763, ctrl+w, delete dialog)
     dropTab()       external-delete / external-rename (the watcher)
     collapseGroup() pane-collapse  (R6.5 — the group follows its last tab)
   The cause set is CLOSED and mirrored in src-tauri/src/main.rs
   (TAB_REMOVAL_CAUSES); an unknown cause is an error on both sides, because
   "something else removed it" is exactly the answer that was missing.

   Two records per removal, deliberately, because each alone lies:
     * a LOG line, via the tab_removed command -> the app's stderr. It survives
       the window, so a reviewer greps a finished run and can say why every tab
       disappeared — `grep '\[tabgone\]' app-*.log`.
     * a CENSUS token in the title -> a driver can assert the cause of a removal
       it just triggered, in the same read as [dirty:] and [vc:].
   `dirty` is the tab's state AT REMOVAL; `flushed` says whether its bytes were
   written to DISK first and `preserved` whether they were parked in the
   undo-close rescue buffer because writing them was not allowed (R11.4: the
   file is gone). dirty=1 flushed=0 preserved=0 is the F-class defect, stated at
   the moment it happens instead of reconstructed from a bug report. */
const TAB_CAUSES = ["user-close", "external-delete", "external-rename", "pane-collapse", "plugin-detach"];
let tgSeq = 0, tgHist = [];        // census [tgn:<seq>] [tg:<cause>:<d>:<note>|...]
/* A note name is user data and the census is a bracket-delimited string, so the
   same stripping the bookmark census uses applies: a note called "x] [dirty:0"
   must not be able to forge a token (see the [bm:] comment). */
const tgSafe = s => String(s == null ? "" : s).replace(/[\[\]|:]/g, "").slice(0, 40);
/* t may be a tab object, a bare name, or null (collapseGroup records the PANE,
   which has no single tab). dirty is read from the tab's own base, not from the
   focused group, because the tab being removed is often not the focused one. */
function tabGone(cause, t, opts) {
  const o = opts || {};
  const name = typeof t === "string" ? t : (t && (t.kind ? t.kind + ":" + (t.name || "") : t.name)) || "";
  // dirty: the caller may state it (it knows the buffer); otherwise derive it
  // from the tab's base, which is the only per-tab record of the disk bytes.
  const dirty = o.dirty !== undefined ? !!o.dirty
    : !!(t && typeof t === "object" && !t.kind && t.base !== undefined && o.buf !== undefined && o.buf !== t.base);
  const bad = TAB_CAUSES.indexOf(cause) < 0;
  if (bad) noteErr("tabGone bad cause " + cause);     // surfaced as [jserr:], never swallowed
  tgSeq++;
  // The witness letters, in the order a reviewer reads them: d/c = dirty state,
  // then what happened to those bytes — `f` they reached DISK before the tab
  // went, `p` they were PRESERVED in the undo-close buffer because writing them
  // was not allowed (the file is gone: R11.4 forbids the resurrect). A dirty
  // removal with NEITHER letter is the F-class defect, and now says so in one
  // token instead of in a bug report.
  tgHist.push((bad ? "BAD" : cause) + ":" + (dirty ? "d" : "c")
    + (o.flushed ? "f" : "") + (o.preserved ? "p" : "") + ":" + tgSafe(name));
  if (tgHist.length > 8) tgHist.shift();              // the census is a title, not a journal
  if (PTABGONE && t && typeof t === "object") try { PTABGONE(t); } catch (e) { console.error(e); }
  try {
    inv("tab_removed", {
      cause: bad ? "BAD-" + cause : cause, note: String(name).slice(0, 120),
      dirty, flushed: !!o.flushed, preserved: !!o.preserved, via: String(o.via || "?"), seq: tgSeq,
      tabsLeft: o.tabsLeft == null ? -1 : o.tabsLeft, groups: groups().length,
    }).catch(() => {});                               // the log is evidence, never a dependency of the close
  } catch (_) {}
  return dirty;
}
function tgTok() {
  return " [tgn:" + tgSeq + "]" + (tgHist.length ? " [tg:" + tgHist.join("|") + "]" : "");
}
/* S4, the close glyph (:1763) under a REFLOWING tab bar. The cross is a 16px
   box at the right edge of a 120px tab that is `flex-shrink: 1` inside a strip
   that also carries the mode button, the right-panel toggle and — with the
   window frame on — a 140px inset (.tabbar.wfinset). A driver that clicks a
   computed 200+120*i+102 therefore hits the TAB BODY once anything reflows,
   which SWITCHES tabs instead of closing one: a spurious "nothing happened",
   or worse a close of the wrong tab. So publish the painted centre of every
   cross, per pane, exactly like [stx:] does for the right-panel strip: the
   phase clicks what it measured. A cross whose centre has been clipped out of
   its own tab (R22: overflow:hidden at narrow widths) is reported as `!x,y` —
   an unclickable close button is itself a finding, not a missing measurement. */
function tcxTok() {
  const panes = [];
  for (const g of groups()) {
    const xs = [];
    const strip = g.tabsEl ? g.tabsEl.getBoundingClientRect() : null;
    for (const el of (g.tabsEl ? g.tabsEl.querySelectorAll(".tab > .x") : [])) {
      const r = el.getBoundingClientRect(), tab = el.parentElement.getBoundingClientRect();
      if (r.width <= 0 || r.height <= 0) { xs.push("-"); continue; }
      const cx = Math.round(r.left + r.width / 2), cy = Math.round(r.top + r.height / 2);
      const clipped = !strip || cx < tab.left || cx > tab.right || cx < strip.left || cx > strip.right;
      xs.push((clipped ? "!" : "") + cx + "," + cy);
    }
    panes.push(xs.join(";"));
  }
  return " [tcx:" + panes.join("|") + "]";
}
/* #242: the empty "New tab" leaf, measured — [etab:<header title>] + [esa:<act>@cx,cy|...] (the painted
   centres of its empty-state actions, in DOM order), so a driver asserts and clicks what is on screen. */
function esaTok() {
  const g = fg();
  if (!emptyLeaf(g)) return "";
  const h = g.tabsEl && g.tabsEl.querySelector(".etab > .t");
  let s = " [etab:" + (h ? h.textContent.replace(/[[\]|]/g, "") : "-") + "]";
  const as = g.emptyEl && !g.emptyEl.hidden ? [...g.emptyEl.querySelectorAll(".empty-state-action")] : [];
  s += " [esa:" + (as.length ? as.map(a => { const r = a.getBoundingClientRect();
    return a.dataset.act + "@" + Math.round(r.left + r.width / 2) + "," + Math.round(r.top + r.height / 2); }).join("|") : "-") + "]";
  return s;
}

/* `noFlush` exists for exactly ONE caller: afterDelete. The user said delete;
   writing a 400 ms-old keystroke back would recreate the file they just
   removed. Before the flushSave fix that was achieved by cancelling the timer
   and relying on flushSave's early return — a guarantee made of a side effect,
   which broke the moment flushSave started trusting the BUFFER instead of the
   timer. It is a parameter now, so the one path that must not write says so. */
async function closeTab(g, i, cause, via, noFlush) {
  const rm = g.tabs.length === 1 && groups().length > 1;      // R6.5: last tab -> the pane goes too
  await act("pane_close", { kind: g.tabs[i].kind || "note", pane_removed: rm, groups: groups().length, tabs: g.tabs.length - 1 }, async () => {
  // tabclose: recorded BEFORE the flush, with the dirty state the user's
  // keystrokes actually left — after flushSave() every tab is clean and the
  // log would claim there was never anything at risk.
  const wasDirty = i === g.active && !g.tabs[i].kind ? bufOf(g) !== g.tabs[i].base : false;
  const risked = wasDirty ? bufOf(g) : null;       // the bytes, read while they still exist
  // `flushed` is now the RESULT of the flush, not the intention to flush. It
  // used to be recorded as `wasDirty`, so a flush that wrote nothing (no timer
  // armed — the undo-close restore path) or failed (F1 banner) logged
  // flushed=1 with the bytes nowhere: the instrument lied on exactly the path
  // criterion 4 is about.
  const flushed = i === g.active && !noFlush ? await flushSave(g) : false;
  // and if the bytes did NOT reach disk, they are not thrown away either:
  // same promise dropTab makes, on the path the user asked for. (A note the
  // user DELETED is the exception: afterDelete purges its rescue entry two
  // lines later anyway, and offering the bytes back is offering a resurrect.)
  const rescued = wasDirty && !flushed && !noFlush ? risked : null;
  tabGone(cause || "user-close", g.tabs[i], { dirty: wasDirty, flushed, preserved: rescued != null, via: via || "closeTab", tabsLeft: g.tabs.length - 1 });
  if (!g.tabs[i].kind) ucPush(g.tabs[i].name, rescued, cause || "user-close");   // R14 undo close tab
  unlinkTab(g, g.tabs[i], true);    // R13.4: closing a member unlinks it
  dropView(g.tabs[i]);              // R20: retained view goes with the tab
  g.tabs.splice(i, 1);
  if (!g.tabs.length && groups().length > 1)  // R6.5: empty group leaves the tree
    return collapseGroup(g, "closeTab");
  if (g.active >= g.tabs.length) g.active = g.tabs.length - 1;
  else if (i < g.active) g.active--;
  await loadActive(g);
  });
}

/* ---------- explorer tree ---------- */
/* treefold: the EXPANDED folder paths, stock's polarity. Stock keeps them in its
   Electron localStorage as "<vaultId>-file-explorer-unfold" = JSON array of
   vault-relative folder paths, default (key absent) = every folder COLLAPSED,
   nesting independent (a hidden child keeps its entry), collapse-all -> [],
   expand-all -> every folder (goal treefold notes/stock.md). Ours: the same key
   and array in ~/.opensidian.json "localStorage" (ls_get/ls_set, main.rs), so
   this Set IS the persisted record — never pruned on a parent collapse. */
let unfold = new Set();

/* treefold: write-behind for the fold records. THROTTLE, not debounce (R28.3:
   continuous toggling must not starve the write): the first change arms ONE
   5000 ms timer (stock lands ~5.4 s after the click), every change inside the
   window rides it. A record equal to the last one read/written is skipped. No
   exit handler (R28.3: SIGKILL/OOM skip it anyway); leaveVault flushes, because
   a switch exits this process before the timer could fire. lsOn = a vault is in;
   lsVid null with lsOn = this vault has no id YET (opening a vault never writes the
   config, vaultarg): the first flush mints it. lsVid still null after that = no
   config reachable: folds stay in memory, as before. */
const LS_MS = 5000;
let lsVid = null, lsOn = false, lsDirty = false, lsTimer = 0, lsLast = new Map();   // lsDirty: a fold changed since the last flush
/* bookmarks: the ids read from disk wait in lsBmPend until the first bookmark_rows of
   this vault (refreshBm) maps each "item-<ctime>" to the group's title-path key that
   bmFolds and renderBm use. Until then the bookmarks record is NOT flushed (an
   explorer toggle in that window must not overwrite it with an empty list). */
let lsBmPend = null, lsBmReady = false;
const lsKeyFe = () => lsVid + "-file-explorer-unfold";
const lsKeyBm = () => lsVid + "-bookmarks-folds";
// stock's record order: path components compared case-insensitively (its A11 expand-all
// record ["a","a/b","a/b/c","Projects","x","Zettel"]), parent before child
function lsPathCmp(a, b) {
  const x = a.split("/"), y = b.split("/");
  for (let i = 0; i < Math.min(x.length, y.length); i++) {
    const c = x[i].toLowerCase() < y[i].toLowerCase() ? -1 : x[i].toLowerCase() > y[i].toLowerCase() ? 1 : x[i] < y[i] ? -1 : x[i] > y[i] ? 1 : 0;
    if (c) return c;
  }
  return x.length - y.length;
}
const lsFeRec = () => [...unfold].sort(lsPathCmp);
// every painted group in tree order: {key: renderBm's title path, id: "item-<ctime>" or null}
function bmGroupIds() {
  const out = [], anc = [];
  for (const r of bmTree) {
    while (anc.length && anc[anc.length - 1].depth >= r.depth) anc.pop();
    if (r.kind !== "g") continue;
    const key = anc.map(a => a.name).concat(r.name).join("\u001f");
    anc.push({ depth: r.depth, name: r.name });
    out.push({ key, id: r.ctime ? "item-" + r.ctime : null });
  }
  return out;
}
// stock's record: COLLAPSED groups, flat, nested included, tree order; a group with no
// ctime has no stock id and folds in memory only
const lsBmRec = () => [...new Set(bmGroupIds().filter(g => g.id && bmFolds.has(g.key)).map(g => g.id))];
/* treefold census [tfold:fe=<open folders>;bm=<collapsed group ids>] read off the PAINTED
   DOM (.trow.folder.open / .bmrow.bmgrp.bmfold), not off the Sets: per item, so a gate
   asserts each fold by name. Folders in stock's record order, groups in tree order;
   "[]|;" stripped so a folder name cannot forge a token. */
function tfoldTok() {
  const cl = s => String(s).replace(/[[\]|;]/g, "");
  const fe = [...document.querySelectorAll("#tree .trow.folder.open")].map(r => r.dataset.folder).filter(Boolean).sort(lsPathCmp);
  const bm = [...document.querySelectorAll("#bmlist .bmrow.bmgrp.bmfold")].map(r => r.dataset.bmid).filter(Boolean);
  return " [tfold:fe=" + fe.map(cl).join("|") + ";bm=" + bm.map(cl).join("|") + "]";
}
function lsBmResolve() {
  if (lsBmReady || !lsOn) return;
  lsBmReady = true;
  if (lsBmPend) for (const g of bmGroupIds()) if (g.id && lsBmPend.has(g.id)) bmFolds.add(g.key);
  lsBmPend = null;
}
function lsTouch() {
  if (!lsOn) return;
  lsDirty = true;
  if (!lsTimer) lsTimer = setTimeout(lsFlush, LS_MS);
}
async function lsFlush() {
  clearTimeout(lsTimer); lsTimer = 0;
  if (!lsOn || !lsDirty) return;    // nothing toggled: no write, and no id minted (leaveVault calls this)
  lsDirty = false;
  if (!lsVid) { try { lsVid = await inv("vault_id", { mint: true }); } catch (e) { lsVid = null; } }
  if (!lsVid) return;
  const recs = [[lsKeyFe(), lsFeRec()]];
  if (lsBmReady) recs.push([lsKeyBm(), lsBmRec()]);
  for (const [k, v] of recs) {
    const s = JSON.stringify(v);
    if (lsLast.get(k) === s) continue;
    lsLast.set(k, s);
    try { await inv("ls_set", { key: k, value: v }); }
    catch (e) { lsLast.delete(k); console.error("[treefold] fold record not written: " + e); }
  }
}
// enterVault: this vault's records, BEFORE the first tree render (a fold painted
// open and then shut would be a visible flash and a [fold:] lie in between)
async function lsLoad() {
  clearTimeout(lsTimer); lsTimer = 0; lsLast = new Map();
  unfold = new Set();
  lsBmPend = null; lsBmReady = false;
  lsOn = false; lsDirty = false;
  try { lsVid = await inv("vault_id", { mint: false }); lsOn = true; } catch (e) { lsVid = null; }
  if (!lsVid) return;            // no id = no record can exist: stock default (all folders collapsed)
  const fe = await inv("ls_get", { key: lsKeyFe() }).catch(() => null);
  if (Array.isArray(fe)) {
    for (const p of fe) if (typeof p === "string" && p) unfold.add(p);
    lsLast.set(lsKeyFe(), JSON.stringify(fe));
  }
  const bm = await inv("ls_get", { key: lsKeyBm() }).catch(() => null);
  if (Array.isArray(bm)) {
    lsBmPend = new Set(bm.filter(x => typeof x === "string" && x));
    lsLast.set(lsKeyBm(), JSON.stringify(bm));
  }
}

function buildTree(folders, notes, canvases, others) {
  const root = { dirs: new Map(), notes: [], canvases: [], others: [] };
  const dirAt = path => {
    let n = root;
    for (const part of path.split("/")) {
      if (!n.dirs.has(part)) n.dirs.set(part, { dirs: new Map(), notes: [], canvases: [], others: [] });
      n = n.dirs.get(part);
    }
    return n;
  };
  for (const f of folders) dirAt(f);
  for (const nm of notes) {
    const i = nm.lastIndexOf("/");
    (i < 0 ? root : dirAt(nm.slice(0, i))).notes.push(nm);
  }
  for (const p of canvases || []) {        // goal canvas-core: "sub/Board.canvas", listed beside the notes
    const i = p.lastIndexOf("/");
    (i < 0 ? root : dirAt(p.slice(0, i))).canvases.push(p);
  }
  for (const p of others || []) {          // goal cv-journeys: images, PDFs, audio, video — the files a canvas card shows
    const i = p.lastIndexOf("/");
    (i < 0 ? root : dirAt(p.slice(0, i))).others.push(p);
  }
  return root;
}

/* ux-2 Obsidian parity: chevron rotates via .open, folder icon, indent-guide
   spans (.tg) instead of padding math. Row height fixed 31px in CSS — the
   full smoke suite clicks tree rows at pitch 31 (sub=82), do not change it. */
const TREE_CHEV =
  '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5"' +
  ' stroke-linecap="round" stroke-linejoin="round"><path d="M9 6l6 6-6 6"/></svg>';
const TREE_FOLDER =
  '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"' +
  ' stroke-linecap="round" stroke-linejoin="round">' +
  '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>';
const treeGuides = d => '<span class="tg"></span>'.repeat(d);
/* #106: a big vault builds tens of thousands of rows at boot, and parsing the same innerHTML string
   once per row was most of that build. Each row shape is parsed ONCE per (kind, depth) and the row is
   a deep clone of it: the same elements, classes and text as before (handlers are set per row). */
const treeTpl = new Map();
function treeRowOf(kind, depth, html) {
  const k = kind + ":" + depth;
  let t = treeTpl.get(k);
  if (!t) { t = document.createElement("div"); t.innerHTML = html; treeTpl.set(k, t); }
  return t.cloneNode(true);
}

function renderNode(node, prefix, depth, out) {
  for (const d of [...node.dirs.keys()].sort()) {
    const full = prefix ? prefix + "/" + d : d;
    const open = unfold.has(full);             // treefold: stock default = collapsed
    const row = treeRowOf("f", depth, treeGuides(depth) +
      '<span class="tc">' + TREE_CHEV + '</span>' +
      '<span class="tfi">' + TREE_FOLDER + '</span>' +
      '<span class="tn"></span>');
    row.className = "trow folder" + (open ? " open" : "");
    row.querySelector(".tn").textContent = d;   // names never hit innerHTML
    // R20 (#7): children live in a .tkids box rendered ONCE; a click only flips
    // .collapsed on the box (+ .open on the row) — zero IPC, no tree rebuild.
    // The tree DOM is rebuilt only when the note/folder list changes (refreshTree).
    row.dataset.folder = full;                  // R24.6: the drop target's identity, off the DOM
    row.oncontextmenu = e => folderMenu(e, full);   // goal canvas-core: New canvas in this folder
    row.addEventListener("mousedown", e => treeDragStart(e, full, true));   // cv-drop CV-100: a folder row drags onto a board (plugin drop only, never a move)
    const kids = document.createElement("div");
    kids.className = "tkids" + (open ? "" : " collapsed");
    row.onclick = () => treeClickEaten() ? undefined : act("folder_toggle", { depth: full.split("/").length, open: !unfold.has(full), notes: node.dirs.get(d).notes.length, rows: kids.childElementCount }, () => {
      const o = !unfold.has(full);              // o = it was collapsed, so it opens now
      o ? unfold.add(full) : unfold.delete(full);
      lsTouch();
      row.classList.toggle("open", o);
      kids.classList.toggle("collapsed", !o);
      updateTitle();                            // collapseall: [fold:] moves with every folder toggle
    });
    out.appendChild(row);
    renderNode(node.dirs.get(d), full, depth + 1, kids);
    out.appendChild(kids);
  }
  /* goal canvas-core: .canvas files sort in among the notes by their name without the extension
     (the notes keep exactly their old order; a tie puts the note first); a canvas row opens the canvas view, carries data-canvas
     (never data-note: no note verb addresses it) and a CANVAS tag after its name */
  // goal cv-journeys: the other files (kind 2) sort in the same way, by their name without the extension
  const files = [...node.notes.map(n => [n, 0]), ...(node.canvases || []).map(p => [p, 1]), ...(node.others || []).map(p => [p, 2])]
    .map(([n, c]) => [n, c, c === 1 ? n.replace(/\.canvas$/i, "") : c === 2 ? n.replace(/\.[^./]+$/, "") : n])
    .sort((a, b) => a[2] < b[2] ? -1 : a[2] > b[2] ? 1 : a[1] - b[1]);
  for (const [nm, isCanvas] of files) {
    if (isCanvas === 1) { out.appendChild(canvasRow(nm, depth)); continue; }
    if (isCanvas === 2) { out.appendChild(fileRow(nm, depth)); continue; }
    const row = treeRowOf("n", depth, treeGuides(depth) + '<span class="tc"></span>' +
      '<span class="tn"></span>');
    row.className = "trow note";                // .active: treeHighlight()
    row.querySelector(".tn").textContent = nm.split("/").pop();
    row.dataset.note = nm;
    row.onclick = e => { if (treeClickEaten()) return; if (e.shiftKey && !e.ctrlKey && !e.metaKey) return treeRange(row); treeSelClear(); treeAnchor = wsPathOut(nm); rowOpen(nm, e); };     // opentab REQ-1/3/5/7: replace in place; ctrl = new tab; cv-journeys: shift = range select
    row.onauxclick = e => { if (e.button === 1) { e.preventDefault(); rowOpen(nm, e); } };   // opentab REQ-6: middle = new tab
    row.oncontextmenu = e => noteMenu(e, nm);   // R9.4: bookmark toggle
    row.addEventListener("mousedown", e => treeDragStart(e, nm));   // R24.6: drag onto a folder row = move
    treeRows.set(nm, row);
    out.appendChild(row);
  }
}

/* goal cv-journeys: an image / PDF / audio / video row. Stock lists every file type it supports in the explorer,
   named without its extension and tagged with it (PNG, PDF, MP3, ...). Here the row is a DRAG SOURCE for a board
   (the file card): it carries data-file (never data-note: no note verb addresses it), opens no view for the
   types the app has none for (issue #44: a PDF opens the PDF view, openPdf) and is no move source (R24.6 moves notes). */
function fileRow(p, depth) {
  const row = document.createElement("div");
  row.className = "trow file";
  row.innerHTML = treeGuides(depth) + '<span class="tc"></span><span class="tn"></span><span class="ttag"></span>';
  const base = p.split("/").pop(), d = base.lastIndexOf(".");
  row.querySelector(".tn").textContent = d > 0 ? base.slice(0, d) : base;   // names never hit innerHTML
  row.querySelector(".ttag").textContent = d > 0 ? base.slice(d + 1).toUpperCase() : "";
  row.dataset.file = p;
  row.addEventListener("mousedown", e => treeDragStart(e, p, "file"));
  row.onclick = e => { if (treeClickEaten()) return; if (e.shiftKey && !e.ctrlKey && !e.metaKey) return treeRange(row); treeSelClear(); treeAnchor = p; if (Ed.isPdf(p)) openPdf(p, e); else if (Ed.isImg(p)) openImage(p, e); else if (Ed.isAudio(p)) openAudio(p, e); };   // shift = range select; issue #44: a PDF opens in the PDF view (ctrl = new tab); issue #102: an image opens in the image view; issue #140: a recording opens in the audio view; other types open no view
  const fvOpen = Ed.isPdf(p) ? openPdf : Ed.isImg(p) ? openImage : Ed.isAudio(p) ? openAudio : null;
  if (fvOpen) row.onauxclick = e => { if (e.button === 1) { e.preventDefault(); fvOpen(p, e); } };   // middle = new tab
  return row;
}

function canvasRow(p, depth) {
  const row = document.createElement("div");
  row.className = "trow cvfile";   // NOT "canvas": that is the board element's class (plugins.css .canvas = absolute)
  row.innerHTML = treeGuides(depth) + '<span class="tc"></span><span class="tn"></span><span class="ttag">CANVAS</span>';
  row.querySelector(".tn").textContent = p.split("/").pop().replace(/\.canvas$/i, "");   // names never hit innerHTML
  row.dataset.canvas = p;
  /* #169: a PLAIN click opens the board in the ACTIVE tab (stock 1.13.7: cfA*,cfB -> canvas:cfBoard,cfB; a 2nd click adds
     nothing); Ctrl/Cmd+click = a new tab right of the active one. CVR-A-090: the click a drag ends with is not an open; a
     board row is a range anchor, never a shift target. */
  row.onclick = e => { if (treeClickEaten()) return; treeSelClear(); treeAnchor = p; openCanvas(p, e && (e.ctrlKey || e.metaKey) ? "tab" : "here"); };
  row.onauxclick = e => { if (e.button === 1) { e.preventDefault(); openCanvas(p); } };
  row.oncontextmenu = e => canvasFileMenu(e, p);
  row.addEventListener("mousedown", e => treeDragStart(e, p));   // CVR-A-090: drag onto a folder row = move (cvMoveTo)
  return row;
}

/* issue #101 — EXPLORER INLINE RENAME (stock 1.13.7, recon-cv2 CVR-A-085): "Rename..." on an explorer
   row turns the row's NAME into an editor in the row, the name without its extension selected. No
   modal opens and no tab is opened or navigated (the old road opened the note in the focused tab and
   then the F2 prompt). Return and blur commit, Escape reverts. A note takes the ONE rename tail
   (renameThenAsk: move, then the Update links question; applyRename retitles every tab, follows the
   bookmark and repaints the tree), a canvas takes cvRetarget (every tab on it follows, CVR-A-086).
   The refusals are the inline title's (R34.12/R34.13): an illegal character or a taken name raises
   the notice and, on Return, the editor stays open with nothing moved. A "/" is refused, never a move.
   [exren:<vault path>|sel=<selected text>] is published while the editor is open. */
// (exRen is declared near the top of the file: renderTabs reads it, issue #142)
function exRenTok() {
  if (!exRen || !exRen.inp.isConnected) return "";
  const i = exRen.inp, sel = i.value.slice(i.selectionStart || 0, i.selectionEnd || 0);
  const c = s => String(s).replace(/[|\]]/g, "");
  // issue #142: the TAB-hosted editor publishes [tabren:] (same shape), so a tab rename is never read as a row rename;
  // issue #239: the plugin-view HEADER title editor publishes [hdrren:]
  return " [" + (exRen.tab ? "tabren" : exRen.hdr ? "hdrren" : "exren") + ":" + c(exRen.kind === "note" ? exRen.path + ".md" : exRen.path) + "|sel=" + c(sel) + "]";
}
/* issue #239 census [pvhdr:<i>:<title>@x,y|...] — per pane (document order) whose active plugin view shows a
   header title (views.js FileView): its painted text and client centre, so a driver clicks what it measured.
   Absent when no pane shows one. */
function pvHdrTok() {
  const out = [];
  let i = 0;
  for (const p of document.querySelectorAll("#main .pane")) {
    i++;
    for (const el of p.querySelectorAll(".os-pv:not([hidden]) > .view-header:not([hidden]) > .os-pvtitle")) {
      const r = el.getBoundingClientRect();
      if (r.width < 1 || r.height < 1) continue;
      const inp = el.querySelector(".exren"), s = (inp ? inp.value : el.textContent).replace(/[|\]@]/g, "");
      // the TEXT's centre (the title box spans the header): a click there lands on the name
      let cx = r.left + r.width / 2;
      try { if (!inp && el.firstChild) { const rg = document.createRange(); rg.selectNodeContents(el); const q = rg.getBoundingClientRect(); if (q.width > 0) cx = q.left + q.width / 2; } } catch (_) {}
      out.push(i + ":" + s + "@" + Math.round(cx) + "," + Math.round(r.top + r.height / 2));
    }
  }
  return out.length ? " [pvhdr:" + out.join("|") + "]" : "";
}
function exRenRow(kind, path) {
  if (kind === "note") return treeRows.get(path) || [...document.querySelectorAll("#tree .trow.note")].find(r => r.dataset.note === path) || null;
  return [...document.querySelectorAll("#tree .trow.cvfile")].find(r => r.dataset.canvas === path) || null;
}
function exRenStart(kind, path, at) {      // at (issue #142): {row, tn, tab, g} = host the editor in a TAB header, not the explorer row;
                                           // #239: at.hdr = a plugin view's header title, at.stem = select the name
                                           // before its last ".", at.caret = a caret offset (the click's place)
  exRenClose();
  const row = at ? at.row : exRenRow(kind, path), tn = at ? at.tn : row && row.querySelector(".tn");
  if (!tn) return false;
  const label = tn.textContent;            // what the host painted before the editor (restored on revert)
  const orig = kind === "note" ? path.split("/").pop() : path.split("/").pop().replace(/\.canvas$/i, "");
  const inp = document.createElement("input");
  inp.id = at ? (at.hdr ? "hdrren" : "tabren") : "exren"; inp.className = at ? (at.hdr ? "exren hdrren" : "exren tabren") : "exren"; inp.value = orig;
  inp.spellcheck = false; inp.autocomplete = "off";
  const stop = e => e.stopPropagation();   // the row's click opens, its mousedown drags: neither belongs to the editor
  inp.onclick = stop; inp.onmousedown = stop; inp.onauxclick = stop; inp.ondblclick = stop; inp.oncontextmenu = stop;
  inp.oninput = () => { exRenCheck(); updateTitle(); };
  inp.onselect = () => updateTitle();
  inp.onkeyup = () => updateTitle();       // the caret / selection moved: [exren:|sel=] follows
  inp.onkeydown = e => {
    e.stopPropagation();                   // a file name may contain any chord the R14 keymap owns
    if (e.key === "Enter") { e.preventDefault(); exRenCommit(false); }
    else if (e.key === "Escape") { e.preventDefault(); exRenClose(); }
  };
  inp.onblur = () => { if (exRen && exRen.inp === inp && !exRen.moving) exRenCommit(true); };   // moving: renderTabs re-hosting it
  tn.textContent = "";
  tn.appendChild(inp);
  row.classList.add("renaming");
  exRen = { path, kind, inp, tn, row, orig, label, tab: at ? at.tab || null : null, hdr: !!(at && at.hdr), moving: false };
  inp.focus();
  const dot = orig.lastIndexOf("."), cc = at && typeof at.caret === "number" ? Math.max(0, Math.min(at.caret, orig.length)) : -1;
  if (cc >= 0) inp.setSelectionRange(cc, cc);
  else if (at && at.stem && dot > 0) inp.setSelectionRange(0, dot);
  else inp.select();
  updateTitle();
  return true;
}
function exRenClose() {                    // revert the row to its label; nothing on disk moved
  const r = exRen;
  if (!r) return;
  exRen = null;                            // FIRST: removing a focused input may fire blur, which must find no editor
  r.row.classList.remove("renaming");
  if (r.inp.isConnected) r.tn.textContent = r.tab || r.hdr ? r.label : r.orig;
  if (noticeSrc === "exren") say("", "exren");
  updateTitle();
}
const exRenDir = p => (p.includes("/") ? p.slice(0, p.lastIndexOf("/") + 1) : "");
function exRenCheck() {                    // the inline title's refusals (titleCheck), stated in the notice
  if (!exRen) return true;
  const t = exRen.inp.value.replace(/[\r\n]+/g, " ").trim();
  let msg = "";
  if (t && TITLE_ILLEGAL.test(t)) msg = 'File name cannot contain any of these characters: \\ / : * ? " < > |';
  else if (t && t !== exRen.orig && exRen.kind === "note" && notesCache.includes(exRenDir(exRen.path) + t)) msg = "There's already a file with the same name";
  if (msg) { if (msg !== noticeTxt) say(msg, "exren"); return false; }
  if (noticeSrc === "exren") say("", "exren");
  return true;
}
async function exRenCommit(blur) {
  const r = exRen;
  if (!r) return;
  const t = r.inp.value.replace(/[\r\n]+/g, " ").trim();
  if (!t || t === r.orig) { exRenClose(); return; }        // empty or unchanged: revert, no rename (R34.14)
  if (!exRenCheck()) { if (blur) exRenClose(); return; }  // refused: Return keeps the editor, blur reverts it
  exRenClose();
  const dir = exRenDir(r.path);
  if (r.kind === "canvas") { await cvRetarget(r.path, dir + t + ".canvas"); return; }
  for (const h of groups()) {              // every pane showing the note lands its pending bytes before the move
    const at = h.active >= 0 ? h.tabs[h.active] : null;
    if (at && !at.kind && at.name === r.path) await flushSave(h);
    for (const tb of h.tabs) if (tb.kind === "unk" && pvNoteName(tb) === r.path) {   // #239: a board on the note lands its bytes too
      const v = pvViewOf(tb);
      if (v && typeof v.save === "function") try { await v.save(); } catch (e) { console.error("[plugin] save before rename:", e); }
    }
  }
  await renameThenAsk(r.path, dir + t);   // NAMES CARRY NO EXTENSION (R34.1 note)
}
/* the live plugin view of a plugin-view tab, or null */
function pvViewOf(t) {
  if (!t || t.kind !== "unk" || !PLG) return null;
  try { const l = PLG.app.workspace.getLeavesOfType(t.utype).find(x => x && x._t === t); return (l && l.view) || null; } catch (_) { return null; }
}
/* issue #239 — THE VIEW-HEADER TITLE RENAMES THE FILE (stock 1.13.7, black-box: a single click on an Excalidraw
   board's header title "Drawing.excalidraw" makes it an editable name, as on a note). views.js FileView paints
   the title and calls this on a click; the editor is the #101/#142 inline editor hosted in the title, the caret
   at the clicked character (stock places a caret, it selects nothing). A note-backed view commits as the note
   (renameThenAsk -> applyRename: disk, tabs, explorer, bookmarks, the Update links question); the refusals
   are the tab editor's. [hdrren:<vault path>|sel=<selected text>] is published while it is open. */
function pvTitleRename(view, e) {
  const t = view && view.leaf && view.leaf._t, f = view && view.file, el = view && view.titleEl;
  if (!t || !f || !el || !el.isConnected || el.querySelector(".exren")) return false;
  const p = String(f.path || "");
  if (!/\.md$/i.test(p)) return false;     // only a note-backed view renames through the note tail
  let caret = p.slice(0, -3).split("/").pop().length;   // no hit on the text (a click beside it): the caret at the end
  try {
    const cr = e && document.caretRangeFromPoint ? document.caretRangeFromPoint(e.clientX, e.clientY) : null;
    if (cr && cr.startContainer && el.contains(cr.startContainer)) caret = cr.startOffset;
  } catch (_) {}
  return exRenStart("note", p.slice(0, -3), { row: el, tn: el, tab: null, hdr: true, caret });
}

/* ---------- R24.6: DRAG A NOTE ONTO A FOLDER ROW TO MOVE IT ----------------
   THE SAME MOUSE MACHINE AS THE TABS, not a second convention: mousedown +
   window mousemove/mouseup, a 6px threshold, a #tabghost chip, drop targets
   resolved once per rAF frame against rects cached at drag start, and the
   commit wrapped in act(). HTML5 `dragstart`/dataTransfer is used NOWHERE in
   this codebase and is not introduced here; R31's drop-to-attach is an
   OS-level XDND delivered as the `drop-files` event and never sees a DOM drag,
   so the two cannot collide.

   NO LINKS ARE REWRITTEN AND NO PROMPT IS SHOWN — that is R24.6 itself
   ("links that still resolve are left untouched and no prompt is shown"), and
   it is true of THIS vault for a mechanical reason worth writing down:
   index.rs:367 resolves a wikilink by full relative path OR basename, so
   `[[Note]]` still resolves after `Note` becomes `sub/Note`. The only spelling
   a move can break is a FULL-PATH link (`[[old/Note]]`), and silently
   rewriting those vault-wide without asking is exactly the deleted ux-3
   behaviour (R32.5). So the move calls move_note — the EXISTING backend, which
   also carries the bookmark (move_note_in) — and stops. `update_links` keeps
   its two consented callers (R34's prompt and R34.8 consent) and gains none;
   there is no second rewriter in this feature, and the blast radius move_note
   returns is published in the census rather than acted on.

   Folder rows are drop TARGETS here, not drag sources: moving a folder is N
   moves with no atomicity and belongs with the folder-rename work (R24.5).  */
let treeEat = 0;                         // mark: a drag just ended, eat the click it generates
function treeClickEaten() {              // a completed drag must not also open/toggle the row
  const t = treeEat;
  treeEat = 0;                           // one click only, and stale marks expire by time:
  return !!t && performance.now() - t < 400;   // a drop on a FOLDER row generates no row click
}
/* goal cv-journeys: explorer multi-select, as stock 1.13.7 does it (measured black-box, docs/negctl-cv-journeys):
   Ctrl+click still opens a new tab (opentab), SHIFT+click selects the RANGE of file rows from the active file's
   row (the anchor; none = the clicked row) to the clicked row and opens nothing; any plain click or a navigation
   clears it. A drag that starts on a selected row carries the whole selection (dragManager.dragFiles) — a board
   lays one file card per file. Folder rows are never selected. */
let treeSel = [];                        // vault paths, in row order
let treeAnchor = null;                   // the last row plainly clicked (stock: the file it opened = the active file)
const treeRowPath = r => r.dataset.note != null ? wsPathOut(r.dataset.note) : r.dataset.canvas != null ? r.dataset.canvas : r.dataset.file != null ? r.dataset.file : null;
function treeSelClear() {
  if (!treeSel.length) return;
  treeSel = [];
  for (const r of document.querySelectorAll("#tree .trow.is-selected")) { r.classList.remove("is-selected"); delete r.dataset.selp; }
}
function treeRange(row) {
  if (!document.getElementById("tree-sel-css")) {   // the row style (stock: .is-selected, the selection tint)
    const st = document.createElement("style"); st.id = "tree-sel-css";
    st.textContent = "#tree .trow.is-selected { background: var(--nav-item-background-selected, var(--text-selection)) }";
    document.head.appendChild(st);
  }
  const rows = [...document.querySelectorAll("#tree .trow.note, #tree .trow.cvfile, #tree .trow.file")].filter(r => r.getClientRects().length > 0);
  let af = null;
  try { af = PLG && PLG.app.workspace.getActiveFile && PLG.app.workspace.getActiveFile(); } catch (_) {}
  const ap = af ? af.path : (cur() ? wsPathOut(cur()) : null);
  let a = treeAnchor != null ? rows.findIndex(r => treeRowPath(r) === treeAnchor) : -1;   // a board view is no FileView here: getActiveFile misses it
  if (a < 0) a = rows.findIndex(r => treeRowPath(r) === ap);
  const b = rows.indexOf(row);
  if (b < 0) return;
  if (a < 0) a = b;
  treeSelClear();
  for (const r of rows.slice(Math.min(a, b), Math.max(a, b) + 1)) { const p = treeRowPath(r); if (p == null) continue; r.classList.add("is-selected"); r.dataset.selp = p; treeSel.push(p); }
  updateTitle();                         // census [tsel:]
}
/* top5-func: the explorer drag and the plugins. Stock drags a note with an HTML5
   drag whose payload is app.dragManager.draggable for as long as the drag is up
   (Excalidraw reads draggable.type/.title/.files in its dragover/drop). This
   mouse machine stays the only drag here; while its chip is up the payload is
   dragManager.dragFile's own (same obsidian:// URL in a DataTransfer) and is
   cleared on release. A release that is no folder target over a PLUGIN view
   (.workspace-leaf-content) is offered to it as dragenter + dragover on the
   element under the cursor; only a view that ACCEPTS (cancels dragover, the
   HTML5 contract) gets the drop — anything else is the old "dropped on
   nothing", and the app's own panes never see a synthetic DOM drag. */
let treePlgDrag = null;
function treePlgDragStart(nm, kind) {        // cv-drop: kind true = a folder row (dragFolder payload); cv-journeys: "file" = a file row (nm is its vault path)
  if (!PLG || !PLG.app.dragManager) return null;
  const dir = kind === true;
  const f = PLG.app.vault.getAbstractFileByPath(dir || kind === "file" ? nm : wsPathOut(nm));
  if (!(f instanceof (dir ? PLG.X.TFolder : PLG.X.TFile))) return null;
  let dt;
  try { dt = new DataTransfer(); } catch (_) { return null; }
  const dm = PLG.app.dragManager;
  let data;
  try { data = dir ? dm.dragFolder({ dataTransfer: dt }, f, "file-explorer") : dm.dragFile({ dataTransfer: dt }, f, "file-explorer"); } catch (_) { return null; }
  dm.draggable = data;
  return { dt, data, end() { if (dm.draggable === data) dm.draggable = null; } };
}
function treePlgDragFiles(paths) {          // cv-journeys: a multi-row selection -> dragManager.dragFiles (every path a TFile, else no plugin payload)
  if (!PLG || !PLG.app.dragManager) return null;
  const fs = paths.map(p => PLG.app.vault.getAbstractFileByPath(p));
  if (!fs.length || fs.some(f => !(f instanceof PLG.X.TFile))) return null;
  let dt;
  try { dt = new DataTransfer(); } catch (_) { return null; }
  const dm = PLG.app.dragManager;
  let data;
  try { data = dm.dragFiles({ dataTransfer: dt }, fs, "file-explorer"); } catch (_) { return null; }
  dm.draggable = data;
  return { dt, data, end() { if (dm.draggable === data) dm.draggable = null; } };
}
function treePlgDrop(pd, ev) {
  try {
    if (!ev) return false;
    const el = document.elementFromPoint(ev.clientX, ev.clientY);
    if (!el || !el.closest(".workspace-leaf-content")) return false;
    const ini = { bubbles: true, cancelable: true, composed: true, clientX: ev.clientX, clientY: ev.clientY, screenX: ev.screenX, screenY: ev.screenY, dataTransfer: pd.dt };
    const fire = type => {
      const d = new DragEvent(type, ini);
      if (d.dataTransfer !== pd.dt) Object.defineProperty(d, "dataTransfer", { value: pd.dt });
      el.dispatchEvent(d);
      return d;
    };
    fire("dragenter");
    if (!fire("dragover").defaultPrevented) { fire("dragleave"); return false; }
    fire("drop");
    return true;
  } catch (e) { console.warn("[tree] plugin drop:", e); return false; }
  finally { pd.end(); }
}
function treeDragStart(e, nm, dir) {         // dir: true = a folder row, "file" = a file row (cv-journeys), else a note
  if (e.button !== 0) return;
  // top5-func: the press is this machine's, not WebKit's. Without this the travel selected text
  // across the panes, and the NEXT press on that selection started a native text drag that
  // swallowed the release (dragManager.draggable stayed set, the plugin view never got a drop).
  const own = ev => ev.preventDefault();
  document.addEventListener("selectstart", own, true);
  document.addEventListener("dragstart", own, true);
  const sx = e.clientX, sy = e.clientY;
  const base = nm.split("/").pop();
  const par = nm.includes("/") ? nm.slice(0, nm.lastIndexOf("/")) : "";
  let ghost = null, target = null, hl = null, zones = null, raf = 0, last = null, multi = null;
  let pz = null, pnd = null;               // issue #40: pane zones / the live pane decision (a note row only)
  const clearHl = () => { if (hl) { hl.classList.remove("drop-into"); hl = null; } };
  const step = () => {
    raf = 0;
    const ev = last;
    if (!ghost) {
      if (Math.abs(ev.clientX - sx) + Math.abs(ev.clientY - sy) < 6) return;
      ghost = document.createElement("div");
      ghost.id = "tabghost";
      // cv-journeys: a drag from a row of a multi-row selection carries the selection (no move: zones go)
      multi = treeSel.length > 1 && treeSel.includes(dir === "file" ? nm : dir === true ? null : wsPathOut(nm)) ? treeSel.slice() : null;
      ghost.textContent = multi ? multi.length + " files" : base;
      document.body.appendChild(ghost);
      dragTok = "-:" + ghost.textContent;   // a drag is UP with no destination yet
      treePlgDrag = multi ? treePlgDragFiles(multi) : treePlgDragStart(nm, dir);
      updateTitle();
      // rects cached ONCE (R20): a per-frame getBoundingClientRect over every
      // folder row is a layout read per mousemove on a 500-row explorer.
      // The tree box is LAST so a folder row always wins the hit test.
      zones = [...document.querySelectorAll("#tree .trow.folder")]
        .map(el => ({ el, f: el.dataset.folder, r: el.getBoundingClientRect() }))
        .filter(z => z.r.height > 0 && z.f != null);
      // issue #157: a NOTE / file row is its PARENT folder's zone (stock 1.13.7): over a sibling row of the
      // same folder there is no destination (nothing moves), over a root-level row it is the vault root.
      // Before, only the #tree box matched there, so a drop on a sibling moved the note to the ROOT.
      const fz = new Map(zones.map(z => [z.f, z.el]));
      for (const el of document.querySelectorAll("#tree .trow:not(.folder)")) {
        const p = el.dataset.note ?? el.dataset.canvas ?? el.dataset.file;
        const r = p == null ? null : el.getBoundingClientRect();
        if (!r || !(r.height > 0)) continue;
        const f = p.includes("/") ? p.slice(0, p.lastIndexOf("/")) : "";
        zones.push({ el: fz.get(f) || $("tree"), f, r });
      }
      zones.push({ el: $("tree"), f: "", r: $("tree").getBoundingClientRect() });   // the vault ROOT
      if (dir || multi) zones = [];      // cv-drop: a folder is no move source (R24.5) — only a plugin view takes it; nor is a selection
      if (!dir && !multi && !/\.canvas$/i.test(nm)) pz = nDropZones();   // issue #40: a note row can open on a pane
    }
    ghost.style.transform = "translate3d(" + (ev.clientX + 10) + "px," + (ev.clientY + 12) + "px,0)";
    let nt = null;
    for (const z of zones) {
      const r = z.r;
      if (ev.clientX < r.left || ev.clientX > r.right ||
          ev.clientY < r.top || ev.clientY > r.bottom) continue;
      if (z.f !== par) nt = z;            // the folder it is ALREADY in is not a destination
      break;
    }
    if ((nt ? nt.f : null) !== (target ? target.f : null)) {
      clearHl();
      if (nt) { hl = nt.el; hl.classList.add("drop-into"); }   // R24.6: the target is OUTLINED
      target = nt;
      // R24.6: the chip NAMES THE DESTINATION — and the census carries the same
      // sentence, so a phase asserts what the chip says instead of OCR'ing it.
      // ASCII arrow on purpose: this string travels through the window title.
      ghost.textContent = base + (target ? " -> " + (target.f || "vault root") : "");
      dragTok = (target ? (target.f || "/") : "-") + ":" + ghost.textContent;
      updateTitle();                     // ONLY on a target change — never per frame
    }
    if (pz) {                            // issue #40: no folder under the pointer -> a pane may take the note
      const nd = nDropShow(pnd, target ? null : nDropDecide(pz, ev.clientX, ev.clientY));
      if (nd !== pnd) { pnd = nd; if (!target) ghost.textContent = base + (pnd ? " -> " + nDropName(pnd) : ""); }
    }
  };
  const move = ev => { last = ev; if (!raf) raf = requestAnimationFrame(step); };
  const up = async ev => {
    window.removeEventListener("mousemove", move);
    window.removeEventListener("mouseup", up);
    document.removeEventListener("selectstart", own, true);
    document.removeEventListener("dragstart", own, true);
    if (raf) { cancelAnimationFrame(raf); raf = 0; if (last) step(); }
    const t = target;
    if (ghost) ghost.remove();
    clearHl();
    dragTok = "";
    const pn = pnd; pnd = nDropShow(pnd, null);   // issue #40: the pane decision at the release
    const pd = treePlgDrag; treePlgDrag = null;
    if (ghost && !t && pn) {             // issue #40: a pane took the note — a tab / split, never a move
      if (pd) pd.end();
      treeEat = 1;                       // the release is over a pane: no row click follows
      await nDropOpen(pn, nm);
      return;
    }
    if (ghost && !t && pd && treePlgDrop(pd, ev)) { treeEat = 1; updateTitle(); return; }   // a plugin view took it
    if (pd) pd.end();
    if (dir || multi) { if (ghost) treeEat = performance.now(); updateTitle(); return; }   // cv-drop: a folder (or a selection) dropped on nothing moves nothing
    // issue #157: a drag released with no destination (its own row, a sibling row) must not ALSO click
    // the row it ends on — stock's HTML5 drag never clicks. A real timestamp: treeClickEaten() is 400 ms
    if (!ghost || !t) { if (ghost) treeEat = performance.now(); updateTitle(); return; }   // plain click, or dropped on nothing
    treeEat = 1;                                   // the mouseup's click is not an "open this note"
    if (/\.canvas$/i.test(nm)) await cvMoveTo(nm, t.f);   // CVR-A-090: a canvas row moves through canvas_io
    else await moveNoteTo(nm, t.f);
  };
  window.addEventListener("mousemove", move);
  window.addEventListener("mouseup", up);
}

/* The commit. Refusals are the rename's refusals (say(), nothing moves) and
   the collision check is the same COURTESY the title rename does — what
   actually refuses is create_new/O_EXCL inside move_note_in, which no JS-side
   test of a 1000ms-stale cache can hold against another writer. */
async function moveNoteTo(nm, folder) {
  const base = nm.split("/").pop();
  const nn = folder ? folder + "/" + base : base;
  if (nn === nm) return;
  if (notesCache.includes(nn)) { say("There's already a file with the same name"); return; }
  await act("note_move", { to_root: !folder, depth: nn.split("/").length }, async () => {
    // the bytes of any open buffer of THIS note land before the file moves —
    // a debounced save that fires after the rename would write the old path
    for (const g of groups()) if (curOf(g) === nm) await flushSave(g);
    let blast;
    try { blast = await inv("move_note", { old: nm, new: nn }); }
    catch (err) { say(String(err && err.message || err)); updateTitle(); return; }
    await applyRename(nm, nn);        // tabs, history, MRU, bookmarks, tree — the ONE post-move choke point
    // [mv:<old>><new>/<files that link in>] — the radius is REPORTED, never
    // acted on (R24.6). A phase can assert "2 notes link here and were still
    // not touched", which is the whole claim.
    mvTok = nm + ">" + nn + "/" + ((blast && blast.files) || 0);
    updateTitle();
  });
}

// perf-index: with backlinks/search/graph served from RAM, rebuilding the
// 500-row explorer DOM on EVERY note open / tab switch became the largest
// remaining slice of note_open. The row set only changes when the folder or
// note list changes -> memoize on that signature and otherwise just move the
// .active highlight. R20: treeHighlight() is the zero-IPC half (tab switch /
// focus change); refreshTree() re-lists the vault (watcher, create, rename).
let treeSig = "", treeRows = new Map(), treeActive = null;
/* goal cvf-filecards CVR-B-037 (seam, coordinator grant 2026-10-26; cvf-media reuses it): a canvas file card that is the
   lone selection makes ITS file the active file while its board tab is the one showing — the explorer highlights its
   row and the status bar counts its backlinks. setCanvasActiveFile(vault path | null); the board hands it back with null.
   Bound to the tab it was set from, so a closed / switched-away board never leaves a stale active file behind. */
let cvAct = null;                        // { name: note name (no .md), tab }
const cvActName = () => { const g = state && fg(); const t = g && g.active >= 0 ? g.tabs[g.active] : null; return cvAct && t && cvAct.tab === t ? cvAct.name : null; };
function setCanvasActiveFile(p) {
  const g = state && fg(), t = g && g.active >= 0 ? g.tabs[g.active] : null;
  cvAct = p && t ? { name: wsPathIn(String(p)), tab: t } : null;
  treeHighlight();
  if (!g) return;
  if (cvAct) {
    const nm = cvAct.name;
    g.stWc.hidden = g.stCc.hidden = true;      // a board has no words of its own: the line is the card note's backlinks
    inv("backlinks", { name: nm }).then(bl => {
      if (cvActName() !== nm) return;
      g.stBl.textContent = bl.length + (bl.length === 1 ? " backlink" : " backlinks");
      g.status.hidden = false;
    }).catch(() => {});
  } else if (t && t.kind === "unk") g.status.hidden = true;   // back to the board: no status line (loadActive)
}
function treeHighlight() {
  const r = treeRows.get(cvActName() || cur()) || null;
  if (r === treeActive) return;
  treeSelClear();                        // cv-journeys: a navigation ends a multi-row selection (stock)
  if (treeActive) treeActive.classList.remove("active");
  if (r) r.classList.add("active");
  treeActive = r;
}
async function refreshTree() {
  const mediaP = inv("canvas_io", { op: "media", path: "" }).catch(() => []);   // goal cv-journeys: audio / video rows, in parallel
  const [folders, notes, imgs] =
    await Promise.all([inv("list_folders"), inv("list_notes"), inv("list_images")]);
  notesCache = notes;
  const media = await mediaP;
  mediaCache = Array.isArray(media) ? media : [];       // #116: audio embeds resolve against this (set with imgsCache: same memo key)
  imgsCache = imgs;                                     // R29: LP resolves image embeds against this
  const tree = $("tree");
  // goal canvas-core: .canvas files are listed only while the Canvas core plugin has the extension
  // registered (off = no view opens them, as a file type nothing handles is not listed)
  let canvases = [];
  cvLinkDirty();                                        // cvf-links: the canvas link model re-reads after a tree change
  if (CANVAS && CANVAS.isRegistered()) { try { canvases = await inv("canvas_io", { op: "list", path: "" }); } catch (_) { canvases = []; } }
  // goal cv-journeys: images + PDFs (list_images) and audio / video (canvas_io media) are listed too, as stock does
  const others =[...(imgs || []), ...(media || [])];
  const sig = folders.join("\n") + "\0" + notes.join("\n") + "\0" + canvases.join("\n") + "\0" + others.join("\n");
  if (sig === treeSig && tree.childElementCount) { treeHighlight(); return; }
  if (PLGVS && others.join("\n") !== treeSig.split("\0")[3]) await PLGVS();   // a new image (a paste, a drop) is a TFile before its card paints
  treeSig = sig; treeRows = new Map(); treeActive = null; treeSel = [];
  tree.innerHTML = "";
  renderNode(buildTree(folders, notes, canvases, others), "", 0, tree);
  treeHighlight();
}

/* ---------- editor + preview (per group) ---------- */
/* R17 EDITOR CORE: the model/view engine lives in ui/editor.js (Ed).
   v.lines[] is the model, .lp is ONE contenteditable with one row per source
   line, a keystroke patches the dirty rows only, and the hidden textarea
   g.editor is written FROM the model (Ed.sync) purely as the save bridge.
   The functions below are the thin main.js seam the rest of the app calls. */

// lp pane render. `activeL` >= 0 puts the caret at (activeL, col) and reveals
// that row's markers; `full` rebuilds every row (mode switch / note switch).
let lpMs = -1;                 // last completed render duration (census probe)
let edtBad = -1;               // R17 self test: 0 = renderer + token map round-trip clean
async function lpRender(g, activeL = -1, col = 0, full = false) {
  const t0 = performance.now();
  Ed.render(g, activeL, col, full || (g.view && g.view.note !== curOf(g)));
  lpMs = Math.round(performance.now() - t0);
  if (scHits(g).length) scMarks(g);        // R25.13f: the flash survives every re-render
  updateTitle();
}
function lpCommit(g) { if (g && g.view && g.view.lines) Ed.sync(g); }   // model -> save bridge
async function lpMove(g, line, col, why) {     // R18 span kept: caret move -> paint
  return act("lp_commit", { why, from: g.lpActive ? g.lpActive.l0 : -1, to: line,
                            note_lines: g.lpLines || 0 },
             () => { Ed.place(g, line, col); return Promise.resolve(); });
}
async function lpEdit(g, line, col) { await lpMove(g, line, col, "click"); }

// R20 (#8/#d): handlers resolve their group AT EVENT TIME from the DOM
// (pane._g) — a rendered view can move to another group (tab drag / split).
const gOf = el => { const p = el.closest(".pane"); return p ? p._g : null; };

/* R8.7 wikilink click: navigate in place, ctrl+click opens a new tab.
   Mousedown level + stopPropagation so the caret is not moved into the row. */
async function wikiClick(e, a) {
  if (e.button) return;                      // #37: only the primary button navigates; a right-click is the context menu
                                             // (on an unresolved link it used to run createNote and leave a file behind)
  e.preventDefault(); e.stopPropagation();
  const g = gOf(a);
  if (!g) return;
  const n = wikiTarget(a) || curOf(g), an = wikiAnchor(a);   // R10: [[#H]] = this note
  if (await cvLinkOpen(n, an)) return;      // cvf-links CVR-A-096: [[X.canvas]] opens the canvas, never makes X.canvas.md
  if (a.classList.contains("wiki-unresolved")) await createNote(n);
  if (modKey(e)) {                            // R6.4: new tab, same group
    await flushSave(g);
    // #171: the new tab goes DIRECTLY RIGHT of the active one (openNewTab's contract; stock 1.13.7 cfA*,cfB,cfC +
    // Ctrl+click [[cfD]] -> cfA,cfD*,cfB,cfC), not at the far end. No splice: the tabclose census counts those.
    const at = g.active >= 0 ? g.active + 1 : g.tabs.length, nt = mkTab(n);
    g.tabs.push(nt); g.tabs.copyWithin(at + 1, at); g.tabs[at] = nt;
    g.active = at;
    await loadActive(g);
    if (an) await navAnchor(g, an);
  } else navigate(g, n, an);
}
// S1 external link, live-preview side: SWALLOW only. The mousedown must not
// open the raw row under the link, and the webview must never navigate.
// Routing to the desktop browser has exactly ONE choke point — the capture-phase
// a.ext gate above, which preventDefaults both mousedown and click, counts
// [ext:N] and hands the HREF (only ever http(s) here; every other scheme renders
// with href="#") to open_external, where Rust check_external re-checks the
// scheme. This handler deliberately does NOT route: a second path would open the
// browser TWICE for one click, and it could not restore safety anyway (without
// the gate the anchor's own default navigation is what fires).
// It used to end with `if (a.dataset.url) openExt(a.dataset.url)` and openExt was
// DEFINED NOWHERE (introduced by 7cc7cb5, shipped in v0.6): a ReferenceError on a
// path that only ever ran for non-ext links, and only because the capture gate
// stops a.ext events before they reach here. Deleted rather than defined — a
// dangerous scheme (javascript:) is now unreachable by construction, not by
// listener ordering.
function extClick(e, a) {   // `a` unused: kept for the Ed.extClick(e, a) signature
  e.preventDefault(); e.stopPropagation();
}
// modeswitch opt5: did anything but the pane's own show/hide touch the retained
// reading DOM? applyMode flips #preview's inline display on every switch, and the
// opt2 observer counted that as a touch: every warm edit -> reading was a miss.
// Only a style attribute on #preview ITSELF is ignored; any other record (a child,
// a text, data-title, a class) still marks it dirty.
const pvTouched = (P, recs) => recs.some(r => r.target !== P || r.type !== "attributes" || (r.attributeName !== "style" && r.attributeName !== "class"));   // opt6: + the vkeep class flip
// #185 / #186: a write of ours into the reading DOM that must not mark it dirty (async math typesetting, async code highlighting):
// records pending from before (anyone else's) still count, the write's own are dropped
const pvQuiet = (P, fn) => {
  if (!P._pvObs) return fn();
  if (pvTouched(P, P._pvObs.takeRecords())) P._pvDirty = true;
  try { return fn(); } finally { P._pvObs.takeRecords(); }
};
async function preview(g, sw) {   // sw: called by setMode (the edit -> reading switch)
  const src = g.editor.value, P = g.preview;
  // modeswitch opt2: the reading DOM is RETAINED while the pane shows the edit
  // view, so edit -> reading with nothing changed re-shows it instead of a
  // render IPC + innerHTML + a full relayout. "Nothing changed" = every input
  // of Rust's render (the text, the note + image lists it resolves against,
  // strict line breaks) is the one this DOM was built from, AND no one touched
  // the DOM since (a MutationObserver: find marks, a callout fold, a reading-
  // view task tick all count) — any doubt is a miss, and a miss is the old path.
  const k = P._pvk;
  if (k && k.src === src && k.notes === notesCache && k.imgs === imgsCache && k.slb === slbOn
      && k.pp === (PPOST ? PPOST.gen : 0) && k.pg === (window.Props ? Props.gen : 0)
      && !P._pvDirty && !pvTouched(P, P._pvObs.takeRecords())) {
    g.pvLines = k.lines;
    mswpMark("render"); mswpMark("html"); mswpMark("blines"); mswpMark("wire");
    return;
  }
  P._pvk = null;
  // R35: the block -> source line map for THIS html, from the renderer's own
  // parser. Stored next to the html it describes and re-read on every render:
  // a stale map would scroll the reading view to the wrong block, which is
  // exactly the silent wrongness this feature exists to avoid (ssAnchor /
  // ssRestore refuse to act when its length does not match #preview's).
  // modeswitch: BOTH asks go out before the DOM write. Awaiting block_lines
  // AFTER innerHTML handed the event loop to WebKit, which laid out the whole
  // new document before the reply was read (measured: ~1 s of the 30k-line
  // switch billed to a pure parse).
  // modeswitch opt4: and ONE ask, not two. Rust runs sync commands one after
  // the other, so Promise.all bought no overlap (opt1: render 1253 + blines
  // 864 ms on 30k), and each ask shipped the whole note across the bridge
  // while the parse itself stays under 100 ms. render_view = render +
  // block_lines, same parser, same options, one transfer.
  // modeswitch opt5: on the switch, the pane must not show the OLD reading DOM
  // while Rust renders: applyMode just un-hid it, so WebKit laid out that stale
  // document (30k: ~1 s) during the await and then threw it away for the new
  // html (the cold first toggle, with an empty #preview, measured render 200 ms;
  // every later one 1150-1370 ms). Hidden until the new html is in; setMode
  // restores the scroll position after, so nothing visible is lost. Only on
  // the switch: an in-place re-render keeps its scrollTop.
  const hide = sw && P.firstChild && P.style.display !== "none";
  if (hide) P.style.display = "none";
  let [pvHtml, pvL] = await inv("render_view", { content: src });
  mswpMark("render");
  g.preview.innerHTML = pvHtml;
  if (hide && g.preview === P && isReading(g)) P.style.display = "";
  // pdfembed: the renderer emits an empty span.pdf-embed (data-* only); the
  // frame is built by the ONE builder live preview uses too (editor.js Ed.pdfFill).
  // After the un-hide (Ed.pdfSize reads clientWidth). Its async page loads write
  // into #preview after the observer is armed below, so a note with a PDF frame
  // marks the retained DOM dirty and the next switch takes the full render: the
  // pre-modeswitch path, never a stale view.
  for (const s of g.preview.querySelectorAll("span.pdf-embed")) Ed.pdfFill(s);
  for (const s of g.preview.querySelectorAll("span.audio-embed")) Ed.audioFill(s);   // #116: main.rs audio_html -> one <audio> (editor.js Ed.audioFill)
  cvEmbedFill(g.preview);                    // cv-vault CV-139: ![[X.canvas]] -> span.cv-embed (before the a.wiki wiring below)
  // #187: mermaid fences -> trust guard / diagram (ui/mermaid.js). A plugin that registered
  // its own "mermaid" code-block processor keeps them (PPOST below).
  if (window.Merm && !(Ed.cbHook && Ed.cbHook.has("mermaid"))) try { Merm.reading(g.preview); } catch (e) { console.error("[mermaid]", e); }
  mswpMark("html");
  // #119: the Properties block, read-only, above the body (visible mode); it maps to line 1
  { const pb = window.Props && Props.readingBlock(src); if (pb) { g.preview.insertBefore(pb, g.preview.firstChild); pvL = [1].concat(pvL); } }
  g.pvLines = pvL;
  mswpMark("blines");
  for (const a of g.preview.querySelectorAll("a.tag"))
    a.onclick = e => { e.preventDefault(); tagSearch(a.dataset.tag); };
  // stock reading-view wiki links are a.internal-link: themes scope their link styling to it (AnuPpuccin: no underline)
  for (const a of g.preview.querySelectorAll("a.wiki")) { a.classList.add("internal-link"); a.onclick = e => pvWikiClick(a, e); }
  // plug-top5: links a plugin renders AFTER this wiring (code-block processors: dataview's file links)
  // follow too — one delegated listener per preview element, only for links nobody wired
  if (!P._pvWiki) {
    P._pvWiki = true;
    P.addEventListener("click", e => {
      const a = e.target && e.target.closest && e.target.closest("a.wiki, a.internal-link");
      if (a && !a.onclick && P.contains(a)) pvWikiClick(a, e);
    });
  }
  // plugin-views item 7: plugin code-block / post processors over the fresh html. Before the
  // observer is armed, so their synchronous output is part of the retained DOM; async writes
  // later mark it dirty (the next switch re-renders). Not awaited: a slow plugin never holds the switch.
  if (PPOST) try { PPOST.run(P, curOf(g), g.active >= 0 ? g.tabs[g.active] : null, src, pvL).catch(e => console.error("[plugin] markdown processors:", e)); } catch (e) { console.error(e); }
  // #186: fenced code coloured by Prism (ui/codehl.js). After the processors (a fence they own is skipped).
  // Its synchronous part (pre.language-L, code.is-loaded) lands before the observer below; the token spans
  // come after Prism loads, written through pvQuiet so they do not count as a touch of the retained DOM.
  if (window.CodeHL) try { CodeHL.reading(P, fn => pvQuiet(P, fn)).catch(e => console.error("[codehl]", e)); } catch (e) { console.error(e); }
  // #185: $..$ / $$..$$ typeset by MathJax (ui/mathview.js). Its synchronous part (a $$ span becomes
  // div.math.math-block) lands before the observer below; the typeset output comes after MathJax loads,
  // written through pvQuiet so it does not count as a touch of the retained DOM.
  if (window.MathView) try { MathView.reading(P, fn => pvQuiet(P, fn)).catch(e => console.error("[math]", e)); } catch (e) { console.error(e); }
  // modeswitch opt2: arm the retained-DOM key. Our own innerHTML above is the
  // last write: drop its records synchronously, from here on any record = dirty.
  if (!P._pvObs) {
    P._pvObs = new MutationObserver(r => { if (pvTouched(P, r)) P._pvDirty = true; });
    P._pvObs.observe(P, { subtree: true, childList: true, attributes: true, characterData: true });
  }
  P._pvObs.takeRecords(); P._pvDirty = false;
  if (g.preview === P && g.editor.value === src)
    P._pvk = { src, notes: notesCache, imgs: imgsCache, slb: slbOn, lines: pvL, pp: PPOST ? PPOST.gen : 0, pg: window.Props ? Props.gen : 0 };
  mswpMark("wire");
}

// a wiki link click in the reading view, also for links a plugin rendered into it. plug-top5: a target
// written with its .md extension ([[Projects/Beta.md]], dataview's file links) is that note
// PR #33 review: a link with no data-note (one a plugin built: a.internal-link[data-href="Note#H"], or "#H" for
// this note) takes its note from the part of data-href before "#" and its anchor from the part after
function wikiTarget(a) {
  const n = a.dataset.note != null ? a.dataset.note : String(a.dataset.href || "").split("#")[0];
  return /[^/]\.md$/.test(n) ? n.slice(0, -3) : n;
}
function wikiAnchor(a) {
  if (a.dataset.anchor) return a.dataset.anchor;
  if (a.dataset.note != null) return "";
  const h = String(a.dataset.href || ""), i = h.indexOf("#");
  return i >= 0 ? h.slice(i + 1) : "";
}
async function pvWikiClick(a, e) {
  e.preventDefault();
  const g = gOf(a) || fg();                      // R20: event-time group (retained views move)
  const n = wikiTarget(a) || curOf(g), an = wikiAnchor(a);  // R10: [[#H]] = this note
  if (await cvLinkOpen(n, an)) return;          // cvf-links CVR-A-096: [[X.canvas]] opens the canvas
  if (a.classList.contains("wiki-unresolved"))   // R3.5: click creates the note
    await createNote(n);
  if (modKey(e)) {                               // R6.4: open in NEW TAB, same group
    await flushSave(g);
    // #171: the new tab goes DIRECTLY RIGHT of the active one (openNewTab's contract; stock 1.13.7 cfA*,cfB,cfC +
    // Ctrl+click [[cfD]] -> cfA,cfD*,cfB,cfC), not at the far end. No splice: the tabclose census counts those.
    const at = g.active >= 0 ? g.active + 1 : g.tabs.length, nt = mkTab(n);
    g.tabs.push(nt); g.tabs.copyWithin(at + 1, at); g.tabs[at] = nt;
    g.active = at;
    await loadActive(g);
    if (an) await navAnchor(g, an);
  } else navigate(g, n, an);
}

function scheduleSave(g) {
  // R26: an edit moves every match after it. Ed.after() re-renders the touched
  // rows (dropping their marks) and every edit path lands here, so this is where
  // an open bar re-scans. Guarded on `open` so the closed case — i.e. the whole
  // measured typing path (R18) — costs one property read and nothing else.
  if (g.find && g.find.open) fSync(g);
  // R25.13d/f: the search flash has NO timer and survives typing and undo. The
  // rows it was painted on were just rebuilt, so it is repainted here, at the
  // same choke point, from offsets Ed.replace already mapped through the edit.
  if (scHits(g).length) scMarks(g);
  // editsync (098): the File recovery modal is open -> hold the autosave (released on close), so an
  // edit typed right before Restore is merged on top of the restored version instead of racing it
  if (EdSync.held()) { clearTimeout(g.saveT); g.saveT = null; g.saveDl = null; g.saveHeld = true; return; }
  // save-maxwait: a pure trailing debounce never fires while keys keep arriving
  // < SAVE_MS apart, so a long burst sat in RAM until it ended (a crash mid-burst
  // lost all of it). The FIRST edit after a save arms a deadline; every later
  // edit still pushes the debounce, but never past that deadline. Idle (one edit)
  // is unchanged: deadline - now >= SAVE_MS, so the delay is SAVE_MS. Never
  // shorter than SAVE_MS, so a widened test debounce (F2) is not cut short.
  // The flush is the same saveBuf (queued, R11.3 merge, bytes = model now).
  const now = Date.now();
  if (!g.saveT || g.saveDl == null) g.saveDl = now + Math.max(SAVE_MAX_MS, SAVE_MS);
  clearTimeout(g.saveT);
  g.saveT = setTimeout(async () => {
    g.saveT = null; g.saveDl = null;
    await saveBuf(g);                       // R11.3: merge an external append instead of clobbering it
    // R18: only the READING pane needs the Rust renderer. This used to call
    // preview() on every debounced save, i.e. one full-note render IPC per
    // typing burst, into a #preview that is display:none in lp/source mode.
    // Entering reading mode renders it anyway (setMode / openNote / restore),
    // so the hidden refresh bought nothing and put Rust on the typing path.
    if (isReading(g)) preview(g);
    updateStatus(g);
  }, Math.max(0, Math.min(SAVE_MS, g.saveDl - now)));
}

/* ---------- status bar (R2.7, per group) ---------- */
async function updateStatus(g) {
  const t0 = g.active >= 0 ? g.tabs[g.active] : null, cvp = cvTabPath(t0);
  if (t0 && t0.kind === "unk" && !g.graphOn) {   // cvf-links CVR-A-097: a canvas tab's status bar = its backlink count
    if (!cvp) { g.status.hidden = true; return; }    // another plugin view (or a canvas not opened yet): no status
    g.stWc.style.display = g.stCc.style.display = "none";
    const k = (await cvCanvasBacklinks(cvp)).reduce((s, b) => s + b.n, 0);
    if (g.tabs[g.active] !== t0) return;
    g.stBl.textContent = k + (k === 1 ? " backlink" : " backlinks");
    g.status.hidden = false;
    return;
  }
  g.stWc.style.display = g.stCc.style.display = "";
  const n = curOf(g);
  if (!n || g.graphOn) { g.status.hidden = true; return; }
  g.stWc.hidden = g.stCc.hidden = false;      // cvf-filecards: a board card note hid them (setCanvasActiveFile)
  const v = g.editor.value;
  const w = (v.match(/\S+/g) || []).length;
  g.stWc.textContent = w + (w === 1 ? " word" : " words");
  g.stCc.textContent = v.length + (v.length === 1 ? " char" : " chars");
  // cvf-links CVR-A-099/100: the count is the linked MENTIONS (a source's link lines) + the canvases' links
  const [bl, cvb] = await Promise.all([inv("backlinks_ctx", { name: n }), cvBacklinks(n)]);
  const k = bl.reduce((s, b) => s + Math.max(1, b.lines.length), 0) + cvb.reduce((s, c) => s + c.cards, 0);
  g.stBl.textContent = k + (k === 1 ? " backlink" : " backlinks");
  g.status.hidden = false;
}

/* ---------- [[ autocomplete (R3.4) ---------- */
let notesCache = [], acItems = [], acSel = 0, acStart = -1, acKind = "n";
/* R29: the live-preview engine's image list — the SAME list the Rust renderer
   resolves against (`list_images` hands out `Index::images()` verbatim), so the
   two engines cannot disagree about what `![[pic.png]]` names (R29.7). Loaded
   with notesCache in refreshTree(); R29.11 (an image added while the vault is
   open) is a known gap on BOTH sides, not a JS one. */
let imgsCache = [];
let mediaCache = [];   // #116: the audio / video files (canvas_io media) audio embeds resolve against (editor.js Ed.audioRel)

function hideAc() {
  const was = acItems.length;
  for (const g of groups()) g.acEl.hidden = true;
  acItems = []; acStart = -1;
  if (was) updateTitle();
}

function fuzzy(q, s) {  // lower score = better; -1 = no match
  q = q.toLowerCase();
  const l = s.toLowerCase();
  if (!q) return 0;
  const i = l.indexOf(q);
  if (i >= 0) return i;                  // substring: rank by position
  let pos = 0;                           // subsequence fallback
  for (const c of q) {
    pos = l.indexOf(c, pos);
    if (pos < 0) return -1;
    pos++;
  }
  return 1000;
}
/* #346: the characters fuzzy() matched, as [start, end) ranges over s (adjacent
   characters merged) — the SAME rule as fuzzy(): the first substring hit, else the
   greedy subsequence. [] = nothing to mark (empty query or no match). */
function fuzzySpans(q, s) {
  q = q.toLowerCase();
  const l = s.toLowerCase();
  if (!q) return [];
  const i = l.indexOf(q);
  if (i >= 0) return [[i, i + q.length]];
  const out = [];
  let pos = 0;
  for (const c of q) {
    pos = l.indexOf(c, pos);
    if (pos < 0) return [];
    const last = out[out.length - 1];
    if (last && last[1] === pos) last[1] = pos + 1; else out.push([pos, pos + 1]);
    pos++;
  }
  return out;
}
/* #346: a suggestion title with stock's match markup — the matched runs are
   <span class="suggestion-highlight"> (bold), the rest plain text nodes, so
   textContent (what the census reads) stays the bare label. */
function fuzzyLabel(el, q, s) {
  let at = 0;
  for (const [a, b] of fuzzySpans(q, s)) {
    if (a > at) el.appendChild(document.createTextNode(s.slice(at, a)));
    const m = document.createElement("span"); m.className = "suggestion-highlight"; m.textContent = s.slice(a, b);
    el.appendChild(m);
    at = b;
  }
  if (at < s.length) el.appendChild(document.createTextNode(s.slice(at)));
}

// R12: the field being typed in — the lp raw row when one is open (source +
// live preview both edit there now), else the hidden model textarea
const acField = g => (g.view && g.view.lines ? Ed.field(g) : g.editor);   // R17: a textarea-shaped view of the model
function acContext(g) {  // caret inside an unclosed [[ on one line?
  const ed = acField(g);
  // gh #43 review (PR #53): a pair char typed over a selection wraps it and keeps the inner
  // text selected ([[sel]]); stock opens no suggester over a selection, and accepting one here
  // replaced [[ .. selection end, leaving the wrapper's ]] behind -> [[name]]]]
  if (ed.selectionStart !== ed.selectionEnd) return null;
  const upto = ed.value.slice(0, ed.selectionStart);
  const a = upto.lastIndexOf("[[");
  if (a < 0) return null;
  const frag = upto.slice(a + 2);
  if (frag.includes("]]") || frag.includes("\n")) return null;
  return { start: a, q: frag };
}

function caretXY(g) {    // R17: the real caret rect, relative to the pane
  return Ed.caretXY(g);
}

async function showAc(g) {
  const ctx = acContext(g);
  if (!ctx) return hideAc();
  const hi = ctx.q.indexOf("#");
  if (hi >= 0) {
    // R10.4: [[note#  -> that note's headings (level badge); [[note#^ -> its
    // existing block ids. [[#  = the current note. Id generation for id-less
    // blocks is LATER.
    const note = ctx.q.slice(0, hi), frag = ctx.q.slice(hi + 1);
    const target = note ? notesCache.find(n => n === note || n.endsWith("/" + note)) : curOf(g);
    if (!target) return hideAc();
    const text = target === curOf(g) ? g.editor.value : await inv("read_note", { name: target });
    const now = acContext(g);                 // keystrokes raced the read: stale, let the next call draw
    if (!now || now.q !== ctx.q) return;
    if (frag.startsWith("^")) {
      acKind = "b";
      acItems = text.split("\n")
        .map(l => (l.trimEnd().match(/ \^([A-Za-z0-9-]+)$/) || [])[1]).filter(Boolean)
        .filter(id => fuzzy(frag.slice(1), id) >= 0)
        .map(id => ({ ins: note + "#^" + id, label: "^" + id, badge: "" }));
    } else {
      acKind = "h";
      acItems = tocHeadsOf(text).filter(h => fuzzy(frag, h.text) >= 0)
        .map(h => ({ ins: note + "#" + h.text, label: h.text, badge: "H" + h.level }));
    }
    acItems = acItems.slice(0, 8);
  } else {
    acKind = "n";
    acItems = notesCache
      .map(n => [fuzzy(ctx.q, n), n])
      .filter(([s]) => s >= 0)
      .sort((a, b) => a[0] - b[0] || a[1].localeCompare(b[1]))
      .slice(0, 8)
      .map(([, n]) => ({ ins: n, label: n, badge: "" }));
  }
  acStart = ctx.start;
  if (!acItems.length) return hideAc();
  acSel = 0;
  const box = g.acEl;
  box.innerHTML = "";
  acItems.forEach((it, i) => {
    const d = document.createElement("div");
    d.textContent = it.label;
    if (it.badge) { const b = document.createElement("span"); b.className = "acb"; b.textContent = it.badge; d.appendChild(b); }
    if (i === acSel) d.className = "sel";
    d.onmousedown = e => { e.preventDefault(); acInsert(g, it.ins); };
    box.appendChild(d);
  });
  const [x, y] = caretXY(g);
  box.style.left = Math.max(0, Math.min(x, g.content.clientWidth - 200)) + "px";
  box.style.top = Math.min(y, g.content.clientHeight - 60) + "px";
  box.hidden = false;
  updateTitle();
}

function acInsert(g, name) {   // R17: the [[ completion goes through the model
  Ed.acInsert(g, acStart, name);
  hideAc();
}

function acKeydown(g, e) {
  if (g.acEl.hidden) return;
  if (e.key === "ArrowDown" || e.key === "ArrowUp") {
    e.preventDefault(); e.stopPropagation();
    acSel = (acSel + (e.key === "ArrowDown" ? 1 : acItems.length - 1)) % acItems.length;
    [...g.acEl.children].forEach((d, i) => d.className = i === acSel ? "sel" : "");
  } else if (e.key === "Enter" || e.key === "Tab") {
    e.preventDefault(); e.stopPropagation();
    acInsert(g, acItems[acSel].ins);
  } else if (e.key === "Escape") {
    e.stopPropagation();
    hideAc();
  }
}

/* ---------- commands + keymap (target the focused group) ---------- */
async function cmdNewNote() {                // new note in a NEW tab of the focused group
  if (!state) return;
  const g = fg();
  await flushSave(g);
  // F4: "Untitled-" + Date.now() % 10000 repeats exactly every 10s, so the old
  // create could silently eat a note from ten seconds ago. create_note REFUSES;
  // on a collision we pick another name instead of clobbering.
  let name = "Untitled-" + Date.now() % 10000;
  let r = await createNote(name);
  for (let i = 2; r === "exists" && i < 100; i++) {
    name = "Untitled-" + Date.now() % 10000 + "-" + i;
    r = await createNote(name);
  }
  if (r !== "ok") return;                    // no tab for a note that is not on disk
  g.tabs.push(mkTab(name));
  g.active = g.tabs.length - 1;
  await loadActive(g);
}
async function cmdSave() {                   // force save, no debounce
  if (!state) return;
  const g = fg();
  const t = g.active >= 0 ? g.tabs[g.active] : null;
  if (t && t.kind === "unk") {               // a plugin view's tab: its own save() (TextFileView), never the note buffer
    if (PVHOST && PVHOST.save) try { await PVHOST.save(g, t); } catch (e) { console.error("[plugin] save current file:", e); }
    return;
  }
  lpCommit(g);
  const n = curOf(g);
  if (!n) return;
  clearTimeout(g.saveT); g.saveT = null;
  await saveBuf(g);
  await preview(g);
  await updateStatus(g);
}
async function cmdCloseTab() {
  if (state && fg().active >= 0) await closeTab(fg(), fg().active, "user-close", "cmdCloseTab");
  else if (state && emptyLeaf(fg())) await closeEmptyLeaf(fg(), "cmdCloseTab");   // #242: Ctrl+W on the empty leaf
}
async function cmdNewTab() {       // R5.3 ctrl+t — v1: new tab on the current note
  if (!state) return;              // (no empty-tab state yet; graph tabs no-op)
  const g = fg();
  const n = curOf(g);
  if (!n) return;
  await flushSave(g);
  g.tabs.push(mkTab(n));
  g.active = g.tabs.length - 1;
  await loadActive(g);
}
async function cmdCycleTab(d) {    // R5.3 ctrl+(shift+)tab — cycle in focused group
  const g = fg();
  const len = g.tabs.length;
  if (len < 2) return;
  await switchTab(g, (g.active + d + len) % len);
}
async function cmdJumpTab(n) {     // R5.3 ctrl+1..9 — tab n; 9 = last
  const g = fg();
  const len = g.tabs.length;
  if (!len) return;
  const i = n === 9 ? len - 1 : n - 1;
  if (i < len) await switchTab(g, i);
}

/* ---------- m5: shared fuzzy modal — quick switcher (Ctrl+O) + command
   palette (Ctrl+P). One component; item source decides the kind.
   census [modal:qs|cp] while open. ---------- */
let modalKind = null, mdItems = [], mdSel = 0, mdSrc = null, qsModal = null;   // qsModal: the switcher's QuickSwitcherModal
let mruList = [];                    // per-session note-use order, newest first
function mruTouch(name) {
  const i = mruList.indexOf(name);
  if (i >= 0) mruList.splice(i, 1);
  mruList.unshift(name);
}
function qsItems() {                 // switcher source: MRU first, rest a-z, then the vault's canvases
  const rest = notesCache.filter(n => !mruList.includes(n)).sort();
  return [...mruList.filter(n => notesCache.includes(n)), ...rest].map(n => ({
    label: n, hint: "",
    run: async ev => {               // Enter = focused group; Ctrl+Enter = new tab
      if (modKey(ev)) {
        const g = fg();
        // #171: right of the active tab, like Ctrl+click on a link (stock 1.13.7 cfA,cfD*,cfB,cfC)
        const at = g.active >= 0 ? g.active + 1 : g.tabs.length, nt = mkTab(n);
        g.tabs.push(nt); g.tabs.copyWithin(at + 1, at); g.tabs[at] = nt; g.active = at;
        await loadActive(g);
      } else await openInTab(n);
    },
  })).concat(qsCanvases.map(p => ({  // CVR-A-067: a .canvas row is the board's vault path; Enter opens the board, never a note
    label: p, hint: "", canvas: true,
    run: async () => { await openCanvas(p); },
  })));
}
/* CVR-A-067: the canvases the switcher offers, read when it opens (canvas_io list; empty while the Canvas
   core plugin is off, as the explorer lists none then). */
let qsCanvases = [];
async function qsCanvasList() {
  if (!CANVAS || !CANVAS.isRegistered()) return [];
  try { return (await inv("canvas_io", { op: "list", path: "" })).slice().sort(); } catch (_) { return []; }
}
const qslSafe = s => String(s).replace(/[|\]\[]/g, "_");
CENSUS.push(() => modalKind === "qs" ? " [qsl:" + mdItems.map(it => qslSafe(it.label)).join("|") + "]" : "");   // cvf-explorer CVR-A-067: the switcher's offered rows, in order
CENSUS.push(() => " [tabt:" + groups().map(g => [...g.tabsEl.querySelectorAll(".tab .t")].map(e => e.textContent.replace(/[[\]|;]/g, "")).join(";")).join("|") + "]");   // cvf-explorer CVR-A-086: the painted tab titles, per pane (";" between tabs, "|" between panes)
/* gh-icons census BEGIN — phase ghicons (#18 #20 #21). Read-only DOM probe, published every refresh.
   [ghe:<n>[:<root>/<text>;...]] = text nodes carrying an emoji / pictograph code point
   (U+1F300-1FAFF, U+2600-27BF, U+1F000-1F2FF) inside an ICON surface: ribbon, sidebar tab
   headers + toolbars, tab bars (tab headers + view-header actions), status bar, open menus,
   canvas controls/toolbars/menus, every button. <root> = the surface (id, or first class,
   + data-menu for a tagged menu) so a phase can exclude an exact label, never a range.
   [ghlk:<pane>.<tab>=<svg|emoji|->:<title>;...|...] = each tab's link mark: svg = a .lk marker
   holding an <svg>, emoji = a pictograph in the painted title, - = neither.
   [ghw:L=<left>,<right>:<x>+<w>,...|R=...] = the sidebar boxes and their tab-header buttons
   (#21), [ghdv:l=<x>,<y>|r=<x>,<y>] = the resize dividers' centres (a driver drags them). */
const GH_EMO = /[\u{1F300}-\u{1FAFF}\u{2600}-\u{27BF}\u{1F000}-\u{1F2FF}]/u;
const GH_SURF = "#ribbon, #stabs, #rtabs, #bar, #bmbar, #sbar, #hkclear, .tabbar, .ctxmenu, .menu, .canvas-controls, " +
  ".canvas-selection-toolbar, .canvas-selection-palette, .canvas-card-menu, .canvas-settings-menu, " +
  ".canvas-edge-toolbar, .canvas-edge-menu, button, [role=button], [role=menuitem]";
const ghClean = s => Array.from(s.replace(/[[\]|;]/g, " ").replace(/\s+/g, " ").trim()).slice(0, 40).join("");
const ghRoot = r => (r.id || (r.classList && r.classList[0]) || r.tagName.toLowerCase()) + (r.dataset && r.dataset.menu ? "." + r.dataset.menu : "");
CENSUS.push(() => {
  const seen = new Set(), bad = [];
  for (const r of document.querySelectorAll(GH_SURF)) {
    const w = document.createTreeWalker(r, NodeFilter.SHOW_TEXT);
    for (let n = w.nextNode(); n; n = w.nextNode()) {
      if (seen.has(n)) continue;
      seen.add(n);
      if (GH_EMO.test(n.nodeValue)) bad.push(ghRoot(r) + "/" + ghClean(n.nodeValue));
    }
  }
  const lk = groups().map((g, i) => [...g.tabsEl.querySelectorAll(".tab")].map((d, j) => {
    const t = d.querySelector(".t"), txt = t ? t.textContent : "";
    const st = d.querySelector(".lk svg") ? "svg" : GH_EMO.test(txt) ? "emoji" : "-";
    return (i + 1) + "." + (j + 1) + "=" + st + ":" + ghClean(txt);
  }).join(";")).join("|");
  const side = (k, s, h) => {
    const e = document.getElementById(s), b = e && e.getBoundingClientRect();
    if (!e || e.hidden || !b.width) return "";
    return k + "=" + Math.round(b.left) + "," + Math.round(b.right) + ":" + [...document.querySelectorAll("#" + h + " .stab:not([hidden])")]
      .map(x => { const r = x.getBoundingClientRect(); return Math.round(r.left) + "+" + Math.round(r.width); }).join(",");
  };
  const dv = (k, id) => {
    const e = document.getElementById(id), b = e && e.getBoundingClientRect();
    return e && !e.hidden && b.width ? k + "=" + Math.round(b.left + b.width / 2) + "," + Math.round(b.top + b.height / 2) : "";
  };
  return " [ghe:" + bad.length + (bad.length ? ":" + bad.join(";") : "") + "] [ghlk:" + lk + "]" +
    " [ghw:" + [side("L", "side", "stabs"), side("R", "rside", "rtabs")].filter(Boolean).join("|") + "]" +
    " [ghdv:" + [dv("l", "ldiv"), dv("r", "rdiv")].filter(Boolean).join("|") + "]";
});
/* gh-icons census END */
/* listtoggle A3 (found by the gate phase, not by reading): the palette input
   TAKES the DOM selection, so a palette command that reads the editor
   selection (Ed.sel) found none and was a silent no-op — "Toggle bullet list"
   run from Ctrl+P changed no byte. Obsidian runs palette commands against the
   selection the editor had when the palette opened (evidence/q02-bullet.txt:
   select 3 lines, palette, all 3 toggled). So snapshot it at open and put it
   back, anchor and focus, just before a command RUNS. Escape is unchanged. */
let mdEdSel = null;
function edSelSnap() {
  if (!edEditable()) return null;
  const g = fg(), s = Ed.sel(g);
  if (!s) return null;
  const f = Ed.focusPos(g);
  const back = f && f.l === s.a.l && f.c === s.a.c && !s.empty;   // selection made upward
  return { g, t: g.tabs[g.active], anc: back ? s.b : s.a, foc: back ? s.a : s.b };
}
function edSelRestore(r) {
  const g = fg();
  if (!r || g !== r.g || g.tabs[g.active] !== r.t || !edEditable()) return;
  Ed.place(g, r.anc.l, r.anc.c);
  if (r.anc.l !== r.foc.l || r.anc.c !== r.foc.c) Ed.extendTo(g, r.foc.l, r.foc.c);
}
async function mdRun(it, e) {
  const r = mdEdSel, k = modalKind; mdEdSel = null;
  closeModal();
  edSelRestore(r);
  const v = await it.run(e);
  if (k === "qs") qsFocusEd();
  return v;
}
function openModal(kind, src) {
  mdEdSel = kind === "cp" ? edSelSnap() : null;   // BEFORE minput.focus() takes the selection
  modalKind = kind; mdSrc = src;
  $("minput").value = "";
  $("minput").placeholder = kind === "qs" ? (qsCreateOff ? "Open note..." : "Find or create a note...") : kind === "wsl" ? "Type the name of a workspace layout..." : "Run command...";
  qsFoot(kind === "qs");
  $("modal").hidden = false;
  mdFilter();
  $("minput").focus();
  updateTitle();
}
function closeModal() {
  if (!modalKind) return;
  modalKind = null;
  mdNew = "";
  if (PLG && qsModal) PLG.app.keymap.popScope(qsModal.scope);
  $("modal").hidden = true;
  updateTitle();
}
/* The open switcher / palette keeps the keyboard (gate phases excaltheme + excren, 097 T2). A view that
   focuses ITSELF while the modal is open took every key: the Excalidraw board mounts late (the boot note is
   swapped to the excalidraw view after the plugin loads) and its container autofocuses, so the typed query,
   Return and Escape all went into the drawing ([mdq:] empty, eye-dropper opened) and [modal:qs] stayed up.
   Stock 1.13.7, black box (CDP: .excalidraw .focus() while the switcher is open): activeElement is back on
   .prompt-input within 0.3 s, the typed "Home" lands in the prompt and Return opens it. So a focus that
   lands outside the modal is handed back to its input — not one inside another layer (a plugin modal, a
   menu, the settings window), and never once the modal is closed. */
document.addEventListener("focusin", e => {
  const m = $("modal"), t = e.target;
  if (!modalKind || m.hidden || !t || m.contains(t)) return;
  if (t.closest && t.closest(".modal-container, .menu, .ctxmenu, #settings")) return;
  setTimeout(() => {
    const a = document.activeElement;
    if (modalKind && !m.hidden && !(a && (m.contains(a) || (a.closest && a.closest(".modal-container, .menu, .ctxmenu, #settings")))))
      $("minput").focus({ preventScroll: true });
  }, 0);
}, true);
function mdFilter() {
  const q = $("minput").value.trim();
  mdItems = mdSrc().map((it, i) => [fuzzy(q, it.label), i, it])
    .filter(([s]) => s >= 0)
    .sort((a, b) => a[0] - b[0] || a[1] - b[1])  // ties keep source (MRU) order
    .slice(0, modalKind === "cp" ? Infinity : 10)   // plug-val: stock lists EVERY matching command (scrolls); the switcher keeps 10
    .map(([, , it]) => it);
  mdSel = 0;
  renderModal();
}
/* C4 (R5.1): the switcher's dead end. A query that matches no note used to
   paint the single dead word "No matches" — the only move left was Escape and
   Ctrl+N with the name retyped. Obsidian creates the note on Shift+Enter and opens
   it, so offer that action here.
   GATED ON kind "qs": renderModal() is SHARED with the COMMAND PALETTE
   ([modal:cp], mdSrc = cmdItems), where "create a note" is not an answer to an
   unknown COMMAND. mdNew is the affordance's name ("" = not offered) and is
   published as [mdnew:<name>] so the smoke asserts the affordance itself, not
   an OCR of its label. */
let mdNew = "";
/* Creation from the switcher goes through the SHARED createNote helper (whose
   body is now EMPTY — feedback #20: a new note is a zero-byte file and the big
   title is the filename, rendered) — there is deliberately no second creation
   path. It CANNOT overwrite: the backend uses create_new(2),
   the kernel's atomic exists-check, and createNote maps that to "exists" and
   returns without writing a byte.
   The real hazard here is CASE. fuzzy() lowercases both sides, so "ideas"
   matches "Ideas" and the affordance never appears — but on a case-sensitive
   filesystem createNote("ideas") would cheerfully lay a SECOND file down next
   to Ideas.md and open the empty one, which reads as "my note lost its
   contents". So resolve the typed name against the tree case-insensitively
   FIRST and open the note that is already there. */
/* goal qscreate (stock 1.13.7 recon, /workspace/goal/qscreate/notes/stock.md):
   WHERE the note lands is the backend's qs_new_name (src-tauri/src/qscreate.rs:
   app.json newFileLocation root|current|folder, '/' = root-relative path, '#…'
   cut, '\ :' refused with stock's notice). HOW it opens is the chord:
   "cur" = the focused tab (Enter / Shift+Enter), "tab" = a new tab
   (Ctrl[+Shift]+Enter), "right" = a new split to the right (Ctrl+Alt+Enter). */
let qsCreateOff = false;   // negctl-qscreate seam: true = the pre-goal root-only, Shift-only create
async function qsOpenHow(n, how) {
  if (how === "right") await splitWith(fg(), "row", mkTab(n));
  else if (how === "tab") await openNewTab(n);
  else if (qsCreateOff) await openInTab(n);
  else await rowOpen(n);                // stock c03: Enter REPLACES the current tab (pinned -> new tab)
  qsFocusEd();
}
/* A note opened from the switcher takes the keyboard, like stock (Ctrl+O, name,
   Enter, type): closeModal hides #minput, which leaves focus on <body>, and no
   open path (openInTab / rowOpen REQ-4 / navigate / splitWith) focuses the editor.
   Edit modes only (both render in g.lp); reading view and non-note views keep it.
   Never while the inline title is open: the rename surface owns the keyboard. */
function qsFocusEd() {
  if (titleEditing()) return;
  const g = state && fg(); const t = g && g.active >= 0 ? g.tabs[g.active] : null;
  if (t && !t.kind && isLp(t.mode) && g.lp && g.lp.isConnected) g.lp.focus({ preventScroll: true });
}
function qsActiveNote() {
  const g = state && fg(); const t = g && g.active >= 0 ? g.tabs[g.active] : null;
  return t && !t.kind ? t.name : null;
}
async function qsCreateNote(name, how = "cur") {
  const ci = s => notesCache.find(n => n.toLowerCase() === s.toLowerCase());
  let hit = ci(name);
  if (hit) return await qsOpenHow(hit, how);   // the typed name IS a note (stock c13): open it, no file
  let target = name;
  if (!qsCreateOff) {
    try { target = await inv("qs_new_name", { query: name, active: qsActiveNote() }); }
    catch (e) { const m = errStr(e); if (m) say(m, "qs"); return; }   // stock c11: notice, no file
    hit = ci(target);
    if (hit) return await qsOpenHow(hit, how);
  }
  const r = await createNote(target);
  if (r === "err") return;              // no tab for a note that is not on disk
  await qsOpenHow(target, how);         // "exists" (racing writer) -> open it, untouched
}
const QS_FOOT = [["↑↓", "to navigate"], ["↵", "to open"], ["ctrl ↵", "to open in new tab"],
  ["ctrl alt ↵", "to open to the right"], ["shift ↵", "to create"], ["esc", "to dismiss"]].map(([command, purpose]) => ({ command, purpose }));
function qsFoot(on) {                   // stock's static instructions row (r1 c00..c02), switcher only
  const f = $("mfoot");
  if (!f) return;
  f.hidden = !on || qsCreateOff;
  if (!f.hidden) qsModal.setInstructions(QS_FOOT);   // every open: a plugin's addition lasts one open, as stock
}
/* audit #10 (measured on the 20k-embed note): one title publish costs ~170 ms
   when the note in live preview is huge (the census reads layout across the
   page), and the switcher republished on EVERY keystroke — typing a 9-letter
   name queued ~3 s of census work and Return waited behind it. Coalesce the
   per-keystroke republish 30 ms, the same shape Ed.census() and the reading
   view's selectionchange use: [mdnew:] still lands, once per burst. Opening
   and closing the modal still publish synchronously. */
let mdTitleT = null;
function mdTitleSoon() {
  if (!CENSUS_ON) return;        // census-gate: only republishes [mdnew:]
  if (mdTitleT) return;
  mdTitleT = setTimeout(() => { mdTitleT = null; updateTitle(); }, 30);
}
function renderModal() {
  const box = $("mlist");
  box.innerHTML = "";
  const nq = modalKind === "qs" ? $("minput").value.trim() : "";
  mdNew = !mdItems.length && nq ? nq : "";
  if (!mdItems.length) {
    const d = document.createElement("div");
    if (mdNew) {
      d.className = "mrow sel";
      // stock r1 c01: the row IS the typed text, hint "Enter to create" (accent)
      const l = document.createElement("span"); l.textContent = qsCreateOff ? 'Create "' + mdNew + '"' : mdNew;
      const h = document.createElement("span"); h.className = "mhint mcreate"; h.textContent = qsCreateOff ? "Shift+Enter" : "Enter to create";
      d.append(l, h);
      d.onmousedown = async e => { e.preventDefault(); const n = mdNew; closeModal(); await qsCreateNote(n, modKey(e) ? (e.altKey ? "right" : "tab") : "cur"); };
    } else { d.className = "mempty"; d.textContent = "No matches"; }
    box.appendChild(d);
    return mdTitleSoon();
  }
  mdItems.forEach((it, i) => {
    const d = document.createElement("div");
    d.className = "mrow" + (i === mdSel ? " sel" : "");
    const l = document.createElement("span"); fuzzyLabel(l, $("minput").value.trim(), it.label);   // #346: matched runs bold
    const h = document.createElement("span"); h.className = "mhint";
    h.textContent = it.hint || "";
    d.append(l, h);
    d.onmousedown = async e => { e.preventDefault(); await mdRun(it, e); };
    box.appendChild(d);
    if (i === mdSel) d.scrollIntoView({ block: "nearest" });   // arrowing past the visible rows scrolls the list
  });
  mdTitleSoon();   // C4: mdFilter() runs on every keystroke — republish [mdnew:]
}
$("minput").oninput = () => pspan(modalKind === "cp" ? "cp_type" : "qs_type",   // perfhunt: keystroke -> results painted
  { q_len: $("minput").value.length, notes: notesCache.length }, () => mdFilter());
$("minput").onkeydown = async e => {
  if (e.key === "ArrowDown" || e.key === "ArrowUp") {
    e.preventDefault();
    if (!mdItems.length) return;
    mdSel = (mdSel + (e.key === "ArrowDown" ? 1 : mdItems.length - 1)) % mdItems.length;
    renderModal();
  } else if (e.key === "Enter" && modalKind === "qs" && !qsCreateOff) {
    /* goal qscreate, every chord measured on stock (notes/stock.md r1 c03..c13):
       Shift+Enter creates ALWAYS (even beside a partial match; an exact name opens
       it); a plain Enter creates only when nothing matches; Ctrl = new tab, Ctrl+Alt
       = split right; Alt+Enter on the create row does nothing but dismiss. */
    e.preventDefault();
    const how = modKey(e) ? (e.altKey ? "right" : "tab") : "cur";
    const q = $("minput").value.trim();
    const it = mdItems[mdSel];
    if (e.shiftKey && q) { closeModal(); return await qsCreateNote(q, how); }
    if (it) {
      if (how === "right") {
        closeModal();
        // #168: a .canvas row opens the BOARD in the new right split (openCanvas "split", as the explorer's "Open to the
        // right"), never a note tab named "X.canvas" — stock 1.13.7: canvas:cfBoard in a 2nd tab group, focused.
        if (it.canvas) { await openCanvas(it.label, "split"); return; }
        await splitWith(fg(), "row", mkTab(it.label)); return qsFocusEd();
      }
      return await mdRun(it, e);
    }
    if (!mdNew) return;
    const n = mdNew; closeModal();
    if (e.altKey && !modKey(e)) return;   // stock c08: no file, nothing opened
    return await qsCreateNote(n, how);
  } else if (e.key === "Enter") {
    e.preventDefault();
    const it = mdItems[mdSel];
    if (it) return await mdRun(it, e);
    // C4: zero matches + a non-empty switcher query -> Shift+Enter creates it.
    // Only when there is nothing to pick: with a match present (incl. a
    // case-differing one) Shift+Enter must never become a creation.
    if (e.shiftKey && mdNew) { const n = mdNew; closeModal(); await qsCreateNote(n); }
  }
};
$("modal").onmousedown = e => { if (e.target === $("modal")) closeModal(); };
async function cmdQuickSwitch() {
  if (modalKind === "qs") return closeModal();
  qsCanvases = await qsCanvasList();   // CVR-A-067: canvases are switcher rows too
  if (modalKind !== "qs") qsModal.open();   // through the prototype: a plugin may wrap open
}
/* cp-hover-editor: the core-plugin hooks plugins read through app.internalPlugins.plugins, shapes recorded
   black-box from stock 1.13.7 (harness api-probes.d/hover.js, part hover).
   switcher: the Ctrl+O switcher IS a QuickSwitcherModal; inputEl / instructionsEl are its DOM, its scope is
   pushed while it is open (a key a plugin registers there runs first), chooser.values[selectedItem].file is
   the TFile of the row under the selection. */
class QuickSwitcherModal {
  constructor(app) {
    this.app = app; this.inputEl = $("minput"); this.instructionsEl = $("mfoot");
    this.scope = PLG ? new PLG.X.Scope() : null;
    const tfile = n => { const f = PLG && PLG.app.vault.getAbstractFileByPath(wsPathOut(n)); return PLG && f instanceof PLG.X.TFile ? f : null; };
    const tfileP = p => { const f = PLG && PLG.app.vault.getAbstractFileByPath(p); return PLG && f instanceof PLG.X.TFile ? f : null; };   // a canvas row is a path
    this.chooser = {
      get values() { return mdSrc === qsItems ? mdItems.map(it => ({ type: "file", file: it.canvas ? tfileP(it.label) : tfile(it.label) })) : null; },
      get selectedItem() { return mdSel; },
    };
  }
  open() {
    pspan("qs_open", { notes: notesCache.length }, () => openModal("qs", qsItems));   // perfhunt: Ctrl+O -> list painted
    if (PLG) PLG.app.keymap.pushScope(this.scope);
  }
  close() { if (modalKind === "qs") closeModal(); }
  setInstructions(list) {
    const el = this.instructionsEl;
    typeof el.empty === "function" ? el.empty() : el.replaceChildren();
    for (const { command, purpose } of list || []) {
      const s = document.createElement("span"); s.className = "mfi";
      const b = document.createElement("b"); b.textContent = command;
      s.append(b, " " + purpose); el.appendChild(s);
    }
  }
}
qsModal = new QuickSwitcherModal(PLG && PLG.app);
/* graph: views.graph / views.localgraph(leaf) build a View whose engine is a GraphEngine; startGraph tells
   its canvas's engine whenever the hovered node changes (gHover). Our sim runs on the main thread, so the
   view's renderer.worker has no thread behind it: terminate() only marks the handle. */
const NODE_TYPE = ["resolved", "unresolved", "tag", "attachment"];   // graphctx node kind -> engine node type
class GraphEngine {
  constructor(app) { this.app = app; this.hoverPopover = null; this.hoveredNode = null; this.lastHoverLink = null; }
  // a note / attachment node under the pointer is a link hover (source "graph"); a tag or ghost has no file
  onNodeHover(evt, id, type) {
    this.hoveredNode = { id, type };
    if (type === "tag" || type === "unresolved" || !(evt instanceof MouseEvent)) return;
    this.lastHoverLink = id;
    this.app.workspace.trigger("hover-link", { event: evt, source: "graph", hoverParent: this, targetEl: null, linktext: id });
  }
  onNodeUnhover() { this.hoveredNode = null; }
}
function gHover(g, e, p) {               // startGraph: the hovered node changed (p null = none); leaving one node unhovers it first
  if (!PLG) return;
  const en = g.gEngine || (g.gEngine = new GraphEngine(PLG.app));
  try {
    if (g.gHovOn) { g.gHovOn = false; en.onNodeUnhover(); }
    if (p) { g.gHovOn = true; en.onNodeHover(e, p.n, NODE_TYPE[p.kind] || "resolved"); }
  } catch (err) { console.error("[plugin] graph hover:", err); }
}
if (PLG) {
  class GraphView extends PLG.X.View {
    constructor(leaf, type) {
      super(leaf); this.gType = type; this.engine = new GraphEngine(PLG.app);
      const worker = { terminated: false, terminate() { worker.terminated = true; } };
      this.renderer = { worker };
    }
    getViewType() { return this.gType; }
    getDisplayText() { return this.gType === "graph" ? "Graph view" : "Local graph"; }
  }
  // page-preview: there is no page preview here, so it is not enabled
  Object.assign(PLG.app.internalPlugins.plugins, {
    graph: { enabled: true, instance: { id: "graph" },
             views: { graph: leaf => new GraphView(leaf, "graph"), localgraph: leaf => new GraphView(leaf, "localgraph") } },
    switcher: { enabled: true, instance: { id: "switcher", QuickSwitcherModal } },
    "page-preview": { enabled: false, instance: { id: "page-preview" } },
    // templates: no Templates core plugin (template folder, insert template) here, so it is not enabled. Present
    // anyway, as every core plugin is in stock enabled or not: plugins read .enabled and instance.options (empty:
    // a plugin falls back to its own defaults); Kanban's settings tab threw on plugins.templates.enabled.
    // daily-notes is the real core plugin (issue #115, the DN block below replaces this entry).
    templates: { enabled: false, instance: { id: "templates", options: {} } },
    "daily-notes": { enabled: false, instance: { id: "daily-notes", options: {} } },
  });
}
/* goal canvas-core: the Canvas core plugin (ui/plugins/canvas.js). Its factory is taken ONCE here and
   removed from window. It is exposed in app.internalPlugins (config.canvas), on by default; the on/off
   choice persists app-wide in localStorage. Its file I/O is canvas_io (works in restricted mode). */
let CANVAS = null;
{
  const f = window.__osCanvasFactory;
  try { delete window.__osCanvasFactory; } catch (_) {}
  if (PLG && typeof f === "function") {
    const ip = PLG.app.internalPlugins, KEY = "opensidian.core.canvas";
    try {
      CANVAS = f({
        X: PLG.X, app: PLG.app, config: ip.config,
        io: (op, path, data) => inv("canvas_io", data == null ? { op, path } : { op, path, data }),
        readNote: p => inv("read_note", { name: String(p).replace(/\.md$/i, "") }),
        model: PLGVM,
        // CodeAnt #262/#283: a media_rename the watcher never reports -> the file model, then the explorer
        mediaMoved: async (o, n) => {
          if (PLGMM) try { PLGMM(o, n); } catch (e) { console.error("[plugin] mediaMoved:", e); }
          try { await refreshTree(); } catch (_) {}
        },
        notify: m => say(m, "canvas"),
        changed: () => { cvLinkDirty(); updateTitle(); },   // cvf-links: the canvas link model re-reads
        pref: {
          get() { try { const v = localStorage.getItem(KEY); return v == null ? null : v === "1"; } catch (_) { return null; } },
          set(on) { try { localStorage.setItem(KEY, on ? "1" : "0"); } catch (_) {} },
        },
      });
      ip.plugins.canvas = CANVAS.plugin;
      CANVAS.plugin.load().catch(e => console.error("[canvas] load:", e));
    } catch (e) { console.error("[canvas] core plugin:", e); CANVAS = null; }
  }
}
/* goal cv-vault CV-108: the ribbon's "Create new canvas" button. Built here (not in index.html) and shown only
   while the canvas view type is registered (core plugin on); a click makes the canvas in the active file's
   folder, like the command. Visibility follows enable/disable through cvRibbonSync. */
var cvRibbonBtn = (() => {   // var: canvasTok may run before this line
  const rb = document.getElementById("ribbon");
  if (!rb || !CANVAS) return null;
  const b = document.createElement("button");
  b.id = "cvribbonbtn";
  b.title = "Create new canvas";
  b.setAttribute("aria-label", "Create new canvas");
  b.innerHTML = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="3" y="3" width="7" height="6" rx="1"/><rect x="14" y="13" width="7" height="8" rx="1"/><path d="M10 6h4a3 3 0 0 1 3 3v4"/></svg>';
  b.hidden = true;
  b.addEventListener("click", () => cmdNewCanvas(cvNewCanvasFolder()));
  rb.appendChild(b);
  return b;
})();
function cvRibbonSync() { if (cvRibbonBtn) cvRibbonBtn.hidden = !(CANVAS && CANVAS.isRegistered()); }
var wsmRibbonBtn = (() => {                 // after cvRibbonBtn in the strip: no existing button moves
  const rb = document.getElementById("ribbon");
  if (!rb) return null;
  const b = document.createElement("button");
  b.id = "wsmribbonbtn";
  b.title = "Manage workspace layouts";
  b.setAttribute("aria-label", "Manage workspace layouts");
  b.innerHTML = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="3" y="3" width="18" height="18" rx="2"/><path d="M3 9h18M9 21V9"/></svg>';
  b.addEventListener("click", () => wsmOpenModal(false));
  rb.appendChild(b);
  return b;
})();
if (CANVAS) {
  for (const k of ["load", "enable", "disable"]) {
    const f = CANVAS.plugin[k];
    CANVAS.plugin[k] = async function (...a) { try { return await f.apply(this, a); } finally { cvRibbonSync(); } };
  }
  setTimeout(cvRibbonSync, 0);
}
/* #116 the Audio recorder core plugin (stock 1.13.7 "audio-recorder": ribbon lucide-mic "Start/stop recording",
   commands audio-recorder:start / :stop, Recording YYYYMMDDHHmmss in the attachment folder, embed at the cursor).
   ON by default (#139, operator 2026-11-16: absent core-plugins.json key => on, an explicit false is respected); exposed in app.internalPlugins (config["audio-recorder"]); the on/off persists
   app-wide (localStorage) and per vault (core-plugins.json, settings.js). Works in restricted mode: app code.
   THE MIC GATE (security, issue risk 4; #136 exclusive): this page never captures. The native gate
   (src-tauri/src/audiorec.rs) denies EVERY capture request of the app window; a recording runs in a hidden
   recorder webview of its own (ui/recorder.html, no plugin loader) that Rust creates per recording on
   audio_rec_start(token) and arms for ONE audio-only request. The token is handed
   out ONCE per page load, to the first caller — this block, at main.js load, before loader.js's seal and before
   any plugin script is requested — and kept in THIS closure (never a global binding);
   navigator.mediaDevices.getUserMedia is then replaced, for every later
   caller, by a rejector (NotAllowedError) — defence in depth over the native deny. Plugins share this realm
   (loader.js), so this is not a sandbox: see security.md. While the mic is open the ribbon button is active
   and a "Recording" status item is on screen (the issue's visible indicator).
   Always audio/webm;codecs=opus (.webm, the issue's name): WebKitGTK's audio/mp4 needs an AAC encoder the
   distro runtimes mostly lack. No opusenc/webmmux -> a notice, no capture, no file (never records into
   nothing); a 0-byte recording is not written. Errors are notices with stock's wording. */
let AREC = null;
{
  const KEY = "opensidian.core.audio-recorder", MIME = "audio/webm;codecs=opus";
  const md = navigator.mediaDevices;
  const gum = md && typeof md.getUserMedia === "function" ? md.getUserMedia.bind(md) : null;
  const MR = typeof window.MediaRecorder === "function" ? window.MediaRecorder : null;
  const IV = TAURI && TAURI.core && typeof TAURI.core.invoke === "function" ? TAURI.core.invoke : null;
  const call = (c, a) => IV ? IV(c, a) : Promise.reject(new Error("no ipc"));
  const tokP = call("audio_token").then(t => (typeof t === "string" && t ? t : null), () => null);
  // devaccess (#295): a camera request — video only — goes to the NATIVE gate (devperm::decide: Settings › Security ›
  // Device access › Camera; default off = denied there). The constraints are rebuilt here as { video } read ONCE, so
  // no getter / Proxy can add audio after this check: a page request never carries audio, the mic stays reserved.
  const deny = function getUserMedia(c) {
    let v = null;
    try { if (c && typeof c === "object" && !c.audio) v = c.video; } catch (_) { v = null; }
    if (gum && v) { const ask = { video: (typeof v === "object" ? v : true) }; return gum(ask); }
    return Promise.reject(new DOMException("Microphone access is reserved for the Audio recorder core plugin.", "NotAllowedError"));
  };
  if (md) {
    try { Object.defineProperty(md, "getUserMedia", { value: deny, writable: false, configurable: false, enumerable: true }); } catch (_) {}
    try { if (window.MediaDevices && MediaDevices.prototype) Object.defineProperty(MediaDevices.prototype, "getUserMedia", { value: deny, writable: false, configurable: false }); } catch (_) {}
  }
  const st = { on: false, rec: null, stream: null, chunks: [], busy: false, saved: 0, last: "", err: "", denied: 0, t0: 0 };
  const note = m => { st.err = m; say(m, "audio-recorder"); };
  const pref = {
    get() { try { const v = localStorage.getItem(KEY); return v == null ? null : v === "1"; } catch (_) { return null; } },
    set(on) { try { localStorage.setItem(KEY, on ? "1" : "0"); } catch (_) {} },
  };
  const rb = document.getElementById("ribbon");
  const btn = rb ? document.createElement("button") : null;
  if (btn) {
    btn.id = "arribbonbtn";
    btn.title = "Start/stop recording";
    btn.setAttribute("aria-label", "Start/stop recording");
    btn.innerHTML = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><line x1="12" x2="12" y1="19" y2="22"/></svg>';
    btn.hidden = true;
    btn.addEventListener("click", () => { if (st.rec) stop(); else start(); });
    rb.appendChild(btn);
  }
  const ind = document.createElement("div");
  ind.id = "arstatus"; ind.className = "status-bar-item"; ind.hidden = true; ind.textContent = "Recording";
  ind.title = "Stop recording"; ind.addEventListener("click", () => stop());
  document.body.appendChild(ind);
  const paint = () => {
    if (btn) { btn.hidden = !st.on; btn.classList.toggle("is-active", !!st.rec); }
    ind.hidden = !st.rec;
    updateTitle();
  };
  const tmNow = () => { const d = new Date(); return { y: d.getFullYear(), mo: d.getMonth() + 1, d: d.getDate(), h: d.getHours(), mi: d.getMinutes(), s: d.getSeconds(), ms: d.getMilliseconds(), off: -d.getTimezoneOffset(), epoch_ms: d.getTime() }; };
  // #136: the capture runs in the hidden recorder webview (ui/recorder.html, audio_rec_start), never in this page:
  // its gate denies every capture request, so a plugin's getUserMedia here never receives a stream
  const errName = m => (/^([A-Za-z]+Error): /.exec(m) || [])[1] || "";
  async function start() {
    if (!st.on || st.rec || st.busy) return;
    if (!IV || !MR) return note("Audio recording is not available: this window has no media capture.");
    if (!(typeof MR.isTypeSupported === "function" && MR.isTypeSupported(MIME)))
      return note("Audio recording is not available: GStreamer opusenc/webmmux missing.");
    st.busy = true; st.err = "";
    let msg = "";   // a failed start's notice shows AFTER busy is cleared: the notice never appears with the recorder still busy
    try {
      const token = await tokP;
      if (!token) { msg = "Audio recording is not available in this window."; return; }
      try { await call("audio_rec_start", { token }); }
      catch (e) {
        const m = errStr(e), n = errName(m);
        if (n === "NotFoundError" || n === "OverconstrainedError" || n === "NotReadableError") msg = "No microphone is connected.";
        else if (n === "NotAllowedError" || n === "SecurityError") {
          st.denied++;
          // #295: Settings › Security › Microphone off (or lockdown) names the switch; a Cancel in the native consent does not
          const off = /\((Settings › Security › [^)]*)\)/.exec(m);
          msg = off ? "Microphone access was denied: the microphone is off (" + off[1] + ")." : "Microphone access was denied.";
        }
        else if (n === "NotSupportedError") msg = "Audio recording is not available: " + m.slice(n.length + 2);
        else msg = "Audio recorder: " + m;
        return;
      }
      st.rec = { t0: Date.now() }; st.t0 = st.rec.t0;
    } finally { st.busy = false; if (msg) note(msg); paint(); }
  }
  async function stop() {
    if (!st.rec || st.busy) return;
    st.busy = true;
    try {
      const token = await tokP;
      const g = fg(), t = g && g.active >= 0 ? g.tabs[g.active] : null;
      const nm = t && !t.kind ? t.name : "";
      // the recorder webview stops, hands its recording over and is closed (its microphone with it); Rust saves
      let a;
      try { a = await call("audio_rec_stop", { token, note: nm, tm: tmNow() }); }
      catch (e) { return note("Recording not saved — " + errStr(e)); }
      finally { st.rec = null; paint(); }
      if (!a) return note("Nothing was recorded: the microphone sent no audio.");
      st.saved++; st.last = a.path;
      await refreshTree();
      // stock: the active markdown view gets "\n" + embed + "\n" in place of its selection; otherwise only the file
      if (t && fg() === g && g.tabs[g.active] === t && !t.kind && t.mode !== "reading")
        edEdit((v, s, e2) => { const x = "\n" + a.text + "\n"; return [v.slice(0, s) + x + v.slice(e2), s + x.length, s + x.length]; });
      else say("Recording saved: " + a.path, "audio-recorder");
    } finally { st.busy = false; paint(); }
  }
  const plugin = {
    id: "audio-recorder",
    enabled: pref.get() !== false,   // #139: on unless the user turned it off; a vault without the key comes up on (settings.js boot)
    _loaded: false,
    instance: { id: "audio-recorder", name: "Audio recorder", description: "Record audio notes and save them as attachments.", defaultOn: true },
    views: {},
    async load() { this._loaded = true; st.on = this.enabled; paint(); },
    async unload() { if (st.rec) await stop(); this._loaded = false; st.on = false; paint(); },
    async enable() { this.enabled = true; pref.set(true); sync(); await this.load(); },
    async disable() { if (st.rec) await stop(); this.enabled = false; pref.set(false); sync(); st.on = false; paint(); },
    async toggle(on) { return on ? this.enable() : this.disable(); },
    // a vault's core-plugins.json decides for THAT vault only (settings.js boot): no app-wide pref write
    // (codeant M3 on #124). #139: a vault without the key comes up ON (stock per-vault default), so the localStorage
    // choice is only the pre-boot state. live(): false once a newer switch flip superseded this (stale) boot read
    async applyVault(on, live) {
      if (!on && st.rec) await stop();
      if (typeof live === "function" && !live()) return;   // a switch flipped while the recording stopped: the user's choice stands
      this.enabled = !!on; sync();
      if (on) await this.load(); else { st.on = false; paint(); }
    },
  };
  const ip = PLG && PLG.app && PLG.app.internalPlugins;
  const sync = () => { if (ip) ip.config["audio-recorder"] = plugin.enabled; };
  if (ip) { ip.plugins["audio-recorder"] = plugin; sync(); }
  /* #295 (audit F-8) hardening: `start` is NOT on this page-global object any more. The user's
     routes reach it from this closure only: the ribbon button (above), the status item is stop
     only, and the command "audio-recorder:start" (palette + hotkeys, CMDS) whose run is wired
     below once CMDS exists. Whatever route a page script takes, the decision is native:
     audio_rec_start asks the user in a native consent before EVERY recording (or refuses while
     Settings › Security › Microphone is off / lockdown), and the native window title carries the
     recording mark while the microphone is on. */
  setTimeout(() => {
    try {
      const c = typeof CMDS !== "undefined" ? CMDS.find(x => x.id === "audio-recorder:start") : null;
      if (c) c.run = () => { start(); };
    } catch (e) { console.error("[audio-recorder] command:", e); }
  }, 0);
  AREC = Object.freeze({
    plugin, stop,
    on: () => st.on, recording: () => !!st.rec,
    // census [arec:on=|rec=|busy=|saved=|last=|denied=|tok=|mr=|err=] + [ribbon:audio@x,y] [arind@x,y]
    tok() {
      const esc = s => String(s).replace(/[[\]|@\s]/g, "_");
      const c = e => { const r = e.getBoundingClientRect(); return Math.round(r.x + r.width / 2) + "," + Math.round(r.y + r.height / 2); };
      const vis = e => !!e && e.getClientRects().length > 0;
      let t = " [arec:on=" + (st.on ? 1 : 0) + "|rec=" + (st.rec ? 1 : 0) + "|busy=" + (st.busy ? 1 : 0) + "|saved=" + st.saved +
        "|last=" + esc(st.last || "-") + "|denied=" + st.denied + "|mr=" + (MR && MR.isTypeSupported && MR.isTypeSupported(MIME) ? 1 : 0) +
        "|gum=" + (gum ? 1 : 0) + "|err=" + esc(st.err || "-") + "]";
      if (vis(btn)) t += " [ribbon:audio@" + c(btn) + "]";
      if (vis(ind)) t += " [arind@" + c(ind) + "]";
      return t;
    },
  });
  setTimeout(() => plugin.load().catch(e => console.error("[audio-recorder] load:", e)), 0);   // updateTitle may not be callable yet (load order)
}
/* issue #115: the Daily notes core plugin, stock 1.13.7 parity (design: goal i115-daily progress.md).
   - Options: <vault>/.obsidian/daily-notes.json, stock's file and keys ({format, folder, template, autorun}; a missing
     key = its default, written only once changed, unknown keys kept), read + merged through settings_model's vcfg
     (settings.rs: atomic write, vault-confined values). instance.options is the LIVE object holding the file's stock
     keys, so obsidian-daily-notes-interface (Calendar, Periodic Notes) resolve the same folder / format / template.
   - On / off: app.internalPlugins.plugins["daily-notes"] (enable()/disable(), config["daily-notes"]); the vault's
     core-plugins.json "daily-notes" decides at launch (true = on, an explicit false = off: the user turned it off),
     no key = ON (#139, operator 2026-11-16, stock 1.13.7 default; supersedes the 2026-11-15 off default). A
     switch writes core-plugins.json (merge: no other key is dropped). No restart: the three commands (CMDS rows
     with coreOff, hidden from the palette, Hotkeys and app.commands while off) and the ribbon icon follow it.
   - "Open today's daily note": <folder>/<moment().format(format)>.md, "/" in the format = nested folders (made on
     demand by create_note). A new note gets the template's text with {{date}} {{time}} {{title}} {{date:FMT}}
     {{time:FMT}} (+ {{date+1d}}-style offsets, {{yesterday}} {{tomorrow}}, as obsidian-daily-notes-interface)
     substituted; an EXISTING note is opened, never rewritten (create_note is O_EXCL). A missing template =
     notice, empty note. A folder / format that names ".." or a hidden component is refused with a notice (and by
     the backend, main.rs safe_rel). Previous / next: the nearest existing daily note (names parsed strictly with
     the format, under the folder) before / after the active daily note, or today when the active note is not
     one; nothing at the ends. autorun: open today's note once the vault is on screen.
   App code, not a plugin: works in restricted mode (moment is loaded from the vendored file on first use).
   Census: [dn:on=|cmd=|rib=|fmt=|dir=|tpl=|auto=|n=|c=|last=|err=] [dnip:en=|cfg=|byid=|fmt=|dir=|tpl=] [ribbon:daily@x,y] */
const DN_DEF = Object.freeze({ format: "YYYY-MM-DD", folder: "", template: "", autorun: false });
var DN = null;   // var: the census (dnTok) may run before this line
{
  const ip = PLG && PLG.app && PLG.app.internalPlugins, KEY = "opensidian.core.daily-notes";
  if (ip && ip.plugins) {
    const own = (o, k) => Object.prototype.hasOwnProperty.call(o, k);
    const file = {};            // daily-notes.json as last read / written (every key)
    const options = {};         // instance.options: the stock keys present in the file (plain object, live)
    const syncOpts = () => { for (const k of Object.keys(DN_DEF)) { if (own(file, k)) options[k] = file[k]; else delete options[k]; } };
    const pref = {
      get() { try { const v = localStorage.getItem(KEY); return v == null ? null : v === "1"; } catch (_) { return null; } },
      set(on) { try { localStorage.setItem(KEY, on ? "1" : "0"); } catch (_) {} },
    };
    const vinv = (f, patch) => inv("settings_model", { vcfg: patch === undefined ? { file: f } : { file: f, patch } });
    const st = { opens: 0, created: 0, last: "", err: "", booted: false };
    const rb = document.getElementById("ribbon");
    let btn = null;
    if (rb) {
      btn = document.createElement("button");
      btn.id = "dnribbonbtn";
      btn.title = "Open today's daily note";
      btn.setAttribute("aria-label", "Open today's daily note");
      btn.innerHTML = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="3" y="4" width="18" height="18" rx="2"/><path d="M16 2v4M8 2v4M3 10h18"/></svg>';
      btn.hidden = true;
      btn.addEventListener("click", () => { dnOpenToday("ribbon").catch(e => console.error("[daily-notes] ribbon:", e)); });
      rb.appendChild(btn);
    }
    const sync = () => {
      ip.config["daily-notes"] = !!plugin.enabled;
      if (btn) btn.hidden = !(plugin.enabled && plugin._loaded);
      if (typeof updateTitle === "function" && state) updateTitle();
    };
    let cq = Promise.resolve();   // core-plugins.json writes, in click order
    /* codeant #122: a toggle / pane write while boot() awaits its reads wins over those (now stale) reads */
    let onGen = 0, cfgGen = 0;
    async function setOn(on) {
      plugin.enabled = !!on; pref.set(!!on); sync();
      if (!plugin._loaded) await plugin.load();
      if (!state) return;   // before the vault is known there is no core-plugins.json to write (boot reads it)
      onGen++;
      cq = cq.then(() => vinv("core-plugins", { "daily-notes": !!on })).catch(e => say("Core plugins: " + errStr(e), "daily-notes"));
      await cq;
    }
    const plugin = {
      id: "daily-notes",
      enabled: false,
      _loaded: false,
      instance: { id: "daily-notes", name: "Daily notes", description: "Open or create today's note from a folder, date format and template.", defaultOn: true, options },
      async load() { this._loaded = true; sync(); },
      async unload() { this._loaded = false; sync(); },
      async enable() { return setOn(true); },
      async disable() { return setOn(false); },
      async toggle(on) { return setOn(!!on); },
    };
    /* the settings pane's reader / writer (settings.js core-daily-notes): get(k) = the stored value or its default,
       set(patch) = merge + write (in order; the file keeps the last), raw() = the whole file */
    let wq = Promise.resolve();
    const cfg = Object.freeze({
      get: k => (own(file, k) && file[k] != null ? file[k] : DN_DEF[k]),
      raw: () => Object.assign({}, file),
      set(patch) {
        const p = {};
        for (const k of Object.keys(patch || {})) if (own(DN_DEF, k)) p[k] = patch[k];
        if (!Object.keys(p).length) return wq;
        cfgGen++;
        Object.assign(file, p); syncOpts(); sync();
        wq = wq.then(() => vinv("daily-notes", p)).then(v => {
          if (v && typeof v === "object") { for (const k of Object.keys(file)) delete file[k]; Object.assign(file, v); syncOpts(); sync(); }
        }, e => {   // refused (e.g. a folder with ".."): the file is unchanged, so the options go back to what it holds
          st.err = errStr(e); say("Daily notes settings: " + st.err, "daily-notes");
          return vinv("daily-notes").then(v => { for (const k of Object.keys(file)) delete file[k]; if (v && typeof v === "object") Object.assign(file, v); syncOpts(); sync(); }, () => {});
        });
        return wq;
      },
    });
    Object.defineProperty(plugin, "cfg", { value: cfg, enumerable: false });
    async function boot() {   // enterVault: the vault's two files decide on/off and the options, then autorun
      const g0 = onGen, c0 = cfgGen;
      const [core, dn] = await Promise.all([vinv("core-plugins").catch(() => ({})), vinv("daily-notes").catch(() => ({}))]);
      if (cfgGen === c0) {   // else the pane wrote meanwhile: its write's answer refreshes the file
        for (const k of Object.keys(file)) delete file[k];
        if (dn && typeof dn === "object") Object.assign(file, dn);
        syncOpts();
      }
      const c = core && typeof core === "object" ? core["daily-notes"] : undefined;
      if (onGen === g0) plugin.enabled = typeof c === "boolean" ? c : true;   // #139: no key => ON (stock), an explicit false stays off; else the click (already written) stands
      await plugin.load();
      st.booted = true; sync();
      if (plugin.enabled && options.autorun === true) await dnOpenToday("autorun");
    }
    ip.plugins["daily-notes"] = plugin;
    sync();
    DN = { plugin, options, cfg, st, boot, btn };
  }
}
function dnOn() { return !!(DN && DN.plugin.enabled && DN.plugin._loaded); }
function frOn() { return !!(typeof FR !== "undefined" && FR && FR.on()); }   // goal fh098: File recovery core plugin on (ui/filerec.js)
/* the effective settings, read as obsidian-daily-notes-interface reads instance.options (format || default, trimmed
   folder / template); a folder / template is vault-relative ("/Daily/" = "Daily", "Templates/Daily.md" = the note
   "Templates/Daily") */
const dnPath = s => String(s == null ? "" : s).trim().split("/").map(c => c.trim()).filter(c => c !== "").join("/");
const dnFmt = () => (DN && typeof DN.options.format === "string" && DN.options.format) || DN_DEF.format;
const dnDir = () => dnPath(DN && DN.options.folder);
const dnTpl = () => dnPath(DN && DN.options.template).replace(/\.md$/i, "");
const dnBadPath = p => !p || p.split("/").some(c => c === ".." || c.startsWith(".") || c.includes("\\") || c.includes("\0"));
let dnMomentP = null;
function dnMoment() {   // the vendored moment (ui/vendor/moment.min.js, the plugin runtime's own copy); restricted mode too
  if (window.moment) return Promise.resolve(window.moment);
  return dnMomentP || (dnMomentP = new Promise((res, rej) => {
    const s = document.createElement("script");
    s.src = "vendor/moment.min.js";
    s.onload = () => (window.moment ? res(window.moment) : rej(new Error("moment did not load")));
    s.onerror = () => { dnMomentP = null; rej(new Error("moment did not load")); };
    document.head.appendChild(s);
  }));
}
function dnErr(m) { if (DN) DN.st.err = m; say(m, "daily-notes"); }
function dnFill(text, m, title, fmt) {   // the template tokens (stock + obsidian-daily-notes-interface)
  return String(text)
    .replace(/{{\s*(date|time)\s*(([+-]\d+)([yqmwdhs]))?\s*(:.+?)?}}/gi, (_, kind, calc, n, unit, f) => {
      const d = m.clone();
      if (calc) d.add(parseInt(n, 10), unit);
      return f ? d.format(f.slice(1).trim()) : d.format(kind.toLowerCase() === "time" ? "HH:mm" : fmt);
    })
    .replace(/{{\s*title\s*}}/gi, () => title)
    .replace(/{{\s*yesterday\s*}}/gi, () => m.clone().subtract(1, "d").format(fmt))
    .replace(/{{\s*tomorrow\s*}}/gi, () => m.clone().add(1, "d").format(fmt));
}
async function dnNames() { try { return await inv("list_notes"); } catch (_) { return notesCache.slice(); } }
async function dnOpenToday(via) {
  if (!state || !dnOn()) return null;
  let moment;
  try { moment = await dnMoment(); } catch (e) { dnErr("Daily notes: " + errStr(e)); return null; }
  const m = moment(), fmt = dnFmt(), dir = dnDir();
  const name = dnPath((dir ? dir + "/" : "") + m.format(fmt));
  if (dnBadPath(name)) { dnErr("Daily notes: the folder or date format points outside the vault (" + name + "), no note created"); return null; }
  const names = await dnNames();
  if (!names.includes(name)) {
    let body = "";
    const tpl = dnTpl();
    if (tpl) {
      if (dnBadPath(tpl) || !names.includes(tpl)) dnErr("Failed to read the daily note template '" + tpl + "'");
      else {
        try { body = dnFill(await inv("read_note", { name: tpl }), m, base(name), fmt); }
        catch (e) { dnErr("Failed to read the daily note template '" + tpl + "': " + errStr(e)); body = ""; }
      }
    }
    const r = await createNote(name, body);   // O_EXCL: "exists" = someone made it meanwhile -> open it, untouched
    if (r === "err") return null;
    if (r === "ok") DN.st.created++;
  }
  await rowOpen(name);
  DN.st.opens++; DN.st.last = name;
  updateTitle();
  return name;
}
async function dnStep(dir) {   // -1 previous / +1 next existing daily note
  if (!state || !dnOn()) return null;
  let moment;
  try { moment = await dnMoment(); } catch (e) { dnErr("Daily notes: " + errStr(e)); return null; }
  const fmt = dnFmt(), d = dnDir(), pre = d ? d + "/" : "";
  const day = n => { if (pre && !n.startsWith(pre)) return null; const x = moment(n.slice(pre.length), fmt, true); return x.isValid() ? x.startOf("day").valueOf() : null; };
  const g = fg(), t = g && g.active >= 0 ? g.tabs[g.active] : null;
  let ref = t && !t.kind && t.name ? day(t.name) : null;
  if (ref == null) ref = moment().startOf("day").valueOf();
  let best = null;
  for (const n of await dnNames()) {
    const v = day(n);
    if (v == null) continue;
    if (dir < 0 ? v < ref && (!best || v > best[0]) : v > ref && (!best || v < best[0])) best = [v, n];
  }
  if (!best) { updateTitle(); return null; }   // stock: nothing at the ends
  await rowOpen(best[1]);
  DN.st.opens++; DN.st.last = best[1];
  updateTitle();
  return best[1];
}
function dnTok() {
  if (!DN) return "";
  const esc = s => String(s).replace(/[[\]|@]/g, "_");
  const p = DN.plugin, ip = PLG.app.internalPlugins, st = DN.st;
  let cmd = 0;
  try { for (const id of ["daily-notes", "daily-notes:goto-prev", "daily-notes:goto-next"]) if (PLG.app.commands.findCommand(id)) cmd++; } catch (_) {}
  const vis = DN.btn && DN.btn.getClientRects().length > 0;
  let t = " [dn:on=" + (dnOn() ? 1 : 0) + "|cmd=" + cmd + "|rib=" + (vis ? 1 : 0) + "|fmt=" + esc(dnFmt()) + "|dir=" + esc(dnDir()) + "|tpl=" + esc(dnTpl()) +
    "|auto=" + (DN.options.autorun === true ? 1 : 0) + "|n=" + st.opens + "|c=" + st.created + "|last=" + esc(st.last || "-") + "|err=" + esc(st.err || "-") + "|boot=" + (st.booted ? 1 : 0) + "]";
  // what obsidian-daily-notes-interface (Calendar, Periodic Notes) resolves: getDailyNoteSettings + appHasDailyNotesPluginLoaded
  let lib = {};
  try { const w = ip.getPluginById("daily-notes"); lib = (w && w.instance && w.instance.options) || {}; } catch (_) {}
  const en = ip.plugins["daily-notes"] && ip.plugins["daily-notes"].enabled ? 1 : 0;
  t += " [dnip:en=" + en + "|cfg=" + (ip.config["daily-notes"] === true ? 1 : 0) + "|byid=" + (ip.getEnabledPluginById("daily-notes") ? 1 : 0) +
    "|fmt=" + esc(lib.format || "YYYY-MM-DD") + "|dir=" + esc(typeof lib.folder === "string" ? lib.folder.trim() : "") + "|tpl=" + esc(typeof lib.template === "string" ? lib.template.trim() : "") + "]";
  if (vis) { const r = DN.btn.getBoundingClientRect(); t += " [ribbon:daily@" + Math.round(r.x + r.width / 2) + "," + Math.round(r.y + r.height / 2) + "]"; }
  return t;
}
/* goal cv-vault CV-107: the folder of the active file — the focused note tab, else the canvas on screen; "" = root */
function cvActiveFolder() {
  const dir = p => { p = String(p || ""); return p.includes("/") ? p.slice(0, p.lastIndexOf("/")) : ""; };
  const g = state && fg();
  const t = g && g.active >= 0 ? g.tabs[g.active] : null;
  if (t && !t.kind && t.name) return dir(t.name);
  try {
    const v = PLG.app.workspace.getLeavesOfType("canvas").map(l => l.view).find(x => x && x.containerEl && x.containerEl.getClientRects().length > 0);
    if (v && v.path) return dir(v.path);
  } catch (_) {}
  return "";
}
/* goal cvf-board CVR-C-103: Create new canvas lands where Settings > Canvas > Default location says
   (<vault>/.obsidian/canvas.json via settings.js __osCanvasCfg): vault root, a named folder, else the active folder */
function cvNewCanvasFolder() {
  const cf = window.__osCanvasCfg, loc = cf ? cf.get("newFileLocation") : "";
  if (loc === "root") return "";
  if (loc === "folder") return String(cf.get("newFileFolderPath") || "").replace(/^\/+|\/+$/g, "");
  return cvActiveFolder();   // "current" (stock name; settings.js maps an older "same" to it)
}
// open a .canvas file in a canvas tab of the focused group (the view type must be registered: core plugin on)
async function openCanvas(path, how) {     // how: "split" -> a new pane to the right (CVR-A-083 Open to the right), "here" -> the active tab (#169)
  if (!CANVAS || !CANVAS.isRegistered()) { say("Canvas is turned off (Settings › Community plugins › Core plugins)", "canvas"); return null; }
  // #169: "here" = the active tab (an explorer PLAIN click, like openPdf's plain click); anything else but "split" = a new tab
  const leaf = how === "split" ? PLG.app.workspace.getLeaf("split", "vertical") : PLG.app.workspace.getLeaf(how === "here" ? false : "tab");
  await leaf.setViewState({ type: "canvas", state: { file: path }, active: true });
  return leaf;
}
/* issue #44: the PDF view. A .pdf opened from the explorer or a bookmark shows in a "pdf" leaf (stock's view type and
   state {file}), built from the ONE frame builder PDF embeds use (Ed.pdfFill: pages are PNGs rasterised by the Rust
   worker, never PDF bytes in the webview), filling the pane. Registered with the "pdf" extension, so openFile routes
   a PDF here too. how: plain click = the active tab (as a note row), "tab" = a new tab (ctrl / middle click). */
const PDFV = (() => {
  if (!PLG || !PLG.X || !PLG.X.ItemView) return null;
  const base = p => { const b = String(p).split("/").pop(), d = b.lastIndexOf("."); return d > 0 ? b.slice(0, d) : b; };
  class PdfView extends PLG.X.ItemView {
    constructor(leaf) { super(leaf); this.navigation = true; this.icon = "lucide-file-text"; this.path = null; this.frame = null; this.contentEl.classList.add("pdf-view"); }
    getViewType() { return "pdf"; }
    getDisplayText() { return this.path ? base(this.path) : "PDF"; }
    getState() { return this.path ? { file: this.path } : {}; }
    async setState(st) {
      const p = st && typeof st.file === "string" ? st.file.replace(/^\/+/, "") : "";
      if (!p || p === this.path || !Ed.isPdf(p)) return;
      this.path = p;
      try { const f = PLG.app.vault.getAbstractFileByPath(p); this.file = f || null; } catch (_) { this.file = null; }
      if (!Ed.mediaOn()) {                      // #144 toggle 4 off: the placeholder, no frame, no pdf_info
        this.frame = null;
        this.contentEl.replaceChildren(Ed.mediaOffEl(p));
        updateTitle();
        return;
      }
      const s = this.frame = document.createElement("span");
      s.className = "internal-embed pdf-embed";
      s.dataset.pdf = Ed.pctEnc(p); s.dataset.page = "1"; s.dataset.height = ""; s.dataset.alt = ""; s.dataset.full = "1";
      this.contentEl.replaceChildren(s);
      Ed.pdfFill(s);
      updateTitle();
    }
  }
  const make = Object.defineProperty(leaf => new PdfView(leaf), Symbol.for("opensidian.coreView"), { value: true });
  try {
    const r = PLG.app.viewRegistry;
    r.registerView("pdf", make);
    if (!r.isExtensionRegistered("pdf")) r.registerExtensions(["pdf"], "pdf");
  } catch (e) { console.error("[pdf] view:", e); return null; }
  return { PdfView };
})();
async function openPdf(path, ev, how) {   // how: undefined = by the event (plain in place, ctrl/middle new tab) | "tab" | "split" (PR #57 review: the bookmark menu)
  if (!PDFV) { say("The PDF view is not available", "pdf"); return null; }
  const nt = ev && (ev.button === 1 || ev.ctrlKey || ev.metaKey);
  const leaf = how === "split" ? PLG.app.workspace.getLeaf("split", "vertical") : PLG.app.workspace.getLeaf(how === "tab" || nt ? "tab" : false);
  await leaf.setViewState({ type: "pdf", state: { file: path }, active: true });
  return leaf;
}
function pdfvTok() {           // issue #44: [pdfrow:] explorer PDF rows, [pdfv:] the PDF view on screen
  const esc = s => String(s).replace(/[[\]|@]/g, "_"), vis = e => !!e && e.getClientRects().length > 0;
  const c = e => { const r = e.getBoundingClientRect(); return Math.round(r.x + r.width / 2) + "," + Math.round(r.y + r.height / 2); };
  let t = "";
  const rows = [...document.querySelectorAll("#tree .trow.file")].filter(r => vis(r) && Ed.isPdf(r.dataset.file || ""));
  if (rows.length) t += " [pdfrow:" + rows.map(r => esc(r.dataset.file) + "@" + c(r)).join("|") + "]";
  let v = null;
  try { v = PLG && PLG.app.workspace.getLeavesOfType("pdf").map(l => l.view).find(x => x && vis(x.containerEl)) || null; } catch (_) {}
  if (!v || !v.frame) return t;
  const s = v.frame, b = s.getBoundingClientRect();
  return t + " [pdfv:" + esc(v.path) + "|" + (s.dataset.cur || 0) + "/" + (s.dataset.of || 0) + (s.classList.contains("is-loaded") ? "L" : "") +
         (s.classList.contains("mod-broken") ? "B" : "") + "|" + [b.x, b.y, b.width, b.height].map(Math.round).join(",") + "]";
}
/* issue #102: the image view. An image (Ed.IMG_EXTS) opened from the explorer or a bookmark shows in an "image" leaf
   (stock 1.13.7's view type and state {file}; its DOM .view-content > .image-container > img, the image centred and
   scaled down to fit the pane, never up). The src is the SAME opensidian-img: URL shape an embed gets (Ed.pctEnc), minted
   only for a path the image list holds (no traversal, the byte server re-checks containment). Registered with the
   image extensions, so openFile (a bookmark row, a plugin) routes an image here too. how: as openPdf. */
const IMGV = (() => {
  if (!PLG || !PLG.X || !PLG.X.ItemView) return null;
  const base = p => { const b = String(p).split("/").pop(), d = b.lastIndexOf("."); return d > 0 ? b.slice(0, d) : b; };
  class ImageView extends PLG.X.ItemView {
    constructor(leaf) { super(leaf); this.navigation = true; this.icon = "lucide-image"; this.path = null; this.img = null; this.contentEl.classList.add("image-view"); }
    getViewType() { return "image"; }
    getDisplayText() { return this.path ? base(this.path) : "Image"; }
    getState() { return this.path ? { file: this.path } : {}; }
    async setState(st) {
      const p = st && typeof st.file === "string" ? st.file.replace(/^\/+/, "") : "";
      // same path: skip only if the current image is shown and not broken — a missing/broken open retries (restored file)
      if (!p || !Ed.isImg(p) || (p === this.path && this.img && !this.img.classList.contains("mod-broken"))) return;
      this.path = p;
      try { const f = PLG.app.vault.getAbstractFileByPath(p); this.file = f || null; } catch (_) { this.file = null; }
      const box = document.createElement("div");
      box.className = "image-container";
      // the EXACT vault path (no embed-style %-decoding, no basename-suffix match: "photo.png" must not
      // resolve to "a/photo.png"), still only for a path the image list holds
      const src = Array.isArray(imgsCache) && imgsCache.includes(p) ? Ed.IMG_SCHEME + "://localhost/" + Ed.pctEnc(p) : null;
      if (src === null) {                       // not in the image list (gone, hidden, symlinked): the R29.4 banner, no URL
        const s = document.createElement("span");
        s.className = "imgmiss"; s.dataset.miss = p;
        box.appendChild(s); this.img = null;
      } else if (!Ed.mediaOn()) {               // #144 toggle 4 off: the placeholder, no URL
        box.appendChild(Ed.mediaOffEl(p)); this.img = null;
      } else {
        const im = this.img = document.createElement("img");
        im.alt = base(p); im.draggable = false;
        im.addEventListener("load", () => updateTitle());
        im.addEventListener("error", () => { im.classList.add("mod-broken"); updateTitle(); });
        im.src = src;
        box.appendChild(im);
      }
      this.contentEl.replaceChildren(box);
      updateTitle();
    }
  }
  const make = Object.defineProperty(leaf => new ImageView(leaf), Symbol.for("opensidian.coreView"), { value: true });
  try {
    const r = PLG.app.viewRegistry;
    r.registerView("image", make);
    const ex = Ed.IMG_EXTS.filter(x => !r.isExtensionRegistered(x));
    if (ex.length) r.registerExtensions(ex, "image");
  } catch (e) { console.error("[image] view:", e); return null; }
  return { ImageView };
})();
async function openImage(path, ev, how) {   // how: as openPdf — undefined = by the event (plain in place, ctrl/middle new tab) | "tab" | "split"
  if (!IMGV) { say("The image view is not available", "img"); return null; }
  const nt = ev && (ev.button === 1 || ev.ctrlKey || ev.metaKey);
  const leaf = how === "split" ? PLG.app.workspace.getLeaf("split", "vertical") : PLG.app.workspace.getLeaf(how === "tab" || nt ? "tab" : false);
  await leaf.setViewState({ type: "image", state: { file: path }, active: true });
  return leaf;
}
function imgvTok() {           // issue #102: [imgrow:] explorer image rows, [imgv:] the image view on screen
  const esc = s => String(s).replace(/[[\]|@]/g, "_"), vis = e => !!e && e.getClientRects().length > 0;
  const c = e => { const r = e.getBoundingClientRect(); return Math.round(r.x + r.width / 2) + "," + Math.round(r.y + r.height / 2); };
  let t = "";
  const rows = [...document.querySelectorAll("#tree .trow.file")].filter(r => vis(r) && Ed.isImg(r.dataset.file || ""));
  if (rows.length) t += " [imgrow:" + rows.map(r => esc(r.dataset.file) + "@" + c(r)).join("|") + "]";
  let v = null;
  try { v = PLG && PLG.app.workspace.getLeavesOfType("image").map(l => l.view).find(x => x && vis(x.containerEl)) || null; } catch (_) {}
  if (!v || !v.path) return t;
  const im = v.img;
  if (!im) return t + " [imgv:" + esc(v.path) + "|M|-]";
  const b = im.getBoundingClientRect(), ok = im.complete && im.naturalWidth > 0;
  return t + " [imgv:" + esc(v.path) + "|" + (ok ? im.naturalWidth + "x" + im.naturalHeight + "L" : im.classList.contains("mod-broken") ? "B" : "-") +
         "|" + [b.x, b.y, b.width, b.height].map(Math.round).join(",") + "]";
}
/* issue #140: the audio view. A recording (Ed.AUDIO_EXTS) opened from the explorer or a bookmark shows in an "audio"
   leaf (stock 1.13.7's view type and state {file}, as "image" / "pdf"), a player centred in the pane. The player is ONE
   Ed.audioEl — the embed's own element — so the bytes path (media_read -> blob:), the off-screen sweep and #139's
   CLICK-TO-PLAY on a restricted page (preload none, nothing read before the press) are the embed's, not a copy. It is
   minted only for a path the media list holds (mediaCache, the EXACT vault path — no basename-suffix match: the target
   is pct-encoded, so Ed.audioRel's exact match wins); anything else is the R29.4 banner. how: as openPdf. */
const AUDV = (() => {
  if (!PLG || !PLG.X || !PLG.X.ItemView) return null;
  const base = p => { const b = String(p).split("/").pop(), d = b.lastIndexOf("."); return d > 0 ? b.slice(0, d) : b; };
  class AudioView extends PLG.X.ItemView {
    constructor(leaf) { super(leaf); this.navigation = true; this.icon = "lucide-file-audio"; this.path = null; this.box = null; this.contentEl.classList.add("audio-view"); }
    getViewType() { return "audio"; }
    getDisplayText() { return this.path ? base(this.path) : "Audio"; }
    getState() { return this.path ? { file: this.path } : {}; }
    async setState(st) {
      const p = st && typeof st.file === "string" ? st.file.replace(/^\/+/, "") : "";
      // same path: keep the player (and its playback) unless the last open was the not-found banner (restored file)
      if (!p || !Ed.isAudio(p) || (p === this.path && this.box && !this.box.querySelector(".imgmiss"))) return;
      this.path = p;
      try { const f = PLG.app.vault.getAbstractFileByPath(p); this.file = f || null; } catch (_) { this.file = null; }
      const box = this.box = document.createElement("div");
      box.className = "audio-container";
      if (Array.isArray(mediaCache) && mediaCache.includes(p)) box.appendChild(Ed.audioEl(Ed.pctEnc(p), base(p)));
      else {                                    // not in the media list (gone, hidden, symlinked): the banner, no read
        const s = document.createElement("span");
        s.className = "imgmiss audiomiss"; s.dataset.miss = p;
        box.appendChild(s);
      }
      this.contentEl.replaceChildren(box);
      updateTitle();
    }
  }
  const make = Object.defineProperty(leaf => new AudioView(leaf), Symbol.for("opensidian.coreView"), { value: true });
  try {
    const r = PLG.app.viewRegistry;
    r.registerView("audio", make);
    const ex = Ed.AUDIO_EXTS.filter(x => !r.isExtensionRegistered(x));
    if (ex.length) r.registerExtensions(ex, "audio");
  } catch (e) { console.error("[audio] view:", e); return null; }
  return { AudioView };
})();
async function openAudio(path, ev, how) {   // issue #140 — how: as openPdf (undefined = by the event | "tab" | "split")
  if (!AUDV) { say("The audio view is not available", "audio"); return null; }
  const nt = ev && (ev.button === 1 || ev.ctrlKey || ev.metaKey);
  const leaf = how === "split" ? PLG.app.workspace.getLeaf("split", "vertical") : PLG.app.workspace.getLeaf(how === "tab" || nt ? "tab" : false);
  await leaf.setViewState({ type: "audio", state: { file: path }, active: true });
  return leaf;
}
/* issue #140: the file a VIEWER tab shows — an image / PDF / audio leaf ("unk" tab of utype image|pdf|audio) -> its
   vault path, else null. What a tab drag, the tab menu and "Bookmark the active tab..." bookmark it as: stock's
   plain {"type":"file","path"} item (rust BmNode::Path), exactly as a canvas (cvTabPath). */
const VF_TYPES = ["image", "pdf", "audio"];
function vfTabPath(t) {
  if (!t || t.kind !== "unk" || !VF_TYPES.includes(t.utype) || !PLG) return null;
  try {
    const l = PLG.app.workspace.getLeavesOfType(t.utype).find(x => x && x._t === t);
    if (l && l.view && l.view.path) return String(l.view.path);
  } catch (_) {}
  try { const f = t.raw && t.raw.state && t.raw.state.state && t.raw.state.state.file; if (f) return String(f); } catch (_) {}
  return null;
}
const fileTabPath = t => cvTabPath(t) || vfTabPath(t);   // a canvas or a viewer tab: bookmarked by its PATH
function audvTok() {           // issue #140: [audv:<path>|<state>|x,y,w,h|rs,ns,err] the audio view on screen (state: the embed's st, c2p, idle, miss)
  const esc = s => String(s).replace(/[[\]|@]/g, "_"), vis = e => !!e && e.getClientRects().length > 0;
  let v = null;
  try { v = PLG && PLG.app.workspace.getLeavesOfType("audio").map(l => l.view).find(x => x && vis(x.containerEl)) || null; } catch (_) {}
  if (!v || !v.path || !v.box) return "";
  const s = v.box.firstElementChild;
  if (!s || s.classList.contains("imgmiss")) return " [audv:" + esc(v.path) + "|miss|-]";
  const b = s.getBoundingClientRect();
  const st = s.dataset.st || (s.dataset.c2p ? "c2p" : "idle");
  // media: readyState,networkState,error code (0 = none) of the player — why a load stalled
  const a = s.querySelector("audio"), m = a ? [a.readyState, a.networkState, a.error ? a.error.code : 0, a.paused ? "p" : "P", a.currentSrc ? a.currentSrc.slice(0, 4) : "-"].join(",") : "-";
  // every <audio> in the document (rs.ns.paused): a second element shadowing the view's player shows here
  const all = [...document.querySelectorAll("audio")].slice(0, 4).map(x => x.readyState + "." + x.networkState + "." + (x.paused ? "p" : "P") + (x.isConnected ? "" : "d")).join(";");
  return " [audv:" + esc(v.path) + "|" + st + "|" + [b.x, b.y, b.width, b.height].map(Math.round).join(",") + "|" + m + "|all=" + all + "]";
}
/* goal canvas-core: "Create new canvas" (command) and "New canvas" (explorer menus). The file is made
   through canvas_io create (O_EXCL: an existing name is never overwritten — the next free
   "Untitled N.canvas" is taken instead), holds an empty JSON Canvas document, and opens in a canvas tab.
   `folder` = vault-relative folder ("" = the vault root). Off (view type unregistered) -> nothing created. */
async function cmdNewCanvas(folder) {
  if (!state) return null;
  if (!CANVAS || !CANVAS.isRegistered()) { say("Canvas is turned off (Settings › Community plugins › Core plugins)", "canvas"); return null; }
  const dir = folder ? String(folder).replace(/\/+$/, "") + "/" : "";
  const body = CANVAS.model.serializeCanvas({ nodes: [], edges: [] });
  for (let i = 0; i < 100; i++) {
    const p = dir + "Untitled" + (i ? " " + i : "") + ".canvas";
    try { await inv("canvas_io", { op: "create", path: p, data: body }); }
    catch (e) { if (/EEXIST/.test(String(e && e.message || e))) continue; say(String(e && e.message || e), "canvas"); return null; }
    await refreshTree();
    /* goal cvf-create CVR-A-002: the new board takes the CURRENT tab (the active note / board goes), unless that
       tab is pinned. The leaf shim opens a typed view beside its tab, so the old tab is saved first and closed
       after the board is up. CVR-A-005: then its header title is focused and selected for a rename. */
    const g = fg(), t0 = g && g.active >= 0 ? g.tabs[g.active] : null;
    if (t0 && !t0.pinned) { try { await flushSave(g); } catch (_) {} }
    const leaf = await openCanvas(p);
    if (t0 && !t0.pinned && leaf) {
      const i = g.tabs.indexOf(t0);
      if (i >= 0 && g.tabs[g.active] !== t0) { try { await closeTab(g, i, "user-close", "canvas-new", true); } catch (e) { console.error("[canvas] replace tab:", e); } }
    }
    try { const v = leaf && leaf.view; if (v && v.editTitle) v.editTitle(); } catch (_) {}
    return p;
  }
  say("Could not find a free name for the new canvas", "canvas");
  return null;
}
function canvasFileMenu(e, p) {             // right-click a .canvas row in the explorer (CVR-A-083: the file menu, six groups)
  e.preventDefault();
  e.stopPropagation();
  closeMenu();
  const m = document.createElement("div");
  m.className = "ctxmenu";
  const { item, sep } = bmMenuItems(m);
  const here = p.includes("/") ? p.slice(0, p.lastIndexOf("/")) : "";
  item(I18N.m("Open in new tab"),    () => openCanvas(p));
  item(I18N.m("Open to the right"),  () => openCanvas(p, "split"));
  item(I18N.m("Open in new window"), null, "Single-window app: there is no second window to open into");
  sep();
  item(I18N.m("Make a copy"), () => cvCopy(p));
  const mv = document.createElement("div");
  mv.textContent = "Move file to...";
  m.appendChild(mv);
  mv.onmousedown = ev => ev.stopPropagation();
  mv.onclick = async () => {                // the menu stays open and becomes the folder list (the note menu's in-place picker)
    let fl = [];
    try { fl = await inv("list_folders"); } catch (_) { fl = []; }
    m.innerHTML = "";
    if (here) item(I18N.m("(vault root)"), () => cvMoveTo(p, ""));
    for (const f of fl) if (f !== here) item(f, () => cvMoveTo(p, f));
    if (!m.children.length) item(I18N.m("(no other folder)"), null, "The vault has no other folder");
    clampMenu(m);                        // re-clamp NOW: updateTitle() below must publish [mg:]/[mgy:] of the PLACED list
    setTimeout(() => { clampMenu(m); updateTitle(); }, 0);   // late layout (fonts/async rows) re-clamps AND re-publishes
    updateTitle();
  };
  item(bmHasPath(p) ? "Remove bookmark" : "Bookmark", () => toggleBmPath(p));   // issue #31 (D3): stock's {type:"file",path} item
  sep();
  item(I18N.m("Copy path"), null, "Missing subsystem: a programmatic clipboard write (clipboard access exists only inside real copy/paste events, ui/editor.js)");
  sep();
  if (frOn()) item(I18N.m("Open version history"), () => { closeMenu(); FR.open(p); });   // WIRED: goal fh098, the File recovery modal for this canvas (snapshots are taken of Markdown only, stock A1)
  sep();
  item(I18N.m("Open in default app"), null, "Missing subsystem: a file-path opener — open_external takes a URL, not a vault path");
  item(I18N.m("Show in system explorer"), null, "Missing subsystem: a file-manager handler");
  sep();
  item(I18N.m("Rename..."), () => { if (!exRenStart("canvas", p)) cvRename(p); });   // issue #101 / CVR-A-085: inline in the row (cv-vault CV-147's prompt only if the row is not painted)
  item(I18N.m("Delete"), () => cvDelete(p));       // cv-vault CV-148
  m.dataset.mt = "canvas:" + p.replace(/[|\]]/g, "");
  placeMenu(m, e.clientX, e.clientY);
}
/* CVR-A-083 Make a copy: "<name> 1.canvas" (the next free number) beside the original, the same bytes,
   created O_EXCL through canvas_io, then opened. */
async function cvCopy(p) {
  let body;
  try { body = await inv("canvas_io", { op: "read", path: p }); } catch (err) { say(String(err && err.message || err), "canvas"); return null; }
  const base = p.replace(/\.canvas$/i, "");
  for (let i = 1; i < 100; i++) {
    const np = base + " " + i + ".canvas";
    try { await inv("canvas_io", { op: "create", path: np, data: body }); }
    catch (err) { if (/EEXIST/.test(String(err && err.message || err))) continue; say(String(err && err.message || err), "canvas"); return null; }
    await refreshTree();
    await openCanvas(np);
    return np;
  }
  say("Could not find a free name for the copy", "canvas");
  return null;
}
/* CVR-A-083 Move file to: canvas_io rename into <folder>/ (same file name; never over an existing entry).
   Every open tab on the canvas stays and follows it to the new path (cvRetarget). */
async function cvMoveTo(p, folder) {
  const np = (folder ? String(folder).replace(/\/+$/, "") + "/" : "") + p.split("/").pop();
  if (np === p) return null;
  return (await cvRetarget(p, np)) ? np : null;
}
/* goal cv-vault CV-147/148: rename and delete a canvas from its explorer row. Rename reuses the rename prompt
   (#rnbox, [modal:rn]) with the name minus ".canvas", same folder; delete reuses the confirmation (#delbox,
   [modal:del]) and moves the file to .trash (canvas_io trash). An open canvas tab on the file is closed before a
   delete (its pending save lands); a rename keeps every tab and points it at the new path (cvRetarget, CVR-A-086). */
const cvLeavesOf = p => { try { return PLG.app.workspace.getLeavesOfType("canvas").filter(l => l.view && l.view.path === p); } catch (_) { return []; } };
async function cvCloseLeaves(p) {
  const ls = cvLeavesOf(p);
  for (const l of ls) { try { if (l.view.flush) await l.view.flush(); } catch (_) {} try { await l.detach(); } catch (_) {} }
  return ls.length;
}
/* CVR-A-086: rename / move a canvas through canvas_io and keep every tab on it: each leaf lands its pending save
   first, then after the rename it is pointed at the new path in place (CanvasView.setState loads it), so the tab
   count stays and every tab retitles. A failed rename leaves the leaves where they were. */
async function cvRetarget(old, np) {
  const ls = cvLeavesOf(old);
  for (const l of ls) { try { if (l.view.flush) await l.view.flush(true); } catch (_) {} }
  try { await inv("canvas_io", { op: "rename", path: old, data: np }); }
  catch (err) { say(String(err && err.message || err), "canvas"); await refreshTree(); return false; }
  await refreshTree();
  await refreshBm();                       // issue #31: rust moved any bookmark of the old path (canvas_io rename)
  for (const l of ls) { try { await l.setViewState({ type: "canvas", state: Object.assign({}, l.view.getState(), { file: np }) }); } catch (err) { console.error("[canvas] retarget:", err); } }
  for (const h of groups()) renderTabs(h);
  updateTitle();
  return true;
}
let cvRenamePending = null;
window.__osCvRetarget = (old, np) => cvRetarget(old, np);   // goal cvf-create CVR-A-005/018: the canvas header title renames through here
function cvRename(p) {
  const inp = $("rninput");
  cvRenamePending = p;
  $("rnbox").hidden = false;
  inp.value = p.split("/").pop().replace(/\.canvas$/i, "");
  inp.focus();
  inp.select();
  updateTitle();
}
new MutationObserver(() => { if ($("rnbox").hidden) cvRenamePending = null; }).observe($("rnbox"), { attributes: true, attributeFilter: ["hidden"] });
$("rnbox").addEventListener("keydown", async e => {     // capture on the box: runs before #rninput's own (note) handler
  if (!cvRenamePending || e.target !== $("rninput")) return;
  if (e.key !== "Enter" && e.key !== "Escape") return;
  e.preventDefault(); e.stopPropagation();
  const old = cvRenamePending;
  const nn = $("rninput").value.trim().replace(/\.canvas$/i, "");
  $("rnbox").hidden = true;
  cvRenamePending = null;
  updateTitle();
  if (e.key === "Escape" || !nn || /[\\/]/.test(nn)) return;
  const dir = old.includes("/") ? old.slice(0, old.lastIndexOf("/") + 1) : "";
  const np = dir + nn + ".canvas";
  if (np === old) return;
  await cvRetarget(old, np);
}, true);
function cvDelete(p) {
  openDelete(p, 0, 0);
  delPending.canvas = true;
}
/* goal cvf-links: a canvas in the link graph. The vault's canvases are read through canvas_io (list + read) into
   ONE model: per canvas its file cards (a link to that file) and the [[wikilinks]] of its text cards (a link each,
   the card text is the snippet). Backlinks, the status-bar count, search and the global graph all read it. Cached
   briefly and dropped on a tree refresh / canvas change, so a burst of panes reads the vault's canvases once. */
var cvLM = null, cvLMt = 0;   // var: a pane may ask before this line runs
var CV_LM_MAX = 500, CV_LM_TTL = 3000;
function cvLinkDirty() { cvLM = null; }
function cvLinkModel() {
  if (!CANVAS || !CANVAS.isRegistered()) return Promise.resolve([]);
  const now = Date.now();
  if (cvLM && now - cvLMt < CV_LM_TTL) return cvLM;
  cvLMt = now;
  const p = (async () => {
    let all = [];
    try { all = (await inv("canvas_io", { op: "list", path: "" })) || []; } catch (_) { return []; }
    const docs = await Promise.all(all.slice(0, CV_LM_MAX).map(c => inv("canvas_io", { op: "read", path: c }).then(s => JSON.parse(s), () => null).catch(() => null)));
    return all.slice(0, CV_LM_MAX).map((c, i) => {
      const d = docs[i], ns = d && Array.isArray(d.nodes) ? d.nodes.filter(n => n && typeof n === "object") : [];
      const refs = [], texts = [];
      for (const n of ns) {
        if (n.type === "file" && typeof n.file === "string") refs.push({ to: n.file, file: true, text: n.file });
        else if (n.type === "text" && typeof n.text === "string") {
          texts.push(n.text);
          for (const m of n.text.matchAll(/\[\[([^\]\n]+?)\]\]/g)) refs.push({ to: m[1], file: false, text: n.text });
        }
      }
      return { canvas: c, refs, texts };
    });
  })();
  cvLM = p;
  p.catch(() => { if (cvLM === p) cvLM = null; });
  return p;
}
/* a canvas ref -> the note it names (notesCache name, no .md), or null. A file card names a vault path exactly;
   a text-card [[link]] resolves like a note link: exact name, else the shortest note whose basename matches. */
function cvRefNote(to, file) {
  let t = String(to || "");
  if (file) { if (!/\.md$/i.test(t)) return null; }
  else t = t.split("|")[0].split("#")[0].trim();
  t = t.replace(/\.md$/i, "");
  if (!t) return null;
  if (notesCache.includes(t)) return t;
  if (file) return null;
  const lc = t.toLowerCase();
  const c = notesCache.filter(x => x.toLowerCase() === lc || (!lc.includes("/") && x.toLowerCase().endsWith("/" + lc)));
  c.sort((a, b) => a.length - b.length || a.localeCompare(b));
  return c[0] || null;
}
/* a [[link]] target -> the canvas path it names among `list`, or null: the vault path, else (no folder given)
   the shortest canvas with that file name. Case-insensitive, anchors and aliases dropped. */
function cvRefCanvas(to, list) {
  const t = String(to || "").split("|")[0].split("#")[0].trim().toLowerCase();
  if (!/\.canvas$/.test(t)) return null;
  const ex = list.find(c => c.toLowerCase() === t);
  if (ex) return ex;
  if (t.includes("/")) return null;
  const c = list.filter(x => x.toLowerCase().split("/").pop() === t).sort((a, b) => a.length - b.length || a.localeCompare(b));
  return c[0] || null;
}
async function cvFindCanvas(n) { return cvRefCanvas(n, (await cvLinkModel()).map(c => c.canvas)); }
/* notes linking a canvas: [{note, canvas, ln, text}] one per link. Only notes that mention "canvas" at all can
   (search narrows them), each read once. */
async function cvNoteCanvasLinks() {
  const list = (await cvLinkModel()).map(c => c.canvas);
  if (!list.length) return [];
  let hits = [];
  try { hits = (await inv("search", { query: "canvas" })) || []; } catch (_) { return []; }
  const notes = [...new Set(hits.map(h => h.note))].slice(0, 300);
  const bodies = await Promise.all(notes.map(n => inv("read_note", { name: n }).catch(() => "")));
  const out = [];
  notes.forEach((n, i) => String(bodies[i] || "").split("\n").forEach((l, ln) => {
    for (const m of l.matchAll(/!?\[\[([^\]\n]+?)\]\]/g)) { const c = cvRefCanvas(m[1], list); if (c) out.push({ note: n, canvas: c, ln, text: l.trim().slice(0, 200) }); }
  }));
  return out;
}
/* the backlinks of a CANVAS: the notes linking it, one entry per note with its link lines (backlinks_ctx shape) */
async function cvCanvasBacklinks(p) {
  const by = new Map();
  for (const l of await cvNoteCanvasLinks()) {
    if (l.canvas !== p) continue;
    const b = by.get(l.note) || { note: l.note, lines: [], n: 0 };
    if (!b.lines.length || b.lines[b.lines.length - 1][0] !== l.ln) b.lines.push([l.ln, l.text]);
    b.n++; by.set(l.note, b);
  }
  return [...by.values()].sort((a, b) => a.note.localeCompare(b.note));
}
/* issue-48: the NOTE behind a plugin-view tab (an Excalidraw board is its .md file, stock:
   docs/issue-48/STOCK.md S1/S5) as the name a bookmark stores (path without .md), or null.
   A canvas keeps its own path (cvTabPath) and stays unbookmarkable here. */
function pvNoteName(t) {
  if (!t || t.kind !== "unk" || t.utype === "canvas" || !PLG) return null;
  let p = null;
  try {
    const l = PLG.app.workspace.getLeavesOfType(t.utype).find(x => x && x._t === t);
    if (l && l.view && l.view.file && l.view.file.path) p = String(l.view.file.path);
  } catch (_) {}
  if (!p) try { const f = t.raw && t.raw.state && t.raw.state.state && t.raw.state.state.file; if (f) p = String(f); } catch (_) {}
  return p && /\.md$/i.test(p) ? p.slice(0, -3) : null;
}
/* the canvas a tab shows (a canvas plugin-view tab), or null */
function cvTabPath(t) {
  if (!t || t.kind !== "unk" || t.utype !== "canvas" || !PLG) return null;
  try {
    const v = PLG.app.workspace.getLeavesOfType("canvas").find(l => l && l._t === t);
    if (v && v.view && v.view.path) return v.view.path;
  } catch (_) {}
  try { const f = t.raw && t.raw.state && t.raw.state.state && t.raw.state.state.file; if (f) return String(f); } catch (_) {}
  return null;
}
/* a [[X.canvas]] link / embed click: open the canvas (never create X.canvas.md). true if handled. */
async function cvLinkOpen(n, an) {
  if (an || !/\.canvas$/i.test(String(n || "")) || !CANVAS || !CANVAS.isRegistered()) return false;
  const p = await cvFindCanvas(n);
  if (!p) return false;
  await cvOpenHere(p);
  return true;
}
async function cvOpenHere(p) {   // the link's own leaf (stock: a plain click navigates in place; views.js openTyped swaps the note tab for the canvas)
  const leaf = PLG.app.workspace.getLeaf(false);
  if (leaf) await leaf.setViewState({ type: "canvas", state: { file: p }, active: true });
  else await openCanvas(p);
}
/* goal cvf-links CVR-A-101: canvas text cards in global search. Plain terms only (all must occur in one card,
   case-insensitive); a query with operators / quotes is the note grammar's alone. [{canvas, snippet}] */
async function cvSearch(q) {
  q = String(q || "").trim();
  if (!q || /[:"()\[\]]|(^|\s)-|\bOR\b/.test(q)) return [];
  const terms = q.toLowerCase().split(/\s+/).filter(Boolean);
  const out = [];
  for (const c of await cvLinkModel())
    for (const t of c.texts) {
      const lc = t.toLowerCase();
      if (!terms.every(w => lc.includes(w))) continue;
      const line = t.split("\n").find(l => l.toLowerCase().includes(terms[0])) || t;
      out.push({ canvas: c.canvas, snippet: line.trim().slice(0, 200) });
    }
  return out;
}
/* goal cvf-links CVR-A-102: the global graph's feed + the canvases: one node per canvas (named with its
   extension), a link per file card / text-card [[link]] to a note, and one per note link to a canvas */
async function cvGraphFeed(p) {
  const [gr, m, nl] = await Promise.all([p, cvLinkModel(), cvNoteCanvasLinks()]);
  if (!m.length || !gr || !Array.isArray(gr.nodes) || !Array.isArray(gr.edges)) return gr;
  const nodes = gr.nodes.slice(), edges = gr.edges.slice(), col = Array.isArray(gr.col) ? gr.col.slice() : gr.col;
  const ix = new Map(nodes.map((nd, i) => [nd.name, i]));
  const add = name => {
    if (!ix.has(name)) { ix.set(name, nodes.length); nodes.push({ name, resolved: true }); if (Array.isArray(col)) col.push(-1); }
    else { const i = ix.get(name); if (!nodes[i].resolved) nodes[i] = { name, resolved: true }; }
    return ix.get(name);
  };
  const seen = new Set(edges.map(([a, b]) => a + ">" + b));
  const link = (a, b) => { if (a !== b && !seen.has(a + ">" + b)) { seen.add(a + ">" + b); edges.push([a, b]); } };
  for (const c of m) {
    const a = add(c.canvas);
    for (const r of c.refs) { const t = cvRefNote(r.to, r.file); if (t && ix.has(t)) link(a, ix.get(t)); }
  }
  for (const l of nl) if (ix.has(l.note) && ix.has(l.canvas)) link(ix.get(l.note), ix.get(l.canvas));
  return Object.assign({}, gr, { nodes, edges, col });
}
/* goal cv-vault CV-141 + cvf-links CVR-A-099/100: the canvases with a file card on this note or a text card
   linking it. [{canvas, cards: <links>, lines: [<snippet>]}] — a file card's snippet is its path, a text
   card's its text. Never throws: off / failed -> no canvas rows. */
async function cvBacklinks(n) {
  if (!CANVAS || !CANVAS.isRegistered() || !n) return [];
  const want = String(n).replace(/\.md$/i, "");
  let m = [];
  try { m = await cvLinkModel(); } catch (_) { return []; }
  const out = [];
  for (const c of m) {
    const hits = c.refs.filter(r => cvRefNote(r.to, r.file) === want);
    if (hits.length) out.push({ canvas: c.canvas, cards: hits.length, lines: hits.map(r => String(r.text).replace(/\s+/g, " ").trim().slice(0, 200)) });
  }
  return out.sort((a, b) => a.canvas.localeCompare(b.canvas));
}
/* goal cv-vault CV-139/140: a canvas embedded in a note. The renderer leaves `![[X.canvas]]` as "!" + a wiki
   link; the reading view swaps that pair for span.cv-embed[data-canvas] and paints the canvas as SHAPES ONLY —
   one rect per node, one path per edge, no card text (a preview, not a second editor). A click opens the
   canvas. The file is read through canvas_io; a missing / unreadable one keeps the plain link. */
function cvEmbedFill(root) {
  if (!CANVAS || !CANVAS.isRegistered() || !root) return;
  for (const a of root.querySelectorAll('a.wiki[data-note$=".canvas" i]')) {
    const bang = a.previousSibling;
    if (!bang || bang.nodeType !== 3 || !bang.nodeValue.endsWith("!") || a.dataset.anchor) continue;
    bang.nodeValue = bang.nodeValue.slice(0, -1);
    const s = document.createElement("span");
    s.className = "cv-embed";
    s.style.cssText = "display:block;height:260px;margin:.5em 0;border:1px solid var(--background-modifier-border);border-radius:8px;cursor:pointer;overflow:hidden";
    s.dataset.canvas = a.dataset.note;
    s.title = a.dataset.note;
    s.setAttribute("role", "link");
    a.replaceWith(s);
    s.onclick = e => { e.preventDefault(); e.stopPropagation(); if (s.dataset.path) cvOpenHere(s.dataset.path); };
    cvEmbedPaint(s, a);
  }
}
async function cvEmbedPaint(s, link) {   // link: the reading view's a.wiki to restore; null = a live-preview span (editor.js), kept text-free
  if (!link && !s._cvEmb) {
    s._cvEmb = true;
    s.style.cssText = "display:block;height:260px;margin:.5em 0;border:1px solid var(--background-modifier-border);border-radius:8px;cursor:pointer;overflow:hidden";
    s.title = s.dataset.canvas; s.setAttribute("role", "link"); s.contentEditable = "false";
    s.addEventListener("mousedown", e => { if (e.button === 0 && s.dataset.path) { e.preventDefault(); e.stopPropagation(); cvOpenHere(s.dataset.path); } });
  }
  const want = s.dataset.canvas;
  let p = null, doc = null;
  try {
    const all = await inv("canvas_io", { op: "list", path: "" });
    // issue #180: an embed resolves exactly like a [[x.canvas]] link (stock 1.13.7): case-insensitive, and a
    // path whose folder does not exist is unresolved — never a same-named canvas in another folder
    p = cvRefCanvas(want, all);
    if (p) doc = JSON.parse(await inv("canvas_io", { op: "read", path: p }));
  } catch (_) { doc = null; }
  if (!s.isConnected) return;
  if (!p || !doc || !Array.isArray(doc.nodes)) { if (link) s.replaceWith(document.createTextNode("!"), link); else { s.dataset.miss = want; s.style.height = "2em"; } return; }
  s.dataset.path = p;
  const num = v => (typeof v === "number" && isFinite(v) ? v : 0);
  const ns = doc.nodes.filter(n => n && typeof n === "object");
  const byId = new Map(ns.map(n => [n.id, n]));
  let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
  for (const n of ns) { x0 = Math.min(x0, num(n.x)); y0 = Math.min(y0, num(n.y)); x1 = Math.max(x1, num(n.x) + num(n.width)); y1 = Math.max(y1, num(n.y) + num(n.height)); }
  if (!ns.length) { x0 = y0 = 0; x1 = y1 = 100; }
  const pad = 20, NS = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(NS, "svg");
  svg.setAttribute("viewBox", [x0 - pad, y0 - pad, x1 - x0 + 2 * pad, y1 - y0 + 2 * pad].join(" "));
  svg.setAttribute("preserveAspectRatio", "xMidYMid meet");
  const el = (t, at) => { const e = document.createElementNS(NS, t); for (const k in at) e.setAttribute(k, at[k]); svg.appendChild(e); return e; };
  for (const n of [...ns.filter(n => n.type === "group"), ...ns.filter(n => n.type !== "group")])   // groups underneath
    el("rect", { x: num(n.x), y: num(n.y), width: Math.max(0, num(n.width)), height: Math.max(0, num(n.height)), rx: 8,
                 class: "cv-emb-node" + (n.type === "group" ? " is-group" : ""),
                 style: "fill:" + (n.type === "group" ? "none" : "var(--background-secondary)") +
                        ";stroke:var(--background-modifier-border);stroke-width:2;vector-effect:non-scaling-stroke" + (n.type === "group" ? ";stroke-dasharray:6 4" : "") });
  const side = (n, sd, o) => {
    const x = num(n.x), y = num(n.y), w = num(n.width), h = num(n.height);
    const s2 = sd || (Math.abs(o.x - (x + w / 2)) > Math.abs(o.y - (y + h / 2)) ? (o.x > x + w / 2 ? "right" : "left") : (o.y > y + h / 2 ? "bottom" : "top"));
    return s2 === "left" ? [x, y + h / 2] : s2 === "right" ? [x + w, y + h / 2] : s2 === "top" ? [x + w / 2, y] : [x + w / 2, y + h];
  };
  const mid = n => ({ x: num(n.x) + num(n.width) / 2, y: num(n.y) + num(n.height) / 2 });
  for (const e of Array.isArray(doc.edges) ? doc.edges : []) {
    const a = e && byId.get(e.fromNode), b = e && byId.get(e.toNode);
    if (!a || !b) continue;
    const [ax, ay] = side(a, e.fromSide, mid(b)), [bx, by] = side(b, e.toSide, mid(a));
    el("path", { d: "M" + ax + " " + ay + " L" + bx + " " + by, class: "cv-emb-edge",
                 style: "fill:none;stroke:var(--text-faint);stroke-width:2;vector-effect:non-scaling-stroke" });
  }
  svg.style.cssText = "display:block;width:100%;height:100%";
  s.textContent = "";
  s.appendChild(svg);
  updateTitle();
}
/* cvf-links CVR-A-095: the live-preview widget is a CLONE of the parsed span (editor.js Leaf.toDOM), which drops
   the listener and was never painted (the parsed original is not in the document). Paint each clone as CM6 mounts it. */
const cvEmbObs = new MutationObserver(ms => {
  for (const m of ms) for (const n of m.addedNodes) {
    if (n.nodeType !== 1) continue;
    const L = n.classList.contains("cv-embed") ? [n] : [...n.getElementsByClassName("cv-embed")];
    for (const s of L) if (!s._cvEmb && s.closest(".cm-editor")) cvEmbedPaint(s, null);
  }
});
if (document.body) cvEmbObs.observe(document.body, { childList: true, subtree: true });
else document.addEventListener("DOMContentLoaded", () => cvEmbObs.observe(document.body, { childList: true, subtree: true }));
/* census [cvemb:<path>@x,y|r=<rects>|p=<paths>|txt=<chars>] — the first painted canvas embed of the focused note view */
/* census [gfl:gg@<group id>=<a>><b>;...] — the links the focused global graph draws, by node name (up to 80) */
function cvGflTok() {
  const g = state && fg(), t = g && g.active >= 0 ? g.tabs[g.active] : null;
  if (!t || t.kind !== "gg" || !g.graphOn || !g.graphLinks) return "";
  const L = g.graphLinks();
  if (L.length > 80) return " [gfl:gg@" + g.id + "=" + L.length + "]";
  return " [gfl:gg@" + g.id + "=" + L.map(([a, b]) => String(a).replace(/[[\];>|]/g, "_") + ">" + String(b).replace(/[[\];>|]/g, "_")).join(";") + "]";
}
function cvEmbTok() {
  const g = state && fg();
  if (!g || !g.preview) return "";
  const e = [...g.preview.querySelectorAll("span.cv-embed[data-path]"), ...(g.lp ? g.lp.querySelectorAll("span.cv-embed[data-path]") : [])].find(x => x.getClientRects().length > 0 && x.querySelector("svg"));
  if (!e) return "";
  const r = e.getBoundingClientRect();
  return " [cvemb:" + e.dataset.path.replace(/[[\]|@]/g, "_") + "@" + Math.round(r.x + r.width / 2) + "," + Math.round(r.y + r.height / 2) +
         "|r=" + e.querySelectorAll("rect").length + "|p=" + e.querySelectorAll("path").length + "|txt=" + e.textContent.length + "]";
}
function cvBacklinkRows(box, cvb) {   // one row per canvas + one line per link (a file card / a text card's [[link]])
  for (const b of cvb) {
    const row = document.createElement("div");
    row.className = "blnote open"; row.dataset.ol = "bt:" + b.canvas;
    row.innerHTML = '<span class="tc">' + CHEV + '</span><span class="bln"></span><span class="scount"></span>';
    row.querySelector(".bln").textContent = b.canvas;
    row.querySelector(".scount").textContent = b.cards;
    row.title = b.canvas;
    const kids = document.createElement("div");
    for (const text of b.lines || []) {
      const d = document.createElement("div");
      d.className = "blline"; d.dataset.ol = "bl:" + b.canvas;
      String(text).split(/(\[\[[^\]]*\]\])/).forEach((part, i) => {
        const el = i % 2 ? document.createElement("mark") : document.createTextNode(part);
        if (i % 2) el.className = "search-result-file-matched-text";   // #323: stock match class
        if (i % 2) el.textContent = part;
        d.appendChild(el);
      });
      d.onclick = () => openCanvas(b.canvas);
      kids.appendChild(d);
    }
    row.querySelector(".tc").onclick = e => {
      e.stopPropagation();
      row.classList.toggle("open"); kids.hidden = !row.classList.contains("open");
    };
    row.onclick = () => openCanvas(b.canvas);
    box.appendChild(row); box.appendChild(kids);
  }
}
async function cvTrash(p) {
  await cvCloseLeaves(p);
  try { await inv("canvas_io", { op: "trash", path: p }); }
  catch (err) { say(String(err && err.message || err), "canvas"); }
  await refreshTree();
  updateTitle();
}
/* goal cvf-filecards: [cvfact:tree=<the explorer's active row: note path .md | board path | ->|bl=<status-bar backlinks text | ->]
   emitted whether or not a board is on screen (a note's status-bar count is read through it too). */
function cvfactTok(esc) {
  try {
    const ar = document.querySelector("#tree .trow.active");
    const an = ar ? (ar.dataset.note != null ? ar.dataset.note + ".md" : ar.dataset.canvas || ar.dataset.file || "-") : "-";
    const g = fg(), bl = g && g.status && !g.status.hidden && g.stBl ? String(g.stBl.textContent || "").trim() : "";
    return " [cvfact:tree=" + esc(an) + "|bl=" + esc(bl || "-") + "]";
  } catch (_) { return ""; }
}
/* goal canvas-core census: [cvrow:<path>@x,y|...] the painted .canvas rows of the explorer;
   [cvdir:<folder>@x,y|...] the painted folder rows (only while a .canvas row is listed, at most 8);
   for the first canvas view on screen [cv:<path>|n=<nodes>|e=<edges>|err=0|1|dirty=0|1|saves=<n>|on=0|1],
   [cvn:<id>@x,y,w,h|...] its painted node rects (client px, at most 16), [cvadd:x,y] its "+ Text" button
   and [cvw:x,y,w,h] the board. A phase clicks and drags what it measured, never a literal. */
function canvasTok() {
  if (!CANVAS || !PLG) return "";
  const esc = s => String(s).replace(/[[\]|@]/g, "_");
  const vis = e => !!e && e.getClientRects().length > 0;
  const c = e => { const r = e.getBoundingClientRect(); return Math.round(r.x + r.width / 2) + "," + Math.round(r.y + r.height / 2); };
  const rc = e => { const r = e.getBoundingClientRect(); return [r.x, r.y, r.width, r.height].map(Math.round).join(","); };
  let t = "";
  const rows = [...document.querySelectorAll("#tree .trow.cvfile")].filter(vis);
  if (rows.length) t += " [cvrow:" + rows.map(r => esc(r.dataset.canvas) + "@" + c(r)).join("|") + "]";
  const dirs = [...document.querySelectorAll("#tree .trow.folder")].filter(vis).slice(0, 8);   // where "New canvas" (folder menu) is right-clicked
  if (rows.length && dirs.length) t += " [cvdir:" + dirs.map(r => esc(r.dataset.folder) + "@" + c(r)).join("|") + "]";
  if (vis(cvRibbonBtn)) t += " [ribbon:canvas@" + c(cvRibbonBtn) + "]";   // cv-vault CV-108
  t += cvEmbTok();                                                       // cv-vault CV-139
  t += cvGflTok();                                                       // cvf-links CVR-A-102
  let v = null;
  try { v = PLG.app.workspace.getLeavesOfType("canvas").map(l => l.view).find(x => x && vis(x.containerEl)) || null; } catch (_) {}
  // rt-canvas: [cvfact:] is read with NO board on screen too (cvflinks CVR-A-099/100 read a note's status-bar count)
  const fa = cvfactTok(esc);
  if (!v) return t + fa;
  t += " [cv:" + esc(v.path || "-") + "|n=" + v.canvas.nodes.size + "|e=" + v.canvas.edges.size + "|err=" + (v.broken ? 1 : 0) +
       "|dirty=" + (v.dirty ? 1 : 0) + "|saves=" + (v.saves || 0) + "|on=" + (CANVAS.isRegistered() ? 1 : 0) + "]";
  const ns = [...v.containerEl.querySelectorAll(".canvas-node[data-node-id]")].filter(vis).slice(0, 16);
  if (ns.length) t += " [cvn:" + ns.map(n => esc(n.dataset.nodeId) + "@" + rc(n)).join("|") + "]";
  const a = v.containerEl.querySelector(".canvas-control.mod-add-text");
  if (vis(a)) t += " [cvadd:" + c(a) + "]";
  if (vis(v.canvas.wrapperEl)) t += " [cvw:" + rc(v.canvas.wrapperEl) + "]";
  // cv-history tokens: [cvh:u=<undo depth>|r=<redo depth>] once the board has a history, [cvundo:x,y] [cvredo:x,y] its
  // control buttons, [cvhsel:<id>,...] the selected cards in selection order (at most 16)
  const hs = window.CanvasHistory ? window.CanvasHistory.state(v.canvas) : null;
  if (hs) {
    t += " [cvh:u=" + hs.u + "|r=" + hs.r + "]";
    if (vis(hs.undoEl)) t += " [cvundo:" + c(hs.undoEl) + "]";
    if (vis(hs.redoEl)) t += " [cvredo:" + c(hs.redoEl) + "]";
  }
  if (v.canvas.selection.size) t += " [cvhsel:" + [...v.canvas.selection].slice(0, 16).map(n => esc(n.id)).join(",") + "]";
  // goal cv-cards: [cvcard:<id>|...] per painted card, [cvcard:@pan|tx,ty], [cvext:<url>] (ui/plugins/canvas-cards.js)
  if (window.__osCanvasCards) try { t += window.__osCanvasCards.census(v); } catch (_) {}
  // cv-select tokens: [cvsel:n=] [cvz:<card paint order>] [cvopt:grid=|obj=|step=] [cvbox:x,y,w,h] [cvstb:<buttons>@x,y]
  // [cvstbb:<button>@x,y|...] [cvpal:<1..6|clear>@x,y|...] (ui/plugins/canvas-select.js)
  if (window.CanvasSelect) try { t += window.CanvasSelect.census(v); } catch (_) {}
  // goal cv-nav: [cvnz:<zoom>|tx|ty] [cvctl:<control>=x,y|...] [cvgrid:sz=|z=] [cvnopt:g=|o=|ro=] [cvset:n=|<toggle>=x,y] [cvhelp:n=] [cvjump:n=]
  if (window.CanvasNav) try { t += window.CanvasNav.census(v); } catch (_) {}
  // cv-menus tokens: [cvtool:text@x,y|note@x,y|media@x,y] [cvmpick:<kind>|n=|<first>] [cvmprompt:<kind>|<value>] [cvmrow:<note>@x,y|...] (ui/plugins/canvas-menus.js)
  if (window.CanvasMenus) try { t += window.CanvasMenus.census(v); } catch (_) {}
  // cv-edges tokens: [cve:] [cvhandle:] [cvehov:] [cvesel:] [cvetb:] [cvepal:] [cvedir:] [cvelab:] [cvemenu:] [cvefit:] (ui/plugins/canvas-edges.js)
  if (window.CanvasEdges) try { t += window.CanvasEdges.census(v); } catch (_) {}
  // cv-drop tokens: [cvdrop:<copied>/<refused>] [cvdropf:<folder>|n=|cap=] [cvdropmsg:<text>] (ui/plugins/canvas-drop.js)
  if (window.CanvasDrop) try { t += window.CanvasDrop.census(); } catch (_) {}
  // cv-export tokens: [cvxdlg:] the open export dialog, [cvexport:] the last export, [cvxrefused:] the last refused size (ui/plugins/canvas-export.js)
  if (window.CanvasExport) try { t += window.CanvasExport.census(v); } catch (_) {}
  // goal cv-files: [cvcard:<id>|kind=pdf|...] [cvfile:...] [cvfprompt:url|...] [cvfcopy:] (ui/plugins/canvas-files.js)
  if (window.__osCanvasFiles) try { t += window.__osCanvasFiles.census(v); } catch (_) {}
  // goal cv-perf: [cvperf:vis=|total=|eupd=|emin=|emax=|moves=] painted cards and the last drag's edge re-paths (ui/plugins/canvas-perf.js)
  if (window.CanvasPerf) try { t += window.CanvasPerf.census(v); } catch (_) {}
  // goal cvf-textedit: [cvted:<id>|ed=|sel=|cm=|bd=|mono=|h1=|cl=|l1=|l2=] each text card in edit or selected (at most 4):
  // edit mode, the is-selected class, a CM6 editor, body / line-1 font px, monospace body, caret line, lines 1-2 as painted;
  // [cvsug:n=<rows>|<first row>|foot=<0|1>@x,y] a visible link suggester (ui/plugins/canvas-cards.js)
  try {
    const VW = window.__osModules && window.__osModules["@codemirror/view"];
    const fpx = x => parseFloat(getComputedStyle(x).fontSize) || 0;
    const txt = x => esc(String(x.textContent || "").replace(/​/g, "")).replace(/\s+/g, " ").trim().slice(0, 40);
    let k = 0;
    for (const n of v.canvas.nodes.values()) {
      if (k >= 4 || !n.data || n.data.type !== "text" || !vis(n.containerEl)) continue;
      const ed = !!n.isEditing, sel = n.containerEl.classList.contains("is-selected");
      if (!ed && !sel) continue;
      k++;
      const cme = ed ? n.contentEl.querySelector(".cm-editor") : null;
      let s = " [cvted:" + esc(n.id) + "|ed=" + (ed ? 1 : 0) + "|sel=" + (sel ? 1 : 0) + "|cm=" + (cme ? 1 : 0);
      if (cme) {
        const cc = cme.querySelector(".cm-content") || cme, ls = [...cme.querySelectorAll(".cm-line")];
        const big = l => { let m = fpx(l); for (const x of l.querySelectorAll("*")) if (String(x.textContent).trim()) m = Math.max(m, fpx(x)); return Math.round(m); };
        let cl = 0, fo = 0;
        try { const w = VW.EditorView.findFromDOM(cme); cl = w.state.doc.lineAt(w.state.selection.main.head).number; fo = w.hasFocus ? 1 : 0; } catch (_) {}
        const ae = document.activeElement, aen = ae ? esc(String(ae.tagName || "").toLowerCase() + "." + String(ae.className || "").split(/\s+/)[0]).slice(0, 30) : "";
        s += "|bd=" + Math.round(fpx(cc)) + "|mono=" + (/mono/i.test(getComputedStyle(cc).fontFamily) ? 1 : 0) + "|h1=" + (ls[0] ? big(ls[0]) : 0) +
             "|cl=" + cl + "|l1=" + (ls[0] ? txt(ls[0]) : "") + "|l2=" + (ls[1] ? txt(ls[1]) : "") + "|fo=" + fo + "|ae=" + aen;
      }
      t += s + "]";
    }
    const sg = [...document.querySelectorAll(".canvas-link-suggest")].find(vis);
    if (sg) {
      const it = [...sg.querySelectorAll(".canvas-link-suggest-item")].filter(vis);
      t += " [cvsug:n=" + it.length + "|" + (it[0] ? txt(it[0].querySelector(".canvas-link-suggest-title") || it[0]) : "") +
           "|foot=" + (vis(sg.querySelector(".canvas-link-suggest-foot")) ? 1 : 0) + "@" + c(sg) + "]";
    }
  } catch (_) {}
  // goal cvf-media: [cvm:<id>|k=|lbl=|...] [cvmb:] [cvmpdf:] [cvmpick:swap|...] file cards (ui/plugins/canvas-media.js)
  if (window.CanvasMedia) try { t += window.CanvasMedia.census(v); } catch (_) {}
  t += fa;
  return t;
}
/* goal cvf-create CVR-A-009 (coordinator ruling 03:00Z): the full folder menu in stock order. Off until the operator's
   go on phase canvasui step 4 (asserts the single-item menu); flipping it on is this one line. Rows without a backend
   (no folder rename/delete/copy/move command, no clipboard write, no file-manager handler, no bases) are listed
   disabled with the reason, as the other explorer menus do. */
const CV_FOLDERMENU_FULL = true;
function folderMenuFull(item, sep, f) {
  const dir = String(f || "").replace(/^\/+|\/+$/g, "");
  item(I18N.m("New note"), async () => {
    if (!state) return;
    const g = fg();
    await flushSave(g);
    let name = (dir ? dir + "/" : "") + "Untitled", r = await createNote(name);
    for (let i = 1; r === "exists" && i < 100; i++) { name = (dir ? dir + "/" : "") + "Untitled " + i; r = await createNote(name); }
    if (r !== "ok") return;
    await refreshTree();
    g.tabs.push(mkTab(name));
    g.active = g.tabs.length - 1;
    await loadActive(g);
  });
  item(I18N.m("New folder"), () => { $("fnew").hidden = false; $("fname").value = dir ? dir + "/" : ""; $("fname").focus(); });
  item(I18N.m("New canvas"), () => cmdNewCanvas(f));
  item(I18N.m("New base"), null, "Missing subsystem: bases (.base files) are not implemented");
  sep();
  item(I18N.m("Make a copy"), null, "Missing subsystem: no folder copy command in the backend");
  item(I18N.m("Move folder to..."), null, "Missing subsystem: no folder move command in the backend");
  item(I18N.m("Search in folder"), null, "Missing subsystem: the search pane has no path: scope from a menu");
  sep();
  item(I18N.m("Bookmark"), null, "Bookmarks hold note names (.obsidian/bookmarks.json, R9.4); a folder is not a note");
  item(I18N.m("Copy path"), null, "Missing subsystem: a programmatic clipboard write (clipboard access exists only inside real copy/paste events, ui/editor.js)");
  sep();
  item(I18N.m("Show in system explorer"), null, "Missing subsystem: a file-manager handler");
  sep();
  item(I18N.m("Rename..."), null, "Missing subsystem: no folder rename command in the backend");
  item(I18N.m("Delete"), null, "Missing subsystem: no folder delete command in the backend");
}
function folderMenu(e, f) {                 // right-click an explorer folder row: New canvas in that folder
  if (!CANVAS || !CANVAS.isRegistered()) return;   // no row to offer -> the browser's own (suppressed) menu stays as before
  e.preventDefault();
  e.stopPropagation();
  closeMenu();
  const m = document.createElement("div");
  m.className = "ctxmenu";
  const { item, sep } = bmMenuItems(m);
  if (CV_FOLDERMENU_FULL) folderMenuFull(item, sep, f);
  else item(I18N.m("New canvas"), () => cmdNewCanvas(f));
  m.dataset.mt = "folder:" + String(f).replace(/[|\]]/g, "");
  if (PMENU && PMENU.folderMenu) PMENU.folderMenu(m, f);   // plug-val: workspace "file-menu" rows for the TFolder, after a rule
  placeMenu(m, e.clientX, e.clientY);
}
/* ---------- R14: command registry = the ONE source of truth for the palette
   (Ctrl+P), the keymap dispatcher and Settings ▸ Hotkeys. Chords are
   normalised "ctrl+alt+shift+<key>" (e.key lowercased, Mod = Ctrl on Linux).
   User overrides live in hkUser {id: [chords]} ([] = default removed) and are
   persisted to ~/.opensidian.json "hotkeys" in the Obsidian shape. ---------- */
const edField = () => (state && fg() ? acField(fg()) : null);
function edEdit(fn) {   // fn(value, selStart, selEnd) -> [value, selStart, selEnd]; fires input
  const ta = edField();
  const _t = fg() && fg().active >= 0 ? fg().tabs[fg().active] : null;
  if (!ta || !_t || _t.kind || _t.mode === "reading") return;
  const r = fn(ta.value, ta.selectionStart, ta.selectionEnd);
  if (!r) return;
  ta.value = r[0]; ta.setSelectionRange(r[1], r[2]);
  ta.dispatchEvent(new Event("input", { bubbles: true }));
  ta.focus();
}
const edWrap = (m, ph = "text") => edEdit((v, a, b) => {      // toggle **x** / *x* / %%x%%
  const s = v.slice(a, b);
  if (s.startsWith(m) && s.endsWith(m) && s.length >= 2 * m.length)
    return [v.slice(0, a) + s.slice(m.length, -m.length) + v.slice(b), a, b - 2 * m.length];
  if (v.slice(a - m.length, a) === m && v.slice(b, b + m.length) === m)
    return [v.slice(0, a - m.length) + s + v.slice(b + m.length), a - m.length, b - m.length];
  const t = s || ph;
  return [v.slice(0, a) + m + t + m + v.slice(b), a + m.length, a + m.length + t.length];
});
const edLine = fn => edEdit((v, a, b) => {  // fn(line) -> line | null (= delete line)
  const l0 = v.lastIndexOf("\n", a - 1) + 1;
  let l1 = v.indexOf("\n", b); if (l1 < 0) l1 = v.length;
  const nl = fn(v.slice(l0, l1));
  // #152 stock 1.13.7: on the LAST line the line break IN FRONT goes too ('a\nb' -> 'a', never 'a\n');
  // the caret lands on the line above at min(its column, that line's length) ('x\ny\nlast' 2:2 -> 1:1)
  if (nl == null && l1 >= v.length && l0 > 0) {
    const p0 = l0 < 2 ? 0 : v.lastIndexOf("\n", l0 - 2) + 1, c = p0 + Math.min(a - l0, l0 - 1 - p0);
    return [v.slice(0, l0 - 1), c, c];
  }
  if (nl == null) { const cut = l1 < v.length ? l1 + 1 : Math.max(0, l0 - 1); return [v.slice(0, l0) + v.slice(l1 + 1), Math.min(l0, cut), Math.min(l0, cut)]; }
  // map a/b by the change on THEIR OWN line (per-line ops keep the line count), so a multi-line
  // heading/quote/task keeps the selection on the same text now that the range survives (#160)
  const ol = v.slice(l0, l1).split("\n"), ns = nl.split("\n");
  const map = p => {
    if (ol.length !== ns.length) return l0 + Math.max(0, Math.min(nl.length, p - l0 + nl.length - (l1 - l0)));
    let i = 0, o = l0, n = l0;
    while (i < ol.length - 1 && p > o + ol[i].length) { o += ol[i].length + 1; n += ns[i].length + 1; i++; }
    return n + Math.max(0, Math.min(ns[i].length, p - o + ns[i].length - ol[i].length));
  };
  return [v.slice(0, l0) + nl + v.slice(l1), map(a), map(b)];
});
// R17.4 M46-M51 "Toggle checkbox status": a MODEL op (one row patched, Obsidian
// caret rule), not a whole-document rewrite through the textarea shim.
function edTask() {
  const g = state && fg();
  const t = g && g.active >= 0 ? g.tabs[g.active] : null;
  if (!g || !t || t.kind || t.mode === "reading") return;
  const s = Ed.sel(g);
  if (s) Ed.toggleCheck(g, s);
}
// listtoggle R1/R3: the note tab in an editing mode (LP or Source — the op is
// text-only, R5 [Q15]); reading view is excluded [Q14]. Both the palette filter
// and the run guard use it, so a user-bound chord is a no-op in reading view.
function mdActive() {           // graphhdr REQ-14: the active view is a markdown note (any mode)
  const g = state && fg();
  const t = g && g.active >= 0 ? g.tabs[g.active] : null;
  return !!(t && !t.kind && !g.graphOn);
}
function edEditable() {
  const g = state && fg();
  const t = g && g.active >= 0 ? g.tabs[g.active] : null;
  return !!(t && !t.kind && t.mode !== "reading");
}
/* goal insdate (docs/insdate/recon.md): "Templates: Insert current date/time".
   Visible only on a note tab in LP/Source with no graph over it (REQ-10..12),
   no default chord (REQ-13). The string is formatted in Rust from the
   webview's LOCAL clock + .obsidian/templates.json (read-only, REQ-3/4) and
   goes in through the editor MODEL at the selection HEAD — the moving end —
   without replacing the selection (REQ-5, REQ-8); caret after it (REQ-6);
   own undo kind, so it is ONE step, never merged with typing (REQ-7). */
const edInsertable = () => mdActive() && edEditable();
async function edInsertNow(kind) {
  if (!edInsertable()) return;
  const g = fg(), t = g.tabs[g.active];
  const s = Ed.sel(g);
  const h = Ed.focusPos(g) || (s && s.b);
  if (!h) return;
  const d = new Date();
  const tm = { y: d.getFullYear(), mo: d.getMonth() + 1, d: d.getDate(), h: d.getHours(), mi: d.getMinutes(),
    s: d.getSeconds(), ms: d.getMilliseconds(), off: -d.getTimezoneOffset(), epoch_ms: d.getTime() };
  const L0 = Ed.lines(g).slice();
  const txt = await inv("insert_datetime", { kind, tm });
  // the IPC round trip yielded: land only on the SAME tab, still editable,
  // with the text unchanged — otherwise the head we took is stale
  if (fg() !== g || g.tabs[g.active] !== t || !edInsertable()) return;
  const L = Ed.lines(g);
  if (L.length !== L0.length || L.some((x, i) => x !== L0[i])) return;
  Ed.replace(g, { a: h, b: h, empty: true }, txt, "insdate");
}
function edList(kind) {        // one Ed.snap inside Ed.toggleList = ONE undo step [Q12 q12-undo*]
  if (!edEditable()) return;
  const g = fg(), s = Ed.sel(g);
  if (s) Ed.toggleList(g, s, kind);
}
function linkAtCaret() {   // [[target]] spanning the caret of the edited field, note part only
  const ta = edField();
  if (!ta) return null;
  const v = ta.value, c = ta.selectionStart;
  const a = v.lastIndexOf("[[", c);
  if (a < 0) return null;
  const b = v.indexOf("]]", a);
  if (b < 0 || c > b + 1) return null;
  const inner = v.slice(a + 2, b);
  return inner.split("|")[0].split("#")[0].trim() || null;
}
/* ---------- R31 drop-to-attach (feedback #18) ---------------------------
   A real OS FILE drop NEVER reaches the DOM: src-tauri/src/xdnd.rs takes an
   XDND whose uri-list names a local file at the GTK layer and re-emits the
   paths as `drop-files` (main.rs R31.1). So this listener is the file drop.
   #51: any other drop (text, html, a browser link drag: remote URIs only) is
   WebKit's, i.e. a DOM drop the editor handles (Ed.htmlDrop, ui/editor.js).
   This half decides WHERE text goes — the caret of the focused editor — and
   nothing else: the vault write, the file name, the link text and every
   refusal sentence come back from attach_files -> attach_drop. Anything that
   looks like policy down here would be a second copy of the rules.  */
function dropSay(msg) {           // R31.5 a refusal is VISIBLE or it is a bug report
  const b = $("dropmsg");
  b.textContent = msg;
  b.hidden = !msg;
  clearTimeout(dropT);
  // the banner is transient, the census token is NOT: it is rewritten by the
  // next drop and never expires, so a probe cannot read "no drop happened"
  // off a banner that merely timed out.
  if (msg) dropT = setTimeout(() => { $("dropmsg").hidden = true; }, 4000);
}
/* osdrop: a REAL OS drop carries WHERE it landed (DragDropEvent::Drop.position,
   physical px in the webview). The embed goes THERE, like stock: the pane
   under the pointer gets focus, and the caret moves to the text position under
   the pointer (caretRangeFromPoint -> Ed.pos, the same DOM->model map a click
   uses). Below the last row = the end of the note (R17's click rule). Returns
   false — and changes nothing — when the point is not in an editable note, so
   the caller falls back to the focused editor's caret. Census [dropat:l.c]. */
function dropAt(at) {
  if (!at || !Number.isFinite(at.x) || !Number.isFinite(at.y)) return false;
  const k = window.devicePixelRatio || 1, x = at.x / k, y = at.y / k;
  const el = document.elementFromPoint(x, y);
  const pane = el && el.closest ? el.closest(".pane") : null, g = pane ? pane._g : null;
  if (!g) return false;
  focusGroup(g);
  const t = g.active >= 0 ? g.tabs[g.active] : null;
  if (!t || t.kind || t.mode === "reading" || !g.lp || !g.lp.contains(el)) return false;
  const r = document.caretRangeFromPoint ? document.caretRangeFromPoint(x, y) : null;
  let p = r && g.lp.contains(r.startContainer) ? Ed.pos(g, r.startContainer, r.startOffset) : null;
  if (!p || el === g.lp) { const L = Ed.lines(g); p = { l: L.length - 1, c: L[L.length - 1].length }; }
  Ed.place(g, p.l, p.c);
  dropAtTok = p.l + "." + p.c;
  return true;
}
/* R31.6 READING VIEW HAS NO CARET, so a drop there cannot "insert at the
   cursor". Obsidian's behaviour is UNVERIFIED (recon could not drive a drop, and
   the paste oracle is edit-only), and the brief's rule for an unverified
   answer is: refuse, visibly. Copying the file in anyway and inserting it
   somewhere we guessed is the worse failure — it writes to the vault for an
   action the user cannot see the result of. */
/* #280: what is attached is EITHER a real drop's one-shot ticket ({ticket, names}, from the
   drop-files event: Rust holds the paths, the page never sees them) OR a path the user typed
   into "Insert attachment" ({path}: Rust asks natively before it touches anything). This is
   the one place that picks the command for each; canvas-drop.js calls it through host.call. */
function attachCall(note, src) {
  return src && src.ticket ? inv("attach_files", { note, ticket: src.ticket })
    : inv("attach_typed", { note, path: String((src && src.path) || "") });
}
async function attachDrop(src, at) {
  // cv-drop CV-101: a board under the drop point (no point: the active leaf) takes the paths as file cards
  const cvb = window.CanvasDrop ? window.CanvasDrop.claim(at) : null;
  if (cvb) return window.CanvasDrop.attach(cvb, src, at, { inv, call: attachCall, refresh: refreshTree, say: dropSay, update: updateTitle });
  if (at) dropAt(at);              // osdrop: a real drop inserts at the drop point
  if (!state || !fg()) return dropSay("open a note first");
  const g = fg(), t = g.active >= 0 ? g.tabs[g.active] : null;
  if (!t || t.kind) return dropSay("open a note first");
  if (t.mode === "reading") { dropTok = "ro"; dropSay("switch to editing (" + MODNAME + "+E) to attach a file"); return updateTitle(); }
  let a;
  try { a = await attachCall(t.name, src); }
  catch (e) { dropTok = "err"; dropSay(errStr(e)); return updateTitle(); }
  // R29.11: both renderers resolve ![[x.png]] against the index list, and the
  // LP engine reads its own copy (imgsCache) — a file copied but not re-listed
  // paints as a MISSING image. Refresh BEFORE the insert so the first render
  // of the new link already resolves.
  if (a.copied.length) await refreshTree();
  if (a.text) edEdit((v, s, e2) => [v.slice(0, s) + a.text + v.slice(e2), s + a.text.length, s + a.text.length]);
  // osdrop (#148): the caret after the new embed is brought into view as CM6's snapshot
  // effect (Ed.revealPos) — the insert's own scrollIntoView never scrolled cm.scrollDOM
  // past the pdf row (caret below the view, scrollTop 0); stock shows the embed
  if (a.text && isLp(t.mode)) requestAnimationFrame(() => { const cm = Ed.cm(g); if (cm) Ed.revealPos(cm, cm.state.selection.main.head); });
  dropTok = a.copied.length + "/" + a.refused.length;
  dropSay(a.refused.concat(a.kept || []).join("\n"));
  updateTitle();
}
/* ---------- gh-paste (GitHub #19): paste an image -------------------------
   Stock 1.13.7: Ctrl+V of a screenshot saves it as "Pasted image <ts>.png" in
   the attachment folder and inserts ![[…]] at the cursor (harness
   docs/gh-paste/README.md). Called from the editor's CM6 paste handler
   (ui/editor.js) BEFORE CM6's own text paste: it claims the event only when
   the clipboard carries a PNG file and no text, so every text paste stays
   CM6's. Like attachDrop this half only moves bytes and places text — name,
   folder, link form and every refusal come from paste_image -> pasteimg.rs.
   Census [paste:<n ok>/<n refused>|<clipboard types>[/file][/acb:<types>]]. */
function b64Bytes(u8) {
  let s = "";
  for (let i = 0; i < u8.length; i += 0x8000) s += String.fromCharCode.apply(null, u8.subarray(i, i + 0x8000));
  return btoa(s);
}
function attachPaste(g, e) {
  const dt = e && e.clipboardData;
  if (!dt) return false;
  const types = Array.from(dt.types || []);
  let f = null;
  try {
    for (const it of Array.from(dt.items || [])) if (it.kind === "file" && it.type === "image/png") { f = it.getAsFile(); if (f) break; }
    if (!f) f = Array.from(dt.files || []).find(x => x.type === "image/png") || null;
  } catch (_) {}
  pasteTok = (types.join("+").replace(/[[\]|\s]/g, "") || "-") + (f ? "/file" : "");
  // text wins: WebKitGTK may list NO types for an X selection offered only as
  // UTF8_STRING yet still answer getData (canvas-drop.js), so ask, never trust types
  let tx = "";
  if (!f) try { tx = String(dt.getData("text/plain") || dt.getData("text/uri-list") || ""); } catch (_) {}
  if (!f && (tx || types.includes("text/plain") || types.includes("text/html"))) { updateTitle(); return false; }
  /* no file and no text: WebKitGTK hands a clipboard IMAGE to the page with an
     EMPTY clipboardData (canvas-drop.js, measured). The async Clipboard API,
     asked while this paste gesture is live, returns the image as a Blob. */
  let acb = null;
  if (!f) {
    try { acb = navigator.clipboard && typeof navigator.clipboard.read === "function" ? navigator.clipboard.read() : null; } catch (_) { acb = null; }
    if (!acb) { pasteTok += "/noacb"; updateTitle(); return false; }
  }
  e.preventDefault();
  const t = g && g.active >= 0 ? g.tabs[g.active] : null;
  if (!t || t.kind || t.mode === "reading") { pasteR++; updateTitle(); return true; }
  const d = new Date();
  const tm = { y: d.getFullYear(), mo: d.getMonth() + 1, d: d.getDate(), h: d.getHours(), mi: d.getMinutes(),
    s: d.getSeconds(), ms: d.getMilliseconds(), off: -d.getTimezoneOffset(), epoch_ms: d.getTime() };
  const got = f ? Promise.resolve(f) : acb.then(async items => {
    const all = [];
    for (const it of items || []) for (const ty of it.types || []) { all.push(ty); if (ty === "image/png") return it.getType(ty); }
    pasteTok += "/acb:" + (all.join("+").replace(/[[\]|\s]/g, "") || "-");   // stock pastes PNG only (README): a jpeg-only clipboard pastes nothing
    return null;
  }, err => { pasteTok += "/acberr:" + ((err && err.name) || "?"); return null; });
  // two pastes in the same second must reach Rust in order (stock's " 1" suffix): one chain
  attachPaste.q = (attachPaste.q || Promise.resolve()).then(async () => {
    const b = await got;
    if (!b) return updateTitle();
    let a;
    try { a = await inv("paste_image", { note: t.name, mime: "image/png", data: b64Bytes(new Uint8Array(await b.arrayBuffer())), tm }); }
    catch (err) { pasteR++; dropSay(errStr(err)); return updateTitle(); }
    pasteN++;
    await refreshTree();     // R29.11: the LP image list must know the file before the embed renders
    if (fg() === g && g.tabs[g.active] === t) edEdit((v, s, e2) => [v.slice(0, s) + a.text + v.slice(e2), s + a.text.length, s + a.text.length]);
    updateTitle();
  });
  return true;
}
/* R31.7 "Insert attachment" — the keyboard road to the SAME attach a drop
   takes. It exists for two reasons, in this order: an OS drop is unreachable
   without a pointer (and unreachable to any automated probe — xdotool has no
   XDND, brief §5), and the smoke must drive the real path, not a JS fake.
   It adds NO policy: it collects a path string and hands it to attachDrop,
   which is the same entry point the `drop-files` event calls. */
function cmdAttach() {
  const box = $("anew");
  box.hidden = !box.hidden;
  if (!box.hidden) { $("apath").value = ""; $("apath").focus(); }
  updateTitle();
}
function closeAttach() { $("anew").hidden = true; updateTitle(); }
/* ---------- THEME: ONE attribute, on ONE root ---------------------------
   Every colour in the app is a token defined in the block at the top of
   ui/style.css; `light` is that same token block re-stated under
   :root[data-theme="light"]. So switching the theme is exactly one DOM write:
   the attribute on document.documentElement. That is deliberate and it is the
   whole design —
     - panes, modals, the graph canvas and the settings modal all inherit their
       colours from the same :root custom properties, so none of them needs to
       know a theme exists. A per-pane or per-container attribute would be a
       second source of truth and would leave whichever container was forgotten
       painting the old theme (negative control N2 drives exactly that).
     - the graph reads its colours out of getComputedStyle(document.body) — off
       BODY since themeone item 6, because that is where a theme's declarations
       land (DESIGN §3 cause 1); it follows the mode through the same body class
       with no extra wiring, and the ACTIVE THEME through data-vtheme.
   themeMode is the in-memory copy; persistence and the system default are a
   separate concern and land on top of applyTheme(), not inside it. */
const MQ_DARK = matchMedia("(prefers-color-scheme: dark)");
/* THE SYSTEM SIGNAL. Nine measured runs (notes/theme/detect-recon.md): the tauri
   2.5 Window::theme() answers Light on this platform no matter what the desktop
   says (a stub), and its JS half throws; prefers-color-scheme is the only reading
   that actually MOVED when the desktop moved, in both directions. Caveat recorded
   there and true here: WebKitGTK never reports no-preference, so "light" also
   means "nothing is configured" — which is why the STORED choice, not the media
   query, is what a user's decision is kept in. */
const systemTheme = () => (MQ_DARK.matches ? "dark" : "light");
let themeMode = "dark";                    // "dark" | "light" — replaced at boot
let themeStored = false;                   // a user chose: the system stops deciding
/* #59 x #84 winFocus: window-focus marker body.window-focused (stock 1.13.7 paints tabs with
   --tab-text-color-focused(-active) in a focused window, --tab-text-color(-active) in a blurred one). App-owned name:
   Obsidian's body.is-focused would also switch on theme rules keyed to it (AnuPpuccin recolours the active title).
   Starts set — the app window is the focused one at launch, as before — and follows window focus/blur. */
(function winFocus() {
  const set = on => { if (document.body) document.body.classList.toggle("window-focused", on); compatBody(); };
  set(true);
  window.addEventListener("focus", () => set(true));
  window.addEventListener("blur", () => set(false));
})();
function applyTheme(t) {
  themeMode = t === "light" ? "light" : "dark";
  document.documentElement.setAttribute("data-theme", themeMode);
  // R1 (themecsp): ALSO emit Obsidian's mode marker as a class on <body>
  // (.theme-dark / .theme-light), next to our :root[data-theme]. Obsidian-shaped
  // CSS keys off body.theme-dark (T6), which our root attribute shadows; without
  // this marker no Obsidian CSS can ever apply. body exists (main.js loads at the
  // end of <body>); guard anyway so an early call never throws.
  if (document.body) {
    document.body.classList.toggle("theme-dark", themeMode === "dark");
    document.body.classList.toggle("theme-light", themeMode === "light");
  }
  if (state) updateTitle();                // census [theme:<mode>] follows the DOM
                                           // (before a vault is open there is no
                                           // title census to refresh — updateTitle
                                           // reads state.root)
}
/* a USER choice: apply it, and remember it. Persisted through the EXISTING
   settings store (~/.opensidian.json, key "theme" — main.rs set_theme), the same
   file sidebar_w / rside_tab / hotkeys already live in. Fire-and-forget: a failed
   write must not undo the theme the user is looking at. */
function chooseTheme(t) {
  pspan("theme_switch", { to: t === "light" ? "light" : "dark" }, () => {   // perfhunt: choice -> repaint
    applyTheme(t);
    themeStored = true;
    inv("set_theme", { theme: themeMode }).catch(() => {});
  });
}
function cmdToggleTheme() { chooseTheme(themeMode === "dark" ? "light" : "dark"); }
/* LIVE system change, documented behaviour: the desktop flipping light<->dark
   moves the app ONLY while the user has made no choice of their own. Once they
   have chosen, their choice outranks the desktop until they change it — the
   stored value is never silently overwritten by a system event. */
if (MQ_DARK.addEventListener) {
  MQ_DARK.addEventListener("change", () => { if (!themeStored) applyTheme(systemTheme()); });
} else if (MQ_DARK.addListener) {          // older WebKit spelling
  MQ_DARK.addListener(() => { if (!themeStored) applyTheme(systemTheme()); });
}
/* BOOT ORDER, and why it is this way: the system signal is SYNCHRONOUS, the
   stored choice is an IPC round trip. So paint the system default first (the root
   attribute exists before webkit's first frame — no flash of the wrong theme on
   the common path where the two agree), then let the stored choice, if there is
   one, replace it as the first await of the boot sequence, before any vault
   content is on screen. */
/* #372: the code face's glyph advance, as the font designs it. Stock 1.13.7 (Chromium) sets
   DejaVu Sans Mono 14px at 8.43 px a glyph (devtools on the box: 100 glyphs = 842.9px); WebKitGTK
   hints the advance to a whole pixel, 8.00 (100 glyphs = 800px). So an 81-character LP code line
   was 648px in our 664px code column (1 row, 21px) where stock's is 683px in 656px (2 rows, 42px):
   every fence came out shorter than stock and PageDown pages held more source lines (navkeys lp
   pgdn2 L41/L42, stock at the same geometry L35). Measured, not assumed: the same glyph run in the
   code rows' own face at the code size AND at 64x the code size (where whole-pixel rounding is
   noise); the difference is the advance the hinting dropped, set as --os-code-ls (em) and used as
   the LP code rows' letter-spacing. An engine that does not round (macOS) measures ~0 -> 0. */
function codeAdvance() {
  const b = document.body; if (!b) return;
  const host = document.createElement("div"), row = document.createElement("div"), sp = document.createElement("span");
  host.className = "lp"; row.className = "lprow HyperMD-codeblock";
  host.style.cssText = "position:absolute;left:-99999px;top:0;visibility:hidden;contain:layout";
  sp.style.cssText = "white-space:pre;letter-spacing:0"; sp.textContent = "0".repeat(100);
  row.appendChild(sp); host.appendChild(row); b.appendChild(host);
  let em = 0;
  try {
    const fs = parseFloat(getComputedStyle(sp).fontSize);
    if (fs > 0) {
      const small = sp.getBoundingClientRect().width;
      sp.style.fontSize = (fs * 64) + "px";
      const big = sp.getBoundingClientRect().width / 64;
      const d = (big - small) / 100;                      // px a glyph the hinting dropped
      if (small > 0 && Math.abs(d) >= 0.01 && Math.abs(d) <= fs * 0.1) em = d / fs;
    }
  } finally { host.remove(); }
  b.style.setProperty("--os-code-ls", em ? em.toFixed(4) + "em" : "0px");
}
if (document.fonts && document.fonts.addEventListener) document.fonts.addEventListener("loadingdone", () => codeAdvance());
async function bootTheme() {
  applyTheme(systemTheme());
  const st = await inv("get_theme").catch(() => null);
  if (st === "dark" || st === "light") { themeStored = true; applyTheme(st); }
  codeAdvance();
  if (document.fonts && document.fonts.ready) document.fonts.ready.then(() => codeAdvance());
}
/* ---------- THE SECOND AXIS IS GONE (themeone items 7/8, R1/R2) ----------
   Fifty lines lived here: PALETTES, applyPalette (the data-palette write),
   choosePalette, bootPalette and cmdSetPalette — a SECOND theme axis beside
   the mode, selecting between colour sets this file's own stylesheet carried.

   The operator asked for one axis. So the three palettes became real THEME
   FILES (src-tauri/themes/, seeded onto the vault's .obsidian/themes/ by
   builtins.rs), and the ONE thing that selects a theme is Obsidian's cssTheme
   picker — `chooseVaultTheme` above. Everything that used to call
   choosePalette now calls that: the Appearance ▸ Themes dropdown, and the
   Ctrl+P "Use theme: <name>" entries (cpItems, which builds one per LISTED
   theme instead of one per hardcoded palette id).

   WHAT IS GAINED, precisely: a third-party theme a user drops in
   .obsidian/themes/ is reachable by the same command as a built-in, because
   there is no longer a private list of names the app will select between. A
   palette table could never have listed it.

   The MODE axis (applyTheme/chooseTheme above, dark|light, "theme" in
   ~/.opensidian.json) is untouched, including "no stored value =
   prefers-color-scheme decides" (R6). Mode and theme compose exactly the way
   mode and palette did: a theme declares body.theme-dark and body.theme-light
   blocks, and the mode class picks which one paints. */
/* ---------- themefs R3: vault CSS snippets (Obsidian's files, T3) ----------
   A snippet is <vault>/.obsidian/snippets/<label>.css, toggled by the
   enabledCssSnippets array in the vault's own appearance.json — the backend
   (src-tauri/src/themefs.rs) owns the listing predicate, the byte-wise config
   round-trip and the R4X.4 mask sanitizer; this side only injects <style>
   elements and keeps them in DESIGN §5's cascade order:
       <link style.css> -> #vault-bridge -> #vault-theme -> snippet styles
   Snippets sit LAST (T3 RESULT 4: they compose on top of the theme), in
   enabledCssSnippets ARRAY order (T3 RESULT 3: the array is enable order).
   Appending to <head> keeps that true; #vault-theme (below) insertBefores the
   first [data-snip] element, and #vault-bridge (item 8) insertBefores
   #vault-theme. */
let vaultSnips = [], vaultSnipsOn = [], snipEls = new Map();
/* ---- themefs R5: the vault THEME (Obsidian's .obsidian/themes/<Name>/) ----
   vaultThemesScan is the backend's oracle-predicate result: {listed:[names],
   excluded:[{dir,file,reason,message}]}. vaultTheme mirrors cssTheme verbatim;
   effTheme() is what PAINTS: the listed cssTheme, else (empty, absent or
   unlisted) DEFAULT_THEME when the vault lists it, else "" (base sheet only).
   The config is never rewritten to say so — the default is a reading of "",
   not a write. The theme's <style id="vault-theme"> sits BEFORE every
   [data-snip] element (DESIGN §5: snippets compose on top of the theme —
   T3 RESULT 4); the #vault-bridge element (item 8) insertBefores it. */
let vaultThemesScan = { listed: [], excluded: [] }, vaultTheme = "";
let DEFAULT_THEME = "";   // builtins.rs DEFAULT_THEME, learned from theme_seed_report (no theme id is spelled in ui/ — lint-themes B)
const effTheme = () => (vaultTheme && vaultThemesScan.listed.includes(vaultTheme)) ? vaultTheme
  : (vaultThemesScan.listed.includes(DEFAULT_THEME) ? DEFAULT_THEME : "");
let vaultBridgeAliases = 0;   // census [vbridge:<n>] — item 8 alias rows painting
/* themeone item 4 (C3): the boot's SEEDING decision, as the backend reported
   it — wrote / kept / failed counts, census [bseed:w<n>k<n>f<n>]. Read after
   the scan (the write already happened in Rust, before the webview existed),
   so on a fresh vault the same title carries w3 AND the three listed names,
   and on the second boot k3 with the same names. "-" until a vault is open. */
let vaultSeedTok = "-";
/* #94 apitop10: stock has a .modal-container in the DOM only while a modal is OPEN, and plugins (and their tests) read
   document.querySelector(".modal-container") as "a modal is open". #59 slice 3 put the class on the app's four dialog
   wrappers permanently (hidden or display:contents), so it matched with nothing open (promptForFileDeletion's Cancel
   check saw a modal left behind). The wrapper carries .modal-container exactly while its dialog shows. */
const dlgContainer = (wrap, box) => {
  const sync = () => wrap.classList.toggle("modal-container", !box.hidden);
  sync(); new MutationObserver(sync).observe(box, { attributes: true, attributeFilter: ["hidden"] });
};
for (const id of ["picker", "ulbox", "delbox"]) if ($(id)) dlgContainer($(id), $(id));
if ($("rnbox") && $("rnbox").parentElement) dlgContainer($("rnbox").parentElement, $("rnbox"));
/* themeone item 6 (R5 causes 3+4): THE ACTIVE THEME'S IDENTITY, ON THE ROOT.
   The graph caches its five tokens (palette(), below) and repaints on a root
   attribute change. Both were keyed on data-theme/data-palette, and injecting
   or removing <style id="vault-theme"> moves NEITHER — so before this, picking
   a theme with the mode held left the graph holding the previous theme's
   colours AND never redrawing to notice (DESIGN §3 causes 3 and 4).
   ONE mechanism kills both, because both read the same attribute: themeInject
   and themeRemove — already the only authority over the theme element — write
   `data-vtheme` here, and the attribute then enters the cache key (cause 3)
   and the existing attributeFilter (cause 4).
   THE GENERATION COUNTER IS NOT DECORATION. A hot reload rewrites the SAME
   theme's bytes under the SAME name (T4 RESULT 2 measured Obsidian repainting an
   edit to the active theme within a second); a name-only attribute would be
   unchanged across that write, the MutationObserver would not fire, and the
   graph would keep painting the pre-edit colours. The counter changes on every
   inject and every remove, so "same name, new bytes" is a different value.
   Removal writes a generation with an EMPTY name rather than deleting the
   attribute: `delete dataset.x` is also an attribute mutation and would fire
   the observer, but it would leave the key equal to the no-theme boot key, so
   a theme applied and removed within one cache lifetime would hand back the
   themed colours. */
let themeGen = 0;
/* #59 slice 2 (themecompat): stock 1.13.7's body carries .is-focused (window focus) and .is-hidden-frameless (no
   native title bar — ours is frameless with #wframe). Theme rules key their tab strip off them (Minimal: the focused
   top strip = --bg1). Only while a vault theme paints ([data-vthemecompat]: chosen, or the default, #96), so the base sheet cannot move; the
   stock rule they would otherwise let a theme beat (the focused active title ink) is mirrored in style.css. */
function compatBody() {
  const b = document.body, on = document.documentElement.hasAttribute("data-vthemecompat");
  if (!b) return;
  b.classList.toggle("is-hidden-frameless", on);
  b.classList.toggle("is-focused", on && b.classList.contains("window-focused"));
}
const vthemeMark = name => {
  // #59 slice 3 / #96: [data-vthemecompat] = a vault theme PAINTS (stock semantics for its tabs + dialogs), and since
  // #96 that includes the bundled default an empty cssTheme falls back to (effTheme): "" and "Use theme: <default>"
  // paint the SAME theme, so they must paint it the same way (one look: stock's). Off only while no theme paints (the
  // base sheet; themeRemove passes ""). Before data-vtheme.
  document.documentElement.toggleAttribute("data-vthemecompat", !!name);
  compatBody();
  document.documentElement.dataset.vtheme = (++themeGen) + ":" + (name || "");
};
async function themeInject(name) {
  try {
    const r = await inv("theme_css", { name });
    // swap IN PLACE: the old css keeps painting until the new bytes are
    // ready (item 6 re-injects through here — remove-then-insert would let
    // a frame of Default through on every hot reload), and the element's
    // position (before the first [data-snip], DESIGN §5) never moves.
    let el = document.getElementById("vault-theme");
    if (!el) {
      el = document.createElement("style");
      el.id = "vault-theme";
      document.head.insertBefore(el, document.head.querySelector("style[data-snip]"));
    }
    el.textContent = r.css;
    // item 8, the R4 alias bridge (DESIGN §5/§7): #vault-bridge sits BEFORE
    // #vault-theme so the theme out-cascades its own aliases. GENERATED by
    // the backend from the same sanitized bytes: empty when the theme
    // declares none of the aliased Obsidian names — then NO element exists and
    // the DOM stays byte-identical to the palette baseline. Same in-place
    // swap discipline as the theme element (hot reload comes through here).
    const bcss = r.bridge || "";
    let br = document.getElementById("vault-bridge");
    if (bcss) {
      if (!br) {
        br = document.createElement("style");
        br.id = "vault-bridge";
        document.head.insertBefore(br, el);
      }
      br.textContent = bcss;
    } else if (br) br.remove();
    // goal overlaytheme: the DERIVED-DEFAULT sheet (#vault-derivdef) — theme
    // properties derived from properties the theme declared (--modal-background
    // <- --background-primary, docs/recon-overlaytheme Q1), so Layer 3's
    // var(--modal-background, <literal>) follows a theme that only set the
    // source. Its own element, NOT the bridge: it is not an alias row and
    // must not move [vbridge:]. Empty -> no element (R2). Sits first, before
    // the bridge and the theme, so the theme out-cascades it.
    const scss = r.derivdef || "";
    let sd = document.getElementById("vault-derivdef");
    if (scss) {
      if (!sd) {
        sd = document.createElement("style");
        sd.id = "vault-derivdef";
        document.head.insertBefore(sd, document.getElementById("vault-bridge") || el);
      }
      sd.textContent = scss;
    } else if (sd) sd.remove();
    // census [vbridge:<n>] — alias rows actually painting (one var() each)
    vaultBridgeAliases = bcss ? (bcss.match(/var\(/g) || []).length : 0;
    // item 6: the bytes are IN the DOM now — publish the identity that the
    // graph's cache key and its MutationObserver both read. AFTER the write,
    // never before: the observer fires synchronously at the end of this task,
    // and a mark set first would have the graph re-read tokens off a
    // stylesheet that has not been swapped yet.
    vthemeMark(name);
    if (r.message) say(r.message, "theme");  // R4X.4: the strip is LOUD
  } catch (e) {
    themeRemove();                           // stale css must not keep painting
    say(String(e), "theme");                 // R6: the refusal names the file
  }
}
function themeRemove() {
  const el = document.getElementById("vault-theme");
  if (el) el.remove();
  // the bridge lives and dies with the theme: aliases painting while no
  // theme does would hand the chrome to a var() nobody declares (item 8)
  const br = document.getElementById("vault-bridge");
  if (br) br.remove();
  const sd = document.getElementById("vault-derivdef");   // goal overlaytheme
  if (sd) sd.remove();
  vaultBridgeAliases = 0;
  vthemeMark("");   // item 6: "no theme, as of generation n" — a new key, and a repaint
}
/* pick a theme (the settings control's route): file FIRST — a refused write
   (unparseable appearance.json) must not paint a choice that will not
   survive the next boot — then the DOM, through effTheme (so a "" write,
   which no picker offers any more, still paints the default theme). */
async function chooseVaultTheme(name) {
  try { await inv("set_css_theme", { name }); }
  catch (e) { say(String(e), "theme"); return; }
  vaultTheme = name;
  { const t = effTheme(); if (t) await themeInject(t); else themeRemove(); }
  renderThemeCtl();
  armCssReload();                        // item 6: the watched set follows what is applied
  if (state) updateTitle();
}
/* the ONE insertion authority for snippet elements: enabledCssSnippets order
   (T3 RESULT 3), independent of WHEN the element is created — at load and on
   toggle-on the element lands last among snips (same as append), but a hot
   reload re-creating a mid-array element (item 6: a refused file fixed by an
   edit) must land BEFORE its later siblings, or the cascade lies about the
   enable order. */
function snipElInsert(label, el) {
  for (const l of vaultSnipsOn.slice(vaultSnipsOn.indexOf(label) + 1)) {
    const nxt = snipEls.get(l);
    if (nxt) { document.head.insertBefore(el, nxt); return; }
  }
  document.head.appendChild(el);
}
async function snipInject(label) {
  if (snipEls.has(label)) return;
  try {
    const r = await inv("snippet_css", { label });
    const el = document.createElement("style");
    el.dataset.snip = label;              // the removal/census handle — the label stays data, never an id fragment
    el.textContent = r.css;
    snipElInsert(label, el);
    snipEls.set(label, el);
    if (r.message) say(r.message, "snip");   // R4X.4: the strip is LOUD, one string, authored in themefs.rs
  } catch (e) {
    say(String(e), "snip");               // R6: the refusal names the file and the reason (backend string)
  }
}
/* item 6, the hot-reload path: re-read -> re-sanitize -> re-inject that ONE
   element. In place when it exists (the old css paints until the new bytes
   are ready); created at its enable-order position when it does not (an edit
   FIXING a previously refused snippet goes live — same loop as the theme).
   A re-read that now refuses removes the element: stale css must not keep
   painting a file the sanitizer no longer accepts. */
async function snipReinject(label) {
  try {
    const r = await inv("snippet_css", { label });
    let el = snipEls.get(label);
    if (!el) {
      el = document.createElement("style");
      el.dataset.snip = label;
      snipElInsert(label, el);
      snipEls.set(label, el);
    }
    el.textContent = r.css;
    if (r.message) say(r.message, "snip");
  } catch (e) {
    snipRemove(label);
    say(String(e), "snip");
  }
}
function snipRemove(label) {
  const el = snipEls.get(label);
  if (el) el.remove();
  snipEls.delete(label);
}
/* ---- goal/minimalmargin: Editor > Display > "Readable line length" ----------
   The vault's .obsidian/app.json "readableLineLength" (default ON — stock 1.13.7
   paints a bounded column in a vault without the key). Mirrored as the class
   stock puts on its note view, `is-readable-line-width`, on every .lp/.preview
   we own (retained views of inactive tabs included): ui/style.css sizes the
   column off it, and a theme keys its own margins on it (Minimal 9.0.2:
   `.is-readable-line-width { --file-margins: 1rem 0 0 0 }`). Read on vault
   entry, alongside the vault's CSS. */
function rlwApply() {
  const els = new Set(document.querySelectorAll(".lp, .preview"));
  for (const g of groups()) for (const t of g.tabs) if (t.view) { els.add(t.view.lp); els.add(t.view.preview); }
  for (const e of els) e.classList.toggle("is-readable-line-width", rlwOn);
}
async function rlwLoad() {
  try { rlwOn = (await inv("readable_line_length")) !== false; } catch { rlwOn = true; }
  rlwApply();
}
/* vault entry (and vault SWITCH: the old vault's CSS must not survive into
   the new one, so this clears before it loads). Failure to scan is not a
   notice: no vault / no snippets dir is Obsidian's silent normal (T0). */
async function loadVaultCss() {
  for (const l of [...snipEls.keys()]) snipRemove(l);
  themeRemove();
  vaultSnips = []; vaultSnipsOn = [];
  vaultThemesScan = { listed: [], excluded: [] }; vaultTheme = "";
  vaultSeedTok = "-";
  await qfsLoad();                   // fontwheel: the vault's baseFontSize before first paint of a note (REQ-14)
  await fontLoad();                  // fontset REQ-11: the vault's three font overrides, same moment
  await rlwLoad();                   // minimalmargin: readableLineLength -> .is-readable-line-width, before first paint of a note
  try {
    vaultThemesScan = await inv("themes_scan");
    // R6: LOUD where Obsidian silently excludes — every broken theme dir says
    // its one message (dir + reason, authored in themefs.rs) at scan time.
    for (const x of vaultThemesScan.excluded) say(x.message, "theme");
    vaultTheme = await inv("get_css_theme");
  } catch { vaultThemesScan = { listed: [], excluded: [] }; vaultTheme = ""; }
  // item 4: the seeding pass that ran before this webview existed. Its own
  // try — a census token is not worth failing the vault entry over, and a
  // backend that could not answer must read as "-" and not as w0k0f0.
  try {
    const s = await inv("theme_seed_report");
    if (typeof s.default_theme === "string") DEFAULT_THEME = s.default_theme;
    vaultSeedTok = "w" + s.wrote.length + "k" + s.kept.length + "f" + s.failed.length;
    for (const f of s.failed) say("theme seed failed — " + f, "theme");  // R6: loud
  } catch { vaultSeedTok = "-"; }
  // apply ONLY what the predicate lists: an empty, absent or unlisted cssTheme
  // paints the default theme (effTheme; an unlisted dir already said WHY above)
  { const t = effTheme(); if (t) await themeInject(t); }
  try {
    vaultSnips = await inv("snippets_scan");
    // a stale enabled entry whose file is gone is skipped silently — the array
    // is Obsidian's own record and may outlive the file (unmeasured; re-measure
    // against /srv/reference/obsidian.AppImage if a gate ever makes it matter)
    vaultSnipsOn = (await inv("snippets_enabled")).filter(l => vaultSnips.includes(l));
  } catch { vaultSnips = []; vaultSnipsOn = []; }
  for (const l of vaultSnipsOn) await snipInject(l);
  codeAdvance();                     // #372: the theme / snippets may set the code face or size
  armCssReload();
  if (state) updateTitle();
}
/* ---- themefs item 6: hot reload (DESIGN §8, criterion 4) ----------------
   The backend polls AT MOST the applied theme.css + enabled snippet files at
   100 ms (themefs::RELOAD_TICK_MS, alive only while something is applied)
   and emits `vault-css-changed` {kind,name} on an (mtime,len) move; this
   side re-reads through the SAME sanitizing commands and re-injects that ONE
   element. armCssReload is the frontend declaring what is APPLIED — it owns
   the listed/painting decision, so an unlisted cssTheme is declared as ""
   (Default paints, nothing to watch). Nothing here writes: criterion 4
   asserts appearance.json's bytes across an edit. NEW files are not live
   (Obsidian's asymmetry, T4 RESULT 4 / T3 RESULT 5): the watch set moves only
   when a user action lands here, never because a tick discovered a file. */
let vaultCssReloads = 0;                 // census [creload:<n>] — the phase's latency clock
function armCssReload() {
  const theme = effTheme();
  inv("vault_css_watch", { theme, snippets: vaultSnipsOn.slice() }).catch(() => {});
}
async function onVaultCssChanged(ch) {
  if (!ch) return;
  if (ch.kind === "theme") {
    // stale-event guard: the poller's word is never newer than this side's
    // own state — only the theme that IS painting gets re-injected
    if (ch.name !== effTheme()) return;
    await themeInject(ch.name);
  } else if (ch.kind === "snippet") {
    if (!vaultSnipsOn.includes(ch.name)) return;
    await snipReinject(ch.name);
  } else return;
  vaultCssReloads++;
  if (state) updateTitle();
}
/* the toggle WITHOUT restart (criterion 3): one user action moves the file
   AND the DOM — but the file first. If the backend refuses (unparseable
   appearance.json is refused, never overwritten), the DOM stays put: a toggle
   that paints but does not persist would look exactly like one that works,
   until the next boot un-decides it. */
async function toggleSnippet(label) {
  const on = !vaultSnipsOn.includes(label);
  try { await inv("set_snippet_enabled", { label, on }); }
  catch (e) { say(String(e), "snip"); return; }
  if (on) { vaultSnipsOn.push(label); await snipInject(label); }
  else { vaultSnipsOn = vaultSnipsOn.filter(l => l !== label); snipRemove(label); }
  renderSnipCtl();                       // the settings control follows the state, like renderPaletteCtl
  armCssReload();                        // item 6: the watched set follows what is applied
  if (state) updateTitle();
}
/* ---------- R36 interface zoom (Ctrl+= / Ctrl+- / Ctrl+0) ---------------
   There is deliberately NO CSS in this function. The scale is applied by
   webkit_web_view_set_zoom_level through the `zoom` command (main.rs R36.1),
   which changes what a CSS pixel IS — so the sidebar's 200px, the ribbon's
   44px, the tab strip's height, every icon and the text all scale by the one
   factor, together. Scaling `font-size`/rem here instead would move the text
   and leave the chrome behind: that is the text-only result the operator
   rejected, it is committed as negative control N1 (docs/negctl-zoom/), and
   `scripts/smoke.sh fast zoom` measures three non-text boundaries so it goes
   red.
   The step, the clamps and the level->factor math are NOT duplicated here:
   this function knows three verbs and nothing else, so the palette row and
   the hotkey cannot drift from each other or from the backend. */
let zoomTok = "1.0000@0";                  // [zoom:<factor>@<level>] census — the app's own belief
async function cmdZoom(action) {
  try {
    const z = await inv("zoom", { action });
    // the CLAMP is part of the census: pressing into the ceiling and the key
    // never arriving look identical in the factor alone, and telling those two
    // apart is exactly what the clamp assertions in the smoke phase need.
    zoomTok = z.factor.toFixed(4) + "@" + z.level + (z.clamped ? "!" : "");
  } catch (e) {
    zoomTok = "err:" + errStr(e).replace(/[[\]|]/g, "").slice(0, 40);
  }
  updateTitle();
}
/* R36.4 the census must not LIE after a restore. The persisted level is applied
   in Rust, inside setup(), BEFORE the first paint (main.rs R36.4) — so the
   webview can come up at 1.7280 while this file's optimistic default still
   reads "1.0000@0", and a probe would call a restored zoom "still at 100%".
   Ask the backend once at startup instead of assuming. `zoom_get` returns the
   SAME shape as `zoom`, so the base and the step are still in exactly one file.
   Deliberately NOT on the awaited boot path (enterVault): it is one IPC that
   nothing on screen waits for, and the census is republished by the first real
   updateTitle anyway. The restart assertion in `scripts/smoke.sh fast zoom` is
   what notices if this line is ever deleted. */
inv("zoom_get").then(z => {
  zoomTok = z.factor.toFixed(4) + "@" + z.level;
  if (typeof state !== "undefined" && state) updateTitle();
}, () => { /* a backend that cannot answer is not a reason to blank the census */ });
/* ---------- goal fontwheel: Obsidian "Quick font size adjustment" ----------
   docs/ctrlzoom/recon.md REQ-1..16. Ctrl+wheel over a markdown view (.lp —
   live preview AND source, .lp.src — or .preview) moves the vault's
   appearance.json "baseFontSize" by 1 px per notch, clamped 10..30, while
   "baseFontSizeAction" is on. OPERATOR EXCEPTION (REQ-2): an absent key reads
   ON here (Obsidian: off) — themefs::quickfont owns that rule, not this file.
   This is NOT a second zoom: it moves only --font-text-size (text of the
   markdown views), never webkit zoom (R36 above, REQ-16), and Ctrl+0 stays
   the interface-zoom reset (REQ-6).
   Every Ctrl+wheel is preventDefault'ed, ON or OFF, everywhere (Obsidian never
   scrolls on Ctrl+wheel: REQ-3/8/9/12) — except a <canvas>, whose own wheel
   handler (graph view, cv.onwheel) zooms the graph with or without Ctrl
   (REQ-10). The size goes on body's inline style the way Obsidian's does, so a
   theme's --font-text-size cannot shadow it; at the default 16 the inline
   property is REMOVED, leaving the stylesheet/theme value in charge (and the
   typo phase's root-level probe chord meaningful on a fresh vault). */
const QFS_DEF = 16, QFS_MIN = 10, QFS_MAX = 30;
let qfsSize = QFS_DEF, qfsAct = true, qfsSteps = 0;
let qfsSave = Promise.resolve();          // writes are SERIALISED: a 3-notch burst must land 3 steps, in order (REQ-13)
function qfsApply() {
  const b = document.body;
  if (qfsSize === QFS_DEF) b.style.removeProperty("--font-text-size");
  else b.style.setProperty("--font-text-size", qfsSize + "px");
}
async function qfsLoad() {                // vault entry / switch: the vault's own record, or the defaults
  qfsSize = QFS_DEF; qfsAct = true;
  try { const q = await inv("get_quickfont"); qfsSize = Math.round(q.size); qfsAct = !!q.action; } catch { }
  qfsApply();
}
function qfsPersist(args) {
  qfsSave = qfsSave.then(() => inv("set_quickfont", args)).catch(e => say("font size not saved — " + errStr(e), "theme"));
}
function qfsSetAction(on) {               // the Settings ▸ Appearance toggle
  qfsAct = !!on;
  qfsPersist({ size: null, action: qfsAct });
  updateTitle();
}
window.addEventListener("wheel", e => {
  if (!e.ctrlKey) return;                                   // plain wheel: untouched (REQ-15)
  const t = e.target instanceof Element ? e.target : null;
  if (t && t.closest("canvas")) return;                     // graph keeps its own wheel (REQ-10)
  e.preventDefault();                                       // never scroll on Ctrl+wheel (REQ-3/8/9/12)
  if (!qfsAct || !e.deltaY) return;
  const sc = t && t.closest(".lp, .preview");
  if (!sc || (settingsOpen && t.closest("#settings"))) return;
  const next = Math.max(QFS_MIN, Math.min(QFS_MAX, qfsSize + (e.deltaY < 0 ? 1 : -1)));
  if (next === qfsSize) return;                             // clamped: nothing to write (REQ-5)
  // #125/#137: an edit view keeps its top line through CM6 — the line anchor at the
  // scroller's top edge, landed as a CM6 snapshot effect on the re-flowed heights
  const cm = sc.classList.contains("lp") && sc._cm ? sc._cm : null;
  if (cm) {
    const s = Ed.snapOf(cm);
    qfsSteps++;
    qfsSet(next);
    if (s) Ed.land(cm, s, true);
    updateTitle();
    return;
  }
  // reading view: keep the TOP VISIBLE LINE while the text grows/shrinks (REQ-8): anchor on
  // the element under the scroller's top edge and restore its offset after
  const r = sc.getBoundingClientRect();
  let a = document.elementFromPoint(r.left + Math.min(40, r.width / 2), r.top + 2);
  if (a && (!sc.contains(a) || a === sc)) a = null;
  const before = a ? a.getBoundingClientRect().top : 0;
  qfsSteps++;
  qfsSet(next);                                             // fontset REQ-19: the slider's setter too
  if (a && a.isConnected) sc.scrollTop += a.getBoundingClientRect().top - before;
  updateTitle();
}, { passive: false });
/* [qfs:<baseFontSize>,<action 1|0>,<steps>,<computed .lp font-size of the
   focused leaf or ->@<centre x,y of the focused pane's content or ->] — the
   phase asserts the MEASURED size, not our belief, and wheels at the PAINTED
   centre (note body or graph canvas), never a literal */
function qfsTok() {
  const g = typeof fg === "function" ? fg() : null;
  const el = g && (vkShown(g.lp) ? g.lp : vkShown(g.preview) ? g.preview : null);
  const px = el ? getComputedStyle(el).fontSize : "-";
  const cr = g && g.content ? g.content.getBoundingClientRect() : null;
  const at = cr && cr.width ? Math.round(cr.left + cr.width / 2) + "," + Math.round(cr.top + cr.height / 2) : "-";
  return " [qfs:" + qfsSize + "," + (qfsAct ? 1 : 0) + "," + qfsSteps + "," + px + "@" + at + "]";
}
/* the ONE setter of baseFontSize (goal fontset REQ-19: one source of truth).
   Ctrl+wheel, the Settings ▸ Appearance ▸ Font size slider and its Restore
   default all land here: clamp 10..30, apply to body --font-text-size, persist
   through the same serialised set_quickfont queue, repaint an open slider.
   Returns false when the clamped value is the current one (nothing written). */
function qfsSet(n) {
  const next = Math.max(QFS_MIN, Math.min(QFS_MAX, Math.round(Number(n))));
  if (!Number.isFinite(next) || next === qfsSize) return false;
  qfsSize = next;
  qfsApply();
  qfsPersist({ size: qfsSize, action: null });
  fszSync();
  return true;
}
/* ---------- goal fontset: Obsidian's Interface / Text / Monospace font rows ----------
   docs/fontset/recon.md REQ-1..15, D1..D4. Each kind is a ","-joined list of
   family names in the vault's appearance.json (interfaceFontFamily /
   textFontFamily / monospaceFontFamily), kept VERBATIM in the file (REQ-14);
   the list is parsed and SANITISED here at apply time (D3) and lands as body
   inline --font-<kind>-override, which style.css's body chain puts IN FRONT
   of the default stack (REQ-9). Edited in an in-Settings sub-page (REQ-3..7)
   reached from the three chevron rows; every edit applies live and writes
   at once (REQ-10). */
const FONT_KINDS = [["interface", "Interface font", "interfaceFontFamily"],
                    ["text", "Text font", "textFontFamily"],
                    ["monospace", "Monospace font", "monospaceFontFamily"]];
const FONT_BY_KEY = Object.fromEntries(FONT_KINDS.map(k => [k[2], k]));
const FONT_NOTDET = "This font is not detected on your system.";
let fontVal = { interface: "", text: "", monospace: "" };   // raw file strings, verbatim
let fontFams = null;                 // D2 candidates (fc-list + bundled), fetched on first chooser open
let fontSave = Promise.resolve();    // writes serialised, like qfsSave
let fontPage = null, fontQuery = ""; // the open chooser's kind, its search text
function fontNames(raw) {            // REQ-14 parse: split ",", trim, drop empties, keep order
  return String(raw || "").split(",").map(s => s.trim()).filter(Boolean);
}
/* D3, THE sanitiser — the only road from a user/file string to CSS. Quotes,
   backslash, ; { } < > ( ) [ ] and every control char (newline included) are
   DROPPED, so no name can close its string, end the declaration, open a block
   or spell url(…); what is left is wrapped in "…" and handed to
   style.setProperty, never concatenated into a stylesheet. */
function fontSafe(n) {
  return String(n).replace(/["'\;{}<>()[\]\u0000-\u001f\u007f]/g, "").replace(/\s+/g, " ").trim();
}
function fontCss(raw) {
  return fontNames(raw).map(fontSafe).filter(Boolean).map(n => '"' + n + '"').join(", ");
}
function fontApply() {
  const b = document.body.style;
  for (const [k] of FONT_KINDS) {
    const v = fontCss(fontVal[k]);
    // Obsidian also mirrors the text font into --font-print-override (F6)
    for (const p of k === "text" ? ["--font-text-override", "--font-print-override"] : ["--font-" + k + "-override"]) {
      if (v) b.setProperty(p, v); else b.removeProperty(p);   // REQ-13: empty = override REMOVED
    }
  }
  codeAdvance();                     // #372: a monospace override changes the face to measure
}
async function fontLoad() {          // vault entry / switch (REQ-11)
  fontVal = { interface: "", text: "", monospace: "" };
  try { const f = await inv("get_fonts"); for (const [k] of FONT_KINDS) fontVal[k] = String(f[k] || ""); } catch { }
  fontApply();
}
function fontSet(kind, names) {      // live apply + immediate write (REQ-10, REQ-13)
  fontVal[kind] = names.join(",");
  fontApply();
  const value = fontVal[kind];
  fontSave = fontSave.then(() => inv("set_font", { kind, value })).catch(e => say("font not saved — " + errStr(e), "theme"));
}
function fontRerender() { renderFontSel(); renderFontCands(); updateTitle(); }
function fontSetR(kind, names) { fontSet(kind, names); fontRerender(); }
function fontDetected(n) {
  const l = n.toLowerCase();
  return !!fontFams && fontFams.some(f => f.toLowerCase() === l);
}
function fontRowValue(kind) {        // REQ-2
  const n = fontNames(fontVal[kind]);
  return n.length === 0 ? "" : n.length === 1 ? n[0] : n.length + " fonts";
}
const FSVG = {
  back: '<svg viewBox="0 0 16 16" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M10 3 5 8l5 5"/></svg>',
  del: '<svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.5 4h11M6 4V2.5h4V4M4 4l.7 9.5h6.6L12 4M6.8 6.5v4.5M9.2 6.5v4.5"/></svg>',
  grip: '<svg viewBox="0 0 16 16" width="14" height="14" fill="currentColor"><circle cx="6" cy="4" r="1.2"/><circle cx="10" cy="4" r="1.2"/><circle cx="6" cy="8" r="1.2"/><circle cx="10" cy="8" r="1.2"/><circle cx="6" cy="12" r="1.2"/><circle cx="10" cy="12" r="1.2"/></svg>',
  reset: '<svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 8a5 5 0 1 0 1.5-3.6"/><path d="M3 2.5v3h3"/></svg>',
};
function fel(tag, cls, txt) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (txt != null) e.textContent = txt;
  return e;
}
async function showFontPage(kind) {  // REQ-3: a sub-page INSIDE Settings
  if (!fontFams) { try { fontFams = await inv("font_families"); } catch { fontFams = ["Inter", "Source Code Pro"]; } }
  if (!settingsOpen) return;
  fontPage = kind; fontQuery = "";
  const label = FONT_KINDS.find(k => k[0] === kind)[1];
  const pg = $("spage"); pg.innerHTML = ""; pg.className = "rows fontpage";
  const hd = fel("div", "fhead");
  const back = fel("button", "fback"); back.id = "fback"; back.innerHTML = FSVG.back; back.title = "Back";
  back.onclick = fontBack;
  hd.append(back, fel("div", "ftitle", label));
  const desc = fel("div", "sdesc fdesc"); desc.id = "fdesc";
  const sel = fel("div", "scard fselcard"); sel.id = "fsel";
  const sc = fel("div", "scard fsearchcard");
  const inp = fel("input", "fsearch"); inp.id = "fsearch"; inp.placeholder = "Enter font name...";
  inp.spellcheck = false; inp.autocomplete = "off";
  inp.oninput = () => { fontQuery = inp.value; renderFontCands(); updateTitle(); };
  const cands = fel("div", "fcands"); cands.id = "fcands";
  sc.append(inp, cands);
  pg.append(hd, desc, sel, sc);
  renderFontSel(); renderFontCands();
  inp.focus();
  updateTitle();
}
function fontBack() {
  const kind = fontPage;
  fontPage = null;
  showSettingsPage("appearance");
  const r = document.querySelector('#spage .srow[data-font="' + kind + '"]');
  if (r) r.scrollIntoView({ block: "center" });
  updateTitle();
}
function renderFontSel() {           // REQ-4 description + REQ-7 selected rows
  const names = fontNames(fontVal[fontPage]);
  $("fdesc").textContent = names.length
    ? "The first font from this list that is available on your system will be applied."
    : "No custom font is applied right now. Add one below.";
  const box = $("fsel"); box.innerHTML = ""; box.hidden = !names.length;
  names.forEach((n, i) => {
    const row = fel("div", "frow fselrow"); row.dataset.i = i;
    const info = fel("div", "sinfo");
    const nm = fel("div", "slabel fname", n); nm.style.fontFamily = fontCss(n) || "inherit";
    info.appendChild(nm);
    if (!fontDetected(n)) info.appendChild(fel("div", "sdesc", FONT_NOTDET));
    const del = fel("button", "fbtn fdel"); del.innerHTML = FSVG.del; del.title = "Delete";
    del.onclick = () => { const v = fontNames(fontVal[fontPage]); v.splice(i, 1); fontSetR(fontPage, v); };
    const grip = fel("span", "fbtn fgrip"); grip.innerHTML = FSVG.grip; grip.title = "Drag to rearrange";
    grip.onmousedown = ev => {       // D4: press on a handle, release over another row = move there
      ev.preventDefault();
      const up = e2 => {
        document.removeEventListener("mouseup", up);
        const t = e2.target instanceof Element ? e2.target.closest(".fselrow") : null;
        if (!t || !fontPage) return;
        const j = Number(t.dataset.i), v = fontNames(fontVal[fontPage]);
        if (j === i || !(j >= 0 && j < v.length)) return;
        v.splice(j, 0, v.splice(i, 1)[0]);
        fontSetR(fontPage, v);
      };
      document.addEventListener("mouseup", up);
    };
    row.append(info, del, grip);
    box.appendChild(row);
  });
}
function renderFontCands() {         // REQ-5/6: alphabetical, selected hidden, typed row first
  const list = $("fcands"); if (!list) return;
  list.innerHTML = "";
  const have = new Set(fontNames(fontVal[fontPage]).map(n => n.toLowerCase()));
  const q = fontQuery.trim(), ql = q.toLowerCase();
  const add = name => { const v = fontNames(fontVal[fontPage]); v.push(name); fontSetR(fontPage, v); };
  if (q && !(fontFams || []).some(f => f.toLowerCase() === ql)) {
    const row = fel("div", "frow fcand ftyped");
    const info = fel("div", "sinfo");
    info.append(fel("div", "slabel fname", q), fel("div", "sdesc", FONT_NOTDET));
    row.appendChild(info); row.dataset.name = q;
    row.onclick = () => add(q);
    list.appendChild(row);
  }
  for (const f of fontFams || []) {
    if (have.has(f.toLowerCase())) continue;
    if (ql && !f.toLowerCase().includes(ql)) continue;
    const row = fel("div", "frow fcand"); row.dataset.name = f;
    const nm = fel("div", "slabel fname", f); nm.style.fontFamily = fontCss(f) || "inherit";
    row.appendChild(nm);
    row.onclick = () => add(f);
    list.appendChild(row);
  }
}
/* Font size row (REQ-16..18): [Restore default] + value + native range 10..30
   step 1. Applies and saves on CHANGE (release / key), not on drag input
   (REQ-17) — through qfsSet, the same setter Ctrl+wheel uses (REQ-19). */
function fszCtl() {
  const d = fel("div", "sctl slider live");
  const rs = fel("button", "fbtn freset"); rs.id = "sfszreset"; rs.innerHTML = FSVG.reset; rs.title = "Restore default";
  const val = fel("span", "val"); val.id = "sfszval";
  const r = fel("input", "frange"); r.id = "sfsz"; r.type = "range";
  r.min = QFS_MIN; r.max = QFS_MAX; r.step = 1;
  r.oninput = () => { val.textContent = r.value; };
  r.onchange = () => { qfsSet(r.value); fszSync(); updateTitle(); };
  rs.onclick = () => { if (qfsSet(QFS_DEF)) updateTitle(); };   // REQ-18: writes 16, key kept; no-op (aria-disabled) at 16
  d.append(rs, val, r);
  fszSync(d);
  return d;
}
function fszSync(root) {
  const q = s => root ? root.querySelector(s) : document.querySelector(s);
  const r = q("#sfsz"), val = q("#sfszval"), rs = q("#sfszreset");
  if (!r) return;
  r.value = String(qfsSize); val.textContent = String(qfsSize);
  rs.setAttribute("aria-disabled", qfsSize === QFS_DEF ? "true" : "false");
}
/* census. [ffam:<chrome body>,<tab header>,<explorer row>|<note text>|<code span>]
   = the FIRST REAL family each element's computed font-family resolves to
   ("??" placeholders skipped, "-" = no such element), and
   [fovr:<families in each body override i,t,m>,<body colour>] — what the
   hostile-name assertion reads: one family, colour unchanged. Always present. */
function ffirst(el) {
  if (!el) return "-";
  for (const p of getComputedStyle(el).fontFamily.split(",")) {
    const n = p.trim().replace(/^["']|["']$/g, "");
    if (n && n !== "??") return n.replace(/[[\]|,]/g, "_");
  }
  return "-";
}
function fontsTok() {
  const g = typeof fg === "function" ? fg() : null;
  const el = g && (vkShown(g.lp) ? g.lp : vkShown(g.preview) ? g.preview : null);
  const code = el ? el.querySelector("code, .code") : null;
  const cnt = p => { const v = document.body.style.getPropertyValue(p).trim(); return v ? v.split(/"\s*,\s*"/).length : 0; };
  return " [ffam:" + ffirst(document.body) + "," + ffirst(document.querySelector(".tab")) + "," +
         ffirst(document.querySelector(".trow")) + "|" + ffirst(el) + "|" + ffirst(code) + "]" +
         " [fovr:" + cnt("--font-interface-override") + "," + cnt("--font-text-override") + "," +
         cnt("--font-monospace-override") + "," + getComputedStyle(document.body).color.replace(/\s/g, "").replace(/,/g, "/") + "]";
}
/* settings-only geometry: [sfr:<kind>,<cx>,<cy>,<row value>] per font row,
   [sfs:<range left>,<range right>,<cy>,<value>,<reset cx>,<reset disabled 1|0>]
   for the slider, and on the chooser [fch:<kind>,<n selected>,<back cx,cy>,
   <search cx,cy>] + [fcd:<name>@<cx>,<cy>|…] (first 6 visible candidates,
   typed row prefixed "*") + [fsl:<name>@<delete cx>,<cy>,<grip cx>|…]. */
function fontSetTok() {
  const R = e => e.getBoundingClientRect();
  const cx = b => Math.round(b.left + b.width / 2), cy = b => Math.round(b.top + b.height / 2);
  const cl = s => String(s).replace(/[[\]|@,]/g, "_");
  let t = "";
  for (const [k] of FONT_KINDS) {
    const r = document.querySelector('#spage .srow[data-font="' + k + '"]');
    if (r) t += " [sfr:" + k + "," + cx(R(r)) + "," + cy(R(r)) + "," + cl(fontRowValue(k)) + "]";
  }
  const s = $("sfsz");
  if (s && s.isConnected) {
    const b = R(s), rs = $("sfszreset");
    t += " [sfs:" + Math.round(b.left) + "," + Math.round(b.right) + "," + cy(b) + "," + s.value + "," +
         cx(R(rs)) + "," + (rs.getAttribute("aria-disabled") === "true" ? 1 : 0) + "]";
  }
  if (fontPage && $("fsearch")) {
    t += " [fch:" + fontPage + "," + fontNames(fontVal[fontPage]).length + "," + cx(R($("fback"))) + "," +
         cy(R($("fback"))) + "," + cx(R($("fsearch"))) + "," + cy(R($("fsearch"))) + "]";
    const cs = [...document.querySelectorAll("#fcands .fcand")].slice(0, 6)
      .map(e => (e.classList.contains("ftyped") ? "*" : "") + cl(e.dataset.name) + "@" + cx(R(e)) + "," + cy(R(e)));
    t += " [fcd:" + cs.join("|") + "]";
    const ss = [...document.querySelectorAll("#fsel .fselrow")]
      .map(e => cl(e.querySelector(".fname").textContent) + "@" + cx(R(e.querySelector(".fdel"))) + "," +
                cy(R(e)) + "," + cx(R(e.querySelector(".fgrip"))));
    t += " [fsl:" + ss.join("|") + "]";
  }
  return t;
}
/* R14 undo close tab — newest last. tabclose: an entry is now an OBJECT
   {name, text, cause}, not a bare name, because the stack is also this app's
   only rescue buffer. A tab removed by the watcher cannot be flushed (the file
   is gone; R11.4 says a write here would resurrect it), so the bytes that were
   in the editor are parked HERE with the name, and Ctrl+Shift+T brings them
   back. text === null means "nothing was at risk, reopen from disk". */
let closedTabs = [];
const ucPush = (name, text, cause) => {
  closedTabs.push({ name: String(name), text: text == null ? null : String(text), cause: cause || "user-close" });
  if (closedTabs.length > 20) closedTabs.shift();   // a rescue buffer, not a journal
};
/* census: how deep the stack is, and how many entries carry rescued BYTES —
   [uc:<depth>/<rescued>]. A driver that triggers a removal asserts the rescue
   in the same read as [tg:], and a reviewer can see at a glance that nothing
   was silently dropped. */
function ucTok() {
  const r = closedTabs.filter(e => e.text != null).length;
  return " [uc:" + closedTabs.length + "/" + r + "]";
}
/* Ctrl+Shift+T. Reopening a tab whose bytes were RESCUED is the other half of
   the promise made at removal time: the keystrokes come back, and they come
   back where the user can see them.
     * the name is FREE (the watcher's delete took the file) -> the rescued
       bytes are written back under the old name, by create_note, whose
       create_new(true) makes "was it free?" and "write it" ONE step. This is a
       USER action, not an autosave: R11.4 forbids a timer resurrecting a
       deleted file behind the user's back, not the user asking for their text
       back.
     * a file IS there and differs -> it is left ALONE and the rescued bytes go
       into the buffer, which then reads dirty against the disk bytes. The user
       decides; nothing of either version is destroyed. */
async function undoCloseTab() {
  const e = closedTabs.pop();
  if (!e) return false;
  /* "is anything on disk under that name?" is NOT a read_note question: a
     missing note reads back as the EMPTY STRING (src-tauri/src/main.rs:652,
     `unwrap_or_default`), so a `disk == null` test is never true and 25fe7a0's
     rescue silently wrote nothing — gate 25fe7a0 died on exactly that
     ("the rescue lost the keystrokes: ZTC-Del2 came back without TC-KEEP-2",
     hz-artifacts/tabclose/phase-25fe7a0-red.log).
     create_note IS the question: it opens with create_new(true) (main.rs
     create_note_in), so it either WRITES the rescued bytes because the name was
     free, or it fails with EXISTS because a different file owns it. One atomic
     call, no TOCTOU window between the look and the write. */
  let wrote = false, disk = null;
  if (e.text != null) {
    /* THROUGH createNote, not around it: f20 pins ONE backend create-note
       invocation in this file — the literal is deliberately NOT spelled here,
       because f20 counts OCCURRENCES OF THE STRING, so a comment that quotes
       it reddens the gate with a call site that does not exist (measured
       2026-09-19: gate rc=1, cargo-test, left 2 right 1, on this very comment)
       (main.rs f20_no_code_path_materializes_a_heading
       _at_creation) so the empty default body has exactly one home. The helper
       already answers the only question the rescue has — "ok" = the name was
       free and the bytes are down, "exists"/"err" = somebody else owns it. */
    wrote = (await createNote(e.name, e.text)) === "ok";
    if (!wrote) { try { disk = await inv("read_note", { name: e.name }); } catch (_2) { disk = null; } }
  }
  await openInTab(e.name);
  const g = fg();
  if (e.text != null && !wrote && disk !== e.text && curOf(g) === e.name && g.active >= 0) {
    await reloadInPlace(g, e.text, disk == null ? "" : disk);   // base = the bytes on disk -> the tab reads DIRTY, honestly (from the first paint)
  }
  updateTitle();
  return true;
}
/* goal cvf-board2 CVR-A-093 (DEFERRED, pending operator go): stock Obsidian drops "Create new canvas" from the
   palette while the Canvas core plugin is off. Until the go, false keeps the row present and refusing (old phase
   canvasui step 5); the follow-up goal flips only this flag. Ribbon + explorer hiding do not depend on it. */
const CV_PALETTE_HIDE_OFF = true;
/* #220 item 5: a registry row keeps its English name as `en`; `name` is a GETTER that
   reads "cmd-<slug(id)>" in the active language (English literal as the fallback), so
   the palette, Settings > Hotkeys and the fuzzy filter all follow a live language
   switch with no rebuild. Assigning name rewrites the English source (plugin code
   may do that). i18n.rs's commands_are_extracted test pins every en message to the
   literal below. */
function cmdRow(id, name, def, run, when) {
  const k = "cmd-" + I18N.slug(id);
  return { id, en: name, def, run, when,
    get name() { return I18N.tk(k, this.en); },
    set name(v) { this.en = v; } };
}
const CMDS = [
  ["app:open-settings",        "Open settings",                       ["ctrl+,"],               () => cmdSettings()],
  // R14: the theme switch is a registry entry like any other — no bespoke
  // keystroke, no menu item of its own. It ships with NO default chord on
  // purpose: the palette is the road, so the smoke phase has to drive the real
  // Ctrl+P path (and a user can still bind a chord in Settings ▸ Hotkeys,
  // which works for free because this is in the one registry).
  ["theme:switch",             "Toggle light/dark mode",              [],                       cmdToggleTheme],
  /* THE "Use theme: <name>" ENTRIES ARE NOT HERE ANY MORE — see cpItems().
     They used to be one static registry row per PALETTES id. A theme is a
     directory in the vault now (.obsidian/themes/), discovered at runtime and
     different per vault, so a static row per theme is the one shape this
     cannot have: the registry is fixed at load, and the vault is not. They are
     built where the palette is opened, from the SAME listed set the Appearance
     dropdown offers, and they call the SAME chooseVaultTheme (item 7: one
     selection function, two routes onto it).
     The consequence, stated rather than hidden: a theme command cannot carry a
     user hotkey, because Settings ▸ Hotkeys binds registry ids and there is no
     stable id for "a directory that may not exist in the next vault". The mode
     toggle below IS a registry row and keeps its binding. */
  ["workspace:close",          "Close current tab",                   ["ctrl+w"],               cmdCloseTab],
  ["window:close",             "Close window",                        ["ctrl+shift+w"],         () => TAURI.window.getCurrentWindow().close()],
  ["command-palette:open",     "Open command palette",                ["ctrl+p"],               () => cmdPalette()],
  ["file-explorer:new-file",   "Create new note",                     ["ctrl+n"],               cmdNewNote],
  ["file-explorer:new-file-in-new-pane", "Create note to the right",  ["ctrl+shift+n"],         async () => { await splitWith(fg(), "row", null); await cmdNewNote(); }],
  ["file-explorer:new-folder", "Create new folder",                   [],                       () => { $("fnew").hidden = false; $("fname").value = ""; $("fname").focus(); }],
  // #116 Audio recorder (core plugin, off by default): stock offers start only while NOT recording and stop only WHILE
  // recording; neither row exists (palette, hotkeys) while the core plugin is off
  ["audio-recorder:start",     "Audio recorder: Start recording audio", [],                     () => {} /* #295: wired by the Audio recorder block (no page-global start) */, () => !!(AREC && AREC.on() && !AREC.recording())],
  ["audio-recorder:stop",      "Audio recorder: Stop recording audio",  [],                     () => AREC && AREC.stop(), () => !!(AREC && AREC.on() && AREC.recording())],
  ["canvas:new-file",          "Canvas: Create new canvas",           [],                       () => cmdNewCanvas(cvNewCanvasFolder()), CV_PALETTE_HIDE_OFF ? () => !!(CANVAS && CANVAS.isRegistered()) : null],
  // issue #115: the Daily notes core plugin's three commands (stock ids + names); offered only while it is on
  // (when = the palette; coreOff below = Hotkeys and app.commands), as stock registers / unregisters them
  ["daily-notes",              "Daily notes: Open today's daily note", [],                      () => dnOpenToday("cmd"), dnOn],
  ["daily-notes:goto-prev",    "Daily notes: Open previous daily note", [],                     () => dnStep(-1), dnOn],
  ["daily-notes:goto-next",    "Daily notes: Open next daily note",   [],                       () => dnStep(1), dnOn],
  // goal fh098: the File recovery core plugin's one command (stock A4), offered only while it is on (ui/filerec.js)
  ["file-recovery:open",       "File recovery: Open local history",   [],                       () => FR && FR.openActive(), frOn],
  ["editor:delete-paragraph",  "Delete paragraph",                    ["ctrl+d"],               () => edLine(() => null)],
  ["editor:insert-attachment", "Insert attachment",                   [],                       cmdAttach],
  ["editor:follow-link",       "Follow link under cursor",            ["alt+enter"],            () => { const n = linkAtCaret(); if (n) navigate(fg(), n); }],
  ["workspace:goto-last-tab",  "Go to last tab",                      ["ctrl+9"],               () => cmdJumpTab(9)],
  ["workspace:next-tab",       "Go to next tab",                      ["ctrl+tab", "ctrl+pagedown"],       () => cmdCycleTab(1)],
  ["workspace:previous-tab",   "Go to previous tab",                  ["ctrl+shift+tab", "ctrl+pageup"],   () => cmdCycleTab(-1)],
  ...[1, 2, 3, 4, 5, 6, 7, 8].map(n => ["workspace:goto-tab-" + n, "Go to tab #" + n, ["ctrl+" + n], () => cmdJumpTab(n)]),
  ["graph:open",               "Open graph view",                     ["ctrl+g"],               cmdGlobalGraph],
  ["graph:open-local",         "Open local graph",                    ["ctrl+shift+g"],         () => cmdLocalGraph(),
    () => !lgNoGraph(fg())],   // lg-canvas: a canvas (or a local graph) has no note to centre on — the row is not offered
  ["editor:insert-link",       "Insert Markdown link",                ["ctrl+k"],               () => edEdit((v, a, b) => { const s = v.slice(a, b) || "link"; return [v.slice(0, a) + "[" + s + "]()" + v.slice(b), a + s.length + 3, a + s.length + 3]; })],
  ["editor:insert-wikilink",   "Add internal link",                   [],                       () => edEdit((v, a, b) => { const s = v.slice(a, b); return [v.slice(0, a) + "[[" + s + "]]" + v.slice(b), a + 2, a + 2 + s.length]; })],
  // #156 stock 1.13.7: '#' goes in FRONT of the selection, the selected text is kept, caret right after the '#'
  ["editor:insert-tag",        "Add tag",                             [],                       () => edEdit((v, a) => [v.slice(0, a) + "#" + v.slice(a), a + 1, a + 1])],
  ["app:go-back",              "Navigate back",                       ["ctrl+alt+arrowleft", "alt+arrowleft"],   () => histGo(-1)],
  ["app:go-forward",           "Navigate forward",                    ["ctrl+alt+arrowright", "alt+arrowright"], () => histGo(1)],
  ["workspace:new-tab",        "New tab",                             ["ctrl+t"],               cmdNewTab],
  ["app:open-help",            "Open help",                           ["f1"],                   () => window.open("https://github.com/jpzk/opensidian#readme")],
  ["editor:open-link-in-new-leaf", "Open link under cursor in new tab", ["ctrl+enter"],         async () => { const n = linkAtCaret(); if (!n) return; const g = fg(); await flushSave(g); g.tabs.push(mkTab(n)); g.active = g.tabs.length - 1; await loadActive(g); }],
  ["editor:open-link-in-new-split", "Open link under cursor to the right", ["ctrl+alt+enter"], async () => { const n = linkAtCaret(); if (n) await splitWith(fg(), "row", mkTab(n)); }],
  ["switcher:open",            "Open quick switcher",                 ["ctrl+o"],               () => cmdQuickSwitch()],
  ["workspace:edit-file-title","Rename file",                         ["f2"],                   cmdRename],
  ["editor:save-file",         "Save current file",                   ["ctrl+s"],               cmdSave],
  ["global-search:open",       "Search in all files",                 ["ctrl+shift+f"],         () => { if (!sideOpen) cmdToggleSide(); setPane("search"); }],
  // R26.1: find INSIDE the note. Obsidian's id and name, and Obsidian's chord — the
  // vault-wide search above (R25) is a different requirement in a different
  // pane and keeps Ctrl+Shift+F.
  ["editor:open-search",       "Search current file",                 ["ctrl+f"],               () => fOpen(fg())],
  ["editor:open-search-replace", "Search & replace current file",     ["ctrl+h"],               () => fOpenRep(fg())],
  ["editor:toggle-bold",       "Toggle bold",                         ["ctrl+b"],               () => edWrap("**")],
  ["editor:toggle-checklist-status", "Toggle checkbox status",        ["ctrl+l"],               () => edTask()],
  // listtoggle R1: Obsidian's ids and names, NO default chord (Settings ▸ Hotkeys
  // reads Blank on Obsidian, docs/recon-listtoggle Q1 q01-ids). The 5th field is
  // the palette's visibility test: Obsidian hides both in reading view — palette
  // "Toggle bullet list" -> no command, no write [Q14 q14-reading].
  ["editor:toggle-bullet-list",   "Toggle bullet list",               [],                       () => edList("bullet"),   edEditable],
  ["editor:toggle-numbered-list", "Toggle numbered list",             [],                       () => edList("numbered"), edEditable],
  // #119: stock's "Add file property" (Ctrl+;): a new row in the Properties block, its name
  // focused (ui/props.js); the block is created when the note has none
  ["markdown:add-metadata-property", "Add file property",             ["ctrl+;"],               () => { if (window.Props) Props.addCommand(fg()); }, edEditable],
  // #119: the Properties view core plugin: open (and reveal) its right-sidebar tab
  ["properties:open",          "Properties view: Show all properties", [],                     () => cmdShowProps()],
  // goal insdate REQ-1/REQ-13: Obsidian's names, NO default chord; hidden where
  // Obsidian hides them (reading view, graph, no note — REQ-10..12).
  ["templates:insert-current-date", "Templates: Insert current date", [],                     () => edInsertNow("date"), edInsertable],
  ["templates:insert-current-time", "Templates: Insert current time", [],                     () => edInsertNow("time"), edInsertable],
  ["editor:toggle-comments",   "Toggle comment",                      ["ctrl+/"],               () => edWrap("%%", "comment")],
  ["editor:toggle-italics",    "Toggle italic",                       ["ctrl+i"],               () => edWrap("*")],
  ["markdown:toggle-preview",  "Toggle reading view",                 ["ctrl+e"],               () => cmdToggleMode(), mdActive],   // graphhdr REQ-14: Obsidian offers it only on a markdown view
  ["editor:toggle-source",     "Toggle Live Preview/Source mode",     [],                       () => cmdToggleSource()],
  ["workspace:undo-close-pane","Undo close tab",                      ["ctrl+shift+t"],         async () => { await undoCloseTab(); }],
  ["workspace:split-vertical", "Split right",                         [],                       () => splitGroup(fg(), "row", fg().active)],
  ["workspace:split-horizontal","Split down",                         [],                       () => splitGroup(fg(), "col", fg().active)],
  ["app:toggle-left-sidebar",  "Toggle left sidebar",                 [],                       cmdToggleSide],
  ["app:toggle-right-sidebar", "Toggle right sidebar",                [],                       () => cmdToggleRight()],
  ["app:switch-vault",         "Switch vault",                        [],                       showPicker],
  // #94: stock core plugin "Workspaces" (1.13.7) ids and names, no default chord. Save opens the manager with the
  // name box focused (prefilled with the active layout), Load is the suggester over the saved names.
  ["workspaces:open-modal",    "Workspaces: Manage workspace layouts", [],                      () => wsmOpenModal(false)],
  ["workspaces:save",          "Workspaces: Save current layout",     [],                       () => wsmOpenModal(true)],
  ["workspaces:load",          "Workspaces: Load workspace layout",   [],                       () => cmdWsmLoad()],
  // R36: Obsidian lists exactly these three, with NO hotkey text beside them
  // (recon-zoom shot 01) — built-in bindings it does not surface as rebindable
  // rows. Ours ARE in the one registry, so the palette, the keymap and
  // Settings ▸ Hotkeys all read the same line. The chord is the PLAIN '=' key:
  // Ctrl+plus, Ctrl+Shift+= and Ctrl+KP_Add were each measured as no-ops on
  // Obsidian (notes/recon-zoom.txt), and binding "plus" is negative control N2.
  ["window:zoom-in",           "Zoom in",                             ["ctrl+="],               () => cmdZoom("in")],
  ["window:zoom-out",          "Zoom out",                            ["ctrl+-"],               () => cmdZoom("out")],
  ["window:reset-zoom",        "Reset zoom",                          ["ctrl+0"],               () => cmdZoom("reset")],
].map(([id, name, def, run, when]) => cmdRow(id, name, def, run, when))
 .sort((a, b) => a.en.localeCompare(b.en));   // English order in every language: the registry order is not a translation
// issue #115: a core plugin's command is not registered while the plugin is off (Hotkeys, app.commands, a bound chord)
for (const c of CMDS) if (c.id === "daily-notes" || c.id.startsWith("daily-notes:")) c.coreOff = () => !dnOn();
for (const c of CMDS) if (c.id.startsWith("file-recovery:")) c.coreOff = () => !frOn();   // goal fh098: same rule for File recovery
let hkUser = {};                            // id -> [chords] overrides ([] = removed default)
let keymap = {};                            // chord -> cmd (rebuilt from CMDS + hkUser)
const hkChords = c => hkUser[c.id] || c.def;
function hkConflicts() {                    // chord -> [cmd ids] with 2+ owners
  const by = {};
  for (const c of CMDS) for (const ch of hkChords(c)) (by[ch] = by[ch] || []).push(c.id);
  return Object.fromEntries(Object.entries(by).filter(([, v]) => v.length > 1));
}
function hkRebuild() {                      // last-defined wins on conflicts (Obsidian behaviour)
  keymap = {};
  for (const c of CMDS) for (const ch of hkChords(c)) keymap[ch] = c;
}
hkRebuild();
// Obsidian shape <-> chord strings. e.key names round-trip through KEYNAMES.
const KEYNAMES = { arrowleft: "ArrowLeft", arrowright: "ArrowRight", arrowup: "ArrowUp", arrowdown: "ArrowDown",
  pageup: "PageUp", pagedown: "PageDown", tab: "Tab", enter: "Enter", escape: "Escape", backspace: "Backspace",
  delete: "Delete", home: "Home", end: "End", insert: "Insert", " ": "Space" };
// #163: a chord string is "<mods>+<key>" and the KEY may itself be "+" (numpad plus, a hand-edited file):
// split the known modifier prefixes off the front instead of splitting on "+", so "ctrl+shift++" keeps key "+".
function chordSplit(ch) {
  const mods = []; let k = String(ch || "");
  for (let m; (m = /^(ctrl|alt|shift)\+(?=.)/.exec(k)); k = k.slice(m[0].length)) mods.push(m[1]);
  return { mods, k };
}
function chordToFile(ch) {
  const { mods: p, k } = chordSplit(ch);
  const mods = p.map(m => ({ ctrl: "Mod", alt: "Alt", shift: "Shift" }[m])).filter(Boolean);
  return { modifiers: mods, key: k.length === 1 || /^f\d+$/.test(k) ? k.toUpperCase() : KEYNAMES[k] || k };
}
function fileToChord(o) {
  const m = new Set((o.modifiers || []).map(x => x.toLowerCase()));
  const k = (o.key === "Space" ? " " : String(o.key || "")).toLowerCase();
  return ((m.has("mod") || m.has("ctrl")) ? "ctrl+" : "") + (m.has("alt") ? "alt+" : "") + (m.has("shift") ? "shift+" : "") + k;
}
async function hkLoad() {
  const m = await inv("get_hotkeys").catch(() => ({}));
  hkUser = {};
  const known = new Set(CMDS.map(c => c.id));
  for (const [id, arr] of Object.entries(m || {})) if (known.has(id)) hkUser[id] = arr.map(fileToChord);
  hkRebuild();
}
function hkSave() {
  const map = Object.fromEntries(Object.entries(hkUser).map(([id, chs]) => [id, chs.map(chordToFile)]));
  inv("set_hotkeys", { map }).catch(() => {});
  hkRebuild();
}
function hkSet(c, chords) {                 // set + collapse to "default" when equal
  const same = chords.length === c.def.length && chords.every((x, i) => x === c.def[i]);
  if (same) delete hkUser[c.id]; else hkUser[c.id] = chords;
  hkSave();
}
// #163: Space is named ("Ctrl + Space", stock), not printed as a blank one-character key; the key part comes
// from chordSplit, so a "+" key is labelled, not lost to the separator
const chordLabel = ch => { const { mods, k } = chordSplit(ch);
  return mods.map(m => m === "ctrl" ? MODNAME : m === "alt" ? (OS_MAC ? "Option" : "Alt") : "Shift").concat(
    k === " " ? "Space" : k.length === 1 ? k.toUpperCase() : (KEYNAMES[k] || k).replace(/^Arrow/, "").replace(/^./, x => x.toUpperCase())).join(" + "); };
// #163: stock 1.13.7 records a SHIFTED symbol by its physical key: Ctrl+Shift+= (e.key "+" on a US layout) is
// saved as {"modifiers":["Mod","Shift"],"key":"="} and labelled "Ctrl + Shift + =". e.code names that key.
const SHIFT_BASE = { Equal: "=", Minus: "-", BracketLeft: "[", BracketRight: "]", Backslash: "\\", Semicolon: ";",
  Quote: "'", Comma: ",", Period: ".", Slash: "/", Backquote: "`", Digit0: "0", Digit1: "1", Digit2: "2", Digit3: "3",
  Digit4: "4", Digit5: "5", Digit6: "6", Digit7: "7", Digit8: "8", Digit9: "9" };
function chordOf(e) {                       // keydown -> normalised chord (null for bare modifiers)
  if (["Control", "Alt", "Shift", "Meta"].includes(e.key)) return null;
  if (OS_MAC && e.ctrlKey) return null;   // macOS: Ctrl is not Mod; Ctrl+A/E/K stay the text editing keys
  let k = e.key.toLowerCase();
  if (e.code === "Tab") k = "tab";   // X11 shift+tab arrives as ISO_Left_Tab
  if (e.shiftKey && SHIFT_BASE[e.code] && k.length === 1) k = SHIFT_BASE[e.code];   // #163: the physical key, as stock
  // Xvfb/xdotool synthesize every F-key with a spurious Mod1 latch (alt:true
  // on F1..F12, clean on letters) — drop alt for function keys so F2 binds.
  const alt = e.altKey && !/^F\d+$/.test(e.code);
  return (modKey(e) ? "ctrl+" : "") + (alt ? "alt+" : "") + (e.shiftKey ? "shift+" : "") + k;
}
/* palette source: the registry w/ current hotkey hints, PLUS one "Use theme:
   <name>" item per theme this vault actually offers (themeone item 7).
   The theme items are built here, at open time, for the reason the comment in
   CMDS gives: the set is the vault's, not the build's. They are appended after
   the registry so every fixed command keeps the position a user has learned,
   and they carry no hint because they carry no chord.
   There is no Default row (removed, goal anudefault): an empty cssTheme
   paints DEFAULT_THEME, which is listed like any other theme.
   chooseVaultTheme(name) is what the dropdown sends for the same row, which is
   the point: ONE function, and neither route can drift into a second
   definition of what selecting a theme means. */
function cpItems() {
  const themes = vaultThemesScan.listed.map(n => [n, n]);
  return CMDS.filter(c => !c.when || c.when()).map(c => ({ label: c.name, hint: hkChords(c).map(chordLabel).join(", "), run: c.run }))
    .concat(themes.map(([label, name]) => ({
      label: "Use theme: " + label,
      hint: "",
      run: () => chooseVaultTheme(name),
    })));
}
function cmdPalette() {
  modalKind === "cp" ? closeModal() : openModal("cp", cpItems);
}

/* m5 F2 rename: inline prompt over the focused note tab; the disk move and the
   consented link rewrite are renameThenAsk's (R24.3), the same tail the inline
   title uses, then tabs/hist/mru follow the name */
async function applyRename(old, nn) {   // post-rename bookkeeping (F2 / cmdRename, the R34 title rename, and R24.6's drag-move)
  if (PLGNM) try { PLGNM(old, nn); } catch (e) { console.error("[plugin] noteMoved:", e); }   // cv-journeys: before the tree refresh repaints a board
  for (const h of groups()) for (const tb of h.tabs) {
    if (tb.kind) continue;
    if (tb.name === old) { tb.name = nn; if (tb.view) setInlineTitle(tb.view, nn); }   // #20: the rendered title follows the FILE, in every retained view
    if (tb.hist) for (const e of tb.hist) if (e.n === old) e.n = nn;
  }
  const mi = mruList.indexOf(old);
  if (mi >= 0) mruList[mi] = nn;
  /* CVR-A-089: a note MOVED to another folder (same name, new path — the explorer
     drag, "Move file to") takes the canvas file cards that name it along at once,
     with no prompt: a card holds a vault path, and the old one now names nothing.
     A RENAME (new basename) still relinks the cards only on the R34 consent
     (runUpdateLinks0, CV-143). */
  const bn = s => s.split("/").pop();
  if (bn(old) === bn(nn) && window.__osCanvasFiles) {
    /* the board's file model hears only the watcher, and an app move is an own write the watcher
       reports as nothing: without this the relinked card names a path the model has never seen
       and the reopened board paints it missing. LATER: a host rename hook in api-vault (the old
       entry lingers until then). */
    if (PLGNW) try { PLGNW(nn, true); } catch (e) { console.error("[plugin] noteWritten:", e); }
    try { await window.__osCanvasFiles.relink(old, nn, { inv, app: PLG && PLG.app }); }
    catch (err) { say("Canvas file cards not updated — " + String(err && err.message || err)); }
  }
  for (const h of groups()) renderTabs(h);
  await refreshTree();
  /* R9.8: the note's name changed, so the rust side rewrote its entry in
     .obsidian/bookmarks.json (move_note_in). bmCache is a COPY of that file taken
     at the last refresh, and the bookmarks pane paints from the cache — so
     without this line the file is right on disk and the pane still shows the
     old name until the user switches panes (the pane's own `if (p === "bm")
     refreshBm()`). Here, not in the two callers: applyRename is the UI's
     single post-rename choke point, the mirror of move_note_in on the rust
     side, and both the F2 rename and the R34 title rename (a MOVE) reach it.
     Re-read rather than patch the cache locally: disk is the truth, and the
     rewrite rules (index kept, duplicate collapsed) live in one place. */
  await refreshBm();
  updateTitle();
}

/* ux-3 is GONE (#20 / R32.5). It used to rename the note — and rewrite every
   inbound [[link]] vault-wide — whenever a committed edit changed the note's
   first-line body H1. Recon on Obsidian 1.13.7 (inline-title/09, progress.md Q4)
   measured the opposite: typing into a note's first-line `# Rename Me` grew
   the file and the FILENAME NEVER MOVED. Obsidian renames from the
   inline TITLE, and then raises an "Update links" modal (Always update / Just
   once / Do not update) — it never silently rewrites a vault. So a body-H1
   edit that mutates the user's filename and every note that links to it was
   opensidian's own invention, not parity, and it is the riskiest write in the
   app. It is deleted: editing a body H1 now does what Obsidian does — edits text.
   The rename path is F2 / "Rename file" -> cmdRename below (phase `m5` asserts
   it lands on disk); phase `ux` step 2 asserts the negative half (a body-H1
   edit leaves the filename and every inbound link alone, and the bytes land). */
function cmdRename() {
  const g = fg();
  const t = g && g.active >= 0 ? g.tabs[g.active] : null;
  if (!t || t.kind) return;                 // notes only, no graph tabs
  const inp = $("rninput");
  $("rnbox").hidden = false;
  inp.value = t.name;
  inp.focus();
  inp.select();
  updateTitle();
}
$("rninput").onkeydown = async e => {
  if (e.key === "Escape") { $("rnbox").hidden = true; updateTitle(); return; }
  if (e.key !== "Enter") return;
  const g = fg();
  const t = g && g.active >= 0 ? g.tabs[g.active] : null;
  const nn = $("rninput").value.trim();
  $("rnbox").hidden = true;
  if (!t || t.kind || !nn || nn === t.name) { updateTitle(); return; }
  const old = t.name;
  await flushSave(g);                       // old content lands before the move
  // R24.3: the SAME tail as the title road — move, then ask if anything links
  // in. This used to be `rename_note` (move + a silent vault-wide rewrite);
  // a refusal now reaches the notice banner instead of being swallowed, which
  // is R34.12's rule and was always the right one for this road too.
  await renameThenAsk(old, nn);
};

if (CENSUS_ON && document.fonts) document.fonts.addEventListener("loadingdone", () => updateTitle());   // R15.2: republish [fonts:] once a lazy @font-face lands

/* perf (INTEGRATE): compositor FLOOR probe — N no-op 1px repaints driven through
   the SAME act() -> otel.paint() path every interaction uses, so each op can be
   reported as a multiple of what one frame costs on this host (Xvfb/llvmpipe is
   ~an order slower than a GPU). A 1.2x-floor op is the framebuffer; a 3x-floor
   op is our code. Bench-only: Ctrl+Alt+Shift+F, no menu/palette entry. */
async function floorProbe(n = 30) {
  let px = $("floorpx");
  if (!px) { px = document.createElement("div"); px.id = "floorpx"; document.body.appendChild(px); }
  // INTEGRATE: three floors, cheapest damage first. compositor_floor = 1px;
  // compositor_floor_full = every painted pixel of the content tree re-rastered;
  // compositor_floor_relayout = both note columns reflow + that raster, i.e. what a
  // pane split costs the compositor before any of our code is blamed for it. `rows`
  // records how much live-preview DOM was on screen while the floor was measured.
  for (const [name, cls, k] of [["compositor_floor", "floorprobe", n],
                                ["compositor_floor_full", "floorfull", 20],
                                ["compositor_floor_relayout", "floorrelayout", 20]]) {
    for (let i = 0; i < k; i++) {
      const rows = document.querySelectorAll(".lprow").length;
      await act(name, { i, rows }, () => { document.body.classList.toggle(cls); });
      await new Promise(r => setTimeout(r, 30));   // act() resolves before paint lands; let the span close
    }
    document.body.classList.remove(cls);
  }
  // INTEGRATE floor #4: compositor_floor_build. The three probes above all re-damage
  // DOM that is ALREADY laid out, so they price a re-paint, not a first paint — and the
  // bench says every op over the ceiling (pane_split, tab_drop, note_open) is one that
  // BUILDS a note column from nothing. This probe prices exactly that and nothing else:
  // clone the live note's rows (cloneNode = no markdown parse, no invoke, no our-code),
  // append them as a second .lp column inside #main, and measure to paint. What is left
  // is the engine's style+layout+raster of N fresh subtrees, i.e. the real floor a pane
  // split cannot go below while it shows the same note twice.
  const srcLp = document.querySelector(".lp");
  if (srcLp) {
    for (let i = 0; i < 20; i++) {
      const rows = srcLp.querySelectorAll(".lprow").length;
      const col = document.createElement("div");
      col.className = srcLp.className;
      col.style.cssText = "flex:1 1 0; min-width:0";
      for (const r of srcLp.children) col.appendChild(r.cloneNode(true));
      await act("compositor_floor_build", { i, rows }, () => { $("main").appendChild(col); });
      await new Promise(r => setTimeout(r, 30));
      col.remove();
      await new Promise(r => setTimeout(r, 30));   // let the removal paint before the next sample
    }
  }
}
document.addEventListener("keydown", e => {
  if (e.ctrlKey && e.altKey && e.shiftKey && (e.key === "F" || e.key === "f")) { e.preventDefault(); floorProbe(); return; }
  if (FR && FR.isOpen()) { if (e.key === "Escape") { e.preventDefault(); FR.close(); } return; }   // goal fh098: the File recovery modal (also above Settings) owns the keyboard
  if (settingsOpen) return hkKey(e);       // R14: settings modal owns the keyboard (chord capture)
  if (ulPending) return;                   // R34.6: the Update links prompt owns the keyboard — its own handler answers it
  if (delPending) return;                  // R24.7: so does the delete confirmation (Escape there = Cancel)
  if (bmEdit) return;                      // R4X.7: and the Edit bookmark modal (its own handler: Escape = Cancel, Enter = Save)
  if (bmAdd) return;                       // bmactive: and its Add mode (Escape = Cancel, Enter = Save, typing = the Title input)
  if (wsmOpen) { if (e.key === "Escape") { e.preventDefault(); wsmClose(); } return; }   // #94: the workspace manager owns the keyboard (its box handler: Escape closes, Enter saves)
  if (titleEditing()) return;              // R34.1: so does the title box (a filename contains chords)
  if (e.key === "Escape") {
    if (menuEl) { closeMenu(); return; }   // bmmenu: Obsidian closes an open context menu on Escape (recon 15-escape.png); the guards above keep settings' own Escape (R14) first
    if (modalKind) { closeModal(); return; }
    if (!$("rnbox").hidden) { $("rnbox").hidden = true; updateTitle(); return; }
    /* R26.14 FROM THE NOTE. The bar's own two inputs close it in their own
       handlers (and put the caret on the match). But focus does not stay in the
       bar: undo, a click in the text, and replace-all itself all hand the
       keyboard back to the editor, and Escape is still the key that closes the
       find bar there — that is the panel this clones, and a bar that can only be
       dismissed by first clicking back into it is a trap.
       The caret is NOT moved on this path (fClose's atMatch=false): the user is
       already somewhere in the text, and dragging them back to a match they have
       since left would be a jump, not navigation. */
    {
      const gf = fg();
      if (gf && gf.find && gf.find.open) { fClose(gf, false); return; }
    }
    closeMenu();
    if (vaultPath && !$("picker").hidden) $("picker").hidden = true;
    if (!$("fnew").hidden) $("fnew").hidden = true;
    if (!$("anew").hidden) closeAttach();       // R31.7
    return;
  }
  const combo = chordOf(e);
  const c = combo && keymap[combo];
  if (modalKind && c && c.id !== "switcher:open" && c.id !== "command-palette:open") return;  // modal traps the keymap
  if (!$("rnbox").hidden) return;    // rename prompt traps the keymap too
  if (!$("anew").hidden) return;     // R31.7: so does the attachment prompt — a path contains characters that are chords
  if (c) { e.preventDefault(); c.run(); }
});

$("stab-files").onclick = () => setPane("files");
$("collapsebtn").onclick = cmdToggleSide;
$("stab-search").onclick = () => setPane("search");
$("stab-bm").onclick = () => setPane("bm");
$("sinput").oninput = () => {              // debounce 60ms (was 150: sized for the disk-walking search; the index answers in ~1ms, the DOM for ~400 hits in a few ms)
  if (searchT0 < 0) searchT0 = perf.now();  // perf: first keystroke of this query
  otel.cancel(searchSp);                    // R18: a keystroke before the last one painted supersedes it
  searchSp = otel.begin("search_type", { q_len: $("sinput").value.length, notes: notesCache.length });
  clearTimeout(searchT); searchT = setTimeout(runSearch, 60);
};
$("sclear").onclick = () => {
  $("sinput").value = ""; clearTimeout(searchT); runSearch(); $("sinput").focus();
};
$("newbtn").onclick = cmdNewNote;
$("fecabtn").onclick = () => feCollapseAll();   // collapseall R3/R4: explorer header, 5th slot
$("bmcabtn").onclick = () => bmCollapseAll();   // collapseall R3/R4: bookmarks header, 3rd of 4
$("bmaddbtn").onclick = () => openBmAdd(null);  // bmcollbtn: header icon 1 = "Bookmark the active tab...", top level preselected (bmactive modal)
$("bmgrpbtn").onclick = () => bmGroupNew(null); // bmcollbtn: header icon 2 = "New group" at the end of the top level, as the pane-background menu
$("bmfltbtn").onclick = () => say("Show search filter: not available yet — the bookmarks pane has no filter");   // bmcollbtn: header icon 4, visible for stock order, stated not silent
$("newfolderbtn").onclick = () => {
  const box = $("fnew");
  box.hidden = !box.hidden;
  if (!box.hidden) { $("fname").value = ""; $("fname").focus(); }
};
$("fname").onkeydown = async e => {
  if (e.key !== "Enter") return;
  const name = $("fname").value.trim();
  if (!name) return;
  try { await inv("create_dir", { name }); }
  catch (err) { return; }
  $("fnew").hidden = true;
  await refreshTree();
};
// R31.7: Enter attaches the typed path through attachDrop (the drop's own entry
// point — no second copy of the rules down here), Escape just closes.
$("apath").onkeydown = async e => {
  if (e.key === "Escape") return closeAttach();
  if (e.key !== "Enter") return;
  const p = $("apath").value.trim();
  closeAttach();
  if (p) await attachDrop({ path: p });   // #280: a typed path is no drop: attach_typed asks natively
};

/* ---------- graph controls card (goals graphparity + graphctx; harness docs/recon-graphpanel,
   docs/recon-graphctx, docs/graphctx-requirements.md) ----------
   ONE `.graph-controls` card per graph leaf, global AND local (GC1) — the old local-graph
   gear + popover (.lggear/.lgpop) is gone, it was the second menu the operator saw on a
   global graph opened in a pane that had shown a local graph. Stock shell: open by default,
   x closes it to a gear, reset + close float in the FIRST section's header row, four
   collapsible sections in stock order Filters, Groups, Display, Forces (GC2), each collapse
   state stored (GC3). The card is bound to a SCOPE:
     global: <vault>/.obsidian/graph.json via the backend (set_graph_settings merges, foreign
             keys survive) — gfCfg, debounced gfSave;
     local:  the localgraph tab's options (t.opts, written to workspace.json by wsLgOpts),
             graph.json untouched (R§5) — depth/inc/out stay canonical on t.depth/t.inc/t.out.
   Every slider applies on `input` (stock applies while the thumb is held), reheats, saves. */
const GF_ROWS = [   // [F key, settings key, label, min, max, step, default, readout decimals]
  ["center", "centerStrength", "Center force", 0, 1, "any", 0.518713248970312, 2],
  ["repel", "repelStrength", "Repel force", 0, 20, "any", 10, 2],
  ["link", "linkStrength", "Link force", 0, 1, "any", 1, 2],
  ["dist", "linkDistance", "Link distance", 30, 500, 1, 250, 0],
];
const GC_SECS = [   // [section key, class, header, collapse key] in stock order (R§1, R§5)
  ["filter", "mod-filter", "Filters", "collapse-filter"],
  ["groups", "mod-color-groups", "Groups", "collapse-color-groups"],
  ["display", "mod-display", "Display", "collapse-display"],
  ["forces", "mod-forces", "Forces", "collapse-forces"],
];
const GC_LTOG = [   // local-only Filters toggles: [tab field, options key, label] (R§5.1, R§5.3, R§5.4)
  ["inc", "localBacklinks", "Incoming links"],
  ["out", "localForelinks", "Outgoing links"],
  ["inter", "localInterlinks", "Neighbor links"],   // GC15: default off = only links that cross BFS layers
];
const GC_FTOG = [   // Filters toggles both graphs share: [settings key, label, default, class] (R§2.2-2.5, R§5.1); Orphans is global only (GC12)
  ["showTags", "Tags", false, ""],
  ["showAttachments", "Attachments", false, ""],
  ["hideUnresolved", "Existing files only", false, ""],
  ["showOrphans", "Orphans", true, "gc-global"],
];
const GC_DROWS = [  // Display sliders (R§4.2-4.4): [d key, settings key, label, min, max, step, default, readout decimals]
  ["fade", "textFadeMultiplier", "Text fade threshold", -3, 3, 0.1, 0, 2],
  ["size", "nodeSizeMultiplier", "Node size", 0.1, 5, "any", 1, 2],
  ["line", "lineSizeMultiplier", "Link thickness", 0.1, 5, "any", 1, 2],
];
const GC_DDEF = { arrow: false, fade: 0, size: 1, line: 1 };   // Display defaults (R§4.6): what an unbound graph draws with
function gcParse(o) {              // settings object (graph.json / local options) -> card state, clamped, stock defaults
  const st = { close: o.close === true, cs: {}, v: {}, f: { search: typeof o.search === "string" ? o.search : "" } };
  st.scale = typeof o.scale === "number" && isFinite(o.scale) && o.scale > 0 ? o.scale : 1;   // ggkeep: the zoom a fresh graph view opens at (stock writes it on every zoom)
  for (const [k, , def] of GC_FTOG) st.f[k] = typeof o[k] === "boolean" ? o[k] : def;
  // colorGroups (R§3.3): kept as stored, rows in order; a malformed row is dropped
  st.groups = Array.isArray(o.colorGroups) ? o.colorGroups.filter(r => r && typeof r === "object")
    .map(r => ({ query: typeof r.query === "string" ? r.query : "", rgb: r.color && Number.isInteger(r.color.rgb) ? r.color.rgb & 0xffffff : 0 })) : [];
  st.d = { arrow: o.showArrow === true };   // Display (GC22-GC25)
  for (const [k, jk, , lo, hi, , def] of GC_DROWS) { const x = o[jk]; st.d[k] = typeof x === "number" && isFinite(x) ? Math.min(hi, Math.max(lo, x)) : def; }
  for (const [k, , , ck] of GC_SECS) st.cs[k] = o[ck] !== false;   // every section collapsed by default (R§5 L0)
  for (const [k, jk, , lo, hi, , def] of GF_ROWS) {
    const x = o[jk];
    st.v[k] = typeof x === "number" && isFinite(x) ? Math.min(hi, Math.max(lo, x)) : def;
  }
  return st;
}
// gfCfg = the vault's graph.json as last read/written, keyed by vault so a switch rereads it
let gfCfg = null, gfSaveT = null, gfPatch = {};
let gfLoading = null;              // one read in flight: the card scope and the fetch must share ONE state object
async function gfLoad() {
  if (gfCfg && gfCfg.vault === vaultPath) return gfCfg;
  const v = vaultPath;
  if (gfLoading && gfLoading.v === v) return gfLoading.p;
  const p = (async () => {
    let o = {};
    try { o = (await inv("graph_settings")) || {}; } catch (_) {}
    // ggpanel: the panel keys graph.json does not hold yet — stock writes close + the four collapse-* the
    // first time a graph view opens (recon goal/ggpanel G1), so a fresh vault's file states the panel layout
    if (v === vaultPath && !(gfCfg && gfCfg.vault === v))
      gfCfg = Object.assign({ vault: v, gcMiss: ["close", ...GC_SECS.map(r => r[3])].filter(k => typeof o[k] !== "boolean") }, gcParse(o));
    return gfCfg && gfCfg.vault === v ? gfCfg : Object.assign({ vault: v }, gcParse(o));
  })();
  gfLoading = { v, p };
  try { return await p; } finally { if (gfLoading && gfLoading.p === p) gfLoading = null; }
}
function gfSave(patch) {           // coalesced 120 ms: the file holds the value once the drag ends
  Object.assign(gfPatch, patch);
  clearTimeout(gfSaveT);
  const v = vaultPath;
  gfSaveT = setTimeout(() => {
    const p = gfPatch; gfPatch = {};
    if (v !== vaultPath) return;   // switched under us: the backend would refuse it anyway
    inv("set_graph_settings", { vault: v, patch: p }).catch(err => say("Graph settings: " + String(err && err.message || err)));
  }, 120);
}
// scopes: what a card edits. gg -> graph.json; lg -> the tab's own options (workspace.json)
async function gcScopeGg(t) {     // t = the gg tab the card edits (issue #118: its bookmark write-back)
  const st = await gfLoad();
  if (st.gcMiss && st.gcMiss.length) {   // ggpanel: state the panel layout in graph.json on the first open (stock G1)
    const patch = {};
    for (const k of st.gcMiss) patch[k] = k === "close" ? st.close : st.cs[GC_SECS.find(r => r[3] === k)[0]];
    st.gcMiss = []; gfSave(patch);
  }
  return { kind: "gg", st, save: patch => { gfSave(patch); bmWb(t, patch); } };
}
function gcScopeLg(t) {
  if (!t.gc) t.gc = gcParse(t.opts && typeof t.opts === "object" ? t.opts : {});
  return { kind: "lg", t, st: t.gc, save: patch => {   // the layout write is armed by updateTitle -> wsTouch
    t.opts = Object.assign({}, t.opts && typeof t.opts === "object" ? t.opts : {}, patch);
    bmWb(t, patch);                // issue #118: a bookmark-opened local graph writes back too
  } };
}
/* graph_view options (src-tauri graphq::ViewOpts) for a card state, or null when Filters and
   Groups are all at their defaults — then the plain cached graph / graph_local answer, so an
   untouched graph keeps its exact old fetch (and perf). Local: Neighbor links (t.inter, GC15)
   rides along either way — graph_view interlinks / graph_local interlinks. */
function gcOpts(st, t, force) {
  const f = st.f, gq = st.groups.map(r => r.query);
  const plain = !force && !f.search.trim() && GC_FTOG.every(([k, , def]) => (t && k === "showOrphans") || f[k] === def) && !gq.some(q => q.trim());
  if (plain) return null;
  const o = { search: f.search, showTags: f.showTags, showAttachments: f.showAttachments, hideUnresolved: f.hideUnresolved, groups: gq };
  if (t) Object.assign(o, { center: t.center, depth: t.depth, inc: t.inc, out: t.out, interlinks: !!t.inter });
  else o.showOrphans = f.showOrphans;
  return o;
}
/* the plain graph / graph_local answer draws an embedded attachment (![[pic.png]]) as an
   unresolved node; with Attachments off stock hides it (R§2.3, R§5.5) — graph_view knows the
   vault's attachment files, so an unresolved name with an extension re-asks it with the
   default options. Notes-only vaults keep the plain fetch. */
const gcEmbedGhost = g => !!g && Array.isArray(g.nodes) && g.nodes.some(n => !n.resolved && n.name.includes("."));
async function gcFetchGg() {
  const st = await gfLoad(), o = gcOpts(st);
  if (o) return inv("graph_view", { opts: o });
  const g = await inv("graph");
  return gcEmbedGhost(g) ? inv("graph_view", { opts: gcOpts(st, undefined, true) }) : g;
}
function gcFetchLg(t, center) {
  const st = gcScopeLg(t).st, tc = Object.assign({}, t, { center }), o = gcOpts(st, tc);
  if (o) return inv("graph_view", { opts: o });
  return inv("graph_local", { center, depth: t.depth, inc: t.inc, out: t.out, interlinks: !!t.inter })
    .then(g => gcEmbedGhost(g) ? inv("graph_view", { opts: gcOpts(st, tc, true) }) : g);
}

const gfFmt = (r, x) => r[7] ? x.toFixed(r[7]) : String(Math.round(x));
const GF_ICON = { reset: svgIcon("lucide-rotate-ccw"), close: svgIcon("lucide-x"), gear: svgIcon("lucide-settings"), chev: svgIcon("right-triangle") };
const gcSlider = (k, label, lo, hi, step, cls) => '<div class="setting-item mod-slider' + (cls ? " " + cls : "") + '" data-k="' + k + '"><div class="setting-item-name">' + label + '</div>' +
  '<div class="gf-ctl"><span class="slider-value"></span><input class="slider" type="range" min="' + lo + '" max="' + hi + '" step="' + step + '"></div></div>';
const gcToggle = (k, label, cls) => '<div class="setting-item mod-toggle' + (cls ? " " + cls : "") + '" data-k="' + k + '"><div class="setting-item-name">' + label + '</div>' +
  '<div class="checkbox-container" role="switch" tabindex="0"></div></div>';
function gfPanel(g) {              // built once per group, lives in .content beside the canvas; gcBind points it at a scope
  if (g.gfp) return g.gfp;
  const p = document.createElement("div");
  p.className = "graph-controls"; p.hidden = true;
  const body = {
    filter: '<div class="setting-item mod-search-setting" data-k="search"><input type="search" placeholder="Search files..." spellcheck="false"></div>' +
            gcSlider("depth", "Depth", 1, 5, 1, "mod-local-jumps gc-local") +
            GC_LTOG.map(r => gcToggle(r[0], r[2], "gc-local")).join("") +
            GC_FTOG.map(r => gcToggle(r[0], r[1], r[3])).join(""),
    groups: '<div class="gc-groups"></div><div class="graph-color-button-container"><button class="mod-cta gc-newgroup">New group</button></div>',
    display: gcToggle("showArrow", "Arrows") + GC_DROWS.map(r => gcSlider(r[0], r[2], r[3], r[4], r[5])).join("") +
             '<div class="setting-item gc-animate"><div class="setting-item-control"><button class="gc-animate-btn">Animate</button></div></div>',
    forces: GF_ROWS.map(r => gcSlider(r[0], r[2], r[3], r[4], r[5])).join(""),
  };
  p.innerHTML =
    '<div class="gf-btns"><button class="gf-btn mod-reset" aria-label="Restore default settings" title="Restore default settings">' + GF_ICON.reset + '</button>' +
    '<button class="gf-btn mod-close" aria-label="Close" title="Close">' + GF_ICON.close + '</button></div>' +
    '<button class="gf-btn mod-open" aria-label="Open graph settings" title="Open graph settings">' + GF_ICON.gear + '</button>' +
    GC_SECS.map(([k, cls, h]) => '<div class="tree-item graph-control-section ' + cls + '" data-s="' + k + '"><div class="gf-head"><span class="collapse-icon">' + GF_ICON.chev + '</span>' +
      '<header class="graph-control-section-header">' + h + '</header></div><div class="gf-body">' + body[k] + '</div></div>').join("");
  p.onmousedown = e => e.stopPropagation();
  p.onwheel = e => e.stopPropagation();
  const q = s => p.querySelector(s), sc = () => g.gcScope;
  const refresh = async () => {   // Filters edits: ONE refresh in flight; edits meanwhile rerun it once with the latest state (no stale out-of-order set)
    if (g.gcBusy) { g.gcDirty = true; return; }
    g.gcBusy = true;
    try { do { g.gcDirty = false; if (g.graphRefresh) await g.graphRefresh(); } while (g.gcDirty); }
    finally { g.gcBusy = false; }
    updateTitle();
  };
  q(".mod-close").onclick = () => { const s = sc(); if (!s) return; s.st.close = true; gfShow(g); s.save({ close: true }); updateTitle(); };
  q(".mod-open").onclick = () => { const s = sc(); if (!s) return; s.st.close = false; gfShow(g); gfSync(g); s.save({ close: false }); updateTitle(); };
  for (const [k, , , ck] of GC_SECS)
    q('[data-s="' + k + '"] .gf-head').onclick = () => {
      const s = sc(); if (!s) return;
      s.st.cs[k] = !s.st.cs[k]; gfShow(g); gfSync(g); s.save({ [ck]: s.st.cs[k] }); updateTitle();
    };
  q(".mod-reset").onclick = async () => {   // global: Forces values only so far (recon "Reset"); local: every local option it holds (R§5.10)
    const s = sc(); if (!s) return;
    const patch = {};
    for (const r of GF_ROWS) { s.st.v[r[0]] = r[6]; patch[r[1]] = r[6]; }
    if (g.gfApply) g.gfApply(s.st.v);
    for (const [k, , def] of GC_FTOG) if (s.kind === "gg" || k !== "showOrphans") { s.st.f[k] = def; patch[k] = def; }
    if (s.kind === "lg") { s.st.f.search = ""; patch.search = ""; }
    s.st.groups = []; patch.colorGroups = [];   // R§3.9: reset removes every colour group
    s.st.d = Object.assign({}, GC_DDEF); patch.showArrow = false;   // R§4.6 (D9): arrows off, fade 0, node 1, link 1
    for (const r of GC_DROWS) patch[r[1]] = r[6];
    if (s.kind === "lg") {
      s.t.depth = 1; s.t.inc = true; s.t.out = true; s.t.inter = false;
      Object.assign(patch, { localJumps: 1, localBacklinks: true, localForelinks: true, localInterlinks: false });
    }
    s.save(patch); gfSync(g); if (g.graphRedraw) g.graphRedraw(); updateTitle();
    if (g.graphRefresh) { await g.graphRefresh(); updateTitle(); }
  };
  for (const r of GF_ROWS) {
    const row = p.querySelector('[data-k="' + r[0] + '"]'), inp = row.querySelector("input");
    inp.oninput = () => {
      const s = sc(); if (!s) return;
      const x = Math.min(r[4], Math.max(r[3], +inp.value));
      s.st.v[r[0]] = x;
      if (g.gfApply) g.gfApply({ [r[0]]: x });
      row.querySelector(".slider-value").textContent = gfFmt(r, x);
      s.save({ [r[1]]: x });
      updateTitle();               // census [gff:]/[gfs:] follow the thumb while it is held
    };
  }
  for (const r of GC_DROWS) {      // Display sliders (GC23-GC25, GC27): repaint live, no reheat, persisted at once
    const row = q('[data-k="' + r[0] + '"]'), inp = row.querySelector("input");
    inp.oninput = () => {
      const s = sc(); if (!s) return;
      const x = Math.min(r[4], Math.max(r[3], +inp.value));
      s.st.d[r[0]] = x;
      row.querySelector(".slider-value").textContent = gfFmt(r, x);
      s.save({ [r[1]]: x });
      if (g.graphRedraw) g.graphRedraw();
      updateTitle();
    };
  }
  { // Arrows (GC22)
    const box = q('[data-k="showArrow"] .checkbox-container');
    const flip = () => {
      const s = sc(); if (!s) return;
      s.st.d.arrow = !s.st.d.arrow; box.classList.toggle("is-enabled", s.st.d.arrow);
      s.save({ showArrow: s.st.d.arrow });
      if (g.graphRedraw) g.graphRedraw();
      updateTitle();
    };
    box.onclick = flip;
    box.onkeydown = e => { if (e.key === " " || e.key === "Enter") { e.preventDefault(); flip(); } };
  }
  q(".gc-animate-btn").onclick = () => { if (g.graphAnimate) g.graphAnimate(); };   // GC26: timelapse, not persisted
  { // local Depth (R§5.1/5.2): integer 1..5, re-filters the neighbourhood live
    const row = q('[data-k="depth"]'), inp = row.querySelector("input");
    inp.oninput = async () => {
      const s = sc(); if (!s || s.kind !== "lg") return;
      const d = Math.min(5, Math.max(1, Math.round(+inp.value)));
      row.querySelector(".slider-value").textContent = String(d);
      if (d === s.t.depth) return;
      s.t.depth = d; s.save({ localJumps: d }); updateTitle();
      if (g.graphRefresh) await g.graphRefresh();
      updateTitle();               // republish [lg:center@depth]
    };
  }
  for (const [f, ok] of GC_LTOG) {   // Incoming / Outgoing links (R§5.3)
    const box = q('[data-k="' + f + '"] .checkbox-container');
    const flip = async () => {
      const s = sc(); if (!s || s.kind !== "lg") return;
      s.t[f] = !s.t[f]; box.classList.toggle("is-enabled", s.t[f]);
      s.save({ [ok]: s.t[f] }); updateTitle();
      if (g.graphRefresh) await g.graphRefresh();
      updateTitle();
    };
    box.onclick = flip;
    box.onkeydown = e => { if (e.key === " " || e.key === "Enter") { e.preventDefault(); flip(); } };
  }
  { // Search (GC4): filters on every input, persisted at once (R§2.1)
    const inp = q('[data-k="search"] input');
    inp.oninput = async () => {
      const s = sc(); if (!s) return;
      if (s.st.f.search === inp.value) return;
      s.st.f.search = inp.value; s.save({ search: inp.value }); updateTitle();
      await refresh();
    };
    // typing here is not a hotkey; app chords (ctrl+w, ctrl+g ...) still reach the app, text-edit chords stay in the box
    inp.onkeydown = e => { if (!(e.ctrlKey || e.metaKey) || /^[acvxyz]$/i.test(e.key)) e.stopPropagation(); };
  }
  for (const [k] of GC_FTOG) {     // Tags / Attachments / Existing files only / Orphans (GC8-GC11)
    const box = q('[data-k="' + k + '"] .checkbox-container');
    const flip = async () => {
      const s = sc(); if (!s || (k === "showOrphans" && s.kind === "lg")) return;
      s.st.f[k] = !s.st.f[k]; box.classList.toggle("is-enabled", s.st.f[k]);
      s.save({ [k]: s.st.f[k] }); updateTitle();
      await refresh();
    };
    box.onclick = flip;
    box.onkeydown = e => { if (e.key === " " || e.key === "Enter") { e.preventDefault(); flip(); } };
  }
  { // Groups (GC17-GC21, R§3): rows rendered by gcGroupsRender; events delegated so a re-render keeps them
    const box = q(".gc-groups");
    const save = s => s.save({ colorGroups: s.st.groups.map(r => ({ query: r.query, color: { a: 1, rgb: r.rgb } })) });
    const rowI = e => { const row = e.target.closest(".graph-color-group"); return row ? +row.dataset.i : -1; };
    q(".gc-newgroup").onclick = () => {   // R§3.2: colour of group i = hue 40°·i, saturation 60%, lightness 60%
      const s = sc(); if (!s) return;
      s.st.groups.push({ query: "", rgb: gcHslRgb(40 * s.st.groups.length, 0.6, 0.6) });
      save(s); gcGroupsRender(g); updateTitle();   // an empty query colours nothing (R§3.6): no refetch
      const ins = box.querySelectorAll('input[type="text"]'); if (ins.length) ins[ins.length - 1].focus();
    };
    box.addEventListener("input", async e => {
      const s = sc(), i = rowI(e); if (!s || i < 0 || !s.st.groups[i]) return;
      if (e.target.type === "text") {      // query: the matched set changes -> refetch (graph_view computes col[])
        s.st.groups[i].query = e.target.value; save(s); updateTitle();
        await refresh();
      } else if (e.target.type === "color") {   // colour: same matched set, repaint only
        s.st.groups[i].rgb = parseInt(e.target.value.slice(1), 16) & 0xffffff; save(s);
        if (g.graphRedraw) g.graphRedraw();
        updateTitle();
      }
    });
    box.addEventListener("keydown", e => { if (e.target.type === "text" && (!(e.ctrlKey || e.metaKey) || /^[acvxyz]$/i.test(e.key))) e.stopPropagation(); });
    box.addEventListener("click", async e => {
      if (gcDragEat) { gcDragEat = false; if (e.target.type === "color") { e.preventDefault(); return; } }
      if (!e.target.closest(".gc-del")) return;
      const s = sc(), i = rowI(e); if (!s || i < 0) return;
      s.st.groups.splice(i, 1); save(s); gcGroupsRender(g); updateTitle();   // R§3.7: gone at once, next match shows
      await refresh();
    });
    // R§3.8 reorder: drag a row's swatch; a press that moves > 4 px is a drag (no picker), else the picker opens
    box.addEventListener("mousedown", e => {
      if (e.button !== 0 || e.target.type !== "color") return;
      const s = sc(), i = rowI(e); if (!s || i < 0) return;
      e.preventDefault();               // no native drag session (it ate the mouseup: the row stayed dragged); the click still opens the picker
      const y0 = e.clientY, row = e.target.closest(".graph-color-group");
      let drag = false;
      const mv = ev => { if (!drag && Math.abs(ev.clientY - y0) > 4) { drag = true; row.classList.add("gc-drag"); } };
      const up = async ev => {
        document.removeEventListener("mousemove", mv, true); document.removeEventListener("mouseup", up, true);
        row.classList.remove("gc-drag");
        if (!drag) return;
        gcDragEat = true; setTimeout(() => { gcDragEat = false; }, 300);
        const rows = [...box.querySelectorAll(".graph-color-group")];
        let to = 0;   // the new slot = how many OTHER rows sit above the release point
        for (const r of rows) { if (r === row) continue; const b = r.getBoundingClientRect(); if (ev.clientY > b.top + b.height / 2) to++; }
        if (to === i) return;
        const [m] = s.st.groups.splice(i, 1); s.st.groups.splice(to, 0, m);
        save(s); gcGroupsRender(g); updateTitle();
        await refresh();                 // precedence follows the order (R§3.5)
      };
      document.addEventListener("mousemove", mv, true); document.addEventListener("mouseup", up, true);
    });
    box.addEventListener("dragstart", e => e.preventDefault());
  }
  g.content.appendChild(p);
  return (g.gfp = p);
}
let gcDragEat = false;             // the click that ends a swatch drag must not open the colour picker
function gcHslRgb(h, s, l) {       // hsl -> 24-bit int (stock's default group colours, R§3.2)
  const k = n => (n + h / 30) % 12, a = s * Math.min(l, 1 - l);
  const f = n => Math.round(255 * (l - a * Math.max(-1, Math.min(k(n) - 3, 9 - k(n), 1))));
  return (f(0) << 16) | (f(8) << 8) | f(4);
}
const gcHex = rgb => "#" + (rgb & 0xffffff).toString(16).padStart(6, "0");
function gcNodeCol(GS, p) {     // a file node (note / attachment) in a colour group -> its fill (a CSS colour string, keyed into the graph RGB map by draw)
  if (!GS || p.col < 0 || !(p.kind === 0 || p.kind === 3) || !GS[p.col]) return null;
  return gcHex(GS[p.col].rgb);
}
function gcGroupsRender(g) {       // rows <- scope; a row whose query box has focus keeps it (typing is not interrupted)
  const p = g.gfp, s = g.gcScope; if (!p || !s) return;
  const box = p.querySelector(".gc-groups"), G = s.st.groups;
  const rows = box.querySelectorAll(".graph-color-group");
  const same = rows.length === G.length && G.every((r, i) => rows[i].querySelector('input[type="text"]').value === r.query &&
    rows[i].querySelector('input[type="color"]').value === gcHex(r.rgb));
  if (same) return;
  box.innerHTML = G.map((r, i) => '<div class="graph-color-group" data-i="' + i + '"><input type="text" placeholder="Enter query..." spellcheck="false">' +
    '<input type="color" aria-label="Click to change color&#10;Drag to reorder groups"><div class="clickable-icon gc-del" aria-label="Delete group" title="Delete group">' + GF_ICON.close + '</div></div>').join("");
  box.querySelectorAll(".graph-color-group").forEach((row, i) => {
    row.querySelector('input[type="text"]').value = G[i].query;
    row.querySelector('input[type="color"]').value = gcHex(G[i].rgb);
  });
}
function gcBind(g, scope) {        // point the group's ONE card at a scope and show it
  const p = gfPanel(g);
  g.gcScope = scope;
  p.classList.toggle("is-local", scope.kind === "lg");
  p.hidden = false; gfShow(g); gfSync(g);
}
function gcUnbind(g) { g.gcScope = null; if (g.gfp) g.gfp.hidden = true; }
function gfShow(g) {
  const p = g.gfp, s = g.gcScope; if (!p || !s) return;
  p.classList.toggle("is-close", s.st.close);
  for (const [k] of GC_SECS) p.querySelector('[data-s="' + k + '"]').classList.toggle("is-collapsed", s.st.cs[k]);
}
function gfSync(g) {               // controls + readouts <- the live sim's F (a probe hotkey moves F too) and the scope
  const p = g.gfp, s = g.gcScope; if (!p || p.hidden || !s) return;
  const F = g.gfF ? g.gfF() : s.st.v;
  for (const r of GF_ROWS) {
    const row = p.querySelector('[data-k="' + r[0] + '"]');
    row.querySelector("input").value = String(F[r[0]]);
    row.querySelector(".slider-value").textContent = gfFmt(r, F[r[0]]);
  }
  { const inp = p.querySelector('[data-k="search"] input'); if (document.activeElement !== inp) inp.value = s.st.f.search; }
  gcGroupsRender(g);
  for (const r of GC_DROWS) {
    const row = p.querySelector('[data-k="' + r[0] + '"]');
    row.querySelector("input").value = String(s.st.d[r[0]]);
    row.querySelector(".slider-value").textContent = gfFmt(r, s.st.d[r[0]]);
  }
  p.querySelector('[data-k="showArrow"] .checkbox-container').classList.toggle("is-enabled", !!s.st.d.arrow);
  for (const [k] of GC_FTOG) p.querySelector('[data-k="' + k + '"] .checkbox-container').classList.toggle("is-enabled", !!s.st.f[k]);
  if (s.kind === "lg") {
    const row = p.querySelector('[data-k="depth"]');
    row.querySelector("input").value = String(s.t.depth);
    row.querySelector(".slider-value").textContent = String(s.t.depth);
    for (const [f] of GC_LTOG) p.querySelector('[data-k="' + f + '"] .checkbox-container').classList.toggle("is-enabled", !!s.t[f]);
  }
}
/* census, per card (prefix gf = the focused global graph, lf = a local graph leaf):
   [<p>f:center,repel,link,dist] = the LIVE sim's F; [<p>p:open|close,<forces collapsed 1|0>,x,y,w,h];
   [<p>b:name@x,y|...] centres of the visible controls (reset, close, open, the four section
   heads filter/groups/display/forces, local toggles inc/out); [<p>s:<k>@x0,x1,y,<readout>|...]
   every visible slider's track ends, centre y, the readout shown; [<p>c:f,g,d,F] the four
   section collapse bits; [<p>t:inc=1,out=0] local toggle states. All window px. */
function gfTok(g, pre = "gf") {
  const p = g && g.gfp, s = g && g.gcScope;
  if (!p || p.hidden || !s || !g.gfF) return "";
  const F = g.gfF(), R = e => e.getBoundingClientRect(), c = e => { const b = R(e); return Math.round(b.left + b.width / 2) + "," + Math.round(b.top + b.height / 2); };
  const b = R(p), vis = e => !!e && e.getClientRects().length > 0;
  let t = " [" + pre + "f:" + GF_ROWS.map(r => +F[r[0]].toFixed(4)).join(",") + "] [" + pre + "p:" + (s.st.close ? "close" : "open") + "," + (s.st.cs.forces ? 1 : 0) + "," +
    [b.left, b.top, b.width, b.height].map(Math.round).join(",") + "]";
  t += " [" + pre + "c:" + GC_SECS.map(([k]) => s.st.cs[k] ? 1 : 0).join(",") + "]";
  const bs = [];
  for (const [n, sel] of [["reset", ".mod-reset"], ["close", ".mod-close"], ["open", ".mod-open"],
                          ...GC_SECS.map(([k]) => [k, '[data-s="' + k + '"] .gf-head']),
                          ...GC_LTOG.map(([f]) => [f, '[data-k="' + f + '"] .checkbox-container']),
                          ...GC_FTOG.map(([k]) => [k, '[data-k="' + k + '"] .checkbox-container']), ["search", '[data-k="search"] input'],
                          ["showArrow", '[data-k="showArrow"] .checkbox-container'], ["animate", ".gc-animate-btn"]]) {
    const e = p.querySelector(sel); if (vis(e)) bs.push(n + "@" + c(e));
  }
  p.querySelectorAll(".graph-color-group").forEach((row, i) => {   // Groups rows: gq<i> query, gc<i> swatch, gx<i> delete
    for (const [n, sel] of [["gq", 'input[type="text"]'], ["gc", 'input[type="color"]'], ["gx", ".gc-del"]]) { const e = row.querySelector(sel); if (vis(e)) bs.push(n + i + "@" + c(e)); }
  });
  { const e = p.querySelector(".gc-newgroup"); if (vis(e)) bs.push("newgroup@" + c(e)); }
  t += " [" + pre + "b:" + bs.join("|") + "]";
  // #28 [gswatch:<w>x<h>,...] ([lswatch:] local) every VISIBLE Groups-row swatch, border box in CSS px (2 dp), row order — a circle has w == h
  { const sw = [...p.querySelectorAll(".graph-color-group input[type=\"color\"]")].filter(vis).map(e => { const b = R(e); return +b.width.toFixed(2) + "x" + +b.height.toFixed(2); });
    if (sw.length) t += " [" + pre[0] + "swatch:" + sw.join(",") + "]"; }
  const ss = [...p.querySelectorAll(".mod-slider")].filter(row => vis(row.querySelector("input"))).map(row => {
    const r = R(row.querySelector("input"));
    return row.dataset.k + "@" + Math.round(r.left) + "," + Math.round(r.right) + "," + Math.round(r.top + r.height / 2) + "," + row.querySelector(".slider-value").textContent;
  });
  if (ss.length) t += " [" + pre + "s:" + ss.join("|") + "]";
  // graphctx Filters state [<p>q:search=<query>,showTags=0,...] (query with []|, stripped; #164: the "]" inside the class must be escaped)
  t += " [" + pre + "q:search=" + s.st.f.search.replace(/[[\]|,]/g, "") + "," + GC_FTOG.map(([k]) => k + "=" + (s.st.f[k] ? 1 : 0)).join(",") + "]";
  // graphctx Groups [<p>g:<i>=<query>#rrggbb|...] in row order (query with []|,# stripped), empty = no group
  t += " [" + pre + "g:" + s.st.groups.map((r, i) => i + "=" + r.query.replace(/[[\]|,#]/g, "") + gcHex(r.rgb)).join("|") + "]";
  // graphctx Display [<p>d:arrow=0,fade=0.00,size=1.00,line=1.00,anim=<drawn>/<n>,lab=<1 labels drawn|0>] — the stored values, what the
  // last frame drew (anim: nodes revealed by the timelapse, n/n when none runs) and whether that frame drew labels
  { const a = g.graphAnimState ? g.graphAnimState() : null;
    t += " [" + pre + "d:arrow=" + (s.st.d.arrow ? 1 : 0) + "," + GC_DROWS.map(r => r[0] + "=" + s.st.d[r[0]].toFixed(2)).join(",") +
      (a ? ",anim=" + a.shown + "/" + a.n + ",lab=" + (a.lab ? 1 : 0) : "") + "]"; }
  if (s.kind === "lg") t += " [" + pre + "t:" + GC_LTOG.map(([f]) => f + "=" + (s.t[f] ? 1 : 0)).join(",") + "]";
  return t;
}
/* GC1 census: [gcn:<kind>@<group id>=<n>|...] for every group showing a graph, n = the
   settings surfaces VISIBLE in that leaf: graph-controls cards + any legacy gear/popover. */
/* graphctx GC4-GC11 census: [gfn:<kind>@<group id>=<n>:<name>^<node kind>,...|...] the DRAWN node
   set of every graph leaf, names sorted (kind 0 note, 1 unresolved, 2 tag, 3 attachment, ^c<i> = first
   matching colour group i). Names only up to 60 nodes; a larger graph publishes the count. */
function gfnTok() {
  const out = [], eo = [];
  for (const h of groups()) {
    const t = h.active >= 0 ? h.tabs[h.active] : null;
    if (!t || (t.kind !== "gg" && t.kind !== "lg") || !h.graphOn || !h.graphNodes) continue;
    const L = h.graphNodes();
    const names = L.length > 60 ? "" : ":" + L.map(p => p.n.replace(/[[\]|,^]/g, "") + "^" + p.kind + (p.col >= 0 ? "c" + p.col : "")).sort().join(",");
    out.push(t.kind + "@" + h.id + "=" + L.length + names);
    if (h.graphEdges) eo.push(t.kind + "@" + h.id + "=" + h.graphEdges());
  }
  // [gfe:<kind>@<group id>=<links drawn>|...] beside it
  return out.length ? " [gfn:" + out.join("|") + "]" + (eo.length ? " [gfe:" + eo.join("|") + "]" : "") : "";
}
/* #130 census: [gfi:<kind>@<group id>=<o|c>,<icon class>,<fnv1a32 of the glyph>,<x>,<y>,<w>,<h>,<svg w>,<svg h>,<stroke>,<r.g.b>,<card bg r.g.b>,<1 if :hover else 0>[f if :focus]|...]
   the Open-graph-settings button (.graph-controls .mod-open) of EVERY graph leaf, read off the live DOM: o/c = card open/closed,
   x..h = the button's painted box (0 while the open card hides it), the glyph hash runs over its svg children in order
   (tag + d, or tag + cx/cy/r...) so the harness can compare it with stock 1.13.7's lucide-settings without trusting our class. */
function gfiTok() {
  const fnv = s => { let h = 0x811c9dc5; for (let i = 0; i < s.length; i++) { h ^= s.charCodeAt(i); h = Math.imul(h, 0x01000193) >>> 0; } return h.toString(16).padStart(8, "0"); };
  const rgb = c => (c.match(/[\d.]+/g) || []).slice(0, c.startsWith("rgba") ? 4 : 3).join("."), out = [];
  for (const h of groups()) {
    const t = h.active >= 0 ? h.tabs[h.active] : null;
    if (!t || (t.kind !== "gg" && t.kind !== "lg") || !h.graphOn) continue;
    const p = h.content.querySelector(".graph-controls"), b = p && p.querySelector(".mod-open"), v = b && b.querySelector("svg");
    if (!p || !b || !v) { out.push(t.kind + "@" + h.id + "=none"); continue; }
    const g = [...v.children].map(e => e.tagName.toLowerCase() + "(" + (e.getAttribute("d") || ["cx", "cy", "r", "x", "y", "width", "height", "rx"].filter(a => e.hasAttribute(a)).map(a => a + "=" + e.getAttribute(a)).join(" ")) + ")").join("");
    const r = b.getBoundingClientRect(), s = v.getBoundingClientRect(), cs = getComputedStyle(v);
    const cls = ((v.getAttribute("class") || "").split(/\s+/).find(c => c.startsWith("lucide-")) || "-");
    out.push(t.kind + "@" + h.id + "=" + (p.classList.contains("is-close") ? "c" : "o") + "," + cls + "," + fnv(g) + "," +
      [r.x, r.y, r.width, r.height, s.width, s.height].map(Math.round).join(",") + "," + cs.strokeWidth + "," + rgb(cs.color) + "," + rgb(getComputedStyle(p).backgroundColor) + "," + (b.matches(":hover") ? 1 : 0) + (b.matches(":focus") ? "f" : ""));
  }
  return out.length ? " [gfi:" + out.join("|") + "]" : "";
}
function gcnTok() {
  const vis = e => !!e && e.getClientRects().length > 0, out = [];
  for (const h of groups()) {
    const t = h.active >= 0 ? h.tabs[h.active] : null;
    if (!t || (t.kind !== "gg" && t.kind !== "lg") || !h.graphOn) continue;
    const n = [...h.content.querySelectorAll('.graph-controls, .lggear, .lgpop, [title*="graph settings" i]')].filter(vis)
      .filter((e, i, a) => !a.some(x => x !== e && x.contains(e))).length;   // the gear INSIDE an open card is not a second surface
    out.push(t.kind + "@" + h.id + "=" + n);
  }
  return out.length ? " [gcn:" + out.join("|") + "]" : "";
}
/* ---------- graph (per group: one sim instance per group) ----------
   startGraph(g, cfg) is the shared canvas sim (M4): hover/zoom/pan/unresolved.
   cfg = { fetch: async () -> {nodes, edges},   node/edge supplier
           center: () -> name|null,             drawn larger + accent (M8 localgraph)
           onClick: async name -> void }        navigation target on node click */
let simGen = 0;                    // perf-graph: sim generation counter (see startGraph)
let ggkSeq = 0;                    // ggkeep: census [ggk:] start counter (see startGraph, first frame)
// graphctx: node kind 0 note, 1 unresolved, 2 tag, 3 attachment. The plain graph / graph_local
// JSON omits kind (serde skips 0), so an unresolved node there is kind 1 by its flag.
const gnKind = nd => nd.kind ? nd.kind : nd.resolved ? 0 : 1;
// graph-webgl: draw-path preference. env OPENSIDIAN_GRAPH_RENDERER=gl|2d (backend) beats the
// hidden localStorage setting opensidian.graphRenderer; OPENSIDIAN_GRAPH_LOSE_CTX=1 is the smoke
// hook that loses the GL context once the sim has settled (fallback must keep drawing).
// OPENSIDIAN_GRAPH_SETTLE_TRACE=1 is the gate hook of phase graphsettle (see settleTest): numbers only, off by default.
let graphPrefP = null;
const graphRendererPref = () => graphPrefP || (graphPrefP = inv("graph_renderer_pref").catch(() => null).then(p => {
  const r = (p && p.renderer) || localStorage.getItem("opensidian.graphRenderer");
  return { renderer: r === "gl" || r === "2d" ? r : null, loseCtx: !!(p && p.lose_ctx), settleTrace: !!(p && p.settle_trace), security: (p && p.security) || null };
}));
// #144 toggle 5 (Settings › Security › WebGL): the "security-webgl" event (security_set) calls this when the effective value
// moves. The backend already flipped the webview's enable-webgl; every open graph re-opens at once
// from its kept layout (loadActive = the tab-switch path) on the new draw path, and a cached GL
// renderer is dropped so an off graph holds no context. Plugins see the change after a reload.
window.opensidianGraphGl = () => {
  graphPrefP = null;
  for (const g of groups()) {
    if (g.glr) { g.glr = null; if (g.glcv) { g.glcv.remove(); g.glcv = null; } }
    if (g.graphOn) loadActive(g);
  }
};
function showEditor(g) {
  g.graphOn = false; g.graphRefresh = null; g.graphRedraw = null; g.graphAnimate = null; g.graphAnimState = null; g.graphRc = null; cancelAnimationFrame(g.sim); g.graphRenderer = null; g.graphGlWhy = null;
  // retire the sim (startGraph's gen starts at 1): a physics batch still in the Worker lands nowhere and
  // posts no next one, so the kept layout stays the frame the user left, as when the loop was only a rAF
  g.simGen = 0; if (g.gwRelease) g.gwRelease();
  if (g.ro) { g.ro.disconnect(); g.ro = null; }
  if (g.attrObs) { g.attrObs.disconnect(); g.attrObs = null; }
  if (g.dprOff) g.dprOff();        // #166: the dpr media-query listener holds the sim closure
  perf.flush();                    // ship buffered graph_frame samples of the closed sim
  g.graph.hidden = true; if (g.glcv) g.glcv.hidden = true; if (g.cvOffEl) g.cvOffEl.hidden = true;   // #144 toggle 6 placeholder
  gcUnbind(g); g.gfF = null; g.gfApply = null;   // the graph-controls card belongs to a graph view
  applyMode(g);
}
$("graphbtn").onclick = cmdGlobalGraph;
function cmdGlobalGraph() { return ggOpen(null); }   // R9.7: ribbon icon / command: a plain graph (issue #118: no bookmark link)
async function ggOpen(bmRef) {      // R9.7: GLOBAL graph as a main tab; bmRef = the bookmark it was opened from, or null
  if (!state) return;
  const g = fg();
  g.perfT0 = perf.now();           // perf: graph_open = click -> first sim frame
  await flushSave(g);
  const i = g.tabs.findIndex(t => t.kind === "gg");
  if (i >= 0) g.active = i;        // one graph-view tab per group, refocus it
  else {
    g.tabs.push({ kind: "gg", name: "Graph view", mode: "source",
                  hist: [], hpos: -1 });
    g.active = g.tabs.length - 1;
  }
  if (bmRef) g.tabs[g.active].bmRef = bmRef; else delete g.tabs[g.active].bmRef;   // issue #118: the last open decides
  await loadActive(g);
}
async function startGraph(g, cfg) {
  g.graphOn = true; g.graphSettled = false;
  if (!g.perfT0 && lgT0) g.perfT0 = lgT0;   // perfhunt: a local graph is opened from its SOURCE group; the split hands the click time over
  lgT0 = 0;
  // cvf-links CVR-A-102: the GLOBAL graph's node feed carries the canvases (cvGraphFeed); a canvas node opens the canvas
  if (cfg.fetch === gcFetchGg && CANVAS && CANVAS.isRegistered()) {
    const f0 = cfg.fetch, c0 = cfg.onClick;
    cfg = Object.assign({}, cfg, {
      fetch: () => cvGraphFeed(f0()),
      onClick: (n, e) => (/\.canvas$/i.test(String(n)) && !notesCache.includes(n) ? openCanvas(n) : c0(n, e)),
    });
  }
  const openT0 = g.perfT0 || perf.now();   // perf: graph_open_settle = open -> kinetic energy below eps
  const sgMs = perf.now() - openT0;     // graphperf: click -> startGraph (0 unless a click time was handed over); v0.6.1 started the lg settle clock HERE, so [sg] lets the A/B compare like with like
  hideAc();
  g.status.hidden = true;
  g.editor.style.display = "none"; g.preview.style.display = "none";
  g.lp.style.display = "none";
  const cv = g.graph; cv.hidden = false;
  // gh-graphdpr (GitHub #23 "pixelated graphs"): the backing store was clientWidth x clientHeight,
  // i.e. CSS px, so at devicePixelRatio 2 the browser upscaled a 1x bitmap (blurred labels and discs).
  // Now backing = round(css x dpr) for BOTH canvases (labels/2D here, WebGL via glr.draw); the view
  // (view.scale/tx/ty, toWorld, hit-testing) stays in CSS px and dpr is applied only at draw time,
  // so zoom re-renders at full resolution. cssW/cssH = the CSS size; at dpr 1 nothing changes.
  let dpr = 1, cssW = 0, cssH = 0;
  const fitDpr = () => {               // true = the backing store changed (caller redraws)
    dpr = window.devicePixelRatio || 1; cssW = cv.clientWidth; cssH = cv.clientHeight;
    const bw = Math.round(cssW * dpr), bh = Math.round(cssH * dpr);
    if (cv.width === bw && cv.height === bh) return false;
    cv.width = bw; cv.height = bh; return true;
  };
  fitDpr();
  g.graphDpr = () => ({ dpr, cssW, cssH });   // census [gdpr:]
  const fetchP = cfg.fetch(), prefP = graphRendererPref();   // backend works while the renderer comes up
  const gcP = cfg.scope ? Promise.resolve(cfg.scope()) : null;   // graph-controls scope: graph.json (read beside the fetch) or the lg tab's options
  const ctx = cv.getContext("2d");
  if (!ctx) {   // #144 toggle 6: HTML canvas off -> getContext is null in this realm; the graph names the switch instead of drawing
    cv.hidden = true; if (g.glcv) g.glcv.hidden = true;
    let ph = g.cvOffEl;
    if (!ph) { ph = g.cvOffEl = document.createElement("div"); ph.className = "graph-secoff"; ph.dataset.sec = "canvas"; cv.parentNode.insertBefore(ph, cv.nextSibling); }
    ph.textContent = "Graph view needs HTML canvas — " + (window.opensidianCanvasOff || "HTML canvas is off (Settings › Security › HTML canvas)");
    ph.hidden = false;
    g.graphRenderer = null; g.graphGlWhy = "canvas-off";   // census [gl:none] [glsec:canvas-off]
    console.warn("[sec] graph not drawn: " + ph.textContent);
    return;
  }
  // graph-webgl: DEFAULT draw path is WebGL (ui/graph-gl.js) on a .graphgl canvas BEHIND cv
  // (nodes + edges); cv stays on top for events, labels (Canvas 2D text) and the 2D fallback.
  // Fallback to the full 2D path when: forced (env/setting), no webgl context, or the
  // context is lost mid-session (webglcontextlost -> g.glLost). One renderer per canvas is
  // cached on the group (g.glr); a lost context gets a fresh canvas on the next open.
  // Created BEFORE the fetch resolves so context + shader setup never lands in the first sim frame.
  const pref = await prefP, rT0 = perf.now();
  // COLOUR RESOLUTION — DESIGN §9. A custom property's computed value is the AUTHOR'S TEXT
  // after var() substitution, not a colour: the browser never parses it, because a custom
  // property has no type. Our own assets type their colours as hex; the committed Solarized
  // fixture types the same colour in the functional notation; a theme downloaded tomorrow may
  // type a named colour, a hue-based notation, or a mix. Every one of those is a legal CSS
  // colour and the theme MEANT it, so the graph must paint it.
  //
  // This used to be a six-line hex parser (`parseInt(x.slice(1,3), 16)`), which is why the
  // criterion-4 pixel phase caught a BLACK canvas under Solarized: a functional-notation token
  // sliced as if it were hex yields NaN per channel, gl.clearColor(NaN, NaN, NaN, 1) clamps to
  // zero, and the graph cleared to black on a theme whose background is dark cyan. The token
  // had moved — the census proved it — and the pixel had not. A hand-written parser can only
  // ever cover the syntaxes its author thought of; the browser already has the whole grammar.
  //
  // So: ASK THE BROWSER. A hidden probe span (in the document — a detached element has no
  // computed style) takes the text as `color`, and getComputedStyle serialises it back in the
  // one legacy notation this file reads, with 0..255 channels. CSS.supports() gates the
  // assignment so an unparseable value is REFUSED BY NAME instead of silently leaving the
  // previous colour behind. The 2D path wants a string, the GL path wants 0..1 floats: both
  // come from this ONE resolution, so the two renderers cannot disagree about a colour.
  const LEGACY = /^rgba?\s*\(/;                    // the serialisation this file reads back
  const probe = document.createElement("span");
  probe.style.cssText = "position:absolute;left:-9999px;top:0;width:0;height:0;visibility:hidden;pointer-events:none";
  const cssColor = raw => {                        // theme text -> the browser's own serialisation, or null
    const s = (raw || "").trim();
    if (!s || !(window.CSS && CSS.supports && CSS.supports("color", s))) return null;
    probe.style.color = "";                        // never let a refused value keep the previous one
    probe.style.color = s;
    const out = getComputedStyle(probe).color.trim();
    return out && LEGACY.test(out) ? out : null;   // a wide-gamut serialisation is not read here
  };
  const chan01 = s => {                            // that serialisation -> [r,g,b] in 0..1 for GL
    const m = String(s).match(/-?\d*\.?\d+/g);
    if (!m || m.length < 3) return null;
    const c = i => Math.min(1, Math.max(0, parseFloat(m[i]) / 255));
    return [c(0), c(1), c(2)];
  };
  // GRAPH PALETTE. The graph is a <canvas>: it cannot inherit a colour the way every
  // other surface does, it has to ASK for one. It used to hold four hex literals — a
  // second palette that no theme could reach, so a light theme would have left the
  // graph painting dark-theme blue on white. These read the SAME tokens the stylesheet
  // defines, off document.body, so there is exactly one definition of each colour.
  //
  // OFF BODY, NOT documentElement — DESIGN §3 cause (1), and the single reason the
  // graph was not themed at all. A theme's declarations land on `body.theme-dark` /
  // `body.theme-light` (T6 measured Obsidian putting the mode class on BODY, and our
  // stylesheet now declares there too); custom properties inherit, so a lookup on
  // <body> sees the theme's value when it exists and our :root-side fallback when it
  // does not, while a lookup on <html> can only ever see ours. T9 confirmed a
  // <canvas> cannot be painted by a custom property at all — Obsidian READS the computed
  // value and fills with it — so the element we read off is the whole contract.
  // bg is the fifth: --graph-bg, the canvas background on BOTH draw paths (the 2D fill
  // and the WebGL clear colour) — ui/graph-gl.js holds no colour of its own.
  //
  // CACHED PER (MODE x ACTIVE THEME), not per node: getComputedStyle forces a style
  // resolution and draw() runs at up to 60 Hz over every node, so the lookup happens
  // once per draw() and only re-reads when a root attribute actually changes (R13
  // graph_draw budget).
  // THE KEY NAMES BOTH AXES — every axis the stylesheet selects a token block on, or
  // the cache IS a second, stale palette. It was data-theme alone (goal graphtheme,
  // D1): a palette switch with the mode held kept the previous colours until the next
  // mode flip, because nothing in the key had changed. themeone deletes the palette
  // axis and replaces it with the vault THEME, whose identity does not live in an
  // attribute of its own accord — injecting <style id="vault-theme"> moves nothing on
  // the root. data-vtheme is written for exactly this (see vthemeMark), and carries a
  // GENERATION so a hot reload of the same theme's bytes is a new key too (cause 3).
  // RGB is keyed by the colour STRING, so it is rebuilt with the palette — a stale key
  // would hand the GL path `undefined` and paint nothing. RGB is ONE object, emptied in
  // place, never reassigned: `RGB[palette().bg]` evaluates the base RGB BEFORE the call,
  // so a reassigning palette() handed the warm-up frame the old, empty map (undefined bg,
  // draw threw, no GL renderer, every graph phase dead — d374a32).
  const PAL_VAR = { hi: "--accent-yellow", ctr: "--accent-green", node: "--accent-blue", edge: "--border", bg: "--graph-bg", tag: "--gp-tag", att: "--gp-att", unres: "--gp-unres" };   // #59: --gp-* = style.css consumers of the stock --graph-node-* tokens
  // goal/themes4: a THIRD rung for the node colour. Solarized declares --accent-h on :root as
  // "17.57deg", so the derived --color-accent-1 (a calc() on --accent-h minus 3, the shape
  // Obsidian uses too) is an invalid calc on body AND on :root — both rungs above refuse it and
  // the graph had no node colour at all. --color-accent is the un-derived base accent every
  // theme and our own block define; it is what the theme means by "accent".
  const PAL_ALT = { node: "--color-accent", unres: "--color-accent" };   // unresolved falls back exactly like node (its CSS fallback IS the node token)
  const RGB = {};
  let pal = null, palKey = null;
  const palette = () => {
    const ds = document.documentElement.dataset, key = (ds.theme || "") + "|" + (ds.vtheme || "");
    if (pal && palKey === key) return pal;
    const cs = getComputedStyle(document.body), p = {};   // item 5: the tokens live on body now — DESIGN §3 cause (1)
    const csRoot = getComputedStyle(document.documentElement);   // our own token block: the DEFINED fallback
    for (const k in RGB) delete RGB[k];
    document.body.appendChild(probe);                     // in the document only while we resolve
    for (const k in PAL_VAR) {
      // the theme's text first; if the browser refuses it (a syntax it does not know, an
      // empty token, a wide-gamut serialisation), fall back to the SAME token off :root,
      // which is our own block and always plain. Never empty, never transparent (DESIGN §7).
      const themeText = cs.getPropertyValue(PAL_VAR[k]).trim();
      const v = cssColor(themeText) || cssColor(csRoot.getPropertyValue(PAL_VAR[k]).trim())
        || (PAL_ALT[k] ? cssColor(cs.getPropertyValue(PAL_ALT[k]).trim()) : null) || themeText;
      p[k] = v; RGB[v] = chan01(v);                       // null only if BOTH were unreadable
    }
    const gt = cs.getPropertyValue("--gp-text").trim();   // #59 --graph-text: "" (unset) keeps each label in its node colour
    p.txt = (gt && cssColor(gt)) || null;
    probe.remove();
    palKey = key; pal = p;
    return p;
  };
  let glr = null, reason = "default";
  if (pref.renderer === "2d") reason = pref.security ? "security:webgl-off" : "forced:2d";   // #144 toggle 5: graph_renderer_pref says 2d while WebGL is off
  else if (!window.GraphGL) reason = "no-module";
  else {
    if (!g.glr || g.glr.lost) {
      if (g.glcv) g.glcv.remove();
      g.glcv = document.createElement("canvas"); g.glcv.className = "graphgl";
      cv.parentNode.insertBefore(g.glcv, cv);
      const P0 = palette();   // read the tokens FIRST, then index RGB — see the note above palette()
      g.glr = GraphGL.create(g.glcv, () => { if (g.glLost) g.glLost(); }, RGB[P0.bg]);   // the warm-up frame clears to the token too
    }
    glr = g.glr;
    if (!glr) reason = "no-webgl";
  }
  const gpu = glr ? { gpu_vendor: glr.info.vendor, gpu_renderer: glr.info.renderer } : { gpu_vendor: "", gpu_renderer: "" };
  cv.classList.toggle("gl-on", !!glr); if (g.glcv) g.glcv.hidden = !glr;
  g.graphRenderer = glr ? "gl" : "2d";   // census [gl:] — which draw path painted the shot
  g.graphGlWhy = !glr && pref.security ? "webgl-off" : null;   // #144 toggle 5: census [glsec:] (only while WebGL is off)
  perf.mark("graph_renderer", rT0, { renderer: glr ? "gl" : "2d", reason, webgl: glr ? glr.info.webgl : 0, ...gpu });
  const gr = await fetchP;
  // R16 GRAPH FIT (Obsidian-faithful, docs/requirements.md R16): the sim runs in
  // UNBOUNDED world coords with the origin at the canvas centre; camera opens
  // at scale 1 (1 world unit = 1 px) centred on the origin — no fit-to-view,
  // no viewport clamp: a big vault overflows the canvas and the user pans/zooms
  // (R16.4). screen = world*scale + t.
  // ax/ay/wx/wy: the zoom ANCHOR — the cursor (canvas px) of the last wheel notch and the world
  // point under it. Kept while the cursor stays put, cleared by a pan (see cv.onwheel).
  // cv.onwheel is the ONLY writer of view.scale besides the two ggkeep restores (the tab's own
  // last view on a switch back, and graph.json scale snapped to a notch on a fresh open); no fit/reset button or key sets it,
  // and the local graph shares this startGraph, so the recon §1 bound there covers every view.
  const view = { scale: 1, tx: cssW / 2, ty: cssH / 2, notch: 0, ax: null, ay: null, wx: 0, wy: 0 };
  const GZ_OUT = 47, GZ_IN = -20, GZ_MIN = 1 / 128, GZ_MAX = 8;   // the wheel lattice, see cv.onwheel
  const notchScale = n => n === 0 ? 1 : Math.min(GZ_MAX, Math.max(GZ_MIN, Math.pow(0.9, n)));
  // Obsidian force defaults (R16.1) and the gains that turn a slider value into
  // the per-step constant of the measured model (docs/recon-graphforce, PLAN s.0):
  //   repel  per-node strength = repel * REPEL_K * N^REPEL_P  (420 at 10, any N)
  //   link   strength = link * LINK_K / min(deg)               (0.5 at 1)
  //   centre per-node pull  v -= p * center * CENTER_K * alpha (0.04 at 0.5187)
  // The recon fit was 700*N^-0.15; on the implementation (Barnes-Hut, random seed) that left
  // the n200 cloud 16% under stock, a flat 420 (= the fit at n30) holds n4/n30/n200 within
  // 15% (docs/recon-graphforce/data/impl). The old +0.36 exponent grew n200 +72%.
  const F = { center: 0.5187, repel: 10, link: 1, dist: 250 }, REPEL_K = 42.03, REPEL_P = 0, LINK_K = 0.5, CENTER_K = 0.0771;
  const gcS = gcP ? await gcP : null;
  if (gcS) Object.assign(F, gcS.st.v);   // the card's saved Forces (graph.json / local options), else the defaults above
  // Seed: a random disk of radius 66*sqrt(n) (mean radius 44*sqrt(n), stock's measured first
  // frame), radius STRATIFIED by index (node i in the ring of area (i, i+1)/n) at a random angle,
  // drawn in index order from ONE Park-Miller stream (fixed seed), so smoke coordinates still repeat
  // (keying a fresh stream by the index made the angles an arithmetic progression: a spiral again).
  // Stock seeds randomly too. The old golden-angle spiral put siblings 137 degrees apart and the
  // tree never untangled (n200 hop corr 0.24, stock 0.42); a uniform disk
  // left n4 one ring short of stock's spread and its first-step peak halved the settle time.
  // seedS 1 was PICKED from a sweep of 9 seeds (docs/recon-graphforce/data/impl/SEEDS.md): stock is
  // one random draw per case and n4's settle is bimodal across seeds, so the stream is a sample, not a fit
  let seedS = 1;
  const rnd = () => (seedS = seedS * 16807 % 2147483647) / 2147483647;
  // each node is pulled SEED_BLEND of the way toward its already-placed neighbours (lower index),
  // so a child starts near its parent and the tree is not seeded tangled; mean radius then rescaled
  // to 44*sqrt(n), stock's measured first frame
  const SEED_BLEND = 0.7, nbr = gr.nodes.map(() => []);
  for (const [i, j] of gr.edges) { if (j < i) nbr[i].push(j); else if (i < j) nbr[j].push(i); }
  const seeded = [];
  // seed(i, free): free = a node a REFRESH adds with no placed neighbour — nbr/seeded describe the
  // FIRST graph, so its index there is another node (or past the end: an unlinked attachment
  // threw "nbr[i] is undefined" and the refresh never drew); it takes the bare phyllotaxis slot
  const seed = (i, free) => {
    let x, y; { const r = 66 * Math.sqrt(i + rnd()), t = 2 * Math.PI * rnd(); x = r * Math.cos(t); y = r * Math.sin(t); }
    if (free) return [x, y];
    if (nbr[i].length) { let mx = 0, my = 0; for (const j of nbr[i]) { mx += seeded[j][0]; my += seeded[j][1]; }
      x += (mx / nbr[i].length - x) * SEED_BLEND; y += (my / nbr[i].length - y) * SEED_BLEND; }
    return (seeded[i] = [x, y]);
  };
  const N = gr.nodes.map((nd, i) => {
    const [x, y] = seed(i);
    return { n: nd.name, resolved: nd.resolved, kind: gnKind(nd), col: gr.col ? gr.col[i] : -1, x, y, vx: 0, vy: 0, deg: 0, r: 6.5 };
  });
  // the seed disk is centred on the origin: the centroid translation below would otherwise
  // snap an off-centre seed in one step (a jump stock never makes)
  if (N.length) { const cx = N.reduce((s, p) => s + p.x, 0) / N.length, cy = N.reduce((s, p) => s + p.y, 0) / N.length; for (const p of N) { p.x -= cx; p.y -= cy; }
    const mr = N.reduce((s, p) => s + Math.hypot(p.x, p.y), 0) / N.length, f = mr > 0 ? 44 * Math.sqrt(N.length) / mr : 1;
    for (const p of N) { p.x *= f; p.y *= f; } }
  // ggkeep: a global-graph TAB keeps its layout across a tab switch. Leaving the tab retires
  // this sim (showEditor / the next startGraph cancel it), but the closure's N[] and view are
  // still referenced from the tab (t.gk, registered below), frozen at their last step. Coming
  // back, survivors take their kept x/y/vx/vy BY NAME and the camera takes the kept view, so
  // the first frame after the switch is the frame the user left — no seed disk, no explosion.
  // prevK is a plain-value copy of that frozen state: the restore reads it, and the first frame
  // measures itself against it for the census token [ggk:] (see draw / graphKeepTok).
  const kt = cfg.keep || null, kg = kt && kt.gk && kt.gk.N ? kt.gk : null;
  const prevK = kg ? { pos: new Map(kg.N.map(p => [p.n, { x: p.x, y: p.y, vx: p.vx, vy: p.vy }])),
                       v: Object.assign({}, kg.view), st: kg.st() } : null;
  // ggkeep: a FRESH global graph (open, reopen, split, restart) opens at graph.json scale with the
  // pan centred, like stock (notes/stock.md: positions and pan are not kept there, the zoom is).
  // The stored value is snapped to the nearest wheel notch so the lattice invariant holds (stock
  // steps x1.5, we step 0.9: a stock-written 2.25 opens at 0.9^-8 = 2.32).
  // lgkeep: a fresh LOCAL graph likewise opens at its leaf's options.scale (stock run u: split,
  // close+reopen and restart restore the leaf options, the zoom with them; layout and pan fresh).
  if (!prevK && gcS && (gcS.kind === "gg" || gcS.kind === "lg") && gcS.st.scale !== 1) {
    view.notch = Math.max(GZ_IN, Math.min(GZ_OUT, Math.round(Math.log(gcS.st.scale) / Math.log(0.9))));
    view.scale = notchScale(view.notch);
  }
  let kept = 0;
  if (prevK) {
    for (const p of N) { const o = prevK.pos.get(p.n); if (o) { p.x = o.x; p.y = o.y; p.vx = o.vx; p.vy = o.vy; kept++; } }
    Object.assign(view, prevK.v);
  }
  const toWorld = (sx, sy) =>
    [(sx - view.tx) / view.scale, (sy - view.ty) / view.scale];
  // node radius far out (harness docs/recon-graphzoom/README.md §5): stock scales a node by
  // 1/sqrt(scale) below 1, so its ON-SCREEN radius is r*sqrt(scale) (7.6 px at 1, 3.5 at 0.2,
  // 1.8 at 0.067), no minimum; at and above 1 it is world-constant. Drawn, hit-tested and
  // censused with the same factor.
  const nodeK = () => view.scale < 1 ? 1 / Math.sqrt(view.scale) : 1;
  // adjacency (hover) + undirected unique link list for the spring force;
  // node radius (R16.2, fit to the recon's small and large degrees): 6.5 + sqrt(deg)
  const adj = N.map(() => new Set());
  let links = [];                       // [{a, b, bias, k}] d3 link semantics
  const rebuild = () => {
    adj.length = 0; for (const _ of N) adj.push(new Set());
    for (const [i, j] of gr.edges) { adj[i].add(j); adj[j].add(i); }
    N.forEach((p, i) => { p.deg = adj[i].size; p.r = 6.5 + Math.sqrt(p.deg); });
    links = [];
    adj.forEach((s, i) => { for (const j of s) if (i < j) {
      const di = N[i].deg, dj = N[j].deg;
      // strength = Link force / min(deg) (d3 default: hubs are not yanked by
      // every leaf), bias = share of the correction the far end takes
      links.push({ a: i, b: j, bias: di / (di + dj), k: F.link * LINK_K / Math.min(di, dj) });
    } });
  };
  rebuild();
  let hov = -1;
  const dsp = () => g.gcScope && g.gcScope.st.d ? g.gcScope.st.d : GC_DDEF;   // graphctx Display (GC22-GC25): what this frame draws with
  // radius = r · Display node size · zoom factor (harness docs/recon-graphzoom/README.md §9: stock's
  // nodeScale does not depend on nodeSizeMultiplier — the two multiply)
  const hitTest = (x, y) => { const k = dsp().size * nodeK(); return N.findIndex(p => (p.x - x) ** 2 + (p.y - y) ** 2 < (p.r * k + 4) ** 2); };
  // C5 (B26-B29, R19.2/R19.3): the re-centre CONTINUITY record. graphRefresh snapshots the
  // real pre-refresh node objects; the first frame after the swap (rcPre) and its first PAINT
  // (rcRecord) measure the LIVE N[] against that snapshot and publish it once as [lgrc:].
  // A shell cannot sample a frame, so the frame reports itself. It is a probe, not a metric:
  // nothing is recomputed on later frames, so a settled graph pays two null tests per frame.
  let rcSnap = null, rcTok = "", rcSeq = 0;
  g.graphRc = () => rcTok;
  // live refresh (R4.3): re-fetch on save, keep surviving positions,
  // seed new nodes near their first neighbor
  g.graphRefresh = async () => {
    // R19: a node click prefetches the next neighbourhood in parallel with the
    // note open (g.prefetch = {n, p}); use it when it is for the current centre
    const pf = g.prefetch; g.prefetch = null;
    // C5: the branch B26 guards. pfHit is the condition the code ALREADY took; naming it
    // changes nothing but lets the first paint report which side it ran, and `waited` is the
    // wall time this refresh spent blocked on the fetch — ~0 when the request really did run
    // in parallel with the note open, a full round trip when it did not.
    const pfHit = !!(pf && pf.n === cfg.center()), wT0 = perf.now();
    const g2 = await (pfHit ? pf.p : cfg.fetch());
    if (kt && kt.gk) kt.gk.c = cfg.center();   // lgkeep: N[] is rebuilt in place below for this centre
    const waited = perf.now() - wT0;
    // graph-webgl: a refresh that changes nothing (the race-closing refetch below, a save that
    // touched no link) must not reheat — the layout stays a pure function of the vault, so two
    // opens land on identical positions (smoke graphgl compares gl vs 2d frames pixel-wise)
    const same = g2.nodes.length === N.length && g2.edges.length === gr.edges.length &&
      g2.nodes.every((nd, i) => nd.name === N[i].n && nd.resolved === N[i].resolved && gnKind(nd) === N[i].kind) &&
      g2.edges.every((e, i) => e[0] === gr.edges[i][0] && e[1] === gr.edges[i][1]);
    if (same) {                     // graphctx GC19: a colour-group edit changes only col[] — recolour in place, no reheat, no layout move
      let recol = false;
      for (let i = 0; i < N.length; i++) { const c = g2.col ? g2.col[i] : -1; if (c !== N[i].col) { N[i].col = c; recol = true; } }
      gr.col = g2.col;
      if (recol) redraw();
      return;
    }
    const old = new Map(N.map(p => [p.n, p]));
    // C5: plain-value copy of the REAL pre-refresh nodes, taken before the swap. These
    // objects leave N below and are never stepped again, but copy anyway so the frames that
    // read the record compare against numbers that cannot have moved under them.
    const prev = new Map();
    for (const [nm, o] of old) prev.set(nm, { x: o.x, y: o.y, vx: o.vx, vy: o.vy, pin: o.fx != null });
    const N2 = g2.nodes.map((nd, i) => {
      const kind = gnKind(nd), col = g2.col ? g2.col[i] : -1;   // graphctx: node kind (0 note 1 ghost 2 tag 3 attachment) + first matching group
      const o = old.get(nd.name);
      // C3: a survivor keeps its PIN too (fx/fy) — a save must not unstick a node
      // the user dropped somewhere on purpose.
      return o ? { n: nd.name, resolved: nd.resolved, kind, col, x: o.x, y: o.y, vx: o.vx, vy: o.vy, fx: o.fx, fy: o.fy, deg: 0, r: 6.5 }
               : { n: nd.name, resolved: nd.resolved, kind, col, x: null, y: null, vx: 0, vy: 0, deg: 0, r: 6.5 };
    });
    // R19 warm start (feedback #5): survivors keep position + velocity; a NEW
    // node is seeded one link length (F.dist) from its first surviving
    // neighbour, on the ray from the old centroid through that neighbour
    // (outward, where the spring wants it), fanned by index so siblings do
    // not stack; a node with no placed neighbour takes the phyllotaxis slot.
    let cx = 0, cy = 0, nOld = 0;
    for (const p of N2) if (p.x !== null) { cx += p.x; cy += p.y; nOld++; }
    if (nOld) { cx /= nOld; cy /= nOld; }
    N2.forEach((p, i) => {
      if (p.x !== null) return;
      const e = g2.edges.find(([a, b]) => (a === i && N2[b].x !== null) || (b === i && N2[a].x !== null));
      if (!e) { [p.x, p.y] = seed(i, true); return; }
      const nb = N2[e[0] === i ? e[1] : e[0]];
      let ang = Math.atan2(nb.y - cy, nb.x - cx);
      if (!Number.isFinite(ang) || (nb.x === cx && nb.y === cy)) ang = i * 2.399963;
      ang += (i % 2 ? 1 : -1) * 0.35 * ((i >> 1) % 3);
      p.x = nb.x + F.dist * Math.cos(ang); p.y = nb.y + F.dist * Math.sin(ang);
    });
    N.length = 0; N.push(...N2); nGen++;   // graphworker: a batch still out is for the old node set
    dirty = true;                          // the node set changed: draw it even if no step runs (a filter that hides every note)
    gr.edges = g2.edges; gr.col = g2.col;
    rebuild();
    if (hov >= 0) gHover(g, null, null);
    hov = -1;
    // C5: a0 is the sim's REAL alpha before the restart — a graph can go quiet with alpha
    // still around 0.5 (kinetic calm wins the race against the alpha floor), and reheat only
    // ever RAISES alpha, so "the restart was warm" is `alpha at the first paint <= max(a0,
    // 0.3)`, never `<= 0.3`.
    rcSnap = { prev, pf: pfHit, w: waited, a0: alpha, c: cfg.center() };
    g.reheat(0.3);   // R19: d3 restart semantics — alpha 0.3, not 1: settle the new nodes without scattering the old ones
  };
  // sim heat (d3-force shaped): forces scale by alpha, which moves per PHYSICS
  // STEP toward alphaTarget (alpha += (alphaTarget-alpha)*ALPHA_DECAY, at the
  // TOP of the step) — 0 normally, 0.3 while a node is held (d3 drag). With the
  // target 0, physics freezes below ALPHA_MIN. PH_HZ 60 and ALPHA_DECAY .028 are
  // the measured stock model (docs/recon-graphforce). Physics steps are wall-clock-locked at PH_HZ/s
  // (substepped inside rAF): a throttled/headless rAF must not stretch settle.
  // Catch-up is bounded TWICE, and the bound is the frame-time budget: at most
  // PH_STEP_CAP steps of sim time may be owed at the top of a frame
  // (PH_STEP_CAP/PH_HZ s), and the substep loop also stops once it has spent
  // PH_BUDGET_MS of WALL time inside one frame, whichever binds first. The old
  // bound was sim time only (PH_CAP = 1 s = 120 substeps/frame) and was argued
  // for, never measured: "every gap beyond the cap is sim time LOST, which
  // stretches settle". Measured at N=3000 (docs/graph-perf, item 8) that trade
  // is real but one-sided — a step costs 6.13 ms here, so an unbounded catch-up
  // converts every scheduler gap the host hands rAF into MORE steps in the next
  // frame: hot_frames x steps/frame = 300.0 in every run at every load (the
  // alpha floor fixes the TOTAL work), and load only repackages that constant
  // into fewer, fatter frames — 11.54 steps = 78 ms, 18.75 steps = 129 ms.
  // The frame is the thing the user feels; the settle is the thing the cap
  // costs. Prediction and arithmetic committed before this change (item 8):
  // S=7 => frame 50.2 ms (-35.7%), settle ~3.29 s (+15%), steps/frame pinned at
  // the cap, per-step physics unchanged. Sim time beyond the cap is still lost;
  // that is now a measured 15% on settle, not an unmeasured 1 s of debt.
  // A hidden tab returning after minutes bursts at most 300 steps (alpha floor)
  // anyway, and now drains them at PH_STEP_CAP per frame instead of 120.
  // perf-graph: the rAF loop is NOT unconditional — it runs while physics is
  // hot (alpha > ALPHA_MIN and kinetic energy above eps) and stops otherwise
  // (CPU 0); wake() restarts it on refresh (reheat), pan, zoom, hover, resize, close.
  // (ALPHA_DECAY 0.028, the settle constants and the step itself live in ui/graph-phys.js)
  const PH_HZ = 60, PH_STEP_CAP = 7, PH_BUDGET_MS = 40, ALPHA_MIN = 0.001;
  let alpha = 1, alphaTarget = 0, phAcc = 0, phLast = performance.now();
  // settled = total kinetic energy (sum v^2) under CALM_KE x its peak since the last reheat
  // (rms speed < ~0.6% of the peak) for 10 consecutive steps, or physics frozen. Relative,
  // because stock creeps on after a small reheat: the old absolute 0.0025 px^2/step froze an S2
  // release at 1.9 s vs stock 2.8 s, and a low absolute one kept the open sim running past 3.5 s
  // (docs/recon-graphforce/data/impl). Floor 1e-6 px^2/step per node (CALM_KE, ui/graph-phys.js).
  // settle to rest: alpha decaying to 0 switched the forces off before the layout was in balance, so
  // the graph froze mid-way and every slider nudge (reheat) moved it on again. After an open, reheat
  // or release, alpha now decays toward ALPHA_REST instead of 0 (the forces stay on; alpha only
  // scales how fast the balance is reached, not where it is) until every node is slower than
  // V_REST world units/step for 10 steps, or REST_CAP steps have passed. Then the floor drops and the
  // calm test above eases it out as before. Measured on a headless copy of this physics (tree30 ..
  // rand200): a tighter V_REST (0.1, 0.05) is often not reached in 150 s, a slow drift of whole
  // branches keeps the fastest node above it; 0.3 is reached in 4..70 s, hence the cap.
  // (ALPHA_REST 0.1, V_REST 0.3, REST_CAP 30 s, OPEN_CAP 75 s for an open's first settle: ui/graph-phys.js)
  const OPEN_SPEED = 20;
  let seekN = 0, still = 0;   // seekN: steps spent seeking rest, -1 when not seeking; still: consecutive steps under V_REST
  let calm = 0, kePeak = 0, quiet = false;   // quiet: physics halted until the next reheat; kePeak: max KE since it
  let settledMark = false;              // graph_open_settle mark fires once per open
  // graphsettle gate hook (OPENSIDIAN_GRAPH_SETTLE_TRACE=1, else null: one null test per step, nothing
  // allocated). Per sim step since the last reset of kePeak (open, reheat, hold, release) it keeps
  // alpha, KE, kePeak, calm and the ms since the segment began; at quiet ONE otel span
  // graph_settle_trace carries the series as strings. Numbers only, no note names or text.
  const sTr = pref.settleTrace ? { why: prevK ? "ggkeep" : "open", t0: -1, a: [], k: [], p: [], c: [], t: [], cut: 0 } : null;
  const sTrMark = why => { if (sTr) { sTr.why = why; sTr.t0 = -1; sTr.a.length = sTr.k.length = sTr.p.length = sTr.c.length = sTr.t.length = 0; sTr.cut = 0; } };
  // ggkeep: the sim HEAT comes back with the layout. A tab left at rest comes back at rest (quiet,
  // the first frame draws once and the loop stops, CPU 0); a tab left mid-settle resumes at the
  // alpha it had, never at 1. A node the vault grew while the tab was away has no kept slot: it
  // was seeded above, so the sim is warmed to 0.3 (the refresh restart) to place it.
  if (prevK) {
    alpha = prevK.st.alpha; calm = prevK.st.calm; kePeak = prevK.st.kePeak;
    quiet = prevK.st.quiet; settledMark = prevK.st.settledMark; seekN = prevK.st.seekN ?? -1; still = prevK.st.still || 0;
    if (kept < N.length || kept < prevK.pos.size) { alpha = Math.max(alpha, 0.3); calm = 0; kePeak = 0; quiet = false; seekN = 0; still = 0; }   // grew or shrank while away
  }
  if (kt) kt.gk = { c: cfg.center(), N, view, st:() => ({ alpha, calm, kePeak, quiet: quiet && alphaTarget === 0, settledMark, seekN, still }) };
  // Barnes-Hut quadtree (theta 0.8) for the many-body repulsion (d3 shape:
  // dv = REPEL*alpha*dx/d^2, i.e. |dv| ~ 1/d). The force is long-range, so a
  // cutoff grid would change the layout; instead every far cell
  // (side/dist < theta) acts as one body of its mass at its centroid.
  // O(N log N) per step instead of the all-pairs O(N^2). Cells come from a
  // pool reused across steps (no per-step allocation churn). The root square
  // is sized from the CURRENT node bbox each step (world is unbounded); depth
  // is capped at MAXD (leaf >= side/1024) so a coincident pair cannot split
  // 24 levels. Points sharing a leaf do not repel each other.
  // graphworker: the physics step and the settle test run in ui/graph-phys.js, one BATCH of steps at
  // a time: in a Worker when one can be started, else synchronously from the same file (same numbers,
  // positions bit-identical either way). The node objects and the sim state stay HERE. A batch carries
  // a copy of x/y/vx/vy, the pins and the state out; its result is written back when it lands (between
  // frames) and the next batch is posted at once, so the worker steps while this thread only draws.
  // That takes the physics out of the frame: at n1250 a step costs ~1 ms, which the 40 ms frame budget
  // held to ~16x on the fast first settle at ~24 fps; off-thread the frame is a draw.
  // While a batch is out: a state change (reheat, hold, release) applies here at once AND is replayed
  // onto the result (ev/evq), i.e. it takes effect after the batch's steps, as it did between frames;
  // a held node is re-clamped to the pointer; a refresh that swaps N[] drops the result (nGen).
  const PH_WORKER_MS = 12;               // worker wall time per batch: about one result per frame
  let gw = null, inflight = false, nGen = 0, evq = [], lnkSrc = null, lnk = null;
  const ev = f => { f(); if (inflight) evq.push(f); };
  // workers are pooled per window (a tab switch or reheat must not pay a script load) and are only
  // held by a sim while it steps; a broken Worker (CSP, load error) switches to the synchronous path
  const gwPool = window.__gwPool || (window.__gwPool = []);
  const gwGet = () => {
    if (gw || window.__gwBroken) return gw;
    try { gw = gwPool.pop() || new Worker("graph-phys.js"); } catch (e) { window.__gwBroken = true; return null; }
    gw.onerror = e => { console.error("[graph] physics worker failed, stepping on the main thread:", e.message || e); window.__gwBroken = true;
      try { gw.terminate(); } catch (_) {} gw = null; inflight = false; evq = []; if (g.simGen === gen) wake(); };
    return gw;
  };
  const gwPut = () => {
    if (!gw || inflight) return;
    gw.onmessage = gw.onerror = null;
    if (gwPool.length < 2) gwPool.push(gw); else gw.terminate();
    gw = null;
  };
  function batch(steps, budget) {
    const o = GraphPhys.nodesOut(N);   // X Y VX VY PIN FX FY (the X..VY buffers are transferred to the worker)
    if (lnkSrc !== links) {             // rebuild() replaces `links`, so its identity is the version
      lnkSrc = links; const L = links.length;
      lnk = { LA: new Int32Array(L), LB: new Int32Array(L), LBI: new Float64Array(L), LK: new Float64Array(L) };
      for (let i = 0; i < L; i++) { const l = links[i]; lnk.LA[i] = l.a; lnk.LB[i] = l.b; lnk.LBI[i] = l.bias; lnk.LK[i] = l.k; }
    }
    return { gen: nGen, ...o, links: lnk, steps, budget, trace: !!sTr, first: !settledMark,
             f: { repel: F.repel, repelK: REPEL_K, repelP: REPEL_P, dist: F.dist, center: F.center, centerK: CENTER_K },
             st: { alpha, alphaTarget, seekN, still, calm, kePeak, quiet } };
  }
  // a result: positions and state back, the settle side effects, then the replayed events
  function land(bgen, r, st, X, Y, VX, VY, bo) {   // bo: the batch as posted (its PIN)
    inflight = false; const q = evq; evq = [];
    if (g.simGen !== gen || bgen !== nGen) return;   // retired, or N[] swapped while the batch was out
    GraphPhys.landNodes(N, bo, X, Y, VX, VY);   // a held node at its pin, one dropped while the batch was out stays put
    ({ alpha, alphaTarget, seekN, still, calm, kePeak, quiet } = st);
    if (sTr && r.tr) {
      const T = r.tr, o = performance.timeOrigin;
      for (let i = 0; i < T.a.length; i++) {
        const tn = T.t[i] - o; if (sTr.t0 < 0) sTr.t0 = tn;
        if (sTr.a.length < 6000) { sTr.a.push(T.a[i]); sTr.k.push(T.k[i]); sTr.p.push(T.p[i]); sTr.c.push(T.c[i]); sTr.t.push((tn - sTr.t0).toFixed(1)); } else sTr.cut = 1;
      }
    }
    if (r.quietKe >= 0) settled(r.quietKe);
    for (const f of q) f();
    if (r.ran) { dirty = true; perf.push("graph_frame", r.ms, { nodes: N.length, steps: r.ran, phys: +r.ms.toFixed(1), ke: +r.ke.toFixed(2), alpha: +alpha.toFixed(3) }); }
  }
  // the steps owed by the sim clock, as a batch: posted to the worker, or run and landed right here
  function pump() {
    if (inflight || quiet || g.simGen !== gen) return;
    const t = performance.now();
    // fast first settle: until this open's first rest (settledMark, carried across a tab switch, fresh
    // on every new open) the sim clock runs OPEN_SPEED x wall time, so the settle takes 1/20 of the
    // time; then 1x. Not while a node is held: a drag follows the pointer at normal speed.
    const sp = settledMark || alphaTarget > 0 ? 1 : OPEN_SPEED;
    phAcc = Math.min(phAcc + sp * (t - phLast) / 1000, sp * PH_STEP_CAP / PH_HZ); phLast = t;
    let steps = 0;
    while (phAcc >= 1 / PH_HZ) { phAcc -= 1 / PH_HZ; steps++; }
    if (!steps && alpha > ALPHA_MIN) return;      // nothing owed yet (a frozen alpha still gets its settle test)
    const w = gwGet();
    if (!w) {                           // main thread: the frame budget bounds the batch
      const b = batch(steps, PH_BUDGET_MS);
      land(b.gen, (g.__gpe || (g.__gpe = GraphPhys.create())).run(b), b.st, b.X, b.Y, b.VX, b.VY, b);
      return;
    }
    const b = batch(steps, PH_WORKER_MS);
    inflight = true;
    w.onmessage = e => {
      const d = e.data; land(b.gen, d.r, d.st, d.X, d.Y, d.VX, d.VY, b);
      if (g.simGen !== gen || quiet) { gwPut(); if (g.simGen === gen) wake(); return; }
      if (!(rcSnap && rcSnap.vraw === undefined)) pump();   // C5: rcPre must see the swap before any step
    };
    w.postMessage(b, [b.X.buffer, b.Y.buffer, b.VX.buffer, b.VY.buffer]);
  }
  // C5 (B26-B29, R19.2/R19.3): the two halves of the re-centre continuity record. Every field
  // is a measurement of the node objects the renderer is about to draw — never a variable the
  // refresh set to describe itself.
  //
  // rcPre runs at the top of the FIRST frame after the swap, BEFORE that frame's physics: the
  // only instant at which a carried velocity is still literally the velocity the node had.
  //   vraw = % of unpinned survivors still holding their own (vx,vy). 100 = every one of them
  //          kept its motion, 0 = they were all restarted from rest. Vacuous when the graph
  //          was already still, which is why vold is published next to it.
  function rcPre() {
    const s = rcSnap; let n = 0, k = 0;
    for (const p of N) {
      const o = s.prev.get(p.n);
      if (!o || o.pin || p.fx != null) continue;
      n++; if (p.vx === o.vx && p.vy === o.vy) k++;
    }
    s.vraw = n ? Math.round(100 * k / n) : -1;
  }
  // rcRecord runs at that frame's PAINT — the frame the user actually sees.
  //   a/a0  = the sim's real alpha now, and what it was before the restart (see above).
  //   d     = the survivor displacement the EYE reads. The centre force translates the whole
  //           cloud whenever the node set changes (a node 250 away moves the centroid, and
  //           every node with it), so the common translation is subtracted first: d is the
  //           RELATIVE motion, i.e. "did the layout come apart".
  //   vold  = rms speed the survivors had before the re-centre; dv = d / vold, how far they
  //           coasted in this frame per unit of the motion they had (a node that kept its
  //           velocity glides on, one restarted from rest barely moves).
  //   vkeep = sum(v_now . v_before) / sum(|v_before|^2) in %.
  //   nd/no = a NEW node's distance to the nearest node that already had a place, and to the
  //           layout origin (the phyllotaxis fallback sits within ~30px of it).
  // C3: pinned nodes are excluded throughout — fx/fy clamps them, so they are immobile by
  // construction and would make any displacement assertion vacuously true.
  function rcRecord() {
    const s = rcSnap; rcSnap = null;
    const sur = [];
    for (const p of N) { const o = s.prev.get(p.n); if (o && !o.pin && p.fx == null) sur.push([p, o]); }
    let mx = 0, my = 0;
    for (const [p, o] of sur) { mx += p.x - o.x; my += p.y - o.y; }
    if (sur.length) { mx /= sur.length; my /= sur.length; }
    let d = 0, dot = 0, v2 = 0;
    for (const [p, o] of sur) {
      d = Math.max(d, Math.hypot(p.x - o.x - mx, p.y - o.y - my));
      dot += p.vx * o.vx + p.vy * o.vy; v2 += o.vx * o.vx + o.vy * o.vy;
    }
    let nn = 0, nd = -1, no = -1;
    for (const p of N) {
      if (s.prev.has(p.n)) continue;
      nn++;
      if (nn > 64) continue;           // O(new x survivors) bound: this is a probe, not a metric
      let best = Infinity;
      for (const [q] of sur) { const b = Math.hypot(p.x - q.x, p.y - q.y); if (b < best) best = b; }
      if (best < Infinity && (nd < 0 || best < nd)) { nd = Math.round(best); no = Math.round(Math.hypot(p.x, p.y)); }
    }
    const r2 = v => Math.round(v * 100) / 100, vold = Math.sqrt(v2 / (sur.length || 1));
    rcTok = "s=" + (++rcSeq) + ",a=" + r2(alpha) + ",a0=" + r2(s.a0) + ",pf=" + (s.pf ? 1 : 0) +
            ",w=" + r2(s.w) + ",sur=" + sur.length + ",d=" + r2(d) + ",vold=" + r2(vold) +
            ",dv=" + (vold > 1e-6 ? r2(d / vold) : -1) + ",vraw=" + (s.vraw === undefined ? -1 : s.vraw) +
            ",vkeep=" + (v2 > 1e-9 ? Math.round(100 * dot / v2) : -1) +
            ",new=" + nn + ",nd=" + nd + ",no=" + no + ",c=" + s.c;
  }
  // draw: batched paths — edges in 2 strokes (lit / dim), nodes grouped by
  // (color, alpha, resolved) into one fill/stroke each, labels per group
  // graph-webgl: with glr the SAME per-node style decisions feed instance arrays
  // (x y r ring rgba) and an edge instance array (x0 y0 x1 y1 rgba) for graph-gl.js; cv then
  // carries only the labels. Arrays grow on demand and are reused across frames.
  let nArr = new Float32Array(0), eArr = new Float32Array(0);
  // graphctx GC26 Animate (R§4.5): a timelapse — the graph restarts empty and N[0..shown) appear in
  // vault order over ANIM_MS; shown = n·√(t/ANIM_MS) (stock: 6 of 11 at 0.5 s, all by ~2 s). Not persisted.
  const ANIM_MS = 2000;
  let animT0 = -1, animLast = -1, animLab = true, animPub = 0;
  const animShown = () => {
    if (animT0 < 0) return (animLast = N.length);
    const k = (performance.now() - animT0) / ANIM_MS;
    if (k >= 1) { animT0 = -1; return (animLast = N.length); }
    return (animLast = Math.min(N.length, Math.floor(N.length * Math.sqrt(k))));
  };
  function draw() {
    const dT0 = perf.now();
    const P = palette();               // one token read per frame, none per node
    if ((window.devicePixelRatio || 1) !== dpr) fitDpr();   // gh-graphdpr: dpr changed (monitor / zoom) without a resize
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    // background: the 2D path PAINTS --graph-bg (a transparent canvas would show the pane behind it,
    // which happens to be the same token today and is not a contract); over WebGL the 2D canvas only
    // carries labels, so it stays clear and the GL clear colour below is the one that paints.
    if (glr) ctx.clearRect(0, 0, cv.width, cv.height);
    else { ctx.globalAlpha = 1; ctx.fillStyle = P.bg; ctx.fillRect(0, 0, cv.width, cv.height); }
    ctx.setTransform(view.scale * dpr, 0, 0, view.scale * dpr, view.tx * dpr, view.ty * dpr);   // gh-graphdpr: CSS-px view -> device-px backing
    // hover: hovered node + its edges/neighbors lit accent, rest faded
    const litE = ([i, j]) => hov < 0 || i === hov || j === hov;
    const litN = i => hov < 0 || i === hov || adj[hov].has(i);
    const D = dsp(), NS = D.size * nodeK(), shown = animShown();   // Display: node size (x the graphzoom radius factor, recon-graphzoom §9), link thickness, arrows; the timelapse reveals N[0..shown)
    ctx.lineWidth = D.line;
    let ec = 0;
    // an arrow (GC22) = two strokes from the tip, which sits on the target's rim; world units, grows with link thickness
    const AL = 5 + 2 * D.line, AC = Math.cos(0.45), AS = Math.sin(0.45);
    const wings = (A, B) => {
      const dx = B.x - A.x, dy = B.y - A.y, l = Math.hypot(dx, dy) || 1, ux = dx / l, uy = dy / l, rb = B.r * NS + 1;
      const tx = B.x - ux * rb, ty = B.y - uy * rb;
      return [tx, ty, tx - AL * (ux * AC - uy * AS), ty - AL * (uy * AC + ux * AS), tx - AL * (ux * AC + uy * AS), ty - AL * (uy * AC - ux * AS)];
    };
    const edgePass = (lit, col, a) => {
      if (glr) {                       // gl: dim pass first, lit pass on top (same order as the 2D strokes)
        const c = RGB[col];
        const put = (x0, y0, x1, y1) => {
          const o = ec * 8;
          eArr[o] = x0; eArr[o + 1] = y0; eArr[o + 2] = x1; eArr[o + 3] = y1;
          eArr[o + 4] = c[0]; eArr[o + 5] = c[1]; eArr[o + 6] = c[2]; eArr[o + 7] = a;
          ec++;
        };
        for (const ed of gr.edges) {
          if (litE(ed) !== lit || ed[0] >= shown || ed[1] >= shown) continue;
          const A = N[ed[0]], B = N[ed[1]];
          put(A.x, A.y, B.x, B.y);
          if (D.arrow) { const w = wings(A, B); put(w[0], w[1], w[2], w[3]); put(w[0], w[1], w[4], w[5]); }
        }
        return;
      }
      ctx.globalAlpha = a; ctx.strokeStyle = col; ctx.beginPath();
      let any = false;
      for (const ed of gr.edges) {
        if (litE(ed) !== lit || ed[0] >= shown || ed[1] >= shown) continue;
        const A = N[ed[0]], B = N[ed[1]];
        ctx.moveTo(A.x, A.y); ctx.lineTo(B.x, B.y); any = true;
        if (D.arrow) { const w = wings(A, B); ctx.moveTo(w[2], w[3]); ctx.lineTo(w[0], w[1]); ctx.lineTo(w[4], w[5]); }
      }
      if (any) ctx.stroke();
    };
    const EPE = D.arrow ? 24 : 8;      // gl floats per edge: the segment (+ two wing segments)
    if (glr && eArr.length < gr.edges.length * EPE) eArr = new Float32Array(gr.edges.length * EPE + 800);
    if (hov >= 0) { edgePass(false, P.edge, 0.12); edgePass(true, P.hi, 1); }
    else edgePass(true, P.edge, 1);
    ctx.textAlign = "center"; ctx.font = "12px sans-serif";
    const cn = cfg.center();          // M8: center node larger + accent (R7.1)
    const groups = new Map();         // key -> { col, a, res, dr, idx: [] }
    const GS = g.gcScope ? g.gcScope.st.groups : null;   // graphctx GC19: p.col = first matching colour group (graph_view)
    // world-space cull: nodes outside the viewport are not drawn (R16.4 overflow)
    const [wx0, wy0] = toWorld(0, 0), [wx1, wy1] = toWorld(cssW, cssH), pad = 40 / view.scale;
    for (let i = 0; i < N.length; i++) {
      const p = N[i], isC = cn !== null && p.n === cn;
      if (i >= shown) continue;
      if (p.x < wx0 - pad || p.x > wx1 + pad || p.y < wy0 - pad || p.y > wy1 + pad) continue;
      const a = litN(i) ? (p.resolved ? 1 : 0.55) : 0.12;
      const col = i === hov ? P.hi : isC ? P.ctr : p.kind === 2 ? P.tag : p.kind === 3 ? gcNodeCol(GS, p) || P.att : p.kind === 1 ? gcNodeCol(GS, p) || P.unres : gcNodeCol(GS, p) || P.node;
      if (!(col in RGB)) RGB[col] = col[0] === "#" ? [1, 3, 5].map(k => parseInt(col.slice(k, k + 2), 16) / 255) : chan01(col);   // a group colour (gcHex) is not a palette token: key it for the GL path (palette() empties RGB on a theme switch; this refills)
      const key = col + a + (p.resolved ? "r" : "u") + (isC ? "c" : "");
      let gp = groups.get(key);
      if (!gp) groups.set(key, gp = { col, a, res: p.resolved, dr: isC ? 4 : 0, idx: [] });
      gp.idx.push(i);
    }
    // label fade (harness docs/recon-graphzoom/README.md §4 + §9): stock's text alpha is exactly
    // clamp(1 + log2 scale - textFadeMultiplier, 0, 1) — at Text fade 0 full at >= 1, half at 0.707,
    // gone at <= 0.5; each +1 of the graphctx Display slider (recon-graphctx §4.2) shifts the curve
    // one octave in (3 hides labels at scale 1, -3 keeps them to 1/16). Replaces both the old hard
    // cut at 0.73·2^fade and graphzoom's fade-0-only curve. LOD: at alpha 0 no fillText runs at all.
    const la = Math.min(1, Math.max(0, 1 + Math.log2(view.scale) - D.fade)), labels = la > 0;
    animLab = labels;
    if (glr) {
      if (nArr.length < N.length * 8) nArr = new Float32Array(N.length * 8 + 800);
      let nc = 0;
      for (const gp of groups.values()) {
        const c = RGB[gp.col], ring = gp.res ? 0 : 1.5;
        for (const i of gp.idx) {
          const p = N[i], o = nc * 8;
          nArr[o] = p.x; nArr[o + 1] = p.y; nArr[o + 2] = (p.r + gp.dr) * NS + ring / 2; nArr[o + 3] = ring * dpr;   // ring width is device px in the shader (gh-graphdpr); 2D strokes straddle the radius
          nArr[o + 4] = c[0]; nArr[o + 5] = c[1]; nArr[o + 6] = c[2]; nArr[o + 7] = gp.a; nc++;
        }
        if (labels) { ctx.globalAlpha = gp.a * la; ctx.fillStyle = P.txt || gp.col; for (const i of gp.idx) { const p = N[i]; ctx.fillText(p.n, p.x, p.y - (p.r + gp.dr) * NS - 4); } }
      }
      // gh-graphdpr: .graphgl is absolutely positioned with no CSS size, so a canvas shows at its
      // INTRINSIC size = its backing in CSS px; once the backing is css x dpr that is dpr x too big
      // (measured: GDK_SCALE=2 -> GL canvas 894x1336 CSS over a 447x668 pane). Pin its CSS box to the 2D one.
      const gst = g.glcv && g.glcv.style, gw = cssW + "px", gh = cssH + "px";
      if (gst && (gst.width !== gw || gst.height !== gh)) { gst.width = gw; gst.height = gh; }
      glr.draw(cv.width, cv.height, dpr === 1 ? view : { scale: view.scale * dpr, tx: view.tx * dpr, ty: view.ty * dpr },   // gh-graphdpr: device px
        nArr, nc, eArr, ec, RGB[P.bg], D.line * dpr);   // bg: the clear colour, from the token like every other colour here
    } else for (const gp of groups.values()) {
      ctx.globalAlpha = gp.a; ctx.beginPath();
      for (const i of gp.idx) { const p = N[i], r = (p.r + gp.dr) * NS; ctx.moveTo(p.x + r, p.y); ctx.arc(p.x, p.y, r, 0, 7); }
      if (gp.res) { ctx.fillStyle = gp.col; ctx.fill(); }
      else { ctx.lineWidth = 1.5; ctx.strokeStyle = gp.col; ctx.stroke(); ctx.lineWidth = 1; } // hollow = unresolved
      if (labels) { ctx.globalAlpha = gp.a * la; ctx.fillStyle = P.txt || gp.col; for (const i of gp.idx) { const p = N[i]; ctx.fillText(p.n, p.x, p.y - (p.r + gp.dr) * NS - 4); } }
    }
    ctx.globalAlpha = 1;
    if (rcSnap) { rcRecord(); updateTitle(); }   // C5: once, on the first paint after a re-centre
    perf.push("graph_draw", perf.now() - dT0, { renderer: glr ? "gl" : "2d", nodes: N.length, edges: gr.edges.length, ...gpu });
  }
  let firstFrame = true, running = false, dirty = true, shadeNow = false, glOwed = false;   // glOwed: #279, see the settled branch of step()
  let drag = null, moved = false;      // the held press (C3, below); declared before step(): its first run is synchronous and holdApply (#279) reads drag
  if (g.gwRelease) g.gwRelease();      // the sim this start retires gives its physics worker back
  const gen = ++simGen; g.simGen = gen;   // a newer startGraph on this canvas retires this sim
  // gwRelease: a sim retired between batches (cancelAnimationFrame + simGen = 0, nothing in the Worker)
  // never runs step() or onmessage again, so neither called gwPut: its Worker (a WebKit thread) stayed
  // held by the dead closure for the life of the window, one per graph open+close. With a batch out,
  // the landing sees the retired gen and puts the worker back itself (gwPut is a no-op while inflight).
  const rel = () => { if (g.gwRelease === rel) g.gwRelease = null; gwPut(); };
  g.gwRelease = rel;
  // graphperf: work the FIRST frame of a start would otherwise do inside the opening action's paint
  // (title census, span flush) runs after the next frame instead. A setTimeout queued from this rAF
  // would still land before the paint span's own setTimeout, so it is rAF -> setTimeout. Coalesced.
  let afterQ = false;
  const afterPaint = () => { if (afterQ) return; afterQ = true;
    // Two rAFs: the first frame's step() runs synchronously, BEFORE the tab_switch span's own
    // otel.paint rAF is queued — one rAF + setTimeout put this work in that span's layout_ms.
    requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(() => { afterQ = false; updateTitle(); perf.flush(); }, 0))); };
  function step() {
    if (g.simGen !== gen) { gwPut(); return; }
    const now = performance.now(), first = firstFrame;
    if (firstFrame) {
      firstFrame = false;
      // ggkeep census [ggk:seq,r,n,dev,cam] — published by THIS frame, before its physics, so a
      // shell that reads the title after a tab switch sees what the first frame drew, not a
      // settled frame later. seq: this start's number (a gate tells a fresh start from the last
      // one); r 1 = the tab came back with a kept layout; n = nodes; dev = max screen-px distance
      // of any node from where the left frame drew it ("-" with nothing kept); cam 1 = camera
      // (scale, tx, ty) identical to the left frame. The explosion-from-origin the operator saw
      // reads r 0 / dev in the hundreds.
      if (kt) {
        let dev = -1;
        if (prevK) for (const p of N) {
          const o = prevK.pos.get(p.n); if (!o) continue;
          const d = Math.hypot(p.x * view.scale + view.tx - (o.x * prevK.v.scale + prevK.v.tx),
                               p.y * view.scale + view.ty - (o.y * prevK.v.scale + prevK.v.ty));
          if (d > dev) dev = d;
        }
        const cam = prevK && view.scale === prevK.v.scale && view.tx === prevK.v.tx && view.ty === prevK.v.ty ? 1 : 0;
        g.ggkTok = ++ggkSeq + "," + (kept ? 1 : 0) + "," + N.length + "," + (dev < 0 ? "-" : dev.toFixed(2)) + "," + cam;
        // graphperf: the token is fixed HERE (what this frame drew), but the title census is
        // published after the next frame, not inside this one — a full updateTitle() in the
        // first frame of a switch back sat inside the tab_switch paint (testvault tabsw_gg
        // 28 -> 36 ms vs v0.6.1, line test notes/cause.md §2). The value cannot change before
        // it lands: ggkTok is only rewritten by the next start's first frame.
        afterPaint();
      }
      phLast = now; phAcc = 0;   // the sim clock starts at the first frame: the time spent building the view before it is not owed as a 6-step burst
      if (g.perfT0) { perf.mark("graph_open", g.perfT0, { nodes: N.length, edges: gr.edges.length, kind: (g.tabs[g.active] || {}).kind || "-" }); g.perfT0 = null; }
    }
    if (rcSnap && rcSnap.vraw === undefined) rcPre();   // C5: before this frame's physics
    holdApply();                       // #279: the node travel queued since the last frame, before its physics and draw
    // The settle test runs after EVERY physics step (ui/graph-phys.js), not once per frame: counted
    // per frame, "10 calm" meant 10..70 steps depending on how many steps each frame happened to
    // carry (wall clock), so the sim froze at a timing-dependent step and two runs of the same vault
    // came to rest in different places (graphgl gl vs 2d 9.97% px, gate 14:25/14:40). Per step, the
    // stop is a pure function of the step sequence: same seed, same layout.
    pump();
    const anim = animT0 >= 0;          // a running timelapse draws every frame, settled or not
    const drew = dirty || anim;
    if (drew) { draw(); dirty = false; glOwed = true; }
    if (anim && (animT0 < 0 || now - animPub >= 100)) { animPub = now; updateTitle(); }   // census [gfd:] anim=k/n follows the reveal
    if (quiet && !inflight && animT0 < 0) {   // settled: loop ends, CPU -> 0; publish node coords to the census
      running = false; gwPut();
      // #28: WebKitGTK shows a WebGL canvas ONE frame behind (measured: after a hover-out the GL layer
      // still showed the hover frame while the 2D labels did not; a Groups colour edit left the nodes
      // in the old colour). A loop that stops right after a draw would leave its last frame unseen, so
      // a settled GL loop draws the same frame once more on the next animation frame — nothing new to show,
      // it only pushes the real last frame onto the screen.
      // #279: not only a draw in THIS frame is owed that push: a frame that drew and was followed by
      // frames that did not (a batch that ran no step, the last one before quiet) left the same unseen
      // frame — a quick drag's node stayed drawn at its old place under a label already at the new one.
      // glOwed = a loop frame drew since the last push.
      if (glOwed && glr) { glOwed = false; requestAnimationFrame(() => { if (g.simGen === gen && !running && glr) draw(); }); }
      // graphperf: a ggkeep tab left at rest comes back QUIET, so its very first frame lands here —
      // inside the tab_switch paint. v0.6.1 restarted hot and settled ~2 s later, outside it.
      // State is set now; the title + span flush are published after the next frame (afterPaint).
      if (first && !shadeNow) { g.graphSettled = true; afterPaint(); return; }
      perf.flush();
      if (shadeNow) {                  // Forces card shadow just switched on (settleTest): its first paint
        shadeNow = false;              // stalls ~460 ms, so "settled" is published from the NEXT frame,
        requestAnimationFrame(() => {  // after that paint — a screenshot taken on the census sees the shadow
          if (g.simGen === gen && !running) { g.graphSettled = true; updateTitle(); }
        });
      } else if (!g.graphSettled || drew) { g.graphSettled = true; updateTitle(); }  // pan/zoom moves screen coords
      return;
    }
    g.sim = requestAnimationFrame(step);
  }
  // the step that went quiet (ui/graph-phys.js decides, per step): what settleTest used to do there
  function settled(ke) {
    if (sTr) { otel.span("graph_settle_trace", { why: sTr.why, n: N.length, e: gr.edges.length, q: sTr.a.length, cut: sTr.cut, a: sTr.a.join(","), k: sTr.k.join(","), p: sTr.p.join(","), c: sTr.c.join(","), t: sTr.t.join(",") }); sTrMark("idle"); }
    // R19 (HARD RULE 100ms): graph_recenter ends at the first PAINT of the new centre
    // (see cv.onclick); what happens after that is ANIMATION and is measured here as its
    // own span graph_settle = click -> kinetic energy below eps.
    if (g.settleSp) { otel.end(g.settleSp, { nodes: N.length, edges: gr.edges.length, ke: +ke.toFixed(3), alpha: +alpha.toFixed(3) }); g.settleSp = null; }
    if (!settledMark) {
      settledMark = true;
      // Forces card: shadow on at first rest, not at open (ui/style.css .gf-lit — its first paint is a one-off main-thread stall)
      if (g.gfp && !g.gfp.hidden && !g.gfp.classList.contains("gf-lit")) { g.gfp.classList.add("gf-lit"); shadeNow = true; }
      perf.mark("graph_open_settle", openT0, { nodes: N.length, sg: +sgMs.toFixed(1), ke: +ke.toFixed(3), alpha: +alpha.toFixed(3) });
      if (pref.loseCtx && glr) setTimeout(() => { if (glr && g.simGen === gen) glr.loseContext(); }, 300);   // smoke hook: WEBGL_lose_context after settle
    }
  }
  const wake = () => {                  // (re)start the loop; a stopped loop draws once and exits
    if (running) return;
    running = true; phLast = performance.now(); phAcc = 0;
    g.sim = requestAnimationFrame(step);
  };
  const redraw = () => { dirty = true; wake(); };
  g.graphRedraw = () => { if (g.simGen === gen) redraw(); };   // graphctx: a group colour edit repaints, no refetch
  g.graphAnimate = () => { if (g.simGen !== gen) return; animT0 = performance.now(); animPub = 0; g.reheat(1); updateTitle(); };   // GC26
  g.graphAnimState = () => g.simGen === gen ? { shown: animLast < 0 ? N.length : animLast, n: N.length, lab: animLab } : null;
  // THEME / PALETTE -> REPAINT (goal graphtheme). The loop stops once the sim is quiet (CPU -> 0),
  // so a settled graph paints nothing until something wakes it — a mode or palette switch used to
  // leave the old colours on screen until the next hover or pan, whatever the cache did. The graph
  // watches the two root attributes its tokens are selected by and redraws ONCE per change: no
  // reheat, the layout is untouched, only the colours are re-read (palette() sees the new key).
  // Torn down with the sim, the way g.ro is: a retired sim must not paint over its successor.
  if (g.attrObs) g.attrObs.disconnect();
  const obs = new MutationObserver(() => {   // `obs`, not g.attrObs: by the time a retired sim's callback runs, g.attrObs is its successor's
    if (g.simGen !== gen || !g.graphOn) { obs.disconnect(); if (g.attrObs === obs) g.attrObs = null; return; }
    redraw();
  });
  obs.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme", "data-vtheme"] });
  g.attrObs = obs;
  // graph-webgl: context lost -> this sim swaps to the 2D path for good (a later open gets a fresh gl canvas)
  g.glLost = () => {
    if (g.simGen !== gen || !glr) return;
    glr = null; cv.classList.remove("gl-on"); if (g.glcv) g.glcv.hidden = true;
    g.graphRenderer = "2d";
    perf.mark("graph_renderer", perf.now(), { renderer: "2d", reason: "contextlost", webgl: 0, ...gpu });
    redraw();
  };
  g.reheat = (a = 0.5) => ev(() => { sTrMark("reheat"); calm = 0; kePeak = 0; seekN = 0; still = 0; quiet = false; g.graphSettled = false; alpha = Math.max(alpha, a); wake(); });
  // graph-controls card (global AND local, GC1): sliders -> F + reheat; any reheat re-syncs the
  // sliders to F, so a value set another way (the recon rig's probe hotkeys) shows on the card too
  if (gcS) {
    const rh = g.reheat;
    g.reheat = a => { rh(a); gfSync(g); };
    g.gfF = () => F;
    g.gfApply = o => { for (const k in o) F[k] = o[k]; if ("link" in o) rebuild(); g.reheat(); };
    gcBind(g, gcS);
  } else {
    g.gfF = null; g.gfApply = null;
    gcUnbind(g);
  }
  g.graphEdges = () => gr.edges.length;   // census [gfe:] (GC15 changes the link count, not the node set)
  g.graphLinks = () => gr.edges.map(([i, j]) => [gr.nodes[i], gr.nodes[j]]).filter(([a, b]) => a && b).map(([a, b]) => [a.name, b.name]);   // census [gfl:] (cvf-links)
  g.graphNodes = () => {              // census: node screen coords (window px) for the graphnav smoke
    const r = cv.getBoundingClientRect();
    return N.map(p => ({ n: p.n, kind: p.kind, col: p.col, x: Math.round(r.left + p.x * view.scale + view.tx), y: Math.round(r.top + p.y * view.scale + view.ty) }));
  };
  running = true; step();
  // canvas resized (pane split / window): keep the bitmap crisp, redraw (world unchanged)
  if (g.ro) g.ro.disconnect();
  if (window.ResizeObserver) {
    const ro = g.ro = new ResizeObserver(() => {
      if (cv.hidden || !g.graphOn || g.simGen !== gen) { ro.disconnect(); return; }
      if (fitDpr()) redraw();          // gh-graphdpr: backing = round(css x dpr)
    });
    ro.observe(cv);
  }
  // gh-graphdpr: a dpr change with no CSS resize (window moved to another monitor, GDK scale)
  // fires no ResizeObserver — watch the resolution media query, re-fit, redraw
  // #166: torn down with the sim, the way g.ro is — the predecessor's listener (and the retired sim its
  // closure holds) is removed here and in showEditor/collapseGroup, not only on the next dpr change.
  if (g.dprOff) g.dprOff();
  if (window.matchMedia) {
    const dprWatch = () => {
      const mq = matchMedia("(resolution: " + dpr + "dppx)");
      const off = () => { mq.removeEventListener("change", on); if (g.dprOff === off) g.dprOff = null; };
      const on = () => { off(); if (cv.hidden || !g.graphOn || g.simGen !== gen) return; fitDpr(); redraw(); dprWatch(); };
      mq.addEventListener("change", on);
      g.dprOff = off;
    };
    dprWatch();
  }
  // wheel: cursor-anchored zoom, 0.9 per notch out / 1/0.9 in (R16.5);
  // scale is derived from a notch counter so 3 out + 3 in is EXACTLY 1.00
  // BOUND (goal graphzoom, harness docs/recon-graphzoom/README.md §1): stock clamps its scale to the
  // CONSTANT range [1/128, 8], the same on a 200- and a 5000-note vault — not "fit all + margin".
  // We take that rule as measured: the notch lattice runs to GZ_OUT/GZ_IN and the last notch on each
  // side is clamped onto stock's exact limit (0.9^47 = 0.0071 -> 1/128, 0.9^-20 = 8.2 -> 8). The old
  // [-15, 15] cap (min 0.205) could not show a 10k-note graph whole; at 1/128 a 5000-note graph
  // is a ~80 px blob (§1), so no vault we can open overflows it. s is a pure function of the notch,
  // finite and > 0 at both ends. A notch past a bound changes nothing but still redraws.
  // Factor: stock steps x2/3 per notch (§2); we keep 0.9 (R16.5) — finer steps, same bounds.
  // ANCHOR: deliberate divergence from stock (§3/§8): stock anchors zoom-OUT at the pane centre,
  // we keep the cursor anchored both ways (R16.5). The world point under the cursor is held
  // (view.wx/wy) across notches at the same cursor position instead of being re-derived from the
  // last tx/ty (float drift), so N in + N out at a still cursor lands on the IDENTICAL view (stock does
  // not round-trip once clamped, §2) and the anchor error is 0 up to one multiply.
  // (GZ_* and notchScale: declared with view, above — the fresh-open zoom reads them too)
  cv.onwheel = e => {
    e.preventDefault();
    const r = cv.getBoundingClientRect();
    const mx = e.clientX - r.left, my = e.clientY - r.top;
    if (view.ax !== mx || view.ay !== my) { [view.wx, view.wy] = toWorld(mx, my); view.ax = mx; view.ay = my; }
    // bug-graph #15: a touchpad PINCH reaches the page as ctrl+wheel with small, continuous
    // deltas (a mouse notch is |deltaY| >= 40 here and stays on the lattice below). One notch per
    // event made a pinch jump 10% per tiny event, whatever its size; it now zooms in proportion
    // to the gesture, exp(-deltaY/100) per event, anchored at the cursor like a notch.
    if (e.ctrlKey && e.deltaY && Math.abs(e.deltaY) < 30) {
      const s = Math.min(GZ_MAX, Math.max(GZ_MIN, view.scale * Math.exp(-e.deltaY / 100)));
      view.tx = mx - view.wx * s; view.ty = my - view.wy * s; view.scale = s;
      view.notch = Math.max(GZ_IN, Math.min(GZ_OUT, Math.round(Math.log(s) / Math.log(0.9))));
      if (gcS && (gcS.kind === "gg" || gcS.kind === "lg") && gcS.st.scale !== s) { gcS.st.scale = s; gcS.save({ scale: s }); }
      updateTitle();
      redraw();
      return;
    }
    // macOS port: a trackpad TWO-FINGER SCROLL is a stream of small pixel deltas (dozens per gesture,
    // then momentum), not notches — one notch per event zoomed a gentle 75 px scroll out 14x. It now
    // zooms in proportion to the distance scrolled, like the pinch above but gentler (exp(-dy/400):
    // a gentle 75 px swipe is ~2 notches). A mouse notch (|deltaY| >= 30) keeps the lattice below.
    if (OS_MAC && !e.ctrlKey && e.deltaMode === 0 && e.deltaY && Math.abs(e.deltaY) < 30) {
      const s = Math.min(GZ_MAX, Math.max(GZ_MIN, view.scale * Math.exp(-e.deltaY / 400)));
      view.tx = mx - view.wx * s; view.ty = my - view.wy * s; view.scale = s;
      view.notch = Math.max(GZ_IN, Math.min(GZ_OUT, Math.round(Math.log(s) / Math.log(0.9))));
      if (gcS && (gcS.kind === "gg" || gcS.kind === "lg") && gcS.st.scale !== s) { gcS.st.scale = s; gcS.save({ scale: s }); }
      updateTitle();
      redraw();
      return;
    }
    // #172: a wheel event with no vertical part (touchpad sideways swipe, tilt wheel, shift+wheel
    // reaching us as deltaX only) is not a zoom step — stock 1.13.7 keeps the scale (1 -> 1).
    // Without this guard deltaY == 0 fell into the "+1" branch below and zoomed OUT per event.
    if (!e.deltaY) return;
    view.notch = Math.max(GZ_IN, Math.min(GZ_OUT, view.notch + (e.deltaY < 0 ? -1 : 1)));
    const s = notchScale(view.notch);
    view.tx = mx - view.wx * s; view.ty = my - view.wy * s; view.scale = s;
    if (gcS && gcS.kind === "gg" && gcS.st.scale !== s) { gcS.st.scale = s; gcS.save({ scale: s }); }   // ggkeep: stock persists the zoom (graph.json scale)
    else if (gcS && gcS.kind === "lg" && gcS.st.scale !== s) { gcS.st.scale = s; gcS.save({ scale: s }); updateTitle(); }   // lgkeep: a local zoom goes to the leaf's options.scale (workspace.json via wsLgOpts, armed by updateTitle), never graph.json
    redraw();
  };
  // census [ggz:s,tx,ty,notch] (canvas px, full precision) and [ggzb:x0,y0,x1,y1,n] — the window-px
  // box of every DRAWN node disc (radius as draw() paints it), n = node count. Smoke phase graphzoom.
  g.graphZoom = () => {
    const r = cv.getBoundingClientRect(), k = dsp().size * nodeK();   // drawn radius: Display node size x zoom factor (recon-graphzoom §9)
    let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
    for (const p of N) {
      const sx = r.left + p.x * view.scale + view.tx, sy = r.top + p.y * view.scale + view.ty, rr = p.r * k * view.scale;
      if (sx - rr < x0) x0 = sx - rr; if (sy - rr < y0) y0 = sy - rr; if (sx + rr > x1) x1 = sx + rr; if (sy + rr > y1) y1 = sy + rr;
    }
    return { z: view.scale + "," + view.tx + "," + view.ty + "," + view.notch,
             b: N.length ? Math.floor(x0) + "," + Math.floor(y0) + "," + Math.ceil(x1) + "," + Math.ceil(y1) + "," + N.length : "" };
  };
  // C3: mousedown HIT TESTS. On a node the drag moves the NODE, pinned via
  // fx/fy only WHILE HELD (R16.6, operator 2026-10-06: a released node is FREE
  // and settles back under the forces, as stock's does); on empty canvas it
  // pans the camera exactly as it always did. Click w/o movement still navigates.
  // (drag, moved: declared above step() — #279 holdApply reads drag from the very first, synchronous step)
  // release: unpin the held node and drop the d3 alphaTarget back to 0, so the
  // sim cools from where it is (alpha ~0.3) instead of freezing the node. Every
  // way a hold can end goes through here: mouseup on the canvas, the pointer
  // leaving it, a mouseup anywhere else in the window, and window blur (a
  // release outside the window delivers no mouseup at all).
  // Pins exist only while held, so release clears EVERY pin in N: a refresh
  // during the hold (C3 carry) swaps in a new node object that carries fx/fy,
  // and that copy must be freed too.
  // #279: node travel no frame has applied yet (drag.pdx/pdy, see holdApply) ends with the hold, as
  // stock's does: a press, one jump and a release inside one frame leave the node at the press point.
  // A hold that grabbed a node (GraphPhys.releaseHeld: a pin was set, or a node press went past the
  // slop) leaves the sim re-flowing (GraphPhys.releaseHeat), as stock's: with the move applied but no
  // physics step run yet, alpha still at its rest value froze the dropped node; a grab no frame
  // applied ended with alphaTarget still 0 and was never re-flowed at all.
  const release = () => {
    const d0 = drag;
    drag = null;
    if (window.__graphHeld === release) window.__graphHeld = null;
    let pinned = false;
    for (const q of N) if (q.fx != null) { q.fx = q.fy = null; pinned = true; }
    const held = GraphPhys.releaseHeld(d0, moved, pinned);
    if (alphaTarget !== 0 || held) ev(() => {
      sTrMark("release");
      const s = GraphPhys.releaseHeat({ alpha, alphaTarget, seekN, still, calm, kePeak, quiet }, held);
      ({ alpha, alphaTarget, seekN, still, calm, kePeak, quiet } = s);
      g.graphSettled = false; if (g.simGen === gen) wake();
    });
  };
  if (!window.__graphRelWired) {        // once per window; whichever graph holds a node registers itself
    window.__graphRelWired = true;
    const rel = () => { const f = window.__graphHeld; if (f) f(); };
    window.addEventListener("mouseup", rel, true);
    window.addEventListener("blur", rel);
  }
  cv.onmousedown = e => {
    if (e.button !== 0) return;          // graphctx GC29: a right press opens the node menu; it neither drags nor pans
    const r = cv.getBoundingClientRect();
    const [wx, wy] = toWorld(e.clientX - r.left, e.clientY - r.top);
    const i = hitTest(wx, wy);
    drag = { x: e.clientX, y: e.clientY, node: i >= 0 ? N[i] : null };
    moved = false;
  };
  // one pointer sample of the held press (GraphPhys.dragStep: nothing inside the 4 px click slop)
  // #279: a NODE sample is only queued (GraphPhys.holdQueue); the next animation frame applies it
  // (holdApply, top of step(), before that frame's physics and draw), so the disc, its edges and its
  // label are always drawn from one applied position, and a release before that frame drops it.
  function holdMove(e) {
    const m = GraphPhys.dragStep(drag, moved, e.clientX, e.clientY);
    if (!m) return;
    const { dx, dy } = m;
    moved = true;
    if (drag.node) {
      window.__graphHeld = release;
      GraphPhys.holdQueue(drag, dx, dy);
      wake();
      return;
    }
    view.tx += dx; view.ty += dy; view.ax = null;  // EMPTY canvas: camera pan, unchanged; drops the zoom anchor
    redraw();
  }
  function holdApply() {
    if (!drag || !drag.node) return;
    const m = GraphPhys.holdTake(drag);
    if (!m) return;
    // NODE drag. Pin on the first real movement, not on mousedown: a bare
    // click must not stick a node it never moved. Pointer px -> world
    // units via the camera scale, so a zoomed-out drag still tracks.
    let p = drag.node;
    if (!N.includes(p)) {          // a refresh swapped the node objects mid-hold: follow by name
      p = drag.node = N.find(q => q.n === p.n);
      if (!p) { release(); return; }
    }
    GraphPhys.holdPlace(p, m.dx / view.scale, m.dy / view.scale);   // pin on the first applied move, node at the pin
    // d3 drag: alphaTarget 0.3 while held, the neighbours follow the node out
    // (PLAN item 8: not reheat — alpha CLIMBS toward the target, as stock's)
    if (alphaTarget !== 0.3 || quiet) ev(() => { sTrMark("hold"); alphaTarget = 0.3; calm = 0; kePeak = 0; seekN = 0; still = 0; quiet = false; g.graphSettled = false; wake(); });
    dirty = true;
  }
  cv.onmousemove = e => {
    const r = cv.getBoundingClientRect();
    if (drag) { holdMove(e); return; }
    const [x, y] = toWorld(e.clientX - r.left, e.clientY - r.top);
    const h = hitTest(x, y);
    if (h !== hov) { hov = h; redraw(); gHover(g, e, N[h]); }   // cp-hover-editor: the engine hears every hover change
    cv.style.cursor = hov >= 0 ? "pointer" : "";
  };
  cv.onmouseup = () => { release(); };
  cv.onmouseleave = () => { release(); if (hov >= 0) { hov = -1; redraw(); gHover(g, null, null); } cv.style.cursor = ""; };
  cv.oncontextmenu = e => {               // graphctx GC29-GC31: the file menu on a note / attachment node, nothing elsewhere
    e.preventDefault();
    const r = cv.getBoundingClientRect();
    const [x, y] = toWorld(e.clientX - r.left, e.clientY - r.top);
    const hit = N[hitTest(x, y)];
    if (!hit || !hit.resolved || (hit.kind !== 0 && hit.kind !== 3)) return;   // GC31: empty canvas, ghost, tag
    graphNodeMenu(e, hit, cfg.center() ? "lg" : "gg");
  };
  // ggclick: a MIDDLE click on a global-graph node = Ctrl+click (stock: new tab right of the graph)
  cv.onauxclick = e => { if (e.button === 1 && !cfg.center()) { e.preventDefault(); cv.onclick(e); } };
  cv.onclick = async e => {
    if (moved) { moved = false; return; }               // was a pan, not a click
    const r = cv.getBoundingClientRect();
    const [x, y] = toWorld(e.clientX - r.left, e.clientY - r.top);
    const hit = N[hitTest(x, y)];
    if (!hit) return;
    if (hit.kind === 2 && !cfg.center()) return tagSearch(hit.n);   // ggclick Q5: stock reveals Search with "tag:#x", the graph stays
    if (hit.kind === 2 || hit.kind === 3) return;     // graphctx: tag / attachment nodes are not notes (their menus: GC29-GC31)
    if (!hit.resolved)                                  // ghost node: create then open (M3 path)
      await createNote(hit.n);
    // R19 (HARD RULE 100ms): the CLICK is the interaction — graph_recenter measures it to the
    // first paint of the response (note painted + graph redrawn at the new centre). The sim
    // settling afterwards is animation: it gets its own informational span graph_settle.
    // Global graph clicks turn the tab into the note (no re-centre): note_open only.
    const rsp = cfg.center() ? otel.begin("graph_recenter", { nodes: N.length, edges: gr.edges.length }) : null;
    if (rsp) { otel.cancel(g.settleSp); g.settleSp = otel.begin("graph_settle", { from: "recenter", nodes: N.length }); }
    await cfg.onClick(hit.n, e);
    if (rsp) otel.paint(rsp, { nodes: N.length, edges: gr.edges.length });
    if (g.settleSp && quiet) { otel.end(g.settleSp, { nodes: N.length, edges: gr.edges.length, reheat: false }); g.settleSp = null; }   // centre unchanged / nothing to settle
  };
  // bug-graph #15: MULTI-TOUCH. Two touch pointers on the canvas are one gesture: the world
  // point under their midpoint at touch-down stays under the midpoint, the scale follows the
  // finger spread (pinch zooms around the gesture centre) and moving both fingers moves the
  // midpoint (two-finger pan) — one formula, so a pinch that drifts pans as it zooms. Touch
  // pointers never reach the mouse path above (WebKit sends no mousemove for a touch drag),
  // and touch-action none keeps the webview from taking the gesture as a page zoom/scroll.
  // The zoom leaves the wheel lattice; view.notch is snapped to the nearest notch so the next
  // wheel step continues from here. A single finger keeps the old behaviour.
  cv.style.touchAction = "none";
  const tch = new Map();                  // touch pointerId -> canvas px
  let pinch = null;                       // { d0, s0, wx, wy } of the current two-finger gesture
  const tchXY = e => { const r = cv.getBoundingClientRect(); return { x: e.clientX - r.left, y: e.clientY - r.top }; };
  const pinchFrom = () => {
    const [a, b] = [...tch.values()];
    const [wx, wy] = toWorld((a.x + b.x) / 2, (a.y + b.y) / 2);
    pinch = { d0: Math.hypot(b.x - a.x, b.y - a.y) || 1, s0: view.scale, wx, wy };
  };
  const zoomed = s => {                   // persist exactly like a wheel notch does (graph.json / the leaf's options)
    view.notch = Math.max(GZ_IN, Math.min(GZ_OUT, Math.round(Math.log(s) / Math.log(0.9))));
    if (gcS && (gcS.kind === "gg" || gcS.kind === "lg") && gcS.st.scale !== s) { gcS.st.scale = s; gcS.save({ scale: s }); }
    updateTitle();
  };
  cv.addEventListener("pointerdown", e => {
    if (e.pointerType !== "touch") return;
    tch.set(e.pointerId, tchXY(e));
    if (tch.size === 2) { if (drag) release(); moved = true; pinchFrom(); e.preventDefault(); }   // moved: the first finger's compat click is not a node click
  });
  cv.addEventListener("pointermove", e => {
    const p = tch.get(e.pointerId);
    if (!p) return;
    Object.assign(p, tchXY(e));
    if (!pinch || tch.size !== 2) return;
    e.preventDefault();
    const [a, b] = [...tch.values()];
    const s = Math.min(GZ_MAX, Math.max(GZ_MIN, pinch.s0 * Math.hypot(b.x - a.x, b.y - a.y) / pinch.d0));
    view.scale = s; view.tx = (a.x + b.x) / 2 - pinch.wx * s; view.ty = (a.y + b.y) / 2 - pinch.wy * s; view.ax = null;
    redraw();
  });
  const tchEnd = e => {
    if (!tch.delete(e.pointerId)) return;
    if (pinch && tch.size < 2) { pinch = null; zoomed(view.scale); }
    else if (tch.size === 2) pinchFrom();  // a third finger lifted: the remaining two carry on
  };
  cv.addEventListener("pointerup", tchEnd);
  cv.addEventListener("pointercancel", tchEnd);
  // a save can land while the initial fetch is in flight (writeNote sees
  // graphRefresh still null and skips) — refresh once now to close the race
  await g.graphRefresh();
}

/* ---------- M8 local graph (R7.1-R7.5) ---------- */
// R19: the depth-N neighbourhood cut (formerly lgFilter here) lives in
// index.rs GraphCache::local — served over graph_local from the cached adjacency.

async function showLocalGraph(g, t) {  // t = the localgraph tab (kind:"lg")
  // lgkeep: a hidden local graph does not follow its linked tab (lgFollow re-centres only the ACTIVE
  // one), so on the way back it catches up first. Stock (goal/lgkeep notes/stock.md run u): a source
  // note changed while the tab was away -> the graph is REBUILT for the new note, options kept; the
  // same source -> the frame the user left (positions, motion, pan, zoom, depth). t.gk.c is the centre
  // its N[] was built for (startGraph keeps it current across in-place refreshes).
  const lk = groups().find(x => x.id === t.linkId), lt = lk && lk.active >= 0 ? lk.tabs[lk.active] : null;
  if (lt && !lt.kind && lt.name && lt.name !== t.center) { t.center = lt.name; t.name = "Graph of " + lt.name.split("/").pop(); }
  if (t.gk && t.gk.c !== t.center) delete t.gk;
  cancelAnimationFrame(g.sim);         // the sim is restarted, but from the tab's KEPT layout + camera (lgkeep = ggkeep's t.gk)
  await startGraph(g, {
    keep: t,                           // lgkeep: the tab carries its live layout across a switch (t.gk)
    fetch: () => gcFetchLg(t, t.center),   // R19: served from the index adjacency cache; graphctx: graph_view when a filter is set
    center: () => t.center,
    scope: () => gcScopeLg(t),         // graphctx GC1: the leaf's ONE card, bound to this tab's options
    onClick: async n => {              // R7.4: navigate the LINKED group; lgFollow re-centers
      const lk = groups().find(x => x.id === t.linkId);
      // R19: the next neighbourhood is fetched IN PARALLEL with the note (graphRefresh picks it up)
      g.prefetch = { n, p: gcFetchLg(t, n) };
      if (lk) await navigate(lk, n);
      await linkSync(t, n);          // R13.3: manual members follow too
    },
  });
}

/* lg-canvas: a local graph is the neighbourhood of a NOTE. A canvas tab (a canvas plugin-view leaf, or a
   tab named *.canvas) has no note behind it, so no local graph is opened for it — not from Ctrl+Shift+G,
   the palette or the ribbon (#lgbtn) — and a linked local graph does not re-centre onto it (lgFollow). */
function lgCanvasTab(t) {
  return !!t && ((t.kind === "unk" && t.utype === "canvas") || (!t.kind && /\.canvas$/i.test(String(t.name || ""))));
}
function lgNoGraph(g) {                // true: the focused tab of g cannot be the centre of a local graph
  const t = g && g.active >= 0 ? g.tabs[g.active] : null;
  return !t || t.kind === "lg" || lgCanvasTab(t);
}
async function cmdLocalGraph() {       // R7.2: local graph of focused note -> new right split
  if (!state) return;
  const g = fg();
  const t0 = g.active >= 0 ? g.tabs[g.active] : null;
  const center = curOf(g);
  if (!center || lgNoGraph(g)) return;
  lgT0 = perf.now();                   // perfhunt: graph_open kind:lg = click -> first sim frame (handed to the new group in startGraph)
  await flushSave(g);
  const t = { kind: "lg", name: "Graph of " + center.split("/").pop(),
              center, depth: 1, inc: true, out: true, linkId: g.id,
              mode: "source", hist: [], hpos: 0 };
  t.linkTab = t0;                      // bug-graph #13: closing THIS tab unlinks the graph (unlinkTab)
  await splitWith(g, "row", t);        // R7.3: auto-linked to g from birth
  for (const h of groups()) renderTabs(h);  // chain glyph lands on the source tab too
}
$("lgbtn").onclick = cmdLocalGraph;

/* ---------- vault picker ---------- */
function base(p) { return p.replace(/\/+$/, "").split("/").pop() || p; }

function showPicker() {
  pmode = null;
  $("picker").hidden = false;
  // respinperf: the startscr logo loads when a picker SHOWS, not at every boot. As
  // <img src> in the hidden picker it was fetched during page load of every vault
  // window and delayed the first census title ~100 ms (perfhunt big win_ms,
  // A/B in goal respinperf notes/bisect.md).
  const lg = $("plogo");
  if (lg && !lg.getAttribute("src")) lg.src = lg.dataset.src;
  $("p-actions").style.display = "";
  $("p-sub").hidden = true;
  $("p-err").textContent = "";
  $("p-close").hidden = !vaultPath;
  loadRecent();
}
/* R1.6: recent-vault rows under the create/open actions — click reopens */
// vb-recent: the rows are built OFF-DOM and swapped in ONE step after the await. The old form
// cleared #p-recent, then awaited recent_vaults: the picker showed an empty list mid-load and any
// updateTitle() in that window published a partial [precent:] (the vaultbleed "X not in the recent
// rows" flake). While a load is in flight #p-recent carries data-loading and census.js publishes
// [precent:~loading] / [prow:~loading] instead of a list; a newer call supersedes an older one.
let recentGen = 0;
async function loadRecent() {
  const ul = $("p-recent"), gen = ++recentGen;
  ul.dataset.loading = "1";
  let ps;
  try { ps = await inv("recent_vaults"); }
  catch (e) { if (gen === recentGen) delete ul.dataset.loading; throw e; }
  if (gen !== recentGen) return;           // a newer loadRecent owns the list
  const frag = document.createDocumentFragment();
  for (const p of ps) {
    const li = document.createElement("li");
    li.innerHTML = "<b></b><span></span>";
    li.querySelector("b").textContent = base(p);
    li.querySelector("span").textContent = p;
    li.onclick = () => openVault(p, true);  // boot picker: bind; open window: SWITCH (new process)
    if (vaultPath) {                         // vaultbleed: "open in new window" keeps this one
      const nw = document.createElement("button");
      nw.className = "p-newwin"; nw.title = "Open in new window"; nw.textContent = "⧉";
      nw.onclick = e => { e.stopPropagation(); openVault(p, false); };
      li.appendChild(nw);
    }
    frag.appendChild(li);
  }
  ul.replaceChildren(frag);
  delete ul.dataset.loading;
  if (vaultPath) { try { updateTitle(); } catch (_) {} }   // brand: publish [precent:] once the rows exist (async); never at the boot picker, whose window must stay untitled by the census
}
async function browseTo(p) {
  const dirs = await inv("list_dirs", { path: p });
  bpath = p;
  $("p-path").value = p;
  const ul = $("p-dirs");
  ul.innerHTML = "";
  const up = document.createElement("li");
  up.textContent = "..";
  up.onclick = () => browseTo(bpath.replace(/\/[^/]+\/?$/, "") || "/");
  ul.appendChild(up);
  for (const d of dirs) {
    const li = document.createElement("li");
    li.textContent = d + "/";
    li.onclick = () => browseTo((bpath === "/" ? "" : bpath) + "/" + d);
    ul.appendChild(li);
  }
}
async function enterMode(m) {
  pmode = m;
  $("p-actions").style.display = "none";
  $("p-sub").hidden = false;
  $("p-name").hidden = m !== "create";
  $("p-go").textContent = m === "create" ? "Create vault" : "Open this folder";
  $("p-gonew").hidden = !vaultPath;          // vaultbleed: open/create in a NEW window, keep this one
  $("p-gonew").textContent = m === "create" ? "Create in new window" : "Open in new window";
  $("p-err").textContent = "";
  await browseTo(await inv("home_dir"));
  (m === "create" ? $("p-name") : $("p-path")).focus();
  if (vaultPath) { try { updateTitle(); } catch (_) {} }   // item 14: publish [pbtn:] for the sub-mode buttons (never at the boot picker)
}
$("p-create").onclick = () => enterMode("create");
$("p-open").onclick = () => enterMode("open");
$("p-back").onclick = showPicker;
$("p-recent").addEventListener("scroll", () => { if (vaultPath) { try { updateTitle(); } catch (_) {} } }, { passive: true });   // item 14: [prow:] follows the list scroll
$("p-close").onclick = () => { $("picker").hidden = true; try { updateTitle(); } catch (_) {} };   // bug-ui #14: the census (window title) drops [precent:] with the picker, as the Esc path does
$("p-path").onkeydown = e => { if (e.key === "Enter") browseTo($("p-path").value.trim()); };
$("p-name").onkeydown = e => { if (e.key === "Enter") $("p-go").click(); };
/* vaultbleed A — ONE VAULT PER PROCESS. The boot picker (no vault yet) binds
   the picked vault ONCE and enters it. Once a vault is open this window never
   changes vault: every other vault opens in a NEW PROCESS (open_vault_window).
   replace=true is "switch": flush every buffer + the layout into THIS vault,
   then the backend spawns the new process and exits this one. On a refused
   spawn nothing was lost (the flush is harmless) and the window stays. */
async function openVault(p, replace) {
  $("p-err").textContent = "";
  if (!vaultPath) {
    try { vaultPath = await inv("pick_vault", { path: p }); }
    catch (err) { $("p-err").textContent = String(err); return; }
    $("picker").hidden = true;
    await enterVault();
    return;
  }
  // vbswitch: inert BEFORE the flush. It used to be set after leaveVault
  // returned, so a key that landed during the flush awaits armed a save in a
  // process that was about to exit. And a flush that failed now stops the
  // switch: this window stays, the edit stays in its buffer, banner up.
  if (replace) {
    document.body.inert = true;
    const lvSp = otel.begin("vault_leave", {});   // perfhunt: switch, this window's half (flush); the handoff is the backend's [vaultwin] ms
    const lost = await leaveVault();         // F2: A's bytes on A's disk BEFORE this process exits
    otel.end(lvSp, { lost: lost.length }); otel.flush();   // ship it now: this process exits at the handoff
    if (lost.length) {
      document.body.inert = false;
      console.error("[vaultwin] switch refused: unsaved " + lost.join(", "));
      $("p-err").textContent = "Not switching: " + lost.join(", ") + " could not be saved to this vault (see the banner). This window stays open with the edit.";
      return;
    }
  }
  // item 14: a switch resolves only once the NEW window is shown at our rect
  // and painted (the backend then exits this process). Until then this window
  // stays on screen but takes no input: an edit typed now would land after
  // the flush above and die with the process.
  try { await inv("open_vault_window", { path: p, replace }); }
  catch (err) { document.body.inert = false; $("p-err").textContent = String(err); return; }
  $("picker").hidden = true;
}
async function pickerGo(replace) {
  let p = bpath;
  if (pmode === "create") {
    try {
      if (!vaultPath) {                      // boot picker: create AND bind, once
        vaultPath = await inv("create_vault", { parent: bpath, name: $("p-name").value });
        $("picker").hidden = true;
        await enterVault();
        return;
      }
      p = await inv("create_vault_dir", { parent: bpath, name: $("p-name").value });
    } catch (err) { $("p-err").textContent = String(err); return; }
  }
  await openVault(p, replace);
}
$("p-go").onclick = () => pickerGo(true);
$("p-gonew").onclick = () => pickerGo(false);
/* item 14: a window started by a switch is created HIDDEN at the old window's
   rect (main.rs). Once the vault is entered: show it, let two frames paint,
   then tell the old window it may exit (switch_ready). A no-op in the backend
   for every other window. */
async function switchReveal() {
  try {
    await inv("switch_show");
    await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
    await inv("switch_ready");
  } catch (e) { /* the backend fallback reveals it anyway */ }
}
async function enterVault() {
  // vaultbleed: entered ONCE per process — there is no previous vault to tear
  // down (the session-replace path died with the in-process switch).
  if (state) throw new Error("enterVault: this process already has a vault");
  $("vswitch").innerHTML = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z"/></svg>' + base(vaultPath);
  bmFolds = new Set();               // collapseall: folds are per vault (R6)
  await lsLoad();                    // treefold: this vault's persisted folds, before the first tree render
  bootStep();                        // #281: each boot stage below restarts the reveal's stall window
  feCaFlag = "E"; bmCaFlag = "C";    // collapseall Q5: the empty-pane label flags start where Obsidian's do
  // R28.7: read the layout BEFORE the first render. renderLayout -> updateTitle
  // -> wsTouch arms a 400ms write, so reading later would race a write of the
  // empty boot layout over the file we came here to restore.
  const wdoc = await wsRead();
  bootStep();
  const g = mkGroup();               // M6: one group, wrapped in a one-leaf split tree
  state = { root: { dir: "row", children: [g], fractions: [1] }, focused: null };
  renderLayout();
  focusGroup(g);
  hideAc();
  edtBad = Ed.selfTest();            // R17: renderer + token map invariants -> [edt:] census
  await loadVaultCss();              // themefs R3: the vault's own snippet CSS, before first paint of a note
  bootStep();
  if (window.Props) await Props.load();   // #119: Properties in document + types.json, before the first note shows its block
  await refreshTree();
  bootStep();
  await refreshBm();                 // R9.4: menu label needs the cache early
  const names = await inv("list_notes");
  bootStep();
  // R28.7 / R28.13: the restore, or — if there is no file, it is corrupt, or
  // nothing in it survived the degrade rule — the ordinary first-launch path.
  // Both land on a usable window; that is the whole point of R28.13.
  if (!await wsApply(wdoc, names, true)) {
    if (names.length) await openInTab(names[0], "boot");
    else renderTabs(g);
  }
  // #242: the layout is in — from here a group without tabs is stock's empty "New tab" leaf (an empty
  // vault, or a restored empty leaf), painted with its empty state
  leafBoot = true;
  bootStep();
  for (const h of groups()) if (!h.tabs.length) await loadActive(h);
  wsmRefresh();                      // #94: the saved layouts of THIS vault, for the census and the manager (unawaited)
  perf.mark("boot", 0, { notes: names.length });   // perf: page start -> vault ready (first note rendered)
  Ed.fontWarm(fg());   // perfslow: the live preview's faces are built in idle time after boot, not inside the first note open that shows them
  switchReveal();   // item 14: a switch-started window shows itself only now, at the old window's rect
  // #281 startup reveal: a vault-boot window is HIDDEN until here — layout, vault theme + snippets,
  // tree and restored tabs are in, so the first frame the user sees is the whole workspace, not
  // the parts arriving one by one. Unawaited, nothing after it waits on it. Community plugins load
  // AFTER (below, unawaited): they never hold the reveal, and the backend shows the window anyway
  // at reveal::FALLBACK if this line is never reached (a throw above, a stalled webview).
  inv("boot_reveal").catch(() => {});
  // issue #115: the Daily notes core plugin reads the vault's core-plugins.json + daily-notes.json (on/off, options),
  // then autorun opens today's note — after the boot mark and the reveal, before community plugins load (Calendar /
  // Periodic Notes find instance.options filled)
  if (DN) { try { await DN.boot(); } catch (e) { console.error("[daily-notes] boot:", e); } }
  // goal fh098: File recovery reads core-plugins.json + file-recovery.json (on/off, interval, history length)
  if (FR) { try { await FR.boot(); } catch (e) { console.error("[file-recovery] boot:", e); } }
  // plugin-loader: enabled community plugins load once the vault is on screen (after the boot
  // mark), unawaited. Restricted mode (the default) = one plugins_state call, no plugin code.
  if (window.__osPluginHost && __osPluginHost.boot) __osPluginHost.boot(vaultPath);
}
/* ---------- R11 external edits (backend watcher -> `vault-changed`) ---------- */
// tab.base = the bytes we last loaded from / saved to disk. bufOf(g) = the
// editor model with an open lp raw row folded in (no side effects), so
// dirty == bufOf(g) !== base even while the raw row is still being typed in.
// typing: base is the bytes WRITTEN, never "the model after the write". The
// model keeps moving while read_note/write_note are in flight; a BackSpace that
// landed there made base = written minus its last char, and the next save read
// the disk as "base + 1 char" = an R11.3 external append and put the deleted
// letter back at the end (docs/typing/cause.md). `t` is the tab that was
// written, captured before the awaits, so a tab switch cannot misattribute it.
function setBase(t, written) {
  if (t && !t.kind) t.base = written;
}
/* F1 probe: the focused tab holds bytes that are NOT on disk. A failed save
   must leave this token standing (setBase is skipped) — that is the whole
   difference between "retried next keystroke" and "silently discarded". */
function dirtyTok(buf) {
  const g = fg(), t = g && g.active >= 0 ? g.tabs[g.active] : null;
  return t && !t.kind && t.base !== undefined && buf !== t.base ? " [dirty:1]" : "";
}
function bufOf(g) {          // R17: the model IS the buffer (g.editor is its mirror)
  return g.view && g.view.lines ? Ed.text(g) : g.editor.value;
}
// R11.3 AT SAVE TIME. Every write of the active note goes through here.
// Under R17 the model saves on a 250ms debounce while you type (the old design
// only wrote when the caret LEFT the raw row), so our write can now land inside
// the watcher's 1s tick and silently clobber an external append that reached
// disk first. Compare disk against the tab's base and apply the SAME merge rule
// as onVaultChanged before writing: an external append on top of our base is
// folded in (buf + tail), anything else keeps the buffer. One read per debounced
// save — never on the keystroke path.
// typing: one save at a time per group. Two overlapping saves (debounce +
// flushSave) could land their writes and their setBase in either order,
// leaving base != disk — the same resurrect class as above. Chained, every
// save reads the disk the previous one wrote.
// tab-dataloss: every save in flight is ALSO tracked process-wide — a pane
// close drops its group (and g.saveQ with it) while the write is still on the
// wire, and a quit must still wait for it (quitFlush).
const savesInFlight = new Set();
function saveBuf(g) {
  const p = (g.saveQ || Promise.resolve()).then(() => saveBuf1(g));
  const q = p.catch(() => false);
  g.saveQ = q;
  savesInFlight.add(q);
  q.then(() => savesInFlight.delete(q));
  return p;
}
async function saveBuf1(g) {
  const n = curOf(g);
  if (!n) return false;
  const t = g.active >= 0 ? g.tabs[g.active] : null;
  let buf = bufOf(g);
  if (t && !t.kind && t.base != null) {
    const disk = await inv("read_note", { name: n });
    if (disk !== t.base && disk !== buf) {
      // editsync (098): a three-way merge (base / buffer / disk); an external append is the R11.3 case of it
      const merged = EdSync.merge3(t.base, buf, disk).text;
      // F1 x R11.3: reloadInPlace sets base = the text we are ABOUT to write.
      // If the write then fails, base == buf and the tab reads CLEAN — the
      // exact loss F1 is about, reintroduced through the merge path. base
      // means "the bytes we last saw on disk", so put the DISK bytes there:
      // correct on failure (dirty, and the next merge still sees the append
      // as an append), and overwritten by setBase below on success. Passed
      // INTO reloadInPlace: assigned after its await, base == buf for the
      // whole render (that render publishes the census) = a dirty tab read clean.
      if (merged !== buf) { await reloadInPlace(g, merged, disk); buf = merged; }
    }
  }
  if (!await saveNote(n, buf)) return false;   // F1: a failed save leaves the tab DIRTY, banner up
  setBase(t, buf);
  // editsync (098): every other open editor of this note (split pane, other group, background tab)
  // follows the bytes just written — one undo step there, unsaved typing there merged, not dropped
  // (the merged saves are NOT awaited: one of them may follow back into g, whose save queue is this call)
  if (t && !t.kind) { const dg = await EdSync.follow(n, buf, g.view); for (const h of dg) EdSync.saveMerged(h, n, true).catch(e => console.error("[editsync]", e)); }
  return true;
}
// R11.2: replace the ACTIVE tab's text in place — caret line/col + scroll kept
// `base` = the disk bytes the tab holds once the new text is in (default: the
// text itself = clean). Set in the SAME synchronous step as the text, BEFORE the
// render: lpRender/preview publish the census (updateTitle), and callers that set
// base only after this await (saveBuf1, onVaultChanged, undoCloseTab) left a
// window where a dirty tab read base == buffer, CLEAN, while its save was in
// flight or about to fail (pviews-dloss: dloss F1xR11.3 caught that snapshot).
// A dirty tab never reads clean, not for one paint.
async function reloadInPlace(g, text, base = text) {
  const t = g.tabs[g.active];
  const c = g.lpActive ? Ed.caret(g) : null;   // R17: caret survives the reload
  Ed.setText(g, text); t.base = base;
  if (t.mode === "reading") await preview(g);
  else await lpRender(g, c ? c.l : -1, c ? c.c : 0);   // dirty rows only
  updateStatus(g);
}
// remove a tab WITHOUT flushing (R11.4: the file is gone; a flush would resurrect it)
// — but NOT without the bytes: whatever was typed inside the debounce is parked
// in the undo-close buffer (ucPush) before the timer dies, so "cannot write it
// back" stops meaning "throw it away". Ctrl+Shift+T returns it.
// tabclose: `cause` is external-delete or external-rename — the watcher is the
// ONLY caller, and which of the two it is decides the whole diagnosis (S1 vs
// S2/S3), so it is not inferred here, it is passed in by the caller that knows.
async function dropTab(g, i, cause, via) {
  const t = g.tabs[i];
  // The dirty read must happen BEFORE clearTimeout: this is the exact line
  // where the pending save dies, and the log line is the only record that
  // anything was in flight when it did.
  const wasDirty = i === g.active && !t.kind ? bufOf(g) !== t.base : false;
  // THE F-CLASS FIX (criterion 4). The bytes cannot go to DISK here — the file
  // is gone and writing it back is the resurrect R11.4 exists to forbid — so
  // they go to the undo-close buffer, which is the one place the user can ask
  // for them back (Ctrl+Shift+T). Read the buffer BEFORE the timer dies, for
  // the same reason `wasDirty` is read here: two lines down there is nothing
  // left to read. A CLEAN tab parks its name only; there is nothing at risk.
  const rescued = wasDirty ? bufOf(g) : null;
  if (!t.kind) ucPush(t.name, rescued, cause || "external-delete");
  tabGone(cause || "external-delete", t,
    { dirty: wasDirty, flushed: false, preserved: rescued != null, via: via || "dropTab", tabsLeft: g.tabs.length - 1 });
  if (i === g.active) { clearTimeout(g.saveT); g.saveT = null; g.lpActive = null; }
  unlinkTab(g, g.tabs[i], true);    // R13.4
  dropView(g.tabs[i]);
  g.tabs.splice(i, 1);
  if (!g.tabs.length && groups().length > 1) return collapseGroup(g, "dropTab");
  if (g.active >= g.tabs.length) g.active = g.tabs.length - 1;
  else if (i < g.active) g.active--;
  await loadActive(g);
}
let vcCount = 0;                               // census [vc:N] — events handled
async function onVaultChanged(c) {
  vcCount++;
  // tabclose: `gone` used to be one undifferentiated Set, so the log could not
  // tell a DELETE from a rename the watcher paired by content (S2) — which is
  // the single most important bit in this whole investigation. Keep the causes
  // apart from here down.
  const renamedFrom = new Set(c.renamed.map(r => r[0]));
  const gone = new Set([...c.removed, ...renamedFrom]);
  const mod = new Set(c.modified);
  for (const g of groups()) {
    for (let i = g.tabs.length - 1; i >= 0; i--) {   // R11.4: delete/rename closes the tab
      const t = g.tabs[i];
      if (!t.kind && gone.has(t.name))
        await dropTab(g, i, renamedFrom.has(t.name) ? "external-rename" : "external-delete", "onVaultChanged#" + vcCount);
    }
    for (const x of g.tabs) if (!x.kind && x !== g.tabs[g.active] && mod.has(x.name)) x.stale = true;  // R20: retained views re-read on switch (EdSync.follow clears it for a view it updated)
  }
  // editsync (098): every open editor of a changed note (active, split, background) follows the disk
  // as ONE undo step; a dirty one gets the three-way merge (never loses typed text, R11.3), its merged
  // buffer is saved at once with the "merging changes" notice. Replaces the reloadInPlace (fresh state,
  // no undo) of the active tab and the re-read-on-switch of background tabs.
  const openMod = new Set();
  for (const g of groups()) for (const x of g.tabs) if (!x.kind && mod.has(x.name) && x.view && x.view.loaded) openMod.add(x.name);
  for (const n of openMod) {
    let ext;
    try { ext = await inv("read_note", { name: n }); } catch (e) { continue; }
    const dg = await EdSync.follow(n, ext, null);
    for (const h of dg) await EdSync.saveMerged(h, n);
  }
  await refreshTree();
  await refreshBm();
  for (const g of groups()) if (g.graphOn && g.graphRefresh) await g.graphRefresh();
  if (rightOpen) rSchedule();
  updateTitle();
}
TAURI.event.listen("vault-changed", e => onVaultChanged(e.payload));
TAURI.event.listen("vault-css-changed", e => onVaultCssChanged(e.payload));  // themefs item 6: hot reload
TAURI.event.listen("security-webgl", () => window.opensidianGraphGl());   // #144 toggle 5: security_set moved the effective WebGL value
TAURI.event.listen("security-clip", e => say(String(e.payload || ""), "secclip"));   // #144 toggle 9: the native gate swallowed a clipboard key / middle-click
// R31.1: a real OS drop arrives here, from Rust, never from a DOM drop event.
// osdrop: the payload is [offer, x, y] (xdnd.rs), x/y physical px in the webview; #280: the
// offer is {ticket, names} — a one-shot ticket attach_files consumes, never the paths
TAURI.event.listen("drop-files", e => { const p = e.payload || []; attachDrop(p[0] || {}, { x: p[1], y: p[2] }); });
/* tab-dataloss: QUIT FLUSHES. The window close (button, Alt+F4, WM) and SIGTERM
   no longer destroy the page with a debounce timer still armed: the backend
   holds the quit and sends "app-quit" (main.rs QUIT_EVENT); this flushes every
   group exactly as a vault switch does (leaveVault: buffers, layout, folds),
   then waits for every write still in flight — including one a tab or pane
   close started a moment ago, whose group may already be gone — and only then
   tells the backend it may exit. The backend bounds the wait (QUIT_GRACE), so
   nothing here can make the app unkillable. Armed only after the listener is
   up (quit_arm): before that a close behaves as it always did. */
let quitting = false;
async function quitFlush(why) {
  if (quitting) return;
  quitting = true;
  let lost = [];
  try { lost = await leaveVault(); } catch (e) { /* flush what can be flushed; exit regardless */ }
  try { while (savesInFlight.size) await Promise.all([...savesInFlight]); } catch (e) { /* each one already ate its error */ }
  console.log(`[quit] ${why}: flushed, dirty=${lost.length}`);
  inv("quit_ready", { dirty: lost.length }).catch(() => {});
}
TAURI.event.listen("app-quit", e => quitFlush(e.payload || "quit")).then(() => inv("quit_arm")).catch(() => {});
/* plug-val G1: window.close() closes the app window as in stock (obsidian-git "commit-and-sync and
   close" calls it). The webview's own close only blanks the page and leaves the window up, and the
   page has no window-close permission (capabilities: core:default), so this takes the close
   button's path (win_close): CloseRequested, then the quit flush above. */
window.close = () => { inv("win_close").catch(e => console.error("[window.close]", e)); };

$("vswitch").onclick = showPicker;
/* settings-gear (#29): the gear beside the vault switcher opens Settings — the SAME path as the
   Settings command / Ctrl+, (cmdSettings, so the R30.12 open timing holds). A native <button>:
   Tab reaches it, Enter / Space press it. It only ever OPENS (the modal covers it while open). */
$("sgear").innerHTML = svgIcon("lucide-settings");   // #130: the one gear source (SVG_ICON), same glyph as the graph card
$("sgear").onclick = () => { if (!settingsOpen) cmdSettings(); };
$("sgear").addEventListener("focus", () => updateTitle());   // f= is read off the DOM: publish it when it changes
$("sgear").addEventListener("blur", () => updateTitle());
/* [sgear:<visible 0|1>|x,y,w,h|bar=x,y,w,h|nm=<name right edge>,<ell|fit>|f=<focused 0|1>] — the gear's
   painted rect, the vault bar's rect it must sit inside, where the vault name stops (must be <= the
   gear's left edge) and whether it is ellipsized, and DOM focus (the keyboard path). */
function sgearTok() {
  const g = $("sgear"), b = $("vbar"), n = $("vswitch");
  if (!g || !b || !n) return "";
  const R = e => { const r = e.getBoundingClientRect(); return [r.x, r.y, r.width, r.height].map(Math.round).join(","); };
  const r = g.getBoundingClientRect(), vis = r.width > 0 && r.height > 0 && getComputedStyle(g).visibility !== "hidden" ? 1 : 0;
  return " [sgear:" + vis + "|" + R(g) + "|bar=" + R(b) + "|nm=" + Math.round(n.getBoundingClientRect().right) + "," + (n.scrollWidth > n.clientWidth ? "ell" : "fit") +
    "|f=" + (document.activeElement === g ? 1 : 0) + "]";
}

(async () => {
  bootStep();                    // #281: the page's scripts are in
  await bootTheme();             // the root attribute is set synchronously inside
                                 // (system default), then the STORED choice replaces
                                 // it — one call site decides the boot theme.
                                 // (item 8: bootPalette's second axis is gone; the
                                 // vault's own cssTheme is applied by loadVaultCss
                                 // when a vault opens, which is where it belongs —
                                 // a theme is a property of the vault, not the app.)
  SAVE_MS = await inv("save_debounce_ms").catch(() => 250);   // F2 smoke hook
  const sw = await inv("get_sidebar_w").catch(() => null);   // ux-4
  if (sw >= 150) $("side").style.width = Math.min(600, sw) + "px";
  const rt = await inv("get_rside_tab").catch(() => null);   // rsidebar
  bootStep();
  await hkLoad();                                             // R14 custom hotkeys
  await setRTab(RPANES[rt] ? rt : "bl", false);
  bootStep();
  // vaultarg (README §5): a rejected `opensidian <dir>` argument is shown ONCE —
  // the notice banner when a vault opened, the picker's error line otherwise.
  // textContent only (say / p-err), never HTML.
  bootNote = await inv("boot_notice").catch(() => null);
  vaultPath = await inv("vault_get");
  if (vaultPath) await enterVault(); else showPicker();
  if (bootNote) { if (vaultPath) say(bootNote, "vaultarg"); else {
    // the BOOT picker's window stays untitled by the census (no 'panes:', see
    // loadRecent) — so the reason is published as "opensidian [vault:-]
    // [vargerr:...]" only, never the pane census
    $("p-err").textContent = bootNote; const pt = CENSUS_ON ? "Opensidian" + vargTok() : "Opensidian"; /* census-gate */ document.title = pt; pushTitle(pt); } }
  // R30 / T2: the table AND the nav DOM are warmed off the open path — the nav is
  // 19 entries that never change, so building it at boot into the hidden modal
  // takes the only unavoidable DOM work out of the open keystroke. The pane stays
  // lazy (105 rows are never all built), which is the half that actually scales.
  smodelPrefetch().then(buildSettingsNav, () => {});
})();


/* ---------- R14 Settings modal (Ctrl+,) — Hotkeys page. Layout is fixed-size
   (900x600 at 190,100 on the 1280x800 smoke screen, 32px rows) so the smoke
   can click chips by coordinate. census [modal:settings] [hk:<rows>]
   [hkrec:<id>] while recording, [hkc:N] conflicting commands. ---------- */
let settingsOpen = false, hkChip = "all", hkRec = null, hkInfo = "";
/* R30 (feedback #19): the nav tree and the row lists are a DATA TABLE in Rust
   (src-tauri/src/settings.rs = the black-box recon transcript of Obsidian 1.13.7).
   The frontend authors NO structure: it fetches `settings_model` once and
   renders it. Prefetched at boot, so opening the modal does synchronous work
   only — T2's 100 ms first-paint ceiling has no round trip inside it.
   NAV IS EAGER (19 entries, built once per session), PANE IS LAZY: only the
   selected pane exists in the DOM, so 105 rows are never all built at once. */
let SMODEL = null, SMODELP = null, sPane = "hotkeys";
function smodelPrefetch() {
  if (!SMODELP) SMODELP = inv("settings_model").then(m => (SMODEL = m), e => { SMODELP = null; throw e; });
  return SMODELP;
}
function cmdSettings() {
  if (!settingsOpen) sfpT0 = performance.now();   // R30.12: t0 is the OPEN request, not the paint
  settingsOpen ? closeSettings() : openSettings();
}
/* ---------- R30.12 PERF: open-keystroke -> first paint of the modal ----------
   T2's ceiling is 100 ms and the brief says measure it, do not assume it. Same
   rAF -> task pattern as Ed.cmEnd (ui/editor.js:614) so the number is
   comparable with [cm:] and otel's key_to_paint wall_ms: t0 is taken in
   cmdSettings (the command the keystroke dispatches, before any DOM work), t1
   inside a task queued from the frame that carries the modal — i.e. after the
   frame is committed, not merely after the DOM is mutated.
   Published as [sfp:<last>/<max>/<avg>/<n>] while the modal is open, so the
   `settings` smoke phase reads it out of the window title instead of trusting
   a claim in a doc. [sfpw:<last>/<max>] is the same span WITHOUT the frame
   wait — the synchronous build cost, which is the part this code owns. The
   smoke host is a 4-vCPU VM running three goals with software GL, where the
   compositor alone can stall a frame for half a second; separating the two
   numbers is what keeps a host stall from reading as a slow modal, and what
   makes the slow modal (were it ever slow) impossible to hide behind one. */
let sfpT0 = -1, sfpMs = -1, sfpMax = 0, sfpN = 0, sfpSum = 0, sfpW = -1, sfpWMax = 0;
function sfpEnd() {
  if (sfpT0 < 0) return;
  const t0 = sfpT0; sfpT0 = -1;
  sfpW = Math.round((performance.now() - t0) * 100) / 100;   // work only: DOM built, frame not yet committed
  if (sfpW > sfpWMax) sfpWMax = sfpW;
  requestAnimationFrame(() => setTimeout(() => {
    const ms = Math.round((performance.now() - t0) * 100) / 100;
    sfpMs = ms; sfpN++; sfpSum += ms;
    if (ms > sfpMax) sfpMax = ms;
    if (typeof otel !== "undefined" && otel.span)
      otel.span("settings_open", { tabs: SMODEL ? SMODEL.nav.length : 0, rows_built: sRowsShown }, ms);
    updateTitle();
  }, 0));
}
/* [set:<tabs>/<rows>/<enabled>] — the DATA TABLE's own counts (R30.14), so a
   row silently added, dropped or flipped to enabled moves a number the gate
   asserts. [spane:<id>/<rows>/<enabled>] is the pane currently BUILT, which is
   how the phase proves a nav click actually swapped the pane (OCR alone cannot
   distinguish "clicked" from "painted the same pane again"). */
/* THE PALETTE CONTROL'S CENSUS TOKEN IS GONE (themeone item 7 / C1). A
   `spal` token used to publish the PALETTE dropdown's measured rect on
   Appearance > Current community themes. That control is deleted — not
   hidden, not disabled: there is no second theme control to click, so there
   is no geometry to publish and no token to read. The ONE theme control
   publishes svtTok below, and a census carrying exactly one such control
   token is how criterion 1 is asserted without OCR. The old token's name is
   deliberately not written out here in its bracketed form: criterion 1 is
   checked by grepping this tree for it, and a comment that spells it would
   answer that grep with a line about its own absence. */
/* [svt:<centre x>,<centre y>,<label>] — the vault-theme picker's control
   (Appearance ▸ Themes, themefs R5), and since themeone item 7 the ONLY theme
   control the pane publishes: the phase that proves the picker must CLICK its
   measured rect and assert the shown label without OCR. */
function svtTok() {
  const d = document.getElementById("svtheme");
  if (!d) return "";
  const b = d.getBoundingClientRect();
  const lbl = String(d.textContent || "").replace(/[[\]|]/g, "").slice(0, 40);
  return " [svt:" + Math.round(b.left + b.width / 2) + "," +
         Math.round(b.top + b.height / 2) + "," + lbl + "]";
}
/* [ssn:<centre x>,<centre y>,<label>] — the CSS-snippets control (Appearance
   ▸ CSS snippets, themefs R3), published like [svt:] and for the same
   reason: the phase that proves the toggle must CLICK the control's measured
   rect and assert its live "<n> enabled" label without OCR.
   (A third token of this shape used to sit beside them for the palette
   dropdown; it went with the control in themeone item 7, and its name is not
   spelled here on purpose — C1 is checked by grepping this tree for it.) */
function ssnTok() {
  const d = document.getElementById("ssnips");
  if (!d) return "";
  const b = d.getBoundingClientRect();
  const lbl = String(d.textContent || "").replace(/[[\]|]/g, "").slice(0, 40);
  return " [ssn:" + Math.round(b.left + b.width / 2) + "," +
         Math.round(b.top + b.height / 2) + "," + lbl + "]";
}
/* setcenter R3 — the settings modal's PUBLISHED geometry, one census line of
   its own (ui/census.js), emitted only while settings is open. Every phase
   that clicks inside the box reads these instead of a literal pixel, so the
   box can move (centred, viewport-relative, R1) without a phase noticing.
     [sbox:x,y,w,h]   #sbox's rect                    (A2 asserts its margins)
     [snav:x,y,w,h]   #snav, the scrolling nav column (OCR crop, wheel target)
     [snavb:r,g,b]    #snav's computed border-right-color, the colour its
                      last column paints (a theme sets it, the gate reads it)
     [srow1:ctlx,cy,bodyx]   rows panes: the first .srow's control-cell centre
                      x, its centre y, and its body (.sinfo) centre x
     [shkf:cx,cy]     Hotkeys: the filter input
     [shkc:cx,cy,fx]  Hotkeys: the Conflicts chip (only while it is shown);
                      fx = a fill-only x: mid left padding, no glyph ink
     [shk<N>:x,y,w,h,addx,rsx,xx]   Hotkeys rows 1-2: the row rect, then the
                      centre x of its add ⊕, restore ↺ and LAST chip's ✕
                      (0 = no chip); the centre y is y+h/2
   All rounded getBoundingClientRect, i.e. viewport px == screen px for the
   gate's window at +0+0. */
function sgeoTok() {
  if (!settingsOpen) return "";
  const R = el => el ? el.getBoundingClientRect() : null;
  const cx = b => Math.round(b.left + b.width / 2), cy = b => Math.round(b.top + b.height / 2);
  const rc = b => Math.round(b.left) + "," + Math.round(b.top) + "," + Math.round(b.width) + "," + Math.round(b.height);
  const sb = R($("sbox")), nv = R($("snav"));
  let t = " [sbox:" + rc(sb) + "] [snav:" + rc(nv) + "]";
  const nb = $("snav") ? (getComputedStyle($("snav")).borderRightColor.match(/\d+(\.\d+)?/g) || []).slice(0, 3).join(",") : "";
  if (nb) t += " [snavb:" + nb + "]";
  const row = document.querySelector("#spage .srow");
  if (row) {
    const rb = R(row), cb = R(row.querySelector(".sctl")) || rb, ib = R(row.querySelector(".sinfo")) || rb;
    t += " [srow1:" + (cb === rb ? Math.round(rb.right - 50) : cx(cb)) + "," + cy(rb) + "," + cx(ib) + "]";
  }
  const f = $("hkfilter");
  if (f && f.isConnected) {
    t += " [shkf:" + cx(R(f)) + "," + cy(R(f)) + "]";
    const cc = document.querySelector("#hkchips .hkchip.conf");
    if (cc) { const b = R(cc); t += " [shkc:" + cx(b) + "," + cy(b) + "," + Math.round(b.left + parseFloat(getComputedStyle(cc).paddingLeft) / 2) + "]"; }
    const rows = document.querySelectorAll("#hklist .hkrow");
    for (let i = 0; i < 2 && i < rows.length; i++) {
      const xs = rows[i].querySelectorAll(".hkx");
      t += " [shk" + (i + 1) + ":" + rc(R(rows[i])) + "," + cx(R(rows[i].querySelector(".hkadd"))) + "," +
           cx(R(rows[i].querySelector(".hkrestore"))) + "," + (xs.length ? cx(R(xs[xs.length - 1])) : 0) + "]";
    }
  }
  return t;
}
/* [snavl:<child>|<child>|...] (goal/noplugins) — #snav's RENDERED children in
   DOM order, while settings is open: a group heading as "H=<text>", an entry as
   its text, anything else (a separator, a stray node) as "?<className>"; spaces
   become "_". It is read off the DOM, not the model, so the phase sees exactly
   what the nav paints: which entries exist, which headings head them, and
   whether a heading (or a dangling separator) is left with nothing under it. */
function snavlTok() {
  if (!settingsOpen) return "";
  const n = $("snav");
  if (!n) return "";
  const out = [];
  for (const c of n.children) {
    const t = String(c.textContent || "").trim().replace(/[[\]|]/g, "").replace(/\s+/g, "_");
    if (c.classList.contains("snavh")) out.push("H=" + t);
    else if (c.classList.contains("snavi")) out.push(t);
    else out.push("?" + (c.className || c.tagName.toLowerCase()));
  }
  const a = document.activeElement;
  const f = a && a.classList && a.classList.contains("snavi") ? a.dataset.pane :
            a ? (a.tagName.toLowerCase() + (a.id ? "#" + a.id : "")) : "-";
  return " [snavl:" + out.join("|") + "] [snavf:" + f + "]";
}
/* [snavf:] = where keyboard focus sits while settings is open (pane id of a focused
   nav entry, else tag#id). Instrument only: repaint the census on focus moves so a
   phase can assert keyboard navigation of the nav. */
document.addEventListener("focusin", () => { if (settingsOpen) updateTitle(); });
/* [sqf:<centre x>,<centre y>,<on 1|0>] — the Quick font size toggle (Appearance
   ▸ Font, fontwheel REQ-1), published like [ssn:] so the phase clicks its
   measured rect and reads its drawn state. */
function sqfTok() {
  const d = document.getElementById("sqfs");
  if (!d || !d.isConnected) return "";
  const b = d.getBoundingClientRect();
  return " [sqf:" + Math.round(b.left + b.width / 2) + "," + Math.round(b.top + b.height / 2) + "," +
         (d.classList.contains("on") ? 1 : 0) + "]";
}
function setTok() {
  if (!SMODEL) return "";
  const e = SMODEL.rows.reduce((n, r) => n + (r.enabled ? 1 : 0), 0);
  return " [set:" + SMODEL.nav.length + "/" + SMODEL.rows.length + "/" + e + "]" +
         snavlTok() +
         " [spane:" + sPane + "/" + sRowsShown + "/" + sEnabledShown + "]" +
         svtTok() + ssnTok() + sactTok() + slbTok() + sqfTok() + fontSetTok() + langTok() +
         (window.__osPluginSettings ? __osPluginSettings.tok() : "") +
         (window.__osSecurity ? __osSecurity.tok() : "") +
         (sfpMs >= 0 ? " [sfp:" + sfpMs + "/" + sfpMax + "/" +
                       (Math.round(sfpSum / sfpN * 100) / 100) + "/" + sfpN + "]" : "") +
         (sfpW >= 0 ? " [sfpw:" + sfpW + "/" + sfpWMax + "]" : "");
}
/* goal/cm6-editor obspal/builtins: the settings modal hands the editor back the way the palette does.
   R17 painted its caret whether or not it held DOM focus; CM6 draws .cm-cursor only while the
   editor is focused, so closing settings left a caret-less window and the settings route and
   the Ctrl+P route differed by exactly the 1x39 caret column (pal_same_window, 39 px). Obsidian
   returns focus to the editor when a modal closes: snapshot at open, restore at close. */
let sEdSel = null;
async function openSettings() {
  if (!settingsOpen) {                       // BEFORE anything in the modal takes focus; only an editor that HAD focus gets it back
    const cm = edEditable() && Ed.cm(fg());
    sEdSel = cm && cm.hasFocus ? edSelSnap() : null;
  }
  if (!SMODEL) await smodelPrefetch();   // cold open only (prefetched at boot)
  try { slbOn = !!(await inv("strict_line_breaks")); } catch (err) { slbOn = false; }   // goal/linebreak: disk is the truth
  if (window.Props) try { const pm = String(await inv("props_mode")); if (pm !== Props.mode) { Props.mode = pm; Props.refresh(); } } catch (_) {}   // #119: so is propertiesInDocument
  settingsOpen = true; hkRec = null;
  closeModal();
  $("settings").hidden = false;
  buildSettingsNav();
  showSettingsPage(sPane);
  sfpEnd();        // BEFORE the census: updateTitle walks the whole document for
  updateTitle();   // the R22 overflow probe, and that is the instrument's cost, not the modal's
}
function closeSettings() {
  const r = sEdSel; sEdSel = null;
  settingsOpen = false; hkRec = null; fontPage = null;
  KC.close();                           // keychain-pane: and with the modal
  if (window.__osPluginSettings) __osPluginSettings.close();   // a plugin tab on screen gets its hide()
  /* THE PANE'S OWN MENU GOES WITH IT (goal/theme-1984). Appearance ▸ Themes
     opens a .ctxmenu anchored to a control INSIDE this modal; .ctxmenu is
     position:fixed at z-index 60, so a menu left open when the modal is hidden
     goes on painting over the note, anchored to a control that is no longer on
     screen. Measured: 7005 px of a stray Default/1984 card still floating after
     Esc, which is how the smoke phase found it. */
  closeMenu();
  $("settings").hidden = true;
  edSelRestore(r);
  updateTitle();
}
/* the left nav, Obsidian's order and grouping (Options 1-7; the Core plugins entry and
   group are gone, goal/noplugins; Community plugins + its per-plugin group come back from
   ui/plugins/settings.js, plugin-loader) — built ONCE from the model, never re-created on a tab
   switch: selection is a class toggle, so clicking a nav entry costs one pane
   build and nothing else. */
/* #220 item 5: the settings table stays English DATA (settings.rs); what is PAINTED goes
   through I18N.tk with an id derived from it, the English literal as the fallback:
     nav entry  snav-<pane id>          nav heading  snavh-<slug>
     section    ssec-<slug>             row label    set-<tab>-<slug>   (+ "-desc")
   A label ending in a version number ("Version 0.9.6") drops it from the id and
   passes it as $v, so a release bump is not a new message. i18n.rs's
   settings_strings_are_extracted test pins every derived en message to the model. */
const sRowId = r => "set-" + r.tab + "-" + I18N.slug(String(r.label).replace(/ [0-9][0-9.]*$/, ""));
const sVerArg = r => { const v = / ([0-9][0-9.]*)$/.exec(String(r.label)); return v ? { v: v[1] } : null; };
const sLabelT = r => I18N.tk(sRowId(r), r.label, sVerArg(r));
const sDescT = r => I18N.tk(sRowId(r) + "-desc", r.desc);
const sSecT = s => I18N.tk("ssec-" + I18N.slug(s), s);
function buildSettingsNav() {
  const nav = $("snav");
  if (nav.dataset.built === "1") return;
  nav.innerHTML = "";
  let group = null;
  for (const e of SMODEL.nav) {
    if (e.group !== group) {
      group = e.group;
      const h = document.createElement("div"); h.className = "snavh"; h.textContent = I18N.tk("snavh-" + I18N.slug(group), group);
      nav.appendChild(h);
    }
    const d = document.createElement("div");
    d.className = "snavi vertical-tab-nav-item";   /* #328: stock nav item classes, so theme .vertical-tab-nav-item(.is-active) rules match */
    d.textContent = I18N.tk("snav-" + e.id, e.entry);
    d.dataset.pane = e.id; d.tabIndex = 0;
    d.onclick = () => showSettingsPage(e.id);
    d.onkeydown = ev => { if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); showSettingsPage(e.id); } };
    nav.appendChild(d);
  }
  if (window.__osPluginSettings) __osPluginSettings.nav(nav);   // plugin-loader: Community plugins entry + its per-plugin group
  nav.dataset.built = "1";
}
/* `id` is a pane id from the model ("general", "hotkeys", ...);
   an Obsidian ENTRY NAME is accepted too, so older call sites keep working. */
function showSettingsPage(id) {
  KC.close();                           // keychain-pane: an open add/edit/delete form goes with the pane
  if (window.__osPluginSettings && __osPluginSettings.show(id)) return;   // plugin-loader: "community" / "plg:<id>" panes (ui/plugins/settings.js)
  fontPage = null;                      // fontset: any pane switch leaves the font chooser
  const e = SMODEL.nav.find(n => n.id === id) || SMODEL.nav.find(n => n.entry === id);
  const pane = e ? e.id : "hotkeys";
  sPane = pane;
  for (const d of $("snav").querySelectorAll(".snavi")) { const on = d.dataset.pane === pane; d.classList.toggle("sel", on); d.classList.toggle("is-active", on); }   /* #328: stock active class */
  const pg = $("spage"); pg.innerHTML = ""; pg.className = "";
  const rows = SMODEL.rows.filter(r => r.tab === pane);   // what this pane owes the census
  sRowsShown = rows.length;
  sEnabledShown = rows.filter(r => r.enabled).length;
  /* goal keychain-pane: Keychain is a LIVE pane over secrets_op (ui/keychain.js). Its three
     table rows stay what the census counts ([spane:keychain/3/0]): the table transcribes stock,
     the pane is built by code, the way Hotkeys is. */
  if (pane === "keychain") { KC.build(pg); return updateTitle(); }
  if (pane !== "hotkeys") {
    if (!rows.length) {                     // fallback only: since goal/noplugins every nav pane has rows
      const d = document.createElement("div"); d.className = "sempty";
      d.textContent = (e ? e.entry : pane) + " — nothing to configure yet.";
      pg.appendChild(d);
    } else buildSettingsRows(pg, rows, pane);
    return updateTitle();                   // [spane:] follows the pane that is actually built
  }
  const bar = document.createElement("div"); bar.id = "hkbar";
  const inp = document.createElement("input");
  inp.id = "hkfilter"; inp.placeholder = "Filter..."; inp.spellcheck = false; inp.autocomplete = "off";
  inp.oninput = renderHk;
  const clr = document.createElement("span"); clr.id = "hkclear"; clr.innerHTML = ICON_XCIRC; clr.title = "Clear";
  clr.onclick = () => { inp.value = ""; renderHk(); inp.focus(); };
  bar.append(inp, clr);
  const chips = document.createElement("div"); chips.id = "hkchips";
  const list = document.createElement("div"); list.id = "hklist";
  pg.append(bar, chips, list);
  renderHk();
  inp.focus();
}
/* R30 ROWS — the Options-tab panes, built from the data table, never from HTML.
   Obsidian has no disabled style to copy (recon Q4: where a control does not apply
   Obsidian REMOVES it), so ours is invented ONCE, here, and applied to every row
   the table does not back with a real config key:
     - .dis + aria-disabled="true": it reads as disabled, it is not merely grey
     - the control is a DIV, never a form element — there is no tab stop to take
       away, no default activation to suppress, and no handler is attached
     - pointer-events:none (style.css) so click and hover do nothing either
     - ONE hover string for all of them (SDIS_TITLE), no per-row "coming soon"
   Row geometry (row height per description line, card inset, separator,
   controls at the card's right edge) lives in style.css under R30. The palette stays opensidian's
   dark theme — that delta is recorded in R30. */
const SDIS_TITLE = "Not implemented yet";
/* ACTION rows (goal/settings-general): a row whose control runs an app action
   instead of writing a config key. settings.rs ACTIONS names them (enabled like a
   backed row); every action named there has its handler HERE — pinned by
   settings.rs actions_are_all_handled_by_the_ui. Help opens the project site in
   the system browser through open_external, the same Rust choke point (scheme
   re-checked, xdg-open) the a.ext link gate uses. [sact:<action>:<n>] counts
   presses so a phase can assert the click reached the handler. */
const sOpenExt = url => inv("open_external", { url }).catch(err => say("Open: " + String(err && err.message || err)));
const SACT = {
  help: () => sOpenExt("https://www.opensidian.org"),
  check_updates: (r, d) => sCheckUpdates(d),
};
/* Check for updates (updates.rs update_check): ONE signed-release check per press,
   never in the background. Rust fetches the GitHub release list + SHA256SUMS(.asc),
   verifies the signature against the embedded pinned key(s) AND every release asset
   against the signed sums (#294), and hands back a verdict already worded in the UI
   language; the page only shows it. Under the verdict: the SIGNED sha256 of this
   platform's release file as a sha256sum line (the user checks the download against
   it; the app downloads nothing), then one line per warning (a higher release that
   is unsigned or whose assets do not match). A release link is offered ONLY for
   status "available", and its URL is the one Rust built from the validated tag,
   opened through open_external. [upd:<status>:<latest>] is the census token a
   phase or a drive asserts on. */
let sUpd = null, sUpdBusy = false;
function sCheckUpdates(d) {
  if (sUpdBusy) return;
  const info = d.parentNode && d.parentNode.querySelector(".sinfo");
  if (!info) return;
  let out = info.querySelector(".supd");
  if (!out) { out = document.createElement("div"); out.className = "sdesc supd"; info.appendChild(out); }
  out.textContent = I18N.tk("update-checking", "Checking GitHub for a signed release…");
  sUpdBusy = true; sUpd = { status: "checking", latest: "" }; updateTitle();
  inv("update_check").then(res => {
    sUpd = { status: String(res.status), latest: String(res.latest || "") };
    out.textContent = String(res.text);
    out.dataset.status = sUpd.status;
    if (res.status === "available" && res.url) {
      const a = document.createElement("span"); a.className = "slink supdlink"; a.tabIndex = 0;
      a.textContent = " " + I18N.tk("update-view-release", "View release");
      a.onclick = ev => { ev.stopPropagation(); sOpenExt(String(res.url)); };
      out.appendChild(a);
    }
    if ((res.status === "available" || res.status === "current") && res.sha256 && res.file) {
      const h = document.createElement("div"); h.className = "supdsha";
      h.textContent = String(res.sha256) + "  " + String(res.file);
      out.appendChild(h);
    }
    for (const w of Array.isArray(res.warnings) ? res.warnings : []) {
      const l = document.createElement("div"); l.className = "supdwarn"; l.textContent = String(w);
      out.appendChild(l);
    }
  }).catch(err => {
    sUpd = { status: "error", latest: "" };
    out.textContent = I18N.tk("update-error", "Could not check for updates: " + String(err && err.message || err), { error: String(err && err.message || err) });
    out.dataset.status = "error";
  }).finally(() => { sUpdBusy = false; updateTitle(); });
}
const sactN = {};
function sactCtl(r) {
  const d = document.createElement("div");
  d.className = "sctl button live"; d.dataset.act = r.action;
  const b = document.createElement("span"); b.className = "sbtn"; b.tabIndex = 0;
  b.setAttribute("role", "button");
  b.textContent = r.default_shown === "-" ? r.action : r.default_shown;
  const run = ev => {
    ev.preventDefault(); ev.stopPropagation();
    sactN[r.action] = (sactN[r.action] || 0) + 1;
    SACT[r.action](r, d);
    updateTitle();
  };
  b.onmousedown = ev => ev.stopPropagation();
  b.onclick = run;
  b.onkeydown = ev => { if (ev.key === "Enter" || ev.key === " ") run(ev); };
  d.appendChild(b);
  return d;
}
/* bug-ui census [bui:] (gate phase bugui, GitHub #9 #11 #12 #14) — measurements off the live DOM:
     cur=<bad>/<n>:<first bad>  every enabled clickable in the open Settings modal (button, role=button,
                                .sbtn, .snavi, live rows/dropdowns, ...) and its computed cursor; bad = not pointer
     upd=<cursor>@x,y           the "Check for updates" button: computed cursor + painted centre (client px)
     gen=x,y                    the General nav entry's centre (client px; the phase opens that pane)
     lbl=x,y                    the centre of the Check for updates row's label text (pointer-shape reference)
     sel=<len>,<max>,<n>        the document selection's text length now, the longest seen since the last
                                press in #bmlist, and how many presses that was (#11)
     bmsrc=<n>                  bookmark rows still carrying drag fills (.bmdrop-src/.bmdrop-into)
     pcx= / scx=                the vault picker's close button / Settings' close button, while shown:
                                btn WxH, glyph (svg WxH or "txt"), path d, stroke-width, colour,
                                glyph-centre offset from the button centre, right/top inset in its card */
let buiSelMax = 0, buiPress = 0;
document.addEventListener("selectionchange", () => {
  if (!CENSUS_ON) return;        // census-gate: feeds [bui:sel=] only
  const n = String(getSelection() || "").length;
  if (n > buiSelMax) buiSelMax = n;
});
document.addEventListener("mousedown", e => {
  if (e.target && e.target.closest && e.target.closest("#bmlist")) { buiSelMax = String(getSelection() || "").length; buiPress++; }
}, true);
function buiTok() {
  const vis = e => !!e && e.getClientRects().length > 0, out = [];
  if (vis($("sbox"))) {
    const C = [...$("sbox").querySelectorAll("button, [role=button], .sbtn, .slink[tabindex], .snavi, .fbtn, .fback, .hkbtn, .hkchip, .hkx, #hkclear, .sctl.dropdown.live, .srow.live, .fcand")]
      .filter(e => vis(e) && !e.closest("[aria-disabled=true], .dis"));
    const bad = C.filter(e => getComputedStyle(e).cursor !== "pointer")
      .map(e => (e.id || e.className.toString().split(" ")[0] || e.tagName) + "=" + getComputedStyle(e).cursor);
    out.push("cur=" + bad.length + "/" + C.length + (bad.length ? ":" + bad.slice(0, 4).join(",").replace(/[[\]|]/g, "") : ""));
    const u = document.querySelector('#sbox .sctl[data-act="check_updates"] .sbtn');
    if (vis(u)) { const r = u.getBoundingClientRect(); out.push("upd=" + getComputedStyle(u).cursor + "@" + Math.round(r.x + r.width / 2) + "," + Math.round(r.y + r.height / 2)); }
    const ul = u && u.closest(".srow") && u.closest(".srow").querySelector(".slabel");   // that row's label TEXT (a range, not the block): the pointer-shape reference for "not a button"
    if (ul && ul.firstChild) { const g = document.createRange(); g.selectNodeContents(ul); const r = g.getBoundingClientRect(); if (r.width) out.push("lbl=" + Math.round(r.x + r.width / 2) + "," + Math.round(r.y + r.height / 2)); }
    const gn = document.querySelector('#snav .snavi[data-pane="general"]');   // the General entry (home of Check for updates): the phase clicks it from here, never OCR
    if (vis(gn)) { const r = gn.getBoundingClientRect(); out.push("gen=" + Math.round(r.x + r.width / 2) + "," + Math.round(r.y + r.height / 2)); }
  }
  out.push("sel=" + String(getSelection() || "").length + "," + buiSelMax + "," + buiPress);
  out.push("bmsrc=" + document.querySelectorAll("#bmlist .bmdrop-src, #bmlist .bmdrop-into").length);
  const cx = (n, b, card) => {
    if (!vis(b) || !vis(card)) return;
    const r = b.getBoundingClientRect(), k = card.getBoundingClientRect(), s = getComputedStyle(b), g = b.querySelector("svg");
    let gl = "txt", d = "-", sw = "-", dx = "-", dy = "-";
    if (g && vis(g)) {
      const q = g.getBoundingClientRect(), p = g.querySelector("path");
      gl = Math.round(q.width) + "x" + Math.round(q.height); d = p ? p.getAttribute("d").replace(/\s+/g, "") : "-";
      sw = getComputedStyle(p || g).strokeWidth; dx = Math.round(q.x + q.width / 2 - r.x - r.width / 2); dy = Math.round(q.y + q.height / 2 - r.y - r.height / 2);
    }
    out.push(n + "=" + Math.round(r.width) + "x" + Math.round(r.height) + ";" + gl + ";" + d + ";" + sw + ";" + s.color.replace(/\s+/g, "") + ";" + dx + "," + dy + ";" + Math.round(k.right - r.right) + "," + Math.round(r.top - k.top) + ";" + Math.round(r.x + r.width / 2) + "," + Math.round(r.y + r.height / 2));
  };
  cx("pcx", $("p-close"), $("pcard"));
  cx("scx", $("sclose"), $("sbox"));
  return " [bui:" + out.join("|") + "]";
}
function sactTok() {
  const k = Object.keys(sactN);
  return (k.length ? " [sact:" + k.map(a => a + ":" + sactN[a]).join(",") + "]" : "") +
         (sUpd ? " [upd:" + sUpd.status + ":" + sUpd.latest + "]" : "");
}
/* THE PALETTE CONTROL IS DELETED (themeone item 7 / C1 / R1). A second live
   dropdown used to be built here for Appearance > Current community themes:
   paletteCtl / renderPaletteCtl / openPaletteMenu, the settings-UI route onto
   the palette axis. Deleted rather than hidden — settings.rs's BACKED table
   no longer names that row, so it renders the way every other unimplemented
   row does (Obsidian's inert status line), and this pane now publishes EXACTLY
   ONE theme control: themeCtl, on Obsidian's own Themes row.
   The two routes that reach theme selection — Ctrl+P "Use theme: <name>" and
   that dropdown — share chooseVaultTheme(), so neither can drift into a
   second definition of what selecting a theme means. That was the argument
   for sharing choosePalette() when there were two axes; it is the same
   argument, and now there is one thing to share. */
/* ---- Appearance ▸ CSS snippets: the settings-UI route onto the vault's
   snippet toggles (themefs R3). Same construction as themeCtl and for the
   same reason: the ONE menu widget the census can see ([menu:]), not a native
   popup. The text is the live count, the shape Obsidian's own row shows
   ("0 enabled"); toggling goes through toggleSnippet(), the same function the
   injection path uses, so the pane and the <head> cannot disagree. */
const snipCtlLabel = () => vaultSnipsOn.length + " enabled";
function snipCtl() {
  const d = document.createElement("div");
  d.className = "sctl dropdown live";
  d.id = "ssnips";
  d.tabIndex = 0;
  d.setAttribute("role", "button");
  d.setAttribute("aria-haspopup", "menu");
  d.textContent = snipCtlLabel();
  const open = ev => { ev.preventDefault(); ev.stopPropagation(); openSnipMenu(d); };
  d.onmousedown = ev => ev.stopPropagation();
  d.onclick = open;
  d.onkeydown = ev => { if (ev.key === "Enter" || ev.key === " ") open(ev); };
  return d;
}
function renderSnipCtl() {
  const d = document.getElementById("ssnips");
  if (d) d.textContent = snipCtlLabel();
}
/* ---- Editor ▸ Display ▸ Strict line breaks (goal/linebreak REQ-1/REQ-2,
   docs/linebreak/recon.md). Obsidian's row, Obsidian's key: the VAULT's
   .obsidian/app.json "strictLineBreaks", default off. The disk is the truth —
   Rust's `render` reads it on every reading render — so this control only
   writes it, mirrors it, and re-renders every open reading view at once
   (Obsidian re-renders without a reopen, REQ-2). slbOn is refreshed on every
   settings open, so a hand edit of app.json shows up on the next open. */
let slbOn = false;
function slbCtl() {
  const d = document.createElement("div");
  d.className = "sctl toggle live" + (slbOn ? " on" : "");
  d.id = "sslb";
  d.tabIndex = 0;
  d.setAttribute("role", "switch");
  d.setAttribute("aria-checked", String(slbOn));
  d.appendChild(document.createElement("i"));
  const flip = async ev => {
    ev.preventDefault(); ev.stopPropagation();
    const want = !slbOn;
    try { await inv("set_strict_line_breaks", { on: want }); }
    catch (err) { say("Strict line breaks: " + String(err && err.message || err)); return; }
    slbOn = want;
    d.classList.toggle("on", slbOn); d.setAttribute("aria-checked", String(slbOn));
    for (const g of groups()) {
      if (isReading(g)) await preview(g);
      // a RETAINED reading view in an inactive tab is swapped back in without a
      // render (R20), so it must re-render on activation (measured: the phase's
      // second pass landed on LB01's retained OFF render)
      for (const t of g.tabs)
        if (!t.kind && t !== g.tabs[g.active] && t.mode === "reading" && t.view && t.view.loaded) t.stale = true;
    }
    updateTitle();
  };
  d.onmousedown = ev => ev.stopPropagation();
  d.onclick = flip;
  d.onkeydown = ev => { if (ev.key === "Enter" || ev.key === " ") flip(ev); };
  return d;
}
/* [slb:<0|1>,<cx>,<cy>] — the toggle's state and centre while it is built
   (Editor pane open), so the smoke phase CLICKS its measured rect. */
function slbTok() {
  const d = document.getElementById("sslb");
  if (!d) return "";
  const b = d.getBoundingClientRect();
  return " [slb:" + (slbOn ? 1 : 0) + "," + Math.round(b.left + b.width / 2) + "," + Math.round(b.top + b.height / 2) + "]";
}
/* ---- Appearance ▸ Themes: the settings-UI route onto the VAULT theme
   (themefs R5) — Obsidian's own row, Obsidian's own semantics: a dropdown showing
   the theme that PAINTS (effTheme: an empty cssTheme shows DEFAULT_THEME;
   the Default row was removed, goal anudefault), listing EXACTLY the
   oracle-predicate set (DESIGN §9), the excluded dirs rendered inert with
   their reason so the pane shows WHY a broken theme is not offered. Same
   ctxmenu construction as snipCtl, same reason ([menu:] census). */
const themeCtlLabel = () => effTheme() || "none";
/* ---- Editor ▸ Display ▸ Properties in document (#119). Obsidian's row and key: the VAULT's
   .obsidian/app.json "propertiesInDocument" = visible | hidden | source (absent = visible).
   A live dropdown like Themes: the app's own .ctxmenu (census [menu:Visible|Hidden|Source]),
   the pick is written by merge (main.rs set_props_mode) and every open editor rebuilds its
   Properties block at once (Props.setMode -> Props.refresh). */
const PROPS_MODES = [["visible", "Visible"], ["hidden", "Hidden"], ["source", "Source"]];
const propsModeLabel = () => (PROPS_MODES.find(m => window.Props && m[0] === Props.mode) || PROPS_MODES[0])[1];
function propsModeCtl() {
  const d = document.createElement("div");
  d.className = "sctl dropdown live";
  d.id = "spropsdoc";
  d.tabIndex = 0;
  d.setAttribute("role", "button");
  d.setAttribute("aria-haspopup", "menu");
  d.textContent = propsModeLabel();
  const open = ev => {
    ev.preventDefault(); ev.stopPropagation();
    closeMenu();
    const m = document.createElement("div");
    m.className = "ctxmenu"; m.dataset.menu = "propsdoc";
    for (const [k, label] of PROPS_MODES) {
      const it = document.createElement("div");
      it.textContent = label;
      it.onmousedown = e => e.stopPropagation();
      it.onclick = async e => {
        e.stopPropagation(); closeMenu();
        try { await Props.setMode(k); } catch (err) { say("Properties in document: " + String(err && err.message || err)); return; }
        d.textContent = propsModeLabel();
        for (const g of groups()) {
          if (isReading(g)) await preview(g);
          for (const t of g.tabs)
            if (!t.kind && t !== g.tabs[g.active] && t.mode === "reading" && t.view && t.view.loaded) t.stale = true;
        }
        updateTitle();
      };
      m.appendChild(it);
    }
    const b = d.getBoundingClientRect();
    placeMenu(m, Math.round(b.left), Math.round(b.bottom + 4));
  };
  d.onmousedown = ev => ev.stopPropagation();
  d.onclick = open;
  d.onkeydown = ev => { if (ev.key === "Enter" || ev.key === " ") open(ev); };
  return d;
}
/* ---- General ▸ Language (#220). ~/.opensidian.json "language" = "auto" | a locales/ code
   (main.rs i18n_set). The list is Auto (system) followed by every language in ITS OWN name
   (English, 中文, 한국어, Русский, Español, 日本語 — never translated, so a user who cannot
   read the current language still finds theirs), the active entry accented with a trailing
   ✓ like the issue's mock-up. Same app .ctxmenu as the other live dropdowns, so the census
   publishes the list and a phase can click it. The pick switches LIVE: I18N.set swaps the
   bundle and fires onChange, whose subscriber below rebuilds the open settings modal. */
const langCtlLabel = () => {
  const s = window.I18N ? I18N.setting() : "auto";
  if (s === "auto" || !window.I18N) return window.I18N ? I18N.t("language-auto") : "Auto (system)";
  const l = I18N.langs().find(x => x[0] === s);
  return l ? l[1] : s;
};
function langCtl() {
  const d = document.createElement("div");
  d.className = "sctl dropdown live";
  d.id = "slang";
  d.tabIndex = 0;
  d.setAttribute("role", "button");
  d.setAttribute("aria-haspopup", "menu");
  d.textContent = langCtlLabel();
  const open = ev => { ev.preventDefault(); ev.stopPropagation(); openLangMenu(d); };
  d.onmousedown = ev => ev.stopPropagation();
  d.onclick = open;
  d.onkeydown = ev => { if (ev.key === "Enter" || ev.key === " ") open(ev); };
  return d;
}
function openLangMenu(anchor) {
  closeMenu();
  if (!window.I18N) return;
  const m = document.createElement("div");
  m.className = "ctxmenu"; m.dataset.menu = "language";
  const cur = I18N.setting();
  const items = [["auto", I18N.t("language-auto")]].concat(I18N.langs());
  for (const [code, name] of items) {
    const it = document.createElement("div");
    it.dataset.lang = code;
    it.textContent = name;
    if (code === cur) {                           // an svg check, not a ✓ glyph: the ghicons census counts U+2713 as an emoji icon
      it.className = "langon";
      const k = document.createElement("span"); k.className = "langchk"; k.innerHTML = GI_SVG('<path d="M3.5 8.5l3 3 6-7"/>');
      it.appendChild(k);
    }
    if (code !== "auto") it.lang = code;          // the right CJK glyphs for each name, whatever the page language
    it.onmousedown = ev => ev.stopPropagation();
    it.onclick = async ev => {
      ev.stopPropagation(); closeMenu();
      try { await I18N.set(code); } catch (err) { say("Language: " + String(err && err.message || err)); return; }
      const c = document.getElementById("slang");
      if (c) c.textContent = langCtlLabel();
      updateTitle();
    };
    m.appendChild(it);
  }
  const b = anchor.getBoundingClientRect();
  placeMenu(m, Math.round(b.left), Math.round(b.bottom + 4));
}
/* [lang:<setting>/<active>] — the Language setting and the language the UI renders in;
   [slangxy:<cx>,<cy>] the General > Language control's measured centre (a phase clicks it
   in any UI language, no OCR); while the language list is open, [langchk:<code>] = the
   row that carries the check mark (read off the DOM: the row holding .langchk) */
function langTok() {
  if (!window.I18N) return "";
  const c = document.getElementById("slang");
  let s = " [lang:" + I18N.setting() + "/" + I18N.lang() + "]";
  if (c && c.isConnected) {
    const b = c.getBoundingClientRect();
    s += " [slangxy:" + Math.round(b.left + b.width / 2) + "," + Math.round(b.top + b.height / 2) + "]";
  }
  if (menuEl && menuEl.dataset.menu === "language") {
    const k = menuEl.querySelector(".langchk");
    const row = k && k.closest("[data-lang]");
    s += " [langchk:" + (row ? row.dataset.lang : "-") + "]";
  }
  return s;
}
/* live switch: the settings modal is built once per open, so a language change rebuilds its
   nav and the pane on screen (the menus, the palette and other modals build on open) */
if (window.I18N) I18N.onChange(() => {
  const nav = $("snav");
  if (nav) nav.dataset.built = "0";
  if (settingsOpen && SMODEL) { buildSettingsNav(); showSettingsPage(sPane); }
  updateTitle();
});
function themeCtl() {
  const d = document.createElement("div");
  d.className = "sctl dropdown live";
  d.id = "svtheme";
  d.tabIndex = 0;
  d.setAttribute("role", "button");
  d.setAttribute("aria-haspopup", "menu");
  d.textContent = themeCtlLabel();
  const open = ev => { ev.preventDefault(); ev.stopPropagation(); openThemeMenu(d); };
  d.onmousedown = ev => ev.stopPropagation();
  d.onclick = open;
  d.onkeydown = ev => { if (ev.key === "Enter" || ev.key === " ") open(ev); };
  return d;
}
function renderThemeCtl() {
  const d = document.getElementById("svtheme");
  if (d) d.textContent = themeCtlLabel();
}
function openThemeMenu(anchor) {
  closeMenu();
  const m = document.createElement("div");
  m.className = "ctxmenu"; m.dataset.menu = "themes";   // gh-icons ruling 1: its check/cross prefixes are label glyphs (ghicons excludes exactly this menu)
  const mk = (txt, on) => {
    const it = document.createElement("div");
    it.textContent = txt;
    it.onmousedown = ev => ev.stopPropagation();
    if (on) it.onclick = on;
    return it;
  };
  for (const name of vaultThemesScan.listed) {
    m.appendChild(mk((name === effTheme() ? "✓ " : "") + name,
      () => { closeMenu(); chooseVaultTheme(name); }));
  }
  // inert-with-reason (DESIGN §9): visible, not clickable — no handler
  for (const x of vaultThemesScan.excluded) {
    const it = mk("✕ " + x.dir + " — " + x.reason, null);
    it.style.opacity = "0.5";
    m.appendChild(it);
  }
  const b = anchor.getBoundingClientRect();
  placeMenu(m, Math.round(b.left), Math.round(b.bottom + 4));
}
function openSnipMenu(anchor) {
  closeMenu();
  const m = document.createElement("div");
  m.className = "ctxmenu"; m.dataset.menu = "snippets";   // gh-icons ruling 1: its check prefix is a label glyph (ghicons excludes exactly this menu)
  if (!vaultSnips.length) {
    // absent snippets/ is Obsidian's silent normal (T0): an empty menu entry,
    // deliberately not a notice and not a directory-creating button (yet)
    const it = document.createElement("div");
    it.textContent = "(no snippets)";
    m.appendChild(it);
  }
  for (const label of vaultSnips) {
    const it = document.createElement("div");
    it.textContent = (vaultSnipsOn.includes(label) ? "✓ " : "") + label;
    it.onmousedown = ev => ev.stopPropagation();
    it.onclick = () => { closeMenu(); toggleSnippet(label); };
    m.appendChild(it);
  }
  const b = anchor.getBoundingClientRect();
  placeMenu(m, Math.round(b.left), Math.round(b.bottom + 4));
}
let sRowsShown = 0, sEnabledShown = 0;
function sctl(r) {                            // the control cell for one row, or null
  const v = r.default_shown === "-" ? "" : r.default_shown;
  if (r.action && SACT[r.action]) return sactCtl(r);   // goal/settings-general: Help, Check for updates
  /* THE LIVE DROPDOWNS (themefs R5/R3). Everything else in this pane is a
     transcription of Obsidian's pixels with no handler; a row is rendered live
     only when settings.rs BACKED names its real key (cssTheme /
     enabledCssSnippets — the palette key left that table with its axis,
     themeone item 7). None uses a
     native <select>: a native popup is an OS-level window, invisible to the
     screenshot-and-census rig, so the settings controls that change the
     app's appearance would be the ones no phase could prove. Each opens the
     app's own .ctxmenu instead — the same widget the tab menu uses, published
     in the census as [menu:<labels>] with measured geometry, so the
     settings-UI route is drivable and assertable like every other menu. */
  if (r.key === "cssTheme") return themeCtl();            // themefs R5: Obsidian's Themes row, Obsidian's semantics
  if (r.key === "enabledCssSnippets") return snipCtl();   // themefs R3, same live-control rule
  if (r.key === "strictLineBreaks") return slbCtl();      // goal/linebreak REQ-1: Obsidian's Editor toggle
  if (r.key === "propertiesInDocument") return propsModeCtl();   // #119: Obsidian's Editor dropdown, app.json propertiesInDocument
  if (r.key === "language") return langCtl();             // #220: General > Language, live switch (ui/i18n.js)
  if (FONT_BY_KEY[r.key]) {                               // fontset REQ-1/2: chevron + live row value
    const d = document.createElement("div"); d.className = "sctl nav live";
    const v = fontRowValue(FONT_BY_KEY[r.key][0]);
    if (v) { const s = document.createElement("span"); s.className = "nv"; s.textContent = v; d.appendChild(s); }
    d.appendChild(document.createTextNode("\u203a"));
    return d;
  }
  if (r.key === "baseFontSize") return fszCtl();          // fontset REQ-16: the live slider
  if (r.key === "baseFontSizeAction") {                   // fontwheel REQ-1: Obsidian's toggle, live
    const d = document.createElement("div");
    d.className = "sctl toggle" + (qfsAct ? " on" : ""); d.id = "sqfs";
    d.appendChild(document.createElement("i"));
    d.onclick = () => { d.classList.toggle("on", !qfsAct); qfsSetAction(!qfsAct); };   // drawn state first: qfsSetAction repaints the census
    return d;
  }
  const d = document.createElement("div");
  d.className = "sctl " + r.control;
  const parts = (t, cls) => t.split(" / ").forEach(p => {
    const s = document.createElement("span"); s.className = cls; s.textContent = p; d.appendChild(s);
  });
  switch (r.control) {
    case "none": return null;                 // Obsidian shows label + description and nothing else
    case "toggle":
      if (/^on\b/.test(v)) d.classList.add("on");       // "on", "on + gear + plus", ...
      d.appendChild(document.createElement("i"));       // the knob
      break;
    case "dropdown": case "text": case "list":
      d.textContent = v.length > 48 ? v.slice(0, 47) + "…" : v;
      break;
    case "color": {
      const sw = document.createElement("span"); sw.className = "sw";
      d.appendChild(sw); d.appendChild(document.createTextNode(v.replace(" + reset", "")));
      break;
    }
    case "slider": {
      const t = document.createElement("span"); t.className = "trk";
      const n = document.createElement("span"); n.className = "val"; n.textContent = v.replace(" + reset", "");
      d.append(n, t);
      break;
    }
    case "button": case "buttons":            // "(accent-filled)" = Obsidian's one filled button
      parts(v.replace(" (accent-filled)", ""), "sbtn" + (v.includes("(accent-filled)") ? " acc" : ""));
      break;
    case "nav":
      if (v) { const s = document.createElement("span"); s.className = "nv"; s.textContent = v; d.appendChild(s); }
      d.appendChild(document.createTextNode("›"));
      break;
    default:
      d.textContent = v;
  }
  return d;
}
/* Obsidian's plugin rows carry a gear ("options") and/or a plus ("add to sidebar")
   glyph LEFT of the toggle — transcribed in default_shown as "on + gear + plus".
   The gear is DRAWN (inline SVG, built with createElementNS): the bundled fonts
   have no U+2699, so a text gear renders as nothing at all — which is how the
   first pass of this pane shipped a row that silently lost its icon.
   Same rule as every other control: no handler, no tab stop, aria-hidden. */
function svgel(n, at) {
  const e = document.createElementNS("http://www.w3.org/2000/svg", n);
  for (const k in at) e.setAttribute(k, at[k]);
  return e;
}
function gearSvg() {
  const s = svgel("svg", { width: 14, height: 14, viewBox: "0 0 16 16", fill: "none",
                           stroke: "currentColor", "stroke-width": 1.3, "aria-hidden": "true" });
  s.appendChild(svgel("circle", { cx: 8, cy: 8, r: 2.4 }));
  for (let i = 0; i < 8; i++) {                 // 8 teeth, radial strokes
    const a = i * Math.PI / 4, c = Math.cos(a), n = Math.sin(a);
    s.appendChild(svgel("line", { x1: (8 + c * 4.4).toFixed(2), y1: (8 + n * 4.4).toFixed(2),
                                  x2: (8 + c * 6.8).toFixed(2), y2: (8 + n * 6.8).toFixed(2) }));
  }
  return s;
}
function sicons(v) {
  const want = ["gear", "plus"].filter(n => v.includes(n));
  if (!want.length) return null;
  const d = document.createElement("div"); d.className = "sicons";
  for (const n of want) {
    const s = document.createElement("span"); s.className = "sico " + n;
    s.appendChild(n === "gear" ? gearSvg() : document.createTextNode("+"));
    d.appendChild(s);
  }
  return d;
}
function buildSettingsRows(pg, rows, pane) {
  /* goal/noplugins: the one LIST pane (Core plugins: denser rows + a search
     field) and the CHROME rows (its "(search field)", Community plugins'
     "(security blurb)") went with their panes — no remaining pane has either. */
  pg.className = "rows";
  let section = null, card = null;   // null !== "" so the first row always opens a card
  for (const r of rows) {
    const sec = r.section || "";
    if (sec !== section) {                    // a new section = its own heading + card, like Obsidian
      section = sec;
      if (sec) { const h = document.createElement("div"); h.className = "ssec"; h.textContent = sSecT(sec); pg.appendChild(h); }
      card = document.createElement("div"); card.className = "scard"; pg.appendChild(card);
    }
    const row = document.createElement("div");
    row.className = "srow" + (r.enabled ? "" : " dis");
    if (!r.enabled) { row.setAttribute("aria-disabled", "true"); row.title = SDIS_TITLE; }
    const info = document.createElement("div"); info.className = "sinfo";
    const lb = document.createElement("div"); lb.className = "slabel"; lb.textContent = sLabelT(r);
    const link = r.desc === "(external link row)";   // Obsidian's bare link line, no description
    if (link) { lb.classList.add("slink"); row.classList.add("linkrow"); }
    info.appendChild(lb);
    if (!link && r.desc && r.desc !== "-") {
      const ds = document.createElement("div"); ds.className = "sdesc";
      sDescT(r).split(" | ").forEach((p, i) => {   // " | " marks Obsidian's inline link tail (kept in every translation)
        const s = document.createElement("span");
        if (i) s.className = "slink";
        s.textContent = (i ? " " : "") + p;
        ds.appendChild(s);
      });
      info.appendChild(ds);
    }
    row.appendChild(info);
    const ic = sicons(r.default_shown || "");
    if (ic) row.appendChild(ic);
    const c = sctl(r);
    if (c) row.appendChild(c);
    if (FONT_BY_KEY[r.key]) {                 // fontset REQ-1: the WHOLE row opens the chooser
      const kind = FONT_BY_KEY[r.key][0];
      row.dataset.font = kind; row.classList.add("live");
      row.onclick = () => showFontPage(kind);
    }
    card.appendChild(row);
  }
}
const HKCHIPS = [["all", "All"], ["assigned", "Assigned"], ["mine", "Assigned by me"], ["unassigned", "Unassigned"]];
function hkRows() {                          // fuzzy filter AND active chip
  const q = ($("hkfilter") ? $("hkfilter").value : "").trim();
  const conf = hkConflicts();
  const confIds = new Set(Object.values(conf).flat());
  return CMDS.filter(c => {
    if (c.id.startsWith("audio-recorder:") && !(AREC && AREC.on())) return false;   // #116: a core plugin that is off has no rows (stock)
    if (c.coreOff && c.coreOff()) return false;   // issue #115: an off core plugin's commands are not listed
    if (fuzzy(q, c.name) < 0) return false;
    const chs = hkChords(c);
    switch (hkChip) {
      case "assigned":   return chs.length > 0;
      case "mine":       return c.id in hkUser && chs.length > 0;
      case "unassigned": return chs.length === 0;
      case "conflicts":  return confIds.has(c.id);
      default:           return true;
    }
  });
}
function renderHk() {
  if (!settingsOpen || !$("hklist")) return;
  const conf = hkConflicts();
  const confIds = new Set(Object.values(conf).flat());
  if (hkChip === "conflicts" && !confIds.size) hkChip = "all";
  const chips = $("hkchips"); chips.innerHTML = "";
  if (confIds.size) {
    const d = document.createElement("span"); d.className = "hkchip conf" + (hkChip === "conflicts" ? " sel" : "");
    d.textContent = "Conflicts " + confIds.size;
    d.onclick = () => { hkChip = "conflicts"; $("hkfilter").value = ""; renderHk(); };
    chips.appendChild(d);
  }
  for (const [k, l] of HKCHIPS) {
    const d = document.createElement("span"); d.className = "hkchip" + (hkChip === k ? " sel" : "");
    d.textContent = l;
    d.onclick = () => { hkChip = k; renderHk(); };
    chips.appendChild(d);
  }
  const list = $("hklist"); list.innerHTML = "";
  const rows = hkRows();
  for (const c of rows) {
    const chs = hkChords(c);
    const row = document.createElement("div"); row.className = "hkrow";
    const nm = document.createElement("span"); nm.className = "hkname"; nm.textContent = c.name;
    const keys = document.createElement("span"); keys.className = "hkkeys";
    if (hkRec === c.id) {
      const k = document.createElement("span"); k.className = "hkkey rec"; k.textContent = "Press hotkey...";
      keys.appendChild(k);
    } else if (!chs.length) {
      const k = document.createElement("span"); k.className = "hkkey blank"; k.textContent = "Blank";
      keys.appendChild(k);
    } else for (const ch of chs) {
      const k = document.createElement("span"); k.className = "hkkey" + (conf[ch] ? " conf" : "");
      k.textContent = chordLabel(ch);
      const x = document.createElement("span"); x.className = "hkx"; x.innerHTML = '<svg viewBox="0 0 16 16" width="11" height="11" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M3 3l10 10M13 3L3 13"/></svg>'; x.title = "Remove";
      x.onclick = () => { hkSet(c, chs.filter(y => y !== ch)); renderHk(); };
      k.appendChild(x);
      keys.appendChild(k);
    }
    const rs = document.createElement("button"); rs.className = "hkbtn hkrestore"; rs.innerHTML = '<svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 8a5 5 0 1 0 1.5-3.6"/><path d="M3 2.5v3h3"/></svg>'; rs.title = "Restore default";
    rs.style.visibility = c.id in hkUser ? "visible" : "hidden";
    rs.onclick = () => { delete hkUser[c.id]; hkSave(); renderHk(); };
    const add = document.createElement("button"); add.className = "hkbtn hkadd"; add.innerHTML = '<svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><circle cx="8" cy="8" r="6"/><path d="M8 5v6M5 8h6"/></svg>'; add.title = "Customize this command";
    add.onclick = () => { hkRec = hkRec === c.id ? null : c.id; renderHk(); };
    row.append(nm, keys, rs, add);
    list.appendChild(row);
  }
  hkInfo = " [hk:" + rows.length + "]" + (hkRec ? " [hkrec:" + hkRec + "]" : "") + (confIds.size ? " [hkc:" + confIds.size + "]" : "");
  updateTitle();
}
function hkKey(e) {                          // keyboard while settings is open
  if (hkRec) {                               // recording: next non-modifier chord binds, Esc cancels
    e.preventDefault(); e.stopPropagation();
    if (e.key === "Escape") { hkRec = null; return renderHk(); }
    const ch = chordOf(e);
    if (!ch) return;
    const c = CMDS.find(x => x.id === hkRec);
    hkRec = null;
    if (c && !hkChords(c).includes(ch)) hkSet(c, [...hkChords(c), ch]);
    renderHk();
    return $("hkfilter") && $("hkfilter").focus();
  }
  if (e.key === "Escape") { e.preventDefault(); return closeSettings(); }
  const c = keymap[chordOf(e)];
  if (c && c.id === "app:open-settings") { e.preventDefault(); closeSettings(); }
}
$("sclose").onclick = closeSettings;
$("settings").onmousedown = e => { if (e.target === $("settings")) closeSettings(); };
// [sqf:] (and every other settings rect token) is a PAINTED position: a scrolled
// pane moves it, so the census follows the scroll (scroll doesn't bubble: capture)
$("settings").addEventListener("scroll", () => { if (settingsOpen) updateTitle(); }, true);

/* ---------- R33 frameless window: the app IS the title bar ----------
   With `decorations: false` there is no WM frame, so moving, resizing,
   minimising, maximising and closing the window are this file's job.

   WHY THE GESTURES ARE OURS AND NOT THE WM'S — *WHEN THERE IS NO WM*: the
   obvious implementation hands the press to the WM (start_dragging /
   _NET_WM_MOVERESIZE) and lets it move the window. That does nothing where there
   is NO window manager — which is exactly the state of every Xvfb display this
   repo tests on, and an undecorated window there would be permanently stuck. So
   a gesture sends the ANCHOR rect it started from plus the cursor delta, and
   win_gesture applies the resulting geometry (absolute at every step: a dropped
   pointermove cannot make the window drift).
   Cost: the window follows the cursor one frame late. R33 records the divergence.
   AND THE CONVERSE, WHICH R33.6 MISSED AND AN OPERATOR PAID FOR (R33.6b): where
   a compositor owns the position — any Wayland session, including the app
   running as an XWayland client — a client's own position request is DROPPED,
   so that same path moves the window 0 px and nothing about the arithmetic can
   fix it (docs/recon-hdrdrag/README.md has the measurement). The path is
   therefore chosen at runtime from a positive test of the live session
   (win_move_proto -> wfProto, published as [wfp:]), and BOTH paths ship: see
   "THE LINE THAT CHOOSES THE PATH" in wfBegin.

   THE DRAG REGION is the empty part of ANY pane header (the strip itself and the
   background of a tab bar, never a tab or a button) — Obsidian drags by the same
   empty tab-row space, in every pane, and R37 extends this region from the top
   row to all of them. It USED to end at `top <= 2`, i.e. the top row only: a
   split pane's own tab bar, halfway down the window, did nothing at all. That is
   the case R37 exists to fix, so the test is gone, and with it the only thing
   that made a non-first pane's header dead space.
   WHAT STILL MUST NOT DRAG, and why each is safe without an extra test here:
     - a tab, its close button, .modebtn, #rtoggle: each is its OWN event target,
       and none of them carries the .tabbar/.tabs class this function requires;
     - the .wfinset reservation at the right end of the top row: #wframe is
       `position: fixed; right: 0; width: 140px; z-index: 200` (ui/style.css),
       i.e. it COVERS exactly the reserved strip, so a press there targets the
       frame or one of its buttons and never reaches the tab bar underneath.
       (.wfinset is on at most one row — placeRToggle — and it is always that
       top-right one, so no lower pane reserves space nobody covers.) */
/* `var`, not `let`: updateTitle() runs during this file's own top-level init,
   BEFORE execution reaches this block at the bottom — a `let` would still be in
   its temporal dead zone and reading it would throw, turning the whole census
   into [jserr:] instead of a title. */
var wfMax = false;          // last state win_toggle_max reported -> census [wfm:]
var wfArmed = false;          // the gesture listeners are installed -> census [wf:3d8]
var wfA = null;               // gesture in flight: {dir, sx, sy, r, moved, seq}
/* wfSeq IS THE FIX FOR A ZOMBIE GESTURE, and it was paid for by a whole recon pass
   in which SIX of the eight resize directions read as broken. wfBegin has to AWAIT
   win_rect (the anchor), and a synthetic click releases the button long before that
   IPC resolves: pointerup ran, wfEnd set wfA = null, and THEN the await resumed and
   assigned wfA — a gesture nobody was holding. Every later pointermove, including
   the next drag's, then kept resizing with the DEAD gesture's direction and press
   point: the west drag reported `[wfg:e:...+-1158,0]` (direction e, delta measured
   from the previous drag's press x) and the window walked to its 320px floor.
   So every press takes a ticket, and a release or a newer press invalidates it: an
   anchor that arrives after its ticket expired is dropped instead of becoming state. */
var wfSeq = 0;
var wfPend = null, wfRaf = 0; // rAF-coalesced pointer delta (the LAST one always lands)
var wfLast = "-";          // last gesture, published as [wfg:] for the smoke assertions
var wfRet = null;          // R33.9: where keyboard focus came from before Alt+Space
/* a gesture is a SEQUENCE, and only the sequence says which step went wrong: a press
   with no begin, a begin whose anchor arrived after its ticket expired, a flush after
   the release. [wfg:] carries the last flush only, which is why the zombie gesture
   read as "our maths is wrong" for two iterations. Last 8 steps, oldest first. */
var wfLogA = [];
function wfLog(t) { wfLogA.push(t); if (wfLogA.length > 8) wfLogA.shift(); }
var wfDownT = 0, wfDownX = 0, wfDownY = 0;   // double-press detector (= maximise)
/* R33.6b THE TWO PATHS. "none" = this window can position ITSELF, so the app
   moves it (win_rect anchor + cursor delta + win_gesture) — that is every Xvfb
   rig (nobody else could move it) AND every plain X11 desktop, where E1 measured
   our geometry exact under openbox and a handover measurably WORSE (every other
   press swallowed by the WM's pointer grab). "wm" / "wayland" = MEASURED that a
   client's position request does nothing here, or known a priori on native
   Wayland; then the compositor is the only party that can move the window and
   the press is handed to it.
   CACHED, not awaited per press: the WM-less path must keep the timing it has
   today (panedrag is green because of it), so the press path adds zero IPC.
   "none" is the boot value and the value until something is measured, so the
   fallback is always the behaviour this repo has evidence for, never a hang. */
var wfProto = "none";
/* R33.6b DIAGNOSTIC: what the webview actually receives around a handover.
   Published as [wfd:] so a phase can tell "the press never arrived" apart from
   "the press arrived and the handover did nothing" — the two look identical in
   the geometry alone, and telling them apart is the whole debugging step. */
var wfEv = { dn: 0, up: 0, cx: 0, lc: 0, mvb: 0 };

function wfDragRegion(t) {    // is this event target part of the drag region?
  if (!t || !t.classList) return false;
  // #141: the sidebars' top tab headers too (stock: their empty space drags the window
  // like the middle tab row). The header element ONLY — its .stab buttons and #rtoggle
  // are their own targets, so a press on an icon still switches and never drags.
  if (t.id === "wframe" || t.id === "stabs" || t.id === "rtabs") return true;
  if (OS_MAC && t.id === "ribbon") return true;   // macOS port: the ribbon's empty space under the traffic lights drags too
  // R37: ANY pane's tab-bar background, not just the top row's (see the block above)
  return t.classList.contains("tabbar") || t.classList.contains("tabs");
}
/* R37 census [hdr:<i>@<free>/<tab0>/<modebtn>|...] — one entry per pane, in
   document order, every field an `x,y` CENTRE in CLIENT px (add the window's
   outer origin to get the screen point xdotool needs), `-` when that thing does
   not exist here:
     free    = the middle of the pane header's FREE space, i.e. the R37 drag
               region: between the last tab's right edge and the right end of
               .tabs (which already stops before the .wfinset reservation,
               because that padding is on the .tabbar and .tabs is its content).
     tab0    = the first tab, the thing that must KEEP switching and reordering.
     modebtn = the reading-view toggle, which must keep toggling.
   The smoke must never GUESS these points: a press that lands 1px inside the
   last tab exercises the tab path, not the window drag, and still "passes".
   Same reason [stx:] (R33.13) publishes the right strip's buttons. */
function wfHdrTok() {
  const ctr = el => {
    if (!el) return "-";
    const r = el.getBoundingClientRect();
    return r.width < 1 || r.height < 1 ? "-" : Math.round(r.left + r.width / 2) + "," + Math.round(r.top + r.height / 2);
  };
  const out = [];
  let i = 0;
  for (const el of document.querySelectorAll("#main .pane .tabs")) {
    i++;
    const r = el.getBoundingClientRect();
    let left = r.left;
    for (const t of el.querySelectorAll(".tab")) left = Math.max(left, t.getBoundingClientRect().right);
    const free = r.right - left >= 16 && r.height > 4
      ? Math.round((left + r.right) / 2) + "," + Math.round(r.top + r.height / 2) : "-";
    const bar = el.parentNode;
    out.push(i + "@" + free + "/" + ctr(el.querySelector(".tab")) +
             "/" + ctr(bar && bar.querySelector ? bar.querySelector(".modebtn") : null));
  }
  return out.join("|");
}
/* graphhdr census [hdra:<i>:<kind>:<act>+<act>|...] — one entry per pane in the
   same document order as [hdr:], kind = note|gg|lg|unk|empty (the ACTIVE view),
   act = every VISIBLE header action, right of the tabs, in DOM order, each with
   its client centre: mode-edit@x,y / mode-read@x,y (the toggle; the word is the
   CURRENT view, read from the tooltip's first line, so the Obsidian tooltip is
   asserted too) and more@x,y (the ⋮). A graph pane that still shows a toggle
   reads `gg:mode-edit@…+more@…` and the smoke fails on it. */
function hdrActTok() {
  const out = [];
  let i = 0;
  for (const p of document.querySelectorAll("#main .pane")) {
    i++;
    const g = p._g, tb = g && g.active >= 0 ? g.tabs[g.active] : null;
    const kind = tb ? (tb.kind || "note") : "empty";
    const acts = [];
    for (const b of p.querySelectorAll(":scope > .tabbar > .modebtn, :scope > .tabbar > .morebtn")) {
      const r = b.getBoundingClientRect();
      if (b.hidden || r.width < 1 || r.height < 1) continue;
      const c = "@" + Math.round(r.left + r.width / 2) + "," + Math.round(r.top + r.height / 2);
      if (b.classList.contains("morebtn")) acts.push("more" + c);
      else {
        const t = b.title || "";
        acts.push((t.startsWith("Current view: reading") ? "mode-read" : t.startsWith("Current view: editing") ? "mode-edit" : "mode-?") + c);
      }
    }
    out.push(i + ":" + kind + ":" + (acts.join("+") || "-"));
  }
  return out.join("|");
}
async function wfToggleMax() {
  try { wfMax = await inv("win_toggle_max"); } catch (e) { noteErr(e); }
  updateTitle();
}
function wfFlush() {
  wfRaf = 0;
  const a = wfA, p = wfPend;
  if (!a || !p) { wfPend = null; return; }
  if (!a.r) return;             // the anchor has not arrived yet: KEEP the delta pending
  wfPend = null;
  /* the anchor rect is the single thing a gesture can get wrong invisibly: send the
     wrong w/h and the window resizes to a number nobody asked for, which reads as
     "our resize is broken" when it is really "win_rect lied". So the last gesture
     is published in the census — dir, the anchor it used, and the delta — and the
     smoke phase asserts it against the geometry the WM reports. */
  wfLog("f" + a.dir + "#" + a.seq);
  wfLast = a.dir + ":" + a.r.x + "," + a.r.y + "," + a.r.w + "," + a.r.h + "+" + p.dx + "," + p.dy;
  inv("win_gesture", { dir: a.dir, x: a.r.x, y: a.r.y, w: a.r.w, h: a.r.h, dx: p.dx, dy: p.dy })
    .then(() => updateTitle()).catch(noteErr);
}
async function wfBegin(dir, ev, el) {
  if (ev.button !== 0) return;
  if (dir === "move") {       // second press on the strip inside 400ms = maximise/restore
    const now = Date.now(), near = Math.abs(ev.screenX - wfDownX) + Math.abs(ev.screenY - wfDownY) < 8;
    const dbl = now - wfDownT < 400 && near;
    wfDownT = now; wfDownX = ev.screenX; wfDownY = ev.screenY;
    if (dbl) { wfDownT = 0; return wfToggleMax(); }
  }
  ev.preventDefault();
  /* ===== THE LINE THAT CHOOSES THE PATH (R33.6b, docs/negctl-hdrdrag) =====
     wfProto is "none" until the Rust side has MEASURED that this session drops
     a client's position request on the floor (or knows it must, because the
     session is native Wayland). "none" therefore covers both X11 cases — no WM,
     and a WM that lets us position ourselves — and both keep today's anchor+delta
     path, unchanged, which is what E1 measured exact under openbox and what the
     gate rigs depend on. When the path IS "wm"/"wayland", the compositor owns the
     position and our arithmetic is a 0 px no-op, so hand the press over and
     return: no anchor, no delta, no win_gesture, nothing for its drag to fight.
     Resizes are NOT handed over — the eight grips are a different protocol edge
     and are out of this goal's scope.
     KNOWN, MEASURED COST of the handover (docs/recon-hdrdrag/B-ALT.log): the WM
     grabs the pointer for its move loop, so the webview never sees that press's
     release and the NEXT press can be swallowed. That is why the handover is
     spent only where the alternative moves the window 0 px every time. */
  if (dir === "move" && wfProto !== "none") {
    wfLog("h" + wfProto + "#" + ++wfSeq);
    wfLast = "handover:" + wfProto;
    inv("win_drag_start").then(p => { wfProto = p; wfLast = "handover:" + p; wfTitleSafe(); }).catch(noteErr);
    return updateTitle();
  }
  const seq = ++wfSeq;
  // ACTIVE IMMEDIATELY, anchor later: the gesture exists from the press, so a
  // pointerup that lands during the win_rect round trip can cancel it (wfEnd bumps
  // wfSeq), and moves that arrive during it are buffered, not lost.
  wfLog("b" + dir + "#" + seq);
  wfA = { dir, sx: ev.screenX, sy: ev.screenY, r: null, moved: false, seq, el, pid: ev.pointerId };
  try { el.setPointerCapture(ev.pointerId); } catch (e) { /* capture is an optimisation, not the mechanism */ }
  let r; try { r = await inv("win_rect"); } catch (e) { if (wfA && wfA.seq === seq) wfA = null; return noteErr(e); }
  if (!wfA || wfA.seq !== seq || wfSeq !== seq) { wfLog("x" + dir + "#" + seq); return; }   // released or superseded while we waited
  wfA.r = r;
  if (wfPend && !wfRaf) wfRaf = requestAnimationFrame(wfFlush);   // the buffered delta lands now
}
function wfDrag(ev) {
  const a = wfA;
  if (!a) return;
  /* A LOST POINTERUP IS THE SECOND WAY A GESTURE BECOMES A ZOMBIE, and it is the one
     that poisoned six of eight resize directions after wfSeq fixed the first. The
     window is moving under the cursor, so a release can land where the DOM never sees
     it (outside the window the resize has not caught up with yet, on the frame of a
     window that just shrank away from the pointer). The gesture then stays armed AND
     the grip keeps pointer capture — so the NEXT press is retargeted to the OLD grip,
     no new gesture begins, and the dead gesture keeps resizing with its own direction
     and press point: the west drag reported `[wfg:e:...+-1158,0]` and the window walked
     to its 320px floor. `buttons === 0` on a move means the button is up whatever we
     were told, so end the gesture there — this is the only signal that survives a
     dropped release. */
  if (ev.buttons === 0) { wfLog("z"); return wfEnd(); }
  const dx = ev.screenX - a.sx, dy = ev.screenY - a.sy;
  if (!a.moved && Math.abs(dx) + Math.abs(dy) < 3) return;   // a click is not a drag
  a.moved = true;
  wfPend = { dx, dy };
  if (!wfRaf) wfRaf = requestAnimationFrame(wfFlush);
}
function wfEnd() {
  if (wfA) wfLog("e#" + wfA.seq);
  if (wfPend) wfFlush();      // the last delta decides the final geometry
  const a = wfA;
  // hand the capture back, or the next press is retargeted to this grip and the
  // control it actually landed on never hears about it
  if (a && a.el && a.el.hasPointerCapture && a.el.hasPointerCapture(a.pid))
    try { a.el.releasePointerCapture(a.pid); } catch (e) { /* already gone */ }
  wfA = null; wfPend = null;
  wfSeq++;                    // invalidate any anchor still in flight (see wfSeq)
  /* R33.6b: the path can change UNDER US. win_gesture measures, during a real
     move, whether this session honours a client-set position, and the verdict
     can only arrive after the gesture has been running a moment — so the answer
     is re-read HERE, after the drag, never in the press path (which must keep
     the timing the WM-less rigs are green with). On every session this repo
     gates, the answer is the same "none" it booted with. */
  if (a && a.dir === "move" && wfProto === "none")
    inv("win_move_proto").then(p => { if (p !== wfProto) { wfProto = p; wfLog("p" + p); } wfTitleSafe(); }).catch(noteErr);
}
/* R33.6b: THE PATH PROBES ARE ASYNC, AND THE FIRST ONE RESOLVES DURING BOOT.
   wfArm() runs at top level, before any vault is loaded, so `state` can still be
   null — and updateTitle() reads state.root unguarded. Republishing the census
   straight from a probe callback therefore threw "null is not an object
   (evaluating 'state.root')" into window.onerror, and noteErr latches the FIRST
   error as [jserr:] for the whole session: a first-error-wins channel poisoned
   before the app booted, which hides the next real error from every smoke phase.
   MEASURED, not theorised: phase hdrdragwm's "a plain click on free header space
   is a no-op" assertion went red on that boot-time error, on a click that was
   fine (the window had not moved a pixel) — and the same [jserr:] sat in the
   census of every launch on this branch while main's was clean.
   It is the same scar as the guarded updateTitle() at the end of wfArm, so every
   async path callback republishes through THIS, never through updateTitle. */
function wfTitleSafe() { if (typeof state !== "undefined" && state) updateTitle(); }
function wfArm() {
  // R33.6b: ask ONCE who moves this window, then publish it as [wfp:] — a smoke
  // phase must be able to read the path that was taken instead of inferring it
  // from whether the window ended up somewhere.
  inv("win_move_proto").then(p => { wfProto = p; wfTitleSafe(); }).catch(noteErr);
  // spelled out, one call per control: the cargo test greps for inv("win_...")
  // in this file, which is the only thing that notices when a command is renamed
  // in Rust and the button silently becomes a no-op (ui/ is not a cargo input)
  $("wf-min").onclick = () => inv("win_minimize").catch(noteErr);
  $("wf-close").onclick = () => inv("win_close").catch(noteErr);
  $("wf-max").onclick = wfToggleMax;
  for (const g of document.querySelectorAll("#wrz i"))
    g.addEventListener("pointerdown", ev => wfBegin(g.dataset.d, ev, g));
  // capture phase: the press must be claimed before a tab bar handler sees it,
  // and ONLY when it landed on the background (a tab is its own target)
  addEventListener("pointerdown", ev => { wfEv.dn++; if (wfDragRegion(ev.target)) wfBegin("move", ev, ev.target); }, true);
  addEventListener("pointermove", ev => { if (ev.buttons) wfEv.mvb++; wfDrag(ev); }, true);
  addEventListener("pointerup", ev => { wfEv.up++; wfEnd(ev); }, true);
  addEventListener("pointercancel", ev => { wfEv.cx++; wfEnd(ev); }, true);
  // grab-broken -> lostpointercapture is the event that would clear the engine's
  // stuck button state for free if WebKit emits it; count it either way.
  addEventListener("lostpointercapture", () => { wfEv.lc++; }, true);
  // the census must be able to say WHICH control the keyboard is on (R33.4)
  for (const b of document.querySelectorAll("#wframe button")) {
    b.addEventListener("focus", updateTitle);
    b.addEventListener("blur", updateTitle);
  }
  /* R33.9 KEYBOARD — the controls are real <button>s, so Enter and Space already
     activate them; the missing half is REACHING them. Tab is not the answer: focus
     lives in the editor, where Tab is a text edit, and a user who has to tab through
     the whole app to close a window has a mouse-only window with extra steps. So the
     strip gets the classic window-menu chord, Alt+Space, handled in the CAPTURE phase
     so it works from inside the editor and from inside a modal — a window you cannot
     close while a modal is open is a broken interaction. Left/Right rove between the
     three controls, Escape hands focus back to wherever it came from. Handled keys
     are stopped so the R14 keymap cannot also fire on them. */
  addEventListener("keydown", ev => {
    const bs = Array.from(document.querySelectorAll("#wframe button"));
    if (!bs.length) return;
    const at = bs.indexOf(document.activeElement);
    const take = () => { ev.preventDefault(); ev.stopPropagation(); };
    /* TWO chords, and the second one is not belt-and-braces: it is the only one that
       works on a real desktop. Alt+Space is the classic window-menu chord, which is
       exactly why window managers GRAB it — openbox 3.6's default rc.xml binds
       `A-space` to its client-menu (/etc/xdg/openbox/rc.xml:245), so the key never
       reaches the app when a WM is running, and the smoke phase measured precisely
       that ("Alt+Space did not move keyboard focus onto the frame strip", under
       openbox, while it works on a WM-less display). F10 is the GTK/GNOME menubar
       convention, no WM grabs it, and it is what makes R33.9 true for a user rather
       than only for our headless rig. Divergence recorded in R33.9. */
    const wfChord = (ev.altKey && !ev.ctrlKey && !ev.metaKey && (ev.key === " " || ev.key === "Spacebar")) ||
                    (ev.key === "F10" && !ev.ctrlKey && !ev.metaKey && !ev.shiftKey);
    if (wfChord) {
      take();
      if (at < 0) wfRet = document.activeElement;   // remember, so Escape can give it back
      bs[0].focus();
      return;
    }
    if (at < 0) return;                 // focus is not on the strip: nothing below applies
    if (ev.key === "ArrowRight" || ev.key === "ArrowLeft") {
      take();
      bs[(at + (ev.key === "ArrowRight" ? 1 : bs.length - 1)) % bs.length].focus();
      return;
    }
    if (ev.key === "Escape") {
      take();
      bs[at].blur();
      if (wfRet && typeof wfRet.focus === "function") { try { wfRet.focus(); } catch (e) { /* the node may be gone */ } }
      wfRet = null;
    }
  }, true);
  wfArmed = true;
  /* wfArm() runs at top-level, BEFORE a vault is loaded, so `state` can still be
     null — and updateTitle() reads state.root unguarded. Calling it here threw
     "null is not an object (evaluating 'state.root')" into window.onerror, which
     noteErr latched as [jserr:] for the whole session: a first-error-wins channel
     poisoned before the app even booted, hiding the NEXT real error from every
     smoke phase. The census is republished by the first real updateTitle anyway. */
  if (typeof state !== "undefined" && state) updateTitle();
}
/* census: [wf:<buttons><d|-><grips>] [wfm:<maximised>] [wfk:<focused control>]
   [wfp:<none|wm|wayland>] — which mechanism this session moves the window with
   (R33.6b), read from win_move_proto at arm time, so a phase asserts the PATH
   and not just the outcome.
   `d` = the gesture listeners are armed; without them the window cannot be
   moved, and the smoke's move assertion is the thing that notices. */
function wfTok() {
  const b = document.querySelectorAll("#wframe button").length;
  const g = document.querySelectorAll("#wrz i").length;
  const a = document.activeElement;
  const k = a && a.id && a.id.indexOf("wf-") === 0 ? a.id : "-";
  return " [wf:" + b + (wfArmed ? "d" : "-") + g + "] [wfm:" + (wfMax ? 1 : 0) + "] [wfk:" + k + "] [wfg:" + wfLast + "] [wfl:" + wfLogA.join(">") + "] [wfp:" + wfProto + "] [wfd:" + wfEv.dn + "," + wfEv.up + "," + wfEv.cx + "," + wfEv.lc + "," + wfEv.mvb + "] [hdr:" + wfHdrTok() + "] [hdra:" + hdrActTok() + "]";
}
wfArm();

/* ================= R26: FIND INSIDE A NOTE (Ctrl+F) =================
   Obsidian's in-note find bar, cloned. What the requirement rows buy, and where
   each one lives in this block:
     R26.1  Ctrl+F opens the bar and FOCUS LANDS IN THE INPUT      -> fOpen
     R26.2  five elements and no more: input, count, prev, next, close -> fBar
     R26.3  the counter appears WITH the query, live as you type    -> fPaint
     R26.4  case-insensitive substring ALWAYS (no toggles, R26.5)   -> fScan
     R26.7  `0 / 0` when nothing matches — not blank, not hidden     -> fPaint
     R26.8  every match is marked in the note                       -> fMarks
     R26.11 Enter advances, Shift+Enter goes back                   -> fGo
     R26.12 advancing SCROLLS the match into view                   -> fReveal
     R26.13 cycling WRAPS past the last match back to the first     -> fGo
     R26.14 Escape closes and leaves the caret AT the match         -> fClose

   WHERE THE MATCHES LIVE. Hits are computed over the MODEL (Ed.lines), never
   over the painted DOM: live preview hides markup, so a DOM-text search would
   silently disagree with the bytes on disk (and with the replace that follows).
   The MARKS on the editor surface are a CM6 decoration set (Ed.hl "fd"): each
   hit renders as <span class="fmk" data-fh=i>, mapped through edits by CM6 and
   never touching the document or the selection. The reading view still wraps
   the preview's text nodes (fWrap), which no editor reads back.
   Nothing in this block writes g.view.lines.

   ONE BAR PER PANE, owned by the group (g.findEl / g.find), because a split is
   two independent notes and a single global bar would search one and mark the
   other. The census reports the FOCUSED group's bar (fTok, in updateTitle). */
const F_MARK = "fmk", F_CUR = "fcur";
function fState(g) {
  if (!g.find) g.find = { open: false, rep: false, q: "", r: "", hits: [], idx: 0 };
  return g.find;
}
/* ---- R26.21–R26.24: THE READING-VIEW QUIRKS, cloned, not improved ----
   In reading view Obsidian's find is a DIFFERENT, smaller thing, and the brief is
   explicit that the quirks are the requirement:
     R26.21 the bar is REDUCED — the two navigation arrows are gone
     R26.23 it searches the RENDERED text, so markup the renderer consumed
            (`**`) is not findable and text the renderer JOINED ("with bold")
            is — the opposite answer from the editor on the same note
     R26.24 it COUNTS but does not navigate: no current match, Enter does
            nothing, nothing scrolls
     R26.22 Ctrl+H is a NO-OP there — you cannot replace what you cannot edit
   Consequences that follow from those rows, not from taste: the counter cannot
   read "i / n" when there is no i, so it is the bare count; hits are offsets
   into the rendered text (no {l,c} exists for a <strong> the source does not
   have); and the marks are painted in g.preview, which is why every surface
   read below goes through fSurf() instead of naming g.lp. */
const fRead = g => !!g && isReading(g);
const fSurf = g => (!g ? null : fRead(g) ? g.preview : Ed.sc(g));   // #125: the edit surface scrolls in cm.scrollDOM
/* The rendered text as ONE string, plus the text nodes it was concatenated
   from. Marks never change the text (a <span> wrapping a run adds no
   characters), so these offsets are stable whether or not the previous query's
   marks are still in the DOM. */
function fRSegs(el) {
  const segs = [], parts = [];
  let len = 0;
  if (!el) return { segs, text: "" };
  const w = document.createTreeWalker(el, NodeFilter.SHOW_TEXT, null);
  for (let n = w.nextNode(); n; n = w.nextNode()) {
    const t = n.nodeValue || "";
    if (!t) continue;
    segs.push({ n, start: len, len: t.length });
    parts.push(t);
    len += t.length;
  }
  return { segs, text: parts.join("") };
}
/* R26.21 + R26.22: the bar's SHAPE follows the view. The five children stay in
   the DOM (R26.2 is about what the bar offers, and a hidden control offers
   nothing) — prev/next are hidden, and an open replace row is withdrawn,
   because entering reading view with replace open would leave a Replace all
   button over a note that cannot be edited. */
function fShape(g) {
  const bar = g.findEl;
  if (!bar) return;
  const r = fRead(g);
  bar.classList.toggle("reading", r);
  bar.querySelector(".findprev").hidden = r;
  bar.querySelector(".findnext").hidden = r;
  if (r) { fState(g).rep = false; bar.querySelector(".reprow").hidden = true; }
}
/* The bar survives a mode switch, so the switch must re-shape it and re-scan:
   the same query over the rendered text is a different set of hits. */
function fModeSwitched(g) {
  const st = g && g.find;
  if (!st || !st.open) return;
  fClear(g);
  fShape(g);
  fSync(g, true);
  fReveal(g);
}
function fBar(g) {                     // the bar's DOM, built once per pane
  if (g.findEl) return g.findEl;
  const bar = document.createElement("div");
  bar.className = "findbar";
  bar.hidden = true;
  /* R26.2: EXACTLY these five children of .findrow. R26.5 records that Obsidian
     deliberately offers no case / whole-word / regex toggles — the census
     publishes [fels:] so an added sixth control fails the phase, which is the
     only way "and no more" can be a testable claim rather than a wish. */
  bar.innerHTML =
    '<div class="findrow">' +
      '<input class="findq" type="text" spellcheck="false" autocomplete="off" placeholder="Find">' +
      '<span class="findcount"></span>' +
      '<button class="findprev" title="Previous match (Shift+Enter)">' + ICON_UP + '</button>' +
      '<button class="findnext" title="Next match (Enter)">' + ICON_DOWN + '</button>' +
      '<button class="findclose" title="Close (Escape)">' + ICON_X + '</button>' +
    '</div>' +
    /* R26.15: the replace row is the SAME bar with a second row revealed, not a
       second widget — that is what makes R26.16 ("replace inherits the find
       query") structural rather than a copy step that can drift. Three children:
       the replacement box, Replace, Replace all. */
    '<div class="reprow" hidden>' +
      '<input class="repq" type="text" spellcheck="false" autocomplete="off" placeholder="Replace">' +
      '<button class="repone" title="Replace this match (Enter)">Replace</button>' +
      '<button class="repall" title="Replace all matches">Replace all</button>' +
    '</div>';
  const inp = bar.querySelector(".findq");
  inp.addEventListener("input", () => {          // R26.3: the count follows the query, per keystroke
    fState(g).q = inp.value;
    fSync(g, true);
    fReveal(g);
    updateTitle();
  });
  inp.addEventListener("keydown", e => {
    if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); fClose(g, true); return; }
    if (e.key === "Enter") { e.preventDefault(); e.stopPropagation(); fGo(g, e.shiftKey ? -1 : 1); return; }
    if (fEdit(g, e)) return;
    const k = e.key.length === 1 ? e.key.toLowerCase() : e.key;
    if ((e.ctrlKey || e.metaKey) && k === "f") { e.preventDefault(); e.stopPropagation(); inp.select(); return; }
    if ((e.ctrlKey || e.metaKey) && k === "h") { e.preventDefault(); e.stopPropagation(); fOpenRep(g); return; }
    /* Everything else belongs to the BOX, not to the app keymap: a query
       contains characters that are chords elsewhere (F2 renames the file, Tab
       indents, Ctrl+W closes the tab). The global keydown listener is on
       `document`, so stopping the bubble here is what keeps them out. */
    e.stopPropagation();
  });
  bar.querySelector(".findprev").onclick = () => { fGo(g, -1); fFocus(g); };
  bar.querySelector(".findnext").onclick = () => { fGo(g, 1); fFocus(g); };
  bar.querySelector(".findclose").onclick = () => fClose(g, true);
  const rin = bar.querySelector(".repq");
  rin.addEventListener("input", () => { fState(g).r = rin.value; updateTitle(); });
  rin.addEventListener("keydown", e => {
    if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); fClose(g, true); return; }
    if (e.key === "Enter") {            // R26.17: Enter in the replacement box rewrites THIS match
      e.preventDefault(); e.stopPropagation();
      if (e.shiftKey || e.ctrlKey || e.metaKey) fRepAll(g); else fRepOne(g);
      return;
    }
    if (fEdit(g, e)) return;
    const k = e.key.length === 1 ? e.key.toLowerCase() : e.key;
    if ((e.ctrlKey || e.metaKey) && k === "f") { e.preventDefault(); e.stopPropagation(); fFocus(g); return; }
    e.stopPropagation();
  });
  bar.querySelector(".repone").onclick = () => { fRepOne(g); fRFocus(g); };
  bar.querySelector(".repall").onclick = () => { fRepAll(g); fRFocus(g); };
  g.content.appendChild(bar);          // .content is position:relative; the bar floats over the note
  g.findEl = bar;
  return bar;
}
function fFocus(g) { const b = g.findEl; if (b) { const i = b.querySelector(".findq"); if (i) i.focus(); } }
function fRFocus(g) { const b = g.findEl; if (b) { const i = b.querySelector(".repq"); if (i) i.focus(); } }
/* THE UNDO BRIDGE. Focus sits in a text input while the bar is open, so the
   global keydown listener never sees Ctrl+Z — and after a replace-all the one
   chord a user reaches for is exactly that one. R26.20 promises a note can be
   put back with ONE undo; a promise reachable only after closing the bar first
   is not the promise. So the two boxes forward undo/redo TO THE NOTE, and only
   those two chords: everything else keeps belonging to the input. Returns true
   when it handled the event. */
function fEdit(g, e) {
  const k = e.key.length === 1 ? e.key.toLowerCase() : e.key;
  if (!(e.ctrlKey || e.metaKey)) return false;
  if (k !== "z" && k !== "y") return false;
  e.preventDefault(); e.stopPropagation();
  if (k === "y" || e.shiftKey) Ed.redo(g); else Ed.undo(g);
  fSync(g, true);                      // the note changed under the query: re-count, re-mark
  updateTitle();
  return true;
}
/* R26.4: case-insensitive SUBSTRING, always, over the source lines. Matches do
   not overlap (Obsidian's counter counts the same runs its Enter walks). */
function fScan(g) {
  const st = fState(g), out = [];
  const q = st.q.toLowerCase();
  if (!q) return out;
  /* R26.23: in reading view the haystack is what the RENDERER produced, not the
     source — same case rule, different text. A hit is an offset range into that
     flat text; it deliberately has no {l,c}, because the rendered string has no
     source line (a <strong> spans markup the source still carries). */
  if (fRead(g)) {
    const hay = fRSegs(g.preview).text.toLowerCase();
    let i = hay.indexOf(q);
    while (i >= 0) { out.push({ a: i, b: i + q.length }); i = hay.indexOf(q, i + q.length); }
    return out;
  }
  if (!g.lp) return out;
  const L = Ed.lines(g);
  for (let l = 0; l < L.length; l++) {
    const hay = (L[l] || "").toLowerCase();
    let i = hay.indexOf(q);
    while (i >= 0) { out.push({ l, c: i }); i = hay.indexOf(q, i + q.length); }
  }
  return out;
}
function fClear(g) {                   // unwrap every mark, leaving the row byte-identical
  /* BOTH surfaces: a mode switch leaves the marks it painted behind in the view
     the user just left, where nothing else will ever come back to remove them. */
  // the lp surface is a CM6 decoration set (Ed.hl "fd"); only the preview holds DOM marks
  if (g.lp) Ed.hl(g, "fd", []);
  for (const sc of [g.preview]) {
    if (!sc) continue;
    for (const m of [...sc.querySelectorAll("span." + F_MARK)]) {
      const p = m.parentNode;
      if (!p) continue;
      while (m.firstChild) p.insertBefore(m.firstChild, m);
      p.removeChild(m);
      p.normalize();                   // re-join the split text nodes: no fragmentation accumulates
    }
  }
}
/* R26.8: EVERY match is marked, the current one distinguishably (.fcur).
   The wrapping is done per text node, from the LAST offset backwards, so a
   splitText never invalidates an offset that has not been used yet. A hit that
   straddles two text nodes (a match running into a rendered <strong>) becomes
   two spans carrying the SAME data-fh, which is why the census counts DISTINCT
   hit indices rather than spans — "every match is marked" must not be
   satisfiable by marking one match twice. */
function fMarks(g) {
  fClear(g);
  const st = fState(g);
  if (!st.open || !st.hits.length) return;
  /* Reading view: the hits are offsets into the concatenated rendered text, so
     the same right-to-left splitText walk runs over the preview's text nodes.
     A hit that straddles a node boundary ("with bold" = "text with " + a
     <strong>) becomes two spans carrying one data-fh — one match, marked once.
     NOTHING is given .fcur here: R26.24 says this bar counts, it does not
     navigate, and a "current" match is the navigation. */
  if (fRead(g)) {
    const { segs } = fRSegs(g.preview), jobs = new Map();
    for (let i = 0; i < st.hits.length; i++) {
      const h = st.hits[i];
      for (const s of segs) {
        const a = Math.max(h.a, s.start), b = Math.min(h.b, s.start + s.len);
        if (b <= a) continue;
        if (!jobs.has(s.n)) jobs.set(s.n, []);
        jobs.get(s.n).push({ a: a - s.start, b: b - s.start, i, cur: false });
      }
    }
    fWrap(jobs);
    return;
  }
  if (!g.lp) return;
  // the lp surface: one CM6 mark per hit over the MODEL offsets (CM6 splits a hit
  // that straddles a rendered <strong> into two spans with the same data-fh)
  const qlen = st.q.length;
  Ed.hl(g, "fd", st.hits.map((h, i) => { const a = Ed.off(g, h.l, h.c);
    return { from: a, to: a + qlen, cls: F_MARK + (i === st.idx ? " " + F_CUR : ""), fh: i }; }));
}
/* The wrap itself, for the PREVIEW surface (the lp surface is CM6 decorations): per text node, right to left, so a
   splitText never invalidates an offset that has not been used yet. */
function fWrap(jobs, cls) {
  for (const [node, js] of jobs) {
    js.sort((x, y) => y.a - x.a);      // right to left
    let head = node;
    for (const j of js) {
      head.splitText(j.b);             // tail leaves; head keeps [0, j.b)
      const mid = head.splitText(j.a);
      const sp = document.createElement("span");
      sp.className = (cls || F_MARK) + (j.cur ? " " + F_CUR : "");
      sp.dataset.fh = String(j.i);
      mid.parentNode.insertBefore(sp, mid);
      sp.appendChild(mid);
    }
  }
}
function fPaint(g) {
  const st = fState(g), bar = fBar(g);
  fMarks(g);
  /* R26.3 + R26.7: the counter appears WITH the query (empty box, no counter)
     and a query that matches nothing reads "0 / 0" — a hidden counter and a
     blank one are both indistinguishable from "the search never ran".
     R26.24: in reading view there IS no current match, so there is no "i" to
     print — the counter is the bare number of matches ("3", "0"). Printing
     "1 / 3" there would claim a position the bar refuses to move. */
  bar.querySelector(".findcount").textContent =
    !st.q ? "" : fRead(g) ? String(st.hits.length)
                          : st.hits.length ? (st.idx + 1) + " / " + st.hits.length : "0 / 0";
}
function fSync(g, reset, from) {       // recompute hits against the current text; from = {l, c} to resume at
  const st = fState(g);
  if (!st.open) return;
  const was = from || st.hits[st.idx];
  st.hits = fScan(g);
  /* Reading view has no place to keep: there is no current match to hold and
     no edits to hold it across (R26.24). */
  if (reset || !was || fRead(g) || was.l == null) st.idx = 0;
  else {                               // keep the caret's place in the note across a re-scan
    const i = st.hits.findIndex(h => h.l > was.l || (h.l === was.l && h.c >= was.c));
    st.idx = i < 0 ? 0 : i;
  }
  if (st.idx >= st.hits.length) st.idx = 0;
  fPaint(g);
}
/* R26.12: "a find that does not scroll has not found anything". The scroll is
   done on the NOTE SCROLLER only (g.lp), never through scrollIntoView, which
   would also scroll every ancestor — including the window, which R22 says must
   never scroll at all. */
function fReveal(g, done) {   // done(): called once the reveal has finished (sync, or after CM6 drew the line)
  const fin = () => { if (done) done(); };
  // #165: ONE reveal in flight. A newer one (Enter key repeat) ends the older one first, so its
  // diagnostic hooks are off the prototypes before the newer one saves "the originals" — else the
  // newer saved the older's wrapper and put it back, and focus()/Selection stayed hooked for good
  // (the shared "osFindReveal" measure key also dropped the older one's last step, so it never unhooked).
  if (fRvEnd) fRvEnd();
  /* Nothing to reveal in reading view: no .fcur is ever painted there, so this
     returns without touching g.preview.scrollTop — R26.24's "does not
     navigate" includes not moving the page under the reader. */
  const sc = fSurf(g);
  if (!sc) return fin();
  const go = () => {
    const el = sc.querySelector("span." + F_MARK + "." + F_CUR);
    if (!el) return false;
    const r = el.getBoundingClientRect(), b = sc.getBoundingClientRect();
    if (r.top >= b.top + 4 && r.bottom <= b.bottom - 4) return true;      // already on screen: do not jitter
    // #125/#137: on the CM6 scroller the centring is CM6's own scrollIntoView effect (below), never a px write
    if (Ed.cm(g) && sc === Ed.cm(g).scrollDOM) return false;
    sc.scrollTop += (r.top - b.top) - Math.max(0, (sc.clientHeight - r.height) / 2);
    return true;
  };
  if (go()) return fin();
  // CM6 draws only its viewport: a match on a line it has not drawn carries no span
  // yet — bring the line in, then centre the mark once CM6 has measured and drawn it.
  // The scroll is drawn in a LATER frame than the measure that set it, so retry per
  // frame until the span exists (bounded), then report done.
  const st = fState(g), h = st.hits[st.idx], cm = sc === Ed.sc(g) && sc !== g.lp ? Ed.cm(g) : null;
  if (!h || h.l == null || !cm) { fRv = "nohit"; return fin(); }
  // The undrawn line is brought in by CM6 ITSELF (Ed.revealAt: a scrollIntoView effect,
  // centred inside its measure loop, after its redraw). Earlier tries wrote scrollTop
  // from outside the loop and saw it land back at 0 (0c612980 [frv:..|t0]).
  // No synchronous cm.measure() here: CM6's measure keeps its scroll anchor when it
  // has not yet SEEN a scroll event, so a flush right after a programmatic scrollTop
  // write can put the scroller back (5a79ae48: [fsc:0]). The line is brought in, CM6
  // measures and draws it in its own cycle, and the mark is centred then — the same
  // order scJump uses. fGo holds the census until done(), so no title is published
  // with the new counter before the match is on screen.
  if (!Ed.revealAt(g, h.l, h.c)) Ed.scrollToLine(g, h.l);
  fRv = "l" + h.l + "|s" + Math.round(sc.scrollTop) + "/" + Math.round(sc.scrollHeight);
  // DIAGNOSTIC (find reveal lost its scroll, 805c5264 [frv:..|t0]): every JS write to
  // the scroller while the reveal is in flight is logged with its caller
  const P = Object.getOwnPropertyDescriptor(Element.prototype, "scrollTop");
  const who = () => { const s = String(new Error().stack || "").split("\n").slice(2, 5);
    return s.map(x => ((x.match(/^\s*(?:at\s+)?([\w$.]+)/) || [])[1] || "?") + ":" +
      ((x.match(/(\w+)\.js:(\d+):\d+\)?\s*$/) || []).slice(1, 3).join(""))).join(">"); };
  try {
    Object.defineProperty(sc, "scrollTop", { configurable: true, get() { return P.get.call(this); },
      set(v) { if (Math.abs(v - P.get.call(this)) > 1) fRv += "|w" + Math.round(v) + "@" + who(); P.set.call(this, v); } });
    for (const m of ["scrollTo", "scrollBy"]) sc[m] = function () { fRv += "|" + m + "@" + who(); return Element.prototype[m].apply(this, arguments); };
  } catch (_) {}
  let lastE = Math.round(sc.scrollTop);
  const onS = () => { const tp = Math.round(P.get.call(sc)); if (tp !== lastE) { fRv += "|e" + tp; lastE = tp; } };
  sc.addEventListener("scroll", onS);
  // native scrollers: focus() and DOM-selection writes reveal their target
  const ae = () => { const a = document.activeElement; return a ? a.tagName.toLowerCase() + "." + String(a.className || "").split(" ")[0] : "-"; };
  const sel0 = document.getSelection(), anc = () => { const n = sel0 && sel0.anchorNode; return !n ? "-" : sc.contains(n) ? "in" : "out"; };
  fRv += "|a" + ae() + "|sel" + anc();
  const saved = [];
  const hookP = (proto, m, tag) => { const o = proto[m]; saved.push([proto, m, o]);
    proto[m] = function () { fRv += "|" + tag + "@" + who(); return o.apply(this, arguments); }; };
  try {
    hookP(HTMLElement.prototype, "focus", "F");
    for (const m of ["setBaseAndExtent", "collapse", "addRange", "removeAllRanges", "extend", "setPosition"]) hookP(Selection.prototype, m, "S" + m.slice(0, 3));
    hookP(Element.prototype, "scrollIntoView", "SIV");
  } catch (_) {}
  // and every CM6 DOM redraw that moved the scroller (U<before>><after>)
  const dv = cm.docView, dvU = dv && dv.update;
  if (dvU) dv.update = function () { const b0 = Math.round(P.get.call(sc)); const r = dvU.apply(this, arguments);
    const b1 = Math.round(P.get.call(sc)); if (b1 !== b0) fRv += "|U" + b0 + ">" + b1 + "/" + Math.round(sc.scrollHeight); return r; };
  let live = true;                     // #165: unhook runs once; a superseded reveal schedules nothing more
  const unhook = () => { if (!live) return; live = false; if (fRvEnd === stop) fRvEnd = null; sc.removeEventListener("scroll", onS); if (dvU) delete dv.update; for (const [p, m, o] of saved) p[m] = o; try { delete sc.scrollTop; delete sc.scrollTo; delete sc.scrollBy; } catch (_) {} };
  let n = 0, lastTop = -1;
  const stop = () => { if (live) { unhook(); fin(); } };   // superseded: end it AND still call done (fGo's census release)
  fRvEnd = stop;
  const step = () => live && cm.requestMeasure({ key: "osFindReveal", read: () => null, write: () => {
    if (!live) return;
    const tp = Math.round(sc.scrollTop);
    if (tp !== lastTop) { fRv += "|@" + n + ":" + tp + "/" + Math.round(sc.scrollHeight) + "," + ae() + "," + anc(); lastTop = tp; }
    const ok = Ed.cm(g) === cm && go();
    if (ok || Ed.cm(g) !== cm || ++n > 12) {
      unhook();
      fRv += "|n" + n + "|f" + (ok ? 1 : 0) + "|t" + Math.round(sc.scrollTop);
      fin(); if (done !== updateTitle) updateTitle(); return;      // callers without done took their census before the draw
    }
    // drawn but not centred (CM6 measured real heights after the estimate it scrolled on): re-ask CM6
    // in the NEXT frame — a dispatch inside this measure write would throw (#125)
    requestAnimationFrame(() => { if (!live) return; if (Ed.cm(g) === cm && sc.querySelector("span." + F_MARK + "." + F_CUR)) Ed.revealAt(g, h.l, h.c); step(); });
  } });
  requestAnimationFrame(step);
}
/* [frv:] the last lp find reveal: l<line>|s<scrollTop after the line was brought in>
   |n<frames waited>|f<mark found 0/1>|t<final scrollTop> (diagnostic, no phase asserts it) */
var fRv = "-";
var fRvEnd = null;                    // #165: unhook of the reveal in flight (null = none)
/* fGo holds the census while a reveal is in flight: CM6 draws an off-screen line a
   frame or more after the counter changed, and a title published in between would
   carry [fc:i / n] beside the pre-scroll [fsc:]/[fvis:] — R17 revealed inside the
   keypress, so the counter never led the scroll. Bounded: released after 500 ms. */
var fHold = 0;
function fGo(g, d) {                   // R26.11 + R26.13
  const st = fState(g);
  if (!st.open || !st.hits.length) return;
  if (fRead(g)) return;                // R26.24: reading view counts, it does not navigate
  const n = st.hits.length;
  st.idx = (st.idx + d + n) % n;       // past the last match IS the first: the cycle wraps
  let rel = false;
  const release = () => { if (rel) return; rel = true; fHold--; updateTitleNow(); };
  fHold++;
  setTimeout(release, 500);
  try { fPaint(g); } catch (e) { release(); throw e; }
  fReveal(g, release);                  // census after the match is on screen (CM6 may draw it frames later)
}
/* ---------- R26.15–R26.20: replace ---------- */
/* R26.17: ONE match — the current one — and the cycle moves on to the next.
   This goes through Ed.replace(), so it is an ordinary edit with its own undo
   entry, exactly like typing over a selection. */
function fRepOne(g) {
  const st = fState(g);
  if (!st.open || !st.rep || !st.q || !st.hits.length) return 0;
  const h = st.hits[st.idx], qlen = st.q.length, rt = fRepText(g);
  Ed.replace(g, { a: { l: h.l, c: h.c }, b: { l: h.l, c: h.c + qlen } }, rt, "replace");
  // #170: resume AFTER the inserted text, like stock 1.13.7 — resuming at its start re-selected the
  // replacement itself whenever it still matches the query ('foo' -> 'Foo'), so Replace never moved on
  fSync(g, false, { l: h.l, c: h.c + rt.length });
  fReveal(g);
  fRFocus(g);
  updateTitle();
  return 1;
}
function fRepText(g) {                 // an <input> cannot hold a newline; do not let one in anyway
  const r = fState(g).r;
  return String(r == null ? "" : r).replace(/[\r\n]/g, " ");
}
/* R26.18 + R26.20 — REPLACE-ALL IS ONE UNDO TRANSACTION.
   The whole row exists because of data loss: replace-all is the one command in
   the app that can rewrite a note in dozens of places at once, and the only
   thing between a mistyped query and a lost note is that ONE Ctrl+Z puts every
   byte back.
   That property is not a property of the loop, it is a property of WHERE the
   snapshot is taken. Ed.snap() pushes a FULL copy of lines[], so the correct
   shape is exactly one snap, taken BEFORE the first mutation, and then direct
   splices into the model. Looping over Ed.replace() would read identically and
   be wrong: it snaps per call, so N replacements push N entries and one undo
   restores only the LAST one — the note comes back mangled, and the user, who
   pressed undo once and saw the text move, believes it came back.
   The undo assertion in phase_find is the bytes of the file before and after,
   and docs/negctl-find/ is the proof it is observed failing when this snap is
   moved into the loop. */
function fRepAll(g) {
  const st = fState(g);
  if (!st.open || !st.rep || !st.q || !st.hits.length) return 0;
  const L = Ed.lines(g), qlen = st.q.length, rep = fRepText(g), n = st.hits.length;
  Ed.snap(g, "replace-all");           // ONCE, before anything changes. See above.
  for (let i = n - 1; i >= 0; i--) {   // right to left: an earlier hit's column is never invalidated
    const h = st.hits[i];
    L[h.l] = L[h.l].slice(0, h.c) + rep + L[h.l].slice(h.c + qlen);
  }
  /* The caret lands after the LAST replacement. Its column is the last hit's
     column shifted by every EARLIER hit on that same line (each moved the text
     right of it by rep.length - qlen) — the fixture has one hit per line, so a
     naive `last.c` would pass here and be wrong on any real note. */
  const last = st.hits[n - 1];
  const before = st.hits.filter(h => h.l === last.l && h.c < last.c).length;
  Ed.after(g, last.l, last.c + before * (rep.length - qlen) + rep.length);
  st.idx = 0;
  fSync(g, true);
  fReveal(g);
  fRFocus(g);
  updateTitle();
  return n;
}
function fOpenRep(g) {                 // R26.15
  if (!g) return;
  const t = g.active >= 0 ? g.tabs[g.active] : null;
  if (!t || t.kind) return;            // notes only
  /* R26.22: in reading view Ctrl+H is a NO-OP — not a disabled button, not an
     error: nothing happens at all, because there is no editable text under the
     bar to rewrite. It does not even open the find bar. */
  if (fRead(g)) return;
  const st = fState(g), bar = fBar(g);
  const wasOpen = st.open;
  if (!wasOpen) fOpen(g);              // fOpen() clears rep mode, so it must run FIRST
  st.rep = true;
  bar.querySelector(".reprow").hidden = false;
  const rin = bar.querySelector(".repq");
  rin.value = st.r;
  /* R26.16: Ctrl+H over an open find INHERITS the query — the search you are
     already looking at, with the same case rules, is the one being replaced.
     Focus goes where the new text is typed; on a cold open there is no query
     yet, so it goes to the find box instead. */
  if (wasOpen && st.q) { rin.focus(); rin.select(); } else fFocus(g);
  updateTitle();
}
function fOpen(g) {                    // R26.1
  if (!g) return;
  const t = g.active >= 0 ? g.tabs[g.active] : null;
  if (!t || t.kind) return;            // notes only — a graph tab has no text to search
  const st = fState(g), bar = fBar(g);
  st.open = true;
  bar.hidden = false;
  /* Ctrl+F is FIND. Re-pressing it over an open replace bar drops back to the
     find row (Obsidian: the replace row is a mode you enter deliberately). */
  st.rep = false;
  bar.querySelector(".reprow").hidden = true;
  fShape(g);                           // R26.21: reduced in reading view, full in the editor
  const inp = bar.querySelector(".findq");
  inp.value = st.q;
  fSync(g, true);
  fReveal(g);
  inp.focus();
  inp.select();                        // a re-press replaces the previous query, Obsidian-style
  updateTitle();
}
function fClose(g, atMatch) {          // R26.14
  const st = fState(g);
  const h = st.hits[st.idx], qlen = st.q.length;
  st.open = false;
  if (g.findEl) g.findEl.hidden = true;
  fClear(g);
  st.hits = [];
  /* Escape LEAVES THE CARET AT THE MATCH — this is what turns find into
     navigation instead of a counter. The match is left SELECTED (caret at its
     end), so the next keystroke replaces what was searched for.
     Reading view is excluded by `h.l == null`: its hits are rendered-text
     offsets with no source position, and there is no caret to place (R26.24). */
  if (atMatch && h && h.l != null && !fRead(g) && g.lp) { Ed.place(g, h.l, h.c); Ed.extendTo(g, h.l, h.c + qlen); }
  updateTitle();
}
/* Census (headless probe), published for the FOCUSED group by updateTitle:
     [find:1]              the bar is open
     [fels:<n>]            children of .findrow — R26.2's "five and no more"
     [fvels:<n>]           of those, the ones NOT hidden — 5 in the editor, 3 in
                           reading view (input, count, close): R26.21
     [fbar:full|read]      which bar the view is showing (R26.21/R26.23)
     [ffoc:q|r|lp|-]       where the DOM focus actually is (R26.1, R26.15)
     [fq:<query>]          the text IN THE BOX, not the state variable
     [frep:0|1]            is the replace row revealed (R26.15)
     [rels:<n>]            children of .reprow — replacement box, Replace, Replace all
     [fr:<text>]           the text in the REPLACEMENT box (R26.16 inheritance)
     [fc:<counter text>]   the counter's own textContent ("3 / 7", "0 / 0", "-" = empty)
     [fmk:<marked>/<hits>] DISTINCT hits carrying a painted mark (lp: or, on a line CM6
                           has not drawn, a mark in its decoration set) / hits found (R26.8)
     [fcw:<text>]          the painted text of the CURRENT match — a lowercase
                           query selecting "ALPHA" is how R26.4 is observed
     [fsc:<scrollTop>]     the note scroller's own scroll offset (R26.12)
     [fvis:0|1]            is the current match's box inside the scroller's box */
/* hits that carry a mark: painted spans, plus (lp only) hits whose mark is in the CM6
   decoration set on a line CM6 has not drawn — no DOM exists for such a line until it
   scrolls in, where the set paints it. A DRAWN hit still counts only with a painted span. */
function fMarked(g, marks) {
  const s = new Set(marks.map(m => m.dataset.fh));
  if (!fRead(g) && g.lp && Ed.hlUndrawn) for (const fh of Ed.hlUndrawn(g, "fd")) s.add(fh);
  return s;
}
function fTok(g) {
  const st = g && g.find;
  if (!st || !st.open || !g.findEl) return "";
  const bar = g.findEl, inp = bar.querySelector(".findq"), rin = bar.querySelector(".repq");
  const rrow = bar.querySelector(".reprow");
  const surf = fSurf(g);
  const marks = surf ? [...surf.querySelectorAll("span." + F_MARK)] : [];
  const cur = marks.filter(m => m.classList.contains(F_CUR));
  const a = document.activeElement;
  const q = s => String(s == null ? "" : s).replace(/[[\]|]/g, "").slice(0, 60);
  const cnt = bar.querySelector(".findcount").textContent;
  const row = bar.querySelector(".findrow");
  let t = " [find:1] [fels:" + row.children.length + "]" +
          " [fvels:" + [...row.children].filter(c => !c.hidden).length + "]" +
          " [fbar:" + (fRead(g) ? "read" : "full") + "]" +
          " [ffoc:" + (a === inp ? "q" : a === rin ? "r" : g.lp && (a === g.lp || g.lp.contains(a)) ? "lp" : "-") + "]" +
          " [fq:" + (q(inp.value) || "-") + "]" +
          " [frep:" + (st.rep && !rrow.hidden ? 1 : 0) + "]" +
          " [rels:" + rrow.children.length + "]" +
          " [fr:" + (q(rin.value) || "-") + "]" +
          " [fc:" + (q(cnt) || "-") + "]" +
          " [fmk:" + fMarked(g, marks).size + "/" + st.hits.length + "]" +
          " [fcw:" + (q(cur.map(m => m.textContent).join("")) || "-") + "]";
  if (surf) {
    t += " [fsc:" + Math.round(surf.scrollTop) + "]";
    if (cur.length) {
      const r = cur[0].getBoundingClientRect(), b = surf.getBoundingClientRect();
      t += " [fvis:" + (r.top >= b.top - 1 && r.bottom <= b.bottom + 1 ? 1 : 0) + "]";
    } else t += " [fvis:-]";
    t += " [frv:" + fRv + "]";
  }
  return t;
}
/* vaultbleed item 7 — [vbl:<seq>|t=<tags>|n=<notes>|s=<search hits>|b=<backlinks of Hub>|p=<peek errno>]
   What THIS window's vault answers, refreshed every 500ms and on focus:
   tag_counts (the tag pane's source), list_notes (the note list), search for
   the fixture's shared word "vbshared", backlinks_ctx("Hub"), plus the DOM
   tag pane's rows when it is rendered (folded into t=). The phase seeds
   vault-unique names (onlyA/onlyB/onlyC) and greps one window's token for the
   other vaults' names: a hit = bleed. seq proves the read is fresh.
   TEST-ONLY: inert unless the backend says OPENSIDIAN_VBPROBE=1 (vb_probe). */
let vblState = null, vblSeq = 0, vblBusy = false;
async function vblRun() {
  if (vblBusy || !vaultPath) return;
  vblBusy = true;
  try {
    const clean = s => String(s).replace(/[[\]|,]/g, " ").trim();
    const [p, tc, ns, sh, bl] = await Promise.all([
      inv("vb_probe"), inv("tag_counts").catch(() => ({})), inv("list_notes").catch(() => []),
      inv("search", { query: "vbshared" }).catch(() => []), inv("backlinks_ctx", { name: "Hub" }).catch(() => [])]);
    if (p == null) { vblState = null; return; }
    const dom = [...document.querySelectorAll("#taglist .tagrow")].map(e => e.dataset.tag || "");   // the tag pane as painted, when it was rendered
    const tags = [...new Set([...Object.keys(tc || {}), ...dom].map(clean).filter(Boolean))].sort();
    vblState = " [vbl:" + (++vblSeq) + "|t=" + tags.join(",") + "|n=" + (ns || []).map(clean).sort().join(",") +
      "|s=" + [...new Set((sh || []).map(h => clean(h.note)))].sort().join(",") +
      "|b=" + (bl || []).map(b => clean(b.note)).sort().join(",") + "|p=" + p + "]";
    updateTitle();
  } finally { vblBusy = false; }
}
function vblTok() { return vblState || ""; }
inv("vb_probe").then(v => {
  if (v == null) return;
  setInterval(vblRun, 500);
  window.addEventListener("focus", () => vblRun());
}).catch(() => {});
/* ---------- noobsidian goal, criterion 3: [nob:] user-facing-string census ----------
   No string the app RENDERS names the reference app; the one
   allowed form is the literal vault config dir (NOB_OK below, a path the user
   must recognise, e.g. the settings placeholder). This walks the live DOM:
   every text node and every human-facing attribute, hidden or shown (a
   hidden menu/pane string is one click from the screen) — plus the two data
   tables the UI renders panes FROM (the settings model, the command
   registry), so a pane the driver did not open is still covered. The note
   body, the file tree and the picker's vault paths are VAULT/USER content,
   not app strings, and are skipped (that also bounds the walk to the
   chrome, like the R22 ovf probe).
     [nob:<text nodes>/<attrs>/<model strings>|<hits>|ok=<n>|<where=text;...>]
                               ok = strings whose only match is that dir
     [nobxy:row=x,y|tab=x,y]   first explorer row + the focused pane's active
                               tab (click points for the driver's menus)
     [nobnav:<pane>@x,y|...]   while settings is open: every nav entry's
                               centre, "-" when scrolled out of #snav
   The needle is spelled out on purpose: this is the instrument that looks
   for the word (the goal's exceptions list, class PROBE).
   TEST-ONLY: inert unless the backend says OPENSIDIAN_NOBPROBE=1 (main.rs
   nob_probe, precedent type_probe) — no other phase's census changes and a
   shipped build never runs the walk. */
let nobProbe = false;
inv("nob_probe").then(v => { nobProbe = !!v; if (nobProbe) updateTitle(); }).catch(() => {});
const NOB_RE = /obsidian/i, NOB_OK = /\.obsidian\b/gi;
const NOB_SKIP = ".lp,.preview,.editor,#tree,#p-recent,#p-dirs";   // + the picker's vault paths (user content)
const NOB_ATTRS = ["title", "aria-label", "aria-description", "placeholder", "alt", "label"];
function nobTok() {
  if (!nobProbe) return "";
  const hits = [];
  let nok = 0;                       // strings whose ONLY match is the allowed config-dir literal
  const chk = (where, s) => {
    if (typeof s !== "string" || !NOB_RE.test(s)) return;
    if (!NOB_RE.test(s.replace(NOB_OK, ""))) { nok++; return; }
    hits.push(where + "=" + s.replace(/[[\]|;]/g, " ").replace(/\s+/g, " ").trim().slice(0, 60));
  };
  let nt = 0, na = 0, nm = 0;
  const tw = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  for (let t; (t = tw.nextNode());) {
    const p = t.parentElement;
    if (!p || p.closest("script,style," + NOB_SKIP)) continue;
    nt++; chk("text<" + ovfName(p) + ">", t.data);
  }
  for (const e of document.body.querySelectorAll("*")) {
    if (e.closest(NOB_SKIP)) continue;
    for (const k of NOB_ATTRS) if (e.hasAttribute(k)) { na++; chk("@" + k + "<" + ovfName(e) + ">", e.getAttribute(k)); }
    if (e.tagName === "INPUT" || e.tagName === "TEXTAREA" || e.tagName === "OPTION") { na++; chk("value<" + ovfName(e) + ">", e.value); }
  }
  if (SMODEL) {
    for (const n of SMODEL.nav) { nm += 2; chk("snav", n.entry); chk("snavh", n.group); }
    for (const r of SMODEL.rows) for (const k of ["section", "label", "desc", "default_shown"]) if (typeof r[k] === "string") { nm++; chk("srow:" + r.tab + "." + k, r[k]); }
  }
  for (const c of CMDS) { nm++; chk("cmd:" + c.id, c.name); }
  const c = r => Math.round(r.left + r.width / 2) + "," + Math.round(r.top + r.height / 2);
  const vis = e => !!e && e.getClientRects().length > 0;
  const row = [...document.querySelectorAll("#tree .trow.note")].find(vis);
  const tab = document.querySelector("#main .pane.focused .tabs .tab.active") || document.querySelector("#main .tabs .tab.active");
  let tabxy = "-";
  if (vis(tab)) { const r = tab.getBoundingClientRect(); tabxy = Math.round(r.left + Math.min(18, r.width / 3)) + "," + Math.round(r.top + r.height / 2); }
  let t = " [nob:" + nt + "/" + na + "/" + nm + "|" + hits.length + "|ok=" + nok + "|" + hits.slice(0, 4).join(";") + "]" +
          " [nobxy:row=" + (row ? c(row.getBoundingClientRect()) : "-") + "|tab=" + tabxy + "]";
  if (settingsOpen) {
    const N = $("snav").getBoundingClientRect();
    t += " [nobnav:" + [...$("snav").querySelectorAll(".snavi")].map(d => {
      const r = d.getBoundingClientRect();
      return d.dataset.pane + "@" + (r.height && r.top >= N.top && r.bottom <= N.bottom ? c(r) : "-");
    }).join("|") + "]";
  }
  return t;
}
/* [nobnav:] is read off the census, and nothing republished it when #snav
   scrolled (the other settings phases find nav entries by OCR, not by token),
   so an entry below the fold stayed "-" however far the driver wheeled. Probe-only. */
document.addEventListener("scroll", e => { if (nobProbe && e.target && e.target.id === "snav") updateTitle(); }, true);
/* perfhunt: scroll smoothness probe. Scrolling has no action to wrap, so a
   burst of scroll events (any scroller, capture phase) arms a rAF loop that
   records frame intervals until 250 ms pass without a scroll event, then emits
   ONE span per burst: ms = p95 frame interval, attrs = frames, p50/max interval,
   long = frames over 50 ms, where = explorer | note | other. Read-only: it
   touches no DOM and stops when the burst does. */
(function () {
  let on = false, last = 0, prev = 0, ivs = [], where = "other";
  function frame(t) {
    if (prev) ivs.push(t - prev);
    prev = t;
    if (performance.now() - last < 250) return requestAnimationFrame(frame);
    on = false;
    if (ivs.length) {
      const s = ivs.slice().sort((a, b) => a - b), q = p => s[Math.min(s.length - 1, Math.floor(p * s.length))];
      const r = x => Math.round(x * 100) / 100;
      perf.push("scroll_burst", r(q(0.95)), { where, frames: s.length, p50: r(q(0.5)), max: r(s[s.length - 1]),
                                             long: s.filter(x => x > 50).length });
    }
    ivs = []; prev = 0;
  }
  document.addEventListener("scroll", e => {
    last = performance.now();
    if (on) return;
    const el = e.target && e.target.closest ? e.target : null;
    where = el && el.closest("#tree") ? "explorer" : el && el.closest("#main") ? "note" : "other";
    on = true; requestAnimationFrame(frame);
  }, { capture: true, passive: true });
})();

/* startscr — [psg:] opening-screen geometry census (test-only instrument for the
   gate phase "startscr"). While the picker is up at the BOOT picker (no vault),
   the window title is "opensidian [psg:...]" — never the pane census, so no
   'panes:' reader mistakes the picker for a vault. Fields, ';'-separated,
   rects as client-px "x,y,w,h" (0.1 px), "-" = absent/hidden:
     vp=WxH  mode=main|create|open  theme=<data-theme>
     logo=<rect>,<naturalWidth>   title=<#ptname rect>   text=<#ptname text>
     card=<#pcard rect>
     btn=<button rect>@<.prow rect>/...      every visible .prow action button
     pb=<button rect>@<#p-btns rect>/...     every visible #p-btns button
     ovf=<n>,<first offenders>  elements in #picker whose content is wider
         than their box (scrollWidth > clientWidth + 1, incl. clipped button
         labels) or whose box leaves #pcard / the viewport horizontally
   TEST-ONLY: inert unless the backend says OPENSIDIAN_PSGPROBE=1 (main.rs
   psg_probe, precedent nob_probe) — a shipped build keeps its bare title. */
let psgProbe = false, psgLast = "";
function psgR(e) {
  if (!e || !e.getClientRects().length) return "-";
  const r = e.getBoundingClientRect();
  if (!r.width && !r.height) return "-";
  return [r.left, r.top, r.width, r.height].map(v => Math.round(v * 10) / 10).join(",");
}
function psgTok() {
  const pk = $("picker");
  const vis = e => e && e.getClientRects().length > 0;
  const card = $("pcard"), cr = card.getBoundingClientRect();
  const logo = $("plogo"), name = $("ptname") || $("ptitle");
  const txt = (name.textContent || "").replace(/[[\]|;@\/]/g, " ").trim();
  const mode = $("p-sub").hidden ? "main" : (pmode || "sub");
  const btn = [...document.querySelectorAll("#p-actions .prow")].map(row => {
    const b = row.querySelector("button");
    return vis(b) ? psgR(b) + "@" + psgR(row) : null;
  }).filter(Boolean).join("/") || "-";
  const pbw = $("p-btns");
  const pb = vis(pbw) ? [...pbw.querySelectorAll("button")].filter(vis).map(b => psgR(b) + "@" + psgR(pbw)).join("/") || "-" : "-";
  const bad = [];
  for (const e of [document.documentElement, document.body, ...pk.querySelectorAll("*")]) {
    if (!vis(e) && e !== document.documentElement && e !== document.body) continue;
    if (e.tagName === "UL" && e.id === "p-dirs" && !e.children.length) continue;
    const r = e.getBoundingClientRect();
    const why = e.scrollWidth > e.clientWidth + 1 && e.clientWidth > 0 ? "sw" + e.scrollWidth + ">" + e.clientWidth
      : e !== card && card.contains(e) && (r.left < cr.left - 0.5 || r.right > cr.right + 0.5) ? "card"
      : (r.left < -0.5 || r.right > innerWidth + 0.5) ? "vp" : "";
    if (why) bad.push(ovfName(e).replace(/[[\]|;@\/]/g, "") + ":" + why);
  }
  return " [psg:vp=" + innerWidth + "x" + innerHeight + ";mode=" + mode +
    ";theme=" + (document.documentElement.getAttribute("data-theme") || "unset") +
    ";logo=" + (logo ? psgR(logo) + "," + (logo.naturalWidth || 0) : "-") +
    ";title=" + psgR(name) + ";text=" + txt + ";card=" + psgR(card) +
    ";btn=" + btn + ";pb=" + pb + ";ovf=" + bad.length + "," + bad.slice(0, 4).join(",").slice(0, 160) + "]";
}
function psgPublish() {
  if (!CENSUS_ON || !psgProbe || vaultPath || $("picker").hidden) return;   // census-gate: a census title, never without OPENSIDIAN_CENSUS=1
  const t = "Opensidian" + vargTok() + psgTok() + sbarTok();   // noscroll: the boot picker's root/element scrollbars too (the pane census never runs here)
  if (t === psgLast) return;
  psgLast = t; document.title = t; pushTitle(t);
}
inv("psg_probe").then(v => { psgProbe = !!v; if (psgProbe) setInterval(psgPublish, 200); }).catch(() => {});
