// SPDX-License-Identifier: GPL-3.0-or-later
//! #763 live sync: one note open in several editors (split panes, pop-out windows) is one text.
//! Runs the REAL ui/editsync.js, the REAL save functions of ui/main.js and the vendored CodeMirror state and
//! history in JavaScriptCore. tests/js/livesync.js has the fake disk, whose answers land in any order, and the cases.
//!
//! The random runs are the data safety part: every typed word must be on disk exactly once at the end, with 2 or 3
//! editors, saves in flight and another program writing the same note.
#![cfg(target_os = "linux")]

#[path = "support/i18n_en.rs"]
mod i18n_en;

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

const PAGE: &str = "var window = this; var navigator = { userAgent: '', vendor: '', platform: '' }; \
    var document = { documentElement: { style: {} }, createElement: function () { return { style: {} }; } };";
const MODS: &str = "var CMs = __osModules['@codemirror/state'], CMc = __osModules['@codemirror/commands'];";

fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() { panic!("{}: {}", js.chars().take(120).collect::<String>(), e.to_str()); }
    v
}

fn ctx() -> javascriptcore::Context {
    let ui = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui");
    let read = |p: &str| std::fs::read_to_string(ui.join(p)).unwrap();
    let main = read("main.js");
    let a = main.find("const savesInFlight = new Set();").expect("start of the save functions in main.js");
    let b = main.find("// R11.2: replace the ACTIVE tab's text in place").expect("end of the save functions in main.js");
    let fa = main.find("async function flushSave(g) {").expect("flushSave in main.js");
    let fb = fa + main[fa..].find("return !!(t && !t.kind").expect("bufDirty in main.js");
    let fb = fb + main[fb..].find("\n}\n").expect("end of bufDirty") + 3;
    let c = javascriptcore::Context::new();
    i18n_en::load(&c);
    ev(&c, PAGE);
    ev(&c, &read("vendor/codemirror/cm6.js"));
    ev(&c, &[MODS, &read("editsync.js"), "var Cur = {};", &read("popout.js"), &main[fa..fb], &main[a..b], include_str!("js/livesync.js")].join("\n"));
    c
}

/// runs an async expression to its end (the engine empties its job queue before evaluate returns)
fn run(c: &javascriptcore::Context, expr: &str) -> String {
    ev(c, &format!("go({expr})"));
    ev(c, "OUT")
}

#[test]
fn cases() {
    let c = ctx();
    let want = [
        ("an_edit_is_in_the_other_editor_at_once", "aXb,aXb,ab,,1"),                       // no save in the pane that only follows
        ("undo_in_the_other_window_takes_it_back_everywhere", "YabX,abX,ab,ab,abX,YabX"),
        ("a_burst_is_one_step_in_both", "abc,[]"),
        ("undo_with_no_history_of_its_own_still_follows", "ab,ab,false,ab"),
        ("the_caret_and_scroll_of_the_other_editor_stay", "6,4,0"),
        ("an_editor_with_other_text_is_left_alone", "Xab,other"),
        ("typing_during_a_save_is_never_doubled", "xy,xy,xy,xy,xy"),
        ("an_outside_write_is_merged_once", r#"["Aone\ntwo\n","Aone\ntwo\n","Aone\ntwo\n"]"#),
        ("a_save_that_meets_foreign_bytes_carries_the_other_editor", "AE,AE,AE"),
        ("a_failed_save_leaves_every_editor_dirty", ",,,A,AB,AB,AB"),
        ("a_background_tab_never_writes_older_text", r#"["ABone\ntwo\n","ABone\ntwo\n","ABone\ntwo\n"]"#),
        ("keys_in_one_pane_while_the_other_saves_are_not_lost_with_the_window", "1,aLATE,b,0,0"),
        ("keys_still_on_their_way_when_the_window_closes_are_saved", "LASTKEYS,0,0"),
        ("a_window_that_cannot_save_hands_over_its_text_and_never_mixes_notes", r#"[["M","N0"],"KEEP","clean","","",0]KEEPclean"#),
        ("a_pane_whose_tab_left_never_saves_it_under_the_next_name", ",false,other,true,1,MINE,other"),
        ("a_window_that_cannot_save_hands_over_its_text_even_when_the_main_pane_cannot_save_either", "M:MAIN+N0:KEEP,0"),
        ("a_tab_stays_where_it_is_when_the_pane_it_goes_to_closes_first", "false,1,X,X,false"),
        ("another_tab_in_front_during_a_save_does_not_double_the_text", "xy,xy,xy,other"),
        ("keys_of_a_layout_we_do_not_know_go_back_as_they_came", r#"["yes",{"a":[1]},7,["new"],null]"#),
        ("a_plugin_that_hears_of_a_closing_window_still_finds_its_panes", "true,true,1,0"),
        ("a_window_that_opens_for_a_layout_that_is_gone_goes_again", "false,true"),
    ];
    assert_eq!(ev(&c, "Object.keys(CASES).join()"), want.map(|w| w.0).join(","), "every case is checked here");
    let mut bad = vec![];
    for (n, w) in want {
        let got = run(&c, &format!("CASES.{n}()"));
        let errs = ev(&c, "errs.join()");
        if got != w || !errs.is_empty() { bad.push(format!("{n}: {got}, want {w} {errs}")); }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn random_typing_undo_and_saves_keep_every_editor_and_the_disk_equal() {
    assert_eq!(run(&ctx(), "fuzzAll(false, 200)"), "0 of 200");
}

#[test]
fn random_typing_with_another_program_writing_loses_and_doubles_nothing() {
    assert_eq!(run(&ctx(), "fuzzAll(true, 200)"), "0 of 200");
}
