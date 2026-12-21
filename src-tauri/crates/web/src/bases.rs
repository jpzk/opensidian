// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* bases.rs — Bases P6 (SPEC §5 "P6"): the web host of the Bases commands. The desktop's
   basescmd.rs over the core Vault trait (OPFS in the browser, MemVault in `cargo test`).
   Everything that is not IO — the engine (parse / query / render / span writer) and the
   command answers (core bases::cmd + bases::cmdedit) — is the SAME code the desktop runs;
   this file only reads / writes bytes and keeps the handle table.

   - Dataset (SEM-1/41/42): a recursive list() of the vault; dot segments are skipped (config
     dir); OPFS has no symlinks. Notes (`.md`) are read (capped at NOTE_MAX), every other file
     is stat only. OPFS has no creation time: file.ctime = the mtime.
   - Snapshot: a fresh query (open / vault-changed) re-lists the vault and re-reads only notes
     whose size or mtime moved; an entry whose mtime is within RACY_MS of the previous walk is
     re-read and compared by bytes (a same-size rewrite in the same tick). No await ever holds
     the state borrow: IO first, then one synchronous merge.
   - Writes (D-3 / D-5): the op is applied to the file's CURRENT bytes, the file is re-read
     right before the write and the round restarts if it moved (an external write survives and
     the op is re-based on it). The OPFS write (createWritable … close) commits atomically.
   - D-1: the web build has no native consent dialog, so there is no grant: bases_net_get
     answers granted/allowed false and bases_net_set never grants — every remote image is a
     placeholder and no request is made (0 requests before consent).
   - tz: the UI passes its Intl zone (ui/plugins/bases.js tzName); nothing here assumes one. */
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

use opensidian_core::bases::cmd::*;
use opensidian_core::bases::cmdedit::*;
use opensidian_core::bases::expr::value::DateStyle;
use opensidian_core::bases::query::{run_view, summary_previews, FileTable, Rendered};
use opensidian_core::bases::schema::{parse_base, BaseDef, BaseError};
use opensidian_core::bases::write::{semantic, V};
use opensidian_core::{clock, props, Vault};
use serde_json::{json, Value as J};

/// mtime granularity margin for the racy-clean re-read (desktop basescmd RACY_MS)
const RACY_MS: i64 = 2000;
/// directory depth bound of the dataset walk
const WALK_DEPTH: usize = 64;

/// where a handle's base source lives: a `.base` file, or the `nth` ```base fence of a note
#[derive(Clone, Debug, PartialEq)]
pub struct Src {
    pub rel: String,
    pub fence: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
struct Key {
    gen: u64,
    def_gen: u64,
    view: usize,
    this: Option<String>,
    search: String,
    tz: String,
}

struct Open {
    path: String,
    fence: Option<usize>,
    def: Result<BaseDef, BaseError>,
    def_gen: u64,
    cache: Option<(Key, Rendered, Vec<usize>)>,
}

#[derive(Default)]
struct State {
    files: BTreeMap<String, SnapFile>,
    types: HashMap<String, String>,
    /// snapshot generation (0 = never walked)
    gen: u64,
    walk_ms: i64,
    handles: HashMap<u64, Open>,
    next: u64,
    /// the parsed table of (gen, tz) — rebuilt when either moves
    table: Option<(u64, String, FileTable)>,
}

impl State {
    fn table(&mut self, tz: &str, now_ms: f64) -> &FileTable {
        let hit = self.table.as_ref().is_some_and(|(g, z, _)| *g == self.gen && z == tz);
        if !hit {
            self.table = None; // one table in memory at a time
            let t = file_table(self.files.iter(), self.types.clone(), zone(tz), now_ms);
            self.table = Some((self.gen, tz.to_string(), t));
        }
        let t = &mut self.table.as_mut().unwrap().2;
        t.set_now(now_ms);
        t
    }
}

/// what one query asks for (desktop basescmd::Ask)
pub struct Ask<'a> {
    pub handle: u64,
    pub view: Option<&'a str>,
    pub this: Option<&'a str>,
    pub from: usize,
    pub to: usize,
    pub search: &'a str,
    pub tz: &'a str,
    pub fresh: bool,
    pub now_ms: f64,
    pub remote_ok: bool,
}

#[derive(Default)]
pub struct Bases {
    st: RefCell<State>,
}

/// read a vault file of at most `max` bytes (the desktop's capped vaultfs::read)
async fn read_capped(v: &dyn Vault, rel: &str, max: u64) -> Result<Vec<u8>, String> {
    match v.stat(rel).await {
        Ok(Some(m)) if m.is_dir => return Err(format!("{rel} is a folder")),
        Ok(Some(m)) if m.size > max => return Err(format!("{rel} is larger than {max} bytes")),
        Ok(Some(_)) => {}
        Ok(None) => return Err(format!("{rel} not found")),
        Err(e) => return Err(e.to_string()),
    }
    v.read(rel).await.map_err(|e| e.to_string())
}

