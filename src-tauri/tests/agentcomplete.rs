// SPDX-License-Identifier: GPL-3.0-or-later
//! #714, #723: ui/agentcomplete.js, the [[ and / lists of the Agent's prompt box, run in JavaScriptCore (webkit2gtk's own
//! engine, as tests/qsenter.rs) over a stand-in text box and the lists the backend would return.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

const STUBS: &str = r##"
var window = this, setTimeout = function (f) { f(); };
function Event(t) { this.type = t; }
var LISTS = { agentchat_prompts: [{ name: 'summarize', hint: 'Summarize the note' }, { name: 'sum', hint: '' }, { name: 'tidy', hint: '' }], list_notes: ['Plan', 'work/Agent notes', 'work/Plan', 'zz/bad]]name'], qs_files: ['img/plan.png', 'Tasks.base', 'a\nb.txt', 'c\\d.txt'] };
window.__TAURI__ = { core: { invoke: function (c) { return Promise.resolve(LISTS[c]); } } };
var qsCanvasList = function () { return Promise.resolve(['Agent Canvas.canvas']); };
var mruList = [], state = null;
var NODES = [];
function node(tag) {
  var n = { tag: tag, id: '', className: '', dataset: {}, attrs: {}, children: [], on: {}, textContent: '', isConnected: true,
    setAttribute: function (k, v) { n.attrs[k] = v; }, removeAttribute: function (k) { delete n.attrs[k]; },
    appendChild: function (c) { n.children.push(c); c.parent = n; }, append: function () { for (var i = 0; i < arguments.length; i++) n.appendChild(arguments[i]); },
    remove: function () { n.parent.children = n.parent.children.filter(function (c) { return c !== n; }); },
    addEventListener: function (t, f) { (n.on[t] = n.on[t] || []).push(f); }, dispatchEvent: function (e) { (n.on[e.type] || []).forEach(function (f) { f(e); }); },
    scrollIntoView: function () {}, classList: { add: function (k) { n.className += ' ' + k; } } };
  return n;
}
var document = { activeElement: null, createElement: node, execCommand: function () { return false; },
  querySelectorAll: function () { return FOOT ? FOOT.children.filter(function (c) { return c.className.indexOf('agc-ac') === 0; }) : []; } };
var FOOT = null, TA = null;
function box(session, text) {
  FOOT = node('div'); TA = node('textarea'); TA.value = text || ''; TA.selectionStart = TA.selectionEnd = TA.value.length;
  TA.focus = function () { document.activeElement = TA; };
  TA.setSelectionRange = function (a, b) { TA.selectionStart = a; TA.selectionEnd = b; };
  TA.setRangeText = function (t, a, b) { TA.value = TA.value.slice(0, a) + t + TA.value.slice(b); TA.selectionStart = TA.selectionEnd = a + t.length; };
  __osAgentComplete.bind(TA, FOOT, session); TA.focus(); __osAgentComplete.sync();
}
function type(text, caret) { TA.value = text; TA.selectionStart = TA.selectionEnd = caret == null ? text.length : caret; TA.dispatchEvent(new Event('input')); }
function rows() { var b = document.querySelectorAll()[0]; return b ? b.children.map(function (r) { return (r.attrs['aria-selected'] === 'true' ? '*' : '') + r.dataset.path; }).join('|') : '-'; }
function press(k, more) { var e = { key: k, stopped: false, preventDefault: function () { e.stopped = true; }, stopPropagation: function () {} }; for (var m in more || {}) e[m] = more[m]; return __osAgentComplete.key(e) + '/' + e.stopped; }
"##;

/// the script on an empty box, nothing loaded yet
fn fresh() -> javascriptcore::Context {
    let src = std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui/agentcomplete.js")).unwrap();
    let c = javascriptcore::Context::new();
    ev(&c, STUBS);
    ev(&c, &src);
    ev(&c, "box('s1')");
    c
}

fn ctx() -> javascriptcore::Context {
    let c = fresh();
    ev(&c, "type('[['); type('')");   // the first list also loads the files (a promise: there from the next ev on)
    c
}

fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() {
        panic!("{}: threw {}", js.chars().take(120).collect::<String>(), e.to_str());
    }
    v
}

#[test]
fn a_pick_writes_the_exact_vault_path() {
    let c = ctx();
    ev(&c, "type('edit [[agent c')");
    assert_eq!(ev(&c, "rows()"), "*Agent Canvas.canvas");
    assert_eq!(ev(&c, "press('Enter')"), "true/true", "Enter picks, the message is not sent");
    assert_eq!(ev(&c, "TA.value"), "edit [[Agent Canvas.canvas]]");
    assert_eq!(ev(&c, "rows()"), "-", "closed after the pick");
    assert_eq!(ev(&c, "press('Enter')"), "false/false", "the next Enter is the box's own: it sends");
    ev(&c, "type('[[agent n')");
    ev(&c, "press('Tab')");
    assert_eq!(ev(&c, "TA.value"), "[[work/Agent notes.md]]", "folder and extension, no guessing by name");
}

#[test]
fn the_list_ranks_names_first_and_recent_files_before_equal_ones() {
    let c = ctx();
    ev(&c, "type('[[plan')");
    assert_eq!(ev(&c, "rows()"), "*Plan.md|img/plan.png|work/Plan.md");
    ev(&c, "mruList = ['work/Plan']; type('[[pla')");
    assert!(ev(&c, "rows()").starts_with("*work/Plan.md|"), "{}", ev(&c, "rows()"));
    ev(&c, "type('[[')");
    assert!(ev(&c, "rows()").starts_with("*work/Plan.md|"), "an empty query starts with the recent files");
    ev(&c, "type('[[nothing like this')");
    assert_eq!((ev(&c, "rows()"), ev(&c, "press('Enter')")), ("-".into(), "false/false".into()), "no match: no list, Enter sends");
}

#[test]
fn a_name_that_cannot_stand_in_a_link_is_not_offered() {
    let c = ctx();
    for q in ["bad", "txt"] {
        ev(&c, &format!("type('[[{q}')"));
        assert_eq!(ev(&c, "rows()"), "-", "{q}");
    }
}

#[test]
fn arrows_wrap_and_escape_keeps_the_text_and_stays_closed() {
    let c = ctx();
    ev(&c, "type('[[plan'); press('ArrowUp')");
    assert_eq!(ev(&c, "rows()"), "Plan.md|img/plan.png|*work/Plan.md");
    ev(&c, "press('ArrowDown')");
    assert!(ev(&c, "rows()").starts_with("*Plan.md"));
    assert_eq!(ev(&c, "press('Enter', {shiftKey: true})"), "false/false", "Shift+Enter is a new line");
    assert_eq!(ev(&c, "press('Enter', {isComposing: true})"), "false/false", "an input method's Enter is its own");
    assert_eq!(ev(&c, "press('Escape')"), "true/true");
    ev(&c, "type('[[plans')");
    assert_eq!((ev(&c, "rows()"), ev(&c, "TA.value")), ("-".into(), "[[plans".into()));
    ev(&c, "type('[[plans and [[pl')");
    assert_ne!(ev(&c, "rows()"), "-", "the next [[ opens it again");
}

#[test]
fn a_link_is_replaced_whole_and_a_finished_one_opens_nothing() {
    let c = ctx();
    ev(&c, "type('see [[agent c]] now', 13); press('Enter')");
    assert_eq!(ev(&c, "TA.value"), "see [[Agent Canvas.canvas]] now");
    ev(&c, "type('[[agent c and [[Plan.md]]', 9); press('Enter')");
    assert_eq!(ev(&c, "TA.value"), "[[Agent Canvas.canvas]] and [[Plan.md]]", "the next link stays");
    ev(&c, "type('[[Plan.md]] x')");
    assert_eq!(ev(&c, "rows()"), "-");
    ev(&c, "type('[[pl\\nan')");
    assert_eq!(ev(&c, "rows()"), "-", "a link does not cross a line");
}

