// SPDX-License-Identifier: GPL-3.0-or-later
//! #672 / #697: a CM6 redraw inside its measure loop must not move the note scroller.
//!
//! WebKitGTK was seen dropping scrollTop by 450-1050 px while CM6 rebuilt the drawn lines. Runs the REAL
//! `Ed.scrollKeep` out of ui/editor.js in JavaScriptCore (same setup as tests/edcluster.rs, no new crate) on a
//! mock view whose redraw drops scrollTop, with the scroll height unchanged (#697) and changed (#672).
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn root() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..") }
fn ui(f: &str) -> String { std::fs::read_to_string(root().join("ui").join(f)).unwrap() }

const CHECKS: &str = r#"(function () {
  "use strict";
  const out = [];
  const eq = (tag, got, want) => { if (String(got) !== String(want)) out.push(tag + " got " + got + " want " + want); };
  // a scroller that clamps like the DOM; the redraw sets the height, then drops scrollTop by `drop`;
  // measure = redraw, then CM6's relative anchor correction `fix`
  const view = o => {
    const sc = { h: 8000, clientHeight: 800, _t: 0, get scrollHeight() { return this.h; }, get scrollTop() { return this._t; },
      set scrollTop(v) { this._t = Math.max(0, Math.min(this.h - this.clientHeight, v)); } };
    class DV { update() { sc.h = o.h; sc.scrollTop -= o.drop; return "ret"; } }
    class V { measure() { this.got = this.docView.update(); sc.scrollTop += o.fix || 0; } }
    const cm = new V(); cm.scrollDOM = sc; cm.docView = new DV(); cm.DV = DV;
    Ed.scrollKeep(cm); sc.scrollTop = 3000;
    return cm;
  };
  const run = o => { const cm = view(o); cm.measure(); return cm.scrollDOM.scrollTop; };
  eq("same height", run({ h: 8000, drop: 700 }), 3000);
  eq("taller", run({ h: 8240, drop: 700 }), 3000);
  eq("shorter", run({ h: 7600, drop: 700 }), 3000);
  eq("to the top", run({ h: 8240, drop: 9999 }), 3000);
  eq("anchor correction still applies", run({ h: 8240, drop: 700, fix: 40 }), 3040);
  eq("shorter than the position clamps", run({ h: 2000, drop: 700 }), 1200);
  eq("no jump, untouched", run({ h: 8240, drop: 0 }), 3000);
  const a = view({ h: 8240, drop: 700 });
  a.measure(); eq("return value", a.got, "ret");
  a.docView = new a.DV(); a.measure();
  eq("a replaced docView is wrapped too", a.scrollDOM.scrollTop, 3000);
  const b = view({ h: 8240, drop: 700 });
  b.docView.update(); eq("outside measure: not ours", b.scrollDOM.scrollTop, 2300);
  return out.length ? out.join("; ") : "OK";
})()"#;

#[test]
fn redraw_keeps_the_scroll_position() {
    let ctx = javascriptcore::Context::new();
    // same stubs as tests/edcluster.rs (CENSUS_ON off, as in a shipped build)
    ctx.evaluate("var window = {}; var document = { addEventListener() {} }; var CENSUS_ON = false;");
    ctx.evaluate(&ui("editor.js"));
    if let Some(e) = ctx.exception() { panic!("editor.js did not load: {}", e.to_str()); }
    let r = ctx.evaluate(CHECKS).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("checks threw: {}", e.to_str()); }
    assert_eq!(r, "OK", "Ed.scrollKeep rows");
}

#[test]
fn find_reveal_puts_the_wrapper_back() {
    let main = ui("main.js");
    assert!(main.contains("if (dvOwn) dv.update = dvU; else delete dv.update;"), "fReveal unhook keeps Ed.scrollKeep's docView.update");
}
