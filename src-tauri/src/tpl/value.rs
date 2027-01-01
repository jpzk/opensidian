// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* tpl::value — runtime values of the template interpreter and the JS
   conversion rules the supported subset relies on (ECMAScript ToString /
   ToNumber / ToBoolean / equality / typeof, UTF-16 string indexing), plus the
   JS-regex -> Rust `regex` translation (linear time; constructs the Rust
   engine cannot express — backreferences, lookaround — are refused). */

use super::date::{js_num_to_string, js_to_number, Dt};
use std::cell::RefCell;
use std::rc::Rc;

/// An inert file record (Templater's TFile as templates see it: data only).
#[derive(Debug, Clone, PartialEq)]
pub struct FileRec {
    pub path: String,
}
impl FileRec {
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
    pub fn basename(&self) -> &str {
        let n = self.name();
        match n.rfind('.') {
            Some(i) if i > 0 => &n[..i],
            _ => n,
        }
    }
    pub fn extension(&self) -> &str {
        let n = self.name();
        match n.rfind('.') {
            Some(i) if i > 0 => &n[i + 1..],
            _ => "",
        }
    }
}

#[derive(Debug)]
pub struct Re {
    pub src: String,
    pub flags: String,
    pub re: regex::Regex,
}
impl Re {
    pub fn global(&self) -> bool {
        self.flags.contains('g')
    }
}

#[derive(Debug, Default)]
pub struct Obj {
    pub props: Vec<(String, V)>,
}
impl Obj {
    pub fn get(&self, k: &str) -> Option<&V> {
        self.props.iter().find(|(n, _)| n == k).map(|(_, v)| v)
    }
    pub fn set(&mut self, k: &str, v: V) {
        if let Some(p) = self.props.iter_mut().find(|(n, _)| n == k) {
            p.1 = v;
        } else {
            self.props.push((k.to_string(), v));
        }
    }
    /// JS own-key order: integer-like keys ascending first, then insertion order
    pub fn keys(&self) -> Vec<String> {
        let mut ints: Vec<(u64, String)> = Vec::new();
        let mut rest = Vec::new();
        for (k, _) in &self.props {
            match array_index(k) {
                Some(i) => ints.push((i, k.clone())),
                None => rest.push(k.clone()),
            }
        }
        ints.sort_by_key(|(i, _)| *i);
        ints.into_iter().map(|(_, k)| k).chain(rest).collect()
    }
}

/// canonical array index ("0", "12"; not "01", not "-1")
pub fn array_index(k: &str) -> Option<u64> {
    if k.is_empty() || k.len() > 10 || (k.len() > 1 && k.starts_with('0')) || !k.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u64 = k.parse().ok()?;
    (n < 4_294_967_295).then_some(n)
}

#[derive(Clone, Debug)]
pub enum V {
    Undef,
    Null,
    Bool(bool),
    Num(f64),
    Str(Rc<str>),
    Arr(Rc<RefCell<Vec<V>>>),
    Obj(Rc<RefCell<Obj>>),
    Func(Rc<super::eval::Closure>),
    Moment(Rc<RefCell<Dt>>),
    Regex(Rc<Re>),
    File(Rc<FileRec>),
    /// a tp namespace ("tp.date", "tp.file", ...) — only reachable as a
    /// member-call/member-read base, never stored (the checker refuses that)
    Ns(&'static str),
    /// a global builtin (Math, JSON, String, parseInt, moment, ...)
    Native(&'static str),
}

impl V {
    pub fn str(s: impl Into<Rc<str>>) -> V {
        V::Str(s.into())
    }
    pub fn arr(v: Vec<V>) -> V {
        V::Arr(Rc::new(RefCell::new(v)))
    }
    pub fn obj(props: Vec<(String, V)>) -> V {
        V::Obj(Rc::new(RefCell::new(Obj { props })))
    }
    pub fn truthy(&self) -> bool {
        match self {
            V::Undef | V::Null => false,
            V::Bool(b) => *b,
            V::Num(n) => !(n.is_nan() || *n == 0.0),
            V::Str(s) => !s.is_empty(),
            _ => true,
        }
    }
    pub fn type_of(&self) -> &'static str {
        match self {
            V::Undef => "undefined",
            V::Bool(_) => "boolean",
            V::Num(_) => "number",
            V::Str(_) => "string",
            V::Func(_) => "function",
            V::Native(n) if !matches!(*n, "Math" | "JSON") => "function",
            _ => "object",
        }
    }
    pub fn is_nullish(&self) -> bool {
        matches!(self, V::Undef | V::Null)
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            V::Str(s) => Some(s),
            _ => None,
        }
    }
    /// a value that ToPrimitive leaves alone
    pub fn is_primitive(&self) -> bool {
        matches!(self, V::Undef | V::Null | V::Bool(_) | V::Num(_) | V::Str(_))
    }
}

