// SPDX-License-Identifier: GPL-3.0-or-later
//! Bases P3 writes (SPEC §3 D-3, §6.2, BASES-FMT-31..48).
//!
//! `bases_write_preserves`: every stock after-state in tests/fixtures/bases_uiw
//! (our black-box captures `fmt/evidence/uiw/*`, recon 91508720) is reproduced by
//! applying OUR op for the same UI action to the stock before-state:
//!   (a) semantic equality with stock's after-state (parsed, ordered lists,
//!       mappings as key sets, quote/flow style ignored);
//!   (b) every comment line and every unknown key of the before-state (plus a
//!       top-level and a view-level unknown key + comments injected by the
//!       test) is present byte-exact and in the same relative order;
//!   (c) minimal diff: at most one hunk per op; for a comment-free before-state
//!       without unknown keys the result equals stock's after-state key for
//!       key, in stock's key order (canonical re-render of both sides).
//! `bases_write_forms`: the exact written bytes (golden strings).

use opensidian_lib::bases::write::{apply, apply_fence, fence_src, render_doc, semantic, EditOp, Scope, ViewRef, WriteError, V};
use std::path::PathBuf;

fn dir() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bases_uiw") }
fn read(f: &str) -> String { std::fs::read_to_string(dir().join(f)).unwrap_or_else(|e| panic!("{f}: {e}")) }

fn t1() -> ViewRef { ViewRef::at(0, "T1") }
fn sort(v: ViewRef, s: &[(&str, bool)]) -> EditOp { EditOp::Sort { view: v, sort: s.iter().map(|(p, d)| (p.to_string(), *d)).collect() } }

/// the run10 step record (before bytes) for a capture
fn step(name: &str) -> serde_json::Value {
    let j: serde_json::Value = serde_json::from_str(&read("run10-ui.json")).unwrap();
    j["steps"].as_array().unwrap().iter().find(|s| s["name"] == name).unwrap_or_else(|| panic!("no step {name}")).clone()
}

/// SEL capture file stem → run10-ui.json step name
/// (`run10-SEL-text-does_not_contain_any_of` → `SEL-text-does not contain any of`,
/// number operators by symbol: `eq` → `=`)
fn sel_step(stem: &str) -> String {
    let rest = stem.strip_prefix("run10-SEL-").unwrap();
    let (ty, op) = rest.split_once('-').unwrap();
    let op = match (ty, op) {
        ("number", "eq") => "=".to_string(),
        ("number", "ne") => "≠".to_string(),
        ("number", "lt") => "<".to_string(),
        ("number", "le") => "≤".to_string(),
        ("number", "gt") => ">".to_string(),
        ("number", "ge") => "≥".to_string(),
        _ => op.replace('_', " "),
    };
    format!("SEL-{ty}-{op}")
}

struct Case {
    after: &'static str,
    before: String,
    ops: Vec<EditOp>,
}

