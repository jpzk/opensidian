// SPDX-License-Identifier: GPL-3.0-or-later
//! The one place where positions are converted. Three ways to count:
//!
//! - FILE: UTF-8 bytes of the note as it is on disk, with a BOM and `\r\n`.
//!   What comment files store (`base-range`, `length`).
//! - TEXT: UTF-8 bytes of the text with every line end as `\n`. What the
//!   resolver works in, so a note whose line ends were converted still matches.
//! - EDITOR: UTF-16 units of that same text. The editor holds every note with
//!   `\n` line ends, whatever is on disk, and keeps a BOM as one character.
//!
//! Also here: borders of visible characters (extended grapheme clusters; an
//! emoji can be several code points) and line numbers.

use std::ops::Range;
use unicode_segmentation::GraphemeCursor;

const BOM: char = '\u{feff}';
/// Bytes of text between two remembered positions.
const MARK_EVERY: usize = 1024;

#[derive(Debug, Clone)]
pub struct NoteText {
    text: String,
    /// TEXT offsets of the `\n` that are `\r\n` in the file
    crlf: Vec<usize>,
    /// (TEXT offset, EDITOR offset) of some characters, both ascending
    marks: Vec<(usize, usize)>,
    /// TEXT offsets of every `\n`
    breaks: Vec<usize>,
}

/// Every line end as `\n`, like the editor does it.
pub fn lf(s: &str) -> String {
    if s.contains('\r') { s.replace("\r\n", "\n").replace('\r', "\n") } else { s.to_string() }
}

impl NoteText {
    /// `None`: the file is not UTF-8 text, positions in it have no meaning.
    pub fn from_bytes(b: &[u8]) -> Option<NoteText> {
        std::str::from_utf8(b).ok().map(NoteText::new)
    }

    /// `file` = the content of the file, unchanged.
    pub fn new(file: &str) -> NoteText {
        let mut t = NoteText { text: String::with_capacity(file.len()), crlf: Vec::new(), marks: vec![(0, 0)], breaks: Vec::new() };
        let mut units = 0;
        let mut next_mark = MARK_EVERY;
        let mut it = file.chars().peekable();
        while let Some(c) = it.next() {
            let at = t.text.len();
            if at >= next_mark {
                t.marks.push((at, units));
                next_mark = at + MARK_EVERY;
            }
            let c = match c {
                '\r' if it.peek() == Some(&'\n') => {
                    it.next();
                    t.crlf.push(at);
                    '\n'
                }
                '\r' => '\n',
                c => c,
            };
            if c == '\n' {
                t.breaks.push(at);
            }
            t.text.push(c);
            units += c.len_utf16();
        }
        t
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Where the text begins: after a BOM.
    pub fn start(&self) -> usize {
        if self.text.starts_with(BOM) { BOM.len_utf8() } else { 0 }
    }

    /// The whole note.
    pub fn all(&self) -> Range<usize> {
        self.start()..self.text.len()
    }

    // ---- FILE ----

    pub fn file_len(&self) -> u64 {
        (self.text.len() + self.crlf.len()) as u64
    }

    fn file_at(&self, at: usize) -> u64 {
        (at + self.crlf.partition_point(|&b| b < at)) as u64
    }

    pub fn to_file(&self, r: &Range<usize>) -> Range<u64> {
        self.file_at(r.start)..self.file_at(r.end)
    }

    /// TEXT offset; a position between `\r` and `\n` is the one before both.
    fn at_file(&self, f: u64) -> Option<usize> {
        let f = usize::try_from(f).ok().filter(|&f| f <= self.text.len() + self.crlf.len())?;
        // the i-th `\r` is at file offset crlf[i] + i
        let (mut lo, mut hi) = (0, self.crlf.len());
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.crlf[mid] + mid < f { lo = mid + 1 } else { hi = mid }
        }
        Some(f - lo).filter(|&at| self.text.is_char_boundary(at))
    }

    /// `None`: not a range of this file.
    pub fn from_file(&self, r: &Range<u64>) -> Option<Range<usize>> {
        let (a, b) = (self.at_file(r.start)?, self.at_file(r.end)?);
        (a < b).then_some(a..b)
    }

