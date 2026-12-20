// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
//! Engine tests: rendering semantics, refusals, and the HOSTILE corpus
//! (every threat from the recon INVENTORY: prototype walks, huge loops, deep
//! nesting, giant strings, include cycles, path traversal) — all refused or
//! limited, never a panic.

use super::api::*;
use crate::datefmt::Tm;
use std::collections::HashMap;

struct MemHost(HashMap<String, String>);
impl Host for MemHost {
    fn read(&self, path: &str) -> Option<String> {
        self.0.get(path).cloned()
    }
    fn resolve_link(&self, link: &str, _from: &str) -> Option<String> {
        let want = if link.ends_with(".md") { link.to_string() } else { format!("{link}.md") };
        self.0.keys().find(|k| *k == &want || k.rsplit('/').next() == Some(want.as_str())).cloned()
    }
    fn exists(&self, path: &str) -> bool {
        self.0.contains_key(path)
    }
}

fn host() -> MemHost {
    let mut m = HashMap::new();
    m.insert("Templates/Footer.md".to_string(), "-- <% tp.file.title %> --".to_string());
    m.insert("Templates/A.md".to_string(), "A<% tp.file.include(\"[[B]]\") %>".to_string());
    m.insert("Templates/B.md".to_string(), "B<% tp.file.include(\"[[A]]\") %>".to_string());
    m.insert("Templates/Self.md".to_string(), "<%* tR += await tp.file.include(\"[[Self]]\") %>".to_string());
    m.insert("Templates/Evil.md".to_string(), "<% tp.user.hack() %>".to_string());
    m.insert("Notes/Existing.md".to_string(), "x".to_string());
    let five = |t: &str| format!("<% tp.file.include('[[{t}]]') %>").repeat(5);
    m.insert("Templates/Fan1.md".to_string(), five("Fan2"));
    m.insert("Templates/Fan2.md".to_string(), five("Fan3"));
    m.insert("Templates/Fan3.md".to_string(), five("Footer"));
    MemHost(m)
}

fn ctx() -> Ctx {
    Ctx {
        now: Tm { y: 2026, mo: 12, d: 18, h: 18, mi: 2, s: 38, ms: 0, off: 0, epoch_ms: 1_797_616_958_000 },
        vault_abs: "/vault".into(),
        template_path: "Templates/T.md".into(),
        active_path: None,
        target: Target {
            path: "Inbox/My Note.md".into(),
            content: String::new(),
            ctime_ms: 1_796_117_400_000,
            mtime_ms: 1_797_501_600_000,
            tags: vec!["#a".into()],
            frontmatter: serde_json::json!({"status": "draft", "n": 3, "list": ["x", "y"]}),
        },
        selection: "SEL".into(),
        run_mode: 0,
        answers: Vec::new(),
    }
}

fn run_ctx(src: &str, c: Ctx) -> Outcome {
    let src = src.to_string();
    with_big_stack(move || render(&src, &c, &host()))
}
fn run(src: &str) -> Outcome {
    run_ctx(src, ctx())
}
fn out(src: &str) -> String {
    match run(src) {
        Outcome::Done { output, .. } => output,
        o => panic!("{src:?} -> {o:?}"),
    }
}
fn refused(src: &str) -> Vec<String> {
    match run(src) {
        Outcome::Refused(r) => r.into_iter().map(|r| format!("{} [{}]", r.construct, r.class)).collect(),
        o => panic!("expected refusal for {src:?}, got {o:?}"),
    }
}
fn error(src: &str) -> (String, bool) {
    match run(src) {
        Outcome::Error { msg, limit, .. } => (msg, limit),
        o => panic!("expected error for {src:?}, got {o:?}"),
    }
}

#[test]
fn text_tags_and_tr() {
    assert_eq!(out("plain text\n"), "plain text\n");
    assert_eq!(out("a<% 1 + 2 %>b"), "a3b");
    assert_eq!(out("a<%* tR += 'x' %>b"), "axb");
    assert_eq!(out("drop<%* tR = '' %>keep"), "keep");
    assert_eq!(out("<% 'a' %>\n<%_ 'b' _%>\n c"), "abc");
    assert_eq!(out("x\n<%- 'y' -%>\nz"), "xyz");
    assert_eq!(out("<% undefined %>|<% null %>|<% [1,[2,3]] %>|<% ({}) %>"), "undefined|null|1,2,3|[object Object]");
    assert_eq!(out("<%* let n = 0.1 + 0.2 %><% n %> <% 1e21 %> <% -0 %> <% 1/0 %>"), "0.30000000000000004 1e+21 0 Infinity");
}

