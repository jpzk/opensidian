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
//! first view + notice (UI-58); parse banner with line/column; #695 late removed event. The live proof is the harness bases-* phases.
#![cfg(target_os = "linux")]

#[path = "support/i18n_en.rs"]
mod i18n_en;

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
  get attributes() { return Object.keys(this.attrs).map(name => ({ name, value: this.attrs[name] })); }
  getBoundingClientRect() { return { x: 0, y: 0, top: 0, left: 0, right: 0, bottom: 0, width: 0, height: 0 }; }
  /* tag, .class, .class[data-x="v"], *, comma lists: enough for the [bsx:] census probe */
  querySelectorAll(sel) {
    const one = s => { s = s.trim(); if (s === "*") return () => true;
      const m = s.match(/^([a-z]*)(?:\.([\w-]+))?(?:\[data-([\w-]+)="([^"]*)"\])?$/i); if (!m) throw new Error("stub selector " + s);
      return e => (!m[1] || e.tagName === m[1].toUpperCase()) && (!m[2] || e._cls.has(m[2])) && (!m[3] || e.dataset[m[3]] === m[4]); };
    const ps = sel.split(",").map(one);
    return this.all(e => ps.some(p => p(e)));
  }
}
var document = { createElement: t => t === "canvas" ? { getContext: () => ({ font: "", measureText: s => ({ width: String(s).length * 7 }) }) } : new El(t), body: new El("body") };
/* goal bases-p3: what the toolbar menus touch (popover on document.body, Escape / outside click on document) */
El.prototype.contains = function (n) { for (let x = n; x; x = x.parentNode) if (x === this) return true; return false; };
El.prototype.closest = function (sel) {
  const ps = sel.trim().split(/\s+/).map(s => s.replace(/^\./, "")), last = ps.pop();
  for (let x = this; x; x = x.parentNode) if (x._cls && x._cls.has(last)) {
    if (!ps.length) return x;
    for (let y = x.parentNode; y; y = y.parentNode) if (y._cls && y._cls.has(ps[0])) return x;
  }
  return null;
};
El.prototype.focus = function () {}; El.prototype.select = function () {}; El.prototype.value = "";   // inputs start empty, as in the DOM
El.prototype.after = function (n) { const p = this.parentNode; if (!p) return; if (n.parentNode) n.parentNode.removeChild(n); n.parentNode = p; p.children.splice(p.children.indexOf(this) + 1, 0, n); };
El.prototype.insertBefore = function (n, ref) { if (n.parentNode) n.parentNode.removeChild(n); n.parentNode = this; const i = ref ? this.children.indexOf(ref) : -1; if (i < 0) this.children.push(n); else this.children.splice(i, 0, n); return n; };
document.h = {};
document.addEventListener = (t, f) => { (document.h[t] = document.h[t] || []).push(f); };
document.removeEventListener = (t, f) => { const a = document.h[t] || []; const i = a.indexOf(f); if (i >= 0) a.splice(i, 1); };
document.fire = (t, ev) => { for (const f of (document.h[t] || []).slice()) f(Object.assign({ type: t, preventDefault() {}, stopPropagation() {} }, ev || {})); };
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
function mkBases(be, files, withQ, extra) {   // withQ: bases_open answers the first window too (q); extra(cmd, a): P3 toolbar commands
  const log = [];
  let defView = "All";
  const inv = async (cmd, a) => {
    log.push([cmd, a]);
    if (cmd === "bases_open") {
      if (files[a.path] === "bad") return { path: a.path, views: [], notices: [], error: { banner: "Unable to parse your base file: x", line: 1, col: 7 }, handle: a.handle || 7 };
      const m = { path: a.path, views: [{ name: defView, type: "table" }], notices: [], error: null, handle: a.handle || 7, defGen: 0 };
      if (withQ && a.from != null) { m.q = be.q(a.from, a.to); m.q.view = defView; }
      return m;
    }
    if (cmd === "bases_query") { const q = be.q(a.from, a.to); if (a.view && a.view !== defView) q.missing = a.view; q.view = defView; return q; }
    if (cmd === "bases_close") return null;
    if (cmd === "bases_warm") return { gen: 1, built: true, ms: 5 };   // goal bases-p2b: idle table warm
    if (cmd === "bases_net_get") return { granted: false, allowed: false, remoteMedia: true };
    if (extra) { const r = extra(cmd, a); if (r !== undefined) return r; }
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

await test("UI-21 formula column: ƒ header icon, numbers right-aligned (mod-number), text not, empty for a non-md row; UI-47 grouped table: is-grouped + one full-row bases-group-heading per group", async () => {
  const lines = [
    { k: "group", text: "status = done" },
    { k: "row", path: "a.md", cells: [{ t: "link", v: "a", path: "a.md" }, { t: "text", v: "1,234.5" }] },
    { k: "row", path: "b.md", cells: [{ t: "link", v: "b", path: "b.md" }, { t: "text", v: "abc" }] },
    { k: "group", text: "status = todo" },
    { k: "row", path: "c.png", cells: [{ t: "link", v: "c", path: "c.png" }, { t: "text", v: "" }] },
  ];
  const q = () => ({ count: 3, countText: "3 results", headers: ["file name", "f"], columns: ["file.name", "formula.f"], formula: [false, true], widths: [null, null],
    total: lines.length, from: 0, lines, footer: null, view: "All", viewIx: 0, missing: null, error: null });
  const host = new El("div");
  const t = T.create(host, { fetch: async () => q() });
  host.children[0].clientHeight = 600;
  t.set(q());
  await settle();
  const v = host.children[0];
  const hd = v.byClass("bases-thead")[0].byClass("bases-td");
  eq(hd.map(td => td.byClass("mod-formula").map(e => e.textContent).join("")), ["", "ƒ"], "UI-21 ƒ only on the formula header");
  ok(v.classList.contains("is-grouped"), "UI-47 bases-view.is-grouped");
  const trs = v.byClass("bases-tbody")[0].children.filter(r => !r.hidden).sort((a, b) => a.dataset.ix - b.dataset.ix);
  const heads = trs.filter(r => r.classList.contains("bases-group-heading"));
  eq(heads.map(h => h.byClass("bases-group-property")[0].textContent + "|" + h.byClass("bases-group-value")[0].textContent), ["status|done", "status|todo"], "UI-47 one heading per group");
  ok(heads.every(h => h.byClass("bases-td").length === 0), "UI-47 a heading is one full-width row, not cells");
  const fcell = p => trs.find(r => r.dataset.path === p).byClass("bases-table-cell")[1];
  ok(fcell("a.md").classList.contains("mod-number"), "UI-21 number right-aligned");
  ok(!fcell("b.md").classList.contains("mod-number"), "UI-21 text not right-aligned");
  eq(fcell("c.png").textContent, "", "UI-21 empty for a non-md row");
  ok(trs.find(r => r.dataset.path === "c.png").classList.contains("mod-muted"), "non-md row muted");
  const flat = { ...q(), lines: lines.filter(l => l.k === "row"), total: 3 };
  t.set(flat); await settle();
  ok(!v.classList.contains("is-grouped"), "UI-47 not grouped without group lines");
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
  const leaf = { detach: async () => { detached++; }, updateHeader() {} };
  const v = leaf.view = B.plugin.views.bases(leaf);
  v.tableHost.clientHeight = 600;
  await v.setState({ file: "Lib/b.base" });
  await settle();
  eq(v.getDisplayText(), "b");
  eq(v.q.count, 300);
  ok(v.toolbar.byClass("bases-toolbar-result-count")[0].textContent.indexOf("300 results") >= 0, "count in toolbar");
  eq(v.toolbar.children.map(c => c.className.split(" ")[1] || c.className), ["bases-toolbar-views-menu", "bases-toolbar-results-menu", "bases-toolbar-spacer", "bases-toolbar-sort-menu", "bases-toolbar-group-menu", "bases-toolbar-filter-menu", "bases-toolbar-properties-menu", "bases-toolbar-search", "bases-toolbar-new-item-menu"], "toolbar order (UI-7) = the 1.15.0 inventory incl. Group (FMT-39)");
  ok(/\[bases:Lib\/b\.base,All,300,\d+,\d+,/.test(v.census()), v.census());
  ok(/ \[bsx:Lib\/b\.base\|fr=0\/0\/0\/0\|img=0\/0\|ph=0\/0\/0\/0\|d2=0\/0\/0\/0\|rows=\|top=0\|hd=0\|w=\d+\/\d+\/\d+\|cols=file_name;n;done\|xy=0,0,0,0\|tm=\d+\/\d+\/(\d+|-)\/\d+\/(\d+[bh]|-)\]/.test(v.census()), "[bsx:] probe " + v.census());
  ok(/ \[bst:Lib\/b\.base\|mn=-\|wr=0\|sr=-\]$/.test(v.census()), "[bst:] P3 toolbar token (no menu, no write, no search) " + v.census());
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

await test("#695: a late 'removed' of the file a tab is leaving never closes the tab", async () => {
  const { B } = mkBases(backend(3), {});
  let detached = 0;
  const leaf = { detach: async () => { detached++; }, updateHeader() {} };
  const v = leaf.view = B.plugin.views.bases(leaf);
  await v.setState({ file: "d4.base" });
  // bases_open of the next base is held back: the event lands while the view still carries the old path
  const open0 = v.openCmd; let held = null;
  v.openCmd = async function (p, a) { await new Promise(r => { held = r; }); return open0.call(this, p, a); };
  const go = async p => { const o = v.setState({ file: p }); while (!held) await sleep(); const r = held; held = null; return async () => { r(); await o; }; };
  let done = await go("d5.base");
  eq([v.path, v.nav && v.nav.to], ["d4.base", "d5.base"], "precondition: the old path until bases_open answers");
  await B.vaultChanged(ch({ removed: ["d4.base"] }));
  eq(detached, 0, "the tab opening d5 stays");
  await done();
  eq([v.path, v.nav, v.q.count, detached], ["d5.base", null, 3, 0], "d5 is shown");
  // an older open that ends late does not clear the newer target
  const first = await go("d6.base"), second = await go("d7.base");
  await first();
  eq([v.path, v.nav && v.nav.to], ["d5.base", "d7.base"], "the newer open still owns the view");
  await B.vaultChanged(ch({ removed: ["d5.base"] }));
  eq(detached, 0, "still opening d7");
  await second();
  eq([v.path, v.nav], ["d7.base", null]);
  // the file being opened is itself deleted: the tab closes
  done = await go("d8.base");
  await B.vaultChanged(ch({ removed: ["d8.base"] }));
  eq(detached, 1, "the target is gone");
  await done();
  // another view took the leaf over: the old view's file must not close it
  leaf.view = {};
  await B.vaultChanged(ch({ removed: ["d8.base"] }));
  eq(detached, 1, "the leaf shows another view");
  // at rest the removal of the shown file still closes the tab
  leaf.view = v;
  await B.vaultChanged(ch({ removed: ["d8.base"] }));
  eq(detached, 2, "the shown file is gone");
  await v.onClose();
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
await test("perf: the first window rides on bases_open (q) -> no bases_query before first rows; no q -> bases_query fallback", async () => {
  const be = backend(300);
  const { B, log } = mkBases(be, {}, true);
  const v = B.plugin.views.bases({ updateHeader() {} });
  v.tableHost.clientHeight = 600;
  await v.setState({ file: "Lib/b.base" });
  await settle();
  const o = log.find(l => l[0] === "bases_open");
  ok(o && o[1].from === 0 && o[1].to === 116 && o[1].view === null && typeof o[1].tz === "string", "first window asked on open " + JSON.stringify(o));
  eq(log.filter(l => l[0] === "bases_query").length, 0, "no second round trip");
  eq(v.q.count, 300);
  await v.onClose();
});
await test("P3 toolbar editors: filter / header / New menus read only; Escape writes nothing; a complete change writes once", async () => {
  const conf = { doc: { views: [{ type: "table", name: "All", order: ["file.name", "n", "done"], sort: [{ property: "file.name", direction: "ASC" }] }] }, viewIx: 0, view: "All", groups: [],
    props: [{ id: "file.name", name: "file name", type: "text" }, { id: "note.n", name: "n", type: "number" }, { id: "note.done", name: "done", type: "checkbox" }] };
  const rows = { global: { t: "group", conj: "and", items: [{ t: "row", prop: "n", type: "number", op: "ge", value: 5, src: "n >= 5" }], bare: true },
    view: { t: "group", conj: "and", items: [], bare: false }, viewName: "All",
    menus: { number: [{ key: "eq", label: "=", value: true, list: false }, { key: "ge", label: "≥", value: true, list: false }, { key: "is-empty", label: "is empty", value: false, list: false }],
      text: [{ key: "is", label: "is", value: true, list: false }], checkbox: [{ key: "is", label: "is", value: true, list: false }], file: [{ key: "in-folder", label: "in folder", value: true, list: false }] } };
  const extra = (cmd, a) => {
    if (cmd === "bases_view_conf") return JSON.parse(JSON.stringify(conf));
    if (cmd === "bases_filter_rows") return JSON.parse(JSON.stringify(rows));
    if (cmd === "bases_edit") return { bytesWritten: 12, refused: null, dropped: null, error: null, def: null };
    if (cmd === "bases_new_item") return a.name == null ? { folder: "Inbox", content: "" } : { path: "Inbox/" + a.name + ".md", bytes: 0 };
    if (cmd === "bases_formula_check") return { ok: true, empty: !a.expr };
    if (cmd === "bases_summary_preview") return { items: [{ name: "Average", value: "1,003.5" }, { name: "Empty", value: "0" }, { name: "Sum", value: "10,035" }], error: null };
  };
  const { B, log } = mkBases(backend(30), {}, false, extra);
  const v = B.plugin.views.bases({ updateHeader() {} });
  v.tableHost.clientHeight = 600;
  await v.setState({ file: "Lib/b.base" });
  await settle();
  const menu = () => document.body.children.find(c => c._cls.has("bases-toolbar-menu"));
  const edits = () => log.filter(l => l[0] === "bases_edit").map(l => l[1].op);
  const esc = async () => { document.fire("keydown", { key: "Escape" }); await settle(); for (let i = 0; i < 4; i++) { __pump(); await settle(); } };
  for (const k of ["filter", "new"]) ok(v.tbItems[k].getAttribute("aria-disabled") === null, k + " is live");
  // filter: open = rows read, nothing written; an added empty row (UI-41) + Escape writes nothing (FMT-46)
  v.tbItems.filter._btn.fire("click"); await settle();
  ok(menu() && menu()._cls.has("bases-toolbar-filter-menu"), "filter menu open");
  ok(/\|mn=filter\|/.test(v.census()), "census mn=filter " + v.census());
  const secs = menu().byClass("bases-toolbar-section");
  eq(secs.map(s => s.dataset.scope), ["global", "view"], "All views + This view");
  eq(secs[0].byClass("flair")[0].textContent, "1", "All views count");
  eq(secs[0].byClass("filter-operator")[0].value, "ge", "row operator");
  eq(secs[0].byClass("filter-property-select")[0].value, "note.n", "row property as picker id");
  const addF = secs[1].byClass("text-icon-button").find(b => b.textContent === "Add filter");
  addF.fire("click"); await settle();
  eq(menu().byClass("bases-toolbar-section")[1].byClass("filter-row").length, 1, "UI row added");
  await esc();
  ok(!menu(), "Escape closes");
  eq(edits(), [], "open + empty row + Escape: no write");
  ok(/\|mn=-\|wr=0\|/.test(v.census()), "census after Escape " + v.census());
  // a value change is one filters write of the whole tree on close (flush)
  v.tbItems.filter._btn.fire("click"); await settle();
  const inp = menu().byClass("bases-toolbar-section")[0].byClass("metadata-input")[0];
  inp.value = "7"; inp.fire("input");
  await esc();
  eq(edits(), [{ kind: "filters", scope: "global", tree: { t: "group", conj: "and", items: [{ t: "row", prop: "n", op: "ge", value: 7, src: "n >= 5" }], bare: true } }], "one write");
  log.length = 0;
  // UI-40: the value input follows the property type (number -> the number property editor); a unary operator has none
  v.tbItems.filter._btn.fire("click"); await settle();
  const s0 = () => menu().byClass("bases-toolbar-section")[0];
  const ni = s0().byClass("metadata-input");
  ok(ni.length === 1 && ni[0]._cls.has("metadata-input-number") && ni[0].type === "number" && ni[0].value === "5", "UI-40 number row = number input with the value");
  const rhs0 = s0().byClass("filter-rhs-container")[0];
  ok(!rhs0.hidden, "UI-40 binary operator shows the value box");
  const op0 = s0().byClass("filter-operator")[0];
  op0.value = "is-empty"; op0.fire("change"); await settle();
  ok(rhs0.hidden && s0().byClass("metadata-input").length === 0, "UI-40 unary operator: no value input");
  await esc();
  const w40 = edits();
  ok(w40.length === 1 && w40[0].tree.items[0].op === "is-empty" && w40[0].tree.items[0].value === null, "UI-40 unary write drops the value " + JSON.stringify(w40));
  log.length = 0;
  // header context menu (UI-18): Sort Z → A prepends the column (FMT-32, bare id)
  const td = v.tableHost.byClass("bases-thead")[0].byClass("bases-td").find(t => t.dataset.property === "note.n");
  v.tableHost.fire("contextmenu", { target: td }); await settle();
  ok(menu() && menu()._cls.has("bases-toolbar-header-menu"), "header menu open");
  eq(menu().byClass("bases-toolbar-menu-item-name").map(e => e.textContent), ["Hide column", "Summarize...", "Group by this property", "Sort A → Z", "Sort Z → A", "Edit property...", "Property type"], "UI-18 entries (FMT-39 header ctx menu)");
  await esc();
  eq(edits(), [], "header menu + Escape: no write");
  v.tableHost.fire("contextmenu", { target: td }); await settle();
  menu().byClass("bases-toolbar-menu-item").find(e => e.textContent === "Sort Z → A").fire("click"); await settle();
  eq(edits(), [{ kind: "sort", view: { index: 0, name: "All" }, sort: [{ property: "n", direction: "DESC" }, { property: "file.name", direction: "ASC" }] }], "ctx sort");
  log.length = 0;
  // Summarize... (FMT-38 / UI-19): live values from bases_summary_preview; Escape writes nothing; a pick writes once
  const tdN = () => v.tableHost.byClass("bases-thead")[0].byClass("bases-td").find(t => t.dataset.property === "note.n");
  v.tableHost.fire("contextmenu", { target: tdN() }); await settle();
  menu().byClass("bases-toolbar-menu-item").find(e => e.textContent === "Summarize...").fire("click"); await settle(); await settle();
  eq(log.filter(l => l[0] === "bases_summary_preview").map(l => l[1].col), ["n"], "previews asked for the column");
  eq(menu().byClass("bases-summary-menu-item").map(e => e.byClass("bases-toolbar-menu-item-name")[0].textContent + "=" + e.byClass("bases-toolbar-menu-item-value")[0].textContent),
    ["Average=1,003.5", "Empty=0", "Sum=10,035"], "names + live values");
  ok(menu().byClass("bases-toolbar-menu-item-name").some(e => e.textContent === "Add summary"), "Add summary entry");
  await esc();
  eq(edits(), [], "Summarize + Escape: no write");
  v.tableHost.fire("contextmenu", { target: tdN() }); await settle();
  menu().byClass("bases-toolbar-menu-item").find(e => e.textContent === "Summarize...").fire("click"); await settle(); await settle();
  menu().byClass("bases-summary-menu-item").find(e => e.byClass("bases-toolbar-menu-item-name")[0].textContent === "Sum").fire("click"); await settle();
  eq(edits(), [{ kind: "summary", view: { index: 0, name: "All" }, col: "n", summary: "Sum" }], "summary picked");
  log.length = 0;
  // D-6 New: Escape creates nothing; Enter creates the confirmed name
  v.tbItems["new"]._btn.fire("click"); await settle();
  ok(menu() && menu()._cls.has("bases-toolbar-new-menu"), "New popover open");
  await esc();
  eq(log.filter(l => l[0] === "bases_new_item" && l[1].name != null).length, 0, "Escape: nothing created");
  v.tbItems["new"]._btn.fire("click"); await settle();
  const nm = menu().all(e => e.tagName === "INPUT")[0];
  eq(nm.value, "Untitled", "name prefilled");
  nm.value = "Fresh"; nm.fire("keydown", { key: "Enter" }); await settle();
  eq(log.filter(l => l[0] === "bases_new_item" && l[1].name != null).map(l => l[1].name), ["Fresh"], "created on confirm");
  ok(!menu(), "popover closed after create");
  log.length = 0;
  // UI-12 Properties picker: Find or create search, checklist (shown columns checked, in order), a type icon per row,
  // Add formula + Hide all actions; opening writes nothing, Hide all = one hideColumn per shown column in one write
  v.tbItems.properties._btn.fire("click"); await settle();
  ok(menu() && menu()._cls.has("bases-toolbar-properties-menu"), "UI-12 properties picker open");
  eq(menu().all(e => e.tagName === "INPUT" && e.type === "search").map(e => e.placeholder), ["Find or create..."], "UI-12 Find or create");
  const prow = menu().byClass("suggestion-item");
  eq(prow.map(e => e.dataset.prop), ["file.name", "note.n", "note.done"], "UI-12 checklist rows");
  ok(prow.every(e => e.all(x => x.tagName === "INPUT" && x.type === "checkbox" && x.checked).length === 1), "UI-12 shown columns checked");
  ok(prow.every(e => e.byClass("bases-toolbar-menu-item-info-icon").length === 1), "UI-12 type icon per row");
  eq(menu().byClass("bases-toolbar-menu-actions")[0].byClass("bases-toolbar-menu-item").map(e => e.textContent), ["Add formula", "Hide all"], "UI-12 actions");
  eq(edits(), [], "UI-12 opening the picker writes nothing");
  menu().byClass("bases-toolbar-menu-item").find(e => e.textContent === "Hide all").fire("click"); await settle();
  eq(edits().length, 1, "UI-12 Hide all = one write");
  eq(edits()[0].map(o => o.kind), ["hideColumn", "hideColumn", "hideColumn"], "UI-12 Hide all hides every shown column");
  log.length = 0;
  // Add formula (UI-42 / FMT-47): Untitled column at once, then the Edit property panel (placeholder x + y, validity line)
  v.tbItems.properties._btn.fire("click"); await settle();
  menu().byClass("bases-toolbar-menu-item").find(e => e.textContent === "Add formula").fire("click"); await settle(); await settle();
  eq(edits(), [[{ kind: "formula", name: "Untitled", expr: "" }, { kind: "addColumn", view: { index: 0, name: "All" }, id: "formula.Untitled" }]], "Add formula writes at once");
  const fe = menu() && menu().byClass("formula-editor")[0];
  ok(fe && fe.placeholder === "x + y", "formula editor placeholder");
  eq(menu().byClass("formula-editor-status")[0].textContent, "Valid formula", "validity line");
  fe.value = "n * 2"; fe.fire("input");
  await esc();
  eq(edits().slice(1), [{ kind: "formula", name: "Untitled", expr: "n * 2" }], "formula text written on close");
  await v.onClose();
});
await test("UI-9 + UI-31 Configure view: Name prefilled + preselected; Layout offers Table / Cards / List / Kanban (P5a; Map never); list rows write markers / indent / separator once each (FMT-48)", async () => {
  const conf = { doc: { views: [{ type: "list", name: "L", order: ["file.name"] }, { type: "kanban", name: "K" }, { type: "cards", name: "C", image: "cover" }] }, viewIx: 0, view: "L", groups: [],
    props: [{ id: "file.name", name: "file name", type: "text" }, { id: "note.cover", name: "cover", type: "text" }] };
  const extra = (cmd, a) => {
    if (cmd === "bases_view_conf") return JSON.parse(JSON.stringify(conf));
    if (cmd === "bases_edit") return { bytesWritten: 9, refused: null, dropped: null, error: null, def: null };
  };
  const { B, log } = mkBases(backend(30), {}, false, extra);
  const v = B.plugin.views.bases({ updateHeader() {} });
  v.tableHost.clientHeight = 600;
  await v.setState({ file: "Lib/b.base" });
  await settle();
  const menu = () => document.body.children.find(c => c._cls.has("bases-toolbar-menu"));
  const edits = () => log.filter(l => l[0] === "bases_edit").map(l => l[1].op);
  const close = async () => { document.fire("keydown", { key: "Escape" }); await settle(); for (let i = 0; i < 4; i++) { __pump(); await settle(); } };
  const selected = []; const sel0 = El.prototype.select; El.prototype.select = function () { selected.push(this); };
  const configure = async i => {
    v.tbItems.views._btn.fire("click"); await settle();
    ok(menu(), "views menu open");
    const it = menu().byClass("suggestion-item").find(e => e.dataset.view === String(i));
    ok(it, "view row " + i);
    it.byClass("bases-toolbar-menu-item-icon")[0].fire("click"); await settle();
    ok(menu().byClass("bases-view-config").length === 1, "configure form " + i);
  };
  const sel = cls => menu().byClass(cls)[0];
  const opts = s => s.children.filter(o => o.tagName === "OPTION").map(o => o.value);
  // the list view: four layouts offered (Kanban since P5a), the list rows shown, nothing written by opening (opening never rewrites)
  await configure(0);
  // UI-9: the form = Name (prefilled with the view name and preselected), Layout, then the layout-specific rows
  const nmIn = menu().byClass("bases-view-config")[0].all(e => e.tagName === "INPUT" && e.type === "text")[0];
  eq(nmIn.value, "L", "UI-9 name prefilled");
  ok(selected.includes(nmIn), "UI-9 name preselected");
  eq(menu().byClass("input-row-label").map(e => e.textContent), ["Name", "Layout", "Markers", "Indent properties", "Property separator"], "UI-9 Name, Layout, then the list rows");
  eq(opts(sel("bases-view-layout")), ["table", "cards", "list", "kanban"], "layouts offered");
  eq(sel("bases-view-layout").value, "list", "current layout");
  eq(edits(), [], "opening the form writes nothing");
  const mk = sel("bases-list-markers");
  eq(opts(mk), ["bullet", "number", "none"], "marker choices");
  mk.value = "number"; mk.fire("change"); await settle();
  const ind = menu().all(e => e.tagName === "INPUT" && e.type === "checkbox")[0];
  ind.checked = true; ind.fire("change"); await settle();
  const sp = menu().all(e => e.tagName === "INPUT" && e.type === "text" && e.value === ", ")[0];
  ok(sp, "separator input prefilled with ', '");
  sp.value = " · "; sp.fire("change"); await settle();
  eq(edits(), [{ kind: "viewKey", view: { index: 0, name: "L" }, key: "markers", value: "number" },
    { kind: "viewKey", view: { index: 0, name: "L" }, key: "indentProperties", value: true },
    { kind: "viewKey", view: { index: 0, name: "L" }, key: "separator", value: " · " }], "one write per list setting");
  await close();
  log.length = 0;
  // a kanban view: offered once and shown as its current type, not rewritten, still never Map
  await configure(1);
  const ly = sel("bases-view-layout");
  eq(opts(ly), ["table", "cards", "list", "kanban"], "kanban offered once");
  eq(ly.value, "kanban", "kanban kept");
  ok(!opts(ly).includes("map"), "Map never offered");
  eq(edits(), [], "kanban view not rewritten on open");
  await close();
  // the cards view: Layout offers the same four; cards rows present, no list rows
  await configure(2);
  eq(opts(sel("bases-view-layout")), ["table", "cards", "list", "kanban"], "cards view layouts");
  ok(sel("bases-cards-image") && !sel("bases-list-markers"), "cards rows only");
  await close();
  eq(edits(), [], "nothing written");
  El.prototype.select = sel0;
  await v.onClose();
});
// not counted in __n: #751 adds a counted test here too, and two equal count changes would merge silently
const uncounted = async (name, f) => { try { await f(); } catch (e) { __fails.push(name + ": " + (e && e.message || e)); } };
await uncounted("#750 a view without `order` (a new base) shows its file name column as checked; adding one sends only that column", async () => {
  const conf = { doc: { views: [{ type: "table", name: "Table" }] }, viewIx: 0, view: "Table", groups: null,
    props: [{ id: "file.name", name: "file name", type: "text" }, { id: "note.status", name: "status", type: "text" }] };
  const extra = (cmd, a) => {
    if (cmd === "bases_view_conf") return JSON.parse(JSON.stringify(conf));
    if (cmd === "bases_edit") return { bytesWritten: 9, refused: null, dropped: null, error: null, def: null };
  };
  const { B, log } = mkBases(backend(30), {}, false, extra);
  const v = B.plugin.views.bases({ updateHeader() {} });
  v.tableHost.clientHeight = 600;
  await v.setState({ file: "Untitled.base" });
  await settle();
  const menu = () => document.body.children.find(c => c._cls.has("bases-toolbar-menu"));
  const edits = () => log.filter(l => l[0] === "bases_edit").map(l => l[1].op);
  v.tbItems.properties._btn.fire("click"); await settle();
  const rows = menu().byClass("suggestion-item");
  eq(rows.map(e => [e.dataset.prop, e.all(x => x.tagName === "INPUT" && x.type === "checkbox")[0].checked]), [["file.name", true], ["note.status", false]], "checked rows");
  rows[1].byClass("bases-toolbar-menu-item-info")[0].fire("click"); await settle();
  eq(edits(), [{ kind: "addColumn", view: { index: 0, name: "Table" }, id: "status" }], "one addColumn");
  await v.onClose();
});
__done = true;
})().catch(e => { __fails.push("harness: " + e); __done = true; });
"###;

#[test]
fn bases_ui_table_view_and_live_updates() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&ctx);
    ctx.evaluate(STUB);
    if let Some(e) = ctx.exception() { panic!("stub: {}", e.to_str()); }
    for f in ["ui/plugins/bases-table.js", "ui/plugins/bases-toolbar.js", "ui/plugins/bases.js"] {
        ctx.evaluate(&read(f));
        if let Some(e) = ctx.exception() { panic!("{f} did not load: {}", e.to_str()); }
    }
    assert_eq!(ctx.evaluate("typeof window.__osBasesFactory + typeof window.__osBasesTable.create + typeof window.__osBasesToolbar.create").unwrap().to_str().as_str(), "functionfunctionfunction");
    ctx.evaluate(TESTS);
    if let Some(e) = ctx.exception() { panic!("tests: {}", e.to_str()); }
    for _ in 0..5000 {
        if ctx.evaluate("__done").unwrap().to_str().as_str() == "true" { break; }
        ctx.evaluate("__pump()");
    }
    let out = ctx.evaluate("JSON.stringify({ done: __done, n: __n, fails: __fails, log: __log.slice(-20) })").unwrap().to_str().to_string();
    eprintln!("{out}");
    assert!(out.contains("\"done\":true") && out.contains("\"fails\":[]") && out.contains("\"n\":12"), "{out}");
    // UI-21 / UI-47 styling: formula numbers right-aligned; a table group heading is one flex row (full width, no cells)
    let css = read("ui/plugins/bases.css");
    assert!(css.contains(".bases-table-cell.mod-number { justify-content: flex-end;"), "UI-21 mod-number right-aligned");
    assert!(css.contains(".bases-tbody > .bases-tr.bases-group-heading { display: flex;"), "UI-47 full-width group heading");
}

/// Source of a top-level `function NAME(` / `async function NAME(` in `src`: brace-matched, skipping braces inside
/// strings, template literals, // and /* */ comments (the same slicer as tests/qsenter.rs).
fn func(src: &str, name: &str) -> String {
    let start = [format!("\nasync function {name}("), format!("\nfunction {name}(")]
        .iter().filter_map(|h| src.find(h.as_str())).min().unwrap_or_else(|| panic!("{name} not in ui/main.js")) + 1;
    let b = src.as_bytes();
    let (mut i, mut depth, mut q, mut seen) = (start, 0i32, 0u8, false);
    while i < b.len() {
        let c = b[i];
        if q != 0 {
            if c == b'\\' { i += 2; continue; }
            if c == q { q = 0; }
        } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' { i += 1; }
            continue;
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') { i += 1; }
            i += 2;
            continue;
        } else if c == b'"' || c == b'\'' || c == b'`' {
            q = c;
        } else if c == b'{' {
            depth += 1; seen = true;
        } else if c == b'}' {
            depth -= 1;
            if seen && depth == 0 { return src[start..=i].to_string(); }
        }
        i += 1;
    }
    panic!("unbalanced function {name}");
}

const ENTRY_STUB: &str = r###"
var window = globalThis, __log = [], CALLS = [], __t = [];
function setTimeout(f) { __t.push(f); return __t.length; }
function __pump() { var q = __t; __t = []; for (var i = 0; i < q.length; i++) q[i](); return __t.length; }
var console = { log: function () {}, error: function () { __log.push("E " + [].slice.call(arguments).join(" ")); } };
var navigator = { platform: "Linux" };
class N {
  constructor(tag) { this.tagName = String(tag).toUpperCase(); this.children = []; this.parentNode = null; this.dataset = {}; this.hidden = false; this.textContent = ""; this.className = ""; this.style = {}; this.attrs = {}; }
  append(...cs) { for (const c of cs) { if (c.parentNode) c.remove(); c.parentNode = this; this.children.push(c); } }
  prepend(c) { if (c.parentNode) c.remove(); c.parentNode = this; this.children.unshift(c); }
  after(c) { const p = this.parentNode, i = p.children.indexOf(this); if (c.parentNode) c.remove(); c.parentNode = p; p.children.splice(i + 1, 0, c); }
  remove() { const p = this.parentNode; if (p) { p.children.splice(p.children.indexOf(this), 1); this.parentNode = null; } }
  all(out = []) { for (const c of this.children) { out.push(c); c.all(out); } return out; }
  querySelector(sel) {
    const m = /^\[data-act="([^"]+)"\]$/.exec(sel);
    return this.all().find(e => m ? e.dataset.act === m[1] : sel === "." + e.className) || null;
  }
}
var TREE = [];
var document = { createElement: t => new N(t), querySelectorAll: sel => sel === "#tree .trow.folder" ? TREE : [] };
var BASES_ON = false, state = { vault: "/v" }, G = { content: new N("div"), lp: { style: {} }, preview: { style: {} }, editor: { style: {} } };
var CREATED = [], VAL = ["Hello world", 6, 6];
function basesOn() { return BASES_ON; }
function excalOn() { return false; }
function say(m, src) { CALLS.push("say:" + m); }
function fg() { return G; }
function focusGroup() {}
function qsActiveNote() { return "Notes/today"; }
async function inv(cmd, a) {
  CALLS.push(cmd + " " + JSON.stringify(a || {}));
  if (cmd === "qs_new_name") return "Inbox/Untitled";
  if (cmd === "bases_create") { const d = a.folder ? a.folder + "/" : "", n = CREATED.filter(p => p.startsWith(d) && !p.slice(d.length).includes("/")).length; const p = d + "Untitled" + (n ? " " + n : "") + ".base"; CREATED.push(p); return p; }
  throw new Error("unexpected " + cmd);
}
async function refreshTree() { CALLS.push("refreshTree"); }
async function openBase(p, ev, how) { CALLS.push("openBase " + p + " " + how); return {}; }
async function openExcal() { CALLS.push("openExcal"); }
async function openPdf() {} async function openImage() {} async function openAudio() {}
var Ed = { isPdf: p => /\.pdf$/i.test(p), isImg: p => /\.png$/i.test(p), isAudio: () => false, focus() {}, cm() { return null; } };
var FR = { opened: p => { CALLS.push("FR " + p); } };
function treeHighlight() {} function updateTitle() {}
function exRenStart(kind, p) { CALLS.push("rename " + kind + " " + p); return true; }
function edEdit(fn) { VAL = fn(VAL[0], VAL[1], VAL[2]); }
function closeMenu() {} function cmdNewNote() {} function cmdQuickSwitch() {} function closeEmptyLeaf() {}
var CANVAS = null, bmTree = [];
function tplOn() { return false; }
function cmdNewCanvas() {} function openMoveManyModal() {} function fopsBookmark() {} function fopsCopyPaths() {} function fmShell() {} function fopsRename() {} function fopsAskDelete() {}
"###;

const ENTRY_TESTS: &str = r###"
var __n = 0, __fails = [], __done = false;
const settle = async () => { for (let i = 0; i < 8; i++) await new Promise(r => setTimeout(r)); };
async function test(name, f) { CALLS = []; try { await f(); __n++; } catch (e) { __fails.push(name + ": " + (e && e.message || e)); } }
function eq(a, b, m) { if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error((m || "") + " got " + JSON.stringify(a) + " want " + JSON.stringify(b)); }
function ok(c, m) { if (!c) throw new Error(m || "assertion failed"); }
function menu(f) { const items = []; folderMenuFull((t, fn, why, id) => items.push({ t, fn, why, id }), () => items.push("---"), f); return items; }
(async () => {
await test("openers route .base to the table view only while Bases is on", async () => {
  BASES_ON = false;
  eq(bsOpens("a/X.base"), false);
  ok(fmOpener("a/X.base") === null, "off: no view (File recovery path)");
  await qsOpenFile("a/X.base", null);
  ok(CALLS.includes("FR a/X.base") && !CALLS.some(c => c.startsWith("openBase")), CALLS.join(","));
  BASES_ON = true; CALLS = [];
  eq(bsOpens("a/X.BASE"), true); eq(bsOpens("a/X.base.md"), false);
  ok(fmOpener("a/X.base") === openBase, "on: the table view");
  ok(fmOpener("a/p.png") === openImage, "images unchanged");
  await qsOpenFile("a/X.base", null, "tab");
  eq(CALLS, ["openBase a/X.base tab"]);
});
await test("palette / ribbon create: default new-file folder, opened in the active tab", async () => {
  BASES_ON = false; CREATED = [];
  eq(await cmdNewBase(), null, "off: nothing created");
  ok(CALLS.some(c => /^say:Bases is turned off/.test(c)) && !CALLS.some(c => c.startsWith("bases_create")), CALLS.join(","));
  BASES_ON = true; CALLS = [];
  eq(await cmdNewBase(), "Inbox/Untitled.base");
  eq(CALLS, ['qs_new_name {"query":"Untitled","active":"Notes/today"}', 'bases_create {"folder":"Inbox"}', "refreshTree", "openBase Inbox/Untitled.base here"]);
  eq(await cmdNewBase(), "Inbox/Untitled 1.base", "next free name");
});
await test("folder menu: New base right after New canvas, in that folder, inline rename", async () => {
  BASES_ON = false;
  let it = menu("Projects"), nb = it.find(x => x.id === "newBase");
  ok(nb && !nb.fn && /turned off/.test(nb.why), "off: shown greyed with the reason " + JSON.stringify(nb));
  BASES_ON = true; CANVAS = { isRegistered: () => true };
  it = menu("Projects"); const ids = it.map(x => x.id || x);
  eq(ids.slice(0, 4), ["newNote", "newFolder", "newCanvas", "newBase"]);
  const fr = new N("div"); fr.className = "trow folder"; fr.dataset.folder = "Projects"; fr.classList = { contains: () => false }; let clicked = 0; fr.click = () => clicked++; TREE = [fr];
  CREATED = []; CALLS = [];
  it.find(x => x.id === "newBase").fn();
  await settle();
  eq(CALLS, ['bases_create {"folder":"Projects"}', "refreshTree", "openBase Projects/Untitled.base here", "rename file Projects/Untitled.base"]);
  eq(clicked, 1, "the collapsed folder opens so the new row can be renamed");
  CANVAS = null;
});
await test("editor Insert > New base embeds ![[path]] at the cursor", async () => {
  BASES_ON = false;
  let ins = EdMenu.rows(G, "", true, null).find(r => r && r.icon === "insert").sub.find(r => r && r.icon === "newBase");
  ok(!ins.fn && /turned off/.test(ins.why), "off: greyed " + JSON.stringify(ins));
  BASES_ON = true; CREATED = []; VAL = ["Hello world", 6, 6];
  ins = EdMenu.rows(G, "", true, null).find(r => r && r.icon === "insert").sub.find(r => r && r.icon === "newBase");
  ok(typeof ins.fn === "function" && !ins.why, "on: enabled");
  ins.fn();
  await settle();
  eq(VAL, ["Hello ![[Inbox/Untitled.base]]world", 30, 30]);
  ok(!CALLS.some(c => c.startsWith("openBase")), "the note keeps the focus: " + CALLS.join(","));
});
await test("empty tab is stock 1.13.7's Create new note | Go to file | Close with Bases off AND on (UI-54 is 1.15.0, T2 notabs)", async () => {
  BASES_ON = false;
  showEmptyLeaf(G);
  const box = G.emptyEl.querySelector(".empty-state-container");
  eq(box.children.map(a => a.dataset.act), ["new", "goto", "close"]);
  BASES_ON = true; showEmptyLeaf(G);
  eq(box.children.map(a => a.dataset.act), ["new", "goto", "close"], "Bases on (#682 default): no New base action, as stock 1.13.7");
  showEmptyLeaf(G);
  eq(box.children.length, 3, "nothing added on a second show");
  ok(!box.querySelector('[data-act="newbase"]'), "no newbase action in the DOM");
  BASES_ON = false; showEmptyLeaf(G);
  eq(box.children.map(a => a.dataset.act), ["new", "goto", "close"]);
});
__done = true;
})().catch(e => { __fails.push("harness: " + e); __done = true; });
"###;

/// goal bases-p2 item 6: the REAL opener and creation entry points out of ui/main.js + ui/edmenu.js (sliced by name,
/// the rest stubbed): .base routed to the table view only while Bases is on (fmOpener, quick switcher), palette /
/// ribbon create in the default new-file folder (BASES-UI-1, 2, 4), folder menu "New base" after "New canvas" with the
/// inline rename (UI-3), editor Insert > New base embeds `![[path]]` (UI-6); the empty tab stays stock 1.13.7 (no UI-54).
/// Also: ui/main.js and ui/edmenu.js still compile as a whole (new Function = parse, nothing runs).
#[test]
fn bases_ui_open_and_create_entry_points() {
    let main = read("ui/main.js");
    let edm = read("ui/edmenu.js");
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&ctx);
    for (f, src) in [("ui/main.js", &main), ("ui/edmenu.js", &edm)] {
        let j = format!("(function () {{ try {{ new Function({}); return 'ok'; }} catch (e) {{ return String(e); }} }})()", serde_json::to_string(src).unwrap());
        assert_eq!(ctx.evaluate(&j).unwrap().to_str().as_str(), "ok", "{f} does not parse");
    }
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&ctx);
    ctx.evaluate(ENTRY_STUB);
    if let Some(e) = ctx.exception() { panic!("stub: {}", e.to_str()); }
    let line = |head: &str| main.lines().find(|l| l.starts_with(head)).unwrap_or_else(|| panic!("{head} not in ui/main.js")).to_string();
    let mut slice = vec![line("const fmOpener = "), line("const CV_FOLDERMENU_FULL = ")];
    for f in ["bsOpens", "qsOpenFile", "BS_OFF", "bsNewFolder", "bsCreate", "cmdNewBase", "bsInsertNew", "folderMenuFull", "showEmptyLeaf"] {
        slice.push(func(&main, f));
    }
    ctx.evaluate(&slice.join("\n"));
    if let Some(e) = ctx.exception() { panic!("main.js slice did not load: {}", e.to_str()); }
    ctx.evaluate(&edm);
    if let Some(e) = ctx.exception() { panic!("edmenu.js did not load: {}", e.to_str()); }
    ctx.evaluate(ENTRY_TESTS);
    if let Some(e) = ctx.exception() { panic!("tests: {}", e.to_str()); }
    for _ in 0..2000 {
        if ctx.evaluate("__done").unwrap().to_str().as_str() == "true" { break; }
        ctx.evaluate("__pump()");
    }
    let out = ctx.evaluate("JSON.stringify({ done: __done, n: __n, fails: __fails, log: __log.slice(-20) })").unwrap().to_str().to_string();
    eprintln!("{out}");
    assert!(out.contains("\"done\":true") && out.contains("\"fails\":[]") && out.contains("\"n\":5"), "{out}");
}

