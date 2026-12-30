// SPDX-License-Identifier: GPL-3.0-or-later
//! #485 — move / rename ONE non-note file of the vault from the File explorer (a drag onto a folder or the
//! root, a selection drag, "Move file to...", the palette move, "Rename...") and rewrite the references to it.
//!
//! Measured on stock 1.13.7 (harness phases mvatt / mvattstock, scripts/mvatt-golden), black box:
//!   * with "Automatically update internal links" on, EVERY link that resolved to the moved file is written
//!     again in the vault's "New link format" (newLinkFormat): shortest = the file name when no other vault file
//!     has that name, else the full vault path; absolute = the full vault path (no leading "/"); relative = the
//!     path from the linking note. Wikilinks keep their "!", #subpath and |alias; Markdown links keep their text
//!     and #subpath and are percent-encoded (encodeURI) — "../att/img.png" and "/att/img.png" become "img.png"
//!     in the shortest format. Frontmatter links are text like any other. Links to OTHER files are not touched.
//!   * with it off, no note is written.
//!   * canvas file cards follow the file either way — the UI does that through canvas_io relink (the same call
//!     a note move makes), so the open boards reload.
//!
//! Data-loss rules: every rewrite is computed BEFORE the file moves; the move is vaultfs::move_file (target
//! claimed O_EXCL: an existing file is refused, nothing is written); each note is replaced atomically, and if
//! one write fails the notes already written get their old bytes back and the file moves back. Notes over the
//! index read cap (content "") and fenced / inline code are never rewritten.
use std::collections::HashMap;
use std::path::Path;

use crate::index::Index;
use crate::vaultfs;

/// every regular, non-hidden file of the vault ('/'-separated vault paths, sorted). Symlinks are never listed.
pub(crate) fn vault_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    vaultfs::walk_tree(root, vaultfs::MAX_WALK_DEPTH, |e, _| {
        let Some(n) = e.name.to_str() else { return false };
        if n.starts_with('.') {
            return false;
        }
        let Some(ft) = e.ft else { return false };
        if ft.is_dir() {
            return true;
        }
        if ft.is_file() && e.rel.to_str().is_some() {
            out.push(vaultfs::rel_slash(&e.rel));
        }
        false
    });
    out.sort();
    out
}

/// #626 explorer sort: (vault path, modified ms, created ms) of every non-hidden regular file — the same
/// walk and boundary as vault_files (no symlink followed or listed, dot entries skipped). "Created" is the
/// birth time the reference app sorts by (recon EXS: creation order, not st_ctime); where the filesystem has
/// none it falls back to the change time (unix) or the modified time, as the reference's runtime does.
/// Read-only: lstat of each listed entry, nothing opened.
pub(crate) fn file_times_in(root: &Path) -> Vec<(String, f64, f64)> {
    fn ms(t: std::io::Result<std::time::SystemTime>) -> Option<f64> {
        let d = t.ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
        Some(d.as_secs_f64() * 1000.0)
    }
    let mut out = Vec::new();
    vaultfs::walk_tree(root, vaultfs::MAX_WALK_DEPTH, |e, _| {
        let Some(n) = e.name.to_str() else { return false };
        if n.starts_with('.') {
            return false;
        }
        let Some(ft) = e.ft else { return false };
        if ft.is_dir() {
            return true;
        }
        if !ft.is_file() || e.rel.to_str().is_none() {
            return false;
        }
        let Ok(m) = std::fs::symlink_metadata(&e.path) else { return false };
        if !m.file_type().is_file() {
            return false; // swapped for a link / dir since the listing: not listed
        }
        let mt = ms(m.modified()).unwrap_or(0.0);
        #[cfg(unix)]
        let fallback = {
            use std::os::unix::fs::MetadataExt;
            m.ctime() as f64 * 1000.0 + (m.ctime_nsec() as f64 / 1e6)
        };
        #[cfg(not(unix))]
        let fallback = mt;
        let bt = ms(m.created()).unwrap_or(fallback);
        out.push((vaultfs::rel_slash(&e.rel), mt, bt));
        false
    });
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn is_md(p: &str) -> bool {
    p.ends_with(".md") // a note is exactly "x.md" (qs_files lists "Up.MD" as a file)
}
fn leaf(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}
fn parent(p: &str) -> &str {
    p.rfind('/').map(|i| &p[..i]).unwrap_or("")
}

/// `rel` against folder `dir` ("" = root): "." and ".." folded; None if it climbs out of the vault
fn join(dir: &str, rel: &str) -> Option<String> {
    let mut v: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    for s in rel.split('/') {
        match s {
            "" | "." => {}
            ".." => {
                v.pop()?;
            }
            s => v.push(s),
        }
    }
    Some(v.join("/"))
}

/// the path from folder `dir` to vault path `t` ("../att/x.png")
fn relpath(dir: &str, t: &str) -> String {
    let d: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    let tp: Vec<&str> = t.split('/').collect();
    let mut k = 0;
    while k < d.len() && k + 1 < tp.len() && d[k] == tp[k] {
        k += 1;
    }
    let mut out: Vec<&str> = vec![".."; d.len() - k];
    out.extend_from_slice(&tp[k..]);
    out.join("/")
}

/// JS encodeURI: everything but A-Z a-z 0-9 and -_.!~*'();/?:@&=+$,# is %XX (UTF-8 bytes)
fn encode_uri(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'();/?:@&=+$,#".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}
fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut o = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                o.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        o.push(b[i]);
        i += 1;
    }
    String::from_utf8(o).unwrap_or_else(|_| s.to_string())
}

