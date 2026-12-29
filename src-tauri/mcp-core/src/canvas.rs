// SPDX-License-Identifier: GPL-3.0-or-later
//! JSON Canvas 1.0 for agents (design §12.3 item 8, §12.4 item 15,
//! research/mcp-editor/canvas.md).
//!
//! - **Round trip.** [`Canvas::parse`] keeps every node and edge as a JSON
//!   map (serde_json `preserve_order`), so unknown keys and key order
//!   survive, and remembers the exact source bytes of each array element.
//!   [`Canvas::to_text`] returns the original text unchanged when nothing
//!   changed; otherwise it splices only the `nodes` / `edges` arrays that
//!   changed and reuses the original bytes of every untouched element.
//!   Changed and new elements are written on one line, as Obsidian does.
//!   Array order (z-order) is kept; new nodes go on top.
//! - **Reading.** [`Canvas::read`] gives the `outline` view (id, type, a
//!   rounded box relative to a returned origin, the first ~80 code points
//!   of text or the file path / URL / group label, edges, and the
//!   innermost group computed by containment, since JSON Canvas has no
//!   parent field) or the `full` raw maps. A `region` limits the nodes;
//!   what lies outside comes back as clusters `{bounds, count}`.
//! - **Ops.** [`CanvasOp`] is the flat op of `canvas_propose` /
//!   `canvas_edit`. Each op is validated against the canvas as it is when
//!   the op runs; [`Canvas::apply_ops`] is all-or-nothing and
//!   [`Canvas::check_ops`] re-checks ops one by one (a proposal whose base
//!   changed marks only the broken ops as conflict).
//! - **Placement.** The server owns geometry: new or moved cards are put
//!   next to an existing node (`near` + `side`) in free space on a 20 px
//!   grid, never overlapping another node. If `near` sits inside a group
//!   the card is placed inside it and the group grows; grown groups and
//!   the nodes they newly contain are reported.

use std::collections::{BTreeMap, HashSet};
use std::fmt;

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::hunks::content_hash;
use crate::paths::VaultPath;

/// Code points of text shown per node in the outline.
pub const PREVIEW_CHARS: usize = 80;
/// Free space kept between a placed card and its neighbours.
pub const GAP: i64 = 40;
/// Placement grid.
pub const STEP: i64 = 20;
/// Padding between a group's border and a card placed into it.
pub const GROUP_PAD: i64 = 20;
/// Cell size used to cluster nodes outside the requested region.
pub const CLUSTER_CELL: i64 = 1200;
/// Largest width / height an op may set.
pub const MAX_SIZE: i64 = 100_000;
/// Largest text an op may put on a card, in code points.
pub const MAX_TEXT: usize = 100_000;
/// Ops one `canvas_propose` / `canvas_edit` call may carry.
pub const OPS_MAX: usize = 256;
/// Nodes and edges of a canvas the agent tools read or change; a bigger
/// canvas is refused with an error (the user still edits it in the app).
pub const NODES_MAX: usize = 4096;
pub const EDGES_MAX: usize = 8192;
/// Search rings around the anchor before falling back to free space
/// below everything.
const MAX_RINGS: i64 = 60;

// ---- geometry ---------------------------------------------------------------

/// An integer box in canvas coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

impl Rect {
    pub fn new(x: i64, y: i64, w: i64, h: i64) -> Rect {
        Rect { x, y, w, h }
    }

    pub fn right(&self) -> i64 {
        self.x + self.w
    }

    pub fn bottom(&self) -> i64 {
        self.y + self.h
    }

    /// Interiors intersect. Boxes that only touch do not overlap.
    pub fn overlaps(&self, o: &Rect) -> bool {
        self.x < o.right() && o.x < self.right() && self.y < o.bottom() && o.y < self.bottom()
    }

    /// `o` lies completely inside `self` (borders may coincide).
    pub fn contains(&self, o: &Rect) -> bool {
        o.x >= self.x && o.y >= self.y && o.right() <= self.right() && o.bottom() <= self.bottom()
    }

    pub fn union(&self, o: &Rect) -> Rect {
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        Rect::new(x, y, self.right().max(o.right()) - x, self.bottom().max(o.bottom()) - y)
    }

    pub fn inflate(&self, m: i64) -> Rect {
        Rect::new(self.x - m, self.y - m, self.w + 2 * m, self.h + 2 * m)
    }

    pub fn area(&self) -> i64 {
        self.w.saturating_mul(self.h)
    }

    fn center2(&self) -> (i64, i64) {
        (2 * self.x + self.w, 2 * self.y + self.h)
    }

    /// `{x, y, w, h}` relative to `origin`.
    pub fn to_json(&self, origin: (i64, i64)) -> Value {
        json!({ "x": self.x - origin.0, "y": self.y - origin.1, "w": self.w, "h": self.h })
    }
}

// ---- errors -----------------------------------------------------------------

/// The canvas file cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanvasError {
    Json(String),
    NotObject,
    NotArray(&'static str),
    BadNode { index: usize, reason: String },
    BadEdge { index: usize, reason: String },
    BadQuery(String),
    /// More nodes or edges than the agent tools handle.
    TooLarge { what: &'static str, count: usize, max: usize },
}

impl fmt::Display for CanvasError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CanvasError::Json(e) => write!(f, "canvas is not valid JSON: {e}"),
            CanvasError::NotObject => write!(f, "canvas must be a JSON object"),
            CanvasError::NotArray(k) => write!(f, "canvas `{k}` must be an array of objects"),
            CanvasError::BadNode { index, reason } => write!(f, "node {index}: {reason}"),
            CanvasError::BadEdge { index, reason } => write!(f, "edge {index}: {reason}"),
            CanvasError::BadQuery(e) => write!(f, "{e}"),
            CanvasError::TooLarge { what, count, max } => {
                write!(f, "canvas has {count} {what}; agent tools handle at most {max}")
            }
        }
    }
}

impl std::error::Error for CanvasError {}

/// An op that cannot be applied; `index` is its position in `ops`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpError {
    pub index: usize,
    pub message: String,
}

impl fmt::Display for OpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "op {}: {}", self.index, self.message)
    }
}

impl std::error::Error for OpError {}

// ---- the canvas -------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct Item {
    map: Map<String, Value>,
    /// Exact source bytes while the element is untouched.
    raw: Option<String>,
}

/// Where an array sits in the source and how its elements are separated.
#[derive(Debug, Clone, PartialEq)]
struct ArraySpan {
    start: usize,
    end: usize,
    lead: String,
    sep: String,
    tail: String,
}

impl ArraySpan {
    fn from_elems(text: &str, start: usize, end: usize, elems: &[(usize, usize)]) -> ArraySpan {
        let (lead, sep, tail) = match elems {
            [] => ("\n\t\t".to_string(), ",\n\t\t".to_string(), "\n\t".to_string()),
            [one] => (
                text[start + 1..one.0].to_string(),
                format!(",{}", &text[start + 1..one.0]),
                text[one.1..end - 1].to_string(),
            ),
            [first, second, ..] => (
                text[start + 1..first.0].to_string(),
                text[first.1..second.0].to_string(),
                text[elems[elems.len() - 1].1..end - 1].to_string(),
            ),
        };
        ArraySpan { start, end, lead, sep, tail }
    }
}

/// A parsed JSON Canvas that writes itself back with minimal changes.
#[derive(Debug, Clone)]
pub struct Canvas {
    text: String,
    top: Map<String, Value>,
    nodes: Vec<Item>,
    edges: Vec<Item>,
    nodes_span: Option<ArraySpan>,
    edges_span: Option<ArraySpan>,
    nodes_dirty: bool,
    edges_dirty: bool,
}

/// One node as the geometry code sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeInfo {
    pub id: String,
    pub kind: String,
    pub rect: Rect,
}

fn num(map: &Map<String, Value>, key: &str) -> Option<f64> {
    map.get(key).and_then(Value::as_f64).filter(|v| v.is_finite())
}

fn s<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key).and_then(Value::as_str)
}

fn node_rect(map: &Map<String, Value>) -> Rect {
    let r = |k| num(map, k).unwrap_or(0.0).round() as i64;
    Rect::new(r("x"), r("y"), r("width"), r("height"))
}

fn check_node(map: &Map<String, Value>) -> Result<(), String> {
    match s(map, "id") {
        Some(id) if !id.is_empty() => {}
        _ => return Err("missing string `id`".into()),
    }
    if s(map, "type").is_none() {
        return Err("missing string `type`".into());
    }
    for k in ["x", "y", "width", "height"] {
        match num(map, k) {
            Some(v) if v.abs() < 1e15 => {}
            _ => return Err(format!("`{k}` must be a finite number")),
        }
    }
    Ok(())
}

fn check_edge(map: &Map<String, Value>) -> Result<(), String> {
    for k in ["id", "fromNode", "toNode"] {
        match s(map, k) {
            Some(v) if !v.is_empty() => {}
            _ => return Err(format!("missing string `{k}`")),
        }
    }
    Ok(())
}