/// the vault's property types (.obsidian/types.json; unreadable = none)
pub async fn types_of(v: &dyn Vault) -> Types {
    Types(props::types_from_json(&v.read_string(props::TYPES_REL).await.unwrap_or_default()))
}

/// every visible file of the vault: (vault path, size, mtime ms). Dot segments skipped.
pub async fn walk(v: &dyn Vault) -> Vec<(String, u64, i64)> {
    let mut out = Vec::new();
    let mut dirs = vec![(String::new(), 0usize)];
    while let Some((d, depth)) = dirs.pop() {
        let Ok(es) = v.list(&d).await else { continue };
        for e in es {
            if e.name.starts_with('.') {
                continue;
            }
            let p = if d.is_empty() { e.name.clone() } else { format!("{d}/{}", e.name) };
            if e.meta.is_dir {
                if depth + 1 < WALK_DEPTH {
                    dirs.push((p, depth + 1));
                }
            } else if out.len() < FILES_MAX {
                out.push((p, e.meta.size, e.meta.mtime_ms as i64));
            }
        }
    }
    out.sort();
    out
}

impl Src {
    pub async fn read(&self, v: &dyn Vault) -> Result<String, String> {
        let max = if self.fence.is_some() { NOTE_MAX } else { BASE_MAX };
        let b = read_capped(v, &self.rel, max).await.map_err(|e| format!("Unable to read your base file: {e}"))?;
        src_text(&b, self.fence)
    }
}

async fn read_src(v: &dyn Vault, src: &Src) -> Result<BaseDef, BaseError> {
    match src.read(v).await {
        Ok(s) => parse_base(&s),
        Err(banner) => Err(BaseError { banner, line: 1, col: 1 }),
    }
}

impl Bases {
    /// rescan the vault: re-read only notes whose size / mtime moved (or that are racily clean).
    /// Returns whether the snapshot changed (and took the next generation).
    pub async fn refresh(&self, v: &dyn Vault) -> bool {
        let listed = walk(v).await;
        let now = clock::now_ms() as i64;
        // which notes need bytes (decided on a short borrow, read without it)
        let want: Vec<(String, bool)> = {
            let st = self.st.borrow();
            let racy_before = st.walk_ms - RACY_MS;
            listed
                .iter()
                .filter(|(p, _, _)| is_md(p))
                .filter_map(|(p, size, mtime)| match st.files.get(p) {
                    Some(o) if o.size == *size && o.mtime == *mtime => (o.mtime >= racy_before).then(|| (p.clone(), true)),
                    _ => Some((p.clone(), false)),
                })
                .collect()
        };
        let mut read: HashMap<String, (Vec<u8>, bool)> = HashMap::new();
        for (p, racy) in want {
            let b = read_capped(v, &p, NOTE_MAX).await.unwrap_or_default();
            read.insert(p, (b, racy));
        }
        let types: HashMap<String, String> = types_of(v).await.0.into_iter().collect();
        let mut st = self.st.borrow_mut();
        let first = st.gen == 0;
        st.walk_ms = now;
        let mut old = std::mem::take(&mut st.files);
        let mut next = BTreeMap::new();
        let mut changed = false;
        for (p, size, mtime) in listed {
            let prev = old.remove(&p);
            let ent = match (prev, read.remove(&p)) {
                (Some(mut o), Some((b, true))) if o.size == size && o.mtime == mtime => {
                    if o.bytes.as_deref() != Some(&b[..]) {
                        changed = true;
                        o.bytes = Some(b);
                    }
                    o
                }
                (Some(o), None) if o.size == size && o.mtime == mtime => o,
                (_, r) => {
                    changed = true;
                    SnapFile { size, mtime, ctime: mtime, bytes: if is_md(&p) { Some(r.map(|x| x.0).unwrap_or_default()) } else { None } }
                }
            };
            next.insert(p, ent);
        }
        if !old.is_empty() {
            changed = true; // removed files
        }
        st.files = next;
        if types != st.types {
            st.types = types;
            changed = true;
        }
        if changed || first {
            st.gen += 1;
        }
        changed
    }

    pub async fn open_at(&self, v: &dyn Vault, src: Src, handle: Option<u64>) -> Result<J, String> {
        let def = read_src(v, &src).await;
        let mut st = self.st.borrow_mut();
        let h = match handle.filter(|h| st.handles.contains_key(h)) {
            Some(h) => {
                let o = st.handles.get_mut(&h).unwrap();
                if o.def != def || o.fence != src.fence || o.path != src.rel {
                    o.def_gen += 1;
                    o.cache = None;
                }
                o.def = def;
                o.path = src.rel;
                o.fence = src.fence;
                h
            }
            None => {
                st.next += 1;
                let h = st.next;
                st.handles.insert(h, Open { path: src.rel, fence: src.fence, def, def_gen: 0, cache: None });
                h
            }
        };
        let o = &st.handles[&h];
        let mut j = def_json(&o.path, &o.def);
        j["handle"] = json!(h);
        j["defGen"] = json!(o.def_gen);
        j["fence"] = json!(o.fence);
        Ok(j)
    }

