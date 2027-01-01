// SPDX-License-Identifier: GPL-3.0-or-later
//! Per-character provenance overlay (design §11.5–§11.9).
//!
//! Every code point of a note has an [`Origin`]. A [`NoteProvenance`]
//! stores them run-length encoded (`start..end` -> origin id) plus an
//! origins table, bound to the sha256 content hash of the exact text it
//! describes: a text with another hash is never described by a stale
//! overlay (it falls back to `unknown`, never to a guess).
//!
//! How origins change:
//! - [`NoteProvenance::apply_edit`]: an edit made in opensidian (user
//!   typing, an accepted proposal, a direct agent edit). The inserted code
//!   points get exactly the origin of the edit. They never inherit the
//!   origin of a neighbouring run, so typing at the edge of an agent span
//!   creates `user` text (the boundary rule).
//! - [`NoteProvenance::apply_external`]: the file changed outside the
//!   editor. The last known text is diffed against the new one per
//!   character ([`crate::diff`]); unchanged code points keep their origin,
//!   new ones become `external`, or `agent_claimed` when a [`Claim`] for
//!   the exact new hash is pending (within [`CLAIM_WINDOW_MS`]).
//! - [`ClaimBook::submit`]: a claim that arrives after the change it
//!   describes relabels the still-`external` code points of that change.
//!
//! Claims only ever produce `agent_claimed`, only on code points that are
//! new in the claimed change, and never touch code points tracked as
//! `user` (§11.9 "rules that keep claims honest").
//!
//! Units are code points throughout; the editor converts from UTF-16 at
//! its boundary (see [`crate::hunks::LineIndex`]).

use std::collections::HashMap;
use std::ops::Range;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::diff::{self, SpanKind};
use crate::hunks::content_hash;

/// Claims and file changes are matched within this window, either order.
pub const CLAIM_WINDOW_MS: u64 = 2 * 60 * 1000;
/// Longest claim `note` (code points), as the spool keeps it.
pub const CLAIM_NOTE_MAX: usize = 200;
/// Most `ranges` one claim may list.
pub const CLAIM_RANGES_MAX: usize = 1024;
/// Claims one agent session may have waiting for their file change.
pub const CLAIMS_PENDING_PER_SESSION: usize = 64;
/// Claims waiting in one vault in all; past this the oldest is dropped.
pub const CLAIMS_PENDING_MAX: usize = 1024;

/// Overlay file format version written by [`NoteProvenance::to_json`].
pub const OVERLAY_VERSION: u64 = 1;

/// How agent text got into the note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentHow {
    /// The user accepted a proposal as proposed.
    Accepted,
    /// The user edited the proposal before accepting it.
    AcceptedModified,
    /// Direct-edit tier (`note_edit`).
    Direct,
}

/// Who wrote a code point.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "origin", rename_all = "snake_case")]
pub enum Origin {
    /// Typed or pasted by the user in opensidian.
    User,
    /// Written by an agent through opensidian (verified).
    Agent {
        client: String,
        session: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proposal: Option<String>,
        how: AgentHow,
    },
    /// Changed on disk by an agent that claimed it (self-declared).
    AgentClaimed {
        client: String,
        session: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// Changed outside opensidian; we do not guess who wrote it.
    External,
    /// Existed before tracking started (or the overlay was lost).
    Unknown,
}

impl Origin {
    /// The origin's kind as used in the agent API and the summary.
    pub fn kind(&self) -> &'static str {
        match self {
            Origin::User => "user",
            Origin::Agent { .. } => "agent",
            Origin::AgentClaimed { .. } => "agent_claimed",
            Origin::External => "external",
            Origin::Unknown => "unknown",
        }
    }

    /// Shorthand for an agent origin.
    pub fn agent(client: &str, session: &str, proposal: Option<&str>, how: AgentHow) -> Origin {
        Origin::Agent {
            client: client.into(),
            session: session.into(),
            proposal: proposal.map(Into::into),
            how,
        }
    }
}

/// One run of equal origin, in code points of the described text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    pub start: usize,
    pub end: usize,
    /// Index into [`NoteProvenance::origins`].
    pub origin: u32,
}

/// A segment for `note_read(provenance: true)` (§11.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub from: usize,
    pub to: usize,
    pub origin: Origin,
}

impl Segment {
    /// `{from, to, origin, client?, proposal?, how?, verified?}`; session ids and
    /// claim notes stay out of what agents get.
    pub fn to_json(&self) -> Value {
        let mut v = json!({"from": self.from, "to": self.to, "origin": self.origin.kind()});
        let m = v.as_object_mut().expect("object");
        match &self.origin {
            Origin::Agent { client, proposal, how, .. } => {
                m.insert("client".into(), json!(client));
                if let Some(p) = proposal {
                    m.insert("proposal".into(), json!(p));
                }
                m.insert("how".into(), serde_json::to_value(how).expect("how"));
            }
            Origin::AgentClaimed { client, .. } => {
                // a claim names its sender as the sender likes: nothing checks who it is
                m.insert("client".into(), json!(client));
                m.insert("verified".into(), json!(false));
            }
            _ => {}
        }
        v
    }
}

/// Code points per origin kind (§11.7 `note_provenance`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Summary {
    pub total: usize,
    pub user: usize,
    pub agent: usize,
    pub agent_claimed: usize,
    pub external: usize,
    pub unknown: usize,
}

impl Summary {
    /// Counts plus shares (0..1, three decimals; all 0 for an empty note).
    pub fn to_json(&self) -> Value {
        let share = |n: usize| -> f64 {
            if self.total == 0 {
                0.0
            } else {
                (n as f64 / self.total as f64 * 1000.0).round() / 1000.0
            }
        };
        json!({
            "total": self.total,
            "counts": {
                "user": self.user, "agent": self.agent, "agent_claimed": self.agent_claimed,
                "external": self.external, "unknown": self.unknown,
            },
            "shares": {
                "user": share(self.user), "agent": share(self.agent),
                "agent_claimed": share(self.agent_claimed),
                "external": share(self.external), "unknown": share(self.unknown),
            },
        })
    }
}

