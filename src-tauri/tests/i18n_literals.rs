// SPDX-License-Identifier: GPL-3.0-or-later
//! New text a user can see must go through locales/<lang>/main.ftl. This test reads ui/index.html, ui/style.css, ui/*.js and
//! ui/plugins/**/*.js as source and fails on an English literal that flows straight into a visible place:
//!   - `x.textContent = "…"`, .title .placeholder .ariaLabel .innerText .alt (also inside a ternary or a "a" + b chain)
//!   - setAttribute("title" | "aria-label" | "placeholder" | "alt", "…")
//!   - toasts and element helpers (SAY and BUILD below)
//!   - object keys title: placeholder: ariaLabel: label: why: tip:
//!   - `content: "…"` in style.css and in style strings, outside var(--i18n-…, "…") (ui/i18n.js cssTexts)
//!   - text and title / placeholder / aria-label attributes in HTML, in index.html and in HTML strings, without data-i18n
//! A literal that is the English fallback of a message (`tk("some-id", "Some text")`) is fine when the id is in en.
//! Fix a failure by adding an id to every locale and calling I18N.t("id"). Only a name or an example value belongs in ALLOW.
//! Limit: this is not a type checker. A text that first goes through a variable or an unknown helper is not seen.
//! Uses std only, so it also builds alone: CARGO_MANIFEST_DIR=<repo>/src-tauri rustc --edition 2021 --test <this file>
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Names, example values and signs that are the same in every language.
const ALLOW: &[(&str, &str)] = &[
    // names
    ("ui/index.html", "Opensidian"),
    ("ui/agent.js", "TCP"),
    ("ui/mermaid.js", "Mermaid:"),
    ("ui/plugins/settings.js", "MCP:"),
    // example values, and input that must be typed like this
    ("ui/agent.js", "--header \"Authorization: Bearer"),
    ("ui/agentchat-settings.js", "gpt-4o-mini"),
    ("ui/plugins/canvas-cards.js", "#rrggbb"),
    ("ui/plugins/canvas-edges.js", "#rrggbb"),
    ("ui/props.js", "YYYY-MM-DD"),
    ("ui/props.js", "YYYY-MM-DDTHH:MM"),
    // keys, and a file type tag like PDF
    ("ui/main.js", "Shift+Enter"),
    ("ui/main.js", "Enter"),
    ("ui/main.js", "CANVAS"),
    ("ui/plugins/canvas-cards.js", "OK"),
    // never painted: a font warm-up off screen, inputs of the editor's self-test, a title only the test census reads
    ("ui/editor.js", "Warm up the quick fox 0123456789 *_-[]()"),
    ("ui/editor.js", "text with"),
    ("ui/editor.js", "[!note]"),
    ("ui/plugins/canvas-menus.js", "Enter URL"),
];

/// Files whose old literals wait for the open translation PR #661: the EXACT number that is left. More = a new
/// hardcoded text. Fewer = good, lower the number here. The aim is an empty list.
const PENDING: &[(&str, usize)] = &[
    ("ui/index.html", 6),
    ("ui/keychain.js", 21),
    ("ui/main.js", 25),
    ("ui/plugins/settings.js", 56),
    ("ui/props.js", 16),
];

/// Not part of the window a user reads: plugin API and Node compatibility layers (their texts are errors for plugin
/// code, plugins match on them), test probes, style sheets for the first paint.
const SKIP: &[&str] = &["ui/boot.js"];

const SAY: &[&str] = &["say", "say_", "notice", "Notice", "notify", "toast", "dropSay", "dnErr", "pErr", "setTitle", "setButtonText", "setTooltip", "setPlaceholder", "setErrorMessage", "createTextNode"];
const BUILD: &[&str] = &["el", "btn", "button", "mk", "mkb", "widget", "row", "item", "section", "picker", "dropdown", "prompt", "fact"];
const PROPS: &[&str] = &["textContent", "innerText", "title", "placeholder", "ariaLabel", "alt", "why", "emptyStateText"];
const KEYS: &[&str] = &["title", "placeholder", "ariaLabel", "label", "why", "tip"];
const ATTRS: &[&str] = &["title", "placeholder", "aria-label", "alt"];
const CALLS_WITH_ID: &[&str] = &["t", "tk", "tr", "st", "chT", "hfTx", "tx", "xtx"];