    pub async fn open(&self, v: &dyn Vault, path: &str, handle: Option<u64>) -> Result<J, String> {
        let rel = base_rel(path)?.to_string();
        self.open_at(v, Src { rel, fence: None }, handle).await
    }

    pub async fn open_src(&self, v: &dyn Vault, md: &str, nth: usize, handle: Option<u64>) -> Result<J, String> {
        let rel = md_rel(md)?.to_string();
        self.open_at(v, Src { rel, fence: Some(nth) }, handle).await
    }

    pub fn close(&self, handle: u64) {
        self.st.borrow_mut().handles.remove(&handle);
    }

    pub fn src_of(&self, handle: u64) -> Result<Src, String> {
        self.st.borrow().handles.get(&handle).map(|o| Src { rel: o.path.clone(), fence: o.fence }).ok_or_else(|| "base handle closed".to_string())
    }

    /// bases_warm: rescan when asked (or first) and build the parsed table now
    pub async fn warm(&self, v: &dyn Vault, tz: &str, now_ms: f64, rescan: bool) -> J {
        let t0 = clock::now_ms();
        let first = self.st.borrow().gen == 0;
        if rescan || first {
            self.refresh(v).await;
        }
        let mut st = self.st.borrow_mut();
        let built = !st.table.as_ref().is_some_and(|(g, z, _)| *g == st.gen && z == tz);
        st.table(tz, now_ms);
        json!({"gen": st.gen, "built": built, "ms": clock::now_ms().saturating_sub(t0)})
    }

    pub async fn query(&self, v: &dyn Vault, a: &Ask<'_>) -> Result<J, String> {
        let t0 = clock::now_ms();
        // a scroll of the same ask is answered from the handle's cache; only a fresh ask rescans
        let need_walk = {
            let st = self.st.borrow();
            let o = st.handles.get(&a.handle).ok_or("base handle closed")?;
            let scroll_hit = !a.fresh
                && o.cache.as_ref().is_some_and(|c| {
                    let def = o.def.as_ref().ok();
                    let ix = def.map(|d| view_pick(d, a.view).0).unwrap_or(0);
                    c.0.def_gen == o.def_gen && c.0.view == ix && c.0.this.as_deref() == a.this && c.0.search == a.search && c.0.tz == a.tz
                });
            !scroll_hit && (a.fresh || st.gen == 0)
        };
        if need_walk {
            self.refresh(v).await;
        }
        let mut st = self.st.borrow_mut();
        let (def, def_gen, path, cached) = {
            let o = st.handles.get(&a.handle).ok_or("base handle closed")?;
            let def = match &o.def {
                Ok(d) if !d.views.is_empty() => d.clone(),
                d => return Ok(def_error(d).unwrap_or(J::Null)),
            };
            (def, o.def_gen, o.path.clone(), o.cache.as_ref().map(|c| c.0.clone()))
        };
        let (view_ix, missing) = view_pick(&def, a.view);
        let mut key = Key { gen: 0, def_gen, view: view_ix, this: a.this.map(str::to_string), search: a.search.to_string(), tz: a.tz.to_string() };
        let scroll_hit = !a.fresh && cached.as_ref().is_some_and(|c| Key { gen: c.gen, ..key.clone() } == *c);
        if scroll_hit {
            key.gen = cached.as_ref().unwrap().gen;
        } else {
            key.gen = st.gen;
            if cached.as_ref() != Some(&key) {
                let this = a.this.map(str::to_string).unwrap_or(path);
                let r = run_view(st.table(a.tz, a.now_ms), &def, view_ix, Some(&this), DateStyle::Locale);
                let r = match r {
                    Ok(r) => r,
                    Err(banner) => return Ok(run_error(&def, view_ix, &missing, &banner)),
                };
                let keep = search_lines(&r, a.search);
                st.handles.get_mut(&a.handle).ok_or("base handle closed")?.cache = Some((key.clone(), r, keep));
            }
        }
        let o = &st.handles[&a.handle];
        let (_, r, keep) = o.cache.as_ref().ok_or("no result")?;
        let mut j = query_json(r, keep, &def, view_ix, a.from, a.to, a.remote_ok, &missing, key.gen);
        j["ms"] = json!(clock::now_ms().saturating_sub(t0));
        Ok(j)
    }

    /// bases_list: every `.base` of the vault, sorted (same walk as the dataset)
    pub async fn list(v: &dyn Vault) -> Vec<String> {
        walk(v).await.into_iter().map(|(p, _, _)| p).filter(|p| p.to_ascii_lowercase().ends_with(".base")).collect()
    }

