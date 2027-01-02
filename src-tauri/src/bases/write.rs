// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* bases/write.rs — UI edits of a `.base` as round-trip preserving span edits
   (SPEC §3 D-3, BASES-FMT-31..48, §6.2).

   Stock re-serialises the whole file on every UI write (comments dropped,
   unknown view keys moved, quoting changed: BASES-FMT-31). We do not. A UI
   action is an `EditOp`; it is applied in two steps:

   1. on the semantic tree (`V`): the op computes the TARGET document, putting
      new keys where stock puts them (sort/limit/summaries after `order`,
      groupBy between `name` and `order`, properties after `formulas`, …);
   2. on the text: the old node tree is diffed against the target and only the
      lines of the nodes that differ are replaced, removed or inserted, in the
      file's own indentation, line endings (CRLF kept) and BOM. Untouched
      siblings — comments, unknown keys, quoting, flow lists — keep their bytes.

   The result is re-parsed and must equal the target; anything else is
   `Refused` (never a guessed write). Refused too: anchors / aliases / tags or
   tab indentation in a touched span, full-line comments inside a span that
   would be re-rendered, duplicate keys in a touched mapping, key moves. The
   UI then keeps the change in the open view only and shows the D-3 notice.

   A ```` ```base ```` fence inside a note is edited the same way; only the
   fence's inner lines change (BASES-FMT-43; stock adds a blank line: we not).

   Pure: no file-system, network or Tauri API (bases/mod.rs rule). */

use super::jsnum::fmt_num;
use super::schema::{default_view, parse_base, BaseError};
use super::yaml::{self, Node, Style, Yaml};

/// a style-free YAML value: what two files "mean" (§6.2 (a))
#[derive(Clone, Debug)]
pub enum V {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Seq(Vec<V>),
    Map(Vec<(String, V)>),
}

impl PartialEq for V {
    /// semantic equality: mappings compare as key sets (stock moves unknown
    /// keys, the order of the keys WE write is pinned by bases_write_forms),
    /// sequences in order, numbers by value
    fn eq(&self, o: &V) -> bool {
        match (self, o) {
            (V::Null, V::Null) => true,
            (V::Bool(a), V::Bool(b)) => a == b,
            (V::Num(a), V::Num(b)) => a == b || (a.is_nan() && b.is_nan()),
            (V::Str(a), V::Str(b)) => a == b,
            (V::Seq(a), V::Seq(b)) => a == b,
            (V::Map(a), V::Map(b)) => a.len() == b.len() && a.iter().all(|(k, v)| b.iter().any(|(k2, v2)| k == k2 && v == v2)),
            _ => false,
        }
    }
}

impl V {
    pub fn s(x: &str) -> V { V::Str(x.to_string()) }
    pub fn get(&self, k: &str) -> Option<&V> {
        if let V::Map(m) = self { m.iter().rev().find(|(a, _)| a == k).map(|(_, v)| v) } else { None }
    }
    pub fn as_str(&self) -> Option<&str> { if let V::Str(s) = self { Some(s) } else { None } }
    /// strict equality INCLUDING mapping key order (used to decide "unchanged")
    fn same(&self, o: &V) -> bool {
        match (self, o) {
            (V::Seq(a), V::Seq(b)) => a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.same(y)),
            (V::Map(a), V::Map(b)) => a.len() == b.len() && a.iter().zip(b).all(|((k, x), (k2, y))| k == k2 && x.same(y)),
            _ => self == o,
        }
    }
}

/// the meaning of a parsed node (duplicate keys: the last one wins, like the reader)
pub fn value(n: &Node) -> V {
    match &n.v {
        Yaml::Null => V::Null,
        Yaml::Bool(b) => V::Bool(*b),
        Yaml::Num(x) => V::Num(*x),
        Yaml::Str(s) => V::Str(s.clone()),
        Yaml::Seq(v) => V::Seq(v.iter().map(value).collect()),
        Yaml::Map(m) => {
            let mut o: Vec<(String, V)> = Vec::new();
            for (k, v) in m {
                let k = k.key_text();
                o.retain(|(a, _)| *a != k);
                o.push((k, value(v)));
            }
            V::Map(o)
        }
    }
}

/// parse a whole `.base` text into its meaning (`Null` for an empty file)
pub fn semantic(src: &str) -> Result<V, String> {
    match yaml::parse(src) {
        Ok(Some(n)) => Ok(value(&n)),
        Ok(None) => Ok(V::Null),
        Err(e) => Err(e.to_string()),
    }
}

/// which view an op targets: the index the UI showed, checked against the
/// name (the file may have changed underneath, D-5)
#[derive(Clone, Debug, PartialEq)]
pub struct ViewRef {
    pub index: usize,
    pub name: Option<String>,
}

impl ViewRef {
    pub fn at(index: usize, name: &str) -> ViewRef { ViewRef { index, name: Some(name.to_string()) } }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Scope {
    /// top-level `filters` ("All views")
    Global,
    /// the view's own `filters` ("This view")
    View(ViewRef),
}

/// one UI write (BASES-FMT-32..48)
#[derive(Clone, Debug, PartialEq)]
pub enum EditOp {
    /// `sort:` of the view, primary first; an empty list writes `sort: []`
    Sort { view: ViewRef, sort: Vec<(String, bool)> },
    /// `groupBy: {property, direction}` (None removes it) — FMT-33, UI-55
    GroupBy { view: ViewRef, group: Option<(String, bool)> },
    /// remove the first `order` entry equal to `id` (Hide column, FMT-34)
    HideColumn { view: ViewRef, id: String },
    /// append `id` to `order` unless present (properties picker, Add formula)
    AddColumn { view: ViewRef, id: String },
    /// move the `order` entry `id` to position `to` (column drag)
    MoveColumn { view: ViewRef, id: String, to: usize },
    /// `limit: N` (None removes) — FMT-37
    Limit { view: ViewRef, limit: Option<u64> },
    /// `summaries: {col: name}` (None removes the column's entry) — FMT-32/47
    Summary { view: ViewRef, col: String, summary: Option<String> },
    /// any other view key (markers, indentProperties, separator, image,
    /// imageFit, imageAspectRatio, cardSize, groupOrder, type, …) — FMT-48
    ViewKey { view: ViewRef, key: String, value: Option<V> },
    /// Kanban column drag (BASES-SEM-29): move group `key` (None = the `None`
    /// column) in the view's `groupOrder` to just before group `before`
    /// (None = to the end). Rebased on the file's CURRENT `groupOrder`; `shown`
    /// (the columns the board showed) seeds the list only when the view has
    /// none yet — FMT-68
    MoveGroup { view: ViewRef, key: Option<String>, before: Option<Option<String>>, shown: Vec<Option<String>> },
    /// Kanban "Add column" (§8 Q-KB-3): append `key` to `groupOrder` unless
    /// listed (seeded from `shown` like MoveGroup) — FMT-68
    AddGroup { view: ViewRef, key: Option<String>, shown: Vec<Option<String>> },
    /// Configure view rename, in place — FMT-48
    RenameView { view: ViewRef, name: String },
    /// Add view: appends `- type: <kind>` + `name: <name>` — FMT-36
    AddView { kind: String, name: String },
    /// remove the view
    RemoveView { view: ViewRef },
    /// duplicate the view (copy appended with a new name)
    DuplicateView { view: ViewRef, name: String },
    /// `formulas.<name>: <expr>` (None removes it) — FMT-47
    Formula { name: String, expr: Option<String> },
    /// rename a formula key in place and every `formula.<from>` id that refers
    /// to it (order, sort, groupBy, summaries, properties) — FMT-47
    RenameFormula { from: String, to: String },
    /// `properties: {<id>: {<key>: value}}` (displayName …) — FMT-35
    Property { id: String, key: String, value: Option<V> },
    /// replace a filter tree (the filter editor's result); None removes it
    Filters { scope: Scope, value: Option<V> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum WriteError {
    /// the current bytes do not parse: nothing is written (the op waits)
    Parse(BaseError),
    /// the target no longer exists (view removed / renamed outside): drop the op
    Dropped(String),
    /// the span writer will not touch this construct (D-3 notice)
    Refused(String),
}

fn refused<T>(m: impl Into<String>) -> Result<T, WriteError> { Err(WriteError::Refused(m.into())) }

/* ---------- step 1: the op on the semantic tree ---------- */

/// where stock puts a key it adds (BASES-FMT-32..37, 47, 48)
const TOP_ORDER: &[&str] = &["filters", "formulas", "properties", "summaries", "views"];
const VIEW_ORDER: &[&str] = &[
    "type", "name", "filters", "groupBy", "groupOrder", "order", "sort", "limit", "summaries", "columnSize",
    "markers", "indentProperties", "separator", "image", "imageFit", "imageAspectRatio", "cardSize",
];

fn map_mut(v: &mut V) -> Option<&mut Vec<(String, V)>> { if let V::Map(m) = v { Some(m) } else { None } }

/// set `key` in `m`: in place when present, else at stock's position
fn map_set(m: &mut Vec<(String, V)>, key: &str, val: V, order: &[&str]) {
    if let Some(i) = m.iter().rposition(|(k, _)| k == key) {
        m[i].1 = val;
        return;
    }
    let rank = |k: &str| order.iter().position(|o| *o == k);
    let at = match rank(key) {
        Some(r) => match m.iter().rposition(|(k, _)| rank(k).is_some_and(|x| x < r)) {
            Some(i) => i + 1,
            None => m.iter().position(|(k, _)| rank(k).is_some_and(|x| x > r)).unwrap_or(m.len()),
        },
        None => m.len(),
    };
    m.insert(at, (key.to_string(), val));
}

fn map_del(m: &mut Vec<(String, V)>, key: &str) { m.retain(|(k, _)| k != key); }

fn view_name(v: &V) -> Option<&str> { v.get("name").and_then(V::as_str) }

/// A base without views (the 0-byte file "New base" writes, no `views`, `views: []`) shows one default view
/// (schema::parse_base). Put that view into the tree, so an edit of the view on screen has a target and is written
/// together with it (#750). A tree that has views, or a `views` that is not a list, stays as it is.
pub fn with_default_view(doc: &mut V) {
    if matches!(doc, V::Null) {
        *doc = V::Map(vec![]);
    }
    let Some(m) = map_mut(doc) else { return };
    let none = match m.iter().rev().find(|(k, _)| k == "views") {
        None | Some((_, V::Null)) => true,
        Some((_, V::Seq(s))) => s.is_empty(),
        Some(_) => false,
    };
    if none {
        let v = default_view();
        let view = V::Map(vec![("type".into(), V::s(&v.kind)), ("name".into(), V::s(&v.name))]);
        map_set(m, "views", V::Seq(vec![view]), TOP_ORDER);
    }
}

fn views_mut(doc: &mut V) -> Result<&mut Vec<V>, WriteError> {
    with_default_view(doc);
    let Some(m) = map_mut(doc) else { return Err(WriteError::Dropped("no views".into())) };
    match m.iter_mut().rev().find(|(k, _)| k == "views") {
        Some((_, V::Seq(s))) => Ok(s),
        _ => Err(WriteError::Dropped("no views".into())),
    }
}

fn find_view(views: &[V], r: &ViewRef) -> Result<usize, WriteError> {
    let ok = |i: usize| match (&r.name, views.get(i)) {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some(n), Some(v)) => view_name(v) == Some(n.as_str()),
    };
    if ok(r.index) {
        return Ok(r.index);
    }
    if let Some(n) = &r.name {
        if let Some(i) = views.iter().position(|v| view_name(v) == Some(n.as_str())) {
            return Ok(i);
        }
    }
    Err(WriteError::Dropped(format!("view {:?} not found", r.name)))
}

fn view_mut<'a>(doc: &'a mut V, r: &ViewRef) -> Result<&'a mut Vec<(String, V)>, WriteError> {
    let views = views_mut(doc)?;
    let i = find_view(views, r)?;
    if matches!(views[i], V::Null) {
        views[i] = V::Map(vec![]);
    }
    map_mut(&mut views[i]).ok_or_else(|| WriteError::Refused("the view is not a mapping".into()))
}

fn dir(desc: bool) -> V { V::s(if desc { "DESC" } else { "ASC" }) }

/// the view's `order` list. A view without one shows the `file name` column (query::run_rows): the list starts with
/// it, so adding a column does not take the name column away (#750)
fn order_mut(view: &mut Vec<(String, V)>) -> Result<&mut Vec<V>, WriteError> {
    if !view.iter().any(|(k, v)| k == "order" && !matches!(v, V::Null)) {
        map_set(view, "order", V::Seq(vec![V::s("file.name")]), VIEW_ORDER);
    }
    match view.iter_mut().rev().find(|(k, _)| k == "order") {
        Some((_, V::Seq(s))) => Ok(s),
        _ => refused("order is not a list"),
    }
}

/// a sub-mapping of `m` (created at stock's position when missing)
fn sub_map<'a>(m: &'a mut Vec<(String, V)>, key: &str, order: &[&str]) -> Result<&'a mut Vec<(String, V)>, WriteError> {
    if !matches!(m.iter().rev().find(|(k, _)| k == key), Some((_, V::Map(_)))) {
        if m.iter().any(|(k, v)| k == key && !matches!(v, V::Null)) {
            return refused(format!("{key} is not a mapping"));
        }
        map_set(m, key, V::Map(vec![]), order);
    }
    match m.iter_mut().rev().find(|(k, _)| k == key) {
        Some((_, V::Map(x))) => Ok(x),
        _ => refused(format!("{key} is not a mapping")),
    }
}

fn drop_if_empty(m: &mut Vec<(String, V)>, key: &str) {
    if matches!(m.iter().rev().find(|(k, _)| k == key), Some((_, V::Map(x))) if x.is_empty()) {
        map_del(m, key);
    }
}

fn rename_id(v: &mut V, from: &str, to: &str) {
    if let V::Str(s) = v {
        if s == from {
            *s = to.to_string();
        }
    }
}

/// a `groupOrder` entry as written for group key `k` (None = YAML null)
fn group_v(k: &Option<String>) -> V {
    match k { None => V::Null, Some(s) => V::s(s) }
}

/// does the `groupOrder` entry `x` name group key `k`? (keys are the group
/// labels the board shows: `- 3` names the `3` column, `- null` the None column)
fn group_is(x: &V, k: &Option<String>) -> bool {
    match (x, k) {
        (V::Null, None) => true,
        (V::Str(s), Some(k)) => s == k,
        (V::Num(n), Some(k)) => fmt_num(*n) == *k,
        (V::Bool(b), Some(k)) => (if *b { "true" } else { "false" }) == k,
        _ => false,
    }
}

/// the view's current `groupOrder` list, or `shown` when it has none
fn group_order(v: &[(String, V)], shown: &[Option<String>]) -> Result<Vec<V>, WriteError> {
    match v.iter().rev().find(|(k, _)| k == "groupOrder") {
        Some((_, V::Seq(s))) => Ok(s.clone()),
        None | Some((_, V::Null)) => Ok(shown.iter().map(group_v).collect()),
        _ => refused("groupOrder is not a list"),
    }
}

/// apply one op to the meaning of the document
pub fn apply_tree(doc: &V, op: &EditOp) -> Result<V, WriteError> {
    let mut d = match doc {
        V::Null => V::Map(vec![]),
        V::Map(_) => doc.clone(),
        _ => return refused("the base is not a mapping"),
    };
    match op {
        EditOp::Sort { view, sort } => {
            let v = view_mut(&mut d, view)?;
            let list = sort.iter().map(|(p, desc)| V::Map(vec![("property".into(), V::s(p)), ("direction".into(), dir(*desc))])).collect();
            map_set(v, "sort", V::Seq(list), VIEW_ORDER);
        }
        EditOp::GroupBy { view, group } => {
            let v = view_mut(&mut d, view)?;
            match group {
                Some((p, desc)) => map_set(v, "groupBy", V::Map(vec![("property".into(), V::s(p)), ("direction".into(), dir(*desc))]), VIEW_ORDER),
                None => map_del(v, "groupBy"),
            }
        }
        EditOp::HideColumn { view, id } => {
            let v = view_mut(&mut d, view)?;
            let o = order_mut(v)?;
            match o.iter().position(|x| x.as_str() == Some(id)) {
                Some(i) => {
                    o.remove(i);
                }
                None => return Err(WriteError::Dropped(format!("column {id} not in order"))),
            }
        }
        EditOp::AddColumn { view, id } => {
            let v = view_mut(&mut d, view)?;
            let o = order_mut(v)?;
            if !o.iter().any(|x| x.as_str() == Some(id)) {
                o.push(V::s(id));
            }
        }
        EditOp::MoveColumn { view, id, to } => {
            let v = view_mut(&mut d, view)?;
            let o = order_mut(v)?;
            let Some(i) = o.iter().position(|x| x.as_str() == Some(id)) else { return Err(WriteError::Dropped(format!("column {id} not in order"))) };
            let x = o.remove(i);
            o.insert((*to).min(o.len()), x);
        }
        EditOp::Limit { view, limit } => {
            let v = view_mut(&mut d, view)?;
            match limit {
                Some(n) => map_set(v, "limit", V::Num(*n as f64), VIEW_ORDER),
                None => map_del(v, "limit"),
            }
        }
        EditOp::Summary { view, col, summary } => {
            let v = view_mut(&mut d, view)?;
            match summary {
                Some(s) => {
                    let m = sub_map(v, "summaries", VIEW_ORDER)?;
                    map_set(m, col, V::s(s), &[]);
                }
                None => {
                    if let Ok(m) = sub_map(v, "summaries", VIEW_ORDER) {
                        map_del(m, col);
                    }
                    drop_if_empty(v, "summaries");
                }
            }
        }
        EditOp::ViewKey { view, key, value } => {
            let v = view_mut(&mut d, view)?;
            match value {
                Some(x) => map_set(v, key, x.clone(), VIEW_ORDER),
                None => map_del(v, key),
            }
        }
        EditOp::MoveGroup { view, key, before, shown } => {
            let v = view_mut(&mut d, view)?;
            let mut list = group_order(v, shown)?;
            let x = match list.iter().position(|x| group_is(x, key)) { Some(i) => list.remove(i), None => group_v(key) };
            let at = match before {
                Some(b) => list.iter().position(|y| group_is(y, b)).unwrap_or(list.len()),
                None => list.len(),
            };
            list.insert(at, x);
            map_set(v, "groupOrder", V::Seq(list), VIEW_ORDER);
        }
        EditOp::AddGroup { view, key, shown } => {
            let v = view_mut(&mut d, view)?;
            let mut list = group_order(v, shown)?;
            if !list.iter().any(|x| group_is(x, key)) {
                list.push(group_v(key));
            }
            map_set(v, "groupOrder", V::Seq(list), VIEW_ORDER);
        }
        EditOp::RenameView { view, name } => {
            let v = view_mut(&mut d, view)?;
            map_set(v, "name", V::s(name), VIEW_ORDER);
        }
        EditOp::AddView { kind, name } => {
            let m = map_mut(&mut d).expect("map");
            if !m.iter().any(|(k, v)| k == "views" && matches!(v, V::Seq(_))) {
                if m.iter().any(|(k, v)| k == "views" && !matches!(v, V::Null)) {
                    return refused("views is not a list");
                }
                map_set(m, "views", V::Seq(vec![]), TOP_ORDER);
            }
            views_mut(&mut d)?.push(V::Map(vec![("type".into(), V::s(kind)), ("name".into(), V::s(name))]));
        }
        EditOp::RemoveView { view } => {
            let views = views_mut(&mut d)?;
            let i = find_view(views, view)?;
            views.remove(i);
        }
        EditOp::DuplicateView { view, name } => {
            let views = views_mut(&mut d)?;
            let i = find_view(views, view)?;
            let mut c = views[i].clone();
            if let Some(m) = map_mut(&mut c) {
                map_set(m, "name", V::s(name), VIEW_ORDER);
            }
            views.insert(i + 1, c);
        }
        EditOp::Formula { name, expr } => {
            let m = map_mut(&mut d).expect("map");
            match expr {
                Some(e) => {
                    let f = sub_map(m, "formulas", TOP_ORDER)?;
                    map_set(f, name, V::s(e), &[]);
                }
                None => {
                    if let Ok(f) = sub_map(m, "formulas", TOP_ORDER) {
                        map_del(f, name);
                    }
                    drop_if_empty(m, "formulas");
                }
            }
        }
        EditOp::RenameFormula { from, to } => {
            if from == to {
                return Ok(d);
            }
            let m = map_mut(&mut d).expect("map");
            let f = sub_map(m, "formulas", TOP_ORDER)?;
            if f.iter().any(|(k, _)| k == to) {
                return refused(format!("formula {to} exists"));
            }
            let Some(e) = f.iter_mut().rev().find(|(k, _)| k == from) else { return Err(WriteError::Dropped(format!("formula {from} not found"))) };
            e.0 = to.clone();
            let (fa, fb) = (format!("formula.{from}"), format!("formula.{to}"));
            if let Some((_, V::Map(p))) = m.iter_mut().find(|(k, _)| k == "properties") {
                for (k, _) in p.iter_mut() {
                    if *k == fa {
                        *k = fb.clone();
                    }
                }
            }
            if let Some((_, V::Seq(vs))) = m.iter_mut().find(|(k, _)| k == "views") {
                for v in vs.iter_mut() {
                    let Some(vm) = map_mut(v) else { continue };
                    for (k, x) in vm.iter_mut() {
                        match (k.as_str(), x) {
                            ("order", V::Seq(o)) => o.iter_mut().for_each(|i| rename_id(i, &fa, &fb)),
                            ("sort", V::Seq(o)) => {
                                for s in o.iter_mut() {
                                    if let Some(sm) = map_mut(s) {
                                        sm.iter_mut().filter(|(k, _)| k == "property").for_each(|(_, p)| rename_id(p, &fa, &fb));
                                    }
                                }
                            }
                            ("groupBy", V::Map(g)) => g.iter_mut().filter(|(k, _)| k == "property").for_each(|(_, p)| rename_id(p, &fa, &fb)),
                            ("summaries" | "columnSize", V::Map(s)) => s.iter_mut().filter(|(k, _)| *k == fa).for_each(|(k, _)| *k = fb.clone()),
                            _ => {}
                        }
                    }
                }
            }
        }
        EditOp::Property { id, key, value } => {
            let m = map_mut(&mut d).expect("map");
            match value {
                Some(x) => {
                    let p = sub_map(m, "properties", TOP_ORDER)?;
                    let e = sub_map(p, id, &[])?;
                    map_set(e, key, x.clone(), &["displayName"]);
                }
                None => {
                    if let Ok(p) = sub_map(m, "properties", TOP_ORDER) {
                        if let Ok(e) = sub_map(p, id, &[]) {
                            map_del(e, key);
                        }
                        drop_if_empty(p, id);
                    }
                    drop_if_empty(m, "properties");
                }
            }
        }
        EditOp::Filters { scope, value } => {
            let (m, order) = match scope {
                Scope::Global => (map_mut(&mut d).expect("map"), TOP_ORDER),
                Scope::View(r) => (view_mut(&mut d, r)?, VIEW_ORDER),
            };
            match value {
                Some(x) => map_set(m, "filters", x.clone(), order),
                None => map_del(m, "filters"),
            }
        }
    }
    Ok(d)
}

/* ---------- rendering of new nodes (block style, stock's forms) ---------- */

fn plain_ok(s: &str) -> bool {
    let Some(c0) = s.chars().next() else { return false };
    let c1 = s.chars().nth(1);
    if s.starts_with(' ') || s.ends_with(' ') || s.ends_with(':') {
        return false;
    }
    if s.chars().any(|c| c.is_control() || c == '\u{feff}') {
        return false;
    }
    if "#&*!|>'\"%@`,[]{}".contains(c0) {
        return false;
    }
    if "-?:".contains(c0) && matches!(c1, None | Some(' ')) {
        return false;
    }
    if s.contains(": ") || s.contains(" #") {
        return false;
    }
    if s == "---" || s == "..." || s.starts_with("--- ") || s.starts_with("... ") {
        return false;
    }
    matches!(yaml::resolve_plain(s), Yaml::Str(ref t) if t == s)
}

