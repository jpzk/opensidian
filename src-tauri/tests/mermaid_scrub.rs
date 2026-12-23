// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared Mermaid SVG scrubber: the REAL ui/mermaid-scrub.js runs in
//! JavaScriptCore with small DOM stubs. It drops scripts and foreign
//! elements, event handlers, external hrefs and external URL styles, removes
//! duplicate gantt date ticks, and the app both loads the shared file and uses
//! its toSvg entry point.

#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

#[test]
fn scrub_and_dedupe_gantt_remove_unsafe_content() {
    let src = std::fs::read_to_string(root().join("ui/mermaid-scrub.js")).unwrap();
    let c = javascriptcore::Context::new();
    c.evaluate("var window = {}; var document = { importNode: function (n) { imported = true; return n; } }; var imported = false;");
    c.evaluate(&src);
    if let Some(e) = c.exception() {
        panic!("mermaid-scrub.js did not load: {}", e.to_str());
    }
    let script = r##"(function () {
  var SVGNS = "http://www.w3.org/2000/svg";
  var SC = window.MermaidScrub;
  function attr(name, value) { return { name: name, value: value }; }
  function node(localName, ns, attrs, children) {
    var n = {
      localName: localName, namespaceURI: ns, attributes: attrs || [], children: children || [],
      parentNode: null, textContent: "",
      getAttribute: function (name) {
        for (var i = 0; i < this.attributes.length; i++) if (this.attributes[i].name === name) return this.attributes[i].value;
        return null;
      },
      removeAttribute: function (name) {
        this.attributes = this.attributes.filter(function (a) { return a.name !== name; });
      },
      setAttribute: function (name, value) {
        var found = false;
        for (var i = 0; i < this.attributes.length; i++) {
          if (this.attributes[i].name === name) { this.attributes[i].value = value; found = true; }
        }
        if (!found) this.attributes.push(attr(name, value));
      },
      remove: function () {
        if (!this.parentNode) return;
        var i = this.parentNode.children.indexOf(this);
        if (i >= 0) this.parentNode.children.splice(i, 1);
      }
    };
    (children || []).forEach(function (c) { c.parentNode = n; });
    return n;
  }
  function attrValue(n, name) {
    for (var i = 0; i < n.attributes.length; i++) if (n.attributes[i].name === name) return n.attributes[i].value;
    return null;
  }
  var badScript = node("script", SVGNS, [], []);
  var foreign = node("div", "http://www.w3.org/1999/xhtml", [], []);
  var shape = node("rect", SVGNS, [
    attr("onclick", "alert(1)"), attr("href", "https://evil.test/x"),
    attr("xlink:href", "#ok"), attr("style", "fill:url(https://evil.test/a.png);stroke:red")
  ], []);
  var style = node("style", SVGNS, [], []);
  style.textContent = "@import url(https://evil.test/a.css); rect { fill: red }";
  var root = node("g", SVGNS, [], [badScript, foreign, shape, style]);
  var cleaned = SC.scrub(root);
  var scrubResult = {
    children: cleaned.children.length,
    onclick: attrValue(shape, "onclick"),
    href: attrValue(shape, "href"),
    fragment: attrValue(shape, "xlink:href"),
    style: attrValue(shape, "style"),
    css: style.textContent
  };

  var labels = ["2026-01-01", "2026-01-01", "2026-01-02", "2026-01-02", "2026-01-02", "2026-01-03"];
  var ticks = labels.map(function (lb) {
    var t = {
      querySelector: function () { return { textContent: lb }; },
      parentNode: { removeChild: function (x) { x._gone = true; } }
    };
    return t;
  });
  var grid = { querySelectorAll: function () { return ticks.filter(function (t) { return !t._gone; }); } };
  var groot = {
    getAttribute: function (k) { return k === "aria-roledescription" ? "gantt" : null; },
    querySelectorAll: function () { return [grid]; }
  };
  var deduped = SC.dedupeGantt(groot);
  var kept = [0, 1, 2, 3, 4, 5].filter(function (i) { return !ticks[i]._gone; }).length;

  var docEl = node("svg", SVGNS, [attr("onload", "alert(1)"), attr("href", "https://evil.test")], [node("script", SVGNS, [], [])]);
  var DOCPARSER = function () {};
  DOCPARSER.prototype.parseFromString = function () {
    return { documentElement: docEl, querySelector: function () { return null; } };
  };
  DOMParser = DOCPARSER;
  var svg = SC.toSvg("<svg/>");
  var toSvgResult = {
    imported: imported,
    onload: attrValue(svg, "onload"),
    href: attrValue(svg, "href"),
    scriptChildren: svg.children.length
  };
  return JSON.stringify({ scrub: scrubResult, dedupe: { same: deduped === groot, kept: kept }, toSvg: toSvgResult });
})()"##;
    let out = c.evaluate(script).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() {
        panic!("mermaid scrub cases threw: {}\n{out}", e.to_str());
    }
    let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad result {out}: {e}"));
    assert_eq!(v["scrub"]["children"], 2, "script and foreign elements are removed: {out}");
    assert!(v["scrub"]["onclick"].is_null(), "event handlers are removed: {out}");
    assert!(v["scrub"]["href"].is_null(), "external hrefs are removed: {out}");
    assert_eq!(v["scrub"]["fragment"], "#ok", "same-document fragments stay: {out}");
    let st = v["scrub"]["style"].as_str().unwrap_or("");
    assert!(!st.contains("url(") && st.contains("stroke:red"), "external URL styles are neutralised: {out}");
    let css = v["scrub"]["css"].as_str().unwrap_or("");
    assert!(!css.contains("@import") && !css.contains("url("), "style text drops imports and external URLs: {out}");
    assert_eq!(v["dedupe"]["same"], true, "dedupeGantt returns its input: {out}");
    assert_eq!(v["dedupe"]["kept"], 3, "duplicate gantt date ticks are removed: {out}");
    assert_eq!(v["toSvg"]["imported"], true, "the scrubbed tree is imported, not reused: {out}");
    assert!(v["toSvg"]["onload"].is_null() && v["toSvg"]["href"].is_null(), "root handlers and hrefs are removed: {out}");
    assert_eq!(v["toSvg"]["scriptChildren"], 0, "root scripts are removed: {out}");
}

#[test]
fn app_and_print_page_share_the_scrubber() {
    let merm = std::fs::read_to_string(root().join("ui/mermaid.js")).unwrap();
    assert!(merm.contains("window.MermaidScrub.toSvg"), "ui/mermaid.js uses the shared scrubber");
    assert!(!merm.contains("function dedupeGantt"), "ui/mermaid.js does not carry a second gantt dedupe copy");
    let html = std::fs::read_to_string(root().join("ui/index.html")).unwrap();
    let scrub = html.find("mermaid-scrub.js").expect("index.html loads mermaid-scrub.js");
    let app = html.find("script src=\"mermaid.js\"").expect("index.html loads mermaid.js");
    assert!(scrub < app, "mermaid-scrub.js loads before mermaid.js");
}
