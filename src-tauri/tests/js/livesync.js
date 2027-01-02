/* #763 live sync scenarios for tests/livesync.rs: the REAL ui/editsync.js, the REAL save functions of ui/main.js and the
   vendored CodeMirror state + history. Fake: the view (state + dispatch), the disk (each read and write lands and answers
   in two steps the test picks) and the timers (a pending save runs when the test says so). */
var groups_ = [], disk = { text: "", v: 1 }, io = [], errs = [], failSave = false;
function groups() { return groups_; }
function curOf(g) { var t = g.tabs[g.active]; return t && !t.kind ? t.name : null; }
function bufOf(g) { return g.view.cm.state.doc.toString(); }
function setBase(t, b) { t.base = b; }
function updateStatus() {} function say() {} async function lpRender() {} async function preview() {}
EdSync.embedRefresh = function () {};
var FR = null, noticeSrc = "";
function clearTimeout() {} function setTimeout() { return 1; }
var console = { error: function (m, e) { errs.push(m + " " + (e && e.stack || e)); }, warn: function () {}, log: function () {} };
function call(run) { return new Promise(function (ok) { io.push({ run: run, ok: ok, st: 0 }); }); }
function step(i) { var o = io[i]; if (!o.st) { o.r = o.run(); o.st = 1; } else { io.splice(i, 1); o.ok(o.r); } }
function inv(cmd, a) { return call(function () { return disk.text; }); }
function saveNote(n, buf, stamp) {
  return call(function () { if (failSave) return false; if (stamp && stamp !== "v" + disk.v) return null; disk.text = buf; disk.v++; return "v" + disk.v; });
}
var Ed = { PLUGIN_EDIT: null, G: function (v) { return v.g; }, sync: function () {}, hfRestore: function () {},
  setText: function (g, t) { g.view.cm.setState(CMs.EditorState.create({ doc: t, extensions: g.view._ext })); } };
