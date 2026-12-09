// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* Backend — the web front end's command router. It is plain Rust over the core
   Vault trait and serde_json values, NOT tied to wasm: the browser runs it on an
   OpfsVault (src/opfs.rs), `cargo test` runs it on a MemVault. lib.rs only
   converts JS <-> JSON around Backend::call.
   Contract with ui/ (via web/tauri-shim.js): Ok(v) resolves invoke with v, Err(s)
   rejects it with the string s, exactly as a tauri command's Result would. */
use std::cell::RefCell;

use opensidian_core::graphq::ViewOpts;
use opensidian_core::index::{canvas_cards_naming, walk_vault, Index, MAX_NOTE_BYTES};
use opensidian_core::links::link_mention;
use opensidian_core::{datefmt, outline, query, ErrKind};
use opensidian_core::vault::norm;
use opensidian_core::Vault;
use serde_json::{json, Value};

use opensidian_core::i18n;
use opensidian_core::render::{reading_block_lines, render_with_br};

use crate::embeds::WebEmbeds;
use crate::table;

/// create_note collision (the desktop EXISTS string the UI matches)
pub const EXISTS: &str = "exists";
/// R24 vault trash (desktop TRASH_DIR)
pub const TRASH_DIR: &str = ".trash";

/// The note an empty browser vault starts with (Backend::open).
pub const WELCOME_PATH: &str = "Welcome.md";
pub const WELCOME: &str = "# Welcome to Opensidian on the web\n\n\
This vault lives in your browser's **Origin Private File System** (OPFS): it is private to this site \
and this browser profile, and it is not a folder on your disk.\n\n\
- Import a vault: a `.zip` file or a folder\n\
- Export the vault as a `.zip` to back it up\n\
- Desktop-only features (plugins, the terminal, audio recording) are not available here\n\n\
> [!note] Storage\n\
> The browser may clear site data. Export regularly.\n";


/// The web stand-in for the desktop watcher's `vault-changed` payload (watcher::Change):
/// note names (no ".md") this page wrote. The desktop watcher reports only EXTERNAL
/// writes, so the shim never emits these to its own page: it broadcasts them to the
/// other tabs of the origin (same OPFS vault), which reindex and emit vault-changed.
#[derive(Default, Debug, PartialEq)]
pub struct Change {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub modified: Vec<String>,
    /// (old, new), excluded from added/removed like the desktop watcher's pairing
    pub renamed: Vec<(String, String)>,
}

impl Change {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.modified.is_empty() && self.renamed.is_empty()
    }
    pub fn to_json(&self) -> Value {
        json!({ "added": self.added, "removed": self.removed, "modified": self.modified, "renamed": self.renamed })
    }
    fn push(v: &mut Vec<String>, n: &str) {
        if !v.iter().any(|x| x == n) {
            v.push(n.to_string());
        }
    }
}

pub struct Backend {
    vault: Box<dyn Vault>,
    /// what vault_get reports (the UI shows its last path segment as the vault name)
    label: String,
    index: RefCell<Index>,
    /// notes written since the last take_change (see Change)
    changed: RefCell<Change>,
}

pub fn unsupported(cmd: &str) -> String {
    format!("{}{cmd}", table::UNSUPPORTED_PREFIX)
}

fn arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key).and_then(Value::as_str).ok_or_else(|| format!("missing string argument `{key}`"))
}

fn flag(args: &Value, key: &str) -> Result<bool, String> {
    args.get(key).and_then(Value::as_bool).ok_or_else(|| format!("missing boolean argument `{key}`"))
}

/// desktop QS_FILES_MAX: the quick switcher's file rows are bounded
const QS_FILES_MAX: usize = 20_000;

/// note name ("dir/Note", no extension) -> normalised name + its vault path
fn note_path(name: &str) -> Result<(String, String), String> {
    let n = norm(name).map_err(|e| e.to_string())?;
    if n.is_empty() {
        return Err("invalid note name".into());
    }
    let p = format!("{n}.md");
    Ok((n, p))
}

impl Backend {
    /// Bind a vault and build its index (one walk, like the desktop bind).
    pub async fn open(vault: Box<dyn Vault>, label: &str) -> Backend {
        // a brand-new (empty) OPFS vault gets one note, so the first page is not blank
        if vault.list("").await.is_ok_and(|e| e.is_empty()) {
            let _ = vault.write(WELCOME_PATH, WELCOME.as_bytes()).await;
        }
        let ix = Index::build_from(&*vault).await;
        Backend { vault, label: label.to_string(), index: RefCell::new(ix), changed: RefCell::default() }
    }

