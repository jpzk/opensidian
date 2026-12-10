// SPDX-License-Identifier: GPL-3.0-or-later
//! The seam between the pure core and the app.
//!
//! The core never touches the file system, the index, the GUI or the clock
//! directly: it asks a [`Host`]. The app implements `Host` on top of its
//! existing functions (vaultfs for I/O, index.rs for search and backlinks,
//! File recovery for snapshots, an `agent:intent` emit for `ui_show`).
//! [`MemHost`] is an in-memory implementation for tests and examples.
//!
//! Every path handed to a `Host` has already passed
//! [`crate::paths::VaultPath::parse`] and the policy's folder scope.

use std::collections::BTreeMap;
use std::fmt;

use serde_json::{json, Value};

use crate::paths::VaultPath;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostError {
    NotFound(String),
    AlreadyExists(String),
    Refused(String),
    Io(String),
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HostError::NotFound(p) => write!(f, "not found: {p}"),
            HostError::AlreadyExists(p) => write!(f, "already exists: {p}"),
            HostError::Refused(m) => write!(f, "refused: {m}"),
            HostError::Io(m) => write!(f, "i/o error: {m}"),
        }
    }
}

impl std::error::Error for HostError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Note,
    Canvas,
    Folder,
    Other,
}

impl EntryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EntryKind::Note => "note",
            EntryKind::Canvas => "canvas",
            EntryKind::Folder => "folder",
            EntryKind::Other => "other",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: VaultPath,
    pub kind: EntryKind,
    /// size in bytes (0 for folders)
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub path: VaultPath,
    /// matching snippets with their code-point offset into the note
    pub snippets: Vec<(usize, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchPage {
    pub hits: Vec<SearchHit>,
    pub next_cursor: Option<String>,
    /// false while the index is still warming (§12.2: never a silently
    /// partial list)
    pub complete: bool,
}

pub struct SearchQuery<'a> {
    pub query: &'a str,
    pub tag: Option<&'a str>,
    pub path_prefix: Option<&'a VaultPath>,
    pub limit: usize,
    pub cursor: Option<&'a str>,
}

/// Everything the core needs from the app.
pub trait Host {
    /// Milliseconds since the Unix epoch (injected so tests control time).
    fn now_ms(&self) -> u64;

    /// UTF-8 text of a note or canvas file.
    fn read_text(&self, path: &VaultPath) -> Result<String, HostError>;

    /// Replace an existing file. The app takes a File recovery snapshot
    /// first and writes through vaultfs.
    fn write_text(&mut self, path: &VaultPath, text: &str) -> Result<(), HostError>;

    /// Create a new file; fails if it exists.
    fn create_text(&mut self, path: &VaultPath, text: &str) -> Result<(), HostError>;

    fn exists(&self, path: &VaultPath) -> bool;

    /// Direct children of a folder (root = `VaultPath::root()`).
    fn list(&self, dir: &VaultPath) -> Result<Vec<Entry>, HostError>;

    /// Every note and canvas in the vault (for link resolution).
    fn all_files(&self) -> Vec<VaultPath>;

    /// Full-text search through the app's index.
    fn search(&self, q: &SearchQuery<'_>) -> SearchPage;

    /// Notes linking to `path` (from the app's index).
    fn backlinks(&self, path: &VaultPath) -> Vec<VaultPath>;

    /// `workspace_state` payload: active note, tabs, selection, viewport.
    fn workspace_state(&self) -> Value;

    /// Ask the GUI to show something (§12.3 `ui_show`); the app paces it.
    fn ui_show(&mut self, request: &Value) -> Result<Value, HostError>;

    /// Run an allowlisted command-palette command.
    fn run_command(&mut self, id: &str) -> Result<Value, HostError>;
}

/// In-memory host: a map of path -> text, a settable clock and a log of
/// GUI requests. Folders are implied by file paths.
#[derive(Debug, Default, Clone)]
pub struct MemHost {
    pub files: BTreeMap<VaultPath, String>,
    pub clock_ms: u64,
    pub ui_log: Vec<Value>,
    pub command_log: Vec<String>,
    pub index_complete: bool,
    pub workspace: Value,
}

impl MemHost {
    pub fn new() -> MemHost {
        MemHost {
            clock_ms: 1_800_000_000_000,
            index_complete: true,
            workspace: json!({"active": null, "tabs": []}),
            ..Default::default()
        }
    }

