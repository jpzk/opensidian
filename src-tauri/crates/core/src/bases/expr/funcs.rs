// SPDX-License-Identifier: GPL-3.0-or-later
/* bases/expr/funcs.rs — global functions and per-type methods
   (BASES-FMT-22..30, 53, 56, 57, 60).

   Dispatch order (FMT-56): receiver first; a null receiver yields null
   without evaluating arguments (only the any-type methods isEmpty/isTruthy/
   isType/toString run on null); then the method must exist on the receiver
   type (`Cannot find function "X" on type T`); then arity (`Cannot call
   function "X", not enough/too many arguments.`); then arguments left to
   right, first error wins. List-method bodies (filter/map/reduce) are
   expressions evaluated per element with `value`/`index`/`acc` bound, and
   are never evaluated on an empty list. */

use std::rc::Rc;

use super::super::{collate, re, time};
use super::eval::{js_str_to_num, Ev, Frame, R};
use super::parse::Expr;
use super::value::{self, str_view, to_text, Link, Value};

const VAR: usize = usize::MAX;

/// (name, min args, max args)
type Sig = (&'static str, usize, usize);

const ANY: &[Sig] = &[("isTruthy", 0, 0), ("isType", 1, 1), ("toString", 0, 0)];
const STR: &[Sig] = &[
    ("contains", 1, 1), ("containsAll", 0, VAR), ("containsAny", 0, VAR), ("endsWith", 1, 1),
    ("isEmpty", 0, 0), ("lower", 0, 0), ("replace", 2, 2), ("repeat", 1, 1), ("reverse", 0, 0),
    ("slice", 1, 2), ("split", 1, 2), ("startsWith", 1, 1), ("title", 0, 0), ("trim", 0, 0),
];
const NUM: &[Sig] = &[("abs", 0, 0), ("ceil", 0, 0), ("floor", 0, 0), ("isEmpty", 0, 0), ("round", 0, 1), ("toFixed", 1, 1)];
const LIST: &[Sig] = &[
    ("contains", 1, 1), ("containsAll", 0, VAR), ("containsAny", 0, VAR), ("filter", 1, 1), ("flat", 0, 0),
    ("isEmpty", 0, 0), ("join", 1, 1), ("map", 1, 1), ("reduce", 2, 2), ("reverse", 0, 0), ("slice", 1, 2),
    ("sort", 0, 0), ("unique", 0, 0), ("mean", 0, 0),
];
const DATE: &[Sig] = &[("date", 0, 0), ("format", 1, 1), ("isEmpty", 0, 0), ("relative", 0, 0), ("time", 0, 0)];
const LINK: &[Sig] = &[("asFile", 0, 0), ("linksTo", 1, 1)];
const FILE: &[Sig] = &[("asLink", 0, 1), ("hasLink", 1, 1), ("hasProperty", 1, 1), ("hasTag", 0, VAR), ("inFolder", 1, 1)];
const OBJ: &[Sig] = &[("filter", 1, 1), ("isEmpty", 0, 0), ("keys", 0, 0), ("map", 1, 1), ("values", 0, 0)];
const RE: &[Sig] = &[("matches", 1, 1)];

const GLOBALS: &[Sig] = &[
    ("date", 1, 1), ("duration", 1, 1), ("escapeHTML", 1, 1), ("file", 1, 1), ("html", 1, 1), ("icon", 1, 1),
    ("if", 2, 3), ("image", 1, 1), ("link", 1, 2), ("list", 1, 1), ("max", 0, VAR), ("min", 0, VAR),
    ("now", 0, 0), ("number", 1, 1), ("random", 0, 0), ("today", 0, 0),
];

fn find(t: &[Sig], name: &str) -> Option<Sig> { t.iter().copied().find(|s| s.0 == name) }

/// signature of `recv.name(...)`, None = no such method on that type
pub fn method_sig(recv: &Value, name: &str) -> Option<Sig> {
    if let Some(s) = find(ANY, name) { return Some(s); }
    let tables: &[&[Sig]] = match recv {
        // a URL value keeps the string methods (0122 `lnk.startsWith`), not asFile (0120)
        Value::Str(_) | Value::Tag(_) | Value::Url(_) => &[STR],
        Value::Num(_) => &[NUM],
        Value::List(_) => &[LIST],
        Value::Date { .. } => &[DATE],
        Value::Link(_) => &[LINK, STR],
        Value::File(_) => &[FILE],
        Value::Obj(_) => &[OBJ],
        Value::Regex(_) => &[RE],
        _ => &[],
    };
    tables.iter().find_map(|t| find(t, name))
}

fn arity(name: &str, sig: Sig, n: usize) -> Result<(), String> {
    if n < sig.1 { return Err(format!("Cannot call function \"{name}\", not enough arguments.")); }
    if n > sig.2 { return Err(format!("Cannot call function \"{name}\", too many arguments.")); }
    Ok(())
}

pub fn type_err(f: &str, p: &str, want: &str, got: &Value) -> String {
    format!("Type error in \"{f}\", parameter \"{p}\". Expected {want}, given {}.", got.type_name())
}

fn args(ev: &mut Ev, a: &[Expr]) -> Result<Vec<Value>, String> {
    let mut v = Vec::with_capacity(a.len());
    for x in a { v.push(ev.eval(x)?); }
    Ok(v)
}

fn num_arg(f: &str, p: &str, v: &Value) -> Result<f64, String> {
    match v { Value::Num(x) => Ok(*x), _ => Err(type_err(f, p, "Number", v)) }
}

fn str_arg(f: &str, p: &str, v: &Value) -> Result<String, String> {
    match v { Value::Str(s) => Ok(s.to_string()), _ => Err(type_err(f, p, "String", v)) }
}

fn unimpl(name: &str) -> R { Err(format!("unimplemented: {name}")) }

// ---------------------------------------------------------------- globals

pub fn call_global(ev: &mut Ev, name: &str, a: &[Expr]) -> R {
    let Some(sig) = find(GLOBALS, name) else { return Err(format!("Cannot find function \"{name}\"")); };
    arity(name, sig, a.len())?;
    if name == "if" {
        let c = ev.eval(&a[0])?;
        return if c.truthy() { ev.eval(&a[1]) } else if a.len() > 2 { ev.eval(&a[2]) } else { Ok(Value::Null) };
    }
    if name == "max" || name == "min" {
        // inputs are evaluated and checked one at a time: a null input ends
        // the call with null, a non-number is a type error before the later
        // inputs are evaluated (corpus 0030, 1010, 1021, 1065)
        let mut best: Option<f64> = None;
        for x in a {
            let n = match ev.eval(x)? { Value::Num(n) => n, Value::Null => return Ok(Value::Null), x => return Err(type_err(name, "inputs", "Number", &x)) };
            best = Some(match best {
                None => n,
                Some(b) if n.is_nan() || b.is_nan() => f64::NAN,
                Some(b) => if name == "max" { b.max(n) } else { b.min(n) },
            });
        }
        return Ok(best.map(Value::Num).unwrap_or(Value::Null));
    }
    let v = args(ev, a)?;
    let tz = ev.tz().clone();
    match name {
        "list" => Ok(match &v[0] { Value::List(_) => v[0].clone(), Value::Null => value::list(vec![]), x => value::list(vec![x.clone()]) }),
        "number" => number(&tz, &v[0]),
        "now" => Ok(Value::Date { ms: ev.env.now_ms(), time: true }),
        "today" => {
            let c = time::to_local(&tz, ev.env.now_ms());
            let c = time::Civil { h: 0, mi: 0, s: 0, ms: 0, ..c };
            Ok(Value::Date { ms: time::from_local(&tz, &c), time: false })
        }
        "date" => Ok(match &v[0] {
            Value::Date { .. } => v[0].clone(),
            Value::Str(s) => match time::parse_date(&tz, s) {
                Some((ms, t)) => Value::Date { ms, time: t },
                None if time::bad_ymd(s) => Value::Date { ms: f64::NAN, time: false },
                None => Value::Null,
            },
            _ => Value::Null,
        }),
        "duration" => Ok(match &v[0] {
            Value::Dur(_) => v[0].clone(),
            Value::Str(s) => time::parse_duration(s).map(Value::Dur).unwrap_or(Value::Null),
            _ => Value::Null,
        }),
        "file" => Ok(match &v[0] {
            Value::File(_) => v[0].clone(),
            Value::Link(l) => ev.env.resolve(&l.target, &ev.row).map(|p| Value::File(Rc::from(p.as_str()))).unwrap_or(Value::Null),
            Value::Str(s) if ev.env.exists(s) => Value::File(s.clone()),
            Value::Str(s) => ev.env.resolve(s, &ev.row).map(|p| Value::File(Rc::from(p.as_str()))).unwrap_or(Value::Null),
            _ => Value::Null,
        }),
        "link" => {
            let display = match v.get(1) { None | Some(Value::Null) => None, Some(d) => Some(to_text(&tz, d)) };
            Ok(match &v[0] {
                Value::Null => Value::Null,
                Value::File(p) => Value::Link(Rc::new(Link { target: p.to_string(), display })),
                Value::Link(l) => Value::Link(Rc::new(Link { target: l.target.clone(), display: display.or(l.display.clone()) })),
                x => Value::Link(Rc::new(Link { target: str_view(&tz, x), display })),
            })
        }
        "max" | "min" => {
            let mut best: Option<f64> = None;
            for x in &v {
                let n = match x { Value::Num(n) => *n, Value::Null => continue, _ => return Err(type_err(name, "inputs", "Number", x)) };
                best = Some(match best {
                    None => n,
                    Some(b) if n.is_nan() || b.is_nan() => f64::NAN,
                    Some(b) => if name == "max" { b.max(n) } else { b.min(n) },
                });
            }
            Ok(best.map(Value::Num).unwrap_or(Value::Null))
        }
        "escapeHTML" => Ok(match &v[0] {
            Value::Null => Value::Null,
            x => value::s(&to_text(&tz, x).replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")),
        }),
        "html" => Ok(match &v[0] { Value::Null => Value::Null, x => Value::Html(Rc::from(to_text(&tz, x).as_str())) }),
        "icon" => Ok(match &v[0] { Value::Null => Value::Null, x => Value::Icon(Rc::from(to_text(&tz, x).as_str())) }),
        "image" => Ok(match &v[0] { Value::Null => Value::Null, x => Value::Image(Rc::from(to_text(&tz, x).as_str())) }),
        "random" => Ok(Value::Num(random())),
        _ => unimpl(name),
    }
}

/// uniform in [0, 1): std's per-process random hasher keys over a counter
/// (no RNG crate; not for cryptographic use)
fn random() -> f64 {
    use std::cell::Cell;
    use std::hash::{BuildHasher, Hasher};
    thread_local! {
        static STATE: (std::collections::hash_map::RandomState, Cell<u64>) =
            (std::collections::hash_map::RandomState::new(), Cell::new(0));
    }
    STATE.with(|(rs, n)| {
        n.set(n.get().wrapping_add(1));
        let mut h = rs.build_hasher();
        h.write_u64(n.get());
        (h.finish() >> 11) as f64 / (1u64 << 53) as f64
    })
}

/// `number(v)` (FMT-53)
pub fn number(tz: &jiff::tz::TimeZone, v: &Value) -> R {
    match v {
        Value::Null => Ok(Value::Null),
        Value::Num(_) => Ok(v.clone()),
        Value::Bool(b) => Ok(Value::Num(*b as u8 as f64)),
        Value::Date { ms, .. } => Ok(Value::Num(*ms)),
        // 1052: a duration does not convert (`Unable to convert "Duration"`)
        Value::Dur(_) => Err("Unable to convert \"Duration\" to a number.".into()),
        Value::Str(s) => {
            let x = leading_number(s);
            match x {
                Some(x) if !x.is_nan() => Ok(Value::Num(x)),
                _ => Err(format!("Unable to parse \"{}\" as a number.", value::collapse_ws(s))),
            }
        }
        Value::List(_) => Err("Unable to convert \"List\" to a number.".into()),
        x => {
            let n = js_str_to_num(&to_text(tz, x));
            if n.is_nan() { Err(format!("Unable to convert \"{}\" to a number.", x.type_name())) } else { Ok(Value::Num(n)) }
        }
    }
}

/// longest leading numeric prefix (parseFloat): sign, digits, fraction,
/// exponent, `Infinity`
pub fn leading_number(s: &str) -> Option<f64> {
    let t = s.trim_start();
    let b = t.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') { i += 1; }
    if t[i..].starts_with("Infinity") {
        return Some(if b.first() == Some(&b'-') { f64::NEG_INFINITY } else { f64::INFINITY });
    }
    let ds = i;
    while i < b.len() && b[i].is_ascii_digit() { i += 1; }
    let mut nd = i - ds;
    if i < b.len() && b[i] == b'.' {
        let f = i + 1;
        let mut j = f;
        while j < b.len() && b[j].is_ascii_digit() { j += 1; }
        nd += j - f;
        if nd > 0 { i = j; }
    }
    if nd == 0 { return None; }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') { j += 1; }
        let es = j;
        while j < b.len() && b[j].is_ascii_digit() { j += 1; }
        if j > es { i = j; }
    }
    t[..i].parse::<f64>().ok()
}

// ---------------------------------------------------------------- methods

const NULL_SAFE: &[&str] = &["isEmpty", "isTruthy", "isType", "toString"];

pub fn call_method(ev: &mut Ev, recv: Value, name: &str, a: &[Expr]) -> R {
    let sig = if recv.is_null() {
        if !NULL_SAFE.contains(&name) { return Ok(Value::Null); }
        find(ANY, name).unwrap_or(("", 0, 0))
    } else {
        match method_sig(&recv, name) {
            Some(s) => s,
            None => return Err(format!("Cannot find function \"{name}\" on type {}", recv.type_name())),
        }
    };
    // lambda-taking list/object methods evaluate their body lazily
    let lazy = matches!((&recv, name), (Value::List(_), "filter" | "map" | "reduce") | (Value::Obj(_), "filter" | "map"));
    if lazy {
        arity(name, sig, a.len())?;
        match (&recv, name) {
            (Value::List(l), "filter" | "map") => return list_lambda(ev, l.clone(), name, &a[0]),
            (Value::List(l), "reduce") => return list_reduce(ev, l.clone(), &a[0], &a[1]),
            (Value::Obj(o), "filter" | "map") => return obj_lambda(ev, o.clone(), name, &a[0]),
            _ => {}
        }
    }
    // arguments are evaluated before the arity check (corpus 1020)
    let v = args(ev, a)?;
    arity(name, sig, a.len())?;
    let tz = ev.tz().clone();
    // any-type methods
    match name {
        "isTruthy" => return Ok(Value::Bool(recv.truthy())),
        "isType" => {
            let t = str_arg("isType", "type", &v[0])?;
            return Ok(Value::Bool(recv.is_type(&t)));
        }
        "toString" => return Ok(value::s(&to_text(&tz, &recv))),
        "isEmpty" => return Ok(Value::Bool(recv.is_empty())),
        _ => {}
    }
    match &recv {
        Value::Str(_) | Value::Tag(_) | Value::Link(_) | Value::Url(_) if find(STR, name).is_some() => str_method(&tz, &recv, name, &v),
        Value::Num(x) => num_method(*x, name, &v),
        Value::List(l) => list_method(&tz, l, name, &v),
        Value::Obj(o) => match name {
            "keys" => Ok(value::list(o.iter().map(|(k, _)| value::s(k)).collect())),
            "values" => Ok(value::list(o.iter().map(|(_, x)| x.clone()).collect())),
            _ => unimpl(name),
        },
        Value::Regex(r) => {
            // matches(value)
            let s = match &v[0] {
                Value::Null => return Ok(Value::Null),
                Value::Str(s) => s.to_string(),
                x => return Err(type_err("matches", "value", "String", x)),
            };
            let jr = re::compile(&r.src, &r.flags)?;
            Ok(Value::Bool(re::is_match(&jr, &s)))
        }
        Value::File(p) => file_method(ev, p, name, &v),
        Value::Date { ms, time: t } if matches!(name, "format" | "relative") => {
            let _ = t;
            if name == "relative" {
                if !time::valid(*ms) { return Ok(value::s("Invalid date")); }
                let d = ev.env.now_ms() - ms;
                let h = time::humanize(d);
                return Ok(value::s(&if d >= 0.0 { format!("{h} ago") } else { format!("in {h}") }));
            }
            let f = match &v[0] { Value::Str(s) => s.to_string(), x => return Err(type_err("format", "format", "String", x)) };
            Ok(value::s(&format_date(&tz, *ms, &f)))
        }
        Value::Date { ms, time: t } => match name {
            "date" => {
                if !time::valid(*ms) { return Ok(Value::Null); }
                let c = time::to_local(&tz, *ms);
                let c = time::Civil { h: 0, mi: 0, s: 0, ms: 0, ..c };
                Ok(Value::Date { ms: time::from_local(&tz, &c), time: false })
            }
            "time" => {
                if !time::valid(*ms) { return Ok(Value::Null); }
                let c = time::to_local(&tz, *ms);
                let _ = t;
                Ok(value::s(&format!("{:02}:{:02}:{:02}", c.h, c.mi, c.s)))
            }
            _ => unimpl(name),
        },
        Value::Link(l) => match name {
            "asFile" => Ok(ev.env.resolve(&l.target, &ev.row).map(|p| Value::File(Rc::from(p.as_str()))).unwrap_or(Value::Null)),
            "linksTo" => {
                let me = ev.env.resolve(&l.target, &ev.row);
                let other = target_path(ev, &v[0]);
                Ok(Value::Bool(me.is_some() && me == other))
            }
            _ => unimpl(name),
        },
        _ => unimpl(name),
    }
}

/// `date.format(fmt)` via the moment-token formatter; invalid → "Invalid date"
pub fn format_date(tz: &jiff::tz::TimeZone, ms: f64, f: &str) -> String {
    if !time::valid(ms) { return "Invalid date".into(); }
    let c = time::to_local(tz, ms);
    let tm = crate::datefmt::Tm {
        y: c.y,
        mo: c.mo as u32,
        d: c.d as u32,
        h: c.h as u32,
        mi: c.mi as u32,
        s: c.s as u32,
        ms: c.ms as u32,
        off: (time::offset_at(tz, ms) / 60_000.0).round() as i32,
        epoch_ms: ms as i64,
    };
    crate::datefmt::format(f, &tm)
}

/// vault path a File / Link / String argument refers to
fn target_path(ev: &Ev, x: &Value) -> Option<String> {
    match x {
        Value::File(p) => Some(p.to_string()),
        Value::Link(l) => ev.env.resolve(&l.target, &ev.row),
        Value::Str(s) if ev.env.exists(s) => Some(s.to_string()),
        Value::Str(s) => {
            let t = s.trim().trim_start_matches("[[").trim_end_matches("]]");
            let t = t.split('|').next().unwrap_or(t);
            ev.env.resolve(t, &ev.row)
        }
        _ => None,
    }
}

fn file_method(ev: &Ev, p: &Rc<str>, name: &str, v: &[Value]) -> R {
    let tz = ev.tz().clone();
    match name {
        "asLink" => {
            let display = match v.first() { None | Some(Value::Null) => None, Some(d) => Some(to_text(&tz, d)) };
            Ok(Value::Link(Rc::new(Link { target: p.to_string(), display })))
        }
        "hasProperty" => {
            let k = str_arg("hasProperty", "name", &v[0])?;
            Ok(Value::Bool(ev.env.note_props(p).iter().any(|(x, _)| *x == k)))
        }
        "inFolder" => {
            let f = str_arg("inFolder", "folder", &v[0])?;
            let f = f.trim_matches('/');
            let folder = p.rsplit_once('/').map(|x| x.0).unwrap_or("");
            Ok(Value::Bool(f.is_empty() || folder == f || folder.starts_with(&format!("{f}/"))))
        }
        "hasTag" => {
            let mut want = Vec::with_capacity(v.len());
            for x in v {
                want.push(str_arg("hasTag", "tags", x)?.trim_start_matches('#').to_lowercase());
            }
            let tags = match ev.env.file_prop(p, "tags") { Some(Value::List(l)) => l, _ => return Ok(Value::Bool(false)) };
            let has = tags.iter().any(|t| {
                let t = str_view(&tz, t);
                let t = t.trim_start_matches('#').to_lowercase();
                want.iter().any(|w| !w.is_empty() && (t == *w || t.starts_with(&format!("{w}/"))))
            });
            Ok(Value::Bool(has))
        }
        "hasLink" => {
            if v[0].is_null() { return Ok(Value::Bool(false)); }
            let want = target_path(ev, &v[0]);
            let links = match ev.env.file_prop(p, "links") { Some(Value::List(l)) => l, _ => return Ok(Value::Bool(false)) };
            let raw = match &v[0] { Value::Str(s) => Some(s.to_string()), Value::Link(l) => Some(l.target.clone()), _ => None };
            let has = links.iter().any(|x| match x {
                Value::Link(l) => {
                    let r = ev.env.resolve(&l.target, p);
                    (want.is_some() && r == want) || (r.is_none() && raw.as_deref() == Some(l.target.as_str()))
                }
                Value::File(f) => want.as_deref() == Some(&**f),
                _ => false,
            });
            Ok(Value::Bool(has))
        }
        _ => unimpl(name),
    }
}

fn str_method(tz: &jiff::tz::TimeZone, recv: &Value, name: &str, v: &[Value]) -> R {
    let s = str_view(tz, recv);
    // a null argument is never a type error: the call yields null
    // (corpus 1065, 1093: no golden shows `given Null`)
    if v.iter().any(Value::is_null) { return Ok(Value::Null); }
    match name {
        "lower" => Ok(value::s(&s.to_lowercase())),
        "trim" => Ok(value::s(s.trim())),
        "title" => {
            // first letter of every space-separated word upper, the rest lower (0054)
            let mut out = String::with_capacity(s.len());
            let mut start = true;
            for ch in s.chars() {
                if start { out.extend(ch.to_uppercase()); } else { out.extend(ch.to_lowercase()); }
                start = ch == ' ';
            }
            Ok(value::s(&out))
        }
        "reverse" => Ok(value::s(&s.chars().rev().collect::<String>())), // D-7: code points kept intact
        "contains" => Ok(Value::Bool(s.contains(&str_arg("contains", "value", &v[0])?))),
        "startsWith" => Ok(Value::Bool(s.starts_with(&str_arg("startsWith", "query", &v[0])?))),
        "endsWith" => Ok(Value::Bool(s.ends_with(&str_arg("endsWith", "query", &v[0])?))),
        "repeat" => {
            let n = num_arg("repeat", "count", &v[0])?;
            if n < 0.0 || !n.is_finite() { return Err(format!("Invalid count value: {}", value::num_text(n))); }
            let n = n.trunc() as usize;
            if s.len().saturating_mul(n) > 16 * 1024 * 1024 { return Err("Invalid string length".into()); }
            Ok(value::s(&s.repeat(n)))
        }
        "slice" => {
            let u: Vec<u16> = s.encode_utf16().collect();
            let (b, e) = slice_bounds(u.len(), v, "slice")?;
            Ok(value::s(&String::from_utf16_lossy(&u[b..e.max(b)])))
        }
        "containsAll" | "containsAny" => {
            let mut hits = Vec::with_capacity(v.len());
            // case-insensitive (0051 `"MiXeD CaSe".containsAny("x")`, 1093)
            let low = s.to_lowercase();
            for x in v { hits.push(low.contains(&str_arg(name, "values", x)?.to_lowercase())); }
            Ok(Value::Bool(if name == "containsAll" { hits.iter().all(|h| *h) } else { hits.iter().any(|h| *h) }))
        }
        "replace" => {
            let rep = str_arg("replace", "replacement", &v[1])?;
            match &v[0] {
                Value::Str(p) => Ok(value::s(&re::replace_str(&s, p, &rep))),
                Value::Regex(r) => {
                    let jr = re::compile(&r.src, &r.flags)?;
                    Ok(value::s(&re::replace(&jr, &s, &rep)))
                }
                x => Err(type_err("replace", "pattern", "String or RegExp", x)),
            }
        }
        "split" => {
            let limit = match v.get(1) {
                None | Some(Value::Null) => usize::MAX,
                Some(x) => {
                    let n = num_arg("split", "limit", x)?;
                    // ToUint32
                    if !n.is_finite() { 0 } else { (n.trunc().rem_euclid(4_294_967_296.0)) as usize }
                }
            };
            let parts: Vec<Value> = match &v[0] {
                Value::Str(sep) => {
                    let it: Vec<String> = if sep.is_empty() {
                        s.chars().map(|c| c.to_string()).collect()
                    } else {
                        s.split(&**sep).map(str::to_string).collect()
                    };
                    it.into_iter().take(limit).map(|x| value::s(&x)).collect()
                }
                Value::Regex(r) => {
                    let jr = re::compile(&r.src, &r.flags)?;
                    re::split(&jr, &s, limit).into_iter().map(|x| x.map(|y| value::s(&y)).unwrap_or(Value::Null)).collect()
                }
                x => return Err(type_err("split", "separator", "String or RegExp", x)),
            };
            Ok(value::list(parts))
        }
        _ => unimpl(name),
    }
}

/// Number.prototype.toFixed: exact decimal expansion of the binary value,
/// half away from zero (BASES-FMT-27 v2)
pub fn to_fixed(x: f64, digits: f64) -> R {
    let d = if digits.is_nan() { 0.0 } else { digits.trunc() };
    if !(0.0..=100.0).contains(&d) { return Err("toFixed() digits argument must be between 0 and 100".into()); }
    let d = d as usize;
    if !x.is_finite() || x.abs() >= 1e21 { return Ok(value::s(&value::num_text(x))); }
    let neg = x < 0.0;
    // 1100 fractional digits cover every f64 exactly, so this never rounds
    let full = format!("{:.1100}", x.abs());
    let (ip, fp) = full.split_once('.').unwrap_or((&full, ""));
    let mut digs: Vec<u8> = ip.bytes().chain(fp.bytes().take(d)).collect();
    if fp.as_bytes().get(d).is_some_and(|c| *c >= b'5') {
        let mut i = digs.len();
        loop {
            if i == 0 { digs.insert(0, b'1'); break; }
            i -= 1;
            if digs[i] == b'9' { digs[i] = b'0'; } else { digs[i] += 1; break; }
        }
    }
    let il = digs.len() - d;
    let mut out = String::new();
    if neg { out.push('-'); }
    out.push_str(std::str::from_utf8(&digs[..il]).unwrap_or("0"));
    if d > 0 { out.push('.'); out.push_str(std::str::from_utf8(&digs[il..]).unwrap_or("")); }
    Ok(value::s(&out))
}

/// strict element identity for unique(): same type and deep-equal value
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Num(x), Value::Num(y)) => x == y || (x.is_nan() && y.is_nan()),
        (Value::List(x), Value::List(y)) => x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| same(p, q)),
        (Value::Date { ms: x, .. }, Value::Date { ms: y, .. }) => x == y,
        _ => a == b,
    }
}

