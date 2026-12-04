// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
//! Sync engine (docs/sync/spec.md §4.8, M4c): replicas as equal peers,
//! synced by set union.
//!
//! There is no "the server". A sync-server, a dir replica on a USB stick
//! and a NAS mount are all just [`Transport`]s holding opaque containers.
//! The engine keeps a local replica of its own (an [`FsTransport`] under
//! the state dir) and one pass does, per replica:
//!
//! 1. **pull** — list the replica; every unknown object is fetched and
//!    VERIFIED before it is stored (batch: container auth + signature by an
//!    active device; chunk: container auth under `K_obj`). Anything that
//!    does not verify is reported and neither stored nor passed on, so one
//!    bad replica cannot poison the others.
//! 2. **resolve** — the tips of the verified DAG are folded into the local
//!    head in commit_id order through [`merge_base`] / [`merge_trees`] /
//!    [`commit_merge`]. `FastForward` adopts the tip, `Commit` seals a
//!    merge commit, `UpToDate` (same tree, e.g. two devices that merged
//!    the same tips concurrently) makes no commit: the tip is *absorbed*
//!    and becomes an extra parent of the next local commit, so dangling
//!    tips do not accumulate. Losers go to the `on_loser` hook (syncd
//!    keeps them in its state dir, losers.rs).
//! 3. **push** — every local object the replica lacks: chunks first, then
//!    batches parents-first, so a reader never sees a dangling reference.
//!    A deleted id (410) is skipped.
//!
//! A replica that fails is reported and skipped; the others still sync.
//! After a pass over replicas R₁..Rₙ that all succeeded, every Rᵢ holds
//! ⋃ objects (local ∪ R₁ ∪ … ∪ Rₙ) minus whatever failed verification.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sync_crypto::CryptoProvider;
use sync_proto::api::{ErrorCode, ListQuery, ObjKind, MAX_LIST_LIMIT};
use sync_proto::batch::{Batch, Parent, MAX_PARENTS};
use sync_proto::container::Kind;
use sync_proto::Id16;

use crate::commit::{
    build_commit, fetch_entry, open_commit, push_commit, Built, CommitError, ContentRef, DeviceKeys, Edit, Signer,
    Tree, TreeEntry, VaultCtx,
};
use crate::merge::{
    commit_merge, merge_base, merge_trees, Action, ConflictMode, Dag, Loser, Merge, MergeError, Merged, Side,
};
use crate::object::{open_any, ObjectCtx};
use crate::transport::fs::FsTransport;
use crate::transport::{Transport, TransportError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineError {
    Commit(CommitError),
    Merge(MergeError),
    Transport(TransportError),
    Io(String),
    /// Another engine holds the state dir lock.
    Busy,
    /// Corrupt or foreign state file.
    State(String),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::Commit(e) => write!(f, "engine: {e}"),
            EngineError::Merge(e) => write!(f, "engine: {e}"),
            EngineError::Transport(e) => write!(f, "engine: {e}"),
            EngineError::Io(e) => write!(f, "engine io: {e}"),
            EngineError::Busy => f.write_str("engine: state dir is locked by another engine"),
            EngineError::State(e) => write!(f, "engine state: {e}"),
        }
    }
}

impl std::error::Error for EngineError {}

impl From<CommitError> for EngineError {
    fn from(e: CommitError) -> Self {
        EngineError::Commit(e)
    }
}
impl From<MergeError> for EngineError {
    fn from(e: MergeError) -> Self {
        EngineError::Merge(e)
    }
}
impl From<TransportError> for EngineError {
    fn from(e: TransportError) -> Self {
        EngineError::Transport(e)
    }
}

fn io(e: std::io::Error) -> EngineError {
    EngineError::Io(e.to_string())
}

pub type Result<T> = std::result::Result<T, EngineError>;

/// Persisted engine state (`<dir>/state.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    v: u32,
    head: Option<Id16>,
    absorbed: BTreeSet<Id16>,
}

const STATE_V: u32 = 1;

/// A verified commit (blobs dropped; inline bytes are re-read from the
/// local replica and re-verified on demand).
#[derive(Debug, Clone)]
struct Meta {
    batch: Batch,
}

/// Outcome of one tip fold step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folded {
    pub tip: Id16,
    pub action: Action,
    /// The merge commit, for [`Action::Commit`].
    pub merge_commit: Option<Id16>,
}

