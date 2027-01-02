// SPDX-License-Identifier: GPL-3.0-or-later
/* The app's implementation of mcp-core's `Host` seam (mcp-core/README.md "How the app
   will call it"): every file the agent tools touch goes through the app's own code.

   - Notes: read through vaultfs (vault dir fd, O_NOFOLLOW per component, size cap);
     written by the same writers the editor uses (write_note_in / create_note_in: atomic
     replace through vaultfs, File recovery hooks, index == disk), under the index lock.
     `write_text_if` re-reads and compares the content hash UNDER that lock, so a save
     from the editor cannot slip between the check and the write.
   - Canvases: canvasfs (its own vault-confined surface).
   - Every path is checked again here, after mcp-core's own check: no component may start
     with a dot (so `.obsidian` in any spelling, `.trash`, hidden files are out), and
     vaultfs refuses a symlink anywhere on the way.
   - Search, backlinks: the in-memory index (index.rs). Link resolution in mcp-core runs
     over `all_files` (notes from the index + canvases).
   - Snapshots before a direct edit and the change feed: File recovery (history/). The
     feed is the history journal: one record per stored version, its text and the one
     before it.
   - workspace_state, ui_show: asked of the page and awaited (uiask.rs, #718, #719).
   - command_run: a typed `agent:intent` event through a sink the app installs
     (a fixed switch in the UI, never evaluated text).
   - Inbox: "Send to agent" items per session, with a condition variable for `wait`. */
use super::{comments, uiask};
use crate::history::MadeFor;
use crate::index::Index;
use opensidian_lib::comments::{author::Author, folder::Folder};
use opensidian_mcp_core::comments::{self as port, Anchor, Sees};
use opensidian_mcp_core::host::{ChangeKind, ChangeRecord, Entry, EntryKind, Host, HostError, SearchHit, SearchPage, SearchQuery, UiIntent, UiOutcome};
use opensidian_mcp_core::paths::VaultPath;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

/// the most bytes a tool reads of one file
pub const READ_CAP: u64 = 8 * 1024 * 1024;

/// the tool error of a direct agent write while File recovery is off for the vault
pub const RECOVERY_OFF: &str = "File recovery must be on for agent edits in this vault; nothing was written";

fn not_kept(path: &VaultPath, why: &str) -> String {
    format!("File recovery could not keep the current version of {} ({why}); nothing was written", path.as_string())
}

/// where `agent:intent` events go (the app emits them to the window)
pub type UiSink = Box<dyn Fn(&Value) -> bool + Send + Sync>;

/// State shared by every agent connection of this process (= this vault).
#[derive(Default)]
pub struct Shared {
    /// "Send to agent" items per session
    pub inbox: Mutex<BTreeMap<String, Vec<Value>>>,
    /// notified on every new inbox item or proposal outcome
    pub wake: Condvar,
    pub ui: Mutex<Option<UiSink>>,
}

impl Shared {
    pub fn push_inbox(&self, session: &str, item: Value) {
        self.inbox.lock().unwrap_or_else(|e| e.into_inner()).entry(session.to_string()).or_default().push(item);
        self.wake.notify_all();
    }

    fn emit(&self, v: &Value) -> bool {
        self.ui.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|f| f(v))
    }
}

pub struct AppHost {
    pub root: PathBuf,
    pub index: Arc<Mutex<Index>>,
    pub shared: Arc<Shared>,
    /// `agent:<client name>`: every write through this host is an agent's (the app's own
    /// writers never use it), so File recovery records it under this name and the change
    /// feed and the modal show it. `agent:unknown` until the session is admitted.
    pub agent: String,
    /// the author of the comments this connection writes (#781)
    pub who: Author,
}

fn now_ms() -> u64 {
    crate::filehist::now_ms()
}

/// a VaultPath as a relative fs path, refusing any dot component (the config folder in any
/// spelling, the trash, hidden files): defence in depth behind mcp-core's own check
pub fn rel_of(p: &VaultPath) -> Result<PathBuf, HostError> {
    let mut out = PathBuf::new();
    for c in p.components() {
        if c.is_empty() || c.starts_with('.') || c.contains('/') || c.contains('\\') || c.contains('\0') {
            return Err(HostError::Refused(format!("{}: hidden or invalid path component", p.as_string())));
        }
        out.push(c);
    }
    Ok(out)
}

fn ext_of(p: &VaultPath) -> Option<String> {
    p.extension().map(|e| e.to_ascii_lowercase())
}

/// the index key of a note path (`sub/N.md` -> `sub/N`), None for anything else
pub fn note_key(p: &VaultPath) -> Option<String> {
    if ext_of(p).as_deref() != Some("md") {
        return None;
    }
    let s = p.as_string();
    Some(s[..s.len() - 3].to_string())
}

fn io_err(p: &VaultPath, e: std::io::Error) -> HostError {
    match e.kind() {
        std::io::ErrorKind::NotFound => HostError::NotFound(p.as_string()),
        std::io::ErrorKind::AlreadyExists => HostError::AlreadyExists(p.as_string()),
        _ => HostError::Refused(format!("{}: {e}", p.as_string())),
    }
}

fn kind_of(name: &str) -> EntryKind {
    let l = name.to_ascii_lowercase();
    if l.ends_with(".md") {
        EntryKind::Note
    } else if l.ends_with(".canvas") {
        EntryKind::Canvas
    } else {
        EntryKind::Other
    }
}

impl AppHost {
    pub fn new(root: PathBuf, index: Arc<Mutex<Index>>, shared: Arc<Shared>) -> AppHost {
        AppHost { root, index, shared, agent: "agent:unknown".to_string(), who: Author::mcp("unknown") }
    }

    /// the writer File recovery records for this session (`agent:<name>`)
    pub fn set_agent(&mut self, client: &str) {
        self.agent = format!("agent:{client}");
        self.who = Author::mcp(client);
    }

    /// a canvas write with the File recovery hooks the editor's canvas saves get
    fn canvas_write(&self, op: &str, path: &VaultPath, text: &str) -> Result<Value, String> {
        let rel = PathBuf::from(path.as_string());
        if op == "write" {
            crate::FILEHIST.pre_write(&self.root, &crate::hist_locate, &rel);
        }
        let r = crate::canvasfs::op(&self.root, op, &path.as_string(), Some(text));
        if r.is_ok() {
            crate::FILEHIST.agent_save(&self.root, &crate::hist_locate, &rel, &self.agent, None);
        }
        r
    }

