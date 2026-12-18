// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* #94 WORKSPACE MANAGER, the platform-neutral half — named layouts, Obsidian 1.13.7 core plugin
   "Workspaces" parity. Moved from the desktop src-tauri/src/wsmgr.rs (goal wasm-wsm) so desktop and
   web run the SAME parse / validate / op / size-limit code; only the file access differs:
     - desktop (src-tauri/src/wsmgr.rs) reads through vaultfs (vault-dir-fd relative, no symlink
       followed anywhere below the root, type + size checked on the opened fd) and writes with
       vaultfs::write_atomic_durable, under a process-wide lock;
     - web (crates/web backend.rs wsm_*) reads and writes over the Vault trait (OPFS), via
       read_v / mutate_v below (one page = one thread: no lock needed).

   THE FILE: <vault>/.obsidian/workspaces.json, stock's shape:
     {"workspaces": {"<name>": {main, left, right, left-ribbon?, active, ...}}, "active": "<name>"}
   Each entry is the layout object the R28 writer puts in workspace.json, MINUS `lastOpenFiles`
   (stock's getLayout() does not carry it: the recent-files list is a property of the session,
   not of a saved layout). Every key this module does not own — at the top level and inside an
   entry (a plugin's own key) — rides through untouched (serde_json preserve_order keeps the
   file order too).

   A file that EXISTS but is not a workspaces document (corrupt, half-synced, hand-edited,
   oversized) is never overwritten: a read shows it as empty, a mutation refuses with
   WSS_CORRUPT. A mutation that would grow the file past WSS_MAX_BYTES refuses with WSS_TOO_BIG. */
use serde_json::{Map, Value};

use crate::vault::{ErrKind, Vault};

pub const WSS_REL: &str = ".obsidian/workspaces.json";
/// a saved-layouts file bigger than this is not one this app wrote or will rewrite
pub const WSS_MAX_BYTES: u64 = 8 << 20;
/// the name is shown in a list and typed in a box; stock imposes no limit, a sane cap stops a paste accident
pub const WSS_NAME_MAX: usize = 200;
pub const WSS_CORRUPT: &str = "workspaces.json is not readable as a workspaces file; left untouched";
pub const WSS_TOO_BIG: &str = "workspaces.json would exceed the size limit; layout not saved (delete some workspaces)";

/// what is on disk. Absent = no file (fresh), Doc = a parsed workspaces document, Corrupt = a file
/// that exists and must not be overwritten.
#[derive(Debug)]
pub enum OnDisk {
    Absent,
    Doc(Value),
    Corrupt,
}

fn is_doc(v: &Value) -> bool {
    match v {
        Value::Object(m) => match m.get("workspaces") {
            None => true, // stock writes {"workspaces":{}, ...}; a bare {} is an empty document too
            Some(w) => w.is_object(),
        },
        _ => false,
    }
}

/// the text of an existing file -> Doc, or Corrupt if it is not a workspaces document
pub fn parse(s: &str) -> OnDisk {
    match serde_json::from_str::<Value>(s) {
        Ok(v) if is_doc(&v) => OnDisk::Doc(v),
        _ => OnDisk::Corrupt,
    }
}

/// the name rule: trimmed, non-empty, <= WSS_NAME_MAX chars, no control characters
pub fn clean_name(n: &str) -> Result<String, String> {
    let t = n.trim();
    if t.is_empty() {
        return Err("workspace name is empty".into());
    }
    if t.chars().count() > WSS_NAME_MAX {
        return Err(format!("workspace name is longer than {WSS_NAME_MAX} characters"));
    }
    if t.chars().any(char::is_control) {
        return Err("workspace name contains a control character".into());
    }
    Ok(t.to_string())
}

fn wmap(doc: &mut Value) -> &mut Map<String, Value> {
    let o = doc.as_object_mut().expect("is_doc checked");
    let w = o.entry("workspaces").or_insert_with(|| Value::Object(Map::new()));
    w.as_object_mut().expect("is_doc checked")
}

