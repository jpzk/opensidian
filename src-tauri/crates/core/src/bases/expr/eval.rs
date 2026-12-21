// SPDX-License-Identifier: GPL-3.0-or-later
/* bases/expr/eval.rs — evaluator for parsed formulas (SPEC §2.2:
   BASES-FMT-18..21, 29, 41, 56).

   - Errors are per cell: `Err(String)` carries the exact cell message and
     propagates like an exception (lists and arguments evaluate left to right,
     first error wins).
   - Three-valued logic: `!`/unary `-` of null give null; the ordering
     operators with a null operand give null; `==`/`!=` are total.
   - `&&`/`||` short-circuit and return booleans; `if()` evaluates only the
     taken branch (in funcs).
   - `formula.x` references are cached per row and guarded by an in-progress
     set (`Infinite loop detected in formula`).
   - Recursion is bounded twice: the parser caps nesting (NEST_MAX) and the
     evaluator counts its own depth across formula references and list-method
     bodies (EVAL_DEPTH_MAX), so no input can overflow the stack. */

use std::collections::HashMap;
use std::rc::Rc;

use jiff::tz::TimeZone;

use super::super::time::{self, Dur};
use super::funcs;
use super::parse::{BinOp, Expr};
use super::value::{self, concat_text, str_view, to_text, Link, Re, Value};

pub type R = Result<Value, String>;

/// Evaluation depth budget across nested expressions, formula references and
/// list-method bodies (sized for the 2 MB stack of a debug-build test thread).
pub const EVAL_DEPTH_MAX: usize = 256;
/// nested `formula.x` references allowed on one evaluation path
pub const FORMULA_DEPTH_MAX: usize = 64;
pub const LOOP_MSG: &str = "Infinite loop detected in formula";
pub const DEPTH_MSG: &str = "Formula nested too deeply";

/// What the evaluator needs from the vault, in memory only.
pub trait Env {
    fn tz(&self) -> &TimeZone;
    /// the fixed "now" (epoch ms)
    fn now_ms(&self) -> f64;
    /// frontmatter property `key` of the note at `path`
    fn note_prop(&self, path: &str, key: &str) -> Option<Value>;
    /// all frontmatter of the note at `path` as an ordered object
    fn note_props(&self, path: &str) -> Vec<(String, Value)>;
    /// `file.<key>` of `path` (name, basename, path, folder, ext, size, ctime,
    /// mtime, tags, links, backlinks, embeds, properties); None = unknown key
    fn file_prop(&self, path: &str, key: &str) -> Option<Value>;
    /// resolve a link target written in `from` to a vault path
    fn resolve(&self, target: &str, from: &str) -> Option<String>;
    /// does `path` exist in the vault
    fn exists(&self, path: &str) -> bool;
}

/// Parsed formulas of one base: name → parsed expression (None = syntax
/// error, the cell renders empty).
pub type Formulas = HashMap<String, Option<Rc<Expr>>>;

pub fn compile_formulas(src: &[(String, String)]) -> Formulas {
    src.iter().map(|(k, v)| (k.clone(), super::parse::parse(v).ok().map(Rc::new))).collect()
}

/// lambda bindings of list methods
#[derive(Clone, Debug)]
pub struct Frame { pub value: Value, pub index: Value, pub acc: Option<Value> }

pub struct Ev<'a> {
    pub env: &'a dyn Env,
    /// path of the row's file
    pub row: String,
    /// path of the base file (`this`), if any
    pub this: Option<String>,
    pub formulas: &'a Formulas,
    cache: HashMap<String, R>,
    active: Vec<String>,
    pub frames: Vec<Frame>,
    /// extra top-level bindings (`values` of a custom summary)
    pub vars: Vec<(String, Value)>,
    depth: usize,
}