#[derive(Clone, Debug, PartialEq)]
enum T {
    Id(String),
    Str(String),
    P(&'static str),
    Num,
}
type Tok = (T, usize);

struct Lexer {
    s: Vec<char>,
    i: usize,
    line: usize,
}
const OPS: &[&str] = &[
    ">>>=", "===", "!==", "...", "**=", "<<=", ">>=", ">>>", "&&=", "||=", "??=", "=>", "==", "!=", "<=", ">=", "&&", "||", "??", "?.", "++", "--", "+=", "-=", "*=", "/=", "%=", "|=", "&=", "^=", "**", "<<", ">>",
    "{", "}", "(", ")", "[", "]", ";", ",", "<", ">", "+", "-", "*", "/", "%", "&", "|", "^", "!", "~", "?", ":", "=", ".", "@", "#", "\\",
];
impl Lexer {
    fn at(&self, k: usize) -> char {
        self.s.get(self.i + k).copied().unwrap_or('\0')
    }
    fn step(&mut self) -> char {
        let c = self.at(0);
        self.i += 1;
        if c == '\n' {
            self.line += 1;
        }
        c
    }
    /// `inner`: inside a template's ${ }, stops behind its closing brace
    fn run(&mut self, out: &mut Vec<Tok>, inner: bool) {
        let mut depth = 0;
        while self.i < self.s.len() {
            let (c, d, line) = (self.at(0), self.at(1), self.line);
            if c.is_whitespace() {
                self.step();
            } else if c == '/' && d == '/' {
                while self.i < self.s.len() && self.at(0) != '\n' {
                    self.i += 1;
                }
            } else if c == '/' && d == '*' {
                self.i += 2;
                while self.i < self.s.len() && !(self.at(0) == '*' && self.at(1) == '/') {
                    self.step();
                }
                self.i += 2;
            } else if c == '"' || c == '\'' {
                self.step();
                let mut s = String::new();
                while self.i < self.s.len() && self.at(0) != c && self.at(0) != '\n' {
                    self.escaped(&mut s);
                }
                self.step();
                out.push((T::Str(s), line));
            } else if c == '`' {
                self.step();
                let (mut s, mut exprs) = (String::new(), vec![]);
                while self.i < self.s.len() && self.at(0) != '`' {
                    if self.at(0) == '$' && self.at(1) == '{' {
                        self.i += 2;
                        s.push_str("{}");
                        exprs.push((T::P("+"), self.line));
                        exprs.push((T::P("("), self.line));
                        self.run(&mut exprs, true);
                        exprs.push((T::P(")"), self.line));
                    } else {
                        self.escaped(&mut s);
                    }
                }
                self.step();
                out.push((T::Str(s), line));
                out.append(&mut exprs);
            } else if c == '/' && regex_may_start(out.last()) {
                self.step();
                let mut class = false;
                while self.i < self.s.len() && self.at(0) != '\n' {
                    match self.step() {
                        '\\' => self.i += 1,
                        '[' => class = true,
                        ']' => class = false,
                        '/' if !class => break,
                        _ => {}
                    }
                }
                while self.at(0).is_ascii_alphabetic() {
                    self.i += 1;
                }
                out.push((T::Num, line));
            } else if c.is_ascii_digit() {
                while self.at(0).is_ascii_alphanumeric() || self.at(0) == '_' || (self.at(0) == '.' && self.at(1).is_ascii_digit()) {
                    self.i += 1;
                }
                out.push((T::Num, line));
            } else if c.is_alphabetic() || c == '_' || c == '$' {
                let mut w = String::new();
                while self.at(0).is_alphanumeric() || self.at(0) == '_' || self.at(0) == '$' {
                    w.push(self.step());
                }
                out.push((T::Id(w), line));
            } else {
                let op = OPS.iter().find(|o| o.chars().enumerate().all(|(k, x)| self.at(k) == x));
                let Some(op) = op else {
                    self.step();
                    continue;
                };
                self.i += op.len();
                if inner && *op == "{" {
                    depth += 1;
                }
                if inner && *op == "}" {
                    if depth == 0 {
                        return;
                    }
                    depth -= 1;
                }
                out.push((T::P(op), line));
            }
        }
    }
    fn escaped(&mut self, s: &mut String) {
        let c = self.step();
        if c != '\\' {
            s.push(c);
            return;
        }
        let e = self.step();
        match e {
            'n' | 't' | 'r' | '\n' => s.push(' '),
            'u' | 'x' => {
                let hex: String = if self.at(0) == '{' {
                    self.i += 1;
                    let mut h = String::new();
                    while self.i < self.s.len() && self.at(0) != '}' {
                        h.push(self.step());
                    }
                    self.i += 1;
                    h
                } else {
                    (0..if e == 'u' { 4 } else { 2 }).map(|_| self.step()).collect()
                };
                s.push(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).unwrap_or('\u{fffd}'));
            }
            _ => s.push(e),
        }
    }
}
fn keyword(w: &str) -> bool {
    ["return", "typeof", "case", "of", "in", "delete", "void", "throw", "new", "else", "do", "await", "yield", "instanceof"].contains(&w)
}
fn regex_may_start(prev: Option<&Tok>) -> bool {
    match prev {
        None => true,
        Some((T::Id(w), _)) => keyword(w),
        Some((T::P(p), _)) => ![")", "]", "}", "++", "--"].contains(p),
        _ => false,
    }
}
fn lex(src: &str) -> Vec<Tok> {
    let mut out = vec![];
    Lexer { s: src.chars().collect(), i: 0, line: 1 }.run(&mut out, false);
    out
}