/// {"names": [...in file order], "active": "<name>" | "", "corrupt": bool} — `active` only if it names an entry
pub fn list(doc: &OnDisk) -> Value {
    let (names, active): (Vec<String>, String) = match doc {
        OnDisk::Doc(v) => {
            let names: Vec<String> = v
                .get("workspaces")
                .and_then(Value::as_object)
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default();
            let a = v.get("active").and_then(Value::as_str).unwrap_or("");
            let a = if names.iter().any(|n| n == a) { a.to_string() } else { String::new() };
            (names, a)
        }
        _ => (Vec::new(), String::new()),
    };
    serde_json::json!({ "names": names, "active": active, "corrupt": matches!(doc, OnDisk::Corrupt) })
}

pub fn get(doc: &OnDisk, name: &str) -> Option<Value> {
    match doc {
        OnDisk::Doc(v) => v.get("workspaces")?.get(name).cloned().filter(Value::is_object),
        _ => None,
    }
}

/// the pure ops: each takes the document it read and returns the document to write
pub fn op_save(mut doc: Value, name: &str, layout: &Value) -> Result<Value, String> {
    let name = clean_name(name)?;
    let Value::Object(lay) = layout else { return Err("layout is not an object".into()) };
    if !lay.get("main").is_some_and(Value::is_object) {
        return Err("layout has no main area".into());
    }
    let mut e = lay.clone();
    e.shift_remove("lastOpenFiles"); // stock's getLayout() does not save it (session state, not layout)
    // keys we do not own that an older save of this name carried (a plugin's key; a stale mtime is dropped)
    // survive an overwrite: the new layout replaces the layout, not the entry's foreign keys
    if let Some(Value::Object(old)) = wmap(&mut doc).get(&name) {
        for (k, v) in old {
            if !e.contains_key(k) && !matches!(k.as_str(), "main" | "left" | "right" | "left-ribbon" | "active" | "mtime") {
                e.insert(k.clone(), v.clone());
            }
        }
    }
    wmap(&mut doc).insert(name.clone(), Value::Object(e)); // existing key: replaced IN PLACE (order kept)
    doc.as_object_mut().unwrap().insert("active".into(), Value::String(name));
    Ok(doc)
}

pub fn op_delete(mut doc: Value, name: &str) -> Result<Value, String> {
    if wmap(&mut doc).shift_remove(name).is_none() {
        return Err(format!("no workspace named {name:?}"));
    }
    let o = doc.as_object_mut().unwrap();
    if o.get("active").and_then(Value::as_str) == Some(name) {
        o.insert("active".into(), Value::String(String::new()));
    }
    Ok(doc)
}

pub fn op_rename(mut doc: Value, from: &str, to: &str) -> Result<Value, String> {
    let to = clean_name(to)?;
    if from == to {
        return Ok(doc);
    }
    let w = wmap(&mut doc);
    if !w.contains_key(from) {
        return Err(format!("no workspace named {from:?}"));
    }
    if w.contains_key(&to) {
        return Err(format!("a workspace named {to:?} already exists"));
    }
    // rebuild to keep the entry at its position (a rename is not a move to the end of the list)
    let old = std::mem::take(w);
    for (k, v) in old {
        if k == from {
            w.insert(to.clone(), v);
        } else {
            w.insert(k, v);
        }
    }
    let o = doc.as_object_mut().unwrap();
    if o.get("active").and_then(Value::as_str) == Some(from) {
        o.insert("active".into(), Value::String(to));
    }
    Ok(doc)
}

pub fn op_activate(mut doc: Value, name: &str) -> Result<Value, String> {
    if !wmap(&mut doc).contains_key(name) {
        return Err(format!("no workspace named {name:?}"));
    }
    doc.as_object_mut().unwrap().insert("active".into(), Value::String(name.to_string()));
    Ok(doc)
}

