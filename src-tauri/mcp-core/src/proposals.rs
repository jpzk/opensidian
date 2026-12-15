// SPDX-License-Identifier: GPL-3.0-or-later
//! Proposal store (design §11.1–§11.4, §12.4, §13.1).
//!
//! Agents suggest; the user decides. A proposal is created by an agent
//! tool (`note_propose_*`, `canvas_propose`, `note_comment`) and resolved
//! only from the user side: [`ProposalStore::accept`] and
//! [`ProposalStore::reject`] carry the revision the user saw and are
//! refused when it is stale. There is deliberately no agent-side accept:
//! the agent can only create, read and [`ProposalStore::withdraw`] its own.
//!
//! Text proposals (`edit`, and the anchor of a `comment`) are kept as
//! anchors: code-point ranges in the note version with `anchor_hash`.
//! - In-editor edits move the anchors ([`ProposalStore::text_edited`]);
//!   an edit touching anchored text turns the proposal into `conflict`.
//! - A change from outside re-anchors by exact text
//!   ([`ProposalStore::text_changed`]): each anchor's `old_text` must still
//!   occur exactly once, else `conflict`. A conflict can only be rejected
//!   or withdrawn.
//! - A new pending edit overlapping a pending edit on the same text is
//!   refused.
//!
//! The revision counts changes of the proposal itself (state, the user's
//! edits of the proposed text, a re-anchor that moved it onto a different
//! note version). Accept additionally needs the current note text to be
//! the one the anchors describe, so nothing is applied on top of text the
//! user has not seen.
//!
//! Outcomes (accepted, accepted_modified, rejected, conflict) queue per
//! agent session for `agent_inbox_wait`. An accepted edit returns its edits
//! as `(range, inserted)` pairs ready for
//! [`crate::provenance::NoteProvenance::apply_edits`] with the returned
//! origin (`agent`, how `accepted` or `accepted_modified`).

use crate::hunks::{self, content_hash, Hunk, HunkError, HunkMode};
use crate::provenance::{AgentHow, Origin};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::ops::Range;

/// Outcomes kept per session before the oldest are dropped.
pub const OUTCOMES_MAX: usize = 256;
/// Sessions whose outcomes are kept; past this the session with the
/// oldest outcome is dropped (an agent that never came back).
pub const OUTCOME_SESSIONS_MAX: usize = 64;
/// Open (pending or conflict) proposals one agent session may have.
pub const OPEN_PER_SESSION: usize = 200;
/// Proposals kept per vault in any state; resolved ones go first.
pub const PROPOSALS_MAX: usize = 2000;
/// Size of one proposal as stored (bytes of its JSON form).
pub const PROPOSAL_BYTES_MAX: usize = 2 * 1024 * 1024;
/// Size of all stored proposals of a vault together.
pub const STORE_BYTES_MAX: usize = 32 * 1024 * 1024;
/// An open proposal the user has not acted on expires after this.
pub const OPEN_TTL_MS: u64 = 90 * 24 * 3600 * 1000;
/// A resolved (accepted, rejected, withdrawn, expired) proposal is
/// forgotten after this.
pub const RESOLVED_KEEP_MS: u64 = 30 * 24 * 3600 * 1000;

/// Store file format version written by [`ProposalStore::to_json`].
pub const STORE_VERSION: u64 = 1;

/// Lifecycle state (§11.4; `expired` after [`OPEN_TTL_MS`] untouched).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProposalState {
    Pending,
    Accepted,
    AcceptedModified,
    Rejected,
    Conflict,
    Withdrawn,
    Expired,
}

impl ProposalState {
    pub fn as_str(self) -> &'static str {
        match self {
            ProposalState::Pending => "pending",
            ProposalState::Accepted => "accepted",
            ProposalState::AcceptedModified => "accepted_modified",
            ProposalState::Rejected => "rejected",
            ProposalState::Conflict => "conflict",
            ProposalState::Withdrawn => "withdrawn",
            ProposalState::Expired => "expired",
        }
    }

    pub fn parse(s: &str) -> Option<ProposalState> {
        Some(match s {
            "pending" => ProposalState::Pending,
            "accepted" => ProposalState::Accepted,
            "accepted_modified" => ProposalState::AcceptedModified,
            "rejected" => ProposalState::Rejected,
            "conflict" => ProposalState::Conflict,
            "withdrawn" => ProposalState::Withdrawn,
            "expired" => ProposalState::Expired,
            _ => return None,
        })
    }

    /// Still waiting for the user (pending, or conflict: reject/withdraw).
    pub fn is_open(self) -> bool {
        matches!(self, ProposalState::Pending | ProposalState::Conflict)
    }
}

/// What a proposal changes (§11.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProposalKind {
    Edit,
    Create,
    Move,
    Props,
    Canvas,
    Comment,
}

impl ProposalKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ProposalKind::Edit => "edit",
            ProposalKind::Create => "create",
            ProposalKind::Move => "move",
            ProposalKind::Props => "props",
            ProposalKind::Canvas => "canvas",
            ProposalKind::Comment => "comment",
        }
    }

    pub fn parse(s: &str) -> Option<ProposalKind> {
        Some(match s {
            "edit" => ProposalKind::Edit,
            "create" => ProposalKind::Create,
            "move" => ProposalKind::Move,
            "props" => ProposalKind::Props,
            "canvas" => ProposalKind::Canvas,
            "comment" => ProposalKind::Comment,
            _ => return None,
        })
    }

    fn anchored(self) -> bool {
        matches!(self, ProposalKind::Edit | ProposalKind::Comment)
    }
}

/// The agent connection that made a proposal. `session` identifies it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Owner {
    pub client: String,
    pub session: String,
}

impl Owner {
    pub fn new(client: &str, session: &str) -> Owner {
        Owner { client: client.into(), session: session.into() }
    }
}

/// One hunk of a text proposal, positioned in the note version
/// `Proposal::anchor_hash`. `start..end` is the replaced range (empty for
/// insertions). For a comment, `old_text` is the anchor and `text` the
/// remark.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    pub hunk: usize,
    pub mode: HunkMode,
    pub old_text: String,
    /// What the agent proposed.
    pub proposed: String,
    /// What will be applied: `proposed` unless the user edited it.
    pub text: String,
    pub start: usize,
    pub end: usize,
}

impl Anchor {
    fn user_changed(&self) -> bool {
        self.text != self.proposed
    }
}

/// One proposal.
#[derive(Debug, Clone, PartialEq)]
pub struct Proposal {
    pub seq: u64,
    pub id: String,
    pub owner: Owner,
    pub kind: ProposalKind,
    pub path: String,
    pub rationale: Option<String>,
    pub created_ms: u64,
    /// The content hash the agent made the proposal against (if any).
    pub base_hash: Option<String>,
    /// The note version the anchors are positioned in (anchored kinds).
    pub anchor_hash: Option<String>,
    pub anchors: Vec<Anchor>,
    /// Kind-specific data for create/move/props/canvas, built by the
    /// caller (vault / canvas modules); returned unchanged on accept.
    pub payload: Value,
    pub state: ProposalState,
    pub revision: u64,
    pub reason: Option<String>,
    pub conflict: Option<String>,
    pub resolved_ms: Option<u64>,
}

impl Proposal {
    /// True when the user changed any proposed text before accepting.
    pub fn user_changed(&self) -> bool {
        self.anchors.iter().any(Anchor::user_changed)
    }

    /// What `proposal_status` / `proposal_list` return to the owning agent.
    /// No other session's data, and no session id.
    pub fn to_agent_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("id".into(), json!(self.id));
        m.insert("kind".into(), json!(self.kind.as_str()));
        m.insert("path".into(), json!(self.path));
        m.insert("state".into(), json!(self.state.as_str()));
        m.insert("revision".into(), json!(self.revision));
        m.insert("created_ms".into(), json!(self.created_ms));
        if let Some(r) = &self.rationale {
            m.insert("rationale".into(), json!(r));
        }
        if self.kind.anchored() {
            let hunks: Vec<Value> = self
                .anchors
                .iter()
                .map(|a| {
                    // a comment changes no text: report its anchor and remark,
                    // never a "replace" hunk an agent or the UI could misread
                    if self.kind == ProposalKind::Comment {
                        return json!({
                            "hunk": a.hunk,
                            "anchor_text": a.old_text,
                            "comment": a.text,
                        });
                    }
                    let mut h = json!({
                        "hunk": a.hunk,
                        "mode": a.mode.as_str(),
                        "old_text": a.old_text,
                        "proposed": a.proposed,
                        "changed_by_user": a.user_changed(),
                    });
                    if a.user_changed() {
                        h["final_text"] = json!(a.text);
                    }
                    h
                })
                .collect();
            m.insert("hunks".into(), Value::Array(hunks));
        } else if !self.payload.is_null() {
            m.insert("payload".into(), self.payload.clone());
        }
        if let Some(r) = &self.reason {
            m.insert("reason".into(), json!(r));
        }
        if let Some(c) = &self.conflict {
            m.insert("conflict".into(), json!(c));
        }
        if let Some(t) = self.resolved_ms {
            m.insert("resolved_ms".into(), json!(t));
        }
        Value::Object(m)
    }
}

/// A resolution the owning agent has not seen yet.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub id: String,
    pub path: String,
    pub kind: ProposalKind,
    pub state: ProposalState,
    pub at_ms: u64,
    pub user_changed: bool,
    /// Final text per hunk the user changed: (hunk, text).
    pub changes: Vec<(usize, String)>,
    pub reason: Option<String>,
    pub conflict: Option<String>,
}

