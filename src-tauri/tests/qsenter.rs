// SPDX-License-Identifier: GPL-3.0-or-later
//! goal qs-enter: where a quick switcher (Ctrl+O) pick opens. Runs the REAL `qsItems` / `qsOpenNote` / `qsOpenHow` /
//! `rowOpen` / `openNewTab` out of ui/main.js in JavaScriptCore (same engine as the webview, same pinned dev-dep as
//! rpane.rs) over a stubbed tab group; `navigate` (the replace primitive, covered by the opentab gate) is stubbed to
//! "the active tab now shows NAME". Expected strips = the harness gate pair 997-qsenter + 997-qsenterstock, observed
//! black-box on stock Obsidian 1.13.7: plain Enter REPLACES the active tab (no dedup jump, unchanged when it already
//! shows the pick, fills the empty leaf, a PINNED active tab -> new tab at the END); Ctrl+Enter (Cmd+Enter on macOS)
//! = new tab RIGHT of the active one, never deduped. Negative: the pre-change Enter (dedup jump / push at the end)
//! fails `enter_replaces_the_active_tab`.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn main_js() -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui/main.js");
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}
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

const STUB: &str = r#"
var G = { tabs: [], active: -1, editor: { value: '' }, lpLines: 0 };
var OS_MAC = false, PVHOST = null, qsCreateOff = false, notesCache = [], mruList = [], qsCanvases = [], qsFiles = [];
var CALLS = [];
function fg() { return G; }
function mkTab(n) { return { name: n, mode: 'lp' }; }
function twOpen(f) { return f; }
async function act(name, attrs, f) { return f({ attrs: {} }); }
async function flushSave() {}
async function loadActive() {}
async function navigate(g, name) { CALLS.push('navigate'); if (g.active < 0) { g.tabs.push(mkTab(name)); g.active = 0; } else g.tabs[g.active].name = name; }
async function openInTab(name) { CALLS.push('openInTab'); }
async function splitWith() { CALLS.push('split'); }
async function openCanvas() {} async function qsOpenFile() {}
function qsFocusEd() {}
function tord() { return G.tabs.map(function (t, i) { return t.name + (t.pinned ? '^' : '') + (i === G.active ? '*' : ''); }).join('|'); }
function pick(n, ev) { var it = qsItems().find(function (x) { return x.label === n; }); DONE = ''; it.run(ev || {}).then(function () { DONE = 'ok'; }, function (e) { DONE = 'ERR ' + e; }); }
var DONE = '';
"#;

fn ctx() -> javascriptcore::Context {
    let src = main_js();
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(STUB);
    if let Some(e) = ctx.exception() { panic!("stub: {}", e.to_str()); }
    let mk = src.lines().find(|l| l.starts_with("const modKey = ")).expect("const modKey not in ui/main.js");
    ctx.evaluate(&mk.replacen("const ", "var ", 1));
    for f in ["qsItems", "qsOpenNote", "qsOpenHow", "rowOpen", "openNewTab"] {
        let body = func(&src, f).unwrap_or_else(|| panic!("{f} not in ui/main.js"));
        ctx.evaluate(&body);
        if let Some(e) = ctx.exception() { panic!("{f} did not load: {}", e.to_str()); }
    }
    ev(&ctx, "notesCache = ['Alpha', 'Beta', 'Gamma', 'Delta', 'Epsilon', 'NewPinned', 'NewPlain']");
    ctx
}

fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() { panic!("{js}: threw {}", e.to_str()); }
    v
}

/// one switcher pick of `n` with `ev` (a key event literal); returns the strip after it (a = active, ^ = pinned)
fn qs(c: &javascriptcore::Context, n: &str, ev_: &str) -> String {
    ev(c, &format!("pick('{n}', {ev_})"));
    assert_eq!(ev(c, "DONE"), "ok", "pick {n} {ev_} did not settle");
    ev(c, "tord()")
}
const ENTER: &str = "{}";
const CTRL: &str = "{ctrlKey: true}";

