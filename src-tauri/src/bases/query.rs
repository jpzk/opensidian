// SPDX-License-Identifier: GPL-3.0-or-later
/* bases/query.rs — the in-memory file table and the query engine (SPEC §4.2;
   BASES-SEM-1..12, 18, 20, 32): dataset, filters, sort, group, limit,
   summaries and the rendered cell text of one view.

   Input is in-memory only (`VaultFile`: path, times, bytes); no file-system
   access. Every value goes through the expression evaluator, whose recursion
   is bounded (eval.rs), so no input can overflow the stack here. */

use std::cmp::Ordering;
use std::collections::HashMap;
use std::rc::Rc;

use jiff::tz::TimeZone;

use super::collate::{cmp_text, cmp_text_key, cmp_value_keys, value_key, TextKey, ValueKey};
use super::expr::eval::{compile_formulas, loose_eq, Env, Ev, Formulas, R};
use super::expr::parse::parse;
use super::expr::value::{self, cell_text, list, s, DateStyle, Link, Value};
use super::schema::{BaseDef, Filter, View, KNOWN_VIEW_TYPES};
use super::time;
use super::yaml::{self, Node, Yaml};

/// One vault file as handed in by the host (bytes + timestamps).
#[derive(Clone, Debug)]
pub struct VaultFile { pub path: String, pub ctime_ms: f64, pub mtime_ms: f64, pub bytes: Vec<u8> }

#[derive(Clone, Debug, Default)]
struct Row {
    path: String,
    md: bool,
    size: f64,
    ctime: f64,
    mtime: f64,
    props: Vec<(String, Value)>,
    /// source text of frontmatter strings read as dates (fmt cells show it)
    raw_dates: Vec<(String, String)>,
    tags: Vec<String>,
    links: Vec<Link>,
    embeds: Vec<Link>,
}

/// In-memory table of every vault file plus link/backlink indexes.
pub struct FileTable {
    rows: Vec<Row>,
    idx: HashMap<String, usize>,
    /// lowercase name key (md: basename, else file name) -> row indexes
    by_name: HashMap<String, Vec<usize>>,
    backlinks: Vec<Vec<usize>>,
    tz: TimeZone,
    now: f64,
    /// pinned property types (`types.json` equivalent): name -> type, e.g.
    /// `ok` -> `checkbox` (SPEC §6.1 v2: the corpus pins the type)
    types: HashMap<String, String>,
}

/// A path is part of the dataset unless a segment starts with `.` (SEM-1).
pub fn visible(path: &str) -> bool { !path.split('/').any(|seg| seg.starts_with('.')) }

fn ext_of(path: &str) -> &str {
    let n = value::file_name(path);
    match n.rfind('.') { Some(i) if i > 0 => &n[i + 1..], _ => "" }
}

/// Frontmatter block of a markdown text: (yaml source, body).
pub fn split_frontmatter(text: &str) -> (Option<&str>, &str) {
    let t = text.strip_prefix('\u{feff}').unwrap_or(text);
    let first_end = t.find('\n').unwrap_or(t.len());
    if t[..first_end].trim_end() != "---" { return (None, t); }
    let mut pos = first_end + 1;
    if pos > t.len() { return (None, t); }
    while pos <= t.len() {
        let end = t[pos..].find('\n').map(|i| pos + i).unwrap_or(t.len());
        let line = t[pos..end].trim_end();
        if line == "---" {
            let body = if end < t.len() { &t[end + 1..] } else { "" };
            return (Some(&t[first_end + 1..pos]), body);
        }
        if end >= t.len() { break; }
        pos = end + 1;
    }
    (None, t)
}

/// `[[target|alias]]` (whole string) → Link
fn wikilink(s: &str) -> Option<Link> {
    let inner = s.trim().strip_prefix("[[")?.strip_suffix("]]")?;
    if inner.contains("[[") || inner.contains("]]") { return None; }
    let (t, d) = match inner.split_once('|') { Some((t, d)) => (t, Some(d.to_string())), None => (inner, None) };
    Some(Link { target: t.to_string(), display: d })
}

fn date_shaped(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 10 && b[..4].iter().all(u8::is_ascii_digit) && b[4] == b'-' && b[7] == b'-'
}

/// YAML frontmatter value → formula value. Strings that are a whole wikilink
/// become links, ISO date strings become dates (the property types the
/// reference app infers for such values).
pub fn yaml_value(tz: &TimeZone, n: &Node, depth: usize) -> Value {
    if depth > 64 { return Value::Null; }
    match &n.v {
        Yaml::Null => Value::Null,
        Yaml::Bool(b) => Value::Bool(*b),
        Yaml::Num(x) => Value::Num(*x),
        Yaml::Str(st) => {
            if let Some(l) = wikilink(st) { return Value::Link(Rc::new(l)); }
            // a whole-string web URL is a URL value (0120/0127: `asFile` "on type URL")
            let t = st.trim();
            if (t.starts_with("https://") || t.starts_with("http://")) && !t.contains(char::is_whitespace) {
                return Value::Url(Rc::from(t));
            }
            if date_shaped(st) {
                if let Some((ms, t)) = time::parse_date(tz, st) { return Value::Date { ms, time: t }; }
            }
            s(st)
        }
        Yaml::Seq(v) => list(v.iter().map(|x| yaml_value(tz, x, depth + 1)).collect()),
        Yaml::Map(m) => Value::Obj(Rc::new(m.iter().map(|(k, v)| (k.key_text(), yaml_value(tz, v, depth + 1))).collect())),
    }
}

fn push_tag(tags: &mut Vec<String>, t: &str) {
    let t = t.trim().trim_start_matches('#');
    if t.is_empty() { return; }
    if !tags.iter().any(|x| x == t) { tags.push(t.to_string()); }
}

