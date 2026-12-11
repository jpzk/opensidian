// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* query — the index-only read commands every front end serves the same way:
   full-text search (search_docs) and the right-sidebar panes (outgoing links,
   backlinks with context, unlinked mentions). Moved verbatim from the desktop
   main.rs (wasm item 10); desktop and web both call these over core::Index. */
use crate::index::Index;
use crate::links::{links_in, mentions_in, resolve, tag_spans};
use crate::graphq::{self, ViewOpts};
use crate::links::Graph;
use crate::props;
use crate::Vault;

#[derive(serde::Serialize, Debug, PartialEq)]
pub struct SearchHit {
    pub note: String,
    pub line: u32, // 0-based source line; 0 with snippet==note means a NAME match
    pub snippet: String,
    /// R25.13m: a hit is an ABSOLUTE OFFSET into the file AS INDEXED, not a
    /// line number — measured against Obsidian in docs/recon-srclick/README.md
    /// C12, where deleting lines above a match moved the jump by exactly the
    /// characters removed and never re-found the text. The frontend jumps by
    /// this, so it must be in the SAME unit a JS string is indexed in: UTF-16
    /// CODE UNITS, not bytes and not chars. `"é".length === 1` but 2 bytes;
    /// `"𝄞".length === 2` but 1 char — a byte offset would land mid-character
    /// and a char offset would drift one unit per astral character.
    pub offset: u32,
    /// match length in the same unit; 0 = nothing to highlight (a NAME match,
    /// or a tag-only line hit, which points at a line, not at a span).
    pub len: u32,
}

/// UTF-16 code units in `s` — the unit `offset`/`len` are counted in, so that
/// `editor.value.slice(offset, offset + len)` on the frontend is the match.
pub fn u16len(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

/// R9.4: case-insensitive substring over note names + bodies. Hits ordered by
/// note (docs arrive sorted) then line; snippet = the matching line trimmed to
/// ~200 chars around the first hit; capped at 500 hits total.
/// query grammar: whitespace tokens; `tag:foo` / `tag:#foo` tokens restrict
/// hits to notes carrying that tag (nested match by prefix: tag:a hits a/b;
/// case-insensitive); the remaining tokens are the substring query. A
/// tag-only query yields the lines holding the #tag, else one name hit.
pub fn split_query(query: &str) -> (Vec<String>, String) {
    let (mut tags, mut text) = (Vec::new(), Vec::new());
    for tok in query.split_whitespace() {
        match tok.strip_prefix("tag:") {
            Some(t) => {
                let t = t.trim_start_matches('#').trim_end_matches('/').to_lowercase();
                if !t.is_empty() {
                    tags.push(t);
                }
            }
            None => text.push(tok),
        }
    }
    (tags, text.join(" "))
}

pub fn has_tag(tags: &[String], want: &str) -> bool {
    tags.iter().any(|t| {
        let t = t.to_lowercase();
        t == want || (t.starts_with(want) && t[want.len()..].starts_with('/'))
    })
}

/// `content.lines()` paired with each line's absolute UTF-16 offset in
/// `content`. Reproduces `lines()` EXACTLY — `split_inclusive('\n')` yields
/// the same pieces (no phantom trailing line when the file ends in \n, nothing
/// for an empty file) and the same text once the terminator is stripped, \r\n
/// included — while counting the terminators `lines()` throws away, because
/// R25.13m's offset is into the FILE, not into the line.
pub fn lines_with_offsets(content: &str) -> impl Iterator<Item = (usize, &str, u32)> {
    let mut base: u32 = 0;
    content.split_inclusive('\n').enumerate().map(move |(i, raw)| {
        let here = base;
        base += u16len(raw);
        let l = raw.strip_suffix('\n').unwrap_or(raw);
        (i, l.strip_suffix('\r').unwrap_or(l), here)
    })
}

pub fn search_docs<'a>(docs: impl IntoIterator<Item = (&'a str, &'a str, &'a [String])>, query: &str) -> Vec<SearchHit> {
    // #119: `[key]` / `[key:value]` (stock's property search; the Properties view's click)
    // -> one hit per note on its frontmatter line for the key
    if let Some((key, val)) = props::prop_query(query) {
        let mut out = Vec::new();
        for (name, content, _) in docs {
            let Some(ln) = props::prop_hit(content, &key, val.as_deref()) else { continue };
            let Some((_, l, base)) = lines_with_offsets(content).nth(ln) else { continue };
            out.push(SearchHit { note: name.to_string(), line: ln as u32, snippet: l.trim().chars().take(200).collect(), offset: base, len: 0 });
            if out.len() >= 500 {
                break;
            }
        }
        return out;
    }
    let (want, text) = split_query(query);
    let q = text.to_lowercase();
    let mut out = Vec::new();
    if q.is_empty() && want.is_empty() {
        return out;
    }
    'docs: for (name, content, tags) in docs {
        if !want.iter().all(|w| has_tag(tags, w)) {
            continue;
        }
        if q.is_empty() {
            // tag-only: show the lines carrying the tag inline (frontmatter-
            // only notes get a name hit so they still show up)
            let n0 = out.len();
            for (i, l, base) in lines_with_offsets(content) {
                let lower = l.to_lowercase();
                if tag_spans(&lower).iter().any(|&(a, b)| want.iter().any(|w| has_tag(&[lower[a + 1..b].to_string()], w))) {
                    // a tag-only hit points at a LINE, not at a span: offset =
                    // the line start, len = 0, so R25.13d paints nothing and
                    // the jump still lands on the line. Pointing at the matched
                    // #tag span itself is LATER — unmeasured (Obsidian has no
                    // tag: grammar to measure against), never guessed.
                    out.push(SearchHit { note: name.to_string(), line: i as u32, snippet: l.trim().chars().take(200).collect(), offset: base, len: 0 });
                }
            }
            if out.len() == n0 {
                out.push(SearchHit { note: name.to_string(), line: 0, snippet: name.to_string(), offset: 0, len: 0 });
            }
            if out.len() >= 500 {
                break;
            }
            continue;
        }
        if name.to_lowercase().contains(&q) {
            // a NAME match has no span in the body: offset 0, len 0 — open the
            // note at the top, highlight nothing (R25.13a/d).
            out.push(SearchHit { note: name.to_string(), line: 0, snippet: name.to_string(), offset: 0, len: 0 });
        }
        for (i, l, base) in lines_with_offsets(content) {
            let lower = l.to_lowercase();
            let Some(bpos) = lower.find(&q) else { continue };
            let t = l.trim();
            // cpos: the match start as a CHAR index into the original line.
            // `bpos` is a byte index into the LOWERCASED line, so this inherits
            // the assumption the snippet window already makes — that
            // to_lowercase() preserves char COUNT. It does for every script
            // this app is shipped with; the pathological cases (İ -> i̇, one
            // char to two) would shift the highlight within the line, never
            // outside it, and never panic: the slicing below is by char index
            // into a Vec<char>, clamped to its own length.
            let chars: Vec<char> = l.chars().collect();
            let cpos = lower[..bpos].chars().count().min(chars.len());
            let qlen = q.chars().count().min(chars.len() - cpos);
            let snippet = if t.len() <= 200 {
                t.to_string()
            } else {
                // char-safe ~200-char window around the first hit
                let start = cpos.saturating_sub(80).min(chars.len());
                let end = (cpos + 120).min(chars.len());
                chars[start..end].iter().collect()
            };
            // R25.13m: absolute UTF-16 offset of the match in the FILE, and its
            // length, so the frontend jumps by the offset the backend found
            // instead of re-finding the match itself — two searches that can
            // disagree is exactly what the brief forbids.
            let in_line: String = chars[..cpos].iter().collect();
            let matched: String = chars[cpos..cpos + qlen].iter().collect();
            out.push(SearchHit {
                note: name.to_string(),
                line: i as u32,
                snippet,
                offset: base + u16len(&in_line),
                len: u16len(&matched),
            });
            if out.len() >= 500 {
                break 'docs;
            }
        }
        if out.len() >= 500 {
            break;
        }
    }
    out
}

