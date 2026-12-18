// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* bookmarks — the .obsidian/bookmarks.json model, moved from the desktop main.rs
   so the desktop and web front ends share it. Pure: parse/emit strings, tree
   edits. Reading and writing the file is the front end's (it owns the Vault). */
use crate::graphcfg::{GRAPH_BOOL_KEYS, GRAPH_NUM_KEYS};
use crate::render::is_pdf_target;


/* R9.4 bookmarks live in vault/.obsidian/bookmarks.json — Obsidian's OWN
   file, read and written in Obsidian 1.13.7's schema, because opensidian is a
   drop-in replacement (operator decision 2026-09-19, goal bmcompat). The
   shape is MEASURED, not remembered — docs/recon-bmcompat/README.md, every
   claim named after its capture:

     { "items": [ ... ] }                          top level: an OBJECT
     { "type": "file",  "ctime": N, "path": "Projects/Roadmap.md" }
     { "type": "file",  ..., "title": "Zet" }      title LAST, only when typed
     { "type": "group", "ctime": N, "items": [...], "title": "Work" }

   2-space indent, NO trailing newline (last byte `}`), key order per TYPE,
   nesting is `items` and nothing else. Obsidian's `path` is our R9.4 name +
   ".md" (recon §6): the name stays the model, the ".md" is spelled only at
   this file boundary. A file entry whose path is NOT *.md, and any entry of
   a type we do not model (Obsidian's `search`, a future 1.14 type) rides
   through read -> edit -> write as an OPAQUE value, content-equal. UNKNOWN
   KEYS ROUND-TRIP (criterion 4): Obsidian itself preserves per-entry keys it
   does not recognise and drops top-level ones (recon §5, 32-editdone); we
   preserve BOTH — never the app that lost someone's future 1.14 key.

   The old v0.12/v1 dotfile is IGNORED whenever Obsidian's file exists: never
   read, never written, never deleted (criterion 5's one sentence, as
   behaviour — r4x_a_pre_existing_opensidian_bookmarks_file_is_ignored).
   AMENDED by goal opensidian (2026-09-30, rename migration): in a vault with
   NO .obsidian/bookmarks.json yet, the old .rustidian-bookmarks is copied to
   .opensidian-bookmarks (migrate.rs) and READ in its v0.12 grammar, so a
   v0.15 user's bookmarks survive the upgrade. read_bm_tree, below. */
pub const BM_FILE: &str = ".obsidian/bookmarks.json";
/// Obsidian's default for a freshly created group, MEASURED, not remembered
/// (docs/recon-bmfolder/README.md, `03-newgroup.png`).
pub const BM_NEW_GROUP: &str = "Untitled group";

/// what a node carries that our model does not AUTHOR: Obsidian's ctime
/// (preserved verbatim; minted only for nodes we create) and every key a
/// newer Obsidian wrote that we do not know — kept in FILE order
/// (serde_json's preserve_order) and re-emitted after the keys we do author,
/// which is where Obsidian itself re-serialises them (32-editdone).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BmExtra {
    pub ctime: Option<serde_json::Number>,
    pub keys: Vec<(String, serde_json::Value)>,
}

impl BmExtra {
    /// a node we create gets its ctime exactly as Obsidian mints one: unix
    /// millis (26-moved.bookmarks.json).
    pub fn now() -> Self {
        let ms = crate::clock::now_ms();
        BmExtra { ctime: Some(serde_json::Number::from(ms)), keys: Vec::new() }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum BmNode {
    /// a bookmarked note: `name` is the R9.4 vault-relative NAME; on disk it
    /// is Obsidian's `path` = name + ".md". `title` is Obsidian's optional display
    /// alias — we never author one, we never lose one.
    File { name: String, title: Option<String>, x: BmExtra },
    /// issue #44: a bookmarked PDF. `path` is Obsidian's `path` verbatim (it
    /// keeps its extension). Painted, and a click opens it in the PDF view; it
    /// is never a note NAME, so list_bookmarks and the rename walk skip it.
    /// issue #31: every other FILE path stock bookmarks the same way — a canvas, a base, any
    /// plugin file (docs/recon-bm31 D3). One variant: a PDF is the `.pdf` case of it.
    Path { path: String, title: Option<String>, x: BmExtra },
    /// issue #31: stock's `{"type":"graph","ctime","title","options"}` (D1), plus our `local`
    /// key for a local graph (D2). `options`/`local` ride in `x.keys`, in file order, so a
    /// stock item is re-emitted byte-for-byte; the pane reads them off `graph_spec`.
    Graph { title: Option<String>, x: BmExtra },
    /// issue #579: stock's `{"type":"folder","ctime","path"}` — a bookmarked FOLDER. `path` is the
    /// vault-relative folder path (no trailing slash). Painted with `folder: true`; a click reveals it
    /// in the explorer; a moved folder takes it along (bm_folder_moved).
    Folder { path: String, title: Option<String>, x: BmExtra },
    Group { title: String, items: Vec<BmNode>, x: BmExtra },
    /// an entry our model cannot express — Obsidian's `search`, a non-.md path,
    /// a future type. Not painted, not addressable, written back verbatim.
    Opaque(serde_json::Value),
}

impl BmNode {
    pub fn file(name: impl Into<String>) -> Self {
        BmNode::File { name: name.into(), title: None, x: BmExtra::now() }
    }
    pub fn group(title: impl Into<String>, items: Vec<BmNode>) -> Self {
        BmNode::Group { title: title.into(), items, x: BmExtra::now() }
    }
}

/* one PAINTED ROW. The pane renders this vector top to bottom and indents by
   `depth`, so the UI never walks a tree and cannot invent an order the file
   does not have; `kind` is "f" or "g" and R4X.5 `[bmt:]` publishes exactly
   this pair per row. */
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize)]
pub struct BmRow {
    pub kind: String,
    pub depth: usize,
    pub name: String,
    /// the TEXT the row paints — Obsidian's measured rule (R4X.17, recon-bmcompat
    /// §5 shot 30-afterinject.png): a file row is labelled by its `title` when
    /// it has one, by the basename of the name when it has none; a group row
    /// by its title. `name` stays the click/open key; `label` is only paint.
    pub label: String,
    /// treefold: a GROUP's ctime as text, so the UI can key its fold record
    /// "item-<ctime>" like stock's `<vaultId>-bookmarks-folds`. None for files and
    /// for a group without a numeric ctime (folds in memory only, not persisted).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ctime: Option<String>,
    /// issue #44: a PDF bookmark (`name` = its vault path, extension kept)
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pdf: bool,
    /// issue #31: a non-note FILE row (canvas, base, plugin file; a PDF too): `name` is its vault
    /// path, extension kept, and the click opens it in its own view
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub path: bool,
    /// issue #31: a GRAPH row — `{options, local}` off the item, what the click reopens
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graph: Option<serde_json::Value>,
    /// issue #579: a FOLDER row — `name` is the folder's vault path, the click reveals it
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub folder: bool,
}

