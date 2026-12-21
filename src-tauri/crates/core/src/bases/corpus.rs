// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* corpus — the SPEC §6.1 / §6.1a conformance runner, shared by the desktop
   cargo test (tests/bases_corpus.rs reads the corpus from disk) and the web
   debug-only `bases_selftest` dispatch (crates/web embeds the corpus and runs
   it IN THE BROWSER, SPEC §5 P6 acceptance 2). IO-free like the rest of the
   engine: every corpus file comes in through `Src` (path relative to
   tests/bases_corpus, e.g. "INDEX.tsv", "cases/0001.base", "vault/Fx/a.md").

   Runner contract (SPEC §6.1 / §6.1a):
   - vault = vault/ + vault.times (ctime/mtime sidecar), the case's .base
     placed at its observed path (`_fmt/corpus/NNN.base` for fmt cases,
     `_fz/NNN.base` for fzx cases); fzu case 2105 builds its own vault.
   - clock = the corpus ENV `probed:` instant, zone = .meta `tz:` (else UTC).
   - the first view is evaluated; every cell rendered to TSV text and compared
     to the INDEX `golden` file (header \x01 markers stripped). Only the
     columns present in the golden are compared. When the .meta count exceeds
     the rows the golden shows (the observed viewport), the golden rows must be
     a prefix of ours.
   - .expected.err cases: C-1 — banner prefix up to the first ':' after
     "Unable to parse your base file" plus the " at line L, column C" position
     (present iff the golden has one); other banners compare exactly. The
     table (and its stale count) is not compared when a banner is expected.
   - overrides/<id>.expected.tsv replaces the golden (D-7/D-8/D-9, listed in
     overrides/README.md); the stock golden must still differ from it. */

use super::expr::value::DateStyle;
use super::query::{count_text, run_view, to_tsv, FileTable, Line, VaultFile};
use super::schema::parse_base;

/// corpus reader: path relative to tests/bases_corpus -> bytes (None = absent)
pub type Src<'a> = &'a dyn Fn(&str) -> Option<Vec<u8>>;

pub const PROBED_MS: f64 = 1_797_622_253_966.0; // 2026-12-18T19:30:53.966Z (corpus ENV)

fn read(src: Src, p: &str) -> Option<String> { src(p).map(|b| String::from_utf8_lossy(&b).into_owned()) }

/// every case id of INDEX.tsv, in order
pub fn ids(src: Src) -> Vec<String> {
    read(src, "INDEX.tsv").unwrap_or_default().lines().skip(1)
        .filter_map(|l| l.split('\t').next()).filter(|s| !s.is_empty()).map(str::to_string).collect()
}

fn index_row(src: Src, id: &str) -> Result<Vec<String>, String> {
    let idx = read(src, "INDEX.tsv").ok_or("INDEX.tsv missing")?;
    idx.lines().find(|l| l.split('\t').next() == Some(id)).map(|l| l.split('\t').map(str::to_string).collect())
        .ok_or_else(|| format!("{id} not in INDEX"))
}

fn meta(src: Src, id: &str) -> Result<Vec<(String, String)>, String> {
    let parse = |t: String| -> Vec<(String, String)> {
        t.lines().filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))).collect()
    };
    let mut m = parse(read(src, &format!("cases/{id}.meta")).unwrap_or_default());
    // overrides/<id>.meta replaces the keys it lists (D-8 `count:`, §6.1 rule 7)
    if let Some(o) = read(src, &format!("overrides/{id}.meta")) {
        for (k, v) in parse(o) {
            match m.iter_mut().find(|(x, _)| *x == k) {
                Some(e) => { if e.1 == v { return Err(format!("stale meta override {id} {k}")); } e.1 = v; }
                None => m.push((k, v)),
            }
        }
    }
    Ok(m)
}

