// SPDX-License-Identifier: GPL-3.0-or-later
//! PDF Mermaid print renderer: the REAL ui/pdfmermaid.js runs in JavaScriptCore
//! with a small text-measure stub. A leading `%%{init: ...}%%` directive must
//! still use our renderer, multiline labels must size their node instead of
//! keeping one fixed width, and edge labels must sit on their own plate. ER
//! entities must use the print table look: rounded corners, and attribute
//! cells that wrap at a fixed width instead of stretching the entity.

#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn mermaid_context() -> javascriptcore::Context {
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
    c
}

#[test]
fn init_directive_expands_nodes_and_plates_edge_labels() {
    let c = mermaid_context();
    let script = r##"(function () {
  var src = '%%{init: {"flowchart": {"useMaxWidth": false}, "themeVariables": {"fontSize": "12px"}}}%%\n' +
    'flowchart TD\n' +
    'P["Generazione P (parentale)<br/>Linee pure: autoimpollinandosi davano piante alte / basse"]\n' +
    'F1["Generazione F1<br/>Tutte alte"]\n' +
    'P -->|"Incrocio P"| F1';
  var s = window.PdfMermaid.render(src, false, '#8a5cf5');
  if (!s) return 'null';
  var rects = s.match(/<rect[^>]*fill="#f6f6f6"[^>]*>/g) || [];
  var widths = rects.map(function (r) { return parseFloat(/width="([0-9.]+)"/.exec(r)[1]); });
  return JSON.stringify({
    svg: s.slice(0, 4) === '<svg',
    rx: s.indexOf('rx="4"') >= 0,
    tall: s.indexOf('height="48"') < 0,
    plate: s.lastIndexOf('fill="#ffffff"') > s.indexOf('stroke="#222222"'),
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

#[test]
fn er_entities_get_rounded_corners_like_the_print_tables() {
    let c = mermaid_context();
    let script = r##"(function () {
  var s = window.PdfMermaid.render(
    'erDiagram\n  NOTA ||--o{ ALLEGATO : contiene\n  NOTA {\n    string titolo\n    string contenuto\n  }\n' +
    '  ALLEGATO {\n    string nome\n    string tipo\n  }', false, '#8a5cf5');
  if (!s) return 'null';
  return JSON.stringify({
    frame: /<rect[^>]*height="102" rx="4" fill="#f6f6f6"/.test(s),
    plainRows: s.indexOf('dy="17.5"') < 0,
    rowRule: /M8 80 L[0-9.]+ 80/.test(s)
  });
})()"##;
    let out = c.evaluate(script).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() {
        panic!("PdfMermaid.render failed: {}", e.to_str());
    }
    let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad result {out}: {e}"));
    assert_eq!(v["frame"], true, "the entity frame is a rounded rect like the print tables, not a square box: {out}");
    assert_eq!(v["plainRows"], true, "short attributes keep the single-line table rows: {out}");
    assert_eq!(v["rowRule"], true, "row rules keep the 30px table rhythm for single-line rows: {out}");
}

#[test]
fn er_long_attribute_cells_wrap_and_cap_the_entity_width() {
    let c = mermaid_context();
    let script = r##"(function () {
  var s = window.PdfMermaid.render(
    'erDiagram\n  NOTA {\n    string un attributo davvero molto lungo che deve andare a capo\n  }', false, '#8a5cf5');
  if (!s) return 'null';
  var rect = /<rect[^>]*rx="4" fill="#f6f6f6"/.exec(s);
  var w = rect ? parseFloat(/width="([0-9.]+)"/.exec(rect[0])[1]) : 0;
  var h = rect ? parseFloat(/height="([0-9.]+)"/.exec(rect[0])[1]) : 0;
  var breaks = (s.match(/<tspan[^>]*dy="17\.5"/g) || []).length;
  return JSON.stringify({
    w: w, h: h, breaks: breaks,
    first: s.indexOf('>un attributo<') >= 0,
    last: s.indexOf('>andare a capo<') >= 0,
    headerRule: s.indexOf('M8 50 L') >= 0
  });
})()"##;
    let out = c.evaluate(script).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() {
        panic!("PdfMermaid.render failed: {}", e.to_str());
    }
    let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad result {out}: {e}"));
    let w = v["w"].as_f64().unwrap();
    let h = v["h"].as_f64().unwrap();
    assert!(w > 120.0 && w <= 260.0, "a long attribute wraps and caps the entity width instead of stretching it over the page column (width {w}): {out}");
    assert!(h > 102.0, "wrapped lines grow the entity height above the two-row frame (height {h}): {out}");
    assert!(v["breaks"].as_u64().unwrap() >= 2, "each wrapped continuation line carries its own dy advance: {out}");
    assert_eq!(v["first"], true, "the first wrapped line is kept: {out}");
    assert_eq!(v["last"], true, "the last wrapped line is kept: {out}");
    assert_eq!(v["headerRule"], true, "the header rule stays at the fixed header height: {out}");
}

