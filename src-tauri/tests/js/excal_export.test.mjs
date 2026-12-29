// SPDX-License-Identifier: GPL-3.0-or-later
// Unit tests for the Excalidraw core plugin's image export (goal excal-export, #606): ui/plugins/excalidraw.js
// exportName / exportPath / cleanSvg (pure) and the capture of upstream's legacy download (<a download> on a
// blob: URL) into ExcalidrawView.exportImage -> deps.exportImage (excal_io export), plus the bundled-font fetch.
//   node src-tauri/tests/js/excal_export.test.mjs [repo-root]   (no npm deps; cargo ignores this dir)
// Prints "ok"/"FAIL" per case and "EXPORT-TESTS PASS n=<n>" or exits 1.
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = path.resolve(process.argv[2] || path.join(path.dirname(fileURLToPath(import.meta.url)), "../../.."));
const sleep = ms => new Promise(r => setTimeout(r, ms));

/* ---- DOM / host stubs (as excal_view.test.mjs) ---- */
function el() {
  return {
    h: {}, style: {}, hidden: false, className: "", dataset: {}, textContent: "", isConnected: true,
    contains: () => true, querySelector: () => null,
    classList: { add() {}, remove() {}, contains: () => false },
    addEventListener(t, f) { (this.h[t] = this.h[t] || []).push(f); },
    appendChild(c) { return c; }, remove() {},
    getBoundingClientRect: () => ({ left: 10, top: 20, width: 300, height: 200 }),
  };
}
globalThis.window = globalThis;
globalThis.document = {
  baseURI: pathToFileURL(path.join(root, "ui") + "/").href,
  createElement: el, head: { appendChild() {} }, querySelector: () => null,
  body: { classList: { contains: () => false } },
};
const netFetches = [];
globalThis.fetch = async u => { netFetches.push(String(u)); throw new Error("no network in unit tests"); };
/* the DOM anchor upstream's legacy save clicks: a "navigation" = the browser download this webview never completes */
const navigated = [];
class HTMLAnchorElement {
  constructor() { this.attrs = {}; }
  setAttribute(k, v) { this.attrs[k] = String(v); }
  getAttribute(k) { return k in this.attrs ? this.attrs[k] : null; }
  hasAttribute(k) { return k in this.attrs; }
  set href(v) { this.attrs.href = String(v); } get href() { return this.attrs.href || ""; }
  set download(v) { this.attrs.download = String(v); } get download() { return this.attrs.download || ""; }
  click() { navigated.push(this.attrs.href); }
}
globalThis.HTMLAnchorElement = HTMLAnchorElement;
class ItemView { constructor(leaf) { this.leaf = leaf; this.containerEl = el(); this.contentEl = el(); } }
class WorkspaceLeaf { async setViewState() {} }
const viewRegistry = {
  viewByType: {}, typeByExtension: {},
  registerView(t, f) { this.viewByType[t] = f; }, unregisterView(t) { delete this.viewByType[t]; },
  isExtensionRegistered(e) { return e in this.typeByExtension; },
  registerExtensions(es, t) { for (const e of es) this.typeByExtension[e] = t; },
  unregisterExtensions(es) { for (const e of es) delete this.typeByExtension[e]; },
  getTypeByExtension(e) { return this.typeByExtension[e]; }, on() {},
};
const app = { viewRegistry, vault: { getAbstractFileByPath: () => null }, metadataCache: { getFileCache: () => ({}) } };
const vault = new Map();                             // what excal_io export wrote (path -> base64)
const notes = [], fontAsks = [];
const deps = {
  X: { ItemView, WorkspaceLeaf }, app,
  read: async p => { throw new Error("ENOENT " + p); }, write: async () => {}, fileOf: () => null,
  theme: () => "light", lang: () => "en", pref: { v: true, get() { return this.v; }, set(x) { this.v = x; } }, config: {},
  notify: m => notes.push(m),
  // excal_io export: create-new only (EEXIST when taken), as Rust canvasfs::export
  exportImage: async (p, b64) => { if (vault.has(p)) throw "EEXIST: file already exists, excalidraw export '" + p + "'"; vault.set(p, b64); return p; },
  font: async rel => { fontAsks.push(rel); if (rel !== "Excalifont/E.woff2") throw "ENOENT: no bundled font"; return new Uint8Array([0x77, 0x4f, 0x46, 0x32]).buffer; },
};

