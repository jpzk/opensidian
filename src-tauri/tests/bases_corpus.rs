// SPDX-License-Identifier: GPL-3.0-or-later
//! Bases P1 conformance corpus (SPEC §6.1/§6.1a): one #[test] per case of
//! tests/bases_corpus/INDEX.tsv, compared against the `golden` column. The corpus
//! is our own black-box observation of the reference app (inputs + rendered
//! outputs), copied and scrubbed by tests/bases_sync_corpus.sh; SOURCE pins
//! the copy (source commit + sha256 of every file) and `bases_src_sha256_list`
//! recomputes it, so a hand-edited or stale corpus fails the suite.

use std::path::PathBuf;

fn corpus() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/bases_corpus") }

fn sha256_hex(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// SOURCE lists every corpus file exactly once with its sha256, and nothing
/// else lives in the corpus tree (besides SOURCE; vault/ + vault.times are listed too).
#[test]
fn bases_src_sha256_list() {
    let root = corpus();
    let src = std::fs::read_to_string(root.join("SOURCE")).unwrap();
    assert!(src.lines().any(|l| l.starts_with("source-commit: ") && l.split_whitespace().any(|w| w.len() == 40 && w.bytes().all(|c| c.is_ascii_hexdigit()))),
        "SOURCE names the source commit");
    let mut listed = Vec::new();
    for l in src.lines().filter(|l| !l.starts_with('#') && !l.starts_with("source-commit: ") && !l.is_empty()) {
        let (sum, path) = l.split_once("  ").expect("sha256sum line");
        let got = sha256_hex(&std::fs::read(root.join(path)).unwrap_or_else(|e| panic!("{path}: {e}")));
        assert_eq!(got, sum, "sha256 of {path} differs from SOURCE");
        listed.push(path.to_string());
    }
    let mut on_disk: Vec<String> = Vec::new();
    fn walk(root: &std::path::Path, rel: &str, out: &mut Vec<String>) {
        for e in std::fs::read_dir(root.join(rel)).unwrap() {
            let e = e.unwrap();
            let p = format!("{rel}/{}", e.file_name().to_string_lossy());
            if e.file_type().unwrap().is_dir() { walk(root, &p, out) } else { out.push(p) }
        }
    }
    walk(&root, "cases", &mut on_disk);
    walk(&root, "vault", &mut on_disk);
    on_disk.push("INDEX.tsv".into());
    on_disk.push("DIFF-1.15.0.tsv".into());
    on_disk.push("vault.times".into());
    on_disk.sort();
    listed.sort();
    assert_eq!(listed, on_disk, "SOURCE lists exactly the corpus files");
    assert!(listed.len() > 1200, "corpus present ({} files)", listed.len());
}

// ------------------------------------------------------------------ runner
//
// The runner (SPEC §6.1 / §6.1a contract) lives in the engine:
// opensidian_core::bases::corpus, IO-free, so the web build runs the SAME code
// in the browser (debug-only `bases_selftest`, SPEC §5 P6). This file only
// feeds it the corpus from disk.

use opensidian_lib::bases::corpus;

fn src(p: &str) -> Option<Vec<u8>> { std::fs::read(corpus().join(p)).ok() }

fn run_case(id: &str) -> Result<(), String> { corpus::run_case(&src, id) }

fn check(id: &str) {
    if let Err(d) = run_case(id) { panic!("corpus case {id}:\n{d}"); }
}

macro_rules! case { ($f:ident, $id:literal) => { #[test] fn $f() { check($id) } }; }
macro_rules! waived { ($f:ident, $id:literal, $why:literal) => { #[test] #[ignore = $why] fn $f() { check($id) } }; }
include!("bases_corpus/cases.in");

/// Case 181 under Europe/Berlin (SPEC §6.1 rule 2; 1.13.7 golden, flagged
/// in §6.1 v2 as lacking 1.15.0 evidence): DST gap moves 01:30 + 1h to 03:30,
/// day spans 23 h / 25 h. Named outside the `bases_corpus` filter so the
/// corpus count stays one test per INDEX row.
#[test]
fn bases_dst_181_berlin() {
    if let Err(d) = corpus::run_case_as(&src, "0181", true) { panic!("corpus case 0181 (Europe/Berlin):\n{d}"); }
}

/// Development report over the whole corpus (not part of the 383): prints
/// every failing case with its diff and a total. Run with
/// `cargo test --test bases_corpus bases_conf_report -- --ignored --nocapture`.
#[test]
#[ignore = "dev report"]
fn bases_conf_report() {
    let (n, bad) = corpus::selftest(&src, "");
    for (id, d) in &bad { println!("=== FAIL {id}\n{d}"); }
    println!("REPORT ok={} fail={} : {}", n - bad.len(), bad.len(), bad.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>().join(" "));
}