/// a string as YAML text (BASES-FMT-45): plain when it reads back as the same
/// string; else single-quoted when it holds `"` (and no control character),
/// else double-quoted
pub fn yaml_str(s: &str) -> String {
    if plain_ok(s) {
        return s.to_string();
    }
    if s.contains('"') && !s.chars().any(|c| c.is_control()) {
        return format!("'{}'", s.replace('\'', "''"));
    }
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            '\r' => o.push_str("\\r"),
            c if c.is_control() => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn scalar_text(v: &V) -> Option<String> {
    Some(match v {
        V::Null => "null".into(),
        V::Bool(b) => b.to_string(),
        V::Num(x) => fmt_num(*x),
        V::Str(s) => yaml_str(s),
        V::Seq(s) if s.is_empty() => "[]".into(),
        V::Map(m) if m.is_empty() => "{}".into(),
        _ => return None,
    })
}

/// `key: value` at `ind` spaces
fn render_entry(ind: usize, k: &str, v: &V) -> Vec<String> {
    let pad = " ".repeat(ind);
    if let Some(t) = scalar_text(v) {
        return vec![format!("{pad}{}: {t}", yaml_str(k))];
    }
    let mut o = vec![format!("{pad}{}:", yaml_str(k))];
    match v {
        V::Seq(s) => s.iter().for_each(|x| o.extend(render_item(ind + 2, x))),
        V::Map(m) => m.iter().for_each(|(k, x)| o.extend(render_entry(ind + 2, k, x))),
        _ => {}
    }
    o
}

/// `- value` with the dash at `ind` spaces
fn render_item(ind: usize, v: &V) -> Vec<String> {
    let pad = " ".repeat(ind);
    if let Some(t) = scalar_text(v) {
        return vec![format!("{pad}- {t}")];
    }
    let mut o: Vec<String> = match v {
        V::Seq(s) => s.iter().flat_map(|x| render_item(ind + 2, x)).collect(),
        V::Map(m) => m.iter().flat_map(|(k, x)| render_entry(ind + 2, k, x)).collect(),
        _ => vec![],
    };
    if let Some(f) = o.first_mut() {
        *f = format!("{pad}- {}", &f[ind + 2..]);
    }
    o
}

/* ---------- step 2: the diff of the old node tree against the target ---------- */

fn is_comment(l: &str) -> bool { l.trim_start().starts_with('#') }
fn blank_or_comment(l: &str) -> bool { let t = l.trim(); t.is_empty() || t.starts_with('#') }

/// does a line carry an anchor, alias or tag at a node position?
fn has_props(l: &str) -> bool {
    let cs: Vec<char> = l.chars().collect();
    let (mut q, mut i) = (None::<char>, 0usize);
    let mut at_node = true;
    while i < cs.len() {
        let c = cs[i];
        match q {
            Some('\'') => {
                if c == '\'' {
                    q = None;
                }
            }
            Some(_) => {
                if c == '\\' {
                    i += 1;
                } else if c == '"' {
                    q = None;
                }
            }
            None => {
                if c == '#' && (i == 0 || cs[i - 1] == ' ') {
                    return false;
                }
                if at_node && matches!(c, '&' | '*' | '!') {
                    return true;
                }
                if at_node && matches!(c, '\'' | '"') {
                    q = Some(c);
                    at_node = false;
                } else if c == ' ' || c == '[' || c == '{' || c == ',' {
                    // stays / becomes a node position after an indicator
                    if c != ' ' {
                        at_node = true;
                    }
                } else if (c == '-' || c == ':' || c == '?') && cs.get(i + 1).is_none_or(|n| *n == ' ') {
                    at_node = true;
                } else {
                    at_node = false;
                }
            }
        }
        i += 1;
    }
    false
}

fn tab_indent(l: &str) -> bool { l.chars().take_while(|c| *c == ' ' || *c == '\t').any(|c| c == '\t') }

struct Ed {
    from: usize,
    to: usize,
    lines: Vec<String>,
}

struct Differ<'a> {
    lines: &'a [String],
    eds: Vec<Ed>,
}