    /// The text of `r` as it is in the file.
    pub fn raw(&self, r: &Range<usize>) -> String {
        let mut o = String::with_capacity(r.len() + 8);
        let mut at = r.start;
        for &b in &self.crlf[self.crlf.partition_point(|&b| b < r.start)..] {
            if b >= r.end {
                break;
            }
            o.push_str(&self.text[at..b]);
            o.push('\r');
            at = b;
        }
        o.push_str(&self.text[at..r.end]);
        o
    }

    /// `r` in code points of the file, which is what the agent tools count in.
    pub fn code_points(&self, r: &Range<usize>) -> Range<usize> {
        let count = |r: Range<usize>| {
            let crs = self.crlf[self.crlf.partition_point(|&b| b < r.start)..].iter().take_while(|&&b| b < r.end).count();
            self.text[r].chars().count() + crs
        };
        let from = count(0..r.start);
        from..from + count(r.clone())
    }

    // ---- EDITOR ----

    fn editor_at(&self, at: usize) -> usize {
        let (t, u) = self.marks[self.marks.partition_point(|m| m.0 <= at) - 1];
        u + self.text[t..at].chars().map(char::len_utf16).sum::<usize>()
    }

    pub fn to_editor(&self, r: &Range<usize>) -> Range<usize> {
        self.editor_at(r.start)..self.editor_at(r.end)
    }

    /// A position inside a surrogate pair is the one before it.
    fn at_editor(&self, unit: usize) -> Option<usize> {
        let (t, mut u) = self.marks[self.marks.partition_point(|m| m.1 <= unit) - 1];
        for (i, c) in self.text[t..].char_indices() {
            if u + c.len_utf16() > unit {
                return Some(t + i);
            }
            u += c.len_utf16();
        }
        (u == unit).then_some(self.text.len())
    }

    /// A selection in the editor. `None`: outside the note. An empty selection
    /// stays empty.
    pub fn from_editor(&self, r: &Range<usize>) -> Option<Range<usize>> {
        let (a, b) = (self.at_editor(r.start)?, self.at_editor(r.end)?);
        (a <= b).then_some(a..b)
    }

    // ---- lines and visible characters ----

    /// First and last line of a range, from 1. The line end belongs to its line.
    pub fn lines(&self, r: &Range<usize>) -> (usize, usize) {
        let line = |at: usize| self.breaks.partition_point(|&b| b < at) + 1;
        (line(r.start), line(if r.end > r.start { floor(&self.text, r.end - 1) } else { r.end }))
    }

    /// `r` made larger until it cuts no visible character, and without the BOM.
    pub fn widen(&self, r: &Range<usize>) -> Range<usize> {
        let (mut a, mut b) = (r.start.max(self.start()), r.end.max(self.start()));
        while !is_edge(&self.text, a) {
            a = floor(&self.text, a - 1);
        }
        while b > a && !is_edge(&self.text, b) {
            b = ceil(&self.text, b + 1);
        }
        a..b
    }
}

