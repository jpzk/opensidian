// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* basescmd/edit.rs unit tests: bases_edit (span write on the current bytes,
   rebase over an external write, 0-byte no-op, Refused, Dropped, parse
   error), filter rows round trip, CSV / TSV, D-6 plan + create, SEM-31. */

use super::*;
use crate::basescmd::{close, open, Ask};
use std::fs;
use std::path::PathBuf;

fn vault(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("opensidian-basesedit-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join(".obsidian")).unwrap();
    d
}

fn h(d: &Path, rel: &str) -> u64 { open(d, rel, None).unwrap()["handle"].as_u64().unwrap() }

fn read(d: &Path, rel: &str) -> String { fs::read_to_string(d.join(rel)).unwrap() }

const BASE: &str = "# keep me\nviews:\n  - type: table\n    name: T\n    order:\n      - file.name\n      - n\n    x-unknown: [1, 2] # mine\n";

#[test]
fn bases_edit_span_write_rebase_and_noop() {
    let _iso = crate::basescmd::test_iso();
    let d = vault("write");
    fs::write(d.join("v.base"), BASE).unwrap();
    let hd = h(&d, "v.base");
    let op = json!({"kind": "sort", "view": {"index": 0, "name": "T"}, "sort": [{"property": "n", "direction": "DESC"}]});
    let r = edit(&d, hd, &op).unwrap();
    let want = format!("{BASE}    sort:\n      - property: n\n        direction: DESC\n");
    // stock's position is right after `order`; the unknown key and both comments keep their bytes
    let got = read(&d, "v.base");
    assert!(got.starts_with("# keep me\n") && got.contains("    x-unknown: [1, 2] # mine\n"), "{got}");
    assert!(got.contains("      - n\n    sort:\n      - property: n\n        direction: DESC\n"), "{got}");
    assert_eq!(got.len(), want.len());
    assert_eq!(r["bytesWritten"].as_u64(), Some(got.len() as u64), "{r}");
    assert!(r["refused"].is_null() && r["dropped"].is_null() && r["error"].is_null());
    assert_eq!(r["def"]["handle"].as_u64(), Some(hd), "the handle is re-read in place");

    // the same op again: nothing to write, bytes and mtime untouched
    let m0 = fs::metadata(d.join("v.base")).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let r = edit(&d, hd, &op).unwrap();
    assert_eq!(r["bytesWritten"], 0);
    assert_eq!(fs::metadata(d.join("v.base")).unwrap().modified().unwrap(), m0);
    assert_eq!(read(&d, "v.base"), got);

    // an external write lands (sync / editor); the next UI op is applied ON TOP of it (D-5)
    let ext = got.replace("# keep me\n", "# keep me\nfilters: 'file.ext == \"md\"'\n");
    fs::write(d.join("v.base"), &ext).unwrap();
    let r = edit(&d, hd, &json!([{"kind": "limit", "view": {"index": 0, "name": "T"}, "limit": 5}])).unwrap();
    let got = read(&d, "v.base");
    assert!(got.contains("filters: 'file.ext == \"md\"'\n") && got.contains("    limit: 5\n") && got.contains("direction: DESC"), "{got}");
    assert!(r["bytesWritten"].as_u64().unwrap() > 0);
    close(hd);
    assert!(edit(&d, hd, &op).is_err(), "closed handle");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn bases_edit_refused_dropped_parse() {
    let _iso = crate::basescmd::test_iso();
    let d = vault("refuse");
    // anchors/aliases in the touched view: D-3 notice, no write
    let anchored = "views:\n  - &v\n    type: table\n    name: T1\n  - *v\n";
    fs::write(d.join("a.base"), anchored).unwrap();
    let ha = h(&d, "a.base");
    let r = edit(&d, ha, &json!({"kind": "limit", "view": {"index": 0, "name": "T1"}, "limit": 3})).unwrap();
    assert!(r["refused"].is_string(), "{r}");
    assert_eq!(r["bytesWritten"], 0);
    assert_eq!(read(&d, "a.base"), anchored);

    // the view was renamed outside: the op is dropped, nothing written
    fs::write(d.join("b.base"), BASE).unwrap();
    let hb = h(&d, "b.base");
    let r = edit(&d, hb, &json!({"kind": "limit", "view": {"index": 0, "name": "Gone"}, "limit": 3})).unwrap();
    assert!(r["dropped"].is_string(), "{r}");
    assert_eq!(read(&d, "b.base"), BASE);

    // invalid YAML on disk: the op waits, the bytes stay
    fs::write(d.join("b.base"), "views: [\n").unwrap();
    let r = edit(&d, hb, &json!({"kind": "limit", "view": {"index": 0, "name": "T"}, "limit": 3})).unwrap();
    assert!(r["error"].as_str().unwrap().starts_with("Unable to parse your base file:"), "{r}");
    assert_eq!(read(&d, "b.base"), "views: [\n");

    // invalid UTF-8: never rewritten through a lossy decode
    fs::write(d.join("b.base"), b"views:\n  - type: table\n    name: T # \xff\n").unwrap();
    let r = edit(&d, hb, &json!({"kind": "limit", "view": {"index": 0, "name": "T"}, "limit": 3})).unwrap();
    assert!(r["refused"].is_string(), "{r}");
    assert_eq!(fs::read(d.join("b.base")).unwrap(), b"views:\n  - type: table\n    name: T # \xff\n");

    // malformed ops are errors before any IO
    for bad in [json!({}), json!({"kind": "nope"}), json!({"kind": "limit", "view": {"index": 0}, "limit": 0}),
                json!({"kind": "sort", "view": {"index": 0}, "sort": [{"property": "n", "direction": "UP"}]})] {
        assert!(edit(&d, hb, &bad).is_err(), "{bad}");
    }
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn bases_edit_ops_decode_every_kind() {
    let _iso = crate::basescmd::test_iso();
    let t = Types(BTreeMap::new());
    let v = json!({"index": 1, "name": "B"});
    let vr = ViewRef { index: 1, name: Some("B".into()) };
    let cases: Vec<(J, EditOp)> = vec![
        (json!({"kind": "groupBy", "view": v, "group": {"property": "s", "direction": "ASC"}}), EditOp::GroupBy { view: vr.clone(), group: Some(("s".into(), false)) }),
        (json!({"kind": "groupBy", "view": v, "group": null}), EditOp::GroupBy { view: vr.clone(), group: None }),
        (json!({"kind": "hideColumn", "view": v, "id": "n"}), EditOp::HideColumn { view: vr.clone(), id: "n".into() }),
        (json!({"kind": "addColumn", "view": v, "id": "formula.f"}), EditOp::AddColumn { view: vr.clone(), id: "formula.f".into() }),
        (json!({"kind": "moveColumn", "view": v, "id": "n", "to": 0}), EditOp::MoveColumn { view: vr.clone(), id: "n".into(), to: 0 }),
        (json!({"kind": "limit", "view": v, "limit": null}), EditOp::Limit { view: vr.clone(), limit: None }),
        (json!({"kind": "summary", "view": v, "col": "n", "summary": "Sum"}), EditOp::Summary { view: vr.clone(), col: "n".into(), summary: Some("Sum".into()) }),
        (json!({"kind": "viewKey", "view": v, "key": "groupOrder", "value": ["b", "a"]}), EditOp::ViewKey { view: vr.clone(), key: "groupOrder".into(), value: Some(V::Seq(vec![V::s("b"), V::s("a")])) }),
        (json!({"kind": "moveGroup", "view": v, "key": "done", "before": null, "shown": ["a", null]}), EditOp::MoveGroup { view: vr.clone(), key: Some("done".into()), before: Some(None), shown: vec![Some("a".into()), None] }),
        (json!({"kind": "moveGroup", "view": v, "key": null}), EditOp::MoveGroup { view: vr.clone(), key: None, before: None, shown: vec![] }),
        (json!({"kind": "addGroup", "view": v, "key": "blocked", "shown": []}), EditOp::AddGroup { view: vr.clone(), key: Some("blocked".into()), shown: vec![] }),
        (json!({"kind": "renameView", "view": v, "name": "C"}), EditOp::RenameView { view: vr.clone(), name: "C".into() }),
        (json!({"kind": "addView", "type": "cards", "name": "View"}), EditOp::AddView { kind: "cards".into(), name: "View".into() }),
        (json!({"kind": "removeView", "view": v}), EditOp::RemoveView { view: vr.clone() }),
        (json!({"kind": "duplicateView", "view": v, "name": "B 2"}), EditOp::DuplicateView { view: vr.clone(), name: "B 2".into() }),
        (json!({"kind": "formula", "name": "Untitled", "expr": "x + y"}), EditOp::Formula { name: "Untitled".into(), expr: Some("x + y".into()) }),
        (json!({"kind": "renameFormula", "from": "a", "to": "b"}), EditOp::RenameFormula { from: "a".into(), to: "b".into() }),
        (json!({"kind": "property", "id": "n", "key": "displayName", "value": "N"}), EditOp::Property { id: "n".into(), key: "displayName".into(), value: Some(V::s("N")) }),
        (json!({"kind": "filters", "scope": "view", "view": v, "value": null}), EditOp::Filters { scope: Scope::View(vr.clone()), value: None }),
    ];
    for (j, want) in cases {
        assert_eq!(decode(&j, &t).unwrap(), want, "{j}");
    }
}

#[test]
fn bases_edit_filter_rows_round_trip() {
    let _iso = crate::basescmd::test_iso();
    let d = vault("filters");
    fs::write(d.join(".obsidian/types.json"), r#"{"types":{"num":"number","Tags":"tags"}}"#).unwrap();
    let src = "filters:\n  and:\n    - file.inFolder(\"P\")\n    - '!num.isEmpty()'\nviews:\n  - type: table\n    name: T\n    filters:\n      or:\n        - tags.contains(\"a\")\n        - day > date(\"2024-01-01\")\n";
    fs::write(d.join("f.base"), src).unwrap();
    let hd = h(&d, "f.base");
    let j = filter_rows(&d, hd, 0).unwrap();
    let g = &j["global"];
    assert_eq!(g["conj"], "and");
    assert_eq!(g["items"][0], json!({"t": "row", "prop": "file", "type": "file", "op": "in-folder", "value": "P", "src": "file.inFolder(\"P\")"}));
    assert_eq!(g["items"][1]["op"], "is-not-empty");
    assert_eq!(g["items"][1]["type"], "number");
    assert_eq!(j["view"]["conj"], "or");
    assert_eq!(j["view"]["items"][0]["type"], "list", "types.json names are case-insensitive");
    assert_eq!(j["view"]["items"][1]["t"], "raw");
    assert_eq!(j["viewName"], "T");
    assert_eq!(j["menus"]["text"].as_array().unwrap().len(), 14);
    assert_eq!(j["menus"]["datetime"].as_array().unwrap().len(), 0);
    assert!(filter_rows(&d, hd, 7).unwrap()["view"].is_null());

    // the editor sends the tree back unchanged: 0 bytes
    let r = edit(&d, hd, &json!({"kind": "filters", "scope": "global", "tree": g})).unwrap();
    assert_eq!(r["bytesWritten"], 0, "{r}");
    assert_eq!(read(&d, "f.base"), src);

    // change the operator of row 2 (value-less), add a row and an empty one (not persisted)
    let mut g2 = g.clone();
    g2["items"][1] = json!({"t": "row", "prop": "num", "op": "ge", "value": 5});
    g2["items"].as_array_mut().unwrap().push(json!({"t": "row", "prop": "status", "op": "is-not", "value": "done"}));
    g2["items"].as_array_mut().unwrap().push(json!({"t": "row", "prop": "", "op": "is", "value": null}));
    edit(&d, hd, &json!({"kind": "filters", "scope": "global", "tree": g2})).unwrap();
    let got = read(&d, "f.base");
    assert!(got.starts_with("filters:\n  and:\n    - file.inFolder(\"P\")\n    - num >= 5\n    - status != \"done\"\nviews:\n"), "{got}");
    assert!(got.ends_with("        - day > date(\"2024-01-01\")\n"), "{got}");

    // This view: removing every row removes the view's `filters` key
    edit(&d, hd, &json!({"kind": "filters", "scope": "view", "view": {"index": 0, "name": "T"}, "tree": {"conj": "or", "items": []}})).unwrap();
    assert!(!read(&d, "f.base").contains("    filters:"), "{}", read(&d, "f.base"));
    // an operator from another type's menu is refused before any write
    assert!(edit(&d, hd, &json!({"kind": "filters", "tree": {"conj": "and", "items": [{"t": "row", "prop": "num", "op": "contains", "value": "x"}]}})).is_err());
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn bases_edit_csv_and_tsv() {
    let _iso = crate::basescmd::test_iso();
    assert_eq!(table_text(&["a".into(), "b c".into()], &[&vec!["x,y".into(), "say \"hi\"".into()], &vec!["l1\nl2".into(), "t\tab".into()]], false),
        "a,b c\n\"x,y\",\"say \"\"hi\"\"\"\n\"l1\nl2\",t\tab\n");
    assert_eq!(table_text(&["a".into(), "b".into()], &[&vec!["l1\nl2".into(), "t\tab".into()]], true), "a\tb\nl1 l2\tt ab\n");

    let d = vault("csv");
    fs::write(d.join("a.md"), "---\nn: 1\ns: \"x, y\"\n---\n").unwrap();
    fs::write(d.join("b.md"), "---\nn: 2\ns: plain\n---\n").unwrap();
    fs::write(d.join("v.base"), "filters: 'file.ext == \"md\"'\nviews:\n  - type: table\n    name: T\n    groupBy:\n      property: n\n      direction: ASC\n    order: [n, s]\n    summaries:\n      n: Sum\n").unwrap();
    let hd = h(&d, "v.base");
    let a = Ask { handle: hd, view: Some("T"), this: None, from: 0, to: 0, search: "", tz: "UTC", fresh: true, now_ms: 0.0, remote_ok: false };
    let j = csv(&d, &a, false).unwrap();
    // group headings and summaries are not rows
    assert_eq!(j["text"], "n,s\n1,\"x, y\"\n2,plain\n", "{j}");
    assert_eq!(j["rows"], 2);
    let j = csv(&d, &Ask { search: "plain", ..a }, true).unwrap();
    assert_eq!(j["text"], "n\ts\n2\tplain\n", "search applies to Copy too");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn bases_edit_new_item_plan_and_create() {
    let _iso = crate::basescmd::test_iso();
    let d = vault("new");
    fs::write(d.join(".obsidian/types.json"), r#"{"types":{"num":"number","tags":"tags","done":"checkbox"}}"#).unwrap();
    let src = "filters:\n  and:\n    - file.inFolder(\"Projects/Active\")\n    - status == \"open\"\nviews:\n  - type: table\n    name: T\n    filters:\n      and:\n        - num == 3\n        - done == false\n        - tags == \"a\"\n        - file.inFolder(\"Other\")\n        - prio > 2\n        - or:\n            - owner == \"me\"\n            - owner == \"you\"\n        - flag == \"yes\"\n  - type: table\n    name: Ghost\n    filters: file.hasLink(\"[[Ghost]]\")\n";
    fs::write(d.join("n.base"), src).unwrap();
    let hd = h(&d, "n.base");
    let files = |d: &Path| { let mut v: Vec<String> = walk_names(d); v.sort(); v };
    let before = files(&d);

    // the plan creates nothing (Escape after opening the popover writes nothing)
    let p = new_item(&d, hd, 0, None, "Inbox", None).unwrap();
    assert_eq!(p["folder"], "Projects/Active", "first file.inFolder, All views first");
    assert_eq!(p["content"], "---\nstatus: open\nnum: 3\ndone: false\ntags:\n  - a\nflag: \"yes\"\n---\n", "{p}");
    assert_eq!(files(&d), before);

    // BASES-SEM-31: a non-simple filter pre-fills nothing (0 bytes); no inFolder → the default folder
    let p = new_item(&d, hd, 1, None, "/Inbox/", None).unwrap();
    // the All views conjuncts still apply to view 1
    assert_eq!(p["folder"], "Projects/Active");
    fs::write(d.join("g.base"), "views:\n  - type: table\n    name: Ghost\n    filters: file.hasLink(\"[[Ghost]]\")\n").unwrap();
    let hg = h(&d, "g.base");
    let p = new_item(&d, hg, 0, None, "/Inbox/", None).unwrap();
    assert_eq!(p, json!({"folder": "Inbox", "content": ""}));

    // confirm: created O_EXCL with the plan's content (folders made as needed)
    let r = new_item(&d, hd, 0, Some(" Fresh "), "Inbox", None).unwrap();
    assert_eq!(r["path"], "Projects/Active/Fresh.md");
    assert_eq!(read(&d, "Projects/Active/Fresh.md"), "---\nstatus: open\nnum: 3\ndone: false\ntags:\n  - a\nflag: \"yes\"\n---\n");
    assert!(new_item(&d, hd, 0, Some("Fresh.md"), "Inbox", None).is_err(), "never an overwrite");
    let r = new_item(&d, hg, 0, Some("Ghosted"), "Inbox", None).unwrap();
    assert_eq!(r["path"], "Inbox/Ghosted.md");
    assert_eq!(fs::metadata(d.join("Inbox/Ghosted.md")).unwrap().len(), 0, "SEM-31: 0 bytes");
    for bad in ["", "  ", "../x", "a/b", ".hidden", "x\u{7}"] {
        assert!(new_item(&d, hg, 0, Some(bad), "Inbox", None).is_err(), "{bad:?}");
    }
    assert!(new_item(&d, hg, 0, Some("ok"), "../up", None).is_err());
    let _ = fs::remove_dir_all(&d);
}

fn walk_names(d: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut st = vec![d.to_path_buf()];
    while let Some(p) = st.pop() {
        for e in fs::read_dir(&p).unwrap().flatten() {
            let q = e.path();
            if q.is_dir() { st.push(q) } else { out.push(q.strip_prefix(d).unwrap().to_string_lossy().into_owned()) }
        }
    }
    out
}

#[test]
fn bases_view_conf_props_groups() {
    let _iso = crate::basescmd::test_iso();
    let d = vault("conf");
    fs::write(d.join("a.md"), "---\nstatus: todo\nn: 1\n---\n").unwrap();
    fs::write(d.join("b.md"), "---\nstatus: Todo\n---\n").unwrap();
    fs::write(d.join("c.md"), "---\nstatus: todo\n---\n").unwrap();
    fs::write(d.join("e.md"), "no frontmatter\n").unwrap();
    fs::write(d.join(".obsidian/types.json"), "{\"types\":{\"n\":\"number\"}}").unwrap();
    fs::write(d.join("v.base"), "filters: 'file.ext == \"md\"'\nformulas:\n  dbl: n * 2\nviews:\n  - type: table\n    name: T\n    groupBy:\n      property: status\n      direction: ASC\n    groupOrder: [todo]\n    limit: 1\n  - type: table\n    name: U\n").unwrap();
    let hd = h(&d, "v.base");
    let j = conf(&d, hd, Some("T"), "UTC", 0.0).unwrap();
    assert!(j["error"].is_null(), "{j}");
    assert_eq!(j["viewIx"], 0);
    assert_eq!(j["doc"]["views"][0]["groupBy"]["property"], "status", "{j}");
    let ids: Vec<&str> = j["props"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert_eq!(&ids[..13], &FILE_IDS[..]);
    assert_eq!(&ids[13..], &["note.n", "note.status", "formula.dbl"], "{j}");
    let p = |id: &str| j["props"].as_array().unwrap().iter().find(|p| p["id"] == id).unwrap().clone();
    assert_eq!(p("file.name")["name"], "file name");
    assert_eq!(p("note.n")["type"], "number");
    assert_eq!(p("file.mtime")["type"], "datetime");
    // Manual (UI-55): groups over ALL filtered rows (groupOrder + limit ignored), case-sensitive, None last
    let g: Vec<(String, u64)> = j["groups"].as_array().unwrap().iter().map(|g| (g["label"].as_str().unwrap().to_string(), g["count"].as_u64().unwrap())).collect();
    assert_eq!(g, vec![("todo".to_string(), 2), ("Todo".to_string(), 1), ("None".to_string(), 1)], "{j}");
    assert!(j["groups"].as_array().unwrap().last().unwrap()["key"].is_null());
    let j = conf(&d, hd, Some("U"), "UTC", 0.0).unwrap();
    assert_eq!(j["viewIx"], 1);
    assert!(j["groups"].is_null(), "no groupBy, no group rows");
    close(hd);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn bases_search_fold_diacritics() {
    let _iso = crate::basescmd::test_iso();
    use crate::basescmd::search_fold;
    // BASES-UI-14 v2: `cafe` matches Café / CAFÉ, `resume` matches résumé, combining marks drop
    assert_eq!(search_fold("Café"), "cafe");
    assert_eq!(search_fold("CAFÉ"), "cafe");
    assert_eq!(search_fold("résumé"), "resume");
    assert_eq!(search_fold("cafe\u{301}"), "cafe");
    assert_eq!(search_fold("Ärger Øre"), "arger øre", "ø has no decomposition");
}

#[test]
fn bases_filter_convert_and_formula_check() {
    let _iso = crate::basescmd::test_iso();
    let d = vault("convert");
    fs::write(d.join(".obsidian/types.json"), r#"{"types":{"num":"number","file":"text"}}"#).unwrap();
    // `</>` on a structured row: its expression (picker id note.num written bare, as stock)
    let raw = filter_convert(&d, &json!({"t": "row", "prop": "note.num", "op": "ge", "value": 5})).unwrap();
    assert_eq!(raw, json!({"t": "raw", "expr": "num >= 5", "prop": "num"}));
    // a reserved note key keeps its note. prefix
    let raw = filter_convert(&d, &json!({"t": "row", "prop": "note.file", "op": "is", "value": "x"})).unwrap();
    assert_eq!(raw["expr"], "note.file == \"x\"", "{raw}");
    // an incomplete row converts to an empty formula row, an invalid value is an error
    assert_eq!(filter_convert(&d, &json!({"t": "row", "prop": "num", "op": "ge", "value": null})).unwrap()["expr"], "");
    assert!(filter_convert(&d, &json!({"t": "row", "prop": "num", "op": "ge", "value": f64::MAX})).is_err());
    // and back: a mappable expression becomes a row (src kept), anything else stays raw
    let row = filter_convert(&d, &json!({"t": "raw", "expr": "num >= 5", "prop": "num"})).unwrap();
    assert_eq!(row, json!({"t": "row", "prop": "num", "type": "number", "op": "ge", "value": 5.0, "src": "num >= 5"}));
    let keep = filter_convert(&d, &json!({"t": "raw", "expr": "num + 1 > 2", "prop": null})).unwrap();
    assert_eq!(keep, json!({"t": "raw", "expr": "num + 1 > 2", "prop": null}));
    // validity line: parse only
    assert_eq!(formula_check(""), json!({"ok": true, "empty": true}));
    assert_eq!(formula_check("x + y")["ok"], true);
    assert_eq!(formula_check("price * (1 + tax")["ok"], false);
    assert!(formula_check("1 +")["error"].as_str().is_some_and(|m| !m.is_empty()));
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn bases_summary_preview_values() {
    let _iso = crate::basescmd::test_iso();
    use opensidian_lib::bases::query::locale_num;
    // BASES-FMT-38: menu values as toLocaleString("en-US") (run9-ui W10-ctx-summ)
    assert_eq!(locale_num(9.09099097453868e19), "90,909,909,745,386,800,000");
    assert_eq!(locale_num(1e21), "1,000,000,000,000,000,000,000");
    assert_eq!(locale_num(3.307184883460506e20), "330,718,488,346,050,600,000");
    assert_eq!(locale_num(1.0000090071992546e21), "1,000,009,007,199,254,600,000");
    assert_eq!(locale_num(7.5), "7.5");
    assert_eq!(locale_num(-7.0), "-7");
    assert_eq!(locale_num(1003.5), "1,003.5");
    assert_eq!(locale_num(2.0625), "2.063", "halfExpand");
    assert_eq!(locale_num(0.9996), "1");
    assert_eq!(locale_num(999.9999), "1,000");
    assert_eq!(locale_num(0.1 + 0.2), "0.3");
    let d = vault("summ");
    fs::write(d.join("a.md"), "---\nn: 1\nok: true\nstatus: x\n---\n").unwrap();
    fs::write(d.join("b.md"), "---\nn: 2\nok: false\nstatus: y\n---\n").unwrap();
    fs::write(d.join("c.md"), "---\nn: 1000.5\nstatus: x\n---\n").unwrap();
    fs::write(d.join("e.md"), "no frontmatter\n").unwrap();
    fs::write(d.join(".obsidian/types.json"), "{\"types\":{\"ok\":\"checkbox\"}}").unwrap();
    let base = "filters: 'file.ext == \"md\"'\nviews:\n  - type: table\n    name: T\n    order: [file.name, n, ok, status]\n  - type: table\n    name: L\n    limit: 1\n";
    fs::write(d.join("v.base"), base).unwrap();
    let hd = h(&d, "v.base");
    let items = |view: &str, col: &str| -> Vec<(String, String)> {
        let j = summary_preview(&d, hd, Some(view), col, "UTC", 0.0).unwrap();
        assert!(j["error"].is_null(), "{j}");
        j["items"].as_array().unwrap().iter().map(|i| (i["name"].as_str().unwrap().to_string(), i["value"].as_str().unwrap().to_string())).collect()
    };
    let p = |v: &[(&str, &str)]| v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
    // number column (no pinned type → inferred): stock's 10 entries, alphabetical; Average over all 4 rows (SEM-8)
    assert_eq!(items("T", "n"), p(&[("Average", "250.88"), ("Empty", "1"), ("Filled", "3"), ("Max", "1,000.5"), ("Median", "2"), ("Min", "1"),
        ("Range", "999.5"), ("Stddev", "470.93"), ("Sum", "1,003.5"), ("Unique", "4")]));
    // pinned checkbox type → Checked / Unchecked, no number summaries
    let ok = items("T", "ok");
    let names: Vec<&str> = ok.iter().map(|x| x.0.as_str()).collect();
    assert_eq!(names, ["Checked", "Empty", "Filled", "Unchecked", "Unique"], "{ok:?}");
    assert_eq!(ok[0].1, "1");
    assert_eq!(ok[3].1, "1");
    // text column → only the kind-free summaries
    let names: Vec<String> = items("T", "status").into_iter().map(|x| x.0).collect();
    assert_eq!(names, ["Empty", "Filled", "Unique"]);
    // over the view's rows: limit 1 keeps only a.md (default sort file name)
    let l = items("L", "n");
    assert!(l.contains(&("Sum".to_string(), "1".to_string())) && l.contains(&("Filled".to_string(), "1".to_string())), "{l:?}");
    // reads only
    assert_eq!(read(&d, "v.base"), base);
    close(hd);
    let _ = fs::remove_dir_all(&d);
}

/// goal bases-p5a, BASES-SEM-29: a Kanban column drag through bases_edit —
/// span write on the current bytes (an external groupOrder edit in between is
/// the base of the move), comments + unknown keys kept, 0 bytes on a no-op
#[test]
fn bases_write_group_order_file_rebase() {
    let _iso = crate::basescmd::test_iso();
    let d = vault("grouporder");
    let kb = "# board\nviews:\n  - type: kanban\n    name: K\n    groupBy:\n      property: status\n      direction: ASC\n    groupOrder:\n      - doing\n      - todo\n    x_keep: 1 # mine\n";
    fs::write(d.join("k.base"), kb).unwrap();
    let hd = h(&d, "k.base");
    let vr = json!({"index": 0, "name": "K"});
    let r = edit(&d, hd, &json!({"kind": "moveGroup", "view": vr, "key": "todo", "before": "doing", "shown": ["doing", "todo"]})).unwrap();
    assert!(r["bytesWritten"].as_u64().unwrap() > 0, "{r}");
    assert_eq!(read(&d, "k.base"), kb.replace("      - doing\n      - todo\n", "      - todo\n      - doing\n"));
    // outside: someone adds `done` first; the board still shows [todo, doing]
    let ext = read(&d, "k.base").replace("    groupOrder:\n", "    groupOrder:\n      - done\n");
    fs::write(d.join("k.base"), &ext).unwrap();
    edit(&d, hd, &json!({"kind": "moveGroup", "view": vr, "key": "doing", "before": "todo", "shown": ["todo", "doing"]})).unwrap();
    assert_eq!(read(&d, "k.base"), kb.replace("      - doing\n      - todo\n", "      - done\n      - doing\n      - todo\n"));
    // a no-op drop writes 0 bytes
    let r = edit(&d, hd, &json!({"kind": "moveGroup", "view": vr, "key": "doing", "before": "todo", "shown": []})).unwrap();
    assert_eq!(r["bytesWritten"], 0);
    close(hd);
    let _ = fs::remove_dir_all(&d);
}

/// goal bases-p5a, BASES-SEM-30: Kanban column create = `---` + one empty key per note
/// property in `order` + the groupBy key set to the column value; folder of the
/// file.inFolder filter (not the .base folder); None column / derived groupBy set nothing;
/// a file.folder column creates in its folder. Nothing before the name is confirmed (D-6).
#[test]
fn bases_kanban_column_create() {
    let _iso = crate::basescmd::test_iso();
    let d = vault("kbnew");
    fs::create_dir_all(d.join("Boards")).unwrap();
    let src = "filters:\n  and:\n    - file.inFolder(\"KB\")\nformulas:\n  pg: \"1\"\nviews:\n  - type: kanban\n    name: K\n    groupBy:\n      property: status\n      direction: ASC\n    order:\n      - title\n      - file.name\n      - priority\n      - formula.pg\n  - type: kanban\n    name: F\n    groupBy:\n      property: file.folder\n      direction: ASC\n    order: [title]\n  - type: kanban\n    name: G\n    groupBy:\n      property: formula.pg\n    order: [note.title, status]\n";
    fs::write(d.join("Boards/k.base"), src).unwrap();
    let hk = h(&d, "Boards/k.base");
    let c = |v: J| json!({"v": v});
    let p = new_item(&d, hk, 0, None, "Inbox", Some(&c(json!("doing")))).unwrap();
    assert_eq!(p, json!({"folder": "KB", "content": "---\ntitle:\npriority:\nstatus: doing\n---\n"}));
    assert!(!d.join("KB").exists(), "the plan creates nothing");
    assert_eq!(new_item(&d, hk, 0, None, "Inbox", Some(&c(json!(3)))).unwrap()["content"], "---\ntitle:\npriority:\nstatus: 3\n---\n");
    assert_eq!(new_item(&d, hk, 0, None, "Inbox", Some(&c(json!(["todo", "yes"])))).unwrap()["content"], "---\ntitle:\npriority:\nstatus:\n  - todo\n  - \"yes\"\n---\n");
    assert_eq!(new_item(&d, hk, 0, None, "Inbox", Some(&c(J::Null))).unwrap()["content"], "---\ntitle:\npriority:\n---\n", "None column: key absent");
    // file.folder column: its folder; formula groupBy: no value written
    let p = new_item(&d, hk, 1, None, "Inbox", Some(&c(json!("KB/b")))).unwrap();
    assert_eq!(p, json!({"folder": "KB/b", "content": "---\ntitle:\n---\n"}));
    assert_eq!(new_item(&d, hk, 2, None, "Inbox", Some(&c(json!("1")))).unwrap()["content"], "---\ntitle:\nstatus:\n---\n");
    // confirm: created O_EXCL, never an overwrite
    let r = new_item(&d, hk, 0, Some("Untitled"), "Inbox", Some(&c(json!("doing")))).unwrap();
    assert_eq!(r["path"], "KB/Untitled.md");
    assert_eq!(read(&d, "KB/Untitled.md"), "---\ntitle:\npriority:\nstatus: doing\n---\n");
    assert!(new_item(&d, hk, 0, Some("Untitled"), "Inbox", Some(&c(json!("todo")))).is_err());
    assert_eq!(read(&d, "KB/Untitled.md"), "---\ntitle:\npriority:\nstatus: doing\n---\n");
    assert!(new_item(&d, hk, 1, Some("x"), "Inbox", Some(&c(json!("../out")))).is_err(), "a folder column cannot leave the vault");
    let _ = fs::remove_dir_all(&d);
}

/// #750: "New base" writes a 0-byte file and the UI shows one `Table` view with a `file name` column. That view is
/// not in the file, so every toolbar change was dropped with "no views". Each case starts from exactly the file
/// `create` writes, takes the view reference the way the toolbar does (bases_view_conf), and checks what is on disk.
#[test]
fn bases_new_base_takes_every_edit() {
    let _iso = crate::basescmd::test_iso();
    let d = vault("newbase");
    fs::write(d.join("a.md"), "---\nstatus: todo\n---\n").unwrap();
    let table = |more: J| {
        let mut v = json!({"type": "table", "name": "Table"});
        for (k, x) in more.as_object().unwrap() { v[k] = x.clone(); }
        v
    };
    let one = |more: J| json!({"views": [table(more)]});
    type Op = fn(J) -> J;
    let cases: [(&str, Op, J); 13] = [
        ("sort", |v| json!({"kind": "sort", "view": v, "sort": [{"property": "file.name", "direction": "DESC"}]}),
            one(json!({"sort": [{"property": "file.name", "direction": "DESC"}]}))),
        ("group", |v| json!({"kind": "groupBy", "view": v, "group": {"property": "status", "direction": "ASC"}}),
            one(json!({"groupBy": {"property": "status", "direction": "ASC"}}))),
        ("limit", |v| json!({"kind": "limit", "view": v, "limit": 5}), one(json!({"limit": 5}))),
        ("this-view filter", |v| json!({"kind": "filters", "scope": "view", "view": v, "value": "status == \"todo\""}),
            one(json!({"filters": "status == \"todo\""}))),
        ("all-views filter", |_| json!({"kind": "filters", "scope": "global", "value": "status == \"todo\""}),
            json!({"filters": "status == \"todo\""})),
        // the `file name` column the view shows stays when another one is added
        ("add column", |v| json!({"kind": "addColumn", "view": v, "id": "status"}), one(json!({"order": ["file.name", "status"]}))),
        ("add formula", |v| json!([{"kind": "formula", "name": "Untitled", "expr": ""}, {"kind": "addColumn", "view": v, "id": "formula.Untitled"}]),
            json!({"formulas": {"Untitled": ""}, "views": [table(json!({"order": ["file.name", "formula.Untitled"]}))]})),
        ("hide column", |v| json!({"kind": "hideColumn", "view": v, "id": "file.name"}), one(json!({"order": []}))),
        ("summary", |v| json!({"kind": "summary", "view": v, "col": "file.name", "summary": "Filled"}),
            one(json!({"summaries": {"file.name": "Filled"}}))),
        ("layout", |v| json!({"kind": "viewKey", "view": v, "key": "type", "value": "cards"}), one(json!({"type": "cards"}))),
        ("rename view", |v| json!({"kind": "renameView", "view": v, "name": "Mine"}), one(json!({"name": "Mine"}))),
        ("duplicate view", |v| json!({"kind": "duplicateView", "view": v, "name": "Table 2"}),
            json!({"views": [table(json!({})), table(json!({"name": "Table 2"}))]})),
        // the view the user sees stays next to the new one
        ("add view", |_| json!({"kind": "addView", "type": "table", "name": "View"}),
            json!({"views": [table(json!({})), table(json!({"name": "View"}))]})),
    ];
    let mut bad = Vec::new();
    for (what, op, want) in cases {
        let rel = crate::basescmd::create(&d, "").unwrap();
        assert_eq!(read(&d, &rel), "", "New base writes an empty file");
        let hd = h(&d, &rel);
        let c = conf(&d, hd, None, "UTC", 0.0).unwrap();
        let r = edit(&d, hd, &op(json!({"index": c["viewIx"], "name": c["view"]}))).unwrap();
        let got = read(&d, &rel);
        if r["bytesWritten"] == 0 || semantic(&got) != Ok(json_v(&want)) || !r["def"]["error"].is_null() {
            bad.push(format!("{what}: {r}\n  on disk {got:?}"));
        }
        close(hd);
    }
    assert!(bad.is_empty(), "changes of a new base that were not saved:\n{}", bad.join("\n"));
    let _ = fs::remove_dir_all(&d);
}

/// #750: the exact bytes, a second edit on top of the first, the no-op, and a view that is really gone
#[test]
fn bases_new_base_written_form() {
    let _iso = crate::basescmd::test_iso();
    let d = vault("newform");
    let rel = crate::basescmd::create(&d, "").unwrap();
    let hd = h(&d, &rel);
    let v = json!({"index": 0, "name": "Table"});
    // nothing to change: the file stays empty
    let r = edit(&d, hd, &json!({"kind": "limit", "view": v, "limit": null})).unwrap();
    assert_eq!((r["bytesWritten"].as_u64(), read(&d, &rel).as_str()), (Some(0), ""), "{r}");
    // another view was removed outside (D-5): still dropped, never written onto the default view
    let r = edit(&d, hd, &json!({"kind": "limit", "view": {"index": 0, "name": "Gone"}, "limit": 3})).unwrap();
    assert!(r["dropped"].is_string(), "{r}");
    assert_eq!(read(&d, &rel), "");
    edit(&d, hd, &json!({"kind": "sort", "view": v, "sort": [{"property": "file.name", "direction": "DESC"}]})).unwrap();
    let sorted = "views:\n  - type: table\n    name: Table\n    sort:\n      - property: file.name\n        direction: DESC\n";
    assert_eq!(read(&d, &rel), sorted);
    edit(&d, hd, &json!({"kind": "limit", "view": v, "limit": 5})).unwrap();
    assert_eq!(read(&d, &rel), format!("{sorted}    limit: 5\n"));
    close(hd);
    // a base with only a filter has no view in the file either: its bytes stay, the view is added
    let f = "# mine\nfilters: 'status == \"todo\"'\n";
    fs::write(d.join("f.base"), f).unwrap();
    let hf = h(&d, "f.base");
    edit(&d, hf, &json!({"kind": "limit", "view": v, "limit": 5})).unwrap();
    assert_eq!(read(&d, "f.base"), format!("{f}views:\n  - type: table\n    name: Table\n    limit: 5\n"));
    close(hf);
    // an empty ```base block of a note
    fs::write(d.join("n.md"), "x\n```base\n```\ny\n").unwrap();
    let hn = crate::basescmd::open_src(&d, "n.md", 0, None).unwrap()["handle"].as_u64().unwrap();
    edit(&d, hn, &json!({"kind": "limit", "view": v, "limit": 5})).unwrap();
    assert_eq!(read(&d, "n.md"), "x\n```base\nviews:\n  - type: table\n    name: Table\n    limit: 5\n```\ny\n");
    close(hn);
    let _ = fs::remove_dir_all(&d);
}

/// #750: the menus of a new base know the view that is shown (Views lists it, Filter offers "This view")
#[test]
fn bases_new_base_menus_know_the_view() {
    let _iso = crate::basescmd::test_iso();
    let d = vault("newmenus");
    let rel = crate::basescmd::create(&d, "").unwrap();
    let hd = h(&d, &rel);
    let c = conf(&d, hd, None, "UTC", 0.0).unwrap();
    assert_eq!(c["doc"]["views"], json!([{"type": "table", "name": "Table"}]), "{c}");
    let f = filter_rows(&d, hd, 0).unwrap();
    assert_eq!(f["viewName"], "Table", "{f}");
    assert_eq!(f["view"]["items"], json!([]), "{f}");
    assert_eq!(read(&d, &rel), "", "opening a menu writes nothing");
    close(hd);
    let _ = fs::remove_dir_all(&d);
}
