// SPDX-License-Identifier: GPL-3.0-or-later
//! pdfsec (T3 1221 red): the census title publish (~2.5/s while a pane changes) runs CAL.tok(), which asked
//! `periodic(activeName())` every time; box run P7 timed the strict moment parse in it at 125-628 ms per call
//! in the webview, so the quick switcher typing of the pdfsec phase was starved (first page 4.3-6.6 s > 3 s).
//! periodic() now keeps its answer until the name, a daily / weekly setting, the moment locale or the hour
//! changes. Runs the REAL periodic()/periodicNow() of ui/calendar.js with the vendored moment
//! (ui/vendor/moment.min.js) in JavaScriptCore, the webview's engine (as calyield.rs / basesui.rs).
//!
//! Positive: repeated asks for one name parse once; the answer equals a fresh parse for daily, weekly and
//! plain names. Negatives: a changed name / format / weekly switch / folder parses again; a caller that
//! mutates the returned moment does not change the next answer.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

const STUB: &str = r#"
var CALLS = 0, FMT = 'YYYY-MM-DD', DIR = '', cfg = { showWeeklyNote: false, weeklyNoteFolder: '' };
function dnFmt() { return FMT; }
function dnPath(p) { return String(p || '').replace(/^\/+|\/+$/g, ''); }
function dnDir() { return dnPath(DIR); }
function wfmt() { return 'gggg-[W]ww'; }
var M = function () { CALLS++; return moment.apply(null, arguments); };
M.locale = function () { return moment.locale.apply(null, arguments); };
"#;

fn slice(src: &str) -> String {
    let a = src.find("  let perMemo = null;").expect("calendar.js: perMemo");
    let b = src[a..].find("  const withNow").expect("calendar.js: withNow") + a;
    src[a..b].to_string()
}

fn ctx() -> javascriptcore::Context {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let mom = std::fs::read_to_string(root.join("ui/vendor/moment.min.js")).unwrap();
    let cal = std::fs::read_to_string(root.join("ui/calendar.js")).unwrap();
    let c = javascriptcore::Context::new();
    c.evaluate(&mom);
    if let Some(e) = c.exception() { panic!("moment: {}", e.to_str()); }
    c.evaluate(STUB);
    if let Some(e) = c.exception() { panic!("stub: {}", e.to_str()); }
    c.evaluate(&slice(&cal));
    if let Some(e) = c.exception() { panic!("periodic slice: {}", e.to_str()); }
    assert_eq!(ev(&c, "typeof periodic + typeof periodicNow + typeof moment"), "functionfunctionfunction");
    c
}

fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() { panic!("{js}: {}", e.to_str()); }
    v
}

const SHOW: &str = "(function (n) { var p = periodic(n); return p ? p.kind + ':' + p.m.format('YYYY-MM-DD') : '-'; })";
const FRESH: &str = "(function (n) { var p = periodicNow(n); return p ? p.kind + ':' + p.m.format('YYYY-MM-DD') : '-'; })";

/// ask `n` times for one name, return (answer, moment calls spent)
fn ask(c: &javascriptcore::Context, name: &str, n: u32) -> (String, u32) {
    let before: u32 = ev(c, "CALLS").parse().unwrap();
    let mut last = String::new();
    for _ in 0..n { last = ev(c, &format!("{SHOW}('{name}')")); }
    let after: u32 = ev(c, "CALLS").parse().unwrap();
    (last, after - before)
}

#[test]
fn repeated_census_asks_parse_once() {
    let c = ctx();
    let (a, n) = ask(&c, "huge", 300);
    assert_eq!(a, "-");
    assert!(n <= 1, "300 asks for a plain note parsed {n} times (want 1)");
    let (a, n) = ask(&c, "2026-12-27", 300);
    assert_eq!(a, "d:2026-12-27");
    assert!(n <= 1, "300 asks for a daily note parsed {n} times (want 1)");
    ev(&c, "cfg.showWeeklyNote = true");
    let (a, n) = ask(&c, "2026-W52", 300);
    assert!(a.starts_with("w:"), "weekly note: {a}");
    assert!(n <= 2, "300 asks for a weekly note parsed {n} times (want <= 2: daily then weekly)");
}

#[test]
fn memo_answers_equal_a_fresh_parse() {
    let c = ctx();
    for weekly in ["false", "true"] {
        ev(&c, &format!("cfg.showWeeklyNote = {weekly}"));
        for name in ["huge", "huge.pdf", "2026-12-27", "2026-02-30", "2026-W52", "2026-W01", "Daily/2026-12-27", ""] {
            let m = ev(&c, &format!("{SHOW}('{name}')"));
            let f = ev(&c, &format!("{FRESH}('{name}')"));
            assert_eq!(m, f, "weekly={weekly} name={name:?}");
        }
    }
}

#[test]
fn a_changed_input_parses_again() {
    let c = ctx();
    assert_eq!(ask(&c, "2026-12-27", 5).0, "d:2026-12-27");
    // the format: the same name is no daily note any more
    ev(&c, "FMT = 'DD.MM.YYYY'");
    let (a, n) = ask(&c, "2026-12-27", 5);
    assert_eq!(a, "-");
    assert!(n >= 1, "a new daily format must parse again");
    assert_eq!(ask(&c, "27.12.2026", 1).0, "d:2026-12-27");
    // the folder
    ev(&c, "DIR = 'Daily'");
    assert_eq!(ask(&c, "27.12.2026", 1).0, "-", "outside the daily folder");
    assert_eq!(ask(&c, "Daily/27.12.2026", 1).0, "d:2026-12-27");
    // the weekly switch
    ev(&c, "DIR = ''; FMT = 'YYYY-MM-DD'");
    assert_eq!(ask(&c, "2026-W52", 1).0, "-", "weekly off");
    ev(&c, "cfg.showWeeklyNote = true");
    assert!(ask(&c, "2026-W52", 1).0.starts_with("w:"), "weekly on parses again");
    ev(&c, "cfg.showWeeklyNote = false");
    assert_eq!(ask(&c, "2026-W52", 1).0, "-", "weekly off again");
}

#[test]
fn a_caller_mutating_the_moment_does_not_leak() {
    let c = ctx();
    assert_eq!(ev(&c, "periodic('2026-12-27').m.add(40, 'd').format('YYYY-MM-DD')"), "2027-02-05");
    assert_eq!(ask(&c, "2026-12-27", 1).0, "d:2026-12-27");
    assert_eq!(ev(&c, "periodic('2026-12-27').m.startOf('month').format('YYYY-MM-DD')"), "2026-12-01");
    assert_eq!(ask(&c, "2026-12-27", 1).0, "d:2026-12-27");
}
