// SPDX-License-Identifier: GPL-3.0-or-later
//! T2 0910-dev blocker media (md055.canvas did not open with 7 cards): since #519 a closed plugin-view tab
//! closes its view (main.js loadActive -> PVHOST.sweepShown -> views.js closeRec), so a closed board's
//! <video>/<audio> elements are DETACHED. canvas-cards.js mediaSweep revoked their object URL but skipped
//! the release (pause + drop src + load) for an element no longer in the document: each detached player kept
//! its WebKit/GStreamer pipeline, the WebKitWebProcess grew to 66 threads and the lane hit RLIMIT_NPROC=132
//! ("fork: retry: Resource temporarily unavailable", J6d thread sampler; 099-dev peak 102, media PASS).
//! Runs the REAL mediaSweep source of ui/plugins/canvas-cards.js in JavaScriptCore (the webview's engine).
//!
//! Positive: a detached element's player is released (paused, src removed, load() called), its entry and
//! URL dropped, and it is NOT re-armed (it is gone). A hidden but connected element is released and re-armed.
//! Negative: an element still on screen keeps its src and its entry; an entry whose card moved on to another
//! blob (cc.blob != url) is only revoked, its element untouched.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

const STUB: &str = r#"
var window = this; window.addEventListener = function () {};
var REVOKED = [];
var URL = { revokeObjectURL: function (u) { REVOKED.push(u); } };
function setInterval() { return 1; } function clearInterval() {}
function el(conn, rects) {
  return { isConnected: conn, src: "blob:x", paused: false, loads: 0,
    getClientRects: function () { return rects ? [1] : []; },
    pause: function () { this.paused = true; },
    removeAttribute: function (a) { if (a === "src") this.src = ""; },
    load: function () { this.loads++; } };
}
"#;

fn ctx() -> javascriptcore::Context {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let src = std::fs::read_to_string(root.join("ui/plugins/canvas-cards.js")).unwrap();
    let a = src.find("  const MIME = ").expect("MIME table");
    let b = src.find("  function mediaRevoke(").expect("mediaRevoke");
    assert!(a < b && src[a..b].contains("function mediaSweep()"), "mediaSweep between MIME and mediaRevoke");
    let c = javascriptcore::Context::new();
    c.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    c.evaluate(STUB);
    if let Some(e) = c.exception() { panic!("stub: {}", e.to_str()); }
    c.evaluate(&format!("{}\nwindow.MEDIA = MEDIA; window.mediaSweep = mediaSweep;", &src[a..b]));
    if let Some(e) = c.exception() { panic!("canvas-cards.js mediaSweep did not load: {}", e.to_str()); }
    c
}

fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() { panic!("{js}: {}", e.to_str()); }
    v
}

fn add(c: &javascriptcore::Context, name: &str, conn: bool, rects: bool, blob: &str) {
    ev(c, &format!(
        "var {name} = {{ m: el({conn}, {rects}), cc: {{ blob: '{blob}', state: 'ready' }}, armed: 0 }};
         {name}.arm = function () {{ {name}.armed++; }};
         MEDIA.live.set('u-{name}', {name}); MEDIA.timer = 1;"));
}

#[test]
fn a_detached_player_is_released() {
    let c = ctx();
    add(&c, "gone", false, false, "u-gone");
    ev(&c, "mediaSweep()");
    assert_eq!(ev(&c, "[gone.m.paused, gone.m.src === '', gone.m.loads].join()"), "true,true,1", "detached player not released");
    assert_eq!(ev(&c, "[MEDIA.live.size, REVOKED.join(), gone.cc.blob, gone.cc.state, gone.armed].join('|')"), "0|u-gone|||0");
}

#[test]
fn a_hidden_player_is_released_and_rearmed() {
    let c = ctx();
    add(&c, "hid", true, false, "u-hid");
    ev(&c, "mediaSweep()");
    assert_eq!(ev(&c, "[hid.m.paused, hid.m.src === '', hid.m.loads, hid.armed, MEDIA.live.size].join()"), "true,true,1,1,0");
}

#[test]
fn a_shown_player_and_a_moved_on_card_are_left_alone() {
    let c = ctx();
    add(&c, "on", true, true, "u-on");
    add(&c, "moved", false, false, "u-other");
    ev(&c, "mediaSweep()");
    assert_eq!(ev(&c, "[on.m.paused, on.m.src, MEDIA.live.has('u-on')].join()"), "false,blob:x,true");
    assert_eq!(ev(&c, "[moved.m.paused, moved.m.src, MEDIA.live.has('u-moved'), REVOKED.join()].join()"), "false,blob:x,false,u-moved");
}
