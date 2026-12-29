// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact-text edit engine behind `note_propose_edit` and `note_edit`
//! (design §12.4 item 11, §12.5 item 19).
//!
//! An agent never sends offsets. Each hunk anchors on `old_text`, which
//! must occur exactly once in the note (overlapping occurrences count: in
//! `"aaa"` the text `"aa"` occurs twice). When it does not, the error
//! carries the match count so the agent can add context and retry. All
//! hunks of one call are located against the *same* base text — the
//! version whose sha256 hex is `base_hash` — and applied together or not
//! at all.
//!
//! Offsets in results are Unicode code points (what the editor's
//! provenance and anchoring use). [`LineIndex`] and the free functions at
//! the bottom convert between code points, UTF-8 bytes, UTF-16 units
//! (CodeMirror / the webview) and 0-based line numbers.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fmt;

/// sha256 hex (lowercase) of the UTF-8 content: the `content_hash` every
/// read tool returns and every write tool takes back as `base_hash`.
pub fn content_hash(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// How a hunk changes the note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HunkMode {
    Replace,
    InsertBefore,
    InsertAfter,
    Append,
}

impl HunkMode {
    pub fn parse(s: &str) -> Option<HunkMode> {
        match s {
            "replace" => Some(HunkMode::Replace),
            "insert_before" => Some(HunkMode::InsertBefore),
            "insert_after" => Some(HunkMode::InsertAfter),
            "append" => Some(HunkMode::Append),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            HunkMode::Replace => "replace",
            HunkMode::InsertBefore => "insert_before",
            HunkMode::InsertAfter => "insert_after",
            HunkMode::Append => "append",
        }
    }
}

/// One `{old_text, new_text, mode}` hunk as sent by the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old_text: String,
    pub new_text: String,
    pub mode: HunkMode,
}

impl Hunk {
    pub fn new(mode: HunkMode, old_text: &str, new_text: &str) -> Hunk {
        Hunk { old_text: old_text.into(), new_text: new_text.into(), mode }
    }

    /// Parse the `hunks` array of a tool call. Shape errors name the hunk.
    pub fn parse_all(v: &Value) -> Result<Vec<Hunk>, HunkError> {
        let arr = v.as_array().ok_or_else(|| HunkError::Malformed {
            index: None,
            reason: "`hunks` must be an array".into(),
        })?;
        if arr.len() > HUNKS_MAX {
            return Err(HunkError::Malformed {
                index: None,
                reason: format!("at most {HUNKS_MAX} hunks per call ({} given); split the change", arr.len()),
            });
        }
        let mut out = Vec::with_capacity(arr.len());
        for (i, h) in arr.iter().enumerate() {
            let bad = |reason: &str| HunkError::Malformed { index: Some(i), reason: reason.into() };
            let obj = h.as_object().ok_or_else(|| bad("a hunk must be an object"))?;
            let mode = obj
                .get("mode")
                .and_then(Value::as_str)
                .and_then(HunkMode::parse)
                .ok_or_else(|| bad("`mode` must be replace, insert_before, insert_after or append"))?;
            let new_text = obj
                .get("new_text")
                .and_then(Value::as_str)
                .ok_or_else(|| bad("`new_text` must be a string"))?;
            let old_text = match obj.get("old_text") {
                None | Some(Value::Null) => "",
                Some(Value::String(s)) => s.as_str(),
                Some(_) => return Err(bad("`old_text` must be a string")),
            };
            out.push(Hunk::new(mode, old_text, new_text));
        }
        Ok(out)
    }
}

/// Hunks one call may carry (`note_propose_edit`, `note_edit`).
pub const HUNKS_MAX: usize = 256;

/// Why a set of hunks was refused. Nothing is applied in any of these cases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HunkError {
    /// The note changed since the agent read it.
    BaseHashMismatch { expected: String, actual: String },
    /// No hunks at all.
    Empty,
    /// Wrong shape (from [`Hunk::parse_all`]).
    Malformed { index: Option<usize>, reason: String },
    /// `old_text` missing for a mode that anchors on it.
    MissingOldText { index: usize },
    /// `old_text` did not match exactly once.
    MatchCount { index: usize, count: usize },
    /// The hunk would leave the text unchanged.
    NoChange { index: usize },
    /// Two hunks touch the same base text.
    Overlap { first: usize, second: usize },
}