/* the ONE parser, and it is TOLERANT by construction: a body that is not
   JSON, or whose `items` is not an array, reads as the EMPTY tree; an entry
   we cannot model reads as Opaque and is CARRIED, never dropped. There is no
   version branch — the only format this parser has ever read is Obsidian's. */
pub fn parse_bm_tree(body: &str) -> Vec<BmNode> {
    let v: serde_json::Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    match v.get("items").and_then(|i| i.as_array()) {
        Some(a) => a.iter().map(bm_node_of).collect(),
        None => Vec::new(),
    }
}

/// one JSON entry -> one node. Keys our model AUTHORS are lifted out; every
/// other key lands in `x.keys` unchanged, in file order. A `ctime`/`title`
/// of the wrong JSON type is NOT lifted — it stays an unknown key, because
/// re-typing someone's value is as much data loss as dropping it.
pub fn bm_node_of(v: &serde_json::Value) -> BmNode {
    let obj = match v.as_object() {
        Some(o) => o,
        None => return BmNode::Opaque(v.clone()),
    };
    let ctime = obj.get("ctime").and_then(|c| c.as_number()).cloned();
    match obj.get("type").and_then(|t| t.as_str()).unwrap_or("") {
        "file" => {
            // Obsidian's `path` is our name + ".md" (recon §6); any other path
            // (canvas, bare) is not expressible as an R9.4 name -> opaque; a
            // `.pdf` path is a Pdf node (issue #44)
            let path = obj.get("path").and_then(|p| p.as_str()).unwrap_or("");
            let name = path.strip_suffix(".md").filter(|n| !n.is_empty());
            if name.is_none() && !bm_is_file_path(path) {
                return BmNode::Opaque(v.clone());
            }
            let title = obj.get("title").and_then(|t| t.as_str()).map(str::to_string);
            let keys = obj
                .iter()
                .filter(|(k, _)| {
                    !(k.as_str() == "type"
                        || k.as_str() == "path"
                        || (k.as_str() == "ctime" && ctime.is_some())
                        || (k.as_str() == "title" && title.is_some()))
                })
                .map(|(k, val)| (k.clone(), val.clone()))
                .collect();
            let x = BmExtra { ctime, keys };
            match name {
                Some(n) => BmNode::File { name: n.to_string(), title, x },
                None => BmNode::Path { path: path.to_string(), title, x },
            }
        }
        "folder" => {
            // issue #579: a folder path we can address (safe_rel: no "..", no dot component, not
            // absolute) is a Folder node; anything else is carried verbatim, never painted
            let path = match obj.get("path").and_then(|p| p.as_str()) {
                Some(p) if bm_is_folder_path(p) => p.to_string(),
                _ => return BmNode::Opaque(v.clone()),
            };
            let title = obj.get("title").and_then(|t| t.as_str()).map(str::to_string);
            let keys = obj
                .iter()
                .filter(|(k, _)| {
                    !(k.as_str() == "type"
                        || k.as_str() == "path"
                        || (k.as_str() == "ctime" && ctime.is_some())
                        || (k.as_str() == "title" && title.is_some()))
                })
                .map(|(k, val)| (k.clone(), val.clone()))
                .collect();
            BmNode::Folder { path, title, x: BmExtra { ctime, keys } }
        }
        "group" => {
            // a group whose title is not a string or whose items is not an
            // array is not ours to reshape: carry it whole
            let title = match obj.get("title").and_then(|t| t.as_str()) {
                Some(t) => t.to_string(),
                None => return BmNode::Opaque(v.clone()),
            };
            let items: Vec<BmNode> = match obj.get("items").and_then(|i| i.as_array()) {
                Some(a) => a.iter().map(bm_node_of).collect(),
                None => return BmNode::Opaque(v.clone()),
            };
            let keys = obj
                .iter()
                .filter(|(k, _)| {
                    !(k.as_str() == "type"
                        || k.as_str() == "items"
                        || k.as_str() == "title"
                        || (k.as_str() == "ctime" && ctime.is_some()))
                })
                .map(|(k, val)| (k.clone(), val.clone()))
                .collect();
            BmNode::Group { title, items, x: BmExtra { ctime, keys } }
        }
        "graph" => {
            // a non-string title or a non-object options/local is not ours to reshape
            let title = match obj.get("title") {
                None => None,
                Some(serde_json::Value::String(t)) => Some(t.clone()),
                Some(_) => return BmNode::Opaque(v.clone()),
            };
            if ["options", "local"].iter().any(|k| obj.get(*k).is_some_and(|o| !o.is_object())) {
                return BmNode::Opaque(v.clone());
            }
            let keys = obj
                .iter()
                .filter(|(k, _)| {
                    !(k.as_str() == "type" || k.as_str() == "title" || (k.as_str() == "ctime" && ctime.is_some()))
                })
                .map(|(k, val)| (k.clone(), val.clone()))
                .collect();
            BmNode::Graph { title, x: BmExtra { ctime, keys } }
        }
        _ => BmNode::Opaque(v.clone()),
    }
}

/// issue #31: a file path stock bookmarks as `{"type":"file","path"}` that is not a note:
/// a basename with a stem and an extension (`Board.canvas`, `Notes.base`, `a/Paper.pdf`).
/// A bare `.pdf` or an extensionless path stays opaque, as before.
pub fn bm_is_file_path(path: &str) -> bool {
    let base = path.rsplit('/').next().unwrap_or(path);
    matches!(base.rfind('.'), Some(i) if i > 0 && i + 1 < base.len()) && !path.ends_with(".md")
}

/// issue #579: a folder bookmark's path — vault-relative, every component a plain non-dot name
/// (the same rule the desktop safe_rel enforces for every vault write), no trailing slash
pub fn bm_is_folder_path(path: &str) -> bool {
    !path.ends_with('/') && !path.contains('\\') && safe_rel_ok(path)
}

/// the desktop main.rs safe_rel rule as a predicate (core has no vault write): non-empty, every
/// std::path component Normal and not starting with '.' — so no "..", no ".", no root, no prefix
fn safe_rel_ok(name: &str) -> bool {
    let mut any = false;
    for c in std::path::Path::new(name).components() {
        match c {
            std::path::Component::Normal(s) if !s.to_string_lossy().starts_with('.') => any = true,
            _ => return false,
        }
    }
    any
}

/// issue #31: the default label stock gives a graph bookmark (recon-bmactive Q4, s1-bookmarks.json)
pub const BM_GRAPH_TITLE: &str = "Untitled Graph";

