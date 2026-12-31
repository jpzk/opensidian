// SPDX-License-Identifier: GPL-3.0-or-later
//! Bases P1 robustness smoke test (SPEC P1 acceptance 3): 10 000 inputs
//! mutated from the corpus `.base` files go through the YAML parser, the
//! schema check and (when they parse) the query engine over the Fx fixture
//! rows. Requirements: no panic anywhere, and every error carries a 1-based
//! line/column that lies inside the input. Deterministic (own LCG, fixed
//! seed), so a failure reproduces with the printed iteration number.

use opensidian_lib::bases::expr::value::DateStyle;
use opensidian_lib::bases::query::{run_view, FileTable, VaultFile};
use opensidian_lib::bases::schema::parse_base;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

const N: usize = 10_000;
const NOW_MS: f64 = 1_797_622_253_966.0;

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 { self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); self.0 >> 33 }
    fn below(&mut self, n: usize) -> usize { if n == 0 { 0 } else { (self.next() % n as u64) as usize } }
}

/// tokens that stress YAML structure and the expression language
const TOKENS: &[&str] = &[
    ":", ": ", "- ", "-", "[", "]", "{", "}", ",", "\"", "'", "#", "&a ", "*a", "!!str ", "!x ", "|", ">", "|-",
    "\n", "\r\n", "\r", "\t", "  ", "    ", "?", "%YAML 1.2\n", "---\n", "...\n", "\u{feff}", "\\", "\\u", "\0",
    "(", ")", "((((((((", "))))", "&&", "||", "!", "==", "/a+/g", ".", "..", "1e3", "-0", "NaN", "\"\\uD800\"",
    "formulas:\n  x: ", "views:\n  - type: table\n    name: V\n", "filters:\n  not:\n    - ", "groupBy: ", "summaries:\n  ",
    "file.name", "this.file", "formula.x", "note[\"k\"]", "if(", "list(", "date(\"2024-02-30\")", "duration(\"99999999d\")",
    "🚀", "é", "日本", "\u{200b}", "<script>", "[[x|y]]",
];

fn corpus_bases() -> Vec<String> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/bases_corpus/cases");
    let mut v: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path())
        .filter(|p| p.extension().map(|e| e == "base").unwrap_or(false)).collect();
    v.sort();
    v.iter().map(|p| String::from_utf8_lossy(&std::fs::read(p).unwrap()).into_owned()).collect()
}

fn fx_files() -> Vec<VaultFile> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/bases_corpus/vault");
    fn walk(root: &Path, rel: &str, out: &mut Vec<VaultFile>) {
        for e in std::fs::read_dir(root.join(rel)).unwrap() {
            let e = e.unwrap();
            let p = if rel.is_empty() { e.file_name().to_string_lossy().into_owned() } else { format!("{rel}/{}", e.file_name().to_string_lossy()) };
            if e.file_type().unwrap().is_dir() { walk(root, &p, out) }
            else { out.push(VaultFile { path: p.clone(), ctime_ms: NOW_MS - 1e6, mtime_ms: NOW_MS - 5e5, bytes: std::fs::read(root.join(&p)).unwrap() }) }
        }
    }
    let mut out = Vec::new();
    walk(&root, "Fx", &mut out);
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn mutate(r: &mut Lcg, seeds: &[String]) -> String {
    let mut c: Vec<char> = seeds[r.below(seeds.len())].chars().collect();
    for _ in 0..1 + r.below(6) {
        let at = r.below(c.len() + 1);
        match r.below(9) {
            0 => { if at < c.len() { c.remove(at); } }
            1 | 2 => { let t: Vec<char> = TOKENS[r.below(TOKENS.len())].chars().collect(); c.splice(at..at, t); }
            3 => { if at < c.len() { c[at] = char::from_u32(r.below(0x80) as u32).unwrap_or('x'); } }
            4 => { let n = r.below(40); let end = (at + n).min(c.len()); c.drain(at..end); }
            5 => { // duplicate a slice (repeated keys / lines)
                let n = r.below(60); let end = (at + n).min(c.len()); let s: Vec<char> = c[at..end].to_vec(); c.splice(end..end, s);
            }
            6 => { c.truncate(at); }
            7 => { // splice in a slice of another corpus file
                let o: Vec<char> = seeds[r.below(seeds.len())].chars().collect();
                let a = r.below(o.len() + 1); let b = (a + r.below(120)).min(o.len()); c.splice(at..at, o[a..b].iter().copied());
            }
            _ => { // indentation change on a line start
                let ls = c[..at].iter().rposition(|&x| x == '\n').map(|i| i + 1).unwrap_or(0);
                if r.below(2) == 0 { c.splice(ls..ls, [' ', ' ']); } else if c.get(ls) == Some(&' ') { c.remove(ls); }
            }
        }
    }
    c.into_iter().collect()
}