/// body scan: `#tags`, `[[links]]`, `![[embeds]]` (code fences/spans skipped)
fn scan_body(body: &str, tags: &mut Vec<String>, links: &mut Vec<Link>, embeds: &mut Vec<Link>) {
    let mut in_fence = false;
    for line in body.lines() {
        let tl = line.trim_start();
        if tl.starts_with("```") || tl.starts_with("~~~") { in_fence = !in_fence; continue; }
        if in_fence { continue; }
        let cs: Vec<char> = line.chars().collect();
        let mut i = 0;
        let mut in_code = false;
        while i < cs.len() {
            let c = cs[i];
            if c == '`' { in_code = !in_code; i += 1; continue; }
            if in_code { i += 1; continue; }
            if c == '[' && cs.get(i + 1) == Some(&'[') {
                let embed = i > 0 && cs[i - 1] == '!';
                let mut j = i + 2;
                while j + 1 < cs.len() && !(cs[j] == ']' && cs[j + 1] == ']') { j += 1; }
                if j + 1 < cs.len() {
                    let inner: String = cs[i + 2..j].iter().collect();
                    let (t, d) = match inner.split_once('|') { Some((t, d)) => (t.to_string(), Some(d.to_string())), None => (inner.clone(), None) };
                    let t = t.split('#').next().unwrap_or("").to_string();
                    if !t.is_empty() {
                        let l = Link { target: t, display: d };
                        if embed { embeds.push(l) } else { links.push(l) }
                    }
                    i = j + 2;
                    continue;
                }
            }
            if c == '#' && (i == 0 || cs[i - 1].is_whitespace()) {
                let mut j = i + 1;
                while j < cs.len() && (cs[j].is_alphanumeric() || matches!(cs[j], '_' | '-' | '/')) { j += 1; }
                let t: String = cs[i + 1..j].iter().collect();
                if !t.is_empty() && !t.chars().all(|c| c.is_ascii_digit()) { push_tag(tags, &t); }
                i = j.max(i + 1);
                continue;
            }
            i += 1;
        }
    }
}

fn collect_links(v: &Value, out: &mut Vec<Link>, depth: usize) {
    if depth > 64 { return; }
    match v {
        Value::Link(l) => out.push((**l).clone()),
        Value::List(l) => for x in l.iter() { collect_links(x, out, depth + 1) },
        Value::Obj(o) => for (_, x) in o.iter() { collect_links(x, out, depth + 1) },
        _ => {}
    }
}

impl FileTable {
    /// Pin property types (the vault's `types.json` content, parsed by the caller).
    pub fn set_types(&mut self, types: HashMap<String, String>) { self.types = types; }

    /// Pinned type of a column when it is a note property (`ok`, `note.ok`).
    fn col_type(&self, col: &str) -> Option<&str> {
        let k = if let Some(k) = col.strip_prefix("note.") { k } else if col.starts_with("file.") || col.starts_with("formula.") { return None } else { col };
        self.types.get(k).map(String::as_str)
    }

    /// Frontmatter source text of a note property that was read as a date.
    fn raw_date(&self, path: &str, col: &str) -> Option<&str> {
        let k = if let Some(k) = col.strip_prefix("note.") { k } else if col.starts_with("file.") || col.starts_with("formula.") { return None } else { col };
        let r = &self.rows[*self.idx.get(path)?];
        r.raw_dates.iter().find(|(x, _)| x == k).map(|(_, v)| v.as_str())
    }

    pub fn new(files: &[VaultFile], tz: TimeZone, now_ms: f64) -> FileTable {
        let mut rows = Vec::new();
        for f in files.iter().filter(|f| visible(&f.path)) {
            let md = ext_of(&f.path).eq_ignore_ascii_case("md");
            let mut r = Row { path: f.path.clone(), md, size: f.bytes.len() as f64, ctime: f.ctime_ms, mtime: f.mtime_ms, ..Default::default() };
            if md {
                let text = String::from_utf8_lossy(&f.bytes);
                let (fm, body) = split_frontmatter(&text);
                let mut fm_links = Vec::new();
                if let Some(src) = fm {
                    if let Ok(Some(n)) = yaml::parse(src) {
                        if let Yaml::Map(m) = &n.v {
                            for (k, v) in m {
                                let key = k.key_text();
                                let mut val = yaml_value(&tz, v, 0);
                                if key == "tags" || key == "tag" {
                                    let items: Vec<Value> = match &val {
                                        Value::List(l) => l.iter().cloned().collect(),
                                        Value::Str(x) => x.split([',', ' ']).filter(|t| !t.is_empty()).map(s).collect(),
                                        _ => Vec::new(),
                                    };
                                    for it in &items { if let Value::Str(t) = it { push_tag(&mut r.tags, t) } }
                                    if key == "tags" {
                                        val = match &val {
                                            Value::Null => Value::Null,
                                            _ => list(items.iter().map(|it| match it { Value::Str(t) => Value::Tag(Rc::from(t.trim_start_matches('#'))), o => o.clone() }).collect()),
                                        };
                                    }
                                }
                                collect_links(&val, &mut fm_links, 0);
                                r.raw_dates.retain(|(k2, _)| *k2 != key);
                                if let (Yaml::Str(src), Value::Date { .. }) = (&v.v, &val) { r.raw_dates.push((key.clone(), src.to_string())); }
                                r.props.retain(|(k2, _)| *k2 != key);
                                r.props.push((key, val));
                            }
                        }
                    }
                }
                let mut body_tags = Vec::new();
                scan_body(body, &mut body_tags, &mut r.links, &mut r.embeds);
                for t in body_tags { push_tag(&mut r.tags, &t); }
                r.links.extend(fm_links);
            }
            rows.push(r);
        }
        rows.sort_by(|a, b| a.path.cmp(&b.path));
        rows.dedup_by(|a, b| a.path == b.path);
        let idx = rows.iter().enumerate().map(|(i, r)| (r.path.clone(), i)).collect();
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, r) in rows.iter().enumerate() {
            let key = if r.md { value::file_basename(&r.path) } else { value::file_name(&r.path) };
            by_name.entry(key.to_lowercase()).or_default().push(i);
        }
        let mut t = FileTable { rows, idx, by_name, backlinks: Vec::new(), tz, now: now_ms, types: HashMap::new() };
        let mut back = vec![Vec::new(); t.rows.len()];
        for (i, r) in t.rows.iter().enumerate() {
            for l in r.links.iter().chain(r.embeds.iter()) {
                if let Some(p) = t.resolve_path(&l.target, &r.path) {
                    let j = t.idx[&p];
                    if !back[j].contains(&i) { back[j].push(i); }
                }
            }
        }
        t.backlinks = back;
        t
    }

    pub fn paths(&self) -> impl Iterator<Item = &str> { self.rows.iter().map(|r| r.path.as_str()) }
    /// every frontmatter key of the vault's notes, sorted, once each (the properties picker)
    pub fn prop_keys(&self) -> Vec<String> {
        let s: std::collections::BTreeSet<&str> = self.rows.iter().flat_map(|r| r.props.iter().map(|(k, _)| k.as_str())).collect();
        s.into_iter().map(str::to_string).collect()
    }
    pub fn len(&self) -> usize { self.rows.len() }
    pub fn is_empty(&self) -> bool { self.rows.is_empty() }

    fn row(&self, p: &str) -> Option<&Row> { self.idx.get(p).map(|&i| &self.rows[i]) }

    /// Link resolution (SEM-20): exact path, path + `.md`, then by name;
    /// several candidates → same folder as the source first, then the
    /// shortest path, then path order.
    fn resolve_path(&self, target: &str, from: &str) -> Option<String> {
        let t = target.trim();
        let t = t.split('#').next().unwrap_or("").trim();
        if t.is_empty() { return None; }
        let t = t.strip_prefix('/').unwrap_or(t);
        if self.idx.contains_key(t) { return Some(t.to_string()); }
        let md = format!("{t}.md");
        if self.idx.contains_key(&md) { return Some(md); }
        let (dir, name) = match t.rsplit_once('/') { Some((d, n)) => (Some(d), n), None => (None, t) };
        let key = name.strip_suffix(".md").unwrap_or(name).to_lowercase();
        let cands = self.by_name.get(&key)?;
        let from_dir = from.rsplit_once('/').map(|x| x.0).unwrap_or("");
        let mut best: Option<&Row> = None;
        for &i in cands {
            let r = &self.rows[i];
            if let Some(d) = dir { if !r.path.to_lowercase().ends_with(&format!("{}/{}", d.to_lowercase(), value::file_name(&r.path).to_lowercase())) { continue; } }
            let rank = |r: &Row| {
                let rd = r.path.rsplit_once('/').map(|x| x.0).unwrap_or("");
                (rd != from_dir, r.path.len(), r.path.clone())
            };
            best = match best { None => Some(r), Some(b) => if rank(r) < rank(b) { Some(r) } else { Some(b) } };
        }
        best.map(|r| r.path.clone())
    }
}

