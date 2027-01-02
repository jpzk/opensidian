// SPDX-License-Identifier: GPL-3.0-or-later
//! #614: Split right / Split down from an EMPTY tab (the "New tab" leaf) made a new pane with
//! no tab header, no ✕ and no empty state — nothing could close it. There is no split from an
//! empty tab now, at any entry point:
//!   - splitGroup (every menu row and both commands funnel here) returns when there is no
//!     source tab;
//!   - the empty tab's ⋮ rows (its only rows were the two splits) are gone, and the ⋮ itself
//!     is hidden on the empty leaf (updateModeBtn), the way the mode toggle is;
//!   - workspace:split-vertical / split-horizontal: `when = splitOk` (absent from the palette)
//!     and `run` checks splitOk too (a bound hotkey ignores `when`).
//! Recovery: splitWith always paints the new group (a tab-less one is the closable empty
//! leaf), and a saved layout's empty split group is dropped on load (wsTabIn / wsNodeIn).
//! A tab with a note / graph / kept view still splits as before.
//!
//! Runs the REAL splitGroup / splitOk / wsTabIn / wsNodeIn out of ui/main.js in
//! JavaScriptCore (as tabbm.rs), plus structure checks on the menu and command wiring.
#![cfg(target_os = "linux")]

#[path = "support/i18n_en.rs"]
mod i18n_en;

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn main_js() -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui/main.js");
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// Source of top-level `[async ]function NAME(...) { ... }`: brace-matched, skipping
/// braces inside '...', "..." and `...` strings and // comments.
fn func(src: &str, name: &str) -> String {
    let start = [format!("\nfunction {name}("), format!("\nasync function {name}(")]
        .iter()
        .find_map(|h| src.find(h.as_str()))
        .unwrap_or_else(|| panic!("function {name} not in ui/main.js"))
        + 1;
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
    panic!("unbalanced function {name}");
}

fn ctx() -> javascriptcore::Context {
    let src = main_js();
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&ctx);
    // stubs: splitWith records what it was asked to split; groups / tabs are plain objects
    ctx.evaluate(
        "var SPLITS = [];\
         function splitWith(g, dir, tab) { SPLITS.push({ dir: dir, tab: tab }); }\
         function mkTab(n) { return { name: n, mode: 'source', hist: [], hpos: -1 }; }\
         function mkGroup() { return { tabs: [], active: -1 }; }\
         function wsId() { return 'newid'; }\
         function wsClone(o) { return JSON.parse(JSON.stringify(o)); }\
         function wsGraphIn() { return null; }\
         var wsRestored = 0, wsDropped = 0;\
         var state = {}, FG = null; function fg() { return FG; }",
    );
    for c in ["const WS_KNOWN = ", "const wsPathIn = "] {
        let l = src.lines().find(|l| l.starts_with(c)).unwrap_or_else(|| panic!("{c} not in ui/main.js"));
        ctx.evaluate(&l.replacen("const ", "var ", 1));
        if let Some(e) = ctx.exception() { panic!("{c} did not load: {}", e.to_str()); }
    }
    for f in ["splitGroup", "dupTab", "splitOk", "wsTabIn", "wsNodeIn"] {
        ctx.evaluate(&func(&src, f));
        if let Some(e) = ctx.exception() { panic!("{f} did not load: {}", e.to_str()); }
    }
    ctx
}

fn ev(ctx: &javascriptcore::Context, js: &str) -> String {
    let v = ctx.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("{js}: threw {}", e.to_str()); }
    v
}

#[test]
fn split_of_an_empty_tab_is_a_no_op() {
    let c = ctx();
    // the empty leaf: no tabs, active -1 (what the old ⋮ rows passed as ti)
    ev(&c, "SPLITS = []; var E = { tabs: [], active: -1 }; splitGroup(E, 'row', -1); splitGroup(E, 'col', -1); splitGroup(E, 'row', E.active);");
    assert_eq!(ev(&c, "SPLITS.length"), "0", "no new pane from an empty tab");
}

