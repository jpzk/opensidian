// SPDX-License-Identifier: GPL-3.0-or-later
//! Bases P7: named engine tests for SPEC §2 [MUST] ids that the corpus
//! (tests/bases_corpus) exercises only implicitly. One test per id, named
//! after it, each asserting the requirement's observable rule through the
//! public query API (FileTable + parse_base + run_view). Harness
//! bin/chkids.sh counts these as `test` coverage.

use jiff::tz::TimeZone;
use opensidian_lib::bases::expr::value::DateStyle;
use opensidian_lib::bases::query::{count_text, run_view, Cell, FileTable, Line, Rendered, VaultFile};
use opensidian_lib::bases::schema::{parse_base, PARSE_PREFIX};

fn vf(p: &str, body: &str) -> VaultFile { VaultFile { path: p.into(), ctime_ms: 0.0, mtime_ms: 0.0, bytes: body.as_bytes().to_vec() } }

fn fm(p: &str, yaml: &str) -> VaultFile { vf(p, &format!("---\n{yaml}\n---\n")) }

fn table(files: &[VaultFile]) -> FileTable { FileTable::new(files, TimeZone::UTC, 0.0) }

/// one table view named T over `order`, plus extra view keys (already indented 4 spaces)
fn view(t: &FileTable, top: &str, order: &[&str], extra: &str) -> Rendered {
    let mut src = format!("{top}views:\n  - type: table\n    name: T\n    order:\n");
    for c in order { src.push_str(&format!("      - {c}\n")); }
    src.push_str(extra);
    let def = parse_base(&src).unwrap_or_else(|e| panic!("{src}\n{e:?}"));
    run_view(t, &def, 0, None, DateStyle::Iso).unwrap()
}

fn sort(dirs: &[(&str, &str)]) -> String {
    let mut s = "    sort:\n".to_string();
    for (p, d) in dirs { s.push_str(&format!("      - property: {p}\n        direction: {d}\n")); }
    s
}

fn paths(r: &Rendered) -> Vec<String> {
    r.lines.iter().filter_map(|l| if let Line::Row(p, _) = l { Some(p.clone()) } else { None }).collect()
}

/// BASES-SEM-2: number sort is numeric; null and missing sort last in ASC and in DESC.
#[test]
fn bases_must_sem_2_number_sort_nulls_last() {
    let t = table(&[fm("a.md", "n: 10"), fm("b.md", "n: 2"), fm("c.md", "n:"), vf("d.md", "no frontmatter"), fm("e.md", "n: -1.5")]);
    assert_eq!(paths(&view(&t, "", &["file.name", "n"], &sort(&[("n", "ASC")]))), ["e.md", "b.md", "a.md", "c.md", "d.md"]);
    assert_eq!(paths(&view(&t, "", &["file.name", "n"], &sort(&[("n", "DESC")]))), ["a.md", "b.md", "e.md", "c.md", "d.md"]);
}

/// BASES-SEM-3: text sort is natural (a9 < a10), case-insensitive, accent-folding, `""` first, missing last.
#[test]
fn bases_must_sem_3_text_sort() {
    let t = table(&[fm("1.md", "s: a10"), fm("2.md", "s: B"), fm("3.md", "s: é"), fm("4.md", "s: a9"), fm("5.md", "s: \"\""),
        vf("6.md", ""), fm("7.md", "s: b"), fm("8.md", "s: f")]);
    let got = paths(&view(&t, "", &["file.name", "s"], &sort(&[("s", "ASC")])));
    assert_eq!(got.first().map(String::as_str), Some("5.md"), "\"\" first: {got:?}");
    assert_eq!(got.last().map(String::as_str), Some("6.md"), "missing last: {got:?}");
    let pos = |p: &str| got.iter().position(|x| x == p).unwrap();
    assert!(pos("4.md") < pos("1.md"), "natural: a9 < a10 {got:?}");
    assert!(pos("1.md") < pos("2.md") && pos("1.md") < pos("7.md"), "a10 < b/B {got:?}");
    assert_eq!(pos("2.md").abs_diff(pos("7.md")), 1, "b and B adjacent (case-insensitive) {got:?}");
    assert!(pos("2.md") < pos("3.md") && pos("7.md") < pos("3.md") && pos("3.md") < pos("8.md"), "é folds to e: b < é < f {got:?}");
}

