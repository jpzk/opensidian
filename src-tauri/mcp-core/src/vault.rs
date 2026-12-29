// SPDX-License-Identifier: GPL-3.0-or-later
//! Markdown-level helpers behind `note_outline`, `note_links`,
//! `note_propose_props` and `note_propose_move`: everything here is a pure
//! function of note text (and, for links, the list of vault files).
//!
//! * **Blocks.** A note is split into frontmatter, code (fenced with ``` or
//!   ~~~, the closing fence at least as long as the opener; indented by 4+
//!   columns where no paragraph or list is open) and prose. Inside prose,
//!   inline code spans, `<!-- -->` and Obsidian `%% %%` comments and
//!   backslash escapes are masked. Headings and links are only read from
//!   unmasked prose; links are also read from frontmatter (Obsidian treats
//!   `"[[x]]"` property values as links).
//! * **Outline.** ATX headings (the rules of the app's `src/outline.rs`,
//!   copied and extended) with 1-based line, code-point section range
//!   `from..to` (up to the next heading of the same or a higher level) and
//!   `size`.
//! * **Frontmatter.** A deliberately small YAML subset: top-level
//!   `key: value` entries whose values are scalars, flow/JSON values or a
//!   block list of scalars. Anything else is kept as an opaque entry (its
//!   bytes survive untouched). Edits replace or insert one entry; after the
//!   edit the frontmatter is parsed again and the change is refused unless
//!   every untouched entry is byte-identical, every set key reads back as
//!   the requested value and the body is unchanged.
//! * **Links.** `[[wiki]]`, `![[embed]]`, `[md](link)` and `![md](embed)`
//!   with code-point and byte ranges of the path part, resolved like the
//!   app's `src/filemove.rs` (case-insensitive; vault path, then relative,
//!   then unique-by-suffix). A link that matches several files is
//!   *ambiguous*: reported with its candidates, never guessed.
//! * **Move plan.** For a rename/move: every link whose meaning would
//!   change is rewritten (only its path part; `!`, `#subpath`, `|alias`
//!   and link text are kept) in the vault's link format; links that are
//!   ambiguous, or for which no unambiguous new spelling exists, are listed
//!   as not rewritten. Canvas file cards pointing at the note are listed.

use std::collections::{HashMap, HashSet};
use std::fmt;

use serde_json::{json, Map, Number, Value};

use crate::hunks::{content_hash, LineIndex};
use crate::paths::VaultPath;

// ---------------------------------------------------------------- blocks

#[derive(Debug, Clone, Copy)]
struct Ln {
    start: usize,
    /// end of the line content, before `\r\n` / `\n`
    end: usize,
    /// start of the next line
    next: usize,
}

fn split_lines(text: &str) -> Vec<Ln> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut s = 0;
    while s < text.len() {
        let (e, next) = match text[s..].find('\n') {
            Some(k) => (s + k, s + k + 1),
            None => (text.len(), text.len()),
        };
        let end = if e > s && b[e - 1] == b'\r' { e - 1 } else { e };
        out.push(Ln { start: s, end, next });
        s = next;
    }
    out
}

