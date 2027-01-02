// SPDX-License-Identifier: GPL-3.0-or-later
//! #425 "plugin section split": the pure rules of the Core plugins pane + nav group, the REAL
//! `__osCoreSplit` out of ui/plugins/settings.js, run in JavaScriptCore (as tests/filerec_ui.rs).
//! Expected values = harness gate plgnav / plgnavstock (stock Obsidian 1.13.7 observed, goal/plcfg
//! INVENTORY L3-L5): pane rows a-z by name (PN-04), the nav group = enabled core plugins that have an
//! options pane, a-z (PN-03, PN-08), the search matches name OR description case-insensitively (PN-07).
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn ctx() -> javascriptcore::Context {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let src = std::fs::read_to_string(root.join("ui/plugins/settings.js")).unwrap();
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    // no __osPluginHost: the script defines the pure helpers, then returns before touching the app
    ctx.evaluate("var window = {}; var document = { readyState: 'complete', addEventListener() {} };");
    ctx.evaluate(&src);
    if let Some(e) = ctx.exception() { panic!("settings.js did not load: {}", e.to_str()); }
    for f in ["order", "group", "hit"] {
        assert_eq!(ctx.evaluate(&format!("typeof window.__osCoreSplit.{f}")).unwrap().to_str().as_str(), "function", "__osCoreSplit.{f} missing");
    }
    ctx
}

fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).unwrap().to_str().to_string();
    if let Some(e) = c.exception() { panic!("{js}: {}", e.to_str()); }
    v
}

// the four core plugins ours implements, deliberately out of order
const LIST: &str = r#"[
  {id:"file-recovery",name:"File recovery",desc:"Snapshots are only saved for Markdown files.",on:true,pane:"core-file-recovery"},
  {id:"daily-notes",name:"Daily notes",desc:"Open or create today's note from a folder, a date format and a template.",on:true,pane:"core-daily-notes"},
  {id:"audio-recorder",name:"Audio recorder",desc:"Record audio notes and save them as attachments.",on:true,pane:null},
  {id:"canvas",name:"Canvas",desc:"Open and edit .canvas files.",on:true,pane:"core-canvas"}]"#;

fn ids(c: &javascriptcore::Context, f: &str, list: &str) -> String {
    ev(c, &format!("window.__osCoreSplit.{f}({list}).map(x => x.id).join('|')"))
}

#[test]
fn pane_rows_are_a_to_z_by_name_pn04() {
    let c = ctx();
    assert_eq!(ids(&c, "order", LIST), "audio-recorder|canvas|daily-notes|file-recovery");
    // the input is not reordered in place (the caller's list stays as it was)
    assert_eq!(ev(&c, &format!("(l => (window.__osCoreSplit.order(l), l[0].id))({LIST})")), "file-recovery");
}

#[test]
fn nav_group_is_enabled_with_a_pane_a_to_z_pn03() {
    let c = ctx();
    // Audio recorder has no pane: never in the group, even when on
    assert_eq!(ids(&c, "group", LIST), "canvas|daily-notes|file-recovery");
}

#[test]
fn nav_group_follows_a_switch_pn08() {
    let c = ctx();
    let off = |id: &str| format!("({LIST}).map(x => x.id === {id:?} ? Object.assign(x, {{on: false}}) : x)");
    assert_eq!(ids(&c, "group", &off("daily-notes")), "canvas|file-recovery");
    assert_eq!(ids(&c, "group", &off("canvas")), "daily-notes|file-recovery");
    // every core plugin off: an empty group (the nav paints no heading for it)
    assert_eq!(ev(&c, &format!("window.__osCoreSplit.group(({LIST}).map(x => Object.assign(x, {{on: false}}))).length")), "0");
}

#[test]
fn search_matches_name_or_description_case_insensitively_pn07() {
    let c = ctx();
    let hits = |q: &str| ev(&c, &format!("window.__osCoreSplit.order({LIST}).filter(x => window.__osCoreSplit.hit({q:?}, x.name, x.desc)).map(x => x.id).join('|')"));
    assert_eq!(hits("snapshots"), "file-recovery", "description match");
    assert_eq!(hits("daily"), "daily-notes", "name match");
    assert_eq!(hits("DAILY"), "daily-notes", "case-insensitive");
    assert_eq!(hits("notes"), "audio-recorder|daily-notes", "name or description");
    assert_eq!(hits("zzqq"), "", "no match: no row");
    assert_eq!(hits(""), "audio-recorder|canvas|daily-notes|file-recovery", "cleared: every row");
    assert_eq!(hits("   "), "audio-recorder|canvas|daily-notes|file-recovery", "blank: every row");
}

#[test]
fn negative_community_pane_builds_no_core_row_pn05() {
    // source check: the Community plugins pane builder no longer paints core switch rows
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let s = std::fs::read_to_string(root.join("ui/plugins/settings.js")).unwrap();
    let a = s.find("function buildCommunity").expect("buildCommunity");
    let body = &s[a..a + s[a..].find("function buildCore").expect("buildCore")];
    assert!(!body.contains("dataset.core"), "#425: the Community plugins pane still builds core rows");
    assert!(!body.contains("coreList()"), "#425: the Community plugins pane still lists core plugins");
}
