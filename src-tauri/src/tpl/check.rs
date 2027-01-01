// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* tpl::check — the static allow-list checker. It walks the WHOLE program
   before anything runs and refuses (naming construct + line + class) every
   construct outside the supported subset: unknown identifiers (app, window,
   require, …), tp.* names outside the documented safe list (tp.user, tp.web,
   tp.hooks, tp.app, tp.obsidian, clipboard, …), unknown methods, `new`,
   `this`, tagged templates, `delete`, `instanceof`, async functions, labels,
   reflection names (constructor/__proto__/prototype/…), regexes the linear
   engine cannot express, and calls to Templater's async functions whose
   promise would leak into a value (missing `await`).
   Contract: check ok => the evaluator never reaches a refused node (anything
   it cannot do at runtime is a visible error, never partial output). */

use super::eval::{ARR_METHODS, FORBIDDEN_KEYS, MOMENT_METHODS, NATIVES, NATIVE_PROPS, NUM_METHODS, RE_METHODS, STR_METHODS, TP_FUNCS, TP_NS, TP_PROPS};
use super::js::*;
use super::value::compile_regex;
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub line: u32,
    pub construct: String,
    /// SYNTAX | CODE-EXEC | NETWORK | APP | PLUGIN | HOOKS | CLIPBOARD | EDITOR |
    /// DYNAMIC | NONDETERMINISTIC | UNSUPPORTED | UNKNOWN
    pub class: &'static str,
}

const EXTRA_METHODS: &[&str] = &["hasOwnProperty"];
const VALUE_NATIVES: &[&str] = &["String", "Number", "Boolean", "parseInt", "parseFloat", "isNaN", "isFinite"];

fn ident_class(n: &str) -> &'static str {
    match n {
        "app" | "window" | "document" | "globalThis" | "self" | "global" | "navigator" | "localStorage" | "electron" => "APP",
        "require" | "process" | "eval" | "Function" | "import" | "module" | "exports" | "Proxy" | "Reflect" | "WebAssembly" => "CODE-EXEC",
        "fetch" | "XMLHttpRequest" | "request" | "requestUrl" | "WebSocket" => "NETWORK",
        "dv" | "DataviewAPI" | "app.plugins" => "PLUGIN",
        "Date" | "Intl" => "UNSUPPORTED",
        _ => "UNKNOWN",
    }
}
fn tp_ns_class(ns: &str) -> &'static str {
    match ns {
        "user" => "CODE-EXEC",
        "web" => "NETWORK",
        "app" | "obsidian" => "APP",
        "hooks" => "HOOKS",
        _ => "UNKNOWN",
    }
}
fn tp_fn_class(ns: &str, f: &str) -> &'static str {
    match (ns, f) {
        ("system", "clipboard") => "CLIPBOARD",
        ("file", "cursor_append") => "EDITOR",
        _ => "UNKNOWN",
    }
}

pub struct Checker {
    declared: HashSet<String>,
    obj_keys: HashSet<String>,
    pub out: Vec<Refusal>,
    /// literal tp.file.include("[[…]]") links (checked recursively by the api)
    pub includes: Vec<(String, u32)>,
    in_func: u32,
}

fn tp_path(e: &Expr) -> Option<Vec<&str>> {
    match &e.k {
        Ek::Ident(n) if n == "tp" => Some(vec!["tp"]),
        Ek::Member(o, name, _) => {
            let mut p = tp_path(o)?;
            p.push(name.as_str());
            Some(p)
        }
        _ => None,
    }
}

fn is_tp_async(ns: &str, f: &str) -> bool {
    TP_FUNCS.iter().any(|(n, g, a)| *n == ns && *g == f && *a)
}

impl Checker {
    pub fn new() -> Checker {
        Checker { declared: HashSet::new(), obj_keys: HashSet::new(), out: Vec::new(), includes: Vec::new(), in_func: 0 }
    }

    fn refuse(&mut self, line: u32, construct: impl Into<String>, class: &'static str) {
        let construct = construct.into();
        if !self.out.iter().any(|r| r.line == line && r.construct == construct) {
            self.out.push(Refusal { line, construct, class });
        }
    }

    pub fn check(&mut self, prog: &[Stmt]) {
        for s in prog {
            self.collect_stmt(s);
        }
        for s in prog {
            self.stmt(s);
        }
    }

