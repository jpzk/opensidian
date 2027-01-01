// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* basescmd/edit.rs — the host side of Bases P3 (SPEC §4.3, §3 D-3, D-5, D-6,
   BASES-UI-13, BASES-SEM-31): the writes the toolbar makes.

   - `edit` (bases_edit): one UI action as JSON → `write::EditOp`, applied by
     the D-3 span writer to the CURRENT bytes of the file (read right before
     the write, never a copy the UI parsed earlier: an external write that
     landed meanwhile survives and the op is re-based on top of it, D-5). If
     the file changes between that read and the write, the op is computed
     again (bounded). Refused → the UI keeps the change in the open view
     only and shows the D-3 notice; Dropped (the view is gone) → nothing is
     written; an op that changes nothing writes 0 bytes. The write is
     vaultfs::write_atomic (O_NOFOLLOW, temp + rename).
   - `filter_rows` (bases_filter_rows): the filter editor's rows (filterui)
     of the All views and This view filters, with the operator menus.
   - `csv` (bases_csv): the view's result rows as CSV (Export CSV…, RFC 4180
     quoting) or TSV (Copy to clipboard: tab-separated, a tab / newline in a
     cell becomes a space). Group headings and summaries are not rows.
   - `new_plan` / `new_item` (bases_new_item, D-6): the folder is the one of
     the first `file.inFolder("X")` conjunct (All views filters first, then
     the view's), else the UI's default new-note folder; frontmatter is
     pre-filled only from equality conjuncts on note properties. Anything
     else pre-fills nothing: the note is 0 bytes (BASES-SEM-31). Nothing is
     created before the user confirmed a name (the popover calls new_item
     on Enter only; Escape calls nothing). O_EXCL: never an overwrite.

   No Tauri types in here (main.rs wraps these as commands). */

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{json, Map, Value as J};

use opensidian_lib::bases::filterui::{self, builtin_type, from_v, ops, Conj, Filters, Group, Item, Op, PType, Row, Value};
use opensidian_lib::bases::jsnum::fmt_num;
use opensidian_lib::bases::expr::value::DateStyle;
use opensidian_lib::bases::query::{header_of, run_view, summary_previews, Line, Rendered};
use opensidian_lib::bases::write::{self, semantic, yaml_str, EditOp, Scope, ViewRef, WriteError, V};
use crate::vaultfs;

/// rounds of "the file moved between our read and our write: compute again"
const RETRIES: usize = 3;

/* ---------- JSON ⇄ V ---------- */

pub fn v_json(v: &V) -> J {
    match v {
        V::Null => J::Null,
        V::Bool(b) => json!(b),
        V::Num(x) => json!(x),
        V::Str(s) => json!(s),
        V::Seq(s) => J::Array(s.iter().map(v_json).collect()),
        V::Map(m) => J::Object(m.iter().map(|(k, x)| (k.clone(), v_json(x))).collect::<Map<_, _>>()),
    }
}

pub fn json_v(j: &J) -> V {
    match j {
        J::Null => V::Null,
        J::Bool(b) => V::Bool(*b),
        J::Number(n) => V::Num(n.as_f64().unwrap_or(f64::NAN)),
        J::String(s) => V::Str(s.clone()),
        J::Array(a) => V::Seq(a.iter().map(json_v).collect()),
        J::Object(o) => V::Map(o.iter().map(|(k, x)| (k.clone(), json_v(x))).collect()),
    }
}

/* ---------- property types ---------- */

/// the vault's property types (types.json, lowercase name → type name)
pub struct Types(pub BTreeMap<String, String>);

impl Types {
    pub fn of(root: &Path) -> Types { Types(crate::props::types_in(root)) }
    /// the type of a row's property id (note key, `note.<k>`, `formula.<n>`)
    pub fn ty(&self, id: &str) -> PType {
        if id.starts_with("formula.") {
            return PType::Text;
        }
        let k = id.strip_prefix("note.").unwrap_or(id);
        self.0.get(&k.to_lowercase()).map(|s| PType::from_name(s)).unwrap_or(PType::Text)
    }
    fn full(&self, id: &str) -> PType { builtin_type(id).unwrap_or_else(|| self.ty(id)) }
}

pub fn ptype_name(t: PType) -> &'static str {
    match t {
        PType::Text => "text",
        PType::Number => "number",
        PType::Date => "date",
        PType::Datetime => "datetime",
        PType::List => "list",
        PType::Checkbox => "checkbox",
        PType::File => "file",
    }
}

const ALL_TYPES: [PType; 7] = [PType::Text, PType::Number, PType::Date, PType::Datetime, PType::List, PType::Checkbox, PType::File];

