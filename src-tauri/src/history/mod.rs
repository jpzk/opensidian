// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
//! File recovery core plugin backend: local snapshots of vault files,
//! stored outside the vault. Standalone: no Sync code, no account, no network.
//!
//! Layout, OUTSIDE the vault (checked on open):
//!
//! ```text
//! <app_data>/history/<vault_id>/          0700
//!   store.json                            {"format":1,"vault_id":"…"}
//!   index.log                             append-only journal (journal.rs)
//!   origin.log                            who wrote a record, when not the user (origins.rs)
//!   comment.log                           for which comment an agent wrote it (origins.rs)
//!   objects/<aa>/<sha256-hex>             plaintext blobs, 0600 (cas.rs)
//!   objects/tmp/                          in-flight blob writes
//! ```
//!
//! Invariant (the whole point of M1): before ANY overwrite or delete of a
//! vault file, its current on-disk bytes are in `objects/` and journaled.
//! Hooks, all synchronous, all "blob first, then journal line":
//!
//! - [`Store::snapshot_before_overwrite`] — call before the app replaces a
//!   file; then [`Store::record_own_save`] after.
//! - [`Store::snapshot_before_delete`] — call before removing a file; stores
//!   the final bytes in a tombstone.
//! - [`Store::record_external`] — call for every watcher event (debounced):
//!   each on-disk state an external editor produces is stored as it
//!   appears, so the next external overwrite cannot lose it. An external
//!   delete becomes a tombstone pointing at the last captured bytes.
//! - [`Store::snapshot_idle`] + [`Debouncer`] — settle-time snapshots.
//! - [`Store::record_rename`] — explicit move; watcher moves that arrive
//!   as delete + create of identical non-empty bytes within
//!   [`Config::rename_window_ms`] (either order) are folded into one
//!   `rename` record automatically.
//!
//! Maintenance: [`Store::deleted`] / [`Store::restore_deleted`],
//! [`Store::thin`] ([`Retention`]), [`Store::purge_path`] /
//! [`Store::purge_version`]. Thin and purge rewrite index.log atomically
//! (temp + rename), then GC blobs nothing references. `seq` values stay
//! unique and increasing within a journal; a purged newest record's seq
//! may be reused after reopen, so callers must re-list after a purge.
//!
//! Timestamps are caller-supplied unix milliseconds (testable, no clock).
//! Single writer per store: the per-vault mutex in filehist.rs is the
//! caller's job.

mod cas;
mod fsx;
pub mod idle;
mod journal;
mod origins;
mod vfs;
#[cfg(test)]
pub(crate) use vfs::{normalization_insensitive, stored_names};
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use idle::Debouncer;

/// On-disk store format (store.json `format`, index.log header).
pub const STORE_FORMAT: u32 = 1;

/// Why a version was recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    /// Bytes the app itself just wrote.
    OwnSave,
    /// Bytes found on disk immediately before an overwrite.
    PreWrite,
    /// Bytes an external editor produced (seen by the watcher).
    External,
    /// Tombstone: the file was deleted; `sha` = its final bytes if known.
    Delete,
    /// The file moved from `from` to `path` with these bytes.
    Rename,
    /// Settle-time snapshot after a quiet period.
    Idle,
    /// Bytes written back by a restore.
    Restore,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::OwnSave => "own-save",
            Reason::PreWrite => "pre-write",
            Reason::External => "external",
            Reason::Delete => "delete",
            Reason::Rename => "rename",
            Reason::Idle => "idle",
            Reason::Restore => "restore",
        }
    }

    pub fn parse(s: &str) -> Option<Reason> {
        Some(match s {
            "own-save" => Reason::OwnSave,
            "pre-write" => Reason::PreWrite,
            "external" => Reason::External,
            "delete" => Reason::Delete,
            "rename" => Reason::Rename,
            "idle" => Reason::Idle,
            "restore" => Reason::Restore,
            _ => return None,
        })
    }
}

/// One journal record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub seq: u64,
    pub ts_ms: u64,
    pub reason: Reason,
    /// sha256 hex of the blob; `None` only for a tombstone whose bytes
    /// were never captured.
    pub sha: Option<String>,
    pub size: u64,
    /// Vault-relative path, `/` separated.
    pub path: String,
    /// Previous path (renames only).
    pub from: Option<String>,
    /// Who wrote these bytes when the app knows it better than `reason`:
    /// `agent:<name>` for a direct agent write. Kept in `origin.log` next to
    /// the journal (index.log keeps its version 1 grammar).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// The comment an agent changed the note for (#781), kept in `comment.log`.
    #[serde(skip)]
    pub made_for: Option<MadeFor>,
}

/// An agent changed a note for a comment (#781).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MadeFor {
    /// id of the message
    pub comment: String,
    /// sha256 hex of the text the agent changed
    pub before: String,
}

impl MadeFor {
    fn line(&self) -> String {
        format!("{} {}", self.comment, self.before)
    }

    fn parse(s: &str) -> Option<MadeFor> {
        let (c, b) = s.split_once(' ')?;
        (!c.is_empty() && journal::is_sha_hex(b)).then(|| MadeFor { comment: c.to_string(), before: b.to_string() })
    }
}

/// Last journaled state of a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Head {
    Live { sha: String, size: u64 },
    Deleted { last: Option<String> },
}

/// Result of a hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// A new journal record was written.
    Stored(Entry),
    /// On-disk bytes equal the last stored version; nothing to do.
    Unchanged,
    /// No file on disk and nothing to record.
    Missing,
    /// Not captured (see [`Skip`]).
    Skipped(Skip),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Skip {
    /// Symlink, directory, device… — history only tracks regular files.
    NotRegularFile,
    /// Larger than [`Config::max_file_bytes`] (size given).
    TooLarge(u64),
}

/// Default [`Config::max_file_bytes`]. Stock stores a note of any size in
/// full (FR-STORE-33: a 70 MiB note, row "70.00 MB"); this bound only keeps
/// one pathological file from making the app buffer gigabytes in memory.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Config {
    /// Files above this size are not copied into history.
    pub max_file_bytes: u64,
    /// A delete and a create of identical non-empty bytes on two paths
    /// within this many ms (either order) are journaled as ONE `rename`.
    /// 0 disables the heuristic ([`Store::record_rename`] still works).
    pub rename_window_ms: u64,
}

impl Default for Config {
    fn default() -> Self {
        Config { max_file_bytes: MAX_FILE_BYTES, rename_window_ms: 10_000 }
    }
}

pub const HOUR_MS: u64 = 3_600_000;
pub const DAY_MS: u64 = 24 * HOUR_MS;

/// Retention thinning policy ([`Store::thin`]). Ages are `now - ts_ms`.
///
/// - the newest record of every LIVE path is always kept;
/// - anything older than the max age (notes vs attachments,
///   "separate attachment rule") is dropped — so a file deleted longer
///   ago than that disappears from "restore deleted";
/// - otherwise `delete` and `rename` records are always kept;
/// - versions younger than `keep_all_ms` are all kept;
/// - then the newest version per clock hour for `hourly_for_ms`;
/// - then the newest version per UTC day.
#[derive(Debug, Clone)]
pub struct Retention {
    pub keep_all_ms: u64,
    pub hourly_for_ms: u64,
    /// `.md` / `.canvas` files; `None` = keep daily versions forever.
    pub note_max_age_ms: Option<u64>,
    /// Everything else (attachments).
    pub attachment_max_age_ms: Option<u64>,
}

