// SPDX-License-Identifier: GPL-3.0-or-later
/* bases/schema.rs — YAML tree -> BaseDef (SPEC §4.2; BASES-FMT-1..16, 62, 63, 67, 68).
   Validation conditions follow the reference app (BASES-FMT-62); wording is ours
   where C-1 allows. JS-style "object" checks: a YAML sequence counts as an object
   where the reference app's typeof test would accept it (formulas as a list). */

use super::yaml::{self, Node, Yaml};

pub const PARSE_PREFIX: &str = "Unable to parse your base file:";

#[derive(Clone, Debug, PartialEq)]
pub struct BaseError {
    /// Full banner text shown instead of the table.
    pub banner: String,
    /// 1-based position inside the source (always inside the input).
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Filter {
    Expr { src: String, line: u32, col: u32 },
    And(Vec<Filter>),
    Or(Vec<Filter>),
    Not(Vec<Filter>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct SortSpec { pub property: String, pub desc: bool }

#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub name: String,
    pub kind: String,
    /// Normalised property ids (`num` -> `note.num`).
    pub order: Vec<String>,
    pub sort: Vec<SortSpec>,
    pub group_by: Option<SortSpec>,
    pub limit: Option<usize>,
    pub filters: Option<Filter>,
    /// property id (normalised) -> summary name
    pub summaries: Vec<(String, String)>,
    pub column_size: Vec<(String, f64)>,
    /// [1.15.0] groupOrder: listed group keys (None = the null group)
    pub group_order: Option<Vec<Option<String>>>,
    /// cards / list settings (BASES-UI-25/28/30, FMT-48); only what the file says
    pub layout: Layout,
}

/// cards / list view keys as written (None = not set: the UI shows the default)
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Layout {
    /// cards `image:` property id (normalised)
    pub image: Option<String>,
    pub image_fit: Option<String>,
    pub image_aspect_ratio: Option<f64>,
    pub card_size: Option<f64>,
    pub markers: Option<String>,
    pub indent_properties: Option<bool>,
    pub separator: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct BaseDef {
    pub filters: Option<Filter>,
    pub formulas: Vec<(String, String)>,
    /// raw properties key -> displayName (when a string)
    pub display_names: Vec<(String, Option<String>)>,
    /// custom summary name -> formula source
    pub summaries: Vec<(String, String)>,
    pub views: Vec<View>,
    /// non-fatal notices (ignored keys whose bytes are kept)
    pub notices: Vec<String>,
}

pub const KNOWN_VIEW_TYPES: &[&str] = &["table", "cards", "list", "kanban"];

/// Normalise a property id: bare ids live in the `note.` namespace.
pub fn norm_id(id: &str) -> String {
    let id = id.trim();
    if id.starts_with("note.") || id.starts_with("file.") || id.starts_with("formula.") { id.to_string() } else { format!("note.{id}") }
}

fn perr(msg: impl std::fmt::Display, n: Option<&Node>) -> BaseError {
    let (line, col) = n.map(|n| (n.line, n.col)).unwrap_or((1, 1));
    BaseError { banner: format!("{PARSE_PREFIX} {msg}"), line, col }
}

fn scalar_text(n: &Node) -> Option<String> {
    match &n.v {
        Yaml::Str(s) => Some(s.clone()),
        Yaml::Num(x) => Some(super::jsnum::fmt_num(*x)),
        Yaml::Bool(b) => Some(b.to_string()),
        Yaml::Null => None,
        _ => None,
    }
}

/// Entries of a mapping, or index-keyed entries of a sequence (JS object view).
fn object_entries(n: &Node) -> Vec<(String, &Node)> {
    match &n.v {
        Yaml::Map(m) => m.iter().map(|(k, v)| (k.key_text(), v)).collect(),
        Yaml::Seq(s) => s.iter().enumerate().map(|(i, v)| (i.to_string(), v)).collect(),
        _ => Vec::new(),
    }
}

pub fn default_view() -> View {
    View { name: "Table".into(), kind: "table".into(), order: Vec::new(), sort: Vec::new(), group_by: None, limit: None,
        filters: None, summaries: Vec::new(), column_size: Vec::new(), group_order: None, layout: Layout::default() }
}

pub fn parse_base(src: &str) -> Result<BaseDef, BaseError> {
    if src.trim_start_matches('\u{feff}').trim().is_empty() {
        return Ok(BaseDef { views: vec![default_view()], ..Default::default() });
    }
    let root = match yaml::parse(src) {
        Ok(Some(n)) => n,
        Ok(None) => return Err(BaseError { banner: format!("{PARSE_PREFIX} base file is empty (null document)"), line: 1, col: 1 }),
        Err(e) => return Err(BaseError { banner: format!("{PARSE_PREFIX} {e}"), line: e.line, col: e.col }),
    };
    from_yaml(&root)
}

pub fn from_yaml(root: &Node) -> Result<BaseDef, BaseError> {
    let mut d = BaseDef::default();
    match &root.v {
        Yaml::Map(_) => {}
        Yaml::Null => return Err(perr("base file is empty (null document)", Some(root))),
        // D-8: a top-level sequence is not converted to index keys
        _ => return Err(perr("Query is an invalid format. It should be a YAML object.", Some(root))),
    }
    // formulas
    if let Some(f) = root.get("formulas") {
        match &f.v {
            Yaml::Null => {}
            Yaml::Map(_) | Yaml::Seq(_) => {
                for (k, v) in object_entries(f) {
                    match &v.v {
                        Yaml::Str(s) => d.formulas.push((k, s.clone())),
                        _ => return Err(perr(format!("Formula values must be strings. Value for property {k} is not."), Some(v))),
                    }
                }
            }
            _ => return Err(perr("\"formulas\" must be a object", Some(f))),
        }
    }
    // filters
    if let Some(f) = root.get("filters") {
        d.filters = parse_filters(f, &mut d.notices)?;
    }
    // properties (displayName)
    if let Some(p) = root.get("properties") {
        for (k, v) in object_entries(p) {
            let dn = v.get("displayName").and_then(scalar_text);
            d.display_names.push((k, dn));
        }
    }
    // custom summaries
    if let Some(s) = root.get("summaries") {
        for (k, v) in object_entries(s) {
            if let Some(t) = scalar_text(v) { d.summaries.push((k, t)); }
        }
    }
    // views
    match root.get("views") {
        None => d.views.push(default_view()),
        Some(v) => match &v.v {
            Yaml::Null => d.views.push(default_view()),
            Yaml::Seq(items) => {
                for (i, it) in items.iter().enumerate() {
                    d.views.push(parse_view(it, i + 1, &mut d.notices)?);
                }
                if d.views.is_empty() { d.views.push(default_view()); }
            }
            _ => return Err(perr("Views must be an array", Some(v))),
        },
    }
    Ok(d)
}

fn parse_view(n: &Node, idx: usize, notices: &mut Vec<String>) -> Result<View, BaseError> {
    let name = match n.get("name").map(|x| &x.v) {
        Some(Yaml::Str(s)) => s.clone(),
        _ => return Err(perr(format!("Missing or invalid \"name\" in view {idx}"), Some(n))),
    };
    let kind = match n.get("type").map(|x| &x.v) {
        Some(Yaml::Str(s)) => s.clone(),
        _ => return Err(perr(format!("\"type\" is required in view \"{name}\""), Some(n))),
    };
    let mut v = View { name: name.clone(), kind, ..default_view() };
    if let Some(o) = n.get("order") {
        match &o.v {
            Yaml::Null => {}
            Yaml::Seq(items) => { v.order = items.iter().filter_map(scalar_text).map(|s| norm_id(&s)).collect(); }
            _ => return Err(perr(format!("\"order\" must be a array in view \"{name}\""), Some(o))),
        }
    }
    if let Some(g) = n.get("groupBy") {
        match &g.v {
            Yaml::Null => {}
            Yaml::Map(_) => {
                if let Some(p) = g.get("property").and_then(scalar_text) {
                    let desc = g.get("direction").and_then(scalar_text).map(|s| s.eq_ignore_ascii_case("DESC")).unwrap_or(false);
                    v.group_by = Some(SortSpec { property: norm_id(&p), desc });
                }
            }
            Yaml::Seq(_) => {}
            _ => return Err(perr(format!("\"groupBy\" must be a object in view \"{name}\""), Some(g))),
        }
    }
    if let Some(Yaml::Seq(items)) = n.get("sort").map(|x| &x.v) {
        for it in items {
            if let Some(p) = it.get("property").and_then(scalar_text) {
                let desc = it.get("direction").and_then(scalar_text).map(|s| s.eq_ignore_ascii_case("DESC")).unwrap_or(false);
                v.sort.push(SortSpec { property: norm_id(&p), desc });
            }
        }
    }
    if let Some(l) = n.get("limit") {
        // only an integer >= 1 limits the query (BASES-FMT-13 v2)
        match &l.v {
            Yaml::Num(x) if x.fract() == 0.0 && *x >= 1.0 && x.is_finite() => v.limit = Some((*x).min(1e15) as usize),
            Yaml::Null => {}
            _ => notices.push(format!("limit ignored in view \"{name}\"")),
        }
    }
    if let Some(f) = n.get("filters") { v.filters = parse_filters(f, notices)?; }
    if let Some(s) = n.get("summaries") {
        for (k, val) in object_entries(s) {
            if let Some(t) = scalar_text(val) { v.summaries.push((norm_id(&k), t)); }
        }
    }
    if let Some(c) = n.get("columnSize") {
        if let Yaml::Map(m) = &c.v {
            for (k, val) in m {
                if let Yaml::Num(x) = val.v { v.column_size.push((norm_id(&k.key_text()), x)); }
            }
        }
    }
    if let Some(Yaml::Seq(items)) = n.get("groupOrder").map(|x| &x.v) {
        v.group_order = Some(items.iter().map(|it| match &it.v { Yaml::Null => None, _ => Some(scalar_text(it).unwrap_or_default()) }).collect());
    }
    v.layout = parse_layout(n);
    Ok(v)
}

fn parse_filters(f: &Node, notices: &mut Vec<String>) -> Result<Option<Filter>, BaseError> {
    match &f.v {
        Yaml::Null => Ok(None),
        Yaml::Str(s) => Ok(Some(Filter::Expr { src: s.clone(), line: f.line, col: f.col })),
        Yaml::Num(_) | Yaml::Bool(_) => {
            // BASES-FMT-63: a non-string scalar is ignored (bytes kept, notice shown)
            notices.push("filters ignored: not a string, list or mapping".into());
            Ok(None)
        }
        Yaml::Seq(_) => Err(perr("\"filters\" may only have one of an \"and\", \"or\", or \"not\" keys.", Some(f))),
        Yaml::Map(m) => filter_obj(f, m, notices, 0).map(Some),
    }
}

fn filter_obj(f: &Node, m: &[(Node, Node)], notices: &mut Vec<String>, depth: usize) -> Result<Filter, BaseError> {
    if depth > yaml::DEPTH_MAX { return Err(perr("filters nested too deeply", Some(f))); }
    if m.len() != 1 {
        return Err(perr("\"filters\" may only have one of an \"and\", \"or\", or \"not\" keys.", Some(f)));
    }
    let (k, v) = &m[0];
    let op = k.key_text();
    if !matches!(op.as_str(), "and" | "or" | "not") {
        return Err(perr("\"filters\" may only have one of an \"and\", \"or\", or \"not\" keys.", Some(f)));
    }
    let Yaml::Seq(items) = &v.v else { return Err(perr(format!("\"{op}\" filter must be an array"), Some(v))) };
    let mut out = Vec::new();
    for it in items {
        match &it.v {
            Yaml::Str(s) => out.push(Filter::Expr { src: s.clone(), line: it.line, col: it.col }),
            Yaml::Num(_) | Yaml::Bool(_) => out.push(Filter::Expr { src: scalar_text(it).unwrap_or_default(), line: it.line, col: it.col }),
            Yaml::Map(mm) => out.push(filter_obj(it, mm, notices, depth + 1)?),
            Yaml::Null => notices.push("empty filter item ignored".into()),
            Yaml::Seq(_) => return Err(perr("\"filters\" may only have one of an \"and\", \"or\", or \"not\" keys.", Some(it))),
        }
    }
    Ok(match op.as_str() { "and" => Filter::And(out), "or" => Filter::Or(out), _ => Filter::Not(out) })
}

/// the cards / list keys of a view node; a wrong-typed value reads as unset
/// (the UI then shows the default; the bytes are kept)
fn parse_layout(n: &Node) -> Layout {
    let num = |k: &str| match n.get(k).map(|x| &x.v) { Some(Yaml::Num(x)) if x.is_finite() && *x > 0.0 => Some(*x), _ => None };
    let text = |k: &str| match n.get(k).map(|x| &x.v) { Some(Yaml::Str(s)) => Some(s.clone()), _ => None };
    Layout {
        image: text("image").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).map(|s| norm_id(&s)),
        image_fit: text("imageFit").filter(|s| s == "cover" || s == "contain"),
        image_aspect_ratio: num("imageAspectRatio"),
        card_size: num("cardSize"),
        markers: text("markers").filter(|s| matches!(s.as_str(), "bullet" | "number" | "none")),
        indent_properties: match n.get("indentProperties").map(|x| &x.v) { Some(Yaml::Bool(b)) => Some(*b), _ => None },
        separator: n.get("separator").and_then(scalar_text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err(s: &str) -> String { parse_base(s).unwrap_err().banner }

    #[test]
    fn bases_schema_basic() {
        let d = parse_base("filters:\n  and:\n    - file.inFolder(\"Fx\")\nformulas:\n  sq: 'x'\nviews:\n  - type: table\n    name: V\n    order:\n      - file.name\n      - num\n    limit: 3\n").unwrap();
        assert_eq!(d.formulas, vec![("sq".to_string(), "x".to_string())]);
        assert_eq!(d.views[0].order, vec!["file.name".to_string(), "note.num".to_string()]);
        assert_eq!(d.views[0].limit, Some(3));
        assert!(matches!(d.filters, Some(Filter::And(ref v)) if v.len() == 1));
    }

    #[test]
    fn bases_schema_messages() {
        assert!(err("5\n").ends_with("Query is an invalid format. It should be a YAML object."));
        assert!(err("formulas: x\n").ends_with("\"formulas\" must be a object"));
        assert!(err("formulas:\n  dbl: 20\n").ends_with("Formula values must be strings. Value for property dbl is not."));
        assert!(err("filters:\n  - a\n").contains("may only have one of"));
        assert!(err("filters:\n  and: x\n").ends_with("\"and\" filter must be an array"));
        assert!(err("views:\n  a: 1\n").ends_with("Views must be an array"));
        assert!(err("views:\n  - type: table\n").ends_with("Missing or invalid \"name\" in view 1"));
        assert!(err("views:\n  - name: V\n").ends_with("\"type\" is required in view \"V\""));
        assert!(err("views:\n  - name: V\n    type: table\n    order: x\n").ends_with("\"order\" must be a array in view \"V\""));
        assert!(err("views:\n  - name: V\n    type: table\n    groupBy: x\n").ends_with("\"groupBy\" must be a object in view \"V\""));
        assert!(err("# c\n").starts_with(PARSE_PREFIX));
        assert!(parse_base("").is_ok());
        assert!(parse_base("{}").is_ok());
        assert!(parse_base("formulas:\n  - num * 2\n").is_ok());
        assert!(parse_base("filters: 5\n").unwrap().filters.is_none());
    }
}
