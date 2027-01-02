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
  // Ed.hfHas (the O(1) arrow test) agrees with Ed.hfRange on every line
  for (const s of [D, F, "# a\n# b\nx", "## a\nx\n# b\ny", "# a"]) {
    const SL = s.split("\n"), sv = Ed.hfLevels(SL);
    SL.forEach((_, i) => eq("has " + i + " " + JSON.stringify(s), Ed.hfHas(sv, i), Ed.hfRange(SL, i, sv) !== null));
  }
  // Ed.hfLvStep: a one-change edit with no marker line on either side reuses the old levels (no rescan);
  // a marker ('#', fence, '---') on a touched line leaves the new doc to the full pass
  const T = s => {
    const TL = s.split("\n"), st = [];
    let p = 0;
    for (const l of TL) { st.push(p); p += l.length + 1; }
    const line = n => ({ number: n, from: st[n - 1], to: st[n - 1] + TL[n - 1].length, text: TL[n - 1] });
    return { lines: TL.length, line, lineAt(pos) { let n = 1; while (n < TL.length && st[n] <= pos) n++; return line(n); } };
  };
  const step = (a, b, ch) => {
    const A = T(a), B = T(b);
    Ed.HF_LV.set(A, Ed.hfLevels(a.split("\n")));
    Ed.hfLvStep({ startState: { doc: A }, state: { doc: B }, changes: { iterChangedRanges(f) { for (const c of ch) f(...c); } } });
    const got = Ed.HF_LV.get(B);
    return got ? got.join("") : "full";
  };
  const S0 = "# A\nx\ny\n## B\nz";
  eq("step type", step(S0, "# A\nqx\ny\n## B\nz", [[4, 4, 4, 5]]), Ed.hfLevels("# A\nqx\ny\n## B\nz".split("\n")).join(""));
  eq("step newline", step(S0, "# A\nx\nw\ny\n## B\nz", [[5, 5, 5, 7]]), "100020");
  eq("step join", step(S0, "# A\nx\n## B\nz", [[5, 7, 5, 5]]), "1020");
  eq("step marker new", step(S0, "# A\n#x\ny\n## B\nz", [[4, 4, 4, 5]]), "full");
  eq("step marker old", step(S0, "# A\nx\ny\nB\nz", [[8, 11, 8, 8]]), "full");
  eq("step fence", step(S0, "# A\n```\ny\n## B\nz", [[4, 5, 4, 7]]), "full");
  eq("step two changes", step(S0, "# A\nqx\nyq\n## B\nz", [[4, 4, 4, 5], [7, 7, 8, 9]]), "full");
  // commands (R5): Ed.hfStep "Fold more"/"Fold less" pick the innermost section around the caret still in the
  // other state; Ed.hfAll folds every foldable heading in one transaction (caret parked on the outermost) or
  // unfolds every fold. CM6 is a mock: foldState field = the list of folded [from, to], dispatch records the tr.
  const CMx = { foldState: "FS",
    foldedRanges: st => ({ between(a, b, f) { for (const [x, y] of st.folds) if (x <= b && y >= a && f(x, y) === false) return; } }),
    foldEffect: { of: v => ({ fold: v }) }, unfoldEffect: { of: v => ({ unfold: v }) } };
  CM6["@codemirror/language"] = CMx;   // editor.js: const CM6 = window.__osModules || {} (shared script scope)
  const C = "# A\na\n## B\nb\n### C\nc\n## D\nd", CD = T(C);
  CD.length = C.length;
  Ed.HF_LV.set(CD, Ed.hfLevels(C.split("\n")));
  const sp0 = i => Ed.hfSpan({ doc: CD }, i), fr = i => { const s = sp0(i); return [s.from, s.to]; };
  const V = (line, folded) => ({ state: { doc: CD, selection: { main: { head: CD.line(line + 1).from } }, folds: folded.map(fr),
    field(f) { return f === "FS" ? this.folds : undefined; } }, dispatch(tr) { this.tr = tr; } });
  const lineOf = p => CD.lineAt(p).number - 1;
  const stepR = (line, folded, want) => {
    const v = V(line, folded), ok = Ed.hfStep(v, want);
    if (!ok) return "-";
    const e = v.tr.effects;
    return (e.fold ? "F" : "U") + lineOf((e.fold || e.unfold).from);
  };
  eq("more in body", stepR(5, [], true), "F4");
  eq("more climbs", stepR(4, [4], true), "F2");
  eq("more climbs 2", stepR(2, [2, 4], true), "F0");
  eq("more top done", stepR(0, [0], true), "-");
  eq("more sibling", stepR(7, [], true), "F6");
  eq("more h1 body", stepR(1, [], true), "F0");
  eq("less on fold", stepR(2, [2], false), "U2");
  eq("less none", stepR(5, [], false), "-");
  eq("all lines", Ed.hfAllLines(Ed.hfLevels(C.split("\n"))).join(","), "0,2,4,6");
  const allR = (line, folded, want) => {
    const v = V(line, folded), ok = Ed.hfAll(v, want);
    if (!ok) return "-";
    const e = v.tr.effects;
    return e.map(x => (x.fold ? "F" : "U") + lineOf((x.fold || x.unfold).from)).join(",") + (v.tr.selection ? " @" + lineOf(v.tr.selection.anchor) : "");
  };
  eq("fold all", allR(5, [], true), "F0,F2,F4,F6 @0");
  eq("fold all rest", allR(0, [4], true), "F0,F2,F6");
  eq("fold all done", allR(0, [0, 2, 4, 6], true), "-");
  eq("unfold all", allR(0, [2, 4], false), "U2,U4");
  Ed.FH_ON = false;
  eq("off step", stepR(5, [], true), "-"); eq("off all", allR(5, [], true), "-");
  Ed.FH_ON = true;
  // ---- #594 Fold indent: list items ----
  const I = (doc, i) => { const DL = doc.split("\n"), r = Ed.ifRange(j => DL[j], i, Ed.hfLevels(DL)); return r ? r.join(",") : "-"; };
  const LD = "- a\n  - b\n    - c\n\n  - d\n- e\n\npara";
  eq("if nested", [0, 1, 2, 4, 5, 7].map(i => I(LD, i)).join(" "), "0,4 1,2 - - - -");
  eq("if tabs", I("- a\n\t- b\n\t\t- c\n- d", 0) + " " + I("- a\n\t- b\n\t\t- c\n- d", 1), "0,2 1,2");
  eq("if ordered", I("1. a\n   - b\n2) c\n   text", 0) + " " + I("1. a\n   - b\n2) c\n   text", 2), "0,1 2,3");
  eq("if task", I("- [ ] a\n\t- [x] b", 0), "0,1");
  // trailing blank lines stay outside, a heading ends the item, a plain line / a break / a quote is no item
  eq("if blanks", I("- a\n  - b\n\n\n- c", 0), "0,1");
  eq("if heading", I("- a\n  - b\n  # h\n  - c", 0), "0,1");
  for (const s of ["a\n  b", "- - -\n  x", "> - a\n>   - b", "-a\n  b", "- a", "- a\n- b"]) eq("if none " + JSON.stringify(s), I(s, 0), "-");
  // a "- x" in a fence or the frontmatter is no item, also in a fence that is itself inside an item
  eq("if fence", I("```\n- a\n  - b\n```", 1), "-");
  eq("if frontmatter", I("---\n- a\n  - b\n---\n- c\n  - d", 1) + " " + I("---\n- a\n  - b\n---\n- c\n  - d", 4), "- 4,5");
  const DF = "- a\n    ```yaml\n    - k\n      - v\n    ```\n    - z\n      - y\n- ```\n  - q\n    - r\n  ```\n- e\n  - f";
  eq("if deep fence", [0, 2, 5, 7, 8, 11].map(i => I(DF, i)).join(" "), "0,6 - 5,6 7,10 - 11,12");
  eq("if deep unclosed", I("- a\n    ```\n    - k\n- b\n  - c", 3), "3,4");
  // Ed.hfLvStep carries the code ranges; an edit in a list item's own fence takes the full pass
  const codeStep = (a, b, ch) => {
    const A = T(a), Bd = T(b);
    Ed.HF_LV.set(A, Ed.hfLevels(a.split("\n")));
    Ed.hfLvStep({ startState: { doc: A }, state: { doc: Bd }, changes: { iterChangedRanges(f) { f(...ch); } } });
    const got = Ed.HF_LV.get(Bd);
    if (!got) return "full";
    return JSON.stringify(got.code) === JSON.stringify(Ed.hfLevels(b.split("\n")).code) ? "same" : JSON.stringify(got.code);
  };
  const CS = "x\n```\na\n```\ny\n```\nb\n```";
  eq("code above", codeStep(CS, "x\nw\n```\na\n```\ny\n```\nb\n```", [1, 1, 1, 3]), "same");
  eq("code inside", codeStep(CS, "x\n```\na\nw\n```\ny\n```\nb\n```", [7, 7, 7, 9]), "same");
  eq("code join", codeStep("x\nw\n```\na\n```", "xw\n```\na\n```", [1, 2, 1, 1]), "same");
  eq("code below", codeStep(CS + "\nz", CS + "\nzz", [CS.length + 2, CS.length + 2, CS.length + 2, CS.length + 3]), "same");
  eq("code unclosed", codeStep("```\na", "```\na\nb", [5, 5, 5, 7]), "same");
  eq("code deep", codeStep("- a\n    ```\n    x\n    ```", "- a\n    ```\n    xy\n    ```", [17, 17, 17, 18]), "full");
  // fold more / less and fold all with lists: the items around the caret first, then the section
  const mk = doc => { const d = T(doc); d.length = doc.length; Ed.HF_LV.set(d, Ed.hfLevels(doc.split("\n"))); return d; };
  const run = (doc, line, folded, f) => {
    const d = mk(doc), sp = i => { const s = Ed.hfSpan({ doc: d }, i); return [s.from, s.to]; };
    const v = { state: { doc: d, selection: { main: { head: d.line(line + 1).from } }, folds: folded.map(sp), field(x) { return x === "FS" ? this.folds : undefined; } }, dispatch(tr) { this.tr = tr; } };
    if (!f(v)) return "-";
    return [].concat(v.tr.effects).map(x => (x.fold ? "F" : "U") + (d.lineAt((x.fold || x.unfold).from).number - 1)).join(",");
  };
  const LH = "# H\n- a\n  - b\n    - c\n  - d\n\np", more = v => Ed.hfStep(v, true), less = v => Ed.hfStep(v, false), all = v => Ed.hfAll(v, true);
  eq("li more leaf", run(LH, 3, [], more), "F2");
  eq("li more climbs", run(LH, 2, [2], more), "F1");
  eq("li more to heading", run(LH, 1, [1, 2], more), "F0");
  eq("li more sibling", run(LH, 4, [], more), "F1");
  eq("li more para", run(LH, 6, [], more), "F0");
  eq("li less", run(LH, 1, [1], less), "U1");
  eq("li all", run(LH, 0, [], all), "F0,F1,F2");
  // each setting switches only its own kind
  Ed.FH_ON = false;
  eq("only lists all", run(LH, 0, [], all), "F1,F2"); eq("only lists more", run(LH, 6, [], more), "-");
  Ed.FH_ON = true; Ed.FI_ON = false;
  eq("only headings all", run(LH, 0, [], all), "F0"); eq("only headings more", run(LH, 3, [], more), "F0");
  Ed.FI_ON = true;
  // a write while one setting is off keeps the recorded folds of that kind (and only those)
  const KL = LH.split("\n"), kv = Ed.hfLevels(KL), keep = rec => Ed.hfKeep(rec, j => KL[j], kv).join(",");
  eq("keep both on", keep([0, 1, 2]), "");
  Ed.FI_ON = false; eq("keep lists", keep([0, 1, 2, 6, 99]), "1,2"); Ed.FI_ON = true;
  Ed.FH_ON = false; eq("keep headings", keep([0, 1, 2]), "0"); Ed.FH_ON = true;
  // the <li> -> source line map of Reading view
  eq("items", Ed.ifItems(j => LD.split("\n")[j], 0, 7, Ed.hfLevels(LD.split("\n"))).join(","), "0,1,2,4,5");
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

