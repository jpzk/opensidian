// SPDX-License-Identifier: GPL-3.0-or-later
//! goal excal-on (operator 2026-12-19): the Excalidraw core plugin is ON by default, without a splash
//! screen. (1) the per-vault rule, the REAL `__osCoreSplit.vaultOn` out of ui/plugins/settings.js run in
//! JavaScriptCore (as tests/coresplit.rs): no core-plugins.json "excalidraw" key => on, an explicit false
//! => off, an explicit true => on; the boot read uses that rule for Excalidraw (and Audio recorder, #139).
//! (2) source-level: the plugin instance says defaultOn, and "Show splash screen in new drawings" defaults
//! OFF in both option tables, a missing / wrong-typed key reads as that default, and the welcome screen
//! element is only passed to the editor while the option is on. The live proof (fresh vault: ribbon,
//! commands, no welcome flag in a new drawing; explicit false respected) is the harness excalidraw phase.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn src(rel: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn ctx() -> javascriptcore::Context {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    // no __osPluginHost: settings.js defines the pure helpers, then returns before touching the app
    ctx.evaluate("var window = {}; var document = { readyState: 'complete', addEventListener() {} };");
    ctx.evaluate(&src("ui/plugins/settings.js"));
    if let Some(e) = ctx.exception() { panic!("settings.js did not load: {}", e.to_str()); }
    assert_eq!(ctx.evaluate("typeof window.__osCoreSplit.vaultOn").unwrap().to_str().as_str(), "function", "__osCoreSplit.vaultOn missing");
    ctx
}

fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).unwrap().to_str().to_string();
    if let Some(e) = c.exception() { panic!("{js}: {}", e.to_str()); }
    v
}

#[test]
fn absent_key_is_on() {
    let c = ctx();
    let on = |core: &str| ev(&c, &format!("String(window.__osCoreSplit.vaultOn({core}, 'excalidraw', true))"));
    assert_eq!(on("{}"), "true", "fresh vault: core-plugins.json without the key");
    assert_eq!(on("{canvas: false, 'audio-recorder': true}"), "true", "other keys only");
    assert_eq!(on("null"), "true", "no core-plugins.json at all");
    assert_eq!(on("undefined"), "true");
    assert_eq!(on("{excalidraw: 'no'}"), "true", "a hand-edited non-boolean reads as the default");
    assert_eq!(on("{excalidraw: null}"), "true");
    assert_eq!(on("{excalidraw: true}"), "true", "explicit true");
}

#[test]
fn explicit_false_is_off() {
    let c = ctx();
    assert_eq!(ev(&c, "String(window.__osCoreSplit.vaultOn({excalidraw: false}, 'excalidraw', true))"), "false");
    assert_eq!(ev(&c, "String(window.__osCoreSplit.vaultOn({excalidraw: false, templates: true}, 'excalidraw', true))"), "false");
    // the same rule keeps #139 (Audio recorder) as it was
    assert_eq!(ev(&c, "String(window.__osCoreSplit.vaultOn({'audio-recorder': false}, 'audio-recorder', true))"), "false");
    assert_eq!(ev(&c, "String(window.__osCoreSplit.vaultOn({}, 'audio-recorder', true))"), "true");
    // a plugin without a default-on flag stays off on an absent key
    assert_eq!(ev(&c, "String(window.__osCoreSplit.vaultOn({}, 'x'))"), "false");
}

