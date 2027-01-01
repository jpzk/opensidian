// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* bases::kanban — the Kanban view's columns (SPEC §2.7a, BASES-SEM-25/26/28,
   BASES-UI-49/51/53). Pure: built from a rendered grouped view
   (`query::Rendered::groups`), so the table output and the corpus goldens
   are untouched.

   Order (BASES-SEM-25, r5 1.15.0 KB1/KB6): without `groupOrder` the columns
   are the groups by `groupBy.direction` with the `None` column FIRST in ASC
   (stock KB1: `None`, `""`, `3`, `doing`, …) and the whole order reversed in
   DESC — which is exactly the table's DESC group order (None last there).
   With `groupOrder` (BASES-SEM-26): only the listed groups, in list order,
   `null` = None; a listed value without rows is an empty column; a value
   listed twice shows once. */

use super::query::{GroupKey, Rendered};
use super::schema::View;

/// one Kanban column
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    /// the group key as `groupOrder` writes it (None = the `None` column)
    pub key: Option<String>,
    /// header text (`None`, blank for `""`)
    pub label: String,
    /// typed JSON text of the column value (a card drop / column create writes it; `null` = None)
    pub value: String,
    /// the rows of the column in view-sort order (UI-50: no manual card order)
    pub rows: Vec<String>,
    /// index into `Rendered::groups` (None: a listed value without rows)
    pub group: Option<usize>,
}

/// what the body shows
#[derive(Clone, Debug, PartialEq)]
pub enum Board {
    /// no `groupBy`: `Add columns` / `Choose property` (UI-51); count = all rows
    NoGroupBy,
    /// `groupOrder: []` (or every listed key gone): `No columns` (UI-51)
    NoColumns,
    Columns(Vec<Column>),
}

/// what a card drop does for the view's `groupBy` property (SEM-27/28)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropKind {
    /// a note property: set the frontmatter key (remove it for `None`)
    SetKey,
    /// `file.folder`: move the file into the column's folder
    Move,
    /// a formula or another derived key (`file.*`, `this.*`): nothing is written
    None,
}

pub fn drop_kind(prop: &str) -> DropKind {
    if prop == "file.folder" {
        DropKind::Move
    } else if let Some(k) = prop.strip_prefix("note.") {
        if k.is_empty() { DropKind::None } else { DropKind::SetKey }
    } else if prop.contains('.') {
        DropKind::None
    } else if prop.is_empty() {
        DropKind::None
    } else {
        DropKind::SetKey
    }
}

fn key_of(g: &GroupKey) -> Option<String> {
    if g.null { None } else { Some(g.label.clone()) }
}

/// the Kanban board of `view` rendered as `r` (run_view of the same view)
pub fn board(view: &View, r: &Rendered) -> Board {
    let Some(gb) = &view.group_by else { return Board::NoGroupBy };
    let col = |i: usize, g: &GroupKey| Column { key: key_of(g), label: g.label.clone(), value: g.value.clone(), rows: g.rows.clone(), group: Some(i) };
    let cols: Vec<Column> = match &view.group_order {
        None => {
            let mut v: Vec<Column> = r.groups.iter().enumerate().map(|(i, g)| col(i, g)).collect();
            if !gb.desc {
                // the table puts None last in both directions; Kanban ASC puts it first
                if let Some(n) = v.iter().position(|c| c.key.is_none()) {
                    let c = v.remove(n);
                    v.insert(0, c);
                }
            }
            v
        }
        Some(list) => {
            let mut seen: Vec<&Option<String>> = Vec::new();
            let mut v = Vec::new();
            for k in list {
                if seen.contains(&k) {
                    continue;
                }
                seen.push(k);
                match r.groups.iter().enumerate().find(|(_, g)| key_of(g) == *k) {
                    Some((i, g)) => v.push(col(i, g)),
                    None => v.push(Column { key: k.clone(), label: k.clone().unwrap_or_else(|| "None".into()), value: k.as_deref().map_or_else(|| "null".to_string(), |s| serde_json::to_string(s).unwrap_or_default()), rows: Vec::new(), group: None }),
                }
            }
            v
        }
    };
    if cols.is_empty() && view.group_order.is_some() { Board::NoColumns } else { Board::Columns(cols) }
}