impl<'a> Ev<'a> {
    pub fn new(env: &'a dyn Env, row: &str, this: Option<&str>, formulas: &'a Formulas) -> Ev<'a> {
        Ev { env, row: row.to_string(), this: this.map(str::to_string), formulas, cache: HashMap::new(), active: Vec::new(), frames: Vec::new(), vars: Vec::new(), depth: 0 }
    }

    pub fn tz(&self) -> &TimeZone { self.env.tz() }

    /// value of `formula.<name>` for this row
    pub fn formula(&mut self, name: &str) -> R {
        if let Some(r) = self.cache.get(name) { return r.clone(); }
        if self.active.iter().any(|a| a == name) { return Err(LOOP_MSG.into()); }
        if self.active.len() >= FORMULA_DEPTH_MAX { return Err(DEPTH_MSG.into()); }
        let e = match self.formulas.get(name) {
            None | Some(None) => return Ok(Value::Null),
            Some(Some(e)) => e.clone(),
        };
        self.active.push(name.to_string());
        let r = self.eval(&e);
        self.active.pop();
        // a depth overflow is a property of this evaluation path, not of the
        // formula: do not cache it
        if !matches!(&r, Err(m) if m == DEPTH_MSG) { self.cache.insert(name.to_string(), r.clone()); }
        r
    }

    pub fn eval(&mut self, e: &Expr) -> R {
        if self.depth >= EVAL_DEPTH_MAX { return Err(DEPTH_MSG.into()); }
        self.depth += 1;
        let r = self.eval_inner(e);
        self.depth -= 1;
        r
    }

    fn eval_inner(&mut self, e: &Expr) -> R {
        match e {
            Expr::Num(x) => Ok(Value::Num(*x)),
            Expr::Str(s) => Ok(value::s(s)),
            Expr::Bool(b) => Ok(Value::Bool(*b)),
            Expr::Null => Ok(Value::Null),
            Expr::Regex(p, f) => Ok(Value::Regex(Rc::new(Re { src: p.clone(), flags: f.clone() }))),
            Expr::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for x in items { out.push(self.eval(x)?); }
                Ok(value::list(out))
            }
            Expr::Ident(name) => Ok(self.ident(name)),
            Expr::Member(recv, name) => self.member_expr(recv, name),
            Expr::Index(recv, ix) => self.index_expr(recv, ix),
            Expr::Func(name, args) => funcs::call_global(self, name, args),
            Expr::Method(recv, name, args) => {
                let r = self.eval(recv)?;
                funcs::call_method(self, r, name, args)
            }
            Expr::Not(x) => match self.eval(x)? {
                Value::Null => Ok(Value::Null),
                v => Ok(Value::Bool(!v.truthy())),
            },
            Expr::Neg(x) => {
                let v = self.eval(x)?;
                negate(self.tz(), v)
            }
            Expr::Chain(first, rest) => {
                let mut acc = self.eval(first)?;
                for (op, rhs) in rest {
                    let r = self.eval(rhs)?;
                    acc = binop(self.env.tz(), *op, acc, r)?;
                }
                Ok(acc)
            }
            Expr::And(v) => {
                for x in v { if !self.eval(x)?.truthy() { return Ok(Value::Bool(false)); } }
                Ok(Value::Bool(true))
            }
            Expr::Or(v) => {
                for x in v { if self.eval(x)?.truthy() { return Ok(Value::Bool(true)); } }
                Ok(Value::Bool(false))
            }
        }
    }

    fn ident(&self, name: &str) -> Value {
        if let Some(f) = self.frames.last() {
            match name {
                "value" => return f.value.clone(),
                "index" => return f.index.clone(),
                "acc" => if let Some(a) = &f.acc { return a.clone() },
                _ => {}
            }
        }
        if let Some((_, v)) = self.vars.iter().find(|(k, _)| k == name) { return v.clone(); }
        match name {
            "file" => Value::File(Rc::from(self.row.as_str())),
            "note" => Value::Obj(Rc::new(self.env.note_props(&self.row))),
            "this" => match &self.this {
                Some(t) => Value::Obj(Rc::new(self.env.note_props(t))),
                None => Value::Null,
            },
            _ => self.env.note_prop(&self.row, name).unwrap_or(Value::Null),
        }
    }

    /// `note.x`, `formula.x`, `this.x` / `this.file` namespaces
    fn namespace(&mut self, ns: &str, key: &str) -> Option<R> {
        if self.frames.last().is_some() && matches!(ns, "value" | "index" | "acc") { return None; }
        match ns {
            "note" => Some(Ok(self.env.note_prop(&self.row, key).unwrap_or(Value::Null))),
            "formula" => Some(self.formula(key)),
            "this" => Some(Ok(match &self.this {
                Some(t) if key == "file" => Value::File(Rc::from(t.as_str())),
                Some(t) => self.env.note_prop(t, key).unwrap_or(Value::Null),
                None => Value::Null,
            })),
            _ => None,
        }
    }

    fn member_expr(&mut self, recv: &Expr, name: &str) -> R {
        if let Expr::Ident(ns) = recv {
            if let Some(r) = self.namespace(ns, name) { return r; }
        }
        let v = self.eval(recv)?;
        self.member(v, name)
    }

    fn index_expr(&mut self, recv: &Expr, ix: &Expr) -> R {
        if let Expr::Ident(ns) = recv {
            if matches!(ns.as_str(), "note" | "formula" | "this") {
                let k = self.eval(ix)?;
                let key = match &k { Value::Null => return Ok(Value::Null), v => to_text(self.tz(), v) };
                if let Some(r) = self.namespace(ns, &key) { return r; }
            }
        }
        let v = self.eval(recv)?;
        let k = self.eval(ix)?;
        Ok(index(self.tz(), &v, &k))
    }

    /// `recv.name` (property access, not a call)
    pub fn member(&mut self, v: Value, name: &str) -> R {
        let tz = self.env.tz().clone();
        let nf = |v: &Value| -> R { Err(format!("Cannot find \"{name}\" on type {}", v.type_name())) };
        match &v {
            Value::Null => Ok(Value::Null),
            Value::Obj(o) => Ok(o.iter().find(|(k, _)| k == name).map(|(_, x)| x.clone()).unwrap_or(Value::Null)),
            Value::File(p) => {
                if name == "file" { return Ok(v.clone()); }
                match self.env.file_prop(p, name) { Some(x) => Ok(x), None => nf(&v) }
            }
            Value::Str(_) | Value::Link(_) | Value::Tag(_) if name == "length" => {
                Ok(Value::Num(str_view(&tz, &v).encode_utf16().count() as f64))
            }
            Value::List(l) if name == "length" => Ok(Value::Num(l.len() as f64)),
            Value::Date { ms, .. } => {
                if !time::valid(*ms) { return Ok(Value::Null); }
                let c = time::to_local(&tz, *ms);
                let x = match name {
                    "year" => c.y, "month" => c.mo, "day" => c.d, "hour" => c.h,
                    "minute" => c.mi, "second" => c.s, "millisecond" => c.ms,
                    _ => return nf(&v),
                };
                Ok(Value::Num(x as f64))
            }
            Value::Dur(d) => match dur_field(d, name, self.env.now_ms()) { Some(x) => Ok(Value::Num(x)), None => nf(&v) },
            _ => nf(&v),
        }
    }
}

