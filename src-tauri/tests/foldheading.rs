// SPDX-License-Identifier: GPL-3.0-or-later
//! fold-heading (RECON R3 / R7, DESIGN D1 / D4): the section a heading folds and the app-local fold record.
//!
//! Runs the REAL `Ed.hfLevels` / `Ed.hfRange` / `Ed.hfClean` / `Ed.hfRec` out of ui/editor.js in
//! JavaScriptCore (same setup as tests/edcluster.rs, no new crate). A fold covers the heading line up to
//! (not including) the next heading of the same or higher level, or EOF; `#` lines inside a code fence or
//! the frontmatter are not headings; a heading with nothing under it has no fold. The record that comes
//! back from ls_get is untrusted JSON: only string paths with non-negative integer line lists survive.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn root() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..") }

const CHECKS: &str = r########"(function () {
  "use strict";
  const out = [];
  const eq = (tag, got, want) => { if (String(got) !== String(want)) out.push(tag + " got " + got + " want " + want); };
  const R = (doc, i) => { const r = Ed.hfRange(doc.split("\n"), i); return r ? r.join(",") : "-"; };
  // levels: ATX 1..6, up to 3 spaces indent, '#' needs a space/tab/EOL after it
  eq("levels", Ed.hfLevels(["# a", "## b", "###### c", "####### d", "#e", "   # f", "    # g", "#", "x"]).join(""), "126001010");
  // the section ends before the next heading of the same or higher level
  const D = ["# A", "a", "## B", "b", "### C", "c", "## D", "d", "# E", "e"].join("\n");
  eq("h1", R(D, 0), "0,7"); eq("h2", R(D, 2), "2,5"); eq("h3", R(D, 4), "4,5");
  eq("h2 last", R(D, 6), "6,7"); eq("h1 eof", R(D, 8), "8,9");
  eq("not heading", R(D, 1), "-");
  // a heading with nothing under it (next is same level / EOF) folds nothing
  eq("empty", R("# a\n# b\nx", 0), "-"); eq("eof heading", R("x\n# a", 1), "-");
  // a lower-level heading BEFORE a higher one: ## then # closes it
  eq("higher closes", R("## a\nx\n# b\ny", 0), "0,1");
  // blank lines under the heading are part of the section
  eq("blanks", R("# a\n\n\n# b", 0), "0,2");
  // '#' lines in fenced code are not headings (``` and ~~~, longer close, wrong char does not close)
  const F = ["# A", "```sh", "# not", "```", "## B", "~~~~", "# no", "~~~", "still", "~~~~", "x", "# C"].join("\n");
  eq("fence lv", Ed.hfLevels(F.split("\n")).join(""), "100020000001");
  eq("fence A", R(F, 0), "0,10"); eq("fence B", R(F, 4), "4,10"); eq("fence inner", R(F, 2), "-");
  // an unclosed fence swallows the rest of the note
  eq("unclosed", Ed.hfLevels(["# a", "```", "# b"]).join(""), "100");
  // a backtick run with a backtick in its info string is not a fence (CommonMark)
  eq("inline ticks", Ed.hfLevels(["```a`b```", "# h"]).join(""), "01");
  // frontmatter: '# x' inside it is YAML, not a heading; an unclosed '---' is no frontmatter
  eq("frontmatter", Ed.hfLevels(["---", "# c: 1", "---", "# H"]).join(""), "0001");
  eq("open fm", Ed.hfLevels(["---", "# H"]).join(""), "01");
  // a precomputed level array gives the same answer (fold-all path)
  const L = D.split("\n"), lv = Ed.hfLevels(L);
  eq("lv reuse", [0, 2, 4, 6, 8].map(i => Ed.hfRange(L, i, lv).join(",")).join(" "), "0,7 2,5 4,5 6,7 8,9");
  // record: untrusted ls_get JSON in -> only string paths with ascending unique ints >= 0
  const m = Ed.hfClean({ "a/n": [5, 1, 1, -2, 2.5, "3", 0], "b": [], "c": "x", "": [1], "d": [7] });
  eq("clean keys", [...m.keys()].sort().join("|"), "a/n|d");
  eq("clean a", m.get("a/n").join(","), "0,1,5");
  for (const bad of [null, 7, "s", [1, 2], true]) eq("clean " + JSON.stringify(bad), Ed.hfClean(bad).size, 0);
  eq("proto", Ed.hfClean(JSON.parse('{"__proto__":[1],"x":[2]}')).size, 2);
  eq("proto rec", JSON.stringify(Ed.hfRec(Ed.hfClean(JSON.parse('{"__proto__":[1],"x":[2]}')))), '{"__proto__":[1],"x":[2]}');
  eq("rec", JSON.stringify(Ed.hfRec(new Map([["z", [3, 1, 3]], ["a", [2]], ["e", []]]))), '{"a":[2],"z":[1,3]}');
  eq("roundtrip", JSON.stringify(Ed.hfRec(Ed.hfClean({ "x/y": [4, 2] }))), '{"x/y":[2,4]}');
  return out.length ? out.join("; ") : "OK";
})()"########;

#[test]
fn fold_heading_sections_and_record() {
    let ed = std::fs::read_to_string(root().join("ui/editor.js")).unwrap();
    let ctx = javascriptcore::Context::new();
    // same stubs as tests/edcluster.rs (CENSUS_ON off, as in a shipped build)
    ctx.evaluate("var window = {}; var document = { addEventListener() {} }; var CENSUS_ON = false;");
    ctx.evaluate(&ed);
    if let Some(e) = ctx.exception() { panic!("editor.js did not load: {}", e.to_str()); }
    let r = ctx.evaluate(CHECKS).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("checks threw: {}", e.to_str()); }
    assert_eq!(r, "OK", "Ed.hfLevels / Ed.hfRange / Ed.hfClean / Ed.hfRec rows");
}

/// main.js wires the record into the treefold write-behind: loaded in lsLoad, flushed in lsFlush,
/// following renames and deletes (structure check, the webview path itself is gated on the box).
#[test]
fn fold_heading_record_is_wired() {
    let m = std::fs::read_to_string(root().join("ui/main.js")).unwrap();
    for needle in [
        "const lsKeyHf = () => lsVid + \"-fold-heading\";",
        "recs.push([lsKeyHf(), Ed.hfRec(hfold)]);",
        "hfold = Ed.hfClean(hf);",
        "hfMove(old, nn);",
        "hfMove(nm, null);",
    ] {
        assert!(m.contains(needle), "ui/main.js lacks: {needle}");
    }
}
