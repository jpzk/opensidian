// SPDX-License-Identifier: GPL-3.0-or-later
/* bases/expr/value.rs — the value model of the formula language and its text
   forms (SPEC §2.2: BASES-FMT-18..20, 25, 40, 54, 57..59, 61).

   Three text forms exist and they differ on purpose:
   - `to_text`     toString()/join/list text: null → `null`, lists `a, b`,
                   links as wikilink source, tags with `#`, objects as JSON.
   - `concat_text` the `+` operand form: like to_text but null → "".
   - `cell_text`   what a table cell shows: null → empty, booleans as
                   `[x]`/`[ ]`, lists as chips (nested lists on their own
                   line), links by display text, tags without `#`, dates in
                   the UI-locale form (1.15.0) or the 1.13.7 input form. */

use std::rc::Rc;

use super::super::jsnum::fmt_num;
use super::super::time::{self, Dur};
use jiff::tz::TimeZone;

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    /// link target as written (`fx02`, `Fx/fx02.md`, `https://…`)
    pub target: String,
    /// alias after `|`, if any
    pub display: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Re {
    pub src: String,
    pub flags: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Num(f64),
    Str(Rc<str>),
    /// epoch ms (UTC) + whether the value carries a time of day
    Date { ms: f64, time: bool },
    Dur(Dur),
    List(Rc<Vec<Value>>),
    /// ordered mapping (frontmatter objects, FMT-57)
    Obj(Rc<Vec<(String, Value)>>),
    Link(Rc<Link>),
    /// vault file by path
    File(Rc<str>),
    Url(Rc<str>),
    Regex(Rc<Re>),
    Html(Rc<str>),
    Image(Rc<str>),
    Icon(Rc<str>),
    /// tag without the leading `#`
    Tag(Rc<str>),
}

pub fn s(x: &str) -> Value { Value::Str(Rc::from(x)) }
pub fn list(v: Vec<Value>) -> Value { Value::List(Rc::new(v)) }

impl Value {
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "Null",
            Value::Bool(_) => "Boolean",
            Value::Num(_) => "Number",
            Value::Str(_) => "String",
            Value::Date { .. } => "Date",
            Value::Dur(_) => "Duration",
            Value::List(_) => "List",
            Value::Obj(_) => "Object",
            Value::Link(_) => "Link",
            Value::File(_) => "File",
            Value::Url(_) => "URL",
            Value::Regex(_) => "RegExp",
            Value::Html(_) => "HTML",
            Value::Image(_) => "Image",
            Value::Icon(_) => "Icon",
            Value::Tag(_) => "Tag",
        }
    }

    /// `isType()` names (lower case)
    pub fn is_type(&self, t: &str) -> bool {
        let n = match self {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Num(_) => "number",
            Value::Str(_) | Value::Tag(_) => "string",
            Value::Date { .. } => "date",
            Value::Dur(_) => "duration",
            Value::List(_) => "list",
            Value::Obj(_) => "object",
            Value::Link(_) => "link",
            Value::File(_) => "file",
            Value::Url(_) => "url",
            Value::Regex(_) => "regexp",
            Value::Html(_) => "html",
            Value::Image(_) => "image",
            Value::Icon(_) => "icon",
        };
        n == t
    }

    pub fn is_null(&self) -> bool { matches!(self, Value::Null) }

    /// truthiness: "" 0 NaN [] false null are falsy (FMT-21)
    pub fn truthy(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Num(x) => *x != 0.0 && !x.is_nan(),
            Value::Str(s) => !s.is_empty(),
            Value::List(l) => !l.is_empty(),
            Value::Date { ms, .. } => time::valid(*ms),
            _ => true,
        }
    }

    /// `isEmpty()`
    pub fn is_empty(&self) -> bool {
        match self {
            Value::Null => true,
            Value::Str(s) => s.is_empty(),
            Value::List(l) => l.is_empty(),
            Value::Obj(o) => o.is_empty(),
            _ => false,
        }
    }

    pub fn as_num(&self) -> Option<f64> { if let Value::Num(x) = self { Some(*x) } else { None } }
}