/// Duration unit totals (BASES-FMT-52): months/years convert to days with the
/// 146097/4800 days-per-month ratio rounded to whole days, the remaining
/// fields are exact.
/// `now` matters: the reference app measures a duration against now, so a
/// span that pushes now past the JS date range is NaN (1155: "99999999d").
pub fn dur_field(d: &Dur, name: &str, now: f64) -> Option<f64> {
    let months = d.y * 12.0 + d.mo;
    let days = d.w * 7.0 + d.d + (months * 146097.0 / 4800.0).round();
    let rest_ms = d.h * 3_600_000.0 + d.mi * 60_000.0 + d.s * 1000.0 + d.ms;
    let total_ms = days * time::DAY_MS + rest_ms;
    if !time::valid(now + total_ms) { return Some(f64::NAN); }
    Some(match name {
        "milliseconds" => total_ms,
        "seconds" => total_ms / 1000.0,
        "minutes" => total_ms / 60_000.0,
        "hours" => total_ms / 3_600_000.0,
        "days" => total_ms / time::DAY_MS,
        "weeks" => total_ms / (7.0 * time::DAY_MS),
        "months" => months + (d.w * 7.0 + d.d + rest_ms / time::DAY_MS) * 4800.0 / 146097.0,
        "years" => (months + (d.w * 7.0 + d.d + rest_ms / time::DAY_MS) * 4800.0 / 146097.0) / 12.0,
        _ => return None,
    })
}

/// `v[k]`: lists by (negative) integer index, objects by key, null → null.
pub fn index(tz: &TimeZone, v: &Value, k: &Value) -> Value {
    match (v, k) {
        (Value::List(l), Value::Num(x)) => {
            if !x.is_finite() || x.fract() != 0.0 { return Value::Null; }
            let n = l.len() as f64;
            let i = if *x < 0.0 { n + x } else { *x };
            if i < 0.0 || i >= n { Value::Null } else { l[i as usize].clone() }
        }
        (Value::Str(st), Value::Num(x)) => {
            // UTF-16 code unit at a non-negative integer index (JS `s[i]`)
            if !x.is_finite() || x.fract() != 0.0 || *x < 0.0 { return Value::Null; }
            let u: Vec<u16> = st.encode_utf16().collect();
            match u.get(*x as usize) { Some(c) => value::s(&String::from_utf16_lossy(&[*c])), None => Value::Null }
        }
        (Value::Obj(o), k) if !k.is_null() => {
            let key = to_text(tz, k);
            o.iter().find(|(kk, _)| *kk == key).map(|(_, x)| x.clone()).unwrap_or(Value::Null)
        }
        _ => Value::Null,
    }
}

pub fn negate(tz: &TimeZone, v: Value) -> R {
    match v {
        Value::Null => Ok(Value::Null),
        Value::Num(x) => Ok(Value::Num(-x)),
        Value::Dur(d) => Ok(Value::Dur(d.neg())),
        v => Err(format!("Unable to negate {}", to_text(tz, &v)).trim_end().to_string()),
    }
}

fn invalid(a: &Value, b: &Value) -> String {
    format!("Invalid operator between {} and {}", a.type_name(), b.type_name())
}

/// JS ToNumber for strings: trimmed, "" → 0, decimal/exponent, 0x/0o/0b,
/// ±Infinity; anything else NaN.
pub fn js_str_to_num(s: &str) -> f64 {
    let t = s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if t.is_empty() { return 0.0; }
    let (neg, body) = match t.as_bytes()[0] { b'-' => (true, &t[1..]), b'+' => (false, &t[1..]), _ => (false, t) };
    let radix = |p: &str, r: u32| -> Option<f64> {
        let d = body.strip_prefix(p).or_else(|| body.strip_prefix(&p.to_uppercase()))?;
        if d.is_empty() || t.starts_with(['-', '+']) { return Some(f64::NAN); }
        let mut x = 0f64;
        for c in d.chars() { x = x * r as f64 + c.to_digit(r)? as f64; }
        Some(x)
    };
    for (p, r) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        // byte-wise prefix test: `body[..2]` would split a multi-byte char
        // ("a\u{feff}bc", fuzz regression bases_fuzz_regress_str_to_num_utf8)
        if body.len() > 2 && body.as_bytes()[..2].eq_ignore_ascii_case(p.as_bytes()) { return radix(p, r).unwrap_or(f64::NAN); }
    }
    let x = if body == "Infinity" { f64::INFINITY } else {
        let ok = !body.is_empty() && body.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))
            && body.chars().next().map(|c| c.is_ascii_digit() || c == '.').unwrap_or(false);
        if !ok { return f64::NAN; }
        body.parse::<f64>().unwrap_or(f64::NAN)
    };
    if neg { -x } else { x }
}

/// date operand from a string (comparisons, FMT-20)
fn str_date(tz: &TimeZone, s: &str) -> Option<f64> { time::parse_date(tz, s.trim()).map(|(ms, _)| ms) }