#[test]
fn control_flow_subset() {
    assert_eq!(out("<%* for (let i = 0; i < 3; i++) { %>[<% i %>]<%* } %>"), "[0][1][2]");
    assert_eq!(out("<%* for (const c of 'ab') { tR += c.toUpperCase() } %>"), "AB");
    assert_eq!(out("<%* let i = 0; while (i < 4) { i += 2 } %><% i %>"), "4");
    assert_eq!(out("<%* if (tp.file.title === 'x') { %>A<%* } else if (1) { %>B<%* } else { %>C<%* } %>"), "B");
    assert_eq!(out("<% 1 > 2 ? 'y' : 'n' %><% null ?? 'd' %><% 0 || 'o' %><% 1 && 'a' %>"), "ndoa");
    assert_eq!(out("<%* const xs = [3,1,2].sort(); %><% xs.join('-') %>"), "1-2-3");
    assert_eq!(out("<% [10,9,1].sort((a,b) => a - b).map(x => x * 2).filter(x => x > 2).join() %>"), "18,20");
    assert_eq!(out("<% `t=${tp.file.title}!` %>"), "t=My Note!");
    assert_eq!(out("<%* const o = {a: 1, b: [2]}; const {a, b: [c]} = o; %><% a + c %>"), "3");
    assert_eq!(out("<%* function f(x) { return x * 2 } %><% f(21) %>"), "42");
    assert_eq!(out("<%* let s = ''; for (const k in {x:1, y:2}) s += k; %><% s %>"), "xy");
    assert_eq!(out("<%* switch (2) { case 1: tR += 'a'; case 2: tR += 'b'; case 3: tR += 'c'; break; default: tR += 'd' } %>"), "bc");
    assert_eq!(out("<%* try { throw 'boom' } catch (e) { tR += e } finally { tR += '!' } %>"), "boom!");
    assert_eq!(out("<% 'a-b-c'.split('-', 2) %>|<% 'x'.padStart(3, '0') %>|<% (1.005).toFixed(2) %>"), "a,b|00x|1.00");
    assert_eq!(out("<% 'Hello World'.replace(/o/g, '0') %>|<% 'a.b'.replaceAll('.', '/') %>|<% '2026-12-18'.replace(/(\\d+)-(\\d+)-(\\d+)/, '$3.$2.$1') %>"), "Hell0 W0rld|a/b|18.12.2026");
    assert_eq!(out("<% 'a1b22'.split(/\\d+/) %>|<% '😀x'.length %>|<% '😀x'.slice(2) %>"), "a,b,|3|x");
    assert_eq!(out("<% Math.max(1, 5, 3) %> <% Math.round(-2.5) %> <% parseInt('42px') %> <% Number('') %>"), "5 -2 42 0");
    assert_eq!(out("<% JSON.stringify({a: [1, 'x'], b: null}) %>"), "{\"a\":[1,\"x\"],\"b\":null}");
    assert_eq!(out("<% Object.keys({b: 1, 2: 0, a: 1}).join() %>"), "2,b,a");
    // assignment targets are resolved once (PR #618 review): side effects in object/index run once
    assert_eq!(out("<%* let a = [1, 2, 3]; let i = 0; a[i++]++; tR += a.join(',') + ' ' + i %>"), "2,2,3 1");
    assert_eq!(out("<%* let a = [1, 2, 3]; let i = 0; a[i++] += 10; tR += a.join(',') + ' ' + i %>"), "11,2,3 1");
    assert_eq!(out("<%* const o = {x: 1}; let c = 0; function f() { c++; return o } f().x += 5; tR += o.x + ' ' + c %>"), "6 1");
    assert_eq!(out("<%* const o = {n: null}; let c = 0; function f() { c++; return o } f().n ??= 'd'; tR += o.n + ' ' + c %>"), "d 1");
}

