// SPDX-License-Identifier: GPL-3.0-or-later
//! File recovery core plugin: the local snapshot store (history/) wired into
//! the app. Independent of Sync: no account, no network, works with Sync never
//! configured.
//!
//! ONE store per process (the vault root is a OnceLock, a switch is refused),
//! opened lazily on the first hook, kept under
//! `<app data>/history/<vault id>/` — OUTSIDE the vault, so it is never
//! indexed or committed with it.
//!
//! BEST EFFORT, ON PURPOSE. History is a safety net under the save path, not a
//! gate in front of it: a full or read-only app-data disk must not turn every
//! autosave into an error (that would lose the user's edits to protect older
//! copies of them). Every hook failure is logged with `[history]` and swallowed;
//! a store that fails to open is switched OFF for the session (one log line,
//! not one per keystroke).
//!
//! LOCK ORDER: the index mutex (main.rs Vault.index) BEFORE this one. Hooks
//! run inside the note writers, which hold the index lock; the watcher calls
//! in only after it has released it. Nothing here ever takes the index lock.
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use std::collections::BTreeMap;
use crate::history::{is_note, Config, Entry, HistoryError, Outcome, Reason, Retention, Skip, Store, DAY_MS};

/// Where the store of `vault` lives: (app data dir, vault id). `None` =
/// history disabled for this vault.
pub type Locate<'a> = &'a dyn Fn(&Path) -> Option<(PathBuf, String)>;

enum State {
    Closed,
    Open { vault: PathBuf, h: Hist },
    /// open failed / disabled for this vault: do not retry every save
    Off { vault: PathBuf },
}

/// An open store plus the File recovery policy state.
pub struct Hist {
    pub store: Store,
    pub settings: Settings,
    pending: BTreeMap<String, Pending>,
}

impl Hist {
    pub fn new(store: Store, settings: Settings) -> Hist {
        Hist { store, settings, pending: BTreeMap::new() }
    }

    /// Stock A7/A8: at most one snapshot per interval per file, measured
    /// from that file's newest listed snapshot.
    fn due(&self, k: &str, now: u64) -> bool {
        match visible_versions(&self.store, k).first() {
            None => true,
            Some(e) => now.saturating_sub(e.ts_ms) >= self.settings.interval_ms(),
        }
    }

    /// Stock A6: opening a note snapshots its current content (deduped: no
    /// row when the bytes equal the newest stored version).
    pub fn opened(&mut self, k: &str, now: u64) -> Result<Outcome, HistoryError> {
        if !is_note(k) {
            return Ok(Outcome::Skipped(Skip::NotRegularFile));
        }
        self.store.snapshot_idle(k, now)
    }

    /// An app save of `k` (call AFTER the write): stored now when due, else
    /// deferred to [`Hist::tick`] (stock A7).
    pub fn own_save(&mut self, k: &str, now: u64) -> Result<Outcome, HistoryError> {
        self.gate(k, now, Pending::OwnSave)
    }

    /// The watcher saw `k` change (stock A8). A vanished file journals an
    /// internal tombstone (not a row, A9).
    pub fn external(&mut self, k: &str, now: u64) -> Result<Outcome, HistoryError> {
        if !self.store.on_disk(k) {
            self.pending.remove(k);
            return self.store.record_external(k, now);
        }
        self.gate(k, now, Pending::External)
    }

    fn gate(&mut self, k: &str, now: u64, why: Pending) -> Result<Outcome, HistoryError> {
        if !is_note(k) {
            return Ok(Outcome::Skipped(Skip::NotRegularFile));
        }
        if self.due(k, now) {
            self.pending.remove(k);
            return self.capture(k, now, why);
        }
        // an external change waiting is not downgraded by a later own save
        let e = self.pending.entry(k.to_string()).or_insert(why);
        if why == Pending::External {
            *e = Pending::External;
        }
        Ok(Outcome::Unchanged)
    }

    fn capture(&mut self, k: &str, now: u64, why: Pending) -> Result<Outcome, HistoryError> {
        match why {
            Pending::OwnSave => self.store.record_own_save(k, now),
            Pending::External => self.store.record_external(k, now),
        }
    }

    /// Just BEFORE the app overwrites `k`. DEVIATION (data loss): an external
    /// change still waiting for its interval would be overwritten unseen, so
    /// it is snapshotted now. Otherwise nothing (stock A7 throttle holds).
    pub fn pre_write(&mut self, k: &str, now: u64) -> Result<Outcome, HistoryError> {
        if self.pending.get(k) == Some(&Pending::External) {
            self.pending.remove(k);
            return self.store.snapshot_before_overwrite(k, now);
        }
        Ok(Outcome::Unchanged)
    }

    /// Just BEFORE the app deletes `k`. Stock A9 adds no row; DEVIATION
    /// (data loss): bytes newer than the last snapshot (a deferred capture)
    /// are snapshotted first so the delete cannot lose them. The internal
    /// tombstone is journaled either way.
    pub fn pre_delete(&mut self, k: &str, now: u64) -> Result<Outcome, HistoryError> {
        if is_note(k) && self.pending.remove(k).is_some() {
            self.store.snapshot_before_overwrite(k, now)?;
        }
        self.store.snapshot_before_delete(k, now)
    }

    /// After a move on disk. Journaled internally (O2); the new path gets no
    /// row from it (stock A11), the old path keeps its rows.
    pub fn renamed(&mut self, from: &str, to: &str, now: u64) -> Result<Outcome, HistoryError> {
        if let Some(p) = self.pending.remove(from) {
            self.pending.insert(to.to_string(), p);
        }
        self.store.record_rename(from, to, now)
    }

    /// Flush deferred captures whose interval has passed (stock A8
    /// "deferred snapshot after interval"). Returns how many were stored.
    pub fn tick(&mut self, now: u64) -> usize {
        let ready: Vec<(String, Pending)> =
            self.pending.iter().filter(|(k, _)| self.due(k, now)).map(|(k, p)| (k.clone(), *p)).collect();
        let mut n = 0;
        for (k, why) in ready {
            self.pending.remove(&k);
            match self.capture(&k, now, why) {
                Ok(Outcome::Stored(_)) => n += 1,
                Ok(_) => {}
                Err(e) => eprintln!("[history] deferred {k:?}: {e}"),
            }
        }
        n
    }