/// BASES-SEM-4: dates sort chronologically; booleans false before true; mixed-type columns never
/// crash and sort deterministically in both directions.
#[test]
fn bases_must_sem_4_dates_bools_mixed() {
    let t = table(&[fm("a.md", "d: 2024-03-01"), fm("b.md", "d: 2023-12-31"), fm("c.md", "d: 2024-01-15")]);
    assert_eq!(paths(&view(&t, "", &["file.name", "d"], &sort(&[("d", "ASC")]))), ["b.md", "c.md", "a.md"]);
    assert_eq!(paths(&view(&t, "", &["file.name", "d"], &sort(&[("d", "DESC")]))), ["a.md", "c.md", "b.md"]);
    let t = table(&[fm("a.md", "ok: true"), fm("b.md", "ok: false"), fm("c.md", "ok: true"), fm("d.md", "ok: false")]);
    assert_eq!(paths(&view(&t, "", &["file.name", "ok"], &sort(&[("ok", "ASC")]))), ["b.md", "d.md", "a.md", "c.md"]);
    let t = table(&[fm("a.md", "m: 3"), fm("b.md", "m: x"), fm("c.md", "m: true"), fm("d.md", "m: [1, 2]"), fm("e.md", "m: 2024-01-01"), vf("f.md", "")]);
    for dir in ["ASC", "DESC"] {
        let one = paths(&view(&t, "", &["file.name", "m"], &sort(&[("m", dir)])));
        let two = paths(&view(&t, "", &["file.name", "m"], &sort(&[("m", dir)])));
        assert_eq!(one, two, "deterministic {dir}");
        assert_eq!(one.len(), 6);
        assert_eq!(one.last().map(String::as_str), Some("f.md"), "missing last {dir}: {one:?}");
    }
}

/// BASES-SEM-5: ties break by ascending file.path; multi-key sort keeps empties last per key.
#[test]
fn bases_must_sem_5_ties_and_multikey() {
    let t = table(&[fm("x.md", "p: 1\nq: b"), fm("y.md", "p: 1\nq: a"), fm("z.md", "p: 2"), fm("w.md", "p: 1\nq: a"), fm("v.md", "p: 1")]);
    assert_eq!(paths(&view(&t, "", &["file.name", "p", "q"], &sort(&[("p", "ASC"), ("q", "ASC")]))), ["w.md", "y.md", "x.md", "v.md", "z.md"]);
    assert_eq!(paths(&view(&t, "", &["file.name", "p", "q"], &sort(&[("p", "ASC"), ("q", "DESC")]))), ["x.md", "w.md", "y.md", "v.md", "z.md"]);
}

fn group_by(p: &str, dir: &str) -> String { format!("    groupBy:\n      property: {p}\n      direction: {dir}\n") }

