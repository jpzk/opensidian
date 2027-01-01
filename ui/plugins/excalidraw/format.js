// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* excalidraw/format.js — the .excalidraw / .excalidraw.md codec of the core Excalidraw
   plugin. Pure ES module: no DOM, no network, no eval, no dependencies.

   Clean room. Sources: the upstream @excalidraw/excalidraw (MIT) JSON scene schema, the
   byte layout observed in public fixture files (harness scripts/fixtures/excore, incl. one
   file written by the community plugin) as written up in goal excal-core notes/FORMAT.md,
   and the published LZ-String stream format (pieroxy, MIT) for "compressed-json" blocks.
   No code of the community Excalidraw plugin (AGPL) was read.

   API
     parseDrawing(text, ext, opts?) -> { kind, scene:{elements,appState,files}, meta }
     serializeDrawing(scene, meta, kind?) -> text
     isDrawingMarkdown(text) -> bool        frontmatter carries the excalidraw-plugin key
     lzCompressToBase64(s) / lzDecompressFromBase64(b64, maxChars?)
     FormatError (err.code), LIMITS

   .excalidraw.md layout (FORMAT.md):
     ---\n<frontmatter, excalidraw-plugin: parsed>\n---\n
     <free markdown, e.g. the "Switch to EXCALIDRAW VIEW" banner — kept verbatim>
     # Excalidraw Data\n\n
     ## Text Elements\n  "<text> ^<id>\n\n" per text element (derived index)
     ## Embedded Files\n "<fileId>: [[<vault path>]]\n" per file, then a blank line
     %%\n
     ## Drawing\n```json\n<one-line JSON>\n```\n  or  ```compressed-json\n<base64>\n```\n
     %%
   Unknown sections and free text between the parts are kept verbatim.

   Writer policy: every part whose input did not change is emitted with its ORIGINAL bytes
   (unchanged scene -> byte-identical file). A changed scene regenerates the Text Elements
   index and the Drawing block in the SAME block kind as the source (json stays json,
   compressed stays compressed, 256-char base64 chunks separated by a blank line). New
   files are written with a json block.

   Untrusted input: size/depth/element-count limits; every failure is a FormatError (fail
   closed, nothing half-parsed is returned); keys __proto__ / constructor / prototype are
   refused anywhere in the drawing JSON; maps built here have a null prototype. */

export const LIMITS = Object.freeze({
  maxInputChars: 64 * 1024 * 1024,   // whole file
  maxJsonChars: 64 * 1024 * 1024,    // drawing JSON after decompression
  maxDepth: 64,                      // JSON nesting
  maxElements: 200000,
  maxFrontmatterChars: 64 * 1024,
  maxLinks: 20000,
});

export class FormatError extends Error {
  constructor(code, message) {
    super("excalidraw: " + message);
    this.name = "FormatError";
    this.code = code;
  }
}

const fail = (code, msg) => { throw new FormatError(code, msg); };
const own = (o, k) => Object.prototype.hasOwnProperty.call(o, k);
const isObj = (v) => v !== null && typeof v === "object" && !Array.isArray(v);
const BAD_KEYS = new Set(["__proto__", "constructor", "prototype"]);
const ID_RE = /^[A-Za-z0-9_-]{1,128}$/;

/* ---------------------------------------------------------------- LZ-String (base64) */
// Stream format: LZW-style codes written LSB-first with a growing bit width (starting at
// 2 bits); code 0 = new 8-bit char literal, 1 = new 16-bit char literal, 2 = end of
// stream, >= 3 = dictionary entry. Every literal and every emitted entry adds one
// dictionary slot; the width grows when the slot count reaches the next power of two.
// Packed 6 bits per base64 char, padded with '=' to a multiple of 4.

const B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/=";
const B64_VAL = (() => {
  const m = new Int16Array(128).fill(-1);
  for (let i = 0; i < B64.length; i++) m[B64.charCodeAt(i)] = i;
  return m;
})();

