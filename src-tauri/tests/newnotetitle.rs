// SPDX-License-Identifier: GPL-3.0-or-later
//! #623: a note the user just made opens its inline title with the whole name selected, and Tab goes from the title
//! into the body. Runs the REAL title editor (`openTitleEdit` / `onTitleKey` / `onTitleBlur` / `commitTitleEdit` /
//! `closeTitleEdit` / `titleCheck` / `titleBox`) and the REAL create roads (`cmdNewNote`, the folder menu's New note)
//! out of ui/main.js in JavaScriptCore (same engine as the webview, same pinned dev-dep as qsenter.rs) over a small
//! DOM: focus() blurs the element that had it, removing the focused element fires blur (WebKit does), and a Range is
//! the text it covers, so "selected" and "where the keyboard is" are read off the objects the code really touched.
//! `loadActive` is stubbed to its contract (the body has the caret when it returns). Negative: before #623 New note
//! ends with the body focused and no title open, and Tab in the title is left to the browser.
#![cfg(target_os = "linux")]

#[path = "support/i18n_en.rs"]
mod i18n_en;

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn ui(f: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui").join(f);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// Source from the first of `heads` to the brace that closes it, skipping strings and comments.
fn block(src: &str, name: &str, heads: &[String]) -> String {
    let start = heads.iter().filter_map(|h| src.find(h.as_str())).min().unwrap_or_else(|| panic!("{name} not in ui/")) + 1;
    let b = src.as_bytes();
    let (mut i, mut depth, mut q, mut seen) = (start, 0i32, 0u8, false);
    while i < b.len() {
        let c = b[i];
        if q != 0 {
            if c == b'\\' { i += 2; continue; }
            if c == q { q = 0; }
        } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' { i += 1; }
            continue;
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') { i += 1; }
            i += 2;
            continue;
        } else if c == b'"' || c == b'\'' || c == b'`' {
            q = c;
        } else if c == b'{' {
            depth += 1; seen = true;
        } else if c == b'}' {
            depth -= 1;
            if seen && depth == 0 { return src[start..=i].to_string(); }
        }
        i += 1;
    }
    panic!("unbalanced {name}");
}
/// `function NAME(` / `async function NAME(` at `indent` (main.js: top level; templates.js: two spaces, in its closure)
fn func(src: &str, indent: &str, name: &str) -> String {
    block(src, name, &[format!("\n{indent}function {name}("), format!("\n{indent}async function {name}(")])
}
/// a method of the Ed object in ui/editor.js, by the start of its head
fn method(head: &str) -> String {
    block(&ui("editor.js"), head, &[format!("\n  {head}")])
}
/// the one-line `const NAME = ...` / `let NAME = ...` of ui/main.js, as a `var` the test can read
fn line(src: &str, name: &str) -> String {
    let l = src.lines().find(|l| l.starts_with(&format!("const {name} = ")) || l.starts_with(&format!("let {name} = ")))
        .unwrap_or_else(|| panic!("{name} not in ui/main.js"));
    l.replacen("const ", "var ", 1).replacen("let ", "var ", 1)
}

const DOM: &str = r#"
var LOG = [], BODY, ACTIVE, RANGE = null;
function El(cls) { this.className = cls || ''; this.dataset = {}; this.style = {}; this.kids = []; this.up = null; this.on = {};
  this.textContent = ''; this.rect = { top: 0, left: 0, width: 600, height: 400 }; this.scrollTop = 0; this.clientWidth = 600;
  var me = this;
  this.classList = { contains: function (c) { return me.className.split(' ').indexOf(c) >= 0; },
    add: function (c) { if (!this.contains(c)) me.className = (me.className + ' ' + c).trim(); },
    remove: function (c) { me.className = me.className.split(' ').filter(function (x) { return x !== c; }).join(' '); } }; }