    /// Re-walk the vault (after an import replaced its files).
    pub async fn reindex(&self) {
        let ix = Index::build_from(&*self.vault).await;
        *self.index.borrow_mut() = ix;
    }

    pub fn vault(&self) -> &dyn Vault {
        &*self.vault
    }

    /// Drain the notes written since the last call (None: nothing changed).
    pub fn take_change(&self) -> Option<Change> {
        let c = std::mem::take(&mut *self.changed.borrow_mut());
        (!c.is_empty()).then_some(c)
    }

    fn mark_written(&self, name: &str, existed: bool) {
        let mut c = self.changed.borrow_mut();
        if existed {
            // added and written again before the drain: still one "added"
            if !c.added.iter().any(|x| x == name) {
                Change::push(&mut c.modified, name)
            }
        } else {
            Change::push(&mut c.added, name)
        }
    }

    pub async fn call(&self, cmd: &str, args: &Value) -> Result<Value, String> {
        if table::is_unsupported(cmd) {
            return Err(unsupported(cmd));
        }
        if let Some(v) = table::noop(cmd) {
            return Ok(v);
        }
        match cmd {
            "vault_get" => Ok(json!(self.label)),
            "list_notes" => Ok(json!(self.index.borrow().names())),
            "list_images" => Ok(json!(self.index.borrow().images())),
            "list_folders" => Ok(json!(self.folders().await)),
            "read_note" => {
                // desktop: unreadable / oversized / missing -> "" (never an error)
                let Ok((_, p)) = note_path(arg(args, "name")?) else { return Ok(json!("")) };
                match self.vault.stat(&p).await {
                    Ok(Some(m)) if !m.is_dir && m.size <= MAX_NOTE_BYTES => {}
                    _ => return Ok(json!("")),
                }
                Ok(json!(self.vault.read_string(&p).await.unwrap_or_default()))
            }
            "write_note" => {
                let (n, p) = note_path(arg(args, "name")?)?;
                let content = arg(args, "content")?;
                let existed = self.index.borrow().content(&n).is_some();
                self.vault.write(&p, content.as_bytes()).await.map_err(|e| e.to_string())?;
                self.index.borrow_mut().upsert(&n, content);
                self.mark_written(&n, existed);
                Ok(Value::Null)
            }
            // reading view / callout widgets: the desktop render + render_view (soft line
            // breaks unless .obsidian/app.json strictLineBreaks is true)
            "render" | "render_view" => {
                let content = arg(args, "content")?;
                let soft_br = !self.app_bool("strictLineBreaks").await;
                let ix = self.index.borrow();
                let html = render_with_br(&WebEmbeds, content, ix.names(), ix.images(), true, soft_br);
                Ok(if cmd == "render" { json!(html) } else { json!([html, reading_block_lines(content)]) })
            }
            "i18n_load" => {
                let lang = arg(args, "lang")?;
                let src = i18n::ftl(lang).ok_or_else(|| format!("unknown language {lang:?}"))?;
                Ok(json!({ "lang": lang, "ftl": src, "en": i18n::ftl("en") }))
            }
            // validated here, persisted by the shim (an app-level setting: localStorage)
            "i18n_set" => {
                let s = arg(args, "setting")?;
                if !i18n::valid_setting(s) {
                    return Err(format!("unknown language {s:?}"));
                }
                Ok(Value::Null)
            }
            // P4 (ledger item 11) reads .obsidian/bookmarks.json; until then: no bookmarks
            "bookmark_rows" => Ok(json!([])),
            "create_dir" => {
                let rel = norm(arg(args, "name")?).map_err(|_| "invalid folder name".to_string())?;
                if rel.is_empty() {
                    return Err("invalid folder name".into());
                }
                self.vault.mkdir(&rel).await.map_err(|e| e.to_string())?;
                Ok(Value::Null)
            }
            // ---- P3 editing (desktop semantics; the fd/O_EXCL hardening of the
            // desktop versions has no OPFS equivalent, so "exists" is a stat)
            "create_note" => {
                // feedback #20: absent content = an EMPTY note
                let (n, p) = note_path(arg(args, "name")?).map_err(|_| "invalid name".to_string())?;
                let content = args.get("content").and_then(Value::as_str).unwrap_or("");
                if self.vault.stat(&p).await.map_err(|e| e.to_string())?.is_some() {
                    return Err(EXISTS.into());
                }
                self.vault.write(&p, content.as_bytes()).await.map_err(|e| e.to_string())?;
                self.index.borrow_mut().upsert(&n, content);
                self.mark_written(&n, false);
                Ok(Value::Null)
            }
            "rename_note" => {
                let (old, new) = (arg(args, "old")?, arg(args, "new")?);
                self.move_note(old, new).await?;
                self.update_links(old, new).await;
                Ok(Value::Null)
            }
            "move_note" => {
                let (links, files) = self.move_note(arg(args, "old")?, arg(args, "new")?).await?;
                Ok(json!({ "links": links, "files": files }))
            }
            "update_links" => Ok(json!(self.update_links(arg(args, "old")?, arg(args, "new")?).await)),
            "delete_note" => Ok(json!(self.delete_note(arg(args, "name")?).await?)),
            "link_mention" => {
                let (note, target) = (arg(args, "note")?, arg(args, "target")?);
                let num = |k: &str| args.get(k).and_then(Value::as_u64).map(|x| x as u32).ok_or(format!("missing number argument `{k}`"));
                let (line, col, len) = (num("line")?, num("col")?, num("len")?);
                let base = target.rsplit('/').next().unwrap_or(target);
                let nc = {
                    let ix = self.index.borrow();
                    let c = ix.content(note).ok_or("no such note")?;
                    link_mention(c, base, line, col, len).ok_or("mention moved — refresh the pane")?
                };
                let (n, p) = note_path(note)?;
                self.vault.write(&p, nc.as_bytes()).await.map_err(|e| e.to_string())?;
                self.index.borrow_mut().upsert(&n, &nc);
                self.mark_written(&n, true);
                Ok(Value::Null)
            }
            // ---- P3 queries: the same core functions the desktop commands call
            "search" => Ok(json!(query::search_docs(self.index.borrow().docs(), arg(args, "query")?))),
            "backlinks" => Ok(json!(self.index.borrow().backlinks(arg(args, "name")?))),
            "backlinks_ctx" => Ok(json!(query::backlinks_ctx(&self.index.borrow(), arg(args, "name")?))),
            "unlinked_mentions" => Ok(json!(query::unlinked_in(&self.index.borrow(), arg(args, "name")?))),
            "outgoing" => Ok(json!(query::outgoing(&self.index.borrow(), arg(args, "name")?))),
            "outline" => Ok(json!(outline::parse(self.index.borrow().content(arg(args, "name")?).unwrap_or("")))),
            "tags" => Ok(json!(self.index.borrow().tags(arg(args, "name")?))),
            "tag_counts" => Ok(json!(self.index.borrow().tag_counts())),
            "graph" => Ok(json!(self.index.borrow_mut().graph().graph)),
            "graph_local" => {
                let center = arg(args, "center")?;
                let depth = args.get("depth").and_then(Value::as_u64).unwrap_or(1) as usize;
                let flag = |k: &str, d: bool| args.get(k).and_then(Value::as_bool).unwrap_or(d);
                let (inc, out, inter) = (flag("inc", true), flag("out", true), flag("interlinks", true));
                Ok(json!(self.index.borrow_mut().graph().local(center, depth.min(5), inc, out, inter)))
            }
            "graph_view" => {
                let o: ViewOpts = serde_json::from_value(args.get("opts").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("invalid graph options: {e}"))?;
                let need = query::graph_needs_atts(&mut self.index.borrow_mut(), &o);
                let atts = if need { query::attachments_in(&*self.vault).await } else { Vec::new() };
                Ok(json!(query::graph_view(&mut self.index.borrow_mut(), &atts, &o)))
            }
            // quick switcher file rows: every non-note, non-canvas file (desktop qs_files)
            "qs_files" => {
                let mut v = query::attachments_in(&*self.vault).await;
                v.retain(|p| !p.to_ascii_lowercase().ends_with(".canvas"));
                v.truncate(QS_FILES_MAX);
                Ok(json!(v))
            }
            // ---- editor helpers (same core code as the desktop commands)
            "table_op" => {
                let src = arg(args, "src")?;
                if src.len() > 1 << 20 {
                    return Err("table too large".into());
                }
                let num = |k: &str| args.get(k).and_then(Value::as_u64).map(|x| x as usize).ok_or(format!("missing number argument `{k}`"));
                Ok(json!(opensidian_core::mdtable::apply(src, arg(args, "op")?, num("row")?, num("col")?)?))
            }
            "insert_datetime" => {
                let (key, default) = match arg(args, "kind")? {
                    "date" => ("dateFormat", "YYYY-MM-DD"),
                    "time" => ("timeFormat", "HH:mm"),
                    k => return Err(format!("insert_datetime: unknown kind {k:?}")),
                };
                let tm: datefmt::Tm = serde_json::from_value(args.get("tm").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("invalid argument `tm`: {e}"))?;
                let fmt = self.obsidian_str("templates.json", key).await;
                Ok(json!(datefmt::render(fmt.as_deref(), default, &tm)))
            }
            // R34.8 / linebreak: booleans of .obsidian/app.json, merged (never replaced)
            "link_consent" => Ok(json!(self.app_bool("alwaysUpdateLinks").await)),
            "set_link_consent" => self.set_app_bool("alwaysUpdateLinks", flag(args, "on")?).await.map(|_| Value::Null),
            "strict_line_breaks" => Ok(json!(self.app_bool("strictLineBreaks").await)),
            "set_strict_line_breaks" => self.set_app_bool("strictLineBreaks", flag(args, "on")?).await.map(|_| Value::Null),
            _ => Err(format!("not implemented on web yet: {cmd}")),
        }
    }

