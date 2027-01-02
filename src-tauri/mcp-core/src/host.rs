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

use crate::comments::{self, Anchor, Sees};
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

/// What a vault change did (`vault_changes`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeKind {
    Created,
    Modified,
    Deleted,
    /// moved here from the given path
    Moved(VaultPath),
}

impl ChangeKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ChangeKind::Created => "created",
            ChangeKind::Modified => "modified",
            ChangeKind::Deleted => "deleted",
            ChangeKind::Moved(_) => "moved",
        }
    }
}

/// One entry of the app's change feed (File recovery history plus the
/// watcher). The core turns `old_text`/`new_text` into a character diff
/// and labels it with provenance.
#[derive(Debug, Clone, PartialEq)]
pub struct ChangeRecord {
    /// strictly increasing per vault; cursors are built from it
    pub seq: u64,
    pub path: VaultPath,
    pub kind: ChangeKind,
    pub at_ms: u64,
    /// text before (None for created files or binary content)
    pub old_text: Option<String>,
    /// text after (None for deleted files or binary content)
    pub new_text: Option<String>,
    /// who the app knows made it: "user" for edits in the editor,
    /// "external" for the watcher, "agent:<name>" for a direct write of an
    /// agent session; None when the core wrote it (the core
    /// then reports its own provenance)
    pub origin: Option<String>,
}

/// A request for the GUI. Typed on purpose: the app maps each variant to
/// a fixed action and never evaluates text it received from an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiIntent {
    Note { path: VaultPath, from: Option<usize>, to: Option<usize>, split: bool },
    Canvas { path: VaultPath, node_ids: Vec<String>, split: bool },
    Search { query: String },
    Graph,
    LocalGraph { path: VaultPath },
}

impl UiIntent {
    pub fn view(&self) -> &'static str {
        match self {
            UiIntent::Note { .. } => "note",
            UiIntent::Canvas { .. } => "canvas",
            UiIntent::Search { .. } => "search",
            UiIntent::Graph => "graph",
            UiIntent::LocalGraph { .. } => "local_graph",
        }
    }

    /// Payload of the app's `agent:intent` event: plain data, no markup.
    pub fn to_json(&self) -> Value {
        match self {
            UiIntent::Note { path, from, to, split } => {
                json!({"view": "note", "path": path.as_string(), "from": from, "to": to, "split": split})
            }
            UiIntent::Canvas { path, node_ids, split } => {
                json!({"view": "canvas", "path": path.as_string(), "node_ids": node_ids, "split": split})
            }
            UiIntent::Search { query } => json!({"view": "search", "query": query}),
            UiIntent::Graph => json!({"view": "graph"}),
            UiIntent::LocalGraph { path } => json!({"view": "local_graph", "path": path.as_string()}),
        }
    }
}