impl fmt::Display for HunkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HunkError::BaseHashMismatch { .. } => write!(
                f,
                "base_hash does not match the current note: it changed since you read it. Read it again and retry."
            ),
            HunkError::Empty => write!(f, "no hunks given"),
            HunkError::Malformed { index: Some(i), reason } => write!(f, "hunk {i}: {reason}"),
            HunkError::Malformed { index: None, reason } => write!(f, "{reason}"),
            HunkError::MissingOldText { index } => {
                write!(f, "hunk {index}: old_text is required for this mode (only append works without it)")
            }
            HunkError::MatchCount { index, count: 0 } => write!(
                f,
                "hunk {index}: old_text matched 0 times; it must match the note text exactly once (read the note again)"
            ),
            HunkError::MatchCount { index, count } => write!(
                f,
                "hunk {index}: old_text matched {count} times; it must match exactly once (include more surrounding text)"
            ),
            HunkError::NoChange { index } => write!(f, "hunk {index}: changes nothing"),
            HunkError::Overlap { first, second } => {
                write!(f, "hunks {first} and {second} touch the same text; merge them into one hunk")
            }
        }
    }
}

impl std::error::Error for HunkError {}

/// One applied change, in code points. `base_*` is the replaced range in
/// the old text, `new_*` the range of the inserted text in the new text.
/// Pure insertions have `base_start == base_end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub hunk: usize,
    pub base_start: usize,
    pub base_end: usize,
    pub new_start: usize,
    pub new_end: usize,
}

/// Result of [`apply_hunks`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub text: String,
    pub hash: String,
    /// Sorted by position; one entry per hunk.
    pub changes: Vec<Change>,
}

impl Applied {
    /// Map a code-point offset of the base text into the new text. Offsets
    /// inside a replaced range map to the end of its replacement; an
    /// insertion exactly at `pos` stays before `pos` (the old char moves).
    pub fn map_offset(&self, pos: usize) -> usize {
        let mut delta: isize = 0;
        for c in &self.changes {
            let ins = (c.new_end - c.new_start) as isize;
            let del = (c.base_end - c.base_start) as isize;
            if c.base_end <= pos {
                // insertion at or before pos, or a range wholly before it
                delta += ins - del;
            } else if c.base_start < pos {
                return c.new_end;
            } else {
                break;
            }
        }
        (pos as isize + delta) as usize
    }
}

/// Every start (code-point offset) at which `needle` occurs in `hay`,
/// overlapping occurrences included. `needle` must not be empty.
pub fn find_all(hay: &str, needle: &str) -> Vec<usize> {
    debug_assert!(!needle.is_empty());
    let mut out = Vec::new();
    let mut cp = 0usize;
    let mut last_byte = 0usize;
    let mut from = 0usize;
    while let Some(rel) = hay[from..].find(needle) {
        let at = from + rel;
        cp += hay[last_byte..at].chars().count();
        last_byte = at;
        out.push(cp);
        // step one char so overlapping matches are counted
        let step = hay[at..].chars().next().map(char::len_utf8).unwrap_or(1);
        from = at + step;
    }
    out
}

/// Planned edit against the base: replace code points `[start, end)` by
/// `text`. A stable sort keeps several insertions at one point in hunk order.
#[derive(Debug, Clone)]
struct Planned {
    hunk: usize,
    start: usize,
    end: usize,
    text: String,
}

/// Apply all hunks to `base` atomically. `base_hash` must equal
/// [`content_hash`] of `base`; otherwise nothing is located at all.
pub fn apply_hunks(base: &str, base_hash: &str, hunks: &[Hunk]) -> Result<Applied, HunkError> {
    let actual = content_hash(base);
    if !actual.eq_ignore_ascii_case(base_hash.trim()) {
        return Err(HunkError::BaseHashMismatch { expected: base_hash.to_string(), actual });
    }
    apply_unchecked(base, hunks)
}

