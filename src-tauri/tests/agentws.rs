// SPDX-License-Identifier: GPL-3.0-or-later
//! issue #715: a saved workspace keeps the Agent view: showing or not, sidebar open or closed, which session.
//!
//! Runs the REAL functions out of ui/main.js and ui/agentchat.js in JavaScriptCore (same pinned dev-dep as
//! rpane.rs) with the page around them stubbed: tests/js/agentws.js has the steps.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn ui(file: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui").join(file);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// Source of `[async ]function NAME(` at this indent: from its line to the first closing brace at the same indent.
fn func(src: &str, indent: &str, name: &str) -> String {
    let start = [format!("\n{indent}function {name}("), format!("\n{indent}async function {name}(")]
        .iter().filter_map(|h| src.find(h.as_str())).min().unwrap_or_else(|| panic!("{name} not found")) + 1;
    let close = format!("\n{indent}}}\n");
    let end = src[start..].find(&close).unwrap_or_else(|| panic!("{name} has no end")) + close.len();
    src[start..start + end].to_string()
}

fn line<'a>(src: &'a str, head: &str) -> &'a str {
    src.lines().find(|l| l.starts_with(head)).unwrap_or_else(|| panic!("{head} not found")).trim_start()
}

#[test]
fn the_agent_view_is_saved_and_restored_with_the_layout() {
    let (main, chat) = (ui("main.js"), ui("agentchat.js"));
    let mut js = String::new();
    for l in [line(&main, "const WS_VIEW_L = "), line(&main, "const WS_VIEW_R = "), line(&chat, "  let wsRun = ")] {
        js.push_str(l);
        js.push('\n');
    }
    for f in ["wsSide", "wsSideTabs", "wsSideKeep", "wsSideLeaf"] {
        js.push_str(&func(&main, "", f));
    }
    for f in ["wsState", "wsRestore"] {
        js.push_str(&func(&chat, "  ", f));
    }
    js.push_str(include_str!("js/agentws.js"));
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    ctx.evaluate(&js);
    if let Some(e) = ctx.exception() {
        panic!("threw {}", e.to_str());
    }
    // the promise jobs drain when evaluate returns (rpane.rs relies on it too)
    let v = ctx.evaluate("RESULT").map(|v| v.to_str().to_string()).unwrap_or_default();
    assert_eq!(v, "ok");
}

/// the restore side hands the showing Agent leaf to agentchat.js, and every other layout cancels a pending one
#[test]
fn the_layout_reader_calls_the_restore() {
    let body = func(&ui("main.js"), "", "wsSidesIn");
    assert!(body.contains("wsRestore(ls && ls.type === WS_VIEW_L.agent ? ls.state || {} : null)"));
}