/// BASES-SEM-6: groupBy = exact-value (case-sensitive) groups; `""` = blank label first;
/// missing/null = None last in ASC and DESC; a list value is one group (not exploded).
#[test]
fn bases_must_sem_6_group_by() {
    let t = table(&[fm("a.md", "st: todo"), fm("b.md", "st: Todo"), fm("c.md", "st: \"\""), vf("d.md", ""), fm("e.md", "st:"),
        fm("f.md", "st: [todo, doing]"), fm("g.md", "st: todo")]);
    let r = view(&t, "", &["file.name", "st"], &group_by("st", "ASC"));
    assert_eq!(r.groups.len(), 5, "{:?}", r.groups);
    assert_eq!(r.groups[0].label, "", "blank group first: {:?}", r.groups);
    assert_eq!(r.groups[0].rows, ["c.md"]);
    let last = r.groups.last().unwrap();
    assert!(last.null && last.label == "None", "None last: {:?}", r.groups);
    assert_eq!({ let mut x = last.rows.clone(); x.sort(); x }, ["d.md", "e.md"]);
    let todo = r.groups.iter().find(|g| g.label == "todo").expect("todo group");
    assert_eq!(todo.rows, ["a.md", "g.md"], "case-sensitive: Todo is its own group");
    assert!(r.groups.iter().any(|g| g.label == "Todo" && g.rows == ["b.md"]));
    assert_eq!(r.groups.iter().filter(|g| g.rows.contains(&"f.md".to_string())).count(), 1, "list = one group");
    assert_eq!(r.count, 7);
    let d = view(&t, "", &["file.name", "st"], &group_by("st", "DESC"));
    assert!(d.groups.last().unwrap().null, "None last in DESC too: {:?}", d.groups);
    assert_eq!(d.groups.len(), 5);
}

/// BASES-SEM-7 (= BASES-FMT-13): limit applies after filter + sort; the count shows N.
#[test]
fn bases_must_sem_7_limit_after_filter_sort() {
    let files: Vec<VaultFile> = (1..=6).map(|i| fm(&format!("n{i}.md"), &format!("n: {i}"))).collect();
    let t = table(&files);
    let r = view(&t, "", &["file.name", "n"], &format!("    filters: 'n > 1'\n{}    limit: 2\n", sort(&[("n", "DESC")])));
    assert_eq!(paths(&r), ["n6.md", "n5.md"]);
    assert_eq!(count_text(r.count), "2 results");
}

/// BASES-SEM-9 (= BASES-FMT-41): a formula error is per cell (error cell model), sibling
/// cells render, the count is unaffected.
#[test]
fn bases_must_sem_9_formula_error_per_cell() {
    let t = table(&[fm("a.md", "n: 1"), fm("b.md", "n: 2")]);
    let r = view(&t, "formulas:\n  ok: 'n + 1'\n  bad: 'nosuchfn(1)'\n", &["file.name", "formula.ok", "formula.bad"], "");
    assert_eq!(r.count, 2);
    for (p, want) in [("a.md", "2"), ("b.md", "3")] {
        let k = &r.kinds[p];
        assert_eq!(k[2], Cell::Err, "{p}: {k:?}");
        assert_ne!(k[1], Cell::Err);
        let cells = r.lines.iter().find_map(|l| match l { Line::Row(q, c) if q == p => Some(c.clone()), _ => None }).unwrap();
        assert_eq!(cells[1], want, "sibling renders");
        assert!(cells[2].contains("nosuchfn"), "error text in the cell: {cells:?}");
    }
}

/// BASES-SEM-10 (= BASES-FMT-1): invalid YAML → a parse banner with a position, no table.
#[test]
fn bases_must_sem_10_invalid_yaml_banner() {
    for src in ["views: [\n", "filters:\n\tand: x\n", "a: 1\na: 2\n"] {
        let e = parse_base(src).expect_err(src);
        assert!(e.banner.starts_with(PARSE_PREFIX), "{e:?}");
        assert!(e.line >= 1 && e.col >= 1, "{e:?}");
        assert!(e.line as usize <= src.lines().count() + 1, "position inside the input: {e:?}");
    }
}

fn summary_of(r: &Rendered) -> Vec<String> {
    r.lines.iter().rev().find_map(|l| if let Line::Summary(c) = l { Some(c.clone()) } else { None }).expect("summary row")
}