/// A whole-file fact ("created by agent X via proposal P", "renamed by
/// agent", "properties changed by agent").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fact {
    pub what: String,
    pub origin: Origin,
    pub at_ms: u64,
}

/// The code points an unclaimed external change introduced, kept for a
/// claim that arrives after the change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnclaimedChange {
    pub hash: String,
    pub at_ms: u64,
    pub ranges: Vec<Range<usize>>,
}

/// Errors of the overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProvError {
    /// The text given does not have the hash the overlay describes.
    StaleOverlay { overlay: String, text: String },
    /// An edit range outside the text or inconsistent with the new text.
    BadEdit(String),
    /// Overlay JSON that cannot be trusted.
    BadOverlay(String),
}

impl std::fmt::Display for ProvError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProvError::StaleOverlay { overlay, text } => {
                write!(f, "provenance overlay describes {overlay}, text is {text}")
            }
            ProvError::BadEdit(m) => write!(f, "bad edit: {m}"),
            ProvError::BadOverlay(m) => write!(f, "bad overlay: {m}"),
        }
    }
}

impl std::error::Error for ProvError {}

/// Provenance of one note's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteProvenance {
    hash: String,
    len: usize,
    origins: Vec<Origin>,
    runs: Vec<Run>,
    pub facts: Vec<Fact>,
    /// Last external change nobody claimed yet (see [`ClaimBook::submit`]).
    pub unclaimed: Option<UnclaimedChange>,
}

fn norm_hash(h: &str) -> String {
    h.trim().to_ascii_lowercase()
}

impl NoteProvenance {
    /// Every code point of `text` has `origin`.
    pub fn new(text: &str, origin: Origin) -> NoteProvenance {
        let len = text.chars().count();
        let runs = if len == 0 { vec![] } else { vec![Run { start: 0, end: len, origin: 0 }] };
        NoteProvenance {
            hash: content_hash(text),
            len,
            origins: vec![origin],
            runs,
            facts: vec![],
            unclaimed: None,
        }
    }

    /// A note seen for the first time: everything `unknown`.
    pub fn unknown(text: &str) -> NoteProvenance {
        NoteProvenance::new(text, Origin::Unknown)
    }

