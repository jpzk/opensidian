// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* tpl::api — the engine surface (not wired to any UI yet).

   check(src, host)  -> Ok | Refused(list)       (static; never runs anything)
   render(src, ctx, host) -> Done{output, ops} | NeedInput{req} | Refused | Error

   Rendering is a deterministic REPLAY: the UI answers a NeedInput by calling
   render again with one more entry in ctx.answers (prompts/suggesters are the
   only user round-trips; nothing else waits). MUTATING tp.file ops (rename,
   move, create_new) are never performed here: they come back as `ops` for the
   UI to confirm and apply. Every render runs on its own thread with a large
   stack, so deep (but limit-respecting) programs cannot overflow the caller. */

use super::check::{Checker, Refusal};
use crate::datefmt::Tm;
use super::eval::{Fail, Interp};
use super::js::{parse_program, Stmt};
use super::lex::lex;
use std::rc::Rc;
use std::time::Duration;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub steps: u64,
    pub time: Duration,
    pub nest: u32,
    pub calls: u32,
    /// any single string value (bytes)
    pub string: usize,
    /// rendered output (bytes)
    pub output: usize,
    /// cumulative bytes allocated for strings/arrays/objects in one render
    pub alloc: u64,
    pub array: usize,
    pub split: usize,
    pub prompts: usize,
    pub ops: usize,
    pub include_depth: usize,
    pub templates: u32,
    pub template_size: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Limits {
            steps: 1_000_000,
            time: Duration::from_secs(2),
            nest: 1500,
            calls: 64,
            string: 1 << 20,
            output: 1 << 20,
            alloc: 256 << 20,
            array: 100_000,
            split: 10_000,
            prompts: 20,
            ops: 16,
            include_depth: 8,
            templates: 64,
            template_size: 1 << 20,
        }
    }
}