/* goal bases-p4: the cell editors wired end to end in the page's own scripts (props-model.js, props.js,
   bases-table.js, bases-toolbar.js, bases-cells.js, bases.js) over a fake vault: the bytes on "disk" are
   checked after every action. */
const CELL_STUB: &str = r###"
El.prototype.removeAttribute = function (k) { delete this.attrs[k]; };
El.prototype.dispatchEvent = function () { return true; };
document.querySelector = sel => document.body.byClass(sel.replace(/^\./, ""))[0] || null;
var Ed = {};
var menuIcon = () => "";
"###;

const CELL_TESTS: &str = r###"
var T = window.__osBasesTable, F = window.__osBasesFactory, C = window.__osBasesCells, M = window.PropsModel;
var __n = 0, __fails = [], __done = false;
const sleep = () => new Promise(r => setTimeout(r));
const settle = async () => { for (let i = 0; i < 8; i++) await sleep(); };
async function test(name, f) { try { await f(); __n++; } catch (e) { __fails.push(name + ": " + (e && e.message || e)); } }
function eq(a, b, m) { if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error((m || "") + " got " + JSON.stringify(a) + " want " + JSON.stringify(b)); }
function ok(c, m) { if (!c) throw new Error(m || "assertion failed"); }

const A0 = "---\n# keep\nn: 1\ntags: [x, y]\ndone: false\nwhen: 2025-01-02\n---\nbody\n";
const B0 = "---\nn: 1\nn: 2\n---\nbad block\n";
const C0 = "---\nn: 5\n---\nopen in an editor\n";
let disk, calls, renames, menus, notices, cmDoc, cmDispatched;
const COLS = ["file.name", "note.n", "note.done", "note.tags", "note.when", "formula.f"];
function lines() {
  return Object.keys(disk).sort().map(p => {
    const r = /\.md$/.test(p) ? (M.rows(disk[p], {}) || {}).rows || [] : [];
    const v = k => { const x = r.find(e => e.key === k); return x && x.value != null ? x.value : null; };
    return { k: "row", path: p, cells: [{ t: "link", v: p.replace(/\.md$/, ""), path: p }, { t: "text", v: String(v("n") == null ? "" : v("n")) },
      { t: "check", v: "", on: v("done") }, { t: "chips", v: "", chips: v("tags") || [] }, { t: "text", v: String(v("when") || "") }, { t: "text", v: "f" }] };
  });
}
function q() { const ls = lines(); return { count: ls.length, countText: "", headers: COLS, columns: COLS, formula: [false, false, false, false, false, true], widths: [null, null, null, null, null, null],
  total: ls.length, from: 0, lines: ls, footer: null, view: "All", viewIx: 0, missing: null, error: null }; }
