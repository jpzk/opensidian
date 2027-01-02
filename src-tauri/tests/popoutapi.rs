// SPDX-License-Identifier: GPL-3.0-or-later
//! #763: the plugin API of pop-out windows. Runs the REAL ui/plugins/views.js factory and ui/curdoc.js in
//! JavaScriptCore; ui/popout.js and the OS window behind it are a fake whose grant the test gives by hand.
//!
//! openPopoutLeaf answers at once with a leaf whose container is a WorkspaceWindow; what is opened in the leaf
//! waits for the window; the same container object is the window's afterwards. A refused window falls back to a
//! tab. getRoot() of a leaf in a pop-out is workspace.floatingSplit, getContainer() its window.
#![cfg(target_os = "linux")]

#[path = "support/i18n_en.rs"]
mod i18n_en;

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

const STUB: &str = r#"
var window = this;
var document = { createElement: function (t) { return { tagName: t, className: '', ownerDocument: document,
  appendChild: function (c) { return c; } }; }, defaultView: this, getElementById: function () { return null; } };
class Events { constructor() { this._ev = new Map(); } on() { return {}; } off() {} offref() {} trigger() {} }
class Component { constructor() { this._loaded = false; } load() { this._loaded = true; } unload() { this._loaded = false; } }
function leaves(n) { return n.children ? n.children.flatMap(leaves) : [n]; }
var A = { id: 1, tabs: [{ name: 'Alpha', lid: 'aaaa' }, { name: 'Beta', lid: 'bbbb' }], active: 0 };
var state = { root: { dir: 'row', children: [A], el: 'main-el' }, focused: A };
var asked = [], grant = null;
var Popout = { wins: new Map(),
  make: function (place, root, item) { asked.push(place); return new Promise(function (ok, no) { grant = function (v) {
    if (v === 'throw') return no(new Error('no')); if (!v) return ok(null);
    var doc = {}, g = { id: 9, tabs: [], active: -1, pop: 'popout-1' }, win = { document: doc };
    var r = { label: 'popout-1', win: win, item: item || null, last: g, root: { dir: 'row', children: [g], el: 'pop-el' } };
    Popout.wins.set(r.label, r); Cur.tell('open', r); ok(r); }; }); },
  open: function (g, i, move, place, item) { return Popout.make(place, null, item).then(function (r) { if (!r) return false; var t = g.tabs.splice(i, 1)[0]; r.last.tabs.push(t); r.last.active = 0; return true; }); } };
function roots() { return [state.root].concat([...Popout.wins.values()].map(function (r) { return r.root; })); }
function groups() { return roots().flatMap(leaves); }
function fg() { return state.focused; }
function parentOf(x) { var hit = null; (function walk(n) { if (!n.children) return; if (n.children.includes(x)) hit = n; n.children.forEach(walk); }).call(null, state.root);
  [...Popout.wins.values()].forEach(function (r) { (function walk(n) { if (!n.children) return; if (n.children.includes(x)) hit = n; n.children.forEach(walk); })(r.root); }); return hit; }
var opened = [], GL = new Map(), OUT = 'pending';
class TFile { constructor(p) { this.path = p; this.extension = 'md'; } }
function run(p) { OUT = 'pending'; p.then(function (v) { OUT = String(v); }, function (e) { OUT = 'threw ' + e; }); return 0; }
"#;

const MAKE: &str = r#"
var F = window.__osPluginViews({ Component: Component, Events: Events, installDom: function () {}, setIcon: function () {},
  mk: function () { return document.createElement('div'); }, app: function () { return null; }, touch: function () {},
  vault: function () { return { getAbstractFileByPath: function (p) { return new TFile(p); }, on: function () {} }; }, TFile: function () { return TFile; },
  leafView: function () { return 'v'; }, leafState: function () { return { type: 'empty', state: {} }; }, activeLeaf: function () { return null; },
  openFileIn: function (l, f) { opened.push([f.path, l._grp ? l._grp.id : 'none']); return Promise.resolve(); },
  bindGroupLeaf: function (g, l) { GL.set(g, l); },
  groupLeaf: function (g) { return GL.get(g) || null; } });
var H = F.host, W = F.layout.WorkspaceWindow; 0
"#;

fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() { panic!("{js}: {}", e.to_str()); }
    v
}

fn ctx() -> javascriptcore::Context {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let src = std::fs::read_to_string(root.join("ui/plugins/views.js")).unwrap();
    let c = javascriptcore::Context::new();
    i18n_en::load(&c);
    ev(&c, STUB);
    // `const Cur` stays a binding of its own evaluate call in some engine versions: var, as the other tests do
    ev(&c, &include_str!("../../ui/curdoc.js").replacen("const Cur = ", "var Cur = ", 1).replacen("Cur.track(window);", "0;", 1));
    ev(&c, &src);
    ev(&c, MAKE);
    c
}