El.prototype = {
  get isConnected() { var n = this; while (n.up) n = n.up; return n === BODY; },
  get firstElementChild() { return this.kids[0] || null; },
  appendChild: function (c) { c.up = this; this.kids.push(c); return c; },
  contains: function (n) { for (; n; n = n.up) if (n === this) return true; return false; },
  closest: function () { return null; },
  matches: function (s) { return s.split(', ').indexOf(this.tag || 'div') >= 0; },
  getClientRects: function () { return [this.rect]; },
  getBoundingClientRect: function () { return this.rect; },
  addEventListener: function (t, f) { (this.on[t] = this.on[t] || []).push(f); },
  removeEventListener: function (t, f) { this.on[t] = (this.on[t] || []).filter(function (x) { return x !== f; }); },
  fire: function (t, e) { (this.on[t] || []).slice().forEach(function (f) { f(e || {}); }); return e; },
  focus: function () { if (ACTIVE === this) return; var was = ACTIVE; ACTIVE = this; if (was) was.fire('blur'); },
  remove: function () { var had = ACTIVE && this.contains(ACTIVE) ? ACTIVE : null, me = this;
    if (this.up) this.up.kids = this.up.kids.filter(function (x) { return x !== me; }); this.up = null;
    if (had) { ACTIVE = BODY; had.fire('blur'); } } };
function Rng() { this.startContainer = null; this.at = null; }
Rng.prototype = { selectNodeContents: function (el) { this.startContainer = el; this.at = [0, el.textContent.length]; },
  collapse: function (start) { this.at = start ? [this.at[0], this.at[0]] : [this.at[1], this.at[1]]; } };
var POINT = null;   // where caretRangeFromPoint lands inside the open title (null = outside it)
var document = { createElement: function () { return new El(); }, createRange: function () { return new Rng(); },
  caretRangeFromPoint: function () { if (POINT == null) return null; var r = new Rng(); r.startContainer = titling.el; r.at = [POINT, POINT]; return r; },
  get activeElement() { return ACTIVE; }, get body() { return BODY; } };
var window = { getSelection: function () { return { removeAllRanges: function () { RANGE = null; }, addRange: function (r) { RANGE = r; } }; } };
// the ::before that draws the title: 40px of ink + 8px margin above row 0, or nothing when CSS hides it (HIDDEN)
var HIDDEN = false;
function getComputedStyle(el, pseudo) { return pseudo ? { marginBottom: '8px', height: 'auto', lineHeight: 'normal' } : { paddingTop: '0px', paddingLeft: '0px', paddingRight: '0px' }; }
function setTimeout() {} function clearTimeout() {}
var Cur = { get active() { return ACTIVE; }, get body() { return BODY; }, sel: function () { return window.getSelection(); } };   // #763: ui/curdoc.js, one window
BODY = new El(); ACTIVE = BODY;
"#;

const APP: &str = r#"
function mkGroup() {
  var g = { tabs: [], active: -1, content: new El('content'), cm: { state: { edits: 0 } } };
  BODY.appendChild(g.content);
  g.lp = g.content.appendChild(new El('lp'));            // Ed.sc(g) here: the scroller = the note column
  var row = g.lp.appendChild(new El('cm-line')); row.rect = { get top() { return HIDDEN ? 0 : 48; }, left: 0, width: 600, height: 24 };
  return g;
}
var G = mkGroup(), H = mkGroup(), state = { focused: G }, notesCache = ['Taken', 'sub/Taken'], tpPerturb = '', noticeTxt = '', noticeSrc = '', CREATED = [], CLASH = [], LOADING = null;
var Ed = { sc: function (g) { return g.lp; }, cm: function (g) { return g.cm; } }, CMc = { undoDepth: function (s) { return s.edits; } };
function groups() { return [G, H]; }
function updateTitle() {}
function say(m, src) { noticeTxt = m || ''; noticeSrc = m ? (src || '') : ''; LOG.push('say:' + noticeTxt.slice(0, 9)); }
function mkTab(n) { return { name: n }; }
async function flushSave(g) { LOG.push('flush'); }
async function refreshTree() {}
async function tplCreated(n) {}
async function createNote(n) { if (CLASH.indexOf(n) >= 0) return 'exists'; CREATED.push(n); notesCache.push(n); return 'ok'; }
async function renameThenAsk(old, nn) { LOG.push('rename:' + old + '>' + nn); return true; }
async function loadActive(g) { g.lp.dataset.title = titleOf(curOf(g)); g.lp.focus(); if (LOADING) { var f = LOADING; LOADING = null; await f(g); } }
var DONE = '';
function run(p) { DONE = ''; p.then(function () { DONE = 'ok'; }, function (e) { DONE = 'ERR ' + e; }); }
function where() { return titling && ACTIVE === titling.el ? 'title' : ACTIVE === G.lp ? 'body' : ACTIVE === BODY ? 'page' : 'other'; }
function picked() { return RANGE && titling && RANGE.startContainer === titling.el ? titling.el.textContent.slice(RANGE.at[0], RANGE.at[1]) : '-'; }
function key(k, o) { var e = Object.assign({ key: k, keyCode: 0, shiftKey: false, ctrlKey: false, altKey: false, metaKey: false, isComposing: false, def: true, up: true,
  preventDefault: function () { this.def = false; }, stopPropagation: function () { this.up = false; } }, o || {}); titling.el.fire('keydown', e); return (e.def ? 'native' : 'handled') + (e.up ? '+bubbles' : ''); }