impl Canvas {
    /// Parse a `.canvas` file. A leading BOM is kept.
    pub fn parse(text: &str) -> Result<Canvas, CanvasError> {
        let off = if text.starts_with('\u{feff}') { 3 } else { 0 };
        let value: Value = serde_json::from_str(&text[off..]).map_err(|e| CanvasError::Json(e.to_string()))?;
        let Value::Object(top) = value else {
            return Err(CanvasError::NotObject);
        };
        let take = |key: &'static str| -> Result<Vec<Map<String, Value>>, CanvasError> {
            match top.get(key) {
                None => Ok(Vec::new()),
                Some(Value::Array(a)) => a
                    .iter()
                    .map(|v| v.as_object().cloned().ok_or(CanvasError::NotArray(key)))
                    .collect(),
                Some(_) => Err(CanvasError::NotArray(key)),
            }
        };
        let node_maps = take("nodes")?;
        let edge_maps = take("edges")?;
        if node_maps.len() > NODES_MAX {
            return Err(CanvasError::TooLarge { what: "nodes", count: node_maps.len(), max: NODES_MAX });
        }
        if edge_maps.len() > EDGES_MAX {
            return Err(CanvasError::TooLarge { what: "edges", count: edge_maps.len(), max: EDGES_MAX });
        }
        for (index, m) in node_maps.iter().enumerate() {
            check_node(m).map_err(|reason| CanvasError::BadNode { index, reason })?;
        }
        for (index, m) in edge_maps.iter().enumerate() {
            check_edge(m).map_err(|reason| CanvasError::BadEdge { index, reason })?;
        }
        let layout = scan::top_arrays(text.as_bytes(), off);
        let attach = |maps: Vec<Map<String, Value>>, key: &str| -> (Vec<Item>, Option<ArraySpan>) {
            let span = layout.as_ref().and_then(|l| l.get(key)).filter(|(_, _, el)| el.len() == maps.len());
            match span {
                Some((start, end, elems)) => (
                    maps.into_iter()
                        .zip(elems)
                        .map(|(map, &(a, b))| Item { map, raw: Some(text[a..b].to_string()) })
                        .collect(),
                    Some(ArraySpan::from_elems(text, *start, *end, elems)),
                ),
                None => (maps.into_iter().map(|map| Item { map, raw: None }).collect(), None),
            }
        };
        let (nodes, nodes_span) = attach(node_maps, "nodes");
        let (edges, edges_span) = attach(edge_maps, "edges");
        Ok(Canvas {
            text: text.to_string(),
            top,
            nodes,
            edges,
            nodes_span,
            edges_span,
            nodes_dirty: false,
            edges_dirty: false,
        })
    }

    /// The file text: the original bytes where nothing changed.
    pub fn to_text(&self) -> String {
        if !self.nodes_dirty && !self.edges_dirty {
            return self.text.clone();
        }
        let need_fresh = (self.nodes_dirty && self.nodes_span.is_none())
            || (self.edges_dirty && self.edges_span.is_none());
        if need_fresh {
            return self.fresh_text();
        }
        let mut parts: Vec<(&ArraySpan, &[Item])> = Vec::new();
        if self.nodes_dirty {
            parts.push((self.nodes_span.as_ref().unwrap(), &self.nodes));
        }
        if self.edges_dirty {
            parts.push((self.edges_span.as_ref().unwrap(), &self.edges));
        }
        parts.sort_by_key(|(sp, _)| std::cmp::Reverse(sp.start));
        let mut out = self.text.clone();
        for (span, items) in parts {
            out.replace_range(span.start..span.end, &render_array(items, &span.lead, &span.sep, &span.tail));
        }
        out
    }

    /// Whole-file rewrite in Obsidian's layout, keeping top-level key order.
    fn fresh_text(&self) -> String {
        let mut entries: Vec<String> = Vec::new();
        let mut seen_nodes = false;
        let mut seen_edges = false;
        let arr = |items: &[Item]| render_array(items, "\n\t\t", ",\n\t\t", "\n\t");
        for (k, v) in &self.top {
            let key = serde_json::to_string(k).unwrap_or_default();
            let val = match k.as_str() {
                "nodes" => {
                    seen_nodes = true;
                    arr(&self.nodes)
                }
                "edges" => {
                    seen_edges = true;
                    arr(&self.edges)
                }
                _ => serde_json::to_string(v).unwrap_or_default(),
            };
            entries.push(format!("\t{key}:{val}"));
        }
        if !seen_nodes {
            entries.push(format!("\t\"nodes\":{}", arr(&self.nodes)));
        }
        if !seen_edges {
            entries.push(format!("\t\"edges\":{}", arr(&self.edges)));
        }
        let bom = if self.text.starts_with('\u{feff}') { "\u{feff}" } else { "" };
        format!("{bom}{{\n{}\n}}", entries.join(",\n"))
    }

    /// sha256 hex of [`Canvas::to_text`].
    pub fn content_hash(&self) -> String {
        content_hash(&self.to_text())
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    pub fn nodes(&self) -> Vec<NodeInfo> {
        self.nodes
            .iter()
            .map(|it| NodeInfo {
                id: s(&it.map, "id").unwrap_or_default().to_string(),
                kind: s(&it.map, "type").unwrap_or_default().to_string(),
                rect: node_rect(&it.map),
            })
            .collect()
    }

    /// Raw map of a node, if the id is unique.
    pub fn node(&self, id: &str) -> Option<&Map<String, Value>> {
        self.find_node(id).ok().map(|i| &self.nodes[i].map)
    }

    /// Raw map of an edge, if the id is unique.
    pub fn edge(&self, id: &str) -> Option<&Map<String, Value>> {
        self.find_edge(id).ok().map(|i| &self.edges[i].map)
    }

    fn find_node(&self, id: &str) -> Result<usize, String> {
        let hits: Vec<usize> = (0..self.nodes.len()).filter(|&i| s(&self.nodes[i].map, "id") == Some(id)).collect();
        match hits.as_slice() {
            [i] => Ok(*i),
            [] => Err(format!("no node with id `{id}`")),
            _ => Err(format!("node id `{id}` is used {} times; the canvas must be fixed first", hits.len())),
        }
    }

    fn find_edge(&self, id: &str) -> Result<usize, String> {
        let hits: Vec<usize> = (0..self.edges.len()).filter(|&i| s(&self.edges[i].map, "id") == Some(id)).collect();
        match hits.as_slice() {
            [i] => Ok(*i),
            [] => Err(format!("no edge with id `{id}`")),
            _ => Err(format!("edge id `{id}` is used {} times; the canvas must be fixed first", hits.len())),
        }
    }

    fn rect(&self, i: usize) -> Rect {
        node_rect(&self.nodes[i].map)
    }

    fn is_group(&self, i: usize) -> bool {
        s(&self.nodes[i].map, "type") == Some("group")
    }

    /// Groups whose box contains node `i`, innermost first. Equal boxes
    /// are broken by z-order: the lower node is the outer one.
    fn containing_groups(&self, i: usize) -> Vec<usize> {
        let r = self.rect(i);
        let mut gs: Vec<usize> = (0..self.nodes.len())
            .filter(|&g| g != i && self.is_group(g))
            .filter(|&g| {
                let gr = self.rect(g);
                gr.contains(&r) && (gr != r || g < i)
            })
            .collect();
        gs.sort_by_key(|&g| (self.rect(g).area(), std::cmp::Reverse(g)));
        gs
    }

    /// Innermost group of every node (computed membership).
    pub fn group_membership(&self) -> Vec<Option<String>> {
        (0..self.nodes.len())
            .map(|i| self.containing_groups(i).first().map(|&g| s(&self.nodes[g].map, "id").unwrap_or_default().to_string()))
            .collect()
    }

    /// Nodes inside group `g` (at any depth).
    fn members(&self, g: usize) -> Vec<usize> {
        (0..self.nodes.len()).filter(|&i| i != g && self.containing_groups(i).contains(&g)).collect()
    }

    /// Duplicate ids and edges pointing at missing nodes, for
    /// `vault_problems`. Parsing already refuses structurally broken files.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for it in self.nodes.iter().chain(&self.edges) {
            let id = s(&it.map, "id").unwrap_or_default();
            if !seen.insert(id) {
                out.push(format!("id `{id}` is used more than once"));
            }
        }
        let ids: HashSet<&str> = self.nodes.iter().filter_map(|it| s(&it.map, "id")).collect();
        for it in &self.edges {
            for k in ["fromNode", "toNode"] {
                let n = s(&it.map, k).unwrap_or_default();
                if !ids.contains(n) {
                    out.push(format!("edge `{}` {k} points at missing node `{n}`", s(&it.map, "id").unwrap_or_default()));
                }
            }
        }
        out
    }

    // ---- reading --------------------------------------------------------

    /// `canvas_read` result for `path`.
    pub fn read(&self, path: &str, q: &ReadQuery) -> Value {
        let wanted: Option<HashSet<&str>> = q.ids.as_ref().map(|v| v.iter().map(String::as_str).collect());
        let mut selected = Vec::new();
        let mut outside = Vec::new();
        for i in 0..self.nodes.len() {
            let id = s(&self.nodes[i].map, "id").unwrap_or_default();
            if wanted.as_ref().is_some_and(|w| !w.contains(id)) {
                continue;
            }
            match q.region {
                Some(reg) if !reg.overlaps(&self.rect(i)) => outside.push(i),
                _ => selected.push(i),
            }
        }
        let origin = match (q.detail, q.region) {
            (Detail::Full, _) => (0, 0),
            (_, Some(reg)) => (reg.x, reg.y),
            _ => selected
                .iter()
                .map(|&i| self.rect(i))
                .reduce(|a, b| a.union(&b))
                .map(|r| (r.x, r.y))
                .unwrap_or((0, 0)),
        };
        let groups = self.group_membership();
        let sel_ids: HashSet<&str> = selected.iter().filter_map(|&i| s(&self.nodes[i].map, "id")).collect();
        let nodes: Vec<Value> = selected
            .iter()
            .map(|&i| match q.detail {
                Detail::Full => Value::Object(self.nodes[i].map.clone()),
                Detail::Outline => self.outline_node(i, origin, groups[i].as_deref()),
            })
            .collect();
        let edges: Vec<Value> = self
            .edges
            .iter()
            .filter(|it| {
                sel_ids.contains(s(&it.map, "fromNode").unwrap_or_default())
                    || sel_ids.contains(s(&it.map, "toNode").unwrap_or_default())
            })
            .map(|it| match q.detail {
                Detail::Full => Value::Object(it.map.clone()),
                Detail::Outline => outline_edge(&it.map),
            })
            .collect();
        let mut cells: BTreeMap<(i64, i64), (Rect, u64)> = BTreeMap::new();
        for &i in &outside {
            let r = self.rect(i);
            let (cx, cy) = r.center2();
            let key = ((cx / 2).div_euclid(CLUSTER_CELL), (cy / 2).div_euclid(CLUSTER_CELL));
            cells.entry(key).and_modify(|(b, n)| {
                *b = b.union(&r);
                *n += 1;
            }).or_insert((r, 1));
        }
        let clusters: Vec<Value> = cells
            .values()
            .map(|(b, n)| json!({ "bounds": b.to_json(origin), "count": n }))
            .collect();
        let mut out = json!({
            "path": path,
            "content_hash": self.content_hash(),
            "origin": { "x": origin.0, "y": origin.1 },
            "nodes": nodes,
            "edges": edges,
            "clusters": clusters,
        });
        if let Some(w) = &q.ids {
            let present: HashSet<&str> = self.nodes.iter().filter_map(|it| s(&it.map, "id")).collect();
            let missing: Vec<&String> = w.iter().filter(|id| !present.contains(id.as_str())).collect();
            if !missing.is_empty() {
                out["missing"] = json!(missing);
            }
        }
        out
    }

    fn outline_node(&self, i: usize, origin: (i64, i64), group: Option<&str>) -> Value {
        let m = &self.nodes[i].map;
        let mut o = Map::new();
        o.insert("id".into(), json!(s(m, "id")));
        o.insert("type".into(), json!(s(m, "type")));
        o.insert("box".into(), self.rect(i).to_json(origin));
        let short = |t: &str| -> (String, bool) {
            let mut it = t.chars();
            let head: String = it.by_ref().take(PREVIEW_CHARS).collect();
            (head, it.next().is_some())
        };
        match s(m, "type") {
            Some("text") => {
                let (head, cut) = short(s(m, "text").unwrap_or_default());
                o.insert("text".into(), json!(head));
                if cut {
                    o.insert("truncated".into(), json!(true));
                }
            }
            Some("file") => {
                o.insert("file".into(), json!(s(m, "file").unwrap_or_default()));
                if let Some(sp) = s(m, "subpath") {
                    o.insert("subpath".into(), json!(sp));
                }
            }
            Some("link") => {
                o.insert("url".into(), json!(s(m, "url").unwrap_or_default()));
            }
            Some("group") => {
                if let Some(l) = s(m, "label") {
                    o.insert("label".into(), json!(short(l).0));
                }
            }
            _ => {}
        }
        if let Some(c) = s(m, "color") {
            o.insert("color".into(), json!(c));
        }
        if let Some(g) = group {
            o.insert("group".into(), json!(g));
        }
        Value::Object(o)
    }
}

