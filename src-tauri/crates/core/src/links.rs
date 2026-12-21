// SPDX-License-Identifier: GPL-3.0-or-later
//! Pure wikilink / tag / graph logic, moved here from the desktop index.rs
//! (goal wasm item 5). It does no I/O, so the desktop index (std::fs walk)
//! and the web index (OPFS Vault) share the exact same parsing, resolution,
//! graph building and rename rewriting. src-tauri `index` re-exports
//! everything, so `crate::index::resolve` etc. keep working.
use std::collections::{HashMap, HashSet};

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
    pub fn new(graph: Graph) -> GraphCache {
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
pub fn md_stem(l: &str) -> Option<&str> {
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

/// basename links are safe to rewrite only when no OTHER note carries old's
/// basename and none but the renamed note carries new's (names = post-move)
pub fn bn_ok_in(names: &[String], old: &str, new: &str) -> bool {
    let ob = old.rsplit('/').next().unwrap_or(old);
    let nb = new.rsplit('/').next().unwrap_or(new);
    !names.iter().any(|n| {
        let b = n.rsplit('/').next().unwrap_or(n);
        b == ob || (b == nb && n != new)
    })
}

/// [[Old.md]] links (the note's .md written out) are safe to rewrite only when no note's basename IS
/// "Old.md" or "New.md": [[Old.md]] would name that note, and the rewritten [[New.md]] would too
pub fn md_ok_in(names: &[String], old: &str, new: &str) -> bool {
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


/// R29.8: the extensions v1 treats as vault images — Obsidian's list minus `svg`
/// (scriptable, no sanitizer here), `bmp`, `avif` (scope). main.rs::IMG_TYPES
/// maps the SAME set to Content-Types and a unit test pins the two together:
/// a name the index resolves but the byte server refuses is a broken image.
pub const IMG_EXTS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "svg"];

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
}
