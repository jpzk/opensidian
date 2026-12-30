// SPDX-License-Identifier: GPL-3.0-or-later
/* issue #715: the Agent view in the saved layout. Evaluated by tests/agentws.rs (JavaScriptCore) after
   wsSide / wsSideTabs / wsSideKeep / wsSideLeaf (ui/main.js) and wsState / wsRestore (ui/agentchat.js),
   taken as they are. Sets RESULT to "ok" or the first step that failed. */
var RESULT = "pending", LOG = [], S = {}, ROWS = [], ON = true;
var sidePane = "files", sideOpen = true, rightOpen = false, rTab = "bl", feSortRaw = "alphabetical";
var wsIds = {}, wsSideRaw = {}, wsSide0 = {}, ids = 0;
var view = "list", cur = null, cfg = null, enabled = false, list = [], lastErr = "", firstShow = true, confirmDel = "", pop = "", renaming = false;
var window = { __osAgentChat: { wsState: wsState } };
function wsId() { return "id" + (++ids); }
function wsIdOf(o, k) { return o[k] || (o[k] = wsId()); }
function wsClone(o) { return JSON.parse(JSON.stringify(o)); }
function $(id) { return { value: "" }; }
function st(p) { return S[p] || (S[p] = { items: [], loaded: false }); }
function visible() { return sidePane === "agent"; }
function setPane(p) { sidePane = p; LOG.push("pane:" + p); }
function paint() { LOG.push("paint"); }
function refresh() { cfg = {}; enabled = ON; return Promise.resolve(); }
function loadList() { list = ROWS.map(function (p) { return { path: p }; }); return Promise.resolve(); }
function openSession(p, quiet) { cur = p; view = "chat"; st(p).items = [{}]; st(p).loaded = true; LOG.push("open:" + p + ":" + quiet); return Promise.resolve(); }
function newSession(quiet) { cur = "agent/new.md"; view = "chat"; st(cur).loaded = true; LOG.push("new:" + quiet); return Promise.resolve(); }
(async function () {
  var is = function (what, got, want) { got = JSON.stringify(got); want = JSON.stringify(want); if (got !== want) throw new Error(what + ": " + got + ", want " + want); };
  var A = "agent/a.md", B = "agent/b.md", AG = "opensidian-agent";
  var shown = function (o) { return wsSideLeaf(o); };
  var restore = async function (pane, w) { LOG = []; sidePane = pane; await wsRestore(w); return LOG.join(" "); };

  // saving
  sidePane = "agent"; view = "chat"; cur = A; S[A] = { items: [{}], loaded: true };
  is("an open session is saved", shown(wsSide("left")), { type: AG, state: { session: A } });
  S[B] = { items: [], loaded: true }; cur = B;
  is("a new session without a message is not", shown(wsSide("left")).state, {});
  view = "list"; cur = null;
  is("the session list", shown(wsSide("left")), { type: AG, state: {} });
  sideOpen = false; is("closed", wsSide("left").collapsed, true); sideOpen = true;

  // saving over a sidebar that came from a file: its leaves stay
  var file = { id: "l", type: "split", children: [{ id: "t", type: "tabs", children: [
    { id: "f", type: "leaf", state: { type: "file-explorer", state: { sortOrder: "alphabetical" } } },
    { id: "s", type: "leaf", state: { type: "search", state: { query: "x" } } }] }], direction: "horizontal", width: 300 };
  wsSideRaw = { left: wsClone(file) }; wsSide0 = { left: "files" }; view = "chat"; cur = A;
  var o = wsSide("left");
  is("the Agent leaf is added and shown", [shown(o), o.children[0].children.length, o.width], [{ type: AG, state: { session: A } }, 3, 300]);
  wsSideRaw = { left: wsClone(o) }; wsSide0 = { left: "agent" }; view = "list"; cur = null;
  is("back in the list the old session is gone", shown(wsSide("left")), { type: AG, state: {} });
  sidePane = "files"; o = wsSide("left");
  is("another pane showing", [shown(o).type, o.children[0].children.length], ["file-explorer", 3]);

  // restoring
  ROWS = [A, B];
  is("the session opens without the focus", await restore("files", { session: A }), "open:" + A + ":true pane:agent");
  is("already open", await restore("agent", { session: A }), "paint");
  is("switched", await restore("agent", { session: B }), "open:" + B + ":true paint");
  is("a path Rust does not list", [await restore("files", { session: "../../etc/x.md" }), view, cur], ["pane:agent", "list", null]);
  is("not even a string", [await restore("files", { session: { a: 1 } }), view], ["pane:agent", "list"]);
  is("the list", [await restore("files", {}), view], ["pane:agent", "list"]);
  is("a layout without the Agent view", await restore("files", null), "");
  LOG = []; sidePane = "files"; var p = wsRestore({ session: A }); wsRestore(null); await p;
  is("a second layout cancels the first", LOG.join(" "), "");
  LOG = []; p = wsRestore({ session: A }); sidePane = "search"; await p;
  is("the user's tab wins", [LOG.join(" "), sidePane], ["", "search"]);
  ROWS = []; is("no sessions at all", await restore("files", { session: A }), "new:true pane:agent");
  cfg = null; ON = false; ROWS = [A];
  is("the Agent plugin is off", await restore("files", { session: A }), "");
})().then(function () { RESULT = "ok"; }, function (e) { RESULT = String(e && e.message || e); });
