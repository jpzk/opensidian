// SPDX-License-Identifier: GPL-3.0-or-later
//! One comment file: flat markdown properties plus the body.
//!
//! READ: the properties go through the app's own YAML parser (bases/yaml.rs:
//! size, depth and alias limits). WRITE: every property keeps the source text
//! it was read with, and only the ones that change are written anew. So a
//! property this version does not know, its order, its number format and its
//! comments survive an edit byte for byte. New text values are always double
//! quoted with every control character and line separator escaped: a quote that
//! holds `---`, quotes or line breaks stays one value. As a last check
//! [`CommentFile::render`] parses its own output and refuses to hand it out if
//! that does not give the same properties.
//!
//! BODY: for a comment on a passage, the complete original text as a `>` quote,
//! an empty line, then the text. Without a scope (whole note, reply) all of the
//! body is the text, also when it starts with `>`.

use super::author::Author;
use super::{id, MAX_FILE_BYTES, MAX_QUOTE_BYTES, MAX_TEXT_BYTES, VERSION};
use crate::bases::yaml::{self, Node, Style, Yaml};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileError {
    TooLarge { bytes: usize, max: usize },
    NotUtf8,
    /// no properties, or `type` is not `comment`
    NotAComment,
    /// the properties are not readable YAML of the expected shape
    Broken(String),
    /// written by a newer version: shown, never changed
    NewerVersion,
    EmptyText,
    /// NUL in a text
    BadText,
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FileError::TooLarge { bytes, max } => write!(f, "too large ({bytes} bytes, limit {max})"),
            FileError::NotUtf8 => f.write_str("the comment file is not UTF-8 text"),
            FileError::NotAComment => f.write_str("the file is not a comment"),
            FileError::Broken(m) => write!(f, "the properties of the comment cannot be read: {m}"),
            FileError::NewerVersion => f.write_str("the comment was written by a newer version and is read-only here"),
            FileError::EmptyText => f.write_str("the comment text is empty"),
            FileError::BadText => f.write_str("the comment text has a NUL character"),
        }
    }
}

impl std::error::Error for FileError {}

type R<T> = Result<T, FileError>;

/// The stored scope hints of a top comment. Always resolved against the
/// current text before use.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Scope {
    /// where the scope was in the `base` version, UTF-8 bytes, end exclusive. Never changes.
    pub base_range: Option<(u64, u64)>,
    pub before: String,
    pub start: String,
    pub end: String,
    pub after: String,
    /// size of the scope now, UTF-8 bytes of the file
    pub length: Option<u64>,
}

/// Everything a new message is made of.
#[derive(Debug, Clone)]
pub struct NewComment<'a> {
    /// vault-relative path of the note
    pub note: &'a str,
    /// id of the message answered; `None` = a top comment
    pub reply_to: Option<&'a str>,
    pub author: &'a Author,
    /// local time, `2026-12-30T09:02:00`
    pub created: &'a str,
    /// content hash of the note version commented on, `sha256:…`
    pub base: &'a str,
    /// `None` = the whole note (or a reply)
    pub scope: Option<&'a Scope>,
    /// the complete original text of the scope
    pub quote: &'a str,
    pub text: &'a str,
}

#[derive(Debug, Clone)]
struct Prop {
    key: String,
    /// source text including its line end(s)
    raw: String,
    val: Yaml,
}

#[derive(Debug, Clone)]
pub struct CommentFile {
    bom: bool,
    /// line end of the opening fence, used for everything written anew
    eol: &'static str,
    open: String,
    /// comments / empty lines before the first property
    head: String,
    props: Vec<Prop>,
    close: String,
    body: String,
}

