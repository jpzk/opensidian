// SPDX-License-Identifier: GPL-3.0-or-later
//! Issue #119: the Properties model (ui/props-model.js), run in JavaScriptCore like
//! tests/graphphys.rs runs ui/graph-phys.js. The data-safety contract, byte for byte:
//!   1. a fixture with every type reads as the rows the editor shows (type, value, read-only);
//!   2. an edit of one entry rewrites that entry's lines and NOTHING else (prefix and suffix of
//!      the file identical), for every editable type;
//!   3. comments, nested maps, block scalars, anchors and unknown types survive any edit and are
//!      read-only; a value edit on them is refused;
//!   4. invalid frontmatter (unclosed, a non-key line, tabs, duplicate keys) has no rows and every
//!      edit function refuses (null) — nothing is ever written from it;
//!   5. CRLF notes keep CRLF; rename touches only the key text; delete drops only the entry
//!      (an emptied block goes); add appends before the fence or creates the block.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn root() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..") }

const CHECKS: &str = r##"(function () {
  "use strict";
  const M = window.PropsModel;
  const eq = (a, b, what) => { if (a !== b) throw new Error(what + ":\n got  " + JSON.stringify(a) + "\n want " + JSON.stringify(b)); };
  const J = JSON.stringify;
  // only the bytes inside [from, to) may differ between before and after
  const onlyIn = (before, after, from, to, what) => {
    eq(after.slice(0, from), before.slice(0, from), what + " (prefix)");
    const tail = before.length - to;
    eq(after.slice(after.length - tail), before.slice(to), what + " (suffix)");
  };
  const ALL = [
    "---",
    "title: Hello world",
    "# a comment the editor never shows",
    "count: 42",
    "ratio: 1.5",
    "done: false",
    "day: 2024-03-01",
    "at: 2024-03-01T10:30",
    "list:",
    "  - one",
    "  - \"two words\"",
    "flow: [a, 'b c']",
    "tags:",
    "  - x/y",
    "aliases: Nick",
    "cssclasses:",
    "- wide",
    "nested:",
    "  inner: 1",
    "  deep:",
    "    - z",
    "block: |",
    "  line one",
    "  line two",
    "anchor: &a hi",
    "trailing: v # note",
    "hexy: 0x1F",
    "empty:",
    "custom: thing",
    "---",
    "# Body",
    "text after",
    "",
  ].join("\n");
  const types = { custom: "mything", ratio: "number" };
  const R = M.rows(ALL, types);
  if (!R || !R.rows) throw new Error("ALL did not parse: " + J(R));
  const shape = R.rows.map(r => r.key + "=" + r.type + (r.ok ? ":" + J(r.value) : ":RO")).join(" ");
  eq(shape, 'title=text:"Hello world" count=number:42 ratio=number:1.5 done=checkbox:false day=date:"2024-03-01" ' +
    'at=datetime:"2024-03-01T10:30" list=multitext:["one","two words"] flow=multitext:["a","b c"] tags=tags:["x/y"] ' +
    'aliases=aliases:["Nick"] cssclasses=multitext:["wide"] nested=text:RO block=text:RO anchor=text:RO trailing=text:RO ' +
    'hexy=text:RO empty=text:null custom=mything:RO', "rows of the every-type fixture");
  // 2. one-entry edits, every editable type
  const edits = [
    ["title", "text", "New: title"], ["count", "number", 7], ["ratio", "number", 2.25], ["done", "checkbox", true],
    ["day", "date", "2025-12-31"], ["at", "datetime", "2025-12-31T08:00"], ["list", "multitext", ["one", "three"]],
    ["flow", "multitext", ["a"]], ["tags", "tags", ["x/y", "new"]], ["aliases", "aliases", ["Nick", "N"]],
    ["cssclasses", "multitext", []], ["empty", "text", "filled"], ["title", "text", "123"], ["title", "text", ""],
  ];
  const want = {
    title: "title: \"New: title\"\n", count: "count: 7\n", ratio: "ratio: 2.25\n", done: "done: true\n",
    day: "day: 2025-12-31\n", at: "at: 2025-12-31T08:00\n", list: "list:\n  - one\n  - three\n", flow: "flow:\n  - a\n",
    tags: "tags:\n  - x/y\n  - new\n", aliases: "aliases:\n  - Nick\n  - N\n", cssclasses: "cssclasses:\n", empty: "empty: filled\n",
  };
  for (const [k, t, v] of edits) {
    const ch = M.setValue(ALL, k, t, v, types);
    if (!ch) throw new Error("setValue refused " + k);
    const out = M.apply(ALL, ch);
    onlyIn(ALL, out, ch.from, ch.to, "edit " + k);
    const w = k === "title" ? (v === "123" ? "title: \"123\"\n" : v === "" ? "title:\n" : want.title) : want[k];
    eq(ch.insert, w, "emitted " + k + "=" + J(v));
    // the edited value reads back as written; every other row unchanged
    const back = M.rows(out, types).rows;
    for (const r of back) {
      const o = R.rows.find(x => x.key === r.key);
      if (r.key === k) { const exp = v === "" || (Array.isArray(v) && !v.length) ? null : v; eq(J(r.value), J(exp), "read back " + k); }
      else eq(J(r), J(o), "untouched row " + r.key + " after editing " + k);
    }
  }
  // 3. read-only rows: value edits refused, the raw text kept
  for (const k of ["nested", "block", "anchor", "trailing", "hexy", "custom"]) {
    if (M.setValue(ALL, k, "text", "x", types) !== null) throw new Error("setValue on read-only " + k + " was not refused");
  }
  eq(R.rows.find(r => r.key === "nested").raw, "nested:\n  inner: 1\n  deep:\n    - z", "nested raw");
  // a comment between two entries survives an edit of either neighbour
  const t2 = M.apply(ALL, M.setValue(ALL, "count", "number", 9, types));
  if (t2.indexOf("# a comment the editor never shows\ncount: 9\n") < 0) throw new Error("comment lost: " + t2);
  // number edits refuse non-numbers
  if (M.setValue(ALL, "count", "number", NaN, types) !== null) throw new Error("NaN accepted");
  // 4. invalid frontmatter: no rows, every edit refused
  const BAD = [
    "---\ntitle: a\nno closing fence\n",
    "---\ntitle: a\njust words\n---\nbody\n",
    "---\ntitle: a\n\tx: 1\n---\n",
    "---\ntitle: a\ntitle: b\n---\n",
    "---\n  indented: first\n---\n",
    "---\nnot: yaml: here\n---\n",            // #533: a plain value holding ": " is no YAML mapping value
    "---\nt: a: b # c\n---\nbody\n",
  ];
  for (const b of BAD) {
    const r = M.rows(b, {});
    if (!r || !r.invalid) throw new Error("invalid fixture read as rows: " + J(b) + " -> " + J(r));
    for (const ch of [M.setValue(b, "title", "text", "z", {}), M.rename(b, "title", "z"), M.remove(b, "title"), M.add(b, "z", "text", null)])
      if (ch !== null) throw new Error("an edit of invalid frontmatter was not refused: " + J(b) + " -> " + J(ch));
  }
  // #533: ":" without a space after it, a quoted ": " and one in a trailing comment stay valid YAML
  { const ok = M.rows("---\nu: https://a.b/c\nt: '12: 30'\nq: \"x: y\"\nw: x # y: z\n---\n", {});
    if (!ok || ok.invalid || ok.rows.length !== 4) throw new Error("valid colon values read as invalid: " + J(ok)); }
  // no frontmatter: rows null; add creates the block, body untouched
  const NONE = "# Just a body\n";
  eq(M.rows(NONE, {}), null, "no frontmatter");
  eq(M.apply(NONE, M.add(NONE, "status", "text", null)), "---\nstatus:\n---\n# Just a body\n", "add to a note without frontmatter");
  // 5. CRLF
  const CR = "---\r\na: 1\r\nb: two\r\n---\r\nbody\r\n";
  const crc = M.setValue(CR, "b", "text", "three", {});
  eq(M.apply(CR, crc), "---\r\na: 1\r\nb: three\r\n---\r\nbody\r\n", "CRLF kept");
  eq(M.apply(CR, M.add(CR, "c", "checkbox", true)), "---\r\na: 1\r\nb: two\r\nc: true\r\n---\r\nbody\r\n", "CRLF add");
  // rename: the key text only (a read-only nested map too), refused onto an existing key
  const rn = M.rename(ALL, "nested", "renamed");
  onlyIn(ALL, M.apply(ALL, rn), rn.from, rn.to, "rename nested");
  if (M.apply(ALL, rn).indexOf("renamed:\n  inner: 1\n  deep:\n    - z\n") < 0) throw new Error("rename lost the nested value");
  eq(M.rename(ALL, "title", "COUNT"), null, "rename onto an existing key (case-insensitive) refused");
  eq(M.apply("---\na: 1\n---\n", M.rename("---\na: 1\n---\n", "a", "my key: x")), "---\n\"my key: x\": 1\n---\n", "rename quotes a key that needs it");
  // delete: only the entry; the last entry takes the empty block with it, unless a comment remains
  const dl = M.remove(ALL, "list");
  onlyIn(ALL, M.apply(ALL, dl), dl.from, dl.to, "delete list");
  eq(M.apply(ALL, dl).indexOf("list:"), -1, "list deleted");
  eq(M.apply("---\na: 1\n---\nbody\n", M.remove("---\na: 1\n---\nbody\n", "a")), "body\n", "last entry takes the block");
  eq(M.apply("---\n# keep\na: 1\n---\nbody\n", M.remove("---\n# keep\na: 1\n---\nbody\n", "a")), "---\n# keep\n---\nbody\n", "a comment keeps the block");
  // add: before the fence; duplicate refused
  eq(M.apply("---\na: 1\n---\n", M.add("---\na: 1\n---\n", "b", "multitext", ["x"])), "---\na: 1\nb:\n  - x\n---\n", "add a list");
  eq(M.add(ALL, "Title", "text", null), null, "add a duplicate (case-insensitive) refused");
  // coerce
  eq(J([M.coerce("number", "12"), M.coerce("number", "1e3"), M.coerce("date", "2024-02-03"), M.coerce("date", "x"), M.coerce("text", "")]),
     J([12, undefined, "2024-02-03", undefined, null]), "coerce");
  return "ok";
})()"##;

