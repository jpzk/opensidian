// SPDX-License-Identifier: GPL-3.0-or-later
//! #415 "Pasting a URL on a selected text should turn that text into a hyperlink": the REAL
//! `Ed.isLinkUrl` out of ui/editor.js, run in JavaScriptCore (webkit2gtk's own engine, as
//! tests/navkeys.rs). It decides whether the pasted text is a URL; the wrap itself (`[sel](url)`,
//! selection, one undo step) is gated end to end by the harness phase pasteurl.
//!
//! Every row = a black-box observation of stock Obsidian 1.13.7 on the box (goal paste415 probes,
//! rows C*/R* of runs obs2/obs3, live preview = source): LINK = stock wrapped the selection, TEXT =
//! stock pasted the text over it (the normal paste).
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn ctx() -> javascriptcore::Context {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let ed = std::fs::read_to_string(root.join("ui/editor.js")).unwrap();
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    ctx.evaluate("var window = {}; var document = { addEventListener() {} }; var CENSUS_ON = false;");
    ctx.evaluate(&ed);
    if let Some(e) = ctx.exception() { panic!("editor.js did not load: {}", e.to_str()); }
    for f in ["isLinkUrl", "linkPaste", "urlPaste"] {
        assert_eq!(ctx.evaluate(&format!("typeof Ed.{f}")).unwrap().to_str().as_str(), "function", "Ed.{f} missing");
    }
    ctx
}

fn is_url(c: &javascriptcore::Context, t: &str) -> bool {
    let js = format!("String(Ed.isLinkUrl({}))", serde_json::to_string(t).unwrap());
    let v = c.evaluate(&js).unwrap().to_str().to_string();
    if let Some(e) = c.exception() { panic!("{t:?}: {}", e.to_str()); }
    v == "true"
}

#[test]
fn stock_link_rows() {
    let c = ctx();
    let long = format!("https://example.com/{}", "a".repeat(2000));
    let rows: Vec<(&str, &str)> = vec![
        ("C01", "https://forum.obsidian.md/t/images-working-incorrectly"), ("C03", "http://example.com"),
        ("C04", "https://example.com/a?b=1&c=2#frag"), ("C05", "https://en.wikipedia.org/wiki/Foo_(bar)"),
        ("C09", "mailto:someone@example.com"), ("C10", "obsidian://open?vault=x&file=y"), ("C11", "file:///tmp/a.txt"),
        ("C16", "ftp://example.com/f"), ("C16h", "tel:+123"), ("C16i", "http://localhost:8080/p"), ("C16l", "https://[::1]/x"),
        ("C16m", "data:text/plain,hi"), ("C16n", "custom-scheme:foo"), ("C16o", "zotero://select/items/ABC"),
        ("C16c", "javascript:alert(1)"), ("C16d", "HTTPS://EXAMPLE.COM/X"), ("C16e", "https://example.com/%20x"),
        ("C16f", "https://example.com/x<y>"), ("C16k", "\thttps://example.com/x\t"),
        ("R02", "a:b"), ("R03", "C:/x"), ("R05", "foo:"), ("R07", "http:/x"), ("R08", "http:x"), ("R09", "https:example.com"),
        ("R11", "urn:isbn:123"), ("R12", "https://example.com/x\r"), ("R13", "https://ex\u{a0}ample.com"),
        ("R15", "https://a\tb.com"), ("R16", "h:"), ("R17", "https://example.com/x)"), ("R18", "https://example.com/x]"),
        ("R25", "a.b:c"), ("R28", "Https://Example.com"), ("R29", "mailto:"), ("R31", "file:"), ("R32", "about:blank"),
        ("R35", "https://example.com/\u{e9}"), ("R36", "https://\u{4f8b}.jp/"), ("R38", "\thttps://example.com/x"),
        ("R39", "https://example.com/x\t"), ("R40", "https://example.com/x\u{c}"), ("R41", "https://example.com/x\u{b}"),
        ("R42", "ab-c:d"), ("R43", "a+b:c"), ("R49", long.as_str()),
    ];
    let bad: Vec<String> = rows.iter().filter(|(_, t)| !is_url(&c, t)).map(|(id, t)| format!("{id} {t:?}: stock LINKS, ours says text")).collect();
    assert!(bad.is_empty(), "isLinkUrl rows differ from stock:\n{}", bad.join("\n"));
}

#[test]
fn stock_text_rows() {
    let c = ctx();
    let rows = [
        ("C06", "https://example.com/a b"), ("C16g", "https://ex ample.com"), ("R45", "http://exa mple"), ("R47", "http://a b"),
        ("C07", "https://example.com/x "), ("C08b", " https://example.com/x"), ("C08", "https://example.com/x\n"),
        ("C16j", "https://example.com/x\n\n"), ("C14", "https://a.example.com\nhttps://b.example.com"),
        ("C12", "www.example.com"), ("C12b", "example.com"), ("R10", "//example.com"), ("C13", "not a url"), ("R01", "notaurl"),
        ("C15", "see https://example.com now"), ("C16b", "https://"), ("R30", "http://"), ("R46", "https://example.com:99999/"),
        ("R48", "http://%%zz"), ("R04", "1:2"), ("R06", ":foo"), ("R26", "+a:b"), ("R33", "1a:b"), ("R34", "\u{e9}:b"),
        ("R44", "a_b:c"), ("R24", "git@github.com:a/b.git"), ("R37", "x\ty"), ("R20", "[t](https://e.com)"),
        ("R21", "<https://e.com>"), ("empty", ""),
    ];
    let bad: Vec<String> = rows.iter().filter(|(_, t)| is_url(&c, t)).map(|(id, t)| format!("{id} {t:?}: stock pastes text, ours says URL")).collect();
    assert!(bad.is_empty(), "isLinkUrl rows differ from stock:\n{}", bad.join("\n"));
    // not a string / nothing on the clipboard: never a URL, never a throw
    for e in ["null", "undefined", "42"] {
        assert_eq!(c.evaluate(&format!("String(Ed.isLinkUrl({e}))")).unwrap().to_str().as_str(), "false", "{e}");
    }
}

#[test]
fn link_paste_declines_without_state() {
    let c = ctx();
    // no state / a read-only state / a non-URL: null = the normal paste runs
    assert_eq!(c.evaluate("String(Ed.linkPaste(null,'https://example.com'))").unwrap().to_str().as_str(), "null");
    assert_eq!(c.evaluate("String(Ed.linkPaste({readOnly:true},'https://example.com'))").unwrap().to_str().as_str(), "null");
    assert_eq!(c.evaluate("String(Ed.linkPaste({readOnly:false,selection:{ranges:[]}},'not a url'))").unwrap().to_str().as_str(), "null");
    assert_eq!(c.evaluate("String(Ed.urlPaste(null,null))").unwrap().to_str().as_str(), "false");
}