/// char-based prefix of a line
fn take(l: &str, n: usize) -> String { l.chars().take(n).collect() }
fn skip(l: &str, n: usize) -> String { l.chars().skip(n).collect() }

impl<'a> Differ<'a> {
    fn trim(&self, from: usize, mut to: usize) -> usize {
        to = to.min(self.lines.len());
        while to > from + 1 && blank_or_comment(&self.lines[to - 1]) {
            to -= 1;
        }
        to
    }

    /// guard a span that is about to be removed / re-rendered
    fn check(&self, from: usize, to: usize, rerender: bool) -> Result<(), WriteError> {
        for l in &self.lines[from..to.min(self.lines.len())] {
            if has_props(l) {
                return refused("this base uses YAML we do not rewrite (anchors/aliases/tags); edit the file as text");
            }
            if tab_indent(l) {
                return refused("this base is indented with tabs; edit the file as text");
            }
            if rerender && is_comment(l) {
                return refused("a comment sits inside the edited node; edit the file as text");
            }
        }
        Ok(())
    }

    fn push(&mut self, from: usize, to: usize, lines: Vec<String>) { self.eds.push(Ed { from, to, lines }); }

    /// try to bring `n` (living in lines [region.0, region.1)) to `t` in place;
    /// false = the caller re-renders the whole entry / item
    fn node(&mut self, n: &Node, region: (usize, usize), t: &V) -> Result<bool, WriteError> {
        if value(n).same(t) {
            return Ok(true);
        }
        match (&n.v, n.style, t) {
            (Yaml::Map(m), Style::Block, V::Map(tm)) if !m.is_empty() && !tm.is_empty() => self.map(n, m, region, tm).map(|_| true),
            (Yaml::Seq(s), Style::Block, V::Seq(ts)) if !s.is_empty() && !ts.is_empty() => self.seq(n, s, region, ts).map(|_| true),
            _ => Ok(false),
        }
    }

