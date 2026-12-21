// SPDX-License-Identifier: GPL-3.0-or-later
//! The in-memory vault index (goal wasm item 5), moved here from the desktop
//! index.rs so every front end serves search / backlinks / graph / resolve
//! from the SAME structure. It does no I/O itself: the desktop builds it
//! from its fd-based std::fs walk (`Index::from_parts`), the web build from
//! any `Vault` (`Index::build_from`, OPFS in the browser). The desktop
//! wrapper adds the vault root and the canvas half of `rename_blast`.
use std::collections::{BTreeMap, HashMap};

use crate::links::*;
use crate::vault::{Entry, Vault};

/// S5: notes larger than this are not part of the vault (walk skips them,
/// read_note returns ""); a multi-GB .md in a synced vault must not OOM us
pub const MAX_NOTE_BYTES: u64 = 32 * 1024 * 1024;

/// pdfembed: PDFs are embeddable vault members too (`![[f.pdf]]`). They ride
/// the SAME list as images (one walk, one symlink policy, one resolver), and
/// the front end serves them only rendered, never as raw bytes.
pub const EMBED_ONLY_EXTS: [&str; 1] = ["pdf"];

/// a canvas larger than this is not counted by the rename blast radius
/// (the canvas reader refuses it as well)
pub const CANVAS_COUNT_MAX: u64 = 16 << 20;

/// true when file name `name` is an R29.8 image or an embeddable PDF
pub fn is_embed_member(name: &str) -> bool {
    let Some((_, ext)) = name.rsplit_once('.') else { return false };
    let ext = ext.to_ascii_lowercase();
    IMG_EXTS.contains(&ext.as_str()) || EMBED_ONLY_EXTS.contains(&ext.as_str())
}

/// how many file cards of the canvas text `s` name `file`; non-JSON-Canvas
/// text counts 0 (the canvas relink op's match: the card's "file" == file)
pub fn canvas_cards_naming(s: &str, file: &str) -> usize {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(s) else { return 0 };
    let Some(nodes) = v.get("nodes").and_then(|n| n.as_array()) else { return 0 };
    nodes
        .iter()
        .filter(|n| {
            n.get("type").and_then(|t| t.as_str()) == Some("file")
                && n.get("file").and_then(|f| f.as_str()) == Some(file)
        })
        .count()
}

/// What one vault walk yields: sorted note names (no `.md`), sorted
/// embeddable members (with extension) and sorted `.canvas` paths.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Walk {
    pub notes: Vec<String>,
    pub images: Vec<String>,
    pub canvases: Vec<String>,
}

/// Walk any Vault with the desktop walk's policy: dot entries are not part of
/// the vault, notes over MAX_NOTE_BYTES are skipped, canvases over
/// CANVAS_COUNT_MAX are not listed. Iterative (constant stack, any depth).
/// A directory that cannot be listed is skipped, as on the desktop.
pub async fn walk_vault(v: &dyn Vault) -> Walk {
    let mut w = Walk::default();
    let mut stack = vec![String::new()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = v.list(&dir).await else { continue };
        for Entry { name, meta } in entries {
            if name.starts_with('.') {
                continue;
            }
            let rel = if dir.is_empty() { name.clone() } else { format!("{dir}/{name}") };
            if meta.is_dir {
                stack.push(rel);
            } else if is_embed_member(&name) {
                w.images.push(rel);
            } else if let Some(stem) = rel.strip_suffix(".md") {
                if meta.size <= MAX_NOTE_BYTES {
                    w.notes.push(stem.to_string());
                }
            } else if name.ends_with(".canvas") && meta.size <= CANVAS_COUNT_MAX {
                w.canvases.push(rel);
            }
        }
    }
    w.notes.sort();
    w.images.sort();
    w.canvases.sort();
    w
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
    /// R29.6: sorted vault-relative image paths (with extension). NOT notes —
    /// they never enter `notes`, they only answer "does this embed resolve?"
    /// for BOTH renderers, so the two agree by construction.
    images: Vec<String>,
    /// R19: graph (nodes + edges + adjacency) built lazily from memory and
    /// kept until the edge set changes (link edit, new/removed/renamed note).
    /// graph / graph_local serve from here: no per-call rebuild, no disk.
    pub graph: Option<GraphCache>,
}

impl Index {
    /// assemble from one walk's results: (name, parsed note) per note (any
    /// order; the desktop parses on all cores) plus the sorted embeddable
    /// members. Same state the desktop `build` always made.
    pub fn from_parts(notes: Vec<(String, NoteMeta)>, images: Vec<String>) -> Index {
        let mut ix = Index::default();
        ix.images = images;
        ix.notes = notes.into_iter().collect();
        ix.refresh_names();
        ix.rebuild_backlinks();
        ix
    }

