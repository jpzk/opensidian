// SPDX-License-Identifier: GPL-3.0-or-later
// Unit tests of the core Excalidraw plugin's appState filter (persistAppState in ui/plugins/excalidraw.js) against
// the REAL vendored editor bundle (ui/vendor/excalidraw/excalidraw.js, upstream 0.18.1), evaluated in a node:vm
// context with inert DOM stand-ins (no network: fetch throws, nothing is rendered):
//   node src-tauri/tests/js/excal_bundle.test.mjs [repo-root]   (no npm deps; cargo ignores this dir)
// Proves: upstream's own export filter is what a save writes (no isLoading / collaborators / runtime keys), and a
// file carrying runtime appState (written by an earlier build) restores with its elements and isLoading=false
// once filtered (unfiltered, upstream's restore keeps isLoading:true from the file). Prints "BUNDLE-TESTS PASS n=".
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = path.resolve(process.argv[2] || path.join(path.dirname(fileURLToPath(import.meta.url)), "../../.."));
let n = 0, bad = 0;
const t = (name, fn) => { n++; try { fn(); console.log("ok   " + name); } catch (e) { bad++; console.log("FAIL " + name + ": " + short(e)); } };
const is = (a, b, m) => { if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error((m || "") + " got " + JSON.stringify(a) + " want " + JSON.stringify(b)); };
const ok = (c, m) => { if (!c) throw new Error(m || "assertion failed"); };

/* inert stand-in for any DOM object the bundle probes while it initialises: every property is another stand-in,
   calls / new return one, it is not thenable, and it converts to "" */
function U() {
  return new Proxy(function () {}, {
    get(_t, k) {
      if (k === Symbol.toPrimitive) return () => "";
      if (k === "then") return undefined;
      if (k === Symbol.iterator) return function* () {};
      if (k === "length") return 0;
      if (k === "prototype") return {};
      return U();
    },
    apply: () => U(), construct: () => U(), has: () => true, set: () => true,
  });
}
/* a stand-in with some real fields (document.baseURI, ...): the bundle builds asset URLs from them at load */
function W(fields) {
  return new Proxy(fields, { get: (o, k) => (k in o ? o[k] : U()), has: () => true, set: (o, k, v) => { o[k] = v; return true; } });
}
/* a vm error stack quotes the minified source line: keep messages short */
const short = e => String(e && e.stack || e).split("\n").map(l => (l.length > 300 ? l.slice(0, 300) + "..." : l)).slice(0, 12).join("\n");
const store = new Map();
const storage = { getItem: k => (store.has(k) ? store.get(k) : null), setItem: (k, v) => store.set(k, String(v)), removeItem: k => store.delete(k), clear: () => store.clear(), key: () => null, length: 0 };
const base = {};
for (const k of Object.getOwnPropertyNames(globalThis)) { try { base[k] = globalThis[k]; } catch (_) {} }
Object.assign(base, {
  document: W({ baseURI: "http://localhost/ui/index.html", URL: "http://localhost/ui/index.html", readyState: "complete",
    fonts: W({ status: "loaded", ready: Promise.resolve(), add() {}, check: () => true, load: async () => [] }) }),
navigator: { userAgent: "Mozilla/5.0 (X11; Linux x86_64) node-unit", platform: "Linux x86_64", language: "en", languages: ["en"], maxTouchPoints: 0, clipboard: U() },
  location: new URL("http://localhost/ui/index.html"), localStorage: storage, sessionStorage: storage,
  matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} }),
  devicePixelRatio: 1, addEventListener() {}, removeEventListener() {}, dispatchEvent() { return true; },
  requestAnimationFrame: f => setTimeout(f, 0), cancelAnimationFrame: id => clearTimeout(id),
  getComputedStyle: () => U(), fetch: async () => { throw new Error("no network in unit tests"); },
  EXCALIDRAW_ASSET_PATH: "http://localhost/ui/vendor/excalidraw/",
});
delete base.require; delete base.process;              // the browser build must not see node
const sandbox = new Proxy(base, {
  has: () => true,                                     // every free identifier resolves (no ReferenceError)
  get: (b, k) => (k in b ? b[k] : (typeof k === "string" && /^[A-Z]/.test(k) ? U() : undefined)),
  set: (b, k, v) => { b[k] = v; return true; },
});
base.window = base.self = base.globalThis = sandbox;
let Ex = null, loadErr = null;
try {
  vm.runInContext(fs.readFileSync(path.join(root, "ui/vendor/excalidraw/excalidraw.js"), "utf8"), vm.createContext(sandbox), { filename: "excalidraw.js" });
  Ex = base.OpensidianExcalidraw;
} catch (e) { loadErr = e; }

