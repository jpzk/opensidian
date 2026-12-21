// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* tpl::eval — tree-walking evaluator for CHECKED template programs.

   The whole template is one program (Templater's model): text runs append to
   `tR`, `<% e %>` appends e, `<%* … %>` statements run inline and share one
   variable scope. Values follow ECMAScript semantics for the supported subset
   (crate::tpl::value). There is no eval, no JS engine and no reflection: the
   only reachable host capabilities are the tp.* functions implemented here.

   Limits (DESIGN §4) are checked as we go and abort the render with a
   visible error (never partial output): steps, wall time, call depth, eval
   nesting, string/output size, cumulative allocation, include depth/count,
   prompts, pending ops. Limit errors are NOT catchable by template try/catch. */

use super::api::{Answer, Ctx, Host, InputReq, Limits, Op};
use super::date::{js_num_to_string, js_to_number, parse_float, Dt, Duration};
use super::js::*;
use super::value::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

// ------------------------------------------------------------ scopes

pub struct Closure {
    pub f: Rc<Func>,
    pub env: Env,
    pub arrow: bool,
}
impl std::fmt::Debug for Closure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Closure(line {})", self.f.line)
    }
}

pub type Env = Rc<Scope>;
pub struct Scope {
    vars: RefCell<Vec<(String, Bind)>>,
    parent: Option<Env>,
    func: bool,
}
struct Bind {
    v: V,
    konst: bool,
}
impl Scope {
    fn new(parent: Option<&Env>, func: bool) -> Env {
        Rc::new(Scope { vars: RefCell::new(Vec::new()), parent: parent.cloned(), func })
    }
    fn declare(&self, n: &str, v: V, konst: bool) {
        let mut vs = self.vars.borrow_mut();
        if let Some(b) = vs.iter_mut().find(|(k, _)| k == n) {
            b.1 = Bind { v, konst };
        } else {
            vs.push((n.to_string(), Bind { v, konst }));
        }
    }
    fn has_own(&self, n: &str) -> bool {
        self.vars.borrow().iter().any(|(k, _)| k == n)
    }
}
fn lookup(env: &Env, n: &str) -> Option<V> {
    let mut s = Some(env.clone());
    while let Some(sc) = s {
        if let Some((_, b)) = sc.vars.borrow().iter().find(|(k, _)| k == n) {
            return Some(b.v.clone());
        }
        s = sc.parent.clone();
    }
    None
}
/// Ok(true) assigned, Ok(false) not found, Err = const
fn assign_var(env: &Env, n: &str, v: V) -> Result<bool, ()> {
    let mut s = Some(env.clone());
    while let Some(sc) = s {
        if let Some((_, b)) = sc.vars.borrow_mut().iter_mut().find(|(k, _)| k == n) {
            if b.konst {
                return Err(());
            }
            b.v = v;
            return Ok(true);
        }
        s = sc.parent.clone();
    }
    Ok(false)
}
fn func_scope(env: &Env) -> Env {
    let mut s = env.clone();
    loop {
        if s.func {
            return s;
        }
        match s.parent.clone() {
            Some(p) => s = p,
            None => return s,
        }
    }
}

// ------------------------------------------------------------ control

#[derive(Debug)]
pub enum Fail {
    /// a JS-level exception (catchable by template try/catch)
    Throw(V, u32),
    /// a JS TypeError/ReferenceError/RangeError-equivalent (catchable)
    Js(String, u32),
    /// a resource limit (NOT catchable)
    Limit(String),
    /// the render needs a user answer (NOT catchable)
    Need(InputReq),
    /// a construct the engine does not implement (NOT catchable)
    Unsupported(String, u32),
}

pub enum Ctl {
    F(Fail),
    Break,
    Continue,
    Ret(V),
    /// optional-chain short circuit
    Short,
}
impl From<Fail> for Ctl {
    fn from(f: Fail) -> Ctl {
        Ctl::F(f)
    }
}
pub type R<T> = Result<T, Ctl>;

/// a resolved assignment target: variable, or (object, original key value, property key)
enum Place {
    Var(String),
    Prop(V, V, String),
}

fn js<T>(line: u32, m: impl Into<String>) -> R<T> {
    Err(Ctl::F(Fail::Js(m.into(), line)))
}
fn unsup<T>(line: u32, m: impl Into<String>) -> R<T> {
    Err(Ctl::F(Fail::Unsupported(m.into(), line)))
}

pub const FORBIDDEN_KEYS: &[&str] = &[
    "constructor", "__proto__", "prototype", "__defineGetter__", "__defineSetter__", "__lookupGetter__", "__lookupSetter__",
    "caller", "callee", "arguments", "call", "apply", "bind",
];
const OBJ_PROTO: &[&str] = &["toString", "valueOf", "hasOwnProperty", "isPrototypeOf", "propertyIsEnumerable", "toLocaleString"];

pub const STR_METHODS: &[&str] = &[
    "at", "charAt", "charCodeAt", "codePointAt", "concat", "endsWith", "includes", "indexOf", "lastIndexOf", "match", "padEnd",
    "padStart", "repeat", "replace", "replaceAll", "search", "slice", "split", "startsWith", "substring", "substr",
    "toLowerCase", "toUpperCase", "toString", "trim", "trimEnd", "trimStart", "valueOf",
];
pub const ARR_METHODS: &[&str] = &[
    "at", "concat", "every", "fill", "filter", "find", "findIndex", "findLast", "findLastIndex", "flat", "flatMap", "forEach",
    "includes", "indexOf", "join", "lastIndexOf", "map", "pop", "push", "reduce", "reduceRight", "reverse", "shift", "slice",
    "some", "sort", "splice", "unshift", "toString",
];
pub const NUM_METHODS: &[&str] = &["toFixed", "toString", "valueOf"];
pub const MOMENT_METHODS: &[&str] = &[
    "add", "subtract", "format", "clone", "startOf", "endOf", "day", "days", "weekday", "isoWeekday", "date", "dates", "month",
    "months", "year", "years", "hour", "hours", "minute", "minutes", "second", "seconds", "millisecond", "milliseconds", "week",
    "weeks", "isoWeek", "isoWeeks", "quarter", "quarters", "dayOfYear", "weekYear", "isoWeekYear", "get", "set", "diff",
    "isBefore", "isAfter", "isSame", "isSameOrBefore", "isSameOrAfter", "isValid", "valueOf", "unix", "toISOString",
    "toString", "daysInMonth", "isLeapYear",
];
pub const RE_METHODS: &[&str] = &["test"];
/// global builtins: name -> callable members
pub const NATIVES: &[(&str, &[&str])] = &[
    ("Math", &["abs", "ceil", "floor", "round", "trunc", "sign", "min", "max", "pow", "sqrt"]),
    ("JSON", &["stringify"]),
    ("Array", &["isArray", "from"]),
    ("Object", &["keys", "values", "entries", "fromEntries", "assign"]),
    ("Number", &["isInteger", "isFinite", "isNaN", "parseInt", "parseFloat"]),
    ("String", &[]),
    ("Boolean", &[]),
    ("parseInt", &[]),
    ("parseFloat", &[]),
    ("isNaN", &[]),
    ("isFinite", &[]),
    ("moment", &[]),
];
pub const NATIVE_PROPS: &[(&str, &str, f64)] = &[
    ("Math", "PI", std::f64::consts::PI),
    ("Math", "E", std::f64::consts::E),
    ("Number", "MAX_SAFE_INTEGER", 9007199254740991.0),
    ("Number", "MIN_SAFE_INTEGER", -9007199254740991.0),
];

/// tp functions: (namespace, name, async-in-Templater)
pub const TP_FUNCS: &[(&str, &str, bool)] = &[
    ("tp.date", "now", false),
    ("tp.date", "tomorrow", false),
    ("tp.date", "yesterday", false),
    ("tp.date", "weekday", false),
    ("tp.file", "creation_date", false),
    ("tp.file", "last_modified_date", false),
    ("tp.file", "cursor", false),
    ("tp.file", "folder", false),
    ("tp.file", "path", false),
    ("tp.file", "selection", false),
    ("tp.file", "find_tfile", false),
    ("tp.file", "exists", true),
    ("tp.file", "include", true),
    ("tp.file", "create_new", true),
    ("tp.file", "rename", true),
    ("tp.file", "move", true),
    ("tp.system", "prompt", true),
    ("tp.system", "suggester", true),
    ("tp.system", "multi_suggester", true),
];
pub const TP_PROPS: &[(&str, &str)] = &[
    ("tp.file", "title"),
    ("tp.file", "content"),
    ("tp.file", "tags"),
    ("tp.config", "template_file"),
    ("tp.config", "target_file"),
    ("tp.config", "active_file"),
    ("tp.config", "run_mode"),
];
pub const TP_NS: &[&str] = &["date", "file", "system", "config", "frontmatter"];

// ------------------------------------------------------------ interpreter

pub struct Interp<'a> {
    pub ctx: &'a Ctx,
    pub host: &'a dyn Host,
    pub lim: Limits,
    steps: u64,
    start: Instant,
    depth: u32,
    calls: u32,
    alloc: u64,
    pub ops: Vec<Op>,
    pub answers_used: usize,
    pub include_stack: Vec<String>,
    pub templates: u32,
    fcache: HashMap<usize, Rc<Func>>,
    recache: HashMap<usize, regex::Regex>,
    progs: Vec<Rc<Vec<Stmt>>>,
    pub now: Dt,
    frontmatter: V,
    /// target path as Templater sees it after pending rename/move ops (oracle 368/373:
    /// tp.file.folder() after tp.file.move reports the NEW folder; the real move stays a pending op)
    tpath: String,
}