/// JS slice(start, end?) bounds over `len` units
fn slice_bounds(len: usize, v: &[Value], f: &str) -> Result<(usize, usize), String> {
    let n = len as f64;
    let norm = |x: f64| -> usize {
        let x = if x.is_nan() { 0.0 } else { x.trunc() };
        (if x < 0.0 { (n + x).max(0.0) } else { x.min(n) }) as usize
    };
    let b = norm(num_arg(f, "start", &v[0])?);
    let e = match v.get(1) { None | Some(Value::Null) => len, Some(x) => norm(num_arg(f, "end", x)?) };
    Ok((b, e))
}

fn num_method(x: f64, name: &str, v: &[Value]) -> R {
    match name {
        "abs" => Ok(Value::Num(x.abs())),
        "ceil" => Ok(Value::Num(x.ceil())),
        "floor" => Ok(Value::Num(x.floor())),
        "round" => {
            let d = match v.first() { None | Some(Value::Null) => 0.0, Some(d) => num_arg("round", "digits", d)? };
            // digits are NOT truncated: k = 10^d for any d ≥ 0 (1042:
            // `(10).round(1.005)` = 9.984386256035085; 1047: d = 101)
            let d = if d.is_nan() || d < 0.0 { 0.0 } else { d };
            let half_up = |y: f64| { let r = y.floor(); if y - r >= 0.5 { r + 1.0 } else { r } };
            if d == 0.0 { return Ok(Value::Num(half_up(x))); }
            // integral exponents via the decimal literal = the correctly
            // rounded power (what JS 10 ** d gives), else powf
            let k = if d.fract() == 0.0 && d <= 400.0 { format!("1e{}", d as u32).parse::<f64>().unwrap_or(f64::INFINITY) } else { 10f64.powf(d) };
            Ok(Value::Num(half_up(x * k) / k))
        }
        "toFixed" => to_fixed(x, num_arg("toFixed", "precision", &v[0])?),
        _ => unimpl(name),
    }
}