/// display text of a link: alias, else the target as written, `.md` and
/// folders kept (`link("Fx/fx02.md")` shows `Fx/fx02.md`, corpus 0028;
/// BASES-FMT-59 uses the display text for comparisons).
pub fn link_display(l: &Link) -> String {
    if let Some(d) = &l.display { return d.clone(); }
    l.target.clone()
}

pub fn link_source(l: &Link) -> String {
    match &l.display {
        Some(d) => format!("[[{}|{}]]", l.target, d),
        None => format!("[[{}]]", l.target),
    }
}

/// file name without folders and without the `.md` extension
pub fn file_basename(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rfind('.') { Some(i) if i > 0 => &name[..i], _ => name }
}

pub fn file_name(path: &str) -> &str { path.rsplit('/').next().unwrap_or(path) }

/// Number text in toString/concat: JS Number→String (`Infinity`, `NaN`).
pub fn num_text(x: f64) -> String { fmt_num(x) }

/// Date text in toString: `YYYY-MM-DD` or `YYYY-MM-DD HH:mm:ss` (local zone).
pub fn date_text(tz: &TimeZone, ms: f64, with_time: bool) -> String {
    if !time::valid(ms) { return "Invalid date".into(); }
    let c = time::to_local(tz, ms);
    let d = ymd(c.y, c.mo, c.d);
    if with_time { format!("{d} {:02}:{:02}:{:02}", c.h, c.mi, c.s) } else { d }
}

pub fn ymd(y: i64, m: i64, d: i64) -> String {
    if (0..=9999).contains(&y) { format!("{y:04}-{m:02}-{d:02}") }
    else if y > 9999 { format!("{y}-{m:02}-{d:02}") }
    else { format!("-{:06}-{m:02}-{d:02}", -y) }
}

fn json_str(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Typed JSON text (JSON.stringify) of a value: how a text-typed property
/// cell shows a list/object (0165 `[3,1,2]`, `["x","y",3,true]`). Depth is
/// capped (frontmatter values are capped at 64 levels already).
pub fn value_json(tz: &TimeZone, v: &Value) -> String {
    fn go(tz: &TimeZone, v: &Value, d: usize, out: &mut String) {
        if d > 128 { out.push_str("null"); return; }
        match v {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Num(x) => out.push_str(&if x.is_finite() { num_text(*x) } else { "null".into() }),
            Value::List(l) => {
                out.push('[');
                for (i, x) in l.iter().enumerate() { if i > 0 { out.push(','); } go(tz, x, d + 1, out); }
                out.push(']');
            }
            Value::Obj(o) => {
                out.push('{');
                for (i, (k, x)) in o.iter().enumerate() { if i > 0 { out.push(','); } json_str(k, out); out.push(':'); go(tz, x, d + 1, out); }
                out.push('}');
            }
            Value::Str(s) => json_str(s, out),
            other => json_str(&to_text(tz, other), out),
        }
    }
    let mut out = String::new();
    go(tz, v, 0, &mut out);
    out
}

/// Object text: JSON, scalars coerced to strings (`{"k":"1","s":"x"}`).
/// Iterative over an explicit stack so deep YAML cannot overflow.
pub fn obj_json(tz: &TimeZone, v: &Value) -> String {
    enum W<'a> { V(&'a Value), Lit(&'static str), Key(&'a str) }
    let mut out = String::new();
    let mut st: Vec<W> = vec![W::V(v)];
    while let Some(w) = st.pop() {
        match w {
            W::Lit(l) => out.push_str(l),
            W::Key(k) => { json_str(k, &mut out); out.push(':'); }
            W::V(Value::Obj(o)) => {
                st.push(W::Lit("}"));
                for (i, (k, x)) in o.iter().enumerate().rev() {
                    st.push(W::V(x));
                    st.push(W::Key(k));
                    if i > 0 { st.push(W::Lit(",")); }
                }
                st.push(W::Lit("{"));
            }
            W::V(Value::List(l)) => {
                st.push(W::Lit("]"));
                for (i, x) in l.iter().enumerate().rev() {
                    st.push(W::V(x));
                    if i > 0 { st.push(W::Lit(",")); }
                }
                st.push(W::Lit("["));
            }
            W::V(Value::Null) => out.push_str("null"),
            W::V(x) => json_str(&to_text(tz, x), &mut out),
        }
    }
    out
}

