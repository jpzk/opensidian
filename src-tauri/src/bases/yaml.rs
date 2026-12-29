// SPDX-License-Identifier: GPL-3.0-or-later
/* bases/yaml.rs — our own YAML 1.2 (core schema) subset parser with positions
   (SPEC §4.2, BASES-FMT-1/2/7/62..66). Used for .base files and note frontmatter.

   Dialect: block + flow mappings/sequences, plain / '' / "" / | / > scalars,
   comments, anchors + aliases (resolved on read), tags (!!str/!!int/... honoured,
   unknown local tags give the scalar as a string), %directives, `---` / `...`
   markers; a second document is an error. 1.2 core schema: yes/no/on/off are
   strings, `<<` is a plain key. CRLF is normalised to LF before lexing, a UTF-8
   BOM is skipped; a lone CR is NOT a line break (the file then fails like the
   reference app does).

   Safety: input size cap, nesting depth cap (DEPTH_MAX, error banner instead of
   stack exhaustion), alias expansion budget (no billion laughs). Every error
   carries a 1-based line/column inside the input. The parser never panics:
   every index is bounds-checked (tests::bases_yaml_* and the fuzz smoke test). */

use std::collections::HashMap;

/// Maximum nesting of collections (block + flow). Must be >= 256 (BASES-FMT-66).
pub const DEPTH_MAX: usize = 256;
/// Maximum input size in bytes.
pub const SIZE_MAX: usize = 16 * 1024 * 1024;
/// Maximum number of nodes produced (including alias expansion).
pub const NODES_MAX: usize = 2_000_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Yaml {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Seq(Vec<Node>),
    Map(Vec<(Node, Node)>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style { Plain, Single, Double, Literal, Folded, Flow, Block }

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub v: Yaml,
    /// 1-based position of the node's first character.
    pub line: u32,
    pub col: u32,
    pub style: Style,
}

impl Node {
    pub fn get(&self, key: &str) -> Option<&Node> {
        match &self.v {
            Yaml::Map(m) => m.iter().find(|(k, _)| k.key_text() == key).map(|(_, v)| v),
            _ => None,
        }
    }
    /// Text of a scalar used as a mapping key.
    pub fn key_text(&self) -> String {
        match &self.v {
            Yaml::Null => String::new(),
            Yaml::Bool(b) => b.to_string(),
            Yaml::Num(n) => crate::bases::jsnum::fmt_num(*n),
            Yaml::Str(s) => s.clone(),
            Yaml::Seq(_) | Yaml::Map(_) => format!("{:?}", self.v),
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        if let Yaml::Str(s) = &self.v { Some(s) } else { None }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct YamlError {
    pub msg: String,
    pub line: u32,
    pub col: u32,
    /// Whether the banner shows ` at line L, column C`.
    pub show_pos: bool,
}

impl std::fmt::Display for YamlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.show_pos { write!(f, "{} at line {}, column {}", self.msg, self.line, self.col) } else { f.write_str(&self.msg) }
    }
}

type R<T> = Result<T, YamlError>;

/// Parse one YAML document. `Ok(None)` = no document at all (empty / comment-only
/// stream); a document whose root is null is returned as a Null node.
pub fn parse(src: &str) -> R<Option<Node>> {
    if src.len() > SIZE_MAX {
        return Err(YamlError { msg: format!("file too large ({} bytes, limit {})", src.len(), SIZE_MAX), line: 1, col: 1, show_pos: true });
    }
    let s = src.strip_prefix('\u{feff}').unwrap_or(src);
    let norm: Vec<char> = s.replace("\r\n", "\n").chars().collect();
    // FMT-64: CRLF is normalised, but a lone CR is not a line break. A `key:`
    // followed by a lone CR starts a same-line value that holds the rest of the
    // "lines" → the reference error for CR-only files, reported where it is.
    if let Some(k) = (1..norm.len()).find(|&k| norm[k] == '\r' && norm[k - 1] == ':') {
        let line = 1 + norm[..k].iter().filter(|&&c| c == '\n').count();
        let col = k - norm[..k].iter().rposition(|&c| c == '\n').map(|x| x + 1).unwrap_or(0) + 1;
        return Err(YamlError { msg: "Nested mappings are not allowed in compact mappings".into(), line: line as u32, col: col as u32, show_pos: true });
    }
    let mut p = P::new(norm);
    p.stream()
}

struct P {
    c: Vec<char>,
    i: usize,
    line_starts: Vec<usize>,
    anchors: HashMap<String, Node>,
    nodes: usize,
    depth: usize,
}

fn is_ws(c: char) -> bool { c == ' ' || c == '\t' }
fn is_flow_ind(c: char) -> bool { matches!(c, ',' | '[' | ']' | '{' | '}') }

impl P {
    fn new(c: Vec<char>) -> P {
        let mut line_starts = vec![0];
        for (k, ch) in c.iter().enumerate() {
            if *ch == '\n' { line_starts.push(k + 1); }
        }
        P { c, i: 0, line_starts, anchors: HashMap::new(), nodes: 0, depth: 0 }
    }
    fn at(&self, k: usize) -> Option<char> { self.c.get(k).copied() }
    fn cur(&self) -> Option<char> { self.at(self.i) }
    fn pos(&self, k: usize) -> (u32, u32) {
        let li = match self.line_starts.binary_search(&k) { Ok(x) => x, Err(x) => x.saturating_sub(1) };
        let start = self.line_starts.get(li).copied().unwrap_or(0);
        ((li + 1) as u32, (k.saturating_sub(start) + 1) as u32)
    }
    fn err<T>(&self, k: usize, msg: impl Into<String>) -> R<T> {
        let k = k.min(self.c.len());
        let (line, col) = self.pos(k);
        Err(YamlError { msg: msg.into(), line, col, show_pos: true })
    }
    fn err_nopos<T>(&self, k: usize, msg: impl Into<String>) -> R<T> {
        let k = k.min(self.c.len());
        let (line, col) = self.pos(k);
        Err(YamlError { msg: msg.into(), line, col, show_pos: false })
    }
    fn mk(&mut self, k: usize, v: Yaml, style: Style) -> R<Node> {
        self.nodes += 1;
        if self.nodes > NODES_MAX { return self.err(k, "Document too large (node limit)"); }
        let (line, col) = self.pos(k);
        Ok(Node { v, line, col, style })
    }
    fn enter(&mut self, k: usize) -> R<()> {
        self.depth += 1;
        if self.depth > DEPTH_MAX { return self.err(k, format!("Maximum nesting depth {} exceeded", DEPTH_MAX)); }
        Ok(())
    }
    fn leave(&mut self) { self.depth = self.depth.saturating_sub(1); }

    fn line_start(&self, k: usize) -> usize {
        let li = match self.line_starts.binary_search(&k) { Ok(x) => x, Err(x) => x.saturating_sub(1) };
        self.line_starts.get(li).copied().unwrap_or(0)
    }
    fn col0(&self, k: usize) -> usize { k - self.line_start(k) }
    fn line_end(&self, k: usize) -> usize {
        let mut j = k;
        while j < self.c.len() && self.c[j] != '\n' { j += 1; }
        j
    }
    /// Skip spaces/tabs on the current line.
    fn skip_sp(&mut self) { while matches!(self.cur(), Some(c) if is_ws(c)) { self.i += 1; } }
    /// At a comment start (`#` at line start or after whitespace)?
    fn at_comment(&self) -> bool {
        self.cur() == Some('#') && (self.i == 0 || matches!(self.at(self.i - 1), Some(c) if is_ws(c) || c == '\n'))
    }
    /// Skip whitespace, comments and line breaks. Leaves the cursor on the next
    /// content character (or EOF). Returns true when a line break was crossed.
    fn skip_space_lines(&mut self) -> bool {
        let mut crossed = false;
        loop {
            self.skip_sp();
            if self.at_comment() { self.i = self.line_end(self.i); }
            if self.cur() == Some('\n') { self.i += 1; crossed = true; continue; }
            return crossed;
        }
    }
    /// Check the indentation of the line holding `k` (the first content char):
    /// tabs before it are an error in block context.
    fn check_indent_tabs(&self, k: usize) -> R<()> {
        let ls = self.line_start(k);
        for j in ls..k {
            if self.c[j] == '\t' { return self.err(j, "Tabs are not allowed as indentation"); }
        }
        Ok(())
    }
    fn at_doc_marker(&self, k: usize, m: char) -> bool {
        self.col0(k) == 0 && self.at(k) == Some(m) && self.at(k + 1) == Some(m) && self.at(k + 2) == Some(m)
            && matches!(self.at(k + 3), None | Some(' ') | Some('\t') | Some('\n'))
    }

    fn stream(&mut self) -> R<Option<Node>> {
        // directives
        let mut saw_directive = false;
        loop {
            self.skip_space_lines();
            if self.cur() == Some('%') && self.col0(self.i) == 0 { self.i = self.line_end(self.i); saw_directive = true; continue; }
            break;
        }
        let mut explicit = false;
        if self.at_doc_marker(self.i, '-') { self.i += 3; explicit = true; }
        else if saw_directive { return self.err(self.i, "Missing directives-end indicator line"); }
        self.skip_space_lines();
        let node = if self.cur().is_none() || self.at_doc_marker(self.i, '.') || self.at_doc_marker(self.i, '-') {
            if explicit || self.at_doc_marker(self.i, '.') { Some(self.mk(self.i, Yaml::Null, Style::Plain)?) } else { None }
        } else {
            let k = self.i;
            self.check_indent_tabs(k)?;
            Some(self.block_node(-1, false)?)
        };
        self.skip_space_lines();
        if self.at_doc_marker(self.i, '.') {
            self.i += 3;
            self.skip_space_lines();
        }
        if self.cur().is_some() {
            if self.at_doc_marker(self.i, '-') || node.is_some() && self.at_doc_marker(self.i, '.') {
                return self.err(self.i, "Source contains multiple documents; please use YAML.parseAllDocuments()");
            }
            return self.err(self.i, "Unexpected content after the document end");
        }
        Ok(node)
    }

    /// Does the content starting at `k` look like an implicit block mapping key
    /// (`key:` followed by space/EOL on the same line)? Returns the index of the ':'.
    fn find_key_colon(&self, k: usize) -> Option<usize> {
        let end = self.line_end(k);
        let mut j = k;
        match self.at(k) {
            Some('"') | Some('\'') => {
                let q = self.c[k];
                j = k + 1;
                while j < end {
                    if q == '"' && self.c[j] == '\\' { j += 2; continue; }
                    if self.c[j] == q {
                        if q == '\'' && self.at(j + 1) == Some('\'') { j += 2; continue; }
                        break;
                    }
                    j += 1;
                }
                if j >= end { return None; }
                j += 1;
                while j < end && is_ws(self.c[j]) { j += 1; }
                if j < end && self.c[j] == ':' && (j + 1 >= end || matches!(self.at(j + 1), Some(c) if is_ws(c) || c == '\n')) { return Some(j); }
                return None;
            }
            Some('[') | Some('{') => return None,
            _ => {}
        }
        while j < end {
            let c = self.c[j];
            if c == '#' && j > k && is_ws(self.c[j - 1]) { return None; }
            if c == ':' && (j + 1 >= end || matches!(self.at(j + 1), Some(n) if is_ws(n) || n == '\n')) { return Some(j); }
            j += 1;
        }
        None
    }

    fn is_seq_entry(&self, k: usize) -> bool {
        self.at(k) == Some('-') && matches!(self.at(k + 1), None | Some(' ') | Some('\t') | Some('\n'))
    }

    /// Parse a block node whose first content char is at the cursor.
    /// `parent` = indentation column (0-based) of the enclosing collection, -1 at root.
    /// `inline` = the node starts mid-line (after `- ` of a sequence entry).
    fn block_node(&mut self, parent: i64, inline: bool) -> R<Node> {
        let k = self.i;
        let col = self.col0(k) as i64;
        // properties (anchor / tag) before a block collection
        if matches!(self.cur(), Some('&') | Some('!')) {
            let save = self.i;
            let (anchor, tag) = self.props()?;
            self.skip_sp();
            if self.at_comment() || self.cur() == Some('\n') || self.cur().is_none() {
                // properties alone on the line: the node follows on the next lines
                self.skip_space_lines();
                let n = if self.cur().is_some() && (self.col0(self.i) as i64) > parent {
                    self.check_indent_tabs(self.i)?;
                    self.block_node(parent, false)?
                } else { self.mk(save, Yaml::Null, Style::Plain)? };
                let n = self.apply_tag(n, tag.as_deref(), save)?;
                if let Some(a) = anchor { self.anchors.insert(a, n.clone()); }
                return Ok(n);
            }
            let inner_k = self.i;
            let n = if self.is_seq_entry(inner_k) || self.find_key_colon(inner_k).is_some() {
                self.block_node(parent, true)?
            } else {
                self.inline_value(parent, inner_k)?
            };
            let n = self.apply_tag(n, tag.as_deref(), save)?;
            if let Some(a) = anchor { self.anchors.insert(a, n.clone()); }
            return Ok(n);
        }
        if self.is_seq_entry(k) { return self.block_seq(col); }
        if self.find_key_colon(k).is_some() { return self.block_map(col); }
        let _ = inline;
        self.inline_value(parent, k)
    }

    fn props(&mut self) -> R<(Option<String>, Option<String>)> {
        let mut anchor = None;
        let mut tag = None;
        loop {
            match self.cur() {
                Some('&') => {
                    let s = self.i + 1;
                    let mut j = s;
                    while let Some(c) = self.at(j) { if c.is_whitespace() || is_flow_ind(c) { break; } j += 1; }
                    if j == s { return self.err(self.i, "Anchor name is empty"); }
                    anchor = Some(self.c[s..j].iter().collect());
                    self.i = j;
                }
                Some('!') => {
                    let s = self.i;
                    let mut j = s;
                    while let Some(c) = self.at(j) { if c.is_whitespace() || is_flow_ind(c) { break; } j += 1; }
                    tag = Some(self.c[s..j].iter().collect());
                    self.i = j;
                }
                _ => return Ok((anchor, tag)),
            }
            self.skip_sp();
        }
    }

    fn apply_tag(&mut self, n: Node, tag: Option<&str>, k: usize) -> R<Node> {
        let Some(t) = tag else { return Ok(n) };
        let raw_text = |n: &Node| -> Option<String> {
            match &n.v {
                Yaml::Null => Some(String::new()),
                Yaml::Bool(b) => Some(b.to_string()),
                Yaml::Num(x) => Some(crate::bases::jsnum::fmt_num(*x)),
                Yaml::Str(s) => Some(s.clone()),
                _ => None,
            }
        };
        let mut n = n;
        match t {
            "!!str" | "tag:yaml.org,2002:str" => { if let Some(s) = raw_text(&n) { n.v = Yaml::Str(s); } }
            "!!int" | "!!float" => {
                if let Some(s) = raw_text(&n) {
                    match resolve_plain(&s) { Yaml::Num(x) => n.v = Yaml::Num(x), _ => return self.err(k, format!("Invalid value for tag {t}")) }
                }
            }
            "!!bool" => { if let Some(s) = raw_text(&n) { match resolve_plain(&s) { Yaml::Bool(b) => n.v = Yaml::Bool(b), _ => return self.err(k, format!("Invalid value for tag {t}")) } } }
            "!!null" => { if raw_text(&n).is_some() { n.v = Yaml::Null; } }
            "!!map" | "!!seq" | "!" => {}
            _ => {
                // unknown tag: a scalar is kept as its string form (BASES-FMT-65)
                if let Some(s) = raw_text(&n) { n.v = Yaml::Str(s); }
            }
        }
        Ok(n)
    }

    fn block_seq(&mut self, col: i64) -> R<Node> {
        let start = self.i;
        self.enter(start)?;
        let mut items = Vec::new();
        loop {
            // at '-'
            let dash = self.i;
            self.i += 1;
            self.skip_sp();
            let item = if self.at_comment() || self.cur() == Some('\n') || self.cur().is_none() {
                self.skip_space_lines();
                if self.cur().is_some() && (self.col0(self.i) as i64) > col && !self.at_doc_marker(self.i, '-') && !self.at_doc_marker(self.i, '.') {
                    self.check_indent_tabs(self.i)?;
                    self.block_node(col, false)?
                } else { self.mk(dash, Yaml::Null, Style::Plain)? }
            } else {
                self.block_node(col, true)?
            };
            items.push(item);
            self.skip_space_lines();
            let Some(_) = self.cur() else { break };
            if self.at_doc_marker(self.i, '-') || self.at_doc_marker(self.i, '.') { break; }
            let c2 = self.col0(self.i) as i64;
            if c2 < col { break; }
            self.check_indent_tabs(self.i)?;
            if c2 > col { self.leave(); return self.err(self.i, "All collection items must start at the same column"); }
            if !self.is_seq_entry(self.i) { break; }
        }
        self.leave();
        self.mk(start, Yaml::Seq(items), Style::Block)
    }

    fn block_map(&mut self, col: i64) -> R<Node> {
        let start = self.i;
        self.enter(start)?;
        let mut entries: Vec<(Node, Node)> = Vec::new();
        loop {
            let kpos = self.i;
            let Some(colon) = self.find_key_colon(kpos) else {
                // a key without ':' on its line: multi-line implicit key or junk
                let mut j = self.line_end(kpos);
                let mut saw_colon = false;
                while j < self.c.len() {
                    j += 1;
                    let e = self.line_end(j);
                    let line: String = self.c[j.min(e)..e].iter().collect();
                    let t = line.trim_start();
                    if t.is_empty() || t.starts_with('#') { j = e; continue; }
                    if (line.len() - t.len()) as i64 <= col { break; }
                    if line.contains(": ") || line.trim_end().ends_with(':') { saw_colon = true; }
                    break;
                }
                self.leave();
                if saw_colon { return self.err(kpos, "Implicit keys need to be on a single line"); }
                return self.err(kpos, "Implicit map keys need to be followed by map values");
            };
            let key = self.key_scalar(kpos, colon)?;
            let kt = key.key_text();
            if entries.iter().any(|(k, _)| k.key_text() == kt && !matches!(k.v, Yaml::Seq(_) | Yaml::Map(_))) {
                self.leave();
                return self.err(kpos, "Map keys must be unique");
            }
            self.i = colon + 1;
            self.skip_sp();
            let val = if self.at_comment() || self.cur() == Some('\n') || self.cur().is_none() {
                let vpos = self.i;
                self.skip_space_lines();
                if self.cur().is_some() && !self.at_doc_marker(self.i, '-') && !self.at_doc_marker(self.i, '.')
                    && ((self.col0(self.i) as i64) > col || ((self.col0(self.i) as i64) == col && self.is_seq_entry(self.i)))
                {
                    self.check_indent_tabs(self.i)?;
                    let c2 = self.col0(self.i) as i64;
                    if c2 == col { self.block_seq(col)? } else { self.block_node(col, false)? }
                } else { self.mk(vpos, Yaml::Null, Style::Plain)? }
            } else {
                self.block_node_after_key(col)?
            };
            entries.push((key, val));
            self.skip_space_lines();
            let Some(_) = self.cur() else { break };
            if self.at_doc_marker(self.i, '-') || self.at_doc_marker(self.i, '.') { break; }
            let c2 = self.col0(self.i) as i64;
            if c2 < col { break; }
            self.check_indent_tabs(self.i)?;
            if c2 > col { self.leave(); return self.err(self.i, "All mapping items must start at the same column"); }
            if self.is_seq_entry(self.i) { break; }
        }
        self.leave();
        self.mk(start, Yaml::Map(entries), Style::Block)
    }

    /// Value on the same line as its key.
    fn block_node_after_key(&mut self, col: i64) -> R<Node> {
        let k = self.i;
        if matches!(self.cur(), Some('&') | Some('!')) {
            let (anchor, tag) = self.props()?;
            self.skip_sp();
            let n = if self.at_comment() || self.cur() == Some('\n') || self.cur().is_none() {
                self.skip_space_lines();
                if self.cur().is_some() && ((self.col0(self.i) as i64) > col || ((self.col0(self.i) as i64) == col && self.is_seq_entry(self.i))) {
                    self.check_indent_tabs(self.i)?;
                    if (self.col0(self.i) as i64) == col { self.block_seq(col)? } else { self.block_node(col, false)? }
                } else { self.mk(k, Yaml::Null, Style::Plain)? }
            } else {
                let vk = self.i;
                self.inline_value(col, vk)?
            };
            let n = self.apply_tag(n, tag.as_deref(), k)?;
            if let Some(a) = anchor { self.anchors.insert(a, n.clone()); }
            return Ok(n);
        }
        self.inline_value(col, k)
    }

    fn key_scalar(&mut self, kpos: usize, colon: usize) -> R<Node> {
        match self.at(kpos) {
            Some('"') | Some('\'') => {
                self.i = kpos;
                let n = self.quoted(-1)?;
                Ok(n)
            }
            Some('@') | Some('`') => self.err(kpos, format!("Plain value cannot start with reserved character {}", self.c[kpos])),
            _ => {
                let mut e = colon;
                while e > kpos && is_ws(self.c[e - 1]) { e -= 1; }
                let s: String = self.c[kpos..e].iter().collect();
                if s.starts_with('*') {
                    let name = &s[1..];
                    return match self.anchors.get(name) { Some(n) => Ok(n.clone()), None => self.err_nopos(kpos, format!("Unresolved alias (the anchor must be set before the alias): {name}")) };
                }
                let v = resolve_plain(&s);
                self.mk(kpos, v, Style::Plain)
            }
        }
    }

    /// A scalar / flow / alias value starting mid-line at `k` (or at a line start
    /// for scalars on their own line). `parent` = enclosing block indentation.
    fn inline_value(&mut self, parent: i64, k: usize) -> R<Node> {
        self.i = k;
        let n = match self.cur() {
            None => return self.mk(k, Yaml::Null, Style::Plain),
            Some('[') | Some('{') => {
                let n = self.flow_node(parent)?;
                self.trailing(k, false)?;
                n
            }
            Some('"') | Some('\'') => {
                let n = self.quoted(parent)?;
                self.trailing(k, true)?;
                n
            }
            Some('|') | Some('>') => self.block_scalar(parent)?,
            Some('*') => {
                let n = self.alias()?;
                self.trailing(k, false)?;
                n
            }
            Some(c @ ('@' | '`')) => return self.err(k, format!("Plain value cannot start with reserved character {c}")),
            Some('&') | Some('!') => {
                let (anchor, tag) = self.props()?;
                self.skip_sp();
                let vk = self.i;
                let n = if self.at_comment() || self.cur() == Some('\n') || self.cur().is_none() { self.mk(vk, Yaml::Null, Style::Plain)? } else { self.inline_value(parent, vk)? };
                let n = self.apply_tag(n, tag.as_deref(), k)?;
                if let Some(a) = anchor { self.anchors.insert(a, n.clone()); }
                n
            }
            Some(_) => self.plain_block(parent, k)?,
        };
        Ok(n)
    }

    /// After a complete flow/quoted/alias node on a line, only a comment may follow.
    fn trailing(&mut self, vstart: usize, after_quote: bool) -> R<()> {
        let save = self.i;
        self.skip_sp();
        if self.at_comment() || self.cur() == Some('\n') || self.cur().is_none() { return Ok(()); }
        let t = self.i;
        let e = self.line_end(t);
        let rest: String = self.c[t..e].iter().collect();
        if self.cur() == Some(':') && matches!(self.at(t + 1), None | Some(' ') | Some('\t') | Some('\n')) || rest.contains(": ") || rest.ends_with(':') {
            let _ = after_quote;
            return self.err(vstart, "Nested mappings are not allowed in compact mappings");
        }
        let _ = save;
        self.err(t, "Unexpected scalar at node end")
    }

    fn alias(&mut self) -> R<Node> {
        let k = self.i;
        let s = k + 1;
        let mut j = s;
        while let Some(c) = self.at(j) { if c.is_whitespace() || is_flow_ind(c) { break; } j += 1; }
        let name: String = self.c[s..j].iter().collect();
        self.i = j;
        match self.anchors.get(&name) {
            Some(n) => {
                let cnt = count_nodes(n);
                self.nodes += cnt;
                if self.nodes > NODES_MAX { return self.err(k, "Document too large (alias expansion limit)"); }
                let mut n = n.clone();
                let (l, c) = self.pos(k);
                n.line = l;
                n.col = c;
                Ok(n)
            }
            None => self.err_nopos(k, format!("Unresolved alias (the anchor must be set before the alias): {name}")),
        }
    }

    /// Plain scalar in block context; may continue on more-indented lines.
    fn plain_block(&mut self, parent: i64, k: usize) -> R<Node> {
        let mut parts: Vec<String> = Vec::new();
        let mut blank_run = 0usize;
        let mut j = k;
        let mut first = true;
        loop {
            let e = self.line_end(j);
            // scan one line segment
            let mut x = j;
            let mut stop = e;
            while x < e {
                let c = self.c[x];
                if c == '#' && x > j && is_ws(self.c[x - 1]) { stop = x; break; }
                if c == ':' && (x + 1 >= e || is_ws(self.c[x + 1])) {
                    return self.err(k, "Nested mappings are not allowed in compact mappings");
                }
                x += 1;
            }
            let seg: String = self.c[j..stop].iter().collect::<String>().trim_end_matches([' ', '\t']).to_string();
            if first { parts.push(seg); first = false; } else {
                if blank_run > 0 { for _ in 0..blank_run { parts.push("\n".into()); } } else { parts.push(" ".into()); }
                parts.push(seg);
            }
            self.i = stop;
            if stop < e { self.i = e; break; } // comment ends the scalar
            // continuation lines: indentation > parent, not a comment, not a marker
            let mut y = e;
            blank_run = 0;
            let mut next = None;
            while y < self.c.len() {
                y += 1; // past '\n'
                let le = self.line_end(y);
                let mut z = y;
                while z < le && is_ws(self.c[z]) { z += 1; }
                if z == le { blank_run += 1; y = le; continue; }
                let ind = (z - y) as i64;
                if ind <= parent || self.c[z] == '#' || self.at_doc_marker(z, '-') || self.at_doc_marker(z, '.') { break; }
                // a continuation that is itself a key or seq entry at a block level ends here
                next = Some(z);
                break;
            }
            match next {
                Some(z) => { j = z; }
                None => break,
            }
        }
        let s: String = parts.concat();
        let v = resolve_plain(&s);
        self.mk(k, v, Style::Plain)
    }

    fn quoted(&mut self, parent: i64) -> R<Node> {
        let k = self.i;
        let q = self.c[k];
        let _ = parent;
        let mut out = String::new();
        let mut j = k + 1;
        loop {
            let Some(c) = self.at(j) else { return self.err(self.c.len(), format!("Missing closing {q}quote")) };
            if c == q {
                if q == '\'' && self.at(j + 1) == Some('\'') { out.push('\''); j += 2; continue; }
                j += 1;
                break;
            }
            if c == '\\' && q == '"' {
                let Some(e) = self.at(j + 1) else { return self.err(self.c.len(), format!("Missing closing {q}quote")) };
                j += 2;
                match e {
                    '0' => out.push('\0'), 'a' => out.push('\u{7}'), 'b' => out.push('\u{8}'), 't' | '\t' => out.push('\t'),
                    'n' => out.push('\n'), 'v' => out.push('\u{b}'), 'f' => out.push('\u{c}'), 'r' => out.push('\r'),
                    'e' => out.push('\u{1b}'), ' ' => out.push(' '), '"' => out.push('"'), '/' => out.push('/'),
                    '\\' => out.push('\\'), 'N' => out.push('\u{85}'), '_' => out.push('\u{a0}'), 'L' => out.push('\u{2028}'),
                    'P' => out.push('\u{2029}'),
                    'x' | 'u' | 'U' => {
                        let n = match e { 'x' => 2, 'u' => 4, _ => 8 };
                        let hex: String = (0..n).filter_map(|d| self.at(j + d)).collect();
                        let cp = if hex.len() == n { u32::from_str_radix(&hex, 16).ok() } else { None };
                        match cp.and_then(char::from_u32) {
                            Some(ch) => out.push(ch),
                            None => { out.push('\u{fffd}'); }
                        }
                        j += hex.len();
                    }
                    '\n' => {
                        // escaped line break: join, skip leading whitespace of next line
                        while matches!(self.at(j), Some(c) if is_ws(c)) { j += 1; }
                    }
                    other => return self.err(j - 2, format!("Invalid escape sequence \\{other}")),
                }
                continue;
            }
            if c == '\n' {
                // line folding: trailing ws of this line dropped, leading ws of next dropped
                while out.ends_with([' ', '\t']) { out.pop(); }
                let mut breaks = 0;
                while let Some(c2) = self.at(j) {
                    if c2 == '\n' { breaks += 1; j += 1; while matches!(self.at(j), Some(c3) if is_ws(c3)) { j += 1; } } else { break; }
                }
                if self.at(j).is_none() { return self.err(self.c.len(), format!("Missing closing {q}quote")); }
                if breaks <= 1 { out.push(' '); } else { for _ in 1..breaks { out.push('\n'); } }
                continue;
            }
            out.push(c);
            j += 1;
        }
        self.i = j;
        self.mk(k, Yaml::Str(out), if q == '"' { Style::Double } else { Style::Single })
    }

    fn block_scalar(&mut self, parent: i64) -> R<Node> {
        let k = self.i;
        let literal = self.c[k] == '|';
        let mut j = k + 1;
        let mut chomp = 'c';
        let mut explicit: Option<usize> = None;
        for _ in 0..2 {
            match self.at(j) {
                Some('-') => { chomp = '-'; j += 1; }
                Some('+') => { chomp = '+'; j += 1; }
                Some(d @ '1'..='9') => { explicit = Some(d as usize - '0' as usize); j += 1; }
                _ => {}
            }
        }
        self.i = j;
        self.skip_sp();
        if self.at_comment() { self.i = self.line_end(self.i); }
        if !matches!(self.cur(), None | Some('\n')) { return self.err(self.i, "Unexpected characters after block scalar header"); }
        // collect lines
        let base: i64 = parent.max(-1);
        let mut lines: Vec<(usize, usize)> = Vec::new(); // (start, end) of each raw line
        let mut y = self.i;
        let mut indent: Option<usize> = explicit.map(|e| (base + e as i64).max(0) as usize);
        while y < self.c.len() {
            y += 1; // past the line break
            if y >= self.c.len() { break; }
            let le = self.line_end(y);
            let mut z = y;
            while z < le && self.c[z] == ' ' { z += 1; }
            let ind = z - y;
            if z == le {
                lines.push((y, le));
                y = le;
                continue;
            }
            match indent {
                None => {
                    if (ind as i64) <= base { break; }
                    indent = Some(ind);
                }
                Some(n) => { if ind < n { break; } }
            }
            if self.at_doc_marker(y, '-') || self.at_doc_marker(y, '.') { break; }
            lines.push((y, le));
            y = le;
        }
        // drop trailing lines that belong after the scalar (kept only for chomping)
        let n = indent.unwrap_or(0);
        let mut body: Vec<String> = Vec::new();
        for (s, e) in &lines {
            let s2 = (*s + n).min(*e);
            body.push(self.c[s2..*e].iter().collect());
        }
        // trailing blank lines
        let mut trail = 0;
        while body.last().is_some_and(|l| l.trim().is_empty()) {
            body.pop();
            trail += 1;
        }
        let mut text = if literal { body.join("\n") } else { fold_empty(&body) };
        if !body.is_empty() {
            match chomp {
                '-' => {}
                '+' => { text.push('\n'); for _ in 0..trail { text.push('\n'); } }
                _ => text.push('\n'),
            }
        } else if chomp == '+' { for _ in 0..trail { text.push('\n'); } }
        // cursor: end of the last consumed line (content or blank)
        let last = lines.last().map(|&(_, e)| e).unwrap_or(self.i);
        self.i = last;
        self.mk(k, Yaml::Str(text), if literal { Style::Literal } else { Style::Folded })
    }

    // ---------- flow ----------
    fn flow_skip(&mut self) -> R<()> {
        loop {
            match self.cur() {
                Some(' ') | Some('\t') | Some('\n') => self.i += 1,
                Some('#') if self.i == 0 || matches!(self.at(self.i - 1), Some(c) if c.is_whitespace()) => { self.i = self.line_end(self.i); }
                _ => return Ok(()),
            }
        }
    }

    fn flow_node(&mut self, parent: i64) -> R<Node> {
        let k = self.i;
        match self.cur() {
            Some('[') => {
                self.enter(k)?;
                self.i += 1;
                let mut items = Vec::new();
                loop {
                    self.flow_skip()?;
                    match self.cur() {
                        None => { self.leave(); return self.err(self.c.len(), "Missing closing ]"); }
                        Some(']') => { self.i += 1; break; }
                        Some(',') => { self.leave(); return self.err(self.i, "Unexpected , in flow sequence"); }
                        _ => {}
                    }
                    let ek = self.i;
                    let item = self.flow_item(parent)?;
                    self.flow_skip()?;
                    // single-pair mapping inside a sequence
                    let item = if self.cur() == Some(':') && matches!(self.at(self.i + 1), None | Some(' ') | Some('\t') | Some('\n') | Some(',') | Some(']') | Some('}')) {
                        self.i += 1;
                        self.flow_skip()?;
                        let v = if matches!(self.cur(), Some(',') | Some(']')) { self.mk(self.i, Yaml::Null, Style::Plain)? } else { self.flow_value_after_colon(parent)? };
                        self.mk(ek, Yaml::Map(vec![(item, v)]), Style::Flow)?
                    } else { item };
                    items.push(item);
                    self.flow_skip()?;
                    match self.cur() {
                        Some(',') => { self.i += 1; }
                        Some(']') => { self.i += 1; break; }
                        None => { self.leave(); return self.err(self.c.len(), "Missing closing ]"); }
                        _ => { self.leave(); return self.err(self.i, "Missing , between flow sequence items"); }
                    }
                }
                self.leave();
                self.mk(k, Yaml::Seq(items), Style::Flow)
            }
            Some('{') => {
                self.enter(k)?;
                self.i += 1;
                let mut entries: Vec<(Node, Node)> = Vec::new();
                loop {
                    self.flow_skip()?;
                    match self.cur() {
                        None => { self.leave(); return self.err(self.c.len(), "Missing closing }"); }
                        Some('}') => { self.i += 1; break; }
                        Some(',') => { self.leave(); return self.err(self.i, "Unexpected , in flow mapping"); }
                        _ => {}
                    }
                    let kk = self.i;
                    let key = self.flow_item(parent)?;
                    self.flow_skip()?;
                    let val = if self.cur() == Some(':') {
                        self.i += 1;
                        self.flow_skip()?;
                        if matches!(self.cur(), Some(',') | Some('}')) { self.mk(self.i, Yaml::Null, Style::Plain)? } else { self.flow_value_after_colon(parent)? }
                    } else { self.mk(self.i, Yaml::Null, Style::Plain)? };
                    let kt = key.key_text();
                    if entries.iter().any(|(k2, _)| k2.key_text() == kt) { self.leave(); return self.err(kk, "Map keys must be unique"); }
                    entries.push((key, val));
                    self.flow_skip()?;
                    match self.cur() {
                        Some(',') => { self.i += 1; }
                        Some('}') => { self.i += 1; break; }
                        None => { self.leave(); return self.err(self.c.len(), "Missing closing }"); }
                        _ => { self.leave(); return self.err(self.i, "Missing , between flow map items"); }
                    }
                }
                self.leave();
                self.mk(k, Yaml::Map(entries), Style::Flow)
            }
            _ => self.flow_item(parent),
        }
    }

    fn flow_value_after_colon(&mut self, parent: i64) -> R<Node> {
        let vk = self.i;
        let v = self.flow_item(parent)?;
        self.flow_skip()?;
        if self.cur() == Some(':') && matches!(self.at(self.i + 1), None | Some(' ') | Some('\t') | Some('\n')) {
            return self.err(vk, "Nested mappings are not allowed in compact mappings");
        }
        Ok(v)
    }

    fn flow_item(&mut self, parent: i64) -> R<Node> {
        let k = self.i;
        match self.cur() {
            Some('[') | Some('{') => self.flow_node(parent),
            Some('"') | Some('\'') => self.quoted(parent),
            Some('*') => self.alias(),
            Some('&') | Some('!') => {
                let (anchor, tag) = self.props()?;
                self.flow_skip()?;
                let n = if matches!(self.cur(), Some(',') | Some(']') | Some('}') | Some(':')) { self.mk(k, Yaml::Null, Style::Plain)? } else { self.flow_item(parent)? };
                let n = self.apply_tag(n, tag.as_deref(), k)?;
                if let Some(a) = anchor { self.anchors.insert(a, n.clone()); }
                Ok(n)
            }
            Some(c @ ('@' | '`')) => self.err(k, format!("Plain value cannot start with reserved character {c}")),
            Some(_) => {
                // plain scalar in flow context (may span lines)
                let mut out = String::new();
                let mut j = k;
                let mut pending_ws = String::new();
                while let Some(c) = self.at(j) {
                    if is_flow_ind(c) { break; }
                    if c == ':' && matches!(self.at(j + 1), None | Some(' ') | Some('\t') | Some('\n') | Some(',') | Some('[') | Some(']') | Some('{') | Some('}')) { break; }
                    if c == '#' && j > k && matches!(self.at(j - 1), Some(p) if p.is_whitespace()) { break; }
                    if c == ' ' || c == '\t' { pending_ws.push(c); j += 1; continue; }
                    if c == '\n' {
                        // fold
                        pending_ws.clear();
                        let mut breaks = 0;
                        while let Some(c2) = self.at(j) {
                            if c2 == '\n' { breaks += 1; j += 1; } else if is_ws(c2) { j += 1; } else { break; }
                        }
                        if matches!(self.at(j), None) { break; }
                        let nc = self.c[j];
                        if is_flow_ind(nc) || nc == '#' || (nc == ':' && matches!(self.at(j + 1), None | Some(' ') | Some('\t') | Some('\n') | Some(',') | Some(']') | Some('}'))) { break; }
                        if breaks <= 1 { pending_ws.push(' '); } else { for _ in 1..breaks { pending_ws.push('\n'); } }
                        continue;
                    }
                    if !pending_ws.is_empty() { out.push_str(&pending_ws); pending_ws.clear(); }
                    out.push(c);
                    j += 1;
                }
                // do not consume trailing whitespace/newlines beyond the scalar
                let mut end = j;
                while end > k && matches!(self.at(end - 1), Some(c) if c.is_whitespace()) { end -= 1; }
                self.i = end.max(k);
                if out.is_empty() && self.i == k {
                    return self.err(k, "Unexpected character in flow collection");
                }
                let v = resolve_plain(&out);
                self.mk(k, v, Style::Plain)
            }
            None => self.err(k, "Unexpected end of input in flow collection"),
        }
    }
}

/// Folded scalar: empty lines between text lines become line breaks.
fn fold_empty(body: &[String]) -> String {
    let mut out = String::new();
    let mut i = 0;
    let mut prev_text: Option<bool> = None; // Some(more_indented)
    while i < body.len() {
        let l = &body[i];
        if l.is_empty() {
            let mut n = 0;
            while i < body.len() && body[i].is_empty() { n += 1; i += 1; }
            let next_more = body.get(i).map(|l| l.starts_with(' ') || l.starts_with('\t')).unwrap_or(false);
            match prev_text {
                None => { for _ in 0..n { out.push('\n'); } }
                Some(pm) => {
                    if i >= body.len() { for _ in 0..n { out.push('\n'); } }
                    else if pm || next_more { for _ in 0..=n { out.push('\n'); } }
                    else { for _ in 0..n { out.push('\n'); } }
                }
            }
            if i < body.len() {
                out.push_str(&body[i]);
                prev_text = Some(next_more);
                i += 1;
            }
            continue;
        }
        let more = l.starts_with(' ') || l.starts_with('\t');
        if let Some(pm) = prev_text {
            if pm || more { out.push('\n'); } else { out.push(' '); }
        }
        out.push_str(l);
        prev_text = Some(more);
        i += 1;
    }
    out
}

fn count_nodes(n: &Node) -> usize {
    let mut c = 0usize;
    let mut stack: Vec<&Node> = vec![n];
    while let Some(x) = stack.pop() {
        c += 1;
        match &x.v {
            Yaml::Seq(v) => stack.extend(v.iter()),
            Yaml::Map(m) => { for (a, b) in m { stack.push(a); stack.push(b); } }
            _ => {}
        }
    }
    c
}

/// YAML 1.2 core schema resolution of a plain scalar.
pub fn resolve_plain(s: &str) -> Yaml {
    match s {
        "" | "~" | "null" | "Null" | "NULL" => return Yaml::Null,
        "true" | "True" | "TRUE" => return Yaml::Bool(true),
        "false" | "False" | "FALSE" => return Yaml::Bool(false),
        ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF" => return Yaml::Num(f64::INFINITY),
        "-.inf" | "-.Inf" | "-.INF" => return Yaml::Num(f64::NEG_INFINITY),
        ".nan" | ".NaN" | ".NAN" => return Yaml::Num(f64::NAN),
        _ => {}
    }
    let b = s.as_bytes();
    if let Some(h) = s.strip_prefix("0x") {
        if !h.is_empty() && h.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Yaml::Num(u128::from_str_radix(h, 16).map(|v| v as f64).unwrap_or(f64::INFINITY));
        }
    }
    if let Some(o) = s.strip_prefix("0o") {
        if !o.is_empty() && o.bytes().all(|c| (b'0'..=b'7').contains(&c)) {
            return Yaml::Num(u128::from_str_radix(o, 8).map(|v| v as f64).unwrap_or(f64::INFINITY));
        }
    }
    // [-+]? ( \.[0-9]+ | [0-9]+ ( \. [0-9]* )? ) ( [eE] [-+]? [0-9]+ )?
    let mut i = 0;
    if i < b.len() && (b[i] == b'-' || b[i] == b'+') { i += 1; }
    let ds = i;
    while i < b.len() && b[i].is_ascii_digit() { i += 1; }
    let int_digits = i - ds;
    let mut frac_digits = 0;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let fs = i;
        while i < b.len() && b[i].is_ascii_digit() { i += 1; }
        frac_digits = i - fs;
        if int_digits == 0 && frac_digits == 0 { return Yaml::Str(s.to_string()); }
    } else if int_digits == 0 { return Yaml::Str(s.to_string()); }
    if int_digits == 0 && frac_digits == 0 { return Yaml::Str(s.to_string()); }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'-' || b[i] == b'+') { i += 1; }
        let es = i;
        while i < b.len() && b[i].is_ascii_digit() { i += 1; }
        if i == es { return Yaml::Str(s.to_string()); }
    }
    if i != b.len() { return Yaml::Str(s.to_string()); }
    match s.parse::<f64>() { Ok(v) => Yaml::Num(v), Err(_) => Yaml::Str(s.to_string()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Node { parse(s).unwrap_or_else(|e| panic!("{e}")).unwrap() }
    fn e(s: &str) -> YamlError { parse(s).unwrap_err() }

    #[test]
    fn bases_yaml_block_map_seq() {
        let n = p("filters:\n  and:\n    - file.name == \"x\"\n    - a\nviews:\n  - type: table\n    name: V\n    order:\n      - file.name\n");
        let v = n.get("views").unwrap();
        let Yaml::Seq(items) = &v.v else { panic!() };
        assert_eq!(items[0].get("name").unwrap().as_str(), Some("V"));
        let f = n.get("filters").unwrap().get("and").unwrap();
        let Yaml::Seq(fs) = &f.v else { panic!() };
        assert_eq!(fs[0].as_str(), Some("file.name == \"x\""));
    }

    #[test]
    fn bases_yaml_scalars() {
        let n = p("a: 1e3\nb: yes\nc: ~\nd: 'it''s'\ne: \"a\\tb\"\nf: true\ng: 0x10\nh: 2024-01-31\n");
        assert_eq!(n.get("a").unwrap().v, Yaml::Num(1000.0));
        assert_eq!(n.get("b").unwrap().v, Yaml::Str("yes".into()));
        assert_eq!(n.get("c").unwrap().v, Yaml::Null);
        assert_eq!(n.get("d").unwrap().as_str(), Some("it's"));
        assert_eq!(n.get("e").unwrap().as_str(), Some("a\tb"));
        assert_eq!(n.get("f").unwrap().v, Yaml::Bool(true));
        assert_eq!(n.get("g").unwrap().v, Yaml::Num(16.0));
        assert_eq!(n.get("h").unwrap().as_str(), Some("2024-01-31"));
    }

    #[test]
    fn bases_yaml_block_scalars() {
        let n = p("a: |\n  x\n  y\nb: >-\n  one\n  two\n\n  three\nc: x\n");
        assert_eq!(n.get("a").unwrap().as_str(), Some("x\ny\n"));
        assert_eq!(n.get("b").unwrap().as_str(), Some("one two\nthree"));
        assert_eq!(n.get("c").unwrap().as_str(), Some("x"));
    }

    #[test]
    fn bases_yaml_flow() {
        let n = p("obj: {k: 1, s: x}\nlst: [[1, 2], [3]]\nl2: [\"[[fx01]]\", b]\n");
        let o = n.get("obj").unwrap();
        assert_eq!(o.get("k").unwrap().v, Yaml::Num(1.0));
        let Yaml::Seq(l) = &n.get("lst").unwrap().v else { panic!() };
        assert_eq!(l.len(), 2);
        let Yaml::Seq(l2) = &n.get("l2").unwrap().v else { panic!() };
        assert_eq!(l2[0].as_str(), Some("[[fx01]]"));
    }

    #[test]
    fn bases_yaml_errors_positions() {
        let x = e("a: 1\nb: 2\na: 3\n");
        assert_eq!((x.msg.as_str(), x.line, x.col), ("Map keys must be unique", 3, 1));
        let x = e("filters:\n\tand: x\n");
        assert_eq!((x.line, x.col), (2, 1));
        assert!(x.msg.starts_with("Tabs"));
        let x = e("formulas:\n  c: \"x\" + \"a: b\"\n");
        assert_eq!((x.line, x.col), (2, 6));
        let x = e("a:\n  lst2: [1, 2].length\n");
        assert_eq!((x.msg.as_str(), x.line, x.col), ("Unexpected scalar at node end", 2, 15));
        let x = e("a:\n  b: \"x\n");
        assert_eq!((x.line, x.col), (3, 1));
        let x = e("a: 1\n---\nb: 2\n");
        assert_eq!((x.line, x.col), (2, 1));
        assert!(x.msg.starts_with("Source contains multiple documents"));
        let x = e("filters:\r  and:\r    - x\r");
        assert_eq!((x.line, x.col), (1, 9));
        let x = e("a: @x\n");
        assert_eq!((x.line, x.col), (1, 4));
        let x = e("f:\n  a: 1\nformulas\n  dbl: x\n");
        assert_eq!((x.msg.as_str(), x.line, x.col), ("Implicit keys need to be on a single line", 3, 1));
    }

    #[test]
    fn bases_yaml_aliases_tags_bom_crlf() {
        let n = p("\u{feff}a: &x hello\nb: *x\nc: !!str 12\nd: !ok\n<<: m\n");
        assert_eq!(n.get("b").unwrap().as_str(), Some("hello"));
        assert_eq!(n.get("c").unwrap().as_str(), Some("12"));
        assert_eq!(n.get("d").unwrap().as_str(), Some(""));
        assert_eq!(n.get("<<").unwrap().as_str(), Some("m"));
        let n = p("a: 1\r\nb: 2\r\n");
        assert_eq!(n.get("b").unwrap().v, Yaml::Num(2.0));
        let x = e("a: *nothere\n");
        assert!(!x.show_pos);
    }

    #[test]
    fn bases_yaml_depth_cap_no_overflow() {
        let deep = format!("a: {}{}\n", "[".repeat(5000), "]".repeat(5000));
        let x = e(&deep);
        assert!(x.msg.contains("depth"), "{x}");
        let ok = format!("a: {}{}\n", "[".repeat(200), "]".repeat(200));
        assert!(parse(&ok).is_ok());
        let mut s = String::new();
        for d in 0..300 { s.push_str(&" ".repeat(d * 2)); s.push_str("k:\n"); }
        assert!(parse(&s).is_err());
    }

    #[test]
    fn bases_yaml_billion_laughs_bounded() {
        let mut s = String::from("a: &a [x, x, x, x, x, x, x, x, x, x]\n");
        let mut prev = 'a';
        for c in "bcdefghijk".chars() {
            s.push_str(&format!("{c}: &{c} [*{prev}, *{prev}, *{prev}, *{prev}, *{prev}, *{prev}, *{prev}, *{prev}, *{prev}, *{prev}]\n"));
            prev = c;
        }
        assert!(parse(&s).is_err());
    }

    #[test]
    fn bases_yaml_empty_and_null_docs() {
        assert!(parse("").unwrap().is_none());
        assert!(parse("# only a comment\n").unwrap().is_none());
        assert_eq!(parse("~\n").unwrap().unwrap().v, Yaml::Null);
        assert_eq!(parse("{}\n").unwrap().unwrap().v, Yaml::Map(vec![]));
    }
}