impl<'a> Interp<'a> {
    pub fn new(ctx: &'a Ctx, host: &'a dyn Host, lim: Limits) -> Interp<'a> {
        let now = Dt::from_tm(&ctx.now);
        let frontmatter = json_to_v(&ctx.target.frontmatter, 0);
        Interp {
            ctx,
            host,
            lim,
            steps: 0,
            start: Instant::now(),
            depth: 0,
            calls: 0,
            alloc: 0,
            ops: Vec::new(),
            answers_used: 0,
            include_stack: vec![ctx.template_path.clone()],
            templates: 1,
            fcache: HashMap::new(),
            recache: HashMap::new(),
            progs: Vec::new(),
            now,
            frontmatter,
            tpath: ctx.target.path.clone(),
        }
    }

    fn tick(&mut self) -> Result<(), Fail> {
        self.steps += 1;
        if self.steps > self.lim.steps {
            return Err(Fail::Limit(format!("evaluation step limit ({}) exceeded", self.lim.steps)));
        }
        if self.steps & 1023 == 0 && self.start.elapsed() > self.lim.time {
            return Err(Fail::Limit(format!("time limit ({} ms) exceeded", self.lim.time.as_millis())));
        }
        Ok(())
    }
    fn enter(&mut self) -> Result<(), Fail> {
        self.depth += 1;
        if self.depth > self.lim.nest {
            return Err(Fail::Limit(format!("evaluation nested deeper than {}", self.lim.nest)));
        }
        Ok(())
    }
    fn charge(&mut self, bytes: usize) -> Result<(), Fail> {
        if bytes > self.lim.string {
            return Err(Fail::Limit(format!("string longer than {} bytes", self.lim.string)));
        }
        self.alloc += bytes as u64 + 16;
        if self.alloc > self.lim.alloc {
            return Err(Fail::Limit(format!("allocation budget ({} bytes) exceeded", self.lim.alloc)));
        }
        Ok(())
    }
    fn mkstr(&mut self, s: String) -> R<V> {
        self.charge(s.len())?;
        Ok(V::str(s))
    }
    fn mkarr(&mut self, v: Vec<V>) -> R<V> {
        if v.len() > self.lim.array {
            return Err(Fail::Limit(format!("array longer than {} elements", self.lim.array)).into());
        }
        self.charge(v.len() * 16)?;
        Ok(V::arr(v))
    }

    /// Run one checked program in a fresh root scope; returns tR.
    pub fn run_program(&mut self, prog: Rc<Vec<Stmt>>) -> Result<String, Fail> {
        self.progs.push(prog.clone());
        let root = Scope::new(None, true);
        root.declare("tR", V::str(""), false);
        let r = self.exec_block_stmts(&prog, &root);
        match r {
            Ok(()) => {}
            Err(Ctl::F(f)) => return Err(f),
            Err(Ctl::Ret(_)) => return Err(Fail::Unsupported("`return` at template top level".into(), 0)),
            Err(_) => return Err(Fail::Unsupported("`break`/`continue` outside a loop".into(), 0)),
        }
        let t = lookup(&root, "tR").unwrap_or(V::Undef);
        match self.to_s(&t, 0) {
            Ok(s) => Ok(s),
            Err(Ctl::F(f)) => Err(f),
            Err(_) => Err(Fail::Unsupported("tR".into(), 0)),
        }
    }

    // ------------------------------------------------ statements

    fn hoist(&mut self, stmts: &[Stmt], env: &Env) {
        for s in stmts {
            if let Sk::FuncDecl(f) = &s.k {
                let c = self.closure(f, env, false);
                if let Some(n) = &f.name {
                    env.declare(n, c, false);
                }
            }
        }
    }

    fn exec_block_stmts(&mut self, stmts: &[Stmt], env: &Env) -> R<()> {
        self.hoist(stmts, env);
        for s in stmts {
            self.exec(s, env)?;
        }
        Ok(())
    }

    fn exec(&mut self, s: &Stmt, env: &Env) -> R<()> {
        self.tick()?;
        self.enter()?;
        let r = self.exec_inner(s, env);
        self.depth -= 1;
        r
    }

    fn append_tr(&mut self, env: &Env, v: V, line: u32) -> R<()> {
        let cur = lookup(env, "tR").unwrap_or(V::Undef);
        let nv = self.add(&cur, &v, line)?;
        if let V::Str(s) = &nv {
            if s.len() > self.lim.output {
                return Err(Fail::Limit(format!("output larger than {} bytes", self.lim.output)).into());
            }
        }
        if assign_var(env, "tR", nv).is_err() {
            return js(line, "Assignment to constant variable.");
        }
        Ok(())
    }

    fn exec_inner(&mut self, s: &Stmt, env: &Env) -> R<()> {
        let line = s.line;
        match &s.k {
            Sk::EmitText(t) => self.append_tr(env, V::str(t.as_str()), line),
            Sk::EmitExpr(e) => {
                let v = self.eval_top(e, env)?;
                // oracle D23:49: `<% moment(..) %>` emits moment's toString(), not valueOf()
                let v = match v {
                    V::Moment(_) => V::str(self.to_s(&v, line)?),
                    v => v,
                };
                self.append_tr(env, v, line)
            }
            Sk::Expr(e) => {
                self.eval_top(e, env)?;
                Ok(())
            }
            Sk::Decl(kind, decls) => {
                for (p, init) in decls {
                    let v = match init {
                        Some(e) => self.eval_top(e, env)?,
                        None => V::Undef,
                    };
                    match kind {
                        DeclKind::Var => {
                            let fs = func_scope(env);
                            if init.is_none() {
                                if let Pat::Id(n, _) = p {
                                    if fs.has_own(n) {
                                        continue;
                                    }
                                }
                            }
                            self.bind_pat(p, v, &fs, Some(false))?;
                        }
                        DeclKind::Let => self.bind_pat(p, v, env, Some(false))?,
                        DeclKind::Const => self.bind_pat(p, v, env, Some(true))?,
                    }
                }
                Ok(())
            }
            Sk::If(c, a, b) => {
                if self.eval_top(c, env)?.truthy() {
                    self.exec_scoped(a, env)
                } else if let Some(b) = b {
                    self.exec_scoped(b, env)
                } else {
                    Ok(())
                }
            }
            Sk::Block(b) => {
                let sc = Scope::new(Some(env), false);
                self.exec_block_stmts(b, &sc)
            }
            Sk::For(init, test, upd, body) => {
                let sc = Scope::new(Some(env), false);
                if let Some(i) = init {
                    self.exec(i, &sc)?;
                }
                loop {
                    self.tick()?;
                    if let Some(t) = test {
                        if !self.eval_top(t, &sc)?.truthy() {
                            break;
                        }
                    }
                    match self.exec_scoped(body, &sc) {
                        Ok(()) | Err(Ctl::Continue) => {}
                        Err(Ctl::Break) => break,
                        Err(e) => return Err(e),
                    }
                    if let Some(u) = upd {
                        self.eval_top(u, &sc)?;
                    }
                }
                Ok(())
            }
            Sk::ForOf(kind, pat, e, body, is_of) => {
                let it = self.eval_top(e, env)?;
                let mut i = 0usize;
                let keys: Option<Vec<V>> = if *is_of {
                    match &it {
                        V::Arr(_) => None,
                        V::Str(s) => Some(s.chars().map(|c| V::str(c.to_string())).collect()),
                        _ => return js(line, format!("{} is not iterable", self.type_desc(&it))),
                    }
                } else {
                    Some(match &it {
                        V::Obj(o) => o.borrow().keys().into_iter().map(V::str).collect(),
                        V::Arr(a) => (0..a.borrow().len()).map(|i| V::str(i.to_string())).collect(),
                        V::Str(s) => (0..u16_len(s)).map(|i| V::str(i.to_string())).collect(),
                        V::Undef | V::Null => Vec::new(),
                        _ => return unsup(line, "for…in over this value"),
                    })
                };
                loop {
                    self.tick()?;
                    let item = match (&keys, &it) {
                        (Some(k), _) => match k.get(i) {
                            Some(v) => v.clone(),
                            None => break,
                        },
                        (None, V::Arr(a)) => match a.borrow().get(i) {
                            Some(v) => v.clone(),
                            None => break,
                        },
                        _ => break,
                    };
                    i += 1;
                    let sc = Scope::new(Some(env), false);
                    match kind {
                        Some(DeclKind::Const) => self.bind_pat(pat, item, &sc, Some(true))?,
                        Some(DeclKind::Let) => self.bind_pat(pat, item, &sc, Some(false))?,
                        Some(DeclKind::Var) => self.bind_pat(pat, item, &func_scope(env), Some(false))?,
                        None => self.bind_pat(pat, item, env, None)?,
                    }
                    match self.exec_scoped(body, &sc) {
                        Ok(()) | Err(Ctl::Continue) => {}
                        Err(Ctl::Break) => break,
                        Err(e) => return Err(e),
                    }
                }
                Ok(())
            }
            Sk::While(c, body) => {
                loop {
                    self.tick()?;
                    if !self.eval_top(c, env)?.truthy() {
                        break;
                    }
                    match self.exec_scoped(body, env) {
                        Ok(()) | Err(Ctl::Continue) => {}
                        Err(Ctl::Break) => break,
                        Err(e) => return Err(e),
                    }
                }
                Ok(())
            }
            Sk::DoWhile(body, c) => {
                loop {
                    self.tick()?;
                    match self.exec_scoped(body, env) {
                        Ok(()) | Err(Ctl::Continue) => {}
                        Err(Ctl::Break) => break,
                        Err(e) => return Err(e),
                    }
                    if !self.eval_top(c, env)?.truthy() {
                        break;
                    }
                }
                Ok(())
            }
            Sk::Break(None) => Err(Ctl::Break),
            Sk::Continue(None) => Err(Ctl::Continue),
            Sk::Break(Some(_)) | Sk::Continue(Some(_)) => unsup(line, "labelled break/continue"),
            Sk::Return(e) => {
                let v = match e {
                    Some(e) => self.eval_top(e, env)?,
                    None => V::Undef,
                };
                Err(Ctl::Ret(v))
            }
            Sk::Throw(e) => {
                let v = self.eval_top(e, env)?;
                Err(Fail::Throw(v, line).into())
            }
            Sk::Try(b, catch, fin) => {
                let sc = Scope::new(Some(env), false);
                let mut r = self.exec_block_stmts(b, &sc);
                if let Some((param, cb)) = catch {
                    let caught = match &r {
                        Err(Ctl::F(Fail::Throw(v, _))) => Some(v.clone()),
                        Err(Ctl::F(Fail::Js(m, _))) => Some(V::obj(vec![("name".into(), V::str("Error")), ("message".into(), V::str(m.as_str()))])),
                        _ => None,
                    };
                    if let Some(v) = caught {
                        let cs = Scope::new(Some(env), false);
                        if let Some(p) = param {
                            self.bind_pat(p, v, &cs, Some(false))?;
                        }
                        r = self.exec_block_stmts(cb, &cs);
                    }
                }
                if let Some(f) = fin {
                    // a limit/needs-input/unsupported abort never runs finally blocks
                    if !matches!(r, Err(Ctl::F(Fail::Limit(_) | Fail::Need(_) | Fail::Unsupported(..)))) {
                        let fs = Scope::new(Some(env), false);
                        self.exec_block_stmts(f, &fs)?;
                    }
                }
                r
            }
            Sk::Switch(d, cases) => {
                let dv = self.eval_top(d, env)?;
                let sc = Scope::new(Some(env), false);
                let mut start = None;
                for (i, (t, _)) in cases.iter().enumerate() {
                    if let Some(t) = t {
                        let tv = self.eval_top(t, &sc)?;
                        if strict_eq(&dv, &tv) {
                            start = Some(i);
                            break;
                        }
                    }
                }
                if start.is_none() {
                    start = cases.iter().position(|(t, _)| t.is_none());
                }
                if let Some(st) = start {
                    for (_, body) in &cases[st..] {
                        match self.exec_block_stmts(body, &sc) {
                            Ok(()) => {}
                            Err(Ctl::Break) => break,
                            Err(e) => return Err(e),
                        }
                    }
                }
                Ok(())
            }
            Sk::FuncDecl(_) => Ok(()), // hoisted
            Sk::Empty => Ok(()),
        }
    }

    fn exec_scoped(&mut self, s: &Stmt, env: &Env) -> R<()> {
        match &s.k {
            Sk::Block(_) => self.exec(s, env),
            _ => {
                let sc = Scope::new(Some(env), false);
                self.exec(s, &sc)
            }
        }
    }

    // ------------------------------------------------ patterns

    /// konst: Some(c) = declare in env, None = assign to existing bindings
    fn bind_pat(&mut self, p: &Pat, v: V, env: &Env, konst: Option<bool>) -> R<()> {
        match p {
            Pat::Id(n, line) => match konst {
                Some(c) => {
                    env.declare(n, v, c);
                    Ok(())
                }
                None => match assign_var(env, n, v) {
                    Ok(true) => Ok(()),
                    Ok(false) => js(*line, format!("{n} is not defined")),
                    Err(()) => js(*line, "Assignment to constant variable."),
                },
            },
            Pat::Expr(e) => {
                if konst.is_some() {
                    return unsup(e.line, "member expression in a declaration");
                }
                self.assign_to(e, v, env)
            }
            Pat::Default(p, d) => {
                let v = if matches!(v, V::Undef) { self.eval(d, env)? } else { v };
                self.bind_pat(p, v, env, konst)
            }
            Pat::Array(items, rest) => {
                let list: Vec<V> = match &v {
                    V::Arr(a) => a.borrow().clone(),
                    V::Str(s) => s.chars().map(|c| V::str(c.to_string())).collect(),
                    _ => return js(0, format!("{} is not iterable", self.type_desc(&v))),
                };
                for (i, it) in items.iter().enumerate() {
                    if let Some(p) = it {
                        self.bind_pat(p, list.get(i).cloned().unwrap_or(V::Undef), env, konst)?;
                    }
                }
                if let Some(r) = rest {
                    let tail = list.get(items.len()..).map(|t| t.to_vec()).unwrap_or_default();
                    let a = self.mkarr(tail)?;
                    self.bind_pat(r, a, env, konst)?;
                }
                Ok(())
            }
            Pat::Object(props, rest) => {
                if v.is_nullish() {
                    return js(0, format!("Cannot destructure '{}' as it is {}.", prim_to_string(&v), prim_to_string(&v)));
                }
                let mut used = Vec::new();
                for (k, p) in props {
                    let key = match k {
                        PropKey::Name(n) => n.clone(),
                        PropKey::Computed(e) => {
                            let kv = self.eval(e, env)?;
                            self.to_key(&kv, e.line)?
                        }
                    };
                    let pv = self.get_prop(&v, &key, 0)?;
                    used.push(key);
                    self.bind_pat(p, pv, env, konst)?;
                }
                if let Some(r) = rest {
                    let mut o = Vec::new();
                    if let V::Obj(src) = &v {
                        for k in src.borrow().keys() {
                            if !used.contains(&k) {
                                let val = src.borrow().get(&k).cloned().unwrap_or(V::Undef);
                                o.push((k, val));
                            }
                        }
                    }
                    self.bind_pat(r, V::obj(o), env, konst)?;
                }
                Ok(())
            }
        }
    }

    fn assign_to(&mut self, target: &Expr, v: V, env: &Env) -> R<()> {
        match &target.k {
            Ek::Ident(n) => match assign_var(env, n, v) {
                Ok(true) => Ok(()),
                Ok(false) => js(target.line, format!("{n} is not defined")),
                Err(()) => js(target.line, "Assignment to constant variable."),
            },
            Ek::Member(o, name, false) => {
                let ov = self.eval(o, env)?;
                self.set_prop(&ov, name, v, target.line)
            }
            Ek::Index(o, k, false) => {
                let ov = self.eval(o, env)?;
                let kv = self.eval(k, env)?;
                let key = self.to_key(&kv, target.line)?;
                self.set_prop(&ov, &key, v, target.line)
            }
            _ => unsup(target.line, "assignment target"),
        }
    }

    /// Resolve an assignment target ONCE (object + key evaluated a single time), so `a[i++]++` and
    /// `f().x += 1` run their side effects once and read/write the same slot, as in JS (PR #618 review).
    fn place(&mut self, target: &Expr, env: &Env) -> R<Place> {
        match &target.k {
            Ek::Ident(n) => Ok(Place::Var(n.clone())),
            Ek::Member(o, name, false) => {
                let ov = self.eval(o, env)?;
                Ok(Place::Prop(ov, V::Undef, name.clone()))
            }
            Ek::Index(o, k, false) => {
                let ov = self.eval(o, env)?;
                let kv = self.eval(k, env)?;
                let key = self.to_key(&kv, target.line)?;
                Ok(Place::Prop(ov, kv, key))
            }
            _ => unsup(target.line, "assignment target"),
        }
    }
    fn place_get(&mut self, p: &Place, env: &Env, line: u32) -> R<V> {
        self.tick()?;
        match p {
            Place::Var(n) => match lookup(env, n) {
                Some(v) => Ok(v),
                None => self.global(n, line),
            },
            Place::Prop(ov, kv, key) => {
                if let (V::Arr(a), V::Num(n)) = (ov, kv) {
                    if *n >= 0.0 && n.fract() == 0.0 {
                        return Ok(a.borrow().get(*n as usize).cloned().unwrap_or(V::Undef));
                    }
                }
                self.get_prop(ov, key, line)
            }
        }
    }
    fn place_set(&mut self, p: &Place, v: V, env: &Env, line: u32) -> R<()> {
        match p {
            Place::Var(n) => match assign_var(env, n, v) {
                Ok(true) => Ok(()),
                Ok(false) => js(line, format!("{n} is not defined")),
                Err(()) => js(line, "Assignment to constant variable."),
            },
            Place::Prop(ov, _, key) => self.set_prop(ov, key, v, line),
        }
    }

    // ------------------------------------------------ expressions

    /// evaluate a full expression (optional chains short-circuit to undefined)
    fn eval_top(&mut self, e: &Expr, env: &Env) -> R<V> {
        self.eval(e, env)
    }

    pub fn eval(&mut self, e: &Expr, env: &Env) -> R<V> {
        self.tick()?;
        self.enter()?;
        let r = match self.eval_inner(e, env) {
            Err(Ctl::Short) if !is_chain(e) => Ok(V::Undef),
            r => r,
        };
        self.depth -= 1;
        r
    }
    /// evaluate a chain element: Short propagates to the outermost chain node
    fn eval_chain(&mut self, e: &Expr, env: &Env) -> R<V> {
        self.tick()?;
        self.enter()?;
        let r = self.eval_inner(e, env);
        self.depth -= 1;
        r
    }

    fn closure(&mut self, f: &Func, env: &Env, arrow: bool) -> V {
        let key = f as *const Func as usize;
        let rc = self.fcache.entry(key).or_insert_with(|| Rc::new(f.clone())).clone();
        V::Func(Rc::new(Closure { f: rc, env: env.clone(), arrow }))
    }

    fn eval_inner(&mut self, e: &Expr, env: &Env) -> R<V> {
        let line = e.line;
        Ok(match &e.k {
            Ek::Num(n) => V::Num(*n),
            Ek::Str(s) => V::str(s.as_str()),
            Ek::Bool(b) => V::Bool(*b),
            Ek::Null => V::Null,
            Ek::Tmpl(strs, exprs) => {
                let mut out = String::new();
                for (i, s) in strs.iter().enumerate() {
                    out.push_str(s);
                    if let Some(x) = exprs.get(i) {
                        let v = self.eval(x, env)?;
                        out.push_str(&self.to_s(&v, line)?);
                        if out.len() > self.lim.string {
                            return Err(Fail::Limit(format!("string longer than {} bytes", self.lim.string)).into());
                        }
                    }
                }
                self.mkstr(out)?
            }
            Ek::Regex(src, flags) => {
                let key = e as *const Expr as usize;
                let re = match self.recache.get(&key) {
                    Some(r) => r.clone(),
                    None => {
                        let r = compile_regex(src, flags).map_err(|m| Ctl::F(Fail::Unsupported(m, line)))?;
                        self.recache.insert(key, r.re.clone());
                        r.re
                    }
                };
                V::Regex(Rc::new(Re { src: src.clone(), flags: flags.clone(), re }))
            }
            Ek::Ident(n) => match lookup(env, n) {
                Some(v) => v,
                None => self.global(n, line)?,
            },
            Ek::Array(items) => {
                let mut out = Vec::new();
                for it in items {
                    match &it.k {
                        Ek::Spread(x) => {
                            let v = self.eval(x, env)?;
                            out.extend(self.iterate(&v, line)?);
                        }
                        Ek::Hole => out.push(V::Undef),
                        _ => out.push(self.eval(it, env)?),
                    }
                    if out.len() > self.lim.array {
                        return Err(Fail::Limit(format!("array longer than {} elements", self.lim.array)).into());
                    }
                }
                self.mkarr(out)?
            }
            Ek::Object(props) => {
                let mut o = Obj::default();
                for p in props {
                    match p {
                        Prop::KV(k, x) => {
                            let key = self.prop_key(k, env)?;
                            let v = self.eval(x, env)?;
                            o.set(&key, v);
                        }
                        Prop::Method(k, f) => {
                            let key = self.prop_key(k, env)?;
                            let c = self.closure(f, env, false);
                            o.set(&key, c);
                        }
                        Prop::Spread(x) => {
                            let v = self.eval(x, env)?;
                            match &v {
                                V::Obj(src) => {
                                    let src = src.borrow();
                                    for k in src.keys() {
                                        o.set(&k, src.get(&k).cloned().unwrap_or(V::Undef));
                                    }
                                }
                                V::Arr(a) => {
                                    for (i, x) in a.borrow().iter().enumerate() {
                                        o.set(&i.to_string(), x.clone());
                                    }
                                }
                                V::Undef | V::Null | V::Num(_) | V::Bool(_) => {}
                                _ => return unsup(line, "object spread of this value"),
                            }
                        }
                    }
                }
                self.charge(o.props.len() * 32)?;
                V::Obj(Rc::new(RefCell::new(o)))
            }
            Ek::Member(o, name, opt) => {
                let ov = self.eval_chain(o, env)?;
                if *opt && ov.is_nullish() {
                    return Err(Ctl::Short);
                }
                self.get_prop(&ov, name, line)?
            }
            Ek::Index(o, k, opt) => {
                let ov = self.eval_chain(o, env)?;
                if *opt && ov.is_nullish() {
                    return Err(Ctl::Short);
                }
                let kv = self.eval(k, env)?;
                if let (V::Arr(a), V::Num(n)) = (&ov, &kv) {
                    if *n >= 0.0 && n.fract() == 0.0 {
                        return Ok(a.borrow().get(*n as usize).cloned().unwrap_or(V::Undef));
                    }
                }
                let key = self.to_key(&kv, line)?;
                self.get_prop(&ov, &key, line)?
            }
            Ek::Call(callee, args, opt) => self.eval_call(callee, args, *opt, env, line)?,
            Ek::Unary(op, x) => {
                if *op == "typeof" {
                    if let Ek::Ident(n) = &x.k {
                        if lookup(env, n).is_none() && self.global(n, line).is_err() {
                            return Ok(V::str("undefined"));
                        }
                    }
                    let v = self.eval(x, env)?;
                    return Ok(V::str(v.type_of()));
                }
                let v = self.eval(x, env)?;
                match *op {
                    "!" => V::Bool(!v.truthy()),
                    "-" => V::Num(-self.to_num(&v, line)?),
                    "+" => V::Num(self.to_num(&v, line)?),
                    "~" => V::Num(!to_i32(self.to_num(&v, line)?) as f64),
                    "void" => V::Undef,
                    _ => return unsup(line, format!("operator `{op}`")),
                }
            }
            Ek::Update(op, prefix, target) => {
                let p = self.place(target, env)?;
                let old = self.place_get(&p, env, line)?;
                let n = self.to_num(&old, line)?;
                let nv = if *op == "++" { n + 1.0 } else { n - 1.0 };
                self.place_set(&p, V::Num(nv), env, line)?;
                V::Num(if *prefix { nv } else { n })
            }
            Ek::Binary(op, a, b) => {
                let av = self.eval(a, env)?;
                let bv = self.eval(b, env)?;
                self.binary(op, &av, &bv, line)?
            }
            Ek::Logical(op, a, b) => {
                let av = self.eval(a, env)?;
                let take_a = match *op {
                    "&&" => !av.truthy(),
                    "||" => av.truthy(),
                    _ => !av.is_nullish(),
                };
                if take_a {
                    av
                } else {
                    self.eval(b, env)?
                }
            }
            Ek::Cond(c, a, b) => {
                if self.eval(c, env)?.truthy() {
                    self.eval(a, env)?
                } else {
                    self.eval(b, env)?
                }
            }
            Ek::Assign(op, target, rhs) => {
                if *op == "=" {
                    let v = self.eval(rhs, env)?;
                    self.bind_pat(target, v.clone(), env, None)?;
                    return Ok(v);
                }
                let te = match target.as_ref() {
                    Pat::Expr(x) => x.clone(),
                    Pat::Id(n, l) => Expr { k: Ek::Ident(n.clone()), line: *l },
                    _ => return unsup(line, "compound assignment to a pattern"),
                };
                let p = self.place(&te, env)?;
                let cur = self.place_get(&p, env, line)?;
                let nv = match *op {
                    "&&=" | "||=" | "??=" => {
                        let keep = match *op {
                            "&&=" => !cur.truthy(),
                            "||=" => cur.truthy(),
                            _ => !cur.is_nullish(),
                        };
                        if keep {
                            return Ok(cur);
                        }
                        self.eval(rhs, env)?
                    }
                    _ => {
                        let r = self.eval(rhs, env)?;
                        let bop = &op[..op.len() - 1];
                        self.binary(bop, &cur, &r, line)?
                    }
                };
                if let (Ek::Ident(n), V::Str(s)) = (&te.k, &nv) {
                    if n == "tR" && s.len() > self.lim.output {
                        return Err(Fail::Limit(format!("output larger than {} bytes", self.lim.output)).into());
                    }
                }
                self.place_set(&p, nv.clone(), env, line)?;
                nv
            }
            Ek::Seq(xs) => {
                let mut last = V::Undef;
                for x in xs {
                    last = self.eval(x, env)?;
                }
                last
            }
            Ek::Arrow(f) => self.closure(f, env, true),
            Ek::Function(f) => self.closure(f, env, false),
            Ek::Await(x) => self.eval(x, env)?,
            Ek::Spread(_) | Ek::Hole => return unsup(line, "spread/hole outside an array or call"),
            Ek::This => return unsup(line, "`this`"),
            Ek::New(..) => return unsup(line, "`new`"),
            Ek::Tagged(_) => return unsup(line, "tagged template literal"),
        })
    }

    fn prop_key(&mut self, k: &PropKey, env: &Env) -> R<String> {
        match k {
            PropKey::Name(n) => {
                if FORBIDDEN_KEYS.contains(&n.as_str()) {
                    return unsup(0, format!("property name `{n}`"));
                }
                Ok(n.clone())
            }
            PropKey::Computed(e) => {
                let v = self.eval(e, env)?;
                self.to_key(&v, e.line)
            }
        }
    }

    fn to_key(&mut self, v: &V, line: u32) -> R<String> {
        let k = match v {
            V::Str(s) => s.to_string(),
            V::Num(_) | V::Bool(_) | V::Null | V::Undef => prim_to_string(v),
            _ => self.to_s(v, line)?,
        };
        if FORBIDDEN_KEYS.contains(&k.as_str()) {
            return unsup(line, format!("property name `{k}`"));
        }
        Ok(k)
    }

    fn global(&mut self, n: &str, line: u32) -> R<V> {
        Ok(match n {
            "undefined" => V::Undef,
            "NaN" => V::Num(f64::NAN),
            "Infinity" => V::Num(f64::INFINITY),
            "tp" => V::Ns("tp"),
            _ => match NATIVES.iter().find(|(k, _)| *k == n) {
                Some((k, _)) => V::Native(k),
                None => return js(line, format!("{n} is not defined")),
            },
        })
    }

    fn iterate(&mut self, v: &V, line: u32) -> R<Vec<V>> {
        match v {
            V::Arr(a) => Ok(a.borrow().clone()),
            V::Str(s) => Ok(s.chars().map(|c| V::str(c.to_string())).collect()),
            _ => js(line, format!("{} is not iterable", self.type_desc(v))),
        }
    }

    fn type_desc(&self, v: &V) -> String {
        match v {
            V::Undef => "undefined".into(),
            V::Null => "null".into(),
            V::Num(n) => js_num_to_string(*n),
            V::Bool(b) => b.to_string(),
            V::Str(_) => "string".into(),
            _ => "object".into(),
        }
    }

    // ------------------------------------------------ properties

    pub fn get_prop(&mut self, v: &V, key: &str, line: u32) -> R<V> {
        if FORBIDDEN_KEYS.contains(&key) {
            return unsup(line, format!("property `{key}`"));
        }
        match v {
            V::Undef | V::Null => js(line, format!("Cannot read properties of {} (reading '{key}')", prim_to_string(v))),
            V::Str(s) => {
                if key == "length" {
                    return Ok(V::Num(u16_len(s) as f64));
                }
                if let Some(i) = array_index(key) {
                    let u = u16s(s);
                    return Ok(match u.get(i as usize) {
                        Some(c) => V::str(from_u16(&[*c])),
                        None => V::Undef,
                    });
                }
                if STR_METHODS.contains(&key) || OBJ_PROTO.contains(&key) {
                    return unsup(line, format!("string method `{key}` used as a value"));
                }
                Ok(V::Undef)
            }
            V::Arr(a) => {
                if key == "length" {
                    return Ok(V::Num(a.borrow().len() as f64));
                }
                if let Some(i) = array_index(key) {
                    return Ok(a.borrow().get(i as usize).cloned().unwrap_or(V::Undef));
                }
                if ARR_METHODS.contains(&key) || OBJ_PROTO.contains(&key) {
                    return unsup(line, format!("array method `{key}` used as a value"));
                }
                Ok(V::Undef)
            }
            V::Obj(o) => {
                if let Some(x) = o.borrow().get(key) {
                    return Ok(x.clone());
                }
                if OBJ_PROTO.contains(&key) {
                    return unsup(line, format!("object method `{key}` used as a value"));
                }
                Ok(V::Undef)
            }
            V::Num(_) | V::Bool(_) => {
                if NUM_METHODS.contains(&key) || OBJ_PROTO.contains(&key) {
                    return unsup(line, format!("method `{key}` used as a value"));
                }
                Ok(V::Undef)
            }
            V::File(f) => Ok(match key {
                "path" => V::str(f.path.as_str()),
                "name" => V::str(f.name()),
                "basename" => V::str(f.basename()),
                "extension" => V::str(f.extension()),
                _ => return unsup(line, format!("file property `{key}`")),
            }),
            V::Ns(ns) => self.tp_prop(ns, key, line),
            V::Native(n) => match NATIVE_PROPS.iter().find(|(a, b, _)| a == n && *b == key) {
                Some((_, _, x)) => Ok(V::Num(*x)),
                None => unsup(line, format!("`{n}.{key}`")),
            },
            V::Moment(_) => unsup(line, format!("reading moment property `{key}`")),
            V::Regex(r) => Ok(match key {
                "source" => V::str(r.src.as_str()),
                "flags" => V::str(r.flags.as_str()),
                "global" => V::Bool(r.global()),
                _ => return unsup(line, format!("regex property `{key}`")),
            }),
            V::Func(_) => unsup(line, format!("function property `{key}`")),
        }
    }

    fn set_prop(&mut self, v: &V, key: &str, val: V, line: u32) -> R<()> {
        if FORBIDDEN_KEYS.contains(&key) {
            return unsup(line, format!("property `{key}`"));
        }
        match v {
            V::Obj(o) => {
                self.charge(32)?;
                o.borrow_mut().set(key, val);
                Ok(())
            }
            V::Arr(a) => {
                if key == "length" {
                    let n = self.to_num(&val, line)?;
                    if n < 0.0 || n.fract() != 0.0 || n > self.lim.array as f64 {
                        return js(line, "Invalid array length");
                    }
                    a.borrow_mut().resize(n as usize, V::Undef);
                    return Ok(());
                }
                match array_index(key) {
                    Some(i) if (i as usize) < self.lim.array => {
                        let mut b = a.borrow_mut();
                        if i as usize >= b.len() {
                            b.resize(i as usize + 1, V::Undef);
                        }
                        b[i as usize] = val;
                        Ok(())
                    }
                    Some(_) => Err(Fail::Limit(format!("array longer than {} elements", self.lim.array)).into()),
                    None => unsup(line, format!("setting array property `{key}`")),
                }
            }
            V::Undef | V::Null => js(line, format!("Cannot set properties of {} (setting '{key}')", prim_to_string(v))),
            _ => unsup(line, format!("setting property `{key}` on this value")),
        }
    }

    // ------------------------------------------------ conversions

    pub fn to_prim(&mut self, v: &V, hint_string: bool, line: u32) -> R<V> {
        Ok(match v {
            V::Arr(a) => {
                let items = a.borrow().clone();
                V::str(self.join(&items, ",", line)?)
            }
            V::Obj(_) | V::File(_) | V::Ns(_) => V::str("[object Object]"),
            V::Moment(m) => {
                let d = *m.borrow();
                if hint_string {
                    V::str(moment_to_string(&d))
                } else if d.is_valid() {
                    V::Num(d.epoch_ms() as f64)
                } else {
                    V::Num(f64::NAN)
                }
            }
            V::Regex(r) => V::str(format!("/{}/{}", r.src, r.flags)),
            V::Func(_) => return unsup(line, "converting a function to a string/number"),
            V::Native(n) => return unsup(line, format!("converting `{n}` to a string/number")),
            p => p.clone(),
        })
    }
    pub fn to_s(&mut self, v: &V, line: u32) -> R<String> {
        if let V::Str(s) = v {
            return Ok(s.to_string());
        }
        let p = self.to_prim(v, true, line)?;
        Ok(prim_to_string(&p))
    }
    pub fn to_num(&mut self, v: &V, line: u32) -> R<f64> {
        if let V::Num(n) = v {
            return Ok(*n);
        }
        let p = self.to_prim(v, false, line)?;
        Ok(prim_to_number(&p))
    }

    fn join(&mut self, items: &[V], sep: &str, line: u32) -> R<String> {
        self.enter()?;
        let mut out = String::new();
        for (i, x) in items.iter().enumerate() {
            if i > 0 {
                out.push_str(sep);
            }
            if !x.is_nullish() {
                out.push_str(&self.to_s(x, line)?);
            }
            if out.len() > self.lim.string {
                self.depth -= 1;
                return Err(Fail::Limit(format!("string longer than {} bytes", self.lim.string)).into());
            }
        }
        self.depth -= 1;
        self.charge(out.len())?;
        Ok(out)
    }

    pub fn add(&mut self, a: &V, b: &V, line: u32) -> R<V> {
        if let (V::Num(x), V::Num(y)) = (a, b) {
            return Ok(V::Num(x + y));
        }
        let pa = self.to_prim(a, false, line)?;
        let pb = self.to_prim(b, false, line)?;
        if matches!(pa, V::Str(_)) || matches!(pb, V::Str(_)) {
            let sa = prim_to_string(&pa);
            let sb = prim_to_string(&pb);
            if sa.len() + sb.len() > self.lim.string {
                return Err(Fail::Limit(format!("string longer than {} bytes", self.lim.string)).into());
            }
            let mut s = sa;
            s.push_str(&sb);
            return self.mkstr(s);
        }
        Ok(V::Num(prim_to_number(&pa) + prim_to_number(&pb)))
    }

    fn loose_eq(&mut self, a: &V, b: &V, line: u32) -> R<bool> {
        Ok(match (a, b) {
            (x, y) if x.is_nullish() && y.is_nullish() => true,
            (x, _) | (_, x) if x.is_nullish() => false,
            (V::Num(_), V::Str(_)) | (V::Str(_), V::Num(_)) => prim_to_number(a) == prim_to_number(b),
            (V::Bool(_), _) => self.loose_eq(&V::Num(prim_to_number(a)), b, line)?,
            (_, V::Bool(_)) => self.loose_eq(a, &V::Num(prim_to_number(b)), line)?,
            (x, y) if x.is_primitive() && y.is_primitive() => strict_eq(x, y),
            (x, y) if !x.is_primitive() && !y.is_primitive() => same_ref(x, y),
            (x, y) => {
                let (o, p) = if x.is_primitive() { (y, x) } else { (x, y) };
                let op = self.to_prim(o, false, line)?;
                self.loose_eq(&op, p, line)?
            }
        })
    }

    fn compare(&mut self, a: &V, b: &V, line: u32) -> R<Option<std::cmp::Ordering>> {
        let pa = self.to_prim(a, false, line)?;
        let pb = self.to_prim(b, false, line)?;
        if let (V::Str(x), V::Str(y)) = (&pa, &pb) {
            return Ok(Some(x.encode_utf16().cmp(y.encode_utf16())));
        }
        let (x, y) = (prim_to_number(&pa), prim_to_number(&pb));
        Ok(x.partial_cmp(&y))
    }

    fn binary(&mut self, op: &str, a: &V, b: &V, line: u32) -> R<V> {
        use std::cmp::Ordering::*;
        Ok(match op {
            "+" => return self.add(a, b, line),
            "===" => V::Bool(strict_eq(a, b)),
            "!==" => V::Bool(!strict_eq(a, b)),
            "==" => V::Bool(self.loose_eq(a, b, line)?),
            "!=" => V::Bool(!self.loose_eq(a, b, line)?),
            "<" => V::Bool(matches!(self.compare(a, b, line)?, Some(Less))),
            ">" => V::Bool(matches!(self.compare(a, b, line)?, Some(Greater))),
            "<=" => V::Bool(matches!(self.compare(a, b, line)?, Some(Less | Equal))),
            ">=" => V::Bool(matches!(self.compare(a, b, line)?, Some(Greater | Equal))),
            "in" => {
                let k = self.to_key(a, line)?;
                match b {
                    V::Obj(o) => V::Bool(o.borrow().get(&k).is_some()),
                    V::Arr(x) => V::Bool(k == "length" || array_index(&k).is_some_and(|i| (i as usize) < x.borrow().len())),
                    _ => return js(line, "Cannot use 'in' operator on a non-object"),
                }
            }
            _ => {
                let x = self.to_num(a, line)?;
                let y = self.to_num(b, line)?;
                V::Num(match op {
                    "-" => x - y,
                    "*" => x * y,
                    "/" => x / y,
                    "%" => {
                        if y.is_infinite() && x.is_finite() {
                            x
                        } else {
                            x % y
                        }
                    }
                    "**" => js_pow(x, y),
                    "&" => (to_i32(x) & to_i32(y)) as f64,
                    "|" => (to_i32(x) | to_i32(y)) as f64,
                    "^" => (to_i32(x) ^ to_i32(y)) as f64,
                    "<<" => to_i32(x).wrapping_shl(to_u32(y) & 31) as f64,
                    ">>" => (to_i32(x) >> (to_u32(y) & 31)) as f64,
                    ">>>" => (to_u32(x) >> (to_u32(y) & 31)) as f64,
                    _ => return unsup(line, format!("operator `{op}`")),
                })
            }
        })
    }

    // ------------------------------------------------ calls

    fn eval_args(&mut self, args: &[Expr], env: &Env) -> R<Vec<V>> {
        let mut out = Vec::new();
        for a in args {
            if let Ek::Spread(x) = &a.k {
                let v = self.eval(x, env)?;
                out.extend(self.iterate(&v, a.line)?);
            } else {
                out.push(self.eval(a, env)?);
            }
        }
        Ok(out)
    }

    fn eval_call(&mut self, callee: &Expr, args: &[Expr], opt: bool, env: &Env, line: u32) -> R<V> {
        match &callee.k {
            Ek::Member(o, name, mopt) => {
                let recv = self.eval_chain(o, env)?;
                if *mopt && recv.is_nullish() {
                    return Err(Ctl::Short);
                }
                if opt {
                    // a?.b?.() — check the method exists
                    if let V::Obj(ob) = &recv {
                        if ob.borrow().get(name).is_none_or(|v| v.is_nullish()) {
                            return Err(Ctl::Short);
                        }
                    }
                }
                let av = self.eval_args(args, env)?;
                self.call_method(&recv, name, av, line)
            }
            Ek::Index(o, k, mopt) => {
                let recv = self.eval_chain(o, env)?;
                if *mopt && recv.is_nullish() {
                    return Err(Ctl::Short);
                }
                let kv = self.eval(k, env)?;
                let name = self.to_key(&kv, line)?;
                let av = self.eval_args(args, env)?;
                self.call_method(&recv, &name, av, line)
            }
            _ => {
                let f = self.eval_chain(callee, env)?;
                if opt && f.is_nullish() {
                    return Err(Ctl::Short);
                }
                let av = self.eval_args(args, env)?;
                self.call_value(&f, av, line)
            }
        }
    }

    pub fn call_value(&mut self, f: &V, args: Vec<V>, line: u32) -> R<V> {
        match f {
            V::Func(c) => self.call_closure(&c.clone(), args, line),
            V::Native(n) => self.call_native(n, args, line),
            _ => js(line, format!("{} is not a function", self.type_desc(f))),
        }
    }

    fn call_closure(&mut self, c: &Rc<Closure>, args: Vec<V>, line: u32) -> R<V> {
        self.calls += 1;
        if self.calls > self.lim.calls {
            self.calls -= 1;
            return Err(Fail::Limit(format!("call depth above {}", self.lim.calls)).into());
        }
        let r = self.call_closure_inner(c, args, line);
        self.calls -= 1;
        r
    }
    fn call_closure_inner(&mut self, c: &Rc<Closure>, args: Vec<V>, _line: u32) -> R<V> {
        let f = c.f.clone();
        if f.is_async {
            return unsup(f.line, "async functions");
        }
        let sc = Scope::new(Some(&c.env), true);
        for (i, p) in f.params.iter().enumerate() {
            self.bind_pat(p, args.get(i).cloned().unwrap_or(V::Undef), &sc, Some(false))?;
        }
        if let Some(r) = &f.rest {
            let rest = args.get(f.params.len()..).map(|t| t.to_vec()).unwrap_or_default();
            let a = self.mkarr(rest)?;
            self.bind_pat(r, a, &sc, Some(false))?;
        }
        match &f.body {
            FuncBody::Expr(e) => self.eval(e, &sc),
            FuncBody::Block(b) => match self.exec_block_stmts(b, &sc) {
                Ok(()) => Ok(V::Undef),
                Err(Ctl::Ret(v)) => Ok(v),
                Err(Ctl::Break) | Err(Ctl::Continue) => unsup(f.line, "break/continue outside a loop"),
                Err(e) => Err(e),
            },
        }
    }

    fn call_method(&mut self, recv: &V, name: &str, args: Vec<V>, line: u32) -> R<V> {
        if FORBIDDEN_KEYS.contains(&name) {
            return unsup(line, format!("method `{name}`"));
        }
        let a = |i: usize| args.get(i).cloned().unwrap_or(V::Undef);
        match recv {
            V::Str(s) => self.str_method(s.clone(), name, &args, line),
            V::Arr(arr) => self.arr_method(arr.clone(), name, args, line),
            V::Num(n) => self.num_method(*n, name, &args, line),
            V::Bool(b) => match name {
                "toString" | "valueOf" if name == "toString" => Ok(V::str(b.to_string())),
                "valueOf" => Ok(V::Bool(*b)),
                _ => js(line, format!("{b}.{name} is not a function")),
            },
            V::Moment(m) => self.moment_method(m.clone(), name, &args, line),
            V::Regex(r) => match name {
                "test" => {
                    if r.global() {
                        return unsup(line, "`.test()` on a /g regex (lastIndex state)");
                    }
                    let s = self.to_s(&a(0), line)?;
                    Ok(V::Bool(r.re.is_match(&s)))
                }
                _ => unsup(line, format!("regex method `{name}`")),
            },
            V::Obj(o) => {
                let f = o.borrow().get(name).cloned();
                match f {
                    Some(f @ V::Func(_)) | Some(f @ V::Native(_)) => self.call_value(&f, args, line),
                    Some(_) => js(line, format!("{name} is not a function")),
                    None if OBJ_PROTO.contains(&name) => match name {
                        "toString" => Ok(V::str("[object Object]")),
                        "hasOwnProperty" => {
                            let k = self.to_key(&a(0), line)?;
                            Ok(V::Bool(o.borrow().get(&k).is_some()))
                        }
                        _ => unsup(line, format!("object method `{name}`")),
                    },
                    None => js(line, format!("{name} is not a function")),
                }
            }
            V::Ns(ns) => self.call_tp(ns, name, args, line),
            V::Native(n) => self.call_native_member(n, name, args, line),
            V::Undef | V::Null => js(line, format!("Cannot read properties of {} (reading '{name}')", prim_to_string(recv))),
            V::File(_) => unsup(line, format!("file method `{name}`")),
            V::Func(_) => unsup(line, format!("function method `{name}`")),
        }
    }

    fn callback(&mut self, f: &V, args: Vec<V>, line: u32) -> R<V> {
        match f {
            V::Func(_) | V::Native(_) => self.call_value(f, args, line),
            _ => js(line, format!("{} is not a function", self.type_desc(f))),
        }
    }

    // ------------------------------------------------ String.prototype

    fn str_method(&mut self, s: Rc<str>, name: &str, args: &[V], line: u32) -> R<V> {
        let a = |i: usize| args.get(i).cloned().unwrap_or(V::Undef);
        let num_arg = |me: &mut Self, i: usize, d: f64| -> R<f64> {
            match args.get(i) {
                None | Some(V::Undef) => Ok(d),
                Some(v) => {
                    let v = v.clone();
                    me.to_num(&v, line)
                }
            }
        };
        Ok(match name {
            "toString" | "valueOf" => V::Str(s),
            "toLowerCase" => self.mkstr(s.to_lowercase())?,
            "toUpperCase" => self.mkstr(s.to_uppercase())?,
            "trim" => V::str(js_trim_end(js_trim_start(&s))),
            "trimStart" => V::str(js_trim_start(&s)),
            "trimEnd" => V::str(js_trim_end(&s)),
            "at" => {
                let u = u16s(&s);
                let i = to_int(num_arg(self, 0, 0.0)?);
                let k = if i < 0.0 { u.len() as f64 + i } else { i };
                if k < 0.0 || k >= u.len() as f64 {
                    V::Undef
                } else {
                    V::str(from_u16(&[u[k as usize]]))
                }
            }
            "charAt" | "charCodeAt" | "codePointAt" => {
                let u = u16s(&s);
                let i = to_int(num_arg(self, 0, 0.0)?);
                if i < 0.0 || i >= u.len() as f64 {
                    match name {
                        "charAt" => V::str(""),
                        "charCodeAt" => V::Num(f64::NAN),
                        _ => V::Undef,
                    }
                } else {
                    let k = i as usize;
                    match name {
                        "charAt" => V::str(from_u16(&[u[k]])),
                        "charCodeAt" => V::Num(u[k] as f64),
                        _ => {
                            let c = u[k];
                            if (0xD800..0xDC00).contains(&c) && k + 1 < u.len() && (0xDC00..0xE000).contains(&u[k + 1]) {
                                V::Num((((c as u32 - 0xD800) << 10) + (u[k + 1] as u32 - 0xDC00) + 0x10000) as f64)
                            } else {
                                V::Num(c as f64)
                            }
                        }
                    }
                }
            }
            "concat" => {
                let mut out = s.to_string();
                for x in args {
                    out.push_str(&self.to_s(x, line)?);
                    if out.len() > self.lim.string {
                        return Err(Fail::Limit(format!("string longer than {} bytes", self.lim.string)).into());
                    }
                }
                self.mkstr(out)?
            }
            "includes" | "startsWith" | "endsWith" | "indexOf" | "lastIndexOf" => {
                if matches!(a(0), V::Regex(_)) && name != "indexOf" && name != "lastIndexOf" {
                    return js(line, format!("First argument to String.prototype.{name} must not be a regular expression"));
                }
                let needle = self.to_s(&a(0), line)?;
                let hu = u16s(&s);
                let nu = u16s(&needle);
                let len = hu.len();
                match name {
                    "includes" => {
                        let p = rel_pos(num_arg(self, 1, 0.0)?, len);
                        V::Bool(find_u16(&hu, &nu, p).is_some())
                    }
                    "indexOf" => {
                        let p = rel_pos(num_arg(self, 1, 0.0)?, len);
                        V::Num(find_u16(&hu, &nu, p).map(|x| x as f64).unwrap_or(-1.0))
                    }
                    "lastIndexOf" => {
                        let pn = num_arg(self, 1, f64::NAN)?;
                        let p = if pn.is_nan() { len } else { rel_pos(pn, len) };
                        let mut found = -1.0;
                        let mut k = p.min(len.saturating_sub(nu.len())) as i64;
                        if nu.len() > len {
                            k = -1;
                        }
                        while k >= 0 {
                            if hu[k as usize..].starts_with(&nu) {
                                found = k as f64;
                                break;
                            }
                            k -= 1;
                        }
                        V::Num(found)
                    }
                    "startsWith" => {
                        let p = rel_pos(num_arg(self, 1, 0.0)?, len);
                        V::Bool(hu[p..].starts_with(&nu))
                    }
                    _ => {
                        let e = rel_pos(num_arg(self, 1, len as f64)?, len);
                        V::Bool(hu[..e].ends_with(&nu))
                    }
                }
            }
            "slice" => {
                let u = u16s(&s);
                let st = rel_index(num_arg(self, 0, 0.0)?, u.len());
                let en = rel_index(num_arg(self, 1, u.len() as f64)?, u.len());
                V::str(if st < en { from_u16(&u[st..en]) } else { String::new() })
            }
            "substring" => {
                let u = u16s(&s);
                let st = rel_pos(num_arg(self, 0, 0.0)?, u.len());
                let en = rel_pos(num_arg(self, 1, u.len() as f64)?, u.len());
                let (x, y) = if st <= en { (st, en) } else { (en, st) };
                V::str(from_u16(&u[x..y]))
            }
            "substr" => {
                let u = u16s(&s);
                let st = rel_index(num_arg(self, 0, 0.0)?, u.len());
                let ln = to_int(num_arg(self, 1, f64::INFINITY)?).max(0.0);
                let en = (st as f64 + ln).min(u.len() as f64) as usize;
                V::str(if st < en { from_u16(&u[st..en]) } else { String::new() })
            }
            "padStart" | "padEnd" => {
                let target = to_int(num_arg(self, 0, 0.0)?);
                let fill = match a(1) {
                    V::Undef => " ".to_string(),
                    v => self.to_s(&v, line)?,
                };
                let cur = u16_len(&s);
                if target <= cur as f64 || fill.is_empty() {
                    V::Str(s)
                } else {
                    if target > self.lim.string as f64 {
                        return Err(Fail::Limit(format!("string longer than {} bytes", self.lim.string)).into());
                    }
                    let need = target as usize - cur;
                    let fu = u16s(&fill);
                    let pad: Vec<u16> = fu.iter().cycle().take(need).copied().collect();
                    let pad = from_u16(&pad);
                    let out = if name == "padStart" { format!("{pad}{s}") } else { format!("{s}{pad}") };
                    self.mkstr(out)?
                }
            }
            "repeat" => {
                let n = to_int(num_arg(self, 0, 0.0)?);
                if n < 0.0 || n.is_infinite() {
                    return js(line, format!("Invalid count value: {}", js_num_to_string(n)));
                }
                if n * s.len() as f64 > self.lim.string as f64 {
                    return Err(Fail::Limit(format!("string longer than {} bytes", self.lim.string)).into());
                }
                self.mkstr(s.repeat(n as usize))?
            }
            "split" => {
                let lim = match a(1) {
                    V::Undef => u32::MAX as usize,
                    v => {
                        let n = self.to_num(&v, line)?;
                        to_u32(n) as usize
                    }
                };
                let parts: Vec<String> = match a(0) {
                    V::Undef => vec![s.to_string()],
                    V::Regex(r) => regex_split(&r.re, &s),
                    v => {
                        let sep = self.to_s(&v, line)?;
                        if sep.is_empty() {
                            u16s(&s).iter().map(|c| from_u16(&[*c])).collect()
                        } else {
                            s.split(sep.as_str()).map(String::from).collect()
                        }
                    }
                };
                if parts.len().min(lim) > self.lim.split {
                    return Err(Fail::Limit(format!("split() result longer than {} elements", self.lim.split)).into());
                }
                let v: Vec<V> = parts.into_iter().take(lim).map(V::str).collect();
                self.mkarr(v)?
            }
            "replace" | "replaceAll" => self.replace(&s, name == "replaceAll", a(0), a(1), line)?,
            "match" => match a(0) {
                V::Regex(r) => {
                    if r.global() {
                        let all: Vec<V> = r.re.find_iter(&s).map(|m| V::str(m.as_str())).collect();
                        if all.is_empty() {
                            V::Null
                        } else {
                            self.mkarr(all)?
                        }
                    } else {
                        match r.re.captures(&s) {
                            None => V::Null,
                            Some(c) => {
                                let v: Vec<V> = c.iter().map(|m| m.map(|m| V::str(m.as_str())).unwrap_or(V::Undef)).collect();
                                self.mkarr(v)?
                            }
                        }
                    }
                }
                _ => return unsup(line, "String.match() with a non-regex argument"),
            },
            "search" => match a(0) {
                V::Regex(r) => match r.re.find(&s) {
                    Some(m) => V::Num(u16_len(&s[..m.start()]) as f64),
                    None => V::Num(-1.0),
                },
                _ => return unsup(line, "String.search() with a non-regex argument"),
            },
            _ => return js(line, format!("string.{name} is not a function")),
        })
    }

    fn replace(&mut self, s: &str, all: bool, pat: V, rep: V, line: u32) -> R<V> {
        let mut out = String::new();
        match &pat {
            V::Regex(r) => {
                if all && !r.global() {
                    return js(line, "replaceAll must be called with a global RegExp");
                }
                let names: Vec<Option<&str>> = r.re.capture_names().collect();
                let mut last = 0;
                for caps in r.re.captures_iter(s) {
                    self.tick()?;
                    let m = caps.get(0).expect("group 0");
                    out.push_str(&s[last..m.start()]);
                    match &rep {
                        V::Func(_) => {
                            let mut av: Vec<V> = caps.iter().map(|x| x.map(|x| V::str(x.as_str())).unwrap_or(V::Undef)).collect();
                            av.push(V::Num(u16_len(&s[..m.start()]) as f64));
                            av.push(V::str(s));
                            let rv = self.callback(&rep, av, line)?;
                            out.push_str(&self.to_s(&rv, line)?);
                        }
                        _ => {
                            let rs = self.to_s(&rep, line)?;
                            out.push_str(&expand_replacement(&rs, s, &caps, &names));
                        }
                    }
                    if out.len() > self.lim.string {
                        return Err(Fail::Limit(format!("string longer than {} bytes", self.lim.string)).into());
                    }
                    last = m.end();
                    if !r.global() {
                        break;
                    }
                }
                out.push_str(&s[last..]);
            }
            _ => {
                let needle = self.to_s(&pat, line)?;
                let mut positions = Vec::new();
                if needle.is_empty() {
                    // JS: empty search matches at every UTF-16 boundary (replaceAll) / at 0 (replace)
                    if all {
                        let mut p = 0;
                        positions.push(0);
                        for c in s.chars() {
                            p += c.len_utf8();
                            positions.push(p);
                        }
                    } else {
                        positions.push(0);
                    }
                } else if all {
                    positions.extend(s.match_indices(needle.as_str()).map(|(i, _)| i));
                } else if let Some(i) = s.find(needle.as_str()) {
                    positions.push(i);
                }
                let mut last = 0;
                for p in positions {
                    self.tick()?;
                    out.push_str(&s[last..p]);
                    let end = p + needle.len();
                    match &rep {
                        V::Func(_) => {
                            let av = vec![V::str(needle.as_str()), V::Num(u16_len(&s[..p]) as f64), V::str(s)];
                            let rv = self.callback(&rep, av, line)?;
                            out.push_str(&self.to_s(&rv, line)?);
                        }
                        _ => {
                            let rs = self.to_s(&rep, line)?;
                            out.push_str(&expand_str_replacement(&rs, s, p, end));
                        }
                    }
                    if out.len() > self.lim.string {
                        return Err(Fail::Limit(format!("string longer than {} bytes", self.lim.string)).into());
                    }
                    last = end;
                }
                out.push_str(&s[last.min(s.len())..]);
            }
        }
        self.mkstr(out)
    }

    // ------------------------------------------------ Array.prototype

    fn arr_method(&mut self, arr: Rc<RefCell<Vec<V>>>, name: &str, args: Vec<V>, line: u32) -> R<V> {
        let a = |i: usize| args.get(i).cloned().unwrap_or(V::Undef);
        let snapshot = |arr: &Rc<RefCell<Vec<V>>>| arr.borrow().clone();
        let len = arr.borrow().len();
        Ok(match name {
            "toString" => {
                let items = snapshot(&arr);
                V::str(self.join(&items, ",", line)?)
            }
            "join" => {
                let sep = match a(0) {
                    V::Undef => ",".to_string(),
                    v => self.to_s(&v, line)?,
                };
                let items = snapshot(&arr);
                V::str(self.join(&items, &sep, line)?)
            }
            "push" => {
                if len + args.len() > self.lim.array {
                    return Err(Fail::Limit(format!("array longer than {} elements", self.lim.array)).into());
                }
                self.charge(args.len() * 16)?;
                let mut b = arr.borrow_mut();
                b.extend(args);
                V::Num(b.len() as f64)
            }
            "unshift" => {
                if len + args.len() > self.lim.array {
                    return Err(Fail::Limit(format!("array longer than {} elements", self.lim.array)).into());
                }
                self.charge(args.len() * 16)?;
                let mut b = arr.borrow_mut();
                for (i, x) in args.into_iter().enumerate() {
                    b.insert(i, x);
                }
                V::Num(b.len() as f64)
            }
            "pop" => arr.borrow_mut().pop().unwrap_or(V::Undef),
            "shift" => {
                let mut b = arr.borrow_mut();
                if b.is_empty() {
                    V::Undef
                } else {
                    b.remove(0)
                }
            }
            "reverse" => {
                arr.borrow_mut().reverse();
                V::Arr(arr)
            }
            "at" => {
                let i = to_int(self.to_num(&a(0), line)?);
                let k = if i < 0.0 { len as f64 + i } else { i };
                if k < 0.0 || k >= len as f64 {
                    V::Undef
                } else {
                    arr.borrow()[k as usize].clone()
                }
            }
            "slice" => {
                let st = match a(0) {
                    V::Undef => 0,
                    v => {
                        let n = self.to_num(&v, line)?;
                        rel_index(n, len)
                    }
                };
                let en = match a(1) {
                    V::Undef => len,
                    v => {
                        let n = self.to_num(&v, line)?;
                        rel_index(n, len)
                    }
                };
                let v = if st < en { arr.borrow()[st..en].to_vec() } else { Vec::new() };
                self.mkarr(v)?
            }
            "splice" => {
                let st = match a(0) {
                    V::Undef => 0,
                    v => {
                        let n = self.to_num(&v, line)?;
                        rel_index(n, len)
                    }
                };
                let dc = match args.len() {
                    0 => 0,
                    1 => len - st,
                    _ => {
                        let n = self.to_num(&a(1), line)?;
                        (to_int(n).max(0.0) as usize).min(len - st)
                    }
                };
                let ins: Vec<V> = args.iter().skip(2).cloned().collect();
                if len - dc + ins.len() > self.lim.array {
                    return Err(Fail::Limit(format!("array longer than {} elements", self.lim.array)).into());
                }
                let removed: Vec<V> = arr.borrow_mut().splice(st..st + dc, ins).collect();
                self.mkarr(removed)?
            }
            "concat" => {
                let mut v = snapshot(&arr);
                for x in &args {
                    match x {
                        V::Arr(o) => v.extend(o.borrow().iter().cloned()),
                        _ => v.push(x.clone()),
                    }
                    if v.len() > self.lim.array {
                        return Err(Fail::Limit(format!("array longer than {} elements", self.lim.array)).into());
                    }
                }
                self.mkarr(v)?
            }
            "includes" | "indexOf" | "lastIndexOf" => {
                let x = a(0);
                let items = snapshot(&arr);
                match name {
                    "includes" => V::Bool(items.iter().any(|y| same_value_zero(&x, y))),
                    "indexOf" => V::Num(items.iter().position(|y| strict_eq(&x, y)).map(|p| p as f64).unwrap_or(-1.0)),
                    _ => V::Num(items.iter().rposition(|y| strict_eq(&x, y)).map(|p| p as f64).unwrap_or(-1.0)),
                }
            }
            "fill" => {
                let v = a(0);
                let st = match a(1) {
                    V::Undef => 0,
                    x => {
                        let n = self.to_num(&x, line)?;
                        rel_index(n, len)
                    }
                };
                let en = match a(2) {
                    V::Undef => len,
                    x => {
                        let n = self.to_num(&x, line)?;
                        rel_index(n, len)
                    }
                };
                for i in st..en {
                    arr.borrow_mut()[i] = v.clone();
                }
                V::Arr(arr)
            }
            "flat" => {
                let depth = match a(0) {
                    V::Undef => 1.0,
                    v => to_int(self.to_num(&v, line)?),
                };
                let mut out = Vec::new();
                self.flatten(&snapshot(&arr), depth, &mut out, line)?;
                self.mkarr(out)?
            }
            "map" | "filter" | "forEach" | "some" | "every" | "find" | "findIndex" | "findLast" | "findLastIndex" | "flatMap" => {
                let f = a(0);
                if !matches!(f, V::Func(_) | V::Native(_)) {
                    return js(line, format!("{} is not a function", self.type_desc(&f)));
                }
                let mut out = Vec::new();
                let idx: Vec<usize> = if name.starts_with("findLast") { (0..len).rev().collect() } else { (0..len).collect() };
                for i in idx {
                    self.tick()?;
                    let Some(x) = arr.borrow().get(i).cloned() else { break };
                    let r = self.callback(&f, vec![x.clone(), V::Num(i as f64), V::Arr(arr.clone())], line)?;
                    match name {
                        "map" => out.push(r),
                        "flatMap" => match r {
                            V::Arr(inner) => out.extend(inner.borrow().iter().cloned()),
                            r => out.push(r),
                        },
                        "filter" => {
                            if r.truthy() {
                                out.push(x)
                            }
                        }
                        "some" => {
                            if r.truthy() {
                                return Ok(V::Bool(true));
                            }
                        }
                        "every" => {
                            if !r.truthy() {
                                return Ok(V::Bool(false));
                            }
                        }
                        "find" | "findLast" => {
                            if r.truthy() {
                                return Ok(x);
                            }
                        }
                        "findIndex" | "findLastIndex" => {
                            if r.truthy() {
                                return Ok(V::Num(i as f64));
                            }
                        }
                        _ => {}
                    }
                    if out.len() > self.lim.array {
                        return Err(Fail::Limit(format!("array longer than {} elements", self.lim.array)).into());
                    }
                }
                match name {
                    "map" | "filter" | "flatMap" => self.mkarr(out)?,
                    "some" => V::Bool(false),
                    "every" => V::Bool(true),
                    "findIndex" | "findLastIndex" => V::Num(-1.0),
                    _ => V::Undef,
                }
            }
            "reduce" | "reduceRight" => {
                let f = a(0);
                if !matches!(f, V::Func(_) | V::Native(_)) {
                    return js(line, format!("{} is not a function", self.type_desc(&f)));
                }
                let idx: Vec<usize> = if name == "reduceRight" { (0..len).rev().collect() } else { (0..len).collect() };
                let mut it = idx.into_iter();
                let mut acc = if args.len() >= 2 {
                    a(1)
                } else {
                    match it.next() {
                        Some(i) => arr.borrow()[i].clone(),
                        None => return js(line, "Reduce of empty array with no initial value"),
                    }
                };
                for i in it {
                    self.tick()?;
                    let Some(x) = arr.borrow().get(i).cloned() else { break };
                    acc = self.callback(&f, vec![acc, x, V::Num(i as f64), V::Arr(arr.clone())], line)?;
                }
                acc
            }
            "sort" => {
                let f = a(0);
                let items = snapshot(&arr);
                let (mut defined, undef): (Vec<V>, Vec<V>) = items.into_iter().partition(|x| !matches!(x, V::Undef));
                let sorted = match f {
                    V::Undef => {
                        let mut keyed = Vec::new();
                        for x in defined.drain(..) {
                            let k: Vec<u16> = u16s(&self.to_s(&x, line)?);
                            keyed.push((k, x));
                        }
                        keyed.sort_by(|a, b| a.0.cmp(&b.0)); // stable, total
                        keyed.into_iter().map(|(_, x)| x).collect::<Vec<_>>()
                    }
                    V::Func(_) | V::Native(_) => self.merge_sort(defined, &f, line)?,
                    _ => return js(line, "The comparison function must be either a function or undefined"),
                };
                let mut b = arr.borrow_mut();
                *b = sorted;
                b.extend(undef);
                drop(b);
                V::Arr(arr)
            }
            _ => return js(line, format!("array.{name} is not a function")),
        })
    }

    fn flatten(&mut self, items: &[V], depth: f64, out: &mut Vec<V>, line: u32) -> R<()> {
        self.enter()?;
        for x in items {
            self.tick()?;
            match x {
                V::Arr(inner) if depth >= 1.0 => {
                    let v = inner.borrow().clone();
                    self.flatten(&v, depth - 1.0, out, line)?;
                }
                _ => out.push(x.clone()),
            }
            if out.len() > self.lim.array {
                return Err(Fail::Limit(format!("array longer than {} elements", self.lim.array)).into());
            }
        }
        self.depth -= 1;
        Ok(())
    }

    /// stable merge sort with a user comparator (never panics on inconsistent comparators)
    fn merge_sort(&mut self, v: Vec<V>, f: &V, line: u32) -> R<Vec<V>> {
        if v.len() <= 1 {
            return Ok(v);
        }
        let mut v = v;
        let right = v.split_off(v.len() / 2);
        let l = self.merge_sort(v, f, line)?;
        let r = self.merge_sort(right, f, line)?;
        let mut out = Vec::with_capacity(l.len() + r.len());
        let (mut i, mut j) = (0, 0);
        while i < l.len() && j < r.len() {
            self.tick()?;
            let c = self.callback(f, vec![l[i].clone(), r[j].clone()], line)?;
            let c = self.to_num(&c, line)?;
            if c > 0.0 {
                out.push(r[j].clone());
                j += 1;
            } else {
                out.push(l[i].clone());
                i += 1;
            }
        }
        out.extend_from_slice(&l[i..]);
        out.extend_from_slice(&r[j..]);
        Ok(out)
    }

    // ------------------------------------------------ Number.prototype

    fn num_method(&mut self, n: f64, name: &str, args: &[V], line: u32) -> R<V> {
        let a = |i: usize| args.get(i).cloned().unwrap_or(V::Undef);
        Ok(match name {
            "valueOf" => V::Num(n),
            "toString" => match a(0) {
                V::Undef => V::str(js_num_to_string(n)),
                v if self.to_num(&v, line)? == 10.0 => V::str(js_num_to_string(n)),
                _ => return unsup(line, "Number.toString(radix) other than 10"),
            },
            "toFixed" => {
                let d = to_int(self.to_num(&a(0), line)?);
                if !(0.0..=100.0).contains(&d) {
                    return js(line, "toFixed() digits argument must be between 0 and 100");
                }
                V::str(to_fixed(n, d as usize))
            }
            _ => return js(line, format!("number.{name} is not a function")),
        })
    }

    // ------------------------------------------------ natives

    fn call_native(&mut self, n: &str, args: Vec<V>, line: u32) -> R<V> {
        let a = |i: usize| args.get(i).cloned().unwrap_or(V::Undef);
        Ok(match n {
            "String" => {
                if args.is_empty() {
                    V::str("")
                } else {
                    let s = self.to_s(&a(0), line)?;
                    V::str(s)
                }
            }
            "Number" => V::Num(if args.is_empty() { 0.0 } else { self.to_num(&a(0), line)? }),
            "Boolean" => V::Bool(a(0).truthy()),
            "parseInt" => {
                let s = self.to_s(&a(0), line)?;
                let radix = match a(1) {
                    V::Undef => 0.0,
                    v => to_int(self.to_num(&v, line)?),
                };
                V::Num(parse_int(&s, radix))
            }
            "parseFloat" => {
                let s = self.to_s(&a(0), line)?;
                V::Num(parse_float(&s))
            }
            "isNaN" => V::Bool(self.to_num(&a(0), line)?.is_nan()),
            "isFinite" => V::Bool(self.to_num(&a(0), line)?.is_finite()),
            "moment" => V::Moment(Rc::new(RefCell::new(self.moment_create(&args, line)?))),
            _ => return js(line, format!("{n} is not a function")),
        })
    }

    fn call_native_member(&mut self, n: &str, name: &str, args: Vec<V>, line: u32) -> R<V> {
        let a = |i: usize| args.get(i).cloned().unwrap_or(V::Undef);
        Ok(match (n, name) {
            ("Math", f) => {
                let mut xs = Vec::new();
                for x in &args {
                    xs.push(self.to_num(x, line)?);
                }
                let x = xs.first().copied().unwrap_or(f64::NAN);
                V::Num(match f {
                    "abs" => x.abs(),
                    "ceil" => x.ceil(),
                    "floor" => x.floor(),
                    "trunc" => x.trunc(),
                    "round" => js_round(x),
                    "sign" => {
                        if x.is_nan() || x == 0.0 {
                            x
                        } else {
                            x.signum()
                        }
                    }
                    "sqrt" => x.sqrt(),
                    "pow" => js_pow(x, xs.get(1).copied().unwrap_or(f64::NAN)),
                    "min" => xs.iter().fold(f64::INFINITY, |m, &y| if y.is_nan() || m.is_nan() { f64::NAN } else if y < m || (y == 0.0 && m == 0.0 && y.is_sign_negative()) { y } else { m }),
                    "max" => xs.iter().fold(f64::NEG_INFINITY, |m, &y| if y.is_nan() || m.is_nan() { f64::NAN } else if y > m || (y == 0.0 && m == 0.0 && m.is_sign_negative()) { y } else { m }),
                    _ => return unsup(line, format!("Math.{f}")),
                })
            }
            ("JSON", "stringify") => {
                let indent = match a(2) {
                    V::Num(k) => " ".repeat(k.clamp(0.0, 10.0) as usize),
                    V::Str(s) => s.chars().take(10).collect(),
                    _ => String::new(),
                };
                if !a(1).is_nullish() {
                    return unsup(line, "JSON.stringify replacer");
                }
                match self.json(&a(0), &indent, "", line)? {
                    Some(s) => self.mkstr(s)?,
                    None => V::Undef,
                }
            }
            ("Array", "isArray") => V::Bool(matches!(a(0), V::Arr(_))),
            ("Array", "from") => {
                let items = match a(0) {
                    V::Arr(x) => x.borrow().clone(),
                    V::Str(s) => s.chars().map(|c| V::str(c.to_string())).collect(),
                    _ => return unsup(line, "Array.from() of this value"),
                };
                let f = a(1);
                let out = if f.is_nullish() {
                    items
                } else {
                    let mut o = Vec::new();
                    for (i, x) in items.into_iter().enumerate() {
                        self.tick()?;
                        o.push(self.callback(&f, vec![x, V::Num(i as f64)], line)?);
                    }
                    o
                };
                self.mkarr(out)?
            }
            ("Object", "keys" | "values" | "entries") => {
                let pairs: Vec<(String, V)> = match a(0) {
                    V::Obj(o) => {
                        let o = o.borrow();
                        o.keys().into_iter().map(|k| (k.clone(), o.get(&k).cloned().unwrap_or(V::Undef))).collect()
                    }
                    V::Arr(x) => x.borrow().iter().enumerate().map(|(i, v)| (i.to_string(), v.clone())).collect(),
                    V::Str(s) => u16s(&s).iter().enumerate().map(|(i, c)| (i.to_string(), V::str(from_u16(&[*c])))).collect(),
                    V::Undef | V::Null => return js(line, "Cannot convert undefined or null to object"),
                    V::Num(_) | V::Bool(_) => Vec::new(),
                    _ => return unsup(line, format!("Object.{name}() of this value")),
                };
                let v: Vec<V> = match name {
                    "keys" => pairs.into_iter().map(|(k, _)| V::str(k)).collect(),
                    "values" => pairs.into_iter().map(|(_, v)| v).collect(),
                    _ => pairs.into_iter().map(|(k, v)| V::arr(vec![V::str(k), v])).collect(),
                };
                self.mkarr(v)?
            }
            ("Object", "fromEntries") => {
                let items = self.iterate(&a(0), line)?;
                let mut o = Obj::default();
                for it in items {
                    let k = self.get_prop(&it, "0", line)?;
                    let v = self.get_prop(&it, "1", line)?;
                    let k = self.to_key(&k, line)?;
                    o.set(&k, v);
                }
                V::Obj(Rc::new(RefCell::new(o)))
            }
            ("Object", "assign") => {
                let t = a(0);
                let V::Obj(to) = &t else { return unsup(line, "Object.assign() onto a non-object") };
                for src in args.iter().skip(1) {
                    if let V::Obj(s) = src {
                        let s = s.borrow().props.clone();
                        for (k, v) in s {
                            to.borrow_mut().set(&k, v);
                        }
                    }
                }
                t
            }
            ("Number", "isInteger") => V::Bool(matches!(a(0), V::Num(x) if x.is_finite() && x.fract() == 0.0)),
            ("Number", "isFinite") => V::Bool(matches!(a(0), V::Num(x) if x.is_finite())),
            ("Number", "isNaN") => V::Bool(matches!(a(0), V::Num(x) if x.is_nan())),
            ("Number", "parseInt") => return self.call_native("parseInt", args, line),
            ("Number", "parseFloat") => return self.call_native("parseFloat", args, line),
            _ => return unsup(line, format!("`{n}.{name}`")),
        })
    }

    fn json(&mut self, v: &V, indent: &str, cur: &str, line: u32) -> R<Option<String>> {
        self.enter()?;
        self.tick()?;
        let r = (|| -> R<Option<String>> {
            Ok(Some(match v {
                V::Undef | V::Func(_) => return Ok(None),
                V::Null => "null".into(),
                V::Bool(b) => b.to_string(),
                V::Num(n) => {
                    if n.is_finite() {
                        js_num_to_string(*n)
                    } else {
                        "null".into()
                    }
                }
                V::Str(s) => json_quote(s),
                V::Moment(m) => {
                    let d = *m.borrow();
                    if d.is_valid() {
                        json_quote(&iso_string(&d))
                    } else {
                        "null".into()
                    }
                }
                V::Arr(a) => {
                    let items = a.borrow().clone();
                    if items.is_empty() {
                        return Ok(Some("[]".into()));
                    }
                    let inner = format!("{cur}{indent}");
                    let mut parts = Vec::new();
                    for x in &items {
                        parts.push(self.json(x, indent, &inner, line)?.unwrap_or_else(|| "null".into()));
                    }
                    if indent.is_empty() {
                        format!("[{}]", parts.join(","))
                    } else {
                        format!("[\n{inner}{}\n{cur}]", parts.join(&format!(",\n{inner}")))
                    }
                }
                V::Obj(o) => {
                    let pairs: Vec<(String, V)> = {
                        let o = o.borrow();
                        o.keys().into_iter().map(|k| (k.clone(), o.get(&k).cloned().unwrap_or(V::Undef))).collect()
                    };
                    let inner = format!("{cur}{indent}");
                    let mut parts = Vec::new();
                    for (k, x) in &pairs {
                        if let Some(s) = self.json(x, indent, &inner, line)? {
                            let sep = if indent.is_empty() { ":" } else { ": " };
                            parts.push(format!("{}{sep}{s}", json_quote(k)));
                        }
                    }
                    if parts.is_empty() {
                        "{}".into()
                    } else if indent.is_empty() {
                        format!("{{{}}}", parts.join(","))
                    } else {
                        format!("{{\n{inner}{}\n{cur}}}", parts.join(&format!(",\n{inner}")))
                    }
                }
                V::File(_) | V::Regex(_) => "{}".into(),
                V::Ns(_) | V::Native(_) => return unsup(line, "JSON.stringify of a builtin"),
            }))
        })();
        self.depth -= 1;
        let r = r?;
        if let Some(s) = &r {
            if s.len() > self.lim.string {
                return Err(Fail::Limit(format!("string longer than {} bytes", self.lim.string)).into());
            }
        }
        Ok(r)
    }

    // ------------------------------------------------ moment

    pub fn moment_create(&mut self, args: &[V], line: u32) -> R<Dt> {
        let a0 = args.first().cloned().unwrap_or(V::Undef);
        let a1 = args.get(1).cloned().unwrap_or(V::Undef);
        let strict = matches!(args.get(2), Some(V::Bool(true)));
        if args.len() > 3 || (args.len() == 3 && !matches!(args.get(2), Some(V::Bool(_)))) {
            return unsup(line, "moment() with a locale argument");
        }
        Ok(match (&a0, &a1) {
            (V::Undef, V::Undef) => self.now,
            (V::Moment(m), _) => *m.borrow(),
            (V::Num(n), V::Undef) => Dt::from_epoch(*n, self.now.offset()),
            (V::Null, _) => Dt::invalid(),
            // moment(undefined, fmt): invalid (oracle 566 via tp.date.weekday)
            (V::Undef, V::Str(_)) => Dt::invalid(),
            (V::Str(s), V::Undef) => match Dt::parse_iso(s, &self.now) {
                Ok(d) => d,
                // moment falls back to the browser's Date(string): a string without any digit is
                // Invalid Date in every engine ("My Note"); anything else stays refused (engine-specific)
                Err(_) if !s.chars().any(|c| c.is_ascii_digit()) => Dt::invalid(),
                Err(_) => return unsup(line, format!("moment(\"{s}\") without a format (non-ISO date string)")),
            },
            (V::Str(s), V::Str(f)) => match Dt::parse(s, f, strict, &self.now) {
                Ok(d) => d,
                Err(t) => return unsup(line, format!("moment parse format token `{t}`")),
            },
            _ => return unsup(line, "moment() with these arguments"),
        })
    }

    fn duration_from(&mut self, n: &V, unit: &V, line: u32) -> R<Duration> {
        Ok(match (n, unit) {
            (V::Num(x), V::Undef) => Duration { ms: *x, ..Default::default() },
            (V::Num(x), V::Str(u)) => Duration::of(*x, u),
            (V::Str(s), V::Str(u)) => {
                let x = js_to_number(s);
                if x.is_nan() {
                    return unsup(line, "moment add/subtract with a non-numeric string amount");
                }
                Duration::of(x, u)
            }
            (V::Str(s), V::Undef) => Duration::parse(s),
            (V::Obj(o), V::Undef) => {
                let mut d = Duration::default();
                let props = o.borrow().props.clone();
                for (k, v) in props {
                    let x = self.to_num(&v, line)?;
                    let p = Duration::of(x, &k);
                    d.ms += p.ms;
                    d.days += p.days;
                    d.months += p.months;
                }
                d
            }
            (V::Undef | V::Null, _) => Duration::default(),
            _ => return unsup(line, "moment add/subtract with these arguments"),
        })
    }

    fn moment_method(&mut self, m: Rc<RefCell<Dt>>, name: &str, args: &[V], line: u32) -> R<V> {
        let a = |i: usize| args.get(i).cloned().unwrap_or(V::Undef);
        let d = *m.borrow();
        let set = |nd: Dt| {
            *m.borrow_mut() = nd;
            V::Moment(m.clone())
        };
        let unit_of = |v: &V| -> String {
            match v {
                V::Str(s) => s.to_string(),
                _ => String::new(),
            }
        };
        Ok(match name {
            "format" => {
                let f = match a(0) {
                    V::Undef | V::Null => String::new(),
                    V::Str(s) => s.to_string(),
                    v => self.to_s(&v, line)?,
                };
                let f = if f.is_empty() { "YYYY-MM-DDTHH:mm:ssZ".to_string() } else { f };
                self.mkstr(d.format(&f))?
            }
            "add" | "subtract" => {
                let du = self.duration_from(&a(0), &a(1), line)?;
                set(d.add_duration(&du, if name == "add" { 1.0 } else { -1.0 }))
            }
            "clone" => V::Moment(Rc::new(RefCell::new(d))),
            "startOf" => set(d.start_of(&unit_of(&a(0)))),
            "endOf" => set(d.end_of(&unit_of(&a(0)))),
            "isValid" => V::Bool(d.is_valid()),
            "valueOf" => V::Num(if d.is_valid() { d.epoch_ms() as f64 } else { f64::NAN }),
            "unix" => V::Num(if d.is_valid() { (d.epoch_ms() as f64 / 1000.0).floor() } else { f64::NAN }),
            "toISOString" => {
                if d.is_valid() {
                    V::str(iso_string(&d))
                } else {
                    V::Null
                }
            }
            "toString" => V::str(moment_to_string(&d)),
            "daysInMonth" => {
                if !d.is_valid() {
                    V::Num(f64::NAN)
                } else {
                    let (y, mo, ..) = d.fields();
                    V::Num(super::date::days_in_month(y, mo) as f64)
                }
            }
            "isLeapYear" => {
                let (y, ..) = d.fields();
                V::Bool(d.is_valid() && super::date::days_in_month(y, 2) == 29)
            }
            "get" => V::Num(d.get(&unit_of(&a(0))).unwrap_or(f64::NAN)),
            "set" => match a(0) {
                V::Str(u) => {
                    let x = self.to_num(&a(1), line)?;
                    set(d.set(&u, x))
                }
                _ => return unsup(line, "moment.set() with an object"),
            },
            "diff" => {
                let other = match a(0) {
                    V::Moment(o) => *o.borrow(),
                    v => self.moment_create(&[v], line)?,
                };
                V::Num(d.diff(&other, &unit_of(&a(1)), a(2).truthy()))
            }
            "isBefore" | "isAfter" | "isSame" | "isSameOrBefore" | "isSameOrAfter" => {
                let other = match a(0) {
                    V::Moment(o) => *o.borrow(),
                    v => self.moment_create(&[v], line)?,
                };
                if !d.is_valid() || !other.is_valid() {
                    return Ok(V::Bool(false));
                }
                let u = unit_of(&a(1));
                let (x, lo, hi) = if u.is_empty() {
                    let t = d.epoch_ms();
                    (other.epoch_ms(), t, t)
                } else {
                    (other.epoch_ms(), d.start_of(&u).epoch_ms(), d.end_of(&u).epoch_ms())
                };
                // moment: a.isBefore(b, u) <=> a.endOf(u) < b ; isAfter <=> b < a.startOf(u)
                V::Bool(match name {
                    "isBefore" => hi < x,
                    "isAfter" => x < lo,
                    "isSame" => lo <= x && x <= hi,
                    "isSameOrBefore" => hi < x || (lo <= x && x <= hi),
                    _ => x < lo || (lo <= x && x <= hi),
                })
            }
            _ => {
                // getter/setter by unit name
                let unit = match name {
                    "day" | "days" => "day",
                    "weekday" => "weekday",
                    "isoWeekday" => "isoWeekday",
                    "date" | "dates" => "date",
                    "month" | "months" => "month",
                    "year" | "years" => "year",
                    "hour" | "hours" => "hour",
                    "minute" | "minutes" => "minute",
                    "second" | "seconds" => "second",
                    "millisecond" | "milliseconds" => "millisecond",
                    "week" | "weeks" => "week",
                    "isoWeek" | "isoWeeks" => "isoWeek",
                    "quarter" | "quarters" => "quarter",
                    "dayOfYear" => "dayOfYear",
                    "weekYear" => "weekYear",
                    "isoWeekYear" => "isoWeekYear",
                    _ => return js(line, format!("moment.{name} is not a function")),
                };
                match a(0) {
                    V::Undef => V::Num(d.get(unit).unwrap_or(f64::NAN)),
                    v => {
                        if matches!(unit, "week" | "isoWeek" | "dayOfYear" | "weekYear" | "isoWeekYear") {
                            return unsup(line, format!("moment.{name}(value) setter"));
                        }
                        if let V::Str(_) = v {
                            return unsup(line, format!("moment.{name}(string)"));
                        }
                        let x = self.to_num(&v, line)?;
                        set(d.set(unit, x))
                    }
                }
            }
        })
    }

    // ------------------------------------------------ tp

    fn tp_prop(&mut self, ns: &str, key: &str, line: u32) -> R<V> {
        let c = self.ctx;
        Ok(match (ns, key) {
            ("tp", "frontmatter") => self.frontmatter.clone(),
            ("tp", n) if TP_NS.contains(&n) => V::Ns(match n {
                "date" => "tp.date",
                "file" => "tp.file",
                "system" => "tp.system",
                _ => "tp.config",
            }),
            ("tp.file", "title") => V::str(FileRec { path: c.target.path.clone() }.basename()),
            ("tp.file", "content") => V::str(c.target.content.as_str()),
            ("tp.file", "tags") => V::arr(c.target.tags.iter().map(|t| V::str(t.as_str())).collect()),
            ("tp.config", "template_file") => V::File(Rc::new(FileRec { path: c.template_path.clone() })),
            ("tp.config", "target_file") => V::File(Rc::new(FileRec { path: self.tpath.clone() })),
            ("tp.config", "active_file") => match &c.active_path {
                Some(p) => V::File(Rc::new(FileRec { path: p.clone() })),
                None => V::Undef,
            },
            ("tp.config", "run_mode") => V::Num(c.run_mode as f64),
            _ => return unsup(line, format!("`{ns}.{key}`")),
        })
    }

    fn next_answer(&mut self, req: InputReq) -> R<Answer> {
        if self.answers_used >= self.lim.prompts {
            return Err(Fail::Limit(format!("more than {} prompts in one render", self.lim.prompts)).into());
        }
        match self.ctx.answers.get(self.answers_used) {
            Some(a) => {
                self.answers_used += 1;
                Ok(a.clone())
            }
            None => Err(Fail::Need(req).into()),
        }
    }

    fn push_op(&mut self, op: Op, line: u32) -> R<()> {
        if self.ops.len() >= self.lim.ops {
            return Err(Fail::Limit(format!("more than {} file operations in one render", self.lim.ops)).into());
        }
        let _ = line;
        self.ops.push(op);
        Ok(())
    }

    fn opt_str(&mut self, v: &V, line: u32) -> R<Option<String>> {
        Ok(match v {
            V::Undef | V::Null => None,
            v => Some(self.to_s(v, line)?),
        })
    }

    fn date_fmt(&mut self, v: &V, default: &str, line: u32) -> R<String> {
        Ok(match v {
            V::Undef => default.to_string(),
            V::Null => "YYYY-MM-DDTHH:mm:ssZ".to_string(),
            V::Str(s) if s.is_empty() => "YYYY-MM-DDTHH:mm:ssZ".to_string(),
            V::Str(s) => s.to_string(),
            v => self.to_s(v, line)?,
        })
    }

    /// tp.date.now/weekday reference: moment(reference, reference_format) unconditionally
    /// (no args = now; undefined ref + format = Invalid date, oracle D32/D34; ""/null = Invalid
    /// date, D30/D31); only a TRUTHY reference that fails to parse is a visible error (D33/D36/D38).
    fn date_reference(&mut self, r: V, f: V, line: u32) -> R<Dt> {
        let check = r.truthy();
        let d = match (&r, &f) {
            (V::Str(s), _) if s.is_empty() => Dt::invalid(),
            _ => self.moment_create(&[r, f], line)?,
        };
        if check && !d.is_valid() {
            return Err(Fail::Throw(V::str("Invalid reference date format, try specifying one with the argument 'reference_format'"), line).into());
        }
        Ok(d)
    }

    fn call_tp(&mut self, ns: &str, name: &str, args: Vec<V>, line: u32) -> R<V> {
        let a = |i: usize| args.get(i).cloned().unwrap_or(V::Undef);
        let c = self.ctx;
        Ok(match (ns, name) {
            ("tp.date", "now") => {
                let fmt = self.date_fmt(&a(0), "YYYY-MM-DD", line)?;
                let base = self.date_reference(a(2), a(3), line)?;
                let du = match a(1) {
                    V::Undef => Duration::default(),
                    V::Num(n) => Duration::of(n, "days"),
                    V::Str(s) => Duration::parse(&s),
                    _ => return unsup(line, "tp.date.now() offset of this type"),
                };
                self.mkstr(base.add_duration(&du, 1.0).format(&fmt))?
            }
            ("tp.date", "tomorrow") | ("tp.date", "yesterday") => {
                let fmt = self.date_fmt(&a(0), "YYYY-MM-DD", line)?;
                let n = if name == "tomorrow" { 1.0 } else { -1.0 };
                self.mkstr(self.now.add(n, "days").format(&fmt))?
            }
            ("tp.date", "weekday") => {
                let fmt = self.date_fmt(&a(0), "YYYY-MM-DD", line)?;
                // moment(reference, reference_format) unconditionally: no reference = now, a format
                // without a reference = Invalid date (oracle 566)
                let base = self.date_reference(a(2), a(3), line)?;
                let w = self.to_num(&a(1), line)?;
                self.mkstr(base.set("weekday", w).format(&fmt))?
            }
            ("tp.file", "creation_date") | ("tp.file", "last_modified_date") => {
                let fmt = self.date_fmt(&a(0), "YYYY-MM-DD HH:mm", line)?;
                let ms = if name == "creation_date" { c.target.ctime_ms } else { c.target.mtime_ms };
                let d = Dt::from_epoch(ms as f64, self.now.offset());
                self.mkstr(d.format(&fmt))?
            }
            ("tp.file", "cursor") => {
                let n = match a(0) {
                    V::Undef => String::new(),
                    v => self.to_s(&v, line)?,
                };
                V::str(format!("<% tp.file.cursor({n}) %>"))
            }
            ("tp.file", "folder") => {
                let abs = a(0).truthy();
                let tp = self.tpath.clone();
                let parent = match tp.rfind('/') {
                    Some(i) => &tp[..i],
                    None => "",
                };
                V::str(if abs {
                    if parent.is_empty() {
                        "/".to_string()
                    } else {
                        parent.to_string()
                    }
                } else {
                    parent.rsplit('/').next().unwrap_or("").to_string()
                })
            }
            ("tp.file", "path") => {
                if a(0).truthy() {
                    V::str(self.tpath.as_str())
                } else {
                    V::str(format!("{}/{}", c.vault_abs, self.tpath))
                }
            }
            ("tp.file", "selection") => V::str(c.selection.as_str()),
            ("tp.file", "find_tfile") => {
                let n = self.to_s(&a(0), line)?;
                if !vault_path_ok(&n) {
                    return unsup(line, format!("path outside the vault or hidden: {n:?}"));
                }
                match self.host.resolve_link(&n, "") {
                    Some(p) => V::File(Rc::new(FileRec { path: p })),
                    None => V::Null,
                }
            }
            ("tp.file", "exists") => {
                let p = self.to_s(&a(0), line)?;
                if !vault_path_ok(&p) {
                    return unsup(line, format!("path outside the vault or hidden: {p:?}"));
                }
                V::Bool(self.host.exists(&p))
            }
            ("tp.file", "include") => {
                let path = match a(0) {
                    V::File(f) => f.path.clone(),
                    V::Str(s) => {
                        let t = s.trim();
                        let Some(link) = t.strip_prefix("[[").and_then(|x| x.strip_suffix("]]")) else {
                            return js(line, "Invalid file format, provide an obsidian link between quotes.");
                        };
                        let link = link.split('|').next().unwrap_or(link);
                        if link.contains('#') {
                            return unsup(line, "tp.file.include of a section/block link");
                        }
                        if !vault_path_ok(link) {
                            return unsup(line, format!("path outside the vault or hidden: {link:?}"));
                        }
                        match self.host.resolve_link(link, "") {
                            Some(p) => p,
                            None => return js(line, format!("File {link} doesn't exist")),
                        }
                    }
                    _ => return js(line, "Invalid file format, provide an obsidian link between quotes."),
                };
                let out = self.include(&path, line)?;
                self.mkstr(out)?
            }
            ("tp.file", "create_new") => {
                let (template, content) = match a(0) {
                    V::File(f) => (Some(f.path.clone()), None),
                    V::Str(s) => (None, Some(s.to_string())),
                    _ => return unsup(line, "tp.file.create_new() template of this type"),
                };
                let filename = self.opt_str(&a(1), line)?;
                let folder = match a(3) {
                    V::Undef | V::Null => None,
                    V::Str(s) => Some(s.to_string()),
                    V::File(f) => Some(f.path.clone()),
                    _ => return unsup(line, "tp.file.create_new() folder of this type"),
                };
                let open = a(2).truthy();
                let fname = filename.clone().unwrap_or_else(|| "Untitled".into());
                let path = match &folder {
                    Some(f) if !f.is_empty() && f != "/" => format!("{}/{fname}.md", f.trim_matches('/')),
                    _ => format!("{fname}.md"),
                };
                if !vault_path_ok(&path) {
                    return unsup(line, format!("path outside the vault or hidden: {path:?}"));
                }
                self.push_op(Op::CreateNew { template, content, filename, folder, open }, line)?;
                V::File(Rc::new(FileRec { path }))
            }
            ("tp.file", "rename") => {
                let t = self.to_s(&a(0), line)?;
                if t.is_empty() || t.contains('/') || !vault_path_ok(&t) {
                    return unsup(line, format!("invalid new title {t:?}"));
                }
                let ext = ext_of(&self.tpath).to_string();
                self.tpath = match self.tpath.rfind('/') {
                    Some(i) => format!("{}/{}{}", &self.tpath[..i], t, ext),
                    None => format!("{t}{ext}"),
                };
                self.push_op(Op::Rename { new_title: t }, line)?;
                // Templater's rename/move resolve to "" (oracle 066/107/291 print nothing)
                V::str("")
            }
            ("tp.file", "move") => {
                let p = self.to_s(&a(0), line)?;
                // the docs' own examples move to "/Folder/name": a leading slash means vault root
                let p = p.strip_prefix('/').unwrap_or(&p).to_string();
                if !vault_path_ok(&p) {
                    return unsup(line, format!("path outside the vault or hidden: {p:?}"));
                }
                if !a(1).is_nullish() {
                    return unsup(line, "tp.file.move() of another file");
                }
                self.tpath = format!("{}{}", p, ext_of(&self.tpath));
                self.push_op(Op::Move { new_path: p }, line)?;
                V::str("")
            }
            ("tp.system", "prompt") => {
                let prompt = self.opt_str(&a(0), line)?.unwrap_or_default();
                let default = self.opt_str(&a(1), line)?;
                let throw = a(2).truthy();
                let multiline = a(3).truthy();
                let k = self.answers_used;
                match self.next_answer(InputReq::Prompt { k, prompt, default, multiline })? {
                    Answer::Text(Some(s)) => self.mkstr(s)?,
                    Answer::Text(None) => {
                        if throw {
                            return Err(Fail::Throw(V::str("Cancelled prompt"), line).into());
                        }
                        V::Null
                    }
                    _ => return js(line, "answer kind mismatch (prompt)"),
                }
            }
            ("tp.system", "suggester") | ("tp.system", "multi_suggester") => {
                let items = match a(1) {
                    V::Arr(x) => x.borrow().clone(),
                    _ => return js(line, "suggester items must be an array"),
                };
                let labels: Vec<String> = match a(0) {
                    V::Arr(x) => {
                        let v = x.borrow().clone();
                        let mut o = Vec::new();
                        for t in &v {
                            o.push(self.to_s(t, line)?);
                        }
                        o
                    }
                    f @ (V::Func(_) | V::Native(_)) => {
                        let mut o = Vec::new();
                        for it in &items {
                            self.tick()?;
                            let r = self.callback(&f, vec![it.clone()], line)?;
                            o.push(self.to_s(&r, line)?);
                        }
                        o
                    }
                    _ => return js(line, "suggester text_items must be an array or a function"),
                };
                let throw = a(2).truthy();
                let placeholder = self.opt_str(&a(3), line)?.unwrap_or_default();
                let limit = match a(4) {
                    V::Num(n) => Some(n.max(0.0) as usize),
                    _ => None,
                };
                let k = self.answers_used;
                let multi = name == "multi_suggester";
                let req = InputReq::Suggest { k, labels, placeholder, limit, multi };
                match (self.next_answer(req)?, multi) {
                    (Answer::Pick(Some(i)), false) => items.get(i).cloned().unwrap_or(V::Undef),
                    (Answer::Pick(None), false) | (Answer::Picks(None), true) => {
                        if throw {
                            return Err(Fail::Throw(V::str("Cancelled prompt"), line).into());
                        }
                        V::Null
                    }
                    (Answer::Picks(Some(ix)), true) => {
                        let v: Vec<V> = ix.iter().filter_map(|i| items.get(*i).cloned()).collect();
                        self.mkarr(v)?
                    }
                    _ => return js(line, "answer kind mismatch (suggester)"),
                }
            }
            _ => return unsup(line, format!("`{ns}.{name}()`")),
        })
    }

    fn include(&mut self, path: &str, line: u32) -> R<String> {
        if self.include_stack.iter().any(|p| p == path) {
            return Err(Fail::Limit(format!("include cycle: {} -> {path}", self.include_stack.join(" -> "))).into());
        }
        if self.include_stack.len() > self.lim.include_depth {
            return Err(Fail::Limit(format!("include depth above {}", self.lim.include_depth)).into());
        }
        self.templates += 1;
        if self.templates > self.lim.templates {
            return Err(Fail::Limit(format!("more than {} templates in one render", self.lim.templates)).into());
        }
        let Some(src) = self.host.read(path) else {
            return js(line, format!("File {path} doesn't exist"));
        };
        if src.len() > self.lim.template_size {
            return Err(Fail::Limit(format!("template {path} larger than {} bytes", self.lim.template_size)).into());
        }
        let prog = match super::api::compile(&src) {
            Ok(p) => p,
            Err(refusals) => {
                let first = refusals.first().map(|r| format!("{} (line {})", r.construct, r.line)).unwrap_or_default();
                return unsup(line, format!("included template {path} is refused: {first}"));
            }
        };
        self.include_stack.push(path.to_string());
        let saved = self.depth;
        let r = self.run_program(Rc::new(prog));
        self.depth = saved;
        self.include_stack.pop();
        r.map_err(Ctl::F)
    }
}