fn outline_edge(m: &Map<String, Value>) -> Value {
    let mut o = Map::new();
    o.insert("id".into(), json!(s(m, "id")));
    o.insert("from".into(), json!(s(m, "fromNode")));
    o.insert("to".into(), json!(s(m, "toNode")));
    for (k, out) in [("label", "label"), ("fromSide", "from_side"), ("toSide", "to_side"), ("color", "color")] {
        if let Some(v) = s(m, k) {
            o.insert(out.into(), json!(v));
        }
    }
    Value::Object(o)
}

fn render_array(items: &[Item], lead: &str, sep: &str, tail: &str) -> String {
    if items.is_empty() {
        return "[]".to_string();
    }
    let body: Vec<String> = items
        .iter()
        .map(|it| it.raw.clone().unwrap_or_else(|| serde_json::to_string(&it.map).unwrap_or_default()))
        .collect();
    format!("[{lead}{}{tail}]", body.join(sep))
}

// ---- read query ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    Outline,
    Full,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadQuery {
    pub region: Option<Rect>,
    pub ids: Option<Vec<String>>,
    pub detail: Detail,
}

impl Default for ReadQuery {
    fn default() -> ReadQuery {
        ReadQuery { region: None, ids: None, detail: Detail::Outline }
    }
}

impl ReadQuery {
    /// From `canvas_read` arguments (`path` is ignored here).
    pub fn from_args(args: &Value) -> Result<ReadQuery, CanvasError> {
        let bad = |m: &str| CanvasError::BadQuery(m.to_string());
        let mut q = ReadQuery::default();
        if let Some(r) = args.get("region").filter(|v| !v.is_null()) {
            let g = |k: &str| r.get(k).and_then(Value::as_i64).ok_or_else(|| bad(&format!("region.{k} must be an integer")));
            let reg = Rect::new(g("x")?, g("y")?, g("w")?, g("h")?);
            if reg.w < 1 || reg.h < 1 {
                return Err(bad("region w and h must be at least 1"));
            }
            q.region = Some(reg);
        }
        if let Some(ids) = args.get("ids").filter(|v| !v.is_null()) {
            let arr = ids.as_array().ok_or_else(|| bad("ids must be an array of strings"))?;
            q.ids = Some(
                arr.iter()
                    .map(|v| v.as_str().map(str::to_string).ok_or_else(|| bad("ids must be an array of strings")))
                    .collect::<Result<_, _>>()?,
            );
        }
        q.detail = match args.get("detail").and_then(Value::as_str) {
            None | Some("outline") => Detail::Outline,
            Some("full") => Detail::Full,
            Some(other) => return Err(bad(&format!("detail must be outline or full, not `{other}`"))),
        };
        Ok(q)
    }
}

// ---- ops ----------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpKind {
    AddText,
    AddFile,
    AddLink,
    AddEdge,
    Move,
    Resize,
    EditText,
    Delete,
}

impl OpKind {
    pub fn parse(s: &str) -> Option<OpKind> {
        Some(match s {
            "add_text" => OpKind::AddText,
            "add_file" => OpKind::AddFile,
            "add_link" => OpKind::AddLink,
            "add_edge" => OpKind::AddEdge,
            "move" => OpKind::Move,
            "resize" => OpKind::Resize,
            "edit_text" => OpKind::EditText,
            "delete" => OpKind::Delete,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            OpKind::AddText => "add_text",
            OpKind::AddFile => "add_file",
            OpKind::AddLink => "add_link",
            OpKind::AddEdge => "add_edge",
            OpKind::Move => "move",
            OpKind::Resize => "resize",
            OpKind::EditText => "edit_text",
            OpKind::Delete => "delete",
        }
    }

    /// (required fields, optional fields) besides `kind`.
    fn fields(self) -> (&'static [&'static str], &'static [&'static str]) {
        const ADD: &[&str] = &["near", "side", "color", "w", "h"];
        match self {
            OpKind::AddText => (&["text"], ADD),
            OpKind::AddFile => (&["file"], ADD),
            OpKind::AddLink => (&["url"], ADD),
            OpKind::AddEdge => (&["from_id", "to_id"], &["label", "color"]),
            OpKind::Move => (&["id", "near"], &["side"]),
            OpKind::Resize => (&["id"], &["w", "h"]),
            OpKind::EditText => (&["id", "text"], &[]),
            OpKind::Delete => (&["id"], &[]),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Right,
    Left,
    Above,
    Below,
}

impl Side {
    pub fn parse(s: &str) -> Option<Side> {
        Some(match s {
            "right" => Side::Right,
            "left" => Side::Left,
            "above" => Side::Above,
            "below" => Side::Below,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Side::Right => "right",
            Side::Left => "left",
            Side::Above => "above",
            Side::Below => "below",
        }
    }
}

const OP_KEYS: &[&str] = &[
    "kind", "id", "near", "side", "text", "file", "url", "from_id", "to_id", "label", "color", "w", "h",
];

/// One flat canvas op as in the `canvas_propose` schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanvasOp {
    pub kind: OpKind,
    pub id: Option<String>,
    pub near: Option<String>,
    pub side: Option<Side>,
    pub text: Option<String>,
    pub file: Option<String>,
    pub url: Option<String>,
    pub from_id: Option<String>,
    pub to_id: Option<String>,
    pub label: Option<String>,
    pub color: Option<String>,
    pub w: Option<i64>,
    pub h: Option<i64>,
}

fn valid_color(c: &str) -> bool {
    matches!(c, "1" | "2" | "3" | "4" | "5" | "6")
        || (c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|ch| ch.is_ascii_hexdigit()))
}

impl CanvasOp {
    pub fn new(kind: OpKind) -> CanvasOp {
        CanvasOp {
            kind,
            id: None,
            near: None,
            side: None,
            text: None,
            file: None,
            url: None,
            from_id: None,
            to_id: None,
            label: None,
            color: None,
            w: None,
            h: None,
        }
    }

    /// Parse and check one op on its own (no canvas needed). Fields that
    /// do not belong to the op kind are refused rather than ignored, so an
    /// agent learns at once that e.g. `color` does nothing on `move`.
    pub fn parse(v: &Value) -> Result<CanvasOp, String> {
        let m = v.as_object().ok_or("op must be an object")?;
        for k in m.keys() {
            if !OP_KEYS.contains(&k.as_str()) {
                return Err(format!("unknown field `{k}`"));
            }
        }
        let kind_s = m.get("kind").and_then(Value::as_str).ok_or("missing `kind`")?;
        let kind = OpKind::parse(kind_s).ok_or_else(|| format!("unknown kind `{kind_s}`"))?;
        let present: Vec<&str> = m.iter().filter(|(_, v)| !v.is_null()).map(|(k, _)| k.as_str()).collect();
        let (req, opt) = kind.fields();
        for r in req {
            if !present.contains(r) {
                return Err(format!("{} needs `{r}`", kind.as_str()));
            }
        }
        for p in &present {
            if *p != "kind" && !req.contains(p) && !opt.contains(p) {
                return Err(format!("`{p}` is not used by {}", kind.as_str()));
            }
        }
        let st = |k: &str| -> Result<Option<String>, String> {
            match m.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(v)) => Ok(Some(v.clone())),
                Some(_) => Err(format!("`{k}` must be a string")),
            }
        };
        let int = |k: &str| -> Result<Option<i64>, String> {
            match m.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(v) => match v.as_i64() {
                    Some(n) if (1..=MAX_SIZE).contains(&n) => Ok(Some(n)),
                    _ => Err(format!("`{k}` must be an integer from 1 to {MAX_SIZE}")),
                },
            }
        };
        let mut op = CanvasOp::new(kind);
        op.id = st("id")?;
        op.near = st("near")?;
        op.side = match st("side")? {
            None => None,
            Some(sd) => Some(Side::parse(&sd).ok_or_else(|| format!("side must be right, left, above or below, not `{sd}`"))?),
        };
        op.text = st("text")?;
        op.file = st("file")?;
        op.url = st("url")?;
        op.from_id = st("from_id")?;
        op.to_id = st("to_id")?;
        op.label = st("label")?;
        op.color = st("color")?;
        op.w = int("w")?;
        op.h = int("h")?;
        if op.side.is_some() && op.near.is_none() {
            return Err("`side` needs `near`".into());
        }
        if kind == OpKind::Resize && op.w.is_none() && op.h.is_none() {
            return Err("resize needs `w` or `h`".into());
        }
        if let Some(c) = &op.color {
            if !valid_color(c) {
                return Err(format!("color must be \"1\"..\"6\" or #rrggbb, not `{c}`"));
            }
        }
        if let Some(t) = &op.text {
            if t.chars().count() > MAX_TEXT {
                return Err(format!("text is longer than {MAX_TEXT} characters"));
            }
        }
        if let Some(f) = &op.file {
            VaultPath::parse(f).map_err(|e| format!("file: {e}"))?;
        }
        if let Some(u) = &op.url {
            let ok_scheme = u.starts_with("https://") || u.starts_with("http://");
            if !ok_scheme || u.chars().any(|c| c.is_whitespace() || c.is_control()) || u.len() > 4096 {
                return Err("url must be an http(s) URL without spaces".into());
            }
        }
        Ok(op)
    }

    /// Parse the `ops` array; the error names the failing op.
    pub fn parse_all(v: &Value) -> Result<Vec<CanvasOp>, OpError> {
        let arr = v.as_array().ok_or(OpError { index: 0, message: "ops must be an array".into() })?;
        if arr.is_empty() {
            return Err(OpError { index: 0, message: "ops is empty".into() });
        }
        if arr.len() > OPS_MAX {
            return Err(OpError {
                index: OPS_MAX,
                message: format!("at most {OPS_MAX} ops per call ({} given); split the change", arr.len()),
            });
        }
        arr.iter()
            .enumerate()
            .map(|(index, o)| CanvasOp::parse(o).map_err(|message| OpError { index, message }))
            .collect()
    }

    /// Back to the flat JSON form (for storing a proposal).
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("kind".into(), json!(self.kind.as_str()));
        let mut put = |k: &str, v: Option<Value>| {
            if let Some(v) = v {
                m.insert(k.into(), v);
            }
        };
        put("id", self.id.as_ref().map(|v| json!(v)));
        put("near", self.near.as_ref().map(|v| json!(v)));
        put("side", self.side.map(|v| json!(v.as_str())));
        put("text", self.text.as_ref().map(|v| json!(v)));
        put("file", self.file.as_ref().map(|v| json!(v)));
        put("url", self.url.as_ref().map(|v| json!(v)));
        put("from_id", self.from_id.as_ref().map(|v| json!(v)));
        put("to_id", self.to_id.as_ref().map(|v| json!(v)));
        put("label", self.label.as_ref().map(|v| json!(v)));
        put("color", self.color.as_ref().map(|v| json!(v)));
        put("w", self.w.map(|v| json!(v)));
        put("h", self.h.map(|v| json!(v)));
        Value::Object(m)
    }
}