/// operator menus per type, stock order (FMT-44): key (i18n id), label, value arity
pub fn menus() -> J {
    J::Object(ALL_TYPES.iter().map(|&t| {
        let list = ops(t).iter().map(|o| json!({"key": o.key(), "label": o.label(), "value": o.takes_value(), "list": o.takes_list()})).collect();
        (ptype_name(t).to_string(), J::Array(list))
    }).collect())
}

/* ---------- filter tree ⇄ JSON ---------- */

fn value_json(v: &Value) -> J {
    match v {
        Value::None => J::Null,
        Value::Str(s) => json!(s),
        Value::Strs(v) => json!(v),
        Value::Num(x) => json!(x),
        Value::Bool(b) => json!(b),
    }
}

fn json_value(j: &J) -> Result<Value, String> {
    Ok(match j {
        J::Null => Value::None,
        J::String(s) => Value::Str(s.clone()),
        J::Bool(b) => Value::Bool(*b),
        J::Number(n) => Value::Num(n.as_f64().ok_or("bad number")?),
        J::Array(a) => Value::Strs(a.iter().map(|x| x.as_str().map(str::to_string).ok_or("list values are strings")).collect::<Result<_, _>>()?),
        J::Object(_) => return Err("a filter value is not an object".into()),
    })
}

fn item_json(i: &Item, t: &Types) -> J {
    match i {
        Item::Row(r) => json!({"t": "row", "prop": r.prop, "type": ptype_name(t.full(&r.prop)), "op": r.op.key(), "value": value_json(&r.value), "src": r.src}),
        Item::Raw { expr, prop } => json!({"t": "raw", "expr": expr, "prop": prop}),
        Item::Group(g) => group_json(g, t),
        Item::Opaque(v) => json!({"t": "opaque", "v": v_json(v)}),
    }
}

fn group_json(g: &Group, t: &Types) -> J {
    json!({"t": "group", "conj": g.conj.key(), "items": g.items.iter().map(|i| item_json(i, t)).collect::<Vec<_>>()})
}

pub fn filters_json(f: &Filters, t: &Types) -> J {
    let mut j = group_json(&f.root, t);
    j["bare"] = json!(f.bare);
    j
}

fn json_item(j: &J, t: &Types) -> Result<Item, String> {
    let s = |k: &str| j.get(k).and_then(J::as_str);
    Ok(match s("t").unwrap_or("row") {
        "row" => {
            // the picker sends `note.<k>` for note keys; rows use the id stock writes (bare unless reserved)
            let prop = row_prop(s("prop").unwrap_or(""));
            let ty = t.full(&prop);
            let key = s("op").ok_or("filter row without op")?;
            let op = Op::from_key(ty, key).ok_or_else(|| format!("operator {key} is not in the {} menu", ptype_name(ty)))?;
            let mut r = Row::new(&prop, op, json_value(j.get("value").unwrap_or(&J::Null))?);
            r.src = s("src").map(str::to_string);
            Item::Row(r)
        }
        "raw" => Item::Raw { expr: s("expr").unwrap_or("").to_string(), prop: s("prop").map(str::to_string) },
        "group" => Item::Group(json_group(j, t)?),
        "opaque" => Item::Opaque(json_v(j.get("v").unwrap_or(&J::Null))),
        o => return Err(format!("unknown filter item {o}")),
    })
}

fn json_group(j: &J, t: &Types) -> Result<Group, String> {
    let conj = Conj::from_key(j.get("conj").and_then(J::as_str).unwrap_or("and")).ok_or("bad conjunction")?;
    let items = match j.get("items") {
        Some(J::Array(a)) => a.iter().map(|x| json_item(x, t)).collect::<Result<_, _>>()?,
        None | Some(J::Null) => vec![],
        _ => return Err("filter items are a list".into()),
    };
    Ok(Group { conj, items })
}

pub fn json_filters(j: &J, t: &Types) -> Result<Filters, String> {
    Ok(Filters { root: json_group(j, t)?, bare: j.get("bare").and_then(J::as_bool).unwrap_or(false) })
}

/* ---------- op JSON → EditOp ---------- */

fn view_ref(j: &J) -> Result<ViewRef, String> {
    let v = j.get("view").ok_or("op without view")?;
    let index = v.get("index").and_then(J::as_u64).ok_or("view.index missing")? as usize;
    Ok(ViewRef { index, name: v.get("name").and_then(J::as_str).map(str::to_string) })
}

fn dir_desc(j: &J) -> Result<bool, String> {
    match j.get("direction").and_then(J::as_str).unwrap_or("ASC") {
        "ASC" => Ok(false),
        "DESC" => Ok(true),
        d => Err(format!("bad direction {d}")),
    }
}

