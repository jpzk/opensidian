// SPDX-License-Identifier: GPL-3.0-or-later
/* bases/re.rs — JS regex literals on a linear-time engine (SPEC §3 D-9,
   BASES-FMT-55).

   A `.base` file is synced, attacker-controllable input, so patterns run on
   the `regex` crate (finite automata, no backtracking: match time is linear
   in the haystack). The JS source is translated to the crate's syntax:
   `\d \w` and friends keep their ASCII meaning, identity escapes become
   literals, a `{` that is not a quantifier is literal, flags `i m s` map to
   inline flags, `y` (sticky) is applied by the callers (matches/replace
   only; split ignores it as in JS), `g` is global, `u d` change
   nothing here. JS-only constructs (lookaround, backreferences, `\k<..>`,
   `\c`, `[^]`, `[]`) and anything the crate rejects give the cell error
   `unsupported regular expression`. Compiled size and nesting are capped. */

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub const UNSUPPORTED: &str = "unsupported regular expression";
const SIZE_LIMIT: usize = 1 << 20;
const NEST_LIMIT: u32 = 64;
const CACHE_MAX: usize = 64;

pub struct JsRegex {
    pub re: regex::Regex,
    pub global: bool,
    pub sticky: bool,
}

thread_local! {
    static CACHE: RefCell<HashMap<(String, String), Rc<JsRegex>>> = RefCell::new(HashMap::new());
}

fn quantifier_len(c: &[char], i: usize) -> Option<usize> {
    // c[i] == '{'; valid: {n} {n,} {n,m}
    let mut j = i + 1;
    let s = j;
    while j < c.len() && c[j].is_ascii_digit() { j += 1; }
    if j == s { return None; }
    if j < c.len() && c[j] == ',' {
        j += 1;
        while j < c.len() && c[j].is_ascii_digit() { j += 1; }
    }
    if j < c.len() && c[j] == '}' { Some(j + 1 - i) } else { None }
}

fn lit(out: &mut String, ch: char) { out.push_str(&regex::escape(ch.encode_utf8(&mut [0u8; 4]))); }

/// JS pattern source → crate syntax; Err = unsupported
pub fn translate(src: &str, flags: &str) -> Result<String, ()> {
    let c: Vec<char> = src.chars().collect();
    let unicode = flags.contains('u') || flags.contains('v');
    let mut out = String::with_capacity(src.len() + 16);
    let mut f = String::new();
    for (fl, m) in [('i', 'i'), ('m', 'm'), ('s', 's')] { if flags.contains(fl) { f.push(m); } }
    if !f.is_empty() { out.push_str(&format!("(?{f})")); }
    let mut in_class = false;
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        match ch {
            '\\' => {
                let Some(&e) = c.get(i + 1) else { return Err(()) };
                i += 2;
                match e {
                    '1'..='9' | 'k' | 'c' => return Err(()),
                    '0' => out.push_str("\\x00"),
                    'd' => out.push_str("[0-9]"),
                    'D' => out.push_str("[^0-9]"),
                    'w' => out.push_str("[0-9A-Za-z_]"),
                    'W' => out.push_str("[^0-9A-Za-z_]"),
                    's' | 'S' | 't' | 'n' | 'r' | 'f' => { out.push('\\'); out.push(e); }
                    'v' => out.push_str("\\x0B"),
                    'b' if in_class => out.push_str("\\x08"),
                    'b' | 'B' => { out.push('\\'); out.push(e); }
                    'p' | 'P' if unicode => {
                        // \p{...}: copy through the closing brace
                        let close = c[i..].iter().position(|&x| x == '}').ok_or(())?;
                        if c.get(i) != Some(&'{') { return Err(()); }
                        out.push('\\'); out.push(e);
                        out.extend(&c[i..=i + close]);
                        i += close + 1;
                    }
                    'x' => {
                        let h: String = c.get(i..i + 2).ok_or(())?.iter().collect();
                        if !h.chars().all(|x| x.is_ascii_hexdigit()) { lit(&mut out, 'x'); continue; }
                        out.push_str(&format!("\\x{{{h}}}"));
                        i += 2;
                    }
                    'u' => {
                        if unicode && c.get(i) == Some(&'{') {
                            let close = c[i..].iter().position(|&x| x == '}').ok_or(())?;
                            let h: String = c[i + 1..i + close].iter().collect();
                            if h.is_empty() || !h.chars().all(|x| x.is_ascii_hexdigit()) { return Err(()); }
                            out.push_str(&format!("\\x{{{h}}}"));
                            i += close + 1;
                        } else {
                            let h: String = c.get(i..i + 4).map(|x| x.iter().collect()).unwrap_or_default();
                            if h.len() == 4 && h.chars().all(|x| x.is_ascii_hexdigit()) {
                                out.push_str(&format!("\\x{{{h}}}"));
                                i += 4;
                            } else if unicode { return Err(()); } else { lit(&mut out, 'u'); }
                        }
                    }
                    other => lit(&mut out, other),
                }
                continue;
            }
            '[' if !in_class => {
                if c.get(i + 1) == Some(&']') { return Err(()); }
                if c.get(i + 1) == Some(&'^') && c.get(i + 2) == Some(&']') { return Err(()); }
                in_class = true;
                out.push('[');
                if c.get(i + 1) == Some(&'^') { out.push('^'); i += 1; }
            }
            ']' if in_class => { in_class = false; out.push(']'); }
            '[' | '&' | '~' if in_class => lit(&mut out, ch),
            '-' if in_class && c.get(i + 1) == Some(&'-') => { lit(&mut out, '-'); }
            _ if in_class => out.push(ch),
            '(' => {
                if c.get(i + 1) == Some(&'?') {
                    match (c.get(i + 2), c.get(i + 3)) {
                        (Some(':'), _) => { out.push_str("(?:"); i += 3; continue; }
                        (Some('<'), Some(n)) if *n != '=' && *n != '!' => { out.push_str("(?<"); i += 3; continue; }
                        _ => return Err(()),
                    }
                }
                out.push('(');
            }
            '{' => match quantifier_len(&c, i) {
                Some(n) => { out.extend(&c[i..i + n]); i += n; continue; }
                None if unicode => return Err(()),
                None => lit(&mut out, '{'),
            },
            '}' | ']' => lit(&mut out, ch),
            _ => out.push(ch),
        }
        i += 1;
    }
    if in_class { return Err(()); }
    Ok(out)
}