export function lzCompressToBase64(input) {
  if (typeof input !== "string") fail("type", "compress: input is not a string");
  const out = [];
  let val = 0, pos = 0;
  const put = (v, n) => {
    for (let i = 0; i < n; i++) {
      val = (val << 1) | (v & 1);
      if (pos === 5) { out.push(B64[val]); val = 0; pos = 0; } else pos++;
      v >>= 1;
    }
  };
  const dict = new Map();
  const fresh = new Set();
  let w = "", enlargeIn = 2, dictSize = 3, numBits = 2;
  const bump = () => { if (--enlargeIn === 0) { enlargeIn = 2 ** numBits; numBits++; } };
  const emit = () => {
    if (fresh.has(w)) {
      const code = w.charCodeAt(0);
      if (code < 256) { put(0, numBits); put(code, 8); } else { put(1, numBits); put(code, 16); }
      bump();
      fresh.delete(w);
    } else {
      put(dict.get(w), numBits);
    }
    bump();
  };
  for (let i = 0; i < input.length; i++) {
    const c = input[i];
    if (!dict.has(c)) { dict.set(c, dictSize++); fresh.add(c); }
    const wc = w + c;
    if (dict.has(wc)) { w = wc; continue; }
    emit();
    dict.set(wc, dictSize++);
    w = c;
  }
  if (w !== "") emit();
  put(2, numBits);
  for (;;) { // flush the last partial char
    val <<= 1;
    if (pos === 5) { out.push(B64[val]); break; }
    pos++;
  }
  const s = out.join("");
  return s + ["", "===", "==", "="][s.length % 4];
}

// Returns the decoded string; throws FormatError on a malformed stream or when the output
// would exceed maxChars (decompression bomb).
export function lzDecompressFromBase64(input, maxChars = LIMITS.maxJsonChars) {
  if (typeof input !== "string") fail("type", "decompress: input is not a string");
  if (input.length === 0) fail("lz", "compressed block is empty");
  const len = input.length;
  const at = (i) => {
    const c = input.charCodeAt(i);
    const v = c < 128 ? B64_VAL[c] : -1;
    if (v < 0) fail("lz", "compressed block: invalid base64 character");
    return v === 64 ? 0 : v; // '=' padding reads as zero bits
  };
  let cur = at(0), mask = 32, idx = 1;
  const bits = (n) => {
    let r = 0;
    for (let p = 0; p < n; p++) {
      if (cur & mask) r |= 1 << p;
      mask >>= 1;
      if (mask === 0) {
        if (idx >= len) { if (idx > len) fail("lz", "compressed block is truncated"); cur = 0; idx++; }
        else cur = at(idx++);
        mask = 32;
      }
    }
    return r;
  };
  const dict = [null, null, null];
  let enlargeIn = 4, numBits = 3, total = 0;
  const out = [];
  const push = (s) => {
    total += s.length;
    if (total > maxChars) fail("size", `decompressed drawing exceeds ${maxChars} chars`);
    out.push(s);
  };
  let c;
  switch (bits(2)) {
    case 0: c = String.fromCharCode(bits(8)); break;
    case 1: c = String.fromCharCode(bits(16)); break;
    case 2: return "";
    default: fail("lz", "compressed block: bad stream header");
  }
  dict.push(c);
  let w = c;
  push(c);
  for (;;) {
    if (idx > len) fail("lz", "compressed block is truncated");
    let code = bits(numBits);
    if (code === 0 || code === 1) {
      dict.push(String.fromCharCode(bits(code === 0 ? 8 : 16)));
      code = dict.length - 1;
      enlargeIn--;
    } else if (code === 2) {
      return out.join("");
    }
    if (enlargeIn === 0) { enlargeIn = 2 ** numBits; numBits++; }
    let entry;
    if (code >= 3 && code < dict.length) entry = dict[code];
    else if (code === dict.length) entry = w + w[0];
    else fail("lz", "compressed block: invalid dictionary reference");
    push(entry);
    dict.push(w + entry[0]);
    enlargeIn--;
    w = entry;
    if (enlargeIn === 0) { enlargeIn = 2 ** numBits; numBits++; }
  }
}

/* ---------------------------------------------------------------- JSON (untrusted) */