    // ---------------------------------------------- pass 1: declared names + object keys

    fn collect_pat(&mut self, p: &Pat) {
        match p {
            Pat::Id(n, line) => {
                if matches!(n.as_str(), "tp" | "tR") {
                    self.refuse(*line, format!("redeclaring `{n}`"), "UNSUPPORTED");
                }
                self.declared.insert(n.clone());
            }
            Pat::Expr(e) => self.collect_expr(e),
            Pat::Default(p, e) => {
                self.collect_pat(p);
                self.collect_expr(e);
            }
            Pat::Array(items, rest) => {
                for p in items.iter().flatten() {
                    self.collect_pat(p);
                }
                if let Some(r) = rest {
                    self.collect_pat(r);
                }
            }
            Pat::Object(props, rest) => {
                for (k, p) in props {
                    if let PropKey::Computed(e) = k {
                        self.collect_expr(e);
                    }
                    self.collect_pat(p);
                }
                if let Some(r) = rest {
                    self.collect_pat(r);
                }
            }
        }
    }
    fn collect_func(&mut self, f: &Func) {
        if let Some(n) = &f.name {
            self.declared.insert(n.clone());
        }
        for p in &f.params {
            self.collect_pat(p);
        }
        if let Some(r) = &f.rest {
            self.collect_pat(r);
        }
        match &f.body {
            FuncBody::Expr(e) => self.collect_expr(e),
            FuncBody::Block(b) => {
                for s in b {
                    self.collect_stmt(s);
                }
            }
        }
    }
    fn collect_stmt(&mut self, s: &Stmt) {
        match &s.k {
            Sk::Decl(_, ds) => {
                for (p, e) in ds {
                    self.collect_pat(p);
                    if let Some(e) = e {
                        self.collect_expr(e);
                    }
                }
            }
            Sk::Expr(e) | Sk::EmitExpr(e) | Sk::Throw(e) => self.collect_expr(e),
            Sk::Return(e) => {
                if let Some(e) = e {
                    self.collect_expr(e)
                }
            }
            Sk::If(c, a, b) => {
                self.collect_expr(c);
                self.collect_stmt(a);
                if let Some(b) = b {
                    self.collect_stmt(b);
                }
            }
            Sk::Block(b) => {
                for s in b {
                    self.collect_stmt(s);
                }
            }
            Sk::For(i, t, u, b) => {
                if let Some(i) = i {
                    self.collect_stmt(i);
                }
                if let Some(t) = t {
                    self.collect_expr(t);
                }
                if let Some(u) = u {
                    self.collect_expr(u);
                }
                self.collect_stmt(b);
            }
            Sk::ForOf(_, p, e, b, _) => {
                self.collect_pat(p);
                self.collect_expr(e);
                self.collect_stmt(b);
            }
            Sk::While(c, b) | Sk::DoWhile(b, c) => {
                self.collect_expr(c);
                self.collect_stmt(b);
            }
            Sk::Try(b, c, f) => {
                for s in b {
                    self.collect_stmt(s);
                }
                if let Some((p, cb)) = c {
                    if let Some(p) = p {
                        self.collect_pat(p);
                    }
                    for s in cb {
                        self.collect_stmt(s);
                    }
                }
                if let Some(f) = f {
                    for s in f {
                        self.collect_stmt(s);
                    }
                }
            }
            Sk::Switch(d, cases) => {
                self.collect_expr(d);
                for (t, b) in cases {
                    if let Some(t) = t {
                        self.collect_expr(t);
                    }
                    for s in b {
                        self.collect_stmt(s);
                    }
                }
            }
            Sk::FuncDecl(f) => self.collect_func(f),
            Sk::EmitText(_) | Sk::Break(_) | Sk::Continue(_) | Sk::Empty => {}
        }
    }
    fn collect_expr(&mut self, e: &Expr) {
        match &e.k {
            Ek::Arrow(f) | Ek::Function(f) => self.collect_func(f),
            Ek::Object(props) => {
                for p in props {
                    match p {
                        Prop::KV(k, v) => {
                            if let PropKey::Name(n) = k {
                                self.obj_keys.insert(n.clone());
                            }
                            self.collect_expr(v);
                        }
                        Prop::Method(k, f) => {
                            if let PropKey::Name(n) = k {
                                self.obj_keys.insert(n.clone());
                            }
                            self.collect_func(f);
                        }
                        Prop::Spread(v) => self.collect_expr(v),
                    }
                }
            }
            Ek::Tmpl(_, xs) | Ek::Array(xs) | Ek::Seq(xs) => {
                for x in xs {
                    self.collect_expr(x);
                }
            }
            Ek::Tagged(x) | Ek::Spread(x) | Ek::Unary(_, x) | Ek::Update(_, _, x) | Ek::Await(x) | Ek::Member(x, _, _) => self.collect_expr(x),
            Ek::Index(a, b, _) | Ek::Binary(_, a, b) | Ek::Logical(_, a, b) => {
                self.collect_expr(a);
                self.collect_expr(b);
            }
            Ek::Call(c, args, _) | Ek::New(c, args) => {
                self.collect_expr(c);
                for a in args {
                    self.collect_expr(a);
                }
            }
            Ek::Cond(a, b, c) => {
                self.collect_expr(a);
                self.collect_expr(b);
                self.collect_expr(c);
            }
            Ek::Assign(_, p, v) => {
                if let Pat::Expr(x) = p.as_ref() {
                    self.collect_expr(x);
                }
                self.collect_expr(v);
            }
            _ => {}
        }
    }

