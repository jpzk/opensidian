// SPDX-License-Identifier: GPL-3.0-or-later
//! Deterministic character-level diff (design §11.6, §11.9).
//!
//! Used when a note changed outside the editor: the provenance overlay
//! diffs the last text it knew against the new text, unchanged code
//! points keep their origin and new ones become `external` (or
//! `agent_claimed` when a claim matches). A line diff alone would relabel
//! a whole line for one changed word, so this is two-level, like File
//! recovery's diff refined to characters:
//!
//! 1. line diff (lines keep their terminator, so `\r\n` stays together);
//! 2. inside each changed block (consecutive removed + added lines) a
//!    character diff over Unicode code points, followed by a semantic
//!    cleanup that folds short coincidental equalities ("o" in
//!    mouse→sofas) into the change around them, so origins are not
//!    scattered one letter at a time.
//!
//! Both levels trim the common prefix and suffix first and then run an
//! LCS table. A middle whose table would exceed the cell cap falls back
//! to "one replaced middle" (delete all, insert all); [`Diff::exact`]
//! reports whether that happened anywhere. Units are always code points,
//! never graphemes or UTF-16: no normalisation, so `e` + U+0301 and the
//! precomposed `é` are different text. Moved blocks are not detected
//! (a moved paragraph is a delete plus an insert).

use std::collections::HashMap;
use std::ops::Range;

/// LCS cells above this degrade to prefix/suffix + one replaced middle.
/// 4M `u32` cells = 16 MB, safe on the smallest machines we support.
pub const DIFF_CELLS_MAX: usize = 4_000_000;

/// One diff operation. Lengths are code points. Applying the ops in order
/// to the old text (copy `Equal`, skip `Delete`, emit `Insert`) yields the
/// new text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Equal(usize),
    Delete(usize),
    Insert(String),
}

/// What a [`Span`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanKind {
    Equal,
    Delete,
    Insert,
}

/// An op with its code-point ranges in both texts. A `Delete` has an
/// empty `new` range (at the position where it happened), an `Insert` an
/// empty `old` range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub kind: SpanKind,
    pub old: Range<usize>,
    pub new: Range<usize>,
}

/// The result of [`diff`]. Ops are normalised: no zero-length op, no two
/// adjacent ops of the same kind, and between two `Equal`s at most one
/// `Delete` followed by at most one `Insert`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diff {
    pub ops: Vec<Op>,
    /// false when some block exceeded the cell cap and was diffed as one
    /// replaced middle (still correct, just coarser).
    pub exact: bool,
}

impl Diff {
    /// Code points of the old text the ops describe.
    pub fn old_len(&self) -> usize {
        self.ops
            .iter()
            .map(|o| match o {
                Op::Equal(n) | Op::Delete(n) => *n,
                Op::Insert(_) => 0,
            })
            .sum()
    }

    /// Code points of the new text the ops produce.
    pub fn new_len(&self) -> usize {
        self.ops
            .iter()
            .map(|o| match o {
                Op::Equal(n) => *n,
                Op::Delete(_) => 0,
                Op::Insert(s) => s.chars().count(),
            })
            .sum()
    }

    /// Apply to `old`; None when the ops do not fit it (wrong length).
    pub fn apply(&self, old: &str) -> Option<String> {
        let mut it = old.chars();
        let mut out = String::with_capacity(old.len());
        for op in &self.ops {
            match op {
                Op::Equal(n) => {
                    for _ in 0..*n {
                        out.push(it.next()?);
                    }
                }
                Op::Delete(n) => {
                    for _ in 0..*n {
                        it.next()?;
                    }
                }
                Op::Insert(s) => out.push_str(s),
            }
        }
        if it.next().is_some() {
            return None;
        }
        Some(out)
    }