// Linear pre-scan: nesting depth before JSON.parse (a deep "[[[[…" would otherwise blow
// the native parser's stack).
function checkDepth(s, maxDepth) {
  let d = 0, inStr = false;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    if (inStr) {
      if (c === 92) i++;            // backslash: skip the escaped char
      else if (c === 34) inStr = false;
    } else if (c === 34) inStr = true;
    else if (c === 123 || c === 91) { if (++d > maxDepth) fail("depth", `drawing JSON nesting deeper than ${maxDepth}`); }
    else if (c === 125 || c === 93) d--;
  }
}

// Own-key walk of the parsed value: refuses prototype-polluting keys anywhere.
function checkKeys(v, depth) {
  if (depth > 512) fail("depth", "drawing JSON too deep");
  if (Array.isArray(v)) { for (let i = 0; i < v.length; i++) checkKeys(v[i], depth + 1); return; }
  if (v === null || typeof v !== "object") return;
  for (const k of Object.keys(v)) {
    if (BAD_KEYS.has(k)) fail("proto", `refused key "${k}" in drawing JSON`);
    checkKeys(v[k], depth + 1);
  }
  // JSON.parse makes "__proto__" an own property; Object.keys lists it, but be explicit.
  if (own(v, "__proto__")) fail("proto", 'refused key "__proto__" in drawing JSON');
}

function parseSceneJson(json, lim) {
  if (json.length > lim.maxJsonChars) fail("size", `drawing JSON exceeds ${lim.maxJsonChars} chars`);
  checkDepth(json, lim.maxDepth);
  let doc;
  try { doc = JSON.parse(json); } catch (e) { fail("json", "drawing JSON does not parse: " + (e && e.message)); }
  if (!isObj(doc)) fail("schema", "drawing JSON is not an object");
  checkKeys(doc, 0);
  if (doc.type !== "excalidraw") fail("schema", 'drawing JSON "type" is not "excalidraw"');
  const els = own(doc, "elements") ? doc.elements : [];
  if (!Array.isArray(els)) fail("schema", '"elements" is not an array');
  if (els.length > lim.maxElements) fail("size", `more than ${lim.maxElements} elements`);
  for (const el of els) {
    if (!isObj(el) || typeof el.id !== "string" || typeof el.type !== "string")
      fail("schema", "an element is not an object with string id and type");
  }
  if (own(doc, "appState") && !isObj(doc.appState)) fail("schema", '"appState" is not an object');
  if (own(doc, "files") && !isObj(doc.files)) fail("schema", '"files" is not an object');
  const scene = {
    elements: els,
    appState: own(doc, "appState") ? doc.appState : {},
    files: own(doc, "files") ? doc.files : {},
  };
  // envelope = every top-level key in source order; scene keys are placeholders.
  const envelope = [];
  for (const k of Object.keys(doc)) envelope.push([k, k in scene ? undefined : doc[k]]);
  return { scene, envelope, canon: JSON.stringify(doc) };
}

const SCENE_KEYS = ["elements", "appState", "files"];
function sceneDoc(scene, envelope) {
  if (!isObj(scene) || !Array.isArray(scene.elements)) fail("schema", "serialize: scene.elements is not an array");
  const doc = {};
  const env = Array.isArray(envelope) && envelope.length
    ? envelope
    : [["type", "excalidraw"], ["version", 2], ["source", "opensidian"], ["elements"], ["appState"], ["files"]];
  const seen = new Set();
  for (const [k, v] of env) {
    if (BAD_KEYS.has(k)) continue;
    seen.add(k);
    if (SCENE_KEYS.includes(k)) doc[k] = scene[k] ?? (k === "elements" ? [] : {});
    else doc[k] = v;
  }
  // A scene key the source file did not have is added only when it carries data (keeps an
  // unchanged scene byte-identical).
  for (const k of SCENE_KEYS) {
    if (seen.has(k)) continue;
    const v = scene[k];
    if (k === "elements" || (isObj(v) && Object.keys(v).length)) doc[k] = v ?? [];
  }
  doc.type = "excalidraw";
  return doc;
}

/* ---------------------------------------------------------------- markdown parts */