impl CommentFile {
    /// A new message, checked for size and content.
    pub fn new(n: &NewComment<'_>) -> R<CommentFile> {
        check_text(n.text)?;
        let mut c = CommentFile {
            bom: false,
            eol: "\n",
            open: "---\n".into(),
            head: String::new(),
            props: Vec::new(),
            close: "---\n".into(),
            body: String::new(),
        };
        c.set("type", Yaml::Str("comment".into()), "comment".into());
        c.set("v", Yaml::Num(VERSION as f64), VERSION.to_string());
        c.set_str("note", &note_link(n.note));
        if let Some(p) = n.reply_to {
            c.set_str("reply-to", &format!("[[{p}]]"));
        }
        c.set("author", Yaml::Str(n.author.label().into()), n.author.label().into());
        c.set_str("author-id", &n.author.id());
        if let Some(m) = n.author.model() {
            c.set_str("model", m);
        }
        if n.reply_to.is_none() {
            c.set("status", Yaml::Str("open".into()), "open".into());
        }
        if is_timestamp(n.created) {
            c.set("created", Yaml::Str(n.created.into()), n.created.into());
        } else {
            c.set_str("created", n.created);
        }
        c.set_str("base", n.base);
        let mut quote = None;
        if let (Some(s), None) = (n.scope, n.reply_to) {
            if n.quote.len() > MAX_QUOTE_BYTES {
                return Err(FileError::TooLarge { bytes: n.quote.len(), max: MAX_QUOTE_BYTES });
            }
            if let Some((a, b)) = s.base_range {
                c.set_range("base-range", a, b);
            }
            c.put_scope(s);
            quote = Some(quote_block(n.quote, "\n"));
        }
        c.body = join_body(quote.as_deref(), n.text, "\n");
        c.render()?;
        Ok(c)
    }

    pub fn parse(bytes: &[u8]) -> R<CommentFile> {
        if bytes.len() > MAX_FILE_BYTES {
            return Err(FileError::TooLarge { bytes: bytes.len(), max: MAX_FILE_BYTES });
        }
        let all = std::str::from_utf8(bytes).map_err(|_| FileError::NotUtf8)?;
        let (bom, s) = match all.strip_prefix('\u{feff}') {
            Some(r) => (true, r),
            None => (false, all),
        };
        let mut lines = s.split_inclusive('\n');
        let open = lines.next().filter(|l| is_fence(l) && l.ends_with('\n')).ok_or(FileError::NotAComment)?;
        let mut at = open.len();
        let mut close = None;
        for l in lines {
            if is_fence(l) {
                close = Some(l);
                break;
            }
            at += l.len();
        }
        let close = close.ok_or(FileError::NotAComment)?;
        let (head, props) = split_props(&s[open.len()..at])?;
        let c = CommentFile {
            bom,
            eol: if open.ends_with("\r\n") { "\r\n" } else { "\n" },
            open: open.into(),
            head,
            props,
            close: close.into(),
            body: s[at + close.len()..].into(),
        };
        match c.val("type") {
            Some(Yaml::Str(t)) if t == "comment" => Ok(c),
            _ => Err(FileError::NotAComment),
        }
    }

    /// The bytes to write. Checked: they parse back to the same properties.
    pub fn render(&self) -> R<Vec<u8>> {
        let mut o = String::new();
        if self.bom {
            o.push('\u{feff}');
        }
        o.push_str(&self.open);
        o.push_str(&self.head);
        for p in &self.props {
            o.push_str(&p.raw);
        }
        o.push_str(&self.close);
        // a file that ended at the closing fence gets a body: end that line first
        if !self.body.is_empty() && !self.close.ends_with('\n') {
            o.push_str(self.eol);
        }
        o.push_str(&self.body);
        let back = CommentFile::parse(o.as_bytes())?;
        let same = back.props.len() == self.props.len()
            && back.props.iter().zip(&self.props).all(|(a, b)| a.key == b.key && same_yaml(&a.val, &b.val))
            && back.body == self.body;
        if !same {
            return Err(FileError::Broken("the changed file would not read back the same".into()));
        }
        Ok(o.into_bytes())
    }

    // ---- reading ----

    fn val(&self, key: &str) -> Option<&Yaml> {
        self.props.iter().find(|p| p.key == key).map(|p| &p.val)
    }

    /// Text of a property. A number or boolean another program wrote without
    /// quotes is its text.
    fn text_of(&self, key: &str) -> Option<String> {
        match self.val(key)? {
            Yaml::Str(s) => Some(s.clone()),
            v @ (Yaml::Num(_) | Yaml::Bool(_)) => Some(Node { v: v.clone(), line: 1, col: 1, style: Style::Plain }.key_text()),
            _ => None,
        }
    }

    fn uint(&self, key: &str) -> Option<u64> {
        self.val(key).and_then(uint_of)
    }

    /// `v` is above what this build knows, or is not a version at all. A file
    /// without `v` is read as version 1.
    pub fn read_only(&self) -> bool {
        match self.val("v") {
            None => false,
            Some(v) => !uint_of(v).is_some_and(|n| (1..=VERSION).contains(&n)),
        }
    }

