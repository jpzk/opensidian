// SPDX-License-Identifier: GPL-3.0-or-later
//! goal bases-p2: unit tests for the Bases core plugin UI — ui/plugins/bases-table.js (the virtual table) and
//! ui/plugins/bases.js (view, core plugin, live updates) — loaded as the page loads them (classic scripts, one
//! shared global) into JavaScriptCore with a small DOM stub, fake timers (pumped from Rust; JSC drains the
//! microtask queue at the end of every evaluate) and a fake bases_* backend. No new crate, no JS runtime.
//! Covers: <= 45 DOM rows at every scroll position of a 5000-row view, recycled row nodes, windowed fetches
//! (BASES-SEM-21, SPEC §4.6); cell models (checkbox on/off/missing UI-23, chips, link click UI-45, D-1 image
//! placeholders: no <img> for a blocked source); columnSize widths (FMT-67); stock class names (UI-16);
//! empty view (UI-48); toolbar order (UI-7); plugin OFF by default + register/unregister; live re-query keeps
//! the scroll; D-5 reapply into the same handle; removed base closes; renamed base follows; missing view ->
//! first view + notice (UI-58); parse banner with line/column. The live proof is the harness bases-* phases.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn read(rel: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

const STUB: &str = r###"
var window = globalThis;
var __log = [];
var console = { log: function () { __log.push([].slice.call(arguments).join(" ")); }, error: function () { __log.push("E " + [].slice.call(arguments).join(" ")); } };
var __t = [];
function setTimeout(f) { __t.push(f); return __t.length; }
function clearTimeout() {}
function requestAnimationFrame(f) { return setTimeout(f); }
function cancelAnimationFrame() {}
function __pump() { var q = __t; __t = []; for (var i = 0; i < q.length; i++) { try { q[i](); } catch (e) { __log.push("TIMER " + e); } } return __t.length; }
function performance_now() { return 0; }
class El {
  constructor(tag) {
    this.tagName = String(tag).toUpperCase(); this.children = []; this.parentNode = null; this.h = {};
    this.dataset = {}; this.hidden = false; this._text = ""; this._cls = new Set(); this.attrs = {};
    const st = {}; st.setProperty = (k, v) => { st[k] = v; }; st.getPropertyValue = k => st[k] || ""; this.style = st;
    this.scrollTop = 0; this.clientHeight = 0; this.offsetTop = 0;
    const self = this;
    this.classList = {
      add: (...c) => c.forEach(x => self._cls.add(x)), remove: (...c) => c.forEach(x => self._cls.delete(x)),
      contains: c => self._cls.has(c), toggle: (c, on) => { if (on === undefined ? !self._cls.has(c) : on) self._cls.add(c); else self._cls.delete(c); },
    };
  }
  get className() { return [...this._cls].join(" "); }
  set className(v) { this._cls = new Set(String(v).split(/\s+/).filter(Boolean)); }
  set textContent(v) { for (const c of this.children) c.parentNode = null; this.children = []; this._text = String(v); }
  get textContent() { return this._text + this.children.map(c => c.textContent).join(""); }
  set innerHTML(v) { this.children = []; this._text = ""; this._html = v; }
  appendChild(c) { if (c.parentNode) c.parentNode.removeChild(c); c.parentNode = this; this.children.push(c); return c; }
  append(...cs) { for (const c of cs) this.appendChild(c); }
  removeChild(c) { const i = this.children.indexOf(c); if (i >= 0) this.children.splice(i, 1); c.parentNode = null; return c; }
  remove() { if (this.parentNode) this.parentNode.removeChild(this); }
  setAttribute(k, v) { this.attrs[k] = String(v); }
  getAttribute(k) { return k in this.attrs ? this.attrs[k] : null; }
  addEventListener(t, f) { (this.h[t] = this.h[t] || []).push(f); }
  fire(t, ev) { for (const f of this.h[t] || []) f(Object.assign({ type: t, preventDefault() {}, stopPropagation() {} }, ev || {})); }
  all(pred, out = []) { for (const c of this.children) { if (pred(c)) out.push(c); c.all(pred, out); } return out; }
  byClass(c) { return this.all(e => e._cls.has(c)); }
  querySelector(sel) { return this.byClass(sel.replace(/^\./, ""))[0] || null; }
}
var document = { createElement: t => t === "canvas" ? { getContext: () => ({ font: "", measureText: s => ({ width: String(s).length * 7 }) }) } : new El(t), body: new El("body") };
function getComputedStyle() { return { getPropertyValue: k => k === "--bases-table-row-height" ? "30px" : "", fontSize: "15px", fontFamily: "sans-serif" }; }
"###;

