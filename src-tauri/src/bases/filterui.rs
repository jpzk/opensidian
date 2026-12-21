// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* bases/filterui.rs — the filter editor's model: filter expression ⇄
   (property, operator, value) rows (BASES-FMT-42, 44, 45, UI-11, 39, 41).

   A `filters:` tree (V, as read by write.rs) becomes a `Filters` value: a
   root group (conjunction `and` / `or` / `not` = "All / Any / None of the
   following are true") whose items are structured rows, raw formula rows
   (anything that does not have one of the menu's exact shapes — the row
   then shows the `</>` formula editor), nested groups, or opaque YAML the
   editor does not touch (non-string items, mappings that are not a single
   conjunction).

   Operators per property type in menu order (FMT-44 = UI-39, run10-ui.json):
   text 14, number 8, date 8, list 10, checkbox 2, file 8; `datetime` has no
   operators (stock shows a raw row with the property named). Expressions
   (FMT-45, run10-SEL-*, r08/p_q45): comparisons `p == "v"` / `num >= 5` /
   `ok != true`, methods `p.contains("v")` / `p.containsAny("a", "b")` /
   `file.inFolder("v")`, empty tests drop the value `p.isEmpty()`, every
   negation is `!` + the positive form, dates stay string literals. Changing
   the operator keeps the value (single ⇄ list ⇄ dropped as the arity says).

   Writing back (`to_v`): an unchanged row keeps its source text (so `(a)`,
   `note.x`, single quotes survive); empty rows, value-less rows of operators
   that need a value and empty groups are not persisted (FMT-46 / UI-41);
   an empty root removes `filters`. Pure (bases/mod.rs rule). */

use super::expr::lex::{is_ident_char, is_ident_start};
use super::expr::parse::{parse, BinOp, Expr};
use super::jsnum::fmt_num;
use super::write::V;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PType { Text, Number, Date, Datetime, List, Checkbox, File }

impl PType {
    /// from the vault's property type names (types.json / Edit property)
    pub fn from_name(s: &str) -> PType {
        match s {
            "number" => PType::Number,
            "date" => PType::Date,
            "datetime" => PType::Datetime,
            "multitext" | "tags" | "aliases" | "list" => PType::List,
            "checkbox" => PType::Checkbox,
            "file" => PType::File,
            _ => PType::Text,
        }
    }
}

/// the type of a built-in id (`file` and `file.*`), None for note / formula ids
pub fn builtin_type(id: &str) -> Option<PType> {
    Some(match id {
        "file" => PType::File,
        "file.size" => PType::Number,
        "file.ctime" | "file.mtime" => PType::Datetime,
        "file.tags" | "file.links" | "file.embeds" | "file.backlinks" | "file.aliases" => PType::List,
        _ if id.starts_with("file.") => PType::Text,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    // text / list (shared)
    Is, IsNot, StartsWith, EndsWith, IsEmpty, Contains, ContainsAny, ContainsAll,
    NotStartsWith, NotEndsWith, IsNotEmpty, NotContains, NotContainsAny, NotContainsAll,
    // number
    Eq, Ne, Lt, Le, Gt, Ge,
    // date
    On, NotOn, Before, OnOrBefore, After, OnOrAfter,
    // list
    IsExactly, IsNotExactly,
    // file
    LinksTo, InFolder, HasTag, HasProperty, NotLinksTo, NotInFolder, NotHasTag, NotHasProperty,
}

use Op::*;

const TEXT: &[Op] = &[Is, IsNot, StartsWith, EndsWith, IsEmpty, Contains, ContainsAny, ContainsAll,
    NotStartsWith, NotEndsWith, IsNotEmpty, NotContains, NotContainsAny, NotContainsAll];
const NUMBER: &[Op] = &[Eq, Ne, Lt, Le, Gt, Ge, IsEmpty, IsNotEmpty];
const DATE: &[Op] = &[On, NotOn, Before, OnOrBefore, After, OnOrAfter, IsEmpty, IsNotEmpty];
const LIST: &[Op] = &[IsExactly, IsNotExactly, IsEmpty, Contains, ContainsAny, ContainsAll,
    IsNotEmpty, NotContains, NotContainsAny, NotContainsAll];
const CHECKBOX: &[Op] = &[Is, IsNot];
const FILE: &[Op] = &[LinksTo, InFolder, HasTag, HasProperty, NotLinksTo, NotInFolder, NotHasTag, NotHasProperty];

/// the operator menu of a type, in stock's order (FMT-44)
pub fn ops(t: PType) -> &'static [Op] {
    match t {
        PType::Text => TEXT,
        PType::Number => NUMBER,
        PType::Date => DATE,
        PType::Datetime => &[],
        PType::List => LIST,
        PType::Checkbox => CHECKBOX,
        PType::File => FILE,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arity { Zero, One, Many }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Form { Cmp(BinOp), Method(&'static str, Arity) }

impl Op {
    /// the English menu label (stock's text; the UI localises by `key`)
    pub fn label(self) -> &'static str {
        match self {
            Is => "is", IsNot => "is not", StartsWith => "starts with", EndsWith => "ends with",
            IsEmpty => "is empty", Contains => "contains", ContainsAny => "contains any of",
            ContainsAll => "contains all of", NotStartsWith => "does not start with",
            NotEndsWith => "does not end with", IsNotEmpty => "is not empty",
            NotContains => "does not contain", NotContainsAny => "does not contain any of",
            NotContainsAll => "does not contain all of",
            Eq => "=", Ne => "≠", Lt => "<", Le => "≤", Gt => ">", Ge => "≥",
            On => "on", NotOn => "not on", Before => "before", OnOrBefore => "on or before",
            After => "after", OnOrAfter => "on or after",
            IsExactly => "is exactly", IsNotExactly => "is not exactly",
            LinksTo => "links to", InFolder => "in folder", HasTag => "has tag",
            HasProperty => "has property", NotLinksTo => "does not link to",
            NotInFolder => "is not in folder", NotHasTag => "does not have tag",
            NotHasProperty => "does not have property",
        }
    }
    /// a stable id for the UI / i18n (`bases-filter-op-<key>`)
    pub fn key(self) -> &'static str {
        match self {
            Is => "is", IsNot => "is-not", StartsWith => "starts-with", EndsWith => "ends-with",
            IsEmpty => "is-empty", Contains => "contains", ContainsAny => "contains-any",
            ContainsAll => "contains-all", NotStartsWith => "not-starts-with",
            NotEndsWith => "not-ends-with", IsNotEmpty => "is-not-empty",
            NotContains => "not-contains", NotContainsAny => "not-contains-any",
            NotContainsAll => "not-contains-all",
            Eq => "eq", Ne => "ne", Lt => "lt", Le => "le", Gt => "gt", Ge => "ge",
            On => "on", NotOn => "not-on", Before => "before", OnOrBefore => "on-or-before",
            After => "after", OnOrAfter => "on-or-after",
            IsExactly => "is-exactly", IsNotExactly => "is-not-exactly",
            LinksTo => "links-to", InFolder => "in-folder", HasTag => "has-tag",
            HasProperty => "has-property", NotLinksTo => "not-links-to",
            NotInFolder => "not-in-folder", NotHasTag => "not-has-tag",
            NotHasProperty => "not-has-property",
        }
    }
    pub fn from_key(t: PType, k: &str) -> Option<Op> { ops(t).iter().copied().find(|o| o.key() == k) }
    pub fn from_label(t: PType, l: &str) -> Option<Op> { ops(t).iter().copied().find(|o| o.label() == l) }

    /// (negated, positive form)
    fn form(self) -> (bool, Form) {
        use Arity::*;
        let m = |n, a| Form::Method(n, a);
        match self {
            Is | IsExactly | Eq | On => (false, Form::Cmp(BinOp::Eq)),
            IsNot | IsNotExactly | Ne | NotOn => (false, Form::Cmp(BinOp::Ne)),
            Lt | Before => (false, Form::Cmp(BinOp::Lt)),
            Le | OnOrBefore => (false, Form::Cmp(BinOp::Le)),
            Gt | After => (false, Form::Cmp(BinOp::Gt)),
            Ge | OnOrAfter => (false, Form::Cmp(BinOp::Ge)),
            StartsWith => (false, m("startsWith", One)),
            NotStartsWith => (true, m("startsWith", One)),
            EndsWith => (false, m("endsWith", One)),
            NotEndsWith => (true, m("endsWith", One)),
            IsEmpty => (false, m("isEmpty", Zero)),
            IsNotEmpty => (true, m("isEmpty", Zero)),
            Contains => (false, m("contains", One)),
            NotContains => (true, m("contains", One)),
            ContainsAny => (false, m("containsAny", Many)),
            NotContainsAny => (true, m("containsAny", Many)),
            ContainsAll => (false, m("containsAll", Many)),
            NotContainsAll => (true, m("containsAll", Many)),
            LinksTo => (false, m("hasLink", One)),
            NotLinksTo => (true, m("hasLink", One)),
            InFolder => (false, m("inFolder", One)),
            NotInFolder => (true, m("inFolder", One)),
            HasTag => (false, m("hasTag", One)),
            NotHasTag => (true, m("hasTag", One)),
            HasProperty => (false, m("hasProperty", One)),
            NotHasProperty => (true, m("hasProperty", One)),
        }
    }
    /// unary operators have no value input (UI-40)
    pub fn takes_value(self) -> bool { !matches!(self.form().1, Form::Method(_, Arity::Zero)) }
    /// the value is a list of strings (contains any / all of)
    pub fn takes_list(self) -> bool { matches!(self.form().1, Form::Method(_, Arity::Many)) }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    None,
    Str(String),
    Strs(Vec<String>),
    Num(f64),
    Bool(bool),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// property id: a note key (bare, or `note.<k>` when the key is reserved),
    /// `formula.<name>`, `file.<prop>`, or `file` for the file operators
    pub prop: String,
    pub op: Op,
    pub value: Value,
    /// the expression this row was read from (kept on write while unchanged)
    pub src: Option<String>,
}

impl Row {
    pub fn new(prop: &str, op: Op, value: Value) -> Row { Row { prop: prop.to_string(), op, value, src: None } }
    /// the operator change: the row is replaced in place and keeps its value
    /// as far as the new operator takes one (FMT-45)
    pub fn with_op(&self, op: Op) -> Row {
        let value = if !op.takes_value() {
            Value::None
        } else if op.takes_list() {
            match &self.value {
                Value::Str(s) => Value::Strs(vec![s.clone()]),
                v => v.clone(),
            }
        } else {
            match &self.value {
                Value::Strs(v) if v.len() == 1 || !matches!(op.form().1, Form::Cmp(_)) => {
                    v.first().map(|s| Value::Str(s.clone())).unwrap_or(Value::None)
                }
                v => v.clone(),
            }
        };
        Row { prop: self.prop.clone(), op, value, src: None }
    }
    fn same(&self, o: &Row) -> bool { self.prop == o.prop && self.op == o.op && self.value == o.value }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conj { And, Or, Not }

impl Conj {
    pub fn key(self) -> &'static str { match self { Conj::And => "and", Conj::Or => "or", Conj::Not => "not" } }
    pub fn from_key(k: &str) -> Option<Conj> {
        match k { "and" => Some(Conj::And), "or" => Some(Conj::Or), "not" => Some(Conj::Not), _ => None }
    }
    /// the conjunction select's label (UI-11)
    pub fn label(self) -> &'static str {
        match self {
            Conj::And => "All the following are true",
            Conj::Or => "Any of the following are true",
            Conj::Not => "None of the following are true",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Row(Row),
    /// formula row; `prop` names the property when the shape was a row of a
    /// type without operators (datetime)
    Raw { expr: String, prop: Option<String> },
    Group(Group),
    /// YAML the editor shows read-only and writes back unchanged
    Opaque(V),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub conj: Conj,
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Filters {
    pub root: Group,
    /// the YAML was a single expression string (`filters: 'x'`); written back
    /// as a string while it stays one `and` item
    pub bare: bool,
}

/* ---------- expression → row ---------- */

const RESERVED: &[&str] = &["file", "note", "formula", "this", "true", "false", "null"];

fn ident_ok(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(is_ident_start) && c.all(is_ident_char)
}

/// the row id of note key `k`: bare, or `note.<k>` when reserved / not an identifier
pub fn note_id(k: &str) -> String {
    if ident_ok(k) && !RESERVED.contains(&k) && !k.contains('.') { k.to_string() } else { format!("note.{k}") }
}

/// the property id of a row's left-hand side
fn prop_of(e: &Expr, file_ok: bool) -> Option<String> {
    let (r, k) = match e {
        Expr::Ident(n) if n == "file" && file_ok => return Some("file".into()),
        Expr::Ident(n) if !RESERVED.contains(&n.as_str()) => return Some(n.clone()),
        Expr::Member(r, k) => (r, k.clone()),
        Expr::Index(r, i) => match &**i { Expr::Str(s) => (r, s.clone()), _ => return None },
        _ => return None,
    };
    let Expr::Ident(ns) = &**r else { return None };
    match ns.as_str() {
        "note" => Some(note_id(&k)),
        "formula" => Some(format!("formula.{k}")),
        "file" if ident_ok(&k) => Some(format!("file.{k}")),
        _ => None,
    }
}

fn num_lit(e: &Expr) -> Option<f64> {
    match e {
        Expr::Num(x) => Some(*x),
        Expr::Neg(b) => if let Expr::Num(x) = **b { Some(-x) } else { None },
        _ => None,
    }
}

fn strs(args: &[Expr]) -> Option<Vec<String>> {
    args.iter().map(|a| if let Expr::Str(s) = a { Some(s.clone()) } else { None }).collect()
}

fn type_of(prop: &str, ty: &dyn Fn(&str) -> PType) -> PType { builtin_type(prop).unwrap_or_else(|| ty(prop)) }

/// one filter expression as the editor shows it
pub fn row_of(expr: &str, ty: &dyn Fn(&str) -> PType) -> Item {
    let raw = |prop: Option<String>| Item::Raw { expr: expr.to_string(), prop };
    let Ok(e) = parse(expr) else { return raw(None) };
    let (neg, inner) = match &e { Expr::Not(b) => (true, &**b), e => (false, e) };
    let (prop, form, value) = match inner {
        Expr::Method(recv, name, args) => {
            let Some(prop) = prop_of(recv, true) else { return raw(None) };
            let t = type_of(&prop, ty);
            let Some(op) = ops(t).iter().copied().find(|o| matches!(o.form(), (n, Form::Method(m, _)) if n == neg && m == name.as_str())) else {
                return raw(ops(t).is_empty().then_some(prop));
            };
            let Form::Method(_, ar) = op.form().1 else { unreachable!() };
            let v = match (ar, strs(args)) {
                (Arity::Zero, _) if args.is_empty() => Value::None,
                (Arity::One, Some(s)) if s.len() == 1 => Value::Str(s[0].clone()),
                (Arity::Many, Some(s)) => Value::Strs(s),
                _ => return raw(None),
            };
            return Item::Row(Row { prop, op, value: v, src: Some(expr.to_string()) });
        }
        Expr::Chain(lhs, rest) if !neg && rest.len() == 1 => {
            let Some(prop) = prop_of(lhs, false) else { return raw(None) };
            let (b, rhs) = &rest[0];
            (prop, Form::Cmp(*b), rhs)
        }
        _ => return raw(None),
    };
    let t = type_of(&prop, ty);
    let v = match t {
        PType::Number => num_lit(value).map(Value::Num),
        PType::Checkbox => if let Expr::Bool(b) = value { Some(Value::Bool(*b)) } else { None },
        PType::Text | PType::Date => if let Expr::Str(s) = value { Some(Value::Str(s.clone())) } else { None },
        PType::List => match value {
            Expr::Str(s) => Some(Value::Str(s.clone())),
            Expr::List(v) => strs(v).map(Value::Strs),
            _ => None,
        },
        PType::Datetime | PType::File => None,
    };
    let op = ops(t).iter().copied().find(|o| o.form() == (false, form));
    match (op, v) {
        (Some(op), Some(value)) => Item::Row(Row { prop, op, value, src: Some(expr.to_string()) }),
        _ => raw(ops(t).is_empty().then_some(prop)),
    }
}

/* ---------- row → expression ---------- */

fn str_lit(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if c.is_control() => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn lhs(prop: &str) -> String {
    let acc = |ns: &str, k: &str| if ident_ok(k) { format!("{ns}.{k}") } else { format!("{ns}[{}]", str_lit(k)) };
    if prop == "file" {
        "file".into()
    } else if let Some(k) = prop.strip_prefix("file.") {
        format!("file.{k}")
    } else if let Some(k) = prop.strip_prefix("formula.") {
        acc("formula", k)
    } else if let Some(k) = prop.strip_prefix("note.") {
        acc("note", k)
    } else if note_id(prop) == prop {
        prop.to_string()
    } else {
        acc("note", prop)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum RowError {
    /// no property, or an operator that needs a value has none: not persisted
    Incomplete,
    /// the value does not fit the operator / cannot be written as a literal
    Invalid(String),
}

/// the expression stock writes for a row (FMT-45)
pub fn expr_of(r: &Row) -> Result<String, RowError> {
    if r.prop.is_empty() { return Err(RowError::Incomplete); }
    let (neg, form) = r.op.form();
    let bad = || RowError::Invalid(format!("{:?} does not fit {}", r.value, r.op.label()));
    let body = match form {
        Form::Cmp(b) => {
            let sym = match b { BinOp::Eq => "==", BinOp::Ne => "!=", BinOp::Lt => "<", BinOp::Le => "<=", BinOp::Gt => ">", BinOp::Ge => ">=", _ => return Err(bad()) };
            let lit = match &r.value {
                Value::None => return Err(RowError::Incomplete),
                Value::Str(s) => str_lit(s),
                Value::Strs(v) => format!("[{}]", v.iter().map(|s| str_lit(s)).collect::<Vec<_>>().join(", ")),
                Value::Bool(b) => b.to_string(),
                Value::Num(x) => {
                    let s = fmt_num(*x);
                    if !x.is_finite() || s.contains('e') { return Err(bad()); }
                    s
                }
            };
            format!("{} {sym} {lit}", lhs(&r.prop))
        }
        Form::Method(m, ar) => {
            let args = match (ar, &r.value) {
                (Arity::Zero, _) => String::new(),
                (Arity::One, Value::Str(s)) => str_lit(s),
                (Arity::Many, Value::Strs(v)) if !v.is_empty() => v.iter().map(|s| str_lit(s)).collect::<Vec<_>>().join(", "),
                (Arity::Many, Value::Str(s)) => str_lit(s),
                (_, Value::None) | (Arity::Many, Value::Strs(_)) => return Err(RowError::Incomplete),
                _ => return Err(bad()),
            };
            format!("{}.{m}({args})", lhs(&r.prop))
        }
    };
    Ok(if neg { format!("!{body}") } else { body })
}

/* ---------- filter tree ⇄ V ---------- */

fn group_of(conj: Conj, items: &V, ty: &dyn Fn(&str) -> PType) -> Option<Group> {
    let V::Seq(v) = items else { return None };
    Some(Group { conj, items: v.iter().map(|i| item_of(i, ty)).collect() })
}

fn item_of(v: &V, ty: &dyn Fn(&str) -> PType) -> Item {
    match v {
        V::Str(s) => row_of(s, ty),
        V::Map(m) if m.len() == 1 => match (Conj::from_key(&m[0].0), group_of_v(&m[0], ty)) {
            (Some(_), Some(g)) => Item::Group(g),
            _ => Item::Opaque(v.clone()),
        },
        _ => Item::Opaque(v.clone()),
    }
}

fn group_of_v((k, items): &(String, V), ty: &dyn Fn(&str) -> PType) -> Option<Group> {
    group_of(Conj::from_key(k)?, items, ty)
}

/// the editor's view of a `filters` value (None/absent → an empty `and`)
pub fn from_v(v: Option<&V>, ty: &dyn Fn(&str) -> PType) -> Filters {
    match v {
        None | Some(V::Null) => Filters { root: Group { conj: Conj::And, items: vec![] }, bare: false },
        Some(V::Str(_)) => Filters { root: Group { conj: Conj::And, items: vec![item_of(v.unwrap(), ty)] }, bare: true },
        Some(V::Map(m)) if m.len() == 1 => match group_of_v(&m[0], ty) {
            Some(root) => Filters { root, bare: false },
            None => Filters { root: Group { conj: Conj::And, items: vec![Item::Opaque(v.unwrap().clone())] }, bare: true },
        },
        Some(o) => Filters { root: Group { conj: Conj::And, items: vec![Item::Opaque(o.clone())] }, bare: true },
    }
}

fn item_v(i: &Item, ty: &dyn Fn(&str) -> PType) -> Result<Option<V>, RowError> {
    Ok(match i {
        Item::Row(r) => {
            if let Some(src) = &r.src {
                if matches!(row_of(src, ty), Item::Row(ref o) if o.same(r)) {
                    return Ok(Some(V::Str(src.clone())));
                }
            }
            match expr_of(r) {
                Ok(e) => Some(V::Str(e)),
                Err(RowError::Incomplete) => None,
                Err(e) => return Err(e),
            }
        }
        Item::Raw { expr, .. } => (!expr.trim().is_empty()).then(|| V::Str(expr.clone())),
        Item::Group(g) => group_v(g, ty)?,
        Item::Opaque(v) => Some(v.clone()),
    })
}

fn group_v(g: &Group, ty: &dyn Fn(&str) -> PType) -> Result<Option<V>, RowError> {
    let mut out = Vec::new();
    for i in &g.items {
        if let Some(v) = item_v(i, ty)? { out.push(v); }
    }
    Ok((!out.is_empty()).then(|| V::Map(vec![(g.conj.key().to_string(), V::Seq(out))])))
}

/// the `filters` value to write (None: remove the key) — EditOp::Filters
pub fn to_v(f: &Filters, ty: &dyn Fn(&str) -> PType) -> Result<Option<V>, RowError> {
    if f.bare && f.root.conj == Conj::And && f.root.items.len() == 1 && !matches!(f.root.items[0], Item::Group(_)) {
        return item_v(&f.root.items[0], ty);
    }
    group_v(&f.root, ty)
}

#[cfg(test)]
mod tests;