fn is_css(s: &str) -> bool {
    let t = s.trim_end();
    s.contains("var(--") || s.contains("!important") || s.contains("{ ") || t.ends_with(" }") || (s.contains(": ") && t.ends_with(';'))
}
/// The words a style sheet paints (`content: "…"`) outside a var(): (offset, text)
fn css(s: &str) -> Vec<(usize, String)> {
    let mut out = vec![];
    for (at, _) in s.match_indices("content:").filter(|(at, _)| !s[..*at].ends_with('-')) {
        let (mut quoted, mut parens, mut lit, mut esc) = (false, 0, String::new(), 0);
        for c in s[at + 8..].chars() {
            match c {
                '"' => {
                    if quoted && parens == 0 && has_word(&lit) {
                        out.push((at, lit.trim().to_string()));
                    }
                    quoted = !quoted;
                    lit.clear();
                }
                '\\' if quoted => esc = 7,
                c if quoted && esc > 1 && c.is_ascii_hexdigit() => {}
                c if quoted => {
                    esc = 0;
                    lit.push(c);
                }
                '(' => parens += 1,
                ')' => parens -= 1,
                ';' | '}' => break,
                _ => {}
            }
            esc = if esc > 0 { esc - 1 } else { 0 };
        }
    }
    out
}

/// At least one word: two ASCII letters in a row, not counting ${ } gaps, HTML entities and web addresses.
fn has_word(s: &str) -> bool {
    if is_css(s) {
        return false;
    }
    let mut t = String::new();
    for w in s.replace("{}", " ").split_whitespace() {
        if !w.contains("://") && !(w.starts_with('&') && w.ends_with(';')) {
            t.push_str(w);
            t.push(' ');
        }
    }
    t.as_bytes().windows(2).any(|w| w[0].is_ascii_alphabetic() && w[1].is_ascii_alphabetic())
}
/// A toast's first argument. `say(text, "owner-tag")`: a bare lower-case tag is not text.
fn said(s: &str) -> bool {
    has_word(s) && !s.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
}
/// For helpers whose arguments are also tags, classes and icon names: "Some text" or "some text, more".
fn looks_like_text(s: &str) -> bool {
    let b = s.trim().as_bytes();
    has_word(s) && ((b.len() > 1 && b[0].is_ascii_uppercase() && (b[1].is_ascii_lowercase() || b[1] == b' ')) || (s.trim().contains(' ') && s.contains(|c: char| c.is_ascii_uppercase() || ".,:;!?…“”".contains(c))))
}
fn is_html(s: &str) -> bool {
    let s = s.replace("<canvas>", ""); // a sentence that names the element
    s.as_bytes().windows(2).any(|w| w[0] == b'<' && (w[1].is_ascii_alphabetic() || w[1] == b'/'))
}