    /// every direct agent write needs File recovery on for this vault (the core also
    /// takes a snapshot first; this holds for any writer that would skip it)
    fn recovery_on(&self) -> Result<(), HostError> {
        match crate::FILEHIST.with(&self.root, &crate::hist_locate, |_| ()) {
            Some(()) => Ok(()),
            None => Err(HostError::Refused(RECOVERY_OFF.to_string())),
        }
    }

    fn vfs(&self) -> Result<crate::vaultfs::Vault, HostError> {
        crate::vaultfs::Vault::open(&self.root).map_err(|e| HostError::Io(format!("vault: {e}")))
    }

    fn read_locked(&self, path: &VaultPath) -> Result<String, HostError> {
        let rel = rel_of(path)?;
        let b = self.vfs()?.p_read(&rel, READ_CAP).map_err(|e| io_err(path, e))?;
        let text = String::from_utf8(b).map_err(|_| HostError::Refused(format!("{} is not UTF-8 text", path.as_string())))?;
        // #781: a comment is read with the comment tools, which know who may see it
        if comments::is_comment(path, &text) {
            return Err(HostError::NotFound(path.as_string()));
        }
        Ok(text)
    }

    /// A comment is "not there" for the general tools (#781): `read_locked` says NotFound for it. A file with such a
    /// name that cannot be read for another reason (not UTF-8, too large) is a plain file: `exists` and `list` both show it.
    fn is_hidden_comment(&self, path: &VaultPath) -> bool {
        comments::comment_name(path) && matches!(self.read_locked(path), Err(HostError::NotFound(_)))
    }

    /// has this folder comment files and nothing else?
    fn only_comments(&self, v: &crate::vaultfs::Vault, rel: &Path) -> bool {
        v.p_list(rel).is_ok_and(|l| {
            let is = |n: &str, k: &str| k == "file" && VaultPath::parse(&crate::vaultfs::rel_slash(&rel.join(n))).is_ok_and(|p| self.is_hidden_comment(&p));
            !l.is_empty() && l.iter().all(|(n, k)| is(n, k))
        })
    }

    /// write an EXISTING note or canvas; the caller holds the index lock (`ix`)
    fn write_with(&self, ix: &mut Index, path: &VaultPath, text: &str, made_for: Option<&MadeFor>) -> Result<(), HostError> {
        rel_of(path)?;
        self.recovery_on()?;
        // #781: neither over a comment nor into one
        if comments::comment_name(path) {
            self.read_locked(path)?;
        }
        if comments::is_comment(path, text) {
            return self.may_be_note(path, text);
        }
        if let Some(k) = note_key(path) {
            if !self.exists(path) {
                return Err(HostError::NotFound(path.as_string()));
            }
            crate::write_note_in_by(&self.root, ix, &k, text, Some((self.agent.as_str(), made_for))).map_err(HostError::Refused)?;
            crate::commentcmd::written(&k); // an open editor shows the new text
            return Ok(());
        }
        if ext_of(path).as_deref() == Some("canvas") {
            return self.canvas_write("write", path, text).map(|_| ()).map_err(HostError::Refused);
        }
        Err(HostError::Refused(format!("{}: agents write notes and canvases only", path.as_string())))
    }

    /// compare-and-swap under the index lock: the editor's writers take the same lock, so
    /// nothing lands between the hash check and the write. `comment`: what it is written for
    fn swap(&self, path: &VaultPath, expected_hash: &str, text: &str, comment: Option<&str>) -> Result<(), HostError> {
        let mut g = self.index.lock().unwrap_or_else(|e| e.into_inner());
        let current = self.read_locked(path)?;
        let actual = opensidian_mcp_core::hunks::content_hash(&current);
        let want = expected_hash.trim().to_ascii_lowercase();
        let want = want.strip_prefix("sha256:").unwrap_or(&want);
        if actual != want {
            return Err(HostError::Refused(format!("{} changed since base_hash (now {actual}); read it again", path.as_string())));
        }
        let made_for = comment.map(|c| MadeFor { comment: c.to_string(), before: actual });
        self.write_with(&mut g, path, text, made_for.as_ref())
    }

    /// #781: `active.comment_id` stays only if that comment is on the active note. The folder
    /// filter of the agent is applied to the note, so it holds for the comment too.
    fn checked_comment(&self, mut state: Value) -> Value {
        let a = &state["active"];
        let known = match (a["comment_id"].as_str(), a["path"].as_str()) {
            (Some(id), Some(path)) => self.comment_on(id).is_some_and(|note| format!("{note}.md") == path),
            _ => false,
        };
        if let Some(a) = state["active"].as_object_mut().filter(|_| !known) {
            a.remove("comment_id");
        }
        state
    }

    fn history_feed(&self, after: u64, limit: usize) -> Option<(Vec<ChangeRecord>, u64)> {
        crate::FILEHIST.with(&self.root, &crate::hist_locate, |h| {
            let es = h.store.entries();
            let newest = es.last().map_or(0, |e| e.seq);
            let text = |sha: &Option<String>| sha.as_ref().and_then(|s| h.store.read_blob(s).ok()).and_then(|b| String::from_utf8(b).ok());
            let mut out = Vec::new();
            for (i, e) in es.iter().enumerate().filter(|(_, e)| e.seq > after) {
                if out.len() >= limit {
                    break;
                }
                let Ok(path) = VaultPath::parse(&e.path) else { continue };
                if rel_of(&path).is_err() {
                    continue;
                }
                use crate::history::Reason;
                let prev = es[..i].iter().rev().find(|p| p.path == e.path || (e.reason == Reason::Rename && Some(&p.path) == e.from.as_ref()));
                let old = prev.filter(|p| p.reason != Reason::Delete).and_then(|p| text(&p.sha));
                let (kind, new) = match e.reason {
                    Reason::Delete => (ChangeKind::Deleted, None),
                    Reason::Rename => match e.from.as_deref().and_then(|f| VaultPath::parse(f).ok()) {
                        Some(f) => (ChangeKind::Moved(f), text(&e.sha)),
                        None => (ChangeKind::Modified, text(&e.sha)),
                    },
                    _ if old.is_none() && prev.is_none() => (ChangeKind::Created, text(&e.sha)),
                    _ => (ChangeKind::Modified, text(&e.sha)),
                };
                // #781: comment files are not told of, also not when one side is plain text. Without
                // any text it is not known what it was
                let from = e.from.as_deref().and_then(|f| VaultPath::parse(f).ok());
                if [Some(&path), from.as_ref()].into_iter().flatten().any(comments::comment_name) {
                    let texts = || [old.as_deref(), new.as_deref()].into_iter().flatten();
                    if texts().next().is_none() || texts().any(opensidian_lib::comments::file::is_comment_text) {
                        continue;
                    }
                }
                let origin = match e.reason {
                    // a direct agent write names the agent, never "user"
                    _ if e.by.is_some() => e.by.clone(),
                    Reason::External => Some("external".to_string()),
                    Reason::OwnSave | Reason::Idle | Reason::Restore | Reason::PreWrite => Some("user".to_string()),
                    Reason::Delete | Reason::Rename => None,
                };
                out.push(ChangeRecord { seq: e.seq, path, kind, at_ms: e.ts_ms, old_text: old, new_text: new, origin });
            }
            (out, newest)
        })
    }
}

