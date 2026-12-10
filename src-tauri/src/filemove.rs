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

fn is_md(p: &str) -> bool {
    p.ends_with(".md") // a note is exactly "x.md" (qs_files lists "Up.MD" as a file)
}
pub(crate) fn leaf(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}
fn parent(p: &str) -> &str {
    p.rfind('/').map(|i| &p[..i]).unwrap_or("")
}

/// rename-ix (#489) C9: a context-free case fold (per char, final sigma = sigma), so `fold(a + b) == fold(a) +
/// fold(b)` and two strings Files compares equal after to_lowercase fold equal too
pub(crate) fn fold(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).map(|c| if c == 'ς' { 'σ' } else { c }).collect()
}

/// rename-ix (#489) C9 prefilter: can a note in folder `dir` with text `text` hold a link that resolves to a file
/// whose name folds to `fl`? Every such link's target path ends with that name (case-insensitively, see resolve /
/// resolve_md): written verbatim in the text, or percent-encoded (then the text has a '%'), or taken from the
/// note's own folder by "."/".." (then `dir` holds the name). A note that fails all three cannot be rewritten,
/// so it is skipped without parsing. Sound, not exact: `scanned` counts what passes.
pub(crate) fn may_link(text: &str, dir: &str, fl: &str) -> bool {
    if text.contains('%') {
        return true;
    }
    let has = |s: &str| {
        if s.is_ascii() {
            fl.is_ascii() && ascii_ci_has(s, fl)
        } else {
            fold(s).contains(fl)
        }
    };
    has(text) || has(dir)
}

/// rename-ix (#489) C12: does ASCII `s` contain ASCII `fl`, ASCII-case-insensitively? Same answer as comparing
/// every window, but anchored on a byte of `fl` that has no case (".", "-", a digit, ...): str::match_indices
/// finds those with a memchr scan, and only there is the window compared. A name of letters only falls back
/// to the window scan.
fn ascii_ci_has(s: &str, fl: &str) -> bool {
    let (sb, fb) = (s.as_bytes(), fl.as_bytes());
    if fb.is_empty() {
        return true;
    }
    if fb.len() > sb.len() {
        return false;
    }
    let Some(k) = fb.iter().rposition(|b| !b.is_ascii_alphabetic()) else {
        return sb.windows(fb.len()).any(|w| w.eq_ignore_ascii_case(fb));
    };
    s.match_indices(fb[k] as char).any(|(p, _)| p >= k && p - k + fb.len() <= sb.len() && sb[p - k..p - k + fb.len()].eq_ignore_ascii_case(fb))
}

thread_local! {
    /// rename-ix (#489): notes the last move_file_in on this thread ran the link rewriter on
    static SCANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// rename-ix (#489): how many notes the last move_file_in on the calling thread scanned
pub(crate) fn scanned() -> usize {
    SCANNED.with(|s| s.get())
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
    SCANNED.with(|s| s.set(0));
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
        // rename-ix (#489): no Index::build — the caller synced the index with the disk (main.rs sync_index), and
        // only the notes that can name the file (may_link) run the rewriter
        let mv = Move { old: &okey, new: &nkey, before: &before, after: &after, fmt };
        let fl = fold(leaf(&okey));
        let mut scanned = 0;
        for (n, c, _) in ix.docs() {
            if !may_link(c, parent(n), &fl) {
                continue;
            }
            scanned += 1;
            if let Some(nc) = rewrite(c, parent(n), &mv) {
                plan.push((n.to_string(), c.to_string(), nc));
            }
        }
        SCANNED.with(|s| s.set(scanned));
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
    Ok(plan.len())
}

/// the explorer's extra rows: every file that is neither a note nor a canvas while "Detect all file
/// extensions" (showUnsupportedFiles) is on — stock then lists .json/.txt/.csv/unknown files too; else none
pub(crate) fn extra_files_in(root: &Path) -> Vec<String> {
    if !crate::app_bool_in(root, "showUnsupportedFiles") {
        return Vec::new();
    }
    vault_files(root).into_iter().filter(|p| !is_md(p) && !p.to_ascii_lowercase().ends_with(".canvas")).collect()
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
    #[test]
    fn filemove_prefilter_anchor_scan_equals_the_window_scan() {
        // rename-ix (#489) C12: the memchr-anchored ASCII scan answers what comparing every window answers
        let naive = |s: &str, f: &str| s.as_bytes().windows(f.len()).any(|w| w.eq_ignore_ascii_case(f.as_bytes()));
        let hay = ["", "p", "pic.png", "PIC.PNG", "x Pic.Png y", "pic png", "pic.pn", ".png", "a.pic.png.", "pic.pngpic.png", "ic.png", "img-2.PNG", "img-2png", "..", "abc", "ABCD", "zabcz"];
        let needles = ["pic.png", "img-2.png", ".", "abc", "a", "c.p", "png"];
        for s in hay {
            for f in needles {
                assert_eq!(ascii_ci_has(s, f), naive(s, f), "{s:?} contains {f:?}");
            }
        }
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
}