async function reloadInPlace(g, text, base) { Ed.setText(g, text); g.tabs[g.active].base = base; await 0; }
var clock = 1000;
function mk(text, name) {
  var v = { loaded: true };
  v._ext = [CMc.history({ newGroupDelay: 500 }), CMs.EditorState.transactionExtender.of(function (tr) {   // Ed.mount's undo grouping
    return !tr.docChanged || tr.isUserEvent("undo") || tr.isUserEvent("redo") || tr.annotation(CMc.isolateHistory) != null || tr.isUserEvent("input.type")
      ? null : { annotations: CMc.isolateHistory.of("full") }; })];
  var cm = v.cm = { state: CMs.EditorState.create({ doc: text, extensions: v._ext }),
    setState: function (s) { cm.state = s; }, destroy: function () {},
    dispatch: function (s) {
      var tr = s.startState ? s : cm.state.update(s), was = cm.state;
      cm.state = tr.state;
      var u = { docChanged: tr.docChanged, startState: was, state: tr.state, transactions: [tr] };
      if (tr.docChanged && v.g && v.g.view === v && !EdSync.carried(u)) v.g.saveT = 1;     // scheduleSave
      EdSync.live(v, u);
    } };
  var t = { name: name || "N", base: text, view: v }, g = { tabs: [t], active: 0, view: v, saveT: null };
  v.g = g; groups_.push(g);
  return g;
}
function reset(text, n) { groups_ = []; io = []; errs = []; failSave = false; EdSync._noteQ.clear(); savesInFlight.clear(); disk = { text: text, v: 1 }; var r = []; while (n--) r.push(mk(text)); return r; }
function type(g, at, s, ev) {
  clock += 10;
  g.view.cm.dispatch({ changes: { from: at, insert: s }, selection: { anchor: at + s.length },
    annotations: [CMs.Transaction.time.of(clock), CMs.Transaction.userEvent.of(ev || "input.type")] });
}
function T(g) { return g.view.cm.state.doc.toString(); }
function undo(g) { return CMc.undo(g.view.cm); }
function redo(g) { return CMc.redo(g.view.cm); }
function fire(g) { if (g.saveT) { g.saveT = null; saveBuf(g); } }
async function pump() { for (var i = 0; i < 30; i++) await 0; }
async function settle() { for (var k = 0; k < 400; k++) { await pump(); if (io.length) step(0); else { groups_.forEach(fire); await pump(); if (!io.length) return; } } errs.push("never settles"); }
async function outside(text) {      // another program writes the note; the watcher reports it
  disk.text = text; disk.v++;
  var dg = await EdSync.turn(function () { return "N"; }, async function () { return EdSync.follow("N", await inv("read_note"), null, true); });   // onVaultChanged
  for (var h of dg) await EdSync.saveMerged(h, "N");
}
var CASES = {
  async an_edit_is_in_the_other_editor_at_once() {
    var r = reset("ab", 3); type(r[0], 1, "X"); return [T(r[1]), T(r[2]), disk.text, r[1].saveT, r[0].saveT].join();
  },
  async undo_in_the_other_window_takes_it_back_everywhere() {
    var r = reset("ab", 2); type(r[0], 2, "X"); clock += 5000; type(r[1], 0, "Y");
    var o = [T(r[0])]; undo(r[1]); o.push(T(r[0])); undo(r[1]); o.push(T(r[0]), T(r[1])); redo(r[0]); o.push(T(r[1])); redo(r[0]); o.push(T(r[1])); return o.join();
  },
  async a_burst_is_one_step_in_both() {
    var r = reset("", 2); type(r[0], 0, "a"); type(r[0], 1, "b"); type(r[0], 2, "c"); clock += 5000; type(r[0], 3, "d");
    var o = []; undo(r[1]); o.push(T(r[0])); undo(r[1]); o.push("[" + T(r[0]) + "]"); return o.join();
  },
  async undo_with_no_history_of_its_own_still_follows() {
    var r = reset("ab", 1); type(r[0], 2, "X"); var g = mk("abX"); undo(r[0]); return [T(r[0]), T(g), undo(g), T(g)].join();
  },
  async the_caret_and_scroll_of_the_other_editor_stay() {
    var r = reset("abcdef", 2), n = 0; r[1].view.cm.dispatch({ selection: { anchor: 4 } });
    var d = r[1].view.cm.dispatch; r[1].view.cm.dispatch = function (s) { if (s.scrollIntoView || s.effects) n++; d.call(this, s); };
    type(r[0], 0, "XY"); var o = [r[1].view.cm.state.selection.main.head]; undo(r[0]); o.push(r[1].view.cm.state.selection.main.head, n); return o.join();
  },
  async an_editor_with_other_text_is_left_alone() {
    var r = reset("ab", 1), g = mk("other"); type(r[0], 0, "X"); return [T(r[0]), T(g)].join();
  },
  async typing_during_a_save_is_never_doubled() {
    var r = reset("", 2); type(r[0], 0, "x"); fire(r[0]); await pump(); step(0); await pump();       // the bytes landed, the save has not returned
    type(r[1], 1, "y"); fire(r[1]); await settle();
    return [T(r[0]), T(r[1]), disk.text, r[0].tabs[0].base, r[1].tabs[0].base].join();
  },
  async an_outside_write_is_merged_once() {
    var r = reset("one\n", 2); type(r[0], 0, "A"); outside("one\ntwo\n"); await settle();
    return JSON.stringify([T(r[0]), T(r[1]), disk.text]);
  },
  async a_save_that_meets_foreign_bytes_carries_the_other_editor() {
    var r = reset("", 2); type(r[0], 0, "A"); disk.text = "E"; disk.v++; fire(r[0]); await settle();
    return [T(r[0]), T(r[1]), disk.text].join();
  },
  async a_failed_save_leaves_every_editor_dirty() {
    var r = reset("", 2); failSave = true; type(r[0], 0, "A"); await settle(); var o = [disk.text, r[0].tabs[0].base, r[1].tabs[0].base, T(r[1])];
    failSave = false; type(r[1], 1, "B"); await settle(); return o.concat(T(r[0]), disk.text, r[0].tabs[0].base).join();
  },
  async a_background_tab_never_writes_older_text() {
    var r = reset("one\n", 2), v = r[1].view; r[1].tabs.push({ name: "M", base: "", view: null }); r[1].active = 1; r[1].view = null;   // N is behind M there
    type(r[0], 0, "A"); outside("one\ntwo\n"); await pump(); while (io.length && !T(r[0]).includes("two")) { step(0); await pump(); }
    type(r[0], 1, "B"); await settle(); return JSON.stringify([T(r[0]), v.cm.state.doc.toString(), disk.text]);
  },
};
/* the REAL ui/popout.js around the same saves: a window that closes, a tab that leaves */
var state = { root: { dir: "row", children: [] }, focused: null }, said = [];
function leaves(n) { return n.children ? n.children.flatMap(leaves) : [n]; }
function lpCommit() {} function say(m) { said.push(m); } function focusGroup(g) { state.focused = g; } function updateTitle() {} function unlinkTab() {} function ucPush() {}
function titleOf(n) { return n; } var scheduled = [];
function scheduleSave(g) { g.saveT = 1; scheduled.push(g); }
function tabGone() {}
var lastKeys = null;      // what the browser process still holds when a window is asked to close
Object.assign(Cur, { tell: function () {}, leave: function () {}, quiet: async function () { var f = lastKeys; lastKeys = null; await 0; if (f) f(); } });
async function loadActive(g) { await 0; var t = g.tabs[g.active]; if (t && t.view) { t.view.g = g; g.view = t.view; } g.gone = null; }
function win(n) {        // main with a tab of note M, and a pop-out with n panes, all of note names N0, N1 ...
  var r = reset("", n + 1), m = r[0]; m.tabs[0].name = "M"; m.tabs[0].base = T(m); state.root.children = [m]; state.focused = m; said = []; files = {};
  var ps = r.slice(1); ps.forEach(function (g, i) { g.pop = "popout-1"; g.pane = { remove: function () {} }; g.tabs[0].name = "N" + i; files["N" + i] = ""; }); files.M = "";
  Popout.wins.clear(); Popout.wins.set("popout-1", { label: "popout-1", win: {}, root: { dir: "row", children: ps }, last: ps[0], norm: {}, eyes: { takeRecords: function () { return []; }, disconnect: function () {} } });
  return { m: m, p: ps };
}
var files = null;
var disk1 = { inv: inv, saveNote: saveNote };
var failRead = null;        // the note whose file cannot be read
inv = function (cmd, a) { if (files && a && a.name && a.name === failRead) return Promise.reject(new Error("read")); return files && a && a.name ? call(function () { return files[a.name]; }) : files ? Promise.resolve() : disk1.inv(cmd, a); };
saveNote = function (n, buf, stamp) { return files ? call(function () { if (failSave) return false; files[n] = buf; return "s"; }) : disk1.saveNote(n, buf, stamp); };
function everywhere(w) { return groups_.flatMap(function (g) { return g.tabs.map(function (t) { return t.name + "=" + t.view.cm.state.doc.toString(); }); }).join("|") + " files " + JSON.stringify(files); }
function endWin() { files = null; Popout.wins.clear(); }
Object.assign(CASES, {
  async keys_in_one_pane_while_the_other_saves_are_not_lost_with_the_window() {
    var w = win(2), typed = 0; type(w.p[0], 0, "a"); type(w.p[1], 0, "b"); var end = Popout.close("popout-1");
    for (var k = 0; k < 60; k++) { await pump(); if (files.N0 === "a" && !typed) { typed = 1; type(w.p[0], 1, "LATE"); } if (io.length) step(0); }
    await end; var o = [typed, files.N0, files.N1, Popout.wins.size, said.length].join(); endWin(); return o;
  },
  async keys_still_on_their_way_when_the_window_closes_are_saved() {
    var w = win(1), g = w.p[0]; type(g, 0, "LAS"); lastKeys = function () { type(g, 3, "TKEYS"); }; var end = Popout.close("popout-1");
    for (var k = 0; k < 30; k++) { await pump(); if (io.length) step(0); }
    await end; var o = [files.N0, Popout.wins.size, said.length].join(); endWin(); return o;
  },
  async a_window_that_cannot_save_hands_over_its_text_and_never_mixes_notes() {
    var w = win(1), g = w.p[0]; g.tabs.push(mk("clean", "B").tabs[0]); groups_.pop(); files.B = "clean";
    failSave = true; type(g, 0, "KEEP"); var end = Popout.close("popout-1"); g.saveT = 1;
    for (var k = 0; k < 60; k++) { await pump(); fire(g); if (io.length) step(0); }
    await end; failSave = false; var o = JSON.stringify([w.m.tabs.map(function (t) { return t.name; }), T(w.m), files.B, files.N0, files.M, Popout.wins.size]);
    saveBuf(w.m); for (k = 0; k < 20; k++) { await pump(); if (io.length) step(0); }
    o += files.N0 + files.B; endWin(); return o;
  },
  async a_pane_whose_tab_left_never_saves_it_under_the_next_name() {
    var w = win(1), g = w.m; g.tabs.push(mk("other", "B").tabs[0]); groups_.pop(); files.B = "other";
    type(g, 0, "MINE"); var t = g.tabs[0]; Popout.take(g, t);
    var o = [g.saveT, await saveBuf(g), files.B]; w.p[0].tabs.push(t); w.p[0].active = 1; await loadActive(w.p[0]); Popout.arrived(t);
    o.push(scheduled.pop() === w.p[0], errs.length); errs = []; saveBuf(w.p[0]); for (var k = 0; k < 20; k++) { await pump(); if (io.length) step(0); }
    o.push(files.M, files.B); endWin(); return o.join();
  },
  async a_window_that_cannot_save_hands_over_its_text_even_when_the_main_pane_cannot_save_either() {
    var w = win(1), g = w.p[0]; type(w.m, 0, "MAIN"); type(g, 0, "KEEP"); failSave = true; failRead = "M";
    var end = Popout.close("popout-1"); for (var k = 0; k < 60; k++) { await pump(); if (io.length) step(0); }
    await end; failSave = false; failRead = null; errs = [];
    var o = [w.m.tabs.map(function (t) { return t.name + ":" + t.view.cm.state.doc.toString(); }).join("+"), Popout.wins.size].join(); endWin(); return o;
  },
  async a_tab_stays_where_it_is_when_the_pane_it_goes_to_closes_first() {
    var w = win(1), g = w.m, t = g.tabs[0], r = Popout.wins.get("popout-1"); type(g, 0, "X");
    var p = Popout.moveTo(g, t, { kind: "edge", g: w.p[0] }); await pump(); r.closing = true; groups_.pop();
    for (var k = 0; k < 20; k++) { await pump(); if (io.length) step(0); }
    var o = [await p, g.tabs.length, T(g), files.M, Popout.busy].join(); endWin(); return o;
  },
  async another_tab_in_front_during_a_save_does_not_double_the_text() {
    var r = reset("", 2), g = r[0], t = g.tabs[0]; type(g, 0, "x"); fire(g); await pump(); step(0); await pump();   // the bytes landed
    type(r[1], 1, "y"); var b = mk("other", "B"); groups_.pop(); g.tabs.push(b.tabs[0]); g.active = 1; g.view = b.view; b.view.g = g;
    await settle(); return [t.view.cm.state.doc.toString(), T(r[1]), disk.text, T(g)].join();
  },
  async keys_of_a_layout_we_do_not_know_go_back_as_they_came() {
    var doc = { floating: { id: "f", type: "floating", children: [{ id: "w", type: "window", children: [], width: 5, extra: { a: [1] } }], more: "yes" } };
    wsIds = {}; wsClone = function (o) { return JSON.parse(JSON.stringify(o)); }; wsIdOf = function (o, k) { return o[k]; }; wsNode = function () { return { id: "w", children: ["new"], direction: "vertical" }; };
    wsNodeIn = function () { return { children: [], dir: "row" }; };
    Popout.wsIn(doc, {}); var raw = Popout.raw[0]; Popout.raw = [];
    Popout.wins.set("popout-1", { root: {}, raw: raw, norm: { w: 7 }, st: {}, zoom: 0 }); var o = Popout.wsOut(); Popout.wins.clear(); Popout.wsIn({}, {});
    return JSON.stringify([o.more, o.children[0].extra, o.children[0].width, o.children[0].children, Popout.wsOut()]);
  },
  async a_plugin_that_hears_of_a_closing_window_still_finds_its_panes() {
    var w = win(1), g = w.p[0], seen = [], was = Cur.tell; Cur.tell = function (what) { if (what === "close") seen.push(Popout.wins.has("popout-1"), groups().includes(g) || roots().some(function (r) { return leaves(r).includes(g); }), g.tabs.length); };
    var end = Popout.close("popout-1"); for (var k = 0; k < 20; k++) { await pump(); if (io.length) step(0); }
    await end; Cur.tell = was; seen.push(Popout.wins.size); endWin(); return seen.join();
  },
  async a_window_that_opens_for_a_layout_that_is_gone_goes_again() {
    var w = win(1), old = { label: "popout-9", root: { children: [] }, eyes: { takeRecords: function () { return []; }, disconnect: function () {} }, win: {}, norm: {} }, was = Popout.make, loads = 0;
    var raw = {}; Popout.raw = [raw]; Popout.next = { list: [{ raw: raw, root: { children: [] }, place: {} }] };
    fg = function () { return w.m; }; Popout.make = async function () { await 0; Popout.raw = []; Popout.wins.set("popout-9", old); return old; };
    await Popout.restore(); Popout.make = was; var o = [Popout.wins.has("popout-9"), old.closing].join(); endWin(); return o;
  },
});
/* random editing in 2 to 3 editors with saves, answers and outside writes in any order. Every typed word is unique */
function rng(s) { return function (n) { s = (s * 1103515245 + 12345) & 0x7fffffff; return (s >> 8) % n; }; }
async function fuzz(seed, ext) {
  var R = rng(seed), r = reset("start\nmid\nend\n", 2 + R(2)), words = [], tail = "", ref = "start\nmid\nend\n", bad = [];
  for (var k = 0; k < 60; k++) {
    var g = r[R(r.length)], op = R(10);
    if (op < 4) { var w = "<" + words.length + ">", at = T(g).split("\n")[0].length; if (!ext) { at = R(ref.length + 1); ref = ref.slice(0, at) + w + ref.slice(at); } words.push(w); if (R(3) === 0) clock += 1000; type(g, at, w, R(4) ? "input.type" : "input.paste"); }
    else if (op < 6) fire(g);
    else if (op < 9) { if (io.length) step(R(io.length)); }
    else if (ext) { tail += "{" + k + "}"; outside(disk.text + "{" + k + "}"); }
    else if (undo(g)) { ref = T(g); if (R(2)) { redo(g); ref = T(g); } }
    if (R(2)) await pump();
    if (!ext) for (var h of r) if (T(h) !== ref) bad.push("step " + k + ": " + JSON.stringify([T(h), ref]));
    if (bad.length) break;
  }
  await settle();
  for (var h2 of r) if (T(h2) !== disk.text) bad.push("editor is not the disk: " + JSON.stringify([T(h2), disk.text]));
  if (!ext && disk.text !== ref) bad.push("disk is not what was typed");
  if (ext) for (var w2 of words) { var c = disk.text.split(w2).length - 1; if (c !== 1) bad.push(w2 + " is there " + c + " times: " + JSON.stringify(disk.text)); }
  return bad.concat(errs);
}
async function fuzzAll(ext, n) { var bad = []; for (var s = 1; s <= n; s++) { var b = await fuzz(s * 7919, ext); if (b.length) bad.push("seed " + s + ": " + b[0]); } return bad.length + " of " + n + (bad.length ? "\n" + bad.slice(0, 5).join("\n") : ""); }
var OUT = "pending";
function go(p) { OUT = "pending"; p.then(function (v) { OUT = String(v); }, function (e) { OUT = "threw " + e + " " + (e && e.stack); }); return 0; }