#[test]
fn c4_relationship_labels_draw_each_wrapped_line_once() {
    let c = mermaid_context();
    let script = r##"(function () {
  var s = window.PdfMermaid.render(
    'C4Context\n Person(user, "User", "A user")\n System(sys, "System", "The system")\n Rel(user, sys, "Uses a very long relationship label that needs wrapping")',
    false, '#8a5cf5');
  if (!s) return 'null';
  var re = /<text[^>]*font-size="9\.44"[^>]*>([\s\S]*?)<\/text>/g, m, labels = [];
  while ((m = re.exec(s))) labels.push(m[1].replace(/<[^>]+>/g, ''));
  return JSON.stringify({ labels: labels });
})()"##;
    let out = c.evaluate(script).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() {
        panic!("PdfMermaid.render failed: {}", e.to_str());
    }
    let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad result {out}: {e}"));
    let labels = v["labels"].as_array().unwrap();
    assert!(labels.len() >= 2, "a long C4 relationship label wraps onto several lines: {out}");
    let mut seen = std::collections::BTreeSet::new();
    for l in labels {
        let t = l.as_str().unwrap().to_string();
        assert!(seen.insert(t.clone()), "each C4 label line is drawn exactly once, not twice: {t}");
    }
}

#[test]
fn pie_gantt_and_timeline_pick_readable_text_and_neutral_colours() {
    let c = mermaid_context();
    let script = r##"(function () {
  var pieN = window.PdfMermaid.render('pie\n "Dogs" : 3\n "Cats" : 2', true, '#8a5cf5') || '';
  var reP = /<text[^>]*font-size="14"[^>]*>([\s\S]*?)<\/text>/g, mP, pieText = [], pt;
  while ((mP = reP.exec(pieN))) {
    pt = mP[1].replace(/<[^>]+>/g, '');
    if (/^[0-9]+%$/.test(pt)) pieText.push({ t: pt, fill: /fill="([^"]+)"/.exec(mP[0])[1] });
  }
  var ganttL = window.PdfMermaid.render('gantt\n dateFormat YYYY-MM-DD\n Task A :a1, 2026-01-01, 3d', false, '#ffee00') || '';
  var reG = /<text[^>]*font-size="10\.67"[^>]*>[\s\S]*?Task A[\s\S]*?<\/text>/.exec(ganttL);
  var ganttFill = reG ? /fill="([^"]+)"/.exec(reG[0])[1] : '';
  var tlN = window.PdfMermaid.render('timeline\n title History\n 2020 : Event A\n 2021 : Event B', true, '#8a5cf5') || '';
  var tlC = window.PdfMermaid.render('timeline\n title History\n 2020 : Event A\n 2021 : Event B', false, '#8a5cf5') || '';
  return JSON.stringify({
    pieText: pieText, ganttFill: ganttFill,
    neutralTimeline: tlN.indexOf('#086ddd') < 0 && tlN.indexOf('#666666') >= 0,
    colourTimeline: tlC.indexOf('#086ddd') >= 0
  });
})()"##;
    let out = c.evaluate(script).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() {
        panic!("PdfMermaid.render failed: {}", e.to_str());
    }
    let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad result {out}: {e}"));
    let pts = v["pieText"].as_array().unwrap();
    assert_eq!(pts.len(), 2, "both pie percentages are drawn: {out}");
    assert_eq!(pts[0]["fill"], "#ffffff", "the dark neutral slice gets white text: {out}");
    assert_eq!(pts[1]["fill"], "#222222", "the lighter neutral slice gets dark text: {out}");
    assert_eq!(v["ganttFill"], "#222222", "a light accent bar gets dark task text instead of white: {out}");
    assert_eq!(v["neutralTimeline"], true, "neutral colors replace the timeline palette with greys: {out}");
    assert_eq!(v["colourTimeline"], true, "non-neutral timeline keeps its colour palette: {out}");
}

