// SPDX-License-Identifier: GPL-3.0-or-later
//! goal fh098 / impl-ui: the File recovery modal's pure helpers, the REAL `FR.*` out of ui/filerec.js, run in
//! JavaScriptCore (webkit2gtk's own engine, as tests/navkeys.rs). Expected values = the harness gates (stock Obsidian
//! 1.13.7 observed): FR-ENTRY-13 settings field parse, FR-ENTRY-21 picker order + accent-insensitive match,
//! FR-ENTRY-24 word-level diff, FR-TYPES-10 a huge single line stays one removed + one added line (no LCS blow-up).
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn ctx() -> javascriptcore::Context {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let src = std::fs::read_to_string(root.join("ui/filerec.js")).unwrap();
    let ctx = javascriptcore::Context::new();
    ctx.evaluate("var window = {}; var document = { addEventListener() {}, body: {} };");
    ctx.evaluate(&src);
    if let Some(e) = ctx.exception() { panic!("filerec.js did not load: {}", e.to_str()); }
    for f in ["parseField", "pickHits", "pairWords", "wordMarks"] {
        assert_eq!(ctx.evaluate(&format!("typeof FR.{f}")).unwrap().to_str().as_str(), "function", "FR.{f} missing");
    }
    ctx
}

fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).unwrap().to_str().to_string();
    if let Some(e) = c.exception() { panic!("{js}: {}", e.to_str()); }
    v
}

#[test]
fn settings_field_parse_matches_stock() {
    let c = ctx();
    let p = |t: &str, min: u32| ev(&c, &format!("String(FR.parseField({t:?}, {min}, 525600))"));
    assert_eq!(p("12", 0), "12");
    assert_eq!(p("1e2", 0), "100", "numeric text is a number");
    assert_eq!(p("0.25", 0), "0.25", "fractions as typed");
    assert_eq!(p(" 7 ", 1), "7");
    assert_eq!(p("-1", 0), "undefined", "below min: rejected");
    assert_eq!(p("0", 1), "undefined", "History length 0 typed: rejected");
    assert_eq!(p("abc", 0), "undefined");
    assert_eq!(p("Infinity", 0), "undefined");
    assert_eq!(p("9999999", 0), "undefined", "over the cap");
    assert_eq!(p("", 1), "null", "blank = committed as 0");
    assert_eq!(p("   ", 0), "null");
}

#[test]
fn picker_order_is_natural_and_matching_accent_insensitive() {
    let c = ctx();
    let files = r#"["Émile.md","RO.md","R.md","Many.md","Diff.md","Beta.md","B2.md","b.md","Alpha.md","ÄBC.md","a10.md","a9.md","_x.md"]"#;
    assert_eq!(ev(&c, &format!("FR.pickHits({files}, '').join(';')")),
               "_x.md;a9.md;a10.md;ÄBC.md;Alpha.md;b.md;B2.md;Beta.md;Diff.md;Émile.md;Many.md;R.md;RO.md");
    for (q, want) in [("émile", "Émile.md"), ("ÉMILE", "Émile.md"), ("emile", "Émile.md"), ("äbc", "ÄBC.md"), ("a1", "a10.md")] {
        assert_eq!(ev(&c, &format!("FR.pickHits({files}, {q:?}).join(';')")), want, "query {q}");
    }
    assert_eq!(ev(&c, &format!("FR.pickHits({files}, 'zzz').length")), "0");
}

#[test]
fn word_level_diff_marks_only_the_changed_word() {
    let c = ctx();
    let m = ev(&c, r#"JSON.stringify(FR.wordMarks("alpha beta gamma", "alpha BETA gamma"))"#);
    assert_eq!(m, r#"[[["alpha ",false],["beta",true],[" gamma",false]],[["alpha ",false],["BETA",true],[" gamma",false]]]"#);
    // a removed run followed by an added run pairs line by line; context lines get no marks
    let dl = r#"[{op:"eq",text:"x"},{op:"del",text:"alpha beta gamma"},{op:"ins",text:"alpha BETA gamma"},{op:"eq",text:"line2"}]"#;
    assert_eq!(ev(&c, &format!("JSON.stringify([...FR.pairWords({dl}).keys()])")), "[1,2]");
    // an inserted word in the middle
    let m = ev(&c, r#"JSON.stringify(FR.wordMarks("one two", "one new two"))"#);
    assert_eq!(m, r#"[[["one two",false]],[["one ",false],["new",true],[" two",false]]]"#);
}

#[test]
fn huge_single_line_is_marked_whole_without_an_lcs_table() {
    let c = ctx();
    // 200 KB lines, every token different: prefix/suffix trimming finds nothing and the table would be 10^9 cells
    let n = ev(&c, r#"(function(){var a=[],b=[];for(var i=0;i<40000;i++){a.push('a'+i);b.push('b'+i);}
        var r=FR.wordMarks(a.join(' '),b.join(' '));return r[0].length+':'+r[1].length+':'+r[0][0][1]+':'+r[1][0][1]})()"#);
    assert_eq!(n, "1:1:true:true", "one run per side, marked changed");
}
