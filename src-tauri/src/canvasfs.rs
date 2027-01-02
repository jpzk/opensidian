// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* canvas-core: the file I/O of the Canvas core plugin (JSON Canvas 1.0,
   https://jsoncanvas.org/spec/1.0/). Canvas is an APP feature, not a
   community plugin, so it works in restricted mode — and therefore gets its
   own narrow surface instead of plugin_vfs (which an untrusted vault answers
   with EPERM):

     list            every regular `*.canvas` file in the vault, vault-relative,
                     sorted; hidden components (.obsidian, .trash, ...) and
                     symlinks are never walked or listed
     media           every regular audio / video file (MEDIA_EXTS), same walk, sorted (goal cv-journeys:
                     the explorer rows and file model of the files a card plays)
     read  <path>    the file's text (UTF-8, at most CANVAS_MAX bytes)
     write <path>    atomic replace of an EXISTING canvas file
     create <path>   a NEW canvas file, claimed O_EXCL|O_NOFOLLOW (EEXIST if anything
                     is there, a symlink included: never an overwrite, even under a
                     race); the parent folder must exist
     new <folder>    "Create new canvas": data in the first free "Untitled.canvas",
                     "Untitled 1.canvas", ... of <folder> ("" = the vault root), each
                     claimed O_EXCL (a taken name is skipped, its bytes untouched);
                     returns the vault-relative path made
     rename <path>   to the .canvas path in data (EEXIST if taken; parent must exist)
     trash <path>    move into .trash/ (never over an earlier delete); returns where
     links           {canvas: [file-card targets]} for every listed canvas
     relink          data {from,to}: every file card naming `from` now names `to`
                     (only those string tokens change); returns the canvases written

   Every path goes through vaultfs::plugin_rel (no absolute / dot / NUL /
   backslash / percent-encoded forms) and must name a `.canvas` leaf with no
   hidden component, so this command can never touch a note, a config file
   or anything outside the vault. The bytes are never reformatted here:
   whatever text the view hands over is what lands on disk, and a read
   returns the file exactly as stored (byte-stable round trip). */

use crate::vaultfs::{self, Vault};
use serde_json::{json, Value};
use std::io;
use std::path::{Path, PathBuf};

/// the largest canvas file read or written (a canvas is JSON text)
pub const CANVAS_MAX: u64 = 16 << 20;
pub const EXT: &str = ".canvas";
/// the vault trash folder a deleted canvas moves to (same as a deleted note)
pub const TRASH: &str = ".trash";

fn err(op: &str, path: &str, why: &str) -> String {
    format!("{why}, canvas {op} '{path}'")
}

/// vault-relative path of a canvas file, or the refusal
pub fn canvas_rel(op: &str, path: &str) -> Result<PathBuf, String> {
    let rel = vaultfs::plugin_rel(path).map_err(|e| vaultfs::plugin_err(op, path, &e))?;
    let comps: Vec<&std::ffi::OsStr> = rel.iter().collect();
    let Some(leaf) = comps.last().and_then(|c| c.to_str()) else {
        return Err(err(op, path, "EINVAL: not a canvas path"));
    };
    if comps.iter().any(|c| c.as_encoded_bytes().first() == Some(&b'.')) {
        return Err(err(op, path, "EPERM: hidden path component"));
    }
    if !leaf.ends_with(EXT) || leaf.len() == EXT.len() {
        return Err(err(op, path, "EINVAL: not a .canvas file"));
    }
    Ok(rel)
}

fn walk(dir: &Path, base: &Path, out: &mut Vec<String>, keep: fn(&str) -> bool) {
    // iterative (vaultfs::walk_tree): a deep vault cannot exhaust the stack
    vaultfs::walk_tree(dir, vaultfs::MAX_WALK_DEPTH, |e, _| {
        let Some(n) = e.name.to_str() else { return false };
        if n.starts_with('.') {
            return false;
        }
        // DirEntry::file_type does not follow symlinks: a link is neither
        let Some(t) = e.ft else { return false };
        if t.is_dir() {
            return true;
        }
        if t.is_file() && keep(n) {
            if let Ok(rel) = e.path.strip_prefix(base) {
                if rel.to_str().is_some() {
                    out.push(vaultfs::rel_slash(rel));
                }
            }
        }
        false
    })
}

fn is_canvas(n: &str) -> bool {
    n.ends_with(EXT) && n.len() > EXT.len()
}

/// goal cv-journeys: the audio / video types a file card plays (ui/plugins/canvas-cards.js AUD + VID). Images and
/// PDFs are listed by list_images (index::IMG_EXTS + EMBED_ONLY_EXTS); these are in no other listing.
pub const MEDIA_EXTS: [&str; 11] = ["mp3", "wav", "m4a", "ogg", "3gp", "flac", "mp4", "webm", "ogv", "mov", "mkv"];

fn is_media(n: &str) -> bool {
    n.rsplit_once('.').is_some_and(|(s, e)| !s.is_empty() && MEDIA_EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

fn list_by(root: &Path, keep: fn(&str) -> bool) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(c) = root.canonicalize() {
        walk(&c, &c, &mut out, keep);
    }
    out.sort();
    out
}

pub fn list(root: &Path) -> Vec<String> {
    list_by(root, is_canvas)
}

/// every regular audio / video file in the vault (same walk: no hidden component, no symlink), sorted
pub fn media(root: &Path) -> Vec<String> {
    list_by(root, is_media)
}

#[cfg(unix)]
fn is_enoent(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::ENOENT))
}

#[cfg(not(unix))]
fn is_enoent(_: &io::Error) -> bool {
    false
}

/// claim `rel` exclusively (O_EXCL|O_NOFOLLOW: AlreadyExists when anything, a symlink included, is there — the
/// kernel refuses, not a stat, so a file that appears between a check and the write is never replaced) and fill
/// it with `b`. A failed write removes the partial file. The parent must exist. CVR-B-128: every "create a NEW
/// canvas / drawing" op goes through here; the old exists() + p_write (an atomic RENAME onto the target) could
/// replace a file created in between.
fn create_excl(v: &Vault, rel: &Path, b: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut f = v.create_new(rel, false)?;
    if let Err(x) = f.write_all(b).and_then(|_| f.sync_all()) {
        drop(f);
        let _ = v.unlink(rel);
        return Err(x);
    }
    Ok(())
}

/// the untitled stem from the active language, or "Untitled" when absent/unsafe: a translation can never
/// leave the folder, hide the file or name something that is not a canvas leaf
fn untitled_stem<'a>(stem: Option<&'a str>) -> &'a str {
    let s = stem.map(str::trim).unwrap_or("");
    if s.is_empty() || s == "." || s == ".." || s.starts_with('.') || s.contains('/') || s.contains('\\') || s.contains('\0') || s.chars().any(|c| c.is_control()) {
        "Untitled"
    } else {
        s
    }
}

/// the default name of a new canvas: `<stem>.canvas`, then `<stem> 1.canvas`, `<stem> 2.canvas`, ...
fn untitled_name(stem: &str, i: u32) -> String {
    if i == 0 {
        format!("{stem}{EXT}")
    } else {
        format!("{stem} {i}{EXT}")
    }
}

/// canvas_io new: `b` in the first free `<stem>[ N].canvas` of `folder` ("" = the vault root), each candidate
/// claimed with create_excl (a taken name is skipped and never written); returns the vault-relative path made
fn create_untitled(v: &Vault, op: &str, folder: &str, b: &[u8], stem: Option<&str>) -> Result<String, String> {
    let stem = untitled_stem(stem);
    let dir = folder.trim_matches('/');
    for i in 0..1000 {
        let n = untitled_name(stem, i);
        let p = if dir.is_empty() { n } else { format!("{dir}/{n}") };
        let rel = canvas_rel(op, &p)?;
        match create_excl(v, &rel, b) {
            Ok(()) => return Ok(vaultfs::rel_slash(&rel)),
            Err(x) if x.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(x) => return Err(vaultfs::plugin_err(op, &p, &x)),
        }
    }
    Err(err(op, folder, "EEXIST: no free name for the new canvas"))
}

fn exists(v: &Vault, rel: &Path) -> io::Result<bool> {
    match v.p_stat(rel) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound || is_enoent(&e) => Ok(false),
        Err(e) => Err(e),
    }
}

