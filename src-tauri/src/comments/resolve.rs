// SPDX-License-Identifier: GPL-3.0-or-later
//! Where the scope of a comment is in the current text.
//!
//! The stored values are hints; the answer is worked out each time and never
//! stored:
//!
//! 1. The version that was commented on is known: map `base-range` through the
//!    diff to the current text ([`super::diffmap`]). If the passage is gone
//!    from its place, it counts as moved only if it turns up in text that is
//!    new since then: a second, older copy elsewhere is not the passage.
//! 2. Otherwise search for `start` / `end`; `before` / `after` choose between
//!    several matches. Then what stands between `before` and `after`. Then a
//!    search that allows for small edits.
//!
//! A match has to be clear. Two that are equally good, or a short or inexact
//! one with nothing around it that fits, give "orphaned". The time limit gives
//! "not located yet", which is not the same: nothing is known then.

use super::budget::{Budget, OutOfTime};
use super::diffmap::{visible, Mapped, Mapping};
use super::file::Scope;
use super::units::{self, ceil, floor, is_edge, lf, NoteText};
use std::ops::Range;
use std::time::Duration;

/// Code points of `start` and `end`, and of `before` and `after`.
const PART: usize = 64;
const AROUND: usize = 32;
/// Code points right next to the scope that must fit to count as "in its place".
const NEAR: usize = 8;
/// How much better than the second best a match must be, in code points that fit.
const MARGIN: usize = 8;
/// Visible characters that make a text its own proof, without its surroundings.
const LONG_ENOUGH: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// found, same text as the original quote
    Attached,
    /// found, another text
    Changed,
    /// not found, or not clear which match is right
    Orphaned,
    /// the time limit came first: try again
    NotLocated,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            State::Attached => "attached",
            State::Changed => "changed",
            State::Orphaned => "orphaned",
            State::NotLocated => "not located yet",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located {
    pub state: State,
    /// TEXT offsets (see [`super::units`]) of the current note; set for
    /// attached and changed
    pub range: Option<Range<usize>>,
}

/// The version a comment was made on, compared once with the current text.
/// Serves all comments with the same `base`.
#[derive(Debug, Clone)]
pub struct Base {
    text: NoteText,
    map: Mapping,
}

impl Base {
    pub fn new(text: NoteText, now: &NoteText, budget: &mut Budget) -> Result<Base, OutOfTime> {
        let map = Mapping::new(text.text(), now.text(), budget)?;
        Ok(Base { text, map })
    }
}

/// The limit for one search, and for one comparison of two versions.
pub fn search_budget() -> Budget {
    Budget::new(100_000_000, Duration::from_millis(250))
}

/// The stored hints for a passage, and its complete text. `None`: empty.
/// The range is made larger until it cuts no visible character.
pub fn describe(note: &NoteText, range: &Range<usize>) -> Option<(Scope, String)> {
    let t = note.text();
    if range.end > t.len() || range.start >= range.end {
        return None;
    }
    let r = note.widen(range);
    if r.is_empty() {
        return None;
    }
    let part = |a: usize, b: usize| note.raw(&(a..b));
    let first = units::head(&t[r.clone()], PART).len();
    let last = units::tail(&t[r.clone()], PART).len();
    let before = units::tail(&t[note.start()..r.start], AROUND).len();
    let after = units::head(&t[r.end..], AROUND).len();
    let file = note.to_file(&r);
    let s = Scope {
        base_range: Some((file.start, file.end)),
        before: part(r.start - before, r.start),
        start: part(r.start, r.start + first),
        end: part(r.end - last, r.end),
        after: part(r.end, r.end + after),
        length: Some(file.end - file.start),
    };
    Some((s, t[r].to_string()))
}