impl Outcome {
    pub fn to_json(&self) -> Value {
        let mut v = json!({
            "type": "proposal_outcome",
            "id": self.id,
            "path": self.path,
            "kind": self.kind.as_str(),
            "state": self.state.as_str(),
            "at_ms": self.at_ms,
            "changed_by_user": self.user_changed,
        });
        if !self.changes.is_empty() {
            v["final_texts"] = Value::Array(
                self.changes.iter().map(|(h, t)| json!({"hunk": h, "text": t})).collect(),
            );
        }
        if let Some(r) = &self.reason {
            v["reason"] = json!(r);
        }
        if let Some(c) = &self.conflict {
            v["conflict"] = json!(c);
        }
        v
    }
}

/// What the caller applies after a user accept.
#[derive(Debug, Clone, PartialEq)]
pub struct Acceptance {
    pub id: String,
    pub kind: ProposalKind,
    pub path: String,
    pub state: ProposalState,
    /// New note text (edit only).
    pub new_text: Option<String>,
    pub new_hash: Option<String>,
    /// Edits against the pre-accept text, sorted: for
    /// `NoteProvenance::apply_edits(new_text, &edits, origin)`.
    pub edits: Vec<(Range<usize>, usize)>,
    pub origin: Origin,
    pub payload: Value,
}

/// Why a store operation was refused.
#[derive(Debug, Clone, PartialEq)]
pub enum ProposalError {
    /// Locating the hunks failed (match count, base hash, overlap within
    /// the call, ...).
    Hunk(HunkError),
    NotFound(String),
    /// The new proposal overlaps the pending proposal `with`.
    Overlap { with: String },
    /// The user acted on a revision that is no longer current.
    StaleRevision { seen: u64, current: u64 },
    /// The note text is not the version the anchors describe.
    TextChanged { expected: String, actual: String },
    /// The proposal is not in a state that allows this.
    WrongState { state: ProposalState },
    /// Only the owning session may withdraw.
    NotOwner,
    BadInput(String),
    /// A limit of the store was reached (count or size); nothing stored.
    Full(String),
}

impl fmt::Display for ProposalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProposalError::Hunk(e) => write!(f, "{e}"),
            ProposalError::NotFound(id) => write!(f, "no proposal with id {id}"),
            ProposalError::Overlap { with } => write!(
                f,
                "overlaps pending proposal {with} on the same text; wait for its outcome or withdraw it"
            ),
            ProposalError::StaleRevision { seen, current } => write!(
                f,
                "proposal changed since it was shown (revision {seen}, now {current}); review it again"
            ),
            ProposalError::TextChanged { .. } => {
                write!(f, "the note changed since the proposal was positioned; re-anchor first")
            }
            ProposalError::WrongState { state } => {
                write!(f, "not possible for a proposal in state {}", state.as_str())
            }
            ProposalError::NotOwner => write!(f, "only the session that made a proposal can withdraw it"),
            ProposalError::BadInput(s) => write!(f, "{s}"),
            ProposalError::Full(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for ProposalError {}

impl From<HunkError> for ProposalError {
    fn from(e: HunkError) -> Self {
        ProposalError::Hunk(e)
    }
}

/// Filter for `proposal_status` / `proposal_list` and the UI panel.
#[derive(Debug, Clone, Default)]
pub struct ListFilter {
    /// Only this session's proposals (always set for agent calls).
    pub session: Option<String>,
    pub path: Option<String>,
    pub state: Option<ProposalState>,
    pub ids: Option<Vec<String>>,
    /// Only proposals with `seq` greater than this (from `next_cursor`).
    pub after: Option<u64>,
    /// 0 = no limit.
    pub limit: usize,
}

/// Do two anchor ranges clash? Ranges that only touch are fine; two
/// insertions at the same point clash (their order would be a guess).
fn clash(a: (usize, usize), b: (usize, usize)) -> bool {
    match (a.0 < a.1, b.0 < b.1) {
        (true, true) => a.0 < b.1 && b.0 < a.1,
        (false, true) => b.0 < a.0 && a.0 < b.1,
        (true, false) => a.0 < b.0 && b.0 < a.1,
        (false, false) => a.0 == b.0,
    }
}

/// Where an anchor sits in `text`, located by exact text only.
fn locate(text: &str, a: &Anchor) -> Option<(usize, usize)> {
    if a.mode == HunkMode::Append {
        let n = text.chars().count();
        return Some((n, n));
    }
    let hits = hunks::find_all(text, &a.old_text);
    if hits.len() != 1 {
        return None;
    }
    let s = hits[0];
    let e = s + a.old_text.chars().count();
    Some(match a.mode {
        HunkMode::Replace => (s, e),
        HunkMode::InsertBefore => (s, s),
        HunkMode::InsertAfter => (e, e),
        HunkMode::Append => unreachable!(),
    })
}

/// Does `old_text` still sit at the anchor's position in `text`?
fn anchor_holds(text: &str, a: &Anchor, start: usize, end: usize) -> bool {
    let n = text.chars().count();
    let olen = a.old_text.chars().count();
    let (s, e) = match a.mode {
        HunkMode::Append => return start == n && end == n,
        HunkMode::Replace => (start, end),
        HunkMode::InsertBefore => (start, start + olen),
        HunkMode::InsertAfter => match start.checked_sub(olen) {
            Some(s) => (s, start),
            None => return false,
        },
    };
    hunks::slice_cp(text, s, e) == Some(a.old_text.as_str())
}

/// Map an anchor `[start, end)` through in-editor edits (sorted, against
/// the old text). An edit ending at or before `start` shifts it (an
/// insertion exactly at `start` lands before the anchor); one starting at
/// or after `end` leaves it; anything else touches it: None. With
/// `stick_left` (an `insert_after` point) an insertion exactly at the
/// point lands after it, keeping the anchor glued to its `old_text`.
fn map_anchor(
    start: usize,
    end: usize,
    stick_left: bool,
    edits: &[(Range<usize>, usize)],
) -> Option<(usize, usize)> {
    let mut delta: isize = 0;
    for (r, ins) in edits {
        if stick_left && start == end && r.start == start && r.end == start {
            continue;
        }
        if r.end <= start {
            delta += *ins as isize - (r.end - r.start) as isize;
        } else if r.start >= end {
            continue;
        } else {
            return None;
        }
    }
    Some(((start as isize + delta) as usize, (end as isize + delta) as usize))
}

/// Proposals removed by pruning: open ones that expired, resolved ones
/// forgotten after [`RESOLVED_KEEP_MS`], and resolved ones dropped early to
/// keep the vault under [`PROPOSALS_MAX`] / [`STORE_BYTES_MAX`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pruned {
    pub expired: usize,
    pub forgotten: usize,
    pub dropped: usize,
}

impl Pruned {
    pub fn total(&self) -> usize {
        self.expired + self.forgotten + self.dropped
    }

    /// Plain description for the activity feed.
    pub fn describe(&self) -> String {
        let days = |ms: u64| ms / (24 * 3600 * 1000);
        let mut parts = Vec::new();
        if self.expired > 0 {
            parts.push(format!("{} open for more than {} days expired", self.expired, days(OPEN_TTL_MS)));
        }
        if self.forgotten > 0 {
            parts.push(format!("{} done for more than {} days removed", self.forgotten, days(RESOLVED_KEEP_MS)));
        }
        if self.dropped > 0 {
            parts.push(format!("{} done removed early to keep the vault's proposals under the limit", self.dropped));
        }
        format!("proposals: {}", parts.join("; "))
    }
}

/// All proposals of a vault plus the per-session outcome queues.
#[derive(Debug, Clone, Default)]
pub struct ProposalStore {
    next_seq: u64,
    proposals: Vec<Proposal>,
    outcomes: HashMap<String, VecDeque<Outcome>>,
    /// What pruning removed since the last [`ProposalStore::take_pruned`]
    /// (not stored; the app turns it into a line in the activity feed).
    pruned: Pruned,
}

impl ProposalStore {
    pub fn new() -> ProposalStore {
        ProposalStore::default()
    }

    pub fn get(&self, id: &str) -> Option<&Proposal> {
        self.proposals.iter().find(|p| p.id == id)
    }