/// the editor carries the fold compartment on every state it builds (mount, load, external rewrite),
/// a loaded note gets its recorded folds back, and the arrow / "…" are createElement buttons with
/// aria-expanded + aria-label (no innerHTML anywhere in the fold code).
#[test]
fn fold_heading_editor_is_wired() {
    let ed = std::fs::read_to_string(root().join("ui/editor.js")).unwrap();
    let sy = std::fs::read_to_string(root().join("ui/editsync.js")).unwrap();
    let m = std::fs::read_to_string(root().join("ui/main.js")).unwrap();
    for needle in [
        "v._fhI = v._ext.length; v._ext.push(Ed.fhMountExt());",
        "if (v._fhI != null) v._ext[v._fhI] = Ed.fhMountExt();",
        "cm._osv = v;",
        "b.setAttribute(\"aria-expanded\", this.open ? \"true\" : \"false\");",
        "b.tabIndex = 0;",
        "CMl.foldService.of(",
    ] {
        assert!(ed.contains(needle), "ui/editor.js lacks: {needle}");
    }
    assert!(sy.contains("if (v._fhI != null) v._ext[v._fhI] = Ed.fhMountExt();") && sy.contains("Ed.hfRestore(v);"),
        "EdSync.fresh must keep the fold compartment and re-apply the record");
    assert!(m.contains("if (n) Ed.hfRestore(v);") && m.contains("Ed.hfIO = {"), "main.js must restore folds on load and wire Ed.hfIO");
    let a = ed.find("/* ---------- fold-heading: the CM6 wiring").expect("fold wiring block");
    let b = a + ed[a..].find("Ed.setFoldHeading = function").expect("Ed.setFoldHeading");
    assert!(!ed[a..b].contains("innerHTML"), "fold-heading DOM must be built with createElement");
}