#[test]
fn flowchart_label_breaks_advance_the_next_tspan_not_an_empty_one() {
    let c = mermaid_context();
    let script = r##"(function () {
  var src = '%%{init: {"flowchart": {"useMaxWidth": false}, "themeVariables": {"fontSize": "12px"}}}%%\n' +
    'flowchart TD\n' +
    'P["Generazione P (parentale)<br/>Linee pure: autoimpollinandosi davano piante alte / basse"]\n' +
    'F1["Generazione F1<br/>Tutte alte"]\n' +
    'F2["Generazione F2<br/>Alte 3/4, basse 1/4<br/>Proporzione 3:1"]\n' +
    'P -->|"Incrocio P"| F1\n' +
    'F1 -->|"Incrocio F1"| F2';
  var s = window.PdfMermaid.render(src, false, '#8a5cf5');
  if (!s) return 'null';
  var open = /<svg[^>]*>/.exec(s)[0];
  var empty = /<tspan[^>]*><\/tspan>/.test(s);
  var printed = /<tspan[^>]*>[^<]*autoimpollinandosi/.test(s) && /<tspan[^>]*>[^<]*Proporzione 3:1/.test(s);
  var continuation = [];
  var re = /<tspan([^>]*)>([^<]*)<\/tspan>/g, m;
  while ((m = re.exec(s))) {
    if (/Linee pure|autoimpollinandosi|Tutte alte|Alte 3\/4|Proporzione 3:1/.test(m[2])) {
      continuation.push({ t: m[2], pos: / x="[0-9.]+"/.test(m[1]) && / dy="[0-9.]+"/.test(m[1]) });
    }
  }
  return JSON.stringify({ open: open, empty: empty, printed: printed, continuation: continuation });
})()"##;
    let out = c.evaluate(script).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() {
        panic!("PdfMermaid.render failed: {}", e.to_str());
    }
    let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad result {out}: {e}"));
    assert_eq!(v["empty"], false, "breaks must not emit empty <tspan> elements WebKit ignores: {out}");
    assert_eq!(v["printed"], true, "all broken label lines are present in the SVG: {out}");
    let cont = v["continuation"].as_array().unwrap();
    assert!(!cont.is_empty(), "continuation lines were found: {out}");
    for item in cont {
        assert_eq!(item["pos"], true, "each continuation line starts at an absolute x with a dy on its own tspan: {item}");
    }
    let open = v["open"].as_str().unwrap_or_default();
    assert!(!open.contains("display:"), "the root <svg> must not pin display:block inline, or center-mermaid's stylesheet cannot apply: {open}");
    assert!(open.contains("overflow:visible"), "long labels may overflow their viewBox as before: {open}");
}