/// every capture: which before-state, which of our ops. Files that are
/// before-states only (or no-write captures) are listed in `NO_WRITE`.
fn cases() -> Vec<Case> {
    let b9 = read("run9-baseline.base");
    let b8 = read("baseline.base");
    let b10 = read("run10-baseline.base");
    let mut v = vec![
        Case { after: "run9-W1-ctx-sortAZ.base", before: b9.clone(), ops: vec![sort(t1(), &[("num", false)])] },
        Case { after: "run9-W2-ctx-sortZA.base", before: b9.clone(), ops: vec![sort(t1(), &[("num", true)])] },
        // header click twice: ASC, then toggled
        Case { after: "run9-W2-hdrclick-x2.base", before: b9.clone(), ops: vec![sort(t1(), &[("num", false)]), sort(t1(), &[("num", true)])] },
        // the latest click is prepended (primary)
        Case { after: "run9-W2-multisort.base", before: b9.clone(), ops: vec![sort(t1(), &[("num", false)]), sort(t1(), &[("str", false), ("num", false)])] },
        Case { after: "run9-W3-ctx-group.base", before: b9.clone(), ops: vec![EditOp::GroupBy { view: t1(), group: Some(("ok".into(), false)) }] },
        Case { after: "run9-W5-ctx-hide.base", before: b9.clone(), ops: vec![EditOp::HideColumn { view: t1(), id: "str".into() }] },
        Case { after: "run9-W6-ctx-edit.base", before: b9.clone(), ops: vec![EditOp::Property { id: "note.num".into(), key: "displayName".into(), value: Some(V::s("Nüm X")) }] },
        Case { after: "run9-W8-addview.base", before: b9.clone(), ops: vec![EditOp::AddView { kind: "table".into(), name: "View".into() }] },
        // run9 W17: the "All views" row removed in the filter editor (the view's
        // own 29 rows are untouched; stock only re-quoted them)
        Case { after: "run9-W17-filter-ui.base", before: read("run9-filter-input.base"), ops: vec![EditOp::Filters { scope: Scope::Global, value: None }] },
        Case { after: "run8-D-hdr-click.base", before: b8.clone(), ops: vec![sort(t1(), &[("num", false)])] },
        Case { after: "run8-W7-limit.base", before: b8.clone(), ops: vec![EditOp::Limit { view: t1(), limit: Some(3) }] },
        Case { after: "run10-W10-summary-add.base", before: b10.clone(), ops: vec![EditOp::Summary { view: t1(), col: "num".into(), summary: Some("new summary".into()) }] },
        // 1.13.7 capture: Add sort wrote `sort: []`. v2 (FMT-47): the UI's Add
        // sort writes nothing; the op that writes an empty list stays exact.
        Case { after: "run10-W2-addsort.base", before: b10.clone(), ops: vec![sort(t1(), &[])] },
        Case {
            after: "run10-W28-addformula.base",
            before: b10.clone(),
            ops: vec![EditOp::Formula { name: "Untitled".into(), expr: Some(String::new()) }, EditOp::AddColumn { view: t1(), id: "formula.Untitled".into() }],
        },
        Case {
            after: "run10-VIEW-list-config.base",
            before: step("VIEW-list-config")["before"].as_str().unwrap().to_string(),
            ops: vec![
                EditOp::ViewKey { view: ViewRef::at(0, "Vlist"), key: "markers".into(), value: Some(V::s("none")) },
                EditOp::ViewKey { view: ViewRef::at(0, "Vlist"), key: "indentProperties".into(), value: Some(V::Bool(true)) },
                EditOp::RenameView { view: ViewRef::at(0, "Vlist"), name: "num".into() },
                EditOp::ViewKey { view: ViewRef::at(0, "num"), key: "separator".into(), value: Some(V::s("num")) },
            ],
        },
    ];
    // run10 SEL-*: the filter editor's row replaced by the picked operator
    // (the row expression itself is pinned by the filter-mapping tests)
    let mut sel: Vec<String> = std::fs::read_dir(dir()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|f| f.starts_with("run10-SEL-")).collect();
    sel.sort();
    for f in sel {
        let st = step(&sel_step(f.strip_suffix(".base").unwrap()));
        let after = semantic(&read(&f)).unwrap();
        let filt = after.get("filters").cloned();
        v.push(Case { after: Box::leak(f.into_boxed_str()), before: st["before"].as_str().unwrap().to_string(), ops: vec![EditOp::Filters { scope: Scope::Global, value: filt }] });
    }
    v
}

/// captures where stock wrote nothing (menus opened, Escape, empty rows) or
/// that are before-states: our side must not write either
const NO_WRITE: &[&str] = &[
    "baseline.base", "run9-baseline.base", "run10-baseline.base", "run9-filter-input.base",
    "run10-OPS-checkbox-input.base", "run10-OPS-date-input.base", "run10-OPS-datetime-input.base", "run10-OPS-file-input.base",
    "run10-OPS-list-input.base", "run10-OPS-number-input.base", "run10-OPS-text-input.base",
];

