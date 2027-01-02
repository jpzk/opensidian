// SPDX-License-Identifier: GPL-3.0-or-later
//! #624: one press on the live-preview title opens its editor with the caret at the click, a double click selects the
//! whole name. Runs the REAL `titlePress` / `onTitleRepress` / `openTitleEdit` / `closeTitleEdit` / `onTitleBlur` /
//! `commitTitleEdit` / `titleCheck` / `titleBox` / `titleHit` out of ui/main.js in JavaScriptCore (the webview's engine,
//! the same pinned dev-dep as qsenter.rs) over a small DOM: focus() blurs the element that had it, removing the focused
//! element fires blur, a Range is the text it covers. The press handler of the note column itself (mkView) needs the
//! whole editor, so its wiring is read off the source. Negative: before #624 there is no `titlePress`, a press on the
//! title only calls preventDefault.
#![cfg(target_os = "linux")]

#[path = "support/i18n_en.rs"]
mod i18n_en;

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn ui(f: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui").join(f);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// a top-level function of ui/main.js: from its head to the first line that is only `}`
fn func(src: &str, name: &str) -> String {
    let at = [format!("\nfunction {name}("), format!("\nasync function {name}(")].iter().find_map(|h| src.find(h.as_str()))
        .unwrap_or_else(|| panic!("{name} not in ui/main.js")) + 1;
    let end = src[at..].find("\n}\n").unwrap_or_else(|| panic!("{name} has no end")) + 2;
    src[at..at + end].to_string()
}

const DOM: &str = r#"
var LOG = [], RANGE = null, POINT = 2, BODY, ACTIVE;
function El() { this.className = ''; this.dataset = {}; this.style = {}; this.kids = []; this.up = null; this.on = {}; this.textContent = '';
  this.rect = { top: 0, left: 0, width: 600, height: 400 }; this.scrollTop = 0; this.clientWidth = 600; this.isConnected = true;
  this.classList = { add: function () {}, remove: function () {}, contains: function () { return false; } }; }
El.prototype = {
  get firstElementChild() { return this.kids[0] || null; },
  appendChild: function (c) { c.up = this; this.kids.push(c); return c; },
  contains: function (n) { for (; n; n = n.up) if (n === this) return true; return false; },
  closest: function () { return null; },
  getBoundingClientRect: function () { return this.rect; },
  addEventListener: function (t, f) { (this.on[t] = this.on[t] || []).push(f); },
  removeEventListener: function (t, f) { this.on[t] = (this.on[t] || []).filter(function (x) { return x !== f; }); },
  fire: function (t, e) { (this.on[t] || []).slice().forEach(function (f) { f(e || {}); }); },
  focus: function () { if (ACTIVE === this) return; var was = ACTIVE; ACTIVE = this; if (was) was.fire('blur'); },
  remove: function () { var had = this.contains(ACTIVE) ? ACTIVE : null, me = this;
    this.up.kids = this.up.kids.filter(function (x) { return x !== me; }); this.up = null;
    if (had) { ACTIVE = BODY; had.fire('blur'); } } };
function Rng() { this.startContainer = null; this.at = null; }
Rng.prototype = { selectNodeContents: function (el) { this.startContainer = el; this.at = [0, el.textContent.length]; },
  collapse: function (start) { this.at = start ? [this.at[0], this.at[0]] : [this.at[1], this.at[1]]; } };
var document = { createElement: function () { return new El(); }, createRange: function () { return new Rng(); },
  caretRangeFromPoint: function () { if (POINT == null) return null; var r = new Rng(); r.startContainer = titling.el; r.at = [POINT, POINT]; return r; } };
var window = { getSelection: function () { return { removeAllRanges: function () { RANGE = null; }, addRange: function (r) { RANGE = r; } }; } };
function getComputedStyle(el, pseudo) { return pseudo ? { marginBottom: '8px' } : { paddingTop: '0px', paddingLeft: '0px', paddingRight: '0px' }; }
BODY = new El(); ACTIVE = BODY;
function pane(note) {
  var g = { note: note, content: new El() };
  g.lp = g.content.appendChild(new El()); g.lp.dataset.title = titleOf(note);
  g.lp.appendChild(new El()).rect = { top: 48, left: 0, width: 600, height: 24 };   // row 0: the title band is y 0..40
  return g;
}
var titling = null, tpPerturb = '', noticeTxt = '', noticeSrc = '', notesCache = ['Alpha', 'Beta', 'Taken'];
var TITLE_ILLEGAL = /[\\/:*?"<>|]/, Ed = { sc: function (g) { return g.lp; } };
function titleOf(n) { return n.split('/').pop(); }
function curOf(g) { return g.note; }
function updateTitle() {}
function say(m, src) { noticeTxt = m || ''; noticeSrc = m ? src : ''; if (m) LOG.push('notice'); }
async function flushSave() {}
async function renameThenAsk(old, nn) { LOG.push(old + '>' + nn); }
var A = pane('Alpha'), B = pane('Beta'), A2 = pane('Alpha');
function ev(o) { return Object.assign({ button: 0, clientX: 30, clientY: 10, timeStamp: 1000, detail: 1, def: true, preventDefault: function () { this.def = false; } }, o || {}); }
function press(g, o) { var e = ev(o); titlePress(g, g.lp, e); }
function again(o) { var e = ev(o); titling.wrap.fire('mousedown', e); return e.def ? 'native' : 'handled'; }
function type(s) { titling.el.textContent = s; titling.el.fire('input'); }
function open() { return titling ? titling.name + (ACTIVE === titling.el ? ' focused ' : ' unfocused ') + (RANGE ? RANGE.at.join('-') : 'none') : 'closed'; }
"#;

fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() { panic!("{js}: threw {}", e.to_str()); }
    v
}

fn ctx() -> javascriptcore::Context {
    let src = ui("main.js");
    let c = javascriptcore::Context::new();
    c.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&c);
    ev(&c, DOM);
    for f in ["titleBox", "openTitleEdit", "titlePress", "onTitleRepress", "onTitleScroll", "closeTitleEdit", "onTitleKey",
              "onTitleBlur", "commitTitleEdit", "titleCheck", "onTitleInput"] {
        ev(&c, &func(&src, f));
    }
    c
}

