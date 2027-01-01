// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* bases/rebase.rs — a pending UI op re-applied on top of the CURRENT bytes of
   a `.base` (SPEC §3 D-5, BASES-SEM-40).

   The UI never writes a `.base` from a copy it parsed earlier: a pending op
   (a sort the user just clicked, still inside its debounce) is kept as an OP,
   and when it is flushed it is applied to whatever the file holds NOW. An
   external write (sync, git, an editor) that landed in between therefore
   survives, and so does the user's op — no lost update either way. Stock
   drops the sort in that race (fz-lr1b i=19-23).

   The edit is a span edit on the lines of the one key it changes; every other
   byte (comments, key order, quoting, unknown keys, line endings) is kept.
   The result is checked by re-parsing: it must equal the old definition with
   exactly the op applied, otherwise the op is refused (never a guessed write).

   P2 is read-only, so the only op here is the view sort SEM-40 names; the
   full D-3 writer (bases_edit) arrives with P3 and builds on this.

   Pure: no file-system, network or Tauri API (bases/mod.rs rule). */

use super::schema::{norm_id, parse_base, BaseDef, BaseError, Filter, SortSpec, PARSE_PREFIX};
use super::yaml::{self, Node, Style, Yaml};

/// a UI write that has not reached the file yet
#[derive(Clone, Debug, PartialEq)]
pub enum PendingOp {
    /// replace the `sort:` list of the view named `view` (property ids as the
    /// user picked them, `desc` = DESC)
    Sort { view: String, sort: Vec<(String, bool)> },
}

/// what applying a pending op to the current bytes gave
#[derive(Clone, Debug, PartialEq)]
pub enum Rebased {
    /// the new file text (the op on top of the current bytes)
    Text(String),
    /// the op's target no longer exists (the view was removed or renamed
    /// outside): the op is dropped, the file is left as it is
    Dropped,
}

/// a definition without source positions: inserting lines moves the line of
/// every filter below the edit, which is not a change of meaning
fn unplace(mut d: BaseDef) -> BaseDef {
    fn f(x: &mut Filter) {
        match x {
            Filter::Expr { line, col, .. } => {
                *line = 0;
                *col = 0;
            }
            Filter::And(v) | Filter::Or(v) | Filter::Not(v) => v.iter_mut().for_each(f),
        }
    }
    if let Some(x) = d.filters.as_mut() {
        f(x);
    }
    for v in &mut d.views {
        if let Some(x) = v.filters.as_mut() {
            f(x);
        }
    }
    d
}

fn refuse(msg: &str) -> BaseError {
    BaseError { banner: format!("{PARSE_PREFIX} {msg}"), line: 1, col: 1 }
}

/// apply `op` to the current text `src` of the `.base`. An invalid file is an
/// Err (the op stays pending until the file parses again: we never write over
/// bytes we cannot read).
pub fn rebase(src: &str, op: &PendingOp) -> Result<Rebased, BaseError> {
    let before = parse_base(src)?;
    match op {
        PendingOp::Sort { view, sort } => {
            let Some(vi) = before.views.iter().position(|v| &v.name == view) else { return Ok(Rebased::Dropped) };
            let out = set_sort(src, view, sort)?;
            // the write is exactly the op: re-parse and compare
            let after = parse_base(&out)?;
            let mut want = before.clone();
            want.views[vi].sort = sort.iter().map(|(p, d)| SortSpec { property: norm_id(p), desc: *d }).collect();
            if unplace(after) != unplace(want) {
                return Err(refuse("the sort could not be written without touching other keys"));
            }
            Ok(Rebased::Text(out))
        }
    }
}