#[test]
fn properties_model_round_trip() {
    let src = std::fs::read_to_string(root().join("ui/props-model.js")).unwrap();
    let ctx = javascriptcore::Context::new();
    ctx.evaluate("var window = {};");
    ctx.evaluate(&src);
    if let Some(e) = ctx.exception() { panic!("props-model.js did not load: {}", e.to_str()); }
    let out = ctx.evaluate(CHECKS).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("properties model check failed: {}", e.to_str()); }
    assert_eq!(out, "ok");
}

/// the UI half (ui/props.js) parses and defines nothing without the editor (a bare load
/// is syntax only), and the empty block the "Add file property" command creates is a
/// valid frontmatter the model adds into
#[test]
fn properties_ui_loads_and_the_command_block_is_valid() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate("var window = {};");
    ctx.evaluate(&std::fs::read_to_string(root().join("ui/props-model.js")).unwrap());
    ctx.evaluate(&std::fs::read_to_string(root().join("ui/props.js")).unwrap());
    if let Some(e) = ctx.exception() { panic!("props.js did not load: {}", e.to_str()); }
    let out = ctx
        .evaluate(r#"(function () {
          const M = window.PropsModel, b = "---\n---\nbody\n", p = M.parse(b);
          if (!p || p.invalid || p.entries.length) return "empty block: " + JSON.stringify(p);
          const a = M.apply(b, M.add(b, "status", "text", null));
          if (a !== "---\nstatus:\n---\nbody\n") return "add into the empty block: " + JSON.stringify(a);
          const r = M.rows(a, {}).rows;
          if (r.length !== 1 || !r[0].ok || r[0].type !== "text" || r[0].value !== null) return "row: " + JSON.stringify(r);
          const s = M.apply(a, M.setValue(a, "status", "text", "open", {}));
          if (s !== "---\nstatus: open\n---\nbody\n") return "set: " + JSON.stringify(s);
          return typeof window.Props === "undefined" ? "ok" : "props.js defined Props without the editor";
        })()"#)
        .map(|v| v.to_str().to_string())
        .unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("check failed: {}", e.to_str()); }
    assert_eq!(out, "ok");
}

