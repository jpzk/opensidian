// SPDX-License-Identifier: GPL-3.0-or-later
//! #639 "context menu search for too long string abreviate to not explode context menu": the
//! editor menu's "Search for “…”" row put the WHOLE selection into its label, so a long or
//! multi-line selection made the menu as wide as the window. The label now shows the selection
//! CLIPPED by OMenu.clip (ui/menu.js): whitespace runs collapse to one space, at most 40
//! user-perceived characters (grapheme clusters; code points without Intl.Segmenter) and "…".
//! The REAL clip() runs here in JavaScriptCore (the engine the webview runs), with and without
//! Intl.Segmenter. Source tests pin the wiring: the label is localized (menu-search-for with a
//! { $text } placeholder, checked in every locale by src-tauri/src/i18n.rs), the search still
//! gets the FULL selection, the row's hover title carries up to 200 characters, user-text rows
//! elsewhere use the same cap, and a CSS backstop caps every menu row. The live menu (width,
//! "…", the search it runs) is the harness phase's job.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn ui(f: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui").join(f);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// `function clip(...) { ... }` out of ui/menu.js (inside the OMenu IIFE): brace-matched,
/// skipping strings, regex-free comments and line comments.
fn clip_src() -> String {
    let src = ui("menu.js");
    let start = src.find("\n  function clip(").expect("function clip in ui/menu.js") + 1;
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
    panic!("unbalanced function clip");
}

/// clipSeg = the real clip(); clipCp = the same source with Intl hidden (the code-point fallback)
fn ctx() -> javascriptcore::Context {
    let f = clip_src();
    let c = javascriptcore::Context::new();
    c.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    let js = format!(
        "var clipSeg = (function () {{ {f}; return clip; }})();\n\
         var clipCp = (function (Intl) {{ {f}; return clip; }})(undefined);\n\
         var hasSeg = typeof Intl !== 'undefined' && typeof Intl.Segmenter === 'function';"
    );
    c.evaluate(&js);
    if let Some(e) = c.exception() { panic!("clip(): {}", e.to_str()); }
    c
}
fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() { panic!("{js}: threw {}", e.to_str()); }
    v
}
/// clip(s, n) in both modes, s given as a JS expression; both answers must agree
fn both(c: &javascriptcore::Context, s: &str, n: u32) -> String {
    let a = ev(c, &format!("clipSeg({s}, {n})"));
    let b = ev(c, &format!("clipCp({s}, {n})"));
    assert_eq!(a, b, "#639: clip({s}, {n}) differs: Segmenter {a:?} vs code points {b:?}");
    a
}

#[test]
fn i639_the_webview_engine_has_a_grapheme_segmenter() {
    // the fallback exists for engines without it; the one we ship must take the real path
    assert_eq!(ev(&ctx(), "String(hasSeg)"), "true", "#639: JavaScriptCore has no Intl.Segmenter");
}

#[test]
fn i639_short_text_is_unchanged() {
    let c = ctx();
    for s in ["hello", "a b c", "Ünïcødé", "日本語のテキスト", "x"] {
        assert_eq!(both(&c, &format!("{s:?}"), 40), s, "#639: short {s:?} must stay as is");
    }
    let forty = "a".repeat(40);
    assert_eq!(both(&c, &format!("{forty:?}"), 40), forty, "#639: exactly 40 characters: no ellipsis");
    assert_eq!(both(&c, "''", 40), "");
}

#[test]
fn i639_long_text_is_cut_at_40_characters_with_an_ellipsis() {
    let c = ctx();
    let got = both(&c, "'abcdefghij'.repeat(200)", 40);
    assert_eq!(got, format!("{}…", "abcdefghij".repeat(4)), "#639: 2000 characters -> 40 + …");
    assert_eq!(both(&c, "'a'.repeat(41)", 40), format!("{}…", "a".repeat(40)));
    // the cut never leaves a trailing space before the ellipsis
    assert_eq!(both(&c, "'word '.repeat(20)", 40), format!("{}…", "word ".repeat(8).trim_end()));
    // a bigger cap (the hover title) works the same way
    assert_eq!(ev(&c, "clipSeg('x'.repeat(5000), 200).length"), "201");
}

#[test]
fn i639_whitespace_and_newlines_collapse_to_one_space() {
    let c = ctx();
    assert_eq!(both(&c, "'  one\\n\\ntwo\\tthree \\r\\n four  '", 40), "one two three four");
    let ml = both(&c, "Array.from({length: 100}, (_, i) => 'line ' + i).join('\\n')", 40);
    assert!(!ml.contains('\n') && !ml.contains("  "), "#639: multi-line selection still has breaks: {ml:?}");
    assert!(ml.starts_with("line 0 line 1 line 2") && ml.ends_with('…'), "{ml:?}");
    // the 40-character cut lands on a space, which is trimmed before the ellipsis
    assert_eq!(ml, "line 0 line 1 line 2 line 3 line 4 line…", "{ml:?}");
}