fn is_chain(e: &Expr) -> bool {
    matches!(e.k, Ek::Member(..) | Ek::Index(..) | Ek::Call(..))
}

/// clamp a position argument (includes/indexOf/startsWith/substring)
fn rel_pos(n: f64, len: usize) -> usize {
    let n = to_int(n);
    if n < 0.0 {
        0
    } else {
        n.min(len as f64) as usize
    }
}

fn find_u16(h: &[u16], n: &[u16], from: usize) -> Option<usize> {
    if n.is_empty() {
        return Some(from.min(h.len()));
    }
    if n.len() > h.len() {
        return None;
    }
    (from..=h.len() - n.len()).find(|&i| h[i..].starts_with(n))
}

fn regex_split(re: &regex::Regex, s: &str) -> Vec<String> {
    if s.is_empty() {
        return if re.is_match("") { Vec::new() } else { vec![String::new()] };
    }
    let mut out = Vec::new();
    let mut last = 0;
    for caps in re.captures_iter(s) {
        let m = caps.get(0).expect("group 0");
        // JS: an empty match at the end/start position never splits
        if m.start() == m.end() && (m.start() == 0 || m.start() >= s.len()) {
            continue;
        }
        if m.end() == last && m.start() == m.end() {
            continue;
        }
        out.push(s[last..m.start()].to_string());
        for g in caps.iter().skip(1) {
            out.push(g.map(|x| x.as_str().to_string()).unwrap_or_default());
        }
        last = m.end();
    }
    out.push(s[last..].to_string());
    out
}

