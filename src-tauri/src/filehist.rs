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
    /// the note the editor last opened (renames follow it)
    last_open: Option<String>,
    /// the active note was renamed to this path: an editor re-load of it is
    /// the same session, not a new open (FR-TRIG-15); cleared by any other open
    renamed_active: Option<String>,
}

impl Hist {
    pub fn new(store: Store, settings: Settings) -> Hist {
        Hist { store, settings, pending: BTreeMap::new(), last_open: None, renamed_active: None }
    }

    /// Newest listed row of `k` (ts), if any.
    fn newest_ts(&self, k: &str) -> Option<u64> {
        visible_versions(&self.store, k).first().map(|e| e.ts_ms)
    }

    /// Stock A7/A8: at most one snapshot per interval per file, measured
    /// from that file's newest listed snapshot.
    fn due(&self, k: &str, now: u64) -> bool {
        self.due_from(self.newest_ts(k), now)
    }

    fn due_from(&self, anchor: Option<u64>, now: u64) -> bool {
        anchor.is_none_or(|t| now.saturating_sub(t) >= self.settings.interval_ms())
    }

    /// Stock A6 + the trigger model: an open is an EVENT like a save —
    /// content equal to the newest row -> nothing; due -> a row now; else
    /// pending (flushed by [`Hist::tick`]). A re-load of the active note
    /// right after it was renamed is not an open (FR-TRIG-15).
    pub fn opened(&mut self, k: &str, now: u64) -> Result<Outcome, HistoryError> {
        if !is_note(k) {
            return Ok(Outcome::Skipped(Skip::NotRegularFile));
        }
        if self.renamed_active.as_deref() == Some(k) {
            return Ok(Outcome::Unchanged);
        }
        self.renamed_active = None;
        self.last_open = Some(k.to_string());
        self.gate(k, now, Kind::Open)
    }

    /// An app save of `k` (call AFTER the write): stored now when due, else
    /// deferred to [`Hist::tick`] (stock A7).
    pub fn own_save(&mut self, k: &str, now: u64) -> Result<Outcome, HistoryError> {
        self.gate(k, now, Kind::OwnSave)
    }

    /// The watcher saw `k` change (stock A8). A vanished file journals an
    /// internal tombstone (not a row, A9).
    pub fn external(&mut self, k: &str, now: u64) -> Result<Outcome, HistoryError> {
        if !self.store.vault_root().join(k).exists() {
            self.pending.remove(k);
            return self.store.record_external(k, now);
        }
        self.gate(k, now, Kind::External)
    }

    fn gate(&mut self, k: &str, now: u64, why: Kind) -> Result<Outcome, HistoryError> {
        if !is_note(k) {
            return Ok(Outcome::Skipped(Skip::NotRegularFile));
        }
        let anchor = self.newest_ts(k);
        if self.due_from(anchor, now) {
            self.pending.remove(k);
            return self.capture(k, now, why);
        }
        // equal to the newest row: nothing to defer (a pending edit typed
        // back to the stored bytes is dropped at the tick, FR-TRIG-07)
        // an external change waiting is not downgraded by a later own save
        let e = self.pending.entry(k.to_string()).or_insert(Pending { why, anchor });
        if why == Kind::External {
            e.why = Kind::External;
        }
        Ok(Outcome::Unchanged)
    }

    fn capture(&mut self, k: &str, now: u64, why: Kind) -> Result<Outcome, HistoryError> {
        let r = match why {
            Kind::OwnSave => Reason::OwnSave,
            Kind::External => Reason::External,
            Kind::Open => Reason::Idle,
        };
        self.store.capture_row(k, r, now)
    }

    /// Just BEFORE the app overwrites `k`. DEVIATION (data loss): an external
    /// change still waiting for its interval would be overwritten unseen, so
    /// it is snapshotted now. Otherwise nothing (stock A7 throttle holds).
    pub fn pre_write(&mut self, k: &str, now: u64) -> Result<Outcome, HistoryError> {
        if self.pending.get(k).map(|p| p.why) == Some(Kind::External) {
            self.pending.remove(k);
            return self.store.capture_row(k, Reason::PreWrite, now);
        }
        Ok(Outcome::Unchanged)
    }

