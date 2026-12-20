// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* tpl::js — tokenizer + parser for the JavaScript SUBSET that template tags
   may contain. This only builds a syntax tree; nothing here evaluates code.
   Whether a construct may run is decided by tpl::check (allow-list).

   A template is compiled as ONE program, the way Templater documents it
   (commands/execution-command.md): text runs append to `tR`, `<% e %>`
   appends `e`, `<%* … %>` code runs inline, so control flow may span tags
   (`<%* if (x) { %>text<%* } %>`). The lexer pieces are turned into one token
   stream with synthetic Emit tokens, and parsed into one statement list.
   Constructs outside the grammar are parse errors that name the construct. */

use super::lex::{Piece, TagKind};

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Num(f64),
    Str(String),
    /// template literal: cooked quasis + token streams of the ${} parts
    Tmpl(Vec<String>, Vec<Vec<Token>>),
    Regex(String, String),
    Ident(String),
    Punct(&'static str),
    /// synthetic: template text run -> `tR += "…"`
    EmitText(String),
    /// synthetic: `<% expr %>` -> `tR += expr` (token stream of the tag body)
    EmitExpr(Vec<Token>),
    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub t: Tok,
    pub line: u32,
    pub nl_before: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct JsError {
    pub line: u32,
    pub msg: String,
}
fn err<T>(line: u32, msg: impl Into<String>) -> Result<T, JsError> {
    Err(JsError { line, msg: msg.into() })
}

const PUNCTS: &[&str] = &[
    ">>>=", "...", "===", "!==", "**=", "<<=", ">>=", ">>>", "&&=", "||=", "??=", "=>", "==", "!=", "<=", ">=", "&&",
    "||", "??", "?.", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "**", "<<", ">>", "{", "}", "(", ")",
    "[", "]", ";", ",", "<", ">", "+", "-", "*", "/", "%", "&", "|", "^", "!", "~", "?", ":", "=", ".", "@", "#",
];

fn is_id_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}
fn is_id_part(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$' || c == '\u{200c}' || c == '\u{200d}'
}

/// Tokenize a JS fragment. `line` = line of the first char.
pub fn tokenize(src: &str, line: u32) -> Result<Vec<Token>, JsError> {
    let ch: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut toks = Vec::new();
    tok_into(&ch, &mut i, line, &mut toks, false, 0)?;
    Ok(toks)
}

/// regex allowed after this token? (division otherwise)
fn regex_ok(prev: Option<&Token>) -> bool {
    match prev.map(|t| &t.t) {
        None => true,
        Some(Tok::Num(_)) | Some(Tok::Str(_)) | Some(Tok::Tmpl(..)) | Some(Tok::Regex(..)) => false,
        Some(Tok::Ident(s)) => matches!(
            s.as_str(),
            "return" | "typeof" | "instanceof" | "in" | "of" | "new" | "delete" | "void" | "throw" | "case" | "do" | "else" | "await" | "yield"
        ),
        Some(Tok::Punct(p)) => !matches!(*p, ")" | "]" | "}" | "++" | "--"),
        _ => true,
    }
}

fn tok_into(ch: &[char], i: &mut usize, mut line: u32, out: &mut Vec<Token>, in_tmpl: bool, tdepth: u32) -> Result<u32, JsError> {
    if tdepth > MAX_NEST / 4 {
        return err(line, format!("template literals nested deeper than {}", MAX_NEST / 4));
    }
    let mut nl = true;
    let mut depth = 0i32;
    while *i < ch.len() {
        let c = ch[*i];
        if c == '\n' || c == '\r' || c == '\u{2028}' || c == '\u{2029}' {
            if c == '\n' || !(c == '\r' && ch.get(*i + 1) == Some(&'\n')) {
                line += 1;
            }
            nl = true;
            *i += 1;
            continue;
        }
        if super::lex::is_js_ws(c) {
            *i += 1;
            continue;
        }
        if c == '/' && ch.get(*i + 1) == Some(&'/') {
            while *i < ch.len() && !matches!(ch[*i], '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                *i += 1;
            }
            continue;
        }
        if c == '/' && ch.get(*i + 1) == Some(&'*') {
            let mut j = *i + 2;
            loop {
                if j + 1 >= ch.len() {
                    return err(line, "unterminated /* comment");
                }
                if ch[j] == '*' && ch[j + 1] == '/' {
                    break;
                }
                if ch[j] == '\n' {
                    line += 1;
                    nl = true;
                }
                j += 1;
            }
            *i = j + 2;
            continue;
        }
        let tline = line;
        let t = if c.is_ascii_digit() || (c == '.' && ch.get(*i + 1).is_some_and(|d| d.is_ascii_digit())) {
            Tok::Num(lex_num(ch, i, line)?)
        } else if c == '"' || c == '\'' {
            Tok::Str(lex_str(ch, i, line)?)
        } else if c == '`' {
            *i += 1;
            let mut quasis = Vec::new();
            let mut parts = Vec::new();
            let mut cur = String::new();
            loop {
                let Some(&d) = ch.get(*i) else { return err(tline, "unterminated template literal") };
                if d == '`' {
                    *i += 1;
                    break;
                }
                if d == '\\' {
                    cur.push_str(&lex_escape(ch, i, line)?);
                    continue;
                }
                if d == '$' && ch.get(*i + 1) == Some(&'{') {
                    *i += 2;
                    quasis.push(std::mem::take(&mut cur));
                    let mut sub = Vec::new();
                    line = tok_into(ch, i, line, &mut sub, true, tdepth + 1)?;
                    parts.push(sub);
                    continue;
                }
                if d == '\n' {
                    line += 1;
                }
                if d == '\r' {
                    // JS normalises CR and CRLF in template literals to LF
                    if ch.get(*i + 1) == Some(&'\n') {
                        *i += 1;
                    }
                    line += 1;
                    cur.push('\n');
                    *i += 1;
                    continue;
                }
                cur.push(d);
                *i += 1;
            }
            quasis.push(cur);
            Tok::Tmpl(quasis, parts)
        } else if is_id_start(c) || c == '\\' {
            if c == '\\' {
                return err(line, "unicode escapes in identifiers are not supported");
            }
            let s = *i;
            while *i < ch.len() && is_id_part(ch[*i]) {
                *i += 1;
            }
            Tok::Ident(ch[s..*i].iter().collect())
        } else if c == '/' && regex_ok(out.last()) {
            let mut j = *i + 1;
            let mut in_class = false;
            let mut pat = String::new();
            loop {
                let Some(&d) = ch.get(j) else { return err(line, "unterminated regex literal") };
                if d == '\n' || d == '\r' {
                    return err(line, "unterminated regex literal");
                }
                if d == '\\' {
                    pat.push(d);
                    if let Some(&e) = ch.get(j + 1) {
                        pat.push(e);
                    }
                    j += 2;
                    continue;
                }
                if d == '[' {
                    in_class = true;
                } else if d == ']' {
                    in_class = false;
                } else if d == '/' && !in_class {
                    break;
                }
                pat.push(d);
                j += 1;
            }
            j += 1;
            let fs = j;
            while j < ch.len() && is_id_part(ch[j]) {
                j += 1;
            }
            let flags: String = ch[fs..j].iter().collect();
            *i = j;
            Tok::Regex(pat, flags)
        } else {
            if in_tmpl {
                if c == '{' {
                    depth += 1;
                } else if c == '}' {
                    if depth == 0 {
                        *i += 1;
                        out.push(Token { t: Tok::Eof, line, nl_before: false });
                        return Ok(line);
                    }
                    depth -= 1;
                }
            }
            let rest: String = ch[*i..(*i + 4).min(ch.len())].iter().collect();
            let Some(p) = PUNCTS.iter().find(|p| rest.starts_with(**p)) else {
                return err(line, format!("unexpected character {c:?}"));
            };
            // `?.` followed by a digit is `?` + `.5`
            if *p == "?." && ch.get(*i + 2).is_some_and(|d| d.is_ascii_digit()) {
                *i += 1;
                Tok::Punct("?")
            } else {
                *i += p.chars().count();
                Tok::Punct(p)
            }
        };
        out.push(Token { t, line: tline, nl_before: nl });
        nl = false;
    }
    if in_tmpl {
        return err(line, "unterminated ${ in template literal");
    }
    Ok(line)
}