/// toString() text (FMT-25): lists `a, b` (nested lists flattened into the
/// same `, ` sequence), null `null`. Iterative.
pub fn to_text(tz: &TimeZone, v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Num(x) => num_text(*x),
        Value::Str(s) => s.to_string(),
        Value::Date { ms, time } => date_text(tz, *ms, *time),
        Value::Dur(d) => time::humanize(d.total_ms()),
        Value::List(_) => {
            let mut parts = Vec::new();
            let mut st: Vec<&Value> = vec![v];
            while let Some(x) = st.pop() {
                match x {
                    Value::List(l) => for y in l.iter().rev() { st.push(y) },
                    y => parts.push(to_text(tz, y)),
                }
            }
            parts.join(", ")
        }
        Value::Obj(_) => obj_json(tz, v),
        Value::Link(l) => link_source(l),
        Value::File(p) => p.to_string(),
        Value::Url(u) => u.to_string(),
        Value::Regex(r) => regex_text(r),
        Value::Html(h) => h.to_string(),
        Value::Image(p) => p.to_string(),
        Value::Icon(n) => n.to_string(),
        Value::Tag(t) => format!("#{t}"),
    }
}

pub fn regex_text(r: &Re) -> String {
    let mut f: Vec<char> = r.flags.chars().collect();
    f.sort_unstable();
    format!("/{}/{}", r.src, f.into_iter().collect::<String>())
}

/// `+` operand text: null → "".
pub fn concat_text(tz: &TimeZone, v: &Value) -> String {
    if v.is_null() { String::new() } else { to_text(tz, v) }
}