    // ---------------------------------------------- pass 2

    fn stmts(&mut self, b: &[Stmt]) {
        for s in b {
            self.stmt(s);
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        let line = s.line;
        match &s.k {
            Sk::EmitText(_) | Sk::Empty | Sk::Break(None) | Sk::Continue(None) => {}
            Sk::Break(Some(_)) | Sk::Continue(Some(_)) => self.refuse(line, "labelled break/continue", "UNSUPPORTED"),
            // `<% e %>` and expression statements: Templater awaits/ignores the top value
            Sk::EmitExpr(e) => self.expr(e, true),
            Sk::Expr(e) => self.expr(e, true),
            Sk::Throw(e) => self.expr(e, false),
            Sk::Return(e) => {
                if self.in_func == 0 {
                    self.refuse(line, "`return` at template top level", "UNSUPPORTED");
                }
                if let Some(e) = e {
                    self.expr(e, false);
                }
            }
            Sk::Decl(_, ds) => {
                for (p, e) in ds {
                    self.pat(p, true);
                    if let Some(e) = e {
                        self.expr(e, false);
                    }
                }
            }
            Sk::If(c, a, b) => {
                self.expr(c, false);
                self.stmt(a);
                if let Some(b) = b {
                    self.stmt(b);
                }
            }
            Sk::Block(b) => self.stmts(b),
            Sk::For(i, t, u, b) => {
                if let Some(i) = i {
                    self.stmt(i);
                }
                if let Some(t) = t {
                    self.expr(t, false);
                }
                if let Some(u) = u {
                    self.expr(u, true);
                }
                self.stmt(b);
            }
            Sk::ForOf(_, p, e, b, _) => {
                self.pat(p, true);
                self.expr(e, false);
                self.stmt(b);
            }
            Sk::While(c, b) | Sk::DoWhile(b, c) => {
                self.expr(c, false);
                self.stmt(b);
            }
            Sk::Try(b, c, f) => {
                self.stmts(b);
                if let Some((p, cb)) = c {
                    if let Some(p) = p {
                        self.pat(p, true);
                    }
                    self.stmts(cb);
                }
                if let Some(f) = f {
                    self.stmts(f);
                }
            }
            Sk::Switch(d, cases) => {
                self.expr(d, false);
                for (t, b) in cases {
                    if let Some(t) = t {
                        self.expr(t, false);
                    }
                    self.stmts(b);
                }
            }
            Sk::FuncDecl(f) => self.func(f),
        }
    }

    fn func(&mut self, f: &Func) {
        if f.is_async {
            self.refuse(f.line, "async function", "UNSUPPORTED");
        }
        for p in &f.params {
            self.pat(p, true);
        }
        if let Some(r) = &f.rest {
            self.pat(r, true);
        }
        self.in_func += 1;
        match &f.body {
            FuncBody::Expr(e) => self.expr(e, false),
            FuncBody::Block(b) => self.stmts(b),
        }
        self.in_func -= 1;
    }

    /// decl = binding pattern of a declaration/param (names were collected)
    fn pat(&mut self, p: &Pat, decl: bool) {
        match p {
            Pat::Id(n, line) => {
                if !decl && !self.declared.contains(n) && n != "tR" {
                    let class = if n == "tp" || NATIVES.iter().any(|(k, _)| k == n) { "UNSUPPORTED" } else { ident_class(n) };
                    self.refuse(*line, format!("assignment to `{n}`"), class);
                }
            }
            Pat::Expr(e) => {
                if tp_path(e).is_some() || matches!(&e.k, Ek::Index(o, _, _) if tp_path(o).is_some()) {
                    self.refuse(e.line, "writing into tp.*", "UNSUPPORTED");
                    return;
                }
                match &e.k {
                    Ek::Member(o, name, _) => {
                        if FORBIDDEN_KEYS.contains(&name.as_str()) {
                            self.refuse(e.line, format!("property `{name}`"), "CODE-EXEC");
                        }
                        self.expr(o, false);
                    }
                    Ek::Index(o, k, _) => {
                        self.expr(o, false);
                        self.expr(k, false);
                    }
                    Ek::Ident(n) => self.pat(&Pat::Id(n.clone(), e.line), false),
                    _ => self.refuse(e.line, "assignment target", "UNSUPPORTED"),
                }
            }
            Pat::Default(p, d) => {
                self.pat(p, decl);
                self.expr(d, false);
            }
            Pat::Array(items, rest) => {
                for p in items.iter().flatten() {
                    self.pat(p, decl);
                }
                if let Some(r) = rest {
                    self.pat(r, decl);
                }
            }
            Pat::Object(props, rest) => {
                for (k, p) in props {
                    match k {
                        PropKey::Name(n) if FORBIDDEN_KEYS.contains(&n.as_str()) => self.refuse(0, format!("property `{n}`"), "CODE-EXEC"),
                        PropKey::Computed(e) => self.expr(e, false),
                        _ => {}
                    }
                    self.pat(p, decl);
                }
                if let Some(r) = rest {
                    self.pat(r, decl);
                }
            }
        }
    }

    /// check a tp.* path used as a value (not as a call callee)
    fn tp_value(&mut self, path: &[&str], line: u32) {
        let full = path.join(".");
        if path.len() == 1 {
            self.refuse(line, "`tp` used as a value", "UNSUPPORTED");
            return;
        }
        let ns = path[1];
        if !TP_NS.contains(&ns) {
            self.refuse(line, format!("`tp.{ns}`"), tp_ns_class(ns));
            return;
        }
        if ns == "frontmatter" {
            for k in &path[2..] {
                if FORBIDDEN_KEYS.contains(k) {
                    self.refuse(line, format!("property `{k}`"), "CODE-EXEC");
                }
            }
            return;
        }
        if path.len() == 2 {
            self.refuse(line, format!("`{full}` used as a value"), "UNSUPPORTED");
            return;
        }
        let qn = format!("tp.{ns}");
        if TP_PROPS.iter().any(|(a, b)| *a == qn && *b == path[2]) {
            for k in &path[3..] {
                if FORBIDDEN_KEYS.contains(k) {
                    self.refuse(line, format!("property `{k}`"), "CODE-EXEC");
                }
            }
            if path.len() > 3 && path[1] == "config" && !matches!(path[3], "path" | "name" | "basename" | "extension") {
                self.refuse(line, format!("`{full}`"), "APP");
            }
            return;
        }
        if TP_FUNCS.iter().any(|(a, b, _)| *a == qn && *b == path[2]) {
            self.refuse(line, format!("`tp.{ns}.{}` used as a value (not called)", path[2]), "UNSUPPORTED");
            return;
        }
        self.refuse(line, format!("`tp.{ns}.{}`", path[2]), tp_fn_class(ns, path[2]));
    }

    fn method_known(&self, name: &str) -> bool {
        STR_METHODS.contains(&name)
            || ARR_METHODS.contains(&name)
            || NUM_METHODS.contains(&name)
            || MOMENT_METHODS.contains(&name)
            || RE_METHODS.contains(&name)
            || EXTRA_METHODS.contains(&name)
            || self.obj_keys.contains(name)
    }

    fn is_native(&self, n: &str) -> bool {
        !self.declared.contains(n) && NATIVES.iter().any(|(k, _)| *k == n)
    }

    /// `top`: the value is awaited by Templater or discarded (tag/statement level)
    fn expr(&mut self, e: &Expr, top: bool) {
        let line = e.line;
        match &e.k {
            Ek::Num(_) | Ek::Str(_) | Ek::Bool(_) | Ek::Null => {}
            Ek::Tmpl(_, xs) => {
                for x in xs {
                    self.expr(x, false);
                }
            }
            Ek::Tagged(_) => self.refuse(line, "tagged template literal", "UNSUPPORTED"),
            Ek::Regex(src, flags) => {
                if let Err(m) = compile_regex(src, flags) {
                    self.refuse(line, format!("regex /{src}/{flags}: {m}"), "UNSUPPORTED");
                }
            }
            Ek::Ident(n) => {
                if self.declared.contains(n) || matches!(n.as_str(), "tR" | "undefined" | "NaN" | "Infinity") {
                    return;
                }
                if n == "tp" {
                    self.refuse(line, "`tp` used as a value", "UNSUPPORTED");
                } else if VALUE_NATIVES.contains(&n.as_str()) {
                } else if NATIVES.iter().any(|(k, _)| k == n) {
                    self.refuse(line, format!("`{n}` used as a value"), "UNSUPPORTED");
                } else {
                    self.refuse(line, format!("unknown identifier `{n}`"), ident_class(n));
                }
            }
            Ek::This => self.refuse(line, "`this`", "UNSUPPORTED"),
            Ek::Hole => {}
            Ek::Array(xs) => {
                for x in xs {
                    self.expr(x, false);
                }
            }
            Ek::Object(props) => {
                for p in props {
                    match p {
                        Prop::KV(k, v) => {
                            self.prop_key(k, line);
                            self.expr(v, false);
                        }
                        Prop::Method(k, f) => {
                            self.prop_key(k, line);
                            self.func(f);
                        }
                        Prop::Spread(v) => self.expr(v, false),
                    }
                }
            }
            Ek::Spread(x) => self.expr(x, false),
            Ek::Member(o, name, _) => {
                if let Some(p) = tp_path(e) {
                    self.tp_value(&p, line);
                    return;
                }
                if FORBIDDEN_KEYS.contains(&name.as_str()) {
                    self.refuse(line, format!("property `{name}`"), "CODE-EXEC");
                    return;
                }
                if let Ek::Ident(n) = &o.k {
                    if self.is_native(n) {
                        if !NATIVE_PROPS.iter().any(|(a, b, _)| a == n && b == name) {
                            self.refuse(line, format!("`{n}.{name}`"), if n == "Math" && name == "random" { "NONDETERMINISTIC" } else { "UNSUPPORTED" });
                        }
                        return;
                    }
                }
                self.expr(o, false);
            }
            Ek::Index(o, k, _) => {
                if tp_path(o).is_some_and(|p| p.len() < 3 && p.get(1) != Some(&"frontmatter")) {
                    self.refuse(line, "computed member on tp", "UNSUPPORTED");
                    return;
                }
                if let Ek::Str(s) = &k.k {
                    if FORBIDDEN_KEYS.contains(&s.as_str()) {
                        self.refuse(line, format!("property `{s}`"), "CODE-EXEC");
                    }
                }
                if let Ek::Ident(n) = &o.k {
                    if self.is_native(n) {
                        self.refuse(line, format!("computed member on `{n}`"), "UNSUPPORTED");
                        return;
                    }
                }
                self.expr(o, false);
                self.expr(k, false);
            }
            Ek::Call(callee, args, _) => {
                self.call(callee, args, top, line);
            }
            Ek::New(c, _) => {
                let what = match &c.k {
                    Ek::Ident(n) => format!("`new {n}`"),
                    _ => "`new`".into(),
                };
                self.refuse(line, what, "UNSUPPORTED");
            }
            Ek::Unary(op, x) => {
                if matches!(*op, "delete") {
                    self.refuse(line, "`delete`", "UNSUPPORTED");
                }
                if *op == "typeof" {
                    if let Ek::Ident(_) = &x.k {
                        return; // typeof of an unknown name is "undefined", never a capability
                    }
                }
                self.expr(x, false);
            }
            Ek::Update(_, _, x) => self.pat(&Pat::Expr((**x).clone()), false),
            Ek::Binary(op, a, b) => {
                if *op == "instanceof" {
                    self.refuse(line, "`instanceof`", "UNSUPPORTED");
                }
                self.expr(a, false);
                self.expr(b, false);
            }
            Ek::Logical(_, a, b) => {
                self.expr(a, false);
                self.expr(b, false);
            }
            Ek::Cond(a, b, c) => {
                self.expr(a, false);
                self.expr(b, top);
                self.expr(c, top);
            }
            Ek::Assign(_, p, v) => {
                self.pat(p, false);
                self.expr(v, false);
            }
            Ek::Seq(xs) => {
                for x in xs {
                    self.expr(x, top);
                }
            }
            Ek::Arrow(f) | Ek::Function(f) => self.func(f),
            Ek::Await(x) => {
                if self.in_func > 0 {
                    self.refuse(line, "`await` inside a non-async function", "UNSUPPORTED");
                }
                self.expr(x, true);
            }
        }
    }

    fn prop_key(&mut self, k: &PropKey, line: u32) {
        match k {
            PropKey::Name(n) if FORBIDDEN_KEYS.contains(&n.as_str()) => self.refuse(line, format!("property `{n}`"), "CODE-EXEC"),
            PropKey::Computed(e) => self.expr(e, false),
            _ => {}
        }
    }

    fn call(&mut self, callee: &Expr, args: &[Expr], top: bool, line: u32) {
        for a in args {
            self.expr(a, false);
        }
        match &callee.k {
            Ek::Member(o, name, _) => {
                if let Some(p) = tp_path(callee) {
                    if p.len() == 3 && p[1] != "frontmatter" {
                        let (ns, f) = (p[1], p[2]);
                        if !TP_NS.contains(&ns) {
                            self.refuse(line, format!("`tp.{ns}.{f}()`"), tp_ns_class(ns));
                            return;
                        }
                        let qn = format!("tp.{ns}");
                        if !TP_FUNCS.iter().any(|(a, b, _)| *a == qn && *b == f) {
                            self.refuse(line, format!("`tp.{ns}.{f}()`"), tp_fn_class(ns, f));
                            return;
                        }
                        if is_tp_async(&qn, f) && !top {
                            self.refuse(line, format!("`tp.{ns}.{f}()` without `await` (its promise would leak into the value)"), "UNSUPPORTED");
                        }
                        if ns == "file" && f == "include" {
                            if let Some(Ek::Str(s)) = args.first().map(|a| &a.k) {
                                self.includes.push((s.clone(), line));
                            }
                        }
                        return;
                    }
                    if p.len() < 3 {
                        self.refuse(line, format!("calling `{}`", p.join(".")), "UNSUPPORTED");
                        return;
                    }
                    // method call on a tp property value (tp.file.title.split(…), tp.frontmatter.x.map(…))
                    self.tp_value(&p[..p.len() - 1], line);
                } else if let Ek::Ident(n) = &o.k {
                    if self.is_native(n) {
                        let ok = NATIVES.iter().any(|(k, ms)| k == n && ms.contains(&name.as_str()));
                        if !ok {
                            let class = if n == "Math" && name == "random" { "NONDETERMINISTIC" } else { "UNSUPPORTED" };
                            self.refuse(line, format!("`{n}.{name}()`"), class);
                        }
                        return;
                    }
                    self.expr(o, false);
                } else {
                    self.expr(o, false);
                }
                if FORBIDDEN_KEYS.contains(&name.as_str()) {
                    self.refuse(line, format!("method `{name}`"), "CODE-EXEC");
                } else if !self.method_known(name) {
                    let class = if matches!(name.as_str(), "then" | "catch" | "finally") { "UNSUPPORTED" } else { "UNKNOWN" };
                    self.refuse(line, format!("method `.{name}()`"), class);
                }
            }
            Ek::Index(o, _, _) => {
                self.expr(o, false);
                self.refuse(line, "computed method call `x[…]()`", "UNSUPPORTED");
            }
            Ek::Ident(n) => {
                if self.declared.contains(n) {
                    return;
                }
                match n.as_str() {
                    "String" | "Number" | "Boolean" | "parseInt" | "parseFloat" | "isNaN" | "isFinite" | "moment" => {}
                    _ if n == "tp" || NATIVES.iter().any(|(k, _)| k == n) => self.refuse(line, format!("calling `{n}`"), "UNSUPPORTED"),
                    _ => self.refuse(line, format!("unknown function `{n}()`"), ident_class(n)),
                }
            }
            _ => self.expr(callee, false),
        }
    }
}

impl Default for Checker {
    fn default() -> Self {
        Self::new()
    }
}