/// BASES-SEM-11: Median over numbers, population Stddev, Empty counts null/absent only (`""` is filled).
#[test]
fn bases_must_sem_11_summaries() {
    let s = |vals: &[&str], sum: &str| {
        let files: Vec<VaultFile> = vals.iter().enumerate().map(|(i, v)| fm(&format!("r{i}.md"), &format!("x: {v}"))).collect();
        let t = table(&files);
        summary_of(&view(&t, "", &["file.name", "x"], &format!("    summaries:\n      x: {sum}\n")))[1].clone()
    };
    assert_eq!(s(&["10", "1", "3"], "Median"), "Median\n3");
    assert_eq!(s(&["2", "4", "4", "4", "5", "5", "7", "9"], "Stddev"), "Stddev\n2");
    assert_eq!(s(&["1", "\"\"", ""], "Empty"), "Empty\n1");
    assert_eq!(s(&["1", "\"\"", ""], "Filled"), "Filled\n2");
}

/// BASES-SEM-12: mixed-type group keys: 42 == "42" share a group; sorting a mixed column is
/// deterministic and never panics.
#[test]
fn bases_must_sem_12_mixed_group_and_sort() {
    let t = table(&[fm("a.md", "v: 42"), fm("b.md", "v: \"42\""), fm("c.md", "v: x"), fm("d.md", "v: true"), fm("e.md", "v: [1]")]);
    let r = view(&t, "", &["file.name", "v"], &group_by("v", "ASC"));
    assert!(r.groups.iter().any(|g| g.rows == ["a.md", "b.md"]), "42 == \"42\": {:?}", r.groups);
    assert_eq!(r.groups.iter().map(|g| g.rows.len()).sum::<usize>(), 5);
    for dir in ["ASC", "DESC"] {
        let a = paths(&view(&t, "", &["file.name", "v"], &sort(&[("v", dir)])));
        assert_eq!(a, paths(&view(&t, "", &["file.name", "v"], &sort(&[("v", dir)]))));
        assert_eq!(a.len(), 5);
    }
}

/// BASES-SEM-18: non-md rows carry file.* only: file.name shows the extension, tags and note props blank.
#[test]
fn bases_must_sem_18_non_md_rows() {
    let t = table(&[vf("pic.png", "---\nx: 1\ntags: [a]\n---\n#b"), fm("n.md", "x: 1")]);
    let r = view(&t, "", &["file.name", "file.ext", "x", "file.tags"], "");
    let row = |p: &str| r.lines.iter().find_map(|l| match l { Line::Row(q, c) if q == p => Some(c.clone()), _ => None }).unwrap();
    let png = row("pic.png");
    assert_eq!(png[0], "pic.png");
    assert_eq!(png[1], "png");
    assert_eq!((png[2].as_str(), png[3].as_str()), ("", ""), "non-md: no note props, no tags");
    assert_eq!(row("n.md")[2], "1");
}

/// BASES-SEM-20: hasTag matches nested children on `/` boundaries; file.tags = body + frontmatter,
/// exact duplicates removed.
#[test]
fn bases_must_sem_20_tags() {
    let t = table(&[fm("a.md", "tags: [p/q]"), fm("b.md", "tags: [pq]"), vf("c.md", "---\ntags: [p]\n---\nbody #p #r\n"), fm("d.md", "x: 1")]);
    let r = view(&t, "", &["file.name"], "    filters: 'file.hasTag(\"p\")'\n");
    assert_eq!(paths(&r), ["a.md", "c.md"], "p matches p/q and p, not pq");
    let r = view(&t, "", &["file.name", "file.tags"], "    filters: 'file.name == \"c\"'\n");
    match &r.kinds["c.md"][1] {
        Cell::Chips(c) => assert_eq!(c.len(), 2, "p (fm + body, deduped) and r: {c:?}"),
        k => panic!("file.tags cell: {k:?}"),
    }
}

