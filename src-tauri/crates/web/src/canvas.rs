// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* canvas_io / canvas_attach over the Vault trait — the web twin of src-tauri
   canvasfs.rs (same ops, same named errors, same byte-stable round trip). The
   JSON rules (canvas / media names, relink, empty document) are core canvas,
   shared with the desktop; only the file access differs: the desktop goes
   through its fd-based vaultfs, the web through OPFS.

     list | media | read | write | create | rename | trash | links | relink

   Paths: no NUL, backslash, drive letter, percent-encoded traversal, absolute
   form or dot component (desktop vaultfs::plugin_rel), no hidden component and
   a `.canvas` leaf (canvas_rel). The Vault trait creates parent folders on
   write; the desktop does not, so create / rename / attach check the parent. */
use opensidian_core::canvas::{is_canvas, is_empty_doc, is_excal_leaf, is_media, relink_text, ATTACH_EXT, ATTACH_MAX, CANVAS_MAX, EXCAL_MAX, EXT, TRASH};
use opensidian_core::vault::parent;
use opensidian_core::{b64, ErrKind, Vault, VaultError};
use serde_json::{json, Value};

/// desktop vaultfs PLUGIN_PATH_MAX
const PATH_MAX: usize = 4096;
/// desktop vaultfs MAX_WALK_DEPTH
const MAX_DEPTH: usize = 256;

fn err(op: &str, path: &str, why: &str) -> String {
    format!("{why}, canvas {op} '{path}'")
}

/// a VaultError -> "CODE: message, op 'path'" (desktop vaultfs::plugin_err)
fn verr(op: &str, path: &str, e: &VaultError) -> String {
    let code = match e.kind {
        ErrKind::NotFound => "ENOENT",
        ErrKind::Exists => "EEXIST",
        ErrKind::NotADir => "ENOTDIR",
        ErrKind::IsADir => "EISDIR",
        ErrKind::InvalidPath => return format!("EPERM: vault-escape refused, {op} '{path}' ({e})"),
        ErrKind::Unsupported | ErrKind::Io => "EIO",
    };
    format!("{code}: {e}, {op} '{path}'")
}

/// desktop vaultfs::plugin_rel on a string: the normalised vault path or the refusal
fn plugin_rel(op: &str, s: &str) -> Result<String, String> {
    let r = |why: &str| format!("EPERM: vault-escape refused, {op} '{}' ({why})", s.replace('\0', "\\0"));
    if s.len() > PATH_MAX {
        return Err(r("path too long"));
    }
    if s.contains('\0') {
        return Err(r("NUL in path"));
    }
    if s.contains('\\') {
        return Err(r("backslash (Windows/UNC form)"));
    }
    let b = s.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return Err(r("drive-letter path"));
    }
    let low = s.to_ascii_lowercase();
    if ["%2e", "%2f", "%5c", "%00", "%25"].iter().any(|p| low.contains(p)) {
        return Err(r("percent-encoded traversal"));
    }
    if s.starts_with('/') {
        return Err(r("absolute host path"));
    }
    let mut out: Vec<&str> = Vec::new();
    for c in s.split('/') {
        match c {
            "" => {}
            "." | ".." => return Err(r("dot component")),
            _ => out.push(c),
        }
    }
    if out.len() > MAX_DEPTH {
        return Err(r("path too deep"));
    }
    Ok(out.join("/"))
}

/// a vault path with no hidden component, or the refusal; returns (path, leaf)
fn visible_rel(op: &str, path: &str, what: &str) -> Result<(String, String), String> {
    let rel = plugin_rel(op, path)?;
    let Some(leaf) = rel.rsplit('/').next().filter(|l| !l.is_empty()).map(str::to_string) else {
        return Err(err(op, path, &format!("EINVAL: not a {what} path")));
    };
    if rel.split('/').any(|c| c.starts_with('.')) {
        return Err(err(op, path, "EPERM: hidden path component"));
    }
    Ok((rel, leaf))
}