/// Reading view: every render AND every retained-DOM re-show runs pvFold (arrows + recorded folds from the
/// same record and Ed.hfHas / Ed.hfRange rules as the editor), a toggle there goes through the hidden
/// editor or hfPut, the Settings toggle reaches it live, print shows folded blocks, and the reading fold
/// code builds its DOM with createElement only (no innerHTML, no note text read).
#[test]
fn fold_heading_reading_view_is_wired() {
    let m = std::fs::read_to_string(root().join("ui/main.js")).unwrap();
    let ed = std::fs::read_to_string(root().join("ui/editor.js")).unwrap();
    let css = std::fs::read_to_string(root().join("ui/style.css")).unwrap();
    for needle in [
        "pvQuiet(P, () => pvFold(g, P, src));",
        "  g.pvLines = pvL;\n  pvFold(g, P, src);",
        "if (!Ed.hfOn() || !n || !bl || !ch.length || ch.length !== bl.length) return;",
        "if (li.length !== at.length) return;",
        "if (!/^H[1-6]$/.test(el.tagName) || !Ed.hfHas(lv, i)) continue;",
        "if (!(cm && g.view.name === n && Ed.hfToggle(cm, i, want))) hfPut(n,",
        "b.setAttribute(\"aria-expanded\", open ? \"true\" : \"false\");",
        "Ed.onFoldHeading = () =>",
    ] {
        assert!(m.contains(needle), "ui/main.js lacks: {needle}");
    }
    assert!(ed.contains("if (Ed.onFoldHeading) try { Ed.onFoldHeading(on); }"), "Ed.setFoldHeading must reach the Reading view");
    assert!(css.contains(".preview > .hf-hid { display: none !important }")
        && css.contains("@media print { .preview > .hf-hid { display: revert !important }"), "reading fold CSS + print shows all");
    let a = m.find("/* fold-heading in Reading view").expect("reading fold block");
    let b = a + m[a..].find("async function preview(g, sw)").expect("preview()");
    let blk = &m[a..b];
    assert!(!blk.contains("innerHTML") && !blk.contains("textContent") && !blk.contains("insertAdjacentHTML"),
        "reading fold code must not touch markup or note text");
}