#[test]
fn tp_date_and_moment() {
    assert_eq!(out("<% tp.date.now() %>"), "2026-12-18");
    assert_eq!(out("<% tp.date.now('YYYY-MM-DD HH:mm', -1) %>"), "2026-12-17 18:02");
    assert_eq!(out("<% tp.date.now('YYYY-MM-DD', 'P-1M') %>|<% tp.date.now('YYYY-MM-DD', 'P1W') %>"), "2026-11-18|2026-12-25");
    assert_eq!(out("<% tp.date.now('YYYY-MM-DD', 7, '2026-01-31', 'YYYY-MM-DD') %>"), "2026-02-07");
    assert_eq!(out("<% tp.date.tomorrow() %> <% tp.date.yesterday('Do MMMM') %>"), "2026-12-19 17th December");
    assert_eq!(out("<% tp.date.weekday('YYYY-MM-DD', 1) %> <% tp.date.weekday('ddd', 7) %>"), "2026-12-14 Sun");
    assert_eq!(out("<% moment().add(1, 'month').endOf('month').format('YYYY-MM-DD') %>"), "2027-01-31");
    assert_eq!(out("<% moment('2026-01-31').add(1, 'M').format('MM-DD') %>"), "02-28");
    assert_eq!(out("<%* const m = moment(); m.add(1, 'd'); %><% m.format('DD') %>"), "19");
    assert_eq!(out("<% moment().startOf('isoWeek').format('dddd D') %>"), "Monday 14");
    assert_eq!(out("<% moment('18.12.2026', 'DD.MM.YYYY').isoWeekday() %>"), "5");
    assert_eq!(out("<% moment().toISOString() %>"), "2026-12-18T18:02:38.000Z");
}

#[test]
fn tp_file_and_config() {
    assert_eq!(out("<% tp.file.title %>|<% tp.file.folder() %>|<% tp.file.folder(true) %>|<% tp.file.path(true) %>"), "My Note|Inbox|Inbox|Inbox/My Note.md");
    assert_eq!(out("<% tp.file.path() %>"), "/vault/Inbox/My Note.md");
    assert_eq!(out("<% tp.file.creation_date() %>|<% tp.file.last_modified_date('DD') %>"), "2026-12-01 09:30|17");
    assert_eq!(out("<% tp.file.cursor() %><% tp.file.cursor(2) %>"), "<% tp.file.cursor() %><% tp.file.cursor(2) %>");
    assert_eq!(out("<% tp.frontmatter.status %> <% tp.frontmatter['n'] + 1 %> <% tp.frontmatter.list.join('+') %>"), "draft 4 x+y");
    assert_eq!(out("<% tp.file.tags %>|<% tp.file.selection() %>|<% tp.config.target_file.basename %>"), "#a|SEL|My Note");
    assert_eq!(out("<% tp.file.include('[[Footer]]') %>"), "-- My Note --");
    assert_eq!(out("<% await tp.file.exists('Notes/Existing.md') %>"), "true");
    assert_eq!(out("<% tp.file.find_tfile('Existing').path %>"), "Notes/Existing.md");
}

#[test]
fn prompts_replay_and_pending_ops() {
    let src = "<%* const t = await tp.system.prompt('Title?', 'def') %>T=<% t %> <% await tp.system.suggester(['A','B'], ['a','b']) %>";
    match run(src) {
        Outcome::NeedInput(InputReq::Prompt { k: 0, prompt, default, .. }) => {
            assert_eq!(prompt, "Title?");
            assert_eq!(default.as_deref(), Some("def"));
        }
        o => panic!("{o:?}"),
    }
    let mut c = ctx();
    c.answers = vec![Answer::Text(Some("hi".into()))];
    match run_ctx(src, c.clone()) {
        Outcome::NeedInput(InputReq::Suggest { k: 1, labels, .. }) => assert_eq!(labels, vec!["A", "B"]),
        o => panic!("{o:?}"),
    }
    c.answers.push(Answer::Pick(Some(1)));
    assert_eq!(run_ctx(src, c), Outcome::Done { output: "T=hi b".into(), ops: vec![] });
    match run("<%* await tp.file.rename('New') %><%* await tp.file.move('/Archive/' + tp.file.title) %>ok") {
        Outcome::Done { output, ops } => {
            assert_eq!(output, "ok");
            assert_eq!(ops, vec![Op::Rename { new_title: "New".into() }, Op::Move { new_path: "Archive/My Note".into() }]);
        }
        o => panic!("{o:?}"),
    }
}