function type(s) { titling.el.textContent = s; titling.el.fire('input'); }
function open(n) { G.tabs.push(mkTab(n)); G.active = G.tabs.length - 1; G.lp.dataset.title = titleOf(n); return openTitleEdit(G, G.lp); }
"#;

fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() { panic!("{js}: threw {}", e.to_str()); }
    v
}

fn ctx() -> javascriptcore::Context {
    let src = ui("main.js");
    let c = javascriptcore::Context::new();
    i18n_en::load(&c);
    ev(&c, DOM);
    ev(&c, "var OS_MAC = false, SHIFT_BASE = {}, keymap = {}, ulPending = null, delPending = null");
    for l in ["titling", "titleEditing", "titleOf", "curOf", "fg", "TITLE_ILLEGAL", "TITLE_APP", "modKey"] {
        ev(&c, &line(&src, l));
    }
    ev(&c, APP);
    for f in ["titleBox", "openTitleEdit", "onTitleScroll", "closeTitleEdit", "onTitleKey", "titleChord", "titleLeave", "chordOf", "onTitleBlur", "commitTitleEdit", "titleCheck",
              "onTitleInput", "typingElsewhere", "openNewNoteTitle", "newFileId", "cmdNewNote", "folderMenuFull"] {
        ev(&c, &func(&src, "", f));
    }
    ev(&c, &format!("Object.assign(Ed, {{ {} }})", method("edited(g)")));
    c
}

/// Ctrl+N (cmdNewNote) to the end; returns the name it created
fn new_note(c: &javascriptcore::Context) -> String {
    ev(c, "run(cmdNewNote())");
    assert_eq!(ev(c, "DONE"), "ok", "cmdNewNote did not settle");
    ev(c, "CREATED[CREATED.length - 1]")
}

#[test]
fn a_new_note_opens_its_title_with_the_whole_name_selected() {
    let c = ctx();
    let n = new_note(&c);
    assert!(n.starts_with("Untitled-"), "the name rule is unchanged: {n}");
    assert_eq!(ev(&c, "where()"), "title", "the keyboard is in the title, not in the body");
    assert_eq!(ev(&c, "picked()"), n, "all of the shown name is selected: typing replaces it");
}