/// ToNumber of a primitive (objects are converted to primitives first by the caller)
pub fn prim_to_number(v: &V) -> f64 {
    match v {
        V::Undef => f64::NAN,
        V::Null => 0.0,
        V::Bool(b) => *b as u8 as f64,
        V::Num(n) => *n,
        V::Str(s) => js_to_number(s),
        _ => f64::NAN,
    }
}

/// ToString of a primitive
pub fn prim_to_string(v: &V) -> String {
    match v {
        V::Undef => "undefined".into(),
        V::Null => "null".into(),
        V::Bool(b) => b.to_string(),
        V::Num(n) => js_num_to_string(*n),
        V::Str(s) => s.to_string(),
        _ => String::new(),
    }
}

pub fn same_ref(a: &V, b: &V) -> bool {
    match (a, b) {
        (V::Arr(x), V::Arr(y)) => Rc::ptr_eq(x, y),
        (V::Obj(x), V::Obj(y)) => Rc::ptr_eq(x, y),
        (V::Func(x), V::Func(y)) => Rc::ptr_eq(x, y),
        (V::Moment(x), V::Moment(y)) => Rc::ptr_eq(x, y),
        (V::Regex(x), V::Regex(y)) => Rc::ptr_eq(x, y),
        (V::File(x), V::File(y)) => Rc::ptr_eq(x, y),
        (V::Ns(x), V::Ns(y)) => x == y,
        (V::Native(x), V::Native(y)) => x == y,
        _ => false,
    }
}

/// ===
pub fn strict_eq(a: &V, b: &V) -> bool {
    match (a, b) {
        (V::Undef, V::Undef) | (V::Null, V::Null) => true,
        (V::Bool(x), V::Bool(y)) => x == y,
        (V::Num(x), V::Num(y)) => x == y,
        (V::Str(x), V::Str(y)) => x == y,
        _ => same_ref(a, b),
    }
}

/// SameValueZero (Array.prototype.includes)
pub fn same_value_zero(a: &V, b: &V) -> bool {
    match (a, b) {
        (V::Num(x), V::Num(y)) if x.is_nan() && y.is_nan() => true,
        _ => strict_eq(a, b),
    }
}

// ------------------------------------------------------------ UTF-16 helpers

pub fn u16s(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}
pub fn from_u16(v: &[u16]) -> String {
    String::from_utf16_lossy(v)
}
pub fn u16_len(s: &str) -> usize {
    s.chars().map(|c| c.len_utf16()).sum()
}
/// JS relative index (slice semantics) clamped to 0..=len
pub fn rel_index(n: f64, len: usize) -> usize {
    let len_f = len as f64;
    let n = if n.is_nan() { 0.0 } else { n.trunc() };
    if n < 0.0 {
        (len_f + n).max(0.0) as usize
    } else {
        n.min(len_f) as usize
    }
}
/// ToIntegerOrInfinity
pub fn to_int(n: f64) -> f64 {
    if n.is_nan() {
        0.0
    } else {
        n.trunc()
    }
}

/// JS String.prototype.trim white space + line terminators
pub fn js_trim_start(s: &str) -> &str {
    s.trim_start_matches(super::lex::is_js_ws)
}
pub fn js_trim_end(s: &str) -> &str {
    s.trim_end_matches(super::lex::is_js_ws)
}