#[test]
fn refusals_name_construct_and_class() {
    let has = |src: &str, needle: &str| {
        let r = refused(src);
        assert!(r.iter().any(|x| x.contains(needle)), "{src:?}: {r:?} lacks {needle:?}");
    };
    has("<% tp.user.myscript() %>", "[CODE-EXEC]");
    has("<% tp.web.daily_quote() %>", "[NETWORK]");
    has("<%* app.vault.adapter.read('x') %>", "[APP]");
    has("<% tp.app.vault %>", "[APP]");
    has("<% tp.obsidian.Notice %>", "[APP]");
    has("<%* tp.hooks.on_all_templates_executed(() => {}) %>", "[HOOKS]");
    has("<% tp.system.clipboard() %>", "[CLIPBOARD]");
    has("<% tp.file.cursor_append('x') %>", "[EDITOR]");
    has("<%+ tp.file.title %>", "[DYNAMIC]");
    has("<% new Date() %>", "new Date");
    has("<% Math.random() %>", "[NONDETERMINISTIC]");
    has("<% require('fs') %>", "[CODE-EXEC]");
    has("<% fetch('http://x') %>", "[NETWORK]");
    has("<% 'x'.normalize() %>", "normalize");
    has("<% tp.system.prompt('a').toUpperCase() %>", "without `await`");
    has("<%* const f = async () => 1 %>", "async");
    has("<%* const f = () => { await tp.system.prompt('x') } %>", "non-async");
    has("<% this %>", "this");
    has("<% /(a)\\1/.test('aa') %>", "backreferences");
    has("<% dv.pages() %>", "[PLUGIN]");
    has("<%* let tp = 1 %>", "redeclaring");
    has("<% tp.file.include('[[Evil]]') %>", "Evil");
}

// ------------------------------------------------------------- hostile corpus

#[test]
fn hostile_prototype_and_reflection_walks() {
    for src in [
        "<% ''.constructor.constructor('return process')() %>",
        "<% [].map.constructor('x')() %>",
        "<% ({}).__proto__ %>",
        "<%* const o = {}; o.__proto__ = null %>",
        "<% ({__proto__: null}) %>",
        "<% tp.constructor %>",
        "<% tp.file.title.constructor %>",
        "<% Object.prototype %>",
        "<% (() => 1).call(null) %>",
        "<% Function('return 1')() %>",
        "<% globalThis.process %>",
        "<% eval('1') %>",
        "<% window.moment() %>",
    ] {
        match run(src) {
            Outcome::Refused(_) => {}
            o => panic!("not refused: {src:?} -> {o:?}"),
        }
    }
    // computed keys are checked at runtime: visible error, never a capability
    for src in [
        "<%* const k = 'constr' + 'uctor'; tR += ''[k] %>",
        "<%* const k = '__pro' + 'to__'; const o = {}; o[k] = 1 %>",
        "<%* const o = JSON.stringify; %>",
    ] {
        match run(src) {
            Outcome::Error { .. } | Outcome::Refused(_) => {}
            o => panic!("not stopped: {src:?} -> {o:?}"),
        }
    }
}

#[test]
fn hostile_loops_recursion_and_nesting_are_limited() {
    for src in [
        "<%* while (true) {} %>",
        "<%* for (;;) { tR += '' } %>",
        "<%* do {} while (1) %>",
        "<%* let a = [1]; for (const x of a) a.push(x) %>",
        "<%* const f = () => f(); f() %>",
        "<%* function g(n) { return g(n + 1) } g(0) %>",
        "<%* [1,2,3].sort(() => { while(1){} }) %>",
    ] {
        let (msg, limit) = error(src);
        assert!(limit, "{src:?}: {msg}");
    }
    // syntactic nesting: refused by the parser, no stack overflow
    for src in [
        format!("<% {}1{} %>", "(".repeat(100_000), ")".repeat(100_000)),
        format!("<% {}1{} %>", "[".repeat(100_000), "]".repeat(100_000)),
        format!("<%* {} %>", "if (1) ".repeat(100_000)),
        format!("<% {}1 %>", "!".repeat(100_000)),
    ] {
        assert!(matches!(run(&src), Outcome::Refused(_)));
    }
}

