// SPDX-License-Identifier: GPL-3.0-or-later
//! T2 0910-dev blocker plgi18nreal (hover), second error: hover-editor 0.11.31 "Open new Hover Editor" threw
//! "undefined is not an object (evaluating 'E.addEventListener')" (J12g [pi18r-err]
//! obsidian-hover-editor/main.js:14:24379). Its HoverEditor is `class extends $a(HoverPopover)` where $a's
//! constructor returns Object.setPrototypeOf(new Component, new.target.prototype): our HoverPopover
//! constructor never runs, then `this.hoverEl = createDiv(...)` and `let {hoverEl: E} = this`. Stock's
//! hoverEl / state are plain fields; ours were accessors over a record only the constructor made, so the
//! write was dropped. Runs the REAL ui/plugins/views.js factory in JavaScriptCore (the webview's engine).
//!
//! Positive: the mixin-built popover keeps the hoverEl / state it was given; hide() on it does not throw.
//! Negative: a non-element hoverEl write is still refused; a constructed popover keeps its own element.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

const STUB: &str = r#"
var window = this;
function Node() {} function Element() {} function HTMLElement() {}
HTMLElement.prototype.addEventListener = function () {};
HTMLElement.prototype.removeEventListener = function () {};
HTMLElement.prototype.nodeType = 1;
HTMLElement.prototype.remove = function () { this.removed = true; };
var document = { createElement: function (t) { var e = new HTMLElement(); e.tagName = t; return e; }, defaultView: this,
  addEventListener: function () {}, removeEventListener: function () {} };
function setTimeout() { return 0; } function clearTimeout() {}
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

// hover-editor's $a mixin, verbatim in shape: the base class constructor is skipped
const MIXIN: &str = "function $a(f) { var o = function () { return Object.setPrototypeOf(new Component, new.target.prototype); }; \
    o.prototype = f.prototype; return Object.setPrototypeOf(o, f); } \
  var HP = F.layout.HoverPopover; \
  class HE extends $a(HP) { constructor() { super(); this.hoverEl = document.createElement('div'); \
    this.state = F.PopoverState.Showing; } } 0";

fn ctx() -> javascriptcore::Context {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let src = std::fs::read_to_string(root.join("ui/plugins/views.js")).unwrap();
    let c = javascriptcore::Context::new();
    c.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    c.evaluate(STUB);
    if let Some(e) = c.exception() { panic!("stub: {}", e.to_str()); }
    c.evaluate(&src);
    if let Some(e) = c.exception() { panic!("views.js did not load: {}", e.to_str()); }
    ev(&c, "var F = window.__osPluginViews({ Component: Component, Events: Events, installDom: function () {}, \
            mk: function () { return document.createElement('div'); }, setIcon: function () {}, app: function () { return null; }, \
            touch: function () {} }); 0");
    ev(&c, MIXIN);
    c
}

fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() { panic!("{js}: {}", e.to_str()); }
    v
}

#[test]
fn a_mixin_built_popover_keeps_its_hover_el() {
    let c = ctx();
    ev(&c, "var h = new HE(); 0");
    assert_eq!(ev(&c, "String(h instanceof HP)"), "true");
    assert_eq!(ev(&c, "String(h.hoverEl instanceof HTMLElement)"), "true", "hoverEl write dropped");
    assert_eq!(ev(&c, "var E = h.hoverEl; typeof E.addEventListener"), "function");
    assert_eq!(ev(&c, "String(h.state)"), ev(&c, "String(F.PopoverState.Showing)"));
    ev(&c, "h.state = F.PopoverState.Shown; 0");
    assert_eq!(ev(&c, "String(h.state)"), ev(&c, "String(F.PopoverState.Shown)"));
    assert_eq!(ev(&c, "h.hide(); String(h.hoverEl.removed) + ':' + h.state"), format!("true:{}", ev(&c, "F.PopoverState.Hidden")));
}

#[test]
fn a_non_element_hover_el_is_refused() {
    let c = ctx();
    ev(&c, "var h = new HE(); var e0 = h.hoverEl; h.hoverEl = { notAnElement: 1 }; 0");
    assert_eq!(ev(&c, "String(h.hoverEl === e0)"), "true");
}

#[test]
fn a_constructed_popover_keeps_its_own_element() {
    let c = ctx();
    ev(&c, "var p = new HP(null, null, 0); 0");
    assert_eq!(ev(&c, "String(p.hoverEl instanceof HTMLElement)"), "true");
    assert_eq!(ev(&c, "String(p.state)"), ev(&c, "String(F.PopoverState.Showing)"));
}