    /// Builder helper: add a file (panics on an invalid path; tests only).
    pub fn with(mut self, path: &str, text: &str) -> MemHost {
        self.files
            .insert(VaultPath::parse(path).expect("valid test path"), text.to_string());
        self
    }

    pub fn advance(&mut self, ms: u64) {
        self.clock_ms += ms;
    }

    pub fn text(&self, path: &str) -> Option<&str> {
        self.files
            .get(&VaultPath::parse(path).ok()?)
            .map(|s| s.as_str())
    }
}

fn kind_of(p: &VaultPath) -> EntryKind {
    match p.extension() {
        Some(e) if e.eq_ignore_ascii_case("md") => EntryKind::Note,
        Some(e) if e.eq_ignore_ascii_case("canvas") => EntryKind::Canvas,
        _ => EntryKind::Other,
    }
}

impl Host for MemHost {
    fn now_ms(&self) -> u64 {
        self.clock_ms
    }

    fn read_text(&self, path: &VaultPath) -> Result<String, HostError> {
        self.files
            .get(path)
            .cloned()
            .ok_or_else(|| HostError::NotFound(path.as_string()))
    }

    fn write_text(&mut self, path: &VaultPath, text: &str) -> Result<(), HostError> {
        match self.files.get_mut(path) {
            Some(t) => {
                *t = text.to_string();
                Ok(())
            }
            None => Err(HostError::NotFound(path.as_string())),
        }
    }

    fn create_text(&mut self, path: &VaultPath, text: &str) -> Result<(), HostError> {
        if self.exists(path) {
            return Err(HostError::AlreadyExists(path.as_string()));
        }
        self.files.insert(path.clone(), text.to_string());
        Ok(())
    }

    fn exists(&self, path: &VaultPath) -> bool {
        self.files.contains_key(path)
            || self.files.keys().any(|k| k.starts_with(path) && k != path)
    }

    fn list(&self, dir: &VaultPath) -> Result<Vec<Entry>, HostError> {
        if !dir.is_root() && !self.files.keys().any(|k| k.starts_with(dir) && k != dir) {
            return Err(HostError::NotFound(dir.as_string()));
        }
        let depth = dir.components().len();
        let mut out: BTreeMap<VaultPath, Entry> = BTreeMap::new();
        for (k, v) in &self.files {
            if !k.starts_with(dir) || k.components().len() <= depth {
                continue;
            }
            let comps = &k.components()[..=depth];
            let child = VaultPath::parse(&comps.join("/")).expect("stored paths are valid");
            if k.components().len() == depth + 1 {
                out.insert(
                    child.clone(),
                    Entry { kind: kind_of(&child), path: child, size: v.len() as u64 },
                );
            } else {
                out.entry(child.clone())
                    .or_insert(Entry { path: child, kind: EntryKind::Folder, size: 0 });
            }
        }
        Ok(out.into_values().collect())
    }

    fn all_files(&self) -> Vec<VaultPath> {
        self.files.keys().cloned().collect()
    }

    fn search(&self, q: &SearchQuery<'_>) -> SearchPage {
        let needle = q.query.to_lowercase();
        let skip: usize = q.cursor.and_then(|c| c.parse().ok()).unwrap_or(0);
        let mut hits = Vec::new();
        for (k, v) in &self.files {
            if let Some(pre) = q.path_prefix {
                if !k.starts_with(pre) {
                    continue;
                }
            }
            if let Some(tag) = q.tag {
                let t = format!("#{}", tag.trim_start_matches('#'));
                if !v.contains(&t) {
                    continue;
                }
            }
            let lower = v.to_lowercase();
            if !needle.is_empty() && !lower.contains(&needle) {
                continue;
            }
            let mut snippets = Vec::new();
            if !needle.is_empty() {
                for (bi, _) in lower.match_indices(&needle).take(10) {
                    // lower-casing can change byte lengths; fall back to 0
                    let cp = lower.get(..bi).map(|s| s.chars().count()).unwrap_or(0);
                    let line = v.lines().find(|l| l.to_lowercase().contains(&needle)).unwrap_or("");
                    snippets.push((cp, line.chars().take(120).collect()));
                }
            }
            hits.push(SearchHit { path: k.clone(), snippets });
        }
        let total = hits.len();
        let hits: Vec<SearchHit> = hits.into_iter().skip(skip).take(q.limit).collect();
        let next = if skip + hits.len() < total { Some((skip + hits.len()).to_string()) } else { None };
        SearchPage { hits, next_cursor: next, complete: self.index_complete }
    }