/// RECON R5: the four documented fold commands are registry rows (palette + Settings > Hotkeys), with NO
/// default chord, English names pinned in locales/en, gated on the setting; Reading view only gets fold all /
/// unfold all (no text cursor there). Not on the MCP command allowlist (a fold writes app-local state).
#[test]
fn fold_heading_commands_are_wired() {
    let m = std::fs::read_to_string(root().join("ui/main.js")).unwrap();
    let en = std::fs::read_to_string(root().join("locales/en/main.ftl")).unwrap();
    let mcp = std::fs::read_to_string(root().join("src-tauri/src/mcp/cfg.rs")).unwrap();
    for (id, name, run, when) in [
        ("editor:fold-all", "Fold all headings and lists", "cmdFold(\"all\")", "hfCmdOn"),
        ("editor:unfold-all", "Unfold all headings and lists", "cmdFold(\"none\")", "hfCmdOn"),
        ("editor:fold-more", "Fold more", "cmdFold(\"more\")", "hfCmdCaret"),
        ("editor:fold-less", "Fold less", "cmdFold(\"less\")", "hfCmdCaret"),
    ] {
        let row = m.lines().find(|l| l.trim_start().starts_with(&format!("[\"{id}\","))).unwrap_or_else(|| panic!("no CMDS row {id}"));
        assert!(row.contains(&format!("\"{name}\"")) && row.contains("[],") && row.contains(&format!("() => {run}, {when}]")),
            "{id}: name, no default chord, run + when: {row}");
        let k = format!("cmd-{} = {name}\n", id.replace(':', "-"));
        assert!(en.contains(&k), "locales/en lacks {k}");
        assert!(!mcp.contains(&format!("\"{id}\"")), "{id} must not be MCP-runnable");
    }
    for needle in [
        "const hfCmdOn = () => Ed.hfOn() && mdActive();",
        "const hfCmdCaret = () => hfCmdOn() && edEditable();",
        "if (!all || !n || !g.preview) return;",
        "if (all) Ed.hfAll(cm, kind === \"all\"); else Ed.hfStep(cm, kind === \"more\");",
    ] {
        assert!(m.contains(needle), "ui/main.js lacks: {needle}");
    }
    // the gate closes over a const declared before the registry is built (no TDZ at load)
    assert!(m.find("const hfCmdOn").unwrap() < m.find("\nconst CMDS = [\n").unwrap(), "hfCmdOn after CMDS");
}

