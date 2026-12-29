// SPDX-License-Identifier: GPL-3.0-or-later
//! T2 0910-dev blocker plgi18nreal (ntb): note-toolbar 1.36.17 contextMenu.render() calls
//! `navigator.vibrate(50)` right before `menu.showAtPosition()`. Electron/Chromium has the Vibration API,
//! WebKitGTK does not: the call threw "navigator.vibrate is not a function" and no context menu came up
//! ([pi18r-ntb:...menu=0], J10d [pi18r-err] R:navigator.vibrate ... note-toolbar/main.js:506).
//! Runs the REAL ui/plugins/api-dom.js installDom() in JavaScriptCore (the webview's engine) against
//! stub DOM constructors without a vibrate, as WebKitGTK's Navigator.
//!
//! Positive: after installDom() navigator.vibrate exists, is callable with a number and with a pattern,
//! returns false (nothing vibrated) and is not enumerable (as a native method).
//! Negative: an engine that ships its own Navigator.prototype.vibrate keeps it.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

const STUB: &str = r#"
var window = this;
function Node() {} function Element() {} function HTMLElement() {} function SVGElement() {}
function Document() {} function DocumentFragment() {} function UIEvent() {} function Navigator() {}
var document = new Document();
var navigator = new Navigator();
"#;

fn ctx(own_vibrate: bool) -> javascriptcore::Context {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let src = std::fs::read_to_string(root.join("ui/plugins/api-dom.js")).unwrap();
    let c = javascriptcore::Context::new();
    c.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    c.evaluate(STUB);
    if let Some(e) = c.exception() { panic!("stub: {}", e.to_str()); }
    if own_vibrate { ev(&c, "Navigator.prototype.vibrate = function () { return 'native'; }"); }
    c.evaluate(&src);
    if let Some(e) = c.exception() { panic!("api-dom.js did not load: {}", e.to_str()); }
    ev(&c, "var K = { host: {}, be: {} }; window.__osApiParts['dom:helpers'](K); K.installDom();");
    c
}

fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() { panic!("{js}: {}", e.to_str()); }
    v
}

#[test]
fn navigator_vibrate_is_a_no_op_after_install() {
    let c = ctx(false);
    assert_eq!(ev(&c, "typeof navigator.vibrate"), "function");
    // the note-toolbar call: must not throw
    assert_eq!(ev(&c, "String(navigator.vibrate(50))"), "false");
    assert_eq!(ev(&c, "String(navigator.vibrate([100, 30, 100]))"), "false");
    assert_eq!(ev(&c, "String(Object.keys(Navigator.prototype).indexOf('vibrate'))"), "-1");
}

#[test]
fn an_engine_vibrate_is_kept() {
    let c = ctx(true);
    assert_eq!(ev(&c, "navigator.vibrate(50)"), "native");
}
