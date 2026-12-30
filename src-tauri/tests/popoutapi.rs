// SPDX-License-Identifier: GPL-3.0-or-later
//! #763: the plugin API of pop-out windows. Runs the REAL ui/plugins/views.js factory and ui/curdoc.js in
//! JavaScriptCore; ui/popout.js and the OS window behind it are a fake whose grant the test gives by hand.
//!
//! openPopoutLeaf answers at once with a leaf whose container is a WorkspaceWindow; what is opened in the leaf
//! waits for the window; the same container object is the window's afterwards. A refused window falls back to a
//! tab. getRoot() of a leaf in a pop-out is workspace.floatingSplit, getContainer() its window.
#![cfg(target_os = "linux")]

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

#[test]
fn each_window_has_its_own_component() {
    all(&[
        ("H.popoutLeaf({}); grant(true); 0", "0"),
        ("var w = H.floating().children[0], c = w.component; String(c._loaded) + (c === w.component) + (c !== H.mainRoot().component)", "truetruetrue"),
    ]);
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