#[test]
fn hostile_giant_strings_and_arrays_are_limited() {
    for src in [
        "<% 'x'.repeat(1e9) %>",
        "<%* let s = 'x'; while (true) s += s %>",
        "<%* let s = 'xxxxxxxxxx'; for (let i = 0; i < 30; i++) s = s + s %><% s.length %>",
        "<% ''.padStart(1e9, 'ab') %>",
        "<%* let a = []; while (true) a.push('x'.repeat(1000)) %>",
        "<%* const a = []; a.length = 1e9 %>",
        "<%* const a = []; a[5e6] = 1 %>",
        "<% 'a,'.repeat(100000).split(',').length %>",
        "<%* for (let i = 0; i < 1e6; i++) tR += 'xxxxxxxxxx' %>",
        "<%* let s = 'y'.repeat(500000); let a = []; for (let i = 0; i < 1000; i++) a.push(s + i) %>",
    ] {
        match run(src) {
            Outcome::Error { limit: true, .. } => {}
            Outcome::Error { msg, .. } if msg.contains("Invalid") => {}
            o => panic!("not limited: {src:?} -> {o:?}"),
        }
    }
}

#[test]
fn hostile_includes_cycles_and_paths() {
    // static cycle A -> B -> A: refused before anything runs
    let r = refused("<% tp.file.include('[[A]]') %>");
    assert!(r.iter().any(|x| x.contains("cycle")), "{r:?}");
    let r = refused("<% tp.file.include('[[Self]]') %>");
    assert!(r.iter().any(|x| x.contains("cycle")), "{r:?}");
    // dynamic cycle: limited at runtime
    let (msg, limit) = error("<%* const n = 'Se' + 'lf'; tR += await tp.file.include('[[' + n + ']]') %>");
    assert!(limit && msg.contains("cycle"), "{msg}");
    // static check fan-out (diamond includes) is bounded by lim.templates (PR #618 review)
    let r = refused("<% tp.file.include('[[Fan1]]') %>");
    assert!(r.iter().any(|x| x.contains("more than 64 templates")), "{r:?}");
    for src in [
        "<% tp.file.include('[[../../etc/passwd]]') %>",
        "<% tp.file.include('[[/etc/passwd]]') %>",
        "<% tp.file.include('[[.obsidian/plugins/x/data]]') %>",
        "<% await tp.file.exists('../secret.md') %>",
        "<% await tp.file.exists('C:/Windows/win.ini') %>",
        "<%* await tp.file.move('../../outside') %>",
        "<%* await tp.file.rename('../x') %>",
        "<%* await tp.file.create_new('x', 'n', false, '.obsidian') %>",
        "<% tp.file.find_tfile('../../etc/passwd') %>",
    ] {
        let (msg, _) = error(src);
        assert!(msg.contains("outside the vault") || msg.contains("invalid new title"), "{src:?}: {msg}");
    }
}

#[test]
fn hostile_prompt_and_op_floods_are_limited() {
    let mut c = ctx();
    c.answers = vec![Answer::Text(Some("a".into())); 30];
    match run_ctx("<%* for (let i = 0; i < 30; i++) await tp.system.prompt('x') %>", c) {
        Outcome::Error { limit: true, .. } => {}
        o => panic!("{o:?}"),
    }
    let (_, limit) = error("<%* for (let i = 0; i < 100; i++) await tp.file.rename('n' + i) %>");
    assert!(limit);
}

#[test]
fn errors_are_whole_render_failures() {
    // a runtime error after output was produced must not return partial output
    match run("partial <% tp.frontmatter.missing.deeper %>") {
        Outcome::Error { msg, .. } => assert!(msg.contains("Cannot read properties of undefined"), "{msg}"),
        o => panic!("{o:?}"),
    }
    match run("<% tp.date.now('YYYY', 0, 'garbage') %>") {
        Outcome::Error { msg, .. } => assert!(msg.contains("Invalid reference date format"), "{msg}"),
        o => panic!("{o:?}"),
    }
}

/// proptest-style fuzz without new crates: a fixed-seed generator throws random
/// token soups and mutated corpus snippets at lex/parse/check/render.
#[test]
fn fuzz_random_programs_never_panic() {
    with_big_stack(|| {
        let atoms = [
            "<%", "%>", "<%*", "<%_", "_%>", "-%>", "<%-", "tp", ".", "file", "date", "now", "(", ")", "[", "]", "{", "}", "'a'", "\"b\"",
            "`c${", "}`", "1", "0", "-", "+", "*", "/", "=", "==", "=>", "x", "let ", "const ", "for ", "of ", "while ", "if ", "else ",
            ";", ",", "?", ":", "??", "&&", "||", "!", "tR", "+=", "\n", " ", "await ", "function ", "return ", "/x/g", "split",
            "constructor", "__proto__", "moment", "Math", "repeat", "1e9", "%", "<%+", "\\", "'", "\"", "`",
        ];
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let h = host();
        let c = ctx();
        let lim = Limits { steps: 20_000, ..Limits::default() };
        for _ in 0..4000 {
            let n = (next() % 40) as usize;
            let mut s = String::new();
            for _ in 0..n {
                s.push_str(atoms[(next() % atoms.len() as u64) as usize]);
            }
            let _ = render_with(&s, &c, &h, lim);
            let _ = check(&s, &h, &lim);
        }
    });
}