#[test]
fn split_of_a_real_tab_is_unchanged() {
    let c = ctx();
    ev(&c, "SPLITS = []; var G = { tabs: [{ name: 'Notes/a', src: true, mode: 'reading' }], active: 0 }; splitGroup(G, 'row', 0);");
    assert_eq!(ev(&c, "SPLITS.length"), "1");
    assert_eq!(ev(&c, "SPLITS[0].dir + '|' + SPLITS[0].tab.name + '|' + SPLITS[0].tab.src + '|' + SPLITS[0].tab.mode"), "row|Notes/a|true|reading");
    // a graph duplicates the view, a kept leaf duplicates under a new id
    ev(&c, "SPLITS = []; splitGroup({ tabs: [{ kind: 'gg', name: 'Graph view' }], active: 0 }, 'col', 0);\
            splitGroup({ tabs: [{ kind: 'unk', name: 'Board', utype: 'canvas', raw: { id: 'old', group: 'x' } }], active: 0 }, 'row', 0);");
    assert_eq!(ev(&c, "SPLITS.map(function(s){ return s.dir + ':' + s.tab.kind + ':' + s.tab.name; }).join(',')"), "col:gg:Graph view,row:unk:Board");
    assert_eq!(ev(&c, "SPLITS[1].tab.lid + '|' + SPLITS[1].tab.raw.id + '|' + ('group' in SPLITS[1].tab.raw)"), "newid|newid|false");
}

#[test]
fn split_commands_are_unavailable_on_an_empty_tab() {
    let c = ctx();
    assert_eq!(ev(&c, "FG = null; splitOk()"), "false", "no focused group");
    assert_eq!(ev(&c, "FG = { tabs: [], active: -1 }; splitOk()"), "false", "the empty leaf");
    assert_eq!(ev(&c, "FG = { tabs: [{ name: 'a' }], active: 0 }; splitOk()"), "true", "a note tab");
    // CMDS rows: `when` (5th field) = splitOk, and run guards too (the keymap path ignores `when`)
    let src = main_js();
    for id in ["\"workspace:split-vertical\"", "\"workspace:split-horizontal\""] {
        let l = src.lines().find(|l| l.trim_start().starts_with(&format!("[{id},"))).unwrap_or_else(|| panic!("{id} not in CMDS"));
        assert!(l.contains("() => splitOk() && splitGroup(fg(), "), "{id}: run must check splitOk: {l}");
        assert!(l.trim_end().ends_with(", splitOk],"), "{id}: when must be splitOk: {l}");
    }
}

#[test]
fn empty_tab_menu_has_no_split_rows_and_no_more_button() {
    let src = main_js();
    assert!(!src.contains("splitGroup(g, \"row\", -1)") && !src.contains("splitGroup(g, \"col\", -1)"), "no menu row splits the empty tab");
    let tm = func(&src, "tabMenu");
    let guard = tm.find("if (!tab) return;").expect("tabMenu: the empty tab has no rows");
    let first = tm.find("// ---- group 1").expect("tabMenu: the close group");
    assert!(guard < first, "the empty-tab return comes before the first row group");
    let mb = func(&src, "updateModeBtn");
    assert!(mb.contains("g.morebtn.hidden = !tb;"), "the ⋮ is hidden on the empty leaf");
    // the right-toggle placement reads only a VISIBLE ⋮
    assert!(func(&src, "placeRToggle").contains("querySelector(\".morebtn:not([hidden])\")"));
}

#[test]
fn a_new_group_always_paints() {
    // a group born without a tab must still render as the closable empty leaf
    let sw = func(&main_js(), "splitWith");
    assert!(sw.contains("  await loadActive(ng);"), "splitWith paints the new group");
    assert!(!sw.contains("if (ng.active >= 0) await loadActive(ng)"), "no tab-less group left unpainted");
}

#[test]
fn saved_empty_split_group_is_dropped_on_load() {
    let c = ctx();
    // what develop wrote after "empty tab -> Split right": a split of a note pane and an `empty` leaf pane
    let doc = r#"{ "type": "split", "direction": "vertical", "id": "root", "children": [
        { "type": "tabs", "id": "t1", "dimension": 50, "children": [
          { "type": "leaf", "id": "l1", "state": { "type": "markdown", "state": { "file": "a.md", "mode": "source", "source": false } } } ] },
        { "type": "tabs", "id": "t2", "dimension": 50, "children": [
          { "type": "leaf", "id": "l2", "state": { "type": "empty", "state": {} } } ] } ] }"#;
    ev(&c, &format!("var R = wsNodeIn({doc}, new Set(['a']));"));
    assert_eq!(ev(&c, "R && !R.children && R.tabs.length === 1 && R.tabs[0].name === 'a' && R.tabs[0].lid === 'l1'"), "true",
               "the empty group is gone and the note pane fills the area");
    // only empty leaves: nothing survives (the boot path then shows the one empty leaf, #242)
    let all = r#"{ "type": "split", "direction": "horizontal", "children": [
        { "type": "tabs", "children": [ { "type": "leaf", "id": "e1", "state": { "type": "empty", "state": {} } } ] },
        { "type": "tabs", "children": [ { "type": "leaf", "id": "e2", "state": { "type": "empty", "state": {} } } ] } ] }"#;
    assert_eq!(ev(&c, &format!("wsNodeIn({all}, new Set(['a']))")), "null");
}