    pub fn hash(&self) -> &str {
        &self.hash
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn runs(&self) -> &[Run] {
        &self.runs
    }

    pub fn origins(&self) -> &[Origin] {
        &self.origins
    }

    /// Does this overlay describe `text`?
    pub fn describes(&self, text: &str) -> bool {
        self.hash == content_hash(text)
    }

    /// This overlay if it describes `text`, else a fresh `unknown` one: a
    /// stale overlay is detected, never trusted (§11.6).
    pub fn for_text(overlay: Option<NoteProvenance>, text: &str) -> NoteProvenance {
        match overlay {
            Some(p) if p.describes(text) => p,
            _ => NoteProvenance::unknown(text),
        }
    }

    /// Origin of the code point at `pos`.
    pub fn origin_at(&self, pos: usize) -> Option<&Origin> {
        let i = self.runs.partition_point(|r| r.end <= pos);
        let r = self.runs.get(i)?;
        (r.start <= pos).then(|| &self.origins[r.origin as usize])
    }

    fn intern(&mut self, o: Origin) -> u32 {
        if let Some(i) = self.origins.iter().position(|x| *x == o) {
            return i as u32;
        }
        self.origins.push(o);
        (self.origins.len() - 1) as u32
    }

    fn push_run(runs: &mut Vec<Run>, start: usize, end: usize, origin: u32) {
        if start >= end {
            return;
        }
        if let Some(last) = runs.last_mut() {
            if last.origin == origin && last.end == start {
                last.end = end;
                return;
            }
        }
        runs.push(Run { start, end, origin });
    }

    /// Copy the runs covering `old` (old coordinates) to start at `at`.
    fn copy_runs(&self, out: &mut Vec<Run>, old: Range<usize>, at: usize) {
        let i = self.runs.partition_point(|r| r.end <= old.start);
        for r in &self.runs[i..] {
            if r.start >= old.end {
                break;
            }
            let s = r.start.max(old.start);
            let e = r.end.min(old.end);
            Self::push_run(out, at + (s - old.start), at + (e - old.start), r.origin);
        }
    }

    /// An edit made in opensidian: code points `from..to` of the current
    /// text were replaced by `inserted` code points of `origin`, giving
    /// `new_text`. The inserted code points get `origin` and nothing else
    /// (boundary rule: they never inherit a neighbour's origin).
    pub fn apply_edit(
        &mut self,
        new_text: &str,
        from: usize,
        to: usize,
        inserted: usize,
        origin: Origin,
    ) -> Result<(), ProvError> {
        self.apply_edits(new_text, &[(from..to, inserted)], origin)
    }

    /// Several non-overlapping edits against the current text (sorted by
    /// position; e.g. the changes of [`crate::hunks::Applied`]), all with
    /// one origin.
    pub fn apply_edits(
        &mut self,
        new_text: &str,
        edits: &[(Range<usize>, usize)],
        origin: Origin,
    ) -> Result<(), ProvError> {
        let mut prev_end = 0usize;
        let mut new_len = self.len;
        for (r, ins) in edits {
            if r.start > r.end || r.end > self.len {
                return Err(ProvError::BadEdit(format!(
                    "range {}..{} outside text of {} code points",
                    r.start, r.end, self.len
                )));
            }
            if r.start < prev_end {
                return Err(ProvError::BadEdit("edits overlap or are not sorted".into()));
            }
            prev_end = r.end;
            new_len = new_len - (r.end - r.start) + ins;
        }
        let actual = new_text.chars().count();
        if actual != new_len {
            return Err(ProvError::BadEdit(format!(
                "new text has {actual} code points, the edits give {new_len}"
            )));
        }
        let id = self.intern(origin);
        let mut out = Vec::with_capacity(self.runs.len() + 2 * edits.len());
        let (mut old_pos, mut new_pos) = (0usize, 0usize);
        for (r, ins) in edits {
            self.copy_runs(&mut out, old_pos..r.start, new_pos);
            new_pos += r.start - old_pos;
            Self::push_run(&mut out, new_pos, new_pos + ins, id);
            new_pos += ins;
            old_pos = r.end;
        }
        self.copy_runs(&mut out, old_pos..self.len, new_pos);
        self.runs = out;
        self.len = new_len;
        self.hash = content_hash(new_text);
        self.unclaimed = None;
        self.compact();
        Ok(())
    }

    /// The file changed outside opensidian from `old_text` (which this
    /// overlay must describe) to `new_text`. Unchanged code points keep
    /// their origin; new ones become `agent_claimed` when `claims` holds a
    /// live claim for `path` and the new hash (restricted to its ranges, if
    /// any), else `external`. Returns the id of the claim used, if any.
    pub fn apply_external(
        &mut self,
        old_text: &str,
        new_text: &str,
        path: &str,
        claims: &mut ClaimBook,
        now_ms: u64,
    ) -> Result<Option<String>, ProvError> {
        let old_hash = content_hash(old_text);
        if old_hash != self.hash {
            return Err(ProvError::StaleOverlay { overlay: self.hash.clone(), text: old_hash });
        }
        let new_hash = content_hash(new_text);
        if new_hash == self.hash {
            return Ok(None);
        }
        let d = diff::diff(old_text, new_text);
        let ext = self.intern(Origin::External);
        let mut out = Vec::new();
        let mut inserted: Vec<Range<usize>> = Vec::new();
        for s in d.spans() {
            match s.kind {
                SpanKind::Equal => self.copy_runs(&mut out, s.old.clone(), s.new.start),
                SpanKind::Delete => {}
                SpanKind::Insert => {
                    Self::push_run(&mut out, s.new.start, s.new.end, ext);
                    inserted.push(s.new.clone());
                }
            }
        }
        self.runs = out;
        self.len = new_text.chars().count();
        self.hash = new_hash.clone();
        self.unclaimed = None;
        claims.expire(now_ms);
        let used = match claims.take(path, &new_hash) {
            Some(c) => {
                self.label_claimed(&c, &inserted);
                Some(c.id)
            }
            None => {
                if !inserted.is_empty() {
                    self.unclaimed = Some(UnclaimedChange { hash: new_hash, at_ms: now_ms, ranges: inserted });
                }
                None
            }
        };
        self.compact();
        Ok(used)
    }

    /// Relabel `external` code points inside `changed` (and inside the
    /// claim's ranges, when given) as `agent_claimed`. Anything else, `user`
    /// in particular, is left alone.
    fn label_claimed(&mut self, c: &Claim, changed: &[Range<usize>]) {
        let mut targets: Vec<Range<usize>> = Vec::new();
        for ch in changed {
            match &c.ranges {
                None => targets.push(ch.clone()),
                Some(rs) => {
                    for r in rs {
                        let s = r.start.max(ch.start);
                        let e = r.end.min(ch.end);
                        if s < e {
                            targets.push(s..e);
                        }
                    }
                }
            }
        }
        if targets.is_empty() {
            return;
        }
        targets.sort_by_key(|t| (t.start, t.end));
        let claimed = self.intern(Origin::AgentClaimed {
            client: c.client.clone(),
            session: c.session.clone(),
            note: c.note.clone(),
        });
        let ext = self.intern(Origin::External);
        let mut out = Vec::with_capacity(self.runs.len() + targets.len() * 2);
        for r in &self.runs {
            if r.origin != ext {
                Self::push_run(&mut out, r.start, r.end, r.origin);
                continue;
            }
            // split this external run by the targets
            let mut pos = r.start;
            for t in &targets {
                let s = t.start.max(pos);
                let e = t.end.min(r.end);
                if s >= e {
                    continue;
                }
                Self::push_run(&mut out, pos, s, ext);
                Self::push_run(&mut out, s, e, claimed);
                pos = e;
            }
            Self::push_run(&mut out, pos, r.end, ext);
        }
        self.runs = out;
        self.compact();
    }

    /// The user resets a span to `external` ("this was not the agent").
    /// Only agent / agent_claimed code points change.
    pub fn reset_to_external(&mut self, range: Range<usize>) {
        let ext = self.intern(Origin::External);
        let mut out = Vec::with_capacity(self.runs.len() + 2);
        let runs = std::mem::take(&mut self.runs);
        for r in runs {
            let agentish = matches!(
                self.origins[r.origin as usize],
                Origin::Agent { .. } | Origin::AgentClaimed { .. }
            );
            let s = range.start.max(r.start);
            let e = range.end.min(r.end);
            if !agentish || s >= e {
                Self::push_run(&mut out, r.start, r.end, r.origin);
                continue;
            }
            Self::push_run(&mut out, r.start, s, r.origin);
            Self::push_run(&mut out, s, e, ext);
            Self::push_run(&mut out, e, r.end, r.origin);
        }
        self.runs = out;
        self.compact();
    }

    /// Drop unused origins and renumber; merge neighbouring runs.
    fn compact(&mut self) {
        let mut map: HashMap<u32, u32> = HashMap::new();
        let mut origins = Vec::new();
        let mut runs: Vec<Run> = Vec::with_capacity(self.runs.len());
        for r in &self.runs {
            let id = *map.entry(r.origin).or_insert_with(|| {
                origins.push(self.origins[r.origin as usize].clone());
                (origins.len() - 1) as u32
            });
            Self::push_run(&mut runs, r.start, r.end, id);
        }
        self.origins = origins;
        self.runs = runs;
    }

    /// Code points per origin kind.
    pub fn summary(&self) -> Summary {
        let mut s = Summary { total: self.len, ..Summary::default() };
        for r in &self.runs {
            let n = r.end - r.start;
            match self.origins[r.origin as usize] {
                Origin::User => s.user += n,
                Origin::Agent { .. } => s.agent += n,
                Origin::AgentClaimed { .. } => s.agent_claimed += n,
                Origin::External => s.external += n,
                Origin::Unknown => s.unknown += n,
            }
        }
        s
    }

    /// Segments clipped to `range` (code points), adjacent code points with
    /// the same origin record as one segment.
    pub fn segments(&self, range: Range<usize>) -> Vec<Segment> {
        let end = range.end.min(self.len);
        let mut out: Vec<Segment> = Vec::new();
        for r in &self.runs {
            let s = r.start.max(range.start);
            let e = r.end.min(end);
            if s >= e {
                continue;
            }
            out.push(Segment { from: s, to: e, origin: self.origins[r.origin as usize].clone() });
        }
        out
    }

    /// `note_provenance` result: summary, segments and whole-file facts.
    pub fn report_json(&self) -> Value {
        json!({
            "content_hash": self.hash,
            "summary": self.summary().to_json(),
            "segments": self.segments(0..self.len).iter().map(Segment::to_json).collect::<Vec<_>>(),
            "facts": self.facts.iter().map(|f| json!({
                "what": f.what, "origin": f.origin.kind(), "at_ms": f.at_ms,
            })).collect::<Vec<_>>(),
        })
    }

    /// Overlay file JSON (§11.6): runs as `[start, end, origin id]`.
    pub fn to_json(&self) -> Value {
        json!({
            "version": OVERLAY_VERSION,
            "content_hash": self.hash,
            "len": self.len,
            "origins": self.origins,
            "runs": self.runs.iter().map(|r| json!([r.start, r.end, r.origin])).collect::<Vec<_>>(),
            "facts": self.facts,
            "unclaimed": self.unclaimed,
        })
    }

    /// Parse an overlay file; anything inconsistent is refused (the caller
    /// then falls back to `unknown`).
    pub fn from_json(v: &Value) -> Result<NoteProvenance, ProvError> {
        let bad = |m: &str| ProvError::BadOverlay(m.to_string());
        if v.get("version").and_then(Value::as_u64) != Some(OVERLAY_VERSION) {
            return Err(bad("unsupported version"));
        }
        let hash = v.get("content_hash").and_then(Value::as_str).ok_or_else(|| bad("content_hash"))?;
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad("content_hash is not sha256 hex"));
        }
        let len = v.get("len").and_then(Value::as_u64).ok_or_else(|| bad("len"))? as usize;
        let origins: Vec<Origin> = serde_json::from_value(v.get("origins").cloned().unwrap_or(Value::Null))
            .map_err(|e| ProvError::BadOverlay(format!("origins: {e}")))?;
        let raw = v.get("runs").and_then(Value::as_array).ok_or_else(|| bad("runs"))?;
        let mut runs = Vec::with_capacity(raw.len());
        let mut pos = 0usize;
        for r in raw {
            let a = r.as_array().filter(|a| a.len() == 3).ok_or_else(|| bad("run shape"))?;
            let n = |i: usize| a[i].as_u64().ok_or_else(|| bad("run value"));
            let (s, e, o) = (n(0)? as usize, n(1)? as usize, n(2)?);
            if s != pos || e <= s {
                return Err(bad("runs are not contiguous"));
            }
            if o as usize >= origins.len() {
                return Err(bad("origin id out of range"));
            }
            runs.push(Run { start: s, end: e, origin: o as u32 });
            pos = e;
        }
        if pos != len {
            return Err(bad("runs do not cover the text"));
        }
        let facts = match v.get("facts") {
            None | Some(Value::Null) => vec![],
            Some(f) => serde_json::from_value(f.clone()).map_err(|e| ProvError::BadOverlay(format!("facts: {e}")))?,
        };
        let unclaimed = match v.get("unclaimed") {
            None | Some(Value::Null) => None,
            Some(u) => Some(serde_json::from_value(u.clone()).map_err(|e| ProvError::BadOverlay(format!("unclaimed: {e}")))?),
        };
        let mut p = NoteProvenance { hash: norm_hash(hash), len, origins, runs, facts, unclaimed };
        p.compact();
        Ok(p)
    }
}