/// (script, expected): each runs after the one before it; a promise is settled between two scripts
fn all(steps: &[(&str, &str)]) {
    let c = ctx();
    for (js, want) in steps {
        assert_eq!(ev(&c, js), *want, "{js}");
    }
}

#[test]
fn a_popout_leaf_is_there_before_its_window() {
    all(&[
        ("var l = H.popoutLeaf({ w: 700, h: 800 }), w = l.getContainer(); String(w instanceof W)", "true"),
        ("String(w.win === window) + JSON.stringify(H.floating().children)", "true[]"),
        ("run(l.openFile(new TFile('Gamma.md')))", "0"),
        ("OUT + opened.length", "pending0"),               // nothing opens in the main window meanwhile
        ("grant(true); 0", "0"),
        ("OUT + JSON.stringify(opened)", "undefined[[\"Gamma.md\",9]]"),
        ("var r = Popout.wins.get('popout-1'); String(l.getContainer() === w) + (w.win === r.win) + (w.doc === r.win.document)", "truetruetrue"),
        ("String(H.floating().children[0] === w) + H.floating().children.length", "true1"),
        ("String(l.getRoot() === H.floating()) + (w.parent === H.floating()) + w.containerEl", "truetruepop-el"),
        ("String(w.children[0].children[0] === l)", "true"),  // one leaf, not a second one for the same empty pane
    ]);
}

#[test]
fn a_refused_window_gives_a_tab() {
    for no in ["false", "'throw'"] {
        all(&[
            ("var l = H.popoutLeaf({}); console = { error: function () {} }; run(l.openFile(new TFile('Gamma.md')))", "0"),
            (&format!("grant({no}); 0"), "0"),
            ("OUT + JSON.stringify(opened)", "undefined[[\"Gamma.md\",1]]"),
            ("String(l.getContainer() === H.mainRoot())", "true"),
        ]);
    }
}

#[test]
fn a_moved_leaf_stays_the_same_leaf() {
    all(&[
        ("var l = H.leafOfTab(A.tabs[1]), w = H.leafToPopout(l, {}); String(w === l.getContainer()) + (w instanceof W)", "truetrue"),
        ("grant(true); 0", "0"),
        ("String(l.getContainer() === w) + (l.getRoot() === H.floating()) + (l.parent.children[0] === l) + A.tabs.length", "truetruetrue1"),
        ("String(H.leafOfTab(A.tabs[0]).getContainer() === H.mainRoot())", "true"),
        ("var n = 0; H.iterateLeaves(function () { n++; }, false, true); n", "1"),   // iterateRootLeaves: main only
        ("n = 0; H.iterateLeaves(function () { n++; }, true); n", "2"),
        ("H.leavesOfType('markdown').length", "2"),
    ]);
}

#[test]
fn a_moved_empty_leaf_stays_the_same_leaf() {
    all(&[
        ("var l = H.popoutLeaf({}), w = l.getContainer(); String(H.leafToPopout(l, {}) === w) + asked.length", "true1"),   // on its way already: no second window
        ("grant(true); 0", "0"),
        ("Popout.wins.clear(); asked = []; var v = H.leafToPopout(l, {}); String(v !== w) + (l.getContainer() === v) + asked.length", "truetrue1"),
        ("grant(true); 0", "0"),
        ("String(l.getContainer() === v) + (v.children[0].children[0] === l) + (GL.get(Popout.wins.get('popout-1').last) === l)", "truetruetrue"),
    ]);
}

/// a window that closes makes the app look for views without a tab; one that waits for a save has no tab YET
#[test]
fn a_view_that_is_being_opened_survives_a_sweep() {
    all(&[
        ("class V { constructor(l) { this.leaf = l; this.st = {}; this.closed = 0; this.containerEl = { classList: { add: function () {} }, dataset: {}, remove: function () {} }; } load() {} unload() {} onOpen() {} onClose() { this.closed++; } getState() { return this.st; } setState(s) { this.st = s; } getDisplayText() { return 'P'; } getIcon() { return ''; } }; var made = []; H.registerView('p', 'pic', function (l) { var v = new V(l); made.push(v); return v; }); 0", "0"),
        ("var flushSave = function () { H.sweep(); return Promise.resolve(true); }, l = H.getLeaf('tab'); run(l.setViewState({ type: 'pic', state: { file: 'Img.png' }, active: true })); 0", "0"),
        ("[OUT, made.length, made[0].closed, made[0].st.file, l.view === made[0]].join()", "undefined,1,0,Img.png,true"),
        ("A.tabs.splice(A.tabs.indexOf(l._t), 1); H.sweep(); String(made[0].closed)", "1"),        // its tab went: closed as before
    ]);
}