/// [`apply_hunks`] without the hash check: for re-anchoring a proposal on
/// a newer text, where the caller has already decided which text counts.
pub fn apply_unchecked(base: &str, hunks: &[Hunk]) -> Result<Applied, HunkError> {
    if hunks.is_empty() {
        return Err(HunkError::Empty);
    }
    let base_len = base.chars().count();
    let mut plan: Vec<Planned> = Vec::with_capacity(hunks.len());
    for (i, h) in hunks.iter().enumerate() {
        if h.mode == HunkMode::Append {
            if h.new_text.is_empty() {
                return Err(HunkError::NoChange { index: i });
            }
            plan.push(Planned { hunk: i, start: base_len, end: base_len, text: h.new_text.clone() });
            continue;
        }
        if h.old_text.is_empty() {
            return Err(HunkError::MissingOldText { index: i });
        }
        let hits = find_all(base, &h.old_text);
        if hits.len() != 1 {
            return Err(HunkError::MatchCount { index: i, count: hits.len() });
        }
        let start = hits[0];
        let end = start + h.old_text.chars().count();
        let p = match h.mode {
            HunkMode::Replace => {
                if h.old_text == h.new_text {
                    return Err(HunkError::NoChange { index: i });
                }
                Planned { hunk: i, start, end, text: h.new_text.clone() }
            }
            HunkMode::InsertBefore | HunkMode::InsertAfter => {
                if h.new_text.is_empty() {
                    return Err(HunkError::NoChange { index: i });
                }
                let at = if h.mode == HunkMode::InsertBefore { start } else { end };
                Planned { hunk: i, start: at, end: at, text: h.new_text.clone() }
            }
            HunkMode::Append => unreachable!(),
        };
        plan.push(p);
    }
    // Stable sort keeps hunk order for insertions at the same point.
    plan.sort_by_key(|p| (p.start, p.end));
    for w in plan.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        let a_replaces = a.start < a.end;
        let b_replaces = b.start < b.end;
        // Ranges overlap, or an insertion point lies strictly inside a
        // replaced range. Touching ranges and inserts at a boundary are fine.
        let clash = (a_replaces && b.start < a.end)
            || (!a_replaces && b_replaces && a.start > b.start && a.start < b.end);
        if clash {
            let (x, y) = (a.hunk.min(b.hunk), a.hunk.max(b.hunk));
            return Err(HunkError::Overlap { first: x, second: y });
        }
    }
    // Insert point inside a replace range sorted *after* it never reaches
    // the window check above when ranges start equally; check pairwise.
    for a in &plan {
        for b in &plan {
            if a.start == a.end && b.start < a.start && a.start < b.end {
                let (x, y) = (a.hunk.min(b.hunk), a.hunk.max(b.hunk));
                return Err(HunkError::Overlap { first: x, second: y });
            }
        }
    }

    let idx = LineIndex::new(base);
    let mut text = String::with_capacity(base.len() + plan.iter().map(|p| p.text.len()).sum::<usize>());
    let mut changes = Vec::with_capacity(plan.len());
    let mut cursor_cp = 0usize;
    let mut new_cp = 0usize;
    for p in &plan {
        let from_b = idx.cp_to_byte(cursor_cp).unwrap();
        let to_b = idx.cp_to_byte(p.start).unwrap();
        text.push_str(&base[from_b..to_b]);
        new_cp += p.start - cursor_cp;
        let ins = p.text.chars().count();
        text.push_str(&p.text);
        changes.push(Change {
            hunk: p.hunk,
            base_start: p.start,
            base_end: p.end,
            new_start: new_cp,
            new_end: new_cp + ins,
        });
        new_cp += ins;
        cursor_cp = p.end;
    }
    text.push_str(&base[idx.cp_to_byte(cursor_cp).unwrap()..]);
    let hash = content_hash(&text);
    Ok(Applied { text, hash, changes })
}

/// Precomputed offsets of one text for repeated conversions. All offsets
/// are clamped-free: an offset past the end (or inside a multi-unit
/// character) gives `None`.
#[derive(Debug, Clone)]
pub struct LineIndex {
    /// byte offset of every char, plus `len` at the end
    bytes: Vec<usize>,
    /// UTF-16 offset of every char, plus total at the end
    utf16: Vec<usize>,
    /// code-point offset where each line starts (line 0 at 0)
    line_starts: Vec<usize>,
}

impl LineIndex {
    pub fn new(text: &str) -> LineIndex {
        let n = text.chars().count();
        let mut bytes = Vec::with_capacity(n + 1);
        let mut utf16 = Vec::with_capacity(n + 1);
        let mut line_starts = vec![0];
        let mut u = 0usize;
        for (cp, (b, c)) in text.char_indices().enumerate() {
            bytes.push(b);
            utf16.push(u);
            u += c.len_utf16();
            if c == '\n' {
                line_starts.push(cp + 1);
            }
        }
        bytes.push(text.len());
        utf16.push(u);
        LineIndex { bytes, utf16, line_starts }
    }