/// a set of vault file paths with the two lookups a link needs (case-insensitive, as link resolution is)
pub(crate) struct Files {
    by_path: HashMap<String, String>,
    by_name: HashMap<String, Vec<String>>,
}
impl Files {
    pub(crate) fn new<'a>(it: impl IntoIterator<Item = &'a String>) -> Files {
        let (mut by_path, mut by_name) = (HashMap::new(), HashMap::<String, Vec<String>>::new());
        for p in it {
            by_path.insert(p.to_lowercase(), p.clone());
            by_name.entry(leaf(p).to_lowercase()).or_default().push(p.clone());
        }
        Files { by_path, by_name }
    }
    fn get(&self, p: &str) -> Option<&str> {
        self.by_path.get(&p.to_lowercase()).map(String::as_str)
    }
    /// a link path from a note in folder `dir`: the vault path, then the path from the note's folder, then the
    /// files whose path ends with it (the note's own folder first, then the shortest path)
    fn resolve(&self, lp: &str, dir: &str) -> Option<String> {
        let lp = lp.trim();
        if lp.is_empty() {
            return None;
        }
        if let Some(p) = self.get(lp) {
            return Some(p.to_string());
        }
        if let Some(p) = join(dir, lp).and_then(|j| self.get(&j).map(str::to_string)) {
            return Some(p);
        }
        let low = lp.to_lowercase();
        let suf = format!("/{}", low.trim_start_matches('/'));
        let mut c: Vec<&String> =
            self.by_name.get(leaf(&low))?.iter().filter(|p| p.to_lowercase().ends_with(&suf) || p.to_lowercase() == low).collect();
        c.sort_by_key(|p| (parent(p) != dir, p.len(), p.to_string()));
        c.first().map(|p| p.to_string())
    }
    /// a Markdown link target (already percent-decoded): "/x" is vault-absolute, else from the note's folder,
    /// else the vault path, else as a wikilink path
    fn resolve_md(&self, lp: &str, dir: &str) -> Option<String> {
        if let Some(a) = lp.strip_prefix('/') {
            return self.get(a).map(str::to_string);
        }
        if let Some(p) = join(dir, lp).and_then(|j| self.get(&j).map(str::to_string)) {
            return Some(p);
        }
        self.resolve(lp, dir)
    }
    /// the link text for vault path `t` from a note in `dir`, in newLinkFormat `fmt`
    fn link_to(&self, t: &str, dir: &str, fmt: &str) -> String {
        match fmt {
            "absolute" => t.to_string(),
            "relative" => relpath(dir, t),
            _ if self.by_name.get(&leaf(t).to_lowercase()).map_or(0, Vec::len) == 1 => leaf(t).to_string(),
            _ => t.to_string(),
        }
    }
}

/// what a rewrite needs: the moved file (old/new vault path), the vault before and after the move, the format
pub(crate) struct Move<'a> {
    pub old: &'a str,
    pub new: &'a str,
    pub before: &'a Files,
    pub after: &'a Files,
    pub fmt: &'a str,
}