struct Scan<'a> {
    k: &'a [Tok],
    en: &'a BTreeSet<String>,
    hits: BTreeSet<(usize, String)>,
    ids: BTreeSet<(usize, String)>,
}
impl Scan<'_> {
    fn p(&self, i: usize, s: &str) -> bool {
        matches!(self.k.get(i), Some((T::P(x), _)) if *x == s)
    }
    fn id(&self, i: usize) -> Option<&str> {
        match self.k.get(i) {
            Some((T::Id(w), _)) => Some(w),
            _ => None,
        }
    }
    fn str(&self, i: usize) -> Option<&str> {
        match self.k.get(i) {
            Some((T::Str(w), _)) => Some(w),
            _ => None,
        }
    }
    /// index behind the bracket that closes the one at `i`
    fn skip(&self, mut i: usize) -> usize {
        let mut d = 0;
        while i < self.k.len() {
            if let T::P(p) = self.k[i].0 {
                match p {
                    "(" | "[" | "{" => d += 1,
                    ")" | "]" | "}" => d -= 1,
                    _ => {}
                }
            }
            i += 1;
            if d == 0 {
                break;
            }
        }
        i
    }
    /// The literals the expression at `i` can evaluate to or contain as a piece; returns where it ends. Arguments of
    /// calls, index brackets, object and function bodies and compared values are not part of the shown text.
    fn expr(&self, start: usize, lits: &mut Vec<(usize, String)>) -> usize {
        let (mut i, mut open) = (start, 0);
        while i < self.k.len() {
            let after_value = i > start && match &self.k[i - 1].0 {
                T::Id(w) => !keyword(w),
                T::Str(_) | T::Num => true,
                T::P(p) => [")", "]", "}"].contains(p),
            };
            match &self.k[i].0 {
                T::P("(") | T::P("[") if after_value => {
                    i = self.skip(i);
                    continue;
                }
                T::P("(") | T::P("[") => open += 1,
                T::P("{") => {
                    i = self.skip(i);
                    continue;
                }
                T::P(")") | T::P("]") | T::P("}") => {
                    if open == 0 {
                        return i;
                    }
                    open -= 1;
                }
                T::P(";") => return i,
                T::P(",") if open == 0 => return i,
                T::Id(_) | T::Str(_) if after_value && open == 0 && self.k[i].1 != self.k[i - 1].1 => return i,
                T::Str(s) => {
                    let cmp = |j: usize| ["===", "!==", "==", "!="].iter().any(|o| self.p(j, o)) || self.id(j) == Some("in");
                    if !(i > 0 && cmp(i - 1)) && !cmp(i + 1) && !self.p(i + 1, "?") {
                        lits.push((self.k[i].1, s.clone()));
                    }
                }
                _ => {}
            }
            i += 1;
        }
        i
    }
    fn take(&mut self, i: usize, text: fn(&str) -> bool) -> usize {
        let mut l = vec![];
        let e = self.expr(i, &mut l);
        for (line, s) in l {
            if !is_html(&s) && text(&s) {
                self.hits.insert((line, s.trim().to_string()));
            }
        }
        e
    }
    /// every argument of the call whose "(" is at `i`, except the English fallback behind a known message id
    fn args(&mut self, mut i: usize, text: fn(&str) -> bool) {
        let mut fallback = false;
        while !self.p(i, ")") && i < self.k.len() {
            i += 1;
            let known = self.str(i).is_some_and(|s| self.en.contains(s)) && (self.p(i + 1, ",") || self.p(i + 1, ")"));
            i = if fallback || known { self.expr(i, &mut vec![]) } else { self.take(i, text) };
            fallback |= known;
            if !self.p(i, ",") && !self.p(i, ")") {
                return;
            }
        }
    }
    /// notes the message id at `i` when en does not have it
    fn asks_for(&mut self, i: usize) {
        if let Some(id) = self.str(i).filter(|s| s.contains('-') && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')) {
            if !self.en.contains(id) {
                self.ids.insert((self.k[i].1, id.to_string()));
            }
        }
    }
    fn run(&mut self) {
        for i in 0..self.k.len() {
            let line = self.k[i].1;
            if let Some(s) = self.str(i).filter(|s| is_html(s)).map(String::from) {
                for t in html(&s) {
                    self.hits.insert((line, t.1));
                }
                continue;
            }
            if let Some(s) = self.str(i).filter(|s| is_css(s)).map(String::from) {
                self.hits.extend(css(&s).into_iter().map(|t| (line, t.1)));
                continue;
            }
            let Some(w) = self.id(i).map(String::from) else { continue };
            let w = w.as_str();
            let dot = i > 0 && (self.p(i - 1, ".") || self.p(i - 1, "?."));
            if (dot && PROPS.contains(&w)) && (self.p(i + 1, "=") || self.p(i + 1, "+=")) {
                self.take(i + 2, has_word);
            } else if i > 0 && (self.p(i - 1, "{") || self.p(i - 1, ",")) && KEYS.contains(&w) && self.p(i + 1, ":") {
                self.take(i + 2, looks_like_text);
            } else if self.p(i + 1, "(") && self.id(i.wrapping_sub(1)) != Some("function") {
                if w == "setAttribute" && self.str(i + 2).is_some_and(|a| ATTRS.contains(&a)) && self.p(i + 3, ",") {
                    self.take(i + 4, has_word);
                } else if SAY.contains(&w) {
                    self.args(i + 1, said);
                } else if BUILD.contains(&w) {
                    self.args(i + 1, looks_like_text);
                    if w == "section" && self.p(i + 3, ",") {
                        self.asks_for(i + 4); // section(parent, id, English)
                    }
                } else if CALLS_WITH_ID.contains(&w) && (self.p(i + 3, ",") || self.p(i + 3, ")")) {
                    self.asks_for(i + 2);
                }
            }
        }
    }
}