    fn get_mut(&mut self, id: &str) -> Result<&mut Proposal, ProposalError> {
        self.proposals
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| ProposalError::NotFound(id.to_string()))
    }

    pub fn all(&self) -> &[Proposal] {
        &self.proposals
    }

    /// Pending and conflict proposals for one path (editor decorations).
    pub fn open_for(&self, path: &str) -> Vec<&Proposal> {
        self.proposals.iter().filter(|p| p.path == path && p.state.is_open()).collect()
    }

    fn new_proposal(&mut self, owner: &Owner, kind: ProposalKind, path: &str, now_ms: u64) -> Proposal {
        self.next_seq += 1;
        Proposal {
            seq: self.next_seq,
            id: format!("p{}", self.next_seq),
            owner: owner.clone(),
            kind,
            path: path.to_string(),
            rationale: None,
            created_ms: now_ms,
            base_hash: None,
            anchor_hash: None,
            anchors: Vec::new(),
            payload: Value::Null,
            state: ProposalState::Pending,
            revision: 1,
            reason: None,
            conflict: None,
            resolved_ms: None,
        }
    }

    /// `note_propose_edit`: hunks against `current_text`, which must have
    /// `base_hash`. Pending proposals on the path are first brought onto
    /// `current_text` (exact-text re-anchor); an overlap with any still
    /// pending edit is refused.
    #[allow(clippy::too_many_arguments)]
    pub fn propose_edit(
        &mut self,
        owner: &Owner,
        path: &str,
        current_text: &str,
        base_hash: &str,
        hunks: &[Hunk],
        rationale: Option<&str>,
        now_ms: u64,
    ) -> Result<&Proposal, ProposalError> {
        let applied = hunks::apply_hunks(current_text, base_hash, hunks)?;
        self.text_changed(path, current_text, now_ms);
        let hash = content_hash(current_text);
        let anchors: Vec<Anchor> = applied
            .changes
            .iter()
            .map(|c| {
                let h = &hunks[c.hunk];
                let old_text = if h.mode == HunkMode::Append { String::new() } else { h.old_text.clone() };
                Anchor {
                    hunk: c.hunk,
                    mode: h.mode,
                    old_text,
                    proposed: h.new_text.clone(),
                    text: h.new_text.clone(),
                    start: c.base_start,
                    end: c.base_end,
                }
            })
            .collect();
        for other in &self.proposals {
            if other.path != path || other.kind != ProposalKind::Edit || other.state != ProposalState::Pending {
                continue;
            }
            if other.anchor_hash.as_deref() != Some(hash.as_str()) {
                continue; // cannot happen after text_changed, but never compare across versions
            }
            for a in &anchors {
                if other.anchors.iter().any(|b| clash((a.start, a.end), (b.start, b.end))) {
                    return Err(ProposalError::Overlap { with: other.id.clone() });
                }
            }
        }
        let mut p = self.new_proposal(owner, ProposalKind::Edit, path, now_ms);
        p.rationale = rationale.map(Into::into);
        p.base_hash = Some(hash.clone());
        p.anchor_hash = Some(hash);
        p.anchors = anchors;
        self.admit(&p, now_ms)?;
        self.proposals.push(p);
        Ok(self.proposals.last().unwrap())
    }

    /// `note_comment`: a remark pinned to `anchor_text` (must match once).
    /// Never changes the note; accepting it means "done".
    #[allow(clippy::too_many_arguments)]
    pub fn propose_comment(
        &mut self,
        owner: &Owner,
        path: &str,
        current_text: &str,
        base_hash: &str,
        anchor_text: &str,
        comment: &str,
        now_ms: u64,
    ) -> Result<&Proposal, ProposalError> {
        let actual = content_hash(current_text);
        if !actual.eq_ignore_ascii_case(base_hash.trim()) {
            return Err(HunkError::BaseHashMismatch { expected: base_hash.into(), actual }.into());
        }
        if anchor_text.is_empty() {
            return Err(HunkError::MissingOldText { index: 0 }.into());
        }
        if comment.trim().is_empty() {
            return Err(ProposalError::BadInput("comment text is empty".into()));
        }
        let hits = hunks::find_all(current_text, anchor_text);
        if hits.len() != 1 {
            return Err(HunkError::MatchCount { index: 0, count: hits.len() }.into());
        }
        self.text_changed(path, current_text, now_ms);
        let mut p = self.new_proposal(owner, ProposalKind::Comment, path, now_ms);
        p.base_hash = Some(actual.clone());
        p.anchor_hash = Some(actual);
        p.anchors = vec![Anchor {
            hunk: 0,
            mode: HunkMode::Replace,
            old_text: anchor_text.into(),
            proposed: comment.into(),
            text: comment.into(),
            start: hits[0],
            end: hits[0] + anchor_text.chars().count(),
        }];
        self.admit(&p, now_ms)?;
        self.proposals.push(p);
        Ok(self.proposals.last().unwrap())
    }

    /// Create / move / props / canvas proposals: the caller validated and
    /// built `payload`. A second pending create or move of the same path
    /// is refused as an overlap.
    #[allow(clippy::too_many_arguments)]
    pub fn propose_other(
        &mut self,
        owner: &Owner,
        kind: ProposalKind,
        path: &str,
        base_hash: Option<&str>,
        payload: Value,
        rationale: Option<&str>,
        now_ms: u64,
    ) -> Result<&Proposal, ProposalError> {
        if kind.anchored() {
            return Err(ProposalError::BadInput(format!(
                "{} proposals need anchors; use the dedicated function",
                kind.as_str()
            )));
        }
        if matches!(kind, ProposalKind::Create | ProposalKind::Move) {
            if let Some(o) = self
                .proposals
                .iter()
                .find(|o| o.path == path && o.kind == kind && o.state == ProposalState::Pending)
            {
                return Err(ProposalError::Overlap { with: o.id.clone() });
            }
        }
        let mut p = self.new_proposal(owner, kind, path, now_ms);
        p.rationale = rationale.map(Into::into);
        p.base_hash = base_hash.map(|h| h.trim().to_ascii_lowercase());
        p.payload = payload;
        self.admit(&p, now_ms)?;
        self.proposals.push(p);
        Ok(self.proposals.last().unwrap())
    }

    fn set_conflict(&mut self, idx: usize, why: &str, now_ms: u64) {
        let p = &mut self.proposals[idx];
        p.state = ProposalState::Conflict;
        p.conflict = Some(why.to_string());
        p.revision += 1;
        let out = Outcome {
            id: p.id.clone(),
            path: p.path.clone(),
            kind: p.kind,
            state: ProposalState::Conflict,
            at_ms: now_ms,
            user_changed: false,
            changes: Vec::new(),
            reason: None,
            conflict: Some(why.to_string()),
        };
        let session = p.owner.session.clone();
        self.push_outcome(&session, out);
    }

    /// Mark a non-text proposal (canvas op, props, move) as conflict when
    /// the caller found it no longer applies. Returns false if not open.
    pub fn mark_conflict(&mut self, id: &str, why: &str, now_ms: u64) -> Result<bool, ProposalError> {
        let idx = self.proposals.iter().position(|p| p.id == id).ok_or_else(|| ProposalError::NotFound(id.into()))?;
        if self.proposals[idx].state != ProposalState::Pending {
            return Ok(false);
        }
        self.set_conflict(idx, why, now_ms);
        Ok(true)
    }

    /// The note at `path` changed outside the editor and is now
    /// `new_text`. Pending anchored proposals are re-anchored by exact
    /// text; those whose anchored text is gone or ambiguous become
    /// conflict (and the agent is told). Returns the ids that turned
    /// conflict.
    pub fn text_changed(&mut self, path: &str, new_text: &str, now_ms: u64) -> Vec<String> {
        let hash = content_hash(new_text);
        let mut conflicts = Vec::new();
        for i in 0..self.proposals.len() {
            let p = &self.proposals[i];
            if p.path != path || !p.kind.anchored() || p.state != ProposalState::Pending {
                continue;
            }
            if p.anchor_hash.as_deref() == Some(hash.as_str()) {
                continue;
            }
            let located: Option<Vec<(usize, usize)>> = p.anchors.iter().map(|a| locate(new_text, a)).collect();
            let ok = located.as_ref().is_some_and(|l| {
                let mut s = l.clone();
                s.sort();
                (0..s.len()).all(|i| (i + 1..s.len()).all(|j| !clash(s[i], s[j])))
            });
            if !ok {
                conflicts.push(self.proposals[i].id.clone());
                self.set_conflict(i, "the anchored text was changed or is no longer unique", now_ms);
                continue;
            }
            let p = &mut self.proposals[i];
            for (a, (s, e)) in p.anchors.iter_mut().zip(located.unwrap()) {
                a.start = s;
                a.end = e;
            }
            p.anchor_hash = Some(hash.clone());
        }
        conflicts
    }

    /// The note was edited in the editor: `edits` (sorted, against the
    /// previous text, as for provenance) give `new_text`. Anchors move with
    /// the text; an edit inside or across anchored text makes the
    /// proposal conflict. Returns the ids that turned conflict.
    pub fn text_edited(
        &mut self,
        path: &str,
        new_text: &str,
        edits: &[(Range<usize>, usize)],
        now_ms: u64,
    ) -> Vec<String> {
        self.text_edited_except(path, new_text, edits, None, now_ms)
    }

    fn text_edited_except(
        &mut self,
        path: &str,
        new_text: &str,
        edits: &[(Range<usize>, usize)],
        skip: Option<&str>,
        now_ms: u64,
    ) -> Vec<String> {
        let hash = content_hash(new_text);
        let mut conflicts = Vec::new();
        for i in 0..self.proposals.len() {
            let p = &self.proposals[i];
            if p.path != path || !p.kind.anchored() || p.state != ProposalState::Pending {
                continue;
            }
            if Some(p.id.as_str()) == skip {
                continue;
            }
            let mapped: Option<Vec<(usize, usize)>> = p
                .anchors
                .iter()
                .map(|a| {
                    let m = if a.mode == HunkMode::Append {
                        let n = new_text.chars().count();
                        Some((n, n))
                    } else {
                        map_anchor(a.start, a.end, a.mode == HunkMode::InsertAfter, edits)
                    };
                    m.filter(|&(s, e)| anchor_holds(new_text, a, s, e))
                })
                .collect();
            match mapped {
                Some(m) => {
                    let p = &mut self.proposals[i];
                    for (a, (s, e)) in p.anchors.iter_mut().zip(m) {
                        a.start = s;
                        a.end = e;
                    }
                    p.anchor_hash = Some(hash.clone());
                }
                None => {
                    conflicts.push(self.proposals[i].id.clone());
                    self.set_conflict(i, "the anchored text was edited", now_ms);
                }
            }
        }
        conflicts
    }

    /// The user edits the proposed text of one hunk before accepting
    /// ("edit before accept", §11.3). Returns the new revision.
    pub fn user_modify(
        &mut self,
        id: &str,
        seen_revision: u64,
        hunk: usize,
        text: &str,
    ) -> Result<u64, ProposalError> {
        let p = self.get_mut(id)?;
        if p.kind != ProposalKind::Edit {
            return Err(ProposalError::BadInput("only edit proposals have text to modify".into()));
        }
        if p.state != ProposalState::Pending {
            return Err(ProposalError::WrongState { state: p.state });
        }
        if p.revision != seen_revision {
            return Err(ProposalError::StaleRevision { seen: seen_revision, current: p.revision });
        }
        let a = p
            .anchors
            .iter_mut()
            .find(|a| a.hunk == hunk)
            .ok_or_else(|| ProposalError::BadInput(format!("proposal {id} has no hunk {hunk}")))?;
        if a.text == text {
            return Ok(p.revision);
        }
        a.text = text.to_string();
        p.revision += 1;
        Ok(p.revision)
    }

    fn check_user_action(p: &Proposal, seen_revision: u64) -> Result<(), ProposalError> {
        if p.revision != seen_revision {
            return Err(ProposalError::StaleRevision { seen: seen_revision, current: p.revision });
        }
        Ok(())
    }

    /// USER SIDE ONLY: accept proposal `id` at the revision the user saw.
    /// For an edit, `current_text` must be the note text (the version the
    /// anchors describe); the result carries the new text and the edits
    /// for provenance. Other pending proposals on the note move along.
    /// Conflicts cannot be accepted.
    pub fn accept(
        &mut self,
        id: &str,
        seen_revision: u64,
        current_text: Option<&str>,
        now_ms: u64,
    ) -> Result<Acceptance, ProposalError> {
        let idx = self.proposals.iter().position(|p| p.id == id).ok_or_else(|| ProposalError::NotFound(id.into()))?;
        let p = &self.proposals[idx];
        if p.state != ProposalState::Pending {
            return Err(ProposalError::WrongState { state: p.state });
        }
        Self::check_user_action(p, seen_revision)?;
        let mut new_text = None;
        let mut edits = Vec::new();
        if p.kind == ProposalKind::Edit {
            let text = current_text.ok_or_else(|| ProposalError::BadInput("accepting an edit needs the note text".into()))?;
            let actual = content_hash(text);
            let expected = p.anchor_hash.clone().unwrap_or_default();
            if actual != expected {
                return Err(ProposalError::TextChanged { expected, actual });
            }
            let mut order: Vec<&Anchor> = p.anchors.iter().collect();
            order.sort_by_key(|a| (a.start, a.end));
            let idx_text = hunks::LineIndex::new(text);
            let mut out = String::with_capacity(text.len());
            let mut cursor = 0usize;
            for a in order {
                let from = idx_text.cp_to_byte(cursor).unwrap();
                let to = idx_text.cp_to_byte(a.start).unwrap();
                out.push_str(&text[from..to]);
                out.push_str(&a.text);
                edits.push((a.start..a.end, a.text.chars().count()));
                cursor = a.end;
            }
            out.push_str(&text[idx_text.cp_to_byte(cursor).unwrap()..]);
            new_text = Some(out);
        }
        let p = &mut self.proposals[idx];
        let modified = p.user_changed();
        let how = if modified { AgentHow::AcceptedModified } else { AgentHow::Accepted };
        p.state = if modified { ProposalState::AcceptedModified } else { ProposalState::Accepted };
        p.revision += 1;
        p.resolved_ms = Some(now_ms);
        let acc = Acceptance {
            id: p.id.clone(),
            kind: p.kind,
            path: p.path.clone(),
            state: p.state,
            new_hash: new_text.as_deref().map(content_hash),
            new_text,
            edits,
            origin: Origin::agent(&p.owner.client, &p.owner.session, Some(&p.id), how),
            payload: p.payload.clone(),
        };
        let out = Outcome {
            id: p.id.clone(),
            path: p.path.clone(),
            kind: p.kind,
            state: p.state,
            at_ms: now_ms,
            user_changed: modified,
            changes: p.anchors.iter().filter(|a| a.user_changed()).map(|a| (a.hunk, a.text.clone())).collect(),
            reason: None,
            conflict: None,
        };
        let session = p.owner.session.clone();
        self.push_outcome(&session, out);
        if let Some(t) = &acc.new_text {
            let path = acc.path.clone();
            self.text_edited_except(&path, t, &acc.edits, Some(id), now_ms);
        }
        Ok(acc)
    }

    /// USER SIDE ONLY: reject a pending or conflict proposal at the
    /// revision the user saw, with an optional one-line reason.
    pub fn reject(
        &mut self,
        id: &str,
        seen_revision: u64,
        reason: Option<&str>,
        now_ms: u64,
    ) -> Result<(), ProposalError> {
        let p = self.get_mut(id)?;
        if !p.state.is_open() {
            return Err(ProposalError::WrongState { state: p.state });
        }
        Self::check_user_action(p, seen_revision)?;
        p.state = ProposalState::Rejected;
        p.reason = reason.map(|r| r.lines().next().unwrap_or("").to_string()).filter(|r| !r.is_empty());
        p.revision += 1;
        p.resolved_ms = Some(now_ms);
        let out = Outcome {
            id: p.id.clone(),
            path: p.path.clone(),
            kind: p.kind,
            state: p.state,
            at_ms: now_ms,
            user_changed: false,
            changes: Vec::new(),
            reason: p.reason.clone(),
            conflict: p.conflict.clone(),
        };
        let session = p.owner.session.clone();
        self.push_outcome(&session, out);
        Ok(())
    }

    /// `proposal_withdraw`: only the owning session, only while open.
    pub fn withdraw(&mut self, id: &str, session: &str, now_ms: u64) -> Result<(), ProposalError> {
        let p = self.get_mut(id)?;
        if p.owner.session != session {
            return Err(ProposalError::NotOwner);
        }
        if !p.state.is_open() {
            return Err(ProposalError::WrongState { state: p.state });
        }
        p.state = ProposalState::Withdrawn;
        p.revision += 1;
        p.resolved_ms = Some(now_ms);
        Ok(())
    }

    fn push_outcome(&mut self, session: &str, out: Outcome) {
        let q = self.outcomes.entry(session.to_string()).or_default();
        q.push_back(out);
        while q.len() > OUTCOMES_MAX {
            q.pop_front();
        }
        while self.outcomes.len() > OUTCOME_SESSIONS_MAX {
            // the session whose newest outcome is the oldest has not
            // collected anything for the longest time
            let stale = self
                .outcomes
                .iter()
                .filter(|(s, _)| s.as_str() != session)
                .min_by_key(|(s, q)| (q.back().map_or(0, |o| o.at_ms), (*s).clone()))
                .map(|(s, _)| s.clone());
            match stale {
                Some(s) => self.outcomes.remove(&s),
                None => break,
            };
        }
    }

    /// Expire open proposals older than [`OPEN_TTL_MS`] (the owner gets an
    /// `expired` outcome) and forget resolved ones older than
    /// [`RESOLVED_KEEP_MS`]. Returns the ids that expired.
    pub fn prune(&mut self, now_ms: u64) -> Vec<String> {
        let mut expired = Vec::new();
        for i in 0..self.proposals.len() {
            let p = &mut self.proposals[i];
            if !p.state.is_open() || now_ms.saturating_sub(p.created_ms) <= OPEN_TTL_MS {
                continue;
            }
            p.state = ProposalState::Expired;
            p.revision += 1;
            p.resolved_ms = Some(now_ms);
            let out = Outcome {
                id: p.id.clone(),
                path: p.path.clone(),
                kind: p.kind,
                state: ProposalState::Expired,
                at_ms: now_ms,
                user_changed: false,
                changes: Vec::new(),
                reason: None,
                conflict: None,
            };
            let session = p.owner.session.clone();
            expired.push(out.id.clone());
            self.push_outcome(&session, out);
        }
        let before = self.proposals.len();
        self.proposals.retain(|p| {
            p.state.is_open() || now_ms.saturating_sub(p.resolved_ms.unwrap_or(p.created_ms)) <= RESOLVED_KEEP_MS
        });
        self.pruned.expired += expired.len();
        self.pruned.forgotten += before - self.proposals.len();
        expired
    }

    /// What pruning removed since the last call (None when nothing), and
    /// start counting again.
    pub fn take_pruned(&mut self) -> Option<Pruned> {
        let p = std::mem::take(&mut self.pruned);
        (p.total() > 0).then_some(p)
    }

    /// Room for `p` (built, not stored yet)? Prunes first; then resolved
    /// proposals go oldest first while a count or size limit would be
    /// passed. Open proposals are never dropped to make room: the call is
    /// refused instead.
    fn admit(&mut self, p: &Proposal, now_ms: u64) -> Result<(), ProposalError> {
        self.prune(now_ms);
        let size = stored_size(p);
        if size > PROPOSAL_BYTES_MAX {
            return Err(ProposalError::Full(format!(
                "proposal is {size} bytes; at most {PROPOSAL_BYTES_MAX} per proposal"
            )));
        }
        let open_own = self.proposals.iter().filter(|q| q.state.is_open() && q.owner.session == p.owner.session).count();
        if open_own >= OPEN_PER_SESSION {
            return Err(ProposalError::Full(format!(
                "{OPEN_PER_SESSION} proposals of this session are still open; wait for outcomes (agent_inbox_wait) or withdraw some"
            )));
        }
        let mut total: usize = self.proposals.iter().map(stored_size).sum();
        while self.proposals.len() >= PROPOSALS_MAX || total + size > STORE_BYTES_MAX {
            let Some(i) = self.proposals.iter().position(|q| !q.state.is_open()) else {
                return Err(ProposalError::Full(
                    "too many open proposals in this vault; wait for the user to review them".into(),
                ));
            };
            total -= stored_size(&self.proposals[i]);
            self.proposals.remove(i);
            self.pruned.dropped += 1;
        }
        Ok(())
    }

    /// Outcomes waiting for `session` (for `agent_inbox_wait`).
    pub fn outcome_count(&self, session: &str) -> usize {
        self.outcomes.get(session).map_or(0, VecDeque::len)
    }

    /// Take up to `max` (0 = all) outcomes for `session`, oldest first.
    pub fn take_outcomes(&mut self, session: &str, max: usize) -> Vec<Outcome> {
        let Some(q) = self.outcomes.get_mut(session) else { return Vec::new() };
        let n = if max == 0 { q.len() } else { max.min(q.len()) };
        let out: Vec<Outcome> = q.drain(..n).collect();
        if q.is_empty() {
            self.outcomes.remove(session);
        }
        out
    }

    /// Filtered listing in creation order plus the cursor for the next
    /// page (None when this page is the last).
    pub fn list(&self, f: &ListFilter) -> (Vec<&Proposal>, Option<u64>) {
        let mut out = Vec::new();
        let mut more = false;
        for p in &self.proposals {
            if f.session.as_deref().is_some_and(|s| s != p.owner.session)
                || f.path.as_deref().is_some_and(|x| x != p.path)
                || f.state.is_some_and(|s| s != p.state)
                || f.ids.as_ref().is_some_and(|ids| !ids.contains(&p.id))
                || f.after.is_some_and(|a| p.seq <= a)
            {
                continue;
            }
            if f.limit != 0 && out.len() == f.limit {
                more = true;
                break;
            }
            out.push(p);
        }
        let next = if more { out.last().map(|p| p.seq) } else { None };
        (out, next)
    }

    /// Serialise for the overlay (`proposals.json`); outcomes included so
    /// an agent reconnecting with the same session id still gets them.
    pub fn to_json(&self) -> Value {
        let props: Vec<Value> = self.proposals.iter().map(proposal_to_json).collect();
        let mut sessions: Vec<&String> = self.outcomes.keys().collect();
        sessions.sort();
        let outcomes: Vec<Value> = sessions
            .into_iter()
            .map(|s| {
                json!({
                    "session": s,
                    "items": self.outcomes[s].iter().map(Outcome::to_json).collect::<Vec<_>>(),
                })
            })
            .collect();
        json!({"version": STORE_VERSION, "next_seq": self.next_seq, "proposals": props, "outcomes": outcomes})
    }

    pub fn from_json(v: &Value) -> Result<ProposalStore, ProposalError> {
        let bad = |s: &str| ProposalError::BadInput(format!("proposal store: {s}"));
        if v.get("version").and_then(Value::as_u64) != Some(STORE_VERSION) {
            return Err(bad("unsupported version"));
        }
        let next_seq = v.get("next_seq").and_then(Value::as_u64).ok_or_else(|| bad("next_seq"))?;
        let mut proposals = Vec::new();
        for pv in v.get("proposals").and_then(Value::as_array).ok_or_else(|| bad("proposals"))? {
            let p = proposal_from_json(pv).ok_or_else(|| bad("malformed proposal"))?;
            if p.seq > next_seq || proposals.iter().any(|q: &Proposal| q.id == p.id) {
                return Err(bad("duplicate id or seq beyond next_seq"));
            }
            proposals.push(p);
        }
        let mut outcomes = HashMap::new();
        for ov in v.get("outcomes").and_then(Value::as_array).ok_or_else(|| bad("outcomes"))? {
            let s = ov.get("session").and_then(Value::as_str).ok_or_else(|| bad("outcome session"))?;
            let mut q = VecDeque::new();
            for it in ov.get("items").and_then(Value::as_array).ok_or_else(|| bad("outcome items"))? {
                q.push_back(outcome_from_json(it).ok_or_else(|| bad("malformed outcome"))?);
            }
            outcomes.insert(s.to_string(), q);
        }
        Ok(ProposalStore { next_seq, proposals, outcomes, pruned: Pruned::default() })
    }
}