await import(pathToFileURL(path.join(root, "ui/plugins/excalidraw.js")).href);
const F = window.__osExcalFactory;
const EX = F(deps);

let n = 0, bad = 0;
async function t(name, fn) {
  try { await fn(); n++; console.log("ok   " + name); }
  catch (e) { n++; bad++; console.log("FAIL " + name + ": " + (e && e.stack || e)); }
}
const is = (a, b, m) => { if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error((m || "") + " got " + JSON.stringify(a) + " want " + JSON.stringify(b)); };
const ok = (c, m) => { if (!c) throw new Error(m || "assertion failed"); };
const dec = b64 => Buffer.from(b64, "base64").toString("utf8");

await t("exportName: the dialog's name, sanitized; extension from the name or the type; fallbacks", () => {
  is(F.exportName("Plan.png", "D/Plan.excalidraw", "image/png"), { stem: "Plan", ext: ".png" });
  is(F.exportName("Plan.excalidraw.svg", "D/Plan.excalidraw", "image/svg+xml"), { stem: "Plan.excalidraw", ext: ".svg" });
  is(F.exportName("", "D/Plan.excalidraw", "image/svg+xml"), { stem: "Plan", ext: ".svg" });
  is(F.exportName("../../etc/passwd.png", "Plan.excalidraw", "image/png"), { stem: "etc passwd", ext: ".png" });
  is(F.exportName("a/b\\c:d*e?f\"g<h>i|j%k#l^m[n]o\u0007.png", "x.excalidraw", ""), { stem: "a b c d e f g h i j k l m n o", ext: ".png" });
  is(F.exportName(".hidden.png", "x.excalidraw", ""), { stem: "hidden", ext: ".png" });
  is(F.exportName("  ...  .png", "Notes/Sketch.excalidraw.md", ""), { stem: "Sketch", ext: ".png" });
  is(F.exportName("CON.png", "x.excalidraw", ""), { stem: "_CON", ext: ".png" });
  is(F.exportName("x".repeat(300) + ".png", "x.excalidraw", "").stem.length, 120);
  is(F.exportName("", "", ""), { stem: "Drawing", ext: ".png" });
  is(F.exportName("Plan.svg.png", "x.excalidraw", "image/svg+xml"), { stem: "Plan.svg", ext: ".png" });
});

await t("exportPath: next to the drawing, then numbered", () => {
  is(F.exportPath("Drawings/Plan.excalidraw", "Plan", ".png", 0), "Drawings/Plan.png");
  is(F.exportPath("Drawings/Sub/Plan.excalidraw.md", "Plan", ".svg", 2), "Drawings/Sub/Plan 2.svg");
  is(F.exportPath("Plan.excalidraw", "Plan", ".png", 1), "Plan 1.png");
});

await t("cleanSvg: a non-inlined font face and a remote link go, data fonts / fragments / text stay", () => {
  const svg = '<svg xmlns="http://www.w3.org/2000/svg"><defs><style class="style-fonts">\n' +
    '@font-face { font-family: Excalifont; src: url(data:font/woff2;base64,d09G); }\n' +
    '@font-face { font-family: Nunito; src: url(http://tauri.localhost/opensidian-no-remote-fallback/fonts/Nunito/N.woff2); }\n' +
    '@font-face { font-family: Virgil; src: url("tauri://localhost/vendor/excalidraw/fonts/Virgil/V.woff2"); }</style></defs>' +
    '<a href="https://example.org/x"><rect/></a><a xlink:href=\'#frag\'><rect/></a><a href="data:text/html,x"><circle/></a><text>see https://example.org</text></svg>';
  const out = F.cleanSvg(svg);
  ok(out.includes("Excalifont; src: url(data:font/woff2;base64,d09G)"), "data font dropped: " + out);
  ok(!/Nunito|Virgil|tauri/.test(out), "remote font kept: " + out);
  ok(out.includes("<a><rect/></a>") && out.includes("<a xlink:href='#frag'>") && out.includes("<a><circle/></a>"), "links: " + out);
  ok(out.includes("<text>see https://example.org</text>"), "text changed: " + out);
  ok(out.includes('xmlns="http://www.w3.org/2000/svg"'), "namespace changed");
});