/// What the GUI did with a [`UiIntent`] (§7 pacing: it may defer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiOutcome {
    pub shown: bool,
    pub deferred_reason: Option<String>,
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

    /// Replace an existing file only if its current content hash is
    /// `expected_hash` (compare and swap). The app does this under the
    /// file's write lock; the default reads, compares and writes.
    fn write_text_if(&mut self, path: &VaultPath, expected_hash: &str, text: &str) -> Result<(), HostError> {
        let current = self.read_text(path)?;
        let actual = crate::hunks::content_hash(&current);
        if !actual.eq_ignore_ascii_case(expected_hash.trim()) {
            return Err(HostError::Refused(format!(
                "{} changed since base_hash (now {actual}); read it again",
                path.as_string()
            )));
        }
        self.write_text(path, text)
    }

    /// [`Host::write_text_if`] for a change made for the comment `comment` (#781), whose
    /// note is `path`. The app links the two, so the user finds the change in the thread.
    fn write_for_comment(&mut self, path: &VaultPath, expected_hash: &str, text: &str, _comment: &str) -> Result<(), HostError> {
        self.write_text_if(path, expected_hash, text)
    }

    /// Create a new file; fails if it exists.
    fn create_text(&mut self, path: &VaultPath, text: &str) -> Result<(), HostError>;

    /// File recovery hook: keep `text` of `path` as a restorable snapshot
    /// before the core replaces it with a direct agent edit. An error refuses the
    /// edit: the core writes only after this returned Ok.
    fn snapshot(&mut self, path: &VaultPath, text: &str) -> Result<(), HostError>;

    fn exists(&self, path: &VaultPath) -> bool;

    /// Direct children of a folder (root = `VaultPath::root()`).
    fn list(&self, dir: &VaultPath) -> Result<Vec<Entry>, HostError>;

    /// Every note and canvas in the vault (for link resolution).
    fn all_files(&self) -> Vec<VaultPath>;

    /// False while the app's index is still warming: list, link and
    /// problem results then say `complete: false`.
    fn index_complete(&self) -> bool;

    /// Full-text search through the app's index.
    fn search(&self, q: &SearchQuery<'_>) -> SearchPage;

    /// Notes linking to `path` (from the app's index).
    fn backlinks(&self, path: &VaultPath) -> Vec<VaultPath>;

    /// Changes with `seq > after`, oldest first, at most `limit`. Returns
    /// the records and the newest seq the feed has (a fresh cursor).
    fn changes(&self, after: u64, limit: usize) -> (Vec<ChangeRecord>, u64);

    /// `workspace_state` payload: active note, tabs, selection, viewport.
    fn workspace_state(&self) -> Value;

    /// Ask the GUI to show something (§12.3 `ui_show`); the app paces it.
    fn ui_show(&mut self, intent: &UiIntent) -> Result<UiOutcome, HostError>;

    /// Run an allowlisted command-palette command.
    fn run_command(&mut self, id: &str) -> Result<Value, HostError>;

    /// Number of "Send to agent" items waiting for `session`.
    fn inbox_len(&self, session: &str) -> usize;

    /// Remove and return the "Send to agent" items for `session`.
    fn take_inbox(&mut self, session: &str) -> Vec<Value>;

    /// Block until something may have arrived for the agent (an inbox
    /// item or a proposal outcome) or `max_ms` passed, whichever is first.
    /// The app waits on a condition variable; the test host advances its
    /// clock instead of sleeping.
    fn wait(&mut self, max_ms: u64);

    // ---- comments (#781). `sees` = the notes this agent may know of ----

    /// The comments on `note` (without the text the passages have now), and
    /// the content hash of the note.
    fn comment_list(&self, _note: &VaultPath, _sees: Sees<'_>) -> Result<(String, Vec<comments::Thread>), HostError> {
        Err(no_comments())
    }

    /// The whole thread the message `id` is in.
    fn comment_read(&self, _id: &str, _sees: Sees<'_>) -> Result<comments::Thread, HostError> {
        Err(no_comments())
    }

    /// A new comment; `anchor` None = on the whole note. Refused if the note is
    /// not the text with `base_hash`.
    fn comment_add(&mut self, _note: &VaultPath, _base_hash: &str, _anchor: Option<&Anchor<'_>>, _text: &str, _sees: Sees<'_>) -> Result<comments::Written, HostError> {
        Err(no_comments())
    }

    /// Answer the message `id`.
    fn comment_reply(&mut self, _id: &str, _text: &str, _sees: Sees<'_>) -> Result<comments::Written, HostError> {
        Err(no_comments())
    }

    /// New text for a message this agent wrote. Returns the note it is on.
    fn comment_edit(&mut self, _id: &str, _text: &str, _sees: Sees<'_>) -> Result<VaultPath, HostError> {
        Err(no_comments())
    }

    /// May an agent have a note at `path` with this text? Not where the app
    /// keeps files of its own (comments).
    fn may_be_note(&self, _path: &VaultPath, _text: &str) -> Result<(), HostError> {
        Ok(())
    }
}

fn no_comments() -> HostError {
    HostError::Refused("comments are not available here".into())
}

/// In-memory host: a map of path -> text, a settable clock and a log of
/// GUI requests. Folders are implied by file paths.
#[derive(Debug, Default, Clone)]
pub struct MemHost {
    pub files: BTreeMap<VaultPath, String>,
    pub clock_ms: u64,
    pub ui_log: Vec<UiIntent>,
    /// next `ui_show` answers "deferred" with this reason
    pub ui_defer: Option<String>,
    pub command_log: Vec<String>,
    /// commands the app itself refuses (e.g. failed safety review)
    pub command_refuse: Vec<String>,
    pub index_complete: bool,
    pub workspace: Value,
    /// File recovery snapshots: (path, text, at_ms)
    pub snapshots: Vec<(VaultPath, String, u64)>,
    pub change_log: Vec<ChangeRecord>,
    /// "Send to agent" items per session
    pub inbox: BTreeMap<String, Vec<Value>>,
    /// items that arrive during a `wait` once the clock reaches the time:
    /// (at_ms, session, item)
    pub scheduled_inbox: Vec<(u64, String, Value)>,
    /// total ms passed in `wait` (tests assert no real sleeping happened)
    pub waited_ms: u64,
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
    /// Fixture files are not in the change feed.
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