/// the graph item's `options` + `local` as the pane needs them to reopen it, plus the item's own
/// `ctime` + `title` as read (null when absent): issue #118's write-back key (bm_graph_patch)
pub fn bm_graph_spec(title: Option<&str>, x: &BmExtra) -> serde_json::Value {
    let get = |k: &str| x.keys.iter().find(|(kk, _)| kk == k).map(|(_, v)| v.clone());
    serde_json::json!({
        "options": get("options").unwrap_or_else(|| serde_json::json!({})),
        "local": get("local").unwrap_or(serde_json::Value::Null),
        "ctime": x.ctime.clone(),
        "title": title,
    })
}


/* the v0.12 LINE grammar of the old dotfile (read-only now; its writer is
   gone since goal bmcompat): one entry per line in pre-order, one TAB per
   depth, ":g:"+title opens a group, ":f:" escapes a file name that starts
   with ':'. TOLERANT: a depth deeper than previous+1 is clamped, a depth with
   no group open is top level, blank lines are skipped. */
pub fn parse_legacy_bm(body: &str) -> Vec<BmNode> {
    fn push(root: &mut Vec<BmNode>, open: &mut [(String, Vec<BmNode>)], n: BmNode) {
        match open.last_mut() {
            Some(top) => top.1.push(n),
            None => root.push(n),
        }
    }
    fn close(root: &mut Vec<BmNode>, open: &mut Vec<(String, Vec<BmNode>)>) {
        if let Some((title, items)) = open.pop() {
            push(root, open, BmNode::group(title, items));
        }
    }
    let (mut root, mut open): (Vec<BmNode>, Vec<(String, Vec<BmNode>)>) = (Vec::new(), Vec::new());
    let (mut prev, mut first) = (0usize, true);
    for line in body.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let want = line.bytes().take_while(|b| *b == b'\t').count();
        let rest = &line[want..];
        let mut d = want.min(if first { 0 } else { prev + 1 });
        while open.len() > d {
            close(&mut root, &mut open);
        }
        d = d.min(open.len());
        match rest.strip_prefix(":g:") {
            Some(t) => open.push((t.to_string(), Vec::new())),
            None => push(&mut root, &mut open, BmNode::file(rest.strip_prefix(":f:").unwrap_or(rest))),
        }
        prev = d;
        first = false;
    }
    while !open.is_empty() {
        close(&mut root, &mut open);
    }
    root
}

/* the ONE serializer. bm_value_of spells the KEY ORDER Obsidian writes — per
   type: file = type,ctime,path[,title]; group = type,ctime,items,title;
   unknown keys AFTER the authored ones, in file order, which is where Obsidian
   itself re-serialises them (32-editdone.bookmarks.json) — and serde_json's
   pretty printer spells the layout Obsidian uses: 2-space indent, ": "
   separator, NO trailing newline (32-editdone.bookmarks.json, last byte `}`
   — od -c verified at fixture-commit time).
   Nothing else may turn a tree into bytes. */
pub fn bm_value_of(n: &BmNode) -> serde_json::Value {
    use serde_json::{Map, Value};
    match n {
        BmNode::Opaque(v) => v.clone(),
        BmNode::File { title, x, .. } | BmNode::Path { title, x, .. } => {
            let path = match n {
                BmNode::File { name, .. } => format!("{name}.md"),
                BmNode::Path { path, .. } => path.clone(),
                _ => unreachable!(),
            };
            let mut m = Map::new();
            m.insert("type".into(), Value::String("file".into()));
            if let Some(c) = &x.ctime {
                m.insert("ctime".into(), Value::Number(c.clone()));
            }
            m.insert("path".into(), Value::String(path));
            if let Some(t) = title {
                m.insert("title".into(), Value::String(t.clone()));
            }
            for (k, v) in &x.keys {
                m.insert(k.clone(), v.clone());
            }
            Value::Object(m)
        }
        BmNode::Folder { path, title, x } => {
            // stock's key order: type, ctime, path, title, then ours/unknown keys as read
            let mut m = Map::new();
            m.insert("type".into(), Value::String("folder".into()));
            if let Some(c) = &x.ctime {
                m.insert("ctime".into(), Value::Number(c.clone()));
            }
            m.insert("path".into(), Value::String(path.clone()));
            if let Some(t) = title {
                m.insert("title".into(), Value::String(t.clone()));
            }
            for (k, v) in &x.keys {
                m.insert(k.clone(), v.clone());
            }
            Value::Object(m)
        }
        BmNode::Graph { title, x } => {
            // stock's key order: type, ctime, title, options (s1-bookmarks.json), then ours/unknown keys as read
            let mut m = Map::new();
            m.insert("type".into(), Value::String("graph".into()));
            if let Some(c) = &x.ctime {
                m.insert("ctime".into(), Value::Number(c.clone()));
            }
            if let Some(t) = title {
                m.insert("title".into(), Value::String(t.clone()));
            }
            for (k, v) in &x.keys {
                m.insert(k.clone(), v.clone());
            }
            Value::Object(m)
        }
        BmNode::Group { title, items, x } => {
            let mut m = Map::new();
            m.insert("type".into(), Value::String("group".into()));
            if let Some(c) = &x.ctime {
                m.insert("ctime".into(), Value::Number(c.clone()));
            }
            m.insert("items".into(), Value::Array(items.iter().map(bm_value_of).collect()));
            m.insert("title".into(), Value::String(title.clone()));
            for (k, v) in &x.keys {
                m.insert(k.clone(), v.clone());
            }
            Value::Object(m)
        }
    }
}

pub fn bm_emit(tree: &[BmNode], top: &[(String, serde_json::Value)]) -> String {
    let mut root = serde_json::Map::new();
    root.insert("items".into(), serde_json::Value::Array(tree.iter().map(bm_value_of).collect()));
    for (k, v) in top {
        if k != "items" {
            root.insert(k.clone(), v.clone());
        }
    }
    serde_json::to_string_pretty(&serde_json::Value::Object(root))
        .unwrap_or_else(|_| "{\n  \"items\": []\n}".to_string())
}


/* DERIVED VIEW: the `f` payloads in pre-order — exactly what list_bookmarks
   has always returned, and what every r9_8_* test asserts against unedited. */
pub fn bm_names(nodes: &[BmNode], out: &mut Vec<String>) {
    for n in nodes {
        match n {
            BmNode::File { name, .. } => out.push(name.clone()),
            BmNode::Group { items, .. } => bm_names(items, out),
            BmNode::Opaque(_) | BmNode::Path { .. } | BmNode::Graph { .. } | BmNode::Folder { .. } => {} // not a name — carried, not listed
        }
    }
}