    /// R34.1 the MOVE only (no inbound link is touched); returns the blast radius
    /// (links, files) counted before the move, notes + canvas file cards.
    async fn move_note(&self, old: &str, new: &str) -> Result<(usize, usize), String> {
        let (okey, op) = note_path(old).map_err(|_| "invalid name".to_string())?;
        let (nkey, np) = note_path(new).map_err(|_| "invalid name".to_string())?;
        match self.vault.stat(&op).await {
            Ok(Some(m)) if !m.is_dir => {}
            _ => return Err("no such note".into()),
        }
        // desktop: resync the index from storage first, then count
        self.reindex().await;
        let (mut links, mut files) = self.index.borrow().rename_blast_notes(&okey, &nkey);
        let from = format!("{okey}.md");
        for c in walk_vault(&*self.vault).await.canvases {
            let hits = self.vault.read_string(&c).await.map(|s| canvas_cards_naming(&s, &from)).unwrap_or(0);
            if hits > 0 {
                links += hits;
                files += 1;
            }
        }
        self.vault.rename(&op, &np).await.map_err(|e| {
            if e.kind == ErrKind::Exists { "target exists".to_string() } else { e.to_string() }
        })?;
        let missing = self.index.borrow().content(&okey).is_none();
        let fallback = if missing { self.vault.read_string(&np).await.ok() } else { None };
        self.index.borrow_mut().move_key(&okey, &nkey, fallback);
        self.changed.borrow_mut().renamed.push((okey, nkey));
        Ok((links, files))
    }