fn opt_str(v: &Value, k: &str) -> Option<Option<String>> {
    match v.get(k) {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(s)) => Some(Some(s.clone())),
        _ => None,
    }
}

/// Bytes `p` takes in the store file.
fn stored_size(p: &Proposal) -> usize {
    proposal_to_json(p).to_string().len()
}

fn proposal_to_json(p: &Proposal) -> Value {
    json!({
        "seq": p.seq,
        "id": p.id,
        "client": p.owner.client,
        "session": p.owner.session,
        "kind": p.kind.as_str(),
        "path": p.path,
        "rationale": p.rationale,
        "created_ms": p.created_ms,
        "base_hash": p.base_hash,
        "anchor_hash": p.anchor_hash,
        "anchors": p.anchors.iter().map(|a| json!({
            "hunk": a.hunk, "mode": a.mode.as_str(), "old_text": a.old_text,
            "proposed": a.proposed, "text": a.text, "start": a.start, "end": a.end,
        })).collect::<Vec<_>>(),
        "payload": p.payload,
        "state": p.state.as_str(),
        "revision": p.revision,
        "reason": p.reason,
        "conflict": p.conflict,
        "resolved_ms": p.resolved_ms,
    })
}

fn proposal_from_json(v: &Value) -> Option<Proposal> {
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(String::from);
    let mut anchors = Vec::new();
    for a in v.get("anchors")?.as_array()? {
        let st = |k: &str| a.get(k).and_then(Value::as_str).map(String::from);
        let n = |k: &str| a.get(k).and_then(Value::as_u64).map(|x| x as usize);
        let (start, end) = (n("start")?, n("end")?);
        if start > end {
            return None;
        }
        anchors.push(Anchor {
            hunk: n("hunk")?,
            mode: HunkMode::parse(a.get("mode")?.as_str()?)?,
            old_text: st("old_text")?,
            proposed: st("proposed")?,
            text: st("text")?,
            start,
            end,
        });
    }
    let resolved_ms = match v.get("resolved_ms") {
        None | Some(Value::Null) => None,
        Some(x) => Some(x.as_u64()?),
    };
    Some(Proposal {
        seq: v.get("seq")?.as_u64()?,
        id: s("id")?,
        owner: Owner { client: s("client")?, session: s("session")? },
        kind: ProposalKind::parse(v.get("kind")?.as_str()?)?,
        path: s("path")?,
        rationale: opt_str(v, "rationale")?,
        created_ms: v.get("created_ms")?.as_u64()?,
        base_hash: opt_str(v, "base_hash")?,
        anchor_hash: opt_str(v, "anchor_hash")?,
        anchors,
        payload: v.get("payload").cloned().unwrap_or(Value::Null),
        state: ProposalState::parse(v.get("state")?.as_str()?)?,
        revision: v.get("revision")?.as_u64()?,
        reason: opt_str(v, "reason")?,
        conflict: opt_str(v, "conflict")?,
        resolved_ms,
    })
}