    /// Vault-relative paths `note` can mean, most likely first.
    pub fn note_paths(&self) -> Vec<String> {
        self.text_of("note").map(|s| link_paths(&s)).unwrap_or_default()
    }

    /// Is this a reply? True also when `reply-to` cannot be read: such a
    /// message must not turn into a top comment.
    pub fn is_reply(&self) -> bool {
        self.val("reply-to").is_some_and(|v| *v != Yaml::Null)
    }

    /// The id in `reply-to`. `None` for a top comment and for a link that is
    /// not to a comment (see [`CommentFile::is_reply`]).
    pub fn reply_to(&self) -> Option<String> {
        let s = self.text_of("reply-to")?;
        let t = unlink(&s);
        let t = t.split(['|', '#']).next().unwrap_or("").trim();
        let t = t.rsplit('/').next().unwrap_or(t);
        let t = t.strip_suffix(".md").unwrap_or(t);
        id::is_id(t).then(|| t.to_string())
    }

    pub fn author(&self) -> Option<String> {
        self.text_of("author")
    }

    pub fn author_id(&self) -> Option<String> {
        self.text_of("author-id")
    }

    pub fn model(&self) -> Option<String> {
        self.text_of("model")
    }

    pub fn created(&self) -> Option<String> {
        self.text_of("created")
    }

    pub fn base(&self) -> Option<String> {
        self.text_of("base")
    }

    /// Only an explicit `resolved` closes a thread: an unknown word must not
    /// hide a comment.
    pub fn resolved(&self) -> bool {
        self.text_of("status").as_deref() == Some("resolved")
    }

    /// The stored scope; `None` = the whole note, or a reply.
    pub fn scope(&self) -> Option<Scope> {
        if self.is_reply() {
            return None;
        }
        let base_range = match self.val("base-range") {
            Some(Yaml::Seq(s)) if s.len() == 2 => match (uint_of(&s[0].v), uint_of(&s[1].v)) {
                (Some(a), Some(b)) if a < b => Some((a, b)),
                _ => None,
            },
            _ => None,
        };
        let t = |k| self.text_of(k).unwrap_or_default();
        let s = Scope { base_range, before: t("before"), start: t("start"), end: t("end"), after: t("after"), length: self.uint("length") };
        (s.base_range.is_some() || !s.start.is_empty()).then_some(s)
    }

    /// The original text of the scope, line ends as `\n`.
    pub fn quote(&self) -> Option<String> {
        let (q, _) = self.split_body();
        if q.is_empty() {
            return None;
        }
        let mut o = String::with_capacity(q.len());
        for (i, l) in q.lines().enumerate() {
            if i > 0 {
                o.push('\n');
            }
            o.push_str(l.strip_prefix("> ").or_else(|| l.strip_prefix('>')).unwrap_or(l));
        }
        Some(o)
    }

    /// The message, line ends as `\n`, without the empty lines around it.
    pub fn text(&self) -> String {
        let (_, t) = self.split_body();
        t.replace("\r\n", "\n").trim_matches('\n').to_string()
    }

    /// (quote block, rest) of the body. Only a comment with a scope has one.
    fn split_body(&self) -> (&str, &str) {
        if self.scope().is_none() {
            return ("", &self.body);
        }
        let n: usize = self.body.split_inclusive('\n').take_while(|l| l.starts_with('>')).map(str::len).sum();
        self.body.split_at(n)
    }

    // ---- changing ----

    fn writable(&self) -> R<()> {
        if self.read_only() { Err(FileError::NewerVersion) } else { Ok(()) }
    }

    /// Replace the message. The quote and every property stay.
    pub fn set_text(&mut self, text: &str) -> R<()> {
        self.writable()?;
        check_text(text)?;
        let (q, _) = self.split_body();
        let q = (!q.is_empty()).then(|| q.to_string());
        self.body = join_body(q.as_deref(), text, self.eol);
        Ok(())
    }

    pub fn set_resolved(&mut self, on: bool) -> R<()> {
        self.writable()?;
        let w = if on { "resolved" } else { "open" };
        self.set("status", Yaml::Str(w.into()), w.into());
        Ok(())
    }

    pub fn set_note(&mut self, path: &str) -> R<()> {
        self.writable()?;
        self.set_str("note", &note_link(path));
        Ok(())
    }