    /// bases_create: a new EMPTY `Untitled[ N].base` in `folder`; never over an existing entry
    pub async fn create(v: &dyn Vault, folder: &str) -> Result<String, String> {
        let dir = folder.trim_matches('/');
        if !dir.is_empty() && dir.split('/').any(|s| s.is_empty() || s == "." || s == ".." || s.starts_with('.') || s.contains('\\') || s.contains('\0')) {
            return Err(format!("not a vault folder: {folder}"));
        }
        if !dir.is_empty() && !matches!(v.stat(dir).await, Ok(Some(m)) if m.is_dir) {
            return Err(format!("not a vault folder: {folder}"));
        }
        for i in 0..1000 {
            let name = if i == 0 { "Untitled.base".to_string() } else { format!("Untitled {i}.base") };
            let p = if dir.is_empty() { name } else { format!("{dir}/{name}") };
            match v.stat(&p).await {
                Ok(None) => {}
                Ok(Some(_)) => continue,
                Err(e) => return Err(e.to_string()),
            }
            v.write(&p, b"").await.map_err(|e| e.to_string())?;
            return Ok(p);
        }
        Err("Could not find a free name for the new base".into())
    }

    /// apply `ops` to the CURRENT bytes of `src` and write (D-3 / D-5 round, bounded)
    pub async fn write_src(v: &dyn Vault, src: &Src, ops: &[opensidian_core::bases::write::EditOp]) -> Result<Outcome, String> {
        let max = if src.fence.is_some() { NOTE_MAX } else { BASE_MAX };
        for _ in 0..RETRIES {
            let before = read_capped(v, &src.rel, max).await.map_err(|e| format!("Unable to read your base file: {e}"))?;
            let out = match edit_step(&before, src.fence, ops) {
                Step::Done(o) => return Ok(o),
                Step::Write(out) => out,
            };
            // read-before-write (D-5): the bytes we computed from must still be the file's
            let now = read_capped(v, &src.rel, max).await.map_err(|e| format!("Unable to read your base file: {e}"))?;
            if now != before {
                continue;
            }
            v.write(&src.rel, out.as_bytes()).await.map_err(|e| format!("Unable to write {}: {e}", src.rel))?;
            return Ok(Outcome::Written(out.len()));
        }
        Err("the base keeps changing on disk; try again".into())
    }

    pub async fn edit(&self, v: &dyn Vault, handle: u64, op: &J) -> Result<J, String> {
        let src = self.src_of(handle)?;
        let ops = decode_ops(op, &types_of(v).await)?;
        let o = Self::write_src(v, &src, &ops).await?;
        let def = self.open_at(v, src, Some(handle)).await?;
        Ok(edit_json(o, def))
    }

    async fn current_doc(&self, v: &dyn Vault, handle: u64) -> Result<(Src, V), String> {
        let src = self.src_of(handle)?;
        let doc = semantic(&src.read(v).await?)?;
        Ok((src, doc))
    }

    pub async fn filter_rows(&self, v: &dyn Vault, handle: u64, index: usize) -> Result<J, String> {
        let (_, doc) = self.current_doc(v, handle).await?;
        Ok(filter_rows_json(&doc, index, &types_of(v).await))
    }

    pub async fn csv(&self, v: &dyn Vault, a: &Ask<'_>, tsv: bool) -> Result<J, String> {
        let q = self.query(v, &Ask { from: 0, to: 0, ..*a }).await?;
        if !q["error"].is_null() {
            return Err(q["error"]["banner"].as_str().unwrap_or("query failed").to_string());
        }
        let st = self.st.borrow();
        let o = st.handles.get(&a.handle).ok_or("base handle closed")?;
        let (_, r, keep) = o.cache.as_ref().ok_or("no result")?;
        Ok(csv_json(r, keep, &o.path, &q["view"], tsv))
    }

    pub async fn conf(&self, v: &dyn Vault, handle: u64, view: Option<&str>, tz: &str, now_ms: f64) -> Result<J, String> {
        let (src, doc) = self.current_doc(v, handle).await?;
        let t = types_of(v).await;
        self.refresh(v).await; // menus open rarely: always the current vault
        let mut st = self.st.borrow_mut();
        let def = match &st.handles.get(&handle).ok_or("base handle closed")?.def {
            Ok(d) => d.clone(),
            Err(e) => return Ok(json!({"error": {"banner": e.banner, "line": e.line, "col": e.col}})),
        };
        if def.views.is_empty() {
            return Ok(json!({"error": {"banner": "No views", "line": 1, "col": 1}}));
        }
        let ix = view.and_then(|n| def.views.iter().position(|v| v.name == n)).unwrap_or(0);
        let all = conf_all(&def, ix);
        let tb = st.table(tz, now_ms);
        let groups = all.as_ref().and_then(|all| run_view(tb, all, ix, Some(&src.rel), DateStyle::Locale).ok().map(|r| group_counts(&r)));
        let keys = tb.prop_keys();
        Ok(conf_json(&doc, &def, ix, keys, groups, &t))
    }