#[test]
fn flowchart_arrows_match_their_paths_node_edges_and_local_self_loops() {
    let c = mermaid_context();
    let script = r##"(function () {
  function check(name, src, loopSide) {
    var s = window.PdfMermaid.render(src, false, '#8a5cf5');
    if (!s) return [name + ': render returned null'];
    if (/NaN|undefined/.test(s)) return [name + ': non-finite coordinate'];
    var errs = [];
    var numsOf = function (d) { return d.match(/-?\d+(?:\.\d+)?/g).map(Number); };
    var edges = [], m, re = /<path d="([^"]+)" fill="none" stroke="#222222"/g;
    while ((m = re.exec(s))) {
      var n = numsOf(m[1]);
      edges.push({ nums: n, ex: n[n.length - 2], ey: n[n.length - 1] });
    }
    var arrows = []; re = /<path d="([^"]+)" fill="#222222"\/>/g;
    while ((m = re.exec(s))) {
      var a = numsOf(m[1]);
      arrows.push({
        tip: { x: a[0], y: a[1] },
        base: { x: (a[2] + a[4]) / 2, y: (a[3] + a[5]) / 2 }
      });
    }
    var nodes = [];
    re = /<rect ([^>]*)fill="#f6f6f6"[^>]*\/>/g;
    while ((m = re.exec(s))) {
      nodes.push({
        kind: 'rect',
        x: parseFloat(/x="([^"]+)"/.exec(m[1])[1]),
        y: parseFloat(/y="([^"]+)"/.exec(m[1])[1]),
        w: parseFloat(/width="([^"]+)"/.exec(m[1])[1]),
        h: parseFloat(/height="([^"]+)"/.exec(m[1])[1])
      });
    }
    re = /<circle ([^>]*)fill="#f6f6f6"[^>]*\/>/g;
    while ((m = re.exec(s))) {
      nodes.push({
        kind: 'circle',
        cx: parseFloat(/cx="([^"]+)"/.exec(m[1])[1]),
        cy: parseFloat(/cy="([^"]+)"/.exec(m[1])[1]),
        r: parseFloat(/r="([^"]+)"/.exec(m[1])[1])
      });
    }
    re = /<path d="([^"]+)" fill="#f6f6f6"[^>]*\/>/g;
    while ((m = re.exec(s))) {
      var q = numsOf(m[1]);
      var xs = [q[0], q[2], q[4], q[6]], ys = [q[1], q[3], q[5], q[7]];
      var minx = Math.min.apply(null, xs), maxx = Math.max.apply(null, xs);
      var miny = Math.min.apply(null, ys), maxy = Math.max.apply(null, ys);
      nodes.push({
        kind: 'diamond',
        cx: (minx + maxx) / 2, cy: (miny + maxy) / 2,
        hw: (maxx - minx) / 2, hh: (maxy - miny) / 2
      });
    }
    function touches(node, p) {
      var tol = 0.12;
      if (node.kind === 'rect') {
        return ((Math.abs(p.x - node.x) < tol || Math.abs(p.x - (node.x + node.w)) < tol) &&
                p.y >= node.y - tol && p.y <= node.y + node.h + tol) ||
               ((Math.abs(p.y - node.y) < tol || Math.abs(p.y - (node.y + node.h)) < tol) &&
                p.x >= node.x - tol && p.x <= node.x + node.w + tol);
      }
      if (node.kind === 'circle') {
        var dx = p.x - node.cx, dy = p.y - node.cy;
        return Math.abs(Math.sqrt(dx * dx + dy * dy) - node.r) < tol;
      }
      return Math.abs(Math.abs((p.x - node.cx) / node.hw) + Math.abs((p.y - node.cy) / node.hh) - 1) < 0.01;
    }
    function nodeAt(p) {
      for (var k = 0; k < nodes.length; k++) if (touches(nodes[k], p)) return nodes[k];
      return null;
    }
    var attached = 0;
    for (var i = 0; i < arrows.length; i++) {
      var ar = arrows[i], vx = ar.tip.x - ar.base.x, vy = ar.tip.y - ar.base.y;
      var vl = Math.sqrt(vx * vx + vy * vy);
      var want = { x: ar.tip.x - 7 * (vx / vl), y: ar.tip.y - 7 * (vy / vl) };
      var near = null, best = 1e9;
      for (var j = 0; j < edges.length; j++) {
        var dd = Math.hypot(edges[j].ex - want.x, edges[j].ey - want.y);
        if (dd < best) { best = dd; near = edges[j]; }
      }
      if (best > 0.05) errs.push(name + ': arrow ' + i + ' points away from or is detached from its path (' + best.toFixed(2) + ')');
      else attached++;
      if (!nodeAt(ar.tip)) errs.push(name + ': arrow ' + i + ' tip is not on a node boundary');
      if (near && Math.hypot(near.nums[0] - near.ex, near.nums[1] - near.ey) < 40) {
        var node = nodeAt(ar.tip);
        if (node) {
          var even = near.nums.filter(function (_, k) { return k % 2 === 0; });
          var odd = near.nums.filter(function (_, k) { return k % 2 === 1; });
          var maxX = Math.max.apply(null, even), maxY = Math.max.apply(null, odd);
          if (loopSide === 'right') {
            var right = node.kind === 'circle' ? node.cx + node.r : node.x + node.w;
            if (maxX > right + 30) errs.push(name + ': self-loop stretches to x=' + maxX + ' past node right ' + right);
          } else {
            var bottom = node.kind === 'circle' ? node.cy + node.r : node.y + node.h;
            if (maxY > bottom + 30) errs.push(name + ': self-loop stretches to y=' + maxY + ' past node bottom ' + bottom);
          }
        }
      }
    }
    if (!arrows.length || attached !== arrows.length) errs.push(name + ': attached ' + attached + '/' + arrows.length);
    return errs;
  }
  var td = 'flowchart TD\n' +
    'A((Start)) --> B{"Scelta"}\n' +
    'A --> A\n' +
    'B -->|"Sì"| C["Esito"]\n' +
    'B -->|"No"| D["Riprova"]\n' +
    'C --> E["Fine"]\n' +
    'C --> E\n' +
    'C --> C\n' +
    'D -->|"Torna"| B';
  var lr = 'flowchart LR\n' +
    'A((Start)) --> B{"Scelta"}\n' +
    'B -->|"Sì"| C["Esito"]\n' +
    'B -->|"No"| D["Riprova"]\n' +
    'C --> E["Fine"]\n' +
    'C --> C\n' +
    'D -->|"Torna"| B';
  var errs = check('TD', td, 'right').concat(check('LR', lr, 'bottom'));
  return JSON.stringify({ errors: errs });
})()"##;
    let out = c.evaluate(script).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() {
        panic!("PdfMermaid.render failed: {}", e.to_str());
    }
    let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad result {out}: {e}"));
    let errors = v["errors"].as_array().unwrap();
    assert!(errors.is_empty(), "every arrowhead must lie on its own path and node boundary: {out}");
}