/// What one applied op did. Boxes are absolute canvas coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpOutcome {
    pub index: usize,
    pub kind: OpKind,
    pub id: String,
    pub rect: Option<Rect>,
    pub grown_groups: Vec<(String, Rect)>,
    pub captured: Vec<String>,
    pub removed_edges: Vec<String>,
    pub overlaps: Vec<String>,
}

impl OpOutcome {
    fn new(index: usize, kind: OpKind, id: String) -> OpOutcome {
        OpOutcome {
            index,
            kind,
            id,
            rect: None,
            grown_groups: Vec::new(),
            captured: Vec::new(),
            removed_edges: Vec::new(),
            overlaps: Vec::new(),
        }
    }

    pub fn to_json(&self) -> Value {
        let mut o = json!({ "index": self.index, "kind": self.kind.as_str(), "id": self.id });
        if let Some(r) = self.rect {
            o["box"] = r.to_json((0, 0));
        }
        if !self.grown_groups.is_empty() {
            o["groups_grown"] = self
                .grown_groups
                .iter()
                .map(|(id, r)| json!({ "id": id, "box": r.to_json((0, 0)) }))
                .collect();
        }
        for (k, v) in [("captured", &self.captured), ("removed_edges", &self.removed_edges), ("overlaps", &self.overlaps)] {
            if !v.is_empty() {
                o[k] = json!(v);
            }
        }
        o
    }
}

/// Deterministic card size for a text: wide enough for the longest line
/// within 200..=480 px, tall enough for the wrapped lines, on the grid.
pub fn text_size(text: &str) -> (i64, i64) {
    let lines: Vec<i64> = text.split('\n').map(|l| l.chars().count() as i64).collect();
    let longest = lines.iter().copied().max().unwrap_or(0);
    let w = round_up((longest * 8 + 48).clamp(200, 480));
    let per_line = ((w - 48) / 8).max(1);
    let rows: i64 = lines.iter().map(|&n| ((n + per_line - 1) / per_line).max(1)).sum();
    let h = round_up((rows * 24 + 36).clamp(60, 1200));
    (w, h)
}

fn round_up(v: i64) -> i64 {
    (v + STEP - 1).div_euclid(STEP) * STEP
}

/// Result of [`Canvas::place`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    pub rect: Rect,
    /// Groups containing `near` (innermost first) the box must stay in.
    pub groups: Vec<usize>,
}

impl Canvas {
    /// Free box of size `w`×`h` next to node `near` on `side`. Never
    /// overlaps a node other than `exclude` and the groups that contain
    /// `near` (the box goes inside those; see [`Canvas::grow_groups`]).
    pub fn place(&self, near: usize, side: Side, w: i64, h: i64, exclude: &[usize]) -> Placement {
        let n = self.rect(near);
        let groups = self.containing_groups(near);
        let obstacles: Vec<Rect> = (0..self.nodes.len())
            .filter(|i| !exclude.contains(i) && !groups.contains(i))
            .map(|i| self.rect(i))
            .collect();
        let (bx, by, dir, perp) = match side {
            Side::Right => (n.right() + GAP, n.y, (1, 0), (0, 1)),
            Side::Left => (n.x - GAP - w, n.y, (-1, 0), (0, 1)),
            Side::Below => (n.x, n.bottom() + GAP, (0, 1), (1, 0)),
            Side::Above => (n.x, n.y - GAP - h, (0, -1), (1, 0)),
        };
        let free = |r: &Rect| obstacles.iter().all(|o| !r.overlaps(&o.inflate(GAP / 2)));
        for ring in 0..MAX_RINGS {
            for out in 0..=ring {
                let lat = ring - out;
                let lats: &[i64] = if lat == 0 { &[0] } else { &[lat, -lat] };
                for &l in lats {
                    let c = Rect::new(
                        bx + (dir.0 * out + perp.0 * l) * STEP,
                        by + (dir.1 * out + perp.1 * l) * STEP,
                        w,
                        h,
                    );
                    if free(&c) {
                        return Placement { rect: c, groups };
                    }
                }
            }
        }
        // Crowded: below everything is always free.
        let bottom = obstacles.iter().map(Rect::bottom).max().unwrap_or(n.bottom());
        Placement { rect: Rect::new(n.x, bottom.max(n.bottom()) + GAP, w, h), groups }
    }

    /// Grow `groups` (innermost first) so each contains `inner` with
    /// padding. Returns grown groups and the nodes they newly contain.
    fn grow_groups(&mut self, groups: &[usize], inner: Rect, skip: &[usize]) -> (Vec<(String, Rect)>, Vec<String>) {
        let mut grown = Vec::new();
        let mut captured = Vec::new();
        let mut need = inner.inflate(GROUP_PAD);
        for &g in groups {
            let old = self.rect(g);
            if old.contains(&need) {
                need = old.inflate(GROUP_PAD);
                continue;
            }
            let before: HashSet<usize> = self.members(g).into_iter().collect();
            let new = old.union(&need);
            self.set_rect(g, new);
            for i in self.members(g) {
                if !before.contains(&i) && !skip.contains(&i) {
                    captured.push(s(&self.nodes[i].map, "id").unwrap_or_default().to_string());
                }
            }
            grown.push((s(&self.nodes[g].map, "id").unwrap_or_default().to_string(), new));
            need = new.inflate(GROUP_PAD);
        }
        captured.sort();
        captured.dedup();
        (grown, captured)
    }

    fn set_rect(&mut self, i: usize, r: Rect) {
        let it = &mut self.nodes[i];
        for (k, v) in [("x", r.x), ("y", r.y), ("width", r.w), ("height", r.h)] {
            it.map.insert(k.into(), json!(v));
        }
        it.raw = None;
        self.nodes_dirty = true;
    }

    fn new_id(&self, seed: &str, n: usize) -> String {
        let taken: HashSet<&str> = self.nodes.iter().chain(&self.edges).filter_map(|it| s(&it.map, "id")).collect();
        for c in 0u64.. {
            let d = Sha256::digest(format!("{seed}\0{n}\0{c}").as_bytes());
            let id: String = d.iter().take(8).map(|b| format!("{b:02x}")).collect();
            if !taken.contains(id.as_str()) {
                return id;
            }
        }
        unreachable!()
    }

    /// Default spot for a new card when no `near` is given: below the
    /// whole canvas, left-aligned.
    fn place_free(&self, w: i64, h: i64) -> Rect {
        match (0..self.nodes.len()).map(|i| self.rect(i)).reduce(|a, b| a.union(&b)) {
            None => Rect::new(0, 0, w, h),
            Some(b) => Rect::new(b.x, b.bottom() + GAP, w, h),
        }
    }

    fn overlapping(&self, i: usize) -> Vec<String> {
        let r = self.rect(i);
        let ancestors = self.containing_groups(i);
        let members = if self.is_group(i) { self.members(i) } else { Vec::new() };
        (0..self.nodes.len())
            .filter(|&j| j != i && !ancestors.contains(&j) && !members.contains(&j))
            .filter(|&j| self.rect(j).overlaps(&r))
            .map(|j| s(&self.nodes[j].map, "id").unwrap_or_default().to_string())
            .collect()
    }

