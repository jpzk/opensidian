// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* bases/cmd.rs — the host-neutral half of the Bases commands (goal bases-p6): path rules,
   the bases_open / bases_query JSON (cell models, D-1 image gating, the window), the search
   fold, and the parsed FileTable of a vault snapshot. Moved verbatim out of the desktop's
   basescmd.rs so the desktop (std fs + watcher) and crates/web (OPFS) answer the UI with ONE
   implementation; each host only reads / writes bytes and keeps its handle table.
   No IO, no clock (bases::tests::bases_engine_is_io_free). */
use serde_json::{json, Value as J};

use super::query::{count_text, Cell, Cover, FileTable, Line, Rendered, VaultFile};
use super::schema::{BaseDef, BaseError};
/// per-note read cap: SEM-42 asks for a 1 MB / 5000-key frontmatter to parse
pub const NOTE_MAX: u64 = 8 << 20;
/// a `.base` larger than this is refused with a banner
pub const BASE_MAX: u64 = 4 << 20;
/// dataset bound (the walk stops adding rows past this many files)
pub const FILES_MAX: usize = 200_000;
/// window bound per query (the UI asks for ≤ ~45 + overscan)
pub const WINDOW_MAX: usize = 1000;

pub fn is_md(p: &str) -> bool {
    p.rsplit_once('.').map(|(_, e)| e.eq_ignore_ascii_case("md")).unwrap_or(false)
}

/// vault path of a `.base` (relative, '/'-separated, no `..`, no dot segment)
pub fn base_rel(path: &str) -> Result<&str, String> {
    let p = path.trim_start_matches('/');
    if p.is_empty() || p.split('/').any(|s| s.is_empty() || s == "." || s == ".." || s.starts_with('.')) {
        return Err(format!("not a vault path: {path}"));
    }
    if !p.to_ascii_lowercase().ends_with(".base") {
        return Err(format!("not a .base file: {path}"));
    }
    Ok(p)
}

pub fn def_json(path: &str, def: &Result<BaseDef, BaseError>) -> J {
    match def {
        Ok(d) => json!({
            "path": path,
            "views": d.views.iter().map(|v| json!({"name": v.name, "type": v.kind})).collect::<Vec<_>>(),
            "notices": d.notices,
            "error": J::Null,
        }),
        Err(e) => json!({
            "path": path,
            "views": [],
            "notices": [],
            "error": {"banner": e.banner, "line": e.line, "col": e.col},
        }),
    }
}

/// vault path of a note (relative, '/'-separated, no `..`, no dot segment)
pub fn md_rel(path: &str) -> Result<&str, String> {
    let p = path.trim_start_matches('/');
    if p.is_empty() || p.contains(['\\', '\0']) || p.split('/').any(|s| s.is_empty() || s == "." || s == ".." || s.starts_with('.')) {
        return Err(format!("not a vault path: {path}"));
    }
    if !is_md(p) {
        return Err(format!("not a note: {path}"));
    }
    Ok(p)
}


/// BASES-UI-14 [1.15.0]: search matching folds case AND diacritics on both
/// sides — lower-case, then NFD with the combining marks stripped. No
/// normalisation crate: precomposed Latin letters (Latin-1 Supplement +
/// Latin Extended-A, whose canonical decomposition is base letter + marks)
/// map to their base letter and combining marks (U+0300..U+036F) drop;
/// letters without a decomposition (ø, æ, ß, đ, ł) stay as they are, as NFD
/// leaves them.
pub fn search_fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.to_lowercase().chars() {
        if ('\u{300}'..='\u{36f}').contains(&c) {
            continue;
        }
        out.push(fold_char(c));
    }
    out
}

pub fn fold_char(c: char) -> char {
    match c {
        'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ď' => 'd',
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ĥ' => 'h',
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' => 'i',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ĺ' | 'ļ' | 'ľ' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ò'..='ö' | 'ō' | 'ŏ' | 'ő' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' => 's',
        'ţ' | 'ť' => 't',
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
        'ŵ' => 'w',
        'ý' | 'ÿ' | 'ŷ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        _ => c,
    }
}

