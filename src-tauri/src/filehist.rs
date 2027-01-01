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
use std::collections::{BTreeMap, BTreeSet};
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
    /// FR-TYPES-11: last seen (len, mtime ns) of every history file the watcher
    /// does not report (".MD" / ".base" / ".canvas"); `None` = no regular file.
    extras: BTreeMap<String, Option<(u64, u128)>>,
    /// entries().len() the extras list was last derived at.
    extras_at: usize,
    /// the note the editor last opened (renames follow it)
    last_open: Option<String>,
    /// the active note was renamed to this path: an editor re-load of it is
    /// the same session, not a new open (FR-TRIG-15); cleared by any other open
    renamed_active: Option<String>,
}

impl Hist {
    pub fn new(store: Store, settings: Settings) -> Hist {
        Hist { store, settings, pending: BTreeMap::new(), extras: BTreeMap::new(), extras_at: usize::MAX, last_open: None, renamed_active: None }
    }

    /// Newest listed row of `k` (ts), if any. On every save: borrowed, no
    /// copy of the note's version list (#474 S6).
    fn newest_ts(&self, k: &str) -> Option<u64> {
        newest_visible(&self.store, k).map(|e| e.ts_ms)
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
        // an app write of an extra (a canvas save) is not an external edit for extras_tick
        if let Some(st) = self.extras.get_mut(k) {
            *st = extra_stat(self.store.vault_root(), k);
        }
        self.gate(k, now, Kind::OwnSave)
    }

    /// An agent wrote `k` directly (call AFTER the write): every agent write is
    /// a row now, not throttled like a typing user, and the row names the agent
    /// (`by` = `agent:<name>`) in the journal, the change feed and the modal.
    pub fn agent_save(&mut self, k: &str, now: u64, by: &str) -> Result<Outcome, HistoryError> {
        if let Some(st) = self.extras.get_mut(k) {
            *st = extra_stat(self.store.vault_root(), k);
        }
        if !is_note(k) {
            return Ok(Outcome::Skipped(Skip::NotRegularFile));
        }
        // a user edit still waiting was captured by the snapshot before the write
        self.pending.remove(k);
        self.store.capture_row_by(k, Reason::OwnSave, now, by)
    }