    fn apply_one(&mut self, index: usize, op: &CanvasOp, seed: &str) -> Result<OpOutcome, String> {
        match op.kind {
            OpKind::AddText | OpKind::AddFile | OpKind::AddLink => {
                let (dw, dh) = match op.kind {
                    OpKind::AddText => text_size(op.text.as_deref().unwrap_or_default()),
                    _ => (400, 400),
                };
                let (w, h) = (op.w.unwrap_or(dw), op.h.unwrap_or(dh));
                let (rect, groups) = match &op.near {
                    Some(near) => {
                        let ni = self.find_node(near)?;
                        let p = self.place(ni, op.side.unwrap_or(Side::Right), w, h, &[]);
                        (p.rect, p.groups)
                    }
                    None => (self.place_free(w, h), Vec::new()),
                };
                let id = self.new_id(seed, index);
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                m.insert("type".into(), json!(match op.kind {
                    OpKind::AddText => "text",
                    OpKind::AddFile => "file",
                    _ => "link",
                }));
                match op.kind {
                    OpKind::AddText => m.insert("text".into(), json!(op.text)),
                    OpKind::AddFile => m.insert("file".into(), json!(op.file)),
                    _ => m.insert("url".into(), json!(op.url)),
                };
                for (k, v) in [("x", rect.x), ("y", rect.y), ("width", rect.w), ("height", rect.h)] {
                    m.insert(k.into(), json!(v));
                }
                if let Some(c) = &op.color {
                    m.insert("color".into(), json!(c));
                }
                self.nodes.push(Item { map: m, raw: None });
                self.nodes_dirty = true;
                let me = self.nodes.len() - 1;
                let (grown, captured) = self.grow_groups(&groups, rect, &[me]);
                let mut out = OpOutcome::new(index, op.kind, id);
                out.rect = Some(rect);
                out.grown_groups = grown;
                out.captured = captured;
                Ok(out)
            }
            OpKind::AddEdge => {
                let from = op.from_id.as_deref().unwrap_or_default();
                let to = op.to_id.as_deref().unwrap_or_default();
                let fi = self.find_node(from)?;
                let ti = self.find_node(to)?;
                let (fc, tc) = (self.rect(fi).center2(), self.rect(ti).center2());
                let (dx, dy) = (tc.0 - fc.0, tc.1 - fc.1);
                let (fs, ts) = if dx.abs() >= dy.abs() {
                    if dx >= 0 { ("right", "left") } else { ("left", "right") }
                } else if dy >= 0 {
                    ("bottom", "top")
                } else {
                    ("top", "bottom")
                };
                let id = self.new_id(seed, index);
                let mut m = Map::new();
                m.insert("id".into(), json!(id));
                m.insert("fromNode".into(), json!(from));
                m.insert("fromSide".into(), json!(fs));
                m.insert("toNode".into(), json!(to));
                m.insert("toSide".into(), json!(ts));
                if let Some(l) = &op.label {
                    m.insert("label".into(), json!(l));
                }
                if let Some(c) = &op.color {
                    m.insert("color".into(), json!(c));
                }
                self.edges.push(Item { map: m, raw: None });
                self.edges_dirty = true;
                Ok(OpOutcome::new(index, op.kind, id))
            }
            OpKind::Move => {
                let id = op.id.clone().unwrap_or_default();
                let i = self.find_node(&id)?;
                let near = op.near.as_deref().unwrap_or_default();
                let ni = self.find_node(near)?;
                if ni == i {
                    return Err("a node cannot be placed next to itself".into());
                }
                let members = if self.is_group(i) { self.members(i) } else { Vec::new() };
                if members.contains(&ni) {
                    return Err(format!("`{near}` is inside the group being moved"));
                }
                let old = self.rect(i);
                let mut exclude = members.clone();
                exclude.push(i);
                let p = self.place(ni, op.side.unwrap_or(Side::Right), old.w, old.h, &exclude);
                let (dx, dy) = (p.rect.x - old.x, p.rect.y - old.y);
                for &j in exclude.iter() {
                    let r = self.rect(j);
                    self.set_rect(j, Rect::new(r.x + dx, r.y + dy, r.w, r.h));
                }
                let groups: Vec<usize> = p.groups.into_iter().filter(|g| !exclude.contains(g)).collect();
                let (grown, captured) = self.grow_groups(&groups, p.rect, &exclude);
                let mut out = OpOutcome::new(index, op.kind, id);
                out.rect = Some(p.rect);
                out.grown_groups = grown;
                out.captured = captured;
                Ok(out)
            }
            OpKind::Resize => {
                let id = op.id.clone().unwrap_or_default();
                let i = self.find_node(&id)?;
                let old = self.rect(i);
                let r = Rect::new(old.x, old.y, op.w.unwrap_or(old.w), op.h.unwrap_or(old.h));
                self.set_rect(i, r);
                let mut out = OpOutcome::new(index, op.kind, id);
                out.rect = Some(r);
                out.overlaps = self.overlapping(i);
                Ok(out)
            }
            OpKind::EditText => {
                let id = op.id.clone().unwrap_or_default();
                let i = self.find_node(&id)?;
                if s(&self.nodes[i].map, "type") != Some("text") {
                    return Err(format!("`{id}` is not a text card"));
                }
                let it = &mut self.nodes[i];
                it.map.insert("text".into(), json!(op.text));
                it.raw = None;
                self.nodes_dirty = true;
                let mut out = OpOutcome::new(index, op.kind, id);
                out.rect = Some(self.rect(i));
                Ok(out)
            }
            OpKind::Delete => {
                let id = op.id.clone().unwrap_or_default();
                let mut out = OpOutcome::new(index, op.kind, id.clone());
                match self.find_node(&id) {
                    Ok(i) => {
                        self.nodes.remove(i);
                        self.nodes_dirty = true;
                        let before = self.edges.len();
                        self.edges.retain(|e| {
                            let hit = s(&e.map, "fromNode") == Some(id.as_str()) || s(&e.map, "toNode") == Some(id.as_str());
                            if hit {
                                out.removed_edges.push(s(&e.map, "id").unwrap_or_default().to_string());
                            }
                            !hit
                        });
                        if self.edges.len() != before {
                            self.edges_dirty = true;
                        }
                        Ok(out)
                    }
                    Err(node_err) => match self.find_edge(&id) {
                        Ok(e) => {
                            self.edges.remove(e);
                            self.edges_dirty = true;
                            Ok(out)
                        }
                        Err(_) if node_err.contains("times") => Err(node_err),
                        Err(edge_err) => Err(if edge_err.contains("times") {
                            edge_err
                        } else {
                            format!("no node or edge with id `{id}`")
                        }),
                    },
                }
            }
        }
    }

    /// Apply `ops` in order, all or nothing. `seed` makes new ids
    /// deterministic (use e.g. the proposal id). On error the canvas is
    /// unchanged and the error names the op.
    pub fn apply_ops(&mut self, ops: &[CanvasOp], seed: &str) -> Result<Vec<OpOutcome>, OpError> {
        let mut work = self.clone();
        let mut out = Vec::with_capacity(ops.len());
        for (index, op) in ops.iter().enumerate() {
            out.push(work.apply_one(index, op, seed).map_err(|message| OpError { index, message })?);
        }
        *self = work;
        Ok(out)
    }

    /// Check each op on its own against this canvas. Used when a canvas
    /// proposal's base changed: only ops that fail become conflicts.
    pub fn check_ops(&self, ops: &[CanvasOp]) -> Vec<Result<(), String>> {
        ops.iter()
            .enumerate()
            .map(|(index, op)| self.clone().apply_one(index, op, "check").map(|_| ()))
            .collect()
    }
}

// ---- byte spans of the top-level arrays -------------------------------------------

mod scan {
    use std::collections::HashMap;

    pub type Spans = HashMap<String, (usize, usize, Vec<(usize, usize)>)>;