/// indexes into `r.lines` of the lines a search keeps: data rows whose
/// cells contain the needle (case- and diacritic-insensitive), the group headings that
/// still have a kept row, and summary lines. Empty needle = every line.
pub fn search_lines(r: &Rendered, needle: &str) -> Vec<usize> {
    let n = search_fold(needle.trim());
    if n.is_empty() {
        return (0..r.lines.len()).collect();
    }
    let mut out = Vec::new();
    let mut pending_group: Option<usize> = None;
    for (i, l) in r.lines.iter().enumerate() {
        match l {
            Line::Group(_) => pending_group = Some(i),
            Line::Summary(_) => {}
            Line::Row(_, cells) => {
                if cells.iter().any(|c| search_fold(c).contains(&n)) {
                    if let Some(g) = pending_group.take() {
                        out.push(g);
                    }
                    out.push(i);
                }
            }
        }
    }
    out
}

/// cell model JSON. D-1: an image cell carries a loadable source ONLY when it
/// is an http(s) URL and the vault's remote grant + remote media are on
/// (`remote_ok`), or a vault-relative path that stays inside the vault (the UI
/// resolves it through the vault image resolver). Everything else is the
/// placeholder: `blocked` = "remote" | "scheme" | "outside", no source at all.
pub fn cell_json(text: &str, k: Option<&Cell>, remote_ok: bool) -> J {
    match k {
        None | Some(Cell::Text) => json!({"t": "text", "v": text}),
        Some(Cell::Check(b)) => json!({"t": "check", "v": text, "on": b}),
        Some(Cell::Chips(c)) => json!({"t": "chips", "v": text, "chips": c}),
        Some(Cell::Link(p)) => json!({"t": "link", "v": text, "path": p}),
        Some(Cell::Img(src)) => match img_source(src) {
            Img::Web if remote_ok => json!({"t": "img", "v": text, "src": src.trim()}),
            Img::Web => json!({"t": "img", "v": text, "blocked": "remote"}),
            Img::Scheme => json!({"t": "img", "v": text, "blocked": "scheme"}),
            Img::Outside => json!({"t": "img", "v": text, "blocked": "outside"}),
            Img::Vault(p) => json!({"t": "img", "v": text, "path": p}),
        },
        Some(Cell::Err) => json!({"t": "err", "v": text}),
    }
}

#[derive(Debug, PartialEq)]
pub enum Img {
    /// http(s) or protocol-relative: a remote load (D-1)
    Web,
    /// any other scheme (file:, data:, javascript:, …): never loaded
    Scheme,
    /// a path escaping the vault or naming a hidden/config path: never loaded
    Outside,
    /// a vault-relative path
    Vault(String),
}

pub fn img_source(src: &str) -> Img {
    let s = src.trim();
    let low = s.to_ascii_lowercase();
    if low.starts_with("//") || low.starts_with("http://") || low.starts_with("https://") {
        return Img::Web;
    }
    if is_remote(s) || low.starts_with("data:") || low.starts_with("blob:") || low.starts_with("app:") {
        return Img::Scheme;
    }
    let p = s.trim_start_matches('/');
    if p.is_empty() || s.contains('\\') || s.contains('\0') || (s.len() > 1 && s.as_bytes()[1] == b':') || p.split('/').any(|seg| seg == ".." || seg == "." || seg.starts_with('.')) {
        return Img::Outside;
    }
    Img::Vault(p.to_string())
}

/// an image source that would leave the machine (D-1): anything with a
/// scheme other than a vault-local one, or protocol-relative `//host`
pub fn is_remote(src: &str) -> bool {
    let s = src.trim().to_ascii_lowercase();
    if s.starts_with("//") {
        return true;
    }
    match s.split_once(':') {
        Some((scheme, _)) => scheme.len() > 1 && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) && !matches!(scheme, "app" | "data" | "blob"),
        None => false,
    }
}

