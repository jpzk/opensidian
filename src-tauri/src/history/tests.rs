// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
//! Invariant tests for the history store (temp dirs, std only).

use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

static N: AtomicU64 = AtomicU64::new(0);

/// Temp dir removed on drop.
struct Tmp(PathBuf);

impl Tmp {
    fn new(tag: &str) -> Tmp {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let p = std::env::temp_dir().join(format!(
            "osy-hist-{tag}-{}-{}-{nanos}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// app_data and vault as siblings under one temp dir.
struct Fx {
    _t: Tmp,
    app: PathBuf,
    vault: PathBuf,
}

fn fx(tag: &str) -> Fx {
    let t = Tmp::new(tag);
    let app = t.0.join("appdata");
    let vault = t.0.join("vault");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(&vault).unwrap();
    Fx { _t: t, app, vault }
}

fn open(f: &Fx) -> Store {
    Store::open(&f.app, "v1", &f.vault, Config::default()).unwrap()
}

fn write(f: &Fx, p: &str, b: &[u8]) {
    let dst = f.vault.join(p);
    fs::create_dir_all(dst.parent().unwrap()).unwrap();
    fs::write(dst, b).unwrap();
}

fn stored(o: Outcome) -> Entry {
    match o {
        Outcome::Stored(e) => e,
        other => panic!("expected Stored, got {other:?}"),
    }
}

// ---- layout / validation ------------------------------------------------

#[test]
fn store_root_is_app_data_history_vault_id() {
    let f = fx("root");
    let s = open(&f);
    assert_eq!(s.root(), fs::canonicalize(f.app.join("history").join("v1")).unwrap());
    assert!(!s.root().starts_with(s.vault_root()));
    assert!(s.root().join("store.json").is_file());
    assert!(s.root().join("index.log").is_file());
    assert!(s.root().join("objects").is_dir());
}

#[test]
fn refuses_store_inside_vault_and_creates_nothing() {
    let f = fx("inside");
    let app_in_vault = f.vault.join(".appdata");
    let r = Store::open(&app_in_vault, "v1", &f.vault, Config::default());
    assert!(matches!(r, Err(HistoryError::StoreInsideVault)));
    assert!(!app_in_vault.exists(), "nothing may be created inside the vault");
    // the vault itself as app data dir
    assert!(matches!(
        Store::open(&f.vault, "v1", &f.vault, Config::default()),
        Err(HistoryError::StoreInsideVault)
    ));
}

#[test]
fn store_bound_to_its_vault_id() {
    let f = fx("meta");
    drop(open(&f));
    let other = f.app.join("history").join("v2");
    fs::create_dir_all(&other).unwrap();
    fs::copy(f.app.join("history/v1/store.json"), other.join("store.json")).unwrap();
    assert!(matches!(
        Store::open(&f.app, "v2", &f.vault, Config::default()),
        Err(HistoryError::Meta(_))
    ));
}

#[test]
fn vault_id_and_path_validation() {
    for bad in ["", "a/b", "..", "a b", "x\0", "a".repeat(65).as_str()] {
        assert!(validate_vault_id(bad).is_err(), "{bad:?}");
    }
    validate_vault_id("Abc_09-z").unwrap();
    for bad in ["", "/abs", "a//b", "./a", "a/../b", "..", "a\\b", "C:/x", "a/", "n\0ul"] {
        assert!(validate_path(bad).is_err(), "{bad:?}");
    }
    for ok in ["a.md", "dir/sub/n.md", ".obsidian/app.json", "tab\tand\nnl.md", "ünï.md"] {
        validate_path(ok).unwrap();
    }
    let f = fx("val");
    let mut s = open(&f);
    assert!(matches!(s.snapshot_before_overwrite("../escape", 1), Err(HistoryError::InvalidPath(_))));
}

#[cfg(unix)]
#[test]
fn private_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let f = fx("perm");
    let mut s = open(&f);
    write(&f, "a.md", b"secret");
    let e = stored(s.snapshot_before_overwrite("a.md", 1).unwrap());
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(s.root()), 0o700);
    assert_eq!(mode(&s.root().join("index.log")), 0o600);
    assert_eq!(mode(&s.root().join("store.json")), 0o600);
    assert_eq!(mode(&s.cas.path_of(e.sha.as_deref().unwrap())), 0o600);
}

// ---- CAS ----------------------------------------------------------------

#[test]
fn cas_dedups_and_detects_corruption() {
    let f = fx("cas");
    let mut s = open(&f);
    write(&f, "a.md", b"same");
    write(&f, "b.md", b"same");
    let a = stored(s.record_own_save("a.md", 1).unwrap());
    let b = stored(s.record_own_save("b.md", 2).unwrap());
    assert_eq!(a.sha, b.sha);
    let sha = a.sha.unwrap();
    assert_eq!(sha, cas::sha_hex(b"same"));
    assert_eq!(s.read_blob(&sha).unwrap(), b"same");
    fs::write(s.cas.path_of(&sha), b"tampered").unwrap();
    assert!(matches!(s.read_blob(&sha), Err(HistoryError::BlobMismatch(_))));
    assert!(matches!(s.read_blob("../../etc"), Err(HistoryError::NotFound(_))));
}

// ---- invariant: snapshot before overwrite -------------------------------

#[test]
fn snapshot_before_overwrite_keeps_old_bytes() {
    let f = fx("ovw");
    let mut s = open(&f);
    write(&f, "n.md", b"v1");
    let pre = stored(s.snapshot_before_overwrite("n.md", 10).unwrap());
    assert_eq!(pre.reason, Reason::PreWrite);
    write(&f, "n.md", b"v2"); // the app's save
    let own = stored(s.record_own_save("n.md", 11).unwrap());
    assert_eq!(own.reason, Reason::OwnSave);
    // next save: v2 already stored -> nothing new, but still guaranteed
    assert_eq!(s.snapshot_before_overwrite("n.md", 12).unwrap(), Outcome::Unchanged);
    write(&f, "n.md", b"v3");
    let vs = s.versions("n.md");
    assert_eq!(vs.len(), 2);
    assert_eq!(s.read_version(vs[0].seq).unwrap(), b"v2");
    assert_eq!(s.read_version(vs[1].seq).unwrap(), b"v1");
}

// #474 autosave: the process-wide clone counter (write_note span attr fh_cloned) counts every
// entry Store::versions hands out. Other tests run in parallel and only ever ADD, so the check
// is a lower bound.
#[test]
fn versions_feeds_the_process_wide_clone_counter_474() {
    let f = fx("fhcnt");
    let mut s = open(&f);
    write(&f, "n.md", b"v1");
    s.record_own_save("n.md", 10).unwrap();
    write(&f, "n.md", b"v2");
    s.record_own_save("n.md", 11).unwrap();
    let before = super::ENTRIES_CLONED.load(Ordering::Relaxed);
    let n = s.versions("n.md").len() as u64;
    assert_eq!(n, 2);
    assert!(super::ENTRIES_CLONED.load(Ordering::Relaxed) >= before + n);
}

#[test]
fn every_overwritten_state_is_recoverable() {
    let f = fx("chain");
    let mut s = open(&f);
    let states: Vec<Vec<u8>> = (0..20).map(|i| format!("state {i}").into_bytes()).collect();
    write(&f, "n.md", &states[0]);
    for (i, next) in states.iter().enumerate().skip(1) {
        s.snapshot_before_overwrite("n.md", i as u64).unwrap();
        write(&f, "n.md", next); // no record_own_save: invariant must hold anyway
    }
    let have: Vec<Vec<u8>> = s.versions("n.md").iter().map(|e| s.read_version(e.seq).unwrap()).collect();
    for st in &states[..states.len() - 1] {
        assert!(have.contains(st), "lost {:?}", String::from_utf8_lossy(st));
    }
}

#[test]
fn missing_file_before_overwrite_is_noop() {
    let f = fx("new");
    let mut s = open(&f);
    assert_eq!(s.snapshot_before_overwrite("new.md", 1).unwrap(), Outcome::Missing);
    assert!(s.entries().is_empty());
}

// ---- invariant: snapshot before delete ----------------------------------

#[test]
fn snapshot_before_delete_writes_tombstone_with_bytes() {
    let f = fx("del");
    let mut s = open(&f);
    write(&f, "d/x.md", b"last words");
    let t = stored(s.snapshot_before_delete("d/x.md", 5).unwrap());
    fs::remove_file(f.vault.join("d/x.md")).unwrap();
    assert_eq!(t.reason, Reason::Delete);
    assert_eq!(t.size, 10);
    assert_eq!(s.read_version(t.seq).unwrap(), b"last words");
    assert_eq!(s.head("d/x.md"), Some(&Head::Deleted { last: t.sha.clone() }));
    // restore from the tombstone brings it back
    let r = s.restore(t.seq, 6).unwrap();
    assert_eq!(r.reason, Reason::Restore);
    assert_eq!(fs::read(f.vault.join("d/x.md")).unwrap(), b"last words");
    assert!(matches!(s.head("d/x.md"), Some(Head::Live { .. })));
}

#[test]
fn delete_of_already_gone_file_tombstones_last_capture() {
    let f = fx("gone");
    let mut s = open(&f);
    write(&f, "g.md", b"seen");
    s.record_own_save("g.md", 1).unwrap();
    fs::remove_file(f.vault.join("g.md")).unwrap();
    let t = stored(s.snapshot_before_delete("g.md", 2).unwrap());
    assert_eq!(s.read_version(t.seq).unwrap(), b"seen");
    assert_eq!(s.snapshot_before_delete("never.md", 3).unwrap(), Outcome::Missing);
}

#[test]
fn too_large_is_skipped_not_silently_stored() {
    let f = fx("big");
    let mut s = Store::open(&f.app, "v1", &f.vault, Config { max_file_bytes: 4, ..Config::default() }).unwrap();
    write(&f, "big.bin", b"12345");
    assert_eq!(s.snapshot_before_overwrite("big.bin", 1).unwrap(), Outcome::Skipped(Skip::TooLarge(5)));
    let t = stored(s.snapshot_before_delete("big.bin", 2).unwrap());
    assert_eq!(t.sha, None);
}

#[cfg(unix)]
#[test]
fn symlinks_are_not_followed() {
    let f = fx("link");
    let mut s = open(&f);
    let outside = f._t.0.join("outside-secret");
    fs::write(&outside, b"not vault data").unwrap();
    std::os::unix::fs::symlink(&outside, f.vault.join("l.md")).unwrap();
    assert_eq!(s.record_external("l.md", 1).unwrap(), Outcome::Skipped(Skip::NotRegularFile));
    assert_eq!(s.snapshot_before_delete("l.md", 2).unwrap(), Outcome::Skipped(Skip::NotRegularFile));
    assert!(s.entries().is_empty());
}

// ---- external edits ------------------------------------------------------

#[test]
fn external_edits_are_captured_and_own_echo_is_not_external() {
    let f = fx("ext");
    let mut s = open(&f);
    write(&f, "e.md", b"mine");
    s.record_own_save("e.md", 1).unwrap();
    // watcher echo of our own write
    assert_eq!(s.record_external("e.md", 2).unwrap(), Outcome::Unchanged);
    // another editor writes twice; each state captured as it appears
    write(&f, "e.md", b"theirs 1");
    let x1 = stored(s.record_external("e.md", 3).unwrap());
    write(&f, "e.md", b"theirs 2");
    let x2 = stored(s.record_external("e.md", 4).unwrap());
    assert_eq!((x1.reason, x2.reason), (Reason::External, Reason::External));
    // our next save overwrites theirs 2 -> already stored
    assert_eq!(s.snapshot_before_overwrite("e.md", 5).unwrap(), Outcome::Unchanged);
    let got: Vec<Vec<u8>> = s.versions("e.md").iter().map(|e| s.read_version(e.seq).unwrap()).collect();
    assert_eq!(got, vec![b"theirs 2".to_vec(), b"theirs 1".to_vec(), b"mine".to_vec()]);
}

#[test]
fn external_delete_becomes_tombstone() {
    let f = fx("extdel");
    let mut s = open(&f);
    write(&f, "x.md", b"before rm");
    s.record_external("x.md", 1).unwrap();
    fs::remove_file(f.vault.join("x.md")).unwrap();
    let t = stored(s.record_external("x.md", 2).unwrap());
    assert_eq!(t.reason, Reason::Delete);
    assert_eq!(s.read_version(t.seq).unwrap(), b"before rm");
    // repeated event for the gone file: nothing more
    assert_eq!(s.record_external("x.md", 3).unwrap(), Outcome::Missing);
}

// ---- idle snapshots ------------------------------------------------------

#[test]
fn debouncer_waits_for_quiet() {
    let mut d = Debouncer::new(1000);
    assert!(d.is_empty() && d.next_due().is_none());
    d.touch("a.md", 0);
    d.touch("b.md", 100);
    d.touch("a.md", 600); // restarts a's window
    assert_eq!(d.next_due(), Some(1100));
    assert!(d.due(999).is_empty());
    assert_eq!(d.due(1100), vec!["b.md".to_string()]);
    assert!(d.due(1599).is_empty());
    assert_eq!(d.due(1600), vec!["a.md".to_string()]);
    assert!(d.is_empty());
    d.touch("c.md", 0);
    d.cancel("c.md");
    assert!(d.due(u64::MAX).is_empty());
}

#[test]
fn idle_snapshot_stores_settled_state_once() {
    let f = fx("idle");
    let mut s = open(&f);
    let mut d = Debouncer::new(2000);
    for (t, body) in [(0u64, "h"), (300, "he"), (700, "hello")] {
        write(&f, "i.md", body.as_bytes());
        d.touch("i.md", t);
    }
    assert!(d.due(2000).is_empty());
    let due = d.due(2700);
    assert_eq!(due, vec!["i.md".to_string()]);
    let e = stored(s.snapshot_idle(&due[0], 2700).unwrap());
    assert_eq!(e.reason, Reason::Idle);
    assert_eq!(s.read_version(e.seq).unwrap(), b"hello");
    assert_eq!(s.snapshot_idle("i.md", 5000).unwrap(), Outcome::Unchanged);
}

// ---- persistence / journal ----------------------------------------------

#[test]
fn reopen_replays_journal() {
    let f = fx("reopen");
    let (seqs, head) = {
        let mut s = open(&f);
        write(&f, "a.md", b"1");
        s.record_own_save("a.md", 1).unwrap();
        write(&f, "a.md", b"2");
        s.record_external("a.md", 2).unwrap();
        s.snapshot_before_delete("a.md", 3).unwrap();
        (s.entries().iter().map(|e| e.seq).collect::<Vec<_>>(), s.head("a.md").cloned())
    };
    let mut s = open(&f);
    assert_eq!(s.entries().iter().map(|e| e.seq).collect::<Vec<_>>(), seqs);
    assert_eq!(s.head("a.md").cloned(), head);
    write(&f, "b.md", b"x");
    assert_eq!(stored(s.record_own_save("b.md", 4).unwrap()).seq, 4);
}

#[test]
fn torn_last_line_is_truncated_other_corruption_fails() {
    let f = fx("torn");
    {
        let mut s = open(&f);
        write(&f, "a.md", b"1");
        s.record_own_save("a.md", 1).unwrap();
    }
    let log = f.app.join("history/v1/index.log");
    let good = fs::read(&log).unwrap();
    let mut torn = good.clone();
    torn.extend_from_slice(b"2\t5\town-sa");
    fs::write(&log, &torn).unwrap();
    let s = open(&f);
    assert_eq!(s.entries().len(), 1);
    drop(s);
    assert_eq!(fs::read(&log).unwrap(), good);
    let mut bad = good.clone();
    bad.extend_from_slice(b"garbage line\n");
    fs::write(&log, &bad).unwrap();
    assert!(matches!(
        Store::open(&f.app, "v1", &f.vault, Config::default()),
        Err(HistoryError::Corrupt { line: 3, .. })
    ));
}

#[cfg(unix)] // tab/newline/DEL are legal in unix file names only
#[test]
fn journal_escaping_round_trips() {
    let f = fx("esc");
    let weird = "dir %41/tab\there\nnl\u{7f}.md";
    {
        let mut s = open(&f);
        write(&f, weird, b"w");
        stored(s.record_own_save(weird, 1).unwrap());
    }
    let s = open(&f);
    assert_eq!(s.entries()[0].path, weird);
    let line = fs::read_to_string(f.app.join("history/v1/index.log")).unwrap();
    assert_eq!(line.lines().count(), 2, "escapes keep one record per line");
    for x in ["%", "a%25b", "%0A", "%7F", "ü"] {
        let raw = journal::unescape(&journal::escape(x)).unwrap();
        assert_eq!(raw, x);
    }
    assert!(journal::unescape("%41").is_err(), "non-canonical");
    assert!(journal::unescape("%4").is_err());
}

#[test]
fn journal_decode_rejects_inconsistent_records() {
    let sha = "a".repeat(64);
    assert!(journal::decode(&format!("1\t1\town-save\t{sha}\t1\ta.md\t")).is_ok());
    assert!(journal::decode("1\t1\town-save\t\t0\ta.md\t").is_err()); // no sha
    assert!(journal::decode("1\t1\tdelete\t\t0\ta.md\t").is_ok()); // bare tombstone
    assert!(journal::decode(&format!("1\t1\town-save\t{sha}\t1\ta.md\tb.md")).is_err());
    assert!(journal::decode(&format!("1\t1\trename\t{sha}\t1\ta.md\t")).is_err());
    assert!(journal::decode(&format!("1\t1\tbogus\t{sha}\t1\ta.md\t")).is_err());
    assert!(journal::decode(&format!("1\t1\town-save\t{}\t1\ta.md\t", "A".repeat(64))).is_err());
}

#[test]
fn restore_snapshots_current_bytes_first() {
    let f = fx("restore");
    let mut s = open(&f);
    write(&f, "r.md", b"old");
    let old = stored(s.record_own_save("r.md", 1).unwrap());
    write(&f, "r.md", b"unsaved external");
    s.restore(old.seq, 2).unwrap();
    assert_eq!(fs::read(f.vault.join("r.md")).unwrap(), b"old");
    let got: Vec<Vec<u8>> = s.versions("r.md").iter().map(|e| s.read_version(e.seq).unwrap()).collect();
    assert!(got.contains(&b"unsaved external".to_vec()), "restore must not lose the bytes it replaced");
    assert!(!f.vault.join(".r.md.osy-restore.tmp").exists());
}

// ---- item 9: rename detection, restore deleted, retention, purge ---------

fn ver(s: &mut Store, f: &Fx, p: &str, b: &[u8], ts: u64) -> Entry {
    write(f, p, b);
    stored(s.record_external(p, ts).unwrap())
}

fn del(s: &mut Store, f: &Fx, p: &str, ts: u64) -> Entry {
    let e = stored(s.snapshot_before_delete(p, ts).unwrap());
    fs::remove_file(f.vault.join(p)).unwrap();
    e
}

fn mv(f: &Fx, a: &str, b: &str) {
    fs::rename(f.vault.join(a), f.vault.join(b)).unwrap();
}

fn log_text(s: &Store) -> String {
    fs::read_to_string(s.root().join("index.log")).unwrap()
}

#[test]
fn rename_detected_delete_then_create() {
    let f = fx("ren-dc");
    let mut s = open(&f);
    ver(&mut s, &f, "a.md", b"body A", 1000);
    mv(&f, "a.md", "b.md");
    assert_eq!(stored(s.record_external("a.md", 2000).unwrap()).reason, Reason::Delete);
    let r = stored(s.record_external("b.md", 2500).unwrap());
    assert_eq!(r.reason, Reason::Rename);
    assert_eq!(r.from.as_deref(), Some("a.md"));
    assert_eq!(s.head("a.md"), None);
    assert!(matches!(s.head("b.md"), Some(Head::Live { .. })));
    assert!(s.deleted().is_empty(), "a move is not a delete");
    drop(s);
    let s = open(&f);
    assert_eq!(s.head("a.md"), None);
    assert!(s.deleted().is_empty());
}

#[test]
fn rename_detected_create_then_delete() {
    let f = fx("ren-cd");
    let mut s = open(&f);
    ver(&mut s, &f, "a.md", b"body A", 1000);
    mv(&f, "a.md", "b.md");
    assert_eq!(stored(s.record_external("b.md", 2000).unwrap()).reason, Reason::External);
    let r = stored(s.record_external("a.md", 2500).unwrap());
    assert_eq!(r.reason, Reason::Rename);
    assert_eq!((r.path.as_str(), r.from.as_deref()), ("b.md", Some("a.md")));
    assert_eq!(s.head("a.md"), None);
    assert!(s.deleted().is_empty());
}

#[test]
fn rename_outside_window_is_delete_plus_create() {
    let f = fx("ren-win");
    let mut s = open(&f);
    ver(&mut s, &f, "a.md", b"body A", 1000);
    mv(&f, "a.md", "b.md");
    s.record_external("a.md", 2000).unwrap();
    let late = 2000 + Config::default().rename_window_ms + 1;
    assert_eq!(stored(s.record_external("b.md", late).unwrap()).reason, Reason::External);
    let d: Vec<String> = s.deleted().into_iter().map(|e| e.path).collect();
    assert_eq!(d, vec!["a.md".to_string()]);
}

#[test]
fn empty_files_are_never_paired_as_renames() {
    let f = fx("ren-empty");
    let mut s = open(&f);
    ver(&mut s, &f, "a.md", b"", 1000);
    mv(&f, "a.md", "b.md");
    s.record_external("a.md", 1100).unwrap();
    assert_eq!(stored(s.record_external("b.md", 1200).unwrap()).reason, Reason::External);
    assert_eq!(s.deleted().len(), 1);
}

#[test]
fn explicit_rename_and_watcher_echo() {
    let f = fx("ren-own");
    let mut s = open(&f);
    write(&f, "a.md", b"mine");
    s.record_own_save("a.md", 1).unwrap();
    mv(&f, "a.md", "b.md");
    let r = stored(s.record_rename("a.md", "b.md", 2).unwrap());
    assert_eq!((r.reason, r.from.as_deref()), (Reason::Rename, Some("a.md")));
    assert_eq!(s.record_external("a.md", 3).unwrap(), Outcome::Missing);
    assert_eq!(s.record_external("b.md", 3).unwrap(), Outcome::Unchanged);
    assert!(s.deleted().is_empty());
    assert!(validate_path("../x").is_err() && s.record_rename("../x", "b.md", 4).is_err());
}

#[test]
fn deleted_lists_tombstones_and_restore_deleted_brings_file_back() {
    let f = fx("undel");
    let mut s = open(&f);
    write(&f, "x.md", b"keep me");
    s.record_own_save("x.md", 1).unwrap();
    let t = del(&mut s, &f, "x.md", 2);
    assert_eq!(s.deleted(), vec![t]);
    let r = s.restore_deleted("x.md", 3).unwrap();
    assert_eq!(r.reason, Reason::Restore);
    assert_eq!(fs::read(f.vault.join("x.md")).unwrap(), b"keep me");
    assert!(s.deleted().is_empty());
    assert!(matches!(s.head("x.md"), Some(Head::Live { .. })));
    assert!(s.restore_deleted("x.md", 4).is_err(), "live file is not 'deleted'");
    assert!(s.restore_deleted("never.md", 4).is_err());
}

#[test]
fn restore_deleted_falls_back_to_older_version() {
    let f = fx("undel-old");
    let mut s = Store::open(&f.app, "v1", &f.vault, Config { max_file_bytes: 8, ..Config::default() }).unwrap();
    write(&f, "y.md", b"small");
    s.record_own_save("y.md", 1).unwrap();
    write(&f, "y.md", b"now far too large");
    let t = del(&mut s, &f, "y.md", 2);
    assert_eq!(t.sha, None, "too-large final bytes: bare tombstone");
    s.restore_deleted("y.md", 3).unwrap();
    assert_eq!(fs::read(f.vault.join("y.md")).unwrap(), b"small");
}

#[test]
fn retention_thinning_policy() {
    let f = fx("thin");
    let mut s = open(&f);
    let now = 500 * DAY_MS;
    // a file deleted longer ago than the note max age: vanishes entirely
    let o = ver(&mut s, &f, "o.md", b"o-old", now - 400 * DAY_MS);
    del(&mut s, &f, "o.md", now - 400 * DAY_MS + 1);
    // a file deleted within the max age: tombstone + its version stay
    let d1 = ver(&mut s, &f, "d.md", b"d-1", now - 40 * DAY_MS);
    let dt = del(&mut s, &f, "d.md", now - 30 * DAY_MS);
    let n1 = ver(&mut s, &f, "n.md", b"n1", now - 400 * DAY_MS); // too old
    let n2 = ver(&mut s, &f, "n.md", b"n2", now - 20 * DAY_MS + 1000); // same day as n3
    let n3 = ver(&mut s, &f, "n.md", b"n3", now - 20 * DAY_MS + 2000);
    let n4 = ver(&mut s, &f, "n.md", b"n4", now - 30 * HOUR_MS + 1000); // same hour as n5
    let n5 = ver(&mut s, &f, "n.md", b"n5", now - 30 * HOUR_MS + 2000);
    let n6 = ver(&mut s, &f, "n.md", b"n6", now - 2 * HOUR_MS);
    let n7 = ver(&mut s, &f, "n.md", b"n7", now - HOUR_MS);
    // attachments: 14 days, but the current version of a live file stays
    let p1 = ver(&mut s, &f, "p.png", b"p1", now - 20 * DAY_MS);
    let p2 = ver(&mut s, &f, "p.png", b"p2", now - 15 * DAY_MS);
    let heads_before: Vec<_> = ["n.md", "p.png", "d.md"].iter().map(|p| s.head(p).cloned()).collect();

    let r = s.thin(now, &Retention::default(), &BTreeSet::new()).unwrap();
    assert_eq!(r, Rewrite { dropped: 6, rewritten: 0, blobs_removed: 5 });
    let seqs = |s: &Store, p: &str| -> Vec<u64> { s.entries().iter().filter(|e| e.path == p).map(|e| e.seq).collect() };
    assert_eq!(seqs(&s, "n.md"), vec![n3.seq, n5.seq, n6.seq, n7.seq]);
    assert_eq!(seqs(&s, "p.png"), vec![p2.seq]);
    assert_eq!(seqs(&s, "d.md"), vec![d1.seq, dt.seq]);
    assert!(seqs(&s, "o.md").is_empty());
    assert_eq!(s.head("o.md"), None);
    let after: Vec<_> = ["n.md", "p.png", "d.md"].iter().map(|p| s.head(p).cloned()).collect();
    assert_eq!(after, heads_before, "thinning never changes live state");
    assert_eq!(s.deleted().into_iter().map(|e| e.path).collect::<Vec<_>>(), vec!["d.md".to_string()]);
    for gone in [&o, &n1, &n2, &n4, &p1] {
        assert!(matches!(s.read_blob(gone.sha.as_deref().unwrap()), Err(HistoryError::NotFound(_))));
    }
    for kept in [&n3, &n5, &n7, &p2, &d1] {
        s.read_version(kept.seq).unwrap();
    }
    // idempotent, durable, atomic
    assert_eq!(s.thin(now, &Retention::default(), &BTreeSet::new()).unwrap(), Rewrite::default());
    assert!(!s.root().join("index.log.tmp").exists());
    let before = s.entries().to_vec();
    drop(s);
    let mut s = open(&f);
    assert_eq!(s.entries(), &before[..]);
    // appending after a rewrite keeps seq increasing
    let n8 = ver(&mut s, &f, "n.md", b"n8", now);
    assert!(n8.seq > n7.seq);
}

#[test]
fn purge_path_erases_name_and_bytes() {
    let f = fx("purge-path");
    let mut s = open(&f);
    let a1 = ver(&mut s, &f, "a.md", b"secret-1", 1);
    let a2 = ver(&mut s, &f, "a.md", b"secret-2", 2);
    del(&mut s, &f, "a.md", 3);
    ver(&mut s, &f, "b.md", b"keep", 4);
    let r = s.purge_path("a.md").unwrap();
    assert_eq!(r, Rewrite { dropped: 3, rewritten: 0, blobs_removed: 2 });
    assert!(!log_text(&s).contains("a.md"));
    for e in [&a1, &a2] {
        assert!(s.read_blob(e.sha.as_deref().unwrap()).is_err());
    }
    assert!(s.deleted().is_empty());
    drop(s);
    let s = open(&f);
    assert!(matches!(s.head("b.md"), Some(Head::Live { .. })));
    assert_eq!(s.entries().len(), 1);
}

#[test]
fn purge_path_forgets_old_name_of_a_rename() {
    let f = fx("purge-ren");
    let mut s = open(&f);
    ver(&mut s, &f, "secret-name.md", b"moved body", 1);
    mv(&f, "secret-name.md", "b.md");
    s.record_rename("secret-name.md", "b.md", 2).unwrap();
    let r = s.purge_path("secret-name.md").unwrap();
    assert_eq!(r, Rewrite { dropped: 1, rewritten: 1, blobs_removed: 0 });
    assert!(!log_text(&s).contains("secret-name"));
    assert_eq!(s.versions("b.md").len(), 1);
    assert_eq!(s.versions("b.md")[0].reason, Reason::External);
    drop(s);
    let s = open(&f);
    assert!(matches!(s.head("b.md"), Some(Head::Live { .. })));
}

#[test]
fn purge_version_and_tombstone_bytes() {
    let f = fx("purge-ver");
    let mut s = open(&f);
    let v1 = ver(&mut s, &f, "a.md", b"v1", 1);
    let v2 = ver(&mut s, &f, "a.md", b"v2 secret", 2);
    let v3 = ver(&mut s, &f, "a.md", b"v3", 3);
    let r = s.purge_version(v2.seq).unwrap();
    assert_eq!(r, Rewrite { dropped: 1, rewritten: 0, blobs_removed: 1 });
    assert!(s.read_version(v2.seq).is_err());
    assert!(s.read_blob(v2.sha.as_deref().unwrap()).is_err());
    assert_eq!(s.read_version(v1.seq).unwrap(), b"v1");
    assert_eq!(s.read_version(v3.seq).unwrap(), b"v3");
    assert!(!s.root().join("index.log.tmp").exists());
    // tombstone: loses its bytes reference, stays listed; blob still held by v3
    let t = del(&mut s, &f, "a.md", 4);
    let r = s.purge_version(t.seq).unwrap();
    assert_eq!(r, Rewrite { dropped: 0, rewritten: 1, blobs_removed: 0 });
    assert_eq!(s.entry(t.seq).unwrap().sha, None);
    assert_eq!(s.deleted().len(), 1);
    assert_eq!(s.purge_version(t.seq).unwrap(), Rewrite::default());
    assert!(s.purge_version(9999).is_err());
    drop(s);
    let s = open(&f);
    assert_eq!(s.entries().len(), 3);
    assert_eq!(s.deleted().len(), 1);
}

#[test]
fn purge_version_of_rename_leaves_old_path_deleted() {
    let f = fx("purge-ver-ren");
    let mut s = open(&f);
    ver(&mut s, &f, "a.md", b"x body", 1);
    mv(&f, "a.md", "b.md");
    let r = stored(s.record_rename("a.md", "b.md", 2).unwrap());
    s.purge_version(r.seq).unwrap();
    assert!(matches!(s.head("a.md"), Some(Head::Deleted { last: None })));
    assert_eq!(s.head("b.md"), None);
}

// ---- CodeRabbit #238: restore stays in the vault, never loses the current file

#[test]
fn restore_refuses_when_the_current_file_cannot_be_captured() {
    let f = fx("restore-big");
    let mut s = Store::open(&f.app, "v1", &f.vault, Config { max_file_bytes: 8, ..Config::default() }).unwrap();
    write(&f, "b.md", b"small");
    let old = stored(s.record_own_save("b.md", 1).unwrap());
    write(&f, "b.md", b"now far too large to capture");
    assert!(s.restore(old.seq, 2).is_err(), "restore would destroy an uncaptured file");
    assert_eq!(fs::read(f.vault.join("b.md")).unwrap(), b"now far too large to capture");
}

/// impl-editor FR-ENTRY-31 / FR-CONC-15: a read-only file is refused with a
/// "read-only" error, its bytes and mode untouched, no restore row appended.
#[cfg(unix)]
#[test]
fn restore_refuses_a_read_only_file() {
    use std::os::unix::fs::PermissionsExt;
    let f = fx("restore-ro");
    let mut s = open(&f);
    write(&f, "ro.md", b"v1");
    let old = stored(s.record_own_save("ro.md", 1).unwrap());
    write(&f, "ro.md", b"v2 protected");
    let p = f.vault.join("ro.md");
    fs::set_permissions(&p, fs::Permissions::from_mode(0o444)).unwrap();
    let n0 = s.versions("ro.md").len();
    let err = s.restore(old.seq, 2).expect_err("a read-only file must not be replaced");
    let msg = err.to_string();
    let mode = fs::metadata(&p).unwrap().permissions().mode() & 0o777;
    fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(msg.contains("read-only"), "error names the cause: {msg}");
    assert_eq!(fs::read(&p).unwrap(), b"v2 protected");
    assert_eq!(mode, 0o444, "the write protection stays");
    assert_eq!(s.versions("ro.md").len(), n0, "no restore row for a refused restore");
    // writable again: the same restore goes through
    s.restore(old.seq, 3).unwrap();
    assert_eq!(fs::read(&p).unwrap(), b"v1");
}

#[cfg(unix)]
#[test]
fn restore_and_capture_never_follow_a_symlinked_parent() {
    let f = fx("restore-link");
    let mut s = open(&f);
    write(&f, "d/n.md", b"v1");
    let old = stored(s.record_own_save("d/n.md", 1).unwrap());
    // the user's folder d/ is replaced by a link to a directory outside the vault
    let outside = f._t.0.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("n.md"), b"outside secret").unwrap();
    fs::remove_dir_all(f.vault.join("d")).unwrap();
    std::os::unix::fs::symlink(&outside, f.vault.join("d")).unwrap();
    assert_eq!(s.record_external("d/n.md", 2).unwrap(), Outcome::Skipped(Skip::NotRegularFile));
    assert!(s.restore(old.seq, 3).is_err());
    assert_eq!(fs::read(outside.join("n.md")).unwrap(), b"outside secret", "nothing written outside the vault");
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1, "no temp file outside the vault");
}

