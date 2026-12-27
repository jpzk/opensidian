// SPDX-License-Identifier: GPL-3.0-or-later
//! editordos (harness phase 968, case images: 20000 vault images, their folder expanded in the explorer): the census
//! tokens [pdfrow:] / [imgrow:] are rebuilt on EVERY title publish. They used to read the layout of every explorer file
//! row (getClientRects, before even testing the extension) and list every laid-out row, on screen or scrolled away: on
//! the 20000-image vault ~20000 x 2 rect reads and a ~520 KB window title per publish, which starved the switcher and
//! the note open (box E5a-c: 3.3-3.5 s against the 2 s budget, at idle).
//!
//! The guard: ui/main.js treeRowsOnScreen tests the path first and binary-searches the laid-out rows against #tree's
//! box, so a publish costs O(log n + rows on screen) layout reads and lists only what is on screen. Runs the REAL
//! treeRowsOnScreen / pdfvTok / imgvTok out of ui/main.js (sliced by name, as tests/basesui.rs) in JavaScriptCore
//! over a counted DOM stand-in: rows 24 px tall stacked in a 600 px tall #tree, scrolled anywhere.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn read(rel: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// Source of a top-level `function NAME(` / `async function NAME(` in `src`: brace-matched, skipping braces inside
/// strings, template literals, // and /* */ comments (the same slicer as tests/qsenter.rs).
fn func(src: &str, name: &str) -> String {
    let start = [format!("\nasync function {name}("), format!("\nfunction {name}(")]
        .iter().filter_map(|h| src.find(h.as_str())).min().unwrap_or_else(|| panic!("{name} not in ui/main.js")) + 1;
    let b = src.as_bytes();
    let (mut i, mut depth, mut q, mut seen) = (start, 0i32, 0u8, false);
    while i < b.len() {
        let c = b[i];
        if q != 0 {
            if c == b'\\' { i += 2; continue; }
            if c == q { q = 0; }
        } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' { i += 1; }
            continue;
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') { i += 1; }
            i += 2;
            continue;
        } else if c == b'"' || c == b'\'' || c == b'`' {
            q = c;
        } else if c == b'{' {
            depth += 1; seen = true;
        } else if c == b'}' {
            depth -= 1;
            if seen && depth == 0 { return src[start..=i].to_string(); }
        }
        i += 1;
    }
    panic!("unbalanced function {name}");
}

/// A #tree whose rows sit at y = top0 + 24 * k - scroll (k = index among LAID-OUT rows); a row with hidden=true is
/// out of layout (collapsed folder). READS counts every getClientRects / getBoundingClientRect on a row.
const DOM: &str = r##"
var READS = 0, SCROLL = 0, TOP0 = 40, RH = 24, TREE = { top: 40, bottom: 640, left: 0, right: 300 };
function Row(file, hidden) { this.dataset = { file: file }; this.hidden = !!hidden; this.k = -1; }
Row.prototype.getClientRects = function () { READS++; return this.hidden ? [] : [1]; };
Row.prototype.getBoundingClientRect = function () { READS++;
  if (this.hidden) return { x: 0, y: 0, top: 0, bottom: 0, left: 0, right: 0, width: 0, height: 0 };
  var y = TOP0 + RH * this.k - SCROLL; return { x: 20, y: y, top: y, bottom: y + RH, left: 20, right: 280, width: 260, height: RH }; };
var ROWS = [];
function seed(list) { ROWS = list; var k = 0; for (var i = 0; i < ROWS.length; i++) if (!ROWS[i].hidden) ROWS[i].k = k++; }
var TREE_EL = { getClientRects: function () { return [1]; },
  getBoundingClientRect: function () { return { x: 0, y: TREE.top, top: TREE.top, bottom: TREE.bottom, left: 0, right: 300, width: 300, height: TREE.bottom - TREE.top }; },
  querySelectorAll: function (sel) { if (sel !== ".trow.file") throw new Error("unexpected selector " + sel); return ROWS; } };
var document = { getElementById: function (id) { return id === "tree" ? TREE_EL : null; },
  querySelectorAll: function (sel) { if (sel === "#tree .trow.file") return ROWS; throw new Error("unexpected selector " + sel); } };
var $ = function (id) { return document.getElementById(id); };
var Ed = { isPdf: function (p) { return /\.pdf$/i.test(p); }, isImg: function (p) { return /\.(png|jpe?g|gif|webp|svg|bmp|avif)$/i.test(p); } };
var PLG = null;
function pad(n) { return ("0000" + n).slice(-5); }
function imgs(n) { var a = []; for (var i = 0; i < n; i++) a.push(new Row("img/i" + pad(i) + ".png")); return a; }
function run(tok) { READS = 0; var t = tok(); return JSON.stringify({ reads: READS, len: t.length, t: t.length > 400 ? t.slice(0, 400) : t,
  n: (t.match(/@/g) || []).length }); }
