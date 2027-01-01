// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* tpl::lex — split a template into text runs and command tags.

   Behaviour (Templater public docs, commands/overview.md + whitespace-control.md,
   black-box checked against Templater 2.26.0):
   - `<%` opens a tag; an optional whitespace-control char (`_` or `-`) follows,
     then optional spaces, then an optional command type: `*` (execution),
     `+` (dynamic, refused by the checker). No type = interpolation.
   - `%>` closes a tag; a `_` or `-` directly before it is the closing
     whitespace control. A `%>` inside a '…' / "…" (single line) or `…`
     string literal, or inside a block comment, does not close the tag.
   - `<%_` trims ALL whitespace at the end of the preceding text, `_%>` all
     whitespace at the start of the following text; `<%-` / `-%>` trim ONE
     line break (\r\n, \n or \r) there.
   - an unterminated tag is an error (never rendered partially). */

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagKind {
    Interp,
    Exec,
    Dynamic,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    Text(String),
    Tag { kind: TagKind, body: String, line: u32, body_line: u32 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct LexError {
    pub line: u32,
    pub msg: String,
}

/// JS `\s` / String.prototype.trim whitespace set.
pub fn is_js_ws(c: char) -> bool {
    matches!(
        c,
        '\u{9}' | '\u{a}' | '\u{b}' | '\u{c}' | '\u{d}' | ' ' | '\u{a0}' | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

fn trim_one_nl_end(s: &mut String) {
    if s.ends_with("\r\n") {
        s.truncate(s.len() - 2);
    } else if s.ends_with('\n') || s.ends_with('\r') {
        s.truncate(s.len() - 1);
    }
}
fn trim_one_nl_start(s: &mut String) {
    if s.starts_with("\r\n") {
        s.drain(..2);
    } else if s.starts_with('\n') || s.starts_with('\r') {
        s.drain(..1);
    }
}

fn is_word_or_escapable(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || is_js_ws(c) || matches!(c, '"' | '\'' | '\\' | '`')
}

/// Try to match a string literal starting at chars[i] (a quote). Returns the
/// index just past the closing quote, or None when it does not form a literal
/// (then the quote is an ordinary character for tag scanning).
fn skip_string(ch: &[char], i: usize) -> Option<usize> {
    let q = ch[i];
    let mut j = i + 1;
    while j < ch.len() {
        let c = ch[j];
        if c == '\\' {
            if j + 1 < ch.len() && is_word_or_escapable(ch[j + 1]) {
                j += 2;
                continue;
            }
            return None;
        }
        if c == q {
            return Some(j + 1);
        }
        if q != '`' && (c == '\n' || c == '\r') {
            return None;
        }
        j += 1;
    }
    None
}

pub fn lex(src: &str) -> Result<Vec<Piece>, LexError> {
    let ch: Vec<char> = src.chars().collect();
    let n = ch.len();
    let mut out: Vec<Piece> = Vec::new();
    let mut text = String::new();
    let mut pending_right: Option<char> = None; // ws-control of the previous close
    let mut line: u32 = 1;
    let mut i = 0;
    let flush = |text: &mut String, pr: Option<char>, left: Option<char>, out: &mut Vec<Piece>| {
        let mut t = std::mem::take(text);
        match pr {
            Some('_') => t = t.trim_start_matches(is_js_ws).to_string(),
            Some('-') => trim_one_nl_start(&mut t),
            _ => {}
        }
        match left {
            Some('_') => t = t.trim_end_matches(is_js_ws).to_string(),
            Some('-') => trim_one_nl_end(&mut t),
            _ => {}
        }
        if !t.is_empty() {
            out.push(Piece::Text(t));
        }
    };
    while i < n {
        if ch[i] == '<' && i + 1 < n && ch[i + 1] == '%' {
            let tag_line = line;
            let mut j = i + 2;
            let mut left = None;
            if j < n && (ch[j] == '_' || ch[j] == '-') {
                left = Some(ch[j]);
                j += 1;
            }
            let mut k = j;
            while k < n && is_js_ws(ch[k]) {
                k += 1;
            }
            let mut kind = TagKind::Interp;
            if k < n && (ch[k] == '*' || ch[k] == '+') {
                kind = if ch[k] == '*' { TagKind::Exec } else { TagKind::Dynamic };
                j = k + 1;
            }
            // count lines consumed by the opener (spaces before a type char may hold newlines)
            let mut body_line = tag_line;
            for c in &ch[i..j] {
                if *c == '\n' {
                    body_line += 1;
                }
            }
            // scan for the close
            let start = j;
            let mut close: Option<(usize, usize, Option<char>)> = None; // (body_end, after_close, right_ws)
            while j < n {
                let c = ch[j];
                if c == '\'' || c == '"' || c == '`' {
                    if let Some(e) = skip_string(&ch, j) {
                        j = e;
                        continue;
                    }
                } else if c == '/' && j + 1 < n && ch[j + 1] == '*' {
                    if let Some(p) = (j + 2..n.saturating_sub(1)).find(|&p| ch[p] == '*' && ch[p + 1] == '/') {
                        j = p + 2;
                        continue;
                    }
                } else if (c == '_' || c == '-') && j + 2 < n && ch[j + 1] == '%' && ch[j + 2] == '>' {
                    close = Some((j, j + 3, Some(c)));
                    break;
                } else if c == '%' && j + 1 < n && ch[j + 1] == '>' {
                    close = Some((j, j + 2, None));
                    break;
                }
                j += 1;
            }
            let Some((bend, after, right)) = close else {
                return Err(LexError { line: tag_line, msg: "unterminated tag: `<%` without a closing `%>`".into() });
            };
            flush(&mut text, pending_right, left, &mut out);
            pending_right = right;
            let body: String = ch[start..bend].iter().collect();
            for c in &ch[i..after] {
                if *c == '\n' {
                    line += 1;
                }
            }
            out.push(Piece::Tag { kind, body, line: tag_line, body_line });
            i = after;
            continue;
        }
        if ch[i] == '\n' {
            line += 1;
        }
        text.push(ch[i]);
        i += 1;
    }
    flush(&mut text, pending_right, None, &mut out);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tags(s: &str) -> Vec<Piece> {
        lex(s).unwrap()
    }
    fn t(s: &str) -> Piece {
        Piece::Text(s.into())
    }
    fn tag(kind: TagKind, b: &str, line: u32) -> Piece {
        Piece::Tag { kind, body: b.into(), line, body_line: line }
    }
    #[test]
    fn kinds() {
        assert_eq!(
            tags("a<% x %>b<%* y %>c<%+ z %>"),
            vec![t("a"), tag(TagKind::Interp, " x ", 1), t("b"), tag(TagKind::Exec, " y ", 1), t("c"), tag(TagKind::Dynamic, " z ", 1)]
        );
    }
    #[test]
    fn ws_control() {
        assert_eq!(tags("a \n\n<%_ x _%>\n\n b"), vec![t("a"), tag(TagKind::Interp, " x ", 3), t("b")]);
        assert_eq!(tags("a\n\n<%- x -%>\n\nb"), vec![t("a\n"), tag(TagKind::Interp, " x ", 3), t("\nb")]);
        assert_eq!(tags("a\r\n<%-* x -%>\r\nb"), vec![t("a"), tag(TagKind::Exec, " x ", 2), t("b")]);
        // `-` only trims a line break that is directly adjacent
        assert_eq!(tags("a\n <%- x -%> \nb"), vec![t("a\n "), tag(TagKind::Interp, " x ", 2), t(" \nb")]);
        assert_eq!(tags("<%_* x %>"), vec![tag(TagKind::Exec, " x ", 1)]);
    }
    #[test]
    fn close_inside_strings() {
        assert_eq!(tags("<% \"%>\" %>"), vec![tag(TagKind::Interp, " \"%>\" ", 1)]);
        assert_eq!(tags("<% '%>' %>"), vec![tag(TagKind::Interp, " '%>' ", 1)]);
        assert_eq!(tags("<% `a\n%>` %>"), vec![tag(TagKind::Interp, " `a\n%>` ", 1)]);
        assert_eq!(tags("<% /* %> */ 1 %>"), vec![tag(TagKind::Interp, " /* %> */ 1 ", 1)]);
        // unbalanced quote on the line: ordinary char, first %> closes
        assert_eq!(tags("<% don't %>x"), vec![tag(TagKind::Interp, " don't ", 1), t("x")]);
    }
    #[test]
    fn lines_and_errors() {
        let p = tags("a\nb\n<%* x\ny %>\n<% z %>");
        assert_eq!(p[1], tag(TagKind::Exec, " x\ny ", 3));
        assert_eq!(p[3], tag(TagKind::Interp, " z ", 5));
        assert_eq!(lex("x\n<% open").unwrap_err().line, 2);
        assert_eq!(tags("no tags % > <"), vec![t("no tags % > <")]);
        assert_eq!(tags(""), vec![]);
    }
}