#[cfg(unix)]
#[test]
fn restore_does_not_write_through_a_planted_temp_link() {
    let f = fx("restore-tmp");
    let mut s = open(&f);
    write(&f, "r.md", b"old");
    let old = stored(s.record_own_save("r.md", 1).unwrap());
    let victim = f._t.0.join("victim");
    fs::write(&victim, b"victim").unwrap();
    // the legacy fixed temp name, and the new one for this (seq, now)
    std::os::unix::fs::symlink(&victim, f.vault.join(".r.md.osy-restore.tmp")).unwrap();
    let planted = format!(".r.md.osy-restore-{}-{}-2.tmp", std::process::id(), old.seq);
    std::os::unix::fs::symlink(&victim, f.vault.join(&planted)).unwrap();
    assert!(s.restore(old.seq, 2).is_err(), "an existing temp entry is never reused");
    assert_eq!(fs::read(&victim).unwrap(), b"victim");
    s.restore(old.seq, 3).unwrap();
    assert_eq!(fs::read(&victim).unwrap(), b"victim");
    assert_eq!(fs::read(f.vault.join("r.md")).unwrap(), b"old");
}

#[test]
fn torn_tail_inside_a_multibyte_char_is_dropped() {
    let f = fx("tornutf8");
    {
        let mut s = open(&f);
        write(&f, "a.md", b"1");
        s.record_own_save("a.md", 1).unwrap();
    }
    let log = f.app.join("history/v1/index.log");
    let good = fs::read(&log).unwrap();
    let mut torn = good.clone();
    // a record for "ä.md" cut after the first byte of the 2-byte char
    torn.extend_from_slice(b"2\t5\town-save\t\xc3");
    fs::write(&log, &torn).unwrap();
    let s = open(&f);
    assert_eq!(s.entries().len(), 1, "store still opens");
    drop(s);
    assert_eq!(fs::read(&log).unwrap(), good, "torn tail cut");
}

