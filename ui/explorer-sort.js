// SPDX-License-Identifier: GPL-3.0-or-later
/* EXPLORER SORT (issue #626) — the file explorer's sort order, pure (no DOM, no app state):
   ui/main.js draws the header button + menu and orders each folder's rows with it, and
   src-tauri/tests/explorer_sort.rs runs it in JavaScriptCore against golden trees.

   Rules (recon/explorer-sort/SPEC.md, observed black-box on the reference app):
   - six orders, stored as the file-explorer leaf's `sortOrder` in .obsidian/workspace.json with
     the reference app's values (ORDERS below); a missing or unknown value sorts as File name (A to Z)
     and no menu item is checked.
   - folders always come first and are always sorted by name A to Z, whatever the order.
   - names compare by a numeric, case- and accent-insensitive collation (a2 < a10, B = b, Á = á),
     on the NFC form of the name.
   - the compared name is the name the row shows: a file without its extension ("same" for same.md,
     same.canvas and same.png; "same.b" for same.b.md).
   - a tie (equal names under the collation, equal times) is broken by the plain code-unit order of
     the NFC FILE name with its extension (same.base < same.canvas < same.md), ascending in EVERY
     order: a reversed order does not reverse its ties.
   - modified = the file's mtime, created = its birth time; both new-to-old / old-to-new. */
(function (root) {
  "use strict";
  const ORDERS = Object.freeze(["alphabetical", "alphabeticalReverse", "byModifiedTime", "byModifiedTimeReverse",
                                "byCreatedTime", "byCreatedTimeReverse"]);
  const DEFAULT = "alphabetical";
  // menu: [value, i18n key, English label]; null = separator (after each pair)
  const MENU = Object.freeze([
    ["alphabetical", "explorer-sort-name-az", "File name (A to Z)"],
    ["alphabeticalReverse", "explorer-sort-name-za", "File name (Z to A)"],
    null,
    ["byModifiedTime", "explorer-sort-mtime-new", "Modified time (new to old)"],
    ["byModifiedTimeReverse", "explorer-sort-mtime-old", "Modified time (old to new)"],
    null,
    ["byCreatedTime", "explorer-sort-ctime-new", "Created time (new to old)"],
    ["byCreatedTimeReverse", "explorer-sort-ctime-old", "Created time (old to new)"],
  ]);
  const valid = o => ORDERS.indexOf(o) >= 0;
  const effective = o => valid(o) ? o : DEFAULT;          // garbage sorts A to Z
  const checked = o => valid(o) ? o : null;               // ...with nothing checked
  const nfc = s => { const t = String(s == null ? "" : s); try { return t.normalize("NFC"); } catch (_) { return t; } };
  let coll = null, collLang = "\0";
  function collator(lang) {
    if (lang !== collLang || !coll) {
      collLang = lang;
      try { coll = new Intl.Collator(lang || undefined, { numeric: true, sensitivity: "base" }); }
      catch (_) { coll = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" }); }
    }
    return coll;
  }
  const cu = (a, b) => a < b ? -1 : a > b ? 1 : 0;
  const num = x => typeof x === "number" && isFinite(x) ? x : 0;
  /* entries: { name, file, mtime, ctime }. name = what the row shows (the compared name), file = the file
     name WITH its extension (the tie-break; defaults to name), times in one unit (ms). The comparator
     works on decorated items { k: nfc(name), t: nfc(file), m, c } so the NFC forms are built once per sort. */
  function comparator(order, lang) {
    const c = collator(lang), o = effective(order);
    const tie = (a, b) => cu(a.t, b.t);
    switch (o) {
      case "alphabeticalReverse": return (a, b) => c.compare(b.k, a.k) || tie(a, b);
      case "byModifiedTime": return (a, b) => b.m - a.m || tie(a, b);
      case "byModifiedTimeReverse": return (a, b) => a.m - b.m || tie(a, b);
      case "byCreatedTime": return (a, b) => b.c - a.c || tie(a, b);
      case "byCreatedTimeReverse": return (a, b) => a.c - b.c || tie(a, b);
      default: return (a, b) => c.compare(a.k, b.k) || tie(a, b);
    }
  }
  const decorate = e => ({ e, k: nfc(e.name), t: nfc(e.file != null ? e.file : e.name), m: num(e.mtime), c: num(e.ctime) });
  // a NEW array of the same entry objects, in the order's sequence
  function sortFiles(order, list, lang) {
    return list.map(decorate).sort(comparator(order, lang)).map(d => d.e);
  }
  // folder names: always A to Z by name, whatever the order
  function sortFolders(names, lang) {
    const c = collator(lang);
    const k = names.map(n => [n, nfc(n)]);
    k.sort((a, b) => c.compare(a[1], b[1]) || cu(a[1], b[1]));
    return k.map(x => x[0]);
  }
  // does a change of this kind move rows under this order? (live re-sort)
  const timeBased = o => /^by(Modified|Created)Time/.test(effective(o));
  root.ExplorerSort = Object.freeze({ ORDERS, DEFAULT, MENU, valid, effective, checked, comparator, sortFiles, sortFolders, timeBased, nfc });
})(typeof window !== "undefined" ? window : globalThis);