/// The wsm_op command's op, checked BEFORE the file is read (desktop wsm_op_in's order: a bad op or a
/// missing argument is reported as such, whatever is on disk).
/// op: "save" (name, layout) | "delete" (name) | "rename" (name -> to) | "activate" (name)
#[derive(Debug, Clone, Copy)]
pub enum Op<'a> {
    Save(&'a Value),
    Delete,
    Rename(&'a str),
    Activate,
}

impl<'a> Op<'a> {
    pub fn parse(op: &str, to: Option<&'a str>, layout: Option<&'a Value>) -> Result<Op<'a>, String> {
        match op {
            "save" => Ok(Op::Save(layout.ok_or("save: no layout")?)),
            "delete" => Ok(Op::Delete),
            "rename" => Ok(Op::Rename(to.ok_or("rename: no new name")?)),
            "activate" => Ok(Op::Activate),
            _ => Err(format!("wsm_op: unknown op {op:?}")),
        }
    }
    pub fn apply(self, doc: Value, name: &str) -> Result<Value, String> {
        match self {
            Op::Save(l) => op_save(doc, name, l),
            Op::Delete => op_delete(doc, name),
            Op::Rename(t) => op_rename(doc, name, t),
            Op::Activate => op_activate(doc, name),
        }
    }
}

/// the document a mutation starts from: Absent = a fresh empty one; Corrupt is refused, never replaced
pub fn base(d: OnDisk) -> Result<Value, String> {
    match d {
        OnDisk::Absent => Ok(serde_json::json!({ "workspaces": {}, "active": "" })),
        OnDisk::Doc(v) => Ok(v),
        OnDisk::Corrupt => Err(WSS_CORRUPT.into()),
    }
}

/// the bytes to write. A file over the cap reads as Corrupt and then refuses every op: never write one.
/// The old file stays in place (still readable); delete/rename never grow it, so they keep working.
pub fn encode(out: &Value) -> Result<Vec<u8>, String> {
    let bytes = serde_json::to_vec_pretty(out).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > WSS_MAX_BYTES {
        return Err(WSS_TOO_BIG.into());
    }
    Ok(bytes)
}

/// read the file over the Vault trait (web: OPFS). Missing = Absent; a directory, an oversized or
/// non-UTF-8 file, an unreadable one or a non-document = Corrupt (the desktop reader's verdicts).
pub async fn read_v(v: &dyn Vault) -> OnDisk {
    match v.stat(WSS_REL).await {
        Ok(None) => return OnDisk::Absent,
        Ok(Some(m)) if m.is_dir || m.size > WSS_MAX_BYTES => return OnDisk::Corrupt,
        Ok(Some(_)) => {}
        Err(e) if e.kind == ErrKind::NotFound => return OnDisk::Absent,
        Err(_) => return OnDisk::Corrupt,
    }
    match v.read(WSS_REL).await {
        Ok(b) if b.len() as u64 > WSS_MAX_BYTES => OnDisk::Corrupt,
        Ok(b) => match String::from_utf8(b) {
            Ok(s) => parse(&s),
            Err(_) => OnDisk::Corrupt,
        },
        Err(e) if e.kind == ErrKind::NotFound => OnDisk::Absent,
        Err(_) => OnDisk::Corrupt,
    }
}

