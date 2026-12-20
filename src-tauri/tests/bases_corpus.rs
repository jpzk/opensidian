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
// Runner contract (SPEC §6.1 / §6.1a), as implemented here:
// - vault = tests/bases_corpus/vault + vault.times (ctime/mtime sidecar), the
//   case's .base placed at its observed path (`_fmt/corpus/NNN.base` for fmt
//   cases, `_fz/NNN.base` for fzx cases); fzu case 2105 builds its own vault
//   from its .meta `notes:` line.
// - clock = the corpus ENV `probed:` instant, zone = .meta `tz:` (else UTC).
// - the first view is evaluated; every cell rendered to TSV text and compared
//   to the INDEX `golden` file (header \x01 markers stripped). Only the
//   columns present in the golden are compared. When the .meta count exceeds
//   the rows the golden shows (the observed viewport), the golden rows must be
//   a prefix of ours.
// - .expected.err cases: C-1 — banner prefix up to the first ':' after
//   "Unable to parse your base file" plus the " at line L, column C" position
//   (present iff the golden has one); other banners compare exactly. The
//   table (and its stale count) is not compared when a banner is expected.
// - overrides/<id>.expected.tsv replaces the golden (D-7/D-8/D-9, listed in
//   overrides/README.md); the stock golden must still differ from it.

use opensidian_lib::bases::expr::value::DateStyle;
use opensidian_lib::bases::query::{count_text, run_view, to_tsv, FileTable, Line, VaultFile};
use opensidian_lib::bases::schema::parse_base;

const PROBED_MS: f64 = 1_797_622_253_966.0; // 2026-12-18T19:30:53.966Z (corpus ENV)

fn read(p: &std::path::Path) -> Option<String> { std::fs::read_to_string(p).ok() }

fn index_row(id: &str) -> Vec<String> {
    let idx = read(&corpus().join("INDEX.tsv")).unwrap();
    idx.lines().find(|l| l.split('\t').next() == Some(id)).unwrap_or_else(|| panic!("{id} not in INDEX")).split('\t').map(str::to_string).collect()
}

fn meta(id: &str) -> Vec<(String, String)> {
    let parse = |t: String| -> Vec<(String, String)> {
        t.lines().filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))).collect()
    };
    let mut m = parse(read(&corpus().join(format!("cases/{id}.meta"))).unwrap_or_default());
    // overrides/<id>.meta replaces the keys it lists (D-8 `count:`, §6.1 rule 7)
    if let Some(o) = read(&corpus().join(format!("overrides/{id}.meta"))) {
        for (k, v) in parse(o) {
            match m.iter_mut().find(|(x, _)| *x == k) {
                Some(e) => { assert_ne!(e.1, v, "stale meta override {id} {k}"); e.1 = v; }
                None => m.push((k, v)),
            }
        }
    }
    m
}

fn vault_files() -> Vec<VaultFile> {
    let root = corpus();
    let times = read(&root.join("vault.times")).unwrap();
    times.lines().filter(|l| !l.is_empty()).map(|l| {
        let mut it = l.split('\t');
        let p = it.next().unwrap().to_string();
        let c: f64 = it.next().unwrap().parse().unwrap();
        let m: f64 = it.next().unwrap().parse().unwrap();
        let bytes = std::fs::read(root.join("vault").join(&p)).unwrap_or_else(|e| panic!("vault/{p}: {e}"));
        VaultFile { path: p, ctime_ms: c, mtime_ms: m, bytes }
    }).collect()
}

fn vf(p: &str, s: &str) -> VaultFile { VaultFile { path: p.into(), ctime_ms: PROBED_MS, mtime_ms: PROBED_MS, bytes: s.as_bytes().to_vec() } }

/// fzx cases whose view lists every vault file (count 533 in the golden)
const FZX_ALL_FILES: [&str; 5] = ["1189", "1190", "1218", "1221", "1223"];

/// fmt cases whose view lists every indexed file (count 238 in the golden)
const FMT_ALL_FILES: [&str; 2] = ["0171", "0172"];
/// fixture files stock had indexed at the fmt probe: nfiles 238 - 123 bases
const FMT_SNAPSHOT_FIXTURES: usize = 238 - 123;

