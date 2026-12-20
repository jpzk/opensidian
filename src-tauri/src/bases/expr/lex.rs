// SPDX-License-Identifier: GPL-3.0-or-later
/* bases/expr/lex.rs — tokens of the formula language (BASES-FMT-17, 55; fmt SPEC
   grammar). Numbers: `digit {digit} ["." {digit}] | "." digit {digit}`; the
   integer part greedily takes one `.` even with no digit after it, so `7.abs()`
   is a syntax error while `7 .abs()` / `7..abs()` work. No exponent, hex or `_`.
   A `/` starts a regex literal where an operand is expected, else it divides.
   Iterative, linear in the input; every error carries a char offset. */

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Num(f64),
    Str(String),
    Regex(String, String),
    Ident(String),
    /// operators and punctuation: || && == != < <= > >= + - * / % ! . , ( ) [ ]
    P(&'static str),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token { pub t: Tok, pub pos: usize }

#[derive(Clone, Debug, PartialEq)]
pub struct LexError { pub msg: String, pub pos: usize }

fn operand_end(t: Option<&Tok>) -> bool {
    matches!(t, Some(Tok::Num(_) | Tok::Str(_) | Tok::Regex(..) | Tok::Ident(_) | Tok::P(")") | Tok::P("]")))
}

pub fn is_ident_start(c: char) -> bool { c == '_' || c == '$' || c.is_alphabetic() }
pub fn is_ident_char(c: char) -> bool { is_ident_start(c) || c.is_ascii_digit() || c.is_numeric() }

pub const REGEX_FLAGS: &str = "dgimsuyv";

pub fn lex(src: &str) -> Result<Vec<Token>, LexError> {
    let cs: Vec<char> = src.chars().collect();
    let mut out: Vec<Token> = Vec::new();
    let mut i = 0usize;
    let err = |msg: &str, pos: usize| LexError { msg: msg.to_string(), pos };
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() { i += 1; continue; }
        let start = i;
        let prev_operand = operand_end(out.last().map(|t| &t.t));
        if c.is_ascii_digit() || (c == '.' && !prev_operand && cs.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            let mut s = String::new();
            while i < cs.len() && cs[i].is_ascii_digit() { s.push(cs[i]); i += 1; }
            if i < cs.len() && cs[i] == '.' {
                s.push('.'); i += 1;
                while i < cs.len() && cs[i].is_ascii_digit() { s.push(cs[i]); i += 1; }
            }
            // `1e3`, `0x10`, `1_000`, `5abc`: an identifier char glued to a number is an error
            if i < cs.len() && is_ident_char(cs[i]) { return Err(err("invalid number", i)); }
            let t = if s.starts_with('.') { format!("0{s}") } else if s.ends_with('.') { format!("{s}0") } else { s };
            let v: f64 = t.parse().map_err(|_| err("invalid number", start))?;
            out.push(Token { t: Tok::Num(v), pos: start });
            continue;
        }
        if is_ident_start(c) {
            let mut s = String::new();
            while i < cs.len() && is_ident_char(cs[i]) { s.push(cs[i]); i += 1; }
            out.push(Token { t: Tok::Ident(s), pos: start });
            continue;
        }
        if c == '"' || c == '\'' {
            i += 1;
            let mut s = String::new();
            loop {
                let Some(&d) = cs.get(i) else { return Err(err("unterminated string", start)) };
                i += 1;
                if d == c { break; }
                if d == '\\' {
                    let Some(&e) = cs.get(i) else { return Err(err("unterminated string", start)) };
                    i += 1;
                    match e {
                        'n' => s.push('\n'), 't' => s.push('\t'), 'r' => s.push('\r'),
                        'b' => s.push('\u{8}'), 'f' => s.push('\u{c}'), 'v' => s.push('\u{b}'),
                        '0' if !cs.get(i).is_some_and(|x| x.is_ascii_digit()) => s.push('\0'),
                        'x' => {
                            let h: String = cs.iter().skip(i).take(2).collect();
                            match (h.len() == 2).then(|| u32::from_str_radix(&h, 16).ok()).flatten() {
                                Some(v) => { s.push(char::from_u32(v).unwrap_or('\u{fffd}')); i += 2; }
                                None => return Err(err("invalid escape", i)),
                            }
                        }
                        'u' => {
                            let (v, used) = if cs.get(i) == Some(&'{') {
                                let mut j = i + 1; let mut h = String::new();
                                while j < cs.len() && cs[j] != '}' && h.len() < 8 { h.push(cs[j]); j += 1; }
                                if cs.get(j) != Some(&'}') { return Err(err("invalid escape", i)); }
                                (u32::from_str_radix(&h, 16).ok(), j + 1 - i)
                            } else {
                                let h: String = cs.iter().skip(i).take(4).collect();
                                (if h.len() == 4 { u32::from_str_radix(&h, 16).ok() } else { None }, 4)
                            };
                            let Some(v) = v else { return Err(err("invalid escape", i)) };
                            i += used;
                            // a surrogate pair written as two \u escapes
                            if (0xD800..0xDC00).contains(&v) && cs.get(i) == Some(&'\\') && cs.get(i + 1) == Some(&'u') {
                                let h: String = cs.iter().skip(i + 2).take(4).collect();
                                if let Some(lo) = u32::from_str_radix(&h, 16).ok().filter(|lo| (0xDC00..0xE000).contains(lo)) {
                                    s.push(char::from_u32(0x10000 + ((v - 0xD800) << 10) + (lo - 0xDC00)).unwrap_or('\u{fffd}'));
                                    i += 6;
                                    continue;
                                }
                            }
                            s.push(char::from_u32(v).unwrap_or('\u{fffd}'));
                        }
                        '\n' => {}
                        other => s.push(other),
                    }
                    continue;
                }
                s.push(d);
            }
            out.push(Token { t: Tok::Str(s), pos: start });
            continue;
        }
        if c == '/' && !prev_operand {
            i += 1;
            let mut pat = String::new();
            let mut in_class = false;
            loop {
                let Some(&d) = cs.get(i) else { return Err(err("unterminated regex", start)) };
                if d == '\n' { return Err(err("unterminated regex", start)); }
                i += 1;
                if d == '\\' {
                    let Some(&e) = cs.get(i) else { return Err(err("unterminated regex", start)) };
                    pat.push('\\'); pat.push(e); i += 1; continue;
                }
                if d == '[' { in_class = true; } else if d == ']' { in_class = false; } else if d == '/' && !in_class { break; }
                pat.push(d);
            }
            if pat.is_empty() { return Err(err("empty regex", start)); }
            let mut flags = String::new();
            while i < cs.len() && is_ident_char(cs[i]) {
                if !REGEX_FLAGS.contains(cs[i]) || flags.contains(cs[i]) { return Err(err("invalid regex flags", i)); }
                flags.push(cs[i]); i += 1;
            }
            out.push(Token { t: Tok::Regex(pat, flags), pos: start });
            continue;
        }
        let two: String = cs.iter().skip(i).take(2).collect();
        let p2 = ["||", "&&", "==", "!=", "<=", ">="].into_iter().find(|p| *p == two);
        if let Some(p) = p2 {
            out.push(Token { t: Tok::P(p), pos: start }); i += 2; continue;
        }
        let p1 = ["<", ">", "+", "-", "*", "/", "%", "!", ".", ",", "(", ")", "[", "]"].into_iter().find(|p| p.starts_with(c));
        match p1 {
            Some(p) => { out.push(Token { t: Tok::P(p), pos: start }); i += 1; }
            None => return Err(err("unexpected character", start)),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn toks(s: &str) -> Vec<Tok> { lex(s).unwrap().into_iter().map(|t| t.t).collect() }

    #[test]
    fn bases_lex_numbers() {
        for (s, v) in [("42", 42.0), ("2.50", 2.5), (".5", 0.5), ("5.", 5.0), ("00.5", 0.5)] {
            assert_eq!(toks(s), vec![Tok::Num(v)], "{s}");
        }
        assert_eq!(toks("1 + .5"), vec![Tok::Num(1.0), Tok::P("+"), Tok::Num(0.5)]);
        assert!(lex("1e3").is_err());
        assert!(lex("0x10").is_err());
        assert!(lex("1_000").is_err());
        // greedy INT. : `7.abs` lexes as 7. then ident (parser rejects)
        assert_eq!(toks("7.abs"), vec![Tok::Num(7.0), Tok::Ident("abs".into())]);
        assert_eq!(toks("7..abs"), vec![Tok::Num(7.0), Tok::P("."), Tok::Ident("abs".into())]);
        assert_eq!(toks("1.5.abs"), vec![Tok::Num(1.5), Tok::P("."), Tok::Ident("abs".into())]);
        assert_eq!(toks("x.y"), vec![Tok::Ident("x".into()), Tok::P("."), Tok::Ident("y".into())]);
    }

    #[test]
    fn bases_lex_strings_regex() {
        assert_eq!(toks(r#"'it\'s' "say \"hi\"" "a\tb\\c""#), vec![Tok::Str("it's".into()), Tok::Str("say \"hi\"".into()), Tok::Str("a\tb\\c".into())]);
        assert_eq!(toks(r#""é🚀""#), vec![Tok::Str("é🚀".into())]);
        assert!(lex("\"abc").is_err());
        assert_eq!(toks("/ab+c/i"), vec![Tok::Regex("ab+c".into(), "i".into())]);
        assert_eq!(toks("/[/]x/"), vec![Tok::Regex("[/]x".into(), "".into())]);
        assert!(lex("//").is_err());
        assert!(lex("/a/l").is_err());
        assert_eq!(toks("a / 2"), vec![Tok::Ident("a".into()), Tok::P("/"), Tok::Num(2.0)]);
        assert_eq!(toks("(1) / 2 / 3"), vec![Tok::P("("), Tok::Num(1.0), Tok::P(")"), Tok::P("/"), Tok::Num(2.0), Tok::P("/"), Tok::Num(3.0)]);
        assert!(lex("{").is_err());
        assert!(lex("a = b").is_err());
    }
}