/// each step runs in the same context: (script, value it must give, why)
fn steps(list: &[(&str, &str, &str)]) {
    let c = ctx();
    for (js, want, why) in list {
        assert_eq!(ev(&c, js), *want, "{why}: {js}");
    }
}

#[test]
fn one_press_opens_the_title_with_the_caret_at_the_click() {
    steps(&[
        ("press(A); open()", "Alpha focused 2-2", "one click is enough"),
        ("closeTitleEdit(); POINT = null; press(A, {clientX: 500}); open()", "Alpha focused 5-5", "a click past the text: the caret at its end"),
        ("closeTitleEdit(); LOG.join()", "", "nothing typed, nothing renamed"),
    ]);
}

#[test]
fn a_double_click_selects_the_whole_name() {
    steps(&[
        ("press(A); again({detail: 2, timeStamp: 1080})", "handled", "the browser must not take one word"),
        ("open()", "Alpha focused 0-5", "the whole name is selected"),
        ("again({detail: 3, timeStamp: 1160}); open()", "Alpha focused 0-5", "a third click keeps it"),
        ("closeTitleEdit(); press(A); again({detail: 1, timeStamp: 1080}); open()", "Alpha focused 0-5", "an engine that starts counting again"),
    ]);
}

#[test]
fn a_later_or_distant_single_press_is_the_browsers() {
    steps(&[
        ("press(A); again({timeStamp: 1900})", "native", "a slow second click places the caret"),
        ("again({timeStamp: 1910})", "native", "only the press that opened the title counts as a first one"),
        ("closeTitleEdit(); press(A); again({clientX: 90, timeStamp: 1080})", "native", "another place"),
        ("closeTitleEdit(); press(A); again({button: 2, detail: 2})", "native", "the right button"),
        ("open()", "Alpha focused 2-2", "nothing was selected"),
    ]);
}

#[test]
fn only_the_left_button_opens_the_title() {
    steps(&[
        ("press(A, {button: 1}); open()", "closed", "middle"),
        ("press(A, {button: 2}); open()", "closed", "right"),
    ]);
}

#[test]
fn a_press_on_another_panes_title_commits_the_open_one() {
    steps(&[
        ("press(A); type('Renamed'); press(B); open()", "Beta focused 2-2", "the other title opens"),
        ("LOG.join()", "Alpha>Renamed", "#159: leaving a title commits it, once"),
    ]);
    steps(&[
        ("press(A); type('Taken'); press(B); open()", "Beta focused 2-2", "a refused name does not hold the box"),
        ("LOG.join()", "notice", "and moves nothing"),
    ]);
}

#[test]
fn the_same_note_in_two_panes_never_opens_under_its_old_name() {
    let c = ctx();
    ev(&c, "press(A); type('Renamed'); press(A2)");
    assert_eq!((ev(&c, "open()"), ev(&c, "LOG.join()")), ("closed".into(), "Alpha>Renamed".into()));
    steps(&[("press(A); press(A2); open()", "Alpha focused 2-2", "nothing typed: the other pane's title just opens")]);
}

#[test]
fn the_note_column_sends_a_press_on_the_title_band_there() {
    let src = ui("main.js");
    let b = func(&src, "mkView");
    assert!(b.contains("if (titleHit(sc, e.clientX, e.clientY)) { e.preventDefault(); titlePress(g, sc, e); return; }"), "mkView: press on the band");
    assert!(!b.contains("\"dblclick\""), "mkView: no second road for a double click");
}