pub fn bm_rows_in(nodes: &[BmNode], depth: usize, out: &mut Vec<BmRow>) {
    for n in nodes {
        match n {
            BmNode::File { name, title, .. } => {
                // R4X.17 (recon-bmcompat §5, 30-afterinject.png): title when
                // typed, else basename minus ".md" — never the full path.
                // issue #101: an empty title (stock writes `"title": ""`) is no title
                let label = title
                    .clone()
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| name.rsplit('/').next().unwrap_or(name).to_string());
                out.push(BmRow { kind: "f".into(), depth, name: name.clone(), label, ..Default::default() });
            }
            BmNode::Path { path, title, .. } => {
                // issue #44: `name` is the vault path the click opens in the PDF view
                // PR #57 review: stock writes `"title": ""` (STOCK.md) — an empty title paints the basename
                let label = title
                    .clone()
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path).to_string());
                out.push(BmRow { kind: "f".into(), depth, name: path.clone(), label, pdf: is_pdf_target(path), path: true, ..Default::default() });
            }
            BmNode::Folder { path, title, .. } => {
                // issue #579: title when typed, else the folder's own name
                let label = title
                    .clone()
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path).to_string());
                out.push(BmRow { kind: "f".into(), depth, name: path.clone(), label, folder: true, ..Default::default() });
            }
            BmNode::Group { title, items, x } => {
                let ctime = x.ctime.as_ref().map(|c| c.to_string());
                out.push(BmRow { kind: "g".into(), depth, name: title.clone(), label: title.clone(), ctime, ..Default::default() });
                bm_rows_in(items, depth + 1, out);
            }
            BmNode::Graph { title, x } => {
                // issue #31: stock paints the title; "Untitled Graph" is stock's default (D1)
                let label = title.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| BM_GRAPH_TITLE.to_string());
                out.push(BmRow { kind: "f".into(), depth, name: label.clone(), label, graph: Some(bm_graph_spec(title.as_deref(), x)), ..Default::default() });
            }
            BmNode::Opaque(_) => {} // preserved on disk, never painted
        }
    }
}

pub fn bm_rows_of(tree: &[BmNode]) -> Vec<BmRow> {
    let mut out = Vec::new();
    bm_rows_in(tree, 0, &mut out);
    out
}

/* Rows are addressed by INDEX into that pre-order vector, never by title: two
   sibling groups may carry the same title — measured on Obsidian, `05-nest.png` —
   so a title is not a key. bm_path_of turns a row index into the chain of
   child indices that reaches it. */
pub fn bm_path_of(tree: &[BmNode], ix: usize) -> Option<Vec<usize>> {
    fn walk(nodes: &[BmNode], target: usize, seen: &mut usize, path: &mut Vec<usize>) -> bool {
        for (i, n) in nodes.iter().enumerate() {
            if matches!(n, BmNode::Opaque(_)) {
                continue; // never painted, so never numbered — but `i` still
                          // counts it: paths stay RAW child indices
            }
            path.push(i);
            if *seen == target {
                return true;
            }
            *seen += 1;
            if let BmNode::Group { items, .. } = n {
                if walk(items, target, seen, path) {
                    return true;
                }
            }
            path.pop();
        }
        false
    }
    let mut path = Vec::new();
    let mut seen = 0usize;
    walk(tree, ix, &mut seen, &mut path).then_some(path)
}

pub fn bm_at<'a>(tree: &'a [BmNode], path: &[usize]) -> Option<&'a BmNode> {
    let (last, rest) = path.split_last()?;
    let mut cur = tree;
    for &i in rest {
        cur = match cur.get(i)? {
            BmNode::Group { items, .. } => items,
            _ => return None,
        };
    }
    cur.get(*last)
}

pub fn bm_at_mut<'a>(tree: &'a mut Vec<BmNode>, path: &[usize]) -> Option<&'a mut BmNode> {
    let (last, rest) = path.split_last()?;
    let mut cur: &mut Vec<BmNode> = tree;
    for &i in rest {
        cur = match cur.get_mut(i)? {
            BmNode::Group { items, .. } => items,
            _ => return None,
        };
    }
    cur.get_mut(*last)
}

pub fn bm_take(tree: &mut Vec<BmNode>, path: &[usize]) -> Option<BmNode> {
    let (last, rest) = path.split_last()?;
    let mut cur: &mut Vec<BmNode> = tree;
    for &i in rest {
        cur = match cur.get_mut(i)? {
            BmNode::Group { items, .. } => items,
            _ => return None,
        };
    }
    (*last < cur.len()).then(|| cur.remove(*last))
}

/* ---- the four STRUCTURAL operations, pure so the tests drive them directly.
   NONE of them takes a vault path, calls the Index, fs::rename, create_note_in
   or delete_note_in: a group organises NAMES and never touches a .md on disk
   (R4X.2, criterion 6 — which the phase proves with a byte comparison). ---- */

pub fn bm_group_new_in(tree: &mut Vec<BmNode>, parent: Option<usize>) -> Result<(), String> {
    let node = BmNode::group(BM_NEW_GROUP, Vec::new());
    match parent {
        None => {
            tree.push(node);
            Ok(())
        }
        Some(ix) => {
            let p = bm_path_of(tree, ix).ok_or("no such row")?;
            match bm_at_mut(tree, &p) {
                Some(BmNode::Group { items, .. }) => {
                    items.push(node);
                    Ok(())
                }
                _ => Err("parent row is not a group".to_string()),
            }
        }
    }
}

pub fn bm_group_rename_in(tree: &mut Vec<BmNode>, ix: usize, title: &str) -> Result<(), String> {
    let p = bm_path_of(tree, ix).ok_or("no such row")?;
    match bm_at_mut(tree, &p) {
        Some(BmNode::Group { title: t, .. }) => {
            *t = title.to_string();
            Ok(())
        }
        _ => Err("that row is not a group".to_string()),
    }
}


/* issue #101 — a FILE bookmark's "Rename" (stock 1.13.7, docs/recon-bmmenu 06..08):
   it edits the bookmark's DISPLAY TITLE in bookmarks.json — the file on disk and
   every tab on it are untouched. Addressed by ROW INDEX, like the group verbs.
   An empty (or all-blank) title CLEARS the key, so the row paints the basename
   again (R4X.17) instead of an empty label. A group row is bm_group_rename's. */
pub fn bm_title_in(tree: &mut Vec<BmNode>, ix: usize, title: &str) -> Result<(), String> {
    let p = bm_path_of(tree, ix).ok_or("no such row")?;
    let t = title.trim();
    let new = if t.is_empty() { None } else { Some(t.to_string()) };
    match bm_at_mut(tree, &p) {
        Some(BmNode::File { title: tt, .. })
        | Some(BmNode::Path { title: tt, .. })
        | Some(BmNode::Folder { title: tt, .. })
        | Some(BmNode::Graph { title: tt, .. }) => {
            *tt = new;
            Ok(())
        }
        Some(BmNode::Group { .. }) => Err("that row is a group (bm_group_rename)".to_string()),
        _ => Err("that row has no title".to_string()),
    }
}