#[test]
fn a_leaf_moved_while_another_tab_moves_goes_after_it() {
    all(&[
        ("var later = [], setTimeout = function (f) { later.push(f); }; Popout.busy = true; var l = H.leafOfTab(A.tabs[1]); 0", "0"),
        ("var w = H.leafToPopout(l, {}); [asked.length, l.getContainer() === w].join()", "0,true"),
        ("Popout.busy = false; later.splice(0).forEach(function (f) { f(); }); 0", "0"),
        ("grant(true); 0", "0"),
        ("[asked.length, l.getContainer() === w, w === Popout.wins.get('popout-1').item].join()", "1,true,true"),
    ]);
}

#[test]
fn each_window_has_its_own_component() {
    all(&[
        ("H.popoutLeaf({}); grant(true); 0", "0"),
        ("var w = H.floating().children[0], c = w.component; String(c._loaded) + (c === w.component) + (c !== H.mainRoot().component)", "truetruetrue"),
    ]);
}

/// The leaf is on its way: what a plugin opens in it goes to the new window, not into a second tab of the main one (PR #770 review)
#[test]
fn a_view_opened_in_a_leaf_that_is_moving_waits_for_its_window() {
    all(&[
        ("class V { constructor(l) { this.leaf = l; this.st = {}; this.closed = 0; this.containerEl = { classList: { add: function () {} }, dataset: {}, remove: function () {} }; } load() {} unload() {} onOpen() {} onClose() { this.closed++; } getState() { return this.st; } setState(s) { this.st = s; } getDisplayText() { return 'P'; } getIcon() { return ''; } }; var made = []; H.registerView('p', 'pic', function (l) { var v = new V(l); made.push(v); return v; }); 0", "0"),
        ("var l = H.leafOfTab(A.tabs[1]), w = H.leafToPopout(l, {}); run(l.setViewState({ type: 'pic', state: {}, active: false })); [OUT, made.length].join()", "pending,0"),
        ("grant(true); 0", "0"),
        ("[OUT, made.length, A.tabs.length, Popout.wins.get('popout-1').last.tabs.length, l.getContainer() === w].join()", "undefined,1,1,2,true"),
    ]);
}

/// What the dialogs of one window need (PR #770 review): which window a key belongs to, and an end when their window goes
#[test]
fn a_dialog_belongs_to_one_window() {
    all(&[
        ("function D(n) { var d = { body: { inert: false }, addEventListener: function () {}, removeEventListener: function () {}, querySelectorAll: function (s) { return [n + s]; } }; \
          d.defaultView = { document: d, closed: false, addEventListener: function () {}, removeEventListener: function () {}, requestAnimationFrame: function () {} }; return d; } \
          Object.assign(document, D('main'), { defaultView: window }); var d2 = D('pop'), w2 = d2.defaultView; window.requestAnimationFrame = function () {}; window.cancelAnimationFrame = function () {}; \
          Cur.join(w2); Cur.all(' x').join()", "main x,pop x"),
        ("var el = { ownerDocument: d2, isConnected: true }; [Cur.at({ currentTarget: d2 }, el), Cur.at({ currentTarget: w2 }, el), Cur.at({ currentTarget: document }, el), Cur.at({ currentTarget: window }, el)].join()", "true,true,false,false"),
        ("Cur.inert(true); var i = [document.body.inert, d2.body.inert]; Cur.inert(false); i.concat(document.body.inert, d2.body.inert).join()", "true,true,false,false"),
        ("var shut = []; Cur.hold(el, function () { shut.push('pop'); }); Cur.hold({ ownerDocument: document, isConnected: true }, function () { shut.push('main'); }); \
          Cur.hold({ ownerDocument: d2, isConnected: false }, function () { shut.push('gone'); }); Cur.leave(w2); shut.join()", "pop"),
    ]);
}