function parseFrontmatter(s, lim) {
  // s starts right after an optional BOM. Returns { raw, data, end } or null.
  if (!s.startsWith("---\n")) return null;
  let i = 4;
  for (;;) {
    const nl = s.indexOf("\n", i);
    const line = nl < 0 ? s.slice(i) : s.slice(i, nl);
    if (line === "---" || line === "...") {
      const end = nl < 0 ? s.length : nl + 1;
      if (end > lim.maxFrontmatterChars) fail("size", "frontmatter too large");
      const raw = s.slice(0, end);
      const data = Object.create(null);
      for (const l of s.slice(4, i).split("\n")) {
        const m = /^([A-Za-z0-9_][A-Za-z0-9_ .-]*?):(?:\s+(.*))?$/.exec(l);
        if (!m || BAD_KEYS.has(m[1])) continue;
        data[m[1]] = m[2] === undefined ? "" : m[2];
      }
      return { raw, data, end };
    }
    if (nl < 0) fail("frontmatter", "frontmatter is not closed");
    i = nl + 1;
    if (i > lim.maxFrontmatterChars) fail("size", "frontmatter too large");
  }
}

export function isDrawingMarkdown(text) {
  if (typeof text !== "string") return false;
  const s = text.replace(/^﻿/, "").slice(0, LIMITS.maxFrontmatterChars + 8).replace(/\r\n/g, "\n");
  try {
    const fm = parseFrontmatter(s, LIMITS);
    return !!fm && own(fm.data, "excalidraw-plugin");
  } catch { return false; }
}

// Structural lines of the index are escaped with a backslash so a text element can never
// open a section, a comment or a fence in the file.
const STRUCT_RE = /^(?:%%|#{1,6}(?:\s|$)|```|~~~|---\s*$|\\)/;
function escIndexLine(l) { return STRUCT_RE.test(l) ? "\\" + l : l; }
function unescIndexLine(l) { return l.startsWith("\\") ? l.slice(1) : l; }

function textIndexOf(elements) {
  let s = "";
  for (const el of elements) {
    if (!isObj(el) || el.type !== "text" || el.isDeleted === true || !ID_RE.test(el.id)) continue;
    const t = typeof el.originalText === "string" ? el.originalText : typeof el.text === "string" ? el.text : "";
    s += t.split("\n").map(escIndexLine).join("\n") + " ^" + el.id + "\n\n";
  }
  return s;
}

function parseTextIndex(body) {
  const out = [];
  let acc = [];
  for (const l of body.split("\n")) {
    if (l === "" && acc.length === 0) continue;
    acc.push(l);
    const m = / \^([A-Za-z0-9_-]{1,128})$/.exec(l);
    if (m) {
      acc[acc.length - 1] = l.slice(0, m.index);
      out.push({ id: m[1], text: acc.map(unescIndexLine).join("\n") });
      acc = [];
    }
  }
  return out;
}

function vaultPath(target) {
  // Lexical confinement only (media.js does the vault-side checks).
  let p = target.split("|")[0].trim();
  if (!p || p.length > 1024 || /[\x00-\x1f]/.test(p)) return null;
  if (/^[A-Za-z][A-Za-z0-9+.-]*:/.test(p)) return null;          // scheme / drive letter
  if (p.startsWith("/") || p.startsWith("\\")) return null;       // absolute
  if (p.split(/[\\/]/).some((seg) => seg === "..")) return null;  // traversal
  return p;
}

function parseEmbedded(body) {
  const out = [];
  for (const l of body.split("\n")) {
    const m = /^([A-Za-z0-9_-]{1,128}): (.+)$/.exec(l);
    if (!m) continue;
    const link = m[2].trim();
    const w = /^!?\[\[([^\]]+)\]\]$/.exec(link);
    out.push({ fileId: m[1], link, path: w ? vaultPath(w[1]) : null });
  }
  return out;
}

function embeddedText(list) {
  let s = "";
  for (const e of list || []) {
    if (!e || !ID_RE.test(e.fileId)) continue;
    let link = typeof e.link === "string" ? e.link : "";
    if (typeof e.path === "string" && vaultPath(e.path) !== null) link = "[[" + e.path + "]]";
    if (!link || /[\r\n]/.test(link)) continue;
    s += e.fileId + ": " + link + "\n";
  }
  return s;
}