const inv = async (cmd, a) => {
  calls.push(cmd);
  if (cmd === "bases_open") return { path: a.path, views: [{ name: "All", type: "table" }], notices: [], error: null, handle: 3, defGen: 0 };
  if (cmd === "bases_query") return q();
  if (cmd === "bases_close" || cmd === "bases_warm") return null;
  if (cmd === "bases_net_get") return { granted: false, allowed: false, remoteMedia: true };
  if (cmd === "read_note") { const p = a.name + ".md"; if (!(p in disk)) throw new Error("not found"); return disk[p]; }
  if (cmd === "bases_cell") { const p = a.name + ".md"; if (disk[p] !== a.expect) throw "conflict"; if (a.content === a.expect) return { bytes: 0 }; disk[p] = a.content; return { bytes: a.content.length }; }
  throw new Error("unexpected " + cmd);
};
const cm = { state: { doc: { toString: () => cmDoc } }, dispatch(tr) { cmDispatched.push(tr); cmDoc = M.apply(cmDoc, tr.changes); } };
const B = F({ X: { ItemView }, app: { viewRegistry }, inv, table: T, cells: C,
  cms: p => (p === "c.md" ? [cm] : []), rename: async (o, n) => { renames.push([o, n]); return true; },
  fileMenu: (ev, p) => menus.push(p), notice: m => notices.push(m) });