/// unknown keys / comments injected into a before-state (§6.2 (b))
fn inject(src: &str) -> String {
    let mut o = String::from("# injected top comment\nx_inject_top: 'quoted keep'   # trailing\n");
    for l in src.lines() {
        o.push_str(l);
        o.push('\n');
        if l.starts_with("    name: ") {
            o.push_str("    x_inject_view: [flow, keep]\n    # injected view comment\n");
        }
    }
    o
}

fn strip_injected(v: &V) -> V {
    match v {
        V::Map(m) => V::Map(m.iter().filter(|(k, _)| !k.starts_with("x_inject")).map(|(k, x)| (k.clone(), strip_injected(x))).collect()),
        V::Seq(s) => V::Seq(s.iter().map(strip_injected).collect()),
        x => x.clone(),
    }
}

/// lines that must survive byte-exact: comments and unknown (x_*) keys
fn kept_lines(src: &str) -> Vec<&str> { src.lines().filter(|l| l.trim_start().starts_with('#') || l.trim_start().starts_with("x_")).collect() }

fn is_subsequence(want: &[&str], have: &str) -> bool {
    let mut it = have.lines();
    want.iter().all(|w| it.any(|h| h == *w))
}

/// number of contiguous changed regions between two texts (LCS line diff)
fn hunks(a: &str, b: &str) -> usize {
    let (a, b): (Vec<&str>, Vec<&str>) = (a.lines().collect(), b.lines().collect());
    let mut dp = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            dp[i][j] = if a[i] == b[j] { dp[i + 1][j + 1] + 1 } else { dp[i + 1][j].max(dp[i][j + 1]) };
        }
    }
    let (mut i, mut j, mut n, mut inh) = (0, 0, 0, false);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            i += 1;
            j += 1;
            inh = false;
        } else {
            if !inh {
                n += 1;
                inh = true;
            }
            if j < b.len() && (i == a.len() || dp[i][j + 1] >= dp[i + 1][j]) { j += 1 } else { i += 1 }
        }
    }
    n
}

#[test]
fn bases_write_preserves() {
    let cs = cases();
    // every capture is covered exactly once
    let mut files: Vec<String> = std::fs::read_dir(dir()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|f| f.ends_with(".base")).collect();
    files.sort();
    for f in &files {
        // run9-W16-codeblock.base is the fence capture, checked below
        let n = cs.iter().filter(|c| c.after == f).count() + NO_WRITE.iter().filter(|x| *x == f).count() + usize::from(f == "run9-W16-codeblock.base");
        assert_eq!(n, 1, "{f}: covered {n} times");
    }
    let mut checked = 0;
    for c in &cs {
        let stock = semantic(&read(c.after)).unwrap();
        for injected in [false, true] {
            let before = if injected { inject(&c.before) } else { c.before.clone() };
            let ours = apply(&before, &c.ops).unwrap_or_else(|e| panic!("{} (injected={injected}): {e:?}", c.after));
            let got = semantic(&ours).unwrap();
            // (a)
            assert_eq!(strip_injected(&got), stock, "{} (injected={injected}) semantic\n--- ours\n{ours}--- stock\n{}", c.after, read(c.after));
            // (b)
            assert!(is_subsequence(&kept_lines(&before), &ours), "{} (injected={injected}) lost a comment / unknown key\n{ours}", c.after);
            if injected {
                assert!(ours.starts_with("# injected top comment\nx_inject_top: 'quoted keep'   # trailing\n"), "{}\n{ours}", c.after);
            }
            // (c)
            let h = hunks(&before, &ours);
            if strip_injected(&semantic(&before).unwrap()) == stock {
                // stock only re-quoted (e.g. picking the operator a row already has): we write nothing
                assert_eq!(ours, before, "{} (injected={injected}): a no-op must keep the bytes", c.after);
            } else {
                assert!(h >= 1 && h <= c.ops.len(), "{} (injected={injected}): {h} hunks for {} ops\n{ours}", c.after, c.ops.len());
            }
            if !injected && kept_lines(&c.before).is_empty() {
                assert_eq!(render_doc(&got), render_doc(&stock), "{} key order", c.after);
            }
            checked += 1;
        }
    }
    assert_eq!(checked, 2 * cs.len());
    assert!(cs.len() >= 59, "{} write captures", cs.len());
    // no-write captures: menus / Escape / empty rows = an empty op list = same bytes
    for f in NO_WRITE {
        let s = read(f);
        assert_eq!(apply(&s, &[]).unwrap(), s, "{f}");
    }
    // FMT-43 / D-3: the fence write (stock run9 W16) — note bytes outside the fence identical
    let md = read("run9-codeblock-input.md");
    let out = apply_fence(&md, 0, &[sort(ViewRef::at(0, "CB1"), &[("num", false)])]).unwrap();
    let inner = |s: &str| s.split("```base\n").nth(1).unwrap().split("```").next().unwrap().to_string();
    assert_eq!(semantic(&inner(&out)).unwrap(), semantic(&inner(&read("run9-W16-codeblock.base"))).unwrap());
    let (pre, post) = (md.split("```base\n").next().unwrap(), md.rsplit("```").next().unwrap());
    assert!(out.starts_with(&format!("{pre}```base\n")) && out.ends_with(&format!("```{post}")), "{out}");
    assert_eq!(hunks(&md, &out), 1);
}

