// SPDX-License-Identifier: GPL-3.0-or-later
//! goal fh098 / impl-ui: the File recovery modal's pure helpers, the REAL `FR.*` out of ui/filerec.js, run in
//! JavaScriptCore (webkit2gtk's own engine, as tests/navkeys.rs). Expected values = the harness gates (stock Obsidian
//! 1.13.7 observed): FR-ENTRY-13 settings field parse, FR-ENTRY-21 picker order + accent-insensitive match,
//! FR-ENTRY-24 word-level diff, FR-TYPES-10 a huge single line stays one removed + one added line (no LCS blow-up).
#![cfg(target_os = "linux")]

#[path = "support/i18n_en.rs"]
mod i18n_en;

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn ctx() -> javascriptcore::Context {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let src = std::fs::read_to_string(root.join("ui/filerec.js")).unwrap();
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&ctx);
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
fn settings_commit_value_fr_entry_12() {
    // FR-ENTRY-12: only a commit (change event) writes; this is the value it writes (undefined = nothing written)
    let c = ctx();
    let p = |t: &str, min: u32| ev(&c, &format!("String(FR.commitField({t:?}, {min}, 525600))"));
    assert_eq!(p("12", 0), "12");
    assert_eq!(p("1e2", 0), "100");
    assert_eq!(p("0.25", 0), "0.25");
    assert_eq!(p("", 1), "0", "blank commits 0 (FR-STORE-08)");
    assert_eq!(p("-1", 0), "undefined", "rejected silently");
    assert_eq!(p("0", 1), "undefined");
    assert_eq!(p("abc", 0), "undefined");
}