impl Default for Retention {
    fn default() -> Self {
        Retention {
            keep_all_ms: DAY_MS,
            hourly_for_ms: 7 * DAY_MS,
            note_max_age_ms: Some(365 * DAY_MS),
            attachment_max_age_ms: Some(14 * DAY_MS),
        }
    }
}

/// Notes (vs attachments) for [`Retention`], and the files File recovery
/// keeps history for (stock FR-TYPES-11: `.md` in any case, `.canvas`,
/// `.base`; never .txt / images / anything else).
pub fn is_note(path: &str) -> bool {
    let l = path.to_ascii_lowercase();
    l.ends_with(".md") || l.ends_with(".canvas") || l.ends_with(".base")
}

/// A record of a version, not of a move or a delete.
fn is_content(e: &Entry) -> bool {
    e.sha.is_some() && !matches!(e.reason, Reason::Rename | Reason::Delete)
}

/// What a journal rewrite (thin / purge) did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rewrite {
    /// Records removed from the journal.
    pub dropped: usize,
    /// Records kept but rewritten (purge only, see [`Store::purge_path`]).
    pub rewritten: usize,
    /// Blobs deleted from `objects/` because nothing references them.
    pub blobs_removed: usize,
}

#[derive(Debug)]
pub enum HistoryError {
    Io(io::Error),
    InvalidVaultId(String),
    InvalidPath(String),
    /// The history root would live inside the vault (would be indexed/leak itself).
    StoreInsideVault,
    /// store.json missing fields, other vault id or unknown format.
    Meta(String),
    /// Malformed journal line (1-based line number).
    Corrupt { line: usize, msg: String },
    /// Blob content does not hash to its name.
    BlobMismatch(String),
    NotFound(String),
    /// A rewrite would change live state (bug guard; nothing was written).
    Inconsistent(String),
}

impl fmt::Display for HistoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HistoryError::Io(e) => write!(f, "history i/o: {e}"),
            HistoryError::InvalidVaultId(s) => write!(f, "invalid vault id: {s:?}"),
            HistoryError::InvalidPath(s) => write!(f, "invalid vault path: {s:?}"),
            HistoryError::StoreInsideVault => write!(f, "history store must not be inside the vault"),
            HistoryError::Meta(s) => write!(f, "history store.json: {s}"),
            HistoryError::Corrupt { line, msg } => write!(f, "history index.log line {line}: {msg}"),
            HistoryError::BlobMismatch(s) => write!(f, "history blob {s} does not match its hash"),
            HistoryError::NotFound(s) => write!(f, "history: not found: {s}"),
            HistoryError::Inconsistent(s) => write!(f, "history rewrite refused: {s}"),
        }
    }
}

impl std::error::Error for HistoryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            HistoryError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for HistoryError {
    fn from(e: io::Error) -> Self {
        HistoryError::Io(e)
    }
}

/// Vault ids name a directory: `[A-Za-z0-9_-]{1,64}`.
pub fn validate_vault_id(id: &str) -> Result<(), HistoryError> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-');
    if ok {
        Ok(())
    } else {
        Err(HistoryError::InvalidVaultId(id.to_string()))
    }
}

/// Vault-relative paths: `/` separated, no empty/`.`/`..` components, no
/// leading `/`, no `\`, no NUL, no drive prefix.
pub fn validate_path(p: &str) -> Result<(), HistoryError> {
    let bad = p.is_empty()
        || p.starts_with('/')
        || p.contains('\\')
        || p.contains('\0')
        || p.split('/').any(|c| c.is_empty() || c == "." || c == "..")
        || p.split('/').next().is_some_and(|c| c.len() == 2 && c.ends_with(':'));
    if bad {
        Err(HistoryError::InvalidPath(p.to_string()))
    } else {
        Ok(())
    }
}

/// `<app_data>/history/<vault_id>`.
pub fn store_root(app_data: &Path, vault_id: &str) -> Result<PathBuf, HistoryError> {
    validate_vault_id(vault_id)?;
    Ok(app_data.join("history").join(vault_id))
}

