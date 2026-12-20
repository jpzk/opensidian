// SPDX-License-Identifier: GPL-3.0-or-later
//! Issue #626: the file explorer sort order (ui/explorer-sort.js), run in JavaScriptCore like
//! tests/props.rs runs ui/props-model.js. Golden trees: tests/fixtures/explorer-sort/<run>/ord<i>.txt are
//! the reference app's explorer, dumped row by row (one `<vault path>` per row, depth first) for
//! each of the six menu orders on the recon vault whose files, birth and modified times are in
//! manifest.tsv (recon/explorer-sort/SPEC.md). The model must give every folder's rows in exactly
//! that order: folders first and A to Z, then the files in the chosen order, ties by code unit.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn root() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..") }
fn fx(name: &str) -> String {
    std::fs::read_to_string(root().join("src-tauri/tests/fixtures/explorer-sort").join(name)).unwrap()
}
fn load() -> javascriptcore::Context {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate("var window = {};");
    ctx.evaluate(&std::fs::read_to_string(root().join("ui/explorer-sort.js")).unwrap());
    if let Some(e) = ctx.exception() { panic!("explorer-sort.js did not load: {}", e.to_str()); }
    ctx
}
fn run(ctx: &javascriptcore::Context, js: &str) -> String {
    let out = ctx.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("check threw: {}", e.to_str()); }
    out
}

/// the tree the model builds from the manifest, as the dump's path list
const TREE: &str = r##"(function (manifest, order) {
  "use strict";
  const S = window.ExplorerSort;
  const nfc = S.nfc;
  const rootN = { dirs: new Map(), files: [] };
  const dirAt = p => { let n = rootN; if (!p) return n; for (const s of p.split("/")) { if (!n.dirs.has(s)) n.dirs.set(s, { dirs: new Map(), files: [] }); n = n.dirs.get(s); } return n; };
  for (const line of manifest.split("\n").slice(1)) {
    if (!line) continue;
    const [kind, raw, birth, mtime] = line.split("\t");
    const path = nfc(raw);
    if (path.split("/").some(s => s.startsWith("."))) continue;      // hidden: never listed
    const i = path.lastIndexOf("/"), dir = i < 0 ? "" : path.slice(0, i), base = path.slice(i + 1);
    if (kind === "d") { dirAt(path); continue; }
    const dot = base.lastIndexOf("."), shown = dot > 0 ? base.slice(0, dot) : base;
    dirAt(dir).files.push({ name: shown, file: base, path, mtime: Number(mtime), ctime: Number(birth) });
  }
  const out = [];
  (function walk(n, pre) {
    for (const d of S.sortFolders([...n.dirs.keys()])) { const p = pre ? pre + "/" + d : d; out.push(p); walk(n.dirs.get(d), p); }
    for (const f of S.sortFiles(order, n.files)) out.push(f.path);
  })(rootN, "");
  return out.join("\n");
})"##;


const ORDERS: [&str; 6] = ["alphabetical", "alphabeticalReverse", "byModifiedTime", "byModifiedTimeReverse", "byCreatedTime", "byCreatedTimeReverse"];

/// the `<vault path>` column of a reference dump
fn want(file: &str) -> String {
    fx(file).lines()
        .filter_map(|l| { let a = l.rfind('<')?; let b = l.rfind('>')?; Some(l[a + 1..b].to_string()) })
        .collect::<Vec<_>>().join("\n")
}
fn got(run_dir: &str, order: &str) -> String {
    let ctx = load();
    let m = serde_json::to_string(&fx(&format!("{run_dir}/manifest.tsv"))).unwrap();
    run(&ctx, &format!("{TREE}({m}, {:?}).normalize('NFC')", order))
}
fn same(got: &str, want: &str, what: &str) {
    assert!(want.lines().count() > 20, "{what}: reference dump too short");
    if got != want {
        let (g, w): (Vec<_>, Vec<_>) = (got.lines().collect(), want.lines().collect());
        let at = g.iter().zip(&w).position(|(a, b)| a != b).unwrap_or(g.len().min(w.len()));
        panic!("{what} differs at row {at} (got {} rows, want {}): got {:?} want {:?}\n got  {:?}\n want {:?}",
               g.len(), w.len(), g.get(at), w.get(at),
               &g[at.saturating_sub(2)..(at + 3).min(g.len())], &w[at.saturating_sub(2)..(at + 3).min(w.len())]);
    }
}
/// model tree for `run_dir`/manifest.tsv under menu order `i` == reference dump `run_dir`/ord<i>.txt
fn golden(run_dir: &str, i: usize) { same(&got(run_dir, ORDERS[i]), &want(&format!("{run_dir}/ord{i}.txt")), &format!("{run_dir} {} (ord{i})", ORDERS[i])); }