/// #594: the list arrow opens an unindented row, so the #272 two-box layout must also hold for a row that
/// starts with it, and turning a fold setting off drops every fold before the record puts back what is still on
#[test]
fn fold_indent_layout_and_remount() {
    let ed = std::fs::read_to_string(root().join("ui/editor.js")).unwrap();
    let css = std::fs::read_to_string(root().join("ui/style.css")).unwrap();
    for rule in [
        ".lp:not(.src) .li:has(> .hfold:first-child ~ .lpre + .lbody) { display: flex; align-items: baseline }",
        ".lp:not(.src) .li > .hfold:first-child ~ .lpre + .lbody { flex: 1 1 0; min-width: 0 }",
        ".lp:not(.src) .li:has(> .hfold-more) > .lpre.lpre + .lbody { flex: 0 1 auto }",
        ".preview li > .if-hid { display: none !important }",
        "@media print { .preview li > .if-hid { display: revert !important } }",
    ] {
        assert!(css.contains(rule), "ui/style.css lacks: {rule}");
    }
    let a = ed.find("Ed.hfRemount = function () {").expect("Ed.hfRemount");
    let r = &ed[a..a + ed[a..].find("\n};\n").expect("end of Ed.hfRemount")];
    let off = r.find("Ed.FH.reconfigure([])").expect("drop");
    assert!(off < r.find("Ed.FH.reconfigure(Ed.hfExt())").expect("mount") && r.contains("Ed.hfRestore(view._osv)"));
}

