// SPDX-License-Identifier: GPL-3.0-or-later
//! Where a range of an older version of a note is now.
//!
//! Lines are matched first, then words inside the changed stretches, then
//! characters inside the changed words, so a small edit in a long note costs
//! little. One [`Mapping`] serves every comment with the same base version.
//! All offsets are bytes of the two texts.
//!
//! A diff is a guess where the text repeats: with one of two equal lines
//! deleted, nothing says which one it was. [`Mapping::map`] reports that
//! ([`Mapped::At`] with `tie`) instead of taking the one the diff happened to pick.

use super::budget::{Budget, OutOfTime};
use opensidian_mcp_core::diff::{diff_capped, Op};
use std::collections::HashMap;
use std::ops::Range;

/// Table cells for one stretch of lines or words, and of characters. Above it
/// the stretch goes on to the next level, or is not compared at all.
const TOKEN_CELLS: usize = 1_000_000;
const CHAR_CELLS: usize = 1_000_000;
/// Visible characters. An unchanged stretch shorter than the first is no landmark
/// in a text that changed all around it; what is left of a passage is still the
/// passage from the second on.
const ISLAND: usize = 4;
const PASSAGE: usize = 12;

/// `len` bytes at `old` are unchanged at `new`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Run {
    old: usize,
    new: usize,
    len: usize,
}

/// The stretch between two runs: these old bytes became these new bytes.
struct Gap {
    old: Range<usize>,
    new: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mapped {
    /// `tie`: the text repeats there, another place is just as likely
    At { range: Range<usize>, tie: bool },
    /// deleted, or replaced by something else
    Gone,
    /// too much changed there to compare
    Unknown,
}

#[derive(Debug, Clone)]
pub struct Mapping {
    runs: Vec<Run>,
    /// old ranges that were too large to compare
    coarse: Vec<Range<usize>>,
    old_len: usize,
    new_len: usize,
}

#[derive(Clone, Copy)]
enum Level {
    Lines,
    Words,
    Chars,
}

impl Mapping {
    pub fn new(old: &str, new: &str, budget: &mut Budget) -> Result<Mapping, OutOfTime> {
        let mut m = Mapping { runs: Vec::new(), coarse: Vec::new(), old_len: old.len(), new_len: new.len() };
        m.compare(old, new, (0, 0), Level::Lines, budget)?;
        Ok(m)
    }

    /// `old` and `new` are pieces that begin at `at` in the whole texts. Runs
    /// are found from front to back.
    fn compare(&mut self, old: &str, new: &str, at: (usize, usize), level: Level, budget: &mut Budget) -> Result<(), OutOfTime> {
        if old.is_empty() || new.is_empty() {
            return Ok(());
        }
        let (a, b, next): (Vec<&str>, Vec<&str>, Level) = match level {
            Level::Lines => (old.split_inclusive('\n').collect(), new.split_inclusive('\n').collect(), Level::Words),
            Level::Words => (words(old), words(new), Level::Chars),
            Level::Chars => return self.compare_chars(old, new, at, budget),
        };
        budget.spend(old.len() + new.len())?;
        let mut ids = HashMap::new();
        let ia = intern(&mut ids, &a);
        let ib = intern(&mut ids, &b);
        let (oa, ob) = (offsets(&a), offsets(&b));
        let mut runs = match_tokens(&ia, &ib, budget)?;
        runs.push((a.len(), b.len(), 0));
        let (mut i, mut j) = (0, 0);
        for (x, y, n) in runs {
            self.compare(&old[oa[i]..oa[x]], &new[ob[j]..ob[y]], (at.0 + oa[i], at.1 + ob[j]), next, budget)?;
            (i, j) = (x + n, y + n);
            self.push(Run { old: at.0 + oa[x], new: at.1 + ob[y], len: oa[i] - oa[x] });
        }
        Ok(())
    }