/// Total equality (FMT-20 v2).
pub fn loose_eq(tz: &TimeZone, a: &Value, b: &Value) -> bool {
    use Value::*;
    match (a, b) {
        (Null, Null) => true,
        (Null, _) | (_, Null) => false,
        (Num(x), Num(y)) => x == y,
        (Bool(x), Bool(y)) => x == y,
        (Str(x), Str(y)) => x == y,
        (Bool(x), Num(y)) | (Num(y), Bool(x)) => (*x as u8 as f64) == *y,
        (Str(s), Num(y)) | (Num(y), Str(s)) => js_str_to_num(s) == *y,
        (Str(s), Bool(x)) | (Bool(x), Str(s)) => js_str_to_num(s) == (*x as u8 as f64),
        (Date { ms: x, .. }, Date { ms: y, .. }) => x == y,
        (Date { ms, .. }, Str(s)) | (Str(s), Date { ms, .. }) => str_date(tz, s) == Some(*ms),
        (Dur(x), Dur(y)) => x.total_ms() == y.total_ms(),
        (List(x), List(y)) => x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| loose_eq(tz, p, q)),
        (Obj(x), Obj(y)) => x.len() == y.len() && x.iter().zip(y.iter()).all(|((k1, v1), (k2, v2))| k1 == k2 && loose_eq(tz, v1, v2)),
        (Link(x), Link(y)) => {
            let (p, q) = (link_key(x), link_key(y));
            // a bare name matches a path ending in that name (`fx02` ~ `Fx/fx02.md`)
            p == q || (!p.contains('/') && q.rsplit('/').next() == Some(p.as_str())) || (!q.contains('/') && p.rsplit('/').next() == Some(q.as_str()))
        }
        (Link(l), File(p)) | (File(p), Link(l)) => link_matches_path(l, p),
        (Link(l), Str(s)) | (Str(s), Link(l)) => { let s = s.as_ref(); s == value::link_display(l) || s == value::link_source(l) || s == l.target }
        (File(x), File(y)) => x == y,
        (File(p), Str(s)) | (Str(s), File(p)) => p == s,
        (Tag(x), Tag(y)) => x == y,
        (Tag(t), Str(s)) | (Str(s), Tag(t)) => s == t || s.strip_prefix('#') == Some(&**t),
        (Url(x), Url(y)) | (Html(x), Html(y)) | (Image(x), Image(y)) | (Icon(x), Icon(y)) => x == y,
        (List(l), Num(_) | Str(_) | Bool(_)) => loose_eq(tz, &Str(std::rc::Rc::from(js_join(tz, l, 0).as_str())), b),
        (Num(_) | Str(_) | Bool(_), List(l)) => loose_eq(tz, a, &Str(std::rc::Rc::from(js_join(tz, l, 0).as_str()))),
        (Regex(x), Regex(y)) => x == y,
        _ => false,
    }
}

/// JS Array.prototype.toString (ToPrimitive of a list in `==`)
fn js_join(tz: &TimeZone, l: &[Value], depth: usize) -> String {
    if depth > 32 { return String::new(); }
    l.iter().map(|x| match x {
        Value::Null => String::new(),
        Value::List(y) => js_join(tz, y, depth + 1),
        Value::Str(s) => s.to_string(),
        v => to_text(tz, v),
    }).collect::<Vec<_>>().join(",")
}

fn link_key(l: &Link) -> String {
    let t = l.target.split('#').next().unwrap_or(&l.target);
    t.strip_suffix(".md").unwrap_or(t).to_string()
}

/// link → file match without a vault: the target names the path or its
/// basename (the runner resolves links into File values before comparing
/// where it can).
fn link_matches_path(l: &Link, p: &str) -> bool {
    let k = link_key(l);
    let pk = p.strip_suffix(".md").unwrap_or(p);
    k == pk || (!k.contains('/') && value::file_basename(p) == k)
}

/// Ordering: Some(ordering) when the pair is comparable; None = false.
fn order(tz: &TimeZone, a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    use Value::*;
    let num = |x: f64, y: f64| x.partial_cmp(&y);
    match (a, b) {
        (Num(x), Num(y)) => num(*x, *y),
        (Str(x), Str(y)) => Some(x.encode_utf16().cmp(y.encode_utf16())),
        (Str(s), Num(y)) => num(js_str_to_num(s), *y),
        (Num(x), Str(s)) => num(*x, js_str_to_num(s)),
        (Bool(x), Bool(y)) => Some(x.cmp(y)),
        (Date { ms: x, .. }, Date { ms: y, .. }) => num(*x, *y),
        (Date { ms, .. }, Str(s)) => num(*ms, str_date(tz, s)?),
        (Str(s), Date { ms, .. }) => num(str_date(tz, s)?, *ms),
        (Dur(x), Dur(y)) => num(x.total_ms(), y.total_ms()),
        (Link(_) | Tag(_), Str(_)) | (Str(_), Link(_) | Tag(_)) | (Link(_), Link(_)) => {
            Some(str_view(tz, a).encode_utf16().cmp(str_view(tz, b).encode_utf16()))
        }
        _ => None,
    }
}