#[test]
fn i639_emoji_and_combining_marks_are_never_split() {
    let c = ctx();
    // 41 family emoji (ZWJ sequences, 4 people + 3 ZWJ = 11 UTF-16 units each): 40 whole + …
    let fam = "👨\u{200d}👩\u{200d}👧\u{200d}👦";
    let got = both(&c, &format!("{:?}.repeat(41)", fam), 40);
    assert_eq!(got, format!("{}…", fam.repeat(40)), "#639: an emoji sequence was split");
    // flags / astral code points: no lone surrogate
    let got = both(&c, "'😀'.repeat(50)", 40);
    assert_eq!(got, format!("{}…", "😀".repeat(40)));
    // e + combining acute (2 code points, 1 character) x 45: 40 characters, marks kept
    let e = "e\u{301}";
    let got = both(&c, &format!("{:?}.repeat(45)", e), 40);
    assert_eq!(got, format!("{}…", e.repeat(40)), "#639: a combining mark was cut off its letter");
    // skin tone modifier stays with its hand
    let hand = "👍🏽";
    assert_eq!(both(&c, &format!("{:?}.repeat(41)", hand), 40), format!("{}…", hand.repeat(40)));
    // the clipped string is well-formed UTF-16 (no lone surrogate anywhere)
    assert_eq!(ev(&c, "String(/[\\uD800-\\uDBFF](?![\\uDC00-\\uDFFF])|(?:^|[^\\uD800-\\uDBFF])[\\uDC00-\\uDFFF]/.test(clipCp('a😀'.repeat(30), 40)))"), "false");
}

#[test]
fn i639_search_row_is_localized_clipped_and_searches_the_full_selection() {
    let ed = ui("edmenu.js");
    assert!(!ed.contains("R(\"Search for “\" + sel"), "#639: the raw selection is back in the label");
    assert!(ed.contains("SEARCH_LABEL_MAX = 40") && ed.contains("SEARCH_TIP_MAX = 200"), "#639: caps 40 / 200");
    assert!(ed.contains("const shown = OMenu.clip(sel, SEARCH_LABEL_MAX);"), "#639: label not clipped");
    assert!(ed.contains("I18N.tk(\"menu-search-for\", \"Search for “\" + shown + \"”\", { text: shown })"), "#639: label not localized via menu-search-for {{ $text }}");
    assert!(ed.contains("go(() => searchFor(sel))"), "#639: the search must run on the FULL selection");
    assert!(ed.contains("tip: OMenu.clip(sel, SEARCH_TIP_MAX)"), "#639: hover title missing");
    let m = ui("menu.js");
    assert!(m.contains("if (r.tip) d.title = r.tip;"), "#639: OMenu rows do not render tip");
    assert!(m.contains("deepest, clip };"), "#639: OMenu.clip not exported");
    let en = std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../locales/en/main.ftl")).unwrap();
    assert!(en.lines().any(|l| l == "menu-search-for = Search for “{ $text }”"), "#639: en message must equal the fallback literal");
}

#[test]
fn i639_other_user_text_rows_use_the_same_cap() {
    let mj = ui("main.js");
    assert!(mj.contains("function userRow(full, add, m)") && mj.contains("const USER_ROW_MAX = 60;"));
    assert!(mj.contains("d.textContent = OMenu.clip(base, USER_ROW_MAX);"), "#639: graph node label row not clipped");
    assert_eq!(mj.matches("if (f !== here) userRow(f, s => item(s,").count(), 2, "#639: both folder pick lists clip folder paths");
    assert!(mj.contains("userRow(t.kind === \"gg\" ? I18N.t(\"graph-short\") : t.name.split(\"/\").pop(), s => item(s,"), "#639: linked-tab pick list not clipped");
    assert!(!mj.contains("item(f, () =>"), "#639: a folder path row without the cap");
}

#[test]
fn i639_css_backstop_caps_every_menu_row() {
    let mc = ui("menu.css");
    assert!(mc.contains(".menu[data-om] .menu-item { max-width: var(--os-menu-row-max, 440px) }"), "#639: OMenu row cap");
    let t = mc.lines().find(|l| l.starts_with(".menu[data-om] .menu-item-title { min-width: 0;")).expect("#639: title ellipsis rule");
    for p in ["overflow: hidden", "text-overflow: ellipsis", "white-space: nowrap"] {
        assert!(t.contains(p), "#639: {p} missing: {t}");
    }
    let st = ui("style.css");
    assert!(st.contains(".ctxmenu > div { max-width: var(--os-menu-row-max, 440px); overflow: hidden; text-overflow: ellipsis }"), "#639: .ctxmenu row cap");
}