impl Host for AppHost {
    fn now_ms(&self) -> u64 {
        now_ms()
    }

    fn read_text(&self, path: &VaultPath) -> Result<String, HostError> {
        self.read_locked(path)
    }

    fn write_text(&mut self, path: &VaultPath, text: &str) -> Result<(), HostError> {
        let ix = self.index.clone();
        let mut g = ix.lock().unwrap_or_else(|e| e.into_inner());
        self.write_with(&mut g, path, text, None)
    }

    fn write_text_if(&mut self, path: &VaultPath, expected_hash: &str, text: &str) -> Result<(), HostError> {
        self.swap(path, expected_hash, text, None)
    }

    fn write_for_comment(&mut self, path: &VaultPath, expected_hash: &str, text: &str, comment: &str) -> Result<(), HostError> {
        self.swap(path, expected_hash, text, Some(comment))?;
        if let Some(note) = note_key(path) {
            crate::commentcmd::touched(&note); // the window shows the edit in the thread
        }
        Ok(())
    }

    fn create_text(&mut self, path: &VaultPath, text: &str) -> Result<(), HostError> {
        rel_of(path)?;
        self.may_be_note(path, text)?;
        self.recovery_on()?;
        let ix = self.index.clone();
        let mut g = ix.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(k) = note_key(path) {
            return crate::create_note_in_by(&self.root, &mut g, &k, text, Some(self.agent.as_str())).map_err(|e| {
                if e == crate::EXISTS { HostError::AlreadyExists(path.as_string()) } else { HostError::Refused(e) }
            });
        }
        if ext_of(path).as_deref() == Some("canvas") {
            return self.canvas_write("create", path, text).map(|_| ()).map_err(|e| {
                if e.contains("EEXIST") { HostError::AlreadyExists(path.as_string()) } else { HostError::Refused(e) }
            });
        }
        Err(HostError::Refused(format!("{}: agents create notes and canvases only", path.as_string())))
    }

    /// File recovery keeps the bytes on disk now (== `text`, the core just read them) as a
    /// restorable version. The core writes only after this returned Ok: File recovery off
    /// for this vault, or the version not kept for any reason = the edit is refused.
    fn snapshot(&mut self, path: &VaultPath, _text: &str) -> Result<(), HostError> {
        use crate::history::Outcome;
        let rel = rel_of(path)?;
        if comments::comment_name(path) {
            self.read_locked(path)?;
        }
        let k = crate::filehist::key(&rel).ok_or_else(|| HostError::Refused(not_kept(path, "not a path File recovery keeps")))?;
        let r = crate::FILEHIST.with(&self.root, &crate::hist_locate, |h| h.store.capture_row(&k, crate::history::Reason::PreWrite, now_ms()));
        match r {
            None => Err(HostError::Refused(RECOVERY_OFF.to_string())),
            Some(Ok(Outcome::Stored(_) | Outcome::Unchanged)) => Ok(()),
            Some(Ok(Outcome::Missing)) => Err(HostError::NotFound(path.as_string())),
            Some(Ok(Outcome::Skipped(s))) => Err(HostError::Refused(not_kept(path, &format!("{s:?}")))),
            Some(Err(e)) => {
                eprintln!("[agent] snapshot {k}: {e}");
                Err(HostError::Refused(not_kept(path, &e.to_string())))
            }
        }
    }

    /// A comment is "not there" for the general tools (#781); `read_locked` says NotFound for it.
    /// A file that cannot be read for another reason (not UTF-8, too large) is there: nothing
    /// may be created or proposed in its place.
    fn exists(&self, path: &VaultPath) -> bool {
        let Ok(rel) = rel_of(path) else { return false };
        if self.is_hidden_comment(path) {
            return false;
        }
        self.vfs().ok().and_then(|v| v.p_stat(&rel).ok()).is_some()
    }

    fn list(&self, dir: &VaultPath) -> Result<Vec<Entry>, HostError> {
        let rel = if dir.is_root() { PathBuf::new() } else { rel_of(dir)? };
        let v = self.vfs()?;
        let names = v.p_list(&rel).map_err(|e| io_err(dir, e))?;
        let mut out = Vec::new();
        let kept = Folder::load(&self.root).as_str();
        for (name, kind) in names {
            if name.starts_with('.') {
                continue;
            }
            let child = if dir.is_root() { name.clone() } else { format!("{}/{name}", dir.as_string()) };
            let Ok(p) = VaultPath::parse(&child) else { continue };
            // #781: comment files are not listed, nor a folder that only has them
            if kind != "folder" && self.is_hidden_comment(&p) {
                continue;
            }
            if kind == "folder" && child == kept && self.only_comments(&v, &rel.join(&name)) {
                continue;
            }
            if kind == "folder" {
                out.push(Entry { path: p, kind: EntryKind::Folder, size: 0 });
            } else {
                let size = v.p_stat(&rel.join(&name)).map_or(0, |s| s.size);
                out.push(Entry { kind: kind_of(&name), path: p, size });
            }
        }
        Ok(out)
    }

    fn all_files(&self) -> Vec<VaultPath> {
        let mut out: Vec<VaultPath> = {
            let g = self.index.lock().unwrap_or_else(|e| e.into_inner());
            g.names().iter().filter_map(|n| VaultPath::parse(&format!("{n}.md")).ok()).collect()
        };
        out.extend(crate::canvasfs::list(&self.root).iter().filter_map(|c| VaultPath::parse(c).ok()));
        out.sort();
        out.dedup();
        out
    }

