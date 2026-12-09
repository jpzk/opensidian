// SPDX-License-Identifier: GPL-3.0-or-later
//! perf-index: in-memory vault index. Built ONCE per pick_vault/create_vault/
//! boot (one walk + one read per .md), then kept in lock-step with disk by
//! the only writer — this process (write_note / rename_note). search, graph,
//! backlinks, resolve and render_blocks serve from here: zero disk reads.
//! LATER: file watcher for external edits (docs/perf.md).
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
// pure link/tag/graph logic lives in opensidian-core (shared with the web
// build); re-exported so every crate::index::* path is unchanged
pub use opensidian_core::links::*;

/// S5: notes larger than this are not part of the vault (walk skips them,
/// read_note returns ""); a multi-GB .md in a synced vault must not OOM us
pub const MAX_NOTE_BYTES: u64 = 32 * 1024 * 1024;

/// S5: the watcher re-walks every second — complain once per oversized path
pub fn warn_oversized(p: &Path) {
    static SEEN: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    let mut seen = SEEN.get_or_init(|| Mutex::new(HashSet::new())).lock().unwrap();
    if seen.insert(p.to_path_buf()) {
        eprintln!("opensidian: skipping {} (> {} MiB)", p.display(), MAX_NOTE_BYTES >> 20);
    }
}

#[derive(Debug, Default)]
pub struct Index {
    /// sorted by name — BTreeMap iteration order == the old notes_of() order
    notes: BTreeMap<String, NoteMeta>,
    /// resolved target -> sorted sources (self-links excluded)
    backlinks: HashMap<String, Vec<String>>,
    /// sorted keys, cached: render_md/resolve want a &[String]
    names: Vec<String>,
    /// perfhunt P5: resolve()'s answer for every link a name can answer, kept
    /// with `names` (see `suffix_map`) — add_edge/drop_edge look a link up
    /// here instead of scanning every name per link
    res: HashMap<String, usize>,
    /// CVR-A-088: the vault root `build` walked, so `rename_blast` can count the
    /// canvas file cards that name the renamed note (canvases are not notes and
    /// never enter `notes`; they are read only when a rename is counted)
    root: Option<PathBuf>,
    /// R29.6: sorted vault-relative image paths (with extension). NOT notes —
    /// they never enter `notes`, they only answer "does this embed resolve?"
    /// for BOTH renderers, so the two agree by construction.
    images: Vec<String>,
    /// R19: graph (nodes + edges + adjacency) built lazily from memory and
    /// kept until the edge set changes (link edit, new/removed/renamed note).
    /// graph / graph_local serve from here: no per-call rebuild, no disk.
    pub graph: Option<GraphCache>,
}

fn walk(dir: &Path, base: &Path, out: &mut Vec<String>, imgs: &mut Vec<String>) {
    // iterative (vaultfs::walk_tree), no depth cap as before: the note walk
    // used to recurse once per level, so a deep enough vault aborted the app
    // with a stack overflow; now its stack use is constant
    crate::vaultfs::walk_tree(dir, usize::MAX, |e, _| {
        let name = e.name.to_string_lossy().into_owned();
        if name.starts_with('.') {
            return false;
        }
        let p = &e.path;
        // S2: lstat, never follow — a symlinked dir/file is not part of the
        // vault (it would index and serve whatever it points at). #250: type
        // and size come from fstatat on the directory fd walk_tree holds
        let Some(t) = e.ft else { return false };
        if t.is_symlink() {
            return false;
        }
        if t.is_dir() {
            return true;
        }
        if !t.is_file() {
            return false;
        }
        if let Some(rel) = img_rel(p, base, &name) {
            // R29.6: image files are vault MEMBERS but never notes. They ride
            // the note walk (no second traversal, no second symlink policy) and
            // land in their own list, keyed by vault-relative path WITH the
            // extension — which is what `resolve` matches on for `![[pic.png]]`.
            imgs.push(rel);
        } else if let Some(stem) = name.strip_suffix(".md") {
            if e.len > MAX_NOTE_BYTES {
                warn_oversized(p);
                return false;
            }
            let rel = p
                .parent()
                .and_then(|d| d.strip_prefix(base).ok())
                .unwrap_or(Path::new(""));
            out.push(if rel.as_os_str().is_empty() {
                stem.to_string()
            } else {
                format!("{}/{}", crate::vaultfs::rel_slash(rel), stem)
            });
        }
        false
    })
}