/* R4X.3 — delete takes the SUBTREE and re-parents nothing, copied from Obsidian
   deliberately (`23-del-menu.png` -> `24-deleted.png`), and it deletes NAMES:
   the notes behind them are still on disk afterwards. */
pub fn bm_group_delete_in(tree: &mut Vec<BmNode>, ix: usize) -> Result<(), String> {
    let p = bm_path_of(tree, ix).ok_or("no such row")?;
    match bm_at(tree, &p) {
        Some(BmNode::Group { .. }) => {}
        _ => return Err("that row is not a group".to_string()),
    }
    bm_take(tree, &p).map(|_| ()).ok_or_else(|| "no such row".to_string())
}

/* `into: None` is the SUPERSET over Obsidian (doc §4): move back out, to the end
   of the top level. Both endpoints are resolved BEFORE the detach, because
   removing a row renumbers its siblings. */
pub fn bm_move_in_tree(tree: &mut Vec<BmNode>, ix: usize, into: Option<usize>) -> Result<(), String> {
    let src = bm_path_of(tree, ix).ok_or("no such row")?;
    let dst = match into {
        None => None,
        Some(d) => {
            let p = bm_path_of(tree, d).ok_or("no such group")?;
            match bm_at(tree, &p) {
                Some(BmNode::Group { .. }) => {}
                _ => return Err("target row is not a group".to_string()),
            }
            if p.len() >= src.len() && p[..src.len()] == src[..] {
                return Err("cannot move a row into itself".to_string());
            }
            Some(p)
        }
    };
    let node = bm_take(tree, &src).ok_or("no such row")?;
    match dst {
        None => tree.push(node),
        Some(mut p) => {
            let lvl = src.len() - 1; // the detach shifted src's later siblings
            if p.len() > lvl && p[..lvl] == src[..lvl] && p[lvl] > src[lvl] {
                p[lvl] -= 1;
            }
            match bm_at_mut(tree, &p) {
                Some(BmNode::Group { items, .. }) => items.push(node),
                _ => {
                    tree.push(node); // never lose the row we detached
                    return Err("target group vanished".to_string());
                }
            }
        }
    }
    Ok(())
}

/* bmactive — "Bookmark the active tab..." on a GROUP row (recon-bmactive F2/F3):
   a NEW file item, appended as the LAST child of the target group (after any
   nested group), fresh ctime, `title` only when the user typed one. An already
   bookmarked note is DUPLICATED, never moved (F3: Obsidian does exactly that, in
   the same group, another group and from the top level). `into: None` is the
   R4X.7 chooser's "(top level)" superset: the end of the top level. */
pub fn bm_add_in(tree: &mut Vec<BmNode>, into: Option<usize>, name: &str, title: Option<&str>) -> Result<(), String> {
    if name.is_empty() {
        return Err("no active note to bookmark".to_string());
    }
    let mut node = BmNode::file(name);
    if let (BmNode::File { title: t, .. }, Some(s)) = (&mut node, title.filter(|s| !s.is_empty())) {
        *t = Some(s.to_string());
    }
    match into {
        None => {
            tree.push(node);
            Ok(())
        }
        Some(ix) => {
            let p = bm_path_of(tree, ix).ok_or("no such group")?;
            match bm_at_mut(tree, &p) {
                Some(BmNode::Group { items, .. }) => {
                    items.push(node);
                    Ok(())
                }
                _ => Err("target row is not a group".to_string()),
            }
        }
    }
}

/* bmdrag — the two painted<->raw maps the drag commit needs. Rows and slots in
   the PANE number only painted nodes, but bm_path_of's paths and the items
   vecs are RAW: an Opaque node (the Obsidian-written fixture's search entry, anything the
   model cannot express) occupies a raw index the pane never shows. A drop
   names a PAINTED slot, so it must be translated before Vec::insert or a
   fixture carrying opaques lands the row one off. */
pub fn bm_painted_ix(list: &[BmNode], raw: usize) -> usize {
    list[..raw].iter().filter(|n| !matches!(n, BmNode::Opaque(_))).count()
}
pub fn bm_raw_slot(list: &[BmNode], pos: usize) -> usize {
    let mut painted = 0usize;
    for (i, n) in list.iter().enumerate() {
        if matches!(n, BmNode::Opaque(_)) {
            continue;
        }
        if painted == pos {
            return i; // insert BEFORE the painted node currently in slot pos
        }
        painted += 1;
    }
    list.len() // pos == painted len: append after everything, opaques included
}

/* bmdrag — the drag gesture's commit: a POSITIONAL insert. bm_move_in_tree can
   only PUSH (the Edit modal's semantics, doc §4); a drop names an exact slot,
   so this fn shares its helpers and its refusal predicate and inserts at
   `pos`, a PAINTED slot among `parent`'s children (parent None = top level).
   A refusal Err returns BEFORE bm_apply ever writes: the file is not touched,
   not even rewritten with identical bytes — recon-bmdrag case 6 measured Obsidian
   bumping mtime on a refused drop, so the phase asserts BYTES and both pass.
   Both endpoints are resolved BEFORE the detach, then two fixups, because
   removing the source renumbers (a) a destination group sitting after it at
   the same level (raw path component) and (b) the slot itself on a
   same-parent move — fixup (b) is the one-line break negctl-bmdrag deletes. */
pub fn bm_drag_in_tree(tree: &mut Vec<BmNode>, ix: usize, parent: Option<usize>, mut pos: usize) -> Result<(), String> {
    let src = bm_path_of(tree, ix).ok_or("no such row")?;
    let dst = match parent {
        None => None,
        Some(g) => {
            let p = bm_path_of(tree, g).ok_or("no such group")?;
            match bm_at(tree, &p) {
                Some(BmNode::Group { .. }) => {}
                _ => return Err("target row is not a group".to_string()),
            }
            if p.len() >= src.len() && p[..src.len()] == src[..] {
                return Err("cannot move a row into itself".to_string());
            }
            Some(p)
        }
    };
    let lvl = src.len() - 1;
    // src's painted index among its own siblings, read BEFORE the detach
    let src_painted = {
        let sib: &[BmNode] = if lvl == 0 {
            tree
        } else {
            match bm_at(tree, &src[..lvl]) {
                Some(BmNode::Group { items, .. }) => items,
                _ => return Err("no such row".to_string()),
            }
        };
        bm_painted_ix(sib, src[lvl])
    };
    let node = bm_take(tree, &src).ok_or("no such row")?;
    let dstp = dst.map(|mut p| {
        if p.len() > lvl && p[..lvl] == src[..lvl] && p[lvl] > src[lvl] {
            p[lvl] -= 1; // fixup (a): the detach shifted src's later siblings
        }
        p
    });
    let same_list = match &dstp {
        None => lvl == 0,
        Some(p) => p.len() == lvl && p[..] == src[..lvl],
    };
    if same_list && src_painted < pos {
        pos -= 1; // fixup (b): the slot was numbered against the pre-detach list
    }
    let items: &mut Vec<BmNode> = match &dstp {
        None => tree,
        Some(p) => match bm_at_mut(tree, p) {
            Some(BmNode::Group { items, .. }) => items,
            _ => {
                tree.push(node); // never lose the row we detached
                return Err("target group vanished".to_string());
            }
        },
    };
    let raw = bm_raw_slot(items, pos); // never exceeds items.len() by construction
    items.insert(raw, node);
    Ok(())
}