/// "The file at `path` with content hash `content_hash` was written by
/// me" (§11.9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub id: String,
    pub path: String,
    pub content_hash: String,
    /// Code-point ranges the agent says it wrote; None = every changed one.
    pub ranges: Option<Vec<Range<usize>>>,
    pub client: String,
    pub session: String,
    pub note: Option<String>,
    pub at_ms: u64,
}

/// Outcome of [`ClaimBook::submit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimStatus {
    /// Applied to a change already seen.
    Matched,
    /// Waiting for the file change (up to [`CLAIM_WINDOW_MS`]).
    Pending,
}

impl ClaimStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ClaimStatus::Matched => "matched",
            ClaimStatus::Pending => "pending",
        }
    }
}

/// Pending claims, waiting for their file change.
#[derive(Debug, Clone, Default)]
pub struct ClaimBook {
    pending: Vec<Claim>,
    next_id: u64,
}

impl ClaimBook {
    pub fn new() -> ClaimBook {
        ClaimBook::default()
    }

    /// A fresh claim id (`c1`, `c2`, …).
    pub fn next_id(&mut self) -> String {
        self.next_id += 1;
        format!("c{}", self.next_id)
    }

    pub fn pending(&self) -> &[Claim] {
        &self.pending
    }

    /// Drop claims older than the window; returns them so the caller can
    /// log them ("unmatched claims are dropped and logged").
    pub fn expire(&mut self, now_ms: u64) -> Vec<Claim> {
        let (keep, dropped): (Vec<Claim>, Vec<Claim>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|c| now_ms.saturating_sub(c.at_ms) <= CLAIM_WINDOW_MS);
        self.pending = keep;
        dropped
    }

