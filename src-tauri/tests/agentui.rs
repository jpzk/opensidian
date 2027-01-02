// SPDX-License-Identifier: GPL-3.0-or-later
//! #718, #719: ui/agentui.js, the page's side of workspace_state and ui_show, run in JavaScriptCore
//! (webkit2gtk's own engine, as tests/editsync.rs) over stand-ins of main.js' pane model.
#![cfg(target_os = "linux")]

#[path = "support/i18n_en.rs"]
mod i18n_en;

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use serde_json::{json, Value};
use std::path::PathBuf;

const STUBS: &str = r##"
var window = this, console = { error: function () {} };
var listeners = {}, sent = [];
window.__TAURI__ = {
  event: { listen: function (n, f) { listeners[n] = f; return Promise.resolve(); } },
  core: { invoke: function (c, a) { sent.push([c, a]); return Promise.resolve(true); } },
};
var PLG = null;
function doc(text) {
  return { sliceString: function (a, b) { return text.slice(a, b); },
           lineAt: function (p) { return { number: text.slice(0, p).split("\n").length }; } };
}
function group(tabs, active, text, from, to) {
  return { tabs: tabs, active: active, dirty: false,
           cm: text == null ? null : { state: { doc: doc(text), selection: { main: { from: from, to: to, empty: from === to } } } } };
}
var state = null;
var groups = function () { return state ? state.all : []; }, fg = function () { return state.focused; };
var Ed = { cm: function (g) { return g.cm; } };
var bufDirty = function (g) { return g.dirty; };
var pvNoteName = function (t) { return t.note || null; }, fileTabPath = function (t) { return t.file || null; };
var keys = [], document = { addEventListener: function (n, f) { if (n === "keydown") keys.push(f); } };
var mkTab = function (n) { return { name: n, mode: "livepreview" }; };
var focusGroup = function (g) { state.focused = g; };
var switchTab = function (g, i) { g.active = i; return Promise.resolve(); };
var opens = true, splitOk = function () { return true; };
// main.js rowOpen: the note replaces the focused pane's active tab
var rowOpen = function (n) { if (opens) { var g = fg(); g.tabs[Math.max(0, g.active)] = mkTab(n); g.active = Math.max(0, g.active); } return Promise.resolve(); };
var splitWith = function (g, dir, t) { var n = group([t], 0, "", 0, 0); state.all.push(n); state.focused = n; return Promise.resolve(); };
var marks = [], scSet = function (g, l) { marks.push(l[0]); };
Ed.revealPos = function (cm, pos, y) { marks.push(pos, y); return true; };
"##;

fn ctx() -> javascriptcore::Context {
    let src = std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui/agentui.js")).unwrap();
    let c = javascriptcore::Context::new();
    c.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&c);
    c.evaluate(STUBS);
    c.evaluate(&src);
    if let Some(e) = c.exception() {
        panic!("agentui.js did not load: {}", e.to_str());
    }
    c
}

fn state(setup: &str) -> Value {
    let c = ctx();
    c.evaluate(setup);
    let v = c.evaluate("JSON.stringify(__osAgentUi.workspaceState())").unwrap().to_str().to_string();
    if let Some(e) = c.exception() {
        panic!("{setup}: {}", e.to_str());
    }
    serde_json::from_str(&v).unwrap()
}

#[test]
fn the_focused_panes_active_tab_is_the_active_note() {
    let s = state(
        "var a = group([{ name: 'A', mode: 'livepreview' }], 0, 'x', 0, 0), \
             b = group([{ name: 'C', mode: 'reading' }, { name: 'sub/B', mode: 'source' }], 1, 'x', 0, 0); \
         b.dirty = true; state = { all: [a, b], focused: b };",
    );
    assert_eq!(s["active"], json!({"view": "note", "path": "sub/B.md", "mode": "source", "unsaved": true}));
    let tabs: Vec<_> = s["tabs"].as_array().unwrap().iter().map(|t| (t["path"].as_str().unwrap(), t["visible"].as_bool().unwrap())).collect();
    assert_eq!(tabs, [("A.md", true), ("C.md", false), ("sub/B.md", true)]);
    assert_eq!(s["selection"], Value::Null);
}