/// Index of the closing frontmatter line, if the note has frontmatter.
fn fm_close(text: &str, lines: &[Ln]) -> Option<usize> {
    let first = lines.first()?;
    if text[first.start..first.end].trim_end() != "---" {
        return None;
    }
    lines.iter().enumerate().skip(1).find_map(|(i, l)| {
        matches!(text[l.start..l.end].trim_end(), "---" | "...").then_some(i)
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Front,
    Code,
    Text,
}

fn indent_cols(l: &str) -> usize {
    let mut n = 0;
    for c in l.chars() {
        match c {
            ' ' => n += 1,
            '\t' => n += 4 - n % 4,
            _ => break,
        }
    }
    n
}

/// `(fence char, run length)` when `l` opens a fenced code block.
fn fence_open(l: &str) -> Option<(char, usize)> {
    let t = l.trim_start_matches(' ');
    if l.len() - t.len() > 3 {
        return None;
    }
    for c in ['`', '~'] {
        let run = t.chars().take_while(|&x| x == c).count();
        if run >= 3 {
            if c == '`' && t[run..].contains('`') {
                return None;
            }
            return Some((c, run));
        }
    }
    None
}

fn fence_closes(l: &str, c: char, n: usize) -> bool {
    let t = l.trim_start_matches(' ');
    if l.len() - t.len() > 3 {
        return false;
    }
    let run = t.chars().take_while(|&x| x == c).count();
    run >= n && t[run * c.len_utf8()..].trim().is_empty()
}

fn is_list_item(t: &str) -> bool {
    let b = t.as_bytes();
    if b.len() >= 2 && matches!(b[0], b'-' | b'*' | b'+') && matches!(b[1], b' ' | b'\t') {
        return true;
    }
    if b.first() == Some(&b'-') && b.len() == 1 {
        return true;
    }
    let d = b.iter().take_while(|c| c.is_ascii_digit()).count();
    (1..=9).contains(&d)
        && matches!(b.get(d), Some(b'.' | b')'))
        && matches!(b.get(d + 1), None | Some(b' ' | b'\t'))
}

fn is_atx(l: &str) -> bool {
    atx_heading(l).is_some()
}

fn classify(text: &str, lines: &[Ln]) -> Vec<Kind> {
    let mut kinds = vec![Kind::Text; lines.len()];
    let body = match fm_close(text, lines) {
        Some(c) => {
            kinds[..=c].fill(Kind::Front);
            c + 1
        }
        None => 0,
    };
    let mut fence: Option<(char, usize)> = None;
    let (mut para_open, mut in_list) = (false, false);
    for i in body..lines.len() {
        let l = &text[lines[i].start..lines[i].end];
        if let Some((c, n)) = fence {
            kinds[i] = Kind::Code;
            if fence_closes(l, c, n) {
                fence = None;
            }
            continue;
        }
        if let Some(f) = fence_open(l) {
            kinds[i] = Kind::Code;
            fence = Some(f);
            para_open = false;
            continue;
        }
        if l.trim().is_empty() {
            para_open = false;
            continue;
        }
        let ind = indent_cols(l);
        if ind >= 4 {
            if !para_open && !in_list {
                kinds[i] = Kind::Code;
            } else {
                para_open = true;
            }
            continue;
        }
        if is_atx(l) {
            para_open = false;
            in_list = false;
        } else if is_list_item(l.trim_start()) {
            in_list = true;
            para_open = true;
        } else {
            if !para_open {
                in_list = false;
            }
            para_open = true;
        }
    }
    kinds
}

const PROSE: u8 = 0;
const ESCAPED: u8 = 1;
const HIDDEN: u8 = 2;

/// Per byte: prose, escaped character, or hidden (code, comment).
fn build_mask(text: &str, lines: &[Ln], kinds: &[Kind]) -> Vec<u8> {
    let b = text.as_bytes();
    let n = b.len();
    let mut m = vec![PROSE; n];
    let mut front_end = 0;
    for (l, k) in lines.iter().zip(kinds) {
        match k {
            Kind::Code => m[l.start..l.next].fill(HIDDEN),
            Kind::Front => front_end = l.next,
            Kind::Text => {}
        }
    }
    let mut i = front_end;
    while i < n {
        if m[i] != PROSE {
            i += 1;
            continue;
        }
        if b[i..].starts_with(b"<!--") {
            let e = text[i + 4..].find("-->").map(|k| i + 4 + k + 3).unwrap_or(n);
            m[i..e].fill(HIDDEN);
            i = e;
            continue;
        }
        if b[i..].starts_with(b"%%") {
            let e = text[i + 2..].find("%%").map(|k| i + 2 + k + 2).unwrap_or(n);
            m[i..e].fill(HIDDEN);
            i = e;
            continue;
        }
        match b[i] {
            b'`' => {
                let run = b[i..].iter().take_while(|&&c| c == b'`').count();
                let line_end = text[i..].find('\n').map(|k| i + k).unwrap_or(n);
                let mut j = i + run;
                let mut close = None;
                while j < line_end {
                    if b[j] == b'`' {
                        let r = b[j..line_end].iter().take_while(|&&c| c == b'`').count();
                        if r == run {
                            close = Some(j);
                            break;
                        }
                        j += r;
                    } else {
                        j += 1;
                    }
                }
                match close {
                    Some(c) => {
                        m[i..c + run].fill(HIDDEN);
                        i = c + run;
                    }
                    None => i += run,
                }
            }
            b'\\' if i + 1 < n && b[i + 1].is_ascii_punctuation() => {
                m[i] = ESCAPED;
                m[i + 1] = ESCAPED;
                i += 2;
            }
            _ => i += 1,
        }
    }
    m
}

struct Scan {
    lines: Vec<Ln>,
    kinds: Vec<Kind>,
    mask: Vec<u8>,
}

fn scan(text: &str) -> Scan {
    let lines = split_lines(text);
    let kinds = classify(text, &lines);
    let mask = build_mask(text, &lines, &kinds);
    Scan { lines, kinds, mask }
}

// --------------------------------------------------------------- outline

/// One ATX heading. Offsets in code points; `line` is 1-based.
#[derive(Debug, Clone, PartialEq)]
pub struct Heading {
    pub level: u8,
    pub text: String,
    pub line: usize,
    /// start of the heading line
    pub from: usize,
    /// start of the next heading of the same or a higher level, or the end
    pub to: usize,
    pub size: usize,
}

/// `(level, raw body)` of an ATX heading line (up to 3 spaces indent).
fn atx_heading(l: &str) -> Option<(u8, &str)> {
    let t = l.trim_start_matches(' ');
    if l.len() - t.len() > 3 || !t.starts_with('#') {
        return None;
    }
    let level = t.chars().take_while(|&c| c == '#').count();
    if level > 6 {
        return None;
    }
    let body = &t[level..];
    if !body.is_empty() && !body.starts_with(' ') && !body.starts_with('\t') {
        return None; // "#hashtag"
    }
    let mut body = body.trim();
    let trimmed = body.trim_end_matches('#');
    if trimmed.len() != body.len() && (trimmed.is_empty() || trimmed.ends_with(' ')) {
        body = trimmed.trim_end();
    }
    Some((level as u8, body))
}

/// Inline markdown stripped for display (copied from the app's outline.rs):
/// emphasis/strike/code markers, `[[target|alias]]` -> alias (or target),
/// `[text](url)` -> text.
pub fn strip_inline(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("[[") {
            if let Some(j) = r.find("]]") {
                let inner = &r[..j];
                let shown = inner.rsplit_once('|').map(|(_, a)| a).unwrap_or(inner);
                out.push_str(shown.split('#').next().unwrap_or(shown));
                rest = &r[j + 2..];
                continue;
            }
        }
        if let Some(r) = rest.strip_prefix('[') {
            if let Some(j) = r.find("](") {
                if let Some(k) = r[j + 2..].find(')') {
                    out.push_str(&strip_inline(&r[..j]));
                    rest = &r[j + 2 + k + 1..];
                    continue;
                }
            }
        }
        let c = rest.chars().next().unwrap();
        if matches!(c, '*' | '_' | '`' | '~') {
            rest = &rest[c.len_utf8()..];
            continue;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Frontmatter summary for the outline.
#[derive(Debug, Clone, PartialEq)]
pub struct FrontmatterInfo {
    pub keys: Vec<String>,
    /// code-point range of the whole block, delimiters included
    pub from: usize,
    pub to: usize,
    /// `None` when the block parses; else why props edits are refused
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Outline {
    pub content_hash: String,
    /// length in code points
    pub length: usize,
    pub headings: Vec<Heading>,
    pub frontmatter: Option<FrontmatterInfo>,
}

impl Outline {
    /// The `note_outline` result minus `origins` (the caller adds the
    /// provenance summary).
    pub fn to_json(&self, path: &str) -> Value {
        let headings: Vec<Value> = self
            .headings
            .iter()
            .map(|h| {
                json!({"level": h.level, "text": h.text, "line": h.line,
                       "from": h.from, "to": h.to, "size": h.size})
            })
            .collect();
        let mut o = Map::new();
        o.insert("path".into(), json!(path));
        o.insert("content_hash".into(), json!(self.content_hash));
        o.insert("length".into(), json!(self.length));
        o.insert("headings".into(), Value::Array(headings));
        let keys = self.frontmatter.as_ref().map(|f| f.keys.clone()).unwrap_or_default();
        o.insert("frontmatter_keys".into(), json!(keys));
        if let Some(e) = self.frontmatter.as_ref().and_then(|f| f.error.as_ref()) {
            o.insert("frontmatter_error".into(), json!(e));
        }
        Value::Object(o)
    }
}

pub fn outline(text: &str) -> Outline {
    let sc = scan(text);
    let idx = LineIndex::new(text);
    let cp = |b: usize| idx.byte_to_cp(b).unwrap_or(0);
    let mut heads: Vec<Heading> = Vec::new();
    for (i, l) in sc.lines.iter().enumerate() {
        if sc.kinds[i] != Kind::Text || l.start == l.end || sc.mask[l.start] == HIDDEN {
            continue;
        }
        let line = &text[l.start..l.end];
        if let Some((level, body)) = atx_heading(line) {
            heads.push(Heading {
                level,
                text: strip_inline(body),
                line: i + 1,
                from: cp(l.start),
                to: 0,
                size: 0,
            });
        }
    }
    let len = idx.len_cp();
    for k in 0..heads.len() {
        let lv = heads[k].level;
        let to = heads[k + 1..].iter().find(|h| h.level <= lv).map(|h| h.from).unwrap_or(len);
        heads[k].to = to;
        heads[k].size = to - heads[k].from;
    }
    let frontmatter = fm_close(text, &sc.lines).map(|c| {
        let (keys, error) = match Frontmatter::parse(text) {
            Ok(Some(f)) => (f.keys(), None),
            Ok(None) => (Vec::new(), None),
            Err(e) => (Vec::new(), Some(e.to_string())),
        };
        FrontmatterInfo { keys, from: 0, to: cp(sc.lines[c].next), error }
    });
    Outline { content_hash: content_hash(text), length: len, headings: heads, frontmatter }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SectionError {
    NotFound,
    /// the heading text occurs this many times
    Ambiguous(usize),
}

/// Code-point range of the section under the heading whose (stripped)
/// text equals `heading` (exact, then case-insensitive). Used by
/// `note_read(heading)`.
pub fn section(text: &str, heading: &str) -> Result<(usize, usize), SectionError> {
    let o = outline(text);
    let want = heading.trim().trim_start_matches('#').trim();
    let exact: Vec<&Heading> = o.headings.iter().filter(|h| h.text == want).collect();
    let hits = if exact.is_empty() {
        let w = want.to_lowercase();
        o.headings.iter().filter(|h| h.text.to_lowercase() == w).collect()
    } else {
        exact
    };
    match hits.len() {
        0 => Err(SectionError::NotFound),
        1 => Ok((hits[0].from, hits[0].to)),
        n => Err(SectionError::Ambiguous(n)),
    }
}

// ----------------------------------------------------------- frontmatter

#[derive(Debug, Clone, PartialEq)]
pub enum FmError {
    /// a line at the top level that is not `key: value`, a comment or blank
    NotMapping { line: usize },
    DuplicateKey(String),
}

impl fmt::Display for FmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FmError::NotMapping { line } => {
                write!(f, "frontmatter line {line} is not a top-level `key: value` entry")
            }
            FmError::DuplicateKey(k) => write!(f, "frontmatter key {k:?} appears twice"),
        }
    }
}

impl std::error::Error for FmError {}

/// One top-level frontmatter entry.
#[derive(Debug, Clone, PartialEq)]
pub struct FmEntry {
    pub key: String,
    /// byte range in the note: key line through its last continuation
    /// line, newline included
    pub start: usize,
    pub end: usize,
    /// byte length of the key as written, colon included (`"a b":`)
    key_len: usize,
    /// `None` = a shape this module does not interpret (kept as is)
    pub value: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Frontmatter {
    pub entries: Vec<FmEntry>,
    /// byte where the closing `---` line starts
    pub close_start: usize,
    /// byte after the closing line
    pub end: usize,
    /// `"\r\n"` when the opening line ends that way
    pub newline: &'static str,
}

impl Frontmatter {
    /// `Ok(None)` when the note has no frontmatter block.
    pub fn parse(text: &str) -> Result<Option<Frontmatter>, FmError> {
        let lines = split_lines(text);
        let Some(close) = fm_close(text, &lines) else { return Ok(None) };
        let newline = if text[lines[0].end..lines[0].next].starts_with('\r') { "\r\n" } else { "\n" };
        let mut entries: Vec<FmEntry> = Vec::new();
        // per entry: inline value text and continuation line texts
        let mut parts: Vec<(String, Vec<String>)> = Vec::new();
        for (i, l) in lines.iter().enumerate().take(close).skip(1) {
            let s = &text[l.start..l.end];
            let blank = s.trim().is_empty();
            let indented = s.starts_with(' ') || s.starts_with('\t');
            let dash = s == "-" || s.starts_with("- ");
            if blank || s.starts_with('#') {
                continue; // trivia; attached below only if a continuation follows
            }
            let open_value = parts
                .last()
                .map(|(inl, _)| inl.trim().is_empty() || inl.trim_start().starts_with('#'))
                .unwrap_or(false);
            if indented || (dash && open_value) {
                let Some(e) = entries.last_mut() else {
                    return Err(FmError::NotMapping { line: i + 1 });
                };
                e.end = l.next;
                parts.last_mut().unwrap().1.push(s.to_string());
                continue;
            }
            let (key, after) = parse_key(s).ok_or(FmError::NotMapping { line: i + 1 })?;
            if entries.iter().any(|e| e.key == key) {
                return Err(FmError::DuplicateKey(key));
            }
            entries.push(FmEntry { key, start: l.start, end: l.next, key_len: after, value: None });
            parts.push((s[after..].to_string(), Vec::new()));
        }
        for (e, (inl, cont)) in entries.iter_mut().zip(&parts) {
            e.value = entry_value(inl, cont);
        }
        Ok(Some(Frontmatter {
            entries,
            close_start: lines[close].start,
            end: lines[close].next,
            newline,
        }))
    }

    pub fn keys(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.key.clone()).collect()
    }

    pub fn get(&self, key: &str) -> Option<&FmEntry> {
        self.entries.iter().find(|e| e.key == key)
    }
}

/// `(key, byte index after the colon)` of a top-level `key:` line.
fn parse_key(s: &str) -> Option<(String, usize)> {
    let b = s.as_bytes();
    let (key, colon) = match b.first()? {
        b'"' => {
            let close = dq_end(s)?;
            let k: String = serde_json::from_str(&s[..=close]).ok()?;
            (k, close + 1)
        }
        b'\'' => {
            let close = sq_end(s)?;
            (s[1..close].replace("''", "'"), close + 1)
        }
        c if b"[]{}!&*?|>%@`,-#".contains(c) => return None,
        _ => {
            let mut at = None;
            for (i, _) in s.match_indices(':') {
                if matches!(b.get(i + 1), None | Some(b' ' | b'\t')) {
                    at = Some(i);
                    break;
                }
            }
            let i = at?;
            let k = s[..i].trim_end();
            if k.is_empty() || k.contains(" #") {
                return None;
            }
            (k.to_string(), i)
        }
    };
    if b.get(colon) != Some(&b':') || !matches!(b.get(colon + 1), None | Some(b' ' | b'\t')) {
        return None;
    }
    Some((key, colon + 1))
}

/// Byte index of the closing quote of a double-quoted scalar at `s[0]`.
fn dq_end(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'"' => return Some(i),
            _ => i += 1,
        }
    }
    None
}

fn sq_end(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 1;
    while i < b.len() {
        if b[i] == b'\'' {
            if b.get(i + 1) == Some(&b'\'') {
                i += 2;
                continue;
            }
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Nothing, or a comment, after a quoted scalar.
fn rest_ok(r: &str) -> bool {
    r.trim().is_empty() || (r.starts_with([' ', '\t']) && r.trim_start().starts_with('#'))
}

fn entry_value(inline: &str, cont: &[String]) -> Option<Value> {
    if cont.is_empty() {
        return parse_inline(inline);
    }
    let inl = inline.trim();
    if !(inl.is_empty() || inl.starts_with('#')) {
        return None; // block scalar or multi-line plain: opaque
    }
    let ind = indent_cols(&cont[0]);
    let mut items = Vec::new();
    for c in cont {
        if indent_cols(c) != ind || c.contains('\t') {
            return None;
        }
        let t = c.trim_start();
        let item = if t == "-" {
            ""
        } else {
            t.strip_prefix("- ")?
        };
        if item.trim_start().starts_with("- ") {
            return None;
        }
        items.push(parse_inline(item)?);
    }
    Some(Value::Array(items))
}

/// A value written after `key:` (or after a list dash).
fn parse_inline(s: &str) -> Option<Value> {
    let s = s.trim();
    let Some(&first) = s.as_bytes().first() else { return Some(Value::Null) };
    match first {
        b'"' => {
            let close = dq_end(s)?;
            if !rest_ok(&s[close + 1..]) {
                return None;
            }
            serde_json::from_str::<String>(&s[..=close]).ok().map(Value::String)
        }
        b'\'' => {
            let close = sq_end(s)?;
            if !rest_ok(&s[close + 1..]) {
                return None;
            }
            Some(Value::String(s[1..close].replace("''", "'")))
        }
        b'[' | b'{' => {
            let body = strip_flow_comment(s);
            serde_json::from_str::<Value>(body).ok().or_else(|| simple_flow_seq(body))
        }
        b'#' => Some(Value::Null),
        b'|' | b'>' | b'&' | b'*' | b'!' | b'%' | b'@' | b'`' | b'?' | b',' | b']' | b'}' => None,
        b'-' if s == "-" || s.starts_with("- ") => None,
        _ => {
            let v = match s.find(" #").or_else(|| s.find("\t#")) {
                Some(i) => s[..i].trim_end(),
                None => s,
            };
            if v.contains(": ") || v.contains(":\t") || v.ends_with(':') {
                return None;
            }
            plain_scalar(v)
        }
    }
}

/// A flow value with a trailing ` # comment` removed (quote-aware).
fn strip_flow_comment(s: &str) -> &str {
    let b = s.as_bytes();
    let mut q: Option<u8> = None;
    let mut i = 0;
    while i < b.len() {
        match (q, b[i]) {
            (Some(b'"'), b'\\') => i += 1,
            (Some(c), x) if x == c => q = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => q = Some(b[i]),
            (None, b'#') if i > 0 && matches!(b[i - 1], b' ' | b'\t') => return s[..i].trim_end(),
            _ => {}
        }
        i += 1;
    }
    s
}

/// A YAML flow sequence of scalars (`[a, "b c", 3]`) that is not JSON.
fn simple_flow_seq(body: &str) -> Option<Value> {
    let inner = body.strip_prefix('[')?.strip_suffix(']')?;
    let mut items: Vec<&str> = Vec::new();
    let b = inner.as_bytes();
    let (mut q, mut start, mut i) = (None::<u8>, 0, 0);
    while i < b.len() {
        match (q, b[i]) {
            (Some(b'"'), b'\\') => i += 1,
            (Some(c), x) if x == c => q = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') if inner[start..i].trim().is_empty() => q = Some(b[i]),
            (None, b'[' | b']' | b'{' | b'}') => return None,
            (None, b',') => {
                items.push(&inner[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if q.is_some() {
        return None;
    }
    items.push(&inner[start..]);
    if items.last().map(|t| t.trim().is_empty()) == Some(true) {
        items.pop(); // `[]` or a trailing comma
    }
    let mut out = Vec::new();
    for it in items {
        let t = it.trim();
        if t.is_empty() || t.starts_with('#') {
            return None;
        }
        out.push(parse_inline(t)?);
    }
    Some(Value::Array(out))
}

fn is_int(s: &str) -> bool {
    let d = s.strip_prefix(['-', '+']).unwrap_or(s);
    !d.is_empty() && d.bytes().all(|c| c.is_ascii_digit())
}

fn is_float(s: &str) -> bool {
    let d = s.strip_prefix(['-', '+']).unwrap_or(s);
    let (mant, exp) = match d.find(['e', 'E']) {
        Some(i) => (&d[..i], Some(&d[i + 1..])),
        None => (d, None),
    };
    let mant_ok = match mant.split_once('.') {
        Some((a, b)) => {
            (!a.is_empty() || !b.is_empty())
                && a.bytes().all(|c| c.is_ascii_digit())
                && b.bytes().all(|c| c.is_ascii_digit())
        }
        None => !mant.is_empty() && mant.bytes().all(|c| c.is_ascii_digit()),
    };
    mant_ok && exp.map(is_int).unwrap_or(true)
}

/// YAML 1.2 core-schema reading of a plain scalar. `None` for forms this
/// module does not interpret (hex/octal, .inf/.nan, huge integers).
fn plain_scalar(v: &str) -> Option<Value> {
    match v {
        "" | "~" | "null" | "Null" | "NULL" => return Some(Value::Null),
        "true" | "True" | "TRUE" => return Some(Value::Bool(true)),
        "false" | "False" | "FALSE" => return Some(Value::Bool(false)),
        _ => {}
    }
    let unsigned = v.strip_prefix(['-', '+']).unwrap_or(v);
    let low = unsigned.to_ascii_lowercase();
    if low.starts_with("0x") || low.starts_with("0o") || low == ".inf" || low == ".nan" {
        return None;
    }
    if is_int(v) {
        return v.trim_start_matches('+').parse::<i64>().ok().map(|n| Value::Number(n.into()));
    }
    if is_float(v) {
        let f: f64 = v.parse().ok()?;
        return Number::from_f64(f).map(Value::Number);
    }
    Some(Value::String(v.to_string()))
}

/// Can `s` be written as a plain YAML scalar and read back as this string?
fn plain_safe(s: &str) -> bool {
    let Some(first) = s.chars().next() else { return false };
    if s != s.trim()
        || "-?:,[]{}#&*!|>'\"%@`~".contains(first)
        || s.contains(": ")
        || s.contains(" #")
        || s.contains(['\t', '\n', '\r'])
        || s.ends_with(':')
        || s.chars().any(char::is_control)
    {
        return false;
    }
    plain_scalar(s) == Some(Value::String(s.to_string()))
}

fn emit_str(s: &str) -> String {
    if plain_safe(s) {
        s.to_string()
    } else {
        serde_json::to_string(s).unwrap_or_default()
    }
}

fn emit_key(k: &str) -> String {
    if plain_safe(k) && !k.contains(':') && !k.contains('#') {
        k.to_string()
    } else {
        serde_json::to_string(k).unwrap_or_default()
    }
}

fn emit_inline(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(_) | Value::Number(_) => v.to_string(),
        Value::String(s) => emit_str(s),
        Value::Array(a) if a.is_empty() => "[]".into(),
        _ => v.to_string(),
    }
}

fn is_scalar(v: &Value) -> bool {
    !matches!(v, Value::Array(_) | Value::Object(_))
}

/// An entry's text, newline included. `key_raw` ends with the colon.
fn emit_entry(key_raw: &str, v: &Value, nl: &str) -> String {
    match v {
        Value::Array(a) if !a.is_empty() && a.iter().all(is_scalar) => {
            let mut s = format!("{key_raw}{nl}");
            for x in a {
                let item = if x.is_null() { "null".to_string() } else { emit_inline(x) };
                s.push_str(&format!("  - {item}{nl}"));
            }
            s
        }
        _ => {
            let inl = emit_inline(v);
            if inl.is_empty() {
                format!("{key_raw}{nl}")
            } else {
                format!("{key_raw} {inl}{nl}")
            }
        }
    }
}

/// One requested property change.
#[derive(Debug, Clone, PartialEq)]
pub enum PropOp {
    Set(Value),
    Remove,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PropChange {
    pub key: String,
    pub op: PropOp,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PropsError {
    /// the `changes` argument is malformed
    BadChange { index: usize, detail: String },
    BadKey(String),
    /// the existing frontmatter is outside the supported subset
    Unsupported(FmError),
    KeyMissing(String),
    /// the edited frontmatter would not read back as intended
    WouldBreak { key: String, detail: String },
}

impl fmt::Display for PropsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PropsError::BadChange { index, detail } => write!(f, "change {index}: {detail}"),
            PropsError::BadKey(k) => write!(f, "invalid property name {k:?}"),
            PropsError::Unsupported(e) => write!(f, "frontmatter cannot be edited safely: {e}"),
            PropsError::KeyMissing(k) => write!(f, "property {k:?} does not exist"),
            PropsError::WouldBreak { key, detail } => {
                write!(f, "changing {key:?} would break the frontmatter: {detail}")
            }
        }
    }
}

impl std::error::Error for PropsError {}

impl PropChange {
    /// Parse the `changes` argument of `note_propose_props`.
    pub fn parse_all(v: &Value) -> Result<Vec<PropChange>, PropsError> {
        let bad = |index, d: &str| PropsError::BadChange { index, detail: d.to_string() };
        let arr = v.as_array().ok_or_else(|| bad(0, "changes must be an array"))?;
        if arr.is_empty() {
            return Err(bad(0, "changes is empty"));
        }
        let mut out = Vec::new();
        for (i, c) in arr.iter().enumerate() {
            let o = c.as_object().ok_or_else(|| bad(i, "not an object"))?;
            if let Some(k) = o.keys().find(|k| !matches!(k.as_str(), "key" | "op" | "value_json")) {
                return Err(bad(i, &format!("unknown field {k:?}")));
            }
            let key = o.get("key").and_then(Value::as_str).ok_or_else(|| bad(i, "key missing"))?;
            let vj = o.get("value_json").and_then(Value::as_str);
            let op = match o.get("op").and_then(Value::as_str) {
                Some("set") => {
                    let raw = vj.ok_or_else(|| bad(i, "set needs value_json"))?;
                    let val = serde_json::from_str(raw)
                        .map_err(|e| bad(i, &format!("value_json is not JSON: {e}")))?;
                    PropOp::Set(val)
                }
                Some("remove") => {
                    if vj.is_some() {
                        return Err(bad(i, "remove takes no value_json"));
                    }
                    PropOp::Remove
                }
                _ => return Err(bad(i, "op must be set or remove")),
            };
            out.push(PropChange { key: key.to_string(), op });
        }
        Ok(out)
    }
}

fn valid_key(k: &str) -> bool {
    !k.is_empty() && k == k.trim() && !k.chars().any(char::is_control) && k.len() <= 256
}

/// Apply property changes to a note's text. Untouched entries, comments
/// and the body keep their bytes; the result is parsed again and refused
/// unless it reads back exactly as intended.
pub fn apply_props(text: &str, changes: &[PropChange]) -> Result<String, PropsError> {
    for c in changes {
        if !valid_key(&c.key) {
            return Err(PropsError::BadKey(c.key.clone()));
        }
    }
    let original = Frontmatter::parse(text).map_err(PropsError::Unsupported)?;
    let body = match &original {
        Some(f) => &text[f.end..],
        None => text,
    };
    let mut cur = match &original {
        Some(_) => text.to_string(),
        None => {
            let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
            format!("---{nl}---{nl}{text}")
        }
    };
    // what each key must read back as afterwards (None = removed)
    let mut expect: Vec<(String, Option<Value>)> = Vec::new();
    for c in changes {
        let fm = Frontmatter::parse(&cur).map_err(PropsError::Unsupported)?.expect("frontmatter present");
        let nl = fm.newline;
        match (&c.op, fm.get(&c.key)) {
            (PropOp::Set(v), Some(e)) => {
                let key_raw = cur[e.start..e.start + e.key_len].to_string();
                let new = emit_entry(&key_raw, v, nl);
                cur.replace_range(e.start..e.end, &new);
            }
            (PropOp::Set(v), None) => {
                let new = emit_entry(&format!("{}:", emit_key(&c.key)), v, nl);
                cur.insert_str(fm.close_start, &new);
            }
            (PropOp::Remove, Some(e)) => cur.replace_range(e.start..e.end, ""),
            (PropOp::Remove, None) => return Err(PropsError::KeyMissing(c.key.clone())),
        }
        let v = match &c.op {
            PropOp::Set(v) => Some(v.clone()),
            PropOp::Remove => None,
        };
        expect.retain(|(k, _)| *k != c.key);
        expect.push((c.key.clone(), v));
    }
    // re-parse check
    let after = Frontmatter::parse(&cur)
        .map_err(|e| PropsError::WouldBreak { key: changes[0].key.clone(), detail: e.to_string() })?
        .ok_or_else(|| PropsError::WouldBreak { key: changes[0].key.clone(), detail: "frontmatter lost".into() })?;
    let first_key = || changes[0].key.clone();
    if &cur[after.end..] != body {
        return Err(PropsError::WouldBreak { key: first_key(), detail: "the note body would change".into() });
    }
    for (k, v) in &expect {
        match (v, after.get(k)) {
            (None, Some(_)) => {
                return Err(PropsError::WouldBreak { key: k.clone(), detail: "still present".into() })
            }
            (Some(want), Some(e)) if e.value.as_ref() == Some(want) => {}
            (Some(want), got) => {
                return Err(PropsError::WouldBreak {
                    key: k.clone(),
                    detail: format!(
                        "reads back as {} instead of {want}",
                        got.and_then(|e| e.value.clone()).map(|v| v.to_string()).unwrap_or("nothing".into())
                    ),
                })
            }
            (None, None) => {}
        }
    }
    if let Some(orig) = &original {
        let touched: HashSet<&str> = changes.iter().map(|c| c.key.as_str()).collect();
        for e in orig.entries.iter().filter(|e| !touched.contains(e.key.as_str())) {
            let same = after
                .get(&e.key)
                .map(|a| cur[a.start..a.end] == text[e.start..e.end])
                .unwrap_or(false);
            if !same {
                return Err(PropsError::WouldBreak {
                    key: e.key.clone(),
                    detail: "an untouched property would change".into(),
                });
            }
        }
    }
    Ok(cur)
}

// ------------------------------------------------------------------ links

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    Wiki,
    Markdown,
}

/// A link as written in a note.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub kind: LinkKind,
    pub embed: bool,
    /// the link path (percent-decoded for markdown links); empty for a
    /// link into the same note (`[[#Heading]]`)
    pub target: String,
    /// after `#`, without it
    pub subpath: Option<String>,
    /// wiki alias or markdown link text
    pub display: Option<String>,
    /// 1-based line
    pub line: usize,
    /// code points: whole link (with `!`) and the path part as written
    pub from: usize,
    pub to: usize,
    pub path_from: usize,
    pub path_to: usize,
    /// byte range of the path part as written
    pub path_bytes: (usize, usize),
    /// markdown destination written as `<...>`
    pub angle: bool,
    pub in_frontmatter: bool,
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut o = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                o.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        o.push(b[i]);
        i += 1;
    }
    String::from_utf8(o).unwrap_or_else(|_| s.to_string())
}

/// JS `encodeURI` (what Obsidian writes into markdown links).
fn encode_uri(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'();/?:@&=+$,#".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

fn is_external(p: &str) -> bool {
    if p.starts_with("mailto:") || p.starts_with("//") {
        return true;
    }
    match p.find(':') {
        Some(i) => {
            let scheme = &p[..i];
            scheme.len() >= 2
                && scheme.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.'))
        }
        None => false,
    }
}

/// Every wiki and markdown link of a note, in text order, skipping code,
/// comments and escaped brackets.
pub fn extract_links(text: &str) -> Vec<Link> {
    let sc = scan(text);
    let idx = LineIndex::new(text);
    let cp = |b: usize| idx.byte_to_cp(b).unwrap_or(0);
    let fm_end = sc
        .kinds
        .iter()
        .zip(&sc.lines)
        .filter(|(k, _)| **k == Kind::Front)
        .map(|(_, l)| l.next)
        .next_back()
        .unwrap_or(0);
    let b = text.as_bytes();
    let m = &sc.mask;
    let n = b.len();
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        if m[i] != PROSE || b[i] != b'[' {
            i += 1;
            continue;
        }
        let embed = i > 0 && b[i - 1] == b'!' && m[i - 1] == PROSE;
        let start = if embed { i - 1 } else { i };
        let line_end = text[i..].find('\n').map(|k| i + k).unwrap_or(n);
        if b.get(i + 1) == Some(&b'[') && m.get(i + 1) == Some(&PROSE) {
            // [[wiki]]
            let s = i + 2;
            let Some(k) = text[s..line_end].find("]]") else { i += 2; continue };
            let e = s + k;
            let inner = &text[s..e];
            if inner.contains("[[") || m[s..e].contains(&HIDDEN) || m[e] != PROSE || m[e + 1] != PROSE {
                i += 2;
                continue;
            }
            let pe = inner.find(['|', '#']).unwrap_or(inner.len());
            let mut path_end = pe;
            if pe < inner.len() && inner.as_bytes()[pe] == b'|' && inner[..pe].ends_with('\\') {
                path_end = pe - 1; // `\|` inside a table cell
            }
            let path = inner[..path_end].trim();
            let lead = inner[..path_end].len() - inner[..path_end].trim_start().len();
            let (ps, pend) = (s + lead, s + lead + path.len());
            let rest = &inner[pe..];
            let (sub, alias) = match rest.split_once('|') {
                Some((a, al)) => (a, Some(al.to_string())),
                None => (rest, None),
            };
            let subpath = sub.strip_prefix('#').map(|x| x.trim_end_matches('\\').to_string());
            out.push(Link {
                kind: LinkKind::Wiki,
                embed,
                target: path.to_string(),
                subpath,
                display: alias,
                line: idx.cp_to_line(cp(start)).unwrap_or(0) + 1,
                from: cp(start),
                to: cp(e + 2),
                path_from: cp(ps),
                path_to: cp(pend),
                path_bytes: (ps, pend),
                angle: false,
                in_frontmatter: start < fm_end,
            });
            i = e + 2;
            continue;
        }
        // [text](dest)
        let mut depth = 0usize;
        let mut j = i;
        let mut close = None;
        while j < line_end {
            if m[j] == PROSE {
                match b[j] {
                    b'[' => depth += 1,
                    b']' => {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(j);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            j += 1;
        }
        let Some(c) = close.filter(|&c| b.get(c + 1) == Some(&b'(') && m[c + 1] == PROSE) else {
            i += 1;
            continue;
        };
        let s = c + 2;
        let (ps, pe, angle) = if b.get(s) == Some(&b'<') {
            match text[s + 1..line_end].find('>') {
                Some(k) => (s + 1, s + 1 + k, true),
                None => {
                    i += 1;
                    continue;
                }
            }
        } else {
            let mut k = s;
            let mut d = 0usize;
            while k < line_end && !b[k].is_ascii_whitespace() {
                if b[k] == b'(' {
                    d += 1;
                }
                if b[k] == b')' {
                    if d == 0 {
                        break;
                    }
                    d -= 1;
                }
                k += 1;
            }
            (s, k, false)
        };
        // the closing paren, after an optional title
        let after = if angle { pe + 1 } else { pe };
        let Some(rp) = text[after..line_end].find(')').map(|k| after + k) else {
            i += 1;
            continue;
        };
        let between = text[after..rp].trim();
        let title_ok = between.is_empty()
            || (between.len() >= 2
                && ((between.starts_with('"') && between.ends_with('"'))
                    || (between.starts_with('\'') && between.ends_with('\''))));
        if !title_ok || m[s..=rp].contains(&HIDDEN) {
            i += 1;
            continue;
        }
        let raw = &text[ps..pe];
        let he = raw.find('#').unwrap_or(raw.len());
        let path_raw = &raw[..he];
        if !is_external(raw) && !(path_raw.is_empty() && he == raw.len()) {
            out.push(Link {
                kind: LinkKind::Markdown,
                embed,
                target: if angle { path_raw.to_string() } else { pct_decode(path_raw) },
                subpath: (he < raw.len()).then(|| pct_decode(&raw[he + 1..])),
                display: Some(text[i + 1..c].to_string()),
                line: idx.cp_to_line(cp(start)).unwrap_or(0) + 1,
                from: cp(start),
                to: cp(rp + 1),
                path_from: cp(ps),
                path_to: cp(ps + he),
                path_bytes: (ps, ps + he),
                angle,
                in_frontmatter: start < fm_end,
            });
        }
        i = rp + 1;
    }
    out
}

// ------------------------------------------------------------- resolution

fn leaf(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

fn parent(p: &str) -> &str {
    p.rfind('/').map(|i| &p[..i]).unwrap_or("")
}

/// `rel` against folder `dir`; `None` if it climbs out of the vault.
fn join(dir: &str, rel: &str) -> Option<String> {
    let mut v: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    for s in rel.split('/') {
        match s {
            "" | "." => {}
            ".." => {
                v.pop()?;
            }
            s => v.push(s),
        }
    }
    Some(v.join("/"))
}

/// Path from folder `dir` to vault path `t`.
fn relpath(dir: &str, t: &str) -> String {
    let d: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    let tp: Vec<&str> = t.split('/').collect();
    let mut k = 0;
    while k < d.len() && k + 1 < tp.len() && d[k] == tp[k] {
        k += 1;
    }
    let mut out: Vec<&str> = vec![".."; d.len() - k];
    out.extend_from_slice(&tp[k..]);
    out.join("/")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    Unresolved,
    One(String),
    /// candidates, the app's tie-break order first
    Ambiguous(Vec<String>),
}

/// The vault's files with the lookups link resolution needs
/// (case-insensitive, as Obsidian resolves links).
#[derive(Debug, Clone, Default)]
pub struct LinkIndex {
    by_path: HashMap<String, Vec<String>>,
    by_name: HashMap<String, Vec<String>>,
}

impl LinkIndex {
    pub fn new<I, S>(files: I) -> LinkIndex
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut ix = LinkIndex::default();
        for f in files {
            let p = f.as_ref().to_string();
            ix.by_path.entry(p.to_lowercase()).or_default().push(p.clone());
            ix.by_name.entry(leaf(&p).to_lowercase()).or_default().push(p);
        }
        ix
    }

    fn exact(&self, p: &str) -> Resolution {
        let mut hits: Vec<String> = Vec::new();
        for v in [p.to_string(), format!("{p}.md")] {
            if let Some(h) = self.by_path.get(&v.to_lowercase()) {
                hits.extend(h.iter().cloned());
                break;
            }
        }
        match hits.len() {
            0 => Resolution::Unresolved,
            1 => Resolution::One(hits.remove(0)),
            _ => {
                hits.sort();
                Resolution::Ambiguous(hits)
            }
        }
    }

    /// Resolve link path `lp` written in a note in folder `dir`.
    /// `markdown`: markdown links try the note's folder first and treat a
    /// leading `/` as the vault root.
    pub fn resolve(&self, lp: &str, dir: &str, markdown: bool) -> Resolution {
        let lp = lp.trim();
        if lp.is_empty() {
            return Resolution::Unresolved;
        }
        if markdown {
            if let Some(a) = lp.strip_prefix('/') {
                return self.exact(a);
            }
        }
        let rel = join(dir, lp);
        let order: Vec<Option<&str>> = if markdown {
            vec![rel.as_deref(), Some(lp)]
        } else {
            vec![Some(lp), rel.as_deref()]
        };
        for p in order.into_iter().flatten() {
            let r = self.exact(p);
            if r != Resolution::Unresolved {
                return r;
            }
        }
        let low = lp.trim_start_matches('/').to_lowercase();
        let mut cands: Vec<String> = Vec::new();
        for v in [low.clone(), format!("{low}.md")] {
            let suf = format!("/{v}");
            if let Some(ps) = self.by_name.get(leaf(&v)) {
                for p in ps {
                    let pl = p.to_lowercase();
                    if (pl == v || pl.ends_with(&suf)) && !cands.contains(p) {
                        cands.push(p.clone());
                    }
                }
            }
        }
        cands.sort_by_key(|p| (parent(p) != dir, p.len(), p.clone()));
        match cands.len() {
            0 => Resolution::Unresolved,
            1 => Resolution::One(cands.remove(0)),
            _ => Resolution::Ambiguous(cands),
        }
    }

    /// The path to write for a link to vault file `target` from a note in
    /// `dir`, in link format `fmt` (`shortest` | `relative` | `absolute`),
    /// checked to resolve back to exactly `target`. Wiki links drop `.md`.
    pub fn link_text(&self, target: &str, dir: &str, fmt: &str, wiki: bool) -> Option<String> {
        let shape = |p: String| -> String {
            if wiki {
                p.strip_suffix(".md").map(str::to_string).unwrap_or(p)
            } else {
                p
            }
        };
        let preferred = match fmt {
            "absolute" => target.to_string(),
            "relative" => relpath(dir, target),
            _ if self.by_name.get(&leaf(target).to_lowercase()).map_or(0, Vec::len) == 1 => {
                leaf(target).to_string()
            }
            _ => target.to_string(),
        };
        let mut tries = vec![shape(preferred), shape(target.to_string())];
        if !wiki {
            tries.push(format!("/{target}"));
        }
        tries
            .into_iter()
            .find(|t| self.resolve(t, dir, !wiki) == Resolution::One(target.to_string()))
    }
}

/// `note_links` outgoing part: every link with its resolution.
pub fn links_json(text: &str, note_path: &str, ix: &LinkIndex) -> Value {
    let dir = parent(note_path);
    let mut outgoing = Vec::new();
    let mut unresolved = Vec::new();
    for l in extract_links(text) {
        let mut o = Map::new();
        o.insert("target".into(), json!(l.target));
        if let Some(s) = &l.subpath {
            o.insert("subpath".into(), json!(s));
        }
        o.insert("kind".into(), json!(if l.kind == LinkKind::Wiki { "wiki" } else { "markdown" }));
        o.insert("embed".into(), json!(l.embed));
        o.insert("line".into(), json!(l.line));
        o.insert("from".into(), json!(l.from));
        o.insert("to".into(), json!(l.to));
        if l.target.is_empty() {
            o.insert("resolved_path".into(), json!(note_path));
            outgoing.push(Value::Object(o));
            continue;
        }
        match ix.resolve(&l.target, dir, l.kind == LinkKind::Markdown) {
            Resolution::One(p) => {
                o.insert("resolved_path".into(), json!(p));
            }
            Resolution::Ambiguous(c) => {
                o.insert("resolved_path".into(), json!(c[0]));
                o.insert("ambiguous".into(), json!(c));
            }
            Resolution::Unresolved => unresolved.push(Value::Object(o.clone())),
        }
        outgoing.push(Value::Object(o));
    }
    json!({"outgoing": outgoing, "unresolved": unresolved})
}

// -------------------------------------------------------------- move plan

#[derive(Debug, Clone, PartialEq)]
pub enum MoveError {
    SamePath,
    SourceMissing,
    TargetExists,
    /// a note may only be renamed to another `.md` path
    ExtensionChanged,
}

impl fmt::Display for MoveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            MoveError::SamePath => "the new path is the current path",
            MoveError::SourceMissing => "no such file",
            MoveError::TargetExists => "a file already exists at the new path",
            MoveError::ExtensionChanged => "a note must keep the .md extension",
        })
    }
}

impl std::error::Error for MoveError {}

#[derive(Debug, Clone, PartialEq)]
pub struct LinkChange {
    pub line: usize,
    pub from: usize,
    pub to: usize,
    pub old: String,
    pub new: String,
}

/// One note whose text the move rewrites.
#[derive(Debug, Clone, PartialEq)]
pub struct NoteRewrite {
    /// where the note is now (for the moved note: its old path)
    pub path: String,
    pub moved_note: bool,
    /// hash of the text the plan was computed on
    pub base_hash: String,
    pub new_text: String,
    pub changes: Vec<LinkChange>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NotRewritten {
    pub path: String,
    pub line: usize,
    /// the link as written
    pub text: String,
    /// `ambiguous` | `no_unambiguous_link`
    pub reason: &'static str,
    pub candidates: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CanvasRef {
    pub path: String,
    pub node_id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MovePlan {
    pub from: String,
    /// `None` for a move to the trash
    pub to: Option<String>,
    pub rewrites: Vec<NoteRewrite>,
    pub not_rewritten: Vec<NotRewritten>,
    /// trash only: links that will dangle
    pub broken: Vec<NotRewritten>,
    pub canvas_refs: Vec<CanvasRef>,
}

impl MovePlan {
    /// What the agent sees (no note text).
    pub fn to_json(&self) -> Value {
        let nr = |v: &[NotRewritten]| -> Value {
            v.iter()
                .map(|n| {
                    json!({"path": n.path, "line": n.line, "text": n.text,
                           "reason": n.reason, "candidates": n.candidates})
                })
                .collect()
        };
        json!({
            "from": self.from,
            "to": self.to,
            "rewrites": self.rewrites.iter().map(|r| json!({
                "path": r.path,
                "moved_note": r.moved_note,
                "links": r.changes.iter().map(|c| json!({
                    "line": c.line, "from": c.from, "to": c.to, "old": c.old, "new": c.new
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "not_rewritten": nr(&self.not_rewritten),
            "broken": nr(&self.broken),
            "canvas_refs": self.canvas_refs.iter()
                .map(|c| json!({"path": c.path, "node_id": c.node_id})).collect::<Vec<_>>(),
        })
    }
}

fn canvas_refs(files: &[String], read: &dyn Fn(&str) -> Option<String>, target: &str) -> Vec<CanvasRef> {
    let mut out = Vec::new();
    for f in files.iter().filter(|f| f.ends_with(".canvas")) {
        let Some(t) = read(f) else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&t) else { continue };
        for n in v.get("nodes").and_then(Value::as_array).into_iter().flatten() {
            if n.get("file").and_then(Value::as_str) == Some(target) {
                let id = n.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                out.push(CanvasRef { path: f.clone(), node_id: id });
            }
        }
    }
    out
}

/// Plan renaming/moving `from` to `to` (or to the trash when `to` is
/// `None`). `files` is every vault file before the move (vault paths),
/// `read` returns a note's or canvas's current text, `fmt` the vault's
/// new-link format. Nothing is written; the app applies `rewrites`
/// (checking each `base_hash`) together with the move.
pub fn plan_move(
    files: &[String],
    read: &dyn Fn(&str) -> Option<String>,
    from: &VaultPath,
    to: Option<&VaultPath>,
    fmt: &str,
) -> Result<MovePlan, MoveError> {
    let old = from.as_string();
    if !files.contains(&old) {
        return Err(MoveError::SourceMissing);
    }
    let new = to.map(VaultPath::as_string);
    if let Some(n) = &new {
        if *n == old {
            return Err(MoveError::SamePath);
        }
        if files.iter().any(|f| f.to_lowercase() == n.to_lowercase() && *f != old) {
            return Err(MoveError::TargetExists);
        }
        if old.ends_with(".md") != n.ends_with(".md") {
            return Err(MoveError::ExtensionChanged);
        }
    }
    let before = LinkIndex::new(files);
    let after_files: Vec<String> = files
        .iter()
        .filter(|f| **f != old)
        .cloned()
        .chain(new.clone())
        .collect();
    let after = LinkIndex::new(&after_files);
    let mut plan = MovePlan {
        from: old.clone(),
        to: new.clone(),
        rewrites: Vec::new(),
        not_rewritten: Vec::new(),
        broken: Vec::new(),
        canvas_refs: canvas_refs(files, read, &old),
    };
    for note in files.iter().filter(|f| f.ends_with(".md")) {
        let Some(text) = read(note) else { continue };
        let is_moved = *note == old;
        if is_moved && new.is_none() {
            continue; // trashed note: its own links do not matter
        }
        let dir_b = parent(note);
        let dir_a = if is_moved { parent(new.as_deref().unwrap()) } else { dir_b };
        let mut edits: Vec<(usize, usize, String, LinkChange)> = Vec::new();
        for l in extract_links(&text) {
            if l.target.is_empty() {
                continue;
            }
            let md = l.kind == LinkKind::Markdown;
            let written = text[l.path_bytes.0..l.path_bytes.1].to_string();
            let whole = || slice_cp_owned(&text, l.from, l.to);
            let intended = match before.resolve(&l.target, dir_b, md) {
                Resolution::Unresolved => continue,
                Resolution::Ambiguous(c) => {
                    if c.contains(&old) || is_moved {
                        plan.not_rewritten.push(NotRewritten {
                            path: note.clone(),
                            line: l.line,
                            text: whole(),
                            reason: "ambiguous",
                            candidates: c,
                        });
                    }
                    continue;
                }
                Resolution::One(x) => x,
            };
            let Some(n) = &new else {
                if intended == old {
                    plan.broken.push(NotRewritten {
                        path: note.clone(),
                        line: l.line,
                        text: whole(),
                        reason: "target_trashed",
                        candidates: Vec::new(),
                    });
                }
                continue;
            };
            let intended = if intended == old { n.clone() } else { intended };
            if after.resolve(&l.target, dir_a, md) == Resolution::One(intended.clone()) {
                continue;
            }
            let Some(nl) = after.link_text(&intended, dir_a, fmt, !md) else {
                plan.not_rewritten.push(NotRewritten {
                    path: note.clone(),
                    line: l.line,
                    text: whole(),
                    reason: "no_unambiguous_link",
                    candidates: vec![intended],
                });
                continue;
            };
            let nl = if md && !l.angle { encode_uri(&nl) } else { nl };
            if nl == written {
                continue;
            }
            let ch = LinkChange { line: l.line, from: l.path_from, to: l.path_to, old: written, new: nl.clone() };
            edits.push((l.path_bytes.0, l.path_bytes.1, nl, ch));
        }
        if edits.is_empty() {
            continue;
        }
        let mut new_text = text.clone();
        for (s, e, nl, _) in edits.iter().rev() {
            new_text.replace_range(*s..*e, nl);
        }
        plan.rewrites.push(NoteRewrite {
            path: note.clone(),
            moved_note: is_moved,
            base_hash: content_hash(&text),
            new_text,
            changes: edits.into_iter().map(|(_, _, _, c)| c).collect(),
        });
    }
    Ok(plan)
}

fn slice_cp_owned(text: &str, from: usize, to: usize) -> String {
    crate::hunks::slice_cp(text, from, to).unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lv(o: &Outline) -> Vec<(u8, &str, usize)> {
        o.headings.iter().map(|h| (h.level, h.text.as_str(), h.line)).collect()
    }

    // ------------------------------------------------------------ outline

    #[test]
    fn outline_levels_ranges_and_sizes() {
        let s = "# One\ntext\n## Two\nbody\n### Three\n## Two-b\nend";
        let o = outline(s);
        assert_eq!(lv(&o), vec![(1, "One", 1), (2, "Two", 3), (3, "Three", 5), (2, "Two-b", 6)]);
        let r: Vec<(usize, usize, usize)> = o.headings.iter().map(|h| (h.from, h.to, h.size)).collect();
        let len = s.chars().count();
        assert_eq!(r[0], (0, len, len));
        assert_eq!(r[1].0, 11);
        assert_eq!(r[1].1, s.find("## Two-b").unwrap());
        assert_eq!(r[2].1, r[1].1, "### ends where the next ## starts");
        assert_eq!(r[3], (s.find("## Two-b").unwrap(), len, len - s.find("## Two-b").unwrap()));
        assert_eq!(o.length, len);
        assert_eq!(o.content_hash, content_hash(s));
    }

    #[test]
    fn outline_ranges_are_code_points() {
        let s = "# 😀 é\nかな漢字\n# B";
        let o = outline(s);
        assert_eq!(o.headings[1].from, "# 😀 é\nかな漢字\n".chars().count());
        assert_eq!(o.headings[0].size, 11);
        assert_eq!(o.headings[0].text, "😀 é");
    }

    #[test]
    fn outline_skips_code_comments_and_frontmatter() {
        let s = "---\n# yaml comment\ntitle: x\n---\n# A\n````\n```\n# in fence\n```\n````\n\n    # indented code\n<!--\n# commented\n-->\n%% # obsidian comment %%\n## B\n`# not` text\n~~~\n# x\n~~~\n### C";
        let o = outline(s);
        assert_eq!(lv(&o).iter().map(|h| h.1).collect::<Vec<_>>(), vec!["A", "B", "C"]);
        let fm = o.frontmatter.as_ref().unwrap();
        assert_eq!(fm.keys, vec!["title"]);
        assert_eq!(fm.to, "---\n# yaml comment\ntitle: x\n---\n".chars().count());
        assert_eq!(o.to_json("n.md")["frontmatter_keys"], json!(["title"]));
    }

    #[test]
    fn outline_heading_rules_match_app() {
        let s = "Title\n=====\n#tag line\n   # indented ok\n#\n####### seven\n# **Bold** [[N|Al]] #";
        let o = outline(s);
        assert_eq!(lv(&o), vec![(1, "indented ok", 4), (1, "", 5), (1, "Bold Al", 7)]);
    }

    #[test]
    fn indented_lines_after_paragraph_or_in_list_are_not_code() {
        let s = "para\n    # lazy continuation\n\n- item\n\n    # list content\n\n    \n\ntext\n\n    # real code";
        let sc = scan(s);
        let kinds: Vec<Kind> = sc.kinds.clone();
        assert_eq!(kinds[1], Kind::Text);
        assert_eq!(kinds[5], Kind::Text);
        assert_eq!(*kinds.last().unwrap(), Kind::Code);
    }

    #[test]
    fn section_lookup() {
        let s = "# A\na\n## B\nb\n# C\nc\n## b";
        assert_eq!(section(s, "B"), Ok((6, 13)));
        assert_eq!(section(s, "## C"), Ok((13, s.chars().count())));
        assert_eq!(section(s, "x"), Err(SectionError::NotFound));
        assert_eq!(section(s, "b"), Ok((s.find("## b").unwrap(), s.len())));
        assert_eq!(section("# D\n# D", "d"), Err(SectionError::Ambiguous(2)));
    }

    // -------------------------------------------------------- frontmatter

    fn set(k: &str, v: Value) -> PropChange {
        PropChange { key: k.into(), op: PropOp::Set(v) }
    }
    fn rm(k: &str) -> PropChange {
        PropChange { key: k.into(), op: PropOp::Remove }
    }

    #[test]
    fn frontmatter_values_parse() {
        let s = "---\ntitle: Hello world # c\nn: 42\nf: -1.5e3\nb: True\nz: ~\ne:\nq: \"a \\\"b\\\" #x\"\nsq: 'it''s'\nflow: [a, 2, \"c\"]\njs: {\"k\": [1]}\ntags:\n  - one\n  - \"[[Two]]\"\naliases:\n- x\nhex: 0x1F\nnested:\n  a: 1\nblock: |\n  text\ndate: 2024-01-01\n---\nbody";
        let f = Frontmatter::parse(s).unwrap().unwrap();
        let v = |k: &str| f.get(k).unwrap().value.clone();
        assert_eq!(v("title"), Some(json!("Hello world")));
        assert_eq!(v("n"), Some(json!(42)));
        assert_eq!(v("f"), Some(json!(-1500.0)));
        assert_eq!(v("b"), Some(json!(true)));
        assert_eq!(v("z"), Some(Value::Null));
        assert_eq!(v("e"), Some(Value::Null));
        assert_eq!(v("q"), Some(json!("a \"b\" #x")));
        assert_eq!(v("sq"), Some(json!("it's")));
        assert_eq!(v("flow"), Some(json!(["a", 2, "c"])));
        assert_eq!(v("js"), Some(json!({"k": [1]})));
        assert_eq!(v("tags"), Some(json!(["one", "[[Two]]"])));
        assert_eq!(v("aliases"), Some(json!(["x"])));
        assert_eq!(v("hex"), None);
        assert_eq!(v("nested"), None);
        assert_eq!(v("block"), None);
        assert_eq!(v("date"), Some(json!("2024-01-01")));
        assert_eq!(&s[f.end..], "body");
    }

    #[test]
    fn frontmatter_unsupported_shapes_refused() {
        assert_eq!(Frontmatter::parse("---\n- a\n- b\n---\n"), Err(FmError::NotMapping { line: 2 }));
        assert_eq!(Frontmatter::parse("---\na: 1\na: 2\n---\n"), Err(FmError::DuplicateKey("a".into())));
        assert_eq!(Frontmatter::parse("---\njust text\n---\n"), Err(FmError::NotMapping { line: 2 }));
        assert_eq!(Frontmatter::parse("---\na: 1\n"), Ok(None), "unterminated is not frontmatter");
        assert_eq!(Frontmatter::parse("text\n---\na: 1\n---"), Ok(None));
        let e = apply_props("---\n- a\n---\nx", &[set("k", json!(1))]).unwrap_err();
        assert!(matches!(e, PropsError::Unsupported(_)));
        assert!(outline("---\n- a\n---\n").frontmatter.unwrap().error.is_some());
    }

    #[test]
    fn props_set_existing_keeps_other_entries_byte_identical() {
        let s = "---\n# keep this comment\ntitle:   'Odd'   # spaced\ntags:\n  - a\n\nnested:\n  x: 1\nstatus: draft\n---\n# Body\n";
        let out = apply_props(s, &[set("status", json!("done"))]).unwrap();
        assert_eq!(out, s.replace("status: draft", "status: done"));
        let out = apply_props(s, &[set("tags", json!(["a", "b c"]))]).unwrap();
        assert_eq!(out, s.replace("tags:\n  - a\n", "tags:\n  - a\n  - b c\n"));
    }

    #[test]
    fn props_add_and_remove() {
        let s = "---\na: 1\nb: 2\n---\nbody\n";
        assert_eq!(apply_props(s, &[set("c", json!(true))]).unwrap(), "---\na: 1\nb: 2\nc: true\n---\nbody\n");
        assert_eq!(apply_props(s, &[rm("a")]).unwrap(), "---\nb: 2\n---\nbody\n");
        assert_eq!(apply_props(s, &[rm("a"), rm("b")]).unwrap(), "---\n---\nbody\n");
        assert_eq!(apply_props(s, &[rm("zz")]), Err(PropsError::KeyMissing("zz".into())));
        assert_eq!(
            apply_props(s, &[set("b", json!(null)), set("a", json!([]))]).unwrap(),
            "---\na: []\nb:\n---\nbody\n"
        );
    }

    #[test]
    fn props_create_frontmatter_and_keep_crlf() {
        assert_eq!(apply_props("body\n", &[set("tags", json!(["x"]))]).unwrap(), "---\ntags:\n  - x\n---\nbody\n");
        assert_eq!(apply_props("", &[set("a", json!(1))]).unwrap(), "---\na: 1\n---\n");
        let s = "---\r\na: 1\r\n---\r\nbody\r\n";
        assert_eq!(apply_props(s, &[set("b", json!("x"))]).unwrap(), "---\r\na: 1\r\nb: x\r\n---\r\nbody\r\n");
        assert_eq!(apply_props("x\r\ny", &[set("a", json!(1))]).unwrap(), "---\r\na: 1\r\n---\r\nx\r\ny");
    }

    #[test]
    fn props_tricky_strings_round_trip() {
        let tricky = [
            "yes", "no", "true", "null", "~", "1.0", "42", "-3", "0x1F", "a: b", "#tag", "-x", "- x", "",
            " lead", "trail ", "[[Note]]", "it's", "\"q\"", "tab\there", "line\nbreak", "😀 emoji", "é",
            "a #b", "x:", ":x", "{a}", "*star", "&amp", "!bang", "|pipe", ">gt", "%p", "@at", "`tick",
            "2024-01-01", ".inf", "1e3", "\\back", "\u{0}nul", "a,b",
        ];
        for t in tricky {
            let out = apply_props("---\nk: 1\n---\n", &[set("k", json!(t))])
                .unwrap_or_else(|e| panic!("{t:?}: {e}"));
            let f = Frontmatter::parse(&out).unwrap().unwrap();
            assert_eq!(f.get("k").unwrap().value, Some(json!(t)), "{t:?} -> {out:?}");
            let list = apply_props("x", &[set("l", json!([t, 1]))]).unwrap();
            let f = Frontmatter::parse(&list).unwrap().unwrap();
            assert_eq!(f.get("l").unwrap().value, Some(json!([t, 1])), "{t:?} -> {list:?}");
        }
    }

    #[test]
    fn props_structured_and_odd_keys() {
        let out = apply_props("x", &[set("obj", json!({"a": [1, {"b": null}]})), set("a: b", json!(1))]).unwrap();
        let f = Frontmatter::parse(&out).unwrap().unwrap();
        assert_eq!(f.get("obj").unwrap().value, Some(json!({"a": [1, {"b": null}]})));
        assert_eq!(f.get("a: b").unwrap().value, Some(json!(1)));
        assert!(out.contains("\"a: b\": 1"));
        for bad in ["", " a", "a\nb", "x\u{7}"] {
            assert_eq!(apply_props("x", &[set(bad, json!(1))]), Err(PropsError::BadKey(bad.into())));
        }
        // a quoted key is replaced with its original spelling
        let s = "---\n'my key': 1\n---\n";
        assert_eq!(apply_props(s, &[set("my key", json!(2))]).unwrap(), "---\n'my key': 2\n---\n");
    }

    #[test]
    fn props_opaque_entries_survive_and_can_be_replaced() {
        let s = "---\nblock: |\n  line one\n  line two\nnested:\n  a: 1\n---\n";
        let out = apply_props(s, &[set("n", json!(1))]).unwrap();
        assert_eq!(out, "---\nblock: |\n  line one\n  line two\nnested:\n  a: 1\nn: 1\n---\n");
        let out = apply_props(s, &[set("block", json!("flat"))]).unwrap();
        assert_eq!(out, "---\nblock: flat\nnested:\n  a: 1\n---\n");
    }

    #[test]
    fn props_change_parsing() {
        let c = PropChange::parse_all(&json!([
            {"key": "a", "op": "set", "value_json": "[\"x\", 2]"},
            {"key": "b", "op": "remove"}
        ]))
        .unwrap();
        assert_eq!(c, vec![set("a", json!(["x", 2])), rm("b")]);
        for bad in [
            json!([]),
            json!([{"key": "a", "op": "set"}]),
            json!([{"key": "a", "op": "set", "value_json": "nope"}]),
            json!([{"key": "a", "op": "remove", "value_json": "1"}]),
            json!([{"key": "a", "op": "rename"}]),
            json!([{"key": "a", "op": "remove", "extra": 1}]),
            json!({"key": "a"}),
        ] {
            assert!(PropChange::parse_all(&bad).is_err(), "{bad}");
        }
    }

    // -------------------------------------------------------------- links

    fn targets(s: &str) -> Vec<String> {
        extract_links(s).into_iter().map(|l| l.target).collect()
    }

    #[test]
    fn wiki_links_with_embed_alias_subpath() {
        let s = "See [[Note A#Sec|shown]] and ![[img.png]] and [[#Local]] and [[B^block]]";
        let ls = extract_links(s);
        assert_eq!(ls.len(), 4);
        assert_eq!(ls[0].target, "Note A");
        assert_eq!(ls[0].subpath.as_deref(), Some("Sec"));
        assert_eq!(ls[0].display.as_deref(), Some("shown"));
        assert!(!ls[0].embed);
        assert_eq!(&s[ls[0].path_bytes.0..ls[0].path_bytes.1], "Note A");
        assert!(ls[1].embed);
        assert_eq!(ls[1].from, s.find("![[").unwrap());
        assert_eq!(ls[2].target, "");
        assert_eq!(ls[2].subpath.as_deref(), Some("Local"));
        assert_eq!(ls[3].target, "B^block");
        let t = extract_links("| [[T\\|alias]] |");
        assert_eq!(t[0].target, "T");
        assert_eq!(t[0].display.as_deref(), Some("alias"));
    }

    #[test]
    fn markdown_links_decoded_angle_title_external() {
        let s = "[a](My%20Note.md) ![i](<img dir/x.png>) [t](n.md \"Title\") [w](https://x.y/a) [m](mailto:a@b) [h](#Head) [p](f(1).md#s)";
        let ls = extract_links(s);
        let got: Vec<(&str, bool, Option<&str>)> =
            ls.iter().map(|l| (l.target.as_str(), l.angle, l.subpath.as_deref())).collect();
        assert_eq!(
            got,
            vec![
                ("My Note.md", false, None),
                ("img dir/x.png", true, None),
                ("n.md", false, None),
                ("", false, Some("Head")),
                ("f(1).md", false, Some("s")),
            ]
        );
        assert!(ls[1].embed);
        assert_eq!(ls[0].display.as_deref(), Some("a"));
        assert_eq!(&s[ls[0].path_bytes.0..ls[0].path_bytes.1], "My%20Note.md");
    }

    #[test]
    fn links_skip_code_comments_and_escapes() {
        let s = "[[ok1]]\n```\n[[fenced]]\n```\n\n    [[indented]]\n\ntext `[[inline]]` and ``a ` [[double]]`` \
                 <!-- [[html]] --> %%[[obs]]%% \\[[escaped]] \\[x](esc.md) [[ok2]]\n<!--\n[[multi]]\n-->\n[ok3](ok3.md)";
        assert_eq!(targets(s), vec!["ok1", "ok2", "ok3.md"]);
    }

    #[test]
    fn links_offsets_lines_and_frontmatter() {
        let s = "---\nup: \"[[Parent]]\"\n---\n😀 [[Kid]]\nx [a](b.md)";
        let ls = extract_links(s);
        assert_eq!(ls.len(), 3);
        assert!(ls[0].in_frontmatter);
        assert_eq!(ls[0].line, 2);
        assert!(!ls[1].in_frontmatter);
        assert_eq!(ls[1].line, 4);
        let kid_from = "---\nup: \"[[Parent]]\"\n---\n😀 ".chars().count();
        assert_eq!((ls[1].from, ls[1].path_from, ls[1].path_to, ls[1].to), (kid_from, kid_from + 2, kid_from + 5, kid_from + 7));
        assert_eq!(ls[2].line, 5);
    }

    #[test]
    fn unclosed_and_broken_links_are_ignored() {
        assert!(targets("[[open\n]] [x](y [z]( a b ) [[a[[b]]").iter().all(|t| t == "b"));
        assert_eq!(targets("[x] (y.md) [[]]"), vec![""]);
    }

    #[test]
    fn resolution_rules() {
        let ix = LinkIndex::new(["a/Note.md", "b/Note.md", "Top.md", "a/img.png", "x/Deep/Other.md", "a/Case.md"]);
        assert_eq!(ix.resolve("Top", "a", false), Resolution::One("Top.md".into()));
        assert_eq!(ix.resolve("top.MD", "", false), Resolution::One("Top.md".into()));
        assert_eq!(ix.resolve("img.png", "zzz", false), Resolution::One("a/img.png".into()));
        assert_eq!(ix.resolve("Deep/Other", "", false), Resolution::One("x/Deep/Other.md".into()));
        assert_eq!(ix.resolve("Missing", "", false), Resolution::Unresolved);
        assert_eq!(
            ix.resolve("Note", "c", false),
            Resolution::Ambiguous(vec!["a/Note.md".into(), "b/Note.md".into()]),
        );
        assert_eq!(ix.resolve("Note", "b", false), Resolution::One("b/Note.md".into()), "relative path");
        let ix2 = LinkIndex::new(["a/N.md", "b/c/N.md"]);
        assert_eq!(
            ix2.resolve("N", "b/c/d", false),
            Resolution::Ambiguous(vec!["a/N.md".into(), "b/c/N.md".into()]),
            "tie-break order: same folder first, then shorter"
        );
        assert_eq!(
            ix2.resolve("N", "b/c", true),
            Resolution::One("b/c/N.md".into())
        );
        assert_eq!(ix.resolve("a/Note", "", false), Resolution::One("a/Note.md".into()));
        assert_eq!(ix.resolve("Note.md", "a", true), Resolution::One("a/Note.md".into()), "md: relative first");
        assert_eq!(ix.resolve("../b/Note.md", "a", true), Resolution::One("b/Note.md".into()));
        assert_eq!(ix.resolve("/Top.md", "a", true), Resolution::One("Top.md".into()));
        let dup = LinkIndex::new(["X.md", "x.md"]);
        assert!(matches!(dup.resolve("x", "", false), Resolution::Ambiguous(_)));
    }

    #[test]
    fn link_text_formats_verify_round_trip() {
        let ix = LinkIndex::new(["a/Note.md", "b/Note.md", "Top.md", "a/sub/Img.png"]);
        assert_eq!(ix.link_text("Top.md", "a", "shortest", true).as_deref(), Some("Top"));
        assert_eq!(ix.link_text("a/Note.md", "", "shortest", true).as_deref(), Some("a/Note"));
        assert_eq!(ix.link_text("a/Note.md", "b", "relative", false).as_deref(), Some("../a/Note.md"));
        assert_eq!(ix.link_text("a/sub/Img.png", "a", "absolute", true).as_deref(), Some("a/sub/Img.png"));
        assert_eq!(ix.link_text("Top.md", "", "shortest", false).as_deref(), Some("Top.md"));
    }

    #[test]
    fn links_json_reports_resolution() {
        let ix = LinkIndex::new(["n.md", "a/T.md", "b/T.md", "Known.md"]);
        let v = links_json("[[Known]] [[T]] [[Nope]] [[#h]]", "n.md", &ix);
        let out = v["outgoing"].as_array().unwrap();
        assert_eq!(out.len(), 4);
        assert_eq!(out[0]["resolved_path"], "Known.md");
        assert_eq!(out[1]["ambiguous"], json!(["a/T.md", "b/T.md"]));
        assert_eq!(out[3]["resolved_path"], "n.md");
        assert_eq!(v["unresolved"].as_array().unwrap().len(), 1);
        assert_eq!(v["unresolved"][0]["target"], "Nope");
    }

    // ---------------------------------------------------------- move plan

    struct Vault {
        files: Vec<String>,
        texts: HashMap<String, String>,
    }

    fn vault(entries: &[(&str, &str)]) -> Vault {
        Vault {
            files: entries.iter().map(|(p, _)| p.to_string()).collect(),
            texts: entries.iter().map(|(p, t)| (p.to_string(), t.to_string())).collect(),
        }
    }

    fn plan(v: &Vault, from: &str, to: Option<&str>, fmt: &str) -> Result<MovePlan, MoveError> {
        let read = |p: &str| v.texts.get(p).cloned();
        let to = to.map(|t| VaultPath::parse(t).unwrap());
        plan_move(&v.files, &read, &VaultPath::parse(from).unwrap(), to.as_ref(), fmt)
    }

    fn rewritten<'a>(p: &'a MovePlan, path: &str) -> &'a str {
        &p.rewrites.iter().find(|r| r.path == path).unwrap_or_else(|| panic!("{path} not rewritten")).new_text
    }

    #[test]
    fn rename_rewrites_wiki_links_keeping_alias_subpath_embed() {
        let v = vault(&[
            ("Old.md", "self"),
            ("a.md", "x [[Old]] [[Old#Sec|shown]] ![[old]] `[[Old]]` [[Other]]\n```\n[[Old]]\n```\n"),
            ("Other.md", "nothing"),
        ]);
        let p = plan(&v, "Old.md", Some("New.md"), "shortest").unwrap();
        assert_eq!(
            rewritten(&p, "a.md"),
            "x [[New]] [[New#Sec|shown]] ![[New]] `[[Old]]` [[Other]]\n```\n[[Old]]\n```\n"
        );
        let r = &p.rewrites[0];
        assert_eq!(r.base_hash, content_hash(&v.texts["a.md"]));
        assert_eq!(r.changes.len(), 3);
        assert_eq!((r.changes[0].old.as_str(), r.changes[0].new.as_str(), r.changes[0].from), ("Old", "New", 4));
        assert!(p.not_rewritten.is_empty());
        assert_eq!(p.rewrites.len(), 1, "notes without links are untouched");
    }

    #[test]
    fn folder_move_keeps_shortest_links_and_updates_markdown_paths() {
        let v = vault(&[
            ("Note.md", "me"),
            ("a.md", "[[Note]] and [md](Note.md) and [sp](Note.md#h \"t\")"),
            ("d/b.md", "[up](../Note.md)"),
        ]);
        let p = plan(&v, "Note.md", Some("arch/My Note.md"), "shortest").unwrap();
        assert_eq!(rewritten(&p, "a.md"), "[[My Note]] and [md](My%20Note.md) and [sp](My%20Note.md#h \"t\")");
        assert_eq!(rewritten(&p, "d/b.md"), "[up](My%20Note.md)");
        // same name: [[Note]] and [md](Note.md) still resolve by name, so a.md
        // is untouched; the relative ../Note.md would dangle and is rewritten
        let p = plan(&v, "Note.md", Some("arch/Note.md"), "shortest").unwrap();
        assert!(p.rewrites.iter().all(|r| r.path != "a.md"));
        assert_eq!(rewritten(&p, "d/b.md"), "[up](Note.md)");
        let p = plan(&v, "Note.md", Some("arch/Note.md"), "relative").unwrap();
        assert_eq!(rewritten(&p, "d/b.md"), "[up](../arch/Note.md)");
    }

    #[test]
    fn ambiguous_links_are_listed_not_rewritten() {
        let v = vault(&[
            ("a/T.md", ""),
            ("b/T.md", ""),
            ("n.md", "[[T]] and [[a/T]]"),
        ]);
        let p = plan(&v, "a/T.md", Some("a/U.md"), "shortest").unwrap();
        assert_eq!(rewritten(&p, "n.md"), "[[T]] and [[U]]");
        assert_eq!(p.not_rewritten.len(), 1);
        let nr = &p.not_rewritten[0];
        assert_eq!((nr.path.as_str(), nr.text.as_str(), nr.reason), ("n.md", "[[T]]", "ambiguous"));
        assert_eq!(nr.candidates, vec!["a/T.md".to_string(), "b/T.md".to_string()]);
        let j = p.to_json();
        assert_eq!(j["not_rewritten"][0]["reason"], "ambiguous");
        assert!(j.to_string().find("new_text").is_none());
    }

    #[test]
    fn move_keeps_meaning_of_links_the_new_name_would_shadow() {
        // moving x/Old.md to y/Plan.md makes [[Plan]] (meaning Plan.md at the
        // root) ambiguous; the plan rewrites it to a path that still works
        let v = vault(&[("x/Old.md", ""), ("Plan.md", ""), ("n.md", "[[Plan]] [[Old]]")]);
        let p = plan(&v, "x/Old.md", Some("y/Plan.md"), "shortest").unwrap();
        assert_eq!(rewritten(&p, "n.md"), "[[Plan]] [[y/Plan]]");
        let v = vault(&[("x/Old.md", ""), ("z/Plan.md", ""), ("n.md", "[[Plan]] [[Old]]")]);
        let p = plan(&v, "x/Old.md", Some("y/Plan.md"), "shortest").unwrap();
        assert_eq!(rewritten(&p, "n.md"), "[[z/Plan]] [[y/Plan]]");
    }

    #[test]
    fn moved_note_relative_links_follow() {
        let v = vault(&[("a/M.md", "[pic](img.png) [[Peer]] [top](../Top.md)"), ("a/img.png", ""), ("a/Peer.md", ""), ("Top.md", "")]);
        let p = plan(&v, "a/M.md", Some("b/c/M.md"), "relative").unwrap();
        let r = p.rewrites.iter().find(|r| r.moved_note).unwrap();
        assert_eq!(r.path, "a/M.md");
        // img.png and Peer still resolve by unique name; ../Top.md would dangle
        assert_eq!(r.new_text, "[pic](img.png) [[Peer]] [top](../../Top.md)");
        assert_eq!(r.changes.len(), 1);
    }

    #[test]
    fn move_errors() {
        let v = vault(&[("a.md", ""), ("b.md", ""), ("f.png", "")]);
        assert_eq!(plan(&v, "a.md", Some("a.md"), "shortest"), Err(MoveError::SamePath));
        assert_eq!(plan(&v, "a.md", Some("B.md"), "shortest"), Err(MoveError::TargetExists));
        assert_eq!(plan(&v, "zz.md", Some("c.md"), "shortest"), Err(MoveError::SourceMissing));
        assert_eq!(plan(&v, "a.md", Some("a.txt"), "shortest"), Err(MoveError::ExtensionChanged));
        assert!(plan(&v, "f.png", Some("g/f.png"), "shortest").is_ok());
        assert!(plan(&v, "a.md", Some("A.md"), "shortest").is_ok(), "case-only rename of itself");
    }

    #[test]
    fn trash_lists_links_that_will_break_and_canvas_refs() {
        let v = vault(&[
            ("Gone.md", "[[Other]]"),
            ("Other.md", "[[Gone]] [g](Gone.md)"),
            ("b.canvas", "{\"nodes\":[{\"id\":\"n1\",\"type\":\"file\",\"file\":\"Gone.md\",\"x\":0,\"y\":0,\"width\":1,\"height\":1}],\"edges\":[]}"),
        ]);
        let p = plan(&v, "Gone.md", None, "shortest").unwrap();
        assert!(p.rewrites.is_empty());
        assert_eq!(p.broken.len(), 2);
        assert!(p.broken.iter().all(|b| b.path == "Other.md" && b.reason == "target_trashed"));
        assert_eq!(p.canvas_refs, vec![CanvasRef { path: "b.canvas".into(), node_id: "n1".into() }]);
        assert_eq!(p.to_json()["to"], Value::Null);
    }

    #[test]
    fn rewrite_applies_on_multibyte_text_and_frontmatter() {
        let v = vault(&[("Ö.md", ""), ("n.md", "---\nrel: \"[[Ö]]\"\n---\n😀 [[Ö|ö]] かな [x](%C3%96.md)")]);
        let p = plan(&v, "Ö.md", Some("Ü.md"), "shortest").unwrap();
        assert_eq!(rewritten(&p, "n.md"), "---\nrel: \"[[Ü]]\"\n---\n😀 [[Ü|ö]] かな [x](%C3%9C.md)");
        let c = &p.rewrites[0].changes[1];
        let t = &v.texts["n.md"];
        assert_eq!(crate::hunks::slice_cp(t, c.from, c.to), Some("Ö"));
    }
}