    fn map(&mut self, n: &Node, m: &[(Node, Node)], region: (usize, usize), t: &[(String, V)]) -> Result<(), WriteError> {
        let keys: Vec<String> = m.iter().map(|(k, _)| k.key_text()).collect();
        for (i, k) in keys.iter().enumerate() {
            if keys[..i].contains(k) {
                return refused(format!("duplicate key {k}; edit the file as text"));
            }
        }
        let ind = n.col as usize - 1;
        // entry spans (0-based lines), positions must be sane (aliases copy theirs)
        let mut spans = Vec::with_capacity(m.len());
        for (i, (k, _)) in m.iter().enumerate() {
            let from = k.line as usize - 1;
            let next = m.get(i + 1).map(|(k2, _)| k2.line as usize - 1).unwrap_or(region.1);
            if from < region.0 || from >= next || next > region.1 || k.col as usize - 1 != ind {
                return refused("unexpected node positions (anchors/aliases?); edit the file as text");
            }
            spans.push((from, self.trim(from, next)));
        }
        // the first entry of a sequence item shares the `- ` line
        let prefix = take(&self.lines[spans[0].0], ind);
        let dashed = !prefix.trim().is_empty();
        // retained keys must keep their relative order (we never move keys)
        let kept: Vec<&String> = keys.iter().filter(|k| t.iter().any(|(a, _)| a == *k)).collect();
        let kept_t: Vec<&String> = t.iter().map(|(a, _)| a).filter(|a| keys.contains(a)).collect();
        if kept != kept_t {
            return refused("the edit would move keys");
        }
        let set_prefix = |mut ls: Vec<String>| -> Vec<String> {
            if dashed {
                if let Some(f) = ls.first_mut() {
                    *f = format!("{prefix}{}", skip(f, ind));
                }
            }
            ls
        };
        let mut first_touched = false;
        for (i, (_, vn)) in m.iter().enumerate() {
            let (from, to) = spans[i];
            let key = &keys[i];
            match t.iter().find(|(a, _)| a == key) {
                None => {
                    self.check(from, to, false)?;
                    if i == 0 && dashed {
                        // the next entry takes over the dash
                        let Some(&(nf, _)) = spans.get(1) else { return refused("cannot empty a list item") };
                        if !t.iter().any(|(a, _)| *a == keys[1]) || !value(&m[1].1).same(&t.iter().find(|(a, _)| *a == keys[1]).unwrap().1) {
                            return refused("edit touches the first two keys of a list item");
                        }
                        let mut ls: Vec<String> = self.lines[to..nf].to_vec();
                        ls.push(format!("{prefix}{}", skip(&self.lines[nf], ind)));
                        self.push(from, nf + 1, ls);
                        first_touched = true;
                    } else {
                        self.push(from, to, vec![]);
                    }
                }
                Some((_, tv)) => {
                    if value(vn).same(tv) {
                        continue;
                    }
                    if i == 1 && first_touched {
                        return refused("edit touches the first two keys of a list item");
                    }
                    if i == 0 {
                        first_touched = true;
                    }
                    if !self.node(vn, (from, to), tv)? {
                        self.check(from, to, true)?;
                        // keep the key's own bytes (its quoting) when they read as the key
                        let mut ls = render_entry(ind, key, tv);
                        if let Some(rk) = raw_key(&skip(&self.lines[from], ind), key) {
                            let rendered = yaml_str(key).chars().count();
                            ls[0] = format!("{}{rk}{}", " ".repeat(ind), skip(&ls[0], ind + rendered));
                        }
                        self.push(from, to, if i == 0 { set_prefix(ls) } else { ls });
                    }
                }
            }
        }
        // new keys go after the nearest preceding kept key, else before the first kept one
        let mut i = 0;
        while i < t.len() {
            if keys.contains(&t[i].0) {
                i += 1;
                continue;
            }
            let start = i;
            while i < t.len() && !keys.contains(&t[i].0) {
                i += 1;
            }
            let mut ls: Vec<String> = t[start..i].iter().flat_map(|(k, v)| render_entry(ind, k, v)).collect();
            if start > 0 {
                let prev = keys.iter().position(|k| *k == t[start - 1].0).unwrap();
                self.push(spans[prev].1, spans[prev].1, ls);
            } else {
                let Some(nx) = keys.iter().position(|k| t.get(i).is_some_and(|(a, _)| a == k)) else { return refused("nothing to anchor the new key to") };
                let (from, _) = spans[nx];
                if nx == 0 && dashed {
                    if first_touched {
                        return refused("edit touches the first key of a list item twice");
                    }
                    ls = set_prefix(ls);
                    ls.push(format!("{}{}", " ".repeat(ind), skip(&self.lines[from], ind)));
                    self.push(from, from + 1, ls);
                    first_touched = true;
                } else {
                    self.push(from, from, ls);
                }
            }
        }
        Ok(())
    }