    /// The scope as it reads now. `base` and `base-range` are left alone.
    pub fn set_scope_hints(&mut self, s: &Scope) -> R<()> {
        self.writable()?;
        self.put_scope(s);
        Ok(())
    }

    /// Attach the comment to another passage, picked by the user: a new `base`
    /// and `base-range` go with the new hints. The quote (the original text)
    /// stays.
    pub fn reattach(&mut self, base: &str, s: &Scope) -> R<()> {
        self.writable()?;
        self.set_str("base", base);
        match s.base_range {
            Some((a, b)) => self.set_range("base-range", a, b),
            None => self.props.retain(|p| p.key != "base-range"),
        }
        self.put_scope(s);
        Ok(())
    }

    fn put_scope(&mut self, s: &Scope) {
        for (k, v) in [("before", &s.before), ("start", &s.start), ("end", &s.end), ("after", &s.after)] {
            self.set_str(k, v);
        }
        if let Some(n) = s.length {
            self.set("length", Yaml::Num(n as f64), n.to_string());
        }
    }

    fn set_range(&mut self, key: &str, a: u64, b: u64) {
        let node = |n: u64| Node { v: Yaml::Num(n as f64), line: 1, col: 1, style: Style::Plain };
        self.set(key, Yaml::Seq(vec![node(a), node(b)]), format!("[{a}, {b}]"));
    }

    fn set_str(&mut self, key: &str, v: &str) {
        self.set(key, Yaml::Str(v.into()), quoted(v));
    }

    /// Set `key` to a value given as (what it means, how it is spelled). A
    /// property that already has the value keeps its spelling.
    fn set(&mut self, key: &str, val: Yaml, spelled: String) {
        let raw = format!("{key}: {spelled}{}", self.eol);
        match self.props.iter_mut().find(|p| p.key == key) {
            Some(p) if same_yaml(&p.val, &val) => {}
            Some(p) => {
                // comment lines under the property belong to nobody: keep them
                let keep = p.raw.split_inclusive('\n').rev().take_while(|l| l.trim().is_empty() || l.trim_start().starts_with('#')).map(str::len).sum::<usize>();
                p.raw = format!("{raw}{}", &p.raw[p.raw.len() - keep..]);
                p.val = val;
            }
            None => self.props.push(Prop { key: key.into(), raw, val }),
        }
    }
}

/// Does this file say that it is a comment? True also when its properties are
/// broken otherwise or it is too large: a damaged comment is still not a note.
pub fn is_comment_text(s: &str) -> bool {
    CommentFile::parse(s.as_bytes()).is_ok() || {
        let mut lines = s.strip_prefix('\u{feff}').unwrap_or(s).lines();
        lines.next().is_some_and(is_fence)
            && lines.take_while(|l| !is_fence(l)).any(|l| {
                l.split_once(':').is_some_and(|(k, v)| k.trim_end() == "type" && v.trim().trim_matches(|c: char| c == '"' || c == '\'') == "comment")
            })
    }
}

fn is_fence(line: &str) -> bool {
    line.trim_end() == "---"
}

fn check_text(t: &str) -> R<()> {
    if t.trim().is_empty() {
        return Err(FileError::EmptyText);
    }
    if t.len() > MAX_TEXT_BYTES {
        return Err(FileError::TooLarge { bytes: t.len(), max: MAX_TEXT_BYTES });
    }
    if t.contains('\0') {
        return Err(FileError::BadText);
    }
    Ok(())
}

/// Cut the properties into one source piece per top-level key.
fn split_props(src: &str) -> R<(String, Vec<Prop>)> {
    let root = match yaml::parse(src) {
        Ok(Some(n)) => n,
        Ok(None) => return Err(FileError::NotAComment),
        Err(e) => return Err(FileError::Broken(e.to_string())),
    };
    let entries = match (root.v, root.style) {
        (Yaml::Map(m), Style::Block) => m,
        (Yaml::Map(_), _) => return Err(FileError::Broken("one property per line is expected".into())),
        _ => return Err(FileError::NotAComment),
    };
    // byte offset of every line (the parser counts lines by `\n` too)
    let starts: Vec<usize> = std::iter::once(0).chain(src.match_indices('\n').map(|(i, _)| i + 1)).collect();
    let mut cuts = Vec::with_capacity(entries.len() + 1);
    for (k, _) in &entries {
        let at = starts.get((k.line as usize).saturating_sub(1)).copied().unwrap_or(src.len());
        if cuts.last().is_some_and(|&p| at <= p) {
            return Err(FileError::Broken("one property per line is expected".into()));
        }
        cuts.push(at);
    }
    let head = src[..cuts.first().copied().unwrap_or(0)].to_string();
    cuts.push(src.len());
    let props = entries
        .into_iter()
        .zip(cuts.windows(2))
        .map(|((k, v), w)| Prop { key: k.key_text(), raw: src[w[0]..w[1]].to_string(), val: v.v })
        .collect();
    Ok((head, props))
}