fn outcome_from_json(v: &Value) -> Option<Outcome> {
    let mut changes = Vec::new();
    if let Some(arr) = v.get("final_texts") {
        for c in arr.as_array()? {
            changes.push((c.get("hunk")?.as_u64()? as usize, c.get("text")?.as_str()?.to_string()));
        }
    }
    Some(Outcome {
        id: v.get("id")?.as_str()?.into(),
        path: v.get("path")?.as_str()?.into(),
        kind: ProposalKind::parse(v.get("kind")?.as_str()?)?,
        state: ProposalState::parse(v.get("state")?.as_str()?)?,
        at_ms: v.get("at_ms")?.as_u64()?,
        user_changed: v.get("changed_by_user")?.as_bool()?,
        changes,
        reason: opt_str(v, "reason")?,
        conflict: opt_str(v, "conflict")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provenance::NoteProvenance;

    const NOTE: &str = "# Title\n\nAlpha beta gamma.\n\nDelta epsilon.\n";
    const PATH: &str = "notes/a.md";

    fn me() -> Owner {
        Owner::new("claude-code", "s1")
    }

    fn other() -> Owner {
        Owner::new("codex", "s2")
    }

    fn h(mode: HunkMode, old: &str, new: &str) -> Hunk {
        Hunk::new(mode, old, new)
    }

    fn propose(st: &mut ProposalStore, who: &Owner, text: &str, hunks: &[Hunk]) -> Result<String, ProposalError> {
        st.propose_edit(who, PATH, text, &content_hash(text), hunks, Some("why"), 1000).map(|p| p.id.clone())
    }

    #[test]
    fn propose_edit_records_anchor_and_state() {
        let mut st = ProposalStore::new();
        let id = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "beta", "BETA")]).unwrap();
        let p = st.get(&id).unwrap();
        assert_eq!(p.state, ProposalState::Pending);
        assert_eq!(p.revision, 1);
        assert_eq!(p.kind, ProposalKind::Edit);
        let a = &p.anchors[0];
        assert_eq!(hunks::slice_cp(NOTE, a.start, a.end), Some("beta"));
        assert_eq!(p.anchor_hash.as_deref(), Some(content_hash(NOTE).as_str()));
        assert_eq!(p.rationale.as_deref(), Some("why"));
    }

    #[test]
    fn ids_are_unique_and_increasing() {
        let mut st = ProposalStore::new();
        let a = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "beta", "B")]).unwrap();
        let b = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "Delta", "D")]).unwrap();
        assert_ne!(a, b);
        assert!(st.get(&a).unwrap().seq < st.get(&b).unwrap().seq);
    }

    #[test]
    fn propose_edit_passes_hunk_errors_through() {
        let mut st = ProposalStore::new();
        let e = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "zzz", "y")]).unwrap_err();
        assert_eq!(e, ProposalError::Hunk(HunkError::MatchCount { index: 0, count: 0 }));
        let e = st
            .propose_edit(&me(), PATH, NOTE, &"0".repeat(64), &[h(HunkMode::Replace, "beta", "b")], None, 0)
            .unwrap_err();
        assert!(matches!(e, ProposalError::Hunk(HunkError::BaseHashMismatch { .. })));
        assert!(st.all().is_empty());
    }

    #[test]
    fn overlapping_proposals_refused() {
        let mut st = ProposalStore::new();
        let first = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "beta gamma", "x")]).unwrap();
        // same text, other agent
        let e = propose(&mut st, &other(), NOTE, &[h(HunkMode::Replace, "gamma.", "y")]).unwrap_err();
        assert_eq!(e, ProposalError::Overlap { with: first.clone() });
        // insertion strictly inside the replaced range
        let e = propose(&mut st, &other(), NOTE, &[h(HunkMode::InsertAfter, "Alpha beta", "!")]).unwrap_err();
        assert_eq!(e, ProposalError::Overlap { with: first.clone() });
        // same owner is refused too
        let e = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "beta", "b")]).unwrap_err();
        assert_eq!(e, ProposalError::Overlap { with: first });
        assert_eq!(st.all().len(), 1);
    }

    #[test]
    fn overlapping_inserts_at_one_point_refused() {
        let mut st = ProposalStore::new();
        propose(&mut st, &me(), NOTE, &[h(HunkMode::InsertBefore, "Delta", "A ")]).unwrap();
        let e = propose(&mut st, &other(), NOTE, &[h(HunkMode::InsertAfter, "gamma.\n\n", "B ")]).unwrap_err();
        assert!(matches!(e, ProposalError::Overlap { .. }));
    }

    #[test]
    fn touching_and_disjoint_proposals_allowed() {
        let mut st = ProposalStore::new();
        propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "beta", "B")]).unwrap();
        // touches the end of "beta" (insertion at its boundary)
        propose(&mut st, &other(), NOTE, &[h(HunkMode::InsertBefore, " gamma", ",")]).unwrap();
        propose(&mut st, &other(), NOTE, &[h(HunkMode::Replace, "Delta", "D")]).unwrap();
        assert_eq!(st.open_for(PATH).len(), 3);
    }

    #[test]
    fn resolved_proposals_do_not_block() {
        let mut st = ProposalStore::new();
        let a = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "beta", "B")]).unwrap();
        st.reject(&a, 1, None, 5).unwrap();
        propose(&mut st, &other(), NOTE, &[h(HunkMode::Replace, "beta", "b2")]).unwrap();
        // other notes never clash
        st.propose_edit(&me(), "other.md", NOTE, &content_hash(NOTE), &[h(HunkMode::Replace, "beta", "x")], None, 0)
            .unwrap();
    }

    #[test]
    fn accept_applies_and_returns_provenance_edits() {
        let mut st = ProposalStore::new();
        let id = propose(
            &mut st,
            &me(),
            NOTE,
            &[h(HunkMode::Replace, "beta", "BETA"), h(HunkMode::Append, "", "Zeta.\n")],
        )
        .unwrap();
        let acc = st.accept(&id, 1, Some(NOTE), 2000).unwrap();
        let want = "# Title\n\nAlpha BETA gamma.\n\nDelta epsilon.\nZeta.\n";
        assert_eq!(acc.new_text.as_deref(), Some(want));
        assert_eq!(acc.new_hash.as_deref(), Some(content_hash(want).as_str()));
        assert_eq!(acc.state, ProposalState::Accepted);
        assert_eq!(acc.origin, Origin::agent("claude-code", "s1", Some(&id), AgentHow::Accepted));
        let mut prov = NoteProvenance::new(NOTE, Origin::User);
        prov.apply_edits(want, &acc.edits, acc.origin.clone()).unwrap();
        let s = prov.segments(0..want.chars().count());
        let agent_chars: usize = s.iter().filter(|g| g.origin.kind() == "agent").map(|g| g.to - g.from).sum();
        assert_eq!(agent_chars, "BETA".len() + "Zeta.\n".len());
        let p = st.get(&id).unwrap();
        assert_eq!(p.state, ProposalState::Accepted);
        assert_eq!(p.revision, 2);
        assert_eq!(p.resolved_ms, Some(2000));
    }

    #[test]
    fn stale_revision_accept_refused() {
        let mut st = ProposalStore::new();
        let id = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "beta", "BETA")]).unwrap();
        let rev = st.user_modify(&id, 1, 0, "Beta").unwrap();
        assert_eq!(rev, 2);
        // the UI still shows revision 1
        let e = st.accept(&id, 1, Some(NOTE), 0).unwrap_err();
        assert_eq!(e, ProposalError::StaleRevision { seen: 1, current: 2 });
        let e = st.reject(&id, 1, None, 0).unwrap_err();
        assert_eq!(e, ProposalError::StaleRevision { seen: 1, current: 2 });
        assert_eq!(st.get(&id).unwrap().state, ProposalState::Pending);
        // the right revision works
        st.accept(&id, 2, Some(NOTE), 0).unwrap();
    }

    #[test]
    fn accept_refused_when_note_text_changed_underneath() {
        let mut st = ProposalStore::new();
        let id = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "beta", "BETA")]).unwrap();
        let changed = NOTE.replace("Delta", "DELTA");
        let e = st.accept(&id, 1, Some(&changed), 0).unwrap_err();
        assert!(matches!(e, ProposalError::TextChanged { .. }));
        // after the caller re-anchors, the same revision is accepted
        assert!(st.text_changed(PATH, &changed, 0).is_empty());
        let acc = st.accept(&id, 1, Some(&changed), 0).unwrap();
        assert_eq!(acc.new_text.unwrap(), changed.replace("beta", "BETA"));
    }

    #[test]
    fn user_modified_accept_is_accepted_modified() {
        let mut st = ProposalStore::new();
        let id = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "beta", "BETA")]).unwrap();
        st.user_modify(&id, 1, 0, "Beta!").unwrap();
        let acc = st.accept(&id, 2, Some(NOTE), 0).unwrap();
        assert_eq!(acc.state, ProposalState::AcceptedModified);
        assert!(acc.new_text.unwrap().contains("Alpha Beta! gamma"));
        assert_eq!(acc.origin, Origin::agent("claude-code", "s1", Some(&id), AgentHow::AcceptedModified));
        let outs = st.take_outcomes("s1", 0);
        assert_eq!(outs.len(), 1);
        assert!(outs[0].user_changed);
        assert_eq!(outs[0].changes, vec![(0, "Beta!".to_string())]);
        let j = st.get(&id).unwrap().to_agent_json();
        assert_eq!(j["hunks"][0]["final_text"], "Beta!");
        assert_eq!(j["hunks"][0]["proposed"], "BETA");
    }

    #[test]
    fn user_modify_back_to_original_is_plain_accept() {
        let mut st = ProposalStore::new();
        let id = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "beta", "BETA")]).unwrap();
        let r = st.user_modify(&id, 1, 0, "x").unwrap();
        let r = st.user_modify(&id, r, 0, "BETA").unwrap();
        assert_eq!(st.accept(&id, r, Some(NOTE), 0).unwrap().state, ProposalState::Accepted);
        assert!(st.user_modify(&id, r + 1, 0, "y").is_err());
    }

    #[test]
    fn reject_with_reason_queues_outcome() {
        let mut st = ProposalStore::new();
        let id = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "beta", "BETA")]).unwrap();
        st.reject(&id, 1, Some("too loud\nsecond line ignored"), 50).unwrap();
        let p = st.get(&id).unwrap();
        assert_eq!(p.state, ProposalState::Rejected);
        assert_eq!(p.reason.as_deref(), Some("too loud"));
        assert_eq!(st.outcome_count("s1"), 1);
        assert_eq!(st.outcome_count("s2"), 0);
        let o = st.take_outcomes("s1", 0).remove(0);
        assert_eq!(o.to_json()["reason"], "too loud");
        assert_eq!(o.to_json()["state"], "rejected");
        // resolved proposals cannot be resolved again
        assert!(matches!(st.accept(&id, 2, Some(NOTE), 0), Err(ProposalError::WrongState { .. })));
        assert!(matches!(st.reject(&id, 2, None, 0), Err(ProposalError::WrongState { .. })));
    }

    #[test]
    fn withdraw_only_by_owning_session() {
        let mut st = ProposalStore::new();
        let id = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "beta", "BETA")]).unwrap();
        assert_eq!(st.withdraw(&id, "s2", 0), Err(ProposalError::NotOwner));
        assert_eq!(st.get(&id).unwrap().state, ProposalState::Pending);
        st.withdraw(&id, "s1", 0).unwrap();
        assert_eq!(st.get(&id).unwrap().state, ProposalState::Withdrawn);
        assert!(matches!(st.withdraw(&id, "s1", 0), Err(ProposalError::WrongState { .. })));
        // the agent did it itself: no outcome
        assert_eq!(st.outcome_count("s1"), 0);
        assert_eq!(st.withdraw("p99", "s1", 0), Err(ProposalError::NotFound("p99".into())));
    }

    #[test]
    fn external_change_reanchors_by_exact_text() {
        let mut st = ProposalStore::new();
        let id = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "Delta", "D")]).unwrap();
        let changed = format!("Intro line.\n{NOTE}");
        assert!(st.text_changed(PATH, &changed, 0).is_empty());
        let p = st.get(&id).unwrap();
        assert_eq!(p.state, ProposalState::Pending);
        assert_eq!(p.revision, 1);
        let a = &p.anchors[0];
        assert_eq!(hunks::slice_cp(&changed, a.start, a.end), Some("Delta"));
        assert_eq!(p.anchor_hash.as_deref(), Some(content_hash(&changed).as_str()));
    }

    #[test]
    fn external_change_of_anchored_text_is_conflict() {
        let mut st = ProposalStore::new();
        let id = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "Delta", "D")]).unwrap();
        let keep = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "Alpha", "A")]).unwrap();
        let changed = NOTE.replace("Delta", "Delt");
        assert_eq!(st.text_changed(PATH, &changed, 77), vec![id.clone()]);
        let p = st.get(&id).unwrap();
        assert_eq!(p.state, ProposalState::Conflict);
        assert_eq!(p.revision, 2);
        assert_eq!(st.get(&keep).unwrap().state, ProposalState::Pending);
        // the agent is told
        let outs = st.take_outcomes("s1", 0);
        assert_eq!(outs.len(), 1);
        assert_eq!(outs[0].state, ProposalState::Conflict);
        assert_eq!(outs[0].at_ms, 77);
        // a conflict can only be rejected or withdrawn
        assert!(matches!(st.accept(&id, 2, Some(&changed), 0), Err(ProposalError::WrongState { .. })));
        st.reject(&id, 2, None, 0).unwrap();
    }

    #[test]
    fn external_change_making_anchor_ambiguous_is_conflict() {
        let mut st = ProposalStore::new();
        let id = propose(&mut st, &me(), NOTE, &[h(HunkMode::InsertAfter, "epsilon", "!")]).unwrap();
        let changed = format!("{NOTE}epsilon again\n");
        assert_eq!(st.text_changed(PATH, &changed, 0), vec![id.clone()]);
        // conflict stays conflict even if the text comes back
        st.text_changed(PATH, NOTE, 0);
        assert_eq!(st.get(&id).unwrap().state, ProposalState::Conflict);
        st.withdraw(&id, "s1", 0).unwrap();
    }

    #[test]
    fn editor_edits_move_anchors() {
        let mut st = ProposalStore::new();
        let id = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "Delta", "D")]).unwrap();
        // user types "New " at the start of the note
        let new = format!("New {NOTE}");
        assert!(st.text_edited(PATH, &new, &[(0..0, 4)], 0).is_empty());
        let p = st.get(&id).unwrap();
        assert_eq!(hunks::slice_cp(&new, p.anchors[0].start, p.anchors[0].end), Some("Delta"));
        assert_eq!(p.revision, 1);
        let acc = st.accept(&id, 1, Some(&new), 0).unwrap();
        assert_eq!(acc.new_text.unwrap(), new.replace("Delta", "D"));
    }

    #[test]
    fn editor_edit_inside_anchor_is_conflict() {
        let mut st = ProposalStore::new();
        let id = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "Delta", "D")]).unwrap();
        let at = hunks::find_all(NOTE, "Delta")[0];
        let mut chars: Vec<char> = NOTE.chars().collect();
        chars.insert(at + 2, 'x');
        let new: String = chars.into_iter().collect();
        assert_eq!(st.text_edited(PATH, &new, &[(at + 2..at + 2, 1)], 0), vec![id.clone()]);
        assert_eq!(st.get(&id).unwrap().state, ProposalState::Conflict);
    }

    #[test]
    fn editor_typing_at_anchor_edges_keeps_proposal() {
        let mut st = ProposalStore::new();
        let rep = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "Delta", "D")]).unwrap();
        let after = propose(&mut st, &me(), NOTE, &[h(HunkMode::InsertAfter, "Alpha", "!")]).unwrap();
        let at = hunks::find_all(NOTE, "Delta")[0];
        let a_end = hunks::find_all(NOTE, "Alpha")[0] + 5;
        // type "_" right after "Alpha" and right before "Delta"
        let mut chars: Vec<char> = NOTE.chars().collect();
        chars.insert(at, '_');
        chars.insert(a_end, '_');
        let new: String = chars.into_iter().collect();
        let c = st.text_edited(PATH, &new, &[(a_end..a_end, 1), (at..at, 1)], 0);
        assert!(c.is_empty(), "{c:?}");
        let pa = st.get(&after).unwrap();
        // insert_after stays glued to "Alpha"
        assert_eq!(pa.anchors[0].start, a_end);
        let pr = st.get(&rep).unwrap();
        assert_eq!(hunks::slice_cp(&new, pr.anchors[0].start, pr.anchors[0].end), Some("Delta"));
    }

    #[test]
    fn accept_moves_other_pending_proposals() {
        let mut st = ProposalStore::new();
        let a = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "Alpha", "A much longer alpha")]).unwrap();
        let b = propose(&mut st, &other(), NOTE, &[h(HunkMode::Replace, "epsilon", "eps")]).unwrap();
        let acc = st.accept(&a, 1, Some(NOTE), 0).unwrap();
        let t1 = acc.new_text.unwrap();
        let pb = st.get(&b).unwrap();
        assert_eq!(hunks::slice_cp(&t1, pb.anchors[0].start, pb.anchors[0].end), Some("epsilon"));
        let t2 = st.accept(&b, 1, Some(&t1), 0).unwrap().new_text.unwrap();
        assert_eq!(t2, NOTE.replace("Alpha", "A much longer alpha").replace("epsilon", "eps"));
    }

    #[test]
    fn accept_conflicts_comment_on_replaced_text() {
        let mut st = ProposalStore::new();
        let e = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "beta gamma", "x")]).unwrap();
        let c = st.propose_comment(&other(), PATH, NOTE, &content_hash(NOTE), "gamma", "reword?", 0).unwrap().id.clone();
        st.accept(&e, 1, Some(NOTE), 0).unwrap();
        assert_eq!(st.get(&c).unwrap().state, ProposalState::Conflict);
    }

    #[test]
    fn comment_needs_unique_anchor_and_changes_nothing() {
        let mut st = ProposalStore::new();
        let hash = content_hash(NOTE);
        let e = st.propose_comment(&me(), PATH, NOTE, &hash, "a", "x", 0).unwrap_err();
        assert!(matches!(e, ProposalError::Hunk(HunkError::MatchCount { count, .. }) if count > 1));
        assert!(st.propose_comment(&me(), PATH, NOTE, &hash, "gamma", "  ", 0).is_err());
        let id = st.propose_comment(&me(), PATH, NOTE, &hash, "gamma", "reword?", 0).unwrap().id.clone();
        // comments do not block edits
        propose(&mut st, &other(), NOTE, &[h(HunkMode::Replace, "gamma", "g")]).unwrap();
        let acc = st.accept(&id, 1, None, 0).unwrap();
        assert!(acc.new_text.is_none() && acc.edits.is_empty());
        assert!(st.user_modify(&id, 2, 0, "x").is_err());
    }

    #[test]
    fn comment_status_reports_anchor_and_remark_not_a_replace_hunk() {
        let mut st = ProposalStore::new();
        let p = st.propose_comment(&me(), PATH, NOTE, &content_hash(NOTE), "gamma", "reword?", 0).unwrap();
        let j = p.to_agent_json();
        let h = &j["hunks"][0];
        assert_eq!(h["anchor_text"], "gamma");
        assert_eq!(h["comment"], "reword?");
        assert!(h.get("mode").is_none() && h.get("proposed").is_none(), "{h}");
    }

    #[test]
    fn other_kinds_carry_payload_and_refuse_duplicates() {
        let mut st = ProposalStore::new();
        let pl = json!({"to": "b.md", "rewrites": []});
        let id = st.propose_other(&me(), ProposalKind::Move, PATH, None, pl.clone(), Some("tidy"), 0).unwrap().id.clone();
        let e = st.propose_other(&other(), ProposalKind::Move, PATH, None, json!({}), None, 0).unwrap_err();
        assert_eq!(e, ProposalError::Overlap { with: id.clone() });
        assert!(st.propose_other(&me(), ProposalKind::Edit, PATH, None, json!({}), None, 0).is_err());
        let acc = st.accept(&id, 1, None, 0).unwrap();
        assert_eq!(acc.payload, pl);
        assert_eq!(acc.kind, ProposalKind::Move);
        // canvas: the caller marks a broken op proposal as conflict
        let c = st
            .propose_other(&me(), ProposalKind::Canvas, "b.canvas", Some("ABC"), json!({"ops": []}), None, 0)
            .unwrap()
            .id
            .clone();
        assert_eq!(st.get(&c).unwrap().base_hash.as_deref(), Some("abc"));
        assert!(st.mark_conflict(&c, "node n1 is gone", 3).unwrap());
        assert!(!st.mark_conflict(&c, "again", 3).unwrap());
        assert_eq!(st.get(&c).unwrap().to_agent_json()["conflict"], "node n1 is gone");
    }

    #[test]
    fn accept_edit_needs_text() {
        let mut st = ProposalStore::new();
        let id = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "beta", "B")]).unwrap();
        assert!(matches!(st.accept(&id, 1, None, 0), Err(ProposalError::BadInput(_))));
        assert!(matches!(st.accept("nope", 1, Some(NOTE), 0), Err(ProposalError::NotFound(_))));
    }

    #[test]
    fn outcomes_are_per_session_bounded_and_taken_once() {
        let mut st = ProposalStore::new();
        for i in 0..(OUTCOMES_MAX + 5) {
            let id = st.propose_other(&me(), ProposalKind::Props, &format!("n{i}.md"), None, json!({}), None, 0).unwrap().id.clone();
            st.reject(&id, 1, None, i as u64).unwrap();
        }
        assert_eq!(st.outcome_count("s1"), OUTCOMES_MAX);
        let first = st.take_outcomes("s1", 3);
        assert_eq!(first.len(), 3);
        assert_eq!(first[0].at_ms, 5); // oldest five dropped
        assert_eq!(st.take_outcomes("s1", 0).len(), OUTCOMES_MAX - 3);
        assert!(st.take_outcomes("s1", 0).is_empty());
        assert!(st.take_outcomes("nobody", 0).is_empty());
    }

    #[test]
    fn list_filters_and_pages() {
        let mut st = ProposalStore::new();
        for i in 0..5 {
            let who = if i % 2 == 0 { me() } else { other() };
            st.propose_other(&who, ProposalKind::Create, &format!("n{i}.md"), None, json!({}), None, 0).unwrap();
        }
        let mine = ListFilter { session: Some("s1".into()), ..Default::default() };
        assert_eq!(st.list(&mine).0.len(), 3);
        let page = ListFilter { session: Some("s1".into()), limit: 2, ..Default::default() };
        let (p1, next) = st.list(&page);
        assert_eq!(p1.len(), 2);
        let (p2, next2) = st.list(&ListFilter { after: next, ..page.clone() });
        assert_eq!(p2.len(), 1);
        assert_eq!(next2, None);
        assert_eq!(p2[0].path, "n4.md");
        st.withdraw("p1", "s1", 0).unwrap();
        let f = ListFilter { state: Some(ProposalState::Withdrawn), ..Default::default() };
        assert_eq!(st.list(&f).0.len(), 1);
        let f = ListFilter { ids: Some(vec!["p2".into(), "p3".into()]), path: Some("n2.md".into()), ..Default::default() };
        assert_eq!(st.list(&f).0[0].id, "p3");
    }

    #[test]
    fn agent_json_has_no_session_ids() {
        let mut st = ProposalStore::new();
        let id = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "beta", "B")]).unwrap();
        let j = st.get(&id).unwrap().to_agent_json();
        let s = j.to_string();
        assert!(!s.contains("\"s1\""));
        assert_eq!(j["state"], "pending");
        assert_eq!(j["hunks"][0]["changed_by_user"], false);
    }

    #[test]
    fn store_json_round_trip_and_validation() {
        let mut st = ProposalStore::new();
        let a = propose(&mut st, &me(), NOTE, &[h(HunkMode::Replace, "beta", "B"), h(HunkMode::Append, "", "end")]).unwrap();
        st.user_modify(&a, 1, 1, "END").unwrap();
        let b = propose(&mut st, &other(), NOTE, &[h(HunkMode::Replace, "Delta", "D")]).unwrap();
        st.reject(&b, 1, Some("no"), 9).unwrap();
        st.propose_other(&me(), ProposalKind::Canvas, "c.canvas", Some("ab"), json!({"ops": [1]}), None, 0).unwrap();
        let j = st.to_json();
        let back = ProposalStore::from_json(&j).unwrap();
        assert_eq!(back.all(), st.all());
        assert_eq!(back.outcome_count("s2"), 1);
        assert_eq!(back.to_json(), j);
        // ids continue after reload
        let mut back = back;
        let c = propose(&mut back, &me(), NOTE, &[h(HunkMode::Replace, "Title", "T")]).unwrap();
        assert_eq!(c, "p4");
        let mut bad = j.clone();
        bad["version"] = json!(2);
        assert!(ProposalStore::from_json(&bad).is_err());
        let mut bad = j.clone();
        bad["proposals"][0]["state"] = json!("maybe");
        assert!(ProposalStore::from_json(&bad).is_err());
        let mut bad = j;
        bad["next_seq"] = json!(1);
        assert!(ProposalStore::from_json(&bad).is_err());
    }

    #[test]
    fn multibyte_anchors_use_code_points() {
        let text = "Grüße 👋🏽 und 日本語 text\n";
        let mut st = ProposalStore::new();
        let id = st
            .propose_edit(&me(), PATH, text, &content_hash(text), &[h(HunkMode::Replace, "日本語", "にほんご")], None, 0)
            .unwrap()
            .id
            .clone();
        let p = st.get(&id).unwrap();
        assert_eq!(hunks::slice_cp(text, p.anchors[0].start, p.anchors[0].end), Some("日本語"));
        let new = format!("👍{text}");
        st.text_edited(PATH, &new, &[(0..0, 1)], 0);
        let acc = st.accept(&id, 1, Some(&new), 0).unwrap();
        assert_eq!(acc.new_text.unwrap(), new.replace("日本語", "にほんご"));
        assert_eq!(acc.edits, vec![(14..17, 4)]); // 13 in the old text + the 👍
    }

    #[test]
    fn store_size_is_bounded_and_resolved_go_first() {
        let mut st = ProposalStore::new();
        let blob = "x".repeat(1024 * 1024 + 512 * 1024); // 1.5 MiB each
        let mut ids = Vec::new();
        let mut refused = None;
        for i in 0..40 {
            let who = Owner::new("a", &format!("s{i}"));
            match st.propose_other(&who, ProposalKind::Create, &format!("n{i}.md"), None, json!({"content": blob}), None, 0) {
                Ok(p) => ids.push(p.id.clone()),
                Err(e) => {
                    refused = Some(e);
                    break;
                }
            }
        }
        assert!(matches!(refused, Some(ProposalError::Full(_))), "{refused:?}");
        let stored: usize = st.all().iter().map(stored_size).sum();
        assert!(stored <= STORE_BYTES_MAX, "{stored}");
        // a resolved proposal makes room; open ones are never dropped
        st.reject(&ids[0], 1, None, 1).unwrap();
        let who = Owner::new("a", "late");
        st.propose_other(&who, ProposalKind::Create, "late.md", None, json!({"content": blob}), None, 2).unwrap();
        assert!(st.get(&ids[0]).is_none());
        assert!(ids[1..].iter().all(|id| st.get(id).is_some()));
        assert!(st.to_json().to_string().len() <= STORE_BYTES_MAX + 64 * 1024);
        assert_eq!(st.take_pruned().map(|p| p.dropped), Some(1), "dropping for room is reported");
    }

    #[test]
    fn resolved_proposals_are_forgotten_and_outcome_sessions_bounded() {
        let mut st = ProposalStore::new();
        let id = st.propose_other(&me(), ProposalKind::Props, "a.md", None, json!({}), None, 0).unwrap().id.clone();
        st.withdraw(&id, "s1", 10).unwrap();
        st.prune(10 + RESOLVED_KEEP_MS);
        assert!(st.get(&id).is_some());
        st.prune(11 + RESOLVED_KEEP_MS);
        assert!(st.get(&id).is_none());
        for i in 0..(OUTCOME_SESSIONS_MAX + 10) {
            let who = Owner::new("a", &format!("gone{i}"));
            let id = st.propose_other(&who, ProposalKind::Props, &format!("n{i}.md"), None, json!({}), None, 0).unwrap().id.clone();
            st.reject(&id, 1, None, 100 + i as u64).unwrap();
        }
        assert_eq!(st.to_json()["outcomes"].as_array().unwrap().len(), OUTCOME_SESSIONS_MAX);
        let last = format!("gone{}", OUTCOME_SESSIONS_MAX + 9);
        assert_eq!(st.outcome_count(&last), 1);
        assert_eq!(st.outcome_count("gone0"), 0);
    }

    #[test]
    fn open_proposals_expire_with_an_outcome() {
        let mut st = ProposalStore::new();
        let id = st.propose_other(&me(), ProposalKind::Props, "a.md", None, json!({}), None, 0).unwrap().id.clone();
        assert!(st.prune(OPEN_TTL_MS).is_empty());
        assert_eq!(st.prune(OPEN_TTL_MS + 1), vec![id.clone()]);
        assert_eq!(st.get(&id).unwrap().state, ProposalState::Expired);
        let out = st.take_outcomes("s1", 0);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].state, ProposalState::Expired);
        let back = ProposalStore::from_json(&st.to_json()).unwrap();
        assert_eq!(back.get(&id).unwrap().state, ProposalState::Expired);
    }

    #[test]
    fn pruning_is_reported_once_and_proposals_are_kept_long() {
        assert!(OPEN_TTL_MS >= 90 * 24 * 3600 * 1000);
        assert!(RESOLVED_KEEP_MS >= 30 * 24 * 3600 * 1000);
        let mut st = ProposalStore::new();
        assert_eq!(st.take_pruned(), None);
        let open = st.propose_other(&me(), ProposalKind::Props, "a.md", None, json!({}), None, 0).unwrap().id.clone();
        let done = st.propose_other(&me(), ProposalKind::Props, "b.md", None, json!({}), None, 0).unwrap().id.clone();
        st.withdraw(&done, "s1", 10).unwrap();
        st.prune(10 + RESOLVED_KEEP_MS);
        assert_eq!(st.take_pruned(), None, "nothing is due yet");
        st.prune(11 + RESOLVED_KEEP_MS);
        let p = st.take_pruned().expect("removal is reported");
        assert_eq!(p, Pruned { expired: 0, forgotten: 1, dropped: 0 });
        let text = p.describe();
        assert!(text.contains("1 done for more than 30 days removed"), "{text}");
        assert_eq!(st.take_pruned(), None, "reported once");
        assert!(st.get(&done).is_none());
        assert!(st.get(&open).unwrap().state.is_open());
        st.prune(OPEN_TTL_MS);
        assert_eq!(st.take_pruned(), None, "the open one is not due yet");
        st.prune(OPEN_TTL_MS + 1);
        let p = st.take_pruned().expect("expiry is reported");
        assert_eq!(p, Pruned { expired: 1, forgotten: 0, dropped: 0 });
        let text = p.describe();
        assert!(text.contains("1 open for more than 90 days expired"), "{text}");
        assert_eq!(st.take_pruned(), None, "reported once");
        assert_eq!(st.get(&open).unwrap().state, ProposalState::Expired);
        // not part of the stored state
        let back = ProposalStore::from_json(&st.to_json()).unwrap();
        assert_eq!(back.clone().take_pruned(), None);
    }
}