/// The value of attribute `a` in a tag: after any white space, in either kind of quotes
fn attr<'a>(tag: &'a str, a: &str) -> Option<&'a str> {
    tag.match_indices(a).filter(|(p, _)| tag[..*p].ends_with(char::is_whitespace)).find_map(|(p, _)| {
        let v = tag[p + a.len()..].strip_prefix('=')?;
        let q = v.chars().next().filter(|q| ['"', '\''].contains(q))?;
        v[1..].split(q).next()
    })
}
/// Texts and shown attributes of an HTML source (or a piece of one in a JS string) that carry no data-i18n: (offset, text)
fn html(s: &str) -> Vec<(usize, String)> {
    let mut out = vec![];
    let (mut i, mut marked) = (0, false);
    // a piece that starts inside a tag: `" class="x">Text<b>`
    if let (Some(g), l) = (s.find('>'), s.find('<')) {
        if l.map_or(true, |l| g < l) {
            marked = s[..g].contains("data-i18n=");
            i = g + 1;
        }
    }
    while i < s.len() {
        let Some(l) = s[i..].find('<').map(|l| l + i) else {
            if !marked && has_word(&s[i..]) {
                out.push((i, s[i..].trim().to_string()));
            }
            break;
        };
        if !marked && has_word(&s[i..l]) {
            out.push((l - s[i..l].trim_start().len(), s[i..l].trim().to_string()));
        }
        if s[l..].starts_with("<!--") {
            i = s[l..].find("-->").map_or(s.len(), |e| l + e + 3);
            continue;
        }
        // the end of the tag, not counting ">" inside quotes
        let (mut q, mut e) = (None, s.len());
        for (k, c) in s[l..].char_indices() {
            match (q, c) {
                (None, '"') | (None, '\'') => q = Some(c),
                (Some(x), c) if x == c => q = None,
                (None, '>') => {
                    e = l + k;
                    break;
                }
                _ => {}
            }
        }
        let tag = &s[l..e];
        marked = tag.contains("data-i18n=");
        for a in ATTRS {
            let Some(v) = attr(tag, a) else { continue };
            if has_word(v) && attr(tag, &format!("data-i18n-{a}")).is_none() {
                out.push((l, v.to_string()));
            }
        }
        i = (e + 1).min(s.len());
        for raw in ["script", "style"] {
            if tag.strip_prefix('<').is_some_and(|t| t.starts_with(raw)) {
                i = s[i..].find(&format!("</{raw}")).map_or(s.len(), |x| i + x);
            }
        }
    }
    out
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}
fn en_ids() -> BTreeSet<String> {
    let src = std::fs::read_to_string(root().join("locales/en/main.ftl")).unwrap();
    src.lines().filter(|l| l.starts_with(|c: char| c.is_ascii_lowercase())).filter_map(|l| l.split_once(" =")).map(|(k, _)| k.to_string()).collect()
}
fn sources(dir: &str, out: &mut Vec<String>) {
    for e in std::fs::read_dir(root().join(dir)).unwrap().map(|e| e.unwrap()) {
        let p = format!("{dir}/{}", e.file_name().to_string_lossy());
        if e.file_type().unwrap().is_dir() {
            if p != "ui/vendor" {
                sources(&p, out);
            }
        } else if (p.ends_with(".js") || p == "ui/index.html" || p == "ui/style.css") && !SKIP.contains(&p.as_str()) {
            out.push(p);
        }
    }
}
fn js(src: &str, en: &BTreeSet<String>) -> (Vec<(usize, String)>, Vec<(usize, String)>) {
    let k = lex(src);
    let mut s = Scan { k: &k, en, hits: BTreeSet::new(), ids: BTreeSet::new() };
    s.run();
    (s.hits.into_iter().collect(), s.ids.into_iter().collect())
}