const TESTS: &str = r###"
var T = window.__osBasesTable, F = window.__osBasesFactory;
var __n = 0, __fails = [], __done = false;
const sleep = () => new Promise(r => setTimeout(r));
const settle = async () => { for (let i = 0; i < 6; i++) await sleep(); };
async function test(name, f) {
  try { await f(); __n++; } catch (e) { __fails.push(name + ": " + (e && e.message || e)); }
}
function eq(a, b, m) { if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error((m || "") + " got " + JSON.stringify(a) + " want " + JSON.stringify(b)); }
function ok(c, m) { if (!c) throw new Error(m || "assertion failed"); }

function backend(total, opt) {
  opt = opt || {};
  const line = i => ({ k: "row", path: (i % 10 === 9 ? "f" + i + ".png" : "n" + i + ".md"), cells: [
    { t: "link", v: "n" + i, path: "n" + i + ".md" }, { t: "text", v: String(i) }, { t: "check", v: "", on: i % 3 === 0 ? true : i % 3 === 1 ? false : null }] });
  const q = (from, to) => {
    const f = Math.min(from, total), t = Math.min(Math.max(to, f), total, f + 1000);
    const lines = []; for (let i = f; i < t; i++) lines.push(line(i));
    return { count: total, countText: total + " results", headers: ["file name", "n", "done"], columns: ["file.name", "note.n", "note.done"],
      formula: [false, false, false], widths: opt.widths || [null, null, null], total, from: f, lines, footer: null, view: "All", viewIx: 0, missing: null, error: null };
  };
  return { q };
}

class ItemView { constructor(leaf) { this.leaf = leaf; this.containerEl = new El("div"); this.contentEl = new El("div"); } }
const viewRegistry = {
  viewByType: {}, typeByExtension: {},
  registerView(t, f) { this.viewByType[t] = f; }, unregisterView(t) { delete this.viewByType[t]; },
  isExtensionRegistered(e) { return e in this.typeByExtension; }, registerExtensions(es, t) { for (const e of es) this.typeByExtension[e] = t; },
  unregisterExtensions(es) { for (const e of es) delete this.typeByExtension[e]; }, getTypeByExtension(e) { return this.typeByExtension[e]; },
};
function mkBases(be, files) {
  const log = [];
  let defView = "All";
  const inv = async (cmd, a) => {
    log.push([cmd, a]);
    if (cmd === "bases_open") {
      if (files[a.path] === "bad") return { path: a.path, views: [], notices: [], error: { banner: "Unable to parse your base file: x", line: 1, col: 7 }, handle: a.handle || 7 };
      return { path: a.path, views: [{ name: defView, type: "table" }], notices: [], error: null, handle: a.handle || 7, defGen: 0 };
    }
    if (cmd === "bases_query") { const q = be.q(a.from, a.to); if (a.view && a.view !== defView) q.missing = a.view; q.view = defView; return q; }
    if (cmd === "bases_close") return null;
    if (cmd === "bases_net_get") return { granted: false, allowed: false, remoteMedia: true };
    throw new Error("unexpected " + cmd);
  };
  const B = F({ X: { ItemView }, app: { viewRegistry }, inv, table: T });
  return { B, log, setView: v => { defView = v; } };
}
const ch = files => ({ added: [], removed: [], modified: [], renamed: [], files: Object.assign({ added: [], removed: [], modified: [], renamed: [] }, files) });