impl Env for FileTable {
    fn tz(&self) -> &TimeZone { &self.tz }
    fn now_ms(&self) -> f64 { self.now }
    fn note_prop(&self, path: &str, key: &str) -> Option<Value> {
        self.row(path)?.props.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }
    fn note_props(&self, path: &str) -> Vec<(String, Value)> {
        self.row(path).map(|r| r.props.clone()).unwrap_or_default()
    }
    fn file_prop(&self, path: &str, key: &str) -> Option<Value> {
        let r = self.row(path);
        let p = path;
        let lk = |l: &Link| Value::Link(Rc::new(l.clone()));
        Some(match key {
            "path" => s(p),
            "name" => match r { Some(r) if r.md => s(value::file_basename(p)), _ => s(value::file_name(p)) },
            "basename" => s(value::file_basename(p)),
            "ext" => s(ext_of(p)),
            "folder" => s(p.rsplit_once('/').map(|x| x.0).unwrap_or("")),
            "size" => r.map(|r| Value::Num(r.size)).unwrap_or(Value::Null),
            "ctime" => r.map(|r| Value::Date { ms: r.ctime, time: true }).unwrap_or(Value::Null),
            "mtime" => r.map(|r| Value::Date { ms: r.mtime, time: true }).unwrap_or(Value::Null),
            "tags" => list(r.map(|r| r.tags.iter().map(|t| Value::Tag(Rc::from(t.as_str()))).collect()).unwrap_or_default()),
            "links" => list(r.map(|r| r.links.iter().map(lk).collect()).unwrap_or_default()),
            "embeds" => list(r.map(|r| r.embeds.iter().map(lk).collect()).unwrap_or_default()),
            "backlinks" => list(self.idx.get(p).map(|&i| self.backlinks[i].iter().map(|&j| {
                let q = &self.rows[j].path;
                Value::Link(Rc::new(Link { target: q.clone(), display: None }))
            }).collect()).unwrap_or_default()),
            "properties" => Value::Obj(Rc::new(r.map(|r| r.props.clone()).unwrap_or_default())),
            _ => return None,
        })
    }
    fn resolve(&self, target: &str, from: &str) -> Option<String> { self.resolve_path(target, from) }
    fn exists(&self, path: &str) -> bool { self.idx.contains_key(path) }
}

// ---------------------------------------------------------------- views

/// A rendered row/line of a view, in display order.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    /// group header: label text (`ok = [x]`)
    Group(String),
    /// summary row: one cell per column
    Summary(Vec<String>),
    /// data row: file path + one cell per column
    Row(String, Vec<String>),
}

/// Cell model of one data cell (SPEC §4.3: type + text; the text is the
/// matching `Line::Row` entry). The UI draws a checkbox, chips, a link or an
/// image placeholder from it; it never receives raw HTML.
#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Text,
    /// checkbox: Some(true / false); None = missing value (indeterminate, BASES-UI-23)
    Check(Option<bool>),
    /// list members as chip texts (nested lists flattened, empty dropped)
    Chips(Vec<String>),
    /// link / file cell: the resolved vault path (None = unresolved target)
    Link(Option<String>),
    /// image() source text; remote sources stay placeholders (D-1)
    Img(String),
    /// evaluation error text
    Err,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rendered {
    pub headers: Vec<String>,
    pub columns: Vec<String>,
    pub lines: Vec<Line>,
    /// one cell model per data cell, keyed by row path (`Line::Row` order)
    pub kinds: HashMap<String, Vec<Cell>>,
    /// number of result rows (after limit)
    pub count: usize,
    /// cards view with an `image:` property: the cover of each row (BASES-UI-27)
    pub covers: HashMap<String, Cover>,
    /// grouped view: one entry per group in table order (the `Line::Group`
    /// order): whether it is the None group, heading label and member row
    /// paths in view-sort order. Kanban builds its columns from it
    /// (bases::kanban); the table output does not read it.
    pub groups: Vec<GroupKey>,
}

/// one group of a grouped view (see `Rendered::groups`)
#[derive(Clone, Debug, PartialEq)]
pub struct GroupKey {
    /// the None (null) group; kept as a flag so `Rendered` stays `Send` (Value holds Rc)
    pub null: bool,
    /// the heading text after `<prop> = ` (`None` for the null group)
    pub label: String,
    /// the group value as typed JSON text (value_json: `"doing"`, `3`, `["todo","doing"]`, `null`):
    /// what a Kanban card drop / column create writes (SEM-27/30). Text, so `Rendered` stays `Send`.
    pub value: String,
    pub rows: Vec<String>,
}

/// a card cover by value kind (BASES-UI-27). Text only: the host decides
/// what may load (§3 D-1: a remote source stays a placeholder until consent).
#[derive(Clone, Debug, PartialEq)]
pub enum Cover {
    /// missing / unresolvable value: the blank placeholder
    None,
    /// `#rgb`, `#rrggbb`, `#rrggbbaa` (or `#rgba`): a colour fill
    Color(String),
    /// a vault image file the value links to (resolved path)
    Vault(String),
    /// a source the vault cannot resolve: a URL or an `image()` source text
    Src(String),
}

