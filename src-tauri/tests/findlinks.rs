// SPDX-License-Identifier: GPL-3.0-or-later
//! #724: the find bar in a note with links.
//!
//! Live preview folds a link's address away (`.lp .mk { display: none }`), and the find bar searches the source,
//! so the current match can sit in text that has no box: it was not marked, and CM6 does not scroll to it.
//! `Ed.hitMk` picks the markers to show for a match. Runs the REAL function out of ui/editor.js in
//! JavaScriptCore (same setup as tests/edcluster.rs, no new crate); the wiring is pinned as source text.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn root() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..") }
fn ui(f: &str) -> String { std::fs::read_to_string(root().join("ui").join(f)).unwrap() }

const CHECKS: &str = r#"(function () {
  "use strict";
  const out = [];
  const eq = (tag, got, want) => { if (String(got) !== String(want)) out.push(tag + " got " + got + " want " + want); };
  // `[site](https://site.org) and [[Note]]` as Ed.lpParse reads it: els = marks in order, tok.mk = marker indices
  const els = [[0, 1], [1, 5], [5, 7], [7, 23], [23, 24], [29, 31], [31, 35], [35, 37]].map(([s, e]) => ({ s, e }));
  const toks = [{ mk: [0, 2, 3, 4] }, { mk: [5, 7] }];
  const H = (lo, hi) => Ed.hitMk(toks, els, lo, hi).join(",") || "-";
  eq("label keeps the link rendered", H(1, 5), "-");
  eq("address shows its link", H(15, 19), "0,2,3,4");
  eq("label into address", H(3, 9), "0,2,3,4");
  eq("plain text between", H(25, 28), "-");
  eq("ends where a marker starts", H(4, 5), "-");
  eq("starts where a marker ends", H(24, 26), "-");
  eq("wikilink label", H(31, 35), "-");
  eq("wikilink bracket", H(29, 32), "5,7");
  eq("both", H(23, 30), "0,2,3,4,5,7");
  eq("no tokens", Ed.hitMk([], [], 0, 4).length, 0);
  eq("current", [Ed.isCurHit("fmk fcur"), Ed.isCurHit("fmk"), Ed.isCurHit("fmk fcurx")].join(), "true,false,false");
  return out.length ? out.join("; ") : "OK";
})()"#;

#[test]
fn current_match_in_folded_markup_is_shown() {
    let ctx = javascriptcore::Context::new();
    // same stubs as tests/edcluster.rs (CENSUS_ON off, as in a shipped build)
    ctx.evaluate("var window = {}; var document = { addEventListener() {} }; var CENSUS_ON = false;");
    ctx.evaluate(&ui("curdoc.js"));   // #763: `Cur`, the focused window
    ctx.evaluate(&ui("editor.js"));
    if let Some(e) = ctx.exception() { panic!("editor.js did not load: {}", e.to_str()); }
    let r = ctx.evaluate(CHECKS).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("checks threw: {}", e.to_str()); }
    assert_eq!(r, "OK", "Ed.hitMk rows");
}

#[test]
fn find_marks_are_wired_to_the_live_preview() {
    let (ed, main) = (ui("editor.js"), ui("main.js"));
    assert!(ed.contains("Ed.hitMk(P.toks, P.els, a - ln.from, b - ln.from)"), "the live-preview build reads the current match");
    assert!(ed.contains(r#"e.is(v._hlFx) && e.value.k === "fd""#), "a new find mark set rebuilds the live preview");
    assert!(main.contains(r#"F_CUR = "fcur""#), "Ed.isCurHit names main.js F_CUR");
}

#[test]
fn reading_view_find_leaves_drawings_alone() {
    let main = ui("main.js");
    assert!(main.contains("F_SKIP = /^(svg|style|script|math|mjx-container)$/"), "subtrees an HTML mark would break");
    assert!(main.contains("!all && F_SKIP.test(n.localName) ? NodeFilter.FILTER_REJECT"), "fRSegs rejects them whole");
}