#[test]
fn a_new_note_from_the_folder_menu_does_the_same() {
    let c = ctx();
    ev(&c, r#"var ROW = {}; var CANVAS = null, PMENU = null, bmTree = [];
              function basesOn() { return false; } function BS_OFF() { return ''; } function tplOn() { return false; }
              folderMenuFull((l, fn) => { ROW[l] = fn; }, () => {}, 'sub'); CLASH = ['sub/Untitled']; run(ROW['New note']())"#);
    assert_eq!((ev(&c, "DONE"), ev(&c, "CREATED.join()")), ("ok".into(), "sub/Untitled 1".into()));
    assert_eq!((ev(&c, "where()"), ev(&c, "picked()")), ("title".into(), "Untitled 1".into()), "the file name without its folder");
}

#[test]
fn a_click_in_the_title_still_puts_a_caret_there() {
    let c = ctx();
    ev(&c, "open('Alpha'); closeTitleEdit(); POINT = 2; openTitleEdit(G, G.lp, 30, 10)");
    assert_eq!(ev(&c, "RANGE.at.join()"), "2,2", "#142: the caret is at the click, nothing selected");
    ev(&c, "closeTitleEdit(); POINT = null; openTitleEdit(G, G.lp, 900, 10)");
    assert_eq!(ev(&c, "RANGE.at.join()"), "5,5", "a click past the text: the caret at its end");
}

#[test]
fn tab_renames_once_and_goes_to_the_body() {
    let c = ctx();
    ev(&c, "open('sub/Old'); type('칸트 인식론')");
    assert_eq!(ev(&c, "key('Tab')"), "handled", "no tab character, no focus walk to the next button");
    assert_eq!(ev(&c, "LOG.join('|')"), "flush|rename:sub/Old>sub/칸트 인식론", "one rename, after the body's bytes: the blur that closing fires is no second one");
    assert_eq!((ev(&c, "where()"), ev(&c, "titleEditing()")), ("body".into(), "false".into()));
}

#[test]
fn tab_on_an_unchanged_or_empty_title_goes_to_the_body_without_a_rename() {
    let c = ctx();
    assert_eq!(ev(&c, "open('Old'); key('Tab')"), "handled");
    assert_eq!((ev(&c, "where()"), ev(&c, "LOG.join('|')")), ("body".into(), "".into()), "unchanged");
    ev(&c, "openTitleEdit(G, G.lp); type('  '); key('Tab')");
    assert_eq!((ev(&c, "where()"), ev(&c, "LOG.join('|')")), ("body".into(), "".into()), "R34.14: empty = revert");
}

#[test]
fn tab_on_a_refused_name_keeps_the_title_open_like_enter() {
    for k in ["Tab", "Enter"] {
        for (name, why) in [("Taken", "say:There's a"), ("a/b", "say:File name")] {
            let c = ctx();
            assert_eq!(ev(&c, &format!("open('Old'); type('{name}'); key('{k}')")), "handled", "{k} {name}");
            assert_eq!((ev(&c, "where()"), ev(&c, "LOG.join('|')")), ("title".into(), why.into()), "{k} {name}: notice, nothing moved");
        }
    }
}

#[test]
fn enter_escape_blur_and_shift_tab_are_unchanged() {
    // behaviour #623 keeps: green on the code before it as well, once openNewNoteTitle and Ed.edited are stubbed there
    let c = ctx();
    assert_eq!(ev(&c, "open('Old'); type('By Enter'); key('Enter')"), "handled");
    assert_eq!((ev(&c, "where()"), ev(&c, "LOG.join('|')")), ("body".into(), "flush|rename:Old>By Enter".into()));
    ev(&c, "LOG = []; openTitleEdit(G, G.lp); type('Dropped')");
    assert_eq!(ev(&c, "key('Escape')"), "handled");
    assert_eq!((ev(&c, "where()"), ev(&c, "LOG.join('|')")), ("body".into(), "".into()), "Escape reverts");
    ev(&c, "openTitleEdit(G, G.lp); type('By blur'); H.lp.focus()");
    assert_eq!(ev(&c, "LOG.join('|')"), "flush|rename:Old>By blur", "#159: leaving the title commits, once");
    // X11 spells shift+Tab "Unidentified" / keyCode 9; the browser's own walk backwards stays what it was, as do the
    // chords and a Tab the IME is still composing with
    ev(&c, "openTitleEdit(G, G.lp); LOG = []");
    for e in ["key('Unidentified', {keyCode: 9, shiftKey: true})", "key('Tab', {keyCode: 9, shiftKey: true})",
              "key('Tab', {ctrlKey: true})", "key('Tab', {altKey: true})", "key('Tab', {isComposing: true})", "key('a')"] {
        assert_eq!((ev(&c, e), ev(&c, "where()")), ("native".into(), "title".into()), "{e}");
    }
}

#[test]
fn an_app_shortcut_keeps_the_typed_name_and_then_runs() {
    let c = ctx();
    ev(&c, r#"for (const [ch, id] of [['ctrl+w', 'workspace:close'], ['ctrl+n', 'file-explorer:new-file'], ['ctrl+p', 'command-palette:open'],
                ['ctrl+o', 'switcher:open'], ['ctrl+s', 'editor:save-file'], ['ctrl+tab', 'workspace:next-tab'], ['ctrl+b', 'editor:toggle-bold'],
                ['f1', 'app:open-help'], ['f2', 'workspace:edit-file-title'], ['a', 'user:plain'], ['shift+a', 'user:shift']])
                keymap[ch] = { id, run: () => LOG.push('run:' + ch) };"#);
    for (k, ch) in [("w", "ctrl+w"), ("n", "ctrl+n"), ("p", "ctrl+p"), ("o", "ctrl+o"), ("s", "ctrl+s"), ("Tab", "ctrl+tab")] {
        ev(&c, "LOG = []; G.tabs = []; open('Old'); type('Named')");
        assert_eq!(ev(&c, &format!("key('{k}', {{ctrlKey: true}})")), "handled", "{ch}");
        assert_eq!(ev(&c, "LOG.join('|')"), format!("flush|rename:Old>Named|run:{ch}"), "{ch}: one rename, and the command only after it");
        assert_eq!(ev(&c, "titleEditing()"), "false", "{ch}");
    }
    ev(&c, "LOG = []; open('Old'); key('w', {ctrlKey: true})");
    assert_eq!(ev(&c, "LOG.join('|')"), "run:ctrl+w", "nothing typed: no rename");
    ev(&c, "LOG = []; open('Old'); key('F1')");
    assert_eq!(ev(&c, "LOG.join('|')"), "run:f1", "a function key is no text");
    // a refused name goes the way of a click elsewhere: notice, old name, and the command still runs
    ev(&c, "LOG = []; open('Old'); type('Taken'); key('w', {ctrlKey: true})");
    assert_eq!((ev(&c, "LOG.join('|')"), ev(&c, "titleEditing()")), ("say:There's a|run:ctrl+w".into(), "false".into()));
    // the command waits for the move to END, not only to start
    ev(&c, "var MOVED = null, plain = renameThenAsk; renameThenAsk = (o, n) => new Promise(r => { MOVED = r; }); LOG = []; open('Old'); type('Slow')");
    assert_eq!(ev(&c, "LOG.join('|')"), "say:", "the next valid name takes the refused name's notice down");
    ev(&c, "LOG = []; key('w', {ctrlKey: true})");
    assert_eq!(ev(&c, "LOG.join('|')"), "flush");
    ev(&c, "MOVED(true)");
    assert_eq!(ev(&c, "LOG.join('|')"), "flush|run:ctrl+w");
    // R34.6: the rename asked "Update links?" -> the prompt owns the keyboard, nothing opens above it
    ev(&c, "renameThenAsk = async () => { ulPending = {}; }; LOG = []; open('Old'); type('Asked'); key('p', {ctrlKey: true})");
    assert_eq!(ev(&c, "LOG.join('|')"), "flush");
}