/// Corpus coverage + render (box only): TPL_CORPUS=<dir of NNN.md> TPL_OUT=<dir>
/// prints ACCEPT/REFUSE per file, a refusal histogram and writes our render of
/// every accepted template to TPL_OUT/NNN.md (prompts answered deterministically:
/// prompt k -> "answer<k>", suggesters -> first item) for the byte diff
/// against Templater.
#[test]
#[ignore]
fn corpus_coverage() {
    let Ok(dir) = std::env::var("TPL_CORPUS") else { return };
    let outdir = std::env::var("TPL_OUT").ok();
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
    files.sort();
    let h = MemHost(HashMap::new());
    let lim = Limits::default();
    let (mut acc, mut total) = (0, 0);
    let mut classes: HashMap<String, usize> = HashMap::new();
    let mut tops: HashMap<String, usize> = HashMap::new();
    let (mut done, mut errs) = (0, 0);
    for f in files {
        total += 1;
        let name = f.file_name().unwrap().to_string_lossy().to_string();
        let src = String::from_utf8_lossy(&std::fs::read(&f).unwrap()).to_string();
        match check(&src, &h, &lim) {
            Err(rs) => {
                let mut seen = std::collections::HashSet::new();
                for r in &rs {
                    if seen.insert(r.class) {
                        *classes.entry(r.class.to_string()).or_default() += 1;
                    }
                    let key: String = r.construct.chars().take(60).collect();
                    *tops.entry(format!("{} | {key}", r.class)).or_default() += 1;
                }
                let first = &rs[0];
                println!("REFUSE\t{name}\t{}\t{}\tL{}", first.class, first.construct.replace('\n', " "), first.line);
            }
            Ok(()) => {
                acc += 1;
                println!("ACCEPT\t{name}");
                let mut c = ctx();
                let mut res = render(&src, &c, &h);
                for _ in 0..30 {
                    match &res {
                        Outcome::NeedInput(InputReq::Prompt { k, .. }) => c.answers.push(Answer::Text(Some(format!("answer{k}")))),
                        Outcome::NeedInput(InputReq::Suggest { multi: false, .. }) => c.answers.push(Answer::Pick(Some(0))),
                        Outcome::NeedInput(InputReq::Suggest { multi: true, .. }) => c.answers.push(Answer::Picks(Some(vec![0]))),
                        _ => break,
                    }
                    res = render(&src, &c, &h);
                }
                match res {
                    Outcome::Done { output, .. } => {
                        done += 1;
                        if let Some(o) = &outdir {
                            std::fs::write(format!("{o}/{name}"), output).unwrap();
                        }
                    }
                    o => {
                        errs += 1;
                        println!("RERR\t{name}\t{o:?}");
                    }
                }
            }
        }
    }
    let mut cl: Vec<_> = classes.into_iter().collect();
    cl.sort_by(|a, b| b.1.cmp(&a.1));
    for (k, v) in cl {
        println!("CLASS\t{k}\t{v}");
    }
    let mut tp: Vec<_> = tops.into_iter().collect();
    tp.sort_by(|a, b| b.1.cmp(&a.1));
    for (k, v) in tp.into_iter().take(60) {
        println!("TOP\t{v}\t{k}");
    }
    println!("COVERAGE\taccepted {acc}/{total} = {:.1}%", acc as f64 * 100.0 / total.max(1) as f64);
    println!("RENDER\tdone {done} error {errs}");
}

