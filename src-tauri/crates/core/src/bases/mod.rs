// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* bases — the Bases core engine (P1): .base YAML parser, schema, expression
   language, query engine, html sanitiser (SPEC §4.2).

   SELF-CONTAINED: this module tree uses NO Tauri APIs and NO file-system,
   network or child-process APIs of std (the P1 acceptance greps the tree for
   them), so P6 can
   `git mv` it into the shared core crate for the web/wasm build unchanged.
   Vault data comes in through in-memory types only. */

pub mod cmd;
pub mod cmdedit;
pub mod collate;
pub mod corpus;
pub mod expr;
pub mod filterui;
pub mod html;
pub mod jsnum;
pub mod kanban;
pub mod query;
pub mod re;
pub mod rebase;
pub mod schema;
pub mod time;
pub mod write;
pub mod yaml;

#[cfg(test)]
mod tests {
    /// P6: the engine moved here from src-tauri/src/bases so crates/web reuses it; it must stay
    /// IO-free and clock-free (tz + now come in as parameters — Intl on web, the OS on desktop).
    /// Every production line under crates/core/src/bases (recursively, up to its #[cfg(test)]
    /// module; test-only module files skipped) is scanned for filesystem / clock / network calls.
    #[test]
    fn bases_engine_is_io_free() {
        fn walk(d: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() { walk(&p, out) } else if p.extension().is_some_and(|x| x == "rs") { out.push(p) }
            }
        }
        let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/bases"));
        let mut files = Vec::new();
        walk(root, &mut files);
        let names: Vec<String> = files.iter().map(|p| p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/")).collect();
        for pin in ["mod.rs", "query.rs", "write.rs", "rebase.rs", "time.rs", "expr/eval.rs"] {
            assert!(names.iter().any(|n| n == pin), "{pin} not scanned: {names:?}");
        }
        let bad_tok = ["std::fs", "fs::", "File::", "std::net", "std::env", "std::process", "::now()", "SystemTime", "Instant"];
        let mut bad = Vec::new();
        for (p, n) in files.iter().zip(&names) {
            if n.ends_with("tests.rs") { continue }
            let text = std::fs::read_to_string(p).unwrap();
            let prod = text.split("#[cfg(test)]").next().unwrap();
            for (i, l) in prod.lines().enumerate() {
                let t = l.trim_start();
                if t.starts_with("//") || t.starts_with('*') || t.starts_with("/*") { continue }
                if let Some(k) = bad_tok.iter().find(|k| l.contains(**k)) { bad.push(format!("{n}:{}: {k}", i + 1)) }
            }
        }
        assert!(files.len() >= 18, "scanned {} files", files.len());
        assert!(bad.is_empty(), "IO / clock in the bases engine: {bad:?}");
    }

    #[test]
    fn bases_jiff_bundled_tz() {
        let tz = jiff::tz::TimeZone::get("Europe/Berlin").expect("bundled tzdb");
        let ts: jiff::Timestamp = "2024-03-31T00:30:00Z".parse().unwrap();
        let z = ts.to_zoned(tz);
        assert_eq!(z.offset().seconds(), 3600);
    }

    // D-8 (SPEC §3): stock parser/evaluator accidents are NOT reproduced.
    // Inputs are the corpus cases named by D-8 (unified ids 1038 1039 1184
    // 1191 1196 1233-1236 1246), embedded at compile time; the rows are the
    // Fx fixture notes. Each assertion states OUR behaviour from D-8 "Ours".
    use super::expr::value::DateStyle;
    use super::query::{count_text, run_view, to_tsv, FileTable, VaultFile};
    use super::schema::parse_base;

    macro_rules! case { ($id:literal) => { include_str!(concat!("../../../../tests/bases_corpus/cases/", $id, ".base")) }; }
    macro_rules! fx { ($n:literal) => { (concat!("Fx/", $n, ".md"), &include_bytes!(concat!("../../../../tests/bases_corpus/vault/Fx/", $n, ".md"))[..]) }; }

    fn fx_table() -> FileTable {
        let files: Vec<VaultFile> = [fx!("fx01"), fx!("fx02"), fx!("fx03"), fx!("fx04"), fx!("fx05"), fx!("fx06"), fx!("fx07"), fx!("fx08"), fx!("fx09"), fx!("fx10")]
            .iter().map(|(p, b)| VaultFile { path: p.to_string(), ctime_ms: 0.0, mtime_ms: 0.0, bytes: b.to_vec() }).collect();
        let mut t = FileTable::new(&files, jiff::tz::TimeZone::UTC, 1_797_622_253_966.0);
        t.set_types([("ok", "checkbox"), ("lst", "text")].into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect());
        t
    }

    fn run(src: &str) -> (Vec<String>, usize) {
        let def = parse_base(src).unwrap_or_else(|e| panic!("unexpected banner {:?}", e.banner));
        let r = run_view(&fx_table(), &def, 0, None, DateStyle::Iso).expect("view runs");
        (to_tsv(&r), r.count)
    }

    fn col(tsv: &[String], name: &str) -> String {
        let h: Vec<&str> = tsv[0].split('\t').collect();
        let i = h.iter().position(|c| *c == name).unwrap_or_else(|| panic!("no column {name} in {h:?}"));
        tsv[1].split('\t').nth(i).unwrap_or("").to_string()
    }

    #[test]
    fn bases_stock_accidents() {
        // FZ list literal of 5000 numbers / 1..1000: evaluated in full (stock: empty cell)
        let (t, _) = run(case!("1038"));
        assert_eq!([col(&t, "f06835"), col(&t, "f06836"), col(&t, "f06837"), col(&t, "f06838")], ["5000", "0 1 2 3 4 5 6", "714", "29994"]);
        let (t, _) = run(case!("1039"));
        assert_eq!(col(&t, "g04421"), "1000");
        // CRLF: normalised before parsing, the last `order` column survives (stock loses it)
        let (t, n) = run(case!("1184"));
        assert_eq!((t[0].as_str(), t[1].as_str(), n), ("file name\tdbl", "fx01\t20", 1));
        // comment-only document: explicit null-document banner (stock: a TypeError text)
        let e = parse_base(case!("1191")).unwrap_err();
        assert!(e.banner.starts_with("Unable to parse your base file:") && e.banner.contains("base file is empty (null document)"), "{}", e.banner);
        // top-level list: invalid-format banner (stock: index keys "0": a and a table)
        let e = parse_base(case!("1196")).unwrap_err();
        assert!(e.banner.contains("Query is an invalid format. It should be a YAML object."), "{}", e.banner);
        // limit 0 / -1 / 0.5 / ten: no limit (stock: `0.5 results` for 0.5)
        for src in [case!("1233"), case!("1234"), case!("1235"), case!("1236")] {
            let def = parse_base(src).unwrap();
            assert_eq!(def.views[0].limit, None);
            let (t, n) = run(src);
            assert_eq!((count_text(n).as_str(), t.len()), ("1 result", 2));
        }
        // flow nesting 2000: explicit depth-cap banner with a position inside the input
        // (stock: `Maximum call stack size exceeded`)
        let src = case!("1246");
        let e = parse_base(src).unwrap_err();
        assert!(e.banner.contains("Maximum nesting depth 256 exceeded"), "{}", e.banner);
        let line = src.split('\n').nth(e.line as usize - 1).expect("line inside input");
        assert!(e.col as usize >= 1 && e.col as usize <= line.chars().count() + 1);
    }
}