/// The character boundary at or before `i`.
pub(super) fn floor(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// The character boundary at or after `i`.
pub(super) fn ceil(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// Can `s` be cut at byte `i` without cutting through a visible character?
pub(super) fn is_edge(s: &str, i: usize) -> bool {
    if i == 0 || i >= s.len() {
        return true;
    }
    if !s.is_char_boundary(i) {
        return false;
    }
    let b = s.as_bytes();
    if b[i - 1] < 0x80 && b[i] < 0x80 {
        return b[i - 1] != b'\r' || b[i] != b'\n';
    }
    // the whole text is one chunk, so the cursor never asks for more context
    GraphemeCursor::new(i, s.len(), true).is_boundary(s, 0).unwrap_or(true)
}

/// A single visible character above this many code points is cut after all: a
/// stored text stays short whatever the note holds.
const HUGE: usize = 256;

/// The first part of `s`: up to `max` code points, at least one visible character.
pub(super) fn head(s: &str, max: usize) -> &str {
    let (mut last, mut n) = (0, 0);
    for (i, c) in s.char_indices() {
        let end = i + c.len_utf8();
        n += 1;
        if is_edge(s, end) {
            if n > max && last > 0 {
                break;
            }
            last = end;
        }
        if n >= max && (last > 0 || n >= HUGE) {
            break;
        }
    }
    if last == 0 { &s[..s.char_indices().nth(HUGE).map_or(s.len(), |x| x.0)] } else { &s[..last] }
}

/// The last part of `s`, like [`head`].
pub(super) fn tail(s: &str, max: usize) -> &str {
    let (mut last, mut n) = (s.len(), 0);
    for (i, _) in s.char_indices().rev() {
        n += 1;
        if is_edge(s, i) {
            if n > max && last < s.len() {
                break;
            }
            last = i;
        }
        if n >= max && (last < s.len() || n >= HUGE) {
            break;
        }
    }
    if last == s.len() { &s[s.char_indices().rev().nth(HUGE - 1).map_or(0, |x| x.0)..] } else { &s[last..] }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAMILY: &str = "👩\u{200d}👩\u{200d}👧";

    #[test]
    fn file_text_and_editor_positions() {
        // BOM (3 bytes, 1 unit), é (2, 1), \r\n (2 bytes in the file, 1 in text and editor), 😀 (4, 2)
        let t = NoteText::new("\u{feff}é\r\n😀x\ry");
        assert_eq!(t.text(), "\u{feff}é\n😀x\ny");
        assert_eq!(t.file_len(), 3 + 2 + 2 + 4 + 1 + 1 + 1);
        assert_eq!(t.all(), 3..13);
        let smile = 6..10;
        assert_eq!(&t.text()[smile.clone()], "😀");
        assert_eq!(t.to_file(&smile), 7..11);
        assert_eq!(t.to_editor(&smile), 3..5);
        assert_eq!(t.from_file(&(7..11)), Some(smile.clone()));
        assert_eq!(t.from_editor(&(3..5)), Some(smile.clone()));
        assert_eq!(t.from_editor(&(4..5)), Some(smile), "inside a surrogate pair");
        assert_eq!(t.from_file(&(6..11)), Some(5..10), "between CR and LF");
        assert_eq!(t.from_file(&(8..11)), None, "inside a character");
        assert_eq!(t.from_file(&(7..99)), None);
        assert_eq!(t.from_editor(&(0..99)), None);
        assert_eq!(t.raw(&(3..10)), "é\r\n😀");
    }

    #[test]
    fn every_position_converts_there_and_back_in_a_long_note() {
        let file = "a\r\né漢👩\u{200d}👩\u{200d}👧 text\n".repeat(100);
        let t = NoteText::new(&file);
        for (i, _) in t.text().char_indices() {
            let r = i..t.text().len();
            assert_eq!(t.from_file(&t.to_file(&r)), Some(r.clone()));
            assert_eq!(t.from_editor(&t.to_editor(&r)), Some(r.clone()));
            assert_eq!(&file[t.to_file(&r).start as usize..], t.raw(&r));
        }
        assert_eq!(t.to_editor(&(0..t.text().len())).end, t.text().encode_utf16().count());
    }

    #[test]
    fn lines_count_from_one_and_a_line_end_belongs_to_its_line() {
        let t = NoteText::new("one\r\ntwo\r\nthree");
        assert_eq!(t.lines(&(0..3)), (1, 1));
        assert_eq!(t.lines(&(0..4)), (1, 1));
        assert_eq!(t.lines(&(4..7)), (2, 2));
        assert_eq!(t.lines(&(2..9)), (1, 3));
        assert_eq!(t.lines(&t.all()), (1, 3));
    }

    #[test]
    fn a_range_never_cuts_a_visible_character() {
        let s = format!("a{FAMILY}e\u{301}b");
        let t = NoteText::new(&s);
        let fam = 1..1 + FAMILY.len();
        assert_eq!(t.widen(&(1..5)), fam);
        assert_eq!(t.widen(&(5..8)), fam);
        assert_eq!(t.widen(&(fam.end..fam.end + 1)), fam.end..fam.end + 3, "letter with its accent");
        assert_eq!(NoteText::new("\u{feff}ab").widen(&(0..4)), 3..4, "the BOM is not part of a scope");
    }

    #[test]
    fn shortened_texts_end_at_a_visible_character() {
        let s = FAMILY.repeat(20);
        assert_eq!(head(&s, 12), FAMILY.repeat(2));
        assert_eq!(tail(&s, 12), FAMILY.repeat(2));
        assert_eq!(head(&s, 2), FAMILY, "at least one");
        assert_eq!(tail(&s, 2), FAMILY);
        assert_eq!((head("abc", 64), tail("abc", 64), head("", 9), tail("", 9)), ("abc", "abc", "", ""));
        let huge = format!("a{}", "\u{301}".repeat(5000));
        assert_eq!(head(&huge, 64).chars().count(), 256);
        assert_eq!(tail(&huge, 64).chars().count(), 256);
    }
}
