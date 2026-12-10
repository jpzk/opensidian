// SPDX-License-Identifier: GPL-3.0-or-later
//! perf-index: in-memory vault index. Built ONCE per pick_vault/create_vault/
//! boot (one walk + one read per .md), then kept in lock-step with disk by
//! the only writer — this process (write_note / rename_note). search, graph,
//! backlinks, resolve and render_blocks serve from here: zero disk reads.
//! LATER: file watcher for external edits (docs/perf.md).
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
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
    pub content: String,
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
    /// here instead of scanning every name per link.
    /// rename-ix (#489) C10: suffix -> EVERY name carrying it, sorted (the first
    /// is resolve's answer), so a name can leave or arrive without renumbering
    /// the others (it used to be suffix -> index into `names`, rebuilt per rename)
    res: HashMap<String, Vec<String>>,
    /// rename-ix (#489) C10: link target text (link_parts' note part, and its
    /// .md-less stem) -> the notes whose links say it. When the name set changes,
    /// only links whose text is a suffix of the changed names can resolve
    /// differently: this map hands out exactly those notes (no full edge rebuild)
    linkers: HashMap<String, BTreeSet<String>>,
    /// rename-ix (#489): how many notes the last rewrite_to / rename_blast ran the
    /// link matcher on (the rest were skipped by the basename prefilter)
    pub scanned: std::cell::Cell<usize>,
    /// CVR-A-088: the vault root `build` walked, so `rename_blast` can count the
    /// canvas file cards that name the renamed note (canvases are not notes and
    /// never enter `notes`; they are read only when a rename is counted)
    root: Option<PathBuf>,
    /// rename-ix (#489) C11: the vault's .canvas files (vault-relative, canvas_walk's policy), collected by the
    /// SAME walk as the notes (build, and every watcher walk via set_canvases), so rename_blast counts canvas
    /// cards without walking the whole vault per rename. None = unknown: rename_blast walks.
    canvases: Option<Vec<PathBuf>>,
    /// R29.6: sorted vault-relative image paths (with extension). NOT notes —
    /// they never enter `notes`, they only answer "does this embed resolve?"
    /// for BOTH renderers, so the two agree by construction.
    images: Vec<String>,
    /// R19: graph (nodes + edges + adjacency) built lazily from memory and
    /// kept until the edge set changes (link edit, new/removed/renamed note).
    /// graph / graph_local serve from here: no per-call rebuild, no disk.
    pub graph: Option<GraphCache>,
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
    let mut lines = s.split_inclusive('\n');
    let first = lines.next()?;
    if first.trim_end() != "---" {
        return None;
    }
    let mut off = first.len();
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
    NoteMeta { links: links_in(&c), tags: tags_in(&c), content: c }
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