const IMAGE_EXTS: [&str; 9] = ["png", "jpg", "jpeg", "gif", "bmp", "svg", "webp", "avif", "ico"];

fn is_image_path(p: &str) -> bool {
    p.rsplit_once('.').map(|(_, e)| IMAGE_EXTS.contains(&e.to_ascii_lowercase().as_str())).unwrap_or(false)
}

fn is_hex_color(s: &str) -> bool {
    s.strip_prefix('#').is_some_and(|h| matches!(h.len(), 3 | 4 | 6 | 8) && h.chars().all(|c| c.is_ascii_hexdigit()))
}

/// the cover of one row's image-property value: the first list member counts
pub fn cover_of(t: &FileTable, row: &str, v: &Value) -> Cover {
    let link = |target: &str| -> Cover {
        let tg = target.trim();
        let low = tg.to_ascii_lowercase();
        if low.starts_with("http://") || low.starts_with("https://") || low.starts_with("//") {
            return Cover::Src(tg.to_string());
        }
        match t.resolve_path(tg, row) {
            Some(p) if is_image_path(&p) => Cover::Vault(p),
            Some(_) => Cover::None,
            // a scheme the vault cannot resolve (file:, data:, …): the host classifies and blocks it
            None if tg.split_once(':').is_some_and(|(s, _)| s.len() > 1 && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))) => Cover::Src(tg.to_string()),
            None => Cover::None,
        }
    };
    match v {
        Value::List(l) => l.first().map(|x| cover_of(t, row, x)).unwrap_or(Cover::None),
        Value::Link(l) => link(&l.target),
        Value::File(p) => link(p),
        Value::Image(s) | Value::Url(s) => {
            let st = s.trim();
            if st.is_empty() { return Cover::None; }
            match link(st) {
                Cover::None if !is_image_path(st) || st.contains(':') => Cover::Src(st.to_string()),
                c => c,
            }
        }
        Value::Str(s) => {
            let st = s.trim();
            if is_hex_color(st) { return Cover::Color(st.to_string()); }
            if st.is_empty() { return Cover::None; }
            link(st)
        }
        _ => Cover::None,
    }
}

pub fn count_text(n: usize) -> String { if n == 1 { "1 result".into() } else { format!("{n} results") } }

/// Default column header of a property id.
pub fn header_of(def: &BaseDef, id: &str) -> String {
    if let Some((_, Some(d))) = def.display_names.iter().find(|(k, _)| k == id) {
        if !d.is_empty() { return d.clone(); }
    }
    if let Some(k) = id.strip_prefix("file.") {
        return match k {
            "name" => "file name".into(),
            "ext" => "file extension".into(),
            "basename" => "file base name".into(),
            "ctime" => "created time".into(),
            "mtime" => "modified time".into(),
            _ => format!("file {k}"),
        };
    }
    id.strip_prefix("note.").or_else(|| id.strip_prefix("formula.")).unwrap_or(id).to_string()
}

struct Q<'a> {
    t: &'a FileTable,
    this: Option<&'a str>,
    formulas: Formulas,
}

impl<'a> Q<'a> {
    fn ev(&self, row: &str) -> Ev<'_> { Ev::new(self.t, row, self.this, &self.formulas) }

    fn prop(&self, ev: &mut Ev, id: &str) -> R {
        if let Some(k) = id.strip_prefix("formula.") { return ev.formula(k); }
        if let Some(k) = id.strip_prefix("file.") {
            if k == "file" { return Ok(Value::File(Rc::from(ev.row.as_str()))); }
            let f = Value::File(Rc::from(ev.row.as_str()));
            return ev.member(f, k);
        }
        let k = id.strip_prefix("note.").unwrap_or(id);
        Ok(self.t.note_prop(&ev.row.clone(), k).unwrap_or(Value::Null))
    }

    /// Row-wise filter evaluation (FMT-9 v2): each row walks its filter tree
    /// left to right with short-circuit — `and` stops at the first falsy
    /// item, `or` at the first truthy; an outermost `not` is NOR (none
    /// truthy), a `not` nested at any depth inside another `not` is NAND
    /// (NOT(AND(items))). null/missing is falsy. An error on the evaluated
    /// path excludes the row (Err; `or` does not rescue it). Leaves that do
    /// not parse are errors when reached. Depth is bounded by the schema
    /// (filter nesting cap) and again here.
    fn compile_filter(f: &Option<Filter>) -> Option<CFilter> {
        fn go(f: &Filter, depth: usize) -> CFilter {
            if depth > FILTER_DEPTH_MAX { return CFilter::Leaf(None); }
            let all = |v: &[Filter]| v.iter().map(|x| go(x, depth + 1)).collect();
            match f {
                Filter::Expr { src, .. } => CFilter::Leaf(parse(src).ok()),
                Filter::And(v) => CFilter::And(all(v)),
                Filter::Or(v) => CFilter::Or(all(v)),
                Filter::Not(v) => CFilter::Not(all(v)),
            }
        }
        f.as_ref().map(|f| go(f, 0))
    }

    fn filter(&self, ev: &mut Ev, f: &Option<CFilter>) -> bool {
        fn run(ev: &mut Ev, f: &CFilter, in_not: bool) -> Result<bool, ()> {
            match f {
                CFilter::Leaf(None) => Err(()),
                CFilter::Leaf(Some(e)) => ev.eval(e).map(|v| v.truthy()).map_err(|_| ()),
                CFilter::And(v) => { for x in v { if !run(ev, x, in_not)? { return Ok(false); } } Ok(true) }
                CFilter::Or(v) => { for x in v { if run(ev, x, in_not)? { return Ok(true); } } Ok(false) }
                CFilter::Not(v) if in_not => { for x in v { if !run(ev, x, true)? { return Ok(true); } } Ok(false) }
                CFilter::Not(v) => { for x in v { if run(ev, x, true)? { return Ok(false); } } Ok(true) }
            }
        }
        match f { None => true, Some(f) => run(ev, f, false).unwrap_or(false) }
    }
}

const FILTER_DEPTH_MAX: usize = 300;

/// a compiled filter tree (leaf = parsed expression, None = parse error)
enum CFilter {
    Leaf(Option<super::expr::parse::Expr>),
    And(Vec<CFilter>),
    Or(Vec<CFilter>),
    Not(Vec<CFilter>),
}

/// null/missing last in both directions, otherwise the value order (SEM-2..5)
/// (over keys computed once per row, see collate::ValueKey)
fn cmp_dir_key(a: &ValueKey, b: &ValueKey, desc: bool) -> Ordering {
    match (a.is_null(), b.is_null()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        _ => { let o = cmp_value_keys(a, b); if desc { o.reverse() } else { o } }
    }
}

