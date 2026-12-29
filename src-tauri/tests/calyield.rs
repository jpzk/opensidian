// SPDX-License-Identifier: GPL-3.0-or-later
//! T2 0910-dev blocker plgtb: the core Calendar (on by default since operator 2026-12-13) and the community
//! Calendar plugin 1.5.10 (id "calendar") carry the same palette names ("Calendar: Open Weekly Note", ...).
//! In a vault that uses the community plugin and never chose for the core one, both answered and the palette
//! ran the core row: its confirm modal came up ([modal:calnew], conf=1) and the community plugin wrote no
//! weekly note. Runs the REAL ui/calendar.js `CAL.boot()` / `CAL.community()` in JavaScriptCore (the webview's
//! engine, as filerec_ui.rs / rpane.rs) against a stub backend + plugin host.
//!
//! Positive: no stored record + the community plugin loaded -> the core one yields (off, nothing written);
//! the community plugin unloaded again -> the core default (on) comes back.
//! Negatives: a stored enabled:true still runs beside it (967-calendar CAL-I3), a stored enabled:false stays
//! off; without the community plugin an untouched vault stays on (967-calendar, rside); an unreadable store
//! stays off; a user's toggle (save) is a choice the community plugin no longer overrides.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

const STUB: &str = r#"
var REC = null, LSFAIL = false, WRITES = 0, COMM = null, DONE = '';
var window = { addEventListener: function () {} };
var document = { addEventListener: function () {}, removeEventListener: function () {}, getElementById: function () { return null; } };
var performance = { now: function () { return 0; } };
var state = null;
function inv(cmd, a) {
  if (cmd === 'vault_id') return Promise.resolve('v1');
  if (cmd === 'ls_get') return LSFAIL ? Promise.reject(new Error('store')) : Promise.resolve(REC);
  if (cmd === 'ls_set') { WRITES++; REC = a.value; return Promise.resolve(null); }
  return Promise.reject(new Error('unexpected ' + cmd));
}
function dnMoment() { return Promise.resolve(null); }
window.__osPluginHost = { app: { internalPlugins: { config: {}, plugins: {} },
  plugins: { getPlugin: function (id) { return id === 'calendar' ? COMM : null; } } } };
function run(p) { DONE = 'pending'; p.then(function () { DONE = 'ok'; }, function (e) { DONE = 'err:' + e.message; }); }
"#;

fn ctx() -> javascriptcore::Context {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let src = std::fs::read_to_string(root.join("ui/calendar.js")).unwrap();
    let c = javascriptcore::Context::new();
    c.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    c.evaluate(STUB);
    if let Some(e) = c.exception() { panic!("stub: {}", e.to_str()); }
    c.evaluate(&src);
    if let Some(e) = c.exception() { panic!("calendar.js did not load: {}", e.to_str()); }
    assert_eq!(ev(&c, "typeof CAL.boot"), "function");
    c
}

fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() { panic!("{js}: {}", e.to_str()); }
    v
}

/// await a promise-returning call (JSC drains the microtask queue between evaluations)
fn wait(c: &javascriptcore::Context, call: &str) {
    ev(c, &format!("run(Promise.resolve({call}))"));
    for _ in 0..50 {
        if ev(c, "DONE") != "pending" { break; }
        ev(c, "0");
    }
    assert_eq!(ev(c, "DONE"), "ok", "{call}");
}

/// community: the community plugin is loaded (as api-core.js enable() reports it) or not
fn boot(c: &javascriptcore::Context, rec: &str, community: bool) {
    ev(c, &format!("REC = {rec}; COMM = {}", if community { "{ id: 'calendar' }" } else { "null" }));
    wait(c, "CAL.boot()");
}

fn on(c: &javascriptcore::Context) -> String { ev(c, "String(CAL.plugin.enabled)") }

#[test]
fn core_default_yields_to_the_loaded_community_calendar() {
    // the plgtb order: the core boots first (community not loaded yet), then api-core.js reports the load
    let c = ctx();
    boot(&c, "null", false);
    assert_eq!(on(&c), "true", "untouched vault, no community plugin: on by default");
    ev(&c, "COMM = { id: 'calendar' }");
    wait(&c, "CAL.community()");
    assert_eq!(on(&c), "false", "community Calendar loaded, no stored choice: the core default yields");
    assert_eq!(ev(&c, "String(CAL.on())"), "false", "no core commands / tab while yielding");
    assert_eq!(ev(&c, "String(WRITES)"), "0", "yielding is not a choice: nothing written");
    ev(&c, "COMM = null");
    wait(&c, "CAL.community()");
    assert_eq!(on(&c), "true", "community plugin unloaded: the core default comes back");
    assert_eq!(ev(&c, "String(WRITES)"), "0");
}

#[test]
fn community_already_loaded_at_boot_keeps_the_core_off() {
    // a page that boots the core with the community plugin already registered (vault re-entry)
    let c = ctx();
    boot(&c, "null", true);
    assert_eq!(on(&c), "false");
    assert_eq!(ev(&c, "String(WRITES)"), "0");
}

#[test]
fn a_stored_choice_wins_over_the_community_plugin() {
    let c = ctx();
    boot(&c, "{ enabled: true, settings: {} }", true);
    assert_eq!(on(&c), "true", "explicit on: both run side by side (967-calendar CAL-I3)");
    wait(&c, "CAL.community()");
    assert_eq!(on(&c), "true", "a later community load does not override an explicit on");
    let c = ctx();
    boot(&c, "{ enabled: false, settings: {} }", false);
    assert_eq!(on(&c), "false", "explicit off stays off (CAL-I4)");
    wait(&c, "CAL.community()");
    assert_eq!(on(&c), "false", "the community plugin leaving does not switch an explicit off on");
}

#[test]
fn unreadable_store_stays_off_and_a_toggle_is_a_choice() {
    let c = ctx();
    ev(&c, "LSFAIL = true");
    boot(&c, "null", false);
    assert_eq!(on(&c), "false", "store unreadable: stay off (never flip a vault the user switched off)");
    wait(&c, "CAL.community()");
    assert_eq!(on(&c), "false", "community() does not flip an unread vault on");
    // a user toggles the core on while the community plugin runs: that choice holds
    let c = ctx();
    ev(&c, "state = {}");
    boot(&c, "null", true);
    assert_eq!(on(&c), "false");
    wait(&c, "CAL.plugin.toggle(true)");
    assert_eq!(on(&c), "true");
    assert_eq!(ev(&c, "String(WRITES > 0 && REC && REC.enabled === true)"), "true", "the toggle is stored");
    wait(&c, "CAL.community()");
    assert_eq!(on(&c), "true", "a stored on is not undone by the next community() call");
}