/// note text with every link to `mv.old` written again for `mv.new`; None if nothing changed
pub(crate) fn rewrite(text: &str, dir: &str, mv: &Move) -> Option<String> {
    let mut out = String::with_capacity(text.len() + 16);
    let mut fence: Option<&'static str> = None;
    let mut changed = false;
    for line in text.split_inclusive('\n') {
        let t = line.trim_start();
        if let Some(f) = fence {
            if t.starts_with(f) {
                fence = None;
            }
            out.push_str(line);
            continue;
        }
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = Some(if t.starts_with("```") { "```" } else { "~~~" });
            out.push_str(line);
            continue;
        }
        changed |= rewrite_line(line, dir, mv, &mut out);
    }
    changed.then_some(out)
}

fn rewrite_line(l: &str, dir: &str, mv: &Move, out: &mut String) -> bool {
    let b = l.as_bytes();
    let (mut i, mut from, mut changed) = (0usize, 0usize, false);
    while i < b.len() {
        match b[i] {
            b'`' => {
                // inline code: a run of n backticks up to the next run of n (copied as is)
                let n = b[i..].iter().take_while(|&&c| c == b'`').count();
                let tick = &l[i..i + n];
                let st = i + n;
                i = l[st..].find(tick).map(|k| st + k + n).unwrap_or(st);
            }
            b'[' if b.get(i + 1) == Some(&b'[') => {
                let Some(k) = l[i + 2..].find("]]") else { i += 2; continue };
                let (s, e) = (i + 2, i + 2 + k);
                let inner = &l[s..e];
                let pe = inner.find(|c: char| c == '|' || c == '#').unwrap_or(inner.len());
                let lp = &inner[..pe];
                if mv.before.resolve(lp, dir).as_deref() == Some(mv.old) {
                    let nl = mv.after.link_to(mv.new, dir, mv.fmt);
                    if nl != lp {
                        out.push_str(&l[from..s]);
                        out.push_str(&nl);
                        from = s + pe;
                        changed = true;
                    }
                }
                i = e + 2;
            }
            b'[' => {
                // [text](target ...): the matching ']' (nesting counted), then '(' right after it
                let mut d = 0usize;
                let mut j = i;
                let close = loop {
                    if j >= b.len() {
                        break None;
                    }
                    match b[j] {
                        b'[' => d += 1,
                        b']' => {
                            d -= 1;
                            if d == 0 {
                                break Some(j);
                            }
                        }
                        _ => {}
                    }
                    j += 1;
                };
                let Some(c) = close.filter(|&c| b.get(c + 1) == Some(&b'(')) else { i += 1; continue };
                let s = c + 2;
                let (ps, pe, angle) = if b.get(s) == Some(&b'<') {
                    match l[s + 1..].find('>') {
                        Some(k) => (s + 1, s + 1 + k, true),
                        None => { i = s; continue; }
                    }
                } else {
                    let mut k = s;
                    let mut depth = 0usize;
                    while k < b.len() && !b[k].is_ascii_whitespace() {
                        if b[k] == b'(' { depth += 1; }
                        if b[k] == b')' { if depth == 0 { break; } depth -= 1; }
                        k += 1;
                    }
                    (s, k, false)
                };
                let raw = &l[ps..pe];
                let he = raw.find('#').unwrap_or(raw.len());
                let path = &raw[..he];
                let ext = path.contains("://") || path.starts_with("mailto:") || path.is_empty();
                if !ext {
                    let dec = if angle { path.to_string() } else { pct_decode(path) };
                    if mv.before.resolve_md(&dec, dir).as_deref() == Some(mv.old) {
                        let nl = mv.after.link_to(mv.new, dir, mv.fmt);
                        let nl = if angle { nl } else { encode_uri(&nl) };
                        if nl != path {
                            out.push_str(&l[from..ps]);
                            out.push_str(&nl);
                            from = ps + he;
                            changed = true;
                        }
                    }
                }
                i = pe.max(i + 1);
            }
            _ => i += 1,
        }
    }
    out.push_str(&l[from..]);
    changed
}

/// "newLinkFormat" of the vault's .obsidian/app.json; stock's default is "shortest"
pub(crate) fn link_format_in(root: &Path) -> String {
    crate::vcfg_read(root, ".obsidian/app.json")
        .and_then(|c| serde_json::from_str::<serde_json::Value>(&c).ok())
        .and_then(|v| v.get("newLinkFormat").and_then(|s| s.as_str()).map(str::to_string))
        .unwrap_or_else(|| "shortest".into())
}