fn prop_dir(j: &J) -> Result<(String, bool), String> {
    Ok((j.get("property").and_then(J::as_str).ok_or("property missing")?.to_string(), dir_desc(j)?))
}

fn opt_str(j: &J, k: &str) -> Result<Option<String>, String> {
    match j.get(k) {
        None | Some(J::Null) => Ok(None),
        Some(J::String(s)) => Ok(Some(s.clone())),
        _ => Err(format!("{k} is a string")),
    }
}

fn req_str(j: &J, k: &str) -> Result<String, String> { opt_str(j, k)?.ok_or_else(|| format!("{k} missing")) }

/// one UI action (JSON from ui/plugins/bases-toolbar.js) as an EditOp
/// a Kanban group key: a string, or null for the None column
fn group_key(j: Option<&J>) -> Result<Option<String>, String> {
    match j {
        None | Some(J::Null) => Ok(None),
        Some(J::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err("a group key is a string or null".into()),
    }
}

fn group_keys(j: &J) -> Result<Vec<Option<String>>, String> {
    match j.get("shown") {
        None | Some(J::Null) => Ok(Vec::new()),
        Some(J::Array(a)) => a.iter().map(|x| group_key(Some(x))).collect(),
        Some(_) => Err("shown is a list".into()),
    }
}

pub fn decode(j: &J, t: &Types) -> Result<EditOp, String> {
    let kind = j.get("kind").and_then(J::as_str).ok_or("op without kind")?;
    Ok(match kind {
        "sort" => EditOp::Sort {
            view: view_ref(j)?,
            sort: j.get("sort").and_then(J::as_array).ok_or("sort list missing")?.iter().map(prop_dir).collect::<Result<_, _>>()?,
        },
        "groupBy" => EditOp::GroupBy {
            view: view_ref(j)?,
            group: match j.get("group") { None | Some(J::Null) => None, Some(g) => Some(prop_dir(g)?) },
        },
        "hideColumn" => EditOp::HideColumn { view: view_ref(j)?, id: req_str(j, "id")? },
        "addColumn" => EditOp::AddColumn { view: view_ref(j)?, id: req_str(j, "id")? },
        "moveColumn" => EditOp::MoveColumn { view: view_ref(j)?, id: req_str(j, "id")?, to: j.get("to").and_then(J::as_u64).ok_or("to missing")? as usize },
        "limit" => EditOp::Limit {
            view: view_ref(j)?,
            limit: match j.get("limit") {
                None | Some(J::Null) => None,
                Some(n) => Some(n.as_u64().filter(|n| *n >= 1).ok_or("limit is a whole number ≥ 1")?),
            },
        },
        "summary" => EditOp::Summary { view: view_ref(j)?, col: req_str(j, "col")?, summary: opt_str(j, "summary")? },
        "viewKey" => EditOp::ViewKey {
            view: view_ref(j)?,
            key: req_str(j, "key")?,
            value: match j.get("value") { None | Some(J::Null) => None, Some(v) => Some(json_v(v)) },
        },
        // Kanban column drag / Add column (SEM-29, Q-KB-3): `key` / `before` /
        // `shown` entries are group keys (string, null = None); `before` absent = end
        "moveGroup" => EditOp::MoveGroup {
            view: view_ref(j)?,
            key: group_key(j.get("key"))?,
            before: match j.get("before") { None => None, Some(b) => Some(group_key(Some(b))?) },
            shown: group_keys(j)?,
        },
        "addGroup" => EditOp::AddGroup { view: view_ref(j)?, key: group_key(j.get("key"))?, shown: group_keys(j)? },
        "renameView" => EditOp::RenameView { view: view_ref(j)?, name: req_str(j, "name")? },
        "addView" => EditOp::AddView { kind: req_str(j, "type")?, name: req_str(j, "name")? },
        "removeView" => EditOp::RemoveView { view: view_ref(j)? },
        "duplicateView" => EditOp::DuplicateView { view: view_ref(j)?, name: req_str(j, "name")? },
        "formula" => EditOp::Formula { name: req_str(j, "name")?, expr: opt_str(j, "expr")? },
        "renameFormula" => EditOp::RenameFormula { from: req_str(j, "from")?, to: req_str(j, "to")? },
        "property" => EditOp::Property {
            id: req_str(j, "id")?,
            key: req_str(j, "key")?,
            value: match j.get("value") { None | Some(J::Null) => None, Some(v) => Some(json_v(v)) },
        },
        "filters" => {
            let scope = match j.get("scope").and_then(J::as_str).unwrap_or("global") {
                "global" => Scope::Global,
                "view" => Scope::View(view_ref(j)?),
                s => return Err(format!("bad filter scope {s}")),
            };
            let value = match (j.get("tree"), j.get("value")) {
                (Some(tree), _) => filterui::to_v(&json_filters(tree, t)?, &|p| t.ty(p)).map_err(|e| match e {
                    filterui::RowError::Invalid(m) => m,
                    filterui::RowError::Incomplete => "incomplete filter row".into(),
                })?,
                (None, Some(J::Null)) | (None, None) => None,
                (None, Some(v)) => Some(json_v(v)),
            };
            EditOp::Filters { scope, value }
        }
        k => return Err(format!("unknown op {k}")),
    })
}

/* ---------- bases_edit ---------- */

fn handle_path(handle: u64) -> Result<super::Src, String> {
    super::lock().handles.get(&handle).map(|o| super::Src { rel: o.path.clone(), fence: o.fence }).ok_or_else(|| "base handle closed".to_string())
}

/// what one bases_edit did (bytes = 0: nothing written)
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Written(usize),
    Unchanged,
    /// D-3 notice text: the change stays in the open view only
    Refused(String),
    /// the target is gone (view removed / renamed outside): op dropped
    Dropped(String),
    /// the file does not parse right now: nothing written
    Parse(String),
}