/// vault/ in vault.times order
pub fn vault_files(src: Src) -> Result<Vec<VaultFile>, String> {
    let times = read(src, "vault.times").ok_or("vault.times missing")?;
    let mut out = Vec::new();
    for l in times.lines().filter(|l| !l.is_empty()) {
        let mut it = l.split('\t');
        let p = it.next().unwrap_or_default().to_string();
        let c: f64 = it.next().and_then(|x| x.parse().ok()).ok_or_else(|| format!("vault.times ctime: {l}"))?;
        let m: f64 = it.next().and_then(|x| x.parse().ok()).ok_or_else(|| format!("vault.times mtime: {l}"))?;
        let bytes = src(&format!("vault/{p}")).ok_or_else(|| format!("vault/{p} missing"))?;
        out.push(VaultFile { path: p, ctime_ms: c, mtime_ms: m, bytes });
    }
    Ok(out)
}

fn vf(p: &str, s: &str) -> VaultFile { VaultFile { path: p.into(), ctime_ms: PROBED_MS, mtime_ms: PROBED_MS, bytes: s.as_bytes().to_vec() } }

/// fzx cases whose view lists every vault file (count 533 in the golden)
const FZX_ALL_FILES: [&str; 5] = ["1189", "1190", "1218", "1221", "1223"];
/// fmt cases whose view lists every indexed file (count 238 in the golden)
const FMT_ALL_FILES: [&str; 2] = ["0171", "0172"];
/// fixture files stock had indexed at the fmt probe: nfiles 238 - 123 bases
const FMT_SNAPSHOT_FIXTURES: usize = 238 - 123;

/// world of one case: (files, this-path)
fn world(src: Src, id: &str, base: &str) -> Result<(Vec<VaultFile>, String), String> {
    let n = &id[1..];
    Ok(match &id[..1] {
        "2" => {
            // fzu 105: Ox/u1..u4.md (num 10, 20, "42", 5) + 30 sibling probe bases
            let mut f = Vec::new();
            for (i, (num, mix)) in [("10", "1"), ("20", "abc"), ("\"42\"", "true"), ("5", "2024-01-01")].iter().enumerate() {
                f.push(vf(&format!("Ox/u{}.md", i + 1), &format!("---\nnum: {num}\nnt: {num}\nmix: {mix}\n---\n")));
            }
            for i in 0..30 { f.push(vf(&format!("Ox/q{i:02}.base"), "views: []\n")); }
            (f, "Ox/q00.base".to_string())
        }
        "1" if FZX_ALL_FILES.contains(&id) => {
            // "all files" fzx cases (533 results): during that run the stock vault
            // also held the run's own probe .base files. The golden viewport shows
            // a-sum, b-formula, c-sort, fm01..fm09; the names of the other 302 probe
            // files and of the case file itself were not recorded. They are
            // synthesised here as fm10..fm311 + `fzz-case.base` (names that sort
            // after the viewport) so the world matches the recorded count; no
            // golden value is changed. See overrides/README.md "fzx probe world".
            let mut f = vault_files(src)?;
            for p in ["a-sum", "b-formula", "c-sort"] { f.push(vf(&format!("_fz/{p}.base"), "views: []\n")); }
            for i in 1..=311 { f.push(vf(&format!("_fz/fm{i:02}.base"), "views: []\n")); }
            let p = "_fz/fzz-case.base".to_string();
            f.push(vf(&p, base));
            (f, p)
        }
        "1" => { let mut f = vault_files(src)?; let p = format!("_fz/{n}.base"); f.push(vf(&p, base)); (f, p) }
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
            let mut f: Vec<VaultFile> = vault_files(src)?.into_iter().take(FMT_SNAPSHOT_FIXTURES).collect();
            let idx = read(src, "INDEX.tsv").ok_or("INDEX.tsv missing")?;
            for l in idx.lines().skip(1) {
                let mut it = l.split('\t');
                let (cid, origin) = (it.next().unwrap_or_default(), it.next().unwrap_or(""));
                let Some(on) = origin.strip_prefix("fmt/corpus/") else { continue };
                if on == "181" { continue; }
                if cid == id { f.push(vf(&p, base)); continue; }
                let b = read(src, &format!("cases/{cid}.base")).unwrap_or_default();
                f.push(vf(&format!("_fmt/corpus/{on}.base"), &b));
            }
            let nb = f.iter().filter(|x| x.path.starts_with("_fmt/corpus/")).count();
            if nb != 123 { return Err(format!("fmt snapshot world must hold the run's 123 corpus bases, has {nb}")); }
            (f, p)
        }
        _ => { let mut f = vault_files(src)?; let p = format!("_fmt/corpus/{n}.base"); f.push(vf(&p, base)); (f, p) }
    })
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
pub fn run_case(src: Src, id: &str) -> Result<(), String> { run_case_as(src, id, false) }