#[test]
fn keys_that_are_no_app_shortcut_stay_with_the_title() {
    let c = ctx();
    ev(&c, r#"for (const [ch, id] of [['ctrl+w', 'workspace:close'], ['ctrl+b', 'editor:toggle-bold'], ['f2', 'workspace:edit-file-title'], ['a', 'user:plain'], ['shift+a', 'user:shift']])
                keymap[ch] = { id, run: () => LOG.push('run:' + ch) }; open('Old'); type('Named')"#);
    for e in ["key('a')", "key('A', {shiftKey: true})", "key('b', {ctrlKey: true})", "key('F2')", "key('a', {ctrlKey: true})", "key('c', {ctrlKey: true})",
              "key('v', {ctrlKey: true})", "key('z', {ctrlKey: true})", "key('w', {ctrlKey: true, isComposing: true})"] {
        assert_eq!((ev(&c, e), ev(&c, "where()"), ev(&c, "LOG.join('|')")), ("native".into(), "title".into(), "".into()), "{e}");
    }
}

#[test]
fn the_title_takes_the_keyboard_only_if_the_user_is_still_on_the_new_note() {
    for (why, during, at) in [
        ("another tab was picked", "g.tabs.push(mkTab('Alpha')); g.active = g.tabs.length - 1", "body"),
        ("another pane was picked", "state.focused = H; H.lp.focus()", "other"),
        ("the quick switcher is open", "var i = BODY.appendChild(new El()); i.tag = 'input'; i.focus()", "other"),
        ("the find bar is open over the new note", "var i = g.content.appendChild(new El()); i.tag = 'input'; i.focus()", "other"),
        ("the body was already typed into, saved or not", "g.cm.state.edits = 1", "body"),
        ("the inline title is hidden by CSS", "HIDDEN = true", "body"),
    ] {
        let c = ctx();
        ev(&c, &format!("LOADING = async g => {{ {during}; }}"));
        new_note(&c);
        assert_eq!((ev(&c, "titleEditing()"), ev(&c, "where()")), ("false".into(), at.into()), "{why}: focus stays where it is");
    }
}

#[test]
fn a_note_created_to_the_right_takes_the_keyboard_from_the_pane_it_was_called_in() {
    // Ctrl+Shift+N: the new pane is the focused one, the old pane's editor (or a field beside it, a canvas card) still
    // has the DOM focus
    for field in ["H.lp", "H.content.appendChild(new El())"] {
        let c = ctx();
        ev(&c, &format!(r#"var F = {field}; F.tag = "[contenteditable='true']"; F.focus(); loadActive = async g => {{ g.lp.dataset.title = titleOf(curOf(g)); }}"#));
        assert_eq!(ev(&c, "typingElsewhere(G)"), "true", "the case under test: a text field outside the new pane has the focus");
        let n = new_note(&c);
        assert_eq!((ev(&c, "where()"), ev(&c, "picked()")), ("title".into(), n), "{field}");
    }
}

#[test]
fn opening_restoring_or_switching_to_a_note_never_opens_the_title() {
    // the create roads ask for the title; the loaders every other road goes through do not
    let src = ui("main.js");
    for f in ["loadActive", "switchTab", "openInTab", "openNewTab", "rowOpen", "navigate"] {
        let b = func(&src, "", f);
        assert!(!b.contains("openNewNoteTitle(") && !b.contains("openTitleEdit("), "{f} must leave the title alone");
    }
    for (road, b) in [("cmdNewNote", func(&src, "", "cmdNewNote")), ("folderMenuFull", func(&src, "", "folderMenuFull")),
                      ("createFromTemplate", func(&ui("templates.js"), "  ", "createFromTemplate"))] {
        assert_eq!(b.matches("openNewNoteTitle(g, name)").count(), 1, "{road} opens the new note's title");
    }
}

#[test]
fn a_template_caret_does_not_take_the_keyboard_from_the_open_title() {
    // the Templates trigger places tp.file.cursor's caret from a timer, after New note opened the title
    let c = ctx();
    let tpl = ui("templates.js");
    ev(&c, &format!("Object.assign(Ed, {{ {}, {} }})", method("place(g,"), method("placeOffset(g,")));
    ev(&c, r#"var CARET = [], st = {}, pendingCursor = null; function ut() {}
              var cm = { get hasFocus() { return ACTIVE === G.lp; }, focus: () => G.lp.focus(), dispatch: t => CARET.push(t.selection.anchor), state: { doc: { length: 9 } } };
              Object.assign(Ed, { cm: () => cm, text: () => 'from tmpl', off: (g, l, c) => c, lc: (g, o) => ({ l: 0, c: o }), mark() {}, focusPos: () => ({ l: 0 }) }); G.view = { cm };"#);
    ev(&c, &func(&tpl, "  ", "setSels"));
    ev(&c, &func(&tpl, "  ", "noteShown"));
    let show = "pendingCursor = { name: curOf(G), sel: [5], text: 'from tmpl', t: Date.now() }; noteShown()";
    ev(&c, "open('Old')");
    ev(&c, show);
    assert_eq!((ev(&c, "where()"), ev(&c, "CARET.join()")), ("title".into(), "5".into()), "the caret is set, the title keeps the keyboard");
    ev(&c, "type('Named'); key('Tab')");
    assert_eq!((ev(&c, "where()"), ev(&c, "CARET.join()")), ("body".into(), "5".into()), "Tab lands in the body, at the template's caret");
    ev(&c, "ACTIVE = BODY");
    ev(&c, show);
    assert_eq!(ev(&c, "where()"), "body", "no title open: the caret takes the keyboard, as before");
}