    /// Number of code points.
    pub fn len_cp(&self) -> usize {
        self.bytes.len() - 1
    }

    pub fn len_utf16(&self) -> usize {
        *self.utf16.last().unwrap()
    }

    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    pub fn cp_to_byte(&self, cp: usize) -> Option<usize> {
        self.bytes.get(cp).copied()
    }

    /// `None` when `byte` is not on a char boundary.
    pub fn byte_to_cp(&self, byte: usize) -> Option<usize> {
        self.bytes.binary_search(&byte).ok()
    }

    pub fn cp_to_utf16(&self, cp: usize) -> Option<usize> {
        self.utf16.get(cp).copied()
    }

    /// `None` when `unit` points between the two halves of a surrogate pair.
    pub fn utf16_to_cp(&self, unit: usize) -> Option<usize> {
        self.utf16.binary_search(&unit).ok()
    }

    /// 0-based line containing code point `cp` (`cp == len` is on the last line).
    pub fn cp_to_line(&self, cp: usize) -> Option<usize> {
        if cp > self.len_cp() {
            return None;
        }
        Some(match self.line_starts.binary_search(&cp) {
            Ok(l) => l,
            Err(l) => l - 1,
        })
    }

    /// 0-based (line, column in code points).
    pub fn cp_to_line_col(&self, cp: usize) -> Option<(usize, usize)> {
        let l = self.cp_to_line(cp)?;
        Some((l, cp - self.line_starts[l]))
    }

    /// Code point where 0-based `line` starts.
    pub fn line_start(&self, line: usize) -> Option<usize> {
        self.line_starts.get(line).copied()
    }

    /// Code point where 0-based `line` ends, excluding its `\n`.
    pub fn line_end(&self, line: usize) -> Option<usize> {
        let _ = self.line_starts.get(line)?;
        Some(match self.line_starts.get(line + 1) {
            Some(next) => next - 1,
            None => self.len_cp(),
        })
    }
}

/// Code point offset -> UTF-8 byte offset.
pub fn cp_to_byte(text: &str, cp: usize) -> Option<usize> {
    if cp == 0 {
        return Some(0);
    }
    match text.char_indices().nth(cp) {
        Some((b, _)) => Some(b),
        None if text.chars().count() == cp => Some(text.len()),
        None => None,
    }
}

/// UTF-8 byte offset -> code point offset (`None` off a char boundary).
pub fn byte_to_cp(text: &str, byte: usize) -> Option<usize> {
    if byte > text.len() || !text.is_char_boundary(byte) {
        return None;
    }
    Some(text[..byte].chars().count())
}

/// Code point offset -> UTF-16 unit offset.
pub fn cp_to_utf16(text: &str, cp: usize) -> Option<usize> {
    LineIndex::new(text).cp_to_utf16(cp)
}

/// UTF-16 unit offset -> code point offset (`None` inside a surrogate pair).
pub fn utf16_to_cp(text: &str, unit: usize) -> Option<usize> {
    LineIndex::new(text).utf16_to_cp(unit)
}