    fn compare_chars(&mut self, old: &str, new: &str, at: (usize, usize), budget: &mut Budget) -> Result<(), OutOfTime> {
        let cells = (old.chars().count() + 1).saturating_mul(new.chars().count() + 1);
        if cells > CHAR_CELLS {
            self.coarse.push(at.0..at.0 + old.len());
            return Ok(());
        }
        budget.spend(cells)?;
        let (mut i, mut j) = (0, 0);
        for op in diff_capped(old, new, CHAR_CELLS).ops {
            match op {
                Op::Equal(n) => {
                    let len = chars_len(&old[i..], n);
                    self.push(Run { old: at.0 + i, new: at.1 + j, len });
                    i += len;
                    j += len;
                }
                Op::Delete(n) => i += chars_len(&old[i..], n),
                Op::Insert(s) => j += s.len(),
            }
        }
        Ok(())
    }

    fn push(&mut self, r: Run) {
        if r.len == 0 {
            return;
        }
        match self.runs.last_mut() {
            Some(l) if l.old + l.len == r.old && l.new + l.len == r.new => l.len += r.len,
            _ => self.runs.push(r),
        }
    }

    /// The gap before run `k` (`k` = number of runs: the one at the end).
    fn gap(&self, k: usize) -> Gap {
        let (o0, n0) = match k.checked_sub(1).map(|p| self.runs[p]) {
            Some(p) => (p.old + p.len, p.new + p.len),
            None => (0, 0),
        };
        let (o1, n1) = self.runs.get(k).map_or((self.old_len, self.new_len), |r| (r.old, r.new));
        Gap { old: o0..o1, new: n0..n1 }
    }

    /// The run that holds the old byte `p`, or the number of the gap that does.
    fn find(&self, p: usize) -> Result<usize, usize> {
        let k = self.runs.partition_point(|r| r.old <= p);
        match k.checked_sub(1) {
            Some(i) if p < self.runs[i].old + self.runs[i].len => Ok(i),
            _ => Err(k),
        }
    }

    /// `old` and `new` must be the texts the mapping was made from, and `r` a
    /// range of `old` that is not empty.
    pub fn map(&self, r: &Range<usize>, old: &str, new: &str) -> Mapped {
        let (s, e) = (r.start, r.end);
        if s >= e || e > self.old_len || old.len() != self.old_len || new.len() != self.new_len {
            return Mapped::Unknown;
        }
        if self.coarse.iter().any(|c| c.start < e && c.end > s) {
            return Mapped::Unknown;
        }
        let (first, last) = (self.find(s), self.find(e - 1));
        if let (Ok(i), Ok(j)) = (first, last) {
            if i == j {
                let run = self.runs[i];
                if run.len < old.len() && visible(&old[run.old..run.old + run.len]) < ISLAND {
                    return Mapped::Unknown;
                }
                let at = self.runs[i].new + (s - self.runs[i].old);
                return Mapped::At { range: at..at + (e - s), tie: self.tie(i, s, e, old.as_bytes(), new.as_bytes()) };
            }
        }
        // a replacement belongs to the scope if what it replaced lies inside it
        let a = match first {
            Ok(i) => self.runs[i].new + (s - self.runs[i].old),
            Err(k) => {
                let g = self.gap(k);
                if e < g.old.end || (g.old.start < s && e <= g.old.end) {
                    return Mapped::Gone;
                }
                if g.old.start == s { g.new.start } else { g.new.end }
            }
        };
        let b = match last {
            Ok(i) => self.runs[i].new + (e - self.runs[i].old),
            Err(k) => {
                let g = self.gap(k);
                if g.old.end == e { g.new.end } else { g.new.start }
            }
        };
        if a >= b {
            return Mapped::Gone;
        }
        let kept = self.kept(r, old);
        let (was, is) = (visible(&old[s..e]), visible(&new[a..b]));
        if kept > 0 && (kept * 3 >= was || (kept >= PASSAGE && kept * 2 >= is)) {
            return Mapped::At { range: a..b, tie: false };
        }
        // Nothing much is left of the text. If the rest of its line still
        // stands on both sides, what is there now replaced it.
        let line = |t: &str, r: Range<usize>| {
            let around = |c: Option<char>| c.is_some_and(|c| c != '\n');
            !t[r.clone()].contains('\n') && around(t[..r.start].chars().next_back()) && around(t[r.end..].chars().next())
        };
        let borders = s > 0 && e < self.old_len && self.find(s - 1).is_ok() && self.find(e).is_ok();
        if borders && line(old, s..e) && line(new, a..b) {
            return Mapped::At { range: a..b, tie: false };
        }
        Mapped::Gone
    }