/// What a [`Engine::sync`] pass did. Replica indices refer to the slice
/// passed in.
#[derive(Debug, Clone, Default)]
pub struct Report {
    /// Objects fetched, verified and stored locally.
    pub pulled: usize,
    /// Objects uploaded, summed over replicas.
    pub pushed: usize,
    /// `(replica, id, reason)` — failed verification; not stored, not passed on.
    pub rejected: Vec<(usize, Id16, String)>,
    /// `(replica, error)` — replica skipped for the rest of the pass.
    pub replica_errors: Vec<(usize, String)>,
    /// Commits whose ancestry is incomplete (waiting for a parent).
    pub pending: usize,
    pub folded: Vec<Folded>,
    pub losers: usize,
    pub head: Option<Id16>,
    /// `(tip, reason)` — verified commits whose tree does not match their
    /// declared `tree_hash`; never adopted as head or merged.
    pub invalid: Vec<(Id16, String)>,
}

/// Device display names for conflict file names (falls back to the
/// first 8 hex digits of the device id).
pub type Names = BTreeMap<Id16, String>;

pub struct Engine<'p, P: CryptoProvider + ?Sized> {
    p: &'p P,
    v: VaultCtx,
    dir: PathBuf,
    local: FsTransport,
    commits: BTreeMap<Id16, Meta>,
    chunks: BTreeSet<Id16>,
    trees: HashMap<Id16, Tree>,
    state: State,
    pub mode: ConflictMode,
    pub names: Names,
    _lock: File,
    /// state.json was renamed into place but its directory entry is not
    /// known durable (the dir fsync failed): the in-memory state IS the
    /// published one; no further commit or pass until a dir sync succeeds.
    unsynced: bool,
}

impl<P: CryptoProvider + ?Sized> fmt::Debug for Engine<'_, P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Engine")
            .field("v", &self.v)
            .field("dir", &self.dir)
            .field("commits", &self.commits.len())
            .field("chunks", &self.chunks.len())
            .field("head", &self.state.head)
            .finish()
    }
}

struct DagView<'a>(&'a BTreeMap<Id16, Meta>);

impl Dag for DagView<'_> {
    fn parents(&self, id: &Id16) -> Option<Vec<Id16>> {
        self.0.get(id).map(|m| m.batch.parents.iter().map(|x| x.commit_id).collect())
    }
}

/// What a fetched container turned out to be.
enum Verified {
    Commit(Batch),
    Chunk,
}

fn verify<P: CryptoProvider + ?Sized>(
    p: &P,
    v: &VaultCtx,
    id: &Id16,
    bytes: &[u8],
    devices: &dyn DeviceKeys,
) -> std::result::Result<Verified, CommitError> {
    let ctx = ObjectCtx { suite: v.suite, vault_id: v.vault_id, obj_id: *id };
    let o = open_any(p, &[&v.k_obj], &ctx, bytes)?;
    match o.kind {
        Kind::Batch => {
            let mut b = open_commit(p, v, id, bytes, devices)?;
            b.blobs.clear();
            Ok(Verified::Commit(b))
        }
        Kind::Chunk => Ok(Verified::Chunk),
        _ => Err(CommitError::WrongKind),
    }
}

/// All live obj ids of a replica (paged list, no long-poll).
fn list_all(t: &dyn Transport, ns: &Id16) -> std::result::Result<BTreeSet<Id16>, TransportError> {
    let mut out = BTreeSet::new();
    let mut after = 0;
    loop {
        let r = t.list(ns, ListQuery { after, wait: 0, limit: MAX_LIST_LIMIT })?;
        if r.items.is_empty() {
            return Ok(out);
        }
        out.extend(r.items.iter().filter(|i| i.kind == ObjKind::Obj).map(|i| i.id));
        if r.next <= after {
            return Ok(out);
        }
        after = r.next;
    }
}

/// Where a [`write_atomic`] stopped: `Err((false, _))` = nothing was
/// published (the old file is still in place), `Err((true, _))` = the new
/// file is in place but its directory entry is not known durable.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::result::Result<(), (bool, EngineError)> {
    let tmp = path.with_extension("tmp");
    (|| {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })()
    .map_err(|e| (false, io(e)))?;
    sync_parent(path).map_err(|e| (true, e))
}