/// A vault switch ends this process after a last save. No window may take a key after that save: the text would be gone (PR #770 review)
#[test]
fn no_window_takes_input_once_a_vault_switch_has_begun() {
    let ui = std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui/main.js")).unwrap();
    let a = ui.find("async function openVault(p, replace) {").expect("openVault in main.js");
    let b = a + ui[a..].find("\n}\n").expect("end of openVault") + 3;
    let c = ctx();
    ev(&c, "var mk = function () { var d = { body: { inert: false }, addEventListener: function () {}, removeEventListener: function () {} }; d.defaultView = { document: d, closed: false, addEventListener: function () {}, removeEventListener: function () {}, requestAnimationFrame: function () {} }; return d; }; \
      var d1 = mk(), d2 = mk(); document.body = d1.body; document.addEventListener = document.removeEventListener = window.addEventListener = window.removeEventListener = window.requestAnimationFrame = window.cancelAnimationFrame = function () {}; Cur.join(d2.defaultView); \
      var at = [], lost = [], no = false, vaultPath = '/a', otel = { begin: function () {}, end: function () {}, flush: function () {} }, pErr = function () {}, pkUnder = pErr, $ = function () { return {}; }, console = { error: pErr }; \
      var inv = function () { return no ? Promise.reject('no') : Promise.resolve(); }; var see = function (w) { at.push(w, document.body.inert, d2.body.inert); }; var leaveVault = async function () { see('save'); return lost; }; 0");
    ev(&c, &ui[a..b]);
    let go = "at = []; run(openVault('/b', true).then(function () { see('end'); return at.join(); }))";
    ev(&c, go);
    assert_eq!(ev(&c, "OUT"), "save,true,true,end,true,true", "on its way out");
    ev(&c, "document.body.inert = d2.body.inert = false; lost = ['N']; 0"); ev(&c, go);
    assert_eq!(ev(&c, "OUT"), "save,true,true,end,false,false", "a note that could not be saved keeps every window open for input");
    ev(&c, "lost = []; no = true; 0"); ev(&c, go);
    assert_eq!(ev(&c, "OUT"), "save,true,true,end,false,false", "the other vault did not open");
}