/// 1-based (line, col) lies inside `src`: an existing line, at most one past
/// its last character (end-of-line / end-of-input positions).
fn inside(src: &str, line: u32, col: u32) -> bool {
    let lines: Vec<&str> = src.split('\n').collect();
    if line == 0 || col == 0 || line as usize > lines.len() { return false; }
    let l = lines[line as usize - 1];
    let w = l.chars().count().max(l.encode_utf16().count());
    col as usize <= w + 1
}

#[test]
fn bases_yaml_fuzz_smoke() {
    let seeds = corpus_bases();
    assert!(seeds.len() > 300, "corpus seeds present");
    let files = fx_files();
    let tz = jiff::tz::TimeZone::get("Europe/Berlin").unwrap();
    let table = FileTable::new(&files, tz, NOW_MS);
    let mut r = Lcg(0x5eed_1337);
    let (mut errs, mut ok, mut bad) = (0usize, 0usize, Vec::new());
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    for i in 0..N {
        let src = mutate(&mut r, &seeds);
        let res = catch_unwind(AssertUnwindSafe(|| {
            match parse_base(&src) {
                Err(e) => Err((e.line, e.col, e.banner)),
                Ok(def) => {
                    for vi in 0..def.views.len().min(3) {
                        let _ = run_view(&table, &def, vi, Some("Fx/fx01.md"), DateStyle::Locale);
                    }
                    Ok(())
                }
            }
        }));
        match res {
            Err(_) => bad.push(format!("iter {i}: PANIC on {src:?}")),
            Ok(Ok(())) => ok += 1,
            Ok(Err((l, c, b))) => {
                errs += 1;
                if !inside(&src, l, c) { bad.push(format!("iter {i}: error position {l}:{c} outside the input ({b:?}) for {src:?}")); }
            }
        }
        if bad.len() >= 5 { break; }
    }
    std::panic::set_hook(prev);
    println!("bases_yaml_fuzz_smoke: {N} inputs, {ok} parsed, {errs} errors, {} problems", bad.len());
    assert!(bad.is_empty(), "{}", bad.join("\n"));
    assert!(ok > 500 && errs > 500, "mutations reach both outcomes (ok {ok}, errors {errs})");
}