pub fn to_i32(n: f64) -> i32 {
    to_u32(n) as i32
}
pub fn to_u32(n: f64) -> u32 {
    if !n.is_finite() {
        return 0;
    }
    let m = n.trunc().rem_euclid(4294967296.0);
    m as u32
}
fn js_pow(x: f64, y: f64) -> f64 {
    if y.is_nan() || ((x == 1.0 || x == -1.0) && y.is_infinite()) {
        return f64::NAN;
    }
    x.powf(y)
}
fn js_round(x: f64) -> f64 {
    if !x.is_finite() || x == 0.0 {
        return x;
    }
    if (-0.5..0.0).contains(&x) {
        return -0.0;
    }
    (x + 0.5).floor()
}

fn parse_int(s: &str, radix: f64) -> f64 {
    let t = js_trim_start(s);
    let (neg, t) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let mut r = radix as u32;
    let mut t = t;
    if r == 0 {
        r = 10;
        if t.starts_with("0x") || t.starts_with("0X") {
            r = 16;
            t = &t[2..];
        }
    } else if r == 16 && (t.starts_with("0x") || t.starts_with("0X")) {
        t = &t[2..];
    }
    if !(2..=36).contains(&r) {
        return f64::NAN;
    }
    let digits: Vec<u32> = t.chars().map_while(|c| c.to_digit(r)).collect();
    if digits.is_empty() {
        return f64::NAN;
    }
    let mut v = 0f64;
    for d in digits {
        v = v * r as f64 + d as f64;
    }
    if neg {
        -v
    } else {
        v
    }
}