/// a scalar as YAML text: plain when that reads back as the same string,
/// else double-quoted
fn scalar(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars().all(|c| c.is_alphanumeric() || "._-/ ".contains(c))
        && !s.starts_with(' ')
        && !s.ends_with(' ')
        && !s.starts_with('-')
        && matches!(yaml::resolve_plain(s), Yaml::Str(ref t) if t == s);
    if plain {
        return s.to_string();
    }
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\x{:02x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn blank_or_comment(l: &str) -> bool {
    let t = l.trim();
    t.is_empty() || t.starts_with('#')
}

/// lines [from, to) minus trailing blank / comment-only lines (they belong
/// to whatever follows)
fn trim_end(lines: &[String], from: usize, mut to: usize) -> usize {
    while to > from && blank_or_comment(&lines[to - 1]) {
        to -= 1;
    }
    to
}

fn set_sort(src: &str, view: &str, sort: &[(String, bool)]) -> Result<String, BaseError> {
    let bom = src.starts_with('\u{feff}');
    let body = src.trim_start_matches('\u{feff}');
    let crlf = body.contains("\r\n");
    let norm = body.replace("\r\n", "\n");
    let trailing_nl = norm.ends_with('\n');
    let mut lines: Vec<String> = norm.split('\n').map(str::to_string).collect();
    if trailing_nl {
        lines.pop();
    }
    let root = match yaml::parse(&norm) {
        Ok(Some(n)) => n,
        _ => return Err(refuse("no views to sort")),
    };
    let Yaml::Map(top) = &root.v else { return Err(refuse("no views to sort")) };
    let Some(ti) = top.iter().position(|(k, _)| k.key_text() == "views") else { return Err(refuse("no views to sort")) };
    let views = &top[ti].1;
    let (Yaml::Seq(items), Style::Block) = (&views.v, views.style) else { return Err(refuse("views is not a block list")) };
    let Some(vi) = items.iter().position(|v| v.get("name").and_then(Node::as_str) == Some(view)) else { return Err(refuse("view not found")) };
    let item = &items[vi];
    let (Yaml::Map(keys), Style::Block) = (&item.v, item.style) else { return Err(refuse("view is not a block mapping")) };
    let Some((first, _)) = keys.first() else { return Err(refuse("empty view")) };
    // 0-based line indexes
    let view_from = first.line as usize - 1;
    let view_to = match items.get(vi + 1) {
        Some(n) => n.line as usize - 1,
        None => top.get(ti + 1).map(|(k, _)| k.line as usize - 1).unwrap_or(lines.len()),
    };
    let view_to = trim_end(&lines, view_from, view_to.min(lines.len()));
    let indent = " ".repeat(first.col as usize - 1);
    let mut block: Vec<String> = Vec::new();
    let head = |prefix: &str| if sort.is_empty() { format!("{prefix}sort: []") } else { format!("{prefix}sort:") };
    let body_lines = |ind: &str| -> Vec<String> {
        sort.iter().flat_map(|(p, d)| [format!("{ind}  - property: {}", scalar(p)), format!("{ind}    direction: {}", if *d { "DESC" } else { "ASC" })]).collect()
    };
    match keys.iter().position(|(k, _)| k.key_text() == "sort") {
        Some(si) => {
            let k = &keys[si].0;
            let from = k.line as usize - 1;
            if from >= lines.len() || (k.col as usize) < 1 {
                return Err(refuse("sort key out of range"));
            }
            let to = keys.get(si + 1).map(|(n, _)| n.line as usize - 1).unwrap_or(view_to);
            let to = trim_end(&lines, from + 1, to.min(lines.len()).max(from + 1));
            // the key may sit on the `- ` line of the item: keep that prefix
            let prefix: String = lines[from].chars().take(k.col as usize - 1).collect();
            block.push(head(&prefix));
            block.extend(body_lines(&indent));
            lines.splice(from..to, block);
        }
        None => {
            block.push(head(&indent));
            block.extend(body_lines(&indent));
            lines.splice(view_to..view_to, block);
        }
    }
    let eol = if crlf { "\r\n" } else { "\n" };
    let mut out = String::new();
    if bom {
        out.push('\u{feff}');
    }
    out.push_str(&lines.join(eol));
    if trailing_nl {
        out.push_str(eol);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIVE: &str = "# live base\nviews:\n  - type: table\n    name: Main\n    order:\n      - file.name\n      - status\n  - type: table\n    name: Other\n";

    fn sort_op(view: &str, s: &[(&str, bool)]) -> PendingOp {
        PendingOp::Sort { view: view.into(), sort: s.iter().map(|(p, d)| (p.to_string(), *d)).collect() }
    }

    fn text(r: Result<Rebased, BaseError>) -> String {
        match r {
            Ok(Rebased::Text(t)) => t,
            other => panic!("expected text, got {other:?}"),
        }
    }

    /// SEM-40 / D-5: a sort op pending in the UI while an external write adds
    /// a filter → both the external filter and the sort are in the file.
    #[test]
    fn reapply_rebases_pending_op() {
        // the user clicks "sort by status DESC" on the bytes they had (LIVE) …
        let op = sort_op("Main", &[("status", true)]);
        // … and before the debounced write lands, sync rewrites the file
        let external = "# live base\nfilters:\n  and:\n    - 'status == \"open\"'\nviews:\n  - type: table\n    name: Main\n    order:\n      - file.name\n      - status\n  - type: table\n    name: Other\n";
        let out = text(rebase(external, &op));
        let def = parse_base(&out).expect("valid");
        assert!(def.filters.is_some(), "external filter lost:\n{out}");
        assert_eq!(def.views[0].sort, vec![SortSpec { property: "note.status".into(), desc: true }], "{out}");
        assert!(def.views[1].sort.is_empty());
        // every external byte is still there, unchanged and in place
        assert!(out.starts_with("# live base\nfilters:\n  and:\n    - 'status == \"open\"'\nviews:\n"), "{out}");
        assert!(out.contains("      - status\n    sort:\n      - property: status\n        direction: DESC\n  - type: table\n    name: Other\n"), "{out}");
        // the same op computed against the stale bytes would have lost the filter
        let stale = text(rebase(LIVE, &op));
        assert!(parse_base(&stale).unwrap().filters.is_none());
    }

    #[test]
    fn rebase_replaces_an_existing_sort_and_keeps_comments_and_crlf() {
        let src = "views:\r\n  - type: table\r\n    name: Main\r\n    sort:\r\n      - property: file.name\r\n        direction: ASC\r\n    # keep me\r\n    limit: 5\r\n";
        let out = text(rebase(src, &sort_op("Main", &[("file.mtime", true), ("my prop", false)])));
        assert_eq!(out, "views:\r\n  - type: table\r\n    name: Main\r\n    sort:\r\n      - property: file.mtime\r\n        direction: DESC\r\n      - property: my prop\r\n        direction: ASC\r\n    # keep me\r\n    limit: 5\r\n");
        // the key on the item's `- ` line keeps its dash
        let src2 = "views:\n  - sort:\n      - property: a\n    name: V\n    type: table\n";
        let out2 = text(rebase(src2, &sort_op("V", &[])));
        assert_eq!(out2, "views:\n  - sort: []\n    name: V\n    type: table\n");
    }

    #[test]
    fn rebase_drops_op_of_a_removed_view_and_waits_on_invalid_yaml() {
        assert_eq!(rebase("views:\n  - type: table\n    name: Renamed\n", &sort_op("Main", &[("a", false)])), Ok(Rebased::Dropped));
        let e = rebase("views: [\n", &sort_op("Main", &[("a", false)])).unwrap_err();
        assert!(e.banner.starts_with(PARSE_PREFIX), "{e:?}");
        // a flow-style view cannot be span-edited: refused, never guessed
        assert!(rebase("views: [{type: table, name: Main}]\n", &sort_op("Main", &[("a", false)])).is_err());
        // a property needing quotes reads back as the same id
        let out = text(rebase("views:\n  - type: table\n    name: Main\n", &sort_op("Main", &[("a: b", false)])));
        assert!(out.contains("property: \"a: b\""), "{out}");
        // lines inserted above a later view's filter only move its position
        let src3 = "views:\n  - type: table\n    name: Main\n  - type: table\n    name: Other\n    filters: 'x > 1'\n";
        let out3 = text(rebase(src3, &sort_op("Main", &[("x", false)])));
        assert!(out3.ends_with("    name: Other\n    filters: 'x > 1'\n"), "{out3}");
    }
}