/// Filter errors in the base (`Unknown view type`) are reported as Err(banner).
pub fn run_view(t: &FileTable, def: &BaseDef, view_ix: usize, this: Option<&str>, st: DateStyle) -> Result<Rendered, String> {
    let view: &View = def.views.get(view_ix).ok_or_else(|| "no view".to_string())?;
    if !KNOWN_VIEW_TYPES.contains(&view.kind.as_str()) {
        return Err(format!("Unknown view type: {}", view.kind));
    }
    let q = Q { t, this, formulas: compile_formulas(&def.formulas) };
    let tz = t.tz.clone();
    // note-property columns show dates as text (1164: fzx `day` column
    // `2024-01-31`); only the 1.15.0 locale form applies to them as well
    let pst = if st == DateStyle::Locale { st } else { DateStyle::Iso };
    let rows = view_rows(&q, def, view);
    run_rows(&q, def, view, rows, &tz, st, pst)
}

/// The view's rows: dataset + filters, sorted (SEM-2..5), limit applied.
fn view_rows<'a>(q: &Q<'a>, def: &BaseDef, view: &View) -> Vec<&'a str> {
    let t: &'a FileTable = q.t;
    let tz = t.tz.clone();
    // dataset + filters
    let mut rows: Vec<&'a str> = Vec::new();
    let (fb, fv) = (Q::compile_filter(&def.filters), Q::compile_filter(&view.filters));
    for p in t.paths() {
        let mut ev = q.ev(p);
        let ok = q.filter(&mut ev, &fb) && q.filter(&mut ev, &fv);
        if ok { rows.push(p); }
    }
    // sort keys
    let name_of = |p: &str| -> String {
        match t.row(p) { Some(r) if r.md => value::file_basename(p).to_string(), _ => value::file_name(p).to_string() }
    };
    // goal bases-p2b perf: every sort key (collation included) is computed once per row,
    // not twice per comparison (5000 rows: ~10^4 keys instead of ~1.2·10^5)
    if view.sort.is_empty() {
        let mut keyed: Vec<(TextKey, &str)> = rows.iter().map(|p| (TextKey::new(&name_of(p)), *p)).collect();
        keyed.sort_by(|a, b| cmp_text_key(&a.0, &b.0).then_with(|| a.1.cmp(b.1)));
        rows = keyed.into_iter().map(|(_, p)| p).collect();
    } else {
        let mut keyed: Vec<(Vec<ValueKey>, &str)> = rows.iter().map(|p| {
            let mut ev = q.ev(p);
            (view.sort.iter().map(|s| value_key(&tz, &q.prop(&mut ev, &s.property).unwrap_or(Value::Null))).collect(), *p)
        }).collect();
        keyed.sort_by(|a, b| {
            for (i, s) in view.sort.iter().enumerate() {
                let o = cmp_dir_key(&a.0[i], &b.0[i], s.desc);
                if o != Ordering::Equal { return o; }
            }
            a.1.cmp(b.1)
        });
        rows = keyed.into_iter().map(|(_, p)| p).collect();
    }
    if let Some(l) = view.limit { rows.truncate(l); }
    rows
}

