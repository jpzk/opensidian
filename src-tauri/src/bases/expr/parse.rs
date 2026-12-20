// SPDX-License-Identifier: GPL-3.0-or-later
/* bases/expr/parse.rs — recursive-descent parser for the formula language
   (fmt SPEC grammar; BASES-FMT-17..21, 55, 56).

     or       = and { "||" and }
     and      = equality { "&&" equality }
     equality = compare { ("==" | "!=") compare }
     compare  = additive { ("<" | "<=" | ">" | ">=") additive }
     additive = mult { ("+" | "-") mult }
     mult     = unary { ("*" | "/" | "%") unary }
     unary    = ("!" | "-") unary | postfix
     postfix  = primary { "." ident [call] | "[" expr "]" | call }
     primary  = number | string | regex | true | false | null | list | ident | "(" expr ")"

   No object literal (`{` is a syntax error, FMT-17 v2). Binary levels are kept
   as flat left-to-right chains (`Chain`), so a 1000-term `+` chain does not
   deepen the tree; real nesting (parens, unary, postfix, calls, lists) is
   capped at NEST_MAX, so neither parsing nor evaluation can overflow the
   stack on hostile input. */

use super::lex::{lex, Tok, Token};

pub const NEST_MAX: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp { Eq, Ne, Lt, Le, Gt, Ge, Add, Sub, Mul, Div, Mod }

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Num(f64),
    Str(String),
    Bool(bool),
    Null,
    Regex(String, String),
    List(Vec<Expr>),
    Ident(String),
    Member(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    /// global function call `name(args)`
    Func(String, Vec<Expr>),
    /// method call `recv.name(args)`
    Method(Box<Expr>, String, Vec<Expr>),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    /// left-to-right chain of one precedence level: first (op rhs)*
    Chain(Box<Expr>, Vec<(BinOp, Expr)>),
    And(Vec<Expr>),
    Or(Vec<Expr>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParseError { pub msg: String, pub pos: usize }

struct P { t: Vec<Token>, i: usize, depth: usize, end: usize }

pub fn parse(src: &str) -> Result<Expr, ParseError> {
    let t = lex(src).map_err(|e| ParseError { msg: e.msg, pos: e.pos })?;
    let mut p = P { t, i: 0, depth: 0, end: src.chars().count() };
    if p.t.is_empty() { return Err(ParseError { msg: "empty expression".into(), pos: 0 }); }
    let e = p.or()?;
    if p.i < p.t.len() { return Err(p.err("unexpected token")); }
    Ok(e)
}

impl P {
    fn err(&self, msg: &str) -> ParseError {
        ParseError { msg: msg.into(), pos: self.t.get(self.i).map(|t| t.pos).unwrap_or(self.end) }
    }
    fn peek_p(&self) -> Option<&'static str> {
        match self.t.get(self.i) { Some(Token { t: Tok::P(p), .. }) => Some(p), _ => None }
    }
    fn eat(&mut self, p: &str) -> bool {
        if self.peek_p() == Some(p) { self.i += 1; true } else { false }
    }
    fn expect(&mut self, p: &str) -> Result<(), ParseError> {
        if self.eat(p) { Ok(()) } else { Err(self.err(&format!("expected {p}"))) }
    }
    fn enter(&mut self) -> Result<(), ParseError> {
        self.depth += 1;
        if self.depth > NEST_MAX { Err(self.err("expression nested too deeply")) } else { Ok(()) }
    }
    fn leave(&mut self) { self.depth -= 1; }

    fn or(&mut self) -> Result<Expr, ParseError> {
        let first = self.and()?;
        if self.peek_p() != Some("||") { return Ok(first); }
        let mut v = vec![first];
        while self.eat("||") { v.push(self.and()?); }
        Ok(Expr::Or(v))
    }
    fn and(&mut self) -> Result<Expr, ParseError> {
        let first = self.level(0)?;
        if self.peek_p() != Some("&&") { return Ok(first); }
        let mut v = vec![first];
        while self.eat("&&") { v.push(self.level(0)?); }
        Ok(Expr::And(v))
    }
    /// binary levels 0 equality, 1 compare, 2 additive, 3 multiplicative
    fn level(&mut self, lv: usize) -> Result<Expr, ParseError> {
        let next = |p: &mut P| if lv == 3 { p.unary() } else { p.level(lv + 1) };
        let first = next(self)?;
        let mut rest = Vec::new();
        loop {
            let op = match (lv, self.peek_p()) {
                (0, Some("==")) => BinOp::Eq, (0, Some("!=")) => BinOp::Ne,
                (1, Some("<")) => BinOp::Lt, (1, Some("<=")) => BinOp::Le,
                (1, Some(">")) => BinOp::Gt, (1, Some(">=")) => BinOp::Ge,
                (2, Some("+")) => BinOp::Add, (2, Some("-")) => BinOp::Sub,
                (3, Some("*")) => BinOp::Mul, (3, Some("/")) => BinOp::Div, (3, Some("%")) => BinOp::Mod,
                _ => break,
            };
            self.i += 1;
            rest.push((op, next(self)?));
        }
        Ok(if rest.is_empty() { first } else { Expr::Chain(Box::new(first), rest) })
    }
    fn unary(&mut self) -> Result<Expr, ParseError> {
        if self.eat("!") {
            self.enter()?; let e = self.unary()?; self.leave();
            return Ok(Expr::Not(Box::new(e)));
        }
        if self.eat("-") {
            self.enter()?; let e = self.unary()?; self.leave();
            return Ok(Expr::Neg(Box::new(e)));
        }
        self.postfix()
    }
    fn args(&mut self) -> Result<Vec<Expr>, ParseError> {
        // after "("
        let mut v = Vec::new();
        if self.eat(")") { return Ok(v); }
        loop {
            v.push(self.or()?);
            if self.eat(")") { return Ok(v); }
            self.expect(",")?;
        }
    }
    fn postfix(&mut self) -> Result<Expr, ParseError> {
        let mut e = self.primary()?;
        let base_depth = self.depth;
        loop {
            if self.eat(".") {
                let name = match self.t.get(self.i) {
                    Some(Token { t: Tok::Ident(s), .. }) => s.clone(),
                    _ => return Err(self.err("expected property name")),
                };
                self.i += 1;
                self.enter()?;
                if self.eat("(") {
                    let a = self.args()?;
                    e = Expr::Method(Box::new(e), name, a);
                } else {
                    e = Expr::Member(Box::new(e), name);
                }
            } else if self.eat("[") {
                self.enter()?;
                let ix = self.or()?;
                self.expect("]")?;
                e = Expr::Index(Box::new(e), Box::new(ix));
            } else if self.peek_p() == Some("(") {
                match e {
                    Expr::Ident(name) => {
                        self.i += 1;
                        self.enter()?;
                        let a = self.args()?;
                        e = Expr::Func(name, a);
                    }
                    _ => return Err(self.err("not callable")),
                }
            } else {
                break;
            }
        }
        self.depth = base_depth;
        Ok(e)
    }
    fn primary(&mut self) -> Result<Expr, ParseError> {
        let Some(tok) = self.t.get(self.i).cloned() else { return Err(self.err("unexpected end")) };
        self.i += 1;
        Ok(match tok.t {
            Tok::Num(x) => Expr::Num(x),
            Tok::Str(s) => Expr::Str(s),
            Tok::Regex(p, f) => Expr::Regex(p, f),
            Tok::Ident(s) => match s.as_str() {
                "true" => Expr::Bool(true),
                "false" => Expr::Bool(false),
                "null" => Expr::Null,
                _ => Expr::Ident(s),
            },
            Tok::P("(") => {
                self.enter()?;
                let e = self.or()?;
                self.expect(")")?;
                self.leave();
                e
            }
            Tok::P("[") => {
                self.enter()?;
                let mut v = Vec::new();
                if !self.eat("]") {
                    loop {
                        v.push(self.or()?);
                        if self.eat("]") { break; }
                        self.expect(",")?;
                    }
                }
                self.leave();
                Expr::List(v)
            }
            _ => { self.i -= 1; return Err(self.err("unexpected token")); }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ok(s: &str) -> Expr { parse(s).unwrap_or_else(|e| panic!("{s}: {e:?}")) }

    #[test]
    fn bases_parse_precedence() {
        let Expr::Chain(_, r) = ok("1 + 2 * 3") else { panic!() };
        assert_eq!(r.len(), 1);
        assert!(matches!(r[0].1, Expr::Chain(..)));
        // `!` binds tighter than ==
        let Expr::Chain(f, r) = ok("!ok == false") else { panic!() };
        assert!(matches!(*f, Expr::Not(_)));
        assert_eq!(r[0].0, BinOp::Eq);
        // || lowest, && above
        let Expr::Or(v) = ok("a > 1 && b < 20 || ok") else { panic!() };
        assert!(matches!(v[0], Expr::And(_)));
        // postfix binds tighter than !
        let Expr::Not(x) = ok("!x.isEmpty()") else { panic!() };
        assert!(matches!(*x, Expr::Method(..)));
        assert!(matches!(ok("note[\"num\"]"), Expr::Index(..)));
        assert!(matches!(ok("if(a, b)"), Expr::Func(ref n, ref a) if n == "if" && a.len() == 2));
        assert!(matches!(ok("3.14159.round(2)"), Expr::Method(..)));
        assert!(matches!(ok("7 .abs()"), Expr::Method(..)));
        assert!(matches!(ok("(7).abs()"), Expr::Method(..)));
        assert!(matches!(ok("7..abs()"), Expr::Method(..)));
        assert!(matches!(ok("[1, [2, 3], []]"), Expr::List(ref v) if v.len() == 3));
        assert!(matches!(ok("/^h/i.matches(str)"), Expr::Method(..)));
    }

    #[test]
    fn bases_parse_errors() {
        for s in ["1 +", "7.abs()", "1e3", "{\"a\": 1}", "if(x, {}, 1)", "\"abc", "", "(1", "[1,", "a b", "f()()", "x.", "//", "/a/l"] {
            assert!(parse(s).is_err(), "{s} should not parse");
        }
    }

    #[test]
    fn bases_parse_long_and_deep_inputs() {
        let chain = vec!["1"; 1000].join(" + ");
        assert!(parse(&chain).is_ok());
        let list = format!("[{}]", vec!["7"; 5000].join(", "));
        assert!(parse(&list).is_ok());
        let deep = format!("{}1{}", "(".repeat(5000), ")".repeat(5000));
        assert!(parse(&deep).is_err());
        let bangs = format!("{}x", "!".repeat(100_000));
        assert!(parse(&bangs).is_err());
        let calls = format!("x{}", ".a()".repeat(100_000));
        assert!(parse(&calls).is_err());
        let ix = format!("x{}", "[0]".repeat(150));
        assert!(parse(&ix).is_ok());
    }
}