/// the move. Ok(notes rewritten). `update` = alwaysUpdateLinks.
pub(crate) fn move_file_in(root: &Path, ix: &mut Index, old: &str, new: &str, update: bool, fmt: &str) -> Result<usize, String> {
    if old.contains('\0') || new.contains('\0') {
        return Err("invalid name".into());
    }
    let orel = crate::safe_rel(old).ok_or("invalid name")?;
    let nrel = crate::safe_rel(new).ok_or("invalid name")?;
    let (okey, nkey) = (vaultfs::rel_slash(&orel), vaultfs::rel_slash(&nrel));
    if is_md(&okey) || is_md(&nkey) {
        return Err("a note moves through move_note".into());
    }
    if okey == nkey {
        return Ok(0);
    }
    let files = vault_files(root);
    if !files.contains(&okey) {
        return Err("no such file".into());
    }
    if files.contains(&nkey) {
        return Err("There's already a file with the same name".into());
    }
    let before = Files::new(files.iter());
    let after = Files::new(files.iter().filter(|f| **f != okey).chain(std::iter::once(&nkey)));
    // every rewrite is computed BEFORE anything moves
    let mut plan: Vec<(String, String, String)> = Vec::new();
    if update {
        *ix = Index::build(root);
        let mv = Move { old: &okey, new: &nkey, before: &before, after: &after, fmt };
        for (n, c, _) in ix.docs() {
            if let Some(nc) = rewrite(c, parent(n), &mv) {
                plan.push((n.to_string(), c.to_string(), nc));
            }
        }
    }
    let vfs = vaultfs::Vault::open(root).map_err(|e| e.to_string())?;
    vfs.move_file(&orel, &nrel).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists { "There's already a file with the same name".to_string() } else { e.to_string() }
    })?;
    crate::rename_bookmark_path_in(root, &okey, &nkey);
    let mut done: Vec<usize> = Vec::new();
    for (k, (n, _, nc)) in plan.iter().enumerate() {
        let ok = crate::note_rel(n).filter(|r| vfs.is_file(r)).map(|r| {
            crate::FILEHIST.pre_write(root, &crate::hist_locate, &r);
            let ok = vfs.write_atomic(&r, nc.as_bytes(), false).is_ok();
            if ok {
                crate::FILEHIST.own_save(root, &crate::hist_locate, &r);
            }
            ok
        });
        if ok != Some(true) {
            // undo: the notes already written get their bytes back, the file goes back where it was
            for &d in &done {
                if let Some(r) = crate::note_rel(&plan[d].0) {
                    let _ = vfs.write_atomic(&r, plan[d].1.as_bytes(), false);
                }
            }
            let _ = vfs.move_file(&nrel, &orel);
            crate::rename_bookmark_path_in(root, &nkey, &okey);
            return Err(format!("Could not update the links in {n}.md — the file was not moved"));
        }
        done.push(k);
    }
    for (n, _, nc) in &plan {
        ix.upsert(n, nc);
    }
    // #497: the explorer lists image/PDF rows from ix.images() (list_images) right after this
    // returns — the moved file must already be under its new path, not one move behind
    ix.move_image(&okey, &nkey);
    Ok(plan.len())
}

/// #628: the plain file types the explorer lists with an EMPTY app.json, as stock 1.15.0 does (black box, harness
/// recon/explorer-sort dumps r4: notes.txt, draw.excalidraw). The third one, .base, comes from bases_list while the
/// Bases core plugin is on (its default); notes, canvases, images, PDFs, audio and video have their own lists.
const LISTED_EXTS: [&str; 2] = ["txt", "excalidraw"];
fn listed_by_default(p: &str) -> bool {
    leaf(p).rsplit_once('.').is_some_and(|(stem, ext)| !stem.is_empty() && LISTED_EXTS.iter().any(|x| ext.eq_ignore_ascii_case(x)))
}

/// the explorer's extra rows: .txt and .excalidraw always (#628); with "Detect all file extensions"
/// (showUnsupportedFiles) on every file that is neither a note nor a canvas — stock then lists .json/.csv/unknown
/// files too
pub(crate) fn extra_files_in(root: &Path) -> Vec<String> {
    let all = crate::app_bool_in(root, "showUnsupportedFiles");
    vault_files(root)
        .into_iter()
        .filter(|p| !is_md(p) && !p.to_ascii_lowercase().ends_with(".canvas") && (all || listed_by_default(p)))
        .collect()
}