#[allow(clippy::too_many_arguments)]
fn run_rows(q: &Q, def: &BaseDef, view: &View, rows: Vec<&str>, tz: &TimeZone, st: DateStyle, pst: DateStyle) -> Result<Rendered, String> {
    let (t, tz) = (q.t, tz.clone());
    let count = rows.len();
    // columns
    // a column naming an undefined formula is not shown (1231 `formula.nope`)
    let mut columns: Vec<String> = view.order.iter().filter(|c| c.strip_prefix("formula.").map(|f| def.formulas.iter().any(|(k, _)| k == f)).unwrap_or(true)).cloned().collect();
    if columns.is_empty() { columns.push("file.name".into()); }
    let headers: Vec<String> = columns.iter().map(|c| header_of(def, c)).collect();
    let mut cells: Vec<(String, Vec<Value>, Vec<String>)> = Vec::new();
    let mut kinds: HashMap<String, Vec<Cell>> = HashMap::with_capacity(rows.len());
    let mut errs: Vec<usize> = Vec::new();
    let cover_prop = view.layout.image.as_deref().filter(|_| view.kind == "cards");
    let mut covers: HashMap<String, Cover> = HashMap::new();
    for p in &rows {
        if let Some(ip) = cover_prop {
            let mut ev = q.ev(p);
            let c = q.prop(&mut ev, ip).map(|v| cover_of(t, p, &v)).unwrap_or(Cover::None);
            covers.insert(p.to_string(), c);
        }
        let mut ev = q.ev(p);
        let mut vals = Vec::new();
        let mut txt = Vec::new();
        for c in &columns {
            match q.prop(&mut ev, c) {
                // a checkbox-typed property shows an unchecked box when the
                // value is missing; other mismatching values show raw (0150)
                Ok(Value::Null) if t.col_type(c) == Some("checkbox") => { txt.push("[ ]".into()); vals.push(Value::Null); }
                // a number under a checkbox type shows raw but counts as a
                // checkbox state (0165/1165: `ok: 1` is one of `Checked 2`)
                Ok(Value::Num(n)) if t.col_type(c) == Some("checkbox") => { txt.push(value::num_text(n)); vals.push(Value::Bool(n != 0.0 && !n.is_nan())); }
                // a list/object under a text type shows as JSON (0165 `lst`)
                // (an empty list shows nothing but still counts as Filled)
                Ok(v @ (Value::List(_) | Value::Obj(_))) if t.col_type(c) == Some("text") => {
                    txt.push(if matches!(&v, Value::List(l) if l.is_empty()) { String::new() } else { value::value_json(&tz, &v) });
                    vals.push(v);
                }
                // plain-text style: a date property cell shows its frontmatter
                // text as written (0164 `2024-01-01T00:00:00Z`)
                Ok(v @ Value::Date { .. }) if pst == DateStyle::Iso && t.raw_date(p, c).is_some() => {
                    txt.push(value::collapse_ws(t.raw_date(p, c).unwrap_or_default()));
                    vals.push(v);
                }
                Ok(v) => { txt.push(cell_text(&tz, &v, if c.starts_with("formula.") { st } else { pst })); vals.push(v); }
                Err(e) => { txt.push(e); vals.push(Value::Null); errs.push(vals.len() - 1); }
            }
        }
        let k = columns.iter().enumerate().map(|(i, c)| cell_kind(t, p, c, &vals[i], &txt[i], errs.contains(&i), &tz, pst)).collect();
        errs.clear();
        kinds.insert(p.to_string(), k);
        cells.push((p.to_string(), vals, txt));
    }
    let mut lines = Vec::new();
    let mut gkeys: Vec<GroupKey> = Vec::new();
    // a summary row only when a shown column has one (1238: `summaries:` as a
    // list keys its entries "0", "1"… which match no column → no row)
    let summarise = view.summaries.iter().any(|(k, _)| columns.iter().any(|c| c == k));
    match &view.group_by {
        None => {
            for (p, _, txt) in &cells { lines.push(Line::Row(p.clone(), txt.clone())); }
            if summarise { lines.push(Line::Summary(summary_row(&q, def, view, &columns, &cells.iter().collect::<Vec<_>>()))); }
        }
        Some(g) => {
            let mut groups: Vec<(Value, Vec<usize>)> = Vec::new();
            for (i, (p, _, _)) in cells.iter().enumerate() {
                let mut ev = q.ev(p);
                let mut k = q.prop(&mut ev, &g.property).unwrap_or(Value::Null);
                // grouping a checkbox-typed property: a number is read as a
                // checkbox (0169: `ok: 1` joins the `[x]` group, `"true"` does not)
                if t.col_type(&g.property) == Some("checkbox") {
                    if let Value::Num(n) = k { k = Value::Bool(n != 0.0 && !n.is_nan()); }
                }
                match groups.iter_mut().find(|(gk, _)| group_eq(&tz, gk, &k)) {
                    Some(gr) => gr.1.push(i),
                    None => groups.push((k, vec![i])),
                }
            }
            groups.sort_by(|a, b| {
                match (a.0.is_null(), b.0.is_null()) {
                    (true, true) => Ordering::Equal,
                    (true, false) => Ordering::Greater,
                    (false, true) => Ordering::Less,
                    _ => {
                        // groups order by their label text with punctuation
                        // ignored (0169 DESC: `[x]`, `true`, `[ ]`, None)
                        let (la, lb) = (cell_text(&tz, &a.0, pst), cell_text(&tz, &b.0, pst));
                        let alnum = |s: &str| s.chars().filter(|c| c.is_alphanumeric() || c.is_whitespace()).collect::<String>();
                        let o = cmp_text(alnum(&la).trim(), alnum(&lb).trim()).then_with(|| cmp_text(&la, &lb));
                        if g.desc { o.reverse() } else { o }
                    }
                }
            });
            let gh = header_of(def, &g.property);
            for (k, members) in &groups {
                let label = if k.is_null() { "None".to_string() } else { cell_text(&tz, k, pst) };
                lines.push(Line::Group(format!("{gh} = {label}")));
                gkeys.push(GroupKey { null: k.is_null(), label: label.clone(), value: value::value_json(&tz, k), rows: members.iter().map(|&i| cells[i].0.clone()).collect() });
                let sub: Vec<&(String, Vec<Value>, Vec<String>)> = members.iter().map(|&i| &cells[i]).collect();
                if summarise { lines.push(Line::Summary(summary_row(&q, def, view, &columns, &sub))); }
                for (p, _, txt) in sub { lines.push(Line::Row(p.clone(), txt.clone())); }
            }
            // the table footer keeps the summary over ALL rows (0169 last line)
            if summarise { lines.push(Line::Summary(summary_row(&q, def, view, &columns, &cells.iter().collect::<Vec<_>>()))); }
        }
    }
    Ok(Rendered { headers, columns, lines, kinds, count, covers, groups: gkeys })
}

/// The cell model of one rendered cell (SPEC §4.3). Text stays the source of
/// truth (the corpus checks it); the model only tells the UI HOW to draw it.
#[allow(clippy::too_many_arguments)]
fn cell_kind(t: &FileTable, row: &str, col: &str, v: &Value, txt: &str, err: bool, tz: &TimeZone, st: DateStyle) -> Cell {
    if err { return Cell::Err; }
    if txt == "[x]" || txt == "[ ]" {
        match v {
            Value::Bool(_) => return Cell::Check(Some(txt == "[x]")),
            Value::Null => return Cell::Check(None),
            _ => {}
        }
    }
    match v {
        _ if col == "file.name" || col == "file.file" => Cell::Link(Some(row.to_string())),
        Value::List(l) if t.col_type(col) != Some("text") => {
            // flatten nested lists into chips (iterative: depth cannot overflow)
            let mut out = Vec::new();
            let mut stack: Vec<&Value> = l.iter().rev().collect();
            while let Some(x) = stack.pop() {
                match x {
                    Value::List(m) => stack.extend(m.iter().rev()),
                    o => { let s = cell_text(tz, o, st); if !s.is_empty() { out.push(s); } }
                }
            }
            Cell::Chips(out)
        }
        Value::Tag(x) => Cell::Chips(vec![x.to_string()]),
        Value::Link(l) => Cell::Link(t.resolve_path(&l.target, row)),
        Value::File(p) => Cell::Link(t.idx.get(&**p).map(|_| p.to_string())),
        Value::Image(src) => Cell::Img(src.to_string()),
        _ => Cell::Text,
    }
}

impl FileTable {
    /// Move the evaluation clock (`now()`, relative dates) of a table that is reused across
    /// queries (basescmd caches one per snapshot generation; goal bases-p2b perf).
    pub fn set_now(&mut self, now_ms: f64) { self.now = now_ms; }

    /// Override the `file.size` of rows whose bytes the host did not load
    /// (non-md files are handed in stat-only; SPEC §4.5).
    pub fn set_size(&mut self, path: &str, size: f64) {
        if let Some(&i) = self.idx.get(path) { self.rows[i].size = size; }
    }
}

fn group_eq(tz: &TimeZone, a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Null, _) | (_, Value::Null) => false,
        _ => loose_eq(tz, a, b),
    }
}

fn summary_row(q: &Q, def: &BaseDef, view: &View, columns: &[String], rows: &[&(String, Vec<Value>, Vec<String>)]) -> Vec<String> {
    let tz = q.t.tz.clone();
    columns.iter().enumerate().map(|(ci, c)| {
        if ci == 0 && !view.summaries.iter().any(|(k, _)| k == c) { return "Summary".to_string(); }
        let name = match view.summaries.iter().find(|(k, _)| k == c) { Some((_, n)) => n.clone(), None => return "Summary".into() };
        if name.is_empty() { return "Summary".into(); }
        let vals: Vec<Value> = rows.iter().map(|r| r.1[ci].clone()).collect();
        let v = summary(q, def, &tz, &name, &vals, rows.len());
        format!("{name}\n{v}")
    }).collect()
}