#[derive(serde::Serialize, Debug, PartialEq)]
pub struct OutLink {
    pub text: String,
    /// resolved note name, None = unresolved (ghost)
    pub target: Option<String>,
}

/// Outgoing links pane: the note's [[links]] in source order, deduped
pub fn outgoing(ix: &Index, name: &str) -> Vec<OutLink> {
    let names = ix.names();
    let mut out: Vec<OutLink> = Vec::new();
    for l in ix.links(name) {
        if out.iter().any(|o| o.text == *l) {
            continue;
        }
        out.push(OutLink { text: l.clone(), target: resolve(names, l).map(|j| names[j].clone()) });
    }
    out
}

#[derive(serde::Serialize, Debug, PartialEq)]
pub struct BacklinkCtx {
    pub note: String,
    /// (0-based line, trimmed line text) for every line linking to the note
    pub lines: Vec<(u32, String)>,
}

/// Backlinks pane: linking notes + the lines that carry the link
pub fn backlinks_ctx(ix: &Index, name: &str) -> Vec<BacklinkCtx> {
    let names = ix.names();
    ix.backlinks(name)
        .into_iter()
        .map(|src| {
            let lines = ix
                .content(&src)
                .unwrap_or("")
                .lines()
                .enumerate()
                .filter(|(_, l)| links_in(l).iter().any(|k| resolve(names, k) == resolve(names, name)))
                .map(|(i, l)| (i as u32, l.trim().chars().take(200).collect()))
                .collect();
            BacklinkCtx { note: src, lines }
        })
        .collect()
}