/* tab-bookmark — a TAB dropped on the bookmarks pane: a NEW file item at an
   exact PAINTED slot, the drop vocabulary bm_drag_in_tree speaks (parent None
   = top level, `pos` a painted slot among parent's children, translated by
   bm_raw_slot so an Opaque sibling never shifts the landing by one). Unlike
   bm_add_in (the group menu, which DUPLICATES per recon-bmactive F3), a drag
   of a note that is already bookmarked anywhere in the tree is REFUSED: the
   gesture means "remember this tab", and a second identical row adds nothing.
   The Err returns before bm_apply writes, so the refusal is byte-level. */
pub fn bm_add_at_in(tree: &mut Vec<BmNode>, parent: Option<usize>, pos: usize, name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("no note to bookmark".to_string());
    }
    let mut have = Vec::new();
    bm_names(tree, &mut have);
    if have.iter().any(|n| n == name) {
        return Err("already bookmarked".to_string());
    }
    let items: &mut Vec<BmNode> = match parent {
        None => tree,
        Some(g) => {
            let p = bm_path_of(tree, g).ok_or("no such group")?;
            match bm_at_mut(tree, &p) {
                Some(BmNode::Group { items, .. }) => items,
                _ => return Err("target row is not a group".to_string()),
            }
        }
    };
    let raw = bm_raw_slot(items, pos); // past the end = append, opaques included
    items.insert(raw, BmNode::file(name));
    Ok(())
}

/* issue #31 — a VIEW bookmark: the item the UI built for a tab ({"type":"graph","options",
   "local"?} for a graph, {"type":"file","path"} for a canvas / plugin file / note) as ONE
   node, through the one parser so it is exactly what a read of the same bytes gives. Keys
   come out in stock's order (type, ctime, title, then the rest as sent); the ctime is
   minted here. A graph always carries a title (stock D1: "Untitled Graph" when none typed);
   anything the model would carry as Opaque is refused — the pane could not paint it. */
/// #250 (audit F-3 B): a graph bookmark's `options` / `local` keep only the
/// graph option keys (graph.json's own: GRAPH_NUM_KEYS, GRAPH_BOOL_KEYS,
/// scale, search, colorGroups; plus the local graph's depth / link toggles,
/// and the local graph's `file`). The UI builds `options` from the whole
/// graph_settings() object, so without this any foreign key in graph.json
/// would be copied into bookmarks.json, a file that leaves with the next sync.
pub const BM_GRAPH_LOCAL_KEYS: [&str; 4] = ["localJumps", "localBacklinks", "localForelinks", "localInterlinks"];
pub fn bm_graph_keep(k: &str, v: &serde_json::Value) -> serde_json::Value {
    let known = |x: &str| {
        GRAPH_NUM_KEYS.contains(&x) || GRAPH_BOOL_KEYS.contains(&x) || BM_GRAPH_LOCAL_KEYS.contains(&x) || matches!(x, "scale" | "search" | "colorGroups")
    };
    let keep = |o: &serde_json::Map<String, serde_json::Value>, file: bool| {
        serde_json::Value::Object(o.iter().filter(|(x, _)| known(x) || (file && *x == "file")).map(|(x, y)| (x.clone(), y.clone())).collect())
    };
    match (k, v) {
        ("options", serde_json::Value::Object(o)) => keep(o, false),
        ("local", serde_json::Value::Object(o)) => keep(o, true),
        _ => v.clone(),
    }
}

pub fn bm_view_node(item: &serde_json::Value, title: Option<&str>) -> Result<BmNode, String> {
    use serde_json::{Map, Value};
    let o = item.as_object().ok_or("a bookmark item is an object")?;
    let ty = o.get("type").and_then(Value::as_str).unwrap_or("");
    if ty != "graph" && ty != "file" {
        return Err(format!("cannot bookmark a {ty:?} item"));
    }
    let mut m = Map::new();
    m.insert("type".into(), Value::String(ty.into()));
    if let Some(c) = BmExtra::now().ctime {
        m.insert("ctime".into(), Value::Number(c));
    }
    let typed = title.filter(|t| !t.is_empty()).map(str::to_string);
    let t = typed.or_else(|| o.get("title").and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_string));
    match (ty, t) {
        ("graph", t) => {
            m.insert("title".into(), Value::String(t.unwrap_or_else(|| BM_GRAPH_TITLE.to_string())));
        }
        (_, Some(t)) => {
            m.insert("title".into(), Value::String(t));
        }
        _ => {}
    }
    for (k, v) in o {
        if !matches!(k.as_str(), "type" | "ctime" | "title") {
            m.insert(k.clone(), if ty == "graph" { bm_graph_keep(k, v) } else { v.clone() });
        }
    }
    let n = bm_node_of(&Value::Object(m));
    if matches!(n, BmNode::Opaque(_) | BmNode::Group { .. }) {
        return Err("this item cannot be shown in the bookmarks pane".to_string());
    }
    Ok(n)
}

/// the vault path a node's file item names (a note -> name + ".md"), for the drag's dup refusal
pub fn bm_node_path(n: &BmNode) -> Option<String> {
    match n {
        BmNode::File { name, .. } => Some(format!("{name}.md")),
        BmNode::Path { path, .. } => Some(path.clone()),
        // issue #579: a folder keys with a trailing "/" so it never equals a file of the same name
        BmNode::Folder { path, .. } => Some(format!("{path}/")),
        _ => None,
    }
}
pub fn bm_has_path(nodes: &[BmNode], p: &str) -> bool {
    nodes.iter().any(|n| match n {
        BmNode::Group { items, .. } => bm_has_path(items, p),
        _ => bm_node_path(n).as_deref() == Some(p),
    })
}

/* issue #31: the Add bookmark modal's Save for a view (bm_add_in's placement: the end of
   the top level, or the LAST child of group row `into`). */