fn list_method(tz: &jiff::tz::TimeZone, l: &Rc<Vec<Value>>, name: &str, v: &[Value]) -> R {
    match name {
        "contains" => Ok(Value::Bool(l.iter().any(|x| super::eval::loose_eq(tz, x, &v[0])))),
        // sum of the numeric members over the LIST length (0167: flt column,
        // 6 numbers of 11 rows → 1002.74159 / 11 = 91.158); empty list → null
        "mean" => {
            let sum: f64 = l.iter().filter_map(Value::as_num).sum();
            Ok(if l.is_empty() { Value::Null } else { Value::Num(sum / l.len() as f64) })
        }
        "join" => {
            let sep = str_arg("join", "separator", &v[0])?;
            Ok(value::s(&l.iter().map(|x| to_text(tz, x)).collect::<Vec<_>>().join(&sep)))
        }
        "reverse" => Ok(value::list(l.iter().rev().cloned().collect())),
        "slice" => {
            let (b, e) = slice_bounds(l.len(), v, "slice")?;
            Ok(value::list(l[b..e.max(b)].to_vec()))
        }
        "flat" => {
            let mut out = Vec::new();
            let mut st: Vec<&Value> = l.iter().rev().collect();
            while let Some(x) = st.pop() {
                match x { Value::List(y) => st.extend(y.iter().rev()), y => out.push(y.clone()) }
            }
            Ok(value::list(out))
        }
        "containsAll" | "containsAny" => {
            // a single list argument is spread (BASES-FMT-60)
            let want: &[Value] = match v { [Value::List(x)] => x, _ => v };
            let has = |w: &Value| l.iter().any(|x| super::eval::loose_eq(tz, x, w));
            Ok(Value::Bool(if name == "containsAll" { want.iter().all(has) } else { want.iter().any(has) }))
        }
        "sort" => {
            let mut out = l.to_vec();
            out.sort_by(|a, b| collate::cmp_values(tz, a, b));
            Ok(value::list(out))
        }
        "unique" => {
            let mut out: Vec<Value> = Vec::with_capacity(l.len());
            for x in l.iter() {
                if !out.iter().any(|y| same(x, y)) { out.push(x.clone()); }
            }
            Ok(value::list(out))
        }
        _ => unimpl(name),
    }
}