    /// Just BEFORE the app deletes `k`. Stock A9 adds no row; DEVIATION
    /// (data loss): bytes newer than the last snapshot (a deferred capture)
    /// are snapshotted first so the delete cannot lose them. The internal
    /// tombstone is journaled either way.
    pub fn pre_delete(&mut self, k: &str, now: u64) -> Result<Outcome, HistoryError> {
        if is_note(k) && self.pending.remove(k).is_some() {
            self.store.capture_row(k, Reason::PreWrite, now)?;
        }
        self.store.snapshot_before_delete(k, now)
    }

    /// After a move on disk. Journaled internally (O2); the new path gets no
    /// row from it (stock A11), the old path keeps its rows.
    /// DEVIATION (FR-TRIG-14, stock drops it): a pending edit follows the
    /// note to its new path, still anchored on the OLD path's newest row, so
    /// it is stored one interval after that row under the name the note has
    /// then (renamed away and back inside the interval -> the original path,
    /// nothing under the transit name, FR-TRIG-17).
    pub fn renamed(&mut self, from: &str, to: &str, now: u64) -> Result<Outcome, HistoryError> {
        if let Some(p) = self.pending.remove(from) {
            self.pending.insert(to.to_string(), p);
        }
        if self.last_open.as_deref() == Some(from) {
            self.last_open = Some(to.to_string());
            self.renamed_active = Some(to.to_string());
        }
        self.store.record_rename(from, to, now)
    }

    /// Flush deferred captures whose interval has passed (stock A8
    /// "deferred snapshot after interval"). Returns how many were stored.
    pub fn tick(&mut self, now: u64) -> usize {
        let ready: Vec<(String, Kind)> = self
            .pending
            .iter()
            .filter(|(_, p)| self.due_from(p.anchor, now))
            .map(|(k, p)| (k.clone(), p.why))
            .collect();
        self.flush(ready, now, "deferred")
    }

    /// DEVIATION (FR-TRIG-21 / FR-STORE-16, stock loses them): every pending
    /// capture is stored NOW, interval or not — the app is quitting and the
    /// pending set lives in memory only.
    pub fn flush_all(&mut self, now: u64) -> usize {
        let all: Vec<(String, Kind)> = self.pending.iter().map(|(k, p)| (k.clone(), p.why)).collect();
        self.flush(all, now, "quit")
    }

    fn flush(&mut self, list: Vec<(String, Kind)>, now: u64, what: &str) -> usize {
        let mut n = 0;
        for (k, why) in list {
            self.pending.remove(&k);
            match self.capture(&k, now, why) {
                Ok(Outcome::Stored(_)) => n += 1,
                Ok(_) => {}
                Err(e) => eprintln!("[history] {what} {k:?}: {e}"),
            }
        }
        n
    }