#[derive(serde::Serialize, Debug, PartialEq)]
pub struct Mention {
    pub note: String,
    pub line: u32,
    pub col: u32,
    pub len: u32,
    /// the mention's line, trimmed to 200 chars for the pane
    pub text: String,
    /// issue #178: this hit inside `text` in UTF-16 units (what the pane's JS slices by), so each row
    /// marks ITS occurrence like stock 1.13.7, not the first one on the line; None = not inside `text`
    pub mcol: Option<u32>,
    pub mlen: u32,
}

/// R10.5 Backlinks pane "Unlinked mentions": every other note's plain-text
/// occurrences of this note's basename (case-insensitive), from the index
/// (the pure core of `unlinked_mentions` over the locked index; goal editordos:
/// testable without Tauri). The desktop command scans an unlocked snapshot
/// instead (as-unlinked #474, see unlinked_docs).
pub fn unlinked_in(ix: &Index, name: &str) -> Vec<Mention> {
    unlinked_docs(ix.docs().map(|(n, c, _)| (n, c)), name)
}

/// as-unlinked (#474): the scan over any (name, content) stream in index order —
/// the locked index (unlinked_in) and an unlocked snapshot give the same answer
pub fn unlinked_docs<'a>(docs: impl Iterator<Item = (&'a str, &'a str)>, name: &str) -> Vec<Mention> {
    let base = name.rsplit('/').next().unwrap_or(name);
    let mut out = Vec::new();
    for (n, c) in docs {
        if n == name {
            continue;
        }
        let hits = mentions_in(c, base);
        if hits.is_empty() {
            continue;
        }
        // one line table per note, not a lines().nth() walk per hit (editordos #12)
        let lines: Vec<&str> = c.lines().collect();
        for (line, col, len) in hits {
            let raw = lines.get(line as usize).copied().unwrap_or("");
            let text: String = raw.trim().chars().take(200).collect();
            // issue #178: col/len are BYTES of the untrimmed line; the pane marks `text` (trimmed, UTF-16).
            // `text` is a prefix of raw[lead..] (<= 200 chars), so only a hit inside it gets a mark and the
            // UTF-16 count walks at most those bytes (a 25k-hit line stays linear: editordos_unlinked_in_hostile_note)
            let lead = raw.len() - raw.trim_start().len();
            let (a, b) = (col as usize, (col + len) as usize);
            let (mcol, mlen) = match (raw.get(lead.min(a)..a), raw.get(a..b)) {
                (Some(pre), Some(hit)) if a >= lead && b <= lead + text.len() => {
                    (Some(pre.encode_utf16().count() as u32), hit.encode_utf16().count() as u32)
                }
                _ => (None, 0),
            };
            out.push(Mention { note: n.to_string(), line, col, len, text, mcol, mlen });
        }
    }
    out
}

/// graphctx: the graph a view DRAWS — Filters (search, tags, attachments,
/// existing-only, orphans; local depth + link directions + neighbour links)
/// applied over the cached graph, plus per node the index of the first
/// matching colour group (-1 none). docs/graphctx-requirements.md GC4-GC20.
#[derive(serde::Serialize, Debug)]
pub struct GraphView {
    #[serde(flatten)]
    pub g: Graph,
    pub col: Vec<i32>,
}

/// whether graph_view needs the vault's attachment list: only when one can be
/// on screen (the toggle is on, or some unresolved target names a file with an
/// extension, i.e. an embed). The walk is the front end's (fs / OPFS).
pub fn graph_needs_atts(ix: &mut Index, o: &ViewOpts) -> bool {
    o.show_attachments || ix.graph().graph.nodes.iter().any(|n| !n.resolved && n.name.contains('.'))
}

/// `atts` = every non-markdown vault file (attachments_in / desktop attachments_of)
pub fn graph_view(ix: &mut Index, atts: &[String], o: &ViewOpts) -> GraphView {
    ix.graph();
    let ix = &*ix;
    let g = &ix.graph.as_ref().expect("graph cache built above").graph;
    let names = ix.names();
    let doc = |i: usize| (ix.content(&names[i]).unwrap_or(""), ix.tags(&names[i]));
    let (g, col) = graphq::view(g, &doc, atts, o, o.center.as_deref());
    GraphView { g, col }
}

/// graphctx attachments over any Vault: every non-markdown file, vault-relative
/// with its extension, sorted; dot entries skipped (desktop attachments_of policy).
pub async fn attachments_in(v: &dyn Vault) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![String::new()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = v.list(&dir).await else { continue };
        for e in entries {
            if e.name.starts_with('.') {
                continue;
            }
            let rel = if dir.is_empty() { e.name.clone() } else { format!("{dir}/{}", e.name) };
            if e.meta.is_dir {
                stack.push(rel);
            } else if !e.name.ends_with(".md") {
                out.push(rel);
            }
        }
    }
    out.sort();
    out
}