const B10: &str = "filters:\n  and:\n    - file.inFolder(\"Fx\")\nformulas:\n  dbl: \"num * 2\"\nviews:\n  - type: table\n    name: T1\n    order:\n      - file.name\n      - num\n      - str\n";

fn w(src: &str, ops: &[EditOp]) -> String { apply(src, ops).unwrap_or_else(|e| panic!("{ops:?}: {e:?}")) }

#[test]
fn bases_write_forms() {
    let head = "filters:\n  and:\n    - file.inFolder(\"Fx\")\nformulas:\n  dbl: \"num * 2\"\nviews:\n  - type: table\n    name: T1\n";
    let order = "    order:\n      - file.name\n      - num\n      - str\n";
    // FMT-32 sort after order, bare id, primary first
    assert_eq!(w(B10, &[sort(t1(), &[("num", true), ("file.name", false)])]), format!("{head}{order}    sort:\n      - property: num\n        direction: DESC\n      - property: file.name\n        direction: ASC\n"));
    // FMT-32 Summarize → built-in, after order
    assert_eq!(w(B10, &[EditOp::Summary { view: t1(), col: "num".into(), summary: Some("Sum".into()) }]), format!("{head}{order}    summaries:\n      num: Sum\n"));
    // FMT-33 groupBy between name and order
    assert_eq!(w(B10, &[EditOp::GroupBy { view: t1(), group: Some(("str".into(), false)) }]), format!("{head}    groupBy:\n      property: str\n      direction: ASC\n{order}"));
    // FMT-34 hide column
    assert_eq!(w(B10, &[EditOp::HideColumn { view: t1(), id: "num".into() }]), format!("{head}    order:\n      - file.name\n      - str\n"));
    // FMT-35 properties after formulas, note. prefix
    assert_eq!(
        w(B10, &[EditOp::Property { id: "note.num".into(), key: "displayName".into(), value: Some(V::s("Nüm X")) }]),
        B10.replace("views:\n", "properties:\n  note.num:\n    displayName: Nüm X\nviews:\n")
    );
    // FMT-36 add view
    assert_eq!(w(B10, &[EditOp::AddView { kind: "table".into(), name: "View".into() }]), format!("{B10}  - type: table\n    name: View\n"));
    // FMT-37 limit after order (and before a later sort written after it)
    assert_eq!(w(B10, &[EditOp::Limit { view: t1(), limit: Some(3) }]), format!("{B10}    limit: 3\n"));
    assert_eq!(
        w(B10, &[EditOp::Limit { view: t1(), limit: Some(3) }, sort(t1(), &[("num", false)])]),
        format!("{B10}    sort:\n      - property: num\n        direction: ASC\n    limit: 3\n")
    );
    // FMT-45 quoting of written filter items
    let f = V::Map(vec![("and".into(), V::Seq(vec![V::s("str == \"o\""), V::s("!str.contains(\"o\")"), V::s("!str.isEmpty()"), V::s("tags.containsAny(\"a\")"), V::s("day == \"2024-06-01\"")]))]);
    assert_eq!(
        w(B10, &[EditOp::Filters { scope: Scope::Global, value: Some(f) }]),
        B10.replace("    - file.inFolder(\"Fx\")\n", "    - str == \"o\"\n    - '!str.contains(\"o\")'\n    - \"!str.isEmpty()\"\n    - tags.containsAny(\"a\")\n    - day == \"2024-06-01\"\n")
    );
    // view filters land between name and order
    let vf = V::Map(vec![("or".into(), V::Seq(vec![V::s("num > 5")]))]);
    assert_eq!(w(B10, &[EditOp::Filters { scope: Scope::View(t1()), value: Some(vf) }]), format!("{head}    filters:\n      or:\n        - num > 5\n{order}"));
    // FMT-47 Add formula → `Untitled: ""` + order entry, then rename + text in place
    let added = w(B10, &[EditOp::Formula { name: "Untitled".into(), expr: Some(String::new()) }, EditOp::AddColumn { view: t1(), id: "formula.Untitled".into() }]);
    assert_eq!(added, B10.replace("  dbl: \"num * 2\"\n", "  dbl: \"num * 2\"\n  Untitled: \"\"\n").replace("      - str\n", "      - str\n      - formula.Untitled\n"));
    let renamed = w(&added, &[EditOp::RenameFormula { from: "Untitled".into(), to: "plus one".into() }, EditOp::Formula { name: "plus one".into(), expr: Some("num + 1".into()) }]);
    assert_eq!(renamed, B10.replace("  dbl: \"num * 2\"\n", "  dbl: \"num * 2\"\n  plus one: num + 1\n").replace("      - str\n", "      - str\n      - formula.plus one\n"));
    assert!(!renamed.contains("Untitled"));
    // FMT-47 Add summary placeholder
    assert_eq!(w(B10, &[EditOp::Summary { view: t1(), col: "num".into(), summary: Some("new summary".into()) }]), format!("{B10}    summaries:\n      num: new summary\n"));
    // FMT-48 rename in place; list keys after order only when set
    let l = "views:\n  - type: list\n    name: Vlist\n    order:\n      - file.name\n";
    assert_eq!(
        w(l, &[EditOp::RenameView { view: ViewRef::at(0, "Vlist"), name: "My list".into() }, EditOp::ViewKey { view: ViewRef::at(0, "My list"), key: "markers".into(), value: Some(V::s("none")) }]),
        "views:\n  - type: list\n    name: My list\n    order:\n      - file.name\n    markers: none\n"
    );
    // cards keys
    assert_eq!(w(l, &[EditOp::ViewKey { view: ViewRef::at(0, "Vlist"), key: "cardSize".into(), value: Some(V::Num(200.0)) }]), format!("{l}    cardSize: 200\n"));
    // goal bases-p5, BASES-UI-26: picking an Image property writes `image: note.<prop>` after `order` (and after a
    // sort that follows order), before a later cards key; the fit / ratio keys follow it in stock order
    let cv = "views:\n  - type: cards\n    name: C\n    order:\n      - file.name\n    sort:\n      - property: file.name\n        direction: ASC\n    cardSize: 240\n";
    let ci = w(cv, &[EditOp::ViewKey { view: ViewRef::at(0, "C"), key: "image".into(), value: Some(V::s("note.cover")) }]);
    assert_eq!(ci, cv.replace("    cardSize: 240\n", "    image: note.cover\n    cardSize: 240\n"));
    assert_eq!(
        w(&ci, &[EditOp::ViewKey { view: ViewRef::at(0, "C"), key: "imageAspectRatio".into(), value: Some(V::Num(0.5)) }, EditOp::ViewKey { view: ViewRef::at(0, "C"), key: "imageFit".into(), value: Some(V::s("contain")) }]),
        cv.replace("    cardSize: 240\n", "    image: note.cover\n    imageFit: contain\n    imageAspectRatio: 0.5\n    cardSize: 240\n")
    );
    let co = "views:\n  - type: cards\n    name: C\n    order:\n      - file.name\n";
    assert_eq!(w(co, &[EditOp::ViewKey { view: ViewRef::at(0, "C"), key: "image".into(), value: Some(V::s("note.cover")) }]), format!("{co}    image: note.cover\n"));
    // UI-55 Manual → groupOrder after groupBy
    let g = w(B10, &[EditOp::GroupBy { view: t1(), group: Some(("str".into(), false)) }, EditOp::ViewKey { view: t1(), key: "groupOrder".into(), value: Some(V::Seq(vec![V::s("b"), V::s("a")])) }]);
    assert_eq!(g, format!("{head}    groupBy:\n      property: str\n      direction: ASC\n    groupOrder:\n      - b\n      - a\n{order}"));
    // removals: the key goes, nothing else
    let s = w(B10, &[sort(t1(), &[("num", false)])]);
    assert_eq!(w(&s, &[EditOp::ViewKey { view: t1(), key: "sort".into(), value: None }]), B10);
    assert_eq!(w(B10, &[EditOp::Formula { name: "dbl".into(), expr: None }]), B10.replace("formulas:\n  dbl: \"num * 2\"\n", ""));

    // D-3 line endings / BOM / empty file / comments in place
    let crlf = format!("\u{feff}{}", B10.replace('\n', "\r\n"));
    assert_eq!(w(&crlf, &[EditOp::Limit { view: t1(), limit: Some(5) }]), format!("\u{feff}{}", format!("{B10}    limit: 5\n").replace('\n', "\r\n")));
    // #750: the `Table` view an empty base shows is written along, so adding a view does not remove it
    assert_eq!(w("", &[EditOp::AddView { kind: "table".into(), name: "View".into() }]), "views:\n  - type: table\n    name: Table\n  - type: table\n    name: View\n");
    let c = "# keep\nviews:\n  # a\n  - type: table # t\n    name: T1 # n\n    # b\n    order: [file.name, num]   # flow kept\n    # c\n";
    assert_eq!(w(c, &[EditOp::Limit { view: t1(), limit: Some(2) }]), "# keep\nviews:\n  # a\n  - type: table # t\n    name: T1 # n\n    # b\n    order: [file.name, num]   # flow kept\n    limit: 2\n    # c\n");
    // the first key of a list item keeps the dash
    assert_eq!(w("views:\n  - name: V\n    type: table\n", &[EditOp::RenameView { view: ViewRef::at(0, "V"), name: "W x".into() }]), "views:\n  - name: W x\n    type: table\n");

    // refusals (D-3): anchors / aliases / tags in the touched span, file untouched
    let refused = |src: &str, op: EditOp| { let r = apply(src, &[op.clone()]); assert!(matches!(r, Err(WriteError::Refused(_))), "{src:?} {op:?} → {r:?}") };
    refused("formulas:\n  a: &x num\n  b: *x\nviews:\n  - type: table\n    name: T1\n", EditOp::Formula { name: "b".into(), expr: Some("num + 1".into()) });
    refused("formulas:\n  a: !!str 1\nviews:\n  - type: table\n    name: T1\n", EditOp::Formula { name: "a".into(), expr: Some("2".into()) });
    refused("views:\n  - &v\n    type: table\n    name: T1\n  - *v\n", EditOp::Limit { view: t1(), limit: Some(1) });
    // a comment inside a node that would be re-rendered
    refused("views:\n  - type: table\n    name: T1\n    order: [a,\n      # inside\n      b]\n", EditOp::HideColumn { view: t1(), id: "a".into() });
    // an anchor elsewhere does not block an edit of an unrelated node
    let a = "formulas:\n  a: &x num\n  b: *x\nviews:\n  - type: table\n    name: T1\n";
    assert_eq!(w(a, &[EditOp::Limit { view: t1(), limit: Some(1) }]), format!("{a}    limit: 1\n"));
    // the target view vanished → dropped (D-5)
    assert!(matches!(apply(B10, &[EditOp::Limit { view: ViewRef::at(3, "Gone"), limit: Some(1) }]), Err(WriteError::Dropped(_))));
    // invalid YAML → nothing written
    assert!(matches!(apply("views: [\n", &[EditOp::Limit { view: t1(), limit: Some(1) }]), Err(WriteError::Parse(_))));
}