    /// Paths with a deferred capture (tests / census).
    pub fn pending_paths(&self) -> Vec<String> {
        self.pending.keys().cloned().collect()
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

    /// New settings from the settings tab: retention applies at once.
    pub fn set_settings(&mut self, s: Settings, now: u64) -> Result<(), HistoryError> {
        self.settings = s;
        self.prune(now)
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

/// Vault-relative path as the store keys it (`/` separated). `None` for
/// anything that is not a plain relative path.
pub fn key(rel: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for c in rel.components() {
        match c {
            Component::Normal(s) => parts.push(s.to_str()?),
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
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
                Some((data, id)) => match Store::open(&data, &id, vault, Config::default()) {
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
pub const DEFAULT_INTERVAL_MINUTES: f64 = 5.0;
pub const DEFAULT_KEEP_DAYS: u64 = 7;
/// Upper bounds a write may store (one year); a larger value in a file read
/// from disk is clamped, never an error.
pub const MAX_INTERVAL_MINUTES: u64 = 525_600;
pub const MAX_KEEP_DAYS: u64 = 36_500;

/// `.obsidian/file-recovery.json`, stock's shape `{"intervalMinutes":N,"keepDays":N}`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    /// minutes; a fraction is honoured as stock does (0.25 = a 15 s throttle, FR-TRIG-20)
    pub interval_minutes: f64,
    pub keep_days: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { interval_minutes: DEFAULT_INTERVAL_MINUTES, keep_days: DEFAULT_KEEP_DAYS }
    }
}

impl Settings {
    /// Lenient read: a missing / non-integer key falls back to its default
    /// (a hand-edited file never switches history off).
    pub fn from_json(v: &serde_json::Value) -> Settings {
        let d = Settings::default();
        let num = |k: &str| v.get(k).and_then(serde_json::Value::as_f64).filter(|f| f.is_finite() && *f >= 0.0);
        let int = |k: &str| v.get(k).and_then(|x| x.as_u64().or_else(|| x.as_f64().filter(|f| f.is_finite() && *f >= 0.0).map(|f| f as u64)));
        Settings {
            interval_minutes: num("intervalMinutes").map_or(d.interval_minutes, |n| n.min(MAX_INTERVAL_MINUTES as f64)),
            keep_days: int("keepDays").filter(|n| *n >= 1).map_or(d.keep_days, |n| n.min(MAX_KEEP_DAYS)),
        }
    }

    /// The vault's file (absent / unreadable = defaults).
    pub fn load(vault: &Path) -> Settings {
        let req = crate::settings::VaultCfg { file: "file-recovery".into(), patch: None };
        crate::settings::vcfg_in(vault, &req).map(|v| Settings::from_json(&v)).unwrap_or_default()
    }

    pub fn interval_ms(&self) -> u64 {
        // from_json keeps it finite and >= 0; the cast saturates anyway
        (self.interval_minutes * 60_000.0).round() as u64
    }

    /// Stock A19: snapshots older than "History length" days are deleted.
    /// Everything younger is kept (no hourly/daily thinning, stock has none).
    pub fn retention(&self) -> Retention {
        let max = self.keep_days.saturating_mul(DAY_MS);
        Retention { keep_all_ms: max, hourly_for_ms: 0, note_max_age_ms: Some(max), attachment_max_age_ms: Some(max) }
    }
}

/// A version the File recovery modal lists (stock A5/A9/A11): a content
/// record of a Markdown / canvas file. Tombstones and rename records stay
/// in the journal (O2/O3, internal) but are never rows.
pub fn visible(e: &Entry) -> bool {
    e.sha.is_some() && !matches!(e.reason, Reason::Delete | Reason::Rename) && is_note(&e.path)
}

/// Newest-first visible versions of `path`.
pub fn visible_versions(s: &Store, path: &str) -> Vec<Entry> {
    s.versions(path).into_iter().filter(visible).collect()
}

/// What the modal lists for `path`: its own visible versions plus, DEVIATION
/// (FR-TYPES-17), those of a name differing only in letter case that was
/// renamed INTO `path` (Case.md -> case.md is the same note to the user;
/// Restore of such a row targets `path`, see Store::restore). Any other
/// rename keeps its rows under the old path (stock A11). Newest first.
pub fn listed_versions(s: &Store, path: &str) -> Vec<Entry> {
    let low = path.to_lowercase();
    let mut alias: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for e in s.entries() {
        if let Some(f) = e.from.as_deref() {
            if e.reason == Reason::Rename && f != path && f.to_lowercase() == low && s.current_path(f, e.seq.saturating_sub(1)) == path {
                alias.insert(f.to_string());
            }
        }
    }
    let mut v = visible_versions(s, path);
    for a in &alias {
        v.extend(visible_versions(s, a));
    }
    v.sort_by(|a, b| b.seq.cmp(&a.seq));
    v
}

/// Every path with at least one visible version, sorted (the modal's file
/// picker, stock G6 / A9: a deleted file's snapshots stay listed).
pub fn visible_files(s: &Store) -> Vec<String> {
    let set: std::collections::BTreeSet<&str> = s.entries().iter().filter(|e| visible(e)).map(|e| e.path.as_str()).collect();
    set.into_iter().map(str::to_string).collect()
}

/// Why a capture was deferred (flushed by [`FileHist::tick`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    OwnSave,
    External,
    Open,
}

/// A deferred capture: what raised it and the newest-row ts it waits on
/// (kept across a rename: the interval runs from the note's last row).
#[derive(Debug, Clone, Copy)]
struct Pending {
    why: Kind,
    anchor: Option<u64>,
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

    /// The app is quitting: store every pending capture of the open store
    /// now (never opens one). Returns how many were stored.
    pub fn flush_all(&self) -> usize {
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
    use crate::history::Head;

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
        assert_eq!(Settings::default(), Settings { interval_minutes: 5.0, keep_days: 7 });
        let s = Settings::from_json(&serde_json::json!({"intervalMinutes": 1, "keepDays": 30}));
        assert_eq!(s, Settings { interval_minutes: 1.0, keep_days: 30 });
        // hand-edited junk never switches history off
        let s = Settings::from_json(&serde_json::json!({"intervalMinutes": "x", "keepDays": 0}));
        assert_eq!(s, Settings::default());
        assert_eq!(Settings::from_json(&serde_json::json!({})), Settings::default());
        assert_eq!(Settings::from_json(&serde_json::json!({"keepDays": 1e12})).keep_days, MAX_KEEP_DAYS);
        assert_eq!(Settings { interval_minutes: 2.0, keep_days: 1 }.interval_ms(), 2 * MIN);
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
        assert_eq!(Settings::load(&v), Settings { interval_minutes: 1.0, keep_days: 7 });
        // a key stock may add round-trips; bad values / foreign keys are refused, file untouched
        fs::write(v.join(".obsidian/file-recovery.json"), "{\"intervalMinutes\": 3, \"keepDays\": 9, \"stockOnly\": true}").unwrap();
        crate::settings::vcfg_in(&v, &req(serde_json::json!({"keepDays": 2}))).unwrap();
        assert_eq!(Settings::load(&v), Settings { interval_minutes: 3.0, keep_days: 2 });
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
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7 });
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
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7 });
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
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7 });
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
        let mut h = hist(&d, Settings { interval_minutes: 5.0, keep_days: 7 });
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
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7 });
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
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7 });
        put(&d, "A.md", "old");
        h.opened("A.md", T0).unwrap();
        put(&d, "A.md", "newer");
        h.own_save("A.md", T0 + 3 * DAY_MS).unwrap();
        put(&d, "A.md", "newest");
        h.own_save("A.md", T0 + 9 * DAY_MS).unwrap();
        h.prune(T0 + 9 * DAY_MS).unwrap();
        assert_eq!(rows(&h, "A.md"), vec!["newest", "newer"], "8-day-old snapshot not dropped at keepDays 7");
        // a shorter history length applies when it is set
        h.set_settings(Settings { interval_minutes: 1.0, keep_days: 1 }, T0 + 9 * DAY_MS).unwrap();
        assert_eq!(rows(&h, "A.md"), vec!["newest"]);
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
        assert_eq!(fh.with(&v, &loc, |h| h.settings).unwrap(), Settings { interval_minutes: 1.0, keep_days: 3 });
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
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7 });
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
        assert_eq!(h.with(&v, &loc, |x| x.settings.interval_minutes), Some(0.0));
        fs::write(v.join(".obsidian/file-recovery.json"), r#"{"intervalMinutes":9,"keepDays":3}"#).unwrap();
        h.reload_settings(&v);
        assert_eq!(h.with(&v, &loc, |x| x.settings), Some(Settings { interval_minutes: 9.0, keep_days: 3 }));
        h.reset();
        // reopened lazily from disk, same settings
        assert_eq!(h.with(&v, &loc, |x| visible_files(&x.store)), Some(vec!["N.md".to_string()]));
        let _ = fs::remove_dir_all(&d);
    }

    // ---- goal impl-backend (098 trigger gates) ------------------------

    fn mv(d: &Path, h: &mut Hist, from: &str, to: &str, t: u64) {
        fs::rename(d.join("vault").join(from), d.join("vault").join(to)).unwrap();
        h.renamed(from, to, t).unwrap();
    }

    #[test]
    fn fractional_interval_is_stored_and_honoured_fr_trig_20() {
        let s = Settings::from_json(&serde_json::json!({"intervalMinutes": 0.25, "keepDays": 7}));
        assert_eq!(s.interval_minutes, 0.25);
        assert_eq!(s.interval_ms(), 15_000);
        let d = tmp("frac");
        let v = d.join("vault");
        let req = crate::settings::VaultCfg { file: "file-recovery".into(), patch: Some(serde_json::json!({"intervalMinutes": 0.25})) };
        crate::settings::vcfg_in(&v, &req).unwrap();
        let j: serde_json::Value = serde_json::from_str(&fs::read_to_string(v.join(".obsidian/file-recovery.json")).unwrap()).unwrap();
        assert_eq!(j["intervalMinutes"], serde_json::json!(0.25));
        assert_eq!(Settings::load(&v).interval_ms(), 15_000);
        let mut h = hist(&d, Settings::load(&v));
        put(&d, "F9.md", "f");
        put(&d, "F17.md", "g");
        h.opened("F9.md", T0).unwrap();
        h.opened("F17.md", T0).unwrap();
        put(&d, "F9.md", "f f9");
        h.own_save("F9.md", T0 + 12_000).unwrap();
        assert_eq!(rows(&h, "F9.md"), vec!["f"], "inside 15 s: deferred");
        put(&d, "F17.md", "g f17");
        h.own_save("F17.md", T0 + 16_000).unwrap();
        assert_eq!(rows(&h, "F17.md"), vec!["g f17", "g"], "past 15 s: a row at once");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn pending_edit_survives_rename_away_fr_trig_14() {
        let d = tmp("renaway");
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7 });
        put(&d, "RenAway.md", "base");
        h.opened("RenAway.md", T0).unwrap();
        put(&d, "RenAway.md", "base r-pending");
        h.own_save("RenAway.md", T0 + 5_000).unwrap();
        mv(&d, &mut h, "RenAway.md", "RenAway2.md", T0 + 7_000);
        // the editor re-loads the renamed active note: not an open
        h.opened("RenAway2.md", T0 + 7_100).unwrap();
        assert_eq!(h.tick(T0 + 8_000), 0, "anchored on RenAway's row: not due yet");
        assert_eq!(h.tick(T0 + MIN), 1);
        assert_eq!(rows(&h, "RenAway2.md"), vec!["base r-pending"]);
        assert_eq!(rows(&h, "RenAway.md"), vec!["base"]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn pending_edit_renamed_away_and_back_lands_on_the_original_path_fr_trig_17() {
        let d = tmp("renback");
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7 });
        put(&d, "RenBack.md", "base");
        h.opened("RenBack.md", T0).unwrap();
        put(&d, "RenBack.md", "base n-pending");
        h.own_save("RenBack.md", T0 + 5_000).unwrap();
        mv(&d, &mut h, "RenBack.md", "RenBackx.md", T0 + 6_000);
        assert_eq!(h.tick(T0 + 7_000), 0, "no row under the transit name");
        mv(&d, &mut h, "RenBackx.md", "RenBack.md", T0 + 8_000);
        h.opened("RenBack.md", T0 + 8_100).unwrap();
        assert_eq!(h.tick(T0 + MIN), 1);
        assert_eq!(rows(&h, "RenBack.md"), vec!["base n-pending", "base"]);
        assert!(rows(&h, "RenBackx.md").is_empty());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn renamed_note_gets_a_baseline_on_its_next_real_open_fr_trig_15_16() {
        let d = tmp("renopen");
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7 });
        put(&d, "RenActive.md", "same bytes");
        put(&d, "Other.md", "other");
        h.opened("RenActive.md", T0).unwrap();
        mv(&d, &mut h, "RenActive.md", "RenActive2.md", T0 + 1_000);
        // FR-TRIG-15: the rename and the editor's re-load of the active note write no row
        h.opened("RenActive2.md", T0 + 1_100).unwrap();
        assert_eq!(h.tick(T0 + 5 * MIN), 0);
        assert!(rows(&h, "RenActive2.md").is_empty());
        // FR-TRIG-16: after another note, opening it is a real open (no cross-path dedup)
        h.opened("Other.md", T0 + 6 * MIN).unwrap();
        h.opened("RenActive2.md", T0 + 6 * MIN + 1).unwrap();
        assert_eq!(rows(&h, "RenActive2.md"), vec!["same bytes"]);
        assert_eq!(rows(&h, "RenActive.md"), vec!["same bytes"]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_retained_tab_brought_back_counts_as_an_open_fr_trig_16() {
        // the quick switcher focuses a tab that already shows the note (no re-read): the UI must still report the
        // open, else the renamed note (its tab renamed in place) never gets its baseline under the new path
        let fr = include_str!("../../ui/filerec.js");
        assert!(fr.contains("function opened(name) { lastNote = name;"), "opened() must track the shown note even while off");
        assert!(fr.contains("function activated(name) { if (name && name !== lastNote) opened(name); }"));
        assert!(fr.contains("opened, activated,"), "FR exports activated");
        let ui = include_str!("../../ui/main.js");
        assert!(ui.contains("if (n && FR && FR.activated) FR.activated(n);"), "loadActive reports a retained tab");
        // backend: repeated re-loads of the renamed active note (no other open in between) stay rowless (FR-TRIG-15)
        let d = tmp("renreload");
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7 });
        put(&d, "RA.md", "ra");
        put(&d, "Alpha.md", "alpha");
        h.opened("RA.md", T0).unwrap();
        mv(&d, &mut h, "RA.md", "RA2.md", T0 + 1_000);
        for i in 0..3 {
            h.opened("RA2.md", T0 + 1_100 + i).unwrap();
        }
        assert_eq!(h.tick(T0 + 5 * MIN), 0);
        assert!(rows(&h, "RA2.md").is_empty());
        // the focus moves to Alpha's retained tab and back: a real open -> baseline under RA2.md, RA.md keeps its row
        h.opened("Alpha.md", T0 + 6 * MIN).unwrap();
        h.opened("RA2.md", T0 + 6 * MIN + 500).unwrap();
        assert_eq!(rows(&h, "RA2.md"), vec!["ra"]);
        assert_eq!(rows(&h, "RA.md"), vec!["ra"]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn open_is_throttled_like_a_save_and_dedups_against_the_newest_row() {
        let d = tmp("openthr");
        let mut h = hist(&d, Settings { interval_minutes: 2.0, keep_days: 7 });
        put(&d, "R.md", "r1");
        h.opened("R.md", T0).unwrap();
        // changed while closed, reopened inside the interval: deferred, not a row now (FR-TRIG-23 bound)
        put(&d, "R.md", "r2");
        h.opened("R.md", T0 + MIN).unwrap();
        assert_eq!(rows(&h, "R.md"), vec!["r1"]);
        assert_eq!(h.pending_paths(), vec!["R.md".to_string()]);
        assert_eq!(h.tick(T0 + 2 * MIN), 1);
        assert_eq!(rows(&h, "R.md"), vec!["r2", "r1"]);
        // past the interval: a changed note gets its row at the open
        put(&d, "R.md", "r3");
        h.opened("R.md", T0 + 5 * MIN).unwrap();
        assert_eq!(rows(&h, "R.md"), vec!["r3", "r2", "r1"]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn quit_stores_every_pending_capture_fr_trig_21() {
        let d = tmp("quit");
        let v = d.join("vault");
        let data = d.join("data");
        let loc = move |_: &Path| Some((data.clone(), "q1".to_string()));
        fs::create_dir_all(v.join(".obsidian")).unwrap();
        fs::write(v.join(".obsidian/file-recovery.json"), r#"{"intervalMinutes":5,"keepDays":7}"#).unwrap();
        let fh = FileHist::new();
        assert_eq!(fh.flush_all(), 0, "no store open: nothing, never opens one");
        put(&d, "QuitPend.md", "q");
        put(&d, "Other.md", "o");
        fh.opened(&v, &loc, Path::new("QuitPend.md"));
        put(&d, "QuitPend.md", "q q-pending");
        fh.own_save(&v, &loc, Path::new("QuitPend.md"));
        fh.opened(&v, &loc, Path::new("Other.md"));
        assert_eq!(fh.with(&v, &loc, |h| rows(h, "QuitPend.md")).unwrap(), vec!["q"]);
        assert_eq!(fh.flush_all(), 1);
        // relaunch: a fresh process reads the journal
        fh.reset();
        assert_eq!(fh.with(&v, &loc, |h| rows(h, "QuitPend.md")).unwrap(), vec!["q q-pending", "q"]);
        assert_eq!(fh.flush_all(), 0);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn pending_typed_back_to_the_stored_bytes_writes_nothing_fr_trig_07() {
        let d = tmp("back");
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7 });
        put(&d, "E7.md", "v1");
        h.external("E7.md", T0).unwrap();
        put(&d, "E7.md", "v2 changed");
        h.external("E7.md", T0 + 1_000).unwrap();
        put(&d, "E7.md", "v1");
        h.external("E7.md", T0 + 2_000).unwrap();
        assert_eq!(h.tick(T0 + MIN), 0);
        assert_eq!(rows(&h, "E7.md"), vec!["v1"]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn restore_follows_a_rename_made_after_the_version_fr_conc_13() {
        let d = tmp("restren");
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7 });
        put(&d, "Sren.md", "# S");
        h.opened("Sren.md", T0).unwrap();
        put(&d, "Sren.md", "# S s1");
        h.own_save("Sren.md", T0 + 2_000).unwrap();
        mv(&d, &mut h, "Sren.md", "Sren2.md", T0 + 4_000);
        let base = visible_versions(&h.store, "Sren.md")[0].seq;
        let e = h.restore(base, T0 + 6_000).unwrap();
        assert_eq!(e.path, "Sren2.md");
        assert!(!d.join("vault/Sren.md").exists(), "no duplicate at the old path");
        assert_eq!(fs::read_to_string(d.join("vault/Sren2.md")).unwrap(), "# S");
        // the pre-restore text (pending, carried by the rename) has a row
        assert_eq!(rows(&h, "Sren2.md"), vec!["# S", "# S s1"]);
        assert_eq!(h.tick(T0 + 5 * MIN), 0, "the pending capture was consumed by the restore");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn restore_over_a_file_renamed_into_the_path_keeps_its_text_fr_conc_14() {
        let d = tmp("restover");
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7 });
        put(&d, "Aover.md", "# A aaa");
        put(&d, "Bqmove.md", "# B other bbbbbbbb");
        h.opened("Aover.md", T0).unwrap();
        fs::remove_file(d.join("vault/Aover.md")).unwrap();
        h.external("Aover.md", T0 + 1_000).unwrap();
        mv(&d, &mut h, "Bqmove.md", "Aover.md", T0 + 2_000);
        let base = visible_versions(&h.store, "Aover.md")[0].seq;
        let e = h.restore(base, T0 + 3_000).unwrap();
        assert_eq!(e.path, "Aover.md");
        assert_eq!(fs::read_to_string(d.join("vault/Aover.md")).unwrap(), "# A aaa");
        assert_eq!(rows(&h, "Aover.md"), vec!["# A aaa", "# B other bbbbbbbb", "# A aaa"]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn case_only_rename_lists_the_old_rows_and_restores_into_the_current_name_fr_types_17() {
        let d = tmp("caseren");
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7 });
        put(&d, "Case.md", "# Case v1");
        put(&d, "Other.md", "# other");
        h.opened("Case.md", T0).unwrap();
        mv(&d, &mut h, "Case.md", "case.md", T0 + 1_000);
        mv(&d, &mut h, "Other.md", "Other2.md", T0 + 1_100);
        put(&d, "case.md", "# case v2");
        h.external("case.md", T0 + 5_000).unwrap();
        let l = listed_versions(&h.store, "case.md");
        assert_eq!(l.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(), vec!["case.md", "Case.md"]);
        // a rename that is not case-only keeps its rows under the old name (stock A11)
        assert!(listed_versions(&h.store, "Other2.md").is_empty());
        let e = h.restore(l[1].seq, T0 + 6_000).unwrap();
        assert_eq!(e.path, "case.md");
        assert_eq!(fs::read_to_string(d.join("vault/case.md")).unwrap(), "# Case v1");
        let names: Vec<String> = fs::read_dir(d.join("vault")).unwrap().map(|x| x.unwrap().file_name().into_string().unwrap()).collect();
        assert!(!names.iter().any(|n| n == "Case.md"), "no stale Case.md: {names:?}");
        let _ = fs::remove_dir_all(&d);
    }
}