/// a card cover (BASES-UI-27) as the UI draws it: {k: "img", path} (vault
/// image, resolved by the UI's vault image resolver), {k: "img", src} (remote,
/// only with the D-1 grant), {k: "color", v}, {k: "none"} (blank placeholder)
/// or {k: "blocked", blocked} (remote before consent / other scheme / outside:
/// the placeholder, no source at all, so nothing can load).
pub fn cover_json(c: &Cover, remote_ok: bool) -> J {
    match c {
        Cover::None => json!({"k": "none"}),
        Cover::Color(v) => json!({"k": "color", "v": v}),
        Cover::Vault(p) => json!({"k": "img", "path": p}),
        Cover::Src(s) => match img_source(s) {
            Img::Web if remote_ok => json!({"k": "img", "src": s.trim()}),
            Img::Web => json!({"k": "blocked", "blocked": "remote"}),
            Img::Scheme => json!({"k": "blocked", "blocked": "scheme"}),
            Img::Outside => json!({"k": "blocked", "blocked": "outside"}),
            // a vault-looking source the vault did not resolve to an image
            Img::Vault(_) => json!({"k": "none"}),
        },
    }
}

/// the cards / list settings of a view with the stock defaults filled in
/// (BASES-UI-25: card size 200, cover, ratio 1; UI-30: bullet, no indent, ", ");
/// `image` = the property id as written-normalised, null when unset
pub fn layout_json(view: &super::schema::View) -> J {
    let l = &view.layout;
    json!({
        "image": l.image,
        "imageFit": l.image_fit.as_deref().unwrap_or("cover"),
        "imageAspectRatio": l.image_aspect_ratio.unwrap_or(1.0),
        "cardSize": l.card_size.unwrap_or(200.0),
        "markers": l.markers.as_deref().unwrap_or("bullet"),
        "indentProperties": l.indent_properties.unwrap_or(false),
        "separator": l.separator.as_deref().unwrap_or(", "),
    })
}

/// the JSON window of a rendered view
pub fn window_json(r: &Rendered, keep: &[usize], def: &BaseDef, view_ix: usize, from: usize, to: usize, remote_ok: bool) -> J {
    let view = &def.views[view_ix];
    // a trailing summary line over all rows is the table footer, not a row
    let (body, footer) = match keep.last().map(|&i| &r.lines[i]) {
        Some(Line::Summary(c)) if !keep.is_empty() && search_is_footer(r, keep) => (&keep[..keep.len() - 1], Some(c.clone())),
        _ => (keep, None),
    };
    let total = body.len();
    let from = from.min(total);
    let to = to.clamp(from, total).min(from + WINDOW_MAX);
    let lines: Vec<J> = body[from..to].iter().map(|&i| match &r.lines[i] {
        Line::Group(g) => json!({"k": "group", "text": g}),
        Line::Summary(c) => json!({"k": "sum", "cells": c}),
        Line::Row(p, cells) => {
            let kinds = r.kinds.get(p);
            let mut row = json!({"k": "row", "path": p, "cells": cells.iter().enumerate().map(|(ci, t)| cell_json(t, kinds.and_then(|k| k.get(ci)), remote_ok)).collect::<Vec<_>>()});
            if let Some(c) = r.covers.get(p) {
                row["cover"] = cover_json(c, remote_ok);
            }
            row
        }
    }).collect();
    let widths: Vec<J> = r.columns.iter().map(|c| match view.column_size.iter().find(|(k, _)| k == c) {
        Some((_, px)) => json!(px),
        None => J::Null,
    }).collect();
    let rows = body.iter().filter(|&&i| matches!(r.lines[i], Line::Row(..))).count();
    // cards / list (goal bases-p5): the positions of the non-row lines (group headings "g", group
    // summaries "s") of the WHOLE result, so the page lays the virtual flow out without fetching
    // every line (O(groups)); the table has fixed-height lines and needs none
    let marks: Vec<J> = if view.kind == "table" { Vec::new() } else {
        body.iter().enumerate().filter_map(|(ix, &i)| match &r.lines[i] {
            Line::Group(_) => Some(json!([ix, "g"])),
            Line::Summary(_) => Some(json!([ix, "s"])),
            Line::Row(..) => None,
        }).collect()
    };
    json!({
        "marks": marks,
        "count": rows,
        "countText": count_text(rows),
        "headers": r.headers,
        "columns": r.columns,
        "formula": r.columns.iter().map(|c| c.starts_with("formula.")).collect::<Vec<_>>(),
        "widths": widths,
        "total": total,
        "from": from,
        "lines": lines,
        "footer": footer,
        "layout": layout_json(view),
    })
}

