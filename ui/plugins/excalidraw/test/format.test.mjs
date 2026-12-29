// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* Unit tests for ui/plugins/excalidraw/format.js. Plain ES module, no npm deps:
     node ui/plugins/excalidraw/test/format.test.mjs
   Prints one "PASS <name>" / "FAIL <name>: <why>" line per case and "RESULT pass=N fail=M";
   exit code 1 when anything failed. */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import {
  parseDrawing, serializeDrawing, isDrawingMarkdown, lzCompressToBase64, lzDecompressFromBase64,
  FormatError, LIMITS,
} from "../format.js";

const here = dirname(fileURLToPath(import.meta.url));
const fx = (n) => readFileSync(join(here, "fixtures", n), "utf8");
let pass = 0, failN = 0;
const t = (name, fn) => {
  try { fn(); pass++; console.log("PASS " + name); }
  catch (e) { failN++; console.log("FAIL " + name + ": " + (e && e.stack || e)); }
};
const ok = (c, m) => { if (!c) throw new Error("assert: " + m); };
const eq = (a, b, m) => { if (a !== b) throw new Error(`assert ${m}: ${JSON.stringify(a)?.slice(0, 300)} !== ${JSON.stringify(b)?.slice(0, 300)}`); };
const deq = (a, b, m) => eq(JSON.stringify(a), JSON.stringify(b), m);
const throwsFE = (fn, code, m) => {
  try { fn(); } catch (e) {
    ok(e instanceof FormatError, `${m}: expected FormatError, got ${e && e.name}: ${e && e.message}`);
    if (code) eq(e.code, code, m + " code");
    return e;
  }
  throw new Error("assert " + m + ": did not throw");
};
const roundTrip = (text, ext) => {
  const a = parseDrawing(text, ext);
  const out = serializeDrawing(a.scene, a.meta, a.kind);
  const b = parseDrawing(out, ext);
  deq(b.scene, a.scene, "parse(serialize(parse(x))) scene");
  eq(b.kind, a.kind, "kind");
  return { a, out, b };
};
const clone = (o) => JSON.parse(JSON.stringify(o));
const newRect = (id) => ({ id, type: "rectangle", x: 10, y: 10, width: 20, height: 20, isDeleted: false });
const newText = (id, text) => ({ id, type: "text", x: 0, y: 0, width: 10, height: 10, isDeleted: false, text, originalText: text });