/// A member that is used but does not exist is an exception at the moment of use, and nothing before it says so:
/// Cur.rank was missing, so every tab drag that left its window stopped while a pop-out was open.
#[test]
fn every_member_of_cur_and_popout_that_is_used_exists() {
    let ui = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui");
    let mut files = vec![];
    let mut dirs = vec![ui.clone()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(d).unwrap().map(|e| e.unwrap().path()) {
            if e.is_dir() { if !e.ends_with("vendor") { dirs.push(e); } } else if e.extension().is_some_and(|x| x == "js") { files.push(e); }
        }
    }
    let c = javascriptcore::Context::new();
    i18n_en::load(&c);
    ev(&c, &std::fs::read_to_string(ui.join("curdoc.js")).unwrap().replacen("const Cur = ", "var Cur = ", 1));
    ev(&c, &std::fs::read_to_string(ui.join("popout.js")).unwrap().replacen("const Popout = ", "var Popout = ", 1));
    let (mut seen, mut bad) = (0, vec![]);
    for f in &files {
        let s = std::fs::read_to_string(f).unwrap();
        for o in ["Cur", "Popout"] {
            for (i, m) in s.match_indices(&format!("{o}.")) {
                let id = |b: char| b.is_ascii_alphanumeric() || b == '_' || b == '$';
                if s[..i].chars().next_back().is_some_and(|b| id(b) || b == '.') { continue; }
                let name: String = s[i + m.len()..].chars().take_while(|&b| id(b)).collect();
                if name.is_empty() { continue; }
                seen += 1;
                if ev(&c, &format!("String('{name}' in {o})")) != "true" { bad.push(format!("{}: {o}.{name}", f.display())); }
            }
        }
    }
    assert!(seen > 300, "only {seen} uses found: the scan is broken");
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// the app page's frames and "is it on the screen" while pop-outs exist (ui/curdoc.js)
const FRAMES: &str = r#"
var log = [];
function mkWin(name) { var h = {}, q = [], n = 0, d = { hidden: false, addEventListener: function (t, f) { h[t] = f; }, removeEventListener: function () {} };
  var w = { name: name, closed: false, document: d, addEventListener: function () {}, removeEventListener: function () {},
    requestAnimationFrame: function (f) { n++; q.push([n, f]); return n; }, cancelAnimationFrame: function (i) { q = q.filter(function (x) { return x[0] !== i; }); },
    IntersectionObserver: function (f) { this.observe = function (e) { log.push(name + '+' + e.id); }; this.disconnect = function () { log.push(name + '-'); }; },
    hide: function (v) { d.hidden = v; if (h.visibilitychange) h.visibilitychange(); }, frame: function () { var o = q; q = []; o.forEach(function (x) { x[1](5); }); return o.length; } };
  d.defaultView = w; return w; }
var performance = { now: function () { return 777; } }, setTimeout = function () { return 0; };
var M = mkWin('main'), P1 = mkWin('p1'), P2 = mkWin('p2');
for (var k of ['requestAnimationFrame', 'cancelAnimationFrame', 'IntersectionObserver']) window[k] = M[k];
document = M.document; document.defaultView = window; M.document.getElementById = function () { return null; };
var native = window.requestAnimationFrame; 0
"#;

#[test]
fn a_hidden_main_window_does_not_stop_the_frames_of_a_popout() {
    let c = ctx();
    ev(&c, FRAMES);
    for (js, want) in [
        ("var a = requestAnimationFrame(function () { log.push('early'); }); Cur.join(P1); String(window.requestAnimationFrame !== native)", "true"),
        ("cancelAnimationFrame(a); String(M.frame())", "0"),                                                      // asked before the first pop-out, cancelled after
        ("requestAnimationFrame(function (t) { log.push('a' + t); }); [P1.frame(), M.frame(), log].join()", "0,1,a5"),
        ("log = []; requestAnimationFrame(function (t) { log.push('b' + t); }); M.hide(true); [M.frame(), P1.frame(), log].join()", "0,1,b777"),   // one that waited moves on, once
        ("log = []; var i = requestAnimationFrame(function () { log.push('no'); }); cancelAnimationFrame(i); [P1.frame(), log.length].join()", "0,0"),
        ("Cur.join(P2); requestAnimationFrame(function () { log.push('c'); }); P1.hide(true); [P1.frame(), P2.frame(), log].join()", "0,1,c"),
        ("log = []; requestAnimationFrame(function () { log.push('d'); }); P2.closed = true; Cur.leave(P2); P1.hide(false); [P2.frame(), P1.frame(), log].join()", "0,1,d"),   // its window went
        ("log = []; requestAnimationFrame(function () { log.push('e'); }); M.hide(false); [P1.frame(), M.frame(), log].join()", "0,1,e"),
    ] {
        assert_eq!(ev(&c, js), want, "{js}");
    }
}

#[test]
fn what_is_on_the_screen_is_asked_of_the_window_it_is_in() {
    let c = ctx();
    ev(&c, FRAMES);
    for (js, want) in [
        ("Cur.join(P1); var el = { id: 'x', ownerDocument: P1.document }, off = Cur.watch(el, function () {}); 0", "0"),
        ("String(log)", "p1+x"),
        ("log = []; Cur.tell('tabs', null); String(log)", ""),                       // the same window: nothing is made again
        ("el.ownerDocument = document; Cur.tell('tabs', null); String(log)", "p1-,main+x"),
        ("log = []; off(); el.ownerDocument = P1.document; Cur.tell('tabs', null); String(log)", "main-"),
    ] {
        assert_eq!(ev(&c, js), want, "{js}");
    }
}

#[test]
fn a_hidden_main_window_does_not_stop_size_changes_in_a_popout() {
    let c = javascriptcore::Context::new();
    i18n_en::load(&c);
    ev(&c, STUB);
    ev(&c, FRAMES);
    ev(&c, r#"function mkRO(name) { return class { constructor(f) { this.f = f; this.n = name; } observe(e) { log.push(name + '+' + e.id); this.e = e; } unobserve(e) { log.push(name + '~' + e.id); } disconnect() { log.push(name + '-'); } }; }
      window.ResizeObserver = mkRO('main'); var made = null; P1.ResizeObserver = class extends mkRO('p1') { constructor(f) { super(f); made = this; } }; 0"#);
    ev(&c, &include_str!("../../ui/curdoc.js").replacen("const Cur = ", "var Cur = ", 1).replacen("Cur.track(window);", "0;", 1));
    for (js, want) in [
        ("Cur.join(P1); var n = 0, el = { id: 'x', ownerDocument: P1.document }, mainEl = { id: 'm', ownerDocument: document }; var ro = new ResizeObserver(function () { n++; }); ro.observe(el); ro.observe(mainEl); String(log)", "main+x,main+m"),
        ("log = []; M.hide(true); String(log)", "p1+x"),                               // only what is in the pop-out
        ("made.f([]); Cur.tell('tabs', null); [n, log].join()", "1,p1+x"),             // the callback comes, and nothing is watched twice
        ("log = []; M.hide(false); String(log)", "p1-"),
        ("log = []; M.hide(true); ro.disconnect(); String(log)", "p1+x,main-,p1-"),
        ("log = []; M.hide(false); M.hide(true); String(log)", ""),
    ] {
        assert_eq!(ev(&c, js), want, "{js}");
    }
}

/// The key-before-click rule of ui/editor.js: a key stamped before the last mouse press is typed where the caret was
/// at that press. Each window counts its stamps from its own start, so the rule holds within one window only: a key
/// typed in a pop-out looked older than the click that opened it and was typed into the main window's note.
#[test]
fn a_key_typed_in_a_popout_never_goes_into_the_main_windows_note() {
    let ed = include_str!("../../ui/editor.js");
    let from = ed.find("Ed.kro = {").expect("Ed.kro");
    let to = from + ed[from..].find("\nEd.kroTok").expect("the end of the rule");
    let c = javascriptcore::Context::new();
    i18n_en::load(&c);
    ev(&c, r#"var window = this, performance = { now: function () { return 60000; } }, on = { mousedown: [], keydown: [], keyup: [], blur: [] }, typed = [], Ed = { isSuperKey: function () { return false; } };
      function addEventListener() {}
      var CMs = { Transaction: { userEvent: { of: function (x) { return x; } } } };
      var doc = { length: 9 }, cm = { dom: { isConnected: true }, state: { doc: doc, selection: { main: { empty: true, head: 4 } } },
        dispatch: function (t) { typed.push(t.changes.insert + '@' + t.changes.from); } };
      var CMv = { EditorView: { findFromDOM: function () { return cm; } } };
      var Cur = { active: { closest: function () { return {}; } }, onWin: function (t, f) { on[t].push(f); } };
      var M = { performance: { now: function () { return 60000; } } }, P = { performance: { now: function () { return 900; } } };
      function fire(w, type, ts, more) { var e = Object.assign({ currentTarget: w, timeStamp: ts, eaten: false, preventDefault: function () {},
        stopImmediatePropagation: function () { this.eaten = true; } }, more); on[type].forEach(function (f) { f(e); }); return String(e.eaten); } 0"#);
    ev(&c, &ed[from..to]);
    for (js, want) in [
        ("fire(M, 'mousedown', 50000, { button: 0 })", "false"),
        ("fire(P, 'keydown', 800, { key: 'x' })", "false"),          // 800 ms after the pop-out opened: the pop-out's own key
        ("String(typed)", ""),
        ("fire(M, 'keydown', 49990, { key: 'y' })", "true"),         // the same window: overtaken by the click, put back
        ("String(typed)", "y@4"),
        ("fire(M, 'keydown', 50010, { key: 'z' })", "false"),
        ("fire(P, 'mousedown', 850, { button: 0 }); fire(P, 'keydown', 840, { key: 'w' })", "true"),   // the rule works in a pop-out too
        ("String(typed)", "y@4,w@4"),
    ] {
        assert_eq!(ev(&c, js), want, "{js}");
    }
}

/// The app page is loaded again (a stricter CSP). The code of every window ends with it, so what was typed in any of
/// them is on disk before, a note that cannot be saved holds the reload, and the layout is written with its windows.
#[test]
fn the_page_goes_only_when_every_window_is_saved() {
    let c = javascriptcore::Context::new();
    i18n_en::load(&c);
    ev(&c, r#"var log = [], bad = 0, later = [], console = { error: function () {} }, location = { reload: function () { log.push('reload'); } };
      function setTimeout(f) { later.push(f); return 1; } function clearTimeout() {} function say(m) { log.push('say ' + m); } function titleOf(n) { return n; }
      var Cur = { quiet: function () { log.push('quiet'); return Promise.resolve(); } }, EXCAL = null, wsInFlight = null, wsT = 5;
      function wsFlush() { wsT = null; log.push('layout'); return Promise.resolve(); }
      function tab(n) { return { name: n, base: '' }; }
      var A = { tabs: [tab('Alpha')], active: 0, d: false }, P = { tabs: [tab('Beta')], active: 0, d: true, pop: 'popout-1' }, state = {};
      function groups() { return [A, P]; } function bufDirty(g) { return g.d; }
      function flushSave(g) { if (g.d) { if (bad > 0) { bad--; log.push('failed'); } else { g.d = false; log.push('saved ' + g.tabs[0].name); } } return Promise.resolve(true); }"#);
    ev(&c, &include_str!("../../ui/popout.js").replacen("const Popout = ", "var Popout = ", 1));
    for (js, want) in [
        ("Popout.renew(); 0", "0"),
        ("log.join()", "quiet,saved Beta,layout,reload"),
        ("log = []; P.d = true; bad = 2; Popout.renew(); 0", "0"),
        ("log.join('|')", "quiet|failed|say “Beta” could not be saved. The new setting takes full effect once it is."),
        ("log = []; later.splice(0).forEach(function (f) { f(); }); 0", "0"),
        ("log.join()", "quiet,failed"),                              // said once
        ("log = []; later.splice(0).forEach(function (f) { f(); }); 0", "0"),
        ("log.join()", "quiet,saved Beta,reload"),
    ] {
        assert_eq!(ev(&c, js), want, "{js}");
    }
    for (f, s) in [("security.js", include_str!("../../ui/security.js")), ("loader.js", include_str!("../../ui/plugins/loader.js"))] {
        assert_eq!(s.matches("location.reload()").count(), s.matches("location.reload() : Popout.renew()").count(), "ui/{f} reloads the page without saving the windows");
    }
}

/// The backend's grant is good for 5 s. A page that was busy longer between the grant and its window.open (a big graph on
/// a slow machine) asks again, instead of leaving the tab where it was. A window refused at once is not asked for twice.
/// And window.open runs from a timer of the page: from code entered through a pop-out WebKit says no (2 in 90 windows).
#[test]
fn a_grant_that_ran_out_is_asked_for_again() {
    let c = javascriptcore::Context::new();
    i18n_en::load(&c);
    ev(&c, r#"var log = [], now = 0, busy = [], armed = 0, console = { error: function () {} };
      var performance = { now: function () { return now; } };
      function say(m) { log.push('say ' + m); } function errStr(e) { return String(e); }
      function inv(name) { armed = now; log.push('arm'); now += busy.shift() || 0; return Promise.resolve('popout-' + log.length); }
      var timer = false, no = false, window = { setTimeout: function (f) { Promise.resolve().then(function () { timer = true; f(); timer = false; }); }, open: function (u) { if (!timer || no || now - armed > 5000) { log.push('denied'); return null; }
        return { get document() { log.push('open ' + u); throw 'far enough'; } }; } };
      function ask() { log = []; Popout.make({}).then(function (r) { log.push('gave ' + r); }, function (e) { log.push(String(e)); }); return 0; }"#);
    ev(&c, &include_str!("../../ui/popout.js").replacen("const Popout = ", "var Popout = ", 1));
    for (js, want) in [
        ("ask()", "0"),
        ("log.join()", "arm,open about:blank,far enough"),
        ("busy = [6000]; ask()", "0"),
        ("log.join()", "arm,denied,arm,open about:blank,far enough"),
        ("busy = [6000, 6000, 6000, 6000]; ask()", "0"),
        ("log.join()", "arm,denied,arm,denied,arm,denied,say Could not open a new window,gave null"),
        ("busy = []; no = true; ask()", "0"),
        ("log.join()", "arm,denied,say Could not open a new window,gave null"),
    ] {
        assert_eq!(ev(&c, js), want, "{js}");
    }
}

/// WebKit can stand still for ever when a window closes with a player in it that is still starting. So every player that ever
/// came into the window goes to the app page first, also one that is out of the page before it loads. Those of others stay.
#[test]
fn a_window_goes_without_its_players() {
    let c = javascriptcore::Context::new();
    i18n_en::load(&c);
    ev(&c, r#"var log = [], later = [], console = { error: function (a, e) { log.push(a + e); } }, setTimeout = function (f) { later.push(f); };
      function tick() { log = []; later.splice(0).forEach(function (f) { f(); }); return log.join(); }
      function doc(n) { return { n: n, createElement: function (k) { return player('made ' + k, this, k.toUpperCase()); }, adoptNode: function (a) { log.push(a.id + ' to ' + n); a.ownerDocument = this; } }; }
      function player(id, d, kind) { return { id: id, nodeName: kind || 'AUDIO', ownerDocument: d, paused: true, readyState: 0, pause: function () { log.push(this.id + ' quiet'); },
        querySelectorAll: function () { return []; }, removeAttribute: function () {}, load: function () { log.push(this.id + ' ended'); } }; }
      function box(a) { return { nodeName: 'DIV', firstElementChild: a, querySelectorAll: function () { return [a]; } }; }
      function MutationObserver(f) { this.tell = f; this.left = []; this.observe = function (d) { log.push('watch ' + d.n); }; this.takeRecords = function () { return this.left.splice(0); }; }
      var document = doc('main'), pop = doc('pop'), other = doc('other'), r = { win: { document: pop } };
      var shown = player('shown', pop), late = player('late', pop, 'VIDEO'), theirs = player('theirs', other), ours = player('ours', document), img = player('img', pop, 'IMG');"#);
    ev(&c, &include_str!("../../ui/popout.js").replacen("const Popout = ", "var Popout = ", 1));
    for (js, want) in [
        ("Popout.listen(r); log.join()", "watch pop"),
        ("r.eyes.tell([{ addedNodes: [box(shown), shown, theirs, ours, img] }]); pop.createElement('audio').id = 'hidden'; pop.createElement('div'); Popout.media.size", "4"),
        ("log = []; r.eyes.left = [{ addedNodes: [late] }]; Popout.hush(r); log.join()", "shown quiet,shown to main,hidden quiet,hidden to main,late quiet,late to main"),
        ("[shown, late, theirs, ours, img].map(function (a) { return a.ownerDocument.n; }).join()", "main,main,other,main,pop"),
        ("tick()", ""),
        ("shown.readyState = 1; late.error = {}; tick()", "shown ended,late ended"),
        ("later.length", "1"),
        ("later = []; log = []; late.ownerDocument = pop; r.eyes.tell([]); log.join()", ""),
        ("r.over = true; r.eyes.tell([]); log.join()", "late quiet,late to main"),
        ("later = []; shown.paused = false; Popout.end(shown, 5); tick() + later.length", "0"),
    ] {
        assert_eq!(ev(&c, js), want, "{js}");
    }
    let src = include_str!("../../ui/popout.js");
    let part = |from: &str| { let s = &src[src.find(from).expect(from)..]; &s[..s.find("\n  },").unwrap()] };
    assert!(part("\n  drop(r, quiet) {").contains("Popout.hush(r);"), "the window goes with its players");
    assert!(part("\n  async close(label) {").contains("r.over = true; Popout.hush(r); }, 4000)") && include_str!("../src/popout.rs").contains("GRACE: Duration = Duration::from_secs(5)"), "main.rs closes the window first");
    let make = part("\n  async make1(");
    assert!(make.find("Popout.listen(r)").expect("nobody listens for players") < make.find("host.append(").unwrap(), "a player can come before the ear");
}

/// main.rs has no window in a unit test, so its two rules are read: a page that starts closes the windows of the page
/// before it, and a protection switched on reaches the windows that are open.
#[test]
fn a_popout_outlives_neither_its_page_nor_a_protection() {
    let src = include_str!("../src/main.rs");
    let body = |head: &str| { let s = &src[src.find(head).unwrap_or_else(|| panic!("no {head}"))..]; &s[..s.find("\n}\n").expect("its end")] };
    let page = body("fn page_window(");
    let start = &page[page.find("PageLoadEvent::Started").expect("the page start hook")..];
    let kill = start.find("for p in popouts(w.app_handle())").expect("a new page leaves the old pop-outs open");
    assert!(start[kill..].contains("p.destroy()"));
    let set = body("async fn security_set(");
    for f in ["sec_webgl(&w, gl)", "sec_clip(&w, clip)"] {
        let at = set.find(f).unwrap_or_else(|| panic!("security_set does not call {f}"));
        assert!(set[..at].trim_end().ends_with("for w in page_wins(&win) {"), "{f} reaches the main window only");
    }
    assert!(body("fn page_wins(").contains("popouts("), "page_wins without the pop-outs");
}

/// A close request does not queue behind the keys pressed before it. When the page was busy it comes BEFORE them, and a wait
/// by the clock saw no key and closed at once (measured: up to 7 of 7 characters lost). quiet() ends with the mark behind them.
#[test]
fn a_close_waits_for_the_keys_pressed_before_it() {
    let c = javascriptcore::Context::new();
    i18n_en::load(&c);
    ev(&c, r#"var later = [], now = 9000, log = [], can = true, asked = 0, console = { error: function () {} }, performance = { now: function () { return now; } };
      function setTimeout(f, ms, a) { later.push({ f: function () { f(a); }, ms: ms }); return later.length; } function clearTimeout(i) { if (i) later[i - 1] = null; }
      function fire(ms) { later.forEach(function (t, i) { if (t && t.ms === ms) { later[i] = null; now += ms; t.f(); } }); }
      function ResizeObserver() {} ResizeObserver.prototype = { observe: function () {}, unobserve: function () {}, disconnect: function () {} }; var IntersectionObserver = ResizeObserver;
      function win() { var w = { on: [], addEventListener: function (t, f) { if (t === 'keydown') w.on.push(f); } }; w.document = { activeElement: null, defaultView: w, addEventListener: function () {} }; return w; }
      var window = win(), document = window.document, P = win();
      window.ResizeObserver = ResizeObserver; window.IntersectionObserver = ResizeObserver;
      function key(w, k, own) { var e = { key: k === 'F24' ? 'Unidentified' : k, code: k, isTrusted: own !== 'page', ctrlKey: !!own, altKey: !!own, shiftKey: !!own, stopped: 0, preventDefault: function () {}, stopImmediatePropagation: function () { e.stopped = 1; } }; w.on.forEach(function (f) { f(e); }); return e.stopped; }"#);
    ev(&c, &include_str!("../../ui/curdoc.js").replacen("const Cur = ", "var Cur = ", 1));
    ev(&c, "Cur.track(P); Cur.mark = function (w) { asked++; return Promise.resolve(can); }; function ask() { log = []; Cur.quiet(P).then(function () { log.push('closes'); }); } 0");
    for (js, want) in [
        ("ask(); asked", "1"),
        ("log.join()", ""),                                          // no key was seen yet, and still it waits
        ("key(P, 'a'); fire(150); log.join()", ""),                  // slow keys: a pause is not the end
        ("key(P, 'F24', 'page'); log.join()", ""),                   // a plugin cannot forge it
        ("key(window, 'F24', 'own'); log.join()", ""),               // another window's keys say nothing about this one's
        ("String(key(P, 'F24', 'own'))", "1"),                       // ours: no other listener gets it
        ("log.join()", "closes"),
        ("String(key(P, 'F24', 'own'))", "0"),                       // nobody waits: it is the user's own key
        ("ask(); 0", "0"),
        ("fire(2500); 0", "0"),
        ("log.join()", "closes"),                                    // the mark never came: the window still closes
        ("can = false; now += 9000; ask(); 0", "0"),
        ("log.join()", "closes"),                                    // not Linux, nobody typed: at once
        ("key(P, 'b'); ask(); 0", "0"),
        ("log.join()", ""),                                          // not Linux, just typed: by the clock
    ] {
        assert_eq!(ev(&c, js), want, "{js}");
    }
}