"##;

#[derive(serde::Deserialize, Debug)]
struct Out { reads: usize, len: usize, t: String, n: usize }

fn ctx() -> javascriptcore::Context {
    let main = read("ui/main.js");
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(DOM);
    for f in ["treeRowsOnScreen", "pdfvTok", "imgvTok"] { ctx.evaluate(&func(&main, f)); }
    if let Some(e) = ctx.exception() { panic!("main.js slice did not load: {}", e.to_str()); }
    ctx
}

fn eval(ctx: &javascriptcore::Context, js: &str) -> Out {
    let s = ctx.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("{js}: JS threw {}", e.to_str()); }
    serde_json::from_str(&s).unwrap_or_else(|e| panic!("{js}: bad output {s:?}: {e}"))
}

/// 600 px / 24 px = 25 rows fit; 2 partial rows at most.
const ON_SCREEN: usize = 26;

#[test]
fn expanded_20000_image_folder_costs_log_n_reads_and_lists_only_rows_on_screen() {
    let c = ctx();
    c.evaluate("seed(imgs(20000))");
    for scroll in [0usize, 24 * 777 + 5, 24 * 19990] {
        let o = eval(&c, &format!("SCROLL = {scroll}; run(imgvTok)"));
        assert!(o.n >= 1 && o.n <= ON_SCREEN, "scroll {scroll}: {} rows listed, want only the on-screen ones: {}", o.n, o.t);
        assert!(o.len < 40 * ON_SCREEN, "scroll {scroll}: [imgrow:] {} chars (was ~520 KB on the box)", o.len);
        // binary search (~2 x log2 20000 = 30) + the on-screen walk (2 reads a row, x3 for the centre) — never O(n)
        assert!(o.reads < 200, "scroll {scroll}: {} layout reads for one publish (was ~40000)", o.reads);
        let first = scroll / 24;          // the first row whose box reaches the tree's top
        assert!(o.t.starts_with(&format!(" [imgrow:img/i{:05}.png@", first)), "scroll {scroll}: wrong first row: {}", o.t);
    }
    // zero PDFs among 20000 images: [pdfrow:] reads no row layout at all
    let o = eval(&c, "SCROLL = 0; run(pdfvTok)");
    assert_eq!((o.len, o.reads), (0, 0), "pdfvTok over 20000 images: {o:?}");
}

#[test]
fn small_tree_lists_every_visible_row_and_skips_collapsed_ones() {
    let c = ctx();
    // the shape harness phases ftreecheck / pdfbm read: a few rows, all on screen; hidden rows (a collapsed folder) and
    // other kinds never listed, the order is the tree's
    c.evaluate(r#"seed([new Row("A.md"), new Row("Garden/a.png", true), new Row("Garden/b.png", true), new Row("Paper.pdf"),
      new Row("photo.png"), new Row("z/pic.jpg"), new Row("Doc.pdf")])"#);
    let o = eval(&c, "SCROLL = 0; run(imgvTok)");
    assert_eq!(o.n, 2, "{}", o.t);
    assert!(o.t.starts_with(" [imgrow:photo.png@150,100|z/pic.jpg@150,124]"), "{}", o.t);
    let o = eval(&c, "run(pdfvTok)");
    assert_eq!(o.n, 2, "{}", o.t);
    assert!(o.t.starts_with(" [pdfrow:Paper.pdf@150,76|Doc.pdf@150,148]"), "{}", o.t);
    // scrolled past a row: it is no longer on screen, so it is not offered as a click target
    let o = eval(&c, "SCROLL = 60; run(pdfvTok)");
    assert!(o.t.starts_with(" [pdfrow:Doc.pdf@150,88]"), "{}", o.t);
}

#[test]
fn hidden_runs_inside_the_search_window_do_not_break_the_search() {
    let c = ctx();
    // every other block of 50 image rows is out of layout (collapsed): the search steps over them
    c.evaluate(r#"(function () { var a = []; for (var i = 0; i < 20000; i++) a.push(new Row("img/i" + pad(i) + ".png", Math.floor(i / 50) % 2 === 1)); seed(a); })()"#);
    for scroll in [0usize, 24 * 3000, 24 * 9990] {
        let o = eval(&c, &format!("SCROLL = {scroll}; run(imgvTok)"));
        assert!(o.n >= 1 && o.n <= ON_SCREEN, "scroll {scroll}: {}", o.t);
        // laid-out row k is source row 100*(k/50) + k%50
        let k = scroll / 24;
        let src = 100 * (k / 50) + k % 50;
        assert!(o.t.starts_with(&format!(" [imgrow:img/i{src:05}.png@")), "scroll {scroll}: {}", o.t);
        assert!(o.reads < 1200, "scroll {scroll}: {} reads", o.reads);
    }
}
