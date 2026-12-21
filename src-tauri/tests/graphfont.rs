// SPDX-License-Identifier: GPL-3.0-or-later
//! #603 graph label font: the Display ▸ Font selector of the graph settings card. Runs the REAL `gfFontOk` /
//! `gfFontFam` out of ui/main.js in JavaScriptCore (the webview's engine, the pinned dev-dep rpane.rs / qsenter.rs
//! use): the stored graph.json opensidianGraphFont is checked AGAIN in the UI with the backend's charset
//! (src-tauri/src/main.rs graph_font_ok) and only ever reaches ctx.font quoted, in front of the interface stack;
//! "" (and every refused value) = Default = the interface font as the body resolves it. Structure checks pin
//! the wiring: the row sits in the Display section, both cards write graph.json directly (no bookmark / workspace
//! copy), the list is the Appearance chooser's (font_families), the label draw uses the resolved font, an
//! interface-font change repaints, and the key name equals the backend's.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn read(rel: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}
fn main_js() -> String { read("../ui/main.js") }
/// Source of a top-level `function NAME(` / `async function NAME(`: brace-matched,
/// skipping braces inside '...', "..." and `...` strings, // and /* */ comments.
fn func(src: &str, name: &str) -> Option<String> {
    let start = [format!("\nasync function {name}("), format!("\nfunction {name}(")]
        .iter().filter_map(|h| src.find(h.as_str())).min()? + 1;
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
            if seen && depth == 0 { return Some(src[start..=i].to_string()); }
        }
        i += 1;
    }
    panic!("unbalanced function {name}");
}

fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() { panic!("{js}: threw {}", e.to_str()); }
    v
}

fn ctx() -> javascriptcore::Context {
    let src = main_js();
    let c = javascriptcore::Context::new();
    for k in ["const GF_FONT_RE = ", "const gfFontOk = "] {
        let l = src.lines().find(|l| l.starts_with(k)).unwrap_or_else(|| panic!("{k} not in ui/main.js"));
        ev(&c, &l.replacen("const ", "var ", 1));
    }
    ev(&c, &func(&src, "gfFontFam").expect("gfFontFam not in ui/main.js"));
    c
}

/// JSON-quoted JS string literal (JSON strings are valid JS string literals)
fn lit(s: &str) -> String { serde_json::to_string(s).unwrap() }

const IFACE: &str = r#""Inter", -apple-system, sans-serif"#;

