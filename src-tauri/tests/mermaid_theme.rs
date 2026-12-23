// SPDX-License-Identifier: GPL-3.0-or-later
//! Mermaid theme bridge: the REAL ui/mermaid-theme.js runs in JavaScriptCore
//! with a small DOM stub. CSS Color 4 expressions resolve through the browser
//! first, the accent drives gantt bars and pie colours instead of literals,
//! an unparseable value falls back safely, and the colour probe never stays
//! attached to the document.

#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

#[test]
fn theme_vars_resolve_css_values_use_the_accent_and_remove_the_probe() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let src = std::fs::read_to_string(root.join("ui/mermaid-theme.js")).unwrap();
    let c = javascriptcore::Context::new();
    let stub = r##"
var css = {
  "--background-primary": "#1e1e1e",
  "--background-secondary": "#262626",
  "--text-normal": "#dadada",
  "--background-modifier-border": "#363636",
  "--interactive-accent": "color-mix(in srgb, red 50%, blue)",
  "--text-on-accent": "#fafafa",
  "--color-blue": "#086ddd",
  "--color-red": "#fb464c",
  "--font-text": "Inter"
};
function validColor(v) {
  v = String(v || "");
  return !!(v && /^(#|rgb|hsl|color-mix|oklch)/i.test(v)) && v !== "url(javascript:1)";
}
function resolveColor(v) {
  if (/^color-mix/i.test(v)) return "rgb(224, 74, 58)";
  if (/^oklch/i.test(v)) return "rgb(137, 88, 245)";
  return v;
}
function makeEl(tag) {
  var el = {
    tagName: String(tag).toUpperCase(), attributes: {}, parentNode: null,
    textContent: "", children: [], style: {},
    setAttribute: function (k, v) { this.attributes[k] = v; }
  };
  Object.defineProperty(el.style, "color", {
    get: function () { return this._color || ""; },
    set: function (v) { this._color = validColor(v) ? v : ""; }
  });
  if (el.tagName === "CANVAS") {
    el.width = el.height = 0;
    el.getContext = function () { return { fillStyle: "" }; };
  }
  return el;
}
var attachCount = 0;
var body = {
  classList: { contains: function (c) { return c === "theme-dark"; } },
  children: [],
  appendChild: function (n) { attachCount++; n.parentNode = body; body.children.push(n); },
  removeChild: function (n) {
    var i = body.children.indexOf(n);
    if (i >= 0) body.children.splice(i, 1);
    n.parentNode = null;
  }
};
var document = {
  body: body,
  documentElement: body,
  createElement: makeEl
};
function getComputedStyle(node) {
  if (node === body) {
    return { getPropertyValue: function (name) { return css[name] || ""; } };
  }
  return { color: resolveColor(String(node.style.color || "")) };
}
var window = {};
"##;
    c.evaluate(stub);
    c.evaluate(&src);
    if let Some(e) = c.exception() {
        panic!("mermaid-theme.js did not load: {}", e.to_str());
    }
    let script = r##"(function () {
  var MT = window.MermaidTheme;
  var t = MT.vars();
  var attachFirst = attachCount;
  var first = {
    dark: t.dark,
    accentBar: t.vars.taskBkgColor,
    accentBorder: t.vars.activeTaskBorderColor,
    onAccent: t.vars.taskTextColor,
    pie6: t.vars.pie6,
    pie1: t.vars.pie1,
    pieCount: t.vars.pie12 ? 12 : 0,
    probeGone: document.body.children.length === 0
  };
  css["--interactive-accent"] = "url(javascript:1)";
  var bad = MT.vars();
  var attachSecond = attachCount - attachFirst;
  var second = {
    fallbackBar: bad.vars.taskBkgColor,
    fallbackPie6: bad.vars.pie6,
    probeGone: document.body.children.length === 0
  };
  var oklch = MT.cssColor("oklch(0.6 0.2 300)", "#000000");
  return JSON.stringify({ first: first, second: second, oklch: oklch, attachFirst: attachFirst, attachSecond: attachSecond, attachSingle: attachCount - attachFirst - attachSecond });
})()"##;
    let out = c.evaluate(script).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() {
        panic!("mermaid theme cases threw: {}\n{out}", e.to_str());
    }
    let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad result {out}: {e}"));
    assert_eq!(v["first"]["dark"], true, "{out}");
    assert_eq!(v["first"]["accentBar"], "rgb(224, 74, 58)", "gantt bars follow the resolved accent: {out}");
    assert_eq!(v["first"]["accentBorder"], "rgb(224, 74, 58)", "active gantt border follows the accent: {out}");
    assert_eq!(v["first"]["onAccent"], "#fafafa", "gantt text uses the theme on-accent colour: {out}");
    assert_eq!(v["first"]["pie6"], "rgb(224, 74, 58)", "pie palette uses the accent: {out}");
    assert_eq!(v["first"]["pie1"], "#086ddd", "pie palette reads theme colours: {out}");
    assert_eq!(v["first"]["pieCount"], 12, "pie palette has 12 slices: {out}");
    assert_eq!(v["first"]["probeGone"], true, "the colour probe is removed after resolving: {out}");
    assert_eq!(v["second"]["fallbackBar"], "#8a5cf5", "unparseable accent falls back safely: {out}");
    assert_eq!(v["second"]["fallbackPie6"], "#8a5cf5", "unparseable accent falls back in the pie palette too: {out}");
    assert_eq!(v["second"]["probeGone"], true, "the probe is removed on the error path too: {out}");
    assert_eq!(v["oklch"], "rgb(137, 88, 245)", "CSS Color 4 expressions resolve through the browser: {out}");
    assert_eq!(v["attachFirst"], 1, "themeVars attaches one probe for all colours: {out}");
    assert_eq!(v["attachSecond"], 1, "the second themeVars call also attaches one probe: {out}");
    assert_eq!(v["attachSingle"], 1, "a direct cssColor call attaches and removes one probe: {out}");
}