let v;
async function fresh() {
  disk = { "a.md": A0, "b.md": B0, "c.md": C0, "d.png": "" }; calls = []; renames = []; menus = []; notices = []; cmDoc = C0; cmDispatched = [];
  if (v) await v.onClose();
  for (const c of document.body.byClass("bases-cell-conflict")) c.remove();
  v = B.plugin.views.bases({ detach: async () => {}, updateHeader() {} });
  v.tableHost.clientHeight = 600; v.table.el.clientHeight = 600;
  await v.setState({ file: "t.base" });
  await settle();
}
const tbody = () => v.table.el.byClass("bases-tbody")[0];
const td = (p, ci) => v.table.tdOf(p, ci);
const ev = (node, extra) => Object.assign({ target: node }, extra || {});
async function click(p, ci, kind) { const t = td(p, ci); ok(t, "cell " + p + ":" + ci + " painted"); tbody().fire(kind || "click", ev(t.children[0] || t)); await settle(); }
const input = (p, ci) => { const t = td(p, ci); const i = t && t.all(e => e.tagName === "INPUT")[0]; ok(i, "editor input in " + p + ":" + ci); return i; };
const key = async (i, k, extra) => { i.fire("keydown", Object.assign({ key: k }, extra || {})); await settle(); };
const writes = () => calls.filter(c => c === "bases_cell").length;
const onlyLine = (before, after, want) => {
  const a = before.split("\n"), b = after.split("\n");
  const diff = []; for (let i = 0; i < Math.max(a.length, b.length); i++) if (a[i] !== b[i]) diff.push(i);
  eq(diff.map(i => b[i]), want, "changed lines");
};

(async () => {
await test("text/number cell: one click opens the typed editor; bad number = inline error, nothing written; Enter commits only that entry", async () => {
  await fresh();
  await click("a.md", 1);
  ok(td("a.md", 1).classList.contains("is-editing"), "editing");
  const i = input("a.md", 1);
  eq([i.type, i.value, i.className], ["text", "1", "metadata-input metadata-input-number"]);
  i.value = "12:30"; await key(i, "Enter");
  eq(disk["a.md"], A0, "SEM-34: nothing written");
  ok(td("a.md", 1).byClass("bases-cell-editor-error")[0].textContent === "Not a number", "inline error");
  ok(/\|er=Not_a_number\|/.test(B.census()), "census er " + B.census());
  i.value = "1e3"; await key(i, "Enter");
  onlyLine(A0, disk["a.md"], ["n: 1000"]);
  ok(!td("a.md", 1).classList.contains("is-editing") && td("a.md", 1).classList.contains("is-selected"), "closed + selected");
  ok(/\[bce:t\.base\|ed=-\|er=-\|cf=0\|st=1\/0\/0\/0\/0\|last=ok\|sel=a:1\|/.test(B.census()), B.census());
});

await test("SEM-36 datetime cell: free text / malformed datetime = inline error, nothing written; Enter commits the TYPED datetime; a date-only value is written as a date", async () => {
  await fresh();
  const A1 = A0.replace("when: 2025-01-02", "when: 2025-01-02T08:00");
  disk["a.md"] = A1;
  await click("a.md", 4);
  ok(td("a.md", 4).classList.contains("is-editing"), "datetime cell editing");
  const i = input("a.md", 4);
  const err = () => (td("a.md", 4).byClass("bases-cell-editor-error")[0] || { textContent: "" }).textContent;
  for (const bad of ["true", "2025-03-01007:T10:30:00", "2025-13-01T10:30"]) {
    i.value = bad; await key(i, "Enter");
    eq(disk["a.md"], A1, "SEM-36 nothing written for " + bad);
    ok(/^Not a date or date and time/.test(err()), "SEM-36 inline error for " + bad + ": " + err());
  }
  eq(writes(), 0, "SEM-36 no bases_cell call for invalid text");
  i.value = "2025-03-01T10:30"; await key(i, "Enter");
  onlyLine(A1, disk["a.md"], ["when: 2025-03-01T10:30"]);
  const A2 = disk["a.md"];
  await click("a.md", 4);
  const j = input("a.md", 4);
  j.value = "2025-04-05"; await key(j, "Enter");
  onlyLine(A2, disk["a.md"], ["when: 2025-04-05"]);
});

await test("SEM-39: open + Escape / blur / Tab / Enter with no change = 0 bytes (no write call)", async () => {
  await fresh();
  for (const how of ["Escape", "blur", "Tab", "Enter"]) {
    await click("a.md", 4);
    const i = input("a.md", 4);
    eq(i.value, "2025-01-02");
    if (how === "blur") { i.fire("blur"); await settle(); } else await key(i, how);
    ok(!td("a.md", 4).classList.contains("is-editing"), how + " closes");
  }
  eq(writes(), 0, "no bases_cell");
  eq(disk["a.md"], A0);
  await click("a.md", 4);
  const i = input("a.md", 4);
  i.value = "0101-02-03"; await key(i, "Enter");
  eq(disk["a.md"], A0, "SEM-35: year < 1000 not written");
  i.value = "2025-13-01"; i.fire("blur"); await settle();
  eq(disk["a.md"], A0, "blur with a bad date writes nothing");
  ok(notices.length === 1, "the error is shown as a notice on blur");
});

await test("checkbox: one click toggles, only that entry changes; tags paste = one item per line, only tags changes (SEM-33)", async () => {
  await fresh();
  await click("a.md", 2);
  onlyLine(A0, disk["a.md"], ["done: true"]);
  const a1 = disk["a.md"];
  await click("a.md", 3);
  const i = input("a.md", 3);
  eq(td("a.md", 3).byClass("multi-select-pill-content").map(e => e.textContent), ["#x", "#y"]);
  i.fire("paste", { clipboardData: { getData: () => "line1\n\n line2 \n" } });
  await key(i, "Enter");
  const d = disk["a.md"], s = a1.indexOf("tags:"), e = a1.indexOf("done:");
  ok(d.slice(0, s) === a1.slice(0, s) && d.endsWith(a1.slice(e)) && /^tags:\n(  - .*\n)+$/.test(d.slice(s, d.length - (a1.length - e))), "only the tags entry: " + JSON.stringify(d));
  eq(M.rows(disk["a.md"], {}).rows.find(r => r.key === "tags").value, ["x", "y", "line1", "line2"]);
  eq(M.rows(disk["a.md"], {}).rows.find(r => r.key === "n").value, 1);
});

await test("SEM-17: an external write to the entry during the edit -> conflict prompt; take theirs writes nothing, keep mine writes mine; other keys merge", async () => {
  await fresh();
  await click("a.md", 1);
  let i = input("a.md", 1);
  disk["a.md"] = A0.replace("n: 1", "n: 2");
  i.value = "9"; i.fire("keydown", { key: "Enter" }); await settle();
  ok(document.body.byClass("bases-cell-conflict").length === 1, "prompt shown");
  ok(/\|cf=1\|/.test(B.census()), "census cf");
  const [mine, theirs] = document.body.byClass("bases-cell-conflict")[0].all(e => e.tagName === "BUTTON");
  eq([mine.textContent, theirs.textContent], ["Keep mine", "Take theirs"]);
  theirs.fire("click"); await settle();
  eq(disk["a.md"], A0.replace("n: 1", "n: 2"), "theirs kept");
  await click("a.md", 1);
  i = input("a.md", 1);
  disk["a.md"] = A0;
  i.value = "9"; i.fire("keydown", { key: "Enter" }); await settle();
  document.body.byClass("bases-cell-conflict")[0].all(e => e.tagName === "BUTTON")[0].fire("click"); await settle();
  onlyLine(A0, disk["a.md"], ["n: 9"]);
  // an unrelated external write (another key) during the edit: no prompt, both survive
  disk["a.md"] = A0;
  await click("a.md", 1);
  i = input("a.md", 1);
  disk["a.md"] = A0.replace("done: false", "done: true");
  i.value = "4"; await key(i, "Enter");
  eq(document.body.byClass("bases-cell-conflict").length, 0, "no prompt");
  eq(disk["a.md"], A0.replace("done: false", "done: true").replace("n: 1", "n: 4"));
});

await test("SEM-37: an invalid frontmatter is read-only with the parse error as tooltip; computed / non-md cells open nothing", async () => {
  await fresh();
  await click("b.md", 1);
  ok(!td("b.md", 1).classList.contains("is-editing"), "no editor");
  ok(/^Read-only: duplicate key n/.test(td("b.md", 1).title), "tooltip " + td("b.md", 1).title);
  await click("a.md", 5);
  ok(!td("a.md", 5).classList.contains("is-editing"), "formula column read-only");
  await click("d.png", 1);
  ok(!td("d.png", 1).classList.contains("is-editing"), "non-md row");
  eq(writes(), 0);
  eq(disk["b.md"], B0);
});

await test("UI-59 file name: click selects only; double click edits the whole name; unchanged = no rename; a new name renames on commit", async () => {
  await fresh();
  await click("a.md", 0);
  ok(!td("a.md", 0).classList.contains("is-editing") && td("a.md", 0).classList.contains("is-selected"), "click = select");
  await click("a.md", 0, "dblclick");
  let i = input("a.md", 0);
  eq(i.value, "a");
  await key(i, "Enter");
  eq(renames, [], "unchanged: no rename");
  await click("a.md", 0, "dblclick");
  i = input("a.md", 0);
  i.value = "x/y"; await key(i, "Enter");
  eq(renames, [], "bad name refused");
  i.value = "  a2 "; await key(i, "Enter");
  eq(renames, [["a", "a2"]]);
});

await test("Ctrl+Z in the selected cell restores the old bytes; the open editor's buffer takes the change (merge, no disk write)", async () => {
  await fresh();
  await click("a.md", 1);
  const i = input("a.md", 1);
  i.value = "77"; await key(i, "Enter");
  onlyLine(A0, disk["a.md"], ["n: 77"]);
  tbody().fire("keydown", ev(td("a.md", 1), { key: "z", ctrlKey: true })); await settle();
  eq(disk["a.md"], A0, "undone byte-exact");
  // c.md is open in an editor: the commit is one change in its buffer
  await click("c.md", 1);
  const j = input("c.md", 1);
  eq(j.value, "5");
  j.value = "6"; await key(j, "Enter");
  eq(cmDispatched.length, 1); eq(cmDispatched[0].userEvent, "input.props");
  eq(cmDoc, C0.replace("n: 5", "n: 6"));
  eq(disk["c.md"], C0, "the editor's save writes it, not the cell");
  tbody().fire("keydown", ev(td("c.md", 1), { key: "z", ctrlKey: true })); await settle();
  eq(cmDoc, C0, "undo through the buffer");
});

await test("UI-20 right click selects a property cell (no menu); the file-name link opens the file menu; the open editor survives a live re-query", async () => {
  await fresh();
  let prevented = 0;
  tbody().fire("contextmenu", ev(td("a.md", 1).children[0], { preventDefault() { prevented++; } })); await settle();
  ok(prevented === 1 && td("a.md", 1).classList.contains("is-selected") && !menus.length, "selected, no menu");
  const link = td("a.md", 0).all(e => e.tagName === "A")[0];
  tbody().fire("contextmenu", ev(link)); await settle();
  eq(menus, ["a.md"]);
  await click("a.md", 1);
  const i = input("a.md", 1);
  i.value = "3";
  disk["c.md"] = C0.replace("n: 5", "n: 8");     // another row changes: the table re-queries
  v.table.refresh(q()); await settle();
  ok(td("a.md", 1).classList.contains("is-editing") && input("a.md", 1) === i && i.value === "3", "editor kept through the re-query");
  await key(i, "Enter");
  onlyLine(A0, disk["a.md"], ["n: 3"]);
});
await v.onClose();
__done = true;
})().catch(e => { __fails.push("harness: " + e); __done = true; });
"###;

#[test]
fn bases_ui_cell_editing_wiring() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&ctx);
    ctx.evaluate(STUB);
    if let Some(e) = ctx.exception() { panic!("stub: {}", e.to_str()); }
    ctx.evaluate(CELL_STUB);
    if let Some(e) = ctx.exception() { panic!("cell stub: {}", e.to_str()); }
    for f in ["ui/props-model.js", "ui/props.js", "ui/plugins/bases-table.js", "ui/plugins/bases-toolbar.js", "ui/plugins/bases-cells.js", "ui/plugins/bases.js"] {
        ctx.evaluate(&read(f));
        if let Some(e) = ctx.exception() { panic!("{f} did not load: {}", e.to_str()); }
    }
    assert_eq!(ctx.evaluate("typeof window.Props.cellEditor + typeof window.__osBasesCells.create").unwrap().to_str().as_str(), "functionfunction");
    // ItemView / viewRegistry come from the P2 TESTS prelude: define them the same way here
    ctx.evaluate(r#"class ItemView { constructor(leaf) { this.leaf = leaf; this.containerEl = new El("div"); this.contentEl = new El("div"); } }
const viewRegistry = { viewByType: {}, typeByExtension: {}, registerView(t, f) { this.viewByType[t] = f; }, unregisterView(t) { delete this.viewByType[t]; },
  isExtensionRegistered(e) { return e in this.typeByExtension; }, registerExtensions(es, t) { for (const e of es) this.typeByExtension[e] = t; },
  unregisterExtensions(es) { for (const e of es) delete this.typeByExtension[e]; }, getTypeByExtension(e) { return this.typeByExtension[e]; } };"#);
    if let Some(e) = ctx.exception() { panic!("prelude: {}", e.to_str()); }
    ctx.evaluate(CELL_TESTS);
    if let Some(e) = ctx.exception() { panic!("tests: {}", e.to_str()); }
    for _ in 0..8000 {
        if ctx.evaluate("__done").unwrap().to_str().as_str() == "true" { break; }
        ctx.evaluate("__pump()");
    }
    let out = ctx.evaluate("JSON.stringify({ done: __done, n: __n, fails: __fails, log: __log.slice(-20) })").unwrap().to_str().to_string();
    eprintln!("{out}");
    assert!(out.contains("\"done\":true") && out.contains("\"fails\":[]") && out.contains("\"n\":9"), "{out}");
}