#[test]
fn settings_pane_writes_only_on_commit_fr_entry_12() {
    // the settings pane source: the File recovery fields write in onchange (commit), never in oninput (keystroke)
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let s = std::fs::read_to_string(root.join("ui/plugins/settings.js")).unwrap();
    let a = s.find("function buildFrPage").expect("buildFrPage");
    let body = &s[a..a + s[a..].find("function frTok").expect("frTok")];
    let inp = &body[body.find("f.oninput").expect("oninput")..body.find("f.onchange").expect("onchange")];
    assert!(!inp.contains("cfg.set"), "a keystroke must not write file-recovery.json: {inp}");
    assert!(body[body.find("f.onchange").unwrap()..].contains("FR.commitField"), "commit writes via FR.commitField");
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

/// FR-ENTRY-26 precondition (Ctrl+O, "R", Enter must open R.md while RO.md is ahead of it in the MRU): the switcher's
/// REAL mdFilter + fuzzy out of ui/main.js, with the DOM stubbed. An exact name sorts first; other ties keep MRU order;
/// the command palette is untouched. mdFilter ends in the REAL mdThemeFollow (#769), so that is loaded too, with themePreview
/// recording what it is asked for: filtering these lists must never ask for a theme.
#[test]
fn switcher_exact_name_beats_an_mru_prefix_match() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let ui = std::fs::read_to_string(root.join("ui/main.js")).unwrap();
    let grab = |head: &str| {
        let i = ui.find(head).unwrap_or_else(|| panic!("{head} moved"));
        let end = ui[i..].find("\n}\n").expect("function end") + 3;
        ui[i..i + end].to_string()
    };
    let c = javascriptcore::Context::new();
    c.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&c);
    c.evaluate("var Q = ''; var $ = () => ({ value: Q }); var modalKind = 'qs'; var mdItems = [], mdSel = 0;\
                var renderModal = () => {}; var SRC = []; var mdSrc = () => SRC.map(l => ({ label: l }));");
    c.evaluate(&grab("function fuzzy(q, s) {"));
    c.evaluate("var themePrev = null, asked = []; var themePreview = n => { asked.push(n); };");
    c.evaluate(&grab("function mdFilter() {"));
    c.evaluate(&grab("function mdThemeFollow(arrow) {"));
    if let Some(e) = c.exception() { panic!("main.js slice did not load: {}", e.to_str()); }
    let run = |kind: &str, q: &str, src: &str| ev(&c, &format!(
        "modalKind = {kind:?}; Q = {q:?}; SRC = {src}; mdFilter(); mdItems.map(i => i.label).join(';')"));
    assert_eq!(run("qs", "R", r#"["RO","R","Many"]"#), "R;RO", "exact name first");
    assert_eq!(run("qs", "r", r#"["RO","R"]"#), "R;RO", "case-insensitive exact");
    assert_eq!(run("qs", "Al", r#"["Alpha","Alb"]"#), "Alpha;Alb", "plain ties keep MRU order");
    assert_eq!(run("qs", "", r#"["RO","R"]"#), "RO;R", "empty query: MRU order");
    assert_eq!(run("cp", "R", r#"["RO","R"]"#), "RO;R", "the palette keeps its order");
    assert_eq!(ev(&c, "asked.length + ':' + asked.every(n => n === null)"), "5:true", "filtering previews no theme");
}

/// #763: autosaves are held while the history is open. It may be open in a window of its own, and that window can close
/// without it: the held saves must go on then, or nothing typed later reaches the disk (PR #770 review).
#[test]
fn the_history_ends_with_its_window_and_lets_the_held_autosaves_go() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let src = std::fs::read_to_string(root.join("ui/filerec.js")).unwrap();
    let c = javascriptcore::Context::new();
    ev(&c, r#"
      var log = [], OUT = 'pending', window = this;
      function N(d) { var n = { ownerDocument: d, kids: [], children: [], childNodes: [], dataset: {}, style: {}, value: '', isConnected: false, scrollTop: 0, classList: { add() {}, remove() {}, toggle() {}, contains() { return false; } } };
        ['setAttribute', 'removeAttribute', 'addEventListener', 'removeEventListener', 'focus', 'scrollIntoView', 'select'].forEach(function (k) { n[k] = function () {}; });
        n.append = function () { for (var a of arguments) { a.up = n; n.kids.push(a); } }; n.appendChild = function (a) { n.append(a); if (n === d.body) { a.isConnected = true; a.ownerDocument = d; } return a; };
        n.insertBefore = n.appendChild; n.querySelector = function () { return null; }; n.querySelectorAll = function () { return []; }; n.getClientRects = function () { return []; }; n.contains = function () { return false; };
        n.remove = function () { n.isConnected = false; }; return n; }
      function D() { var d = { nodeType: 9 }; d.body = N(d); d.documentElement = N(d); d.createElement = function () { return N(document); }; d.createTextNode = d.createElement; d.getElementById = function () { return null; };
        d.querySelectorAll = function () { return []; }; d.addEventListener = d.removeEventListener = function () {}; d.activeElement = null;
        d.defaultView = { document: d, closed: false, addEventListener: function () {}, removeEventListener: function () {}, requestAnimationFrame: function () {} }; return d; }
      var document = D(), d2 = D(), w2 = d2.defaultView; document.defaultView = window; window.addEventListener = window.removeEventListener = function () {};
      window.requestAnimationFrame = window.cancelAnimationFrame = function () {}; console = { log: function () {}, error: function (e) { log.push('ERR ' + e); }, warn: function () {} };
      var EdSync = { openFlush: async function () {}, release: function () { log.push('release'); } };
      var I18N = { t: function (id) { return id; }, m: function (s) { return s; }, err: function (e) { return String((e && e.message) || e); }, lang: function () { return 'en'; } };
      var inv = async function (c) { return c === 'settings_model' ? {} : []; }; var __osPluginHost = { app: { internalPlugins: { plugins: {}, config: {} } } }; 0"#);
    ev(&c, &include_str!("../../ui/curdoc.js").replacen("const Cur = ", "var Cur = ", 1).replacen("Cur.track(window);", "0;", 1));
    ev(&c, &src);
    ev(&c, "__osPluginHost.app.internalPlugins.plugins['file-recovery'].load(); Cur.join(w2); Cur.to(w2); FR.open().then(function (v) { OUT = String(v); }, function (e) { OUT = 'threw ' + e; }); 0");
    assert_eq!(ev(&c, "[OUT, d2.body.kids.length, document.body.kids.length, d2.body.kids.map(k => k.isConnected), log].join()"), "true,1,0,true,", "open in the second window");
    assert_eq!(ev(&c, "Cur.leave(w2); [log, d2.body.kids[0].isConnected].join()"), "release,false", "the window closes");
}
