// SPDX-License-Identifier: GPL-3.0-or-later
//! #520: a plugin's require("stream") is the Stream constructor, as in Node, not a plain object.
//!
//! Loads the REAL ui/plugins/node-modules.js and node-desktop.js into JavaScriptCore (same
//! engine as the webview) and resolves "stream" through a plugin view, as loader.js does.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn run(ctx: &javascriptcore::Context, js: &str) -> String {
    let v = ctx.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("{js}: threw {}", e.to_str()); }
    v
}

fn ctx() -> javascriptcore::Context {
    let ctx = javascriptcore::Context::new();
    // the few page globals the two files touch while loading and building a view
    run(&ctx, "var window = this; var navigator = { language: 'en-US' };\
               function TextEncoder() {} function TextDecoder() {} function URL() {} function URLSearchParams() {}\
               window.__osPluginHost = {};");
    for f in ["node-modules.js", "node-desktop.js"] {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui/plugins").join(f);
        let src = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
        ctx.evaluate(&src);
        if let Some(e) = ctx.exception() { panic!("{f} did not load: {}", e.to_str()); }
    }
    run(&ctx, "var view = window.__osPluginHost.desktopNode.view('demo');\
               var stream = view.resolve('stream', 'denied'); var util = view.resolve('util', 'denied');\
               var EventEmitter = view.resolve('events', 'denied');");
    ctx
}

#[test]
fn require_stream_is_a_constructor_a_plugin_can_inherit_from() {
    let c = ctx();
    // the snippet of the report
    run(&c, "function Demo() { stream.call(this); } util.inherits(Demo, stream); var d = new Demo();");
    assert_eq!(run(&c, "typeof stream"), "function");
    assert_eq!(run(&c, "String(d instanceof Demo && d instanceof stream && d instanceof EventEmitter)"), "true");
    assert_eq!(run(&c, "var got = ''; d.on('x', function (v) { got = v; }); d.emit('x', 'ok'); got"), "ok");
    assert_eq!(run(&c, "String(d.destroyed)"), "false");
    assert_eq!(run(&c, "String(new stream() instanceof stream)"), "true");
}

#[test]
fn require_stream_keeps_its_members() {
    let c = ctx();
    for m in ["Stream", "Readable", "Writable", "Duplex", "Transform", "PassThrough", "pipeline", "finished", "addAbortSignal"] {
        assert_eq!(run(&c, &format!("typeof stream.{m}")), "function", "{m}");
        // bundled __toESM(require("stream")) copies own keys only
        assert_eq!(run(&c, &format!("String(Object.getOwnPropertyNames(stream).indexOf('{m}') >= 0)")), "true", "{m}");
    }
    assert_eq!(run(&c, "typeof stream.promises.pipeline"), "function");
    assert_eq!(run(&c, "String(new stream.PassThrough() instanceof stream)"), "true");
    // a member the module does not have is still the stub that throws on use
    assert_eq!(run(&c, "var r = ''; try { stream.getDefaultHighWaterMark(); } catch (e) { r = e.message; } r"), "denied");
    // a second plugin gets the same module (one Stream, its members defined once)
    assert_eq!(run(&c, "var other = window.__osPluginHost.desktopNode.view('other').resolve('stream', 'denied'); String(other.Readable === stream.Readable)"), "true");
    // a plugin cannot replace a member
    assert_eq!(run(&c, "var w = stream.Readable; try { stream.Readable = null; } catch (_) {} String(stream.Readable === w)"), "true");
}