/// 2-decimal rounding as `Math.round(x * 100) / 100` (JS half-up), applied
/// at every magnitude: 0169 `Sum 2.0000180143985092e+21` is one ulp below the
/// exact sum because of it. Range is NOT rounded (0163 `Range 1e+21`).
fn round2(x: f64) -> f64 {
    if !x.is_finite() { return x; }
    let y = x * 100.0;
    let r = y.round();
    let r = if y - r == 0.5 { r + 1.0 } else { r };
    r / 100.0
}

/// One summary value (SEM-8, SEM-11).
fn summary(q: &Q, def: &BaseDef, tz: &TimeZone, name: &str, vals: &[Value], nrows: usize) -> String {
    let nums: Vec<f64> = vals.iter().filter_map(|v| v.as_num()).collect();
    let dates: Vec<f64> = vals.iter().filter_map(|v| if let Value::Date { ms, .. } = v { Some(*ms) } else { None }).collect();
    let empty = || "Empty".to_string();
    let n = value::num_text;
    let iso = |ms: f64| { let c = time::to_local(tz, ms); format!("{}T{:02}:{:02}:{:02}", value::ymd(c.y, c.mo, c.d), c.h, c.mi, c.s) };
    match name {
        "Average" => if nums.is_empty() { empty() } else { n(round2(nums.iter().sum::<f64>() / nrows as f64)) },
        "Sum" => if nums.is_empty() { empty() } else { n(round2(nums.iter().sum::<f64>())) },
        "Min" => if nums.is_empty() { empty() } else { n(nums.iter().cloned().fold(f64::INFINITY, f64::min)) },
        "Max" => if nums.is_empty() { empty() } else { n(nums.iter().cloned().fold(f64::NEG_INFINITY, f64::max)) },
        "Median" => {
            if nums.is_empty() { return empty(); }
            let mut v = nums.clone(); v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
            let m = v.len() / 2;
            n(round2(if v.len() % 2 == 0 { (v[m - 1] + v[m]) / 2.0 } else { v[m] }))
        }
        "Stddev" => {
            if nums.is_empty() { return empty(); }
            let mu = nums.iter().sum::<f64>() / nums.len() as f64;
            n(round2((nums.iter().map(|x| (x - mu).powi(2)).sum::<f64>() / nums.len() as f64).sqrt()))
        }
        "Range" => {
            if !dates.is_empty() && nums.is_empty() {
                let lo = dates.iter().cloned().fold(f64::INFINITY, f64::min);
                let hi = dates.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
                return time::humanize(hi - lo);
            }
            if nums.is_empty() { return empty(); }
            let lo = nums.iter().cloned().fold(f64::INFINITY, f64::min);
            let hi = nums.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
            n(hi - lo)
        }
        "Earliest" => if dates.is_empty() { empty() } else { iso(dates.iter().cloned().fold(f64::INFINITY, f64::min)) },
        "Latest" => if dates.is_empty() { empty() } else { iso(dates.iter().cloned().fold(f64::NEG_INFINITY, f64::max)) },
        "Checked" => vals.iter().filter(|v| matches!(v, Value::Bool(true))).count().to_string(),
        "Unchecked" => vals.iter().filter(|v| matches!(v, Value::Bool(false))).count().to_string(),
        "Empty" => vals.iter().filter(|v| v.is_null()).count().to_string(),
        "Filled" => vals.iter().filter(|v| !v.is_null()).count().to_string(),
        "Unique" => {
            let mut seen: Vec<String> = Vec::new();
            for v in vals {
                let k = format!("{}:{}", v.type_name(), value::to_text(tz, v));
                if !seen.contains(&k) { seen.push(k); }
            }
            seen.len().to_string()
        }
        _ => match def.summaries.iter().find(|(k, _)| k == name) {
            None => empty(),
            Some((_, src)) => match parse(src) {
                Err(_) => empty(),
                Ok(e) => {
                    let mut ev = Ev::new(q.t, "", q.this, &q.formulas);
                    ev.vars.push(("values".into(), list(vals.to_vec())));
                    match ev.eval(&e) {
                        Ok(v) => cell_text(tz, &v, DateStyle::Iso),
                        Err(m) => format!("Error: {m}"),
                    }
                }
            },
        },
    }
}

/// Summaries over numbers / dates / checkboxes (SEM-8); Empty, Filled and
/// Unique apply to every column.
const SUM_NUM: [&str; 7] = ["Average", "Max", "Median", "Min", "Range", "Stddev", "Sum"];
const SUM_DATE: [&str; 3] = ["Earliest", "Latest", "Range"];
const SUM_CHECK: [&str; 2] = ["Checked", "Unchecked"];
const SUM_ANY: [&str; 3] = ["Empty", "Filled", "Unique"];

/// Summarize… live previews (BASES-FMT-38 / UI-19): every built-in summary
/// that applies to column `col` (as written in `order`), computed over the
/// view's rows (filters, sort, limit), in stock's alphabetical list order
/// (run9-ui W10-ctx-summ: Average, Empty, Filled, Max, Median, Min, Range,
/// Stddev, Sum, Unique for a number column). A pinned type decides which
/// summaries apply; without one the column's most common value kind does.
/// Numbers are shown with thousands separators (`locale_num`). Reads only.
pub fn summary_previews(t: &FileTable, def: &BaseDef, view_ix: usize, this: Option<&str>, col: &str) -> Result<Vec<(String, String)>, String> {
    let view: &View = def.views.get(view_ix).ok_or_else(|| "no view".to_string())?;
    let q = Q { t, this, formulas: compile_formulas(&def.formulas) };
    let tz = t.tz.clone();
    let rows = view_rows(&q, def, view);
    let check = t.col_type(col) == Some("checkbox");
    let vals: Vec<Value> = rows.iter().map(|p| {
        let mut ev = q.ev(p);
        match q.prop(&mut ev, col) {
            // as in run_view: a number under a checkbox type counts as a state (0165)
            Ok(Value::Num(n)) if check => Value::Bool(n != 0.0 && !n.is_nan()),
            Ok(v) => v,
            Err(_) => Value::Null,
        }
    }).collect();
    let kind = match t.col_type(col) {
        Some("number") => "number",
        Some("date") | Some("datetime") => "date",
        Some("checkbox") => "checkbox",
        Some(_) => "text",
        None => {
            let (mut n, mut d, mut b) = (0usize, 0usize, 0usize);
            for v in &vals {
                match v { Value::Num(_) => n += 1, Value::Date { .. } => d += 1, Value::Bool(_) => b += 1, _ => {} }
            }
            if n == 0 && d == 0 && b == 0 { "text" } else if n >= d && n >= b { "number" } else if d >= b { "date" } else { "checkbox" }
        }
    };
    let mut names: Vec<&str> = SUM_ANY.to_vec();
    match kind {
        "number" => names.extend(SUM_NUM),
        "date" => names.extend(SUM_DATE),
        "checkbox" => names.extend(SUM_CHECK),
        _ => {}
    }
    names.sort_unstable();
    names.dedup();
    Ok(names.into_iter().map(|name| {
        let s = summary(&q, def, &tz, name, &vals, rows.len());
        let shown = match s.parse::<f64>() {
            Ok(x) if s != "Empty" => locale_num(x),
            _ => s,
        };
        (name.to_string(), shown)
    }).collect())
}