/// the toolbar count (UI-53): rows in visible columns only; all rows without groupBy
pub fn count(b: &Board, r: &Rendered) -> usize {
    match b {
        Board::NoGroupBy => r.count,
        Board::NoColumns => 0,
        Board::Columns(c) => c.iter().map(|c| c.rows.len()).sum(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bases::expr::value::DateStyle;
    use crate::bases::query::{run_view, FileTable, VaultFile};
    use crate::bases::schema::parse_base;

    /// the r5 KB fixture notes k01..k10 (SPEC §2.7a): status todo, todo,
    /// doing, done, done, missing, "", [todo, doing], Todo, 3 — in KB/a (k01-k04) and KB/b
    fn kb() -> FileTable {
        let st = ["status: todo", "status: todo", "status: doing", "status: done", "status: done", "", "status: \"\"", "status: [todo, doing]", "status: Todo", "status: 3"];
        let files: Vec<VaultFile> = st.iter().enumerate().map(|(i, s)| {
            let n = i + 1;
            let dir = if n <= 4 { "KB/a" } else { "KB/b" };
            let body = if s.is_empty() { format!("---\npriority: {n}\n---\n") } else { format!("---\n{s}\npriority: {n}\n---\n") };
            VaultFile { path: format!("{dir}/k{n:02}.md"), ctime_ms: 0.0, mtime_ms: 0.0, bytes: body.into_bytes() }
        }).collect();
        FileTable::new(&files, jiff::tz::TimeZone::UTC, 0.0)
    }

    fn heads(src: &str) -> (Vec<String>, usize) {
        let def = parse_base(src).unwrap();
        let r = run_view(&kb(), &def, 0, None, DateStyle::Iso).unwrap();
        let b = board(&def.views[0], &r);
        let n = count(&b, &r);
        let h = match &b {
            Board::NoGroupBy => vec!["<no groupBy>".into()],
            Board::NoColumns => vec!["<no columns>".into()],
            Board::Columns(c) => c.iter().map(|c| format!("{} {}", c.label, c.rows.len())).collect(),
        };
        (h, n)
    }

    fn base(view: &str) -> String {
        format!("filters:\n  and:\n    - file.inFolder(\"KB\")\nformulas:\n  pg: if(priority > 5, \"high\", \"low\")\nviews:\n  - type: kanban\n    name: K\n{view}    order:\n      - title\n      - file.name\n      - priority\n")
    }

    #[test]
    fn bases_kanban_columns_asc_none_first() {
        // KB1 (r5 1.15.0): None, "" (blank), 3, doing, … — case-sensitive, list = one column, number = own column
        let (h, n) = heads(&base("    groupBy:\n      property: status\n      direction: ASC\n"));
        assert_eq!(&h[..4], &["None 1", " 1", "3 1", "doing 1"]);
        assert!(h.contains(&"todo 2".to_string()) && h.contains(&"Todo 1".to_string()), "{h:?}");
        assert_eq!(h.iter().filter(|x| x.starts_with("todo") && x.contains("doing")).count(), 1, "list value is one column: {h:?}");
        assert_eq!((h.len(), n), (8, 10));
    }

    #[test]
    fn bases_kanban_columns_desc_reverses() {
        let (asc, _) = heads(&base("    groupBy:\n      property: status\n      direction: ASC\n"));
        let (desc, n) = heads(&base("    groupBy:\n      property: status\n      direction: DESC\n"));
        // None first in ASC, last in DESC; the value columns reversed (ties keep
        // file order in both directions, so compare without `todo`/`Todo`)
        assert_eq!((asc[0].as_str(), desc.last().map(String::as_str), n), ("None 1", Some("None 1"), 10));
        let strip = |v: &[String]| v.iter().filter(|x| !x.to_lowercase().starts_with("todo")).cloned().collect::<Vec<_>>();
        let mut r = strip(&asc);
        r.reverse();
        assert_eq!(strip(&desc), r);
        // KB6: formula DESC → low, high
        let (h, _) = heads(&base("    groupBy:\n      property: formula.pg\n      direction: DESC\n"));
        assert_eq!(h, ["low 5", "high 5"]);
    }

    #[test]
    /// BASES-SEM-26: groupOrder = only listed groups, in list order; null = the None column; a listed
    /// value without rows is an empty column (`blocked 0`).
    fn bases_kanban_group_order() {
        // KB2: only listed, in list order; count = visible rows (UI-53)
        assert_eq!(heads(&base("    groupBy:\n      property: status\n      direction: ASC\n    groupOrder:\n      - doing\n      - todo\n")), (vec!["doing 1".to_string(), "todo 2".into()], 3));
        // KB4: null = None, listed value without rows = empty column
        assert_eq!(heads(&base("    groupBy:\n      property: status\n      direction: ASC\n    groupOrder:\n      - null\n      - done\n      - blocked\n")), (vec!["None 1".to_string(), "done 2".into(), "blocked 0".into()], 3));
        // KB3: [] → No columns, 0 results; duplicates show once
        assert_eq!(heads(&base("    groupBy:\n      property: status\n      direction: ASC\n    groupOrder: []\n")), (vec!["<no columns>".to_string()], 0));
        assert_eq!(heads(&base("    groupBy:\n      property: status\n      direction: ASC\n    groupOrder:\n      - done\n      - done\n")), (vec!["done 2".to_string()], 2));
        // KB8: no groupBy → Add columns, count = all rows
        assert_eq!(heads(&base("")), (vec!["<no groupBy>".to_string()], 10));
    }

    #[test]
    fn bases_kanban_folder_columns() {
        // KB5: groupBy file.folder → one column per folder path
        assert_eq!(heads(&base("    groupBy:\n      property: file.folder\n      direction: ASC\n")).0, ["KB/a 4", "KB/b 6"]);
        assert_eq!(drop_kind("file.folder"), DropKind::Move);
        assert_eq!(drop_kind("note.status"), DropKind::SetKey);
        assert_eq!(drop_kind("status"), DropKind::SetKey);
        for p in ["formula.pg", "file.name", "file.mtime", "this.x"] { assert_eq!(drop_kind(p), DropKind::None, "{p}"); }
    }
}