/// `text` with the "file" value of every file card (an object directly in the root's "nodes" array whose
/// "type" is "file") equal to `from` replaced by `to`; None when the text is not JSON or nothing matched.
/// A byte splice of those string tokens only: whitespace, key order, number spelling and every other
/// value stay exactly as they were.
fn relink_text(text: &str, from: &str, to: &str) -> Option<String> {
    serde_json::from_str::<serde::de::IgnoredAny>(text).ok()?;
    struct Obj {
        key: Option<String>,
        want_key: bool,
        card: bool,
        typ: Option<String>,
        file: Option<(usize, usize, String)>,
    }
    enum F {
        O(Obj),
        A,
    }
    let b = text.as_bytes();
    let (mut st, mut cuts, mut i): (Vec<F>, Vec<(usize, usize)>, usize) = (Vec::new(), Vec::new(), 0);
    while i < b.len() {
        match b[i] {
            b'{' => {
                let card = st.len() == 2
                    && matches!(st[1], F::A)
                    && matches!(&st[0], F::O(o) if o.key.as_deref() == Some("nodes"));
                st.push(F::O(Obj { key: None, want_key: true, card, typ: None, file: None }));
            }
            b'[' => st.push(F::A),
            b'}' => {
                if let Some(F::O(o)) = st.pop() {
                    if let (true, Some("file"), Some((s, e, f))) = (o.card, o.typ.as_deref(), o.file) {
                        if f == from {
                            cuts.push((s, e));
                        }
                    }
                }
            }
            b']' => {
                st.pop();
            }
            b':' => {
                if let Some(F::O(o)) = st.last_mut() {
                    o.want_key = false;
                }
            }
            b',' => {
                if let Some(F::O(o)) = st.last_mut() {
                    o.want_key = true;
                    o.key = None;
                }
            }
            b'"' => {
                let s = i;
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                let e = i + 1;
                let val: String = serde_json::from_str(text.get(s..e)?).ok()?;
                if let Some(F::O(o)) = st.last_mut() {
                    if o.want_key {
                        o.key = Some(val);
                    } else if o.card && o.key.as_deref() == Some("type") {
                        o.typ = Some(val);
                    } else if o.card && o.key.as_deref() == Some("file") {
                        o.file = Some((s, e, val));
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    if cuts.is_empty() {
        return None;
    }
    let rep = serde_json::to_string(to).ok()?;
    let mut out = String::with_capacity(text.len() + cuts.len() * rep.len());
    let mut at = 0;
    for (s, e) in cuts {
        out.push_str(&text[at..s]);
        out.push_str(&rep);
        at = e;
    }
    out.push_str(&text[at..]);
    Some(out)
}

/// the empty JSON Canvas document: an object with no keys, or only an empty "nodes" and/or "edges" array
fn is_empty_doc(b: &[u8]) -> bool {
    match serde_json::from_slice::<Value>(b) {
        Ok(Value::Object(m)) => m.iter().all(|(k, v)| (k == "nodes" || k == "edges") && v.as_array().is_some_and(|a| a.is_empty())),
        _ => false,
    }
}

pub fn op(root: &Path, op: &str, path: &str, data: Option<&str>) -> Result<Value, String> {
    op_named(root, op, path, data, None)
}

/// Like `op`, with `stem` for `new` (the localized untitled stem from the active language).
pub fn op_named(root: &Path, op: &str, path: &str, data: Option<&str>, stem: Option<&str>) -> Result<Value, String> {
    if op == "list" {
        return Ok(json!(list(root)));
    }
    if op == "media" {
        return Ok(json!(media(root)));
    }
    if op == "links" {
        // every canvas -> the vault paths its file cards point at (CV-141: a file card is a link of the canvas)
        let v = Vault::open(root).map_err(|x| vaultfs::plugin_err(op, path, &x))?;
        let mut m = serde_json::Map::new();
        for c in list(root) {
            let Ok(b) = v.p_read(Path::new(&c), CANVAS_MAX) else { continue };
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
    if op == "relink" {
        // CV-143: data = {"from": <vault path>, "to": <vault path>}; every listed canvas whose FILE cards name
        // `from` gets those "file" values set to `to`, every other byte as it was. Called only after the
        // user's R34 consent (main.js runUpdateLinks0). Returns the canvases written, sorted.
        let d = data.ok_or_else(|| err(op, path, "EINVAL: missing data"))?;
        let m: Value = serde_json::from_str(d).map_err(|_| err(op, path, "EINVAL: data is not {from,to}"))?;
        let (Some(from), Some(to)) = (m.get("from").and_then(Value::as_str), m.get("to").and_then(Value::as_str)) else {
            return Err(err(op, path, "EINVAL: data is not {from,to}"));
        };
        for p in [from, to] {
            vaultfs::plugin_rel(p).map_err(|x| vaultfs::plugin_err(op, p, &x))?;
        }
        let v = Vault::open(root).map_err(|x| vaultfs::plugin_err(op, path, &x))?;
        let mut wrote = Vec::new();
        if from == to {
            return Ok(json!(wrote));
        }
        for c in list(root) {
            let Ok(rel) = canvas_rel(op, &c) else { continue };
            let Ok(b) = v.p_read(&rel, CANVAS_MAX) else { continue };
            let Ok(text) = String::from_utf8(b) else { continue };
            let Some(out) = relink_text(&text, from, to) else { continue };
            if out.len() as u64 > CANVAS_MAX {
                return Err(err(op, &c, "EFBIG: canvas too large"));
            }
            v.p_write(&rel, out.as_bytes(), false).map_err(|x| vaultfs::plugin_err(op, &c, &x))?;
            wrote.push(c);
        }
        return Ok(json!(wrote));
    }
    if op == "new" {
        // CVR-B-128 "Create new canvas": the first free Untitled[ N].canvas of the folder in `path`; the empty
        // document is made as an EMPTY file, as create does (CVR-A-004)
        let d = data.ok_or_else(|| err(op, path, "EINVAL: missing data"))?;
        if d.len() as u64 > CANVAS_MAX {
            return Err(err(op, path, "EFBIG: canvas too large"));
        }
        let b: &[u8] = if is_empty_doc(d.as_bytes()) { b"" } else { d.as_bytes() };
        let v = Vault::open(root).map_err(|x| vaultfs::plugin_err(op, path, &x))?;
        return create_untitled(&v, op, path, b, stem).map(Value::String);
    }
    let rel = canvas_rel(op, path)?;
    let e = |x: io::Error| vaultfs::plugin_err(op, path, &x);
    let v = Vault::open(root).map_err(e)?;
    let body = || -> Result<&[u8], String> {
        let d = data.ok_or_else(|| err(op, path, "EINVAL: missing data"))?;
        if d.len() as u64 > CANVAS_MAX {
            return Err(err(op, path, "EFBIG: canvas too large"));
        }
        Ok(d.as_bytes())
    };
    match op {
        "read" => {
            let b = v.p_read(&rel, CANVAS_MAX).map_err(e)?;
            String::from_utf8(b).map(Value::String).map_err(|_| err(op, path, "EILSEQ: not UTF-8 text"))
        }
        "write" => {
            let b = body()?;
            match v.p_stat(&rel).map_err(e)? {
                s if s.kind == "file" => {}
                _ => return Err(err(op, path, "EISDIR: not a file")),
            }
            v.p_write(&rel, b, false).map(|_| Value::Null).map_err(e)
        }
        "create" => {
            // a new canvas holding the empty document is made as an EMPTY file (0 bytes); the board writes {} when
            // it is first left (CVR-A-004)
            let b = body()?;
            let b: &[u8] = if is_empty_doc(b) { b"" } else { b };
            // CVR-B-128: claimed O_EXCL, never exists() + an atomic replace (that could land on a file made in between)
            create_excl(&v, &rel, b).map(|_| Value::Null).map_err(|x| {
                if x.kind() == io::ErrorKind::AlreadyExists {
                    err(op, path, "EEXIST: file already exists")
                } else {
                    e(x)
                }
            })
        }
        "rename" => {
            // data = the new vault-relative .canvas path; never over an existing entry, parent must exist
            let to = data.ok_or_else(|| err(op, path, "EINVAL: missing data"))?;
            let trel = canvas_rel(op, to)?;
            match v.p_stat(&rel).map_err(e)? {
                s if s.kind == "file" => {}
                _ => return Err(err(op, path, "EISDIR: not a file")),
            }
            if exists(&v, &trel).map_err(e)? {
                return Err(err(op, to, "EEXIST: file already exists"));
            }
            v.p_rename(&rel, &trel).map(|_| Value::Null).map_err(e)
        }
        "trash" => {
            // move to <vault>/.trash/<stem>.canvas (stem.1.canvas, ... if taken); returns the trash path
            let stem = rel.file_name().and_then(|s| s.to_str()).map(|s| s[..s.len() - EXT.len()].to_string()).unwrap_or_default();
            let tdir = Path::new(TRASH);
            v.mkdir_p(tdir).map_err(e)?;
            v.trash(&rel, tdir, &stem, &EXT[1..]).map(|d| Value::String(d.display().to_string())).map_err(e)
        }
        _ => Err(format!("ENOSYS: canvas op {op:?} does not exist")),
    }
}

/* goal excal-core: the file I/O of the Excalidraw core plugin for PLAIN `.excalidraw` files (upstream JSON).
   Same class as canvas_io: an app feature, so not trust-gated, and therefore just as narrow:

     read   <path>   the file's text (UTF-8, at most EXCAL_MAX bytes), byte-exact
     write  <path>   atomic replace of an EXISTING .excalidraw file
     create <path>   a NEW .excalidraw file (EEXIST if anything is there, a symlink included); parent must exist
     list            every plain .excalidraw file in the vault, sorted vault paths (the canvas list walk: no hidden
                     component, no symlink); the File explorer lists drawings with it (goal excal-ux B1). No path.
     export <path>   a NEW .png / .svg (the Export image dialog), base64 data; see `export` below

   The path goes through vaultfs::plugin_rel and must name a `.excalidraw` leaf with no hidden component, so
   this can never touch a note, a config file, a canvas or anything outside the vault. `.excalidraw.md`
   drawings are notes and use read_note / write_note. Bytes are never reformatted here. */
pub const EXCAL_EXT: &str = ".excalidraw";
/// the largest .excalidraw read or written (embedded images are data URLs inside the JSON)
pub const EXCAL_MAX: u64 = 64 << 20;

/// a plain drawing leaf: ends in .excalidraw (any case, as excal_rel) and is not the bare extension; a
/// .excalidraw.md drawing note is a note (listed with the notes), never this
fn is_excal(n: &str) -> bool {
    n.len() > EXCAL_EXT.len() && n.to_ascii_lowercase().ends_with(EXCAL_EXT)
}

/// every plain .excalidraw file in the vault, sorted (same walk as the canvas list)
pub fn excal_list(root: &Path) -> Vec<String> {
    list_by(root, is_excal)
}

fn excal_err(op: &str, path: &str, why: &str) -> String {
    format!("{why}, excalidraw {op} '{path}'")
}

pub fn excal_rel(op: &str, path: &str) -> Result<PathBuf, String> {
    let rel = vaultfs::plugin_rel(path).map_err(|e| vaultfs::plugin_err(op, path, &e))?;
    let comps: Vec<&std::ffi::OsStr> = rel.iter().collect();
    let Some(leaf) = comps.last().and_then(|c| c.to_str()) else {
        return Err(excal_err(op, path, "EINVAL: not an .excalidraw path"));
    };
    if comps.iter().any(|c| c.as_encoded_bytes().first() == Some(&b'.')) {
        return Err(excal_err(op, path, "EPERM: hidden path component"));
    }
    if !leaf.to_ascii_lowercase().ends_with(EXCAL_EXT) || leaf.len() == EXCAL_EXT.len() {
        return Err(excal_err(op, path, "EINVAL: not an .excalidraw file"));
    }
    Ok(rel)
}

pub fn excal_op(root: &Path, op: &str, path: &str, data: Option<&str>) -> Result<Value, String> {
    if op == "list" {
        return Ok(json!(excal_list(root)));
    }
    if op == "export" {
        return export(root, path, data);   // a .png / .svg leaf, not a drawing (goal excal-export)
    }
    let rel = excal_rel(op, path)?;
    let e = |x: io::Error| vaultfs::plugin_err(op, path, &x);
    let v = Vault::open(root).map_err(e)?;
    let body = || -> Result<&[u8], String> {
        let d = data.ok_or_else(|| excal_err(op, path, "EINVAL: missing data"))?;
        if d.len() as u64 > EXCAL_MAX {
            return Err(excal_err(op, path, "EFBIG: drawing too large"));
        }
        Ok(d.as_bytes())
    };
    match op {
        "read" => {
            let b = v.p_read(&rel, EXCAL_MAX).map_err(e)?;
            String::from_utf8(b).map(Value::String).map_err(|_| excal_err(op, path, "EILSEQ: not UTF-8 text"))
        }
        "write" => {
            let b = body()?;
            match v.p_stat(&rel).map_err(e)? {
                s if s.kind == "file" => {}
                _ => return Err(excal_err(op, path, "EISDIR: not a file")),
            }
            v.p_write(&rel, b, false).map(|_| Value::Null).map_err(e)
        }
        "create" => {
            let b = body()?;
            // CVR-B-128: the same O_EXCL claim as a new canvas (never an overwrite, even under a race)
            create_excl(&v, &rel, b).map(|_| Value::Null).map_err(|x| {
                if x.kind() == io::ErrorKind::AlreadyExists {
                    excal_err(op, path, "EEXIST: file already exists")
                } else {
                    e(x)
                }
            })
        }
        _ => Err(format!("ENOSYS: excalidraw op {op:?} does not exist")),
    }
}


/* goal excal-export (#606): the Export image dialog's PNG / SVG, written as a NEW file into the vault (next to the
   drawing; the view picks the name). The byte twin of excal_io create, in the same class: vault-confined, never
   trust-gated, never an overwrite.

     excal_io export <path> data=<base64>  -> the vault-relative path written

   path   vaultfs::plugin_rel (no absolute / dot / NUL / backslash / percent-encoded forms), no hidden component,
          a leaf ending in .png or .svg (any case) with a non-empty stem; the parent folder must exist; nothing may
          be there yet (a symlink included: O_EXCL -> EEXIST, the view moves on to "<stem> 1.<ext>", ...)
   data   standard base64, at most EXPORT_MAX bytes decoded. A .png must carry the PNG signature. A .svg must be
          UTF-8 text with an <svg element and NO remote reference (svg_remote_ref): the exported file never makes
          whatever opens it reach the network. A failed write removes the partial file. */

/// the largest image the export writes
pub const EXPORT_MAX: u64 = 64 << 20;
const PNG_SIG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// a local reference: a fragment (#id), or (data_ok) inline image / font data (data:image/..., data:font/...).
/// Any other data: type (text/html, ...) is not local: it is a document of its own.
fn local_ref(v: &str, data_ok: bool) -> bool {
    let v = v.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '"' || c == '\'');
    if v.is_empty() || v.starts_with('#') {
        return true;
    }
    let Some(d) = v.strip_prefix("data:") else { return false };
    let mime = d.split([';', ',']).next().unwrap_or("").trim();
    data_ok
        && (mime.starts_with("image/") || mime.starts_with("font/") || mime.starts_with("application/font-")
            || mime.starts_with("application/x-font"))
}

/// what an XML parser makes of an attribute value / element text: the five predefined entities and numeric
/// character references decoded (any other entity is refused), ASCII-lowercased, and the tab / LF / CR a URL
/// parser drops removed, so "&#104;ttps:", "&#47;&#47;host" or "ht&#9;tps:" read as what they are
fn xml_text(s: &str) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let Some(j) = rest.find(';').filter(|&j| j <= 10) else { return Err("bare &".into()) };
        let e = &rest[..j];
        let c = match e {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => match e.strip_prefix("#x") {
                Some(h) => u32::from_str_radix(h, 16).ok().and_then(char::from_u32),
                None => e.strip_prefix('#').and_then(|d| d.parse::<u32>().ok()).and_then(char::from_u32),
            },
        };
        let Some(c) = c else { return Err(format!("entity &{e};")) };
        out.push(c);
        rest = &rest[j + 1..];
    }
    out.push_str(rest);
    out.retain(|c| !matches!(c, '\t' | '\n' | '\r'));
    Ok(out.to_ascii_lowercase())
}

/// elements an exported drawing never holds and that run code, load a document or rewrite a reference later
/// (SMIL): refused by (local) name, whatever namespace prefix they carry
const SVG_DENY: &[&str] = &[
    "script", "foreignobject", "handler", "listener", "animate", "animatemotion", "animatetransform", "animatecolor",
    "set", "discard", "iframe", "object", "embed", "link", "base", "meta",
];

/// every url(...) target in css-ish text is local; the first offending target otherwise. CSS escapes (a
/// backslash can spell "url" or a scheme) and the url-taking functions that accept a bare string (image-set(),
/// image(), src()) are refused outright: an export never needs them.
fn css_remote(css: &str) -> Option<String> {
    if css.contains("@import") {
        return Some("@import".into());
    }
    if css.contains('\\') {
        return Some("CSS escape".into());
    }
    for f in ["image-set(", "image(", "src("] {
        if css.contains(f) {
            return Some(f.into());
        }
    }
    let mut rest = css;
    while let Some(i) = rest.find("url(") {
        rest = &rest[i + 4..];
        if !local_ref(rest, true) {
            return Some(format!("url({}", rest.chars().take(40).collect::<String>()));
        }
    }
    None
}

/// the first remote (or file) reference an SVG document carries, None = self-contained. Checked: every attribute
/// value of every tag (href / xlink:href / src must be local; any other value may not name http(s)/ftp or a
/// url() that is not local; xmlns namespace names are names, not references) and the text of <style> elements
/// (@import, non-local url()). Comments are skipped (upstream's embedded scene payload lives there). A DOCTYPE /
/// ENTITY / unterminated markup is refused outright. Element text is the drawing's own words and is not a reference.
/// Values are read as an XML parser reads them (xml_text: character references decoded) before any check; code
/// and SMIL elements (SVG_DENY, any prefix) and on* event-handler attributes are refused; inline data: is local
/// only as an image / font (an <image> / <feImage> href, a css url()), never as a link or a <use> target.
pub fn svg_remote_ref(svg: &str) -> Option<String> {
    let low = svg.to_ascii_lowercase();
    let b = low.as_bytes();
    let n = b.len();
    let mut i = 0;
    let mut style_from: Option<usize> = None;
    while i < n {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        if low[i..].starts_with("<!--") {
            match low[i + 4..].find("-->") {
                Some(j) => { i += 4 + j + 3; continue; }
                None => return Some("unterminated comment".into()),
            }
        }
        if low[i..].starts_with("<![cdata[") {
            let Some(j) = low[i + 9..].find("]]>") else { return Some("unterminated CDATA".into()) };
            if let Some(r) = css_remote(&low[i + 9..i + 9 + j]) {
                return Some(r);
            }
            i += 9 + j + 3;
            continue;
        }
        if low[i..].starts_with("<!") {
            return Some("DOCTYPE / ENTITY declaration".into());
        }
        if let Some(s) = style_from {
            if low[i..].starts_with("</style") {
                match xml_text(&low[s..i]) {
                    Err(e) => return Some(format!("<style> {e}")),
                    Ok(css) => {
                        if let Some(r) = css_remote(&css) {
                            return Some(r);
                        }
                    }
                }
                style_from = None;
            }
        }
        // a tag: name, then attributes until the closing '>' (quoted values may hold '>')
        let mut k = i + 1;
        while k < n && (b[k] == b'/' || b[k] == b'?') { k += 1; }
        let ns = k;
        while k < n && !b[k].is_ascii_whitespace() && b[k] != b'>' && b[k] != b'/' { k += 1; }
        let name = &low[ns..k];
        let closing = b.get(i + 1) == Some(&b'/');
        let local = name.rsplit(':').next().unwrap_or(name);
        if SVG_DENY.contains(&local) {
            return Some(format!("<{name}> element"));
        }
        let self_closing = loop {
            while k < n && (b[k].is_ascii_whitespace() || b[k] == b'/' || b[k] == b'?') { k += 1; }
            if k >= n {
                return Some("unterminated tag".into());
            }
            if b[k] == b'>' {
                let sc = b[k - 1] == b'/';
                k += 1;
                break sc;
            }
            let an = k;
            while k < n && !b[k].is_ascii_whitespace() && b[k] != b'=' && b[k] != b'>' { k += 1; }
            let attr = &low[an..k];
            while k < n && b[k].is_ascii_whitespace() { k += 1; }
            if k >= n || b[k] != b'=' {
                continue; // a bare attribute
            }
            k += 1;
            while k < n && b[k].is_ascii_whitespace() { k += 1; }
            let (vs, ve);
            if k < n && (b[k] == b'"' || b[k] == b'\'') {
                let q = b[k];
                vs = k + 1;
                let Some(j) = b[vs..].iter().position(|&c| c == q) else { return Some("unterminated attribute".into()) };
                ve = vs + j;
                k = ve + 1;
            } else {
                vs = k;
                while k < n && !b[k].is_ascii_whitespace() && b[k] != b'>' { k += 1; }
                ve = k;
            }
            if attr == "xmlns" || attr.starts_with("xmlns:") {
                continue;
            }
            let al = attr.rsplit(':').next().unwrap_or(attr);
            if al.starts_with("on") {
                return Some(format!("<{name} {attr}=...> event handler"));
            }
            let val = match xml_text(&low[vs..ve]) {
                Ok(v) => v,
                Err(e) => return Some(format!("<{name} {attr}=...> {e}")),
            };
            let bad = if al == "href" || al == "src" {
                // inline data only where it is drawn as an image (no scripts, no loads there)
                !local_ref(&val, al == "href" && (local == "image" || local == "feimage"))
            } else {
                ["http:", "https:", "ftp:", "file:", "javascript:"].iter().any(|s| val.contains(s))
                    || val.trim_start().starts_with("//")
            };
            if bad {
                return Some(format!("<{name} {attr}=\"{}\"", val.chars().take(40).collect::<String>()));
            }
            if let Some(r) = css_remote(&val) {
                return Some(r);
            }
        };
        if local == "style" && !closing && !self_closing {
            style_from = Some(k);
        }
        i = k;
    }
    if style_from.is_some() {
        return Some("unterminated <style>".into());
    }
    None
}

pub fn export(root: &Path, path: &str, data_b64: Option<&str>) -> Result<Value, String> {
    use std::io::Write;
    let op = "export";
    let rel = vaultfs::plugin_rel(path).map_err(|e| vaultfs::plugin_err(op, path, &e))?;
    let comps: Vec<&std::ffi::OsStr> = rel.iter().collect();
    let Some(leaf) = comps.last().and_then(|c| c.to_str()) else {
        return Err(excal_err(op, path, "EINVAL: not a file path"));
    };
    if comps.iter().any(|c| c.as_encoded_bytes().first() == Some(&b'.')) {
        return Err(excal_err(op, path, "EPERM: hidden path component"));
    }
    let svg = match leaf.rsplit_once('.').map(|(s, x)| (s, x.to_ascii_lowercase())) {
        Some((s, x)) if !s.is_empty() && x == "png" => false,
        Some((s, x)) if !s.is_empty() && x == "svg" => true,
        _ => return Err(excal_err(op, path, "EINVAL: not a .png or .svg file")),
    };
    let d = data_b64.unwrap_or("");
    if d.is_empty() {
        return Err(excal_err(op, path, "EINVAL: empty data"));
    }
    if d.len() as u64 > EXPORT_MAX.div_ceil(3) * 4 {
        return Err(excal_err(op, path, "EFBIG: image too large"));
    }
    let bytes = vaultfs::b64_decode(d).ok_or_else(|| excal_err(op, path, "EINVAL: data is not base64"))?;
    if bytes.is_empty() {
        return Err(excal_err(op, path, "EINVAL: empty data"));
    }
    if bytes.len() as u64 > EXPORT_MAX {
        return Err(excal_err(op, path, "EFBIG: image too large"));
    }
    if svg {
        let t = std::str::from_utf8(&bytes).map_err(|_| excal_err(op, path, "EILSEQ: not UTF-8 text"))?;
        if !t.to_ascii_lowercase().contains("<svg") {
            return Err(excal_err(op, path, "EINVAL: not an SVG document"));
        }
        if let Some(r) = svg_remote_ref(t) {
            return Err(excal_err(op, path, &format!("EINVAL: remote reference in SVG ({r})")));
        }
    } else if !bytes.starts_with(PNG_SIG) {
        return Err(excal_err(op, path, "EINVAL: not a PNG image"));
    }
    let e = |x: io::Error| vaultfs::plugin_err(op, path, &x);
    let v = Vault::open(root).map_err(e)?;
    let mut f = v.create_new(&rel, false).map_err(|x| {
        if x.kind() == io::ErrorKind::AlreadyExists {
            excal_err(op, path, "EEXIST: file already exists")
        } else {
            e(x)
        }
    })?;
    if let Err(x) = f.write_all(&bytes).and_then(|_| f.sync_all()) {
        drop(f);
        let _ = v.unlink(&rel);
        return Err(e(x));
    }
    Ok(Value::String(vaultfs::rel_slash(&rel)))
}

/// goal excal-export: the bundled Excalidraw font a font-embedding SVG export asks for, as the asset key under
/// the app's own frontend (vendor/excalidraw/fonts/<Family>/<file>.woff2). Exactly two components of
/// [A-Za-z0-9._-], no leading dot, a .woff2 leaf; anything else is refused (the reader serves embedded assets only).
pub fn font_asset(rel: &str) -> Result<String, String> {
    let ok_comp = |c: &str| !c.is_empty() && !c.starts_with('.') && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-');
    let parts: Vec<&str> = rel.split('/').collect();
    match parts.as_slice() {
        [fam, file] if ok_comp(fam) && ok_comp(file) && file.len() > 6 && file.ends_with(".woff2") && !file.contains("..") => {
            Ok(format!("vendor/excalidraw/fonts/{fam}/{file}"))
        }
        _ => Err(format!("EINVAL: not a bundled Excalidraw font, excalidraw font '{}'", rel.chars().take(80).collect::<String>())),
    }
}


/* canvas_attach: a NEW image file inside the vault, written from base64 bytes
   (export as image, pasted / dropped images). The byte twin of `create` above,
   and in the same class: vault-confined, never trust-gated, never an overwrite.

     canvas_attach {path, dataB64} -> the vault-relative path written

   path      vault-relative, through vaultfs::plugin_rel (no absolute / dot / NUL /
             backslash / percent-encoded forms), no hidden component, a leaf
             ending in one of ATTACH_EXT (case-insensitive); the parent folder
             must exist; nothing may be there yet (a symlink included: O_EXCL)
   dataB64   standard base64 (padding optional), at most ATTACH_MAX bytes decoded

   Named errors (the code is the text before ':'): EINVAL (bad path, bad
   extension, empty or non-base64 data), EPERM (hidden component, vault escape),
   EEXIST (taken: the caller picks a free name), EFBIG (over ATTACH_MAX), ENOENT
   (no parent folder). A failed write removes the partial file. */

/// the largest file canvas_attach writes
pub const ATTACH_MAX: u64 = 64 << 20;
/// the leaf extensions canvas_attach accepts (lower case, compared case-insensitively)
pub const ATTACH_EXT: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];

pub fn attach(root: &Path, path: &str, data_b64: &str) -> Result<String, String> {
    use std::io::Write;
    let op = "attach";
    let rel = vaultfs::plugin_rel(path).map_err(|e| vaultfs::plugin_err(op, path, &e))?;
    let comps: Vec<&std::ffi::OsStr> = rel.iter().collect();
    let Some(leaf) = comps.last().and_then(|c| c.to_str()) else {
        return Err(err(op, path, "EINVAL: not a file path"));
    };
    if comps.iter().any(|c| c.as_encoded_bytes().first() == Some(&b'.')) {
        return Err(err(op, path, "EPERM: hidden path component"));
    }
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
    let bytes = vaultfs::b64_decode(data_b64).ok_or_else(|| err(op, path, "EINVAL: data is not base64"))?;
    if bytes.is_empty() {
        return Err(err(op, path, "EINVAL: empty data"));
    }
    if bytes.len() as u64 > ATTACH_MAX {
        return Err(err(op, path, "EFBIG: image too large"));
    }
    let e = |x: io::Error| vaultfs::plugin_err(op, path, &x);
    let v = Vault::open(root).map_err(e)?;
    let mut f = v.create_new(&rel, false).map_err(|x| {
        if x.kind() == io::ErrorKind::AlreadyExists {
            err(op, path, "EEXIST: file already exists")
        } else {
            e(x)
        }
    })?;
    if let Err(x) = f.write_all(&bytes).and_then(|_| f.sync_all()) {
        drop(f);
        let _ = v.unlink(&rel);
        return Err(e(x));
    }
    Ok(vaultfs::rel_slash(&rel))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    fn fresh(tag: &str) -> (PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("canvasfs-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (root, out) = (base.join("vault"), base.join("outside"));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&out).unwrap();
        (root, out)
    }

    #[test]
    fn canvasfs_read_is_byte_exact_and_write_replaces() {
        let (root, _) = fresh("rw");
        // odd spacing, key order, trailing newline: read hands it back verbatim
        let raw = "{\"nodes\":[ {\"id\":\"a\",\"type\":\"text\",\"text\":\"h\u{e9}\",\"x\":0,\"y\":0,\"width\":1,\"height\":1,\"zz\":7}],\n \"edges\":[]}\n";
        fs::write(root.join("A.canvas"), raw).unwrap();
        assert_eq!(op(&root, "read", "A.canvas", None).unwrap(), Value::String(raw.into()));
        op(&root, "write", "A.canvas", Some("{}")).unwrap();
        assert_eq!(fs::read_to_string(root.join("A.canvas")).unwrap(), "{}");
    }

    #[test]
    fn canvasfs_create_new_only_and_write_existing_only() {
        let (root, _) = fresh("create");
        fs::create_dir_all(root.join("sub")).unwrap();
        op(&root, "create", "sub/N.canvas", Some("{\"nodes\":[],\"edges\":[]}")).unwrap();
        // the empty document is created as a 0-byte file (CVR-A-004)
        assert_eq!(fs::read_to_string(root.join("sub/N.canvas")).unwrap(), "");
        op(&root, "create", "sub/M.canvas", Some("{\"nodes\":[{\"id\":\"a\"}],\"edges\":[]}")).unwrap();
        assert_eq!(fs::read_to_string(root.join("sub/M.canvas")).unwrap(), "{\"nodes\":[{\"id\":\"a\"}],\"edges\":[]}");
        let e = op(&root, "create", "sub/N.canvas", Some("{}")).unwrap_err();
        assert!(e.starts_with("EEXIST"), "{e}");
        assert_eq!(fs::read_to_string(root.join("sub/N.canvas")).unwrap(), "");
        assert!(op(&root, "write", "Ghost.canvas", Some("{}")).is_err());
        assert!(!root.join("Ghost.canvas").exists());
        // the parent is not created
        assert!(op(&root, "create", "nodir/X.canvas", Some("{}")).is_err());
        assert!(!root.join("nodir").exists());
    }

    /* CVR-B-128: "Create new canvas" with Untitled.canvas already there makes the NEXT free name and leaves
       every taken file byte-for-byte as it was (stock run twice -> "Untitled 1.canvas", never an overwrite) */
    #[test]
    fn canvasfs_new_takes_the_next_free_name_and_keeps_existing_bytes() {
        let (root, _) = fresh("new");
        let keep = "{\"nodes\":[{\"id\":\"a0\",\"type\":\"text\",\"text\":\"anchor\",\"x\":0,\"y\":0,\"width\":200,\"height\":60}],\"edges\":[]}\n";
        fs::write(root.join("Untitled.canvas"), keep).unwrap();
        let empty = Some("{\"nodes\":[],\"edges\":[]}");
        assert_eq!(op(&root, "new", "", empty).unwrap(), Value::String("Untitled 1.canvas".into()));
        assert_eq!(op(&root, "new", "", empty).unwrap(), Value::String("Untitled 2.canvas".into()));
        assert_eq!(fs::read(root.join("Untitled.canvas")).unwrap(), keep.as_bytes(), "the taken Untitled.canvas was rewritten");
        // the new boards are the empty document as an EMPTY file (CVR-A-004)
        assert_eq!(fs::metadata(root.join("Untitled 1.canvas")).unwrap().len(), 0);
        assert_eq!(fs::metadata(root.join("Untitled 2.canvas")).unwrap().len(), 0);
        // a gap is reused; a later taken name is skipped and keeps its bytes
        fs::remove_file(root.join("Untitled 1.canvas")).unwrap();
        fs::write(root.join("Untitled 3.canvas"), "three").unwrap();
        assert_eq!(op(&root, "new", "", empty).unwrap(), Value::String("Untitled 1.canvas".into()));
        assert_eq!(op(&root, "new", "", empty).unwrap(), Value::String("Untitled 4.canvas".into()));
        assert_eq!(fs::read_to_string(root.join("Untitled 3.canvas")).unwrap(), "three");
        // a folder (with or without slashes); an empty folder starts at Untitled.canvas
        fs::create_dir_all(root.join("P/Q")).unwrap();
        assert_eq!(op(&root, "new", "/P/Q/", empty).unwrap(), Value::String("P/Q/Untitled.canvas".into()));
        assert_eq!(op(&root, "new", "P/Q", Some("{\"nodes\":[{\"id\":\"n\"}],\"edges\":[]}")).unwrap(), Value::String("P/Q/Untitled 1.canvas".into()));
        assert_eq!(fs::read_to_string(root.join("P/Q/Untitled 1.canvas")).unwrap(), "{\"nodes\":[{\"id\":\"n\"}],\"edges\":[]}");
        // hidden / escaping / missing folders are refused and nothing is made
        for f in [".obsidian", "../x", "nodir"] {
            assert!(op(&root, "new", f, empty).is_err(), "new in {f:?}");
        }
        assert!(op(&root, "new", "", None).is_err(), "new without data");
        assert!(!root.join("nodir").exists());
    }

    /* i18n: canvas_io new takes the localized untitled stem from the active language; unsafe stems fall back
       to "Untitled" so a translation can never leave the folder or hide the file */
    #[test]
    fn canvasfs_new_uses_the_localized_stem_and_refuses_unsafe_ones() {
        let (root, _) = fresh("new-stem");
        let empty = Some("{\"nodes\":[],\"edges\":[]}");
        assert_eq!(op_named(&root, "new", "", empty, Some("Senza titolo")).unwrap(), Value::String("Senza titolo.canvas".into()));
        assert_eq!(op_named(&root, "new", "", empty, Some("Senza titolo")).unwrap(), Value::String("Senza titolo 1.canvas".into()));
        fs::create_dir_all(root.join("Projects")).unwrap();
        assert_eq!(op_named(&root, "new", "/Projects/", empty, Some("Senza titolo")).unwrap(), Value::String("Projects/Senza titolo.canvas".into()));
        for bad in ["", "  ", ".", "..", ".hidden", "../x", "a/b", "a\\b", "bad\0stem", "bad\nstem"] {
            let got = op_named(&root, "new", "", empty, Some(bad)).unwrap();
            let s = got.as_str().unwrap_or_default();
            assert!(s.starts_with("Untitled"), "stem {bad:?} got {s}");
        }
    }

    /* CVR-B-128 under a race: a file that appears AFTER the name was chosen and the parent resolved (another
       writer, a sync client) is never replaced — the claim is O_EXCL in the kernel, not a stat + replace */
    #[test]
    fn canvasfs_create_never_replaces_a_file_made_in_between() {
        let (root, _) = fresh("race");
        let racer = |name: &'static str| {
            let r = root.clone();
            let mut done = false;
            vaultfs::set_hook(Some(Box::new(move |p| {
                if p == "create_new:resolved" && !done {
                    done = true;
                    fs::write(r.join(name), "RACED").unwrap();
                }
            })));
        };
        racer("Untitled.canvas");
        let e = op(&root, "create", "Untitled.canvas", Some("{\"nodes\":[],\"edges\":[]}"));
        vaultfs::set_hook(None);
        assert!(e.as_ref().is_err_and(|e| e.starts_with("EEXIST")), "{e:?}");
        assert_eq!(fs::read_to_string(root.join("Untitled.canvas")).unwrap(), "RACED");
        // new: the raced name is skipped for the next one, the raced bytes stay
        fs::remove_file(root.join("Untitled.canvas")).unwrap();
        racer("Untitled.canvas");
        let n = op(&root, "new", "", Some("{\"nodes\":[],\"edges\":[]}"));
        vaultfs::set_hook(None);
        assert_eq!(n.unwrap(), Value::String("Untitled 1.canvas".into()));
        assert_eq!(fs::read_to_string(root.join("Untitled.canvas")).unwrap(), "RACED");
        // excalidraw create: same claim
        racer("D.excalidraw");
        let x = excal_op(&root, "create", "D.excalidraw", Some("{\"type\":\"excalidraw\"}"));
        vaultfs::set_hook(None);
        assert!(x.as_ref().is_err_and(|e| e.contains("EEXIST")), "{x:?}");
        assert_eq!(fs::read_to_string(root.join("D.excalidraw")).unwrap(), "RACED");
    }

    #[test]
    fn canvasfs_refuses_non_canvas_hidden_and_escaping_paths() {
        let (root, out) = fresh("refuse");
        fs::write(root.join("Note.md"), "keep").unwrap();
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(out.join("V.canvas"), "outside").unwrap();
        for p in ["Note.md", "Note.md.bak", ".canvas", ".obsidian/x.canvas", ".hidden.canvas", "../outside/V.canvas",
                  "/etc/x.canvas", "a/../B.canvas", "a\\b.canvas", "%2e%2e/x.canvas", "x.canvas\0", ""] {
            assert!(op(&root, "read", p, None).is_err(), "read {p:?}");
            assert!(op(&root, "write", p, Some("{}")).is_err(), "write {p:?}");
            assert!(op(&root, "create", p, Some("{}")).is_err(), "create {p:?}");
        }
        assert_eq!(fs::read_to_string(root.join("Note.md")).unwrap(), "keep");
        assert!(!root.join(".obsidian/x.canvas").exists());
        assert_eq!(fs::read_to_string(out.join("V.canvas")).unwrap(), "outside");
        assert!(op(&root, "unlink", "A.canvas", None).unwrap_err().starts_with("ENOSYS"));
    }

    #[cfg(unix)]
    #[test]
    fn canvasfs_symlinks_are_never_followed() {
        let (root, out) = fresh("link");
        fs::write(out.join("T.canvas"), "outside").unwrap();
        symlink(out.join("T.canvas"), root.join("L.canvas")).unwrap();
        symlink(&out, root.join("d")).unwrap();
        assert!(op(&root, "read", "L.canvas", None).is_err());
        assert!(op(&root, "write", "L.canvas", Some("pwn")).is_err());
        assert!(op(&root, "read", "d/T.canvas", None).is_err());
        assert!(op(&root, "write", "d/T.canvas", Some("pwn")).is_err());
        assert!(op(&root, "create", "d/U.canvas", Some("pwn")).is_err());
        assert_eq!(fs::read_to_string(out.join("T.canvas")).unwrap(), "outside");
        assert!(!out.join("U.canvas").exists());
        assert_eq!(list(&root), Vec::<String>::new());
    }

    #[test]
    fn excalfs_read_write_create_are_byte_exact_and_new_only() {
        let (root, _) = fresh("excrw");
        let raw = "{\n  \"type\": \"excalidraw\",\n  \"elements\": [],\n  \"x\": \"h\u{e9}\"\n}\n";
        fs::write(root.join("A.excalidraw"), raw).unwrap();
        assert_eq!(excal_op(&root, "read", "A.excalidraw", None).unwrap(), Value::String(raw.into()));
        excal_op(&root, "write", "A.excalidraw", Some("{}")).unwrap();
        assert_eq!(fs::read_to_string(root.join("A.excalidraw")).unwrap(), "{}");
        // write never creates, create never overwrites
        assert!(excal_op(&root, "write", "Ghost.excalidraw", Some("{}")).is_err());
        assert!(!root.join("Ghost.excalidraw").exists());
        assert!(excal_op(&root, "create", "A.excalidraw", Some("pwn")).unwrap_err().contains("EEXIST"));
        assert_eq!(fs::read_to_string(root.join("A.excalidraw")).unwrap(), "{}");
        excal_op(&root, "create", "Untitled.excalidraw", Some("{\"type\":\"excalidraw\"}")).unwrap();
        assert_eq!(fs::read_to_string(root.join("Untitled.excalidraw")).unwrap(), "{\"type\":\"excalidraw\"}");
        assert!(excal_op(&root, "create", "nodir/U.excalidraw", Some("{}")).is_err());
        assert!(excal_op(&root, "write", "A.excalidraw", None).is_err());
        assert!(excal_op(&root, "trash", "A.excalidraw", None).unwrap_err().starts_with("ENOSYS"));
    }

    #[test]
    fn excalfs_refuses_notes_canvases_hidden_and_escaping_paths() {
        let (root, out) = fresh("excref");
        fs::write(root.join("Note.md"), "keep").unwrap();
        fs::write(root.join("D.excalidraw.md"), "keep").unwrap();
        fs::write(root.join("C.canvas"), "keep").unwrap();
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(out.join("V.excalidraw"), "outside").unwrap();
        for p in ["Note.md", "D.excalidraw.md", "C.canvas", ".excalidraw", ".obsidian/x.excalidraw", ".h.excalidraw",
                  "../outside/V.excalidraw", "/etc/x.excalidraw", "a/../B.excalidraw", "a\\b.excalidraw",
                  "%2e%2e/x.excalidraw", "x.excalidraw\0", ""] {
            assert!(excal_op(&root, "read", p, None).is_err(), "read {p:?}");
            assert!(excal_op(&root, "write", p, Some("{}")).is_err(), "write {p:?}");
            assert!(excal_op(&root, "create", p, Some("{}")).is_err(), "create {p:?}");
        }
        for (p, want) in [("Note.md", "keep"), ("D.excalidraw.md", "keep"), ("C.canvas", "keep")] {
            assert_eq!(fs::read_to_string(root.join(p)).unwrap(), want);
        }
        assert!(!root.join(".obsidian/x.excalidraw").exists());
        assert_eq!(fs::read_to_string(out.join("V.excalidraw")).unwrap(), "outside");
    }

    #[cfg(unix)]
    #[test]
    fn excalfs_symlinks_are_never_followed() {
        let (root, out) = fresh("exclink");
        fs::write(out.join("T.excalidraw"), "outside").unwrap();
        symlink(out.join("T.excalidraw"), root.join("L.excalidraw")).unwrap();
        symlink(&out, root.join("d")).unwrap();
        assert!(excal_op(&root, "read", "L.excalidraw", None).is_err());
        assert!(excal_op(&root, "write", "L.excalidraw", Some("pwn")).is_err());
        assert!(excal_op(&root, "create", "L.excalidraw", Some("pwn")).is_err());
        assert!(excal_op(&root, "read", "d/T.excalidraw", None).is_err());
        assert!(excal_op(&root, "create", "d/U.excalidraw", Some("pwn")).is_err());
        assert_eq!(fs::read_to_string(out.join("T.excalidraw")).unwrap(), "outside");
        assert!(!out.join("U.excalidraw").exists());
    }

    #[test]
    fn excalfs_list_finds_plain_drawings_only() {
        let (root, out) = fresh("exclist");
        fs::create_dir_all(root.join("b/c")).unwrap();
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        for p in ["Drawing 1.excalidraw", "b/c/Y.EXCALIDRAW", "b/n.md", "D.excalidraw.md", "C.canvas",
                  ".obsidian/x.excalidraw", "b/.h.excalidraw", ".excalidraw"] {
            fs::write(root.join(p), "{}").unwrap();
        }
        fs::create_dir_all(root.join("dir.excalidraw")).unwrap();
        fs::write(out.join("T.excalidraw"), "outside").unwrap();
        #[cfg(unix)]
        symlink(out.join("T.excalidraw"), root.join("L.excalidraw")).unwrap();
        let want = json!(["Drawing 1.excalidraw", "b/c/Y.EXCALIDRAW"]);
        assert_eq!(json!(excal_list(&root)), want);
        assert_eq!(excal_op(&root, "list", "", None).unwrap(), want);
        // list takes no path: whatever is passed is ignored, never resolved or read
        assert_eq!(excal_op(&root, "list", "../outside/T.excalidraw", None).unwrap(), want);
    }

    #[test]
    fn canvasfs_list_finds_canvas_files_only() {
        let (root, _) = fresh("list");
        fs::create_dir_all(root.join("b/c")).unwrap();
        fs::create_dir_all(root.join(".trash")).unwrap();
        for p in ["Z.canvas", "b/c/Y.canvas", "b/n.md", ".trash/old.canvas", "b/.h.canvas", "b/x.canvas.md"] {
            fs::write(root.join(p), "{}").unwrap();
        }
        fs::create_dir_all(root.join("dir.canvas")).unwrap();
        assert_eq!(list(&root), vec!["Z.canvas".to_string(), "b/c/Y.canvas".to_string()]);
        assert_eq!(op(&root, "list", "", None).unwrap(), json!(["Z.canvas", "b/c/Y.canvas"]));
    }

    #[test]
    fn canvasfs_media_lists_audio_and_video_only() {
        let (root, _) = fresh("media");
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::create_dir_all(root.join(".trash")).unwrap();
        for p in ["s.mp3", "a/b/C.MP4", "a/x.png", "a/n.md", ".trash/t.mp3", "a/.h.mp4", ".mp3", "a/v.mp4.md", "B.canvas"] {
            fs::write(root.join(p), "x").unwrap();
        }
        fs::create_dir_all(root.join("dir.webm")).unwrap();
        assert_eq!(op(&root, "media", "", None).unwrap(), json!(["a/b/C.MP4", "s.mp3"]));
        assert_eq!(list(&root), vec!["B.canvas".to_string()]);
    }

    #[test]
    fn canvasfs_rejects_non_utf8_and_oversized() {
        let (root, _) = fresh("big");
        fs::write(root.join("B.canvas"), [0xff, 0xfe, 0x00]).unwrap();
        assert!(op(&root, "read", "B.canvas", None).unwrap_err().starts_with("EILSEQ"));
        let big = "x".repeat(CANVAS_MAX as usize + 1);
        assert!(op(&root, "write", "B.canvas", Some(&big)).unwrap_err().starts_with("EFBIG"));
        assert_eq!(fs::read(root.join("B.canvas")).unwrap(), vec![0xff, 0xfe, 0x00]);
        assert!(op(&root, "write", "B.canvas", None).is_err());
    }
    #[test]
    fn canvasfs_rename_keeps_bytes_and_never_overwrites() {
        let (root, out) = fresh("rename");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("A.canvas"), "{\"nodes\":[]}\n").unwrap();
        fs::write(root.join("Taken.canvas"), "keep").unwrap();
        op(&root, "rename", "A.canvas", Some("sub/B.canvas")).unwrap();
        assert!(!root.join("A.canvas").exists());
        assert_eq!(fs::read_to_string(root.join("sub/B.canvas")).unwrap(), "{\"nodes\":[]}\n");
        assert!(op(&root, "rename", "sub/B.canvas", Some("Taken.canvas")).unwrap_err().starts_with("EEXIST"));
        assert_eq!(fs::read_to_string(root.join("Taken.canvas")).unwrap(), "keep");
        for to in ["B.md", ".trash/B.canvas", "../outside/B.canvas", "nodir/B.canvas"] {
            assert!(op(&root, "rename", "sub/B.canvas", Some(to)).is_err(), "rename to {to:?}");
        }
        assert!(op(&root, "rename", "sub/B.canvas", None).is_err());
        assert!(root.join("sub/B.canvas").exists());
        assert!(fs::read_dir(&out).unwrap().next().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn canvasfs_relink_rewrites_file_cards_only_byte_exact() {
        let (root, out) = fresh("relink");
        // odd spacing, a subpath, an escaped spelling of the same path, a text card and an x-key naming it too
        let src = "{\"nodes\":[ {\"id\":\"f1\" , \"type\":\"file\",\"file\":\"Note.md\",\"subpath\":\"#H\",\"x\":1.50},\n\
                   {\"file\":\"No\\u0074e.md\",\"type\":\"file\",\"id\":\"f2\"},{\"id\":\"f3\",\"type\":\"file\",\"file\":\"Other.md\"},\n\
                   {\"id\":\"t\",\"type\":\"text\",\"text\":\"Note.md\",\"file\":\"Note.md\"},{\"id\":\"g\",\"type\":\"group\",\"x-o\":{\"type\":\"file\",\"file\":\"Note.md\"}}],\n\
                   \"edges\":[],\"x-root\":{\"nodes\":[{\"type\":\"file\",\"file\":\"Note.md\"}]}}";
        let want = src.replacen("\"file\":\"Note.md\",\"subpath\"", "\"file\":\"d/Re named.md\",\"subpath\"", 1).replacen("\"No\\u0074e.md\"", "\"d/Re named.md\"", 1);
        fs::write(root.join("S.canvas"), src).unwrap();
        fs::write(root.join("Bad.canvas"), "{\"nodes\":[{\"type\":\"file\",\"file\":\"Note.md\"}").unwrap();
        fs::write(root.join("U.canvas"), "{\"nodes\":[{\"id\":\"a\",\"type\":\"file\",\"file\":\"Other.md\"}]}").unwrap();
        fs::write(out.join("T.canvas"), "{\"nodes\":[{\"id\":\"a\",\"type\":\"file\",\"file\":\"Note.md\"}]}").unwrap();
        symlink(out.join("T.canvas"), root.join("L.canvas")).unwrap();
        let d = r#"{"from":"Note.md","to":"d/Re named.md"}"#;
        assert_eq!(op(&root, "relink", "", Some(d)).unwrap(), json!(["S.canvas"]));
        assert_eq!(fs::read_to_string(root.join("S.canvas")).unwrap(), want);
        assert_eq!(op(&root, "relink", "", Some(d)).unwrap(), json!([]));   // nothing left to point
        assert_eq!(fs::read_to_string(root.join("Bad.canvas")).unwrap(), "{\"nodes\":[{\"type\":\"file\",\"file\":\"Note.md\"}");
        assert_eq!(fs::read_to_string(root.join("U.canvas")).unwrap(), "{\"nodes\":[{\"id\":\"a\",\"type\":\"file\",\"file\":\"Other.md\"}]}");
        assert!(fs::read_to_string(out.join("T.canvas")).unwrap().contains("\"Note.md\""));
        for bad in [None, Some("{}"), Some("[]"), Some(r#"{"from":"/etc/x","to":"a.md"}"#), Some(r#"{"from":"a.md","to":"../a.md"}"#)] {
            assert!(op(&root, "relink", "", bad).is_err(), "relink {bad:?}");
        }
        let v: Value = serde_json::from_str(&fs::read_to_string(root.join("S.canvas")).unwrap()).unwrap();
        assert_eq!(v["nodes"][0]["file"], json!("d/Re named.md"));
        assert_eq!(v["nodes"][3]["file"], json!("Note.md"));
    }

    #[cfg(unix)]
    #[test]
    fn canvasfs_trash_moves_into_dot_trash() {
        let (root, out) = fresh("trash");
        fs::write(root.join("D.canvas"), "one").unwrap();
        assert_eq!(op(&root, "trash", "D.canvas", None).unwrap(), json!(".trash/D.canvas"));
        fs::write(root.join("D.canvas"), "two").unwrap();
        assert_eq!(op(&root, "trash", "D.canvas", None).unwrap(), json!(".trash/D.1.canvas"));
        assert!(!root.join("D.canvas").exists());
        assert_eq!(fs::read_to_string(root.join(".trash/D.canvas")).unwrap(), "one");
        assert_eq!(fs::read_to_string(root.join(".trash/D.1.canvas")).unwrap(), "two");
        fs::write(out.join("T.canvas"), "outside").unwrap();
        symlink(out.join("T.canvas"), root.join("L.canvas")).unwrap();
        assert!(op(&root, "trash", "L.canvas", None).is_err());
        assert!(op(&root, "trash", "Gone.canvas", None).is_err());
        assert_eq!(fs::read_to_string(out.join("T.canvas")).unwrap(), "outside");
    }

    #[test]
    fn canvasfs_links_lists_file_cards() {
        let (root, _) = fresh("links");
        fs::write(root.join("S.canvas"), r#"{"nodes":[{"id":"f","type":"file","file":"Note.md"},{"id":"g","type":"file","file":"Note.md"},{"id":"t","type":"text","text":"Other.md"}]}"#).unwrap();
        fs::write(root.join("Bad.canvas"), "not json").unwrap();
        fs::write(root.join("E.canvas"), "{\"nodes\":[]}").unwrap();
        assert_eq!(op(&root, "links", "", None).unwrap(), json!({"S.canvas": ["Note.md"]}));
    }

    const PNG1: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 1, 2, 0xff];

    #[test]
    fn canvasfs_attach_writes_new_bytes_exactly() {
        let (root, _) = fresh("attach");
        fs::create_dir_all(root.join("sub")).unwrap();
        let b = vaultfs::b64_encode(PNG1);
        assert_eq!(attach(&root, "Board.png", &b).unwrap(), "Board.png");
        assert_eq!(fs::read(root.join("Board.png")).unwrap(), PNG1);
        for p in ["sub/a.JPG", "sub/b.jpeg", "c.gif", "d.webp", "Board 1.png"] {
            assert_eq!(attach(&root, p, &b).unwrap(), p);
            assert_eq!(fs::read(root.join(p)).unwrap(), PNG1, "{p}");
        }
        // padding is optional
        assert!(attach(&root, "np.png", b.trim_end_matches('=')).is_ok());
        assert_eq!(fs::read(root.join("np.png")).unwrap(), PNG1);
    }

    #[test]
    fn canvasfs_attach_never_overwrites() {
        let (root, _) = fresh("attach-ex");
        fs::write(root.join("Board.png"), "keep").unwrap();
        fs::create_dir_all(root.join("dir.png")).unwrap();
        let b = vaultfs::b64_encode(PNG1);
        assert!(attach(&root, "Board.png", &b).unwrap_err().starts_with("EEXIST"));
        assert_eq!(fs::read_to_string(root.join("Board.png")).unwrap(), "keep");
        assert!(attach(&root, "dir.png", &b).is_err());
        assert!(root.join("dir.png").is_dir());
        // the parent is not created
        assert!(attach(&root, "nodir/x.png", &b).is_err());
        assert!(!root.join("nodir").exists());
    }

    #[cfg(unix)]
    #[test]
    fn canvasfs_attach_refuses_traversal_absolute_hidden_and_symlinks() {
        let (root, out) = fresh("attach-esc");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(out.join("T.png"), "outside").unwrap();
        symlink(out.join("T.png"), root.join("L.png")).unwrap();
        symlink(out.join("Dangling.png"), root.join("D.png")).unwrap();
        symlink(&out, root.join("d")).unwrap();
        let b = vaultfs::b64_encode(PNG1);
        for p in ["../outside/U.png", "a/../U.png", "/etc/U.png", out.join("U.png").to_str().unwrap(), "%2e%2e/U.png",
                  "a\\U.png", "U.png\0", "", ".obsidian/U.png", ".U.png", "d/U.png", "d/T.png", "L.png", "D.png", "C:/U.png"] {
            assert!(attach(&root, p, &b).is_err(), "attach {p:?}");
        }
        assert_eq!(fs::read_to_string(out.join("T.png")).unwrap(), "outside");
        assert!(!out.join("U.png").exists());
        assert!(!out.join("Dangling.png").exists());
        assert!(!root.join(".obsidian/U.png").exists());
        assert!(attach(&root, "../outside/U.png", &b).unwrap_err().starts_with("EPERM"));
        assert!(attach(&root, ".obsidian/U.png", &b).unwrap_err().starts_with("EPERM"));
    }

    #[test]
    fn canvasfs_attach_refuses_bad_ext_bad_base64_and_oversize() {
        let (root, _) = fresh("attach-bad");
        let b = vaultfs::b64_encode(PNG1);
        for p in ["Note.md", "x.canvas", "x.svg", "x.png.md", "png", "x.", "x.pngx", "noext"] {
            assert!(attach(&root, p, &b).unwrap_err().starts_with("EINVAL"), "ext {p:?}");
            assert!(!root.join(p).exists(), "{p}");
        }
        for d in ["", "====", "not base64!", "QUJD\nREVG", "data:image/png;base64,QUJD"] {
            assert!(attach(&root, "b.png", d).unwrap_err().starts_with("EINVAL"), "data {d:?}");
        }
        assert!(!root.join("b.png").exists());
        let big = "A".repeat((ATTACH_MAX.div_ceil(3) * 4) as usize + 4);
        assert!(attach(&root, "big.png", &big).unwrap_err().starts_with("EFBIG"));
        // exactly over the decoded cap (4 chars -> 3 bytes; cap+3 bytes)
        let over = "A".repeat(((ATTACH_MAX + 3) / 3 * 4) as usize);
        assert!(over.len() as u64 <= ATTACH_MAX.div_ceil(3) * 4 + 4);
        assert!(attach(&root, "big.png", &over).unwrap_err().starts_with("EFBIG"));
        assert!(!root.join("big.png").exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    }

    // BESPOKE test fixture (not an icon, not Lucide).
    // goal excal-export (#606): the shape upstream's exportToSvg writes (fonts inlined as data: URLs, the scene
    // payload in comments, an image as a data: URL, a fragment <use>)
    const SVG_OK: &str = r##"<svg version="1.1" xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 10 10" width="10" height="10"><!-- svg-source:excalidraw --><metadata><!-- payload-type:application/vnd.excalidraw+json --><!-- payload-start -->eyJ2ZXJzaW9uIjoiMSJ9<!-- payload-end --></metadata><defs><style class="style-fonts">
      @font-face { font-family: Excalifont; src: url(data:font/woff2;base64,d09GMgABAAAA); }</style></defs><rect x="0" y="0" width="10" height="10" fill="#ffffff"></rect><symbol id="image-1"><image href="data:image/png;base64,iVBORw0KGgo=" width="1" height="1"></image></symbol><use href="#image-1" width="1" height="1"></use><g transform="translate(1 1)"><text x="0" y="0" font-family="Excalifont, Xiaolai, Segoe UI Emoji" style="white-space: pre;">see https://example.org &lt;img src=x&gt;</text></g></svg>"##;

    #[test]
    fn excal_export_svg_remote_refs_are_found() {
        assert_eq!(svg_remote_ref(SVG_OK), None, "a self-contained export (text naming a URL is words, not a reference)");
        let font = SVG_OK.replace("url(data:font/woff2;base64,d09GMgABAAAA)", "url(http://tauri.localhost/vendor/excalidraw/fonts/Excalifont/E.woff2)");
        for (why, s) in [
            ("http font", font.clone()),
            ("tauri-origin font", SVG_OK.replace("url(data:font/woff2;base64,d09GMgABAAAA)", "url(tauri://localhost/vendor/excalidraw/fonts/E.woff2)")),
            ("quoted font", SVG_OK.replace("url(data:font/woff2;base64,d09GMgABAAAA)", "url( 'https://x.test/f.woff2' )")),
            ("@import", SVG_OK.replace("@font-face", "@import 'x.css'; @font-face")),
            ("image href", SVG_OK.replace("href=\"data:image/png;base64,iVBORw0KGgo=\"", "href=\"https://x.test/a.png\"")),
            ("relative image", SVG_OK.replace("href=\"data:image/png;base64,iVBORw0KGgo=\"", "xlink:href=\"a.png\"")),
            ("file image", SVG_OK.replace("href=\"data:image/png;base64,iVBORw0KGgo=\"", "HREF='file:///etc/passwd'")),
            ("link", SVG_OK.replace("<g transform", "<a href=\"https://x.test\"><g transform").replace("</g></svg>", "</g></a></svg>")),
            ("style attr", SVG_OK.replace("style=\"white-space: pre;\"", "style=\"fill: url(https://x.test/#p)\"")),
            ("fill attr", SVG_OK.replace("fill=\"#ffffff\"", "fill=\"url(//x.test/p)\"")),
            ("protocol-relative", SVG_OK.replace("fill=\"#ffffff\"", "fill=\"//x.test/p\"")),
            ("foreign img", SVG_OK.replace("</svg>", "<foreignObject><img src=\"http://x.test/a.png\"/></foreignObject></svg>")),
            ("stylesheet PI", format!("<?xml-stylesheet href=\"https://x.test/s.css\"?>{SVG_OK}")),
            ("doctype", format!("<!DOCTYPE svg [<!ENTITY x SYSTEM \"http://x.test\">]>{SVG_OK}")),
            ("cdata", SVG_OK.replace("<style class=\"style-fonts\">", "<style><![CDATA[@font-face{src:url(https://x.test/f)}]]></style><style>")),
            ("unterminated", SVG_OK.replace("</svg>", "<image href=\"data:x")),
            // PR #615 review: code, handlers, encoded references, CSS escapes, non-image data
            ("script", SVG_OK.replace("</svg>", "<script>fetch('https://x.test/x')</script></svg>")),
            ("prefixed script", SVG_OK.replace("</svg>", "<h:script xmlns:h=\"http://www.w3.org/1999/xhtml\">1</h:script></svg>")),
            ("onload", SVG_OK.replace("<svg version", "<svg onload=\"fetch('//x.test/x')\" version")),
            ("prefixed handler", SVG_OK.replace("<rect x", "<rect ev:onclick=\"1\" x")),
            ("smil", SVG_OK.replace("</use>", "<set attributeName=\"href\" to=\"#a\"/></use>")),
            ("animate values", SVG_OK.replace("</use>", "<animate attributeName=\"href\" values=\"&#47;&#47;x.test/x\"/></use>")),
            ("encoded //", SVG_OK.replace("fill=\"#ffffff\"", "fill=\"&#47;&#x2F;x.test/p\"")),
            ("encoded scheme", SVG_OK.replace("href=\"data:image/png;base64,iVBORw0KGgo=\"", "href=\"&#104;ttps://x.test/a.png\"")),
            ("tab in scheme", SVG_OK.replace("fill=\"#ffffff\"", "fill=\"ht&#9;tps://x.test/p\"")),
            ("encoded url()", SVG_OK.replace("fill=\"#ffffff\"", "fill=\"&#117;rl(https://x.test/p)\"")),
            ("encoded style text", SVG_OK.replace("url(data:font/woff2;base64,d09GMgABAAAA)", "&#117;rl(https://x.test/f)")),
            ("unknown entity", SVG_OK.replace("fill=\"#ffffff\"", "fill=\"&nbsp;\"")),
            ("css escape", SVG_OK.replace("url(data:font/woff2;base64,d09GMgABAAAA)", "\\75 rl(https://x.test/f)")),
            ("image-set", SVG_OK.replace("style=\"white-space: pre;\"", "style=\"fill: image-set('https://x.test/p' 1x)\"")),
            ("html data link", SVG_OK.replace("<use href=\"#image-1\"", "<a href=\"data:text/html,x\"><rect/></a><use href=\"#image-1\"")),
            ("data use", SVG_OK.replace("<use href=\"#image-1\"", "<use href=\"data:image/svg+xml,x#a\"")),
            ("html data image", SVG_OK.replace("href=\"data:image/png;base64,iVBORw0KGgo=\"", "href=\"data:text/html,x\"")),
            ("foreignObject", SVG_OK.replace("</svg>", "<foreignObject><div>x</div></foreignObject></svg>")),
        ] {
            assert!(svg_remote_ref(&s).is_some(), "{why}: not found");
        }
        // read as a parser reads it, not over-refused: plain entities, a self-closing <style/>, a fragment link
        for (why, s) in [
            ("entities", SVG_OK.replace("Segoe UI Emoji", "Segoe UI Emoji &amp; &#65;")),
            ("self-closing style", SVG_OK.replace("<defs>", "<defs><style/>")),
            ("fragment link", SVG_OK.replace("<use href", "<a href=\"#image-1\"><rect/></a><use href")),
        ] {
            assert_eq!(svg_remote_ref(&s), None, "{why}: refused");
        }
    }

    #[test]
    fn excal_export_writes_new_png_and_svg_only() {
        let (root, _) = fresh("excexp");
        fs::create_dir_all(root.join("Drawings")).unwrap();
        let png = vaultfs::b64_encode(PNG1);
        let svg = vaultfs::b64_encode(SVG_OK.as_bytes());
        assert_eq!(excal_op(&root, "export", "Drawings/A.png", Some(&png)).unwrap(), Value::String("Drawings/A.png".into()));
        assert_eq!(fs::read(root.join("Drawings/A.png")).unwrap(), PNG1);
        assert_eq!(excal_op(&root, "export", "Drawings/A.excalidraw.SVG", Some(&svg)).unwrap(), Value::String("Drawings/A.excalidraw.SVG".into()));
        assert_eq!(fs::read_to_string(root.join("Drawings/A.excalidraw.SVG")).unwrap(), SVG_OK);
        // never an overwrite: EEXIST, the bytes stay
        assert!(excal_op(&root, "export", "Drawings/A.png", Some(&vaultfs::b64_encode(b"\x89PNG\r\n\x1a\nother"))).unwrap_err().contains("EEXIST"));
        assert_eq!(fs::read(root.join("Drawings/A.png")).unwrap(), PNG1);
        // the content must match the extension; an SVG with a remote reference is refused and leaves nothing
        assert!(excal_op(&root, "export", "B.png", Some(&svg)).unwrap_err().starts_with("EINVAL"));
        assert!(excal_op(&root, "export", "B.svg", Some(&png)).is_err());
        let remote = vaultfs::b64_encode(SVG_OK.replace("url(data:font/woff2;base64,d09GMgABAAAA)", "url(http://tauri.localhost/f.woff2)").as_bytes());
        assert!(excal_op(&root, "export", "B.svg", Some(&remote)).unwrap_err().contains("remote reference"));
        assert!(excal_op(&root, "export", "B.svg", Some(&vaultfs::b64_encode(b"<html></html>"))).is_err());
        assert!(!root.join("B.png").exists() && !root.join("B.svg").exists());
        for d in [None, Some(""), Some("not base64!")] {
            assert!(excal_op(&root, "export", "C.png", d).unwrap_err().starts_with("EINVAL"), "data {d:?}");
        }
        let big = "A".repeat((EXPORT_MAX.div_ceil(3) * 4) as usize + 4);
        assert!(excal_op(&root, "export", "C.png", Some(&big)).unwrap_err().starts_with("EFBIG"));
        assert!(!root.join("C.png").exists());
    }

    #[test]
    fn excal_export_refuses_bad_names_traversal_hidden_and_symlinks() {
        let (root, out) = fresh("excexp-bad");
        let png = vaultfs::b64_encode(PNG1);
        for p in ["A.excalidraw", "Note.md", "x.jpg", "x.", "png", "x.pngx", "noext", "x.png.md"] {
            assert!(excal_op(&root, "export", p, Some(&png)).unwrap_err().starts_with("EINVAL"), "ext {p:?}");
        }
        for p in ["../outside/T.png", "/etc/T.png", ".obsidian/T.png", "a/../T.png", "a\\T.png", "%2e%2e/T.png", "nodir/T.png", ""] {
            assert!(excal_op(&root, "export", p, Some(&png)).is_err(), "path {p:?}");
        }
        assert!(!out.join("T.png").exists() && !root.join(".obsidian").exists());
        #[cfg(unix)]
        {
            fs::write(out.join("T.png"), "outside").unwrap();
            symlink(out.join("T.png"), root.join("L.png")).unwrap();
            symlink(out.join("Nope.png"), root.join("Dangling.png")).unwrap();
            symlink(&out, root.join("d")).unwrap();
            assert!(excal_op(&root, "export", "L.png", Some(&png)).unwrap_err().contains("EEXIST"));
            assert!(excal_op(&root, "export", "Dangling.png", Some(&png)).is_err());
            assert!(excal_op(&root, "export", "d/U.png", Some(&png)).is_err());
            assert_eq!(fs::read_to_string(out.join("T.png")).unwrap(), "outside");
            assert!(!out.join("Nope.png").exists() && !out.join("U.png").exists());
        }
    }

    #[test]
    fn excal_font_asset_is_a_bundled_woff2_only() {
        assert_eq!(font_asset("Excalifont/Excalifont-Regular-349fac6ca4700ffec595a7150a0d1e1d.woff2").unwrap(),
            "vendor/excalidraw/fonts/Excalifont/Excalifont-Regular-349fac6ca4700ffec595a7150a0d1e1d.woff2");
        for p in ["", "Excalifont", "E.woff2", "../x/E.woff2", "Excalifont/../E.woff2", "Excalifont/..woff2", ".x/E.woff2",
                  "Excalifont/E.woff", "Excalifont/E.woff2/x", "a/b/E.woff2", "Excalifont/E%2e.woff2", "Excalifont/E .woff2",
                  "/Excalifont/E.woff2", "Excalifont\\E.woff2", "Excalifont/.woff2"] {
            assert!(font_asset(p).is_err(), "{p:?}");
        }
    }

    /// goal excal-export (#606): the wiring. The view writes exports ONLY through excal_io export (never canvas_attach,
    /// never a download), the capture is scoped to our Export image dialog, the font reader is registered, and the
    /// two notices exist in every locale (i18n.rs checks the key set).
    #[test]
    fn excal_export_is_wired_through_excal_io_only() {
        let js = include_str!("../../ui/plugins/excalidraw.js");
        let main_js = include_str!("../../ui/main.js");
        let main_rs = include_str!("main.rs");
        assert!(main_js.contains("exportImage: async (p, dataB64) => {\n          const wrote = await inv(\"excal_io\", { op: \"export\", path: p, data: dataB64 });\n          try { await refreshTree(); }"));
        assert!(main_js.contains("font: rel => inv(\"excal_font\", { path: rel }),"));
        assert!(main_rs[main_rs.find("generate_handler![").unwrap()..].contains("excal_io, excal_font,"), "excal_font not registered");
        assert_eq!(js.matches("deps.exportImage(").count(), 1, "one writer");
        assert!(!js.contains("canvas_attach") && !js.contains("showSaveFilePicker"));
        assert!(js.contains("s.openDialog && s.openDialog.name === \"imageExport\"") && js.contains("expOpen(v)) return v;"), "capture not scoped to the dialog");
        assert!(js.contains("installProbe(); installExport();"), "capture not installed with the probe");
        assert!(js.contains("if (ext === \".svg\") bytes = new TextEncoder().encode(cleanSvg("), "SVG not cleaned");
        assert!(js.contains("if (!/^EEXIST/.test(errText(e)) || i >= EXPORT_TRIES) throw e;"), "only EEXIST moves on to the next name");
        // the English fallback in the view is en/main.ftl's text (i18n.rs checks every locale has the key set)
        let en = include_str!("../../locales/en/main.ftl");
        assert!(en.contains("\nexcal-export-done = Exported to { $path }\n") && en.contains("\nexcal-export-failed = Image not exported: { $error }\n"));
        assert!(js.contains("tx(\"excal-export-done\", \"Exported to \" + wrote, { path: wrote })"));
        assert!(js.contains("tx(\"excal-export-failed\", \"Image not exported: \" + m, { error: m })"));
    }
}