    /// R34.3 the consented half: rewrite inbound [[old]] -> [[new]]; files written
    async fn update_links(&self, old: &str, new: &str) -> usize {
        let (Ok((okey, _)), Ok((nkey, _))) = (note_path(old), note_path(new)) else { return 0 };
        let rewrites = self.index.borrow_mut().rewrite_to(&okey, &nkey);
        let mut wrote = 0;
        for (n, c) in rewrites {
            let Ok((_, p)) = note_path(&n) else { continue };
            if !matches!(self.vault.stat(&p).await, Ok(Some(m)) if !m.is_dir) {
                continue;
            }
            if self.vault.write(&p, c.as_bytes()).await.is_ok() {
                self.mark_written(&n, true);
                wrote += 1;
            }
        }
        wrote
    }

    /// R24: move the note into the vault's .trash (base.md, base.1.md, ... never
    /// over another copy); returns its trash path. No other file is touched.
    async fn delete_note(&self, name: &str) -> Result<String, String> {
        let (key, p) = note_path(name).map_err(|_| "invalid name".to_string())?;
        match self.vault.stat(&p).await {
            Ok(Some(m)) if !m.is_dir => {}
            _ => return Err("no such note".into()),
        }
        let base = key.rsplit('/').next().unwrap_or(&key).to_string();
        let trash = |e: String| format!("cannot move the note to the vault trash: {e}");
        self.vault.mkdir(TRASH_DIR).await.map_err(|e| trash(e.to_string()))?;
        let mut i = 0usize;
        loop {
            let dest = if i == 0 { format!("{TRASH_DIR}/{base}.md") } else { format!("{TRASH_DIR}/{base}.{i}.md") };
            match self.vault.rename(&p, &dest).await {
                Ok(()) => {
                    self.index.borrow_mut().remove(&key);
                    Change::push(&mut self.changed.borrow_mut().removed, &key);
                    return Ok(dest);
                }
                Err(e) if e.kind == ErrKind::Exists && i < 10_000 => i += 1,
                Err(e) => return Err(trash(e.to_string())),
            }
        }
    }