#[test]
fn a_corrupt_blob_is_replaced_not_deduplicated() {
    let f = fx("rot");
    let mut s = open(&f);
    write(&f, "a.md", b"hello");
    let e = stored(s.record_own_save("a.md", 1).unwrap());
    let sha = e.sha.clone().unwrap();
    let blob = s.root().join("objects").join(&sha[..2]).join(&sha);
    fs::write(&blob, b"hel").unwrap(); // truncated by a bad disk
    write(&f, "b.md", b"hello"); // same content again
    s.record_own_save("b.md", 2).unwrap();
    assert_eq!(fs::read(&blob).unwrap(), b"hello", "fresh bytes replaced the rotten copy");
}

#[test]
fn thin_keeps_the_rename_that_hides_an_older_name() {
    // attachment bytes outlive notes: the rename old.png -> new.md is a
    // note record past note_max_age, old.png's own record is kept forever.
    // Dropping the rename would bring old.png back and refuse every thin.
    let f = fx("thinrename");
    let mut s = open(&f);
    let now = 400 * DAY_MS;
    let old = ver(&mut s, &f, "old.png", b"img", now - 300 * DAY_MS);
    fs::rename(f.vault.join("old.png"), f.vault.join("new.md")).unwrap();
    let ren = stored(s.record_rename("old.png", "new.md", now - 299 * DAY_MS).unwrap());
    let cur = ver(&mut s, &f, "new.md", b"text", now - HOUR_MS);
    let r = Retention {
        note_max_age_ms: Some(30 * DAY_MS),
        attachment_max_age_ms: None,
        ..Retention::default()
    };
    s.thin(now, &r, &BTreeSet::new()).unwrap();
    let seqs: Vec<u64> = s.entries().iter().map(|e| e.seq).collect();
    assert_eq!(seqs, vec![old.seq, ren.seq, cur.seq]);
    assert_eq!(s.head("old.png"), None);
    assert_eq!(s.thin(now, &r, &BTreeSet::new()).unwrap(), Rewrite::default(), "thin keeps working");
}