// r4: recon vault incl. ties/ (same stem, other extensions) and ties2/ (case/accent/zero-padded twins), equal mtimes
#[test] fn r4_file_name_a_to_z() { golden("r4", 0); }
#[test] fn r4_file_name_z_to_a() { golden("r4", 1); }
#[test] fn r4_modified_new_to_old() { golden("r4", 2); }
#[test] fn r4_modified_old_to_new() { golden("r4", 3); }
#[test] fn r4_created_new_to_old() { golden("r4", 4); }
#[test] fn r4_created_old_to_new() { golden("r4", 5); }
// r1: an independent recording (other vault build, other birth times, other readdir order)
#[test] fn r1_file_name_a_to_z() { golden("r1", 0); }
#[test] fn r1_file_name_z_to_a() { golden("r1", 1); }
#[test] fn r1_modified_new_to_old() { golden("r1", 2); }
#[test] fn r1_modified_old_to_new() { golden("r1", 3); }
#[test] fn r1_created_new_to_old() { golden("r1", 4); }
#[test] fn r1_created_old_to_new() { golden("r1", 5); }
/// a fresh vault (no sortOrder stored) shows the A to Z tree
#[test] fn r1_default_is_a_to_z() { same(&got("r1", "garbageXYZ"), &want("r1/default.txt"), "r1 default"); }
// r6: the reference app switched to German: name orders unchanged
#[test] fn r6_de_file_name_a_to_z() { same(&got("r6", ORDERS[0]), &want("r6/ord0-de.txt"), "r6 de A-Z"); }
#[test] fn r6_de_file_name_z_to_a() { same(&got("r6", ORDERS[1]), &want("r6/ord1-de.txt"), "r6 de Z-A"); }
/// r6 Arabic: identical except the collation-equal root triple Á/á/ä (SPEC OPEN Q1, documented
/// deviation: we break ties by code unit in every locale). Every other row must match.
#[test] fn r6_ar_name_orders_except_open_q1_triple() {
    for (i, f) in [(0, "r6/ord0-ar.txt"), (1, "r6/ord1-ar.txt")] {
        let (g, w) = (got("r6", ORDERS[i]), want(f));
        let triple = ["Á.md", "á.md", "ä.md"];
        let strip = |s: &str| s.lines().filter(|l| !triple.contains(l)).collect::<Vec<_>>().join("\n");
        same(&strip(&g), &strip(&w), &format!("r6 ar ord{i} without Á/á/ä"));
        let pos = |s: &str| s.lines().position(|l| triple.contains(&l)).unwrap();
        assert_eq!(pos(&g), pos(&w), "r6 ar ord{i}: the triple sits in the same slot");
        let mut ws: Vec<_> = w.lines().filter(|l| triple.contains(l)).collect(); ws.sort();
        assert_eq!(ws, { let mut t = triple.to_vec(); t.sort(); t }, "r6 ar ord{i}: all three listed");
    }
}

