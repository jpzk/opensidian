// SPDX-License-Identifier: GPL-3.0-or-later
//! Issue #626: the file explorer sort order (ui/explorer-sort.js), run in JavaScriptCore like
//! tests/props.rs runs ui/props-model.js. Golden trees: tests/fixtures/explorer-sort/ord<i>.txt are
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

fn want(i: usize) -> String {
    fx(&format!("ord{i}.txt")).lines()
        .filter_map(|l| { let a = l.rfind('<')?; let b = l.rfind('>')?; Some(l[a + 1..b].to_string()) })
        .collect::<Vec<_>>().join("\n")
}

#[test]
fn every_order_matches_the_reference_dump() {
    let ctx = load();
    let m = serde_json::to_string(&fx("manifest.tsv")).unwrap();
    let orders = ["alphabetical", "alphabeticalReverse", "byModifiedTime", "byModifiedTimeReverse", "byCreatedTime", "byCreatedTimeReverse"];
    for (i, o) in orders.iter().enumerate() {
        let got = run(&ctx, &format!("{TREE}({m}, {:?}).normalize('NFC')", o));
        let want = want(i);
        if got != want {
            let (g, w): (Vec<_>, Vec<_>) = (got.lines().collect(), want.lines().collect());
            let at = g.iter().zip(&w).position(|(a, b)| a != b).unwrap_or(g.len().min(w.len()));
            panic!("order {o} (ord{i}) differs at row {at}: got {:?} want {:?}\n got  {:?}\n want {:?}",
                   g.get(at), w.get(at), &g[at.saturating_sub(2)..(at + 3).min(g.len())], &w[at.saturating_sub(2)..(at + 3).min(w.len())]);
        }
    }
}

#[test]
fn values_menu_garbage_and_collation_rules() {
    let ctx = load();
    let out = run(&ctx, r##"(function () {
      const S = window.ExplorerSort, J = JSON.stringify;
      const eq = (a, b, w) => { if (J(a) !== J(b)) throw new Error(w + ": got " + J(a) + " want " + J(b)); };
      eq(S.ORDERS, ["alphabetical", "alphabeticalReverse", "byModifiedTime", "byModifiedTimeReverse", "byCreatedTime", "byCreatedTimeReverse"], "stored values");
      eq(S.MENU.map(m => m ? m[2] : "---"), ["File name (A to Z)", "File name (Z to A)", "---", "Modified time (new to old)", "Modified time (old to new)", "---", "Created time (new to old)", "Created time (old to new)"], "menu");
      eq(S.effective("garbageXYZ"), "alphabetical", "garbage sorts A to Z");
      eq(S.checked("garbageXYZ"), null, "garbage checks nothing");
      eq(S.checked(undefined), null, "missing checks nothing");
      eq(S.effective(undefined), "alphabetical", "missing = default");
      const names = l => S.sortFiles("alphabetical", l.map(n => ({ name: n }))).map(e => e.name);
      eq(names(["a10", "a2", "a1b", "a1"]), ["a1", "a1b", "a2", "a10"], "numeric runs");
      eq(names(["version 1.10", "version 1.9"]), ["version 1.9", "version 1.10"], "dotted versions");
      eq(names(["b", "B", "á", "Á", "a"]), ["a", "Á", "á", "B", "b"], "case/accent equal, tie by code unit");
      eq(S.sortFiles("alphabeticalReverse", ["b", "B", "a"].map(n => ({ name: n }))).map(e => e.name), ["B", "b", "a"], "Z to A keeps the tie order");
      eq(S.sortFiles("byModifiedTime", [["x", 1], ["b", 2], ["a", 2]].map(([n, t]) => ({ name: n, mtime: t }))).map(e => e.name), ["a", "b", "x"], "time tie by code unit");
      eq(S.sortFiles("byModifiedTimeReverse", [["x", 1], ["b", 2], ["a", 2]].map(([n, t]) => ({ name: n, mtime: t }))).map(e => e.name), ["x", "a", "b"], "reversed time keeps the tie order");
      eq(S.sortFolders(["Folder B", "folder a", "10 folder", "2 folder", "_attach"]), ["_attach", "2 folder", "10 folder", "folder a", "Folder B"], "folders");
      const fl = (o, l) => S.sortFiles(o, l.map(f => ({ name: f.replace(/\.[^.]*$/, ""), file: f, mtime: 5 }))).map(e => e.file);
      eq(fl("alphabetical", ["same.txt", "same.b.md", "same.md", "same 2.md", "same.base", "same.canvas"]), ["same.base", "same.canvas", "same.md", "same.txt", "same 2.md", "same.b.md"], "shown name compared, file name breaks the tie");
      eq(fl("alphabeticalReverse", ["same.txt", "same.b.md", "same.md", "same 2.md", "same.base", "same.canvas"]), ["same.b.md", "same 2.md", "same.base", "same.canvas", "same.md", "same.txt"], "Z to A ties keep A to Z");
      eq(fl("byModifiedTime", ["same.txt", "same.b.md", "same.md", "same 2.md", "same.base"]), ["same 2.md", "same.b.md", "same.base", "same.md", "same.txt"], "time tie by file name code units");
      eq(S.sortFiles("alphabetical", [{ name: "caf\u0065\u0301 3" }, { name: "caf\u00e9" }]).map(e => e.name.normalize("NFC")), ["caf\u00e9", "caf\u00e9 3"], "NFD compares as NFC");
      eq(S.timeBased("byCreatedTime") && !S.timeBased("alphabetical") && !S.timeBased("nope"), true, "timeBased");
      return "ok";
    })()"##);
    assert_eq!(out, "ok");
}
