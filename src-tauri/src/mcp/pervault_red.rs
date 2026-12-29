// SPDX-License-Identifier: GPL-3.0-or-later
/* #563: the MCP switch is per vault. There is no master switch: the Settings switch is the
   open vault's own "served", vault A on never serves vault B, and a config written with the
   old master switch is migrated without widening anything (cfg.rs header, MIGRATION).
   These tests use only the API that existed before (Access::from_cfg / served, Key,
   Change::Served / Bind / Mode, change_from_page, cfgstore), so the same file builds on
   develop 79ea367c and shows each rule failing there (mutation proof in coord/i563/READY). */
use super::cfg::*;
use crate::cfgstore::{read_value_in, update_in, Op};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

const V: &str = "0123456789abcdef0123456789abcdef";
const W: &str = "fedcba9876543210fedcba9876543210";
const X: &str = "00112233445566778899aabbccddeeff";
const FA: &str = "11:22";
const FB: &str = "33:44";
const FX: &str = "55:66";

fn key(id: &str, f: &str) -> Key {
    Key { id: id.into(), folder: Some(f.into()) }
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pervault-{tag}-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// a config file holding `start`, `ops` written through cfgstore (the only writer): the raw
/// stored JSON after, and the file (to tamper with it like an older build or an editor would)
fn stored(tag: &str, start: Value, ops: &[Change]) -> (Value, PathBuf, PathBuf) {
    let d = tmp(tag);
    let (cfg, locks) = (d.join(".opensidian.json"), d.join("locks"));
    fs::write(&cfg, start.to_string()).unwrap();
    let ops: Vec<Op> = ops.iter().cloned().map(Op::Agent).collect();
    update_in(&locks, &cfg, &ops).unwrap();
    (read_value_in(&locks, &cfg), cfg, locks)
}

#[test]
fn pervault_gate_is_the_vaults_own_switch_only() {
    // a per-vault config: A on, B off. The old "enabled" key (false here) is not read
    let acc = Access::from_cfg(&json!({KEY: {"perVault": true, "enabled": false, "vaults": {
        V: {"folder": FA, "served": true}, W: {"folder": FB, "served": false}}}}));
    assert!(acc.served(&key(V, FA)), "vault A's own switch serves A, with no master switch");
    assert!(!acc.served(&key(W, FB)), "vault A on does not serve vault B");
    // the same entry bound to another folder at A's path is still not served
    assert!(!acc.served(&key(V, "9:9")));
}

#[test]
fn pervault_switching_a_vault_on_leaves_the_old_master_key_as_it_was() {
    let (v, _, _) = stored(
        "on",
        json!({KEY: {"enabled": false, "vaults": {W: {"folder": FB, "served": true}}}}),
        &[Change::Bind { vault: V.into(), folder: FA.into() }, Change::Served { vault: V.into(), on: true }],
    );
    assert_eq!(v[KEY]["enabled"], json!(false), "the old key stays on disk unchanged (downgrade safety)");
    let acc = Access::from_cfg(&v);
    assert!(acc.served(&key(V, FA)));
    assert!(!acc.served(&key(W, FB)), "B (on under a master switch that was off) stays off: never widened");
}

#[test]
fn pervault_migration_global_on_keeps_granted_vaults_and_no_others() {
    // global ON: A switched on (consented), B configured but never switched on, X an entry
    // from before per-vault access (no folder, no served: it was served by the master switch)
    let old = json!({KEY: {"enabled": true, "vaults": {
        V: {"folder": FA, "served": true, "mode": "edit"},
        W: {"folder": FB, "mode": "read"},
        X: {"mode": "suggest"}}}});
    let before = Access::from_cfg(&old);
    assert!(before.served(&key(V, FA)) && !before.served(&key(W, FB)) && before.served(&key(X, FX)));
    // any write stores what each vault had (an unrelated change of B's mode here)
    let (v, cfg, locks) = stored("mig-on", old, &[Change::Mode { vault: W.into(), mode: "suggest".into() }]);
    assert_eq!(v[KEY]["perVault"], json!(true), "the marker");
    assert_eq!(v[KEY]["enabled"], json!(true), "the old key left as it was");
    assert_eq!(
        (&v[KEY]["vaults"][V]["served"], &v[KEY]["vaults"][W]["served"], &v[KEY]["vaults"][X]["served"]),
        (&json!(true), &json!(false), &json!(true))
    );
    // read once, then ignored: the old key flipped off on disk (an older build, an editor)
    // no longer turns a vault off, and flipped on turns none on
    let mut t = read_value_in(&locks, &cfg);
    t[KEY]["enabled"] = json!(false);
    fs::write(&cfg, t.to_string()).unwrap();
    let acc = Access::from_cfg(&read_value_in(&locks, &cfg));
    assert!(acc.served(&key(V, FA)), "A keeps its own switch");
    assert!(!acc.served(&key(W, FB)));
}

#[test]
fn pervault_migration_global_off_turns_every_vault_off() {
    let old = json!({KEY: {"enabled": false, "vaults": {
        V: {"folder": FA, "served": true}, X: {"mode": "edit"}}}});
    let before = Access::from_cfg(&old);
    assert!(!before.served(&key(V, FA)) && !before.served(&key(X, FX)), "nothing was served");
    let (v, cfg, locks) = stored("mig-off", old, &[Change::Mode { vault: W.into(), mode: "read".into() }]);
    assert_eq!((&v[KEY]["vaults"][V]["served"], &v[KEY]["vaults"][X]["served"]), (&json!(false), &json!(false)));
    assert_eq!(v[KEY]["enabled"], json!(false), "the old key left as it was");
    // the old key switched on later (an older build's master switch) serves nothing here
    let mut t = read_value_in(&locks, &cfg);
    t[KEY]["enabled"] = json!(true);
    fs::write(&cfg, t.to_string()).unwrap();
    let acc = Access::from_cfg(&read_value_in(&locks, &cfg));
    assert!(!acc.served(&key(V, FA)) && !acc.served(&key(X, FX)));
}

#[test]
fn pervault_a_page_cannot_ask_for_a_switch_of_every_vault() {
    for on in [true, false] {
        assert!(change_from_page(&json!({"enabled": on}), V).is_err(), "{{\"enabled\": {on}}} is refused");
    }
    assert_eq!(change_from_page(&json!({"served": true}), V), Ok(Change::Served { vault: V.into(), on: true }));
}