    /// Live claims of `session` still waiting (expired ones dropped first).
    pub fn waiting_for(&mut self, session: &str, now_ms: u64) -> usize {
        self.expire(now_ms);
        self.pending.iter().filter(|c| c.session == session).count()
    }

    /// Remove and return the oldest live claim for `path` + `hash`.
    pub fn take(&mut self, path: &str, hash: &str) -> Option<Claim> {
        let h = norm_hash(hash);
        let i = self.pending.iter().position(|c| c.path == path && norm_hash(&c.content_hash) == h)?;
        Some(self.pending.remove(i))
    }

    /// A claim arrives. If `note` (the overlay of `claim.path`, if the app
    /// has one) already describes the claimed hash and its last external
    /// change is unclaimed and within the window, that change's code points
    /// become `agent_claimed` now. Otherwise the claim waits for the file
    /// change.
    pub fn submit(&mut self, mut claim: Claim, note: Option<&mut NoteProvenance>, now_ms: u64) -> ClaimStatus {
        claim.content_hash = norm_hash(&claim.content_hash);
        claim.at_ms = now_ms;
        self.expire(now_ms);
        if let Some(n) = note {
            if n.hash == claim.content_hash {
                if let Some(u) = n.unclaimed.take() {
                    if u.hash == n.hash && now_ms.saturating_sub(u.at_ms) <= CLAIM_WINDOW_MS {
                        n.label_claimed(&claim, &u.ranges);
                        return ClaimStatus::Matched;
                    }
                }
            }
        }
        if self.pending.len() >= CLAIMS_PENDING_MAX {
            self.pending.remove(0);
        }
        self.pending.push(claim);
        ClaimStatus::Pending
    }
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;

    const T0: u64 = 1_800_000_000_000;

    fn agent() -> Origin {
        Origin::agent("claude", "s1", Some("p1"), AgentHow::Accepted)
    }

    fn kinds(p: &NoteProvenance) -> String {
        // one letter per code point: u a c e ?
        let mut s = String::new();
        for i in 0..p.len() {
            s.push(match p.origin_at(i).unwrap() {
                Origin::User => 'u',
                Origin::Agent { .. } => 'a',
                Origin::AgentClaimed { .. } => 'c',
                Origin::External => 'e',
                Origin::Unknown => '?',
            });
        }
        s
    }

    fn claim(book: &mut ClaimBook, path: &str, text: &str, ranges: Option<Vec<Range<usize>>>) -> Claim {
        Claim {
            id: book.next_id(),
            path: path.into(),
            content_hash: content_hash(text),
            ranges,
            client: "codex".into(),
            session: "s9".into(),
            note: Some("refactor".into()),
            at_ms: 0,
        }
    }

    /// user text "hello world" then agent inserts " big" after "hello".
    fn mixed() -> (NoteProvenance, String) {
        let mut p = NoteProvenance::new("hello world", Origin::User);
        let t = "hello big world";
        p.apply_edit(t, 5, 5, 4, agent()).unwrap();
        (p, t.to_string())
    }

    #[test]
    fn new_and_run_length() {
        let p = NoteProvenance::unknown("héllo 😀");
        assert_eq!(p.len(), 7);
        assert_eq!(p.runs().len(), 1);
        assert_eq!(kinds(&p), "???????");
        assert!(p.describes("héllo 😀"));
        assert!(!p.describes("hello 😀"));
        let e = NoteProvenance::unknown("");
        assert!(e.is_empty());
        assert!(e.runs().is_empty());
        assert_eq!(e.origin_at(0), None);
    }

    #[test]
    fn agent_insert_then_user_edits_inside() {
        let (mut p, t) = mixed();
        assert_eq!(kinds(&p), "uuuuuaaaauuuuuu");
        assert_eq!(p.runs().len(), 3);
        // user fixes one letter inside the agent span: "big" -> "bog"
        let t2 = t.replacen("big", "bog", 1);
        p.apply_edit(&t2, 7, 8, 1, Origin::User).unwrap();
        assert_eq!(kinds(&p), "uuuuuaauauuuuuu");
        assert!(p.describes(&t2));
    }

    #[test]
    fn typing_at_agent_span_edge_yields_user() {
        let (mut p, t) = mixed();
        // agent span is 5..9 (" big"); type right after its end
        let t2 = format!("{}X{}", &t[..9], &t[9..]);
        p.apply_edit(&t2, 9, 9, 1, Origin::User).unwrap();
        assert_eq!(p.origin_at(9), Some(&Origin::User));
        assert_eq!(kinds(&p), "uuuuuaaaauuuuuuu");
        // and right before its start
        let t3 = format!("{}Y{}", &t2[..5], &t2[5..]);
        p.apply_edit(&t3, 5, 5, 1, Origin::User).unwrap();
        assert_eq!(p.origin_at(5), Some(&Origin::User));
        assert_eq!(kinds(&p), "uuuuuuaaaauuuuuuu");
        // agent typing at a user edge stays agent, too (no inheritance either way)
        let t4 = format!("Z{t3}");
        p.apply_edit(&t4, 0, 0, 1, agent()).unwrap();
        assert_eq!(p.origin_at(0), Some(&agent()));
    }

    #[test]
    fn replacing_inside_agent_span_by_user() {
        let mut p = NoteProvenance::new("abcdef", agent());
        p.apply_edit("abXYef", 2, 4, 2, Origin::User).unwrap();
        assert_eq!(kinds(&p), "aauuaa");
        // deleting everything user-typed leaves the agent runs merged again
        p.apply_edit("abef", 2, 4, 0, Origin::User).unwrap();
        assert_eq!(kinds(&p), "aaaa");
        assert_eq!(p.runs().len(), 1);
        assert_eq!(p.origins().len(), 1);
    }

