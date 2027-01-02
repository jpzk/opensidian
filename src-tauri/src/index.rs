// SPDX-License-Identifier: GPL-3.0-or-later
//! perf-index: in-memory vault index. Built ONCE per pick_vault/create_vault/
//! boot (one walk + one read per .md), then kept in lock-step with disk by
//! the only writer — this process (write_note / rename_note). search, graph,
//! backlinks, resolve and render_blocks serve from here: zero disk reads.
//! LATER: file watcher for external edits (docs/perf.md).
use crate::comments::index::{is_comment_file, CommentIndex};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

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

#[derive(Debug, Clone, Default)]
pub struct NoteMeta {
    /// as-unlinked (#474): shared, so a reader can snapshot every note under the
    /// index lock in O(notes) and scan the bytes after letting go of it
    pub content: std::sync::Arc<str>,
    /// raw [[link]] texts in source order (aliases/anchors NOT stripped —
    /// same tokens links_in has always produced; resolve() gets them raw)
    pub links: Vec<String>,
    /// tags: unique, sorted. inline #tag tokens outside code/URLs plus
    /// frontmatter `tags:` (YAML list or comma string), no leading '#'
    pub tags: Vec<String>,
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
    /// #781: comment files. They are never in `notes`, so nothing that reads the
    /// notes (search, graph, backlinks, tags, link rewriting) sees them
    comments: CommentIndex,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct GNode {
    pub name: String,
    pub resolved: bool,
    /// graphctx: 0 note, 1 unresolved, 2 tag, 3 attachment (graphq::K_*); only the
    /// filtered view (graph_view) sets 2/3, so the plain graph JSON is unchanged
    #[serde(skip_serializing_if = "is_zero")]
    pub kind: u8,
}

fn is_zero(k: &u8) -> bool {
    *k == 0
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct Graph {
    pub nodes: Vec<GNode>,
    pub edges: Vec<(usize, usize)>,
}

/// graph + per-node adjacency (out / in lists) for the local-graph BFS
#[derive(Debug, Default)]
pub struct GraphCache {
    pub graph: Graph,
    pub out: Vec<Vec<usize>>,
    pub inc: Vec<Vec<usize>>,
}

impl GraphCache {
    fn new(graph: Graph) -> GraphCache {
        let n = graph.nodes.len();
        let (mut out, mut inc) = (vec![Vec::new(); n], vec![Vec::new(); n]);
        for &(a, b) in &graph.edges {
            out[a].push(b);
            inc[b].push(a);
        }
        GraphCache { graph, out, inc }
    }

    /// R7.2 neighbourhood of `center` (same shape as the old JS lgFilter):
    /// BFS `depth` hops over outgoing (`out`) / incoming (`inc`) edges, node
    /// order = discovery order, indices remapped. `inter` (stock "Neighbor
    /// links", graphctx GC15) keeps EVERY edge among the surviving nodes; off
    /// keeps only edges that cross BFS layers (out1 -> in1 at depth 1 is gone).
    /// Unknown centre -> empty graph.
    pub fn local(&self, center: &str, depth: usize, inc: bool, out: bool, inter: bool) -> Graph {
        let Some(ci) = self.graph.nodes.iter().position(|n| n.name == center) else {
            return Graph::default();
        };
        let mut keep = vec![usize::MAX; self.graph.nodes.len()];
        let mut dist = vec![usize::MAX; self.graph.nodes.len()];
        let mut order = vec![ci];
        keep[ci] = 0;
        dist[ci] = 0;
        let mut frontier = vec![ci];
        for d in 1..=depth {
            if frontier.is_empty() {
                break;
            }
            let mut next = Vec::new();
            for &f in &frontier {
                let mut visit = |j: usize, next: &mut Vec<usize>| {
                    if keep[j] == usize::MAX {
                        keep[j] = order.len();
                        dist[j] = d;
                        order.push(j);
                        next.push(j);
                    }
                };
                if out {
                    for &j in &self.out[f] {
                        visit(j, &mut next);
                    }
                }
                if inc {
                    for &j in &self.inc[f] {
                        visit(j, &mut next);
                    }
                }
            }
            frontier = next;
        }
        Graph {
            nodes: order.iter().map(|&i| self.graph.nodes[i].clone()).collect(),
            edges: self
                .graph
                .edges
                .iter()
                .filter(|(a, b)| keep[*a] != usize::MAX && keep[*b] != usize::MAX)
                .filter(|(a, b)| inter || dist[*a] != dist[*b])
                .map(|(a, b)| (keep[*a], keep[*b]))
                .collect(),
        }
    }
}

/// R4.2: notes = resolved nodes; wikilinks to nonexistent notes become
/// unresolved nodes (deduped by link text), so the graph shows ghost targets.
/// Resolution = resolve()'s rule (first sorted note equal to the link or
/// ending in "/link") served from two maps instead of a scan per link; edge
/// dedupe via a set (was Vec::contains, O(E) per link).
pub fn build_graph(notes: &[String], links: &[&[String]]) -> Graph {
    let mut nodes: Vec<GNode> = notes
        .iter()
        .map(|n| GNode { name: n.clone(), resolved: true, kind: 0 })
        .collect();
    let mut full: HashMap<&str, usize> = HashMap::with_capacity(notes.len());
    let mut base: HashMap<&str, usize> = HashMap::new();
    for (i, n) in notes.iter().enumerate() {
        full.entry(n.as_str()).or_insert(i);
        if let Some((_, b)) = n.rsplit_once('/') {
            base.entry(b).or_insert(i);
        }
    }
    let mut ghosts: HashMap<String, usize> = HashMap::new();
    let mut seen: HashSet<(usize, usize)> = HashSet::new();
    let mut edges = Vec::new();
    for (i, ls) in links.iter().enumerate() {
        for l in ls.iter() {
            let l = link_parts(l).0; // ghost nodes carry the note part only
            if l.is_empty() {
                continue; // [[#heading]] = self-link
            }
            // "a/b" links (a longer path suffix) keep the scan: rare, and resolve() is the rule
            let hit = if l.contains('/') {
                resolve(notes, l)
            } else {
                let look = |l: &str| match (full.get(l), base.get(l)) {
                    (Some(a), Some(b)) => Some(*a.min(b)),
                    (a, b) => a.or(b).copied(),
                };
                // [[Alpha.md]] is the note Alpha, as resolve() and the backlinks have it
                look(l).or_else(|| md_stem(l).and_then(look))
            };
            let j = match hit {
                Some(j) => j,
                None => match ghosts.get(l) {
                    Some(&j) => j,
                    None => {
                        nodes.push(GNode { name: l.to_string(), resolved: false, kind: 0 });
                        ghosts.insert(l.to_string(), nodes.len() - 1);
                        nodes.len() - 1
                    }
                },
            };
            if i != j && seen.insert((i, j)) {
                edges.push((i, j));
            }
        }
    }
    Graph { nodes, edges }
}

/// tag char set (as in Obsidian): unicode letters/digits, '-', '_', '/'
fn is_tag_char(c: char) -> bool {
    c.is_alphanumeric() || c == '-' || c == '_' || c == '/'
}

/// a tag token must start with a letter or '_' (so #1 / #123 are not tags);
/// trailing '/' is trimmed. Returns the cleaned tag or None.
fn clean_tag(t: &str) -> Option<&str> {
    let t = t.trim_end_matches('/');
    let first = t.chars().next()?;
    if !(first.is_alphabetic() || first == '_') || !t.chars().all(is_tag_char) {
        return None;
    }
    Some(t)
}

/// inline #tag spans in plain text: '#' at start or after whitespace, then a
/// tag token. `https://x/y#frag` has 'y' before '#', so URL fragments never
/// match; `# Heading` has a space after '#'. Yields (byte start, byte end),
/// end excludes any trimmed trailing '/'.
pub fn tag_spans(s: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut prev_ws = true;
    let mut i = 0;
    while i < s.len() {
        let c = s[i..].chars().next().unwrap();
        if c == '#' && prev_ws {
            let body = &s[i + 1..];
            let n: usize = body.chars().take_while(|&c| is_tag_char(c)).map(char::len_utf8).sum();
            if let Some(t) = clean_tag(&body[..n]) {
                out.push((i, i + 1 + t.len()));
                i += 1 + n;
                prev_ws = false;
                continue;
            }
        }
        prev_ws = c.is_whitespace();
        i += c.len_utf8();
    }
    out
}

/// frontmatter block: content starting with a `---` line up to the next
/// `---`/`...` line. Returns (yaml lines, byte offset of the body).
fn frontmatter(s: &str) -> Option<(Vec<&str>, usize)> {
    // Bases P4 (BASES-SEM-16): a leading UTF-8 BOM is skipped (same rule as bases/query.rs
    // split_frontmatter and ui/props-model.js), so a BOM note's frontmatter tags are found
    let bom = if s.starts_with('\u{feff}') { '\u{feff}'.len_utf8() } else { 0 };
    let mut lines = s[bom..].split_inclusive('\n');
    let first = lines.next()?;
    if first.trim_end() != "---" {
        return None;
    }
    let mut off = bom + first.len();
    let mut yaml = Vec::new();
    for l in lines {
        off += l.len();
        let t = l.trim_end();
        if t == "---" || t == "..." {
            return Some((yaml, off));
        }
        yaml.push(t);
    }
    None
}

/// frontmatter `tags:`/`tag:` -> cleaned tags. Accepts `tags: a, b`,
/// `tags: [a, "b"]`, `tags: #a #b`, and the block-list form (`- a` lines).
fn frontmatter_tags(yaml: &[&str], out: &mut Vec<String>) {
    let mut push = |raw: &str| {
        let t = raw.trim().trim_matches(|c| c == '"' || c == '\'').trim_start_matches('#');
        if let Some(t) = clean_tag(t) {
            out.push(t.to_string());
        }
    };
    let mut i = 0;
    while i < yaml.len() {
        let l = yaml[i];
        i += 1;
        let Some(rest) = l.strip_prefix("tags:").or_else(|| l.strip_prefix("tag:")) else { continue };
        let rest = rest.trim().trim_start_matches('[').trim_end_matches(']');
        if !rest.is_empty() {
            rest.split(|c: char| c == ',' || c.is_whitespace()).for_each(&mut push);
            continue;
        }
        // block list: following `- item` lines (indent allowed)
        while i < yaml.len() {
            let Some(item) = yaml[i].trim_start().strip_prefix("- ") else { break };
            push(item);
            i += 1;
        }
    }
}

/// every tag of a note: frontmatter + inline (fenced ``` / ~~~ blocks and
/// `inline code` spans skipped), deduped + sorted
pub fn tags_in(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let body = match frontmatter(s) {
        Some((yaml, off)) => {
            frontmatter_tags(&yaml, &mut out);
            &s[off..]
        }
        None => s,
    };
    let mut fence: Option<&str> = None;
    for l in body.lines() {
        let t = l.trim_start();
        if let Some(f) = fence {
            if t.starts_with(f) {
                fence = None;
            }
            continue;
        }
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = Some(&t[..3]);
            continue;
        }
        // odd segments between backticks are code spans (unbalanced tick:
        // the tail counts as code, like a stray ` would in most renderers)
        for (k, seg) in l.split('`').enumerate() {
            if k % 2 == 1 {
                continue;
            }
            for (a, b) in tag_spans(seg) {
                out.push(seg[a + 1..b].to_string());
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// content -> NoteMeta (links + tags parsed once)
pub fn parse(c: String) -> NoteMeta {
    NoteMeta { links: links_in(&c), tags: tags_in(&c), content: c.into() }
}

pub fn links_in(s: &str) -> Vec<String> {
    let (mut out, mut rest) = (Vec::new(), s);
    while let Some(a) = rest.find("[[") {
        rest = &rest[a + 2..];
        match rest.find("]]") {
            Some(b) => {
                out.push(rest[..b].to_string());
                rest = &rest[b + 2..];
            }
            None => break,
        }
    }
    out
}

/// R10.1: `[[note#anchor|alias]]` -> (note, anchor incl. its leading '#' or
/// "", alias or ""). `[[#Heading]]` yields an empty note = the current note.
pub fn link_parts(l: &str) -> (&str, &str, &str) {
    let (tgt, alias) = match l.find('|') {
        Some(i) => (&l[..i], &l[i + 1..]),
        None => (l, ""),
    };
    let (note, anchor) = match tgt.find('#') {
        Some(i) => (&tgt[..i], &tgt[i..]),
        None => (tgt, ""),
    };
    (note, anchor, alias)
}

/// perfhunt P5: every link text `l` that resolve(names, l) answers, mapped to
/// that answer. resolve picks the FIRST name x (sorted order) with x == l or
/// x ending in "/l" — i.e. l is x itself or the part of x after one of its
/// '/'. So each name contributes itself plus the tail after each '/', and the
/// lowest index wins per key. Any l not in the map has no such x: None, as
/// resolve. Rebuilt with `names` (O(total path depth)); rebuild_backlinks
/// went from one scan of every name per link (O(links x notes): ~10^9 string
/// compares on a 50k vault, three times per rename) to one lookup per link.
pub fn suffix_map(names: &[String]) -> HashMap<String, usize> {
    let mut m: HashMap<String, usize> = HashMap::with_capacity(names.len() * 2);
    for (i, x) in names.iter().enumerate() {
        m.entry(x.clone()).or_insert(i);
        for (p, _) in x.match_indices('/') {
            m.entry(x[p + 1..].to_string()).or_insert(i);
        }
    }
    m
}

/// a link target written with the note's .md extension, without it ("Alpha.md" -> "Alpha"); None
/// when there is no such suffix or nothing is left before it
fn md_stem(l: &str) -> Option<&str> {
    l.strip_suffix(".md").filter(|s| !s.is_empty() && !s.ends_with('/'))
}

/// wikilinks resolve by full relative path or basename (first sorted match);
/// the raw token may carry #anchor / |alias — only the note part is matched
pub fn resolve(notes: &[String], l: &str) -> Option<usize> {
    let l = link_parts(l).0;
    if l.is_empty() {
        return None;
    }
    // one suffix alloc per call — it used to be one per note per link, so a
    // write_note on a 9KB note walked ~50k allocs (2ms debug); graph paid it
    // per edge too
    let hit = |l: &str| {
        let suffix = format!("/{l}");
        notes.iter().position(|x| *x == l || x.ends_with(&suffix))
    };
    // plug-top5: [[Alpha.md]] (dataview writes its file links that way) is the note Alpha
    hit(l).or_else(|| md_stem(l).and_then(hit))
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

/// does this file name or vault path end in an R29.8 image extension or .pdf (any case)?
fn is_image_name(p: &str) -> bool {
    p.rsplit_once('.').is_some_and(|(_, e)| IMG_EXTS.iter().chain(&EMBED_ONLY_EXTS).any(|x| e.eq_ignore_ascii_case(x)))
}

/// vault-relative path of `p` when its extension is an R29.8 image or a PDF, else None
fn img_rel(p: &Path, base: &Path, name: &str) -> Option<String> {
    if !is_image_name(name) {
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
        let (cs, ns): (Vec<_>, Vec<_>) = read_parse_all(root, notes).into_iter().partition(|(n, m)| is_comment_file(n, &m.content));
        ix.notes = ns.into_iter().collect();
        for (n, m) in cs {
            ix.comments.put(&n, m.content);
        }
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
        if is_image_name(rel) && rel.split('/').all(|c| !c.is_empty() && !c.starts_with('.')) {
            self.add_image(rel);
        }
    }

    /// #775, see `follow_files`: (joined, left) = the images of `files` this list lacks, and
    /// those it holds that `files` lacks. One merge pass over two sorted lists, no disk access.
    fn image_drift<'a>(&self, files: impl Iterator<Item = &'a String>) -> (Vec<String>, Vec<String>) {
        let (mut joined, mut left) = (Vec::new(), Vec::new());
        let mut have = self.images.iter().peekable();
        for f in files.filter(|f| is_image_name(f)) {
            while let Some(h) = have.next_if(|h| *h < f) {
                left.push(h.clone());
            }
            if have.next_if(|h| *h == f).is_none() {
                joined.push(f.clone());
            }
        }
        left.extend(have.cloned());
        (joined, left)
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

    /// #781: the comment files
    pub fn comments(&self) -> &CommentIndex {
        &self.comments
    }

    /// the text of a note or of a comment file: what the watcher compares the disk with
    pub fn text(&self, name: &str) -> Option<&str> {
        self.content(name).or_else(|| self.comments.text(name).map(|t| &**t))
    }

    /// #781: the note a comment file is on. Only a note that is there under exactly the
    /// name the file gives. A note of the same name in another folder is not tried: it is
    /// another note, and it may be shared with agents while the first one is not.
    pub fn comment_note(&self, comment: &str) -> Option<&str> {
        self.comments.notes_named_by(comment).iter().map(String::as_str).find(|n| self.notes.contains_key(*n))
    }

    /// #781: the comment files on `note` (names as in the index), sorted. No disk access.
    pub fn comments_on(&self, note: &str) -> Vec<String> {
        self.comments.naming(note).filter(|c| self.comment_note(c) == Some(note)).map(str::to_string).collect()
    }

    /// #781: is `id` the file name of anything in the vault, in any folder?
    pub fn id_taken(&self, id: &str) -> bool {
        let is = |n: &str| n.rsplit('/').next().is_some_and(|l| l.eq_ignore_ascii_case(id));
        self.names.iter().any(|n| is(n)) || self.comments.names().any(is)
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
        if is_comment_file(name, content) {
            if self.notes.remove(name).is_some() {
                self.refresh_names();
                self.rebuild_backlinks();
            }
            self.comments.put(name, content.into());
            return;
        }
        self.comments.remove(name);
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
        self.comments.remove(name);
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
        if let Some(t) = self.comments.remove(old) {
            return self.upsert(new, &t);
        }
        let meta = self
            .notes
            .remove(old)
            .or_else(|| fallback.map(parse))
            .unwrap_or_default();
        if is_comment_file(new, &meta.content) {
            self.comments.put(new, meta.content);
        } else {
            self.comments.remove(new);
            self.notes.insert(new.to_string(), meta);
        }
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

/// basename links are safe to rewrite only when no OTHER note carries old's
/// basename and none but the renamed note carries new's (names = post-move)
fn bn_ok_in(names: &[String], old: &str, new: &str) -> bool {
    let ob = old.rsplit('/').next().unwrap_or(old);
    let nb = new.rsplit('/').next().unwrap_or(new);
    !names.iter().any(|n| {
        let b = n.rsplit('/').next().unwrap_or(n);
        b == ob || (b == nb && n != new)
    })
}

/// [[Old.md]] links (the note's .md written out) are safe to rewrite only when no note's basename IS
/// "Old.md" or "New.md": [[Old.md]] would name that note, and the rewritten [[New.md]] would too
fn md_ok_in(names: &[String], old: &str, new: &str) -> bool {
    let ob = format!("{}.md", old.rsplit('/').next().unwrap_or(old));
    let nb = format!("{}.md", new.rsplit('/').next().unwrap_or(new));
    !names.iter().any(|n| {
        let b = n.rsplit('/').next().unwrap_or(n);
        b == ob || b == nb
    })
}

/* vault-wide wikilink rewrite on rename (F2 / rename_note). [[Old]] -> [[New]],
   [[Old|alias]] keeps alias, [[Old#h]] keeps anchor. Basename-style links
   ([[A]] for sub/A) stay basename-style; full-path links get the full new
   path. bn_ok=false disables basename matching (caller found ANOTHER note
   with the same basename — those links now resolve elsewhere, leave them).
   [[Old.md]] (the extension written out, as dataview does) is the same note:
   it becomes [[New.md]], unless md_ok=false (md_ok_in found a note named so). */
pub fn rewrite_links(s: &str, old: &str, new: &str, bn_ok: bool) -> (String, bool) {
    let (out, hits) = rewrite_links_n(s, old, new, bn_ok, true);
    (out, hits > 0)
}

/// same rewrite, but returns HOW MANY links it replaced — R34.3's "N links in
/// M files" is this number summed, never an estimate from a backlink list (a
/// note that links [[Old]] three times is one backlink and three links).
pub fn rewrite_links_n(s: &str, old: &str, new: &str, bn_ok: bool, md_ok: bool) -> (String, usize) {
    let ob = old.rsplit('/').next().unwrap_or(old);
    let nb = new.rsplit('/').next().unwrap_or(new);
    let (mut out, mut changed) = (String::new(), 0usize);
    let mut rest = s;
    while let Some(a) = rest.find("[[") {
        out.push_str(&rest[..a + 2]);
        rest = &rest[a + 2..];
        let Some(b) = rest.find("]]") else { break };
        let inner = &rest[..b];
        rest = &rest[b + 2..];
        let (base, anchor, alias) = link_parts(inner);
        let stem = if md_ok { md_stem(base) } else { None };
        let rep = if base == old {
            Some((new, ""))
        } else if bn_ok && base == ob {
            Some((nb, ""))
        } else if stem == Some(old) {
            Some((new, ".md"))
        } else if bn_ok && stem == Some(ob) {
            Some((nb, ".md"))
        } else {
            None
        };
        match rep {
            Some((r, ext)) => {
                changed += 1;
                out.push_str(r);
                out.push_str(ext);
                out.push_str(anchor);
                if inner.contains('|') {
                    out.push('|');
                    out.push_str(alias);
                }
            }
            None => out.push_str(inner),
        }
        out.push_str("]]");
    }
    out.push_str(rest);
    (out, changed)
}

/* R10.5 unlinked mentions: plain-text occurrences of a note's basename,
   case-insensitive, one per occurrence, skipping [[wikilinks]] and fenced
   code. Returns (0-based line, byte col, byte len) so the caller can wrap
   exactly the matched text. Lines whose lowercase form changes byte length
   (rare non-ASCII case folds) fall back to a case-sensitive scan. */
pub fn mentions_in(content: &str, base: &str) -> Vec<(u32, u32, u32)> {
    let mut out = Vec::new();
    if base.is_empty() {
        return out;
    }
    let lb = base.to_lowercase();
    // perfhunt P4: the Backlinks pane asks this of EVERY note in the vault on
    // every note open, and almost none of them mention the name. An all-ASCII
    // note whose bytes do not contain the ASCII needle case-insensitively has
    // no hit below (for ASCII, to_lowercase is byte-for-byte the ASCII fold and
    // a line is a substring of the note), so it is answered with one byte scan
    // instead of a lowercased copy of each line. Any non-ASCII byte in the note
    // or the needle takes the exact path unchanged (Unicode folds such as
    // U+212A KELVIN SIGN -> 'k' are not ASCII folds).
    if lb.is_ascii() && content.is_ascii() && !ascii_ci_contains(content.as_bytes(), lb.as_bytes()) {
        return out;
    }
    let mut fence = false;
    for (ln, line) in content.lines().enumerate() {
        let t = line.trim_start_matches(' ');
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        let ll = line.to_lowercase();
        let (hay, needle): (&str, &str) = if ll.len() == line.len() { (&ll, &lb) } else { (line, base) };
        // [[..]] spans on this line: a mention inside one is already a link
        let mut spans = Vec::new();
        let mut rest = 0;
        while let Some(a) = line[rest..].find("[[") {
            let a = rest + a;
            match line[a..].find("]]") {
                Some(b) => {
                    spans.push((a, a + b + 2));
                    rest = a + b + 2;
                }
                None => break,
            }
        }
        // hits arrive in increasing offset and the spans are sorted and
        // disjoint, so one moving span cursor answers "inside a [[..]]?" —
        // linear in hits + spans (goal editordos #12: was every span per hit)
        let mut si = 0;
        let mut at = 0;
        while let Some(i) = hay[at..].find(needle) {
            let i = at + i;
            while si < spans.len() && spans[si].1 <= i {
                si += 1;
            }
            if !(si < spans.len() && i >= spans[si].0) {
                out.push((ln as u32, i as u32, needle.len() as u32));
            }
            at = i + needle.len().max(1);
        }
    }
    out
}

/// perfhunt P4: does `hay` contain `needle` under ASCII case folding?
/// `needle` must already be ASCII-lowercase. Empty needle: true.
fn ascii_ci_contains(hay: &[u8], needle: &[u8]) -> bool {
    let Some((&f, rest)) = needle.split_first() else { return true };
    let fu = f.to_ascii_uppercase();
    if hay.len() < needle.len() {
        return false;
    }
    let last = hay.len() - needle.len();
    let mut i = 0;
    while i <= last {
        let b = hay[i];
        if (b == f || b == fu) && hay[i + 1..i + needle.len()].eq_ignore_ascii_case(rest) {
            return true;
        }
        i += 1;
    }
    false
}

/// wrap the (line, col, len) slice in [[ ]] — None if the slice no longer
/// matches `base` case-insensitively (stale offsets after an edit)
pub fn link_mention(content: &str, base: &str, line: u32, col: u32, len: u32) -> Option<String> {
    let mut lines: Vec<&str> = content.split('\n').collect();
    let l = *lines.get(line as usize)?;
    let (a, b) = (col as usize, (col + len) as usize);
    let hit = l.get(a..b)?;
    if hit.to_lowercase() != base.to_lowercase() {
        return None;
    }
    let nl = format!("{}[[{}]]{}", &l[..a], hit, &l[b..]);
    lines[line as usize] = &nl;
    Some(lines.join("\n"))
}

/// #775: the image list follows the disk while the app runs. `files` = every non-note
/// file the watcher's walk listed (sorted; the same dot, symlink and regular-file rules
/// as `walk`), so the vault is not walked again for this. Afterwards the list is what a
/// fresh `Index::build` would hold. Returns (joined, left).
///
/// The walk is a moment old, and the app itself adds, moves and deletes images, so every
/// difference is checked with `on_disk` before it counts: an image pasted after the walk
/// stays, one moved away after it does not come back. Comparing the lists, rather than
/// applying the tick's changes, also covers what no change reports: a file that landed
/// between the index walk and the first tick, and an image made here and deleted outside
/// before any walk saw it.
///
/// The index lock is held to compare the lists and to write the result, never while the
/// disk is asked: a slow disk must not hold up a command that reads the index. An image the
/// app changes between the check and the write raises a vault event, so the next tick
/// walks again and puts it right.
pub fn follow_files<'a>(index: &std::sync::Mutex<Index>, files: impl Iterator<Item = &'a String>, on_disk: impl Fn(&str) -> bool) -> (Vec<String>, Vec<String>) {
    let lock = || index.lock().unwrap_or_else(|e| e.into_inner());
    let (mut joined, mut left) = lock().image_drift(files);
    // a name that is not UTF-8 is in this list with U+FFFD in it; the watcher does not
    // report such files and no stat finds one, so it stays as the start walk listed it
    left.retain(|p| !p.contains('\u{fffd}') && !on_disk(p));
    joined.retain(|p| on_disk(p));
    if joined.is_empty() && left.is_empty() {
        return (joined, left);
    }
    let mut ix = lock();
    // the app may have done the same meanwhile: only what this call changes is reported
    joined.retain(|p| ix.images.binary_search(p).is_err());
    left.retain(|p| ix.images.binary_search(p).is_ok());
    ix.images.retain(|p| left.binary_search(p).is_err());
    ix.images.extend(joined.iter().cloned());
    ix.images.sort();
    (joined, left)
}

#[cfg(test)]
mod tests {
    /// Bases P4 (BASES-SEM-16): a BOM before the opening fence does not hide the frontmatter
    /// (its tags count, the fence lines are not body text), CRLF fences too
    #[test]
    fn frontmatter_skips_a_leading_bom() {
        assert_eq!(super::tags_in("\u{feff}---\ntags: [a, b]\n---\nbody #c\n"), vec!["a", "b", "c"]);
        assert_eq!(super::tags_in("\u{feff}---\r\ntags:\r\n  - x\r\n---\r\n#y\r\n"), vec!["x", "y"]);
        let (yaml, off) = super::frontmatter("\u{feff}---\ntext: bom\n---\nbody").unwrap();
        assert_eq!(yaml, vec!["text: bom"]);
        assert_eq!(&"\u{feff}---\ntext: bom\n---\nbody"[off..], "body");
        assert!(super::frontmatter("x\u{feff}---\n---\n").is_none());
    }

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

    /// goal excal-export (#606): an exported image is listed right after the export
    /// (list_images = the index), exactly as a fresh Index::build would list it
    #[test]
    fn learn_image_matches_a_rebuild() {
        let root = std::env::temp_dir().join(format!("osd-learn606-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("d")).unwrap();
        std::fs::write(root.join("Sketch.png"), b"png").unwrap();
        let mut ix = super::Index::build(&root);
        for (f, b) in [("Sketch 1.png", &b"png"[..]), ("d/Sketch.svg", b"<svg/>"), ("d/x.txt", b"t")] {
            std::fs::write(root.join(f), b).unwrap();
            ix.learn_image(f);
        }
        ix.learn_image("Sketch 1.png"); // idempotent
        ix.learn_image(".hidden/a.png"); // never a member
        assert_eq!(ix.images(), super::Index::build(&root).images());
        assert_eq!(ix.images(), ["Sketch 1.png", "Sketch.png", "d/Sketch.svg"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// #775: after outside adds, removals and renames the followed list is the list of a
    /// fresh Index::build, by the same path rules
    #[test]
    fn follow_files_matches_a_rebuild() {
        let root = std::env::temp_dir().join(format!("osd-follow775-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("d")).unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();
        for f in ["b.png", "d/old.pdf", "gone.jpg", "stay.webp"] {
            std::fs::write(root.join(f), b"x").unwrap();
        }
        let ix = std::sync::Mutex::new(super::Index::build(&root));
        let on_disk = |p: &str| root.join(p).is_file();
        let none: (Vec<String>, Vec<String>) = Default::default();
        assert_eq!(super::follow_files(&ix, super::attachments_of(&root).iter(), on_disk), none, "nothing changed");
        for f in ["a.PDF", "d/x.svg", "z.gif", "n.txt", "clip.webm", "pdf", ".hidden/a.png", ".dot.png", "Note.md"] {
            std::fs::write(root.join(f), b"x").unwrap();
        }
        std::fs::remove_file(root.join("gone.jpg")).unwrap();
        std::fs::rename(root.join("d/old.pdf"), root.join("d/new.pdf")).unwrap();
        let (joined, left) = super::follow_files(&ix, super::attachments_of(&root).iter(), on_disk);
        assert_eq!(joined, ["a.PDF", "d/new.pdf", "d/x.svg", "z.gif"]);
        assert_eq!(left, ["d/old.pdf", "gone.jpg"]);
        assert_eq!(ix.lock().unwrap().images(), super::Index::build(&root).images());
        assert_eq!(ix.lock().unwrap().images(), ["a.PDF", "b.png", "d/new.pdf", "d/x.svg", "stay.webp", "z.gif"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// #775: the walk can be older than the app's own last move, paste or delete; the disk decides
    #[test]
    fn follow_files_never_undoes_an_own_change_made_after_the_walk() {
        let mut ix = super::Index::default();
        for p in ["moved.png", "pasted.png", "caf\u{fffd}.png"] {
            ix.add_image(p);
        }
        let ix = std::sync::Mutex::new(ix);
        let walk: Vec<String> = ["before-move.png", "outside.png"].map(String::from).into();
        let (joined, left) = super::follow_files(&ix, walk.iter(), |p| ["moved.png", "pasted.png", "outside.png"].contains(&p));
        assert_eq!((joined, left), (vec!["outside.png".to_string()], vec![]));
        assert_eq!(ix.lock().unwrap().images(), ["caf\u{fffd}.png", "moved.png", "outside.png", "pasted.png"]);
    }

    /// #775: a slow disk must not hold up the commands that read the index (a start reads it
    /// for the explorer), so the lock is free while the disk is asked. An image the app adds
    /// in that moment is not lost and not reported twice.
    #[test]
    fn follow_files_asks_the_disk_without_the_index_lock() {
        let mut ix = super::Index::default();
        ix.add_image("gone.png");
        let ix = std::sync::Mutex::new(ix);
        let walk: Vec<String> = ["new.png", "same.png"].map(String::from).into();
        let asked = std::cell::Cell::new(0);
        let (joined, left) = super::follow_files(&ix, walk.iter(), |p| {
            asked.set(asked.get() + 1);
            ix.try_lock().expect("the index lock is held during a stat").add_image("same.png");
            p != "gone.png"
        });
        assert_eq!(asked.get(), 3);
        assert_eq!((joined, left), (vec!["new.png".to_string()], vec!["gone.png".to_string()]));
        assert_eq!(ix.lock().unwrap().images(), ["new.png", "same.png"]);
    }

    /// #775: this runs on every tick with a change, so a pass over 20,000 images that finds
    /// nothing new costs one walk through two lists: no file is asked for
    #[test]
    fn follow_files_is_cheap_for_a_big_vault() {
        let walk: Vec<String> = (0..20_000).map(|i| format!("img/{i:05}.png")).collect();
        let ix = std::sync::Mutex::new(super::Index::default());
        let (joined, _) = super::follow_files(&ix, walk.iter(), |_| true);
        assert_eq!((joined.len(), ix.lock().unwrap().images().len()), (20_000, 20_000));
        let t = std::time::Instant::now();
        let (joined, left) = super::follow_files(&ix, walk.iter(), |p| panic!("asked the disk for {p}"));
        eprintln!("follow_files: 20,000 images, nothing new: {:?}", t.elapsed());
        assert!(joined.is_empty() && left.is_empty());
    }
}