    fn record(&mut self, path: &VaultPath, kind: ChangeKind, old: Option<String>, new: Option<String>, origin: Option<&str>) {
        let seq = self.change_log.last().map_or(1, |c| c.seq + 1);
        self.change_log.push(ChangeRecord {
            seq,
            path: path.clone(),
            kind,
            at_ms: self.clock_ms,
            old_text: old,
            new_text: new,
            origin: origin.map(str::to_string),
        });
    }

    /// Simulate a change made outside the core (`origin` "user" for the
    /// editor, "external" for another program); creates the file if new.
    pub fn edit_as(&mut self, path: &str, text: &str, origin: &str) {
        let p = VaultPath::parse(path).expect("valid test path");
        let old = self.files.insert(p.clone(), text.to_string());
        let kind = if old.is_some() { ChangeKind::Modified } else { ChangeKind::Created };
        self.record(&p, kind, old, Some(text.to_string()), Some(origin));
    }

    /// Simulate deleting a file outside the core.
    pub fn delete_as(&mut self, path: &str, origin: &str) {
        let p = VaultPath::parse(path).expect("valid test path");
        if let Some(old) = self.files.remove(&p) {
            self.record(&p, ChangeKind::Deleted, Some(old), None, Some(origin));
        }
    }

    /// Simulate moving a file outside the core.
    pub fn move_as(&mut self, from: &str, to: &str, origin: &str) {
        let f = VaultPath::parse(from).expect("valid test path");
        let t = VaultPath::parse(to).expect("valid test path");
        if let Some(text) = self.files.remove(&f) {
            self.files.insert(t.clone(), text.clone());
            self.record(&t, ChangeKind::Moved(f), Some(text.clone()), Some(text), Some(origin));
        }
    }

    /// Queue a "Send to agent" item for `session`.
    pub fn send_to_agent(&mut self, session: &str, item: Value) {
        self.inbox.entry(session.to_string()).or_default().push(item);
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
        let old = match self.files.get_mut(path) {
            Some(t) => std::mem::replace(t, text.to_string()),
            None => return Err(HostError::NotFound(path.as_string())),
        };
        self.record(path, ChangeKind::Modified, Some(old), Some(text.to_string()), None);
        Ok(())
    }

    fn create_text(&mut self, path: &VaultPath, text: &str) -> Result<(), HostError> {
        if self.exists(path) {
            return Err(HostError::AlreadyExists(path.as_string()));
        }
        self.files.insert(path.clone(), text.to_string());
        self.record(path, ChangeKind::Created, None, Some(text.to_string()), None);
        Ok(())
    }