/// A number as `Number.prototype.toLocaleString("en-US")` shows it: the
/// shortest round-trip digits, at most 3 fraction digits (half away from zero), comma
/// thousands separators (run9-ui: `90,909,909,745,386,800,000`, `7.5`, `-7`).
pub fn locale_num(x: f64) -> String {
    if x.is_nan() { return "NaN".into(); }
    if x.is_infinite() { return if x > 0.0 { "∞".into() } else { "-∞".into() }; }
    let s = format!("{x}");
    let (neg, s) = match s.strip_prefix('-') { Some(r) => (true, r.to_string()), None => (false, s) };
    let (ip, fp) = match s.split_once('.') { Some((a, b)) => (a.to_string(), b.to_string()), None => (s.clone(), String::new()) };
    let mut digits: Vec<u8> = ip.bytes().map(|b| b - b'0').collect();
    let mut frac: Vec<u8> = fp.bytes().map(|b| b - b'0').collect();
    if frac.len() > 3 {
        let rest = frac.split_off(3);
        // ECMA-402 default roundingMode "halfExpand": a tie rounds away from zero
        let up = rest[0] >= 5;
        if up {
            let mut carry = true;
            for d in frac.iter_mut().rev().chain(digits.iter_mut().rev()) {
                if !carry { break; }
                if *d == 9 { *d = 0; } else { *d += 1; carry = false; }
            }
            if carry { digits.insert(0, 1); }
        }
    }
    while frac.last() == Some(&0) { frac.pop(); }
    let ids: String = digits.iter().map(|d| (b'0' + d) as char).collect();
    let mut out = String::new();
    for (i, c) in ids.chars().enumerate() {
        if i > 0 && (ids.len() - i) % 3 == 0 { out.push(','); }
        out.push(c);
    }
    if !frac.is_empty() {
        out.push('.');
        out.extend(frac.iter().map(|d| (b'0' + d) as char));
    }
    if neg { format!("-{out}") } else { out }
}

/// Escape one cell for the TSV form (`\` → `\\`, TAB → `\t`, LF → `\n`).
pub fn tsv_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c { '\\' => o.push_str("\\\\"), '\t' => o.push_str("\\t"), '\n' => o.push_str("\\n"), c => o.push(c) }
    }
    o
}

/// TSV text of a rendered view (header, `## ` group lines, `#S ` summaries).
pub fn to_tsv(r: &Rendered) -> Vec<String> {
    let mut out = vec![r.headers.iter().map(|h| tsv_escape(h)).collect::<Vec<_>>().join("\t")];
    for l in &r.lines {
        out.push(match l {
            Line::Group(g) => format!("## {}", tsv_escape(g)),
            Line::Summary(c) => format!("#S {}", c.iter().map(|x| tsv_escape(x)).collect::<Vec<_>>().join("\t")),
            Line::Row(_, c) => c.iter().map(|x| tsv_escape(x)).collect::<Vec<_>>().join("\t"),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vf(p: &str, body: &str) -> VaultFile { VaultFile { path: p.into(), ctime_ms: 0.0, mtime_ms: 0.0, bytes: body.as_bytes().to_vec() } }

    #[test]
    fn bases_query_dataset_and_sort() {
        let files = vec![
            vf("b.md", "---\nn: 2\n---\n"), vf("A.md", "---\nn: 10\n---\n"), vf("c.md", "---\nn:\n---\n"),
            vf(".hid/x.md", ""), vf("d.png", ""), vf("e.md", "---\nn: \"x\"\ntags: [p, q/r]\n---\n#q/r [[b]]\n"),
        ];
        let t = FileTable::new(&files, TimeZone::UTC, 0.0);
        assert_eq!(t.len(), 5);
        let def = super::super::schema::parse_base("views:\n  - type: table\n    name: t\n    order: [file.name, n]\n    sort:\n      - property: n\n        direction: DESC\n").unwrap();
        let r = run_view(&t, &def, 0, None, DateStyle::Iso).unwrap();
        let tsv = to_tsv(&r);
        assert_eq!(tsv, ["file name\tn", "e\tx", "A\t10", "b\t2", "c\t", "d.png\t"]);
        let def = super::super::schema::parse_base("views:\n  - type: table\n    name: t\n    order: [file.name]\n").unwrap();
        let r = run_view(&t, &def, 0, None, DateStyle::Iso).unwrap();
        assert_eq!(to_tsv(&r), ["file name", "A", "b", "c", "d.png", "e"]);
        assert_eq!(t.file_prop("e.md", "tags"), Some(list(vec![Value::Tag(Rc::from("p")), Value::Tag(Rc::from("q/r"))])));
        assert_eq!(t.resolve("b", "e.md").as_deref(), Some("b.md"));
        assert_eq!(t.file_prop("b.md", "backlinks").map(|v| matches!(v, Value::List(l) if l.len() == 1)), Some(true));
    }

    #[test]
    fn bases_summary_table() {
        let files: Vec<VaultFile> = [("a", "10"), ("b", "0"), ("c", ""), ("d", "-7"), ("e", "\"42\"")].iter()
            .map(|(n, v)| vf(&format!("{n}.md"), &format!("---\nnum: {v}\n---\n"))).collect();
        let t = FileTable::new(&files, TimeZone::UTC, 0.0);
        for (sum, want) in [("Average", "0.6"), ("Sum", "3"), ("Min", "-7"), ("Max", "10"), ("Median", "0"), ("Empty", "1"), ("Filled", "4"), ("Unique", "5")] {
            let src = format!("views:\n  - type: table\n    name: t\n    order: [file.name, num]\n    summaries:\n      num: {sum}\n");
            let def = super::super::schema::parse_base(&src).unwrap();
            let r = run_view(&t, &def, 0, None, DateStyle::Iso).unwrap();
            assert_eq!(r.lines.last(), Some(&Line::Summary(vec!["Summary".into(), format!("{sum}\n{want}")])), "{sum}");
        }
    }
}