/// Slice by code-point range.
pub fn slice_cp(text: &str, start: usize, end: usize) -> Option<&str> {
    if start > end {
        return None;
    }
    let s = cp_to_byte(text, start)?;
    let e = cp_to_byte(text, end)?;
    Some(&text[s..e])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ok(base: &str, hunks: &[Hunk]) -> Applied {
        apply_hunks(base, &content_hash(base), hunks).unwrap()
    }

    fn err(base: &str, hunks: &[Hunk]) -> HunkError {
        apply_hunks(base, &content_hash(base), hunks).unwrap_err()
    }

    #[test]
    fn hash_is_sha256_hex() {
        assert_eq!(
            content_hash(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            content_hash("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn replace_once() {
        let a = ok("Hello world\n", &[Hunk::new(HunkMode::Replace, "world", "there")]);
        assert_eq!(a.text, "Hello there\n");
        assert_eq!(a.hash, content_hash("Hello there\n"));
        assert_eq!(a.changes, vec![Change { hunk: 0, base_start: 6, base_end: 11, new_start: 6, new_end: 11 }]);
    }

    #[test]
    fn replace_with_empty_deletes() {
        let a = ok("keep drop keep2", &[Hunk::new(HunkMode::Replace, "drop ", "")]);
        assert_eq!(a.text, "keep keep2");
        assert_eq!(a.changes[0].new_start, a.changes[0].new_end);
    }

    #[test]
    fn insert_before_and_after() {
        let a = ok("# T\nbody", &[Hunk::new(HunkMode::InsertBefore, "body", "intro\n")]);
        assert_eq!(a.text, "# T\nintro\nbody");
        let b = ok("# T\nbody", &[Hunk::new(HunkMode::InsertAfter, "# T", "itle")]);
        assert_eq!(b.text, "# Title\nbody");
        assert_eq!(b.changes[0].base_start, 3);
        assert_eq!(b.changes[0].base_end, 3);
    }

    #[test]
    fn append_needs_no_old_text() {
        let a = ok("a\n", &[Hunk::new(HunkMode::Append, "", "b\n")]);
        assert_eq!(a.text, "a\nb\n");
        assert_eq!(a.changes[0].new_start, 2);
        // old_text is ignored for append, even if it would not match
        let b = ok("a", &[Hunk::new(HunkMode::Append, "zzz", "!")]);
        assert_eq!(b.text, "a!");
    }

    #[test]
    fn several_appends_keep_order() {
        let a = ok("x", &[Hunk::new(HunkMode::Append, "", "1"), Hunk::new(HunkMode::Append, "", "2")]);
        assert_eq!(a.text, "x12");
    }

    #[test]
    fn old_text_matching_zero_times_reports_count() {
        let e = err("alpha beta", &[Hunk::new(HunkMode::Replace, "gamma", "x")]);
        assert_eq!(e, HunkError::MatchCount { index: 0, count: 0 });
        assert!(e.to_string().contains("matched 0 times"));
    }

    #[test]
    fn old_text_matching_twice_reports_count() {
        let e = err("the cat and the dog", &[
            Hunk::new(HunkMode::Replace, "cat", "bird"),
            Hunk::new(HunkMode::Replace, "the", "a"),
        ]);
        assert_eq!(e, HunkError::MatchCount { index: 1, count: 2 });
        assert!(e.to_string().contains("matched 2 times"));
        assert!(e.to_string().starts_with("hunk 1"));
    }

    #[test]
    fn overlapping_occurrences_count() {
        let e = err("aaa", &[Hunk::new(HunkMode::Replace, "aa", "b")]);
        assert_eq!(e, HunkError::MatchCount { index: 0, count: 2 });
        assert_eq!(find_all("ababab", "abab"), vec![0, 2]);
        assert_eq!(find_all("é é", "é"), vec![0, 2]);
    }

    #[test]
    fn base_hash_mismatch_refused() {
        let base = "text";
        let stale = content_hash("older text");
        let e = apply_hunks(base, &stale, &[Hunk::new(HunkMode::Append, "", "!")]).unwrap_err();
        match &e {
            HunkError::BaseHashMismatch { expected, actual } => {
                assert_eq!(expected, &stale);
                assert_eq!(actual, &content_hash(base));
            }
            other => panic!("{other:?}"),
        }
        assert!(e.to_string().contains("changed since you read it"));
    }

    #[test]
    fn base_hash_accepts_uppercase_and_whitespace() {
        let base = "x";
        let h = format!(" {} ", content_hash(base).to_uppercase());
        assert!(apply_hunks(base, &h, &[Hunk::new(HunkMode::Append, "", "y")]).is_ok());
    }

    #[test]
    fn multiple_hunks_apply_against_same_base() {
        // the second hunk anchors on text the first hunk *creates*: refused,
        // because both are located in the base only
        let e = err("one two", &[
            Hunk::new(HunkMode::Replace, "one", "three"),
            Hunk::new(HunkMode::Replace, "three", "four"),
        ]);
        assert_eq!(e, HunkError::MatchCount { index: 1, count: 0 });
        // given out of order, still applied at the right places
        let a = ok("one two three", &[
            Hunk::new(HunkMode::Replace, "three", "3"),
            Hunk::new(HunkMode::Replace, "one", "1"),
        ]);
        assert_eq!(a.text, "1 two 3");
        assert_eq!(a.changes.iter().map(|c| c.hunk).collect::<Vec<_>>(), vec![1, 0]);
        assert_eq!(a.changes[1], Change { hunk: 0, base_start: 8, base_end: 13, new_start: 6, new_end: 7 });
    }

    #[test]
    fn atomic_on_any_failure() {
        let base = "a b c";
        let r = apply_hunks(base, &content_hash(base), &[
            Hunk::new(HunkMode::Replace, "a", "A"),
            Hunk::new(HunkMode::Replace, "zz", "Z"),
        ]);
        assert!(r.is_err());
        // apply_hunks is pure: the caller's base is untouched by construction
        assert_eq!(base, "a b c");
    }

    #[test]
    fn overlapping_hunks_refused() {
        let e = err("abcdef", &[
            Hunk::new(HunkMode::Replace, "abcd", "x"),
            Hunk::new(HunkMode::Replace, "cdef", "y"),
        ]);
        assert_eq!(e, HunkError::Overlap { first: 0, second: 1 });
        // insertion inside a replaced range
        let e = err("abcdef", &[
            Hunk::new(HunkMode::InsertAfter, "abc", "!"),
            Hunk::new(HunkMode::Replace, "bcde", "y"),
        ]);
        assert_eq!(e, HunkError::Overlap { first: 0, second: 1 });
    }

    #[test]
    fn touching_hunks_are_fine() {
        let a = ok("abcdef", &[
            Hunk::new(HunkMode::Replace, "abc", "1"),
            Hunk::new(HunkMode::Replace, "def", "2"),
            Hunk::new(HunkMode::InsertAfter, "abc", "|"),
        ]);
        assert_eq!(a.text, "1|2");
    }

    #[test]
    fn same_point_insertions_keep_hunk_order() {
        let a = ok("ab", &[
            Hunk::new(HunkMode::InsertAfter, "a", "1"),
            Hunk::new(HunkMode::InsertBefore, "b", "2"),
        ]);
        assert_eq!(a.text, "a12b");
    }

    #[test]
    fn empty_missing_and_noop_refused() {
        assert_eq!(err("a", &[]), HunkError::Empty);
        assert_eq!(err("a", &[Hunk::new(HunkMode::Replace, "", "x")]), HunkError::MissingOldText { index: 0 });
        assert_eq!(err("a", &[Hunk::new(HunkMode::Replace, "a", "a")]), HunkError::NoChange { index: 0 });
        assert_eq!(err("a", &[Hunk::new(HunkMode::InsertBefore, "a", "")]), HunkError::NoChange { index: 0 });
        assert_eq!(err("a", &[Hunk::new(HunkMode::Append, "", "")]), HunkError::NoChange { index: 0 });
    }

    #[test]
    fn exact_match_no_normalisation() {
        // NFD "é" in the note does not match an NFC "é" from the agent
        let base = "cafe\u{301}";
        assert_eq!(err(base, &[Hunk::new(HunkMode::Replace, "café", "x")]), HunkError::MatchCount { index: 0, count: 0 });
        // CRLF is not \n
        assert_eq!(err("a\r\nb", &[Hunk::new(HunkMode::Replace, "a\nb", "x")]), HunkError::MatchCount { index: 0, count: 0 });
    }

    #[test]
    fn code_point_offsets_with_emoji_and_cjk() {
        let base = "😀 日本語 end";
        let a = ok(base, &[Hunk::new(HunkMode::Replace, "日本語", "中文")]);
        assert_eq!(a.text, "😀 中文 end");
        assert_eq!(a.changes[0], Change { hunk: 0, base_start: 2, base_end: 5, new_start: 2, new_end: 4 });
        assert_eq!(slice_cp(&a.text, 2, 4), Some("中文"));
    }

    #[test]
    fn map_offset_through_changes() {
        let a = ok("abcdefgh", &[
            Hunk::new(HunkMode::Replace, "cd", "XYZ"),
            Hunk::new(HunkMode::InsertBefore, "g", "--"),
        ]);
        assert_eq!(a.text, "abXYZef--gh");
        assert_eq!(a.map_offset(0), 0);
        assert_eq!(a.map_offset(2), 2); // start of a replaced range stays
        assert_eq!(a.map_offset(3), 5); // inside -> end of replacement
        assert_eq!(a.map_offset(4), 5);
        assert_eq!(a.map_offset(5), 6);
        assert_eq!(a.map_offset(6), 9); // insert at 6: char moves right
        assert_eq!(a.map_offset(8), 11);
    }

    #[test]
    fn parse_hunks_from_json() {
        let hs = Hunk::parse_all(&json!([
            {"old_text": "a", "new_text": "b", "mode": "replace"},
            {"new_text": "c", "mode": "append"},
            {"old_text": null, "new_text": "d", "mode": "append"}
        ]))
        .unwrap();
        assert_eq!(hs.len(), 3);
        assert_eq!(hs[1], Hunk::new(HunkMode::Append, "", "c"));
        let e = Hunk::parse_all(&json!([{"new_text": "x", "mode": "upsert"}])).unwrap_err();
        assert!(e.to_string().starts_with("hunk 0:"));
        assert!(Hunk::parse_all(&json!({"a": 1})).is_err());
        assert!(Hunk::parse_all(&json!([{"old_text": 3, "new_text": "x", "mode": "replace"}])).is_err());
        for m in ["replace", "insert_before", "insert_after", "append"] {
            assert_eq!(HunkMode::parse(m).unwrap().as_str(), m);
        }
    }

    #[test]
    fn utf8_and_utf16_conversions() {
        let t = "a😀é\u{301}中";
        let idx = LineIndex::new(t);
        assert_eq!(idx.len_cp(), 5);
        assert_eq!(idx.len_utf16(), 1 + 2 + 1 + 1 + 1);
        assert_eq!(idx.cp_to_byte(2), Some(5));
        assert_eq!(idx.cp_to_byte(5), Some(t.len()));
        assert_eq!(idx.cp_to_byte(6), None);
        assert_eq!(idx.byte_to_cp(5), Some(2));
        assert_eq!(idx.byte_to_cp(2), None); // inside the emoji
        assert_eq!(idx.cp_to_utf16(2), Some(3));
        assert_eq!(idx.utf16_to_cp(3), Some(2));
        assert_eq!(idx.utf16_to_cp(2), None); // between surrogates
        assert_eq!(idx.utf16_to_cp(6), Some(5));
        // free functions agree
        for cp in 0..=5 {
            assert_eq!(cp_to_byte(t, cp), idx.cp_to_byte(cp));
            assert_eq!(cp_to_utf16(t, cp), idx.cp_to_utf16(cp));
            let b = cp_to_byte(t, cp).unwrap();
            assert_eq!(byte_to_cp(t, b), Some(cp));
            assert_eq!(utf16_to_cp(t, idx.cp_to_utf16(cp).unwrap()), Some(cp));
        }
        assert_eq!(cp_to_byte(t, 9), None);
        assert_eq!(byte_to_cp(t, 99), None);
        assert_eq!(slice_cp(t, 3, 2), None);
    }

    #[test]
    fn line_conversions() {
        let t = "ab\n\nc😀d\n";
        let idx = LineIndex::new(t);
        assert_eq!(idx.line_count(), 4);
        assert_eq!(idx.cp_to_line_col(0), Some((0, 0)));
        assert_eq!(idx.cp_to_line_col(2), Some((0, 2))); // the \n itself
        assert_eq!(idx.cp_to_line_col(3), Some((1, 0)));
        assert_eq!(idx.cp_to_line_col(6), Some((2, 2)));
        assert_eq!(idx.cp_to_line_col(8), Some((3, 0)));
        assert_eq!(idx.cp_to_line(9), None);
        assert_eq!(idx.line_start(2), Some(4));
        assert_eq!(idx.line_end(2), Some(7));
        assert_eq!(idx.line_end(3), Some(8));
        assert_eq!(idx.line_end(4), None);
        let empty = LineIndex::new("");
        assert_eq!(empty.line_count(), 1);
        assert_eq!(empty.cp_to_line_col(0), Some((0, 0)));
    }

    #[test]
    fn changes_are_consistent_with_text() {
        let base = "line 1\nline 2\nline 3\n";
        let a = ok(base, &[
            Hunk::new(HunkMode::Replace, "line 2", "LINE TWO"),
            Hunk::new(HunkMode::Append, "", "line 4\n"),
            Hunk::new(HunkMode::InsertBefore, "line 1", "# h\n"),
        ]);
        for (c, h) in a.changes.iter().map(|c| (c, c.hunk)) {
            let want = [ "LINE TWO", "line 4\n", "# h\n"][h];
            assert_eq!(slice_cp(&a.text, c.new_start, c.new_end), Some(want));
        }
        assert_eq!(a.text, "# h\nline 1\nLINE TWO\nline 3\nline 4\n");
    }
}