    fn seq(&mut self, n: &Node, s: &[Node], region: (usize, usize), t: &[V]) -> Result<(), WriteError> {
        let ind = n.col as usize - 1;
        let start = n.line as usize - 1;
        // the dash line of every item
        let mut dash = Vec::with_capacity(s.len());
        for (i, it) in s.iter().enumerate() {
            let mut l = (it.line as usize).saturating_sub(1);
            loop {
                let line = self.lines.get(l).map(String::as_str).unwrap_or("");
                let c: Vec<char> = line.chars().collect();
                if c.len() > ind && c[ind] == '-' && c[..ind].iter().all(|x| *x == ' ') && c.get(ind + 1).is_none_or(|x| *x == ' ') {
                    break;
                }
                if l == 0 || l <= start {
                    return refused("unexpected node positions (anchors/aliases?); edit the file as text");
                }
                l -= 1;
            }
            if l < start || l >= region.1 || dash.last().is_some_and(|p| *p >= l) || (i == 0 && l != start) {
                return refused("unexpected node positions (anchors/aliases?); edit the file as text");
            }
            dash.push(l);
        }
        let spans: Vec<(usize, usize)> = (0..s.len()).map(|i| (dash[i], self.trim(dash[i], dash.get(i + 1).copied().unwrap_or(region.1)))).collect();
        let old: Vec<V> = s.iter().map(value).collect();
        // LCS alignment of unchanged items
        let (a, b) = (old.len(), t.len());
        let mut dp = vec![vec![0u32; b + 1]; a + 1];
        for i in (0..a).rev() {
            for j in (0..b).rev() {
                dp[i][j] = if old[i].same(&t[j]) { dp[i + 1][j + 1] + 1 } else { dp[i + 1][j].max(dp[i][j + 1]) };
            }
        }
        let mut pairs = Vec::new();
        let (mut i, mut j) = (0, 0);
        while i < a && j < b {
            if old[i].same(&t[j]) {
                pairs.push((i, j));
                i += 1;
                j += 1;
            } else if dp[i + 1][j] >= dp[i][j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
        pairs.push((a, b));
        let (mut oi, mut tj) = (0usize, 0usize);
        for (pi, pj) in pairs {
            // gap old[oi..pi] vs target[tj..pj]: pair positionally, then delete / insert
            let (go, gt) = (pi - oi, pj - tj);
            let common = go.min(gt);
            for k in 0..common {
                let (from, to) = spans[oi + k];
                if !self.node(&s[oi + k], (from, to), &t[tj + k])? {
                    self.check(from, to, true)?;
                    self.push(from, to, render_item(ind, &t[tj + k]));
                }
            }
            for k in common..go {
                let (from, to) = spans[oi + k];
                self.check(from, to, false)?;
                self.push(from, to, vec![]);
            }
            if gt > common {
                let ls: Vec<String> = t[tj + common..pj].iter().flat_map(|x| render_item(ind, x)).collect();
                let at = if oi + common > 0 { spans[oi + common - 1].1 } else { spans[0].0 };
                self.push(at, at, ls);
            }
            oi = pi + 1;
            tj = pj + 1;
        }
        Ok(())
    }
}

/// apply `target` to the lines of `src` (LF, no BOM): the minimal splice
fn splice(norm: &str, target: &V) -> Result<String, WriteError> {
    let trailing_nl = norm.ends_with('\n');
    let mut lines: Vec<String> = norm.split('\n').map(str::to_string).collect();
    if trailing_nl {
        lines.pop();
    }
    let root = yaml::parse(norm).map_err(|e| WriteError::Parse(BaseError { banner: format!("{} {e}", super::schema::PARSE_PREFIX), line: e.line, col: e.col }))?;
    let V::Map(tm) = target else { return refused("the base is not a mapping") };
    let whole = |lines: &[String]| -> Vec<String> {
        // nothing (or only comments) yet: keep the comments, append the document
        let mut o: Vec<String> = lines.iter().filter(|l| blank_or_comment(l)).cloned().collect();
        while o.last().is_some_and(|l| l.trim().is_empty()) {
            o.pop();
        }
        o.extend(tm.iter().flat_map(|(k, v)| render_entry(0, k, v)));
        o
    };
    let out_lines: (Vec<String>, bool) = match &root {
        None => (whole(&lines), true),
        Some(n) if matches!(n.v, Yaml::Null) && lines.iter().all(|l| blank_or_comment(l) || l.trim() == "---" || l.trim() == "...") => (whole(&lines), true),
        Some(n) => {
            let n_lines = lines.len();
            let mut d = Differ { lines: &lines, eds: Vec::new() };
            let handled = match (&n.v, n.style) {
                (Yaml::Map(m), Style::Block) if !m.is_empty() && !tm.is_empty() => {
                    d.map(n, m, (0, n_lines), tm)?;
                    true
                }
                _ => value(n).same(target),
            };
            if !handled {
                return refused("the base is not a block mapping; edit the file as text");
            }
            let mut eds = std::mem::take(&mut d.eds);
            eds.sort_by(|x, y| y.from.cmp(&x.from).then(y.to.cmp(&x.to)));
            for w in eds.windows(2) {
                if w[1].to > w[0].from && w[1].from != w[1].to {
                    return refused("overlapping edits");
                }
            }
            for e in eds {
                lines.splice(e.from..e.to, e.lines);
            }
            (lines, false)
        }
    };
    let mut out = out_lines.0.join("\n");
    if trailing_nl || out_lines.1 {
        out.push('\n');
    }
    Ok(out)
}

/// apply `ops` in order to the text of a `.base`: the new text, or why not.
/// The result keeps every byte outside the touched nodes (D-3).
pub fn apply(src: &str, ops: &[EditOp]) -> Result<String, WriteError> {
    let bom = src.starts_with('\u{feff}');
    let body = src.strip_prefix('\u{feff}').unwrap_or(src);
    let crlf = body.contains("\r\n");
    let mut norm = body.replace("\r\n", "\n");
    let schema_ok = parse_base(src).is_ok();
    for op in ops {
        let before = semantic(&norm).map_err(|e| WriteError::Parse(BaseError { banner: format!("{} {e}", super::schema::PARSE_PREFIX), line: 1, col: 1 }))?;
        let target = apply_tree(&before, op)?;
        // the default view of a base without views is not a change by itself (#750)
        let mut shown = before.clone();
        with_default_view(&mut shown);
        if target.same(&before) || target.same(&shown) {
            continue;
        }
        let out = splice(&norm, &target)?;
        // the write is exactly the op: re-parse and compare
        match semantic(&out) {
            Ok(got) if got.same(&target) => {}
            _ => return refused("the edit could not be written without touching other keys"),
        }
        norm = out;
    }
    if schema_ok {
        if let Err(e) = parse_base(&norm) {
            return refused(format!("the edit would make the base invalid: {}", e.banner));
        }
    }
    let mut out = String::new();
    if bom {
        out.push('\u{feff}');
    }
    out.push_str(&if crlf { norm.replace('\n', "\r\n") } else { norm });
    Ok(out)
}

/// the (open, close) line indexes of the `nth` ```` ```base ```` fence of
/// `lines` (an unclosed fence ends the scan)
fn fence_span(lines: &[&str], nth: usize) -> Option<(usize, usize)> {
    let mut k = 0usize;
    let mut i = 0usize;
    while i < lines.len() {
        let l = lines[i].trim_start();
        let fence = if l.starts_with("```") { "```" } else if l.starts_with("~~~") { "~~~" } else { "" };
        if fence.is_empty() {
            i += 1;
            continue;
        }
        let info = l.trim_start_matches(fence.chars().next().unwrap()).trim();
        let close = (i + 1..lines.len()).find(|&j| lines[j].trim_start().starts_with(fence) && lines[j].trim().trim_start_matches(fence.chars().next().unwrap()).is_empty());
        let j = close?;
        if info == "base" {
            if k == nth {
                return Some((i, j));
            }
            k += 1;
        }
        i = j + 1;
    }
    None
}

/// the source of the `nth` ```` ```base ```` fence of a note (BASES-FMT-43 /
/// UI-32): its inner lines, each ended by `\n`; None when there is no such fence
pub fn fence_src(md: &str, nth: usize) -> Option<String> {
    let norm = md.replace("\r\n", "\n");
    let lines: Vec<&str> = norm.split('\n').collect();
    let (i, j) = fence_span(&lines, nth)?;
    Some(lines[i + 1..j].iter().map(|l| format!("{l}\n")).collect())
}

/// apply `ops` to the `nth` ```` ```base ```` fence of a note (BASES-FMT-43):
/// only the fence's inner lines change
pub fn apply_fence(md: &str, nth: usize, ops: &[EditOp]) -> Result<String, WriteError> {
    let crlf = md.contains("\r\n");
    let eol = if crlf { "\r\n" } else { "\n" };
    let norm = md.replace("\r\n", "\n");
    let lines: Vec<&str> = norm.split('\n').collect();
    let Some((i, j)) = fence_span(&lines, nth) else { return Err(WriteError::Dropped(format!("base block {nth} not found"))) };
    let inner: String = lines[i + 1..j].iter().map(|l| format!("{l}\n")).collect();
    let out = apply(&inner, ops)?;
    let mut o: Vec<String> = lines[..=i].iter().map(|s| s.to_string()).collect();
    o.extend(out.strip_suffix('\n').unwrap_or(&out).split('\n').filter(|_| !out.is_empty()).map(str::to_string));
    o.extend(lines[j..].iter().map(|s| s.to_string()));
    Ok(o.join(eol))
}

/// the raw text of the key at the start of `raw` (`key: …`), when it reads
/// back as `key`
fn raw_key(raw: &str, key: &str) -> Option<String> {
    let cs: Vec<char> = raw.chars().collect();
    let end = match cs.first()? {
        q @ ('\'' | '"') => {
            let mut i = 1;
            while i < cs.len() {
                if cs[i] == '\\' && *q == '"' {
                    i += 2;
                    continue;
                }
                if cs[i] == *q {
                    if *q == '\'' && cs.get(i + 1) == Some(&'\'') {
                        i += 2;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            i + 1
        }
        _ => (0..cs.len()).find(|&i| cs[i] == ':' && cs.get(i + 1).is_none_or(|c| *c == ' '))?,
    };
    if cs.get(end) != Some(&':') {
        return None;
    }
    let rk: String = cs[..end].iter().collect();
    match yaml::parse(&format!("{rk}: 0\n")) {
        Ok(Some(n)) => match &n.v {
            Yaml::Map(m) if m.len() == 1 && m[0].0.key_text() == key => Some(rk),
            _ => None,
        },
        _ => None,
    }
}

/// the canonical block rendering of a document (tests: stock's key order)
pub fn render_doc(v: &V) -> String {
    match v {
        V::Map(m) => m.iter().flat_map(|(k, x)| render_entry(0, k, x)).map(|l| l + "\n").collect(),
        x => scalar_text(x).unwrap_or_default() + "\n",
    }
}