(async () => {
await test("virtual table: <= 45 DOM rows at every scroll position of 5000 rows, recycled nodes, windowed fetches", async () => {
  const be = backend(5000);
  const host = new El("div");
  const fetches = [];
  const t = T.create(host, { fetch: async (a, b) => { fetches.push([a, b]); return be.q(a, b); } });
  const view = host.children[0];
  ok(view.classList.contains("bases-view"), "scroll container class");
  view.clientHeight = 680; view.children[1].offsetTop = 30;
  t.set(be.q(0, 120));
  await settle();
  const tbody = view.byClass("bases-tbody")[0];
  eq(tbody.style.height, 5000 * 30 + "px", "spacer = count x row height");
  const nodes = new Set(tbody.children);
  let maxDom = 0;
  for (const top of [0, 300, 4000, 75000, 149000, 20000, 0, 99990]) {
    view.scrollTop = top; view.fire("scroll");
    await settle();
    const st = t.stats();
    maxDom = Math.max(maxDom, st.dom);
    ok(st.dom <= 45, "DOM rows " + st.dom + " at " + top);
    const shown = tbody.children.filter(r => !r.hidden && r.dataset.path);
    const first = Math.max(0, Math.floor((top - 30) / 30));
    ok(shown.some(r => +r.dataset.ix === first + 2), "the row on screen is painted at " + top);
    for (const c of tbody.children) nodes.add(c);
  }
  ok(nodes.size <= 45 + 16, "row nodes recycled, not recreated (" + nodes.size + ")");
  ok(fetches.every(([a, b]) => b - a <= 140), "every fetch is a window: " + JSON.stringify(fetches));
  ok(fetches.length <= 12, "few fetches: " + fetches.length);
  ok(maxDom >= 20, "fills the viewport: " + maxDom);
});

await test("cells: stock classes, checkbox on/off/missing, muted non-md row, link click, chips", async () => {
  const be = backend(30);
  const host = new El("div");
  const opened = [];
  const t = T.create(host, { fetch: async (a, b) => be.q(a, b), onLink: (p, ev) => opened.push([p, !!ev.ctrlKey]) });
  host.children[0].clientHeight = 600;
  t.set(be.q(0, 30));
  await settle();
  const v = host.children[0];
  eq(v.byClass("bases-thead").length, 1);
  eq(v.byClass("bases-table-header-name").map(e => e.textContent), ["file name", "n", "done"]);
  ok(v.byClass("bases-td")[0].classList.contains("mod-implicit"), "file.name header is mod-implicit");
  const rows = v.byClass("bases-tbody")[0].children.filter(r => !r.hidden).sort((a, b) => a.dataset.ix - b.dataset.ix);
  ok(rows.length >= 20, "rows " + rows.length);
  const boxes = rows.slice(0, 3).map(r => r.all(e => e.tagName === "INPUT")[0]);
  eq(boxes.map(b => b.dataset.state), ["on", "off", "mixed"]);
  ok(boxes[2].indeterminate === true && boxes.every(b => b.disabled), "missing = indeterminate, read-only");
  ok(rows[9].classList.contains("mod-muted") && !rows[8].classList.contains("mod-muted"), "non-md row muted");
  ok(rows.every(r => r.byClass("bases-table-cell").length === 3), "bases-td > bases-table-cell");
  const a = rows[4].all(e => e.tagName === "A")[0];
  a.fire("click", { ctrlKey: true });
  eq(opened, [["n4.md", true]]);
  const cell = new El("div");
  T.paintCell(cell, { t: "chips", v: "a, b", chips: ["a", "b"] }, { tx: (i, e) => e });
  eq(cell.byClass("multi-select-pill").map(e => e.textContent), ["a", "b"]);
});

await test("D-1: a blocked image cell is a placeholder without any <img>; vault / allowed sources load", async () => {
  const o = { tx: (i, e) => e, imgSrc: p => "opensidian-img://localhost/" + p };
  for (const why of ["remote", "scheme", "outside"]) {
    const c = new El("div");
    T.paintCell(c, { t: "img", v: "x", blocked: why }, o);
    eq(c.all(e => e.tagName === "IMG").length, 0, why);
    eq(c.byClass("bases-image-blocked")[0].dataset.blocked, why);
  }
  const c = new El("div");
  T.paintCell(c, { t: "img", v: "x", path: "a/b.png" }, o);
  eq(c.all(e => e.tagName === "IMG")[0].src, "opensidian-img://localhost/a/b.png");
  const r = new El("div");
  T.paintCell(r, { t: "img", v: "x", src: "https://example.invalid/i.png" }, o);
  eq(r.all(e => e.tagName === "IMG")[0].referrerPolicy, "no-referrer");
});

await test("columnSize widths (FMT-67) win; the last unsized column fills; empty view = header only (UI-48)", async () => {
  const be = backend(0, { widths: [null, 140, null] });
  const host = new El("div");
  const t = T.create(host, { fetch: async (a, b) => be.q(a, b) });
  t.set(be.q(0, 30));
  await settle();
  const g = host.children[0].style["--bases-grid"];
  ok(/^\d+px 140px minmax\(\d+px, 1fr\)$/.test(g), "grid " + g);
  eq(host.children[0].byClass("bases-tbody")[0].children.filter(r => !r.hidden).length, 0, "empty tbody");
  eq(host.children[0].byClass("bases-table-header-name").length, 3, "header row stays");
});

await test("core plugin: OFF by default; enable registers view 'bases' + .base; disable unregisters", async () => {
  const { B } = mkBases(backend(3), {});
  await B.plugin.load();
  eq(B.plugin.enabled, false);
  ok(!("bases" in viewRegistry.viewByType) && !viewRegistry.isExtensionRegistered("base"), "nothing registered while off");
  await B.plugin.enable();
  eq(viewRegistry.getTypeByExtension("base"), "bases");
  ok(B.isRegistered(), "registered");
  await B.plugin.disable();
  ok(!("bases" in viewRegistry.viewByType) && !viewRegistry.isExtensionRegistered("base"), "unregistered");
});

await test("view: open, live re-query keeps scroll, D-5 reapply same handle, missing view notice, rename follows, delete closes", async () => {
  const be = backend(300);
  const { B, log, setView } = mkBases(be, {});
  let detached = 0;
  const v = B.plugin.views.bases({ detach: async () => { detached++; }, updateHeader() {} });
  v.tableHost.clientHeight = 600;
  await v.setState({ file: "Lib/b.base" });
  await settle();
  eq(v.getDisplayText(), "b");
  eq(v.q.count, 300);
  ok(v.toolbar.byClass("bases-toolbar-result-count")[0].textContent.indexOf("300 results") >= 0, "count in toolbar");
  eq(v.toolbar.children.map(c => c.className.split(" ")[1] || c.className), ["bases-toolbar-views-menu", "bases-toolbar-results-menu", "bases-toolbar-spacer", "bases-toolbar-sort-menu", "bases-toolbar-group-menu", "bases-toolbar-filter-menu", "bases-toolbar-properties-menu", "bases-toolbar-search", "bases-toolbar-new-item-menu"], "toolbar order (UI-7)");
  ok(/\[bases:Lib\/b\.base,All,300,\d+,\d+,/.test(v.census()), v.census());
  v.table.el.scrollTop = 900;
  log.length = 0;
  await B.vaultChanged(Object.assign(ch({}), { added: ["x"] }));
  const qs = log.filter(l => l[0] === "bases_query");
  ok(qs.length >= 1 && qs[0][1].fresh === true && qs[0][1].handle === 7, "fresh re-query " + JSON.stringify(qs));
  eq(v.table.el.scrollTop, 900, "scroll kept");
  log.length = 0;
  await B.vaultChanged(ch({ modified: ["Lib/b.base"] }));
  eq(log[0], ["bases_open", { path: "Lib/b.base", handle: 7 }]);
  eq(v.reapplied, 1);
  setView("Other");
  await B.vaultChanged(ch({ modified: ["Lib/b.base"] }));
  ok(!v.noticeEl.hidden && /All/.test(v.noticeEl.textContent) && /Other/.test(v.noticeEl.textContent), "notice: " + v.noticeEl.textContent);
  eq(v.viewName, "Other");
  await B.vaultChanged(ch({ renamed: [["Lib/b.base", "Lib/c.base"]] }));
  eq(v.path, "Lib/c.base");
  await B.vaultChanged(ch({ removed: ["Lib/c.base"] }));
  eq(detached, 1);
  await v.onClose();
  ok(log.some(l => l[0] === "bases_close" && l[1].handle === 7), "handle closed");
  eq(B.views.size, 0);
});

await test("invalid YAML -> parse banner with line/column, no table", async () => {
  const { B } = mkBases(backend(3), { "bad.base": "bad" });
  const v = B.plugin.views.bases({ updateHeader() {} });
  await v.setState({ file: "bad.base" });
  ok(!v.errEl.hidden && /Unable to parse/.test(v.errEl.textContent) && /line 1, column 7/.test(v.errEl.textContent), v.errEl.textContent);
  ok(v.tableHost.hidden, "table hidden");
  await v.onClose();
});
__done = true;
})().catch(e => { __fails.push("harness: " + e); __done = true; });
"###;

#[test]
fn bases_ui_table_view_and_live_updates() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(STUB);
    if let Some(e) = ctx.exception() { panic!("stub: {}", e.to_str()); }
    for f in ["ui/plugins/bases-table.js", "ui/plugins/bases.js"] {
        ctx.evaluate(&read(f));
        if let Some(e) = ctx.exception() { panic!("{f} did not load: {}", e.to_str()); }
    }
    assert_eq!(ctx.evaluate("typeof window.__osBasesFactory + typeof window.__osBasesTable.create").unwrap().to_str().as_str(), "functionfunction");
    ctx.evaluate(TESTS);
    if let Some(e) = ctx.exception() { panic!("tests: {}", e.to_str()); }
    for _ in 0..5000 {
        if ctx.evaluate("__done").unwrap().to_str().as_str() == "true" { break; }
        ctx.evaluate("__pump()");
    }
    let out = ctx.evaluate("JSON.stringify({ done: __done, n: __n, fails: __fails, log: __log.slice(-20) })").unwrap().to_str().to_string();
    eprintln!("{out}");
    assert!(out.contains("\"done\":true") && out.contains("\"fails\":[]") && out.contains("\"n\":7"), "{out}");
}