    /// The watcher saw `k` change (stock A8). A vanished file journals an
    /// internal tombstone (not a row, A9).
    pub fn external(&mut self, k: &str, now: u64) -> Result<Outcome, HistoryError> {
        if !self.store.on_disk(k) {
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

    /// FR-TYPES-11/12: the watcher reports only lowercase ".md" notes, so an
    /// external edit of a file with history under another extension ("Up.MD",
    /// "Data.base", "Board.canvas") is found here: every tick one lstat per
    /// such file, and an `external` capture (content-deduped) when its
    /// (len, mtime) moved — or on first sight. A symlink is never a regular
    /// file here, so it is never read through. Returns the captures stored.
    pub fn extras_tick(&mut self, now: u64) -> usize {
        let n_entries = self.store.entries().len();
        if n_entries != self.extras_at {
            self.extras_at = n_entries;
            let root = self.store.vault_root().to_path_buf();
            for k in visible_files(&self.store) {
                if !k.ends_with(".md") || oversized_note(&root, &k) {
                    self.extras.entry(k).or_insert(Some((u64::MAX, 0)));
                }
            }
        }
        let root = self.store.vault_root().to_path_buf();
        let keys: Vec<String> = self.extras.keys().cloned().collect();
        let mut n = 0;
        for k in keys {
            let st = extra_stat(&root, &k);
            if self.extras.get(&k) == Some(&st) {
                continue;
            }
            self.extras.insert(k.clone(), st);
            match self.external(&k, now) {
                Ok(Outcome::Stored(_)) => n += 1,
                Ok(_) => {}
                Err(e) => eprintln!("[history] extra {k:?}: {e}"),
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
        self.restore_as(seq, None, now)
    }

    /// [`Hist::restore`] with the name the modal SHOWS for the file (stock
    /// FR-TYPES-15: a note whose on-disk name is NFD is listed NFC, and a
    /// deleted one is recreated under the NFC name). `as_path` is honoured only
    /// when the version's own file is gone from disk and `as_path` is a note
    /// path in the same folder with the same extension (if `as_path` exists —
    /// an earlier NFC recreate — it is captured first and overwritten, never a
    /// second spelling laid down beside it).
    /// Otherwise the version's own path is written, as before.
    pub fn restore_as(&mut self, seq: u64, as_path: Option<&str>, now: u64) -> Result<Entry, HistoryError> {
        let to = match (as_path, self.store.entry(seq)) {
            (Some(t), Some(e)) if recreate_alias_ok(self.store.vault_root(), &e.path, t) => Some(t.to_string()),
            _ => None,
        };
        let e = self.store.restore_to(seq, to.as_deref(), now)?;
        self.pending.remove(&e.path);
        Ok(e)
    }

    /// Stock A19 "Clear history": every snapshot gone.
    pub fn clear(&mut self) -> Result<(), HistoryError> {
        self.pending.clear();
        self.store.purge_all().map(|_| ())
    }

    /// Stock A19: drop snapshots older than "History length". DEVIATION (#781):
    /// the versions with the content hashes `pinned` stay, whatever their age:
    /// open comment threads stand on them (comments::pins).
    pub fn prune(&mut self, now: u64, pinned: &BTreeSet<String>) -> Result<(), HistoryError> {
        let r = self.settings.retention();
        self.store.thin(now, &r, pinned).map(|_| ())
    }

    /// A version of `k` as it is on disk NOW, interval or not: what a comment
    /// stands on (#781). Returns the listed version with these bytes (a new one,
    /// or the newest one if nothing changed since) and the bytes, so the caller
    /// works on exactly what was stored. `None`: no such note, or one that
    /// history does not store (a link, too large).
    pub fn snapshot_now(&mut self, k: &str, now: u64) -> Result<Option<(Entry, Vec<u8>)>, HistoryError> {
        if !is_note(k) {
            return Ok(None);
        }
        // a path history has not seen yet may be the target of a move (record_external)
        let known = matches!(self.store.head(k), Some(crate::history::Head::Live { .. }));
        let why = self.pending.get(k).map_or(if known { Kind::Open } else { Kind::External }, |p| p.why);
        let mut got = self.capture(k, now, why)?;
        // stored as a rename record then, which is not a listed version
        if matches!(&got, Outcome::Stored(e) if !visible(e)) {
            got = self.capture(k, now, why)?;
        }
        let e = match got {
            Outcome::Stored(e) => e,
            Outcome::Unchanged => match newest_visible(&self.store, k) {
                Some(e) => e.clone(),
                None => return Ok(None),
            },
            Outcome::Missing | Outcome::Skipped(_) => return Ok(None),
        };
        self.pending.remove(k);
        let bytes = self.store.read_version(e.seq)?;
        Ok(Some((e, bytes)))
    }

    /// The version of note `k` with the content hash `sha`, also from before a
    /// rename. `None` if there is none, or only another note has or had these
    /// bytes: the hash comes from a comment file, which anybody may have written.
    pub fn version_by_hash(&self, k: &str, sha: &str) -> Option<(Entry, Vec<u8>)> {
        let e = self.store.record_of(k, sha)?;
        let bytes = self.store.read_version(e.seq).ok()?;
        Some((e.clone(), bytes))
    }

    /// New settings from the settings tab. The interval applies to the next
    /// capture; History length does NOT prune now (FR-STORE-26, stock: the
    /// retention runs at the load prune only, the next time the store opens).
    pub fn set_settings(&mut self, s: Settings, _now: u64) -> Result<(), HistoryError> {
        self.settings = s;
        Ok(())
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

/// FR-TYPES-S2: a ".md" note above the index cap (index::MAX_NOTE_BYTES) is
/// skipped by the vault walk, so the watcher never reports its external edits;
/// extras_tick watches it instead (a 50 MB note's append is still captured).
fn oversized_note(root: &Path, k: &str) -> bool {
    extra_stat(root, k).is_some_and(|(len, _)| len > crate::index::MAX_NOTE_BYTES)
}

/// (len, mtime ns) of a regular file (lstat: a symlink is `None`), for extras_tick.
fn extra_stat(root: &Path, k: &str) -> Option<(u64, u128)> {
    std::fs::symlink_metadata(root.join(k)).ok().filter(|m| m.file_type().is_file()).map(|m| {
        let t = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
        (m.len(), t)
    })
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
                        // not known what the comments need = drop nothing this time
                        let done = match opensidian_lib::comments::pins::open_bases(vault) {
                            Ok(pinned) => h.prune(now_ms(), &pinned),
                            Err(e) => Err(e.into()),
                        };
                        if let Err(e) = done {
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

    /// Run `f` on the history of `vault` only if it is open already: never opens,
    /// switches or prunes the store (for readers that must not disturb it, e.g.
    /// agent access recovering a note's previous version for a claim). `vault` may
    /// be the canonical spelling of the root the store was opened with.
    pub fn with_open<R>(&self, vault: &Path, f: impl FnOnce(&Hist) -> R) -> Option<R> {
        let g = self.st.lock().unwrap_or_else(|p| p.into_inner());
        match &*g {
            State::Open { vault: v, h } if v == vault || v.canonicalize().ok().as_deref() == Some(vault) => Some(f(h)),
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

    pub fn agent_save(&self, vault: &Path, locate: Locate, rel: &Path, by: &str) {
        self.hook(vault, locate, "agent-save", rel, |h, k, t| h.agent_save(k, t, by));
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
        let num = |k: &str| v.get(k).and_then(serde_json::Value::as_f64).filter(|f| f.is_finite() && *f >= 0.0);
        Settings {
            interval_minutes: num("intervalMinutes").map_or(d.interval_minutes, |n| n.min(MAX_INTERVAL_MINUTES as f64)),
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
        // from_json keeps it finite and >= 0; the cast saturates anyway
        (self.interval_minutes * 60_000.0).round() as u64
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
    let k = crate::history::nfc(path);
    let mut v: Vec<Entry> = s.versions(&k).into_iter().filter(visible).collect();
    // merge (store FR-STORE-04 x types FR-TYPES-15): FileHist keys are NFC, but a row journaled under
    // the raw (NFD) spelling — a direct Hist caller, an older journal — is the same note's history
    if k != path {
        v.extend(s.versions(path).into_iter().filter(visible));
        v.sort_by(|a, b| b.seq.cmp(&a.seq));
        v.dedup_by_key(|e| e.seq);
    }
    v
}

/// `visible_versions(s, path).first()` without building the list: the
/// journal is in seq order, so the newest visible record of the NFC key or
/// the raw spelling is the first match walking back from the end. Clones
/// nothing; for the note being typed in it stops at the last record or two.
pub fn newest_visible<'a>(s: &'a Store, path: &str) -> Option<&'a Entry> {
    let k = crate::history::nfc(path);
    s.entries().iter().rev().find(|e| (e.path == *k || e.path == path) && visible(e))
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

/// FR-TYPES-15 guard for [`Hist::restore_as`]: `alias` may stand in for
/// `orig` only to recreate a vanished file under the name the modal showed —
/// same folder, same extension (any case), a note path, and the stored
/// spelling gone from disk. An `alias` already on disk (an earlier NFC
/// recreate) must be a regular file — never a symlink or a folder; restore
/// captures it before overwriting.
pub fn recreate_alias_ok(vault: &Path, orig: &str, alias: &str) -> bool {
    if alias == orig || crate::history::validate_path(alias).is_err() || !is_note(alias) {
        return false;
    }
    fn dir(p: &str) -> &str {
        p.rsplit_once('/').map_or("", |(d, _)| d)
    }
    fn ext(p: &str) -> Option<String> {
        p.rsplit_once('.').map(|(_, x)| x.to_ascii_lowercase())
    }
    if dir(orig) != dir(alias) || ext(orig) != ext(alias) {
        return false;
    }
    let gone = |p: &str| std::fs::symlink_metadata(vault.join(p)).is_err() || spelling_gone(vault, p);
    let alias_ok = match std::fs::symlink_metadata(vault.join(alias)) {
        Err(_) => true,
        Ok(m) => m.file_type().is_file(),
    };
    gone(orig) && alias_ok
}

/// macOS (APFS) is normalization-INSENSITIVE but name-preserving: after an
/// NFC recreate the lstat of the old NFD spelling still succeeds (it reaches
/// the NFC file). The stored spelling `p` is gone when no entry of its folder
/// carries exactly its bytes. Byte-exact filesystems: an lstat hit is that
/// entry, nothing to add. The folder is listed through the vault confinement
/// layer (no symlink on the way is followed).
#[cfg(target_os = "macos")]
fn spelling_gone(vault: &Path, p: &str) -> bool {
    let (dir, name) = p.rsplit_once('/').unwrap_or(("", p));
    match crate::vaultfs::Vault::open(vault).and_then(|v| v.entry_names(Path::new(dir))) {
        Ok(names) => !names.iter().any(|n| n.as_os_str() == std::ffi::OsStr::new(name)),
        Err(_) => false,
    }
}

#[cfg(not(target_os = "macos"))]
fn spelling_gone(_vault: &Path, _p: &str) -> bool {
    false
}

/// FR-TYPES-01: a row's size is the length of the snapshot's DECODED text in
/// UTF-16 code units (what a JS string length reports), not its byte count.
/// Invalid UTF-8 decodes lossily (one U+FFFD per bad sequence, as the WHATWG
/// decoder does); a leading BOM is not text.
pub fn text_units(b: &[u8]) -> u64 {
    let b = b.strip_prefix(&[0xef, 0xbb, 0xbf][..]).unwrap_or(b);
    if b.is_ascii() {
        return b.len() as u64;
    }
    String::from_utf8_lossy(b).encode_utf16().count() as u64
}

/// A listed version with its size in text units (the modal's "size" column).
#[derive(Debug, Clone, serde::Serialize)]
pub struct Row {
    #[serde(flatten)]
    pub e: Entry,
    /// UTF-16 code units of the decoded text (FR-TYPES-01)
    pub len: u64,
}

/// Visible versions of `path` as [`Row`]s. The unit count of a blob never
/// changes, so it is computed once per sha (a 50 MB note is decoded once, not
/// on every listing).
pub fn version_rows(s: &Store, path: &str) -> Vec<Row> {
    static LEN: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());
    listed_versions(s, path)
        .into_iter()
        .map(|e| {
            let sha = e.sha.clone().unwrap_or_default();
            let hit = LEN.lock().unwrap_or_else(|p| p.into_inner()).get(&sha).copied();
            let len = hit.unwrap_or_else(|| match s.read_version(e.seq) {
                Ok(b) => {
                    let n = text_units(&b);
                    LEN.lock().unwrap_or_else(|p| p.into_inner()).insert(sha, n);
                    n
                }
                Err(_) => e.size,
            });
            Row { e, len }
        })
        .collect()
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

    /// The core plugin switch of `vault` was written: re-read it NOW. Switched
    /// ON, the store opens at once and runs its load prune (FR-STORE-27,
    /// stock: aged versions go within ~60 s of enabling, no file event
    /// needed); OFF, the vault's history is off for the session.
    pub fn plugin_switched(&self, vault: &Path, locate: Locate) {
        self.reset();
        let _ = self.with(vault, locate, |_| ());
    }

    /// The vault is loaded (the watcher calls this every tick): open its store
    /// now if it is not open yet, which runs the load prune once (FR-STORE-20/22/23/24,
    /// stock: aged versions go ~61 s after load with no note opened; a fresh vault
    /// boots into an empty tab, FR-TRIG-01, so no file hook would open it). Idempotent:
    /// an already open (or OFF) vault is left as is, nothing is pruned twice.
    pub fn ensure_open(&self, vault: &Path, locate: Locate) {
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

    /// [`FileHist::flush`] under the name the quit roads use (FR-TRIG-21).
    pub fn flush_all(&self) -> usize {
        self.flush()
    }

    /// Flush deferred captures of an ALREADY open store (never opens one:
    /// the watcher calls this every tick). Returns how many were stored.
    pub fn tick(&self, vault: &Path) -> usize {
        let mut g = self.st.lock().unwrap_or_else(|p| p.into_inner());
        match &mut *g {
            State::Open { vault: v, h } if v == vault => { let t = now_ms(); h.tick(t) + h.extras_tick(t) }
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
    // a final newline ends the last line, it does not open an empty one
    // (FR-TYPES-10: one changed line of "x…\n" diffs as exactly "-" and "+")
    fn lines(t: &str) -> Vec<&str> {
        let t = t.strip_suffix('\n').unwrap_or(t);
        if t.is_empty() { vec![] } else { t.split('\n').collect() }
    }
    let (a, b) = (lines(old), lines(new));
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

/// Snapshot `seq` against `now`, the text of the note today (#781). Line ends do not
/// count as a difference.
pub fn diff_to(s: &Store, seq: u64, now: &str) -> Result<Vec<DiffLine>, HistoryError> {
    use opensidian_lib::comments::units::lf;
    let old = s.read_version(seq)?;
    Ok(line_diff(&lf(&String::from_utf8_lossy(&old)), &lf(now)))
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
        assert_eq!(Settings::default(), Settings { interval_minutes: 5.0, keep_days: 7.0 });
        let s = Settings::from_json(&serde_json::json!({"intervalMinutes": 1, "keepDays": 30}));
        assert_eq!(s, Settings { interval_minutes: 1.0, keep_days: 30.0 });
        // hand-edited junk never switches history off
        let s = Settings::from_json(&serde_json::json!({"intervalMinutes": "x", "keepDays": 0}));
        assert_eq!(s, Settings::default());
        assert_eq!(Settings::from_json(&serde_json::json!({})), Settings::default());
        assert_eq!(Settings::from_json(&serde_json::json!({"keepDays": 1e12})).keep_days, MAX_KEEP_DAYS as f64);
        assert_eq!(Settings { interval_minutes: 2.0, keep_days: 1.0 }.interval_ms(), 2 * MIN);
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
        assert_eq!(Settings::load(&v), Settings { interval_minutes: 1.0, keep_days: 7.0 });
        // a key stock may add round-trips; bad values / foreign keys are refused, file untouched
        fs::write(v.join(".obsidian/file-recovery.json"), "{\"intervalMinutes\": 3, \"keepDays\": 9, \"stockOnly\": true}").unwrap();
        crate::settings::vcfg_in(&v, &req(serde_json::json!({"keepDays": 2}))).unwrap();
        assert_eq!(Settings::load(&v), Settings { interval_minutes: 3.0, keep_days: 2.0 });
        let before = fs::read_to_string(v.join(".obsidian/file-recovery.json")).unwrap();
        assert!(before.contains("stockOnly"));
        // (keepDays 0 = the blank History length and fractions are stock values now: FR-STORE-08 / FR-ENTRY-13, see
        // settings::tests::file_recovery_values_follow_the_settings_field)
        for bad in [serde_json::json!({"keepDays": -1}), serde_json::json!({"intervalMinutes": -1}), serde_json::json!({"intervalMinutes": "5"}),
                    serde_json::json!({"keepDays": "7"}), serde_json::json!({"intervalMinutes": 1e9}), serde_json::json!({"other": 1})] {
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
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7.0 });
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
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7.0 });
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
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7.0 });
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
        let mut h = hist(&d, Settings { interval_minutes: 5.0, keep_days: 7.0 });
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
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7.0 });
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
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7.0 });
        put(&d, "A.md", "old");
        h.opened("A.md", T0).unwrap();
        put(&d, "A.md", "newer");
        h.own_save("A.md", T0 + 3 * DAY_MS).unwrap();
        put(&d, "A.md", "newest");
        h.own_save("A.md", T0 + 9 * DAY_MS).unwrap();
        h.prune(T0 + 9 * DAY_MS, &BTreeSet::new()).unwrap();
        assert_eq!(rows(&h, "A.md"), vec!["newest", "newer"], "8-day-old snapshot not dropped at keepDays 7");
        // a shorter history length deletes nothing in the session it is set in
        // (FR-STORE-26, stock prunes at load only) ...
        h.set_settings(Settings { interval_minutes: 1.0, keep_days: 1.0 }, T0 + 9 * DAY_MS).unwrap();
        assert_eq!(rows(&h, "A.md"), vec!["newest", "newer"], "set_settings pruned in-session");
        assert_eq!(h.settings.keep_days, 1.0);
        // ... and applies at the next load prune
        h.prune(T0 + 9 * DAY_MS, &BTreeSet::new()).unwrap();
        assert_eq!(rows(&h, "A.md"), vec!["newest"]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn keep_days_fraction_is_honoured_and_junk_means_seven_days() {
        let k = |j: serde_json::Value| Settings::from_json(&serde_json::json!({ "keepDays": j })).keep_days;
        assert_eq!(k(serde_json::json!(1.5)), 1.5);
        assert_eq!(Settings { interval_minutes: 0.0, keep_days: 1.5 }.retention().note_max_age_ms, Some(36 * HOUR_MS));
        for junk in [serde_json::json!(0), serde_json::json!(0.5), serde_json::json!(-1), serde_json::json!("abc"), serde_json::json!(null)] {
            assert_eq!(k(junk.clone()), 7.0, "keepDays {junk}");
        }
        assert_eq!(Settings::from_json(&serde_json::json!({"intervalMinutes": 0})).keep_days, 7.0);
        // FR-STORE-23 on a store: keepDays 1.5 keeps a 30 h version, drops a 40 h one
        let d = tmp("k15");
        let mut h = hist(&d, Settings { interval_minutes: 0.0, keep_days: 1.5 });
        let now = T0 + 10 * DAY_MS;
        for (k, age) in [("A.md", 30), ("B.md", 40)] {
            put(&d, k, "old");
            h.opened(k, now - age * HOUR_MS).unwrap();
            put(&d, k, "new");
            h.own_save(k, now - HOUR_MS).unwrap();
        }
        h.prune(now, &BTreeSet::new()).unwrap();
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

    /// FR-STORE-20 x FR-TRIG-01: a launch that opens no note (empty tab) still runs
    /// the load prune — the watcher's ensure_open opens the store with the vault.
    #[test]
    fn ensure_open_runs_the_load_prune_without_a_file_event() {
        let d = tmp("ensopen");
        let (v, data) = (d.join("vault"), d.join("data"));
        put(&d, "A.md", "old");
        {
            let mut h = Hist::new(Store::open(&data, "e1", &v, Config::default()).unwrap(), Settings::default());
            h.opened("A.md", now_ms() - 30 * DAY_MS).unwrap();
            put(&d, "A.md", "new");
            h.own_save("A.md", now_ms() - DAY_MS).unwrap();
            assert_eq!(rows(&h, "A.md").len(), 2);
        }
        let loc = |_: &Path| Some((data.clone(), "e1".to_string()));
        let n = || {
            let log = fs::read_to_string(data.join("history/e1/index.log")).unwrap();
            log.lines().filter(|l| l.contains("\tA.md")).count()
        };
        let fh = FileHist::new();
        assert_eq!(fh.tick(&v), 0, "tick never opens a store");
        assert_eq!(n(), 2, "pruned before the store was opened");
        fh.ensure_open(&v, &loc);
        assert_eq!(n(), 1, "30 d version not pruned at load");
        fh.ensure_open(&v, &loc); // idempotent
        assert!(fh.with(&v, &loc, |h| rows(h, "A.md").len()) == Some(1));
        // OFF vault: ensure_open opens nothing
        let off = |_: &Path| None;
        let fh2 = FileHist::new();
        fh2.ensure_open(&v, &off);
        assert!(fh2.with(&v, &off, |_| ()).is_none());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn quit_flush_stores_every_deferred_capture() {
        let d = tmp("flush");
        let mut h = hist(&d, Settings { interval_minutes: 5.0, keep_days: 7.0 });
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
        assert_eq!(fh.with(&v, &loc, |h| h.settings).unwrap(), Settings { interval_minutes: 1.0, keep_days: 3.0 });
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
    fn comments_history_diff_to_the_note_now() {
        let d = tmp("cm-diffnow");
        let mut h = hist(&d, Settings::default());
        put(&d, "N.md", "a\r\nb\r\n");
        let (e, _) = h.snapshot_now("N.md", T0).unwrap().unwrap();
        assert_eq!(ops(&diff_to(&h.store, e.seq, "a\nc\n").unwrap()), ["eq a", "del b", "ins c"]);
        assert_eq!(ops(&diff_to(&h.store, e.seq, "a\nb\n").unwrap()), ["eq a", "eq b"], "only the line ends differ");
        assert!(diff_to(&h.store, 9999, "a").is_err());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn diff_prev_is_against_the_next_older_snapshot_and_oldest_against_empty() {
        let d = tmp("diffprev");
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7.0 });
        put(&d, "N.md", "a");
        h.opened("N.md", T0).unwrap();
        put(&d, "N.md", "a\nb");
        h.own_save("N.md", T0 + MIN).unwrap();
        let v = visible_versions(&h.store, "N.md");
        assert_eq!(v.len(), 2);
        assert_eq!(ops(&diff_prev(&h.store, v[0].seq).unwrap()), ["eq a", "ins b"]);
        assert_eq!(ops(&diff_prev(&h.store, v[1].seq).unwrap()), ["ins a"]);
        assert!(diff_prev(&h.store, 9999).is_err());
        // against the note of today (#781); another kind of line end is no difference
        assert_eq!(ops(&diff_to(&h.store, v[1].seq, "a\r\nc").unwrap()), ["eq a", "ins c"]);
        assert!(diff_to(&h.store, 9999, "").is_err());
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
        assert_eq!(h.with(&v, &loc, |x| x.settings), Some(Settings { interval_minutes: 9.0, keep_days: 3.0 }));
        h.reset();
        // reopened lazily from disk, same settings
        assert_eq!(h.with(&v, &loc, |x| visible_files(&x.store)), Some(vec!["N.md".to_string()]));
        let _ = fs::remove_dir_all(&d);
    }

    // ---- area "types" (milestone 098, gates 998-filerectypes / -slow) ----

    #[test]
    fn fr_types_01_size_is_utf16_units_of_the_decoded_text() {
        // stock: 10-byte "ä€😀\n" -> 5 units; 19 / 29 byte Uni.md -> 14 / 23
        assert_eq!(text_units("ä€😀\n".as_bytes()), 5);
        assert_eq!(text_units(b"# h\xc3\xa9llo \xf0\x9f\x98\x80 \xd7\xa2\xd7\x91\n"), 14);
        assert_eq!(text_units(b"# h\xc3\xa9llo \xf0\x9f\x98\x80 \xd7\xa2\xd7\x91\nzweite \xc3\xbc\n"), 23);
        assert_eq!(text_units(b""), 0);
        // invalid UTF-8: one replacement char per bad byte (latin-1 "# caf\xe9\nna\xefve\n" = 13 units)
        assert_eq!(text_units(b"# caf\xe9\nna\xefve\n"), 13);
        // NUL and CR are text
        assert_eq!(text_units(b"# C\r\n\r\nline\r\n"), 13);
        assert_eq!(text_units(b"# nul\na\0b\n"), 10);
        // the BOM is not text
        assert_eq!(text_units(b"\xef\xbb\xbf# BOM\n"), 6);
    }

    #[test]
    fn fr_types_01_rows_carry_units_cached_per_blob() {
        let d = tmp("units");
        let mut h = hist(&d, Settings { interval_minutes: 0.0, keep_days: 7.0 });
        fs::write(d.join("vault/Usz.md"), "ä€😀\n").unwrap();
        h.opened("Usz.md", T0).unwrap();
        let r = version_rows(&h.store, "Usz.md");
        assert_eq!((r.len(), r[0].len, r[0].e.size), (1, 5, 10));
        // serialized flat: the modal reads v.seq / v.ts_ms / v.size / v.len from one object
        let j = serde_json::to_value(&r[0]).unwrap();
        assert_eq!((j["len"].as_u64(), j["size"].as_u64(), j["path"].as_str()), (Some(5), Some(10), Some("Usz.md")));
        // a second listing hits the per-sha cache and agrees
        assert_eq!(version_rows(&h.store, "Usz.md")[0].len, 5);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn fr_types_10_a_final_newline_opens_no_empty_line() {
        let a = format!("{}MID{}\n", "x".repeat(100_000), "x".repeat(99_997));
        let b = format!("{}NEW{}\n", "x".repeat(100_000), "x".repeat(99_997));
        let kinds: Vec<&str> = line_diff(&a, &b).iter().map(|l| l.op).collect();
        assert_eq!(kinds, ["del", "ins"]);
        assert_eq!(ops(&line_diff("a\nb\n", "a\nB\n")), ["eq a", "del b", "ins B"]);
        assert_eq!(ops(&line_diff("", "x\n")), ["ins x"]);
        assert_eq!(ops(&line_diff("x\n\n", "x\n")), ["eq x", "del "]);
    }

    #[test]
    fn fr_types_11_only_md_any_case_canvas_and_base_get_rows() {
        let d = tmp("types11");
        let mut h = hist(&d, Settings { interval_minutes: 0.0, keep_days: 7.0 });
        for (f, s) in [("Up.MD", "# up\n"), ("Data.base", "views:\n"), ("Board.canvas", "{}"), ("notes.txt", "t"), ("pic.png", "p"), ("x.json", "{}"), ("noext", "n")] {
            put(&d, f, s);
            h.opened(f, T0).unwrap();
            h.external(f, T0 + 1).unwrap();
        }
        assert_eq!(visible_files(&h.store), ["Board.canvas", "Data.base", "Up.MD"]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn fr_types_11_extras_tick_catches_external_edits_the_watcher_does_not_report() {
        let d = tmp("extras");
        let mut h = hist(&d, Settings { interval_minutes: 0.0, keep_days: 7.0 });
        put(&d, "Up.MD", "# upper ext\n");
        put(&d, "notes.txt", "plain\n");
        put(&d, "N.md", "# n\n");
        h.opened("Up.MD", T0).unwrap();
        h.opened("N.md", T0).unwrap();
        // first sight: content-deduped, no new row
        assert_eq!(h.extras_tick(T0 + 1), 0);
        assert_eq!(rows(&h, "Up.MD"), ["# upper ext\n"]);
        put(&d, "Up.MD", "# upper ext v2\n");
        put(&d, "notes.txt", "plain v2\n");
        put(&d, "N.md", "# n v2\n");
        assert_eq!(h.extras_tick(T0 + 2), 1);
        assert_eq!(rows(&h, "Up.MD"), ["# upper ext v2\n", "# upper ext\n"]);
        // lowercase .md stays the watcher's job, a .txt never gets history
        assert_eq!(rows(&h, "N.md"), ["# n\n"]);
        assert!(rows(&h, "notes.txt").is_empty());
        // idle tick: nothing read, nothing stored
        assert_eq!(h.extras_tick(T0 + 3), 0);
        // an app save of an extra is not seen again as an external edit
        put(&d, "Up.MD", "# own\n");
        h.own_save("Up.MD", T0 + 4).unwrap();
        assert_eq!(h.extras_tick(T0 + 5), 0);
        assert_eq!(rows(&h, "Up.MD").len(), 3);
        // a deleted extra journals its tombstone (no row), rows stay listed
        fs::remove_file(d.join("vault/Up.MD")).unwrap();
        h.extras_tick(T0 + 6);
        assert_eq!(rows(&h, "Up.MD").len(), 3);
        #[cfg(unix)]
        {
            // a symlink in its place is never read through
            let out = d.join("outside.md");
            fs::write(&out, "secret\n").unwrap();
            std::os::unix::fs::symlink(&out, d.join("vault/Up.MD")).unwrap();
            assert_eq!(h.extras_tick(T0 + 7), 0);
            assert_eq!(rows(&h, "Up.MD").len(), 3);
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn fr_types_s2_extras_tick_catches_external_edits_of_a_note_above_the_index_cap() {
        use std::io::Write as _;
        let d = tmp("oversized");
        let mut h = hist(&d, Settings { interval_minutes: 0.0, keep_days: 7.0 });
        put(&d, "Big.md", "");
        put(&d, "N.md", "# n\n");
        let big = d.join("vault/Big.md");
        fs::OpenOptions::new().write(true).open(&big).unwrap().set_len(crate::index::MAX_NOTE_BYTES + 1).unwrap();
        h.opened("Big.md", T0).unwrap();
        h.opened("N.md", T0).unwrap();
        assert_eq!(h.extras_tick(T0 + 1), 0); // first sight: deduped
        fs::OpenOptions::new().append(true).open(&big).unwrap().write_all(b"tail append\n").unwrap();
        put(&d, "N.md", "# n v2\n");
        // the watcher skips Big.md (index cap): extras_tick captures its append in full
        assert_eq!(h.extras_tick(T0 + 2), 1);
        let v = visible_versions(&h.store, "Big.md");
        assert_eq!(v.len(), 2);
        assert_eq!(h.store.read_version(v[0].seq).unwrap().len() as u64, crate::index::MAX_NOTE_BYTES + 1 + 12);
        // a note under the cap stays the watcher's job
        assert_eq!(visible_versions(&h.store, "N.md").len(), 1);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn fr_types_15_a_deleted_nfd_note_is_recreated_under_the_nfc_name() {
        let d = tmp("nfc");
        let mut h = hist(&d, Settings { interval_minutes: 0.0, keep_days: 7.0 });
        let (nfd, nfc) = ("Cafe\u{301}.md", "Caf\u{e9}.md");
        put(&d, nfd, "# nfd\n");
        h.opened(nfd, T0).unwrap();
        let seq = visible_versions(&h.store, nfd)[0].seq;
        // the NFD file still there: the alias is ignored, the version's own file is written
        let v = d.join("vault");
        // macOS APFS is normalization-insensitive: NFC and NFD name ONE file, so
        // `exists()` of the other spelling is true there; the stored listing
        // (raw bytes) is what proves "one spelling on disk" on every filesystem
        let insensitive = crate::history::normalization_insensitive(&v);
        let only = |name: &str| assert_eq!(crate::history::stored_names(&v), [std::ffi::OsString::from(name)]);
        let e = h.restore_as(seq, Some(nfc), T0 + 1).unwrap();
        assert_eq!(e.path, nfd);
        only(nfd);
        if !insensitive {
            assert!(!d.join("vault").join(nfc).exists());
        }
        // deleted: recreated under the NFC name, no NFD file comes back
        fs::remove_file(d.join("vault").join(nfd)).unwrap();
        h.external(nfd, T0 + 2).unwrap();
        let e = h.restore_as(seq, Some(nfc), T0 + 3).unwrap();
        assert_eq!(e.path, nfc);
        assert_eq!(fs::read_to_string(d.join("vault").join(nfc)).unwrap(), "# nfd\n");
        only(nfc);
        if !insensitive {
            assert!(!d.join("vault").join(nfd).exists());
        }
        // again, NFC now on disk (regular file): overwritten in place after a capture, still one spelling
        // (on APFS the NFD lstat reaches the NFC file: the version's own spelling still counts as gone)
        fs::write(d.join("vault").join(nfc), "edited").unwrap();
        let e = h.restore_as(seq, Some(nfc), T0 + 4).unwrap();
        assert_eq!(e.path, nfc);
        assert!(rows(&h, nfc).contains(&"edited".to_string()), "the overwritten text was captured first");
        assert_eq!(fs::read_to_string(d.join("vault").join(nfc)).unwrap(), "# nfd\n");
        only(nfc);
        if !insensitive {
            assert!(!d.join("vault").join(nfd).exists());
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn fr_types_15_alias_guard_refuses_anything_but_a_same_folder_recreate() {
        let d = tmp("alias");
        let v = d.join("vault");
        fs::create_dir_all(v.join("sub")).unwrap();
        let ok = |o: &str, a: &str| recreate_alias_ok(&v, o, a);
        assert!(ok("Cafe\u{301}.md", "Caf\u{e9}.md"));
        assert!(!ok("A.md", "A.md"), "same path is not an alias");
        assert!(!ok("A.md", "sub/A.md"), "other folder");
        assert!(!ok("A.md", "A.txt"), "other extension / not a note");
        assert!(!ok("A.md", "../A.md"), "invalid path");
        assert!(!ok("A.md", ".hidden/A.md"), "different folder");
        fs::write(v.join("A.md"), "x").unwrap();
        assert!(!ok("A.md", "B.md"), "original still on disk");
        fs::create_dir_all(v.join("D.md")).unwrap();
        assert!(!ok("C.md", "D.md"), "alias is a folder");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(d.join("outside.md"), v.join("L.md")).unwrap();
            assert!(!ok("C.md", "L.md"), "alias is a symlink");
        }
        let _ = fs::remove_dir_all(&d);
    }

    /// The modal (ui/filerec.js) side of the area, checked at source level as
    /// the other UI wiring tests do (no JS engine in cargo test).
    #[test]
    fn filerec_js_wires_the_types_area() {
        let js = include_str!("../../ui/filerec.js");
        let f = js.find("function fmtSize(").expect("fmtSize");
        let body = &js[f..f + js[f..].find("\n  }\n").expect("end")];
        // FR-TYPES-02 / S1: B below 1024, binary units, exactly 2 decimals, no trailing-zero trimming
        for want in ["n < 1024", "n + \" B\"", "/ 1024", "toFixed(2)", "\"KB\", \"MB\""] {
            assert!(body.contains(want), "fmtSize lacks {want}");
        }
        assert!(!body.contains("replace("), "fmtSize must not trim \".00\"");
        // FR-TYPES-01: the row shows the backend's text-unit length
        assert!(js.contains("fmtSize(rowLen(v))"));
        // FR-TYPES-15: NFC names in the picker, raw spellings kept for the backend, NFC offered on restore
        assert!(js.contains("normalize(\"NFC\")") && js.contains("mo.raw") && js.contains("asPath: as"));
        // FR-TYPES-S2: a big snapshot is previewed cut, never pulled whole into the webview
        assert!(js.contains("max: PREVIEW_MAX"));
        // FR-TYPES-12: the canvas view takes its baseline before loading the board
        let cv = include_str!("../../ui/plugins/canvas.js");
        let o = cv.find("await FR.opened(p)").expect("canvas baseline");
        assert!(o < cv.find("await this.loadPath(p, true)").expect("loadPath"));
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
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7.0 });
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
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7.0 });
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
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7.0 });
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
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7.0 });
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
        let mut h = hist(&d, Settings { interval_minutes: 2.0, keep_days: 7.0 });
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
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7.0 });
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
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7.0 });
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
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7.0 });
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
        let mut h = hist(&d, Settings { interval_minutes: 1.0, keep_days: 7.0 });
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

    /// #474 S6: entries cloned out of the store by ONE save of a note with
    /// `n` listed versions — a due save (captures) and a save inside the
    /// interval (deferred).
    fn clones_per_save(n: usize) -> (u64, u64) {
        let d = tmp(&format!("s6-{n}"));
        let mut h = hist(&d, Settings { interval_minutes: 0.0, keep_days: 7.0 });
        for i in 0..n {
            put(&d, "N.md", &format!("# v{i}"));
            h.own_save("N.md", T0 + i as u64).unwrap();
        }
        assert_eq!(visible_versions(&h.store, "N.md").len(), n);
        let count = |h: &mut Hist, s: &str, t: u64| {
            put(&d, "N.md", s);
            crate::history::ENTRY_CLONES.with(|c| c.set(0));
            h.own_save("N.md", t).unwrap();
            crate::history::ENTRY_CLONES.with(|c| c.get())
        };
        let due = count(&mut h, "# due", T0 + n as u64);
        h.set_settings(Settings { interval_minutes: 5.0, keep_days: 7.0 }, T0).unwrap();
        let deferred = count(&mut h, "# deferred", T0 + n as u64 + 1);
        assert_eq!(h.pending_paths(), vec!["N.md".to_string()]);
        let _ = fs::remove_dir_all(&d);
        (due, deferred)
    }

    #[test]
    fn a_save_clones_o1_journal_entries_not_every_version_474_s6() {
        let small = clones_per_save(10);
        let big = clones_per_save(500);
        eprintln!("S6 entries cloned per save: E=10 -> (due, deferred) = {small:?}; E=500 -> {big:?}");
        assert!(big.0 <= 1 && big.1 <= 1, "a save with E=500 versions cloned {big:?} entries (O(E)); want O(1)");
        assert_eq!(small, big, "entries cloned per save must not grow with the history length");
    }

    /// #474 S6 fixed path: the interval anchor the save path reads without
    /// copying (newest_visible) is exactly the newest listed row, through
    /// interleaved notes, NFD/NFC spellings, rename away and back, a delete
    /// tombstone, a restore, the load prune and Clear history.
    #[test]
    fn newest_visible_is_the_first_listed_row_through_every_journal_shape_474_s6() {
        let d = tmp("s6eq");
        let mut h = hist(&d, Settings { interval_minutes: 0.0, keep_days: 7.0 });
        let (nfd, nfc) = ("Cafe\u{301}.md", "Caf\u{e9}.md");
        let paths = ["A.md", "B.md", "C.md", nfd, nfc, "Missing.md", "x.png"];
        let check = |h: &Hist, step: &str| {
            for p in paths {
                let want = visible_versions(&h.store, p).first().map(|e| (e.seq, e.ts_ms));
                let got = newest_visible(&h.store, p).map(|e| (e.seq, e.ts_ms));
                assert_eq!(got, want, "{step}: {p:?}");
            }
        };
        check(&h, "empty");
        for i in 0..4u64 {
            put(&d, "A.md", &format!("# a{i}"));
            h.own_save("A.md", T0 + 10 * i).unwrap();
            put(&d, "B.md", &format!("# b{i}"));
            h.own_save("B.md", T0 + 10 * i + 1).unwrap();
            check(&h, "interleaved");
        }
        put(&d, nfd, "# nfd");
        h.opened(nfd, T0 + 100).unwrap();
        check(&h, "nfd row");
        put(&d, nfc, "# nfc");
        h.own_save(nfc, T0 + 101).unwrap();
        check(&h, "nfc row after nfd row");
        mv(&d, &mut h, "A.md", "C.md", T0 + 200);
        check(&h, "renamed away");
        put(&d, "C.md", "# c edit");
        h.own_save("C.md", T0 + 201).unwrap();
        mv(&d, &mut h, "C.md", "A.md", T0 + 202);
        check(&h, "renamed back");
        h.pre_delete("B.md", T0 + 300).unwrap();
        fs::remove_file(d.join("vault/B.md")).unwrap();
        check(&h, "deleted");
        let old = visible_versions(&h.store, "B.md").last().unwrap().seq;
        h.restore(old, T0 + 400).unwrap();
        check(&h, "restored");
        // the next save after a restore is anchored on the restore row
        assert_eq!(h.newest_ts("B.md"), Some(T0 + 400));
        h.settings = Settings { interval_minutes: 5.0, keep_days: 7.0 };
        h.prune(T0 + 7 * DAY_MS + 50, &BTreeSet::new()).unwrap();
        check(&h, "pruned");
        h.clear().unwrap();
        check(&h, "cleared");
        assert_eq!(h.newest_ts("A.md"), None);
        let _ = fs::remove_dir_all(&d);
    }

    // ---- comments (#781) ----

    use opensidian_lib::comments::{author::Author, file, folder::Folder, pins, store};

    /// A comment on `note` that stands on the version `sha`; returns its id.
    fn comment(d: &Path, note: &str, reply_to: Option<&str>, sha: &str) -> String {
        let c = file::CommentFile::new(&file::NewComment {
            note,
            reply_to,
            author: &Author::user(),
            created: "2026-12-30T09:02:00",
            base: &pins::base_of(sha),
            scope: None,
            quote: "",
            text: "x",
        })
        .unwrap();
        comments(d).create(&c, &|_| false).unwrap()
    }

    fn comments(d: &Path) -> store::Store {
        store::Store::new(&d.join("vault"), Folder::default())
    }

    /// "The app starts again": a new store object, opened by the real path.
    fn restart(d: &Path) -> FileHist {
        let fh = FileHist::new();
        let data = d.join("data");
        fh.ensure_open(&d.join("vault"), &|_: &Path| Some((data.clone(), "v".to_string())));
        fh
    }

    /// The rows of `k` in the history `restart` opened.
    fn rows_of(d: &Path, fh: &FileHist, k: &str) -> Vec<String> {
        fh.with_open(&d.join("vault"), |h| rows(h, k)).unwrap()
    }

    fn sha(e: &Entry) -> String {
        e.sha.clone().unwrap()
    }

    #[test]
    fn comments_history_snapshot_now_ignores_the_interval() {
        let d = tmp("cm-snap");
        let mut h = hist(&d, Settings::default());
        put(&d, "A.md", "one");
        h.opened("A.md", T0).unwrap();
        // nothing new on disk: the row there is, no second one
        let (e, b) = h.snapshot_now("A.md", T0 + 1).unwrap().unwrap();
        assert_eq!((e.ts_ms, b.as_slice()), (T0, &b"one"[..]));
        assert_eq!(rows(&h, "A.md"), ["one"]);
        // an edit inside the interval waits for a normal save, not for a comment
        put(&d, "A.md", "two");
        h.own_save("A.md", T0 + 2).unwrap();
        assert_eq!((rows(&h, "A.md"), h.pending_paths().len()), (vec!["one".to_string()], 1));
        let (e, b) = h.snapshot_now("A.md", T0 + 3).unwrap().unwrap();
        assert_eq!((e.ts_ms, b.as_slice()), (T0 + 3, &b"two"[..]));
        assert_eq!(rows(&h, "A.md"), ["two", "one"]);
        assert!(h.pending_paths().is_empty(), "what is stored is not pending any more");
        assert_eq!(h.version_by_hash("A.md", &sha(&e)).unwrap().1, b"two");
        // no note, not a note
        assert!(h.snapshot_now("gone.md", T0 + 4).unwrap().is_none());
        put(&d, "x.png", "p");
        assert!(h.snapshot_now("x.png", T0 + 4).unwrap().is_none());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn comments_history_snapshot_of_a_note_moved_by_another_program_is_listed() {
        let d = tmp("cm-snapmv");
        let mut h = hist(&d, Settings::default());
        put(&d, "A.md", "one");
        h.opened("A.md", T0).unwrap();
        fs::rename(d.join("vault/A.md"), d.join("vault/B.md")).unwrap();
        h.external("A.md", T0 + 1).unwrap();
        // B.md is seen for the first time here: folded into a rename record
        let (e, _) = h.snapshot_now("B.md", T0 + 2).unwrap().unwrap();
        assert!(visible(&e), "{e:?}");
        assert_eq!(rows(&h, "B.md"), ["one"]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn comments_history_lookup_by_hash_follows_renames_but_not_other_notes() {
        let d = tmp("cm-hash");
        let mut h = hist(&d, Settings { interval_minutes: 0.0, keep_days: 7.0 });
        put(&d, "A.md", "one");
        let (e, _) = h.snapshot_now("A.md", T0).unwrap().unwrap();
        put(&d, "A.md", "two");
        h.own_save("A.md", T0 + 1).unwrap();
        mv(&d, &mut h, "A.md", "B.md", T0 + 2);
        mv(&d, &mut h, "B.md", "C.md", T0 + 3);
        assert_eq!(h.version_by_hash("C.md", &sha(&e)).unwrap().1, b"one");
        // another note under the old name never had these bytes
        put(&d, "A.md", "other");
        let (o, _) = h.snapshot_now("A.md", T0 + 4).unwrap().unwrap();
        assert!(h.version_by_hash("A.md", &sha(&e)).is_none(), "a version of another note was handed out");
        assert!(h.version_by_hash("C.md", &sha(&o)).is_none(), "a version of another note was handed out");
        for bad in ["", "../../etc/passwd", &"0".repeat(64)] {
            assert!(h.version_by_hash("C.md", bad).is_none(), "{bad}");
        }
        let _ = fs::remove_dir_all(&d);
    }

    /// Criterion 4: base version of an open thread past "History length",
    /// released after resolve; only that version, not the whole history.
    #[test]
    fn comments_history_open_thread_keeps_its_version_until_resolved() {
        let d = tmp("cm-keep");
        let now = now_ms();
        let (mut top, mut reply) = (String::new(), String::new());
        {
            let mut h = hist(&d, Settings { interval_minutes: 0.0, keep_days: 7.0 });
            for (i, s) in ["v1", "v2", "v3", "v4"].iter().enumerate() {
                put(&d, "A.md", s);
                let (e, _) = h.snapshot_now("A.md", now - (30 - i as u64) * DAY_MS).unwrap().unwrap();
                match *s {
                    "v1" => top = sha(&e),
                    "v3" => reply = sha(&e),
                    _ => {}
                }
            }
            put(&d, "A.md", "now");
            h.own_save("A.md", now - DAY_MS).unwrap();
        }
        let id = comment(&d, "A.md", None, &top);
        comment(&d, "A.md", Some(&id), &reply);
        assert_eq!(rows_of(&d, &restart(&d), "A.md"), ["now", "v3", "v1"]);
        assert_eq!(rows_of(&d, &restart(&d), "A.md"), ["now", "v3", "v1"], "a second start");
        let fh = restart(&d);
        let got = fh.with_open(&d.join("vault"), |h| h.version_by_hash("A.md", &top).map(|v| v.1)).unwrap();
        assert_eq!(got.as_deref(), Some(&b"v1"[..]));

        comments(&d).change(&id, |c| Ok(c.set_resolved(true)?)).unwrap();
        let fh = restart(&d);
        assert_eq!(rows_of(&d, &fh, "A.md"), ["now"], "not released after resolve");
        assert!(fh.with_open(&d.join("vault"), |h| h.version_by_hash("A.md", &top).is_none()).unwrap());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn comments_history_deleting_the_thread_releases_its_version() {
        let d = tmp("cm-del");
        let now = now_ms();
        let base = {
            let mut h = hist(&d, Settings { interval_minutes: 0.0, keep_days: 7.0 });
            put(&d, "A.md", "old");
            let (e, _) = h.snapshot_now("A.md", now - 30 * DAY_MS).unwrap().unwrap();
            put(&d, "A.md", "now");
            h.own_save("A.md", now - DAY_MS).unwrap();
            sha(&e)
        };
        let id = comment(&d, "A.md", None, &base);
        assert_eq!(rows_of(&d, &restart(&d), "A.md"), ["now", "old"]);
        comments(&d).remove(&id).unwrap();
        assert_eq!(rows_of(&d, &restart(&d), "A.md"), ["now"]);
        let _ = fs::remove_dir_all(&d);
    }

    /// The kept version is older than the rename and the delete of its note:
    /// those records have to stay with it, or the old name would come back.
    #[test]
    fn comments_history_kept_version_survives_rename_and_delete_of_the_note() {
        let d = tmp("cm-mv");
        let mut h = hist(&d, Settings { interval_minutes: 0.0, keep_days: 7.0 });
        put(&d, "A.md", "old");
        let (e, _) = h.snapshot_now("A.md", T0).unwrap().unwrap();
        let pinned = BTreeSet::from([sha(&e)]);
        put(&d, "A.md", "later");
        h.own_save("A.md", T0 + 1).unwrap();
        mv(&d, &mut h, "A.md", "B.md", T0 + 2);
        h.prune(T0 + 30 * DAY_MS, &pinned).unwrap();
        assert_eq!(rows(&h, "A.md"), ["old"]);
        assert_eq!(h.version_by_hash("B.md", &sha(&e)).unwrap().1, b"old");
        assert!(h.store.head("A.md").is_none(), "the old name came back");

        h.pre_delete("B.md", T0 + 31 * DAY_MS).unwrap();
        fs::remove_file(d.join("vault/B.md")).unwrap();
        h.prune(T0 + 60 * DAY_MS, &pinned).unwrap();
        assert_eq!(h.version_by_hash("B.md", &sha(&e)).unwrap().1, b"old");
        assert!(matches!(h.store.head("B.md"), Some(Head::Deleted { .. })));
        // the journal on disk says the same
        drop(h);
        let mut h = hist(&d, Settings::default());
        assert_eq!(h.version_by_hash("B.md", &sha(&e)).unwrap().1, b"old");
        // released: everything goes
        h.prune(T0 + 60 * DAY_MS, &BTreeSet::new()).unwrap();
        assert!(h.store.entries().is_empty(), "{:?}", h.store.entries());
        assert_eq!(walk_files(&h.store.root().join("objects")), 0);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn comments_history_clear_removes_kept_versions_too() {
        let d = tmp("cm-clear");
        let mut h = hist(&d, Settings::default());
        put(&d, "A.md", "old");
        let (e, _) = h.snapshot_now("A.md", T0).unwrap().unwrap();
        comment(&d, "A.md", None, &sha(&e));
        h.clear().unwrap();
        assert!(h.version_by_hash("A.md", &sha(&e)).is_none());
        assert_eq!(walk_files(&h.store.root().join("objects")), 0, "bytes left after clear");
        let _ = fs::remove_dir_all(&d);
    }

    /// Comments that cannot be read are not "no comments": nothing is dropped.
    #[cfg(unix)]
    #[test]
    fn comments_history_unreadable_comments_drop_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let d = tmp("cm-eacces");
        let now = now_ms();
        {
            let mut h = hist(&d, Settings { interval_minutes: 0.0, keep_days: 7.0 });
            put(&d, "A.md", "old");
            h.opened("A.md", now - 30 * DAY_MS).unwrap();
            put(&d, "A.md", "now");
            h.own_save("A.md", now - DAY_MS).unwrap();
        }
        let dir = d.join("vault/comments");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
        // root reads it anyway: then there is nothing to test
        if fs::read_dir(&dir).is_err() {
            assert_eq!(rows_of(&d, &restart(&d), "A.md"), ["now", "old"]);
        }
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(rows_of(&d, &restart(&d), "A.md"), ["now"]);
        let _ = fs::remove_dir_all(&d);
    }
}