    /// web / any front end: one walk + one read per note over a Vault. An
    /// unreadable or non-UTF-8 note reads as "", as on the desktop.
    pub async fn build_from(v: &dyn Vault) -> Index {
        let w = walk_vault(v).await;
        let mut notes = Vec::with_capacity(w.notes.len());
        for n in w.notes {
            let c = v.read_string(&format!("{n}.md")).await.unwrap_or_default();
            notes.push((n, parse(c)));
        }
        Index::from_parts(notes, w.images)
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

    /// #497: a moved/renamed image or PDF follows the file in the list
    /// `list_images` hands the explorer, without a re-walk. `old` leaves; `new`
    /// joins only when a fresh `Index::build` would list it (image/PDF
    /// extension, no dot component), so the list stays byte-identical to a
    /// rebuild — before this, the explorer showed the pre-move list ("one move
    /// behind").
    pub fn move_image(&mut self, old: &str, new: &str) {
        if let Ok(i) = self.images.binary_search(&old.to_string()) {
            self.images.remove(i);
        }
        self.learn_image(new);
    }

    /// goal excal-export (#606): a file the app just wrote (an exported .png / .svg)
    /// joins the list `list_images` hands the explorer only when a fresh
    /// `Index::build` would list it (image/PDF extension, no dot component), so the
    /// list stays byte-identical to a rebuild.
    pub fn learn_image(&mut self, rel: &str) {
        let member = is_embed_member(rel) && rel.split('/').all(|c| !c.is_empty() && !c.starts_with('.'));
        if member {
            self.add_image(rel);
        }
    }

    /// R29.6: sorted vault-relative image paths (with extension)
    pub fn images(&self) -> &[String] {
        &self.images
    }

    pub fn content(&self, name: &str) -> Option<&str> {
        self.notes.get(name).map(|m| &*m.content)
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
        self.notes.iter().map(|(n, m)| (n.as_str(), &*m.content, m.tags.as_slice()))
    }

    /// as-unlinked (#474): (name, content) of every note in sorted order, owned —
    /// O(notes) refcount bumps, no byte copied — so a whole-vault scan can run
    /// after the caller drops the index lock (writers replace a note's Arc, they
    /// never mutate the bytes a snapshot holds)
    pub fn docs_snapshot(&self) -> Vec<(String, std::sync::Arc<str>)> {
        self.notes.iter().map(|(n, m)| (n.clone(), m.content.clone())).collect()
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
                m.content = content.into();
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
                m.content = nc.as_str().into();
                changed.push((n.clone(), nc));
            }
        }
        self.rebuild_backlinks();
        changed
    }

    /// R34.3 blast radius over the notes only: (links, files) that
    /// `rewrite_to` WOULD change. Counted from memory with the same matcher the
    /// rewrite uses, so the number the modal states is the number the rewrite
    /// performs. Call it BEFORE move_key. Canvas file cards are counted by the
    /// front end (it owns the canvas reads) with `canvas_cards_naming`.
    pub fn rename_blast_notes(&self, old: &str, new: &str) -> (usize, usize) {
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
        (links, files)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::{block_ready, MemVault};

    fn vault() -> MemVault {
        let v = MemVault::new();
        for (p, c) in [
            ("A.md", "see [[B]] and [[sub/C|alias]] #t1"),
            ("B.md", "back to [[A]]"),
            ("sub/C.md", "---\ntags: [x]\n---\n[[A]]"),
            ("pic.PNG", "png"),
            ("sub/doc.pdf", "pdf"),
            ("board.canvas", r#"{"nodes":[{"id":"1","type":"file","file":"A.md"}]}"#),
            (".obsidian/app.md", "hidden"),
            (".hidden.md", "hidden"),
            ("notes.txt", "other"),
        ] {
            block_ready(v.write(p, c.as_bytes())).unwrap();
        }
        v
    }

    #[test]
    fn walk_follows_desktop_policy() {
        let w = block_ready(walk_vault(&vault()));
        assert_eq!(w.notes, ["A", "B", "sub/C"]);
        assert_eq!(w.images, ["pic.PNG", "sub/doc.pdf"]);
        assert_eq!(w.canvases, ["board.canvas"]);
    }

    #[test]
    fn build_from_matches_from_parts() {
        let v = vault();
        let ix = block_ready(Index::build_from(&v));
        assert_eq!(ix.names(), ["A", "B", "sub/C"]);
        assert_eq!(ix.images(), ["pic.PNG", "sub/doc.pdf"]);
        assert_eq!(ix.backlinks("A"), ["B", "sub/C"]);
        assert_eq!(ix.backlinks("sub/C"), ["A"]);
        assert_eq!(ix.tags("A"), ["t1"]);
        assert_eq!(ix.tags("sub/C"), ["x"]);
        let parts = Index::from_parts(
            ix.docs().map(|(n, c, _)| (n.to_string(), parse(c.to_string()))).collect(),
            ix.images().to_vec(),
        );
        assert_eq!(parts.names(), ix.names());
        assert_eq!(parts.backlinks("A"), ix.backlinks("A"));
    }

    #[test]
    fn rename_and_blast_notes() {
        let mut ix = block_ready(Index::build_from(&vault()));
        assert_eq!(ix.rename_blast_notes("A", "Z"), (2, 2));
        let changed = ix.rename("A", "Z", None);
        assert_eq!(changed.len(), 2);
        assert_eq!(ix.backlinks("Z"), ["B", "sub/C"]);
        assert!(ix.content("B").unwrap().contains("[[Z]]"));
    }

    #[test]
    fn canvas_cards_are_counted() {
        let s = r#"{"nodes":[{"type":"file","file":"A.md"},{"type":"file","file":"A.md"},{"type":"text","file":"A.md"}]}"#;
        assert_eq!(canvas_cards_naming(s, "A.md"), 2);
        assert_eq!(canvas_cards_naming("not json", "A.md"), 0);
        assert_eq!(canvas_cards_naming("{}", "A.md"), 0);
    }
}