/// apply `ops` to the current bytes of `rel` and write the result (atomic)
pub fn write_ops(root: &Path, rel: &str, ops: &[EditOp]) -> Result<Outcome, String> {
    write_src(root, &super::Src { rel: rel.to_string(), fence: None }, ops)
}

/// apply `ops` to the base of `src` and write the file (atomic). A fence
/// source edits only that fence's inner lines (FMT-43, write::apply_fence):
/// the rest of the note stays byte-identical.
pub fn write_src(root: &Path, src: &super::Src, ops: &[EditOp]) -> Result<Outcome, String> {
    let (rel, p) = (src.rel.as_str(), Path::new(&src.rel));
    let max = if src.fence.is_some() { super::NOTE_MAX } else { super::BASE_MAX };
    for _ in 0..RETRIES {
        let before = vaultfs::read(root, p, max).map_err(|e| format!("Unable to read your base file: {e}"))?;
        // a lossy decode would rewrite the invalid bytes: never write over them
        let Ok(text) = std::str::from_utf8(&before) else { return Ok(Outcome::Refused("the base is not valid UTF-8".into())) };
        let applied = match src.fence {
            None => write::apply(text, ops),
            Some(n) => write::apply_fence(text, n, ops),
        };
        let out = match applied {
            Ok(o) => o,
            Err(WriteError::Refused(m)) => return Ok(Outcome::Refused(m)),
            Err(WriteError::Dropped(m)) => return Ok(Outcome::Dropped(m)),
            Err(WriteError::Parse(e)) => return Ok(Outcome::Parse(e.banner)),
        };
        if out.as_bytes() == before.as_slice() {
            return Ok(Outcome::Unchanged);
        }
        // read-before-write (D-5): the bytes we computed from must still be the file's
        let now = vaultfs::read(root, p, max).map_err(|e| format!("Unable to read your base file: {e}"))?;
        if now != before {
            continue;
        }
        vaultfs::write_atomic(root, p, out.as_bytes()).map_err(|e| vaultfs::plugin_err("write", rel, &e))?;
        return Ok(Outcome::Written(out.len()));
    }
    Err("the base keeps changing on disk; try again".into())
}

/// bases_edit(handle, op): `op` is one op object or a list of them (applied
/// in order, one write). Answers {bytesWritten, refused, dropped, error, def}
/// where def is the re-read definition (same shape as bases_open).
pub fn edit(root: &Path, handle: u64, op: &J) -> Result<J, String> {
    let src = handle_path(handle)?;
    let t = Types::of(root);
    let list: Vec<&J> = match op { J::Array(a) => a.iter().collect(), o => vec![o] };
    let ops = list.into_iter().map(|o| decode(o, &t)).collect::<Result<Vec<_>, _>>()?;
    let o = write_src(root, &src, &ops)?;
    let def = super::open_at(root, src, Some(handle))?;
    let (n, refused, dropped, error) = match o {
        Outcome::Written(n) => (n, None, None, None),
        Outcome::Unchanged => (0, None, None, None),
        Outcome::Refused(m) => (0, Some(m), None, None),
        Outcome::Dropped(m) => (0, None, Some(m), None),
        Outcome::Parse(m) => (0, None, None, Some(m)),
    };
    Ok(json!({"bytesWritten": n, "refused": refused, "dropped": dropped, "error": error, "def": def}))
}