/* goal bases-p5: the cards and list views (ui/plugins/bases-cards.js, bases-list.js) and the renderer switch in
   bases.js, over the same DOM stub. Covers: stock class names (UI-24, UI-30), "—" for a missing value, the title
   click opens the note (UI-29), covers per kind (UI-27: local <img>, hex fill, blank; D-1: a remote cover is an
   inert placeholder with NO src), cardSize = minimum column width and cover height = ratio × width (UI-28), the
   virtual flow binds <= 45 items at every scroll position of 5000 rows with windowed fetches (§4.6), group marks
   start a new row, list markers bullet / number / none, separator, missing values left out, indent properties. */
const FLOW_TESTS: &str = r###"
var T = window.__osBasesTable, C = window.__osBasesCards, L = window.__osBasesList, FL = window.__osBasesFlow, F = window.__osBasesFactory;
var __n = 0, __fails = [], __done = false;
const sleep = () => new Promise(r => setTimeout(r));
const settle = async () => { for (let i = 0; i < 6; i++) await sleep(); };
async function test(name, f) { try { await f(); __n++; } catch (e) { __fails.push(name + ": " + (e && e.message || e)); } }
function eq(a, b, m) { if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error((m || "") + " got " + JSON.stringify(a) + " want " + JSON.stringify(b)); }
function ok(c, m) { if (!c) throw new Error(m || "assertion failed"); }
const COVERS = [{ k: "img", path: "pics/p.png" }, { k: "color", v: "#ff8800" }, { k: "none" }, { k: "blocked", blocked: "remote" }, { k: "color", v: "red;background:url(http://x)" }];
function backend(total, opt) {
  opt = opt || {};
  const line = i => {
    const l = { k: "row", path: (i % 10 === 9 ? "f" + i + ".png" : "n" + i + ".md"), cells: [
      { t: "link", v: "n" + i, path: "n" + i + ".md" }, { t: "text", v: i % 4 === 3 ? "" : String(i) }, { t: "check", v: "", on: i % 3 === 0 ? true : i % 3 === 1 ? false : null }] };
    if (opt.image) l.cover = COVERS[i % COVERS.length];
    return l;
  };
  const q = (from, to) => {
    const f = Math.min(from, total), t = Math.min(Math.max(to, f), total, f + 1000);
    const lines = []; for (let i = f; i < t; i++) lines.push(opt.groups && opt.groups.includes(i) ? { k: "group", text: "status = g" + i } : line(i));
    return { count: total, headers: ["file name", "n", "done"], columns: ["file.name", "note.n", "note.done"], formula: [false, false, false], widths: [null, null, null],
      total, from: f, lines, footer: null, view: opt.view || "All", viewIx: 0, viewType: opt.type || "cards", missing: null, error: null,
      marks: (opt.groups || []).map(g => [g, "g"]),
      layout: Object.assign({ image: opt.image || null, imageFit: "cover", imageAspectRatio: 1, cardSize: 200, markers: "bullet", indentProperties: false, separator: ", " }, opt.layout || {}) };
  };
  return { q };
}
const ty = n => { const m = /translate\((-?\d+)px,(-?\d+)px\)|translateY\((-?\d+)px\)/.exec(n.style.transform || ""); return m ? (m[3] != null ? [0, +m[3]] : [+m[1], +m[2]]) : null; };