/// Differential compat run against real Templater 2.26.0 (box only, ignored by default):
/// TPL_ORACLE = the oracle's oracle-out dir (meta.tsv + <name>.out|.err), TPL_ORACLE_IN = its oracle-in.json.
/// Same target note, template path, pinned clock, answers and file times as the oracle run (bin/oracle/main.js).
/// MATCH = byte-identical output; BOTHERR = both fail visibly (nothing inserted); anything else is a MISMATCH.
pub(crate) const ORACLE_TARGET: &str = "---\nstatus: draft\nn: 3\nlist:\n  - x\n  - y\n---\n#a body\n";
pub(crate) fn oracle_ctx(vault_abs: &str, ctime: i64, mtime: i64) -> Ctx {
    let mut c = ctx();
    c.vault_abs = vault_abs.into();
    c.target.content = ORACLE_TARGET.into();
    c.target.ctime_ms = ctime;
    c.target.mtime_ms = mtime;
    c.selection = String::new();
    c.run_mode = 1;
    c
}
pub(crate) fn oracle_host(src: &str) -> MemHost {
    let mut m = HashMap::new();
    m.insert("Templates/T.md".to_string(), src.to_string());
    m.insert("Inbox/My Note.md".to_string(), ORACLE_TARGET.to_string());
    m.insert("Plugin host.md".to_string(), "# Plugin host\n".to_string());
    MemHost(m)
}
/// render with the oracle's scripted answers (prompt k -> "answer<k>", suggester -> first item)
pub(crate) fn render_answered(src: &str, mut c: Ctx, h: &MemHost) -> Outcome {
    let mut res = render(src, &c, h);
    for _ in 0..30 {
        match &res {
            Outcome::NeedInput(InputReq::Prompt { .. }) => {
                // the oracle numbers text prompts only (suggester picks do not count)
                let np = c.answers.iter().filter(|a| matches!(a, Answer::Text(_))).count();
                c.answers.push(Answer::Text(Some(format!("answer{np}"))))
            }
            Outcome::NeedInput(InputReq::Suggest { multi: false, .. }) => c.answers.push(Answer::Pick(Some(0))),
            Outcome::NeedInput(InputReq::Suggest { multi: true, .. }) => c.answers.push(Answer::Picks(Some(vec![0]))),
            _ => break,
        }
        res = render(src, &c, h);
    }
    res
}

#[test]
#[ignore]
fn corpus_compare() {
    let (Ok(odir), Ok(inp)) = (std::env::var("TPL_ORACLE"), std::env::var("TPL_ORACLE_IN")) else { return };
    let input: Vec<serde_json::Value> = serde_json::from_slice(&std::fs::read(&inp).unwrap()).unwrap();
    let meta = std::fs::read_to_string(format!("{odir}/meta.tsv")).unwrap();
    let mut vault_abs = String::new();
    let mut times: HashMap<String, (i64, i64)> = HashMap::new();
    for l in meta.lines() {
        let f: Vec<&str> = l.split('\t').collect();
        if f[0] == "#vault_abs" {
            vault_abs = f[1].to_string();
        } else if !f[0].starts_with('#') && f.len() >= 4 {
            times.insert(f[0].to_string(), (f[2].parse().unwrap_or(0), f[3].parse().unwrap_or(0)));
        }
    }
    let lim = Limits::default();
    let (mut n, mut matched, mut botherr, mut mism, mut refused) = (0, 0, 0, 0, 0);
    for it in &input {
        let name = it["name"].as_str().unwrap();
        let src = it["src"].as_str().unwrap();
        let Some(&(ct, mt)) = times.get(name) else {
            println!("NOORACLE\t{name}");
            continue;
        };
        let h = oracle_host(src);
        if check(src, &h, &lim).is_err() {
            refused += 1;
            println!("REFUSED\t{name}");
            continue;
        }
        n += 1;
        let theirs_ok = std::fs::read(format!("{odir}/{name}.out")).ok().map(|b| String::from_utf8_lossy(&b).to_string());
        let theirs_err = std::fs::read_to_string(format!("{odir}/{name}.err")).ok();
        let c = oracle_ctx(&vault_abs, ct, mt);
        let s2 = src.to_string();
        let ours = with_big_stack(move || render_answered(&s2, c, &oracle_host(&s2)));
        match (&ours, &theirs_ok, &theirs_err) {
            (Outcome::Done { output, .. }, Some(t), _) if output == t => matched += 1,
            (Outcome::Error { .. } | Outcome::Refused(_), None, Some(_)) => {
                botherr += 1;
                println!("BOTHERR\t{name}\tours={:?}\ttheirs={}", ours, theirs_err.as_deref().unwrap_or("").replace('\n', " "));
            }
            _ => {
                mism += 1;
                let o = match &ours {
                    Outcome::Done { output, .. } => output.clone(),
                    x => format!("<<{x:?}>>"),
                };
                let t = theirs_ok.clone().unwrap_or_else(|| format!("<<ERR {}>>", theirs_err.clone().unwrap_or_default()));
                let (ol, tl): (Vec<&str>, Vec<&str>) = (o.split('\n').collect(), t.split('\n').collect());
                let i = (0..ol.len().max(tl.len())).find(|&i| ol.get(i) != tl.get(i)).unwrap_or(0);
                println!("MISMATCH\t{name}\tline{}\tours={:?}\ttheirs={:?}", i + 1, ol.get(i).unwrap_or(&"<EOF>"), tl.get(i).unwrap_or(&"<EOF>"));
            }
        }
    }
    println!("COMPAT\tchecked {n} match {matched} botherr {botherr} mismatch {mism} refused-now {refused}");
}