/* ---------- bases_filter_rows ---------- */

/// the base's current bytes as a tree, with the default view a base without views shows (#750): the toolbar menus and
/// New work on the view on screen, also when the file does not hold it yet
fn current_doc(root: &Path, src: &super::Src) -> Result<V, String> {
    let mut doc = semantic(&src.read(root)?)?;
    write::with_default_view(&mut doc);
    Ok(doc)
}

fn view_doc(doc: &V, index: usize) -> Option<&V> {
    match doc.get("views") { Some(V::Seq(v)) => v.get(index), _ => None }
}

/// the filter editor's model of the base's current bytes: All views + the
/// view at `index` (null when it does not exist), plus the operator menus
/// a picker id as a row id: `note.<k>` -> filterui::note_id(k), others as they are
fn row_prop(p: &str) -> String {
    match p.strip_prefix("note.") { Some(k) => filterui::note_id(k), None => p.to_string() }
}

/// the filter editor's `</>` toggle (BASES-UI-11): a structured row as its expression (raw row), or a raw
/// expression back as a structured row when it maps (else it stays raw). Nothing is written.
pub fn filter_convert(root: &Path, item: &J) -> Result<J, String> {
    let t = Types::of(root);
    match json_item(item, &t)? {
        Item::Row(r) => {
            let expr = match filterui::expr_of(&r) {
                Ok(e) => e,
                Err(filterui::RowError::Incomplete) => String::new(),
                Err(filterui::RowError::Invalid(m)) => return Err(m),
            };
            Ok(json!({"t": "raw", "expr": expr, "prop": r.prop}))
        }
        Item::Raw { expr, prop } => {
            let ty = |p: &str| t.ty(p);
            Ok(match filterui::row_of(&expr, &ty) {
                i @ Item::Row(_) => item_json(&i, &t),
                _ => json!({"t": "raw", "expr": expr, "prop": prop}),
            })
        }
        i => Ok(item_json(&i, &t)),
    }
}

/// the formula editor's validity line (BASES-UI-42): parses only, never evaluates. Empty = valid (stock
/// shows `Valid formula` under the empty editor, run10-ui).
pub fn formula_check(expr: &str) -> J {
    if expr.trim().is_empty() {
        return json!({"ok": true, "empty": true});
    }
    match opensidian_lib::bases::expr::parse::parse(expr) {
        Ok(_) => json!({"ok": true, "empty": false}),
        Err(e) => json!({"ok": false, "empty": false, "error": e.msg, "pos": e.pos}),
    }
}

pub fn filter_rows(root: &Path, handle: u64, index: usize) -> Result<J, String> {
    let rel = handle_path(handle)?;
    let doc = current_doc(root, &rel)?;
    let t = Types::of(root);
    let ty = |p: &str| t.ty(p);
    let view = view_doc(&doc, index).map(|v| filters_json(&from_v(v.get("filters"), &ty), &t));
    Ok(json!({
        "global": filters_json(&from_v(doc.get("filters"), &ty), &t),
        "view": view,
        "viewName": view_doc(&doc, index).and_then(|v| v.get("name")).and_then(V::as_str),
        "menus": menus(),
    }))
}

/* ---------- bases_csv ---------- */

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() }
}

fn tsv_field(s: &str) -> String { s.replace(['\t', '\n', '\r'], " ") }

/// header + data rows of a rendered view as CSV (`\n` line ends) or TSV
pub fn table_text(headers: &[String], rows: &[&Vec<String>], tsv: bool) -> String {
    let line = |cells: &[String]| -> String {
        if tsv { cells.iter().map(|c| tsv_field(c)).collect::<Vec<_>>().join("\t") } else { cells.iter().map(|c| csv_field(c)).collect::<Vec<_>>().join(",") }
    };
    let mut out = line(headers);
    out.push('\n');
    for r in rows {
        out.push_str(&line(r));
        out.push('\n');
    }
    out
}

/// bases_csv: the rows of the view as the query shows them (search applied)
pub fn csv(root: &Path, a: &super::Ask, tsv: bool) -> Result<J, String> {
    let q = super::query(root, &super::Ask { from: 0, to: 0, ..*a })?;
    if !q["error"].is_null() {
        return Err(q["error"]["banner"].as_str().unwrap_or("query failed").to_string());
    }
    let st = super::lock();
    let o = st.handles.get(&a.handle).ok_or("base handle closed")?;
    let (_, r, keep) = o.cache.as_ref().ok_or("no result")?;
    let rows: Vec<&Vec<String>> = keep.iter().filter_map(|&i| match &r.lines[i] { Line::Row(_, c) => Some(c), _ => None }).collect();
    let base = o.path.rsplit('/').next().unwrap_or("").trim_end_matches(".base").to_string();
    Ok(json!({"text": table_text(&r.headers, &rows, tsv), "rows": rows.len(), "view": q["view"], "base": base}))
}