globalThis.window = globalThis;                        // the plugin file only registers its factory at import
await import(pathToFileURL(path.join(root, "ui/plugins/excalidraw.js")).href);
const persist = window.__osExcalFactory && window.__osExcalFactory.persistAppState;

t("the real vendored bundle evaluates and exposes upstream's serializeAsJSON / restore / restoreAppState", () => {
  ok(!loadErr, "bundle threw: " + short(loadErr));
  for (const f of ["serializeAsJSON", "restore", "restoreAppState"]) ok(Ex && typeof Ex[f] === "function", "missing " + f);
  ok(typeof persist === "function", "plugin persistAppState not exposed");
});
if (loadErr || !Ex) { console.log("BUNDLE-TESTS FAIL " + bad + "/" + n); process.exit(1); }

const EXPORT_KEYS = ["gridModeEnabled", "gridSize", "gridStep", "viewBackgroundColor"];
const rect = id => ({ id, type: "rectangle", x: 1, y: 2, width: 30, height: 20, angle: 0, strokeColor: "#1e1e1e", backgroundColor: "transparent",
  fillStyle: "solid", strokeWidth: 2, strokeStyle: "solid", roughness: 1, opacity: 100, groupIds: [], frameId: null, roundness: null,
  seed: 7, version: 1, versionNonce: 1, isDeleted: false, boundElements: null, updated: 1, link: null, locked: false, index: null });
const RUNTIME = { isLoading: true, collaborators: {}, width: 800, height: 600, offsetLeft: 3, offsetTop: 4,
  selectedElementIds: { la: true }, openDialog: null, editingTextElement: null, scrollX: 5, viewBackgroundColor: "#abcdef", gridSize: null };

t("upstream's export set is exactly the 4 keys the view test's stub keeps (gridModeEnabled, gridSize, gridStep, viewBackgroundColor)", () => {
  const full = Ex.restoreAppState({}, null);
  ok(Object.keys(full).length > 40, "default appState too small: " + Object.keys(full).length);
  is(Object.keys(persist(Ex, full)).sort(), EXPORT_KEYS);
});

t("save: the live editor's full appState (isLoading, collaborators Map, size, selection) -> only persistent keys", () => {
  const live = Ex.restoreAppState(Object.assign({}, RUNTIME, { isLoading: false, collaborators: new Map() }), null);
  ok("isLoading" in live && live.collaborators instanceof Map, "live appState lacks the runtime keys");
  const out = JSON.parse(JSON.stringify(persist(Ex, live)));
  is(Object.keys(out).filter(k => !EXPORT_KEYS.includes(k)), [], "non-persistent keys: " + JSON.stringify(out));
  // upstream restoreAppState normalizes gridSize (null -> its default number); the save must carry the live value
  is([out.viewBackgroundColor, out.gridSize], ["#abcdef", live.gridSize]);
  ok(typeof live.gridSize === "number", "live gridSize not normalized: " + live.gridSize);
});

t("mechanism: upstream restore keeps a FILE's runtime keys (isLoading:true, plain-object collaborators) when not filtered", () => {
  const raw = Ex.restore({ elements: [rect("la"), rect("lb")], appState: RUNTIME, files: {} }, null, null);
  is(raw.appState.isLoading, true, "unfiltered isLoading");
  ok(!(raw.appState.collaborators instanceof Map), "unfiltered collaborators became a Map");
});

t("legacy file through the plugin's filter: upstream restore gives both elements, isLoading=false, collaborators a Map, background kept", () => {
  const init = Object.assign(persist(Ex, RUNTIME), { theme: "light" });
  is(Object.keys(init).filter(k => k !== "theme" && !EXPORT_KEYS.includes(k)), [], "runtime keys reach the editor");
  const r = Ex.restore({ elements: [rect("la"), rect("lb")], appState: init, files: {} }, null, null);
  is(r.elements.filter(e => !e.isDeleted).map(e => e.id), ["la", "lb"]);
  is([r.appState.isLoading, r.appState.collaborators instanceof Map, r.appState.viewBackgroundColor], [false, true, "#abcdef"]);
});

t("odd file appState (missing, array, null) filters to {}", () => {
  for (const x of [undefined, null, [], "x"]) is(persist(Ex, x), {}, JSON.stringify(x));
});

console.log(bad ? "BUNDLE-TESTS FAIL " + bad + "/" + n : "BUNDLE-TESTS PASS n=" + n);
process.exit(bad ? 1 : 0);