    /// Visible characters of the old range `r` that are unchanged.
    fn kept(&self, r: &Range<usize>, old: &str) -> usize {
        let from = self.runs.partition_point(|x| x.old + x.len <= r.start);
        self.runs[from..].iter().take_while(|x| x.old < r.end).map(|x| visible(&old[x.old.max(r.start)..(x.old + x.len).min(r.end)])).sum()
    }

    /// Is most of the new range `r` text that the old version did not have there?
    pub fn is_new(&self, r: &Range<usize>, new: &str) -> bool {
        let from = self.runs.partition_point(|x| x.new + x.len <= r.start);
        let kept: usize =
            self.runs[from..].iter().take_while(|x| x.new < r.end).map(|x| visible(&new[x.new.max(r.start)..(x.new + x.len).min(r.end)])).sum();
        kept * 2 < visible(&new[r.clone()])
    }

    /// The scope `s..e` is unchanged inside run `k`. Could the deletion or the
    /// insertion next to that run just as well have been at a place that gives
    /// another answer? A gap can move along its run as long as the bytes that
    /// enter it on one side equal those that leave it on the other.
    fn tie(&self, k: usize, s: usize, e: usize, old: &[u8], new: &[u8]) -> bool {
        // same[a..a+n] == same[b..b+n]
        let same = |t: &[u8], a: usize, b: usize, n: usize| t.get(a..a + n).is_some_and(|x| t.get(b..b + n) == Some(x));
        let g = self.gap(k);
        let n = e - g.old.end;
        let before = match (g.old.is_empty(), g.new.is_empty()) {
            (false, true) => n <= s - g.old.start && same(old, g.old.start, g.old.end, n),
            (true, false) => same(new, g.new.start, g.new.end, n),
            _ => false,
        };
        let g = self.gap(k + 1);
        let n = g.old.start - s;
        let after = match (g.old.is_empty(), g.new.is_empty()) {
            (false, true) => e + n <= g.old.end && same(old, s, g.old.end - n, n),
            (true, false) => g.new.start >= n && same(new, g.new.start - n, g.new.end - n, n),
            _ => false,
        };
        before || after
    }
}

/// Characters that are not white space.
pub(super) fn visible(s: &str) -> usize {
    s.chars().filter(|c| !c.is_whitespace()).count()
}

fn chars_len(s: &str, n: usize) -> usize {
    s.char_indices().nth(n).map_or(s.len(), |x| x.0)
}

/// Runs of letters and digits; everything else, and every character of a
/// script without spaces between words, stands alone.
fn words(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut from = 0;
    let mut in_word = false;
    for (i, c) in s.char_indices() {
        let w = c.is_alphanumeric() && (c as u32) < 0x2e80;
        if i > 0 && !(w && in_word) {
            out.push(&s[from..i]);
            from = i;
        }
        in_word = w;
    }
    if from < s.len() {
        out.push(&s[from..]);
    }
    out
}

fn intern<'a>(ids: &mut HashMap<&'a str, u32>, tokens: &[&'a str]) -> Vec<u32> {
    tokens
        .iter()
        .map(|t| {
            let next = ids.len() as u32;
            *ids.entry(*t).or_insert(next)
        })
        .collect()
}

/// Byte offset of every token, and the end.
fn offsets(tokens: &[&str]) -> Vec<usize> {
    let mut at = 0;
    let mut out = Vec::with_capacity(tokens.len() + 1);
    out.push(0);
    for t in tokens {
        at += t.len();
        out.push(at);
    }
    out
}

/// Equal stretches (index in `a`, index in `b`, length), ascending in both.
/// Tokens that occur exactly once on both sides are matched first, so a long
/// note with changes at both ends needs no large table.
fn match_tokens(a: &[u32], b: &[u32], budget: &mut Budget) -> Result<Vec<(usize, usize, usize)>, OutOfTime> {
    let mut out = Vec::new();
    let mut todo = vec![(0..a.len(), 0..b.len())];
    while let Some((mut ra, mut rb)) = todo.pop() {
        budget.spend(ra.len() + rb.len() + 1)?;
        let p = a[ra.clone()].iter().zip(&b[rb.clone()]).take_while(|(x, y)| x == y).count();
        if p > 0 {
            out.push((ra.start, rb.start, p));
        }
        (ra.start, rb.start) = (ra.start + p, rb.start + p);
        let q = a[ra.clone()].iter().rev().zip(b[rb.clone()].iter().rev()).take_while(|(x, y)| x == y).count();
        (ra.end, rb.end) = (ra.end - q, rb.end - q);
        if q > 0 {
            out.push((ra.end, rb.end, q));
        }
        if ra.is_empty() || rb.is_empty() {
            continue;
        }
        let once = unique_pairs(a, b, &ra, &rb);
        let chain = longest_chain(&once);
        if !chain.is_empty() {
            let (mut i, mut j) = (ra.start, rb.start);
            for (x, y) in chain {
                out.push((x, y, 1));
                todo.push((i..x, j..y));
                (i, j) = (x + 1, y + 1);
            }
            todo.push((i..ra.end, j..rb.end));
            continue;
        }
        let cells = (ra.len() + 1).saturating_mul(rb.len() + 1);
        if cells <= TOKEN_CELLS {
            budget.spend(cells)?;
            table(&a[ra.clone()], &b[rb.clone()], (ra.start, rb.start), &mut out);
        }
    }
    out.sort_unstable();
    Ok(out)
}

/// Positions of the tokens that occur once in each range, ascending in `a`.
fn unique_pairs(a: &[u32], b: &[u32], ra: &Range<usize>, rb: &Range<usize>) -> Vec<(usize, usize)> {
    // token -> (times in a, times in b, place in b)
    let mut seen: HashMap<u32, (u32, u32, usize)> = HashMap::new();
    for i in ra.clone() {
        seen.entry(a[i]).or_default().0 += 1;
    }
    for j in rb.clone() {
        if let Some(e) = seen.get_mut(&b[j]) {
            e.1 += 1;
            e.2 = j;
        }
    }
    ra.clone()
        .filter_map(|i| match seen.get(&a[i]) {
            Some(&(1, 1, j)) => Some((i, j)),
            _ => None,
        })
        .collect()
}

/// The longest part of `pairs` whose second values ascend too.
fn longest_chain(pairs: &[(usize, usize)]) -> Vec<(usize, usize)> {
    // tops[n]: index of the pair that ends the best chain of length n + 1
    let mut tops: Vec<usize> = Vec::new();
    let mut prev: Vec<Option<usize>> = Vec::with_capacity(pairs.len());
    for (i, p) in pairs.iter().enumerate() {
        let n = tops.partition_point(|&t| pairs[t].1 < p.1);
        prev.push(n.checked_sub(1).map(|n| tops[n]));
        if n == tops.len() { tops.push(i) } else { tops[n] = i }
    }
    let mut out = Vec::with_capacity(tops.len());
    let mut at = tops.last().copied();
    while let Some(i) = at {
        out.push(pairs[i]);
        at = prev[i];
    }
    out.reverse();
    out
}

/// Longest common subsequence of two short stretches.
fn table(a: &[u32], b: &[u32], at: (usize, usize), out: &mut Vec<(usize, usize, usize)>) {
    let (n, m) = (a.len(), b.len());
    let w = m + 1;
    let mut l = vec![0u32; (n + 1) * w];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            l[i * w + j] = if a[i] == b[j] { l[(i + 1) * w + j + 1] + 1 } else { l[(i + 1) * w + j].max(l[i * w + j + 1]) };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            out.push((at.0 + i, at.1 + j, 1));
            i += 1;
            j += 1;
        } else if l[(i + 1) * w + j] >= l[i * w + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
}

#[cfg(test)]
#[path = "diffmap_tests.rs"]
mod tests;