/// fsync the parent dir of `path`. std cannot open a directory handle on
/// Windows (File::open fails there); the rename is the durability point.
fn sync_parent(path: &Path) -> Result<()> {
    #[cfg(unix)]
    if let Some(d) = path.parent() {
        File::open(d).and_then(|d| d.sync_all()).map_err(io)?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Fallible merge-loser hook of [`Engine::sync_checked`] (`Err` aborts the pass).
pub type LoserHook<'a> = dyn FnMut(&Loser, &[u8]) -> std::result::Result<(), String> + 'a;

impl<'p, P: CryptoProvider + ?Sized> Engine<'p, P> {
    /// Open (or create) the engine state under `dir`: `lock`, `state.json`
    /// and the local replica `objects/`. The local replica is re-verified
    /// on open (`devices` = keys allowed to have signed commits).
    pub fn open(p: &'p P, v: VaultCtx, dir: impl Into<PathBuf>, devices: &dyn DeviceKeys) -> Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir).map_err(io)?;
        let lock = File::options().create(true).truncate(false).write(true).open(dir.join("lock")).map_err(io)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Err(EngineError::Busy),
            Err(fs::TryLockError::Error(e)) => return Err(io(e)),
        }
        let local = FsTransport::open(dir.join("objects"))?;
        let sp = dir.join("state.json");
        let state = match fs::read(&sp) {
            Ok(b) => {
                let s: State = serde_json::from_slice(&b).map_err(|e| EngineError::State(e.to_string()))?;
                if s.v != STATE_V {
                    return Err(EngineError::State(format!("unknown state version {}", s.v)));
                }
                s
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => State { v: STATE_V, ..State::default() },
            Err(e) => return Err(io(e)),
        };
        let mut e = Engine {
            p,
            v,
            dir,
            local,
            commits: BTreeMap::new(),
            chunks: BTreeSet::new(),
            trees: HashMap::new(),
            state,
            mode: ConflictMode::default(),
            names: Names::new(),
            _lock: lock,
            unsynced: false,
        };
        for id in list_all(&e.local, &e.v.ns)? {
            let f = e.local.get(ObjKind::Obj, &e.v.ns, &id, None)?;
            // A commit that no longer verifies (e.g. its device was dropped
            // from `devices`) is simply not part of the DAG any more.
            match verify(e.p, &e.v, &id, &f.bytes, devices) {
                Ok(Verified::Commit(b)) => {
                    e.commits.insert(id, Meta { batch: b });
                }
                Ok(Verified::Chunk) => {
                    e.chunks.insert(id);
                }
                Err(_) => {}
            }
        }
        if let Some(h) = e.state.head {
            if !e.commits.contains_key(&h) {
                return Err(EngineError::State(format!("head {} not in the local replica", h.to_hex())));
            }
        }
        Ok(e)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn head(&self) -> Option<Id16> {
        self.state.head
    }

    /// Tips absorbed by an `UpToDate` fold, waiting to become parents.
    pub fn absorbed(&self) -> &BTreeSet<Id16> {
        &self.state.absorbed
    }

    /// All verified object ids in the local replica.
    pub fn objects(&self) -> BTreeSet<Id16> {
        self.commits.keys().chain(self.chunks.iter()).copied().collect()
    }

    pub fn commit_count(&self) -> usize {
        self.commits.len()
    }

    /// Tips of the complete (ready) part of the DAG.
    pub fn tips(&self) -> Vec<Id16> {
        let (ready, _) = self.ready_and_gen();
        let mut parents = BTreeSet::new();
        for id in &ready {
            for x in &self.commits[id].batch.parents {
                parents.insert(x.commit_id);
            }
        }
        ready.into_iter().filter(|id| !parents.contains(id)).collect()
    }

    /// The tree of `id` (memoised along the `parents[0]` chain).
    pub fn tree(&mut self, id: &Id16) -> Result<Tree> {
        let mut chain = Vec::new();
        let mut cur = Some(*id);
        let mut tree = Tree::default();
        while let Some(c) = cur {
            if let Some(t) = self.trees.get(&c) {
                tree = t.clone();
                break;
            }
            let m = self.commits.get(&c).ok_or(MergeError::MissingCommit(c))?;
            chain.push(c);
            cur = m.batch.parents.first().map(|x| x.commit_id);
            if chain.len() > self.commits.len() {
                return Err(EngineError::Commit(CommitError::Tree("parent cycle")));
            }
        }
        for c in chain.into_iter().rev() {
            tree.apply(&self.commits[&c].batch)?;
            if tree.hash(self.p)? != self.commits[&c].batch.tree_hash {
                return Err(EngineError::Commit(CommitError::Tree("tree hash mismatch")));
            }
            self.trees.insert(c, tree.clone());
        }
        Ok(tree)
    }

    pub fn head_tree(&mut self) -> Result<Tree> {
        match self.state.head {
            Some(h) => self.tree(&h),
            None => Ok(Tree::default()),
        }
    }

    /// Bytes of an entry, from the local replica (verified).
    pub fn read(&self, e: &TreeEntry, devices: &dyn DeviceKeys) -> Result<Vec<u8>> {
        Ok(fetch_entry(&self.local, self.p, &self.v, e, None, devices)?)
    }

    /// Ready set (every ancestor known) + generation (1 + max parent gen;
    /// unknown parent = 0) of every known commit.
    fn ready_and_gen(&self) -> (BTreeSet<Id16>, HashMap<Id16, u64>) {
        let mut st: HashMap<Id16, (bool, u64)> = HashMap::new();
        // expanded but not finished: meeting one of these again = a cycle
        // (not expanded twice, or the walk would never end)
        let mut open: BTreeSet<Id16> = BTreeSet::new();
        for id in self.commits.keys() {
            let mut stack = vec![(*id, false)];
            while let Some((x, expanded)) = stack.pop() {
                if st.contains_key(&x) || (!expanded && open.contains(&x)) {
                    continue;
                }
                let Some(m) = self.commits.get(&x) else {
                    st.insert(x, (false, 0));
                    continue;
                };
                if !expanded {
                    open.insert(x);
                    stack.push((x, true));
                    for par in &m.batch.parents {
                        if !st.contains_key(&par.commit_id) {
                            stack.push((par.commit_id, false));
                        }
                    }
                } else {
                    // a parent still missing from `st` here = cycle → not ready
                    let mut ready = true;
                    let mut g = 0;
                    for par in &m.batch.parents {
                        let (r, pg) = st.get(&par.commit_id).copied().unwrap_or((false, 0));
                        ready &= r;
                        g = g.max(pg);
                    }
                    open.remove(&x);
                    st.insert(x, (ready, g + 1));
                }
            }
        }
        let ready = st.iter().filter(|(id, (r, _))| *r && self.commits.contains_key(id)).map(|(id, _)| *id).collect();
        let gen = st.into_iter().map(|(id, (_, g))| (id, g)).collect();
        (ready, gen)
    }

    /// The frontier a pass may adopt: a ready commit is valid when its own
    /// tree checks out (declared tree_hash along the first-parent chain)
    /// AND every parent — secondary (merge) parents included — is valid.
    /// The frontier = valid commits without a valid child, so a tip that
    /// fails validation leaves its nearest valid ancestors eligible and a
    /// merge tip over an invalid side branch is never adopted. Each commit
    /// whose OWN check failed (its parents valid) is reported once.
    fn valid_frontier(&mut self, ready: &BTreeSet<Id16>, gen: &HashMap<Id16, u64>, invalid: &mut Vec<(Id16, String)>) -> Vec<Id16> {
        let mut order: Vec<Id16> = ready.iter().copied().collect();
        // parents before children: a parent's generation is always lower
        order.sort_by_key(|id| (gen.get(id).copied().unwrap_or(0), *id));
        let mut valid: BTreeSet<Id16> = BTreeSet::new();
        for c in order {
            let parents: Vec<Id16> = self.commits[&c].batch.parents.iter().map(|x| x.commit_id).collect();
            if !parents.iter().all(|x| valid.contains(x)) {
                continue; // an invalid ancestor: neither adopted nor re-reported
            }
            match self.tree(&c) {
                Ok(_) => {
                    valid.insert(c);
                }
                Err(e) => invalid.push((c, e.to_string())),
            }
        }
        let mut has_valid_child = BTreeSet::new();
        for c in &valid {
            for x in &self.commits[c].batch.parents {
                has_valid_child.insert(x.commit_id);
            }
        }
        valid.into_iter().filter(|c| !has_valid_child.contains(c)).collect()
    }

    fn is_ancestor(&self, a: &Id16, b: &Id16) -> bool {
        let mut seen = BTreeSet::new();
        let mut q = vec![*b];
        while let Some(x) = q.pop() {
            if x == *a {
                return true;
            }
            if let Some(m) = self.commits.get(&x) {
                for par in &m.batch.parents {
                    if seen.insert(par.commit_id) {
                        q.push(par.commit_id);
                    }
                }
            }
        }
        false
    }

    fn name(&self, device: &Id16) -> String {
        self.names.get(device).cloned().unwrap_or_else(|| device.to_hex()[..8].to_string())
    }

    fn store_built(&mut self, b: &Built) -> Result<()> {
        push_commit(&self.local, &self.v, b)?;
        for (id, _) in &b.chunks {
            self.chunks.insert(*id);
        }
        let mut batch = b.batch.clone();
        batch.blobs.clear();
        self.commits.insert(b.id, Meta { batch });
        self.trees.insert(b.id, b.tree.clone());
        Ok(())
    }

    /// Install `next` as the live state, aligned with state.json at every
    /// outcome: a failure before the rename keeps the old in-memory state
    /// (the old file is in place); a failed dir sync AFTER the rename keeps
    /// `next` (that file is what a reopen reads) and blocks further commits
    /// and passes until a dir sync succeeds ([`Engine::confirm_durable`]).
    fn set_state(&mut self, next: State) -> Result<()> {
        let b = serde_json::to_vec(&next).map_err(|e| EngineError::State(e.to_string()))?;
        match write_atomic(&self.dir.join("state.json"), &b) {
            Ok(()) => {
                self.state = next;
                Ok(())
            }
            Err((false, e)) => Err(e),
            Err((true, e)) => {
                self.state = next;
                self.unsynced = true;
                Err(e)
            }
        }
    }

    /// Refuse new work while the published state.json is not known
    /// durable; retry the dir sync first (success clears the block).
    fn confirm_durable(&mut self) -> Result<()> {
        if self.unsynced {
            sync_parent(&self.dir.join("state.json"))?;
            self.unsynced = false;
        }
        Ok(())
    }

    fn parent(&self, id: &Id16) -> Parent {
        Parent { commit_id: *id, tree_hash: self.commits[id].batch.tree_hash }
    }

    /// Commit local edits (relative to the head tree) on top of the head
    /// (+ absorbed tips as extra parents). Stored locally; the next
    /// [`Engine::sync`] pushes it.
    pub fn commit_local(
        &mut self,
        signer: &Signer<'_, P::SigningKey>,
        devices: &dyn DeviceKeys,
        ts_ms: i64,
        edits: Vec<Edit>,
    ) -> Result<Id16> {
        self.confirm_durable()?;
        let head_tree = self.head_tree()?;
        let mut ids: Vec<Id16> = self.state.head.into_iter().collect();
        for a in &self.state.absorbed {
            if ids.len() >= MAX_PARENTS {
                break;
            }
            if Some(*a) != self.state.head {
                ids.push(*a);
            }
        }
        ids.sort();
        let parents: Vec<Parent> = ids.iter().map(|id| self.parent(id)).collect();
        let built = if ids.len() <= 1 {
            build_commit(self.p, &self.v, signer, ts_ms, parents, &head_tree, edits)?
        } else {
            // edits are relative to the head; the batch is relative to
            // parents[0]: materialise the target tree and diff it.
            let mut target: BTreeMap<String, Merged> =
                head_tree.0.iter().map(|(k, e)| (k.clone(), Merged::Keep(e.clone()))).collect();
            for e in edits {
                match e {
                    Edit::Put { path, class, mtime_ms, content } => {
                        let sha256 = self.p.sha256(&content);
                        target.insert(path, Merged::New { class, mtime_ms, bytes: content, sha256 });
                    }
                    Edit::PutChunks { path, class, mtime_ms, size, sha256, chunks } => {
                        let entry = TreeEntry { class, size, sha256, mtime_ms, content: ContentRef::Chunks(chunks) };
                        target.insert(path, Merged::Keep(entry));
                    }
                    Edit::Delete { path } => {
                        target.remove(&path).ok_or(CommitError::Tree("delete of a missing path"))?;
                    }
                    Edit::Rename { from, to } => {
                        if target.contains_key(&to) {
                            return Err(CommitError::Tree("rename target exists").into());
                        }
                        let m = target.remove(&from).ok_or(CommitError::Tree("rename of a missing path"))?;
                        target.insert(to, m);
                    }
                }
            }
            let base0 = self.tree(&ids[0])?;
            let plan = Merge { tree: target, tree_hash: [0; 32], action: Action::Commit, losers: vec![], log: vec![] };
            let (local, p, v) = (&self.local, self.p, &self.v);
            let mut fetch = |e: &TreeEntry| fetch_entry(local, p, v, e, None, devices);
            let diff = plan.edits(&base0, &mut fetch)?;
            let b = build_commit(self.p, &self.v, signer, ts_ms, parents, &base0, diff)?;
            let want: BTreeMap<&String, ([u8; 32], sync_proto::batch::Class)> = plan
                .tree
                .iter()
                .map(|(k, m)| match m {
                    Merged::Keep(e) => (k, (e.sha256, e.class)),
                    Merged::New { sha256, class, .. } => (k, (*sha256, *class)),
                })
                .collect();
            let got: BTreeMap<&String, ([u8; 32], sync_proto::batch::Class)> =
                b.tree.0.iter().map(|(k, e)| (k, (e.sha256, e.class))).collect();
            if want != got {
                return Err(MergeError::Inconsistent.into());
            }
            b
        };
        self.store_built(&built)?;
        let mut next = self.state.clone();
        next.head = Some(built.id);
        next.absorbed.clear();
        self.set_state(next)?;
        Ok(built.id)
    }

    /// One set-union pass over `replicas` (see module docs). `on_loser`
    /// receives every version a merge did not keep verbatim (wire it to
    /// syncd's own losers keep, crates/syncd/src/losers.rs). Infallible hook; a
    /// caller that must not lose a loser uses [`Engine::sync_checked`].
    pub fn sync(
        &mut self,
        replicas: &[&dyn Transport],
        signer: &Signer<'_, P::SigningKey>,
        devices: &dyn DeviceKeys,
        now_ms: i64,
        on_loser: &mut dyn FnMut(&Loser, &[u8]),
    ) -> Result<Report> {
        self.sync_checked(replicas, signer, devices, now_ms, &mut |l, b| {
            on_loser(l, b);
            Ok(())
        })
    }

    /// [`Engine::sync`] with a fallible loser hook: an `Err` (e.g. the
    /// history write failed) aborts the pass BEFORE the new head is
    /// installed, so the merge is redone next pass and the loser is offered
    /// again instead of being dropped from history (threat model D4).
    pub fn sync_checked(
        &mut self,
        replicas: &[&dyn Transport],
        signer: &Signer<'_, P::SigningKey>,
        devices: &dyn DeviceKeys,
        now_ms: i64,
        on_loser: &mut LoserHook<'_>,
    ) -> Result<Report> {
        self.confirm_durable()?;
        let mut rep = Report::default();
        let ns = self.v.ns;
        // 1. pull
        let mut listed: Vec<Option<BTreeSet<Id16>>> = Vec::with_capacity(replicas.len());
        for (i, r) in replicas.iter().enumerate() {
            let ids = match list_all(*r, &ns) {
                Ok(s) => s,
                Err(e) => {
                    rep.replica_errors.push((i, e.to_string()));
                    listed.push(None);
                    continue;
                }
            };
            let mut failed = false;
            for id in &ids {
                if self.commits.contains_key(id) || self.chunks.contains(id) {
                    continue;
                }
                // a copy one replica served that failed verification does not stop
                // another replica's copy of the same id (CodeRabbit #238 engine:613)
                if rep.rejected.iter().any(|(j, x, _)| *j == i && x == id) {
                    continue;
                }
                let bytes = match r.get(ObjKind::Obj, &ns, id, None) {
                    Ok(f) => f.bytes,
                    // deleted/GC'd between list and get: not an error
                    Err(TransportError::Api { code: ErrorCode::NotFound | ErrorCode::Gone, .. }) => continue,
                    Err(e) => {
                        rep.replica_errors.push((i, e.to_string()));
                        failed = true;
                        break;
                    }
                };
                match verify(self.p, &self.v, id, &bytes, devices) {
                    Ok(v) => {
                        self.local.put(ObjKind::Obj, &ns, id, &bytes)?;
                        match v {
                            Verified::Commit(b) => {
                                self.commits.insert(*id, Meta { batch: b });
                            }
                            Verified::Chunk => {
                                self.chunks.insert(*id);
                            }
                        }
                        rep.pulled += 1;
                    }
                    Err(e) => rep.rejected.push((i, *id, e.to_string())),
                }
            }
            // a replica that failed mid-pull gets no push this pass: its listing
            // is no longer a safe picture of what it holds (CodeRabbit #238 engine:644)
            listed.push(if failed { None } else { Some(ids) });
        }
        // 2. resolve
        let (ready, gen) = self.ready_and_gen();
        rep.pending = self.commits.len() - ready.len();
        if let Some(h) = self.state.head {
            if !ready.contains(&h) {
                return Err(EngineError::State("head lost its ancestry".into()));
            }
        }
        // A tip becomes head (fast-forward) or a merge side only after its
        // declared tree_hash checks out along the first-parent chain: a
        // validly signed commit that lies about its tree is reported and
        // skipped, it neither becomes head nor aborts the pass.
        let tips = self.valid_frontier(&ready, &gen, &mut rep.invalid);
        let mut cur = self.state.head;
        // folded on a copy: an error part-way leaves the live state untouched
        let mut absorbed = self.state.absorbed.clone();
        for t in tips {
            let Some(c) = cur else {
                cur = Some(t);
                rep.folded.push(Folded { tip: t, action: Action::FastForward, merge_commit: None });
                continue;
            };
            if t == c || absorbed.contains(&t) || self.is_ancestor(&t, &c) {
                continue;
            }
            let base = match merge_base(&DagView(&self.commits), c, t)? {
                Some(b) => self.tree(&b)?,
                None => Tree::default(),
            };
            let (lt, rt) = (self.tree(&c)?, self.tree(&t)?);
            let (lb, rb) = (&self.commits[&c].batch, &self.commits[&t].batch);
            let ls = Side { tree: &lt, tip: c, ts_ms: lb.ts_ms, device_name: self.name(&lb.device_id) };
            let rs = Side { tree: &rt, tip: t, ts_ms: rb.ts_ms, device_name: self.name(&rb.device_id) };
            let (local, p, v) = (&self.local, self.p, &self.v);
            let mut fetch = |e: &TreeEntry| fetch_entry(local, p, v, e, None, devices);
            let m = merge_trees(p, &base, &ls, &rs, self.mode, &mut fetch)?;
            for l in &m.losers {
                let bytes = fetch(&l.entry)?;
                on_loser(l, &bytes).map_err(|e| EngineError::Io(format!("merge loser {} not recorded: {e}", l.path)))?;
                rep.losers += 1;
            }
            let mut step = Folded { tip: t, action: m.action, merge_commit: None };
            match m.action {
                Action::UpToDate => {
                    absorbed.insert(t);
                }
                Action::FastForward => cur = Some(t),
                Action::Commit => {
                    let (lp, rp) = (self.parent(&c), self.parent(&t));
                    let b = commit_merge(p, v, signer, now_ms, &m, (lp, &lt), (rp, &rt), &mut fetch)?;
                    self.store_built(&b)?;
                    step.merge_commit = Some(b.id);
                    cur = Some(b.id);
                }
            }
            rep.folded.push(step);
        }
        if let Some(h) = cur {
            absorbed.retain(|a| !self.is_ancestor(a, &h));
        }
        self.set_state(State { v: self.state.v, head: cur, absorbed })?;
        rep.head = cur;
        // 3. push: chunks, then batches parents-first (generation order)
        let mut order: Vec<Id16> = self.chunks.iter().copied().collect();
        // generations again: merge commits made by this fold are not in the
        // map computed before it, and a chain of them must go parents-first
        let mut cs: Vec<(u64, Id16)> = self.commits.keys().map(|id| (gen.get(id).copied().unwrap_or(u64::MAX), *id)).collect();
        cs.sort();
        order.extend(cs.into_iter().map(|(_, id)| id));
        for (i, r) in replicas.iter().enumerate() {
            let Some(have) = &listed[i] else { continue };
            for id in order.iter().filter(|id| !have.contains(id)) {
                let f = self.local.get(ObjKind::Obj, &ns, id, None)?;
                match r.put(ObjKind::Obj, &ns, id, &f.bytes) {
                    Ok(_) => rep.pushed += 1,
                    Err(TransportError::Api { code: ErrorCode::Gone, .. }) => {}
                    Err(e) => {
                        rep.replica_errors.push((i, e.to_string()));
                        break;
                    }
                }
            }
        }
        Ok(rep)
    }
}
