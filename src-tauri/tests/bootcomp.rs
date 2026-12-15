// SPDX-License-Identifier: GPL-3.0-or-later
//! T2 0910-dev blocker links: on the box (Xvfb, no compositing manager) Live Preview's alias "Nick" never
//! read: the editor pane kept old frames (quick switcher, the previous note) after ui/boot.js's clear start
//! (#510: html.os-bootclr = transparent html/body + body clip-path) went. J11 Lb (no boot.js) and J12 Lc
//! (boot.js's Linux branch off) read the alias; D / Lr (boot_reveal off) did not. Round corners need a
//! compositor (main.js wcPaint), so main.rs page_window now tells boot.js (<html data-oscomp>) and a
//! screen without one boots opaque. Runs the REAL ui/boot.js in JavaScriptCore (the webview's engine).
//!
//! Positive: data-oscomp="0" on Linux -> no os-bootclr, no clear stylesheet, the cover colour inline on <html>.
//! Negative: data-oscomp="1" and no attribute (an older backend) keep the clear Linux start exactly.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

const STUB: &str = r#"
var window = this;
var navigator = { platform: "Linux x86_64" };
var localStorage = { getItem: function () { return null; }, setItem: function () {} };
function setTimeout() { return 1; } function clearTimeout() {}
function mkEl(tag) {
  var cls = {};
  return { tagName: tag, id: "", textContent: "", attrs: {}, kids: [],
    style: { backgroundColor: "", setProperty: function (k, v) { this[k] = v; } },
    classList: { add: function (c) { cls[c] = 1; }, remove: function (c) { delete cls[c]; }, contains: function (c) { return !!cls[c]; } },
    getAttribute: function (k) { return Object.prototype.hasOwnProperty.call(this.attrs, k) ? this.attrs[k] : null; },
    setAttribute: function (k, v) { this.attrs[k] = String(v); },
    appendChild: function (c) { this.kids.push(c); return c; } };
}
var document = { documentElement: mkEl("html"), head: mkEl("head"), body: null,
  createElement: function (t) { return mkEl(t); } };
"#;

fn run(attr: Option<&str>) -> javascriptcore::Context {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let src = std::fs::read_to_string(root.join("ui/boot.js")).unwrap();
    let c = javascriptcore::Context::new();
    c.evaluate(STUB);
    if let Some(e) = c.exception() { panic!("stub: {}", e.to_str()); }
    // main.rs page_window's init script runs before boot.js (document start)
    if let Some(v) = attr { ev(&c, &format!("document.documentElement.setAttribute(\"data-oscomp\",\"{v}\"); 0")); }
    c.evaluate(&src);
    if let Some(e) = c.exception() { panic!("boot.js threw: {}", e.to_str()); }
    c
}

fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() { panic!("{js}: {}", e.to_str()); }
    v
}

const STATE: &str = "var de = document.documentElement; [de.classList.contains('os-bootclr'), de.classList.contains('os-boot'), \
    document.head.kids.length, de.style.backgroundColor].join('|')";

#[test]
fn an_uncomposited_screen_boots_opaque() {
    let c = run(Some("0"));
    assert_eq!(ev(&c, STATE), "false|true|0|#1e1e1e", "clear Linux start on a screen that can never be Round");
}

#[test]
fn a_composited_screen_keeps_the_clear_start() {
    let c = run(Some("1"));
    assert_eq!(ev(&c, STATE), "true|true|1|");
    assert_eq!(ev(&c, "document.head.kids[0].id"), "os-bootcss");
}

#[test]
fn no_flag_keeps_the_clear_start() {
    let c = run(None);
    assert_eq!(ev(&c, STATE), "true|true|1|");
}