    fn index_complete(&self) -> bool {
        // the index is built in full when the vault is bound, before any connection
        true
    }

    fn search(&self, q: &SearchQuery<'_>) -> SearchPage {
        let needle = q.query.to_lowercase();
        let tag = q.tag.map(|t| t.trim_start_matches('#').to_lowercase());
        let skip: usize = q.cursor.and_then(|c| c.parse().ok()).unwrap_or(0);
        let g = self.index.lock().unwrap_or_else(|e| e.into_inner());
        let mut hits = Vec::new();
        for (name, content, _links) in g.docs() {
            let Ok(path) = VaultPath::parse(&format!("{name}.md")) else { continue };
            if q.path_prefix.is_some_and(|pre| !path.starts_with(pre)) {
                continue;
            }
            if let Some(t) = &tag {
                if !g.tags(name).iter().any(|x| x.trim_start_matches('#').to_lowercase() == *t) {
                    continue;
                }
            }
            let mut snippets = Vec::new();
            if !needle.is_empty() {
                let mut cp = 0usize;
                let mut found = false;
                for line in content.split_inclusive('\n') {
                    let lower = line.to_lowercase();
                    if let Some(bi) = lower.find(&needle) {
                        found = true;
                        if snippets.len() < opensidian_mcp_core::exec::SEARCH_SNIPPETS_MAX {
                            let at = cp + lower.get(..bi).map_or(0, |s| s.chars().count());
                            snippets.push((at, line.trim_end().chars().take(160).collect::<String>()));
                        }
                    }
                    cp += line.chars().count();
                }
                if !found {
                    continue;
                }
            }
            hits.push(SearchHit { path, snippets });
        }
        hits.sort_by(|a, b| a.path.cmp(&b.path));
        let total = hits.len();
        let hits: Vec<SearchHit> = hits.into_iter().skip(skip).take(q.limit).collect();
        let next = (skip + hits.len() < total).then(|| (skip + hits.len()).to_string());
        SearchPage { hits, next_cursor: next, complete: true }
    }

    fn backlinks(&self, path: &VaultPath) -> Vec<VaultPath> {
        let Some(k) = note_key(path) else { return Vec::new() };
        let g = self.index.lock().unwrap_or_else(|e| e.into_inner());
        g.backlinks(&k).iter().filter_map(|n| VaultPath::parse(&format!("{n}.md")).ok()).collect()
    }

    fn changes(&self, after: u64, limit: usize) -> (Vec<ChangeRecord>, u64) {
        self.history_feed(after, limit).unwrap_or((Vec::new(), 0))
    }

    fn workspace_state(&self) -> Value {
        // #718: asked of the page on every call. Nothing is cached, so it cannot be stale or never set.
        match uiask::ask(|ev| self.shared.emit(ev), json!({"kind": "state"}), uiask::STATE_WAIT) {
            Ok(v) => self.checked_comment(uiask::clean_state(&v)),
            Err(why) => uiask::no_state(why),
        }
    }

    fn ui_show(&mut self, intent: &UiIntent) -> Result<UiOutcome, HostError> {
        // #719: "shown" is what the page confirms after opening it, not that an event was sent
        let ev = json!({"kind": "show", "intent": intent.to_json()});
        Ok(uiask::outcome(uiask::ask(|ev| self.shared.emit(ev), ev, uiask::SHOW_WAIT)))
    }

    /// the id passed the policy's allowlist (cfg::SAFE_COMMANDS only); checked again here
    fn run_command(&mut self, id: &str) -> Result<Value, HostError> {
        if !super::cfg::SAFE_COMMANDS.contains(&id) {
            return Err(HostError::Refused(format!("command {id} is not available to agents")));
        }
        if !self.shared.emit(&json!({"kind": "command", "id": id})) {
            return Err(HostError::Refused("no opensidian window is showing this vault".into()));
        }
        Ok(json!({"ran": id}))
    }

    fn inbox_len(&self, session: &str) -> usize {
        self.shared.inbox.lock().unwrap_or_else(|e| e.into_inner()).get(session).map_or(0, Vec::len)
    }

    fn take_inbox(&mut self, session: &str) -> Vec<Value> {
        self.shared.inbox.lock().unwrap_or_else(|e| e.into_inner()).remove(session).unwrap_or_default()
    }

    fn wait(&mut self, max_ms: u64) {
        let g = self.shared.inbox.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.shared.wake.wait_timeout(g, std::time::Duration::from_millis(max_ms.min(30_000)));
    }

    // #781: comments. All of them run as `who`, the agent of this connection
    fn comment_list(&self, note: &VaultPath, sees: Sees<'_>) -> Result<(String, Vec<port::Thread>), HostError> {
        self.comments_of(note, sees)
    }

    fn comment_read(&self, id: &str, sees: Sees<'_>) -> Result<port::Thread, HostError> {
        self.comment_thread(id, sees)
    }

    fn comment_add(&mut self, note: &VaultPath, base_hash: &str, anchor: Option<&Anchor<'_>>, text: &str, sees: Sees<'_>) -> Result<port::Written, HostError> {
        self.new_comment(note, base_hash, anchor, text, sees)
    }

    fn comment_reply(&mut self, id: &str, text: &str, sees: Sees<'_>) -> Result<port::Written, HostError> {
        self.new_reply(id, text, sees)
    }

    fn comment_edit(&mut self, id: &str, text: &str, sees: Sees<'_>) -> Result<VaultPath, HostError> {
        self.new_text(id, text, sees)
    }

    fn may_be_note(&self, path: &VaultPath, text: &str) -> Result<(), HostError> {
        comments::may_be_note(&Folder::load(&self.root), path, text)
    }
}