#[test]
fn every_supported_diagram_type_renders_clean_svg() {
    let c = mermaid_context();
    let cases: Vec<(&str, &str)> = vec![
        ("flowchart", "flowchart TD\nA[\"Start\"] --> B[\"Fine\"]"),
        ("state", "stateDiagram-v2\n[*] --> Idle\nIdle --> Run: start\nRun --> [*]"),
        ("class", "classDiagram\nclass A {\n  +x: int\n}\nclass B\nA --> B"),
        ("er", "erDiagram\nNOTA ||--o{ ALLEGATO : contiene\nNOTA {\n  string titolo\n}\nALLEGATO {\n  string nome\n}"),
        ("gantt", "gantt\n dateFormat YYYY-MM-DD\n title Plan\n section Work\n Task A :a1, 2026-01-01, 3d\n Task B :after a1, 2d"),
        ("pie", "pie title Pets\n \"Dogs\" : 3\n \"Cats\" : 2"),
        ("sequence", "sequenceDiagram\n Alice->>Bob: Hello\n Bob-->>Alice: Hi"),
        ("mindmap", "mindmap\n root((Root))\n  Child A\n  Child B"),
        ("journey", "journey\n title Day\n section Work\n Task: 5: Me"),
        ("timeline", "timeline\n title History\n 2020 : Event A\n 2021 : Event B"),
        ("requirement", "requirementDiagram\n requirement R1 {\n id: 1\n text: Must work\n }\n element E1 {\n type: node\n }\n R1 - satisfies -> E1"),
        ("quadrant", "quadrantChart\n title Q\n x-axis Low --> High\n y-axis Low --> High\n quadrant-1 Top\n A: [0.3, 0.8]"),
        ("cynefin", "cynefin\n title C\n clear\n \"Known\"\n"),
        ("sankey", "sankey-beta\n A,B,10\n B,C,5"),
        ("xychart", "xychart-beta\n title \"Sales\"\n x-axis [jan, feb]\n y-axis \"S\" 0 --> 10\n line [2, 6]"),
        ("packet", "packet-beta\n title P\n 0-15: \"Source Port\""),
        ("railroad", "railroad\nA = sequence(terminal(\"A\"), choice(terminal(\"B\"), terminal(\"C\")))"),
        ("gitGraph", "gitGraph\n commit id: \"a\"\n branch dev\n commit\n checkout main\n merge dev"),
        ("C4", "C4Context\n Person(user, \"User\", \"A user\")\n System(sys, \"System\", \"The system\")\n Rel(user, sys, \"Uses\")"),
        ("block", "block-beta\n columns 2\n a[\"A\"] b[\"B\"]\n a --> b"),
        ("architecture", "architecture-beta\n group api(cloud)[API]\n service db(database)[DB] in api\n service web(server)[Web] in api\n web:R --> L:db"),
        ("treeView", "treeView\nroot\n  child"),
    ];
    let js_cases = serde_json::to_string(&cases).unwrap();
    let template = r##"(function () {
  var cases = __CASES__;
  var bad = [];
  for (var i = 0; i < cases.length; i++) {
    var name = cases[i][0], src = cases[i][1];
    for (var m = 0; m < 2; m++) {
      var s = null;
      try { s = window.PdfMermaid.render(src, m === 1, '#8a5cf5'); } catch (e) { s = 'THREW ' + e; }
      if (typeof s !== 'string' || s.slice(0, 4) !== '<svg') { bad.push(name + (m ? ' (neutral)' : '') + ': no svg (' + String(s).slice(0, 60) + ')'); continue; }
      if (/<script|foreignObject|javascript:|onload=|onclick=/i.test(s)) bad.push(name + (m ? ' (neutral)' : '') + ': unsafe output');
    }
  }
  return JSON.stringify({ errors: bad });
})()"##;
    let script = template.replace("__CASES__", &js_cases);
    let out = c.evaluate(&script).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() {
        panic!("PdfMermaid.render failed: {}", e.to_str());
    }
    let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad result {out}: {e}"));
    let errors = v["errors"].as_array().unwrap();
    assert!(errors.is_empty(), "every supported diagram type must render clean SVG: {out}");
}