#[test]
fn boot_read_uses_the_default_on_rule() {
    let s = src("ui/plugins/settings.js");
    assert!(s.contains(r#"xOn = CORE_SPLIT.vaultOn(cvc.core, "excalidraw", true)"#), "settings.js boot read: no key => Excalidraw on");
    assert!(!s.contains("cvc.core.excalidraw === true"), "the old off-by-default boot read is gone");
    assert!(s.contains(r#"CORE_SPLIT.vaultOn(cvc.core, "audio-recorder", true)"#), "Audio recorder (#139) unchanged: no key => on");
    // the Core plugins switch still writes the key (explicit false persists)
    assert!(s.contains(r#"cid === "excalidraw" ? setCoreOn(cid, !on)"#), "the switch goes through setCoreOn");
    assert!(s.contains("vinv(\"core-plugins\", { [id]: !!on })"), "setCoreOn writes the boolean key");
    let x = src("ui/plugins/excalidraw.js");
    assert!(x.contains(r#"instance: { id: "excalidraw", name: "Excalidraw", description: "Open, create and edit Excalidraw drawings (.excalidraw, .excalidraw.md).", defaultOn: true }"#));
    // goal dfon (operator 2026-12-27, partly reverting defaults-off): Templater and Bases are default ON again (no
    // core-plugins key = on, an explicit false = off); Excalidraw / Audio recorder unaffected
    let t = src("ui/templates.js");
    assert!(t.contains(r#"instance: { id: "templates", name: "Templater", description: "Create and use templates.", defaultOn: true"#));
    assert!(!t.contains(r#"name: "Templater", description: "Create and use templates.", defaultOn: false"#), "the defaults-off Templater flag is gone");
    assert!(t.contains(r#"plugin.enabled = typeof c === "boolean" ? c : true;"#), "templates.js boot read: no key => on, a boolean wins");
    assert!(s.contains("bOn = CORE_SPLIT.vaultOn(cvc.core, CORE_KEY.bases, true)"), "settings.js boot read: no os-bases key => Bases on");
    assert!(src("ui/plugins/bases.js").contains(r#"(read-only).", defaultOn: true }"#), "Bases instance.defaultOn = true");
}

/* #781: Comments is a core plugin like the others: our own key, no key = on, a false = off; a row in Core plugins
   without a gear (no options page); its commands are gone while it is off. The running app: harness phase comments. */
#[test]
fn comments_is_on_without_a_key_and_has_no_options_page() {
    let c = ctx();
    let on = |core: &str| ev(&c, &format!("String(window.__osCoreSplit.vaultOn({core}, 'os-comments', true))"));
    for core in ["null", "{}", "{canvas: false}", "{comments: false}", "{'os-comments': 'no'}", "{'os-comments': true}"] {
        assert_eq!(on(core), "true", "{core}");
    }
    assert_eq!(on("{'os-comments': false}"), "false");
    let s = src("ui/plugins/settings.js");
    assert!(s.contains(r#"cOn = CORE_SPLIT.vaultOn(cvc.core, "os-comments", true)"#), "the boot read: no key => on");
    assert!(s.contains(r#"cid === "os-comments" || cid === "excalidraw" ? setCoreOn(cid, !on)"#), "the switch goes through setCoreOn");
    let pane = s.split("const CORE_PANE = {").nth(1).unwrap().split("};").next().unwrap();
    assert!(!pane.contains("comments"), "no options page: {pane}");
    let u = src("ui/comments.js");
    assert!(u.contains(r#"id: "os-comments", name: "Comments""#) && u.contains("defaultOn: true"));
    assert!(src("ui/main.js").contains(r#"if (c.id.startsWith("comments:")) c.coreOff = () => !CMT.on();"#));
}

/* goal dfon: the rule itself, run in the page's CORE_SPLIT: Bases' "os-bases" and Templater's "templates" keys —
   fresh vault (no key) => on, explicit false => off, a stock "bases" key does not switch ours */
#[test]
fn templater_and_bases_vault_switch_default_on_explicit_false_off() {
    let c = ctx();
    assert_eq!(ev(&c, "String(window.__osCoreSplit.vaultOn({}, 'os-bases', true))"), "true");
    assert_eq!(ev(&c, "String(window.__osCoreSplit.vaultOn({'os-bases': false}, 'os-bases', true))"), "false");
    assert_eq!(ev(&c, "String(window.__osCoreSplit.vaultOn({'bases': false}, 'os-bases', true))"), "true");
    assert_eq!(ev(&c, "String(window.__osCoreSplit.vaultOn({}, 'templates', true))"), "true");
    assert_eq!(ev(&c, "String(window.__osCoreSplit.vaultOn({'templates': false}, 'templates', true))"), "false");
}

#[test]
fn splash_screen_defaults_off() {
    let x = src("ui/plugins/excalidraw.js");
    assert!(x.contains("const CFG_DEF = Object.freeze({ showSplashscreen: false,"), "view-side default: no splash");
    // a missing (data.json without the key) or wrong-typed option reads as the default
    assert!(x.contains("return v === undefined || v === null || typeof v !== typeof CFG_DEF[k] ? CFG_DEF[k] : v;"));
    // the welcome screen element is only handed to the editor while the option is on
    assert!(x.contains(r#"children: opt("showSplashscreen") ? welcomeEl(this.Ex) : undefined,"#));
    assert_eq!(x.matches("welcomeEl").count(), 2, "welcomeEl: one definition, one gated use");
    let s = src("ui/plugins/settings.js");
    assert!(s.contains("const EX_DEF = Object.freeze({\n    showSplashscreen: false,"), "settings-side default: no splash");
    assert!(s.contains("return v != null && typeof v === typeof EX_DEF[k] ? v : EX_DEF[k];"), "missing key => default");
    // the setting stays available
    assert!(s.contains(r#"r("splash", "Show splash screen in new drawings","#));
}