/// goal bases-p5: the UI counts a note's ```base fences itself (bases.js noteFences: the embed's `nth`, live
/// preview and reading). It must agree with fence_span, or an embed writes into the wrong fence (FMT-43). The same
/// note and expectations are asserted on the JS side (tests/basesui.rs bases_ui_embeds "fence scan").
#[test]
fn bases_fence_count_matches_the_ui_scan() {
    let md = "intro line\r\n```js\r\nlet x = 1;\r\n```\r\n```base\r\nformulas:\r\n  me: 'this.file.basename'\r\n```\r\ntail ~~~ text\r\n~~~base\r\nviews: []\r\n~~~\r\n- item\r\n  ```base\r\n  views: []\r\n  ```\r\n```base x\r\nno\r\n```\r\n```base\r\nunclosed\r\n";
    assert_eq!(fence_src(md, 0).as_deref(), Some("formulas:\n  me: 'this.file.basename'\n"));
    assert_eq!(fence_src(md, 1).as_deref(), Some("views: []\n"));
    assert_eq!(fence_src(md, 2).as_deref(), Some("  views: []\n"));
    assert_eq!(fence_src(md, 3), None, "```base x is not a base fence; an unclosed fence ends the scan");
    assert_eq!(fence_src("```base\n```", 0).as_deref(), Some(""));
}