/// Number.prototype.toFixed(d), exact decimal of the double, ties away from zero
/// (the spec picks the larger n).
pub fn to_fixed(x: f64, d: usize) -> String {
    if !x.is_finite() {
        return js_num_to_string(x);
    }
    if x.abs() >= 1e21 {
        return js_num_to_string(x);
    }
    let neg = x < 0.0;
    let exact = format!("{:.1100}", x.abs()); // exact binary expansion
    let (ip, fp) = exact.split_once('.').unwrap_or((&exact, ""));
    let mut digits: Vec<u8> = ip.bytes().chain(fp.bytes().take(d)).map(|b| b - b'0').collect();
    let rest = &fp.as_bytes()[d.min(fp.len())..];
    if rest.first().is_some_and(|b| *b >= b'5') {
        let mut i = digits.len();
        loop {
            if i == 0 {
                digits.insert(0, 1);
                break;
            }
            i -= 1;
            if digits[i] == 9 {
                digits[i] = 0;
            } else {
                digits[i] += 1;
                break;
            }
        }
    }
    let s: String = digits.iter().map(|d| (b'0' + d) as char).collect();
    let (a, b) = s.split_at(s.len() - d);
    let a = if a.is_empty() { "0" } else { a };
    let body = if d == 0 { a.to_string() } else { format!("{a}.{b}") };
    let is_zero = body.bytes().all(|c| c == b'0' || c == b'.');
    if neg && !is_zero {
        format!("-{body}")
    } else {
        body
    }
}

// ------------------------------------------------------------ regex

pub const MAX_REGEX_SRC: usize = 1024;