/// gate phase foldhead reads the fold state through ONE census token: registered as its own
/// append-only line in ui/census.js (test/dev probe; shipped launches never build it), and the token
/// publishes numbers and states only — never note text, never markup.
#[test]
fn fold_heading_census_token_is_registered_and_text_free() {
    let c = std::fs::read_to_string(root().join("ui/census.js")).unwrap();
    let ed = std::fs::read_to_string(root().join("ui/editor.js")).unwrap();
    assert_eq!(c.lines().filter(|l| l.starts_with("CENSUS.push(() => Ed.hfTok());")).count(), 1, "one hfTok census line");
    let a = ed.find("Ed.hfTok = function () {").expect("Ed.hfTok");
    let b = a + ed[a..].find("\n};\n").expect("end of Ed.hfTok");
    let t = &ed[a..b];
    for bad in ["textContent", "innerText", "innerHTML", "sliceString", ".text(", "doc.toString"] {
        assert!(!t.contains(bad), "Ed.hfTok must not read note text / markup: {bad}");
    }
    for needle in ["\" [hfold:on=\"", "\"|ed=\"", "\"|eh=\"", "\"|rv=\"", "\"|rh=\"", "(b.dataset.hfl | 0)"] {
        assert!(t.contains(needle), "Ed.hfTok lacks {needle}");
    }
    // defined after Ed.setFoldHeading inside the fold block (keeps the no-innerHTML block check meaningful)
    assert!(ed.find("Ed.setFoldHeading = function").unwrap() < a);
}

/// PR #610 review fixes: the settings switch drops a second activation while its IPC is in flight,
/// the "…" placeholder reports aria-expanded=false, the folded Reading-view arrow turns in an RTL UI
/// (dir sits on <html> only), and a touch-only screen (no hover) shows the arrows at rest.
#[test]
fn fold_heading_review_fixes() {
    let m = std::fs::read_to_string(root().join("ui/main.js")).unwrap();
    let ed = std::fs::read_to_string(root().join("ui/editor.js")).unwrap();
    let css = std::fs::read_to_string(root().join("ui/style.css")).unwrap();
    let a = m.find("function fhCtl() {").expect("fhCtl");
    let b = a + m[a..].find("const want = !fhOn;").expect("want in fhCtl");
    assert!(m[a..b].contains("if (busy) return;\n    busy = true;"), "fhCtl must guard the in-flight toggle");
    assert!(m[b..].contains("finally { busy = false; }"), "fhCtl must release the guard on every path");
    let p = ed.find("b.className = \"hfold-more\";").expect("placeholder button");
    let q = ed[p..].find("b.setAttribute(\"aria-expanded\", \"false\");").expect("placeholder aria-expanded");
    assert!(q < 200, "placeholder aria-expanded=false must sit on the placeholder button");
    assert!(css.contains("[dir=\"rtl\"] .preview > :not([dir=\"ltr\"]) > .hfold.is-folded::before"), "RTL reading arrow via <html dir>");
    assert!(css.contains("@media (hover: none) { .cm-line .hfold, .preview > * > .hfold { opacity: 1 } }"), "touch: arrows at rest");
}
