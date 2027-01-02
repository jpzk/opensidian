// SPDX-License-Identifier: GPL-3.0-or-later
//! The background pass over the comments of one note: where is each scope now,
//! and which stored hints are out of date. It runs when a note is opened and
//! after its text was saved, never as part of the save.
//!
//! A hint is written only if it differs, so an edit away from every scope and
//! the text around it writes no comment file.

use super::file::{CommentFile, Scope};
use super::resolve::{describe, resolve, search_budget, Base, Located, State};
use super::store::{Store, StoreError};
use super::units::NoteText;
use std::collections::HashMap;

/// The version a comment was made on.
enum Version {
    /// not in the file history of this device
    Unknown,
    Known(Box<Base>),
    /// it is there, but comparing it with the current text took too long
    TooSlow,
}

/// Where each of `files` is in `now`, in the same order. `version` gives the
/// bytes of the note version with this `base` value; it is asked once for each.
pub fn locate_all<'a>(now: &NoteText, files: impl IntoIterator<Item = &'a CommentFile>, version: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> Vec<Located> {
    let mut versions: HashMap<String, Version> = HashMap::new();
    let mut out = Vec::new();
    for c in files {
        let scope = c.scope();
        let mut slow = false;
        let mut base = None;
        // without a range in that version there is nothing to look up in it
        if let (Some(Scope { base_range: Some(_), .. }), Some(b)) = (&scope, c.base()) {
            let v = versions.entry(b).or_insert_with_key(|b| match version(b).as_deref().and_then(NoteText::from_bytes) {
                None => Version::Unknown,
                Some(old) => Base::new(old, now, &mut search_budget()).map_or(Version::TooSlow, |b| Version::Known(Box::new(b))),
            });
            match v {
                Version::Known(b) => base = Some(&**b),
                Version::TooSlow => slow = true,
                Version::Unknown => {}
            }
        }
        let mut l = resolve(now, base, scope.as_ref(), c.quote().as_deref(), &mut search_budget());
        if slow && l.state == State::Orphaned {
            // the better way to look was not used, so nothing is known yet
            l.state = State::NotLocated;
        }
        out.push(l);
    }
    out
}

/// The hints to store for `c`, found at `at`. `None`: the stored ones are right,
/// or this file has none to write (whole note, reply, newer version, not found).
pub fn new_hints(now: &NoteText, c: &CommentFile, at: &Located) -> Option<Scope> {
    let old = c.scope()?;
    if c.read_only() {
        return None;
    }
    let (mut s, _) = describe(now, at.range.as_ref()?)?;
    s.base_range = old.base_range;
    (s != old).then_some(s)
}

/// Write the hints that are out of date. Returns one result per file that needed
/// it (`true` = written). A comment that
/// was attached to another passage in the meantime is left alone.
pub fn save_hints<'a>(store: &Store, now: &NoteText, found: impl IntoIterator<Item = (&'a str, &'a CommentFile, &'a Located)>) -> Vec<(String, Result<bool, StoreError>)> {
    let mut out = Vec::new();
    for (id, c, at) in found {
        let Some(s) = new_hints(now, c, at) else { continue };
        let seen = c.scope();
        let r = store.change(id, |f| {
            if f.scope() == seen {
                f.set_scope_hints(&s)?;
            }
            Ok(())
        });
        out.push((id.to_string(), r));
    }
    out
}

#[cfg(test)]
#[path = "refresh_tests.rs"]
mod tests;