#[test]
fn the_list_survives_a_repaint_of_the_same_session_only() {
    let c = ctx();
    ev(&c, "type('[[plan'); press('ArrowDown'); box('s1', '[[plan')");
    assert_eq!(ev(&c, "rows()"), "Plan.md|*img/plan.png|work/Plan.md", "a run event repaints: same rows, same mark");
    ev(&c, "box('s2', '[[plan')");
    assert_eq!(ev(&c, "rows()"), "-", "another session's draft opens nothing by itself");
}

#[test]
fn a_slash_as_the_first_word_lists_the_saved_prompts() {
    let c = ctx();
    ev(&c, "type('/')");
    assert_eq!(ev(&c, "rows()"), "*sum|tidy|summarize");
    assert_eq!(ev(&c, "var n = document.querySelectorAll()[0].children[0].children[1]; n.textContent + n.dir"), "/sumauto", "the slash stays before the name in a right-to-left UI");
    ev(&c, "type('/summ')");
    assert_eq!(ev(&c, "rows()"), "*summarize");
    assert_eq!(ev(&c, "press('Enter')"), "true/true", "a part of a name is completed, not sent");
    assert_eq!((ev(&c, "TA.value"), ev(&c, "rows()")), ("/summarize ".into(), "-".into()));
    ev(&c, "type('/summarize')");
    assert_eq!(ev(&c, "press('Enter')"), "false/false", "a full name is sent by Enter");
    ev(&c, "type('/Summarize')");
    assert_eq!(ev(&c, "press('Enter')"), "false/false", "in any case, as prompts.rs finds it");
    ev(&c, "type('/su the plan', 3); press('Tab')");
    assert_eq!(ev(&c, "TA.value"), "/sum the plan", "the rest stays, no second space");
    for t in ["see /su", "/etc/ho", "a\\n/su", "/su x"] {
        ev(&c, &format!("type('{t}')"));
        assert_eq!(ev(&c, "rows()"), "-", "{t}");
    }
    ev(&c, "type('/sum [[agent c')");
    assert_eq!(ev(&c, "rows()"), "*Agent Canvas.canvas", "a mention after the command");
}

#[test]
fn names_that_differ_only_in_case_send_the_marked_one() {
    let c = ctx();
    ev(&c, "LISTS.agentchat_prompts = [{ name: 'Sum', hint: '' }, { name: 'sum', hint: '' }]; type('/sum')");
    assert_eq!(ev(&c, "rows()"), "*Sum|sum");
    assert_eq!((ev(&c, "press('Enter')"), ev(&c, "TA.value")), ("true/true".into(), "/Sum ".into()), "the marked row, not the other one");
}

#[test]
fn without_saved_prompts_a_slash_says_where_they_live() {
    let c = ctx();
    ev(&c, "LISTS.agentchat_prompts = []; type('/')");
    assert!(ev(&c, "document.querySelectorAll()[0].textContent").contains("agent/prompts"));
    assert_eq!(ev(&c, "press('Enter')"), "false/false");
    ev(&c, "type('/x')");
    assert_eq!(ev(&c, "rows()"), "-");
    ev(&c, "type('/')");
    assert_eq!(ev(&c, "press('Escape')"), "true/true", "Escape closes the hint");
    ev(&c, "type('/')");
    assert_eq!(ev(&c, "document.querySelectorAll().length"), "0", "and it stays closed");
}

#[test]
fn escape_before_the_files_are_loaded_keeps_the_list_closed() {
    let c = fresh();
    assert_eq!(ev(&c, "type('[['); press('Escape')"), "false/false", "no list on screen: the key is not taken");
    assert_eq!(ev(&c, "rows()"), "-", "the files are there now, the list stays closed");
    ev(&c, "type('[[pl')");
    assert_eq!(ev(&c, "rows()"), "-");
    ev(&c, "type('[[pl and [[pl')");
    assert_ne!(ev(&c, "rows()"), "-", "the next [[ opens it");
}