#[test]
fn chosen_font_is_quoted_in_front_of_the_interface_stack() {
    let c = ctx();
    let fam = |v: &str| ev(&c, &format!("gfFontFam({}, {})", v, lit(IFACE)));
    assert_eq!(fam(r#""""#), IFACE, "Default = the interface stack as the body resolves it");
    assert_eq!(fam(r#""DejaVu Sans Mono""#), format!("\"DejaVu Sans Mono\", {IFACE}"));
    assert_eq!(fam(r#""Noto Serif""#), format!("\"Noto Serif\", {IFACE}"));
    assert_eq!(fam(r#""Noto Sans CJK JP""#), format!("\"Noto Sans CJK JP\", {IFACE}"));
    assert_eq!(fam(r#""源ノ角ゴシック""#), format!("\"源ノ角ゴシック\", {IFACE}"), "non-Latin names are letters too");
    assert_eq!(fam(r#""Font_Name-2.0""#), format!("\"Font_Name-2.0\", {IFACE}"));
    // a name that LOOKS like a shorthand is still one quoted family: it cannot set a size or a style
    assert_eq!(fam(r#""bold 99px Noto""#), format!("\"bold 99px Noto\", {IFACE}"));
    // an empty interface stack (no body yet) still names a family
    assert_eq!(ev(&c, r#"gfFontFam("", "")"#), "sans-serif");
    assert_eq!(ev(&c, r#"gfFontFam("Noto Serif", "")"#), "\"Noto Serif\", sans-serif");
}

#[test]
fn injection_and_non_strings_fall_back_to_default() {
    let c = ctx();
    let long = "a".repeat(201);
    let ok200 = "a".repeat(200);
    for bad in [
        "Noto\"; color: red", "Noto'", "x;y", "x{y}", "x}", "url(evil)", "a)", "a\\b", "<b>", "a\nb", "a\tb", "a\u{0}b",
        "a\u{7f}b", "a/b", "a*b", "a:b", "a!important", "a[b]", "a\u{2028}b", long.as_str(),
    ] {
        assert_eq!(ev(&c, &format!("gfFontOk({})", lit(bad))), "false", "{bad:?} accepted");
        assert_eq!(ev(&c, &format!("gfFontFam({}, {})", lit(bad), lit(IFACE))), IFACE, "{bad:?} reached ctx.font");
    }
    for v in ["null", "undefined", "42", "true", "{}", "[\"Noto\"]"] {
        assert_eq!(ev(&c, &format!("gfFontOk({v})")), "false", "{v} accepted");
        assert_eq!(ev(&c, &format!("gfFontFam({v}, {})", lit(IFACE))), IFACE, "{v} reached ctx.font");
    }
    assert_eq!(ev(&c, &format!("gfFontOk({})", lit(&ok200))), "true", "200 chars is the limit, not past it");
    // the interface stack is the browser's own resolution, but it is still scrubbed of block/statement characters
    assert_eq!(ev(&c, r#"gfFontFam("", "Inter; x{y}")"#), "Inter xy");
}

#[test]
fn graph_card_font_selector_is_wired() {
    let src = main_js();
    // the key lives in the shared core (wasm-rb split); the desktop imports it from there
    let rs = read("crates/core/src/graphcfg.rs");
    assert!(rs.contains(r#"pub const GRAPH_FONT_KEY: &str = "opensidianGraphFont";"#), "backend key renamed?");
    assert!(read("src/main.rs").contains("use opensidian_core::graphcfg::GRAPH_FONT_KEY;"), "desktop no longer uses the core key");
    // the row lives in the Display section, between the sliders and Animate
    let disp = src.lines().find(|l| l.trim_start().starts_with("display: gcToggle(\"showArrow\"")).expect("display section");
    assert!(disp.contains("gcFontRow()"), "Font row not in Display: {disp}");
    // the row template spans two source lines: take the whole statement up to its closing `;`
    let row = src.split("\nconst gcFontRow = ").nth(1).expect("gcFontRow").split("</div></div>';").next().unwrap();
    assert!(row.contains("data-i18n=\"ui-graph-font\"") && row.contains("chT(\"ui-graph-font\", \"Font\")"), "Font label not translated: {row}");
    // the select is named for screen readers like its visible label, live across language switches
    assert!(row.contains("data-i18n-aria-label=\"ui-graph-font\""), "Font select has no accessible name: {row}");
    assert!(src.contains("sel.setAttribute(\"aria-label\", chT(\"ui-graph-font\", \"Font\"));"), "Font select aria-label not set at build");
    // the selector writes graph.json directly in BOTH cards (no s.save -> no bookmark / workspace.json copy)
    let h = src.split("sel.onchange = async () => {").nth(1).expect("Font onchange").split("};").next().unwrap();
    assert!(h.contains("gfSave({ opensidianGraphFont: v })") && !h.contains("s.save("), "Font save path: {h}");
    assert!(h.contains("gfFontOk(sel.value)"), "the picked value is checked before it is saved");
    // the options are the Appearance chooser's list, built with textContent / value, never markup
    let opts = func(&src, "gfFontOpts").unwrap();
    assert!(opts.contains("fontFams") && opts.contains("inv(\"font_families\")"), "not the Appearance font list");
    assert!(!opts.contains("innerHTML") && !opts.contains("queryLocalFonts") && !opts.contains("document.fonts"), "own enumeration / markup in gfFontOpts");
    assert!(opts.contains("\"ui-graph-font-default\", \"Default\""), "Default option not translated");
    // both cards sync it; the label draw uses the resolved font; interface-font changes repaint
    assert!(func(&src, "gfSync").unwrap().contains("gfFontOpts(g)"));
    assert!(src.contains("ctx.font = \"12px sans-serif\"; ctx.font = gfLabelFont();"), "label draw not on the graph font");
    assert!(!src.contains("ctx.textAlign = \"center\"; ctx.font = \"12px sans-serif\";\n"), "the hard-coded label font is back (#603)");
    assert!(func(&src, "fontApply").unwrap().contains("gfFontRedraw()"), "Appearance font change does not repaint the graph");
    let lf = func(&src, "gfLabelFont").unwrap();
    assert!(lf.contains("getComputedStyle(document.body).fontFamily") && lf.contains("--font-interface-override"), "Default does not follow the interface font");
    assert!(func(&src, "gcParse").unwrap().contains("gfFontOk(o.opensidianGraphFont)"), "graph.json value not re-checked on read");
    // i18n: both ids in English with the literals the UI falls back to
    let en = read("../locales/en/main.ftl");
    assert!(en.lines().any(|l| l == "ui-graph-font = Font") && en.lines().any(|l| l == "ui-graph-font-default = Default"));
}