fn lex_num(ch: &[char], i: &mut usize, line: u32) -> Result<f64, JsError> {
    let s = *i;
    if ch[s] == '0' && matches!(ch.get(s + 1), Some('x' | 'X' | 'o' | 'O' | 'b' | 'B')) {
        let radix = match ch[s + 1] {
            'x' | 'X' => 16,
            'o' | 'O' => 8,
            _ => 2,
        };
        *i += 2;
        let ds = *i;
        while *i < ch.len() && (ch[*i].is_digit(radix) || ch[*i] == '_') {
            *i += 1;
        }
        let digits: String = ch[ds..*i].iter().filter(|c| **c != '_').collect();
        if digits.is_empty() {
            return err(line, "bad number literal");
        }
        let mut v = 0f64;
        for d in digits.chars() {
            v = v * radix as f64 + d.to_digit(radix).unwrap_or(0) as f64;
        }
        return check_num_end(ch, i, line, v);
    }
    while *i < ch.len() && (ch[*i].is_ascii_digit() || ch[*i] == '_') {
        *i += 1;
    }
    if ch.get(*i) == Some(&'.') {
        *i += 1;
        while *i < ch.len() && (ch[*i].is_ascii_digit() || ch[*i] == '_') {
            *i += 1;
        }
    }
    if matches!(ch.get(*i), Some('e' | 'E')) {
        let save = *i;
        *i += 1;
        if matches!(ch.get(*i), Some('+' | '-')) {
            *i += 1;
        }
        if ch.get(*i).is_some_and(|d| d.is_ascii_digit()) {
            while *i < ch.len() && ch[*i].is_ascii_digit() {
                *i += 1;
            }
        } else {
            *i = save;
        }
    }
    if ch.get(*i) == Some(&'n') {
        return err(line, "BigInt literals are not supported");
    }
    let txt: String = ch[s..*i].iter().filter(|c| **c != '_').collect();
    let v: f64 = txt.parse().map_err(|_| JsError { line, msg: "bad number literal".into() })?;
    check_num_end(ch, i, line, v)
}
fn check_num_end(ch: &[char], i: &mut usize, line: u32, v: f64) -> Result<f64, JsError> {
    if ch.get(*i).is_some_and(|c| is_id_start(*c) || c.is_ascii_digit()) {
        return err(line, "identifier directly after number literal");
    }
    Ok(v)
}

fn lex_escape(ch: &[char], i: &mut usize, line: u32) -> Result<String, JsError> {
    // ch[*i] == '\\'
    *i += 1;
    let Some(&e) = ch.get(*i) else { return err(line, "bad escape") };
    *i += 1;
    let hex = |s: &[char]| -> Option<u32> {
        let t: String = s.iter().collect();
        u32::from_str_radix(&t, 16).ok()
    };
    Ok(match e {
        'n' => "\n".into(),
        't' => "\t".into(),
        'r' => "\r".into(),
        'b' => "\u{8}".into(),
        'f' => "\u{c}".into(),
        'v' => "\u{b}".into(),
        '0' if !ch.get(*i).is_some_and(|d| d.is_ascii_digit()) => "\0".into(),
        '1'..='9' => return err(line, "octal escapes are not supported"),
        'x' => {
            let v = ch.get(*i..*i + 2).and_then(hex).ok_or(JsError { line, msg: "bad \\x escape".into() })?;
            *i += 2;
            char::from_u32(v).map(String::from).unwrap_or_default()
        }
        'u' => {
            let v = if ch.get(*i) == Some(&'{') {
                let close = (*i..ch.len()).find(|&p| ch[p] == '}').ok_or(JsError { line, msg: "bad \\u escape".into() })?;
                let v = hex(&ch[*i + 1..close]).ok_or(JsError { line, msg: "bad \\u escape".into() })?;
                *i = close + 1;
                v
            } else {
                let v = ch.get(*i..*i + 4).and_then(hex).ok_or(JsError { line, msg: "bad \\u escape".into() })?;
                *i += 4;
                v
            };
            match char::from_u32(v) {
                Some(c) => c.to_string(),
                None => return err(line, "lone surrogate escapes are not supported"),
            }
        }
        '\r' => {
            if ch.get(*i) == Some(&'\n') {
                *i += 1;
            }
            String::new()
        }
        '\n' | '\u{2028}' | '\u{2029}' => String::new(),
        c => c.to_string(),
    })
}

fn lex_str(ch: &[char], i: &mut usize, line: u32) -> Result<String, JsError> {
    let q = ch[*i];
    *i += 1;
    let mut s = String::new();
    loop {
        let Some(&c) = ch.get(*i) else { return err(line, "unterminated string literal") };
        if c == q {
            *i += 1;
            return Ok(s);
        }
        if c == '\n' || c == '\r' {
            return err(line, "unterminated string literal");
        }
        if c == '\\' {
            s.push_str(&lex_escape(ch, i, line)?);
            continue;
        }
        s.push(c);
        *i += 1;
    }
}

