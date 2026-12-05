// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
//! Merge losers: sync's OWN keep of the losing side of a merge (threat
//! model D4), in the per-vault sync state dir — not in file history.
//!
//! File history (the File recovery core plugin, src-tauri/src/history/) is
//! develop's and stays as it is: it records what was ON DISK. A merge loser
//! never was (it is the other replica's version of a path), so sync keeps it
//! here instead (operator rule #238: sync adapts to file history, not vice
//! versa). The local side of every merge is in file history anyway: sync
//! records it (`record_external` / `snapshot_before_overwrite`) before the
//! merged bytes replace it.
//!
//! ```text
//! <state>/losers/              0700
//! <state>/losers/<sha256 hex>  the loser's bytes (0600), content-addressed
//! <state>/losers/index.jsonl   one {"ts_ms","path","sha","size"} per line
//! ```
//!
//! Idempotent per (path, bytes); a blob is written (tmp + fsync + rename +
//! dir fsync) before its index line, so a listed loser is always readable.
//! Nothing here is thinned automatically: the user lists them with
//! `opensidian-syncd losers`, prints one with `loser SHA`, and deletes the
//! directory when they like. A burn-and-move leaves them in the burned state
//! dir (`<state>.burned-<old vault id>/losers/`).

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// One kept loser (one index line).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub ts_ms: i64,
    pub path: String,
    pub sha: String,
    pub size: u64,
}

pub fn dir(state: &Path) -> PathBuf {
    state.join("losers")
}

fn sha_hex(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

fn is_sha_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

fn bad(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}

fn mkdir_private(d: &Path) -> io::Result<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        b.mode(0o700);
    }
    b.create(d)
}

fn open_private(o: &mut fs::OpenOptions) -> &mut fs::OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        o.mode(0o600);
    }
    o
}

/// Keep `bytes` as the losing side of a merge on `path` (vault-relative).
/// `Ok(true)` = newly kept, `Ok(false)` = this (path, bytes) was kept
/// already (a missing or damaged blob is rewritten). An `Err` must abort
/// the sync pass before the merged head is installed.
pub fn keep(state: &Path, path: &str, bytes: &[u8], now_ms: i64) -> io::Result<bool> {
    crate::history::validate_path(path).map_err(|e| bad(format!("merge loser {path}: {e}")))?;
    let d = dir(state);
    mkdir_private(&d)?;
    let sha = sha_hex(bytes);
    let blob = d.join(&sha);
    let intact = fs::read(&blob).map(|b| sha_hex(&b) == sha).unwrap_or(false);
    if !intact {
        let tmp = d.join(format!(".tmp-{sha}-{}", std::process::id()));
        let _ = fs::remove_file(&tmp);
        let mut f = open_private(fs::OpenOptions::new().write(true).create_new(true)).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, &blob)?;
        fs::File::open(&d)?.sync_all()?;
    }
    let idx = d.join("index.jsonl");
    let raw = match fs::read(&idx) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => vec![],
        Err(e) => return Err(e),
    };
    if parse(&raw).iter().any(|k| k.path == path && k.sha == sha) {
        return Ok(false);
    }
    let rec = Kept { ts_ms: now_ms, path: path.to_string(), sha, size: bytes.len() as u64 };
    // a torn last line (crash mid-append) is closed first, so it cannot
    // swallow this record
    let mut line = if raw.last().is_some_and(|&c| c != b'\n') { vec![b'\n'] } else { vec![] };
    line.extend(serde_json::to_vec(&rec).map_err(io::Error::other)?);
    line.push(b'\n');
    let mut f = open_private(fs::OpenOptions::new().create(true).append(true)).open(&idx)?;
    f.write_all(&line)?;
    f.sync_all()?;
    Ok(true)
}

/// Every kept loser, oldest first. No dir = none. A torn last line (crash
/// mid-append) is skipped; its blob is re-listed by the next `keep`.
pub fn list(state: &Path) -> io::Result<Vec<Kept>> {
    let b = match fs::read(dir(state).join("index.jsonl")) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e),
    };
    Ok(parse(&b))
}

fn parse(b: &[u8]) -> Vec<Kept> {
    b.split(|&c| c == b'\n').filter_map(|l| serde_json::from_slice::<Kept>(l).ok()).collect()
}

/// The bytes of the loser with this sha (verified against it).
pub fn read(state: &Path, sha: &str) -> io::Result<Vec<u8>> {
    if !is_sha_hex(sha) {
        return Err(bad(format!("not a sha256 hex: {sha}")));
    }
    let b = fs::read(dir(state).join(sha))?;
    if sha_hex(&b) != sha {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("loser {sha}: blob damaged")));
    }
    Ok(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("syncd-losers-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_loser_is_kept_once_and_readable() {
        let s = tmp("keep");
        assert!(list(&s).unwrap().is_empty());
        assert!(keep(&s, "n.md", b"remote loser\n", 2_000).unwrap());
        assert!(!keep(&s, "n.md", b"remote loser\n", 3_000).unwrap(), "idempotent per (path, bytes)");
        assert!(keep(&s, "other.md", b"remote loser\n", 3_000).unwrap(), "same bytes, other path: listed");
        let l = list(&s).unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!((l[0].path.as_str(), l[0].ts_ms, l[0].size), ("n.md", 2_000, 13));
        assert_eq!(read(&s, &l[0].sha).unwrap(), b"remote loser\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(fs::metadata(dir(&s)).unwrap().permissions().mode() & 0o777, 0o700);
            assert_eq!(fs::metadata(dir(&s).join(&l[0].sha)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = fs::remove_dir_all(&s);
    }

    #[test]
    fn a_damaged_blob_is_repaired_and_refused_on_read() {
        let s = tmp("repair");
        keep(&s, "n.md", b"x", 1).unwrap();
        let sha = list(&s).unwrap()[0].sha.clone();
        fs::write(dir(&s).join(&sha), b"y").unwrap();
        assert!(read(&s, &sha).is_err(), "a damaged blob is never returned as the loser");
        assert!(!keep(&s, "n.md", b"x", 2).unwrap());
        assert_eq!(read(&s, &sha).unwrap(), b"x", "keep rewrote the blob");
        let _ = fs::remove_dir_all(&s);
    }

    #[test]
    fn a_torn_index_line_does_not_swallow_the_next_record() {
        let s = tmp("torn");
        keep(&s, "a.md", b"a", 1).unwrap();
        let mut f = fs::OpenOptions::new().append(true).open(dir(&s).join("index.jsonl")).unwrap();
        f.write_all(b"{\"ts_ms\":2,\"pa").unwrap();
        drop(f);
        assert!(keep(&s, "b.md", b"b", 3).unwrap());
        let l = list(&s).unwrap();
        assert_eq!(l.iter().map(|k| k.path.as_str()).collect::<Vec<_>>(), ["a.md", "b.md"]);
        let _ = fs::remove_dir_all(&s);
    }

    #[test]
    fn bad_paths_and_shas_are_refused() {
        let s = tmp("bad");
        assert!(keep(&s, "../x.md", b"x", 1).is_err());
        assert!(read(&s, "../../etc/passwd").is_err());
        let _ = fs::remove_dir_all(&s);
    }
}