/// Equal values; positions and quoting do not count.
fn same_yaml(a: &Yaml, b: &Yaml) -> bool {
    match (a, b) {
        (Yaml::Num(x), Yaml::Num(y)) => x == y || (x.is_nan() && y.is_nan()),
        (Yaml::Seq(x), Yaml::Seq(y)) => x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same_yaml(&a.v, &b.v)),
        (Yaml::Map(x), Yaml::Map(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|((k, v), (l, w))| same_yaml(&k.v, &l.v) && same_yaml(&v.v, &w.v))
        }
        (Yaml::Null, Yaml::Null) => true,
        (Yaml::Bool(x), Yaml::Bool(y)) => x == y,
        (Yaml::Str(x), Yaml::Str(y)) => x == y,
        _ => false,
    }
}

/// A whole number that an f64 holds exactly.
fn uint_of(v: &Yaml) -> Option<u64> {
    match v {
        Yaml::Num(n) if *n >= 0.0 && n.fract() == 0.0 && *n <= 9_007_199_254_740_992.0 => Some(*n as u64),
        _ => None,
    }
}

/// `s` as a double-quoted YAML scalar on one line. Everything that some YAML
/// reader takes for a line break, and every invisible control, is escaped.
fn quoted(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}') => {
                o.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn is_timestamp(s: &str) -> bool {
    s.len() == 19
        && s.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            10 => b == b'T',
            13 | 16 => b == b':',
            _ => b.is_ascii_digit(),
        })
}

/// `> ` before every line. The quote holds no information about line ends.
fn quote_block(q: &str, eol: &str) -> String {
    let mut o = String::with_capacity(q.len() + 16);
    for l in q.replace("\r\n", "\n").split('\n') {
        o.push('>');
        if !l.is_empty() {
            o.push(' ');
            o.push_str(l);
        }
        o.push_str(eol);
    }
    o
}

fn join_body(quote: Option<&str>, text: &str, eol: &str) -> String {
    let t = text.replace("\r\n", "\n");
    let t = t.trim_matches('\n');
    let mut o = String::new();
    if let Some(q) = quote {
        o.push_str(q);
        if !q.ends_with('\n') {
            o.push_str(eol);
        }
        o.push_str(eol);
    }
    o.push_str(&if eol == "\n" { t.to_string() } else { t.replace('\n', eol) });
    o.push_str(eol);
    o
}

/// `trips/hut.md` -> `[[trips/hut]]`. The extension stays where leaving it out
/// would name another file (`x.MD`, `x.md.md`).
pub fn note_link(path: &str) -> String {
    let p = match path.strip_suffix(".md") {
        Some(stem) if !stem.is_empty() && !stem.to_ascii_lowercase().ends_with(".md") => stem,
        _ => path,
    };
    format!("[[{p}]]")
}

fn unlink(s: &str) -> &str {
    let t = s.trim();
    t.strip_prefix("[[").and_then(|t| t.strip_suffix("]]")).unwrap_or(t)
}

/// The paths a `note` link can mean. What the app wrote is the first one: the
/// whole text is the path, also when the note's name has a `#`. A link another
/// program wrote may carry a heading or an alias, so that reading comes after.
fn link_paths(s: &str) -> Vec<String> {
    let whole = unlink(s).trim_start_matches('/');
    let mut out: Vec<String> = Vec::new();
    let no_alias = whole.split('|').next().unwrap_or("").trim();
    let no_head = no_alias.split('#').next().unwrap_or("").trim();
    for p in [whole, no_alias, no_head] {
        if p.is_empty() {
            continue;
        }
        let p = if p.to_ascii_lowercase().ends_with(".md") { p.to_string() } else { format!("{p}.md") };
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

#[cfg(test)]
#[path = "file_tests.rs"]
mod tests;
