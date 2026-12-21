// SPDX-License-Identifier: GPL-3.0-or-later
//! #643: the "Base color scheme" resolution logic, run as the REAL block out of ui/main.js
//! (COLORSCHEME-BEGIN .. COLORSCHEME-END) in JavaScriptCore — the engine the webview runs it in,
//! same setup as tests/edcluster.rs, no new crate. Rows:
//!   stored "theme" -> pref:   "dark"/"light" explicit, "system"/absent/junk = adapt
//!   (pref, OS answer, media query) -> painted mode: an explicit pick is NEVER overridden by the
//!   OS; adapt follows the backend's OS answer (Linux portal, src/oscolor.rs) and, without one,
//!   the webview media query (macOS / Windows / no portal).
//! The live proof (OS flip at runtime -> census [theme:] within 2 s) is harness phase colorsync.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn block() -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui/main.js");
    let js = std::fs::read_to_string(&p).unwrap();
    let a = js.find("/* COLORSCHEME-BEGIN").expect("no COLORSCHEME-BEGIN in ui/main.js");
    let b = js[a..].find("/* COLORSCHEME-END */").expect("no COLORSCHEME-END") + a;
    js[a..b].to_string()
}

const CHECKS: &str = r#"(function () {
  "use strict";
  const out = [];
  const eq = (tag, got, want) => { if (String(got) !== String(want)) out.push(tag + " got " + got + " want " + want); };
  for (const [s, want] of [["dark", "dark"], ["light", "light"], ["system", "system"], [null, "system"], [undefined, "system"],
                           ["", "system"], ["Dark", "system"], [" light", "system"], [1, "system"]])
    eq("themePrefOf(" + JSON.stringify(s) + ")", themePrefOf(s), want);
  for (const [v, want] of [["dark", "dark"], ["light", "light"], ["", null], [null, null], ["none", null], ["DARK", null]])
    eq("osSchemeOf(" + JSON.stringify(v) + ")", osSchemeOf(v), want);
  for (const [pref, os, mq, want] of [
    // explicit choices: the OS (portal or media query) never overrides them
    ["light", "dark", true, "light"], ["light", null, true, "light"], ["dark", "light", false, "dark"], ["dark", null, false, "dark"],
    // adapt: the backend's OS answer wins over the media query (WebKitGTK cannot see the portal)
    ["system", "dark", false, "dark"], ["system", "light", true, "light"],
    // adapt, no OS answer: the media query
    ["system", null, true, "dark"], ["system", null, false, "light"], ["system", "", true, "dark"], ["system", "junk", false, "light"]])
    eq("resolveScheme(" + [pref, os, mq].join(",") + ")", resolveScheme(pref, os, mq), want);
  // a live flip sequence for an adapting window, then an explicit pick, then back to adapt
  let pref = themePrefOf(undefined), os = null, seq = [];
  const paint = () => seq.push(resolveScheme(pref, os, false));
  paint(); os = "dark"; paint(); os = "light"; paint(); os = "dark"; paint();
  pref = themePrefOf("light"); paint(); os = "dark"; paint();
  pref = themePrefOf("system"); paint(); os = null; paint();
  eq("sequence", seq.join(","), "light,dark,light,dark,light,light,dark,light");
  return out.length ? out.join("; ") : "OK";
})()"#;

#[test]
fn base_color_scheme_resolution() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(&block());
    if let Some(e) = ctx.exception() { panic!("COLORSCHEME block did not load: {}", e.to_str()); }
    let r = ctx.evaluate(CHECKS).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("checks threw: {}", e.to_str()); }
    assert_eq!(r, "OK", "#643 resolution rows");
}

/// the block is self-contained: it must not reach for DOM / tauri globals (so this test is the logic)
#[test]
fn colorscheme_block_is_pure() {
    let b = block();
    for g in ["document", "window", "TAURI", "inv(", "matchMedia", "localStorage"] {
        assert!(!b.replace("/* COLORSCHEME-BEGIN (#643; src-tauri/tests/colorsync.rs evaluates this block in JavaScriptCore)", "").contains(g), "COLORSCHEME block references {g}");
    }
}