(async () => {
await test("cards: <= 45 bound cards at every scroll position of 5000 rows, recycled nodes, windowed fetches", async () => {
  const be = backend(5000);
  const host = new El("div"), fetches = [];
  const c = C.create(host, { fetch: async (a, b) => { fetches.push([a, b]); return be.q(a, b); } });
  const view = host.children[0];
  ok(view.classList.contains("bases-view") && view.classList.contains("bases-cards-view"), "view classes");
  const box = view.byClass("bases-cards-container")[0];
  ok(box, "bases-cards-container");
  view.clientHeight = 800; view.clientWidth = 924; box.clientWidth = 924;
  c.set(be.q(0, 60)); await settle();
  const g = c.geometry();
  eq(g.cols, 4, "4 columns at 924 px with cardSize 200 (recon ui-d00)");
  ok(Math.abs(g.itemW - 216) < 1, "cards stretch to fill: " + g.itemW);
  eq(g.itemH, 35 + 2 * 48, "title + 2 properties");
  eq(box.style.height, Math.ceil(5000 / 4) * (g.itemH + 12) + 24 + "px", "flow height");
  const nodes = new Set(box.children);
  let maxDom = 0;
  for (const top of [0, 500, 4000, 100000, 178000, 20000, 0, 90000]) {
    view.scrollTop = top; view.fire("scroll"); await settle();
    const s = c.stats(); maxDom = Math.max(maxDom, s.dom);
    ok(s.dom <= 45, "bound cards " + s.dom + " at " + top);
    const row = Math.floor(Math.max(0, top - 12) / (g.itemH + 12));
    const want = "n" + row * 4 + ".md";   // the first card of the top row (4k never ends in 9: always a note)
    ok(box.children.some(n => !n.hidden && n.dataset.path === want), want + " painted at " + top);
    for (const n of box.children) nodes.add(n);
  }
  ok(nodes.size <= 45 + 16, "card nodes recycled (" + nodes.size + ")");
  ok(fetches.every(([a, b]) => b - a <= 140), "windowed fetches " + JSON.stringify(fetches));
  ok(maxDom >= 12, "fills the viewport " + maxDom);
  c.destroy();
});

await test("cards: stock DOM, title, label/value, missing = —, checkbox, title click opens (UI-24, UI-29)", async () => {
  const be = backend(12), opened = [];
  const host = new El("div");
  const c = C.create(host, { fetch: async (a, b) => be.q(a, b), onLink: (p, ev) => opened.push([p, !!ev.ctrlKey]) });
  const view = host.children[0]; view.clientHeight = 2000;
  c.set(be.q(0, 12)); await settle();
  const items = view.byClass("bases-cards-item").filter(n => !n.hidden);
  eq(items.length, 12);
  const card = items.find(n => n.dataset.path === "n3.md");
  eq(card.byClass("bases-cards-cover").length, 0, "no cover without an image property");
  const props = card.byClass("bases-cards-property");
  eq(props.length, 3);
  ok(props[0].classList.contains("mod-title"), "first property is the title");
  eq(props[0].byClass("bases-cards-line")[0].textContent, "n3");
  eq(props.slice(1).map(p => p.byClass("bases-cards-label")[0].textContent), ["n", "done"]);
  const v = props[1].byClass("bases-cards-line")[0];
  ok(v.classList.contains("bases-rendered-value") && v.classList.contains("mod-empty"), "missing value classes");
  eq(v.textContent, "—", "missing = —");
  const box0 = items.find(n => n.dataset.path === "n0.md").all(e => e.tagName === "INPUT")[0];
  ok(box0 && box0.type === "checkbox" && box0.checked === true, "checkbox renders as a checkbox");
  eq(items.find(n => n.dataset.path === "n2.md").byClass("bases-cards-property")[2].byClass("bases-cards-line")[0].textContent, "—", "missing checkbox = —");
  ok(items.find(n => n.dataset.path === "f9.png").classList.contains("mod-muted"), "non-md card muted");
  props[0].fire("click", {});
  eq(opened, [["n3.md", false]], "title click opens the note");
  c.destroy();
});

await test("cards covers: local img, hex fill, blank, remote = placeholder with no src (UI-27, D-1), ratio + cardSize (UI-28)", async () => {
  const be = backend(10, { image: "note.cover", layout: { imageAspectRatio: 0.5, cardSize: 320, imageFit: "contain" } });
  const host = new El("div");
  const c = C.create(host, { fetch: async (a, b) => be.q(a, b), imgSrc: p => "asset://localhost/" + p });
  const view = host.children[0]; view.clientHeight = 4000; view.clientWidth = 924; view.children[1].clientWidth = 924;
  c.set(be.q(0, 10)); await settle();
  const g = c.geometry();
  eq(g.cols, 2, "cardSize 320 = minimum width -> 2 columns at 924 px");
  ok(Math.abs(g.itemW - 444) < 1, "cards grow: " + g.itemW);
  eq(g.cover, Math.round(0.5 * g.itemW), "cover height = ratio × width");
  const cov = p => view.byClass("bases-cards-item").find(n => n.dataset.path === p).byClass("bases-cards-cover")[0];
  const img = cov("n0.md").all(e => e.tagName === "IMG")[0];
  ok(img && img.src === "asset://localhost/pics/p.png", "local image cover");
  ok(cov("n0.md").classList.contains("mod-contain") && img.style.objectFit === "contain", "imageFit contain");
  eq(cov("n1.md").style.backgroundColor, "#ff8800", "hex = colour fill");
  ok(cov("n2.md").classList.contains("is-empty") && !cov("n2.md").children.length, "missing = blank cover");
  const ph = cov("n3.md").byClass("bases-image-blocked")[0];
  ok(ph && ph.dataset.blocked === "remote" && !ph.textContent, "remote = inert empty placeholder");
  ok(!cov("n4.md").style.backgroundColor && cov("n4.md").classList.contains("is-empty"), "a non-hex colour value is never written into style");
  const imgs = view.all(e => e.tagName === "IMG");
  ok(imgs.every(i => !/^(https?:)?\/\//i.test(i.src || "")), "no remote src before consent");
  eq(view.querySelectorAll('.bases-image-blocked[data-blocked="remote"]').length, 2, "census selector finds the remote placeholders");
  c.destroy();
});

await test("flow: a group heading spans the row and the next card starts a new row", async () => {
  const be = backend(12, { groups: [0, 6] });
  const host = new El("div");
  const c = C.create(host, { fetch: async (a, b) => be.q(a, b) });
  const view = host.children[0]; view.clientHeight = 3000;
  c.set(be.q(0, 12)); await settle();
  const g = c.geometry(), box = view.byClass("bases-cards-container")[0];
  const hs = box.byClass("bases-group-heading").filter(n => !n.hidden);
  eq(hs.length, 2, "two headings");
  eq(hs.map(h => h.byClass("bases-group-value")[0].textContent).sort(), ["g0", "g6"]);
  const at = p => ty(box.children.find(n => n.dataset.path === p));
  eq(at("n1.md"), [12, 12 + g.groupH], "first card under the heading");
  eq(at("n5.md")[1], 12 + g.groupH + g.itemH + 12, "fifth card wraps (" + g.cols + " cols)");
  const h2 = ty(hs.find(h => h.byClass("bases-group-value")[0].textContent === "g6"));
  eq(h2[1], 12 + g.groupH + 2 * (g.itemH + 12), "second heading after two card rows");
  eq(at("n7.md"), [12, h2[1] + g.groupH], "a group starts a new row");
  eq(FL.span(FL.blocks(12, [[0, "g"], [6, "g"]], g).list, g, 0, 10).length, 2);
  c.destroy();
});

await test("list: stock DOM, bullet, separator, missing left out, number / none markers, indent (UI-30)", async () => {
  const mk = lay => { const be = backend(8, { type: "list", layout: lay }); const host = new El("div"); const opened = [];
    const l = L.create(host, { fetch: async (a, b) => be.q(a, b), onLink: p => opened.push(p) }); host.children[0].clientHeight = 1000; l.set(be.q(0, 8)); return { l, view: host.children[0], opened }; };
  let { l, view, opened } = mk({});
  await settle();
  ok(view.classList.contains("bases-list-view"), "view class");
  const cont = view.byClass("bases-list-container")[0];
  ok(cont && cont.classList.contains("show-indentation-guide"), "bases-list-container.show-indentation-guide");
  const item = p => view.byClass("bases-list-item").find(n => n.dataset.path === p);
  const it0 = item("n0.md");
  ok(it0.byClass("bases-list-item-properties").length === 1, "item properties");
  ok(it0.byClass("list-bullet").length === 1, "bullet marker");
  eq(it0.byClass("bases-list-separator").map(s => s.textContent), [", ", ", "], "separators");
  eq(it0.byClass("bases-list-property").length, 3);
  eq(item("n3.md").byClass("bases-list-property").length, 2, "missing value left out");
  const a = it0.all(e => e.tagName === "A")[0];
  ok(a && a.classList.contains("internal-link"), "the note is a link");
  a.fire("click", {}); eq(opened, ["n0.md"]);
  eq(l.stats().rowH, 24, "one line per note");
  l.destroy();
  ({ l, view } = mk({ markers: "number", separator: " | " })); await settle();
  eq(item("n4.md").byClass("list-number")[0].textContent, "5.", "numbered");
  eq(item("n4.md").byClass("bases-list-separator")[0].textContent, " | ", "custom separator");
  l.destroy();
  ({ l, view } = mk({ markers: "none", indentProperties: true })); await settle();
  ok(!item("n0.md").byClass("list-bullet").length && !item("n0.md").byClass("list-number").length, "no marker");
  ok(item("n0.md").classList.contains("mod-indent") && !item("n0.md").byClass("bases-list-separator").length, "indent: one property per line");
  eq(l.stats().rowH, 3 * 24, "indent: fixed height = one line per property");
  l.destroy();
});

await test("bases.js: the renderer follows the view type (table -> cards -> list -> table)", async () => {
  let type = "cards";
  const be = { q: (a, b) => Object.assign(backend(30, { type }).q(a, b), { viewType: type }) };
  const inv = async (cmd, a) => {
    if (cmd === "bases_open") return { path: a.path, views: [], notices: [], error: null, handle: 7, defGen: 0 };
    if (cmd === "bases_query") return be.q(a.from, a.to);
    if (cmd === "bases_net_get") return { granted: false, allowed: false, remoteMedia: true };
    return null;
  };
  const B = F({ X: { ItemView }, app: { viewRegistry }, inv, table: T, cards: C, list: L });
  const v = new B.BasesView({});
  v.tableHost.clientHeight = 800;
  await v.setState({ file: "c.base" }); await settle();
  ok(v.table.el.classList.contains("bases-cards-view"), "cards view rendered");
  ok(v.tableHost.byClass("bases-cards-item").length > 0, "cards bound");
  eq(v.tableHost.byClass("bases-tbody").length, 0, "no table left behind");
  ok(/\[bases:c\.base,All,30,\d+,/.test(v.census()), "census token still built: " + v.census().slice(0, 60));
  type = "list"; await v.requery(true, false); await settle();
  ok(v.table.el.classList.contains("bases-list-view") && v.tableHost.byClass("bases-cards-view").length === 0, "list replaces cards");
  type = "table"; await v.requery(true, false); await settle();
  ok(v.tableHost.byClass("bases-tbody").length === 1 && v.tableHost.byClass("bases-list-view").length === 0, "table again");
  type = "kanban"; await v.requery(true, false); await settle();
  ok(v.table.el.classList.contains("bases-kanban-view") && v.tableHost.byClass("bases-tbody").length === 0, "kanban (P5a) gets the board");
  type = "table"; await v.requery(true, false); await settle();
  ok(v.tableHost.byClass("bases-tbody").length === 1 && v.tableHost.byClass("bases-kanban-view").length === 0, "board replaced by the table");
  await v.onClose();
});

await test("census [bsk:] (harness probe): view type, geometry, covers per kind, placeholders, 0 remote img, first in-view title centre", async () => {
  let type = "cards";
  const be = { q: (a, b) => Object.assign(backend(10, { type, image: "note.cover" }).q(a, b), { viewType: type }) };
  const inv = async (cmd, a) => {
    if (cmd === "bases_open") return { path: a.path, views: [], notices: [], error: null, handle: 7, defGen: 0 };
    if (cmd === "bases_query") return be.q(a.from, a.to);
    if (cmd === "bases_net_get") return { granted: false, allowed: false, remoteMedia: true };
    return null;
  };
  const B = F({ X: { ItemView }, app: { viewRegistry }, inv, table: T, cards: C, list: L, imgSrc: p => "asset://localhost/" + p });
  const v = new B.BasesView({});
  v.tableHost.clientHeight = 4000;
  await v.setState({ file: "k.base" }); await settle();
  const view = v.table.el; view.clientHeight = 4000; view.clientWidth = 924; if (view.children[1]) view.children[1].clientWidth = 924;
  await v.requery(true, false); await settle();
  // the title of the first in-view card publishes its centre (the harness clicks it)
  const p0 = v.table.visiblePaths()[0];
  ok(p0 === "n0.md", "first in-view card " + p0);
  const n0 = v.tableHost.byClass("bases-cards-item").find(n => n.dataset.path === p0);
  n0.byClass("mod-title")[0].byClass("bases-cards-line")[0].getBoundingClientRect = () => ({ x: 20, y: 100, width: 60, height: 20 });
  const k = (B.census().match(/\[bsk:k\.base\|[^\]]*\]/) || [""])[0];
  const m = /^\[bsk:k\.base\|vt=cards\|g=(\d+)x(\d+)x(\d+)x(\d+)\|cv=(\d+)\/(\d+)\/(\d+)\/(\d+)\|ttl=50,110\|ph=(\d+)\/0\/0\/0\|img=0\/(\d+)\]$/.exec(k);
  ok(m, "token shape " + k);
  ok(+m[1] >= 1 && +m[2] > 0 && +m[4] > 0 && +m[3] > +m[4], "geometry cols/w/h/cover " + k);
  const bound = v.tableHost.byClass("bases-cards-cover").length;
  eq(+m[5] + +m[6] + +m[7] + +m[8], bound, "every bound cover classified once");
  ok(+m[5] >= 1 && +m[6] >= 1 && +m[7] >= 1 && +m[8] >= 1, "img / fill / blank / blocked all present " + k);
  eq(+m[8], +m[9], "blocked covers = remote placeholders");
  eq(+m[10], +m[5], "every img is a local cover, none remote");
  ok(!/\[bemb:/.test(B.census()), "a leaf has no embed token");
  type = "list"; await v.requery(true, false); await settle();
  ok(/\[bsk:k\.base\|vt=list\|[^\]]*\|cv=0\/0\/0\/0\|/.test(B.census()), "list token " + B.census().slice(-160));
  type = "table"; await v.requery(true, false); await settle();
  ok(/\[bsk:k\.base\|vt=table\|[^\]]*\|ttl=-\|/.test(B.census()), "table token");
  await v.onClose();
  ok(!/\[bsk:/.test(B.census()), "closed: no token");
});
__done = true;
})().catch(e => { __fails.push("harness: " + e); __done = true; });
"###;

#[test]
fn bases_ui_cards_and_list_views() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&ctx);
    ctx.evaluate(STUB);
    if let Some(e) = ctx.exception() { panic!("stub: {}", e.to_str()); }
    for f in ["ui/plugins/bases-table.js", "ui/plugins/bases-cards.js", "ui/plugins/bases-list.js", "ui/plugins/bases-kanban.js", "ui/plugins/bases-toolbar.js", "ui/plugins/bases.js"] {
        ctx.evaluate(&read(f));
        if let Some(e) = ctx.exception() { panic!("{f} did not load: {}", e.to_str()); }
    }
    assert_eq!(ctx.evaluate("typeof window.__osBasesCards.create + typeof window.__osBasesList.create + typeof window.__osBasesFlow.flow").unwrap().to_str().as_str(), "functionfunctionfunction");
    ctx.evaluate(r#"class ItemView { constructor(leaf) { this.leaf = leaf; this.containerEl = new El("div"); this.contentEl = new El("div"); } }
const viewRegistry = { viewByType: {}, typeByExtension: {}, registerView(t, f) { this.viewByType[t] = f; }, unregisterView(t) { delete this.viewByType[t]; },
  isExtensionRegistered(e) { return e in this.typeByExtension; }, registerExtensions(es, t) { for (const e of es) this.typeByExtension[e] = t; },
  unregisterExtensions(es) { for (const e of es) delete this.typeByExtension[e]; }, getTypeByExtension(e) { return this.typeByExtension[e]; } };"#);
    if let Some(e) = ctx.exception() { panic!("prelude: {}", e.to_str()); }
    ctx.evaluate(FLOW_TESTS);
    if let Some(e) = ctx.exception() { panic!("tests: {}", e.to_str()); }
    for _ in 0..5000 {
        if ctx.evaluate("__done").unwrap().to_str().as_str() == "true" { break; }
        ctx.evaluate("__pump()");
    }
    let out = ctx.evaluate("JSON.stringify({ done: __done, n: __n, fails: __fails, log: __log.slice(-20) })").unwrap().to_str().to_string();
    eprintln!("{out}");
    assert!(out.contains("\"done\":true") && out.contains("\"fails\":[]") && out.contains("\"n\":7"), "{out}");
}

/* goal bases-p5: embeds (BASES-UI-32..35, FMT-43, SEM-19) — the table bound against a note scroller, the embed
   object in bases.js (fence via bases_open_src, file via bases_open, this = host, Edit this block, depth cut, toggle),
   and the JS fence scan that must count fences exactly as Rust's fence_span does */
const EMBED_TESTS: &str = r###"
var T = window.__osBasesTable, F = window.__osBasesFactory;
var __n = 0, __fails = [], __done = false;
const sleep = () => new Promise(r => setTimeout(r));
const settle = async () => { for (let i = 0; i < 8; i++) await sleep(); };
async function test(name, f) { try { await f(); __n++; } catch (e) { __fails.push(name + ": " + (e && e.message || e)); } }
function eq(a, b, m) { if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error((m || "") + " got " + JSON.stringify(a) + " want " + JSON.stringify(b)); }
function ok(c, m) { if (!c) throw new Error(m || "assertion failed"); }
const rect = (top, h) => () => ({ x: 0, y: top, top, left: 0, right: 800, bottom: top + h, width: 800, height: h });
function backend(total) {
  const q = (from, to) => {
    const f = Math.min(from, total), t = Math.min(Math.max(to, f), total, f + 1000), lines = [];
    for (let i = f; i < t; i++) lines.push({ k: "row", path: "n" + i + ".md", cells: [{ t: "link", v: "n" + i, path: "n" + i + ".md" }, { t: "text", v: String(i) }] });
    return { count: total, headers: ["file name", "n"], columns: ["file.name", "note.n"], formula: [false, false], widths: [null, null],
      total, from: f, lines, footer: null, view: "All", viewIx: 0, viewType: "table", missing: null, error: null };
  };
  return { q };
}
function mk(total) {
  const be = backend(total), log = [];
  const inv = async (cmd, a) => {
    log.push([cmd, a]);
    if (cmd === "bases_open" || cmd === "bases_open_src") { const m = { path: a.path, views: [{ name: "All", type: "table" }], notices: [], error: null, handle: a.handle || 40 + log.length, defGen: 0 }; if (a.from != null) m.q = be.q(a.from, a.to); return m; }
    if (cmd === "bases_query") { const q = be.q(a.from, a.to); q.view = a.view || "All"; return q; }
    if (cmd === "bases_close" || cmd === "bases_warm") return null;
    if (cmd === "bases_net_get") return { granted: false, allowed: false, remoteMedia: true };
    throw new Error("unexpected " + cmd);
  };
  const B = F({ X: { ItemView }, app: { viewRegistry }, inv, table: T });
  return { B, log, be };
}

(async () => {
await test("table in an embed: 5000 rows bound against the note scroller, <= 45 bound rows at every note scroll; off screen = none (UI-35, §4.6)", async () => {
  const be = backend(5000), sc = new El("div"), host = new El("div"), fetches = [];
  sc.getBoundingClientRect = rect(0, 1100);   // a tall note pane
  let s = 0;
  const t = T.create(host, { fetch: async (a, b) => { fetches.push([a, b]); return be.q(a, b); }, scroller: sc });
  const view = host.children[0], tbody = view.byClass("bases-tbody")[0];
  ok(view.classList.contains("is-embedded"), "embedded class (header not sticky, no inner scrollbar: bases.css)");
  tbody.getBoundingClientRect = () => rect(300 - s, 5000 * 30)();   // the embed starts 300 px down the note
  t.set(be.q(0, 120)); await settle();
  let maxDom = 0;
  for (const top of [0, 300, 1500, 40000, 149000, 151000, 60000, 0]) {
    s = top; sc.fire("scroll"); await settle();
    const st = t.stats(); maxDom = Math.max(maxDom, st.dom);
    ok(st.dom <= 45, "bound rows " + st.dom + " at note scroll " + top);
    const first = Math.max(0, Math.floor((top - 300) / 30));
    if (top < 300 + 5000 * 30 - 1100) ok(tbody.children.some(n => !n.hidden && n.dataset.path === "n" + first + ".md"), "row " + first + " bound at " + top);
  }
  ok(maxDom >= 30, "fills the note pane " + maxDom);
  eq(t.scrollTop(), 0, "the embed never scrolls itself");
  ok(fetches.every(([a, b]) => b - a <= 140), "windowed fetches " + JSON.stringify(fetches.slice(0, 4)));
  s = -200000; sc.fire("scroll"); await settle();   // the note scrolled far past the embed
  eq(t.stats().dom, 0, "an embed off screen binds no row");
  t.destroy();
  eq((sc.h.scroll || []).length >= 1, true);
});

await test("```base fence embed: bases_open_src(host, nth), this = host note, toolbar, Edit this block, census [bemb:], dispose closes (UI-32/33, FMT-43, SEM-19)", async () => {
  const { B, log } = mk(30);
  const hostEl = new El("div"), sc = new El("div"), edits = [];
  ok(B.embed.mount(hostEl, { fence: true, host: "n/h.md", nth: 1, scroller: sc }) === null, "Bases off: nothing mounted");
  eq(log.filter(l => /^bases_open/.test(l[0])).length, 0, "off: no open");
  await B.plugin.load(); await B.plugin.enable(); await settle();
  const off = B.embed.mount(hostEl, { fence: true, host: "n/h.md", nth: 1, scroller: sc, editBlock: () => edits.push(1) });
  await settle();
  const o = log.find(l => l[0] === "bases_open_src");
  ok(o && o[1].path === "n/h.md" && o[1].nth === 1, "opened from the note's fence " + JSON.stringify(o && o[1]));
  eq(log.filter(l => l[0] === "bases_open").length, 0, "never as a .base file");
  ok(hostEl.classList.contains("bases-embed") && hostEl.dataset.embed === "fence", "embed classes");
  ok(hostEl.byClass("bases-toolbar").length === 1 && hostEl.byClass("bases-toolbar-views-menu").length === 1 && hostEl.byClass("bases-toolbar-sort-menu").length === 1, "full toolbar");
  ok(hostEl.byClass("bases-tbody").length === 1, "rows rendered");
  await B.touched(); await settle(); for (let i = 0; i < 4; i++) await settle();
  const qs = log.filter(l => l[0] === "bases_query");
  ok(qs.length >= 1 && qs.every(q => q[1].this === "n/h.md"), "this = host note on every query " + JSON.stringify(qs.map(q => q[1].this)));
  const eb = hostEl.byClass("edit-block-button")[0];
  ok(eb && eb.getAttribute("aria-label") === "Edit this block", "Edit this block button");
  { const tb = hostEl.byClass("bases-toolbar")[0], k = tb ? tb.children : []; ok(eb.parentNode === tb && k[k.length - 1] === eb, "Edit this block is the toolbar's last item (stock e00: always shown after New, not a hover overlay)"); }
  eb.fire("mousedown"); eq(edits, [1], "Edit this block puts the caret into the fence (editor.js Ed.cbEditBlock)");
  eb.getBoundingClientRect = () => ({ x: 600, y: 40, width: 24, height: 24 });
  const c = B.census();
  ok(/\[bemb:fence\|n\/h\.md\|#1\|All\|30\|\d+\/\d+\|1\|ok\|/.test(c), "census " + c);
  ok(/\[bemb:fence\|[^\]]*\|tb=([\w-]+@\d+,\d+\/)*edit@612,52\|vt=table\|g=[^|]*\|cv=0\/0\/0\/0\|ttl=-\|ph=0\/0\/0\/0\|img=0\/0\]/.test(c), "census tb (Edit this block centre) + layout fields " + c);
  ok(!/\[bases:/.test(c) && !/\[btg:/.test(c), "an embed adds no leaf tokens");
  off();
  await settle();
  ok(log.some(l => l[0] === "bases_close"), "dispose releases the handle");
  eq(B.views.size, 0, "dispose leaves the live set");
  eq(B.census(), "", "nothing left in the census");
});

await test("![[x.base#View]] embed: bases_open(base), that view, this = embedding note; a fence-less file embed has no Edit button (UI-34, SEM-19)", async () => {
  const { B, log } = mk(12);
  await B.plugin.load(); await B.plugin.enable();
  const hostEl = new El("span");
  const off = B.embed.mount(hostEl, { host: "a.md", base: "d/x.base", view: "Mine", scroller: new El("div") });
  await settle();
  const o = log.find(l => l[0] === "bases_open");
  ok(o && o[1].path === "d/x.base" && o[1].view === "Mine", "opened the base with its view " + JSON.stringify(o && o[1]));
  ok(log.filter(l => l[0] === "bases_query").every(q => q[1].this === "a.md" && q[1].view === "Mine"), "this = embedding note, view kept");
  eq(hostEl.byClass("edit-block-button").length, 0, "no Edit this block on a file embed");
  ok(/\[bemb:file\|a\.md\|d\/x\.base\|/.test(B.census()), "census file token");
  // p5b: the view a mode switch keeps laid out (.vkeep) or a display:none host is not on screen -> no token, so the
  // census lists only the embed the user sees (reading's stale copy was read as the live-preview embed)
  El.prototype.closest = function (s) { return s === ".vkeep" ? hostEl : null; };
  ok(!/\[bemb:/.test(B.census()), "no [bemb:] token for an embed in a kept (.vkeep) view " + B.census());
  delete El.prototype.closest;
  El.prototype.getClientRects = function () { return []; };
  ok(!/\[bemb:/.test(B.census()), "no [bemb:] token for an unpainted (display:none) embed " + B.census());
  delete El.prototype.getClientRects;
  ok(/\[bemb:file\|a\.md\|d\/x\.base\|/.test(B.census()), "census file token back once shown");
  off();
});

await test("SEM-19: recursion cut at depth 5 — an empty block, no open, no error; depth 4 still renders", async () => {
  const { B, log } = mk(3);
  await B.plugin.load(); await B.plugin.enable();
  const chain = n => { let top = new El("div"), cur = top; for (let i = 0; i < n; i++) { const e = new El("div"); e.classList.add(i % 2 ? "markdown-embed" : "bases-embed"); cur.appendChild(e); cur = e; } const h = new El("div"); cur.appendChild(h); return h; };
  const deep = chain(5);
  const off = B.embed.mount(deep, { host: "a.md", base: "x.base", scroller: new El("div") });
  await settle();
  ok(typeof off === "function", "a dispose function");
  ok(deep.classList.contains("is-cut") && deep.dataset.depth === "6" && deep.children.length === 0, "cut: empty");
  eq(log.filter(l => /^bases_open/.test(l[0])).length, 0, "cut: nothing opened");
  eq(B.embed.cut(), 1);
  const d4 = chain(4);
  const off4 = B.embed.mount(d4, { host: "a.md", base: "x.base", scroller: new El("div") });
  await settle();
  eq(d4.dataset.depth, "5", "depth 5 renders");
  ok(!d4.classList.contains("is-cut") && log.some(l => l[0] === "bases_open"), "depth 5 opened");
  off4();
  ok(!__log.some(l => /^E /.test(l)), "no error logged " + JSON.stringify(__log.slice(-3)));
});

await test("fence scan = Rust fence_span (```/~~~, info exactly base, indent, unclosed stops)", async () => {
  const { B } = mk(1);
  const md = "intro line\r\n```js\r\nlet x = 1;\r\n```\r\n```base\r\nformulas:\r\n  me: 'this.file.basename'\r\n```\r\ntail ~~~ text\r\n~~~base\r\nviews: []\r\n~~~\r\n- item\r\n  ```base\r\n  views: []\r\n  ```\r\n```base x\r\nno\r\n```\r\n```base\r\nunclosed\r\n";
  const f = B.embed.fences(md);
  eq(f.map(x => x.line), [4, 9, 13], "fence lines");
  eq(f[0].src, "formulas:\n  me: 'this.file.basename'", "inner source");
  eq(f[2].src, "  views: []", "indented fence keeps its lines");
  eq(B.embed.fences("```base\n```").map(x => x.src), [""], "empty fence");
});

await test("disabled again: no new embed mounts", async () => {
  const { B } = mk(1);
  await B.plugin.load(); await B.plugin.enable(); await B.plugin.disable();
  eq(B.embed.mount(new El("div"), { host: "a.md", base: "x.base" }), null);
  eq(B.embed.on(), false);
});
__done = true;
})().catch(e => { __fails.push("harness: " + e); __done = true; });
"###;

#[test]
fn bases_ui_embeds() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&ctx);
    ctx.evaluate(STUB);
    if let Some(e) = ctx.exception() { panic!("stub: {}", e.to_str()); }
    for f in ["ui/plugins/bases-table.js", "ui/plugins/bases-cards.js", "ui/plugins/bases-list.js", "ui/plugins/bases-kanban.js", "ui/plugins/bases-toolbar.js", "ui/plugins/bases.js"] {
        ctx.evaluate(&read(f));
        if let Some(e) = ctx.exception() { panic!("{f} did not load: {}", e.to_str()); }
    }
    ctx.evaluate(r#"class ItemView { constructor(leaf) { this.leaf = leaf; this.containerEl = new El("div"); this.contentEl = new El("div"); } }
const viewRegistry = { viewByType: {}, typeByExtension: {}, registerView(t, f) { this.viewByType[t] = f; }, unregisterView(t) { delete this.viewByType[t]; },
  isExtensionRegistered(e) { return e in this.typeByExtension; }, registerExtensions(es, t) { for (const e of es) this.typeByExtension[e] = t; },
  unregisterExtensions(es) { for (const e of es) delete this.typeByExtension[e]; }, getTypeByExtension(e) { return this.typeByExtension[e]; } };"#);
    if let Some(e) = ctx.exception() { panic!("prelude: {}", e.to_str()); }
    ctx.evaluate(EMBED_TESTS);
    if let Some(e) = ctx.exception() { panic!("tests: {}", e.to_str()); }
    for _ in 0..5000 {
        if ctx.evaluate("__done").unwrap().to_str().as_str() == "true" { break; }
        ctx.evaluate("__pump()");
    }
    let out = ctx.evaluate("JSON.stringify({ done: __done, n: __n, fails: __fails, log: __log.slice(-20) })").unwrap().to_str().to_string();
    eprintln!("{out}");
    assert!(out.contains("\"done\":true") && out.contains("\"fails\":[]") && out.contains("\"n\":6"), "{out}");
}

/* goal bases-p5a: the Kanban board (bases-kanban.js) wired end to end in the page's own scripts over a fake vault:
   render + empty states (UI-49..51), the keyboard alternative (lift / choose / drop, Alt+Arrow, Ctrl+Z), the card
   drop through the P4 cell path (set / None = remove / "" column / 0 bytes / read-only / BOM+CRLF / editor buffer),
   a derived groupBy writes nothing, a folder drop = confirmed move + undo, a column move = moveGroup (groupOrder),
   column create = the D-6 popover with the column value and the first free name (SEM-25..30). */
const KANBAN_TESTS: &str = r###"
var F = window.__osBasesFactory, C = window.__osBasesCells, M = window.PropsModel;
var __n = 0, __fails = [], __done = false;
const sleep = () => new Promise(r => setTimeout(r));
const settle = async () => { for (let i = 0; i < 8; i++) await sleep(); };
async function test(name, f) { try { await f(); __n++; } catch (e) { __fails.push(name + ": " + (e && e.message || e)); } }
function eq(a, b, m) { if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error((m || "") + " got " + JSON.stringify(a) + " want " + JSON.stringify(b)); }
function ok(c, m) { if (!c) throw new Error(m || "assertion failed"); }
El.prototype.cloneNode = function () { const n = new El(this.tagName); n.className = this.className; return n; };

const A0 = "---\nstatus: todo\n# keep\nn: 1\n---\nbody\n";
const B0 = "---\nstatus: todo\nstatus: done\n---\nbad block\n";
const C0 = "---\nstatus: done\n---\nopen in an editor\n";
const E0 = "\uFEFF---\r\nstatus: todo\r\n---\r\nx\r\n";
let disk, calls, edits, news, renames, notices, cmDoc, cmDispatched, mode, renameOk;
const COLS = ["file.name", "note.status"];
function statusOf(t) {
  const m = /^status:[ \t]*(.*)$/m.exec(String(t).replace(/\r/g, ""));
  if (!m) return null;
  const v = m[1].trim();
  return v === '""' ? "" : v === "" ? null : v;
}
function board() {
  if (mode === "nogroupby" || mode === "nocolumns") return { state: mode, prop: null, key: null, drop: "none", columns: [] };
  const files = Object.keys(disk).filter(p => /\.md$/.test(p)).sort();
  const card = p => ({ path: p, cells: [{ t: "link", v: p.replace(/\.md$/, ""), path: p }, { t: "text", v: String(statusOf(disk[p]) == null ? "" : statusOf(disk[p])) }] });
  if (mode === "move") {
    const dir = p => p.includes("/") ? p.slice(0, p.lastIndexOf("/")) : "";
    const cols = [["root", "/", ""], ["Done", "Done", "Done"]].map(([key, label, value]) => {
      const cards = files.filter(p => dir(p) === value).map(card);
      return { key, label, value, count: cards.length, more: 0, cards };
    });
    return { state: "columns", prop: "file.folder", key: "file.folder", drop: "move", columns: cols };
  }
  const cols = [["none", "None", null], ["todo", "todo", "todo"], ["done", "done", "done"], ["blank", "", ""]].map(([key, label, value]) => {
    const cards = files.filter(p => statusOf(disk[p]) === value).map(card);
    return { key, label, value, count: cards.length, more: 0, cards };
  });
  return { state: "columns", prop: "note.status", key: "status", drop: mode === "none" ? "none" : "set", columns: cols };
}
function q() {
  const k = board(), n = k.columns.reduce((a, c) => a + c.count, 0);
  return { count: n, countText: n + " results", headers: ["file name", "status"], columns: COLS, formula: [false, false], widths: [null, null],
    total: n, from: 0, lines: [], footer: null, view: "All", viewIx: 0, viewType: "kanban", kanban: k, missing: null, error: null };
}
const inv = async (cmd, a) => {
  calls.push(cmd);
  if (cmd === "bases_open") return { path: a.path, views: [{ name: "All", type: "kanban" }], notices: [], error: null, handle: 4, defGen: 0 };
  if (cmd === "bases_query") return q();
  if (cmd === "bases_close" || cmd === "bases_warm") return null;
  if (cmd === "bases_net_get") return { granted: false, allowed: false, remoteMedia: true };
  if (cmd === "read_note") { const p = a.name + ".md"; if (!(p in disk)) throw new Error("not found"); return disk[p]; }
  if (cmd === "bases_cell") { const p = a.name + ".md"; if (disk[p] !== a.expect) throw "conflict"; if (a.content === a.expect) return { bytes: 0 }; disk[p] = a.content; return { bytes: a.content.length }; }
  if (cmd === "bases_edit") { edits.push(a.op); return { bytesWritten: 12, refused: null, dropped: null, error: null, def: null }; }
  if (cmd === "bases_view_conf") return { doc: { views: [{ type: "kanban", name: "All", groupBy: { property: "status" } }] }, viewIx: 0, view: "All", groups: [], props: [{ id: "note.status", name: "status", type: "text" }] };
  if (cmd === "bases_new_item") { news.push(JSON.parse(JSON.stringify(a))); return { folder: "", path: "Untitled 1.md", content: "" }; }
  throw new Error("unexpected " + cmd);
};
const cm = { state: { doc: { toString: () => cmDoc } }, dispatch(tr) { cmDispatched.push(tr); cmDoc = M.apply(cmDoc, tr.changes); } };
const B = F({ X: { ItemView }, app: { viewRegistry }, inv, cells: C,
  cms: p => (p === "c.md" ? [cm] : []), fileOf: p => p === "Untitled.md" || p in disk,
  rename: async (o, n) => { renames.push([o, n]); if (!renameOk || (n + ".md") in disk) return false; disk[n + ".md"] = disk[o + ".md"]; delete disk[o + ".md"]; return true; },
  notice: m => notices.push(m) });
let v;
async function fresh(m) {
  mode = m || "set"; renameOk = true;
  disk = { "a.md": A0, "b.md": B0, "c.md": C0, "e.md": E0 }; calls = []; edits = []; news = []; renames = []; notices = []; cmDoc = C0; cmDispatched = [];
  if (v) await v.onClose();
  for (const c of document.body.byClass("bases-kanban-move")) c.remove();
  for (const c of document.body.byClass("bases-toolbar-menu")) c.remove();
  v = B.plugin.views.bases({ detach: async () => {}, updateHeader() {} });
  v.tableHost.clientHeight = 600;
  await v.setState({ file: "t.base" });
  await settle();
}
const boxEl = () => v.tableHost.byClass("bases-kanban-container")[0];
const colEls = () => boxEl().byClass("bases-kanban-column");
const cardEl = p => boxEl().byClass("bases-kanban-card").find(n => n.dataset.path === p);
const colOf = p => { const c = cardEl(p); return c ? +c.dataset.col : -1; };
const key = async (target, k, extra) => { boxEl().fire("keydown", Object.assign({ key: k, target }, extra || {})); await settle(); };
const writes = () => calls.filter(c => c === "bases_cell").length;
const colData = i => v.table.board().data[i];

(async () => {
await test("UI-49/UI-50/UI-53 board: kanban renderer, stock DOM, columns in order with counts, cards with title + value lines, + and New per column, [bkb:] token", async () => {
  await fresh();
  eq(v.kind, "kanban", "renderer follows the view type");
  ok(v.table.el.classList.contains("bases-kanban-view"), "bases-kanban-view");
  eq(colEls().map(c => c.byClass("bases-group-value")[0].textContent), ["None", "todo", "done", ""], "columns = groups in order");
  eq(colEls().map(c => c.byClass("bases-kanban-column-count")[0].textContent), ["0", "3", "1", "0"], "column counts");
  eq(colEls()[1].byClass("bases-kanban-card").map(n => n.dataset.path), ["a.md", "b.md", "e.md"], "cards follow the order");
  const a = cardEl("a.md");
  ok(a.byClass("mod-title").length === 1 && a.byClass("bases-kanban-card-property").length === 2, "title + one property line");
  eq(a.byClass("bases-kanban-card-label")[0].textContent, "status", "label line");
  ok(colEls().every(c => c.byClass("bases-kanban-column-create").length === 1 && c.byClass("bases-kanban-column-footer")[0].byClass("text-icon-button").length === 1), "+ and New on every column");
  eq(colEls()[3].byClass("bases-kanban-column-header")[0].getAttribute("aria-label"), "(empty)", "a blank column is still named");
  eq(v.tableHost.byClass("bases-tbody").length, 0, "no table");
  ok(/\[bkb:t\.base\|st=columns\|dk=set\|c=None:0@-;todo:3@-;done:1@-;\(blank\):0@-\|/.test(B.census()), "census token: " + B.census());
});

await test("UI-51 empty states: no groupBy = Add columns / Choose property; no visible column = No columns / Edit groups", async () => {
  await fresh("nogroupby");
  let ph = v.tableHost.byClass("bases-kanban-placeholder")[0];
  ok(ph, "placeholder shown");
  eq(ph.byClass("bases-kanban-placeholder-title")[0].textContent, "Add columns");
  eq(ph.byClass("text-button-label")[0].textContent, "Choose property");
  eq(colEls().length, 0, "no columns");
  ok(/st=nogroupby/.test(B.census()), "census state");
  mode = "nocolumns"; await v.requery(true, false); await settle();
  ph = v.tableHost.byClass("bases-kanban-placeholder")[0];
  eq(ph.byClass("bases-kanban-placeholder-title")[0].textContent, "No columns");
  eq(ph.byClass("text-button-label")[0].textContent, "Edit groups...");
  ok(boxEl().classList.contains("is-empty"), "is-empty");
});

await test("UI-52 keyboard: Space lifts, Right chooses, Enter drops = ONE line written (status: done); Escape cancels; Ctrl+Z undoes", async () => {
  await fresh();
  await key(cardEl("a.md"), " ");
  ok(cardEl("a.md").classList.contains("is-lifted"), "lifted");
  ok(/^Picked up a\./.test(boxEl().parentNode.byClass("bases-kanban-live")[0].textContent), "announced");
  await key(cardEl("a.md"), "Escape");
  ok(!cardEl("a.md").classList.contains("is-lifted") && writes() === 0, "Escape: nothing written");
  await key(cardEl("a.md"), " ");
  await key(cardEl("a.md"), "ArrowRight");
  ok(/lf=a@2/.test(B.census()), "target column 2: " + B.census());
  ok(colEls()[2].classList.contains("is-drop-target"), "target marked");
  await key(cardEl("a.md"), "Enter");
  eq(disk["a.md"], A0.replace("status: todo", "status: done"), "only the key line changed");
  eq(writes(), 1, "one write");
  eq(colOf("a.md"), 2, "the card is in the done column after the requery");
  ok(/n=1\/0\/0\/0\/0\/0\/0\|last=ok/.test(B.census()), "census counters: " + B.census());
  await key(cardEl("a.md"), "z", { ctrlKey: true });
  eq(disk["a.md"], A0, "Ctrl+Z restores the bytes");
  eq(colOf("a.md"), 1, "back in todo");
});

await test("SEM-27 drop = the P4 cell path: None removes the key, \"\" column writes key: \"\", same value 0 bytes, invalid YAML read-only, BOM/CRLF kept, open note = editor buffer + undo", async () => {
  await fresh();
  await key(cardEl("a.md"), "ArrowLeft", { altKey: true });
  eq(disk["a.md"], "---\n# keep\nn: 1\n---\nbody\n", "None column: the key removed, the comment kept");
  eq(colOf("a.md"), 0, "Alt+Left moved it at once");
  await v.kanbanDrop("a.md", colData(0), colData(3));
  eq(statusOf(disk["a.md"]), "", "blank column");
  ok(/status: ""/.test(disk["a.md"]), "written as an empty string, not null: " + JSON.stringify(disk["a.md"]));
  const w = writes();
  await v.kanbanDrop("e.md", colData(1), { value: "todo" });
  eq(writes(), w, "same value: no write (0 bytes)");
  await v.kanbanDrop("e.md", colData(1), colData(2));
  eq(disk["e.md"], "\uFEFF---\r\nstatus: done\r\n---\r\nx\r\n", "BOM and CRLF kept");
  await v.kanbanDrop("b.md", colData(1), colData(2));
  eq(disk["b.md"], B0, "invalid frontmatter: nothing written");
  ok(notices.length >= 1, "read-only reason shown");
  const w2 = writes();
  await v.kanbanDrop("c.md", colData(2), colData(1));
  eq(writes(), w2, "open note: no disk write");
  eq(cmDispatched.length, 1, "one editor change");
  eq(cmDoc, C0.replace("status: done", "status: todo"), "the editor buffer holds the drop");
  ok(await v.kanbanUndo(), "undo");
  eq(cmDoc, C0, "undo through the editor");
});

await test("SEM-28 derived groupBy: a drop writes nothing and says so", async () => {
  await fresh("none");
  await key(cardEl("a.md"), "ArrowRight", { altKey: true });
  eq(writes(), 0, "nothing written");
  eq(disk["a.md"], A0);
  ok(notices.some(n => /computed property/.test(n)), "notice");
  ok(/last=none/.test(B.census()), "census last=none");
});

await test("SEM-28 folder groupBy: the drop asks (Cancel = nothing), Move renames through the app path, an existing name is refused, Ctrl+Z moves it back", async () => {
  await fresh("move");
  const prompt = () => document.body.byClass("bases-kanban-move")[0];
  await key(cardEl("a.md"), "ArrowRight", { altKey: true });
  ok(prompt(), "confirm prompt");
  eq(prompt().byClass("modal-content")[0].textContent, "Move \"a\" to \"Done\"?");
  prompt().byClass("mod-cancel")[0].fire("click"); await settle();
  ok(!prompt() && renames.length === 0, "Cancel: no move");
  await key(cardEl("a.md"), "ArrowRight", { altKey: true });
  prompt().byClass("mod-cta")[0].fire("click"); await settle();
  eq(renames, [["a", "Done/a"]], "moved through rename");
  ok("Done/a.md" in disk && !("a.md" in disk), "file moved");
  eq(colOf("Done/a.md"), 1, "card in the Done column");
  await key(cardEl("Done/a.md"), "z", { ctrlKey: true });
  eq(renames[1], ["Done/a", "a"], "Ctrl+Z moves it back");
  ok("a.md" in disk, "back");
  disk["Done/b.md"] = "x";
  await key(cardEl("b.md"), "ArrowRight", { altKey: true });
  prompt().byClass("mod-cta")[0].fire("click"); await settle();
  eq(disk["b.md"], B0, "existing name: refused, nothing overwritten");
  eq(disk["Done/b.md"], "x");
  ok(/last=refused/.test(B.census()), "refused counted: " + B.census());
});

await test("SEM-29/30 column move = moveGroup (groupOrder); + opens the New popover with the column value and the first free name", async () => {
  await fresh();
  const h = colEls()[1].byClass("bases-kanban-column-header")[0];
  await key(h, "ArrowRight", { altKey: true });
  eq(edits, [{ kind: "moveGroup", view: { index: 0, name: "All" }, key: "todo", shown: ["none", "todo", "done", "blank"], before: "blank" }], "one moveGroup op");
  await key(colEls()[0].byClass("bases-kanban-column-header")[0], "ArrowLeft", { altKey: true });
  eq(edits.length, 1, "first column cannot move left: nothing written");
  colEls()[2].byClass("bases-kanban-column-create")[0].fire("click"); await settle();
  eq(news.length, 1, "plan asked");
  eq(news[0].column, { v: "done" }, "the column value goes with it");
  const menu = document.body.byClass("bases-new-item")[0];
  ok(menu, "New popover open");
  eq(menu.all(e => e.tagName === "INPUT")[0].value, "Untitled 1", "first free name");
  for (const c of document.body.byClass("bases-toolbar-menu")) c.remove();
  colEls()[0].byClass("bases-kanban-column-footer")[0].byClass("text-icon-button")[0].fire("click"); await settle();
  eq(news[news.length - 1].column, { v: null }, "the None column: no value");
});
__done = true;
})().catch(e => { __fails.push("harness: " + e); __done = true; });
"###;

#[test]
fn bases_ui_kanban_board() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&ctx);
    ctx.evaluate(STUB);
    if let Some(e) = ctx.exception() { panic!("stub: {}", e.to_str()); }
    ctx.evaluate(CELL_STUB);
    if let Some(e) = ctx.exception() { panic!("cell stub: {}", e.to_str()); }
    for f in ["ui/props-model.js", "ui/props.js", "ui/plugins/bases-table.js", "ui/plugins/bases-cards.js", "ui/plugins/bases-list.js", "ui/plugins/bases-kanban.js",
        "ui/plugins/bases-toolbar.js", "ui/plugins/bases-cells.js", "ui/plugins/bases.js"] {
        ctx.evaluate(&read(f));
        if let Some(e) = ctx.exception() { panic!("{f} did not load: {}", e.to_str()); }
    }
    assert_eq!(ctx.evaluate("typeof window.__osBasesKanban.create").unwrap().to_str().as_str(), "function");
    ctx.evaluate(r#"class ItemView { constructor(leaf) { this.leaf = leaf; this.containerEl = new El("div"); this.contentEl = new El("div"); } }
const viewRegistry = { viewByType: {}, typeByExtension: {}, registerView(t, f) { this.viewByType[t] = f; }, unregisterView(t) { delete this.viewByType[t]; },
  isExtensionRegistered(e) { return e in this.typeByExtension; }, registerExtensions(es, t) { for (const e of es) this.typeByExtension[e] = t; },
  unregisterExtensions(es) { for (const e of es) delete this.typeByExtension[e]; }, getTypeByExtension(e) { return this.typeByExtension[e]; } };"#);
    if let Some(e) = ctx.exception() { panic!("prelude: {}", e.to_str()); }
    ctx.evaluate(KANBAN_TESTS);
    if let Some(e) = ctx.exception() { panic!("tests: {}", e.to_str()); }
    for _ in 0..8000 {
        if ctx.evaluate("__done").unwrap().to_str().as_str() == "true" { break; }
        ctx.evaluate("__pump()");
    }
    let out = ctx.evaluate("JSON.stringify({ done: __done, n: __n, fails: __fails, log: __log.slice(-20) })").unwrap().to_str().to_string();
    eprintln!("{out}");
    assert!(out.contains("\"done\":true") && out.contains("\"fails\":[]") && out.contains("\"n\":7"), "{out}");
}