/// JS `\s`
const JS_WS_CLASS: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// Translate a JS regex (source, flags) into a Rust regex. Err names what is
/// not supported (checker refusal / visible runtime error).
pub fn compile_regex(src: &str, flags: &str) -> Result<Re, String> {
    if src.len() > MAX_REGEX_SRC {
        return Err(format!("regex longer than {MAX_REGEX_SRC} bytes"));
    }
    for f in flags.chars() {
        if !matches!(f, 'g' | 'i' | 'm' | 's' | 'u') {
            return Err(format!("regex flag `{f}` is not supported"));
        }
        if flags.matches(f).count() > 1 {
            return Err(format!("duplicate regex flag `{f}`"));
        }
    }
    let dot_all = flags.contains('s');
    let c: Vec<char> = src.chars().collect();
    let mut out = String::new();
    if flags.contains('i') {
        out.push_str("(?i)");
    }
    if flags.contains('m') {
        out.push_str("(?m)");
    }
    let mut i = 0;
    let mut in_class = false;
    while i < c.len() {
        let ch = c[i];
        match ch {
            '\\' => {
                let Some(&e) = c.get(i + 1) else { return Err("regex ends with `\\`".into()) };
                i += 2;
                match e {
                    'd' => out.push_str(if in_class { "0-9" } else { "[0-9]" }),
                    'D' => out.push_str(if in_class { return Err("`\\D` inside a regex class is not supported".into()) } else { "[^0-9]" }),
                    'w' => out.push_str(if in_class { "0-9A-Za-z_" } else { "[0-9A-Za-z_]" }),
                    'W' => out.push_str(if in_class { return Err("`\\W` inside a regex class is not supported".into()) } else { "[^0-9A-Za-z_]" }),
                    's' => {
                        if in_class {
                            out.push_str(JS_WS_CLASS)
                        } else {
                            out.push('[');
                            out.push_str(JS_WS_CLASS);
                            out.push(']');
                        }
                    }
                    'S' => {
                        if in_class {
                            return Err("`\\S` inside a regex class is not supported".into());
                        }
                        out.push_str("[^");
                        out.push_str(JS_WS_CLASS);
                        out.push(']');
                    }
                    'b' => out.push_str(if in_class { r"\x08" } else { r"(?-u:\b)" }),
                    'B' => {
                        if in_class {
                            return Err("`\\B` inside a regex class".into());
                        }
                        out.push_str(r"(?-u:\B)")
                    }
                    'n' => out.push_str(r"\n"),
                    'r' => out.push_str(r"\r"),
                    't' => out.push_str(r"\t"),
                    'v' => out.push_str(r"\x0B"),
                    'f' => out.push_str(r"\x0C"),
                    '0' if !c.get(i).is_some_and(|d| d.is_ascii_digit()) => out.push_str(r"\x00"),
                    '1'..='9' => return Err("regex backreferences are not supported".into()),
                    'k' => return Err("regex named backreferences are not supported".into()),
                    'x' => {
                        let h: String = c.iter().skip(i).take(2).collect();
                        if h.len() == 2 && h.chars().all(|d| d.is_ascii_hexdigit()) {
                            out.push_str(&format!("\\x{{{h}}}"));
                            i += 2;
                        } else {
                            return Err("unsupported `\\x` escape in regex".into());
                        }
                    }
                    'u' => {
                        let h: String = c.iter().skip(i).take(4).collect();
                        if h.len() == 4 && h.chars().all(|d| d.is_ascii_hexdigit()) {
                            let cp = u32::from_str_radix(&h, 16).unwrap_or(0);
                            if (0xD800..0xE000).contains(&cp) {
                                return Err("surrogate `\\u` escapes in regex are not supported".into());
                            }
                            out.push_str(&format!("\\x{{{h}}}"));
                            i += 4;
                        } else {
                            return Err("unsupported `\\u` escape in regex".into());
                        }
                    }
                    'c' | 'p' | 'P' => return Err(format!("regex escape `\\{e}` is not supported")),
                    e if e.is_ascii_alphanumeric() => return Err(format!("regex escape `\\{e}` is not supported")),
                    e if e.is_ascii() => {
                        out.push('\\');
                        out.push(e);
                    }
                    e => out.push_str(&regex::escape(&e.to_string())),
                }
                continue;
            }
            '[' if !in_class => {
                in_class = true;
                out.push('[');
                if c.get(i + 1) == Some(&'^') {
                    out.push('^');
                    i += 1;
                }
                if c.get(i + 1) == Some(&']') {
                    // JS `[]` matches nothing, `[^]` anything
                    i += 2;
                    in_class = false;
                    if out.ends_with("[^") {
                        out.truncate(out.len() - 2);
                        out.push_str(r"[\s\S]");
                    } else {
                        out.truncate(out.len() - 1);
                        out.push_str(r"[^\s\S]");
                    }
                    continue;
                }
            }
            '[' => out.push_str(r"\["),
            ']' if in_class => {
                in_class = false;
                out.push(']');
            }
            '&' | '~' if in_class => {
                out.push('\\');
                out.push(ch);
            }
            '-' if in_class && c.get(i + 1) == Some(&'-') => {
                return Err("`--` inside a regex class is not supported".into());
            }
            '.' if !in_class => out.push_str(if dot_all { r"[\s\S]" } else { r"[^\n\r\x{2028}\x{2029}]" }),
            '(' if !in_class && c.get(i + 1) == Some(&'?') => {
                match (c.get(i + 2), c.get(i + 3)) {
                    (Some(':'), _) => {
                        out.push_str("(?:");
                        i += 3;
                        continue;
                    }
                    (Some('<'), Some(n)) if *n != '=' && *n != '!' => {
                        out.push_str("(?P<");
                        i += 3;
                        continue;
                    }
                    _ => return Err("regex lookaround is not supported".into()),
                }
            }
            '$' if !in_class && !flags.contains('m') => out.push_str(r"\z"),
            '^' if !in_class && !flags.contains('m') => out.push_str(r"\A"),
            '{' if !in_class => {
                // a quantifier must be well-formed; JS's lenient literal `{` is refused
                let rest: String = c[i..].iter().take(24).collect();
                let ok = rest.find('}').is_some_and(|j| {
                    let body = &rest[1..j];
                    !body.is_empty()
                        && body.split(',').count() <= 2
                        && body.split(',').next().is_some_and(|a| !a.is_empty() && a.bytes().all(|b| b.is_ascii_digit()))
                        && body.split(',').nth(1).is_none_or(|b| b.bytes().all(|x| x.is_ascii_digit()))
                });
                if !ok {
                    return Err("a literal `{` in a regex is not supported (escape it)".into());
                }
                out.push('{');
            }
            _ => out.push(ch),
        }
        i += 1;
    }
    if in_class {
        return Err("unterminated regex class".into());
    }
    let re = regex::RegexBuilder::new(&out)
        .size_limit(1 << 20)
        .dfa_size_limit(1 << 20)
        .build()
        .map_err(|e| format!("regex not supported: {}", e.to_string().lines().last().unwrap_or("")))?;
    Ok(Re { src: src.to_string(), flags: flags.to_string(), re })
}