/// The note the template renders into.
#[derive(Debug, Clone, Default)]
pub struct Target {
    /// vault-relative path, e.g. "Daily/2026-12-18.md"
    pub path: String,
    pub content: String,
    pub ctime_ms: i64,
    pub mtime_ms: i64,
    /// tags as Obsidian reports them ("#tag")
    pub tags: Vec<String>,
    pub frontmatter: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct Ctx {
    /// the pinned "now" (local wall clock + zone offset from the webview)
    pub now: Tm,
    /// absolute vault folder (for tp.file.path(false), like Templater)
    pub vault_abs: String,
    pub template_path: String,
    pub active_path: Option<String>,
    pub target: Target,
    pub selection: String,
    pub run_mode: i64,
    pub answers: Vec<Answer>,
}

/// Read-only vault access the engine needs (includes, find_tfile, exists).
pub trait Host: Sync {
    fn read(&self, path: &str) -> Option<String>;
    /// Obsidian link resolution (linkpath -> vault path of a file)
    fn resolve_link(&self, link: &str, from: &str) -> Option<String>;
    fn exists(&self, path: &str) -> bool;
}

#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    /// prompt result; None = cancelled
    Text(Option<String>),
    /// suggester pick (index into items); None = cancelled
    Pick(Option<usize>),
    /// multi_suggester picks; None = cancelled
    Picks(Option<Vec<usize>>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum InputReq {
    Prompt { k: usize, prompt: String, default: Option<String>, multiline: bool },
    Suggest { k: usize, labels: Vec<String>, placeholder: String, limit: Option<usize>, multi: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Rename { new_title: String },
    Move { new_path: String },
    CreateNew { template: Option<String>, content: Option<String>, filename: Option<String>, folder: Option<String>, open: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Done { output: String, ops: Vec<Op> },
    NeedInput(InputReq),
    Refused(Vec<Refusal>),
    /// runtime error or limit: nothing is inserted
    Error { line: u32, msg: String, limit: bool },
}

/// lex + parse + check one template source (no includes followed).
pub fn compile(src: &str) -> Result<Vec<Stmt>, Vec<Refusal>> {
    let pieces = lex(src).map_err(|e| vec![Refusal { line: e.line, construct: e.msg, class: "SYNTAX" }])?;
    let prog = parse_program(&pieces).map_err(|e| {
        let class = if e.msg.contains("<%+") { "DYNAMIC" } else { "SYNTAX" };
        vec![Refusal { line: e.line, construct: e.msg, class }]
    })?;
    let mut c = Checker::new();
    c.check(&prog);
    if c.out.is_empty() {
        Ok(prog)
    } else {
        Err(c.out)
    }
}

/// Static check including literal tp.file.include("[[…]]") targets (depth/cycle-limited).
pub fn check(src: &str, host: &dyn Host, lim: &Limits) -> Result<(), Vec<Refusal>> {
    on_big_stack(|| check_top(src, host, lim))
}
fn check_top(src: &str, host: &dyn Host, lim: &Limits) -> Result<(), Vec<Refusal>> {
    let mut seen = Vec::new();
    let mut reads = 1u32;
    check_rec(src, host, lim, &mut seen, 0, &mut reads)
}

/// `reads` counts every template the static walk loads (incl. the top one) against `lim.templates`, so
/// diamond/repeated includes cannot multiply check work (PR #618 review); each is size-capped too.
fn check_rec(src: &str, host: &dyn Host, lim: &Limits, stack: &mut Vec<String>, depth: usize, reads: &mut u32) -> Result<(), Vec<Refusal>> {
    let pieces = lex(src).map_err(|e| vec![Refusal { line: e.line, construct: e.msg, class: "SYNTAX" }])?;
    let prog = parse_program(&pieces).map_err(|e| {
        let class = if e.msg.contains("<%+") { "DYNAMIC" } else { "SYNTAX" };
        vec![Refusal { line: e.line, construct: e.msg, class }]
    })?;
    let mut c = Checker::new();
    c.check(&prog);
    let mut out = c.out;
    for (link, line) in c.includes {
        let t = link.trim();
        let Some(l) = t.strip_prefix("[[").and_then(|x| x.strip_suffix("]]")) else { continue };
        let l = l.split('|').next().unwrap_or(l);
        let Some(path) = host.resolve_link(l, "") else { continue }; // runtime error, visible
        if stack.contains(&path) {
            out.push(Refusal { line, construct: format!("include cycle via {path}"), class: "UNSUPPORTED" });
            continue;
        }
        if depth + 1 > lim.include_depth {
            out.push(Refusal { line, construct: format!("include depth above {}", lim.include_depth), class: "UNSUPPORTED" });
            continue;
        }
        *reads += 1;
        if *reads > lim.templates {
            out.push(Refusal { line, construct: format!("more than {} templates in one render", lim.templates), class: "UNSUPPORTED" });
            break;
        }
        if let Some(s) = host.read(&path) {
            if s.len() > lim.template_size {
                out.push(Refusal { line, construct: format!("included {path} larger than {} bytes", lim.template_size), class: "UNSUPPORTED" });
                continue;
            }
            stack.push(path.clone());
            if let Err(rs) = check_rec(&s, host, lim, stack, depth + 1, reads) {
                for r in rs {
                    out.push(Refusal { line, construct: format!("in included {path} (line {}): {}", r.line, r.construct), class: r.class });
                }
            }
            stack.pop();
        }
    }
    if out.is_empty() {
        Ok(())
    } else {
        Err(out)
    }
}

/// Render with default limits.
pub fn render(src: &str, ctx: &Ctx, host: &dyn Host) -> Outcome {
    render_with(src, ctx, host, Limits::default())
}

pub fn render_with(src: &str, ctx: &Ctx, host: &dyn Host, lim: Limits) -> Outcome {
    on_big_stack(|| render_inner(src, ctx, host, lim))
}

fn render_inner(src: &str, ctx: &Ctx, host: &dyn Host, lim: Limits) -> Outcome {
    if src.len() > lim.template_size {
        return Outcome::Error { line: 0, msg: format!("template larger than {} bytes", lim.template_size), limit: true };
    }
    let prog = match compile(src) {
        Ok(p) => p,
        Err(r) => return Outcome::Refused(r),
    };
    let mut seen = vec![ctx.template_path.clone()];
    if let Err(r) = check_rec(src, host, &lim, &mut seen, 0, &mut 1u32) {
        return Outcome::Refused(r);
    }
    let mut it = Interp::new(ctx, host, lim);
    match it.run_program(Rc::new(prog)) {
        Ok(output) => Outcome::Done { output, ops: it.ops },
        Err(Fail::Need(req)) => Outcome::NeedInput(req),
        Err(Fail::Limit(m)) => Outcome::Error { line: 0, msg: m, limit: true },
        Err(Fail::Unsupported(m, line)) => Outcome::Error { line, msg: format!("unsupported: {m}"), limit: false },
        Err(Fail::Js(m, line)) => Outcome::Error { line, msg: m, limit: false },
        Err(Fail::Throw(v, line)) => {
            let msg = match &v {
                super::value::V::Str(s) => s.to_string(),
                _ => "uncaught exception".to_string(),
            };
            Outcome::Error { line, msg, limit: false }
        }
    }
}

/// Run `f` on a thread with a 256 MiB stack (reserved, not committed).
pub fn with_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .name("tpl-engine".into())
        .stack_size(256 << 20)
        .spawn(f)
        .expect("spawn tpl thread")
        .join()
        .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

/// Run `f` on a scoped thread with a 256 MiB stack: parse/check/eval recurse
/// (bounded by MAX_NEST and Limits::nest), which must never overflow the
/// caller's (e.g. a 2 MiB Tauri/test worker) stack.
fn on_big_stack<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .name("tpl-engine".into())
            .stack_size(256 << 20)
            .spawn_scoped(s, f)
            .expect("spawn tpl thread")
            .join()
            .unwrap_or_else(|p| std::panic::resume_unwind(p))
    })
}