// ---- burn and move: copy_store -------------------------------------------

#[test]
fn copy_store_carries_every_version_to_the_new_vault() {
    let f = fx("copy");
    let mut s = open(&f);
    write(&f, "n.md", b"v1\n");
    let e1 = stored(s.record_external("n.md", 1).unwrap());
    write(&f, "n.md", b"v2\n");
    let e2 = stored(s.record_external("n.md", 2).unwrap());
    drop(s);
    let to = f.app.parent().unwrap().join("newstate").join("app");
    // nothing to copy from a vault without a store
    assert_eq!(copy_store(&f.app, "nostore", &to, "x1").unwrap(), 0);
    assert!(!to.join("history").join("x1").exists());
    let n = copy_store(&f.app, "v1", &to, "v2new").unwrap();
    let lines = fs::read(f.app.join("history").join("v1").join("index.log")).unwrap().iter().filter(|&&c| c == b'\n').count();
    assert_eq!(n, lines, "every journal line copied");
    let t = Store::open(&to, "v2new", &f.vault, Config::default()).unwrap();
    let vs = t.versions("n.md");
    assert_eq!(vs.len(), 2);
    assert_eq!(t.read_version(e1.seq).unwrap(), b"v1\n");
    assert_eq!(t.read_version(e2.seq).unwrap(), b"v2\n");
    // the copy belongs to the new vault only
    assert!(Store::open(&to, "v1", &f.vault, Config::default()).is_ok_and(|s| s.versions("n.md").is_empty()));
    // never over an existing store, never from a store of another vault id
    assert!(copy_store(&f.app, "v1", &to, "v2new").is_err());
    fs::rename(f.app.join("history").join("v1"), f.app.join("history").join("v9")).unwrap();
    assert!(matches!(copy_store(&f.app, "v9", &to, "other"), Err(HistoryError::Meta(_))));
}