#[test]
fn packet_keeps_both_fields_and_gantt_keeps_tasks_without_sections() {
    let c = mermaid_context();
    let script = r##"(function () {
  var packet = window.PdfMermaid.render(
    'packet-beta\n title P\n 0-15: "Source Port"\n 16-31: "Dest Port"', false, '#8a5cf5') || '';
  var gantt = window.PdfMermaid.render(
    'gantt\n dateFormat YYYY-MM-DD\n Task A :a1, 2026-01-01, 3d', false, '#8a5cf5') || '';
  var pie0 = window.PdfMermaid.render('pie\n "A" : 0', false, '#8a5cf5');
  return JSON.stringify({
    packetSvg: packet.slice(0, 4) === '<svg',
    packetSource: packet.indexOf('Source Port') >= 0,
    packetDest: packet.indexOf('Dest Port') >= 0,
    packetRects: (packet.match(/<rect[^>]*width="446"/g) || []).length,
    ganttSvg: gantt.slice(0, 4) === '<svg',
    ganttTask: gantt.indexOf('Task A') >= 0,
    pieZero: pie0 === null
  });
})()"##;
    let out = c.evaluate(script).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() {
        panic!("PdfMermaid.render failed: {}", e.to_str());
    }
    let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad result {out}: {e}"));
    assert_eq!(v["packetSvg"], true, "a two-field packet uses our renderer: {out}");
    assert_eq!(v["packetSource"], true, "the first packet field keeps its label: {out}");
    assert_eq!(v["packetDest"], true, "the second packet field is not dropped on the last row: {out}");
    assert!(v["packetRects"].as_u64().unwrap() >= 2, "both packet chunks get their own box: {out}");
    assert_eq!(v["ganttSvg"], true, "a gantt without sections still uses our renderer: {out}");
    assert_eq!(v["ganttTask"], true, "tasks before any section are drawn with an implicit group: {out}");
    assert_eq!(v["pieZero"], true, "a zero-total pie falls back instead of emitting NaN coordinates: {out}");
}
