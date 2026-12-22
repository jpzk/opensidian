// SPDX-License-Identifier: GPL-3.0-or-later
//! PDF Mermaid print renderer: the REAL ui/pdfmermaid.js runs in JavaScriptCore
//! with a small text-measure stub. A leading `%%{init: ...}%%` directive must
//! still use our renderer, multiline labels must size their node instead of
//! keeping one fixed width, and edge labels must sit on their own plate.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

#[test]
fn init_directive_expands_nodes_and_plates_edge_labels() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let src = std::fs::read_to_string(root.join("ui/pdfmermaid.js")).unwrap();
    let c = javascriptcore::Context::new();
    let mock = r#"
var window = {};
var document = {
  createElement: function () {
    return {
      width: 0, height: 0, style: {}, textContent: "", parentNode: null,
      getContext: function () {
        return { font: "", measureText: function (t) { return { width: String(t).length * 8 }; } };
      },
      getBoundingClientRect: function () { return { width: String(this.textContent || "").length * 8 }; }
    };
  },
  body: { appendChild: function () {}, removeChild: function () {} }
};
"#;
    c.evaluate(mock);
    c.evaluate(&src);
    if let Some(e) = c.exception() {
        panic!("pdfmermaid.js did not load: {}", e.to_str());
    }
    let script = r##"(function () {
  var src = '%%{init: {"flowchart": {"useMaxWidth": false}, "themeVariables": {"fontSize": "12px"}}}%%\n' +
    'flowchart TD\n' +
    'P["Generazione P (parentale)<br/>Linee pure: autoimpollinandosi davano piante alte / basse"]\n' +
    'F1["Generazione F1<br/>Tutte alte"]\n' +
    'P -->|"Incrocio P"| F1';
  var s = window.PdfMermaid.render(src, false, '#8a5cf5');
  if (!s) return 'null';
  var rects = s.match(/<rect[^>]*fill="#e5e5e5"[^>]*>/g) || [];
  var widths = rects.map(function (r) { return parseFloat(/width="([0-9.]+)"/.exec(r)[1]); });
  return JSON.stringify({
    svg: s.slice(0, 4) === '<svg',
    rx: s.indexOf('rx="4"') >= 0,
    tall: s.indexOf('height="48"') < 0,
    plate: s.indexOf('fill="#f5f5f5"') > s.indexOf('stroke="#444444"'),
    quoted: s.indexOf('&quot;Incrocio') >= 0,
    widths: widths
  });
})()"##;
    let out = c.evaluate(script).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() {
        panic!("PdfMermaid.render failed: {}", e.to_str());
    }
    let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad result {out}: {e}"));
    assert_eq!(v["svg"], true, "a leading init directive still uses our renderer: {out}");
    assert_eq!(v["rx"], true, "node boxes keep the rounded print corners");
    assert_eq!(v["tall"], true, "the multiline source label grows its node height");
    assert_eq!(v["plate"], true, "the edge label plate is drawn after the edge line, covering it");
    assert_eq!(v["quoted"], false, "quoted edge labels print without their quote characters");
    let widths = v["widths"].as_array().unwrap();
    assert!(widths.len() >= 2, "both nodes are drawn: {out}");
    assert_ne!(widths[0], widths[1], "a longer node label widens its box instead of keeping one fixed width: {out}");
}
