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
    setState: function (s) { cm.state = s; },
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
