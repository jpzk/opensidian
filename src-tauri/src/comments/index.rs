// SPDX-License-Identifier: GPL-3.0-or-later
//! Which comment files the vault has and which note each one names, in memory.
//!
//! The vault index ([`crate::index::Index`]) owns one of these next to its
//! notes. A file is in one of the two, never in both, and everything that reads
//! the notes (search, graph, backlinks, tags, properties, link rewriting) does
//! not see comment files by construction. The vault index also answers which
//! note a comment is on, because that depends on which notes there are.
//!
//! Names are those of the vault index: vault-relative, without `.md`.

use super::file::{self, CommentFile};
use super::id;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

/// Can `name` be a comment file? Cheap: it is asked for every note.
pub fn has_comment_name(name: &str) -> bool {
    let leaf = name.rsplit('/').next().unwrap_or(name);
    if leaf.is_ascii() { leaf.len() == 10 && id::is_id(&leaf.to_ascii_lowercase()) } else { id::names_comment(&id::file_name(leaf)) }
}

/// Is the file `name` with this content a comment? Wherever it is: after the
/// folder setting changed, the old files must not turn up in search either.
/// The content decides too, so a normal note called `c-standard` stays one.
pub fn is_comment_file(name: &str, content: &str) -> bool {
    has_comment_name(name) && file::is_comment_text(content)
}

#[derive(Debug, Clone)]
struct Entry {
    text: Arc<str>,
    /// names of the notes its `note` can mean, most likely first
    notes: Vec<String>,
}

#[derive(Debug, Default)]
pub struct CommentIndex {
    files: BTreeMap<String, Entry>,
    /// name in `Entry::notes` -> comment files
    by_note: HashMap<String, BTreeSet<String>>,
}

impl CommentIndex {
    pub fn put(&mut self, name: &str, text: Arc<str>) {
        self.remove(name);
        let notes: Vec<String> = CommentFile::parse(text.as_bytes())
            .map(|c| c.note_paths())
            .unwrap_or_default()
            .iter()
            // not `.MD`: that is a file and no note, and `a` would be the other file `a.md`
            .filter_map(|p| p.strip_suffix(".md").map(str::to_string))
            .collect();
        for n in &notes {
            self.by_note.entry(n.clone()).or_default().insert(name.to_string());
        }
        self.files.insert(name.to_string(), Entry { text, notes });
    }

    /// The text it had, `None` if there is no such comment file.
    pub fn remove(&mut self, name: &str) -> Option<Arc<str>> {
        let e = self.files.remove(name)?;
        for n in &e.notes {
            if let Some(s) = self.by_note.get_mut(n) {
                s.remove(name);
                if s.is_empty() {
                    self.by_note.remove(n);
                }
            }
        }
        Some(e.text)
    }

    pub fn text(&self, name: &str) -> Option<&Arc<str>> {
        self.files.get(name).map(|e| &e.text)
    }

    /// Every comment file, sorted.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }

    /// Notes that are named by a comment, whether they are there or not.
    pub fn notes(&self) -> impl Iterator<Item = &str> {
        self.by_note.keys().map(String::as_str)
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The notes `name` can mean, most likely first.
    pub(crate) fn notes_named_by(&self, name: &str) -> &[String] {
        self.files.get(name).map(|e| e.notes.as_slice()).unwrap_or(&[])
    }

    /// Comment files that may mean `note`, sorted.
    pub(crate) fn naming(&self, note: &str) -> impl Iterator<Item = &str> {
        self.by_note.get(note).into_iter().flatten().map(String::as_str)
    }
}

#[cfg(test)]
#[path = "index_tests.rs"]
mod tests;