#[cfg(unix)]
#[test]
fn copy_store_refuses_a_symlink_in_the_source() {
    let f = fx("copylink");
    let mut s = open(&f);
    write(&f, "n.md", b"v1\n");
    stored(s.record_external("n.md", 1).unwrap());
    drop(s);
    std::os::unix::fs::symlink("/etc/passwd", f.app.join("history").join("v1").join("objects").join("evil")).unwrap();
    let to = f.app.parent().unwrap().join("ns2");
    assert!(matches!(copy_store(&f.app, "v1", &to, "v2"), Err(HistoryError::InvalidPath(_))));
    assert!(!to.join("history").join("v2").exists(), "no half-copied store under the real name");
}

// ---- vault rename / move: adopt_moved (FR-STORE-09/11/12/13) ---------------

#[test]
fn adopt_moved_follows_the_vault_directory_only() {
    let f = fx("adopt");
    let mut s = open(&f);
    write(&f, "n.md", b"v1\n");
    stored(s.record_external("n.md", 1).unwrap());
    drop(s);
    let meta: serde_json::Value = serde_json::from_slice(&fs::read(f.app.join("history/v1/store.json")).unwrap()).unwrap();
    assert_eq!(meta["root"].as_str(), Some(fs::canonicalize(&f.vault).unwrap().to_str().unwrap()));
    assert!(meta["fp"].is_string(), "fingerprint recorded: {meta}");
    // vault still at its path: another id for the same directory adopts nothing
    assert_eq!(adopt_moved(&f.app, "v2", &f.vault).unwrap(), None);
    assert!(f.app.join("history/v1").is_dir());
    // an unrelated directory never takes the history
    let other = f.vault.parent().unwrap().join("other");
    fs::create_dir_all(&other).unwrap();
    assert_eq!(adopt_moved(&f.app, "v3", &other).unwrap(), None);
    // folder missing (FR-STORE-11): nothing is touched while it is away
    let away = f.vault.parent().unwrap().join("away");
    fs::rename(&f.vault, &away).unwrap();
    assert_eq!(adopt_moved(&f.app, "v3", &other).unwrap(), None);
    assert!(f.app.join("history/v1/index.log").is_file());
    // the vault opened at its new place: the store moves to the new id, versions intact
    assert_eq!(adopt_moved(&f.app, "v4", &away).unwrap().as_deref(), Some("v1"));
    assert!(!f.app.join("history/v1").exists());
    let t = Store::open(&f.app, "v4", &away, Config::default()).unwrap();
    assert_eq!(t.versions("n.md").len(), 1);
    drop(t);
    // an existing store under the new id is never replaced
    assert_eq!(adopt_moved(&f.app, "v4", &away).unwrap(), None);
}

