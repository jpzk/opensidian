// SPDX-License-Identifier: GPL-3.0-or-later
//! #760: a local graph whose linked note tab was closed ignored every click on a node: the click
//! navigated only the linked pane, and there was none. The graph stays open (#13) and a click now
//! opens the note in a normal tab, never in the graph's own one. A renamed centre note is followed
//! by its local graphs, linked or not.
//!
//! Runs the REAL lgPaneOf / lgOrphanSpot / lgOrphanOpen / lgRecenter / applyRename out of
//! ui/main.js in JavaScriptCore (as tabbm.rs), with the tab and paint calls stubbed.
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
/// braces inside '...', "..." and `...` strings and in comments.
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
    panic!("unbalanced function {name}");
}

/// Two panes: G holds the local graph LG, P holds the note A (shown). FOCUS is what fg() returns.
fn ctx() -> javascriptcore::Context {
    let src = main_js();
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&ctx);
    ctx.evaluate(
        "var LOG = [], REFRESHED = 0, rLeaf = null, state = {};\
         var LG = { kind: 'lg', name: 'Graph of Hub', center: 'Hub', hist: [] };\
         var A = { name: 'A', hist: [{ n: 'A' }] };\
         var G = { id: 1, tabs: [LG], active: 0, graphOn: true, graphRefresh: function () { REFRESHED++; } };\
         var P = { id: 2, tabs: [A], active: 0 };\
         var GS = [P, G], FOCUS = G;\
         function groups() { return GS; } function fg() { return FOCUS; }\
         var otel = { cancel: function () {} };\
         function navigate(h, n) { LOG.push('nav:' + h.id + ':' + n); }\
         function openNewTab(n, h) { LOG.push('new:' + h.id + ':' + n); if (h === G) G.active = 1; }\
         function mkTab(n) { return { name: n }; } function linkMembers() { return []; }\
         async function splitWith(h, d, x) { LOG.push('split:' + h.id + ':' + d + ':' + x.name); }\
         function renderTabs() {} function updateTitle() {} function refreshTree() {} function refreshBm() {}\
         function hfMove() {} function setInlineTitle() {} function say() {}\
         var OS_MAC = false, PLGNM = null, PLGNW = null, mruList = [], window = {};",
    );
    for name in ["modKey", "winMod", "lgOrphan", "lgMod"] {        // one-line arrow consts: var, so later evaluate calls see them
        let l = src.lines().find(|l| l.starts_with(&format!("const {name} = "))).unwrap_or_else(|| panic!("const {name} not in ui/main.js"));
        ctx.evaluate(&l.replacen("const", "var", 1));
        if let Some(e) = ctx.exception() { panic!("{name} did not load: {}", e.to_str()); }
    }
    for f in ["rTrack", "lgPaneOf", "lgOrphanSpot", "lgOrphanOpen", "lgRecenter", "graphsRefresh", "applyRename"] {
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

/// One click on node B in the orphan graph; what was opened, where, and the graph's new centre.
fn click(c: &javascriptcore::Context, e: &str) -> String {
    ev(c, &format!("LOG = []; lgOrphanOpen(G, LG, 'B', {e}).catch(function (x) {{ LOG.push('threw ' + x); }}); 0"));
    ev(c, "LOG.join() + ' centre=' + LG.center + ' kind=' + LG.kind")
}

#[test]
fn a_click_opens_the_note_in_the_other_pane() {
    let c = ctx();
    assert_eq!(click(&c, "null"), "nav:2:B centre=B kind=lg");
    assert_eq!(ev(&c, "LG.name + '|' + REFRESHED"), "Graph of B|1");
    // Ctrl/Cmd, a middle click and a pinned note tab: a new tab next to the graph; Ctrl+Alt: split right
    for e in ["{ ctrlKey: true }", "{ metaKey: true }", "{ button: 1 }", "{ button: 1, altKey: true, ctrlKey: true }"] {
        ev(&c, "G.active = 0");
        assert_eq!(click(&c, e), "new:1:B centre=B kind=lg", "{e}");
    }
    ev(&c, "G.active = 0");
    assert_eq!(click(&c, "{ ctrlKey: true, altKey: true }"), "split:1:row:B centre=B kind=lg");
    ev(&c, "A.pinned = true");
    assert_eq!(click(&c, "{}"), "new:1:B centre=B kind=lg");
}

#[test]
fn the_last_used_note_pane_wins() {
    let c = ctx();
    ev(&c, "var Q = { id: 3, tabs: [{ name: 'Q' }], active: 0 }; GS = [P, G, Q]; rLeaf = { g: Q, t: Q.tabs[0] }");
    assert_eq!(click(&c, "null"), "nav:3:B centre=B kind=lg");
    // that tab is closed: another pane with a note is used
    ev(&c, "Q.tabs = [{ kind: 'gg', name: 'Graph view' }]");
    assert_eq!(click(&c, "null"), "nav:2:B centre=B kind=lg");
}

#[test]
fn a_graph_tab_is_never_replaced() {
    let c = ctx();
    // the graph is alone: a tab next to it, and the hidden graph is not redrawn
    ev(&c, "GS = [G]");
    assert_eq!(click(&c, "null"), "new:1:B centre=B kind=lg");
    assert_eq!(ev(&c, "REFRESHED"), "0");
    // the only other pane shows a global graph: the note opens in a new tab, no graph tab is taken over
    let c = ctx();
    ev(&c, "P.tabs = [{ kind: 'gg', name: 'Graph view' }]");
    assert_eq!(click(&c, "null"), "new:1:B centre=B kind=lg");
    // an empty "New tab" pane takes the note
    let c = ctx();
    ev(&c, "P.tabs = []; P.active = -1");
    assert_eq!(click(&c, "null"), "nav:2:B centre=B kind=lg");
}

#[test]
fn a_linked_graph_still_navigates_its_pane() {
    let c = ctx();
    let pane = "var h = lgPaneOf(LG); h ? h.id : 'none'";
    assert_eq!(ev(&c, pane), "none");
    ev(&c, "LG.linkId = 2");
    assert_eq!(ev(&c, pane), "2");
    ev(&c, "P.tabs = [{ kind: 'lg' }]");       // the linked pane shows a graph: navigate would overwrite its tab
    assert_eq!(ev(&c, pane), "none");
    ev(&c, "LG.linkId = 9");                   // the linked pane is gone
    assert_eq!(ev(&c, pane), "none");
}

#[test]
fn a_renamed_centre_is_followed() {
    let c = ctx();
    ev(&c, "applyRename('Hub', 'dir/Hub two').catch(function (x) { LOG.push('threw ' + x); }); 0");
    assert_eq!(ev(&c, "LG.center + '|' + LG.name + '|' + REFRESHED + '|' + LOG.join()"), "dir/Hub two|Graph of Hub two|1|");
    ev(&c, "applyRename('Other', 'Else').catch(function (x) { LOG.push('threw ' + x); }); 0");
    assert_eq!(ev(&c, "LG.center + '|' + LOG.join()"), "dir/Hub two|");
}