/* ---------- bases_view_conf ---------- */

/// file.* ids the properties picker offers, in stock's list order (ui-b17)
pub const FILE_IDS: [&str; 13] = [
    "file.name", "file.backlinks", "file.basename", "file.ctime", "file.embeds", "file.ext", "file.folder",
    "file.fullname", "file.links", "file.mtime", "file.path", "file.size", "file.tags",
];

/// bases_view_conf: what the toolbar menus show for the view `view` (None =
/// the first): the file's semantic tree (`doc`, raw JSON of the YAML: sort,
/// groupBy, groupOrder, order, limit, formulas…), the view index, every
/// property the pickers offer {id, name, type} (file.*, then the vault's
/// note keys, then formulas) and — when the view groups — its groups over
/// the filtered rows without groupOrder / limit {label, key, count}
/// (BASES-UI-55 Manual; key = the label, null for None). Reads only.
pub fn conf(root: &Path, handle: u64, view: Option<&str>, tz: &str, now_ms: f64) -> Result<J, String> {
    let rel = handle_path(handle)?;
    let doc = current_doc(root, &rel)?;
    let t = Types::of(root);
    let (def, ix, keys, groups) = {
        let mut st = super::lock();
        let super::State { snaps, handles, gen: counter, .. } = &mut *st;
        if !snaps.contains_key(root) {
            if snaps.len() >= super::SNAPS_MAX {
                snaps.clear();
            }
            snaps.insert(root.to_path_buf(), super::Snapshot::default());
        }
        let snap = snaps.get_mut(root).unwrap();
        snap.refresh_if_moved(root, counter);   // menus open rarely: always the current vault
        let o = handles.get(&handle).ok_or("base handle closed")?;
        let def = match &o.def {
            Ok(d) => d.clone(),
            Err(e) => return Ok(json!({"error": {"banner": e.banner, "line": e.line, "col": e.col}})),
        };
        if def.views.is_empty() {
            return Ok(json!({"error": {"banner": "No views", "line": 1, "col": 1}}));
        }
        let ix = view.and_then(|n| def.views.iter().position(|v| v.name == n)).unwrap_or(0);
        let mut all = def.clone();
        all.views[ix].group_order = None;
        all.views[ix].limit = None;
        let grouped = all.views[ix].group_by.is_some();
        let (keys, groups) = super::with_table(root, snap, tz, now_ms, |tb| {
            let groups = if grouped { run_view(tb, &all, ix, Some(&rel.rel), DateStyle::Locale).ok().map(|r| group_counts(&r)) } else { None };
            (tb.prop_keys(), groups)
        });
        (def, ix, keys, groups)
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut props = Vec::new();
    let mut push = |id: String| {
        if seen.insert(id.clone()) {
            let name = header_of(&def, &id);
            props.push(json!({"id": id, "name": name, "type": ptype_name(t.full(&id))}));
        }
    };
    for id in FILE_IDS { push(id.to_string()); }
    for k in keys { push(format!("note.{k}")); }
    for (f, _) in &def.formulas { push(format!("formula.{f}")); }
    Ok(json!({
        "doc": v_json(&doc),
        "viewIx": ix,
        "view": def.views[ix].name,
        "props": props,
        "groups": groups,
        "error": J::Null,
    }))
}

/// bases_summary_preview (BASES-FMT-38 / UI-19): the Summarize… list of
/// column `col` (as written in the view's `order`) of view `view` (None =
/// the first) with each applicable built-in's live value over the view's
/// rows: {items: [{name, value}], error}. Reads only.
pub fn summary_preview(root: &Path, handle: u64, view: Option<&str>, col: &str, tz: &str, now_ms: f64) -> Result<J, String> {
    let rel = handle_path(handle)?;
    let mut st = super::lock();
    let super::State { snaps, handles, gen: counter, .. } = &mut *st;
    if !snaps.contains_key(root) {
        if snaps.len() >= super::SNAPS_MAX {
            snaps.clear();
        }
        snaps.insert(root.to_path_buf(), super::Snapshot::default());
    }
    let snap = snaps.get_mut(root).unwrap();
    snap.refresh_if_moved(root, counter);
    let o = handles.get(&handle).ok_or("base handle closed")?;
    let def = match &o.def {
        Ok(d) => d.clone(),
        Err(e) => return Ok(json!({"items": [], "error": e.banner})),
    };
    let ix = view.and_then(|n| def.views.iter().position(|v| v.name == n)).unwrap_or(0);
    let r = super::with_table(root, snap, tz, now_ms, |tb| summary_previews(tb, &def, ix, Some(&rel.rel), col));
    Ok(match r {
        Ok(items) => json!({"items": items.into_iter().map(|(n, v)| json!({"name": n, "value": v})).collect::<Vec<_>>(), "error": J::Null}),
        Err(e) => json!({"items": [], "error": e}),
    })
}

/// Manual group rows: one per group heading of `r` with its row count
fn group_counts(r: &Rendered) -> Vec<J> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for l in &r.lines {
        match l {
            Line::Group(g) => out.push((g.split_once(" = ").map(|(_, v)| v).unwrap_or(g).to_string(), 0)),
            Line::Row(..) => { if let Some(last) = out.last_mut() { last.1 += 1; } }
            Line::Summary(_) => {}
        }
    }
    out.into_iter().map(|(label, n)| {
        let key = if label == "None" { J::Null } else { json!(label) };
        json!({"label": label, "key": key, "count": n})
    }).collect()
}