/* goal bases-p5a, BASES-SEM-29 / FMT-68 / §8 Q-KB-3: Kanban column drag and
   Add column write the view's `groupOrder` through the D-3 span writer —
   comments, unknown keys and key order keep their bytes, the op is applied to
   the file's CURRENT groupOrder (read-before-write rebase), BOM / CRLF kept. */

const KB: &str = "# board (kept)\nfilters:\n  and:\n    - file.inFolder(\"_new/KB\")\nviews:\n  - type: kanban\n    name: K\n    groupBy:\n      property: status\n      direction: ASC\n    # columns (kept)\n    groupOrder:\n      - doing\n      - todo\n      - done\n    x_board: { keep: 1 } # unknown (kept)\n    order:\n      - title\n";

fn k() -> ViewRef { ViewRef::at(0, "K") }
fn gk(s: &str) -> Option<String> { if s == "~" { None } else { Some(s.to_string()) } }
fn mv(key: &str, before: Option<&str>, shown: &[&str]) -> EditOp {
    EditOp::MoveGroup { view: k(), key: gk(key), before: before.map(gk), shown: shown.iter().map(|s| gk(s)).collect() }
}
fn order_of(src: &str) -> Option<Vec<Option<String>>> {
    opensidian_lib::bases::schema::parse_base(src).unwrap().views[0].group_order.clone()
}