/// a path of the vault for display / claims: the vault-relative form of `abs`, if inside
pub fn vault_rel(root: &Path, abs: &Path) -> Option<VaultPath> {
    let croot = root.canonicalize().ok()?;
    let rel = abs.strip_prefix(&croot).ok()?;
    let s = rel.to_str()?.replace('\\', "/");
    let p = VaultPath::parse(&s).ok()?;
    rel_of(&p).ok()?;
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use opensidian_mcp_core::exec::VaultTools;
    use opensidian_mcp_core::policy::{Mode, Policy};
    use opensidian_mcp_core::protocol::Server;
    use std::fs;

    fn vault(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mcphost-{tag}-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join(".obsidian")).unwrap();
        fs::create_dir_all(d.join("sub")).unwrap();
        fs::write(d.join(".obsidian/app.json"), "{\"secret\":1}").unwrap();
        fs::write(d.join("A.md"), "# A\n\nlinks to [[B]] and talks about apples\n").unwrap();
        fs::write(d.join("sub/B.md"), "# B\n\nbananas #fruit\n").unwrap();
        fs::write(d.join("C.canvas"), "{\"nodes\":[],\"edges\":[]}").unwrap();
        d
    }

    fn host(root: &Path) -> AppHost {
        AppHost::new(root.to_path_buf(), Arc::new(Mutex::new(Index::build(root))), Arc::new(Shared::default()))
    }

    fn server(mode: Mode) -> Server<VaultTools> {
        Server::for_vault("s1", Policy::with_mode(mode), VaultTools::new())
    }

    fn rpc(s: &mut Server<VaultTools>, h: &mut AppHost, id: u64, method: &str, params: Value) -> Value {
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        let out = s.handle_line(h, &line);
        serde_json::from_str(out.last().expect("a response")).unwrap()
    }

    fn ready(s: &mut Server<VaultTools>, h: &mut AppHost) {
        let r = rpc(s, h, 0, "initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}));
        assert!(r["result"].is_object(), "{r}");
        s.handle_line(h, r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    }

    fn call(s: &mut Server<VaultTools>, h: &mut AppHost, name: &str, args: Value) -> Value {
        rpc(s, h, 7, "tools/call", json!({"name": name, "arguments": args}))["result"].clone()
    }

    /// a window that answers every question with `v`, as ui/agentui.js does
    fn window(h: &AppHost, v: Value) {
        *h.shared.ui.lock().unwrap() = Some(Box::new(move |ev: &Value| {
            let (id, v) = (ev["ask"].as_str().unwrap().to_string(), v.clone());
            std::thread::spawn(move || uiask::agent_ui_answer(id, v));
            true
        }));
    }

    /// #718: the tool reports the note open in the window, with the path the other tools take
    #[test]
    fn workspace_state_reports_what_the_window_shows() {
        let d = vault("wstate");
        let mut h = host(&d);
        let mut s = server(Mode::Read);
        ready(&mut s, &mut h);
        window(&h, json!({
            "active": {"view": "note", "path": "sub/B.md", "mode": "livepreview", "unsaved": false},
            "tabs": [{"view": "note", "path": "A.md", "visible": false}, {"view": "note", "path": "sub/B.md", "visible": true}],
            "selection": null
        }));
        let r = call(&mut s, &mut h, "workspace_state", json!({}));
        let o = &r["structuredContent"];
        assert_eq!(o["active"]["path"], "sub/B.md", "{r}");
        assert_eq!(o["tabs"].as_array().unwrap().len(), 2, "{r}");
        let p = o["active"]["path"].clone();
        let r = call(&mut s, &mut h, "note_read", json!({"path": p}));
        assert!(r.to_string().contains("bananas"), "the reported path opens with note_read: {r}");
        let _ = fs::remove_dir_all(&d);
    }

    /// #718: no window is "unknown", never "nothing is open"
    #[test]
    fn workspace_state_without_a_window_says_so() {
        let d = vault("wnone");
        let mut h = host(&d);
        let mut s = server(Mode::Read);
        ready(&mut s, &mut h);
        let r = call(&mut s, &mut h, "workspace_state", json!({}));
        assert!(r["structuredContent"]["unavailable"].as_str().unwrap().contains("no opensidian window"), "{r}");
        let _ = fs::remove_dir_all(&d);
    }

    /// #719: "shown" is the window's word, and the window gets the typed intent
    #[test]
    fn ui_show_reports_what_the_window_did() {
        let d = vault("show");
        let mut h = host(&d);
        let mut s = server(Mode::Read);
        ready(&mut s, &mut h);
        let args = json!({"view": "note", "path": "sub/B.md"});
        let r = call(&mut s, &mut h, "ui_show", args.clone());
        assert_eq!(r["structuredContent"]["shown"], false, "no window: {r}");
        window(&h, json!({"shown": false, "reason": "the note did not open"}));
        let r = call(&mut s, &mut h, "ui_show", args.clone());
        assert_eq!(r["structuredContent"], json!({"shown": false, "view": "note", "deferred_reason": "the note did not open"}));
        let seen: Arc<Mutex<Vec<Value>>> = Arc::default();
        let s2 = Arc::clone(&seen);
        *h.shared.ui.lock().unwrap() = Some(Box::new(move |ev: &Value| {
            s2.lock().unwrap().push(ev.clone());
            uiask::agent_ui_answer(ev["ask"].as_str().unwrap().into(), json!({"shown": true}))
        }));
        let r = call(&mut s, &mut h, "ui_show", args);
        assert_eq!(r["structuredContent"]["shown"], true, "{r}");
        let ev = seen.lock().unwrap()[0].clone();
        assert_eq!((ev["kind"].as_str(), ev["intent"]["path"].as_str()), (Some("show"), Some("sub/B.md")), "{ev}");
        let _ = fs::remove_dir_all(&d);
    }

    // symlinks via std::os::unix (the config-folder alias and the escape link
    // are the point of this test), so unix only, like the other symlink tests
    #[cfg(unix)]
    #[test]
    fn mcp_host_obsidian_refused_through_real_vaultfs() {
        let d = vault("obs");
        let data = fr_on(&d);
        std::os::unix::fs::symlink(d.join(".obsidian"), d.join("cfg")).unwrap();
        std::os::unix::fs::symlink(d.join(".obsidian/app.json"), d.join("app.md")).unwrap();
        let outside = d.with_extension("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("x.md"), "outside").unwrap();
        std::os::unix::fs::symlink(&outside, d.join("out")).unwrap();
        let mut h = host(&d);
        let mut s = server(Mode::Edit);
        ready(&mut s, &mut h);
        for p in [".obsidian/app.json", ".OBSIDIAN/app.json", "cfg/app.json", "app.md", "out/x.md", "../x.md", "/etc/passwd"] {
            let r = call(&mut s, &mut h, "note_read", json!({"path": p}));
            assert_eq!(r["isError"], json!(true), "{p}: {r}");
            assert!(!r.to_string().contains("secret") && !r.to_string().contains("outside\""), "{p}: {r}");
        }
        // the Host itself refuses, behind mcp-core's checks: a dot component, or vaultfs on a symlink
        for p in ["cfg/app.json", "app.md", "out/x.md"] {
            let vp = VaultPath::parse(p).unwrap();
            assert!(h.read_text(&vp).is_err(), "{p}");
        }
        let cfgnew = VaultPath::parse("cfg/new.md").unwrap();
        assert!(h.create_text(&cfgnew, "x").is_err());
        assert!(h.write_text(&VaultPath::parse("app.md").unwrap(), "x").is_err());
        let r = call(&mut s, &mut h, "note_create", json!({"path": ".obsidian/new.md", "content": "x"}));
        assert_eq!(r["isError"], json!(true), "{r}");
        assert!(!d.join(".obsidian/new.md").exists() && !outside.join("new.md").exists());
        assert_eq!(fs::read_to_string(d.join(".obsidian/app.json")).unwrap(), "{\"secret\":1}");
        // nothing under .obsidian is ever listed
        let r = call(&mut s, &mut h, "vault_list", json!({}));
        assert!(!r.to_string().contains(".obsidian"), "{r}");
        fr_done(&d, &data);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn mcp_host_expected_hash_refused_and_disk_unchanged() {
        let d = vault("hash");
        let data = fr_on(&d);
        let mut h = host(&d);
        let a = VaultPath::parse("A.md").unwrap();
        let before = fs::read_to_string(d.join("A.md")).unwrap();
        let stale = opensidian_mcp_core::hunks::content_hash("something else");
        let e = h.write_text_if(&a, &stale, "new").unwrap_err();
        assert!(matches!(e, HostError::Refused(ref m) if m.contains("changed since base_hash")), "{e}");
        assert_eq!(fs::read_to_string(d.join("A.md")).unwrap(), before);
        // the right hash writes, through the editor's writer: index == disk
        let good = opensidian_mcp_core::hunks::content_hash(&before);
        h.write_text_if(&a, &good, "# A\n\nnew text\n").unwrap();
        assert_eq!(fs::read_to_string(d.join("A.md")).unwrap(), "# A\n\nnew text\n");
        assert_eq!(h.index.lock().unwrap().content("A"), Some("# A\n\nnew text\n"));
        // the same through the note_edit tool with a stale base_hash
        let mut s = server(Mode::Edit);
        ready(&mut s, &mut h);
        let r = call(&mut s, &mut h, "note_edit", json!({"path": "A.md", "base_hash": good, "hunks": [{"old_text": "new", "new_text": "old", "mode": "replace"}]}));
        assert_eq!(r["isError"], json!(true), "{r}");
        assert_eq!(fs::read_to_string(d.join("A.md")).unwrap(), "# A\n\nnew text\n");
        fr_done(&d, &data);
    }

    #[test]
    fn mcp_host_read_search_links_list_and_propose_leaves_disk() {
        let d = vault("read");
        let mut h = host(&d);
        let mut s = server(Mode::Suggest);
        ready(&mut s, &mut h);
        let r = call(&mut s, &mut h, "note_read", json!({"path": "A.md"}));
        assert_ne!(r["isError"], json!(true), "{r}");
        assert!(r.to_string().contains("talks about apples"), "{r}");
        let hash = r["structuredContent"]["content_hash"].as_str().unwrap().to_string();
        let r = call(&mut s, &mut h, "vault_search", json!({"query": "BANANAS"}));
        assert_eq!(r["structuredContent"]["results"][0]["path"], "sub/B.md", "{r}");
        let r = call(&mut s, &mut h, "vault_search", json!({"query": "", "tag": "fruit"}));
        assert_eq!(r["structuredContent"]["results"].as_array().map(Vec::len), Some(1), "{r}");
        let r = call(&mut s, &mut h, "note_links", json!({"path": "sub/B.md"}));
        assert!(r.to_string().contains("A.md"), "backlink from A: {r}");
        let r = call(&mut s, &mut h, "vault_list", json!({}));
        let t = r.to_string();
        assert!(t.contains("A.md") && t.contains("C.canvas") && t.contains("sub"), "{r}");
        let r = call(&mut s, &mut h, "canvas_read", json!({"path": "C.canvas"}));
        assert_ne!(r["isError"], json!(true), "{r}");
        let before = fs::read(d.join("A.md")).unwrap();
        let r = call(&mut s, &mut h, "note_propose_edit", json!({"path": "A.md", "base_hash": hash, "hunks": [{"old_text": "apples", "new_text": "pears", "mode": "replace"}], "rationale": "t"}));
        assert_ne!(r["isError"], json!(true), "{r}");
        assert_eq!(fs::read(d.join("A.md")).unwrap(), before, "a proposal never writes the note");
        // Edit tools are refused in Suggest mode, naming the mode
        let r = call(&mut s, &mut h, "note_edit", json!({"path": "A.md", "base_hash": hash, "hunks": []}));
        assert_eq!(r["isError"], json!(true));
        assert!(r.to_string().contains("Edit"), "{r}");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn mcp_host_direct_edit_snapshots_and_feeds_changes() {
        let d = vault("hist");
        let data = d.with_extension("data");
        let _ = fs::remove_dir_all(&data);
        crate::HIST_TEST_DATA.with(|x| *x.borrow_mut() = Some(data.clone()));
        let mut h = host(&d);
        let mut s = server(Mode::Edit);
        ready(&mut s, &mut h);
        let r = call(&mut s, &mut h, "note_read", json!({"path": "A.md"}));
        let hash = r["structuredContent"]["content_hash"].as_str().unwrap().to_string();
        let r = call(&mut s, &mut h, "note_edit", json!({"path": "A.md", "base_hash": hash, "hunks": [{"old_text": "apples", "new_text": "pears", "mode": "replace"}]}));
        assert_ne!(r["isError"], json!(true), "{r}");
        assert!(fs::read_to_string(d.join("A.md")).unwrap().contains("pears"));
        // File recovery kept the text before the agent's edit
        let olds = crate::FILEHIST
            .with(&d, &crate::hist_locate, |hh| crate::filehist::visible_versions(&hh.store, "A.md").iter().map(|e| hh.store.read_version(e.seq).unwrap()).collect::<Vec<_>>())
            .unwrap();
        assert!(olds.iter().any(|b| String::from_utf8_lossy(b).contains("apples")), "snapshot before the edit");
        let (recs, newest) = h.changes(0, 50);
        assert!(newest > 0 && recs.iter().any(|c| c.path.as_string() == "A.md"), "{recs:?}");
        crate::HIST_TEST_DATA.with(|x| *x.borrow_mut() = None);
        let _ = fs::remove_dir_all(&d);
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn mcp_host_feed_never_calls_a_direct_agent_write_the_users() {
        let d = vault("notuser");
        let data = d.with_extension("data");
        let _ = fs::remove_dir_all(&data);
        crate::HIST_TEST_DATA.with(|x| *x.borrow_mut() = Some(data.clone()));
        let mut h = host(&d);
        let mut s = server(Mode::Edit);
        ready(&mut s, &mut h);
        // a second session watches the feed; it has no record of the first one's write
        let mut s2 = Server::for_vault("s2", Policy::with_mode(Mode::Read), VaultTools::new());
        let mut h2 = host(&d);
        ready(&mut s2, &mut h2);
        let c0 = call(&mut s2, &mut h2, "vault_changes", json!({}))["structuredContent"]["next_cursor"].clone();
        let r = call(&mut s, &mut h, "note_read", json!({"path": "A.md"}));
        let hash = r["structuredContent"]["content_hash"].as_str().unwrap().to_string();
        let r = call(&mut s, &mut h, "note_edit", json!({"path": "A.md", "base_hash": hash, "hunks": [{"old_text": "apples", "new_text": "pears", "mode": "replace"}]}));
        assert_ne!(r["isError"], json!(true), "{r}");
        let r = call(&mut s2, &mut h2, "vault_changes", json!({"cursor": c0}));
        let ch = r["structuredContent"]["changes"].as_array().cloned().unwrap_or_default();
        // on a build without it the write is not in the feed at all (deferred, later a "user" save)
        let w: Vec<_> = ch.iter().filter(|c| c["path"] == "A.md" && c["kind"] == "modified").collect();
        assert!(!w.is_empty(), "{r}");
        assert!(w.iter().all(|c| c["origin"]["kind"] == "agent"), "a direct agent write is the agent's: {r}");
        crate::HIST_TEST_DATA.with(|x| *x.borrow_mut() = None);
        let _ = fs::remove_dir_all(&d);
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn mcp_host_direct_agent_writes_are_recorded_and_shown_as_the_agent() {
        let d = vault("byagent");
        let data = d.with_extension("data");
        let _ = fs::remove_dir_all(&data);
        crate::HIST_TEST_DATA.with(|x| *x.borrow_mut() = Some(data.clone()));
        let mut h = host(&d);
        h.set_agent("claude-code");
        let mut s = server(Mode::Edit);
        ready(&mut s, &mut h);
        let r = call(&mut s, &mut h, "note_read", json!({"path": "A.md"}));
        let hash = r["structuredContent"]["content_hash"].as_str().unwrap().to_string();
        let r = call(&mut s, &mut h, "note_edit", json!({"path": "A.md", "base_hash": hash, "hunks": [{"old_text": "apples", "new_text": "pears", "mode": "replace"}]}));
        assert_ne!(r["isError"], json!(true), "{r}");
        let canvas = VaultPath::parse("C.canvas").unwrap();
        h.write_text(&canvas, "{\"nodes\":[{\"id\":\"n\",\"type\":\"text\",\"text\":\"t\",\"x\":0,\"y\":0,\"width\":1,\"height\":1}],\"edges\":[]}").unwrap();
        // File recovery: the agent's version names the agent, the one before it does not
        let rows = |p: &str| {
            crate::FILEHIST
                .with(&d, &crate::hist_locate, |hh| crate::filehist::version_rows(&hh.store, p))
                .unwrap()
                .into_iter()
                .map(|r| (String::from_utf8(crate::FILEHIST.with(&d, &crate::hist_locate, |hh| hh.store.read_version(r.e.seq).unwrap()).unwrap()).unwrap(), r.e.by))
                .collect::<Vec<_>>()
        };
        let a = rows("A.md");
        assert!(a.iter().any(|(t, by)| t.contains("pears") && by.as_deref() == Some("agent:claude-code")), "{a:?}");
        assert!(a.iter().any(|(t, by)| t.contains("apples") && by.is_none()), "{a:?}");
        let c = rows("C.canvas");
        assert!(c.iter().any(|(t, by)| t.contains("\"n\"") && by.as_deref() == Some("agent:claude-code")), "{c:?}");
        // the modal's rows carry it to the page
        let row = crate::FILEHIST.with(&d, &crate::hist_locate, |hh| crate::filehist::version_rows(&hh.store, "A.md")).unwrap();
        let j = serde_json::to_value(&row).unwrap();
        assert!(j.as_array().unwrap().iter().any(|r| r["by"] == "agent:claude-code"), "{j}");
        // the feed: the journal names the agent, never "user"
        let (recs, _) = h.changes(0, 50);
        let agent: Vec<_> = recs.iter().filter(|c| c.new_text.as_deref().is_some_and(|t| t.contains("pears"))).collect();
        assert!(!agent.is_empty(), "{recs:?}");
        assert!(agent.iter().all(|c| c.origin.as_deref() == Some("agent:claude-code")), "{agent:?}");
        // another session (no record of the write in its own state) sees the agent too
        let mut s2 = Server::for_vault("s2", Policy::with_mode(Mode::Edit), VaultTools::new());
        let mut h2 = host(&d);
        ready(&mut s2, &mut h2);
        let c0 = call(&mut s2, &mut h2, "vault_changes", json!({}))["structuredContent"]["next_cursor"].as_str().unwrap().to_string();
        let r = call(&mut s2, &mut h2, "note_read", json!({"path": "A.md"}));
        let hash = r["structuredContent"]["content_hash"].as_str().unwrap().to_string();
        h.set_agent("codex");
        let r = call(&mut s, &mut h, "note_edit", json!({"path": "A.md", "base_hash": hash, "hunks": [{"old_text": "pears", "new_text": "plums", "mode": "replace"}]}));
        assert_ne!(r["isError"], json!(true), "{r}");
        let r = call(&mut s2, &mut h2, "vault_changes", json!({"cursor": c0}));
        let ch = r["structuredContent"]["changes"].as_array().cloned().unwrap_or_default();
        assert!(!ch.is_empty(), "{r}");
        assert!(ch.iter().all(|c| c["origin"] == json!({"kind": "agent", "client": "codex", "how": "direct"})), "{r}");
        crate::HIST_TEST_DATA.with(|x| *x.borrow_mut() = None);
        let _ = fs::remove_dir_all(&d);
        let _ = fs::remove_dir_all(&data);
    }

    /// File recovery on for `d` on this thread; its app-data dir
    fn fr_on(d: &Path) -> PathBuf {
        let data = d.with_extension("data");
        let _ = fs::remove_dir_all(&data);
        crate::HIST_TEST_DATA.with(|x| *x.borrow_mut() = Some(data.clone()));
        data
    }

    fn fr_done(d: &Path, data: &Path) {
        crate::HIST_TEST_DATA.with(|x| *x.borrow_mut() = None);
        let _ = fs::remove_dir_all(d);
        let _ = fs::remove_dir_all(data);
    }

    #[test]
    fn mcp_host_direct_agent_write_refused_while_file_recovery_is_off() {
        // File recovery off for this vault (no app-data dir on this thread)
        let d = vault("froff");
        crate::HIST_TEST_DATA.with(|x| *x.borrow_mut() = None);
        let mut h = host(&d);
        let mut s = server(Mode::Edit);
        ready(&mut s, &mut h);
        let before = fs::read(d.join("A.md")).unwrap();
        let r = call(&mut s, &mut h, "note_read", json!({"path": "A.md"}));
        let hash = r["structuredContent"]["content_hash"].as_str().unwrap().to_string();
        let r = call(&mut s, &mut h, "note_edit", json!({"path": "A.md", "base_hash": hash, "hunks": [{"old_text": "apples", "new_text": "pears", "mode": "replace"}]}));
        assert_eq!(r["isError"], json!(true), "{r}");
        assert!(r.to_string().contains("File recovery must be on for agent edits in this vault"), "{r}");
        assert_eq!(fs::read(d.join("A.md")).unwrap(), before, "nothing written");
        let r = call(&mut s, &mut h, "note_create", json!({"path": "N.md", "content": "new"}));
        assert_eq!(r["isError"], json!(true), "{r}");
        assert!(r.to_string().contains("File recovery must be on"), "{r}");
        assert!(!d.join("N.md").exists(), "nothing created");
        let cbefore = fs::read(d.join("C.canvas")).unwrap();
        let chash = opensidian_mcp_core::hunks::content_hash(&String::from_utf8(cbefore.clone()).unwrap());
        let r = call(&mut s, &mut h, "canvas_edit", json!({"path": "C.canvas", "base_hash": chash, "ops": [{"kind": "add_text", "text": "t"}]}));
        assert_eq!(r["isError"], json!(true), "{r}");
        assert!(r.to_string().contains("File recovery must be on"), "{r}");
        assert_eq!(fs::read(d.join("C.canvas")).unwrap(), cbefore, "nothing written");
        // the host itself refuses a write that skipped the snapshot
        let a = VaultPath::parse("A.md").unwrap();
        assert!(h.write_text(&a, "x").is_err());
        assert_eq!(fs::read(d.join("A.md")).unwrap(), before);
        // Suggest mode is unaffected: a proposal still works
        let mut s3 = server(Mode::Suggest);
        ready(&mut s3, &mut h);
        let r = call(&mut s3, &mut h, "note_propose_edit", json!({"path": "A.md", "base_hash": hash, "hunks": [{"old_text": "apples", "new_text": "pears", "mode": "replace"}], "rationale": "t"}));
        assert_ne!(r["isError"], json!(true), "{r}");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn mcp_host_direct_agent_write_refused_when_the_snapshot_fails() {
        let d = vault("frfail");
        let data = d.with_extension("data");
        let _ = fs::remove_dir_all(&data);
        crate::HIST_TEST_DATA.with(|x| *x.borrow_mut() = Some(data.clone()));
        let mut h = host(&d);
        let mut s = server(Mode::Edit);
        ready(&mut s, &mut h);
        // the store opens, then cannot keep a version of A.md: the shard dir of its
        // blob is taken by a plain file. The store itself still opens, so the result
        // is the same when another test switched the process-wide store meanwhile.
        assert!(crate::FILEHIST.with(&d, &crate::hist_locate, |_| ()).is_some());
        let objects = data.join("history").join("test-vault").join("objects");
        assert!(objects.is_dir(), "{}", objects.display());
        let before = fs::read(d.join("A.md")).unwrap();
        let shard = {
            use sha2::Digest;
            format!("{:02x}", sha2::Sha256::digest(&before)[0])
        };
        let _ = fs::remove_dir_all(objects.join(&shard));
        fs::write(objects.join(&shard), "not a dir").unwrap();
        let r = call(&mut s, &mut h, "note_read", json!({"path": "A.md"}));
        let hash = r["structuredContent"]["content_hash"].as_str().unwrap().to_string();
        let r = call(&mut s, &mut h, "note_edit", json!({"path": "A.md", "base_hash": hash, "hunks": [{"old_text": "apples", "new_text": "pears", "mode": "replace"}]}));
        assert_eq!(r["isError"], json!(true), "{r}");
        assert!(r.to_string().contains("File recovery could not keep the current version of A.md"), "{r}");
        assert_eq!(fs::read(d.join("A.md")).unwrap(), before, "nothing written");
        crate::HIST_TEST_DATA.with(|x| *x.borrow_mut() = None);
        let _ = fs::remove_dir_all(&d);
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn mcp_host_settings_say_edits_need_file_recovery() {
        // Settings › Agent access: Edit mode with File recovery off shows a plain notice
        // (from agent_get's "fileRecovery"); it never switches File recovery on itself
        let js = include_str!("../../../ui/agent.js");
        assert!(js.contains("R.fileRecovery === false"), "the page reads the vault's File recovery state");
        assert!(js.contains("tr(\"agent-edit-needs-recovery\""), "the notice string");
        let en = include_str!("../../../locales/en/main.ftl");
        assert!(en.lines().any(|l| l.starts_with("agent-edit-needs-recovery = ")), "en has the notice");
        assert!(!js.contains("\"file-recovery\": true") && !js.contains("'file-recovery'"), "no auto-enable");
    }
}
