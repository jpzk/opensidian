// SPDX-License-Identifier: GPL-3.0-or-later
//! Which versions of notes the open comment threads stand on. File history
//! keeps them past its retention setting ("History length"), because the scope
//! of a comment is found through the version it was written on.
//!
//! Nothing about this is stored: the comment files say it, and they are read
//! when the retention runs. So resolving or deleting a thread releases its
//! versions by itself, also when that happened on another device or by hand.

use super::file::CommentFile;
use super::folder::Folder;
use super::store::{Store, StoreError};
use super::thread::{self, Parent};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;

const PREFIX: &str = "sha256:";

/// The value of `base` for a version with this content hash.
pub fn base_of(sha: &str) -> String {
    format!("{PREFIX}{sha}")
}

/// The content hash in a `base` property. `None` for anything else: the value
/// comes from a file anybody may have written.
pub fn sha_of(base: &str) -> Option<&str> {
    let s = base.trim().strip_prefix(PREFIX)?;
    (s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then_some(s)
}

/// Content hashes of the versions that messages of open threads stand on, for
/// the vault at `root`. No comment folder = none.
///
/// An error means "not known": the caller must not drop versions then. It is
/// only returned for a real read error. A comment folder that is a link or a
/// file holds no comments, and a file that cannot be parsed has no `base`.
pub fn open_bases(root: &Path) -> io::Result<BTreeSet<String>> {
    let store = Store::new(root, Folder::load(root));
    let ids = match store.ids() {
        Ok(v) => v,
        Err(e) => return skip(e).map(|()| BTreeSet::new()),
    };
    let mut msgs = BTreeMap::new();
    // (base, resolved) of each message
    let mut info: BTreeMap<String, (Option<String>, bool)> = BTreeMap::new();
    for id in ids {
        match store.read(&id) {
            Ok(c) => {
                msgs.insert(id.clone(), Parent::of(&c));
                info.insert(id, facts(&c));
            }
            Err(e) => skip(e)?,
        }
    }
    let mut out = BTreeSet::new();
    for t in thread::threads(&msgs) {
        if info.get(&t.root).is_some_and(|(_, resolved)| *resolved) {
            continue;
        }
        for id in std::iter::once(&t.root).chain(&t.replies) {
            out.extend(info.get(id).and_then(|(b, _)| b.clone()));
        }
    }
    Ok(out)
}

fn facts(c: &CommentFile) -> (Option<String>, bool) {
    (c.base().as_deref().and_then(sha_of).map(str::to_string), c.resolved())
}

/// Only an error that says nothing about the content is passed on.
fn skip(e: StoreError) -> io::Result<()> {
    match e {
        // refused by vaultfs itself (a link, not a folder), not by the system
        StoreError::Io(e) if e.kind() == io::ErrorKind::PermissionDenied && e.raw_os_error().is_none() => Ok(()),
        StoreError::Io(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        StoreError::Io(e) => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
#[path = "pins_tests.rs"]
mod tests;