const embKey = (list) => JSON.stringify((list || []).map((e) => [e && e.fileId, e && e.path, e && e.link]));

function linksOf(elements, lim) {
  const out = [];
  const add = (elementId, raw, from) => {
    if (out.length >= lim.maxLinks) return;
    let kind, target = raw;
    const w = /^\[\[([^\]]+)\]\]$/.exec(raw);
    if (w) { kind = "wiki"; target = w[1].split("|")[0].trim(); }
    else if (/^[A-Za-z][A-Za-z0-9+.-]*:/.test(raw)) kind = "url";
    else kind = "path";
    out.push({ elementId, from, kind, link: raw, target });
  };
  for (const el of elements) {
    if (!isObj(el) || el.isDeleted === true) continue;
    if (typeof el.link === "string" && el.link) add(el.id, el.link, "link");
    if (el.type === "text") {
      const t = typeof el.originalText === "string" ? el.originalText : el.text;
      if (typeof t !== "string") continue;
      for (const m of t.matchAll(/\[\[([^\]\n]{1,1024})\]\]/g)) add(el.id, m[0], "text");
    }
  }
  return out;
}

/* ---------------------------------------------------------------- parse */

function kindOf(ext) {
  const e = String(ext || "").toLowerCase();
  if (e.endsWith("excalidraw.md") || e === "md" || e.endsWith(".md")) return "excalidraw.md";
  if (e.endsWith("excalidraw")) return "excalidraw";
  fail("ext", `unknown drawing extension "${ext}"`);
}

