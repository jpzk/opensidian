// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* basescmd/edit.rs — the host side of Bases P3 (SPEC §4.3, §3 D-3, D-5, D-6,
   BASES-UI-13, BASES-SEM-31): the writes the toolbar makes.

   - `edit` (bases_edit): one UI action as JSON → `write::EditOp`, applied by
     the D-3 span writer to the CURRENT bytes of the file (read right before
     the write, never a copy the UI parsed earlier: an external write that
     landed meanwhile survives and the op is re-based on top of it, D-5). If
     the file changes between that read and the write, the op is computed
     again (bounded). Refused → the UI keeps the change in the open view
     only and shows the D-3 notice; Dropped (the view is gone) → nothing is
     written; an op that changes nothing writes 0 bytes. The write is
     vaultfs::write_atomic (O_NOFOLLOW, temp + rename).
   - `filter_rows` (bases_filter_rows): the filter editor's rows (filterui)
     of the All views and This view filters, with the operator menus.
   - `csv` (bases_csv): the view's result rows as CSV (Export CSV…, RFC 4180
     quoting) or TSV (Copy to clipboard: tab-separated, a tab / newline in a
     cell becomes a space). Group headings and summaries are not rows.
   - `new_plan` / `new_item` (bases_new_item, D-6): the folder is the one of
     the first `file.inFolder("X")` conjunct (All views filters first, then
     the view's), else the UI's default new-note folder; frontmatter is
     pre-filled only from equality conjuncts on note properties. Anything
     else pre-fills nothing: the note is 0 bytes (BASES-SEM-31). Nothing is
     created before the user confirmed a name (the popover calls new_item
     on Enter only; Escape calls nothing). O_EXCL: never an overwrite.

   No Tauri types in here (main.rs wraps these as commands). */

/* goal bases-p6: everything that is not vault IO (JSON ⇄ filter tree / EditOp, the edit step,
   the answers) lives in core bases::cmdedit, shared with crates/web (OPFS); re-exported here so
   callers and tests are unchanged. This file keeps the vaultfs reads / writes and the handles. */

#[cfg(test)]
use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{json, Value as J};

pub use opensidian_lib::bases::cmdedit::*;
use opensidian_lib::bases::expr::value::DateStyle;
use opensidian_lib::bases::query::{run_view, summary_previews};
use opensidian_lib::bases::write::{semantic, EditOp, V};
#[cfg(test)]
use opensidian_lib::bases::write::{Scope, ViewRef};
use crate::vaultfs;

/// the vault's property types (types.json, lowercase name → type name)
pub fn types_of(root: &Path) -> Types { Types(crate::props::types_in(root)) }

/* ---------- bases_edit ---------- */

fn handle_path(handle: u64) -> Result<super::Src, String> {
    super::lock().handles.get(&handle).map(|o| super::Src { rel: o.path.clone(), fence: o.fence }).ok_or_else(|| "base handle closed".to_string())
}

/// apply `ops` to the current bytes of `rel` and write the result (atomic)
pub fn write_ops(root: &Path, rel: &str, ops: &[EditOp]) -> Result<Outcome, String> {
    write_src(root, &super::Src { rel: rel.to_string(), fence: None }, ops)
}

/// apply `ops` to the base of `src` and write the file (atomic). A fence
/// source edits only that fence's inner lines (FMT-43, write::apply_fence):
/// the rest of the note stays byte-identical.
pub fn write_src(root: &Path, src: &super::Src, ops: &[EditOp]) -> Result<Outcome, String> {
    let (rel, p) = (src.rel.as_str(), Path::new(&src.rel));
    let max = if src.fence.is_some() { super::NOTE_MAX } else { super::BASE_MAX };
    for _ in 0..RETRIES {
        let before = vaultfs::read(root, p, max).map_err(|e| format!("Unable to read your base file: {e}"))?;
        let out = match edit_step(&before, src.fence, ops) {
            Step::Done(o) => return Ok(o),
            Step::Write(out) => out,
        };
        // read-before-write (D-5): the bytes we computed from must still be the file's
        let now = vaultfs::read(root, p, max).map_err(|e| format!("Unable to read your base file: {e}"))?;
        if now != before {
            continue;
        }
        vaultfs::write_atomic(root, p, out.as_bytes()).map_err(|e| vaultfs::plugin_err("write", rel, &e))?;
        return Ok(Outcome::Written(out.len()));
    }
    Err("the base keeps changing on disk; try again".into())
}

/// bases_edit(handle, op): `op` is one op object or a list of them (applied
/// in order, one write). Answers {bytesWritten, refused, dropped, error, def}
/// where def is the re-read definition (same shape as bases_open).
pub fn edit(root: &Path, handle: u64, op: &J) -> Result<J, String> {
    let src = handle_path(handle)?;
    let ops = decode_ops(op, &types_of(root))?;
    let o = write_src(root, &src, &ops)?;
    let def = super::open_at(root, src, Some(handle))?;
    Ok(edit_json(o, def))
}

/* ---------- bases_filter_rows ---------- */

fn current_doc(root: &Path, src: &super::Src) -> Result<V, String> {
    semantic(&src.read(root)?)
}

/// the filter editor's `</>` toggle (BASES-UI-11). Nothing is written.
pub fn filter_convert(root: &Path, item: &J) -> Result<J, String> {
    convert_item(item, &types_of(root))
}

/// the filter editor's model of the base's current bytes
pub fn filter_rows(root: &Path, handle: u64, index: usize) -> Result<J, String> {
    let rel = handle_path(handle)?;
    let doc = current_doc(root, &rel)?;
    Ok(filter_rows_json(&doc, index, &types_of(root)))
}

/* ---------- bases_csv ---------- */

/// bases_csv: the rows of the view as the query shows them (search applied)
pub fn csv(root: &Path, a: &super::Ask, tsv: bool) -> Result<J, String> {
    let q = super::query(root, &super::Ask { from: 0, to: 0, ..*a })?;
    if !q["error"].is_null() {
        return Err(q["error"]["banner"].as_str().unwrap_or("query failed").to_string());
    }
    let st = super::lock();
    let o = st.handles.get(&a.handle).ok_or("base handle closed")?;
    let (_, r, keep) = o.cache.as_ref().ok_or("no result")?;
    Ok(csv_json(r, keep, &o.path, &q["view"], tsv))
}

/* ---------- bases_view_conf ---------- */


/// bases_view_conf: what the toolbar menus show for the view `view` (None =
/// the first): the file's semantic tree (`doc`, raw JSON of the YAML: sort,
/// groupBy, groupOrder, order, limit, formulas…), the view index, every
/// property the pickers offer {id, name, type} (file.*, then the vault's
/// note keys, then formulas) and — when the view groups — its groups over
/// the filtered rows without groupOrder / limit {label, key, count}
/// (BASES-UI-55 Manual; key = the label, null for None). Reads only.
pub fn conf(root: &Path, handle: u64, view: Option<&str>, tz: &str, now_ms: f64) -> Result<J, String> {
    let rel = handle_path(handle)?;
    let doc = current_doc(root, &rel)?;
    let t = types_of(root);
    let (def, ix, keys, groups) = {
        let mut st = super::lock();
        let super::State { snaps, handles, gen: counter, .. } = &mut *st;
        if !snaps.contains_key(root) {
            if snaps.len() >= super::SNAPS_MAX {
                snaps.clear();
            }
            snaps.insert(root.to_path_buf(), super::Snapshot::default());
        }
        let snap = snaps.get_mut(root).unwrap();
        snap.refresh_if_moved(root, counter);   // menus open rarely: always the current vault
        let o = handles.get(&handle).ok_or("base handle closed")?;
        let def = match &o.def {
            Ok(d) => d.clone(),
            Err(e) => return Ok(json!({"error": {"banner": e.banner, "line": e.line, "col": e.col}})),
        };
        if def.views.is_empty() {
            return Ok(json!({"error": {"banner": "No views", "line": 1, "col": 1}}));
        }
        let ix = view.and_then(|n| def.views.iter().position(|v| v.name == n)).unwrap_or(0);
        let all = conf_all(&def, ix);
        let (keys, groups) = super::with_table(root, snap, tz, now_ms, |tb| {
            let groups = all.as_ref().and_then(|all| run_view(tb, all, ix, Some(&rel.rel), DateStyle::Locale).ok().map(|r| group_counts(&r)));
            (tb.prop_keys(), groups)
        });
        (def, ix, keys, groups)
    };
    Ok(conf_json(&doc, &def, ix, keys, groups, &t))
}

/// bases_summary_preview (BASES-FMT-38 / UI-19): the Summarize… list of
/// column `col` (as written in the view's `order`) of view `view` (None =
/// the first) with each applicable built-in's live value over the view's
/// rows: {items: [{name, value}], error}. Reads only.
pub fn summary_preview(root: &Path, handle: u64, view: Option<&str>, col: &str, tz: &str, now_ms: f64) -> Result<J, String> {
    let rel = handle_path(handle)?;
    let mut st = super::lock();
    let super::State { snaps, handles, gen: counter, .. } = &mut *st;
    if !snaps.contains_key(root) {
        if snaps.len() >= super::SNAPS_MAX {
            snaps.clear();
        }
        snaps.insert(root.to_path_buf(), super::Snapshot::default());
    }
    let snap = snaps.get_mut(root).unwrap();
    snap.refresh_if_moved(root, counter);
    let o = handles.get(&handle).ok_or("base handle closed")?;
    let def = match &o.def {
        Ok(d) => d.clone(),
        Err(e) => return Ok(json!({"items": [], "error": e.banner})),
    };
    let ix = view.and_then(|n| def.views.iter().position(|v| v.name == n)).unwrap_or(0);
    let r = super::with_table(root, snap, tz, now_ms, |tb| summary_previews(tb, &def, ix, Some(&rel.rel), col));
    Ok(summary_json(r))
}

/* ---------- D-6 new item ---------- */

/// bases_new_item without `name`: the popover's plan {folder, content};
/// with `name`: create `<folder>/<name>.md` (O_EXCL) and answer {path}.
/// `fallback` = the default new-note folder (used without a file.inFolder conjunct).
pub fn new_item(root: &Path, handle: u64, index: usize, name: Option<&str>, fallback: &str) -> Result<J, String> {
    let rel = handle_path(handle)?;
    let doc = current_doc(root, &rel)?;
    let (dir, content) = new_plan(&doc, index, &types_of(root), fallback)?;
    let Some(name) = name else { return Ok(json!({"folder": dir, "content": content})) };
    let p = new_path(&dir, name)?;
    let v = vaultfs::Vault::open(root).map_err(|e| e.to_string())?;
    let mut f = v.create_new(Path::new(&p), true).map_err(|e| vaultfs::plugin_err("create", &p, &e))?;
    use std::io::Write;
    f.write_all(content.as_bytes()).map_err(|e| vaultfs::plugin_err("write", &p, &e))?;
    Ok(json!({"path": p, "bytes": content.len()}))
}

#[cfg(test)]
mod tests;