/// Copy the history of vault `from_id` under
/// `from_app_data` into a NEW store for vault `to_id` under `to_app_data` —
/// the journal and every blob byte for byte, plus a store.json naming the
/// new vault, so every version of every file stays restorable after the
/// move. Built in a hidden sibling dir and renamed into place (no
/// half-copied store under the real name). Refuses if the target exists or
/// the source store.json names another vault; a symlink or other non-plain
/// entry in the source is an error, never followed; `objects/tmp` (in-flight
/// writes) is skipped. A source without a store = nothing to copy: Ok(0).
/// Returns the number of journal lines copied.
pub fn copy_store(from_app_data: &Path, from_id: &str, to_app_data: &Path, to_id: &str) -> Result<usize, HistoryError> {
    let src = store_root(from_app_data, from_id)?;
    let dst = store_root(to_app_data, to_id)?;
    let meta_b = match fs::read(src.join("store.json")) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e.into()),
    };
    let m: Meta = serde_json::from_slice(&meta_b).map_err(|e| HistoryError::Meta(e.to_string()))?;
    if m.format != STORE_FORMAT || m.vault_id != from_id {
        return Err(HistoryError::Meta(format!("source belongs to vault {:?} (format {})", m.vault_id, m.format)));
    }
    if fs::symlink_metadata(&dst).is_ok() {
        return Err(HistoryError::Meta(format!("target store for {to_id} already exists")));
    }
    let parent = dst.parent().ok_or_else(|| HistoryError::InvalidPath(dst.display().to_string()))?;
    fsx::mkdir_private(parent)?;
    // a freshly created history parent needs its own entry made durable
    if let Some(pp) = parent.parent() {
        fsx::sync_dir(pp)?;
    }
    let tmp = parent.join(format!(".{to_id}.copying"));
    match fs::remove_dir_all(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    fsx::mkdir_private(&tmp)?;
    fn copy_tree(from: &Path, to: &Path, top: bool) -> Result<(), HistoryError> {
        for ent in fs::read_dir(from)? {
            let ent = ent?;
            let name = ent.file_name();
            if top && name == "store.json" {
                continue;
            }
            if top && (name == "store.json.tmp" || name == "index.log.tmp" || name == "origin.log.tmp" || name == "comment.log.tmp") {
                continue;
            }
            let ft = fs::symlink_metadata(ent.path())?.file_type();
            let (s, d) = (ent.path(), to.join(&name));
            if ft.is_dir() {
                if from.file_name().is_some_and(|n| n == "objects") && name == "tmp" {
                    continue;
                }
                fsx::mkdir_private(&d)?;
                copy_tree(&s, &d, false)?;
            } else if ft.is_file() {
                let mut i = File::open(&s)?;
                let mut o = fsx::create_private(&d)?;
                io::copy(&mut i, &mut o)?;
                o.sync_all()?;
            } else {
                return Err(HistoryError::InvalidPath(format!("not a plain file in the history store: {}", s.display())));
            }
        }
        fsx::sync_dir(to)?;
        Ok(())
    }
    copy_tree(&src, &tmp, true)?;
    let body = serde_json::to_vec(&Meta::new(to_id))
        .map_err(|e| HistoryError::Meta(e.to_string()))?;
    {
        let mut f = fsx::create_private(&tmp.join("store.json"))?;
        f.write_all(&body)?;
        f.sync_all()?;
    }
    // store.json's entry in the staged dir is durable before the rename
    // publishes the store
    fsx::sync_dir(&tmp)?;
    fs::rename(&tmp, &dst)?;
    fsx::sync_dir(parent)?;
    let n = match fs::read(dst.join("index.log")) {
        Ok(b) => b.iter().filter(|&&c| c == b'\n').count(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
        Err(e) => return Err(e.into()),
    };
    Ok(n)
}

/// Canonical form of a possibly not-yet-existing path: canonicalize the
/// deepest existing ancestor, re-append the rest (no `..` allowed in it).
fn resolve(p: &Path) -> Result<PathBuf, HistoryError> {
    let mut base = p.to_path_buf();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if base.exists() {
            let mut out = fs::canonicalize(&base)?;
            for c in rest.iter().rev() {
                out.push(c);
            }
            return Ok(out);
        }
        match (base.file_name(), base.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name.to_os_string());
                base = if parent.as_os_str().is_empty() { PathBuf::from(".") } else { parent.to_path_buf() };
            }
            _ => return Err(HistoryError::NotFound(format!("{}", p.display()))),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Meta {
    format: u32,
    vault_id: String,
    /// Canonical vault root this store was last opened for (vault move
    /// detection, [`adopt_moved`]). Absent in stores written before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    root: Option<String>,
    /// [`vault_fingerprint`] of that root directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fp: Option<String>,
}

impl Meta {
    fn new(vault_id: &str) -> Meta {
        Meta { format: STORE_FORMAT, vault_id: vault_id.to_string(), root: None, fp: None }
    }
}

/// Write `m` as `dir/store.json` atomically (temp + rename + dir fsync).
fn write_meta(dir: &Path, m: &Meta) -> Result<(), HistoryError> {
    let body = serde_json::to_vec(m).map_err(|e| HistoryError::Meta(e.to_string()))?;
    let tmp = dir.join("store.json.tmp");
    {
        let mut f = fsx::create_private(&tmp)?;
        f.write_all(&body)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, dir.join("store.json"))?;
    fsx::sync_dir(dir)?;
    Ok(())
}

fn read_meta(dir: &Path) -> Result<Option<Meta>, HistoryError> {
    match fs::read(dir.join("store.json")) {
        Ok(b) => serde_json::from_slice(&b).map(Some).map_err(|e| HistoryError::Meta(e.to_string())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Unicode NFC form of a vault path. Stock keys history by the NFC name
/// (FR-STORE-04): a file whose name is NFD on disk ("Cafe" + U+0301) and
/// the typed NFC name "Café.md" are ONE history.
pub fn nfc(s: &str) -> std::borrow::Cow<'_, str> {
    if s.is_ascii() {
        return std::borrow::Cow::Borrowed(s);
    }
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(s).into()
}

/// Identity of a vault root DIRECTORY, independent of its path:
/// `dev:inode:birth-time-ns` (birth time 0 where the filesystem has none).
/// A rename or a move inside one filesystem keeps it; a copy gets a new one;
/// the birth time keeps a recycled inode number from matching a dead vault.
#[cfg(unix)]
pub fn vault_fingerprint(vault_root: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let md = fs::metadata(vault_root).ok().filter(|m| m.is_dir())?;
    let born = md
        .created()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Some(format!("{}:{}:{}", md.dev(), md.ino(), born))
}

/// Windows: the same identity from the directory's own handle,
/// `volume-serial:file-index:birth-time-ns` (the NTFS / ReFS counterpart of
/// unix dev:inode, via vaultfs::file_id). Without it a renamed or moved vault
/// lost its history on Windows. A plain open of the path (backup semantics,
/// required for a directory handle); the handle is closed on return,
/// so the vault folder can still be renamed.
#[cfg(windows)]
pub fn vault_fingerprint(vault_root: &Path) -> Option<String> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let f = fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(vault_root).ok()?;
    let md = f.metadata().ok().filter(|m| m.is_dir())?;
    let (volume, index) = crate::vaultfs::file_id(&f).ok()?;
    let born = md
        .created()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Some(format!("{volume}:{index}:{born}"))
}

#[cfg(not(any(unix, windows)))]
pub fn vault_fingerprint(_vault_root: &Path) -> Option<String> {
    None
}

/// FR-STORE-09/12/13 (stock: the history belongs to the VAULT, not to its
/// folder path). Store ids are derived from the vault path, so a vault that
/// was renamed or moved (while the app was closed) would open an empty
/// store. Before the store `vault_id` is opened for the first time, look for
/// the one store whose recorded root directory IS this directory (same
/// [`vault_fingerprint`]) while its recorded path is gone or now a different
/// directory, and move that store to `vault_id`. Never touches a store whose
/// vault is still at its recorded path (two vaults never share a history),
/// never picks between two candidates. Returns the adopted store's old id.
pub fn adopt_moved(app_data: &Path, vault_id: &str, vault_root: &Path) -> Result<Option<String>, HistoryError> {
    let dst = store_root(app_data, vault_id)?;
    let Some(fp) = vault_fingerprint(vault_root) else { return Ok(None) };
    let here = fs::canonicalize(vault_root)?.to_string_lossy().into_owned();
    if fs::symlink_metadata(&dst).is_ok() {
        // repair a move interrupted between the dir rename and the store.json rewrite
        if let Ok(Some(mut m)) = read_meta(&dst) {
            if m.vault_id != vault_id && m.fp.as_deref() == Some(fp.as_str()) {
                m.vault_id = vault_id.to_string();
                m.root = Some(here);
                write_meta(&dst, &m)?;
            }
        }
        return Ok(None);
    }
    let parent = app_data.join("history");
    let rd = match fs::read_dir(&parent) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut hits: Vec<(String, Meta)> = Vec::new();
    for ent in rd {
        let ent = ent?;
        let Some(id) = ent.file_name().to_str().map(str::to_string) else { continue };
        if validate_vault_id(&id).is_err() || !ent.file_type()?.is_dir() {
            continue;
        }
        let Ok(Some(m)) = read_meta(&ent.path()) else { continue };
        if m.format != STORE_FORMAT || m.vault_id != id || m.fp.as_deref() != Some(fp.as_str()) {
            continue;
        }
        let Some(old) = m.root.as_deref() else { continue };
        if old == here || vault_fingerprint(Path::new(old)).as_deref() == Some(fp.as_str()) {
            // that vault is still where it was (or this IS that path): not moved
            continue;
        }
        hits.push((id, m));
    }
    if hits.len() != 1 {
        if hits.len() > 1 {
            eprintln!("[history] vault move: {} candidate stores for {here:?}, none adopted", hits.len());
        }
        return Ok(None);
    }
    let (old_id, mut m) = hits.pop().expect("one hit");
    fs::rename(parent.join(&old_id), &dst)?;
    fsx::sync_dir(&parent)?;
    m.vault_id = vault_id.to_string();
    m.root = Some(here);
    write_meta(&dst, &m)?;
    Ok(Some(old_id))
}

enum Disk {
    Bytes(Vec<u8>),
    Missing,
    Skip(Skip),
}

#[cfg(test)]
thread_local! {
    /// Test-only counter (#474 S6): journal entries cloned out of the store by
    /// [`Store::versions`] on this thread.
    pub(crate) static ENTRY_CLONES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// #474 autosave (harness phase autosave, counter `fh_cloned`): running total of
/// journal entries cloned out of the store by [`Store::versions`], process-wide.
/// The save path anchors its interval on `filehist::newest_visible` and clones
/// nothing, so this stays flat while typing; `write_note` reports it on its span
/// so the phase can tell "none per save" apart from "not instrumented".
pub static ENTRIES_CLONED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The history store of one vault.
pub struct Store {
    root: PathBuf,
    vault: PathBuf,
    cfg: Config,
    cas: cas::Cas,
    journal: File,
    entries: Vec<Entry>,
    heads: BTreeMap<String, Head>,
    next_seq: u64,
    /// A failed journal append could not be cut back: refuse further appends.
    poisoned: bool,
    /// `by` of the record the current hook appends (see [`Store::capture_row_by`])
    author: Option<String>,
    /// `made_for` of that record
    made_for: Option<MadeFor>,
    /// an open group commit ([`Store::begin_batch`]): deferred syncs + journal lines
    batch: Option<Batch>,
}

/// A group commit in progress: the paths whose fsync the captures owe and the
/// journal lines they produced, both held back until [`Store::commit_batch`].
#[derive(Default)]
struct Batch {
    sync: Vec<PathBuf>,
    lines: String,
}

impl Store {
    /// Open (creating) the store for `vault_id` under `app_data`, for the
    /// vault rooted at `vault_root` (must exist). Fails if the store root
    /// resolves inside the vault — checked BEFORE anything is created.
    pub fn open(app_data: &Path, vault_id: &str, vault_root: &Path, cfg: Config) -> Result<Store, HistoryError> {
        let root = store_root(app_data, vault_id)?;
        if app_data.components().any(|c| c == Component::ParentDir) {
            return Err(HistoryError::InvalidPath(app_data.display().to_string()));
        }
        let vault = fs::canonicalize(vault_root)?;
        let root_c = resolve(&root)?;
        if root_c.starts_with(&vault) {
            return Err(HistoryError::StoreInsideVault);
        }
        fsx::mkdir_private(&root)?;
        let root = fs::canonicalize(&root)?;

        let here = Some(vault.to_string_lossy().into_owned());
        let fp = vault_fingerprint(&vault);
        match read_meta(&root)? {
            Some(mut m) => {
                if m.format != STORE_FORMAT {
                    return Err(HistoryError::Meta(format!("unsupported format {}", m.format)));
                }
                if m.vault_id != vault_id {
                    return Err(HistoryError::Meta(format!("belongs to vault {:?}", m.vault_id)));
                }
                // remember where (and which directory) the vault is, for adopt_moved
                if fp.is_some() && (m.root != here || m.fp != fp) {
                    m.root = here;
                    m.fp = fp;
                    write_meta(&root, &m)?;
                }
            }
            None => {
                let m = Meta { root: here, fp, ..Meta::new(vault_id) };
                write_meta(&root, &m)?;
            }
        }

        let cas = cas::Cas::open(root.join("objects"))?;

        let log_p = root.join("index.log");
        let mut raw = Vec::new();
        match File::open(&log_p) {
            Ok(mut f) => {
                f.read_to_end(&mut raw)?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        // A crash can tear the final line anywhere, even inside a multi-byte
        // character: only the complete lines have to be UTF-8, the torn tail
        // after the last newline is dropped below like any other torn line.
        let whole = match std::str::from_utf8(&raw) {
            Ok(_) => raw.len(),
            Err(_) => raw.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1),
        };
        let text =
            std::str::from_utf8(&raw[..whole]).map_err(|_| HistoryError::Corrupt { line: 0, msg: "not utf-8".into() })?;
        let (entries, valid) = journal::parse(text)?;
        if valid == 0 {
            let mut f = fsx::create_private(&log_p)?;
            f.write_all(journal::HEADER.as_bytes())?;
            f.sync_all()?;
            // the new index.log entry itself must survive a crash too
            fsx::sync_dir(&root)?;
        } else if valid < raw.len() {
            // torn final line from a crash: drop it, keep everything before
            let f = fs::OpenOptions::new().write(true).open(&log_p)?;
            f.set_len(valid as u64)?;
            f.sync_all()?;
        }
        let journal = fsx::append_private(&log_p)?;

        let mut st = Store {
            root,
            vault,
            cfg,
            cas,
            journal,
            entries: Vec::new(),
            heads: BTreeMap::new(),
            next_seq: 1,
            poisoned: false,
            author: None,
            made_for: None,
            batch: None,
        };
        let by = origins::load(&st.root, origins::FILE)?;
        let made = origins::load(&st.root, origins::COMMENTS)?;
        for mut e in entries {
            // an origin line counts only for the record it was written for (same
            // seq AND same bytes): a seq reused after a purge never inherits it
            e.by = by.get(&e.seq).filter(|(sha, _)| e.sha.as_deref() == Some(sha.as_str())).map(|(_, b)| b.clone());
            e.made_for = made.get(&e.seq).filter(|(sha, _)| e.sha.as_deref() == Some(sha.as_str())).and_then(|(_, m)| MadeFor::parse(m));
            st.apply(&e);
            st.next_seq = e.seq + 1;
            st.entries.push(e);
        }
        Ok(st)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn vault_root(&self) -> &Path {
        &self.vault
    }

    /// Something exists at vault path `path` (resolved like every store
    /// read: anchored, NFC-equivalent name, see vfs::anchored).
    pub fn on_disk(&self, path: &str) -> bool {
        match vfs::anchored(&self.vault, path, false) {
            Ok(Some(p)) => fs::symlink_metadata(p).is_ok(),
            Ok(None) => false,
            Err(_) => self.vault.join(path).exists(),
        }
    }

    /// Every journal record, oldest first.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Last journaled state of `path`.
    pub fn head(&self, path: &str) -> Option<&Head> {
        self.heads.get(path)
    }

    /// Stored versions of `path` (records with bytes), newest first.
    pub fn versions(&self, path: &str) -> Vec<Entry> {
        let v: Vec<Entry> = self.entries.iter().rev().filter(|e| e.path == path && e.sha.is_some()).cloned().collect();
        ENTRIES_CLONED.fetch_add(v.len() as u64, std::sync::atomic::Ordering::Relaxed);
        #[cfg(test)]
        ENTRY_CLONES.with(|c| c.set(c.get() + v.len() as u64));
        v
    }

    /// Bytes of a blob, hash-verified.
    pub fn read_blob(&self, sha: &str) -> Result<Vec<u8>, HistoryError> {
        if !journal::is_sha_hex(sha) {
            return Err(HistoryError::NotFound(sha.to_string()));
        }
        self.cas.get(sha)
    }

    pub fn entry(&self, seq: u64) -> Option<&Entry> {
        self.entries.binary_search_by_key(&seq, |e| e.seq).ok().map(|i| &self.entries[i])
    }

    /// The record with the bytes `sha` that `path` had, also under an earlier
    /// name (renames are followed). Never a record of another file that happens
    /// to have, or have had, the same bytes. Newest listed version first, else a
    /// rename or delete record.
    pub fn record_of(&self, path: &str, sha: &str) -> Option<&Entry> {
        let mine = |e: &&Entry| e.sha.as_deref() == Some(sha) && self.current_path(&e.path, e.seq) == path;
        let mut all = self.entries.iter().rev();
        all.clone().filter(|e| is_content(e)).find(mine).or_else(|| all.find(mine))
    }

    /// Bytes of the version recorded by journal record `seq`.
    pub fn read_version(&self, seq: u64) -> Result<Vec<u8>, HistoryError> {
        let e = self.entry(seq).ok_or_else(|| HistoryError::NotFound(format!("seq {seq}")))?;
        let sha = e.sha.as_deref().ok_or_else(|| HistoryError::NotFound(format!("seq {seq} has no bytes")))?;
        self.cas.get(sha)
    }

    // ---- hooks -------------------------------------------------------

    /// Call immediately BEFORE overwriting `path` (own save, restore, external
    /// write). Guarantees the current on-disk bytes are stored.
    pub fn snapshot_before_overwrite(&mut self, path: &str, now_ms: u64) -> Result<Outcome, HistoryError> {
        self.capture(path, Reason::PreWrite, now_ms)
    }

    /// Call right AFTER the app wrote `path`: stores the new bytes so the
    /// watcher echo of our own write is recognised (not "external").
    pub fn record_own_save(&mut self, path: &str, now_ms: u64) -> Result<Outcome, HistoryError> {
        self.capture(path, Reason::OwnSave, now_ms)
    }

    /// [`Store::capture_row`] for bytes `by` wrote (`agent:<name>`): the stored
    /// record carries it ([`Entry::by`]) and `made_for`, also after a reopen.
    pub fn capture_row_by(&mut self, path: &str, reason: Reason, now_ms: u64, by: &str, made_for: Option<&MadeFor>) -> Result<Outcome, HistoryError> {
        (self.author, self.made_for) = (Some(by.to_string()), made_for.cloned());
        let r = self.capture_row(path, reason, now_ms);
        (self.author, self.made_for) = (None, None);
        r
    }

    /// Open a group commit (#701). Until [`Store::commit_batch`], captures store
    /// their blobs without fsync and hold their journal lines back, so a bulk
    /// app rewrite (update_links over hundreds of notes) pays one filesystem
    /// sync and one journal sync instead of ~4 fsyncs per note. What is
    /// captured, deduped and listed is unchanged. Idempotent while open.
    pub fn begin_batch(&mut self) {
        if self.batch.is_none() {
            self.batch = Some(Batch::default());
        }
    }

    /// Close the group commit: every blob and the directory entries naming it
    /// are made durable FIRST, then the held-back journal lines are written and
    /// synced - the order a single capture keeps, so the journal never names a
    /// blob that was not synced. On failure the in-memory view is ahead of the
    /// journal: the store is poisoned (appends refused until a reopen re-reads
    /// the journal) and a partial line is cut back.
    pub fn commit_batch(&mut self) -> Result<(), HistoryError> {
        let Some(b) = self.batch.take() else { return Ok(()) };
        if b.lines.is_empty() && b.sync.is_empty() {
            return Ok(());
        }
        if let Err(err) = sync_paths(&self.root, b.sync) {
            if !b.lines.is_empty() {
                self.poisoned = true;
            }
            return Err(err.into());
        }
        if b.lines.is_empty() {
            return Ok(());
        }
        let before = self.journal.metadata()?.len();
        let wrote = self.journal.write_all(b.lines.as_bytes()).and_then(|_| self.journal.sync_data());
        if let Err(err) = wrote {
            let _ = self.journal.set_len(before).and_then(|_| self.journal.sync_data());
            self.poisoned = true;
            return Err(err.into());
        }
        Ok(())
    }

    /// File recovery row capture (filehist trigger model): the current bytes
    /// of `path` are stored unless they equal its newest CONTENT record
    /// (not a rename / delete record). The plain head dedup is not enough:
    /// after a rename the head of the new path is the (invisible) rename
    /// record holding the moved bytes, so a pending edit carried by the
    /// rename, or the first real open under the new name, would be called
    /// "unchanged" and never get a row (FR-TRIG-14/16/17).
    pub fn capture_row(&mut self, path: &str, reason: Reason, now_ms: u64) -> Result<Outcome, HistoryError> {
        validate_path(path)?;
        let b = match self.read_disk(path)? {
            Disk::Missing => return Ok(Outcome::Missing),
            Disk::Skip(s) => return Ok(Outcome::Skipped(s)),
            Disk::Bytes(b) => b,
        };
        if !matches!(self.heads.get(path), Some(Head::Live { .. })) {
            // a create: keep the delete-then-create rename detection
            return self.store_bytes(path, &b, reason, now_ms);
        }
        let sha = cas::sha_hex(&b);
        let newest = self
            .entries
            .iter()
            .rev()
            .find(|e| e.path == path && e.sha.is_some() && !matches!(e.reason, Reason::Rename | Reason::Delete));
        if newest.and_then(|e| e.sha.as_deref()) == Some(sha.as_str()) {
            self.cas.put_with(&b, self.batch.as_mut().map(|x| &mut x.sync))?;
            return Ok(Outcome::Unchanged);
        }
        let put = self.cas.put_with(&b, self.batch.as_mut().map(|x| &mut x.sync))?;
        debug_assert_eq!(put, sha);
        Ok(Outcome::Stored(self.append(reason, path, Some(sha), b.len() as u64, None, now_ms)?))
    }

    /// Settle-time snapshot (see [`Debouncer`]).
    pub fn snapshot_idle(&mut self, path: &str, now_ms: u64) -> Result<Outcome, HistoryError> {
        self.capture(path, Reason::Idle, now_ms)
    }

    /// Watcher event for `path` (create/modify/remove by anyone). New
    /// bytes are stored as `external`; a vanished live file becomes a
    /// tombstone pointing at its last captured bytes.
    pub fn record_external(&mut self, path: &str, now_ms: u64) -> Result<Outcome, HistoryError> {
        validate_path(path)?;
        match self.read_disk(path)? {
            Disk::Missing => match self.heads.get(path) {
                Some(Head::Live { sha, size }) => {
                    let (sha, size) = (sha.clone(), *size);
                    // create-then-delete order of a move: B appeared with
                    // these bytes moments ago -> one rename record A -> B
                    if size > 0 {
                        if let Some(to) = self.rename_target(path, &sha, now_ms) {
                            let e = self.append(Reason::Rename, &to, Some(sha), size, Some(path.to_string()), now_ms)?;
                            return Ok(Outcome::Stored(e));
                        }
                    }
                    Ok(Outcome::Stored(self.append(Reason::Delete, path, Some(sha), size, None, now_ms)?))
                }
                _ => Ok(Outcome::Missing),
            },
            Disk::Skip(s) => Ok(Outcome::Skipped(s)),
            Disk::Bytes(b) => self.store_bytes(path, &b, Reason::External, now_ms),
        }
    }

    /// Call immediately BEFORE deleting `path`. Stores the final bytes and
    /// writes a tombstone (always, so "restore deleted" can list it).
    pub fn snapshot_before_delete(&mut self, path: &str, now_ms: u64) -> Result<Outcome, HistoryError> {
        validate_path(path)?;
        let last = match self.heads.get(path) {
            Some(Head::Live { sha, size }) => Some((sha.clone(), *size)),
            _ => None,
        };
        let (sha, size) = match self.read_disk(path)? {
            Disk::Bytes(b) => {
                let sha = self.cas.put_with(&b, self.batch.as_mut().map(|x| &mut x.sync))?;
                (Some(sha), b.len() as u64)
            }
            Disk::Skip(Skip::NotRegularFile) => return Ok(Outcome::Skipped(Skip::NotRegularFile)),
            // already gone: tombstone the last captured bytes, if any
            Disk::Missing => match last {
                Some((s, z)) => (Some(s), z),
                None => return Ok(Outcome::Missing),
            },
            // too large to copy: tombstone without bytes (older versions,
            // if any, stay listed under versions())
            Disk::Skip(Skip::TooLarge(_)) => (None, 0),
        };
        Ok(Outcome::Stored(self.append(Reason::Delete, path, sha, size, None, now_ms)?))
    }

    /// Write the bytes of record `seq` back to its path (also restores a
    /// deleted file from its tombstone). Snapshots whatever is on disk
    /// first, writes via temp file + rename next to the target, then
    /// journals a `restore` record. Returns that record.
    pub fn restore(&mut self, seq: u64, now_ms: u64) -> Result<Entry, HistoryError> {
        self.restore_to(seq, None, now_ms)
    }

    /// [`Store::restore`] into `to` instead of the version's own path (the
    /// caller decides when that is legitimate, e.g. filehist's NFC recreate of
    /// a deleted NFD-named note, FR-TYPES-15). Same capture-first, anchored,
    /// atomic write; the new record is journaled under `to`.
    pub fn restore_to(&mut self, seq: u64, to: Option<&str>, now_ms: u64) -> Result<Entry, HistoryError> {
        let e = self.entry(seq).cloned().ok_or_else(|| HistoryError::NotFound(format!("seq {seq}")))?;
        let sha = e.sha.clone().ok_or_else(|| HistoryError::NotFound(format!("seq {seq} has no bytes")))?;
        let data = self.cas.get(&sha)?;
        // DEVIATION (FR-CONC-13 / FR-TYPES-17, stock writes the OLD path and
        // leaves a duplicate): the version goes to the name the file has NOW
        // (an explicit `to` = the caller's recreate name, FR-TYPES-15, wins)
        let target = match to {
            Some(t) => t.to_string(),
            None => self.current_path(&e.path, seq),
        };
        validate_path(&target)?;
        // impl-editor FR-ENTRY-31 / FR-CONC-15 (DEVIATE-SAFER): a READ-ONLY target is refused, never
        // replaced. The atomic rename below would swap a 0444 file for a fresh writable one (the
        // directory is writable), silently defeating the user's write protection; stock leaves the
        // file alone but says nothing — ours fails loudly so the UI can show why.
        if let Ok(m) = std::fs::symlink_metadata(self.vault.join(&target)) {
            if m.file_type().is_file() && m.permissions().readonly() {
                return Err(HistoryError::Io(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("cannot restore {target}: the file is read-only"),
                )));
            }
        }
        // the current file must be captured first: a skipped file (too large,
        // symlink, symlinked parent, …) would be destroyed with no copy, so
        // restore stops instead (CodeRabbit #238: history 566). Deduped
        // against the newest CONTENT row, not the head: bytes that only a
        // rename record holds (a file renamed into the path, FR-CONC-14) are
        // not listed anywhere and would be lost.
        if let Outcome::Skipped(s) = self.capture_row(&target, Reason::PreWrite, now_ms)? {
            return Err(HistoryError::Inconsistent(format!(
                "{target}: current file not captured ({s:?}); restore refused so it is not lost"
            )));
        }
        // anchored write (no symlinked parent, CodeRabbit #238: history 567)
        // through a create_new temp file (never reuses or follows an existing
        // entry, history 571), then rename over the target
        let name = target.rsplit('/').next().unwrap_or_default();
        let tmp = format!(".{name}.osy-restore-{}-{seq}-{now_ms}.tmp", std::process::id());
        vfs::write_atomic(&self.vault, &target, &data, &tmp).map_err(|err| {
            if err.kind() == io::ErrorKind::InvalidInput {
                HistoryError::InvalidPath(format!("{target}: {err}"))
            } else {
                HistoryError::Io(err)
            }
        })?;
        self.append(Reason::Restore, &target, Some(sha), data.len() as u64, None, now_ms)
    }

    /// Where the file `path` had at record `seq` lives now: every later
    /// rename record moving it is followed (a delete does not end the chain:
    /// the file is recreated under its last name).
    pub fn current_path(&self, path: &str, seq: u64) -> String {
        let mut cur = path.to_string();
        for e in self.entries.iter().filter(|e| e.seq > seq) {
            if e.reason == Reason::Rename && e.from.as_deref() == Some(cur.as_str()) {
                cur = e.path.clone();
            }
        }
        cur
    }

    /// Call right AFTER the app (or a watcher rename event carrying both
    /// paths) moved `from` to `to`. If the move replaced an existing `to`,
    /// call [`Store::snapshot_before_overwrite`] on `to` BEFORE moving.
    pub fn record_rename(&mut self, from: &str, to: &str, now_ms: u64) -> Result<Outcome, HistoryError> {
        validate_path(from)?;
        validate_path(to)?;
        if from == to {
            return self.record_external(to, now_ms);
        }
        match self.read_disk(to)? {
            Disk::Missing => Ok(Outcome::Missing),
            Disk::Skip(s) => Ok(Outcome::Skipped(s)),
            Disk::Bytes(b) => {
                let sha = self.cas.put_with(&b, self.batch.as_mut().map(|x| &mut x.sync))?;
                let e = self.append(Reason::Rename, to, Some(sha), b.len() as u64, Some(from.to_string()), now_ms)?;
                Ok(Outcome::Stored(e))
            }
        }
    }

    // ---- restore deleted ---------------------------------------------

    /// Files whose last record is a tombstone ("restore deleted" list):
    /// the tombstone record of each, sorted by path.
    pub fn deleted(&self) -> Vec<Entry> {
        self.heads
            .iter()
            .filter(|(_, h)| matches!(h, Head::Deleted { .. }))
            .filter_map(|(p, _)| self.entries.iter().rev().find(|e| e.path == *p && e.reason == Reason::Delete).cloned())
            .collect()
    }

    /// Bring a deleted file back with its newest stored bytes (the
    /// tombstone's own, else the newest earlier version).
    pub fn restore_deleted(&mut self, path: &str, now_ms: u64) -> Result<Entry, HistoryError> {
        validate_path(path)?;
        if !matches!(self.heads.get(path), Some(Head::Deleted { .. })) {
            return Err(HistoryError::NotFound(format!("{path} is not deleted")));
        }
        let seq = self
            .versions(path)
            .first()
            .map(|e| e.seq)
            .ok_or_else(|| HistoryError::NotFound(format!("{path}: no stored bytes")))?;
        self.restore(seq, now_ms)
    }

    // ---- retention / purge -------------------------------------------

    /// Apply `r` (see [`Retention`]) and GC unreferenced blobs. Never
    /// changes the head of a live path; refuses (writes nothing) if it
    /// would.
    ///
    /// `pinned`: content hashes that something outside the store still needs
    /// (the versions open comment threads stand on, #781). Whatever the age, the
    /// newest version of each path with these bytes stays.
    pub fn thin(&mut self, now_ms: u64, r: &Retention, pinned: &BTreeSet<String>) -> Result<Rewrite, HistoryError> {
        let keep = self.thin_plan(now_ms, r, pinned);
        // guard: live heads unchanged; a deleted path may only vanish
        let new_heads = replay(&keep);
        for (p, h) in &self.heads {
            match (h, new_heads.get(p)) {
                (a, Some(b)) if a == b => {}
                (Head::Deleted { .. }, None) => {}
                (_, got) => return Err(HistoryError::Inconsistent(format!("{p}: {h:?} -> {got:?}"))),
            }
        }
        if let Some(p) = new_heads.keys().find(|p| !self.heads.contains_key(*p)) {
            return Err(HistoryError::Inconsistent(format!("{p} would reappear")));
        }
        self.rewrite(keep, 0)
    }

    fn thin_plan(&self, now_ms: u64, r: &Retention, pinned: &BTreeSet<String>) -> Vec<Entry> {
        let mut seen: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        let mut buckets: std::collections::BTreeSet<(&str, u8, u64)> = std::collections::BTreeSet::new();
        let mut kept = vec![false; self.entries.len()];
        for (i, e) in self.entries.iter().enumerate().rev() {
            let age = now_ms.saturating_sub(e.ts_ms);
            let newest = seen.insert(e.path.as_str());
            let max_age = if is_note(&e.path) { r.note_max_age_ms } else { r.attachment_max_age_ms };
            kept[i] = if newest && matches!(self.heads.get(&e.path), Some(Head::Live { .. })) {
                true
            } else if max_age.is_some_and(|m| age > m) {
                false
            } else if matches!(e.reason, Reason::Delete | Reason::Rename) || age <= r.keep_all_ms {
                true
            } else if age <= r.keep_all_ms.saturating_add(r.hourly_for_ms) {
                buckets.insert((e.path.as_str(), 1, e.ts_ms / HOUR_MS))
            } else {
                buckets.insert((e.path.as_str(), 2, e.ts_ms / DAY_MS))
            };
        }
        // pinned bytes: a listed version if there is one, else the rename or
        // delete record that holds them
        if !pinned.is_empty() {
            let mut held: BTreeSet<(&str, &str)> = BTreeSet::new();
            for listed in [true, false] {
                for (i, e) in self.entries.iter().enumerate().rev() {
                    let Some(sha) = e.sha.as_deref().filter(|s| pinned.contains(*s)) else { continue };
                    if is_content(e) == listed && held.insert((e.path.as_str(), sha)) {
                        kept[i] = true;
                    }
                }
            }
        }
        // A rename away from a path, or a path's tombstone, is what keeps
        // that path gone on replay. While any earlier record of the path
        // survives (e.g. attachments outlive notes under max-age), the
        // newer rename/delete records after it must survive too, or the old
        // name would reappear and every later thin would be refused.
        // Re-adding a record can make its own path need its successors, so
        // iterate to a fixpoint (each pass only adds; bounded by len).
        loop {
            let mut added = false;
            let mut live_since: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
            for (i, e) in self.entries.iter().enumerate() {
                if kept[i] {
                    live_since.insert(e.path.as_str());
                    if let Some(from) = e.from.as_deref() {
                        if e.reason == Reason::Rename {
                            live_since.remove(from);
                        }
                    }
                    if e.reason == Reason::Delete {
                        live_since.remove(e.path.as_str());
                    }
                    continue;
                }
                let needed = match e.reason {
                    Reason::Rename => e.from.as_deref().is_some_and(|f| live_since.contains(f)),
                    Reason::Delete => live_since.contains(e.path.as_str()),
                    _ => false,
                };
                if needed {
                    kept[i] = true;
                    added = true;
                    live_since.insert(e.path.as_str());
                    if let Some(from) = e.from.as_deref() {
                        live_since.remove(from);
                    }
                    if e.reason == Reason::Delete {
                        live_since.remove(e.path.as_str());
                    }
                }
            }
            if !added {
                break;
            }
        }
        self.entries.iter().zip(kept).filter(|(_, k)| *k).map(|(e, _)| e.clone()).collect()
    }

    /// Erase ALL history ("Clear history"): every record dropped, every
    /// blob swept. Blob deletion is an unlink, not a secure wipe.
    pub fn purge_all(&mut self) -> Result<Rewrite, HistoryError> {
        self.rewrite(Vec::new(), 0)
    }

    /// Erase `path` from history: every record of it is dropped, a rename
    /// AWAY from it keeps the new path's bytes but forgets the old name
    /// (rewritten as `external`), then unreferenced blobs are deleted.
    /// Bytes survive only where another path/record holds identical
    /// content. Blob deletion is an unlink, not a secure wipe.
    pub fn purge_path(&mut self, path: &str) -> Result<Rewrite, HistoryError> {
        validate_path(path)?;
        let mut rewritten = 0;
        let mut keep = Vec::with_capacity(self.entries.len());
        for e in &self.entries {
            if e.path == path {
                continue;
            }
            let mut e = e.clone();
            if e.from.as_deref() == Some(path) {
                e.reason = Reason::External;
                e.from = None;
                rewritten += 1;
            }
            keep.push(e);
        }
        self.rewrite(keep, rewritten)
    }

    /// Erase the bytes of ONE record: a version is dropped (the path's
    /// head falls back to its previous record; the next capture re-reads
    /// disk), a tombstone loses its bytes but stays, a rename becomes a
    /// bytes-less tombstone of its old path.
    pub fn purge_version(&mut self, seq: u64) -> Result<Rewrite, HistoryError> {
        let i = self
            .entries
            .binary_search_by_key(&seq, |e| e.seq)
            .map_err(|_| HistoryError::NotFound(format!("seq {seq}")))?;
        let mut keep = self.entries.clone();
        let e = keep[i].clone();
        let rewritten = match e.reason {
            Reason::Delete if e.sha.is_none() => return Ok(Rewrite::default()),
            Reason::Delete => {
                keep[i].sha = None;
                keep[i].size = 0;
                1
            }
            Reason::Rename => {
                let from = e.from.clone().unwrap_or_default();
                keep[i] = Entry { seq, ts_ms: e.ts_ms, reason: Reason::Delete, sha: None, size: 0, path: from, from: None, by: None, made_for: None };
                1
            }
            _ => {
                let _dropped = keep.remove(i);
                0
            }
        };
        self.rewrite(keep, rewritten)
    }

    // ---- internals ---------------------------------------------------

    /// Atomically replace index.log with `keep` (temp + fsync + rename,
    /// so a crash leaves the old or the new journal, never a mix), then
    /// delete blobs no record references. Journal first, blobs second:
    /// a crash in between only leaves orphans for the next GC.
    fn rewrite(&mut self, keep: Vec<Entry>, rewritten: usize) -> Result<Rewrite, HistoryError> {
        let dropped = self.entries.len() - keep.len();
        if dropped > 0 || rewritten > 0 {
            let log_p = self.root.join("index.log");
            let tmp = self.root.join("index.log.tmp");
            let mut body = String::from(journal::HEADER);
            for e in &keep {
                body.push_str(&journal::encode(e));
            }
            {
                let mut f = fsx::create_private(&tmp)?;
                f.write_all(body.as_bytes())?;
                f.sync_all()?;
            }
            // The append handle is opened on the temp file BEFORE the rename
            // (it follows the inode): once the new journal is in place there
            // is no step left that can fail and leave appends going to the
            // replaced, unlinked journal.
            let next = fsx::append_private(&tmp)?;
            fs::rename(&tmp, &log_p)?;
            self.journal = next;
            self.heads = replay(&keep);
            self.entries = keep;
            // origin lines of dropped records go too (stale ones are ignored on
            // open anyway, see origins::load)
            origins::rewrite(&self.root, origins::FILE, &self.entries, |e| e.by.clone())?;
            origins::rewrite(&self.root, origins::COMMENTS, &self.entries, |e| e.made_for.as_ref().map(MadeFor::line))?;
        }
        // not durable -> do not collect blobs the old journal still names;
        // synced before EVERY sweep, also on a retry whose rewrite was a no-op
        // (an earlier rename may have landed without its dir sync)
        fsx::sync_dir(&self.root)?;
        let referenced: std::collections::BTreeSet<&str> = self.entries.iter().filter_map(|e| e.sha.as_deref()).collect();
        let blobs_removed = self.cas.sweep(|sha| referenced.contains(sha))?;
        Ok(Rewrite { dropped, rewritten, blobs_removed })
    }

    /// delete-then-create: newest recent tombstone on another, still
    /// deleted path with the same bytes.
    fn rename_source(&self, to: &str, sha: &str, now_ms: u64) -> Option<String> {
        let w = self.cfg.rename_window_ms;
        if w == 0 {
            return None;
        }
        let mut seen: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        for e in self.entries.iter().rev() {
            if e.ts_ms.saturating_add(w) < now_ms {
                break;
            }
            if !seen.insert(e.path.as_str()) {
                continue; // not the latest record of its path
            }
            if e.reason == Reason::Delete
                && e.path != to
                && e.sha.as_deref() == Some(sha)
                && matches!(self.heads.get(&e.path), Some(Head::Deleted { last }) if last.as_deref() == Some(sha))
            {
                return Some(e.path.clone());
            }
        }
        None
    }

    /// create-then-delete: newest recent create of these bytes on another
    /// path that did not exist before that create.
    fn rename_target(&self, from: &str, sha: &str, now_ms: u64) -> Option<String> {
        let w = self.cfg.rename_window_ms;
        if w == 0 {
            return None;
        }
        let mut seen: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        for (i, e) in self.entries.iter().enumerate().rev() {
            if e.ts_ms.saturating_add(w) < now_ms {
                break;
            }
            if !seen.insert(e.path.as_str()) {
                continue;
            }
            if matches!(e.reason, Reason::External | Reason::OwnSave)
                && e.path != from
                && e.sha.as_deref() == Some(sha)
                && matches!(self.heads.get(&e.path), Some(Head::Live { sha: h, .. }) if h == sha)
                && self.absent_before(i, &e.path)
            {
                return Some(e.path.clone());
            }
        }
        None
    }

    /// Was `path` absent (never seen, deleted, or renamed away) just
    /// before record `idx`?
    fn absent_before(&self, idx: usize, path: &str) -> bool {
        for e in self.entries[..idx].iter().rev() {
            if e.from.as_deref() == Some(path) {
                return true;
            }
            if e.path == path {
                return e.reason == Reason::Delete;
            }
        }
        true
    }

    fn capture(&mut self, path: &str, reason: Reason, now_ms: u64) -> Result<Outcome, HistoryError> {
        validate_path(path)?;
        match self.read_disk(path)? {
            Disk::Missing => Ok(Outcome::Missing),
            Disk::Skip(s) => Ok(Outcome::Skipped(s)),
            Disk::Bytes(b) => self.store_bytes(path, &b, reason, now_ms),
        }
    }

    fn store_bytes(&mut self, path: &str, b: &[u8], reason: Reason, now_ms: u64) -> Result<Outcome, HistoryError> {
        let sha = cas::sha_hex(b);
        if let Some(Head::Live { sha: h, .. }) = self.heads.get(path) {
            if *h == sha {
                // verify (and repair from `b`) the blob before calling it unchanged
                self.cas.put_with(b, self.batch.as_mut().map(|x| &mut x.sync))?;
                return Ok(Outcome::Unchanged);
            }
        }
        let put = self.cas.put_with(b, self.batch.as_mut().map(|x| &mut x.sync))?;
        debug_assert_eq!(put, sha);
        // delete-then-create order of a move: one rename record
        let creating = !matches!(self.heads.get(path), Some(Head::Live { .. }));
        if creating && !b.is_empty() && matches!(reason, Reason::External | Reason::OwnSave) {
            if let Some(from) = self.rename_source(path, &sha, now_ms) {
                let e = self.append(Reason::Rename, path, Some(sha), b.len() as u64, Some(from), now_ms)?;
                return Ok(Outcome::Stored(e));
            }
        }
        Ok(Outcome::Stored(self.append(reason, path, Some(sha), b.len() as u64, None, now_ms)?))
    }

    /// Anchored read (CodeRabbit #238: history 567): a symlinked parent or a
    /// file swapped while opening is "not a regular file", never followed.
    fn read_disk(&self, path: &str) -> Result<Disk, HistoryError> {
        match vfs::read_regular(&self.vault, path, self.cfg.max_file_bytes) {
            Ok(vfs::Found::Missing) => Ok(Disk::Missing),
            Ok(vfs::Found::NotRegular) => Ok(Disk::Skip(Skip::NotRegularFile)),
            Ok(vfs::Found::TooLarge(n)) => Ok(Disk::Skip(Skip::TooLarge(n))),
            Ok(vfs::Found::Bytes(b, _)) => Ok(Disk::Bytes(b)),
            Err(e) if e.kind() == io::ErrorKind::InvalidInput => Ok(Disk::Skip(Skip::NotRegularFile)),
            Err(e) => Err(e.into()),
        }
    }

    fn apply(&mut self, e: &Entry) {
        apply_head(&mut self.heads, e);
    }

    /// Journal one record (blob must already be stored) and fsync.
    fn append(
        &mut self,
        reason: Reason,
        path: &str,
        sha: Option<String>,
        size: u64,
        from: Option<String>,
        now_ms: u64,
    ) -> Result<Entry, HistoryError> {
        if self.poisoned {
            return Err(HistoryError::Io(io::Error::other(
                "history journal is in an unknown state after a failed write; reopen the store",
            )));
        }
        let (by, made_for) = (self.author.take(), self.made_for.take());
        if let (Some(b), Some(s)) = (by.as_deref(), sha.as_deref()) {
            // the origin line goes first: a journal line without one reads as the
            // app's own write, never the other way round
            origins::append(&self.root, origins::FILE, self.next_seq, s, b)?;
        }
        if let (Some(m), Some(s)) = (&made_for, sha.as_deref()) {
            origins::append(&self.root, origins::COMMENTS, self.next_seq, s, &m.line())?;
        }
        let e = Entry { seq: self.next_seq, ts_ms: now_ms, reason, sha, size, path: path.to_string(), from, by, made_for };
        if let Some(b) = self.batch.as_mut() {
            // group commit: the line is written (after the blobs are synced) by
            // commit_batch; the in-memory view moves now, so the next capture of
            // the batch dedups against this record exactly as it would on disk
            b.lines.push_str(&journal::encode(&e));
            self.apply(&e);
            self.next_seq += 1;
            self.entries.push(e.clone());
            return Ok(e);
        }
        let before = self.journal.metadata()?.len();
        let wrote = self
            .journal
            .write_all(journal::encode(&e).as_bytes())
            .and_then(|_| self.journal.sync_data());
        if let Err(err) = wrote {
            // A partial line followed by the next record would corrupt a line
            // in the middle of the journal (open refuses that): cut back to
            // the last complete record, or refuse every further append.
            if self.journal.set_len(before).and_then(|_| self.journal.sync_data()).is_err() {
                self.poisoned = true;
            }
            return Err(err.into());
        }
        self.apply(&e);
        self.next_seq += 1;
        self.entries.push(e.clone());
        Ok(e)
    }
}

/// The group commit's durability step (#701). Linux: ONE syncfs(2) on the
/// store's filesystem flushes every deferred blob and directory entry (all of
/// them live under the store root). Elsewhere, or if syncfs fails: each path
/// once, files with fsync, directories with [`fsx::sync_dir`].
fn sync_paths(root: &Path, mut paths: Vec<PathBuf>) -> io::Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let d = File::open(root)?;
        // SAFETY: syncfs only takes the fd, which `d` keeps open for the call
        if unsafe { libc::syncfs(d.as_raw_fd()) } == 0 {
            return Ok(());
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = root;
    paths.sort();
    paths.dedup();
    for p in &paths {
        if p.is_dir() {
            fsx::sync_dir(p)?;
        } else {
            // FlushFileBuffers (Windows) needs a writable handle
            fs::OpenOptions::new().write(true).open(p)?.sync_all()?;
        }
    }
    Ok(())
}

fn apply_head(heads: &mut BTreeMap<String, Head>, e: &Entry) {
    match e.reason {
        Reason::Delete => {
            heads.insert(e.path.clone(), Head::Deleted { last: e.sha.clone() });
        }
        _ => {
            if let Some(from) = &e.from {
                heads.remove(from);
            }
            if let Some(sha) = &e.sha {
                heads.insert(e.path.clone(), Head::Live { sha: sha.clone(), size: e.size });
            }
        }
    }
}

/// Heads after replaying `entries` from an empty store.
fn replay(entries: &[Entry]) -> BTreeMap<String, Head> {
    let mut h = BTreeMap::new();
    for e in entries {
        apply_head(&mut h, e);
    }
    h
}