#[test]
fn user_text_goes_through_the_locales() {
    let (en, mut files, mut bad, mut used) = (en_ids(), vec![], vec![], BTreeSet::new());
    sources("ui", &mut files);
    files.sort();
    assert!(files.len() > 60, "only {} UI files found", files.len());
    let mut found: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for f in &files {
        let src = std::fs::read_to_string(root().join(f)).unwrap();
        let of = |v: Vec<(usize, String)>| v.into_iter().map(|(o, t)| (1 + src[..o].matches('\n').count(), t)).collect();
        let hits: Vec<(usize, String)> = if f.ends_with(".html") { of(html(&src)) } else if f.ends_with(".css") { of(css(&src)) } else { js(&src, &en).0 };
        for (line, t) in hits {
            if let Some(a) = ALLOW.iter().find(|a| a.0 == f && a.1 == t) {
                used.insert(*a);
                continue;
            }
            found.entry(f).or_default().push(format!("{f}:{line}: {t:?}"));
        }
    }
    for (f, l) in &found {
        match PENDING.iter().find(|p| p.0 == *f) {
            Some((_, n)) if *n == l.len() => {}
            Some((_, n)) if l.len() < *n => bad.push(format!("{f}: {} left, PENDING says {n}: lower the number", l.len())),
            Some((_, n)) => bad.push(format!("{f}: {} texts, PENDING says {n}. The new one is in this list:\n  {}", l.len(), l.join("\n  "))),
            None => bad.extend(l.iter().cloned()),
        }
    }
    bad.extend(PENDING.iter().filter(|p| !found.contains_key(p.0)).map(|p| format!("{}: nothing left, remove it from PENDING", p.0)));
    bad.extend(ALLOW.iter().filter(|a| !used.contains(*a)).map(|a| format!("ALLOW entry not in the source any more: {a:?}")));
    assert!(bad.is_empty(), "user-visible text that is not in locales/*/main.ftl ({}):\n{}", bad.len(), bad.join("\n"));
}

#[test]
fn every_message_id_the_ui_asks_for_exists() {
    let (en, mut files, mut bad) = (en_ids(), vec![], vec![]);
    sources("ui", &mut files);
    for f in files.iter().filter(|f| f.ends_with(".js")) {
        let src = std::fs::read_to_string(root().join(f)).unwrap();
        bad.extend(js(&src, &en).1.into_iter().map(|(l, id)| format!("{f}:{l}: {id}")));
    }
    assert!(bad.is_empty(), "message ids that are not in locales/en/main.ftl:\n{}", bad.join("\n"));
}

