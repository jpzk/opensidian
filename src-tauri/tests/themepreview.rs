// SPDX-License-Identifier: GPL-3.0-or-later
//! #769: the command palette previews a theme while the arrows move through its "Use theme: <name>" rows.
//!
//! Runs the REAL theme selection block out of ui/main.js (THEMESEL-BEGIN .. THEMESEL-END) and the palette's
//! mdThemeFollow in JavaScriptCore, same setup as tests/colorsync.rs (no new crate). The backend is a stub whose
//! answers the rows release one by one, the timer a stub the rows fire by hand, so late answers are exact. Rows:
//!   a preview paints and writes nothing; Escape goes back; a pick writes once and never shows the old theme between;
//!   a held arrow loads only the last theme; a late answer of an older theme never paints; a refused write goes back;
//!   typing alone starts nothing; a row that is no theme and another modal go back.
//! The live proof (keys, pixels, appearance.json bytes) is harness phase themepreview.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

#[path = "support/i18n_en.rs"]
mod i18n_en;

fn cut(js: &str, a: &str, b: &str) -> String {
    let i = js.find(a).unwrap_or_else(|| panic!("no {a} in ui/main.js"));
    let j = js[i..].find(b).unwrap_or_else(|| panic!("no {b} after {a} in ui/main.js")) + i;
    js[i..j].to_string()
}

const STUBS: &str = r#"
var vaultThemesScan = { listed: ["A", "B", "C"], excluded: [] }, vaultTheme = "A", vaultBridgeAliases = 0, state = null;
var effTheme = () => vaultThemesScan.listed.includes(vaultTheme) ? vaultTheme : "";
var says = [], say = m => says.push(m), renderThemeCtl = () => {}, armCssReload = () => {}, updateTitle = () => {};
var els = {}, head = { insertBefore(e) { els[e.id] = e; }, querySelector() { return null; } };
var document = { documentElement: { dataset: {} }, head, getElementById: i => els[i] || null,
  createElement: () => ({ id: "", textContent: "", remove() { delete els[this.id]; } }) };
var painted = [], gen = 0, vthemeMark = n => { painted.push(n || "-"); document.documentElement.dataset.vtheme = (++gen) + ":" + n; };
var timer = null, setTimeout = f => { timer = f; return 1; }, clearTimeout = () => { timer = null; };
var fire = () => { const f = timer; timer = null; if (f) f(); };
var calls = [], open = [], inv = (cmd, a) => { calls.push(cmd + ":" + a.name); return new Promise((ok, no) => open.push({ k: cmd + ":" + a.name, ok, no })); };
var modalKind = null, mdItems = [], mdSel = 0;
"#;