    pub async fn summary_preview(&self, v: &dyn Vault, handle: u64, view: Option<&str>, col: &str, tz: &str, now_ms: f64) -> Result<J, String> {
        let src = self.src_of(handle)?;
        self.refresh(v).await;
        let mut st = self.st.borrow_mut();
        let def = match &st.handles.get(&handle).ok_or("base handle closed")?.def {
            Ok(d) => d.clone(),
            Err(e) => return Ok(json!({"items": [], "error": e.banner})),
        };
        let ix = view.and_then(|n| def.views.iter().position(|v| v.name == n)).unwrap_or(0);
        let r = summary_previews(st.table(tz, now_ms), &def, ix, Some(&src.rel), col);
        Ok(summary_json(r))
    }

    /// bases_new_item: without `name` the plan {folder, content}; with it the note is created
    /// (never over an existing entry) and {path, bytes} returned
    pub async fn new_item(&self, v: &dyn Vault, handle: u64, index: usize, name: Option<&str>, fallback: &str, column: Option<&J>) -> Result<J, String> {
        let (_, doc) = self.current_doc(v, handle).await?;
        let (dir, content) = new_plan(&doc, index, &types_of(v).await, fallback, column)?;
        let Some(name) = name else { return Ok(json!({"folder": dir, "content": content})) };
        let p = new_path(&dir, name)?;
        if !matches!(v.stat(&p).await, Ok(None)) {
            return Err(format!("Unable to create {p}: File exists"));
        }
        v.write(&p, content.as_bytes()).await.map_err(|e| format!("Unable to write {p}: {e}"))?;
        Ok(json!({"path": p, "bytes": content.len()}))
    }

    /// bases_csv_export on the web: no native Save dialog, so the CSV goes into the vault root as
    /// `<base>.csv` (else the first free `<base> N.csv`, never over an existing file)
    pub async fn csv_export(&self, v: &dyn Vault, a: &Ask<'_>) -> Result<J, String> {
        let j = self.csv(v, a, false).await?;
        let text = j["text"].as_str().unwrap_or("").to_string();
        let stem = j["base"].as_str().unwrap_or("export").to_string();
        for i in 0..1000 {
            let p = if i == 0 { format!("{stem}.csv") } else { format!("{stem} {i}.csv") };
            if !matches!(v.stat(&p).await, Ok(None)) {
                continue;
            }
            v.write(&p, text.as_bytes()).await.map_err(|e| format!("Unable to write {p}: {e}"))?;
            return Ok(json!(p));
        }
        Err("Could not find a free name for the export".into())
    }