    fn snapshot(&mut self, path: &VaultPath, text: &str) -> Result<(), HostError> {
        self.snapshots.push((path.clone(), text.to_string(), self.clock_ms));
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

    fn index_complete(&self) -> bool {
        self.index_complete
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
                for (bi, _) in lower.match_indices(&needle) {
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

    fn changes(&self, after: u64, limit: usize) -> (Vec<ChangeRecord>, u64) {
        let newest = self.change_log.last().map_or(0, |c| c.seq);
        let recs = self.change_log.iter().filter(|c| c.seq > after).take(limit).cloned().collect();
        (recs, newest)
    }

    fn workspace_state(&self) -> Value {
        self.workspace.clone()
    }

    fn ui_show(&mut self, intent: &UiIntent) -> Result<UiOutcome, HostError> {
        self.ui_log.push(intent.clone());
        Ok(match self.ui_defer.take() {
            Some(r) => UiOutcome { shown: false, deferred_reason: Some(r) },
            None => UiOutcome { shown: true, deferred_reason: None },
        })
    }

    fn run_command(&mut self, id: &str) -> Result<Value, HostError> {
        if self.command_refuse.iter().any(|c| c == id) {
            return Err(HostError::Refused(format!("command {id} is not available")));
        }
        self.command_log.push(id.to_string());
        Ok(json!({"ran": id}))
    }

    fn inbox_len(&self, session: &str) -> usize {
        self.inbox.get(session).map_or(0, Vec::len)
    }

    fn take_inbox(&mut self, session: &str) -> Vec<Value> {
        self.inbox.remove(session).unwrap_or_default()
    }

    fn wait(&mut self, max_ms: u64) {
        // jump to the next scheduled item or the deadline, never sleep
        let deadline = self.clock_ms + max_ms;
        let next = self.scheduled_inbox.iter().map(|(t, _, _)| *t).filter(|t| *t <= deadline).min();
        let to = next.unwrap_or(deadline).max(self.clock_ms);
        self.waited_ms += to - self.clock_ms;
        self.clock_ms = to;
        let now = self.clock_ms;
        let (due, later): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.scheduled_inbox).into_iter().partition(|(t, _, _)| *t <= now);
        self.scheduled_inbox = later;
        for (_, s, item) in due {
            self.send_to_agent(&s, item);
        }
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
        h.ui_show(&UiIntent::Graph).unwrap();
        h.run_command("editor:toggle-bold").unwrap();
        assert_eq!(h.ui_log.len(), 1);
        assert_eq!(h.command_log, vec!["editor:toggle-bold".to_string()]);
    }
    #[test]
    fn writes_are_in_the_change_feed() {
        let mut h = host();
        h.write_text(&vp("a.md"), "new").unwrap();
        h.create_text(&vp("n.md"), "x").unwrap();
        h.edit_as("a.md", "user text", "user");
        h.delete_as("n.md", "external");
        let (all, newest) = h.changes(0, 100);
        assert_eq!(newest, 4);
        let kinds: Vec<_> = all.iter().map(|c| c.kind.as_str()).collect();
        assert_eq!(kinds, ["modified", "created", "modified", "deleted"]);
        assert_eq!(all[0].origin, None);
        assert_eq!(all[2].origin.as_deref(), Some("user"));
        assert_eq!(all[3].old_text.as_deref(), Some("x"));
        let (later, _) = h.changes(2, 1);
        assert_eq!(later.len(), 1);
        assert_eq!(later[0].seq, 3);
    }

    #[test]
    fn write_if_checks_the_hash() {
        let mut h = host();
        let hash = crate::hunks::content_hash("Hello #tag world\nsecond line");
        assert!(matches!(h.write_text_if(&vp("a.md"), "00", "x"), Err(HostError::Refused(_))));
        assert_eq!(h.text("a.md"), Some("Hello #tag world\nsecond line"));
        h.write_text_if(&vp("a.md"), &hash, "x").unwrap();
        assert_eq!(h.text("a.md"), Some("x"));
        h.snapshot(&vp("a.md"), "x").unwrap();
        assert_eq!(h.snapshots.len(), 1);
    }

    #[test]
    fn wait_jumps_the_clock_and_delivers_scheduled_items() {
        let mut h = host();
        let t0 = h.now_ms();
        h.scheduled_inbox.push((t0 + 5_000, "s1".into(), json!({"text": "look"})));
        assert_eq!(h.inbox_len("s1"), 0);
        h.wait(30_000);
        assert_eq!(h.now_ms(), t0 + 5_000);
        assert_eq!(h.inbox_len("s1"), 1);
        assert_eq!(h.take_inbox("s1"), vec![json!({"text": "look"})]);
        h.wait(1_000);
        assert_eq!(h.now_ms(), t0 + 6_000);
        assert_eq!(h.waited_ms, 6_000);
    }

    #[test]
    fn ui_intents_are_typed_and_may_defer() {
        let mut h = host();
        let i = UiIntent::Note { path: vp("a.md"), from: Some(1), to: Some(3), split: false };
        assert_eq!(i.to_json()["view"], "note");
        assert!(h.ui_show(&i).unwrap().shown);
        h.ui_defer = Some("user is typing".into());
        let o = h.ui_show(&UiIntent::Search { query: "x".into() }).unwrap();
        assert!(!o.shown);
        assert_eq!(h.ui_log.len(), 2);
        h.command_refuse.push("bad".into());
        assert!(h.run_command("bad").is_err());
    }
}