/// first row's cells of a one-note table with `formulas` rendered as columns (corpus DateStyle::Blank)
fn formula_cells(files: &[VaultFile], formulas: &[(&str, &str)]) -> Vec<String> {
    let t = table(files);
    let mut src = "filters: 'file.name == \"fx01\"'\nformulas:\n".to_string();
    for (k, v) in formulas { src.push_str(&format!("  {k}: '{v}'\n")); }
    src.push_str("views:\n  - type: table\n    name: F\n    order:\n      - file.name\n");
    for (k, _) in formulas { src.push_str(&format!("      - formula.{k}\n")); }
    let def = parse_base(&src).unwrap_or_else(|e| panic!("{src}\n{e:?}"));
    let r = run_view(&t, &def, 0, None, DateStyle::Blank).unwrap();
    r.lines.iter().find_map(|l| if let Line::Row(_, c) = l { Some(c[1..].to_vec()) } else { None }).expect("fx01 row")
}

/// BASES-FMT-51: durations take integer amounts only; a non-duration string after `date +`
/// concatenates, so `.format()` on it is a String error. (Values as observed, corpus 1153.)
#[test]
fn bases_must_fmt_51_duration_integers_and_concat() {
    let got = formula_cells(&[vf("fx01.md", "")], &[
        ("a", r#"duration("1y")"#), ("b", r#"(date("2024-01-31 12:00") + "1y").format("YYYY-MM-DD HH:mm:ss")"#),
        ("c", r#"duration("1.5h").hours"#), ("d", r#"duration("1.5h")"#),
        ("e", r#"(date("2024-01-31 12:00") + "1.5h").format("YYYY-MM-DD HH:mm:ss")"#),
    ]);
    assert_eq!(got, ["a year", "2025-01-31 12:00:00", "", "", r#"Cannot find function "format" on type String"#]);
}

/// BASES-FMT-52: years >= 10000 print unpadded; out-of-range dates render `Invalid date`;
/// y = 365.2425 d for conversions and rendering. (Values as observed, corpus 1155.)
#[test]
fn bases_must_fmt_52_date_duration_ranges() {
    let got = formula_cells(&[vf("fx01.md", "")], &[
        ("a", r#"duration("10000y").hours"#), ("b", r#"duration("10000y")"#),
        ("c", r#"(date("2024-01-31 12:00") + "10000y").format("YYYY-MM-DD HH:mm:ss")"#),
        ("d", r#"duration("99999999d")"#), ("e", r#"(date("2024-01-31 12:00") + "99999999d").format("YYYY-MM-DD HH:mm:ss")"#),
    ]);
    assert_eq!(got, ["87658200", "10000 years", "12024-01-31 12:00:00", "273791 years", "Invalid date"]);
}

/// BASES-FMT-59: a link value coerces to its display text for string methods and comparison
/// (`lnk.length` 4, `lnk.lower()` fx02, `== "fx02"` and `== "[[fx02]]"` both true).
#[test]
fn bases_must_fmt_59_link_coercion() {
    let files = [fm("fx01.md", r#"lnk: "[[fx02]]""#), fm("fx02.md", "x: 1")];
    assert_eq!(formula_cells(&files, &[("a", "lnk.length"), ("b", "lnk.lower()")]), ["4", "fx02"]);
    let t = table(&files);
    for f in [r#"lnk == "fx02""#, r#"lnk == "[[fx02]]""#] {
        let r = view(&t, &format!("filters: '{f}'\n"), &["file.name"], "");
        assert_eq!(paths(&r), ["fx01.md"], "{f}");
    }
}

/// BASES-SEM-32 (evaluation side): filter string literals with `"` and `\` evaluate as written;
/// the write side (filter editor escaping) is asserted in src/bases/filterui/tests.rs.
#[test]
fn bases_must_sem_32_filter_literal_escapes() {
    let t = table(&[fm("a.md", r#"q: 'say "hi" c:\x'"#), fm("b.md", "q: say hi"), fm("c.md", r#"q: 'say "hi" c:x'"#)]);
    let r = view(&t, r#"filters: 'q == "say \"hi\" c:\\x"'
"#, &["file.name", "q"], "");
    assert_eq!(paths(&r), ["a.md"]);
}