// ---------------------------------------------------------------- AST

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub k: Ek,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Ek {
    Num(f64),
    Str(String),
    Tmpl(Vec<String>, Vec<Expr>),
    /// tagged template `tag\`…\`` (always refused by the checker)
    Tagged(Box<Expr>),
    Regex(String, String),
    Bool(bool),
    Null,
    Ident(String),
    This,
    /// array hole `[a, , b]`
    Hole,
    Array(Vec<Expr>),
    Object(Vec<Prop>),
    Spread(Box<Expr>),
    /// obj.name (optional = `?.`)
    Member(Box<Expr>, String, bool),
    /// obj[expr]
    Index(Box<Expr>, Box<Expr>, bool),
    Call(Box<Expr>, Vec<Expr>, bool),
    New(Box<Expr>, Vec<Expr>),
    Unary(&'static str, Box<Expr>),
    /// ++/-- : (op, prefix, target)
    Update(&'static str, bool, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Logical(&'static str, Box<Expr>, Box<Expr>),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    Assign(&'static str, Box<Pat>, Box<Expr>),
    Seq(Vec<Expr>),
    Arrow(Box<Func>),
    Function(Box<Func>),
    Await(Box<Expr>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum PropKey {
    Name(String),
    Computed(Expr),
}
#[derive(Debug, Clone, PartialEq)]
pub enum Prop {
    KV(PropKey, Expr),
    Spread(Expr),
    /// method shorthand / getter / setter: parsed so the checker can name it
    Method(PropKey, Box<Func>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Pat {
    Id(String, u32),
    /// assignment target that is a member expression (obj.x = …)
    Expr(Expr),
    Array(Vec<Option<Pat>>, Option<Box<Pat>>),
    Object(Vec<(PropKey, Pat)>, Option<Box<Pat>>),
    Default(Box<Pat>, Expr),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Func {
    pub name: Option<String>,
    pub params: Vec<Pat>,
    pub rest: Option<Pat>,
    pub body: FuncBody,
    pub is_async: bool,
    pub line: u32,
}
#[derive(Debug, Clone, PartialEq)]
pub enum FuncBody {
    Expr(Expr),
    Block(Vec<Stmt>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclKind {
    Let,
    Const,
    Var,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stmt {
    pub k: Sk,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Sk {
    Decl(DeclKind, Vec<(Pat, Option<Expr>)>),
    Expr(Expr),
    EmitText(String),
    EmitExpr(Expr),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    Block(Vec<Stmt>),
    For(Option<Box<Stmt>>, Option<Expr>, Option<Expr>, Box<Stmt>),
    /// for (kind pat of/in expr) body ; bool = is_of
    ForOf(Option<DeclKind>, Pat, Expr, Box<Stmt>, bool),
    While(Expr, Box<Stmt>),
    DoWhile(Box<Stmt>, Expr),
    Break(Option<String>),
    Continue(Option<String>),
    Return(Option<Expr>),
    Throw(Expr),
    Try(Vec<Stmt>, Option<(Option<Pat>, Vec<Stmt>)>, Option<Vec<Stmt>>),
    Switch(Expr, Vec<(Option<Expr>, Vec<Stmt>)>),
    FuncDecl(Box<Func>),
    Empty,
}

// ---------------------------------------------------------------- parser

pub const MAX_NEST: u32 = 200;

pub struct Parser {
    toks: Vec<Token>,
    p: usize,
    depth: u32,
}

/// Build the single program token stream from lexer pieces.
pub fn program_tokens(pieces: &[Piece]) -> Result<Vec<Token>, JsError> {
    let mut out = Vec::new();
    let mut line = 1;
    for pc in pieces {
        match pc {
            Piece::Text(s) => {
                out.push(Token { t: Tok::EmitText(s.clone()), line, nl_before: true });
                line += s.matches('\n').count() as u32;
            }
            Piece::Tag { kind, body, line: tl, body_line } => {
                line = *tl + body.matches('\n').count() as u32;
                match kind {
                    TagKind::Interp => {
                        let t = tokenize(body, *body_line)?;
                        out.push(Token { t: Tok::EmitExpr(t), line: *tl, nl_before: true });
                    }
                    TagKind::Exec => {
                        let mut t = tokenize(body, *body_line)?;
                        if let Some(f) = t.first_mut() {
                            f.nl_before = true;
                        }
                        out.extend(t);
                    }
                    TagKind::Dynamic => return err(*tl, "`<%+` dynamic commands are not supported (rendering must never execute on view)"),
                }
            }
        }
    }
    Ok(out)
}

pub fn parse_program(pieces: &[Piece]) -> Result<Vec<Stmt>, JsError> {
    let toks = program_tokens(pieces)?;
    Parser::new(toks).program()
}

/// Parse a single expression (used for tests and tooling).
pub fn parse_expr_src(src: &str) -> Result<Expr, JsError> {
    let mut p = Parser::new(tokenize(src, 1)?);
    let e = p.expr()?;
    p.expect_eof()?;
    Ok(e)
}

const RESERVED: &[&str] = &[
    "break", "case", "catch", "class", "const", "continue", "debugger", "default", "delete", "do", "else", "export", "extends",
    "finally", "for", "function", "if", "import", "in", "instanceof", "new", "return", "super", "switch", "this", "throw", "try",
    "typeof", "var", "void", "while", "with", "yield", "enum", "null", "true", "false",
];

impl Parser {
    pub fn new(mut toks: Vec<Token>) -> Parser {
        let line = toks.last().map(|t| t.line).unwrap_or(1);
        if !matches!(toks.last().map(|t| &t.t), Some(Tok::Eof)) {
            toks.push(Token { t: Tok::Eof, line, nl_before: true });
        }
        Parser { toks, p: 0, depth: 0 }
    }
    fn peek(&self) -> &Tok {
        &self.toks[self.p].t
    }
    fn peek_at(&self, n: usize) -> &Tok {
        &self.toks[(self.p + n).min(self.toks.len() - 1)].t
    }
    fn line(&self) -> u32 {
        self.toks[self.p].line
    }
    fn nl(&self) -> bool {
        self.toks[self.p].nl_before
    }
    fn next(&mut self) -> Token {
        let t = self.toks[self.p].clone();
        if self.p < self.toks.len() - 1 {
            self.p += 1;
        }
        t
    }
    fn is_p(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Punct(p) if *p == s)
    }
    fn is_kw(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Ident(p) if p == s)
    }
    fn eat_p(&mut self, s: &str) -> bool {
        if self.is_p(s) {
            self.next();
            true
        } else {
            false
        }
    }
    fn eat_kw(&mut self, s: &str) -> bool {
        if self.is_kw(s) {
            self.next();
            true
        } else {
            false
        }
    }
    fn expect_p(&mut self, s: &str) -> Result<(), JsError> {
        if self.eat_p(s) {
            Ok(())
        } else {
            err(self.line(), format!("expected `{s}`, found {}", self.desc()))
        }
    }
    fn expect_eof(&self) -> Result<(), JsError> {
        if matches!(self.peek(), Tok::Eof) {
            Ok(())
        } else {
            err(self.line(), format!("unexpected {}", self.desc()))
        }
    }
    fn desc(&self) -> String {
        match self.peek() {
            Tok::Num(n) => format!("number {n}"),
            Tok::Str(_) => "string".into(),
            Tok::Tmpl(..) => "template literal".into(),
            Tok::Regex(..) => "regex".into(),
            Tok::Ident(s) => format!("`{s}`"),
            Tok::Punct(p) => format!("`{p}`"),
            Tok::EmitText(_) => "template text (tag ended inside an expression)".into(),
            Tok::EmitExpr(_) => "`<% … %>` tag (tag ended inside an expression)".into(),
            Tok::Eof => "end of template".into(),
        }
    }
    fn enter(&mut self) -> Result<(), JsError> {
        self.depth += 1;
        if self.depth > MAX_NEST {
            self.depth -= 1;
            return err(self.line(), format!("nesting deeper than {MAX_NEST}"));
        }
        Ok(())
    }
    fn ident_name(&mut self) -> Result<String, JsError> {
        match self.peek().clone() {
            Tok::Ident(s) => {
                self.next();
                Ok(s)
            }
            _ => err(self.line(), format!("expected a name, found {}", self.desc())),
        }
    }
    fn binding_ident(&mut self) -> Result<String, JsError> {
        let l = self.line();
        let s = self.ident_name()?;
        if RESERVED.contains(&s.as_str()) {
            return err(l, format!("`{s}` is a reserved word"));
        }
        Ok(s)
    }
    /// automatic semicolon insertion (simplified, ES rules for the subset)
    fn semi(&mut self) -> Result<(), JsError> {
        if self.eat_p(";") {
            return Ok(());
        }
        if self.is_p("}") || matches!(self.peek(), Tok::Eof | Tok::EmitText(_) | Tok::EmitExpr(_)) || self.nl() {
            return Ok(());
        }
        err(self.line(), format!("expected `;`, found {}", self.desc()))
    }

    pub fn program(&mut self) -> Result<Vec<Stmt>, JsError> {
        let mut v = Vec::new();
        while !matches!(self.peek(), Tok::Eof) {
            if self.is_p("}") {
                return err(self.line(), "unmatched `}`");
            }
            v.push(self.stmt()?);
        }
        Ok(v)
    }

    fn block_body(&mut self) -> Result<Vec<Stmt>, JsError> {
        self.expect_p("{")?;
        let mut v = Vec::new();
        while !self.is_p("}") {
            if matches!(self.peek(), Tok::Eof) {
                return err(self.line(), "unclosed `{` (missing `}`)");
            }
            v.push(self.stmt()?);
        }
        self.next();
        Ok(v)
    }

    fn stmt(&mut self) -> Result<Stmt, JsError> {
        self.enter()?;
        let r = self.stmt_inner();
        self.depth -= 1;
        r
    }

    fn stmt_inner(&mut self) -> Result<Stmt, JsError> {
        let line = self.line();
        let mk = |k| Ok(Stmt { k, line });
        match self.peek().clone() {
            Tok::EmitText(s) => {
                self.next();
                return mk(Sk::EmitText(s));
            }
            Tok::EmitExpr(ts) => {
                self.next();
                if ts.is_empty() {
                    return err(line, "empty `<% %>` tag");
                }
                let mut sub = Parser::new(ts);
                sub.depth = self.depth;
                let e = sub.expr()?;
                sub.eat_p(";");
                sub.expect_eof()?;
                return mk(Sk::EmitExpr(e));
            }
            Tok::Punct("{") => return mk(Sk::Block(self.block_body()?)),
            Tok::Punct(";") => {
                self.next();
                return mk(Sk::Empty);
            }
            Tok::Ident(kw) => match kw.as_str() {
                "let" | "const" | "var" => {
                    // `let` as an identifier (let = 1) is not supported anyway
                    let d = self.decl()?;
                    self.semi()?;
                    return mk(d);
                }
                "if" => {
                    self.next();
                    self.expect_p("(")?;
                    let c = self.expr()?;
                    self.expect_p(")")?;
                    let t = self.stmt()?;
                    let e = if self.eat_kw("else") { Some(Box::new(self.stmt()?)) } else { None };
                    return mk(Sk::If(c, Box::new(t), e));
                }
                "for" => return self.for_stmt(),
                "while" => {
                    self.next();
                    self.expect_p("(")?;
                    let c = self.expr()?;
                    self.expect_p(")")?;
                    let b = self.stmt()?;
                    return mk(Sk::While(c, Box::new(b)));
                }
                "do" => {
                    self.next();
                    let b = self.stmt()?;
                    if !self.eat_kw("while") {
                        return err(self.line(), "expected `while` after do-block");
                    }
                    self.expect_p("(")?;
                    let c = self.expr()?;
                    self.expect_p(")")?;
                    self.eat_p(";");
                    return mk(Sk::DoWhile(Box::new(b), c));
                }
                "break" | "continue" => {
                    self.next();
                    let label = match self.peek() {
                        Tok::Ident(l) if !self.nl() => Some(l.clone()),
                        _ => None,
                    };
                    if label.is_some() {
                        self.next();
                    }
                    self.semi()?;
                    return mk(if kw == "break" { Sk::Break(label) } else { Sk::Continue(label) });
                }
                "return" => {
                    self.next();
                    let e = if self.is_p(";") || self.is_p("}") || self.nl() || matches!(self.peek(), Tok::Eof | Tok::EmitText(_) | Tok::EmitExpr(_)) {
                        None
                    } else {
                        Some(self.expr()?)
                    };
                    self.semi()?;
                    return mk(Sk::Return(e));
                }
                "throw" => {
                    self.next();
                    let e = self.expr()?;
                    self.semi()?;
                    return mk(Sk::Throw(e));
                }
                "try" => {
                    self.next();
                    let b = self.block_body()?;
                    let mut c = None;
                    if self.eat_kw("catch") {
                        let p = if self.eat_p("(") {
                            let p = self.pattern()?;
                            self.expect_p(")")?;
                            Some(p)
                        } else {
                            None
                        };
                        c = Some((p, self.block_body()?));
                    }
                    let f = if self.eat_kw("finally") { Some(self.block_body()?) } else { None };
                    if c.is_none() && f.is_none() {
                        return err(line, "`try` without catch or finally");
                    }
                    return mk(Sk::Try(b, c, f));
                }
                "switch" => {
                    self.next();
                    self.expect_p("(")?;
                    let d = self.expr()?;
                    self.expect_p(")")?;
                    self.expect_p("{")?;
                    let mut cases = Vec::new();
                    while !self.eat_p("}") {
                        let t = if self.eat_kw("case") {
                            Some(self.expr()?)
                        } else if self.eat_kw("default") {
                            None
                        } else {
                            return err(self.line(), format!("expected `case`, found {}", self.desc()));
                        };
                        self.expect_p(":")?;
                        let mut body = Vec::new();
                        while !self.is_kw("case") && !self.is_kw("default") && !self.is_p("}") {
                            if matches!(self.peek(), Tok::Eof) {
                                return err(self.line(), "unclosed switch");
                            }
                            body.push(self.stmt()?);
                        }
                        cases.push((t, body));
                    }
                    return mk(Sk::Switch(d, cases));
                }
                "function" => {
                    let f = self.function(false)?;
                    if f.name.is_none() {
                        return err(line, "function declaration needs a name");
                    }
                    return mk(Sk::FuncDecl(Box::new(f)));
                }
                "async" if matches!(self.peek_at(1), Tok::Ident(f) if f == "function") => {
                    self.next();
                    let f = self.function(true)?;
                    return mk(Sk::FuncDecl(Box::new(f)));
                }
                "class" | "with" | "import" | "export" | "debugger" => {
                    return err(line, format!("`{kw}` is not supported"));
                }
                _ => {
                    if matches!(self.peek_at(1), Tok::Punct(":")) && !RESERVED.contains(&kw.as_str()) {
                        return err(line, "labelled statements are not supported");
                    }
                }
            },
            _ => {}
        }
        let e = self.expr()?;
        self.semi()?;
        mk(Sk::Expr(e))
    }

    fn decl(&mut self) -> Result<Sk, JsError> {
        let kind = match self.ident_name()?.as_str() {
            "let" => DeclKind::Let,
            "const" => DeclKind::Const,
            _ => DeclKind::Var,
        };
        let mut v = Vec::new();
        loop {
            let p = self.pattern()?;
            let init = if self.eat_p("=") { Some(self.assign()?) } else { None };
            v.push((p, init));
            if !self.eat_p(",") {
                break;
            }
        }
        Ok(Sk::Decl(kind, v))
    }

    fn for_stmt(&mut self) -> Result<Stmt, JsError> {
        let line = self.line();
        self.next();
        if self.is_kw("await") {
            return err(line, "`for await` is not supported");
        }
        self.expect_p("(")?;
        // for (const x of …) / for (x of …)
        let kind = match self.peek() {
            Tok::Ident(k) if k == "let" || k == "const" || k == "var" => Some(match k.as_str() {
                "let" => DeclKind::Let,
                "const" => DeclKind::Const,
                _ => DeclKind::Var,
            }),
            _ => None,
        };
        let save = self.p;
        if kind.is_some() {
            self.next();
        }
        if let Ok(pat) = self.pattern() {
            let of = self.is_kw("of");
            if of || self.is_kw("in") {
                self.next();
                let e = if of { self.assign()? } else { self.expr()? };
                self.expect_p(")")?;
                let b = self.stmt()?;
                return Ok(Stmt { k: Sk::ForOf(kind, pat, e, Box::new(b), of), line });
            }
        }
        self.p = save;
        let init = if self.is_p(";") {
            None
        } else if kind.is_some() {
            let l = self.line();
            Some(Box::new(Stmt { k: self.decl()?, line: l }))
        } else {
            let l = self.line();
            Some(Box::new(Stmt { k: Sk::Expr(self.expr()?), line: l }))
        };
        self.expect_p(";")?;
        let test = if self.is_p(";") { None } else { Some(self.expr()?) };
        self.expect_p(";")?;
        let upd = if self.is_p(")") { None } else { Some(self.expr()?) };
        self.expect_p(")")?;
        let b = self.stmt()?;
        Ok(Stmt { k: Sk::For(init, test, upd, Box::new(b)), line })
    }

    fn function(&mut self, is_async: bool) -> Result<Func, JsError> {
        let line = self.line();
        self.next(); // function
        if self.is_p("*") {
            return err(line, "generator functions are not supported");
        }
        let name = if let Tok::Ident(_) = self.peek() { Some(self.binding_ident()?) } else { None };
        let (params, rest) = self.params()?;
        let body = FuncBody::Block(self.block_body()?);
        Ok(Func { name, params, rest, body, is_async, line })
    }

    fn params(&mut self) -> Result<(Vec<Pat>, Option<Pat>), JsError> {
        self.expect_p("(")?;
        let mut ps = Vec::new();
        let mut rest = None;
        while !self.eat_p(")") {
            if self.eat_p("...") {
                rest = Some(self.pattern()?);
                self.eat_p(",");
                self.expect_p(")")?;
                break;
            }
            let mut p = self.pattern()?;
            if self.eat_p("=") {
                p = Pat::Default(Box::new(p), self.assign()?);
            }
            ps.push(p);
            if !self.eat_p(",") {
                self.expect_p(")")?;
                break;
            }
        }
        Ok((ps, rest))
    }

    fn pattern(&mut self) -> Result<Pat, JsError> {
        self.enter()?;
        let r = self.pattern_inner();
        self.depth -= 1;
        r
    }
    fn pattern_inner(&mut self) -> Result<Pat, JsError> {
        let line = self.line();
        if self.eat_p("[") {
            let mut v = Vec::new();
            let mut rest = None;
            while !self.eat_p("]") {
                if self.is_p(",") {
                    self.next();
                    v.push(None);
                    continue;
                }
                if self.eat_p("...") {
                    rest = Some(Box::new(self.pattern()?));
                    self.expect_p("]")?;
                    break;
                }
                let mut p = self.pattern()?;
                if self.eat_p("=") {
                    p = Pat::Default(Box::new(p), self.assign()?);
                }
                v.push(Some(p));
                if !self.eat_p(",") {
                    self.expect_p("]")?;
                    break;
                }
            }
            return Ok(Pat::Array(v, rest));
        }
        if self.eat_p("{") {
            let mut v = Vec::new();
            let mut rest = None;
            while !self.eat_p("}") {
                if self.eat_p("...") {
                    rest = Some(Box::new(Pat::Id(self.binding_ident()?, self.line())));
                    self.expect_p("}")?;
                    break;
                }
                let l = self.line();
                let key = self.prop_key()?;
                let mut p = if self.eat_p(":") {
                    self.pattern()?
                } else {
                    match &key {
                        PropKey::Name(n) => Pat::Id(n.clone(), l),
                        _ => return err(l, "computed key needs `: pattern`"),
                    }
                };
                if self.eat_p("=") {
                    p = Pat::Default(Box::new(p), self.assign()?);
                }
                v.push((key, p));
                if !self.eat_p(",") {
                    self.expect_p("}")?;
                    break;
                }
            }
            return Ok(Pat::Object(v, rest));
        }
        Ok(Pat::Id(self.binding_ident()?, line))
    }

    fn prop_key(&mut self) -> Result<PropKey, JsError> {
        match self.peek().clone() {
            Tok::Ident(s) => {
                self.next();
                Ok(PropKey::Name(s))
            }
            Tok::Str(s) => {
                self.next();
                Ok(PropKey::Name(s))
            }
            Tok::Num(n) => {
                self.next();
                Ok(PropKey::Name(super::date::js_num_to_string(n)))
            }
            Tok::Punct("[") => {
                self.next();
                let e = self.assign()?;
                self.expect_p("]")?;
                Ok(PropKey::Computed(e))
            }
            _ => err(self.line(), format!("expected a property name, found {}", self.desc())),
        }
    }

    // ---- expressions
    pub fn expr(&mut self) -> Result<Expr, JsError> {
        let line = self.line();
        let e = self.assign()?;
        if self.is_p(",") {
            let mut v = vec![e];
            while self.eat_p(",") {
                v.push(self.assign()?);
            }
            return Ok(Expr { k: Ek::Seq(v), line });
        }
        Ok(e)
    }

    fn is_arrow_ahead(&self) -> bool {
        // at `(`: find matching `)` then `=>`
        let mut d = 0i32;
        let mut j = self.p;
        while j < self.toks.len() {
            match &self.toks[j].t {
                Tok::Punct("(") | Tok::Punct("[") | Tok::Punct("{") => d += 1,
                Tok::Punct(")") | Tok::Punct("]") | Tok::Punct("}") => {
                    d -= 1;
                    if d == 0 {
                        return matches!(self.toks.get(j + 1).map(|t| &t.t), Some(Tok::Punct("=>"))) && !self.toks[j + 1].nl_before;
                    }
                }
                Tok::Eof | Tok::EmitText(_) | Tok::EmitExpr(_) => return false,
                _ => {}
            }
            j += 1;
        }
        false
    }

    fn arrow(&mut self, is_async: bool) -> Result<Expr, JsError> {
        let line = self.line();
        let (params, rest) = if self.is_p("(") {
            self.params()?
        } else {
            (vec![Pat::Id(self.binding_ident()?, line)], None)
        };
        self.expect_p("=>")?;
        let body = if self.is_p("{") { FuncBody::Block(self.block_body()?) } else { FuncBody::Expr(self.assign()?) };
        Ok(Expr { k: Ek::Arrow(Box::new(Func { name: None, params, rest, body, is_async, line })), line })
    }

    fn assign(&mut self) -> Result<Expr, JsError> {
        self.enter()?;
        let r = self.assign_inner();
        self.depth -= 1;
        r
    }
    fn assign_inner(&mut self) -> Result<Expr, JsError> {
        let line = self.line();
        // arrows
        match self.peek().clone() {
            Tok::Ident(s) if s == "async" && !self.toks[self.p + 1].nl_before => {
                if let Tok::Ident(_) = self.peek_at(1) {
                    if matches!(self.peek_at(2), Tok::Punct("=>")) {
                        self.next();
                        return self.arrow(true);
                    }
                }
                if matches!(self.peek_at(1), Tok::Punct("(")) {
                    let save = self.p;
                    self.next();
                    if self.is_arrow_ahead() {
                        return self.arrow(true);
                    }
                    self.p = save;
                }
            }
            Tok::Ident(s) if !RESERVED.contains(&s.as_str()) && matches!(self.peek_at(1), Tok::Punct("=>")) => {
                return self.arrow(false);
            }
            Tok::Punct("(") if self.is_arrow_ahead() => return self.arrow(false),
            Tok::Ident(s) if s == "yield" => return err(line, "`yield` is not supported"),
            _ => {}
        }
        let lhs = self.cond()?;
        let op = match self.peek() {
            Tok::Punct(p) if matches!(*p, "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "**=" | "<<=" | ">>=" | ">>>=" | "&=" | "|=" | "^=" | "&&=" | "||=" | "??=") => *p,
            _ => return Ok(lhs),
        };
        self.next();
        let target = if op == "=" { self.to_pat(lhs)? } else { self.to_simple_target(lhs)? };
        let rhs = self.assign()?;
        Ok(Expr { k: Ek::Assign(op, Box::new(target), Box::new(rhs)), line })
    }

    fn to_simple_target(&self, e: Expr) -> Result<Pat, JsError> {
        match e.k {
            Ek::Ident(n) => Ok(Pat::Id(n, e.line)),
            Ek::Member(_, _, false) | Ek::Index(_, _, false) => Ok(Pat::Expr(e)),
            _ => err(e.line, "invalid assignment target"),
        }
    }
    fn to_pat(&self, e: Expr) -> Result<Pat, JsError> {
        match e.k {
            Ek::Array(items) => {
                let mut v = Vec::new();
                let mut rest = None;
                let n = items.len();
                for (i, it) in items.into_iter().enumerate() {
                    match it.k {
                        Ek::Spread(x) if i + 1 == n => rest = Some(Box::new(self.to_pat(*x)?)),
                        Ek::Hole => v.push(None),
                        _ => v.push(Some(self.to_pat(it)?)),
                    }
                }
                Ok(Pat::Array(v, rest))
            }
            Ek::Object(props) => {
                let mut v = Vec::new();
                let mut rest = None;
                for p in props {
                    match p {
                        Prop::KV(k, val) => v.push((k, self.to_pat(val)?)),
                        Prop::Spread(x) => rest = Some(Box::new(self.to_pat(x)?)),
                        Prop::Method(..) => return err(e.line, "invalid destructuring target"),
                    }
                }
                Ok(Pat::Object(v, rest))
            }
            Ek::Assign("=", p, d) => Ok(Pat::Default(p, *d)),
            _ => self.to_simple_target(e),
        }
    }

    fn cond(&mut self) -> Result<Expr, JsError> {
        let line = self.line();
        let c = self.binary(0)?;
        if self.eat_p("?") {
            let a = self.assign()?;
            self.expect_p(":")?;
            let b = self.assign()?;
            return Ok(Expr { k: Ek::Cond(Box::new(c), Box::new(a), Box::new(b)), line });
        }
        Ok(c)
    }

    fn binop(&self) -> Option<(&'static str, u8)> {
        let p = match self.peek() {
            Tok::Punct(p) => *p,
            Tok::Ident(s) if s == "instanceof" => "instanceof",
            Tok::Ident(s) if s == "in" => "in",
            _ => return None,
        };
        let prec = match p {
            "??" => 1,
            "||" => 2,
            "&&" => 3,
            "|" => 4,
            "^" => 5,
            "&" => 6,
            "==" | "!=" | "===" | "!==" => 7,
            "<" | ">" | "<=" | ">=" | "instanceof" | "in" => 8,
            "<<" | ">>" | ">>>" => 9,
            "+" | "-" => 10,
            "*" | "/" | "%" => 11,
            "**" => 12,
            _ => return None,
        };
        Some((p, prec))
    }

    fn binary(&mut self, min: u8) -> Result<Expr, JsError> {
        self.enter()?;
        let line = self.line();
        let mut l = self.unary()?;
        while let Some((op, prec)) = self.binop() {
            if prec < min {
                break;
            }
            self.next();
            // ** is right-assoc
            let r = if op == "**" { self.binary(prec)? } else { self.binary(prec + 1)? };
            let k = if matches!(op, "&&" | "||" | "??") { Ek::Logical(op, Box::new(l), Box::new(r)) } else { Ek::Binary(op, Box::new(l), Box::new(r)) };
            l = Expr { k, line };
        }
        self.depth -= 1;
        Ok(l)
    }

    fn unary(&mut self) -> Result<Expr, JsError> {
        self.enter()?;
        let r = self.unary_inner();
        self.depth -= 1;
        r
    }
    fn unary_inner(&mut self) -> Result<Expr, JsError> {
        let line = self.line();
        let op: Option<&'static str> = match self.peek() {
            Tok::Punct(p) if matches!(*p, "!" | "-" | "+" | "~") => Some(p),
            Tok::Ident(s) if s == "typeof" => Some("typeof"),
            Tok::Ident(s) if s == "void" => Some("void"),
            Tok::Ident(s) if s == "delete" => Some("delete"),
            _ => None,
        };
        if let Some(op) = op {
            self.next();
            let e = self.unary()?;
            if matches!(self.peek(), Tok::Punct("**")) {
                return err(line, "unary operator before `**` needs parentheses");
            }
            return Ok(Expr { k: Ek::Unary(op, Box::new(e)), line });
        }
        if self.is_kw("await") {
            self.next();
            let e = self.unary()?;
            return Ok(Expr { k: Ek::Await(Box::new(e)), line });
        }
        if self.is_p("++") || self.is_p("--") {
            let op = if self.is_p("++") { "++" } else { "--" };
            self.next();
            let e = self.unary()?;
            let t = self.to_simple_target(e)?;
            return Ok(Expr { k: Ek::Update(op, true, Box::new(pat_expr(t))), line });
        }
        let e = self.postfix()?;
        if (self.is_p("++") || self.is_p("--")) && !self.nl() {
            let op = if self.is_p("++") { "++" } else { "--" };
            self.next();
            let t = self.to_simple_target(e)?;
            return Ok(Expr { k: Ek::Update(op, false, Box::new(pat_expr(t))), line });
        }
        Ok(e)
    }

    fn args(&mut self) -> Result<Vec<Expr>, JsError> {
        // at `(`
        self.expect_p("(")?;
        let mut v = Vec::new();
        while !self.eat_p(")") {
            let l = self.line();
            if self.eat_p("...") {
                let e = self.assign()?;
                v.push(Expr { k: Ek::Spread(Box::new(e)), line: l });
            } else {
                v.push(self.assign()?);
            }
            if !self.eat_p(",") {
                self.expect_p(")")?;
                break;
            }
        }
        Ok(v)
    }

    fn postfix(&mut self) -> Result<Expr, JsError> {
        let line = self.line();
        let mut e = if self.is_kw("new") {
            self.next();
            if self.eat_p(".") {
                return err(line, "`new.target` is not supported");
            }
            // callee: primary + member accesses (no calls)
            let mut c = self.primary()?;
            loop {
                if self.eat_p(".") {
                    let n = self.ident_name()?;
                    c = Expr { k: Ek::Member(Box::new(c), n, false), line };
                } else if self.eat_p("[") {
                    let i = self.expr()?;
                    self.expect_p("]")?;
                    c = Expr { k: Ek::Index(Box::new(c), Box::new(i), false), line };
                } else {
                    break;
                }
            }
            let a = if self.is_p("(") { self.args()? } else { Vec::new() };
            Expr { k: Ek::New(Box::new(c), a), line }
        } else {
            self.primary()?
        };
        loop {
            let l = self.line();
            if self.eat_p(".") {
                if self.is_p("#") {
                    return err(l, "private names are not supported");
                }
                let n = self.ident_name()?;
                e = Expr { k: Ek::Member(Box::new(e), n, false), line: l };
            } else if self.eat_p("?.") {
                if self.is_p("(") {
                    let a = self.args()?;
                    e = Expr { k: Ek::Call(Box::new(e), a, true), line: l };
                } else if self.eat_p("[") {
                    let i = self.expr()?;
                    self.expect_p("]")?;
                    e = Expr { k: Ek::Index(Box::new(e), Box::new(i), true), line: l };
                } else {
                    let n = self.ident_name()?;
                    e = Expr { k: Ek::Member(Box::new(e), n, true), line: l };
                }
            } else if self.is_p("[") {
                self.next();
                let i = self.expr()?;
                self.expect_p("]")?;
                e = Expr { k: Ek::Index(Box::new(e), Box::new(i), false), line: l };
            } else if self.is_p("(") {
                let a = self.args()?;
                e = Expr { k: Ek::Call(Box::new(e), a, false), line: l };
            } else if let Tok::Tmpl(..) = self.peek() {
                // tagged template (never allowed; parsed so it can be named)
                self.primary()?;
                e = Expr { k: Ek::Tagged(Box::new(e)), line: l };
            } else {
                break;
            }
        }
        Ok(e)
    }

    fn primary(&mut self) -> Result<Expr, JsError> {
        let line = self.line();
        let mk = |k| Ok(Expr { k, line });
        match self.peek().clone() {
            Tok::Num(n) => {
                self.next();
                mk(Ek::Num(n))
            }
            Tok::Str(s) => {
                self.next();
                mk(Ek::Str(s))
            }
            Tok::Regex(p, f) => {
                self.next();
                mk(Ek::Regex(p, f))
            }
            Tok::Tmpl(q, parts) => {
                self.next();
                let mut es = Vec::new();
                for ts in parts {
                    let mut sub = Parser::new(ts);
                    sub.depth = self.depth;
                    if matches!(sub.peek(), Tok::Eof) {
                        return err(line, "empty ${} in template literal");
                    }
                    let e = sub.expr()?;
                    sub.expect_eof()?;
                    es.push(e);
                }
                mk(Ek::Tmpl(q, es))
            }
            Tok::Punct("(") => {
                self.next();
                let e = self.expr()?;
                self.expect_p(")")?;
                Ok(e)
            }
            Tok::Punct("[") => {
                self.next();
                let mut v = Vec::new();
                while !self.eat_p("]") {
                    let l = self.line();
                    if self.is_p(",") {
                        self.next();
                        v.push(Expr { k: Ek::Hole, line: l });
                        continue;
                    }
                    if self.eat_p("...") {
                        let e = self.assign()?;
                        v.push(Expr { k: Ek::Spread(Box::new(e)), line: l });
                    } else {
                        v.push(self.assign()?);
                    }
                    if !self.eat_p(",") {
                        self.expect_p("]")?;
                        break;
                    }
                }
                mk(Ek::Array(v))
            }
            Tok::Punct("{") => {
                self.next();
                let mut v = Vec::new();
                while !self.eat_p("}") {
                    if self.eat_p("...") {
                        v.push(Prop::Spread(self.assign()?));
                    } else {
                        // get/set/async methods
                        let is_acc = matches!(self.peek(), Tok::Ident(s) if s == "get" || s == "set" || s == "async")
                            && !matches!(self.peek_at(1), Tok::Punct(":" | "," | "}" | "("));
                        if is_acc || self.is_p("*") {
                            return err(self.line(), "getters/setters/generator methods are not supported");
                        }
                        let shorthand_name = match self.peek() {
                            Tok::Ident(s) => Some(s.clone()),
                            _ => None,
                        };
                        let kl = self.line();
                        let key = self.prop_key()?;
                        if self.eat_p(":") {
                            v.push(Prop::KV(key, self.assign()?));
                        } else if self.is_p("(") {
                            let (params, rest) = self.params()?;
                            let body = FuncBody::Block(self.block_body()?);
                            v.push(Prop::Method(key, Box::new(Func { name: None, params, rest, body, is_async: false, line: kl })));
                        } else if let Some(n) = shorthand_name {
                            let mut val = Expr { k: Ek::Ident(n), line: kl };
                            if self.eat_p("=") {
                                // only valid as a destructuring default
                                let d = self.assign()?;
                                val = Expr { k: Ek::Assign("=", Box::new(self.to_simple_target(val)?), Box::new(d)), line: kl };
                            }
                            v.push(Prop::KV(key, val));
                        } else {
                            return err(kl, "expected `:` in object literal");
                        }
                    }
                    if !self.eat_p(",") {
                        self.expect_p("}")?;
                        break;
                    }
                }
                mk(Ek::Object(v))
            }
            Tok::Ident(s) => match s.as_str() {
                "true" => {
                    self.next();
                    mk(Ek::Bool(true))
                }
                "false" => {
                    self.next();
                    mk(Ek::Bool(false))
                }
                "null" => {
                    self.next();
                    mk(Ek::Null)
                }
                "this" => {
                    self.next();
                    mk(Ek::This)
                }
                "function" => {
                    let f = self.function(false)?;
                    mk(Ek::Function(Box::new(f)))
                }
                "async" if matches!(self.peek_at(1), Tok::Ident(f) if f == "function") => {
                    self.next();
                    let f = self.function(true)?;
                    mk(Ek::Function(Box::new(f)))
                }
                "class" | "super" | "import" | "yield" => err(line, format!("`{s}` is not supported")),
                _ if RESERVED.contains(&s.as_str()) => err(line, format!("unexpected keyword `{s}`")),
                _ => {
                    self.next();
                    mk(Ek::Ident(s))
                }
            },
            _ => err(line, format!("unexpected {}", self.desc())),
        }
    }
}

fn pat_expr(p: Pat) -> Expr {
    match p {
        Pat::Id(n, l) => Expr { k: Ek::Ident(n), line: l },
        Pat::Expr(e) => e,
        _ => Expr { k: Ek::Null, line: 0 },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tpl::lex::lex;
    fn prog(s: &str) -> Vec<Stmt> {
        parse_program(&lex(s).unwrap()).unwrap_or_else(|e| panic!("{s:?}: {e:?}"))
    }
    fn perr(s: &str) -> String {
        parse_program(&lex(s).unwrap()).unwrap_err().msg
    }
    #[test]
    fn exprs() {
        for s in [
            "tp.date.now(\"YYYY-MM-DD\", -1)",
            "a ? b : c ? d : e",
            "x ?? y || z && !w",
            "`a${b + `c${d}`}e`",
            "[1, 2, ...xs].map(x => x * 2).join(', ')",
            "({a: 1, 'b': [2], [k]: 3, c, ...o})",
            "s.replace(/[a-z]+\\/x/gi, '$1')",
            "a / b / c",
            "(a, b) => { return a + b }",
            "async () => await f()",
            "obj?.x?.[1]?.(2)",
            "2 ** 3 ** 2",
            "new Date(2020, 1, 1).getTime()",
            "x => ({a: x})",
            "typeof x === 'undefined'",
            "0x1F + 1e3 + .5 + 1_000",
        ] {
            parse_expr_src(s).unwrap_or_else(|e| panic!("{s}: {e:?}"));
        }
        // precedence
        let e = parse_expr_src("1 + 2 * 3").unwrap();
        assert!(matches!(e.k, Ek::Binary("+", _, _)));
        let e = parse_expr_src("2 ** 3 ** 2").unwrap();
        match e.k {
            Ek::Binary("**", l, r) => {
                assert_eq!(l.k, Ek::Num(2.0));
                assert!(matches!(r.k, Ek::Binary("**", _, _)));
            }
            _ => panic!(),
        }
        let e = parse_expr_src("a - b - c").unwrap();
        match e.k {
            Ek::Binary("-", l, _) => assert!(matches!(l.k, Ek::Binary("-", _, _))),
            _ => panic!(),
        }
    }
    #[test]
    fn control_flow_spans_tags() {
        let p = prog("<%* if (tp.file.title == \"x\") { -%>\nyes\n<%* } else { -%>\nno\n<%* } -%>\nend <% tp.file.title %>\n");
        assert!(matches!(p[0].k, Sk::If(..)));
        assert!(matches!(p[1].k, Sk::EmitText(_)));
        assert!(matches!(p[2].k, Sk::EmitExpr(_)));
        let p = prog("<%* for (const t of tags) { %>- <% t %>\n<%* } %>");
        assert!(matches!(p[0].k, Sk::ForOf(Some(DeclKind::Const), _, _, _, true)));
        let p = prog("<%* for (let i = 0; i < 3; i++) { tR += i } %>");
        assert!(matches!(p[0].k, Sk::For(..)));
        // asi across tags
        let p = prog("<%* let a = 1 %>x<%* a = 2 %>");
        assert_eq!(p.len(), 3);
        let p = prog("<%*\nconst x = 1\nconst y = 2\ntR += x + y\n%>");
        assert_eq!(p.len(), 3);
        prog("<%* const {a, b: [c, d = 2]} = o; [a, c] = [c, a]; %>");
        prog("<%* switch (x) { case 1: tR += 'a'; break; default: tR += 'b' } %>");
        prog("<%* try { x() } catch (e) { } finally { } %>");
        prog("<%* function f(a, b = 1, ...r) { return a } %>");
        prog("<%* do { i++ } while (i < 3) %>");
    }
    #[test]
    fn errors_name_construct() {
        assert!(perr("<%* class A {} %>").contains("class"));
        assert!(perr("<%+ tp.file.title %>").contains("dynamic"));
        assert!(perr("<%* if (x) { %>").contains("unclosed"));
        assert!(perr("<%* } %>").contains("unmatched"));
        assert!(perr("<% a b %>").contains("unexpected"));
        assert!(perr("<%* function* g() {} %>").contains("generator"));
        assert!(perr("<%* l: for (;;) {} %>").contains("label"));
        assert!(perr("<%* x = 1n %>").contains("BigInt"));
        // expression cut by a tag boundary
        assert!(perr("<%* let x = ( %>t<%* ) %>").contains("tag ended"));
    }
    #[test]
    fn deep_nesting_is_an_error_not_a_stack_overflow() {
        crate::tpl::api::with_big_stack(deep_nesting_body);
    }
    fn deep_nesting_body() {
        let s = format!("<% {}1{} %>", "(".repeat(5000), ")".repeat(5000));
        assert!(perr(&s).contains("nesting"));
        let s = format!("<% {}1 %>", "-".repeat(5000));
        assert!(perr(&s).contains("nesting"));
        let s = format!("<%* {} %>", "if (a) ".repeat(5000));
        assert!(perr(&s).contains("nesting"));
        let s = format!("<% {}1{} %>", "[".repeat(5000), "]".repeat(5000));
        assert!(perr(&s).contains("nesting"));
        let s = format!("<% {}1{} %>", "`${".repeat(3000), "}`".repeat(3000));
        assert!(parse_program(&lex(&s).unwrap()).is_err());
    }
}