pub fn binop(tz: &TimeZone, op: BinOp, a: Value, b: Value) -> R {
    use std::cmp::Ordering::*;
    use Value::*;
    match op {
        BinOp::Eq => Ok(Bool(loose_eq(tz, &a, &b))),
        BinOp::Ne => Ok(Bool(!loose_eq(tz, &a, &b))),
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
            if a.is_null() || b.is_null() { return Ok(Null); }
            let o = order(tz, &a, &b);
            Ok(Bool(match (op, o) {
                (_, None) => false,
                (BinOp::Lt, Some(o)) => o == Less,
                (BinOp::Le, Some(o)) => o != Greater,
                (BinOp::Gt, Some(o)) => o == Greater,
                (_, Some(o)) => o != Less,
            }))
        }
        BinOp::Add => add(tz, a, b),
        BinOp::Sub => {
            if a.is_null() || b.is_null() { return Ok(Null); }
            match (&a, &b) {
                (Num(x), Num(y)) => Ok(Num(x - y)),
                (Date { ms: x, .. }, Date { ms: y, .. }) => Ok(Dur(time::Dur::from_ms(x - y))),
                (Date { ms, time: t }, Dur(d)) => Ok(date_add(tz, *ms, *t, &d.neg())),
                (Date { ms, time: t }, Str(s)) => match time::parse_duration(s) {
                    Some(d) => Ok(date_add(tz, *ms, *t, &d.neg())),
                    None => Err(invalid(&a, &b)),
                },
                (Dur(x), Dur(y)) => Ok(Dur(time::Dur::from_ms(x.total_ms() - y.total_ms()))),
                _ => Err(invalid(&a, &b)),
            }
        }
        BinOp::Mul => {
            if a.is_null() || b.is_null() { return Ok(Null); }
            match (&a, &b) {
                (Num(x), Num(y)) => Ok(Num(x * y)),
                (Dur(d), Num(k)) | (Num(k), Dur(d)) => Ok(Dur(d.scale(*k))),
                _ => Err(invalid(&a, &b)),
            }
        }
        BinOp::Div => {
            if a.is_null() || b.is_null() { return Ok(Null); }
            match (&a, &b) {
                (Num(x), Num(y)) => Ok(Num(x / y)),
                (Dur(d), Num(k)) => Ok(Dur(d.scale(1.0 / k))),
                _ => Err(invalid(&a, &b)),
            }
        }
        BinOp::Mod => {
            if a.is_null() || b.is_null() { return Ok(Null); }
            match (&a, &b) {
                (Num(x), Num(y)) => Ok(Num(x % y)),
                _ => Err(invalid(&a, &b)),
            }
        }
    }
}

/// date + duration; a date-only value becomes a datetime when the duration
/// has a time part (FMT-61)
fn date_add(tz: &TimeZone, ms: f64, t: bool, d: &Dur) -> Value {
    let has_time = t || d.h != 0.0 || d.mi != 0.0 || d.s != 0.0 || d.ms != 0.0
        || d.y.fract() != 0.0 || d.mo.fract() != 0.0 || d.w.fract() != 0.0 || d.d.fract() != 0.0;
    Value::Date { ms: time::add(tz, ms, d), time: has_time }
}