    /// current snapshot generation (tests, census)
    pub fn gen(&self) -> u64 {
        self.st.borrow().gen
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Backend;
    use opensidian_core::vault::{BoxFut, Entry, Meta, VResult};
    use opensidian_core::{block_ready, MemVault};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn mem(files: &[(&str, &str)]) -> MemVault {
        let v = MemVault::default();
        for (p, c) in files {
            block_ready(v.write(p, c.as_bytes())).unwrap();
        }
        v
    }
    fn backend(files: &[(&str, &str)]) -> Backend {
        block_ready(Backend::open(Box::new(mem(files)), "/opfs/vault"))
    }
    fn call(b: &Backend, cmd: &str, args: J) -> Result<J, String> {
        block_ready(b.call(cmd, &args))
    }
    fn read(b: &Backend, name: &str) -> String {
        call(b, "read_note", json!({"name": name})).unwrap().as_str().unwrap().to_string()
    }

    const BASE: &str = "# keep me\r\nviews:\r\n  - type: table\r\n    name: T\r\n    order: [file.name, n]\r\n";

    #[test]
    fn bases_open_query_window_and_cells() {
        let b = backend(&[("a.md", "---\nn: 1\ntags: [x, y]\n---\n"), ("sub/b.md", "---\nn: 2\n---\n"), ("pic.png", "PNG"), (".obsidian/app.json", "{}"), ("v.base", BASE)]);
        let o = call(&b, "bases_open", json!({"path": "v.base", "from": 0, "to": 50, "tz": "Europe/Berlin"})).unwrap();
        assert_eq!(o["error"], J::Null, "{o}");
        assert_eq!(o["views"][0]["name"], "T");
        // the first window rides on the open (one round trip)
        let q = &o["q"];
        assert_eq!(q["count"], 4, "a.md, sub/b.md, pic.png, v.base; the config dir is skipped (SEM-1): {q}");
        assert_eq!(q["lines"][0]["cells"][0]["path"], "a.md");
        let h = o["handle"].as_u64().unwrap();
        let q = call(&b, "bases_query", json!({"handle": h, "from": 0, "to": 1, "tz": "UTC"})).unwrap();
        assert_eq!(q["lines"].as_array().unwrap().len(), 1, "only the window is returned");
        assert_eq!(call(&b, "bases_list", json!({})).unwrap(), json!(["v.base"]));
        call(&b, "bases_close", json!({"handle": h})).unwrap();
        assert!(call(&b, "bases_query", json!({"handle": h, "from": 0, "to": 1})).is_err(), "closed handle");
    }

    #[test]
    fn bases_live_requery_scroll_does_not_rescan() {
        let b = backend(&[("a.md", "---\nn: 1\n---\n"), ("v.base", "filters: 'file.ext == \"md\"'\nviews:\n  - type: table\n    name: T\n")]);
        let h = call(&b, "bases_open", json!({"path": "v.base"})).unwrap()["handle"].as_u64().unwrap();
        let q = |fresh: bool| call(&b, "bases_query", json!({"handle": h, "from": 0, "to": 10, "fresh": fresh})).unwrap();
        assert_eq!(q(true)["count"], 1);
        call(&b, "write_note", json!({"name": "c", "content": "---\nn: 3\n---\n"})).unwrap();
        assert_eq!(q(false)["count"], 1, "a scroll answers from the cache");
        assert_eq!(q(true)["count"], 2, "vault-changed (fresh) re-lists and re-reads");
        // a same-size rewrite of a note is seen (size + mtime moved or racy-clean byte compare)
        call(&b, "write_note", json!({"name": "c", "content": "---\nn: 4\n---\n"})).unwrap();
        let r = q(true);
        assert_eq!(r["count"], 2);
        call(&b, "delete_note", json!({"name": "c"})).ok();
        assert_eq!(q(true)["count"], 1, "a removed note leaves the result");
    }

    #[test]
    fn bases_edit_is_byte_exact_and_rebases_on_external_writes() {
        let b = backend(&[("a.md", ""), ("v.base", BASE)]);
        let h = call(&b, "bases_open", json!({"path": "v.base"})).unwrap()["handle"].as_u64().unwrap();
        let op = json!({"kind": "limit", "view": {"index": 0, "name": "T"}, "limit": 5});
        let r = call(&b, "bases_edit", json!({"handle": h, "op": op})).unwrap();
        assert!(r["bytesWritten"].as_u64().unwrap() > 0, "{r}");
        assert_eq!(r["def"]["handle"].as_u64(), Some(h), "the handle is re-read in place");
        let got = block_ready(b.vault_ref().read_string("v.base")).unwrap();
        assert!(got.starts_with("# keep me\r\nviews:\r\n  - type: table\r\n    name: T\r\n"), "untouched bytes stay byte-identical (D-3): {got:?}");
        assert!(got.contains("limit: 5"), "{got:?}");
        // the same op again writes nothing
        assert_eq!(call(&b, "bases_edit", json!({"handle": h, "op": op})).unwrap()["bytesWritten"], 0);
        assert_eq!(block_ready(b.vault_ref().read_string("v.base")).unwrap(), got);
    }

    /// a vault whose `v.base` is rewritten by "another writer" right after the edit's first read:
    /// the D-5 read-before-write sees it and the op is re-based on the new bytes
    struct Racy {
        inner: MemVault,
        reads: AtomicUsize,
    }
    impl Vault for Racy {
        fn read<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<Vec<u8>>> {
            Box::pin(async move {
                let b = self.inner.read(path).await?;
                if path == "v.base" && self.reads.fetch_add(1, Ordering::SeqCst) == 0 {
                    let ext = String::from_utf8(b.clone()).unwrap().replace("# keep me\n", "# keep me\nfilters: 'file.ext == \"md\"'\n");
                    self.inner.write(path, ext.as_bytes()).await?;
                }
                Ok(b)
            })
        }
        fn write<'a>(&'a self, path: &'a str, data: &'a [u8]) -> BoxFut<'a, VResult<()>> { self.inner.write(path, data) }
        fn list<'a>(&'a self, dir: &'a str) -> BoxFut<'a, VResult<Vec<Entry>>> { self.inner.list(dir) }
        fn rename<'a>(&'a self, from: &'a str, to: &'a str) -> BoxFut<'a, VResult<()>> { self.inner.rename(from, to) }
        fn delete<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<()>> { self.inner.delete(path) }
        fn stat<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<Option<Meta>>> { self.inner.stat(path) }
        fn mkdir<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<()>> { self.inner.mkdir(path) }
    }

    #[test]
    fn bases_write_rebases_when_the_file_moves_between_read_and_write() {
        let v = Racy { inner: mem(&[("v.base", "# keep me\nviews:\n  - type: table\n    name: T\n")]), reads: AtomicUsize::new(0) };
        let src = Src { rel: "v.base".into(), fence: None };
        let ops = decode_ops(&json!({"kind": "limit", "view": {"index": 0, "name": "T"}, "limit": 7}), &Types(Default::default())).unwrap();
        let o = block_ready(Bases::write_src(&v, &src, &ops)).unwrap();
        assert!(matches!(o, Outcome::Written(_)));
        let got = block_ready(v.inner.read_string("v.base")).unwrap();
        assert!(got.contains("filters: 'file.ext == \"md\"'\n") && got.contains("limit: 7"), "the external write survives, the op lands on top: {got:?}");
    }

    #[test]
    fn bases_cell_writes_only_over_the_expected_bytes() {
        let orig = "\u{feff}---\r\ntext: bom\r\n---\r\nbody\r\n";
        let b = backend(&[("M/u.md", orig)]);
        let new = orig.replace("bom", "edited");
        assert_eq!(call(&b, "bases_cell", json!({"name": "M/u", "expect": "stale", "content": new})).unwrap_err(), "conflict");
        assert_eq!(read(&b, "M/u"), orig, "a conflict writes nothing");
        assert_eq!(call(&b, "bases_cell", json!({"name": "M/u", "expect": orig, "content": orig})).unwrap()["bytes"], 0);
        assert_eq!(call(&b, "bases_cell", json!({"name": "M/u", "expect": orig, "content": new})).unwrap()["bytes"], new.len());
        assert_eq!(read(&b, "M/u"), new, "BOM + CRLF round-trip byte-exact");
        assert_eq!(b.take_change().map(|c| c.modified), Some(vec!["M/u".to_string()]), "other tabs hear the write");
    }

    #[test]
    fn bases_remote_is_never_granted_on_web() {
        let b = backend(&[("a.md", "---\ncover: https://example.com/x.png\n---\n"), ("v.base", "views:\n  - type: cards\n    name: C\n    image: note.cover\n")]);
        let g = call(&b, "bases_net_get", json!({})).unwrap();
        assert_eq!((g["granted"].as_bool(), g["allowed"].as_bool()), (Some(false), Some(false)));
        assert_eq!(call(&b, "bases_net_set", json!({"on": true})).unwrap(), json!(false), "no consent dialog on web: never granted");
        let o = call(&b, "bases_open", json!({"path": "v.base", "from": 0, "to": 10})).unwrap();
        let s = o["q"].to_string();
        assert!(!s.contains("https://example.com/x.png\",\"src") && !s.contains("\"src\":\"https://"), "no loadable remote source (D-1): {s}");
    }

    #[test]
    fn bases_create_new_item_csv_and_menus() {
        let b = backend(&[("P/a.md", "---\nstatus: open\n---\n"), ("v.base", "filters:\n  and:\n    - file.inFolder(\"P\")\n    - status == \"open\"\nviews:\n  - type: table\n    name: T\n    order: [file.name, status]\n")]);
        assert_eq!(call(&b, "bases_create", json!({"folder": ""})).unwrap(), "Untitled.base");
        assert_eq!(call(&b, "bases_create", json!({"folder": ""})).unwrap(), "Untitled 1.base");
        assert_eq!(block_ready(b.vault_ref().read("Untitled.base")).unwrap(), b"", "a new base is 0 bytes (FMT-2)");
        assert!(call(&b, "bases_create", json!({"folder": "nope"})).is_err(), "the folder must exist");
        let h = call(&b, "bases_open", json!({"path": "v.base"})).unwrap()["handle"].as_u64().unwrap();
        let plan = call(&b, "bases_new_item", json!({"handle": h, "index": 0})).unwrap();
        assert_eq!(plan["folder"], "P", "{plan}");
        let made = call(&b, "bases_new_item", json!({"handle": h, "index": 0, "name": "n1"})).unwrap();
        assert_eq!(made["path"], "P/n1.md");
        assert!(call(&b, "bases_new_item", json!({"handle": h, "index": 0, "name": "n1"})).is_err(), "never over an existing note");
        let csv = call(&b, "bases_csv", json!({"handle": h})).unwrap();
        assert_eq!(csv["rows"], 2, "{csv}");
        let p = call(&b, "bases_csv_export", json!({"handle": h})).unwrap();
        assert_eq!(p, "v.csv");
        assert_eq!(call(&b, "bases_csv_export", json!({"handle": h})).unwrap(), "v 1.csv", "never over an existing file");
        let conf = call(&b, "bases_view_conf", json!({"handle": h})).unwrap();
        assert!(conf["error"].is_null(), "{conf}");
        let rows = call(&b, "bases_filter_rows", json!({"handle": h, "index": 0})).unwrap();
        assert!(rows.is_object(), "{rows}");
        assert!(call(&b, "bases_formula_check", json!({"expr": "1 +"})).unwrap().is_object());
        let w = call(&b, "bases_warm", json!({"tz": "UTC", "rescan": true})).unwrap();
        assert!(w["gen"].as_u64().unwrap() >= 1);
    }

    /// goal bases-p5a on web: the board json rides on bases_query (same core code as
    /// desktop), a column drag writes groupOrder through bases_edit (D-3), and a column
    /// create (SEM-30) plans `status: doing` in the new note
    #[test]
    fn bases_kanban_board_group_order_and_column_create() {
        let k = "filters:\n  and:\n    - file.inFolder(\"KB\")\nviews:\n  - type: kanban\n    name: K\n    order: [file.name, title]\n    groupBy:\n      property: status\n      direction: ASC\n";
        let b = backend(&[("KB/a.md", "---\nstatus: todo\n---\n"), ("KB/b.md", "---\nstatus: doing\n---\n"), ("KB/c.md", "---\n---\n"), ("k.base", k)]);
        let h = call(&b, "bases_open", json!({"path": "k.base"})).unwrap()["handle"].as_u64().unwrap();
        let q = call(&b, "bases_query", json!({"handle": h, "from": 0, "to": 50, "fresh": true})).unwrap();
        let kb = &q["kanban"];
        assert_eq!((kb["state"].as_str(), kb["drop"].as_str(), kb["key"].as_str()), (Some("columns"), Some("set"), Some("status")), "{q}");
        let heads: Vec<String> = kb["columns"].as_array().unwrap().iter().map(|c| format!("{} {}", c["label"].as_str().unwrap(), c["count"])).collect();
        assert_eq!(heads[0], "None 1", "ASC puts None first: {heads:?}");
        // column drag: doing before None -> groupOrder written, the rest of the file byte-identical
        let op = json!({"kind": "moveGroup", "view": {"index": 0, "name": "K"}, "key": "doing", "before": null, "shown": [null, "doing", "todo"]});
        call(&b, "bases_edit", json!({"handle": h, "op": op})).unwrap();
        let after = block_ready(b.vault_ref().read_string("k.base")).unwrap();
        assert!(after.starts_with(k), "the file before the new key is byte-identical: {after}");
        assert!(after.contains("groupOrder:"), "{after}");
        let q = call(&b, "bases_query", json!({"handle": h, "from": 0, "to": 50, "fresh": true})).unwrap();
        let labels: Vec<&str> = q["kanban"]["columns"].as_array().unwrap().iter().map(|c| c["label"].as_str().unwrap()).collect();
        assert_eq!(labels.first(), Some(&"doing"), "moveGroup before null puts doing first: {labels:?}");
        // column create: the plan carries the column value; null column = key absent
        let p = call(&b, "bases_new_item", json!({"handle": h, "index": 0, "fallback": "Inbox", "column": {"v": "doing"}})).unwrap();
        assert_eq!(p["content"], "---\ntitle:\nstatus: doing\n---\n", "{p}");
        let p = call(&b, "bases_new_item", json!({"handle": h, "index": 0, "fallback": "Inbox", "column": {"v": null}})).unwrap();
        assert_eq!(p["content"], "---\ntitle:\n---\n", "{p}");
        let p = call(&b, "bases_new_item", json!({"handle": h, "index": 0, "fallback": "Inbox", "column": null})).unwrap();
        assert_eq!(p["folder"], "KB", "plain New: the file.inFolder folder: {p}");
    }

    /// the change feed (desktop watcher::Change.files, §4.5): another tab hears a .base written
    /// by path in `files` (D-5 reapply there), a fenced base as its note; queries change nothing
    #[test]
    fn bases_writes_feed_other_tabs() {
        let b = backend(&[("a.md", ""), ("v.base", BASE), ("N.md", "x\n```base\nviews:\n  - type: table\n    name: E\n```\n")]);
        assert_eq!(b.take_change(), None);
        let h = call(&b, "bases_open", json!({"path": "v.base", "from": 0, "to": 9})).unwrap()["handle"].as_u64().unwrap();
        assert_eq!(b.take_change(), None, "open + query are not changes");
        let op = json!({"kind": "limit", "view": {"index": 0, "name": "T"}, "limit": 5});
        call(&b, "bases_edit", json!({"handle": h, "op": op.clone()})).unwrap();
        let c = b.take_change().unwrap();
        assert_eq!((c.files.modified.clone(), c.modified.clone()), (vec!["v.base".to_string()], vec![]), "{c:?}");
        assert_eq!(c.to_json()["files"]["modified"], json!(["v.base"]));
        call(&b, "bases_edit", json!({"handle": h, "op": op})).unwrap();
        assert_eq!(b.take_change(), None, "an unchanged edit (0 bytes) is not a change");
        let e = call(&b, "bases_open_src", json!({"path": "N.md", "nth": 0})).unwrap()["handle"].as_u64().unwrap();
        let op = json!({"kind": "limit", "view": {"index": 0, "name": "E"}, "limit": 3});
        let r = call(&b, "bases_edit", json!({"handle": e, "op": op})).unwrap();
        assert!(r["bytesWritten"].as_u64().unwrap() > 0, "{r}");
        let c = b.take_change().unwrap();
        assert_eq!((c.modified.clone(), c.files.is_empty()), (vec!["N".to_string()], true), "a fenced base = its note: {c:?}");
        let p = call(&b, "bases_create", json!({"folder": ""})).unwrap();
        assert_eq!(b.take_change().map(|c| c.files.added), Some(vec![p.as_str().unwrap().to_string()]));
    }
}