/// #611 "Make a copy" for every file type (stock 1.13.7 shows it on every file row): the copy's name is
/// stock's "<name> <n>.<ext>" next to the original (the last extension is kept: "a.excalidraw.md" ->
/// "a.excalidraw 1.md", "clip.webm" -> "clip 1.webm", "Makefile" -> "Makefile 1")
pub(crate) fn copy_name(key: &str, n: u32) -> String {
    let (dir, lf) = match key.rfind('/') { Some(i) => (&key[..=i], &key[i + 1..]), None => ("", key) };
    match lf.rfind('.') {
        Some(d) if d > 0 => format!("{dir}{} {n}{}", &lf[..d], &lf[d..]),
        _ => format!("{dir}{lf} {n}"),
    }
}

/// #611: copy ONE vault file byte for byte (binary-safe: images, audio, video, PDF, notes, canvases) to the
/// first free copy_name. Data-loss rules: the source is opened through the vault fd walk (no symlink, regular
/// file only — vaultfs open_read), the target is claimed O_EXCL|O_NOFOLLOW (create_new: an existing name is
/// skipped, never overwritten), the bytes stream (no size cap, no whole-file buffer) and are fsynced; a failed
/// copy removes its partial target. Ok(the new vault path). The index learns the copy (a note is parsed, an
/// image/PDF joins the embed list) so the explorer lists it right away.
pub(crate) fn copy_file_in(root: &Path, ix: &mut Index, path: &str) -> Result<String, String> {
    if path.contains('\0') {
        return Err("invalid name".into());
    }
    let rel = crate::safe_rel(path).ok_or("invalid name")?;
    let key = vaultfs::rel_slash(&rel);
    if key.split('/').any(|c| c.starts_with('.')) {
        return Err("invalid name".into());
    }
    let vfs = vaultfs::Vault::open(root).map_err(|e| e.to_string())?;
    let mut src = vfs.open_read(&rel).map_err(|e| e.to_string())?;
    for n in 1..100 {
        let nk = copy_name(&key, n);
        let nrel = crate::safe_rel(&nk).ok_or("invalid name")?;
        let mut dst = match vfs.create_new(&nrel, false) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        };
        if let Err(e) = std::io::copy(&mut src, &mut dst).and_then(|_| dst.sync_all()) {
            drop(dst);
            let _ = vfs.unlink(&nrel);
            return Err(format!("Could not copy {key}: {e}"));
        }
        if let Some(name) = nk.strip_suffix(".md") {
            if let Some(text) = crate::note_rel(name).and_then(|r| crate::read_capped_in(root, &r)) {
                ix.upsert(name, &text);
            }
        } else {
            ix.move_image("", &nk); // joins only when a rebuild would list it (image/PDF, no dot component)
        }
        return Ok(nk);
    }
    Err("Could not find a free name for the copy".into())
}