thread_local! {
    static RUNS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Searches done on this thread so far. Lets a test show that saving a note
/// starts none.
pub fn runs_on_this_thread() -> u64 {
    RUNS.with(std::cell::Cell::get)
}

/// `scope: None` is a comment on the whole note. `base` must be the version
/// that the comment names, compared with `now`.
pub fn resolve(now: &NoteText, base: Option<&Base>, scope: Option<&Scope>, quote: Option<&str>, budget: &mut Budget) -> Located {
    RUNS.with(|n| n.set(n.get() + 1));
    let Some(scope) = scope else {
        return Located { state: State::Attached, range: Some(now.all()) };
    };
    match locate(now, base, scope, budget) {
        Err(OutOfTime) => Located { state: State::NotLocated, range: None },
        Ok(None) => Located { state: State::Orphaned, range: None },
        Ok(Some(r)) => {
            let same = match quote {
                Some(q) => lf(q) == now.text()[r.clone()],
                // the quote was removed from the file: the shortened text is all there is
                None => describe(now, &r).is_some_and(|(s, _)| {
                    lf(&s.start) == lf(&scope.start) && lf(&s.end) == lf(&scope.end) && s.length == scope.length
                }),
            };
            Located { state: if same { State::Attached } else { State::Changed }, range: Some(r) }
        }
    }
}

type Found = Result<Option<Range<usize>>, OutOfTime>;

fn locate(now: &NoteText, base: Option<&Base>, scope: &Scope, budget: &mut Budget) -> Found {
    let q = Query::new(scope);
    let old = base.and_then(|b| {
        let (from, to) = scope.base_range?;
        Some((b, b.text.from_file(&(from..to))?))
    });
    let Some((b, old)) = old else {
        return search(now, &q, true, &|_| true, budget);
    };
    match b.map.map(&old, b.text.text(), now.text()) {
        Mapped::At { range, tie: false } => {
            let r = now.widen(&range);
            Ok((!r.is_empty()).then_some(r))
        }
        // the diff cannot tell the copies apart; the text around the passage as
        // it was last seen may
        Mapped::At { tie: true, .. } => search(now, &q, false, &|_| true, budget),
        Mapped::Unknown => search(now, &q, true, &|_| true, budget),
        Mapped::Gone => {
            let is_new = |r: &Range<usize>| b.map.is_new(r, now.text());
            let text = &b.text.text()[old];
            if visible(text) >= LONG_ENOUGH {
                let mut hits = find_all(now.text(), text, budget)?;
                hits.retain(is_new);
                match hits.len() {
                    0 => {}
                    1 => return Ok(hits.pop()),
                    _ => return Ok(None),
                }
            }
            search(now, &q, true, &is_new, budget)
        }
    }
}

/// The hints, line ends as `\n`.
struct Query {
    before: String,
    start: String,
    end: String,
    after: String,
    /// size in the file
    length: Option<u64>,
    /// `start` is the whole passage
    whole: bool,
}

/// How well the surroundings of a match fit.
#[derive(Clone, Copy)]
struct Fit {
    score: usize,
    /// everything around it fits
    full: bool,
    /// at least one side fits right next to it
    near: bool,
}

impl Query {
    fn new(s: &Scope) -> Query {
        let (start, end) = (lf(&s.start), lf(&s.end));
        let whole = start == end && s.length.is_none_or(|n| n == s.start.len() as u64);
        Query { before: lf(&s.before), after: lf(&s.after), length: s.length, whole, start, end }
    }

    /// No passage longer than this is taken for this one.
    fn longest(&self) -> usize {
        let n = self.length.and_then(|n| usize::try_from(n).ok()).unwrap_or(0).max(self.start.len());
        n.saturating_mul(4).saturating_add(256)
    }

    fn fit(&self, now: &NoteText, r: &Range<usize>) -> Fit {
        let t = now.text();
        let (left, right) = (&t[now.start()..r.start], &t[r.end..]);
        let same = |a: &mut dyn Iterator<Item = (char, char)>| a.take_while(|(x, y)| x == y).count();
        let b = same(&mut left.chars().rev().zip(self.before.chars().rev()));
        let a = same(&mut right.chars().zip(self.after.chars()));
        // an empty side means that the passage was at that end of the note
        let b_full = if self.before.is_empty() { left.is_empty() } else { b == self.before.chars().count() };
        let a_full = if self.after.is_empty() { right.is_empty() } else { a == self.after.chars().count() };
        let b_near = b >= NEAR || (b > 0 && b_full && left.len() == self.before.len());
        let a_near = a >= NEAR || (a > 0 && a_full && right.len() == self.after.len());
        let size = now.to_file(r);
        let sized = self.length == Some(size.end - size.start);
        let full = b_full && a_full;
        let extra = usize::from(sized) * MARGIN + usize::from(full) * 2 * MARGIN;
        Fit { score: b + a + extra, full, near: b_near || a_near || full }
    }
}

/// The best match so far, and how clear it is.
#[derive(Default)]
struct Pick {
    best: Option<(Range<usize>, Fit)>,
    second: usize,
    count: usize,
    full: usize,
}

impl Pick {
    fn add(&mut self, r: Range<usize>, f: Fit) {
        self.count += 1;
        self.full += usize::from(f.full);
        match &self.best {
            Some((_, b)) if f.score <= b.score => self.second = self.second.max(f.score),
            b => {
                self.second = b.as_ref().map_or(0, |(_, b)| b.score);
                self.best = Some((r, f));
            }
        }
    }

    /// `proof`: the text alone is enough if it occurs once.
    fn clear(self, proof: bool) -> Option<Range<usize>> {
        let (r, f) = self.best?;
        let ok = match (self.count, self.full) {
            (1, _) => proof || f.near,
            (_, 1) => f.full,
            (_, 0) => f.near && f.score >= self.second + MARGIN,
            _ => false,
        };
        ok.then_some(r)
    }
}

/// `ok`: which places count. `proof`: a long text that occurs once is found, whatever
/// is around it.
fn search(now: &NoteText, q: &Query, proof: bool, ok: &dyn Fn(&Range<usize>) -> bool, budget: &mut Budget) -> Found {
    if q.start.is_empty() || q.end.is_empty() {
        return Ok(None);
    }
    let t = now.text();
    // 1. the text as it was last seen
    let starts = find_all(t, &q.start, budget)?;
    let ends = if q.whole { Vec::new() } else { find_all(t, &q.end, budget)? };
    let exact = |r: &Range<usize>| (r.clone(), 0);
    let pick = pairs(now, q, &starts.iter().map(exact).collect::<Vec<_>>(), &ends.iter().map(exact).collect::<Vec<_>>(), ok, budget)?;
    if pick.full > 1 {
        return Ok(None);
    }
    let several = pick.count > 1;
    if let Some(r) = pick.clear(proof && visible(&q.start) >= LONG_ENOUGH) {
        return Ok(Some(r));
    }
    // 2. what stands between the texts around it
    if q.before.chars().count() >= NEAR && q.after.chars().count() >= NEAR {
        let (b, a) = (find_raw(t, &q.before, budget)?, find_raw(t, &q.after, budget)?);
        if let ([b], [a]) = (&b[..], &a[..]) {
            if b.start < a.start && a.start <= b.end {
                return Ok(None); // deleted
            }
            if b.end < a.start && a.start - b.end <= q.longest() && !t[b.end..a.start].contains('\n') {
                let r = now.widen(&(b.end..a.start));
                if ok(&r) {
                    return Ok(Some(r));
                }
            }
        }
    }
    if several {
        return Ok(None);
    }
    // 3. small edits in it
    let starts = find_similar(t, &q.start, &q.before, &q.after, q.whole, budget)?;
    let ends = if q.whole { Vec::new() } else { find_similar(t, &q.end, "", &q.after, true, budget)? };
    let near = |r: &Range<usize>| ok(r) && q.fit(now, r).near;
    Ok(pairs(now, q, &starts, &ends, &near, budget)?.clear(false))
}

/// Every passage that begins with one of `starts` and ends with one of `ends`
/// (each with its number of edits, ascending by place).
fn pairs(
    now: &NoteText,
    q: &Query,
    starts: &[(Range<usize>, usize)],
    ends: &[(Range<usize>, usize)],
    ok: &dyn Fn(&Range<usize>) -> bool,
    budget: &mut Budget,
) -> Result<Pick, OutOfTime> {
    let mut pick = Pick::default();
    let mut add = |r: Range<usize>, edits: usize, budget: &mut Budget| -> Result<(), OutOfTime> {
        budget.spend(AROUND)?;
        let r = now.widen(&r);
        if !r.is_empty() && ok(&r) {
            let mut f = q.fit(now, &r);
            f.score = f.score.saturating_sub(2 * edits);
            pick.add(r, f);
        }
        Ok(())
    };
    for (s, n) in starts {
        if q.whole {
            add(s.clone(), *n, budget)?;
            continue;
        }
        let from = ends.partition_point(|(e, _)| e.start < s.start);
        for (e, m) in ends[from..].iter().take_while(|(e, _)| e.end - s.start <= q.longest()) {
            add(s.start..e.end, n + m, budget)?;
        }
    }
    Ok(pick)
}

/// Every place of `p`, also overlapping ones, that cuts no visible character.
fn find_all(t: &str, p: &str, budget: &mut Budget) -> Result<Vec<Range<usize>>, OutOfTime> {
    let mut v = find_raw(t, p, budget)?;
    v.retain(|r| is_edge(t, r.start) && is_edge(t, r.end));
    Ok(v)
}

fn find_raw(t: &str, p: &str, budget: &mut Budget) -> Result<Vec<Range<usize>>, OutOfTime> {
    let mut out = Vec::new();
    let step = p.chars().next().map_or(1, char::len_utf8);
    let mut from = 0;
    while let Some(i) = t.get(from..).and_then(|s| s.find(p)) {
        budget.spend(i + p.len())?;
        out.push(from + i..from + i + p.len());
        from += i + step;
    }
    budget.spend(t.len().saturating_sub(from))?;
    Ok(out)
}

/// Places that become `p` with a few edits (up to 3 in 10 code points), with
/// the number of edits. Places that overlap count as one, the best of them.
/// `whole`: `p` ends where the passage ends, so `after` follows it.
fn find_similar(t: &str, p: &str, before: &str, after: &str, whole: bool, budget: &mut Budget) -> Result<Vec<(Range<usize>, usize)>, OutOfTime> {
    let pat: Vec<char> = p.chars().collect();
    let max = pat.len() * 3 / 10;
    if pat.len() < NEAR {
        return Ok(Vec::new());
    }
    // column of the edit distance table: (edits, where the match begins)
    let mut col: Vec<(usize, usize)> = (0..=pat.len()).map(|i| (i, 0)).collect();
    let mut out: Vec<(Range<usize>, usize)> = Vec::new();
    for (at, c) in t.char_indices() {
        budget.spend(pat.len())?;
        let end = at + c.len_utf8();
        let mut diag = col[0];
        col[0] = (0, end);
        for i in 1..=pat.len() {
            let up = col[i];
            let mut best = (diag.0 + usize::from(pat[i - 1] != c), diag.1);
            if up.0 + 1 < best.0 {
                best = (up.0 + 1, up.1);
            }
            if col[i - 1].0 + 1 < best.0 {
                best = (col[i - 1].0 + 1, col[i - 1].1);
            }
            col[i] = best;
            diag = up;
        }
        let (edits, from) = col[pat.len()];
        if edits > max || from >= end {
            continue;
        }
        match out.last_mut() {
            Some((r, n)) if from < r.end => {
                if edits < *n {
                    (*r, *n) = (from..end, edits);
                }
            }
            _ => out.push((from..end, edits)),
        }
    }
    // an edit at the border leaves open where it is: the text next to it tells
    for (r, _) in &mut out {
        let from = border(t, r.start, before, max, false).unwrap_or(r.start);
        let to = if whole { border(t, r.end, after, max, true).unwrap_or(r.end) } else { r.end };
        if from < to {
            *r = from..to;
        }
    }
    Ok(out)
}

/// The place within `max` code points of `at` where `around` ends (or, with
/// `follows`, begins). The nearest one.
fn border(t: &str, at: usize, around: &str, max: usize, follows: bool) -> Option<usize> {
    let near = if follows { units::head(around, NEAR) } else { units::tail(around, NEAR) };
    if near.chars().count() < NEAR / 2 {
        return None;
    }
    let reach = max * 4;
    let (lo, hi) = if follows { (at.saturating_sub(reach), at + reach + near.len()) } else { (at.saturating_sub(reach + near.len()), at + reach) };
    let lo = floor(t, lo);
    t[lo..ceil(t, hi)].match_indices(near).map(|(i, _)| lo + i + if follows { 0 } else { near.len() }).min_by_key(|&p| p.abs_diff(at))
}

#[cfg(test)]
#[path = "resolve_tests.rs"]
mod tests;