/// R29.8: the extensions v1 treats as vault images — Obsidian's list minus `svg`
/// (scriptable, no sanitizer here), `bmp`, `avif` (scope). main.rs::IMG_TYPES
/// maps the SAME set to Content-Types and a unit test pins the two together:
/// a name the index resolves but the byte server refuses is a broken image.
pub const IMG_EXTS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "svg"];

/// pdfembed: PDFs are embeddable vault members too (`![[f.pdf]]`). They ride
/// the SAME list as images (one walk, one symlink policy, one resolver), and
/// main.rs serves them only rendered (`pdf_path_in`), never as raw bytes.
pub const EMBED_ONLY_EXTS: [&str; 1] = ["pdf"];

/// vault-relative path of `p` when its extension is an R29.8 image or a PDF, else None
fn img_rel(p: &Path, base: &Path, name: &str) -> Option<String> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    if !IMG_EXTS.contains(&ext.as_str()) && !EMBED_ONLY_EXTS.contains(&ext.as_str()) {
        return None;
    }
    let dir = p.parent().and_then(|d| d.strip_prefix(base).ok())?;
    Some(if dir.as_os_str().is_empty() {
        name.to_string()
    } else {
        format!("{}/{name}", crate::vaultfs::rel_slash(dir))
    })
}

/// graphctx: every non-markdown vault file (attachment), vault-relative WITH the
/// extension, sorted — same dotfile + no-symlink policy as `walk`. Only the
/// filtered graph view asks, and only when an attachment can be on screen.
pub fn attachments_of(root: &Path) -> Vec<String> {
    // #250: the fd-based walk (no directory is opened by path)
    let mut out = Vec::new();
    crate::vaultfs::walk_tree(root, usize::MAX, |e, _| {
        let name = e.name.to_string_lossy();
        if name.starts_with('.') {
            return false;
        }
        let Some(t) = e.ft else { return false };
        if t.is_symlink() {
            return false;
        }
        if t.is_dir() {
            return true;
        }
        // #289 review: a regular file only — a FIFO, socket or device is no attachment node
        if t.is_file() && !name.ends_with(".md") {
            out.push(crate::vaultfs::rel_slash(&e.rel)); // '/'-separated on Windows too
        }
        false
    });
    out.sort();
    out
}

/// perfhunt P7: read + parse every note on all cores. Index::build used to
/// read and parse 50k notes one after another on one thread (boot and vault
/// switch wait for it). Same bytes per note (read_to_string, unreadable ->
/// ""), same parse; contiguous chunks keep the input order, and the caller
/// collects into the BTreeMap anyway. std::thread::scope only, no new crate.
fn read_parse_all(root: &Path, notes: Vec<String>) -> Vec<(String, NoteMeta)> {
    // #250: one vault fd for the whole build; each note is read through the
    // no-follow fd walk with the note cap on the opened fd, so a note (or a
    // parent folder) swapped for a symlink after the walk reads as ""
    let vfs = crate::vaultfs::Vault::open(root).ok();
    let vfs = &vfs;
    let one = |n: String| {
        let c = read_note_fd(vfs.as_ref(), &n);
        let m = parse(c);
        (n, m)
    };
    let k = std::thread::available_parallelism().map(|x| x.get()).unwrap_or(1).min(8);
    if k < 2 || notes.len() < 256 {
        return notes.into_iter().map(one).collect();
    }
    let per = notes.len().div_ceil(k);
    let mut chunks: Vec<Vec<String>> = Vec::with_capacity(k);
    let mut it = notes.into_iter().peekable();
    while it.peek().is_some() {
        chunks.push(it.by_ref().take(per).collect());
    }
    std::thread::scope(|s| {
        let hs: Vec<_> = chunks
            .into_iter()
            .map(|c| s.spawn(move || c.into_iter().map(one).collect::<Vec<_>>()))
            .collect();
        hs.into_iter().flat_map(|h| h.join().expect("index read worker")).collect()
    })
}

/// #250: the text of note `n` (vault-relative name without `.md`) through
/// `Vault::read_string` with MAX_NOTE_BYTES on the fd; unreadable, refused
/// (symlink / non-regular / over the cap) or not UTF-8 -> "", as before
pub fn read_note_fd(vfs: Option<&crate::vaultfs::Vault>, n: &str) -> String {
    vfs.and_then(|v| v.read_string(Path::new(&format!("{n}.md")), MAX_NOTE_BYTES).ok()).unwrap_or_default()
}