pub fn bm_add_view_in(tree: &mut Vec<BmNode>, into: Option<usize>, item: &serde_json::Value, title: Option<&str>) -> Result<(), String> {
    let node = bm_view_node(item, title)?;
    match into {
        None => {
            tree.push(node);
            Ok(())
        }
        Some(ix) => {
            let p = bm_path_of(tree, ix).ok_or("no such group")?;
            match bm_at_mut(tree, &p) {
                Some(BmNode::Group { items, .. }) => {
                    items.push(node);
                    Ok(())
                }
                _ => Err("target row is not a group".to_string()),
            }
        }
    }
}

/* issue #31: a VIEW tab dropped on the pane (bm_add_at_in's slot vocabulary). A file item
   already bookmarked anywhere is refused like a note (the drag means "remember this tab");
   a graph item never is — two graph bookmarks with different settings are two views. */
pub fn bm_add_view_at_in(tree: &mut Vec<BmNode>, parent: Option<usize>, pos: usize, item: &serde_json::Value) -> Result<(), String> {
    let node = bm_view_node(item, None)?;
    if let Some(p) = bm_node_path(&node) {
        if bm_has_path(tree, &p) {
            return Err("already bookmarked".to_string());
        }
    }
    let items: &mut Vec<BmNode> = match parent {
        None => tree,
        Some(g) => {
            let p = bm_path_of(tree, g).ok_or("no such group")?;
            match bm_at_mut(tree, &p) {
                Some(BmNode::Group { items, .. }) => items,
                _ => return Err("target row is not a group".to_string()),
            }
        }
    };
    let raw = bm_raw_slot(items, pos);
    items.insert(raw, node);
    Ok(())
}

/* issue #118 (operator ruling 2026-11-15): a graph tab OPENED FROM a graph bookmark writes its
   parameter edits back to THAT item. The item is addressed by what the row carried when it
   was clicked — ctime + title + global/local — never by row index (a drag moves it, the
   index shifts; the item is still the same one). Exactly one match or nothing: a deleted,
   renamed or re-created bookmark refuses, and the UI stops writing back (never re-creates).
   `opts` merges into `options`, `lopts` (only stock's four local keys) into `local`, each key
   overwritten in place; every other key, the title and the position are kept. */
pub const BM_LG_KEYS: [&str; 4] = ["localJumps", "localBacklinks", "localForelinks", "localInterlinks"];
pub fn bm_graph_find(nodes: &[BmNode], ctime: Option<&serde_json::Number>, title: Option<&str>, local: bool, at: &mut Vec<usize>, hits: &mut Vec<Vec<usize>>) {
    for (i, n) in nodes.iter().enumerate() {
        at.push(i);
        match n {
            BmNode::Group { items, .. } => bm_graph_find(items, ctime, title, local, at, hits),
            BmNode::Graph { title: t, x } => {
                let is_local = x.keys.iter().any(|(k, v)| k == "local" && v.is_object());
                if x.ctime.as_ref() == ctime && t.as_deref() == title && is_local == local {
                    hits.push(at.clone());
                }
            }
            _ => {}
        }
        at.pop();
    }
}
pub fn bm_merge_key(x: &mut BmExtra, key: &str, patch: &serde_json::Map<String, serde_json::Value>) {
    if patch.is_empty() {
        return;
    }
    match x.keys.iter_mut().find(|(k, _)| k == key) {
        Some((_, serde_json::Value::Object(m))) => {
            for (k, v) in patch {
                m.insert(k.clone(), v.clone()); // preserve_order: an existing key keeps its slot
            }
        }
        Some((_, v)) => *v = serde_json::Value::Object(patch.clone()),
        None => x.keys.push((key.to_string(), serde_json::Value::Object(patch.clone()))),
    }
}
pub fn bm_graph_patch_in(
    tree: &mut Vec<BmNode>,
    ctime: Option<&serde_json::Number>,
    title: Option<&str>,
    local: bool,
    opts: &serde_json::Map<String, serde_json::Value>,
    lopts: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), String> {
    if let Some(k) = lopts.keys().find(|k| !BM_LG_KEYS.contains(&k.as_str())) {
        return Err(format!("not a local graph key: {k:?}"));
    }
    if let Some(k) = opts.keys().find(|k| BM_LG_KEYS.contains(&k.as_str())) {
        return Err(format!("{k:?} belongs in local"));
    }
    if !local && !lopts.is_empty() {
        return Err("a global graph bookmark has no local keys".to_string());
    }
    let mut hits = Vec::new();
    bm_graph_find(tree, ctime, title, local, &mut Vec::new(), &mut hits);
    if hits.len() != 1 {
        return Err("the graph bookmark is gone".to_string());
    }
    match bm_at_mut(tree, &hits[0]) {
        Some(BmNode::Graph { x, .. }) => {
            bm_merge_key(x, "options", opts);
            bm_merge_key(x, "local", lopts);
            Ok(())
        }
        _ => Err("the graph bookmark is gone".to_string()),
    }
}

/* issue #31: the canvas / plugin-file toggle (tab menu, explorer menu): OFF drops the first
   node with that path at any depth, ON appends a Path node at the top level. */
pub fn bm_toggle_path_in(tree: &mut Vec<BmNode>, path: &str) -> Result<(), String> {
    if bm_drop_first_path(tree, path) {
        return Ok(());
    }
    if !bm_is_file_path(path) {
        return Err("not a file path".to_string());
    }
    tree.push(BmNode::Path { path: path.to_string(), title: None, x: BmExtra::now() });
    Ok(())
}


/* R4X.4 (criterion 5) — IN PLACE, wherever the entry SITS: the payload of the
   matching `f` node is replaced and the node does not move, so a bookmark
   inside a group keeps its GROUP and its index within that group. Rebuilding a
   flat list here (what this function used to do) would silently flatten the
   whole tree on the next rename — exactly the bug the clause exists to forbid.
   Any OTHER entry equal to `old` or to `new`, at any depth, is dropped: that
   is the stale-bookmark collapse R9.8 already required. Returns whether the
   old name was found at all, because "not bookmarked" means NO write. */