const CHECKS: &str = r#"
var OUT = [], DONE = "";
(async function () {
  const eq = (tag, got, want) => { if (String(got) !== String(want)) OUT.push(tag + " got " + got + " want " + want); };
  const turn = async () => { for (let i = 0; i < 20; i++) await null; };
  const answer = async (k, bad) => {
    const i = open.findIndex(o => o.k === k);
    if (i < 0) { OUT.push("no open call " + k); return; }
    const o = open.splice(i, 1)[0];
    if (bad) o.no("refused " + k); else o.ok({ css: "css-" + k, bridge: "", derivdef: "", message: k === "theme_css:C" ? "stripped C" : "" });
    await turn();
  };
  const css = () => els["vault-theme"] ? els["vault-theme"].textContent : "-";
  const reset = async () => { calls = []; open = []; painted = []; says = []; timer = null; await turn(); };

  themeInject("A"); await answer("theme_css:A");
  eq("start", themePainted() + " " + css(), "A css-theme_css:A");

  await reset();                                       // preview, then back
  themePreview("B"); fire(); await answer("theme_css:B");
  eq("preview paints", themePainted() + " " + css() + " saved " + vaultTheme, "B css-theme_css:B saved A");
  themePreview(null); await answer("theme_css:A");
  eq("back", themePainted() + " " + css(), "A css-theme_css:A");
  eq("a preview writes nothing", calls.filter(c => /set_/.test(c)).length, 0);

  await reset();                                       // a held arrow: only the row it rests on is loaded
  themePreview("B"); themePreview("C"); fire();
  eq("held arrow", calls.join(), "theme_css:C");
  await answer("theme_css:C");
  eq("a preview does not repeat the strip notice", says.join(), "");
  themePreview(null); await answer("theme_css:A");

  await reset();                                       // answers out of order: the older one never paints
  themePreview("B"); fire(); themePreview("C"); fire();
  await answer("theme_css:C"); await answer("theme_css:B");
  eq("late answer", themePainted() + " " + css() + " " + painted.join(), "C css-theme_css:C C");
  themePreview(null); await answer("theme_css:A");

  await reset();                                       // Escape while the preview is still loading
  themePreview("B"); fire(); themePreview(null); await answer("theme_css:A"); await answer("theme_css:B");
  eq("late preview after going back", themePainted() + " " + painted.join(), "A A");
  await reset();
  themePreview("B"); fire(); themePreview(null); await answer("theme_css:B", true); await answer("theme_css:A");
  eq("late refusal after going back", themePainted() + " " + painted.join() + " " + says.join(), "A A ");

  await reset();                                       // pick: written once, the old theme never paints in between
  themePreview("C"); fire(); await answer("theme_css:C");
  chooseVaultTheme("C"); await answer("set_css_theme:C"); await answer("theme_css:C");
  eq("pick", themePainted() + " saved " + vaultTheme + " " + painted.join() + " says " + says.join(), "C saved C C,C says stripped C");
  eq("pick writes once", calls.filter(c => /set_/.test(c)).join(), "set_css_theme:C");
  eq("no preview left", themePrev, null);

  await reset();                                       // a pick whose write is refused goes back to the saved theme
  themePreview("B"); fire(); await answer("theme_css:B");
  chooseVaultTheme("B"); await answer("set_css_theme:B", true); await answer("theme_css:C");
  eq("refused pick", themePainted() + " saved " + vaultTheme + " " + says.join(), "C saved C refused set_css_theme:B");

  await reset();                                       // the palette: what starts, follows and ends a preview
  modalKind = "cp"; mdItems = [{ label: "cmd" }, { label: "t", theme: "A" }, { label: "t", theme: "B" }];
  mdSel = 1; mdThemeFollow(false); eq("typing alone starts nothing", themePrev, null);
  mdThemeFollow(true); eq("an arrow starts it", themePrev, "A");
  mdSel = 2; mdThemeFollow(false); eq("typing then follows the row", themePrev, "B");
  mdSel = 0; mdThemeFollow(true); eq("a row that is no theme ends it", themePrev, null);
  mdSel = 2; mdThemeFollow(true); mdItems = []; mdThemeFollow(false); eq("no match ends it", themePrev, null);
  mdItems = [{ label: "t", theme: "B" }]; mdSel = 0; mdThemeFollow(true); modalKind = "qs"; mdThemeFollow(false); eq("another modal ends it", themePrev, null);
  DONE = "yes";
})().catch(e => { OUT.push("threw " + e); });
"#;

#[test]
fn palette_theme_preview() {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui/main.js");
    let js = std::fs::read_to_string(p).unwrap();
    let ctx = javascriptcore::Context::new();
    i18n_en::load(&ctx);
    for (what, src) in [
        ("stubs", STUBS.to_string()),
        ("THEMESEL block", cut(&js, "/* THEMESEL-BEGIN", "/* THEMESEL-END */")),
        ("mdThemeFollow", cut(&js, "function mdThemeFollow(", "\n}\n") + "\n}\n"),
        ("checks", CHECKS.to_string()),
    ] {
        ctx.evaluate(&src);
        if let Some(e) = ctx.exception() { panic!("{what} did not run: {}", e.to_str()); }
    }
    // the promise jobs run when an evaluate returns, so the result is read by a second one
    let r = ctx.evaluate("DONE === 'yes' && !OUT.length ? 'OK' : 'done=' + DONE + ' ' + OUT.join('; ')")
        .map(|v| v.to_str().to_string()).unwrap_or_default();
    assert_eq!(r, "OK", "#769 theme preview rows");
}
