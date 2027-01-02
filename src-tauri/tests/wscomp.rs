// SPDX-License-Identifier: GPL-3.0-or-later
//! T2 0910-dev blocker plgi18nreal (hover): hover-editor 0.11.31 "Open new Hover Editor" threw
//! "undefined is not an object (evaluating 'f.component.addChild')" in ophidian's forContainer
//! (J10d [pi18r-err] obsidian-hover-editor/main.js:14:22132): `workspace.rootSplit.getContainer().component`
//! is a loaded Component in stock (a window's lifetime), our WorkspaceContainer had none -> no popover.
//! Runs the REAL ui/plugins/views.js factory in JavaScriptCore (the webview's engine) with the api-core.js
//! Component / Events semantics (load/addChild/unload).
//!
//! Positive: the main root's container has a loaded component; a child added to it loads at once (the
//! forContainer path); a new root object (changeLayout) keeps the same component (the window lives on).
//! Negative: a detached plugin split (new WorkspaceSplit(ws, dir), not a container) has no component.
#![cfg(target_os = "linux")]

#[path = "support/i18n_en.rs"]
mod i18n_en;

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

const STUB: &str = r#"
var window = this;
var document = { createElement: function (t) { return { tagName: t, className: '', ownerDocument: document,
  appendChild: function (c) { return c; } }; }, defaultView: this };
class Events { constructor() { this._ev = new Map(); } on() { return {}; } off() {} offref() {} trigger() {} }
class Component {
  constructor() { this._loaded = false; this._children = []; this._disp = []; }
  load() { if (this._loaded) return; this._loaded = true; this.onload(); for (const c of this._children.slice()) c.load(); }
  onload() {}
  unload() { if (!this._loaded) return; this._loaded = false; for (const c of this._children.splice(0).reverse()) c.unload(); this.onunload(); }
  onunload() {}
  addChild(c) { this._children.push(c); if (this._loaded) c.load(); return c; }
  removeChild(c) { const i = this._children.indexOf(c); if (i >= 0) { this._children.splice(i, 1); c.unload(); } return c; }
  register(cb) { this._disp.push(cb); }
}
"#;

fn ctx() -> javascriptcore::Context {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let src = std::fs::read_to_string(root.join("ui/plugins/views.js")).unwrap();
    let c = javascriptcore::Context::new();
    c.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&c);
    c.evaluate(STUB);
    if let Some(e) = c.exception() { panic!("stub: {}", e.to_str()); }
    c.evaluate(&src);
    if let Some(e) = c.exception() { panic!("views.js did not load: {}", e.to_str()); }
    ev(&c, "var F = window.__osPluginViews({ Component: Component, Events: Events, installDom: function () {}, \
            mk: function () { return document.createElement('div'); }, setIcon: function () {}, app: function () { return null; }, \
            touch: function () {} }); var H = F.host; 0");
    c
}

fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() { panic!("{js}: {}", e.to_str()); }
    v
}

#[test]
fn the_main_container_has_a_loaded_component() {
    let c = ctx();
    assert_eq!(ev(&c, "String(H.mainRoot().getContainer() === H.mainRoot())"), "true");
    assert_eq!(ev(&c, "typeof H.mainRoot().getContainer().component.addChild"), "function");
    assert_eq!(ev(&c, "String(H.mainRoot().component._loaded)"), "true");
    // hover-editor's forContainer: f = leaf container; f.component.addChild(perWindow) -> loaded now
    assert_eq!(ev(&c, "var k = new Component(); var n = 0; k.onload = function () { n++; }; \
                       H.mainRoot().getContainer().component.addChild(k); String(k._loaded) + n"), "true1");
    assert_eq!(ev(&c, "String(H.mainRoot().component instanceof Component)"), "true");
}

#[test]
fn a_new_root_object_keeps_the_window_component() {
    let c = ctx();
    ev(&c, "var c0 = H.mainRoot().component; var r0 = H.mainRoot(); H.newRoot(); 0");
    assert_eq!(ev(&c, "String(H.mainRoot() !== r0)"), "true", "newRoot makes a new root object");
    assert_eq!(ev(&c, "String(H.mainRoot().component === c0)"), "true");
}

#[test]
fn a_detached_plugin_split_has_no_component() {
    let c = ctx();
    assert_eq!(ev(&c, "typeof new F.layout.WorkspaceSplit({}, 'vertical').component"), "undefined");
}