    /// a boolean of .obsidian/app.json (absent / unreadable / not a bool -> false)
    async fn app_bool(&self, key: &str) -> bool {
        let Ok(s) = self.vault.read_string(".obsidian/app.json").await else { return false };
        serde_json::from_str::<Value>(&s).ok().and_then(|v| v.get(key).and_then(Value::as_bool)).unwrap_or(false)
    }

    /// one string key of .obsidian/<file> (absent / unreadable / not a string -> None)
    async fn obsidian_str(&self, file: &str, key: &str) -> Option<String> {
        let s = self.vault.read_string(&format!(".obsidian/{file}")).await.ok()?;
        serde_json::from_str::<Value>(&s).ok()?.get(key)?.as_str().map(str::to_owned)
    }

    /// merge ONE boolean key into .obsidian/app.json: the user's other keys are
    /// kept, and an app.json that is not a JSON object is refused, never replaced
    /// (desktop set_app_bool_in)
    async fn set_app_bool(&self, key: &str, on: bool) -> Result<(), String> {
        const APP: &str = ".obsidian/app.json";
        let cur = match self.vault.read_string(APP).await {
            Ok(s) => s,
            Err(e) if e.kind == ErrKind::NotFound => String::new(),
            Err(e) => return Err(e.to_string()),
        };
        let mut v = if cur.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str::<Value>(&cur).map_err(|e| format!("app.json is not JSON ({e}) — refusing to overwrite it"))?
        };
        let Some(o) = v.as_object_mut() else { return Err("app.json is not a JSON object — refusing to overwrite it".into()) };
        o.insert(key.into(), Value::Bool(on));
        self.vault.mkdir(".obsidian").await.map_err(|e| e.to_string())?;
        self.vault.write(APP, v.to_string().as_bytes()).await.map_err(|e| e.to_string())
    }

    /// every non-dot directory under the root, '/'-separated, sorted (list_folders)
    async fn folders(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![String::new()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = self.vault.list(&dir).await else { continue };
            for e in entries {
                if e.meta.is_dir && !e.name.starts_with('.') {
                    let rel = if dir.is_empty() { e.name } else { format!("{dir}/{}", e.name) };
                    out.push(rel.clone());
                    stack.push(rel);
                }
            }
        }
        out.sort();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opensidian_core::{block_ready, MemVault};

    fn backend() -> Backend {
        let v = MemVault::default();
        block_ready(v.write("A.md", b"# A\nsee [[B]]")).unwrap();
        block_ready(v.write("sub/B.md", b"# B")).unwrap();
        block_ready(v.write(".obsidian/app.json", b"{}")).unwrap();
        block_ready(Backend::open(Box::new(v), "/opfs/vault"))
    }
    fn call(b: &Backend, cmd: &str, args: Value) -> Result<Value, String> {
        block_ready(b.call(cmd, &args))
    }

    #[test]
    fn unsupported_commands_reject_with_a_handled_error() {
        let b = backend();
        for c in table::UNSUPPORTED {
            assert_eq!(call(&b, c, json!({})), Err(format!("unsupported on web: {c}")));
        }
        assert_eq!(call(&b, "boot_progress", json!({})), Ok(Value::Null));
        assert!(call(&b, "no_such_cmd", json!({})).unwrap_err().starts_with("not implemented on web yet"));
    }

    #[test]
    fn list_read_write_round_trip() {
        let b = backend();
        assert_eq!(call(&b, "vault_get", json!({})), Ok(json!("/opfs/vault")));
        assert_eq!(call(&b, "list_notes", json!({})), Ok(json!(["A", "sub/B"])));
        assert_eq!(call(&b, "list_folders", json!({})), Ok(json!(["sub"])));
        assert_eq!(call(&b, "read_note", json!({"name": "sub/B"})), Ok(json!("# B")));
        assert_eq!(call(&b, "read_note", json!({"name": "missing"})), Ok(json!("")));
        assert_eq!(call(&b, "read_note", json!({"name": "../x"})), Ok(json!("")));
        call(&b, "write_note", json!({"name": "new/C", "content": "hi [[A]]"})).unwrap();
        assert_eq!(call(&b, "read_note", json!({"name": "new/C"})), Ok(json!("hi [[A]]")));
        assert_eq!(call(&b, "list_notes", json!({})), Ok(json!(["A", "new/C", "sub/B"])));
        assert!(call(&b, "write_note", json!({"name": "../evil", "content": ""})).is_err());
        assert!(call(&b, "write_note", json!({"name": "x"})).is_err());
        call(&b, "create_dir", json!({"name": "empty/dir"})).unwrap();
        assert_eq!(call(&b, "list_folders", json!({})), Ok(json!(["empty", "empty/dir", "new", "sub"])));
    }

    #[test]
    fn an_empty_vault_gets_the_welcome_note_and_a_full_one_does_not() {
        let b = block_ready(Backend::open(Box::new(MemVault::default()), "/opfs/vault"));
        assert_eq!(call(&b, "list_notes", json!({})), Ok(json!(["Welcome"])));
        assert_eq!(call(&b, "read_note", json!({"name": "Welcome"})), Ok(json!(WELCOME)));
        assert!(!call(&backend(), "list_notes", json!({})).unwrap().as_array().unwrap().contains(&json!("Welcome")));
    }

    #[test]
    fn render_i18n_and_bookmarks() {
        let b = backend();
        let h = call(&b, "render", json!({"content": "# Title\n\nsee [[B]] and ![[nope.png]]"})).unwrap();
        let h = h.as_str().unwrap();
        assert!(h.contains("<h1") && h.contains("Title"), "{h}");
        assert!(h.contains("could not be found"), "{h}");
        let rv = call(&b, "render_view", json!({"content": "a\nb\n\nc"})).unwrap();
        assert!(rv[0].as_str().is_some_and(|s| s.contains("<br")), "soft breaks by default: {rv}");
        assert!(rv[1].is_array());
        assert!(call(&b, "i18n_load", json!({"lang": "ja"})).unwrap()["ftl"].is_string());
        assert!(call(&b, "i18n_load", json!({"lang": "xx"})).is_err());
        assert_eq!(call(&b, "i18n_set", json!({"setting": "auto"})), Ok(Value::Null));
        assert!(call(&b, "i18n_set", json!({"setting": "xx"})).is_err());
        assert_eq!(call(&b, "bookmark_rows", json!({})), Ok(json!([])));
    }

    #[test]
    fn create_rename_move_update_delete() {
        let b = backend();
        call(&b, "create_note", json!({"name": "C"})).unwrap();
        assert_eq!(call(&b, "read_note", json!({"name": "C"})), Ok(json!("")), "absent content = empty note");
        assert_eq!(call(&b, "create_note", json!({"name": "C", "content": "x"})), Err("exists".into()));
        assert!(call(&b, "create_note", json!({"name": "../x"})).is_err());
        // F2 rename = move + link rewrite: A's [[B]] follows sub/B -> sub/B2
        call(&b, "rename_note", json!({"old": "sub/B", "new": "sub/B2"})).unwrap();
        assert_eq!(call(&b, "read_note", json!({"name": "A"})), Ok(json!("# A\nsee [[B2]]")));
        assert_eq!(call(&b, "list_notes", json!({})), Ok(json!(["A", "C", "sub/B2"])));
        assert_eq!(call(&b, "rename_note", json!({"old": "nope", "new": "x"})), Err("no such note".into()));
        assert_eq!(call(&b, "rename_note", json!({"old": "C", "new": "A"})), Err("target exists".into()));
        // R34: move reports the blast radius and touches no link until update_links
        let blast = call(&b, "move_note", json!({"old": "sub/B2", "new": "B3"})).unwrap();
        assert_eq!(blast, json!({"links": 1, "files": 1}));
        assert_eq!(call(&b, "read_note", json!({"name": "A"})), Ok(json!("# A\nsee [[B2]]")));
        assert_eq!(call(&b, "update_links", json!({"old": "sub/B2", "new": "B3"})), Ok(json!(1)));
        assert_eq!(call(&b, "read_note", json!({"name": "A"})), Ok(json!("# A\nsee [[B3]]")));
        // R24 delete -> .trash, a second same-named delete never overwrites the first
        assert_eq!(call(&b, "delete_note", json!({"name": "C"})), Ok(json!(".trash/C.md")));
        call(&b, "create_note", json!({"name": "C", "content": "two"})).unwrap();
        assert_eq!(call(&b, "delete_note", json!({"name": "C"})), Ok(json!(".trash/C.1.md")));
        assert_eq!(call(&b, "list_notes", json!({})), Ok(json!(["A", "B3"])));
        assert_eq!(block_ready(b.vault().read_string(".trash/C.1.md")).unwrap(), "two");
        assert_eq!(call(&b, "delete_note", json!({"name": "C"})), Err("no such note".into()));
    }

    #[test]
    fn search_panes_and_graph() {
        let b = backend();
        call(&b, "write_note", json!({"name": "M", "content": "## H1\ntext about b here #tagx\n### H2\n[[A]]"})).unwrap();
        let hits = call(&b, "search", json!({"query": "about"})).unwrap();
        assert_eq!(hits[0]["note"], json!("M"));
        assert_eq!(hits[0]["line"], json!(1));
        assert_eq!(call(&b, "search", json!({"query": "zzz"})), Ok(json!([])));
        assert_eq!(call(&b, "backlinks", json!({"name": "sub/B"})), Ok(json!(["A"])));
        let ctx = call(&b, "backlinks_ctx", json!({"name": "A"})).unwrap();
        assert_eq!(ctx, json!([{"note": "M", "lines": [[3, "[[A]]"]]}]));
        let ol = call(&b, "outline", json!({"name": "M"})).unwrap();
        assert_eq!(ol.as_array().map(Vec::len), Some(2), "{ol}");
        assert_eq!(call(&b, "outgoing", json!({"name": "A"})), Ok(json!([{"text": "B", "target": "sub/B"}])));
        assert_eq!(call(&b, "tags", json!({"name": "M"})), Ok(json!(["tagx"])));
        assert_eq!(call(&b, "tag_counts", json!({})), Ok(json!({"tagx": 1})));
        let um = call(&b, "unlinked_mentions", json!({"name": "sub/B"})).unwrap();
        assert_eq!(um[0]["note"], json!("M"), "{um}");
        let (l, c, n) = (um[0]["line"].clone(), um[0]["col"].clone(), um[0]["len"].clone());
        call(&b, "link_mention", json!({"note": "M", "target": "sub/B", "line": l, "col": c, "len": n})).unwrap();
        assert!(call(&b, "read_note", json!({"name": "M"})).unwrap().as_str().unwrap().contains("[[b]]"));
        let g = call(&b, "graph", json!({})).unwrap();
        // [[b]] does not resolve to sub/B (desktop resolve), so it is a ghost node
        assert_eq!(g["nodes"].as_array().map(Vec::len), Some(4), "{g}");
        assert_eq!(g["nodes"][3], json!({"name": "b", "resolved": false}));
        assert!(!g["edges"].as_array().unwrap().is_empty());
        let gl = call(&b, "graph_local", json!({"center": "A", "depth": 1, "inc": true, "out": true})).unwrap();
        assert!(gl["nodes"].as_array().unwrap().len() >= 2, "{gl}");
        let gv = call(&b, "graph_view", json!({"opts": {"search": "", "showAttachments": true}})).unwrap();
        assert_eq!(gv["col"].as_array().map(Vec::len), gv["nodes"].as_array().map(Vec::len), "{gv}");
        assert!(call(&b, "graph_view", json!({"opts": {"depth": "x"}})).is_err());
    }

    #[test]
    fn own_writes_are_collected_as_a_watcher_change_for_other_tabs() {
        let b = backend();
        assert_eq!(b.take_change(), None, "open (index walk) is not a change");
        call(&b, "read_note", json!({"name": "A"})).unwrap();
        call(&b, "search", json!({"query": "A"})).unwrap();
        assert_eq!(b.take_change(), None, "queries are not changes");
        call(&b, "write_note", json!({"name": "A", "content": "# A\nsee [[sub/B]]"})).unwrap();
        call(&b, "write_note", json!({"name": "N", "content": "new"})).unwrap();
        call(&b, "write_note", json!({"name": "N", "content": "newer"})).unwrap();
        call(&b, "create_note", json!({"name": "C"})).unwrap();
        let c = b.take_change().unwrap();
        assert_eq!((c.added, c.modified), (vec!["N".to_string(), "C".to_string()], vec!["A".to_string()]));
        assert_eq!(b.take_change(), None, "drained");
        call(&b, "rename_note", json!({"old": "sub/B", "new": "B2"})).unwrap();
        call(&b, "delete_note", json!({"name": "C"})).unwrap();
        let c = b.take_change().unwrap();
        assert_eq!(c.renamed, vec![("sub/B".to_string(), "B2".to_string())]);
        assert_eq!(c.removed, vec!["C".to_string()]);
        assert_eq!(c.modified, vec!["A".to_string()], "update_links rewrote A's [[sub/B]]");
        let j = c.to_json();
        assert_eq!(j["renamed"], json!([["sub/B", "B2"]]));
        assert_eq!(j["added"], json!([]));
        assert!(call(&b, "delete_note", json!({"name": "nope"})).is_err());
        assert_eq!(b.take_change(), None, "a failed command changes nothing");
    }

    #[test]
    fn editor_helpers_and_app_json_flags() {
        let b = backend();
        block_ready(b.vault().write("img/p.png", b"x")).unwrap();
        block_ready(b.vault().write("Board.Canvas", b"{}")).unwrap();
        block_ready(b.vault().write("data.base", b"")).unwrap();
        assert_eq!(call(&b, "qs_files", json!({})), Ok(json!(["data.base", "img/p.png"])));
        let t = call(&b, "table_op", json!({"src": "| a | b |\n| - | - |\n| 1 | 2 |", "op": "row-below", "row": 1, "col": 0})).unwrap();
        assert_eq!(t.as_str().map(|s| s.lines().count()), Some(4), "{t:?}");
        assert!(call(&b, "table_op", json!({"src": "x", "op": "row-below"})).unwrap_err().contains("row"));
        let tm = json!({"y": 2026, "mo": 12, "d": 9, "h": 7, "mi": 5, "s": 0, "ms": 0, "off": 0, "epoch_ms": 0});
        assert_eq!(call(&b, "insert_datetime", json!({"kind": "date", "tm": tm})), Ok(json!("2026-12-09")));
        assert_eq!(call(&b, "insert_datetime", json!({"kind": "time", "tm": tm})), Ok(json!("07:05")));
        block_ready(b.vault().write(".obsidian/templates.json", br#"{"dateFormat":"DD.MM.YYYY"}"#)).unwrap();
        assert_eq!(call(&b, "insert_datetime", json!({"kind": "date", "tm": tm})), Ok(json!("09.12.2026")));
        assert!(call(&b, "insert_datetime", json!({"kind": "x", "tm": tm})).is_err());
        // app.json: {} -> merged, the user's other keys kept
        block_ready(b.vault().write(".obsidian/app.json", br#"{"attachmentFolderPath":"img"}"#)).unwrap();
        assert_eq!(call(&b, "link_consent", json!({})), Ok(json!(false)));
        call(&b, "set_link_consent", json!({"on": true})).unwrap();
        call(&b, "set_strict_line_breaks", json!({"on": true})).unwrap();
        assert_eq!(call(&b, "link_consent", json!({})), Ok(json!(true)));
        assert_eq!(call(&b, "strict_line_breaks", json!({})), Ok(json!(true)));
        let app: Value = serde_json::from_str(&block_ready(b.vault().read_string(".obsidian/app.json")).unwrap()).unwrap();
        assert_eq!(app["attachmentFolderPath"], "img");
        // a broken app.json is refused, not replaced
        block_ready(b.vault().write(".obsidian/app.json", b"[1]")).unwrap();
        assert!(call(&b, "set_link_consent", json!({"on": false})).unwrap_err().contains("refusing"));
        assert_eq!(block_ready(b.vault().read_string(".obsidian/app.json")).unwrap(), "[1]");
        assert!(call(&b, "set_link_consent", json!({})).is_err());
    }
}