/// Expand a JS replacement pattern ($$ $& $` $' $n $nn $<name>) for one match.
pub fn expand_replacement(rep: &str, hay: &str, caps: &regex::Captures, names: &[Option<&str>]) -> String {
    let m = caps.get(0).expect("match");
    let ncap = caps.len() - 1;
    let b = rep.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'$' && i + 1 < b.len() {
            let n = b[i + 1];
            match n {
                b'$' => {
                    out.push('$');
                    i += 2;
                    continue;
                }
                b'&' => {
                    out.push_str(m.as_str());
                    i += 2;
                    continue;
                }
                b'`' => {
                    out.push_str(&hay[..m.start()]);
                    i += 2;
                    continue;
                }
                b'\'' => {
                    out.push_str(&hay[m.end()..]);
                    i += 2;
                    continue;
                }
                b'0'..=b'9' => {
                    let d1 = (n - b'0') as usize;
                    let two = b.get(i + 2).filter(|c| c.is_ascii_digit()).map(|c| d1 * 10 + (c - b'0') as usize);
                    if let Some(k) = two.filter(|k| *k >= 1 && *k <= ncap) {
                        out.push_str(caps.get(k).map(|x| x.as_str()).unwrap_or(""));
                        i += 3;
                        continue;
                    }
                    if d1 >= 1 && d1 <= ncap {
                        out.push_str(caps.get(d1).map(|x| x.as_str()).unwrap_or(""));
                        i += 2;
                        continue;
                    }
                }
                b'<' if names.iter().any(|x| x.is_some()) => {
                    if let Some(j) = rep[i + 2..].find('>') {
                        let name = &rep[i + 2..i + 2 + j];
                        out.push_str(caps.name(name).map(|x| x.as_str()).unwrap_or(""));
                        i += 3 + j;
                        continue;
                    }
                }
                _ => {}
            }
        }
        let ch = rep[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8().max(1);
    }
    out
}

/// Expand a JS replacement for a plain-string search ($$ $& $` $').
pub fn expand_str_replacement(rep: &str, hay: &str, start: usize, end: usize) -> String {
    if !rep.contains('$') {
        return rep.to_string();
    }
    let mut out = String::new();
    let mut it = rep.char_indices().peekable();
    while let Some((_, ch)) = it.next() {
        if ch == '$' {
            match it.peek().map(|x| x.1) {
                Some('$') => {
                    out.push('$');
                    it.next();
                    continue;
                }
                Some('&') => {
                    out.push_str(&hay[start..end]);
                    it.next();
                    continue;
                }
                Some('`') => {
                    out.push_str(&hay[..start]);
                    it.next();
                    continue;
                }
                Some('\'') => {
                    out.push_str(&hay[end..]);
                    it.next();
                    continue;
                }
                _ => {}
            }
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed() {
        assert_eq!(to_fixed(1.005, 2), "1.00"); // 1.00499999...
        assert_eq!(to_fixed(0.5, 0), "1");
        assert_eq!(to_fixed(2.5, 0), "3");
        assert_eq!(to_fixed(-1.5, 0), "-2");
        assert_eq!(to_fixed(1.45, 1), "1.4");
        assert_eq!(to_fixed(123.456, 1), "123.5");
        assert_eq!(to_fixed(-0.0001, 2), "0.00");
        assert_eq!(to_fixed(0.0, 3), "0.000");
    }
    #[test]
    fn regex_translation() {
        let r = compile_regex(r"\d{4}-\d\d", "g").unwrap();
        assert!(r.re.is_match("2026-12"));
        assert!(!r.re.is_match("٢٠٢٦-١٢"));
        assert!(compile_regex(r"(a)\1", "").is_err());
        assert!(compile_regex(r"(?=a)", "").is_err());
        assert!(compile_regex(r"(?<!a)b", "").is_err());
        assert!(compile_regex("a{", "").is_err());
        assert!(compile_regex("a", "y").is_err());
        let r = compile_regex("^a.c$", "").unwrap();
        assert!(r.re.is_match("abc") && !r.re.is_match("a\nc"));
        let r = compile_regex("[^]", "").unwrap();
        assert!(r.re.is_match("\n"));
        let r = compile_regex(r"[\s\d]+", "").unwrap();
        assert!(r.re.is_match("\u{a0}1"));
        assert!(compile_regex(&"a".repeat(2000), "").is_err());
        let r = compile_regex(r"(?<y>\d+)", "").unwrap();
        assert!(r.re.is_match("12"));
    }
}