/// A command registered at run time must hand over its name as a function (i18nName): a plain `name: I18N.t(…)` is
/// read once and keeps the old language in the palette and in Hotkeys after a live switch.
#[test]
fn command_names_follow_a_language_switch() {
    let (mut files, mut live, mut bad) = (vec![], 0, vec![]);
    sources("ui", &mut files);
    for f in files.iter().filter(|f| f.ends_with(".js")) {
        let k = lex(&std::fs::read_to_string(root().join(f)).unwrap());
        for w in k.windows(5) {
            match w {
                [(T::P(","), _), (T::Id(a), l), (T::P(":"), _), (T::Id(b), _), (T::P("."), _)] if a == "name" && b == "I18N" && k.iter().any(|(t, n)| n == l && *t == T::Id("addCommand".into())) => bad.push(format!("{f}:{l}")),
                [(T::P(","), _), (T::Id(a), _), (T::P(":"), _), (T::P("("), _), (T::P(")"), _)] if a == "i18nName" => live += 1,
                _ => {}
            }
        }
    }
    assert!(bad.is_empty(), "command names read only once: {bad:?}");
    assert!(live >= 6, "only {live} live command names found");
}

/// the scanner itself: what it must see, and what it must leave alone
#[test]
fn the_scanner_sees_new_text_and_ignores_translated_text() {
    let en: BTreeSet<String> = ["ok-id".to_string()].into();
    let hits = |s: &str| js(s, &en).0.into_iter().map(|h| h.1).collect::<Vec<_>>();
    for (src, want) in [
        (r#"b.title = "Open it";"#, "Open it"),
        (r#"b.textContent = on ? "Pinned" : I18N.t("ok-id");"#, "Pinned"),
        (r#"d.textContent = n + " files";"#, "files"),
        (r#"d.textContent = `${n} files left`;"#, "{} files left"),
        (r#"b.setAttribute("aria-label", "Close it")"#, "Close it"),
        (r#"say("Could not save: " + e)"#, "Could not save:"),
        (r#"x.appendChild(el("div", "sdesc", "Some text"))"#, "Some text"),
        (r#"menu({ title: "Do it", run() {} })"#, "Do it"),
        (r#"d.innerHTML = '<b class="x">Bold words</b>';"#, "Bold words"),
        (r#"d.innerHTML = '<input placeholder="Find">';"#, "Find"),
        (r#"d.innerHTML = "<input placeholder='Find'>";"#, "Find"),
        ("d.innerHTML = `<input\n\tplaceholder=\"Find\">`;", "Find"),
        (r#"d.innerHTML = a + ' data-i18n-placeholder="ok-id">Bold words<b>';"#, "Bold words"),
        (r#"const r = /["']/; b.title = "After a regex";"#, "After a regex"),
        (r#"st.textContent = ".a::after { content: \"Play it\" }";"#, "Play it"),
    ] {
        assert_eq!(hits(src), [want], "{src}");
    }
    for src in [
        r#"b.title = I18N.t("ok-id");"#,
        r#"b.title = I18N.tk("ok-id", "Open it");"#,
        r#"x.appendChild(section(pg, "ok-id", "Some text"))"#,
        r#"x.appendChild(el("div", "sdesc wide"))"#,
        r#"if (b.title === "Open it") go();"#,
        r#"b.title = kind === "note" ? a : b;"#,
        r#"b.textContent = "\u00d7";"#,
        r#"i.placeholder = "https://";"#,
        r#"// b.title = "Open it""#,
        r#"d.innerHTML = '<b data-i18n="ok-id">Bold words</b>';"#,
        r#"d.innerHTML = '<input data-i18n-placeholder="ok-id" placeholder="Find">';"#,
        r#"throw new Error("Not for the user");"#,
        r#"st.textContent = ".a::after { content: \"\\201C\" attr(x) var(--i18n-y, \"Play it\"); color: red }";"#,
    ] {
        assert!(hits(src).is_empty(), "{src}: {:?}", hits(src));
    }
    assert_eq!(js(r#"I18N.t("no-such-id")"#, &en).1.len(), 1);
}