/// compile (cached per thread, bounded)
pub fn compile(src: &str, flags: &str) -> Result<Rc<JsRegex>, String> {
    let k = (src.to_string(), flags.to_string());
    if let Some(r) = CACHE.with(|m| m.borrow().get(&k).cloned()) { return Ok(r); }
    let pat = translate(src, flags).map_err(|_| UNSUPPORTED.to_string())?;
    let re = regex::RegexBuilder::new(&pat)
        .size_limit(SIZE_LIMIT)
        .dfa_size_limit(SIZE_LIMIT)
        .nest_limit(NEST_LIMIT)
        .build()
        .map_err(|_| UNSUPPORTED.to_string())?;
    let r = Rc::new(JsRegex { re, global: flags.contains('g'), sticky: flags.contains('y') });
    CACHE.with(|m| {
        let mut m = m.borrow_mut();
        if m.len() >= CACHE_MAX { m.clear(); }
        m.insert(k, r.clone());
    });
    Ok(r)
}

/// JS GetSubstitution: `$$ $& $\` $' $n $nn $<name>`
fn expand(rep: &str, hay: &str, caps: &regex::Captures, names: &[Option<&str>]) -> String {
    let m = caps.get(0).map(|m| (m.start(), m.end())).unwrap_or((0, 0));
    let b = rep.as_bytes();
    let ngroups = caps.len() - 1;
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'$' || i + 1 >= b.len() {
            let ch = rep[i..].chars().next().unwrap_or('$');
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        match b[i + 1] {
            b'$' => { out.push('$'); i += 2; }
            b'&' => { out.push_str(&hay[m.0..m.1]); i += 2; }
            b'`' => { out.push_str(&hay[..m.0]); i += 2; }
            b'\'' => { out.push_str(&hay[m.1..]); i += 2; }
            d @ b'0'..=b'9' => {
                let one = (d - b'0') as usize;
                let two = b.get(i + 2).filter(|x| x.is_ascii_digit()).map(|x| one * 10 + (x - b'0') as usize);
                if let Some(n) = two.filter(|n| *n >= 1 && *n <= ngroups) {
                    out.push_str(caps.get(n).map(|x| x.as_str()).unwrap_or(""));
                    i += 3;
                } else if one >= 1 && one <= ngroups {
                    out.push_str(caps.get(one).map(|x| x.as_str()).unwrap_or(""));
                    i += 2;
                } else { out.push('$'); i += 1; }
            }
            b'<' if names.iter().any(|n| n.is_some()) => {
                match rep[i + 2..].find('>') {
                    Some(e) => {
                        let name = &rep[i + 2..i + 2 + e];
                        out.push_str(caps.name(name).map(|x| x.as_str()).unwrap_or(""));
                        i += 3 + e;
                    }
                    None => { out.push('$'); i += 1; }
                }
            }
            _ => { out.push('$'); i += 1; }
        }
    }
    out
}

pub fn is_match(r: &JsRegex, s: &str) -> bool {
    match r.re.find(s) { Some(m) => !r.sticky || m.start() == 0, None => false }
}

pub fn replace(r: &JsRegex, s: &str, rep: &str) -> String {
    let names: Vec<Option<&str>> = r.re.capture_names().collect();
    let mut out = String::new();
    let mut last = 0;
    for caps in r.re.captures_iter(s) {
        let m = caps.get(0).expect("group 0");
        if r.sticky && m.start() != last { break; }
        out.push_str(&s[last..m.start()]);
        out.push_str(&expand(rep, s, &caps, &names));
        last = m.end();
        if !r.global { break; }
    }
    out.push_str(&s[last..]);
    out
}