/// world of one case: (files, this-path)
fn world(id: &str, base: &str) -> (Vec<VaultFile>, String) {
    let n = &id[1..];
    match &id[..1] {
        "2" => {
            // fzu 105: Ox/u1..u4.md (num 10, 20, "42", 5) + 30 sibling probe bases
            let mut f = Vec::new();
            for (i, (num, mix)) in [("10", "1"), ("20", "abc"), ("\"42\"", "true"), ("5", "2024-01-01")].iter().enumerate() {
                f.push(vf(&format!("Ox/u{}.md", i + 1), &format!("---\nnum: {num}\nnt: {num}\nmix: {mix}\n---\n")));
            }
            for i in 0..30 { f.push(vf(&format!("Ox/q{i:02}.base", ), "views: []\n")); }
            let this = format!("Ox/q00.base");
            (f, this)
        }
        "1" if FZX_ALL_FILES.contains(&id) => {
            // "all files" fzx cases (533 results): during that run the stock vault
            // also held the run's own probe .base files. The golden viewport shows
            // a-sum, b-formula, c-sort, fm01..fm09; the names of the other 302 probe
            // files and of the case file itself were not recorded. They are
            // synthesised here as fm10..fm311 + `fzz-case.base` (names that sort
            // after the viewport) so the world matches the recorded count; no
            // golden value is changed. See overrides/README.md "fzx probe world".
            let mut f = vault_files();
            for p in ["a-sum", "b-formula", "c-sort"] { f.push(vf(&format!("_fz/{p}.base"), "views: []\n")); }
            for i in 1..=311 { f.push(vf(&format!("_fz/fm{i:02}.base"), "views: []\n")); }
            let p = "_fz/fzz-case.base".to_string();
            f.push(vf(&p, base));
            (f, p)
        }
        "1" => { let mut f = vault_files(); let p = format!("_fz/{n}.base"); f.push(vf(&p, base)); (f, p) }
        "0" if FMT_ALL_FILES.contains(&id) => {
            // "all files" fmt cases (238 results). Recording ENV: `nfiles: 238
            // bases: 123` = app.vault.getFiles() at probe start, i.e. stock had
            // indexed all 123 corpus bases of that run but only 115 of the 218
            // fixture files (the vault on disk held 341). The runner models that
            // index snapshot: every fmt corpus base of the run (all fmt ids but
            // the later-run 181) at _fmt/corpus/<n>.base + the first 115 fixture
            // files in vault.times order (which 115 was not recorded). No golden
            // value is changed. See overrides/README.md "fmt index snapshot".
            let p = format!("_fmt/corpus/{n}.base");
            let mut f: Vec<VaultFile> = vault_files().into_iter().take(FMT_SNAPSHOT_FIXTURES).collect();
            let idx = read(&corpus().join("INDEX.tsv")).unwrap();
            for l in idx.lines().skip(1) {
                let mut it = l.split('\t');
                let (cid, origin) = (it.next().unwrap(), it.next().unwrap_or(""));
                let Some(on) = origin.strip_prefix("fmt/corpus/") else { continue };
                if on == "181" { continue; }
                if cid == id { f.push(vf(&p, base)); continue; }
                let b = read(&corpus().join(format!("cases/{cid}.base"))).unwrap_or_default();
                f.push(vf(&format!("_fmt/corpus/{on}.base"), &b));
            }
            let nb = f.iter().filter(|x| x.path.starts_with("_fmt/corpus/")).count();
            assert_eq!(nb, 123, "fmt snapshot world must hold the run's 123 corpus bases");
            (f, p)
        }
        _ => { let mut f = vault_files(); let p = format!("_fmt/corpus/{n}.base"); f.push(vf(&p, base)); (f, p) }
    }
}

/// " at line L, column C" anywhere in a banner (C-1 position)
fn find_pos(b: &str) -> Option<(u32, u32)> {
    let mut rest = b;
    while let Some(i) = rest.find(" at line ") {
        let t = &rest[i + 9..];
        let l: String = t.chars().take_while(char::is_ascii_digit).collect();
        if let Some(t2) = t[l.len()..].strip_prefix(", column ") {
            let c: String = t2.chars().take_while(char::is_ascii_digit).collect();
            if let (Ok(l), Ok(c)) = (l.parse(), c.parse()) { return Some((l, c)); }
        }
        rest = &rest[i + 9..];
    }
    None
}