    fn ws(b: &[u8], mut i: usize) -> usize {
        while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\n' | b'\r') {
            i += 1;
        }
        i
    }

    fn string_end(b: &[u8], mut i: usize) -> Option<usize> {
        i += 1;
        while i < b.len() {
            match b[i] {
                b'\\' => i += 2,
                b'"' => return Some(i + 1),
                _ => i += 1,
            }
        }
        None
    }

    fn value_end(b: &[u8], i: usize) -> Option<usize> {
        match *b.get(i)? {
            b'"' => string_end(b, i),
            b'{' | b'[' => {
                let mut depth = 0usize;
                let mut j = i;
                while j < b.len() {
                    match b[j] {
                        b'"' => {
                            j = string_end(b, j)?;
                            continue;
                        }
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => {
                            depth -= 1;
                            if depth == 0 {
                                return Some(j + 1);
                            }
                        }
                        _ => {}
                    }
                    j += 1;
                }
                None
            }
            _ => {
                let mut j = i;
                while j < b.len() && !matches!(b[j], b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r') {
                    j += 1;
                }
                Some(j)
            }
        }
    }

    fn elems(b: &[u8], start: usize, end: usize) -> Option<Vec<(usize, usize)>> {
        let mut out = Vec::new();
        let mut i = ws(b, start + 1);
        if b.get(i) == Some(&b']') {
            return Some(out);
        }
        while i < end {
            let e = value_end(b, i)?;
            out.push((i, e));
            i = ws(b, e);
            match b.get(i) {
                Some(b',') => i = ws(b, i + 1),
                Some(b']') => return Some(out),
                _ => return None,
            }
        }
        None
    }

    /// Byte spans of top-level array values, keyed by member name. None
    /// if the layout is unusual (e.g. a duplicate key); the caller then
    /// falls back to a full rewrite.
    pub fn top_arrays(b: &[u8], off: usize) -> Option<Spans> {
        let mut out = Spans::new();
        let mut seen = std::collections::HashSet::new();
        let mut i = ws(b, off);
        if b.get(i) != Some(&b'{') {
            return None;
        }
        i = ws(b, i + 1);
        if b.get(i) == Some(&b'}') {
            return Some(out);
        }
        loop {
            let ke = string_end(b, i)?;
            let key: String = serde_json::from_slice(&b[i..ke]).ok()?;
            if !seen.insert(key.clone()) {
                return None;
            }
            i = ws(b, ke);
            if b.get(i) != Some(&b':') {
                return None;
            }
            i = ws(b, i + 1);
            let ve = value_end(b, i)?;
            if b[i] == b'[' {
                out.insert(key, (i, ve, elems(b, i, ve)?));
            }
            i = ws(b, ve);
            match b.get(i) {
                Some(b',') => i = ws(b, i + 1),
                Some(b'}') => return Some(out),
                _ => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "{\n\t\"nodes\":[\n\t\t{\"id\":\"a\",\"type\":\"text\",\"text\":\"Hello\",\"x\":0,\"y\":0,\"width\":250,\"height\":60,\"styleAttributes\":{\"shape\":\"pill\"}},\n\t\t{\"id\":\"b\",\"type\":\"file\",\"file\":\"Notes/B.md\",\"x\":400,\"y\":0,\"width\":400,\"height\":400,\"z\":7},\n\t\t{\"id\":\"c\",\"x\":-20.5,\"y\":1e2,\"width\":100,\"height\":50,\"type\":\"link\",\"url\":\"https://example.org\"}\n\t],\n\t\"edges\":[\n\t\t{\"id\":\"e1\",\"fromNode\":\"a\",\"fromSide\":\"right\",\"toNode\":\"b\",\"toSide\":\"left\",\"pathfindingMethod\":\"square\"}\n\t],\n\t\"metadata\":{\"version\":\"1.0-1.0\",\"frontmatter\":{}}\n}";

    fn op(v: Value) -> CanvasOp {
        CanvasOp::parse(&v).unwrap()
    }

    fn apply(c: &mut Canvas, v: Value) -> OpOutcome {
        c.apply_ops(&[op(v)], "seed").unwrap().remove(0)
    }

    fn no_overlap(c: &Canvas, id: &str, r: Rect, allowed: &[&str]) {
        for n in c.nodes() {
            if n.id != id && !allowed.contains(&n.id.as_str()) {
                assert!(!n.rect.overlaps(&r), "{r:?} overlaps {} {:?}", n.id, n.rect);
            }
        }
    }

    #[test]
    fn canvas_unknown_keys_round_trip() {
        let c = Canvas::parse(SAMPLE).unwrap();
        assert_eq!(c.to_text(), SAMPLE, "untouched canvas is byte-identical");
        assert_eq!(c.content_hash(), content_hash(SAMPLE));
        assert_eq!(c.node("a").unwrap()["styleAttributes"], json!({"shape": "pill"}));
        // A change elsewhere keeps every untouched element's bytes and the
        // unknown keys and order of the edited one.
        let mut c2 = c.clone();
        apply(&mut c2, json!({"kind": "edit_text", "id": "a", "text": "Hi"}));
        let t = c2.to_text();
        for line in SAMPLE.lines().filter(|l| !l.contains("\"id\":\"a\"")) {
            assert!(t.contains(line), "lost line {line:?}");
        }
        assert!(t.contains("{\"id\":\"a\",\"type\":\"text\",\"text\":\"Hi\",\"x\":0,\"y\":0,\"width\":250,\"height\":60,\"styleAttributes\":{\"shape\":\"pill\"}}"));
        let back = Canvas::parse(&t).unwrap();
        assert_eq!(back.to_text(), t);
        assert_eq!(back.node("b").unwrap()["z"], json!(7));
        assert_eq!(back.edge("e1").unwrap()["pathfindingMethod"], json!("square"));
        let v: Value = serde_json::from_str(&t).unwrap();
        assert_eq!(v["metadata"]["version"], json!("1.0-1.0"));
        let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["nodes", "edges", "metadata"]);
    }

    #[test]
    fn floats_and_odd_formatting_survive_untouched() {
        let odd = "\u{feff}{ \"edges\" : [ ] , \"nodes\" : [ {\"id\":\"n\",\"type\":\"text\",\"text\":\"a\\\"]}\",\"x\":1.5,\"y\":-0.0,\"width\":1E2,\"height\":3} ] }\r\n";
        let mut c = Canvas::parse(odd).unwrap();
        assert_eq!(c.to_text(), odd);
        apply(&mut c, json!({"kind": "add_text", "text": "new"}));
        let t = c.to_text();
        assert!(t.starts_with("\u{feff}{ \"edges\" : [ ] , \"nodes\" : [ {\"id\":\"n\",\"type\":\"text\",\"text\":\"a\\\"]}\",\"x\":1.5,\"y\":-0.0,\"width\":1E2,\"height\":3}, {"));
        assert!(t.ends_with(" ] }\r\n"));
        assert_eq!(Canvas::parse(&t).unwrap().node_count(), 2);
    }

    #[test]
    fn empty_canvases_get_obsidian_layout() {
        let mut c = Canvas::parse("{}").unwrap();
        assert_eq!(c.to_text(), "{}");
        let o = apply(&mut c, json!({"kind": "add_text", "text": "first"}));
        assert_eq!(o.rect.unwrap(), Rect::new(0, 0, 200, 60));
        let t = c.to_text();
        assert!(t.starts_with("{\n\t\"nodes\":[\n\t\t{\"id\":\""), "{t}");
        assert!(t.ends_with("\n\t],\n\t\"edges\":[]\n}"), "{t}");
        let mut c = Canvas::parse("{\"nodes\":[],\"edges\":[]}").unwrap();
        apply(&mut c, json!({"kind": "add_text", "text": "x"}));
        let t = c.to_text();
        assert!(t.starts_with("{\"nodes\":[\n\t\t{"), "{t}");
        assert!(t.ends_with("}\n\t],\"edges\":[]}"), "{t}");
    }

    #[test]
    fn parse_refuses_broken_files() {
        assert!(matches!(Canvas::parse("{"), Err(CanvasError::Json(_))));
        assert_eq!(Canvas::parse("[]").unwrap_err(), CanvasError::NotObject);
        assert_eq!(Canvas::parse("{\"nodes\":{}}").unwrap_err(), CanvasError::NotArray("nodes"));
        assert_eq!(Canvas::parse("{\"edges\":[1]}").unwrap_err(), CanvasError::NotArray("edges"));
        let e = Canvas::parse("{\"nodes\":[{\"type\":\"text\",\"x\":0,\"y\":0,\"width\":1,\"height\":1}]}").unwrap_err();
        assert!(matches!(e, CanvasError::BadNode { index: 0, .. }));
        let e = Canvas::parse("{\"nodes\":[{\"id\":\"a\",\"type\":\"text\",\"x\":\"0\",\"y\":0,\"width\":1,\"height\":1}]}").unwrap_err();
        assert!(e.to_string().contains("`x`"), "{e}");
        let e = Canvas::parse("{\"edges\":[{\"id\":\"e\",\"fromNode\":\"a\"}]}").unwrap_err();
        assert!(e.to_string().contains("toNode"), "{e}");
    }

    #[test]
    fn problems_report_duplicates_and_dangling_edges() {
        let t = "{\"nodes\":[{\"id\":\"a\",\"type\":\"text\",\"x\":0,\"y\":0,\"width\":1,\"height\":1},{\"id\":\"a\",\"type\":\"text\",\"x\":5,\"y\":0,\"width\":1,\"height\":1}],\"edges\":[{\"id\":\"e\",\"fromNode\":\"a\",\"toNode\":\"zz\"}]}";
        let mut c = Canvas::parse(t).unwrap();
        let p = c.problems();
        assert_eq!(p.len(), 2, "{p:?}");
        assert!(p[1].contains("zz"));
        let err = c.apply_ops(&[op(json!({"kind": "delete", "id": "a"}))], "s").unwrap_err();
        assert!(err.message.contains("2 times"), "{err}");
        assert!(Canvas::parse(SAMPLE).unwrap().problems().is_empty());
    }

    fn grouped() -> Canvas {
        let t = r#"{"nodes":[
            {"id":"g","type":"group","label":"Outer","x":-100,"y":-100,"width":1000,"height":800},
            {"id":"h","type":"group","label":"Inner","x":0,"y":0,"width":400,"height":300},
            {"id":"t","type":"text","text":"inside inner","x":20,"y":20,"width":200,"height":60,"color":"3"},
            {"id":"u","type":"text","text":"in outer","x":500,"y":0,"width":200,"height":60},
            {"id":"far","type":"text","text":"far away","x":5000,"y":5000,"width":200,"height":60},
            {"id":"far2","type":"text","text":"also far","x":5300,"y":5100,"width":200,"height":60}
        ],"edges":[{"id":"e","fromNode":"t","toNode":"u","label":"rel"},{"id":"e2","fromNode":"far","toNode":"far2"}]}"#;
        Canvas::parse(t).unwrap()
    }

    #[test]
    fn group_membership_is_computed_by_containment() {
        let c = grouped();
        assert_eq!(
            c.group_membership(),
            [None, Some("g".into()), Some("h".into()), Some("g".into()), None, None]
        );
        // Identical boxes: the lower node in z-order is the outer one.
        let t = r#"{"nodes":[{"id":"p","type":"group","x":0,"y":0,"width":10,"height":10},{"id":"q","type":"group","x":0,"y":0,"width":10,"height":10}]}"#;
        assert_eq!(Canvas::parse(t).unwrap().group_membership(), [None, Some("p".into())]);
    }

    #[test]
    fn outline_has_relative_boxes_previews_edges_and_groups() {
        let c = grouped();
        let r = c.read("Board.canvas", &ReadQuery::default());
        assert_eq!(r["origin"], json!({"x": -100, "y": -100}));
        assert_eq!(r["content_hash"], json!(c.content_hash()));
        let t = &r["nodes"][2];
        assert_eq!(t["box"], json!({"x": 120, "y": 120, "w": 200, "h": 60}));
        assert_eq!(t["group"], json!("h"));
        assert_eq!(t["color"], json!("3"));
        assert_eq!(t["text"], json!("inside inner"));
        assert_eq!(r["nodes"][0]["label"], json!("Outer"));
        assert!(r["nodes"][0].get("group").is_none());
        assert_eq!(r["edges"][0], json!({"id": "e", "from": "t", "to": "u", "label": "rel"}));
        assert_eq!(r["clusters"], json!([]));
        let s = SAMPLE;
        let r = Canvas::parse(s).unwrap().read("x.canvas", &ReadQuery::default());
        assert_eq!(r["nodes"][1]["file"], json!("Notes/B.md"));
        assert_eq!(r["nodes"][2]["url"], json!("https://example.org"));
        assert_eq!(r["nodes"][2]["box"], json!({"x": 0, "y": 100, "w": 100, "h": 50}), "rounded, relative to -21,0");
        assert_eq!(r["origin"], json!({"x": -21, "y": 0}));
        assert_eq!(r["edges"][0]["from_side"], json!("right"));
    }

    #[test]
    fn outline_preview_is_80_code_points() {
        let long: String = "😀e\u{301}漢".repeat(40);
        let t = format!(
            r#"{{"nodes":[{{"id":"a","type":"text","text":{},"x":0,"y":0,"width":1,"height":1}},{{"id":"b","type":"text","text":"short","x":9,"y":0,"width":1,"height":1}}]}}"#,
            serde_json::to_string(&long).unwrap()
        );
        let r = Canvas::parse(&t).unwrap().read("p", &ReadQuery::default());
        let shown = r["nodes"][0]["text"].as_str().unwrap();
        assert_eq!(shown.chars().count(), PREVIEW_CHARS);
        assert!(long.starts_with(shown));
        assert_eq!(r["nodes"][0]["truncated"], json!(true));
        assert!(r["nodes"][1].get("truncated").is_none());
    }

    #[test]
    fn region_filters_and_clusters_the_rest() {
        let c = grouped();
        let q = ReadQuery { region: Some(Rect::new(0, 0, 300, 300)), ..ReadQuery::default() };
        let r = c.read("b", &q);
        assert_eq!(r["origin"], json!({"x": 0, "y": 0}));
        let ids: Vec<&str> = r["nodes"].as_array().unwrap().iter().map(|n| n["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["g", "h", "t"]);
        let clusters = r["clusters"].as_array().unwrap();
        let total: u64 = clusters.iter().map(|c| c["count"].as_u64().unwrap()).sum();
        assert_eq!(total, 3, "u, far, far2");
        assert_eq!(clusters.len(), 2);
        let far = clusters.iter().find(|c| c["count"] == json!(2)).unwrap();
        assert_eq!(far["bounds"], json!({"x": 5000, "y": 5000, "w": 500, "h": 160}));
        // the edge t->u is returned because t is in the region
        assert_eq!(r["edges"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn ids_filter_reports_missing_and_full_detail_is_raw() {
        let c = grouped();
        let q = ReadQuery { ids: Some(vec!["far".into(), "nope".into()]), detail: Detail::Full, region: None };
        let r = c.read("b", &q);
        assert_eq!(r["origin"], json!({"x": 0, "y": 0}));
        assert_eq!(r["nodes"].as_array().unwrap().len(), 1);
        assert_eq!(r["nodes"][0]["x"], json!(5000));
        assert_eq!(r["nodes"][0]["text"], json!("far away"));
        assert_eq!(r["edges"][0]["fromNode"], json!("far"));
        assert_eq!(r["missing"], json!(["nope"]));
    }

    #[test]
    fn read_query_from_args() {
        let q = ReadQuery::from_args(&json!({"path": "a", "region": {"x": -5, "y": 1, "w": 10, "h": 2}, "ids": ["a"], "detail": "full"})).unwrap();
        assert_eq!(q.region, Some(Rect::new(-5, 1, 10, 2)));
        assert_eq!(q.ids, Some(vec!["a".to_string()]));
        assert_eq!(q.detail, Detail::Full);
        assert_eq!(ReadQuery::from_args(&json!({"path": "a"})).unwrap(), ReadQuery::default());
        assert!(ReadQuery::from_args(&json!({"region": {"x": 0, "y": 0, "w": 0, "h": 1}})).is_err());
        assert!(ReadQuery::from_args(&json!({"region": {"x": 0.5, "y": 0, "w": 1, "h": 1}})).is_err());
        assert!(ReadQuery::from_args(&json!({"ids": [1]})).is_err());
        assert!(ReadQuery::from_args(&json!({"detail": "pixels"})).is_err());
    }

    #[test]
    fn op_parse_is_strict_per_kind() {
        let bad = |v: Value| CanvasOp::parse(&v).unwrap_err();
        assert!(bad(json!({"kind": "add_text", "text": "x", "zoom": 1})).contains("unknown field"));
        assert!(bad(json!({"text": "x"})).contains("kind"));
        assert!(bad(json!({"kind": "teleport"})).contains("unknown kind"));
        assert!(bad(json!({"kind": "add_text"})).contains("needs `text`"));
        assert!(bad(json!({"kind": "move", "id": "a", "near": "b", "color": "1"})).contains("not used by move"));
        assert!(bad(json!({"kind": "add_text", "text": "x", "id": "mine"})).contains("not used"));
        assert!(bad(json!({"kind": "add_text", "text": "x", "side": "left"})).contains("needs `near`"));
        assert!(bad(json!({"kind": "add_text", "text": "x", "near": "a", "side": "up"})).contains("side"));
        assert!(bad(json!({"kind": "add_text", "text": "x", "w": 0})).contains("integer"));
        assert!(bad(json!({"kind": "add_text", "text": "x", "h": 1.5})).contains("integer"));
        assert!(bad(json!({"kind": "add_text", "text": "x", "color": "7"})).contains("color"));
        assert!(bad(json!({"kind": "add_text", "text": "x", "color": "#12345g"})).contains("color"));
        assert!(bad(json!({"kind": "add_file", "file": "../x.md"})).contains("file"));
        assert!(bad(json!({"kind": "add_file", "file": ".obsidian/app.json"})).contains("file"));
        assert!(bad(json!({"kind": "add_link", "url": "javascript:alert(1)"})).contains("url"));
        assert!(bad(json!({"kind": "add_link", "url": "https://a b"})).contains("url"));
        assert!(bad(json!({"kind": "resize", "id": "a"})).contains("`w` or `h`"));
        assert!(bad(json!({"kind": "edit_text", "id": 3, "text": "x"})).contains("string"));
        let ok = op(json!({"kind": "add_text", "text": "x", "near": "a", "side": "below", "color": "#a0B1c2", "w": 300, "h": null}));
        assert_eq!(ok.side, Some(Side::Below));
        assert_eq!(ok.h, None);
        assert_eq!(CanvasOp::parse(&ok.to_json()).unwrap(), ok);
        let e = CanvasOp::parse_all(&json!([{"kind": "delete", "id": "a"}, {"kind": "delete"}])).unwrap_err();
        assert_eq!(e.index, 1);
        assert!(CanvasOp::parse_all(&json!([])).is_err());
        assert!(CanvasOp::parse_all(&json!({})).is_err());
    }

    #[test]
    fn ops_are_validated_against_the_canvas() {
        let mut c = Canvas::parse(SAMPLE).unwrap();
        let err = |c: &mut Canvas, v: Value| c.apply_ops(&[op(v)], "s").unwrap_err().message;
        assert!(err(&mut c, json!({"kind": "edit_text", "id": "b", "text": "x"})).contains("not a text card"));
        assert!(err(&mut c, json!({"kind": "edit_text", "id": "zz", "text": "x"})).contains("no node"));
        assert!(err(&mut c, json!({"kind": "add_edge", "from_id": "a", "to_id": "zz"})).contains("zz"));
        assert!(err(&mut c, json!({"kind": "add_text", "text": "x", "near": "zz"})).contains("zz"));
        assert!(err(&mut c, json!({"kind": "move", "id": "a", "near": "a"})).contains("itself"));
        assert!(err(&mut c, json!({"kind": "delete", "id": "zz"})).contains("no node or edge"));
        assert_eq!(c.to_text(), SAMPLE, "failed ops leave the canvas alone");
    }

    #[test]
    fn apply_ops_is_atomic_and_check_ops_is_per_op() {
        let mut c = Canvas::parse(SAMPLE).unwrap();
        let ops = vec![
            op(json!({"kind": "add_text", "text": "one", "near": "a", "side": "below"})),
            op(json!({"kind": "delete", "id": "gone"})),
            op(json!({"kind": "edit_text", "id": "a", "text": "two"})),
        ];
        let e = c.apply_ops(&ops, "s").unwrap_err();
        assert_eq!(e.index, 1);
        assert_eq!(c.to_text(), SAMPLE);
        let checks = c.check_ops(&ops);
        assert!(checks[0].is_ok() && checks[1].is_err() && checks[2].is_ok());
        assert_eq!(c.to_text(), SAMPLE, "check_ops does not mutate");
        let res = c.apply_ops(&[ops[0].clone(), ops[2].clone()], "s").unwrap();
        assert_eq!(res.len(), 2);
        assert_eq!(c.node_count(), 4);
        assert_eq!(c.node("a").unwrap()["text"], json!("two"));
    }

    #[test]
    fn new_ids_are_unique_hex_and_deterministic() {
        let ops = vec![
            op(json!({"kind": "add_text", "text": "1"})),
            op(json!({"kind": "add_text", "text": "2"})),
            op(json!({"kind": "add_edge", "from_id": "a", "to_id": "b"})),
        ];
        let mut c1 = Canvas::parse(SAMPLE).unwrap();
        let mut c2 = Canvas::parse(SAMPLE).unwrap();
        let r1 = c1.apply_ops(&ops, "p7").unwrap();
        let r2 = c2.apply_ops(&ops, "p7").unwrap();
        assert_eq!(r1, r2);
        assert_eq!(c1.to_text(), c2.to_text());
        let ids: HashSet<&str> = r1.iter().map(|o| o.id.as_str()).collect();
        assert_eq!(ids.len(), 3);
        for o in &r1 {
            assert_eq!(o.id.len(), 16);
            assert!(o.id.chars().all(|ch| ch.is_ascii_hexdigit()));
        }
        let mut c3 = Canvas::parse(SAMPLE).unwrap();
        assert_ne!(c3.apply_ops(&ops, "p8").unwrap()[0].id, r1[0].id);
    }

    #[test]
    fn placement_returns_box_overlapping_no_existing_node() {
        // A crowded row: the first free slot on every side must be found
        // without touching any card.
        let mut nodes = Vec::new();
        for i in 0..5 {
            for j in 0..3 {
                nodes.push(format!(
                    r#"{{"id":"n{i}{j}","type":"text","text":"x","x":{},"y":{},"width":200,"height":100}}"#,
                    i * 260,
                    j * 140
                ));
            }
        }
        let text = format!(r#"{{"nodes":[{}]}}"#, nodes.join(","));
        for side in ["right", "left", "above", "below"] {
            let mut c = Canvas::parse(&text).unwrap();
            let o = apply(&mut c, json!({"kind": "add_text", "text": "new card", "near": "n21", "side": side}));
            let r = o.rect.unwrap();
            no_overlap(&c, &o.id, r, &[]);
            assert_eq!(r.x % STEP, 0);
            assert_eq!(r.y % STEP, 0);
            let pc = Canvas::parse(&c.to_text()).unwrap();
            assert_eq!(pc.node(&o.id).map(node_rect), Some(r));
        }
        // Empty side: lands right next to the anchor at GAP distance.
        let mut c = Canvas::parse(SAMPLE).unwrap();
        let o = apply(&mut c, json!({"kind": "add_text", "text": "x", "near": "b", "side": "right", "w": 100, "h": 100}));
        assert_eq!(o.rect.unwrap(), Rect::new(800 + GAP, 0, 100, 100));
    }

    #[test]
    fn placement_never_overlaps_on_random_canvases() {
        struct Rng(u64);
        impl Rng {
            fn next(&mut self, n: u64) -> i64 {
                let mut x = self.0;
                x ^= x >> 12;
                x ^= x << 25;
                x ^= x >> 27;
                self.0 = x;
                (x.wrapping_mul(0x2545_F491_4F6C_DD1D) % n) as i64
            }
        }
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let sides = ["right", "left", "above", "below"];
        for round in 0..60 {
            let count = 1 + rng.next(40);
            let nodes: Vec<String> = (0..count)
                .map(|i| {
                    format!(
                        r#"{{"id":"n{i}","type":"text","text":"","x":{},"y":{},"width":{},"height":{}}}"#,
                        rng.next(3000) - 1500,
                        rng.next(3000) - 1500,
                        20 + rng.next(500),
                        20 + rng.next(400)
                    )
                })
                .collect();
            let mut c = Canvas::parse(&format!(r#"{{"nodes":[{}]}}"#, nodes.join(","))).unwrap();
            for k in 0..3 {
                let near = format!("n{}", rng.next(count as u64));
                let side = sides[rng.next(4) as usize];
                let o = apply(&mut c, json!({"kind": "add_text", "text": "x".repeat(k * 50), "near": near, "side": side}));
                no_overlap(&c, &o.id, o.rect.unwrap(), &[]);
                let mv = format!("n{}", rng.next(count as u64));
                if mv != near {
                    let o = apply(&mut c, json!({"kind": "move", "id": mv, "near": near, "side": side}));
                    no_overlap(&c, &mv, o.rect.unwrap(), &[]);
                }
            }
            assert!(c.problems().is_empty(), "round {round}");
        }
    }

    #[test]
    fn placement_inside_a_group_grows_and_reports_it() {
        let mut c = grouped();
        // Right of `t` inside the inner group: no room left in h (400 wide),
        // so h grows; g is big enough already.
        let o = apply(&mut c, json!({"kind": "add_text", "text": "x", "near": "t", "side": "right", "w": 200, "h": 60}));
        let r = o.rect.unwrap();
        no_overlap(&c, &o.id, r, &["h", "g"]);
        assert_eq!(o.grown_groups.len(), 1);
        assert_eq!(o.grown_groups[0].0, "h");
        let h = node_rect(c.node("h").unwrap());
        assert!(h.contains(&r.inflate(GROUP_PAD)));
        assert_eq!(c.group_membership().last().unwrap().as_deref(), Some("h"));
        assert!(node_rect(c.node("g").unwrap()).contains(&h));
        let j = o.to_json();
        assert_eq!(j["groups_grown"][0]["id"], json!("h"));
        assert_eq!(j["box"], json!({"x": r.x, "y": r.y, "w": 200, "h": 60}));
    }

    #[test]
    fn growing_a_group_reports_captured_nodes() {
        let t = r#"{"nodes":[
            {"id":"g","type":"group","x":0,"y":0,"width":300,"height":200},
            {"id":"a","type":"text","text":"a","x":20,"y":20,"width":100,"height":60},
            {"id":"lone","type":"text","text":"l","x":360,"y":-200,"width":40,"height":40}
        ]}"#;
        let mut c = Canvas::parse(t).unwrap();
        let o = apply(&mut c, json!({"kind": "add_text", "text": "x", "near": "a", "side": "above", "w": 100, "h": 400}));
        assert_eq!(o.grown_groups.len(), 1);
        no_overlap(&c, &o.id, o.rect.unwrap(), &["g"]);
        let g = node_rect(c.node("g").unwrap());
        if g.contains(&Rect::new(360, -200, 40, 40)) {
            assert_eq!(o.captured, ["lone"]);
        } else {
            assert!(o.captured.is_empty());
        }
    }

    #[test]
    fn moving_a_group_takes_its_members_along() {
        let mut c = grouped();
        let before_t = node_rect(c.node("t").unwrap());
        let before_h = node_rect(c.node("h").unwrap());
        let o = apply(&mut c, json!({"kind": "move", "id": "h", "near": "far", "side": "below"}));
        let r = o.rect.unwrap();
        assert_eq!((r.w, r.h), (before_h.w, before_h.h));
        let t = node_rect(c.node("t").unwrap());
        assert_eq!((t.x - before_t.x, t.y - before_t.y), (r.x - before_h.x, r.y - before_h.y));
        no_overlap(&c, "h", r, &["t"]);
        assert_eq!(c.group_membership()[2].as_deref(), Some("h"));
        assert_eq!(c.edge_count(), 2, "edges bind ids and stay");
        let e = c.apply_ops(&[op(json!({"kind": "move", "id": "g", "near": "u"}))], "s").unwrap_err();
        assert!(e.message.contains("inside the group"), "{e}");
    }

    #[test]
    fn resize_reports_overlaps_and_delete_removes_edges() {
        let mut c = Canvas::parse(SAMPLE).unwrap();
        let o = apply(&mut c, json!({"kind": "resize", "id": "a", "w": 600}));
        assert_eq!(o.rect.unwrap(), Rect::new(0, 0, 600, 60));
        assert_eq!(o.overlaps, ["b"]);
        let o = apply(&mut c, json!({"kind": "delete", "id": "b"}));
        assert_eq!(o.removed_edges, ["e1"]);
        assert_eq!(c.edge_count(), 0);
        assert_eq!(c.node_count(), 2);
        let t = c.to_text();
        assert!(t.contains("\"edges\":[]"), "{t}");
        assert!(t.contains("\"metadata\":{\"version\":\"1.0-1.0\",\"frontmatter\":{}}"));
        let mut c = Canvas::parse(SAMPLE).unwrap();
        let o = apply(&mut c, json!({"kind": "delete", "id": "e1"}));
        assert!(o.removed_edges.is_empty());
        assert_eq!((c.node_count(), c.edge_count()), (3, 0));
    }

    #[test]
    fn add_edge_picks_sides_from_geometry() {
        let mut c = Canvas::parse(SAMPLE).unwrap();
        let o = apply(&mut c, json!({"kind": "add_edge", "from_id": "b", "to_id": "a", "label": "back", "color": "2"}));
        let e = c.edge(&o.id).unwrap();
        assert_eq!(e["fromSide"], json!("left"));
        assert_eq!(e["toSide"], json!("right"));
        assert_eq!(e["label"], json!("back"));
        assert_eq!(e["color"], json!("2"));
        let o = apply(&mut c, json!({"kind": "add_edge", "from_id": "a", "to_id": "c"}));
        assert_eq!(c.edge(&o.id).unwrap()["fromSide"], json!("left"), "dx -96 vs dy 95");
        // untouched edge bytes are kept
        assert!(c.to_text().contains("\t\t{\"id\":\"e1\",\"fromNode\":\"a\",\"fromSide\":\"right\",\"toNode\":\"b\",\"toSide\":\"left\",\"pathfindingMethod\":\"square\"},\n\t\t{"));
    }

    #[test]
    fn add_nodes_of_each_kind() {
        let mut c = Canvas::parse(SAMPLE).unwrap();
        let f = apply(&mut c, json!({"kind": "add_file", "file": "Notes/C.md", "near": "b", "side": "below"}));
        let l = apply(&mut c, json!({"kind": "add_link", "url": "https://x.test/a?b=1", "near": "a", "side": "left", "color": "#ff0000"}));
        assert_eq!(f.rect.unwrap().w, 400);
        let fm = c.node(&f.id).unwrap();
        assert_eq!((fm["type"].as_str(), fm["file"].as_str()), (Some("file"), Some("Notes/C.md")));
        let lm = c.node(&l.id).unwrap();
        assert_eq!(lm["url"], json!("https://x.test/a?b=1"));
        assert_eq!(lm["color"], json!("#ff0000"));
        let keys: Vec<&String> = lm.keys().collect();
        assert_eq!(keys, ["id", "type", "url", "x", "y", "width", "height", "color"]);
        assert!(l.rect.unwrap().right() <= -GAP / 2 || !l.rect.unwrap().overlaps(&Rect::new(0, 0, 250, 60)));
    }

    #[test]
    fn text_size_is_deterministic_and_bounded() {
        assert_eq!(text_size(""), (200, 60));
        assert_eq!(text_size("short"), (200, 60));
        let (w, h) = text_size(&"x".repeat(1000));
        assert_eq!(w, 480);
        assert!(h > 60 && h <= 1200 && h % STEP == 0);
        let (_, h2) = text_size("a\nb\nc\nd");
        assert_eq!(h2, round_up(4 * 24 + 36));
        assert_eq!(text_size(&"y".repeat(100_000)).1, 1200);
    }

    #[test]
    fn rect_geometry() {
        let a = Rect::new(0, 0, 10, 10);
        assert!(!a.overlaps(&Rect::new(10, 0, 5, 5)), "touching is not overlapping");
        assert!(a.overlaps(&Rect::new(9, 9, 5, 5)));
        assert!(a.contains(&Rect::new(0, 0, 10, 10)));
        assert!(!a.contains(&Rect::new(1, 1, 10, 1)));
        assert_eq!(a.union(&Rect::new(-5, 20, 1, 1)), Rect::new(-5, 0, 15, 21));
        assert_eq!(a.inflate(2), Rect::new(-2, -2, 14, 14));
        assert_eq!(a.to_json((3, -4)), json!({"x": -3, "y": 4, "w": 10, "h": 10}));
    }

    #[test]
    fn duplicate_top_level_key_falls_back_to_rewrite() {
        let t = r#"{"nodes":[],"nodes":[{"id":"a","type":"text","x":0,"y":0,"width":1,"height":1}]}"#;
        let mut c = Canvas::parse(t).unwrap();
        assert_eq!(c.to_text(), t);
        apply(&mut c, json!({"kind": "edit_text", "id": "a", "text": "x"}));
        let v: Value = serde_json::from_str(&c.to_text()).unwrap();
        assert_eq!(v["nodes"][0]["text"], json!("x"));
        assert_eq!(v["edges"], json!([]));
    }
}