/// String.prototype.replace with a string pattern: first occurrence only
/// string-pattern replace: EVERY occurrence (corpus 0055
/// `"Hello World".replace("o", "0")` → `Hell0 W0rld`), `$` patterns expanded
pub fn replace_str(s: &str, pat: &str, rep: &str) -> String {
    if s.find(pat).is_none() { return s.to_string(); }
    // reuse the expansion with a synthetic single-group-0 capture
    let lit = regex::Regex::new(&regex::escape(pat)).expect("escaped literal");
    let mut out = String::with_capacity(s.len());
    let mut last = 0;
    let mut at = 0;
    while at <= s.len() {
        let Some(caps) = lit.captures_at(s, at) else { break };
        let m = caps.get(0).expect("group 0");
        out.push_str(&s[last..m.start()]);
        out.push_str(&expand(rep, s, &caps, &[None]));
        last = m.end();
        if m.end() == m.start() {
            // empty pattern: advance one char
            match s[m.end()..].chars().next() { Some(c) => { out.push(c); last += c.len_utf8(); at = last; } None => break }
        } else { at = m.end(); }
    }
    out.push_str(&s[last.min(s.len())..]);
    out
}

/// String.prototype.split with a regex (captures are spliced in)
pub fn split(r: &JsRegex, s: &str, limit: usize) -> Vec<Option<String>> {
    let mut out: Vec<Option<String>> = Vec::new();
    if limit == 0 { return out; }
    if s.is_empty() {
        if r.re.is_match("") { return out; }
        return vec![Some(String::new())];
    }
    let (mut p, mut q) = (0usize, 0usize);
    while q < s.len() {
        let Some(caps) = r.re.captures_at(s, q) else { break };
        let m = caps.get(0).expect("group 0");
        if m.start() >= s.len() { break; }
        if m.end() == p || m.end() == m.start() && m.start() == p {
            // empty match at the split point: advance one character
            q = m.start() + s[m.start()..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            continue;
        }
        out.push(Some(s[p..m.start()].to_string()));
        if out.len() >= limit { return out; }
        for g in 1..caps.len() {
            out.push(caps.get(g).map(|x| x.as_str().to_string()));
            if out.len() >= limit { return out; }
        }
        p = m.end();
        q = p;
    }
    out.push(Some(s[p..].to_string()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rx(s: &str, f: &str) -> Rc<JsRegex> { compile(s, f).unwrap() }

    #[test]
    fn bases_regex_unsupported() {
        for (p, f) in [("(?<=a)b", ""), ("(a)\\1", ""), ("(?=l)l", "g"), ("(?<!H)e", ""), ("\\k<x>", ""), ("[^]", ""), ("a{", "u")] {
            assert_eq!(compile(p, f).err().as_deref(), Some(UNSUPPORTED), "{p}");
        }
    }

    #[test]
    fn bases_regex_js_semantics() {
        assert!(is_match(&rx("^h", "i"), "Hello"));
        assert!(!is_match(&rx("\\d", ""), "abc"));
        assert!(!is_match(&rx("\\d", ""), "٣")); // ASCII \d as in JS
        assert!(!is_match(&rx("l", "y"), "Hello"));
        assert!(is_match(&rx("\\p{L}+", "u"), "Hello"));
        assert!(is_match(&rx("a{", ""), "a{"));
        assert!(!is_match(&rx("[/]", ""), "Hello"));
        assert_eq!(replace(&rx("o", "g"), "Hello World", "0"), "Hell0 W0rld");
        assert_eq!(replace(&rx("l", ""), "Hello World", "_"), "He_lo World");
        assert_eq!(replace(&rx("(\\d+)-(\\d+)-(\\d+)", ""), "2024-01-31", "$3.$2.$1"), "31.01.2024");
        assert_eq!(replace(&rx("(?<w>l)", ""), "Hello", "[$<w>$&$$]"), "He[ll$]lo");
        assert_eq!(replace(&rx("l", "y"), "Hello", "_"), "Hello");
        assert_eq!(replace_str("Hello", "l", "_"), "He__o");
        assert_eq!(replace_str("ab", "b", "[$&$`]"), "a[ba]");
        let sp = |p: &str, f: &str, s: &str| split(&rx(p, f), s, usize::MAX).len();
        assert_eq!(sp("\\d+", "", "a1b22c"), 3);
        assert_eq!(sp("(l)", "", "Hello World"), 7);
        assert_eq!(sp("l", "y", "Hello World"), 4);
        assert_eq!(sp("\\p{L}+", "u", "Hello World"), 3);
        assert_eq!(sp("", "", "abc"), 3);
        assert_eq!(split(&rx("x*", ""), "", usize::MAX).len(), 0);
    }

    #[test]
    fn bases_regex_linear_time() {
        // classic catastrophic-backtracking pattern stays fast on the DFA engine
        let r = rx("^(a+)+$", "");
        let s = "a".repeat(50_000) + "!";
        let t = std::time::Instant::now();
        assert!(!is_match(&r, &s));
        assert!(t.elapsed().as_secs() < 5);
        // oversized programs are refused, not built
        assert_eq!(compile("(?:a{1000}){1000}", "").err().as_deref(), Some(UNSUPPORTED));
    }
}