/// C-1 comparison key: the parse prefix, or the whole first line of other banners
fn banner_key(b: &str) -> String {
    const P: &str = "Unable to parse your base file:";
    // banners are HTML text: whitespace runs render as one space (1229 `' table '`)
    if b.starts_with(P) { P.to_string() } else { b.lines().next().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ") }
}

/// Run one case; Err = human-readable diff.
fn run_case(id: &str) -> Result<(), String> { run_case_as(id, false) }

/// `berlin181`: case 0181's second run (SPEC §6.1 rule 2) — Europe/Berlin
/// against the 1.13.7 golden `0181.expected.tsv` (ISO cells). The default
/// run of 0181 compares the 1.15.0 golden, which was recorded under TZ=UTC
/// (§6.1 v2), so it runs in UTC.
fn run_case_as(id: &str, berlin181: bool) -> Result<(), String> {
    let root = corpus();
    let row = index_row(id);
    let golden_name = if berlin181 { format!("{id}.expected.tsv") } else { row.get(4).cloned().unwrap_or_else(|| format!("{id}.expected.tsv")) };
    // bytes, decoded lossily: a UTF-16 file (1188) is not UTF-8 text
    let base = std::fs::read(root.join(format!("cases/{id}.base"))).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let m = meta(id);
    let get = |k: &str| m.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone());
    // `tz:` is the zone name, optionally followed by a note (0181); the fzx
    // metas spell the IANA separator as `_` (`Europe_Berlin`)
    let tzname = get("tz").and_then(|t| t.split_whitespace().next().map(str::to_string)).unwrap_or_else(|| "UTC".into());
    let tzname = if tzname.contains('/') || tzname == "UTC" { tzname } else { tzname.replacen('_', "/", 1) };
    let tzname = if id == "0181" && !berlin181 { "UTC".to_string() } else { tzname };
    let tz = jiff::tz::TimeZone::get(&tzname).map_err(|e| format!("tz {tzname}: {e}"))?;
    let (files, this) = world(id, &base);
    let mut table = FileTable::new(&files, tz, PROBED_MS);
    // SPEC §6.1 v2: the corpus vault pins `ok` as a checkbox
    // (a types.json entry) instead of relying on stock type inference; `lst`
    // is text-typed the same way (0165 shows its lists as JSON text)
    table.set_types([("ok", "checkbox"), ("lst", "text")].into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect());
    let parsed = parse_base(&base);
    let stock_err = read(&root.join(format!("cases/{id}.expected.err")));
    // overrides/<id>.expected.err replaces the stock expectation (a banner
    // where stock rendered a table or another banner: D-8); stale = equal
    let err_golden = match read(&root.join(format!("overrides/{id}.expected.err"))) {
        Some(o) => { if stock_err.as_deref() == Some(o.as_str()) { return Err("stale override: equals the stock banner".into()); } Some(o) }
        None => stock_err,
    };
    // fzx goldens: only cases 1123-1151 were recorded after the extractor
    // learnt to read date inputs (`<in:date=…>`); earlier ones saw the date
    // input as empty text
    let num: u32 = id.parse().unwrap_or(0);
    let style = if berlin181 { DateStyle::InputBare } else if golden_name.contains("1.15.0") { DateStyle::Locale } else if (1123..=1151).contains(&num) { DateStyle::Input } else if id.starts_with('1') { DateStyle::Blank } else { DateStyle::Iso };
    let ours = parsed.map_err(|e| e.banner).and_then(|d| run_view(&table, &d, 0, Some(&this), style));
    if let Some(eg) = err_golden {
        let ob = match &ours { Err(b) => b.clone(), Ok(_) => return Err(format!("expected banner {:?}, got a table", eg.lines().next().unwrap_or(""))) };
        let (gk, gp) = (banner_key(&eg), find_pos(&eg));
        let (ok_, op) = (banner_key(&ob), find_pos(&ob));
        if gk != ok_ || gp != op {
            return Err(format!("banner: golden {gk:?} {gp:?}\n        ours   {ok_:?} {op:?}\n        full   {ob:?}"));
        }
        return Ok(());
    }
    let r = ours.map_err(|b| format!("unexpected banner: {b}"))?;
    // expectation
    let ov = root.join(format!("overrides/{id}.expected.tsv"));
    let stock = read(&root.join(format!("cases/{golden_name}"))).ok_or("golden missing")?;
    let want_src = match read(&ov) {
        Some(o) => { if o == stock { return Err("stale override: equals the stock golden".into()); } o }
        None => stock,
    };
    let want: Vec<String> = want_src.lines().map(|l| l.replace('\u{1}', "")).collect();
    let got = to_tsv(&r);
    if want.first().map(|h| h.starts_with("summary\t")).unwrap_or(false) {
        // fzu summary probe: `summary <col>` / `<Name> <value>` rows
        let sum = r.lines.iter().find_map(|l| if let Line::Summary(c) = l { Some(c.clone()) } else { None }).ok_or("no summary row")?;
        let got: Vec<String> = sum.iter().skip(1).map(|c| c.replacen('\n', "\t", 1)).collect();
        let want: Vec<String> = want.iter().skip(1).cloned().collect();
        return if got == want { Ok(()) } else { Err(format!("summary: want {want:?} got {got:?}")) };
    }
    let ncols = want.first().map(|h| h.split('\t').count()).unwrap_or(0);
    let cut = |l: &str| -> String {
        if l.starts_with("## ") { return l.to_string(); }
        l.split('\t').take(ncols).collect::<Vec<_>>().join("\t")
    };
    let got: Vec<String> = got.iter().map(|l| cut(l)).collect();
    let mut diff = String::new();
    if let Some(c) = get("count") {
        if c != count_text(r.count) { diff.push_str(&format!("count: want {c:?} got {:?}\n", count_text(r.count))); }
    }
    let prefix_ok = want.len() < got.len() && get("count").map(|c| c != count_text(want.len().saturating_sub(1))).unwrap_or(false);
    let n = if prefix_ok { want.len() } else { want.len().max(got.len()) };
    let mut shown = 0;
    for i in 0..n {
        let (w, g) = (want.get(i).map(String::as_str).unwrap_or("<none>"), got.get(i).map(String::as_str).unwrap_or("<none>"));
        if w != g {
            if shown < 12 {
                // per-cell detail
                let (wc, gc): (Vec<&str>, Vec<&str>) = (w.split('\t').collect(), g.split('\t').collect());
                let hdr: Vec<&str> = want.first().map(|h| h.split('\t').collect()).unwrap_or_default();
                for j in 0..wc.len().max(gc.len()) {
                    let (a, b) = (wc.get(j).copied().unwrap_or("<none>"), gc.get(j).copied().unwrap_or("<none>"));
                    if a != b { diff.push_str(&format!("L{i} [{}]: want {a:?}\n        got  {b:?}\n", hdr.get(j).copied().unwrap_or("?"))); }
                }
            }
            shown += 1;
        }
    }
    if shown > 12 { diff.push_str(&format!("... {} more differing lines\n", shown - 12)); }
    if diff.is_empty() { Ok(()) } else { Err(diff) }
}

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
    if let Err(d) = run_case_as("0181", true) { panic!("corpus case 0181 (Europe/Berlin):\n{d}"); }
}

/// Development report over the whole corpus (not part of the 383): prints
/// every failing case with its diff and a total. Run with
/// `cargo test --test bases_corpus bases_conf_report -- --ignored --nocapture`.
#[test]
#[ignore = "dev report"]
fn bases_conf_report() {
    let idx = read(&corpus().join("INDEX.tsv")).unwrap();
    let (mut ok, mut bad) = (0, Vec::new());
    for l in idx.lines().skip(1) {
        let id = l.split('\t').next().unwrap();
        let r = std::panic::catch_unwind(|| run_case(id)).unwrap_or_else(|_| Err("PANIC".into()));
        match r { Ok(()) => ok += 1, Err(d) => { println!("=== FAIL {id}\n{d}"); bad.push(id.to_string()); } }
    }
    println!("REPORT ok={ok} fail={} : {}", bad.len(), bad.join(" "));
}