#[test]
fn adopt_moved_never_picks_between_two_candidates() {
    let f = fx("adopt2");
    drop(open(&f));
    // a second store claiming the same directory (e.g. restored from a backup)
    let dup = f.app.join("history/v9");
    fs::create_dir_all(&dup).unwrap();
    let mut m: serde_json::Value = serde_json::from_slice(&fs::read(f.app.join("history/v1/store.json")).unwrap()).unwrap();
    m["vault_id"] = "v9".into();
    fs::write(dup.join("store.json"), serde_json::to_vec(&m).unwrap()).unwrap();
    let moved = f.vault.parent().unwrap().join("moved");
    fs::rename(&f.vault, &moved).unwrap();
    assert_eq!(adopt_moved(&f.app, "vnew", &moved).unwrap(), None);
    assert!(f.app.join("history/v1").is_dir() && dup.is_dir());
}

/// FR-STORE-33: no 64 MiB cap — a note just over the old cap is stored in
/// full (stock stores a 70 MiB note, row "70.00 MB").
#[test]
fn note_over_64_mib_is_stored_in_full() {
    assert!(Config::default().max_file_bytes >= 73_400_320, "70 MiB must fit");
    let f = fx("big");
    let mut s = open(&f);
    let n = 64 * 1024 * 1024 + 4096;
    write(&f, "Huge.md", &vec![b'h'; n]);
    let e = stored(s.record_external("Huge.md", 1).unwrap());
    assert_eq!(e.size, n as u64);
    assert_eq!(s.read_version(e.seq).unwrap().len(), n);
}