/// read, apply `op` to entry `name`, write — over the Vault trait. Returns the new list().
pub async fn mutate_v(v: &dyn Vault, op: Op<'_>, name: &str) -> Result<Value, String> {
    let out = op.apply(base(read_v(v).await)?, name)?;
    let bytes = encode(&out)?;
    v.mkdir(".obsidian").await.map_err(|e| e.to_string())?;
    v.write(WSS_REL, &bytes).await.map_err(|e| e.to_string())?;
    Ok(list(&OnDisk::Doc(out)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::{block_ready, MemVault};
    use serde_json::json;

    fn lay(f: &str) -> Value {
        json!({"main": {"id": "m", "type": "split", "children": [{"id": "t", "type": "tabs", "children": [
            {"id": "l1", "type": "leaf", "state": {"type": "markdown", "state": {"file": f, "mode": "source", "source": false}}}]}],
            "direction": "vertical"}, "left": {"id": "L", "type": "split", "children": []}, "active": "l1",
            "lastOpenFiles": [f]})
    }
    fn names(r: &Value) -> Vec<String> {
        r["names"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect()
    }
    fn m(v: &MemVault, op: &str, name: &str, to: Option<&str>, l: Option<&Value>) -> Result<Value, String> {
        let op = Op::parse(op, to, l)?;
        block_ready(mutate_v(v, op, name))
    }
    fn file(v: &MemVault) -> String {
        block_ready(v.read_string(WSS_REL)).unwrap()
    }

    #[test]
    fn vault_save_load_rename_delete_roundtrip() {
        let v = MemVault::new();
        assert!(matches!(block_ready(read_v(&v)), OnDisk::Absent));
        assert_eq!(list(&block_ready(read_v(&v))), json!({"names": [], "active": "", "corrupt": false}));
        let r = m(&v, "save", "A", None, Some(&lay("a.md"))).unwrap();
        assert_eq!(names(&r), ["A"]);
        assert_eq!(r["active"], "A");
        m(&v, "save", "B", None, Some(&lay("b.md"))).unwrap();
        let a = get(&block_ready(read_v(&v)), "A").unwrap();
        assert_eq!(a["main"]["children"][0]["children"][0]["state"]["state"]["file"], "a.md");
        assert!(a.get("lastOpenFiles").is_none(), "a saved layout carries no lastOpenFiles (stock getLayout)");
        let r = m(&v, "save", "A", None, Some(&lay("c.md"))).unwrap();
        assert_eq!(names(&r), ["A", "B"], "overwrite keeps position");
        let r = m(&v, "rename", "A", Some("Z"), None).unwrap();
        assert_eq!(names(&r), ["Z", "B"]);
        assert_eq!(r["active"], "Z");
        assert!(m(&v, "rename", "Z", Some("B"), None).is_err(), "rename onto an existing name is refused");
        let r = m(&v, "delete", "Z", None, None).unwrap();
        assert_eq!(names(&r), ["B"]);
        assert_eq!(r["active"], "", "deleting the active workspace clears active");
        let r = m(&v, "activate", "B", None, None).unwrap();
        assert_eq!(r["active"], "B");
        assert_eq!(list(&block_ready(read_v(&v))), r, "the file says what the op returned");
        assert!(m(&v, "delete", "nope", None, None).is_err());
    }

    #[test]
    fn op_args_checked_before_the_file() {
        let v = MemVault::new();
        block_ready(v.write(WSS_REL, b"{not json")).unwrap();
        assert_eq!(m(&v, "save", "A", None, None).unwrap_err(), "save: no layout");
        assert_eq!(m(&v, "rename", "A", None, None).unwrap_err(), "rename: no new name");
        assert_eq!(m(&v, "frob", "A", None, None).unwrap_err(), "wsm_op: unknown op \"frob\"");
    }

    #[test]
    fn stock_shape_round_trips_and_foreign_keys_survive() {
        let v = MemVault::new();
        let stock = r#"{"workspaces":{"Writing":{"main":{"id":"a","type":"split","children":[],"direction":"vertical"},"left":{"id":"b","type":"split","children":[]},"left-ribbon":{"hiddenItems":{"canvas:Create new canvas":false}},"active":"x","mtime":"2025-01-01T00:00:00+01:00","plug":1}},"active":"Writing","zz":true}"#;
        block_ready(v.write(WSS_REL, stock.as_bytes())).unwrap();
        let r = list(&block_ready(read_v(&v)));
        assert_eq!(names(&r), ["Writing"]);
        assert_eq!(r["active"], "Writing");
        // activate rewrites the stock document: every key and the key order survive
        m(&v, "activate", "Writing", None, None).unwrap();
        let back: Value = serde_json::from_str(&file(&v)).unwrap();
        let orig: Value = serde_json::from_str(stock).unwrap();
        assert_eq!(back, orig);
        let keys: Vec<_> = back["workspaces"]["Writing"].as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["main", "left", "left-ribbon", "active", "mtime", "plug"]);
        m(&v, "save", "Writing", None, Some(&lay("a.md"))).unwrap();
        let OnDisk::Doc(d) = block_ready(read_v(&v)) else { panic!() };
        assert_eq!(d["zz"], true, "unknown top-level key kept");
        assert_eq!(d["workspaces"]["Writing"]["plug"], 1, "an entry's foreign key survives an overwrite");
        assert!(d["workspaces"]["Writing"].get("mtime").is_none(), "a stale mtime is dropped");
    }

    #[test]
    fn corrupt_or_odd_files_are_never_overwritten() {
        let bads: [&[u8]; 4] = [b"{not json", b"[1,2]", b"{\"workspaces\":[1]}", b"\xff\xfe{}"];
        for bad in bads {
            let v = MemVault::new();
            block_ready(v.write(WSS_REL, bad)).unwrap();
            assert!(matches!(block_ready(read_v(&v)), OnDisk::Corrupt));
            assert_eq!(list(&block_ready(read_v(&v)))["corrupt"], true);
            assert_eq!(m(&v, "save", "A", None, Some(&lay("a.md"))).unwrap_err(), WSS_CORRUPT);
            assert_eq!(m(&v, "delete", "A", None, None).unwrap_err(), WSS_CORRUPT);
            assert_eq!(block_ready(v.read(WSS_REL)).unwrap(), bad, "left byte-identical");
        }
        // a directory where the file should be
        let v = MemVault::new();
        block_ready(v.mkdir(WSS_REL)).unwrap();
        assert!(matches!(block_ready(read_v(&v)), OnDisk::Corrupt));
        assert_eq!(m(&v, "save", "A", None, Some(&lay("a.md"))).unwrap_err(), WSS_CORRUPT);
    }

    #[test]
    fn size_cap_on_read_and_write() {
        let v = MemVault::new();
        let mk = |pad: &str| json!({"workspaces": {"big": {"main": {"id": "m", "type": "split", "children": []}, "pad": pad}}, "active": "big"});
        let l0 = serde_json::to_vec_pretty(&mk("")).unwrap().len() as u64;
        let before = serde_json::to_vec_pretty(&mk(&"x".repeat((WSS_MAX_BYTES - l0 - 50) as usize))).unwrap();
        block_ready(v.write(WSS_REL, &before)).unwrap();
        assert!(matches!(block_ready(read_v(&v)), OnDisk::Doc(_)));
        assert_eq!(m(&v, "save", "A", None, Some(&lay("a.md"))).unwrap_err(), WSS_TOO_BIG);
        assert_eq!(block_ready(v.read(WSS_REL)).unwrap(), before, "refused save leaves the file byte-identical");
        assert_eq!(names(&m(&v, "delete", "big", None, None).unwrap()), Vec::<String>::new(), "shrinking ops keep working");
        // a valid document one byte over the cap is not read
        let mut b = br#"{"workspaces":{"s":{}},"active":"s"}"#.to_vec();
        b.resize(WSS_MAX_BYTES as usize + 1, b' ');
        block_ready(v.write(WSS_REL, &b)).unwrap();
        assert!(matches!(block_ready(read_v(&v)), OnDisk::Corrupt));
    }

    #[test]
    fn names_and_layout_validated() {
        assert!(clean_name("  ").is_err());
        assert!(clean_name("a\nb").is_err());
        assert!(clean_name(&"x".repeat(WSS_NAME_MAX + 1)).is_err());
        assert_eq!(clean_name("  Writing ").unwrap(), "Writing");
        let d = json!({"workspaces": {}});
        assert!(op_save(d.clone(), "A", &json!([1])).is_err());
        assert!(op_save(d, "A", &json!({"left": {}})).is_err());
        assert!(matches!(parse("{}"), OnDisk::Doc(_)), "a bare {{}} is an empty document");
        assert!(matches!(parse("null"), OnDisk::Corrupt));
    }
}