    #[test]
    fn multi_edit_from_hunks() {
        use crate::hunks::{apply_hunks, Hunk, HunkMode};
        let base = "one two three";
        let mut p = NoteProvenance::new(base, Origin::User);
        let a = apply_hunks(
            base,
            &content_hash(base),
            &[Hunk::new(HunkMode::Replace, "one", "1"), Hunk::new(HunkMode::Append, "", "!!")],
        )
        .unwrap();
        let edits: Vec<_> = a.changes.iter().map(|c| (c.base_start..c.base_end, c.new_end - c.new_start)).collect();
        p.apply_edits(&a.text, &edits, Origin::agent("claude", "s1", None, AgentHow::Direct)).unwrap();
        assert_eq!(a.text, "1 two three!!");
        assert_eq!(kinds(&p), "auuuuuuuuuuaa");
    }

    #[test]
    fn bad_edits_refused() {
        let mut p = NoteProvenance::new("abc", Origin::User);
        assert!(matches!(p.apply_edit("abcd", 2, 9, 1, Origin::User), Err(ProvError::BadEdit(_))));
        assert!(matches!(p.apply_edit("abc", 1, 1, 1, Origin::User), Err(ProvError::BadEdit(_))));
        assert!(matches!(
            p.apply_edits("xxxx", &[(1..2, 1), (0..1, 1)], Origin::User),
            Err(ProvError::BadEdit(_))
        ));
        // unchanged after failures
        assert_eq!(kinds(&p), "uuu");
        assert!(p.describes("abc"));
    }

    #[test]
    fn external_change_keeps_unchanged_origins() {
        let (mut p, t) = mixed();
        let mut book = ClaimBook::new();
        let new = t.replace("world", "word!");
        let used = p.apply_external(&t, &new, "n.md", &mut book, T0).unwrap();
        assert_eq!(used, None);
        // "hello big wor" kept; "ld" -> "d!" is one replaced block (the
        // lone "d" is folded into the change), so "d!" is external
        assert_eq!(kinds(&p), "uuuuuaaaauuuuee");
        assert!(p.describes(&new));
        assert!(p.unclaimed.is_some());
    }

    #[test]
    fn external_change_one_word_not_whole_line() {
        let mut p = NoteProvenance::new("the quick brown fox\n", Origin::User);
        let mut book = ClaimBook::new();
        p.apply_external("the quick brown fox\n", "the quick red fox\n", "n.md", &mut book, T0).unwrap();
        let s = p.summary();
        assert_eq!(s.external, 3);
        assert_eq!(s.user, 15);
    }

    #[test]
    fn stale_overlay_refused_and_falls_back() {
        let mut p = NoteProvenance::new("abc", Origin::User);
        let mut book = ClaimBook::new();
        let e = p.apply_external("abd", "abde", "n.md", &mut book, T0).unwrap_err();
        assert!(matches!(e, ProvError::StaleOverlay { .. }));
        let q = NoteProvenance::for_text(Some(p.clone()), "zzz");
        assert_eq!(kinds(&q), "???");
        let r = NoteProvenance::for_text(Some(p), "abc");
        assert_eq!(kinds(&r), "uuu");
    }

    #[test]
    fn external_no_change_is_noop() {
        let (mut p, t) = mixed();
        let before = p.clone();
        let mut book = ClaimBook::new();
        assert_eq!(p.apply_external(&t, &t, "n.md", &mut book, T0).unwrap(), None);
        assert_eq!(p, before);
    }