    /// The ops with their positions in both texts.
    pub fn spans(&self) -> Vec<Span> {
        let (mut i, mut j) = (0usize, 0usize);
        let mut out = Vec::with_capacity(self.ops.len());
        for op in &self.ops {
            let s = match op {
                Op::Equal(n) => {
                    let s = Span { kind: SpanKind::Equal, old: i..i + n, new: j..j + n };
                    i += n;
                    j += n;
                    s
                }
                Op::Delete(n) => {
                    let s = Span { kind: SpanKind::Delete, old: i..i + n, new: j..j };
                    i += n;
                    s
                }
                Op::Insert(t) => {
                    let n = t.chars().count();
                    let s = Span { kind: SpanKind::Insert, old: i..i, new: j..j + n };
                    j += n;
                    s
                }
            };
            out.push(s);
        }
        out
    }

    /// For every old code point, its position in the new text if it
    /// survived unchanged (`Equal`), else None.
    pub fn old_to_new(&self) -> Vec<Option<usize>> {
        let mut out = Vec::with_capacity(self.old_len());
        for s in self.spans() {
            match s.kind {
                SpanKind::Equal => out.extend(s.new.map(Some)),
                SpanKind::Delete => out.extend(s.old.map(|_| None)),
                SpanKind::Insert => {}
            }
        }
        out
    }
}

/// Diff `old` -> `new` with the default cell cap.
pub fn diff(old: &str, new: &str) -> Diff {
    diff_capped(old, new, DIFF_CELLS_MAX)
}

/// Diff with an explicit LCS cell cap (tests use tiny caps to exercise
/// the fallback).
pub fn diff_capped(old: &str, new: &str, cap: usize) -> Diff {
    let a: Vec<char> = old.chars().collect();
    let b: Vec<char> = new.chars().collect();
    let la = line_ranges(&a);
    let lb = line_ranges(&b);

    // intern lines so the line LCS compares integers
    let mut ids: HashMap<&[char], u32> = HashMap::new();
    let mut intern = |s| -> u32 {
        let next = ids.len() as u32;
        *ids.entry(s).or_insert(next)
    };
    let ia: Vec<u32> = la.iter().map(|r| intern(&a[r.clone()])).collect();
    let ib: Vec<u32> = lb.iter().map(|r| intern(&b[r.clone()])).collect();

    let (line_runs, mut exact) = lcs_runs(&ia, &ib, cap);

    let mut ops: Vec<Op> = Vec::new();
    let (mut li, mut lj) = (0usize, 0usize); // line cursors
    let mut k = 0;
    while k < line_runs.len() {
        let r = line_runs[k];
        if r.kind == SpanKind::Equal {
            let start = la[li].start;
            let end = la[li + r.n - 1].end;
            ops.push(Op::Equal(end - start));
            li += r.n;
            lj += r.n;
            k += 1;
            continue;
        }
        // a changed block: every run up to the next Equal
        let (li0, lj0) = (li, lj);
        while k < line_runs.len() && line_runs[k].kind != SpanKind::Equal {
            match line_runs[k].kind {
                SpanKind::Delete => li += line_runs[k].n,
                _ => lj += line_runs[k].n,
            }
            k += 1;
        }
        let oa = block(&la, li0, li, &a);
        let ob = block(&lb, lj0, lj, &b);
        let (mut runs, ex) = lcs_runs(&a[oa.clone()], &b[ob.clone()], cap);
        exact &= ex;
        cleanup_semantic(&mut runs);
        let mut j = ob.start;
        for r in runs {
            match r.kind {
                SpanKind::Equal => {
                    ops.push(Op::Equal(r.n));
                    j += r.n;
                }
                SpanKind::Delete => ops.push(Op::Delete(r.n)),
                SpanKind::Insert => {
                    ops.push(Op::Insert(b[j..j + r.n].iter().collect()));
                    j += r.n;
                }
            }
        }
    }
    Diff { ops: normalise(ops), exact }
}