/// the last kept line is the all-rows footer when the unfiltered result ends
/// with a summary line (run_view appends the footer last in both layouts)
pub fn search_is_footer(r: &Rendered, keep: &[usize]) -> bool {
    matches!(r.lines.last(), Some(Line::Summary(_))) && keep.last() == Some(&(r.lines.len() - 1))
}


/* ---------- shared by both hosts (goal bases-p6) ---------- */

/// one file of a vault snapshot as a host holds it: md notes with their bytes, every other
/// file stat-only (`bytes` None, `size` from the stat)
#[derive(Clone, Debug, PartialEq)]
pub struct SnapFile {
    pub size: u64,
    pub mtime: i64,
    pub ctime: i64,
    pub bytes: Option<Vec<u8>>,
}

/// the parsed table of a snapshot (path -> file), the vault's property types and the zone
pub fn file_table<'a>(files: impl Iterator<Item = (&'a String, &'a SnapFile)> + Clone, types: std::collections::HashMap<String, String>, tz: jiff::tz::TimeZone, now_ms: f64) -> FileTable {
    let vf: Vec<VaultFile> = files.clone().map(|(p, e)| VaultFile {
        path: p.clone(),
        ctime_ms: e.ctime as f64,
        mtime_ms: e.mtime as f64,
        bytes: e.bytes.clone().unwrap_or_default(),
    }).collect();
    let mut t = FileTable::new(&vf, tz, now_ms);
    for (p, e) in files {
        if e.bytes.is_none() {
            t.set_size(p, e.size as f64);
        }
    }
    t.set_types(types);
    t
}

/// an IANA zone name (the UI's Intl zone) -> the zone; unknown -> UTC
pub fn zone(tz: &str) -> jiff::tz::TimeZone {
    jiff::tz::TimeZone::get(tz).unwrap_or(jiff::tz::TimeZone::UTC)
}

/// a handle's base source out of the bytes of its file: the whole `.base`, or the inner lines
/// of the note's `nth` ```base fence
pub fn src_text(bytes: &[u8], fence: Option<usize>) -> Result<String, String> {
    let s = String::from_utf8_lossy(bytes);
    match fence {
        None => Ok(s.into_owned()),
        Some(n) => super::write::fence_src(&s, n).ok_or_else(|| format!("base block {n} not found")),
    }
}

/// BASES-UI-58: the asked view's index; a missing name falls back to the first view (and is
/// reported as `missing`)
pub fn view_pick(def: &BaseDef, view: Option<&str>) -> (usize, Option<String>) {
    match view {
        None | Some("") => (0, None),
        Some(n) => match def.views.iter().position(|v| v.name == n) {
            Some(i) => (i, None),
            None => (0, Some(n.to_string())),
        },
    }
}

/// the error answer of a query whose definition does not parse / has no view
pub fn def_error(def: &Result<BaseDef, BaseError>) -> Option<J> {
    match def {
        Err(e) => Some(json!({"error": {"banner": e.banner, "line": e.line, "col": e.col}})),
        Ok(d) if d.views.is_empty() => Some(json!({"error": {"banner": "No views", "line": 1, "col": 1}})),
        Ok(_) => None,
    }
}

/// a run_view failure as the query answer
pub fn run_error(def: &BaseDef, view_ix: usize, missing: &Option<String>, banner: &str) -> J {
    json!({"error": {"banner": banner, "line": 1, "col": 1}, "view": def.views[view_ix].name, "viewIx": view_ix, "missing": missing})
}