fn walk(dir: &Path, base: &Path, out: &mut Vec<String>, imgs: &mut Vec<String>, cvs: &mut Vec<PathBuf>) {
    // iterative (vaultfs::walk_tree), no depth cap as before: the note walk
    // used to recurse once per level, so a deep enough vault aborted the app
    // with a stack overflow; now its stack use is constant
    crate::vaultfs::walk_tree(dir, usize::MAX, |e, depth| {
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
        } else if name.ends_with(".canvas") {
            // C11: canvas_walk's policy exactly (its max_depth visits entries down to that depth; same size cap)
            if depth <= CANVAS_WALK_DEPTH && e.len <= CANVAS_COUNT_MAX {
                cvs.push(e.rel.clone());
            }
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
    notes_and_canvases_of(root).0
}

/// rename-ix (#489) C11: notes_of plus the vault's canvases (canvas_walk's set), from ONE walk
pub fn notes_and_canvases_of(root: &Path) -> (Vec<String>, Vec<PathBuf>) {
    let (mut out, mut cvs) = (Vec::new(), Vec::new());
    walk(root, root, &mut out, &mut Vec::new(), &mut cvs);
    out.sort();
    (out, cvs)
}

thread_local! {
    /// rename-ix (#489): Index::build calls on this thread (tests pin rename/move at 0)
    static BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// rename-ix (#489): how many times Index::build ran on the calling thread
pub fn builds() -> usize {
    BUILDS.with(|b| b.get())
}

/// every key a name answers in `res`: the name itself and its tail after each '/'
fn suffixes(x: &str) -> impl Iterator<Item = &str> {
    std::iter::once(x).chain(x.match_indices('/').map(move |(p, _)| &x[p + 1..]))
}

/// the `linkers` keys of one raw link token: its note part, and that part
/// without a written-out .md (the two keys resolve_name looks up)
fn link_keys(l: &str) -> impl Iterator<Item = &str> {
    let k = link_parts(l).0;
    let k = (!k.is_empty()).then_some(k);
    k.into_iter().chain(k.and_then(md_stem))
}

impl Index {
    /// one walk + one read per note; links parsed once. The SAME walk yields
    /// the R29.6 image members — no second traversal, no second symlink policy.
    pub fn build(root: &Path) -> Index {
        BUILDS.with(|b| b.set(b.get() + 1));
        let mut ix = Index::default();
        let (mut notes, mut imgs) = (Vec::new(), Vec::new());
        let mut cvs = Vec::new();
        walk(root, root, &mut notes, &mut imgs, &mut cvs);
        notes.sort();
        imgs.sort();
        ix.images = imgs;
        ix.canvases = Some(cvs);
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
    /// rename-ix (#489) C11: the canvases a watcher walk of `root` just listed (index::notes_and_canvases_of).
    /// A walk of another root (the vault switched under the tick) is ignored.
    pub fn set_canvases(&mut self, root: &Path, cvs: Vec<PathBuf>) {
        if self.root.as_deref() == Some(root) {
            self.canvases = Some(cvs);
        }
    }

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

    /// full name-set recompute (build only): `names` + `res` from `notes`
    fn refresh_names(&mut self) {
        self.names = self.notes.keys().cloned().collect();
        let mut res: HashMap<String, Vec<String>> = HashMap::with_capacity(self.names.len() * 2);
        for x in &self.names {
            // names are visited sorted, so every Vec comes out sorted
            for s in suffixes(x) {
                res.entry(s.to_string()).or_default().push(x.clone());
            }
        }
        self.res = res;
    }

    /// C10: one name joins the set (sorted insert into `names` and its suffix lists)
    fn insert_name(&mut self, x: &str) {
        if let Err(i) = self.names.binary_search_by(|n| n.as_str().cmp(x)) {
            self.names.insert(i, x.to_string());
        }
        for s in suffixes(x) {
            let v = self.res.entry(s.to_string()).or_default();
            if let Err(i) = v.binary_search_by(|n| n.as_str().cmp(x)) {
                v.insert(i, x.to_string());
            }
        }
    }

    /// C10: one name leaves the set
    fn remove_name(&mut self, x: &str) {
        if let Ok(i) = self.names.binary_search_by(|n| n.as_str().cmp(x)) {
            self.names.remove(i);
        }
        for s in suffixes(x) {
            if let Some(v) = self.res.get_mut(s) {
                v.retain(|n| n != x);
                if v.is_empty() {
                    self.res.remove(s);
                }
            }
        }
    }

    /// resolve(&self.names, l) from the cached map (same answer: the first
    /// sorted name equal to l or ending in "/l", then the same for l's .md stem)
    fn resolve_name(&self, l: &str) -> Option<&str> {
        let l = link_parts(l).0;
        if l.is_empty() {
            return None;
        }
        let first = |k: &str| self.res.get(k).and_then(|v| v.first()).map(String::as_str);
        first(l).or_else(|| md_stem(l).and_then(first))
    }

    /// R19: cached graph (built on first use after any edge change)
    pub fn graph(&mut self) -> &GraphCache {
        if self.graph.is_none() {
            let g = build_graph(&self.names, &self.link_lists());
            self.graph = Some(GraphCache::new(g));
        }
        self.graph.as_ref().unwrap()
    }

    /// full edge recompute from memory (build only): backlinks + linkers
    fn rebuild_backlinks(&mut self) {
        self.backlinks.clear();
        self.linkers.clear();
        self.graph = None;
        let pairs: Vec<(String, Vec<String>)> = self
            .notes
            .iter()
            .map(|(n, m)| (n.clone(), m.links.clone()))
            .collect();
        for (src, links) in pairs {
            self.index_links(&src, &links, true);
            for l in &links {
                self.add_edge(&src, l);
            }
        }
    }

    /// C10: register (add) or unregister (!add) `src` under the linkers keys of `links`
    fn index_links(&mut self, src: &str, links: &[String], add: bool) {
        for l in links {
            for k in link_keys(l) {
                if add {
                    self.linkers.entry(k.to_string()).or_default().insert(src.to_string());
                } else if let Some(s) = self.linkers.get_mut(k) {
                    s.remove(src);
                    if s.is_empty() {
                        self.linkers.remove(k);
                    }
                }
            }
        }
    }

    /// C10: add (or drop) every outgoing edge of `src` under the CURRENT name set
    fn edges_of(&mut self, src: &str, add: bool) {
        let links = self.notes.get(src).map(|m| m.links.clone()).unwrap_or_default();
        for l in &links {
            if add {
                self.add_edge(src, l);
            } else {
                self.drop_edge(src, l);
            }
        }
    }

    fn add_edge(&mut self, src: &str, link: &str) {
        let Some(tgt) = self.resolve_name(link) else { return };
        if tgt == src {
            return;
        }
        let tgt = tgt.to_string();
        let v = self.backlinks.entry(tgt).or_default();
        if let Err(pos) = v.binary_search_by(|x| x.as_str().cmp(src)) {
            v.insert(pos, src.to_string());
        }
    }

    fn drop_edge(&mut self, src: &str, link: &str) {
        let Some(tgt) = self.resolve_name(link).map(str::to_string) else { return };
        if let Some(v) = self.backlinks.get_mut(&tgt) {
            v.retain(|x| x != src);
            if v.is_empty() {
                self.backlinks.remove(&tgt);
            }
        }
    }

    /* rename-ix (#489) C10: the name set changes — `gone` leaves, `came` arrives
       (with `meta`, or with gone's metadata when meta is None: a move). Only a
       link whose target text is a suffix of gone or came can resolve
       differently afterwards, and `linkers` names exactly the notes holding
       one. Those notes (plus gone/came themselves) drop their edges under the
       OLD name set and re-add them under the NEW one. Every other edge is
       untouched: O(affected), where it used to be refresh_names +
       rebuild_backlinks over the whole vault. Equal to a fresh build's edges
       by construction (and pinned against one by tests). */
    fn reshape(&mut self, gone: Option<&str>, came: Option<(&str, Option<NoteMeta>)>) {
        let came_name = came.as_ref().map(|(n, _)| n.to_string());
        let changed: Vec<&str> = gone.into_iter().chain(came_name.as_deref()).collect();
        let mut touched: BTreeSet<String> = BTreeSet::new();
        for x in &changed {
            for s in suffixes(x) {
                if let Some(v) = self.linkers.get(s) {
                    touched.extend(v.iter().cloned());
                }
            }
            if self.notes.contains_key(*x) {
                touched.insert(x.to_string());
            }
        }
        for s in &touched {
            self.edges_of(s, false);
        }
        let mut carried = None;
        if let Some(g) = gone {
            if let Some(m) = self.notes.remove(g) {
                self.index_links(g, &m.links, false);
                self.remove_name(g);
                carried = Some(m);
            }
        }
        if let Some((n, meta)) = came {
            let m = meta.or(carried).unwrap_or_default();
            match self.notes.remove(n) {
                Some(prev) => self.index_links(n, &prev.links, false),
                None => self.insert_name(n),
            }
            self.index_links(n, &m.links, true);
            self.notes.insert(n.to_string(), m);
            touched.insert(n.to_string());
        }
        for s in &touched {
            if self.notes.contains_key(s) {
                self.edges_of(s, true);
            }
        }
        self.graph = None;
    }

    /// write_note: reparse that note; existing key -> drop its old outgoing
    /// edges, add the new ones. New key -> the name set changed, so previously
    /// unresolved (or basename-ambiguous) links may now resolve here: C10
    /// reshape re-resolves exactly the links that can (no full rebuild).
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
                self.index_links(name, &old, false);
                self.index_links(name, &links, true);
                for l in &links {
                    self.add_edge(name, l);
                }
            }
            None => self.reshape(None, Some((name, Some(parse(content.to_string()))))),
        }
    }

    /// watcher: an external delete dropped this note — key + its edges go
    pub fn remove(&mut self, name: &str) {
        if self.notes.contains_key(name) {
            self.reshape(Some(name), None);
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
        if old == new {
            return;
        }
        let meta = if self.notes.contains_key(old) { None } else { Some(fallback.map(parse).unwrap_or_default()) };
        self.reshape(Some(old), Some((new, meta)));
    }

    /// after the key moved: rewrite [[old]] -> [[new]] everywhere. Returns
    /// (name, new content) for every note whose text changed.
    /// C10: every link the matcher rewrites contains old's basename verbatim,
    /// so a note whose text does not is skipped without parsing (`scanned`
    /// counts the rest); only the rewritten notes' edges are redone.
    pub fn rewrite_to(&mut self, old: &str, new: &str) -> Vec<(String, String)> {
        // C12: the names the two guards can react to (names are post-move here)
        let near = self.names_near(old, new);
        let (bn_ok, md_ok) = (bn_ok_in(near.iter().copied(), old, new), md_ok_in(near.iter().copied(), old, new));
        let mut changed = Vec::new();
        let mut scanned = 0;
        for n in self.link_candidates(old) {
            let Some(m) = self.notes.get(&n) else { continue };
            scanned += 1;
            let (nc, hits) = rewrite_links_n(&m.content, old, new, bn_ok, md_ok);
            if hits > 0 {
                changed.push((n.clone(), nc));
            }
        }
        self.scanned.set(scanned);
        for (n, nc) in &changed {
            let links = links_in(nc);
            self.edges_of(n, false);
            let m = self.notes.get_mut(n).expect("a scanned note");
            let old_links = std::mem::replace(&mut m.links, links.clone());
            m.content = nc.clone();
            self.index_links(n, &old_links, false);
            self.index_links(n, &links, true);
            self.edges_of(n, true);
        }
        if !changed.is_empty() {
            self.graph = None;
        }
        changed
    }

    /// rename-ix (#489) C12: the notes whose links can be rewritten by a rename of `old`, sorted. rewrite_links_n
    /// touches a link only when its note part (or that part's .md stem) is `old` or old's basename, and those two
    /// texts are exactly the `linkers` keys a link registers (link_keys, the same link_parts/md_stem), so this is
    /// every such note and nothing else: O(referrers), not a text scan of the vault.
    #[doc(hidden)]
    pub fn link_candidates(&self, old: &str) -> Vec<String> {
        let ob = old.rsplit('/').next().unwrap_or(old);
        let mut out: BTreeSet<&str> = BTreeSet::new();
        for k in [old, ob] {
            if let Some(s) = self.linkers.get(k) {
                out.extend(s.iter().map(String::as_str));
            }
        }
        out.into_iter().map(str::to_string).collect()
    }

    /// C12: every name bn_ok_in / md_ok_in can react to — a basename equal to old's or new's basename, with or
    /// without a written-out ".md" (the `res` lists of those suffixes; a basename has no '/', so its suffix
    /// list is exactly the names ending in it). The guards answer the same on this as on all names.
    fn names_near(&self, old: &str, new: &str) -> Vec<&str> {
        let ob = old.rsplit('/').next().unwrap_or(old);
        let nb = new.rsplit('/').next().unwrap_or(new);
        let mut out: BTreeSet<&str> = BTreeSet::new();
        for k in [ob.to_string(), nb.to_string(), format!("{ob}.md"), format!("{nb}.md")] {
            if let Some(v) = self.res.get(&k) {
                out.extend(v.iter().map(String::as_str));
            }
        }
        out.into_iter().collect()
    }

    /// R34.3 blast radius: (links, files) that `rewrite_to` WOULD change.
    /// Counted from memory with the same matcher the rewrite uses, so the
    /// number the modal states is the number the rewrite performs. Call it
    /// BEFORE move_key (the modal quotes it after the move, but a count taken
    /// after the key moved would have to un-move it to see the old name).
    pub fn rename_blast(&self, old: &str, new: &str) -> (usize, usize) {
        // bn_ok as it will be POST-move: old is gone, new is present
        // C12: only the names the two guards can react to, post-move (old out, new in)
        let near = self.names_near(old, new);
        let post = || near.iter().copied().filter(move |n| *n != old).chain(std::iter::once(new));
        let (bn_ok, md_ok) = (bn_ok_in(post(), old, new), md_ok_in(post(), old, new));
        let (mut links, mut files, mut scanned) = (0usize, 0usize, 0usize);
        // C12: the same candidates as rewrite_to (the notes whose links name old or its basename)
        for n in self.link_candidates(old) {
            let Some(m) = self.notes.get(&n) else { continue };
            scanned += 1;
            let (_, hits) = rewrite_links_n(&m.content, old, new, bn_ok, md_ok);
            if hits > 0 {
                links += hits;
                files += 1;
            }
        }
        self.scanned.set(scanned);
        // CVR-A-088: a canvas whose file card names the note is a file the rename
        // affects too — each such card is one link, each such canvas one file. The
        // match is the canvas relink op's: the card's "file" equals `<old>.md`.
        if let Some(root) = &self.root {
            let from = format!("{old}.md");
            // C11: the canvases the last walk listed (build / watcher tick); walk only if none is known
            let cvs = match &self.canvases {
                Some(c) => c.clone(),
                None => {
                    let mut c = Vec::new();
                    canvas_walk(root, &mut c);
                    c
                }
            };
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

/// rename-ix (#489) C11: canvas_walk, for the test that pins the walk-free canvas set to it
/// (pub, not cfg(test): the main.rs tests link the lib crate built without cfg(test))
#[doc(hidden)]
pub fn canvas_walk_for_test(dir: &Path, out: &mut Vec<PathBuf>) {
    canvas_walk(dir, out)
}

/// CVR-A-088: the vault's .canvas files (vault-relative), same policy as
/// `walk` — dot entries and symlinks are not part of the vault; depth-bounded
/// (directories down to depth 64 are read, as before) and iterative
/// (vaultfs::walk_tree, fd-based since #250)
fn canvas_walk(dir: &Path, out: &mut Vec<PathBuf>) {
    crate::vaultfs::walk_tree(dir, CANVAS_WALK_DEPTH, |e, _| {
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
/// canvas_walk's depth bound (directories down to depth 64 are read; entries down to 65 are visited)
const CANVAS_WALK_DEPTH: usize = 65;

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
fn bn_ok_in<'a>(mut names: impl Iterator<Item = &'a str>, old: &str, new: &str) -> bool {
    let ob = old.rsplit('/').next().unwrap_or(old);
    let nb = new.rsplit('/').next().unwrap_or(new);
    !names.any(|n| {
        let b = n.rsplit('/').next().unwrap_or(n);
        b == ob || (b == nb && n != new)
    })
}

/// [[Old.md]] links (the note's .md written out) are safe to rewrite only when no note's basename IS
/// "Old.md" or "New.md": [[Old.md]] would name that note, and the rewritten [[New.md]] would too
fn md_ok_in<'a>(mut names: impl Iterator<Item = &'a str>, old: &str, new: &str) -> bool {
    let ob = format!("{}.md", old.rsplit('/').next().unwrap_or(old));
    let nb = format!("{}.md", new.rsplit('/').next().unwrap_or(new));
    !names.any(|n| {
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