pub fn bm_rename_walk(tree: &mut Vec<BmNode>, old: &str, new: &str) -> bool {
    fn walk(nodes: &mut Vec<BmNode>, old: &str, new: &str, done: &mut bool, moved: &mut bool) {
        let mut i = 0;
        while i < nodes.len() {
            let mut drop = false;
            match &mut nodes[i] {
                BmNode::File { name: n, .. } => {
                    if !*done && n == old {
                        *n = new.to_string();
                        *done = true;
                    } else if n == old || n == new {
                        drop = true;
                    }
                }
                BmNode::Group { items, .. } => walk(items, old, new, done, moved),
                // issue #31 (D2): a local-graph bookmark follows its renamed CENTRE note; every one
                // of them does (stock keeps no second rule), and none is ever dropped
                BmNode::Graph { x, .. } => {
                    let (o, n) = (format!("{old}.md"), format!("{new}.md"));
                    for (k, v) in x.keys.iter_mut() {
                        if k == "local" && v.get("file").and_then(|f| f.as_str()) == Some(o.as_str()) {
                            v["file"] = serde_json::Value::String(n.clone());
                            *moved = true;
                        }
                    }
                }
                BmNode::Opaque(_) | BmNode::Path { .. } | BmNode::Folder { .. } => {} // not a name; never followed, never dropped
            }
            if drop {
                nodes.remove(i);
            } else {
                i += 1;
            }
        }
    }
    let (mut done, mut moved) = (false, false);
    walk(tree, old, new, &mut done, &mut moved);
    done || moved
}

/* issue #31 — a non-note FILE that changes its path (a canvas renamed or moved through
   canvas_io) takes its bookmarks with it, IN PLACE, every match at any depth: stock
   follows the rename (FINDINGS rename). No match = no write, as rename_bookmark_in. */
pub fn bm_rename_path_walk(nodes: &mut [BmNode], old: &str, new: &str) -> bool {
    let mut hit = false;
    for n in nodes.iter_mut() {
        match n {
            BmNode::Path { path, .. } if path == old => {
                *path = new.to_string();
                hit = true;
            }
            BmNode::Group { items, .. } => hit |= bm_rename_path_walk(items, old, new),
            _ => {}
        }
    }
    hit
}

/* toggle_bookmark keeps its by-NAME signature (R9.4/R20.4): toggling ON
   appends at the TOP level, toggling OFF removes the first pre-order match AT
   WHATEVER DEPTH IT SITS — a bookmark inside a group is un-bookmarked from
   inside that group, and the group stays. */
pub fn bm_toggle_in(tree: &mut Vec<BmNode>, name: &str) {
    // issue #44 (PR #57 review): a PDF row's "Remove" toggles its vault PATH. A note bookmark of
    // that name still wins (unchanged behaviour); only when there is none is a Pdf node with that
    // exact path dropped — never appended as a bogus "x.pdf.md" note bookmark.
    if !bm_drop_first_name(tree, name) && !(is_pdf_target(name) && bm_drop_first_path(tree, name)) {
        tree.push(BmNode::file(name));
    }
}

/* issue #579: the explorer's folder "Bookmark" / "Remove bookmark". OFF drops the first Folder node
   with that path at any depth; ON appends one at the top level. The path must be an addressable
   vault folder path (bm_is_folder_path) — nothing outside the vault, no dot folder. */
pub fn bm_toggle_folder_in(tree: &mut Vec<BmNode>, path: &str) -> Result<(), String> {
    fn drop(nodes: &mut Vec<BmNode>, path: &str) -> bool {
        for i in 0..nodes.len() {
            if matches!(&nodes[i], BmNode::Folder { path: p, .. } if p == path) {
                nodes.remove(i);
                return true;
            }
            if let BmNode::Group { items, .. } = &mut nodes[i] {
                if drop(items, path) {
                    return true;
                }
            }
        }
        false
    }
    if drop(tree, path) {
        return Ok(());
    }
    if !bm_is_folder_path(path) {
        return Err("not a vault folder path".to_string());
    }
    tree.push(BmNode::Folder { path: path.to_string(), title: None, x: BmExtra::now() });
    Ok(())
}

/* issue #579: a folder that moved from `old` to `new` takes its folder bookmarks along — the
   folder itself and every bookmarked folder below it — IN PLACE (position and group kept), like
   rename_bookmark_path_in does for a file. The notes/files inside follow through their own move
   commands (move_note / move_file / canvas_io), one by one. Returns whether anything changed. */
pub fn bm_folder_moved_walk(nodes: &mut [BmNode], old: &str, new: &str) -> bool {
    let mut hit = false;
    let pre = format!("{old}/");
    for n in nodes.iter_mut() {
        match n {
            BmNode::Folder { path, .. } if path == old => {
                *path = new.to_string();
                hit = true;
            }
            BmNode::Folder { path, .. } if path.starts_with(&pre) => {
                *path = format!("{new}/{}", &path[pre.len()..]);
                hit = true;
            }
            BmNode::Group { items, .. } => hit |= bm_folder_moved_walk(items, old, new),
            _ => {}
        }
    }
    hit
}

pub fn bm_drop_first_path(nodes: &mut Vec<BmNode>, path: &str) -> bool {
    for i in 0..nodes.len() {
        if matches!(&nodes[i], BmNode::Path { path: p, .. } if p == path) {
            nodes.remove(i);
            return true;
        }
        if let BmNode::Group { items, .. } = &mut nodes[i] {
            if bm_drop_first_path(items, path) {
                return true;
            }
        }
    }
    false
}

pub fn bm_drop_first_name(nodes: &mut Vec<BmNode>, name: &str) -> bool {
    for i in 0..nodes.len() {
        if matches!(&nodes[i], BmNode::File { name: n, .. } if n == name) {
            nodes.remove(i);
            return true;
        }
        if let BmNode::Group { items, .. } = &mut nodes[i] {
            if bm_drop_first_name(items, name) {
                return true;
            }
        }
    }
    false
}

/// the TOP-LEVEL keys we do not author, read off the current file body so a
/// write preserves them. Obsidian DROPS these (recon §5); we keep them — the
/// strictly more conservative choice — re-emitted after `items`.
pub fn top_extra_of(body: &str) -> Vec<(String, serde_json::Value)> {
    match serde_json::from_str::<serde_json::Value>(body) {
        Ok(serde_json::Value::Object(o)) => o.into_iter().filter(|(k, _)| k != "items").collect(),
        _ => Vec::new(),
    }
}

/// the note names in pre-order (list_bookmarks / toggle_bookmark's result)
pub fn names_of(tree: &[BmNode]) -> Vec<String> {
    let mut out = Vec::new();
    bm_names(tree, &mut out);
    out
}

/* issue #31: the row menu's Remove for a row that has no NAME to toggle (a graph item; a
   canvas / plugin-file path): THAT row's node leaves, wherever it sits. A group row is refused
   here (bm_group_delete owns it, with its subtree). */
pub fn bm_remove_in(tree: &mut Vec<BmNode>, ix: usize) -> Result<(), String> {
    let p = bm_path_of(tree, ix).ok_or("no such row")?;
    if matches!(bm_at(tree, &p), Some(BmNode::Group { .. })) {
        return Err("a group row is deleted with Delete".to_string());
    }
    bm_take(tree, &p).map(|_| ()).ok_or_else(|| "no such row".to_string())
}

