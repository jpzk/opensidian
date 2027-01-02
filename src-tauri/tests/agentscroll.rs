// SPDX-License-Identifier: GPL-3.0-or-later
//! issue #716: the agent chat log follows the streamed output until the user scrolls up.
//!
//! Runs the REAL `logMoved` / `logWheel` / `logPlace` out of ui/agentchat.js in JavaScriptCore (same
//! pinned dev-dep as rpane.rs) against a fake log: tests/js/agentscroll.js has the steps.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn agentchat_js() -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui/agentchat.js");
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// Source of `function NAME(` one level inside the file's wrapper: from its line to the first `  }` line.
fn func<'a>(src: &'a str, name: &str) -> &'a str {
    let start = src.find(&format!("\n  function {name}(")).unwrap_or_else(|| panic!("{name} not in ui/agentchat.js")) + 1;
    let end = src[start..].find("\n  }\n").unwrap_or_else(|| panic!("{name} has no end")) + "\n  }\n".len();
    &src[start..start + end]
}

#[test]
fn the_log_follows_its_end_until_the_user_scrolls_up() {
    let src = agentchat_js();
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    let mut js = String::from("var follow = true, logTop = 0, logOwe = 0, logHid = false;\n");
    js.push_str(src.lines().find(|l| l.starts_with("  const LOG_END = ")).expect("LOG_END in ui/agentchat.js").trim_start());
    js.push('\n');
    for f in ["logMoved", "logWheel", "logPlace"] {
        js.push_str(func(&src, f));
    }
    js.push_str(include_str!("js/agentscroll.js"));
    let v = ctx.evaluate(&js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() {
        panic!("threw {}", e.to_str());
    }
    assert_eq!(v, "ok");
}

/// Every place that changes the log goes through logPlace: a direct jump to the end would take the user
/// away from what they are reading. The one other write in the file is not the log: fitInput gives the
/// prompt box its own scroll place back after measuring it (#712).
#[test]
fn only_log_place_moves_the_log() {
    let src = agentchat_js();
    let writes = |s: &str| s.matches(".scrollTop = ").count();
    let fit = func(&src, "fitInput");
    assert!(fit.starts_with("  function fitInput(ta) {\n"), "fitInput takes the prompt box as ta");
    assert_eq!(fit.matches("\n    ta.scrollTop = top;").count(), 1, "fitInput puts the prompt box back where it was, once");
    assert_eq!(writes(fit), 1, "fitInput writes the scrollTop of the prompt box and of nothing else");
    assert_eq!(writes(&src), writes(func(&src, "logPlace")) + 1, "a scrollTop written outside logPlace and fitInput");
}