#[test]
fn a_selection_counts_code_points_and_lines() {
    // "a😀\nbcd": the emoji is one code point and two UTF-16 units; "bc" is selected
    let s = state("var a = group([{ name: 'A', mode: 'livepreview' }], 0, 'a\\ud83d\\ude00\\nbcd', 4, 6); state = { all: [a], focused: a };");
    let x = &s["selection"];
    assert_eq!((x["from"].as_u64(), x["to"].as_u64()), (Some(3), Some(5)), "{x}");
    assert_eq!((x["line_from"].as_u64(), x["text"].as_str(), x["after"].as_str()), (Some(2), Some("bc"), Some("d")), "{x}");
    assert_eq!(x["path"], "A.md");
}

#[test]
fn tabs_that_are_not_notes() {
    let s = state(
        "var a = group([{ kind: 'gg', name: 'Graph view' }, { kind: 'lg', name: 'Graph of P', center: 'x/P' }, \
                        { kind: 'unk', utype: 'pdf', file: 'f.pdf' }, { kind: 'unk', utype: 'some-view' }], 0, null); \
         state = { all: [a], focused: a };",
    );
    assert_eq!(s["active"], json!({"view": "graph"}));
    assert_eq!(
        s["tabs"],
        json!([{"view": "graph", "visible": true}, {"view": "local_graph", "path": "x/P.md", "visible": false},
               {"view": "pdf", "path": "f.pdf", "visible": false}, {"view": "some-view", "visible": false}])
    );
    assert_eq!(state("state = null;"), json!({"active": null, "tabs": [], "selection": null}));
}

/// run one show, then `probe`; -> [the page's answer, the probe's value]
fn show(setup: &str, intent: Value, probe: &str) -> Value {
    let c = ctx();
    c.evaluate(setup);
    c.evaluate(&format!("var out = null; __osAgentUi.show({intent}).then(function (r) {{ out = r; }});"));
    let v = c.evaluate(&format!("JSON.stringify([out, {probe}])")).unwrap().to_str().to_string();
    if let Some(e) = c.exception() {
        panic!("{setup}: {}", e.to_str());
    }
    serde_json::from_str(&v).unwrap()
}

const TWO: &str = "var a = group([{ name: 'A', mode: 'livepreview' }], 0, 'x', 0, 0), \
                       b = group([{ name: 'C', mode: 'source' }, { name: 'sub/B', mode: 'source' }], 0, 'x', 0, 0); \
                   b.editor = { value: 'a\\ud83d\\ude00\\nbcd' }; state = { all: [a, b], focused: a };";

#[test]
fn show_opens_a_note_in_the_focused_pane() {
    let r = show(TWO, json!({"view": "note", "path": "New note.md", "from": null, "to": null, "split": false}), "a.tabs[0].name");
    assert_eq!(r, json!([{"shown": true}, "New note"]));
}

#[test]
fn show_brings_an_open_note_forward_instead_of_opening_it_twice() {
    let r = show(TWO, json!({"view": "note", "path": "sub/B.md"}), "[state.focused === b, b.active, a.tabs[0].name]");
    assert_eq!(r, json!([{"shown": true}, [true, 1, "A"]]));
}

#[test]
fn show_marks_a_code_point_range_without_a_caret() {
    // code points 3..5 are "bc", UTF-16 4..6
    let r = show(TWO, json!({"view": "note", "path": "sub/B.md", "from": 3, "to": 5}), "marks");
    assert_eq!(r, json!([{"shown": true}, [{"off": 4, "len": 2}, 4, "center"]]));
}

#[test]
fn show_split_keeps_the_users_tab() {
    let r = show(TWO, json!({"view": "note", "path": "N.md", "split": true}), "[state.all.length, a.tabs[0].name, state.focused.tabs[0].name]");
    assert_eq!(r, json!([{"shown": true}, [3, "A", "N"]]));
}

#[test]
fn show_never_claims_a_note_that_did_not_open() {
    let r = show(&format!("{TWO} opens = false;"), json!({"view": "note", "path": "N.md"}), "0");
    assert_eq!(r[0]["shown"], false, "{r}");
    let r = show(TWO, json!({"view": "constructor"}), "0");
    assert_eq!(r[0], json!({"shown": false, "reason": "unknown view"}));
    let r = show("state = null;", json!({"view": "note", "path": "N.md"}), "0");
    assert_eq!(r[0]["shown"], false, "{r}");
}