    /// Stock A15/A10: write version `seq` back (recreates a deleted file)
    /// and add a snapshot for it, ignoring the interval. DEVIATION (data
    /// loss): bytes on disk that differ from the newest snapshot are
    /// snapshotted first (Store::restore does that); stock loses them.
    pub fn restore(&mut self, seq: u64, now: u64) -> Result<Entry, HistoryError> {
        let e = self.store.restore(seq, now)?;
        self.pending.remove(&e.path);
        Ok(e)
    }

    /// Stock A19 "Clear history": every snapshot gone.
    pub fn clear(&mut self) -> Result<(), HistoryError> {
        self.pending.clear();
        self.store.purge_all().map(|_| ())
    }

    /// Stock A19: drop snapshots older than "History length".
    pub fn prune(&mut self, now: u64) -> Result<(), HistoryError> {
        let r = self.settings.retention();
        self.store.thin(now, &r).map(|_| ())
    }

    /// New settings from the settings tab. The interval applies to the next
    /// capture; History length does NOT prune now (FR-STORE-26, stock: the
    /// retention runs at the load prune only, the next time the store opens).
    pub fn set_settings(&mut self, s: Settings, _now: u64) -> Result<(), HistoryError> {
        self.settings = s;
        Ok(())
    }

    /// DEVIATION (data loss, FR-TRIG-21 / FR-STORE-16): the app is quitting
    /// — every capture still waiting for its interval is stored NOW (stock
    /// loses it). Returns how many were stored.
    pub fn flush_all(&mut self, now: u64) -> usize {
        let all: Vec<(String, Pending)> = std::mem::take(&mut self.pending).into_iter().collect();
        let mut n = 0;
        for (k, why) in all {
            match self.capture(&k, now, why) {
                Ok(Outcome::Stored(_)) => n += 1,
                Ok(_) => {}
                Err(e) => eprintln!("[history] quit flush {k:?}: {e}"),
            }
        }
        n
    }
}

pub struct FileHist {
    st: Mutex<State>,
}