/// Text used by string methods and comparisons: links by display text
/// (FMT-59), tags without `#`.
pub fn str_view(tz: &TimeZone, v: &Value) -> String {
    match v {
        Value::Link(l) => link_display(l),
        Value::Tag(t) => t.to_string(),
        _ => to_text(tz, v),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateStyle {
    /// 1.15.0 target: en-US locale text `MM/DD/YYYY`, `MM/DD/YYYY h:mm A`
    Locale,
    /// 1.13.7 reference rendering as a date input: `<in:date=YYYY-MM-DD>`,
    /// `<in:datetime-local=YYYY-MM-DDTHH:MM[:SS]>` (BASES-FMT-61)
    Input,
    /// plain ISO text `YYYY-MM-DD` / `YYYY-MM-DDTHH:MM:SS` (fmt goldens)
    Iso,
    /// 1.13.7 fzx goldens recorded before the extractor captured date inputs:
    /// a date value's input widget shows as empty text
    Blank,
    /// 1.13.7 fmt goldens: the date input's value without the `<in:…>`
    /// wrapper (`2024-03-31T03:30`; seconds only when ≠ 0) — case 181 Berlin
    InputBare,
}

fn date_cell(tz: &TimeZone, ms: f64, with_time: bool, st: DateStyle) -> String {
    let ok = time::valid(ms);
    let c = if ok { Some(time::to_local(tz, ms)) } else { None };
    // years outside 1..=9999 render empty in the input form (FMT-61); ≥10000 is
    // shown with 5+ digits in the plain forms (FMT-52)
    match st {
        DateStyle::Input => {
            let kind = if with_time { "datetime-local" } else { "date" };
            let val = match c {
                Some(c) if c.y >= 1 => iso_cell(&c, with_time, false),
                _ => String::new(),
            };
            format!("<in:{kind}={val}>")
        }
        DateStyle::Iso => match c { Some(c) => iso_cell(&c, with_time, true), None => "Invalid date".into() },
        DateStyle::Blank => String::new(),
        DateStyle::InputBare => match c { Some(c) if c.y >= 1 => iso_cell(&c, with_time, false), _ => String::new() },
        DateStyle::Locale => match c {
            Some(c) => {
                let y = if c.y >= 0 { format!("{:04}", c.y) } else { format!("-{:06}", -c.y) };
                let d = format!("{:02}/{:02}/{y}", c.mo, c.d);
                if with_time {
                    let (h12, ap) = match c.h { 0 => (12, "AM"), 1..=11 => (c.h, "AM"), 12 => (12, "PM"), h => (h - 12, "PM") };
                    format!("{d} {h12}:{:02} {ap}", c.mi)
                } else { d }
            }
            None => "Invalid date".into(),
        },
    }
}
/// ISO cell text; `secs` = always show seconds (plain text form), else the
/// input form shows seconds only when non-zero (milliseconds never: 1142)
fn iso_cell(c: &time::Civil, with_time: bool, secs: bool) -> String {
    let d = ymd(c.y, c.mo, c.d);
    if !with_time { return d; }
    if secs || c.s != 0 { format!("{d}T{:02}:{:02}:{:02}", c.h, c.mi, c.s) } else { format!("{d}T{:02}:{:02}", c.h, c.mi) }
}


/// Collapse whitespace runs to one space and trim (a cell shows text the way
/// the table's HTML flow lays it out: `"a\tb"` → `a b`, `"  3"` → `3`).
pub fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut sp = false;
    for ch in s.chars() {
        if matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0c') { sp = true; continue; }
        if sp && !out.is_empty() { out.push(' '); }
        sp = false;
        out.push(ch);
    }
    out
}

fn num_cell(x: f64) -> String {
    if x.is_infinite() { "∞".into() } else { fmt_num(x) }
}

/// Text of one table cell (BASES-FMT-40, 58).
pub fn cell_text(tz: &TimeZone, v: &Value, st: DateStyle) -> String {
    match v {
        Value::List(_) => list_cell(tz, v, st),
        _ => scalar_cell(tz, v, st, false),
    }
}

fn scalar_cell(tz: &TimeZone, v: &Value, st: DateStyle, in_list: bool) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => {
            let c = if *b { "[x]" } else { "[ ]" };
            if in_list { format!("{{{c}}}") } else { c.into() }
        }
        Value::Num(x) => num_cell(*x),
        Value::Str(s) => collapse_ws(s),
        Value::Date { ms, time } => date_cell(tz, *ms, *time, st),
        Value::Dur(d) => time::humanize(d.total_ms()),
        Value::List(_) => list_cell(tz, v, st),
        Value::Obj(_) => obj_json(tz, v),
        Value::Link(l) => collapse_ws(&link_display(l)),
        Value::File(p) => file_basename(p).to_string(),
        Value::Url(u) => u.to_string(),
        Value::Regex(r) => regex_text(r),
        Value::Html(h) => super::super::html::cell_text(h),
        Value::Image(_) | Value::Icon(_) => String::new(),
        Value::Tag(t) => t.to_string(),
    }
}