/// sorted note names under root (the one and only vault walk)
pub fn notes_of(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    walk(root, root, &mut out, &mut Vec::new());
    out.sort();
    out
}

impl Index {
    /// one walk + one read per note; links parsed once. The SAME walk yields
    /// the R29.6 image members — no second traversal, no second symlink policy.
    pub fn build(root: &Path) -> Index {
        let mut ix = Index::default();
        let (mut notes, mut imgs) = (Vec::new(), Vec::new());
        walk(root, root, &mut notes, &mut imgs);
        notes.sort();
        imgs.sort();
        ix.images = imgs;
        ix.notes = read_parse_all(root, notes).into_iter().collect();
        ix.root = Some(root.to_path_buf());
        ix.refresh_names();
        ix.rebuild_backlinks();
        ix
    }

    pub fn len(&self) -> usize {
        self.notes.len()
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// R31.11: an image that JUST landed in the vault becomes a member without a
    /// re-walk. Both renderers resolve `![[x.png]]` against this list
    /// (`list_images` hands it out verbatim), so a dropped file that is not in
    /// here is copied but invisible — the R29.11 gap, which a DROP must not
    /// have: the link is inserted in the same gesture. Sorted + deduped, so the
    /// list stays byte-identical to what a fresh `Index::build` would produce.
    pub fn add_image(&mut self, rel: &str) {
        if let Err(i) = self.images.binary_search(&rel.to_string()) {
            self.images.insert(i, rel.to_string());
        }
    }

    /// R29.6: sorted vault-relative image paths (with extension)
    pub fn images(&self) -> &[String] {
        &self.images
    }

    pub fn content(&self, name: &str) -> Option<&str> {
        self.notes.get(name).map(|m| m.content.as_str())
    }

    pub fn links(&self, name: &str) -> &[String] {
        self.notes.get(name).map(|m| m.links.as_slice()).unwrap_or(&[])
    }

    /// tags of one note, sorted + unique (no leading '#')
    pub fn tags(&self, name: &str) -> &[String] {
        self.notes.get(name).map(|m| m.tags.as_slice()).unwrap_or(&[])
    }

    /// tag -> number of notes carrying it (exact tag; nested tags count on
    /// their own key, so a/b does not bump a). O(notes) from memory.
    pub fn tag_counts(&self) -> BTreeMap<String, usize> {
        let mut out = BTreeMap::new();
        for m in self.notes.values() {
            for t in &m.tags {
                *out.entry(t.clone()).or_insert(0) += 1;
            }
        }
        out
    }

    /// (name, content, tags) in sorted order — search's document stream
    pub fn docs(&self) -> impl Iterator<Item = (&str, &str, &[String])> {
        self.notes.iter().map(|(n, m)| (n.as_str(), m.content.as_str(), m.tags.as_slice()))
    }

    /// (name, links) in sorted order — graph's edge stream
    pub fn link_lists(&self) -> Vec<&[String]> {
        self.notes.values().map(|m| m.links.as_slice()).collect()
    }

    /// notes linking to `name`, sorted (self excluded)
    pub fn backlinks(&self, name: &str) -> Vec<String> {
        self.backlinks.get(name).cloned().unwrap_or_default()
    }

    fn refresh_names(&mut self) {
        self.names = self.notes.keys().cloned().collect();
        self.res = suffix_map(&self.names);
    }

    /// resolve(&self.names, l) from the cached map (same answer, O(1))
    fn resolve_ix(&self, l: &str) -> Option<usize> {
        let l = link_parts(l).0;
        if l.is_empty() {
            return None;
        }
        self.res.get(l).copied().or_else(|| md_stem(l).and_then(|s| self.res.get(s).copied()))
    }

    /// R19: cached graph (built on first use after any edge change)
    pub fn graph(&mut self) -> &GraphCache {
        if self.graph.is_none() {
            let g = build_graph(&self.names, &self.link_lists());
            self.graph = Some(GraphCache::new(g));
        }
        self.graph.as_ref().unwrap()
    }

    /// full edge recompute from memory: O(total links x notes), no disk
    fn rebuild_backlinks(&mut self) {
        self.backlinks.clear();
        self.graph = None;
        let pairs: Vec<(String, Vec<String>)> = self
            .notes
            .iter()
            .map(|(n, m)| (n.clone(), m.links.clone()))
            .collect();
        for (src, links) in pairs {
            for l in &links {
                self.add_edge(&src, l);
            }
        }
    }

    fn add_edge(&mut self, src: &str, link: &str) {
        let Some(j) = self.resolve_ix(link) else { return };
        let tgt = self.names[j].clone();
        if tgt == src {
            return;
        }
        let v = self.backlinks.entry(tgt).or_default();
        if let Err(pos) = v.binary_search_by(|x| x.as_str().cmp(src)) {
            v.insert(pos, src.to_string());
        }
    }

    fn drop_edge(&mut self, src: &str, link: &str) {
        let Some(j) = self.resolve_ix(link) else { return };
        let tgt = &self.names[j];
        if let Some(v) = self.backlinks.get_mut(tgt) {
            v.retain(|x| x != src);
            if v.is_empty() {
                let t = tgt.clone();
                self.backlinks.remove(&t);
            }
        }
    }

    /// write_note: reparse that note; existing key -> drop its old outgoing
    /// edges, add the new ones. New key -> the name set changed, so previously
    /// unresolved (or basename-ambiguous) links anywhere may now resolve here:
    /// full edge rebuild from memory (rare path, no disk).
    pub fn upsert(&mut self, name: &str, content: &str) {
        let links = links_in(content);
        match self.notes.get_mut(name) {
            Some(m) => {
                m.content = content.to_string();
                m.tags = tags_in(content);
                if m.links == links {
                    // plain save, link set unchanged (the common case): no
                    // edge work at all
                    return;
                }
                self.graph = None;
                let old = std::mem::replace(&mut m.links, links.clone());
                for l in &old {
                    self.drop_edge(name, l);
                }
                for l in &links {
                    self.add_edge(name, l);
                }
            }
            None => {
                self.notes.insert(name.to_string(), parse(content.to_string()));
                self.refresh_names();
                self.rebuild_backlinks();
            }
        }
    }

    /// watcher: an external delete dropped this note — key + its edges go
    pub fn remove(&mut self, name: &str) {
        if self.notes.remove(name).is_some() {
            self.refresh_names();
            self.rebuild_backlinks();
        }
    }

    /// rename_note (after the fs move): move the key, rewrite [[old]] targets
    /// in every note (same ambiguity rule as before: basename links only when
    /// no other note carries old's basename and none but the renamed note
    /// carries new's), rebuild edges. Returns (name, new content) for every
    /// note whose text changed — the caller writes those to disk.
    pub fn rename(&mut self, old: &str, new: &str, fallback: Option<String>) -> Vec<(String, String)> {
        self.move_key(old, new, fallback);
        self.rewrite_to(old, new)
    }

    /* R34.2: the two halves of `rename`, separately callable — because Obsidian
       renames the FILE on Enter and only then ASKS about the links. Between
       move_key and rewrite_to the vault is in the state Obsidian leaves it in
       when you answer "no": the note has its new name and every inbound
       [[old]] still says old. That state is legal, so it gets its own API
       instead of being a half-finished rename. */

    /// move the key (and its metadata) to `new`, touching NO other note's
    /// text. `fallback` seeds the metadata when the key is missing.
    pub fn move_key(&mut self, old: &str, new: &str, fallback: Option<String>) {
        let meta = self
            .notes
            .remove(old)
            .or_else(|| fallback.map(parse))
            .unwrap_or_default();
        self.notes.insert(new.to_string(), meta);
        self.refresh_names();
        self.rebuild_backlinks();
    }

    /// after the key moved: rewrite [[old]] -> [[new]] everywhere. Returns
    /// (name, new content) for every note whose text changed.
    pub fn rewrite_to(&mut self, old: &str, new: &str) -> Vec<(String, String)> {
        let (bn_ok, md_ok) = (bn_ok_in(&self.names, old, new), md_ok_in(&self.names, old, new));
        let mut changed = Vec::new();
        for (n, m) in self.notes.iter_mut() {
            let (nc, hits) = rewrite_links_n(&m.content, old, new, bn_ok, md_ok);
            if hits > 0 {
                m.links = links_in(&nc);
                m.content = nc.clone();
                changed.push((n.clone(), nc));
            }
        }
        self.rebuild_backlinks();
        changed
    }

    /// R34.3 blast radius: (links, files) that `rewrite_to` WOULD change.
    /// Counted from memory with the same matcher the rewrite uses, so the
    /// number the modal states is the number the rewrite performs. Call it
    /// BEFORE move_key (the modal quotes it after the move, but a count taken
    /// after the key moved would have to un-move it to see the old name).
    pub fn rename_blast(&self, old: &str, new: &str) -> (usize, usize) {
        // bn_ok as it will be POST-move: old is gone, new is present
        let names: Vec<String> = self
            .names
            .iter()
            .filter(|n| n.as_str() != old)
            .cloned()
            .chain(std::iter::once(new.to_string()))
            .collect();
        let (bn_ok, md_ok) = (bn_ok_in(&names, old, new), md_ok_in(&names, old, new));
        let (mut links, mut files) = (0usize, 0usize);
        for m in self.notes.values() {
            let (_, hits) = rewrite_links_n(&m.content, old, new, bn_ok, md_ok);
            if hits > 0 {
                links += hits;
                files += 1;
            }
        }
        // CVR-A-088: a canvas whose file card names the note is a file the rename
        // affects too — each such card is one link, each such canvas one file. The
        // match is the canvas relink op's: the card's "file" equals `<old>.md`.
        if let Some(root) = &self.root {
            let from = format!("{old}.md");
            let mut cvs = Vec::new();
            canvas_walk(root, &mut cvs);
            let vfs = crate::vaultfs::Vault::open(root).ok();
            for p in cvs {
                let hits = canvas_cards_naming(vfs.as_ref(), &p, &from);
                if hits > 0 {
                    links += hits;
                    files += 1;
                }
            }
        }
        (links, files)
    }
}

/// CVR-A-088: the vault's .canvas files (vault-relative), same policy as
/// `walk` — dot entries and symlinks are not part of the vault; depth-bounded
/// (directories down to depth 64 are read, as before) and iterative
/// (vaultfs::walk_tree, fd-based since #250)
fn canvas_walk(dir: &Path, out: &mut Vec<PathBuf>) {
    crate::vaultfs::walk_tree(dir, 65, |e, _| {
        if e.name.to_string_lossy().starts_with('.') {
            return false;
        }
        let Some(t) = e.ft else { return false };
        if t.is_symlink() {
            return false;
        }
        if t.is_dir() {
            return true;
        }
        if t.is_file() && e.name.to_string_lossy().ends_with(".canvas") && e.len <= CANVAS_COUNT_MAX {
            out.push(e.rel.clone());
        }
        false
    })
}

/// a canvas larger than this is not counted (canvasfs refuses to read it as well)
const CANVAS_COUNT_MAX: u64 = 16 << 20;

/// how many file cards of the canvas `rel` name `file`; an unreadable or
/// non-JSON-Canvas file counts 0. #250: read through the no-follow fd walk,
/// with the cap on the opened fd
fn canvas_cards_naming(vfs: Option<&crate::vaultfs::Vault>, rel: &Path, file: &str) -> usize {
    let Some(Ok(s)) = vfs.map(|v| v.read_string(rel, CANVAS_COUNT_MAX)) else { return 0 };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) else { return 0 };
    let Some(nodes) = v.get("nodes").and_then(|n| n.as_array()) else { return 0 };
    nodes
        .iter()
        .filter(|n| {
            n.get("type").and_then(|t| t.as_str()) == Some("file")
                && n.get("file").and_then(|f| f.as_str()) == Some(file)
        })
        .count()
}

#[cfg(test)]
mod tests {
    /// #289 review (CodeAnt nitpick index.rs:513): only regular files are attachments —
    /// a FIFO with a non-.md name is not offered to the filtered graph as a file node
    #[test]
    #[cfg(unix)] // mkfifo
    fn attachments_are_regular_files_only() {
        let root = std::env::temp_dir().join(format!("osd-attach289-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("img.png"), b"png").unwrap();
        std::fs::write(root.join("sub/doc.pdf"), b"pdf").unwrap();
        std::fs::write(root.join("note.md"), b"n").unwrap();
        let c = std::ffi::CString::new(root.join("pipe.png").as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert_eq!(super::attachments_of(&root), vec!["img.png".to_string(), "sub/doc.pdf".to_string()]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