/* ---------- D-6 new item ---------- */

/// conjuncts of a filter tree: the root `and` (or bare string) and the
/// `and` groups inside it — never anything under `or` / `not`
fn conjuncts<'a>(g: &'a Group, out: &mut Vec<&'a Item>) {
    if g.conj != Conj::And {
        return;
    }
    for i in &g.items {
        match i {
            Item::Group(s) => conjuncts(s, out),
            i => out.push(i),
        }
    }
}

/// YAML-1.1 words / ints another reader would not keep as strings (D-4 rule)
fn yaml11_unsafe(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    matches!(l.as_str(), "yes" | "no" | "on" | "off" | "y" | "n") || (s.contains('_') && s.chars().all(|c| c.is_ascii_digit() || c == '_'))
}

fn scalar_yaml(s: &str) -> String { if yaml11_unsafe(s) { format!("\"{s}\"") } else { yaml_str(s) } }

/// the note key a row's property id writes (None: not a note property)
fn note_key(id: &str) -> Option<&str> {
    if id.starts_with("file.") || id == "file" || id.starts_with("formula.") || id.starts_with("this.") {
        return None;
    }
    Some(id.strip_prefix("note.").unwrap_or(id))
}

/// where New puts the note and what it pre-fills: (folder, frontmatter text)
pub fn plan(doc: &V, index: usize, t: &Types) -> (Option<String>, String) {
    let ty = |p: &str| t.ty(p);
    let trees = [Some(doc.get("filters")), view_doc(doc, index).map(|v| v.get("filters"))];
    let mut folder = None;
    let mut fm: Vec<(String, String)> = Vec::new();
    for f in trees.into_iter().flatten() {
        let f = from_v(f, &ty);
        let mut items = Vec::new();
        conjuncts(&f.root, &mut items);
        for i in items {
            let Item::Row(r) = i else { continue };
            match (r.op, &r.value) {
                (Op::InFolder, Value::Str(s)) if r.prop == "file" => {
                    if folder.is_none() {
                        folder = Some(s.trim_matches('/').to_string());
                    }
                }
                (Op::Is | Op::Eq | Op::On | Op::IsExactly, v) => {
                    let Some(k) = note_key(&r.prop) else { continue };
                    let list = t.full(&r.prop) == PType::List;
                    let text = match v {
                        Value::Str(s) if list => format!("\n  - {}", scalar_yaml(s)),
                        Value::Strs(xs) if !xs.is_empty() => xs.iter().map(|s| format!("\n  - {}", scalar_yaml(s))).collect(),
                        Value::Str(s) => format!(" {}", scalar_yaml(s)),
                        Value::Num(x) if x.is_finite() => format!(" {}", fmt_num(*x)),
                        Value::Bool(b) => format!(" {b}"),
                        _ => continue,
                    };
                    let k = if yaml11_unsafe(k) { format!("\"{k}\"") } else { yaml_str(k) };
                    fm.retain(|(a, _)| *a != k);
                    fm.push((k, text));
                }
                _ => {}
            }
        }
    }
    let text = if fm.is_empty() { String::new() } else { format!("---\n{}---\n", fm.iter().map(|(k, v)| format!("{k}:{v}\n")).collect::<String>()) };
    (folder, text)
}