    fn backlinks(&self, path: &VaultPath) -> Vec<VaultPath> {
        let stem = path.stem().unwrap_or("").to_string();
        self.files
            .iter()
            .filter(|(k, v)| *k != path && v.contains(&format!("[[{stem}")))
            .map(|(k, _)| k.clone())
            .collect()
    }

    fn workspace_state(&self) -> Value {
        self.workspace.clone()
    }

    fn ui_show(&mut self, request: &Value) -> Result<Value, HostError> {
        self.ui_log.push(request.clone());
        Ok(json!({"shown": true}))
    }

    fn run_command(&mut self, id: &str) -> Result<Value, HostError> {
        self.command_log.push(id.to_string());
        Ok(json!({"ran": id}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vp(s: &str) -> VaultPath {
        VaultPath::parse(s).unwrap()
    }

    fn host() -> MemHost {
        MemHost::new()
            .with("a.md", "Hello #tag world\nsecond line")
            .with("dir/b.md", "links to [[a]]")
            .with("dir/sub/c.canvas", "{}")
    }

    #[test]
    fn read_write_create() {
        let mut h = host();
        assert_eq!(h.read_text(&vp("a.md")).unwrap(), "Hello #tag world\nsecond line");
        h.write_text(&vp("a.md"), "new").unwrap();
        assert_eq!(h.text("a.md"), Some("new"));
        assert!(matches!(h.write_text(&vp("zz.md"), "x"), Err(HostError::NotFound(_))));
        assert!(matches!(h.create_text(&vp("a.md"), "x"), Err(HostError::AlreadyExists(_))));
        h.create_text(&vp("n.md"), "x").unwrap();
        assert!(h.exists(&vp("n.md")));
        assert!(h.exists(&vp("dir")));
    }

    #[test]
    fn list_children_and_folders() {
        let h = host();
        let root = h.list(&VaultPath::root()).unwrap();
        let names: Vec<_> = root.iter().map(|e| (e.path.as_string(), e.kind)).collect();
        assert_eq!(
            names,
            vec![("a.md".into(), EntryKind::Note), ("dir".into(), EntryKind::Folder)]
        );
        let d = h.list(&vp("dir")).unwrap();
        assert_eq!(d.len(), 2);
        assert_eq!(d[1].kind, EntryKind::Folder);
        assert_eq!(h.list(&vp("dir/sub")).unwrap()[0].kind, EntryKind::Canvas);
        assert!(h.list(&vp("nope")).is_err());
    }

    #[test]
    fn search_tag_prefix_cursor() {
        let h = host();
        let q = SearchQuery { query: "world", tag: None, path_prefix: None, limit: 10, cursor: None };
        let r = h.search(&q);
        assert_eq!(r.hits.len(), 1);
        assert_eq!(r.hits[0].snippets[0].0, 11);
        assert!(r.complete);
        let pre = vp("dir");
        let q = SearchQuery { query: "", tag: None, path_prefix: Some(&pre), limit: 1, cursor: None };
        let r = h.search(&q);
        assert_eq!(r.hits.len(), 1);
        assert_eq!(r.next_cursor.as_deref(), Some("1"));
        let q = SearchQuery { query: "", tag: Some("tag"), path_prefix: None, limit: 10, cursor: None };
        assert_eq!(h.search(&q).hits.len(), 1);
    }

    #[test]
    fn backlinks_clock_ui() {
        let mut h = host();
        assert_eq!(h.backlinks(&vp("a.md")), vec![vp("dir/b.md")]);
        let t = h.now_ms();
        h.advance(5);
        assert_eq!(h.now_ms(), t + 5);
        h.ui_show(&json!({"view": "note"})).unwrap();
        h.run_command("editor:toggle-bold").unwrap();
        assert_eq!(h.ui_log.len(), 1);
        assert_eq!(h.command_log, vec!["editor:toggle-bold".to_string()]);
    }
}