/// vault path of a canvas file, or the refusal (desktop canvasfs::canvas_rel)
pub fn canvas_rel(op: &str, path: &str) -> Result<String, String> {
    let (rel, leaf) = visible_rel(op, path, "canvas")?;
    if !leaf.ends_with(EXT) || leaf.len() == EXT.len() {
        return Err(err(op, path, "EINVAL: not a .canvas file"));
    }
    Ok(rel)
}

/// every regular file under the root whose name passes `keep`, no hidden
/// component walked or listed, sorted (desktop canvasfs list / media)
pub async fn list_by(v: &dyn Vault, keep: fn(&str) -> bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![(String::new(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = v.list(&dir).await else { continue };
        for e in entries {
            if e.name.starts_with('.') {
                continue;
            }
            let rel = if dir.is_empty() { e.name.clone() } else { format!("{dir}/{}", e.name) };
            if e.meta.is_dir {
                if depth + 1 < MAX_DEPTH {
                    stack.push((rel, depth + 1));
                }
            } else if keep(&e.name) {
                out.push(rel);
            }
        }
    }
    out.sort();
    out
}

async fn exists(v: &dyn Vault, op: &str, path: &str, rel: &str) -> Result<bool, String> {
    v.stat(rel).await.map(|m| m.is_some()).map_err(|e| verr(op, path, &e))
}

/// the parent folder must exist (the desktop never creates one here)
async fn need_parent(v: &dyn Vault, op: &str, path: &str, rel: &str) -> Result<(), String> {
    match v.stat(parent(rel)).await {
        Ok(Some(m)) if m.is_dir => Ok(()),
        Ok(Some(_)) => Err(err(op, path, "ENOTDIR: parent is not a folder")),
        Ok(None) => Err(err(op, path, "ENOENT: no such folder")),
        Err(e) => Err(verr(op, path, &e)),
    }
}

async fn need_file(v: &dyn Vault, op: &str, path: &str, rel: &str) -> Result<(), String> {
    match v.stat(rel).await {
        Ok(Some(m)) if !m.is_dir => Ok(()),
        Ok(Some(_)) => Err(err(op, path, "EISDIR: not a file")),
        Ok(None) => Err(err(op, path, "ENOENT: no such file")),
        Err(e) => Err(verr(op, path, &e)),
    }
}

/// a canvas file's bytes, refused over CANVAS_MAX
async fn read_capped(v: &dyn Vault, op: &str, path: &str, rel: &str) -> Result<Vec<u8>, String> {
    match v.stat(rel).await {
        Ok(Some(m)) if m.is_dir => return Err(err(op, path, "EISDIR: not a file")),
        Ok(Some(m)) if m.size > CANVAS_MAX => return Err(err(op, path, "EFBIG: canvas too large")),
        Ok(Some(_)) => {}
        Ok(None) => return Err(err(op, path, "ENOENT: no such file")),
        Err(e) => return Err(verr(op, path, &e)),
    }
    v.read(rel).await.map_err(|e| verr(op, path, &e))
}

/// one canvas_io op. Returns the desktop's value shapes.
pub async fn op(v: &dyn Vault, op: &str, path: &str, data: Option<&str>) -> Result<Value, String> {
    match op {
        "list" => return Ok(json!(list_by(v, is_canvas).await)),
        "media" => return Ok(json!(list_by(v, is_media).await)),
        "links" => {
            let mut m = serde_json::Map::new();
            for c in list_by(v, is_canvas).await {
                let Ok(b) = read_capped(v, op, &c, &c).await else { continue };
                let Ok(doc) = serde_json::from_slice::<Value>(&b) else { continue };
                let mut fs: Vec<String> = doc
                    .get("nodes")
                    .and_then(Value::as_array)
                    .map(|ns| {
                        ns.iter()
                            .filter(|n| n.get("type").and_then(Value::as_str) == Some("file"))
                            .filter_map(|n| n.get("file").and_then(Value::as_str).map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                fs.sort();
                fs.dedup();
                if !fs.is_empty() {
                    m.insert(c, json!(fs));
                }
            }
            return Ok(Value::Object(m));
        }
        "relink" => {
            let d = data.ok_or_else(|| err(op, path, "EINVAL: missing data"))?;
            let m: Value = serde_json::from_str(d).map_err(|_| err(op, path, "EINVAL: data is not {from,to}"))?;
            let (Some(from), Some(to)) = (m.get("from").and_then(Value::as_str), m.get("to").and_then(Value::as_str)) else {
                return Err(err(op, path, "EINVAL: data is not {from,to}"));
            };
            for p in [from, to] {
                plugin_rel(op, p)?;
            }
            let mut wrote = Vec::new();
            if from == to {
                return Ok(json!(wrote));
            }
            for c in list_by(v, is_canvas).await {
                let Ok(rel) = canvas_rel(op, &c) else { continue };
                let Ok(b) = read_capped(v, op, &c, &rel).await else { continue };
                let Ok(text) = String::from_utf8(b) else { continue };
                let Some(out) = relink_text(&text, from, to) else { continue };
                if out.len() as u64 > CANVAS_MAX {
                    return Err(err(op, &c, "EFBIG: canvas too large"));
                }
                v.write(&rel, out.as_bytes()).await.map_err(|e| verr(op, &c, &e))?;
                wrote.push(c);
            }
            return Ok(json!(wrote));
        }
        _ => {}
    }
    let rel = canvas_rel(op, path)?;
    let body = || -> Result<&[u8], String> {
        let d = data.ok_or_else(|| err(op, path, "EINVAL: missing data"))?;
        if d.len() as u64 > CANVAS_MAX {
            return Err(err(op, path, "EFBIG: canvas too large"));
        }
        Ok(d.as_bytes())
    };
    match op {
        "read" => {
            let b = read_capped(v, op, path, &rel).await?;
            String::from_utf8(b).map(Value::String).map_err(|_| err(op, path, "EILSEQ: not UTF-8 text"))
        }
        "write" => {
            let b = body()?;
            need_file(v, op, path, &rel).await?;
            v.write(&rel, b).await.map(|_| Value::Null).map_err(|e| verr(op, path, &e))
        }
        "create" => {
            // the empty document is made as an EMPTY file (desktop CVR-A-004)
            let b = body()?;
            let b: &[u8] = if is_empty_doc(b) { b"" } else { b };
            if exists(v, op, path, &rel).await? {
                return Err(err(op, path, "EEXIST: file already exists"));
            }
            need_parent(v, op, path, &rel).await?;
            v.write(&rel, b).await.map(|_| Value::Null).map_err(|e| verr(op, path, &e))
        }
        "rename" => {
            let to = data.ok_or_else(|| err(op, path, "EINVAL: missing data"))?;
            let trel = canvas_rel(op, to)?;
            need_file(v, op, path, &rel).await?;
            if exists(v, op, to, &trel).await? {
                return Err(err(op, to, "EEXIST: file already exists"));
            }
            need_parent(v, op, to, &trel).await?;
            v.rename(&rel, &trel).await.map(|_| Value::Null).map_err(|e| verr(op, path, &e))
        }
        "trash" => {
            // .trash/<stem>.canvas, then <stem>.1.canvas, ... (never over an earlier delete)
            need_file(v, op, path, &rel).await?;
            let leaf = rel.rsplit('/').next().unwrap_or(rel.as_str());
            let stem = &leaf[..leaf.len() - EXT.len()];
            v.mkdir(TRASH).await.map_err(|e| verr(op, path, &e))?;
            for i in 0..10_000u32 {
                let dest = if i == 0 { format!("{TRASH}/{stem}{EXT}") } else { format!("{TRASH}/{stem}.{i}{EXT}") };
                match v.rename(&rel, &dest).await {
                    Ok(()) => return Ok(Value::String(dest)),
                    Err(e) if e.kind == ErrKind::Exists => continue,
                    Err(e) => return Err(verr(op, path, &e)),
                }
            }
            Err(err(op, path, "EEXIST: no free name in the trash"))
        }
        _ => Err(format!("ENOSYS: canvas op {op:?} does not exist")),
    }
}

/// canvas_attach: a NEW image file from base64 bytes (desktop canvasfs::attach).
/// Returns the vault path written.
pub async fn attach(v: &dyn Vault, path: &str, data_b64: &str) -> Result<String, String> {
    let op = "attach";
    let (rel, leaf) = visible_rel(op, path, "file")?;
    let ext = leaf.rsplit_once('.').map(|(s, x)| (s, x.to_ascii_lowercase()));
    if !matches!(&ext, Some((s, x)) if !s.is_empty() && ATTACH_EXT.contains(&x.as_str())) {
        return Err(err(op, path, "EINVAL: not an image file (png, jpg, jpeg, gif, webp)"));
    }
    if data_b64.is_empty() {
        return Err(err(op, path, "EINVAL: empty data"));
    }
    if data_b64.len() as u64 > ATTACH_MAX.div_ceil(3) * 4 {
        return Err(err(op, path, "EFBIG: image too large"));
    }
    let bytes = b64::b64_decode(data_b64).ok_or_else(|| err(op, path, "EINVAL: data is not base64"))?;
    if bytes.is_empty() {
        return Err(err(op, path, "EINVAL: empty data"));
    }
    if bytes.len() as u64 > ATTACH_MAX {
        return Err(err(op, path, "EFBIG: image too large"));
    }
    if exists(v, op, path, &rel).await? {
        return Err(err(op, path, "EEXIST: file already exists"));
    }
    need_parent(v, op, path, &rel).await?;
    if let Err(e) = v.write(&rel, &bytes).await {
        let _ = v.delete(&rel).await;
        return Err(verr(op, path, &e));
    }
    Ok(rel)
}


/* goal excal-core (develop 85f5af0d): excal_io, the web twin of desktop canvasfs::excal_op — the Excalidraw
   core plugin's PLAIN `.excalidraw` drawings over the Vault trait (OPFS), same ops, same named errors:

     read   <path>   the file's text (UTF-8, at most EXCAL_MAX bytes), byte-exact
     write  <path>   replace of an EXISTING .excalidraw file
     create <path>   a NEW .excalidraw file (EEXIST if anything is there); parent must exist
     list            every plain .excalidraw file in the vault, sorted vault paths (canvas list walk). No path.

   Path rules as desktop excal_rel: plugin_rel, no hidden component, a `.excalidraw` leaf (core
   canvas::is_excal_leaf). `.excalidraw.md` drawings are notes (read_note / write_note). No network here:
   the plugin's "Allow network access" (excal_net_get / excal_net_set) is desktop-only (table.rs UNSUPPORTED). */
fn excal_err(op: &str, path: &str, why: &str) -> String {
    format!("{why}, excalidraw {op} '{path}'")
}

/// vault path of a plain Excalidraw drawing, or the refusal (desktop canvasfs::excal_rel)
pub fn excal_rel(op: &str, path: &str) -> Result<String, String> {
    let rel = plugin_rel(op, path)?;
    let Some(leaf) = rel.rsplit('/').next().filter(|l| !l.is_empty()) else {
        return Err(excal_err(op, path, "EINVAL: not an .excalidraw path"));
    };
    if rel.split('/').any(|c| c.starts_with('.')) {
        return Err(excal_err(op, path, "EPERM: hidden path component"));
    }
    if !is_excal_leaf(leaf) {
        return Err(excal_err(op, path, "EINVAL: not an .excalidraw file"));
    }
    Ok(rel)
}

/// one excal_io op (desktop canvasfs::excal_op). Returns the desktop's value shapes.
pub async fn excal_op(v: &dyn Vault, op: &str, path: &str, data: Option<&str>) -> Result<Value, String> {
    // 0.9.9 excal-ux B1 (desktop canvasfs excal_list): every plain .excalidraw file, sorted vault paths, the
    // canvas list walk (no hidden component). Takes no path: whatever is passed is ignored, never resolved
    if op == "list" {
        return Ok(json!(list_by(v, is_excal_leaf).await));
    }
    let rel = excal_rel(op, path)?;
    let body = || -> Result<&[u8], String> {
        let d = data.ok_or_else(|| excal_err(op, path, "EINVAL: missing data"))?;
        if d.len() as u64 > EXCAL_MAX {
            return Err(excal_err(op, path, "EFBIG: drawing too large"));
        }
        Ok(d.as_bytes())
    };
    match op {
        "read" => {
            match v.stat(&rel).await {
                Ok(Some(m)) if m.is_dir => return Err(excal_err(op, path, "EISDIR: not a file")),
                Ok(Some(m)) if m.size > EXCAL_MAX => return Err(excal_err(op, path, "EFBIG: drawing too large")),
                Ok(Some(_)) => {}
                Ok(None) => return Err(excal_err(op, path, "ENOENT: no such file")),
                Err(e) => return Err(verr(op, path, &e)),
            }
            let b = v.read(&rel).await.map_err(|e| verr(op, path, &e))?;
            String::from_utf8(b).map(Value::String).map_err(|_| excal_err(op, path, "EILSEQ: not UTF-8 text"))
        }
        "write" => {
            let b = body()?;
            match v.stat(&rel).await {
                Ok(Some(m)) if !m.is_dir => {}
                Ok(Some(_)) => return Err(excal_err(op, path, "EISDIR: not a file")),
                Ok(None) => return Err(excal_err(op, path, "ENOENT: no such file")),
                Err(e) => return Err(verr(op, path, &e)),
            }
            v.write(&rel, b).await.map(|_| Value::Null).map_err(|e| verr(op, path, &e))
        }
        "create" => {
            let b = body()?;
            if exists(v, op, path, &rel).await? {
                return Err(excal_err(op, path, "EEXIST: file already exists"));
            }
            need_parent(v, op, path, &rel).await?;
            v.write(&rel, b).await.map(|_| Value::Null).map_err(|e| verr(op, path, &e))
        }
        _ => Err(format!("ENOSYS: excalidraw op {op:?} does not exist")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opensidian_core::{block_ready, MemVault};

    fn io(v: &MemVault, o: &str, p: &str, d: Option<&str>) -> Result<Value, String> {
        block_ready(op(v, o, p, d))
    }

    #[test]
    fn canvas_ops_round_trip_byte_stable() {
        let v = MemVault::default();
        block_ready(v.write("A.md", b"# A")).unwrap();
        block_ready(v.mkdir("boards")).unwrap();
        block_ready(v.write(".hidden/x.canvas", b"{}")).unwrap();
        block_ready(v.write("song.MP3", b"id3")).unwrap();
        // create: the empty document lands as an empty file; parent must exist; never over a file
        assert_eq!(io(&v, "create", "boards/b.canvas", Some("{}")), Ok(Value::Null));
        assert_eq!(block_ready(v.read("boards/b.canvas")).unwrap(), b"");
        assert!(io(&v, "create", "boards/b.canvas", Some("{}")).unwrap_err().starts_with("EEXIST"));
        assert!(io(&v, "create", "nofolder/c.canvas", Some("{}")).unwrap_err().starts_with("ENOENT"));
        // write keeps the exact bytes (no reformatting), read returns them
        let doc = "{\"nodes\":[ {\"id\":\"1\",\"type\":\"file\",\"file\":\"A.md\"} ],\n \"edges\":[]}";
        assert_eq!(io(&v, "write", "boards/b.canvas", Some(doc)), Ok(Value::Null));
        assert_eq!(io(&v, "read", "boards/b.canvas", None), Ok(json!(doc)));
        assert!(io(&v, "write", "boards/new.canvas", Some(doc)).unwrap_err().starts_with("ENOENT"), "write only replaces");
        // list / media skip hidden folders; links names file cards
        assert_eq!(io(&v, "list", "", None), Ok(json!(["boards/b.canvas"])));
        assert_eq!(io(&v, "media", "", None), Ok(json!(["song.MP3"])));
        assert_eq!(io(&v, "links", "", None), Ok(json!({"boards/b.canvas": ["A.md"]})));
        // relink changes only the card's file token
        assert_eq!(io(&v, "relink", "", Some(r#"{"from":"A.md","to":"Z/A.md"}"#)), Ok(json!(["boards/b.canvas"])));
        assert_eq!(io(&v, "read", "boards/b.canvas", None), Ok(json!(doc.replace("\"A.md\"", "\"Z/A.md\""))));
        // rename never over an entry; trash never over an earlier delete
        assert_eq!(io(&v, "rename", "boards/b.canvas", Some("b2.canvas")), Ok(Value::Null));
        block_ready(v.write("boards/b.canvas", b"{}")).unwrap();
        assert!(io(&v, "rename", "boards/b.canvas", Some("b2.canvas")).unwrap_err().starts_with("EEXIST"));
        assert_eq!(io(&v, "trash", "b2.canvas", None), Ok(json!(".trash/b2.canvas")));
        block_ready(v.write("b2.canvas", b"{}")).unwrap();
        assert_eq!(io(&v, "trash", "b2.canvas", None), Ok(json!(".trash/b2.1.canvas")));
        assert!(io(&v, "nope", "b.canvas", None).unwrap_err().starts_with("ENOSYS"));
    }

    // 0.9.9 (#576 excal-ux B1): excal_io "list" on web = desktop canvasfs excalfs_list_finds_plain_drawings_only
    #[test]
    fn excal_list_finds_plain_drawings_only() {
        let v = MemVault::default();
        block_ready(v.mkdir("b")).unwrap();
        block_ready(v.mkdir("b/c")).unwrap();
        block_ready(v.mkdir(".obsidian")).unwrap();
        for p in ["Drawing 1.excalidraw", "b/c/Y.EXCALIDRAW", "b/n.md", "D.excalidraw.md", "C.canvas",
                  ".obsidian/x.excalidraw", "b/.h.excalidraw", ".excalidraw"] {
            block_ready(v.write(p, b"{}")).unwrap();
        }
        block_ready(v.mkdir("dir.excalidraw")).unwrap();
        let want = json!(["Drawing 1.excalidraw", "b/c/Y.EXCALIDRAW"]);
        assert_eq!(block_ready(excal_op(&v, "list", "", None)), Ok(want.clone()));
        // list takes no path: whatever is passed is ignored, never resolved or read
        assert_eq!(block_ready(excal_op(&v, "list", "../outside/T.excalidraw", None)), Ok(want));
    }

    // goal excal-core: excal_io on web = desktop canvasfs::excal_op (excalfs_* tests in src-tauri/src/canvasfs.rs)
    #[test]
    fn excal_ops_are_byte_exact_new_only_and_confined() {
        let v = MemVault::default();
        let x = |o: &str, p: &str, d: Option<&str>| block_ready(excal_op(&v, o, p, d));
        let raw = "{\n  \"type\": \"excalidraw\",\n  \"elements\": [],\n  \"x\": \"h\u{e9}\"\n}\n";
        block_ready(v.write("A.excalidraw", raw.as_bytes())).unwrap();
        block_ready(v.write("Note.md", b"keep")).unwrap();
        block_ready(v.write("D.excalidraw.md", b"keep")).unwrap();
        block_ready(v.write("C.canvas", b"keep")).unwrap();
        assert_eq!(x("read", "A.excalidraw", None), Ok(json!(raw)));
        assert_eq!(x("write", "A.excalidraw", Some("{}")), Ok(Value::Null));
        assert_eq!(block_ready(v.read("A.excalidraw")).unwrap(), b"{}");
        // write never creates, create never overwrites
        assert!(x("write", "Ghost.excalidraw", Some("{}")).unwrap_err().starts_with("ENOENT"));
        assert!(block_ready(v.stat("Ghost.excalidraw")).unwrap().is_none());
        assert!(x("create", "A.excalidraw", Some("pwn")).unwrap_err().starts_with("EEXIST"));
        assert_eq!(block_ready(v.read("A.excalidraw")).unwrap(), b"{}");
        assert_eq!(x("create", "Untitled.excalidraw", Some("{\"type\":\"excalidraw\"}")), Ok(Value::Null));
        assert_eq!(block_ready(v.read("Untitled.excalidraw")).unwrap(), b"{\"type\":\"excalidraw\"}");
        assert!(x("create", "nodir/U.excalidraw", Some("{}")).is_err());
        assert!(x("write", "A.excalidraw", None).unwrap_err().starts_with("EINVAL: missing data"));
        assert!(x("trash", "A.excalidraw", None).unwrap_err().starts_with("ENOSYS"));
        // notes, drawing notes, canvases, hidden and escaping paths are refused and untouched
        for p in ["Note.md", "D.excalidraw.md", "C.canvas", ".excalidraw", ".obsidian/x.excalidraw", ".h.excalidraw",
                  "../outside/V.excalidraw", "/etc/x.excalidraw", "a/../B.excalidraw", "a\\b.excalidraw",
                  "%2e%2e/x.excalidraw", "x.excalidraw\0", ""] {
            assert!(x("read", p, None).is_err(), "read {p:?}");
            assert!(x("write", p, Some("{}")).is_err(), "write {p:?}");
            assert!(x("create", p, Some("{}")).is_err(), "create {p:?}");
        }
        for p in ["Note.md", "D.excalidraw.md", "C.canvas"] {
            assert_eq!(block_ready(v.read(p)).unwrap(), b"keep");
        }
        assert!(block_ready(v.stat(".obsidian/x.excalidraw")).unwrap().is_none());
    }

    #[test]
    fn canvas_paths_are_confined() {
        let v = MemVault::default();
        block_ready(v.write("A.md", b"# A")).unwrap();
        for p in ["../x.canvas", "/etc/x.canvas", "a\\b.canvas", "C:x.canvas", "%2e%2e/x.canvas", "a/./x.canvas", "x\0.canvas"] {
            assert!(io(&v, "read", p, None).unwrap_err().starts_with("EPERM: vault-escape refused"), "{p}");
        }
        assert!(io(&v, "read", ".obsidian/x.canvas", None).unwrap_err().starts_with("EPERM: hidden path component"));
        assert!(io(&v, "read", "A.md", None).unwrap_err().starts_with("EINVAL: not a .canvas file"));
        assert!(io(&v, "read", ".canvas", None).unwrap_err().starts_with("EPERM"), "a bare .canvas is hidden");
        assert!(io(&v, "rename", "A.md", Some("B.canvas")).is_err(), "a note never moves through canvas_io");
        assert_eq!(block_ready(v.read("A.md")).unwrap(), b"# A");
    }

    #[test]
    fn attach_writes_new_images_only() {
        let v = MemVault::default();
        block_ready(v.mkdir("img")).unwrap();
        let png = b"\x89PNG\r\n\x1a\nxyz";
        let b = b64::b64_encode(png);
        assert_eq!(block_ready(attach(&v, "img/p.PNG", &b)), Ok("img/p.PNG".to_string()));
        assert_eq!(block_ready(v.read("img/p.PNG")).unwrap(), png);
        assert!(block_ready(attach(&v, "img/p.PNG", &b)).unwrap_err().starts_with("EEXIST"));
        assert!(block_ready(attach(&v, "nope/p.png", &b)).unwrap_err().starts_with("ENOENT"));
        assert!(block_ready(attach(&v, "img/p.svg", &b)).unwrap_err().starts_with("EINVAL"));
        assert!(block_ready(attach(&v, "img/q.png", "")).unwrap_err().starts_with("EINVAL"));
        assert!(block_ready(attach(&v, "img/q.png", "@@@")).unwrap_err().starts_with("EINVAL"));
        assert!(block_ready(attach(&v, ".obsidian/q.png", &b)).unwrap_err().starts_with("EPERM"));
    }
}