/// a column value (typed JSON) as the text after `key:` (None: not writable)
fn value_yaml(v: &J) -> Option<String> {
    Some(match v {
        J::String(s) => format!(" {}", scalar_yaml(s)),
        J::Number(x) => format!(" {}", x.as_f64().filter(|x| x.is_finite()).map(fmt_num)?),
        J::Bool(b) => format!(" {b}"),
        J::Array(xs) if !xs.is_empty() => xs.iter().map(|x| value_yaml(x).map(|t| format!("\n  -{t}"))).collect::<Option<String>>()?,
        _ => return None,
    })
}

/// BASES-SEM-30 Kanban column create: `---` + one empty key per note property in
/// the view's `order` + the groupBy property set to the column value + `---`
/// (`title:` / `priority:` / `status: doing`). The None column (null) and a derived
/// groupBy (formula / file.*) set no value. `file.folder` columns create in the
/// column's folder. Returns (folder override, content).
pub fn column_plan(doc: &V, index: usize, column: &J) -> (Option<String>, String) {
    let view = view_doc(doc, index);
    let gb = view.and_then(|v| v.get("groupBy")).and_then(|g| match g {
        V::Str(s) => Some(s.trim().to_string()),
        V::Map(_) => match g.get("property") { Some(V::Str(s)) => Some(s.trim().to_string()), _ => None },
        _ => None,
    });
    let folder = match (gb.as_deref(), column) {
        (Some("file.folder"), J::String(s)) => Some(s.trim_matches('/').to_string()),
        _ => None,
    };
    let gkey = gb.as_deref().and_then(note_key).map(str::to_string);
    let qk = |k: &str| if yaml11_unsafe(k) { format!("\"{k}\"") } else { yaml_str(k) };
    let mut fm: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    if let Some(V::Seq(order)) = view.and_then(|v| v.get("order")) {
        for p in order {
            let V::Str(p) = p else { continue };
            let Some(k) = note_key(p.trim()) else { continue };
            if gkey.as_deref() == Some(k) || seen.iter().any(|s| s == k) { continue; }
            seen.push(k.to_string());
            fm.push(format!("{}:\n", qk(k)));
        }
    }
    if let (Some(k), Some(t)) = (gkey.as_deref(), value_yaml(column)) {
        fm.push(format!("{}:{t}\n", qk(k)));
    }
    let text = if fm.is_empty() { String::new() } else { format!("---\n{}---\n", fm.concat()) };
    (folder, text)
}

fn folder_ok(dir: &str) -> bool {
    dir.is_empty() || !dir.split('/').any(|s| s.is_empty() || s == "." || s == ".." || s.starts_with('.') || s.contains(['\\', '\0']))
}

/// bases_new_item without `name`: the popover's plan {folder, content};
/// with `name`: create `<folder>/<name>.md` (O_EXCL) and answer {path}.
/// `fallback` = the default new-note folder (used without a file.inFolder conjunct).
/// `column` (Kanban column create, SEM-30): `{"v": <column value>}` — the folder is
/// the same as New's (file.inFolder, else `fallback`; a file.folder column: its folder),
/// the content is `column_plan`'s.
pub fn new_item(root: &Path, handle: u64, index: usize, name: Option<&str>, fallback: &str, column: Option<&J>) -> Result<J, String> {
    let rel = handle_path(handle)?;
    let doc = current_doc(root, &rel)?;
    let (folder, content) = plan(&doc, index, &Types::of(root));
    let (folder, content) = match column {
        None => (folder, content),
        Some(c) => {
            let (cf, text) = column_plan(&doc, index, c.get("v").unwrap_or(&J::Null));
            (cf.or(folder), text)
        }
    };
    let dir = folder.unwrap_or_else(|| fallback.trim_matches('/').to_string());
    if !folder_ok(&dir) {
        return Err(format!("not a vault folder: {dir}"));
    }
    let Some(name) = name else { return Ok(json!({"folder": dir, "content": content})) };
    let n = name.trim();
    let n = n.strip_suffix(".md").unwrap_or(n);
    if n.is_empty() || n.starts_with('.') || n.contains(['/', '\\', '\0']) || n.chars().any(char::is_control) {
        return Err(format!("not a note name: {name}"));
    }
    let p = if dir.is_empty() { format!("{n}.md") } else { format!("{dir}/{n}.md") };
    let v = vaultfs::Vault::open(root).map_err(|e| e.to_string())?;
    let mut f = v.create_new(Path::new(&p), true).map_err(|e| vaultfs::plugin_err("create", &p, &e))?;
    use std::io::Write;
    f.write_all(content.as_bytes()).map_err(|e| vaultfs::plugin_err("write", &p, &e))?;
    Ok(json!({"path": p, "bytes": content.len()}))
}

#[cfg(test)]
mod tests;