impl Default for FileHist {
    fn default() -> Self {
        FileHist::new()
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Vault-relative path as the store keys it (`/` separated, Unicode NFC as
/// stock, FR-STORE-04). `None` for anything that is not a plain relative path.
pub fn key(rel: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for c in rel.components() {
        match c {
            Component::Normal(s) => parts.push(s.to_str()?),
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| crate::history::nfc(&parts.join("/")).into_owned())
}

/// Open the store `id` of `vault`; a renamed / moved vault first takes its
/// old store along (FR-STORE-09/12/13, history::adopt_moved).
fn open_store(data: &Path, id: &str, vault: &Path) -> Result<Store, HistoryError> {
    match crate::history::adopt_moved(data, id, vault) {
        Ok(Some(old)) => eprintln!("[history] vault moved: store {old} -> {id}"),
        Ok(None) => {}
        Err(e) => eprintln!("[history] vault move check: {e}"),
    }
    Store::open(data, id, vault, Config::default())
}

impl FileHist {
    pub const fn new() -> Self {
        FileHist { st: Mutex::new(State::Closed) }
    }

    /// Run `f` on the open history of `vault`, opening it on first use: the
    /// vault's file-recovery.json is read and its retention applied once.
    /// `None` = history unavailable.
    pub fn with<R>(&self, vault: &Path, locate: Locate, f: impl FnOnce(&mut Hist) -> R) -> Option<R> {
        let mut g = self.st.lock().unwrap_or_else(|p| p.into_inner());
        let same = match &*g {
            State::Open { vault: v, .. } | State::Off { vault: v } => v == vault,
            State::Closed => false,
        };
        if !same {
            *g = match locate(vault) {
                None => State::Off { vault: vault.to_path_buf() },
                Some((data, id)) => match open_store(&data, &id, vault) {
                    Ok(store) => {
                        let mut h = Hist::new(store, Settings::load(vault));
                        if let Err(e) = h.prune(now_ms()) {
                            eprintln!("[history] prune on open: {e}");
                        }
                        State::Open { vault: vault.to_path_buf(), h }
                    }
                    Err(e) => {
                        eprintln!("[history] store unavailable, history OFF for this session: {e}");
                        State::Off { vault: vault.to_path_buf() }
                    }
                },
            };
        }
        match &mut *g {
            State::Open { h, .. } => Some(f(h)),
            _ => None,
        }
    }

    /// A hook on one vault-relative file: logs and swallows every error.
    pub fn hook(
        &self,
        vault: &Path,
        locate: Locate,
        what: &str,
        rel: &Path,
        f: impl FnOnce(&mut Hist, &str, u64) -> Result<Outcome, HistoryError>,
    ) {
        let Some(k) = key(rel) else { return };
        if let Some(Err(e)) = self.with(vault, locate, |h| f(h, &k, now_ms())) {
            eprintln!("[history] {what} {k:?}: {e}");
        }
    }

    pub fn opened(&self, vault: &Path, locate: Locate, rel: &Path) {
        self.hook(vault, locate, "open", rel, |h, k, t| h.opened(k, t));
    }

    pub fn pre_write(&self, vault: &Path, locate: Locate, rel: &Path) {
        self.hook(vault, locate, "pre-write", rel, |h, k, t| h.pre_write(k, t));
    }

    pub fn own_save(&self, vault: &Path, locate: Locate, rel: &Path) {
        self.hook(vault, locate, "own-save", rel, |h, k, t| h.own_save(k, t));
    }

    pub fn pre_delete(&self, vault: &Path, locate: Locate, rel: &Path) {
        self.hook(vault, locate, "pre-delete", rel, |h, k, t| h.pre_delete(k, t));
    }

    pub fn external(&self, vault: &Path, locate: Locate, rel: &Path) {
        self.hook(vault, locate, "external", rel, |h, k, t| h.external(k, t));
    }

    /// Call AFTER the move is a fact on disk.
    pub fn renamed(&self, vault: &Path, locate: Locate, from: &Path, to: &Path) {
        let Some(fk) = key(from) else { return };
        self.hook(vault, locate, "rename", to, |h, k, t| h.renamed(&fk, k, t));
    }
}

// ---- File recovery settings + the stock-visible policy ---------------------

/// Stock 1.13.7 defaults (RECON A2): snapshot interval 5 min, history 7 days.
pub const DEFAULT_INTERVAL_MINUTES: u64 = 5;
pub const DEFAULT_KEEP_DAYS: u64 = 7;
/// Upper bounds a write may store (one year); a larger value in a file read
/// from disk is clamped, never an error.
pub const MAX_INTERVAL_MINUTES: u64 = 525_600;
pub const MAX_KEEP_DAYS: u64 = 36_500;

/// `.obsidian/file-recovery.json`, stock's shape `{"intervalMinutes":N,"keepDays":N}`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    pub interval_minutes: u64,
    /// days, fractions honoured (FR-STORE-23: 1.5 = 36 h)
    pub keep_days: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { interval_minutes: DEFAULT_INTERVAL_MINUTES, keep_days: DEFAULT_KEEP_DAYS as f64 }
    }
}

impl Settings {
    /// Lenient read: a missing / non-integer key falls back to its default
    /// (a hand-edited file never switches history off).
    pub fn from_json(v: &serde_json::Value) -> Settings {
        let d = Settings::default();
        let int = |k: &str| v.get(k).and_then(|x| x.as_u64().or_else(|| x.as_f64().filter(|f| f.is_finite() && *f >= 0.0).map(|f| f as u64)));
        Settings {
            interval_minutes: int("intervalMinutes").map_or(d.interval_minutes, |n| n.min(MAX_INTERVAL_MINUTES)),
            keep_days: Settings::days(v.get("keepDays")).unwrap_or(d.keep_days),
        }
    }

    /// keepDays as stock reads it: a JSON number >= 1, fraction honoured
    /// (FR-STORE-23: 1.5 = 36 h); 0 / negative / < 1 (0.5) / not a number
    /// = the default (FR-STORE-24). Clamped to MAX_KEEP_DAYS.
    fn days(x: Option<&serde_json::Value>) -> Option<f64> {
        x?.as_f64().filter(|f| f.is_finite() && *f >= 1.0).map(|f| f.min(MAX_KEEP_DAYS as f64))
    }

    /// The vault's file (absent / unreadable = defaults).
    pub fn load(vault: &Path) -> Settings {
        let req = crate::settings::VaultCfg { file: "file-recovery".into(), patch: None };
        crate::settings::vcfg_in(vault, &req).map(|v| Settings::from_json(&v)).unwrap_or_default()
    }

    pub fn interval_ms(&self) -> u64 {
        self.interval_minutes.saturating_mul(60_000)
    }

    /// Stock A19: snapshots older than "History length" days are deleted.
    /// Everything younger is kept (no hourly/daily thinning, stock has none).
    pub fn retention(&self) -> Retention {
        // f64 -> u64 `as` saturates; keep_days <= MAX_KEEP_DAYS anyway
        let max = (self.keep_days * DAY_MS as f64) as u64;
        Retention { keep_all_ms: max, hourly_for_ms: 0, note_max_age_ms: Some(max), attachment_max_age_ms: Some(max) }
    }
}

/// A version the File recovery modal lists (stock A5/A9/A11): a content
/// record of a Markdown / canvas file. Tombstones and rename records stay
/// in the journal (O2/O3, internal) but are never rows.
pub fn visible(e: &Entry) -> bool {
    e.sha.is_some() && !matches!(e.reason, Reason::Delete | Reason::Rename) && is_note(&e.path)
}

/// Newest-first visible versions of `path` (an NFD spelling finds the NFC
/// key, FR-STORE-04).
pub fn visible_versions(s: &Store, path: &str) -> Vec<Entry> {
    s.versions(&crate::history::nfc(path)).into_iter().filter(visible).collect()
}

/// Every path with at least one visible version, sorted (the modal's file
/// picker, stock G6 / A9: a deleted file's snapshots stay listed).
pub fn visible_files(s: &Store) -> Vec<String> {
    let set: std::collections::BTreeSet<&str> = s.entries().iter().filter(|e| visible(e)).map(|e| e.path.as_str()).collect();
    set.into_iter().map(str::to_string).collect()
}

/// Why a capture was deferred (flushed by [`FileHist::tick`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    OwnSave,
    External,
}


// ---- app glue: store id, plugin switch, settings reload, deferred flush ----

/// The store id of `vault`: sha256 of its canonical path (32 hex). Stock keys
/// snapshots by absolute path too (RECON A11 DOCUMENTED: moving the vault can
/// orphan them); no config write, no Sync vault id.
pub fn vault_id(vault: &Path) -> String {
    use sha2::{Digest, Sha256};
    let c = std::fs::canonicalize(vault).unwrap_or_else(|_| vault.to_path_buf());
    let h = Sha256::digest(c.as_os_str().as_encoded_bytes());
    h.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// The File recovery core plugin switch (RECON A1: ON by default). Only an
/// explicit `"file-recovery": false` in .obsidian/core-plugins.json turns it
/// off; a missing / unreadable file or key reads as ON.
pub fn plugin_on(core_plugins: &serde_json::Value) -> bool {
    core_plugins.get("file-recovery").and_then(serde_json::Value::as_bool) != Some(false)
}

impl FileHist {
    /// The settings tab wrote file-recovery.json: the open store of `vault`
    /// takes the new interval / history length now (retention applied).
    pub fn reload_settings(&self, vault: &Path) {
        let mut g = self.st.lock().unwrap_or_else(|p| p.into_inner());
        if let State::Open { vault: v, h } = &mut *g {
            if v == vault {
                if let Err(e) = h.set_settings(Settings::load(vault), now_ms()) {
                    eprintln!("[history] settings reload: {e}");
                }
            }
        }
    }

    /// The core plugin was switched: forget the open/off decision so the
    /// next hook re-runs `locate` (which reads the switch).
    pub fn reset(&self) {
        *self.st.lock().unwrap_or_else(|p| p.into_inner()) = State::Closed;
    }

    /// The core plugin switch of `vault` was written: re-read it NOW. Switched
    /// ON, the store opens at once and runs its load prune (FR-STORE-27,
    /// stock: aged versions go within ~60 s of enabling, no file event
    /// needed); OFF, the vault's history is off for the session.
    pub fn plugin_switched(&self, vault: &Path, locate: Locate) {
        self.reset();
        let _ = self.with(vault, locate, |_| ());
    }

    /// The app is exiting: store every deferred capture of the open store
    /// now (Hist::flush_all). Never opens a store. Returns how many.
    pub fn flush(&self) -> usize {
        let mut g = self.st.lock().unwrap_or_else(|p| p.into_inner());
        match &mut *g {
            State::Open { h, .. } => h.flush_all(now_ms()),
            _ => 0,
        }
    }

    /// Flush deferred captures of an ALREADY open store (never opens one:
    /// the watcher calls this every tick). Returns how many were stored.
    pub fn tick(&self, vault: &Path) -> usize {
        let mut g = self.st.lock().unwrap_or_else(|p| p.into_inner());
        match &mut *g {
            State::Open { vault: v, h } if v == vault => h.tick(now_ms()),
            _ => 0,
        }
    }
}

// ---- "Show changes" (stock A12): line diff vs the next older snapshot ------

/// One line of the inline diff: "eq" | "del" (red, removed) | "ins" (green, added).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DiffLine {
    pub op: &'static str,
    pub text: String,
}

/// LCS cells above this fall back to "all old removed, all new added".
const DIFF_CELLS_MAX: usize = 4_000_000;

/// Line-level diff old -> new (stock A12 is line based). Common prefix and
/// suffix are trimmed first, the middle is an LCS table; a pathological
/// middle (> DIFF_CELLS_MAX cells) degrades to delete-all + insert-all.
pub fn line_diff(old: &str, new: &str) -> Vec<DiffLine> {
    let a: Vec<&str> = if old.is_empty() { vec![] } else { old.split('\n').collect() };
    let b: Vec<&str> = if new.is_empty() { vec![] } else { new.split('\n').collect() };
    let mut p = 0;
    while p < a.len() && p < b.len() && a[p] == b[p] {
        p += 1;
    }
    let mut s = 0;
    while s < a.len() - p && s < b.len() - p && a[a.len() - 1 - s] == b[b.len() - 1 - s] {
        s += 1;
    }
    let (am, bm) = (&a[p..a.len() - s], &b[p..b.len() - s]);
    let line = |op, t: &str| DiffLine { op, text: t.to_string() };
    let mut out: Vec<DiffLine> = a[..p].iter().map(|&t| line("eq", t)).collect();
    let (n, m) = (am.len(), bm.len());
    if (n + 1).saturating_mul(m + 1) > DIFF_CELLS_MAX {
        out.extend(am.iter().map(|&t| line("del", t)));
        out.extend(bm.iter().map(|&t| line("ins", t)));
    } else {
        // l[i][j] = LCS length of am[i..] and bm[j..]
        let w = m + 1;
        let mut l = vec![0u32; (n + 1) * w];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                l[i * w + j] = if am[i] == bm[j] { l[(i + 1) * w + j + 1] + 1 } else { l[(i + 1) * w + j].max(l[i * w + j + 1]) };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n || j < m {
            if i < n && j < m && am[i] == bm[j] {
                out.push(line("eq", am[i]));
                i += 1;
                j += 1;
            } else if i < n && (j == m || l[(i + 1) * w + j] >= l[i * w + j + 1]) {
                // removed lines first on a tie: "- old" above "+ new"
                out.push(line("del", am[i]));
                i += 1;
            } else {
                out.push(line("ins", bm[j]));
                j += 1;
            }
        }
    }
    out.extend(a[a.len() - s..].iter().map(|&t| line("eq", t)));
    out
}

/// Stock A12: version `seq` against the next OLDER visible version of the
/// same path; the oldest diffs against empty.
pub fn diff_prev(s: &Store, seq: u64) -> Result<Vec<DiffLine>, HistoryError> {
    let e = s.entry(seq).cloned().ok_or_else(|| HistoryError::NotFound(format!("seq {seq}")))?;
    let new = s.read_version(seq)?;
    let older = visible_versions(s, &e.path).into_iter().find(|o| o.seq < seq);
    let old = match older {
        Some(o) => s.read_version(o.seq)?,
        None => Vec::new(),
    };
    Ok(line_diff(&String::from_utf8_lossy(&old), &String::from_utf8_lossy(&new)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use crate::history::{Head, HOUR_MS};

    const MIN: u64 = 60_000;
    const T0: u64 = 1_800_000_000_000;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("osd-filehist-{tag}-{}-{}", std::process::id(), now_ms()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("vault")).unwrap();
        fs::create_dir_all(d.join("data")).unwrap();
        d
    }

    fn hist(d: &Path, s: Settings) -> Hist {
        Hist::new(Store::open(&d.join("data"), "v", &d.join("vault"), Config::default()).unwrap(), s)
    }

    /// visible rows of `k`, newest first, as their text
    fn rows(h: &Hist, k: &str) -> Vec<String> {
        visible_versions(&h.store, k).iter().map(|e| String::from_utf8(h.store.read_version(e.seq).unwrap()).unwrap()).collect()
    }

    fn put(d: &Path, k: &str, s: &str) {
        let p = d.join("vault").join(k);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, s).unwrap();
    }

    #[test]
    fn settings_defaults_are_stock_and_reads_are_lenient() {
        assert_eq!(Settings::default(), Settings { interval_minutes: 5, keep_days: 7.0 });
        let s = Settings::from_json(&serde_json::json!({"intervalMinutes": 1, "keepDays": 30}));
        assert_eq!(s, Settings { interval_minutes: 1, keep_days: 30.0 });
        // hand-edited junk never switches history off
        let s = Settings::from_json(&serde_json::json!({"intervalMinutes": "x", "keepDays": 0}));
        assert_eq!(s, Settings::default());
        assert_eq!(Settings::from_json(&serde_json::json!({})), Settings::default());
        assert_eq!(Settings::from_json(&serde_json::json!({"keepDays": 1e12})).keep_days, MAX_KEEP_DAYS as f64);
        assert_eq!(Settings { interval_minutes: 2, keep_days: 1.0 }.interval_ms(), 2 * MIN);
    }

    #[test]
    fn settings_persist_to_file_recovery_json_in_stock_shape() {
        let d = tmp("cfg");
        let v = d.join("vault");
        assert_eq!(Settings::load(&v), Settings::default(), "absent file = defaults");
        let req = |p: serde_json::Value| crate::settings::VaultCfg { file: "file-recovery".into(), patch: Some(p) };
        crate::settings::vcfg_in(&v, &req(serde_json::json!({"intervalMinutes": 1, "keepDays": 7}))).unwrap();
        let body = fs::read_to_string(v.join(".obsidian/file-recovery.json")).unwrap();
        let j: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(j, serde_json::json!({"intervalMinutes": 1, "keepDays": 7}));
        assert_eq!(Settings::load(&v), Settings { interval_minutes: 1, keep_days: 7.0 });
        // a key stock may add round-trips; bad values / foreign keys are refused, file untouched
        fs::write(v.join(".obsidian/file-recovery.json"), "{\"intervalMinutes\": 3, \"keepDays\": 9, \"stockOnly\": true}").unwrap();
        crate::settings::vcfg_in(&v, &req(serde_json::json!({"keepDays": 2}))).unwrap();
        assert_eq!(Settings::load(&v), Settings { interval_minutes: 3, keep_days: 2.0 });
        let before = fs::read_to_string(v.join(".obsidian/file-recovery.json")).unwrap();
        assert!(before.contains("stockOnly"));
        for bad in [serde_json::json!({"keepDays": 0}), serde_json::json!({"intervalMinutes": -1}), serde_json::json!({"intervalMinutes": "5"}),
                    serde_json::json!({"keepDays": 1.5}), serde_json::json!({"other": 1})] {
            assert!(crate::settings::vcfg_in(&v, &req(bad.clone())).is_err(), "accepted {bad}");
        }
        assert_eq!(fs::read_to_string(v.join(".obsidian/file-recovery.json")).unwrap(), before);
        // the core plugin switch sits in core-plugins.json
        let cp = crate::settings::VaultCfg { file: "core-plugins".into(), patch: Some(serde_json::json!({"file-recovery": false})) };
        assert_eq!(crate::settings::vcfg_in(&v, &cp).unwrap(), serde_json::json!({"file-recovery": false}));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn open_takes_a_baseline_and_saves_are_one_per_interval() {
        let d = tmp("interval");
        let mut h = hist(&d, Settings { interval_minutes: 1, keep_days: 7.0 });
        put(&d, "Alpha.md", "orig");
        // A6: opening snapshots the current text; a second open with no change adds nothing
        h.opened("Alpha.md", T0).unwrap();
        h.opened("Alpha.md", T0 + 1).unwrap();
        assert_eq!(rows(&h, "Alpha.md"), vec!["orig"]);
        // A7: edits inside the interval: no row now, deferred
        put(&d, "Alpha.md", "orig A");
        h.own_save("Alpha.md", T0 + 10_000).unwrap();
        put(&d, "Alpha.md", "orig AB");
        h.own_save("Alpha.md", T0 + 20_000).unwrap();
        assert_eq!(rows(&h, "Alpha.md"), vec!["orig"]);
        assert_eq!(h.tick(T0 + 30_000), 0, "interval not over");
        // the deferred capture lands once the interval passed, with the latest text
        assert_eq!(h.tick(T0 + MIN), 1);
        assert_eq!(rows(&h, "Alpha.md"), vec!["orig AB", "orig"]);
        // a save after the interval is stored at once
        put(&d, "Alpha.md", "orig ABC");
        h.own_save("Alpha.md", T0 + 3 * MIN).unwrap();
        assert_eq!(rows(&h, "Alpha.md"), vec!["orig ABC", "orig AB", "orig"]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn external_edits_are_throttled_and_deferred_too() {
        let d = tmp("ext");
        let mut h = hist(&d, Settings { interval_minutes: 1, keep_days: 7.0 });
        put(&d, "Beta.md", "b1");
        h.external("Beta.md", T0).unwrap(); // A8: not open, still snapshotted
        put(&d, "Beta.md", "b2");
        h.external("Beta.md", T0 + 5_000).unwrap(); // inside the interval
        assert_eq!(rows(&h, "Beta.md"), vec!["b1"]);
        h.tick(T0 + MIN + 1);
        assert_eq!(rows(&h, "Beta.md"), vec!["b2", "b1"]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn only_markdown_and_canvas_get_rows() {
        let d = tmp("types");
        let mut h = hist(&d, Settings::default());
        put(&d, "img.png", "png");
        put(&d, "Board.canvas", "{}");
        h.external("img.png", T0).unwrap();
        h.opened("img.png", T0).unwrap();
        h.external("Board.canvas", T0).unwrap();
        assert_eq!(visible_files(&h.store), vec!["Board.canvas".to_string()]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn delete_adds_no_row_and_restore_recreates_the_file() {
        let d = tmp("del");
        let mut h = hist(&d, Settings { interval_minutes: 1, keep_days: 7.0 });
        put(&d, "Beta.md", "keep me");
        h.opened("Beta.md", T0).unwrap();
        h.pre_delete("Beta.md", T0 + MIN).unwrap();
        fs::remove_file(d.join("vault/Beta.md")).unwrap();
        h.external("Beta.md", T0 + MIN + 1).unwrap();
        // A9: rows stay, no "deleted" row; the picker still lists the file
        assert_eq!(rows(&h, "Beta.md"), vec!["keep me"]);
        assert_eq!(visible_files(&h.store), vec!["Beta.md".to_string()]);
        assert!(matches!(h.store.head("Beta.md"), Some(Head::Deleted { .. })));
        // A10: restore recreates it at its path and adds a row
        let seq = visible_versions(&h.store, "Beta.md")[0].seq;
        h.restore(seq, T0 + 2 * MIN).unwrap();
        assert_eq!(fs::read_to_string(d.join("vault/Beta.md")).unwrap(), "keep me");
        assert_eq!(rows(&h, "Beta.md").len(), 2);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn delete_keeps_a_deferred_edit_deviation() {
        let d = tmp("deldefer");
        let mut h = hist(&d, Settings { interval_minutes: 5, keep_days: 7.0 });
        put(&d, "N.md", "v1");
        h.opened("N.md", T0).unwrap();
        put(&d, "N.md", "v2 unsnapshotted");
        h.own_save("N.md", T0 + MIN).unwrap();
        h.pre_delete("N.md", T0 + 2 * MIN).unwrap();
        fs::remove_file(d.join("vault/N.md")).unwrap();
        assert_eq!(rows(&h, "N.md"), vec!["v2 unsnapshotted", "v1"]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn rename_does_not_carry_rows_to_the_new_path() {
        let d = tmp("ren");
        let mut h = hist(&d, Settings::default());
        put(&d, "Alpha.md", "alpha");
        h.opened("Alpha.md", T0).unwrap();
        fs::rename(d.join("vault/Alpha.md"), d.join("vault/Gamma.md")).unwrap();
        h.renamed("Alpha.md", "Gamma.md", T0 + 1).unwrap();
        // A11: rows stay under the old path; Gamma has none yet
        assert_eq!(rows(&h, "Alpha.md"), vec!["alpha"]);
        assert!(rows(&h, "Gamma.md").is_empty());
        assert_eq!(visible_files(&h.store), vec!["Alpha.md".to_string()]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn restore_writes_back_and_snapshots_unsaved_text_first() {
        let d = tmp("restore");
        let mut h = hist(&d, Settings { interval_minutes: 1, keep_days: 7.0 });
        put(&d, "A.md", "one");
        h.opened("A.md", T0).unwrap();
        put(&d, "A.md", "two");
        h.own_save("A.md", T0 + 2 * MIN).unwrap();
        put(&d, "A.md", "three (inside interval)");
        h.own_save("A.md", T0 + 2 * MIN + 1).unwrap();
        let first = visible_versions(&h.store, "A.md").last().unwrap().clone();
        let e = h.restore(first.seq, T0 + 2 * MIN + 2).unwrap();
        assert_eq!(e.reason, Reason::Restore);
        assert_eq!(fs::read_to_string(d.join("vault/A.md")).unwrap(), "one");
        // A15 row for the restore (interval ignored) + DEVIATION: the unsaved text survives
        assert_eq!(rows(&h, "A.md"), vec!["one", "three (inside interval)", "two", "one"]);
        assert_eq!(h.tick(T0 + 10 * MIN), 0, "restore cleared the deferred capture");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn clear_history_empties_everything() {
        let d = tmp("clear");
        let mut h = hist(&d, Settings::default());
        put(&d, "A.md", "a");
        put(&d, "B.md", "b");
        h.opened("A.md", T0).unwrap();
        h.opened("B.md", T0).unwrap();
        h.clear().unwrap();
        assert!(visible_files(&h.store).is_empty());
        assert!(h.store.entries().is_empty());
        let blobs = walk_files(&h.store.root().join("objects"));
        assert_eq!(blobs, 0, "blobs left after clear");
        // still works afterwards: the next open is a fresh baseline
        h.opened("A.md", T0 + 1).unwrap();
        assert_eq!(rows(&h, "A.md"), vec!["a"]);
        let _ = fs::remove_dir_all(&d);
    }

    fn walk_files(p: &Path) -> usize {
        let Ok(rd) = fs::read_dir(p) else { return 0 };
        rd.flatten().map(|e| if e.path().is_dir() { walk_files(&e.path()) } else { 1 }).sum()
    }

    #[test]
    fn history_length_drops_old_snapshots() {
        let d = tmp("keep");
        let mut h = hist(&d, Settings { interval_minutes: 1, keep_days: 7.0 });
        put(&d, "A.md", "old");
        h.opened("A.md", T0).unwrap();
        put(&d, "A.md", "newer");
        h.own_save("A.md", T0 + 3 * DAY_MS).unwrap();
        put(&d, "A.md", "newest");
        h.own_save("A.md", T0 + 9 * DAY_MS).unwrap();
        h.prune(T0 + 9 * DAY_MS).unwrap();
        assert_eq!(rows(&h, "A.md"), vec!["newest", "newer"], "8-day-old snapshot not dropped at keepDays 7");
        // a shorter history length deletes nothing in the session it is set in
        // (FR-STORE-26, stock prunes at load only) ...
        h.set_settings(Settings { interval_minutes: 1, keep_days: 1.0 }, T0 + 9 * DAY_MS).unwrap();
        assert_eq!(rows(&h, "A.md"), vec!["newest", "newer"], "set_settings pruned in-session");
        assert_eq!(h.settings.keep_days, 1.0);
        // ... and applies at the next load prune
        h.prune(T0 + 9 * DAY_MS).unwrap();
        assert_eq!(rows(&h, "A.md"), vec!["newest"]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn keep_days_fraction_is_honoured_and_junk_means_seven_days() {
        let k = |j: serde_json::Value| Settings::from_json(&serde_json::json!({ "keepDays": j })).keep_days;
        assert_eq!(k(serde_json::json!(1.5)), 1.5);
        assert_eq!(Settings { interval_minutes: 0, keep_days: 1.5 }.retention().note_max_age_ms, Some(36 * HOUR_MS));
        for junk in [serde_json::json!(0), serde_json::json!(0.5), serde_json::json!(-1), serde_json::json!("abc"), serde_json::json!(null)] {
            assert_eq!(k(junk.clone()), 7.0, "keepDays {junk}");
        }
        assert_eq!(Settings::from_json(&serde_json::json!({"intervalMinutes": 0})).keep_days, 7.0);
        // FR-STORE-23 on a store: keepDays 1.5 keeps a 30 h version, drops a 40 h one
        let d = tmp("k15");
        let mut h = hist(&d, Settings { interval_minutes: 0, keep_days: 1.5 });
        let now = T0 + 10 * DAY_MS;
        for (k, age) in [("A.md", 30), ("B.md", 40)] {
            put(&d, k, "old");
            h.opened(k, now - age * HOUR_MS).unwrap();
            put(&d, k, "new");
            h.own_save(k, now - HOUR_MS).unwrap();
        }
        h.prune(now).unwrap();
        assert_eq!(rows(&h, "A.md"), vec!["new", "old"], "30 h version pruned at 1.5 d");
        assert_eq!(rows(&h, "B.md"), vec!["new"], "40 h version kept at 1.5 d");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn plugin_switched_on_opens_the_store_and_prunes_now() {
        let d = tmp("plugon");
        let (v, data) = (d.join("vault"), d.join("data"));
        put(&d, "A.md", "old");
        {
            let mut h = Hist::new(Store::open(&data, "p1", &v, Config::default()).unwrap(), Settings::default());
            h.opened("A.md", now_ms() - 30 * DAY_MS).unwrap();
            put(&d, "A.md", "new");
            h.own_save("A.md", now_ms() - DAY_MS).unwrap();
            assert_eq!(rows(&h, "A.md").len(), 2);
        }
        let on = std::sync::atomic::AtomicBool::new(false);
        let loc = |_: &Path| on.load(std::sync::atomic::Ordering::SeqCst).then(|| (data.clone(), "p1".to_string()));
        let fh = FileHist::new();
        // OFF at launch: no store, nothing pruned
        fh.opened(&v, &loc, Path::new("A.md"));
        assert!(fh.with(&v, &loc, |_| ()).is_none());
        let log = fs::read_to_string(data.join("history/p1/index.log")).unwrap();
        assert_eq!(log.lines().filter(|l| l.contains("\tA.md")).count(), 2, "pruned while off");
        // switched ON: opened and pruned at once, no file event needed
        on.store(true, std::sync::atomic::Ordering::SeqCst);
        fh.plugin_switched(&v, &loc);
        let log = fs::read_to_string(data.join("history/p1/index.log")).unwrap();
        assert_eq!(log.lines().filter(|l| l.contains("\tA.md")).count(), 1, "30 d version not pruned on enable: {log}");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn quit_flush_stores_every_deferred_capture() {
        let d = tmp("flush");
        let mut h = hist(&d, Settings { interval_minutes: 5, keep_days: 7.0 });
        put(&d, "Q.md", "# Q\n\nq\n");
        h.opened("Q.md", T0).unwrap();
        put(&d, "Q.md", "# Q\n\nq pending\n");
        assert_eq!(h.own_save("Q.md", T0 + MIN).unwrap(), Outcome::Unchanged, "deferred by the interval");
        assert_eq!(rows(&h, "Q.md").len(), 1);
        assert_eq!(h.flush_all(T0 + MIN + 1), 1);
        assert_eq!(rows(&h, "Q.md"), vec!["# Q\n\nq pending\n", "# Q\n\nq\n"]);
        assert_eq!(h.flush_all(T0 + MIN + 2), 0, "nothing left pending");
        // FileHist::flush acts on the open store only and never opens one
        let fh = FileHist::new();
        assert_eq!(fh.flush(), 0);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn nfd_file_name_is_keyed_nfc() {
        let nfd = "Cafe\u{301}.md";
        assert_eq!(key(Path::new(nfd)).as_deref(), Some("Caf\u{e9}.md"));
        assert_eq!(key(Path::new("sub/Cafe\u{301}.md")).as_deref(), Some("sub/Caf\u{e9}.md"));
        let d = tmp("nfd");
        let v = d.join("vault");
        let data = d.join("data");
        let loc = move |_: &Path| Some((data.clone(), "n1".to_string()));
        fs::create_dir_all(v.join(".obsidian")).unwrap();
        fs::write(v.join(".obsidian/file-recovery.json"), r#"{"intervalMinutes":0,"keepDays":7}"#).unwrap();
        put(&d, nfd, "# N\n");
        let fh = FileHist::new();
        fh.opened(&v, &loc, Path::new(nfd));
        put(&d, nfd, "# N\nnfd\n");
        fh.external(&v, &loc, Path::new(nfd));
        put(&d, nfd, "# N\nnfd2\n");
        fh.external(&v, &loc, Path::new(nfd));
        let (files, n_nfd, n_nfc) = fh
            .with(&v, &loc, |h| (visible_files(&h.store), visible_versions(&h.store, nfd).len(), visible_versions(&h.store, "Caf\u{e9}.md").len()))
            .unwrap();
        assert_eq!(files, vec!["Caf\u{e9}.md".to_string()], "one NFC key");
        assert_eq!((n_nfd, n_nfc), (3, 3), "an NFD and an NFC lookup see the same 3 versions");
        let tomb = fh.with(&v, &loc, |h| h.store.entries().iter().any(|e| e.reason == Reason::Delete)).unwrap();
        assert!(!tomb, "the NFD file on disk was taken for deleted");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn renamed_or_moved_vault_keeps_its_history() {
        let d = tmp("vmove");
        let data = d.join("data");
        let by_path = |root: &Path| Some((data.clone(), vault_id(root)));
        let v1 = d.join("m1/vaultM1");
        fs::create_dir_all(v1.join(".obsidian")).unwrap();
        fs::write(v1.join(".obsidian/file-recovery.json"), r#"{"intervalMinutes":0,"keepDays":7}"#).unwrap();
        fs::write(v1.join("Mv.md"), "# M\n").unwrap();
        let rows_of = |v: &Path| {
            let fh = FileHist::new();
            fh.opened(v, &by_path, Path::new("Mv.md"));
            fh.with(v, &by_path, |h| visible_versions(&h.store, "Mv.md").len()).unwrap()
        };
        {
            let fh = FileHist::new();
            fh.opened(&v1, &by_path, Path::new("Mv.md"));
            fs::write(v1.join("Mv.md"), "# M\nm-edit\n").unwrap();
            fh.external(&v1, &by_path, Path::new("Mv.md"));
            fs::write(v1.join("Mv.md"), "# M\nm-edit2\n").unwrap();
            fh.external(&v1, &by_path, Path::new("Mv.md"));
        }
        assert_eq!(rows_of(&v1), 3);
        // moved (FR-STORE-09), renamed (FR-STORE-12), moved to another parent (FR-STORE-13)
        let mut cur = v1.clone();
        for next in [d.join("m2/vaultM1"), d.join("m2/vaultM2"), d.join("movedest/vaultM2")] {
            fs::create_dir_all(next.parent().unwrap()).unwrap();
            fs::rename(&cur, &next).unwrap();
            assert_eq!(rows_of(&next), 3, "history lost after moving to {}", next.display());
            cur = next;
        }
        let stores = fs::read_dir(data.join("history")).unwrap().count();
        assert_eq!(stores, 1, "the store was moved, not copied");
        // a COPY of the vault is another vault: fresh history, the original keeps its own
        let copy = d.join("copy/vaultM2");
        fs::create_dir_all(copy.join(".obsidian")).unwrap();
        fs::write(copy.join("Mv.md"), fs::read(cur.join("Mv.md")).unwrap()).unwrap();
        assert_eq!(rows_of(&copy), 1);
        assert_eq!(rows_of(&cur), 3);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn store_lives_outside_the_vault_and_reads_the_vault_settings() {
        let d = tmp("loc");
        let (v, data) = (d.join("vault"), d.join("data"));
        put(&d, ".obsidian/file-recovery.json", "{\"intervalMinutes\":1,\"keepDays\":3}");
        put(&d, "sub/N.md", "x");
        let loc = |_: &Path| Some((data.clone(), "v1".to_string()));
        let fh = FileHist::new();
        fh.opened(&v, &loc, Path::new("sub/N.md"));
        assert_eq!(fh.with(&v, &loc, |h| h.settings).unwrap(), Settings { interval_minutes: 1, keep_days: 3.0 });
        assert_eq!(fh.with(&v, &loc, |h| visible_files(&h.store)).unwrap(), vec!["sub/N.md".to_string()]);
        assert!(data.join("history/v1/index.log").is_file());
        assert!(!v.join("history").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn disabled_or_unopenable_store_never_fails_a_hook() {
        let d = tmp("off");
        let v = d.join("vault");
        let h = FileHist::new();
        fs::write(v.join("N.md"), "x").unwrap();
        let none = |_: &Path| None;
        h.own_save(&v, &none, Path::new("N.md"));
        assert!(h.with(&v, &none, |_| ()).is_none());
        // a store root inside the vault is refused -> OFF, hook is a no-op
        let h2 = FileHist::new();
        let inside = |_: &Path| Some((v.clone(), "v3".to_string()));
        h2.own_save(&v, &inside, Path::new("N.md"));
        assert!(h2.with(&v, &inside, |_| ()).is_none());
        assert!(!v.join("history").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn key_is_slash_joined_and_rejects_non_relative() {
        assert_eq!(key(Path::new("a/b.md")).as_deref(), Some("a/b.md"));
        assert_eq!(key(Path::new("/abs.md")), None);
        assert_eq!(key(Path::new("../x.md")), None);
        assert_eq!(key(Path::new("")), None);
    }

    fn ops(d: &[DiffLine]) -> Vec<String> {
        d.iter().map(|l| format!("{} {}", l.op, l.text)).collect()
    }

    #[test]
    fn line_diff_is_line_level_and_minimal() {
        assert_eq!(ops(&line_diff("a\nb\nc", "a\nB\nc")), ["eq a", "del b", "ins B", "eq c"]);
        assert_eq!(ops(&line_diff("", "x\ny")), ["ins x", "ins y"]);
        assert_eq!(ops(&line_diff("x", "")), ["del x"]);
        assert_eq!(ops(&line_diff("same", "same")), ["eq same"]);
        assert_eq!(ops(&line_diff("1\n2\n3\n4", "1\n3\n4\n5")), ["eq 1", "del 2", "eq 3", "eq 4", "ins 5"]);
        // every old line is accounted for exactly once (eq/del), every new line (eq/ins)
        let (a, b) = ("p\nq\nr\ns\nt", "q\nx\ns\nt\nu\np");
        let d = line_diff(a, b);
        let old: Vec<&str> = d.iter().filter(|l| l.op != "ins").map(|l| l.text.as_str()).collect();
        let new: Vec<&str> = d.iter().filter(|l| l.op != "del").map(|l| l.text.as_str()).collect();
        assert_eq!(old.join("\n"), a);
        assert_eq!(new.join("\n"), b);
    }

    #[test]
    fn diff_prev_is_against_the_next_older_snapshot_and_oldest_against_empty() {
        let d = tmp("diffprev");
        let mut h = hist(&d, Settings { interval_minutes: 1, keep_days: 7.0 });
        put(&d, "N.md", "a");
        h.opened("N.md", T0).unwrap();
        put(&d, "N.md", "a\nb");
        h.own_save("N.md", T0 + MIN).unwrap();
        let v = visible_versions(&h.store, "N.md");
        assert_eq!(v.len(), 2);
        assert_eq!(ops(&diff_prev(&h.store, v[0].seq).unwrap()), ["eq a", "ins b"]);
        assert_eq!(ops(&diff_prev(&h.store, v[1].seq).unwrap()), ["ins a"]);
        assert!(diff_prev(&h.store, 9999).is_err());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn plugin_switch_is_on_unless_explicitly_false() {
        assert!(plugin_on(&serde_json::json!({})));
        assert!(plugin_on(&serde_json::json!({"canvas": false})));
        assert!(plugin_on(&serde_json::json!({"file-recovery": true})));
        assert!(!plugin_on(&serde_json::json!({"file-recovery": false})));
    }

    #[test]
    fn vault_id_is_a_valid_store_id_and_stable() {
        let d = tmp("vid");
        let v = d.join("vault");
        let id = vault_id(&v);
        assert_eq!(id.len(), 32);
        assert!(crate::history::validate_vault_id(&id).is_ok());
        assert_eq!(id, vault_id(&v));
        assert_ne!(id, vault_id(&d.join("data")));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn reload_tick_and_reset_act_on_the_open_store_only() {
        let d = tmp("reload");
        let v = d.join("vault");
        let data = d.join("data");
        let loc = move |_: &Path| Some((data.clone(), "r1".to_string()));
        let h = FileHist::new();
        // tick never opens a store
        assert_eq!(h.tick(&v), 0);
        fs::create_dir_all(v.join(".obsidian")).unwrap();
        fs::write(v.join(".obsidian/file-recovery.json"), r#"{"intervalMinutes":0,"keepDays":7}"#).unwrap();
        put(&d, "N.md", "one");
        h.opened(&v, &loc, Path::new("N.md"));
        assert_eq!(h.with(&v, &loc, |x| x.settings.interval_minutes), Some(0));
        fs::write(v.join(".obsidian/file-recovery.json"), r#"{"intervalMinutes":9,"keepDays":3}"#).unwrap();
        h.reload_settings(&v);
        assert_eq!(h.with(&v, &loc, |x| x.settings), Some(Settings { interval_minutes: 9, keep_days: 3.0 }));
        h.reset();
        // reopened lazily from disk, same settings
        assert_eq!(h.with(&v, &loc, |x| visible_files(&x.store)), Some(vec!["N.md".to_string()]));
        let _ = fs::remove_dir_all(&d);
    }
}
