// SPDX-License-Identifier: GPL-3.0-or-later
//! goal icon-registry: unit tests for THE icon registry (ui/icons.js: the frozen Lucide 1.70.0 table,
//! its aliases and wrappers) and the plugin icon API that reads it (ui/plugins/api-functions.js
//! "fns:icons": setIcon getIcon addIcon removeIcon getIconIds). Both files are loaded as the page loads
//! them (classic scripts, one shared global) into JavaScriptCore with a minimal DOM stub and a fetch that
//! throws, like tests/menuicons.rs; no new crate. Geometry parity with callout.rs is
//! src/callout.rs `mod icon_parity`.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn root() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..") }

fn read(rel: &str) -> String { std::fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}")) }

/* the DOM stub: just enough for setIcon/getIcon/menuIconEl (innerHTML -> a firstElementChild that
   records the svg), a DOMParser for icons.js's load-time SVG_PARSER, and a counting fetch that throws. */
const STUB: &str = r###"
var __fetched = 0;
function __el(tag) {
  const e = {
    tagName: tag, className: "", dataset: {}, _html: "", children: [],
    classList: { _s: new Set(), add(c) { this._s.add(c); }, contains(c) { return this._s.has(c); } },
    get innerHTML() { return this._html; },
    set innerHTML(v) {
      this._html = String(v);
      const m = /^<svg\b[^>]*>/.exec(this._html);
      this.firstElementChild = m ? Object.assign(__el("svg"), { outerHTML: this._html, _open: m[0] }) : null;
    },
    get textContent() { return this._html.replace(/<[^>]*>/g, ""); },
    firstElementChild: null,
    appendChild(c) { this.children.push(c); return c; },
  };
  return e;
}
var window = globalThis;
var document = { createElement: __el, querySelector: () => null };
globalThis.DOMParser = function () { this.parseFromString = s => ({ documentElement: Object.assign(__el("svg"), { outerHTML: s }) }); };
globalThis.fetch = function () { __fetched++; throw new Error("no network in unit tests"); };
"###;