pub fn json_quote(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            '\u{8}' => o.push_str("\\b"),
            '\u{c}' => o.push_str("\\f"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

pub fn moment_to_string(d: &Dt) -> String {
    if !d.is_valid() {
        return "Invalid date".into();
    }
    d.format("ddd MMM DD YYYY HH:mm:ss [GMT]ZZ")
}
pub fn iso_string(d: &Dt) -> String {
    Dt::from_epoch(d.epoch_ms() as f64, 0).format("YYYY-MM-DD[T]HH:mm:ss.SSS[Z]")
}

/// JSON (frontmatter) -> value
pub fn json_to_v(j: &serde_json::Value, depth: u32) -> V {
    use serde_json::Value as J;
    if depth > 64 {
        return V::Null;
    }
    match j {
        J::Null => V::Null,
        J::Bool(b) => V::Bool(*b),
        J::Number(n) => V::Num(n.as_f64().unwrap_or(f64::NAN)),
        J::String(s) => V::str(s.as_str()),
        J::Array(a) => V::arr(a.iter().map(|x| json_to_v(x, depth + 1)).collect()),
        J::Object(o) => V::obj(
            o.iter()
                .filter(|(k, _)| !FORBIDDEN_KEYS.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), json_to_v(v, depth + 1)))
                .collect(),
        ),
    }
}

/// Engine-side path confinement for every path a template hands to the host
/// or to a pending op (the host/UI still applies its own safe_rel on top):
/// vault-relative, no `..`/`.` segments, no absolute/drive/UNC paths, no
/// backslashes or control characters, no hidden (dot) segments.
pub fn vault_path_ok(p: &str) -> bool {
    if p.is_empty() || p.len() > 1024 || p.starts_with('/') || p.contains('\\') || p.chars().any(|c| c.is_control()) {
        return false;
    }
    if p.len() >= 2 && p.as_bytes()[1] == b':' {
        return false;
    }
    p.split('/').all(|seg| !seg.is_empty() && seg != "." && seg != ".." && !seg.starts_with('.'))
}

/// ".md" part of a vault path ("" if none): Templater keeps the extension on rename/move
fn ext_of(p: &str) -> &str {
    let base = p.rsplit('/').next().unwrap_or(p);
    match base.rfind('.') {
        Some(i) if i > 0 => &base[i..],
        _ => "",
    }
}