/// List chips (FMT-58): scalars joined by a space, every nested list its own
/// block (line break before and after), empty members dropped. In a list
/// that also holds a boolean (checkbox chip), a number chip is followed by
/// an extra space (corpus 0029/0110/0113 fx04: `x y 3  {[x]}`, `3  x y {[x]}`;
/// lists without a boolean are single-spaced: 0110 `9 10 a A b B`).
/// Iterative: deep nesting cannot overflow.
fn list_cell(tz: &TimeZone, v: &Value, st: DateStyle) -> String {
    // flatten into lines of chips; a nested list starts and ends a line
    let mut lines: Vec<Vec<(String, bool)>> = vec![Vec::new()];
    enum W<'a> { V(&'a Value, usize), Break }
    let mut stack: Vec<W> = Vec::new();
    if let Value::List(l) = v { for x in l.iter().rev() { stack.push(W::V(x, 1)); } }
    while let Some(w) = stack.pop() {
        match w {
            W::Break => { if !lines.last().map(|l| l.is_empty()).unwrap_or(true) { lines.push(Vec::new()); } }
            W::V(Value::List(l), depth) => {
                if l.is_empty() { continue; }
                stack.push(W::Break);
                for x in l.iter().rev() { stack.push(W::V(x, depth + 1)); }
                stack.push(W::Break);
            }
            W::V(x, _) => {
                let t = scalar_cell(tz, x, st, true);
                if t.is_empty() { continue; }
                if let Some(cur) = lines.last_mut() { cur.push((t, matches!(x, Value::Num(_)))); }
            }
        }
    }
    // a list whose only chip is a checkbox shows it bare (1002/1049/1053
    // `list(true)` → `[x]`); next to other chips it is wrapped `{[x]}` (0113)
    let chips: usize = lines.iter().map(Vec::len).sum();
    if chips == 1 {
        for l in lines.iter_mut() {
            for (t, _) in l.iter_mut() {
                if t == "{[x]}" || t == "{[ ]}" { *t = t[1..t.len() - 1].to_string(); }
            }
        }
    }
    let has_bool = matches!(v, Value::List(l) if l.iter().any(|x| matches!(x, Value::Bool(_))));
    let mut out = Vec::new();
    for l in lines.into_iter().filter(|l| !l.is_empty()) {
        let mut s = String::new();
        for (i, (t, _)) in l.iter().enumerate() {
            if i > 0 { s.push(' '); if l[i - 1].1 && has_bool { s.push(' '); } }
            s.push_str(t);
        }
        out.push(s);
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn utc() -> TimeZone { TimeZone::UTC }
    #[test]
    fn bases_value_cells() {
        let tz = utc();
        let st = DateStyle::Locale;
        assert_eq!(cell_text(&tz, &Value::Num(1.0 / 0.0), st), "∞");
        assert_eq!(cell_text(&tz, &Value::Num(-1.0 / 0.0), st), "∞");
        assert_eq!(cell_text(&tz, &Value::Num(0.0 / 0.0), st), "NaN");
        assert_eq!(cell_text(&tz, &Value::Bool(true), st), "[x]");
        assert_eq!(cell_text(&tz, &s("a\tb\\c"), st), "a b\\c");
        assert_eq!(cell_text(&tz, &s("  3"), st), "3");
        let l = list(vec![s("x"), s("y"), Value::Num(3.0), Value::Bool(true)]);
        assert_eq!(cell_text(&tz, &l, st), "x y 3  {[x]}");
        let n = list(vec![list(vec![Value::Num(1.0), Value::Num(2.0)]), list(vec![Value::Num(3.0)])]);
        assert_eq!(cell_text(&tz, &n, st), "1 2\n3");
        let n = list(vec![Value::Num(1.0), list(vec![Value::Num(2.0), list(vec![Value::Num(3.0), list(vec![Value::Num(4.0)])])])]);
        assert_eq!(cell_text(&tz, &n, st), "1\n2\n3\n4");
        assert_eq!(to_text(&tz, &n), "1, 2, 3, 4");
        let o = Value::Obj(Rc::new(vec![("k".into(), Value::Num(1.0)), ("s".into(), s("x"))]));
        assert_eq!(to_text(&tz, &o), r#"{"k":"1","s":"x"}"#);
        let r = Value::Regex(Rc::new(Re { src: "l".into(), flags: "gimsuyd".into() }));
        assert_eq!(to_text(&tz, &r), "/l/dgimsuy");
        let ms = 1706743800000.0; // 2024-01-31T23:30:00Z
        assert_eq!(cell_text(&tz, &Value::Date { ms, time: true }, st), "01/31/2024 11:30 PM");
        assert_eq!(cell_text(&tz, &Value::Date { ms, time: true }, DateStyle::Input), "<in:datetime-local=2024-01-31T23:30>");
        assert_eq!(cell_text(&tz, &Value::Date { ms: 1706659200000.0, time: false }, DateStyle::Iso), "2024-01-31");
        let lk = Link { target: "fx01".into(), display: Some("alias one".into()) };
        assert_eq!(link_source(&lk), "[[fx01|alias one]]");
        assert_eq!(cell_text(&tz, &Value::Link(Rc::new(lk)), st), "alias one");
    }
}