/* the cases. Each t() records "ok <name>" or "FAIL <name>: <why>"; the script's value is the report. */
const CASES: &str = r###"
(function () {
const R = { LUCIDE, LUCIDE_ALIAS, lucideBody, lucideIcon, svgIcon, menuIcon, menuIconEl, menuIconName,
  MENU_ICON, SNAV_ICON, SNAV_ICON_PLUGIN };
const K = { host: {}, be: {} };
window.__osApiParts["fns:icons"](K);
const el = __el, out = [];
function t(name, fn) {
  try { fn(); out.push("ok   " + name); }
  catch (e) { out.push("FAIL " + name + ": " + (e && e.message || e)); }
}
function eq(a, b, m) { if (a !== b) throw new Error((m || "") + " expected " + JSON.stringify(b) + " got " + JSON.stringify(a)); }
function ok(c, m) { if (!c) throw new Error(m || "assertion failed"); }

/* the PUBLIC plugin icon names api-functions.js served before the registry move (its ICONS keys at the
   pr619 merge). Every one must still resolve to a real glyph, never the neutral fallback square. */
const LEGACY_PLUGIN_NAMES = [
  "dice", "calendar", "calendar-days", "calendar-range", "plus", "plus-circle", "x", "cross", "check", "trash",
  "trash-2", "pencil", "settings", "gear", "search", "chevron-down", "chevron-up", "chevron-right",
  "chevron-left", "arrow-up", "arrow-down", "file", "file-text", "folder", "star", "info", "command",
  "terminal", "more-vertical", "more-horizontal", "grip-vertical", "eye", "eye-off", "zap", "link",
  "refresh-cw", "filter", "copy", "external-link", "image", "palette", "minus", "minus-circle",
  "arrow-up-circle", "upload", "download", "undo", "go-to-file", "save", "presentation", "maximize-2",
  "minimize-2", "circle-plus", "square-pen", "rotate-ccw", "monitor-play", "layout-dashboard", "file-code",
  "book-open-text", "swatch-book", "locate-fixed", "hash", "file-output", "copy-plus", "clipboard-copy",
  "book-open", "bookmark", "camera", "code-xml", "crop", "file-audio", "file-code-2", "file-code-corner",
  "file-input", "file-plus", "file-symlink", "ghost", "github", "glasses", "globe", "graduation-cap", "heart",
  "image-down", "layout-template", "maximize", "megaphone", "minimize", "monitor-cog", "pen-line", "scan",
  "sigma", "text-select", "twitter", "youtube", "arrow-up-right", "clipboard-paste", "clipboard-type", "diff",
  "file-x", "git-pull-request", "history", "scissors", "text-cursor", "circle-check", "document", "checkmark",
  "check-in-circle", "reset", "alert-circle", "git-branch", "git-commit", "pause-circle",
];
const ALLOWED_TAG = /^(path|circle|rect|line|polyline|polygon|ellipse)$/;
const ALLOWED_ATTR = /^(d|cx|cy|r|rx|ry|x|y|x1|x2|y1|y2|width|height|points|fill)$/;   // fill: Lucide's currentColor dots
const fallback = (() => { const d = el("div"); K.setIcon(d, "zz-definitely-unknown"); return d.innerHTML; })();

t("the vendored table: 228 Lucide 1.70.0 glyphs + 13 legacy aliases (update with the table)", () => {
  eq(Object.keys(R.LUCIDE).length, 228, "LUCIDE rows");
  eq(Object.keys(R.LUCIDE_ALIAS).length, 13, "LUCIDE_ALIAS rows");
});

t("the tables are frozen (no runtime mutation of geometry)", () => {
  ok(Object.isFrozen(R.LUCIDE), "LUCIDE not frozen");
  ok(Object.isFrozen(R.LUCIDE_ALIAS), "LUCIDE_ALIAS not frozen");
  ok(Object.isFrozen(R.MENU_ICON) && Object.isFrozen(R.SNAV_ICON), "MENU_ICON/SNAV_ICON not frozen");
  const before = R.LUCIDE["x"];
  try { R.LUCIDE["x"] = "<script>"; } catch (_) {}
  try { R.LUCIDE["evil"] = "<script>"; } catch (_) {}
  eq(R.LUCIDE["x"], before, "x changed");
  ok(!("evil" in R.LUCIDE), "new key added");
});

t("every body is inert SVG geometry only (allow-listed tags + attrs, no quotes/markup outside attrs, no gaps)", () => {
  for (const k of Object.keys(R.LUCIDE)) {
    const b = R.LUCIDE[k];
    ok(typeof b === "string" && b.length > 0, k + " empty");
    ok(!/>\s+</.test(b), k + " whitespace between elements (text nodes in menu rows)");
    ok(b.indexOf("'") < 0 && b.indexOf("`") < 0, k + " embedded quote");
    const rest = b.replace(/<([a-z]+)((?:\s+[a-z0-9]+="[^"<>]*")*)\s*\/>/g, (_, tag, attrs) => {
      ok(ALLOWED_TAG.test(tag), k + " tag " + tag);
      for (const a of attrs.match(/[a-z0-9]+(?==)/g) || []) ok(ALLOWED_ATTR.test(a), k + " attr " + a);
      return "";
    });
    eq(rest, "", k + " has non-element residue");
  }
});

t("aliases resolve to existing entries; an alias beats a same-named glyph (cross = x); own-property only", () => {
  for (const [a, target] of Object.entries(R.LUCIDE_ALIAS)) ok(target in R.LUCIDE, a + " -> missing " + target);
  eq(R.lucideBody("cross"), R.LUCIDE["x"], "cross");
  eq(R.lucideBody("lucide-cross"), R.LUCIDE["x"], "lucide-cross");
  eq(R.lucideBody("checkmark"), R.LUCIDE["check"], "checkmark");
  eq(R.lucideBody("nope-not-an-icon"), "", "unknown");
  eq(R.lucideBody("__proto__"), "", "__proto__");
  eq(R.lucideBody("constructor"), "", "constructor");
  eq(R.lucideBody(null), "", "null");
});

t("every MENU_ICON / SNAV_ICON public name still draws a glyph", () => {
  for (const [key, name] of Object.entries(R.MENU_ICON)) ok(R.lucideBody(name), "menu " + key + " -> " + name);
  for (const [pane, id] of Object.entries(R.SNAV_ICON)) ok(R.lucideBody(id), "snav " + pane + " -> " + id);
  ok(R.lucideBody(R.SNAV_ICON_PLUGIN), "SNAV_ICON_PLUGIN");
});

t("menu wrapper: fixed box/stroke, public class, unknown key renders nothing, row text stays bare", () => {
  const key = Object.keys(R.MENU_ICON)[0], name = R.menuIconName(key).replace(/^lucide-/, "");
  const s = R.menuIcon(key);
  ok(s.startsWith("<svg ") && s.endsWith("</svg>"), "shape");
  ok(s.includes('width="16"') && s.includes('stroke-width="1.75"'), "box/stroke");
  ok(s.includes("lucide-" + name) && s.includes("os-lucide-icon"), "classes");
  eq(R.menuIcon("no-such-row-key"), "", "unknown key");
  eq(R.lucideIcon("no-such-icon"), "", "unknown icon");
  eq(R.menuIconEl(key).textContent, "", "menuIconEl text");
});

t("plugin API: every legacy built-in name resolves to a registry glyph, never the fallback square", () => {
  const ids = new Set(K.getIconIds());
  for (const name of LEGACY_PLUGIN_NAMES) {
    ok(ids.has(name), "getIconIds lost " + name);
    const d = el("div"); K.setIcon(d, name);
    ok(d.innerHTML && d.innerHTML !== fallback, name + " draws the fallback");
    ok(d.innerHTML.includes(R.lucideBody(name)), name + " geometry not from the registry");
    eq(d.firstElementChild.dataset.icon, name, name + " data-icon");
    ok(d.firstElementChild.classList.contains("svg-icon"), name + " svg-icon class");
  }
  eq(K.getIconIds().length, LEGACY_PLUGIN_NAMES.length, "getIconIds is exactly the legacy list");
});

t("plugin API: callout-only names (flame, bug) now resolve to their Lucide glyph instead of the fallback square", () => {
  for (const name of ["flame", "bug", "lucide-flame", "lucide-bug"]) {
    const d = el("div"); K.setIcon(d, name);
    ok(d.innerHTML !== fallback, name + " draws the fallback");
    ok(d.innerHTML.includes(R.LUCIDE[name.replace(/^lucide-/, "")]), name + " geometry not from the registry");
    ok(d.innerHTML.includes('width="16"') && d.innerHTML.includes('stroke-width="1.75"'), name + " not the shared menu wrapper");
  }
});

t("plugin API: lucide- prefix accepted; unknown name -> neutral square, still an svg", () => {
  const a = el("div"), b = el("div");
  K.setIcon(a, "lucide-trash-2"); K.setIcon(b, "trash-2");
  ok(a.innerHTML.includes(R.LUCIDE["trash-2"]) && b.innerHTML.includes(R.LUCIDE["trash-2"]), "prefix");
  const u = el("div"); K.setIcon(u, "zz-unknown");
  ok(/^<svg\b/.test(u.innerHTML), "fallback is an svg");
  ok(u.innerHTML.includes('<rect x="4" y="4" width="16" height="16" rx="3"/>'), "fallback is the neutral square");
  ok(K.getIcon("zz-unknown"), "getIcon returns an element for unknown");
  K.setIcon(null, "x");
});

t("plugin API: addIcon/removeIcon round-trip, 100x100 wrapper, listed after built-ins", () => {
  const ids0 = K.getIconIds();
  K.addIcon("my-plugin-glyph", '<circle cx="50" cy="50" r="40"/>');
  const d = el("div"); K.setIcon(d, "my-plugin-glyph");
  ok(d.innerHTML.includes('viewBox="0 0 100 100"') && d.innerHTML.includes('<circle cx="50" cy="50" r="40"/>'), "custom svg");
  const ids1 = K.getIconIds();
  eq(ids1.length, ids0.length + 1, "id count");
  eq(ids1[ids1.length - 1], "my-plugin-glyph", "custom listed last");
  K.removeIcon("my-plugin-glyph");
  eq(K.getIconIds().length, ids0.length, "removed");
});

/* addIcon over a BUILT-IN name: pinned to the pre-move behaviour (custom.has() first, so the plugin's glyph
   shadows the built-in and removeIcon restores it). Built-in geometry is never mutated. */
t("plugin API: addIcon on a built-in name shadows it; removeIcon restores; registry untouched", () => {
  const orig = R.LUCIDE["x"];
  K.addIcon("x", '<rect x="0" y="0" width="100" height="100"/>');
  const d = el("div"); K.setIcon(d, "x");
  ok(d.innerHTML.includes('viewBox="0 0 100 100"'), "custom shadows built-in");
  eq(R.LUCIDE["x"], orig, "frozen table changed");
  K.removeIcon("x");
  const e = el("div"); K.setIcon(e, "x");
  ok(e.innerHTML.includes(orig), "built-in restored");
});

t("addIcon input is passed through as before (String(svg), no sanitising added or removed)", () => {
  K.addIcon(42, 7);
  const d = el("div"); K.setIcon(d, "42");
  ok(d.innerHTML.includes(">7</svg>"), "String() coercion kept");
  K.removeIcon(42);
});

t("no network at runtime", () => { eq(__fetched, 0, "fetch calls"); });

return out.join("\n");
})()
"###;

#[test]
fn icon_registry_and_plugin_icon_api() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    ctx.evaluate(STUB);
    if let Some(e) = ctx.exception() { panic!("DOM stub did not load: {}", e.to_str()); }
    ctx.evaluate(&read("ui/icons.js"));
    if let Some(e) = ctx.exception() { panic!("ui/icons.js did not load: {}", e.to_str()); }
    ctx.evaluate(&read("ui/plugins/api-functions.js"));
    if let Some(e) = ctx.exception() { panic!("ui/plugins/api-functions.js did not load: {}", e.to_str()); }

    let report = match ctx.evaluate(CASES) { Some(v) => v.to_str().to_string(), None => String::new() };
    if let Some(e) = ctx.exception() { panic!("icon registry cases threw: {}\n{report}", e.to_str()); }
    println!("{report}");
    let cases = report.lines().count();
    assert_eq!(cases, 13, "expected 13 cases, got {cases}:\n{report}");
    let failed: Vec<&str> = report.lines().filter(|l| l.starts_with("FAIL")).collect();
    assert!(failed.is_empty(), "{} of {cases} icon registry cases failed:\n{}", failed.len(), failed.join("\n"));
}