/// #726 Delete for every file type the explorer lists (image, PDF, audio, video, drawing, .base, .txt, any other
/// file): ONE file moves to the vault's .trash, the destination a note's and a canvas's Delete use. Same rules as
/// delete_note_in: one rename inside the vault through the vault fd walk (a symlink, a folder or a hidden path is
/// refused), onto a name claimed O_EXCL ("pic.png", "pic.1.png", ...), so no earlier trashed file is overwritten
/// and the bytes are never copied or unlinked. A note is refused here: delete_note also keeps its history and
/// index. Ok(the path in the trash).
pub(crate) fn trash_file_in(root: &Path, ix: &mut Index, path: &str) -> Result<String, String> {
    if path.contains('\0') {
        return Err("invalid name".into());
    }
    let rel = crate::safe_rel(path).ok_or("invalid name")?;
    let key = vaultfs::rel_slash(&rel);
    if key.split('/').any(|c| c.is_empty() || c.starts_with('.')) {
        return Err("invalid name".into());
    }
    if is_md(&key) {
        return Err("a note is deleted through delete_note".into());
    }
    let lf = leaf(&key);
    let (stem, ext) = match lf.rfind('.') {
        Some(d) if d > 0 && d + 1 < lf.len() => (&lf[..d], &lf[d + 1..]),
        _ => (lf, ""),
    };
    let dest = vaultfs::Vault::open(root)
        .and_then(|vfs| vfs.trash(&rel, Path::new(crate::TRASH_DIR), stem, ext))
        .map_err(|e| format!("cannot move the file to the vault trash: {e}"))?;
    ix.move_image(&key, ""); // an image / PDF leaves the list list_images hands the explorer; "" never joins it
    Ok(vaultfs::rel_slash(&dest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mv_text(text: &str, dir: &str, files: &[&str], old: &str, new: &str, fmt: &str) -> String {
        let f: Vec<String> = files.iter().map(|s| s.to_string()).collect();
        let nk = new.to_string();
        let before = Files::new(f.iter());
        let after = Files::new(f.iter().filter(|x| x.as_str() != old).chain(std::iter::once(&nk)));
        let mv = Move { old, new, before: &before, after: &after, fmt };
        rewrite(text, dir, &mv).unwrap_or_else(|| text.to_string())
    }
    const V: &[&str] = &["att/img.png", "sub/img space.png", "dupA/same.png", "dupB/same.png", "att/doc.pdf", "Refs.md", "other/Deep.md"];

    #[test]
    fn filemove_shortest_regenerates_every_form() {
        let t = "---\ncover: \"[[img.png]]\"\n---\nE01 ![[img.png]]\nE02 ![[att/img.png]]\nE05 ![[img.png|300]]\nE06 ![](att/img.png)\nE08 ![](/att/img.png)\nx [[att/doc.pdf#page=2]]\n";
        let w = "---\ncover: \"[[img.png]]\"\n---\nE01 ![[img.png]]\nE02 ![[img.png]]\nE05 ![[img.png|300]]\nE06 ![](img.png)\nE08 ![](img.png)\nx [[att/doc.pdf#page=2]]\n";
        assert_eq!(mv_text(t, "", V, "att/img.png", "dest/img.png", "shortest"), w);
        assert_eq!(mv_text("D02 ![](../att/img.png)\n", "other", V, "att/img.png", "dest/img.png", "shortest"), "D02 ![](img.png)\n");
    }
    #[test]
    fn filemove_absolute_and_same_name_and_space() {
        assert_eq!(mv_text("![[img.png|300]] [a](att/img.png)", "", V, "att/img.png", "dest/img.png", "absolute"), "![[dest/img.png|300]] [a](dest/img.png)");
        assert_eq!(mv_text("![[dupA/same.png]] ![[dupB/same.png]]", "", V, "dupA/same.png", "dest/same.png", "shortest"), "![[dest/same.png]] ![[dupB/same.png]]");
        assert_eq!(
            mv_text("![](sub/img%20space.png) ![[sub/img space.png]]", "", V, "sub/img space.png", "dest/img space.png", "shortest"),
            "![](img%20space.png) ![[img space.png]]"
        );
        assert_eq!(mv_text("[[doc.pdf#page=2]] [p](att/doc.pdf)", "", V, "att/doc.pdf", "att/new.pdf", "shortest"), "[[new.pdf#page=2]] [p](new.pdf)");
        assert_eq!(mv_text("[[img.png]]", "other", V, "att/img.png", "att/x.png", "relative"), "[[../att/x.png]]");
    }
    #[test]
    fn filemove_leaves_code_other_files_and_urls_alone() {
        let t = "`![[att/img.png]]`\n```\n![[att/img.png]]\n```\n[[att/doc.pdf]] [w](https://x/att/img.png)\n";
        assert_eq!(mv_text(t, "", V, "att/img.png", "dest/img.png", "shortest"), t);
    }

    /// #497: after move_file_in the image/PDF list the explorer reads (list_images ->
    /// Index::images) is the post-move list — equal to a fresh Index::build — with
    /// alwaysUpdateLinks on AND off, for a move into a subfolder and a rename
    #[test]
    fn filemove_images_follow_the_move_not_one_behind() {
        for update in [true, false] {
            let root = std::env::temp_dir().join(format!("opensidian-filemove497-{update}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("sub")).unwrap();
            std::fs::write(root.join("pic.png"), b"\x89PNG").unwrap();
            std::fs::write(root.join("report.pdf"), b"%PDF-1.4").unwrap();
            std::fs::write(root.join("a.md"), "![[pic.png]] [[report.pdf]]\n").unwrap();
            let mut ix = Index::build(&root);
            move_file_in(&root, &mut ix, "pic.png", "sub/pic.png", update, "shortest").unwrap();
            assert_eq!(ix.images(), ["report.pdf", "sub/pic.png"], "move into a subfolder (update={update})");
            assert_eq!(ix.images(), Index::build(&root).images());
            move_file_in(&root, &mut ix, "report.pdf", "report2.pdf", update, "shortest").unwrap();
            assert_eq!(ix.images(), ["report2.pdf", "sub/pic.png"], "rename (update={update})");
            assert_eq!(ix.images(), Index::build(&root).images());
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn index_move_image_matches_a_rebuild_policy() {
        let mut ix = Index::default();
        ix.add_image("a.png");
        ix.move_image("a.png", ".hidden/a.png");   // a dot component is no member (walk skips it)
        assert!(ix.images().is_empty());
        ix.move_image("x.txt", "b.png");            // renamed to an image extension: a member now
        assert_eq!(ix.images(), ["b.png"]);
        ix.move_image("b.png", "b.txt");            // renamed away from one: gone
        assert!(ix.images().is_empty());
    }

    /// #628: an empty (or missing) app.json lists .txt and .excalidraw; every other type still needs
    /// showUnsupportedFiles, and hidden files are never listed
    #[test]
    fn i628_txt_and_excalidraw_are_listed_by_default() {
        let root = std::env::temp_dir().join(format!("opensidian-list628-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("ties")).unwrap();
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();
        for f in ["Note.md", "sketch.excalidraw.md", "board.canvas", "notes.txt", "ties/UP.TXT", "draw.excalidraw", "data.json",
                  "table.csv", "Makefile", "txt", "a.txt.bak", ".txt", ".hidden.txt", ".obsidian/x.txt"] {
            std::fs::write(root.join(f), "x").unwrap();
        }
        let want = ["draw.excalidraw", "notes.txt", "ties/UP.TXT"];
        assert_eq!(extra_files_in(&root), want, "no app.json");
        for cfg in ["{}", "{\"showUnsupportedFiles\":false}", "not json"] {
            std::fs::write(root.join(".obsidian/app.json"), cfg).unwrap();
            assert_eq!(extra_files_in(&root), want, "{cfg}");
        }
        std::fs::write(root.join(".obsidian/app.json"), "{\"showUnsupportedFiles\":true}").unwrap();
        assert_eq!(
            extra_files_in(&root),
            ["Makefile", "a.txt.bak", "data.json", "draw.excalidraw", "notes.txt", "table.csv", "ties/UP.TXT", "txt"]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn i611_copy_name_keeps_the_last_extension() {
        assert_eq!(copy_name("clip.webm", 1), "clip 1.webm");
        assert_eq!(copy_name("att/pic.png", 2), "att/pic 2.png");
        assert_eq!(copy_name("d/Draw.excalidraw.md", 1), "d/Draw.excalidraw 1.md");
        assert_eq!(copy_name("Makefile", 1), "Makefile 1");
        assert_eq!(copy_name("d.x/.rc", 1), "d.x/.rc 1");
    }

    #[test]
    fn i611_make_a_copy_is_binary_safe_and_never_overwrites() {
        let root = std::env::temp_dir().join(format!("opensidian-copy611-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("att")).unwrap();
        let bin: Vec<u8> = (0..=255u8).cycle().take(70_000).collect(); // NUL, 0xFF, invalid UTF-8, > one buffer
        std::fs::write(root.join("att/pic.png"), &bin).unwrap();
        std::fs::write(root.join("att/pic 1.png"), b"keep me").unwrap(); // the first name is taken: skipped, not replaced
        std::fs::write(root.join("Note.md"), "[[Other]] body\n").unwrap();
        let mut ix = Index::build(&root);
        assert_eq!(copy_file_in(&root, &mut ix, "att/pic.png").unwrap(), "att/pic 2.png");
        assert_eq!(std::fs::read(root.join("att/pic 2.png")).unwrap(), bin);
        assert_eq!(std::fs::read(root.join("att/pic 1.png")).unwrap(), b"keep me");
        assert!(ix.images().contains(&"att/pic 2.png".to_string()));
        assert_eq!(ix.images(), Index::build(&root).images());
        assert_eq!(copy_file_in(&root, &mut ix, "Note.md").unwrap(), "Note 1.md");
        assert_eq!(std::fs::read_to_string(root.join("Note 1.md")).unwrap(), "[[Other]] body\n");
        assert_eq!(ix.content("Note 1"), Some("[[Other]] body\n"));
        // refused: escapes, hidden paths, missing files, a symlink (never followed out of the vault)
        for bad in ["../x.png", ".obsidian/app.json", "nope.png", "", "a\0b.png"] {
            assert!(copy_file_in(&root, &mut ix, bad).is_err(), "copied {bad:?}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/hostname", root.join("ln.txt")).unwrap();
            assert!(copy_file_in(&root, &mut ix, "ln.txt").is_err(), "followed a symlink");
            assert!(!root.join("ln 1.txt").exists());
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// #726: every non-note type goes to .trash byte for byte, a second delete never overwrites the first, and
    /// the image list matches a rebuild
    #[test]
    fn i726_trash_file_takes_every_type_and_never_overwrites() {
        let root = std::env::temp_dir().join(format!("opensidian-trash726-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("att")).unwrap();
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();
        std::fs::write(root.join(".obsidian/app.json"), "{}").unwrap();
        std::fs::write(root.join("Note.md"), "![[pic.png]]\n").unwrap();
        let bin: Vec<u8> = (0..=255u8).cycle().take(9_000).collect();
        let all = ["pic.png", "doc.pdf", "clip.mp3", "movie.mp4", "draw.excalidraw", "data.base", "notes.txt",
                   "data.json", "a.tar.gz", "Makefile"];
        for f in all {
            std::fs::write(root.join("att").join(f), &bin).unwrap();
        }
        let mut ix = Index::build(&root);
        for f in all {
            assert_eq!(trash_file_in(&root, &mut ix, &format!("att/{f}")).unwrap(), format!(".trash/{f}"));
            assert!(!root.join("att").join(f).exists(), "{f} is still there");
            assert_eq!(std::fs::read(root.join(".trash").join(f)).unwrap(), bin, "{f}");
        }
        assert_eq!(ix.images(), Index::build(&root).images());
        for (f, second) in [("pic.png", "pic.1.png"), ("Makefile", "Makefile.1")] {
            std::fs::write(root.join("att").join(f), b"second").unwrap();
            assert_eq!(trash_file_in(&root, &mut ix, &format!("att/{f}")).unwrap(), format!(".trash/{second}"));
            assert_eq!(std::fs::read(root.join(".trash").join(f)).unwrap(), bin, "{f} was overwritten");
        }
        assert_eq!(std::fs::read_to_string(root.join("Note.md")).unwrap(), "![[pic.png]]\n", "a linking note was edited");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn i726_trash_file_refuses_notes_folders_links_and_paths_outside() {
        let base = std::env::temp_dir().join(format!("opensidian-trash726r-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("vault");
        std::fs::create_dir_all(root.join("dir.png")).unwrap();
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();
        std::fs::write(root.join(".obsidian/app.json"), "{}").unwrap();
        std::fs::write(root.join("Note.md"), "keep\n").unwrap();
        std::fs::write(base.join("out.png"), "outside").unwrap();
        let mut ix = Index::build(&root);
        let abs = base.join("out.png").to_string_lossy().into_owned();
        for bad in ["Note.md", "dir.png", ".obsidian/app.json", "../out.png", abs.as_str(), "nope.png", "", "a\0b.png"] {
            assert!(trash_file_in(&root, &mut ix, bad).is_err(), "trashed {bad:?}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(base.join("out.png"), root.join("ln.png")).unwrap();
            assert!(trash_file_in(&root, &mut ix, "ln.png").is_err(), "took a symlink");
            assert!(root.join("ln.png").symlink_metadata().is_ok());
        }
        assert_eq!(std::fs::read_to_string(base.join("out.png")).unwrap(), "outside");
        assert!(root.join("Note.md").is_file() && root.join("dir.png").is_dir() && root.join(".obsidian/app.json").is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// #626: every listed file with its modified and created time; hidden entries and links are not listed
    #[test]
    fn file_times_lists_files_with_times() {
        let root = std::env::temp_dir().join(format!("opensidian-times626-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub/deep")).unwrap();
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();
        for p in ["a.md", "sub/b.png", "sub/deep/c.canvas", ".hidden.md", ".obsidian/app.json"] {
            std::fs::write(root.join(p), "x").unwrap();
        }
        let t = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_780_000_000);
        std::fs::File::options().write(true).open(root.join("a.md")).unwrap().set_modified(t).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("a.md"), root.join("ln.md")).unwrap();
        let got = file_times_in(&root);
        let names: Vec<&str> = got.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(names, ["a.md", "sub/b.png", "sub/deep/c.canvas"]);
        assert_eq!(got[0].1, 1_780_000_000_000.0, "modified ms");
        assert!(got.iter().all(|x| x.2 > 0.0), "a created time for every file");
        let _ = std::fs::remove_dir_all(&root);
    }
}
