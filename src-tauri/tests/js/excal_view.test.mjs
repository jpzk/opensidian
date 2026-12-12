// SPDX-License-Identifier: GPL-3.0-or-later
// Unit tests for the core Excalidraw VIEW WRAPPER (ui/plugins/excalidraw.js) with the real codec
// (ui/plugins/excalidraw/format.js) and stubbed host (X / app / DOM) and a stubbed editor bundle:
//   node src-tauri/tests/js/excal_view.test.mjs [repo-root]   (no npm deps; cargo ignores this dir)
// Covers: register/unregister + the setViewState route for drawing notes, load, NO write without user input
// (upstream's own version bumps absorbed), debounced autosave in the same format, flush on close, a failed
// write keeps dirty, rename follows the file. Prints "ok"/"FAIL" per case and "VIEW-TESTS PASS n=<n>" or exits 1.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = path.resolve(process.argv[2] || path.join(path.dirname(fileURLToPath(import.meta.url)), "../../.."));
const FX = path.join(root, "ui/plugins/excalidraw/test/fixtures");
const fx = n => fs.readFileSync(path.join(FX, n), "utf8");
const sleep = ms => new Promise(r => setTimeout(r, ms));

/* ---- DOM / host stubs ---- */
function el() {
  return {
    h: {}, style: {}, hidden: false, className: "", dataset: {}, textContent: "",
    classList: { add() {}, remove() {}, contains: () => false },
    addEventListener(t, f) { (this.h[t] = this.h[t] || []).push(f); },
    fire(t) { for (const f of this.h[t] || []) f({ type: t }); },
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
let lastProps = null;
window.OpensidianExcalidraw = {                      // the editor bundle, stubbed: render() records the props
  React: { createElement: (C, props) => ({ C, props }) },
  createRoot: () => ({ render(x) { lastProps = x.props; }, unmount() {} }),
  Excalidraw: function Excalidraw() {},
};
class ItemView { constructor(leaf) { this.leaf = leaf; this.containerEl = el(); this.contentEl = el(); } }
class WorkspaceLeaf { async setViewState(vs) { WorkspaceLeaf.seen.push(vs); } }
WorkspaceLeaf.seen = [];
const BASE_SVS = WorkspaceLeaf.prototype.setViewState;
const files = new Map(), fm = new Map();
const tfile = p => { if (!files.has(p)) files.set(p, { path: p }); return files.get(p); };
const handlers = {};
const viewRegistry = {
  viewByType: {}, typeByExtension: {},
  registerView(t, f) { this.viewByType[t] = f; },
  unregisterView(t) { delete this.viewByType[t]; },
  isExtensionRegistered(e) { return e in this.typeByExtension; },
  registerExtensions(es, t) { for (const e of es) this.typeByExtension[e] = t; },
  unregisterExtensions(es) { for (const e of es) delete this.typeByExtension[e]; },
  getTypeByExtension(e) { return this.typeByExtension[e]; },
  on(ev, f) { (handlers[ev] = handlers[ev] || []).push(f); },
};
const app = {
  viewRegistry,
  vault: { getAbstractFileByPath: p => files.get(p) || null },
  metadataCache: { getFileCache: f => (fm.has(f.path) ? { frontmatter: fm.get(f.path) } : {}) },
};
const disk = new Map(), writes = [];
let failWrites = false;
const deps = {
  X: { ItemView, WorkspaceLeaf }, app,
  read: async p => { if (!disk.has(p)) throw new Error("ENOENT " + p); return disk.get(p); },
  write: async (p, kind, text) => { if (failWrites) throw new Error("EIO: disk full"); writes.push({ p, kind, text }); disk.set(p, text); },
  fileOf: p => files.get(p) || null,
  theme: () => "light", lang: () => "en", net: { get: () => false },
  pref: { v: false, get() { return this.v; }, set(x) { this.v = x; } },
  config: {},
  listImages: async () => imgIndex.slice(), notify: m => notes.push(m),
};
let imgIndex = [];                                   // the backend image index (list_images)
const notes = [];

await import(pathToFileURL(path.join(root, "ui/plugins/excalidraw.js")).href);
const EX = window.__osExcalFactory(deps);
const VIEW = EX.VIEW;

let n = 0, bad = 0;
async function t(name, fn) {
  try { await fn(); n++; console.log("ok   " + name); }
  catch (e) { n++; bad++; console.log("FAIL " + name + ": " + (e && e.stack || e)); }
}
const is = (a, b, m) => { if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error((m || "") + " got " + JSON.stringify(a) + " want " + JSON.stringify(b)); };
const ok = (c, m) => { if (!c) throw new Error(m || "assertion failed"); };

/* the editor API over a mutable element list (what upstream would hold) */
function attach() {
  const p = lastProps, st = { els: p.initialData.elements.map(e => Object.assign({}, e)), files: {} };
  const api = {
    getSceneElements: () => st.els.filter(e => !e.isDeleted),
    getSceneElementsIncludingDeleted: () => st.els,
    getAppState: () => ({ theme: lastProps.theme, viewBackgroundColor: "#ffffff" }),   // theme prop is controlled
    getFiles: () => st.files,
    addFiles(list) { for (const f of list) st.files[f.id] = f; change(); },
  };
  p.excalidrawAPI(api);
  const change = () => p.onChange(st.els, api.getAppState(), st.files);
  change();                                           // upstream's first onChange after the scene loads
  return { st, api, change };
}
const rect = id => ({ id, type: "rectangle", x: 1, y: 2, width: 30, height: 20, angle: 0, strokeColor: "#1e1e1e", backgroundColor: "transparent",
  fillStyle: "solid", strokeWidth: 2, strokeStyle: "solid", roughness: 1, opacity: 100, groupIds: [], frameId: null, roundness: null,
  seed: 7, version: 1, versionNonce: 1, isDeleted: false, boundElements: null, updated: 1, link: null, locked: false });
async function openView(p) {
  const v = new EX.ExcalidrawView({ updateHeader() {} });
  await v.setState({ file: p });
  return v;
}

await t("off by default: nothing registered, setViewState untouched", () => {
  ok(!EX.plugin.enabled, "enabled");
  ok(!(VIEW in viewRegistry.viewByType), "view registered while off");
  ok(WorkspaceLeaf.prototype.setViewState === BASE_SVS, "setViewState wrapped while off");
});

await t("enable: view + .excalidraw registered; drawing notes route to the core view, other notes do not", async () => {
  await EX.plugin.load(); await EX.plugin.enable();
  ok(EX.isRegistered(), "not registered");
  is(viewRegistry.getTypeByExtension("excalidraw"), VIEW);
  ok(WorkspaceLeaf.prototype.setViewState !== BASE_SVS, "not wrapped");
  tfile("Home.md"); tfile("Board.md"); fm.set("Board.md", { "excalidraw-plugin": "parsed" });
  WorkspaceLeaf.seen.length = 0;
  const L = new WorkspaceLeaf();
  for (const f of ["Drawing.excalidraw.md", "Home.md", "Board.md", "x.canvas"]) await L.setViewState({ type: "markdown", state: { file: f } });
  await L.setViewState({ type: "pdf", state: { file: "Drawing.excalidraw.md" } });
  is(WorkspaceLeaf.seen.map(v => v.type), [VIEW, "markdown", VIEW, "markdown", "pdf"]);
});

await t("plain .excalidraw: loads, upstream's own version bumps never write, user edit autosaves once in the same format", async () => {
  disk.set("Plain.excalidraw", fx("Plain.excalidraw")); tfile("Plain.excalidraw"); writes.length = 0;
  const v = await openView("Plain.excalidraw");
  is(v.err, null, "err"); is(v.kind, "excalidraw");
  ok(v.file === files.get("Plain.excalidraw"), "file not the vault TFile");
  is(v.getDisplayText(), "Plain");
  const { st, change } = attach();
  st.els.forEach(e => { e.version = (e.version || 1) + 5; }); change();     // font load re-measure: no user input
  await sleep(600);
  is(writes.length, 0, "wrote without an edit"); is(v.dirty, false, "dirty without an edit");
  v.hostEl.fire("pointerdown");
  st.els.push(rect("new1")); change();
  ok(v.dirty, "not dirty after an edit");
  ok(/\|dirty=1\|/.test(v.census()), "census dirty=1: " + v.census());
  st.els[st.els.length - 1].version = 2; change();                          // still dragging: one debounced write
  await sleep(600);
  is(writes.length, 1, "writes"); is(v.dirty, false); is(v.saves, 1);
  const doc = JSON.parse(writes[0].text);
  is(doc.type, "excalidraw"); is(writes[0].kind, "excalidraw");
  is(doc.elements.map(e => e.id).slice(-1), ["new1"]);
  is(doc.elements.length, st.els.length);
  ok(/^\[exc:Plain\.excalidraw\|fmt=plain\|el=3\|img=0\|th=light\|dirty=0\|saves=1\|net=0\|err=0\|10,20,300,200\]$/.test(v.census()), "census " + v.census());
  change(); await sleep(500); is(writes.length, 1, "an onChange with the same ids+versions (pan, selection) wrote");
  await v.onClose();
});

await t("an edit closed inside the debounce window is written before the view goes", async () => {
  writes.length = 0;
  const v = await openView("Plain.excalidraw");
  const { st, change } = attach();
  v.hostEl.fire("keydown"); st.els.push(rect("new2")); change();
  await v.onClose();
  is(writes.length, 1, "not flushed on close");
  ok(JSON.parse(writes[0].text).elements.some(e => e.id === "new2"), "flushed scene lacks the edit");
});

await t(".excalidraw.md: untouched open writes nothing; an edit keeps prefix, Text Elements, Embedded Files, json block, closing %%", async () => {
  const src = fx("Drawing.excalidraw.md"); disk.set("Drawing.excalidraw.md", src); tfile("Drawing.excalidraw.md"); writes.length = 0;
  const v = await openView("Drawing.excalidraw.md");
  is(v.err, null, "err"); is(v.kind, "excalidraw.md"); is(v.getDisplayText(), "Drawing.excalidraw");
  ok(/\|fmt=json\|/.test(v.census()), "fmt " + v.census());
  const { st, change } = attach();
  await sleep(500); is(writes.length, 0, "untouched wrote");
  v.hostEl.fire("pointerdown"); st.els.push(rect("new3")); change();
  await sleep(600);
  is(writes.length, 1, "writes"); is(writes[0].kind, "excalidraw.md");
  const out = writes[0].text, pre = s => s.slice(0, s.indexOf("# Excalidraw Data"));
  is(pre(out), pre(src), "prefix");
  ok(out.includes("\n```json\n") && !out.includes("compressed-json"), "block kind");
  ok(out.endsWith("\n%%"), "closing %%");
  for (const l of src.split("\n").filter(l => /^\S+: \[\[.*\]\]$/.test(l))) ok(out.includes(l), "embedded line lost: " + l);
  const body = out.split("\n```json\n")[1].split("\n```")[0];
  const doc = JSON.parse(body);
  is(doc.elements.filter(e => !e.isDeleted).length, st.els.filter(e => !e.isDeleted).length);
  ok(doc.elements.some(e => e.id === "new3"), "new element missing");
  await v.onClose();
});

await t("compressed-json stays compressed-json", async () => {
  const src = fx("Compressed.excalidraw.md"); disk.set("Compressed.excalidraw.md", src); tfile("Compressed.excalidraw.md"); writes.length = 0;
  const v = await openView("Compressed.excalidraw.md");
  ok(/\|fmt=cz\|/.test(v.census()), "fmt " + v.census());
  const { st, change } = attach();
  v.hostEl.fire("pointerdown"); st.els.push(rect("new4")); change();
  await sleep(600);
  is(writes.length, 1);
  ok(writes[0].text.includes("\n```compressed-json\nN4KAk"), "not compressed-json");
  const codec = await EX.loadCodec();
  const blk = writes[0].text.split("```compressed-json\n")[1].split("\n```")[0].replace(/\s+/g, "");
  ok(codec.lzDecompressFromBase64(blk).startsWith('{\n\t"type": "excalidraw"'), "inner JSON layout (tab indent) not kept");
  ok(codec.parseDrawing(writes[0].text, "excalidraw.md").scene.elements.some(e => e.id === "new4"), "our reader lost the edit");
  await v.onClose();
});

await t("a failed write keeps dirty=1 and shows err=1; the next edit retries and clears it", async () => {
  writes.length = 0; failWrites = true;
  const v = await openView("Plain.excalidraw");
  const { st, change } = attach();
  v.hostEl.fire("pointerdown"); st.els.push(rect("new5")); change();
  await sleep(600);
  is(v.dirty, true, "dirty"); ok(/\|err=1\|/.test(v.census()), "err " + v.census());
  failWrites = false; st.els.push(rect("new6")); change();
  await sleep(600);
  is(writes.length, 1); is(v.dirty, false); is(v.err, null);
  await v.onClose();
});

await t("rename: the view follows its file and saves under the new path; a type change stops writes", async () => {
  writes.length = 0;
  const v = await openView("Plain.excalidraw");
  const { st, change } = attach();
  const f = files.get("Plain.excalidraw"); f.path = "sub/Renamed.excalidraw"; disk.set(f.path, disk.get("Plain.excalidraw"));
  v.onRename(f);
  is(v.path, "sub/Renamed.excalidraw"); is(v.getDisplayText(), "Renamed");
  v.hostEl.fire("pointerdown"); st.els.push(rect("new7")); change(); await sleep(600);
  is(writes.map(w => w.p), ["sub/Renamed.excalidraw"]);
  f.path = "sub/Renamed.json"; v.onRename(f);
  st.els.push(rect("new8")); change(); await sleep(600);
  is(writes.length, 1, "wrote after the file stopped being a drawing");
  await v.onClose();
});

await t("a parse failure shows an error and never writes", async () => {
  disk.set("Bad.excalidraw", "{not json"); writes.length = 0;
  const v = await openView("Bad.excalidraw");
  ok(v.err, "no error"); is(writes.length, 0);
  await v.onClose();
});

const PNG1 = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
const EMB_ID = "f0d07c0ffee0000000000000000000000000001a";

await t("embedded vault image: loads through the image index (img=1), display-only: no write when untouched, kept out of the saved JSON", async () => {
  const src = fx("Drawing.excalidraw.md"); disk.set("Drawing.excalidraw.md", src); writes.length = 0; notes.length = 0;
  imgIndex = ["img/dot.png", "other.png"];
  const v = await openView("Drawing.excalidraw.md");
  const { st, change } = attach();
  await v.imgP;
  ok(/\|img=1\|/.test(v.census()), "img " + v.census());
  is(st.files[EMB_ID] && st.files[EMB_ID].dataURL, "opensidian-img://localhost/img/dot.png");
  is(st.files[EMB_ID].mimeType, "image/png");
  is(notes.length, 0, "notice for a loaded image: " + notes.join("|"));
  await sleep(500); is(writes.length, 0, "an image load wrote"); is(v.dirty, false, "an image load made it dirty");
  v.hostEl.fire("pointerdown"); st.els.push(rect("new9")); change(); await sleep(600);
  is(writes.length, 1, "writes");
  const out = writes[0].text, doc = JSON.parse(out.split("\n```json\n")[1].split("\n```")[0]);
  ok(!(EMB_ID in (doc.files || {})), "vault image leaked into the JSON files");
  ok(out.includes("\n" + EMB_ID + ": [[img/dot.png]]\n"), "Embedded Files line lost");
  await v.onClose(); imgIndex = [];
});

await t("an embed pointing outside the vault loads nothing: img=0, err=0, one notice, no write", async () => {
  const src = fx("Drawing.excalidraw.md").replace("[[img/dot.png]]", "[[../outside.png]]");
  disk.set("Escape.excalidraw.md", src); tfile("Escape.excalidraw.md"); writes.length = 0; notes.length = 0;
  imgIndex = ["img/dot.png", "outside.png"];                 // even a same-named vault file is not a match for "../"
  const v = await openView("Escape.excalidraw.md");
  const { st } = attach();
  await v.imgP; await sleep(450);
  ok(/\|img=0\|.*\|err=0\|/.test(v.census()), "census " + v.census());
  is(Object.keys(st.files).length, 0, "files");
  is(notes.length, 1, "notices"); ok(/outside the vault/.test(notes[0]), "notice " + notes[0]);
  is(writes.length, 0, "wrote");
  await v.onClose(); imgIndex = [];
});

await t("inline images: only checked data: URLs are shown; a refused entry is still saved back unchanged", async () => {
  const d = JSON.parse(fx("Plain.excalidraw"));
  d.files = { good1: { id: "good1", mimeType: "image/png", dataURL: PNG1, created: 5 },
              bad1: { id: "bad1", mimeType: "image/png", dataURL: "javascript:alert(1)", created: 6 } };
  disk.set("Inline.excalidraw", JSON.stringify(d, null, 2)); tfile("Inline.excalidraw"); writes.length = 0;
  const v = await openView("Inline.excalidraw");
  is(Object.keys(lastProps.initialData.files), ["good1"], "shown files");
  ok(/\|img=1\|/.test(v.census()), "img " + v.census());
  const { st, change } = attach();
  v.hostEl.fire("pointerdown"); st.els.push(rect("new10")); change(); await sleep(600);
  is(writes.length, 1);
  const saved = JSON.parse(writes[0].text).files;
  is(Object.keys(saved).sort(), ["bad1", "good1"]);
  is(saved.bad1, d.files.bad1, "refused entry changed");
  await v.onClose();
});

await t("theme: follows the app live (body/data-theme observer), repaints via the theme prop, never writes", async () => {
  let dataTheme = "light", fire = null;
  document.documentElement = { getAttribute: k => (k === "data-theme" ? dataTheme : null) };
  document.defaultView = { MutationObserver: class { constructor(cb) { fire = cb; } observe() {} disconnect() { fire = null; } } };
  writes.length = 0;
  const v = await openView("Plain.excalidraw");
  attach();
  ok(typeof fire === "function", "no theme observer");
  is(lastProps.theme, "light");
  dataTheme = "dark"; fire();
  is(lastProps.theme, "dark", "prop"); ok(/\|th=dark\|/.test(v.census()), "census " + v.census());
  dataTheme = "light"; fire();
  ok(/\|th=light\|/.test(v.census()), "census back " + v.census());
  await sleep(500); is(writes.length, 0, "a theme switch wrote");
  await v.onClose();
  is(fire, null, "observer not disconnected on close");
  delete document.documentElement; delete document.defaultView;
});

await t("i18n: error strings get the { $error } argument the locales use", async () => {
  window.I18N = { t: (id, a) => (id === "excal-err-save" ? "SAVE<" + (a && a.error) + ">" : id) };
  writes.length = 0; failWrites = true;
  const v = await openView("Plain.excalidraw");
  const { st, change } = attach();
  v.hostEl.fire("pointerdown"); st.els.push(rect("new11")); change(); await sleep(600);
  is(v.err, "SAVE<EIO: disk full>");
  failWrites = false; delete window.I18N;
  await v.onClose();
});

await t("disable: unregistered, setViewState restored, drawing notes open as notes again", async () => {
  await EX.plugin.disable();
  ok(!EX.isRegistered(), "still registered");
  ok(WorkspaceLeaf.prototype.setViewState === BASE_SVS, "not restored");
  WorkspaceLeaf.seen.length = 0;
  await new WorkspaceLeaf().setViewState({ type: "markdown", state: { file: "Drawing.excalidraw.md" } });
  is(WorkspaceLeaf.seen.map(v => v.type), ["markdown"]);
});

await t("new file text is an empty upstream scene", async () => {
  const d = JSON.parse(await EX.newFileText());
  is([d.type, d.elements.length], ["excalidraw", 0]);
});

console.log(bad ? "VIEW-TESTS FAIL " + bad + "/" + n : "VIEW-TESTS PASS n=" + n);
process.exit(bad ? 1 : 0);