/// one JS assertion against window.ExplorerSort: `body` returns [got, want]
fn rule(body: &str) {
    let ctx = load();
    let out = run(&ctx, &format!(r##"(function () {{
      const S = window.ExplorerSort, J = JSON.stringify;
      const names = (o, l) => S.sortFiles(o, l.map(n => ({{ name: n }}))).map(e => e.name);
      const timed = (o, k, l) => S.sortFiles(o, l.map(([n, t]) => ({{ name: n, [k]: t }}))).map(e => e.name);
      const fl = (o, l) => S.sortFiles(o, l.map(f => ({{ name: f.replace(/\.[^.]*$/, ""), file: f, mtime: 5, ctime: 5 }}))).map(e => e.file);
      const [g, w] = (function () {{ {body} }})();
      return J(g) === J(w) ? "ok" : "got " + J(g) + " want " + J(w);
    }})()"##));
    assert_eq!(out, "ok");
}
#[test] fn stored_values() { rule(r#"return [S.ORDERS, ["alphabetical", "alphabeticalReverse", "byModifiedTime", "byModifiedTimeReverse", "byCreatedTime", "byCreatedTimeReverse"]];"#); }
#[test] fn menu_labels_order_separators() { rule(r#"return [S.MENU.map(m => m ? m[2] : "---"), ["File name (A to Z)", "File name (Z to A)", "---", "Modified time (new to old)", "Modified time (old to new)", "---", "Created time (new to old)", "Created time (old to new)"]];"#); }
#[test] fn menu_items_map_to_values() { rule(r#"return [S.MENU.filter(Boolean).map(m => m[0]), S.ORDERS];"#); }
#[test] fn garbage_sorts_a_to_z_checks_nothing() { rule(r#"return [[S.effective("garbageXYZ"), S.checked("garbageXYZ")], ["alphabetical", null]];"#); }
#[test] fn missing_is_default_checks_nothing() { rule(r#"return [[S.effective(undefined), S.checked(undefined), S.checked("byCreatedTime")], ["alphabetical", null, "byCreatedTime"]];"#); }
#[test] fn numeric_runs() { rule(r#"return [names("alphabetical", ["a10", "a2", "a1b", "a1"]), ["a1", "a1b", "a2", "a10"]];"#); }
#[test] fn zero_padded_equal_tie_by_code_unit() { rule(r#"return [names("alphabetical", ["a1", "a01", "a001", "007", "7"]), ["007", "7", "a001", "a01", "a1"]];"#); }
#[test] fn dotted_versions() { rule(r#"return [names("alphabetical", ["version 1.10", "version 1.9"]), ["version 1.9", "version 1.10"]];"#); }
#[test] fn case_accent_equal_tie_by_code_unit() { rule(r#"return [names("alphabetical", ["b", "B", "á", "Á", "a"]), ["a", "Á", "á", "B", "b"]];"#); }
#[test] fn z_to_a_keeps_tie_order() { rule(r#"return [names("alphabeticalReverse", ["b", "B", "a"]), ["B", "b", "a"]];"#); }
#[test] fn modified_new_to_old_tie_by_code_unit() { rule(r#"return [timed("byModifiedTime", "mtime", [["x", 1], ["b", 2], ["a", 2]]), ["a", "b", "x"]];"#); }
#[test] fn modified_old_to_new_keeps_tie_order() { rule(r#"return [timed("byModifiedTimeReverse", "mtime", [["x", 1], ["b", 2], ["a", 2]]), ["x", "a", "b"]];"#); }
#[test] fn created_uses_ctime_field() { rule(r#"return [[timed("byCreatedTime", "ctime", [["x", 1], ["y", 3], ["z", 2]]), timed("byCreatedTimeReverse", "ctime", [["x", 1], ["y", 3], ["z", 2]])], [["y", "z", "x"], ["x", "z", "y"]]];"#); }
#[test] fn folders_first_always_a_to_z() { rule(r#"return [S.sortFolders(["Folder B", "folder a", "10 folder", "2 folder", "_attach"]), ["_attach", "2 folder", "10 folder", "folder a", "Folder B"]];"#); }
#[test] fn shown_name_compared_file_name_breaks_tie() { rule(r#"return [fl("alphabetical", ["same.txt", "same.b.md", "same.md", "same 2.md", "same.base", "same.canvas"]), ["same.base", "same.canvas", "same.md", "same.txt", "same 2.md", "same.b.md"]];"#); }
#[test] fn z_to_a_extension_ties_keep_a_to_z() { rule(r#"return [fl("alphabeticalReverse", ["same.txt", "same.b.md", "same.md", "same 2.md", "same.base", "same.canvas"]), ["same.b.md", "same 2.md", "same.base", "same.canvas", "same.md", "same.txt"]];"#); }
#[test] fn time_tie_by_file_name_code_units() { rule(r#"return [fl("byModifiedTime", ["same.txt", "same.b.md", "same.md", "same 2.md", "same.base"]), ["same 2.md", "same.b.md", "same.base", "same.md", "same.txt"]];"#); }
#[test] fn nfd_compares_as_nfc() { rule(r#"return [S.sortFiles("alphabetical", [{ name: "café 3" }, { name: "café" }]).map(e => e.name.normalize("NFC")), ["café", "café 3"]];"#); }
#[test] fn time_based_predicate() { rule(r#"return [[S.timeBased("byCreatedTime"), S.timeBased("byModifiedTimeReverse"), S.timeBased("alphabetical"), S.timeBased("nope")], [true, true, false, false]];"#); }
#[test] fn sort_is_pure_input_untouched() { rule(r#"const l = ["b", "a"].map(n => ({ name: n })); S.sortFiles("alphabetical", l); return [l.map(e => e.name), ["b", "a"]];"#); }