export function parseDrawing(text, ext, opts) {
  const lim = Object.assign({}, LIMITS, opts && opts.limits);
  if (typeof text !== "string") fail("type", "input is not a string");
  if (text.length > lim.maxInputChars) fail("size", `file exceeds ${lim.maxInputChars} chars`);
  const kind = kindOf(ext);
  let s = text;
  const bom = s.startsWith("﻿");
  if (bom) s = s.slice(1);
  const eol = s.includes("\r\n") ? "\r\n" : "\n";
  if (eol === "\r\n") s = s.replace(/\r\n/g, "\n");
  const source = { text, bom, eol, kind };

  if (kind === "excalidraw") {
    if (!s.trim()) fail("empty", "file is empty");
    const j = parseSceneJson(s, lim);
    source.canon = j.canon;
    const m = /^\{\n([ \t]+)"/.exec(s);
    const meta = mkMeta({ kind, envelope: j.envelope, source, indent: m ? m[1] : s.startsWith("{\n") ? 2 : 0,
      trailingNewline: s.endsWith("\n") });
    meta.links = linksOf(j.scene.elements, lim);
    return { kind, scene: j.scene, meta };
  }

  // ---- .excalidraw.md
  const fm = parseFrontmatter(s, lim);
  const bodyStart = fm ? fm.end : 0;
  // The Drawing block is the LAST "## Drawing" header followed by a json fence: text
  // earlier in the file can never be mistaken for it.
  const re = /(^|\n)## Drawing\n```(json|compressed-json)\n/g;
  let dm = null, m;
  while ((m = re.exec(s)) !== null) { if (m.index + m[1].length >= bodyStart) dm = m; re.lastIndex = m.index + 1; }
  if (!dm) fail("nodrawing", 'no "## Drawing" block with a json / compressed-json fence');
  const dStart = dm.index + dm[1].length;
  const cStart = dm.index + dm[0].length;
  const close = s.indexOf("\n```", cStart - 1);
  let cEnd = close;
  if (close >= 0 && s.slice(close + 4, close + 5) !== "\n" && close + 4 !== s.length) cEnd = -1;
  if (cEnd < 0) fail("fence", "Drawing block fence is not closed");
  const content = cEnd < cStart ? "" : s.slice(cStart, cEnd);
  const blockKind = dm[2];
  const dEnd = Math.min(s.length, cEnd + 5);   // after "\n```\n"
  let json;
  if (blockKind === "json") json = content.trim();
  else {
    const b = content.replace(/\s+/g, "");
    if (!/^[A-Za-z0-9+/]*={0,3}$/.test(b)) fail("lz", "compressed block: invalid base64 character");
    json = lzDecompressFromBase64(b, lim.maxJsonChars);
  }
  const j = parseSceneJson(json, lim);
  source.canon = j.canon;
  // The inner JSON layout is kept (the community plugin compresses tab-indented JSON), so a
  // re-save stays structurally equal to what that plugin writes.
  const bi = /^\{\r?\n([ \t]{1,8})"/.exec(json);
  const blockIndent = bi ? bi[1] : 0;

  // Sections between the data header (or frontmatter) and the Drawing block.
  const mid = s.slice(bodyStart, dStart);
  const hm = /(^|\n)# Excalidraw Data\n/.exec(mid);
  const prefix = hm ? mid.slice(0, hm.index + hm[1].length) : "";
  const parts = []; // {t:"raw"|"text"|"emb", raw}
  let rest = hm ? mid.slice(hm.index + hm[0].length) : mid;
  if (hm) parts.push({ t: "raw", raw: "# Excalidraw Data\n" });
  let textIdx = null, embedded = null;
  // Walk line by line; a section runs until the next "## " header line or a "%%" line.
  const lines = rest.split("\n");
  const tailNl = rest.endsWith("\n");
  if (tailNl) lines.pop();
  let cur = null;
  const flush = () => { if (cur) { parts.push(cur); cur = null; } };
  for (const l of lines) {
    const known = hm && (l === "## Text Elements" || l === "## Embedded Files" || l === "## Embedded files");
    if (known) {
      flush();
      cur = { t: l === "## Text Elements" ? "text" : "emb", head: l + "\n", body: "" };
      continue;
    }
    // An index line ending in " ^<id>" is always an entry (text may look like a heading).
    if (cur && cur.t !== "raw" && (l === "%%" || (/^#{1,2} /.test(l) && !/ \^[A-Za-z0-9_-]{1,128}$/.test(l)))) flush();
    if (!cur) cur = { t: "raw", raw: "" };
    if (cur.t === "raw") cur.raw += l + "\n"; else cur.body += l + "\n";
  }
  flush();
  if (!tailNl && parts.length) { // the region always ends right before "## Drawing" => after a "\n"
    const p = parts[parts.length - 1];
    if (p.t === "raw") p.raw = p.raw.slice(0, -1); else p.body = p.body.slice(0, -1);
  }
  for (const p of parts) {
    if (p.t === "text") { p.raw = p.head + p.body; if (!textIdx) textIdx = parseTextIndex(p.body); }
    if (p.t === "emb") { p.raw = p.head + p.body; if (!embedded) embedded = parseEmbedded(p.body); }
  }
  source.prefix = prefix;
  source.parts = parts;
  source.drawRaw = s.slice(dStart, dEnd);
  source.tail = s.slice(dEnd);
  source.embKey = embKey(embedded || []);
  source.frontmatterRaw = fm ? fm.raw : "";
  const meta = mkMeta({
    kind, envelope: j.envelope, source, blockKind, blockIndent,
    frontmatter: { raw: fm ? fm.raw : "", data: fm ? fm.data : Object.create(null) },
    isDrawing: !!fm && own(fm.data, "excalidraw-plugin"),
    textElements: textIdx || [],
    embedded: embedded || [],
  });
  meta.links = linksOf(j.scene.elements, lim);
  return { kind, scene: j.scene, meta };
}

function mkMeta(o) {
  const meta = {
    kind: o.kind,
    frontmatter: o.frontmatter || { raw: "", data: Object.create(null) },
    isDrawing: o.isDrawing ?? o.kind === "excalidraw",
    textElements: o.textElements || [],
    embedded: o.embedded || [],
    links: [],
    blockKind: o.blockKind || null,
    blockIndent: o.blockIndent || 0,
    indent: o.indent ?? 2,
    trailingNewline: o.trailingNewline ?? false,
    envelope: o.envelope,
  };
  // The original bytes, kept out of enumeration (structuredClone / JSON of meta stay small).
  Object.defineProperty(meta, "source", { value: o.source, enumerable: false, writable: true });
  return meta;
}

/* ---------------------------------------------------------------- serialize */

const NEW_FM = "---\n\nexcalidraw-plugin: parsed\ntags: [excalidraw]\n\n---\n";

function chunk(b64) {
  const out = [];
  for (let i = 0; i < b64.length; i += 256) out.push(b64.slice(i, i + 256));
  return out.join("\n\n");
}

export function serializeDrawing(scene, meta, kind) {
  const k = kind ? kindOf(kind) : meta && meta.kind ? meta.kind : fail("ext", "serialize: no kind");
  const src = meta && meta.source && meta.source.kind === k ? meta.source : null;
  const doc = sceneDoc(scene, meta && meta.envelope);
  const compact = JSON.stringify(doc);
  const same = !!src && compact === src.canon;
  const fin = (body) => {
    let t = body;
    if (src && src.eol === "\r\n") t = t.replace(/\n/g, "\r\n");
    return (src && src.bom ? "﻿" : "") + t;
  };

  if (k === "excalidraw") {
    if (same) return src.text;
    const ind = meta && typeof meta.indent === "string" ? meta.indent : meta && typeof meta.indent === "number" ? meta.indent : 2;
    return fin(JSON.stringify(doc, null, ind) + (meta && meta.trailingNewline ? "\n" : ""));
  }

  const blockKind = (meta && meta.blockKind) || "json";
  const bi = meta && meta.blockIndent;
  const bInd = (typeof bi === "string" && /^[ \t]{1,8}$/.test(bi)) || (Number.isInteger(bi) && bi > 0 && bi <= 8) ? bi : 0;
  const body = bInd ? JSON.stringify(doc, null, bInd) : compact;
  const drawing = same
    ? src.drawRaw
    : "## Drawing\n```" + blockKind + "\n" +
      (blockKind === "compressed-json" ? chunk(lzCompressToBase64(body)) : body) + "\n```\n";
  const textIdx = textIndexOf(doc.elements);
  const emb = meta && Array.isArray(meta.embedded) ? meta.embedded : [];

  if (!src) {
    const fmRaw = meta && meta.frontmatter && typeof meta.frontmatter.raw === "string" && meta.frontmatter.raw
      ? meta.frontmatter.raw : NEW_FM;
    const embS = embeddedText(emb);
    return fin(fmRaw + "# Excalidraw Data\n\n## Text Elements\n" + textIdx +
      (embS ? "## Embedded Files\n" + embS + "\n" : "") + "%%\n" + drawing + "%%");
  }

  const fmRaw = meta.frontmatter && typeof meta.frontmatter.raw === "string" ? meta.frontmatter.raw : src.frontmatterRaw;
  const embSame = embKey(emb) === src.embKey;
  if (same && embSame && fmRaw === src.frontmatterRaw) return src.text; // nothing changed
  let out = fmRaw + src.prefix;
  let wroteEmb = false;
  for (const p of src.parts) {
    if (p.t === "text") out += same ? p.raw : "## Text Elements\n" + textIdx;
    else if (p.t === "emb") {
      if (wroteEmb && !embSame) continue;
      wroteEmb = true;
      out += embSame ? p.raw : "## Embedded Files\n" + embeddedText(emb) + "\n";
    } else {
      if (!wroteEmb && !embSame && emb.length && p.raw.startsWith("%%\n") && !src.parts.some((q) => q.t === "emb")) {
        out += "## Embedded Files\n" + embeddedText(emb) + "\n";
        wroteEmb = true;
      }
      out += p.raw;
    }
  }
  // No section and no "%%" line to put a new Embedded Files section before: right above
  // the Drawing block (the reader accepts it on either side of "%%").
  if (!wroteEmb && !embSame && emb.length && !src.parts.some((q) => q.t === "emb")) {
    if (out && !out.endsWith("\n")) out += "\n";
    out += "## Embedded Files\n" + embeddedText(emb) + "\n";
  }
  return fin(out + drawing + src.tail);
}