/// bases_query's answer: the window plus the view fields and the snapshot generation
#[allow(clippy::too_many_arguments)]
pub fn query_json(r: &Rendered, keep: &[usize], def: &BaseDef, view_ix: usize, from: usize, to: usize, remote_ok: bool, missing: &Option<String>, gen: u64) -> J {
    let mut j = window_json(r, keep, def, view_ix, from, to, remote_ok);
    j["view"] = json!(def.views[view_ix].name);
    j["viewIx"] = json!(view_ix);
    j["viewType"] = json!(def.views[view_ix].kind);
    j["sorts"] = json!(def.views[view_ix].sort.len());   // the Sort badge (UI-7)
    j["missing"] = json!(missing);
    j["gen"] = json!(gen);
    j["error"] = J::Null;
    if def.views[view_ix].kind == "kanban" {
        let (k, n) = kanban_json(r, keep, &def.views[view_ix], remote_ok);
        // BASES-UI-53: the count is the rows in VISIBLE columns (all rows without groupBy)
        j["count"] = json!(n);
        j["countText"] = json!(count_text(n));
        j["kanban"] = k;
    }
    j
}

/// cards shown per column; the rest is counted (`more`) — a board is not virtualised
pub const KANBAN_CARDS_MAX: usize = 500;

/// the Kanban board of the cached result (goal bases-p5a, SPEC §2.7a): built by
/// bases::kanban from `Rendered::groups`, restricted to the rows the search keeps.
/// `drop` = what a card drop does (BASES-SEM-27/28): "set" the frontmatter `key`
/// (remove it for the None column), "move" the file (file.folder), "none" (derived key).
pub fn kanban_json(r: &Rendered, keep: &[usize], view: &super::schema::View, remote_ok: bool) -> (J, usize) {
    use super::kanban::{self, Board, DropKind};
    use std::collections::HashMap;
    let mut rows: HashMap<&str, &Vec<String>> = HashMap::new();
    for &i in keep {
        if let Some(Line::Row(p, c)) = r.lines.get(i) {
            rows.insert(p.as_str(), c);
        }
    }
    let card = |p: &str| -> Option<J> {
        let c = rows.get(p)?;
        let kinds = r.kinds.get(p);
        Some(json!({"path": p, "cells": c.iter().enumerate().map(|(ci, t)| cell_json(t, kinds.and_then(|k| k.get(ci)), remote_ok)).collect::<Vec<_>>()}))
    };
    let prop = view.group_by.as_ref().map(|g| g.property.clone());
    let kind = prop.as_deref().map(kanban::drop_kind).unwrap_or(DropKind::None);
    let drop = match kind { DropKind::SetKey => "set", DropKind::Move => "move", DropKind::None => "none" };
    let key = prop.as_deref().filter(|_| kind == DropKind::SetKey).map(|p| p.strip_prefix("note.").unwrap_or(p).to_string());
    let b = kanban::board(view, r);
    let (state, cols, n) = match &b {
        Board::NoGroupBy => ("nogroupby", Vec::new(), rows.len()),
        Board::NoColumns => ("nocolumns", Vec::new(), 0),
        Board::Columns(cs) => {
            let mut n = 0;
            let cols: Vec<J> = cs.iter().map(|c| {
                let cards: Vec<J> = c.rows.iter().filter_map(|p| card(p)).collect();
                n += cards.len();
                let total = cards.len();
                let cards: Vec<J> = cards.into_iter().take(KANBAN_CARDS_MAX).collect();
                json!({
                    "key": c.key,
                    "label": c.label,
                    "value": serde_json::from_str::<J>(&c.value).unwrap_or(J::Null),
                    "count": total,
                    "more": total - cards.len(),
                    "cards": cards,
                })
            }).collect();
            ("columns", cols, n)
        }
    };
    (json!({"state": state, "prop": prop, "key": key, "drop": drop, "columns": cols}), n)
}



#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn src_text_whole_and_fence() {
        assert_eq!(src_text(b"views: []\n", None).unwrap(), "views: []\n");
        let md = "# n\n\n```base\nviews:\n  - type: table\n```\n";
        assert_eq!(src_text(md.as_bytes(), Some(0)).unwrap(), "views:\n  - type: table\n");
        assert!(src_text(md.as_bytes(), Some(1)).is_err());
    }

    #[test]
    fn view_pick_falls_back() {
        let def = super::super::schema::parse_base("views:\n  - type: table\n    name: A\n  - type: cards\n    name: B\n").unwrap();
        assert_eq!(view_pick(&def, Some("B")), (1, None));
        assert_eq!(view_pick(&def, None), (0, None));
        assert_eq!(view_pick(&def, Some("Z")), (0, Some("Z".into())));
    }
}