/// Code-point range covering lines `from..to` (empty range at the right
/// place when the block has no lines on this side).
fn block(lines: &[Range<usize>], from: usize, to: usize, text: &[char]) -> Range<usize> {
    if from == to {
        let at = if from < lines.len() { lines[from].start } else { text.len() };
        at..at
    } else {
        lines[from].start..lines[to - 1].end
    }
}

/// Lines as code-point ranges, each including its `\n`; the last line may
/// lack one. Empty text has no lines.
fn line_ranges(t: &[char]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, &c) in t.iter().enumerate() {
        if c == '\n' {
            out.push(start..i + 1);
            start = i + 1;
        }
    }
    if start < t.len() {
        out.push(start..t.len());
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Run {
    kind: SpanKind,
    n: usize,
}

fn push_run(out: &mut Vec<Run>, kind: SpanKind, n: usize) {
    if n == 0 {
        return;
    }
    if let Some(last) = out.last_mut() {
        if last.kind == kind {
            last.n += n;
            return;
        }
    }
    out.push(Run { kind, n });
}

/// Equal/Delete/Insert runs turning `a` into `b`: common prefix and
/// suffix, then an LCS of the middle (removed before added on a tie), or
/// one replaced middle when the table would exceed `cap` cells. Returns
/// whether the LCS ran (true) or the fallback was used (false).
fn lcs_runs<T: Eq>(a: &[T], b: &[T], cap: usize) -> (Vec<Run>, bool) {
    let mut p = 0;
    while p < a.len() && p < b.len() && a[p] == b[p] {
        p += 1;
    }
    let mut s = 0;
    while s < a.len() - p && s < b.len() - p && a[a.len() - 1 - s] == b[b.len() - 1 - s] {
        s += 1;
    }
    let (am, bm) = (&a[p..a.len() - s], &b[p..b.len() - s]);
    let (n, m) = (am.len(), bm.len());
    let mut out = Vec::new();
    push_run(&mut out, SpanKind::Equal, p);
    let mut exact = true;
    if n == 0 || m == 0 {
        push_run(&mut out, SpanKind::Delete, n);
        push_run(&mut out, SpanKind::Insert, m);
    } else if (n + 1).saturating_mul(m + 1) > cap {
        exact = false;
        push_run(&mut out, SpanKind::Delete, n);
        push_run(&mut out, SpanKind::Insert, m);
    } else {
        // l[i][j] = LCS length of am[i..] and bm[j..]
        let w = m + 1;
        let mut l = vec![0u32; (n + 1) * w];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                l[i * w + j] = if am[i] == bm[j] {
                    l[(i + 1) * w + j + 1] + 1
                } else {
                    l[(i + 1) * w + j].max(l[i * w + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n || j < m {
            if i < n && j < m && am[i] == bm[j] {
                push_run(&mut out, SpanKind::Equal, 1);
                i += 1;
                j += 1;
            } else if i < n && (j == m || l[(i + 1) * w + j] >= l[i * w + j + 1]) {
                push_run(&mut out, SpanKind::Delete, 1);
                i += 1;
            } else {
                push_run(&mut out, SpanKind::Insert, 1);
                j += 1;
            }
        }
    }
    push_run(&mut out, SpanKind::Equal, s);
    (normalise_runs(out), exact)
}

/// Merge runs so that between equalities there is at most one Delete
/// followed by one Insert.
fn normalise_runs(runs: Vec<Run>) -> Vec<Run> {
    let mut out = Vec::with_capacity(runs.len());
    let (mut del, mut ins) = (0usize, 0usize);
    for r in runs {
        match r.kind {
            SpanKind::Delete => del += r.n,
            SpanKind::Insert => ins += r.n,
            SpanKind::Equal => {
                push_run(&mut out, SpanKind::Delete, del);
                push_run(&mut out, SpanKind::Insert, ins);
                del = 0;
                ins = 0;
                push_run(&mut out, SpanKind::Equal, r.n);
            }
        }
    }
    push_run(&mut out, SpanKind::Delete, del);
    push_run(&mut out, SpanKind::Insert, ins);
    out
}

/// diff-match-patch's semantic rule: an equality with changes on both
/// sides that is no longer than the larger edit on each side is a
/// coincidence; turn it into delete + insert. Repeat until stable (each
/// round removes one equality, so this terminates).
fn cleanup_semantic(runs: &mut Vec<Run>) {
    loop {
        let r = std::mem::take(runs);
        *runs = normalise_runs(r);
        let mut hit = None;
        for k in 0..runs.len() {
            if runs[k].kind != SpanKind::Equal {
                continue;
            }
            let before = side(runs, k, false);
            let after = side(runs, k, true);
            if before > 0 && after > 0 && runs[k].n <= before && runs[k].n <= after {
                hit = Some(k);
                break;
            }
        }
        let Some(k) = hit else { return };
        let n = runs[k].n;
        runs[k] = Run { kind: SpanKind::Delete, n };
        runs.insert(k + 1, Run { kind: SpanKind::Insert, n });
    }
}

/// max(deleted, inserted) of the change group directly before/after `k`.
fn side(runs: &[Run], k: usize, forward: bool) -> usize {
    let (mut del, mut ins) = (0, 0);
    let mut idx = k;
    loop {
        if forward {
            idx += 1;
            if idx >= runs.len() {
                break;
            }
        } else {
            if idx == 0 {
                break;
            }
            idx -= 1;
        }
        match runs[idx].kind {
            SpanKind::Equal => break,
            SpanKind::Delete => del += runs[idx].n,
            SpanKind::Insert => ins += runs[idx].n,
        }
    }
    del.max(ins)
}

/// Same normal form for ops: merge equal runs, one Delete then one Insert
/// between equalities, drop empties.
fn normalise(ops: Vec<Op>) -> Vec<Op> {
    let mut out: Vec<Op> = Vec::with_capacity(ops.len());
    let mut del = 0usize;
    let mut ins = String::new();
    fn flush(out: &mut Vec<Op>, del: &mut usize, ins: &mut String) {
        if *del > 0 {
            out.push(Op::Delete(*del));
            *del = 0;
        }
        if !ins.is_empty() {
            out.push(Op::Insert(std::mem::take(ins)));
        }
    }
    for op in ops {
        match op {
            Op::Delete(n) => del += n,
            Op::Insert(s) => ins.push_str(&s),
            Op::Equal(n) => {
                flush(&mut out, &mut del, &mut ins);
                if n == 0 {
                    continue;
                }
                if let Some(Op::Equal(m)) = out.last_mut() {
                    *m += n;
                } else {
                    out.push(Op::Equal(n));
                }
            }
        }
    }
    flush(&mut out, &mut del, &mut ins);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(old: &str, new: &str) -> Vec<Op> {
        let r = diff(old, new);
        assert_eq!(r.apply(old).as_deref(), Some(new), "diff of {old:?} -> {new:?}");
        r.ops
    }

    fn ins(s: &str) -> Op {
        Op::Insert(s.to_string())
    }

    /// Structural invariants every diff must satisfy.
    fn check(old: &str, new: &str, r: &Diff) {
        assert_eq!(r.apply(old).as_deref(), Some(new), "apply {old:?} -> {new:?}: {:?}", r.ops);
        assert_eq!(r.old_len(), old.chars().count());
        assert_eq!(r.new_len(), new.chars().count());
        for w in r.ops.windows(2) {
            let same = matches!(
                (&w[0], &w[1]),
                (Op::Equal(_), Op::Equal(_)) | (Op::Delete(_), Op::Delete(_)) | (Op::Insert(_), Op::Insert(_))
            );
            assert!(!same, "adjacent same-kind ops: {:?}", r.ops);
            assert!(!matches!((&w[0], &w[1]), (Op::Insert(_), Op::Delete(_))), "insert before delete: {:?}", r.ops);
        }
        for o in &r.ops {
            match o {
                Op::Equal(n) | Op::Delete(n) => assert!(*n > 0),
                Op::Insert(s) => assert!(!s.is_empty()),
            }
        }
        // equal spans really are equal text
        let a: Vec<char> = old.chars().collect();
        let b: Vec<char> = new.chars().collect();
        for s in r.spans() {
            if s.kind == SpanKind::Equal {
                assert_eq!(a[s.old.clone()], b[s.new.clone()]);
            }
        }
    }

    #[test]
    fn identical_and_empty_texts() {
        assert_eq!(d("", ""), vec![]);
        assert_eq!(d("abc\ndef\n", "abc\ndef\n"), vec![Op::Equal(8)]);
        assert_eq!(d("", "hello\n"), vec![ins("hello\n")]);
        assert_eq!(d("hello\n", ""), vec![Op::Delete(6)]);
        assert!(diff("x", "y").exact);
    }

    #[test]
    fn one_changed_word_does_not_relabel_the_line() {
        let old = "first line\nthe quick brown fox\nlast line\n";
        let new = "first line\nthe quick red fox\nlast line\n";
        assert_eq!(d(old, new), vec![Op::Equal(21), Op::Delete(5), ins("red"), Op::Equal(15)]);
    }

    #[test]
    fn inserted_and_removed_lines() {
        assert_eq!(d("a\nc\n", "a\nb\nc\n"), vec![Op::Equal(2), ins("b\n"), Op::Equal(2)]);
        assert_eq!(d("a\nb\nc\n", "a\nc\n"), vec![Op::Equal(2), Op::Delete(2), Op::Equal(2)]);
        // trailing newline added / removed
        assert_eq!(d("a", "a\n"), vec![Op::Equal(1), ins("\n")]);
        assert_eq!(d("a\n", "a"), vec![Op::Equal(1), Op::Delete(1)]);
    }

    #[test]
    fn unchanged_lines_between_changes_stay_equal() {
        let old = "one\ntwo\nthree\nfour\nfive\n";
        let new = "ONE\ntwo\nthree\nfour\nFIVE\n";
        let r = diff(old, new);
        check(old, new, &r);
        let map = r.old_to_new();
        // "two\nthree\nfour\n" (old 4..19) all survive in place
        for (i, m) in map.iter().enumerate().take(19).skip(4) {
            assert_eq!(*m, Some(i));
        }
        assert_eq!(map[0], None);
    }

    #[test]
    fn crlf_lines_stay_together() {
        let old = "a\r\nb\r\nc\r\n";
        let new = "a\r\nB\r\nc\r\n";
        assert_eq!(d(old, new), vec![Op::Equal(3), Op::Delete(1), ins("B"), Op::Equal(5)]);
        // CRLF -> LF is a change of the \r only
        assert_eq!(d("x\r\n", "x\n"), vec![Op::Equal(1), Op::Delete(1), Op::Equal(1)]);
    }

    #[test]
    fn semantic_cleanup_folds_coincidental_letters() {
        // raw LCS keeps "o" and "s"; both are coincidences
        assert_eq!(d("mouse", "sofas"), vec![Op::Delete(5), ins("sofas")]);
        // a real shared word survives
        assert_eq!(
            d("the cat sat", "the dog sat"),
            vec![Op::Equal(4), Op::Delete(3), ins("dog"), Op::Equal(4)]
        );
    }

    #[test]
    fn emoji_are_single_code_points() {
        // U+1F600 -> U+1F603: one code point (two UTF-16 units, four bytes)
        assert_eq!(d("a😀b", "a😃b"), vec![Op::Equal(1), Op::Delete(1), ins("😃"), Op::Equal(1)]);
        let r = diff("x 😀😀 y", "x 😀 y");
        check("x 😀😀 y", "x 😀 y", &r);
        assert_eq!(r.old_len(), 6);
        assert_eq!(r.new_len(), 5);
    }

    #[test]
    fn zwj_sequence_partially_changed() {
        // family man-woman-girl -> man-woman-boy: only the last code point
        let old = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        let new = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F466}";
        assert_eq!(d(old, new), vec![Op::Equal(4), Op::Delete(1), ins("\u{1F466}")]);
        // skin tone modifier added
        assert_eq!(d("👍", "👍🏽"), vec![Op::Equal(1), ins("🏽")]);
    }

    #[test]
    fn combining_marks_are_not_normalised() {
        // decomposed e + U+0301 vs precomposed é: different code points
        let nfd = "cafe\u{301}";
        let nfc = "caf\u{e9}";
        let r = diff(nfd, nfc);
        check(nfd, nfc, &r);
        assert_eq!(r.ops, vec![Op::Equal(3), Op::Delete(2), ins("\u{e9}")]);
        // a combining accent added by itself is a one-code-point insert
        assert_eq!(d("cafe", "cafe\u{301}"), vec![Op::Equal(4), ins("\u{301}")]);
    }

    #[test]
    fn cjk_text() {
        let old = "日本語のテキストです。\n二行目。\n";
        let new = "日本語の文章です。\n二行目。\n";
        assert_eq!(d(old, new), vec![Op::Equal(4), Op::Delete(4), ins("文章"), Op::Equal(9)]);
        let r = diff("中文测试", "中文的测试");
        assert_eq!(r.ops, vec![Op::Equal(2), ins("的"), Op::Equal(2)]);
    }

    #[test]
    fn spans_and_lengths() {
        let r = diff("abcXdef", "abcYYdef");
        assert_eq!(
            r.spans(),
            vec![
                Span { kind: SpanKind::Equal, old: 0..3, new: 0..3 },
                Span { kind: SpanKind::Delete, old: 3..4, new: 3..3 },
                Span { kind: SpanKind::Insert, old: 4..4, new: 3..5 },
                Span { kind: SpanKind::Equal, old: 4..7, new: 5..8 },
            ]
        );
        assert_eq!(r.old_to_new(), vec![Some(0), Some(1), Some(2), None, Some(5), Some(6), Some(7)]);
        assert_eq!(r.apply("too short"), None);
        assert_eq!(r.apply("abcXdefEXTRA"), None);
    }

    #[test]
    fn size_cap_falls_back_to_one_replaced_middle() {
        let old = "head\nalpha beta gamma\nmiddle one\ntail\n";
        let new = "head\nalpha BETA gamma\nmiddle two\ntail\n";
        // cap too small for any table: prefix/suffix trimmed, middle replaced
        let r = diff_capped(old, new, 4);
        check(old, new, &r);
        assert!(!r.exact);
        // still trims the common characters around the change
        assert_eq!(r.ops.first(), Some(&Op::Equal(11)));
        assert_eq!(r.ops.last(), Some(&Op::Equal(6))); // "\ntail\n"
        assert_eq!(r.ops.len(), 4); // equal, delete, insert, equal
        // with the default cap the same input is exact and finer
        let fine = diff(old, new);
        assert!(fine.exact);
        assert!(fine.ops.len() > 4);
    }

    #[test]
    fn large_inputs_degrade_but_stay_correct() {
        // two very different 3000-line texts: line table 9M cells > cap
        let old: String = (0..3000).map(|i| format!("old line {i}\n")).collect();
        let new: String = (0..3000).map(|i| format!("new row {}\n", i * 7)).collect();
        let r = diff(&old, &new);
        check(&old, &new, &r);
        assert!(!r.exact);
    }

    #[test]
    fn deterministic() {
        let old = "a b c d e f\ng h i\n";
        let new = "a c b d f e\ng i h\n";
        assert_eq!(diff(old, new), diff(old, new));
    }

    /// xorshift64*: tiny deterministic PRNG for the property tests.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    const ALPHABET: &[char] = &[
        'a', 'b', 'c', ' ', '\n', '\n', '\r', 'é', 'e', '\u{301}', '日', '本', '😀', '\u{200D}', '👍', '\u{1F3FD}',
    ];

    fn random_text(rng: &mut Rng, max: usize) -> String {
        let n = rng.below(max + 1);
        (0..n).map(|_| ALPHABET[rng.below(ALPHABET.len())]).collect()
    }

    /// Mutate `t` with a few random inserts/deletes/replacements, so old
    /// and new share structure (pure random pairs rarely do).
    fn mutate(rng: &mut Rng, t: &str) -> String {
        let mut c: Vec<char> = t.chars().collect();
        for _ in 0..1 + rng.below(5) {
            let at = rng.below(c.len() + 1);
            match rng.below(3) {
                0 => {
                    let s = random_text(rng, 6);
                    c.splice(at..at, s.chars());
                }
                1 => {
                    let end = (at + rng.below(6)).min(c.len());
                    c.drain(at..end);
                }
                _ => {
                    let end = (at + rng.below(4)).min(c.len());
                    let s = random_text(rng, 4);
                    c.splice(at..end, s.chars());
                }
            }
        }
        c.into_iter().collect()
    }

    #[test]
    fn property_apply_reproduces_new_text() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for _ in 0..600 {
            let old = random_text(&mut rng, 60);
            let new = if rng.below(4) == 0 { random_text(&mut rng, 60) } else { mutate(&mut rng, &old) };
            let r = diff(&old, &new);
            check(&old, &new, &r);
            assert!(r.exact);
            // and the reverse direction
            check(&new, &old, &diff(&new, &old));
        }
    }

    #[test]
    fn property_with_tiny_caps() {
        let mut rng = Rng(42);
        for _ in 0..400 {
            let old = random_text(&mut rng, 40);
            let new = mutate(&mut rng, &old);
            let cap = rng.below(200);
            check(&old, &new, &diff_capped(&old, &new, cap));
        }
    }

    #[test]
    fn property_unchanged_text_maps_to_itself() {
        let mut rng = Rng(7);
        for _ in 0..200 {
            let t = random_text(&mut rng, 80);
            let r = diff(&t, &t);
            let n = t.chars().count();
            if n == 0 {
                assert!(r.ops.is_empty());
            } else {
                assert_eq!(r.ops, vec![Op::Equal(n)]);
            }
            assert_eq!(r.old_to_new(), (0..n).map(Some).collect::<Vec<_>>());
        }
    }

    #[test]
    fn property_prefix_and_suffix_survive() {
        // text only changed in the middle: every code point of the common
        // prefix and suffix keeps its place. The middles are non-empty,
        // newline-free and drawn from letters absent from the rest, so the
        // alignment is unambiguous (with shared letters an equally minimal
        // diff may legitimately shift a run).
        let mut rng = Rng(1234);
        let mid = |rng: &mut Rng| -> String { (0..1 + rng.below(10)).map(|_| ['X', 'Y', 'Z'][rng.below(3)]).collect() };
        for _ in 0..300 {
            let pre = random_text(&mut rng, 20);
            let suf = random_text(&mut rng, 20);
            let mid_a = mid(&mut rng);
            let mid_b = mid(&mut rng);
            let old = format!("{pre}{mid_a}{suf}");
            let new = format!("{pre}{mid_b}{suf}");
            let r = diff(&old, &new);
            check(&old, &new, &r);
            let map = r.old_to_new();
            let (p, s) = (pre.chars().count(), suf.chars().count());
            for (i, m) in map.iter().enumerate().take(p) {
                assert_eq!(*m, Some(i), "{old:?} -> {new:?}");
            }
            let (on, nn) = (old.chars().count(), new.chars().count());
            for k in 0..s {
                assert_eq!(map[on - 1 - k], Some(nn - 1 - k), "{old:?} -> {new:?}");
            }
        }
    }
}