// ---- who wrote a record (origin.log) -----------------------------------

#[test]
fn agent_rows_name_their_writer_across_reopen_and_purge() {
    let f = fx("by");
    let mut s = open(&f);
    write(&f, "n.md", b"by the user");
    let u = stored(s.capture_row("n.md", Reason::OwnSave, 1).unwrap());
    write(&f, "n.md", b"by the agent");
    let a = stored(s.capture_row_by("n.md", Reason::OwnSave, 2, "agent:claude-code", None).unwrap());
    assert_eq!(u.by, None);
    assert_eq!(a.by.as_deref(), Some("agent:claude-code"));
    // the next plain capture is not attributed
    write(&f, "n.md", b"user again");
    assert_eq!(stored(s.capture_row("n.md", Reason::OwnSave, 3).unwrap()).by, None);
    // index.log keeps its version 1 grammar: 7 fields per record
    let log = fs::read_to_string(s.root().join("index.log")).unwrap();
    assert!(log.lines().skip(1).all(|l| l.split('\t').count() == 7), "{log}");
    assert!(!log.contains("agent:"), "{log}");
    drop(s);
    let mut s = open(&f);
    let by: Vec<_> = s.entries().iter().map(|e| e.by.clone()).collect();
    assert_eq!(by, vec![None, Some("agent:claude-code".to_string()), None]);
    // a purge drops the record and its origin line; a reused seq with other bytes
    // never inherits the writer
    let last = s.entries().last().unwrap().seq;
    s.purge_version(a.seq).unwrap();
    s.purge_version(last).unwrap();
    drop(s);
    let mut s = open(&f);
    assert!(s.entries().iter().all(|e| e.by.is_none()), "{:?}", s.entries());
    write(&f, "n.md", b"another user save");
    let e = stored(s.capture_row("n.md", Reason::OwnSave, 4).unwrap());
    assert_eq!(e.by, None);
    drop(s);
    assert!(open(&f).entries().iter().all(|e| e.by.is_none()));
}