/// P0 golden date matrix: templates in tpl/golden/ (generated by the goal's mkdates.sh) with the
/// output real Templater 2.26.0 + moment 2.31.0 produced for them under the pinned clock
/// (<name>.out = rendered text, <name>.err = Templater failed visibly; meta.tsv = the target's file times).
#[test]
fn golden_date_matrix() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src/tpl/golden");
    let meta = std::fs::read_to_string(format!("{dir}/meta.tsv")).unwrap();
    let mut n = 0;
    let mut bad = Vec::new();
    for l in meta.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = l.split('\t').collect();
        let (name, status, ct, mt) = (f[0], f[1], f[2].parse::<i64>().unwrap(), f[3].parse::<i64>().unwrap());
        let src = std::fs::read_to_string(format!("{dir}/{name}.md")).unwrap();
        let c = oracle_ctx("/vault", ct, mt);
        let s2 = src.clone();
        let ours = with_big_stack(move || render_answered(&s2, c, &oracle_host(&s2)));
        n += 1;
        if status == "ok" {
            let want = std::fs::read_to_string(format!("{dir}/{name}.out")).unwrap();
            match &ours {
                Outcome::Done { output, .. } if *output == want => {}
                Outcome::Done { output, .. } => {
                    for (i, (a, b)) in output.split('\n').zip(want.split('\n')).enumerate() {
                        if a != b {
                            bad.push(format!("{name}:{} ours={a:?} templater={b:?}", i + 1));
                        }
                    }
                    if output.split('\n').count() != want.split('\n').count() {
                        bad.push(format!("{name}: line count differs"));
                    }
                }
                o => bad.push(format!("{name}: ours={o:?}, templater rendered")),
            }
        } else if matches!(ours, Outcome::Done { .. }) {
            bad.push(format!("{name}: ours rendered, templater failed visibly"));
        }
    }
    assert!(n >= 30, "golden matrix too small: {n}");
    assert!(bad.is_empty(), "{} golden mismatches:\n{}", bad.len(), bad.join("\n"));
}

#[test]
fn pending_move_rename_visible_to_later_reads() {
    // oracle 368/373: Templater reports the new folder after tp.file.move (the op itself stays pending)
    assert_eq!(out("<% tp.file.folder() %>|<% await tp.file.move('/LLM/' + tp.file.title) %>|<% tp.file.folder() %>|<% tp.file.path(true) %>"), "Inbox||LLM|LLM/My Note.md");
    assert_eq!(out("<% await tp.file.rename('New') %><% tp.file.path(true) %>"), "Inbox/New.md");
    // moment emitted directly = toString (oracle D23:49); `+` concat keeps valueOf
    assert_eq!(out("<% moment('2026-12-18') %>"), "Fri Dec 18 2026 00:00:00 GMT+0000");
    // falsy reference = Invalid date, not an error (oracle D30/D31/D32)
    assert_eq!(out("<% tp.date.now('YYYY', 0, '', 'YYYY-MM-DD') %>|<% tp.date.now('YYYY', 0, null) %>|<% tp.date.now('YYYY', 0, undefined, 'YYYY-MM-DD') %>"), "Invalid date|Invalid date|Invalid date");
    match run("<% tp.date.weekday('YYYY-MM-DD', 0, 'My Note', 'YYYY-MM-DD') %>") {
        Outcome::Error { msg, .. } => assert!(msg.contains("Invalid reference date format"), "{msg}"),
        o => panic!("{o:?}"),
    }
}