#[test]
fn enter_replaces_the_active_tab() {
    let c = ctx();
    assert_eq!(qs(&c, "Alpha", ENTER), "Alpha*", "S1: the empty leaf (no tab) takes the pick");
    assert_eq!(qs(&c, "Beta", CTRL), "Alpha|Beta*", "S2: Ctrl+Enter = a new tab");
    assert_eq!(qs(&c, "Alpha", ENTER), "Alpha|Alpha*", "S3: open in another tab -> the ACTIVE tab is replaced, no jump");
    assert_eq!(qs(&c, "Alpha", ENTER), "Alpha|Alpha*", "S4: the active tab already shows it -> unchanged");
    assert_eq!(ev(&c, "CALLS.indexOf('openInTab')"), "-1", "never the old dedup/push path");
}

#[test]
fn ctrl_enter_opens_right_of_the_active_tab_and_never_dedups() {
    let c = ctx();
    ev(&c, "G.tabs = [mkTab('Alpha'), mkTab('Alpha')]; G.active = 0");
    assert_eq!(qs(&c, "Gamma", CTRL), "Alpha|Gamma*|Alpha", "S6: right of the active tab, not at the end");
    assert_eq!(qs(&c, "Alpha", CTRL), "Alpha|Gamma|Alpha*|Alpha", "S7: already open elsewhere -> still a new tab");
    assert_eq!(qs(&c, "Delta", ENTER), "Alpha|Gamma|Delta*|Alpha", "S8: Enter replaces the active one");
}

#[test]
fn macos_cmd_enter_is_the_new_tab_chord() {
    let c = ctx();
    ev(&c, "OS_MAC = true; G.tabs = [mkTab('Alpha')]; G.active = 0");
    assert_eq!(qs(&c, "Beta", "{metaKey: true}"), "Alpha|Beta*", "Cmd+Enter on macOS = new tab");
    assert_eq!(qs(&c, "Gamma", CTRL), "Alpha|Gamma*", "Ctrl+Enter on macOS is not the modifier -> replace");
}

#[test]
fn pinned_active_tab_is_kept_and_the_pick_is_appended() {
    let c = ctx();
    ev(&c, "G.tabs = [mkTab('Alpha'), mkTab('Gamma'), mkTab('Delta'), mkTab('Alpha')]; G.active = 2; G.tabs[2].pinned = true");
    assert_eq!(qs(&c, "Epsilon", ENTER), "Alpha|Gamma|Delta^|Alpha|Epsilon*", "S10: pinned -> new tab at the END");
    ev(&c, "G.active = 0; G.tabs[0].pinned = true");
    assert_eq!(qs(&c, "Gamma", ENTER), "Alpha^|Gamma|Delta^|Alpha|Epsilon|Gamma*", "S13: pinned + open elsewhere -> appended, no jump");
    ev(&c, "G.active = 0");
    assert_eq!(qs(&c, "Beta", CTRL), "Alpha^|Beta*|Gamma|Delta^|Alpha|Epsilon|Gamma", "S15: pinned + Ctrl+Enter -> right of it");
}

#[test]
fn create_chords_place_like_enter() {
    // qsCreateNote ends in qsOpenHow(name, how): "cur" = Enter / Shift+Enter, "tab" = Ctrl(+Shift)+Enter
    let c = ctx();
    ev(&c, "G.tabs = [mkTab('Alpha'), mkTab('Beta')]; G.active = 0; G.tabs[0].pinned = true");
    ev(&c, "DONE=''; qsOpenHow('NewPinned', 'cur').then(function(){DONE='ok'})");
    assert_eq!((ev(&c, "DONE"), ev(&c, "tord()")), ("ok".into(), "Alpha^|Beta|NewPinned*".into()), "S17: pinned + Shift+Enter -> END");
    ev(&c, "G.active = 0; G.tabs[0].pinned = false");
    ev(&c, "DONE=''; qsOpenHow('NewPlain', 'cur').then(function(){DONE='ok'})");
    assert_eq!((ev(&c, "DONE"), ev(&c, "tord()")), ("ok".into(), "NewPlain*|Beta|NewPinned".into()), "S19: Shift+Enter replaces");
    ev(&c, "DONE=''; qsOpenHow('NewCtrl', 'tab').then(function(){DONE='ok'})");
    assert_eq!((ev(&c, "DONE"), ev(&c, "tord()")), ("ok".into(), "NewPlain|NewCtrl*|Beta|NewPinned".into()), "S20: Ctrl+Shift+Enter right of active");
}

