// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
//! `origin.log`: who wrote a journal record's bytes, when that is not the
//! user (today: `agent:<name>` for a direct agent write). A side file so
//! index.log keeps its version 1 grammar, which older builds read strictly.
//!
//! ```text
//! line = seq TAB sha TAB esc LF   ; esc as in journal.rs
//! ```
//!
//! A line applies only to the record with the same seq AND sha. Lines that
//! do not parse are skipped (the record then reads as the app's own write);
//! a torn final line is cut on open.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use super::journal::{escape, is_sha_hex, unescape};
use super::{fsx, Entry, HistoryError};

pub(crate) const FILE: &str = "origin.log";
const TMP: &str = "origin.log.tmp";

fn line(seq: u64, sha: &str, by: &str) -> String {
    format!("{seq}\t{sha}\t{}\n", escape(by))
}

/// seq -> (sha, by)
pub(crate) fn load(root: &Path) -> Result<BTreeMap<u64, (String, String)>, HistoryError> {
    let p = root.join(FILE);
    let raw = match fs::read(&p) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(e.into()),
    };
    let whole = raw.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    if whole < raw.len() {
        // torn final line from a crash: cut it so the next line starts clean
        let f = fs::OpenOptions::new().write(true).open(&p)?;
        f.set_len(whole as u64)?;
        f.sync_all()?;
    }
    let mut out = BTreeMap::new();
    for l in String::from_utf8_lossy(&raw[..whole]).lines() {
        let f: Vec<&str> = l.split('\t').collect();
        let [seq, sha, by] = f.as_slice() else { continue };
        let (Ok(seq), true, Ok(by)) = (seq.parse::<u64>(), is_sha_hex(sha), unescape(by)) else { continue };
        if !by.is_empty() {
            out.insert(seq, (sha.to_string(), by));
        }
    }
    Ok(out)
}

pub(crate) fn append(root: &Path, seq: u64, sha: &str, by: &str) -> Result<(), HistoryError> {
    let p = root.join(FILE);
    let created = !p.exists();
    let mut f = fsx::append_private(&p)?;
    f.write_all(line(seq, sha, by).as_bytes())?;
    f.sync_data()?;
    if created {
        fsx::sync_dir(root)?;
    }
    Ok(())
}

/// Keep the lines of `entries` only (after a thin / purge rewrote the journal).
pub(crate) fn rewrite(root: &Path, entries: &[Entry]) -> Result<(), HistoryError> {
    let p = root.join(FILE);
    if !p.exists() {
        return Ok(());
    }
    let mut body = String::new();
    for e in entries {
        if let (Some(by), Some(sha)) = (e.by.as_deref(), e.sha.as_deref()) {
            body.push_str(&line(e.seq, sha, by));
        }
    }
    let tmp = root.join(TMP);
    {
        let mut f = fsx::create_private(&tmp)?;
        f.write_all(body.as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, &p)?;
    Ok(())
}