/// shared JSC runner for the P4 (Bases cell) checks below: load props-model.js, run `js`, expect "ok"
fn run_model(js: &str) {
    let src = std::fs::read_to_string(root().join("ui/props-model.js")).unwrap();
    let ctx = javascriptcore::Context::new();
    ctx.evaluate("var window = {};");
    ctx.evaluate(&src);
    if let Some(e) = ctx.exception() { panic!("props-model.js did not load: {}", e.to_str()); }
    let out = ctx.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("check failed: {}", e.to_str()); }
    assert_eq!(out, "ok");
}

const HELPERS: &str = r##"
  const M = window.PropsModel, J = JSON.stringify;
  const eq = (a, b, what) => { if (a !== b) throw new Error(what + ":\n got  " + J(a) + "\n want " + J(b)); };
  const set = (t, k, ty, v, types) => { const ch = M.setValue(t, k, ty, v, types || {}); if (!ch) throw new Error("refused " + k + " in " + J(t)); return M.apply(t, ch); };
  const zero = (ch, what) => { if (!ch || ch.from !== ch.to || ch.insert !== "") throw new Error(what + ": not 0 bytes: " + J(ch)); };
"##;

/// BASES-SEM-16 (P4 acceptance 2): a value written into a note WITHOUT frontmatter prepends
/// `---\nkey: v\n---\n` and leaves the body byte-identical (LF, CRLF, empty note, BOM kept in front);
/// an empty `---\n---` block is filled in place; a BOM / `---   ` note never gets a second block.
#[test]
fn props_model_no_frontmatter_prepend() {
    run_model(&format!("(function () {{ {HELPERS} {} }})()", r##"
  for (const [body, want] of [
    ["# Just a body\nline\n", "---\nstatus: open\n---\n# Just a body\nline\n"],
    ["", "---\nstatus: open\n---\n"],
    ["no eol at end", "---\nstatus: open\n---\nno eol at end"],
    ["a\r\nb\r\n", "---\r\nstatus: open\r\n---\r\na\r\nb\r\n"],
    ["\uFEFF# bom body\n", "\uFEFF---\nstatus: open\n---\n# bom body\n"],
  ]) {
    eq(M.rows(body, {}), null, "no frontmatter " + J(body));
    const r = M.commit(body, body, "status", "text", "open", {});
    if (!r || !r.change) throw new Error("commit refused on " + J(body) + ": " + J(r));
    const out = M.apply(body, r.change);
    eq(out, want, "prepend into " + J(body));
    eq(out.slice(out.length - body.replace(/^\uFEFF/, "").length), body.replace(/^\uFEFF/, ""), "body byte-identical " + J(body));
    // a list value prepends a block list
    { const lo = M.apply(body, M.commit(body, body, "tags", "tags", ["a", "b"], {}).change), nl = /\r\n/.test(lo) ? "\r\n" : "\n";
      if (lo.indexOf("---" + nl + "tags:" + nl + "  - a" + nl + "  - b" + nl + "---" + nl) !== (body[0] === "\uFEFF" ? 1 : 0)) throw new Error("list prepend " + J(lo)); }
    // clearing a key that does not exist writes nothing
    zero(M.commit(body, body, "status", "text", "", {}).change, "clear of a missing key");
  }
  eq(M.apply("---\n---\nbody\n", M.commit("---\n---\nbody\n", "---\n---\nbody\n", "n", "number", 3, {}).change), "---\nn: 3\n---\nbody\n", "empty block filled in place");
  // BOM + block: located, edited in place, BOM kept, no second block (stock prepends one)
  const B = "\uFEFF---\ntitle: a\nn: 1\n---\nbody\n";
  const R = M.rows(B, {});
  if (!R || !R.rows || R.rows.length !== 2) throw new Error("BOM block not read: " + J(R));
  eq(set(B, "title", "text", "b"), "\uFEFF---\ntitle: b\nn: 1\n---\nbody\n", "BOM edit");
  eq(M.apply(B, M.commit(B, B, "new", "text", "x", {}).change), "\uFEFF---\ntitle: a\nn: 1\nnew: x\n---\nbody\n", "BOM add: no 2nd block");
  eq(M.apply(B, M.remove(B, "title")), "\uFEFF---\nn: 1\n---\nbody\n", "BOM remove one");
  const B1 = "\uFEFF---\ntitle: a\n---\nbody\n";
  eq(M.apply(B1, M.remove(B1, "title")), "\uFEFFbody\n", "BOM kept when the block goes");
  // a fence with trailing whitespace is a fence: edit in place, no second block
  const W = "---   \ntitle: a\n---\t\nbody\n";
  eq(M.apply(W, M.commit(W, W, "x", "text", "v", {}).change), "---   \ntitle: a\nx: v\n---\t\nbody\n", "trailing-ws fences");
  return "ok";"##))
}

/// BASES-SEM-15/33..39 + SEM-17: the cell-input rules of ui/props-model.js (validation, quoting, paste,
/// line endings, 0 bytes, conflict) — every write touches only the edited entry
#[test]
fn props_model_cell_input_rules() {
    run_model(&format!("(function () {{ {HELPERS} {} }})()", r##"
  // SEM-15: YAML-1.1 booleans / ints in a NEW string value are quoted; stock quoting otherwise
  const T = "---\nt: a\n---\n";
  for (const [v, w] of [["yes", "\"yes\""], ["No", "\"No\""], ["on", "\"on\""], ["OFF", "\"OFF\""], ["y", "\"y\""], ["n", "\"n\""], ["N", "N"], ["Y", "Y"],
                        ["1_000", "\"1_000\""], ["123", "\"123\""], ["a: b #c", "\"a: b #c\""], ["1e3", "\"1e3\""], ["true", "\"true\""],
                        ["yesterday", "yesterday"], ["plain", "plain"]])
    eq(set(T, "t", "text", v), "---\nt: " + w + "\n---\n", "quote " + v);
  eq(set("---\nl:\n  - a\n---\n", "l", "multitext", ["a", "no"]), "---\nl:\n  - a\n  - \"no\"\n---\n", "list item no quoted");
  // SEM-34: numbers — YAML 1.2 core input; everything else is an inline error (no write)
  for (const [s, v] of [["12", 12], [" -3 ", -3], ["+5", 5], ["1.5", 1.5], [".5", 0.5], ["1.", 1], ["1e3", 1000], ["-0", -0], ["0x1F", 31], ["0o17", 15], ["2.5E-1", 0.25]]) {
    const r = M.input("number", s);
    if (!r || r.err !== undefined || !Object.is(r.v, v)) throw new Error("number " + J(s) + " -> " + J(r));
  }
  for (const s of ["abc", "12:30", "[[t03]]", "1_000", "0x", ".inf", "NaN", "Infinity", "1e999", "1,5", "012", "--1"])
    eq(J(M.input("number", s)), J({ err: "number" }), "number rejects " + J(s));
  eq(J(M.input("number", "")), J({ v: null }), "empty number clears");
  eq(set("---\nn: 5\n---\n", "n", "number", null), "---\nn:\n---\n", "cleared number");
  eq(set("---\nn: 5\n---\n", "n", "number", -0), "---\nn: -0\n---\n", "-0 written as -0");
  eq(set("---\nn: 5\n---\n", "n", "number", 1000), "---\nn: 1000\n---\n", "1e3 written as 1000");
  // reading: YAML 1.2 decimal spellings are numbers; 012 / 1_000 / 0x1F / .inf stay read-only
  const N = M.rows("---\na: 1e3\nb: .5\nc: +5\nd: 012\ne: 1_000\nf: 0x1F\ng: .inf\n---\n", {}).rows.map(r => r.key + (r.ok ? "=" + r.type + ":" + r.value : ":RO")).join(" ");
  eq(N, "a=number:1000 b=number:0.5 c=number:5 d:RO e:RO f:RO g:RO", "number reading");
  // SEM-35/36: dates
  eq(J(M.input("date", "2025-01-01")), J({ v: "2025-01-01" }), "date ok");
  for (const s of ["true", "2025-13-01", "2023-02-29", "2025-1-1", "01-02-2025", "abc", "2025-01-01T10:00"]) eq(J(M.input("date", s)), J({ err: "date" }), "date rejects " + s);
  eq(J(M.input("date", "0101-02-03")), J({ err: "year" }), "date year < 1000");
  eq(J(M.input("datetime", "2025-01-02")), J({ v: "2025-01-02" }), "date-only datetime accepted");
  eq(J(M.input("datetime", "2025-03-01T10:30:00")), J({ v: "2025-03-01T10:30:00" }), "datetime ok");
  for (const s of ["true", "yes", "2025-03-01007:T10:30:00", "2025-03-01T25:00", "x"]) eq(J(M.input("datetime", s)), J({ err: "datetime" }), "datetime rejects " + s);
  const TT = "---\ntext: \"x\"\nnum: 5\nflag: false\nday: 2025-01-02\nwhen: 2025-03-03T12:30:00\nlst:\n  - a\n---\nbody\n";
  eq(set(TT, "when", "datetime", M.input("datetime", "2025-01-02").v), TT.replace("when: 2025-03-03T12:30:00", "when: 2025-01-02"), "B3: date into datetime, one line");
  eq(J(M.input("checkbox", "maybe")), J({ err: "checkbox" }), "checkbox rejects");
  // SEM-33: paste -> one item per non-empty line, only that key written (t01-like)
  const P = "---\ntitle: t\nnum: 1\nlst:\n  - x\ntags: [a]\n---\nbody\n";
  eq(J(M.input("multitext", "line1\nline2\r\n\n  line3  \n")), J({ v: ["line1", "line2", "line3"] }), "paste split");
  eq(J(M.input("tags", "has space")), J({ err: "tag-space" }), "tag with a space rejected");
  for (const k of ["lst", "tags"]) {
    const ty = k === "tags" ? "tags" : "multitext";
    const v = M.input(ty, "line1\nline2").v, ch = M.setValue(P, k, ty, v, {}), out = M.apply(P, ch);
    const e = M.parse(P).entries.find(x => x.key === k);
    eq(ch.from, e.from, "paste " + k + " starts at the entry"); eq(ch.to, e.to, "paste " + k + " ends at the entry");
    eq(out.slice(0, e.from) + out.slice(out.length - (P.length - e.to)), P.slice(0, e.from) + P.slice(e.to), "paste " + k + " outside the entry");
    eq(ch.insert, k + ":\n  - line1\n  - line2\n", "paste " + k + " items");
  }
  // SEM-38: CRLF on every written line (list entries too)
  const CR = "---\r\na: 1\r\nl:\r\n  - x\r\n---\r\nbody\r\n";
  eq(set(CR, "l", "multitext", ["x", "w", "z"]), "---\r\na: 1\r\nl:\r\n  - x\r\n  - w\r\n  - z\r\n---\r\nbody\r\n", "CRLF list");
  eq(M.apply(CR, M.commit(CR, CR, "n", "tags", ["p", "q"], {}).change), "---\r\na: 1\r\nl:\r\n  - x\r\nn:\r\n  - p\r\n  - q\r\n---\r\nbody\r\n", "CRLF new list key");
  if (/[^\r]\n/.test(set(CR, "a", "number", 2))) throw new Error("bare LF written into a CRLF note");
  // SEM-39: the value it holds = 0 bytes, whatever the spelling (block scalars are read-only: refused, nothing written)
  for (const [t, k, ty, v] of [["---\nn: 1e3\n---\n", "n", "number", 1000], ["---\nt: 'x'\n---\n", "t", "text", "x"], ["---\nt: \"x\"\n---\n", "t", "text", "x"],
                               ["---\naliases: Nick\n---\n", "aliases", "aliases", ["Nick"]], ["---\nl: [a, 'b']\n---\n", "l", "multitext", ["a", "b"]],
                               ["---\nd: 2025-01-02\n---\n", "d", "date", "2025-01-02"], ["---\nc: True\n---\n", "c", "checkbox", true], ["---\ne:\n---\n", "e", "text", ""],
                               ["---\nl:\n- a\n---\n", "l", "multitext", ["a", ""]], ["---\nw: yes\n---\n", "w", "text", "yes"]])
    zero(M.setValue(t, k, ty, v, {}), "unchanged " + J(t));
  for (const t of ["---\nub: |\n  keep\n---\n", "---\nub: >\n  fold\n  ed\n---\n", "---\nub: |-\n  x\n---\n"]) eq(M.setValue(t, "ub", "text", "keep\n", {}), null, "block scalar read-only " + J(t));
  // SEM-15/37: anchors and aliases read-only; invalid blocks: reason exposed, every write refused
  for (const t of ["---\na: &x 1\nb: *x\n---\n"]) for (const k of ["a", "b"]) eq(M.setValue(t, k, "text", "z", {}), null, "anchor/alias read-only " + k);
  for (const [t, why] of [["---\na: 1\na: 2\n---\n", "duplicate key a"], ["---\na: 1\n\tb: 2\n---\n", "tab indentation (line 3)"], ["---\na: 1\n", "the frontmatter is not closed"]]) {
    eq(M.rows(t, {}).invalid, why, "invalid reason " + J(t));
    eq(M.commit(t, t, "a", "text", "z", {}), null, "commit on invalid " + J(t));
  }
  eq(M.rows("---\na: [x, y\n---\n", {}).rows[0].ok, false, "unclosed flow is read-only");
  // SEM-17: conflict when the edited entry changed on disk; other entries' writes are rebased onto
  const S = "---\na: 1\nb: 2\n---\nbody\n";
  eq(J(M.commit(S, S.replace("a: 1", "a: 9"), "a", "number", 5, {})), J({ conflict: true }), "external write to the edited entry = conflict");
  const other = S.replace("b: 2", "b: 3") + "more body\n", rc = M.commit(S, other, "a", "number", 5, {});
  eq(M.apply(other, rc.change), "---\na: 5\nb: 3\n---\nbody\nmore body\n", "unrelated write kept");
  eq(J(M.commit(S, "---\na: 1\na: 2\n---\n", "a", "number", 5, {})), J({ conflict: true }), "block went invalid = conflict");
  eq(J(M.commit(S, "body only\n", "a", "number", 5, {})), J({ conflict: true }), "block removed = conflict");
  return "ok";"##))
}