await EX.plugin.load();
const v = new EX.ExcalidrawView({ updateHeader() {} });
v.path = "Drawings/Plan.excalidraw";
v.containerEl.hidden = true;                          // its own [exc:] token is not under test here
let dialogOpen = false;
// upstream portals the dialog to document.body: "open" is the editor state appState.openDialog (rB1 on the box)
v.api = { getAppState: () => ({ openDialog: dialogOpen ? { name: "imageExport" } : null }) };
v.hostEl.querySelector = () => null;      // never inside the host element
const PNG = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3]);
const save = (bytes, type, name) => {                   // what upstream's legacy fileSave does
  const a = new HTMLAnchorElement();
  a.download = name; a.href = URL.createObjectURL(new Blob([bytes], { type }));
  a.click();
  return a.href;
};

await t("dialog closed: an <a download> click is left alone (no capture, no write)", async () => {
  const href = save(PNG, "image/png", "Plan.png");
  await sleep(20);
  is(navigated, [href]); is(vault.size, 0);
});

await t("dialog open: PNG goes to the vault next to the drawing, never over an existing file", async () => {
  dialogOpen = true; navigated.length = 0;
  vault.set("Drawings/Plan.png", "taken");
  save(PNG, "image/png", "Plan.png");
  await sleep(50);
  is(navigated, [], "the download was not captured");
  is([...vault.keys()], ["Drawings/Plan.png", "Drawings/Plan 1.png"]);
  is(vault.get("Drawings/Plan.png"), "taken", "an existing file changed");
  is([...Buffer.from(vault.get("Drawings/Plan 1.png"), "base64")], [...PNG], "bytes");
  ok(notes.some(m => m.includes("Drawings/Plan 1.png")), "notice: " + notes);
  ok(/\[exexp:1\|Drawings\/Plan_1\.png\]/.test(EX.census()), "census " + EX.census());
});

await t("dialog open: SVG is cleaned of remote references before the write", async () => {
  const svg = '<svg xmlns="http://www.w3.org/2000/svg"><style>@font-face { font-family: X; src: url(http://h/x.woff2); }</style><a href="http://h"><rect/></a></svg>';
  save(new TextEncoder().encode(svg), "image/svg+xml", "Plan.excalidraw.svg");
  await sleep(50);
  const out = dec(vault.get("Drawings/Plan.excalidraw.svg") || "");
  ok(out.startsWith("<svg") && !/http:\/\/h/.test(out), "svg " + out);
});

await t("a refused write is reported, nothing navigates", async () => {
  const e0 = deps.exportImage; deps.exportImage = async () => { throw "EINVAL: remote reference in SVG (url(x), excalidraw export 'p'"; };
  notes.length = 0;
  save(PNG, "image/png", "Plan.png");
  await sleep(50);
  deps.exportImage = e0;
  is(navigated, []);
  ok(notes.length === 1 && notes[0].includes("EINVAL"), "notice " + notes);
  ok(/\[exexp:2\|err:EINVAL\]/.test(EX.census()), "census " + EX.census());
});

await t("bundled fonts are read through excal_font; any other fetch is untouched", async () => {
  window.EXCALIDRAW_ASSET_PATH = "tauri://localhost/vendor/excalidraw/";
  const r = await fetch(new URL("tauri://localhost/vendor/excalidraw/fonts/Excalifont/E.woff2"), { headers: { Accept: "font/woff2" } });
  ok(r.ok, "status"); is([...new Uint8Array(await r.arrayBuffer())], [0x77, 0x4f, 0x46, 0x32]);
  is(fontAsks, ["Excalifont/E.woff2"]);
  let failed = false;
  try { await fetch("tauri://localhost/vendor/excalidraw/fonts/Nope/N.woff2"); } catch (_) { failed = true; }
  ok(failed, "a missing font must fail (upstream then tries its fallback)");
  is(netFetches, [], "a font fetch reached the network");
  try { await fetch("https://example.org/x"); } catch (_) {}
  is(netFetches, ["https://example.org/x"], "other fetches pass through");
});

console.log(bad ? "EXPORT-TESTS FAIL " + bad + "/" + n : "EXPORT-TESTS PASS n=" + n);
process.exit(bad ? 1 : 0);