#[test]
fn bases_write_group_order() {
    let list = "      - doing\n      - todo\n      - done\n";
    // drag `done` to the front: only the list lines change, byte-exact elsewhere
    let a = w(KB, &[mv("done", Some("doing"), &["doing", "todo", "done"])]);
    assert_eq!(a, KB.replace(list, "      - done\n      - doing\n      - todo\n"), "{a}");
    // drag `doing` to the end (before = None)
    let b = w(KB, &[mv("doing", None, &["doing", "todo", "done"])]);
    assert_eq!(b, KB.replace(list, "      - todo\n      - done\n      - doing\n"), "{b}");
    // the None column is YAML null
    let c = w(KB, &[mv("~", Some("todo"), &["doing", "todo", "done"])]);
    assert_eq!(order_of(&c), Some(vec![gk("doing"), None, gk("todo"), gk("done")]), "{c}");
    assert!(c.contains("      - null\n"), "{c}");
    // dropping a column onto its own place writes nothing
    assert_eq!(w(KB, &[mv("todo", Some("done"), &["doing", "todo", "done"])]), KB);

    // rebase: the board showed [doing, todo, done] but the file now lists [done, todo]
    // (changed outside): the drag moves within the CURRENT list, nothing stale comes back
    let ext = KB.replace(list, "      - done\n      - todo\n");
    let r = w(&ext, &[mv("todo", Some("done"), &["doing", "todo", "done"])]);
    assert_eq!(r, KB.replace(list, "      - todo\n      - done\n"), "{r}");

    // no groupOrder yet: the shown columns seed it, written after groupBy (stock key order)
    let plain = KB.replace("    # columns (kept)\n    groupOrder:\n", "").replace(list, "");
    let p = w(&plain, &[mv("doing", Some("~"), &["~", "", "doing", "todo"])]);
    assert_eq!(order_of(&p), Some(vec![gk("doing"), None, gk(""), gk("todo")]), "{p}");
    assert!(p.contains("      direction: ASC\n    groupOrder:\n      - doing\n      - null\n"), "{p}");
    assert!(p.contains("    x_board: { keep: 1 } # unknown (kept)\n") && p.starts_with("# board (kept)\n"), "{p}");

    // Add column (Q-KB-3): appends once; a listed key writes nothing
    let add = w(KB, &[EditOp::AddGroup { view: k(), key: gk("blocked"), shown: vec![] }]);
    assert_eq!(add, KB.replace(list, "      - doing\n      - todo\n      - done\n      - blocked\n"), "{add}");
    assert_eq!(w(KB, &[EditOp::AddGroup { view: k(), key: gk("todo"), shown: vec![] }]), KB);
    // `- 3` in the file names the `3` column
    let num = KB.replace("      - todo\n", "      - 3\n");
    assert_eq!(w(&num, &[EditOp::AddGroup { view: k(), key: gk("3"), shown: vec![] }]), num);

    // BOM + CRLF survive
    let crlf = format!("\u{feff}{}", KB.replace('\n', "\r\n"));
    let cr = w(&crlf, &[mv("done", Some("doing"), &[])]);
    assert_eq!(cr, format!("\u{feff}{}", a.replace('\n', "\r\n")));

    // the other views and an empty `groupOrder: []` (No columns): Add column fills it
    let empty = KB.replace(&format!("    groupOrder:\n{list}"), "    groupOrder: []\n");
    let e = w(&empty, &[EditOp::AddGroup { view: k(), key: gk("todo"), shown: vec![gk("doing")] }]);
    assert_eq!(order_of(&e), Some(vec![gk("todo")]), "{e}");
    // a view renamed outside: dropped, nothing written
    assert!(matches!(apply(KB, &[EditOp::MoveGroup { view: ViewRef::at(0, "Gone"), key: gk("done"), before: None, shown: vec![] }]), Err(WriteError::Dropped(_))));
}