    #[test]
    fn claim_before_change_labels_new_chars() {
        let (mut p, t) = mixed();
        let new = format!("{t}\nadded by codex");
        let mut book = ClaimBook::new();
        let c = claim(&mut book, "n.md", &new, None);
        assert_eq!(book.submit(c, None, T0), ClaimStatus::Pending);
        let used = p.apply_external(&t, &new, "n.md", &mut book, T0 + 30_000).unwrap();
        assert_eq!(used.as_deref(), Some("c1"));
        assert!(book.pending().is_empty());
        let k = kinds(&p);
        assert_eq!(&k[..15], "uuuuuaaaauuuuuu");
        assert!(k[15..].chars().all(|c| c == 'c'), "{k}");
        assert!(p.unclaimed.is_none());
        match p.origin_at(20).unwrap() {
            Origin::AgentClaimed { client, note, .. } => {
                assert_eq!(client, "codex");
                assert_eq!(note.as_deref(), Some("refactor"));
            }
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn claim_after_change_within_window() {
        let mut p = NoteProvenance::new("abc", Origin::User);
        let mut book = ClaimBook::new();
        p.apply_external("abc", "abcXYZ", "n.md", &mut book, T0).unwrap();
        assert_eq!(kinds(&p), "uuueee");
        let c = claim(&mut book, "n.md", "abcXYZ", None);
        assert_eq!(book.submit(c, Some(&mut p), T0 + 119_000), ClaimStatus::Matched);
        assert_eq!(kinds(&p), "uuuccc");
        assert!(book.pending().is_empty());
    }

    #[test]
    fn claim_after_change_outside_window_stays_external() {
        let mut p = NoteProvenance::new("abc", Origin::User);
        let mut book = ClaimBook::new();
        p.apply_external("abc", "abcXYZ", "n.md", &mut book, T0).unwrap();
        let c = claim(&mut book, "n.md", "abcXYZ", None);
        assert_eq!(book.submit(c, Some(&mut p), T0 + CLAIM_WINDOW_MS + 1), ClaimStatus::Pending);
        assert_eq!(kinds(&p), "uuueee");
    }

    #[test]
    fn claim_before_change_expires() {
        let mut p = NoteProvenance::new("abc", Origin::User);
        let mut book = ClaimBook::new();
        let c = claim(&mut book, "n.md", "abcX", None);
        book.submit(c, None, T0);
        p.apply_external("abc", "abcX", "n.md", &mut book, T0 + CLAIM_WINDOW_MS + 1).unwrap();
        assert_eq!(kinds(&p), "uuue");
        assert!(book.pending().is_empty());
        // expire reports what it dropped
        let c = claim(&mut book, "n.md", "zz", None);
        book.submit(c, None, T0);
        assert_eq!(book.expire(T0 + CLAIM_WINDOW_MS + 5).len(), 1);
    }

    #[test]
    fn claim_bound_to_exact_hash_and_path() {
        let mut p = NoteProvenance::new("abc", Origin::User);
        let mut book = ClaimBook::new();
        // claim for a different hash (a later edit) does not match
        let c = claim(&mut book, "n.md", "abcX!", None);
        book.submit(c, None, T0);
        // claim for the right hash but another note does not match
        let c = claim(&mut book, "other.md", "abcX", None);
        book.submit(c, None, T0);
        p.apply_external("abc", "abcX", "n.md", &mut book, T0 + 1).unwrap();
        assert_eq!(kinds(&p), "uuue");
        assert_eq!(book.pending().len(), 2);
        // upper-case hex still matches the exact hash
        let mut q = NoteProvenance::new("abc", Origin::User);
        let mut c = claim(&mut book, "n.md", "abcY", None);
        c.content_hash = c.content_hash.to_uppercase();
        book.submit(c, None, T0);
        q.apply_external("abc", "abcY", "n.md", &mut book, T0 + 1).unwrap();
        assert_eq!(kinds(&q), "uuuc");
    }

    #[test]
    fn claim_cannot_relabel_user_chars() {
        // claim ranges cover the whole text, but only the new code points
        // of the change may become agent_claimed; user text stays user.
        let (mut p, t) = mixed();
        let new = format!("{t}!");
        let mut book = ClaimBook::new();
        let c = claim(&mut book, "n.md", &new, Some(vec![0..100]));
        book.submit(c, None, T0);
        p.apply_external(&t, &new, "n.md", &mut book, T0).unwrap();
        assert_eq!(kinds(&p), "uuuuuaaaauuuuuuc");
        assert_eq!(p.summary().user, 11);

        // late claim for a text whose change touched nothing user-owned
        // relabels only the external chars of that change
        let mut q = NoteProvenance::new("user", Origin::User);
        q.apply_external("user", "user+", "n.md", &mut book, T0).unwrap();
        let c = claim(&mut book, "n.md", "user+", Some(vec![0..5]));
        assert_eq!(book.submit(c, Some(&mut q), T0 + 10), ClaimStatus::Matched);
        assert_eq!(kinds(&q), "uuuuc");

        // a forged "unclaimed" record covering user text cannot relabel it
        let mut r = NoteProvenance::new("mine", Origin::User);
        r.apply_external("mine", "mine2", "n.md", &mut book, T0).unwrap();
        r.unclaimed.as_mut().unwrap().ranges = vec![0..5];
        let c = claim(&mut book, "n.md", "mine2", None);
        assert_eq!(book.submit(c, Some(&mut r), T0 + 10), ClaimStatus::Matched);
        assert_eq!(kinds(&r), "uuuuc");
    }

    #[test]
    fn claim_ranges_restrict_labelling() {
        let mut p = NoteProvenance::new("ab", Origin::User);
        let mut book = ClaimBook::new();
        let c = claim(&mut book, "n.md", "abXYZW", Some(vec![3..5]));
        book.submit(c, None, T0);
        p.apply_external("ab", "abXYZW", "n.md", &mut book, T0).unwrap();
        assert_eq!(kinds(&p), "uuecce");
    }

    #[test]
    fn claim_never_labels_unknown_unchanged_text() {
        let mut p = NoteProvenance::unknown("old text");
        let mut book = ClaimBook::new();
        let c = claim(&mut book, "n.md", "old text!", Some(vec![0..9]));
        book.submit(c, None, T0);
        p.apply_external("old text", "old text!", "n.md", &mut book, T0).unwrap();
        assert_eq!(kinds(&p), "????????c");
    }

    #[test]
    fn reset_to_external_only_touches_agent_text() {
        let (mut p, _) = mixed();
        p.reset_to_external(3..7);
        assert_eq!(kinds(&p), "uuuuueeaauuuuuu");
        p.reset_to_external(0..100);
        assert_eq!(kinds(&p), "uuuuueeeeuuuuuu");
    }

    #[test]
    fn summary_and_shares() {
        let (p, _) = mixed();
        let s = p.summary();
        assert_eq!((s.total, s.user, s.agent, s.agent_claimed, s.external, s.unknown), (15, 11, 4, 0, 0, 0));
        let j = s.to_json();
        assert_eq!(j["shares"]["agent"], json!(0.267));
        assert_eq!(j["shares"]["user"], json!(0.733));
        assert_eq!(NoteProvenance::unknown("").summary().to_json()["shares"]["unknown"], json!(0.0));
    }

    #[test]
    fn segments_for_note_read() {
        let (p, _) = mixed();
        let all = p.segments(0..p.len());
        assert_eq!(all.len(), 3);
        assert_eq!((all[1].from, all[1].to), (5, 9));
        let j = all[1].to_json();
        assert_eq!(j["origin"], "agent");
        assert_eq!(j["client"], "claude");
        assert_eq!(j["proposal"], "p1");
        assert_eq!(j["how"], "accepted");
        assert!(j.get("session").is_none());
        assert_eq!(all[0].to_json(), json!({"from": 0, "to": 5, "origin": "user"}));
        // clipped window
        let w = p.segments(7..12);
        assert_eq!(w.len(), 2);
        assert_eq!((w[0].from, w[0].to, w[1].from, w[1].to), (7, 9, 9, 12));
        assert!(p.segments(20..30).is_empty());
    }

    #[test]
    fn claimed_segments_say_they_are_unverified() {
        let s = Segment {
            from: 0,
            to: 3,
            origin: Origin::AgentClaimed { client: "codex".into(), session: "s".into(), note: Some("n".into()) },
        };
        let j = s.to_json();
        assert_eq!(j["origin"], "agent_claimed");
        assert_eq!(j["client"], "codex");
        assert_eq!(j["verified"], false);
        assert!(j.get("session").is_none() && j.get("note").is_none());
        // text written through opensidian carries no such flag
        let a = Segment { from: 0, to: 3, origin: Origin::agent("claude", "s", None, AgentHow::Direct) };
        assert!(a.to_json().get("verified").is_none());
    }

    #[test]
    fn same_origin_record_merges_different_records_do_not() {
        let mut p = NoteProvenance::new("ab", agent());
        p.apply_edit("abc", 2, 2, 1, agent()).unwrap();
        assert_eq!(p.segments(0..3).len(), 1);
        p.apply_edit("abcd", 3, 3, 1, Origin::agent("claude", "s1", Some("p2"), AgentHow::Accepted)).unwrap();
        assert_eq!(p.segments(0..4).len(), 2);
    }

    #[test]
    fn emoji_combining_cjk_code_points() {
        // 👍🏽 = 2 cp, e + U+0301 = 2 cp, 漢字 = 2 cp
        let base = "a👍🏽e\u{301}漢字";
        let mut p = NoteProvenance::new(base, Origin::User);
        assert_eq!(p.len(), 7);
        // agent replaces the skin tone modifier only (cp 2)
        let t = "a👍🏿e\u{301}漢字";
        p.apply_edit(t, 2, 3, 1, agent()).unwrap();
        assert_eq!(kinds(&p), "uuauuuu");
        let mut book = ClaimBook::new();
        let t2 = "a👍🏿e\u{301}漢語字";
        p.apply_external(t, t2, "n.md", &mut book, T0).unwrap();
        assert_eq!(kinds(&p), "uuauuueu");
    }

    #[test]
    fn json_round_trip() {
        let (mut p, t) = mixed();
        p.facts.push(Fact { what: "created".into(), origin: agent(), at_ms: T0 });
        let mut book = ClaimBook::new();
        let t2 = format!("{t}?");
        p.apply_external(&t, &t2, "n.md", &mut book, T0).unwrap();
        let v = p.to_json();
        assert_eq!(v["version"], 1);
        assert_eq!(v["runs"][1], json!([5, 9, 1]));
        assert_eq!(v["origins"][1]["origin"], "agent");
        let text = serde_json::to_string(&v).unwrap();
        let q = NoteProvenance::from_json(&serde_json::from_str(&text).unwrap()).unwrap();
        assert_eq!(p, q);
        assert!(q.describes(&t2));
        let r = p.report_json();
        assert_eq!(r["facts"][0]["what"], "created");
        assert_eq!(r["segments"].as_array().unwrap().len(), 4);
    }

    #[test]
    fn bad_overlay_json_refused() {
        let (p, _) = mixed();
        let good = p.to_json();
        let mutate = |f: &dyn Fn(&mut Value)| {
            let mut v = good.clone();
            f(&mut v);
            NoteProvenance::from_json(&v)
        };
        assert!(mutate(&|_| {}).is_ok());
        assert!(mutate(&|v| v["version"] = json!(2)).is_err());
        assert!(mutate(&|v| v["content_hash"] = json!("abc")).is_err());
        assert!(mutate(&|v| v["len"] = json!(99)).is_err());
        assert!(mutate(&|v| v["runs"][1] = json!([6, 9, 1])).is_err());
        assert!(mutate(&|v| v["runs"][1] = json!([5, 9, 7])).is_err());
        assert!(mutate(&|v| v["runs"][1] = json!([5, 5, 1])).is_err());
        assert!(mutate(&|v| v["origins"][0] = json!({"origin": "robot"})).is_err());
        assert!(mutate(&|v| v["runs"] = json!("x")).is_err());
    }

    #[test]
    fn random_edits_keep_runs_consistent() {
        // xorshift64*; random user/agent edits and external changes must
        // always leave contiguous, merged runs that cover the text.
        let mut s: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut rnd = |n: usize| -> usize {
            s ^= s >> 12;
            s ^= s << 25;
            s ^= s >> 27;
            (s.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 33) as usize % n.max(1)
        };
        let alphabet: Vec<char> = "ab é😀漢\n".chars().collect();
        let mut text: Vec<char> = "start text\n".chars().collect();
        let mut p = NoteProvenance::new(&text.iter().collect::<String>(), Origin::User);
        let mut book = ClaimBook::new();
        for step in 0..400 {
            let from = rnd(text.len() + 1);
            let to = from + rnd((text.len() - from).min(4) + 1);
            let ins: Vec<char> = (0..rnd(4)).map(|_| alphabet[rnd(alphabet.len())]).collect();
            let old: String = text.iter().collect();
            text.splice(from..to, ins.iter().copied());
            let new: String = text.iter().collect();
            match step % 3 {
                0 => p.apply_edit(&new, from, to, ins.len(), Origin::User).unwrap(),
                1 => p.apply_edit(&new, from, to, ins.len(), agent()).unwrap(),
                _ => {
                    p.apply_external(&old, &new, "n.md", &mut book, T0).unwrap();
                }
            }
            assert!(p.describes(&new));
            assert_eq!(p.len(), text.len());
            let mut pos = 0;
            for (i, r) in p.runs().iter().enumerate() {
                assert_eq!(r.start, pos);
                assert!(r.end > r.start);
                if i > 0 {
                    assert_ne!(p.runs()[i - 1].origin, r.origin);
                }
                pos = r.end;
            }
            assert_eq!(pos, text.len());
            assert!(p.origins().len() <= p.runs().len().max(1));
            if step % 3 == 0 {
                for i in from..from + ins.len() {
                    assert_eq!(p.origin_at(i), Some(&Origin::User));
                }
            }
        }
    }
}