#[test]
fn registered_files_open_in_their_view_and_disappear_on_unload() {
    let c = javascriptcore::Context::new();
    let src = main_js();
    for name in ["pluginFileType", "explorerFiles", "qsOpenFile"] {
        ev(&c, &func(&src, name).unwrap_or_else(|| panic!("missing {name}")));
    }
    ev(&c, r#"
        var entries = ['note.md','board.canvas','a.pdf','gone.pdf','clip.mp4','folder/lab.IPYNB','data.txt','.hidden/data.txt','x.xyz'];
        var files = entries.map(path => ({path, extension: path.split('.').pop().toLowerCase()}));
        var types = {md:'markdown', canvas:'canvas', pdf:'pdf', ipynb:'notebook', txt:'text'};
        var opens = [], Ed = {isImg:()=>false, isPdf:p=>p.endsWith('.pdf'), isAudio:()=>false};
        var PLG = {app: {
            viewRegistry: {typeByExtension:types, isExtensionRegistered:e=>Object.hasOwn(types,e), getTypeByExtension:e=>types[e],
                getViewCreatorByType:t=>t==='missing'?undefined:()=>{}},
            vault: {getFiles:()=>files, getFileByPath:p=>files.find(f=>f.path===p)},
            workspace: {getLeaf:how=>({openFile:f=>opens.push([how,f.path])})}
        }};
        function rows() { return explorerFiles(['a.pdf'], ['clip.mp4']).join(','); }
        function openPdf() { opens.push('pdf'); }
    "#);
    assert_eq!(ev(&c, "rows()"), "a.pdf,clip.mp4,folder/lab.IPYNB,data.txt");
    ev(&c, "qsOpenFile('folder/lab.IPYNB', {}); qsOpenFile('data.txt', {metaKey:true}); qsOpenFile('a.pdf', {});");
    assert_eq!(ev(&c, "JSON.stringify(opens)"), r#"[[false,"folder/lab.IPYNB"],["tab","data.txt"],"pdf"]"#);
    ev(&c, "delete types.ipynb; types.txt='missing'; qsOpenFile('data.txt', {}); qsOpenFile('x.xyz', {});");
    assert_eq!(ev(&c, "rows()"), "a.pdf,clip.mp4");
    assert_eq!(ev(&c, "opens.length"), "3");
    assert_eq!(ev(&c, "PLG=null; rows()"), "a.pdf,clip.mp4");
}

#[test]
fn plugins_can_walk_the_root_and_patch_the_mobile_adapter_separately() {
    let c = javascriptcore::Context::new();
    ev(&c, r#"
        var window = {}, K = {Events: class {}, host: {}, exportClasses: {}};
        class TextEncoder {} class TextDecoder {} class URL {} class URLSearchParams {}
    "#);
    ev(&c, include_str!("../../ui/plugins/api-vault.js"));
    ev(&c, "window.__osApiParts['vault:model'](K)");
    assert_eq!(ev(&c, "K.vault.root === K.vault.getRoot()"), "true");
    ev(&c, "K.exportClasses.CapacitorAdapter.prototype.watchAndList = () => {}");
    assert_eq!(ev(&c, "'watchAndList' in K.adapter"), "false");
}