/// Regression (fuzz smoke iteration 6036): a string holding a multi-byte
/// char at byte 1..3 (`"a\u{feff}bc"`) reached JS ToNumber through `==`
/// against a boolean, and the radix-prefix test sliced `body[..2]` inside
/// the BOM → char-boundary panic. Fixed in eval::js_str_to_num (byte-wise
/// prefix test). Runs without catch_unwind: a panic fails the test.
#[test]
fn bases_fuzz_regress_str_to_num_utf8() {
    let src = "
filters:\n  and:\n    - 'file.name == \"fx01\"'\nformulas:\n  g00673: '-(if(0 * \"10\", list(42)))'\n  g00674: 'day.round([2, 10])'\n  g00675: 'if((-([[10, 10], true]) >= (flt && lst && ''x'')), if((if(true, 0.25, 0.2)).toFixed(null.repeat(true)), if(day > 0.2, lst != \"\"), if(2 <= -3, note.num.isType(0.25), !007)), (\"a b\" * 10 <= day % 1.5.round()))'\n  g00676: 'if(list(null * \"A\"), (if(2.5, day, ok) / -[1, 1])) % if(false <= lst, false % note[\"str\"])'\n  g00677: '(((note.num     <= lst == \"a\u{feff}bc\") < 007 + false) - (min(0.25, \"-1\")).map() >= false != -2.5)'\n  g00678: '[if(-(!(3.replace())), (list(null * [0, 10]) == list(null)), !nope >= if(100, \"A\")), !10]'\n  g00679: '(max(false, note.num) + -3 / str)'\n  g00680: '((3 % null - 0) > (42 <= -3 || 10))'\n  g00681: '(007 == 1234567.891).contains(note[\"str\"] * \"42\")'\n  g00682: '((null >= 2.5 && [10, 2]) - ''x'' - false)'\n  g00683: '(if([if(3, 0.25, -3), null >= null] != ([0, 10]).toFixed(3), ((''x'' == day < 7) && 1234567.891.floor(1234567.891)), if((0.25.split() * null < 0), (0.25 < null / if(\"-1\", true, 2.5)), flt.split(0) < str)) % (if(([2, 2]).ceil(), (-2.5).repeat(true), max(\"0\", 0.5)) || note[\"str\"].isEmpty()))'\n  g00684: 'if(([2, 2]).join(007), number(null))'\nviews:\n  - type: table\n    name: F\n    order:\n      - file.name\n      - formula.g00673\n      - formula.g00674\n      - formula.g00675\n      - formula.g00676\n      - formula.g00677\n      - formula.g00678\n      - formula.g00679\n      - formula.g00680\n      - formula.g00681\n      - formula.g00682\n      - formula.g00683\n      - formula.g00684\n
";
    let def = parse_base(src).expect("regression input parses");
    let files = fx_files();
    let table = FileTable::new(&files, jiff::tz::TimeZone::UTC, NOW_MS);
    let r = run_view(&table, &def, 0, Some("Fx/fx01.md"), DateStyle::Locale).expect("table");
    assert!(!r.lines.is_empty());
}

/// Inputs that nest deeper than the parser's cap, one per way to nest (#785).
fn too_deep() -> Vec<(&'static str, String)> {
    let (o, c) = ("[".repeat(200), "]".repeat(200));
    let mut alias = format!("a0: &a0 {o}x{c}\n");
    for i in 1..40 { alias.push_str(&format!("a{i}: &a{i} {o}*a{}{c}\n", i - 1)); }
    vec![
        ("flow", format!("a: {}{}\n", "[".repeat(5000), "]".repeat(5000))),
        ("block", (0..600).map(|i| format!("{}k:\n", " ".repeat(i))).collect()),
        ("tag lines", format!("{}x: 1\n", "!\n".repeat(50_000))),
        ("tag lines in a value", format!("a: !\n{} x: 1\n", " !\n".repeat(50_000))),
        ("anchor lines in a flow value", format!("a: [{}x]\n", "&a\n".repeat(50_000))),
        ("aliases", alias),
    ]
}

/// A `.base` file that nests too deeply gives the depth error, on the default test-thread stack.
#[test]
fn bases_base_too_deep_is_an_error() {
    for (name, src) in too_deep() {
        let e = parse_base(&src).expect_err(name);
        assert!(e.banner.contains("Maximum nesting depth 256 exceeded at line "), "{name}: {}", e.banner);
        assert!(inside(&src, e.line, e.col), "{name}: {}:{}", e.line, e.col);
    }
}

/// The same YAML as the frontmatter of a note: the note has no properties, the others keep theirs.
#[test]
fn bases_frontmatter_too_deep_is_ignored() {
    let note = |path: &str, fm: &str| VaultFile { path: path.into(), ctime_ms: NOW_MS, mtime_ms: NOW_MS, bytes: format!("---\n{fm}---\nbody\n").into_bytes() };
    for (name, src) in too_deep() {
        let files = [note("deep.md", &src), note("good.md", "ok: 1\n")];
        let table = FileTable::new(&files, jiff::tz::TimeZone::UTC, NOW_MS);
        assert_eq!(table.len(), 2, "{name}");
        assert_eq!(table.prop_keys(), ["ok"], "{name}");
    }
}