fn add(tz: &TimeZone, a: Value, b: Value) -> R {
    use Value::*;
    match (&a, &b) {
        (Date { ms, time: t }, Dur(d)) | (Dur(d), Date { ms, time: t }) => Ok(date_add(tz, *ms, *t, d)),
        (Date { ms, time: t }, Str(s)) => match time::parse_duration(s) {
            Some(d) => Ok(date_add(tz, *ms, *t, &d)),
            None => Ok(value::s(&(concat_text(tz, &a) + s))),
        },
        (Str(_), _) | (_, Str(_)) => Ok(value::s(&(concat_text(tz, &a) + &concat_text(tz, &b)))),
        (Null, _) | (_, Null) => Ok(Null),
        (Num(x), Num(y)) => Ok(Num(x + y)),
        (List(x), List(y)) => { let mut v = (**x).clone(); v.extend(y.iter().cloned()); Ok(value::list(v)) }
        (Dur(x), Dur(y)) => Ok(Dur(time::Dur::from_ms(x.total_ms() + y.total_ms()))),
        _ => Err(invalid(&a, &b)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bases::expr::value::{cell_text, list, s, DateStyle};

    struct Mock { tz: TimeZone, notes: Vec<(String, Vec<(String, Value)>)> }
    impl Env for Mock {
        fn tz(&self) -> &TimeZone { &self.tz }
        fn now_ms(&self) -> f64 { 1_797_622_253_966.0 }
        fn note_prop(&self, p: &str, k: &str) -> Option<Value> {
            self.notes.iter().find(|(q, _)| q == p)?.1.iter().find(|(kk, _)| kk == k).map(|(_, v)| v.clone())
        }
        fn note_props(&self, p: &str) -> Vec<(String, Value)> {
            self.notes.iter().find(|(q, _)| q == p).map(|(_, v)| v.clone()).unwrap_or_default()
        }
        fn file_prop(&self, p: &str, k: &str) -> Option<Value> {
            Some(match k {
                "path" => s(p),
                "name" => s(value::file_name(p)),
                "basename" => s(value::file_basename(p)),
                "ext" => s(p.rsplit('.').next().unwrap_or("")),
                "folder" => s(p.rsplit_once('/').map(|x| x.0).unwrap_or("")),
                "tags" => self.note_prop(p, "tags").unwrap_or(list(vec![])),
                "links" => list(self.note_prop(p, "lnk").into_iter().collect()),
                _ => return None,
            })
        }
        fn resolve(&self, t: &str, _from: &str) -> Option<String> {
            self.notes.iter().map(|(p, _)| p).find(|p| value::file_basename(p) == t || p.as_str() == t).cloned()
        }
        fn exists(&self, p: &str) -> bool { self.notes.iter().any(|(q, _)| q == p) }
    }

    fn mock() -> Mock {
        let d = |y, m, dd| Value::Date { ms: time::days_from_civil(y, m, dd) as f64 * time::DAY_MS, time: false };
        let n = |x: f64| Value::Num(x);
        let lk = |t: &str, d: Option<&str>| Value::Link(Rc::new(Link { target: t.into(), display: d.map(Into::into) }));
        let fx01 = vec![
            ("str".into(), s("Hello World")), ("num".into(), n(10.0)), ("flt".into(), n(2.5)), ("ok".into(), Value::Bool(true)),
            ("day".into(), d(2024, 1, 31)), ("lst".into(), list(vec![n(3.0), n(1.0), n(2.0)])),
            ("tags".into(), list(vec![Value::Tag(Rc::from("a")), Value::Tag(Rc::from("b/c"))])), ("lnk".into(), lk("fx02", None)),
            ("obj".into(), Value::Obj(Rc::new(vec![("k".into(), n(1.0)), ("s".into(), s("x"))]))),
        ];
        let fx02 = vec![
            ("str".into(), s("")), ("num".into(), n(0.0)), ("flt".into(), n(-0.5)), ("ok".into(), Value::Bool(false)),
            ("day".into(), d(2024, 2, 29)), ("lst".into(), list(vec![])), ("lnk".into(), lk("fx01", Some("alias one"))),
        ];
        let fx05 = vec![("num".into(), s("42"))];
        Mock { tz: TimeZone::UTC, notes: vec![("Fx/fx01.md".into(), fx01), ("Fx/fx02.md".into(), fx02), ("Fx/fx03.md".into(), vec![]), ("Fx/fx05.md".into(), fx05)] }
    }

    fn cell(env: &Mock, row: &str, fs: &Formulas, name: &str) -> String {
        let mut ev = Ev::new(env, row, None, fs);
        match ev.formula(name) { Ok(v) => cell_text(env.tz(), &v, DateStyle::Locale), Err(e) => e }
    }

    /// (formula, [fx01, fx02, fx03, fx05] expected cells)
    fn check(rows: &[(&str, [&str; 4])]) {
        let env = mock();
        let src: Vec<(String, String)> = rows.iter().enumerate().map(|(i, (f, _))| (format!("f{i}"), f.to_string())).collect();
        let fs = compile_formulas(&src);
        for (i, (f, want)) in rows.iter().enumerate() {
            for (j, row) in ["Fx/fx01.md", "Fx/fx02.md", "Fx/fx03.md", "Fx/fx05.md"].iter().enumerate() {
                assert_eq!(cell(&env, row, &fs, &format!("f{i}")), want[j], "formula {f} row {row}");
            }
        }
    }

    #[test]
    fn bases_eval_literals_and_arith() {
        check(&[
            (r#"'it\'s'"#, ["it's"; 4]),
            (r#""a\tb\\c""#, ["a b\\c"; 4]),
            ("2.50", ["2.5"; 4]), ("-3", ["-3"; 4]), ("1e3", [""; 4]),
            ("true", ["[x]"; 4]), ("[[1, 2], [3]]", ["1 2\n3"; 4]), ("[]", [""; 4]),
            (r#"{"a": 1}"#, [""; 4]), ("/ab+c/i", ["/ab+c/i"; 4]), ("null", [""; 4]),
            ("1 + 2 * 3", ["7"; 4]), ("10 - 2 - 3", ["5"; 4]), ("7 % 3", ["1"; 4]),
            ("1 / 0", ["∞"; 4]), ("-1 / 0", ["∞"; 4]), ("-7 % 3", ["-1"; 4]), ("0 / 0", ["NaN"; 4]),
            ("0.1 + 0.2", ["0.30000000000000004"; 4]),
            (r#""  " + (  1 +   2  )"#, ["3"; 4]),
            (r#""a" + 1"#, ["a1"; 4]), (r#""a" + null"#, ["a"; 4]), ("[1] + [2]", ["1 2"; 4]),
            (r#"str + "!""#, ["Hello World!", "!", "!", "!"]),
            ("-num", ["-10", "0", "", "Unable to negate 42"]),
            ("num * 2", ["20", "0", "", "Invalid operator between String and Number"]),
            ("-true", ["Unable to negate true"; 4]),
            ("-day", ["Unable to negate 2024-01-31", "Unable to negate 2024-02-29", "", ""]),
        ]);
    }

    /// fuzz regression: multi-byte chars right after the first byte must
    /// not be sliced by the radix-prefix check
    #[test]
    fn bases_js_str_to_num_utf8() {
        for s in ["a\u{feff}bc", "0\u{feff}x", "é", "0é1", "-\u{feff}1", "日本", "0x\u{feff}"] {
            assert!(js_str_to_num(s).is_nan(), "{s:?}");
        }
        assert_eq!(js_str_to_num("\u{feff}0x1f\u{feff}"), 31.0);
    }

    #[test]
    fn bases_eval_compare_logic() {
        check(&[
            ("num == 10", ["[x]", "[ ]", "[ ]", "[ ]"]),
            (r#"num == "10""#, ["[x]", "[ ]", "[ ]", "[ ]"]),
            ("num > 3", ["[x]", "[ ]", "", "[x]"]),
            (r#""abc" < "abd""#, ["[x]"; 4]),
            (r#"day == "2024-01-31""#, ["[x]", "[ ]", "[ ]", "[ ]"]),
            (r#"day > date("2024-06-01")"#, ["[ ]", "[ ]", "", ""]),
            ("true == 1", ["[x]"; 4]), ("0 == false", ["[x]"; 4]), (r#""a" == true"#, ["[ ]"; 4]),
            ("0.5 <= ok", ["[ ]", "[ ]", "", ""]), ("null == nope", ["[x]"; 4]), ("0 == nope", ["[ ]"; 4]),
            ("!ok", ["[ ]", "[x]", "", ""]),
            ("ok && num > 5", ["[x]", "[ ]", "[ ]", "[ ]"]),
            ("str && num", ["[x]", "[ ]", "[ ]", "[ ]"]),
            (r#"str || "fallback""#, ["[x]"; 4]),
            ("!ok == false", ["[x]", "[ ]", "[ ]", "[ ]"]),
            ("!!nope", [""; 4]), ("(!nope).isEmpty()", ["[x]"; 4]),
            ("nosuchprop + 1", [""; 4]), ("nosuchprop.lower()", [""; 4]), ("nosuchprop.isEmpty()", ["[x]"; 4]),
            (r#"lnk == "fx02""#, ["[x]", "[ ]", "[ ]", "[ ]"]),
            ("lnk.length", ["4", "9", "", ""]),
            ("note[\"num\"]", ["10", "0", "", "42"]),
            ("obj.k", ["1", "", "", ""]), ("obj", [r#"{"k":"1","s":"x"}"#, "", "", ""]),
            ("tags", ["a b/c", "", "", ""]), ("lst[-1]", ["2", "", "", ""]),
        ]);
    }

    #[test]
    fn bases_eval_errors_and_cycles() {
        let env = mock();
        let src: Vec<(String, String)> = [
            ("c1", "formula.c2 + 1"), ("c2", "formula.c1 + 1"), ("wa", r#"str.repeat("x")"#), ("wb", "num.lower()"),
            ("wc", "str.slice()"), ("uf", "nosuchfn(1)"), ("um", "str.nosuchmethod()"), ("syn", "1 +"),
            ("errmix", r#"if(ok, num.lower(), "fine")"#), ("self", "formula.self"), ("short", "false && nosuchfn()"),
            ("fd", "file.month"), ("lm", "[1, 2].map(value * 2 + index)"), ("ofl", "obj.filter(0)"),
        ].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let fs = compile_formulas(&src);
        let c = |n: &str| cell(&env, "Fx/fx01.md", &fs, n);
        assert_eq!(c("c1"), LOOP_MSG);
        assert_eq!(c("c2"), LOOP_MSG);
        assert_eq!(c("self"), LOOP_MSG);
        assert_eq!(c("wa"), r#"Type error in "repeat", parameter "count". Expected Number, given String."#);
        assert_eq!(c("wb"), r#"Cannot find function "lower" on type Number"#);
        assert_eq!(c("wc"), r#"Cannot call function "slice", not enough arguments."#);
        assert_eq!(c("uf"), r#"Cannot find function "nosuchfn""#);
        assert_eq!(c("um"), r#"Cannot find function "nosuchmethod" on type String"#);
        assert_eq!(c("syn"), "");
        assert_eq!(c("errmix"), r#"Cannot find function "lower" on type Number"#);
        assert_eq!(cell(&env, "Fx/fx02.md", &fs, "errmix"), "fine");
        assert_eq!(c("short"), "[ ]");
        assert_eq!(c("fd"), r#"Cannot find "month" on type File"#);
        assert_eq!(c("lm"), "2 5");
        assert_eq!(c("ofl"), "{}");
    }

    #[test]
    fn bases_funcs_strings_numbers() {
        check(&[
            (r#"str.replace("o", "0")"#, ["Hell0 W0rld", "", "", ""]),
            (r#"str.replace(/o/g, "0")"#, ["Hell0 W0rld", "", "", ""]),
            (r#""2024-01-31".replace(/(\d+)-(\d+)-(\d+)/, "$3.$2.$1")"#, ["31.01.2024"; 4]),
            (r#"str.replace(/(?=l)l/g, "_")"#, ["unsupported regular expression", "unsupported regular expression", "", ""]),
            (r#""a,b,,c".split(",")"#, ["a b c"; 4]),
            (r#""a,b,,c".split(",", 2)"#, ["a b"; 4]),
            (r#""a1b22c".split(/\d+/)"#, ["a b c"; 4]),
            (r#"str.split(/(l)/).length"#, ["7", "1", "", ""]),
            (r#"str.containsAll("H", "W")"#, ["[x]", "[ ]", "", ""]),
            (r#"str.containsAny("x", "W")"#, ["[x]", "[ ]", "", ""]),
            (r#""".containsAll()"#, ["[x]"; 4]),
            (r#""10".containsAll(1.005)"#, [r#"Type error in "containsAll", parameter "values". Expected String, given Number."#; 4]),
            (r#""a".containsAll(["l"])"#, [r#"Type error in "containsAll", parameter "values". Expected String, given List."#; 4]),
            ("flt.toFixed(2)", ["2.50", "-0.50", "", ""]),
            ("(1.005).toFixed(2)", ["1.00"; 4]), ("(0.5).toFixed(0)", ["1"; 4]), ("(-2.5).toFixed(0)", ["-3"; 4]),
            ("(2.675).toFixed(2)", ["2.67"; 4]), ("(0).toFixed(2)", ["0.00"; 4]), ("(9.99).toFixed(1)", ["10.0"; 4]),
            ("(1).toFixed(101)", ["toFixed() digits argument must be between 0 and 100"; 4]),
            (r#"(10).toFixed("x")"#, [r#"Type error in "toFixed", parameter "precision". Expected Number, given String."#; 4]),
            ("/^h/i.matches(str)", ["[x]", "[ ]", "", ""]),
            (r#"/\d/.matches("abc")"#, ["[ ]"; 4]), ("(/l+/g).matches(null)", [""; 4]),
            ("(/l+/g).matches(0.5)", [r#"Type error in "matches", parameter "value". Expected String, given Number."#; 4]),
            ("random() < 1 && random() >= 0", ["[x]"; 4]),
        ]);
    }

    #[test]
    fn bases_funcs_lists_dates_files() {
        check(&[
            (r#"["b", "a", "B", 10, 9, "A"].sort()"#, ["9 10 a A b B"; 4]),
            ("([1, [2, [3, [4]]]]).sort().reverse()", ["2\n3\n4\n1"; 4]),
            (r#"[1, 1, "1", 2].unique()"#, ["1 1 2"; 4]),
            ("([lst, lst]).unique().length", ["1"; 4]),
            ("([1, [2, [3, [4]]]]).unique().length", ["2"; 4]),
            ("lst.containsAll(1, 2)", ["[x]", "[ ]", "", ""]),
            ("lst.containsAny(9, 3)", ["[x]", "[ ]", "", ""]),
            ("([1, [2, [3, [4]]]]).containsAny([1])", ["[x]"; 4]),
            ("([]).containsAll([])", ["[x]"; 4]), ("([]).containsAll(null)", ["[ ]"; 4]),
            (r#"day.format("YYYY/MM/DD dddd")"#, ["2024/01/31 Wednesday", "2024/02/29 Thursday", "", ""]),
            (r#"date("2000-01-01").relative()"#, ["27 years ago"; 4]),
            ("file.asLink()", ["Fx/fx01.md", "Fx/fx02.md", "Fx/fx03.md", "Fx/fx05.md"]),
            (r#"file.asLink("go")"#, ["go"; 4]),
            (r#"file.hasProperty("lst")"#, ["[x]", "[x]", "[ ]", "[ ]"]),
            (r#"file.hasTag("b")"#, ["[x]", "[ ]", "[ ]", "[ ]"]),
            (r##"file.hasTag("#A", "zz")"##, ["[x]", "[ ]", "[ ]", "[ ]"]),
            (r#"file.inFolder("Fx")"#, ["[x]"; 4]), (r#"file.inFolder("Fx/sub")"#, ["[ ]"; 4]),
            (r#"file.hasLink(file("Fx/fx02.md"))"#, ["[x]", "[ ]", "[ ]", "[ ]"]),
            (r#"link("Fx/fx02.md")"#, ["Fx/fx02.md"; 4]),
            (r#"lnk.linksTo(file("Fx/fx01.md"))"#, ["[ ]", "[x]", "", ""]),
        ]);
    }

    #[test]
    fn bases_eval_depth_bounded() {
        // a long formula-reference chain must stop at the depth budget, not overflow
        let env = mock();
        let n = 2000;
        let src: Vec<(String, String)> = (0..n).map(|i| (format!("f{i}"), if i + 1 < n { format!("formula.f{} + 1", i + 1) } else { "1".into() })).collect();
        let fs = compile_formulas(&src);
        assert_eq!(cell(&env, "Fx/fx01.md", &fs, "f0"), DEPTH_MSG);
        // short chains still work
        assert_eq!(cell(&env, "Fx/fx01.md", &fs, &format!("f{}", n - 10)), "10");
        // a 1000-term chain and a 5000-element list are flat (FMT-50)
        let chain = vec!["1"; 1000].join(" + ");
        let lst = format!("[{}].length", vec!["1"; 5000].join(", "));
        let fs = compile_formulas(&[("a".into(), chain), ("b".into(), lst)]);
        assert_eq!(cell(&env, "Fx/fx01.md", &fs, "a"), "1000");
        assert_eq!(cell(&env, "Fx/fx01.md", &fs, "b"), "5000");
    }
}

#[cfg(test)]
mod depth_tests {
    use super::*;
    #[test]
    fn bases_eval_nested_parens() {
        struct E(TimeZone);
        impl Env for E {
            fn tz(&self) -> &TimeZone { &self.0 }
            fn now_ms(&self) -> f64 { 0.0 }
            fn note_prop(&self, _: &str, _: &str) -> Option<Value> { None }
            fn note_props(&self, _: &str) -> Vec<(String, Value)> { vec![] }
            fn file_prop(&self, _: &str, _: &str) -> Option<Value> { None }
            fn resolve(&self, _: &str, _: &str) -> Option<String> { None }
            fn exists(&self, _: &str) -> bool { false }
        }
        let env = E(TimeZone::UTC);
        let src = format!("{}1{}", "(1 + ".repeat(60), ")".repeat(60));
        let fs = compile_formulas(&[("a".into(), src)]);
        let mut ev = Ev::new(&env, "x.md", None, &fs);
        assert_eq!(ev.formula("a"), Ok(Value::Num(61.0)));
    }
}