fn list_lambda(ev: &mut Ev, l: Rc<Vec<Value>>, name: &str, body: &Expr) -> R {
    let mut out = Vec::new();
    for (i, x) in l.iter().enumerate() {
        ev.frames.push(Frame { value: x.clone(), index: Value::Num(i as f64), acc: None });
        let r = ev.eval(body);
        ev.frames.pop();
        let r = r?;
        if name == "map" { out.push(r); } else if r.truthy() { out.push(x.clone()); }
    }
    Ok(value::list(out))
}

fn list_reduce(ev: &mut Ev, l: Rc<Vec<Value>>, body: &Expr, init: &Expr) -> R {
    let mut acc = ev.eval(init)?;
    for (i, x) in l.iter().enumerate() {
        ev.frames.push(Frame { value: x.clone(), index: Value::Num(i as f64), acc: Some(acc.clone()) });
        let r = ev.eval(body);
        ev.frames.pop();
        acc = r?;
    }
    Ok(acc)
}

fn obj_lambda(ev: &mut Ev, o: Rc<Vec<(String, Value)>>, name: &str, body: &Expr) -> R {
    let mut out = Vec::new();
    for (k, x) in o.iter() {
        ev.frames.push(Frame { value: x.clone(), index: value::s(k), acc: None });
        let r = ev.eval(body);
        ev.frames.pop();
        let r = r?;
        if name == "map" { out.push((k.clone(), r)); } else if r.truthy() { out.push((k.clone(), x.clone())); }
    }
    Ok(Value::Obj(Rc::new(out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bases_reverse_code_points() {
        // D-7: reverse by code point, never splitting a surrogate pair
        let tz = jiff::tz::TimeZone::UTC;
        let r = |x: &str| str_method(&tz, &value::s(x), "reverse", &[]).unwrap();
        assert_eq!(r("abc"), value::s("cba"));
        assert_eq!(r("a😀b"), value::s("b😀a"));
        assert_eq!(r("日本🚀"), value::s("🚀本日"));
        assert_eq!(r(""), value::s(""));
    }

    #[test]
    fn bases_to_fixed_exact() {
        let t = |x: f64, d: f64| match to_fixed(x, d).unwrap() { Value::Str(s) => s.to_string(), _ => unreachable!() };
        assert_eq!(t(1.005, 2.0), "1.00");
        assert_eq!(t(-0.0001, 2.0), "-0.00");
        assert_eq!(t(0.30000000000000004, 2.0), "0.30");
        assert_eq!(t(1e21, 2.0), "1e+21");
        assert_eq!(t(f64::MIN_POSITIVE, 100.0).len(), 102);
        assert!(to_fixed(1.0, -1.0).is_err());
    }
}