#[test]
fn origin_lines_for_other_bytes_or_torn_are_ignored() {
    let f = fx("bytorn");
    let mut s = open(&f);
    write(&f, "n.md", b"one");
    let e = stored(s.capture_row("n.md", Reason::OwnSave, 1).unwrap());
    let root = s.root().to_path_buf();
    drop(s);
    // a line naming the seq with other bytes, then a torn one for the right bytes
    let other = "0".repeat(64);
    fs::write(root.join("origin.log"), format!("{}\t{other}\tagent:x\n{}\t{}\tagent:y", e.seq, e.seq, e.sha.unwrap())).unwrap();
    let s = open(&f);
    assert_eq!(s.entries()[0].by, None);
    // the torn tail was cut on open
    assert!(fs::read_to_string(root.join("origin.log")).unwrap().ends_with('\n'));
}

#[test]
fn comment_link_of_an_agent_row_survives_reopen_and_goes_with_its_record() {
    let f = fx("madefor");
    let mut s = open(&f);
    write(&f, "n.md", b"one");
    let one = stored(s.capture_row("n.md", Reason::OwnSave, 1).unwrap()).sha.unwrap();
    write(&f, "n.md", b"two");
    let m = MadeFor { comment: "c-00000001".into(), before: one };
    let e = stored(s.capture_row_by("n.md", Reason::OwnSave, 2, "agent:x", Some(&m)).unwrap());
    assert_eq!(e.made_for.as_ref(), Some(&m));
    // the next row has no link, also when it is the agent's
    write(&f, "n.md", b"three");
    assert_eq!(stored(s.capture_row_by("n.md", Reason::OwnSave, 3, "agent:x", None).unwrap()).made_for, None);
    let root = s.root().to_path_buf();
    drop(s);
    let mut s = open(&f);
    assert_eq!(s.entries().iter().map(|e| e.made_for.clone()).collect::<Vec<_>>(), [None, Some(m), None]);
    assert!(s.entries()[1].by.is_some(), "older builds still find the writer in origin.log");
    s.purge_version(e.seq).unwrap();
    assert!(!fs::read_to_string(root.join("comment.log")).unwrap().contains("c-00000001"));
    drop(s);
    // a line that is no link is skipped
    let s = open(&f);
    let (seq, sha) = (s.entries()[0].seq, s.entries()[0].sha.clone().unwrap());
    drop(s);
    fs::write(root.join("comment.log"), format!("{seq}\t{sha}\tc-00000001 nohash\n")).unwrap();
    assert!(open(&f).entries().iter().all(|e| e.made_for.is_none()));
}