// ------------------------------------------------------------------ LZ-String
t("lz: round trip ascii, unicode (>255), astral, empty, long repetitive", () => {
  const cases = ["", "a", "hello world", "{\"type\":\"excalidraw\"}", "äöü € 漢字 \u{1F600} \u0000ÿĀ",
    "ab".repeat(5000), Array.from({ length: 3000 }, (_, i) => String.fromCharCode(32 + (i * 7919) % 30000)).join("")];
  for (const s of cases) {
    const b = lzCompressToBase64(s);
    ok(/^[A-Za-z0-9+/]*=*$/.test(b) && b.length % 4 === 0, "base64 shape");
    eq(lzDecompressFromBase64(b), s, "round trip len " + s.length);
  }
});
t("lz: community-plugin compressed block decodes to the scene JSON and re-encodes to the SAME base64", () => {
  const s = fx("Compressed.excalidraw.md");
  const b64 = /```compressed-json\n([\s\S]*?)\n```/.exec(s)[1].replace(/\s+/g, "");
  const json = lzDecompressFromBase64(b64);
  ok(/^\{\s*"type":\s*"excalidraw"/.test(json), "decoded JSON head: " + json.slice(0, 40));
  JSON.parse(json);
  eq(lzCompressToBase64(json), b64, "encoder reproduces the plugin's bytes");
});
t("lz: chunk layout of the plugin file is 256-char lines separated by a blank line", () => {
  const s = fx("Compressed.excalidraw.md");
  const lines = /```compressed-json\n([\s\S]*?)\n```/.exec(s)[1].split("\n\n");
  ok(lines.length > 1, "several chunks");
  for (const l of lines.slice(0, -1)) eq(l.length, 256, "chunk length");
});

// ------------------------------------------------------------------ plain .excalidraw
t("plain: parse fixture, unchanged scene -> byte-identical", () => {
  const s = fx("Plain.excalidraw");
  const { a, out } = roundTrip(s, "Plain.excalidraw");
  eq(a.kind, "excalidraw", "kind");
  ok(a.scene.elements.length >= 2, "elements");
  eq(out, s, "byte-identical");
});
t("plain: changed scene -> pretty JSON in the source indent, +1 element on re-parse", () => {
  const s = fx("Plain.excalidraw");
  const a = parseDrawing(s, "excalidraw");
  const sc = clone(a.scene); sc.elements.push(newRect("added1"));
  const out = serializeDrawing(sc, a.meta);
  ok(out.startsWith('{\n  "type": "excalidraw"'), "2-space pretty JSON, type first");
  eq(out.endsWith("\n"), s.endsWith("\n"), "trailing newline kept");
  const b = parseDrawing(out, "excalidraw");
  eq(b.scene.elements.length, a.scene.elements.length + 1, "element count");
  eq(JSON.parse(out).source, JSON.parse(s).source, "envelope source kept");
});

// ------------------------------------------------------------------ .excalidraw.md json block
t("md/json: fixture parse: marker, text index, embedded file ref, block kind", () => {
  const s = fx("Drawing.excalidraw.md");
  const a = parseDrawing(s, "Drawing.excalidraw.md");
  eq(a.kind, "excalidraw.md", "kind");
  eq(a.meta.blockKind, "json", "block kind");
  ok(a.meta.isDrawing && isDrawingMarkdown(s), "marker");
  eq(a.meta.frontmatter.data["excalidraw-plugin"], "parsed", "frontmatter value");
  eq(Object.getPrototypeOf(a.meta.frontmatter.data), null, "frontmatter map null-proto");
  deq(a.meta.textElements, [{ id: "xctxt", text: "XCORE" }], "text index");
  deq(a.meta.embedded, [{ fileId: "f0d07c0ffee0000000000000000000000000001a", link: "[[img/dot.png]]", path: "img/dot.png" }], "embedded");
  eq(a.scene.elements.length, 3, "elements");
});
t("md/json: unchanged -> byte-identical; round trip structurally equal", () => {
  const s = fx("Drawing.excalidraw.md");
  eq(roundTrip(s, "excalidraw.md").out, s, "byte-identical");
});
t("md/json: unchanged scene via a fresh copy of the scene (no identity) -> byte-identical", () => {
  const s = fx("Drawing.excalidraw.md");
  const a = parseDrawing(s, "excalidraw.md");
  eq(serializeDrawing(clone(a.scene), a.meta), s, "byte-identical");
});
t("md/json: edited text -> index regenerated, embedded + frontmatter + block kind kept", () => {
  const s = fx("Drawing.excalidraw.md");
  const a = parseDrawing(s, "excalidraw.md");
  const sc = clone(a.scene);
  const tx = sc.elements.find((e) => e.id === "xctxt"); tx.text = tx.originalText = "EDITED";
  sc.elements.push(newText("newtxt", "Hello [[Other]]"));
  const out = serializeDrawing(sc, a.meta);
  ok(out.startsWith(a.meta.frontmatter.raw), "frontmatter verbatim");
  ok(out.includes("## Text Elements\nEDITED ^xctxt\n\nHello [[Other]] ^newtxt\n\n## Embedded Files\n"), "index regenerated");
  ok(out.includes("f0d07c0ffee0000000000000000000000000001a: [[img/dot.png]]"), "embedded kept");
  ok(out.includes("```json\n{"), "json block kept");
  ok(out.endsWith("```\n%%"), "tail kept");
  const b = parseDrawing(out, "excalidraw.md");
  deq(b.scene, sc, "scene");
  deq(b.meta.textElements, [{ id: "xctxt", text: "EDITED" }, { id: "newtxt", text: "Hello [[Other]]" }], "index re-parsed");
  ok(b.meta.links.some((l) => l.kind === "wiki" && l.target === "Other" && l.elementId === "newtxt"), "link from text");
});
t("md/json: embedded list changed by the caller is written, scene untouched", () => {
  const s = fx("Drawing.excalidraw.md");
  const a = parseDrawing(s, "excalidraw.md");
  a.meta.embedded.push({ fileId: "abc123", path: "img/two.png" });
  const b = parseDrawing(serializeDrawing(a.scene, a.meta), "excalidraw.md");
  deq(b.meta.embedded.map((e) => e.path), ["img/dot.png", "img/two.png"], "embedded paths");
  deq(b.scene, a.scene, "scene");
});

// ------------------------------------------------------------------ .excalidraw.md compressed block
t("md/compressed: plugin-written file parses, unchanged -> byte-identical", () => {
  const s = fx("Compressed.excalidraw.md");
  const { a, out } = roundTrip(s, "Compressed.excalidraw.md");
  eq(a.meta.blockKind, "compressed-json", "block kind");
  ok(a.scene.elements.length > 0, "elements: " + a.scene.elements.length);
  eq(out, s, "byte-identical");
});
t("md/compressed: changed scene stays compressed, 256-char chunks, banner verbatim, re-parse equal", () => {
  const s = fx("Compressed.excalidraw.md");
  const a = parseDrawing(s, "excalidraw.md");
  const sc = clone(a.scene); sc.elements.push(newRect("added2")); sc.elements.push(newText("t2", "hi"));
  const out = serializeDrawing(sc, a.meta);
  ok(out.includes("==⚠  Switch to EXCALIDRAW VIEW"), "banner kept");
  const blk = /```compressed-json\n([\s\S]*?)\n```/.exec(out)[1];
  const ch = blk.split("\n\n");
  for (const c of ch.slice(0, -1)) eq(c.length, 256, "chunk");
  ok(!/```json/.test(out), "no json block");
  ok(out.includes("## Text Elements\nhi ^t2\n\n%%\n## Drawing"), "index regenerated");
  const b = parseDrawing(out, "excalidraw.md");
  deq(b.scene, sc, "scene");
  eq(b.meta.blockKind, "compressed-json", "kind kept");
});

// ------------------------------------------------------------------ links + embedded refs
t("md/links: element links, wiki links in text, heading-like index text, embedded refs", () => {
  const s = fx("Links.excalidraw.md");
  const { a, out } = roundTrip(s, "Links.excalidraw.md");
  eq(out, s, "byte-identical");
  deq(a.meta.links.map((l) => [l.elementId, l.from, l.kind, l.target]), [
    ["lkrect", "link", "wiki", "Note A"],
    ["lkurl", "link", "url", "https://example.com/x"],
    ["lktxt1", "text", "wiki", "Note B"],
    ["lktxt1", "text", "wiki", "Folder/Note C#Head"],
  ], "links");
  deq(a.meta.textElements.map((x) => x.id), ["lktxt1", "lktxt2"], "index ids (heading-like line is an entry)");
  eq(a.meta.textElements[1].text, "second line\n## not a heading", "multi-line entry");
  deq(a.meta.embedded.map((e) => [e.fileId, e.path]), [["f1", "img/dot.png"], ["f2", null], ["f3", null]], "embedded: .. and url refused as vault path");
  eq(a.meta.frontmatter.data.aliases, "[links-fixture]", "extra frontmatter key");
});
t("md/links: edit -> structural index lines escaped, no duplicate entries, free text kept", () => {
  const s = fx("Links.excalidraw.md");
  const a = parseDrawing(s, "excalidraw.md");
  const sc = clone(a.scene); sc.elements.push(newRect("r9"));
  const out = serializeDrawing(sc, a.meta);
  ok(out.includes("Free text above the data header stays verbatim.\n\n\n# Excalidraw Data\n"), "prefix kept");
  ok(out.includes("second line\n\\## not a heading ^lktxt2\n\n## Embedded Files\n"), "escaped heading line");
  eq(out.split("^lktxt2").length, 2, "entry once");
  const b = parseDrawing(out, "excalidraw.md");
  eq(b.meta.textElements[1].text, "second line\n## not a heading", "unescaped on read");
  deq(b.scene, sc, "scene");
  eq(b.meta.embedded.length, 3, "embedded kept");
});

// ------------------------------------------------------------------ new files, eol, bom
t("new .excalidraw.md from a bare scene: marker, json block, parses back", () => {
  const sc = { elements: [newRect("n1"), newText("n2", "new")], appState: { viewBackgroundColor: "#fff" }, files: {} };
  const out = serializeDrawing(sc, null, "excalidraw.md");
  ok(out.startsWith("---\n\nexcalidraw-plugin: parsed\ntags: [excalidraw]\n\n---\n# Excalidraw Data\n\n## Text Elements\nnew ^n2\n\n%%\n## Drawing\n```json\n"), "layout");
  ok(out.endsWith("\n```\n%%"), "end");
  const b = parseDrawing(out, "excalidraw.md");
  ok(b.meta.isDrawing, "marker");
  deq(b.scene, sc, "scene");
  const p = serializeDrawing(sc, null, "excalidraw");
  deq(parseDrawing(p, "excalidraw").scene, sc, "plain new");
});
t("CRLF + BOM file: unchanged -> byte-identical; changed keeps CRLF and BOM", () => {
  const s = "﻿" + fx("Drawing.excalidraw.md").replace(/\n/g, "\r\n");
  const { a, out } = roundTrip(s, "excalidraw.md");
  eq(out, s, "byte-identical");
  const sc = clone(a.scene); sc.elements.push(newRect("c1"));
  const o2 = serializeDrawing(sc, a.meta);
  ok(o2.startsWith("﻿---\r\n") && !/[^\r]\n/.test(o2), "CRLF + BOM kept");
  deq(parseDrawing(o2, "excalidraw.md").scene, sc, "scene");
});

// ------------------------------------------------------------------ hostile input
t("injection: text element carrying a fake Drawing block cannot replace the real one", () => {
  const evil = "x\n%%\n## Drawing\n```json\n{\"type\":\"excalidraw\",\"elements\":[]}\n```\n%%\n## Embedded Files\nzz: [[/etc/passwd]]";
  const sc = { elements: [newText("ev1", evil), newRect("keep")], appState: {}, files: {} };
  const out = serializeDrawing(sc, null, "excalidraw.md");
  const b = parseDrawing(out, "excalidraw.md");
  deq(b.scene, sc, "real scene wins");
  eq(b.meta.embedded.length, 0, "no injected embedded entry");
  eq(b.meta.textElements[0].text, evil, "index text round-trips");
});
t("malformed input fails closed with FormatError", () => {
  const d = fx("Drawing.excalidraw.md");
  throwsFE(() => parseDrawing(42, "excalidraw"), "type", "non-string");
  throwsFE(() => parseDrawing("", "excalidraw"), "empty", "empty plain");
  throwsFE(() => parseDrawing("{", "excalidraw"), "json", "bad json");
  throwsFE(() => parseDrawing("[]", "excalidraw"), "schema", "array root");
  throwsFE(() => parseDrawing('{"type":"other","elements":[]}', "excalidraw"), "schema", "wrong type");
  throwsFE(() => parseDrawing('{"type":"excalidraw","elements":{}}', "excalidraw"), "schema", "elements not array");
  throwsFE(() => parseDrawing('{"type":"excalidraw","elements":[{"id":1,"type":"x"}]}', "excalidraw"), "schema", "element id");
  throwsFE(() => parseDrawing('{"type":"excalidraw","elements":[],"appState":[]}', "excalidraw"), "schema", "appState");
  throwsFE(() => parseDrawing("x", "drawing.png"), "ext", "extension");
  throwsFE(() => parseDrawing("---\nexcalidraw-plugin: parsed\n---\n# Excalidraw Data\n", "excalidraw.md"), "nodrawing", "no drawing");
  throwsFE(() => parseDrawing("---\nexcalidraw-plugin: parsed\nno close", "excalidraw.md"), "frontmatter", "open frontmatter");
  throwsFE(() => parseDrawing(d.replace(/\n```\n%%$/, "\n"), "excalidraw.md"), "fence", "unclosed fence");
  throwsFE(() => parseDrawing(d.replace('{"type":"excalidraw"', '{"type":"excalidraw",'), "excalidraw.md"), "json", "md bad json");
  const c = fx("Compressed.excalidraw.md");
  throwsFE(() => parseDrawing(c.replace("N4KAk", "N4K!k"), "excalidraw.md"), "lz", "bad base64 char");
  throwsFE(() => parseDrawing(c.replace(/```compressed-json\n[\s\S]*?\n```/, "```compressed-json\nN4KAkARALgngDgUwgLgAQQQDwMYEMA2AlgC\n```"), "excalidraw.md"), null, "truncated stream");
  throwsFE(() => parseDrawing(c.replace(/```compressed-json\n[\s\S]*?\n```/, "```compressed-json\n\n```"), "excalidraw.md"), "lz", "empty compressed");
  throwsFE(() => lzDecompressFromBase64("////////////////"), "lz", "garbage stream");
  throwsFE(() => serializeDrawing({ elements: 1 }, null, "excalidraw"), "schema", "serialize bad scene");
  // random garbage never escapes as a non-FormatError
  let seed = 7; const rnd = () => (seed = (seed * 1103515245 + 12345) & 0x7fffffff) / 0x7fffffff;
  const A = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  for (let i = 0; i < 300; i++) {
    let g = ""; const n = 1 + Math.floor(rnd() * 200);
    for (let j = 0; j < n; j++) g += A[Math.floor(rnd() * 64)];
    try { lzDecompressFromBase64(g, 1 << 20); } catch (e) { ok(e instanceof FormatError, "fuzz " + i + ": " + e); }
  }
});
t("oversized input fails closed: file size, nesting depth, decompression bomb, element count", () => {
  throwsFE(() => parseDrawing("x".repeat(101), "excalidraw", { limits: { maxInputChars: 100 } }), "size", "file size");
  throwsFE(() => parseDrawing('{"type":"excalidraw","elements":[],"x":' + "[".repeat(100000) + "]".repeat(100000) + "}", "excalidraw"), "depth", "depth 100k");
  throwsFE(() => parseDrawing('{"type":"excalidraw","elements":[],"x":' + "[".repeat(65) + "]".repeat(65) + "}", "excalidraw"), "depth", "depth 65");
  ok(parseDrawing('{"type":"excalidraw","elements":[],"x":' + "[".repeat(60) + "]".repeat(60) + "}", "excalidraw"), "depth 61 ok");
  const bomb = lzCompressToBase64('{"type":"excalidraw","elements":[],"pad":"' + "A".repeat(2000000) + '"}');
  ok(bomb.length < 20000, "bomb is small: " + bomb.length);
  throwsFE(() => lzDecompressFromBase64(bomb, 1000000), "size", "bomb capped");
  const md = serializeDrawing({ elements: [], appState: {}, files: {} }, null, "excalidraw.md")
    .replace(/```json\n[^\n]*\n```/, "```compressed-json\n" + bomb + "\n```");
  throwsFE(() => parseDrawing(md, "excalidraw.md", { limits: { maxJsonChars: 1000000 } }), "size", "md bomb capped");
  const many = JSON.stringify({ type: "excalidraw", elements: Array.from({ length: 11 }, (_, i) => newRect("e" + i)) });
  throwsFE(() => parseDrawing(many, "excalidraw", { limits: { maxElements: 10 } }), "size", "element count");
  throwsFE(() => parseDrawing("---\n" + "k: v\n".repeat(20000) + "---\n", "excalidraw.md"), "size", "frontmatter size");
  eq(LIMITS.maxDepth, 64, "default depth");
});
t("prototype pollution: __proto__ / constructor.prototype refused, Object.prototype clean", () => {
  const P = [
    '{"type":"excalidraw","elements":[],"__proto__":{"polluted":1}}',
    '{"type":"excalidraw","elements":[{"id":"a","type":"rectangle","__proto__":{"polluted":1}}]}',
    '{"type":"excalidraw","elements":[],"appState":{"constructor":{"prototype":{"polluted":1}}}}',
    '{"type":"excalidraw","elements":[],"files":{"x":{"prototype":{"polluted":1}}}}',
  ];
  for (const p of P) {
    throwsFE(() => parseDrawing(p, "excalidraw"), "proto", p.slice(30, 70));
    const md = serializeDrawing({ elements: [], appState: {}, files: {} }, null, "excalidraw.md")
      .replace(/```json\n[^\n]*\n```/, "```json\n" + p + "\n```");
    throwsFE(() => parseDrawing(md, "excalidraw.md"), "proto", "md " + p.slice(30, 70));
    const cz = serializeDrawing({ elements: [], appState: {}, files: {} }, null, "excalidraw.md")
      .replace(/```json\n[^\n]*\n```/, "```compressed-json\n" + lzCompressToBase64(p) + "\n```");
    throwsFE(() => parseDrawing(cz, "excalidraw.md"), "proto", "compressed " + p.slice(30, 70));
  }
  const fm = "---\n__proto__: x\nconstructor: y\nexcalidraw-plugin: parsed\n---\n" +
    serializeDrawing({ elements: [], appState: {}, files: {} }, null, "excalidraw.md").replace(/^---[\s\S]*?\n---\n/, "");
  const a = parseDrawing(fm, "excalidraw.md");
  eq(Object.getPrototypeOf(a.meta.frontmatter.data), null, "null proto");
  ok(!Object.prototype.hasOwnProperty.call(a.meta.frontmatter.data, "__proto__"), "no __proto__ key");
  ok(!Object.prototype.hasOwnProperty.call(a.meta.frontmatter.data, "constructor"), "no constructor key");
  eq(a.meta.frontmatter.data["excalidraw-plugin"], "parsed", "marker read");
  eq(({}).polluted, undefined, "Object.prototype clean");
  eq(Object.prototype.polluted, undefined, "Object.prototype clean (2)");
});
t("serialize never writes refused keys from a hostile envelope", () => {
  const a = parseDrawing(fx("Plain.excalidraw"), "excalidraw");
  a.meta.envelope.push(["__proto__", { polluted: 1 }]);
  const sc = clone(a.scene); sc.elements.push(newRect("z"));
  const out = serializeDrawing(sc, a.meta);
  ok(!out.includes("__proto__"), "no __proto__ written");
  eq(({}).polluted, undefined, "clean");
});

console.log(`RESULT pass=${pass} fail=${failN}`);
process.exit(failN ? 1 : 0);