/// `berlin181`: case 0181's second run (SPEC §6.1 rule 2) — Europe/Berlin
/// against the 1.13.7 golden `0181.expected.tsv` (ISO cells). The default
/// run of 0181 compares the 1.15.0 golden, which was recorded under TZ=UTC
/// (§6.1 v2), so it runs in UTC.
pub fn run_case_as(src: Src, id: &str, berlin181: bool) -> Result<(), String> {
    if id.len() < 2 { return Err(format!("bad case id {id:?}")); }
    let row = index_row(src, id)?;
    let golden_name = if berlin181 { format!("{id}.expected.tsv") } else { row.get(4).cloned().unwrap_or_else(|| format!("{id}.expected.tsv")) };
    // bytes, decoded lossily: a UTF-16 file (1188) is not UTF-8 text
    let base = read(src, &format!("cases/{id}.base")).unwrap_or_default();
    let m = meta(src, id)?;
    let get = |k: &str| m.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone());
    // `tz:` is the zone name, optionally followed by a note (0181); the fzx
    // metas spell the IANA separator as `_` (`Europe_Berlin`)
    let tzname = get("tz").and_then(|t| t.split_whitespace().next().map(str::to_string)).unwrap_or_else(|| "UTC".into());
    let tzname = if tzname.contains('/') || tzname == "UTC" { tzname } else { tzname.replacen('_', "/", 1) };
    let tzname = if id == "0181" && !berlin181 { "UTC".to_string() } else { tzname };
    let tz = jiff::tz::TimeZone::get(&tzname).map_err(|e| format!("tz {tzname}: {e}"))?;
    let (files, this) = world(src, id, &base)?;
    let mut table = FileTable::new(&files, tz, PROBED_MS);
    // SPEC §6.1 v2: the corpus vault pins `ok` as a checkbox
    // (a types.json entry) instead of relying on stock type inference; `lst`
    // is text-typed the same way (0165 shows its lists as JSON text)
    table.set_types([("ok", "checkbox"), ("lst", "text")].into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect());
    let parsed = parse_base(&base);
    let stock_err = read(src, &format!("cases/{id}.expected.err"));
    // overrides/<id>.expected.err replaces the stock expectation (a banner
    // where stock rendered a table or another banner: D-8); stale = equal
    let err_golden = match read(src, &format!("overrides/{id}.expected.err")) {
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
    let stock = read(src, &format!("cases/{golden_name}")).ok_or("golden missing")?;
    let want_src = match read(src, &format!("overrides/{id}.expected.tsv")) {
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

/// Selftest over every INDEX case whose id starts with `prefix` ("0" = the 124
/// fmt cases of SPEC §5 P6 acceptance 2, "" = all). A panic inside the engine
/// is not caught here (wasm has no unwinding): the caller sees it as a failed call.
/// Returns (total, failures as (id, diff)).
pub fn selftest(src: Src, prefix: &str) -> (usize, Vec<(String, String)>) {
    let ids: Vec<String> = ids(src).into_iter().filter(|i| i.starts_with(prefix)).collect();
    let mut bad = Vec::new();
    for id in &ids {
        if let Err(d) = run_case(src, id) { bad.push((id.clone(), d)); }
    }
    (ids.len(), bad)
}
